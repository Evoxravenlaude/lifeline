//! Port of `lifeline-ts/src/modules/medications.ts` (204 lines of TypeScript).
//!
//! Medication reminders. This module stores what the user tells it and rings
//! at the times they chose. It never suggests doses, timing changes or
//! interactions — the intent layer refuses those and points to a pharmacist.
#![allow(unused_imports)]

use crate::base::plugins::{add_examples, add_rules};
use crate::base::scheduler::{cancel_job, on_job, push, schedule, NewJob, PushOpts};
use crate::base::time::{fmt, parse_clock};
use crate::modules::followup::lx;
use crate::prelude::*;

fn days_left_word(n: i64) -> &'static str {
    if n == 1 { "" } else { "s" }
}

fn add_action() -> Action {
    Action::new("medication.add", 1, r#"Add a medication reminder. `times` is a list of clock times like ['08:00','20:00'] or ['9am']; leave it empty if the user gave no times and the bot will ask. `dose` is the user's own words (e.g. '1 tablet'); never invent it. `days_left` optional supply count for refill nudges."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"name":{"type":"string","minLength":1,"maxLength":100},"times":{"maxItems":6,"type":"array","items":{"type":"string"}},"dose":{"type":"string","maxLength":100},"days_left":{"type":"integer","exclusiveMinimum":0,"maximum":9007199254740991}},"required":["name"]}"#)
        .needs(|args, _ctx| async move {
            if lx::arg_strings(&args, "times").is_some_and(|t| !t.is_empty()) {
                return Ok(None);
            }
            let name = lx::arg_str(&args, "name").unwrap_or_default();
            Ok(Some(Ask::new("times", format!("What times do you take {name}? Say \"8am and 8pm\" or \"20:00\"."))))
        })
        .fill(|need, answer, _args, _ctx| {
            if need != "times" {
                return None;
            }
            let times: Vec<String> = js_re!(r"\s*(?:,|and|&|\/)\s*").split(answer).iter().map(|t| js_trim(t).to_string()).filter(|t| !t.is_empty()).collect();
            if !times.is_empty() && times.iter().all(|t| parse_clock(t).is_some()) { Some(obj! { "times" => times }) } else { None }
        })
        .run(|args, ctx| async move {
            let name = lx::arg_str(&args, "name").unwrap_or_default();
            let dose = lx::arg_str(&args, "dose");
            let parsed: Vec<(String, Option<(u32, u32)>)> = lx::arg_strings(&args, "times").unwrap_or_default().into_iter().map(|t| {
                let p = parse_clock(&t);
                (t, p)
            }).collect();
            if parsed.is_empty() {
                bail!("What times do you take {name}?");
            }
            if let Some((t, _)) = parsed.iter().find(|(_, p)| p.is_none()) {
                bail!("I couldn't read \"{t}\" as a time. Try 08:00 or 8am.");
            }
            let hm: Vec<(u32, u32)> = parsed.iter().filter_map(|(_, p)| *p).collect();
            let times: Vec<String> = hm.iter().map(|(h, m)| format!("{h:02}:{m:02}")).collect();
            let row = ctx
                .db
                .one(
                    "INSERT INTO medications (user_id, name, dose, times, days_left) VALUES ($1,$2,$3,$4,$5) RETURNING id",
                    params![ctx.user.id, name.clone(), dose.clone(), times.clone(), lx::arg_i64(&args, "days_left")],
                )
                .await?;
            let med_id = row.map(|r| r.int("id")).unwrap_or_default();
            let mut job_ids: Vec<i64> = Vec::new();
            for (h, m) in &hm {
                job_ids.push(
                    schedule(&ctx.db, NewJob { user_id: Some(ctx.user.id), kind: "med_slot".into(), payload: Some(json!({ "medId": med_id })), run_at: None, cron: Some(format!("{m} {h} * * *")), tz: Some(ctx.user.tz.clone()) })
                        .await?,
                );
            }
            let dose_said = dose.filter(|d| !d.is_empty()).map(|d| format!(", {d},")).unwrap_or_default();
            Ok(ActionResult::reply(format!("{name}{dose_said} at {} every day. I'll ring you at each one with Taken and Skip, and keep the log.", times.join(" and "))).with_undo(json!({ "medId": med_id, "jobIds": job_ids })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("UPDATE medications SET active=false WHERE id=$1 AND user_id=$2", params![&p["medId"], ctx.user.id]).await?;
            for j in p["jobIds"].as_array().cloned().unwrap_or_default() {
                cancel_job(&ctx.db, j.as_f64().unwrap_or_default() as i64).await?;
            }
            Ok("Medication reminder removed.".to_string())
        })
}

fn list_action() -> Action {
    Action::new("medication.list", 1, r#"List active medication reminders and this week's adherence."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#).run(|_a, ctx| async move {
        let rows = ctx
            .db
            .query(
                "SELECT m.id, m.name, m.dose, m.times, m.days_left,\n         (SELECT count(*) FROM medication_logs l WHERE l.medication_id=m.id AND l.scheduled_for > now() - interval '7 days' AND l.status='taken')::text AS taken,\n         (SELECT count(*) FROM medication_logs l WHERE l.medication_id=m.id AND l.scheduled_for > now() - interval '7 days')::text AS total\n       FROM medications m WHERE m.user_id=$1 AND m.active ORDER BY m.name",
                params![ctx.user.id],
            )
            .await?;
        if rows.is_empty() {
            return Ok(ActionResult::reply("No medication on the list. Say \"I take vitamin D at 8am and 8pm\" and I'll keep it."));
        }
        let head = if rows.len() == 1 { "One on the list.".to_string() } else { format!("{} on the list.", rows.len()) };
        let mut lines = vec![head];
        for r in &rows {
            let dose = r.str("dose").filter(|d| !d.is_empty()).map(|d| format!(", {d},")).unwrap_or_default();
            let supply = match r.i64("days_left") {
                Some(n) => format!(", about {n} day{} of supply left", days_left_word(n)),
                None => String::new(),
            };
            lines.push(format!("{}{dose} at {}. {} of {} taken this week{supply}.", r.string("name"), r.strings("times").join(" and "), r.string("taken"), r.string("total")));
        }
        Ok(ActionResult::reply(lines.join("\n")))
    })
}

fn remove_action() -> Action {
    Action::new("medication.delete", 2, r#"Stop a medication reminder by id, or by `match` on its name. Confirmed first because a missed medication is costly."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"id":{"type":"integer","minimum":-9007199254740991,"maximum":9007199254740991},"match":{"type":"string"}}}"#)
        .echo(|a, _ctx| {
            if lx::arg_i64(a, "id").is_some_and(|i| i != 0) {
                "This stops the medication reminder you pointed at. No more rings for it.".to_string()
            } else {
                format!("This stops the reminders for {}. No more rings for it.", lx::arg_str(a, "match").unwrap_or_else(|| "undefined".into()))
            }
        })
        .run(|args, ctx| async move {
            let r = match lx::arg_i64(&args, "id").filter(|i| *i != 0) {
                Some(id) => ctx.db.query("UPDATE medications SET active=false WHERE id=$1 AND user_id=$2 AND active RETURNING id, name", params![id, ctx.user.id]).await?,
                None => {
                    let m = lx::arg_str(&args, "match").unwrap_or_default();
                    ctx.db
                        .query(
                            "UPDATE medications SET active=false WHERE id=(SELECT id FROM medications WHERE user_id=$1 AND active AND name ILIKE $2 ORDER BY id LIMIT 1) RETURNING id, name",
                            params![ctx.user.id, format!("%{m}%")],
                        )
                        .await?
                }
            };
            let Some(r0) = r.first() else {
                return Ok(ActionResult::reply("I couldn't find that one. Say \"my meds\" to see what's set."));
            };
            ctx.db.query("UPDATE jobs SET active=false WHERE kind='med_slot' AND payload->>'medId'=$1", params![r0.string("id")]).await?;
            Ok(ActionResult::reply(format!("Stopped the reminders for {}. The log stays.", r0.string("name"))))
        })
}

/// "Took my meds": the dose that's waiting (rung in the last twelve hours) is marked taken. With a name, that
/// medication's waiting dose, or a dose logged now if none is waiting. On Telegram this gets a reaction, not a reply.
fn taken_action() -> Action {
    Action::new("medication.taken", 1, r#"The person says they took their medication ('took my meds', 'took my metformin', 'meds taken'). Marks the waiting dose as taken. `match` is the medication's name if they said one. Never advice, never doses."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"match":{"type":"string","maxLength":60}}}"#)
        .run(|args, ctx| async move {
            let meds = ctx.db.query("SELECT id, name FROM medications WHERE user_id=$1 AND active ORDER BY id", params![ctx.user.id]).await?;
            if meds.is_empty() {
                return Ok(ActionResult::reply("Noted. I don't have any medication set to remind you about. Say \"I take vitamin D at 8am\" and I'll ring you and keep the log."));
            }
            let a_match = lx::arg_str(&args, "match");
            let m = a_match.as_deref().map(|s| js_re!(r"\s+(?:dose|tablets?|pills?)$").replace(&js_trim(s).to_lowercase(), "")).filter(|s| !s.is_empty());
            let pick: Vec<&Row> = match &m {
                Some(m) => meds
                    .iter()
                    .filter(|x| {
                        let n = x.string("name").to_lowercase();
                        n.contains(m.as_str()) || m.contains(n.as_str())
                    })
                    .collect(),
                None => meds.iter().collect(),
            };
            if m.is_some() && pick.is_empty() {
                let shown = a_match.unwrap_or_default();
                let names: Vec<String> = meds.iter().map(|x| x.string("name")).collect();
                return Ok(ActionResult::reply(format!("I don't have {shown} on your list. Your list: {}. Say \"I take {shown} at 8am\" to add it.", names.join(", "))));
            }
            let ids: Vec<i64> = pick.iter().map(|x| x.int("id")).collect();
            let waiting = ctx
                .db
                .query(
                    "SELECT l.id, m.name FROM medication_logs l JOIN medications m ON m.id=l.medication_id\n       WHERE m.user_id=$1 AND m.id = ANY($2::int[]) AND l.status='pending' AND l.scheduled_for > $3 ORDER BY l.scheduled_for DESC",
                    params![ctx.user.id, ids, ctx.now - Duration::milliseconds(12 * 3_600_000)],
                )
                .await?;
            if !waiting.is_empty() {
                for w in &waiting {
                    resolve_log_checked(&ctx.db, ctx.user.id, w.int("id"), "taken").await?;
                }
                let mut names: Vec<String> = Vec::new();
                for w in &waiting {
                    let n = w.string("name");
                    if !names.contains(&n) {
                        names.push(n);
                    }
                }
                let logs: Vec<i64> = waiting.iter().map(|w| w.int("id")).collect();
                return Ok(ActionResult::reply(format!("{}, taken. Logged.", names.join(" and "))).with_undo(json!({ "logs": logs })));
            }
            if m.is_none() && pick.len() > 1 {
                let names: Vec<String> = pick.iter().map(|x| x.string("name")).collect();
                return Ok(ActionResult::reply(format!("Nothing's waiting on a dose right now. Which one did you take: {}?", names.join(", "))));
            }
            let first = pick[0];
            let first_id = first.int("id");
            let row = ctx.db.one("INSERT INTO medication_logs (medication_id, scheduled_for, status, taken_at) VALUES ($1, $2, 'taken', $2) RETURNING id", params![first_id, ctx.now]).await?;
            ctx.db.query("UPDATE medications SET days_left = CASE WHEN days_left IS NULL THEN NULL ELSE GREATEST(days_left-1,0) END WHERE id=$1", params![first_id]).await?;
            Ok(ActionResult::reply(format!("{}, taken. Logged.", first.string("name"))).with_undo(json!({ "inserted": row.map(|r| r.int("id")).unwrap_or_default(), "medId": first_id })))
        })
        .undo(|p, ctx| async move {
            if truthy(&p["inserted"]) {
                ctx.db.query("DELETE FROM medication_logs WHERE id=$1 AND medication_id IN (SELECT id FROM medications WHERE user_id=$2)", params![&p["inserted"], ctx.user.id]).await?;
                ctx.db.query("UPDATE medications SET days_left = CASE WHEN days_left IS NULL THEN NULL ELSE days_left+1 END WHERE id=$1 AND user_id=$2", params![&p["medId"], ctx.user.id]).await?;
            }
            for id in p["logs"].as_array().cloned().unwrap_or_default() {
                ctx.db.query("UPDATE medication_logs SET status='pending', taken_at=NULL WHERE id=$1 AND medication_id IN (SELECT id FROM medications WHERE user_id=$2)", params![&id, ctx.user.id]).await?;
            }
            Ok("Taken back. That dose is open again.".to_string())
        })
}

/// Taken or Skip from a button. Tapping Taken on both the app notification and Telegram counts the dose once.
/// status: "taken" | "skipped". The TypeScript returned whether the dose was found; see [`resolve_log_checked`].
pub async fn resolve_log(db: &Db, user_id: i64, log_id: i64, status: &str) -> Result<()> {
    resolve_log_checked(db, user_id, log_id, status).await.map(|_| ())
}

/// `resolveLog` with its boolean: true when the dose is (now or already) marked that way, false when it's gone.
pub async fn resolve_log_checked(db: &Db, user_id: i64, log_id: i64, status: &str) -> Result<bool> {
    let r = db
        .query(
            "UPDATE medication_logs SET status=$3, taken_at=CASE WHEN $3='taken' THEN now() END\n     WHERE id=$1 AND status <> $3 AND medication_id IN (SELECT id FROM medications WHERE user_id=$2) RETURNING medication_id",
            params![log_id, user_id, status],
        )
        .await?;
    if let (Some(r0), "taken") = (r.first(), status) {
        db.query("UPDATE medications SET days_left = CASE WHEN days_left IS NULL THEN NULL ELSE GREATEST(days_left-1,0) END WHERE id=$1", params![r0.int("medication_id")]).await?;
    }
    if !r.is_empty() {
        return Ok(true);
    }
    // Already marked that way: still a yes, just nothing more to count.
    Ok(db.one("SELECT 1 FROM medication_logs WHERE id=$1 AND medication_id IN (SELECT id FROM medications WHERE user_id=$2)", params![log_id, user_id]).await?.is_some())
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    on_job("med_slot", |job, deps| async move {
        let Some(user) = deps.get_user(job.user_id.unwrap_or_default()).await else { return Ok(()) };
        let med = deps.db.one("SELECT id, name, dose, active, days_left FROM medications WHERE id=$1", params![&job.payload["medId"]]).await?;
        let Some(med) = med.filter(|m| m.flag("active")) else { return Ok(()) };
        // The dose belongs to the time it was due, even when the server was down and this runs late.
        let due = job.run_at;
        let late = job.late_ms.unwrap_or(0) > 30 * 60_000;
        let log_row = deps.db.one("INSERT INTO medication_logs (medication_id, scheduled_for) VALUES ($1, $2) RETURNING id", params![med.int("id"), due]).await?;
        let log_id = log_row.map(|r| r.int("id")).unwrap_or_default();
        let kb = vec![Button::new("Taken", format!("med:taken:{log_id}")), Button::new("Skip", format!("med:skip:{log_id}"))];
        let low = match med.i64("days_left") {
            Some(n) if n <= 3 => format!(" About {n} day{} of supply left, time to refill.", days_left_word(n)),
            _ => String::new(),
        };
        let dose = med.str("dose").filter(|d| !d.is_empty()).map(|d| format!(", {d}")).unwrap_or_default();
        let what = format!("{}{dose}", med.string("name"));
        let text = if late {
            format!("{what} was due at {}. I'm late with this one; tap Taken if you've had it.{low}", fmt(due, &user.tz, false))
        } else {
            format!("Time for {what}.{low}")
        };
        let ok = push(&deps, &user, "medication", &text, PushOpts { exempt: true, buttons: Some(kb), now: None }).await?;
        // Not delivered: the follow-up comes in ten minutes instead of ninety, and doubles as the retry.
        schedule(
            &deps.db,
            NewJob {
                user_id: Some(user.id),
                kind: "med_nudge".into(),
                payload: Some(json!({ "logId": log_id })),
                run_at: Some(from_ms(now_ms() + (if ok { 90 } else { 10 }) * 60_000)),
                cron: None,
                tz: None,
            },
        )
        .await?;
        Ok(())
    });

    on_job("med_nudge", |job, deps| async move {
        let Some(user) = deps.get_user(job.user_id.unwrap_or_default()).await else { return Ok(()) };
        let l = deps.db.one("SELECT l.id, l.status, m.name FROM medication_logs l JOIN medications m ON m.id=l.medication_id WHERE l.id=$1", params![&job.payload["logId"]]).await?;
        let Some(l) = l.filter(|l| l.str("status").as_deref() == Some("pending")) else { return Ok(()) };
        let id = l.int("id");
        push(
            &deps,
            &user,
            "medication",
            &format!("Did you take {}? I haven't heard back.", l.string("name")),
            PushOpts { exempt: true, buttons: Some(vec![Button::new("Taken", format!("med:taken:{id}")), Button::new("Skip", format!("med:skip:{id}"))]), now: None },
        )
        .await?;
        Ok(())
    });

    crate::policy::registry::register(vec![add_action(), list_action(), remove_action(), taken_action()]);

    /* Plain med words only: "took my time" or "took my kids to school" never land here, and "took my pill" stays with the cycle log. */
    add_rules(vec![
        rule(js_re!(r"^(?:i(?:'ve| have)?\s+)?(?:just\s+)?(?:took|taken|had)\s+(?:my|the)\s+(?:(?:morning|evening|night|bedtime|afternoon)\s+)?(?:meds|medication|medicine|tablets)\b[.!]*$", "i"), |_| Some(Intent::bare("medication.taken"))),
        rule(js_re!(r"^(?:meds|medication|medicine|tablets)\s+(?:taken|done)[.!]*$", "i"), |_| Some(Intent::bare("medication.taken"))),
        rule(js_re!(r"^(?:i(?:'ve| have)?\s+)?(?:just\s+)?(?:took|taken)\s+(?:my\s+)?([a-z][\w -]{1,40}?)\s+(?:dose|tablets?)[.!]*$", "i"), |m| Some(Intent::new("medication.taken", obj! { "match" => m.s(1) }))),
    ]);
    add_examples("medication.taken", &["took my meds", "took my metformin dose", "meds taken"]);
    /* "I take vitamin D at 8am and 8pm" (also what the onboarding button sends): the name, then the times. */
    add_rules(vec![rule(
        js_re!(r"^i (?:take|need to take|have to take)\s+(?:my\s+)?([a-z][\w' .-]{1,40}?)(?:,?\s+(\d+\s*(?:mg|ml|tablets?|pills?|caps?(?:ules)?|drops?|iu|mcg)))?\s+(?:at|every day at|daily at)\s+(.{2,60})$", "i"),
        |m| {
            let times: Vec<String> = js_re!(r"\s*(?:,|and|&)\s*")
                .split(m.str(3))
                .iter()
                .map(|t| js_trim(t).to_string())
                .filter(|t| js_re!(r"^\d{1,2}(?::\d{2})?\s*(?:am|pm)?$|^(?:noon|midnight)$", "i").test(t))
                .collect();
            if times.is_empty() {
                return None;
            }
            Some(Intent::new("medication.add", obj! { "name" => js_trim(m.str(1)), "times" => times, "dose" => m.get(2).filter(|d| !d.is_empty()).map(|d| js_trim(d).to_string()) }))
        },
    )]);
    add_examples("medication.add", &["I take vitamin D at 8am and 8pm"]);
}
