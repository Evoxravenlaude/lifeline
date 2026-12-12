//! Port of `lifeline-ts/src/modules/features/safety/shared.ts` (102 lines of TypeScript).
//! Helpers shared by the safety features: who is who, how to reach them, and what never to keep.

use crate::base::budget::{over_budget, record_usage};
use crate::base::money::country_of;
use crate::intent::providers::{complete, provider_name, CompleteOpts, Msg};
use crate::js::JsRegex;
use crate::prelude::*;
use chrono::Offset as _;
use std::collections::HashSet;
use std::sync::LazyLock;

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {}

/// `first(u)`: `u?.name?.split(" ")[0] || "Someone"`.
pub fn first(name: Option<&str>) -> String {
    match name.and_then(|n| n.split(' ').next()) {
        Some(f) if !f.is_empty() => f.to_string(),
        _ => "Someone".to_string(),
    }
}

/// `fullName(u)`: `u?.name || "Someone in lifeline"`.
pub fn full_name(name: Option<&str>) -> String {
    match name {
        Some(n) if !n.is_empty() => n.to_string(),
        _ => "Someone in lifeline".to_string(),
    }
}

/// Update prefs in the database and on the object we hold.
pub async fn set_prefs(db: &Db, user: &mut User, patch: Map<String, Value>) -> Result<()> {
    db.query("UPDATE users SET prefs = prefs || $2::jsonb WHERE id=$1", params![user.id, P::json(&patch)]).await?;
    for (k, v) in patch {
        user.prefs.insert(k, v);
    }
    Ok(())
}

/// A proven address for the person themselves: a linked email identity, or one confirmed with a code.
pub async fn own_email(db: &Db, user: &User) -> Result<Option<String>> {
    let r = db.one("SELECT external_id FROM identities WHERE user_id=$1 AND channel='email' LIMIT 1", params![user.id]).await?;
    if let Some(id) = r.and_then(|r| r.str("external_id")) {
        return Ok(Some(id));
    }
    Ok(match user.pref("emailVerified") {
        Value::String(s) => Some(s.clone()),
        _ => None,
    })
}

/// `EMAIL`
pub fn email_re() -> &'static JsRegex {
    js_re!(r"^[^\s@<>]+@[^\s@<>]+\.[a-z]{2,}$", "i")
}
/// `PHONE`
pub fn phone_re() -> &'static JsRegex {
    js_re!(r"^\+?[\d\s().-]{7,20}$")
}

/// `{ found, many }` from [`find_member`].
pub struct Member {
    pub found: Option<User>,
    pub many: bool,
}

/// Someone in the circle, by "@handle", full name or first name. Never the person themselves.
pub async fn find_member(db: &Db, me: &User, who: &str) -> Result<Member> {
    let w = js_re!(r"^@").replace(js_trim(who), "").to_lowercase();
    if w.is_empty() {
        return Ok(Member { found: None, many: false });
    }
    let rows: Vec<User> = db
        .query(
            "SELECT * FROM users WHERE id<>$1 AND (lower(coalesce(prefs->>'username','')) = $2 OR lower(coalesce(name,'')) = $2 OR lower(split_part(coalesce(name,''),' ',1)) = $2) ORDER BY id",
            params![me.id, w.clone()],
        )
        .await?
        .iter()
        .map(User::from_row)
        .collect();
    let exact: Vec<&User> = rows
        .iter()
        .filter(|r| {
            let username = match r.pref("username") {
                Value::Null => String::new(),
                v => js_string(v),
            };
            username.to_lowercase() == w || r.name.as_deref().unwrap_or("").to_lowercase() == w
        })
        .collect();
    let pick: Vec<&User> = if exact.len() == 1 { exact } else { rows.iter().collect() };
    Ok(Member { found: if pick.len() == 1 { Some(pick[0].clone()) } else { None }, many: pick.len() > 1 })
}

/// Well-known numbers only, and only when we know the country. Otherwise: "your local emergency number".
const EMERGENCY: [(&str, &str, &str); 22] = [
    ("US", "911", "the US"), ("CA", "911", "Canada"), ("MX", "911", "Mexico"), ("GB", "999", "the UK"), ("AU", "000", "Australia"), ("NZ", "111", "New Zealand"),
    ("IE", "112", "Ireland"), ("DE", "112", "Germany"), ("FR", "112", "France"), ("ES", "112", "Spain"), ("IT", "112", "Italy"), ("PT", "112", "Portugal"), ("NL", "112", "the Netherlands"),
    ("BE", "112", "Belgium"), ("AT", "112", "Austria"), ("SE", "112", "Sweden"), ("DK", "112", "Denmark"), ("FI", "112", "Finland"), ("PL", "112", "Poland"), ("GR", "112", "Greece"),
    ("IN", "112", "India"), ("NG", "112", "Nigeria"),
];

pub fn emergency_number(user: &User) -> String {
    let explicit = match user.pref("country") {
        Value::String(s) => s.to_uppercase(),
        _ => String::new(),
    };
    let guessed = country_of(user).unwrap_or_default();
    // countryOf falls back to US for any America/* zone and DE for Europe/*; only trust those when the zone really is there.
    let trust = if !explicit.is_empty() {
        explicit
    } else if !guessed.is_empty()
        && !(guessed == "US" && !js_re!(r"^America\/(?:New_York|Chicago|Denver|Los_Angeles|Phoenix|Anchorage|Detroit)$").test(&user.tz))
        && !(guessed == "DE" && user.tz != "Europe/Berlin")
    {
        guessed
    } else {
        String::new()
    };
    match EMERGENCY.iter().find(|(k, _, _)| !trust.is_empty() && *k == trust) {
        Some((_, n, place)) => format!("your local emergency number ({n} in {place})"),
        None => "your local emergency number".to_string(),
    }
}

/// Small words of ordinary sentences that are not in the BIP39 word list, so a run without any of them reads like a seed phrase.
static STOP: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    "the and for with that was are have this your not but she her his they our from you has had were been can him them what when there here would could should then than because please tell always"
        .split(' ')
        .collect()
});

/// Passwords, seed phrases and private keys: never kept. Returns what it looked like, or null.
pub fn looks_secret(text: &str) -> Option<String> {
    let t = js_trim(text);
    if js_re!(r"\b(?:seed|recovery|secret|backup|mnemonic)\s*(?:phrase|words?|key)s?\b\s*(?:is|are|:|=)", "i").test(t) {
        return Some("a seed phrase".into());
    }
    if js_re!(r"\bprivate\s*key\b\s*(?:is|:|=)", "i").test(t) {
        return Some("a private key".into());
    }
    if js_re!(r"\b(?:0x)?[a-fA-F0-9]{64}\b").test(t) {
        return Some("a private key".into());
    }
    if js_re!(r"\b[5KL][1-9A-HJ-NP-Za-km-z]{50,51}\b").test(t)
        || js_re!(r"\b[1-9A-HJ-NP-Za-km-z]{85,90}\b").test(t)
        || js_re!(r"\[\s*\d{1,3}(?:\s*,\s*\d{1,3}){31,}\s*\]").test(t)
    {
        return Some("a private key".into());
    }
    if js_re!(r"\b(?:password|passcode|passwd|pwd|pin(?: code| number)?)\b(?:\s+(?:for|to|of)\s+[\w .'-]{1,30}?)?\s*(?:is|:|=)\s*(?!(?:in|on|at|inside|under|with|kept|stored|written|saved|the|my|a|an|behind|taped|somewhere|also)\b)\S+", "i").test(t) {
        return Some("a password".into());
    }
    // A seed phrase pasted bare: twelve or more short lowercase words in a row, none of them the small words of a sentence.
    let runs = js_re!(r"[^a-z ]|\s{2,}").split(t);
    for r in runs {
        let run: Vec<&str> = js_trim(&r).split(' ').filter(|w| !w.is_empty()).collect();
        let mut streak = 0usize;
        for w in run.iter().copied().chain(std::iter::once("|")) {
            if js_re!(r"^[a-z]{3,8}$").test(w) && !STOP.contains(w) {
                streak += 1;
            } else {
                if streak >= 12 {
                    return Some("a seed phrase".into());
                }
                streak = 0;
            }
        }
    }
    None
}

/// `SECRET_REFUSAL(what)`
pub fn secret_refusal(what: &str) -> String {
    format!("That looks like {what}, so I haven't kept it. I never store passwords, seed phrases or private keys, even here. Say where to find them instead, like \"the recovery sheet is in the blue folder in my desk\".")
}

/// Government ID numbers stay off the emergency card.
pub fn gov_id() -> &'static JsRegex {
    js_re!(r"\b(?:passport|national (?:id|identity|insurance)(?: number| no)?|nin|ssn|social security|bvn|aadhaa?r|driver'?s? licen[cs]e|driving licen[cs]e|id (?:card )?(?:no|number|#)|tax (?:id|number)|cpf|curp|dni|nik)\b|\b\d{3}-\d{2}-\d{4}\b", "i")
}

/// A short model call for a plain verdict. Null when there's no model, it's over budget, or it fails.
/// `max` is the TypeScript default 160 when the caller passes nothing.
pub async fn think(db: &Db, user: &User, system: &str, prompt: &str, max: u32) -> Result<Option<String>> {
    if provider_name().is_none() || over_budget(db, user.id).await? {
        return Ok(None);
    }
    let opts = CompleteOpts { system: system.to_string(), messages: vec![Msg::user(prompt)], max_tokens: Some(max), ..Default::default() };
    let attempt: Result<Option<String>> = async {
        let Some(r) = complete(opts, None).await else { return Ok(None) };
        record_usage(db, user.id, r.usage.input, r.usage.output).await?;
        let t = js_trim(&r.text);
        Ok(if t.is_empty() { None } else { Some(t.to_string()) })
    }
    .await;
    match attempt {
        Ok(v) => Ok(v),
        Err(e) => {
            warn!(err = %e, "safety model call failed");
            Ok(None)
        }
    }
}

pub fn map_link(lat: f64, lon: f64) -> String {
    format!("https://maps.google.com/?q={},{}", to_fixed(lat, 5), to_fixed(lon, 5))
}

/// `s.trimEnd()` in JS.
pub fn trim_end_js(s: &str) -> &str {
    s.trim_end_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

/// The rules pass drops a final "." or "!"; a message someone wrote for a person keeps it.
pub fn keep_ending(text: &str, source: Option<&str>) -> String {
    let raw = source.map(|s| trim_end_js(&js_re!(r"^\[[\w ]+\]\s*").replace(s, "")).to_string());
    let end = raw.as_deref().and_then(|r| js_re!(r"[.!?]+$").exec(r)).map(|m| m.full().to_string());
    let t = trim_end_js(text);
    match (end, raw) {
        (Some(end), Some(raw)) if !end.is_empty() && !js_re!(r"[.!?]$").test(t) && raw[..raw.len() - end.len()].ends_with(t) => format!("{t}{end}"),
        _ => t.to_string(),
    }
}

/// `String(v)` for a JSON value, as JS would write it (`[object Object]` for objects).
pub fn js_string(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.as_f64().map(js_num_str).unwrap_or_else(|| n.to_string()),
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(|x| if x.is_null() { String::new() } else { js_string(x) }).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".into(),
    }
}

/// `Number(v)` for a JSON value.
pub fn js_number_of(v: &Value) -> f64 {
    match v {
        Value::Null => 0.0,
        Value::Bool(b) => if *b { 1.0 } else { 0.0 },
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(s) => js_number(s),
        Value::Array(_) => js_number(&js_string(v)),
        Value::Object(_) => f64::NAN,
    }
}

/// The person's zone as luxon's `setZone(tz)` reads it (UTC when the name isn't a zone).
pub fn zone(tz: &str) -> Tz {
    tz.parse::<Tz>().unwrap_or(Tz::UTC)
}

/// `DateTime.fromJSDate(d).setZone(tz).toFormat(f)` for the luxon tokens used here (written as chrono patterns).
pub fn fmt_in(d: DateTime<Utc>, tz: &str, pattern: &str) -> String {
    d.with_timezone(&zone(tz)).format(pattern).to_string()
}

/// luxon's `toFormat("ZZZZ")` in en-US: the short zone name where ICU has one, otherwise "GMT+1", "GMT-3:30".
pub fn zone_abbr(d: DateTime<Utc>, tz: &str) -> String {
    const UTC_NAMES: [&str; 11] = ["UTC", "Etc/UTC", "Etc/GMT", "GMT", "Etc/UCT", "UCT", "Etc/Universal", "Universal", "Zulu", "GMT0", "GMT+0"];
    const NAMED: [&str; 14] = ["AKST", "AKDT", "AST", "ADT", "CST", "CDT", "MST", "MDT", "EST", "EDT", "PST", "PDT", "HST", "HDT"];
    const NOT_NAMED: [&str; 8] = ["America/Havana", "Cuba", "America/Whitehorse", "America/Dawson", "Canada/Yukon", "America/Hermosillo", "America/Mazatlan", "Mexico/BajaSur"];
    const EXACT: [&str; 12] = ["Atlantic/Bermuda", "Pacific/Honolulu", "Pacific/Johnston", "Navajo", "Jamaica", "EST5EDT", "CST6CDT", "MST7MDT", "PST8PDT", "EST", "MST", "HST"];
    if UTC_NAMES.contains(&tz) {
        return "UTC".into();
    }
    let z = zone(tz);
    let local = d.with_timezone(&z);
    let abbr = local.format("%Z").to_string();
    let american = ["America/", "US/", "Canada/", "Mexico/"].iter().any(|p| tz.starts_with(p)) || EXACT.contains(&tz);
    if american && !NOT_NAMED.contains(&tz) && NAMED.contains(&abbr.as_str()) {
        if ["America/Adak", "America/Atka", "US/Aleutian"].contains(&tz) {
            return if abbr == "HDT" { "HADT".into() } else { "HAST".into() };
        }
        return abbr;
    }
    let off = local.offset().fix().local_minus_utc();
    if off == 0 {
        return "GMT".into();
    }
    let sign = if off < 0 { '-' } else { '+' };
    let (h, m) = (off.abs() / 3600, (off.abs() % 3600) / 60);
    if m == 0 { format!("GMT{sign}{h}") } else { format!("GMT{sign}{h}:{m:02}") }
}
