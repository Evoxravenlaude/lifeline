//! Port of `lifeline-ts/src/core/focus.ts` (35 lines of TypeScript).
//!
//! What the conversation is about right now, so "the second one", "that", "cancel it" and "6am instead" point at
//! something. A list lifeline just showed is remembered in order; the thing it just set is remembered as `last`.
//! Kept in prefs.focus for half an hour, then forgotten, because after that "the second one" means nothing.

use crate::prelude::*;

/// kind: "reminder" | "date"
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Thing { pub kind: String, pub id: i64 }
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Focus {
    #[serde(default, skip_serializing_if = "Option::is_none")] pub list: Option<Vec<Thing>>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub last: Option<Thing>,
    /// ms since epoch
    pub at: i64,
}
/// The fields to change (`Partial<Omit<Focus, "at">>`).
#[derive(Debug, Clone, Default)]
pub struct FocusPatch { pub list: Option<Vec<Thing>>, pub last: Option<Thing> }

const TTL_MS: f64 = 30.0 * 60_000.0;

pub fn focus_of(user: &User, now: DateTime<Utc>) -> Option<Focus> {
    let f = user.prefs.get("focus")?;
    if !truthy(f) {
        return None;
    }
    // `now - f.at < TTL_MS`: a missing or non-numeric `at` is NaN, and NaN < TTL is false.
    let at = match f.get("at")? {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => js_number(s),
        _ => return None,
    };
    if (now.timestamp_millis() as f64) - at >= TTL_MS || at.is_nan() {
        return None;
    }
    let list = f.get("list").and_then(|v| serde_json::from_value::<Vec<Thing>>(v.clone()).ok());
    let last = f.get("last").and_then(|v| serde_json::from_value::<Thing>(v.clone()).ok());
    Some(Focus { list, last, at: at as i64 })
}

fn next_focus(user: &User, patch: FocusPatch, now: DateTime<Utc>) -> Focus {
    let prev = focus_of(user, now).unwrap_or(Focus { at: now.timestamp_millis(), ..Default::default() });
    Focus {
        list: patch.list.or(prev.list),
        last: patch.last.or(prev.last),
        at: now.timestamp_millis(),
    }
}

async fn save_focus(db: &Db, user_id: i64, next: &Focus) {
    let _ = db
        .query(
            "UPDATE users SET prefs = prefs || jsonb_build_object('focus', $2::jsonb) WHERE id=$1",
            params![user_id, serde_json::to_string(next).unwrap_or_default()],
        )
        .await;
}

/// Saves the focus. The TypeScript also wrote it into `user.prefs` in memory; with a shared `&User` that half lives
/// in [`set_focus_mut`], for callers that hold the user mutably.
pub async fn set_focus(db: &Db, user: &User, patch: FocusPatch, now: DateTime<Utc>) -> Result<()> {
    let next = next_focus(user, patch, now);
    save_focus(db, user.id, &next).await;
    Ok(())
}

/// `setFocus` exactly as the TypeScript had it: `user.prefs = { ...user.prefs, focus: next }`, then saved.
pub async fn set_focus_mut(db: &Db, user: &mut User, patch: FocusPatch, now: DateTime<Utc>) -> Result<()> {
    let next = next_focus(user, patch, now);
    user.prefs.insert("focus".into(), serde_json::to_value(&next).unwrap_or(Value::Null));
    save_focus(db, user.id, &next).await;
    Ok(())
}

/// "the second one" → 2; "the last one" → the list's length. Null when it isn't an ordinal.
pub fn ordinal(word: &str, length: usize) -> Option<usize> {
    let w = word.to_lowercase();
    let w = js_re!(r"^#").replace(&w, "");
    let w = js_re!(r"^number\s+").replace(&w, "");
    if w == "last" || w == "final" || w == "bottom" {
        return if length == 0 { None } else { Some(length) };
    }
    if w == "top" {
        return Some(1);
    }
    let n: Option<usize> = match w.as_str() {
        "first" | "1st" | "one" => Some(1),
        "second" | "2nd" | "two" => Some(2),
        "third" | "3rd" | "three" => Some(3),
        "fourth" | "4th" | "four" => Some(4),
        "fifth" | "5th" | "five" => Some(5),
        "sixth" | "6th" => Some(6),
        "seventh" | "7th" => Some(7),
        _ if js_re!(r"^\d{1,2}$").test(&w) => w.parse().ok(),
        _ => None,
    };
    n.filter(|&n| n >= 1)
}
