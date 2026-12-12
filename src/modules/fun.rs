//! Port of `lifeline-ts/src/modules/fun.ts` (309 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {}

/// (question, choices, index of the right answer, explanation)
pub type Trivia = (&'static str, &'static [&'static str], usize, &'static str);
pub fn trivia() -> &'static [Trivia] { todo!("port: modules-B") }
pub async fn game_answer(db: &Db, user: &User, text: &str) -> Result<Option<crate::base::plugins::ButtonReply>> { todo!("port: modules-B") }
pub async fn answer_game(db: &Db, user: &User, data: &str) -> Result<crate::base::plugins::ButtonReply> { todo!("port: modules-B") }
