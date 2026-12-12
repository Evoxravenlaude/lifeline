//! Port of `lifeline-ts/src/core/spoken.ts` (47 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

pub const SPOKEN_MAX: usize = 520;
pub type GistFn = Arc<dyn Fn(String) -> BoxFuture<'static, Option<String>> + Send + Sync>;
pub fn for_speech(md: &str) -> String { todo!("port: core") }
pub async fn spoken_version(text: &str, buttons: &[Button], gist: Option<GistFn>) -> String { todo!("port: core") }
