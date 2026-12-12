//! Port of `lifeline-ts/src/intent/agent.ts` (63 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct StepReply { pub text: String, pub att: Attachment }
#[derive(Debug, Clone, PartialEq)]
pub struct StepResult { pub stop: bool, pub reply: StepReply, pub changed: bool }
pub type ToolRunner = Arc<dyn Fn(String, Map<String, Value>) -> BoxFuture<'static, Result<StepResult>> + Send + Sync>;
pub const MAX_STEPS: usize = 4;
pub fn looks_only(action: &str) -> bool { todo!("port: ai") }
