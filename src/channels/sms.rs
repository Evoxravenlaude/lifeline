//! Port of `lifeline-ts/src/channels/sms.ts` (231 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

/// "twilio" | "httpsms" | "textbee"
pub fn sms_provider() -> Option<&'static str> { todo!("port: web") }
/// `normalisePhone(raw, country = config.smsDefaultCountry)`
pub fn normalise_phone(raw: &str, country: Option<&str>) -> String { todo!("port: web") }
pub async fn send_sms(to: &str, body: &str, via: Option<&str>) -> Result<()> { todo!("port: web") }
pub fn register_sms() { todo!("port: web") }
