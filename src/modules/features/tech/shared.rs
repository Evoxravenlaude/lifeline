//! Port of `lifeline-ts/src/modules/features/tech/shared.ts` (242 lines of TypeScript).
//!
//! Shared pieces for Work, code and crypto: HTTP and JSON-RPC helpers, the chains we read,
//! address and secret detection, and the outbox that merges every alert from this area into
//! one message (or one brief line) instead of a ping per event.
//!
//! Alert levels, from calmest to loudest:
//!   brief   only ever in the morning brief
//!   daily   may ping, at most once per feature per day; the rest waits for the brief
//!   live    pings through push() as usual (quiet hours, calm mode, quiet days and the daily cap all apply)
//!   urgent  something the person asked to hear about in real time (their site is down, their own
//!           reminder, a threshold they set). Quiet hours, quiet days and calm mode still hold it;
//!           only the daily cap is skipped.
//! Whatever can't go out waits and is retried, and lands in the brief if it's still waiting.
//!
//! Besides the TypeScript exports, this file holds the small JavaScript-value helpers the other tech files
//! share (`String(x)`, `Number(x)`, `BigInt(x)`, `toLocaleString`, `encodeURIComponent`, `JSON.stringify`).
#![allow(unused_imports)]

use crate::base::plugins::add_schema;
use crate::base::scheduler::{push, PushOpts, SchedulerDeps};
use crate::base::time::{in_quiet_hours, local_day};
use crate::prelude::*;
use num_bigint::BigInt;
use num_traits::{ToPrimitive, Zero};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::LazyLock;

pub const UA: &str = "lifeline-bot/0.1 (personal assistant; read-only)";

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    add_schema("CREATE TABLE IF NOT EXISTS tech_outbox (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), feature TEXT NOT NULL, level TEXT NOT NULL, text TEXT NOT NULL, button JSONB, created_at TIMESTAMPTZ NOT NULL DEFAULT now(), sent_at TIMESTAMPTZ, briefed_at TIMESTAMPTZ)");
    add_schema("CREATE INDEX IF NOT EXISTS tech_outbox_user ON tech_outbox (user_id, sent_at)");
    add_schema("CREATE TABLE IF NOT EXISTS tech_pings (user_id INT NOT NULL REFERENCES users(id), feature TEXT NOT NULL, day TEXT NOT NULL, PRIMARY KEY (user_id, feature, day))");
    add_schema("CREATE TABLE IF NOT EXISTS tech_cache (key TEXT PRIMARY KEY, etag TEXT, body JSONB, at TIMESTAMPTZ NOT NULL DEFAULT now())");

    /* Everything that didn't go out as a ping, as at most two lines: one for work, one for crypto. Shown for 12 hours, then gone. */
    crate::base::plugins::add_brief_section("tech", 35.0, |db, user, now, opts| async move {
        let rows = db
            .query(
                "SELECT id, feature, text, briefed_at FROM tech_outbox WHERE user_id=$1 AND sent_at IS NULL AND created_at > $2 AND (briefed_at IS NULL OR briefed_at > $3) ORDER BY id LIMIT 20",
                params![user.id, now - Duration::milliseconds(36 * 3_600_000), now - Duration::milliseconds(12 * 3_600_000)],
            )
            .await?;
        if rows.is_empty() {
            return Ok(vec![]);
        }
        if !opts.peek {
            let ids: Vec<i64> = rows.iter().map(|r| r.int("id")).collect();
            db.query("UPDATE tech_outbox SET briefed_at=$2 WHERE id = ANY($1::int[]) AND briefed_at IS NULL", params![ids, now]).await?;
        }
        let clean = |t: &str| -> String {
            let t = js_re!(r"\n+https?:\/\/\S+", "g").replace(t, "");
            let t = js_re!(r"\.$").replace(&t, "");
            t.split('\n').next().unwrap_or("").to_string()
        };
        let dev: Vec<String> = rows.iter().filter(|r| DEV_FEATURES.contains(&r.string("feature").as_str())).map(|r| clean(&r.string("text"))).collect();
        let crypto: Vec<String> = rows.iter().filter(|r| !DEV_FEATURES.contains(&r.string("feature").as_str())).map(|r| clean(&r.string("text"))).collect();
        let out = [
            if !dev.is_empty() { sentence(&format!("Work: {}", join_up(&dev, 3))) } else { String::new() },
            if !crypto.is_empty() { sentence(&format!("Crypto: {}", join_up(&crypto, 3))) } else { String::new() },
        ];
        Ok(out.into_iter().filter(|s| !s.is_empty()).collect())
    });
}

/* ---------- JavaScript values ---------- */

/// `String(x)` / `${x}` for a JSON value; `None` is JS `undefined`.
pub fn jstr(v: Option<&Value>) -> String {
    match v {
        None => "undefined".into(),
        Some(Value::Null) => "null".into(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Number(n)) => js_num_str(n.as_f64().unwrap_or(f64::NAN)),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => a.iter().map(|x| if x.is_null() { String::new() } else { jstr(Some(x)) }).collect::<Vec<_>>().join(","),
        Some(Value::Object(_)) => "[object Object]".into(),
    }
}

/// `Number(x)` for a JSON value; `None` is JS `undefined` (NaN).
pub fn jnum(v: Option<&Value>) -> f64 {
    match v {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(b)) => if *b { 1.0 } else { 0.0 },
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => js_number(s),
        Some(Value::Array(a)) => match a.len() {
            0 => 0.0,
            1 => js_number(&jstr(Some(&a[0]))),
            _ => f64::NAN,
        },
        Some(Value::Object(_)) => f64::NAN,
    }
}

/// JS truthiness of an optional value (`undefined` is falsy).
pub fn jtruthy(v: Option<&Value>) -> bool {
    v.is_some_and(truthy)
}

/// `a ?? b`: the value unless it's null or undefined.
pub fn nn(v: Option<&Value>) -> Option<&Value> {
    v.filter(|x| !x.is_null())
}

/// `a || b` on values.
pub fn or<'a>(a: Option<&'a Value>, b: Option<&'a Value>) -> Option<&'a Value> {
    if jtruthy(a) { a } else { b }
}

/// `x?.length` as a number (strings in UTF-16 units, arrays); 0 when there's no length.
pub fn jlen(v: Option<&Value>) -> usize {
    match v {
        Some(Value::String(s)) => js_len(s),
        Some(Value::Array(a)) => a.len(),
        _ => 0,
    }
}

/// A JS array value as a slice (anything else reads as empty).
pub fn arr(v: Option<&Value>) -> &[Value] {
    match v {
        Some(Value::Array(a)) => a,
        _ => &[],
    }
}

/// `BigInt(x)`: integer strings (decimal, 0x, 0o, 0b; trimmed, "" is 0) and integral numbers.
pub fn js_bigint(v: Option<&Value>) -> Result<BigInt> {
    match v {
        Some(Value::String(s)) => bigint_of_str(s).ok_or_else(|| anyhow!("Cannot convert {s} to a BigInt")),
        Some(Value::Number(n)) => {
            let f = n.as_f64().unwrap_or(f64::NAN);
            if f.is_finite() && f.fract() == 0.0 {
                if let Some(i) = n.as_i64() {
                    return Ok(BigInt::from(i));
                }
                if let Some(u) = n.as_u64() {
                    return Ok(BigInt::from(u));
                }
                return bigint_of_str(&format!("{f:.0}")).ok_or_else(|| anyhow!("Cannot convert {} to a BigInt", js_num_str(f)));
            }
            bail!("The number {} cannot be converted to a BigInt because it is not an integer", js_num_str(f))
        }
        Some(Value::Bool(b)) => Ok(BigInt::from(*b as u8)),
        Some(other) => bail!("Cannot convert {} to a BigInt", jstr(Some(other))),
        None => bail!("Cannot convert undefined to a BigInt"),
    }
}

/// `BigInt(s)` for a string, None where JS throws a SyntaxError.
pub fn bigint_of_str(s: &str) -> Option<BigInt> {
    let t = js_trim(s);
    if t.is_empty() {
        return Some(BigInt::zero());
    }
    let lower = t.to_ascii_lowercase();
    for (p, radix) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        if let Some(rest) = lower.strip_prefix(p) {
            if rest.is_empty() || !rest.chars().all(|c| c.is_digit(radix)) {
                return None;
            }
            return BigInt::parse_bytes(rest.as_bytes(), radix);
        }
    }
    let (neg, body) = match t.as_bytes()[0] {
        b'-' => (true, &t[1..]),
        b'+' => (false, &t[1..]),
        _ => (false, t),
    };
    if body.is_empty() || !body.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n = BigInt::parse_bytes(body.as_bytes(), 10)?;
    Some(if neg { -n } else { n })
}

/// `Number(bigint)`: the nearest double.
pub fn big_f64(b: &BigInt) -> f64 {
    b.to_f64().unwrap_or(f64::NAN)
}

/// `encodeURIComponent(s)`.
pub fn encode_uri_component(s: &str) -> String {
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

/// `JSON.stringify(v, null, indent)` (indent 0 is the compact form): numbers as JS prints them, object keys in
/// JS property order (array-index keys first, ascending, then the rest as inserted).
pub fn js_stringify(v: &Value, indent: usize) -> String {
    let mut out = String::new();
    write_json(v, indent, 0, &mut out);
    out
}

fn is_index_key(k: &str) -> bool {
    if k == "0" {
        return true;
    }
    !k.is_empty() && !k.starts_with('0') && k.bytes().all(|b| b.is_ascii_digit()) && k.len() <= 10 && k.parse::<u64>().is_ok_and(|n| n < 4_294_967_295)
}

fn write_json(v: &Value, indent: usize, depth: usize, out: &mut String) {
    let pad = |d: usize| " ".repeat(indent * d);
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            let f = n.as_f64().unwrap_or(f64::NAN);
            out.push_str(&if f.is_finite() { js_num_str(f) } else { "null".into() });
        }
        Value::String(s) => out.push_str(&serde_json::to_string(s).unwrap_or_default()),
        Value::Array(a) => {
            if a.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                if indent > 0 {
                    out.push('\n');
                    out.push_str(&pad(depth + 1));
                }
                write_json(x, indent, depth + 1, out);
            }
            if indent > 0 {
                out.push('\n');
                out.push_str(&pad(depth));
            }
            out.push(']');
        }
        Value::Object(m) => {
            if m.is_empty() {
                out.push_str("{}");
                return;
            }
            let mut idx: Vec<(&String, &Value)> = m.iter().filter(|(k, _)| is_index_key(k)).collect();
            idx.sort_by_key(|(k, _)| k.parse::<u64>().unwrap_or(0));
            let rest = m.iter().filter(|(k, _)| !is_index_key(k));
            out.push('{');
            for (i, (k, x)) in idx.into_iter().chain(rest).enumerate() {
                if i > 0 {
                    out.push(',');
                }
                if indent > 0 {
                    out.push('\n');
                    out.push_str(&pad(depth + 1));
                }
                out.push_str(&serde_json::to_string(k).unwrap_or_default());
                out.push(':');
                if indent > 0 {
                    out.push(' ');
                }
                write_json(x, indent, depth + 1, out);
            }
            if indent > 0 {
                out.push('\n');
                out.push_str(&pad(depth));
            }
            out.push('}');
        }
    }
}

/// `n.toLocaleString("en-US", { maximumFractionDigits | maximumSignificantDigits })`: ICU rounds the shortest
/// decimal form of the double, half away from zero, drops trailing zeros and groups thousands with commas.
/// With neither limit given, the default is three fraction digits.
pub fn locale_en(n: f64, max_frac: Option<usize>, max_sig: Option<usize>) -> String {
    if n.is_nan() {
        return "NaN".into();
    }
    if n.is_infinite() {
        return if n > 0.0 { "∞".into() } else { "-∞".into() };
    }
    let neg = n.is_sign_negative();
    let a = n.abs();
    // Shortest round-trip digits and the position of the decimal point.
    let (mut digits, mut point): (Vec<u8>, i64) = if a == 0.0 {
        (vec![0], 1)
    } else {
        let e = format!("{a:e}");
        let (m, ex) = e.split_once('e').unwrap_or((&e, "0"));
        let ex: i64 = ex.parse().unwrap_or(0);
        (m.bytes().filter(u8::is_ascii_digit).map(|b| b - b'0').collect(), ex + 1)
    };
    // How many digits to keep, counted from the start of `digits`.
    let keep: i64 = match max_sig {
        Some(s) => s as i64,
        None => point + max_frac.unwrap_or(3) as i64,
    };
    if keep < digits.len() as i64 {
        if keep < 0 {
            digits = vec![0];
            point = 1;
        } else if keep == 0 {
            if digits[0] >= 5 {
                digits = vec![1];
                point += 1;
            } else {
                digits = vec![0];
                point = 1;
            }
        } else {
            let round_up = digits[keep as usize] >= 5;
            digits.truncate(keep as usize);
            if round_up {
                let mut i = digits.len();
                loop {
                    if i == 0 {
                        digits.insert(0, 1);
                        point += 1;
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
        }
    }
    // Integer and fraction parts.
    let mut int_part = String::new();
    let mut frac_part = String::new();
    if point <= 0 {
        int_part.push('0');
        frac_part.push_str(&"0".repeat((-point) as usize));
        frac_part.extend(digits.iter().map(|d| (d + b'0') as char));
    } else {
        for i in 0..point as usize {
            int_part.push(digits.get(i).map(|d| (d + b'0') as char).unwrap_or('0'));
        }
        if digits.len() > point as usize {
            frac_part.extend(digits[point as usize..].iter().map(|d| (d + b'0') as char));
        }
    }
    let frac_part = frac_part.trim_end_matches('0').to_string();
    let int_part = {
        let t = int_part.trim_start_matches('0');
        if t.is_empty() { "0".to_string() } else { t.to_string() }
    };
    let mut grouped = String::new();
    let len = int_part.len();
    for (i, c) in int_part.chars().enumerate() {
        if i > 0 && (len - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    let body = if frac_part.is_empty() { grouped } else { format!("{grouped}.{frac_part}") };
    if neg { format!("-{body}") } else { body }
}

/// `x.toFixed(d)`, including JS's minus sign on negatives that round to zero (`(-1e-7).toFixed(4)` is "-0.0000").
pub fn fixed(x: f64, d: usize) -> String {
    let s = to_fixed(x, d);
    if x < 0.0 && !s.starts_with('-') && x.is_finite() && x.abs() < 1e21 { format!("-{s}") } else { s }
}

/// `Number(x.toPrecision(p))`: the double nearest the value rounded to `p` significant digits (ties up, on the
/// exact binary value).
pub fn to_precision_num(x: f64, p: usize) -> f64 {
    if !x.is_finite() || x == 0.0 {
        return x;
    }
    let neg = x < 0.0;
    let exact = format!("{:.*e}", p + 40, x.abs());
    let (m, ex) = exact.split_once('e').unwrap_or((&exact, "0"));
    let mut ex: i64 = ex.parse().unwrap_or(0);
    let all: Vec<u8> = m.bytes().filter(u8::is_ascii_digit).map(|b| b - b'0').collect();
    let mut keep: Vec<u8> = all[..p].to_vec();
    if all[p] >= 5 {
        let mut i = keep.len();
        loop {
            if i == 0 {
                keep.insert(0, 1);
                keep.pop();
                ex += 1;
                break;
            }
            i -= 1;
            if keep[i] == 9 {
                keep[i] = 0;
            } else {
                keep[i] += 1;
                break;
            }
        }
    }
    let s: String = keep.iter().map(|d| (d + b'0') as char).collect();
    let v: f64 = format!("{}.{}e{}", &s[..1], &s[1..], ex).parse().unwrap_or(f64::NAN);
    if neg { -v } else { v }
}

/// The user's zone (UTC when it doesn't parse).
pub fn zone(tz: &str) -> Tz {
    tz.parse().unwrap_or(Tz::UTC)
}

/* ---------- HTTP ---------- */

/// A non-2xx answer. Display is the TypeScript message: `<hostname> answered <status>`.
#[derive(Debug, Clone)]
pub struct HttpError {
    pub status: u16,
    pub url: String,
    pub body: Option<String>,
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let host = url::Url::parse(&self.url).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
        write!(f, "{host} answered {}", self.status)
    }
}
impl std::error::Error for HttpError {}

/// The HttpError inside an error, if that's what it is.
pub fn http_error(e: &anyhow::Error) -> Option<&HttpError> {
    e.chain().find_map(|c| c.downcast_ref::<HttpError>())
}

/// Whether an error is (or wraps) core/safefetch's BlockedAddress.
pub fn is_blocked(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.is::<crate::base::safefetch::BlockedAddress>())
}

/// What `fetch` threw, as JS words: a timeout is the AbortSignal's TimeoutError, anything else "fetch failed".
pub fn fetch_failed(e: reqwest::Error) -> anyhow::Error {
    if e.is_timeout() {
        anyhow!("The operation was aborted due to timeout")
    } else {
        anyhow!("fetch failed")
    }
}

/// `public`: the address came from the person, so only public hosts and checked redirects (see core/safefetch).
#[derive(Debug, Clone, Default)]
pub struct FetchOpts {
    pub method: Option<String>,
    pub body: Option<Value>,
    pub headers: Vec<(String, String)>,
    pub timeout_ms: Option<u64>,
    pub public: bool,
}

/// Object-spread header merge: later keys (case-sensitive, like the JS object) replace earlier ones in place.
fn merge_headers(list: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for (k, v) in list {
        match out.iter_mut().find(|(x, _)| *x == k) {
            Some(slot) => slot.1 = v,
            None => out.push((k, v)),
        }
    }
    out
}

pub async fn get_json(url: &str, o: FetchOpts) -> Result<Value> {
    let method = o.method.clone().unwrap_or_else(|| if o.body.is_some() { "POST".into() } else { "GET".into() });
    let mut hs = vec![("user-agent".to_string(), UA.to_string()), ("accept".to_string(), "application/json".to_string())];
    if o.body.is_some() {
        hs.push(("content-type".into(), "application/json".into()));
    }
    hs.extend(o.headers.clone());
    let hs = merge_headers(hs);
    let body = o.body.as_ref().map(|b| js_stringify(b, 0));
    let timeout = std::time::Duration::from_millis(o.timeout_ms.unwrap_or(15_000));
    let r = if o.public {
        let init = crate::base::safefetch::FetchInit { method: Some(method), headers: hs, body: body.map(String::into_bytes), timeout: Some(timeout) };
        crate::base::safefetch::public_fetch(url, init, 5).await?
    } else {
        let m = reqwest::Method::from_bytes(method.as_bytes()).unwrap_or(reqwest::Method::GET);
        let mut req = crate::base::http::client().request(m, url).timeout(timeout);
        for (k, v) in &hs {
            req = req.header(k.as_str(), v.as_str());
        }
        if let Some(b) = body {
            req = req.body(b);
        }
        req.send().await.map_err(fetch_failed)?
    };
    let status = r.status();
    if !status.is_success() {
        let text = r.text().await.unwrap_or_default();
        return Err(HttpError { status: status.as_u16(), url: url.to_string(), body: Some(text) }.into());
    }
    let text = r.text().await.map_err(fetch_failed)?;
    serde_json::from_str(&text).map_err(|e| anyhow!("{e}"))
}

/// JSON-RPC 2.0 call (EVM and Solana use the same envelope). Errors carry the RPC error message.
pub async fn rpc(url: &str, method: &str, params: Vec<Value>) -> Result<Value> {
    let j = get_json(url, FetchOpts { body: Some(json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params })), ..Default::default() }).await?;
    if jtruthy(j.get("error")) {
        let msg = nn(j.get("error").and_then(|e| e.get("message")));
        bail!("rpc {method}: {}", msg.map(|m| jstr(Some(m))).unwrap_or_else(|| "error".into()));
    }
    Ok(j.get("result").cloned().unwrap_or(Value::Null))
}

/// A person-facing sentence for a failed call to `source`.
pub fn sorry(source: &str, e: &anyhow::Error) -> anyhow::Error {
    let status: f64 = match http_error(e) {
        Some(h) => h.status as f64,
        None => js_re!(r"\b([45]\d\d)\b").exec(&e.to_string()).map(|m| js_number(m.str(1))).unwrap_or(0.0),
    };
    if status == 429.0 {
        return anyhow!("{source} is busy and asked me to slow down. Try again in a few minutes.");
    }
    if status == 404.0 {
        return anyhow!("{source} doesn't have that. Check the name or address and try again?");
    }
    if status == 401.0 || status == 403.0 {
        return anyhow!("{source} turned me away just now. Try again later.");
    }
    if status >= 500.0 {
        return anyhow!("{source} is having trouble right now. Try again later.");
    }
    anyhow!("I couldn't reach {source} just now. Try again in a minute.")
}

/// `sorry(source, new Error(msg))`.
pub fn sorry_msg(source: &str, msg: &str) -> anyhow::Error {
    sorry(source, &anyhow!("{msg}"))
}

/// What [`cached_json`] answers: the body, the status, and the response headers.
pub struct Cached {
    pub body: Value,
    pub status: u16,
    pub headers: reqwest::header::HeaderMap,
}

/// Cached JSON with ETags (conditional requests): a 304 reuses the stored body.
pub async fn cached_json(db: &Db, url: &str, headers: Vec<(String, String)>) -> Result<Cached> {
    let c = db.one("SELECT etag, body FROM tech_cache WHERE key=$1", params![url]).await?;
    let mut hs = vec![("user-agent".to_string(), UA.to_string()), ("accept".to_string(), "application/json".to_string())];
    hs.extend(headers);
    if let Some(etag) = c.as_ref().and_then(|c| c.str("etag")).filter(|e| !e.is_empty()) {
        hs.push(("if-none-match".into(), etag));
    }
    let mut req = crate::base::http::client().get(url).timeout(std::time::Duration::from_millis(15_000));
    for (k, v) in merge_headers(hs) {
        req = req.header(k, v);
    }
    let r = req.send().await.map_err(fetch_failed)?;
    let status = r.status().as_u16();
    if status == 304
        && let Some(c) = &c
    {
        return Ok(Cached { body: c.json("body"), status: 304, headers: r.headers().clone() });
    }
    if !r.status().is_success() {
        let text = r.text().await.unwrap_or_default();
        return Err(HttpError { status, url: url.to_string(), body: Some(text) }.into());
    }
    let rh = r.headers().clone();
    let text = r.text().await.map_err(fetch_failed)?;
    let body: Value = serde_json::from_str(&text).map_err(|e| anyhow!("{e}"))?;
    let etag = rh.get("etag").and_then(|v| v.to_str().ok()).map(str::to_string);
    db.query(
        "INSERT INTO tech_cache (key, etag, body, at) VALUES ($1,$2,$3,now()) ON CONFLICT (key) DO UPDATE SET etag=EXCLUDED.etag, body=EXCLUDED.body, at=now()",
        params![url, etag, P::json(&body)],
    )
    .await?;
    Ok(Cached { body, status, headers: rh })
}

/// Run `f` over `items`, `n` at a time.
pub async fn in_batches<T, F, Fut>(items: Vec<T>, n: usize, f: F)
where
    T: Clone,
    F: Fn(T) -> Fut,
    Fut: Future<Output = Result<()>>,
{
    for chunk in items.chunks(n.max(1)) {
        let futs = chunk.iter().cloned().map(|x| {
            let fut = f(x);
            async move {
                if let Err(e) = fut.await {
                    warn!(err = %e, "tech batch item failed");
                }
            }
        });
        futures::future::join_all(futs).await;
    }
}

/* ---------- chains ---------- */

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EvmChain { pub key: &'static str, pub id: i64, pub name: &'static str, pub rpc: String, pub native: &'static str, pub explorer: &'static str, pub coingecko: &'static str }

fn env_or(k: &str, d: &str) -> String {
    std::env::var(k).ok().filter(|v| !v.is_empty()).unwrap_or_else(|| d.to_string())
}

static EVM: LazyLock<Vec<EvmChain>> = LazyLock::new(|| {
    vec![
        EvmChain { key: "ethereum", id: 1, name: "Ethereum", rpc: env_or("RPC_ETHEREUM", "https://ethereum-rpc.publicnode.com"), native: "ETH", explorer: "https://etherscan.io", coingecko: "ethereum" },
        EvmChain { key: "base", id: 8453, name: "Base", rpc: env_or("RPC_BASE", "https://base-rpc.publicnode.com"), native: "ETH", explorer: "https://basescan.org", coingecko: "ethereum" },
        EvmChain { key: "arbitrum", id: 42161, name: "Arbitrum", rpc: env_or("RPC_ARBITRUM", "https://arbitrum-one-rpc.publicnode.com"), native: "ETH", explorer: "https://arbiscan.io", coingecko: "ethereum" },
        EvmChain { key: "optimism", id: 10, name: "Optimism", rpc: env_or("RPC_OPTIMISM", "https://optimism-rpc.publicnode.com"), native: "ETH", explorer: "https://optimistic.etherscan.io", coingecko: "ethereum" },
        EvmChain { key: "polygon", id: 137, name: "Polygon", rpc: env_or("RPC_POLYGON", "https://polygon-bor-rpc.publicnode.com"), native: "POL", explorer: "https://polygonscan.com", coingecko: "polygon-ecosystem-token" },
        EvmChain { key: "bsc", id: 56, name: "BNB Chain", rpc: env_or("RPC_BSC", "https://bsc-rpc.publicnode.com"), native: "BNB", explorer: "https://bscscan.com", coingecko: "binancecoin" },
    ]
});

/// `EVM`, keyed by chain key, in TypeScript order (RPC URLs can come from RPC_<CHAIN> env vars).
pub fn evm() -> &'static [EvmChain] {
    &EVM
}

/// `EVM[key]`.
pub fn evm_chain(key: &str) -> Option<&'static EvmChain> {
    EVM.iter().find(|c| c.key == key)
}

/// `EVM[key]`, or the TypeError JS would throw reading a field of `undefined`.
pub fn evm_req(key: &str) -> Result<&'static EvmChain> {
    evm_chain(key).ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'rpc')"))
}

pub fn solana_rpc() -> String {
    env_or("RPC_SOLANA", "https://api.mainnet-beta.solana.com")
}

pub const CHAIN_WORDS: &str = "eth|ethereum|mainnet|base|arb|arbitrum|op|optimism|polygon|matic|pol|bsc|bnb|bnb chain|binance|sol|solana";

/// "arb" → "arbitrum", "bnb chain" → "bsc", "sol" → "solana".
pub fn chain_of(word: Option<&str>) -> Option<&'static str> {
    let w = word.unwrap_or("").to_lowercase();
    let w = js_trim(&w);
    let w = js_re!(r"^(?:the\s+)?").replace(w, "");
    let w = js_re!(r"\s+(?:chain|network|mainnet)$").replace(&w, "");
    if w.is_empty() {
        return None;
    }
    if js_re!(r"^(?:eth|ethereum|mainnet|ethereum mainnet|l1)$").test(&w) {
        return Some("ethereum");
    }
    if js_re!(r"^base$").test(&w) {
        return Some("base");
    }
    if js_re!(r"^(?:arb|arbitrum|arbitrum one)$").test(&w) {
        return Some("arbitrum");
    }
    if js_re!(r"^(?:op|optimism)$").test(&w) {
        return Some("optimism");
    }
    if js_re!(r"^(?:polygon|matic|pol)$").test(&w) {
        return Some("polygon");
    }
    if js_re!(r"^(?:bsc|bnb|binance|bnb smart)$").test(&w) {
        return Some("bsc");
    }
    if js_re!(r"^(?:sol|solana)$").test(&w) {
        return Some("solana");
    }
    None
}

pub fn chain_name(c: &str) -> String {
    if c == "solana" {
        return "Solana".into();
    }
    evm_chain(c).map(|x| x.name.to_string()).unwrap_or_else(|| c.to_string())
}

pub fn is_evm_address(s: &str) -> bool { js_re!(r"^0x[0-9a-fA-F]{40}$").test(s) }
pub fn is_sol_address(s: &str) -> bool { js_re!(r"^[1-9A-HJ-NP-Za-km-z]{32,44}$").test(s) }
pub fn is_evm_hash(s: &str) -> bool { js_re!(r"^0x[0-9a-fA-F]{64}$").test(s) }
pub fn is_sol_signature(s: &str) -> bool { js_re!(r"^[1-9A-HJ-NP-Za-km-z]{64,90}$").test(s) }

pub fn short(a: &str) -> String {
    if js_len(a) > 14 { format!("{}…{}", js_slice(a, 0, Some(6)), js_slice(a, -4, None)) } else { a.to_string() }
}

/// A plain amount: 1.5, 0.00042, 12,345.6.
pub fn amount(n: f64) -> String {
    if !n.is_finite() {
        return "?".into();
    }
    let a = n.abs();
    if a == 0.0 {
        return "0".into();
    }
    if a >= 1000.0 {
        return locale_en(n, Some(2), None);
    }
    if a >= 1.0 {
        return js_num_str(js_number(&fixed(n, 4)));
    }
    locale_en(n, Some(18), Some(3))
}

/// `Number(BigInt(raw)) / 10 ** decimals`.
pub fn units(raw: &BigInt, decimals: f64) -> f64 {
    big_f64(raw) / 10f64.powf(decimals)
}

/// `units(raw, decimals)` for a value JS hands to `BigInt` (string or number).
pub fn units_of(raw: Option<&Value>, decimals: f64) -> Result<f64> {
    Ok(units(&js_bigint(raw)?, decimals))
}

/* ---------- secrets ---------- */

fn secret_patterns() -> [(&'static JsRegex, &'static str); 11] {
    [
        (js_re!(r"-----BEGIN [A-Z ]*PRIVATE KEY-----"), "a private key"),
        (js_re!(r"\b(?:sk|rk|pk)_(?:live|test)_[0-9a-zA-Z]{10,}"), "a Stripe key"),
        (js_re!(r"\bsk-(?:ant-|proj-)?[A-Za-z0-9_-]{20,}"), "an API key"),
        (js_re!(r"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}|\bgithub_pat_[A-Za-z0-9_]{20,}"), "a GitHub token"),
        (js_re!(r"\bxox[abposr]-[A-Za-z0-9-]{10,}"), "a Slack token"),
        (js_re!(r"\bAKIA[0-9A-Z]{16}\b"), "an AWS key"),
        (js_re!(r"\bAIza[0-9A-Za-z_-]{30,}"), "a Google key"),
        (js_re!(r"\bglpat-[A-Za-z0-9_-]{20,}"), "a GitLab token"),
        (js_re!(r"\beyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]+"), "a login token"),
        (js_re!(r"\b(?:0x)?[0-9a-fA-F]{64}\b"), "a private key"),
        (js_re!(r"\b[1-9A-HJ-NP-Za-km-z]{85,90}\b"), "a private key"),
    ]
}

/// If `s` looks like a key, token or seed phrase, a short description of what it looks like.
pub fn looks_secret(s: &str) -> Option<&'static str> {
    for (re, what) in secret_patterns() {
        if re.test(s) {
            return Some(what);
        }
    }
    let lower = js_trim(s).to_lowercase();
    let words = js_re!(r"\s+").split(&lower);
    if words.len() >= 12 && words.len() <= 24 && words.iter().all(|w| js_re!(r"^[a-z]{3,8}$").test(w)) {
        return Some("a seed phrase");
    }
    // A long run of mixed letters and digits with no spaces reads as a token.
    if js_re!(r"\s+").split(s).iter().any(|w| {
        js_len(w) >= 28 && js_re!(r"[a-z]").test(w) && js_re!(r"[A-Z0-9]").test(w) && js_re!(r"\d").test(w) && !js_re!(r"^https?:", "i").test(w)
    }) {
        return Some("a token");
    }
    None
}

/// `SECRET_REFUSAL(what)`.
pub fn secret_refusal(what: &str) -> String {
    format!("That looks like {what}, so I haven't kept it. I only ever keep a name, like \"the Stripe key\". If it's live, rotate it now, since it's been in a chat.")
}
pub const SEED_REFUSAL: &str = "That looks like a private key or seed phrase, so I haven't kept it and I never will. I only take public addresses. If it's real, move the funds to a fresh wallet now.";

/* ---------- the outbox ---------- */

/// "brief" | "daily" | "live" | "urgent"
pub type Level = &'static str;

pub async fn queue(db: &Db, user_id: i64, feature: &str, level: &str, text: &str, now: DateTime<Utc>, button: Option<Button>) -> Result<()> {
    db.query(
        "INSERT INTO tech_outbox (user_id, feature, level, text, button, created_at) VALUES ($1,$2,$3,$4,$5,$6)",
        params![user_id, feature, level, text, button.map(|b| P::json(&json!({ "label": b.label, "data": b.data }))), now],
    )
    .await?;
    Ok(())
}

/// Quiet hours, a quiet day or calm mode: nothing that isn't the person's own reminder goes out.
pub fn holding(user: &User, now: DateTime<Utc>) -> bool {
    if in_quiet_hours(now, &user.tz, user.quiet_start, user.quiet_end) {
        return true;
    }
    let qu = user.prefs.get("quietUntil");
    let qu = if nn(qu).is_some() { jnum(qu) } else { 0.0 };
    if qu > now.timestamp_millis() as f64 {
        return true;
    }
    user.prefs.get("calm") == Some(&Value::Bool(true))
}

const MAX_IN_ONE: usize = 6;

/// One message per person with everything that may go out now. Returns how many people were reached.
pub async fn flush(deps: &SchedulerDeps, now: DateTime<Utc>, only: Option<Vec<i64>>) -> Result<usize> {
    let since = now - Duration::milliseconds(18 * 3_600_000);
    let sql = format!(
        "SELECT id, user_id, feature, level, text, button FROM tech_outbox WHERE sent_at IS NULL AND briefed_at IS NULL AND level <> 'brief' AND created_at > $1 {} ORDER BY id",
        if only.is_some() { "AND user_id = ANY($2::int[])" } else { "" }
    );
    let rows = match &only {
        Some(o) => deps.db.query(&sql, params![since, o.clone()]).await?,
        None => deps.db.query(&sql, params![since]).await?,
    };
    let mut by_user: Vec<(i64, Vec<Row>)> = Vec::new();
    for r in rows {
        let uid = r.int("user_id");
        match by_user.iter_mut().find(|(u, _)| *u == uid) {
            Some((_, v)) => v.push(r),
            None => by_user.push((uid, vec![r])),
        }
    }
    let mut reached = 0;
    for (uid, items) in by_user {
        let Some(user) = deps.get_user(uid).await else { continue };
        let day = local_day(now, &user.tz);
        let pinged: HashSet<String> = deps
            .db
            .query("SELECT feature FROM tech_pings WHERE user_id=$1 AND day=$2", params![uid, day.clone()])
            .await?
            .iter()
            .map(|p| p.string("feature"))
            .collect();
        let urgent: Vec<&Row> = items.iter().filter(|i| i.string("level") == "urgent").collect();
        let rest: Vec<&Row> = items
            .iter()
            .filter(|i| {
                let l = i.string("level");
                l == "live" || (l == "daily" && !pinged.contains(&i.string("feature")))
            })
            .collect();
        if !urgent.is_empty() && holding(&user, now) {
            continue;
        }
        let send: Vec<&Row> = urgent.iter().chain(rest.iter()).copied().take(MAX_IN_ONE).collect();
        if send.is_empty() {
            continue;
        }
        let text = if send.len() == 1 {
            send[0].string("text")
        } else {
            std::iter::once("From your watches:".to_string()).chain(send.iter().map(|i| format!("- {}", i.string("text")))).collect::<Vec<_>>().join("\n")
        };
        let buttons: Vec<Button> = send
            .iter()
            .map(|i| i.json("button"))
            .filter(truthy)
            .take(3)
            .map(|b| Button { label: jstr(b.get("label")), data: jstr(b.get("data")) })
            .collect();
        let ok = push(deps, &user, "tech", &text, PushOpts { exempt: !urgent.is_empty(), buttons: if buttons.is_empty() { None } else { Some(buttons) }, now: Some(now) }).await?;
        if !ok {
            continue;
        }
        reached += 1;
        let ids: Vec<i64> = send.iter().map(|i| i.int("id")).collect();
        deps.db.query("UPDATE tech_outbox SET sent_at=$2 WHERE id = ANY($1::int[])", params![ids, now]).await?;
        let mut seen: Vec<String> = Vec::new();
        for i in &send {
            let f = i.string("feature");
            if !seen.contains(&f) {
                seen.push(f);
            }
        }
        for f in seen {
            deps.db.query("INSERT INTO tech_pings (user_id, feature, day) VALUES ($1,$2,$3) ON CONFLICT DO NOTHING", params![uid, f, day.clone()]).await?;
        }
    }
    deps.db.query("DELETE FROM tech_outbox WHERE created_at < $1", params![now - Duration::milliseconds(14 * 86_400_000)]).await?;
    Ok(reached)
}

/// Features that read as "work" in the brief; the rest are crypto.
const DEV_FEATURES: [&str; 6] = ["uptime", "expiry", "github", "packages", "status", "rotation"];

fn join_up(xs: &[String], max: usize) -> String {
    if xs.len() <= max { xs.join("; ") } else { format!("{}; and {} more", xs[..max].join("; "), xs.len() - max) }
}

fn sentence(s: &str) -> String {
    if js_re!(r"[.?!]$").test(s) { s.to_string() } else { format!("{s}.") }
}

/* ---------- dates ---------- */

/// `ccc d LLL` in `tz`: "Mon 3 Mar".
pub fn day_label(d: DateTime<Utc>, tz: &str) -> String {
    d.with_timezone(&zone(tz)).format("%a %-d %b").to_string()
}

/// `dayLabel` of a string the way `new Date(s)` reads it ("Invalid DateTime" when it doesn't parse).
pub fn day_label_str(s: &str, tz: &str) -> String {
    parse_js_date(s).map(|d| day_label(d, tz)).unwrap_or_else(|| "Invalid DateTime".into())
}

pub fn days_until(d: DateTime<Utc>, now: DateTime<Utc>) -> i64 {
    ((d.timestamp_millis() - now.timestamp_millis()) as f64 / 86_400_000.0).floor() as i64
}

pub fn duration(ms: f64) -> String {
    let m = js_round(ms / 60_000.0).max(1.0) as i64;
    if m < 60 {
        return format!("{m} minute{}", if m == 1 { "" } else { "s" });
    }
    let (h, r) = (m / 60, m % 60);
    if h < 48 {
        return format!(
            "{h} hour{}{}",
            if h == 1 { "" } else { "s" },
            if r != 0 { format!(" {r} minute{}", if r == 1 { "" } else { "s" }) } else { String::new() }
        );
    }
    format!("{} days", js_num_str(js_round(h as f64 / 24.0)))
}

/* ---------- small helpers the tech files share ---------- */

/// `r!.id` of an `INSERT ... RETURNING id` (the TypeError JS would throw when no row came back).
pub fn id_of(r: Option<Row>) -> Result<i64> {
    r.map(|r| r.int("id")).ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'id')"))
}

/// `Object.entries(o)` in JS property order: array-index keys first (ascending), then the rest as inserted.
pub fn js_entries(m: &Map<String, Value>) -> Vec<(&String, &Value)> {
    let mut idx: Vec<(&String, &Value)> = m.iter().filter(|(k, _)| is_index_key(k)).collect();
    idx.sort_by_key(|(k, _)| k.parse::<u64>().unwrap_or(0));
    idx.into_iter().chain(m.iter().filter(|(k, _)| !is_index_key(k))).collect()
}

/// A capability card (`addCapability({ key, name, cues, what, say, then, limits })`).
pub fn card(key: &str, name: &str, cues: &[&str], what: &str, say: &[&str], then: &str, limits: Option<&str>) -> crate::base::plugins::Card {
    crate::base::plugins::Card {
        key: key.into(),
        name: name.into(),
        cues: cues.iter().map(|s| s.to_string()).collect(),
        what: what.into(),
        say: say.iter().map(|s| s.to_string()).collect(),
        then: then.into(),
        limits: limits.map(str::to_string),
    }
}

/// `[...new Set(xs)]`: first occurrences, in order.
pub fn uniq<T: PartialEq + Clone>(xs: impl IntoIterator<Item = T>) -> Vec<T> {
    let mut out: Vec<T> = Vec::new();
    for x in xs {
        if !out.contains(&x) {
            out.push(x);
        }
    }
    out
}

/// A row column as a template literal shows it: NULL is "null".
pub fn rs(r: &Row, col: &str) -> String {
    r.str(col).unwrap_or_else(|| "null".into())
}
