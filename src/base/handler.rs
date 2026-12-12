//! Port of `lifeline-ts/src/core/handler.ts` (417 lines of TypeScript).
//!
//! Channel-agnostic brain. Telegram, web, SMS and iMessage all call these two
//! functions; they differ only in how they render buttons.
//!
//! Order of reading a message:
//!   1. yes / no / undo / link, which are about the last thing we said
//!   2. an open follow-up ("When are you going?"): the message is the answer first
//!   3. a question about what the bot can do
//!   4. intent: rules, model, loose language, small talk
//!
//! Every reply passes through the voice pass before it leaves.

use crate::base::format::to_plain;
use crate::base::humanize::BROKE;
use crate::base::media::{allow, media_abilities, search, see};
use crate::base::plugins::{button_handler, plugin_first_looks, plugin_forwarded_rules, plugin_photo_actions, ButtonReply};
use crate::base::redact::redact;
use crate::base::scheduler::{schedule, NewJob};
use crate::base::time::{human, parse_money, parse_range, parse_when};
use crate::base::voice::{persona_of, polish, VoiceOpts};
use crate::base::ways::{mail_link, ways_in};
use crate::intent::agent::{looks_only, StepReply, StepResult, ToolRunner};
use crate::intent::capabilities::{answer_capability, everything_index, is_capability_question};
use crate::intent::index::{resolve_live, ModelResult, ResolveOpts};
use crate::intent::loose::parse_loose;
use crate::intent::model::{live_user, snapshot, summarize_later, LiveUser};
use crate::intent::rules::{parse_by_rules, specific};
use crate::intent::thread::{open_thread, skip};
use crate::modules::followup::{resolve_reference, split_asks};
use crate::modules::fun::{answer_game, game_answer};
use crate::modules::medications::resolve_log_checked;
use crate::modules::reminders::{mark_done, snooze};
use crate::policy::engine::{cancel_pending, confirm_pending, latest_pending, propose, undo, Decision};
use crate::policy::registry::get_action;
use crate::prelude::*;
use std::sync::atomic::{AtomicBool, Ordering};

pub use crate::policy::types::{Channel, Reply, SIGN_IN_ONLY};

pub async fn find_user_by_identity(db: &Db, channel: Channel, external_id: &str) -> Result<Option<User>> {
    let row = db.one("SELECT u.* FROM users u JOIN identities i ON i.user_id=u.id WHERE i.channel=$1 AND i.external_id=$2", params![channel.as_str(), external_id]).await?;
    Ok(row.as_ref().map(User::from_row))
}

#[derive(Debug, Clone, Default)]
pub struct EnsureOpts { pub prefs: Option<Map<String, Value>>, pub email: Option<String> }

/// Find or create a user for an identity. Telegram creates people as they arrive; the website creates them
/// through a checked sign-in (src/core/auth.ts), which checks the circle has room first. A person made from a
/// sign-in-only identity (Google, Apple) is reached on the web until they choose somewhere else.
pub async fn ensure_user(db: &Db, channel: Channel, external_id: &str, name: Option<&str>, opts: EnsureOpts) -> Result<User> {
    if let Some(existing) = find_user_by_identity(db, channel, external_id).await? {
        return Ok(existing);
    }
    if channel == Channel::Telegram
        && let Some(legacy) = db.one("SELECT * FROM users WHERE telegram_id=$1", params![js_number(external_id)]).await? {
            let legacy = User::from_row(&legacy);
            db.query("INSERT INTO identities (user_id, channel, external_id) VALUES ($1,'telegram',$2) ON CONFLICT DO NOTHING", params![legacy.id, external_id]).await?;
            return Ok(legacy);
        }
    let c = config();
    let (qs, qe) = c.quiet_hours;
    let preferred = if SIGN_IN_ONLY.contains(&channel) { "web" } else { channel.as_str() };
    let row = db
        .one(
            "INSERT INTO users (telegram_id, name, tz, digest_hour, quiet_start, quiet_end, preferred_channel, prefs, email) VALUES ($1,$2,$3,$4,$5,$6,$7,$8::jsonb,$9) RETURNING *",
            params![
                if channel == Channel::Telegram { Some(js_number(external_id)) } else { None },
                name,
                c.default_tz.as_str(),
                c.digest_hour,
                qs,
                qe,
                preferred,
                P::json(&opts.prefs.unwrap_or_default()),
                opts.email
            ],
        )
        .await?
        .ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'id')"))?;
    let u = User::from_row(&row);
    db.query("INSERT INTO identities (user_id, channel, external_id) VALUES ($1,$2,$3)", params![u.id, channel.as_str(), external_id]).await?;
    schedule(db, NewJob { user_id: Some(u.id), kind: "digest".into(), cron: Some(format!("0 {} * * *", u.digest_hour)), tz: Some(u.tz.clone()), ..Default::default() }).await?;
    schedule(db, NewJob { user_id: Some(u.id), kind: "memory_review".into(), cron: Some("0 18 * * 0".into()), tz: Some(u.tz.clone()), ..Default::default() }).await?;
    Ok(u)
}

pub async fn get_user_by_id(db: &Db, id: i64) -> Result<Option<User>> {
    Ok(db.one("SELECT * FROM users WHERE id=$1", params![id]).await?.as_ref().map(User::from_row))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Identity { pub channel: String, pub external_id: String }
pub async fn identities_of(db: &Db, user_id: i64) -> Result<Vec<Identity>> {
    let rows = db.query("SELECT channel, external_id FROM identities WHERE user_id=$1 AND verified", params![user_id]).await?;
    Ok(rows.iter().map(|r| Identity { channel: r.string("channel"), external_id: r.string("external_id") }).collect())
}

/* ---------- linking other channels to an existing account ---------- */

pub async fn create_link_code(db: &Db, user_id: i64, channel: Option<Channel>) -> Result<String> {
    let code = hex::encode(rand::random::<[u8; 3]>()).to_uppercase(); // 6 chars
    db.query("INSERT INTO link_codes (code, user_id, channel, expires_at) VALUES ($1,$2,$3,$4)", params![code.as_str(), user_id, channel.map(|c| c.as_str()), from_ms(now_ms() + 15 * 60_000)]).await?;
    Ok(code)
}

pub async fn redeem_link_code(db: &Db, code: &str, channel: Channel, external_id: &str) -> Result<Option<User>> {
    let Some(row) = db
        .one("UPDATE link_codes SET used=true WHERE code=$1 AND NOT used AND expires_at > now() AND (channel IS NULL OR channel=$2) RETURNING user_id", params![code.to_uppercase(), channel.as_str()])
        .await?
    else {
        return Ok(None);
    };
    let user_id = row.int("user_id");
    db.query("INSERT INTO identities (user_id, channel, external_id) VALUES ($1,$2,$3) ON CONFLICT (channel, external_id) DO UPDATE SET user_id=EXCLUDED.user_id, verified=true", params![user_id, channel.as_str(), external_id]).await?;
    get_user_by_id(db, user_id).await
}

/* ---------- messages ---------- */

pub fn render_decision(d: &Decision) -> Reply {
    match d {
        Decision::Pending { pending_id, echo } => Reply {
            text: format!("{echo}\n\nGo ahead? This waits ten minutes for a yes."),
            ..Default::default()
        }
        .with_buttons(vec![Button::new("Yes, go ahead", format!("confirm:{pending_id}")), Button::new("No", format!("cancel:{pending_id}"))]),
        Decision::Ran { reply, undo_id, extra } => {
            let mut att = extra.clone().unwrap_or_default();
            if let Some(id) = undo_id {
                let mut b = att.buttons.take().unwrap_or_default();
                b.push(Button::new("Undo", format!("undo:{id}")));
                att.buttons = Some(b);
            }
            Reply { text: reply.clone(), att, ..Default::default() }
        }
        Decision::Ask { reply, .. } | Decision::Refused { reply } | Decision::Error { reply } => Reply::text(reply.clone()),
    }
}

fn yes() -> &'static JsRegex {
    js_re!(r"^(?:yes|y|yes please|yep|yeah|yup|confirm|go ahead|go|do it|sure|ok go|okay go|send it|pay it)[.!]*$", "i")
}
fn no() -> &'static JsRegex {
    js_re!(r"^(?:no|n|nope|nah|cancel|never ?mind|don'?t|stop|forget it|leave it)[.!]*$", "i")
}

/// `handleMessage` options.
#[derive(Clone)]
pub struct MsgOpts {
    pub forwarded: bool, pub channel: Channel, pub now: Option<DateTime<Utc>>,
    pub progress: Option<StepFn>, pub note: Option<StepFn>, pub draft: Option<DraftFn>,
    pub stop: Option<tokio_util::sync::CancellationToken>, pub voice: bool,
}
impl MsgOpts {
    pub fn new(channel: Channel) -> MsgOpts { MsgOpts { forwarded: false, channel, now: None, progress: None, note: None, draft: None, stop: None, voice: false } }
}

/// One message (or button, or picture) being handled: the database, the person as this handling sees them (the
/// TypeScript changed the one `user` object as it went: an open question set or dropped, the tier remembered), and
/// the context actions run with.
#[derive(Clone)]
struct Handling { db: Db, live: LiveUser, base: Ctx }

impl Handling {
    fn new(db: &Db, user: &User, base: Ctx) -> Handling { Handling { db: db.clone(), live: live_user(user), base } }
    fn user(&self) -> User { snapshot(&self.live) }
    /// The context with the person as they are now.
    fn ctx(&self) -> Ctx {
        let mut c = self.base.clone();
        c.user = self.user();
        c.live = Some(self.live.clone());
        c
    }
    /// After an action: the person's prefs as the database now has them. Actions save prefs key by key, where the
    /// TypeScript also changed the one shared `user` object; reading them back gives the next step, and the
    /// whole-prefs write in `setThread`, what that object would have held.
    async fn sync_prefs(&self) -> Result<()> {
        let id = self.live.lock().unwrap_or_else(|e| e.into_inner()).id;
        if let Some(r) = self.db.one("SELECT prefs FROM users WHERE id=$1", params![id]).await?
            && let Value::Object(p) = r.json("prefs")
        {
            self.live.lock().unwrap_or_else(|e| e.into_inner()).prefs = p;
        }
        Ok(())
    }
    /// `setThread(db, user, thread)`: the change is made to the person here too, as TypeScript did.
    async fn set_thread(&self, thread: Option<&Thread>) -> Result<()> {
        let before = self.user();
        {
            let mut u = self.live.lock().unwrap_or_else(|e| e.into_inner());
            match thread {
                Some(t) => {
                    u.prefs.insert("thread".into(), serde_json::to_value(t)?);
                }
                None => {
                    u.prefs.shift_remove("thread");
                }
            }
        }
        crate::intent::thread::set_thread(&self.db, &before, thread).await
    }
    /// Propose, and if the action asks a question, remember it.
    async fn decide(&self, ctx: &Ctx, action: &str, args: Value) -> Result<Reply> {
        let d = propose(ctx, action, args).await?;
        self.sync_prefs().await?;
        if let Decision::Ask { reply, thread } = &d {
            self.set_thread(Some(thread)).await?;
            return Ok(Reply::text(reply.clone()));
        }
        Ok(render_decision(&d))
    }
    async fn finish(&self, r: Reply) -> Result<Reply> {
        let user = self.user();
        let mut out = r.clone();
        out.text = polish(&r.text, VoiceOpts { persona: persona_of(&user.prefs), from_model: false });
        // What this turn DID travels with what it said, so whichever model picks up next knows (src/intent/route.rs).
        let action = r.att.action.clone().filter(|a| !a.is_empty());
        let meta = action.map(|a| P::json(&json!({ "action": a })));
        self.db.query("INSERT INTO messages (user_id, role, content, meta) VALUES ($1,'assistant',$2,$3)", params![user.id, redact(&js_slice(&out.text, 0, Some(2000))), meta]).await?;
        summarize_later(&self.db, &user);
        Ok(out)
    }
}

/// A step's reply as a Reply: the action it ran rides on `action`.
fn from_step(s: StepReply) -> Reply {
    Reply { text: s.text, att: s.att, ..Default::default() }
}
fn to_step(r: Reply, action: Option<String>) -> StepReply {
    let mut att = r.att;
    att.action = action.or(att.action.take());
    StepReply { text: r.text, att }
}
fn from_button(b: ButtonReply) -> Reply {
    let mut r = Reply::text(b.text);
    r.att.buttons = b.buttons;
    r.att.sticker = b.sticker;
    r.att.speak = b.speak;
    r
}
fn broke() -> Reply {
    let mut r = Reply::text(BROKE);
    r.att.sticker = Some("oops".into());
    r
}

/// Every message gets an answer in words, even when something underneath breaks.
pub async fn handle_message(db: &Db, user: &User, text: &str, opts: MsgOpts) -> Result<Reply> {
    // Asked to be deleted: nothing new is kept in the moment before the erase runs.
    if user.prefs.get("deleting") == Some(&Value::Bool(true)) {
        return Ok(Reply::text("Your account is being deleted, so I'm not keeping anything new. If you'd like back in afterwards, just say hello."));
    }
    match answer_message(db, user, text, opts).await {
        Ok(r) => Ok(r),
        Err(e) => {
            error!(err = %e, user = user.id, "message failed");
            Ok(broke())
        }
    }
}

async fn answer_message(db: &Db, user: &User, text: &str, opts: MsgOpts) -> Result<Reply> {
    let now = opts.now.unwrap_or_else(Utc::now);
    let mut base = Ctx::new(db.clone(), user.clone(), now).with_source(format!("[{}] {text}", opts.channel));
    base.progress = opts.progress.clone();
    base.note = opts.note.clone();
    base.draft = opts.draft.clone();
    base.stop = opts.stop.clone();
    let h = Handling::new(db, user, base);
    let t = js_trim(text);
    db.query("INSERT INTO messages (user_id, role, content, meta) VALUES ($1,'user',$2,$3)", params![user.id, redact(text), if opts.voice { Some(P::json(&json!({ "voice": true }))) } else { None }]).await?;

    // 0. Anything that must be seen first (someone in crisis), whatever else is open.
    if !opts.forwarded {
        for look in plugin_first_looks() {
            let said = look(db.clone(), h.user(), t.to_string()).await.ok().flatten();
            if let Some(said) = said.filter(|s| !s.is_empty()) {
                h.set_thread(None).await?;
                return h.finish(Reply::text(said)).await;
            }
        }
    }

    // 1. About the last thing we said.
    if yes().test(t) {
        let ctx = h.ctx();
        if let Some(pid) = latest_pending(&ctx).await? {
            return h.finish(render_decision(&confirm_pending(&ctx, pid).await?)).await;
        }
    }
    if no().test(t) {
        let ctx = h.ctx();
        if let Some(pid) = latest_pending(&ctx).await? {
            return h.finish(Reply::text(cancel_pending(&ctx, pid).await?)).await;
        }
        if open_thread(&h.user(), now).is_some() {
            h.set_thread(None).await?;
            return h.finish(Reply::text("Dropped it.")).await;
        }
    }
    if js_re!(r"^undo$", "i").test(t) {
        let row = db.one("SELECT id FROM undo_stack WHERE user_id=$1 AND NOT used ORDER BY id DESC LIMIT 1", params![user.id]).await?;
        let text = match row {
            Some(r) => undo(&h.ctx(), r.int("id")).await?,
            None => "There's nothing to undo.".to_string(),
        };
        return h.finish(Reply::text(text)).await;
    }
    if js_re!(r"^(?:pending|what'?s pending|what'?s waiting(?: on me)?|anything waiting)\??$", "i").test(t) {
        let rows = db.query("SELECT id, echo FROM pending_actions WHERE user_id=$1 AND resolved IS NULL AND expires_at > $2 ORDER BY id DESC LIMIT 5", params![user.id, now]).await?;
        let Some((last, rest)) = rows.split_first() else {
            return h.finish(Reply::text("Nothing is waiting on your yes.")).await;
        };
        let more = if rest.is_empty() { String::new() } else { format!("\n\nAlso waiting:\n{}", rest.iter().map(|r| format!("- {}", r.string("echo"))).collect::<Vec<_>>().join("\n")) };
        let id = last.int("id");
        return h
            .finish(Reply::text(format!("{}\n\nGo ahead?{more}", last.string("echo"))).with_buttons(vec![Button::new("Yes, go ahead", format!("confirm:{id}")), Button::new("No", format!("cancel:{id}"))]))
            .await;
    }
    if js_re!(r"^link$", "i").test(t) {
        let code = create_link_code(db, user.id, None).await?;
        let mail = mail_link(&code);
        let mut r = Reply::text(format!("Your link code is `{code}`. It works for fifteen minutes.\n\n{}\n\nOnce it's linked, everything you've told me is there too.", ways_in(Some(&code))));
        if let Some(page) = mail.and_then(|m| m.page).filter(|p| !p.is_empty()) {
            r.att.buttons = Some(vec![Button::new("Link my email", format!("url:{page}"))]);
        }
        return h.finish(r).await;
    }

    // 2. An open follow-up: read the message as the answer first.
    let thread = if opts.forwarded { None } else { open_thread(&h.user(), now) };
    if let Some(th) = &thread
        && let Some(answered) = answer_thread(&h, th, t).await? {
            return h.finish(answered).await;
        }

    // 2a. The whole menu, from any channel.
    if js_re!(r"^\/?(?:everything|all features|features|menu)$", "i").test(t) {
        return h.finish(Reply::text(everything_index().replacen(", or open a drawer below", "", 1))).await;
    }

    // 2b. An answer to a riddle or quiz that's still open.
    let played = if opts.forwarded { None } else { game_answer(db, &h.user(), t).await? };
    if let Some(p) = played {
        return h.finish(from_button(p)).await;
    }

    // 2c. Following the conversation: two asks in one sentence, run in order, and words that point back at what was
    // just listed or set ("cancel the second one", "6am instead"). See src/modules/followup.rs.
    if !opts.forwarded {
        if let Some(asks) = split_asks(t) {
            let mut intents: Vec<Intent> = Vec::new();
            for a in &asks {
                let i = match resolve_reference(&h.ctx(), a).await? {
                    Some(i) => Some(i),
                    None => parse_by_rules(a),
                };
                let Some(i) = i else {
                    intents.clear();
                    break;
                };
                intents.push(i);
            }
            if intents.len() > 1 {
                if thread.is_some() {
                    h.set_thread(None).await?;
                }
                let mut replies: Vec<Reply> = Vec::new();
                for i in &intents {
                    replies.push(h.decide(&h.ctx(), &i.action, Value::Object(i.args.clone())).await?);
                }
                let joined = replies.iter().map(|r| r.text.as_str()).collect::<Vec<_>>().join("\n\n");
                let mut last = replies.pop().unwrap_or_default();
                last.text = joined;
                return h.finish(last).await;
            }
        }
        if let Some(pointed) = resolve_reference(&h.ctx(), t).await? {
            if thread.is_some() {
                h.set_thread(None).await?;
            }
            let r = h.decide(&h.ctx(), &pointed.action, Value::Object(pointed.args)).await?;
            return h.finish(r).await;
        }
    }

    // 3. "Can you track meds?"
    // A question that carries the real thing ("is this legit: …", "can you explain tx 0x…") is a request, not a question about me.
    let ruled = parse_by_rules(t);
    let request = ruled.as_ref().is_some_and(|r| {
        specific().test(t)
            || js_re!(r"^how (?:do|can) i (?:cancel|unsubscribe from|stop paying for)\b", "i").test(t)
            || ["app.open", "about.engine", "account.export", "account.delete", "limits.reach", "privacy.scan", "email.link"].contains(&r.action.as_str())
    });
    if !opts.forwarded && is_capability_question(t) && !request
        && let Some(a) = answer_capability(t, user.name.as_deref()) {
            if thread.is_some() {
                h.set_thread(None).await?;
            }
            return h.finish(Reply::text(a)).await;
        }

    // 3a. Forwarded: a feature may want to look at it (a message that smells like a scam).
    if opts.forwarded {
        for rule in plugin_forwarded_rules() {
            if let Some(i) = rule(t)
                && get_action(&i.action).is_some_and(|a| a.tier == 1) {
                    let r = h.decide(&h.ctx(), &i.action, Value::Object(i.args)).await?;
                    return h.finish(r).await;
                }
        }
    }

    // 4. Intent. A model that needs several steps runs them through the same engine as everything else (agent.rs).
    let thread_cleared = Arc::new(AtomicBool::new(false));
    let run_tool: ToolRunner = {
        let h = h.clone();
        let thread = thread.clone();
        let cleared = thread_cleared.clone();
        Arc::new(move |action: String, args: Map<String, Value>| {
            let h = h.clone();
            let has_thread = thread.is_some();
            let cleared = cleared.clone();
            Box::pin(async move {
                if has_thread && !cleared.load(Ordering::SeqCst) {
                    cleared.store(true, Ordering::SeqCst);
                    h.set_thread(None).await?;
                }
                let d = propose(&h.ctx(), &action, Value::Object(args)).await?;
                h.sync_prefs().await?;
                match &d {
                    Decision::Ran { .. } => Ok(StepResult { stop: false, reply: to_step(render_decision(&d), Some(action.clone())), changed: !looks_only(&action) }),
                    Decision::Ask { reply, thread } => {
                        h.set_thread(Some(thread)).await?;
                        Ok(StepResult { stop: true, reply: StepReply { text: reply.clone(), ..Default::default() }, changed: false })
                    }
                    _ => Ok(StepResult { stop: true, reply: to_step(render_decision(&d), None), changed: false }),
                }
            })
        })
    };
    let mut rctx = h.ctx();
    rctx.thread = thread.clone();
    let intent = resolve_live(text, &rctx, ResolveOpts { forwarded: opts.forwarded, run_tool: Some(run_tool) }, &h.live).await?;
    match intent {
        ModelResult::Ran { reply } => {
            if thread.is_some() && !thread_cleared.load(Ordering::SeqCst) {
                h.set_thread(None).await?;
            }
            h.finish(from_step(reply)).await
        }
        ModelResult::Reply { text, source, clear_thread } => {
            // Still waiting on the follow-up and the user said something unrelated and unparseable: ask once more, briefly.
            if let Some(th) = &thread {
                if source.as_deref() != Some("model") && !clear_thread {
                    return h.finish(Reply::text(format!("{text}\n\n(Still waiting on: {} Say skip to carry on without it.)", th.question.to_lowercase()))).await;
                }
                h.set_thread(None).await?;
            }
            h.finish(Reply::text(text)).await
        }
        ModelResult::Action { intent, .. } => {
            if thread.is_some() {
                h.set_thread(None).await?;
            }
            let r = h.decide(&h.ctx(), &intent.action, Value::Object(intent.args)).await?;
            h.finish(r).await
        }
    }
}

/// Try to read `text` as the answer to an open follow-up. None means: not an answer, read it fresh.
async fn answer_thread(h: &Handling, thread: &Thread, text: &str) -> Result<Option<Reply>> {
    let Some(action) = get_action(&thread.action) else {
        h.set_thread(None).await?;
        return Ok(None);
    };
    if skip().test(text) {
        h.set_thread(None).await?;
        let mut ctx = h.ctx();
        ctx.skip_ask = true;
        return h.decide(&ctx, &thread.action, Value::Object(thread.args.clone())).await.map(Some);
    }
    let ctx = h.ctx();
    let filled = match &action.fill {
        Some(fill) => fill(&thread.need, text, &Value::Object(thread.args.clone()), &ctx),
        None => default_fill(&thread.need, text, &ctx),
    };
    let Some(filled) = filled else { return Ok(None) };
    h.set_thread(None).await?;
    let mut args = thread.args.clone();
    for (k, v) in filled {
        args.insert(k, v);
    }
    h.decide(&h.ctx(), &thread.action, Value::Object(args)).await.map(Some)
}

/// Generic slot filling for the common slot names.
fn default_fill(need: &str, text: &str, ctx: &Ctx) -> Option<Map<String, Value>> {
    match need {
        "when" => parse_when(text, &ctx.user.tz, ctx.now).map(|_| obj! { "when" => text }),
        "dates" => parse_range(text, &ctx.user.tz, ctx.now).map(|r| obj! { "start" => iso(&r.start), "end" => r.end.map(|e| iso(&e)) }),
        "budget" => parse_money(text).map(|m| obj! { "budget" => num(m.amount), "currency" => m.currency }),
        "amount" => {
            let m = parse_money(text).map(|m| (m.amount, Some(m.currency))).or_else(|| {
                if js_re!(r"^\d").test(text) { Some((js_number(&js_re!(r"[^\d.]", "g").replace(text, "")), None)) } else { None }
            });
            m.map(|(amount, currency)| obj! { "amount" => num(amount), "currency" => currency.filter(|c| !c.is_empty()) })
        }
        _ => {
            if js_len(text) < 200 {
                let mut m = Map::new();
                m.insert(need.to_string(), Value::String(text.to_string()));
                Some(m)
            } else {
                None
            }
        }
    }
}

/// Button presses (Telegram callback_data, web button, or "1"/"2" on SMS).
pub async fn handle_callback(db: &Db, user: &User, data: &str, now: DateTime<Utc>) -> Result<Reply> {
    let mut user = user.clone();
    let run = async {
        // A tap is a sign of life too (a legacy plan's inactivity window counts it).
        db.query("UPDATE users SET prefs = prefs || jsonb_build_object('lastTap', $2::bigint) WHERE id=$1", params![user.id, now.timestamp_millis()]).await?;
        user.prefs.insert("lastTap".into(), json!(now.timestamp_millis()));
        answer_button(db, &user, data, now).await
    };
    match run.await {
        Ok(r) => Ok(r),
        Err(e) => {
            error!(err = %e, user = user.id, data = data, "button failed");
            Ok(broke())
        }
    }
}

/// `photoSuggestions` in prefs: `{ id, text, at }`.
fn photo_offers(user: &User) -> Vec<Value> {
    user.prefs.get("photoSuggestions").and_then(Value::as_array).cloned().unwrap_or_default()
}

async fn answer_button(db: &Db, user: &User, data: &str, now: DateTime<Utc>) -> Result<Reply> {
    let h = Handling::new(db, user, Ctx::new(db.clone(), user.clone(), now).with_source(format!("[button {data}]")));
    let parts: Vec<&str> = data.split(':').collect();
    let (kind, a, b) = (parts[0], parts.get(1).copied(), parts.get(2).copied());
    let say = |text: &str, buttons: Option<Vec<Button>>| -> Reply {
        let mut r = Reply::text(polish(text, VoiceOpts { persona: persona_of(&user.prefs), from_model: false }));
        r.att.buttons = buttons;
        r
    };
    let n = |s: Option<&str>| js_number(s.unwrap_or("NaN")) as i64;
    // Outside Telegram an "open the app" button is just its address.
    if kind == "webapp" {
        return Ok(say(&format!("Open {} to use lifeline on the web, or install it from there as an app.", js_slice(data, 7, None)), None));
    }
    if kind == "url" {
        return Ok(say(&format!("Open this: {}", js_slice(data, 4, None)), None));
    }
    match kind {
        "confirm" => {
            let r = render_decision(&confirm_pending(&h.ctx(), n(a)).await?);
            let s = say(&r.text, r.att.buttons.clone());
            let mut out = r;
            out.text = s.text;
            out.att.buttons = s.att.buttons;
            Ok(out)
        }
        "cancel" => Ok(say(&cancel_pending(&h.ctx(), n(a)).await?, None)),
        "undo" => Ok(say(&undo(&h.ctx(), n(a)).await?, None)),
        "rem" => {
            if a == Some("done") {
                let d = mark_done(db, user.id, n(b)).await?;
                let text = if d.repeats {
                    let next = d.next.as_deref().and_then(parse_js_date).filter(|t| *t > Utc::now());
                    format!("Done for this time. It rings again {}.", match next {
                        Some(t) => human(t, &user.tz, Utc::now()),
                        None => "next time it's due".to_string(),
                    })
                } else {
                    "Done. Off the list.".to_string()
                };
                return Ok(say(&text, None));
            }
            snooze(db, user.id, n(b), 60).await?;
            Ok(say("Snoozed. I'll bring it back in an hour.", None))
        }
        "med" => {
            let ok = resolve_log_checked(db, user.id, n(b), if a == Some("taken") { "taken" } else { "skipped" }).await?;
            Ok(say(if ok { if a == Some("taken") { "Logged as taken." } else { "Logged as skipped." } } else { "I couldn't find that dose any more." }, None))
        }
        "mem" => {
            if a == Some("keep") {
                db.query("UPDATE memories SET confirmed=true WHERE id=$1 AND user_id=$2", params![n(b), user.id]).await?;
            } else {
                db.query("DELETE FROM memories WHERE id=$1 AND user_id=$2", params![n(b), user.id]).await?;
            }
            Ok(say(if a == Some("keep") { "Kept." } else { "Dropped." }, None))
        }
        "persona" => {
            let r = render_decision(&propose(&h.ctx(), "persona.set", Value::Object(obj! { "preset" => a })).await?);
            Ok(say(&r.text, r.att.buttons))
        }
        "g" => {
            let r = answer_game(db, user, &js_slice(data, 2, None)).await?;
            h.finish(from_button(r)).await
        }
        "photo" => {
            let list = photo_offers(user);
            let sug = list.iter().find(|p| p.get("id").and_then(Value::as_str) == a);
            let fresh = sug.is_some_and(|s| ((now_ms() as f64) - s.get("at").and_then(Value::as_f64).unwrap_or(f64::NAN)).partial_cmp(&((24 * 3_600_000) as f64)) != Some(std::cmp::Ordering::Greater));
            let Some(sug) = sug.filter(|_| fresh) else {
                return Ok(say("That picture's moved on. Send it again if you want me to keep something from it.", None));
            };
            let rest: Vec<Value> = list.iter().filter(|p| p.get("id").and_then(Value::as_str) != a).cloned().collect();
            db.query("UPDATE users SET prefs = prefs || $2::jsonb WHERE id=$1", params![user.id, P::json(&json!({ "photoSuggestions": rest }))]).await?;
            let text = sug.get("text").and_then(Value::as_str).unwrap_or("").to_string();
            let r = keep_from_photo(&h, &h.ctx(), &text).await?;
            h.finish(r).await
        }
        _ => match button_handler(data) {
            Some(f) => {
                let r = f(db.clone(), user.clone(), data.to_string(), now).await?;
                h.finish(from_button(r)).await
            }
            None => Ok(say("That button doesn't do anything any more.", None)),
        },
    }
}

/// For text-only channels: map "1"/"2" replies to the last message's buttons.
pub fn buttons_as_text(r: &Reply) -> String {
    let text = to_plain(&r.text);
    let buttons = r.buttons();
    if buttons.is_empty() {
        return text;
    }
    let links: Vec<&Button> = buttons.iter().filter(|b| b.data.starts_with("url:")).collect();
    let taps: Vec<&Button> = buttons.iter().filter(|b| !b.data.starts_with("url:") && !b.data.starts_with("webapp:")).collect();
    let mut out = vec![text];
    out.extend(links.iter().map(|b| format!("{}: {}", b.label, js_slice(&b.data, 4, None))));
    out.push(if taps.is_empty() { String::new() } else { taps.iter().enumerate().map(|(i, b)| format!("{}) {}", i + 1, b.label)).collect::<Vec<_>>().join("  ") });
    out.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n")
}

/// A picture someone sent, with whatever they wrote under it. I say what I see, answer their question,
/// search when they ask where to buy or what it costs, and offer to keep anything useful in it.
pub async fn handle_photo(db: &Db, user: &User, image: Vec<u8>, mime: &str, caption: &str, channel: Channel) -> Result<Reply> {
    match answer_photo(db, user, image, mime, caption, channel).await {
        Ok(r) => Ok(r),
        Err(e) => {
            error!(err = %e, user = user.id, "photo failed");
            Ok(broke())
        }
    }
}

async fn answer_photo(db: &Db, user: &User, image: Vec<u8>, mime: &str, caption: &str, channel: Channel) -> Result<Reply> {
    let h = Handling::new(db, user, Ctx::new(db.clone(), user.clone(), Utc::now()));
    let cap = js_trim(caption);
    db.query("INSERT INTO messages (user_id, role, content) VALUES ($1,'user',$2)", params![user.id, format!("[picture]{}", if cap.is_empty() { String::new() } else { format!(" {}", redact(cap)) })]).await?;
    if !media_abilities().see {
        return h.finish(Reply::text("Looking at pictures isn't switched on for this circle yet. Tell me what's in it and I'll take it from there.")).await;
    }
    if !allow("see", user.id) {
        return h.finish(Reply::text("That's a lot of pictures for one day; I'll be able to look again tomorrow.")).await;
    }
    let Some(seen) = see(image, mime, cap).await else {
        return h.finish(Reply::text("I couldn't make that picture out just now. Try again in a minute, or tell me what's in it.")).await;
    };
    // The picture itself isn't kept, but what it showed is: whichever model answers the next message can see it was there.
    let shown = js_slice(&js_re!(r"\s+", "g").replace(&seen.reply, " "), 0, Some(360));
    let _ = db
        .query(
            r#"UPDATE messages SET content=$3, meta = COALESCE(meta, '{}'::jsonb) || '{"picture":true}'::jsonb WHERE id = (SELECT max(id) FROM messages WHERE user_id=$1 AND role='user') AND content LIKE '[picture]%' AND $2 = $2"#,
            params![user.id, cap, redact(&format!("[picture: {shown}]{}", if cap.is_empty() { String::new() } else { format!(" {cap}") }))],
        )
        .await;
    let mut text = seen.reply.clone();
    if !cap.is_empty()
        && js_re!(r"\b(?:where (?:can|do|to)|buy|price|cost|how much|search|look (?:it )?up|find (?:it|this|me)|similar|who (?:makes|made|sells))\b", "i").test(cap)
        && media_abilities().search
        && allow("search", user.id)
        && let Some(f) = search(&format!("{cap}. The picture shows: {}", js_slice(&seen.reply, 0, Some(400))), &user.tz).await {
            let sources = if f.sources.is_empty() {
                String::new()
            } else {
                let mut links = Vec::new();
                for x in &f.sources {
                    let label = match &x.title {
                        Some(t) => t.clone(),
                        None => url::Url::parse(&x.uri)?.host_str().unwrap_or("").to_string(),
                    };
                    links.push(format!("[{}]({})", js_re!(r"[\[\]]", "g").replace(&label, ""), x.uri));
                }
                format!("\n\nSources: {}", links.join(", "))
            };
            text.push_str(&format!("\n\n{}{sources}", f.answer));
        }
    if let Some(suggestion) = &seen.suggestion {
        if js_re!(r"^(?:please )?(?:log|add|save|keep|track|remind|put|note|set)\b", "i").test(cap) {
            let ctx = Ctx::new(db.clone(), h.user(), Utc::now()).with_source(format!("[{channel} picture]"));
            let done = keep_from_photo(&h, &ctx, suggestion).await?;
            let mut r = done.clone();
            r.text = format!("{text}\n\n{}", done.text);
            return h.finish(r).await;
        }
        let id = to_base36(now_ms());
        let mut list = photo_offers(user);
        let keep_from = list.len().saturating_sub(4);
        list.drain(..keep_from);
        list.push(json!({ "id": id, "text": suggestion, "at": now_ms() }));
        db.query("UPDATE users SET prefs = prefs || $2::jsonb WHERE id=$1", params![user.id, P::json(&json!({ "photoSuggestions": list }))]).await?;
        return h.finish(Reply::text(text).with_buttons(vec![Button::new(seen.label.clone().unwrap_or_else(|| "Keep it".into()), format!("photo:{id}"))])).await;
    }
    h.finish(Reply::text(text)).await
}

/// `n.toString(36)`
fn to_base36(mut n: i64) -> String {
    let digits = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if n == 0 {
        return "0".into();
    }
    let neg = n < 0;
    let mut out = Vec::new();
    while n != 0 {
        out.push(digits[(n % 36).unsigned_abs() as usize]);
        n /= 36;
    }
    if neg {
        out.push(b'-');
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// What a photo may turn into on its own: things that only add to your own records. Never settings, email, money or a yes.
fn from_photo() -> &'static JsRegex {
    js_re!(r"^(?:spend\.log|calendar\.add|medication\.add|list\.add|note\.add|reminder\.create|date\.add|trip\.(?:create|add_item)|assignment\.add|class\.add|measure\.log|habit\.checkin|cycle\.log)$")
}

/// Keep the useful thing a picture showed. The sentence came from a model reading the image, so it is
/// treated like forwarded text: no yes/no/undo/link shortcuts, and only actions that add to your own records.
async fn keep_from_photo(h: &Handling, ctx: &Ctx, suggestion: &str) -> Result<Reply> {
    let mut intent = parse_by_rules(suggestion).or_else(|| parse_loose(suggestion, ctx.now));
    if intent.is_none() {
        let r = resolve_live(suggestion, ctx, ResolveOpts { forwarded: true, run_tool: None }, &h.live).await?;
        intent = match r {
            ModelResult::Action { intent, .. } => Some(intent),
            _ => None,
        };
    }
    let allowed = intent.as_ref().is_some_and(|i| (from_photo().test(&i.action) || plugin_photo_actions().contains(&i.action)) && get_action(&i.action).is_some_and(|a| a.tier == 1));
    let Some(intent) = intent.filter(|_| allowed) else {
        return Ok(Reply::text(format!("I'd keep it as: \"{suggestion}\". Say that, or your own version, and I'll do it.")));
    };
    h.decide(ctx, &intent.action, Value::Object(intent.args)).await
}
