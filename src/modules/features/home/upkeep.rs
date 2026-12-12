//! Port of `lifeline-ts/src/modules/features/home/upkeep.ts` (249 lines of TypeScript).
//!
//! Home maintenance cycles: "service the AC every 6 months", "clean the water tank every 3 months",
//! "generator service every 100 hours" (counted from the generator log), "fumigate yearly".
//! A line in the brief when one is due, one ping on the day at most, and "serviced the AC" resets it.

use super::util::{add_schemas, and_list, cap, day_diff, day_word, fmt_l, local, ping_once, plural, plus_days, plus_months, users_in, PingOpts};
use super::utilities::{gen_hours_since, past_time};
use crate::base::plugins::{self, Card};
use crate::base::scheduler;
use crate::prelude::*;

/// A row of home_jobs.
#[derive(Debug, Clone)]
pub struct Job {
    pub id: i64,
    pub user_id: i64,
    pub name: String,
    pub every_n: i64,
    pub unit: String,
    pub last_done: Option<DateTime<Utc>>,
    pub pinged_key: Option<String>,
    pub created_at: DateTime<Utc>,
}

impl Job {
    fn from_row(r: &Row) -> Job {
        Job {
            id: r.int("id"),
            user_id: r.int("user_id"),
            name: r.string("name"),
            every_n: r.int("every_n"),
            unit: r.string("unit"),
            last_done: r.time("last_done"),
            pinged_key: r.str("pinged_key"),
            created_at: r.time("created_at").unwrap_or_default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Later,
    Soon,
    Due,
}

#[derive(Debug, Clone)]
pub struct Due {
    pub job: Job,
    pub due_at: Option<DateTime<Utc>>,
    pub hours_left: Option<f64>,
    pub key: String,
    pub state: State,
}

const STOP: &[&str] = &[
    "the", "my", "a", "an", "our", "of", "to", "and", "in", "on", "out", "up", "it", "job", "every", "service", "servicing", "serviced", "clean", "cleaned", "cleaning",
    "change", "changed", "replace", "replaced", "check", "checked", "done", "fumigate", "fumigated", "fumigation", "flush", "flushed", "descale", "descaled", "wash",
    "washed", "drain", "drained", "inspect", "inspected", "test", "tested", "spray", "sprayed", "empty", "emptied", "treat", "treated", "defrost", "defrosted",
    "sweep", "swept", "oil", "oiled", "grease", "greased", "mow", "mowed", "trim", "trimmed", "home", "house",
];

fn words(s: &str) -> Vec<String> {
    let t = js_re!(r"air ?con(?:ditioner|ditioning)?|aircon", "g").replace(&s.to_lowercase(), "ac");
    let t = js_re!(r"[^a-z0-9 ]", "g").replace(&t, " ");
    js_re!(r"\s+").split(&t).into_iter().filter(|w| !w.is_empty() && !STOP.contains(&w.as_str())).collect()
}

fn stem(s: &str) -> String {
    match js_re!(r"[a-z]+", "g").match_strings(&s.to_lowercase()).first() {
        Some(w) => js_re!(r"(?:ation|ated|ing|ed|e)$").replace(w, ""),
        None => String::new(),
    }
}

fn unit_word(u: &str) -> &str {
    match u {
        "day" | "week" | "month" | "year" | "hour" => u,
        _ => "undefined",
    }
}

async fn jobs(db: &Db, user_id: i64) -> Result<Vec<Job>> {
    Ok(db
        .query("SELECT id, user_id, name, every_n, unit, last_done, pinged_key, created_at FROM home_jobs WHERE user_id=$1 AND active ORDER BY id", params![user_id])
        .await?
        .iter()
        .map(Job::from_row)
        .collect())
}

/// When a job falls due: by the calendar, or by generator hours since it was last done.
pub async fn due_of(db: &Db, job: &Job, now: DateTime<Utc>, tz: &str) -> Result<Due> {
    let base = job.last_done.unwrap_or(job.created_at);
    if job.unit == "hour" {
        let run = gen_hours_since(db, job.user_id, base, now).await?;
        let left = job.every_n as f64 - run;
        let state = if left <= 0.0 { State::Due } else if left <= job.every_n as f64 * 0.1 { State::Soon } else { State::Later };
        return Ok(Due { job: job.clone(), due_at: None, hours_left: Some(left), key: format!("h{}", base.timestamp_millis()), state });
    }
    let b = local(base, tz);
    let n = job.every_n;
    let due_local = match job.unit.as_str() {
        "day" => plus_days(&b, n),
        "week" => plus_days(&b, 7 * n),
        "month" => plus_months(&b, n),
        "year" => plus_months(&b, 12 * n),
        u => bail!("Invalid unit {u}s"),
    };
    let due_at = due_local.with_timezone(&Utc);
    let days = (due_at.timestamp_millis() - now.timestamp_millis()) as f64 / 86_400_000.0;
    let state = if days <= 0.0 { State::Due } else if days <= 3.0 { State::Soon } else { State::Later };
    Ok(Due { job: job.clone(), due_at: Some(due_at), hours_left: None, key: fmt_l(&local(due_at, tz), "%Y-%m-%d"), state })
}

fn find(list: &[Job], text: &str) -> Option<Job> {
    let want = words(text);
    let mut best: Option<(&Job, usize)> = None;
    for j in list {
        let have = words(&j.name);
        let mut s = want.iter().filter(|w| have.contains(w) || have.iter().any(|h| h.starts_with(w.as_str()) || w.starts_with(h.as_str()))).count();
        if want.is_empty() && !stem(text).is_empty() && stem(&j.name) == stem(text) {
            s = 1;
        }
        if want.is_empty() && s == 0 && js_len(&stem(text)) > 3 && j.name.to_lowercase().contains(&stem(text)) {
            s = 1;
        }
        if s > 0 && best.is_none_or(|(_, bs)| s > bs) {
            best = Some((j, s));
        }
    }
    best.map(|(j, _)| j.clone())
}

/// "Clean the water tank" reads "clean the water tank" mid-sentence; "AC service" keeps its capitals.
fn soft(s: &str) -> String {
    if js_re!(r"^[A-Z][a-z]").test(s) {
        let mut c = s.chars();
        match c.next() {
            Some(f) => f.to_lowercase().collect::<String>() + c.as_str(),
            None => String::new(),
        }
    } else {
        s.to_string()
    }
}

fn every(n: i64, u: &str) -> String {
    if n == 1 { format!("every {}", unit_word(u)) } else { format!("every {n} {}s", unit_word(u)) }
}

fn due_words(d: &Due, tz: &str, now: DateTime<Utc>) -> String {
    if let Some(left) = d.hours_left {
        return if left <= 0.0 { "due now".into() } else { format!("due in about {}", plural(left.ceil(), "generator hour")) };
    }
    let dd = local(d.due_at.unwrap_or_default(), tz);
    let l = local(now, tz);
    if d.state == State::Due {
        return if day_diff(&l, &dd) == 0 { "due today".into() } else { format!("was due {}", fmt_l(&dd, "%-d %b")) };
    }
    format!("due {}", day_word(&dd, &l))
}

/// The word people would use to name a job: "AC" for "Service the AC".
fn job_word(name: &str) -> String {
    match words(name).into_iter().next() {
        Some(k) => js_re!(r"\s+")
            .split(name)
            .into_iter()
            .find(|w| js_re!(r"[^a-z0-9]", "g").replace(&w.to_lowercase(), "") == k)
            .unwrap_or(k),
        None => name.split(' ').next().unwrap_or("").to_lowercase(),
    }
}

/// "Service the AC" becomes "serviced the AC": what to say when it's done.
fn past_name(name: &str) -> String {
    let mut parts = name.split(' ');
    let v = parts.next().unwrap_or("");
    let rest: Vec<&str> = parts.collect();
    let p = match v.to_lowercase().as_str() {
        "service" => "serviced", "clean" => "cleaned", "change" => "changed", "replace" => "replaced", "check" => "checked", "fumigate" => "fumigated",
        "flush" => "flushed", "descale" => "descaled", "wash" => "washed", "drain" => "drained", "inspect" => "inspected", "test" => "tested",
        "spray" => "sprayed", "empty" => "emptied", "treat" => "treated", "defrost" => "defrosted", "sweep" => "swept", "oil" => "oiled",
        "grease" => "greased", "mow" => "mowed", "trim" => "trimmed", "paint" => "painted", "repaint" => "repainted", "vacuum" => "vacuumed",
        _ => return format!("{name} done").to_lowercase(),
    };
    std::iter::once(p).chain(rest).collect::<Vec<_>>().join(" ")
}

fn ts(d: Option<DateTime<Utc>>) -> Value {
    d.map(|d| Value::String(iso(&d))).unwrap_or(Value::Null)
}

/* ---------------- actions ---------------- */

fn add() -> Action {
    Action::new("homejob.add", 1, r#"Keep a recurring home maintenance job: name (like 'Service the AC'), every (a number) and unit (day, week, month, year, or hour for generator running hours counted from the generator log). Optional 'last' is when it was last done."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"name":{"type":"string","minLength":2,"maxLength":60},"every":{"type":"integer","minimum":1,"maximum":1000},"unit":{"type":"string","enum":["day","week","month","year","hour"]},"last":{"type":"string","maxLength":40}},"required":["name","every","unit"]}"#)
        .run(|a, ctx| async move {
            let name = cap(&js_re!(r"\s+", "g").replace(js_trim(a["name"].as_str().unwrap_or("")), " "));
            let every_n = a["every"].as_f64().unwrap_or(0.0) as i64;
            let unit = a["unit"].as_str().unwrap_or("").to_string();
            let last = a.get("last").and_then(Value::as_str).filter(|s| !s.is_empty()).and_then(|l| past_time(Some(l), &ctx.user.tz, ctx.now));
            let same = find(&jobs(&ctx.db, ctx.user.id).await?, &name);
            if let Some(same) = same.filter(|s| words(&s.name).join(" ") == words(&name).join(" ")) {
                ctx.db.query("UPDATE home_jobs SET every_n=$2, unit=$3, last_done=COALESCE($4, last_done) WHERE id=$1", params![same.id, every_n, unit.clone(), last]).await?;
                return Ok(ActionResult::reply(format!("{}, now {}.", same.name, every(every_n, &unit)))
                    .with_undo(json!({ "restore": { "id": same.id, "every_n": same.every_n, "unit": same.unit, "last_done": ts(same.last_done) } })));
            }
            let row = ctx
                .db
                .one(
                    "INSERT INTO home_jobs (user_id, name, every_n, unit, last_done, created_at) VALUES ($1,$2,$3,$4,$5,$6) RETURNING id, user_id, name, every_n, unit, last_done, pinged_key, created_at",
                    params![ctx.user.id, name.clone(), every_n, unit.clone(), last, ctx.now],
                )
                .await?
                .ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'id')"))?;
            let job = Job::from_row(&row);
            let d = due_of(&ctx.db, &job, ctx.now, &ctx.user.tz).await?;
            let when = if unit == "hour" {
                " I count the hours from your generator log, so tell me runs like \"ran the generator 4 hours\".".to_string()
            } else {
                format!(
                    " Next one {}{}.",
                    if d.state == State::Due { "is due now".to_string() } else { format!("due {}", fmt_l(&local(d.due_at.unwrap_or_default(), &ctx.user.tz), "%-d %b %Y")) },
                    if last.is_some() { "" } else { " (counting from today)" }
                )
            };
            Ok(ActionResult::reply(format!(
                "{name}, {}.{when} It shows in your morning note when it's due. Say \"{}\" when it's done, or \"stop the {} job\" to drop it.",
                every(every_n, &unit),
                past_name(&name),
                job_word(&name)
            ))
            .with_undo(json!({ "drop": job.id })))
        })
        .undo(|p, ctx| async move {
            if truthy(&p["drop"]) {
                ctx.db.query("DELETE FROM home_jobs WHERE id=$1 AND user_id=$2", params![&p["drop"], ctx.user.id]).await?;
                return Ok("Dropped it.".to_string());
            }
            let r = &p["restore"];
            ctx.db.query("UPDATE home_jobs SET every_n=$2, unit=$3, last_done=$4 WHERE id=$1 AND user_id=$5", params![&r["id"], &r["every_n"], &r["unit"], &r["last_done"], ctx.user.id]).await?;
            Ok("Put back as it was.".to_string())
        })
}

fn done() -> Action {
    Action::new("homejob.done", 1, r#"Mark a home maintenance job done ('serviced the AC', 'cleaned the water tank', 'fumigated'); 'match' names it, optional 'when'. Resets its cycle."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"match":{"type":"string","minLength":1,"maxLength":80},"when":{"type":"string","maxLength":40}},"required":["match"]}"#)
        .run(|a, ctx| async move {
            let list = jobs(&ctx.db, ctx.user.id).await?;
            let Some(j) = find(&list, a["match"].as_str().unwrap_or("")) else {
                let names: Vec<String> = list.iter().map(|x| soft(&x.name)).collect();
                return Ok(ActionResult::reply(format!(
                    "Nice work. That isn't one of your home jobs{}. To keep it, say how often, like \"clean the gutters every 6 months\".",
                    if list.is_empty() { String::new() } else { format!(" ({})", and_list(&names)) }
                )));
            };
            let when = past_time(a.get("when").and_then(Value::as_str), &ctx.user.tz, ctx.now).unwrap_or(ctx.now);
            ctx.db.query("UPDATE home_jobs SET last_done=$2, pinged_key=NULL WHERE id=$1", params![j.id, when]).await?;
            let log = ctx.db.one("INSERT INTO home_job_log (job_id, user_id, done_at) VALUES ($1,$2,$3) RETURNING id", params![j.id, ctx.user.id, when]).await?;
            let next = due_of(&ctx.db, &Job { last_done: Some(when), ..j.clone() }, ctx.now, &ctx.user.tz).await?;
            let next_bit = if j.unit == "hour" {
                format!("next after {}", plural(j.every_n as f64, "generator hour"))
            } else {
                format!("next {}", fmt_l(&local(next.due_at.unwrap_or_default(), &ctx.user.tz), "%-d %b %Y"))
            };
            Ok(ActionResult::reply(format!("{}, done. {}.", j.name, cap(&next_bit))).with_undo(json!({
                "id": j.id, "last": ts(j.last_done), "pinged": j.pinged_key, "log": log.map(|r| r.get("id").to_json()).unwrap_or(Value::Null)
            })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("UPDATE home_jobs SET last_done=$2, pinged_key=$3 WHERE id=$1 AND user_id=$4", params![&p["id"], &p["last"], &p["pinged"], ctx.user.id]).await?;
            ctx.db.query("DELETE FROM home_job_log WHERE id=$1", params![&p["log"]]).await?;
            Ok("Taken back.".to_string())
        })
}

fn list() -> Action {
    Action::new("homejob.list", 1, r#"List the person's recurring home maintenance jobs and when each is next due."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .run(|_a, ctx| async move {
            let all = jobs(&ctx.db, ctx.user.id).await?;
            if all.is_empty() {
                return Ok(ActionResult::reply("No home jobs yet. Say \"service the AC every 6 months\", \"clean the water tank every 3 months\" or \"generator service every 100 hours\" and I'll keep the cycle."));
            }
            let mut ds = futures::future::try_join_all(all.iter().map(|j| due_of(&ctx.db, j, ctx.now, &ctx.user.tz))).await?;
            let now_ms = ctx.now.timestamp_millis() as f64;
            let key = |d: &Due| d.due_at.map(|t| t.timestamp_millis() as f64).unwrap_or(now_ms + d.hours_left.unwrap_or(0.0) * 3_600_000.0 * 4.0);
            ds.sort_by(|x, y| (key(x) - key(y)).partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal));
            let mut lines = vec![format!("{}:", if all.len() == 1 { "One home job".to_string() } else { format!("{} home jobs", all.len()) })];
            lines.extend(ds.iter().map(|d| format!("- {}, {}: {}", d.job.name, every(d.job.every_n, &d.job.unit), due_words(d, &ctx.user.tz, ctx.now))));
            Ok(ActionResult::reply(lines.join("\n")))
        })
}

fn stop() -> Action {
    Action::new("homejob.stop", 1, r#"Stop keeping a home maintenance job (by name), so it no longer shows or pings."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"match":{"type":"string","minLength":1,"maxLength":80}},"required":["match"]}"#)
        .run(|a, ctx| async move {
            let m = a["match"].as_str().unwrap_or("");
            let Some(j) = find(&jobs(&ctx.db, ctx.user.id).await?, m) else {
                return Ok(ActionResult::reply(format!("I don't have a home job like \"{m}\". Say \"my home jobs\" to see them.")));
            };
            ctx.db.query("UPDATE home_jobs SET active=false WHERE id=$1", params![j.id]).await?;
            Ok(ActionResult::reply(format!("{} is off the list.", j.name)).with_undo(json!({ "id": j.id })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("UPDATE home_jobs SET active=true WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("It's back on the list.".to_string())
        })
}

/* ---------------- words ---------------- */

/// `period(n, u, word)`: (every, unit); None for a word not in the table (the spread adds nothing).
fn period(n: Option<&str>, u: Option<&str>, word: Option<&str>) -> Option<(Value, String)> {
    if let Some(w) = word.filter(|w| !w.is_empty()) {
        let (e, unit) = match w.to_lowercase().as_str() {
            "daily" => (1, "day"),
            "weekly" => (1, "week"),
            "fortnightly" => (2, "week"),
            "monthly" => (1, "month"),
            "quarterly" => (3, "month"),
            "yearly" => (1, "year"),
            "annually" => (1, "year"),
            "twice a year" => (6, "month"),
            "once a year" => (1, "year"),
            _ => return None,
        };
        return Some((json!(e), unit.to_string()));
    }
    let every = match n.filter(|n| !n.is_empty()) {
        Some(n) => match n.to_lowercase().as_str() {
            "a" | "an" | "one" => 1.0,
            "two" => 2.0,
            "three" => 3.0,
            "four" => 4.0,
            "six" => 6.0,
            "twelve" => 12.0,
            _ => js_number(n),
        },
        None => 1.0,
    };
    Some((num(every), u.unwrap_or("month").to_lowercase()))
}

fn add_intent(name: String, p: Option<(Value, String)>, last: Option<&str>) -> Option<Intent> {
    let (every, unit) = p.unzip();
    Some(Intent::new("homejob.add", obj! { "name" => name, "every" => every, "unit" => unit, "last" => last.filter(|s| !s.is_empty()) }))
}

/* ---------------- the brief and the ping ---------------- */

async fn due_list(db: &Db, user: &User, now: DateTime<Utc>, states: &[State]) -> Result<Vec<Due>> {
    let mut out = Vec::new();
    for j in jobs(db, user.id).await? {
        let d = due_of(db, &j, now, &user.tz).await?;
        // Overdue things are mentioned for a week, kindly, then they wait quietly in "my home jobs".
        if d.due_at.is_some_and(|t| now.timestamp_millis() - t.timestamp_millis() > 7 * 86_400_000) {
            continue;
        }
        if states.contains(&d.state) {
            out.push(d);
        }
    }
    Ok(out)
}

/// "Done" and "Not now" under a due ping.
pub async fn job_button(db: &Db, user: &User, parts: &[String], now: DateTime<Utc>) -> Result<Option<String>> {
    let kind = parts.first().map(String::as_str).unwrap_or("");
    let verb = parts.get(1).map(String::as_str).unwrap_or("");
    if kind != "job" {
        return Ok(None);
    }
    let id = parts.get(2).map(|s| js_number(s)).unwrap_or(f64::NAN);
    let Some(row) = db.one("SELECT id, user_id, name, every_n, unit, last_done, pinged_key, created_at FROM home_jobs WHERE id=$1 AND user_id=$2 AND active", params![id, user.id]).await? else {
        return Ok(Some("That home job isn't on the list any more.".to_string()));
    };
    let j = Job::from_row(&row);
    if verb == "later" {
        return Ok(Some(format!("No rush. {} waits in \"my home jobs\" whenever you get to it.", j.name)));
    }
    db.query("UPDATE home_jobs SET last_done=$2, pinged_key=NULL WHERE id=$1", params![j.id, now]).await?;
    db.query("INSERT INTO home_job_log (job_id, user_id, done_at) VALUES ($1,$2,$3)", params![j.id, user.id, now]).await?;
    let next = due_of(db, &Job { last_done: Some(now), ..j.clone() }, now, &user.tz).await?;
    Ok(Some(format!(
        "{}, done. {}.",
        j.name,
        if j.unit == "hour" {
            format!("Next after {}", plural(j.every_n as f64, "generator hour"))
        } else {
            format!("Next {}", fmt_l(&local(next.due_at.unwrap_or_default(), &user.tz), "%-d %b %Y"))
        }
    )))
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    add_schemas(
        "CREATE TABLE IF NOT EXISTS home_jobs (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), name TEXT NOT NULL, every_n INT NOT NULL, unit TEXT NOT NULL, last_done TIMESTAMPTZ, pinged_key TEXT, active BOOLEAN NOT NULL DEFAULT true, created_at TIMESTAMPTZ NOT NULL DEFAULT now());
CREATE TABLE IF NOT EXISTS home_job_log (id SERIAL PRIMARY KEY, job_id INT NOT NULL REFERENCES home_jobs(id), user_id INT NOT NULL REFERENCES users(id), done_at TIMESTAMPTZ NOT NULL DEFAULT now())",
    );

    crate::policy::registry::register(vec![add(), done(), list(), stop()]);

    plugins::add_rules(vec![
        rule(js_re!(r#"^(service|clean|deep clean|fumigate|change|replace|flush|descale|inspect|check(?!\s+(?:on|in|up)\b)|test|drain|wash|sweep|spray|oil|grease|empty|treat|defrost|mow|trim|repaint|paint|vacuum)\s+(.{2,40}?)\s+(?:every\s+(\d+|a|an|one|two|three|four|six|twelve)?\s*(day|week|month|year|hour)s?|(daily|weekly|fortnightly|monthly|quarterly|yearly|annually|twice a year|once a year))(?:,?\s+(?:last\s+(?:done|serviced|cleaned|changed|fumigated)|done last)\s+(.+))?$"#, "i"), |m| {
            add_intent(format!("{} {}", m.str(1), m.str(2)), period(m.get(3), m.get(4), m.get(5)), m.get(6))
        }),
        rule(js_re!(r#"^(service|clean|deep clean|fumigate|change|replace|flush|descale|inspect|check(?!\s+(?:on|in|up)\b)|test|drain|wash|sweep|spray|oil|grease|empty|treat|defrost|mow|trim|repaint|paint|vacuum)\s+(?:every\s+(\d+|a|an|one|two|three|four|six|twelve)?\s*(day|week|month|year|hour)s?|(daily|weekly|fortnightly|monthly|quarterly|yearly|annually|twice a year|once a year))(?:,?\s+(?:last\s+(?:done|serviced|cleaned|changed|fumigated)|done last)\s+(.+))?$"#, "i"), |m| {
            add_intent(m.str(1).to_string(), period(m.get(2), m.get(3), m.get(4)), m.get(5))
        }),
        rule(js_re!(r#"^(?:the\s+)?((?:ac|a\/c|air ?con(?:ditioner)?|aircon|generator|gen|genset|water tank|tank|overhead tank|filters?|water filter|borehole|pump|gutters?|drains?|boiler|heater|water heater|geyser|chimney|septic(?: tank)?|soak ?away|fridge|freezer|smoke alarms?|alarm batter(?:y|ies)|roof|solar(?: panels?)?|inverter|batter(?:y|ies)|fans?|extractor|hood|oven|washing machine|dishwasher|mattress|curtains|carpets?|sofa|windows|compound|garden|lawn|hedge|pest control|fumigation|house|car|tyres|tires|locks))\s+(service|servicing|cleaning|check|inspection|change|fumigation|wash)\s+(?:every\s+(\d+|a|an|one|two|three|four|six|twelve)?\s*(day|week|month|year|hour)s?|(daily|weekly|fortnightly|monthly|quarterly|yearly|annually|twice a year|once a year))(?:,?\s+(?:last\s+(?:done|serviced|cleaned|changed|fumigated)|done last)\s+(.+))?$"#, "i"), |m| {
            add_intent(format!("{} {}", m.str(1), m.str(2)), period(m.get(3), m.get(4), m.get(5)), m.get(6))
        }),
        rule(js_re!(r#"^(?:i\s+|we\s+)?(?:just\s+)?(serviced|cleaned|deep cleaned|fumigated|changed|replaced|flushed|descaled|inspected|checked|tested|drained|washed|sprayed|emptied|treated|defrosted|mowed|trimmed|repainted|painted)\s+(?:the\s+|my\s+|our\s+)?((?:ac|a\/c|air ?con(?:ditioner)?|aircon|generator|gen|genset|water tank|tank|overhead tank|filters?|water filter|borehole|pump|gutters?|drains?|boiler|heater|water heater|geyser|chimney|septic(?: tank)?|soak ?away|fridge|freezer|smoke alarms?|alarm batter(?:y|ies)|roof|solar(?: panels?)?|inverter|batter(?:y|ies)|fans?|extractor|hood|oven|washing machine|dishwasher|mattress|curtains|carpets?|sofa|windows|compound|garden|lawn|hedge|pest control|fumigation|house|car|tyres|tires|locks)(?:\s+(?!today|yesterday|last\b)[a-z]+)?)(?:\s+(today|yesterday|last week))?$"#, "i"), |m| {
            Some(Intent::new("homejob.done", obj! { "match" => format!("{} {}", m.str(1), m.str(2)), "when" => m.s(3).filter(|s| !s.is_empty()) }))
        }),
        rule(js_re!(r#"^(?:we\s+|i\s+)?(?:just\s+)?(?:fumigated|had (?:the house )?fumigated|had pest control)(?:\s+(today|yesterday|last week))?$"#, "i"), |m| {
            Some(Intent::new("homejob.done", obj! { "match" => "fumigate", "when" => m.s(1).filter(|s| !s.is_empty()) }))
        }),
        rule(js_re!(r#"^(?:the\s+)?((?:ac|a\/c|air ?con(?:ditioner)?|aircon|generator|gen|genset|water tank|tank|overhead tank|filters?|water filter|borehole|pump|gutters?|drains?|boiler|heater|water heater|geyser|chimney|septic(?: tank)?|soak ?away|fridge|freezer|smoke alarms?|alarm batter(?:y|ies)|roof|solar(?: panels?)?|inverter|batter(?:y|ies)|fans?|extractor|hood|oven|washing machine|dishwasher|mattress|curtains|carpets?|sofa|windows|compound|garden|lawn|hedge|pest control|fumigation|house|car|tyres|tires|locks)(?:\s+(?:service|cleaning|check|change))?)\s+(?:is\s+)?(?:done|serviced|cleaned)(?:\s+(today|yesterday))?$|^mark\s+(?:the\s+)?(.{2,40}?)\s+(?:as\s+)?done$"#, "i"), |m| {
            Some(Intent::new("homejob.done", obj! { "match" => m.get(1).or(m.get(3)), "when" => m.s(2).filter(|s| !s.is_empty()) }))
        }),
        rule(js_re!(r#"^(?:show\s+)?(?:my\s+)?(?:home|house)\s+(?:jobs|maintenance|chores)$|^(?:what'?s|anything)\s+due\s+(?:at|in|around)\s+(?:the\s+)?(?:home|house)$"#, "i"), |_| Some(Intent::bare("homejob.list"))),
        rule(js_re!(r#"^(?:stop|drop|delete|remove|cancel)\s+(?:the\s+|my\s+)?(.{2,40}?)\s+(?:home\s+)?job$"#, "i"), |m| Some(Intent::new("homejob.stop", obj! { "match" => m.get(1) }))),
    ]);
    plugins::add_examples("homejob.add", &["service the AC every 6 months", "clean the water tank every 3 months", "generator service every 100 hours", "fumigate yearly", "change the water filter every 2 months, last done in august"]);
    plugins::add_examples("homejob.done", &["serviced the AC", "cleaned the water tank yesterday", "fumigated", "AC service done", "mark the gutters done"]);
    plugins::add_examples("homejob.list", &["my home jobs", "home maintenance"]);
    plugins::add_examples("homejob.stop", &["stop the AC job", "drop the gutters job"]);
    plugins::add_cues("homejob", &["service", "serviced", "maintenance", "fumigate", "fumigation", "water tank", "filter", "ac", "air con", "gutters", "borehole", "every 6 months", "every 3 months", "yearly", "home jobs"]);
    plugins::add_capability(
        Card {
            key: "homejobs".into(),
            name: "Home maintenance".into(),
            cues: ["maintenance", "service the", "serviced", "fumigate", "water tank", "air con", "ac service", "generator service", "home jobs", "gutters", "filter"].map(String::from).to_vec(),
            what: "I keep the cycles of looking after a home: the AC every 6 months, the water tank every 3, fumigation yearly, the generator every 100 running hours counted from your generator log.".into(),
            say: ["service the AC every 6 months", "generator service every 100 hours", "serviced the AC", "my home jobs"].map(String::from).to_vec(),
            then: "When one comes due it's a line in your morning note and one ping on the day. Say \"serviced the AC\" to reset it, or \"stop the AC job\" to drop it.".into(),
            limits: None,
        },
        "Home and paperwork",
    );

    plugins::add_brief_section("home_jobs", 40.0, |db, user, now, _opts| async move {
        let ds = due_list(&db, &user, now, &[State::Soon, State::Due]).await?;
        if ds.is_empty() {
            return Ok(vec![]);
        }
        let bits: Vec<String> = ds.iter().take(3).enumerate().map(|(i, d)| format!("{} {}", if i > 0 { soft(&d.job.name) } else { d.job.name.clone() }, due_words(d, &user.tz, now))).collect();
        Ok(vec![format!("Home: {}{}.", and_list(&bits), if ds.len() > 3 { format!(", and {} more", ds.len() - 3) } else { String::new() })])
    });

    plugins::add_system_job("home_upkeep", "27 * * * *");
    scheduler::on_job("home_upkeep", |_job, deps| async move {
        let now = Utc::now();
        for user in users_in(&deps.db, "SELECT DISTINCT user_id FROM home_jobs WHERE active", vec![]).await? {
            let h = local(now, &user.tz).hour();
            if !(9..=19).contains(&h) {
                continue;
            }
            let ds: Vec<Due> = due_list(&deps.db, &user, now, &[State::Due]).await?.into_iter().filter(|d| d.job.pinged_key.as_deref() != Some(d.key.as_str())).collect();
            if ds.is_empty() {
                continue;
            }
            let first = &ds[0].job;
            let text = if ds.len() == 1 {
                let w = due_words(&ds[0], &user.tz, now);
                let said = if js_re!(r"^was").test(&w) { w } else { format!("is {w}") };
                format!("{} {said}. Say \"{}\" when it's done, or \"stop the {} job\" to drop it.", first.name, past_name(&first.name), job_word(&first.name))
            } else {
                let names: Vec<String> = ds.iter().map(|d| soft(&d.job.name)).collect();
                format!("Home jobs due: {}. Say \"{}\" as each is done, or \"stop the ... job\" to drop one.", and_list(&names), past_name(&first.name))
            };
            let buttons = if ds.len() == 1 { Some(vec![Button::new("Done", format!("hm:job:done:{}", first.id)), Button::new("Not now", format!("hm:job:later:{}", first.id))]) } else { None };
            if ping_once(&deps, &user, "jobs", &text, PingOpts { buttons, now: Some(now), ..Default::default() }).await? {
                for d in &ds {
                    deps.db.query("UPDATE home_jobs SET pinged_key=$2 WHERE id=$1", params![d.job.id, d.key.clone()]).await?;
                }
            }
        }
        Ok(())
    });
}
