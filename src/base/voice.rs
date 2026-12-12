//! Port of `lifeline-ts/src/core/voice.ts` (61 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

#[derive(Debug, Clone, Default)]
pub struct VoiceOpts { pub persona: Option<String>, pub from_model: bool }
pub fn polish(text: &str, opts: VoiceOpts) -> String { todo!("port: core") }
pub fn accent(text: &str, persona: Option<&str>) -> String { todo!("port: core") }
pub fn persona_of(prefs: &Map<String, Value>) -> Option<String> { todo!("port: core") }
