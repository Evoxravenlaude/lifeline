//! Port of `lifeline-ts/src/intent/thread.ts` (25 lines of TypeScript).
//!
//! Follow-up questions. When an action is missing one essential thing, the bot asks once and remembers what it
//! asked. The next message is read as the answer first, as a change of subject second.

use crate::policy::engine::THREAD_TTL_MS;
use crate::prelude::*;

pub fn skip() -> &'static crate::js::JsRegex { js_re!(r"^(?:skip|no idea|not sure|dunno|don'?t know|whenever|later|leave it|no dates?|none|nothing|n\/?a|doesn'?t matter|just (?:create|make|add) it|without)\b", "i") }

pub fn open_thread(user: &User, now: DateTime<Utc>) -> Option<Thread> {
    let t = user.prefs.get("thread")?;
    if !t.is_object() || !t.get("action").is_some_and(truthy) {
        return None;
    }
    let thread: Thread = serde_json::from_value(t.clone()).ok()?;
    if now.timestamp_millis() - thread.asked_at > THREAD_TTL_MS {
        return None;
    }
    Some(thread)
}

/// `prefs` with the thread set or removed, as `setThread` builds it.
fn with_thread(user: &User, thread: Option<&Thread>) -> Map<String, Value> {
    let mut prefs = user.prefs.clone();
    match thread {
        Some(t) => {
            prefs.insert("thread".into(), serde_json::to_value(t).unwrap_or(Value::Null));
        }
        None => {
            prefs.shift_remove("thread");
        }
    }
    prefs
}

/// Writes the thread to the database. The TypeScript also replaces `user.prefs` in memory; with a shared `&User`
/// that's the caller's job (or call [`set_thread_in`], which does both).
pub async fn set_thread(db: &Db, user: &User, thread: Option<&Thread>) -> Result<()> {
    let prefs = with_thread(user, thread);
    db.exec("UPDATE users SET prefs=$2 WHERE id=$1", params![user.id, P::json(&prefs)]).await?;
    Ok(())
}

/// `setThread(db, user, thread)` in full: `user.prefs` is replaced in memory, then written.
pub async fn set_thread_in(db: &Db, user: &mut User, thread: Option<&Thread>) -> Result<()> {
    let prefs = with_thread(user, thread);
    user.prefs = prefs.clone();
    db.exec("UPDATE users SET prefs=$2 WHERE id=$1", params![user.id, P::json(&prefs)]).await?;
    Ok(())
}
