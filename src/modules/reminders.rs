//! Port of `lifeline-ts/src/modules/reminders.ts` (123 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {}

#[derive(Debug, Clone, PartialEq)]
pub struct MarkDone { pub repeats: bool, pub next: Option<String> }
pub async fn mark_done(db: &Db, user_id: i64, id: i64) -> Result<MarkDone> { todo!("port: modules-A") }
/// `snooze(db, userId, id, minutes = 60)`
pub async fn snooze(db: &Db, user_id: i64, id: i64, minutes: i64) -> Result<()> { todo!("port: modules-A") }
