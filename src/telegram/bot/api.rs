//! The Telegram Bot API over the shared reqwest client, in place of grammY's `Api` with the
//! `@grammyjs/auto-retry` transformer (`autoRetry({ maxRetryAttempts: 3, maxDelaySeconds: 30 })`), and the
//! `InlineKeyboard` builder.
//!
//! Payloads follow grammY: JSON with null and undefined dropped (its `str()` replacer), or multipart when a file
//! is attached (every non-file field as text, objects as JSON, files as `attach://<id>` parts).

use crate::prelude::*;
use bytes::Bytes;
use std::time::Duration as StdDuration;

/// grammY's default API timeout (`timeoutSeconds: 500`).
const TIMEOUT: StdDuration = StdDuration::from_secs(500);
/// autoRetry: `maxRetryAttempts: 3`.
const MAX_RETRY_ATTEMPTS: i32 = 3;
/// autoRetry: `maxDelaySeconds: 30`.
const MAX_DELAY_SECONDS: f64 = 30.0;
/// autoRetry: the first back-off (seconds), doubled after each, capped at an hour.
const INITIAL_LAST_DELAY: u64 = 3;
const ONE_HOUR: u64 = 3600;

/// `GrammyError` (Telegram said no) or `HttpError` (the request never got a JSON answer).
#[derive(Debug, Clone)]
pub enum TgError {
    Api { method: String, code: i64, description: String, retry_after: Option<f64> },
    Http { method: String, message: String },
}
impl TgError {
    /// `e.description` (only Telegram's own errors have one).
    pub fn description(&self) -> Option<&str> {
        match self {
            TgError::Api { description, .. } => Some(description),
            TgError::Http { .. } => None,
        }
    }
    /// `e?.description ?? e?.message`
    pub fn desc_or_message(&self) -> String {
        match self {
            TgError::Api { description, .. } => description.clone(),
            TgError::Http { message, .. } => message.clone(),
        }
    }
    pub fn code(&self) -> Option<i64> {
        match self {
            TgError::Api { code, .. } => Some(*code),
            TgError::Http { .. } => None,
        }
    }
    pub fn method(&self) -> &str {
        match self {
            TgError::Api { method, .. } | TgError::Http { method, .. } => method,
        }
    }
}
impl std::fmt::Display for TgError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TgError::Api { method, code, description, .. } => write!(f, "Call to '{method}' failed! ({code}: {description})"),
            TgError::Http { message, .. } => f.write_str(message),
        }
    }
}
impl std::error::Error for TgError {}
pub type TgResult<T> = std::result::Result<T, TgError>;

/// `new InputFile(bytes, filename)`. Cheap to clone.
#[derive(Debug, Clone)]
pub struct InputFile {
    pub data: Bytes,
    pub filename: String,
}
impl InputFile {
    pub fn new(data: impl Into<Bytes>, filename: impl Into<String>) -> InputFile {
        InputFile { data: data.into(), filename: filename.into() }
    }
    /// `new InputFile(path)`: the file's bytes, named after it.
    pub fn from_path(path: &std::path::Path) -> std::io::Result<InputFile> {
        let data = std::fs::read(path)?;
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        Ok(InputFile::new(data, name))
    }
}

/// `JSON.stringify(v, (_, v) => v ?? undefined)`: null drops out of objects.
fn strip_nulls(v: &Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(m.iter().filter(|(_, x)| !x.is_null()).map(|(k, x)| (k.clone(), strip_nulls(x))).collect()),
        Value::Array(a) => Value::Array(a.iter().map(strip_nulls).collect()),
        x => x.clone(),
    }
}

/// The bot's API handle (`bot.api`). Cheap to clone.
#[derive(Clone)]
pub struct Api {
    token: Arc<String>,
}
impl Api {
    pub fn new(token: &str) -> Api {
        Api { token: Arc::new(token.to_string()) }
    }
    /// `https://api.telegram.org/file/bot<token>/<path>`
    pub fn file_url(&self, file_path: &str) -> String {
        format!("https://api.telegram.org/file/bot{}/{}", self.token, file_path)
    }

    /// One HTTP round trip: Telegram's JSON answer (`{ ok, result | error_code, description, parameters }`).
    async fn raw(&self, method: &str, payload: &Value, files: &[(String, InputFile)]) -> TgResult<Value> {
        let url = format!("https://api.telegram.org/bot{}/{}", self.token, method);
        // A long poll holds the request open for its `timeout`; 20 s past that, the connection is dead, so ask again
        // rather than wait out grammY's 500 s (the HTTP client no longer probes idle sockets every 15 s to notice).
        let limit = match payload.get("timeout").and_then(Value::as_u64) {
            Some(t) if method == "getUpdates" => StdDuration::from_secs(t + 20),
            _ => TIMEOUT,
        };
        let req = crate::base::http::client().post(&url).timeout(limit);
        let req = if files.is_empty() {
            req.header("content-type", "application/json").body(strip_nulls(payload).to_string())
        } else {
            let mut form = reqwest::multipart::Form::new();
            if let Value::Object(m) = payload {
                for (k, v) in m {
                    let text = match v {
                        Value::Null => continue,
                        Value::String(s) => s.clone(),
                        Value::Object(_) | Value::Array(_) => strip_nulls(v).to_string(),
                        x => x.to_string(),
                    };
                    form = form.text(k.clone(), text);
                }
            }
            for (id, f) in files {
                let part = reqwest::multipart::Part::stream_with_length(reqwest::Body::from(f.data.clone()), f.data.len() as u64)
                    .file_name(f.filename.clone())
                    .mime_str("application/octet-stream")
                    .map_err(|e| TgError::Http { method: method.into(), message: format!("Network request for '{method}' failed! {e}") })?;
                form = form.part(id.clone(), part);
            }
            req.multipart(form)
        };
        let http = |_| TgError::Http { method: method.to_string(), message: format!("Network request for '{method}' failed!") };
        let res = req.send().await.map_err(http)?;
        res.json::<Value>().await.map_err(http)
    }

    /// `autoRetry`: a network failure waits and tries again (3 s, doubling, at most an hour) for as long as it takes;
    /// a 429 with `retry_after` ≤ 30 s waits that long, a 5xx backs off; those two at most three more times.
    async fn transformed(&self, method: &str, payload: &Value, files: &[(String, InputFile)]) -> TgResult<Value> {
        let mut remaining = MAX_RETRY_ATTEMPTS;
        let mut next_delay = INITIAL_LAST_DELAY;
        loop {
            let result = loop {
                match self.raw(method, payload, files).await {
                    Ok(v) => break v,
                    Err(e) => {
                        debug!(method, err = %e, delay = next_delay, "telegram: HttpError, will retry");
                        tokio::time::sleep(StdDuration::from_secs(next_delay)).await;
                        next_delay = (next_delay * 2).min(ONE_HOUR);
                    }
                }
            };
            let mut retry = false;
            let retry_after = result.get("parameters").and_then(|p| p.get("retry_after")).and_then(Value::as_f64);
            let code = result.get("error_code").and_then(Value::as_f64).unwrap_or(f64::NAN);
            if let Some(ra) = retry_after.filter(|ra| *ra <= MAX_DELAY_SECONDS) {
                debug!(method, retry_after = ra, "telegram: rate limited, will retry");
                tokio::time::sleep(StdDuration::from_secs_f64(ra.max(0.0))).await;
                next_delay = INITIAL_LAST_DELAY;
                retry = true;
            } else if code >= 500.0 {
                debug!(method, delay = next_delay, "telegram: server error, will retry");
                tokio::time::sleep(StdDuration::from_secs(next_delay)).await;
                next_delay = (next_delay * 2).min(ONE_HOUR);
                retry = true;
            }
            let ok = result.get("ok").and_then(Value::as_bool).unwrap_or(false);
            if !retry || ok || remaining <= 0 {
                return Ok(result);
            }
            remaining -= 1;
        }
    }

    /// `api.callApi(method, payload)`: the result, or a [`TgError`].
    pub async fn call(&self, method: &str, payload: Value) -> TgResult<Value> {
        self.call_files(method, payload, Vec::new()).await
    }
    /// The same with files: each is referred to in `payload` as `attach://<id>` (or sits at its own field name).
    pub async fn call_files(&self, method: &str, payload: Value, files: Vec<(String, InputFile)>) -> TgResult<Value> {
        let data = self.transformed(method, &payload, &files).await?;
        if data.get("ok").and_then(Value::as_bool) == Some(true) {
            return Ok(data.get("result").cloned().unwrap_or(Value::Null));
        }
        Err(TgError::Api {
            method: method.to_string(),
            code: data.get("error_code").and_then(Value::as_i64).unwrap_or(0),
            description: data.get("description").and_then(Value::as_str).unwrap_or("").to_string(),
            retry_after: data.get("parameters").and_then(|p| p.get("retry_after")).and_then(Value::as_f64),
        })
    }
    /// A method whose one file goes in `field` (`sendPhoto` photo, `sendDocument` document, ...).
    pub async fn send_file(&self, method: &str, mut payload: Map<String, Value>, field: &str, file: InputFile) -> TgResult<Value> {
        payload.insert(field.to_string(), Value::String(format!("attach://{field}")));
        self.call_files(method, Value::Object(payload), vec![(field.to_string(), file)]).await
    }
    /// `getUpdates`. Like every call it goes through autoRetry (grammY installed it on `bot.api`), so a refusal
    /// that autoRetry doesn't retry (401, 409) comes back here for the poller to decide.
    pub async fn get_updates(&self, payload: Value) -> TgResult<Value> {
        self.call("getUpdates", payload).await
    }
}

/// grammY's `InlineKeyboard`: starts with one empty row; `row()` opens another (even at the end).
#[derive(Debug, Clone)]
pub struct Keyboard {
    rows: Vec<Vec<Value>>,
}
impl Default for Keyboard {
    fn default() -> Self {
        Keyboard { rows: vec![Vec::new()] }
    }
}
impl Keyboard {
    pub fn new() -> Keyboard {
        Keyboard::default()
    }
    fn add(&mut self, b: Value) -> &mut Self {
        if let Some(r) = self.rows.last_mut() {
            r.push(b);
        }
        self
    }
    pub fn text(&mut self, label: &str, data: &str) -> &mut Self {
        self.add(json!({ "text": label, "callback_data": data }))
    }
    pub fn url(&mut self, label: &str, url: &str) -> &mut Self {
        self.add(json!({ "text": label, "url": url }))
    }
    pub fn web_app(&mut self, label: &str, url: &str) -> &mut Self {
        self.add(json!({ "text": label, "web_app": { "url": url } }))
    }
    pub fn copy_text(&mut self, label: &str, text: &str) -> &mut Self {
        self.add(json!({ "text": label, "copy_text": { "text": text } }))
    }
    /// Colour the last button (Bot API button styles).
    pub fn style(&mut self, s: &str) -> &mut Self {
        if let Some(b) = self.rows.last_mut().and_then(|r| r.last_mut()).and_then(Value::as_object_mut) {
            b.insert("style".into(), Value::String(s.to_string()));
        }
        self
    }
    pub fn primary(&mut self) -> &mut Self {
        self.style("primary")
    }
    pub fn row(&mut self) -> &mut Self {
        self.rows.push(Vec::new());
        self
    }
    pub fn to_value(&self) -> Value {
        json!({ "inline_keyboard": self.rows })
    }
}
