//! Port of `lifeline-ts/src/modules/cycle.ts` (303 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CycleRow { pub started_on: String, pub ended_on: Option<String> }
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CyclePrefs {
    #[serde(default, skip_serializing_if = "Option::is_none")] pub avg_length: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub period_length: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub reminders: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub in_brief: Option<bool>,
}
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CyclePicture {
    pub tracking: bool, pub day: Option<i64>, pub length: i64, pub period_length: i64, pub last_start: Option<String>, pub next_start: Option<String>,
    pub fertile_start: Option<String>, pub fertile_end: Option<String>, pub ovulation: Option<String>, pub in_period: bool, pub late_by: i64, pub irregular: bool,
}
pub fn cycle_picture(rows: &[CycleRow], prefs: &CyclePrefs, today_iso: &str) -> CyclePicture { todo!("port: modules-A") }
pub async fn cycle_rows(db: &Db, user_id: i64) -> Result<Vec<CycleRow>> { todo!("port: modules-A") }
pub fn cycle_prefs(u: &User) -> CyclePrefs { todo!("port: modules-A") }
pub fn describe_cycle(pic: &CyclePicture, today_iso: &str) -> Vec<String> { todo!("port: modules-A") }
