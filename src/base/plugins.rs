//! Port of `lifeline-ts/src/core/plugins.ts`: the registries modules add to when they load. Everything keeps the
//! order things were added in (the TypeScript arrays and object keys did), and the same de-duplication rules.
//!
//! Async hooks take plain `async move` closures; they get owned arguments (`Db` and `User` are cheap clones).

use crate::base::db::Db;
use crate::js::{Caps, JsRegex};
use crate::policy::types::{Button, Speak, User};
use anyhow::Result;
use chrono::{DateTime, Utc};
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::future::Future;
use std::sync::{Arc, RwLock, RwLockReadGuard};

/// What a rule (or the model) decided the person wants: an action name and its raw arguments.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Intent {
    pub action: String,
    pub args: Map<String, Value>,
}

impl Intent {
    pub fn new(action: &str, args: Map<String, Value>) -> Intent {
        Intent { action: action.to_string(), args }
    }
    /// `{ action, args: {} }`
    pub fn bare(action: &str) -> Intent {
        Intent { action: action.to_string(), args: Map::new() }
    }
}

/// `[RegExp, (m) => Intent | null]`. Write the regex source exactly as in TypeScript:
/// `rule(js_re!(r"^(?:list|show|my) reminders$", "i"), |_| Some(Intent::bare("reminder.list")))`.
pub struct Rule {
    pub re: &'static JsRegex,
    pub f: Box<dyn Fn(&Caps) -> Option<Intent> + Send + Sync>,
}

impl Rule {
    /// `x.match(re)` then `fn(m)`.
    pub fn apply(&self, text: &str) -> Option<Intent> {
        self.re.exec(text).and_then(|m| (self.f)(&m))
    }
}

pub fn rule(re: &'static JsRegex, f: impl Fn(&Caps) -> Option<Intent> + Send + Sync + 'static) -> Rule {
    Rule { re, f: Box::new(f) }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Card {
    pub key: String,
    pub name: String,
    pub cues: Vec<String>,
    pub what: String,
    pub say: Vec<String>,
    pub then: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limits: Option<String>,
}

pub const DRAWERS: [&str; 11] = [
    "Your day", "Body and mind", "Money", "Home and paperwork", "Safety", "People", "Voice, photos and search", "Fun",
    "Work, code and crypto", "Creative and NFTs", "Me",
];

#[derive(Debug, Clone, Copy, Default)]
pub struct BriefOpts {
    /// Someone is only looking (the Today panel): show the lines, but don't count them as said.
    pub peek: bool,
}

pub type BriefFn = Arc<dyn Fn(Db, User, DateTime<Utc>, BriefOpts) -> BoxFuture<'static, Result<Vec<String>>> + Send + Sync>;

#[derive(Clone)]
pub struct BriefSection {
    pub key: String,
    /// Lower comes first. Time-sensitive things ~10; gentle things ~80.
    pub order: f64,
    pub lines: BriefFn,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ButtonReply {
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub buttons: Option<Vec<Button>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sticker: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speak: Option<Speak>,
}

impl ButtonReply {
    pub fn text(t: impl Into<String>) -> ButtonReply {
        ButtonReply { text: t.into(), ..Default::default() }
    }
}

pub type ButtonHandler = Arc<dyn Fn(Db, User, String, DateTime<Utc>) -> BoxFuture<'static, Result<ButtonReply>> + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Location {
    pub lat: f64,
    pub lon: f64,
    pub live: bool,
    pub live_period: Option<i64>,
}
pub type LocationHandler = Arc<dyn Fn(Db, User, Location, DateTime<Utc>) -> BoxFuture<'static, Result<Option<ButtonReply>>> + Send + Sync>;
/// A first look at every message the person writes themselves, before anything else reads it.
pub type FirstLook = Arc<dyn Fn(Db, User, String) -> BoxFuture<'static, Result<Option<String>>> + Send + Sync>;
/// Texts from people who aren't users but agreed to hear from lifeline. channel: "sms" | "imessage" | "email".
pub type TextReplyHandler = Arc<dyn Fn(Db, String, String, String) -> BoxFuture<'static, Result<Option<String>>> + Send + Sync>;
pub type ForwardedRule = Arc<dyn Fn(&str) -> Option<Intent> + Send + Sync>;

#[derive(Default)]
pub struct Registries {
    rules: Vec<Rule>,
    cues: Vec<(String, Vec<String>)>,
    cards: Vec<(Card, String)>,
    schemas: Vec<String>,
    brief: Vec<BriefSection>,
    examples: Vec<(String, Vec<String>)>,
    system_jobs: Vec<(String, String)>,
    buttons: Vec<(String, ButtonHandler)>,
    locations: Vec<LocationHandler>,
    photo_actions: Vec<String>,
    first_looks: Vec<FirstLook>,
    text_replies: Vec<TextReplyHandler>,
    forwarded: Vec<ForwardedRule>,
}

static REG: std::sync::LazyLock<RwLock<Registries>> = std::sync::LazyLock::new(|| RwLock::new(Registries::default()));

fn w() -> std::sync::RwLockWriteGuard<'static, Registries> {
    REG.write().unwrap_or_else(|e| e.into_inner())
}
fn r() -> RwLockReadGuard<'static, Registries> {
    REG.read().unwrap_or_else(|e| e.into_inner())
}

pub fn add_rules(rules: Vec<Rule>) {
    w().rules.extend(rules);
}
pub fn add_cues(module: &str, words: &[&str]) {
    let mut g = w();
    let words = words.iter().map(|s| s.to_string());
    match g.cues.iter_mut().find(|(k, _)| k == module) {
        Some((_, v)) => v.extend(words),
        None => g.cues.push((module.to_string(), words.collect())),
    }
}
/// Kept once per key (the first registration wins).
pub fn add_capability(card: Card, drawer: &str) {
    let mut g = w();
    if !g.cards.iter().any(|(c, _)| c.key == card.key) {
        g.cards.push((card, drawer.to_string()));
    }
}
pub fn add_schema(sql: &str) {
    w().schemas.push(sql.to_string());
}
/// Kept once per key.
pub fn add_brief_section<F, Fut>(key: &str, order: f64, lines: F)
where
    F: Fn(Db, User, DateTime<Utc>, BriefOpts) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Vec<String>>> + Send + 'static,
{
    let mut g = w();
    if !g.brief.iter().any(|b| b.key == key) {
        let f: BriefFn = Arc::new(move |a, b, c, d| Box::pin(lines(a, b, c, d)));
        g.brief.push(BriefSection { key: key.to_string(), order, lines: f });
    }
}
pub fn add_examples(action: &str, sentences: &[&str]) {
    let mut g = w();
    let s = sentences.iter().map(|s| s.to_string());
    match g.examples.iter_mut().find(|(k, _)| k == action) {
        Some((_, v)) => v.extend(s),
        None => g.examples.push((action.to_string(), s.collect())),
    }
}
/// Kept once per kind.
pub fn add_system_job(kind: &str, cron: &str) {
    let mut g = w();
    if !g.system_jobs.iter().any(|(k, _)| k == kind) {
        g.system_jobs.push((kind.to_string(), cron.to_string()));
    }
}
/// Buttons whose callback data starts with `prefix:`. Kept once per prefix.
pub fn add_buttons<F, Fut>(prefix: &str, f: F)
where
    F: Fn(Db, User, String, DateTime<Utc>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<ButtonReply>> + Send + 'static,
{
    let mut g = w();
    if !g.buttons.iter().any(|(p, _)| p == prefix) {
        let h: ButtonHandler = Arc::new(move |a, b, c, d| Box::pin(f(a, b, c, d)));
        g.buttons.push((prefix.to_string(), h));
    }
}
pub fn add_location_handler<F, Fut>(f: F)
where
    F: Fn(Db, User, Location, DateTime<Utc>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Option<ButtonReply>>> + Send + 'static,
{
    w().locations.push(Arc::new(move |a, b, c, d| Box::pin(f(a, b, c, d))));
}
pub fn add_photo_action(action: &str) {
    let mut g = w();
    if !g.photo_actions.iter().any(|a| a == action) {
        g.photo_actions.push(action.to_string());
    }
}
pub fn add_first_look<F, Fut>(f: F)
where
    F: Fn(Db, User, String) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Option<String>>> + Send + 'static,
{
    w().first_looks.push(Arc::new(move |a, b, c| Box::pin(f(a, b, c))));
}
pub fn add_text_reply_handler<F, Fut>(f: F)
where
    F: Fn(Db, String, String, String) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Option<String>>> + Send + 'static,
{
    w().text_replies.push(Arc::new(move |a, b, c, d| Box::pin(f(a, b, c, d))));
}
pub fn add_forwarded_rule(f: impl Fn(&str) -> Option<Intent> + Send + Sync + 'static) {
    w().forwarded.push(Arc::new(f));
}

/// The rules, in order. Sync only: don't hold the guard across an `.await`.
pub fn plugin_rules() -> RwLockReadGuard<'static, Registries> {
    r()
}
impl Registries {
    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }
}
pub fn plugin_cues() -> Vec<(String, Vec<String>)> {
    r().cues.clone()
}
/// (card, drawer)
pub fn plugin_cards() -> Vec<(Card, String)> {
    r().cards.clone()
}
pub fn plugin_examples() -> Vec<(String, Vec<String>)> {
    r().examples.clone()
}
/// Sorted by `order`, ties in registration order (JS sort is stable).
pub fn plugin_brief() -> Vec<BriefSection> {
    let mut v = r().brief.clone();
    v.sort_by(|a, b| a.order.partial_cmp(&b.order).unwrap_or(std::cmp::Ordering::Equal));
    v
}
pub fn plugin_system_jobs() -> Vec<(String, String)> {
    r().system_jobs.clone()
}
pub fn button_handler(data: &str) -> Option<ButtonHandler> {
    r().buttons.iter().find(|(p, _)| data.starts_with(&format!("{p}:"))).map(|(_, h)| h.clone())
}
pub fn button_prefixes() -> Vec<String> {
    r().buttons.iter().map(|(p, _)| p.clone()).collect()
}
pub fn plugin_location_handlers() -> Vec<LocationHandler> {
    r().locations.clone()
}
pub fn plugin_photo_actions() -> Vec<String> {
    r().photo_actions.clone()
}
pub fn plugin_first_looks() -> Vec<FirstLook> {
    r().first_looks.clone()
}
pub fn plugin_text_reply_handlers() -> Vec<TextReplyHandler> {
    r().text_replies.clone()
}
pub fn plugin_forwarded_rules() -> Vec<ForwardedRule> {
    r().forwarded.clone()
}
pub fn plugin_schemas() -> Vec<String> {
    r().schemas.clone()
}

/// Applied after the numbered migrations; every statement must be idempotent.
pub async fn apply_schemas(db: &Db) -> Result<()> {
    let split = crate::js_re!(r";\s*\n");
    for sql in plugin_schemas() {
        for stmt in split.split(&sql).iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
            db.query(stmt, []).await?;
        }
    }
    Ok(())
}

/// The brief's extra lines: a few, in order, never more than `max`; one failing section never breaks the brief.
pub async fn brief_extras(db: &Db, user: &User, now: DateTime<Utc>, max: usize, opts: BriefOpts) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in plugin_brief() {
        if out.len() >= max {
            break;
        }
        if let Ok(lines) = (s.lines)(db.clone(), user.clone(), now, opts).await {
            out.extend(lines.into_iter().take(2));
        }
    }
    out.truncate(max);
    out
}
