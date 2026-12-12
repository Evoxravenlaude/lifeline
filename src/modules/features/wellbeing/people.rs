//! Port of `lifeline-ts/src/modules/features/wellbeing/people.ts` (642 lines of TypeScript).
//!
//! People: keep in touch, caregiver reminders by text, and accountability buddies.
//!
//! Keep in touch speaks through the morning brief unless the person asked for a ping. A conversation
//! starter comes from their own notes and confirmed memories that mention the name.
//! Caregiver reminders reach someone outside lifeline by SMS, so they start only after that person
//! texts YES to a one-time consent message. Their replies come in through handle_care_sms (see the core
//! hook in docs/features/wellbeing.md).
//! Buddies are two people in the circle who both said yes; each sees only the other's check-ins for
//! the one habit they share.

use super::shared::{
    cancel_job, clock_of, day_of, days_between, esc_re, first, iso_day, js_string, job_user, keep_daily, on_button, part_num, person_name, plus_days, read_clock, rx, set_wb, stop_hint, tell, to_num, today, wb, weekday_of, TellOpts,
    WEEKDAYS,
};
use crate::base::plugins::{add_brief_section, add_capability, add_cues, add_examples, add_rules, add_schema, add_text_reply_handler, ButtonReply, Card};
use crate::base::scheduler::{on_job, push, schedule, NewJob, PushOpts};
use crate::channels::sms::{normalise_phone, send_sms, sms_provider};
use crate::modules::life::yours;
use crate::policy::engine::{propose, Decision};
use crate::prelude::*;

/* =====================================================================
 * 1. Keep in touch
 * ===================================================================== */

#[derive(Debug, Clone)]
struct Person {
    id: i64,
    name: String,
    every_days: i64,
    weekday: Option<i64>,
    ping: bool,
    last_contact: Option<String>,
    nudged_on: Option<String>,
    created: String,
}
impl Person {
    fn from_row(r: &Row) -> Person {
        Person {
            id: r.int("id"),
            name: r.string("name"),
            every_days: r.int("every_days"),
            weekday: r.i64("weekday"),
            ping: r.flag("ping"),
            last_contact: r.str("last_contact"),
            nudged_on: r.str("nudged_on"),
            created: r.string("created"),
        }
    }
}
const PEOPLE: &str = r"SELECT id, name, every_days, weekday, ping, to_char(last_contact,'YYYY-MM-DD') AS last_contact, to_char(nudged_on,'YYYY-MM-DD') AS nudged_on, to_char(created_at AT TIME ZONE $2,'YYYY-MM-DD') AS created FROM well_people WHERE user_id=$1 AND active";
async fn people(db: &Db, user: &User) -> Result<Vec<Person>> {
    Ok(db.query(&format!("{PEOPLE} ORDER BY id"), params![user.id, user.tz.clone()]).await?.iter().map(Person::from_row).collect())
}
async fn find_person(db: &Db, user: &User, name: &str) -> Result<Option<Person>> {
    let n = person_name(name).to_lowercase();
    let all = people(db, user).await?;
    let ws = js_re!(r"\s+");
    let head = |s: &str| ws.split(s).into_iter().next().unwrap_or_default();
    if let Some(p) = all.iter().find(|p| p.name.to_lowercase() == n) {
        return Ok(Some(p.clone()));
    }
    Ok(all.iter().find(|p| head(&p.name.to_lowercase()) == head(&n)).cloned())
}

/// "Sunday", "2 weeks", "month", "few weeks", "fortnight" → a cadence: (every_days, weekday).
pub fn read_every(text: &str) -> Option<(i64, Option<usize>)> {
    let t = js_trim(text).to_lowercase();
    let t = js_re!(r"^(?:every|each|once a|once every)\s+").replace(&t, "");
    let t = js_re!(r"\s+or so$").replace(&t, "");
    let wd = if js_re!(r"^(?:sunday|monday|tuesday|wednesday|thursday|friday|saturday|sun|mon|tue|tues|wed|thu|thur|thurs|fri|sat)s?$").test(&t) { weekday_of(&t) } else { None };
    if let Some(wd) = wd {
        return Some((7, Some(wd)));
    }
    if js_re!(r"^(?:day|daily)$").test(&t) {
        return Some((1, None));
    }
    if js_re!(r"^(?:week|weekly)$").test(&t) {
        return Some((7, None));
    }
    if js_re!(r"^(?:fortnight|other week|two weeks)$").test(&t) {
        return Some((14, None));
    }
    if js_re!(r"^(?:month|monthly)$").test(&t) {
        return Some((30, None));
    }
    if js_re!(r"^(?:year|yearly)$").test(&t) {
        return Some((365, None));
    }
    let m = js_re!(r"^(\d+|a|an|one|two|three|four|five|six|seven|eight|nine|ten|eleven|twelve|a couple of|couple of|a few|few)\s+(days?|weeks?|months?)$").exec(&t)?;
    let n = to_num(Some(&js_re!(r" of$").replace(m.str(1), ""))).unwrap_or(1.0);
    let unit = m.str(2);
    let days = if unit.starts_with("day") { n } else if unit.starts_with("week") { n * 7.0 } else { n * 30.0 };
    if (1.0..=365.0).contains(&days) { Some((days as i64, None)) } else { None }
}
fn say_every(every_days: i64, weekday: Option<i64>) -> String {
    if let Some(w) = weekday {
        return format!("every {}", cap_first(WEEKDAYS.get(w as usize).copied().unwrap_or("")));
    }
    match every_days {
        1 => "every day".into(),
        7 => "every week".into(),
        14 => "every two weeks".into(),
        d if d % 30 == 0 => {
            if d == 30 { "every month".into() } else { format!("every {} months", d / 30) }
        }
        d if d % 7 == 0 => format!("every {} weeks", d / 7),
        d => format!("every {d} days"),
    }
}

fn wd_num(d: NaiveDate) -> i64 {
    d.weekday().num_days_from_sunday() as i64
}

/// Is this person due today, and since when have they been due?
fn due_of(p: &Person, t0: NaiveDate) -> (bool, NaiveDate) {
    if let Some(w) = p.weekday {
        let mut d = t0;
        for _ in 0..7 {
            if wd_num(d) == w {
                break;
            }
            d = plus_days(d, -1);
        }
        let created = day_of(&p.created);
        let last_ok = match p.last_contact.as_deref() {
            None | Some("") => true,
            Some(l) => day_of(l).is_some_and(|l| l < d),
        };
        let due = created.is_some_and(|c| d >= c) && last_ok;
        let mut next = plus_days(t0, 1);
        for _ in 0..7 {
            if wd_num(next) == w {
                break;
            }
            next = plus_days(next, 1);
        }
        return (due, if due { t0 } else { next });
    }
    let base = day_of(p.last_contact.as_deref().unwrap_or(&p.created));
    match base {
        Some(b) => {
            let next = plus_days(b, p.every_days);
            (next <= t0, next)
        }
        None => (false, t0),
    }
}
fn fmt_next(d: NaiveDate) -> String {
    d.format("%a %-d %b").to_string()
}

/// Something to talk about, from the person's own notes and confirmed memories that mention the name.
async fn starter(db: &Db, user_id: i64, name: &str) -> Result<Option<String>> {
    let re = format!(r"\m{}\M", esc_re(&name.to_lowercase()));
    let n = db.one(r"SELECT text FROM notes WHERE user_id=$1 AND lower(text) ~ $2 ORDER BY id DESC LIMIT 1", params![user_id, re.clone()]).await?;
    let m = if n.is_some() { None } else { db.one(r"SELECT fact AS text FROM memories WHERE user_id=$1 AND confirmed AND lower(fact) ~ $2 ORDER BY id DESC LIMIT 1", params![user_id, re]).await? };
    let t = n.or(m).and_then(|r| r.str("text")).map(|t| js_trim(&t).to_string());
    let Some(t) = t.filter(|t| !t.is_empty()) else { return Ok(None) };
    let s = yours(&t);
    Ok(Some(if js_len(&s) > 90 { format!("{}...", js_slice(&s, 0, Some(87)).trim_end()) } else { s }))
}

/* =====================================================================
 * 7. Caregiver mode
 * ===================================================================== */

fn pronouns(s: &str) -> String {
    let s = js_re!(r"\b(?:her|his|their)\b", "gi").replace(s, "your");
    let s = js_re!(r"\b(?:she|he|they)\b", "gi").replace(&s, "you");
    js_re!(r"\bthemselves|herself|himself\b", "gi").replace(&s, "yourself")
}
fn care_text(task: &str) -> String {
    let t = pronouns(&js_re!(r"[.!]+$").replace(js_trim(task), ""));
    if js_re!(r"^(?:take|check|do|drink|eat|use|measure|go|call)\b", "i").test(&t) { t } else { format!("take {t}") }
}
fn phone_re() -> &'static JsRegex {
    js_re!(r"^\+?[\d\s().-]{7,20}$")
}
fn digit_count(s: &str) -> usize {
    s.chars().filter(|c| c.is_ascii_digit()).count()
}

#[derive(Debug, Clone)]
struct Care {
    id: i64,
    user_id: i64,
    who: String,
    phone: String,
    task: String,
    at_time: String,
    tz: String,
    status: String,
    job_id: Option<i64>,
}
impl Care {
    fn from_row(r: &Row) -> Care {
        Care {
            id: r.int("id"),
            user_id: r.int("user_id"),
            who: r.string("who"),
            phone: r.string("phone"),
            task: r.string("task"),
            at_time: r.string("at_time"),
            tz: r.string("tz"),
            status: r.string("status"),
            job_id: r.i64("job_id"),
        }
    }
}

/// "Lagos" from "Africa/Lagos".
fn place_of(tz: &str) -> String {
    tz.split('/').next_back().unwrap_or("").replace('_', " ")
}
/// The clock the other person lives on: the city they named, else their number's country when it has one zone,
/// else yours (same country, or a country code we don't know). None when a named city can't be found.
pub async fn their_zone(owner: &User, phone: &str, city: Option<&str>) -> Option<String> {
    if let Some(city) = city.filter(|c| !c.is_empty()) {
        return crate::base::geo::find_city(city).await.map(|p| p.tz);
    }
    let z = crate::base::phonezone::zone_for_phone(phone);
    if let Some((country, tz)) = z.and_then(|z| z.tz.filter(|t| !t.is_empty()).map(|tz| (z.country, tz))) {
        return Some(if Some(country) == crate::base::money::country_of(owner) { owner.tz.clone() } else { tz });
    }
    Some(owner.tz.clone())
}

fn consent_body(owner: Option<String>, who: &str, task: &str, at_time: &str) -> String {
    format!(
        "Hi {who}, this is lifeline, a reminder service. {} would like me to text you each day at {at_time}: \"Time to {task}.\" Reply YES to agree, or NO if you'd rather not. Reply STOP any time to end it.",
        owner.unwrap_or_else(|| "Someone who cares about you".into())
    )
}

/// Core hook: an inbound SMS from a number that has a caregiver reminder. Returns the text to send back,
/// or None when the message isn't one of ours (core carries on as normal). Handles YES, NO, STOP and TAKEN.
pub async fn handle_care_sms(db: &Db, from: &str, text: &str, now: Option<DateTime<Utc>>) -> Result<Option<String>> {
    let now = now.unwrap_or_else(Utc::now);
    let phone = normalise_phone(from, None);
    let rows: Vec<Care> = db.query(r"SELECT * FROM well_care WHERE phone=$1 AND status IN ('asked','active') ORDER BY id", params![phone]).await?.iter().map(Care::from_row).collect();
    if rows.is_empty() {
        return Ok(None);
    }
    let t = js_trim(text).to_uppercase();
    let t = js_re!(r"[.!]+$").replace(&t, "");
    let t = js_re!(r"\s+", "g").replace(&t, " ");
    let asked: Vec<&Care> = rows.iter().filter(|r| r.status == "asked").collect();
    let active: Vec<&Care> = rows.iter().filter(|r| r.status == "active").collect();
    if js_re!(r"^(?:YES|Y|YES PLEASE|OK|OKAY|SURE|I AGREE|AGREE)$").test(&t) && !asked.is_empty() {
        // One yes answers one ask: the most recent. Someone else's request waits for its own yes.
        let latest = asked[asked.len() - 1];
        for c in [latest] {
            let mut hm = c.at_time.split(':').map(js_number);
            let (h, m) = (hm.next().unwrap_or(f64::NAN), hm.next().unwrap_or(f64::NAN));
            let job_id = schedule(
                db,
                NewJob { user_id: Some(c.user_id), kind: "well_care_dose".into(), cron: Some(format!("{} {} * * *", js_num_str(m), js_num_str(h))), tz: Some(c.tz.clone()), payload: Some(json!({ "careId": c.id })), run_at: None },
            )
            .await?;
            db.query(r"UPDATE well_care SET status='active', job_id=$2 WHERE id=$1", params![c.id, job_id]).await?;
            let owner_tz = db.one(r"SELECT tz FROM users WHERE id=$1", params![c.user_id]).await?.and_then(|r| r.str("tz"));
            let zone = match owner_tz.as_deref() {
                Some(o) if !o.is_empty() && o != c.tz => format!(" their time ({})", place_of(&c.tz)),
                _ => String::new(),
            };
            tell(
                db,
                c.user_id,
                &format!("{} said yes. I'll text them at {}{zone} each day: \"Time to {}.\" If they haven't replied TAKEN within two hours, I'll tell you quietly.", c.who, c.at_time, c.task),
                TellOpts { exempt: true, kind: Some("well_care".into()), ..Default::default() },
            )
            .await?;
        }
        let others = asked.len() - 1;
        return Ok(Some(format!(
            "Thank you. I'll text you at {} each day. Reply TAKEN when it's done, or STOP to end these any time.{}",
            latest.at_time,
            if others > 0 { " Someone else asked as well; reply YES again to agree to theirs too." } else { "" }
        )));
    }
    if js_re!(r"^(?:NO|N|NO THANKS|NO THANK YOU)$").test(&t) && !asked.is_empty() {
        for c in [asked[asked.len() - 1]] {
            db.query(r"UPDATE well_care SET status='declined' WHERE id=$1", params![c.id]).await?;
            tell(db, c.user_id, &format!("{} said no thanks to the daily texts, so I won't send any.", c.who), TellOpts { exempt: true, kind: Some("well_care".into()), ..Default::default() }).await?;
        }
        return Ok(Some("No problem. I won't text you again.".into()));
    }
    if js_re!(r"^(?:STOP|STOP ALL|UNSUBSCRIBE|END|CANCEL|QUIT)$").test(&t) {
        for c in &rows {
            db.query(r"UPDATE well_care SET status='stopped' WHERE id=$1", params![c.id]).await?;
            if let Some(j) = c.job_id.filter(|j| *j != 0) {
                cancel_job(db, j).await?;
            }
            tell(db, c.user_id, &format!("{} asked to stop the daily texts, so they've stopped.", c.who), TellOpts { exempt: true, kind: Some("well_care".into()), ..Default::default() }).await?;
        }
        return Ok(Some("Stopped. You won't get any more texts from lifeline.".into()));
    }
    if js_re!(r"^(?:TAKEN|DONE|TOOK IT|YES TAKEN|TAKEN IT|DID IT)$").test(&t) && !active.is_empty() {
        let ids: Vec<i64> = active.iter().map(|c| c.id).collect();
        let log = db
            .one(r"SELECT l.id FROM well_care_logs l WHERE l.care_id = ANY($1::int[]) AND l.taken_at IS NULL AND l.sent_at > $2::timestamptz - interval '18 hours' ORDER BY l.id DESC LIMIT 1", params![ids, now])
            .await?;
        let Some(log) = log else { return Ok(Some("Thank you. Nothing's waiting just now.".into())) };
        db.query(r"UPDATE well_care_logs SET taken_at=$2 WHERE id=$1", params![log.int("id"), now]).await?;
        return Ok(Some("Thank you, noted.".into()));
    }
    Ok(None)
}

/* =====================================================================
 * 12. Accountability buddies
 * ===================================================================== */

fn handle_eq(prefs: &Map<String, Value>, w: &str) -> bool {
    let h = prefs.get("wb").and_then(|x| x.get("handle")).filter(|v| !v.is_null()).map(js_string).unwrap_or_default();
    let u = prefs.get("username").filter(|v| !v.is_null()).map(js_string).unwrap_or_default();
    h.to_lowercase() == w || u.to_lowercase() == w
}

/// Someone in the circle by @handle (their buddy name or Telegram username), or by name if only one matches. Never yourself.
pub async fn find_member(db: &Db, who: &str, self_id: i64) -> Result<Option<User>> {
    let w = js_re!(r"^@").replace(js_trim(who), "").to_lowercase();
    if w.is_empty() {
        return Ok(None);
    }
    let rows: Vec<User> = db
        .query(
            r"SELECT * FROM users WHERE id<>$1 AND (lower(coalesce(prefs->'wb'->>'handle','')) = $2 OR lower(coalesce(prefs->>'username','')) = $2 OR lower(coalesce(name,'')) = $2 OR lower(split_part(coalesce(name,''),' ',1)) = $2) ORDER BY id",
            params![self_id, w.clone()],
        )
        .await?
        .iter()
        .map(User::from_row)
        .collect();
    let handle: Vec<&User> = rows.iter().filter(|r| handle_eq(&r.prefs, &w)).collect();
    if handle.len() == 1 {
        return Ok(Some(handle[0].clone()));
    }
    Ok(if rows.len() == 1 { Some(rows[0].clone()) } else { None })
}
fn name_of(u: &User) -> String {
    if let Some(f) = first(u) {
        return f;
    }
    match wb(u).get("handle") {
        Some(h) if truthy(h) => format!("@{}", js_string(h)),
        _ => "Your buddy".into(),
    }
}
fn habit_word(h: &str) -> String {
    js_re!(r"^(?:my|the)\s+").replace(&js_trim(h).to_lowercase(), "")
}

#[derive(Debug, Clone)]
struct Pair {
    id: i64,
    from_user: i64,
    to_user: i64,
    habit: String,
    status: String,
    other: i64,
}
impl Pair {
    fn from_row(r: &Row) -> Pair {
        Pair { id: r.int("id"), from_user: r.int("from_user"), to_user: r.int("to_user"), habit: r.string("habit"), status: r.string("status"), other: 0 }
    }
}

async fn user_by_id(db: &Db, id: i64) -> Result<Option<User>> {
    Ok(db.one(r"SELECT * FROM users WHERE id=$1", params![id]).await?.map(|r| User::from_row(&r)))
}

async fn answer_pair(db: &Db, user: &User, pair: Option<&Pair>, yes: bool) -> Result<String> {
    let Some(pair) = pair.filter(|p| p.to_user == user.id && p.status == "asked") else {
        return Ok("That request has already been answered, or it's gone.".into());
    };
    let from = user_by_id(db, pair.from_user).await?;
    db.query(r"UPDATE well_buddies SET status=$2 WHERE id=$1", params![pair.id, if yes { "active" } else { "declined" }]).await?;
    let fname = from.as_ref().map(name_of).unwrap_or_else(|| "them".into());
    let me = first(user);
    if yes {
        tell(
            db,
            pair.from_user,
            &format!("{} said yes. You're {} buddies now; you'll see each other's check-ins in the morning brief. Say \"end {} buddies\" any time.", me.unwrap_or_else(|| "Your friend".into()), pair.habit, pair.habit),
            TellOpts { kind: Some("well_buddy".into()), ..Default::default() },
        )
        .await?;
        return Ok(format!("You're {} buddies with {fname}. Check in as usual (\"did {}\") and you'll see each other's in the morning brief. Say \"end {} buddies\" any time.", pair.habit, pair.habit, pair.habit));
    }
    tell(db, pair.from_user, &format!("{} passed on {} buddies for now. Your own streak carries on.", me.unwrap_or_else(|| "Your friend".into()), pair.habit), TellOpts { kind: Some("well_buddy".into()), ..Default::default() }).await?;
    Ok(format!("No problem. I've let {fname} know, kindly."))
}

async fn active_pairs(db: &Db, user_id: i64) -> Result<Vec<Pair>> {
    let rows = db.query(r"SELECT * FROM well_buddies WHERE status='active' AND (from_user=$1 OR to_user=$1) ORDER BY id", params![user_id]).await?;
    Ok(rows
        .iter()
        .map(|r| {
            let mut p = Pair::from_row(r);
            p.other = if p.from_user == user_id { p.to_user } else { p.from_user };
            p
        })
        .collect())
}

/// Did this person check in on a habit like this on a day?
async fn checked_in(db: &Db, user_id: i64, habit: &str, day: &str) -> Result<bool> {
    Ok(db
        .one(r"SELECT 1 FROM habit_checkins c JOIN habits h ON h.id=c.habit_id WHERE h.user_id=$1 AND (lower(h.name) LIKE $2 OR $3 LIKE '%' || lower(h.name) || '%') AND c.day=$4::date", params![user_id, format!("%{habit}%"), habit, day])
        .await?
        .is_some())
}

/// The first word of a name (`a.name?.split(" ")[0]`).
fn first_word(name: Option<String>) -> Option<String> {
    name.map(|n| n.split(' ').next().unwrap_or("").to_string())
}

/* ---------------- words ---------------- */

const PING: &str = r"(?:[,\s]+(?:and\s+)?(ping me|send me a ping|ping me about it))?";
const VERBS: &str = r"(?:keep in touch with|stay in touch with|call|ring|phone|visit|see|text|message|check in (?:with|on)|catch up with|reach out to)";
/// A person's name, not "it", "the doctor" or "back".
const WHO: &str = r"(?!(?:it|that|this|them|him|her|you|me|us|back|home|work|someone|anyone|everyone|nobody|no one|up|out|over|the|a|an|my (?:bank|landlord|boss|doctor|dentist))\b)";
/// One to three words of a name ("Mum", "my sister", "Uncle Femi"), never a phrase like "Tolu at the market".
const NAME: &str = r"((?:my\s+)?[A-Za-zÀ-ÿ][A-Za-zÀ-ÿ'.-]*(?:\s+(?!(?:at|in|on|for|about|with|and|to|from|today|yesterday|tonight|last|this|every|once|each|if|weekly|monthly|daily)\b)[A-Za-zÀ-ÿ][A-Za-zÀ-ÿ'.-]*){0,2})";
fn every(name: &str, cadence: &str, ping: Option<&str>) -> Intent {
    let e = read_every(cadence).or_else(|| {
        if js_re!(r"\b(?:morning|evening|night|day|afternoon)\b", "i").test(cadence) {
            Some((1, None))
        } else if js_re!(r"\b(?:weekend|saturday|sunday|monday|tuesday|wednesday|thursday|friday)s?\b", "i").test(cadence) {
            Some((7, None))
        } else {
            None
        }
    });
    let (days, weekday) = e.unwrap_or((14, None));
    let ping = ping.is_some_and(|p| !p.is_empty());
    Intent::new("touch.add", obj! { "name" => js_trim(name), "every_days" => days, "weekday" => weekday, "ping" => if ping { Some(true) } else { None } })
}

/// Top-level side effects of the TypeScript module, in source order.
pub fn register() {
    add_schema(r"CREATE TABLE IF NOT EXISTS well_people (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), name TEXT NOT NULL, every_days INT NOT NULL DEFAULT 14, weekday INT, ping BOOLEAN NOT NULL DEFAULT false, last_contact DATE, nudged_on DATE, active BOOLEAN NOT NULL DEFAULT true, created_at TIMESTAMPTZ DEFAULT now())");
    add_schema(r"CREATE INDEX IF NOT EXISTS well_people_user ON well_people(user_id, active)");
    add_schema(r"CREATE TABLE IF NOT EXISTS well_care (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), who TEXT NOT NULL, phone TEXT NOT NULL, task TEXT NOT NULL, at_time TEXT NOT NULL, tz TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'draft', job_id INT, created_at TIMESTAMPTZ DEFAULT now())");
    add_schema(r"CREATE INDEX IF NOT EXISTS well_care_phone ON well_care(phone, status)");
    add_schema(r"CREATE TABLE IF NOT EXISTS well_care_logs (id SERIAL PRIMARY KEY, care_id INT NOT NULL REFERENCES well_care(id), sent_at TIMESTAMPTZ NOT NULL, taken_at TIMESTAMPTZ, alerted BOOLEAN NOT NULL DEFAULT false)");
    add_schema(r"CREATE TABLE IF NOT EXISTS well_buddies (id SERIAL PRIMARY KEY, from_user INT NOT NULL REFERENCES users(id), to_user INT NOT NULL REFERENCES users(id), habit TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'asked', created_at TIMESTAMPTZ DEFAULT now(), ended_at TIMESTAMPTZ)");

    /* ---------------- keep in touch ---------------- */

    let touch_add = Action::new("touch.add", 1, r#"Keep in touch with someone: a gentle nudge when it's time to call, text or see them. `every_days` is how often (7 weekly, 14, 30 monthly), `weekday` 0=Sunday..6 for a fixed day like 'every Sunday'. `ping` true only if they asked to be pinged; otherwise the nudge is one line in the morning brief."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"name":{"type":"string","minLength":1,"maxLength":40},"every_days":{"type":"integer","minimum":1,"maximum":365},"weekday":{"type":"integer","minimum":0,"maximum":6},"ping":{"type":"boolean"}},"required":["name"]}"#)
        .run(|args, ctx| async move {
            let name = person_name(args["name"].as_str().unwrap_or(""));
            let weekday = args["weekday"].as_i64();
            let every = if weekday.is_some() { 7 } else { args["every_days"].as_i64().unwrap_or(14) };
            let old = find_person(&ctx.db, &ctx.user, &name).await?;
            if let Some(o) = &old {
                ctx.db.query(r"UPDATE well_people SET active=false WHERE id=$1", params![o.id]).await?;
            }
            let ping = args["ping"] == Value::Bool(true);
            let r = ctx.db.one(r"INSERT INTO well_people (user_id, name, every_days, weekday, ping) VALUES ($1,$2,$3,$4,$5) RETURNING id", params![ctx.user.id, name.clone(), every, weekday, ping]).await?;
            let id = r.map(|r| r.int("id")).ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'id')"))?;
            if ping {
                keep_daily(&ctx.db, &ctx.user, "well_touch", "13 17 * * *").await?;
            }
            let how = if ping { "I'll ping you when it's time" } else { "I'll mention it in your morning brief when it's time" };
            Ok(ActionResult::reply(format!("{name}, {}. {how}. Say \"talked to {name}\" after you catch up and the clock starts again, or \"stop keeping in touch with {name}\" to stop.", say_every(every, weekday)))
                .with_undo(json!({ "id": id, "old": old.map(|o| o.id) })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query(r"UPDATE well_people SET active=false WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            if truthy(&p["old"]) {
                ctx.db.query(r"UPDATE well_people SET active=true WHERE id=$1 AND user_id=$2", params![&p["old"], ctx.user.id]).await?;
            }
            Ok("Taken back.".into())
        });

    let touch_log = Action::new("touch.log", 1, r#"Record that the person called, texted, saw or talked to someone they keep in touch with, which resets that person's nudge. `when` is 'today' (default) or 'yesterday'."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"name":{"type":"string","minLength":1,"maxLength":40},"when":{"type":"string","enum":["today","yesterday"]}},"required":["name"]}"#)
        .run(|args, ctx| async move {
            let arg_name = args["name"].as_str().unwrap_or("");
            let p = find_person(&ctx.db, &ctx.user, arg_name).await?;
            let name = person_name(arg_name);
            let Some(p) = p else {
                return Ok(ActionResult::reply(format!("Lovely. I'm not keeping track of {name} for you; say \"keep in touch with {name} every 2 weeks\" if you'd like a nudge.")));
            };
            let t0 = today(&ctx.user, ctx.now);
            let day = iso_day(if args["when"].as_str() == Some("yesterday") { plus_days(t0, -1) } else { t0 });
            ctx.db.query(r"UPDATE well_people SET last_contact=$2, nudged_on=NULL WHERE id=$1", params![p.id, day.clone()]).await?;
            let next = due_of(&Person { last_contact: Some(day), ..p.clone() }, t0).1;
            Ok(ActionResult::reply(format!("Nice. I've started {}'s clock again; next nudge around {}.", p.name, fmt_next(next))).with_undo(json!({ "id": p.id, "prev": p.last_contact, "nudged": p.nudged_on })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query(r"UPDATE well_people SET last_contact=$2, nudged_on=$3 WHERE id=$1 AND user_id=$4", params![&p["id"], &p["prev"], &p["nudged"], ctx.user.id]).await?;
            Ok("Taken back.".into())
        });

    let touch_due = Action::new("touch.due", 1, r#"Who the person should catch up with: everyone they keep in touch with, who's due now first, with a conversation starter from their own notes."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#).run(|_a, ctx| async move {
        let all = people(&ctx.db, &ctx.user).await?;
        if all.is_empty() {
            return Ok(ActionResult::reply(r#"Nobody on your list yet. Say "call Mum every Sunday" or "check in with Ese if we haven't talked in 3 weeks" and I'll nudge you gently."#));
        }
        let t0 = today(&ctx.user, ctx.now);
        let mut rows: Vec<(Person, bool, NaiveDate)> = all.into_iter().map(|p| { let (d, n) = due_of(&p, t0); (p, d, n) }).collect();
        rows.sort_by(|a, b| b.1.cmp(&a.1).then(a.2.cmp(&b.2)));
        let due: Vec<&(Person, bool, NaiveDate)> = rows.iter().filter(|r| r.1).collect();
        let t0s = iso_day(t0);
        let lines: Vec<String> = rows
            .iter()
            .take(8)
            .map(|(p, d, next)| {
                let when = if *d { "due now".to_string() } else { format!("around {}", fmt_next(*next)) };
                let last = match p.last_contact.as_deref() {
                    Some(l) if !l.is_empty() => {
                        let n = days_between(l, &t0s);
                        format!(", last time {}", if n == 0 { "today".to_string() } else { format!("{n} days ago") })
                    }
                    _ => String::new(),
                };
                format!("- {}: {when}{last}", p.name)
            })
            .collect();
        let head = if due.is_empty() {
            "Nobody's due just now.".to_string()
        } else if due.len() == 1 {
            format!("{} is due a catch-up.", due[0].0.name)
        } else {
            format!("{} are due a catch-up.", due.iter().map(|r| r.0.name.clone()).take(3).collect::<Vec<_>>().join(" and "))
        };
        let s = if due.is_empty() { None } else { starter(&ctx.db, ctx.user.id, &due[0].0.name).await? };
        let mut all_lines = vec![head, s.map(|s| format!("Something to ask {} about: \"{s}\"", due[0].0.name)).unwrap_or_default(), String::new()];
        all_lines.extend(lines);
        let kept: Vec<String> = all_lines.into_iter().enumerate().filter(|(i, l)| !l.is_empty() || *i == 2).map(|(_, l)| l).collect();
        Ok(ActionResult::reply(js_trim(&kept.join("\n")).to_string()))
    });

    let touch_remove = Action::new("touch.remove", 1, r#"Stop the keep-in-touch nudges for one person."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"name":{"type":"string","minLength":1}},"required":["name"]}"#)
        .run(|args, ctx| async move {
            let arg_name = args["name"].as_str().unwrap_or("");
            let Some(p) = find_person(&ctx.db, &ctx.user, arg_name).await? else {
                return Ok(ActionResult::reply(format!("I wasn't nudging you about {}.", person_name(arg_name))));
            };
            ctx.db.query(r"UPDATE well_people SET active=false WHERE id=$1", params![p.id]).await?;
            Ok(ActionResult::reply(format!("No more nudges about {}.", p.name)).with_undo(json!({ "id": p.id })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query(r"UPDATE well_people SET active=true WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Back on the list.".into())
        });

    // Those who asked for a ping get one, at most once a day, through push().
    on_job("well_touch", |job, deps| async move {
        let Some(mut user) = job_user(&job, &deps).await else { return Ok(()) };
        let t0 = today(&user, Utc::now());
        let t0s = iso_day(t0);
        let due: Vec<Person> = people(&deps.db, &user).await?.into_iter().filter(|p| p.ping && p.nudged_on.as_deref() != Some(t0s.as_str()) && due_of(p, t0).0).collect();
        if due.is_empty() {
            return Ok(());
        }
        let p = due[0].clone();
        let s = starter(&deps.db, user.id, &p.name).await?;
        let more = if due.len() > 1 { format!(" {} too.", due.iter().skip(1).take(2).map(|x| x.name.clone()).collect::<Vec<_>>().join(" and ")) } else { String::new() };
        let hint = stop_hint(&deps.db, &mut user, "touch", &format!("stop keeping in touch with {}", p.name)).await?;
        let text = format!("{} is due a catch-up.{more}{}{hint}", p.name, s.map(|s| format!(" Something to ask about: \"{s}\"")).unwrap_or_default());
        let ok = push(&deps, &user, "well_touch", &text, PushOpts { buttons: Some(vec![Button::new(js_slice(&format!("Talked to {}", p.name), 0, Some(40)), format!("wb:p:{}", p.id))]), ..Default::default() }).await?;
        if ok {
            let ids: Vec<i64> = due.iter().map(|x| x.id).collect();
            deps.db.query(r"UPDATE well_people SET nudged_on=$2 WHERE id = ANY($1::int[])", params![ids, t0s]).await?;
        }
        Ok(())
    });
    on_button("p", |db, user, parts, _now| async move {
        let p = db.one(r"SELECT id, name FROM well_people WHERE id=$1 AND user_id=$2 AND active", params![part_num(&parts, 0), user.id]).await?;
        let Some(p) = p else { return Ok(ButtonReply::text("I'm not nudging you about them any more.")) };
        db.query(r"UPDATE well_people SET last_contact=$2, nudged_on=NULL WHERE id=$1", params![p.int("id"), iso_day(today(&user, Utc::now()))]).await?;
        Ok(ButtonReply::text(format!("Nice. {}'s clock starts again.", p.string("name"))))
    });

    // The brief: who's due, once, with something to talk about. Mentioned again a week later at most.
    add_brief_section("well_touch", 40.0, |db, user, now, opts| async move {
        let t0 = today(&user, now);
        let t0s = iso_day(t0);
        let due: Vec<Person> = people(&db, &user)
            .await?
            .into_iter()
            .filter(|p| {
                !p.ping
                    && due_of(p, t0).0
                    && match p.nudged_on.as_deref() {
                        None | Some("") => true,
                        Some(n) => n == t0s || days_between(n, &t0s) >= 7,
                    }
            })
            .collect();
        if due.is_empty() {
            return Ok(vec![]);
        }
        if !opts.peek {
            let ids: Vec<i64> = due.iter().map(|p| p.id).collect();
            db.query(r"UPDATE well_people SET nudged_on=$2 WHERE id = ANY($1::int[]) AND (nudged_on IS NULL OR nudged_on <> $2)", params![ids, t0s.clone()]).await?;
        }
        let names: Vec<String> = due.iter().take(3).map(|p| p.name.clone()).collect();
        let s = starter(&db, user.id, &due[0].name).await?;
        let lead = if names.len() == 1 { format!("{} is", names[0]) } else { format!("{} are", names.join(" and ")) };
        Ok(vec![format!("{lead} due a catch-up.{}", s.map(|s| format!(" Something to ask {} about: \"{s}\"", due[0].name)).unwrap_or_default())])
    });

    /* ---------------- caregiver mode ---------------- */

    let care_add = Action::new("care.add", 1, r#"Set up a daily text-message reminder for someone else (a parent, a partner) who isn't on lifeline: 'remind Mum to take her blood pressure pill at 8am by text'. `phone` is their mobile with the country code. Nothing is sent until they agree: this proposes a one-time consent text for the person to confirm."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"who":{"type":"string","minLength":1,"maxLength":40},"task":{"type":"string","minLength":2,"maxLength":120},"time":{"type":"string","minLength":1,"maxLength":20},"phone":{"type":"string","maxLength":30},"city":{"type":"string","minLength":2,"maxLength":60}},"required":["who","task","time"]}"#)
        .needs(|args, ctx| async move {
            let who = person_name(args["who"].as_str().unwrap_or(""));
            let phone = args["phone"].as_str().unwrap_or("");
            if !(!phone.is_empty() && phone_re().test(phone) && digit_count(phone) >= 7) {
                return Ok(Some(Ask::new("phone", format!("What's {who}'s mobile number? Include the country code, like +44 7700 900123."))));
            }
            // Their 8am, not yours: a number from a country with several clocks, other than your own, needs the city.
            let z = crate::base::phonezone::zone_for_phone(phone);
            let no_city = args["city"].as_str().is_none_or(str::is_empty);
            if z.is_some_and(|z| no_city && z.tz.as_deref().is_none_or(str::is_empty) && Some(z.country) != crate::base::money::country_of(&ctx.user)) {
                return Ok(Some(Ask::new("city", format!("Which city is {who} in? Their country has more than one time zone, and I want the text to arrive at {} their time.", js_string(&args["time"])))));
            }
            Ok(None)
        })
        .fill(|need, answer, _args, _ctx| {
            let a = js_trim(answer);
            if need == "city" {
                return if js_len(a) >= 2 && js_len(a) <= 60 && !js_re!(r"\?$").test(a) { Some(obj! { "city" => js_re!(r"^(?:she'?s|he'?s|they'?re|in)\s+(?:in\s+)?", "i").replace(a, "") }) } else { None };
            }
            if need != "phone" {
                return None;
            }
            if phone_re().test(a) && digit_count(a) >= 7 { Some(obj! { "phone" => a }) } else { None }
        })
        .run(|args, ctx| async move {
            let who = person_name(args["who"].as_str().unwrap_or(""));
            if sms_provider().is_none() {
                return Ok(ActionResult::reply(format!("Reminders for {who} would go by text message, and text messages aren't switched on here yet. Whoever runs lifeline can turn them on (docs/SMS.md); ask me again once they have.")));
            }
            let time = args["time"].as_str().unwrap_or("");
            let Some(clock) = read_clock(Some(time)) else {
                bail!("I couldn't read a time in \"{time}\". What time each day, like 8am or 20:00?");
            };
            let phone = normalise_phone(args["phone"].as_str().unwrap_or(""), None);
            let at = clock_of(clock.0, clock.1);
            let city = args["city"].as_str();
            let Some(tz) = their_zone(&ctx.user, &phone, city).await else {
                bail!("I couldn't find {}. Which city is {who} in? Try it with the country, like \"Porto, Portugal\".", city.unwrap_or("undefined"));
            };
            let task = care_text(args["task"].as_str().unwrap_or(""));
            ctx.db.query(r"UPDATE well_care SET status='replaced' WHERE user_id=$1 AND lower(who)=lower($2) AND status IN ('draft','asked')", params![ctx.user.id, who.clone()]).await?;
            ctx.db.query(r"INSERT INTO well_care (user_id, who, phone, task, at_time, tz) VALUES ($1,$2,$3,$4,$5,$6)", params![ctx.user.id, who.clone(), phone.clone(), task.clone(), at.clone(), tz.clone()]).await?;
            let zone = if tz != ctx.user.tz { Some(place_of(&tz)) } else { None };
            let d = propose(&ctx, "care.consent", Value::Object(obj! { "who" => who, "phone" => phone, "task" => task, "time" => at, "zone" => zone })).await?;
            Ok(match d {
                Decision::Pending { pending_id, echo } => ActionResult::reply(format!("{echo}\n\nGo ahead? This waits ten minutes for a yes.")).with_buttons(vec![Button::new("Yes, send it", format!("confirm:{pending_id}")), Button::new("No", format!("cancel:{pending_id}"))]),
                Decision::Ran { reply, .. } | Decision::Ask { reply, .. } | Decision::Refused { reply } | Decision::Error { reply } => ActionResult::reply(reply),
            })
        });

    let care_consent = Action::new("care.consent", 2, r#"Send (or send again) the one-time consent text to someone set up for caregiver reminders. Only after they reply YES do the daily texts start."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"who":{"type":"string","minLength":1},"phone":{"type":"string"},"task":{"type":"string"},"time":{"type":"string"},"zone":{"type":"string"}},"required":["who"]}"#)
        .echo(|a, ctx| {
            let who = person_name(a["who"].as_str().unwrap_or(""));
            if truthy(&a["phone"]) && truthy(&a["task"]) {
                let (phone, task) = (a["phone"].as_str().unwrap_or(""), a["task"].as_str().unwrap_or(""));
                let time = a["time"].as_str();
                let zone = a["zone"].as_str().filter(|z| !z.is_empty()).map(|z| format!(" their time ({z})")).unwrap_or_default();
                format!(
                    "This texts {who} at {phone} once, to ask if they're happy to get a daily text at {}{zone}: \"Time to {task}. Reply TAKEN when you have.\" Nothing else is sent unless they reply YES.\n\nThe message:\n```\n{}\n```",
                    time.unwrap_or("undefined"),
                    consent_body(first(&ctx.user), &who, task, time.unwrap_or(""))
                )
            } else {
                format!("This texts {who} the consent message again, at the number you gave. Nothing else is sent unless they reply YES.")
            }
        })
        .run(|args, ctx| async move {
            if sms_provider().is_none() {
                bail!("Text messages aren't switched on here, so nothing was sent. Whoever runs lifeline can turn them on (docs/SMS.md).");
            }
            let who = person_name(args["who"].as_str().unwrap_or(""));
            let c = ctx.db.one(r"SELECT * FROM well_care WHERE user_id=$1 AND lower(who)=lower($2) AND status IN ('draft','asked','declined') ORDER BY id DESC LIMIT 1", params![ctx.user.id, who.clone()]).await?;
            let Some(c) = c.map(|r| Care::from_row(&r)) else {
                bail!("I don't have a reminder set up for {who}. Say something like \"remind {who} to take her pill at 8am by text\".");
            };
            if send_sms(&c.phone, &consent_body(first(&ctx.user), &c.who, &c.task, &c.at_time), None).await.is_err() {
                bail!("The text to {} didn't go through. Check the number and try again?", c.who);
            }
            ctx.db.query(r"UPDATE well_care SET status='asked' WHERE id=$1", params![c.id]).await?;
            Ok(ActionResult::reply(format!("Sent. Nothing starts until {} replies YES, and I'll tell you either way.", c.who)))
        });

    let care_stop = Action::new("care.stop", 1, r#"Stop caregiver text reminders for someone."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"who":{"type":"string","minLength":1}},"required":["who"]}"#).run(|args, ctx| async move {
        let who = person_name(args["who"].as_str().unwrap_or(""));
        let rows: Vec<Care> = ctx
            .db
            .query(r"UPDATE well_care SET status='stopped' WHERE user_id=$1 AND lower(who)=lower($2) AND status IN ('draft','asked','active') RETURNING *", params![ctx.user.id, who.clone()])
            .await?
            .iter()
            .map(Care::from_row)
            .collect();
        for r in &rows {
            if let Some(j) = r.job_id.filter(|j| *j != 0) {
                cancel_job(&ctx.db, j).await?;
            }
        }
        Ok(ActionResult::reply(if rows.is_empty() { format!("I wasn't texting {who}.") } else { format!("Stopped. I won't text {} any more.", rows[0].who) }))
    });

    let care_list = Action::new("care.list", 1, r#"Show caregiver text reminders: who, what, when, and whether they've agreed."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#).run(|_a, ctx| async move {
        let rows: Vec<Care> = ctx.db.query(r"SELECT * FROM well_care WHERE user_id=$1 AND status IN ('asked','active','declined') ORDER BY id", params![ctx.user.id]).await?.iter().map(Care::from_row).collect();
        if rows.is_empty() {
            return Ok(ActionResult::reply(r#"No reminders for anyone else yet. Say "remind Mum to take her blood pressure pill at 8am by text" to set one up; they agree first."#));
        }
        let word = |s: &str| match s {
            "asked" => "waiting for their YES",
            "active" => "on",
            "declined" => "they said no thanks",
            _ => "undefined",
        };
        Ok(ActionResult::reply(rows.iter().map(|r| format!("- {}: {}, {} daily, {}", r.who, r.task, r.at_time, word(&r.status))).collect::<Vec<_>>().join("\n")))
    });

    on_job("well_care_dose", |job, deps| async move {
        let c = deps.db.one(r"SELECT * FROM well_care WHERE id=$1", params![&job.payload["careId"]]).await?.map(|r| Care::from_row(&r));
        let Some(c) = c.filter(|c| c.status == "active") else { return Ok(()) };
        let Some(owner) = deps.get_user(c.user_id).await else { return Ok(()) };
        if send_sms(&c.phone, &format!("Hi {}, time to {}. Reply TAKEN when you have.", c.who, c.task), None).await.is_err() {
            push(&deps, &owner, "well_care", &format!("I couldn't text {} the {} reminder. The number or the text service may need a look.", c.who, c.at_time), PushOpts { exempt: true, ..Default::default() }).await?;
            return Ok(());
        }
        let l = deps.db.one(r"INSERT INTO well_care_logs (care_id, sent_at) VALUES ($1, now()) RETURNING id", params![c.id]).await?;
        let log_id = l.map(|l| l.int("id")).ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'id')"))?;
        schedule(&deps.db, NewJob { user_id: Some(c.user_id), kind: "well_care_check".into(), payload: Some(json!({ "logId": log_id })), run_at: Some(Utc::now() + Duration::milliseconds(2 * 3_600_000)), cron: None, tz: None }).await?;
        Ok(())
    });

    on_job("well_care_check", |job, deps| async move {
        let l = deps
            .db
            .one(r"SELECT l.id, l.taken_at, l.alerted, c.who, c.task, c.at_time, c.user_id, c.status FROM well_care_logs l JOIN well_care c ON c.id=l.care_id WHERE l.id=$1", params![&job.payload["logId"]])
            .await?;
        let Some(l) = l else { return Ok(()) };
        if !l.is_null("taken_at") || l.flag("alerted") || l.string("status") != "active" {
            return Ok(());
        }
        let Some(owner) = deps.get_user(l.int("user_id")).await else { return Ok(()) };
        // Something the person set up themselves and that can't wait: it comes even on a quiet day.
        let task = js_re!(r"\byour\b", "g").replace(&l.string("task"), "their");
        push(&deps, &owner, "well_care", &format!("No reply from {} yet about the {} reminder ({task}). You might want to check in.", l.string("who"), l.string("at_time")), PushOpts { exempt: true, ..Default::default() }).await?;
        deps.db.query(r"UPDATE well_care_logs SET alerted=true WHERE id=$1", params![l.int("id")]).await?;
        Ok(())
    });

    /* ---------------- buddies ---------------- */

    let buddy_handle = Action::new("buddy.handle", 1, r#"Set the name friends use to find this person for accountability buddies ('my buddy name is tolu')."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"handle":{"type":"string","pattern":"^@?[A-Za-z0-9_.-]{2,30}$"}},"required":["handle"]}"#).run(|args, ctx| async move {
        let mut ctx = ctx;
        let h = js_re!(r"^@").replace(args["handle"].as_str().unwrap_or(""), "").to_lowercase();
        let taken = ctx.db.one(r"SELECT 1 FROM users WHERE id<>$1 AND lower(coalesce(prefs->'wb'->>'handle',''))=$2", params![ctx.user.id, h.clone()]).await?;
        if taken.is_some() {
            bail!("Someone here already uses @{h}. Try another?");
        }
        set_wb(&ctx.db, &mut ctx.user, obj! { "handle" => h.clone() }).await?;
        Ok(ActionResult::reply(format!("You're @{h} here. A friend can say \"buddy up on running with @{h}\", and you'll get to say yes or no.")))
    });

    let buddy_request = Action::new("buddy.request", 2, r#"Ask another lifeline user to be accountability buddies on one habit ('buddy up on running with @tolu'). They get Yes and No; once paired, each sees the other's check-ins for that habit in the brief, nothing else."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"habit":{"type":"string","minLength":2,"maxLength":40},"who":{"type":"string","minLength":2,"maxLength":40}},"required":["habit","who"]}"#)
        .needs(|args, ctx| async move {
            let who = args["who"].as_str().unwrap_or("");
            if find_member(&ctx.db, who, ctx.user.id).await?.is_some() {
                return Ok(None);
            }
            let w = js_re!(r"^@").replace(who, "");
            Ok(Some(Ask::new("who", format!("I can't find @{w} here. Ask them to tell me \"my buddy name is {}\", then try again, or tell me the name they use with me.", w.to_lowercase()))))
        })
        .fill(|need, answer, _args, _ctx| if need == "who" && js_re!(r"^@?[A-Za-z0-9_.-]{2,30}$").test(js_trim(answer)) { Some(obj! { "who" => js_trim(answer) }) } else { None })
        .echo(|a, _ctx| {
            let hw = habit_word(a["habit"].as_str().unwrap_or(""));
            format!(
                "This sends @{} a request to be {hw} buddies. If they say yes, you'll each see the other's {hw} check-ins in your morning brief, and nothing else. Either of you can end it any time.",
                js_re!(r"^@").replace(a["who"].as_str().unwrap_or(""), "")
            )
        })
        .run(|args, ctx| async move {
            let who = args["who"].as_str().unwrap_or("");
            let Some(other) = find_member(&ctx.db, who, ctx.user.id).await? else {
                bail!("I can't find @{} here any more. Check the name and try again?", js_re!(r"^@").replace(who, ""));
            };
            let habit = habit_word(args["habit"].as_str().unwrap_or(""));
            let dup = ctx.db.one(r"SELECT 1 FROM well_buddies WHERE status IN ('asked','active') AND lower(habit)=$3 AND ((from_user=$1 AND to_user=$2) OR (from_user=$2 AND to_user=$1))", params![ctx.user.id, other.id, habit.clone()]).await?;
            if dup.is_some() {
                return Ok(ActionResult::reply(format!("You and {} already have a {habit} pairing, or a request waiting.", name_of(&other))));
            }
            let r = ctx.db.one(r"INSERT INTO well_buddies (from_user, to_user, habit) VALUES ($1,$2,$3) RETURNING id", params![ctx.user.id, other.id, habit.clone()]).await?;
            let id = r.map(|r| r.int("id")).ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'id')"))?;
            tell(
                &ctx.db,
                other.id,
                &format!("{} would like to be {habit} buddies with you. You'd each see the other's {habit} check-ins in your morning brief, nothing else, and either of you can end it any time.", first(&ctx.user).unwrap_or_else(|| "Someone in the circle".into())),
                TellOpts { buttons: Some(vec![Button::new("Yes", format!("wb:b:y:{id}")), Button::new("No thanks", format!("wb:b:n:{id}"))]), kind: Some("well_buddy".into()), ..Default::default() },
            )
            .await?;
            Ok(ActionResult::reply(format!("Sent. I'll tell you when {} answers.", name_of(&other))))
        });

    let buddy_answer = Action::new("buddy.answer", 1, r#"Say yes or no to a buddy request someone sent. `who` is the person who asked (optional if there's only one)."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"yes":{"type":"boolean"},"who":{"type":"string"}},"required":["yes"]}"#).run(|args, ctx| async move {
        let rows = ctx.db.query(r"SELECT b.*, u.name, u.prefs FROM well_buddies b JOIN users u ON u.id=b.from_user WHERE b.to_user=$1 AND b.status='asked' ORDER BY b.id DESC", params![ctx.user.id]).await?;
        let w = args["who"].as_str().map(|w| js_re!(r"'s$", "i").replace(&js_re!(r"^@").replace(w, ""), "").to_lowercase());
        let pair = match w.as_deref().filter(|w| !w.is_empty()) {
            Some(w) => rows.iter().find(|r| {
                let name = r.string("name").to_lowercase();
                let prefs = match r.json("prefs") {
                    Value::Object(m) => m,
                    _ => Map::new(),
                };
                name.split(' ').next().unwrap_or("") == w || name == w || handle_eq(&prefs, w)
            }),
            None => rows.first(),
        };
        let Some(pair) = pair.map(Pair::from_row) else {
            return Ok(ActionResult::reply(if rows.is_empty() { "There's no buddy request waiting for you.".to_string() } else { format!("I can't find a request from {}.", js_string(&args["who"])) }));
        };
        Ok(ActionResult::reply(answer_pair(&ctx.db, &ctx.user, Some(&pair), args["yes"] == Value::Bool(true)).await?))
    });

    let buddy_end = Action::new("buddy.end", 1, r#"End an accountability buddy pairing, by habit or by the buddy's name. The other person is told kindly."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"habit":{"type":"string"},"who":{"type":"string"}}}"#).run(|args, ctx| async move {
        let pairs = active_pairs(&ctx.db, ctx.user.id).await?;
        let mut pick = pairs;
        if let Some(h) = args["habit"].as_str().filter(|h| !h.is_empty()) {
            let hw = habit_word(h);
            pick.retain(|p| p.habit == hw);
        }
        if let Some(who) = args["who"].as_str().filter(|w| !w.is_empty()) {
            match find_member(&ctx.db, who, ctx.user.id).await? {
                Some(o) => pick.retain(|p| p.other == o.id),
                None => pick.clear(),
            }
        }
        if pick.is_empty() {
            return Ok(ActionResult::reply("You don't have a buddy pairing like that."));
        }
        for p in &pick {
            ctx.db.query(r"UPDATE well_buddies SET status='ended', ended_at=now() WHERE id=$1", params![p.id]).await?;
            tell(&ctx.db, p.other, &format!("Your {} buddy pairing with {} has ended. Your own streak carries on, and I'm still counting.", p.habit, first(&ctx.user).unwrap_or_else(|| "your friend".into())), TellOpts { kind: Some("well_buddy".into()), ..Default::default() }).await?;
        }
        Ok(ActionResult::reply(format!("Ended. {}", if pick.len() == 1 { "I've let them know, kindly." } else { "I've let them each know, kindly." })))
    });

    let buddy_cheer = Action::new("buddy.cheer", 1, r#"Send a buddy a short cheer for the habit you share. Only works with someone who agreed to be your buddy."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"who":{"type":"string","minLength":1}},"required":["who"]}"#).run(|args, ctx| async move {
        let who = args["who"].as_str().unwrap_or("");
        let o = find_member(&ctx.db, who, ctx.user.id).await?;
        let p = match &o {
            Some(o) => active_pairs(&ctx.db, ctx.user.id).await?.into_iter().find(|x| x.other == o.id),
            None => None,
        };
        let (Some(o), Some(p)) = (o, p) else {
            return Ok(ActionResult::reply(format!("You can cheer a buddy once you've paired up. Say \"buddy up on running with @{}\".", js_re!(r"^@").replace(who, ""))));
        };
        tell(&ctx.db, o.id, &format!("{} is cheering you on with {}. Rest days count too.", first(&ctx.user).unwrap_or_else(|| "Your buddy".into()), p.habit), TellOpts { kind: Some("well_buddy".into()), ..Default::default() }).await?;
        Ok(ActionResult::reply(format!("Sent your cheer to {}.", name_of(&o))))
    });

    let buddy_list = Action::new("buddy.list", 1, r#"Show accountability buddies and any requests waiting."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#).run(|_a, ctx| async move {
        let pairs = active_pairs(&ctx.db, ctx.user.id).await?;
        let asks = ctx.db.query(r"SELECT b.habit, u.name FROM well_buddies b JOIN users u ON u.id=b.from_user WHERE b.to_user=$1 AND b.status='asked'", params![ctx.user.id]).await?;
        if pairs.is_empty() && asks.is_empty() {
            let own = match wb(&ctx.user).get("handle") {
                Some(h) if truthy(h) => format!("@{}", js_string(h)),
                _ => r#"not set, say "my buddy name is ...""#.to_string(),
            };
            return Ok(ActionResult::reply(format!("No buddies yet. Say \"buddy up on running with @tolu\" to ask someone; they say yes first. Your own buddy name: {own}.")));
        }
        let mut lines: Vec<String> = Vec::new();
        for p in &pairs {
            let o = user_by_id(&ctx.db, p.other).await?;
            lines.push(format!("- {} with {}", cap_first(&p.habit), o.as_ref().map(name_of).unwrap_or_else(|| "a friend".into())));
        }
        for a in &asks {
            let n = first_word(a.str("name"));
            lines.push(format!(
                "- {} asked to be {} buddies. Say \"yes to {} buddy request\" or \"no to {} buddy request\".",
                n.clone().unwrap_or_else(|| "Someone".into()),
                a.string("habit"),
                n.clone().unwrap_or_else(|| "their".into()),
                n.unwrap_or_else(|| "their".into())
            ));
        }
        Ok(ActionResult::reply(lines.join("\n")))
    });

    on_button("b", |db, user, parts, _now| async move {
        let yn = parts.first().cloned();
        let pair = db.one(r"SELECT * FROM well_buddies WHERE id=$1", params![part_num(&parts, 1)]).await?.map(|r| Pair::from_row(&r));
        Ok(ButtonReply::text(answer_pair(&db, &user, pair.as_ref(), yn.as_deref() == Some("y")).await?))
    });

    // The brief: what your buddy did yesterday. A skipped day gets a cheer, never a count of misses.
    add_brief_section("well_buddies", 50.0, |db, user, now, _opts| async move {
        let mut out: Vec<String> = Vec::new();
        let y = iso_day(plus_days(today(&user, now), -1));
        for p in active_pairs(&db, user.id).await?.into_iter().take(2) {
            let Some(o) = user_by_id(&db, p.other).await? else { continue };
            let them = checked_in(&db, o.id, &p.habit, &y).await?;
            let me = checked_in(&db, user.id, &p.habit, &y).await?;
            let n = name_of(&o);
            let h = cap_first(&p.habit);
            out.push(if them && me {
                format!("{h} with {n}: you both checked in yesterday.")
            } else if them {
                format!("{h} with {n}: {n} checked in yesterday. Rest days count too.")
            } else {
                format!("{h} with {n}: {n} took a rest day yesterday. Say \"cheer {n}\" to send a kind word.")
            });
        }
        let asks = db.query(r"SELECT b.habit, u.name FROM well_buddies b JOIN users u ON u.id=b.from_user WHERE b.to_user=$1 AND b.status='asked' ORDER BY b.id LIMIT 1", params![user.id]).await?;
        for a in &asks {
            let n = first_word(a.str("name")).unwrap_or_else(|| "Someone".into());
            out.push(format!("{n} asked to be {} buddies. Say \"yes to {n}'s buddy request\" or \"no to {n}'s buddy request\".", a.string("habit")));
        }
        out.truncate(2);
        Ok(out)
    });

    crate::policy::registry::register(vec![touch_add, touch_log, touch_due, touch_remove, care_add, care_consent, care_stop, care_list, buddy_handle, buddy_request, buddy_answer, buddy_end, buddy_cheer, buddy_list]);

    /* ---------------- words ---------------- */

    add_rules(vec![
        rule(rx(&format!(r"{VERBS}\s+{WHO}{NAME}\s+(every\s+.+?|once a (?:week|month|fortnight)|weekly|monthly|daily|each (?:week|month)){PING}")), |m| Some(every(m.str(1), m.str(2), m.get(3)))),
        rule(
            rx(&format!(r"(?:check in with|catch up with|keep in touch with|remind me about|nudge me about|call|ring|text)\s+{WHO}{NAME}\s+if (?:we|i) haven'?t (?:talked|spoken|caught up|been in touch|seen (?:each other|them|him|her))(?:\s+(?:to each other))?\s+(?:in|for)\s+(?:over\s+|more than\s+)?(.+?){PING}")),
            |m| Some(every(m.str(1), m.str(2), m.get(3))),
        ),
        rule(rx(&format!(r"(?:i\s+)?(?:just\s+)?(?:called|rang|phoned|talked to|talked with|spoke to|spoke with|caught up with|texted|messaged|facetimed|video called)\s+{WHO}{NAME}(?:\s+(today|yesterday|last night|this morning|this evening|tonight))?")), |m| {
            Some(Intent::new("touch.log", obj! { "name" => js_trim(m.str(1)), "when" => if js_re!(r"yesterday|last night", "i").test(m.str(2)) { "yesterday" } else { "today" } }))
        }),
        rule(rx(r"who should i (?:catch up with|call|check in (?:with|on)|reach out to|get in touch with|message)|who(?:'s| is) due (?:a call|a catch[- ]up)|who haven'?t i (?:talked to|spoken to|called)(?: in a while)?|(?:my )?keep in touch list"), |_| Some(Intent::bare("touch.due"))),
        rule(rx(r"(?:stop|no more) (?:keeping in touch with|reminding me (?:to call|about)|nudging me about|the nudges? (?:about|for)) (.{1,30})"), |m| Some(Intent::new("touch.remove", obj! { "name" => m.s(1) }))),
        rule(
            rx(r"remind\s+(?!me\b)(.{1,30}?)\s+to\s+(.{2,80}?)\s+(?:at|every day at|each day at|daily at)\s+(\d{1,2}(?::\d{2})?\s*(?:am|pm)?)(?:\s+(?:every day|daily|each day))?\s+(?:by|via|over|with a)\s+(?:text|sms|text message)(?:\s+(?:on|at|to)\s+(\+?[\d\s().-]{7,20}))?(?:[,;]?\s+(?:she|he|they)(?:'s| is| are|'re)\s+in\s+(.{2,40}?))?"),
            |m| {
                Some(Intent::new(
                    "care.add",
                    obj! {
                        "who" => m.s(1),
                        "task" => m.s(2),
                        "time" => m.s(3),
                        "phone" => m.get(4).filter(|s| !s.is_empty()).map(js_trim),
                        "city" => m.get(5).filter(|s| !s.is_empty()).map(js_trim),
                    },
                ))
            },
        ),
        rule(rx(r"(?:re-?send|send) (?:the )?consent (?:text|message) to (.{1,30}?)(?: again)?"), |m| Some(Intent::new("care.consent", obj! { "who" => m.s(1) }))),
        rule(rx(r"(?:stop|cancel|end) (?:the )?(?:texts|text reminders|daily texts) (?:for|to) (.{1,30})"), |m| Some(Intent::new("care.stop", obj! { "who" => m.s(1) }))),
        rule(rx(r"(?:who am i (?:reminding|texting)|(?:my )?caregiver reminders|(?:my )?reminders for (?:other people|others))"), |_| Some(Intent::bare("care.list"))),
        rule(rx(r"my buddy name is @?([A-Za-z0-9_.-]{2,30})|call me @([A-Za-z0-9_.-]{2,30}) for buddies"), |m| Some(Intent::new("buddy.handle", obj! { "handle" => m.s(1).or(m.s(2)) }))),
        rule(rx(r"(?:buddy up|be buddies|pair up|team up)\s+(?:on|for)\s+(.{2,40}?)\s+with\s+(@?[A-Za-z0-9_.-]{2,30})"), |m| Some(Intent::new("buddy.request", obj! { "habit" => m.s(1), "who" => m.s(2) }))),
        rule(rx(r"(?:buddy up|pair up|team up)\s+with\s+(@?[A-Za-z0-9_.-]{2,30})\s+(?:on|for)\s+(.{2,40}?)"), |m| Some(Intent::new("buddy.request", obj! { "habit" => m.s(2), "who" => m.s(1) }))),
        rule(rx(r"(yes|no)(?: thanks)?(?:,)? to (@?[A-Za-z0-9_.-]{2,30}?)(?:'s)? buddy request|(accept|decline) (?:the )?buddy request(?: from (@?[A-Za-z0-9_.-]{2,30}))?"), |m| {
            let who = m.s(2).or(m.s(4)).filter(|s| !s.is_empty());
            let yes = js_re!(r"^(?:yes|accept)$", "i").test(m.get(1).or(m.get(3)).unwrap_or("undefined"));
            Some(Intent::new("buddy.answer", obj! { "yes" => yes, "who" => who }))
        }),
        rule(rx(r"(?:end|stop|cancel) (?:the |my )?(.{2,30}?) buddies|(?:end|stop) (?:being )?buddies with (@?[A-Za-z0-9_.-]{2,30})"), |m| {
            Some(Intent::new("buddy.end", if m.get(1).is_some_and(|s| !s.is_empty()) { obj! { "habit" => m.s(1) } } else { obj! { "who" => m.s(2) } }))
        }),
        rule(rx(r"(?:send (?:a )?cheer to|cheer(?: on)?) (?!(?:up|me|us)\b)(@?[A-Za-z0-9_.-]{2,30})"), |m| Some(Intent::new("buddy.cheer", obj! { "who" => m.s(1) }))),
        rule(rx(r"(?:my )?(?:accountability )?buddies|buddy requests"), |_| Some(Intent::bare("buddy.list"))),
    ]);

    add_examples("touch.add", &["call Mum every Sunday", "check in with Ese if we haven't talked in 3 weeks", "keep in touch with Tolu every 2 weeks and ping me", "visit Grandpa once a month"]);
    add_examples("touch.log", &["called Mum", "talked to Ese", "I caught up with Tolu yesterday"]);
    add_examples("touch.due", &["who should I catch up with", "who haven't I talked to in a while"]);
    add_examples("touch.remove", &["stop keeping in touch with Tolu"]);
    add_examples("care.add", &["remind Mum to take her blood pressure pill at 8am by text", "remind Grandpa to take his pill at 9am by text on +1 416 555 0100, he's in Toronto", "remind Dad to check his sugar at 7pm by text on +44 7700 900123"]);
    add_examples("care.consent", &["resend the consent text to Mum"]);
    add_examples("care.stop", &["stop the texts for Mum"]);
    add_examples("care.list", &["who am I reminding"]);
    add_examples("buddy.handle", &["my buddy name is tolu"]);
    add_examples("buddy.request", &["buddy up on running with @tolu", "pair up with @ana on reading"]);
    add_examples("buddy.answer", &["yes to Ada's buddy request", "decline buddy request"]);
    add_examples("buddy.end", &["end running buddies", "stop being buddies with @tolu"]);
    add_examples("buddy.cheer", &["cheer Tolu", "send a cheer to @ana"]);
    add_examples("buddy.list", &["my buddies"]);

    add_cues("touch", &["keep in touch", "catch up", "called", "talked to", "haven't talked", "check in with", "reach out"]);
    add_cues("care", &["by text", "remind mum", "remind dad", "caregiver", "consent text", "taken"]);
    add_cues("buddy", &["buddy", "buddies", "accountability", "pair up", "cheer"]);

    add_capability(
        Card {
            key: "keep_in_touch".into(),
            name: "Keeping in touch".into(),
            cues: ["keep in touch", "catch up with", "call my mum", "haven't talked", "lose touch"].map(String::from).to_vec(),
            what: "Tell me who you want to stay close to and how often, and I'll mention it in your morning brief when it's time, with something to ask about from your own notes.".into(),
            say: ["call Mum every Sunday", "check in with Ese if we haven't talked in 3 weeks", "talked to Ese", "who should I catch up with"].map(String::from).to_vec(),
            then: "Say \"ping me\" if you'd rather a ping than a line in the brief. \"stop keeping in touch with Ese\" ends it.".into(),
            limits: None,
        },
        "People",
    );
    add_capability(
        Card {
            key: "caregiver".into(),
            name: "Reminders for someone you care for".into(),
            cues: ["caregiver", "remind my mum", "remind my dad", "by text", "elderly parent"].map(String::from).to_vec(),
            what: "I can text someone who isn't on lifeline a daily reminder, like a pill at 8am, and ask them to reply TAKEN. If they haven't within two hours, I tell you quietly.".into(),
            say: ["remind Mum to take her blood pressure pill at 8am by text", "who am I reminding", "stop the texts for Mum"].map(String::from).to_vec(),
            then: "They get one consent text first and nothing starts until they reply YES. They can reply STOP any time.".into(),
            limits: Some("Needs text messages switched on for this lifeline.".into()),
        },
        "People",
    );
    add_capability(
        Card {
            key: "buddies".into(),
            name: "Accountability buddies".into(),
            cues: ["buddy", "accountability", "pair up", "workout partner"].map(String::from).to_vec(),
            what: "Pair up with a friend on lifeline for one habit. Each morning you see whether they checked in, and a rest day gets a cheer, never a telling-off.".into(),
            say: ["buddy up on running with @tolu", "my buddy name is tolu", "cheer Tolu", "end running buddies"].map(String::from).to_vec(),
            then: "They say yes first. Either of you can end it any time, and the other is told kindly.".into(),
            limits: None,
        },
        "People",
    );

    // Caregiver replies (YES, TAKEN, STOP) arrive as texts from people who aren't lifeline users.
    add_text_reply_handler(|db, channel, from, text| async move {
        if channel != "sms" {
            return Ok(None);
        }
        // Someone who also uses lifeline by text keeps their own yes, no and stop; only TAKEN is read as a caregiver reply.
        let linked = db.one(r"SELECT 1 FROM identities WHERE channel='sms' AND external_id=$1", params![from.clone()]).await?;
        if linked.is_some() && !js_re!(r"^(?:TAKEN|TOOK IT|YES TAKEN|TAKEN IT)[.!]*$", "i").test(js_trim(&text)) {
            return Ok(None);
        }
        handle_care_sms(&db, &from, &text, None).await
    });
}
