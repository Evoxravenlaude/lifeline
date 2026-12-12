//! Port of `lifeline-ts/src/core/circle.ts` (35 lines of TypeScript).
//!
//! Who gets in. Anyone with the bot's link or the website can join, until the
//! circle is full (MAX_USERS, 55 by default). People already in always get in.
//! ALLOWED_USER_IDS is optional: those Telegram ids are the owners. They always
//! get in, even when the circle is full, and can ask /circle to see who's in.

use crate::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission { Member, Room, Full }

pub async fn admit(db: &Db, telegram_id: i64) -> Result<Admission> {
    if config().allowed_user_ids.contains(&telegram_id) {
        return Ok(Admission::Member);
    }
    let known = db
        .one(
            "SELECT u.id FROM users u LEFT JOIN identities i ON i.user_id=u.id AND i.channel='telegram' WHERE u.telegram_id=$1 OR i.external_id=$2 LIMIT 1",
            params![telegram_id, telegram_id.to_string()],
        )
        .await?;
    if known.is_some() {
        return Ok(Admission::Member);
    }
    let n = db.one("SELECT count(*)::text AS n FROM users", params![]).await?;
    Ok(if n.map(|r| r.num("n")).unwrap_or(0.0) < config().max_users as f64 { Admission::Room } else { Admission::Full })
}

/// `FULL_MESSAGE()`
pub fn full_message() -> String {
    format!("lifeline is a small circle of {}, and every place is taken right now. Ask whoever sent you the link to make room, then try again.", config().max_users)
}

pub fn is_owner(telegram_id: i64, user_id: i64, first_user_id: Option<i64>) -> bool {
    let owners = &config().allowed_user_ids;
    if !owners.is_empty() { owners.contains(&telegram_id) } else { Some(user_id) == first_user_id }
}

pub async fn circle_summary(db: &Db) -> Result<String> {
    let rows = db.query("SELECT name, created_at FROM users ORDER BY id", params![]).await?;
    let names = rows
        .iter()
        .map(|r| match r.str("name").filter(|n| !n.is_empty()) {
            Some(n) => n.split(' ').next().unwrap_or("").to_string(),
            None => "someone".to_string(),
        })
        .collect::<Vec<_>>()
        .join(", ");
    let max = config().max_users;
    let left = (max - rows.len() as i64).max(0);
    Ok(format!(
        "{} of {max} places taken{}.{}\nTo change the size, set MAX_USERS in Doppler.",
        rows.len(),
        if left != 0 { format!(", {left} free") } else { ", the circle is full".to_string() },
        if !rows.is_empty() { format!("\n{names}.") } else { String::new() }
    ))
}
