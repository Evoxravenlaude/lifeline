//! Port of `lifeline-ts/src/intent/persona.ts` (54 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {}

/// (key, label, prompt) in TypeScript order.
pub fn personas() -> &'static [(&'static str, &'static str, &'static str)] { todo!("port: ai") }
pub fn persona_prompt(prefs: &Map<String, Value>) -> String { todo!("port: ai") }
