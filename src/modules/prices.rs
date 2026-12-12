//! Port of `lifeline-ts/src/modules/prices.ts` (169 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {}

/// `coinId(s)`: a ticker or name to its CoinGecko id (extras.ts `fx` calls it). Stub added by modules-A.
pub fn coin_id(s: &str) -> String { todo!("port: modules-B") }
pub async fn fetch_prices(ids: &[String]) -> Result<std::collections::HashMap<String, f64>> { todo!("port: modules-B") }
pub async fn ensure_price_job(db: &Db) -> Result<()> { todo!("port: modules-B") }
