//! Port of `lifeline-ts/src/intent/providers.ts` (364 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

#[derive(Debug, Clone, PartialEq)]
pub struct Tool { pub name: String, pub description: String, pub schema: Value }
/// role: "user" | "assistant"
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Msg { pub role: String, pub content: String }
impl Msg {
    pub fn user(c: impl Into<String>) -> Msg { Msg { role: "user".into(), content: c.into() } }
    pub fn assistant(c: impl Into<String>) -> Msg { Msg { role: "assistant".into(), content: c.into() } }
}
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall { pub name: String, pub args: Map<String, Value> }
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Usage { pub input: i64, pub output: i64 }
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Completion {
    pub text: String, pub tool_call: Option<ToolCall>, pub usage: Usage,
    pub grounding: Option<Vec<crate::base::media::Source>>,
    /// The person stopped it part way; `text` is what was written by then.
    pub stopped: bool,
    /// "fast" | "smart": which tier actually answered.
    pub tier: Option<String>,
}
#[derive(Clone, Default)]
pub struct CompleteOpts {
    pub system: String, pub messages: Vec<Msg>, pub tools: Vec<Tool>, pub max_tokens: Option<u32>, pub grounded: bool, pub json: bool,
    /// Stream: called with the text so far (never JSON, never tool arguments).
    pub on_text: Option<Arc<dyn Fn(String) + Send + Sync>>,
    pub signal: Option<tokio_util::sync::CancellationToken>,
    /// "fast" | "smart" (default smart)
    pub tier: Option<String>,
}
/// force_provider: "anthropic" | "gemini" | "openai". None when no provider answered.
pub async fn complete(opts: CompleteOpts, force_provider: Option<&str>) -> Option<Completion> { todo!("port: ai") }
pub fn provider_name() -> Option<&'static str> { todo!("port: ai") }
pub fn provider_chain() -> Vec<&'static str> { todo!("port: ai") }
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Diagnostics { pub last_error: Option<String>, pub last_ok_at: Option<i64>, pub last_error_at: Option<i64>, pub last_provider: Option<String>, pub errors: Vec<(String, String)> }
pub fn diagnostics() -> Diagnostics { todo!("port: ai") }
/// (openai-compatible model, gemini model) in use.
pub fn models_in_use() -> (String, String) { todo!("port: ai") }
/// Rate-limits draft updates: push often, the callback fires at most every `ms`.
pub struct Throttle { pub push: Arc<dyn Fn(String) + Send + Sync>, pub flush: Arc<dyn Fn() + Send + Sync>, pub cancel: Arc<dyn Fn() + Send + Sync> }
pub fn throttle(f: Arc<dyn Fn(String) + Send + Sync>, ms: u64) -> Throttle { todo!("port: ai") }
