//! Port of `lifeline-ts/src/intent/rules.ts` (170 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

pub use crate::base::plugins::Intent;
/// Something only a real request carries: a number, a link, an address or hash, a handle, a pasted message.
pub fn specific() -> &'static crate::js::JsRegex { js_re!(r"\d|https?:\/\/|\b0x[0-9a-f]{6,}|@\w{3,}|:\s*\S", "i") }
pub fn parse_by_rules(text: &str) -> Option<Intent> { todo!("port: time-nlp") }
