//! Port of `lifeline-ts/src/core/ways.ts` (60 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

#[derive(Debug, Clone, PartialEq)]
pub struct MailLink { pub mailto: String, pub page: Option<String>, pub address: String }
pub fn web_address() -> String { todo!("port: core") }
pub fn email_in_on() -> bool { todo!("port: core") }
pub fn mail_link(code: &str) -> Option<MailLink> { todo!("port: core") }
pub fn active_places() -> String { todo!("port: core") }
pub fn ways_in(code: Option<&str>) -> String { todo!("port: core") }
pub fn ways_in_for_model() -> String { todo!("port: core") }
