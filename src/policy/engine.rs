//! Port of `lifeline-ts/src/policy/engine.ts` (160 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

pub const CONFIRM_TTL_SEC: i64 = 10 * 60;
pub const THREAD_TTL_MS: i64 = 10 * 60_000;
pub const UNDO_TTL_SEC: i64 = 5 * 60;
#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    Ran { reply: String, undo_id: Option<i64>, extra: Option<Attachment> },
    Pending { pending_id: i64, echo: String },
    Ask { reply: String, thread: Thread },
    Refused { reply: String },
    Error { reply: String },
}
pub async fn propose(ctx: &Ctx, action_name: &str, raw_args: Value) -> Result<Decision> { todo!("port: core") }
pub async fn confirm_pending(ctx: &Ctx, pending_id: i64) -> Result<Decision> { todo!("port: core") }
pub async fn cancel_pending(ctx: &Ctx, pending_id: i64) -> Result<String> { todo!("port: core") }
pub async fn latest_pending(ctx: &Ctx) -> Result<Option<i64>> { todo!("port: core") }
pub async fn undo(ctx: &Ctx, undo_id: i64) -> Result<String> { todo!("port: core") }
