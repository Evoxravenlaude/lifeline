//! Port of `lifeline-ts/src/core/circle.ts` (35 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admission { Member, Room, Full }
pub async fn admit(db: &Db, telegram_id: i64) -> Result<Admission> { todo!("port: core") }
/// `FULL_MESSAGE()`
pub fn full_message() -> String { todo!("port: core") }
pub fn is_owner(telegram_id: i64, user_id: i64, first_user_id: Option<i64>) -> bool { todo!("port: core") }
pub async fn circle_summary(db: &Db) -> Result<String> { todo!("port: core") }
