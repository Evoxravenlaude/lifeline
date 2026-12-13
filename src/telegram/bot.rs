//! Port of `lifeline-ts/src/telegram/bot.ts` (968 lines of TypeScript).
//!
//! Telegram channel. Thin: identity → shared handler → render buttons as inline keyboards. Also handles voice notes,
//! .ics uploads, the persona picker, and Telegram Business messages (draft replies, never auto-sent).
//!
//! grammY, @grammyjs/runner and @grammyjs/auto-retry are replaced by the raw Bot API ([`api`]) and the loop in
//! [`Bot::run`]: long polling, updates handled side by side across chats but in order within one chat
//! (`sequentialize`), at most 500 at once (the runner's concurrent sink).

pub mod api;

use self::api::{Api, InputFile, Keyboard, TgError, TgResult};
use crate::base::format::{copy_button, to_plain, to_rich_html, to_telegram_html};
use crate::base::handler::{ensure_user, find_user_by_identity, handle_callback, handle_message, handle_photo, render_decision, EnsureOpts, MsgOpts};
use crate::base::media::{allow, media_abilities, speak, wants_voice, SpeakOpts};
use crate::policy::engine::{propose, Decision};
use crate::prelude::*;
use crate::telegram::group::{self as grp, GroupOut, Person};
use crate::telegram::panels::{ask, index_of, panel, persona_label, pref_string, shape_answer, Btn, BACK, OK};
use crate::telegram::stickers::{ensure_pip, pip_sticker};
use base64::Engine as _;
use futures::future::{FutureExt, Shared as SharedFut};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration as StdDuration;
use tokio_util::sync::CancellationToken;

/// Telegram HTML from the reply's markdown. Kept under this name for older callers.
pub fn to_html(text: &str) -> String {
    to_telegram_html(text)
}

/// No persistent keyboard: it took a third of the chat to repeat what the Menu button does.
/// The old tiles still work if someone taps one before it disappears.
fn old_tile(t: &str) -> Option<&'static str> {
    Some(match t {
        "Today" => "today",
        "Hackathons" => "any hackathons for me",
        "Lists" => "my lists",
        "Money" => "how much did I spend this week",
        "Scout" => "Scout",
        "Pip" => "Pip",
        "☼ Today" => "today",
        "⚑ Hackathons" => "any hackathons for me",
        "☐ Lists" => "my lists",
        "¤ Money" => "how much did I spend this week",
        "◎ Scout" => "Scout",
        "🐢 Pip" => "Pip",
        _ => return None,
    })
}
pub const ABOUT_LONG: &str = "A personal assistant you talk to like a person, wherever you live. I keep your calendar, reminders and lists, your medication and cycle, sleep and mood, what you spend and who owes you, and documents that expire. I check messages that feel off and look out for you on the way home. In a group I split bills, find a time and make birthday voice cards. Quick logs get a reaction, not a lecture. Nothing spends money or reaches anyone without your yes, and your data is yours. Tap Start.";
pub const ABOUT_SHORT: &str = "Your day, your body, your money and your safety, kept by one calm assistant you just talk to.";

/// The end of onboarding: one tap to keep something real, so nobody leaves with only a list of examples.
fn first_win() -> Value {
    let mut k = Keyboard::new();
    k.text("Set my first reminder", "p:ask:rem").primary().row();
    k.text("Add my medication", "p:ask:med").text("Track my spending", "p:ask:spend").row();
    k.text("Open the menu ›", "p:home");
    k.to_value()
}
/// The command list behind the Menu button: six, short, alike. Everything else is a sentence away (and the old commands still work).
const COMMANDS: [(&str, &str); 6] = [
    ("menu", "Your home screen"),
    ("today", "Your day at a glance"),
    ("everything", "All I can do, in drawers"),
    ("app", "Open lifeline as an app"),
    ("settings", "Voice, brief and calm mode"),
    ("help", "How to talk to me"),
];
const GROUP_COMMANDS: [(&str, &str); 8] = [
    ("split", "Split a bill: /split 120 dinner @ana @ben"),
    ("tab", "Who still owes what"),
    ("list", "The group's shared list"),
    ("when", "A poll to find a time"),
    ("trivia", "A quiz for everyone"),
    ("birthday", "Your birthday, said here on the day"),
    ("card", "A voice birthday card from everyone"),
    ("help", "What I do in a group"),
];
const TZ_CHOICES: [(&str, &str); 12] = [
    ("London", "Europe/London"),
    ("New York", "America/New_York"),
    ("Los Angeles", "America/Los_Angeles"),
    ("Lagos", "Africa/Lagos"),
    ("Nairobi", "Africa/Nairobi"),
    ("Johannesburg", "Africa/Johannesburg"),
    ("Dubai", "Asia/Dubai"),
    ("Mumbai", "Asia/Kolkata"),
    ("Singapore", "Asia/Singapore"),
    ("Berlin", "Europe/Berlin"),
    ("São Paulo", "America/Sao_Paulo"),
    ("Sydney", "Australia/Sydney"),
];

pub use crate::base::handler::get_user_by_id;
/// Telegram's party-popper message effect.
const CONFETTI: &str = "5046509860389126442";

/// Quick logs get a reaction on the person's own message instead of a whole reply (Telegram's reaction emoji,
/// never product text). The reply is still sent when it says more than "logged".
pub fn quick(action: &str) -> Option<&'static str> {
    Some(match action {
        "medication.taken" => "💊",
        "habit.checkin" => "👍",
        "measure.log" => "✍",
        "spend.log" => "✍",
        "list.add" => "👌",
        "note.add" => "✍",
        "good.add" => "❤",
        "cycle.log" => "✍",
        _ => return None,
    })
}
/// Long summaries that read better as a rich message (headings, lists), whatever the action set.
const RICH_ACTIONS: [&str; 10] = ["health.summary", "yearwrap.show", "fun.wrapped", "debt.plan", "relocation.show", "trip.show", "spend.summary", "digest.now", "today.show", "research.deep"];
pub fn wants_rich(r: &Reply) -> bool {
    r.att.rich == Some(true) || (r.att.action.as_deref().is_some_and(|a| RICH_ACTIONS.contains(&a)) && js_len(&r.text) > 300)
}
/// A reply worth leaving unsaid when there's a reaction: one short line that only confirms.
pub fn only_confirms(r: &Reply) -> bool {
    let plain = to_plain(&r.text);
    let t = js_trim(&plain);
    if r.att.celebrate == Some(true) || r.att.image.is_some() || r.att.file.is_some() || r.att.dice.as_deref().is_some_and(|d| !d.is_empty()) || t.contains('\n') || js_len(t) > 90 {
        return false;
    }
    if r.buttons().iter().any(|b| !js_re!(r"^undo:", "").test(&b.data)) {
        return false;
    }
    js_re!(r"\b(?:logged|added|noted|kept|taken|got it|saved|on the list)\b", "i").test(t)
}

/// How a button should look: a yes is green, a no or a delete is red, OK is blue, everything else plain.
pub fn style_of(data: &str, label: &str) -> Option<&'static str> {
    if js_re!(r"^(?:confirm|rem:done|med:taken)", "").test(data) || js_re!(r"^Yes\b", "").test(label) {
        return Some("success");
    }
    if js_re!(r"^(?:cancel)", "").test(data) || js_re!(r"^(?:No|Delete|Cancel)\b", "").test(label) {
        return Some("danger");
    }
    if data == "p:ok" {
        return Some("primary");
    }
    None
}
/// Panel rows to a Telegram keyboard, keeping each row as drawn.
pub fn to_kb(rows: &[Vec<Btn>]) -> Value {
    let mut k = Keyboard::new();
    for (i, row) in rows.iter().enumerate() {
        for b in row {
            if let Some(w) = &b.web_app {
                k.web_app(&b.label, w);
                continue;
            }
            if let Some(u) = b.data.strip_prefix("url:") {
                k.url(&b.label, u);
                continue;
            }
            k.text(&b.label, &b.data);
            if let Some(st) = b.style.or_else(|| style_of(&b.data, &b.label)) {
                k.style(st);
            }
        }
        if i + 1 < rows.len() {
            k.row();
        }
    }
    k.to_value()
}
/// The reply's own buttons (coloured), a Copy button when there's one thing to copy, and OK to tidy away an Undo.
fn kb(r: &Reply) -> Option<Value> {
    let copy = copy_button(&r.text);
    let buttons = r.buttons();
    if buttons.is_empty() && copy.is_none() {
        return None;
    }
    let mut k = Keyboard::new();
    for (i, b) in buttons.iter().enumerate() {
        if let Some(w) = b.data.strip_prefix("webapp:") {
            k.web_app(&b.label, w); // opens the website inside Telegram
        } else if let Some(u) = b.data.strip_prefix("url:") {
            k.url(&b.label, u); // a plain link (https only)
        } else {
            k.text(&b.label, &b.data);
            if let Some(st) = style_of(&b.data, &b.label) {
                k.style(st);
            }
        }
        if i % 2 == 1 {
            k.row();
        }
    }
    if buttons.iter().any(|b| js_re!(r"^undo:", "").test(&b.data)) {
        k.text("OK", "p:ok").style("primary");
    }
    if let Some(c) = copy {
        if !buttons.is_empty() {
            k.row();
        }
        k.copy_text(&c.label, &c.text);
    }
    Some(k.to_value())
}

/// Telegram caps messages at 4096 chars; split on line breaks. `chunks(text, max = 4000)`
pub fn chunks(text: &str, max: usize) -> Vec<String> {
    if js_len(text) <= max {
        return vec![text.to_string()];
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    for line in text.split('\n') {
        if js_len(&cur) + 1 + js_len(line) > max {
            out.push(std::mem::take(&mut cur));
            cur = line.to_string();
        } else if cur.is_empty() {
            cur = line.to_string();
        } else {
            cur = format!("{cur}\n{line}");
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/* ---------------------------------------------------------------- small JSON helpers */

fn nn(v: Option<&Value>) -> Option<&Value> {
    v.filter(|x| !x.is_null())
}
fn field<'a>(v: Option<&'a Value>, k: &str) -> Option<&'a Value> {
    nn(v.and_then(|v| v.get(k)))
}
fn int(v: Option<&Value>, k: &str) -> Option<i64> {
    field(v, k).and_then(Value::as_i64)
}
fn text_of<'a>(v: Option<&'a Value>, k: &str) -> Option<&'a str> {
    field(v, k).and_then(Value::as_str)
}
/// `Buffer.from(s, "base64")`: lenient, characters outside the alphabet are skipped.
fn b64(s: &str) -> Vec<u8> {
    let clean: String = s.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '-' | '_')).map(|c| match c {
        '-' => '+',
        '_' => '/',
        c => c,
    }).collect();
    base64::engine::general_purpose::STANDARD_NO_PAD.decode(clean.trim_end_matches('=')).unwrap_or_default()
}
fn merge(mut a: Map<String, Value>, b: Map<String, Value>) -> Map<String, Value> {
    for (k, v) in b {
        a.insert(k, v);
    }
    a
}
fn no_preview() -> Value {
    json!({ "is_disabled": true })
}
fn force_reply(placeholder: &str) -> Value {
    json!({ "force_reply": true, "input_field_placeholder": placeholder })
}
fn person(u: &Value) -> Person {
    let name = [text_of(Some(u), "first_name"), text_of(Some(u), "last_name")].into_iter().flatten().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
    Person { id: int(Some(u), "id"), name, username: text_of(Some(u), "username").map(str::to_string) }
}
fn err_text(e: &anyhow::Error) -> String {
    match e.downcast_ref::<TgError>() {
        Some(t) => t.desc_or_message(),
        None => e.to_string(),
    }
}
/// `String(e?.description ?? "")`
fn description(e: &TgError) -> String {
    e.description().unwrap_or("").to_string()
}

/* ---------------------------------------------------------------- the bot */

struct Shared {
    db: Db,
    api: Api,
    /// Streaming answers: the person pressed Stop on a draft.
    stops: Mutex<HashMap<String, CancellationToken>>,
    draft_works: AtomicBool,
}

/// The Telegram bot (grammY in TypeScript). Long polling, chats handled concurrently, each chat in order.
pub struct Bot {
    pub db: Db,
    shared: Arc<Shared>,
}

/// One update, with what grammY's `Context` gave the handlers.
#[derive(Clone)]
struct C {
    sh: Arc<Shared>,
    up: Arc<Value>,
    me: Arc<Value>,
}

const MSG_KEYS: [&str; 7] = ["message", "edited_message", "channel_post", "edited_channel_post", "business_message", "edited_business_message", "guest_message"];

impl C {
    fn db(&self) -> &Db {
        &self.sh.db
    }
    fn api(&self) -> &Api {
        &self.sh.api
    }
    fn up(&self, k: &str) -> Option<&Value> {
        nn(self.up.get(k))
    }
    fn message(&self) -> Option<&Value> {
        self.up("message")
    }
    fn callback_query(&self) -> Option<&Value> {
        self.up("callback_query")
    }
    /// `ctx.msg`
    fn msg(&self) -> Option<&Value> {
        MSG_KEYS.iter().find_map(|k| self.up(k)).or_else(|| field(self.callback_query(), "message"))
    }
    /// `ctx.chat`
    fn chat(&self) -> Option<&Value> {
        let holder = self.msg().or_else(|| {
            ["deleted_business_messages", "stopped_message_generation", "message_reaction", "message_reaction_count", "my_chat_member", "chat_member", "chat_join_request", "chat_boost", "removed_chat_boost"]
                .iter()
                .find_map(|k| self.up(k))
        });
        field(holder, "chat")
    }
    fn chat_type(&self) -> Option<&str> {
        text_of(self.chat(), "type")
    }
    fn chat_id_value(&self) -> Option<Value> {
        field(self.chat(), "id").or_else(|| field(self.up("business_connection"), "user_chat_id")).cloned()
    }
    fn chat_id(&self) -> i64 {
        int(self.chat(), "id").unwrap_or(0)
    }
    /// `ctx.from`
    fn from(&self) -> Option<&Value> {
        let boost = field(self.up("chat_boost"), "boost").or_else(|| self.up("removed_chat_boost"));
        let with_user = self.up("business_connection").or_else(|| self.up("message_reaction")).or_else(|| self.up("managed_bot")).or_else(|| field(boost, "source")).or_else(|| self.up("subscription"));
        if let Some(u) = field(with_user, "user") {
            return Some(u);
        }
        let holder = self
            .callback_query()
            .or_else(|| self.msg())
            .or_else(|| ["inline_query", "chosen_inline_result", "shipping_query", "pre_checkout_query", "my_chat_member", "chat_member", "chat_join_request", "purchased_paid_media"].iter().find_map(|k| self.up(k)));
        field(holder, "from")
    }
    fn sender_id(&self) -> Option<i64> {
        int(self.from(), "id")
    }
    fn me_username(&self) -> String {
        text_of(Some(&self.me), "username").unwrap_or("").to_string()
    }
    fn me_id(&self) -> Option<i64> {
        int(Some(&self.me), "id")
    }
    fn business_connection_id(&self) -> Option<Value> {
        field(self.msg(), "business_connection_id")
            .or_else(|| field(self.up("business_connection"), "id"))
            .or_else(|| field(self.up("deleted_business_messages"), "business_connection_id"))
            .cloned()
    }
    fn missing(method: &str) -> TgError {
        TgError::Http { method: method.into(), message: format!("Missing information for API call to {method}") }
    }
    /// What every `ctx.replyWith…` adds: the business connection, the topic, the direct-messages topic.
    fn reply_base(&self, method: &str) -> TgResult<Map<String, Value>> {
        let chat_id = self.chat_id_value().ok_or_else(|| C::missing(method))?;
        let msg = self.msg();
        let mut m = obj! { "chat_id" => chat_id, "business_connection_id" => self.business_connection_id() };
        if field(msg, "is_topic_message").is_some_and(truthy)
            && let Some(t) = field(msg, "message_thread_id")
        {
            m.insert("message_thread_id".into(), t.clone());
        }
        if let Some(t) = field(field(msg, "direct_messages_topic"), "topic_id") {
            m.insert("direct_messages_topic_id".into(), t.clone());
        }
        Ok(m)
    }
    /// `ctx.reply(text, other)`
    async fn reply(&self, text: &str, other: Map<String, Value>) -> TgResult<Value> {
        let mut base = self.reply_base("sendMessage")?;
        base.insert("text".into(), Value::String(text.to_string()));
        self.api().call("sendMessage", Value::Object(merge(base, other))).await
    }
    /// `ctx.replyWithPhoto/Document/Voice/Audio(file, other)`
    async fn reply_file(&self, method: &str, field_name: &str, file: InputFile, other: Map<String, Value>) -> TgResult<Value> {
        let base = self.reply_base(method)?;
        self.api().send_file(method, merge(base, other), field_name, file).await
    }
    async fn reply_with(&self, method: &str, key: &str, value: Value) -> TgResult<Value> {
        let mut base = self.reply_base(method)?;
        base.insert(key.into(), value);
        self.api().call(method, Value::Object(base)).await
    }
    /// `ctx.replyWithChatAction(action)`: the thread goes along whether or not it's a topic message.
    async fn chat_action(&self, action: &str) {
        let Some(chat_id) = self.chat_id_value() else { return };
        let p = obj! { "chat_id" => chat_id, "action" => action, "business_connection_id" => self.business_connection_id(), "message_thread_id" => field(self.msg(), "message_thread_id") };
        let _ = self.api().call("sendChatAction", Value::Object(p)).await;
    }
    /// `ctx.answerCallbackQuery(other)`
    async fn answer(&self, other: Map<String, Value>) -> TgResult<Value> {
        let id = field(self.callback_query(), "id").cloned().ok_or_else(|| C::missing("answerCallbackQuery"))?;
        self.api().call("answerCallbackQuery", Value::Object(merge(obj! { "callback_query_id" => id }, other))).await
    }
    async fn answer_text(&self, text: &str) {
        let _ = self.answer(obj! { "text" => text }).await;
    }
    /// Which message an `editMessage…` shortcut changes.
    fn edit_target(&self, method: &str) -> TgResult<Map<String, Value>> {
        let mut m = Map::new();
        if let Some(inline) = field(self.callback_query(), "inline_message_id") {
            m.insert("inline_message_id".into(), inline.clone());
        } else {
            let chat_id = self.chat_id_value().ok_or_else(|| C::missing(method))?;
            let id = field(self.msg(), "message_id")
                .or_else(|| field(self.up("message_reaction"), "message_id"))
                .or_else(|| field(self.up("message_reaction_count"), "message_id"))
                .cloned()
                .ok_or_else(|| C::missing(method))?;
            m.insert("chat_id".into(), chat_id);
            m.insert("message_id".into(), id);
        }
        if let Some(b) = self.business_connection_id() {
            m.insert("business_connection_id".into(), b);
        }
        Ok(m)
    }
    /// `ctx.editMessageReplyMarkup({ reply_markup: undefined })`: the keyboard goes.
    async fn clear_markup(&self) {
        if let Ok(t) = self.edit_target("editMessageReplyMarkup") {
            let _ = self.api().call("editMessageReplyMarkup", Value::Object(t)).await;
        }
    }
    async fn edit_text(&self, text: &str, other: Map<String, Value>) -> TgResult<Value> {
        let mut t = self.edit_target("editMessageText")?;
        t.insert("text".into(), Value::String(text.to_string()));
        self.api().call("editMessageText", Value::Object(merge(t, other))).await
    }
    async fn edit_caption(&self, other: Map<String, Value>) -> TgResult<Value> {
        let t = self.edit_target("editMessageCaption")?;
        self.api().call("editMessageCaption", Value::Object(merge(t, other))).await
    }
    async fn edit_media(&self, media: Value, file: InputFile, other: Map<String, Value>) -> TgResult<Value> {
        let mut t = self.edit_target("editMessageMedia")?;
        t.insert("media".into(), media);
        self.api().call_files("editMessageMedia", Value::Object(merge(t, other)), vec![("photo0".into(), file)]).await
    }
    /// `ctx.getFile()`: the largest photo, or the animation, audio, document, video, video note, voice or sticker.
    async fn get_file(&self) -> TgResult<Value> {
        let m = self.msg().ok_or_else(|| C::missing("getFile"))?;
        let file = match field(Some(m), "photo").and_then(Value::as_array) {
            Some(p) => p.last(),
            None => ["animation", "audio", "document", "video", "video_note", "voice", "sticker"].iter().find_map(|k| field(Some(m), k)),
        };
        let id = field(file, "file_id").cloned().ok_or_else(|| C::missing("getFile"))?;
        self.api().call("getFile", json!({ "file_id": id })).await
    }
}

/// `{ type: "photo", media: InputFile, caption, parse_mode }` (InputMediaBuilder.photo), uploaded as "photo0".
fn photo_media(caption: String) -> Value {
    json!({ "type": "photo", "media": "attach://photo0", "caption": caption, "parse_mode": "HTML" })
}

impl Shared {
    /// A rich message (Bot API 10.1): headings, lists and tables drawn properly. False when Telegram won't take it.
    async fn send_rich(&self, chat_id: Value, r: &Reply, thread: Option<i64>) -> bool {
        if js_len(&r.text) < 40 {
            return false;
        }
        let mut p = obj! { "chat_id" => chat_id, "rich_message" => json!({ "html": to_rich_html(&r.text), "skip_entity_detection": false }), "reply_markup" => kb(r) };
        if let Some(t) = thread.filter(|t| *t != 0) {
            p.insert("message_thread_id".into(), json!(t));
        }
        match self.api.call("sendRichMessage", Value::Object(p)).await {
            Ok(_) => true,
            Err(e) => {
                warn!(err = %e.desc_or_message(), "rich message refused, sending plain");
                false
            }
        }
    }
    async fn send_file(&self, chat_id: Value, f: &FileAtt, thread: Option<i64>) {
        let mut p = obj! { "chat_id" => chat_id };
        if let Some(t) = thread.filter(|t| *t != 0) {
            p.insert("message_thread_id".into(), json!(t));
        }
        if let Err(e) = self.api.send_file("sendDocument", p, "document", InputFile::new(b64(&f.data), f.name.clone())).await {
            warn!(err = %e.desc_or_message(), "file send failed");
        }
    }

    /// Pings: the kind picks the topic (when the person uses topics); the brief and long summaries go out as rich messages.
    async fn sender(self: Arc<Self>, external_id: String, reply: Reply) -> Result<()> {
        let chat_id = num(js_number(&external_id));
        let u = find_user_by_identity(&self.db, Channel::Telegram, &external_id).await.ok().flatten();
        let topics = u.as_ref().and_then(|u| crate::base::topics::topics_of(&u.prefs));
        let area = crate::base::topics::area_of_kind(reply.kind.as_deref());
        let thread = match (area, &topics) {
            (Some(a), Some(t)) => t.iter().find(|(k, _)| k == a).map(|(_, v)| *v).filter(|v| *v != 0),
            _ => None,
        };
        match self.out(chat_id.clone(), &reply, u.as_ref(), thread).await {
            Ok(()) => Ok(()),
            Err(e) => {
                // The person deleted that topic: forget it and use the main chat.
                let (Some(_), Some(u), Some(area)) = (thread, &u, area) else { return Err(e) };
                let _ = self.db.query("UPDATE users SET prefs = jsonb_set(prefs, '{topics}', (prefs->'topics') - $2) WHERE id=$1", params![u.id, area]).await;
                self.out(chat_id, &reply, Some(u), None).await
            }
        }
    }
    async fn out(&self, chat_id: Value, reply: &Reply, u: Option<&User>, th: Option<i64>) -> Result<()> {
        let th = th.filter(|t| *t != 0);
        let thread_map = || -> Map<String, Value> { th.map(|t| obj! { "message_thread_id" => t }).unwrap_or_default() };
        if let Some(img) = &reply.att.image {
            let p = merge(obj! { "chat_id" => chat_id.clone() }, thread_map());
            let _ = self.api.send_file("sendPhoto", p, "photo", InputFile::new(b64(&img.data), "lifeline.png")).await;
        }
        if let Some(f) = &reply.att.file {
            self.send_file(chat_id.clone(), f, th).await;
        }
        let rich_ok = u.is_none_or(|u| u.pref("rich") != &Value::Bool(false));
        if (wants_rich(reply) || reply.kind.as_deref() == Some("digest")) && rich_ok && self.send_rich(chat_id.clone(), reply, th).await {
            return Ok(());
        }
        let parts = chunks(&reply.text, 4000);
        for (i, part) in parts.iter().enumerate() {
            let markup = if i == parts.len() - 1 { kb(reply) } else { None };
            let base = merge(obj! { "chat_id" => chat_id.clone(), "reply_markup" => markup }, thread_map());
            let first = merge(base.clone(), obj! { "text" => to_html(part), "parse_mode" => "HTML", "link_preview_options" => no_preview() });
            if let Err(e) = self.api.call("sendMessage", Value::Object(first)).await {
                if th.is_some() && js_re!(r"thread|topic", "i").test(&description(&e)) {
                    return Err(e.into()); // the topic is gone: caught by the sender
                }
                self.api.call("sendMessage", Value::Object(merge(base, obj! { "text" => to_plain(part) }))).await?;
            }
        }
        Ok(())
    }

    /* Topics in the private chat: made on request ("use topics"), only when Telegram has topic mode on for the bot. */
    async fn make_topics(&self, chat_id: i64, existing: crate::base::topics::TopicMap) -> std::result::Result<crate::base::topics::TopicMap, String> {
        let me = self.api.call("getMe", json!({})).await.ok();
        if !field(me.as_ref(), "has_topics_enabled").is_some_and(truthy) {
            return Err("off".into());
        }
        let mut topics = existing;
        for a in crate::base::topics::AREAS {
            if topics.iter().any(|(k, v)| k == a && *v != 0) {
                continue;
            }
            let t = self
                .api
                .call("createForumTopic", json!({ "chat_id": chat_id, "name": crate::base::topics::area_name(a), "icon_color": crate::base::topics::area_colour(a) }))
                .await;
            let t = match t {
                Ok(t) => t,
                Err(e) => {
                    warn!(err = %e.desc_or_message(), "topic create failed");
                    return if topics.is_empty() { Err("failed".into()) } else { Ok(topics) };
                }
            };
            let id = int(Some(&t), "message_thread_id").unwrap_or(0);
            match topics.iter_mut().find(|(k, _)| k == a) {
                Some(slot) => slot.1 = id,
                None => topics.push((a.to_string(), id)),
            }
        }
        Ok(topics)
    }

    /// Remember where the home dashboard is, so it can be kept current.
    async fn remember_home(&self, user_id: i64, chat: i64, id: i64, sig: &str) -> Result<()> {
        self.db
            .query("UPDATE users SET prefs = prefs || jsonb_build_object('homeMsg', $2::jsonb) WHERE id=$1", params![user_id, P::json(&json!({ "chat": chat, "id": id, "sig": sig, "at": now_ms() }))])
            .await?;
        Ok(())
    }
    /// The picture card above a panel: the dashboard, or a section's own. None when off or it can't be drawn.
    async fn picture(&self, u: &User, card: Option<&str>) -> Option<Vec<u8>> {
        let card = card.filter(|c| !c.is_empty())?;
        if u.pref("menuCard") == &Value::Bool(false) {
            return None;
        }
        let r: Result<Option<Vec<u8>>> = async {
            let fresh = get_user_by_id(&self.db, u.id).await?.ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'tz')"))?;
            if card == "home" {
                let d = crate::base::dashboard::dashboard_facts(&self.db, &fresh, Utc::now()).await?;
                return Ok(Some(crate::base::dashboard::render_dashboard(&d).await?));
            }
            match crate::base::dashboard::section_facts(&self.db, &fresh, card, Utc::now()).await? {
                Some(sec) => Ok(Some(crate::base::dashboard::render_section(&sec).await?)),
                None => Ok(None),
            }
        }
        .await;
        match r {
            Ok(p) => p,
            Err(e) => {
                warn!(err = %e, card, "menu picture failed");
                None
            }
        }
    }
    async fn home_signature(&self, user_id: i64) -> Result<String> {
        let fresh = get_user_by_id(&self.db, user_id).await?.ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'tz')"))?;
        let d = crate::base::dashboard::dashboard_facts(&self.db, &fresh, Utc::now()).await?;
        Ok(crate::base::dashboard::dash_signature(&d))
    }
    /// Redraw the home dashboard where it already is, quietly (edits never notify). Only when what it says has changed, unless forced.
    async fn refresh_home(&self, user_id: i64, force: bool) -> Result<()> {
        let u = get_user_by_id(&self.db, user_id).await?;
        let Some(u) = u else { return Ok(()) };
        let h = u.pref("homeMsg").clone();
        if !truthy(&h) || u.pref("menuCard") == &Value::Bool(false) {
            return Ok(());
        }
        let at = h.get("at").map(|v| pref_string(v).map(|s| js_number(&s)).unwrap_or(f64::NAN)).unwrap_or(f64::NAN);
        if now_ms() as f64 - at > 46.0 * 3_600_000.0 {
            self.db.query("UPDATE users SET prefs = prefs - 'homeMsg' WHERE id=$1", params![u.id]).await?;
            return Ok(());
        }
        let facts = crate::base::dashboard::dashboard_facts(&self.db, &u, Utc::now()).await?;
        let sig = crate::base::dashboard::dash_signature(&facts);
        if !force && Some(sig.as_str()) == h.get("sig").and_then(Value::as_str) {
            return Ok(());
        }
        let r = panel(&self.db, &u, "home", Utc::now()).await?;
        let png = crate::base::dashboard::render_dashboard(&facts).await.ok();
        let (Some(p), Some(png)) = (r.panel, png) else { return Ok(()) };
        let (caption, more) = fit(&p.text, "home");
        let payload = json!({
            "chat_id": h.get("chat").cloned().unwrap_or(Value::Null),
            "message_id": h.get("id").cloned().unwrap_or(Value::Null),
            "media": photo_media(to_html(&caption)),
            "reply_markup": to_kb(&rows_with(&p.rows, more)),
        });
        let done: Result<()> = async {
            self.api.call_files("editMessageMedia", payload, vec![("photo0".into(), InputFile::new(png, "lifeline.png"))]).await?;
            let mut nh = match &h {
                Value::Object(m) => m.clone(),
                _ => Map::new(),
            };
            nh.insert("sig".into(), Value::String(sig.clone()));
            self.db.query("UPDATE users SET prefs = prefs || jsonb_build_object('homeMsg', $2::jsonb) WHERE id=$1", params![u.id, P::json(&nh)]).await?;
            Ok(())
        }
        .await;
        if let Err(e) = done {
            let why = err_text(&e);
            if js_re!(r"not found|can't be edited|message to edit", "i").test(&why) {
                self.db.query("UPDATE users SET prefs = prefs - 'homeMsg' WHERE id=$1", params![u.id]).await?;
            }
        }
        Ok(())
    }

    /* ---- groups ---- */

    async fn post_to(&self, chat: i64, out: &GroupOut, from_id: Option<i64>) -> Result<()> {
        if let Some(sp) = out.stop_poll {
            let _ = self.api.call("stopPoll", json!({ "chat_id": chat, "message_id": sp })).await;
        }
        if let Some(p) = &out.poll {
            let options: Vec<Value> = p.options.iter().map(|t| json!({ "text": js_slice(t, 0, Some(100)) })).collect();
            let mut payload = obj! { "chat_id" => chat, "question" => js_slice(&p.question, 0, Some(300)), "options" => options, "is_anonymous" => false };
            match p.correct {
                Some(c) => {
                    payload.insert("type".into(), json!("quiz"));
                    payload.insert("correct_option_ids".into(), json!([c]));
                    if let Some(x) = &p.explanation {
                        payload.insert("explanation".into(), json!(x));
                    }
                }
                None => {
                    payload.insert("allows_multiple_answers".into(), json!(p.multiple == Some(true)));
                }
            }
            let m = match self.api.call("sendPoll", Value::Object(payload)).await {
                Ok(m) => Some(m),
                Err(e) => {
                    warn!(err = %e.desc_or_message(), "group poll failed");
                    None
                }
            };
            if let (Some(m), Some(rp)) = (m.as_ref(), out.remember.as_ref().and_then(|r| r.poll.as_ref()))
                && let Some(poll_id) = text_of(field(Some(m), "poll"), "id")
                && let Err(e) = grp::remember_poll(&self.db, chat, poll_id, int(Some(m), "message_id").unwrap_or(0), from_id.unwrap_or(0), rp, Utc::now()).await
            {
                warn!(err = %e, "poll not kept");
            }
            return Ok(());
        }
        let Some(text) = out.text.as_deref().filter(|t| !t.is_empty()) else { return Ok(()) };
        let markup = group_kb(out.buttons.as_deref());
        let opts = obj! { "parse_mode" => "HTML", "reply_markup" => markup.clone(), "link_preview_options" => no_preview() };
        /* Help and mistakes go to the one person who asked, so the group's chat stays about the group. */
        if let Some(from) = from_id.filter(|f| out.ephemeral && *f != 0) {
            let p = merge(obj! { "chat_id" => chat, "text" => to_html(text) }, merge(opts.clone(), obj! { "ephemeral_message_parameters" => json!({ "receiver_user_id": from }) }));
            if self.api.call("sendMessage", Value::Object(p)).await.is_ok() {
                return Ok(());
            }
        }
        let sent = match self.api.call("sendMessage", Value::Object(merge(obj! { "chat_id" => chat, "text" => to_html(text) }, opts))).await {
            Ok(m) => Some(m),
            Err(_) => self.api.call("sendMessage", Value::Object(obj! { "chat_id" => chat, "text" => to_plain(text), "reply_markup" => markup })).await.ok(),
        };
        if let Some(sent) = &sent {
            let mid = int(Some(sent), "message_id").unwrap_or(0);
            if let Some(b) = out.remember.as_ref().and_then(|r| r.bill) {
                let _ = grp::remember_bill(&self.db, b, mid).await;
            }
            if let Some(c) = out.remember.as_ref().and_then(|r| r.card) {
                let _ = grp::remember_card(&self.db, c, mid).await;
            }
        }
        if let Some(f) = &out.file
            && let Err(e) = self.api.send_file("sendDocument", obj! { "chat_id" => chat }, "document", InputFile::new(b64(&f.data), f.name.clone())).await
        {
            warn!(err = %e.desc_or_message(), "group file failed");
        }
        /* Each person's own share, seen only by them. If Telegram can't, the group message already says it. */
        for p in out.privately.iter().flatten() {
            let payload = obj! {
                "chat_id" => chat, "text" => to_html(&p.text), "parse_mode" => "HTML", "reply_markup" => group_kb(p.buttons.as_deref()),
                "ephemeral_message_parameters" => json!({ "receiver_user_id": p.tg_id }),
            };
            let _ = self.api.call("sendMessage", Value::Object(payload)).await;
        }
        Ok(())
    }
    /// A voice card at midnight: one rich message holding every voice note, and a copy to the birthday person if they use lifeline.
    async fn send_card(&self, d: &grp::DueCard) -> Result<()> {
        let rich = grp::card_rich(d);
        let to_chat = |chat: i64| {
            let rich = rich.clone();
            async move {
                match self.api.call("sendRichMessage", json!({ "chat_id": chat, "rich_message": rich })).await {
                    Ok(_) => return,
                    Err(e) => warn!(err = %e.desc_or_message(), "rich card refused, sending one by one"),
                }
                let n = d.voices.len();
                let notes = if n > 0 {
                    format!(" {} from {}:", if n == 1 { "A voice note".to_string() } else { format!("{n} voice notes") }, d.title.clone().unwrap_or_else(|| "everyone here".into()))
                } else {
                    String::new()
                };
                let _ = self.api.call("sendMessage", json!({ "chat_id": chat, "text": format!("Happy birthday, {}.{notes}", d.name) })).await;
                for v in &d.voices {
                    let _ = self.api.call("sendVoice", json!({ "chat_id": chat, "voice": v.file_id, "caption": format!("From {}", v.name) })).await;
                }
            }
        };
        to_chat(d.chat_id).await;
        if let Some(tg) = d.tg_id.filter(|t| *t != 0)
            && !d.voices.is_empty()
            && grp::member_of(&self.db, tg).await?.is_some()
        {
            to_chat(tg).await;
        }
        Ok(())
    }
    /* Birthdays said in groups, checked every quarter hour. */
    async fn group_timer(self: Arc<Self>) {
        let now = Utc::now();
        let (a, b, c) = (self.clone(), self.clone(), self.clone());
        tokio::spawn(async move {
            match grp::due_birthdays(&a.db, now).await {
                Ok(due) => {
                    futures::future::join_all(due.iter().map(|(chat, text)| a.api.call("sendMessage", json!({ "chat_id": chat, "text": text })))).await;
                }
                Err(e) => warn!(err = %e, "group birthdays failed"),
            }
        });
        tokio::spawn(async move {
            match grp::due_cards(&b.db, now).await {
                Ok(due) => {
                    for d in &due {
                        if let Err(e) = b.send_card(d).await {
                            warn!(err = %e, "voice card failed");
                        }
                    }
                }
                Err(e) => warn!(err = %e, "voice cards failed"),
            }
        });
        tokio::spawn(async move {
            match grp::due_polls(&c.db, now).await {
                Ok(due) => {
                    for (chat, out) in &due {
                        let _ = c.post_to(*chat, out, None).await;
                    }
                }
                Err(e) => warn!(err = %e, "closing polls failed"),
            }
        });
    }
}

fn group_kb(rows: Option<&[Vec<Button>]>) -> Option<Value> {
    let rows = rows.filter(|r| !r.is_empty())?;
    Some(to_kb(&rows.iter().map(|r| r.iter().map(|b| Btn::new(b.label.clone(), b.data.clone())).collect()).collect::<Vec<Vec<Btn>>>()))
}

/// A caption holds 1024 characters: a long page shows its start, with a button for the rest.
fn fit(text: &str, key: &str) -> (String, Option<Btn>) {
    if js_len(&to_plain(text)) <= 1000 {
        return (text.to_string(), None);
    }
    let mut out: Vec<&str> = Vec::new();
    for l in text.split('\n') {
        let mut next = out.clone();
        next.push(l);
        if js_len(&to_plain(&next.join("\n"))) > 940 {
            break;
        }
        out.push(l);
    }
    (format!("{}\n…", out.join("\n")), Some(Btn::new("Read it all", format!("p:full:{key}"))))
}
fn rows_with(rows: &[Vec<Btn>], more: Option<Btn>) -> Vec<Vec<Btn>> {
    match more {
        Some(m) => std::iter::once(vec![m]).chain(rows.iter().cloned()).collect(),
        None => rows.to_vec(),
    }
}
fn persona_kb(prefix: &str) -> Value {
    let mut k = Keyboard::new();
    for (i, (key, label, _)) in crate::intent::persona::personas().iter().enumerate() {
        k.text(label, &format!("{prefix}{key}"));
        if i % 2 == 1 {
            k.row();
        }
    }
    k.to_value()
}
fn drawers() -> Value {
    let mut rows: Vec<Vec<Btn>> = Vec::new();
    for (i, (t, _)) in crate::intent::capabilities::help_groups().iter().enumerate() {
        if i % 2 == 0 {
            rows.push(Vec::new());
        }
        if let Some(r) = rows.last_mut() {
            r.push(Btn::new(format!("{t} ›"), format!("ev:{i}")));
        }
    }
    rows.push(vec![BACK("home"), OK()]);
    to_kb(&rows)
}
fn dice_says(emoji: &str, v: i64) -> String {
    match emoji {
        "🎲" => format!("You rolled a {v}."),
        "🎯" => if v == 6 { "Bullseye.".to_string() } else if v == 1 { "Missed the board entirely.".to_string() } else { format!("Not bad, ring {v}.") },
        "🏀" => (if v >= 4 { "Nothing but net." } else { "Off the rim." }).to_string(),
        "⚽" => (if v >= 3 { "Goal!" } else { "Saved." }).to_string(),
        "🎳" => if v == 6 { "Strike!".to_string() } else if v == 1 { "Gutter ball.".to_string() } else { format!("{} pins down.", if v == 5 { "Nine" } else { "A few" }) },
        "🎰" => (if [1, 22, 43].contains(&v) { "Three of a kind!" } else if v == 64 { "Jackpot. Seven seven seven." } else { "No luck this spin." }).to_string(),
        _ => format!("{v}."),
    }
}
const PIP_PROMPT: &str = "You are Pip, a small tortoise with spectacles who keeps the user's day. One line (max 16 words) in the user's chosen voice: a dry, warm remark about keeping time, carrying things, or the day. No emoji. Output the line only.";
const SCOUT_ASK: &str = "Which niche, and what for? Something like \"payments on base, for partnerships\" or \"ai agent startups to apply to\".";

/// `ButtonReply` (a location handler's answer) as a `Reply`.
fn from_button_reply(r: crate::base::plugins::ButtonReply) -> Reply {
    Reply { text: r.text, att: Attachment { buttons: r.buttons, sticker: r.sticker, speak: r.speak, ..Default::default() }, ..Default::default() }
}

/* ---------------------------------------------------------------- per-update helpers */

/// The person, with their Telegram @handle kept current so friends can name them ("buddy up with @ana").
async fn user_of(c: &C) -> Result<User> {
    let from = c.from().ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'id')"))?;
    let id = field(Some(from), "id").map(|v| pref_string(v).unwrap_or_default()).unwrap_or_else(|| "undefined".into());
    let name = person(from).name;
    let mut u = ensure_user(c.db(), Channel::Telegram, &id, Some(&name), EnsureOpts::default()).await?;
    if let Some(handle) = text_of(Some(from), "username").map(str::to_lowercase).filter(|h| !h.is_empty())
        && u.pref("username") != &Value::String(handle.clone())
    {
        c.db().query("UPDATE users SET prefs = prefs || jsonb_build_object('username', $2::text) WHERE id=$1", params![u.id, handle.clone()]).await?;
        u.prefs.insert("username".into(), Value::String(handle));
    }
    Ok(u)
}
/// The old tile keyboard goes away with the first reply that has no buttons of its own.
async fn clear_old(c: &C) -> Result<Option<Value>> {
    let u = user_of(c).await?;
    if truthy(u.pref("kbCleared")) {
        return Ok(None);
    }
    c.db().query("UPDATE users SET prefs = prefs || '{\"kbCleared\":true}'::jsonb WHERE id=$1", params![u.id]).await?;
    Ok(Some(json!({ "remove_keyboard": true })))
}
fn speak_flag(r: &Reply) -> bool {
    match &r.att.speak {
        Some(Speak::Yes(b)) => *b,
        Some(Speak::Text(s)) => !s.is_empty(),
        None => false,
    }
}
/// Speak `words` as a voice note. When someone asked to hear it, a failure is said out loud too (in text).
async fn send_voice(c: &C, u: &User, words: &str, asked: bool) {
    if !media_abilities().speak {
        if asked {
            let _ = c.reply("My voice isn't switched on for this circle yet. Whoever runs lifeline can turn it on.", Map::new()).await;
        }
        return;
    }
    if !allow("speak", u.id) {
        if asked {
            let _ = c.reply("That's my voice used up for today. Back tomorrow.", Map::new()).await;
        }
        return;
    }
    c.chat_action("record_voice").await;
    let sp = speak(words, SpeakOpts { voice: u.pref("ttsVoice").as_str().map(str::to_string), persona: crate::base::voice::persona_of(&u.prefs), ogg: true }).await;
    let mut sent = false;
    if let Some(ogg) = sp.as_ref().and_then(|s| s.ogg.clone()) {
        match c.reply_file("sendVoice", "voice", InputFile::new(ogg, "lifeline.ogg"), obj! { "duration" => sp.as_ref().map(|s| s.seconds) }).await {
            Ok(_) => sent = true,
            Err(e) => warn!(err = %e, "voice send failed"),
        }
    }
    if let Some(sp) = sp.as_ref().filter(|_| !sent) {
        match c.reply_file("sendAudio", "audio", InputFile::new(sp.wav.clone(), "lifeline.wav"), obj! { "title" => "lifeline", "performer" => "Pip" }).await {
            Ok(_) => sent = true,
            Err(e) => warn!(err = %e, "audio send failed"),
        }
    }
    if !sent && asked {
        let _ = c.reply("My voice didn't come through this time. /doctor shows what went wrong.", Map::new()).await;
    }
}
/// After a quick log: if that day tipped Pip over a milestone, he shows what he picked up (never in calm mode).
async fn pip_check(c: C, u: User) -> Result<()> {
    if u.pref("calm") == &Value::Bool(true) {
        return Ok(());
    }
    let up = crate::base::pipthings::catch_up(c.db(), &u).await?;
    let Some(t) = up.fresh.last() else { return Ok(()) };
    let d = propose(&Ctx::new(c.db().clone(), u.clone(), Utc::now()).with_source("[pip milestone]"), "pip.things", json!({})).await?;
    let shown = render_decision(&d);
    let mut r = shown.clone();
    r.text = format!("Pip has picked up {}, for {}.\n\n{}", t.name, t.why, shown.text);
    r.att.celebrate = Some(true);
    r.att.action = Some("pip.things".into());
    send(c, r, false).await
}
/// A short spoken gist of a long reply, in the person's chosen voice, by the quick model.
fn gist_for(db: Db, u: User) -> crate::base::spoken::GistFn {
    Arc::new(move |plain: String| {
        let db = db.clone();
        let u = u.clone();
        Box::pin(async move {
            use crate::intent::providers::{complete, provider_name, CompleteOpts, Msg};
            if provider_name().is_none() || crate::base::budget::over_budget(&db, u.id).await.unwrap_or(true) {
                return None;
            }
            let r = complete(
                CompleteOpts {
                    system: format!("{}\n\nTurn the reply below into what you'd SAY in a short voice note: the point first, at most 60 words, plain spoken sentences, no lists, no links, no numbers that only make sense on screen. Don't say \"in summary\". Output only the words to speak.", crate::intent::persona::persona_prompt(&u.prefs)),
                    messages: vec![Msg::user(js_slice(&plain, 0, Some(4000)))],
                    max_tokens: Some(200),
                    tier: Some("fast".into()),
                    ..Default::default()
                },
                None,
            )
            .await;
            if let Some(r) = &r {
                crate::base::budget::record_usage(&db, u.id, r.usage.input, r.usage.output).await.ok()?;
            }
            r.map(|r| js_trim(&r.text).to_string()).filter(|t| !t.is_empty())
        })
    })
}
async fn spoken_words(c: &C, u: &User, r: &Reply) -> String {
    match &r.att.speak {
        Some(Speak::Text(s)) => s.clone(),
        _ => crate::base::spoken::spoken_version(&r.text, r.buttons(), Some(gist_for(c.db().clone(), u.clone()))).await,
    }
}
fn later<F>(ms: u64, f: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    tokio::spawn(async move {
        tokio::time::sleep(StdDuration::from_millis(ms)).await;
        f.await;
    });
}

fn send(c: C, r: Reply, spoken: bool) -> BoxFuture<'static, Result<()>> {
    Box::pin(async move {
        let u = user_of(&c).await?;
        let action = r.att.action.clone().unwrap_or_default();
        if r.att.action.is_some() && quick(&action).is_some() && action != "pip.things" {
            let (c2, u2) = (c.clone(), u.clone());
            later(800, async move {
                let _ = pip_check(c2, u2).await;
            });
        }
        {
            let (api, db, name) = (c.api().clone(), c.db().clone(), c.me_username());
            tokio::spawn(async move { ensure_pip(&api, &db, &name).await });
        }
        let st = if u.pref("calm") == &Value::Bool(true) { None } else { pip_sticker(r.att.sticker.as_deref()) };
        if let Some(st) = st {
            let _ = c.reply_with("sendSticker", "sticker", Value::String(st)).await;
        }
        let remove = if !r.buttons().is_empty() { None } else { clear_old(&c).await? };
        let private = c.chat_type() == Some("private");
        if let Some(dice) = r.att.dice.clone().filter(|d| !d.is_empty()) {
            let m = c.reply_with("sendDice", "emoji", Value::String(dice.clone())).await.ok();
            match m.as_ref().and_then(|m| field(Some(m), "dice")) {
                Some(d) => {
                    let v = int(Some(d), "value").unwrap_or(0);
                    let c2 = c.clone();
                    later(3200, async move {
                        let _ = c2.reply(&dice_says(&dice, v), Map::new()).await;
                    });
                }
                None => {
                    c.reply(&to_plain(&r.text), Map::new()).await?;
                }
            }
            return Ok(());
        }
        /* A quick log: a reaction on their own message, and words only when there's more to say than "logged". */
        let react = r.att.react.clone().or_else(|| quick(&action).map(str::to_string));
        if let (Some(q), Some(message)) = (react.filter(|q| !q.is_empty()), c.message())
            && private
            && !spoken
            && u.pref("reactions") != &Value::Bool(false)
        {
            let reacted = c
                .api()
                .call("setMessageReaction", json!({ "chat_id": c.chat_id(), "message_id": message.get("message_id"), "reaction": [{ "type": "emoji", "emoji": q }] }))
                .await
                .is_ok();
            if reacted && only_confirms(&r) {
                if !truthy(u.pref("reactHint")) {
                    c.db().query("UPDATE users SET prefs = prefs || '{\"reactHint\":true}'::jsonb WHERE id=$1", params![u.id]).await?;
                    let text = to_html(&format!("{}\n\nFor quick logs like this I'll just react from now on. Say \"undo\" if I got one wrong, or \"reply to my logs\" if you'd rather have words.", r.text));
                    let _ = c.reply(&text, obj! { "parse_mode" => "HTML", "reply_markup" => kb(&r) }).await;
                }
                let (sh, id) = (c.sh.clone(), u.id);
                later(1500, async move {
                    let _ = sh.refresh_home(id, false).await;
                });
                return Ok(());
            }
        }
        if let Some(img) = &r.att.image {
            let ext = img.mime.split('/').nth(1).unwrap_or("jpg");
            let photo = InputFile::new(b64(&img.data), format!("lifeline.{ext}"));
            let cap = if js_len(&r.text) <= 1000 && r.att.file.is_none() { r.text.clone() } else { String::new() };
            let has = !cap.is_empty();
            let first = obj! { "caption" => has.then(|| to_html(&cap)), "parse_mode" => "HTML", "reply_markup" => if has { kb(&r) } else { None } };
            if c.reply_file("sendPhoto", "photo", photo.clone(), first).await.is_err() {
                c.reply_file("sendPhoto", "photo", photo, obj! { "caption" => has.then(|| to_plain(&cap)) }).await?;
            }
            if has {
                return Ok(());
            }
        }
        if let Some(f) = &r.att.file {
            let doc = InputFile::new(b64(&f.data), f.name.clone());
            let cap = if js_len(&to_plain(&r.text)) <= 1000 { r.text.clone() } else { String::new() };
            let has = !cap.is_empty();
            let first = obj! { "caption" => has.then(|| to_html(&cap)), "parse_mode" => "HTML", "reply_markup" => if has { kb(&r) } else { None } };
            let ok = match c.reply_file("sendDocument", "document", doc.clone(), first).await {
                Ok(_) => true,
                Err(_) => match c.reply_file("sendDocument", "document", doc, obj! { "caption" => has.then(|| to_plain(&cap)) }).await {
                    Ok(_) => true,
                    Err(e) => {
                        warn!(err = %e.desc_or_message(), "file send failed");
                        false
                    }
                },
            };
            if has && ok {
                return Ok(());
            }
        }
        let always = u.pref("voiceReplies").as_str() == Some("always");
        /* Long, structured answers as a rich message (headings, lists, tables); plain HTML if Telegram won't take it. */
        if wants_rich(&r) && private && u.pref("rich") != &Value::Bool(false) && r.att.celebrate != Some(true) {
            let msg = c.message().or_else(|| field(c.callback_query(), "message"));
            let thread = if field(msg, "is_topic_message").is_some_and(truthy) { int(msg, "message_thread_id") } else { None };
            if c.sh.send_rich(json!(c.chat_id()), &r, thread).await {
                if wants_voice(&u.prefs, &r, spoken) {
                    let words = spoken_words(&c, &u, &r).await;
                    send_voice(&c, &u, &words, speak_flag(&r) || always).await;
                }
                return Ok(());
            }
        }
        let parts = chunks(&r.text, 4000);
        /* Confetti only for a real milestone, only one-to-one, never in calm mode. */
        let effect = r.att.celebrate == Some(true) && u.pref("calm") != &Value::Bool(true) && private;
        for (i, part) in parts.iter().enumerate() {
            let markup = if i == parts.len() - 1 { kb(&r).or_else(|| remove.clone()) } else { None };
            let base = obj! { "parse_mode" => "HTML", "reply_markup" => markup.clone(), "link_preview_options" => no_preview() };
            let html = to_html(part);
            let first = if i == 0 && effect {
                match c.reply(&html, merge(base.clone(), obj! { "message_effect_id" => CONFETTI })).await {
                    Ok(v) => Ok(v),
                    Err(_) => c.reply(&html, base).await,
                }
            } else {
                c.reply(&html, base).await
            };
            if first.is_err() {
                c.reply(&to_plain(part), obj! { "reply_markup" => markup }).await?;
            }
        }
        if wants_voice(&u.prefs, &r, spoken) {
            let words = spoken_words(&c, &u, &r).await;
            send_voice(&c, &u, &words, speak_flag(&r) || always).await;
        }
        // Something was kept or changed (it can be undone): the dashboard picture catches up in a moment.
        if r.buttons().iter().any(|b| js_re!(r"^undo:", "").test(&b.data)) {
            let (sh, id) = (c.sh.clone(), u.id);
            later(1500, async move {
                let _ = sh.refresh_home(id, false).await;
            });
        }
        Ok(())
    })
}
async fn say(c: &C, text: &str, extra: Map<String, Value>) -> Result<()> {
    let u = user_of(c).await?;
    let t = crate::base::voice::polish(text, crate::base::voice::VoiceOpts { persona: crate::base::voice::persona_of(&u.prefs), from_model: false });
    if c.reply(&to_html(&t), merge(obj! { "parse_mode" => "HTML", "link_preview_options" => no_preview() }, extra.clone())).await.is_err() {
        c.reply(&to_plain(&t), extra).await?;
    }
    Ok(())
}

/// Long work shows its steps in one small message that updates in place, the way a person says "on it": each step
/// ticks over as it finishes, and at the end it settles to "Completed N steps". Short replies never see it.
#[derive(Default)]
struct StepsState {
    msg_id: Option<i64>,
    sent: Option<SharedFut<BoxFuture<'static, ()>>>,
    done: Vec<String>,
    current: Option<String>,
}
#[derive(Clone)]
struct Steps {
    c: C,
    st: Arc<Mutex<StepsState>>,
}
impl Steps {
    fn new(c: &C) -> Steps {
        Steps { c: c.clone(), st: Arc::new(Mutex::new(StepsState::default())) }
    }
    fn lock(&self) -> std::sync::MutexGuard<'_, StepsState> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn draw(s: &StepsState) -> String {
        let mut items: Vec<String> = s.done.iter().map(|d| format!("{d}, done")).collect();
        if let Some(cur) = s.current.as_ref().filter(|c| !c.is_empty()) {
            items.push(format!("{cur}…"));
        }
        let n = items.len();
        let mut lines = vec!["<i>Working on it</i>".to_string()];
        lines.extend(items.iter().enumerate().map(|(i, t)| format!("{} {}", if i == n - 1 { "└" } else { "├" }, to_html(t))));
        lines.join("\n")
    }
    async fn step(self, text: String) {
        enum Next {
            Wait(SharedFut<BoxFuture<'static, ()>>),
            Edit(i64, String),
        }
        let next = {
            let mut s = self.lock();
            if let Some(cur) = s.current.take().filter(|c| !c.is_empty()) {
                s.done.push(cur);
            }
            s.current = Some(text);
            match s.msg_id {
                None => {
                    if s.sent.is_none() {
                        let (c, st, body) = (self.c.clone(), self.st.clone(), Steps::draw(&s));
                        let fut: BoxFuture<'static, ()> = Box::pin(async move {
                            if let Ok(m) = c.reply(&body, obj! { "parse_mode" => "HTML" }).await {
                                st.lock().unwrap_or_else(|e| e.into_inner()).msg_id = int(Some(&m), "message_id");
                            }
                        });
                        s.sent = Some(fut.shared());
                    }
                    Next::Wait(s.sent.clone().expect("set above"))
                }
                Some(id) => Next::Edit(id, Steps::draw(&s)),
            }
        };
        match next {
            Next::Wait(f) => f.await,
            Next::Edit(id, body) => {
                let _ = self.c.api().call("editMessageText", json!({ "chat_id": self.c.chat_id(), "message_id": id, "text": body, "parse_mode": "HTML" })).await;
            }
        }
        self.c.chat_action("typing").await;
    }
    async fn done(&self) {
        let (id, n) = {
            let mut s = self.lock();
            let Some(id) = s.msg_id else { return };
            if let Some(cur) = s.current.clone().filter(|c| !c.is_empty()) {
                s.done.push(cur);
            }
            (id, s.done.len())
        };
        let text = format!("<i>Completed {n} step{}</i>", if n == 1 { "" } else { "s" });
        let _ = self.c.api().call("editMessageText", json!({ "chat_id": self.c.chat_id(), "message_id": id, "text": text, "parse_mode": "HTML" })).await;
    }
    fn as_fn(&self) -> StepFn {
        let me = self.clone();
        Arc::new(move |t: String| Box::pin(me.clone().step(t)))
    }
}

/// A live draft for a model answer that's being written: plain text while it streams, the real reply replaces it.
struct Live {
    draft: Option<DraftFn>,
    stop: Option<CancellationToken>,
    end: Box<dyn FnOnce() + Send>,
}
fn draft_for(c: &C) -> Live {
    let sh = c.sh.clone();
    if !sh.draft_works.load(Ordering::SeqCst) || c.chat_type() != Some("private") {
        return Live { draft: None, stop: None, end: Box::new(|| {}) };
    }
    let chat_id = c.chat_id();
    let id: i64 = 1 + (crate::js::math_random() * 2_000_000_000.0).floor() as i64;
    let key = format!("{chat_id}:{id}");
    let token = CancellationToken::new();
    sh.stops.lock().unwrap_or_else(|e| e.into_inner()).insert(key.clone(), token.clone());
    let msg = c.message();
    let thread = if field(msg, "is_topic_message").is_some_and(truthy) { int(msg, "message_thread_id") } else { None };
    let ended = Arc::new(AtomicBool::new(false));
    let (e2, sh2) = (ended.clone(), sh.clone());
    let t = crate::intent::providers::throttle(
        Arc::new(move |text: String| {
            if e2.load(Ordering::SeqCst) || js_trim(&text).is_empty() {
                return;
            }
            let mut p = obj! { "chat_id" => chat_id, "draft_id" => id, "text" => js_slice(&to_plain(&text), 0, Some(4000)), "can_stop" => true };
            if let Some(th) = thread.filter(|t| *t != 0) {
                p.insert("message_thread_id".into(), json!(th));
            }
            let (e3, sh3) = (e2.clone(), sh2.clone());
            tokio::spawn(async move {
                if let Err(e) = sh3.api.call("sendMessageDraft", Value::Object(p)).await {
                    if js_re!(r"method|not found|unknown", "i").test(&description(&e)) {
                        sh3.draft_works.store(false, Ordering::SeqCst);
                    }
                    e3.store(true, Ordering::SeqCst);
                }
            });
        }),
        500,
    );
    let cancel = t.cancel.clone();
    Live {
        draft: Some(t.push.clone()),
        stop: Some(token),
        end: Box::new(move || {
            ended.store(true, Ordering::SeqCst);
            cancel();
            sh.stops.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
        }),
    }
}

async fn show_panel(c: &C, u: &User, key: &str) -> Result<()> {
    let r = panel(c.db(), u, key, Utc::now()).await?;
    let Some(p) = r.panel else { return Ok(()) };
    if let Some(png) = c.sh.picture(u, p.card.as_deref()).await {
        let (caption, more) = fit(&p.text, key);
        let m = c
            .reply_file("sendPhoto", "photo", InputFile::new(png, "lifeline.png"), obj! { "caption" => to_html(&caption), "parse_mode" => "HTML", "reply_markup" => to_kb(&rows_with(&p.rows, more)) })
            .await
            .ok();
        if let Some(m) = m {
            if p.card.as_deref() == Some("home") {
                let sig = c.sh.home_signature(u.id).await?;
                c.sh.remember_home(u.id, int(field(Some(&m), "chat"), "id").unwrap_or(0), int(Some(&m), "message_id").unwrap_or(0), &sig).await?;
            }
            return Ok(());
        }
    }
    if c.reply(&to_html(&p.text), obj! { "parse_mode" => "HTML", "reply_markup" => to_kb(&p.rows), "link_preview_options" => no_preview() }).await.is_err() {
        c.reply(&to_plain(&p.text), obj! { "reply_markup" => to_kb(&p.rows) }).await?;
    }
    Ok(())
}

/// /doctor: which ways into the website are on, and whether app notifications can go out.
async fn web_ways_line() -> String {
    let m = crate::base::auth::sign_in_methods("bot").await;
    let ways: [(&str, &str, &str); 5] = [("Google", "google", "set GOOGLE_CLIENT_ID"), ("Apple", "apple", "set APPLE_CLIENT_ID"), ("text code", "sms", "needs SMS"), ("iMessage code", "imessage", "needs iMessage"), ("email code", "email", "needs email sending")];
    let on_of = |k: &str| m.get(k).is_some_and(truthy);
    let on: Vec<&str> = ways.iter().filter(|(_, k, _)| on_of(k)).map(|(n, _, _)| *n).collect();
    let off: Vec<String> = ways.iter().filter(|(_, k, _)| !on_of(k)).map(|(n, _, why)| format!("{n} ({why})")).collect();
    format!(
        "Website sign-in: Telegram{}.{} App notifications: {}.",
        if on.is_empty() { String::new() } else { format!(", {}", on.join(", ")) },
        if off.is_empty() { String::new() } else { format!(" Off: {}.", off.join(", ")) },
        if crate::base::webpush::push_on() { "on".to_string() } else { format!("off ({})", crate::base::webpush::vapid_problem().unwrap_or_else(|| "null".into())) }
    )
}

/// A file the person sent, or None if Telegram won't give it (over 20 MB, gone, network).
async fn download(c: &C) -> Option<Vec<u8>> {
    let r: Result<Option<Vec<u8>>> = async {
        let f = c.get_file().await?;
        let url = c.api().file_url(text_of(Some(&f), "file_path").unwrap_or("undefined"));
        let r = crate::base::http::client().get(url).timeout(StdDuration::from_secs(60)).send().await?;
        Ok(if r.status().is_success() { Some(r.bytes().await?.to_vec()) } else { None })
    }
    .await;
    match r {
        Ok(b) => b,
        Err(e) => {
            warn!(err = %e, "telegram download failed");
            None
        }
    }
}

async fn first_user_id(c: &C) -> Result<Option<i64>> {
    Ok(c.db().one("SELECT min(id) AS id FROM users", params![]).await?.and_then(|r| r.i64("id")))
}

/// `bot.command(...)`: the command at the very start of a message (with this bot's @name, or none) and what follows it.
fn command_of(c: &C) -> Option<(String, String)> {
    let msg = c.message().or_else(|| c.up("channel_post"))?;
    let ents = field(Some(msg), "entities").and_then(Value::as_array)?;
    if !ents.iter().any(|e| text_of(Some(e), "type") == Some("bot_command")) {
        return None;
    }
    let txt = text_of(Some(msg), "text").or_else(|| text_of(Some(msg), "caption")).unwrap_or("");
    let e = ents.iter().find(|e| text_of(Some(e), "type") == Some("bot_command") && int(Some(e), "offset") == Some(0))?;
    let cmd = js_slice(txt, 1, Some(int(Some(e), "length").unwrap_or(0) as isize));
    let rest = || js_slice(txt, js_len(&cmd) as isize + 1, None).trim_start_matches(|ch: char| ch.is_whitespace() || ch == '\u{feff}').to_string();
    if KNOWN_COMMANDS.contains(&cmd.as_str()) {
        return Some((cmd.clone(), rest()));
    }
    let (name, target) = cmd.split_once('@')?;
    if target.to_lowercase() != c.me_username().to_lowercase() || !KNOWN_COMMANDS.contains(&name) {
        return None;
    }
    Some((name.to_string(), rest()))
}
/// Every name registered with `bot.command`, in the TypeScript's order.
const KNOWN_COMMANDS: [&str; 36] = [
    "start", "menu", "home", "settings", "scout", "help", "everything", "all", "features", "app", "web", "website", "play", "game", "games", "voice", "circle", "what", "pip", "stats", "doctor", "persona", "usage",
    "pending", "undo", "memory", "audit", "link", "today", "lists", "trips", "hackathons", "money", "cycle", "track", "jobs",
];
/// The commands that just say something to the handler.
fn command_text(cmd: &str) -> Option<&'static str> {
    Some(match cmd {
        "pending" => "pending",
        "undo" => "undo",
        "memory" => "what do you know about me",
        "audit" => "/audit",
        "link" => "link",
        "today" => "today",
        "lists" => "my lists",
        "trips" => "trip",
        "hackathons" => "any hackathons for me",
        "money" => "how much did I spend this week",
        "cycle" => "where am I in my cycle",
        "track" => "what am I tracking",
        "jobs" => "what jobs did you find",
        _ => return None,
    })
}

/* ---------------------------------------------------------------- the middleware, in grammY's order */

async fn handle_update(c: C) -> Result<()> {
    /* Groups, channels and guest calls never reach anything personal: they're answered here and stop. */
    if let Some(stopped) = c.up("stopped_message_generation") {
        let key = format!("{}:{}", field(field(Some(stopped), "chat"), "id").map(|v| pref_string(v).unwrap_or_default()).unwrap_or_else(|| "undefined".into()), field(Some(stopped), "draft_id").map(|v| pref_string(v).unwrap_or_default()).unwrap_or_else(|| "undefined".into()));
        if let Some(t) = c.sh.stops.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
            t.cancel();
        }
        return Ok(());
    }
    if let Some(vote) = c.up("poll_answer") {
        if let Some(u) = field(Some(vote), "user") {
            let ids: Vec<i64> = field(Some(vote), "option_ids").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_i64).collect()).unwrap_or_default();
            let _ = grp::record_vote(c.db(), text_of(Some(vote), "poll_id").unwrap_or(""), &person(u), &ids).await;
        }
        return Ok(());
    }
    if c.up("guest_message").is_some() {
        if let Err(e) = on_guest(&c).await {
            warn!(err = %e, "guest answer failed");
        }
        return Ok(());
    }
    match c.chat_type() {
        Some("group") | Some("supergroup") => {
            if let Err(e) = on_group(&c).await {
                warn!(err = %e, "group message failed");
            }
            return Ok(());
        }
        Some("channel") => return Ok(()),
        _ => {}
    }

    let Some(id) = c.sender_id() else { return Ok(()) };
    if crate::base::circle::admit(c.db(), id).await? == crate::base::circle::Admission::Full {
        if c.message().is_some() {
            c.reply(&crate::base::circle::full_message(), Map::new()).await?;
        } else if c.callback_query().is_some() {
            c.answer_text("The circle is full right now.").await;
        }
        return Ok(());
    }

    if let Some((cmd, m)) = command_of(&c)
        && on_command(&c, &cmd, &m).await?
    {
        return Ok(());
    }
    if let Some(message) = c.message().cloned() {
        let has = |k: &str| field(Some(&message), k).is_some();
        if has("voice") || has("audio") || has("video_note") {
            return on_voice(&c, &message).await;
        }
        if has("photo") {
            return on_picture(&c, &message, "image/jpeg").await;
        }
        if let Some(doc) = field(Some(&message), "document") {
            let mime = text_of(Some(doc), "mime_type").unwrap_or("").to_string();
            if js_re!(r"^image\/(jpeg|png|webp|heic|heif)$", "").test(&mime) {
                return on_picture(&c, &message, &mime).await;
            }
            return on_ics(&c, doc).await;
        }
        if let Some(loc) = field(Some(&message), "location") {
            return on_location(&c, loc).await;
        }
        if let Some(text) = text_of(Some(&message), "text") {
            if on_city_text(&c, text).await? {
                return Ok(());
            }
            return on_text(&c, &message, text).await;
        }
        return Ok(());
    }
    if let Some(loc) = field(c.up("edited_message"), "location").cloned() {
        return on_live_location(&c, &loc).await;
    }
    if let Some(data) = text_of(c.callback_query(), "data").map(str::to_string) {
        return on_callback(&c, &data).await;
    }
    if let Some(bc) = c.up("business_connection").cloned() {
        return on_business_connection(&c, &bc).await;
    }
    if let Some(m) = c.up("business_message").cloned() {
        return on_business_message(&c, &m).await;
    }
    Ok(())
}

/// The bot's commands. false when the name isn't one of them (the message goes on to the text handlers).
async fn on_command(c: &C, cmd: &str, m: &str) -> Result<bool> {
    let db = c.db();
    match cmd {
        "start" => {
            let u = user_of(c).await?;
            let payload = js_trim(m).to_string();
            if let Some(id) = payload.strip_prefix("link_") {
                let what = crate::base::weblogin::web_login_purpose(id);
                let Some(what) = what.filter(|w| w.purpose == "link") else {
                    say(c, "That link has expired. Go back to the page and press the button again; it lasts five minutes.", Map::new()).await?;
                    return Ok(true);
                };
                let mut k = Keyboard::new();
                k.text("Yes, add it", &format!("weblogin:yes:{id}")).text("No", &format!("weblogin:no:{id}"));
                let whose = what.for_name.filter(|n| !n.is_empty()).map(|n| format!("{n}'s")).unwrap_or_else(|| "a".into());
                say(c, &format!("Add this Telegram account to {whose} lifeline account on the web? Everything you tell me here would then go into that account. Only say yes if it's your own account and you just pressed the button yourself."), obj! { "reply_markup" => k.to_value() }).await?;
                return Ok(true);
            }
            if let Some(id) = payload.strip_prefix("web_") {
                if !crate::base::weblogin::web_login_exists(id) || crate::base::weblogin::web_login_purpose(id).map(|w| w.purpose) != Some("signin") {
                    say(c, "That sign-in link has expired. Go back to the page and press the button again; it lasts five minutes.", Map::new()).await?;
                    return Ok(true);
                }
                let mut k = Keyboard::new();
                k.text("Yes, sign me in", &format!("weblogin:yes:{id}")).text("No", &format!("weblogin:no:{id}"));
                say(c, "Sign in to lifeline on the web? Only say yes if you just pressed the button yourself, on your own device.", obj! { "reply_markup" => k.to_value() }).await?;
                return Ok(true);
            }
            let first = u.name.as_deref().filter(|n| !n.is_empty()).map(|n| n.split(' ').next().unwrap_or("").to_string());
            if !truthy(u.pref("onboarded")) {
                ensure_pip(c.api(), db, &c.me_username()).await;
                if let Some(hi) = pip_sticker(Some("hello")) {
                    let _ = c.reply_with("sendSticker", "sticker", Value::String(hi)).await;
                }
                let mut k = Keyboard::new();
                for (i, (l, z)) in TZ_CHOICES.iter().enumerate() {
                    k.text(l, &format!("ob:tz:{z}"));
                    if i % 3 == 2 {
                        k.row();
                    }
                }
                k.text("Somewhere else", "ob:tz:other").primary();
                let hello = match first.filter(|f| !f.is_empty()) {
                    Some(f) => format!("{f}, hello"),
                    None => "Hello".into(),
                };
                let text = [
                    format!("{hello}. I'm lifeline, a personal assistant for everyday life. I keep your calendar, reminders and lists, your medication and cycle, sleep and anything else you track, what you spend and who owes you, your trips, your paperwork and the people you mean to call. I can also look out for you on the way home."),
                    "You talk to me the way you'd text a friend. No commands to learn. I stay quiet unless something matters, and anything that moves money, deletes, or reaches someone else waits for your yes.".to_string(),
                    "One thing first: where are you? Tap a city near you, or \"Somewhere else\" and type yours. That sets your clock and your currency, so \"tomorrow at 9\" means your 9.".to_string(),
                ]
                .join("\n\n");
                say(c, &text, obj! { "reply_markup" => k.to_value() }).await?;
                return Ok(true);
            }
            if !truthy(u.pref("kbCleared")) {
                db.query("UPDATE users SET prefs = prefs || '{\"kbCleared\":true}'::jsonb WHERE id=$1", params![u.id]).await?;
                if let Ok(m) = c.reply("…", obj! { "reply_markup" => json!({ "remove_keyboard": true }) }).await {
                    let _ = c.api().call("deleteMessage", json!({ "chat_id": field(field(Some(&m), "chat"), "id"), "message_id": m.get("message_id") })).await;
                }
            }
            show_panel(c, &u, "home").await?;
        }
        "menu" | "home" => show_panel(c, &user_of(c).await?, "home").await?,
        "settings" => show_panel(c, &user_of(c).await?, "settings").await?,
        "scout" => say(c, SCOUT_ASK, obj! { "reply_markup" => force_reply("a niche, and what you want from it") }).await?,
        "help" => say(c, &crate::intent::index::full_help(), Map::new()).await?,
        "everything" | "all" | "features" => {
            let _u = user_of(c).await?;
            c.reply(&to_html(&crate::intent::capabilities::everything_index()), obj! { "parse_mode" => "HTML", "reply_markup" => drawers(), "link_preview_options" => no_preview() }).await?;
        }
        "app" | "web" | "website" => {
            let u = user_of(c).await?;
            let r = handle_message(db, &u, "open the app", MsgOpts::new(Channel::Telegram)).await?;
            send(c.clone(), r, false).await?;
        }
        "play" | "game" | "games" => show_panel(c, &user_of(c).await?, "play").await?,
        "voice" => show_panel(c, &user_of(c).await?, "settings").await?,
        "circle" => {
            let u = user_of(c).await?;
            let first = first_user_id(c).await?;
            if !crate::base::circle::is_owner(c.sender_id().unwrap_or(0), u.id, first) {
                say(c, &format!("This is a circle of up to {} people. Only the person who runs it can see who's in.", config().max_users), Map::new()).await?;
                return Ok(true);
            }
            say(c, &crate::base::circle::circle_summary(db).await?, Map::new()).await?;
        }
        "what" => {
            let u = user_of(c).await?;
            say(c, &crate::intent::capabilities::overview(u.name.as_deref()), Map::new()).await?;
        }
        "pip" => {
            let u = user_of(c).await?;
            let line = crate::intent::model::draft_reply(db, &u, &format!("Time: {}", iso(&Utc::now())), Some(PIP_PROMPT)).await?;
            ensure_pip(c.api(), db, &c.me_username()).await;
            let poses = ["hello", "noted", "ontoit", "later", "thinking"];
            let pose = poses[(crate::js::math_random() * 5.0).floor() as usize % 5];
            if let Some(st) = pip_sticker(Some(pose)) {
                let _ = c.reply_with("sendSticker", "sticker", Value::String(st)).await;
            }
            let text = line.unwrap_or_else(|| crate::base::pip::pip_line("idle", Some(&u), Utc::now()));
            say(c, &text, Map::new()).await?;
        }
        "stats" => {
            // The six numbers from the audit: on time, delivered, first wins, notifications on, week 4, cost. Owner only.
            let su = user_of(c).await?;
            let first = first_user_id(c).await?;
            if !crate::base::circle::is_owner(c.sender_id().unwrap_or(0), su.id, first) {
                say(c, "Those numbers are for whoever runs lifeline. Ask me \"what did you do for me this week\" for yours.", Map::new()).await?;
                return Ok(true);
            }
            let s = crate::base::health::stats(db, Utc::now()).await?;
            say(c, &crate::base::health::stats_text(&s), Map::new()).await?;
        }
        "doctor" => on_doctor(c).await?,
        "persona" => {
            let u = user_of(c).await?;
            let cur = if truthy(u.pref("personaCustom")) {
                "your own".to_string()
            } else {
                persona_label(&pref_string(u.pref("persona")).unwrap_or_else(|| "plain".into())).unwrap_or("Plain").to_string()
            };
            say(c, &format!("Right now I talk {cur}. Pick another, or describe one in your words, like \"talk like a tired pirate\"."), obj! { "reply_markup" => persona_kb("persona:") }).await?;
        }
        "usage" => {
            let u = user_of(c).await?;
            let spent = crate::base::budget::spent_today(db, u.id).await?;
            say(c, &format!("Model spend in the last day: ${} of ${}.", to_fixed(spent, 3), js_num_str(config().daily_model_budget_usd)), Map::new()).await?;
        }
        other => {
            let Some(text) = command_text(other) else { return Ok(false) };
            let u = user_of(c).await?;
            let r = handle_message(db, &u, text, MsgOpts::new(Channel::Telegram)).await?;
            send(c.clone(), r, false).await?;
        }
    }
    Ok(true)
}

async fn on_doctor(c: &C) -> Result<()> {
    use crate::intent::providers::{diagnostics, models_in_use, provider_chain};
    // What runs underneath (models, keys, providers) is for whoever runs lifeline, not for everyone in the circle.
    let du = user_of(c).await?;
    let first = first_user_id(c).await?;
    if !crate::base::circle::is_owner(c.sender_id().unwrap_or(0), du.id, first) {
        say(c, "That's a check for whoever runs lifeline. If something isn't working for you, tell me what happened and I'll do what I can, or pass it on to them.", Map::new()).await?;
        return Ok(());
    }
    c.chat_action("typing").await;
    let chain = provider_chain();
    let age = |t: Option<i64>| match t.filter(|t| *t != 0) {
        Some(t) => {
            let d = (now_ms() - t) as f64;
            if d < 90_000.0 { format!("{}s ago", js_num_str(js_round(d / 1000.0))) } else { format!("{} min ago", js_num_str(js_round(d / 60_000.0))) }
        }
        None => "never".into(),
    };
    let diag = diagnostics();
    let cfg = config();
    let models = if chain.is_empty() {
        "none set, so I only understand plain shapes".to_string()
    } else {
        chain
            .iter()
            .map(|p| match *p {
                "openai" => format!("openai ({})", models_in_use().0),
                "gemini" => format!("gemini ({})", models_in_use().1),
                p => p.to_string(),
            })
            .collect::<Vec<_>>()
            .join(", then ")
    };
    let mut lines = vec![
        format!("Models, in the order I try them: {models}."),
        format!(
            "Last good answer: {}{}. Last failure: {}.",
            age(diag.last_ok_at),
            diag.last_provider.as_deref().filter(|p| !p.is_empty()).map(|p| format!(" ({p})")).unwrap_or_default(),
            age(diag.last_error_at)
        ),
    ];
    lines.extend(diag.errors.iter().map(|(_, e)| format!("  {e}")));
    lines.push(String::new());
    lines.extend(crate::base::media::ability_lines());
    lines.push(crate::base::media::probe_voice().await);
    lines.push(String::new());
    let email_in = if !cfg.resend_key.is_empty() && !cfg.resend_webhook_secret.is_empty() {
        if cfg.inbound_email.is_empty() { "on, address not set (INBOUND_EMAIL)".to_string() } else { cfg.inbound_email.clone() }
    } else {
        "off (RESEND_API_KEY and RESEND_WEBHOOK_SECRET)".into()
    };
    let imessage = if cfg.imessage_provider.is_empty() {
        "off (see docs/IMESSAGE.md)".to_string()
    } else {
        format!("{}{}", cfg.imessage_provider, if cfg.imessage_address.is_empty() { String::new() } else { format!(", {}", cfg.imessage_address) })
    };
    lines.push(format!("Places: {}. Email in: {email_in}. iMessage: {imessage}.", crate::base::ways::active_places()));
    let web = crate::base::ways::web_address();
    lines.push(format!(
        "Server address: {}. Website: {}.",
        if cfg.public_url.is_empty() { "not set (PUBLIC_URL)" } else { &cfg.public_url },
        if web.is_empty() { "not set (WEB_URL)" } else { &web }
    ));
    lines.push(web_ways_line().await);
    lines.push(crate::base::webpush::push_problems_line(c.db()).await?);
    lines.push(format!(
        "Guest calls from other chats: {}. App inside Telegram: {}.",
        if field(Some(&c.me), "supports_guest_queries").is_some_and(truthy) { "on" } else { "off (turn on guest mode in @BotFather)" },
        if js_re!(r"^https:", "").test(&web) { "on" } else { "off (WEB_URL must be https)" }
    ));
    c.reply(&lines.join("\n"), obj! { "link_preview_options" => no_preview() }).await?;
    Ok(())
}

async fn on_voice(c: &C, message: &Value) -> Result<()> {
    if !media_abilities().hear {
        return say(c, "I can't listen to voice notes on this server yet. Type it for now.", Map::new()).await;
    }
    let u = user_of(c).await?;
    if !allow("hear", u.id) {
        return say(c, "That's a lot of voice notes for one day. Type it for now; I'll be listening again tomorrow.", Map::new()).await;
    }
    let msg = Some(message);
    let size = ["voice", "audio", "video_note"].iter().find_map(|k| field(field(msg, k), "file_size").and_then(Value::as_f64)).unwrap_or(0.0);
    if size > 19_000_000.0 {
        return say(c, "That recording's too long for me. Keep voice notes under ten minutes or so?", Map::new()).await;
    }
    c.chat_action("typing").await;
    let Some(audio) = download(c).await else {
        return say(c, "I couldn't fetch that voice note from Telegram. Send it again?", Map::new()).await;
    };
    let is_note = field(msg, "video_note").is_some();
    let mime = if is_note { "video/mp4".to_string() } else { text_of(field(msg, "audio"), "mime_type").unwrap_or("audio/ogg").to_string() };
    let text = crate::base::media::transcribe(audio, if is_note { "note.mp4" } else { "voice.ogg" }, &mime).await;
    let Some(text) = text.filter(|t| !t.is_empty()) else {
        return say(c, "I couldn't make out that voice note. Once more, or type it?", Map::new()).await;
    };
    // First what I heard (folded away when it's long), then the answer in text, then the answer spoken.
    let heard = to_html(&if js_len(&text) > 3000 { format!("{}…", js_slice(&text, 0, Some(3000))) } else { text.clone() });
    let body = if js_len(&text) > 280 { format!("<b>You said</b>\n<blockquote expandable>{heard}</blockquote>") } else { format!("<b>You said:</b> <i>{heard}</i>") };
    let rp = json!({ "message_id": message.get("message_id"), "allow_sending_without_reply": true });
    if c.reply(&body, obj! { "parse_mode" => "HTML", "reply_parameters" => rp }).await.is_err() {
        let _ = c.reply(&format!("You said: {}", js_slice(&text, 0, Some(900))), Map::new()).await;
    }
    let steps = Steps::new(c);
    let live = draft_for(c);
    let c2 = c.clone();
    let note: StepFn = Arc::new(move |t: String| {
        let c = c2.clone();
        Box::pin(async move {
            let _ = c.reply(&to_html(&t), obj! { "parse_mode" => "HTML" }).await;
        })
    });
    let mut opts = MsgOpts::new(Channel::Telegram);
    opts.voice = true;
    opts.progress = Some(steps.as_fn());
    opts.note = Some(note);
    opts.draft = live.draft.clone();
    opts.stop = live.stop.clone();
    let r: Result<()> = async {
        let reply = handle_message(c.db(), &u, &text, opts).await?;
        send(c.clone(), reply, true).await
    }
    .await;
    (live.end)();
    r?;
    steps.done().await;
    Ok(())
}

/* Photos: what's in it, an answer to the caption, and an offer to keep what matters. */
async fn on_picture(c: &C, message: &Value, mime: &str) -> Result<()> {
    let u = user_of(c).await?;
    let msg = Some(message);
    let size = field(field(msg, "document"), "file_size")
        .or_else(|| field(field(msg, "photo").and_then(|p| p.as_array()).and_then(|a| a.last()), "file_size"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    if size > 15_000_000.0 {
        return say(c, "That picture's too big for me. Send it as a photo rather than a file?", Map::new()).await;
    }
    c.chat_action("typing").await;
    let Some(img) = download(c).await else {
        return say(c, "I couldn't fetch that picture from Telegram. Send it again?", Map::new()).await;
    };
    let caption = text_of(msg, "caption").unwrap_or("").to_string();
    let r = handle_photo(c.db(), &u, img, mime, &caption, Channel::Telegram).await?;
    send(c.clone(), r, false).await
}

async fn on_ics(c: &C, doc: &Value) -> Result<()> {
    let name = text_of(Some(doc), "file_name");
    if !js_re!(r"\.ics$", "i").test(name.unwrap_or("")) {
        return say(c, "I can read calendar files (.ics) and put the events in your calendar. Other files I can't do anything with yet.", Map::new()).await;
    }
    if field(Some(doc), "file_size").and_then(Value::as_f64).unwrap_or(0.0) > 2_000_000.0 {
        return say(c, "That file's over 2 MB, which is more calendar than I can take in one go.", Map::new()).await;
    }
    let u = user_of(c).await?;
    let f = c.get_file().await?;
    let url = c.api().file_url(text_of(Some(&f), "file_path").unwrap_or("undefined"));
    let ics = crate::base::http::client().get(url).send().await?.text().await?;
    let ctx = Ctx::new(c.db().clone(), u, Utc::now()).with_source(format!("[ics {}]", name.unwrap_or("undefined")));
    let d = propose(&ctx, "calendar.import_ics", json!({ "ics": ics })).await?;
    send(c.clone(), render_decision(&d), false).await
}

/// After "Somewhere else": a city name or a shared location finishes the first step, then the voice question.
async fn finish_place(c: &C, u: &User, place: Option<crate::base::geo::Place>) -> Result<()> {
    let Some(place) = place else {
        return say(c, "I couldn't find that place. Try the city with its country, like \"Porto, Portugal\".", Map::new()).await;
    };
    let mut prefs = u.prefs.clone();
    prefs.insert("awaitingCity".into(), Value::Bool(false));
    if let Some(country) = place.country.clone().filter(|c| !c.is_empty()) {
        prefs.insert("country".into(), Value::String(country));
    }
    prefs.insert("city".into(), Value::String(place.name.clone()));
    c.db().query("UPDATE users SET tz=$2, prefs=$3 WHERE id=$1", params![u.id, place.tz.clone(), P::json(&prefs)]).await?;
    crate::base::scheduler::rezone(c.db(), u.id, &place.tz, None, None).await?;
    let zone = place.tz.split('/').next_back().unwrap_or("").replace('_', " ");
    say(c, &format!("{} it is, on {zone} time. Now, how should I talk? You can change this any time.", place.name), obj! { "reply_markup" => persona_kb("ob:persona:") }).await
}
fn location_of(loc: &Value, live: Option<bool>) -> crate::base::plugins::Location {
    let period = int(Some(loc), "live_period");
    crate::base::plugins::Location {
        lat: field(Some(loc), "latitude").and_then(Value::as_f64).unwrap_or(f64::NAN),
        lon: field(Some(loc), "longitude").and_then(Value::as_f64).unwrap_or(f64::NAN),
        live: live.unwrap_or(period.is_some_and(|p| p != 0)),
        live_period: period,
    }
}
async fn on_location(c: &C, loc: &Value) -> Result<()> {
    let u = user_of(c).await?;
    let l = location_of(loc, None);
    if truthy(u.pref("awaitingCity")) {
        let place = crate::base::geo::place_at(l.lat, l.lon).await;
        return finish_place(c, &u, place).await;
    }
    for h in crate::base::plugins::plugin_location_handlers() {
        if let Ok(Some(r)) = h(c.db().clone(), u.clone(), l, Utc::now()).await {
            return send(c.clone(), from_button_reply(r), false).await;
        }
    }
    say(c, "Got your location. I don't keep it unless you're using a safety check-in; say \"check on me\" to start one.", Map::new()).await
}
/// Live location moving: features (a safety check-in) get every update; nothing is said unless one answers.
async fn on_live_location(c: &C, loc: &Value) -> Result<()> {
    let u = user_of(c).await?;
    let l = location_of(loc, Some(true));
    for h in crate::base::plugins::plugin_location_handlers() {
        if let Ok(Some(r)) = h(c.db().clone(), u.clone(), l, Utc::now()).await {
            return send(c.clone(), from_button_reply(r), false).await;
        }
    }
    Ok(())
}
/// Waiting for a city after "Somewhere else". true when the message was handled here.
async fn on_city_text(c: &C, raw: &str) -> Result<bool> {
    let u = user_of(c).await?;
    if !truthy(u.pref("awaitingCity")) || raw.starts_with('/') {
        return Ok(false);
    }
    let text = js_trim(raw).to_string();
    let let_go = || async { c.db().query("UPDATE users SET prefs = (prefs - 'cityMisses') || '{\"awaitingCity\":false}'::jsonb WHERE id=$1", params![u.id]).await };
    // "skip" or "later": keep the zone they have, and go on to the voice question.
    if js_re!(r"^(?:skip|later|not now|no thanks?|nah|pass|cancel)[.!]*$", "i").test(&text) {
        let_go().await?;
        let zone = u.tz.split('/').next_back().unwrap_or("").replace('_', " ");
        say(c, &format!("No problem; I'll keep {zone} time. Say \"I live in ...\" whenever you like. Now, how should I talk?"), obj! { "reply_markup" => persona_kb("ob:persona:") }).await?;
        return Ok(true);
    }
    // Plainly not a place ("remind me to call mum at 5"): stop waiting and treat it as a normal message.
    if js_re!(r"\s+", "").split(&text).len() > 5 || js_re!(r"\b(?:remind|add|track|log|what|how|when|why|took|spent|help)\b", "i").test(&text) {
        let_go().await?;
        return Ok(false);
    }
    if let Some(place) = crate::base::geo::find_city(&text).await {
        finish_place(c, &u, Some(place)).await?;
        return Ok(true);
    }
    // One miss gets a hint; a second means they've moved on, so lifeline does too.
    let misses = pref_string(u.pref("cityMisses")).map(|s| js_number(&s)).unwrap_or(0.0);
    if misses >= 1.0 {
        let_go().await?;
        return Ok(false);
    }
    c.db().query("UPDATE users SET prefs = prefs || '{\"cityMisses\":1}'::jsonb WHERE id=$1", params![u.id]).await?;
    say(c, "I couldn't find that place. Try the city with its country, like \"Porto, Portugal\", or say \"skip\".", Map::new()).await?;
    Ok(true)
}
async fn on_text(c: &C, message: &Value, text: &str) -> Result<()> {
    let raw = js_trim(text).to_string();
    let tile = old_tile(&raw);
    if tile == Some("Pip") {
        let u = user_of(c).await?;
        let line = crate::intent::model::draft_reply(c.db(), &u, &format!("Time: {}", iso(&Utc::now())), Some(PIP_PROMPT)).await?;
        let text = line.unwrap_or_else(|| crate::base::pip::pip_line("idle", Some(&u), Utc::now()));
        return say(c, &text, Map::new()).await;
    }
    if tile == Some("Scout") || raw == "/scout" {
        return say(c, SCOUT_ASK, obj! { "reply_markup" => force_reply("a niche, and what you want from it") }).await;
    }
    let reply_to = field(Some(message), "reply_to_message");
    let asked = if int(field(reply_to, "from"), "id").is_some() && int(field(reply_to, "from"), "id") == c.me_id() { text_of(reply_to, "text") } else { None };
    let text = match tile {
        Some(t) if t != "Scout" && t != "Pip" => t.to_string(),
        _ => shape_answer(asked, &raw),
    };
    let forwarded = field(Some(message), "forward_origin").is_some_and(truthy) || field(Some(message), "forward_date").is_some_and(truthy);
    c.chat_action("typing").await;
    let steps = Steps::new(c);
    let c2 = c.clone();
    let note: StepFn = Arc::new(move |t: String| {
        let c = c2.clone();
        Box::pin(async move {
            let _ = c.reply(&to_html(&t), obj! { "parse_mode" => "HTML", "link_preview_options" => no_preview() }).await;
            c.chat_action("typing").await;
        })
    });
    let live = draft_for(c);
    let mut opts = MsgOpts::new(Channel::Telegram);
    opts.forwarded = forwarded;
    opts.progress = Some(steps.as_fn());
    opts.note = Some(note);
    opts.draft = live.draft.clone();
    opts.stop = live.stop.clone();
    let r: Result<()> = async {
        let u = user_of(c).await?;
        let reply = handle_message(c.db(), &u, &text, opts).await?;
        send(c.clone(), reply, false).await
    }
    .await;
    (live.end)();
    r?;
    steps.done().await;
    Ok(())
}

async fn on_callback(c: &C, data: &str) -> Result<()> {
    let db = c.db();
    let u = user_of(c).await?;
    if data.starts_with("ob:") {
        let m = js_re!(r"^ob:(\w+):(.+)$", "").exec(data);
        let step = m.as_ref().map(|m| m.str(1).to_string()).unwrap_or_default();
        let value = m.as_ref().map(|m| m.str(2).to_string()).unwrap_or_default();
        let _ = c.answer(Map::new()).await;
        c.clear_markup().await;
        if step == "tz" && value == "other" {
            db.query("UPDATE users SET prefs = prefs || '{\"awaitingCity\":true}'::jsonb WHERE id=$1", params![u.id]).await?;
            return say(c, "Type your city, or share your location with the paperclip.", obj! { "reply_markup" => force_reply("Berlin, Toronto, Accra, Manila…") }).await;
        }
        if step == "tz" {
            propose(&Ctx::new(db.clone(), u.clone(), Utc::now()).with_source("[onboarding tz]"), "settings.update", json!({ "tz": value })).await?;
            let city = value.split('/').nth(1).ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'replace')"))?.replace('_', " ");
            return say(c, &format!("{city} time it is. Now, how should I talk? You can change this any time, or describe your own voice later."), obj! { "reply_markup" => persona_kb("ob:persona:") }).await;
        }
        if step == "persona" {
            propose(&Ctx::new(db.clone(), u.clone(), Utc::now()).with_source("[onboarding persona]"), "persona.set", json!({ "preset": value })).await?;
            db.query("UPDATE users SET prefs = prefs || '{\"onboarded\":true}'::jsonb WHERE id=$1", params![u.id]).await?;
            let text = [
                format!("{}. That's the whole setup.", persona_label(&value).map(str::to_string).unwrap_or_else(|| value.clone())),
                "Try me with something real: \"remind me to call mum on Sunday at 5\", \"I need to buy rice and eggs\", \"took my meds\", \"spent 4,500 on data\".".to_string(),
                "Tap Menu any time for your day as a picture. Your data stays yours: \"export my data\" gives you a copy, \"delete my account\" removes it all.".to_string(),
                "If you ever wonder whether I can do something, just ask. \"Can you track my meds?\" gets a straight answer.".to_string(),
                "Start with one real thing now:".to_string(),
            ]
            .join("\n\n");
            return say(c, &text, obj! { "reply_markup" => first_win() }).await;
        }
        return Ok(());
    }
    if data.starts_with("weblogin:") {
        let parts: Vec<&str> = data.split(':').collect();
        let answer = parts.get(1).copied().unwrap_or("");
        let id = parts.get(2).copied().unwrap_or("");
        let r = crate::base::weblogin::answer_web_login(id, u.id, answer == "yes");
        let _ = c.answer(Map::new()).await;
        c.clear_markup().await;
        let text = if r == "expired" {
            "That request has expired. Press the button on the page again."
        } else if answer == "yes" {
            "Done. You're signed in on the web; the page will open by itself in a moment."
        } else {
            "Okay, nobody was signed in."
        };
        return say(c, text, Map::new()).await;
    }
    if let Some(key) = data.strip_prefix("p:full:") {
        let _ = c.answer(Map::new()).await;
        let r = panel(db, &u, key, Utc::now()).await?;
        if let Some(p) = r.panel {
            send(c.clone(), Reply::text(p.text), false).await?;
        }
        return Ok(());
    }
    if let Some(key) = data.strip_prefix("p:") {
        let r = panel(db, &u, key, Utc::now()).await?;
        let _ = c.answer(obj! { "text" => r.toast.clone().filter(|t| !t.is_empty()) }).await;
        if r.close {
            c.clear_markup().await;
            return Ok(());
        }
        if let Some(a) = r.ask.and_then(ask) {
            let _ = c.reply(a.prompt, obj! { "reply_markup" => force_reply(a.placeholder) }).await;
            return Ok(());
        }
        let Some(p) = r.panel else { return Ok(()) };
        let msg = field(c.callback_query(), "message").cloned();
        if let Some(msg) = msg.as_ref().filter(|m| field(Some(m), "photo").is_some_and(truthy)) {
            // A photo menu: swap the picture and caption in place.
            let png = c.sh.picture(&u, p.card.as_deref()).await;
            let (caption, more) = fit(&p.text, key);
            let markup = to_kb(&rows_with(&p.rows, more));
            let done = match png {
                Some(png) => c.edit_media(photo_media(to_html(&caption)), InputFile::new(png, "lifeline.png"), obj! { "reply_markup" => markup }).await.is_ok(),
                None => c.edit_caption(obj! { "caption" => to_html(&caption), "parse_mode" => "HTML", "reply_markup" => markup }).await.is_ok(),
            };
            if done && p.card.as_deref() == Some("home") {
                let sig = c.sh.home_signature(u.id).await?;
                c.sh.remember_home(u.id, int(field(Some(msg), "chat"), "id").unwrap_or(0), int(Some(msg), "message_id").unwrap_or(0), &sig).await?;
            }
            if done {
                return Ok(());
            }
            return show_panel(c, &u, key).await;
        }
        if let Err(e) = c.edit_text(&to_html(&p.text), obj! { "parse_mode" => "HTML", "reply_markup" => to_kb(&p.rows), "link_preview_options" => no_preview() }).await {
            if js_re!(r"not modified", "i").test(&e.desc_or_message()) {
                return Ok(());
            }
            return show_panel(c, &u, key).await;
        }
        return Ok(());
    }
    if let Some(v) = data.strip_prefix("ev:") {
        let _ = c.answer(Map::new()).await;
        let text = if v == "home" { Some(crate::intent::capabilities::everything_index()) } else { index_of(Some(v)).and_then(crate::intent::capabilities::everything_group) };
        let Some(text) = text.filter(|t| !t.is_empty()) else { return Ok(()) };
        let markup = if v == "home" { drawers() } else { to_kb(&[vec![Btn::new("‹ Back", "ev:home"), OK()]]) };
        if let Err(e) = c.edit_text(&to_html(&text), obj! { "parse_mode" => "HTML", "reply_markup" => markup.clone() }).await {
            if js_re!(r"not modified", "i").test(&e.desc_or_message()) {
                return Ok(());
            }
            let _ = c.reply(&to_html(&text), obj! { "parse_mode" => "HTML", "reply_markup" => markup }).await;
        }
        return Ok(());
    }
    if data.starts_with("g:") || data.starts_with("photo:") {
        let _ = c.answer(Map::new()).await;
        c.clear_markup().await;
        c.chat_action("typing").await;
        let r = handle_callback(db, &u, data, Utc::now()).await?;
        return send(c.clone(), r, false).await;
    }
    if let Some(said) = data.strip_prefix("say:") {
        let _ = c.answer(Map::new()).await;
        c.chat_action("typing").await;
        let r = handle_message(db, &u, said, MsgOpts::new(Channel::Telegram)).await?;
        return send(c.clone(), r, false).await;
    }
    let r = handle_callback(db, &u, data, Utc::now()).await?;
    if js_re!(r"^(?:rem:|med:|confirm:|undo:|cancel:)", "").test(data) {
        let (sh, id) = (c.sh.clone(), u.id);
        later(1500, async move {
            let _ = sh.refresh_home(id, false).await;
        });
    }
    let short = to_plain(&r.text);
    let toast = if js_len(&short) > 190 { format!("{}…", js_re!(r"\s+\S*$", "").replace(&js_slice(&short, 0, Some(187)), "")) } else { short };
    c.answer_text(&toast).await;
    c.clear_markup().await;
    if js_len(&r.text) > 60 || !r.buttons().is_empty() {
        send(c.clone(), r, false).await?;
    }
    Ok(())
}

/* ---- Telegram Business: the user connected the bot to their own account.
   We never auto-reply; we draft a reply and send it to the owner's own chat. ---- */
async fn on_business_connection(c: &C, bc: &Value) -> Result<()> {
    let user = field(Some(bc), "user");
    let uid = field(user, "id").map(|v| pref_string(v).unwrap_or_default()).unwrap_or_else(|| "undefined".into());
    let u = ensure_user(c.db(), Channel::Telegram, &uid, text_of(user, "first_name"), EnsureOpts::default()).await?;
    let enabled = field(Some(bc), "is_enabled").cloned().unwrap_or(Value::Bool(true));
    c.db()
        .query(
            "INSERT INTO business_connections (connection_id, user_id, enabled) VALUES ($1,$2,$3) ON CONFLICT (connection_id) DO UPDATE SET enabled=EXCLUDED.enabled, updated_at=now()",
            params![field(Some(bc), "id").cloned().unwrap_or(Value::Null), u.id, enabled],
        )
        .await?;
    let text = if field(Some(bc), "is_enabled") == Some(&Value::Bool(false)) {
        "Business connection paused. I'll stop drafting replies."
    } else {
        "Business connection on. When someone writes to you in the chats you chose, I'll draft a reply here for you to send. I never send anything myself."
    };
    c.api().call("sendMessage", json!({ "chat_id": field(user, "id"), "text": text })).await?;
    Ok(())
}
async fn on_business_message(c: &C, m: &Value) -> Result<()> {
    let db = c.db();
    let row = db.one("SELECT user_id, enabled FROM business_connections WHERE connection_id=$1", params![field(Some(m), "business_connection_id").cloned().unwrap_or(Value::Null)]).await?;
    let Some(text) = text_of(Some(m), "text").filter(|t| !t.is_empty()) else { return Ok(()) };
    let Some(row) = row.filter(|r| r.flag("enabled")) else { return Ok(()) };
    let Some(owner_row) = db.one("SELECT * FROM users WHERE id=$1", params![row.int("user_id")]).await? else { return Ok(()) };
    let owner = User::from_row(&owner_row);
    // node-pg returns telegram_id (BIGINT) as a string, so this strict comparison with the sender's numeric id
    // never matches in the TypeScript; the port keeps the comparison as it behaved.
    let owner_tg = owner_row.get("telegram_id").to_json();
    if field(field(Some(m), "from"), "id") == Some(&owner_tg) {
        return Ok(()); // owner's own outgoing message
    }
    let who = text_of(field(Some(m), "from"), "first_name").unwrap_or("Someone").to_string();
    let draft = crate::intent::model::draft_reply(db, &owner, &format!("{who}: {text}"), None).await?;
    let Some(draft) = draft.filter(|d| !d.is_empty()) else { return Ok(()) };
    let md = format!("{who} wrote: \"{}\"\n\nA reply you could send:\n```\n{}\n```", js_slice(text, 0, Some(300)), draft.replace("```", ""));
    let first = json!({ "chat_id": owner_tg, "text": to_telegram_html(&md), "parse_mode": "HTML", "reply_markup": kb(&Reply::text(md.clone())) });
    if c.api().call("sendMessage", first).await.is_err() {
        c.api().call("sendMessage", json!({ "chat_id": owner_tg, "text": to_plain(&md) })).await?;
    }
    Ok(())
}

/* ---- groups ---- */

async fn post_group(c: &C, out: &GroupOut) -> Result<()> {
    c.sh.post_to(c.chat_id(), out, c.sender_id()).await
}
async fn on_group(c: &C) -> Result<()> {
    let db = c.db();
    let chat_id = c.chat_id();
    let title = text_of(c.chat(), "title").map(str::to_string);
    let me = c.me_username();
    if let Some(mcm) = c.up("my_chat_member") {
        let now = text_of(field(Some(mcm), "new_chat_member"), "status").unwrap_or("");
        let was = text_of(field(Some(mcm), "old_chat_member"), "status").unwrap_or("");
        if ["left", "kicked"].contains(&now) {
            return grp::deactivate_group(db, chat_id).await;
        }
        if ["member", "administrator"].contains(&now) && ["left", "kicked"].contains(&was) {
            let m = grp::member_of(db, int(field(Some(mcm), "from"), "id").unwrap_or(0)).await?;
            let Some(m) = m else {
                let _ = c.reply("Only someone in a lifeline circle can bring me into a group. Ask one of them to add me.", Map::new()).await;
                let _ = c.api().call("leaveChat", json!({ "chat_id": chat_id })).await;
                return Ok(());
            };
            grp::activate_group(db, chat_id, title.as_deref(), &m).await?;
            let _ = c
                .reply(&format!("Hello, {}. I'm here for things you do together: splitting bills, a shared list, finding a time, trivia and birthdays. Type /help to see how. Nothing personal of anyone's ever shows up here.", title.clone().unwrap_or_else(|| "everyone".into())), Map::new())
                .await;
        }
        return Ok(());
    }
    if let Some(cq) = c.callback_query().filter(|q| text_of(Some(q), "data").is_some_and(|d| d.starts_with("gr:"))) {
        let from = field(Some(cq), "from").cloned().unwrap_or(Value::Null);
        let r = grp::group_button(db, chat_id, &person(&from), text_of(Some(cq), "data").unwrap_or("")).await?;
        if let Some(cal) = &r.calendar {
            // Into the tapper's own calendar, only if they use lifeline. Nothing about it is said in the group.
            let Some(m) = grp::member_of(db, int(Some(&from), "id").unwrap_or(0)).await? else {
                c.answer_text("That needs lifeline. Message me directly to start, then tap again.").await;
                return Ok(());
            };
            let ctx = Ctx::new(db.clone(), m, Utc::now()).with_source(format!("[group {chat_id}] add to calendar"));
            let d = propose(&ctx, "calendar.add", json!({ "title": cal.title, "when": cal.start_iso })).await?;
            c.answer_text(if matches!(d, Decision::Ran { .. }) { "In your calendar, with a reminder before." } else { "I couldn't add it. Tell me directly and I'll put it in." }).await;
            return Ok(());
        }
        c.answer_text(&r.toast).await;
        let tapped = int(field(Some(cq), "message"), "message_id");
        if let Some(edit) = &r.edit
            && let Some(text) = edit.text.as_deref().filter(|t| !t.is_empty())
        {
            let opts = obj! { "parse_mode" => "HTML", "reply_markup" => group_kb(edit.buttons.as_deref()) };
            match r.bill_msg.filter(|b| *b != 0 && Some(*b) != tapped) {
                Some(bill) => {
                    let p = merge(obj! { "chat_id" => chat_id, "message_id" => bill, "text" => to_html(text) }, opts);
                    let _ = c.api().call("editMessageText", Value::Object(p)).await;
                }
                None => {
                    let _ = c.edit_text(&to_html(text), opts).await;
                }
            }
        }
        return Ok(());
    }
    if c.up("poll_answer").is_some() {
        return Ok(());
    }
    if c.callback_query().is_some() {
        c.answer_text("That button works in a private chat with me.").await;
        return Ok(());
    }
    let Some(msg) = c.message().cloned() else { return Ok(()) };
    let from = field(Some(&msg), "from").cloned();
    let from_is_bot = field(from.as_ref(), "is_bot").is_some_and(truthy);
    let reply_to = field(Some(&msg), "reply_to_message").cloned();
    let replied_to_me = int(field(reply_to.as_ref(), "from"), "id").is_some() && int(field(reply_to.as_ref(), "from"), "id") == c.me_id();
    /* A voice note replying to a birthday card's prompt goes on the card; a reaction says it's kept. */
    if let (Some(voice), Some(f)) = (field(Some(&msg), "voice"), from.as_ref())
        && !from_is_bot
        && replied_to_me
    {
        let seconds = field(Some(voice), "duration").and_then(Value::as_f64).unwrap_or(0.0);
        let r = grp::card_voice(db, chat_id, int(reply_to.as_ref(), "message_id").unwrap_or(0), &person(f), text_of(Some(voice), "file_id").unwrap_or(""), seconds).await?;
        match r {
            Some("too long") => post_group(c, &GroupOut { text: Some("That's a bit long for the card. Keep it under a minute and send it again?".into()), ephemeral: true, ..Default::default() }).await?,
            Some(r) => {
                let reacted = c.api().call("setMessageReaction", json!({ "chat_id": chat_id, "message_id": msg.get("message_id"), "reaction": [{ "type": "emoji", "emoji": "🎉" }] })).await;
                if reacted.is_err() {
                    post_group(c, &GroupOut { text: Some((if r == "replaced" { "Swapped in your new one." } else { "On the card." }).into()), ephemeral: true, ..Default::default() }).await?;
                }
            }
            None => {}
        }
        return Ok(());
    }
    let (Some(text), Some(from)) = (text_of(Some(&msg), "text").filter(|t| !t.is_empty()).map(str::to_string), from) else { return Ok(()) };
    if from_is_bot {
        return Ok(());
    }
    let ents: Vec<Value> = field(Some(&msg), "entities").and_then(Value::as_array).cloned().unwrap_or_default();
    let lead = ents.iter().find(|e| text_of(Some(e), "type") == Some("bot_command") && int(Some(e), "offset") == Some(0));
    let (cmd, args);
    if let Some(lead) = lead {
        let len = int(Some(lead), "length").unwrap_or(0) as isize;
        let head = js_slice(&text, 1, Some(len));
        let mut parts = head.split('@');
        let name = parts.next().unwrap_or("").to_string();
        if let Some(at) = parts.next().filter(|a| !a.is_empty())
            && at.to_lowercase() != me.to_lowercase()
        {
            return Ok(());
        }
        cmd = name.to_lowercase();
        args = js_trim(&js_slice(&text, len, None)).to_string();
    } else {
        let called = !grp::at_name_ranges(&text, &me).is_empty() || replied_to_me;
        if !called {
            return Ok(());
        }
        let Some((w_cmd, w_args)) = grp::words_to_command(js_trim(&grp::replace_at_name(&text, &me, " "))) else {
            return post_group(
                c,
                &GroupOut { text: Some("In a group I split bills, keep a shared list, find a time, run trivia and remember birthdays. Type /help for how. For anything of your own, message me directly.".into()), ephemeral: true, ..Default::default() },
            )
            .await;
        };
        cmd = w_cmd;
        args = w_args;
    }
    let from_id = int(Some(&from), "id").unwrap_or(0);
    if !grp::group_active(db, chat_id, title.as_deref(), from_id).await? {
        if lead.is_some() {
            post_group(c, &GroupOut { text: Some("Someone in a lifeline circle needs to say something here first, then I can help the whole group.".into()), ephemeral: true, ..Default::default() }).await?;
        }
        return Ok(());
    }
    let mut mentions: Vec<Person> = Vec::new();
    for e in &ents {
        let kind = text_of(Some(e), "type");
        if kind == Some("mention") {
            let off = int(Some(e), "offset").unwrap_or(0) as isize;
            let len = int(Some(e), "length").unwrap_or(0) as isize;
            let u = js_slice(&text, off + 1, Some(off + len));
            if u.to_lowercase() != me.to_lowercase() {
                mentions.push(Person { id: None, name: u.clone(), username: Some(u) });
            }
        }
        if kind == Some("text_mention")
            && let Some(user) = field(Some(e), "user").filter(|u| !field(Some(u), "is_bot").is_some_and(truthy))
        {
            mentions.push(person(user));
        }
    }
    let gm = grp::GroupMsg { chat_id, title, from: person(&from), cmd, args, mentions };
    if let Some(out) = grp::group_command(db, &gm, Utc::now()).await? {
        post_group(c, &out).await?;
    }
    Ok(())
}
async fn on_guest(c: &C) -> Result<()> {
    let Some(m) = c.up("guest_message") else { return Ok(()) };
    let (Some(qid), Some(from)) = (field(Some(m), "guest_query_id").filter(|q| truthy(q)).cloned(), field(Some(m), "from")) else { return Ok(()) };
    let answer = grp::guest_answer(c.db(), &person(from), text_of(Some(m), "text").unwrap_or(""), &c.me_username()).await?;
    let result = json!({
        "type": "article", "id": now_ms().to_string(), "title": "lifeline",
        "input_message_content": { "message_text": to_html(&answer), "parse_mode": "HTML", "link_preview_options": { "is_disabled": true } },
    });
    c.api().call("answerGuestQuery", json!({ "guest_query_id": qid, "result": result })).await?;
    Ok(())
}

/* ---------------------------------------------------------------- create, run */

pub async fn create_bot(db: Db) -> Result<Bot> {
    let sh = Arc::new(Shared { db: db.clone(), api: Api::new(&config().telegram_token), stops: Mutex::new(HashMap::new()), draft_works: AtomicBool::new(true) });

    let s = sh.clone();
    crate::base::dispatch::register_sender(Channel::Telegram, move |external_id, reply| s.clone().sender(external_id, reply));

    let s = sh.clone();
    crate::base::topics::register_topic_maker(Arc::new(move |chat_id, existing| {
        let s = s.clone();
        Box::pin(async move { s.make_topics(chat_id, existing).await })
    }));

    /* Every five minutes, dashboards whose facts changed (a dose taken, a reminder passed, a spend logged) are redrawn. */
    let s = sh.clone();
    tokio::spawn(async move {
        let every = StdDuration::from_secs(5 * 60);
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
        loop {
            tick.tick().await;
            let rows = s.db.query("SELECT id FROM users WHERE prefs ? 'homeMsg'", params![]).await.unwrap_or_default();
            for r in &rows {
                let _ = s.refresh_home(r.int("id"), false).await;
            }
        }
    });

    let api = sh.api.clone();
    tokio::spawn(async move {
        let cmds: Vec<Value> = COMMANDS.iter().map(|(c, d)| json!({ "command": c, "description": d })).collect();
        if let Err(e) = api.call("setMyCommands", json!({ "commands": cmds })).await {
            warn!(err = %e, "setMyCommands failed");
        }
    });
    let api = sh.api.clone();
    tokio::spawn(async move {
        let cmds: Vec<Value> = GROUP_COMMANDS.iter().map(|(c, d)| json!({ "command": c, "description": d })).collect();
        if let Err(e) = api.call("setMyCommands", json!({ "commands": cmds, "scope": { "type": "all_group_chats" } })).await {
            warn!(err = %e, "group commands failed");
        }
    });
    /* What a stranger sees on the empty chat and when the link is shared. Telegram caps these at 512 and 120 characters. */
    let api = sh.api.clone();
    tokio::spawn(async move {
        if let Err(e) = api.call("setMyDescription", json!({ "description": ABOUT_LONG })).await {
            warn!(err = %e, "setMyDescription failed");
        }
    });
    let api = sh.api.clone();
    tokio::spawn(async move {
        if let Err(e) = api.call("setMyShortDescription", json!({ "short_description": ABOUT_SHORT })).await {
            warn!(err = %e, "setMyShortDescription failed");
        }
    });

    /* Birthdays said in groups, checked every quarter hour. */
    let s = sh.clone();
    tokio::spawn(async move {
        let every = StdDuration::from_secs(15 * 60);
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
        loop {
            tick.tick().await;
            s.clone().group_timer().await;
        }
    });

    Ok(Bot { db, shared: sh })
}

/// The updates the bot asks Telegram for (index.ts `allowed_updates`).
const ALLOWED_UPDATES: [&str; 9] = ["message", "edited_message", "callback_query", "my_chat_member", "business_connection", "business_message", "guest_message", "stopped_message_generation", "poll_answer"];
/// The runner's concurrent sink: at most this many updates in hand at once.
const CONCURRENCY: usize = 500;
/// index.ts `maxRetryTime: 6 * 3600_000`.
const MAX_RETRY_TIME_MS: i64 = 6 * 3_600_000;

type Chain = SharedFut<BoxFuture<'static, ()>>;

impl Bot {
    /// getMe().username
    pub async fn username(&self) -> Result<String> {
        let me = self.shared.api.call("getMe", json!({})).await?;
        Ok(text_of(Some(&me), "username").unwrap_or("").to_string())
    }

    /// deleteWebhook, then poll until shutdown (backs off on 409 while an old container still polls).
    ///
    /// The loop is @grammyjs/runner's: `getUpdates` with a long poll, the allowed updates above, `offset` one past
    /// the last update seen, and `limit` the room left under 500 updates in hand (1 to 100). Each update runs in its own
    /// task; updates for the same chat wait for the one before (`sequentialize` keyed by chat id, except a Stop on a
    /// draft and a poll vote, which skip the queue). Dropping this future (main's shutdown) stops polling.
    pub async fn run(self) -> Result<()> {
        let sh = self.shared.clone();
        let _ = sh.api.call("deleteWebhook", json!({})).await;
        // bot.init()
        let me = Arc::new(sh.api.call("getMe", json!({})).await?);
        let room = Arc::new(tokio::sync::Semaphore::new(CONCURRENCY));
        let chains: Arc<Mutex<HashMap<String, (Chain, usize)>>> = Arc::new(Mutex::new(HashMap::new()));
        let mut offset: i64 = 0;
        let mut told_allowed = false;
        loop {
            // The sink is full: wait for room before asking for more.
            if room.available_permits() == 0 {
                drop(room.clone().acquire_owned().await?);
            }
            let limit = room.available_permits().clamp(1, 100);
            let updates = fetch_updates(&sh.api, offset, limit, !told_allowed).await?;
            told_allowed = true;
            if let Some(last) = updates.last().and_then(|u| int(Some(u), "update_id")) {
                offset = last + 1;
            }
            for up in updates {
                let permit = room.clone().acquire_owned().await?;
                let c = C { sh: sh.clone(), up: Arc::new(up), me: me.clone() };
                let key = if c.up("stopped_message_generation").is_some() || c.up("poll_answer").is_some() {
                    None
                } else {
                    field(c.chat(), "id").map(|v| pref_string(v).unwrap_or_default())
                };
                let (tx, rx) = tokio::sync::oneshot::channel::<()>();
                let prev: Option<Chain> = key.as_ref().map(|k| {
                    let done: Chain = (Box::pin(async move {
                        let _ = rx.await;
                    }) as BoxFuture<'static, ()>)
                    .shared();
                    let mut g = chains.lock().unwrap_or_else(|e| e.into_inner());
                    let slot = g.entry(k.clone()).or_insert_with(|| ((Box::pin(async {}) as BoxFuture<'static, ()>).shared(), 0));
                    let before = std::mem::replace(&mut slot.0, done);
                    slot.1 += 1;
                    before
                });
                let chains = chains.clone();
                tokio::spawn(async move {
                    if let Some(p) = prev {
                        p.await;
                    }
                    let update_id = int(Some(&c.up), "update_id");
                    if let Err(e) = handle_update(c).await {
                        // Never the raw error: the request payload holds the message text (health, money).
                        match e.downcast_ref::<TgError>() {
                            Some(t) => error!(method = t.method(), code = ?t.code(), description = %t.description().map(str::to_string).unwrap_or_else(|| js_slice(&t.to_string(), 0, Some(160))), update = ?update_id, "bot error"),
                            None => error!(description = %js_slice(&e.to_string(), 0, Some(160)), update = ?update_id, "bot error"),
                        }
                    }
                    drop(tx);
                    if let Some(k) = key {
                        let mut g = chains.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(slot) = g.get_mut(&k) {
                            slot.1 -= 1;
                            if slot.1 == 0 {
                                g.remove(&k);
                            }
                        }
                    }
                    drop(permit);
                });
            }
        }
    }
}

/// The runner's update fetcher: retries a failed `getUpdates` after 100 ms, doubling each time, for up to six hours;
/// a 429 first waits its `retry_after`. A 401 (bad token) ends polling. A 409 (another instance still polling during
/// a deploy) backs off and retries the same way instead of ending it.
///
/// Idle, this is the bot's only traffic, so it asks as rarely as Telegram allows: a 50 s long poll (the runner used
/// 30 s; Telegram answers the moment an update arrives either way), and `allowed_updates` only until a call has gone
/// through, since Telegram keeps the last list it was given when a call leaves it out.
async fn fetch_updates(api: &Api, offset: i64, limit: usize, with_allowed: bool) -> Result<Vec<Value>> {
    let args = if with_allowed {
        json!({ "timeout": 50, "allowed_updates": ALLOWED_UPDATES, "offset": offset, "limit": limit })
    } else {
        json!({ "timeout": 50, "offset": offset, "limit": limit })
    };
    let latest = now_ms() + MAX_RETRY_TIME_MS;
    let mut retry_in: u64 = 100;
    loop {
        match api.get_updates(args.clone()).await {
            Ok(v) => return Ok(v.as_array().cloned().unwrap_or_default()),
            Err(e) => {
                if e.code() == Some(401) {
                    return Err(e.into());
                }
                if e.code() == Some(409) {
                    debug!(retry_in, "telegram: another instance is polling (409), backing off");
                }
                if e.code() == Some(429)
                    && let TgError::Api { retry_after: Some(ra), .. } = &e
                {
                    tokio::time::sleep(StdDuration::from_secs_f64(ra.max(0.0))).await;
                }
                if now_ms() + (retry_in as i64) < latest {
                    tokio::time::sleep(StdDuration::from_millis(retry_in)).await;
                    retry_in = retry_in.saturating_mul(2);
                } else {
                    return Err(e.into());
                }
            }
        }
    }
}

