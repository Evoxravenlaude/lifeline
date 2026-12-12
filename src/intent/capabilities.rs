//! Port of `lifeline-ts/src/intent/capabilities.ts` (403 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Capability {
    pub key: String, pub name: String, pub cues: Vec<String>, pub what: String, pub say: Vec<String>, pub then: String,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub limits: Option<String>,
}
pub fn all_capabilities() -> Vec<Capability> { todo!("port: ai") }
pub fn answer_capability(text: &str, name: Option<&str>) -> Option<String> { todo!("port: ai") }
pub fn everything_group(i: usize) -> Option<String> { todo!("port: ai") }
pub fn everything_index() -> String { todo!("port: ai") }
pub fn help_groups() -> Vec<(String, Vec<String>)> { todo!("port: ai") }
pub fn is_capability_question(text: &str) -> bool { todo!("port: ai") }
pub fn overview(name: Option<&str>) -> String { todo!("port: ai") }
