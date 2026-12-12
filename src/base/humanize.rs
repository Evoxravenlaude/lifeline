//! Port of `lifeline-ts/src/core/humanize.ts` (66 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

pub const BROKE: &str = "Something on my side broke while I was on that, so it may not have been kept. Try once more in a moment; if it keeps happening, /doctor shows what's wrong.";
pub fn is_human(msg: &str) -> bool { todo!("port: core") }
pub fn human_error(e: &anyhow::Error, action: Option<&str>) -> String { todo!("port: core") }
