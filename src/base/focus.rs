//! Port of `lifeline-ts/src/core/focus.ts` (35 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

/// kind: "reminder" | "date"
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Thing { pub kind: String, pub id: i64 }
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Focus {
    #[serde(default, skip_serializing_if = "Option::is_none")] pub list: Option<Vec<Thing>>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub last: Option<Thing>,
    /// ms since epoch
    pub at: i64,
}
/// The fields to change (`Partial<Omit<Focus, "at">>`).
#[derive(Debug, Clone, Default)]
pub struct FocusPatch { pub list: Option<Vec<Thing>>, pub last: Option<Thing> }
pub fn focus_of(user: &User, now: DateTime<Utc>) -> Option<Focus> { todo!("port: core") }
pub async fn set_focus(db: &Db, user: &User, patch: FocusPatch, now: DateTime<Utc>) -> Result<()> { todo!("port: core") }
pub fn ordinal(word: &str, length: usize) -> Option<usize> { todo!("port: core") }
