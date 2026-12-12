//! Port of `lifeline-ts/src/core/topics.ts` (63 lines of TypeScript).
//!
//! Topics in the private chat (Telegram Bot API 9.3 and 9.4). With topics on, the one long chat becomes a few
//! threads: Money, Health, Trips, Work and Home. Pings about money land in Money, doses and cycle in Health, and
//! so on; reminders, the morning brief and anything about safety stay in the main chat, where they're seen.
//! Anything typed inside a topic is answered there.
//!
//! Channel-agnostic: the Telegram side registers the function that actually makes the topics.

use crate::js::JsRegex;
use crate::prelude::*;
use std::sync::RwLock;

pub const AREAS: [&str; 5] = ["money", "health", "trips", "work", "home"];

pub fn area_name(area: &str) -> &'static str {
    match area {
        "money" => "Money",
        "health" => "Health",
        "trips" => "Trips",
        "work" => "Work",
        "home" => "Home",
        _ => "",
    }
}

/// Telegram allows six icon colours for a topic. One each, so they're easy to tell apart.
pub fn area_colour(area: &str) -> u32 {
    match area {
        "money" => 0x8eee98,
        "health" => 0xff93b2,
        "trips" => 0x6fb9f0,
        "work" => 0xcb86db,
        "home" => 0xffd67e,
        _ => 0,
    }
}

/// Push kinds (scheduler push()) by area. Anything not listed stays in the main chat.
fn kind_table() -> [(&'static JsRegex, &'static str); 5] {
    [
        (js_re!(r"^(?:money|bill|bills|warranty|return|move|sub|iou|invoice|tax|rent|savings|circle)"), "money"),
        (js_re!(r"^(?:medication|cycle|well_(?:mood|radar|good|quit|care|lesson|buddy|task)|quit|water|checkup|symptom|measure)"), "health"),
        (js_re!(r"^(?:trip|flight|plan)"), "trips"),
        (js_re!(r"^(?:tech|statuspage|incidentio|gas|funding|claim|unlock|phone|transferred|delisted|creative|crt_|mint|drop|commission|hackathon|job|scout|launch|price|trading|polymarket)"), "work"),
        (js_re!(r"^(?:home|power|fuel|gen_|prayer|holiday|sport|outage)"), "home"),
    ]
}

/// Action names by area, for replies to messages typed outside a topic (used only to say where things will go).
fn action_table() -> [(&'static JsRegex, &'static str); 5] {
    [
        (js_re!(r"^(?:spend|money|iou|sub|budget|bill|debt|invoice|tax|rent|savings|circle|ajo|cooloff|warranty|return|document|paperwork|relocation)\."), "money"),
        (js_re!(r"^(?:medication|cycle|measure|habit|mood|good|checkup|symptom|quit|doctor|well)\."), "health"),
        (js_re!(r"^(?:trip|plan|flight)\."), "trips"),
        (js_re!(r"^(?:monitor|github|package|status|devtool|rotation|gas|walletwatch|tx|token|approvals|claim|funding|market|ens|tech|mint|drop|commission|opencall|release|idea|portfolio|job|hackathon|scout|company|launch|price|trade)\."), "work"),
        (js_re!(r"^(?:home|refill|power|outage|generator|upkeep|faith|prayer|holiday|sports|team|wrapped)\."), "home"),
    ]
}

pub fn area_of_kind(kind: Option<&str>) -> Option<&'static str> {
    let kind = kind.filter(|k| !k.is_empty())?;
    kind_table().iter().find(|(re, _)| re.test(kind)).map(|(_, a)| *a)
}

pub fn area_of_action(action: Option<&str>) -> Option<&'static str> {
    let action = action.filter(|a| !a.is_empty())?;
    action_table().iter().find(|(re, _)| re.test(action)).map(|(_, a)| *a)
}

/// area -> Telegram topic (message thread) id, in AREAS order.
pub type TopicMap = Vec<(String, i64)>;

/// The person's topics, if they turned them on.
pub fn topics_of(prefs: &Map<String, Value>) -> Option<TopicMap> {
    let t = prefs.get("topics")?;
    let Value::Object(t) = t else { return None };
    let mut out: TopicMap = Vec::new();
    for a in AREAS {
        if let Some(v) = t.get(a).and_then(Value::as_f64)
            && v > 0.0
        {
            out.push((a.to_string(), v as i64));
        }
    }
    if out.is_empty() { None } else { Some(out) }
}

/// Made by the Telegram channel: create the topics in this person's chat. Null when topics can't be made.
/// Err(why): "off" | "failed"
pub type Maker = Arc<dyn Fn(i64, TopicMap) -> BoxFuture<'static, std::result::Result<TopicMap, String>> + Send + Sync>;

static MAKER: RwLock<Option<Maker>> = RwLock::new(None);

pub fn register_topic_maker(f: Maker) {
    *MAKER.write().unwrap_or_else(|e| e.into_inner()) = Some(f);
}

pub fn topic_maker() -> Option<Maker> {
    MAKER.read().unwrap_or_else(|e| e.into_inner()).clone()
}
