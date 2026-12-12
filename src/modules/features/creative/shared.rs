//! Port of `lifeline-ts/src/modules/features/creative/shared.ts` (319 lines of TypeScript).
//!
//! Creative and NFTs: the shared parts. Dates in the person's own zone, a small HTTP helper,
//! one calm daily sweep that merges every time-sensitive creative thing (a commission due,
//! an open call closing, a release step due) into a single ping, the brief lines that carry
//! everything else, the "cr:" buttons, and the one off switch, "stop creative pings".

use crate::base::chrono_nl::{self, Component, ParsingOption, ParsingReference};
use crate::base::plugins::{add_brief_section, add_buttons, add_cues, add_examples, add_rules, add_schema, ButtonReply};
use crate::base::scheduler::{on_job, push, schedule, NewJob, PushOpts, SchedulerDeps};
use crate::js::JsRegex;
use crate::policy::engine::{propose, Decision};
use crate::prelude::*;
use chrono::{LocalResult, Offset};
use std::future::Future;
use std::sync::{LazyLock, RwLock};

/// A regex built from pieces at runtime (`new RegExp(\`...${X}...\`)`), compiled once and kept for the process.
pub(crate) fn re_dyn(source: String, flags: &'static str) -> &'static JsRegex {
    let src: &'static str = Box::leak(source.into_boxed_str());
    Box::leak(Box::new(JsRegex::new(src, flags)))
}

/// `a.k` as a string (None when missing or not a string).
pub(crate) fn arg<'a>(a: &'a Value, k: &str) -> Option<&'a str> {
    a.get(k).and_then(Value::as_str)
}

/// `a.k` as a number (None when missing or not a number).
pub(crate) fn argf(a: &Value, k: &str) -> Option<f64> {
    a.get(k).and_then(Value::as_f64)
}

/// JS `Number(x)` of a JSON value (`undefined` is NaN, `null` is 0).
pub(crate) fn js_num_of(v: Option<&Value>) -> f64 {
    match v {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(b)) => f64::from(u8::from(*b)),
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => js_number(s),
        Some(_) => f64::NAN,
    }
}

/// JS `String(x)` of a JSON value (`undefined` for a missing one).
pub(crate) fn js_str_of(v: Option<&Value>) -> String {
    match v {
        None => "undefined".into(),
        Some(Value::Null) => "null".into(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => js_num_str(n.as_f64().unwrap_or(f64::NAN)),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => a.iter().map(|x| if x.is_null() { String::new() } else { js_str_of(Some(x)) }).collect::<Vec<_>>().join(","),
        Some(Value::Object(_)) => "[object Object]".into(),
    }
}

/// `encodeURIComponent(s)`.
pub(crate) fn encode_uri_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Replaces each `${NAME}` in a regex template with its piece, as a TypeScript template literal did.
pub(crate) fn tpl(t: &str, vars: &[(&str, &str)]) -> String {
    let mut s = t.to_string();
    for (k, v) in vars {
        s = s.replace(&format!("${{{k}}}"), v);
    }
    s
}

/* ---------------- HTTP ---------------- */

pub const UA: &str = "lifeline-bot/0.1 (personal assistant; read-only)";

/// A non-2xx answer: "`<hostname>` answered `<status>`".
#[derive(Debug, thiserror::Error)]
#[error("{host} answered {status}")]
pub struct HttpError {
    pub status: u16,
    pub url: String,
    host: String,
}

impl HttpError {
    pub fn new(status: u16, url: &str) -> HttpError {
        let host = url::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
        HttpError { status, url: url.to_string(), host }
    }
}

pub async fn get_json(url: &str, headers: &[(&str, &str)]) -> Result<Value> {
    let mut req = crate::base::http::client().get(url).header("user-agent", UA).header("accept", "application/json");
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let r = req.timeout(std::time::Duration::from_millis(12_000)).send().await?;
    if !r.status().is_success() {
        return Err(HttpError::new(r.status().as_u16(), url).into());
    }
    let body = r.text().await?;
    Ok(serde_json::from_str(&body)?)
}

/// A cached JSON body, or None when it's older than `max_age_ms`.
pub async fn cache_get(db: &Db, key: &str, max_age_ms: i64, now: DateTime<Utc>) -> Result<Option<Value>> {
    let Some(c) = db.one("SELECT body, at FROM crt_cache WHERE key=$1", params![key]).await? else { return Ok(None) };
    if let Some(at) = c.time("at")
        && now.timestamp_millis() - at.timestamp_millis() > max_age_ms {
            return Ok(None);
        }
    Ok(Some(c.json("body")))
}

pub async fn cache_put(db: &Db, key: &str, body: &Value, now: DateTime<Utc>) -> Result<()> {
    db.query(
        "INSERT INTO crt_cache (key, body, at) VALUES ($1,$2,$3) ON CONFLICT (key) DO UPDATE SET body=EXCLUDED.body, at=EXCLUDED.at",
        params![key, P::json(body), now],
    )
    .await?;
    Ok(())
}

/// Run `f` over `items`, `n` at a time; one failing item never stops the rest.
pub async fn in_batches<T, F, Fut>(items: Vec<T>, n: usize, f: F)
where
    F: Fn(T) -> Fut,
    Fut: Future<Output = Result<()>>,
{
    let mut it = items.into_iter().peekable();
    while it.peek().is_some() {
        let chunk: Vec<T> = it.by_ref().take(n.max(1)).collect();
        let results = futures::future::join_all(chunk.into_iter().map(&f)).await;
        for r in results {
            if let Err(e) = r {
                warn!(err = %e, "creative batch item failed");
            }
        }
    }
}

/* ---------------- secrets ---------------- */

/// A seed phrase or private key in what someone typed, said in plain words. None when there's none.
pub fn refuse_secret(texts: &[Option<&str>]) -> Option<String> {
    for t in texts.iter().flatten() {
        if t.is_empty() {
            continue;
        }
        if let Some(what) = crate::modules::features::safety::shared::looks_secret(t) {
            return Some(format!("That looks like {what}, so I haven't kept it and I never will. I only need names and public addresses for your mints. If it's real, move everything to a fresh wallet now; anyone who has seen it can empty the old one."));
        }
    }
    None
}

/* ---------------- dates, always in the person's own zone ---------------- */

/// The person's zone (UTC when the name isn't a zone).
pub(crate) fn tz_of(name: &str) -> Tz {
    name.parse::<Tz>().unwrap_or(Tz::UTC)
}

/// The zone's offset from UTC at `at`, in minutes (luxon's `offset`).
pub(crate) fn offset_min(tz: Tz, at: DateTime<Utc>) -> i32 {
    tz.offset_from_utc_datetime(&at.naive_utc()).fix().local_minus_utc() / 60
}

/// luxon `DateTime.fromObject({ year, month, day, hour, minute }, { zone })`: wall-clock time in a zone, with luxon's
/// way of settling a time that a clock change skips or repeats (first guess from the zone's offset right now).
pub(crate) fn wall_time(tz: Tz, y: i32, mo: u32, d: u32, h: u32, mi: u32) -> Option<DateTime<Utc>> {
    let local = NaiveDate::from_ymd_opt(y, mo, d)?.and_hms_opt(h, mi, 0)?;
    let local_ts = local.and_utc().timestamp_millis();
    let off = |ts: i64| offset_min(tz, from_ms(ts)) as i64;
    let o = off(now_ms());
    let mut utc_guess = local_ts - o * 60_000;
    let o2 = off(utc_guess);
    if o == o2 {
        return Some(from_ms(utc_guess));
    }
    utc_guess -= (o2 - o) * 60_000;
    let o3 = off(utc_guess);
    if o2 == o3 {
        return Some(from_ms(utc_guess));
    }
    Some(from_ms(local_ts - o2.min(o3) * 60_000))
}

fn iso_day(iso: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(&js_slice(iso, 0, Some(10)), "%Y-%m-%d").ok()
}

pub fn today_of(user: &User, now: DateTime<Utc>) -> String {
    crate::base::time::local_day(now, &user.tz)
}

/// `isoOf(string)`: the first ten characters.
pub fn iso_of_str(d: &str) -> String {
    js_slice(d, 0, Some(10))
}

/// `isoOf(Date)`: the server-zone (UTC) day.
pub fn iso_of_date(d: DateTime<Utc>) -> String {
    d.format("%Y-%m-%d").to_string()
}

pub fn add_days(iso: &str, n: i64) -> String {
    match iso_day(iso) {
        Some(d) => (d + Duration::days(n)).format("%Y-%m-%d").to_string(),
        None => "null".into(),
    }
}

/// Whole days from today (in the person's zone) to `iso`; NaN when `iso` isn't a day.
pub fn days_to(iso: &str, user: &User, now: DateTime<Utc>) -> f64 {
    match (iso_day(iso), iso_day(&today_of(user, now))) {
        (Some(a), Some(b)) => (a - b).num_days() as f64,
        _ => f64::NAN,
    }
}

/// "today", "tomorrow", "Thursday", "20 November", "3 March 2027".
pub fn say_day(iso: &str, user: &User, now: DateTime<Utc>) -> String {
    let d = days_to(iso, user, now);
    let Some(day) = iso_day(iso) else { return "Invalid DateTime".into() };
    if d == 0.0 {
        return "today".into();
    }
    if d == 1.0 {
        return "tomorrow".into();
    }
    if d == -1.0 {
        return "yesterday".into();
    }
    if d > 1.0 && d < 7.0 {
        return day.format("%A").to_string();
    }
    let same_year = iso_day(&today_of(user, now)).is_some_and(|t| t.year() == day.year());
    day.format(if same_year { "%-d %B" } else { "%-d %B %Y" }).to_string()
}

/// "Thu 20 Nov": short, for lists.
pub fn short_day(iso: &str) -> String {
    match iso_day(iso) {
        Some(d) => d.format("%a %-d %b").to_string(),
        None => "Invalid DateTime".into(),
    }
}

pub fn say_in(days: f64) -> String {
    if days == 0.0 {
        return "today".into();
    }
    if days == 1.0 {
        return "tomorrow".into();
    }
    if days < 0.0 {
        return if days == -1.0 { "yesterday".into() } else { format!("{} days ago", js_num_str(-days)) };
    }
    if days < 14.0 {
        return format!("in {} days", js_num_str(days));
    }
    if days < 60.0 {
        return format!("in {} weeks", js_num_str(js_round(days / 7.0)));
    }
    format!("in {} months", js_num_str(js_round(days / 30.4)))
}

fn reference(user: &User, now: DateTime<Utc>) -> (ParsingReference, ParsingOption) {
    let tz = tz_of(&user.tz);
    (ParsingReference { instant: now, timezone: Some(offset_min(tz, now)) }, ParsingOption { forward_date: true })
}

/// A day someone typed ("Friday", "20 Nov", "3 March"), as a local ISO day.
pub fn parse_day(text: &str, user: &User, now: DateTime<Utc>) -> Option<String> {
    let t = js_re!(r"^(?:on|by|the|before|until)\s+", "i").replace(js_trim(text), "");
    let t = js_re!(r"\bthe\s+(?=\d)", "i").replace(&t, "");
    let (r, o) = reference(user, now);
    let r = chrono_nl::parse(&t, r, o).into_iter().next()?;
    Some(r.start.date().with_timezone(&tz_of(&user.tz)).format("%Y-%m-%d").to_string())
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Moment {
    pub at: DateTime<Utc>,
    pub timed: bool,
    pub utc: bool,
}

/// A moment someone typed: "3 Nov 18:00 UTC", "5pm my time", "Friday". `timed` is false when only a day was given
/// (then it sits at 09:00 their time); `utc` is true when they gave the time in UTC or GMT, so we can say both.
pub fn parse_moment(text: &str, user: &User, now: DateTime<Utc>) -> Option<Moment> {
    let utc = js_re!(r"\b(?:utc|gmt)\b|\d\s*z\b", "i").test(text);
    let t = js_re!(r"\b(?:my|your|our|local)\s+time\b|\blocal\b", "gi").replace(text, " ");
    let t = js_re!(r"(\d)\s*z\b", "gi").replace(&t, "$1 UTC");
    let t = js_re!(r"\s+", "g").replace(&t, " ");
    let t = js_trim(&t);
    let (rf, o) = reference(user, now);
    let r = chrono_nl::parse(t, rf, o).into_iter().next()?;
    let timed = r.start.is_certain(Component::Hour);
    let tz = tz_of(&user.tz);
    // chrono was given today's offset; across a clock change (summer time) that's an hour out. Unless they named a zone,
    // read the day and time they typed as wall-clock time in their own zone, on that date.
    let wall = |h: i32, min: i32| -> Option<DateTime<Utc>> {
        wall_time(
            tz,
            r.start.get(Component::Year)?,
            r.start.get(Component::Month)? as u32,
            r.start.get(Component::Day)? as u32,
            h as u32,
            min as u32,
        )
    };
    let mut at = if r.start.is_certain(Component::TimezoneOffset) {
        r.start.date()
    } else {
        wall(r.start.get(Component::Hour).unwrap_or(9), r.start.get(Component::Minute).unwrap_or(0))?
    };
    if !timed {
        at = wall(9, 0)?;
    }
    Some(Moment { at, timed, utc: utc && timed })
}

/// "Tue 3 Nov at 19:00 your time (18:00 UTC)", "Friday", "today at 17:00".
pub fn say_moment(at: DateTime<Utc>, timed: bool, utc: bool, user: &User, now: DateTime<Utc>) -> String {
    let tz = tz_of(&user.tz);
    let local = at.with_timezone(&tz);
    let local_iso = local.format("%Y-%m-%d").to_string();
    let day = say_day(&local_iso, user, now);
    let day_words = if js_re!(r"^(?:today|tomorrow|yesterday|[A-Z][a-z]+day)$").test(&day) { day } else { local.format("%a %-d %b").to_string() };
    if !timed {
        return day_words;
    }
    let clock = local.format("%H:%M").to_string();
    if !utc {
        return format!("{day_words} at {clock}");
    }
    if offset_min(tz, at) == 0 {
        return format!("{day_words} at {clock} UTC");
    }
    let u_day = if at.format("%Y-%m-%d").to_string() != local_iso { format!("{} ", at.format("%a %-d %b")) } else { String::new() };
    format!("{day_words} at {clock} your time ({u_day}{} UTC)", at.format("%H:%M"))
}

/* ---------------- words ---------------- */

const NUM_WORDS: [(&str, f64); 14] = [
    ("a", 1.0), ("an", 1.0), ("one", 1.0), ("two", 2.0), ("three", 3.0), ("four", 4.0), ("five", 5.0), ("six", 6.0), ("seven", 7.0),
    ("eight", 8.0), ("nine", 9.0), ("ten", 10.0), ("twelve", 12.0), ("twenty", 20.0),
];
pub const COUNT: &str = "(\\d{1,5}|an?|one|two|three|four|five|six|seven|eight|nine|ten|twelve|twenty)";

pub fn count_of(w: Option<&str>) -> Option<f64> {
    let w = w.filter(|w| !w.is_empty())?;
    if js_re!(r"^\d+$").test(w) {
        return Some(js_number(w));
    }
    let l = w.to_lowercase();
    NUM_WORDS.iter().find(|(k, _)| *k == l).map(|(_, v)| *v)
}

pub fn cap(s: &str) -> String {
    cap_first(s)
}

/// `plural(n, one, many = one + "s")`
pub fn plural(n: f64, one: &str, many: Option<&str>) -> String {
    let word = if n == 1.0 { one.to_string() } else { many.map(str::to_string).unwrap_or_else(|| format!("{one}s")) };
    format!("{} {word}", js_num_str(n))
}

pub fn list_words(xs: &[String]) -> String {
    if xs.len() <= 1 {
        return xs.join("");
    }
    format!("{} and {}", xs[..xs.len() - 1].join(", "), xs[xs.len() - 1])
}

pub fn clean(s: &str) -> String {
    let t = js_re!(r"^(?:the|my|our|a|an)\s+", "i").replace(js_trim(s), "");
    let t = js_re!(r"[.?!,;:]+$").replace(&t, "");
    js_trim(&t).to_string()
}

/// ICU's rounding (on the shortest decimal form of the number, halves away from zero): integer and fraction digits.
fn icu_round(a: f64, frac_digits: usize) -> (String, String) {
    let s = format!("{a}");
    let (ip, fp) = s.split_once('.').unwrap_or((&s, ""));
    if fp.len() <= frac_digits {
        return (ip.to_string(), fp.trim_end_matches('0').to_string());
    }
    let mut digits: Vec<u8> = format!("{ip}{}", &fp[..frac_digits]).bytes().map(|b| b - b'0').collect();
    if fp.as_bytes()[frac_digits] >= b'5' {
        let mut i = digits.len();
        loop {
            if i == 0 {
                digits.insert(0, 1);
                break;
            }
            i -= 1;
            if digits[i] == 9 {
                digits[i] = 0;
            } else {
                digits[i] += 1;
                break;
            }
        }
    }
    let all: String = digits.iter().map(|d| (d + b'0') as char).collect();
    let (i, f) = all.split_at(all.len() - frac_digits);
    let i = i.trim_start_matches('0');
    (if i.is_empty() { "0".into() } else { i.to_string() }, f.trim_end_matches('0').to_string())
}

fn group(int: &str) -> String {
    let b = int.as_bytes();
    let mut out = String::with_capacity(b.len() + b.len() / 3);
    for (i, c) in b.iter().enumerate() {
        if i > 0 && (b.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(*c as char);
    }
    out
}

/// `n.toLocaleString("en-US", { maximumFractionDigits })`.
pub(crate) fn locale_num(n: f64, max_frac: usize) -> String {
    if n.is_nan() {
        return "NaN".into();
    }
    if n.is_infinite() {
        return if n > 0.0 { "∞".into() } else { "-∞".into() };
    }
    let (i, f) = icu_round(n.abs(), max_frac);
    let body = if f.is_empty() { group(&i) } else { format!("{}.{f}", group(&i)) };
    if n < 0.0 && body != "0" { format!("-{body}") } else { body }
}

/// A plain amount: 1.5, 0.08, 12,345.6.
pub fn num(n: f64) -> String {
    if !n.is_finite() {
        return "?".into();
    }
    let a = n.abs();
    if a == 0.0 {
        return "0".into();
    }
    if a >= 1000.0 {
        return locale_num(n, 2);
    }
    if a >= 1.0 {
        return js_num_str(js_number(&to_fixed(n, 4)));
    }
    // toLocaleString with maximumSignificantDigits 3 (significant digits win over the fraction limit)
    let s = format!("{a}");
    let fp = s.split_once('.').map(|(_, f)| f).unwrap_or("");
    let lead = fp.bytes().position(|b| b != b'0').unwrap_or(0);
    let (i, f) = icu_round(a, lead + 3);
    let body = if f.is_empty() { group(&i) } else { format!("{}.{f}", group(&i)) };
    if n < 0.0 { format!("-{body}") } else { body }
}

/// The rows whose name best matches what someone typed: exact, then starts-with, then contains.
/// `fields` gives a row's name fields (`r[f]`, None for null).
pub fn by_name<T: Clone>(rows: &[T], fields: impl Fn(&T) -> Vec<Option<String>>, typed: &str) -> Vec<T> {
    let q = js_re!(r"'s\b", "g").replace(&clean(typed).to_lowercase(), "");
    if q.is_empty() {
        return Vec::new();
    }
    let vals = |r: &T| -> Vec<String> { fields(r).into_iter().map(|v| v.unwrap_or_default().to_lowercase()).filter(|v| !v.is_empty()).collect() };
    let words: Vec<String> = js_re!(r"\s+").split(&q).into_iter().filter(|w| js_len(w) > 1 && !js_re!(r"^(?:the|for|my|of)$").test(w)).collect();
    let tiers: [&dyn Fn(&T) -> bool; 4] = [
        &|r| vals(r).contains(&q) || vals(r).join(" ") == q,
        &|r| vals(r).iter().any(|v| v.starts_with(q.as_str()) || q.starts_with(v.as_str())),
        &|r| vals(r).iter().any(|v| v.contains(q.as_str()) || q.contains(v.as_str())),
        &|r| !words.is_empty() && words.iter().all(|w| vals(r).iter().any(|v| v.contains(w.as_str()))),
    ];
    for t in tiers {
        let hit: Vec<T> = rows.iter().filter(|r| t(r)).cloned().collect();
        if !hit.is_empty() {
            return hit;
        }
    }
    Vec::new()
}

/* ---------------- prefs ---------------- */

pub async fn set_prefs(db: &Db, user: &mut User, patch: Map<String, Value>) -> Result<()> {
    db.query("UPDATE users SET prefs = prefs || $2::jsonb WHERE id=$1", params![user.id, P::json(&patch)]).await?;
    for (k, v) in patch {
        user.prefs.insert(k, v);
    }
    Ok(())
}

/* ---------------- pings, at most one a day, merged ---------------- */

pub async fn was_pinged(db: &Db, user_id: i64, key: &str) -> Result<bool> {
    Ok(db.one("SELECT 1 FROM crt_pings WHERE user_id=$1 AND key=$2", params![user_id, key]).await?.is_some())
}

pub async fn mark_pinged(db: &Db, user_id: i64, keys: &[String]) -> Result<()> {
    for k in keys {
        db.query("INSERT INTO crt_pings (user_id, key) VALUES ($1,$2) ON CONFLICT DO NOTHING", params![user_id, k]).await?;
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq)]
pub struct SweepItem {
    pub key: String,
    pub text: String,
    pub button: Option<Button>,
}

pub type Pinger = Arc<dyn Fn(Db, User, String, DateTime<Utc>) -> BoxFuture<'static, Result<Vec<SweepItem>>> + Send + Sync>;
static PINGERS: LazyLock<RwLock<Vec<(String, Pinger)>>> = LazyLock::new(Default::default);

/// A feature's time-sensitive things for today (a commission due in 3 days, a call closing tomorrow).
pub fn add_pinger<F, Fut>(feature: &str, f: F)
where
    F: Fn(Db, User, String, DateTime<Utc>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Vec<SweepItem>>> + Send + 'static,
{
    let p: Pinger = Arc::new(move |a, b, c, d| Box::pin(f(a, b, c, d)));
    PINGERS.write().unwrap_or_else(|e| e.into_inner()).push((feature.to_string(), p));
}

pub const STOP_LINE: &str = "Say \"stop creative pings\" to keep these to your morning brief.";

/// The person's own daily creative check, created the first time they keep something with a date.
pub async fn ensure_daily(db: &Db, user: &User) -> Result<()> {
    let j = db.one("SELECT id, tz FROM jobs WHERE user_id=$1 AND kind='crt_daily' AND active LIMIT 1", params![user.id]).await?;
    let Some(j) = j else {
        schedule(db, NewJob { user_id: Some(user.id), kind: "crt_daily".into(), cron: Some("17 9 * * *".into()), tz: Some(user.tz.clone()), ..Default::default() }).await?;
        return Ok(());
    };
    if j.str("tz").as_deref() != Some(user.tz.as_str()) {
        db.query("UPDATE jobs SET tz=$2 WHERE id=$1", params![j.int("id"), user.tz.clone()]).await?;
    }
    Ok(())
}

/// Everything time-sensitive today, one line per feature, in one message, at most once a day. Returns what was sent, or None.
pub async fn creative_sweep(deps: &SchedulerDeps, user: &User, now: DateTime<Utc>) -> Result<Option<String>> {
    if user.pref("crtQuiet") == &Value::Bool(true) {
        return Ok(None);
    }
    let today = today_of(user, now);
    if was_pinged(&deps.db, user.id, &format!("sweep:{today}")).await? {
        return Ok(None);
    }
    struct Part {
        text: String,
        keys: Vec<String>,
        button: Option<Button>,
    }
    let mut parts: Vec<Part> = Vec::new();
    let pingers: Vec<(String, Pinger)> = PINGERS.read().unwrap_or_else(|e| e.into_inner()).clone();
    for (f, pf) in pingers {
        let items = match pf(deps.db.clone(), user.clone(), today.clone(), now).await {
            Ok(v) => v,
            Err(e) => {
                warn!(err = %e, f = %f, "creative pinger failed");
                Vec::new()
            }
        };
        let mut fresh: Vec<SweepItem> = Vec::new();
        for it in items {
            if !was_pinged(&deps.db, user.id, &it.key).await? {
                fresh.push(it);
            }
        }
        if !fresh.is_empty() {
            parts.push(Part {
                text: fresh.iter().map(|x| x.text.as_str()).collect::<Vec<_>>().join(" "),
                keys: fresh.iter().map(|x| x.key.clone()).collect(),
                button: fresh.iter().find_map(|x| x.button.clone()),
            });
        }
    }
    if parts.is_empty() {
        return Ok(None);
    }
    let body = if parts.len() == 1 {
        parts[0].text.clone()
    } else {
        format!("A few creative things today:\n{}", parts.iter().map(|p| format!("- {}", p.text)).collect::<Vec<_>>().join("\n"))
    };
    let text = format!("{body}\n\n{STOP_LINE}");
    let buttons: Vec<Button> = parts.iter().filter_map(|p| p.button.clone()).take(3).collect();
    let ok = push(deps, user, "creative", &text, PushOpts { exempt: false, buttons: if buttons.is_empty() { None } else { Some(buttons) }, now: Some(now) }).await?;
    if !ok {
        return Ok(None);
    }
    let mut keys: Vec<String> = parts.iter().flat_map(|p| p.keys.clone()).collect();
    keys.push(format!("sweep:{today}"));
    mark_pinged(&deps.db, user.id, &keys).await?;
    Ok(Some(text))
}

/* ---------------- the brief ---------------- */

#[derive(Debug, Clone, PartialEq)]
pub struct BriefItem {
    pub p: f64,
    pub text: String,
    pub group: Option<String>,
}

impl BriefItem {
    pub fn new(p: f64, text: impl Into<String>) -> BriefItem {
        BriefItem { p, text: text.into(), group: None }
    }
}

pub type Collector = Arc<dyn Fn(Db, User, DateTime<Utc>, bool) -> BoxFuture<'static, Result<Vec<BriefItem>>> + Send + Sync>;
static COLLECTORS: LazyLock<RwLock<Vec<Collector>>> = LazyLock::new(Default::default);

pub fn add_brief_items<F, Fut>(f: F)
where
    F: Fn(Db, User, DateTime<Utc>, bool) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Vec<BriefItem>>> + Send + 'static,
{
    let c: Collector = Arc::new(move |a, b, c, d| Box::pin(f(a, b, c, d)));
    COLLECTORS.write().unwrap_or_else(|e| e.into_inner()).push(c);
}

fn sentence(s: &str) -> String {
    if js_re!(r"[.?!]$").test(s) { s.to_string() } else { format!("{s}.") }
}

/* ---------------- buttons ---------------- */

pub type ButtonFn = Arc<dyn Fn(Ctx, Vec<String>) -> BoxFuture<'static, Result<ButtonReply>> + Send + Sync>;
static BUTTON_FNS: LazyLock<RwLock<Vec<(String, ButtonFn)>>> = LazyLock::new(Default::default);

/// A button "cr:<name>:..." comes to `f` with the parts after the name.
pub fn add_cr_button<F, Fut>(name: &str, f: F)
where
    F: Fn(Ctx, Vec<String>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<ButtonReply>> + Send + 'static,
{
    let b: ButtonFn = Arc::new(move |c, p| Box::pin(f(c, p)));
    let mut g = BUTTON_FNS.write().unwrap_or_else(|e| e.into_inner());
    match g.iter_mut().find(|(k, _)| k == name) {
        Some(slot) => slot.1 = b,
        None => g.push((name.to_string(), b)),
    }
}

/// How another action's decision reads as a reply (used when a sentence belongs to another feature after all).
pub async fn render(ctx: &Ctx, d: Decision) -> Result<ButtonReply> {
    Ok(match d {
        Decision::Ran { reply, undo_id, extra } => {
            let mut buttons: Vec<Button> = extra.and_then(|e| e.buttons).unwrap_or_default();
            if let Some(id) = undo_id.filter(|id| *id != 0) {
                buttons.push(Button::new("Undo", format!("undo:{id}")));
            }
            ButtonReply { text: reply, buttons: Some(buttons), ..Default::default() }
        }
        Decision::Pending { pending_id, echo } => ButtonReply {
            text: format!("{echo}\n\nGo ahead? This waits ten minutes for a yes."),
            buttons: Some(vec![Button::new("Yes, go ahead", format!("confirm:{pending_id}")), Button::new("No", format!("cancel:{pending_id}"))]),
            ..Default::default()
        },
        Decision::Ask { reply, thread } => {
            crate::intent::thread::set_thread(&ctx.db, &ctx.user, Some(&thread)).await?;
            ButtonReply::text(reply)
        }
        Decision::Refused { reply } | Decision::Error { reply } => ButtonReply::text(reply),
    })
}

pub async fn run_other(ctx: &Ctx, action: &str, args: Value) -> Result<ButtonReply> {
    let d = propose(ctx, action, args).await?;
    render(ctx, d).await
}

/* ---------------- a short model call, only where it earns its cost ---------------- */

/// `think(db, user, instruction, max = 160)`
pub async fn think(db: &Db, user: &User, instruction: &str, max: u32) -> Result<Option<String>> {
    use crate::intent::providers::{complete, provider_name, CompleteOpts, Msg};
    if provider_name().is_none() || crate::base::budget::over_budget(db, user.id).await? {
        return Ok(None);
    }
    let opts = CompleteOpts {
        system: "You are lifeline, a calm personal assistant for creative people. Plain sentences, no emoji, no em dashes, no preamble.".into(),
        messages: vec![Msg::user(instruction)],
        max_tokens: Some(max),
        ..Default::default()
    };
    let Some(r) = complete(opts, None).await else { return Ok(None) };
    if r.text.is_empty() {
        return Ok(None);
    }
    if let Err(e) = crate::base::budget::record_usage(db, user.id, r.usage.input, r.usage.output).await {
        warn!(err = %e, "creative model call failed");
        return Ok(None);
    }
    Ok(Some(js_trim(&r.text).replace('\u{2014}', ", ")))
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    add_schema("CREATE TABLE IF NOT EXISTS crt_pings (user_id INT NOT NULL REFERENCES users(id), key TEXT NOT NULL, at TIMESTAMPTZ DEFAULT now(), PRIMARY KEY (user_id, key))");
    add_schema("CREATE TABLE IF NOT EXISTS crt_cache (key TEXT PRIMARY KEY, body JSONB, at TIMESTAMPTZ NOT NULL DEFAULT now())");

    on_job("crt_daily", |job, deps| async move {
        let Some(user) = deps.get_user(job.user_id.unwrap_or_default()).await else { return Ok(()) };
        if job.tz.as_deref() != Some(user.tz.as_str()) {
            deps.db.query("UPDATE jobs SET tz=$2 WHERE id=$1", params![job.id, user.tz.clone()]).await?;
        }
        creative_sweep(&deps, &user, Utc::now()).await?;
        Ok(())
    });

    // At most two lines: the most pressing thing on its own, then the rest joined.
    add_brief_section("creative", 22.0, |db, user, now, opts| async move {
        let mut all: Vec<BriefItem> = Vec::new();
        let collectors: Vec<Collector> = COLLECTORS.read().unwrap_or_else(|e| e.into_inner()).clone();
        for f in collectors {
            match f(db.clone(), user.clone(), now, opts.peek).await {
                Ok(v) => all.extend(v),
                Err(e) => warn!(err = %e, "creative brief failed"),
            }
        }
        if all.is_empty() {
            return Ok(Vec::new());
        }
        all.sort_by(|a, b| a.p.partial_cmp(&b.p).unwrap_or(std::cmp::Ordering::Equal));
        if all.len() <= 2 {
            return Ok(all.iter().map(|x| sentence(&x.text)).collect());
        }
        let rest: Vec<String> = all[1..].iter().map(|x| js_re!(r"\.$").replace(&x.text, "")).collect();
        let joined = if rest.len() <= 3 { rest.join("; ") } else { format!("{}; and {} more", rest[..3].join("; "), rest.len() - 3) };
        Ok(vec![sentence(&all[0].text), sentence(&format!("Also: {joined}"))])
    });

    add_buttons("cr", |db, user, data, now| async move {
        let mut it = data.split(':');
        it.next();
        let name = it.next().unwrap_or_default().to_string();
        let parts: Vec<String> = it.map(str::to_string).collect();
        let f = BUTTON_FNS.read().unwrap_or_else(|e| e.into_inner()).iter().find(|(k, _)| *k == name).map(|(_, f)| f.clone());
        let Some(f) = f else { return Ok(ButtonReply::text("That button doesn't do anything any more.")) };
        f(Ctx::new(db, user, now).with_source(format!("[button {data}]")), parts).await
    });

    crate::policy::registry::register(vec![
        Action::new("creative.quiet", 1, r#"Turn the daily creative ping off or back on (commission deadlines, open calls closing, release steps due). Off means they wait for the morning brief instead. Mint reminders the person set are not affected."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"on":{"type":"boolean"}},"required":["on"]}"#)
            .run(|a, mut ctx| async move {
                let on = a["on"].as_bool().unwrap_or(false);
                let prev = ctx.user.pref("crtQuiet") == &Value::Bool(true);
                set_prefs(&ctx.db, &mut ctx.user, obj! { "crtQuiet" => !on }).await?;
                let reply = if on {
                    "Creative pings are back on. At most one a day, and only when a date is close."
                } else {
                    "No more creative pings. Deadlines and steps will wait for your morning brief. Say \"creative pings on\" to bring them back."
                };
                Ok(ActionResult::reply(reply).with_undo(json!({ "prev": prev })))
            })
            .undo(|p, mut ctx| async move {
                set_prefs(&ctx.db, &mut ctx.user, obj! { "crtQuiet" => p.get("prev").cloned() }).await?;
                Ok("Back how it was.".to_string())
            }),
    ]);

    add_rules(vec![
        rule(js_re!(r"^(?:stop|no more|mute|pause|turn off)(?: the| my)? (?:creative|art|commission|open call|release) (?:pings|reminders|nudges|alerts|notifications)$", "i"), |_| {
            Some(Intent::new("creative.quiet", obj! { "on" => false }))
        }),
        rule(js_re!(r"^(?:turn on|resume|unmute|start)(?: the| my)? (?:creative|art) (?:pings|reminders|nudges)$|^(?:creative|art) (?:pings|reminders|nudges) (?:back )?on$", "i"), |_| {
            Some(Intent::new("creative.quiet", obj! { "on" => true }))
        }),
    ]);
    add_examples("creative.quiet", &["stop creative pings", "stop the commission reminders", "creative pings on"]);
    add_cues("creative", &["creative pings", "stop creative", "commission reminders", "release reminders"]);
}
