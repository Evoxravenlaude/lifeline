//! Port of `lifeline-ts/src/intent/model.ts` (196 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

#[derive(Debug, Clone, PartialEq)]
pub enum ModelResult {
    /// source: "rules" | "model" | "loose"
    Action { intent: Intent, source: Option<String> },
    /// The model ran one or more steps itself; this is what the person sees.
    Ran { reply: crate::intent::agent::StepReply },
    /// source: "model" | "smalltalk" | "fallback"
    Reply { text: String, source: Option<String>, clear_thread: bool },
}
pub async fn draft_reply(db: &Db, user: &User, prompt: &str, instruction: Option<&str>) -> Result<Option<String>> { todo!("port: ai") }
/// Fire and forget.
pub fn summarize_later(db: &Db, user: &User) { todo!("port: ai") }
