//! Port of `lifeline-ts/src/core/pipthings.ts` (93 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PipThing { pub key: &'static str, pub name: &'static str, pub at: i64, pub why: &'static str, pub svg: &'static str }
pub fn things() -> &'static [PipThing] { todo!("port: web") }
pub async fn kept_days(db: &Db, user_id: i64) -> Result<i64> { todo!("port: web") }
pub fn carried(prefs: &Map<String, Value>) -> Vec<PipThing> { todo!("port: web") }
#[derive(Debug, Clone, PartialEq)]
pub struct CatchUp { pub days: i64, pub fresh: Vec<PipThing>, pub all: Vec<PipThing> }
pub async fn catch_up(db: &Db, user: &User) -> Result<CatchUp> { todo!("port: web") }
pub fn things_line(things: &[PipThing]) -> String { todo!("port: web") }
