//! Port of `lifeline-ts/src/modules/followup.ts` (247 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {}

pub async fn resolve_reference(ctx: &Ctx, text: &str) -> Result<Option<Intent>> { todo!("port: modules-A") }
pub fn split_asks(text: &str) -> Option<Vec<String>> { todo!("port: modules-A") }
