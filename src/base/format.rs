//! Port of `lifeline-ts/src/core/format.ts` (175 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

#[derive(Debug, Clone, PartialEq)]
pub struct CopyButton { pub label: String, pub text: String }
pub fn to_telegram_html(md: &str) -> String { todo!("port: core") }
pub fn to_plain(md: &str) -> String { todo!("port: core") }
pub fn copyables(md: &str) -> Vec<String> { todo!("port: core") }
pub fn copy_button(md: &str) -> Option<CopyButton> { todo!("port: core") }
pub fn to_rich_html(md: &str) -> String { todo!("port: core") }
