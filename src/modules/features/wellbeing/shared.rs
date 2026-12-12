//! Port of `lifeline-ts/src/modules/features/wellbeing/shared.ts` (218 lines of TypeScript).
//!
//! Shared bits for the wellbeing area: per-person settings under users.prefs.wb, a gentle model helper,
//! dates people say in the past tense, the crisis words, and messages to another person in the circle.
//! Everything here is private to the person it belongs to.

use crate::base::chrono_nl::{self, Component, ParsingOption, ParsingReference};
use crate::base::plugins::ButtonReply;
use crate::base::scheduler::{self, NewJob, PushOpts};
use crate::js::JsRegex;
use crate::prelude::*;
use chrono::{LocalResult, Months, NaiveDateTime, Offset};
use std::future::Future;
use std::sync::{LazyLock, RwLock};

pub use crate::base::scheduler::cancel_job;

/* ---------- settings ---------- */

/// `prefs.wb` when it's an object, else `{}`.
pub fn wb(u: &User) -> Map<String, Value> {
    match u.prefs.get("wb") {
        Some(Value::Object(m)) => m.clone(),
        _ => Map::new(),
    }
}

/// Merge into prefs.wb. A null value removes the key. Keeps the in-memory user in step, so a later setThread doesn't undo it.
pub async fn set_wb(db: &Db, user: &mut User, patch: Map<String, Value>) -> Result<Map<String, Value>> {
    let mut next = wb(user);
    for (k, v) in patch {
        next.insert(k, v);
    }
    next.retain(|_, v| !v.is_null());
    user.prefs.insert("wb".into(), Value::Object(next.clone()));
    db.query(r"UPDATE users SET prefs = jsonb_set(prefs, '{wb}', $2::jsonb, true) WHERE id=$1", params![user.id, P::json(&next)]).await?;
    Ok(next)
}

pub fn is_calm(u: &User) -> bool {
    u.pref("calm") == &Value::Bool(true)
}
/// The first word of the person's name, or None.
pub fn first(u: &User) -> Option<String> {
    match &u.name {
        Some(n) if !n.is_empty() => Some(n.split(' ').next().unwrap_or("").to_string()),
        _ => None,
    }
}
pub fn cap(s: &str) -> String {
    if s.is_empty() { s.to_string() } else { cap_first(s) }
}

/// `String(v)` for a JSON value.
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

/// A regex built at registration time from a runtime string (`new RegExp(src, flags)`), compiled once and kept.
pub fn leak_re(src: String, flags: &'static str) -> &'static JsRegex {
    let s: &'static str = Box::leak(src.into_boxed_str());
    Box::leak(Box::new(JsRegex::new(s, flags)))
}

/* ---------- sentences ---------- */

const POLITE: &str = r"(?:(?:hey|hi|ok|okay|so|please|pls|pip|lifeline|can you|could you|would you|will you|i'?d like you to|i want you to)[,\s]+)*";
/// An anchored, case-insensitive rule that tolerates a polite opening, a trailing "please" or "thanks" and a question mark.
pub fn rx(body: &str) -> &'static JsRegex {
    leak_re(format!(r"^{POLITE}(?:{body})(?:[,\s]+(?:please|thanks|thank you))?\s*\?*$"), "i")
}

/// "Mum", "my mum" and "MUM" are the same person. Shown with a capital.
pub fn person_name(s: &str) -> String {
    let t = js_re!(r"^@").replace(js_trim(s), "");
    let t = js_re!(r"^(?:my|our)\s+", "i").replace(&t, "");
    let t = js_re!(r"[.,!?]+$").replace(&t, "");
    cap(js_trim(&t))
}

pub fn esc_re(s: &str) -> String {
    js_re!(r"[.*+?^${}()|[\]\\]", "g").replace(s, r"\$&")
}

const NUM: [(&str, f64); 18] = [
    ("a", 1.0), ("an", 1.0), ("one", 1.0), ("two", 2.0), ("three", 3.0), ("four", 4.0), ("five", 5.0), ("six", 6.0), ("seven", 7.0),
    ("eight", 8.0), ("nine", 9.0), ("ten", 10.0), ("eleven", 11.0), ("twelve", 12.0), ("couple", 2.0), ("a couple of", 2.0), ("few", 3.0), ("a few", 3.0),
];
pub fn to_num(s: Option<&str>) -> Option<f64> {
    let s = s.filter(|s| !s.is_empty())?;
    let t = js_trim(s).to_lowercase();
    if js_re!(r"^\d+$").test(&t) {
        return Some(js_number(&t));
    }
    NUM.iter().find(|(k, _)| *k == t).map(|(_, v)| *v)
}

pub const WEEKDAYS: [&str; 7] = ["sunday", "monday", "tuesday", "wednesday", "thursday", "friday", "saturday"];
pub const MONTHS: [&str; 12] = ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"];
pub fn weekday_of(s: &str) -> Option<usize> {
    let t = js_trim(s).to_lowercase();
    let head = js_slice(&t, 0, Some(3));
    let i = WEEKDAYS.iter().position(|d| d.starts_with(&head));
    i.filter(|_| js_len(js_trim(s)) >= 3)
}
pub fn month_of(s: &str) -> Option<u32> {
    let t = js_trim(s).to_lowercase();
    if js_len(&t) < 3 {
        return None;
    }
    let head = js_slice(&t, 0, Some(3));
    MONTHS.iter().position(|m| m.starts_with(&head)).map(|i| i as u32 + 1)
}

/* ---------- days ---------- */

/// The IANA zone (UTC when it can't be read).
pub fn tz_of(name: &str) -> Tz {
    name.parse().unwrap_or(Tz::UTC)
}
/// `DateTime.fromJSDate(t).setZone(tz)`
pub fn local(t: DateTime<Utc>, tz: &str) -> DateTime<Tz> {
    t.with_timezone(&tz_of(tz))
}
/// The local calendar day of an instant.
pub fn local_date(t: DateTime<Utc>, tz: &str) -> NaiveDate {
    local(t, tz).date_naive()
}
/// A local wall-clock time as an instant, the way luxon settles it: a time skipped by a clock change moves
/// forward by the gap; a time that happens twice is the first.
pub fn at_local(d: NaiveDate, hour: u32, minute: u32, tz: &str) -> DateTime<Utc> {
    let z = tz_of(tz);
    let naive: NaiveDateTime = d.and_hms_opt(hour, minute, 0).unwrap_or_else(|| d.and_hms_opt(0, 0, 0).unwrap_or_default());
    match z.from_local_datetime(&naive) {
        LocalResult::Single(x) => x.with_timezone(&Utc),
        LocalResult::Ambiguous(a, _) => a.with_timezone(&Utc),
        LocalResult::None => {
            let before = z.offset_from_utc_datetime(&(naive - Duration::days(1))).fix().local_minus_utc();
            Utc.from_utc_datetime(&(naive - Duration::seconds(before as i64)))
        }
    }
}
/// `startOf("day").toJSDate()` for a local day.
pub fn day_start(d: NaiveDate, tz: &str) -> DateTime<Utc> {
    at_local(d, 0, 0, tz)
}
/// The person's local day today (`today(user, now)`, a start-of-day in their zone).
pub fn today(user: &User, now: DateTime<Utc>) -> NaiveDate {
    local_date(now, &user.tz)
}
/// `d.toISODate()`
pub fn iso_day(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}
/// `DateTime.fromISO(isoDay)` as a day; None when it isn't one (luxon's invalid DateTime).
pub fn day_of(iso: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(iso, "%Y-%m-%d").ok()
}
pub fn days_between(a: &str, b: &str) -> i64 {
    match (day_of(a), day_of(b)) {
        (Some(a), Some(b)) => (b - a).num_days(),
        _ => 0,
    }
}
/// luxon `plus({ months: n })` on a day (clamped to the month's end).
pub fn plus_months(d: NaiveDate, n: i64) -> Option<NaiveDate> {
    if n >= 0 { d.checked_add_months(Months::new(n as u32)) } else { d.checked_sub_months(Months::new((-n) as u32)) }
}
pub fn plus_years(d: NaiveDate, n: i64) -> Option<NaiveDate> {
    plus_months(d, n * 12)
}
pub fn plus_days(d: NaiveDate, n: i64) -> NaiveDate {
    d.checked_add_signed(Duration::days(n)).unwrap_or(d)
}
/// `toFormat` on a day with a chrono pattern ("d LLL" is "%-d %b").
pub fn fmt_day(d: NaiveDate, pattern: &str) -> String {
    d.format(pattern).to_string()
}
pub fn say_day(iso: &str, tz: &str, now: DateTime<Utc>) -> String {
    let Some(d) = day_of(iso) else { return "Invalid DateTime".into() };
    let same_year = d.year() == local(now, tz).year();
    fmt_day(d, if same_year { "%-d %b" } else { "%-d %b %Y" })
}

fn chrono_first(text: &str, user: &User, now: DateTime<Utc>) -> Option<chrono_nl::ParsedResult> {
    let offset = local(now, &user.tz).offset().fix().local_minus_utc() / 60;
    chrono_nl::parse(text, ParsingReference { instant: now, timezone: Some(offset) }, ParsingOption::default()).into_iter().next()
}

/// A day someone names in the past: "1 Oct", "Monday", "yesterday", "last week". Never a future day.
pub fn past_day(text: Option<&str>, user: &User, now: DateTime<Utc>) -> Option<String> {
    let t0 = today(user, now);
    let t = js_trim(text.unwrap_or("")).to_lowercase();
    if t.is_empty() || js_re!(r"^(?:today|now|this morning|tonight|this evening)$").test(&t) {
        return Some(iso_day(t0));
    }
    if js_re!(r"^(?:yesterday|last night)$").test(&t) {
        return Some(iso_day(plus_days(t0, -1)));
    }
    let r = chrono_first(&t, user, now)?;
    let mut d = local_date(r.start.date(), &user.tz);
    if d > t0 {
        if r.start.is_certain(Component::Year) {
            return None;
        }
        d = if r.start.is_certain(Component::Month) || r.start.is_certain(Component::Day) { plus_years(d, -1)? } else { plus_days(d, -7) };
        if d > t0 {
            d = plus_days(d, -7);
        }
    }
    Some(iso_day(d))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DayMonth {
    pub month: i32,
    pub day: i32,
    pub year: Option<i32>,
}
/// "4 June 2019", "12 August": the day and month (and the year when given).
pub fn day_month(text: &str, user: &User, now: DateTime<Utc>) -> Option<DayMonth> {
    let r = chrono_first(text, user, now)?;
    if !r.start.is_certain(Component::Day) || !r.start.is_certain(Component::Month) {
        return None;
    }
    Some(DayMonth {
        month: r.start.get(Component::Month)?,
        day: r.start.get(Component::Day)?,
        year: if r.start.is_certain(Component::Year) { r.start.get(Component::Year) } else { None },
    })
}

fn days_in_month(y: i32, m: u32) -> u32 {
    let Some(start) = NaiveDate::from_ymd_opt(y, m, 1) else { return 28 };
    let next = if m == 12 { NaiveDate::from_ymd_opt(y + 1, 1, 1) } else { NaiveDate::from_ymd_opt(y, m + 1, 1) };
    next.map(|n| (n - start).num_days() as u32).unwrap_or(28)
}

/// The next time a yearly day comes round at a local clock time (today counts if the time hasn't passed).
pub fn next_yearly(month: i64, day: i64, user: &User, now: DateTime<Utc>, hour: u32) -> DateTime<Utc> {
    let lnow = local(now, &user.tz);
    let m = month.clamp(1, 12) as u32;
    let at = |y: i32| {
        let dd = (day.max(1) as u32).min(days_in_month(y, m));
        let date = NaiveDate::from_ymd_opt(y, m, dd).unwrap_or_default();
        at_local(date, hour, 0, &user.tz)
    };
    let mut d = at(lnow.year());
    if d <= now {
        d = at(lnow.year() + 1);
    }
    d
}

/// A five-field cron at a local clock time, with the minute nudged off :00 so jobs never land together.
pub fn daily_cron(hour: i64, minute: Option<i64>, dow: &str) -> String {
    format!("{} {} * * {}", minute.unwrap_or(7), hour, dow)
}
pub fn clock_of(hour: i64, minute: i64) -> String {
    format!("{hour:02}:{minute:02}")
}

/// "9pm", "21:00", "at 8" → hour and minute.
pub fn read_clock(text: Option<&str>) -> Option<(i64, i64)> {
    let text = text.filter(|t| !t.is_empty())?;
    let m = js_re!(r"^\s*(?:at\s+)?(\d{1,2})(?::|\.)?(\d{2})?\s*(am|pm)?\s*$", "i").exec(text)?;
    let mut h = js_number(m.str(1)) as i64;
    let min = m.get(2).map(js_number).unwrap_or(0.0) as i64;
    let ap = m.get(3).map(str::to_lowercase);
    if ap.as_deref() == Some("pm") && h < 12 {
        h += 12;
    }
    if ap.as_deref() == Some("am") && h == 12 {
        h = 0;
    }
    if h > 23 || min > 59 {
        return None;
    }
    Some((h, min))
}

/* ---------- jobs ---------- */

/// One recurring job of this kind per person: the old one goes, the new one starts. Returns its id.
pub async fn ensure_cron(db: &Db, user: &User, kind: &str, cron: &str, payload: Option<Value>) -> Result<i64> {
    db.query(r"UPDATE jobs SET active=false WHERE user_id=$1 AND kind=$2 AND active", params![user.id, kind]).await?;
    scheduler::schedule(db, NewJob { user_id: Some(user.id), kind: kind.into(), cron: Some(cron.into()), tz: Some(user.tz.clone()), payload: Some(payload.unwrap_or_else(|| json!({}))), run_at: None }).await
}
/// Keep a daily sweep job (one per person) if there isn't one already.
pub async fn keep_daily(db: &Db, user: &User, kind: &str, cron: &str) -> Result<()> {
    let has = db.one(r"SELECT 1 FROM jobs WHERE user_id=$1 AND kind=$2 AND active", params![user.id, kind]).await?;
    if has.is_none() {
        scheduler::schedule(db, NewJob { user_id: Some(user.id), kind: kind.into(), cron: Some(cron.into()), tz: Some(user.tz.clone()), payload: None, run_at: None }).await?;
    }
    Ok(())
}
pub async fn stop_jobs(db: &Db, user_id: i64, kind: &str) -> Result<()> {
    db.query(r"UPDATE jobs SET active=false WHERE user_id=$1 AND kind=$2 AND active", params![user_id, kind]).await?;
    Ok(())
}

/// `tell()` options.
#[derive(Debug, Clone, Default)]
pub struct TellOpts {
    pub buttons: Option<Vec<Button>>,
    pub exempt: bool,
    pub kind: Option<String>,
}

/// A message to someone in the circle (a buddy's request, a caregiver's alert). It goes through push(),
/// so their quiet hours, calm mode and quiet days apply unless it's marked exempt.
pub async fn tell(db: &Db, user_id: i64, text: &str, opts: TellOpts) -> Result<()> {
    let buttons = opts.buttons.map(|b| serde_json::to_value(b).unwrap_or(Value::Null));
    let payload = obj! { "text" => text, "buttons" => buttons, "exempt" => opts.exempt, "kind" => opts.kind.unwrap_or_else(|| "well".into()) };
    scheduler::schedule(db, NewJob { user_id: Some(user_id), kind: "well_send".into(), payload: Some(Value::Object(payload)), run_at: Some(Utc::now()), cron: None, tz: None }).await?;
    Ok(())
}

/// `await deps.getUser(job.user_id!)`
pub async fn job_user(job: &scheduler::Job, deps: &scheduler::SchedulerDeps) -> Option<User> {
    match job.user_id {
        Some(id) => deps.get_user(id).await,
        None => None,
    }
}

/* ---------- the model, used lightly ---------- */

/// A short model call in a gentle voice. None with no model, over budget, or on any failure: callers always have a plain fallback.
pub async fn think(db: &Db, user: &User, instruction: &str, json: bool, max: Option<u32>) -> Result<Option<String>> {
    use crate::intent::providers::{complete, provider_name, CompleteOpts, Msg};
    if provider_name().is_none() || crate::base::budget::over_budget(db, user.id).await? {
        return Ok(None);
    }
    let opts = CompleteOpts {
        system: "You are lifeline, a calm, kind personal assistant. Plain words, short, warm, never preachy. Never diagnose or give medical advice. No emoji. No em dashes.".into(),
        messages: vec![Msg::user(instruction)],
        json,
        max_tokens: Some(max.unwrap_or(400)),
        ..Default::default()
    };
    let Some(r) = complete(opts, None).await else { return Ok(None) };
    if let Err(e) = crate::base::budget::record_usage(db, user.id, r.usage.input, r.usage.output).await {
        warn!(err = %e, "wellbeing model call failed");
        return Ok(None);
    }
    Ok(if r.text.is_empty() { None } else { Some(r.text) })
}

/* ---------- crisis ---------- */

/// The source of `CRISIS`: words that suggest someone may be thinking of harming themselves. Deliberately specific:
/// everyday phrases ("I cut myself cooking") stay out.
pub const CRISIS_SRC: &str = r"\b(?:kill(?:ing)?\s+my\s?self|end(?:ing)?\s+my\s+(?:own\s+)?life|take\s+my\s+(?:own\s+)?life|end\s+it\s+all(?!\s+(?:with|for|on|in|at)\b)|(?:want|wanna|going|plan(?:ning)?|ready)\s+to\s+die(?!\s+(?:laughing|of\s+(?:laughter|embarrassment|boredom|shame)|for\s+(?:a|some|this|that|one)\b))|wish\s+i\s+(?:was|were)\s+dead|wish\s+i\s+(?:wasn'?t|weren'?t)\s+(?:alive|here|born)|better\s+off\s+(?:dead|without\s+me)|suicid\w*(?!\s+squad)|self[- ]?harm\w*|(?:want|going|thinking\s+(?:about|of))\s+(?:to\s+)?(?:hurt|hurting|cut|cutting)\s+my\s?self|(?:been|started|keep|kept)\s+(?:cutting|hurting)\s+my\s?self|don'?t\s+want\s+to\s+(?:be\s+alive|live|be\s+here\s+any\s?more|wake\s+up)|no\s+reason\s+to\s+(?:live|go\s+on)|can'?t\s+go\s+on\s+(?:living|any\s?more)|not\s+worth\s+living|overdos(?:e|ing)\s+on\s+purpose|take\s+all\s+my\s+(?:pills|tablets))\b";
/// `CRISIS` (case-insensitive).
pub fn crisis() -> &'static JsRegex {
    js_re!(CRISIS_SRC, "i")
}

/// Emergency numbers we're sure of. Anywhere else we say "your local emergency number" rather than guess.
fn emergency(c: &str) -> Option<&'static str> {
    match c {
        "US" | "CA" | "MX" => Some("911"),
        "GB" => Some("999"),
        "AU" => Some("000"),
        "NZ" => Some("111"),
        "IN" | "NG" | "KE" | "GH" | "ZA" => Some("112"),
        _ if "AT BE BG HR CY CZ DK EE FI FR DE GR HU IE IT LV LT LU MT NL PL PT RO SK SI ES SE NO CH IS".split(' ').any(|x| x == c) => Some("112"),
        _ => None,
    }
}

/// Warm, short, and pointing to real help wherever the person is. No lecture, no single country's helpline.
pub fn crisis_reply(user: &User) -> String {
    let c = crate::base::money::country_of(user);
    let n = c.as_deref().and_then(emergency);
    [
        "I'm really glad you told me. You don't have to hold this on your own.".to_string(),
        format!(
            "If you might act on these thoughts, or you're in danger right now, please call {} now.",
            match n {
                Some(n) => format!("{n}, the emergency number where you are,"),
                None => "your local emergency number".into(),
            }
        ),
        "To talk to someone, free and confidential, https://findahelpline.com finds a helpline near you, by phone, text or chat.".into(),
        "I'm here too. Tell me what's going on, if you'd like.".into(),
    ]
    .join("\n\n")
}

/* ---------- buttons ---------- */

type Sub = Arc<dyn Fn(Db, User, Vec<String>, DateTime<Utc>) -> BoxFuture<'static, Result<ButtonReply>> + Send + Sync>;
static SUBS: LazyLock<RwLock<Vec<(String, Sub)>>> = LazyLock::new(Default::default);

/// Each file registers its own button family: "wb:m:3" goes to the "m" handler with ["3"].
pub fn on_button<F, Fut>(sub: &str, f: F)
where
    F: Fn(Db, User, Vec<String>, DateTime<Utc>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<ButtonReply>> + Send + 'static,
{
    let h: Sub = Arc::new(move |a, b, c, d| Box::pin(f(a, b, c, d)));
    let mut g = SUBS.write().unwrap_or_else(|e| e.into_inner());
    match g.iter_mut().find(|(k, _)| k == sub) {
        Some(slot) => slot.1 = h,
        None => g.push((sub.to_string(), h)),
    }
}
pub async fn wb_button(db: Db, user: User, data: String, now: DateTime<Utc>) -> Result<ButtonReply> {
    let parts: Vec<String> = data.split(':').map(str::to_string).collect();
    let sub = parts.get(1).cloned();
    let rest: Vec<String> = parts.iter().skip(2).cloned().collect();
    let f = sub.and_then(|s| SUBS.read().unwrap_or_else(|e| e.into_inner()).iter().find(|(k, _)| *k == s).map(|(_, h)| h.clone()));
    match f {
        Some(f) => f(db, user, rest, now).await,
        None => Ok(ButtonReply::text("That button doesn't do anything any more.")),
    }
}
/// `Number(parts[i])`: NaN when the part is missing.
pub fn part_num(parts: &[String], i: usize) -> f64 {
    parts.get(i).map(|s| js_number(s)).unwrap_or(f64::NAN)
}

/// A sticker only on real moments, and never in calm mode.
pub fn cheers(user: &User) -> Option<String> {
    if is_calm(user) { None } else { Some("cheers".into()) }
}

/// The first time a recurring prompt arrives, it says how to stop it. Returns the hint to append (or ""), and remembers it was said.
pub async fn stop_hint(db: &Db, user: &mut User, key: &str, words: &str) -> Result<String> {
    let mut told = match wb(user).get("told") {
        Some(Value::Object(m)) => m.clone(),
        _ => Map::new(),
    };
    if told.get(key).is_some_and(truthy) {
        return Ok(String::new());
    }
    told.insert(key.to_string(), Value::Bool(true));
    set_wb(db, user, obj! { "told" => told }).await?;
    Ok(format!("\n\nSay \"{words}\" any time to stop these."))
}

/// Top-level side effects of the TypeScript module, in source order.
pub fn register() {
    scheduler::on_job("well_send", |job, deps| async move {
        let Some(user) = job_user(&job, &deps).await else { return Ok(()) };
        if !truthy(&job.payload["text"]) {
            return Ok(());
        }
        let kind = match &job.payload["kind"] {
            Value::Null => "well".to_string(),
            k => js_string(k),
        };
        let text = js_string(&job.payload["text"]);
        let buttons: Option<Vec<Button>> = serde_json::from_value(job.payload["buttons"].clone()).ok();
        scheduler::push(&deps, &user, &kind, &text, PushOpts { buttons, exempt: job.payload["exempt"] == Value::Bool(true), now: None }).await?;
        Ok(())
    });
}
