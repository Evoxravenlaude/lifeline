//! Port of `lifeline-ts/src/policy/engine.ts` (160 lines of TypeScript).
//!
//! The policy gate. Rules live here in code, not in the prompt.
//!
//!  Tier 1  read-only or reversible  → runs now, returns an Undo button
//!  Tier 2  irreversible / money / third-party-visible → echoed, held pending, runs on exact confirm
//!  Tier 3  never → refused and logged
//!
//! Every proposal, confirmation, undo and refusal lands in audit_log with the
//! source message, so a returning user (or you, after an incident) can see
//! exactly which sentence produced which action.

use crate::base::humanize::{error_message, human_error};
use crate::base::redact::{redact, redact_json};
use crate::policy::registry::get_action;
use crate::prelude::*;

pub const CONFIRM_TTL_SEC: i64 = 10 * 60;
pub const THREAD_TTL_MS: i64 = 10 * 60_000;

fn field_words(k: &str) -> Option<&'static str> {
    Some(match k {
        "when" => "a time",
        "text" => "what to say",
        "title" => "a name",
        "destination" => "where to",
        "amount" => "an amount",
        "name" => "a name",
        "times" => "the times",
        "query" => "what to look for",
        "niche" => "a niche",
        "address" => "an address",
        "symbol" => "a coin",
        _ => return None,
    })
}

pub const UNDO_TTL_SEC: i64 = 5 * 60;

#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    Ran { reply: String, undo_id: Option<i64>, extra: Option<Attachment> },
    Pending { pending_id: i64, echo: String },
    Ask { reply: String, thread: Thread },
    Refused { reply: String },
    Error { reply: String },
}

pub async fn propose(ctx: &Ctx, action_name: &str, raw_args: Value) -> Result<Decision> {
    let Some(action) = get_action(action_name) else {
        return Ok(Decision::Error { reply: "I can't do that one yet. Ask \"what can you do\" to see what I can.".into() });
    };

    let args = match crate::policy::schema::check(&action.schema, &raw_args) {
        Ok(a) => a,
        Err(path) => {
            let field = if path.is_empty() { "that".to_string() } else { path };
            let words = field_words(&field).map(str::to_string).unwrap_or_else(|| format!("the {field}"));
            return Ok(Decision::Error { reply: format!("I'm missing {words} for that. Say it again with that in?") });
        }
    };

    if let Some(gate) = &action.gate
        && let Some(stop) = gate(args.clone(), ctx.clone()).await?
    {
        audit(ctx, action_name, action.tier, &args, "gated").await?;
        let mut att = stop.att;
        att.action = Some(action_name.to_string());
        return Ok(Decision::Ran { reply: stop.reply, undo_id: None, extra: Some(att) });
    }

    let mut args = args;
    if let Some(needs) = &action.needs
        && !ctx.skip_ask
    {
        let (settled, ask) = needs(args.clone(), ctx.clone()).await?;
        args = settled;
        if let Some(ask) = ask {
            let thread = Thread {
                action: action_name.to_string(),
                args: match &args {
                    Value::Object(m) => m.clone(),
                    _ => Map::new(),
                },
                need: ask.need,
                question: ask.question.clone(),
                asked_at: ctx.now.timestamp_millis(),
            };
            return Ok(Decision::Ask { reply: ask.question, thread });
        }
    }

    if action.tier == 3 {
        audit(ctx, action_name, 3, &args, "refused").await?;
        let first = action.description.split('.').next().unwrap_or("").to_lowercase();
        return Ok(Decision::Refused { reply: format!("That's one of the things I never do: {first}. It's logged, nothing happened.") });
    }

    if action.tier == 2 {
        let echo = match &action.echo {
            Some(e) => e(&args, ctx),
            None => format!("{action_name} {}", serde_json::to_string(&args)?),
        };
        let expires = from_ms(ctx.now.timestamp_millis() + CONFIRM_TTL_SEC * 1000);
        let row = ctx
            .db
            .one(
                "INSERT INTO pending_actions (user_id, action, args, echo, expires_at) VALUES ($1,$2,$3,$4,$5) RETURNING id",
                params![ctx.user.id, action_name, serde_json::to_string(&args)?, echo.as_str(), expires],
            )
            .await?;
        audit(ctx, action_name, 2, &args, "pending").await?;
        let pending_id = row.map(|r| r.int("id")).ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'id')"))?;
        return Ok(Decision::Pending { pending_id, echo });
    }

    run_now(ctx, action_name, 1, args).await
}

async fn run_now(ctx: &Ctx, action_name: &str, tier: Tier, args: Value) -> Result<Decision> {
    let action = get_action(action_name).ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'run')"))?;
    let result = match (action.run)(args.clone(), ctx.clone()).await {
        Ok(r) => r,
        Err(e) => {
            audit(ctx, action_name, tier, &args, &format!("error: {}", error_message(&e))).await?;
            return Ok(Decision::Error { reply: human_error(&e, Some(action_name)) });
        }
    };
    audit(ctx, action_name, tier, &args, "ran").await?;
    let mut undo_id: Option<i64> = None;
    if let (Some(u), Some(_)) = (&result.undo, &action.undo) {
        let row = ctx
            .db
            .one(
                "INSERT INTO undo_stack (user_id, action, undo_payload, expires_at) VALUES ($1,$2,$3,$4) RETURNING id",
                params![ctx.user.id, action_name, serde_json::to_string(&u.payload)?, from_ms(ctx.now.timestamp_millis() + UNDO_TTL_SEC * 1000)],
            )
            .await?;
        undo_id = Some(row.map(|r| r.int("id")).ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'id')"))?);
    }
    let mut extra = result.att;
    extra.action = Some(action_name.to_string());
    Ok(Decision::Ran { reply: result.reply, undo_id, extra: Some(extra) })
}

/// `typeof x === "string" ? JSON.parse(x) : x` for a json column.
fn parsed(v: Value) -> Result<Value> {
    match v {
        Value::String(s) => Ok(serde_json::from_str(&s)?),
        v => Ok(v),
    }
}

/// Confirm a pending Tier-2 action. Only an exact id for this user, not expired, not resolved.
pub async fn confirm_pending(ctx: &Ctx, pending_id: i64) -> Result<Decision> {
    let row = ctx
        .db
        .one("SELECT id, action, args, expires_at FROM pending_actions WHERE id=$1 AND user_id=$2 AND resolved IS NULL", params![pending_id, ctx.user.id])
        .await?;
    let Some(row) = row else {
        return Ok(Decision::Error { reply: "That one's already been handled, or it's not yours to confirm.".into() });
    };
    let id = row.int("id");
    if row.time("expires_at").is_none_or(|t| t < ctx.now) {
        ctx.db.query("UPDATE pending_actions SET resolved='expired' WHERE id=$1", params![id]).await?;
        return Ok(Decision::Error { reply: "That waited more than ten minutes, so I let it go. Ask again if you still want it.".into() });
    }
    // Claimed in one statement: a double tap, or a tap on the web plus "1" by text, runs it once, never twice.
    let won = ctx.db.query("UPDATE pending_actions SET resolved='confirmed' WHERE id=$1 AND resolved IS NULL RETURNING id", params![id]).await?;
    if won.is_empty() {
        return Ok(Decision::Error { reply: "That one's already been handled.".into() });
    }
    let args = parsed(row.get("args").to_json())?;
    run_now(ctx, &row.string("action"), 2, args).await
}

pub async fn cancel_pending(ctx: &Ctx, pending_id: i64) -> Result<String> {
    let r = ctx
        .db
        .query("UPDATE pending_actions SET resolved='cancelled' WHERE id=$1 AND user_id=$2 AND resolved IS NULL RETURNING id", params![pending_id, ctx.user.id])
        .await?;
    Ok(if !r.is_empty() { "Cancelled. Nothing happened." } else { "There's nothing waiting to cancel." }.into())
}

/// Latest unresolved pending action for a user (for "yes" typed as text).
pub async fn latest_pending(ctx: &Ctx) -> Result<Option<i64>> {
    let row = ctx
        .db
        .one("SELECT id FROM pending_actions WHERE user_id=$1 AND resolved IS NULL AND expires_at > $2 ORDER BY id DESC LIMIT 1", params![ctx.user.id, ctx.now])
        .await?;
    Ok(row.and_then(|r| r.i64("id")))
}

pub async fn undo(ctx: &Ctx, undo_id: i64) -> Result<String> {
    let row = ctx
        .db
        .one("SELECT id, action, undo_payload, expires_at FROM undo_stack WHERE id=$1 AND user_id=$2 AND used=false", params![undo_id, ctx.user.id])
        .await?;
    let Some(row) = row else { return Ok("There's nothing to undo.".into()) };
    if row.time("expires_at").is_none_or(|t| t < ctx.now) {
        return Ok("That's past the five-minute undo window. Tell me what to change and I'll do it the long way.".into());
    }
    let action_name = row.string("action");
    let Some(undo_fn) = get_action(&action_name).and_then(|a| a.undo.clone()) else {
        return Ok("That one can't be undone, but tell me what you want instead.".into());
    };
    let payload = parsed(row.get("undo_payload").to_json())?;
    let id = row.int("id");
    // Claimed first, in one statement, so two taps on Undo can't undo twice (adding a dose back twice, say).
    let won = ctx.db.query("UPDATE undo_stack SET used=true WHERE id=$1 AND used=false RETURNING id", params![id]).await?;
    if won.is_empty() {
        return Ok("That's already been undone.".into());
    }
    let msg = match undo_fn(payload.clone(), ctx.clone()).await {
        Ok(m) => m,
        Err(e) => {
            let _ = ctx.db.query("UPDATE undo_stack SET used=false WHERE id=$1", params![id]).await;
            return Err(e);
        }
    };
    audit(ctx, &action_name, 1, &payload, "undone").await?;
    Ok(msg)
}

async fn audit(ctx: &Ctx, action: &str, tier: Tier, args: &Value, outcome: &str) -> Result<()> {
    let args = if args.is_null() { json!({}) } else { args.clone() };
    ctx.db
        .query(
            "INSERT INTO audit_log (user_id, action, tier, args, outcome, source_message) VALUES ($1,$2,$3,$4,$5,$6)",
            params![
                ctx.user.id,
                action,
                tier as i64,
                serde_json::to_string(&redact_json(&args))?,
                outcome,
                ctx.source_message.as_deref().filter(|s| !s.is_empty()).map(redact)
            ],
        )
        .await?;
    Ok(())
}
