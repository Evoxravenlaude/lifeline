//! Port of `lifeline-ts/src/modules/features/tech/index.ts` (8 lines of TypeScript).
//!
//! Work, code and crypto: dev watches, dev tools, read-only crypto helpers and alerts. See docs/features/tech.md.
//! The TypeScript only imports shared, watch, devtools, crypto, markets and manage, in that order; each file's
//! `register()` is called from `crate::boot::register_all` in the same order, so there is nothing to do here.
#![allow(unused_imports)]

use crate::prelude::*;

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {}
