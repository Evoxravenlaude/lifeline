//! Port of `lifeline-ts/src/intent/loose.ts` (224 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

pub fn normalise(text: &str) -> String { todo!("port: time-nlp") }
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SplitTime { pub when: Option<String>, pub rest: String }
pub fn split_time(text: &str, now: DateTime<Utc>) -> SplitTime { todo!("port: time-nlp") }
pub fn parse_loose(text: &str, now: DateTime<Utc>) -> Option<Intent> { todo!("port: time-nlp") }
