//! Port of `lifeline-ts/src/intent/route.ts` (137 lines of TypeScript).
//!
//! Which model thinks about a message, and how the conversation stays one conversation whichever model answers.
//!
//! Tiers: a quick model for quick things (a log, a hello, a short fact), a stronger one for thinking (explaining,
//! planning, comparing, drafting, anything long or multi-part). A quick answer that falls short is asked again of
//! the stronger model before the person sees it. A short follow-up to something that needed the stronger model stays
//! with it, so the quality doesn't drop mid-thread.
//!
//! Continuity: every model gets the same instructions, persona, memories, the last turns (with what each turn DID,
//! not only what it said, and what was in any picture), and a running summary of everything older. Switching tier
//! changes who's thinking, never what they know.

use crate::base::plugins::add_schema;
use crate::intent::providers::Completion;
use crate::prelude::*;

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    add_schema("ALTER TABLE messages ADD COLUMN IF NOT EXISTS meta JSONB");
}

fn thinking() -> &'static JsRegex {
    js_re!(r"\b(?:why|explain|compare|versus|vs\.?|plan|planning|strategy|should i|which is better|pros and cons|trade-?offs?|analy[sz]e|analysis|break (?:it|this) down|step by step|write|draft|rewrite|essay|letter|proposal|pitch|summari[sz]e|translate|code|debug|bug|error|function|regex|sql|calculate|work out|figure out|how (?:do|can|should|would) i|help me (?:decide|think|understand|plan|write)|what do you think|advice|recommend|research|review)\b", "i")
}
fn quick() -> &'static JsRegex {
    js_re!(r"^(?:hi|hey|hello|yo|gm|gn|good (?:morning|afternoon|evening|night)|thanks?(?: you)?|thx|ok(?:ay)?|cool|nice|lol|haha|yes|no|yeah|nope|sure|done|great|perfect|got it)\b[\s!.?]*$", "i")
}
fn follow_up() -> &'static JsRegex {
    js_re!(r"^(?:and|but|so|why|how|what about|go on|continue|more|elaborate|explain|really|ok and|then)\b", "i")
}

/// tier: "fast" | "smart"
#[derive(Debug, Clone, PartialEq)]
pub struct Route { pub tier: &'static str, pub why: &'static str }

#[derive(Debug, Clone, Copy, Default)]
pub struct TierOpts { pub forwarded: bool, pub thread: bool }

/// The tier for this message. Pure apart from the person's last tier (kept in prefs).
pub fn tier_for(text: &str, prefs: &Map<String, Value>, now: DateTime<Utc>, opts: TierOpts) -> Route {
    let t = js_trim(text);
    let last = prefs.get("lastTier");
    let recent_smart = last.and_then(|l| l.get("tier")).and_then(Value::as_str) == Some("smart")
        && last.and_then(|l| l.get("at")).and_then(Value::as_f64).is_some_and(|at| (now.timestamp_millis() as f64) - at < (10 * 60_000) as f64);
    if opts.forwarded {
        return Route { tier: "smart", why: "forwarded content" };
    }
    if js_re!(r"\[picture").test(t) {
        return Route { tier: "smart", why: "a picture" };
    }
    if quick().test(t) {
        return Route { tier: "fast", why: "small talk" };
    }
    if recent_smart && (js_len(t) <= 80 || follow_up().test(t)) {
        return Route { tier: "smart", why: "follow-up to a thinking turn" };
    }
    if js_len(t) > 280 {
        return Route { tier: "smart", why: "long message" };
    }
    if js_re!(r"\?", "g").match_strings(t).len() >= 2 {
        return Route { tier: "smart", why: "several questions" };
    }
    if thinking().test(t) {
        return Route { tier: "smart", why: "needs thinking" };
    }
    if opts.thread {
        return Route { tier: "fast", why: "answering a follow-up question" };
    }
    Route { tier: "fast", why: "quick" }
}

fn shortfall() -> &'static JsRegex {
    js_re!(r"\b(?:i'?m not sure|i don'?t know|i can'?t (?:help|answer|do) (?:that|this|with)|i'?m unable to|i do not have (?:enough|the) information|as an ai)\b", "i")
}

/// Did the quick model fall short? Then the stronger one answers instead, with the same context. Checked before the
/// person sees anything (a streamed draft is simply replaced).
pub fn fell_short(res: Option<&Completion>, text: &str, tool_names: &[String]) -> bool {
    let Some(res) = res else { return true };
    if res.stopped {
        return false;
    }
    if let Some(tc) = &res.tool_call {
        return !tool_names.contains(&tc.name);
    }
    let out = js_trim(&res.text);
    if out.is_empty() {
        return true;
    }
    if shortfall().test(out) {
        return true;
    }
    // Wrote "[did web.search]" instead of calling it: the answer came from memory, dressed up as a search.
    if js_re!(r"^\[did ", "i").test(out) {
        return true;
    }
    let tt = js_trim(text);
    let asked = js_re!(r"\?\s*$").test(tt) || js_re!(r"^(?:what|why|how|when|where|who|which|can|could|should|is|are|do|does)\b", "i").test(tt);
    asked && js_len(tt) > 60 && js_len(out) < 40
}

pub async fn remember_tier(db: &Db, user: &mut User, tier: &str, now: DateTime<Utc>) {
    let v = json!({ "tier": tier, "at": now.timestamp_millis() });
    user.prefs.insert("lastTier".into(), v.clone());
    let _ = db.query("UPDATE users SET prefs = prefs || jsonb_build_object('lastTier', $2::jsonb) WHERE id=$1", params![user.id, P::json(&v)]).await;
}

/* ---------------- one conversation, whoever answers ---------------- */

pub const HISTORY_TURNS: usize = 14;

/// The last turns as the model sees them. Replies go in exactly as they were said: a "[did x]" prefix on them was
/// copied by models into new replies ("[did web.search] Premier League fixtures..."). What each reply did rides
/// alongside instead (`did`), and becomes a short log in the system prompt (see did_log). A voice note or a picture
/// still says so on the person's own turn, which a model never writes.
#[derive(Debug, Clone, PartialEq)]
pub struct Turn { pub role: String, pub content: String, pub did: Option<String> }

/// `String(x)` for a JSON value.
fn js_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.as_f64().map(js_num_str).unwrap_or_else(|| n.to_string()),
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Array(a) => a.iter().map(|x| if x.is_null() { String::new() } else { js_string(x) }).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".into(),
    }
}

/// `historyFor(db, userId, limit = HISTORY_TURNS)`
pub async fn history_for(db: &Db, user_id: i64, limit: usize) -> Result<Vec<Turn>> {
    let rows = db.query("SELECT role, content, meta FROM messages WHERE user_id=$1 ORDER BY id DESC LIMIT $2", params![user_id, limit]).await?;
    Ok(rows
        .iter()
        .rev()
        .map(|r| {
            let m = match r.json("meta") {
                Value::Object(m) => m,
                _ => Map::new(),
            };
            let role = r.string("role");
            let content = r.string("content");
            if role == "assistant" {
                let did = m.get("action").filter(|a| truthy(a)).map(js_string);
                return Turn { role, content, did };
            }
            let content = if m.get("voice").is_some_and(truthy) { format!("[said in a voice note] {content}") } else { content };
            Turn { role, content, did: None }
        })
        .collect())
}

/// "Your last replies and what each did", newest last, for the system prompt. Empty when no reply came from an action.
pub fn did_log(turns: &[Turn]) -> String {
    let did: Vec<&Turn> = turns.iter().filter(|t| t.role == "assistant" && t.did.as_ref().is_some_and(|d| !d.is_empty())).collect();
    if did.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = did[did.len().saturating_sub(6)..]
        .iter()
        .map(|t| {
            let flat = js_re!(r"\s+", "g").replace(&t.content, " ");
            format!("- {}: \"{}{}\"", t.did.as_deref().unwrap_or(""), js_slice(&flat, 0, Some(90)), if js_len(&t.content) > 90 { "..." } else { "" })
        })
        .collect();
    format!("What your recent replies did, oldest first (for you only; never write these notes or any [bracketed] tag in a reply):\n{}", lines.join("\n"))
}

/// Any bracketed note a model copied from somewhere ("[did web.search]", "[said in a voice note]") comes off a reply.
pub fn strip_tags(text: &str) -> String {
    let a = js_re!(r"^(?:\s*\[(?:did [^\]]{1,80}|said in a voice note[^\]]{0,40})\]\s*)+", "i").replace(text, "");
    js_re!(r"\n\s*\[did [^\]]{1,80}\]\s*", "gi").replace(&a, "\n")
}

/// What an assistant turn did, kept with it (the action, and the tier that thought about it). role: "user" | "assistant"
pub async fn tag_last_turn(db: &Db, user_id: i64, role: &str, meta: &Map<String, Value>) {
    if meta.is_empty() {
        return;
    }
    let _ = db
        .query("UPDATE messages SET meta = COALESCE(meta, '{}'::jsonb) || $3::jsonb WHERE id = (SELECT max(id) FROM messages WHERE user_id=$1 AND role=$2)", params![user_id, role, P::json(meta)])
        .await;
}

/// The running summary of everything older than the last turns, for the system prompt.
pub fn summary_of(prefs: &Map<String, Value>) -> Option<String> {
    prefs.get("convo").and_then(|c| c.get("summary")).filter(|s| truthy(s)).map(js_string)
}

pub type Summarize = Arc<dyn Fn(String) -> BoxFuture<'static, Result<Option<String>>> + Send + Sync>;

/// Fold older turns into the running summary once enough have piled up beyond the window. Uses the quick model, runs
/// after the reply has gone out, and never blocks anything. `summarize` is the model call (injected, so tests can stub it).
pub async fn roll_summary(db: &Db, user: &mut User, summarize: Summarize) -> Result<bool> {
    let c = user.prefs.get("convo").cloned().unwrap_or(Value::Null);
    let upto = c.get("upto").filter(|v| !v.is_null()).cloned().unwrap_or(json!(0));
    let newest = db.query("SELECT id FROM messages WHERE user_id=$1 ORDER BY id DESC LIMIT $2", params![user.id, HISTORY_TURNS]).await?;
    let cut = if newest.len() == HISTORY_TURNS { newest[newest.len() - 1].int("id") } else { 0 };
    if cut == 0 {
        return Ok(false);
    }
    let older = db.query("SELECT id, role, content, meta FROM messages WHERE user_id=$1 AND id > $2 AND id < $3 ORDER BY id", params![user.id, &upto, cut]).await?;
    if older.len() < 10 {
        return Ok(false);
    }
    let transcript = older
        .iter()
        .map(|m| {
            let meta = m.json("meta");
            let did = meta.get("action").filter(|a| truthy(a)).map(|a| format!(" (did {})", js_string(a))).unwrap_or_default();
            format!("{}{did}: {}", if m.string("role") == "user" { "Them" } else { "lifeline" }, js_slice(&m.string("content"), 0, Some(400)))
        })
        .collect::<Vec<_>>()
        .join("\n");
    let so_far = c.get("summary").filter(|s| truthy(s)).map(|s| format!("Summary so far:\n{}\n\n", js_string(s))).unwrap_or_default();
    let prompt = format!("{so_far}Newer turns:\n{transcript}\n\nWrite the updated summary of this conversation for the assistant to carry forward: what the person is working on or going through, decisions made, things promised or pending, names, places and numbers that matter, and their tone. At most 140 words, plain sentences, no preamble.");
    let s = match summarize(prompt).await {
        Ok(s) => s,
        Err(e) => {
            warn!(err = %e, "summary failed");
            None
        }
    };
    let Some(s) = s.filter(|s| !s.is_empty()) else { return Ok(false) };
    let convo = json!({ "summary": js_slice(js_trim(&s), 0, Some(1200)), "upto": older[older.len() - 1].int("id") });
    user.prefs.insert("convo".into(), convo.clone());
    db.query("UPDATE users SET prefs = prefs || jsonb_build_object('convo', $2::jsonb) WHERE id=$1", params![user.id, P::json(&convo)]).await?;
    Ok(true)
}
