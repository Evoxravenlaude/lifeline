//! Port of `lifeline-ts/src/modules/planner.ts` (221 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StayArea { pub area: String, pub why: String }
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanDay { pub title: String, pub items: Vec<String> }
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanSource { pub title: String, pub url: String }
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TripPlan {
    pub title: String, pub destination: String, pub when: String, pub from: Option<String>, pub style: Option<String>,
    pub clock: String, pub summary: String, pub visa: String, pub getting_there: String, pub budget: String,
    pub stay: Vec<StayArea>, pub days: Vec<PlanDay>, pub food: Vec<String>, pub tips: Vec<String>, pub packing: Vec<String>,
    pub questions: Vec<String>, pub sources: Vec<PlanSource>, pub passport: Option<String>, pub made: String,
}
