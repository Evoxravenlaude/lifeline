//! Port of `lifeline-ts/src/web/server.ts` (652 lines of TypeScript).
//!
//! Web channel + webhooks. axum on tokio (the TS ran Hono on node:http), static files from web/ at the repo root.
//!  auth:    POST /auth/telegram  POST /auth/webapp (Mini App)  POST /auth/link  POST /auth/logout
//!           POST /auth/google  POST /auth/apple/start  POST /auth/apple  POST /auth/code/start  POST /auth/code/verify
//!           POST /auth/telegram/link  POST /auth/ways/remove   (every POST under /auth: JSON only, Origin checked)
//!  app:     GET /api/ways  POST /api/welcome  POST /api/push/subscribe /api/push/unsubscribe /api/push/test
//!  app:     GET /api/me /api/public /api/messages /api/state /api/digest /api/hackathons /api/scout /api/money /api/trips /api/settings /api/quip
//!           GET /api/day /api/cycle /api/emergency   (read-only views, src/web/views.rs)
//!           POST /api/chat /api/button /api/scout   PATCH /api/settings
//!  hooks:   POST /webhooks/twilio  POST /webhooks/imessage   GET /health
//!
//! Hono's behaviour is kept by hand where axum differs: one middleware runs the TS middleware in its order (body
//! size, CORS, the /auth and /api origin checks, the session), unknown paths and methods get Hono's plain
//! "404 Not Found", and anything that breaks answers in a sentence with a 500, logged as "web error".
#![allow(unused_imports)]

use crate::base::auth::{
    adopt_telegram, allow_token_try, check_code, issue_apple_nonce, issue_nonce, link_try_allowed, link_try_failed, remove_way, say_result, sign_in_methods, sign_in_or_link, start_code, take_nonce,
    verify_apple, verify_google, way_name, ways_of, WayIn, WayResult,
};
use crate::base::budget::spent_today;
use crate::base::circle::{admit, full_message, is_owner, Admission};
use crate::base::dispatch::register_sender;
use crate::base::geo::find_city;
use crate::base::handler::{ensure_user, get_user_by_id, handle_callback, handle_message, handle_photo, identities_of, redeem_link_code, EnsureOpts, MsgOpts};
use crate::base::media::{allow, media_abilities, speak, transcribe, wants_voice, SpeakOpts};
use crate::base::pip::{pip_bio, pip_line};
use crate::base::spoken::spoken_version;
use crate::base::time::{in_quiet_hours, local_day};
use crate::base::voice::{persona_of, polish, VoiceOpts};
use crate::base::webapp::verify_init_data;
use crate::base::weblogin::{poll_web_login, start_web_login, Poll};
use crate::base::webpush::{clean_subscription, devices_of, push_on, push_public, record_push_problem, register_app, send_to_app, subscribe, unsubscribe};
use crate::base::ways::email_in_on;
use crate::channels::email::handle_inbound_email;
use crate::channels::imessage::{parse_inbound, send_imessage};
use crate::channels::sms::{handle_gateway_webhook, handle_text_channel, verify_twilio};
use crate::intent::capabilities::{all_capabilities, help_groups};
use crate::intent::model::draft_reply;
use crate::intent::persona::personas;
use crate::intent::providers::provider_name;
use crate::modules::cycle::{cycle_picture, cycle_prefs, cycle_rows};
use crate::modules::digest::build_digest;
use crate::modules::hackathons::ranked_for_user;
use crate::modules::scout::scout;
use crate::policy::engine::{propose, Decision};
use crate::prelude::*;
use crate::web::replies::page_reply;
use crate::web::views::lux;
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path, RawQuery, Request, State};
use axum::http::{header as H, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use axum::routing::{any, get, patch, post};
use axum::{Extension, Router};
use futures::FutureExt;
use http::{body_json, body_of, bytes_at, empty, html_at, json_at, json_ok, not_found, refuse, req_header, server_error, text_at, Broke, Res, WebError};
use jsv::{b64url, js_string, js_string_or_empty, js_stringify, js_to_number, random_bytes, truthy_opt};
use std::collections::HashSet;
use std::path::PathBuf;

const SESSION_DAYS: i64 = 30;

/// The web app lives in web/ at the repo root, read from the working directory (the TS resolved the same folder).
fn public_dir() -> PathBuf {
    PathBuf::from("web")
}

/// What every route shares.
#[derive(Clone)]
pub struct AppState {
    pub db: Db,
    pub bot_username: Arc<String>,
}

/* ---------------- request helpers ---------------- */

/// `path === prefix || path.startsWith(prefix + "/")`: what Hono's "/api/*" matches.
fn under(path: &str, prefix: &str) -> bool {
    path == prefix || path.strip_prefix(prefix).is_some_and(|r| r.starts_with('/'))
}

fn bearer(h: &HeaderMap) -> Option<String> {
    let a = req_header(h, "authorization").unwrap_or_default();
    js_re!(r"^Bearer ([0-9a-f]{64})$").exec(&a).map(|m| m.str(1).to_string())
}

/// Hono's `getCookie(c, name)`.
fn get_cookie(h: &HeaderMap, name: &str) -> Option<String> {
    let raw = req_header(h, "cookie")?;
    if !raw.contains(name) {
        return None;
    }
    for pair in js_trim(&raw).split(';') {
        let pair = js_trim(pair);
        let Some(eq) = pair.find('=') else { continue };
        let k = js_trim(&pair[..eq]);
        if k != name || !js_re!(r"^[\w!#$%&'*.^`|~+-]+$").test(k) {
            continue;
        }
        let mut v = js_trim(&pair[eq + 1..]).to_string();
        if v.len() >= 2 && v.starts_with('"') && v.ends_with('"') {
            v = v[1..v.len() - 1].to_string();
        }
        if js_re!(r"^[ !#-:<-\[\]-~]*$").test(&v) {
            if v.contains('%') {
                v = decode_uri_component(&v).unwrap_or(v);
            }
            return Some(v);
        }
    }
    None
}

/// The session token: a Bearer header (tab-only sessions) or the cookie.
fn token_of(h: &HeaderMap) -> Option<String> {
    bearer(h).or_else(|| get_cookie(h, "ll_session")).filter(|t| !t.is_empty())
}

/// JS `decodeURIComponent`, which throws (None here) on a broken escape or bytes that aren't UTF-8.
fn decode_uri_component(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn ip_of(h: &HeaderMap) -> String {
    let fwd = req_header(h, "x-forwarded-for").unwrap_or_default();
    let first = js_trim(fwd.split(',').next().unwrap_or("")).to_string();
    if !first.is_empty() {
        return first;
    }
    req_header(h, "x-real-ip").filter(|s| !s.is_empty()).unwrap_or_else(|| "local".into())
}

/// `new URL(s).host`
fn url_host(s: &str) -> Option<String> {
    let u = url::Url::parse(s).ok()?;
    let host = u.host_str()?;
    if !u.has_host() {
        return None;
    }
    Some(match u.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.to_string(),
    })
}

/// Sign-in routes only take JSON, and only from lifeline's own pages: the Origin must be this server, the
/// site that proxies to it (x-forwarded-host from Vercel), WEB_URL, PUBLIC_URL or WEB_ORIGINS. A form or an
/// image tag on another site can't sign someone in, out, or into someone else's account.
fn origin_ok(h: &HeaderMap) -> bool {
    let Some(origin) = req_header(h, "origin").filter(|o| !o.is_empty()) else {
        return req_header(h, "sec-fetch-site").as_deref() != Some("cross-site");
    };
    let Some(host) = url_host(&origin) else { return false };
    let c = config();
    let mut hosts: HashSet<String> = HashSet::new();
    for o in c.web_origins.iter().chain([&c.web_url, &c.public_url]) {
        if !o.is_empty()
            && let Some(x) = url_host(o)
        {
            hosts.insert(x);
        }
    }
    // node-server builds the request URL from the Host header.
    if let Some(x) = url_host(&format!("http://{}/", req_header(h, "host").unwrap_or_else(|| "localhost".into()))) {
        hosts.insert(x);
    }
    let fwd = req_header(h, "x-forwarded-host").unwrap_or_default();
    let fwd = js_trim(fwd.split(',').next().unwrap_or("")).to_string();
    if !fwd.is_empty() {
        hosts.insert(fwd);
    }
    hosts.contains(&host)
}

async fn session(st: &AppState, h: &HeaderMap) -> Result<Option<User>> {
    let Some(tok) = token_of(h) else { return Ok(None) };
    let row = st.db.one("SELECT user_id FROM sessions WHERE token=$1 AND expires_at > now()", [P::from(tok)]).await?;
    match row {
        Some(r) => get_user_by_id(&st.db, r.int("user_id")).await,
        None => Ok(None),
    }
}

/// Who is adding or removing a way to sign in. Inside Telegram's app the session is tab-only (it came from launch
/// data a link could carry), so changes to sign-in wait for the website in a browser.
enum Linking {
    Nobody,
    Tab,
    Person(Box<User>),
}

async fn for_linking(st: &AppState, h: &HeaderMap) -> Result<Linking> {
    let Some(u) = session(st, h).await? else { return Ok(Linking::Nobody) };
    let tab = match token_of(h) {
        Some(tok) => st.db.one("SELECT tab_only FROM sessions WHERE token=$1", [P::from(tok)]).await?.is_some_and(|r| r.flag("tab_only")),
        None => false,
    };
    Ok(if tab { Linking::Tab } else { Linking::Person(Box::new(u)) })
}

/// In Telegram's app a new way in signs in on its own rather than joining the tab's account.
async fn link_or_null(st: &AppState, h: &HeaderMap) -> Result<Option<User>> {
    Ok(match for_linking(st, h).await? {
        Linking::Person(u) => Some(*u),
        _ => None,
    })
}

fn tab_refusal() -> Response {
    refuse(403, "tab", "Add or remove ways to sign in from the website in your browser, not inside Telegram.")
}

/// A new session. `tab_only`: a token for one tab (the Mini App), no cookie, a day long, so a crafted link can't
/// take over the browser's own sign-in. Returns the token and the Set-Cookie line, if any.
async fn new_session(st: &AppState, user: &User, tab_only: bool) -> Result<(String, Option<String>)> {
    let token = hex::encode(random_bytes(32));
    let days = if tab_only { 1 } else { SESSION_DAYS };
    st.db
        .query(
            "INSERT INTO sessions (token, user_id, expires_at, tab_only) VALUES ($1,$2,$3,$4)",
            [P::from(&token), P::from(user.id), P::from(from_ms(now_ms() + days * 86_400_000)), P::from(tab_only)],
        )
        .await?;
    let c = config();
    let cross = !c.web_origins.is_empty();
    let cookie = (!tab_only).then(|| {
        let secure = cross || c.public_url.starts_with("https");
        format!(
            "ll_session={token}; Max-Age={}; Path=/; HttpOnly{}; SameSite={}",
            SESSION_DAYS * 86_400,
            if secure { "; Secure" } else { "" },
            if cross { "None" } else { "Lax" }
        )
    });
    st.db
        .query("INSERT INTO identities (user_id, channel, external_id) VALUES ($1,'web',$2) ON CONFLICT DO NOTHING", [P::from(user.id), P::from(format!("web:{}", user.id))])
        .await?;
    Ok((token, cookie))
}

fn with_cookie(mut r: Response, cookie: Option<String>) -> Response {
    if let Some(c) = cookie.and_then(|c| HeaderValue::from_str(&c).ok()) {
        r.headers_mut().append(H::SET_COOKIE, c);
    }
    r
}

fn ctx_of(st: &AppState, u: &User, src: &str) -> Ctx {
    Ctx::new(st.db.clone(), u.clone(), Utc::now()).with_source(format!("[web] {src}"))
}

/// Stop notifications on one device. No device left: reminders go back to Telegram, or the web inbox for someone without it.
async fn drop_device(st: &AppState, u: &User, endpoint: &str) -> Result<i64> {
    if !endpoint.is_empty() {
        unsubscribe(&st.db, u.id, endpoint).await?;
    }
    let left = devices_of(&st.db, u.id).await?;
    if left == 0 {
        let tg = st.db.one("SELECT 1 FROM identities WHERE user_id=$1 AND channel='telegram'", [P::from(u.id)]).await?;
        st.db
            .query(
                "UPDATE users SET preferred_channel = CASE WHEN preferred_channel='app' THEN $2 ELSE preferred_channel END, prefs = prefs || '{\"alsoApp\":false}'::jsonb WHERE id=$1",
                [P::from(u.id), P::from(if tg.is_some() { "telegram" } else { "web" })],
            )
            .await?;
    }
    Ok(left)
}

/// One answer shape for every way in: a session when someone signs in, nothing new when a way is linked.
async fn answer_way(st: &AppState, r: &WayResult, what: &str) -> Res {
    let said = say_result(r, what);
    let mut cookie = None;
    if let WayResult::SignedIn { user, .. } = r {
        cookie = new_session(st, user, false).await?.1;
    }
    let mut m = obj! { "ok" => said.ok, "text" => said.text.as_str() };
    if let Some(e) = &said.error {
        m.insert("error".into(), Value::String(e.clone()));
    }
    match r {
        WayResult::SignedIn { user, created } => {
            m.insert("created".into(), Value::Bool(*created));
            m.insert("firstRun".into(), Value::Bool(user.prefs.get("firstRun") == Some(&Value::Bool(true))));
        }
        _ => {
            m.insert("linked".into(), Value::Bool(matches!(r, WayResult::Linked { .. } | WayResult::Already { .. })));
        }
    }
    Ok(with_cookie(json_at(said.status, &Value::Object(m)), cookie))
}

/// Where reminders go: Telegram, the installed app, or both.
fn reach_of(u: &User) -> Value {
    let pc = u.preferred_channel.as_deref();
    if pc == Some("app") {
        json!("app")
    } else if u.prefs.get("alsoApp") == Some(&Value::Bool(true)) {
        json!("both")
    } else if pc.unwrap_or("telegram") == "telegram" {
        json!("telegram")
    } else {
        Value::Null
    }
}

fn reply_value(r: &Reply) -> Value {
    serde_json::to_value(r).unwrap_or_else(|_| json!({ "text": r.text }))
}

/// Add a spoken version of the reply when the action asks for it or the person's setting says so.
async fn with_voice(u: &User, r: Reply, spoken: bool) -> Value {
    let mut v = reply_value(&r);
    if !wants_voice(&u.prefs, &r, spoken) || !media_abilities().speak || !allow("speak", u.id) {
        return v;
    }
    let words = match &r.att.speak {
        Some(Speak::Text(s)) => s.clone(),
        _ => spoken_version(&r.text, r.att.buttons.as_deref().unwrap_or(&[]), None).await,
    };
    let voice = u.prefs.get("ttsVoice").and_then(Value::as_str).map(str::to_string);
    let sp = speak(&words, SpeakOpts { voice, persona: persona_of(&u.prefs), ogg: false }).await;
    if let (Some(sp), Value::Object(m)) = (sp, &mut v) {
        use base64::Engine;
        m.insert("audio".into(), Value::String(base64::engine::general_purpose::STANDARD.encode(&sp.wav)));
    }
    v
}

fn persona_label(u: &User) -> Value {
    if truthy_opt(u.prefs.get("personaCustom")) {
        json!("custom")
    } else {
        u.prefs.get("persona").filter(|p| !p.is_null()).cloned().unwrap_or_else(|| json!("plain"))
    }
}

/// `x ?? null`
fn or_null(v: Option<&Value>) -> Value {
    v.filter(|x| !x.is_null()).cloned().unwrap_or(Value::Null)
}

fn rows_json(rows: &[Row]) -> Value {
    Value::Array(rows.iter().map(Row::to_json).collect())
}

fn under_prefs_obj(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Object(m)) => !m.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        _ => false,
    }
}

/* ---------------- the Hono middleware, in order ---------------- */

const TOO_BIG: (&str, &str) = ("too big", "That's bigger than I can take. Something smaller?");

/// Everything Hono did around the routes, in the order the TS registered it.
async fn pipeline(State(st): State<AppState>, req: Request, next: Next) -> Response {
    let path = req.uri().path().to_string();
    let method = req.method().clone();
    // Size limits before any body is read: recordings and photos may be big, nothing else should be.
    let mut req = req;
    if method != Method::GET && method != Method::HEAD {
        let max: usize = if path == "/api/voice" || path == "/api/photo" { 20 * 1024 * 1024 } else { 1024 * 1024 };
        let h = req.headers();
        let te = h.contains_key(H::TRANSFER_ENCODING);
        if let (Some(cl), false) = (h.get(H::CONTENT_LENGTH), te) {
            let n = parse_int(&String::from_utf8_lossy(cl.as_bytes()));
            if n > max as f64 {
                return refuse(413, TOO_BIG.0, TOO_BIG.1);
            }
        } else {
            let (parts, body) = req.into_parts();
            match axum::body::to_bytes(body, max).await {
                Ok(b) => req = Request::from_parts(parts, Body::from(b)),
                Err(_) => return refuse(413, TOO_BIG.0, TOO_BIG.1),
            }
        }
    }

    // A web front on another origin (the Vercel domain) talks to this brain with cookies.
    let c = config();
    let cors = !c.web_origins.is_empty() && (under(&path, "/api") || under(&path, "/auth"));
    let mut cors_headers: Vec<(&'static str, String)> = Vec::new();
    if cors {
        let origin = req_header(req.headers(), "origin").unwrap_or_default();
        if c.web_origins.contains(&origin) {
            cors_headers.push(("access-control-allow-origin", origin));
        }
        cors_headers.push(("access-control-allow-credentials", "true".into()));
        if method == Method::OPTIONS {
            let mut r = empty(204);
            for (k, v) in &cors_headers {
                set_header(&mut r, k, v);
            }
            append_header(&mut r, "vary", "Origin");
            set_header(&mut r, "access-control-allow-methods", "GET,HEAD,PUT,POST,DELETE,PATCH,QUERY");
            let asked = req_header(req.headers(), "access-control-request-headers").unwrap_or_default();
            if !asked.is_empty() {
                let list = asked.split(',').map(js_trim).collect::<Vec<_>>().join(",");
                if !list.is_empty() {
                    set_header(&mut r, "access-control-allow-headers", &list);
                    append_header(&mut r, "vary", "Access-Control-Request-Headers");
                }
            }
            return r;
        }
    }

    let res = guarded(&st, req, next, &path, &method).await;
    let mut res = match res {
        Ok(r) => r,
        Err(e) => server_error(e.to_string()),
    };
    if let Some(Broke(msg)) = res.extensions().get::<Broke>().cloned() {
        error!(err = %msg, path = %path, "web error");
    }
    if path == "/sw.js" {
        set_header(&mut res, "cache-control", "no-cache");
        set_header(&mut res, "service-worker-allowed", "/");
    }
    if cors {
        for (k, v) in &cors_headers {
            set_header(&mut res, k, v);
        }
        append_header(&mut res, "vary", "Origin");
    }
    res
}

fn set_header(r: &mut Response, k: &'static str, v: &str) {
    if let Ok(v) = HeaderValue::from_str(v) {
        r.headers_mut().insert(k, v);
    }
}
fn append_header(r: &mut Response, k: &'static str, v: &str) {
    if let Ok(v) = HeaderValue::from_str(v) {
        r.headers_mut().append(k, v);
    }
}

/// The /auth guard, the /api origin check and the session, then the route. A panic in a route answers like a throw.
async fn guarded(st: &AppState, mut req: Request, next: Next, path: &str, method: &Method) -> Result<Response> {
    let h = req.headers();
    if under(path, "/auth") && method == Method::POST {
        // JSON, or nothing at all (sign out, start a bot sign-in). Forms and plain text from another site never get in.
        let not_json = match req_header(h, "content-type").filter(|t| !t.is_empty()) {
            Some(t) => !js_re!(r"^application\/json\b", "i").test(&t),
            None => js_number(&req_header(h, "content-length").unwrap_or_default()) > 0.0 || h.get(H::TRANSFER_ENCODING).is_some_and(|v| !v.is_empty()),
        };
        if not_json {
            return Ok(refuse(415, "json only", "That sign-in didn't come from lifeline's page. Open the page and try again."));
        }
        if !origin_ok(h) {
            return Ok(refuse(403, "origin", "That came from another site, so I didn't act on it. Open lifeline's own page and try again."));
        }
    }
    /* Everything that changes something under /api (a message, a button, a yes, settings) must come from lifeline's own
    pages too. With WEB_ORIGINS set the session cookie is SameSite=None, so without this a form on any site could post
    "yes" to /api/chat in the signed-in person's name. Reads stay open to the page as before. */
    if under(path, "/api") && [Method::POST, Method::PUT, Method::PATCH, Method::DELETE].contains(method) && !origin_ok(h) {
        return Ok(refuse(403, "origin", "That came from another site, so I didn't act on it."));
    }
    if under(path, "/api") && path != "/api/public" && path != "/api/capabilities" {
        let Some(u) = session(st, h).await? else {
            return Ok(refuse(401, "unauthenticated", "You're signed out on this device. Sign in again to carry on."));
        };
        req.extensions_mut().insert(u);
    }
    match std::panic::AssertUnwindSafe(next.run(req)).catch_unwind().await {
        Ok(r) => Ok(r),
        Err(p) => {
            let msg = p.downcast_ref::<String>().cloned().or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_else(|| "panic".into());
            Ok(server_error(msg))
        }
    }
}

/* ---------------- static files (@hono/node-server's serveStatic) ---------------- */

fn mime_of(path: &str) -> &'static str {
    let ext = js_re!(r"\.([a-zA-Z0-9]+?)$").exec(path).map(|m| m.str(1).to_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "html" | "htm" => "text/html; charset=utf-8",
        "svg" => "image/svg+xml; charset=utf-8",
        "webmanifest" => "application/manifest+json",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "json" | "map" => "application/json",
        "txt" => "text/plain; charset=utf-8",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "xml" => "application/xml; charset=utf-8",
        "pdf" => "application/pdf",
        "wasm" => "application/wasm",
        "avif" => "image/avif",
        "mp3" => "audio/mpeg",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "csv" => "text/csv; charset=utf-8",
        "ics" => "text/calendar; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// serveStatic for one file on disk. None: not there, so the request falls through to the 404.
async fn serve_file(path: PathBuf, method: &Method, headers: &HeaderMap) -> Option<Response> {
    if method != Method::GET && method != Method::HEAD {
        return None;
    }
    let mut path = path;
    let mut meta = tokio::fs::metadata(&path).await.ok();
    if meta.as_ref().is_some_and(|m| m.is_dir()) {
        path = path.join("index.html");
        meta = tokio::fs::metadata(&path).await.ok();
    }
    let meta = meta?;
    let size = meta.len();
    let mime = mime_of(&path.to_string_lossy());
    let modified = meta.modified().ok().map(|t| DateTime::<Utc>::from(t).format("%a, %d %b %Y %H:%M:%S GMT").to_string());
    let base = |status: u16, body: Body| {
        let mut r = Response::new(body);
        *r.status_mut() = StatusCode::from_u16(status).unwrap_or(StatusCode::OK);
        set_header(&mut r, "content-type", mime);
        if let Some(m) = &modified {
            set_header(&mut r, "last-modified", m);
        }
        r
    };
    let range = req_header(headers, "range").unwrap_or_default();
    if method == Method::HEAD {
        let mut r = base(200, Body::empty());
        set_header(&mut r, "content-length", &size.to_string());
        return Some(r);
    }
    let data = tokio::fs::read(&path).await.ok()?;
    if range.is_empty() {
        let mut r = base(200, Body::from(data));
        set_header(&mut r, "content-length", &size.to_string());
        return Some(r);
    }
    // Byte ranges, as the node-server parses them.
    let spec = js_re!(r"^(?:bytes=)?(?!-$)(\d*)-(\d*)$").exec(&range).map(|m| (m.str(1).to_string(), m.str(2).to_string()));
    let size_f = size as f64;
    let resolved: Option<(u64, u64)> = (|| {
        if size == 0 {
            return None;
        }
        let (start, end) = spec.clone().unwrap_or(("0".into(), String::new()));
        if start.is_empty() {
            let len = js_number(&end);
            if len == 0.0 {
                return None;
            }
            return Some(((size_f - len).max(0.0) as u64, size - 1));
        }
        let s = js_number(&start);
        let e = if end.is_empty() { size_f - 1.0 } else { js_number(&end).min(size_f - 1.0) };
        if s >= size_f || s > e {
            return None;
        }
        Some((s as u64, e as u64))
    })();
    let mut r = match resolved {
        None => {
            let mut r = base(416, Body::empty());
            set_header(&mut r, "content-range", &format!("bytes */{size}"));
            r
        }
        Some((s, e)) => {
            let chunk = data[s as usize..=(e as usize).min(data.len().saturating_sub(1))].to_vec();
            let mut r = base(206, Body::from(chunk));
            set_header(&mut r, "content-length", &(e - s + 1).to_string());
            set_header(&mut r, "content-range", &format!("bytes {s}-{e}/{size}"));
            r
        }
    };
    set_header(&mut r, "accept-ranges", "bytes");
    Some(r)
}

/// A fixed file: `serveStatic({ root, path: f })`.
fn static_file(f: &'static str) -> axum::routing::MethodRouter<AppState> {
    any(move |req: Request| async move { serve_file(public_dir().join(f), req.method(), req.headers()).await.unwrap_or_else(not_found) })
}

/// /fonts/*: `serveStatic({ root })`, the request path checked for escapes first.
async fn fonts(req: Request) -> Response {
    let raw = req.uri().path();
    let decoded = percent_decode_keep_25(raw);
    if decoded.contains('%') || js_re!(r"(?:^|[\/\\])\.{1,2}(?:$|[\/\\])|[\/\\]{2,}|\\").test(&decoded) {
        return not_found();
    }
    serve_file(public_dir().join(decoded.trim_start_matches('/')), req.method(), req.headers()).await.unwrap_or_else(not_found)
}

/// Hono's path: percent-escapes decoded, except `%25`, which stays.
fn percent_decode_keep_25(p: &str) -> String {
    let marked = p.replace("%25", "%2525");
    let mut out = Vec::new();
    let b = marked.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(x) = u8::from_str_radix(&marked[i + 1..i + 3], 16)
        {
            out.push(x);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| p.to_string())
}

/* ---------------- routes ---------------- */

async fn health() -> Response {
    json_ok(&json!({ "ok": true }))
}

async fn api_public(State(st): State<AppState>) -> Res {
    let n = st.db.one("SELECT count(*)::text AS n FROM users", []).await?;
    let taken = n.map(|r| js_number(&r.string("n"))).unwrap_or(0.0);
    Ok(json_ok(&Value::Object(obj! {
        "botUsername" => st.bot_username.as_str(),
        "places" => json!({ "taken": num(taken), "max": config().max_users }),
        "signin" => sign_in_methods(&st.bot_username).await,
        "push" => push_public(),
    })))
}

/// The catalogue is public: the landing page shows everything before anyone signs in.
async fn api_capabilities() -> Res {
    Ok(json_ok(&json!({ "capabilities": all_capabilities(), "groups": help_groups(), "pip": pip_bio() })))
}

/* ---- auth ---- */

async fn auth_telegram(State(st): State<AppState>, h: HeaderMap, body: Bytes) -> Res {
    // Without a bot token the expected hash is computable by anyone: refuse rather than accept it.
    let token = &config().telegram_token;
    if token.is_empty() {
        return Ok(refuse(503, "off", "Telegram sign-in isn't set up on this server."));
    }
    let data = body_json(&body)?;
    if data.is_null() {
        return Err(WebError(anyhow!("Cannot destructure 'data' as it is null.")));
    }
    let mut rest: Vec<(String, Value)> = match &data {
        Value::Object(m) => m.iter().filter(|(k, _)| k.as_str() != "hash").map(|(k, v)| (k.clone(), v.clone())).collect(),
        _ => vec![],
    };
    let hash = data.get("hash").filter(|v| !v.is_null()).map(js_string).unwrap_or_default();
    rest.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
    let check = rest.iter().map(|(k, v)| format!("{k}={}", js_string(v))).collect::<Vec<_>>().join("\n");
    use hmac::{Hmac, Mac};
    use sha2::Digest;
    let key = sha2::Sha256::digest(token.as_bytes());
    let mut m = <Hmac<sha2::Sha256> as Mac>::new_from_slice(&key).expect("hmac key");
    m.update(check.as_bytes());
    let expected = m.finalize().into_bytes().to_vec();
    let given = if js_re!(r"^[0-9a-f]{64}$", "i").test(&hash) { hex::decode(&hash).unwrap_or_default() } else { vec![] };
    let field = |k: &str| rest.iter().find(|(x, _)| x == k).map(|(_, v)| v.clone());
    let age = now_ms() as f64 / 1000.0 - js_to_number(field("auth_date").as_ref());
    if given.len() != expected.len() || !jsv::safe_eq_bytes(&given, &expected) || age > 86_400.0 {
        return Ok(refuse(401, "bad signature", "That Telegram sign-in didn't check out, or it's more than a day old. Try signing in again."));
    }
    let id = js_to_number(field("id").as_ref());
    let id_s = js_num_str(id);
    // Already signed in here: this adds Telegram to the account instead of switching to another one.
    match for_linking(&st, &h).await? {
        Linking::Tab => return Ok(tab_refusal()),
        Linking::Person(current) => {
            let r = sign_in_or_link(&st.db, WayIn { channel: Channel::Telegram, external_id: id_s, name: None, email: None, label: None, current: Some(*current) }).await?;
            return answer_way(&st, &r, "that Telegram account").await;
        }
        Linking::Nobody => {}
    }
    if admit(&st.db, id as i64).await? == Admission::Full {
        return Ok(refuse(403, "full", &full_message()));
    }
    let name = [field("first_name"), field("last_name")].into_iter().flatten().filter(truthy).map(|v| js_string(&v)).collect::<Vec<_>>().join(" ");
    let user = ensure_user(&st.db, Channel::Telegram, &id_s, Some(&name), EnsureOpts::default()).await?;
    let (_, cookie) = new_session(&st, &user, false).await?;
    Ok(with_cookie(json_ok(&json!({ "ok": true })), cookie))
}

/* inside Telegram (the Mini App): the page posts the signed initData Telegram gave it */
async fn auth_webapp(State(st): State<AppState>, body: Bytes) -> Res {
    let b = serde_json::from_slice::<Value>(&body).unwrap_or_else(|_| json!({}));
    if b.is_null() {
        return Err(WebError(anyhow!("Cannot destructure property 'initData' of null")));
    }
    let init = js_string_or_empty(b.get("initData"));
    let Some(tg) = verify_init_data(&init, &config().telegram_token, None, None) else {
        return Ok(refuse(401, "bad signature", "Telegram's sign-in didn't check out. Close the app and open it again from the bot."));
    };
    if admit(&st.db, tg.id).await? == Admission::Full {
        return Ok(refuse(403, "full", &full_message()));
    }
    let name = [tg.first_name.clone(), tg.last_name.clone()].into_iter().flatten().filter(truthy).map(|v| js_string(&v)).collect::<Vec<_>>().join(" ");
    let user = ensure_user(&st.db, Channel::Telegram, &tg.id.to_string(), Some(&name), EnsureOpts::default()).await?;
    /* A token for this tab only: inside Telegram's desktop and web apps the page sits in a frame where cookies may not stick,
    and no cookie means a link carrying someone else's launch data can't replace this browser's own sign-in. */
    let (token, _) = new_session(&st, &user, true).await?;
    Ok(json_ok(&json!({ "ok": true, "token": token })))
}

/* sign in through the bot: the page opens t.me/<bot>?start=web_<id> and polls */
async fn auth_telegram_start(State(st): State<AppState>) -> Res {
    let id = start_web_login(None);
    Ok(json_ok(&json!({ "id": id, "url": format!("https://t.me/{}?start=web_{id}", st.bot_username) })))
}

async fn auth_telegram_poll(State(st): State<AppState>, RawQuery(q): RawQuery) -> Res {
    let id = http::query(q.as_deref(), "id").unwrap_or_default();
    let r = poll_web_login(&id, None);
    let Poll::Approved(user_id) = r else { return Ok(json_ok(&json!({ "state": r.state() }))) };
    let Some(user) = get_user_by_id(&st.db, user_id).await? else { return Ok(json_ok(&json!({ "state": "expired" }))) };
    let (_, cookie) = new_session(&st, &user, false).await?;
    Ok(with_cookie(json_ok(&json!({ "state": "approved", "ok": true })), cookie))
}

fn sign_in_first() -> Response {
    refuse(401, "unauthenticated", "Sign in first, then add Telegram from Settings.")
}

/* Adding Telegram from settings, through the bot: same request and poll as signing in, but it joins this account. */
async fn auth_telegram_link_start(State(st): State<AppState>, h: HeaderMap) -> Res {
    let current = match for_linking(&st, &h).await? {
        Linking::Tab => return Ok(tab_refusal()),
        Linking::Nobody => return Ok(sign_in_first()),
        Linking::Person(u) => *u,
    };
    let for_name = current.name.as_deref().filter(|n| !n.is_empty()).map(|n| n.split(' ').next().unwrap_or("").to_string());
    let id = start_web_login(Some((current.id, for_name)));
    Ok(json_ok(&json!({ "id": id, "url": format!("https://t.me/{}?start=link_{id}", st.bot_username) })))
}

async fn auth_telegram_link(State(st): State<AppState>, h: HeaderMap, body: Bytes) -> Res {
    let current = match for_linking(&st, &h).await? {
        Linking::Tab => return Ok(tab_refusal()),
        Linking::Nobody => return Ok(sign_in_first()),
        Linking::Person(u) => *u,
    };
    let b = body_of(&body);
    let r = poll_web_login(&js_string_or_empty(b.get("id")), Some(current.id));
    let Poll::Approved(bot_user) = r else { return Ok(json_ok(&json!({ "state": r.state() }))) };
    let said = say_result(&adopt_telegram(&st.db, &current, bot_user).await?, "that Telegram account");
    Ok(json_at(if said.ok { 200 } else { 409 }, &json!({ "state": if said.ok { "approved" } else { "taken" }, "ok": said.ok, "text": said.text })))
}

/* ---- Google, Apple, and codes by text, iMessage or email (src/base/auth.rs, docs/SIGNIN.md) ---- */

fn too_many_tries() -> Response {
    refuse(429, "limit", "That's a lot of tries from here. Wait a few minutes, then try again.")
}

async fn auth_google(State(st): State<AppState>, h: HeaderMap, body: Bytes) -> Res {
    if config().google_client_id.is_empty() {
        return Ok(refuse(400, "off", "Google sign-in isn't switched on here."));
    }
    if !allow_token_try(&ip_of(&h), None) {
        return Ok(too_many_tries());
    }
    let b = body_of(&body);
    let person = verify_google(&js_string_or_empty(b.get("credential")), None, None).await;
    let Some(person) = person.filter(|p| take_nonce(p.nonce.as_deref(), None)) else {
        return Ok(refuse(401, "bad token", "Google's sign-in didn't check out. Try once more."));
    };
    let current = link_or_null(&st, &h).await?;
    let r = sign_in_or_link(&st.db, WayIn { channel: Channel::Google, external_id: person.sub, name: person.name, email: person.email.clone(), label: person.email, current }).await?;
    answer_way(&st, &r, "that Google account").await
}

async fn auth_google_start(h: HeaderMap) -> Res {
    if config().google_client_id.is_empty() {
        return Ok(refuse(400, "off", "Google sign-in isn't switched on here."));
    }
    if !allow_token_try(&ip_of(&h), None) {
        return Ok(too_many_tries());
    }
    Ok(json_ok(&json!({ "nonce": issue_nonce(None) })))
}

async fn auth_apple_start(h: HeaderMap) -> Res {
    if config().apple_client_id.is_empty() {
        return Ok(refuse(400, "off", "Sign in with Apple isn't switched on here."));
    }
    if !allow_token_try(&ip_of(&h), None) {
        return Ok(too_many_tries());
    }
    Ok(json_ok(&json!({ "nonce": issue_apple_nonce(None), "state": b64url(&random_bytes(12)) })))
}

async fn auth_apple(State(st): State<AppState>, h: HeaderMap, body: Bytes) -> Res {
    if config().apple_client_id.is_empty() {
        return Ok(refuse(400, "off", "Sign in with Apple isn't switched on here."));
    }
    if !allow_token_try(&ip_of(&h), None) {
        return Ok(too_many_tries());
    }
    let b = body_of(&body);
    let person = verify_apple(&js_string_or_empty(b.get("id_token")), &js_string_or_empty(b.get("nonce")), None, None).await;
    let Some(person) = person else {
        return Ok(refuse(401, "bad token", "Apple's sign-in didn't check out, or it took too long. Try once more."));
    };
    // Apple gives the name only the first time someone signs in, and only to the page. Keep it if it came.
    let n = match b.get("name") {
        Some(Value::Object(m)) => [m.get("firstName"), m.get("lastName")].into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join(" "),
        Some(Value::Array(_)) => String::new(),
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    };
    let current = link_or_null(&st, &h).await?;
    let r = sign_in_or_link(
        &st.db,
        WayIn { channel: Channel::Apple, external_id: person.sub, name: (!n.is_empty()).then_some(n), email: person.email.clone(), label: person.email, current },
    )
    .await?;
    answer_way(&st, &r, "that Apple ID").await
}

fn via_of(v: Option<&Value>) -> Option<(&'static str, Channel)> {
    match v.and_then(Value::as_str) {
        Some("sms") => Some(("sms", Channel::Sms)),
        Some("imessage") => Some(("imessage", Channel::Imessage)),
        Some("email") => Some(("email", Channel::Email)),
        _ => None,
    }
}

async fn auth_code_start(State(st): State<AppState>, h: HeaderMap, body: Bytes) -> Res {
    let b = body_of(&body);
    let Some((via, _)) = via_of(b.get("via")) else { return Ok(refuse(400, "method", "I don't know that way in.")) };
    let r = start_code(&st.db, via, b.get("to"), &ip_of(&h), None).await?;
    let mut m = obj! { "ok" => r.ok, "text" => r.text.as_str() };
    if let Some(e) = &r.error {
        m.insert("error".into(), Value::String(e.clone()));
    }
    Ok(json_at(r.status, &Value::Object(m)))
}

async fn auth_code_verify(State(st): State<AppState>, h: HeaderMap, body: Bytes) -> Res {
    let b = body_of(&body);
    let Some((via, channel)) = via_of(b.get("via")) else { return Ok(refuse(400, "method", "I don't know that way in.")) };
    let r = check_code(&st.db, via, b.get("to"), b.get("code"), &ip_of(&h), None).await?;
    let target = r.target.clone().filter(|t| !t.is_empty());
    let Some(target) = target.filter(|_| r.ok) else {
        return Ok(json_at(r.status, &Value::Object(obj! { "ok" => false, "text" => r.text.as_str(), "error" => r.error.clone() })));
    };
    let current = link_or_null(&st, &h).await?;
    let w = sign_in_or_link(&st.db, WayIn { channel, external_id: target, name: None, email: None, label: None, current }).await?;
    answer_way(&st, &w, if via == "email" { "that address" } else { "that number" }).await
}

/* Take a way in off the account. Never the last one. */
async fn auth_ways_remove(State(st): State<AppState>, h: HeaderMap, body: Bytes) -> Res {
    let current = match for_linking(&st, &h).await? {
        Linking::Tab => return Ok(tab_refusal()),
        Linking::Nobody => return Ok(refuse(401, "unauthenticated", "You're signed out on this device. Sign in again to carry on.")),
        Linking::Person(u) => *u,
    };
    let id = js_to_number(body_of(&body).get("id"));
    let ways = ways_of(&st.db, current.id).await?;
    let w = ways.iter().find(|x| x.id as f64 == id).cloned();
    let r = if id.is_finite() && id.fract() == 0.0 { remove_way(&st.db, &current, id as i64).await? } else { "missing" };
    if r == "last" {
        return Ok(refuse(400, "last", "That's your only way in, so it stays. Add another first, then you can take this one off."));
    }
    if r == "missing" {
        return Ok(refuse(404, "missing", "That one isn't on your account any more."));
    }
    let name = way_name(&w.map(|w| w.channel).unwrap_or_default());
    Ok(json_ok(&json!({ "ok": true, "text": format!("{name} is no longer a way into your account."), "ways": ways_of(&st.db, current.id).await? })))
}

async fn auth_link(State(st): State<AppState>, h: HeaderMap, body: Bytes) -> Res {
    let ip = ip_of(&h);
    if !link_try_allowed(&ip, None) {
        return Ok(refuse(429, "limit", "That's a lot of codes that didn't work. Wait a while, then say link to the bot for a fresh one."));
    }
    let code = js_string_or_empty(body_of(&body).get("code"));
    let user = redeem_link_code(&st.db, &code, Channel::Web, &format!("web:{}", hex::encode(random_bytes(8)))).await?;
    let Some(user) = user else {
        link_try_failed(&ip, None);
        return Ok(refuse(401, "invalid or expired code", "That code didn't work. Codes last fifteen minutes; say link to the bot for a fresh one."));
    };
    let (_, cookie) = new_session(&st, &user, false).await?;
    Ok(with_cookie(json_ok(&json!({ "ok": true })), cookie))
}

async fn auth_logout(State(st): State<AppState>, h: HeaderMap, body: Bytes) -> Res {
    // Signing out on a shared device also stops this device's notifications, so the next person never sees them.
    let endpoint = js_string_or_empty(body_of(&body).get("endpoint"));
    let leaving = if endpoint.is_empty() { None } else { session(&st, &h).await? };
    if let Some(u) = leaving {
        drop_device(&st, &u, &endpoint).await?;
    }
    let toks: Vec<String> = [bearer(&h), get_cookie(&h, "ll_session")].into_iter().flatten().filter(|t| !t.is_empty()).collect();
    if !toks.is_empty() {
        st.db.query("DELETE FROM sessions WHERE token = ANY($1::text[])", [P::array(toks)]).await?;
    }
    let mut r = json_ok(&json!({ "ok": true }));
    append_header(&mut r, "set-cookie", "ll_session=; Max-Age=0; Path=/");
    Ok(r)
}

/* ---- ways to sign in, the first-run step, and the installed app ---- */

async fn api_ways(State(st): State<AppState>, Extension(u): Extension<User>) -> Res {
    Ok(json_ok(&json!({ "ways": ways_of(&st.db, u.id).await?, "methods": sign_in_methods(&st.bot_username).await })))
}

/// A person who came in on the web without Telegram: what to call them and where they are. Nothing more.
async fn api_welcome(State(st): State<AppState>, Extension(u): Extension<User>, body: Bytes) -> Res {
    let b = body_of(&body);
    let clean = |s: &str| js_re!(r"[\u0000-\u001f<>]", "g").replace(s, "");
    let name = match b.get("name") {
        Some(Value::String(s)) => {
            let s = js_re!(r"\s+", "g").replace(&clean(s), " ");
            js_slice(js_trim(&s), 0, Some(60))
        }
        _ => String::new(),
    };
    let place = match b.get("place") {
        Some(Value::String(s)) => js_slice(js_trim(&clean(s)), 0, Some(80)),
        _ => String::new(),
    };
    let mut args = Map::new();
    if !name.is_empty() {
        args.insert("name".into(), Value::String(name.clone()));
    }
    if !place.is_empty() {
        if js_re!(r"^[A-Za-z_]+(?:\/[A-Za-z0-9_+-]+)+$|^UTC$").test(&place) && zone_ok(&place) {
            args.insert("tz".into(), Value::String(place.clone()));
        } else {
            let Some(found) = find_city(&place).await else {
                return Ok(refuse(400, "place", "I couldn't find that place. Try the nearest big city, or a time zone like Europe/Lisbon."));
            };
            args.insert("tz".into(), Value::String(found.tz.clone()));
            if let Some(c) = found.country.as_deref().filter(|c| js_re!(r"^[A-Za-z]{2}$").test(c)) {
                args.insert("country".into(), Value::String(c.to_uppercase()));
            }
        }
    }
    if !args.is_empty() {
        let d = propose(&ctx_of(&st, &u, "welcome"), "settings.update", Value::Object(args)).await?;
        let reply = match &d {
            Decision::Ran { .. } => None,
            Decision::Pending { .. } => Some("That didn't save. Try once more?".to_string()),
            Decision::Ask { reply, .. } | Decision::Refused { reply } | Decision::Error { reply } => Some(reply.clone()),
        };
        if let Some(text) = reply {
            return Ok(refuse(400, "settings", &text));
        }
    }
    st.db.query("UPDATE users SET prefs = prefs - 'firstRun' WHERE id=$1", [P::from(u.id)]).await?;
    let who = if name.is_empty() { u.name.clone().unwrap_or_default() } else { name };
    let first = who.split(' ').next().unwrap_or("").to_string();
    let lead = if first.is_empty() { "You're in".to_string() } else { format!("{first}, you're in") };
    Ok(json_ok(&json!({ "ok": true, "text": format!("{lead}. Tell me one thing you'd hate to forget.") })))
}

/// luxon's `IANAZone.isValidZone`: a zone the time zone database knows, in any letter case.
fn zone_ok(name: &str) -> bool {
    let lower = name.to_lowercase();
    chrono_tz::TZ_VARIANTS.iter().any(|z| z.name().to_lowercase() == lower)
}

async fn has_telegram(st: &AppState, user_id: i64) -> Result<bool> {
    Ok(st.db.one("SELECT 1 FROM identities WHERE user_id=$1 AND channel='telegram'", [P::from(user_id)]).await?.is_some())
}

async fn fresh_user(st: &AppState, id: i64) -> Result<User> {
    get_user_by_id(&st.db, id).await?.ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'preferred_channel')"))
}

async fn api_push_subscribe(State(st): State<AppState>, Extension(u): Extension<User>, body: Bytes) -> Res {
    if !push_on() {
        return Ok(refuse(400, "off", "Notifications aren't switched on for this lifeline yet."));
    }
    let b = body_of(&body);
    let Some(sub) = clean_subscription(b.get("subscription").unwrap_or(&Value::Null)) else {
        return Ok(refuse(400, "bad subscription", "Your browser didn't give me a way to reach it. Try turning notifications on again."));
    };
    subscribe(&st.db, u.id, &sub, b.get("device").and_then(Value::as_str)).await?;
    let tg = has_telegram(&st, u.id).await?;
    // Someone without Telegram has nowhere better: the app becomes where reminders go.
    if !tg && u.preferred_channel.as_deref() != Some("app") {
        st.db.query("UPDATE users SET preferred_channel='app', prefs = prefs || '{\"alsoApp\":false}'::jsonb WHERE id=$1", [P::from(u.id)]).await?;
    }
    let fresh = fresh_user(&st, u.id).await?;
    Ok(json_ok(&json!({ "ok": true, "text": "Notifications are on for this device.", "reach": reach_of(&fresh), "devices": devices_of(&st.db, u.id).await?, "telegram": tg })))
}

/// The browser refused to subscribe: what it said, so whoever runs lifeline can see it in /doctor.
async fn api_push_problem(State(st): State<AppState>, Extension(u): Extension<User>, body: Bytes) -> Res {
    record_push_problem(&st.db, u.id, &Value::Object(body_of(&body))).await;
    Ok(json_ok(&json!({ "ok": true })))
}

async fn api_push_unsubscribe(State(st): State<AppState>, Extension(u): Extension<User>, body: Bytes) -> Res {
    let left = drop_device(&st, &u, &js_string_or_empty(body_of(&body).get("endpoint"))).await?;
    let fresh = fresh_user(&st, u.id).await?;
    Ok(json_ok(&json!({ "ok": true, "text": "Notifications are off for this device.", "reach": reach_of(&fresh), "devices": left })))
}

async fn api_push_test(State(st): State<AppState>, Extension(u): Extension<User>) -> Res {
    let ok = send_to_app(&st.db, u.id, &Reply { text: "Notifications work on this device. This is how reminders will look.".into(), ..Default::default() }).await?;
    Ok(if ok {
        json_ok(&json!({ "ok": true, "text": "Sent. It should arrive in a moment." }))
    } else {
        refuse(400, "not sent", "That didn't reach any device. Turn notifications off and on again here, then try once more.")
    })
}

/* ---- app data ---- */

async fn api_me(State(st): State<AppState>, Extension(u): Extension<User>) -> Res {
    let p = &u.prefs;
    Ok(json_ok(&Value::Object(obj! {
        "firstRun" => p.get("firstRun") == Some(&Value::Bool(true)),
        "reach" => reach_of(&u),
        "id" => u.id,
        "name" => u.name.clone().map(Value::String).unwrap_or(Value::Null),
        "tz" => u.tz.as_str(),
        "theme" => or_null(p.get("theme")),
        "persona" => persona_label(&u),
        "spend" => num(spent_today(&st.db, u.id).await?),
        "budget" => num(config().daily_model_budget_usd),
        "web" => !config().gemini_key.is_empty(),
        "pip" => pip_line("return", Some(&u), Utc::now()),
        "quiet_start" => u.quiet_start,
        "quiet_end" => u.quiet_end,
        "palette" => or_null(p.get("palette")),
        "mode" => or_null(p.get("mode")),
        "work" => match p.get("work") { Some(Value::Bool(b)) => Value::Bool(*b), _ => Value::Null },
        "tags" => match p.get("tags") { Some(Value::Array(a)) => Value::Array(a.clone()), _ => json!([]) },
    })))
}

async fn api_messages(State(st): State<AppState>, Extension(u): Extension<User>) -> Res {
    let mut rows = st.db.query("SELECT id, role, content, created_at FROM messages WHERE user_id=$1 ORDER BY id DESC LIMIT 60", [P::from(u.id)]).await?;
    rows.reverse();
    Ok(json_ok(&rows_json(&rows)))
}

/// `const { x } = await c.req.json()`: a 500 when the body isn't JSON or is null.
fn destructure(body: &[u8]) -> Result<Value, WebError> {
    let v = body_json(body)?;
    if v.is_null() {
        return Err(WebError(anyhow!("Cannot destructure property of null")));
    }
    Ok(v)
}

async fn api_chat(State(st): State<AppState>, Extension(u): Extension<User>, body: Bytes) -> Res {
    let b = destructure(&body)?;
    let text = b.get("text");
    let s = text.map(js_string).unwrap_or_default();
    if !truthy_opt(text) || js_trim(&s).is_empty() {
        return Ok(refuse(400, "empty", "There was nothing in that message."));
    }
    if js_len(&s) > 4000 {
        return Ok(refuse(400, "too long", "That's longer than I can take in one message. Try it in two parts."));
    }
    let r = handle_message(&st.db, &u, &s, MsgOpts::new(Channel::Web)).await?;
    Ok(json_ok(&page_reply(with_voice(&u, r, false).await)))
}

/// A recording from the page's mic button: hear it, act on it, and talk back if they like that.
async fn api_voice(State(st): State<AppState>, Extension(u): Extension<User>, h: HeaderMap, body: Bytes) -> Res {
    if !media_abilities().hear {
        return Ok(refuse(400, "no hearing", "I can't listen on this server yet. Type it for now."));
    }
    if body.len() < 500 {
        return Ok(refuse(400, "empty", "That recording was empty. Hold the mic a moment longer?"));
    }
    if body.len() > 20_000_000 {
        return Ok(refuse(400, "too long", "That recording's too long for me. Keep it under a few minutes?"));
    }
    if !allow("hear", u.id) {
        return Ok(refuse(429, "limit", "That's a lot of voice notes for one day. Type it for now."));
    }
    let ct = req_header(&h, "content-type").unwrap_or_else(|| "audio/webm".into());
    let mime = ct.split(';').next().unwrap_or("").to_string();
    let file = if mime.contains("mp4") {
        "voice.mp4"
    } else if mime.contains("ogg") {
        "voice.ogg"
    } else if mime.contains("wav") {
        "voice.wav"
    } else {
        "voice.webm"
    };
    let heard = transcribe(body.to_vec(), file, &mime).await.filter(|s| !s.is_empty());
    let Some(heard) = heard else { return Ok(refuse(422, "unheard", "I couldn't make that out. Try again, a little closer to the mic?")) };
    let r = handle_message(&st.db, &u, &heard, MsgOpts::new(Channel::Web)).await?;
    let reply = page_reply(with_voice(&u, r, true).await);
    let mut m = obj! { "heard" => heard.as_str() };
    if let Value::Object(rm) = reply {
        for (k, v) in rm {
            m.insert(k, v);
        }
    }
    Ok(json_ok(&Value::Object(m)))
}

/// A photo from the page, with an optional caption in the x-caption header.
async fn api_photo(State(st): State<AppState>, Extension(u): Extension<User>, h: HeaderMap, body: Bytes) -> Res {
    let ct = req_header(&h, "content-type").unwrap_or_default();
    let mime = ct.split(';').next().unwrap_or("").to_string();
    if !js_re!(r"^image\/(jpeg|png|webp|heic|heif|gif)$").test(&mime) {
        return Ok(refuse(400, "type", "That doesn't look like a photo. JPEG, PNG or WebP work."));
    }
    if body.len() > 15_000_000 {
        return Ok(refuse(400, "too big", "That picture's too big for me. Something under 15 MB?"));
    }
    let caption = decode_uri_component(&req_header(&h, "x-caption").unwrap_or_default()).ok_or_else(|| WebError(anyhow!("URI malformed")))?;
    let r = handle_photo(&st.db, &u, body.to_vec(), &mime, &js_slice(&caption, 0, Some(1000)), Channel::Web).await?;
    Ok(json_ok(&page_reply(reply_value(&r))))
}

/// Read something aloud on the page.
async fn api_speak(Extension(u): Extension<User>, body: Bytes) -> Res {
    let b = serde_json::from_slice::<Value>(&body).unwrap_or_else(|_| json!({ "text": "" }));
    if b.is_null() {
        return Err(WebError(anyhow!("Cannot destructure property 'text' of null")));
    }
    let text = b.get("text");
    if !truthy_opt(text) {
        return Ok(refuse(400, "empty", "There's nothing to read."));
    }
    if !media_abilities().speak || !allow("speak", u.id) {
        return Ok(refuse(400, "no voice", "I can't speak on this server right now."));
    }
    let words = js_slice(&text.map(js_string).unwrap_or_default(), 0, Some(1400));
    let voice = u.prefs.get("ttsVoice").and_then(Value::as_str).map(str::to_string);
    let sp = speak(&words, SpeakOpts { voice, persona: persona_of(&u.prefs), ogg: false }).await;
    Ok(match sp {
        Some(sp) => {
            use base64::Engine;
            json_ok(&json!({ "audio": base64::engine::general_purpose::STANDARD.encode(&sp.wav), "mime": "audio/wav" }))
        }
        None => refuse(502, "no voice", "My voice didn't come through this time. Try again?"),
    })
}

/// A structured action from a web control (tick, add to a list). Same gate, same audit, same voice as a sentence.
async fn api_do(State(st): State<AppState>, Extension(u): Extension<User>, body: Bytes) -> Res {
    let b = destructure(&body)?;
    let action = b.get("action").and_then(Value::as_str).map(str::to_string);
    let Some(action) = action.filter(|a| js_re!(r"^[a-z]+\.[a-z_]+$").test(a)) else {
        return Ok(refuse(400, "bad action", "That button didn't work. Reload the page and try again."));
    };
    let args = b.get("args").filter(|a| !a.is_null()).cloned().unwrap_or_else(|| json!({}));
    let src = format!("{action} {}", js_slice(&js_stringify(&args), 0, Some(200)));
    let d = propose(&ctx_of(&st, &u, &src), &action, args).await?;
    let button = |label: &str, data: String| json!({ "label": label, "data": data });
    let (text, buttons): (String, Option<Value>) = match &d {
        Decision::Pending { pending_id, echo } => (
            format!("{echo}\n\nGo ahead? This waits ten minutes for a yes."),
            Some(json!([button("Yes, go ahead", format!("confirm:{pending_id}")), button("No", format!("cancel:{pending_id}"))])),
        ),
        Decision::Ran { reply, undo_id: Some(id), .. } if *id != 0 => (reply.clone(), Some(json!([button("Undo", format!("undo:{id}"))]))),
        Decision::Ran { reply, .. } | Decision::Ask { reply, .. } | Decision::Refused { reply } | Decision::Error { reply } => (reply.clone(), None),
    };
    let mut m = Map::new();
    m.insert("text".into(), Value::Null);
    if let Some(b) = buttons {
        m.insert("buttons".into(), b);
    }
    if let Decision::Ran { extra: Some(extra), .. } = &d
        && let Some(f) = &extra.file
    {
        m.insert("file".into(), serde_json::to_value(f)?);
    }
    m.insert("text".into(), Value::String(polish(&text, VoiceOpts { persona: persona_of(&u.prefs), from_model: false })));
    Ok(json_ok(&page_reply(Value::Object(m))))
}

async fn api_button(State(st): State<AppState>, Extension(u): Extension<User>, body: Bytes) -> Res {
    let b = destructure(&body)?;
    let data = match &b {
        Value::Object(_) | Value::Array(_) => crate::web::server::jsv::js_string_opt(b.get("data")),
        _ => "undefined".to_string(),
    };
    let r = handle_callback(&st.db, &u, &data, Utc::now()).await?;
    Ok(json_ok(&page_reply(with_voice(&u, r, false).await)))
}

async fn api_state(State(st): State<AppState>, Extension(u): Extension<User>) -> Res {
    let now = Utc::now();
    let wd = lux::weekday0(&now.with_timezone(&lux::tz_of(&u.tz)));
    let db = &st.db;
    let id = || [P::from(u.id)];
    let (pending, reminders, events, meds, ledger, lists, memory, dates, classes_today, habits) = futures::try_join!(
        db.query("SELECT id, echo, expires_at FROM pending_actions WHERE user_id=$1 AND resolved IS NULL AND expires_at > now() ORDER BY id", id()),
        db.query("SELECT id, text, due_at, cron FROM reminders WHERE user_id=$1 AND NOT deleted AND NOT done ORDER BY due_at LIMIT 30", id()),
        db.query("SELECT id, title, starts_at, location FROM events WHERE user_id=$1 AND NOT deleted AND starts_at >= now() - interval '12 hours' ORDER BY starts_at LIMIT 30", id()),
        db.query("SELECT id, name, dose, times, days_left FROM medications WHERE user_id=$1 AND active ORDER BY name", id()),
        db.query("SELECT id, title, status, deadline, prize, url, payout_received FROM hackathon_entries WHERE user_id=$1 ORDER BY (status IN ('won','lost','withdrawn')), deadline NULLS LAST", id()),
        db.query("SELECT id, list, text FROM todos WHERE user_id=$1 AND NOT done ORDER BY list, id", id()),
        db.query("SELECT id, fact, confirmed FROM memories WHERE user_id=$1 ORDER BY id", id()),
        db.query("SELECT id, kind, label, to_char(on_date,'YYYY-MM-DD') AS on_date, yearly FROM dates WHERE user_id=$1 ORDER BY on_date", id()),
        db.query("SELECT name, start_time, location FROM classes WHERE user_id=$1 AND active AND weekday=$2 ORDER BY start_time", [P::from(u.id), P::from(wd)]),
        db.query("SELECT h.name, h.target_per_week, (SELECT count(*) FROM habit_checkins c WHERE c.habit_id=h.id AND c.day >= current_date - 6)::text AS n FROM habits h WHERE h.user_id=$1 AND h.active ORDER BY h.name", id()),
    )?;
    Ok(json_ok(&Value::Object(obj! {
        "pending" => rows_json(&pending),
        "reminders" => rows_json(&reminders),
        "events" => rows_json(&events),
        "meds" => rows_json(&meds),
        "ledger" => rows_json(&ledger),
        "lists" => rows_json(&lists),
        "memory" => rows_json(&memory),
        "dates" => rows_json(&dates),
        "classes_today" => rows_json(&classes_today),
        "habits" => rows_json(&habits),
        "spend" => num(spent_today(db, u.id).await?),
        "quiet" => in_quiet_hours(now, &u.tz, u.quiet_start, u.quiet_end),
    })))
}

async fn api_digest(State(st): State<AppState>, Extension(u): Extension<User>) -> Res {
    Ok(json_ok(&json!({ "text": build_digest(&st.db, &u, Utc::now(), false).await? })))
}

/// Cycle and measures for the Health view. Only ever the signed-in person's own data.
async fn api_health(State(st): State<AppState>, Extension(u): Extension<User>) -> Res {
    let db = &st.db;
    let today = local_day(Utc::now(), &u.tz);
    let rows = cycle_rows(db, u.id).await?;
    let pic = cycle_picture(&rows, &cycle_prefs(&u), &today);
    let settings = match u.prefs.get("cycle") {
        None | Some(Value::Null) => json!({}),
        Some(v) => v.clone(),
    };
    let cycle = if pic.tracking {
        let mut m = match serde_json::to_value(&pic)? {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        let tail = &rows[rows.len().saturating_sub(6)..];
        let history: Vec<Value> = tail
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let length = tail.get(i + 1).map(|n| {
                    let a = parse_js_date(&n.started_on).map(|d| d.timestamp_millis() as f64).unwrap_or(f64::NAN);
                    let b = parse_js_date(&r.started_on).map(|d| d.timestamp_millis() as f64).unwrap_or(f64::NAN);
                    num(js_round((a - b) / 86_400_000.0))
                });
                json!({ "start": r.started_on, "end": r.ended_on, "length": length.unwrap_or(Value::Null) })
            })
            .collect();
        m.insert("history".into(), Value::Array(history));
        let logs = db.query("SELECT to_char(day,'YYYY-MM-DD') AS day, kind, value FROM cycle_logs WHERE user_id=$1 AND day >= $2::date - 20 ORDER BY day DESC, id DESC", [P::from(u.id), P::from(&today)]).await?;
        m.insert("logs".into(), rows_json(&logs));
        m.insert("settings".into(), settings);
        Value::Object(m)
    } else {
        json!({ "tracking": false })
    };
    let rows_m = db.query("SELECT name, value::text, unit, note, at FROM measures WHERE user_id=$1 AND at >= now() - interval '60 days' ORDER BY name, at", [P::from(u.id)]).await?;
    let mut by_name: indexmap::IndexMap<String, Vec<&Row>> = indexmap::IndexMap::new();
    for r in &rows_m {
        by_name.entry(r.string("name")).or_default().push(r);
    }
    let week_ago = now_ms() - 7 * 86_400_000;
    let measures: Vec<Value> = by_name
        .iter()
        .map(|(name, rs)| {
            let last = rs[rs.len() - 1];
            let value_of = |r: &Row| r.str("value").map(|v| js_number(&v));
            let recent: Vec<f64> = rs.iter().filter(|r| r.str("value").is_some() && r.time("at").is_some_and(|t| t.timestamp_millis() >= week_ago)).filter_map(|r| value_of(r)).collect();
            json!({
                "name": name,
                "unit": rs.iter().find_map(|r| r.str("unit").filter(|x| !x.is_empty())),
                "last": { "value": value_of(last).map(num).unwrap_or(Value::Null), "at": last.get("at").to_json(), "note": last.get("note").to_json() },
                "points": rs.iter().filter(|r| r.str("value").is_some()).map(|r| json!({ "at": r.get("at").to_json(), "value": value_of(r).map(num).unwrap_or(Value::Null) })).collect::<Vec<_>>(),
                "avg7": if recent.is_empty() { Value::Null } else { num(js_round(recent.iter().sum::<f64>() / recent.len() as f64 * 10.0) / 10.0) },
            })
        })
        .collect();
    Ok(json_ok(&json!({ "cycle": cycle, "measures": measures })))
}

async fn api_hackathons(State(st): State<AppState>, Extension(u): Extension<User>) -> Res {
    let feed = ranked_for_user(&st.db, &u, Utc::now(), 12, false).await?;
    let ledger = st.db.query("SELECT * FROM hackathon_entries WHERE user_id=$1 ORDER BY (status IN ('won','lost','withdrawn')), deadline NULLS LAST", [P::from(u.id)]).await?;
    let won = ledger.iter().filter(|r| r.str("status").as_deref() == Some("won")).count();
    let decided = ledger.iter().filter(|r| matches!(r.str("status").as_deref(), Some("won") | Some("lost"))).count();
    let stats = if decided > 0 { format!("{won} won / {decided} decided ({}%)", js_num_str(js_round(won as f64 / decided as f64 * 100.0))) } else { "No outcomes yet.".into() };
    Ok(json_ok(&json!({ "feed": feed, "ledger": rows_json(&ledger), "stats": stats })))
}

async fn api_scout_get(State(st): State<AppState>, Extension(u): Extension<User>) -> Res {
    let watches = st.db.query("SELECT niche, objective FROM scout_watches WHERE user_id=$1 AND active", [P::from(u.id)]).await?;
    // Only finds for this person's own niches: what others in the circle are researching is theirs.
    let results = st.db.query("SELECT * FROM scout_results WHERE lower(niche) IN (SELECT lower(niche) FROM scout_watches WHERE user_id=$1) ORDER BY first_seen DESC LIMIT 30", [P::from(u.id)]).await?;
    Ok(json_ok(&json!({ "results": rows_json(&results), "watches": rows_json(&watches) })))
}

async fn api_scout_post(State(st): State<AppState>, Extension(u): Extension<User>, body: Bytes) -> Res {
    let b = destructure(&body)?;
    let niche = b.get("niche").cloned();
    let objective = b.get("objective").cloned();
    if !truthy_opt(niche.as_ref()) {
        return Ok(refuse(400, "niche required", "Tell me what to look for first, like \"fintech in Nairobi\"."));
    }
    let niche_s = js_string(niche.as_ref().unwrap_or(&Value::Null));
    let objective_s = objective.as_ref().filter(|o| truthy(o)).map(js_string);
    if let Err(e) = scout(&st.db, &niche_s, objective_s.as_deref(), 10).await {
        warn!(err = %e, "scout");
    }
    let mut args = Map::new();
    if let Some(n) = &niche {
        args.insert("niche".into(), n.clone());
    }
    if let Some(o) = &objective {
        args.insert("objective".into(), o.clone());
    }
    st.db
        .query(
            "INSERT INTO audit_log (user_id, action, tier, args, outcome, source_message) VALUES ($1,'scout.find',1,$2,'ran','[web] scout')",
            [P::from(u.id), P::from(js_stringify(&Value::Object(args)))],
        )
        .await?;
    let results = st.db.query("SELECT * FROM scout_results WHERE niche=$1 ORDER BY first_seen DESC LIMIT 30", [P::from(niche_s.to_lowercase())]).await?;
    let watches = st.db.query("SELECT niche, objective FROM scout_watches WHERE user_id=$1 AND active", [P::from(u.id)]).await?;
    Ok(json_ok(&json!({ "results": rows_json(&results), "watches": rows_json(&watches) })))
}

async fn api_money(State(st): State<AppState>, Extension(u): Extension<User>) -> Res {
    let db = &st.db;
    let id = || [P::from(u.id)];
    let (spend, alerts, wallets, follows, bills) = futures::try_join!(
        db.query("SELECT currency, category, sum(amount)::text AS total FROM spend WHERE user_id=$1 AND spent_at > now() - interval '7 days' GROUP BY currency, category ORDER BY sum(amount) DESC", id()),
        db.query("SELECT coin, op, target, pct_window, active FROM price_alerts WHERE user_id=$1 ORDER BY id DESC LIMIT 20", id()),
        db.query("SELECT chain, address, label FROM wallets WHERE user_id=$1", id()),
        db.query("SELECT venue, address, label, mode FROM followed_wallets WHERE user_id=$1 AND active", id()),
        db.query("SELECT biller_code, customer, amount, status, created_at FROM bill_payments WHERE user_id=$1 ORDER BY id DESC LIMIT 10", id()),
    )?;
    Ok(json_ok(&json!({ "spend": rows_json(&spend), "alerts": rows_json(&alerts), "wallets": rows_json(&wallets), "follows": rows_json(&follows), "bills": rows_json(&bills) })))
}

async fn api_trips(State(st): State<AppState>, Extension(u): Extension<User>) -> Res {
    let trips = st.db.query("SELECT id, destination, to_char(starts_on,'YYYY-MM-DD') AS starts_on, to_char(ends_on,'YYYY-MM-DD') AS ends_on, budget, currency FROM trips WHERE user_id=$1 AND status<>'cancelled' ORDER BY starts_on NULLS LAST", [P::from(u.id)]).await?;
    let mut out = Vec::new();
    for t in &trips {
        let items = st.db.query("SELECT kind, title, at, cost, done FROM trip_items WHERE trip_id=$1 ORDER BY at NULLS LAST, id", [P::from(t.get("id").to_json())]).await?;
        let mut m = match t.to_json() {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        m.insert("items".into(), rows_json(&items));
        out.push(Value::Object(m));
    }
    Ok(json_ok(&Value::Array(out)))
}

async fn owner_of(st: &AppState, u: &User) -> Result<bool> {
    let first = st.db.one("SELECT min(id) AS id FROM users", []).await?.and_then(|r| r.i64("id"));
    Ok(is_owner(u.telegram_id, u.id, first))
}

async fn api_settings_get(State(st): State<AppState>, Extension(u): Extension<User>) -> Res {
    let p = &u.prefs;
    let c = config();
    let mut persona_map = Map::new();
    for (k, label, prompt) in personas() {
        persona_map.insert(k.to_string(), json!({ "label": label, "prompt": prompt }));
    }
    let identities: Vec<Value> = identities_of(&st.db, u.id).await?.into_iter().map(|i| json!({ "channel": i.channel, "external_id": i.external_id })).collect();
    let mut m = obj! {
        "tz" => u.tz.as_str(),
        "digest_hour" => u.digest_hour,
        "quiet_start" => u.quiet_start,
        "quiet_end" => u.quiet_end,
        "name" => u.name.clone().map(Value::String).unwrap_or(Value::Null),
        "email" => u.email.clone().map(Value::String).unwrap_or(Value::Null),
        "country" => p.get("country").filter(|v| !v.is_null()).cloned().unwrap_or_else(|| json!("")),
        "tags" => p.get("tags").filter(|v| !v.is_null()).cloned().unwrap_or_else(|| json!([])),
        "persona" => persona_label(&u),
        "personaCustom" => p.get("personaCustom").filter(|v| !v.is_null()).cloned().unwrap_or_else(|| json!("")),
        "personas" => persona_map,
        "identities" => Value::Array(identities),
        "spend" => num(spent_today(&st.db, u.id).await?),
        "budget" => num(c.daily_model_budget_usd),
    };
    // Which models run underneath is for the owner only; everyone else is talking to lifeline.
    if owner_of(&st, &u).await? {
        m.insert("provider".into(), provider_name().map(|s| Value::String(s.into())).unwrap_or(Value::Null));
        m.insert("owner".into(), Value::Bool(true));
    }
    m.insert("thinking".into(), json!(if provider_name().is_some() { "A mix of models, picked per task" } else { "Plain language only for now" }));
    m.insert("calm".into(), Value::Bool(p.get("calm") == Some(&Value::Bool(true))));
    m.insert("reactions".into(), Value::Bool(p.get("reactions") != Some(&Value::Bool(false))));
    m.insert("topics".into(), Value::Bool(under_prefs_obj(p.get("topics"))));
    m.insert("smsNumber".into(), if c.sms_number.is_empty() { Value::Null } else { Value::String(c.sms_number.clone()) });
    m.insert("mailIn".into(), if email_in_on() { Value::String(c.inbound_email.clone()) } else { Value::Null });
    m.insert("reach".into(), reach_of(&u));
    let mut push = match push_public() {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    push.insert("devices".into(), json!(devices_of(&st.db, u.id).await?));
    m.insert("push".into(), Value::Object(push));
    Ok(json_ok(&Value::Object(m)))
}

async fn api_settings_patch(State(st): State<AppState>, Extension(u): Extension<User>, body: Bytes) -> Res {
    let body = body_json(&body)?;
    let keys = match &body {
        Value::Object(m) => m.clone(),
        Value::Array(_) => Map::new(),
        Value::Null => return Err(WebError(anyhow!("Cannot read properties of null (reading 'palette')"))),
        _ => return Err(WebError(anyhow!("Cannot use 'in' operator to search for 'reach'"))),
    };
    let mut look = Map::new();
    if let Some(Value::String(p)) = keys.get("palette")
        && js_re!(r"^(manor|claret|riviera|tobacco|ivory)$").test(p)
    {
        look.insert("palette".into(), Value::String(p.clone()));
    }
    if let Some(Value::String(m)) = keys.get("mode")
        && (m == "day" || m == "night")
    {
        look.insert("mode".into(), Value::String(m.clone()));
    }
    if let Some(Value::Bool(w)) = keys.get("work") {
        look.insert("work".into(), Value::Bool(*w)); // show the work tools (hackathons, scout) in the web app's bar
    }
    /* "Where should reminders reach you?" Telegram, this app, or both. */
    if let Some(reach) = keys.get("reach") {
        let reach = match reach.as_str() {
            Some(r @ ("telegram" | "app" | "both")) => r,
            _ => return Ok(json_at(400, &json!({ "ok": false, "text": "Choose Telegram, this app, or both." }))),
        };
        let tg = has_telegram(&st, u.id).await?;
        if reach != "app" && !tg {
            return Ok(json_at(400, &json!({ "ok": false, "error": "no telegram", "text": "Telegram isn't one of your ways in yet. Add it under Ways to sign in, then choose again." })));
        }
        if reach != "telegram" && devices_of(&st.db, u.id).await? == 0 {
            return Ok(json_at(400, &json!({ "ok": false, "error": "no device", "text": "Turn on notifications on this device first, then choose again." })));
        }
        st.db
            .query(
                "UPDATE users SET preferred_channel=$2, prefs = prefs || $3::jsonb WHERE id=$1",
                [P::from(u.id), P::from(if reach == "app" { "app" } else { "telegram" }), P::from(js_stringify(&json!({ "alsoApp": reach == "both" })))],
            )
            .await?;
        let text = match reach {
            "both" => "Reminders will reach you here and on Telegram.",
            "app" => "Reminders will reach you in this app.",
            _ => "Reminders will reach you on Telegram.",
        };
        return Ok(json_ok(&json!({ "ok": true, "reach": reach, "text": text })));
    }
    if !look.is_empty() {
        st.db.query("UPDATE users SET prefs = prefs || $2::jsonb WHERE id=$1", [P::from(u.id), P::from(js_stringify(&Value::Object(look)))]).await?;
        return Ok(json_ok(&json!({ "ok": true, "text": "Saved." })));
    }
    if keys.contains_key("palette") || keys.contains_key("mode") {
        return Ok(json_at(400, &json!({ "ok": false, "text": "I don't have that look." })));
    }
    let d = propose(&ctx_of(&st, &u, "settings"), "settings.update", body).await?;
    let (ok, text) = match d {
        Decision::Ran { reply, .. } => (true, Value::String(reply)),
        Decision::Pending { echo, .. } => (false, Value::String(echo)),
        Decision::Ask { reply, .. } | Decision::Refused { reply } | Decision::Error { reply } => (false, Value::String(reply)),
    };
    Ok(json_ok(&json!({ "ok": ok, "text": text })))
}

/// A line from Pip for the moment. With a model, in the user's voice; otherwise from his own book of lines.
async fn api_pip(State(st): State<AppState>, Extension(u): Extension<User>, RawQuery(q): RawQuery) -> Res {
    let state = http::query(q.as_deref(), "state").unwrap_or_else(|| "idle".into());
    let fallback = pip_line(&state, Some(&u), Utc::now());
    let time = Utc::now().with_timezone(&lux::tz_of(&u.tz)).format("%H:%M %A").to_string();
    let prompt = format!("State of the day: {state}. Time: {time}. Fallback line you may improve on: \"{fallback}\"");
    let line = draft_reply(&st.db, &u, &prompt, Some("You are Pip, a small tortoise with spectacles who keeps the user's day. Slow on purpose, never drops what he carries, dry and warm. Say one line (max 16 words) in the user's chosen voice that fits the state. No emoji, no em dashes. Output the line only."))
        .await
        .ok()
        .flatten();
    Ok(json_ok(&json!({ "text": polish(&line.unwrap_or(fallback), VoiceOpts { persona: persona_of(&u.prefs), from_model: false }) })))
}

/* ---- inbound webhooks ---- */

fn hook_headers<'a>(h: &HeaderMap, keys: &[&'a str]) -> std::collections::HashMap<&'a str, Option<String>> {
    keys.iter().map(|k| (*k, req_header(h, k))).collect()
}

/// Android SMS gateways (httpSMS, TextBee): signed JSON in, reply sent back through the gateway's API. See docs/SMS.md.
async fn hook_sms(State(st): State<AppState>, Path(provider): Path<String>, h: HeaderMap, body: Bytes) -> Res {
    let raw = String::from_utf8_lossy(&body).into_owned();
    let r = handle_gateway_webhook(&st.db, &provider, &raw, &hook_headers(&h, &["authorization", "x-signature", "x-event-type"])).await?;
    Ok(json_at(r.status, &r.body))
}

fn escape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '\'' => out.push_str("&apos;"),
            '"' => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
    out
}

async fn hook_twilio(State(st): State<AppState>, h: HeaderMap, body: Bytes) -> Res {
    let ct = req_header(&h, "content-type").unwrap_or_default().to_lowercase();
    if !ct.starts_with("application/x-www-form-urlencoded") {
        return Err(WebError(anyhow!("Failed to parse body as FormData.")));
    }
    let mut form: indexmap::IndexMap<String, String> = indexmap::IndexMap::new();
    for (k, v) in url::form_urlencoded::parse(&body) {
        form.insert(k.into_owned(), v.into_owned());
    }
    let url = format!("{}/webhooks/twilio", config().public_url);
    if !verify_twilio(&url, &form, &req_header(&h, "x-twilio-signature").unwrap_or_default()) {
        return Ok(text_at(403, "forbidden"));
    }
    let from = form.get("From").cloned().unwrap_or_else(|| "undefined".into());
    let reply = handle_text_channel(&st.db, Channel::Sms, &from, form.get("Body").map(String::as_str).unwrap_or(""), false).await?;
    let msg = if reply.is_empty() { String::new() } else { format!("<Message>{}</Message>", escape_xml(&reply)) };
    Ok(bytes_at(200, format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?><Response>{msg}</Response>").into_bytes(), "text/xml"))
}

/// Email in: Resend's email.received webhook (see docs/EMAIL.md).
async fn hook_email(State(st): State<AppState>, h: HeaderMap, body: Bytes) -> Res {
    let raw = String::from_utf8_lossy(&body).into_owned();
    let headers: std::collections::HashMap<&'static str, Option<String>> = hook_headers(&h, &["svix-id", "svix-timestamp", "svix-signature"]);
    let db = st.db.clone();
    // Answer Resend within a few seconds; slow work (a model call, a search) carries on after.
    let work = tokio::spawn(async move {
        match handle_inbound_email(&db, &raw, &headers).await {
            Ok(r) => (r.status, r.body),
            Err(e) => {
                error!(err = %e, "inbound email failed");
                (200, json!({ "error": "failed" }))
            }
        }
    });
    let (status, body) = match tokio::time::timeout(std::time::Duration::from_millis(8000), work).await {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => {
            error!(err = %e, "inbound email failed");
            (200, json!({ "error": "failed" }))
        }
        Err(_) => (200, json!({ "accepted": true })),
    };
    Ok(json_at(status, &body))
}

async fn hook_imessage(State(st): State<AppState>, h: HeaderMap, RawQuery(q): RawQuery, body: Bytes) -> Res {
    let secret = http::query(q.as_deref(), "secret").or_else(|| req_header(&h, "x-webhook-secret")).unwrap_or_default();
    let want = &config().webhook_secret;
    if want.is_empty() || &secret != want {
        return Ok(text_at(403, "forbidden"));
    }
    let b = serde_json::from_slice::<Value>(&body).unwrap_or(Value::Null);
    let Some(inbound) = parse_inbound(&b) else { return Ok(json_ok(&json!({ "ignored": true }))) };
    let Value::String(text) = &inbound.text else {
        return Err(WebError(anyhow!("text.trim is not a function")));
    };
    let from = js_string(&inbound.from);
    let reply = handle_text_channel(&st.db, Channel::Imessage, &from, text, false).await?;
    if reply.is_empty() {
        return Ok(json_ok(&json!({ "ignored": "not linked" })));
    }
    if let Err(e) = send_imessage(&from, &reply).await {
        warn!(err = %e, "imessage reply failed");
    }
    Ok(json_ok(&json!({ "ok": true })))
}

/* ---------------- the app ---------------- */

/// The whole web app: routes, static files, the Hono middleware and the 404s. Registers the "web" and "app" senders.
pub fn create_web(db: Db, bot_username: String) -> Router {
    let st = AppState { db: db.clone(), bot_username: Arc::new(bot_username) };

    let sender_db = db.clone();
    register_sender(Channel::Web, move |external_id, reply| {
        let db = sender_db.clone();
        async move {
            let u = db.one("SELECT user_id AS id FROM identities WHERE channel='web' AND external_id=$1", [P::from(&external_id)]).await?;
            let Some(u) = u else { bail!("no web identity") };
            db.query("INSERT INTO messages (user_id, role, content) VALUES ($1,'assistant',$2)", [P::from(u.get("id").to_json()), P::from(&reply.text)]).await?;
            Ok(())
        }
    });
    /* The installed app: reminders and pings as notifications (src/base/webpush.rs). */
    register_app(db);

    let mut r: Router<AppState> = Router::new()
        .route("/health", get(health))
        .route("/api/public", get(api_public))
        .route("/api/capabilities", get(api_capabilities));
    for f in ["styles.css", "app.js", "mascot.js", "path.js", "icon.svg", "manifest.webmanifest", "offline.html", "icon-192.png", "icon-512.png", "icon-maskable-512.png", "apple-touch-icon.png", "sw.js"] {
        r = r.route(&format!("/{f}"), static_file(f));
    }
    r = r
        .route("/fonts", any(fonts))
        .route("/fonts/{*rest}", any(fonts))
        .route("/offline", get(|req: Request| async move { serve_file(public_dir().join("offline.html"), req.method(), req.headers()).await.unwrap_or_else(not_found) }))
        .route("/", get(|req: Request| async move { serve_file(public_dir().join("index.html"), req.method(), req.headers()).await.unwrap_or_else(not_found) }))
        /* Dashboard cards and shared plans (src/web/extras.rs, src/web/plans.rs). */
        .route("/card/{file}", get(crate::web::extras::card_route))
        .route("/plan/{id}", get(crate::web::plans::plan_page))
        .route("/plan/{id}/hero", get(crate::web::plans::plan_hero))
        /* ---- auth ---- */
        .route("/auth/telegram", post(auth_telegram))
        .route("/auth/webapp", post(auth_webapp))
        .route("/auth/telegram/start", post(auth_telegram_start))
        .route("/auth/telegram/poll", get(auth_telegram_poll))
        .route("/auth/telegram/link/start", post(auth_telegram_link_start))
        .route("/auth/telegram/link", post(auth_telegram_link))
        .route("/auth/google", post(auth_google))
        .route("/auth/google/start", post(auth_google_start))
        .route("/auth/apple/start", post(auth_apple_start))
        .route("/auth/apple", post(auth_apple))
        .route("/auth/code/start", post(auth_code_start))
        .route("/auth/code/verify", post(auth_code_verify))
        .route("/auth/ways/remove", post(auth_ways_remove))
        .route("/auth/link", post(auth_link))
        .route("/auth/logout", post(auth_logout))
        /* The day timeline, the cycle calendar and the emergency card (src/web/views.rs). Signed in only. */
        .route("/api/day", get(crate::web::views::day_route))
        .route("/api/cycle", get(crate::web::views::cycle_route))
        .route("/api/emergency", get(crate::web::views::emergency_route))
        .route("/api/safety", get(crate::web::views::safety_route))
        .route("/api/you", get(crate::web::views::you_route))
        /* ---- ways to sign in, the first-run step, and the installed app ---- */
        .route("/api/ways", get(api_ways))
        .route("/api/welcome", post(api_welcome))
        .route("/api/push/subscribe", post(api_push_subscribe))
        .route("/api/push/problem", post(api_push_problem))
        .route("/api/push/unsubscribe", post(api_push_unsubscribe))
        .route("/api/push/test", post(api_push_test))
        /* ---- app data ---- */
        .route("/api/me", get(api_me))
        .route("/api/messages", get(api_messages))
        .route("/api/chat", post(api_chat))
        .route("/api/voice", post(api_voice))
        .route("/api/photo", post(api_photo))
        .route("/api/speak", post(api_speak))
        .route("/api/do", post(api_do))
        .route("/api/button", post(api_button))
        .route("/api/state", get(api_state))
        .route("/api/digest", get(api_digest))
        .route("/api/health", get(api_health))
        .route("/api/hackathons", get(api_hackathons))
        .route("/api/scout", get(api_scout_get).post(api_scout_post))
        .route("/api/money", get(api_money))
        .route("/api/trips", get(api_trips))
        .route("/api/settings", get(api_settings_get).patch(api_settings_patch))
        .route("/api/pip", get(api_pip))
        .route("/api/quip", get(api_pip))
        /* ---- inbound webhooks ---- */
        .route("/webhooks/sms/{provider}", post(hook_sms))
        .route("/webhooks/twilio", post(hook_twilio))
        .route("/webhooks/email", post(hook_email))
        .route("/webhooks/imessage", post(hook_imessage));
    r.fallback(|| async { not_found() })
        .method_not_allowed_fallback(|| async { not_found() })
        .layer(DefaultBodyLimit::disable())
        .layer(axum::middleware::from_fn_with_state(st.clone(), pipeline))
        .with_state(st)
}

/// Binds config().port and serves in the background.
pub async fn start_web(db: Db, bot_username: String) -> Result<()> {
    let app = create_web(db, bot_username);
    let port = config().port;
    let listener = match tokio::net::TcpListener::bind(("::", port)).await {
        Ok(l) => l,
        Err(_) => tokio::net::TcpListener::bind(("0.0.0.0", port)).await?,
    };
    info!(port = listener.local_addr().map(|a| a.port()).unwrap_or(port), "web listening");
    tokio::spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            error!(err = %e, "web server stopped");
        }
    });
    Ok(())
}

pub mod http;
pub mod jsv;
