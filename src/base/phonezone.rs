//! Port of `lifeline-ts/src/core/phonezone.ts` (40 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

#[derive(Debug, Clone, PartialEq)]
pub struct PhoneZone { pub country: String, pub tz: Option<String> }
pub fn zone_for_phone(phone: &str) -> Option<PhoneZone> { todo!("port: core") }
