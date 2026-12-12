//! Port of `lifeline-ts/src/core/webpush.ts` (229 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {}

pub fn push_on() -> bool { todo!("port: web") }
pub fn vapid_problem() -> Option<String> { todo!("port: web") }
pub async fn push_problems_line(db: &Db) -> Result<String> { todo!("port: web") }
