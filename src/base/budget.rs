//! Port of `lifeline-ts/src/core/budget.ts` (25 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

pub async fn spent_today(db: &Db, user_id: i64) -> Result<f64> { todo!("port: core") }
pub async fn over_budget(db: &Db, user_id: i64) -> Result<bool> { todo!("port: core") }
pub async fn record_usage(db: &Db, user_id: i64, input_tokens: i64, output_tokens: i64) -> Result<()> { todo!("port: core") }
