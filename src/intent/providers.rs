//! Port of `lifeline-ts/src/intent/providers.ts` (364 lines of TypeScript).
//!
//! Model providers behind one interface: Anthropic (the Messages API over HTTPS, as the TypeScript SDK called it),
//! Gemini (REST) and any OpenAI-compatible endpoint (Groq by default). MODEL_PROVIDER picks the first to try; every
//! other configured provider is a fallback. Gemini additionally offers Google Search grounding, used by the scout.

use crate::base::http::client;
use crate::prelude::*;
use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};
use std::time::Duration as StdDuration;
use tokio::time::Instant;

#[derive(Debug, Clone, PartialEq)]
pub struct Tool { pub name: String, pub description: String, pub schema: Value }
/// role: "user" | "assistant"
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Msg { pub role: String, pub content: String }
impl Msg {
    pub fn user(c: impl Into<String>) -> Msg { Msg { role: "user".into(), content: c.into() } }
    pub fn assistant(c: impl Into<String>) -> Msg { Msg { role: "assistant".into(), content: c.into() } }
}
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall { pub name: String, pub args: Map<String, Value> }
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Usage { pub input: i64, pub output: i64 }
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Completion {
    pub text: String, pub tool_call: Option<ToolCall>, pub usage: Usage,
    pub grounding: Option<Vec<crate::base::media::Source>>,
    /// The person stopped it part way; `text` is what was written by then.
    pub stopped: bool,
    /// "fast" | "smart": which tier actually answered.
    pub tier: Option<String>,
}
#[derive(Clone, Default)]
pub struct CompleteOpts {
    pub system: String, pub messages: Vec<Msg>, pub tools: Vec<Tool>, pub max_tokens: Option<u32>, pub grounded: bool, pub json: bool,
    /// Stream: called with the text so far (never JSON, never tool arguments).
    pub on_text: Option<Arc<dyn Fn(String) + Send + Sync>>,
    pub signal: Option<tokio_util::sync::CancellationToken>,
    /// "fast" | "smart" (default smart)
    pub tier: Option<String>,
}

const CALL_TIMEOUT_MS: u64 = 15_000;
/// A streamed answer keeps arriving, so it gets longer overall (the first words still have to come quickly).
const STREAM_TIMEOUT_MS: u64 = 60_000;
/// A provider that just timed out or failed on its side sits out for a minute, so every message isn't kept waiting on it.
const REST_MS: i64 = 60_000;

fn streams(o: &CompleteOpts) -> bool { o.on_text.is_some() && !o.json }
fn stopped_by(o: &CompleteOpts) -> bool { o.signal.as_ref().is_some_and(|s| s.is_cancelled()) }
fn on_text(o: &CompleteOpts, t: &str) {
    if let Some(f) = &o.on_text {
        f(t.to_string());
    }
}

/// A failed call, with the JavaScript error `name` the TypeScript looked at ("TimeoutError", "AbortError", or anything else).
#[derive(Debug, Clone)]
pub(crate) struct CallErr { pub name: &'static str, pub message: String }
impl CallErr {
    fn other(m: impl Into<String>) -> CallErr { CallErr { name: "Error", message: m.into() } }
    fn timeout() -> CallErr { CallErr { name: "TimeoutError", message: "The operation was aborted due to timeout".into() } }
    fn abort() -> CallErr { CallErr { name: "AbortError", message: "This operation was aborted".into() } }
    /// What node's fetch says when the request never got an answer.
    fn fetch(e: reqwest::Error) -> CallErr {
        if e.is_timeout() { CallErr::timeout() } else { CallErr::other("fetch failed") }
    }
}
impl std::fmt::Display for CallErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(&self.message) }
}
impl std::error::Error for CallErr {}

/// Runs `fut` under `signalFor(o, ms)`: the deadline, or the person pressing Stop, ends it.
async fn guarded<T>(o: &CompleteOpts, deadline: Instant, fut: impl std::future::Future<Output = Result<T, CallErr>>) -> Result<T, CallErr> {
    let stop = o.signal.clone();
    tokio::select! {
        r = fut => r,
        _ = tokio::time::sleep_until(deadline) => Err(CallErr::timeout()),
        _ = async { match &stop { Some(s) => s.cancelled().await, None => std::future::pending::<()>().await } } => Err(CallErr::abort()),
    }
}

/// Server-sent events from a response: each `data:` line, parsed as JSON.
struct Sse { resp: reqwest::Response, buf: Vec<u8>, done: bool }
impl Sse {
    fn new(resp: reqwest::Response) -> Sse { Sse { resp, buf: Vec::new(), done: false } }
    async fn next(&mut self) -> Result<Option<Value>, CallErr> {
        loop {
            while let Some(i) = self.buf.iter().position(|&b| b == b'\n') {
                let raw: Vec<u8> = self.buf.drain(..=i).collect();
                let s = String::from_utf8_lossy(&raw[..i]).to_string();
                let line = js_trim(&s);
                let Some(d) = line.strip_prefix("data:") else { continue };
                let d = js_trim(d);
                if d == "[DONE]" {
                    self.done = true;
                    return Ok(None);
                }
                // a keep-alive or a broken line is skipped
                if let Ok(v) = serde_json::from_str::<Value>(d) {
                    return Ok(Some(v));
                }
            }
            if self.done {
                return Ok(None);
            }
            match self.resp.chunk().await {
                Ok(Some(c)) => self.buf.extend_from_slice(&c),
                Ok(None) => {
                    self.done = true;
                    return Ok(None);
                }
                Err(e) => return Err(CallErr::other(format!("terminated: {e}"))),
            }
        }
    }
}

/// Rate-limits draft updates: push often, the callback fires at most every `ms`.
pub struct Throttle { pub push: Arc<dyn Fn(String) + Send + Sync>, pub flush: Arc<dyn Fn() + Send + Sync>, pub cancel: Arc<dyn Fn() + Send + Sync> }

struct ThrottleState { last: i64, pending: Option<String>, timer: Option<tokio::task::JoinHandle<()>> }

/// Calls `f` at most every `ms` (TypeScript default 450), always with the latest text, and once more at the end.
pub fn throttle(f: Arc<dyn Fn(String) + Send + Sync>, ms: u64) -> Throttle {
    let st = Arc::new(Mutex::new(ThrottleState { last: 0, pending: None, timer: None }));
    let fire: Arc<dyn Fn() + Send + Sync> = {
        let st = st.clone();
        Arc::new(move || {
            let t = {
                let mut g = st.lock().unwrap_or_else(|e| e.into_inner());
                let t = g.pending.take();
                if t.is_some() {
                    g.last = now_ms();
                }
                t
            };
            if let Some(t) = t {
                // the draft is a nicety
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(t)));
            }
        })
    };
    let push = {
        let st = st.clone();
        let fire = fire.clone();
        Arc::new(move |t: String| {
            let mut g = st.lock().unwrap_or_else(|e| e.into_inner());
            g.pending = Some(t);
            let wait = ms as i64 - (now_ms() - g.last);
            if wait <= 0 {
                if let Some(h) = g.timer.take() {
                    h.abort();
                }
                drop(g);
                fire();
            } else if g.timer.is_none() {
                let st2 = st.clone();
                let fire2 = fire.clone();
                g.timer = Some(tokio::spawn(async move {
                    tokio::time::sleep(StdDuration::from_millis(wait as u64)).await;
                    st2.lock().unwrap_or_else(|e| e.into_inner()).timer = None;
                    fire2();
                }));
            }
        })
    };
    let flush = {
        let st = st.clone();
        let fire = fire.clone();
        Arc::new(move || {
            if let Some(h) = st.lock().unwrap_or_else(|e| e.into_inner()).timer.take() {
                h.abort();
            }
            fire();
        })
    };
    let cancel = {
        let st = st.clone();
        Arc::new(move || {
            let mut g = st.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(h) = g.timer.take() {
                h.abort();
            }
            g.pending = None;
        })
    };
    Throttle { push, flush, cancel }
}

/// Every provider that has a key, the chosen one first.
pub fn provider_chain() -> Vec<&'static str> {
    let c = config();
    let has = |p: &str| match p {
        "anthropic" => !c.anthropic_key.is_empty(),
        "gemini" => !c.gemini_key.is_empty(),
        "openai" => !c.openai_compat_key.is_empty(),
        _ => false,
    };
    let mut order: Vec<&'static str> = Vec::new();
    if let Some(p) = ["anthropic", "gemini", "openai"].into_iter().find(|p| *p == c.model_provider)
        && has(p) {
            order.push(p);
        }
    for p in ["anthropic", "openai", "gemini"] {
        if has(p) && !order.contains(&p) {
            order.push(p);
        }
    }
    order
}

pub fn provider_name() -> Option<&'static str> { provider_chain().first().copied() }

/// Last model outcome, for /doctor and the fallback message.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Diagnostics { pub last_error: Option<String>, pub last_ok_at: Option<i64>, pub last_error_at: Option<i64>, pub last_provider: Option<String>, pub errors: Vec<(String, String)> }

#[derive(Default)]
struct State {
    diagnostics: Diagnostics,
    resting: HashMap<String, i64>,
    /// Providers retire models every few months; when one says a model doesn't exist, the best current one is kept here.
    resolved_openai: Option<String>,
    resolved_gemini: Option<String>,
    /// A fast model that turned out not to exist.
    fast_gone: HashSet<String>,
}
static STATE: LazyLock<Mutex<State>> = LazyLock::new(Default::default);
fn state() -> std::sync::MutexGuard<'static, State> { STATE.lock().unwrap_or_else(|e| e.into_inner()) }

pub fn diagnostics() -> Diagnostics { state().diagnostics.clone() }

/// (openai-compatible model, gemini model) in use.
pub fn models_in_use() -> (String, String) {
    let s = state();
    let c = config();
    (s.resolved_openai.clone().unwrap_or_else(|| c.openai_compat_model.clone()), s.resolved_gemini.clone().unwrap_or_else(|| c.gemini_model.clone()))
}

/// Try each configured provider in turn. Within a provider: the full request, then the same request without tools
/// (many endpoints choke on tool lists), and on Groq a rate limit drops to the lighter model. Every attempt has a
/// time limit, so one slow provider never stalls the conversation. force_provider: "anthropic" | "gemini" | "openai".
/// None when no provider answered (TypeScript threw the last error; see `try_complete`).
pub async fn complete(opts: CompleteOpts, force_provider: Option<&str>) -> Option<Completion> {
    try_complete(opts, force_provider).await.ok().flatten()
}

/// `complete` with the TypeScript's rejection kept: Ok(None) when no provider is configured, Err(last error) when
/// every provider failed.
pub(crate) async fn try_complete(opts: CompleteOpts, force_provider: Option<&str>) -> Result<Option<Completion>, CallErr> {
    let all: Vec<String> = match force_provider {
        Some(p) => vec![p.to_string()],
        None => provider_chain().into_iter().map(str::to_string).collect(),
    };
    if all.is_empty() {
        return Ok(None);
    }
    let now = now_ms();
    let awake: Vec<String> = {
        let s = state();
        all.iter().filter(|p| s.resting.get(*p).copied().unwrap_or(0) <= now).cloned().collect()
    };
    // If every provider is resting, try them anyway rather than give up.
    let chain = if awake.is_empty() { all } else { awake };
    let mut last: Option<CallErr> = None;
    for p in &chain {
        let mut attempts = vec![opts.clone()];
        if !opts.tools.is_empty() {
            attempts.push(CompleteOpts { tools: Vec::new(), ..opts.clone() });
        }
        for attempt in attempts {
            match call(p, attempt).await {
                Ok(r) => {
                    let mut s = state();
                    s.diagnostics.last_ok_at = Some(now_ms());
                    s.diagnostics.last_provider = Some(p.clone());
                    s.diagnostics.errors.retain(|(k, _)| k != p);
                    s.resting.remove(p);
                    return Ok(Some(r));
                }
                Err(e) => {
                    if stopped_by(&opts) {
                        // stopped before a word came
                        return Ok(Some(Completion { stopped: true, ..Default::default() }));
                    }
                    let timed = e.name == "TimeoutError" || e.name == "AbortError";
                    let msg = js_slice(&format!("{p}: {}", if timed { format!("no answer within {}s", CALL_TIMEOUT_MS / 1000) } else { e.message.clone() }), 0, Some(300));
                    {
                        let mut s = state();
                        s.diagnostics.last_error = Some(msg.clone());
                        s.diagnostics.last_error_at = Some(now_ms());
                        match s.diagnostics.errors.iter_mut().find(|(k, _)| k == p) {
                            Some(slot) => slot.1 = msg,
                            None => s.diagnostics.errors.push((p.clone(), msg)),
                        }
                    }
                    let bad = js_re!(r"\b(401|403|404)\b").test(&e.message);
                    let side = e.name == "TimeoutError" || js_re!(r"\b5\d\d\b").test(&e.message);
                    last = Some(e);
                    // bad key or no such model: go straight to the next provider
                    if bad {
                        break;
                    }
                    // A timeout or a 5xx is the provider, not the tool list: retrying without tools would only wait again.
                    if side {
                        if force_provider.is_none() {
                            state().resting.insert(p.clone(), now_ms() + REST_MS);
                        }
                        break;
                    }
                }
            }
        }
    }
    Err(last.unwrap_or_else(|| CallErr::other("null")))
}

async fn call(p: &str, o: CompleteOpts) -> Result<Completion, CallErr> {
    match p {
        "anthropic" => anthropic(o).await,
        "gemini" => gemini(o).await,
        _ => openai_compat(o).await,
    }
}

fn is_groq() -> bool { js_re!(r"groq\.com").test(&config().openai_compat_base_url) }

/// The fast model for a provider, or None when there's no separate fast tier (or it turned out not to exist).
pub fn fast_model(p: &str) -> Option<String> {
    if state().fast_gone.contains(p) {
        return None;
    }
    let c = config();
    let nz = |s: &String| if s.is_empty() { None } else { Some(s.clone()) };
    match p {
        "openai" => nz(&c.openai_compat_fast_model).or_else(|| if is_groq() { nz(&c.openai_compat_fallback_model) } else { None }),
        "gemini" => nz(&c.gemini_fast_model),
        // Anthropic: MODEL is quick; MODEL_SMART is the thinker
        _ => if c.anthropic_smart_model.is_empty() { None } else { Some(c.model.clone()) },
    }
}

/// The model a call uses: fast when asked and there is one, else the smart (main) model. Returns (model, tier).
pub fn model_for(p: &str, tier: Option<&str>) -> (String, &'static str) {
    let c = config();
    let smart = match p {
        "openai" => state().resolved_openai.clone().unwrap_or_else(|| c.openai_compat_model.clone()),
        "gemini" => state().resolved_gemini.clone().unwrap_or_else(|| c.gemini_model.clone()),
        _ => if c.anthropic_smart_model.is_empty() { c.model.clone() } else { c.anthropic_smart_model.clone() },
    };
    let fast = if tier.unwrap_or("smart") == "fast" { fast_model(p) } else { None };
    match fast {
        Some(f) if f != smart => (f, "fast"),
        _ => (smart, "smart"),
    }
}

fn mark_fast_gone(p: &str) { state().fast_gone.insert(p.to_string()); }

/// Pick from a provider's own list: the first preference that matches, skipping speech, image, embedding and guard models.
pub fn pick_model(ids: &[String], prefer: &[&JsRegex]) -> Option<String> {
    let skip = js_re!(r"whisper|tts|audio|image|vision-only|embed|guard|safeguard|moderation|live|transcribe|aqa|imagen|veo|learnlm|robotics|computer-use", "i");
    let usable: Vec<&String> = ids.iter().filter(|id| !skip.test(id)).collect();
    let pre = js_re!(r"preview|exp", "i");
    for re in prefer {
        let mut hits: Vec<&String> = usable.iter().copied().filter(|id| re.test(id)).collect();
        if !hits.is_empty() {
            hits.sort_by(|a, b| {
                let d = version_of(b) - version_of(a);
                if d != 0.0 && !d.is_nan() {
                    d.partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal)
                } else {
                    (pre.test(a) as i32).cmp(&(pre.test(b) as i32))
                }
            });
            return Some(hits[0].clone());
        }
    }
    usable.first().map(|s| s.to_string())
}
fn version_of(id: &str) -> f64 {
    let rest = js_re!(r"^.*?(?:gemini|qwen|llama|gpt-oss)[-/]?", "i").replace(id, "");
    js_re!(r"(\d+(?:\.\d+)?)").exec(&rest).map(|m| js_number(m.str(1))).unwrap_or(0.0)
}

/// `String(v)` for an id from a provider's list.
fn id_string(v: Option<&Value>) -> String {
    match v {
        None => "undefined".into(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.as_f64().map(js_num_str).unwrap_or_else(|| n.to_string()),
        Some(Value::Null) => "null".into(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(_) => "[object Object]".into(),
    }
}

async fn get_json(req: reqwest::RequestBuilder) -> Option<Value> {
    let r = req.timeout(StdDuration::from_millis(8000)).send().await.ok()?;
    if !r.status().is_success() {
        return None;
    }
    Some(r.json::<Value>().await.unwrap_or_else(|_| json!({})))
}

async fn discover_openai() -> Option<String> {
    let c = config();
    let j = get_json(client().get(format!("{}/models", c.openai_compat_base_url)).header("authorization", format!("Bearer {}", c.openai_compat_key))).await?;
    let ids: Vec<String> = j.get("data").and_then(Value::as_array).map(|a| a.iter().filter(|m| m.get("active") != Some(&Value::Bool(false))).map(|m| id_string(m.get("id"))).collect()).unwrap_or_default();
    pick_model(&ids, &[js_re!(r"gpt-oss-120b", "i"), js_re!(r"gpt-oss-20b", "i"), js_re!(r"qwen.*\d{2,}b", "i"), js_re!(r"llama.*70b", "i"), js_re!(r"llama", "i"), js_re!(r"mixtral|mistral", "i")])
}

async fn discover_gemini() -> Option<String> {
    let c = config();
    let j = get_json(client().get(format!("https://generativelanguage.googleapis.com/v1beta/models?pageSize=200&key={}", c.gemini_key))).await?;
    let ids: Vec<String> = j
        .get("models")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter(|m| m.get("supportedGenerationMethods").and_then(Value::as_array).is_some_and(|x| x.iter().any(|v| v == "generateContent")))
                .map(|m| js_re!(r"^models\/").replace(&id_string(m.get("name")), ""))
                .collect()
        })
        .unwrap_or_default();
    pick_model(&ids, &[js_re!(r"^gemini-flash-latest$"), js_re!(r"^gemini-[\d.]+-flash$"), js_re!(r"^gemini-[\d.]+-flash(?!-lite)"), js_re!(r"^gemini-[\d.]+-pro$"), js_re!(r"^gemini")])
}

/// A response, as far as the status checks need it: the body text is read for anything but a success.
enum Posted { Ok(reqwest::Response), Failed { status: u16, text: String } }
impl Posted {
    fn status(&self) -> u16 {
        match self {
            Posted::Ok(r) => r.status().as_u16(),
            Posted::Failed { status, .. } => *status,
        }
    }
    fn text(&self) -> &str {
        match self {
            Posted::Ok(_) => "",
            Posted::Failed { text, .. } => text,
        }
    }
}

/// POST JSON under `signalFor(o, ms)`. Returns the response and the deadline its body must arrive by.
async fn post_json(o: &CompleteOpts, url: &str, headers: &[(&str, String)], body: &Value, ms: u64) -> Result<(Posted, Instant), CallErr> {
    let deadline = Instant::now() + StdDuration::from_millis(ms);
    let mut req = client().post(url).header("content-type", "application/json").body(serde_json::to_string(body).unwrap_or_default());
    for (k, v) in headers {
        req = req.header(*k, v);
    }
    let posted = guarded(o, deadline, async move {
        let r = req.send().await.map_err(CallErr::fetch)?;
        if r.status().is_success() {
            Ok(Posted::Ok(r))
        } else {
            let status = r.status().as_u16();
            let text = r.text().await.map_err(CallErr::fetch)?;
            Ok(Posted::Failed { status, text })
        }
    })
    .await?;
    Ok((posted, deadline))
}

async fn read_json(o: &CompleteOpts, deadline: Instant, r: reqwest::Response) -> Result<Value, CallErr> {
    guarded(o, deadline, async move {
        let t = r.text().await.map_err(CallErr::fetch)?;
        serde_json::from_str::<Value>(&t).map_err(|e| CallErr { name: "SyntaxError", message: e.to_string() })
    })
    .await
}

fn args_of(v: Option<&Value>) -> Map<String, Value> {
    match v {
        Some(Value::Object(m)) => m.clone(),
        _ => Map::new(),
    }
}
fn parse_args(s: &str) -> Map<String, Value> { args_of(serde_json::from_str::<Value>(s).ok().as_ref()) }
fn int_of(v: Option<&Value>) -> i64 { v.and_then(Value::as_f64).map(|f| f as i64).unwrap_or(0) }

/// Any OpenAI-compatible chat endpoint: Groq, OpenRouter, Cerebras, Mistral, Together, or OpenAI itself. Set
/// OPENAI_COMPAT_BASE_URL + OPENAI_COMPAT_API_KEY + OPENAI_COMPAT_MODEL. Tool calling needs a model that supports
/// it (Groq openai/gpt-oss-120b does; most OpenRouter free models do).
async fn openai_compat(mut o: CompleteOpts) -> Result<Completion, CallErr> {
    let c = config();
    loop {
        let mut body = json!({
            "model": c.openai_compat_model,
            "max_tokens": o.max_tokens.unwrap_or(1500),
            "messages": std::iter::once(json!({ "role": "system", "content": o.system })).chain(o.messages.iter().map(|m| json!({ "role": m.role, "content": m.content }))).collect::<Vec<_>>(),
        });
        if o.json {
            body["response_format"] = json!({ "type": "json_object" });
        }
        // gpt-oss thinks before it answers; for a chat assistant, short thinking keeps replies quick.
        let current = state().resolved_openai.clone().unwrap_or_else(|| c.openai_compat_model.clone());
        if js_re!(r"gpt-oss").test(&current) && is_groq() {
            body["reasoning_effort"] = json!("low");
        }
        if !o.tools.is_empty() {
            body["tools"] = Value::Array(o.tools.iter().map(|t| json!({ "type": "function", "function": { "name": t.name, "description": t.description, "parameters": gemini_schema(&t.schema) } })).collect());
            body["tool_choice"] = json!("auto");
        }
        let live = streams(&o);
        if live {
            body["stream"] = json!(true);
        }
        let url = format!("{}/chat/completions", c.openai_compat_base_url);
        let headers = [("authorization", format!("Bearer {}", c.openai_compat_key))];
        let ms = if live { STREAM_TIMEOUT_MS } else { CALL_TIMEOUT_MS };
        let post = |model: String| {
            let mut b = body.clone();
            b["model"] = json!(model);
            let (o, url, headers) = (&o, &url, &headers);
            async move { post_json(o, url, headers, &b, ms).await }
        };
        let (main, tier_used) = model_for("openai", o.tier.as_deref());
        let (mut r, mut deadline) = post(main.clone()).await?;
        // A fast model that isn't there: stop asking for it, and answer with the smart one.
        if tier_used == "fast" && (r.status() == 404 || (r.status() == 400 && js_re!(r"model", "i").test(r.text()))) {
            mark_fast_gone("openai");
            o.tier = Some("smart".into());
            continue;
        }
        // Rate-limited, too large, or the model was retired: try the second model before giving up on this provider.
        if matches!(r.status(), 429 | 413 | 404) && !c.openai_compat_fallback_model.is_empty() && c.openai_compat_fallback_model != main {
            (r, deadline) = post(c.openai_compat_fallback_model.clone()).await?;
        }
        if (r.status() == 404 || (r.status() == 400 && js_re!(r"model", "i").test(r.text())))
            && let Some(found) = discover_openai().await.filter(|f| *f != main) {
                (r, deadline) = post(found.clone()).await?;
                if matches!(r, Posted::Ok(_)) {
                    state().resolved_openai = Some(found);
                }
            }
        let resp = match r {
            Posted::Ok(resp) => resp,
            Posted::Failed { status, text } => {
                return Err(CallErr::other(format!("{} {status}: {}", js_re!(r"^https?:\/\/").replace(&c.openai_compat_base_url, ""), js_slice(&text, 0, Some(200)))));
            }
        };
        if live {
            let (mut text, mut name, mut arg_text, mut usage, mut stopped) = (String::new(), String::new(), String::new(), Usage::default(), false);
            let mut sse = Sse::new(resp);
            loop {
                match guarded(&o, deadline, sse.next()).await {
                    Ok(None) => break,
                    Ok(Some(ev)) => {
                        let d = ev.pointer("/choices/0/delta").cloned().unwrap_or(json!({}));
                        if let Some(s) = d.get("content").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                            text.push_str(s);
                            if name.is_empty() {
                                on_text(&o, &text);
                            }
                        }
                        for t in d.get("tool_calls").and_then(Value::as_array).cloned().unwrap_or_default() {
                            if let Some(n) = t.pointer("/function/name").filter(|v| truthy(v)) {
                                name.push_str(&id_string(Some(n)));
                            }
                            if let Some(a) = t.pointer("/function/arguments").filter(|v| truthy(v)) {
                                arg_text.push_str(&id_string(Some(a)));
                            }
                        }
                        let u = ev.get("usage").filter(|u| !u.is_null()).or_else(|| ev.pointer("/x_groq/usage")).filter(|u| truthy(u));
                        if let Some(u) = u {
                            usage = Usage { input: int_of(u.get("prompt_tokens")), output: int_of(u.get("completion_tokens")) };
                        }
                    }
                    Err(e) => {
                        if !stopped_by(&o) {
                            return Err(e);
                        }
                        stopped = true;
                        break;
                    }
                }
            }
            let args = if arg_text.is_empty() { Map::new() } else { parse_args(&arg_text) };
            return Ok(Completion {
                text: js_trim(&text).to_string(),
                tool_call: if !name.is_empty() && !stopped { Some(ToolCall { name, args }) } else { None },
                usage,
                tier: Some(tier_used.into()),
                stopped,
                ..Default::default()
            });
        }
        let j = read_json(&o, deadline, resp).await?;
        let m = j.pointer("/choices/0/message").cloned().unwrap_or(json!({}));
        let tc = m.pointer("/tool_calls/0/function").filter(|v| !v.is_null()).cloned();
        let args = tc.as_ref().and_then(|t| t.get("arguments")).and_then(Value::as_str).filter(|s| !s.is_empty()).map(parse_args).unwrap_or_default();
        return Ok(Completion {
            text: js_trim(m.get("content").and_then(Value::as_str).unwrap_or("")).to_string(),
            tool_call: tc.map(|t| ToolCall { name: id_string(t.get("name")), args }),
            usage: Usage { input: int_of(j.pointer("/usage/prompt_tokens")), output: int_of(j.pointer("/usage/completion_tokens")) },
            tier: Some(tier_used.into()),
            ..Default::default()
        });
    }
}

/* ---------------- Anthropic: the Messages API, as @anthropic-ai/sdk 1.3.0 sends it ---------------- */

const ANTHROPIC_URL: &str = "https://api.anthropic.com/v1/messages";

/// The SDK's request headers (timeout in whole seconds, no retries).
fn anthropic_headers(timeout_ms: u64, stream: bool) -> reqwest::header::HeaderMap {
    let mut h = reqwest::header::HeaderMap::new();
    let mut put = |k: &'static str, v: String| {
        if let Ok(v) = reqwest::header::HeaderValue::from_str(&v) {
            h.insert(k, v);
        }
    };
    put("accept", "application/json".into());
    put("content-type", "application/json".into());
    put("user-agent", "Anthropic/JS 1.3.0".into());
    put("x-stainless-retry-count", "0".into());
    put("x-stainless-timeout", (timeout_ms / 1000).to_string());
    put("anthropic-version", "2026-10-21".into());
    put("authorization", format!("Bearer {}", config().anthropic_key));
    if stream {
        put("x-stainless-helper-method", "stream".into());
    }
    h
}

/// The SDK's APIError message: `${status} ${body.message ?? JSON.stringify(body) ?? text}`.
fn anthropic_error(status: Option<u16>, text: &str) -> CallErr {
    let parsed = serde_json::from_str::<Value>(text).ok();
    let msg = match &parsed {
        Some(v) => match v.get("message") {
            Some(Value::String(s)) if !s.is_empty() => s.clone(),
            Some(m) if truthy(m) => serde_json::to_string(m).unwrap_or_default(),
            _ => serde_json::to_string(v).unwrap_or_default(),
        },
        None => text.to_string(),
    };
    CallErr::other(match status {
        Some(s) if !msg.is_empty() => format!("{s} {msg}"),
        Some(s) => format!("{s} status code (no body)"),
        None if !msg.is_empty() => msg,
        None => "(no status code or body)".into(),
    })
}

/// Text blocks joined, the first tool_use, and the usage, from a finished message.
fn anthropic_result(content: &[Value], usage: Usage, tier: &str) -> Completion {
    let text = content.iter().filter(|c| c.get("type") == Some(&json!("text"))).map(|c| id_string(c.get("text"))).collect::<Vec<_>>().join("\n");
    let tool = content.iter().find(|c| c.get("type") == Some(&json!("tool_use")));
    Completion {
        text: js_trim(&text).to_string(),
        tool_call: tool.map(|t| ToolCall { name: id_string(t.get("name")), args: args_of(t.get("input")) }),
        usage,
        tier: Some(tier.into()),
        ..Default::default()
    }
}

async fn anthropic(mut o: CompleteOpts) -> Result<Completion, CallErr> {
    loop {
        let (model, tier) = model_for("anthropic", o.tier.as_deref());
        let mut req = json!({
            "model": model,
            "max_tokens": o.max_tokens.unwrap_or(1500),
            "system": o.system,
        });
        if !o.tools.is_empty() {
            req["tools"] = Value::Array(o.tools.iter().map(|t| json!({ "name": t.name, "description": t.description, "input_schema": t.schema })).collect());
        }
        req["messages"] = Value::Array(o.messages.iter().map(|m| json!({ "role": m.role, "content": m.content })).collect());
        if streams(&o) {
            return anthropic_stream(&o, req, tier).await;
        }
        // No signal reaches a plain call; the SDK's timeout covers the request until its answer arrives.
        let sent = tokio::time::timeout(
            StdDuration::from_millis(CALL_TIMEOUT_MS),
            client().post(ANTHROPIC_URL).headers(anthropic_headers(CALL_TIMEOUT_MS, false)).body(serde_json::to_string(&req).unwrap_or_default()).send(),
        )
        .await;
        let resp = match sent {
            Err(_) => Err(CallErr::other("Request timed out.")),
            Ok(Err(_)) => Err(CallErr::other("Connection error.")),
            Ok(Ok(r)) => Ok(r),
        };
        let res = match resp {
            Ok(r) if r.status().is_success() => {
                let t = r.text().await.map_err(|_| CallErr::other("Connection error."))?;
                serde_json::from_str::<Value>(&t).map_err(|e| CallErr { name: "SyntaxError", message: e.to_string() })
            }
            Ok(r) => {
                let status = r.status().as_u16();
                let t = r.text().await.unwrap_or_default();
                Err(anthropic_error(Some(status), &t))
            }
            Err(e) => Err(e),
        };
        let res = match res {
            Ok(v) => v,
            Err(e) => {
                if tier == "fast" && js_re!(r"not_found|404").test(&e.message) {
                    mark_fast_gone("anthropic");
                    o.tier = Some("smart".into());
                    continue;
                }
                return Err(e);
            }
        };
        let content = res.get("content").and_then(Value::as_array).cloned().unwrap_or_default();
        let usage = Usage { input: int_of(res.pointer("/usage/input_tokens")), output: int_of(res.pointer("/usage/output_tokens")) };
        return Ok(anthropic_result(&content, usage, tier));
    }
}

/// `client.messages.stream(req)`: text deltas go to onText as they arrive; Stop aborts and keeps what was written.
async fn anthropic_stream(o: &CompleteOpts, mut req: Value, tier: &str) -> Result<Completion, CallErr> {
    req["stream"] = json!(true);
    let mut text = String::new();
    let run = async {
        let send = client().post(ANTHROPIC_URL).headers(anthropic_headers(STREAM_TIMEOUT_MS, true)).body(serde_json::to_string(&req).unwrap_or_default()).send();
        let r = match tokio::time::timeout(StdDuration::from_millis(STREAM_TIMEOUT_MS), send).await {
            Err(_) => return Err(CallErr::other("Request timed out.")),
            Ok(Err(_)) => return Err(CallErr::other("Connection error.")),
            Ok(Ok(r)) => r,
        };
        if !r.status().is_success() {
            let status = r.status().as_u16();
            let t = r.text().await.unwrap_or_default();
            return Err(anthropic_error(Some(status), &t));
        }
        let mut sse = Sse::new(r);
        let mut content: Vec<Value> = Vec::new();
        let mut json_bufs: Vec<String> = Vec::new();
        let mut usage = Usage::default();
        while let Some(ev) = sse.next().await? {
            match ev.get("type").and_then(Value::as_str).unwrap_or("") {
                "message_start" => {
                    usage.input = int_of(ev.pointer("/message/usage/input_tokens"));
                    usage.output = int_of(ev.pointer("/message/usage/output_tokens"));
                }
                "content_block_start" => {
                    content.push(ev.get("content_block").cloned().unwrap_or(json!({})));
                    json_bufs.push(String::new());
                }
                "content_block_delta" => {
                    let i = ev.get("index").and_then(Value::as_u64).map(|i| i as usize).unwrap_or(content.len().saturating_sub(1));
                    let d = ev.get("delta").cloned().unwrap_or(json!({}));
                    match d.get("type").and_then(Value::as_str).unwrap_or("") {
                        "text_delta" => {
                            let delta = id_string(d.get("text"));
                            if let Some(b) = content.get_mut(i) {
                                let cur = b.get("text").and_then(Value::as_str).unwrap_or("").to_string();
                                b["text"] = json!(cur + &delta);
                            }
                            text.push_str(&delta);
                            on_text(o, &text);
                        }
                        "input_json_delta" => {
                            if let Some(buf) = json_bufs.get_mut(i) {
                                buf.push_str(d.get("partial_json").and_then(Value::as_str).unwrap_or(""));
                                if let (Ok(v), Some(b)) = (serde_json::from_str::<Value>(buf), content.get_mut(i)) {
                                    b["input"] = v;
                                }
                            }
                        }
                        _ => {}
                    }
                }
                "message_delta" => {
                    if let Some(u) = ev.get("usage") {
                        usage.output = int_of(u.get("output_tokens"));
                        if u.get("input_tokens").is_some_and(|v| !v.is_null()) {
                            usage.input = int_of(u.get("input_tokens"));
                        }
                    }
                }
                "error" => return Err(anthropic_error(None, &serde_json::to_string(&ev).unwrap_or_default())),
                _ => {}
            }
        }
        Ok(anthropic_result(&content, usage, tier))
    };
    let stop = o.signal.clone();
    let out = tokio::select! {
        r = run => r,
        _ = async { match &stop { Some(s) => s.cancelled().await, None => std::future::pending::<()>().await } } => Err(CallErr::other("Request was aborted.")),
    };
    match out {
        Ok(c) => Ok(c),
        Err(e) => {
            if !stopped_by(o) {
                return Err(e);
            }
            Ok(Completion { text: js_trim(&text).to_string(), stopped: true, ..Default::default() })
        }
    }
}

/// Strip JSON-schema keys Gemini's function declarations reject.
pub fn gemini_schema(s: &Value) -> Value {
    match s {
        Value::Array(a) => Value::Array(a.iter().map(gemini_schema).collect()),
        Value::Object(m) => {
            let mut out = Map::new();
            for (k, v) in m {
                if ["$schema", "additionalProperties", "default", "$ref", "title"].contains(&k.as_str()) {
                    continue;
                }
                out.insert(k.clone(), gemini_schema(v));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn sources_of(chunks: Option<&Value>) -> Vec<crate::base::media::Source> {
    chunks
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|g| {
                    let uri = g.pointer("/web/uri").filter(|u| truthy(u))?;
                    Some(crate::base::media::Source { uri: id_string(Some(uri)), title: g.pointer("/web/title").filter(|t| !t.is_null()).map(|t| id_string(Some(t))) })
                })
                .collect()
        })
        .unwrap_or_default()
}

async fn gemini(mut o: CompleteOpts) -> Result<Completion, CallErr> {
    let c = config();
    loop {
        let mut gen_cfg = json!({ "maxOutputTokens": o.max_tokens.unwrap_or(1500) });
        if o.json {
            gen_cfg["responseMimeType"] = json!("application/json");
        }
        let mut body = json!({
            "systemInstruction": { "parts": [{ "text": o.system }] },
            "contents": o.messages.iter().map(|m| json!({ "role": if m.role == "assistant" { "model" } else { "user" }, "parts": [{ "text": m.content }] })).collect::<Vec<_>>(),
            "generationConfig": gen_cfg,
        });
        let mut tools: Vec<Value> = Vec::new();
        if !o.tools.is_empty() {
            tools.push(json!({ "functionDeclarations": o.tools.iter().map(|t| json!({ "name": t.name, "description": t.description, "parameters": gemini_schema(&t.schema) })).collect::<Vec<_>>() }));
        }
        if o.grounded {
            tools.push(json!({ "google_search": {} }));
        }
        if !tools.is_empty() {
            body["tools"] = Value::Array(tools);
        }
        let live = streams(&o);
        let ms = if live { STREAM_TIMEOUT_MS } else if o.grounded { CALL_TIMEOUT_MS * 3 } else { CALL_TIMEOUT_MS };
        let post = |model: String| {
            let url = format!(
                "https://generativelanguage.googleapis.com/v1beta/models/{model}:{}key={}",
                if live { "streamGenerateContent?alt=sse&" } else { "generateContent?" },
                c.gemini_key
            );
            let (o, body) = (&o, &body);
            async move { post_json(o, &url, &[], body, ms).await }
        };
        let tier_arg = if o.grounded { Some(o.tier.clone().unwrap_or_else(|| "smart".into())) } else { o.tier.clone() };
        let (main, tier_used) = model_for("gemini", tier_arg.as_deref());
        let (mut r, mut deadline) = post(main.clone()).await?;
        if tier_used == "fast" && (r.status() == 404 || (r.status() == 400 && js_re!(r"model", "i").test(r.text()))) {
            mark_fast_gone("gemini");
            o.tier = Some("smart".into());
            continue;
        }
        if r.status() == 404
            && let Some(found) = discover_gemini().await.filter(|f| *f != main) {
                (r, deadline) = post(found.clone()).await?;
                if matches!(r, Posted::Ok(_)) {
                    state().resolved_gemini = Some(found);
                }
            }
        let resp = match r {
            Posted::Ok(resp) => resp,
            Posted::Failed { status, text } => return Err(CallErr::other(format!("gemini {status}: {}", js_slice(&text, 0, Some(200))))),
        };
        if live {
            let (mut text, mut fc, mut usage, mut grounding, mut stopped): (String, Option<Value>, Usage, Vec<crate::base::media::Source>, bool) = (String::new(), None, Usage::default(), Vec::new(), false);
            let mut sse = Sse::new(resp);
            loop {
                match guarded(&o, deadline, sse.next()).await {
                    Ok(None) => break,
                    Ok(Some(ev)) => {
                        let cand = ev.pointer("/candidates/0").cloned().unwrap_or(Value::Null);
                        for p in cand.pointer("/content/parts").and_then(Value::as_array).cloned().unwrap_or_default() {
                            if let Some(f) = p.get("functionCall").filter(|f| truthy(f)) {
                                fc = Some(f.clone());
                            } else if let Some(s) = p.get("text").and_then(Value::as_str)
                                && !p.get("thought").is_some_and(truthy) {
                                    text.push_str(s);
                                    if fc.is_none() {
                                        on_text(&o, &text);
                                    }
                                }
                        }
                        grounding.extend(sources_of(cand.pointer("/groundingMetadata/groundingChunks")));
                        if let Some(u) = ev.get("usageMetadata").filter(|u| truthy(u)) {
                            usage = Usage { input: int_of(u.get("promptTokenCount")), output: int_of(u.get("candidatesTokenCount")) };
                        }
                    }
                    Err(e) => {
                        if !stopped_by(&o) {
                            return Err(e);
                        }
                        stopped = true;
                        break;
                    }
                }
            }
            return Ok(Completion {
                text: js_trim(&text).to_string(),
                tool_call: fc.filter(|_| !stopped).map(|f| ToolCall { name: id_string(f.get("name")), args: args_of(f.get("args")) }),
                usage,
                grounding: Some(grounding),
                tier: Some(tier_used.into()),
                stopped,
            });
        }
        let j = read_json(&o, deadline, resp).await?;
        let parts = j.pointer("/candidates/0/content/parts").and_then(Value::as_array).cloned().unwrap_or_default();
        let fc = parts.iter().find(|p| p.get("functionCall").is_some_and(truthy)).and_then(|p| p.get("functionCall")).cloned();
        let text = parts.iter().filter(|p| p.get("text").is_some_and(truthy)).map(|p| id_string(p.get("text"))).collect::<Vec<_>>().join("\n");
        return Ok(Completion {
            text: js_trim(&text).to_string(),
            tool_call: fc.map(|f| ToolCall { name: id_string(f.get("name")), args: args_of(f.get("args")) }),
            usage: Usage { input: int_of(j.pointer("/usageMetadata/promptTokenCount")), output: int_of(j.pointer("/usageMetadata/candidatesTokenCount")) },
            grounding: Some(sources_of(j.pointer("/candidates/0/groundingMetadata/groundingChunks"))),
            tier: Some(tier_used.into()),
            ..Default::default()
        });
    }
}
