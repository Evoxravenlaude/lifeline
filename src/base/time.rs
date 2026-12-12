//! Port of `lifeline-ts/src/core/time.ts` (142 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Range { pub start: DateTime<Utc>, pub end: Option<DateTime<Utc>> }
#[derive(Debug, Clone, PartialEq)]
pub struct MoneyAmount { pub amount: f64, pub currency: String }
pub fn settle(c: &crate::base::chrono_nl::ParsedComponents, tz: &str, text: &str) -> DateTime<Utc> { todo!("port: time-nlp") }
pub fn parse_when(text: &str, tz: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> { todo!("port: time-nlp") }
pub fn parse_clock(text: &str) -> Option<(u32, u32)> { todo!("port: time-nlp") }
pub fn human(d: DateTime<Utc>, tz: &str, now: DateTime<Utc>) -> String { todo!("port: time-nlp") }
pub fn parse_when_or_morning(text: &str, tz: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> { todo!("port: time-nlp") }
/// `fmt(d, tz, withDate = true)`
pub fn fmt(d: DateTime<Utc>, tz: &str, with_date: bool) -> String { todo!("port: time-nlp") }
pub fn fmt_date(d: DateTime<Utc>, tz: &str) -> String { todo!("port: time-nlp") }
/// YYYY-MM-DD in tz
pub fn local_day(now: DateTime<Utc>, tz: &str) -> String { todo!("port: time-nlp") }
pub fn next_clock(h: u32, m: u32, tz: &str, now: DateTime<Utc>) -> DateTime<Utc> { todo!("port: time-nlp") }
pub fn in_quiet_hours(now: DateTime<Utc>, tz: &str, start: i64, end: i64) -> bool { todo!("port: time-nlp") }
pub fn human_delta(from: DateTime<Utc>, to: DateTime<Utc>) -> String { todo!("port: time-nlp") }
pub fn parse_range(text: &str, tz: &str, now: DateTime<Utc>) -> Option<Range> { todo!("port: time-nlp") }
pub fn parse_money(text: &str) -> Option<MoneyAmount> { todo!("port: time-nlp") }
