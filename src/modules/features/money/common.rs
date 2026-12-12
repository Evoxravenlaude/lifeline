//! Port of `lifeline-ts/src/modules/features/money/common.ts` (353 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {}

/// The `AMT` regex source (an amount with an optional currency), for building other patterns.
pub fn amt_source() -> &'static str { todo!("port: money") }
#[derive(Debug, Clone, PartialEq)]
pub struct Amt { pub amount: f64, pub currency: Option<String> }
pub fn amt(text: &str) -> Amt { todo!("port: money") }
pub fn norm_cur(raw: Option<&str>, user: &User) -> String { todo!("port: money") }
pub fn fmt(amount: f64, currency: &str) -> String { todo!("port: money") }
