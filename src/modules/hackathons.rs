//! Port of `lifeline-ts/src/modules/hackathons.ts` (254 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hack {
    pub id: i64, pub source: String, pub title: String, pub url: String, pub deadline: Option<String>, pub prize_usd: Option<String>,
    pub registrations: Option<i64>, pub online: Option<bool>, pub tags: Vec<String>, pub quality: Option<f64>,
}
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RankedHack { #[serde(flatten)] pub hack: Hack, pub score: f64 }
/// `rankedForUser(db, user, now, limit = 8, { unseenOnly: true })`
pub async fn ranked_for_user(db: &Db, user: &User, now: DateTime<Utc>, limit: usize, unseen_only: bool) -> Result<Vec<RankedHack>> { todo!("port: modules-B") }
