//! Port of `lifeline-ts/src/modules/digest.ts` (214 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {}

pub async fn build_digest(db: &Db, user: &User, now: DateTime<Utc>, peek: bool) -> Result<String> { todo!("port: modules-B") }
