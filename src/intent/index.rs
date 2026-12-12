//! Port of `lifeline-ts/src/intent/index.ts` (71 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

pub use crate::intent::model::ModelResult;
#[derive(Clone, Default)]
pub struct ResolveOpts { pub forwarded: bool, pub run_tool: Option<crate::intent::agent::ToolRunner> }
pub async fn resolve_intent(text: &str, ctx: &Ctx, opts: ResolveOpts) -> Result<ModelResult> { todo!("port: ai") }
/// `FULL_HELP` (computed once, after registration).
pub fn full_help() -> String { todo!("port: ai") }
/// `HELP`
pub fn help() -> String { todo!("port: ai") }
