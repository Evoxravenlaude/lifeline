//! Port of `lifeline-ts/src/core/email.ts` (39 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

#[derive(Debug, Clone, Default)]
pub struct EmailOpts { pub reply_to: Option<String>, pub html: Option<String> }
pub fn can_email() -> bool { todo!("port: core") }
/// false when sending isn't set up or failed (never errors, like TypeScript).
pub async fn send_email(to: &str, subject: &str, text: &str, opts: EmailOpts) -> bool { todo!("port: core") }
