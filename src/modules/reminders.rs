//! Port of `lifeline-ts/src/modules/reminders.ts` (123 lines of TypeScript).
#![allow(unused_imports)]

use crate::base::focus::{set_focus, FocusPatch, Thing};
use crate::base::scheduler::{cancel_job, next_cron, on_job, push, schedule, NewJob, PushOpts};
use crate::base::time::{fmt, fmt_date, human, parse_when, parse_when_or_morning};
use crate::modules::followup::lx;
use crate::modules::followup::upcoming;
use crate::prelude::*;

fn clean_text(text: &str) -> String {
    js_re!(r"^(?:to|that i (?:need to|should|have to)|about)\s+", "i").replace(text, "")
}

fn create_action() -> Action {
    Action::new("reminder.create", 1, r#"Create a reminder. `when` is natural language in the user's timezone ('tomorrow 9am', 'in 2 hours', 'friday 18:00'); leave it empty if the user gave no time and the bot will ask. `repeat` is an optional cron expression for recurring reminders (e.g. '0 9 * * 1-5' for weekdays 9am)."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"text":{"type":"string","minLength":1,"maxLength":500},"when":{"type":"string"},"repeat":{"type":"string"}},"required":["text"]}"#)
        .needs(|args, ctx| async move {
            let text = lx::arg_str(&args, "text").unwrap_or_default();
            let when = lx::arg_text(&args, "when");
            if let Some(w) = &when {
                if parse_when(w, &ctx.user.tz, ctx.now).is_some() {
                    return Ok(None);
                }
                return Ok(Some(Ask::new("when", format!("I couldn't read a time in \"{w}\". When should I ring you about {text}?"))));
            }
            let to = if js_len(&text) < 60 { format!(" to {text}") } else { String::new() };
            Ok(Some(Ask::new("when", format!("When should I remind you{to}?"))))
        })
        .run(|args, ctx| async move {
            let text = lx::arg_str(&args, "text").unwrap_or_default();
            let when = lx::arg_text(&args, "when");
            let repeat = lx::arg_str(&args, "repeat");
            let due = match &when {
                Some(w) => parse_when_or_morning(w, &ctx.user.tz, ctx.now),
                None => Some(ctx.now + Duration::milliseconds(3_600_000)),
            };
            let Some(due) = due else {
                bail!("I couldn't read a time from \"{}\". When should I ring you?", when.unwrap_or_default());
            };
            let row = ctx
                .db
                .one("INSERT INTO reminders (user_id, text, due_at, cron) VALUES ($1,$2,$3,$4) RETURNING id", params![ctx.user.id, clean_text(&text), due, repeat.clone()])
                .await?;
            let row_id = row.map(|r| r.int("id")).unwrap_or_default();
            let has_repeat = repeat.as_deref().is_some_and(|r| !r.is_empty());
            let job_id = schedule(
                &ctx.db,
                NewJob {
                    user_id: Some(ctx.user.id),
                    kind: "reminder".into(),
                    payload: Some(json!({ "reminderId": row_id })),
                    run_at: if has_repeat { None } else { Some(due) },
                    cron: repeat.clone(),
                    tz: Some(ctx.user.tz.clone()),
                },
            )
            .await?;
            ctx.db.query("UPDATE reminders SET job_id=$2 WHERE id=$1", params![row_id, job_id]).await?;
            set_focus(&ctx.db, &ctx.user, FocusPatch { list: None, last: Some(Thing { kind: "reminder".into(), id: row_id }) }, ctx.now).await?;
            let when_said = if has_repeat {
                format!("repeating, next {}", human(due, &ctx.user.tz, ctx.now))
            } else if when.is_some() {
                human(due, &ctx.user.tz, ctx.now)
            } else {
                "in an hour".to_string()
            };
            let cap = cap_first(&clean_text(&text));
            Ok(ActionResult::reply(format!("{cap}, {when_said}. I'll ping you here.")).with_undo(json!({ "reminderId": row_id, "jobId": job_id })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("UPDATE reminders SET deleted=true WHERE id=$1 AND user_id=$2", params![&p["reminderId"], ctx.user.id]).await?;
            cancel_job(&ctx.db, p["jobId"].as_f64().unwrap_or_default() as i64).await?;
            Ok("Reminder removed.".to_string())
        })
}

fn list_action() -> Action {
    Action::new("reminder.list", 1, r#"List upcoming reminders."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#).run(|_a, ctx| async move {
        // Reminders and saved birthdays together, numbered, so "cancel the second one" means what they see.
        let items = upcoming(&ctx.db, &ctx.user, ctx.now).await?;
        if items.is_empty() {
            return Ok(ActionResult::reply("Nothing set. Say \"remind me to ... at ...\" and I'll keep it."));
        }
        set_focus(&ctx.db, &ctx.user, FocusPatch { list: Some(items.iter().map(|i| Thing { kind: i.kind.clone(), id: i.id }).collect()), last: None }, ctx.now).await?;
        let head = if items.len() == 1 { "One thing coming up.".to_string() } else { format!("{} things coming up.", items.len()) };
        let tz = &ctx.user.tz;
        let mut lines = vec![head];
        for (i, r) in items.iter().enumerate() {
            let at = if r.kind == "date" { fmt_date(r.at, tz) } else { fmt(r.at, tz, true) };
            let rep = if r.repeats { if r.kind == "date" { " (every year)" } else { " (repeats)" } } else { "" };
            lines.push(format!("{}. {at}{rep}: {}", i + 1, r.label));
        }
        lines.push(String::new());
        lines.push(format!("Say \"cancel the {} one\" or \"move the first one to 7am\" to change any of them.", if items.len() > 1 { "second" } else { "first" }));
        Ok(ActionResult::reply(lines.join("\n")))
    })
}

fn remove_action() -> Action {
    Action::new("reminder.delete", 1, r#"Delete a reminder by id, or by matching text if id unknown."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"id":{"type":"integer","minimum":-9007199254740991,"maximum":9007199254740991},"match":{"type":"string"}}}"#)
        .run(|args, ctx| async move {
            let row = match lx::arg_i64(&args, "id").filter(|i| *i != 0) {
                Some(id) => ctx.db.one("SELECT id, job_id, text FROM reminders WHERE id=$1 AND user_id=$2 AND NOT deleted", params![id, ctx.user.id]).await?,
                None => {
                    let m = lx::arg_str(&args, "match").unwrap_or_default();
                    ctx.db
                        .one("SELECT id, job_id, text FROM reminders WHERE user_id=$1 AND NOT deleted AND NOT done AND text ILIKE $2 ORDER BY due_at LIMIT 1", params![ctx.user.id, format!("%{m}%")])
                        .await?
                }
            };
            let Some(row) = row else {
                return Ok(ActionResult::reply("I couldn't find a reminder like that. Say \"my reminders\" to see what's set."));
            };
            let id = row.int("id");
            let job = row.i64("job_id");
            ctx.db.query("UPDATE reminders SET deleted=true WHERE id=$1", params![id]).await?;
            if let Some(j) = job.filter(|j| *j != 0) {
                cancel_job(&ctx.db, j).await?;
            }
            Ok(ActionResult::reply(format!("Dropped the reminder to {}.", row.string("text"))).with_undo(json!({ "reminderId": id, "jobId": job })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("UPDATE reminders SET deleted=false WHERE id=$1 AND user_id=$2", params![&p["reminderId"], ctx.user.id]).await?;
            if truthy(&p["jobId"]) {
                ctx.db.query("UPDATE jobs SET active=true WHERE id=$1", params![&p["jobId"]]).await?;
            }
            Ok("Reminder restored.".to_string())
        })
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    on_job("reminder", |job, deps| async move {
        let Some(user) = deps.get_user(job.user_id.unwrap_or_default()).await else { return Ok(()) };
        let r = deps.db.one("SELECT id, text, deleted, done FROM reminders WHERE id=$1", params![&job.payload["reminderId"]]).await?;
        let Some(r) = r else { return Ok(()) };
        let has_cron = job.cron.as_deref().is_some_and(|c| !c.is_empty());
        if r.flag("deleted") || (r.flag("done") && !has_cron) {
            return Ok(());
        }
        let cap = cap_first(&r.string("text"));
        // A repeating reminder's date moves on each time it rings, so it stays in Today, the brief and the list.
        if let Some(cron) = job.cron.as_deref().filter(|c| !c.is_empty()) {
            let from = from_ms(now_ms().max(job.run_at.timestamp_millis() + 1000));
            let tz = job.tz.clone().unwrap_or_else(|| user.tz.clone());
            // Only the query's failure is swallowed; a cron that can't be read throws, as in TypeScript.
            let next = next_cron(cron, &tz, from)?;
            let _ = deps.db.query("UPDATE reminders SET due_at=$2 WHERE id=$1", params![r.int("id"), next]).await;
        }
        let id = r.int("id");
        let ok = push(
            &deps,
            &user,
            "reminder",
            &format!("Reminder: {cap}."),
            PushOpts { exempt: true, buttons: Some(vec![Button::new("Done", format!("rem:done:{id}")), Button::new("Snooze an hour", format!("rem:snooze:{id}"))]), now: None },
        )
        .await?;
        // Nowhere reached them (Telegram down, no other way in): throwing lets the scheduler try a one-off again shortly.
        if !ok && !has_cron {
            bail!("reminder not delivered");
        }
        Ok(())
    });

    crate::policy::registry::register(vec![create_action(), list_action(), remove_action()]);
}

#[derive(Debug, Clone, PartialEq)]
pub struct MarkDone { pub repeats: bool, pub next: Option<String> }
/// Used by the Done / Snooze buttons. `next` is the reminder's due time as ISO text.
pub async fn mark_done(db: &Db, user_id: i64, id: i64) -> Result<MarkDone> {
    let r = db.one("SELECT cron, due_at FROM reminders WHERE id=$1 AND user_id=$2", params![id, user_id]).await?;
    if let Some(r) = r.filter(|r| r.str("cron").is_some_and(|c| !c.is_empty())) {
        return Ok(MarkDone { repeats: true, next: r.str("due_at") });
    }
    db.query("UPDATE reminders SET done=true WHERE id=$1 AND user_id=$2 AND cron IS NULL", params![id, user_id]).await?;
    Ok(MarkDone { repeats: false, next: None })
}
/// `snooze(db, userId, id, minutes = 60)`
pub async fn snooze(db: &Db, user_id: i64, id: i64, minutes: i64) -> Result<()> {
    let r = db.one("SELECT id FROM reminders WHERE id=$1 AND user_id=$2", params![id, user_id]).await?;
    if r.is_none() {
        return Ok(());
    }
    schedule(
        db,
        NewJob { user_id: Some(user_id), kind: "reminder".into(), payload: Some(json!({ "reminderId": id })), run_at: Some(from_ms(now_ms() + minutes * 60_000)), cron: None, tz: None },
    )
    .await?;
    Ok(())
}
