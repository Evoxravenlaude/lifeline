//! Port of `lifeline-ts/src/core/health.ts` (82 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {}

pub const TIMED: [&str; 10] = ["reminder", "med_slot", "class_alert", "assignment_alert", "event_alert", "trip_alert", "date_alert", "safety_checkin_due", "crt_drop", "well_care_dose"];
pub async fn record_run(db: &Db, kind: &str, user_id: Option<i64>, late_ms: i64, ok: bool) -> Result<()> { todo!("port: core") }
pub async fn record_push(db: &Db, user_id: i64, ok: bool, status: Option<i64>) -> Result<()> { todo!("port: core") }
/// kind: "fast" | "smart" | "rescued"
pub async fn record_model(db: &Db, user_id: i64, kind: &str) -> Result<()> { todo!("port: core") }
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Pct { pub pct: Option<f64>, pub of: i64 }
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct CostStats { #[serde(rename = "perActiveDay")] pub per_active_day: Option<f64>, #[serde(rename = "rescuedPct")] pub rescued_pct: Option<f64>, pub answers: i64 }
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Stats {
    #[serde(rename = "onTime")] pub on_time: Pct, pub pushes: Pct, #[serde(rename = "firstWin")] pub first_win: Pct,
    #[serde(rename = "notificationsOn")] pub notifications_on: Pct, pub week4: Pct, pub cost: CostStats,
}
pub async fn stats(db: &Db, now: DateTime<Utc>) -> Result<Stats> { todo!("port: core") }
pub fn stats_text(s: &Stats) -> String { todo!("port: core") }
