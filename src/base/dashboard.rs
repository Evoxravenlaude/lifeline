//! Port of `lifeline-ts/src/core/dashboard.ts` (279 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DashRow { #[serde(skip_serializing_if = "Option::is_none")] pub time: Option<String>, pub text: String, #[serde(skip_serializing_if = "Option::is_none")] pub plate: Option<String> }
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Tile { pub label: String, pub value: String, #[serde(skip_serializing_if = "Option::is_none")] pub note: Option<String>, pub plate: String }
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Dash {
    pub greeting: String, pub date: String, pub updated: String, pub today: Vec<DashRow>, pub later: Vec<DashRow>, pub tiles: Vec<Tile>,
    pub pose: String, pub quiet: bool, #[serde(skip_serializing_if = "Option::is_none")] pub things: Option<Vec<String>>,
}
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Section {
    pub title: String, #[serde(skip_serializing_if = "Option::is_none")] pub subtitle: Option<String>, pub plate: String, pub pose: String,
    pub rows: Vec<(String, String)>, pub updated: String, #[serde(skip_serializing_if = "Option::is_none")] pub things: Option<Vec<String>>,
}
pub async fn dashboard_facts(db: &Db, u: &User, now: DateTime<Utc>) -> Result<Dash> { todo!("port: web") }
pub fn dash_signature(d: &Dash) -> String { todo!("port: web") }
/// PNG bytes (memoised by SVG).
pub async fn render_dashboard(d: &Dash) -> Result<Vec<u8>> { todo!("port: web") }
pub async fn render_section(s: &Section) -> Result<Vec<u8>> { todo!("port: web") }
pub async fn section_facts(db: &Db, u: &User, kind: &str, now: DateTime<Utc>) -> Result<Option<Section>> { todo!("port: web") }
