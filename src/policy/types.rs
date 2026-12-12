//! Port of `lifeline-ts/src/policy/types.ts`, plus the shared reply types from `core/handler.ts` (Reply, Channel).

use crate::base::db::{Db, Row};
use anyhow::Result;
use chrono::{DateTime, Utc};
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::future::Future;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct User {
    pub id: i64,
    pub telegram_id: i64,
    pub name: Option<String>,
    pub tz: String,
    pub digest_hour: i64,
    pub quiet_start: i64,
    pub quiet_end: i64,
    pub prefs: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_channel: Option<String>,
}

impl User {
    /// From a `SELECT * FROM users` row (prefs may come back as a JSON string or object).
    pub fn from_row(r: &Row) -> User {
        User {
            id: r.int("id"),
            telegram_id: r.int("telegram_id"),
            name: r.str("name"),
            tz: r.str("tz").unwrap_or_else(|| "UTC".into()),
            digest_hour: r.int("digest_hour"),
            quiet_start: r.int("quiet_start"),
            quiet_end: r.int("quiet_end"),
            prefs: match r.json("prefs") {
                Value::Object(m) => m,
                _ => Map::new(),
            },
            email: r.str("email"),
            preferred_channel: r.str("preferred_channel"),
        }
    }
    /// `user.prefs?.[key]` (Value::Null when absent).
    pub fn pref(&self, key: &str) -> &Value {
        self.prefs.get(key).unwrap_or(&Value::Null)
    }
}

/// A follow-up the bot asked and is waiting on. Lives in users.prefs.thread for ten minutes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Thread {
    pub action: String,
    pub args: Map<String, Value>,
    pub need: String,
    pub question: String,
    /// ms since epoch
    #[serde(rename = "askedAt")]
    pub asked_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ask {
    /// which slot is missing, e.g. "when", "dates"
    pub need: String,
    /// the one question to put to the user, in plain voice
    pub question: String,
}

impl Ask {
    pub fn new(need: &str, question: impl Into<String>) -> Ask {
        Ask { need: need.to_string(), question: question.into() }
    }
}

/// 1 read-only or reversible, 2 needs an exact yes, 3 never.
pub type Tier = u8;

pub type StepFn = Arc<dyn Fn(String) -> BoxFuture<'static, ()> + Send + Sync>;
pub type DraftFn = Arc<dyn Fn(String) + Send + Sync>;
/// The handler's own copy of the person for one message, shared by every step of it. TypeScript passed one `User`
/// object through the whole turn, so a change made in one place (`ctx.user.prefs = ...`) was seen by the next, and
/// by `setThread`, which writes all of prefs back.
pub type LiveUser = Arc<std::sync::Mutex<User>>;

/// What an action runs with. Cheap to clone (the database handle and callbacks are shared).
#[derive(Clone)]
pub struct Ctx {
    pub db: Db,
    pub user: User,
    pub now: DateTime<Utc>,
    /// Raw text of the message that produced this action, for the audit log.
    pub source_message: Option<String>,
    /// The user answered "skip" to a follow-up: run with what we have.
    pub skip_ask: bool,
    /// A follow-up the bot is waiting on, so the model can read the message as its answer.
    pub thread: Option<Thread>,
    /// For long work: say which step is running.
    pub progress: Option<StepFn>,
    /// For long work: a line said along the way, as its own message.
    pub note: Option<StepFn>,
    /// Words as they're written (a model answer streaming in).
    pub draft: Option<DraftFn>,
    /// Set when the person pressed Stop on a streaming answer.
    pub stop: Option<CancellationToken>,
    /// The handler's live copy of the person, when the action runs inside a message (see [`LiveUser`]).
    pub live: Option<LiveUser>,
}

impl Ctx {
    pub fn new(db: Db, user: User, now: DateTime<Utc>) -> Ctx {
        Ctx { db, user, now, source_message: None, skip_ask: false, thread: None, progress: None, note: None, draft: None, stop: None, live: None }
    }
    /// `ctx.user.x = ...` in the TypeScript: the change reaches the rest of this message (and the prefs `setThread`
    /// writes back). `ctx.user` itself is this action's snapshot and is left as it is.
    pub fn update_user(&self, f: impl FnOnce(&mut User)) {
        if let Some(live) = &self.live {
            f(&mut live.lock().unwrap_or_else(|e| e.into_inner()));
        }
    }
    pub fn with_source(mut self, s: impl Into<String>) -> Ctx {
        self.source_message = Some(s.into());
        self
    }
    /// `await ctx.progress?.(step)`
    pub async fn progress(&self, step: impl Into<String>) {
        if let Some(p) = &self.progress {
            p(step.into()).await;
        }
    }
    /// `await ctx.note?.(text)`
    pub async fn note(&self, text: impl Into<String>) {
        if let Some(n) = &self.note {
            n(text.into()).await;
        }
    }
    /// `ctx.draft?.(soFar)`
    pub fn draft(&self, so_far: impl Into<String>) {
        if let Some(d) = &self.draft {
            d(so_far.into());
        }
    }
    pub fn stopped(&self) -> bool {
        self.stop.as_ref().is_some_and(|s| s.is_cancelled())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Button {
    pub label: String,
    pub data: String,
}

impl Button {
    pub fn new(label: impl Into<String>, data: impl Into<String>) -> Button {
        Button { label: label.into(), data: data.into() }
    }
}

/// `speak?: boolean | string`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Speak {
    Yes(bool),
    Text(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Image {
    /// base64
    pub data: String,
    pub mime: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileAtt {
    /// base64
    pub data: String,
    pub name: String,
    pub mime: String,
}

/// A picture, a voice note, a dice, buttons, a file... that goes with a reply. Field order is the TypeScript order.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Attachment {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<Image>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speak: Option<Speak>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sticker: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub celebrate: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buttons: Option<Vec<Button>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<FileAtt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub react: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rich: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Undo {
    pub payload: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ActionResult {
    pub reply: String,
    #[serde(flatten)]
    pub att: Attachment,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo: Option<Undo>,
}

impl ActionResult {
    /// `{ reply }`
    pub fn reply(text: impl Into<String>) -> ActionResult {
        ActionResult { reply: text.into(), ..Default::default() }
    }
    pub fn with_undo(mut self, payload: Value) -> Self {
        self.undo = Some(Undo { payload, label: None });
        self
    }
    pub fn with_buttons(mut self, b: Vec<Button>) -> Self {
        self.att.buttons = Some(b);
        self
    }
    pub fn with_react(mut self, emoji: &str) -> Self {
        self.att.react = Some(emoji.to_string());
        self
    }
    pub fn with_speak(mut self, s: Speak) -> Self {
        self.att.speak = Some(s);
        self
    }
    pub fn with_sticker(mut self, s: &str) -> Self {
        self.att.sticker = Some(s.to_string());
        self
    }
    pub fn with_rich(mut self) -> Self {
        self.att.rich = Some(true);
        self
    }
    pub fn with_celebrate(mut self) -> Self {
        self.att.celebrate = Some(true);
        self
    }
    pub fn with_file(mut self, f: FileAtt) -> Self {
        self.att.file = Some(f);
        self
    }
    pub fn with_image(mut self, i: Image) -> Self {
        self.att.image = Some(i);
        self
    }
}

pub type RunFn = Arc<dyn Fn(Value, Ctx) -> BoxFuture<'static, Result<ActionResult>> + Send + Sync>;
pub type UndoFn = Arc<dyn Fn(Value, Ctx) -> BoxFuture<'static, Result<String>> + Send + Sync>;
pub type GateFn = Arc<dyn Fn(Value, Ctx) -> BoxFuture<'static, Result<Option<ActionResult>>> + Send + Sync>;
/// (args, ctx) → the arguments as the hook leaves them, and its question if one is still missing. TypeScript `needs`
/// may write into `args` (filling defaults, pinning what the echo shows); the engine carries the returned arguments on
/// to the thread, the echo, the pending row, the audit and the run, as the mutated object travelled there in the TS.
pub type NeedsFn = Arc<dyn Fn(Value, Ctx) -> BoxFuture<'static, Result<(Value, Option<Ask>)>> + Send + Sync>;
pub type EchoFn = Arc<dyn Fn(&Value, &Ctx) -> String + Send + Sync>;
/// (need, answer, args, ctx) → the missing arguments to merge in, or None if the answer doesn't fit.
pub type FillFn = Arc<dyn Fn(&str, &str, &Value, &Ctx) -> Option<Map<String, Value>> + Send + Sync>;

/// An action: what a rule or the model can ask for. Arguments arrive already checked against `schema` the way
/// zod's `safeParse` checked them (unknown keys stripped, min/max/enum/integer enforced, see `policy::schema`),
/// as a JSON object with keys in schema order. Deserialize them with [`args_as`] or read the `Value` directly.
///
/// ```ignore
/// Action::new("reminder.list", 1, "List upcoming reminders.", r#"{"$schema":"...","type":"object","properties":{}}"#)
///     .run(|_args, ctx| async move { Ok(ActionResult::reply("...")) })
/// ```
#[derive(Clone)]
pub struct Action {
    pub name: String,
    pub tier: Tier,
    /// Shown to the model as the tool description. Verbatim from TypeScript.
    pub description: String,
    /// `z.toJSONSchema(schema, { io: "input" })`, verbatim from parity/fixtures/registry.json.
    pub schema: Value,
    pub run: RunFn,
    pub echo: Option<EchoFn>,
    pub undo: Option<UndoFn>,
    pub gate: Option<GateFn>,
    pub needs: Option<NeedsFn>,
    pub fill: Option<FillFn>,
}

impl Action {
    /// `schema_json` is the JSON Schema text (paste it from the fixture). Panics on invalid JSON (a literal).
    pub fn new(name: &str, tier: Tier, description: impl Into<String>, schema_json: &str) -> Action {
        let schema: Value = serde_json::from_str(schema_json).unwrap_or_else(|e| panic!("schema for {name} isn't JSON: {e}"));
        let n = name.to_string();
        Action {
            name: name.to_string(),
            tier,
            description: description.into(),
            schema,
            run: Arc::new(move |_, _| {
                let n = n.clone();
                Box::pin(async move { anyhow::bail!("{n} has no run") })
            }),
            echo: None,
            undo: None,
            gate: None,
            needs: None,
            fill: None,
        }
    }
    pub fn run<F, Fut>(mut self, f: F) -> Self
    where
        F: Fn(Value, Ctx) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<ActionResult>> + Send + 'static,
    {
        self.run = Arc::new(move |a, c| Box::pin(f(a, c)));
        self
    }
    pub fn undo<F, Fut>(mut self, f: F) -> Self
    where
        F: Fn(Value, Ctx) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<String>> + Send + 'static,
    {
        self.undo = Some(Arc::new(move |a, c| Box::pin(f(a, c))));
        self
    }
    pub fn gate<F, Fut>(mut self, f: F) -> Self
    where
        F: Fn(Value, Ctx) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Option<ActionResult>>> + Send + 'static,
    {
        self.gate = Some(Arc::new(move |a, c| Box::pin(f(a, c))));
        self
    }
    /// A `needs` that only reads its arguments.
    pub fn needs<F, Fut>(mut self, f: F) -> Self
    where
        F: Fn(Value, Ctx) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Option<Ask>>> + Send + 'static,
    {
        self.needs = Some(Arc::new(move |a: Value, c| {
            let ask = f(a.clone(), c);
            Box::pin(async move { Ok((a, ask.await?)) })
        }));
        self
    }
    /// A `needs` that writes into its arguments, as `args.x = ...` did in the TypeScript: return them as left.
    pub fn needs_mut<F, Fut>(mut self, f: F) -> Self
    where
        F: Fn(Value, Ctx) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(Value, Option<Ask>)>> + Send + 'static,
    {
        self.needs = Some(Arc::new(move |a, c| Box::pin(f(a, c))));
        self
    }
    pub fn echo(mut self, f: impl Fn(&Value, &Ctx) -> String + Send + Sync + 'static) -> Self {
        self.echo = Some(Arc::new(f));
        self
    }
    pub fn fill(mut self, f: impl Fn(&str, &str, &Value, &Ctx) -> Option<Map<String, Value>> + Send + Sync + 'static) -> Self {
        self.fill = Some(Arc::new(f));
        self
    }
}

/// Deserializes checked action arguments into a typed struct (`#[derive(Deserialize)]`, `Option<T>` for optional).
pub fn args_as<T: serde::de::DeserializeOwned>(args: &Value) -> Result<T> {
    serde_json::from_value(args.clone()).map_err(|e| anyhow::anyhow!("bad arguments: {e}"))
}

/// Where a person is reached or signs in. Serialized lowercase, as stored in identities.channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Telegram,
    Web,
    Sms,
    Imessage,
    Email,
    Google,
    Apple,
    App,
}

impl Channel {
    pub const ALL: [Channel; 8] = [Channel::Telegram, Channel::Web, Channel::Sms, Channel::Imessage, Channel::Email, Channel::Google, Channel::Apple, Channel::App];
    pub fn as_str(&self) -> &'static str {
        match self {
            Channel::Telegram => "telegram",
            Channel::Web => "web",
            Channel::Sms => "sms",
            Channel::Imessage => "imessage",
            Channel::Email => "email",
            Channel::Google => "google",
            Channel::Apple => "apple",
            Channel::App => "app",
        }
    }
    pub fn parse(s: &str) -> Option<Channel> {
        Channel::ALL.into_iter().find(|c| c.as_str() == s)
    }
}

impl std::fmt::Display for Channel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Sign-in identities that never carry messages.
pub const SIGN_IN_ONLY: [Channel; 2] = [Channel::Google, Channel::Apple];

/// What goes back to the person on any channel (`Reply` in core/handler.ts): text plus an [`Attachment`]
/// (whose `buttons` are the reply's buttons), and for a ping, what sort it is.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    pub text: String,
    #[serde(flatten)]
    pub att: Attachment,
    /// For a ping: what sort it is (push()'s kind), so a notification on a lock screen can stay private.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

impl Reply {
    pub fn text(t: impl Into<String>) -> Reply {
        Reply { text: t.into(), ..Default::default() }
    }
    pub fn with_buttons(mut self, b: Vec<Button>) -> Self {
        self.att.buttons = Some(b);
        self
    }
    pub fn buttons(&self) -> &[Button] {
        self.att.buttons.as_deref().unwrap_or(&[])
    }
    /// The action that produced this reply (TS `r.action`, which lives on Attachment and is set by the engine).
    /// `finish()` stores it in messages.meta, the Telegram bot reads it and web/app.js reads it from the JSON.
    pub fn action(&self) -> Option<&str> {
        self.att.action.as_deref()
    }
}
