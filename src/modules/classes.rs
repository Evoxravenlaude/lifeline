//! Port of `lifeline-ts/src/modules/classes.ts` (148 lines of TypeScript).
#![allow(unused_imports)]

use crate::base::scheduler::{cancel_job, on_job, push, schedule, NewJob, PushOpts};
use crate::base::time::{fmt, parse_clock, parse_when};
use crate::modules::followup::lx;
use crate::prelude::*;

const DAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
const DAYNAMES: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

fn weekday(s: &str) -> Result<usize> {
    let l = s.to_lowercase();
    match DAYS.iter().position(|d| l.starts_with(d)) {
        Some(i) => Ok(i),
        None => bail!("I couldn't read \"{s}\" as a day of the week. Which day is it?"),
    }
}

fn add_action() -> Action {
    Action::new("class.add", 1, r#"Add a recurring weekly class. `day` like 'monday', `start` like '10:00' or '2pm', optional `end`, `location`, `term_end` (natural date). Alerts 15 minutes before."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"name":{"type":"string","minLength":1,"maxLength":120},"day":{"type":"string"},"start":{"type":"string"},"end":{"type":"string"},"location":{"type":"string"},"term_end":{"type":"string"}},"required":["name","day","start"]}"#)
        .run(|args, ctx| async move {
            let name = lx::arg_str(&args, "name").unwrap_or_default();
            let a_start = lx::arg_str(&args, "start").unwrap_or_default();
            let end = lx::arg_str(&args, "end");
            let location = lx::arg_str(&args, "location");
            let wd = weekday(&lx::arg_str(&args, "day").unwrap_or_default())?;
            let Some(s) = parse_clock(&a_start) else {
                bail!("I couldn't read \"{a_start}\" as a time. Try 10:00 or 2pm.");
            };
            let term_end = lx::arg_text(&args, "term_end").and_then(|t| parse_when(&t, &ctx.user.tz, ctx.now));
            let start = format!("{:02}:{:02}", s.0, s.1);
            let row = ctx
                .db
                .one(
                    "INSERT INTO classes (user_id, name, weekday, start_time, end_time, location, term_end) VALUES ($1,$2,$3,$4,$5,$6,$7) RETURNING id",
                    params![ctx.user.id, name.clone(), wd, start.clone(), end.clone(), location.clone(), term_end],
                )
                .await?;
            let class_id = row.map(|r| r.int("id")).unwrap_or_default();
            // alert 15 min before
            let (mut m, mut h, mut d) = (s.1 as i64 - 15, s.0 as i64, wd as i64);
            if m < 0 {
                m += 60;
                h -= 1;
            }
            if h < 0 {
                h += 24;
                d = (d + 6) % 7;
            }
            let job_id = schedule(&ctx.db, NewJob { user_id: Some(ctx.user.id), kind: "class_alert".into(), payload: Some(json!({ "classId": class_id })), run_at: None, cron: Some(format!("{m} {h} * * {d}")), tz: Some(ctx.user.tz.clone()) }).await?;
            let to = end.filter(|e| !e.is_empty()).map(|e| format!(" to {e}")).unwrap_or_default();
            let at = location.filter(|l| !l.is_empty()).map(|l| format!(", {l}")).unwrap_or_default();
            Ok(ActionResult::reply(format!("{name}, {}s at {start}{to}{at}. I'll ping you fifteen minutes before each one.", DAYNAMES[wd])).with_undo(json!({ "classId": class_id, "jobId": job_id })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("UPDATE classes SET active=false WHERE id=$1 AND user_id=$2", params![&p["classId"], ctx.user.id]).await?;
            cancel_job(&ctx.db, p["jobId"].as_f64().unwrap_or_default() as i64).await?;
            Ok("Class taken off the timetable.".to_string())
        })
}

fn list_action() -> Action {
    Action::new("class.list", 1, r#"Show the weekly class timetable and open assignments."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#).run(|_a, ctx| async move {
        let cls = ctx.db.query("SELECT id, name, weekday, start_time, end_time, location FROM classes WHERE user_id=$1 AND active ORDER BY weekday, start_time", params![ctx.user.id]).await?;
        let asg = ctx.db.query("SELECT id, title, due_at FROM assignments WHERE user_id=$1 AND NOT done ORDER BY due_at LIMIT 10", params![ctx.user.id]).await?;
        let mut lines: Vec<String> = Vec::new();
        if !cls.is_empty() {
            lines.push(if cls.len() == 1 { "One class a week.".to_string() } else { format!("{} classes a week.", cls.len()) });
            for c in &cls {
                let day = usize::try_from(c.int("weekday")).ok().and_then(|i| DAYNAMES.get(i).copied()).unwrap_or("undefined");
                let to = c.str("end_time").filter(|e| !e.is_empty()).map(|e| format!(" to {e}")).unwrap_or_default();
                let at = c.str("location").filter(|l| !l.is_empty()).map(|l| format!(", {l}")).unwrap_or_default();
                lines.push(format!("{day} {}{to}: {}{at}", c.string("start_time"), c.string("name")));
            }
        }
        if !asg.is_empty() {
            if !lines.is_empty() {
                lines.push(String::new());
            }
            lines.push(if asg.len() == 1 { "One thing due.".to_string() } else { format!("{} things due.", asg.len()) });
            for a in &asg {
                lines.push(format!("{}: {}", fmt(a.time("due_at").unwrap_or_default(), &ctx.user.tz, true), a.string("title")));
            }
        }
        Ok(ActionResult::reply(if lines.is_empty() { "No classes or assignments yet. Say \"class Algorithms on tuesday 10 to 12\" and I'll keep it.".to_string() } else { lines.join("\n") }))
    })
}

fn assignment_action() -> Action {
    Action::new("assignment.add", 1, r#"Add an assignment or exam with a due date (natural language); leave `due` empty if the user gave none and the bot will ask. Alerts two days before and on the morning of the due date."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"title":{"type":"string","minLength":1},"due":{"type":"string"},"class_name":{"type":"string"}},"required":["title"]}"#)
        .needs(|args, ctx| async move {
            let title = lx::arg_str(&args, "title").unwrap_or_default();
            if let Some(due) = lx::arg_text(&args, "due") {
                if parse_when(&due, &ctx.user.tz, ctx.now).is_some() {
                    return Ok(None);
                }
                return Ok(Some(Ask::new("due", format!("I couldn't read a date in \"{due}\". When is {title} due?"))));
            }
            Ok(Some(Ask::new("due", format!("When is {title} due?"))))
        })
        .fill(|need, answer, _args, ctx| {
            if need != "due" {
                return None;
            }
            parse_when(answer, &ctx.user.tz, ctx.now).map(|_| obj! { "due" => answer })
        })
        .run(|args, ctx| async move {
            let title = lx::arg_str(&args, "title").unwrap_or_default();
            let due = lx::arg_text(&args, "due").and_then(|d| parse_when(&d, &ctx.user.tz, ctx.now));
            let Some(due) = due else {
                bail!("I couldn't read a date in that. When is {title} due?");
            };
            let cls = match lx::arg_text(&args, "class_name") {
                Some(c) => ctx.db.one("SELECT id FROM classes WHERE user_id=$1 AND active AND name ILIKE $2 LIMIT 1", params![ctx.user.id, format!("%{c}%")]).await?,
                None => None,
            };
            let row = ctx
                .db
                .one("INSERT INTO assignments (user_id, class_id, title, due_at) VALUES ($1,$2,$3,$4) RETURNING id", params![ctx.user.id, cls.and_then(|c| c.i64("id")), title.clone(), due])
                .await?;
            let id = row.map(|r| r.int("id")).unwrap_or_default();
            let mut jobs: Vec<i64> = Vec::new();
            for offset_ms in [2 * 86_400_000i64, 0] {
                let at = due - Duration::milliseconds(offset_ms + if offset_ms == 0 { 10 * 3_600_000 } else { 0 });
                if at > ctx.now {
                    jobs.push(schedule(&ctx.db, NewJob { user_id: Some(ctx.user.id), kind: "assignment_alert".into(), payload: Some(json!({ "assignmentId": id })), run_at: Some(at), cron: None, tz: None }).await?);
                }
            }
            Ok(ActionResult::reply(format!("{title}, due {}. I'll nudge you two days before and on the morning.", fmt(due, &ctx.user.tz, true))).with_undo(json!({ "id": id, "jobs": jobs })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM assignments WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            for j in p["jobs"].as_array().cloned().unwrap_or_default() {
                cancel_job(&ctx.db, j.as_f64().unwrap_or_default() as i64).await?;
            }
            Ok("Assignment dropped.".to_string())
        })
}

fn done_action() -> Action {
    Action::new("assignment.done", 1, r#"Mark an assignment done by id or title match."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"id":{"type":"integer","minimum":-9007199254740991,"maximum":9007199254740991},"match":{"type":"string"}}}"#)
        .run(|args, ctx| async move {
            let r = match lx::arg_i64(&args, "id").filter(|i| *i != 0) {
                Some(id) => ctx.db.query("UPDATE assignments SET done=true WHERE id=$1 AND user_id=$2 RETURNING id, title", params![id, ctx.user.id]).await?,
                None => {
                    let m = lx::arg_str(&args, "match").unwrap_or_default();
                    ctx.db
                        .query(
                            "UPDATE assignments SET done=true WHERE id=(SELECT id FROM assignments WHERE user_id=$1 AND NOT done AND title ILIKE $2 ORDER BY due_at LIMIT 1) RETURNING id, title",
                            params![ctx.user.id, format!("%{m}%")],
                        )
                        .await?
                }
            };
            let Some(r0) = r.first() else {
                return Ok(ActionResult::reply("I couldn't find an open assignment like that. Say \"classes\" to see what's due."));
            };
            Ok(ActionResult::reply(format!("{}, done. Off the list.", r0.string("title"))).with_undo(json!({ "id": r0.int("id") })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("UPDATE assignments SET done=false WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Reopened.".to_string())
        })
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    on_job("class_alert", |job, deps| async move {
        let Some(user) = deps.get_user(job.user_id.unwrap_or_default()).await else { return Ok(()) };
        let c = deps.db.one("SELECT name, start_time, location, active, term_end FROM classes WHERE id=$1", params![&job.payload["classId"]]).await?;
        let Some(c) = c.filter(|c| c.flag("active")) else { return Ok(()) };
        if c.time("term_end").is_some_and(|t| t < Utc::now()) {
            return Ok(());
        }
        let at = c.str("location").filter(|l| !l.is_empty()).map(|l| format!(", {l}")).unwrap_or_default();
        push(&deps, &user, "reminder", &format!("{} starts at {}{at}.", c.string("name"), c.string("start_time")), PushOpts { exempt: true, buttons: None, now: None }).await?;
        Ok(())
    });

    on_job("assignment_alert", |job, deps| async move {
        let Some(user) = deps.get_user(job.user_id.unwrap_or_default()).await else { return Ok(()) };
        let a = deps.db.one("SELECT title, due_at, done FROM assignments WHERE id=$1", params![&job.payload["assignmentId"]]).await?;
        let Some(a) = a.filter(|a| !a.flag("done")) else { return Ok(()) };
        push(&deps, &user, "reminder", &format!("{} is due {}.", a.string("title"), fmt(a.time("due_at").unwrap_or_default(), &user.tz, true)), PushOpts { exempt: true, buttons: None, now: None }).await?;
        Ok(())
    });

    crate::policy::registry::register(vec![add_action(), list_action(), assignment_action(), done_action()]);
}
