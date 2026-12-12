//! Port of `lifeline-ts/src/modules/cycle.ts` (303 lines of TypeScript).
//!
//! Period and cycle tracking. Starts, ends, symptoms, moods, pills and tests;
//! predictions from the person's own history (calendar method), a nudge two
//! days before the next period, and one gentle note if it is late.
//!
//! This is health data. It is only ever shown to the person it belongs to,
//! never included in anything sent to someone else, and "forget my cycle data"
//! deletes all of it. Predictions are estimates, never birth control.
#![allow(unused_imports)]

use crate::base::chrono_nl::{self, ParsingOption, ParsingReference};
use crate::base::scheduler::{on_job, push, schedule, NewJob, PushOpts};
use crate::base::time::local_day;
use crate::modules::followup::lx;
use crate::prelude::*;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CycleRow { pub started_on: String, pub ended_on: Option<String> }
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CyclePrefs {
    #[serde(default, skip_serializing_if = "Option::is_none")] pub avg_length: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub period_length: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub reminders: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub in_brief: Option<bool>,
}
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CyclePicture {
    pub tracking: bool, pub day: Option<i64>, pub length: i64, pub period_length: i64, pub last_start: Option<String>, pub next_start: Option<String>,
    pub fertile_start: Option<String>, pub fertile_end: Option<String>, pub ovulation: Option<String>, pub in_period: bool, pub late_by: i64, pub irregular: bool,
}

/// `D(iso)`: the day at midnight UTC.
fn d(iso: &str) -> NaiveDate {
    NaiveDate::parse_from_str(iso.get(..10).unwrap_or(iso), "%Y-%m-%d").unwrap_or_default()
}
fn iso_d(x: NaiveDate) -> String {
    lx::iso_date(&x)
}
fn days_between(a: &str, b: &str) -> i64 {
    (d(b) - d(a)).num_days()
}

/// Everything the bot says about a cycle comes from this one pure function.
pub fn cycle_picture(rows: &[CycleRow], prefs: &CyclePrefs, today_iso: &str) -> CyclePicture {
    let mut starts = rows.to_vec();
    starts.sort_by(|a, b| a.started_on.cmp(&b.started_on));
    let raw: Vec<i64> = (1..starts.len()).map(|i| days_between(&starts[i - 1].started_on, &starts[i].started_on)).collect();
    let last6 = |v: Vec<i64>| -> Vec<i64> { v[v.len().saturating_sub(6)..].to_vec() };
    let avg = |a: &[i64]| a.iter().sum::<i64>() as f64 / a.len() as f64;
    let avgf = |a: &[f64]| a.iter().sum::<f64>() / a.len() as f64;
    let usable = last6(raw.iter().copied().filter(|n| (15..=60).contains(n)).collect());
    let length = if !usable.is_empty() { js_round(avg(&usable)) as i64 } else { prefs.avg_length.unwrap_or(28.0) as i64 };
    let periods = last6(
        starts
            .iter()
            .filter_map(|r| r.ended_on.as_ref().filter(|e| !e.is_empty()).map(|e| days_between(&r.started_on, e) + 1))
            .filter(|n| (1..=15).contains(n))
            .collect(),
    );
    let period_length = if !periods.is_empty() { js_round(avg(&periods)) as i64 } else { prefs.period_length.unwrap_or(5.0) as i64 };
    let considered = last6(raw.iter().copied().filter(|n| (10..=90).contains(n)).collect());
    let sd = if considered.len() >= 2 {
        let m = avg(&considered);
        avgf(&considered.iter().map(|n| (*n as f64 - m).powi(2)).collect::<Vec<_>>()).sqrt()
    } else {
        0.0
    };
    let irregular = considered.len() >= 2 && (sd > 7.0 || considered.iter().any(|n| *n < 21 || *n > 45));

    let Some(last) = starts.last() else {
        return CyclePicture {
            tracking: false, day: None, length, period_length, last_start: None, next_start: None, fertile_start: None, fertile_end: None, ovulation: None, in_period: false, late_by: 0, irregular: false,
        };
    };
    let day = days_between(&last.started_on, today_iso) + 1;
    let next = d(&last.started_on) + Duration::days(length);
    let ovulation = next - Duration::days(14);
    let late_by = 0.max(days_between(&iso_d(next), today_iso));
    let in_period = day >= 1
        && match last.ended_on.as_deref().filter(|e| !e.is_empty()) {
            Some(e) => today_iso <= e,
            None => day <= period_length,
        };
    CyclePicture {
        tracking: true,
        day: Some(day),
        length,
        period_length,
        last_start: Some(last.started_on.clone()),
        next_start: Some(iso_d(next)),
        fertile_start: Some(iso_d(ovulation - Duration::days(5))),
        fertile_end: Some(iso_d(ovulation + Duration::days(1))),
        ovulation: Some(iso_d(ovulation)),
        in_period,
        late_by,
        irregular,
    }
}

/* ---------- storage helpers ---------- */

pub async fn cycle_rows(db: &Db, user_id: i64) -> Result<Vec<CycleRow>> {
    let rows = db.query("SELECT to_char(started_on,'YYYY-MM-DD') AS started_on, to_char(ended_on,'YYYY-MM-DD') AS ended_on FROM cycles WHERE user_id=$1 ORDER BY started_on", params![user_id]).await?;
    Ok(rows.iter().map(|r| CycleRow { started_on: r.string("started_on"), ended_on: r.str("ended_on") }).collect())
}
pub fn cycle_prefs(u: &User) -> CyclePrefs {
    match u.pref("cycle") {
        Value::Null => CyclePrefs::default(),
        v => serde_json::from_value(v.clone()).unwrap_or_default(),
    }
}
/// `u.prefs.cycle` as the raw object (what `cyclePrefs` returned in TypeScript, unknown keys included).
fn cycle_prefs_raw(u: &User) -> Map<String, Value> {
    match u.pref("cycle") {
        Value::Object(m) => m.clone(),
        _ => Map::new(),
    }
}

/// `savePrefs(ctx, patch)`: `None` deletes the cycle settings. The user is updated in place, as TypeScript did.
async fn save_prefs(db: &Db, user: &mut User, patch: Option<&Map<String, Value>>) -> Result<()> {
    let mut prefs = user.prefs.clone();
    match patch {
        None => {
            prefs.shift_remove("cycle");
        }
        Some(p) => {
            let mut c = cycle_prefs_raw(user);
            for (k, v) in p {
                c.insert(k.clone(), v.clone());
            }
            prefs.insert("cycle".into(), Value::Object(c));
        }
    }
    user.prefs = prefs.clone();
    db.query("UPDATE users SET prefs=$2 WHERE id=$1", params![user.id, P::json(&prefs)]).await?;
    Ok(())
}

/// A past day from words: "today", "yesterday", "on monday" means the last Monday, never a future one.
pub fn past_day(text: Option<&str>, tz: &str, now: DateTime<Utc>) -> String {
    let today = local_day(now, tz);
    let Some(text) = text.filter(|t| !t.is_empty() && !js_re!(r"^\s*(?:today|now|this morning|tonight)\s*$", "i").test(t)) else { return today };
    let r = lx::at(now, tz);
    // "on the 1st", "the 23rd": that day this month, or last month if it hasn't come yet.
    if let Some(ord) = js_re!(r"^\s*(?:on\s+)?(?:the\s+)?(\d{1,2})(?:st|nd|rd|th)?\s*$", "i").exec(text) {
        let n = js_number(ord.str(1)) as u32;
        let mut x = lx::start_of_month(&r);
        if n > r.day() {
            x = lx::plus_months(&x, -1);
        }
        x = lx::set_day(&x, n.min(lx::days_in_month(x.year(), x.month())));
        return lx::iso_date(&x);
    }
    let found = chrono_nl::parse(text, ParsingReference { instant: now, timezone: Some(lx::offset_minutes(&r)) }, ParsingOption { forward_date: false }).into_iter().next();
    let Some(found) = found else { return today };
    let mut x = lx::iso_date(&lx::at(found.start.date(), tz));
    if x > today {
        x = iso_d(d(&x) - Duration::days(7)); // a weekday name that landed ahead
    }
    if x > today { today } else { x }
}

fn pretty(iso_date: &str) -> String {
    lx::format(&d(iso_date).and_hms_opt(0, 0, 0).unwrap_or_default(), "ccc d LLL")
}
fn span(a: &str, b: &str) -> String {
    let (x, y) = (d(a).and_hms_opt(0, 0, 0).unwrap_or_default(), d(b).and_hms_opt(0, 0, 0).unwrap_or_default());
    if x.month() == y.month() {
        format!("{} to {}", lx::format(&x, "ccc d"), lx::format(&y, "ccc d LLL"))
    } else {
        format!("{} to {}", lx::format(&x, "ccc d LLL"), lx::format(&y, "ccc d LLL"))
    }
}
fn in_days(n: i64) -> String {
    match n {
        0 => "today".into(),
        1 => "tomorrow".into(),
        _ => format!("in {n} days"),
    }
}

async fn ensure_check(db: &Db, user: &User) -> Result<()> {
    let has = db.one("SELECT 1 FROM jobs WHERE user_id=$1 AND kind='cycle_check' AND active", params![user.id]).await?;
    if has.is_none() {
        schedule(db, NewJob { user_id: Some(user.id), kind: "cycle_check".into(), payload: None, run_at: None, cron: Some("0 9 * * *".into()), tz: Some(user.tz.clone()) }).await?;
    }
    Ok(())
}

/* ---------- actions ---------- */

fn start_action() -> Action {
    Action::new("cycle.start", 1, r#"Log that the user's period started. `when` is a past day in words ('today', 'yesterday', 'on monday'); defaults to today."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"when":{"type":"string"}}}"#)
        .run(|args, ctx| async move {
            let tz = ctx.user.tz.clone();
            let day = past_day(lx::arg_str(&args, "when").as_deref(), &tz, ctx.now);
            let rows = cycle_rows(&ctx.db, ctx.user.id).await?;
            let first = rows.is_empty();
            let near = ctx
                .db
                .one("SELECT id, to_char(started_on,'YYYY-MM-DD') AS started_on FROM cycles WHERE user_id=$1 AND abs(started_on - $2::date) <= 10 ORDER BY started_on DESC LIMIT 1", params![ctx.user.id, day.clone()])
                .await?;
            let undo = match &near {
                Some(n) => {
                    ctx.db.query("UPDATE cycles SET started_on=$2 WHERE id=$1", params![n.int("id"), day.clone()]).await?;
                    json!({ "updated": n.int("id"), "was": n.string("started_on") })
                }
                None => {
                    let r = ctx.db.one("INSERT INTO cycles (user_id, started_on) VALUES ($1,$2) RETURNING id", params![ctx.user.id, day.clone()]).await?;
                    json!({ "inserted": r.map(|r| r.int("id")).unwrap_or_default() })
                }
            };
            ensure_check(&ctx.db, &ctx.user).await?;
            let today = local_day(ctx.now, &tz);
            let pic = cycle_picture(&cycle_rows(&ctx.db, ctx.user.id).await?, &cycle_prefs(&ctx.user), &today);
            let when = if day == today { "today".to_string() } else { pretty(&day) };
            let next = pic.next_start.as_deref().map(|n| format!(" Next one likely around {}.", pretty(n))).unwrap_or_default();
            let note = if first { " This stays in your account only. Say \"forget my cycle data\" any time." } else { "" };
            Ok(ActionResult::reply(format!(
                "{} {when}.{next} Tell me when it ends, and anything you notice along the way, like cramps or mood.{note}",
                if near.is_some() { "Updated: your period started" } else { "Period started" }
            ))
            .with_undo(undo))
        })
        .undo(|p, ctx| async move {
            if truthy(&p["inserted"]) {
                ctx.db.query("DELETE FROM cycles WHERE id=$1 AND user_id=$2", params![&p["inserted"], ctx.user.id]).await?;
            }
            if truthy(&p["updated"]) {
                ctx.db.query("UPDATE cycles SET started_on=$3 WHERE id=$1 AND user_id=$2", params![&p["updated"], ctx.user.id, &p["was"]]).await?;
            }
            Ok("Taken back.".to_string())
        })
}

fn end_action() -> Action {
    Action::new("cycle.end", 1, r#"Log that the user's period ended. `when` is a past day in words; defaults to today."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"when":{"type":"string"}}}"#)
        .run(|args, ctx| async move {
            let tz = ctx.user.tz.clone();
            let day = past_day(lx::arg_str(&args, "when").as_deref(), &tz, ctx.now);
            let open = ctx
                .db
                .one(
                    "SELECT id, to_char(started_on,'YYYY-MM-DD') AS started_on, to_char(ended_on,'YYYY-MM-DD') AS ended_on FROM cycles WHERE user_id=$1 AND started_on <= $2::date AND $2::date - started_on <= 15 ORDER BY started_on DESC LIMIT 1",
                    params![ctx.user.id, day.clone()],
                )
                .await?;
            let Some(open) = open else {
                return Ok(ActionResult::reply("I don't have a period starting in the two weeks before that. Tell me when it started, like \"my period started on monday\", and I'll set both."));
            };
            ctx.db.query("UPDATE cycles SET ended_on=$2 WHERE id=$1", params![open.int("id"), day.clone()]).await?;
            let days = days_between(&open.string("started_on"), &day) + 1;
            let when = if day == local_day(ctx.now, &tz) { "today".to_string() } else { pretty(&day) };
            Ok(ActionResult::reply(format!("Period ended {when}, {days} day{} this time. I'll use that to get the next estimate closer.", if days == 1 { "" } else { "s" }))
                .with_undo(json!({ "id": open.int("id"), "was": open.str("ended_on") })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("UPDATE cycles SET ended_on=$3 WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id, &p["was"]]).await?;
            Ok("Taken back.".to_string())
        })
}

/// Which kind of note a symptom sentence is: "flow" | "symptom" | "mood" | "note" | "pill" | "test".
pub fn cycle_kind(what: &str) -> &'static str {
    let t = what.to_lowercase();
    if js_re!(r"\btest\b").test(&t) {
        return "test";
    }
    if js_re!(r"\bpill\b|contracept").test(&t) {
        return "pill";
    }
    if js_re!(r"\bflow\b|spotting|bleed|clots?\b").test(&t) {
        return "flow";
    }
    if js_re!(r"\bmood|sad|anxious|irritable|happy|low\b|emotional|teary|angry|calm|stressed|swings?\b").test(&t) {
        return "mood";
    }
    if js_re!(r"cramp|headache|migraine|bloat|acne|tender|back ?ache|nausea|fatigue|tired|craving|pain|sore|dizzy|insomnia").test(&t) {
        return "symptom";
    }
    "note"
}

fn log_action() -> Action {
    Action::new("cycle.log", 1, r#"Log a period symptom, flow, mood, pill or test result for a day, e.g. 'cramps', 'heavy flow', 'spotting', 'mood low', 'took my pill', 'pregnancy test negative'."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"what":{"type":"string","minLength":1,"maxLength":200},"when":{"type":"string"}},"required":["what"]}"#)
        .run(|args, ctx| async move {
            let tz = ctx.user.tz.clone();
            let what = lx::arg_str(&args, "what").unwrap_or_default();
            let day = past_day(lx::arg_str(&args, "when").as_deref(), &tz, ctx.now);
            let kind = cycle_kind(&what);
            let value = js_re!(r"[.!]+$").replace(js_trim(&what), "");
            let r = ctx.db.one("INSERT INTO cycle_logs (user_id, day, kind, value) VALUES ($1,$2,$3,$4) RETURNING id", params![ctx.user.id, day.clone(), kind, value.clone()]).await?;
            let when = if day == local_day(ctx.now, &tz) { "today".to_string() } else { pretty(&day) };
            let shown = if kind == "pill" { "Pill taken".to_string() } else { value };
            let tail = match kind {
                "pill" => " I'll keep the log.",
                "test" => " Kept with the date.",
                _ => " I'll keep it with your cycle so patterns show over time.",
            };
            Ok(ActionResult::reply(format!("{}, noted for {when}.{tail}", cap_first(&shown))).with_undo(json!({ "id": r.map(|r| r.int("id")).unwrap_or_default() })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM cycle_logs WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Taken off.".to_string())
        })
}

/// The plain-words status line set, shared by the action and the morning brief.
pub fn describe_cycle(pic: &CyclePicture, today_iso: &str) -> Vec<String> {
    let (Some(next_start), Some(day), true) = (pic.next_start.as_deref(), pic.day, pic.tracking) else { return vec![] };
    let mut lines: Vec<String> = Vec::new();
    let until = days_between(today_iso, next_start);
    if pic.in_period {
        lines.push(format!("Day {day} of your cycle, so you're on your period. The next one is likely around {}.", pretty(next_start)));
    } else if pic.late_by > 0 {
        lines.push(format!("Day {day} of your cycle. Your period is {} day{} later than I'd expect from your history.", pic.late_by, if pic.late_by == 1 { "" } else { "s" }));
    } else {
        lines.push(format!("Day {day} of your cycle. Next period likely around {} ({}).", pretty(next_start), in_days(until)));
    }
    if let (Some(fs), Some(fe), 0) = (pic.fertile_start.as_deref().filter(|s| !s.is_empty()), pic.fertile_end.as_deref().filter(|s| !s.is_empty()), pic.late_by) {
        let past = fe < today_iso;
        let now = fs <= today_iso && today_iso <= fe;
        lines.push(if now { format!("You're probably in your fertile window, {}.", span(fs, fe)) } else { format!("Your fertile window {} probably {}.", if past { "was" } else { "is" }, span(fs, fe)) });
    }
    lines
}

fn status_action() -> Action {
    Action::new("cycle.status", 1, r#"Where the user is in their menstrual cycle: day, next period, fertile window, whether late."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#).run(|_a, ctx| async move {
        let today = local_day(ctx.now, &ctx.user.tz);
        let rows = cycle_rows(&ctx.db, ctx.user.id).await?;
        let pic = cycle_picture(&rows, &cycle_prefs(&ctx.user), &today);
        if !pic.tracking {
            return Ok(ActionResult::reply("I'm not tracking your cycle yet. Tell me when your last period started, like \"my period started on the 3rd\", and I'll work out the rest from there."));
        }
        let mut lines = describe_cycle(&pic, &today);
        let recent = ctx.db.query("SELECT value FROM cycle_logs WHERE user_id=$1 AND day >= $2::date ORDER BY day DESC, id DESC LIMIT 4", params![ctx.user.id, pic.last_start.clone()]).await?;
        if !recent.is_empty() {
            lines.push(format!("Noted this cycle: {}.", recent.iter().map(|r| r.string("value").to_lowercase()).collect::<Vec<_>>().join(", ")));
        }
        if rows.len() < 3 {
            lines.push(if rows.len() == 1 {
                let usual = if cycle_prefs(&ctx.user).avg_length.is_some_and(|a| a != 0.0 && !a.is_nan()) { format!(" and your usual {} days", pic.length) } else { " and a 28-day guess".to_string() };
                format!("I'm working from one period so far{usual}; it gets better with each one you log.")
            } else {
                "I'm working from two periods so far; it gets better with each one you log.".to_string()
            });
        }
        if pic.irregular {
            lines.push("Your cycles have varied quite a bit. That's common, and a doctor or nurse can look at it if it bothers you.".to_string());
        } else if pic.late_by >= 5 {
            lines.push("Cycles shift for lots of reasons. If you're worried, a test or a nurse can tell you more.".to_string());
        }
        lines.push("These are estimates from your past cycles, not birth control.".to_string());
        Ok(ActionResult::reply(lines.join("\n")))
    })
}

fn settings_action() -> Action {
    Action::new("cycle.settings", 1, r#"Cycle preferences: usual cycle length in days, usual period length, whether to send period reminders, whether the cycle appears in the morning brief."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"avg_length":{"type":"integer","minimum":15,"maximum":60},"period_length":{"type":"integer","minimum":1,"maximum":15},"reminders":{"type":"boolean"},"in_brief":{"type":"boolean"}}}"#)
        .run(|args, ctx| async move {
            let before = cycle_prefs_raw(&ctx.user);
            let mut patch: Map<String, Value> = Map::new();
            let avg = lx::arg_i64(&args, "avg_length").filter(|v| *v != 0);
            let plen = lx::arg_i64(&args, "period_length").filter(|v| *v != 0);
            let reminders = lx::arg_bool(&args, "reminders");
            let in_brief = lx::arg_bool(&args, "in_brief");
            if let Some(a) = avg {
                patch.insert("avgLength".into(), Value::from(a));
            }
            if let Some(p) = plen {
                patch.insert("periodLength".into(), Value::from(p));
            }
            if let Some(r) = reminders {
                patch.insert("reminders".into(), Value::Bool(r));
            }
            if let Some(b) = in_brief {
                patch.insert("inBrief".into(), Value::Bool(b));
            }
            if patch.is_empty() {
                return Ok(ActionResult::reply("Tell me what to change: \"my cycle is usually 30 days\", \"periods last 6 days\", \"stop period reminders\", or \"don't put my cycle in the brief\"."));
            }
            let mut user = ctx.user.clone();
            save_prefs(&ctx.db, &mut user, Some(&patch)).await?;
            let mut said: Vec<String> = Vec::new();
            if let Some(a) = avg {
                said.push(format!("a {a}-day cycle until I've seen a few of yours"));
            }
            if let Some(p) = plen {
                said.push(format!("periods of about {p} days"));
            }
            if let Some(r) = reminders {
                said.push(if r { "reminders before your period are on" } else { "no more reminders before your period" }.to_string());
            }
            if let Some(b) = in_brief {
                said.push(if b { "your cycle shows in the morning brief" } else { "your cycle stays out of the morning brief" }.to_string());
            }
            let s = said.join(", ");
            Ok(ActionResult::reply(format!("{}.", cap_first(&s))).with_undo(json!({ "before": before })))
        })
        .undo(|p, ctx| async move {
            let mut user = ctx.user.clone();
            save_prefs(&ctx.db, &mut user, None).await?;
            if let Some(before) = p["before"].as_object().filter(|b| !b.is_empty()) {
                save_prefs(&ctx.db, &mut user, Some(before)).await?;
            }
            Ok("Back as it was.".to_string())
        })
}

fn forget_action() -> Action {
    Action::new("cycle.forget", 2, r#"Delete all of the user's period and cycle data and settings."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .echo(|_a, _ctx| "This deletes every period and symptom you've logged, and your cycle settings. It can't be undone.".to_string())
        .run(|_a, ctx| async move {
            ctx.db.query("DELETE FROM cycle_logs WHERE user_id=$1", params![ctx.user.id]).await?;
            ctx.db.query("DELETE FROM cycles WHERE user_id=$1", params![ctx.user.id]).await?;
            ctx.db.query("UPDATE jobs SET active=false WHERE user_id=$1 AND kind='cycle_check'", params![ctx.user.id]).await?;
            let mut user = ctx.user.clone();
            save_prefs(&ctx.db, &mut user, None).await?;
            Ok(ActionResult::reply("Gone. I've deleted every period, symptom and setting, and I won't remind you about your cycle again."))
        })
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    /* ---------- daily check: a nudge two days before, one note if late ---------- */
    on_job("cycle_check", |job, deps| async move {
        let Some(user) = deps.get_user(job.user_id.unwrap_or_default()).await else { return Ok(()) };
        let prefs = cycle_prefs(&user);
        if prefs.reminders == Some(false) {
            return Ok(());
        }
        let today = local_day(Utc::now(), &user.tz);
        let pic = cycle_picture(&cycle_rows(&deps.db, user.id).await?, &prefs, &today);
        let (true, Some(next_start)) = (pic.tracking, pic.next_start.as_deref()) else { return Ok(()) };
        let until = days_between(&today, next_start);
        if until == 2 {
            let wd = lx::format(&d(next_start).and_hms_opt(0, 0, 0).unwrap_or_default(), "cccc");
            push(&deps, &user, "cycle", &format!("Your period is likely around {wd}. Worth having what you need with you."), PushOpts::default()).await?;
        } else if pic.late_by == 5 {
            push(&deps, &user, "cycle", "Your period is 5 days later than I'd expect. Cycles shift for lots of reasons; if you're worried, a test or a nurse can tell you more.", PushOpts::default()).await?;
        }
        Ok(())
    });

    crate::policy::registry::register(vec![start_action(), end_action(), log_action(), status_action(), settings_action(), forget_action()]);
}
