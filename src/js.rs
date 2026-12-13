//! JavaScript semantics the port must keep, in one place. A "carbon copy" breaks quietly on these:
//! JSON numbers (`5`, never `5.0`), `Number()`, `String(n)`, `Math.round`, `toFixed`, UTF-16 lengths and slices,
//! `Date.prototype.toISOString`, and JS regular expressions (lookaround, ASCII `\d` `\w`, `$1` replacements).

use chrono::{DateTime, NaiveDate, NaiveDateTime, SecondsFormat, TimeZone, Utc};
use serde_json::{Map, Value};
use std::borrow::Cow;
use std::sync::Arc;

// ---------------------------------------------------------------- numbers

/// A JS number as JSON: integral values serialize as integers (`JSON.stringify(5)` is `5`), NaN and ±Infinity as
/// `null` (what `JSON.stringify` does). Use this whenever an f64 goes into a `Value`.
pub fn num(f: f64) -> Value {
    if !f.is_finite() {
        return Value::Null;
    }
    if f.fract() == 0.0 && f.abs() < 9_007_199_254_740_992.0 {
        if f == 0.0 {
            return Value::from(0i64); // -0 serializes as 0 in JS
        }
        return Value::from(f as i64);
    }
    serde_json::Number::from_f64(f).map(Value::Number).unwrap_or(Value::Null)
}

/// `Number(s)` for a string: trims, empty is 0, accepts `0x`/`0o`/`0b`, `Infinity`, decimal and exponent forms;
/// anything else is NaN. (Not `parseFloat`: "12px" is NaN here.)
pub fn js_number(s: &str) -> f64 {
    let t = js_trim(s);
    if t.is_empty() {
        return 0.0;
    }
    let (neg, body) = match t.as_bytes()[0] {
        b'-' => (true, &t[1..]),
        b'+' => (false, &t[1..]),
        _ => (false, t),
    };
    let radix = |p: &str, r: u32| -> f64 {
        if neg || t.starts_with('+') || p.is_empty() {
            return f64::NAN;
        }
        u128::from_str_radix(p, r).map(|v| v as f64).unwrap_or(f64::NAN)
    };
    let lower = body.to_ascii_lowercase();
    if let Some(h) = lower.strip_prefix("0x") {
        return radix(h, 16);
    }
    if let Some(o) = lower.strip_prefix("0o") {
        return radix(o, 8);
    }
    if let Some(b) = lower.strip_prefix("0b") {
        return radix(b, 2);
    }
    if body == "Infinity" {
        return if neg { f64::NEG_INFINITY } else { f64::INFINITY };
    }
    let ok = !body.is_empty()
        && body.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-'))
        && body.chars().next().is_some_and(|c| c.is_ascii_digit() || c == '.');
    if !ok {
        return f64::NAN;
    }
    match body.parse::<f64>() {
        Ok(v) => if neg { -v } else { v },
        Err(_) => f64::NAN,
    }
}

/// `parseFloat(s)`: the longest leading decimal number, else NaN.
pub fn parse_float(s: &str) -> f64 {
    let t = js_trim(s);
    let re = crate::js_re!(r"^[+-]?(?:Infinity|(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?)");
    match re.exec(t) {
        Some(m) => {
            let v = m.full();
            if v.ends_with("Infinity") {
                if v.starts_with('-') { f64::NEG_INFINITY } else { f64::INFINITY }
            } else {
                v.parse().unwrap_or(f64::NAN)
            }
        }
        None => f64::NAN,
    }
}

/// `parseInt(s, 10)`.
pub fn parse_int(s: &str) -> f64 {
    let t = js_trim(s);
    let re = crate::js_re!(r"^[+-]?\d+");
    re.exec(t).and_then(|m| m.full().parse::<f64>().ok()).unwrap_or(f64::NAN)
}

/// `String(n)` / template-literal interpolation of a number.
pub fn js_num_str(f: f64) -> String {
    if f.is_nan() {
        return "NaN".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    if f == 0.0 {
        return "0".into();
    }
    let a = f.abs();
    if (1e-6..1e21).contains(&a) {
        // Rust's shortest round-trip Display matches JS for this range.
        return format!("{f}");
    }
    // Exponent form like JS: 1e+21, 1.5e-7
    let s = format!("{f:e}"); // e.g. "1.5e-7" / "1e21"
    let (m, e) = s.split_once('e').unwrap_or((&s, "0"));
    let e: i32 = e.parse().unwrap_or(0);
    format!("{m}e{}{}", if e >= 0 { "+" } else { "-" }, e.abs())
}

/// `Math.round(x)`: halves round toward +Infinity (`Math.round(-2.5)` is -2, `Math.round(2.5)` is 3).
pub fn js_round(x: f64) -> f64 {
    if !x.is_finite() {
        return x;
    }
    let f = x.floor();
    if x - f >= 0.5 { f + 1.0 } else { f }
}

/// `x.toFixed(digits)`: exact decimal expansion, ties away from zero (JS picks the larger n for |x|).
pub fn to_fixed(x: f64, digits: usize) -> String {
    if !x.is_finite() {
        return js_num_str(x);
    }
    if x.abs() >= 1e21 {
        return js_num_str(x);
    }
    let neg = x < 0.0;
    // Rust prints the exact binary value's decimal digits at any precision.
    let exact = format!("{:.*}", digits + 30, x.abs());
    let (int_part, frac_part) = exact.split_once('.').unwrap_or((&exact, ""));
    let keep = &frac_part[..digits];
    let rest = &frac_part[digits..];
    let mut digits_vec: Vec<u8> = format!("{int_part}{keep}").bytes().map(|b| b - b'0').collect();
    if rest.as_bytes().first().is_some_and(|&b| b >= b'5') {
        let mut i = digits_vec.len();
        loop {
            if i == 0 {
                digits_vec.insert(0, 1);
                break;
            }
            i -= 1;
            if digits_vec[i] == 9 {
                digits_vec[i] = 0;
            } else {
                digits_vec[i] += 1;
                break;
            }
        }
    }
    let s: String = digits_vec.iter().map(|d| (d + b'0') as char).collect();
    let (ip, fp) = s.split_at(s.len() - digits);
    let ip = if ip.is_empty() { "0" } else { ip };
    let out = if digits > 0 { format!("{ip}.{fp}") } else { ip.to_string() };
    // JS keeps the sign of any negative input, even one that rounds to zero: (-1e-7).toFixed(4) is "-0.0000".
    if neg { format!("-{out}") } else { out }
}

/// JS truthiness of a JSON value.
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

// ---------------------------------------------------------------- strings (UTF-16 like JS)

/// `s.length` in JS (UTF-16 code units).
pub fn js_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// `s.slice(start, end)` with JS semantics: UTF-16 indices, negatives count from the end, clamped.
pub fn js_slice(s: &str, start: isize, end: Option<isize>) -> String {
    let u: Vec<u16> = s.encode_utf16().collect();
    let len = u.len() as isize;
    let norm = |i: isize| if i < 0 { (len + i).max(0) } else { i.min(len) };
    let a = norm(start);
    let b = end.map(norm).unwrap_or(len);
    if a >= b {
        return String::new();
    }
    String::from_utf16_lossy(&u[a as usize..b as usize])
}

/// `s.trim()` in JS (also strips U+FEFF, which Rust's `trim` keeps).
pub fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

/// `s.charAt(0).toUpperCase() + s.slice(1)`.
pub fn cap_first(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

// ---------------------------------------------------------------- dates

/// `date.toISOString()`: `2026-03-10T09:00:00.000Z` (always milliseconds, always Z).
pub fn iso(d: &DateTime<Utc>) -> String {
    d.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A fixed value for every `math_random()` call, set once by the parity harness (the TS harness sets
/// `Math.random = () => 0`). Unset in production.
static PINNED_RANDOM: std::sync::OnceLock<f64> = std::sync::OnceLock::new();

/// Pin `math_random()` for the rest of the process. Only the first call takes effect.
pub fn pin_math_random(v: f64) {
    let _ = PINNED_RANDOM.set(v);
}

/// `Math.random()`: a float in [0, 1).
pub fn math_random() -> f64 {
    PINNED_RANDOM.get().copied().unwrap_or_else(rand::random::<f64>)
}

/// `a[Math.floor(Math.random() * a.length)]`. Panics on an empty slice, where JS would give undefined.
pub fn pick<T: Clone>(a: &[T]) -> T {
    a[((math_random() * a.len() as f64).floor() as usize).min(a.len() - 1)].clone()
}

/// `Date.now()`.
pub fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

/// `new Date(ms)`.
pub fn from_ms(ms: i64) -> DateTime<Utc> {
    Utc.timestamp_millis_opt(ms).single().unwrap_or_default()
}

/// `new Date(s)` for the strings this app meets: ISO 8601 with or without offset (no offset with a time is read as
/// UTC here, the server's zone), Postgres timestamp text (`2026-03-10 09:00:00+00`), and bare dates (UTC midnight,
/// as JS reads date-only ISO strings). Returns None where JS would give an Invalid Date.
pub fn parse_js_date(s: &str) -> Option<DateTime<Utc>> {
    let t = js_trim(s);
    if let Ok(d) = DateTime::parse_from_rfc3339(t) {
        return Some(d.with_timezone(&Utc));
    }
    let pg = t.replacen(' ', "T", 1);
    for f in ["%Y-%m-%dT%H:%M:%S%.f%#z", "%Y-%m-%dT%H:%M:%S%#z", "%Y-%m-%dT%H:%M%#z"] {
        if let Ok(d) = DateTime::parse_from_str(&pg, f) {
            return Some(d.with_timezone(&Utc));
        }
    }
    for f in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S", "%Y-%m-%dT%H:%M"] {
        if let Ok(d) = NaiveDateTime::parse_from_str(&pg, f) {
            return Some(Utc.from_utc_datetime(&d));
        }
    }
    if let Ok(d) = NaiveDate::parse_from_str(t, "%Y-%m-%d") {
        return Some(Utc.from_utc_datetime(&d.and_hms_opt(0, 0, 0)?));
    }
    None
}

// ---------------------------------------------------------------- JSON objects with JS `undefined`

/// A value for [`obj!`]: `None` is JS `undefined` (the key is left out, as `JSON.stringify` does);
/// `Some(Value::Null)` is an explicit `null`.
pub trait IntoArg {
    fn into_arg(self) -> Option<Value>;
}
impl IntoArg for Value {
    fn into_arg(self) -> Option<Value> { Some(self) }
}
impl IntoArg for &Value {
    fn into_arg(self) -> Option<Value> { Some(self.clone()) }
}
impl IntoArg for String {
    fn into_arg(self) -> Option<Value> { Some(Value::String(self)) }
}
impl IntoArg for &String {
    fn into_arg(self) -> Option<Value> { Some(Value::String(self.clone())) }
}
impl IntoArg for &str {
    fn into_arg(self) -> Option<Value> { Some(Value::String(self.to_string())) }
}
impl IntoArg for bool {
    fn into_arg(self) -> Option<Value> { Some(Value::Bool(self)) }
}
impl IntoArg for f64 {
    fn into_arg(self) -> Option<Value> { Some(num(self)) }
}
impl IntoArg for i64 {
    fn into_arg(self) -> Option<Value> { Some(Value::from(self)) }
}
impl IntoArg for i32 {
    fn into_arg(self) -> Option<Value> { Some(Value::from(self)) }
}
impl IntoArg for usize {
    fn into_arg(self) -> Option<Value> { Some(Value::from(self as u64)) }
}
impl IntoArg for Vec<Value> {
    fn into_arg(self) -> Option<Value> { Some(Value::Array(self)) }
}
impl IntoArg for Vec<String> {
    fn into_arg(self) -> Option<Value> { Some(Value::Array(self.into_iter().map(Value::String).collect())) }
}
impl IntoArg for Map<String, Value> {
    fn into_arg(self) -> Option<Value> { Some(Value::Object(self)) }
}
impl<T: IntoArg> IntoArg for Option<T> {
    fn into_arg(self) -> Option<Value> { self.and_then(IntoArg::into_arg) }
}

/// Builds a JSON object the way a JS object literal serializes: keys in the order written, `None` left out.
/// `obj!{ "text" => m.s(2), "when" => m.s(1), "n" => 3.0 }`
#[macro_export]
macro_rules! obj {
    () => { ::serde_json::Map::<String, ::serde_json::Value>::new() };
    ($($k:expr => $v:expr),+ $(,)?) => {{
        let mut m = ::serde_json::Map::<String, ::serde_json::Value>::new();
        $( if let Some(v) = $crate::js::IntoArg::into_arg($v) { m.insert(($k).to_string(), v); } )+
        m
    }};
}

// ---------------------------------------------------------------- JS regular expressions

/// A JavaScript regular expression, written with the TypeScript source between the slashes, verbatim, and its flags.
/// Use [`js_re!`] so it compiles once: `js_re!(r"^remind me (.+)$", "i")`.
///
/// Compiled by regress, an ECMAScript regex engine: the JS source is used as written (no translation), with JS's
/// meaning for `\d` `\w` `\s` `\b`, `.`, case folding, `\p{...}` under `u`, lookaround and backreferences. It
/// backtracks like V8 and keeps character classes as range sets, so a pattern costs a few KiB however wide its
/// classes or repeats are (the regex crate unrolled `[\p{L}]{1,40}` into megabytes of automata, and cached lazy-DFA
/// states per pattern on top). Indices in [`Caps::index`] are byte offsets into the input (JS gives UTF-16 offsets;
/// identical for ASCII).
pub struct JsRegex {
    pub source: &'static str,
    pub flags: &'static str,
    re: regress::Regex,
    global: bool,
}

impl std::fmt::Debug for JsRegex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "/{}/{}", self.source, self.flags)
    }
}

/// `js_re!(r"source", "flags")` → `&'static JsRegex`, compiled on first use.
#[macro_export]
macro_rules! js_re {
    ($src:expr, $flags:expr) => {{
        static RE: ::std::sync::LazyLock<$crate::js::JsRegex> = ::std::sync::LazyLock::new(|| $crate::js::JsRegex::new($src, $flags));
        &*RE
    }};
    ($src:expr) => { $crate::js_re!($src, "") };
}

impl JsRegex {
    /// Panics on a pattern Rust can't compile: these are fixed literals, so it surfaces on first use.
    pub fn new(source: &'static str, flags: &'static str) -> Self {
        Self::try_new(source, flags).unwrap_or_else(|e| panic!("bad JS regex /{source}/{flags}: {e}"))
    }

    pub fn try_new(source: &'static str, flags: &'static str) -> Result<Self, String> {
        Ok(JsRegex { source, flags, re: compile_js_regex(source, flags)?, global: flags.contains('g') })
    }

    /// The first match at or after byte `start` (lookbehind still sees what's before it, as with `lastIndex`).
    fn find_at(&self, s: &str, start: usize) -> Option<regress::Match> {
        if start > s.len() {
            return None;
        }
        self.re.find_from(s, start).next()
    }

    /// `re.test(s)`.
    pub fn test(&self, s: &str) -> bool {
        self.find_at(s, 0).is_some()
    }

    /// `s.match(re)` without the g flag / `re.exec(s)`: the first match with its groups.
    pub fn exec(&self, s: &str) -> Option<Caps> {
        self.exec_at(s, 0)
    }

    pub fn exec_at(&self, s: &str, start: usize) -> Option<Caps> {
        let m = self.find_at(s, start)?;
        Some(Caps::new(&m, s, Arc::from(s)))
    }

    /// `[...s.matchAll(re)]` (or every match of a g regex). The matches share one copy of the input.
    pub fn match_all(&self, s: &str) -> Vec<Caps> {
        let mut out = Vec::new();
        let mut input: Option<Arc<str>> = None;
        let mut pos = 0;
        while pos <= s.len() {
            let Some(m) = self.find_at(s, pos) else { break };
            let (start, end) = (m.start(), m.end());
            out.push(Caps::new(&m, s, input.get_or_insert_with(|| Arc::from(s)).clone()));
            pos = if end == start { next_char_boundary(s, end) } else { end };
        }
        out
    }

    /// `s.match(re)` with the g flag: just the matched strings.
    pub fn match_strings(&self, s: &str) -> Vec<String> {
        self.match_all(s).into_iter().map(|c| c.full().to_string()).collect()
    }

    /// `s.replace(re, replacement)`: every match if the regex has the g flag, else the first. The replacement
    /// understands `$1`, `$<name>`, `$&`, `` $` ``, `$'` and `$$` like JS.
    pub fn replace(&self, s: &str, replacement: &str) -> String {
        self.replace_with(s, |c| expand_js_replacement(replacement, c))
    }

    /// `s.replace(re, (m, ...groups) => ...)`.
    pub fn replace_with(&self, s: &str, mut f: impl FnMut(&Caps) -> String) -> String {
        let matches = if self.global { self.match_all(s) } else { self.exec(s).into_iter().collect() };
        if matches.is_empty() {
            return s.to_string();
        }
        let mut out = String::with_capacity(s.len());
        let mut last = 0;
        for c in &matches {
            out.push_str(&s[last..c.index]);
            out.push_str(&f(c));
            last = c.index + c.full().len();
        }
        out.push_str(&s[last..]);
        out
    }

    /// `s.replace(re, x)` regardless of flags: every match (`replaceAll`).
    pub fn replace_all(&self, s: &str, replacement: &str) -> String {
        let all = self.match_all(s);
        if all.is_empty() {
            return s.to_string();
        }
        let mut out = String::with_capacity(s.len());
        let mut last = 0;
        for c in &all {
            out.push_str(&s[last..c.index]);
            out.push_str(&expand_js_replacement(replacement, c));
            last = c.index + c.full().len();
        }
        out.push_str(&s[last..]);
        out
    }

    /// `s.split(re)`, including captured groups in the output as JS does.
    pub fn split(&self, s: &str) -> Vec<String> {
        if s.is_empty() {
            return if self.test(s) { vec![] } else { vec![String::new()] };
        }
        let mut out = Vec::new();
        let mut last = 0;
        let mut pos = 0;
        while pos < s.len() {
            let Some(c) = self.exec_at(s, pos) else { break };
            let end = c.index + c.full().len();
            if end == c.index {
                // empty match: JS splits between characters, never at 0 or the end
                if c.index >= s.len() {
                    break;
                }
                if c.index == last {
                    pos = next_char_boundary(s, c.index);
                    continue;
                }
            }
            if c.index >= s.len() {
                break;
            }
            out.push(s[last..c.index].to_string());
            for g in c.groups.iter().skip(1) {
                out.push(g.clone().unwrap_or_default());
            }
            last = end;
            pos = if end == c.index { next_char_boundary(s, end) } else { end };
        }
        out.push(s[last..].to_string());
        out
    }

    /// The underlying compiled regex, for anything not covered here.
    pub fn inner(&self) -> &regress::Regex {
        &self.re
    }
}

/// `new RegExp(source, flags)` for a source known only at run time. `g` and `y` are the caller's business (they
/// change how matches are iterated, not what matches); the engine reads `i`, `m`, `s`, `u` and `v`.
/// No step limit, as in V8: for patterns a person typed, use `translate_js_regex` with fancy-regex's backtrack limit.
pub fn compile_js_regex(source: &str, flags: &str) -> Result<regress::Regex, String> {
    regress::Regex::with_flags(source, flags).map_err(|e| e.to_string())
}

fn next_char_boundary(s: &str, i: usize) -> usize {
    let mut j = i + 1;
    while j < s.len() && !s.is_char_boundary(j) {
        j += 1;
    }
    j
}

/// A JS match array: `m[0]`, `m[1]`..., `m.index`, `m.input`, `m.groups`.
#[derive(Clone, Debug)]
pub struct Caps {
    /// `m[i]`; `None` is a group that didn't take part (JS `undefined`).
    pub groups: Vec<Option<String>>,
    /// Byte offset of the match in `input`.
    pub index: usize,
    /// `m.input`, shared by every match of one search (not copied per match).
    pub input: Arc<str>,
    /// `m.groups`: each named group's text (`None` when it didn't take part). Empty when the regex names none.
    names: Vec<(Box<str>, Option<String>)>,
}

impl Caps {
    fn new(m: &regress::Match, s: &str, input: Arc<str>) -> Caps {
        let groups = m.groups().map(|g| g.map(|r| s[r].to_string())).collect();
        let names = m.named_groups().map(|(n, g)| (n.into(), g.map(|r| s[r].to_string()))).collect();
        Caps { groups, index: m.start(), input, names }
    }
    /// `m[i]` as `Option<&str>` (`None` = undefined).
    pub fn get(&self, i: usize) -> Option<&str> {
        self.groups.get(i).and_then(|g| g.as_deref())
    }
    /// `m[i]` as an owned `Option<String>`, handy in [`obj!`].
    pub fn s(&self, i: usize) -> Option<String> {
        self.get(i).map(str::to_string)
    }
    /// `m[i] ?? ""`.
    pub fn str(&self, i: usize) -> &str {
        self.get(i).unwrap_or("")
    }
    /// `m[0]`.
    pub fn full(&self) -> &str {
        self.get(0).unwrap_or("")
    }
    /// `m.groups.name`.
    pub fn name(&self, n: &str) -> Option<&str> {
        self.names.iter().find(|(k, _)| &**k == n).and_then(|(_, v)| v.as_deref())
    }
    pub fn len(&self) -> usize {
        self.groups.len()
    }
    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }
}

fn expand_js_replacement(rep: &str, c: &Caps) -> String {
    if !rep.contains('$') {
        return rep.to_string();
    }
    let b = rep.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'$' && i + 1 < b.len() {
            let n = b[i + 1];
            match n {
                b'$' => { out.push('$'); i += 2; continue; }
                b'&' => { out.push_str(c.full()); i += 2; continue; }
                b'`' => { out.push_str(&c.input[..c.index]); i += 2; continue; }
                b'\'' => { out.push_str(&c.input[c.index + c.full().len()..]); i += 2; continue; }
                b'<' => {
                    if let Some(end) = rep[i + 2..].find('>') {
                        out.push_str(c.name(&rep[i + 2..i + 2 + end]).unwrap_or(""));
                        i += 3 + end;
                        continue;
                    }
                }
                b'0'..=b'9' => {
                    // two-digit group if it exists, else one digit
                    let d1 = (n - b'0') as usize;
                    if i + 2 < b.len() && b[i + 2].is_ascii_digit() {
                        let d2 = d1 * 10 + (b[i + 2] - b'0') as usize;
                        if d2 >= 1 && d2 < c.len() {
                            out.push_str(c.str(d2));
                            i += 3;
                            continue;
                        }
                    }
                    if d1 >= 1 && d1 < c.len() {
                        out.push_str(c.str(d1));
                        i += 2;
                        continue;
                    }
                }
                _ => {}
            }
        }
        let ch = rep[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// The characters JS's `\s` matches, written for the inside of a Rust character class.
const JS_SPACE: &str = r"\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";

/// Rewrites JS regex syntax into fancy-regex syntax with the same meaning. Only for patterns a person types in
/// (devtools' regex tester), which need fancy-regex's backtrack limit; the app's own regexes are [`JsRegex`].
pub fn translate_js_regex(source: &str, flags: &str) -> String {
    let dot_all = flags.contains('s');
    let unicode = flags.contains('u') || flags.contains('v');
    let mut out = String::with_capacity(source.len() + 16);
    let mut inline = String::new();
    if flags.contains('i') { inline.push('i'); }
    if flags.contains('m') { inline.push('m'); }
    if dot_all { inline.push('s'); }
    if !inline.is_empty() {
        out.push_str(&format!("(?{inline})"));
    }
    let chars: Vec<char> = source.chars().collect();
    let mut i = 0;
    let mut in_class = false;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && i + 1 < chars.len() {
            let n = chars[i + 1];
            i += 2;
            match n {
                'd' => out.push_str(if in_class { "0-9" } else { "[0-9]" }),
                'D' => out.push_str("[^0-9]"),
                // JS \s is its own fixed set (it has U+FEFF, Rust's has U+0085).
                's' => {
                    if in_class { out.push_str(JS_SPACE) } else { out.push_str(&format!("[{JS_SPACE}]")) }
                }
                'S' if !in_class => out.push_str(&format!("[^{JS_SPACE}]")),
                // JS \b and \B are ASCII word boundaries (Rust's are Unicode); inside a class \b is backspace.
                'b' if in_class => out.push_str("\\x{08}"),
                'b' => out.push_str(r"(?:(?<![A-Za-z0-9_])(?=[A-Za-z0-9_])|(?<=[A-Za-z0-9_])(?![A-Za-z0-9_]))"),
                'B' => out.push_str(r"(?:(?<=[A-Za-z0-9_])(?=[A-Za-z0-9_])|(?<![A-Za-z0-9_])(?![A-Za-z0-9_]))"),
                // \p{...} is a Unicode property only with the u or v flag; without them JS reads \p as "p".
                'p' | 'P' if unicode && i < chars.len() && chars[i] == '{' => {
                    let end = chars[i..].iter().position(|&ch| ch == '}').map(|p| p + i).unwrap_or(chars.len() - 1);
                    out.push('\\');
                    out.push(n);
                    out.extend(&chars[i..=end]);
                    i = end + 1;
                }
                'p' | 'P' => out.push(n),
                'w' => out.push_str(if in_class { "A-Za-z0-9_" } else { "[A-Za-z0-9_]" }),
                'W' => out.push_str("[^A-Za-z0-9_]"),
                'u' if i + 4 <= chars.len() && chars[i..i + 4].iter().all(|h| h.is_ascii_hexdigit()) => {
                    let hex: String = chars[i..i + 4].iter().collect();
                    out.push_str(&format!("\\x{{{hex}}}"));
                    i += 4;
                }
                'u' if i < chars.len() && chars[i] == '{' => {
                    let end = chars[i..].iter().position(|&ch| ch == '}').map(|p| p + i).unwrap_or(i);
                    let hex: String = chars[i + 1..end].iter().collect();
                    out.push_str(&format!("\\x{{{hex}}}"));
                    i = end + 1;
                }
                'x' if i + 2 <= chars.len() => {
                    let hex: String = chars[i..i + 2].iter().collect();
                    out.push_str(&format!("\\x{{{hex}}}"));
                    i += 2;
                }
                'c' if i < chars.len() => {
                    let ctl = (chars[i].to_ascii_uppercase() as u8) ^ 0x40;
                    out.push_str(&format!("\\x{{{ctl:02X}}}"));
                    i += 1;
                }
                '0' => out.push_str("\\x{00}"),
                'k' => out.push_str("\\k"),
                // Escapes Rust treats as assertions or rejects, but JS reads as the literal character.
                '<' | '>' | '/' | '\'' | '"' | '!' | '@' | '%' | ',' | ':' | ';' | '=' | '_' | '`' | ' ' => {
                    let lit = n.to_string();
                    out.push_str(&regex_escape_char(&lit));
                }
                _ => {
                    out.push('\\');
                    out.push(n);
                }
            }
            continue;
        }
        if in_class {
            if c == ']' {
                in_class = false;
            }
            if c == '[' {
                out.push_str("\\["); // a literal [ inside a JS class
            } else {
                out.push(c);
            }
            i += 1;
            continue;
        }
        match c {
            '[' => {
                // JS [^] = any char, [] = nothing
                if chars.get(i + 1) == Some(&'^') && chars.get(i + 2) == Some(&']') {
                    out.push_str("[\\s\\S]");
                    i += 3;
                    continue;
                }
                if chars.get(i + 1) == Some(&']') {
                    out.push_str("[^\\s\\S]");
                    i += 2;
                    continue;
                }
                in_class = true;
                out.push('[');
                // a leading ] or ^] is literal in JS only as \]; nothing else to do
            }
            '.' if !dot_all => out.push_str("[^\\n\\r\\x{2028}\\x{2029}]"),
            '{' => {
                // JS (Annex B) treats a { that doesn't start a quantifier as a literal
                let rest: String = chars[i + 1..].iter().take_while(|&&ch| ch != '}').collect();
                let is_quant = chars[i + 1..].contains(&'}')
                    && !rest.is_empty()
                    && rest.chars().all(|ch| ch.is_ascii_digit() || ch == ',')
                    && rest.chars().next().is_some_and(|ch| ch.is_ascii_digit());
                out.push_str(if is_quant { "{" } else { "\\{" });
            }
            '}' => {
                // a } with no open quantifier is literal
                let opened = out.rfind('{').map(|p| !out[p..].contains('}') && !out[..p].ends_with('\\')).unwrap_or(false);
                out.push_str(if opened { "}" } else { "\\}" });
            }
            _ => out.push(c),
        }
        i += 1;
    }
    out
}

fn regex_escape_char(s: &str) -> Cow<'_, str> {
    if s.chars().any(|c| "\\.+*?()|[]{}^$#&-~".contains(c)) {
        Cow::Owned(format!("\\{s}"))
    } else {
        Cow::Borrowed(s)
    }
}

/// `JSON.parse(s)`: the value, or V8's error message word for word (positions in UTF-16 units, with line and
/// column). Follows V8's JsonParser: literals fail at the first character that differs, an expected-token message
/// wins even at the end of input, and short inputs are quoted whole in "Unexpected token" messages. Numbers are
/// f64 as in JS (1e400 is Infinity, so null once stringified); a lone surrogate escape becomes U+FFFD.
pub fn json_parse(s: &str) -> Result<Value, String> {
    let u: Vec<u16> = s.encode_utf16().collect();
    let mut p = JsonP { u: &u, i: 0, depth: 0 };
    p.ws();
    let v = p.value()?;
    p.ws();
    if p.i < u.len() {
        return Err(p.at("Unexpected non-whitespace character after JSON"));
    }
    Ok(v)
}

struct JsonP<'a> {
    u: &'a [u16],
    i: usize,
    depth: usize,
}

impl JsonP<'_> {
    fn peek(&self) -> Option<u16> {
        self.u.get(self.i).copied()
    }
    fn ws(&mut self) {
        while matches!(self.peek(), Some(0x20 | 0x09 | 0x0A | 0x0D)) {
            self.i += 1;
        }
    }
    /// `<msg> at position N (line L column C)`, for the cursor.
    fn at(&self, msg: &str) -> String {
        let (mut line, mut last, mut k) = (1, 0, 0);
        while k < self.i {
            if self.u[k] == 0x0D && k + 1 < self.i && self.u[k + 1] == 0x0A {
                k += 1;
            }
            if self.u[k] == 0x0D || self.u[k] == 0x0A {
                line += 1;
                last = k + 1;
            }
            k += 1;
        }
        format!("{msg} at position {} (line {line} column {})", self.i, 1 + self.i - last)
    }
    /// V8's message for an unexpected character with no more specific message.
    fn unexpected(&self) -> String {
        let Some(c) = self.peek() else { return "Unexpected end of JSON input".into() };
        match c {
            0x22 => return self.at("Unexpected string in JSON"),
            0x2D | 0x30..=0x39 => return self.at("Unexpected number in JSON"),
            _ => {}
        }
        let whole = String::from_utf16_lossy(self.u);
        if matches!(whole.as_str(), "[object Object]" | "undefined" | "Infinity" | "NaN") {
            return format!("\"{whole}\" is not valid JSON");
        }
        let tok = String::from_utf16_lossy(&[c]);
        let (n, pos) = (self.u.len(), self.i);
        const CTX: usize = 10;
        if n < CTX * 2 + 1 {
            return format!("Unexpected token '{tok}', \"{whole}\" is not valid JSON");
        }
        let sub = |a: usize, b: usize| String::from_utf16_lossy(&self.u[a..b.min(n)]);
        if pos < CTX {
            format!("Unexpected token '{tok}', \"{}\"... is not valid JSON", sub(0, pos + CTX))
        } else if pos < n - CTX {
            format!("Unexpected token '{tok}', ...\"{}\"... is not valid JSON", sub(pos - CTX, pos + CTX))
        } else {
            format!("Unexpected token '{tok}', ...\"{}\" is not valid JSON", sub(pos - CTX, n))
        }
    }
    fn value(&mut self) -> Result<Value, String> {
        match self.peek() {
            Some(0x7B) => self.object(),
            Some(0x5B) => self.array(),
            Some(0x22) => self.string().map(Value::String),
            Some(0x2D | 0x30..=0x39) => self.number(),
            Some(0x74) => self.literal("true", Value::Bool(true)),
            Some(0x66) => self.literal("false", Value::Bool(false)),
            Some(0x6E) => self.literal("null", Value::Null),
            _ => Err(self.unexpected()),
        }
    }
    fn literal(&mut self, word: &str, v: Value) -> Result<Value, String> {
        for b in word.bytes() {
            if self.peek() != Some(b as u16) {
                return Err(self.unexpected());
            }
            self.i += 1;
        }
        Ok(v)
    }
    fn nest(&mut self) -> Result<(), String> {
        self.depth += 1;
        // V8 throws a RangeError from deep recursion; this keeps the Rust stack safe well past any real input.
        if self.depth > 5000 {
            return Err("Maximum call stack size exceeded".into());
        }
        Ok(())
    }
    fn object(&mut self) -> Result<Value, String> {
        self.nest()?;
        self.i += 1;
        let mut m = Map::new();
        self.ws();
        if self.peek() == Some(0x7D) {
            self.i += 1;
            self.depth -= 1;
            return Ok(Value::Object(m));
        }
        let mut first = true;
        loop {
            if self.peek() != Some(0x22) {
                return Err(self.at(if first { "Expected property name or '}' in JSON" } else { "Expected double-quoted property name in JSON" }));
            }
            first = false;
            let k = self.string()?;
            self.ws();
            if self.peek() != Some(0x3A) {
                return Err(self.at("Expected ':' after property name in JSON"));
            }
            self.i += 1;
            self.ws();
            let v = self.value()?;
            m.insert(k, v);
            self.ws();
            match self.peek() {
                Some(0x2C) => {
                    self.i += 1;
                    self.ws();
                }
                Some(0x7D) => {
                    self.i += 1;
                    self.depth -= 1;
                    return Ok(Value::Object(m));
                }
                _ => return Err(self.at("Expected ',' or '}' after property value in JSON")),
            }
        }
    }
    fn array(&mut self) -> Result<Value, String> {
        self.nest()?;
        self.i += 1;
        let mut a = vec![];
        self.ws();
        if self.peek() == Some(0x5D) {
            self.i += 1;
            self.depth -= 1;
            return Ok(Value::Array(a));
        }
        loop {
            a.push(self.value()?);
            self.ws();
            match self.peek() {
                Some(0x2C) => {
                    self.i += 1;
                    self.ws();
                }
                Some(0x5D) => {
                    self.i += 1;
                    self.depth -= 1;
                    return Ok(Value::Array(a));
                }
                _ => return Err(self.at("Expected ',' or ']' after array element in JSON")),
            }
        }
    }
    fn string(&mut self) -> Result<String, String> {
        self.i += 1;
        let mut out: Vec<u16> = vec![];
        loop {
            let Some(c) = self.peek() else { return Err(self.at("Unterminated string in JSON")) };
            match c {
                0x22 => {
                    self.i += 1;
                    return Ok(String::from_utf16_lossy(&out));
                }
                0x5C => {
                    self.i += 1;
                    let Some(e) = self.peek() else { return Err("Unexpected end of JSON input".into()) };
                    let ch = match e {
                        0x22 | 0x5C | 0x2F => e,
                        0x62 => 0x08,
                        0x66 => 0x0C,
                        0x6E => 0x0A,
                        0x72 => 0x0D,
                        0x74 => 0x09,
                        0x75 => {
                            let mut v: u16 = 0;
                            for _ in 0..4 {
                                self.i += 1;
                                let d = self.peek().and_then(|h| char::from_u32(h as u32)).and_then(|h| h.to_digit(16));
                                let Some(d) = d else { return Err(self.at("Bad Unicode escape in JSON")) };
                                v = v * 16 + d as u16;
                            }
                            v
                        }
                        _ => return Err(self.at("Bad escaped character in JSON")),
                    };
                    out.push(ch);
                    self.i += 1;
                }
                0..=0x1F => return Err(self.at("Bad control character in string literal in JSON")),
                _ => {
                    out.push(c);
                    self.i += 1;
                }
            }
        }
    }
    fn number(&mut self) -> Result<Value, String> {
        let start = self.i;
        let digit = |c: Option<u16>| matches!(c, Some(0x30..=0x39));
        if self.peek() == Some(0x2D) {
            self.i += 1;
            if !digit(self.peek()) {
                return Err(self.at("No number after minus sign in JSON"));
            }
        }
        if self.peek() == Some(0x30) {
            self.i += 1;
            if digit(self.peek()) {
                return Err(self.at("Unexpected number in JSON"));
            }
        } else {
            while digit(self.peek()) {
                self.i += 1;
            }
        }
        if self.peek() == Some(0x2E) {
            self.i += 1;
            if !digit(self.peek()) {
                return Err(self.at("Unterminated fractional number in JSON"));
            }
            while digit(self.peek()) {
                self.i += 1;
            }
        }
        if matches!(self.peek(), Some(0x65 | 0x45)) {
            self.i += 1;
            if matches!(self.peek(), Some(0x2B | 0x2D)) {
                self.i += 1;
            }
            if !digit(self.peek()) {
                return Err(self.at("Exponent part is missing a number in JSON"));
            }
            while digit(self.peek()) {
                self.i += 1;
            }
        }
        let text = String::from_utf16_lossy(&self.u[start..self.i]);
        Ok(num(text.parse::<f64>().unwrap_or(f64::NAN)))
    }
}
