//! Port of `lifeline-ts/src/pollers/hackathons.ts` (244 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {}

pub async fn poll_all(db: &Db) -> Result<Map<String, Value>> { todo!("port: modules-B") }
