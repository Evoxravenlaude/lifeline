//! Port of `lifeline-ts/src/telegram/panels.ts` (367 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NextUp { pub title: String, pub at: String }
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Spent { pub amount: f64, pub currency: String }
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HomeFacts { pub greeting: String, pub date: String, pub next: Option<NextUp>, pub open: i64, pub pending: i64, pub spent: Option<Spent>, pub hour: u32 }
pub async fn home_facts(db: &Db, u: &User, now: DateTime<Utc>) -> Result<HomeFacts> { todo!("port: telegram") }
