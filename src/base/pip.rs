//! Port of `lifeline-ts/src/core/pip.ts` (59 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

/// state: "idle" | "return" | "thinking" | "pending" | "done" | "quiet" | "morning" | "late" | "empty" | "reminder" | "error" | "welcome"
pub fn pip_line(state: &str, user: Option<&User>, now: DateTime<Utc>) -> String { todo!("port: web") }
