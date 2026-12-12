//! Port of `lifeline-ts/src/modules/features/safety/legacy.ts` (261 lines of TypeScript).
//!
//! "If something happens to me": messages and where-to-find-things notes the person writes for chosen
//! people, sent only after a long silence. The highest-risk feature, so it is slow and explicit:
//!  - setup is tier 2, and the yes lists exactly who receives what; new messages wait for another yes
//!  - the window is at least 14 days of no messages at all
//!  - then three pings two days apart, then a final 72 hours, and only then anything is sent
//!  - any message from the person, at any point, resets everything (the sweep reads the messages table)
//!  - passwords, seed phrases and private keys are refused, never stored
//!
//! Never in the brief; "legacy status" says where it stands when asked.

use super::shared::{email_re, find_member, first, fmt_in, full_name, js_number_of, keep_ending, looks_secret, secret_refusal, trim_end_js};
use crate::base::email::{can_email, send_email, EmailOpts};
use crate::base::plugins::{add_capability, add_cues, add_examples, add_rules, add_schema, add_system_job, ButtonReply, Card};
use crate::base::scheduler::{on_job, push, PushOpts, SchedulerDeps};
use crate::base::time::in_quiet_hours;
use crate::policy::registry::register as register_actions;
use crate::prelude::*;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

pub const MIN_DAYS: i64 = 14;
const PING_GAP_H: i64 = 48;
const FINAL_WAIT_H: i64 = 72;
const H: i64 = 3_600_000;

#[derive(Debug, Clone)]
pub struct Plan {
    pub user_id: i64,
    pub window_days: i64,
    pub status: String,
    pub stage: i64,
    pub stage_at: Option<DateTime<Utc>>,
    pub ping_msg_id: Option<i64>,
    pub alive_at: Option<DateTime<Utc>>,
    pub released_at: Option<DateTime<Utc>>,
    /// The row as node-pg gave it (what an undo payload holds).
    pub row: Value,
}

fn plan_of(r: &Row) -> Plan {
    Plan {
        user_id: r.int("user_id"),
        window_days: r.int("window_days"),
        status: r.string("status"),
        stage: r.int("stage"),
        stage_at: r.time("stage_at"),
        ping_msg_id: r.i64("ping_msg_id"),
        alive_at: r.time("alive_at"),
        released_at: r.time("released_at"),
        row: r.to_json(),
    }
}

#[derive(Debug, Clone)]
struct Item {
    id: i64,
    kind: String,
    /// "email" | "user"
    to_kind: String,
    to_target: String,
    to_label: String,
    body: String,
    confirmed: bool,
    row: Value,
}

fn item_of(r: &Row) -> Item {
    Item {
        id: r.int("id"),
        kind: r.string("kind"),
        to_kind: r.string("to_kind"),
        to_target: r.string("to_target"),
        to_label: r.string("to_label"),
        body: r.string("body"),
        confirmed: r.flag("confirmed"),
        row: r.to_json(),
    }
}

async fn plan(db: &Db, user_id: i64) -> Result<Option<Plan>> {
    Ok(db.one("SELECT * FROM safety_legacy WHERE user_id=$1", params![user_id]).await?.as_ref().map(plan_of))
}
async fn items(db: &Db, user_id: i64) -> Result<Vec<Item>> {
    Ok(db.query("SELECT * FROM safety_legacy_items WHERE user_id=$1 AND sent_at IS NULL ORDER BY id", params![user_id]).await?.iter().map(item_of).collect())
}
fn day(d: DateTime<Utc>, tz: &str) -> String {
    fmt_in(d, tz, "%a %-d %b")
}
fn preview(s: &str) -> String {
    if js_len(s) > 70 { format!("{}...", trim_end_js(&js_slice(s, 0, Some(67)))) } else { s.to_string() }
}
fn on_status(status: &str) -> bool {
    ["on", "paused"].contains(&status)
}

/// `[...new Set(items)]`
fn dedupe(items: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for i in items {
        if !out.contains(&i) {
            out.push(i);
        }
    }
    out
}

fn legacy_add() -> Action {
    Action::new("legacy.add", 1, r#"Add to the person's 'if something happens to me' plan: a message or a where-to-find-things note ('kind' message or note) for one person ('to': an email address or the name of someone in lifeline). Nothing is sent now. Never passwords, seed phrases or private keys."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"to":{"type":"string","minLength":2},"text":{"type":"string","minLength":2},"kind":{"type":"string","enum":["message","note"]}},"required":["to","text"]}"#)
        .run(|args, ctx| async move {
            let text = args.get("text").and_then(Value::as_str).unwrap_or("").to_string();
            if let Some(secret) = looks_secret(&text) {
                return Ok(ActionResult::reply(secret_refusal(&secret)));
            }
            let to_raw = args.get("to").and_then(Value::as_str).unwrap_or("");
            let to = js_re!(r"[:,.]+$").replace(&js_re!(r"^@").replace(js_trim(to_raw), ""), "");
            let (t_kind, t_id, t_label) = if email_re().test(&to) {
                ("email", to.to_lowercase(), to.to_lowercase())
            } else {
                let m = find_member(&ctx.db, &ctx.user, &to).await?;
                if m.many {
                    bail!("More than one person in lifeline is called {to}. Say their full name, or use an email address.");
                }
                let Some(found) = m.found else {
                    bail!("I can't find {to} in lifeline. Use their email address instead, like \"legacy message for {}@example.com: ...\".", to.to_lowercase().split(' ').next().unwrap_or(""));
                };
                ("user", found.id.to_string(), found.name.clone().unwrap_or(to.clone()))
            };
            let kind = match args.get("kind").and_then(Value::as_str) {
                Some(k) => k.to_string(),
                None => (if js_re!(r"\b(?:where|find|kept|stored|located|is in|are in|folder|drawer|safe|lawyer|will|deed|documents?)\b", "i").test(&text) { "note" } else { "message" }).to_string(),
            };
            let body = js_slice(&keep_ending(&text, ctx.source_message.as_deref()), 0, Some(4000));
            let row_id = ctx
                .db
                .one("INSERT INTO safety_legacy_items (user_id, kind, to_kind, to_target, to_label, body) VALUES ($1,$2,$3,$4,$5,$6) RETURNING id", params![ctx.user.id, kind, t_kind, t_id, t_label.clone(), body])
                .await?
                .map(|r| r.int("id"))
                .unwrap_or_default();
            let p = plan(&ctx.db, ctx.user.id).await?;
            let on = p.as_ref().is_some_and(|p| on_status(&p.status));
            Ok(ActionResult::reply(format!(
                "Kept for {t_label}. Nothing is sent now. {}",
                if on {
                    "Say \"turn on my legacy plan\" again to include it; until you do, it stays a draft.".to_string()
                } else {
                    format!("When you're ready, say \"turn on my legacy plan after 30 days\" (at least {MIN_DAYS}) and I'll show you exactly who gets what before it starts.")
                }
            ))
            .with_undo(json!({ "id": row_id })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM safety_legacy_items WHERE id=$1 AND user_id=$2", params![p.get("id").cloned().unwrap_or(Value::Null), ctx.user.id]).await?;
            Ok("Taken out of your legacy plan.".to_string())
        })
}

/// The TypeScript kept the echo (and the item ids the yes covers) on the args object itself, in a WeakMap and in
/// `args.ids`. The Rust `needs` can't change its arguments, so both are kept here, per person, with the arguments
/// they were built for, until the run uses them.
struct Shown {
    args: Value,
    ids: Vec<i64>,
    echo: String,
}
static ECHOES: LazyLock<Mutex<HashMap<i64, Shown>>> = LazyLock::new(Default::default);

/// The echo for turning it on is built before the yes, from what's in the plan right now.
async fn on_echo(db: &Db, user: &User, days: f64) -> Result<Option<String>> {
    let list = items(db, user.id).await?;
    if list.is_empty() {
        return Ok(None);
    }
    let lines: Vec<String> = list
        .iter()
        .map(|i| {
            format!(
                "- {}{}: {}, \"{}\"",
                i.to_label,
                if i.to_kind == "email" { " (by email)" } else { " (in lifeline)" },
                if i.kind == "note" { "a note" } else { "a message" },
                preview(&i.body)
            )
        })
        .collect();
    Ok(Some(format!(
        "This turns on your legacy plan. If you send me nothing at all for {} days, I'll ask you three times over four days, then wait 72 more hours. Only if every one goes unanswered, I send:\n{}\n\nAny message from you, at any point, resets it.",
        js_num_str(days),
        lines.join("\n")
    )))
}

fn days_arg(args: &Value) -> Option<f64> {
    args.get("days").and_then(Value::as_f64)
}

fn legacy_on() -> Action {
    Action::new("legacy.on", 2, r#"Turn on the person's 'if something happens to me' plan with an inactivity window in days (at least 14). Shows exactly who receives what before the yes."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"days":{"type":"integer","minimum":1,"maximum":365},"ids":{"type":"array","items":{"type":"number"}}}}"#)
        .needs(|args, ctx| async move {
            let list = items(&ctx.db, ctx.user.id).await?;
            if list.is_empty() {
                return Ok(Some(Ask::new("message", "There's nothing in your legacy plan yet. Who is the first message for, and what does it say? Like \"legacy message for ada@example.com: ...\".")));
            }
            if days_arg(&args).is_some_and(|d| d < MIN_DAYS as f64) {
                return Ok(Some(Ask::new("days", format!("The shortest window is {MIN_DAYS} days, so a holiday or a hard week never sets it off. How many days?"))));
            }
            // The yes covers exactly what was shown: these items, this window. Kept with the pending action.
            let ids: Vec<i64> = list.iter().map(|i| i.id).collect();
            let echo = on_echo(&ctx.db, &ctx.user, days_arg(&args).unwrap_or(30.0)).await?.unwrap_or_default();
            ECHOES.lock().unwrap_or_else(|e| e.into_inner()).insert(ctx.user.id, Shown { args: args.clone(), ids, echo });
            Ok(None)
        })
        .fill(|need, answer, _args, _ctx| {
            if need != "days" {
                return None;
            }
            let n = js_re!(r"\d+").exec(answer).map(|m| js_number(m.full())).unwrap_or(f64::NAN);
            if n >= MIN_DAYS as f64 { Some(obj! { "days" => num(n) }) } else { None }
        })
        .echo(|a, ctx| {
            let shown = ECHOES.lock().unwrap_or_else(|e| e.into_inner());
            match shown.get(&ctx.user.id) {
                Some(s) if &s.args == a => s.echo.clone(),
                _ => format!("This turns on your legacy plan with a {}-day window. Say \"legacy status\" first to see who gets what.", js_num_str(days_arg(a).unwrap_or(30.0))),
            }
        })
        .run(|args, ctx| async move {
            let days = (MIN_DAYS as f64).max(days_arg(&args).unwrap_or(30.0));
            let list = items(&ctx.db, ctx.user.id).await?;
            if list.is_empty() {
                return Ok(ActionResult::reply("There's nothing in your legacy plan to send, so I haven't turned it on."));
            }
            let shown = {
                let mut g = ECHOES.lock().unwrap_or_else(|e| e.into_inner());
                match g.get(&ctx.user.id) {
                    Some(s) if s.args == args => g.remove(&ctx.user.id).map(|s| s.ids),
                    _ => None,
                }
            };
            let ids: Value = match args.get("ids") {
                Some(v) if !v.is_null() => v.clone(),
                _ => json!(shown.unwrap_or_else(|| list.iter().map(|i| i.id).collect())),
            };
            ctx.db.query("UPDATE safety_legacy_items SET confirmed=true WHERE user_id=$1 AND sent_at IS NULL AND id = ANY($2::int[])", params![ctx.user.id, ids]).await?;
            ctx.db
                .query(
                    "INSERT INTO safety_legacy (user_id, window_days, status, stage, alive_at, updated_at) VALUES ($1,$2,'on',0,$3,$3)\n      ON CONFLICT (user_id) DO UPDATE SET window_days=$2, status='on', stage=0, stage_at=NULL, ping_msg_id=NULL, alive_at=$3, released_at=NULL, updated_at=$3",
                    params![ctx.user.id, days, ctx.now],
                )
                .await?;
            Ok(ActionResult::reply(format!(
                "Your legacy plan is on. If I hear nothing from you for {} days, I'll start checking in here first. Say \"pause my legacy plan\" before a long trip, or \"legacy status\" any time.",
                js_num_str(days)
            )))
        })
}

fn legacy_pause() -> Action {
    Action::new("legacy.pause", 1, r#"Pause the 'if something happens to me' plan (nothing is checked or sent until resumed), or resume it with resume=true."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"resume":{"type":"boolean"}}}"#)
        .run(|args, ctx| async move {
            let p = plan(&ctx.db, ctx.user.id).await?;
            let Some(p) = p.filter(|p| on_status(&p.status)) else { return Ok(ActionResult::reply("Your legacy plan isn't on, so there's nothing to pause.")) };
            let resume = args.get("resume").is_some_and(truthy);
            ctx.db
                .query("UPDATE safety_legacy SET status=$2, stage=0, stage_at=NULL, ping_msg_id=NULL, alive_at=$3, updated_at=$3 WHERE user_id=$1", params![ctx.user.id, if resume { "on" } else { "paused" }, ctx.now])
                .await?;
            Ok(if resume {
                ActionResult::reply(format!("Your legacy plan is back on, counting {} days from now.", p.window_days))
            } else {
                ActionResult::reply("Your legacy plan is paused. Nothing is checked or sent until you say \"resume my legacy plan\".").with_undo(json!({}))
            })
        })
        .undo(|_p, ctx| async move {
            ctx.db.query("UPDATE safety_legacy SET status='on', alive_at=$2 WHERE user_id=$1", params![ctx.user.id, ctx.now]).await?;
            Ok("Back on.".to_string())
        })
}

fn legacy_cancel() -> Action {
    Action::new("legacy.cancel", 1, r#"Cancel the 'if something happens to me' plan and delete every message and note in it."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .run(|_a, ctx| async move {
            let p = plan(&ctx.db, ctx.user.id).await?;
            let list: Vec<Item> = ctx.db.query("SELECT * FROM safety_legacy_items WHERE user_id=$1", params![ctx.user.id]).await?.iter().map(item_of).collect();
            if p.is_none() && list.is_empty() {
                return Ok(ActionResult::reply("You don't have a legacy plan."));
            }
            ctx.db.query("DELETE FROM safety_legacy_items WHERE user_id=$1", params![ctx.user.id]).await?;
            ctx.db.query("DELETE FROM safety_legacy WHERE user_id=$1", params![ctx.user.id]).await?;
            let what = if list.len() == 1 { "its message is".to_string() } else { format!("all {} messages and notes are", list.len()) };
            Ok(ActionResult::reply(format!("Your legacy plan is cancelled, and {what} deleted."))
                .with_undo(json!({ "plan": p.map(|p| p.row).unwrap_or(Value::Null), "items": list.iter().map(|i| i.row.clone()).collect::<Vec<_>>() })))
        })
        .undo(|pl, ctx| async move {
            for i in pl.get("items").and_then(Value::as_array).cloned().unwrap_or_default() {
                let g = |k: &str| i.get(k).cloned().unwrap_or(Value::Null);
                ctx.db
                    .query(
                        "INSERT INTO safety_legacy_items (user_id, kind, to_kind, to_target, to_label, body, confirmed, sent_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8)",
                        params![ctx.user.id, g("kind"), g("to_kind"), g("to_target"), g("to_label"), g("body"), g("confirmed"), g("sent_at")],
                    )
                    .await?;
            }
            let p = pl.get("plan").cloned().unwrap_or(Value::Null);
            if truthy(&p) {
                let g = |k: &str| p.get(k).cloned().unwrap_or(Value::Null);
                ctx.db.query("INSERT INTO safety_legacy (user_id, window_days, status, alive_at) VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING", params![ctx.user.id, g("window_days"), g("status"), ctx.now]).await?;
            }
            Ok("Your legacy plan is back as it was.".to_string())
        })
}

fn legacy_status() -> Action {
    Action::new("legacy.status", 1, r#"Say where the person's 'if something happens to me' plan stands: on, paused or off, the next check date, and who it's for."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#).run(|_a, ctx| async move {
        let p = plan(&ctx.db, ctx.user.id).await?;
        let list = items(&ctx.db, ctx.user.id).await?;
        let who = dedupe(list.iter().map(|i| i.to_label.clone()));
        let for_who = if who.is_empty() {
            String::new()
        } else {
            format!(" {} {}, for {}.", list.len(), if list.len() == 1 { "message" } else { "messages and notes" }, who.join(", "))
        };
        let drafts = list.iter().filter(|i| !i.confirmed).count();
        let draft_line = if drafts > 0 && p.as_ref().is_some_and(|p| p.status == "on") {
            format!(" {drafts} new {} still drafts; say \"turn on my legacy plan\" to include them.", if drafts == 1 { "one is" } else { "ones are" })
        } else {
            String::new()
        };
        let p = match p {
            Some(p) if p.status != "off" => p,
            _ => {
                return Ok(ActionResult::reply(format!(
                    "Legacy plan: off.{for_who}{}",
                    if list.is_empty() { "" } else { " Say \"turn on my legacy plan after 30 days\" when you're ready." }
                )))
            }
        };
        if p.status == "paused" {
            return Ok(ActionResult::reply(format!("Legacy plan: paused.{for_who} Say \"resume my legacy plan\" to turn it back on.")));
        }
        if p.status == "released" {
            return Ok(ActionResult::reply(format!(
                "Legacy plan: sent on {}. Say \"cancel my legacy plan\" to clear it, or add new messages to start again.",
                day(p.released_at.unwrap_or(ctx.now), &ctx.user.tz)
            )));
        }
        let last = last_active(&ctx.db, &p).await?;
        let next = from_ms(last.timestamp_millis() + p.window_days * 86_400_000);
        Ok(ActionResult::reply(format!("Legacy plan: on, next check by {} if I don't hear from you.{for_who}{draft_line}", day(next, &ctx.user.tz))))
    })
}

/* ---------------- the sweep ---------------- */

/// The last sign of life: a message, or a tap on any button (the core keeps prefs.lastTap).
async fn last_active(db: &Db, p: &Plan) -> Result<DateTime<Utc>> {
    let m = db
        .one("SELECT (SELECT max(created_at)::text FROM messages WHERE user_id=$1 AND role='user') AS at, (SELECT prefs->>'lastTap' FROM users WHERE id=$1) AS tap", params![p.user_id])
        .await?;
    let alive = p.alive_at.map(|d| d.timestamp_millis()).unwrap_or(0) as f64;
    let at = m.as_ref().and_then(|m| m.str("at")).filter(|s| !s.is_empty()).map(|s| parse_js_date(&s).map(|d| d.timestamp_millis() as f64).unwrap_or(f64::NAN)).unwrap_or(0.0);
    let tap = m.as_ref().and_then(|m| m.str("tap")).map(|s| js_number(&s)).unwrap_or(0.0);
    let tap = if tap.is_nan() || tap == 0.0 { 0.0 } else { tap };
    // Math.max: NaN anywhere makes the whole thing NaN (an invalid date); a Postgres timestamp always parses.
    let ms = if at.is_nan() { f64::NAN } else { alive.max(at).max(tap) };
    Ok(from_ms(if ms.is_nan() { 0 } else { ms.trunc() as i64 }))
}

/// One plan, one step. Exported for tests.
pub async fn sweep_one(deps: &SchedulerDeps, p: &Plan, now: DateTime<Utc>) -> Result<()> {
    let db = &deps.db;
    let Some(user) = deps.get_user(p.user_id).await else { return Ok(()) };
    // Any message since the first ping: everything resets.
    if p.stage > 0 {
        let newer = db.one("SELECT 1 FROM messages WHERE user_id=$1 AND role='user' AND id > $2 LIMIT 1", params![p.user_id, p.ping_msg_id.unwrap_or(0)]).await?;
        let last_tap = match user.pref("lastTap") {
            Value::Null => 0.0,
            v => js_number_of(v),
        };
        let tapped = p.stage_at.is_some_and(|s| last_tap > s.timestamp_millis() as f64);
        if newer.is_some() || tapped {
            db.query("UPDATE safety_legacy SET stage=0, stage_at=NULL, ping_msg_id=NULL, alive_at=$2 WHERE user_id=$1", params![p.user_id, now]).await?;
            return Ok(());
        }
    }
    let since = p.stage_at.map(|s| (now - s).num_milliseconds()).unwrap_or(0);
    let buttons = vec![Button::new("I'm here", "sf:lg:here")];
    let set = |stage: i64| async move { db.query("UPDATE safety_legacy SET stage=$2, stage_at=$3 WHERE user_id=$1", params![p.user_id, stage, now]).await.map(|_| ()) };
    // Check-ins wait for the person's waking hours, and a stage only moves on once its message actually reached them.
    let night = in_quiet_hours(now, &user.tz, user.quiet_start, user.quiet_end);
    let ask = |text: String| {
        let (user, buttons) = (user.clone(), buttons.clone());
        async move { push(deps, &user, "safety_legacy", &text, PushOpts { exempt: true, buttons: Some(buttons), now: Some(now) }).await }
    };
    if p.stage == 0 {
        let last = last_active(db, p).await?;
        if (now - last).num_milliseconds() < p.window_days * 86_400_000 || night {
            return Ok(());
        }
        let mid = db.one("SELECT max(id) AS id FROM messages WHERE user_id=$1 AND role='user'", params![p.user_id]).await?;
        if !ask(format!("It's been {} days since I heard from you. Tap I'm here, or send me anything, and your \"if something happens to me\" plan stays on hold. If I don't hear back, I'll ask twice more over the next few days before anything is sent.", p.window_days)).await? {
            return Ok(());
        }
        db.query("UPDATE safety_legacy SET stage=1, stage_at=$2, ping_msg_id=$3 WHERE user_id=$1", params![p.user_id, now, mid.and_then(|r| r.i64("id")).unwrap_or(0)]).await?;
    } else if p.stage == 1 && since >= PING_GAP_H * H && !night {
        if ask("Checking in again. Tap I'm here or send any message. Nothing is sent while you answer.".to_string()).await? {
            set(2).await?;
        }
    } else if p.stage == 2 && since >= PING_GAP_H * H && !night {
        let who = dedupe(items(db, p.user_id).await?.iter().filter(|i| i.confirmed).map(|i| first(Some(&i.to_label))));
        let for_who = if who.is_empty() { String::new() } else { format!(" for {}", who.join(", ")) };
        if ask(format!("Last check. If I don't hear from you in the next 3 days, I'll send the messages you wrote{for_who}. Tap I'm here or send anything to stop that.")).await? {
            set(3).await?;
        }
    } else if p.stage == 3 && since >= FINAL_WAIT_H * H {
        release(deps, &user, p, now).await?;
    }
    Ok(())
}

async fn release(deps: &SchedulerDeps, user: &User, p: &Plan, now: DateTime<Utc>) -> Result<()> {
    let db = &deps.db;
    db.query("UPDATE safety_legacy SET status='released', stage=4, released_at=$2 WHERE user_id=$1", params![user.id, now]).await?;
    let days = js_round((now - last_active(db, p).await?).num_milliseconds() as f64 / 86_400_000.0);
    let name = full_name(user.name.as_deref());
    let f = first(user.name.as_deref());
    let intro = format!(
        "{name} wrote this in lifeline, to reach you if they stopped answering for a long time. They haven't replied for {} days, despite several check-ins. That might mean something has happened, or only that they've been away.",
        js_num_str(days)
    );
    for i in items(db, user.id).await?.into_iter().filter(|x| x.confirmed) {
        let attempt: Result<bool> = async {
            let text = format!("{intro}\n\n{}\n\n{}", if i.kind == "note" { format!("Where to find things, from {f}:") } else { format!("{f}'s message for you:") }, i.body);
            if i.to_kind == "email" {
                Ok(can_email() && send_email(&i.to_target, &format!("A message from {name}"), &text, EmailOpts::default()).await)
            } else {
                let n = js_number(&i.to_target);
                match deps.get_user(if n.is_finite() { n as i64 } else { 0 }).await {
                    Some(u) => Ok(deps.send(&u, Reply::text(text)).await),
                    None => Ok(false),
                }
            }
        }
        .await;
        let ok = match attempt {
            Ok(ok) => ok,
            Err(e) => {
                warn!(err = %e, item = i.id, "legacy send failed");
                false
            }
        };
        if ok {
            db.query("UPDATE safety_legacy_items SET sent_at=$2 WHERE id=$1", params![i.id, now]).await?;
        }
    }
    Ok(())
}

pub async fn legacy_button(db: &Db, user: &User, verb: &str, now: DateTime<Utc>) -> Result<ButtonReply> {
    if verb != "here" {
        return Ok(ButtonReply::text("That button doesn't do anything any more."));
    }
    let r = db.query("UPDATE safety_legacy SET stage=0, stage_at=NULL, ping_msg_id=NULL, alive_at=$2 WHERE user_id=$1 AND status='on' RETURNING user_id", params![user.id, now]).await?;
    Ok(ButtonReply::text(if !r.is_empty() { "Thank you. Everything's reset, and your plan stays on hold." } else { "Thanks. Your legacy plan isn't running, so there's nothing to reset." }))
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    add_schema("CREATE TABLE IF NOT EXISTS safety_legacy (user_id INT PRIMARY KEY REFERENCES users(id), window_days INT NOT NULL DEFAULT 30, status TEXT NOT NULL DEFAULT 'off', stage INT NOT NULL DEFAULT 0, stage_at TIMESTAMPTZ, ping_msg_id INT, alive_at TIMESTAMPTZ DEFAULT now(), released_at TIMESTAMPTZ, updated_at TIMESTAMPTZ DEFAULT now())");
    add_schema("CREATE TABLE IF NOT EXISTS safety_legacy_items (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), kind TEXT NOT NULL DEFAULT 'message', to_kind TEXT NOT NULL, to_target TEXT NOT NULL, to_label TEXT NOT NULL, body TEXT NOT NULL, confirmed BOOLEAN NOT NULL DEFAULT false, sent_at TIMESTAMPTZ, created_at TIMESTAMPTZ DEFAULT now())");

    register_actions(vec![legacy_add(), legacy_on(), legacy_pause(), legacy_cancel(), legacy_status()]);

    add_system_job("safety_legacy_sweep", "37 * * * *");
    on_job("safety_legacy_sweep", |job, deps| async move {
        let now = from_ms(now_ms().max(job.run_at.timestamp_millis()));
        for p in deps.db.query("SELECT * FROM safety_legacy WHERE status='on'", params![]).await?.iter().map(plan_of) {
            if let Err(e) = sweep_one(&deps, &p, now).await {
                warn!(err = %e, user = p.user_id, "legacy sweep failed");
            }
        }
        Ok(())
    });

    add_rules(vec![
        rule(js_re!(r"^(?:if something happens to me|if anything happens to me|legacy(?: message| note)?)[,:]?\s+(?:(?:send|tell|give|for)\s+)?(?:a (?:message|note) (?:to|for)\s+)?(\S+@\S+|[\p{L}'-]+(?: [\p{L}'-]+)?)\s*[:,]\s*([\s\S]{2,})$", "iu"), |m| {
            Some(Intent::new("legacy.add", obj! { "to" => m.s(1), "text" => m.s(2) }))
        }),
        rule(js_re!(r"^(?:legacy )?(message|note) for (\S+@\S+|[\p{L}'-]+(?: [\p{L}'-]+)?) if something happens to me[:,]\s*([\s\S]{2,})$", "iu"), |m| {
            Some(Intent::new("legacy.add", obj! { "to" => m.s(2), "text" => m.s(3), "kind" => m.str(1).to_lowercase() }))
        }),
        rule(js_re!(r"^(?:turn on|start|activate|switch on) (?:my )?(?:legacy plan|dead ?man'?s switch|if something happens to me plan)(?: (?:after|with|at|for) (\d{1,3})(?: days?)?)?$", "i"), |m| {
            Some(Intent::new("legacy.on", match m.get(1).filter(|s| !s.is_empty()) {
                Some(d) => obj! { "days" => num(js_number(d)) },
                None => obj! {},
            }))
        }),
        rule(js_re!(r"^pause (?:my )?(?:legacy plan|dead ?man'?s switch)$", "i"), |_| Some(Intent::new("legacy.pause", obj! {}))),
        rule(js_re!(r"^(?:resume|unpause) (?:my )?(?:legacy plan|dead ?man'?s switch)$", "i"), |_| Some(Intent::new("legacy.pause", obj! { "resume" => true }))),
        rule(js_re!(r"^(?:cancel|delete|stop|turn off|forget) (?:my )?(?:legacy plan|dead ?man'?s switch)$", "i"), |_| Some(Intent::new("legacy.cancel", obj! {}))),
        rule(js_re!(r"^(?:legacy (?:plan )?status|my legacy plan|show my legacy plan|is my legacy plan on\??)$", "i"), |_| Some(Intent::new("legacy.status", obj! {}))),
    ]);
    add_examples("legacy.add", &["if something happens to me, tell ada@example.com: I love you, and the cat goes to Bisi", "legacy note for tunde@example.com: the deed is in the blue folder in my desk"]);
    add_examples("legacy.on", &["turn on my legacy plan after 30 days", "start my legacy plan"]);
    add_examples("legacy.pause", &["pause my legacy plan", "resume my legacy plan"]);
    add_examples("legacy.cancel", &["cancel my legacy plan"]);
    add_examples("legacy.status", &["legacy status", "is my legacy plan on"]);
    add_cues("legacy", &["if something happens to me", "if anything happens to me", "dead man", "legacy", "when i die", "after i'm gone", "digital legacy", "inactivity"]);
    add_capability(
        Card {
            key: "legacy_plan".into(),
            name: "If something happens to me".into(),
            cues: ["if something happens to me", "dead man's switch", "digital legacy", "legacy plan", "when i die"].map(String::from).to_vec(),
            what: "Write messages and where-to-find-things notes for the people you choose. They're sent only after a long silence you pick (at least 14 days), three check-ins and a final three-day wait. Any message from you resets it.".into(),
            say: ["if something happens to me, tell ada@example.com: …", "turn on my legacy plan after 30 days", "legacy status"].map(String::from).to_vec(),
            then: "You see exactly who gets what before it starts. I never keep passwords, seed phrases or keys; say where to find them instead.".into(),
            limits: None,
        },
        "Safety",
    );
}
