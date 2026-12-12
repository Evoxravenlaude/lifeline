//! Port of `lifeline-ts/src/modules/scout.ts` (264 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Founder { #[serde(default)] pub name: Option<String>, #[serde(default)] pub handle: Option<String>, #[serde(default)] pub role: Option<String>, pub source: String }
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScoutHit {
    pub name: String, #[serde(default)] pub url: Option<String>, #[serde(default)] pub twitter: Option<String>, #[serde(default)] pub telegram: Option<String>,
    #[serde(default)] pub discord: Option<String>, #[serde(default)] pub github: Option<String>, pub founders: Vec<Founder>,
    #[serde(default)] pub objective: Option<String>, pub sources: Vec<String>, #[serde(default)] pub raw: Option<Value>,
}
/// `scout(db, niche, objective?, limit = 8)`
pub async fn scout(db: &Db, niche: &str, objective: Option<&str>, limit: usize) -> Result<Vec<ScoutHit>> { todo!("port: modules-B") }
/// `fmtHit(h)`: h is a ScoutHit or a scout_hits row as JSON.
pub fn fmt_hit(h: &Value) -> String { todo!("port: modules-B") }
