//! Port of `lifeline-ts/src/core/topics.ts` (63 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

pub const AREAS: [&str; 5] = ["money", "health", "trips", "work", "home"];
pub fn area_name(area: &str) -> &'static str { todo!("port: core") }
pub fn area_colour(area: &str) -> u32 { todo!("port: core") }
pub fn area_of_kind(kind: Option<&str>) -> Option<&'static str> { todo!("port: core") }
pub fn area_of_action(action: Option<&str>) -> Option<&'static str> { todo!("port: core") }
/// area -> Telegram topic (message thread) id, in AREAS order.
pub type TopicMap = Vec<(String, i64)>;
pub fn topics_of(prefs: &Map<String, Value>) -> Option<TopicMap> { todo!("port: core") }
/// Err(why): "off" | "failed"
pub type Maker = Arc<dyn Fn(i64, TopicMap) -> BoxFuture<'static, std::result::Result<TopicMap, String>> + Send + Sync>;
pub fn register_topic_maker(f: Maker) { todo!("port: core") }
pub fn topic_maker() -> Option<Maker> { todo!("port: core") }
