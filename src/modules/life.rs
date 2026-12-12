//! Port of `lifeline-ts/src/modules/life.ts` (353 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Streak { pub run: i64, pub best: i64, pub rest_yesterday: bool, pub freezes: i64, pub froze_yesterday: bool, pub earned_today: bool, pub broke_on: Option<String> }
pub fn yours(fact: &str) -> String { todo!("port: modules-A") }
pub fn streak_of(days: &[String], today: &str, repaired: &[String]) -> Streak { todo!("port: modules-A") }
pub fn streak_note(s: &Streak) -> String { todo!("port: modules-A") }
pub async fn confirmed_memories(db: &Db, user_id: i64) -> Result<Vec<String>> { todo!("port: modules-A") }
