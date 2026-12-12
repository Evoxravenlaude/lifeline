//! Port of `lifeline-ts/src/core/weblogin.ts` (57 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

#[derive(Debug, Clone, PartialEq)]
pub struct LoginPurpose { pub purpose: &'static str, pub for_name: Option<String> }
pub fn web_login_purpose(id: &str) -> Option<LoginPurpose> { todo!("port: web") }
/// "ok" | "expired"
pub fn answer_web_login(id: &str, user_id: i64, approve: bool) -> &'static str { todo!("port: web") }
pub fn web_login_exists(id: &str) -> bool { todo!("port: web") }
