//! Hono's response helpers and request bits, so every route answers with the same bytes and headers:
//! `c.json` (application/json, JSON.stringify), `c.text` (text/plain; charset=UTF-8), `c.html`
//! (text/html; charset=UTF-8), `c.body(null)` (no content type), `c.req.query`, `c.req.json()` and the error
//! answer `app.onError` gives.

use super::jsv::js_stringify;
use axum::body::Body;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};

fn status_of(status: u16) -> StatusCode {
    StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
}

fn with_type(status: u16, body: impl Into<Body>, content_type: Option<&'static str>) -> Response {
    let mut r = Response::new(body.into());
    *r.status_mut() = status_of(status);
    if let Some(t) = content_type {
        r.headers_mut().insert(axum::http::header::CONTENT_TYPE, HeaderValue::from_static(t));
    }
    r
}

/// `c.json(v, status)`
pub fn json_at(status: u16, v: &Value) -> Response {
    with_type(status, js_stringify(v), Some("application/json"))
}

/// `c.json(v)`
pub fn json_ok(v: &Value) -> Response {
    json_at(200, v)
}

/// `c.json({ error, text }, status)`: the usual refusal shape.
pub fn refuse(status: u16, error: &str, text: &str) -> Response {
    json_at(status, &json!({ "error": error, "text": text }))
}

/// `c.text(s, status)`
pub fn text_at(status: u16, s: impl Into<String>) -> Response {
    with_type(status, s.into(), Some("text/plain; charset=UTF-8"))
}

/// `c.html(s, status)`
pub fn html_at(status: u16, s: impl Into<String>) -> Response {
    with_type(status, s.into(), Some("text/html; charset=UTF-8"))
}

/// `c.body(null, status)`
pub fn empty(status: u16) -> Response {
    with_type(status, Body::empty(), None)
}

/// `c.body(bytes, status, { "content-type": ... })`
pub fn bytes_at(status: u16, bytes: Vec<u8>, content_type: &str) -> Response {
    let mut r = with_type(status, bytes, None);
    if let Ok(v) = HeaderValue::from_str(content_type) {
        r.headers_mut().insert(axum::http::header::CONTENT_TYPE, v);
    }
    r
}

/// Set (replace) a header on a response.
pub fn header(mut r: Response, name: &'static str, value: &str) -> Response {
    if let Ok(v) = HeaderValue::from_str(value) {
        r.headers_mut().insert(HeaderName::from_static(name), v);
    }
    r
}

/// The 404 Hono gives when nothing matched (and for a known path with another method).
pub fn not_found() -> Response {
    text_at(404, "404 Not Found")
}

/// `c.req.header(name)`
pub fn req_header(h: &HeaderMap, name: &str) -> Option<String> {
    h.get(name).map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
}

/// `c.req.query(key)`: the first value, `+` read as a space and percent-escapes decoded.
pub fn query(raw: Option<&str>, key: &str) -> Option<String> {
    url::form_urlencoded::parse(raw.unwrap_or("").as_bytes()).find(|(k, _)| k == key).map(|(_, v)| v.into_owned())
}

/// What a route that broke (or a request body that wasn't JSON, like `await c.req.json()` throwing) answers.
/// The message rides along in the response so the outer layer can log it with the path, as `app.onError` did.
#[derive(Debug)]
pub struct WebError(pub anyhow::Error);

impl<E: Into<anyhow::Error>> From<E> for WebError {
    fn from(e: E) -> Self {
        WebError(e.into())
    }
}

/// The error message, for the "web error" log line.
#[derive(Debug, Clone)]
pub struct Broke(pub String);

/// `app.onError`'s answer.
pub fn server_error(msg: String) -> Response {
    let mut r = json_at(500, &json!({ "error": "server", "text": "Something broke on my side while doing that, so it may not have gone through. Try once more in a moment." }));
    r.extensions_mut().insert(Broke(msg));
    r
}

impl IntoResponse for WebError {
    fn into_response(self) -> Response {
        server_error(self.0.to_string())
    }
}

pub type Res = Result<Response, WebError>;

/// `await c.req.json()`: throws (a 500) when the body isn't JSON.
pub fn body_json(body: &[u8]) -> Result<Value, WebError> {
    serde_json::from_slice(body).map_err(|e| WebError(anyhow::anyhow!("{e}")))
}

/// `bodyOf(c)`: the JSON body when it's an object, otherwise `{}`.
pub fn body_of(body: &[u8]) -> serde_json::Map<String, Value> {
    match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(m)) => m,
        _ => serde_json::Map::new(),
    }
}
