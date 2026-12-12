//! Port of `lifeline-ts/src/core/auth.ts` (393 lines of TypeScript).
//!
//! More ways into lifeline on the website, next to Telegram: Google, Apple, a code by text or iMessage,
//! and a code by email. See docs/SIGNIN.md for setting each one up.
//!
//!  Google  The page gets an ID token from Google Identity Services. We check it against Google's keys
//!          (issuer, audience = GOOGLE_CLIENT_ID, expiry, email_verified). Identity "google", id = sub.
//!  Apple   Sign in with Apple JS, popup mode. We issue a one-time nonce first; the id_token must carry it,
//!          be signed by Apple, and be for APPLE_CLIENT_ID. Identity "apple", id = sub. Apple sends the
//!          name only the first time, so it's kept if given.
//!  Codes   Six digits by SMS, iMessage or email, ten minutes, stored only as an HMAC, five tries, three
//!          codes an hour per number or address and a cap per IP. The answer is the same whether or not
//!          the number has an account, so nobody can use this to find out who is in the circle.
//!
//! Signed in already? The same flows add the new way to the current account. If that Google account,
//! Apple ID, number or address is already someone else's, we say so and never merge.
//! New people count against the circle's cap before anything is created.
//! Codes, tokens and full numbers never go to the log.
#![allow(unused_imports)]

use crate::base::circle::full_message;
use crate::base::handler::{ensure_user, find_user_by_identity, get_user_by_id, EnsureOpts};
use crate::prelude::*;
use crate::web::server::jsv::{b64url, random_bytes, safe_eq_bytes};
use hmac::{Hmac, Mac};
use indexmap::IndexMap;
use jsonwebtoken::jwk::{Jwk, JwkSet};
use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use sha2::Sha256;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    let add = crate::base::plugins::add_schema;
    add("CREATE TABLE IF NOT EXISTS signin_codes (\n  id SERIAL PRIMARY KEY,\n  via TEXT NOT NULL,\n  target_hash TEXT NOT NULL,\n  code_hash TEXT NOT NULL,\n  attempts INT NOT NULL DEFAULT 0,\n  used BOOLEAN NOT NULL DEFAULT false,\n  expires_at TIMESTAMPTZ NOT NULL,\n  created_at TIMESTAMPTZ NOT NULL DEFAULT now()\n)");
    add("CREATE INDEX IF NOT EXISTS signin_codes_target ON signin_codes (target_hash, created_at)");
    add("ALTER TABLE identities ADD COLUMN IF NOT EXISTS label TEXT");
}

/// The identities that sign someone in on the website. Web inbox and app identities don't count.
pub const SIGN_IN_WAYS: [Channel; 6] = [Channel::Telegram, Channel::Google, Channel::Apple, Channel::Sms, Channel::Imessage, Channel::Email];

/* ---------------- small, careful helpers ---------------- */

static FALLBACK_SECRET: LazyLock<String> = LazyLock::new(|| hex::encode(random_bytes(32)));
fn secret() -> String {
    let s = &config().session_secret;
    if s.is_empty() { FALLBACK_SECRET.clone() } else { s.clone() }
}
fn hmac(s: &str) -> String {
    let mut m = <Hmac<Sha256> as Mac>::new_from_slice(secret().as_bytes()).expect("hmac key");
    m.update(s.as_bytes());
    hex::encode(m.finalize().into_bytes())
}

/// Constant-time string equality (lengths may differ; that comparison is the only early exit).
pub fn safe_equal(a: &str, b: &str) -> bool {
    safe_eq_bytes(a.as_bytes(), b.as_bytes())
}

/// A sliding window per key: `hit` returns false once `max` hits fall inside `window_ms`.
pub struct Limiter { max: usize, window_ms: i64, hits: Mutex<IndexMap<String, Vec<i64>>> }

pub fn limiter(max: usize, window_ms: i64) -> Limiter {
    Limiter { max, window_ms, hits: Mutex::new(IndexMap::new()) }
}

impl Limiter {
    fn recent(&self, hits: &IndexMap<String, Vec<i64>>, key: &str, now: i64) -> Vec<i64> {
        hits.get(key).map(|l| l.iter().copied().filter(|t| now - t < self.window_ms).collect()).unwrap_or_default()
    }
    pub fn hit(&self, key: &str, now: Option<i64>) -> bool {
        let now = now.unwrap_or_else(now_ms);
        let mut hits = self.hits.lock().unwrap_or_else(|e| e.into_inner());
        let mut list = self.recent(&hits, key, now);
        if list.len() >= self.max {
            hits.insert(key.to_string(), list);
            return false;
        }
        list.push(now);
        hits.insert(key.to_string(), list);
        if hits.len() > 5000 {
            hits.shift_remove_index(0);
        }
        true
    }
    /// True once `max` hits fall inside the window, without counting this look as a hit.
    pub fn full(&self, key: &str, now: Option<i64>) -> bool {
        let now = now.unwrap_or_else(now_ms);
        let hits = self.hits.lock().unwrap_or_else(|e| e.into_inner());
        self.recent(&hits, key, now).len() >= self.max
    }
    pub fn reset(&self) {
        self.hits.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

static STARTS_PER_IP: LazyLock<Limiter> = LazyLock::new(|| limiter(10, 3_600_000));
static CHECKS_PER_IP: LazyLock<Limiter> = LazyLock::new(|| limiter(30, 3_600_000));
static TOKENS_PER_IP: LazyLock<Limiter> = LazyLock::new(|| limiter(30, 600_000));
/* Link codes (six hex characters, fifteen minutes): wrong ones are counted per IP and across the whole server,
   so nobody can work through the code space, even from many addresses. Right ones never count. */
static LINK_FAILS_PER_IP: LazyLock<Limiter> = LazyLock::new(|| limiter(10, 3_600_000));
static LINK_FAILS_ALL: LazyLock<Limiter> = LazyLock::new(|| limiter(300, 3_600_000));

/// Tests: forget every rate-limit window.
pub fn reset_auth_limits() {
    STARTS_PER_IP.reset();
    CHECKS_PER_IP.reset();
    TOKENS_PER_IP.reset();
    LINK_FAILS_PER_IP.reset();
    LINK_FAILS_ALL.reset();
    APPLE_NONCES.lock().unwrap_or_else(|e| e.into_inner()).clear();
}
pub fn allow_token_try(ip: &str, now: Option<i64>) -> bool { TOKENS_PER_IP.hit(ip, now) }
pub fn link_try_allowed(ip: &str, now: Option<i64>) -> bool { !LINK_FAILS_PER_IP.full(ip, now) && !LINK_FAILS_ALL.full("all", now) }
pub fn link_try_failed(ip: &str, now: Option<i64>) {
    LINK_FAILS_PER_IP.hit(ip, now);
    LINK_FAILS_ALL.hit("all", now);
}

/// `clean(s, max = 80)`
fn clean(s: Option<&Value>, max: usize) -> String {
    match s {
        Some(Value::String(s)) => {
            let t = js_re!(r"[\u0000-\u001f\u007f<>]", "g").replace(s, "");
            let t = js_re!(r"\s+", "g").replace(&t, " ");
            js_slice(js_trim(&t), 0, Some(max as isize))
        }
        _ => String::new(),
    }
}
/// The last few characters, for the log and nothing else.
fn hint(s: &str) -> String {
    if js_len(s) > 4 { format!("...{}", js_slice(s, -2, None)) } else { "...".into() }
}

/* ---------------- Google and Apple ID tokens ---------------- */

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Provider { Google, Apple }

fn jwks_url(p: Provider) -> &'static str {
    match p {
        Provider::Google => "https://www.googleapis.com/oauth2/v3/certs",
        Provider::Apple => "https://appleid.apple.com/auth/keys",
    }
}
fn provider_name(p: Provider) -> &'static str {
    match p {
        Provider::Google => "google",
        Provider::Apple => "apple",
    }
}

/// jose's `createRemoteJWKSet(url, { timeoutDuration: 8000, cooldownDuration: 60_000 })` (cacheMaxAge ten minutes).
#[derive(Default)]
struct RemoteSet { keys: Option<JwkSet>, at: i64 }
static REMOTE: LazyLock<tokio::sync::Mutex<HashMap<Provider, RemoteSet>>> = LazyLock::new(|| tokio::sync::Mutex::new(HashMap::new()));
static INJECTED: LazyLock<Mutex<HashMap<Provider, JwkSet>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// Tests: check tokens against these keys instead of fetching Google's or Apple's. None goes back to the real ones.
pub fn use_jwks(p: Provider, keys: Option<JwkSet>) {
    let mut g = INJECTED.lock().unwrap_or_else(|e| e.into_inner());
    match keys {
        Some(k) => {
            g.insert(p, k);
        }
        None => {
            g.remove(&p);
        }
    }
}

async fn fetch_jwks(p: Provider) -> std::result::Result<JwkSet, &'static str> {
    let r = crate::base::http::client().get(jwks_url(p)).timeout(std::time::Duration::from_millis(8000)).send().await.map_err(|e| if e.is_timeout() { "ERR_JWKS_TIMEOUT" } else { "ERR_JOSE_GENERIC" })?;
    if !r.status().is_success() {
        return Err("ERR_JOSE_GENERIC");
    }
    r.json::<JwkSet>().await.map_err(|_| "ERR_JWKS_INVALID")
}

fn alg_fits(jwk: &Jwk, alg: Algorithm, kid: Option<&str>) -> bool {
    use jsonwebtoken::jwk::{AlgorithmParameters, EllipticCurve, PublicKeyUse};
    if kid.is_some() && jwk.common.key_id.as_deref() != kid {
        return false;
    }
    if jwk.common.public_key_use.as_ref().is_some_and(|u| *u != PublicKeyUse::Signature) {
        return false;
    }
    match (&jwk.algorithm, alg) {
        (AlgorithmParameters::RSA(_), Algorithm::RS256) => true,
        (AlgorithmParameters::EllipticCurve(ec), Algorithm::ES256) => ec.curve == EllipticCurve::P256,
        _ => false,
    }
}

/// The keys that could have signed this header (`getKey` of the JWK set).
async fn keys_for(p: Provider, alg: Algorithm, kid: Option<&str>) -> std::result::Result<Vec<Jwk>, &'static str> {
    if let Some(set) = INJECTED.lock().unwrap_or_else(|e| e.into_inner()).get(&p) {
        let found: Vec<Jwk> = set.keys.iter().filter(|k| alg_fits(k, alg, kid)).cloned().collect();
        return if found.is_empty() { Err("ERR_JWKS_NO_MATCHING_KEY") } else { Ok(found) };
    }
    let mut g = REMOTE.lock().await;
    let entry = g.entry(p).or_default();
    let now = now_ms();
    if entry.keys.is_none() || entry.at + 600_000 <= now {
        entry.keys = Some(fetch_jwks(p).await?);
        entry.at = now_ms();
    }
    let pick = |s: &JwkSet| s.keys.iter().filter(|k| alg_fits(k, alg, kid)).cloned().collect::<Vec<Jwk>>();
    let mut found = entry.keys.as_ref().map(pick).unwrap_or_default();
    if found.is_empty() && entry.at + 60_000 <= now_ms() {
        entry.keys = Some(fetch_jwks(p).await?);
        entry.at = now_ms();
        found = entry.keys.as_ref().map(pick).unwrap_or_default();
    }
    if found.is_empty() { Err("ERR_JWKS_NO_MATCHING_KEY") } else { Ok(found) }
}

struct IdOpts<'a> { audience: &'a str, issuer: &'a [&'a str], now: Option<DateTime<Utc>> }

async fn check_id_token(p: Provider, token: &str, opts: &IdOpts<'_>) -> std::result::Result<Map<String, Value>, &'static str> {
    let header = jsonwebtoken::decode_header(token).map_err(|_| "ERR_JWS_INVALID")?;
    if !matches!(header.alg, Algorithm::RS256 | Algorithm::ES256) {
        return Err("ERR_JOSE_ALG_NOT_ALLOWED");
    }
    let keys = keys_for(p, header.alg, header.kid.as_deref()).await?;
    let mut v = Validation::new(header.alg);
    v.algorithms = vec![header.alg];
    v.leeway = 30;
    v.validate_exp = false;
    v.validate_nbf = false;
    v.required_spec_claims = Default::default();
    v.set_audience(&[opts.audience]);
    v.set_issuer(opts.issuer);
    let mut claims: Option<Map<String, Value>> = None;
    let mut why = "ERR_JWS_SIGNATURE_VERIFICATION_FAILED";
    for k in &keys {
        let Ok(key) = DecodingKey::from_jwk(k) else { continue };
        match jsonwebtoken::decode::<Map<String, Value>>(token, &key, &v) {
            Ok(d) => {
                claims = Some(d.claims);
                break;
            }
            Err(e) => {
                use jsonwebtoken::errors::ErrorKind;
                why = match e.kind() {
                    ErrorKind::InvalidSignature => "ERR_JWS_SIGNATURE_VERIFICATION_FAILED",
                    ErrorKind::InvalidAudience | ErrorKind::InvalidIssuer | ErrorKind::MissingRequiredClaim(_) => "ERR_JWT_CLAIM_VALIDATION_FAILED",
                    _ => "ERR_JWT_INVALID",
                };
                if !matches!(e.kind(), ErrorKind::InvalidSignature) {
                    return Err(why);
                }
            }
        }
    }
    let claims = claims.ok_or(why)?;
    // jose's claim checks, clockTolerance 30, requiredClaims sub, exp, iat
    for c in ["sub", "exp", "iat"] {
        if !claims.contains_key(c) {
            return Err("ERR_JWT_CLAIM_VALIDATION_FAILED");
        }
    }
    let now = (opts.now.map(|d| d.timestamp_millis()).unwrap_or_else(now_ms) as f64 / 1000.0).floor();
    let num = |k: &str| claims.get(k).map(|v| v.as_f64().ok_or("ERR_JWT_CLAIM_VALIDATION_FAILED")).transpose();
    if claims.get("sub").is_some_and(|s| !s.is_string()) {
        return Err("ERR_JWT_CLAIM_VALIDATION_FAILED");
    }
    num("iat")?;
    if let Some(nbf) = num("nbf")?
        && nbf > now + 30.0
    {
        return Err("ERR_JWT_CLAIM_VALIDATION_FAILED");
    }
    if let Some(exp) = num("exp")?
        && exp <= now - 30.0
    {
        return Err("ERR_JWT_EXPIRED");
    }
    Ok(claims)
}

async fn verify_id_token(p: Provider, token: &str, opts: IdOpts<'_>) -> Option<Map<String, Value>> {
    if opts.audience.is_empty() || js_len(token) > 8192 || token.split('.').count() != 3 {
        return None;
    }
    match check_id_token(p, token, &opts).await {
        Ok(payload) => payload.get("sub").and_then(Value::as_str).is_some_and(|s| !s.is_empty()).then_some(payload),
        Err(why) => {
            info!(provider = provider_name(p), why, "id token refused");
            None
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProviderPerson { pub sub: String, pub email: Option<String>, pub name: Option<String>, pub nonce: Option<String> }

/// The same one-time nonces serve Google: the page asks for one first and Google puts it in the token, so a token can't be replayed.
pub fn issue_nonce(now: Option<i64>) -> String { issue_apple_nonce(now) }
pub fn take_nonce(n: Option<&str>, now: Option<i64>) -> bool { n.is_some_and(|n| !n.is_empty() && take_apple_nonce(n, now)) }

fn verified(p: &Map<String, Value>) -> bool {
    matches!(p.get("email_verified"), Some(Value::Bool(true))) || p.get("email_verified").and_then(Value::as_str) == Some("true")
}

/// A Google ID token from Google Identity Services, checked. None when anything is off.
pub async fn verify_google(token: &str, client_id: Option<&str>, now: Option<DateTime<Utc>>) -> Option<ProviderPerson> {
    let aud = client_id.map(str::to_string).unwrap_or_else(|| config().google_client_id.clone());
    let p = verify_id_token(Provider::Google, token, IdOpts { audience: &aud, issuer: &["accounts.google.com", "https://accounts.google.com"], now }).await?;
    if !verified(&p) {
        return None;
    }
    let email = p.get("email").and_then(Value::as_str).filter(|e| e.contains('@')).map(str::to_lowercase);
    let name = clean(p.get("name"), 80);
    Some(ProviderPerson {
        sub: crate::web::server::jsv::js_string_opt(p.get("sub")),
        email,
        name: (!name.is_empty()).then_some(name),
        nonce: p.get("nonce").and_then(Value::as_str).map(str::to_string),
    })
}

static APPLE_NONCES: LazyLock<Mutex<IndexMap<String, i64>>> = LazyLock::new(|| Mutex::new(IndexMap::new()));

/// A nonce for one Sign in with Apple attempt, good for ten minutes and one use.
pub fn issue_apple_nonce(now: Option<i64>) -> String {
    let now = now.unwrap_or_else(now_ms);
    let mut g = APPLE_NONCES.lock().unwrap_or_else(|e| e.into_inner());
    g.retain(|_, exp| *exp > now);
    if g.len() > 5000 {
        g.shift_remove_index(0);
    }
    let n = b64url(&random_bytes(18));
    g.insert(n.clone(), now + 10 * 60_000);
    n
}
fn take_apple_nonce(n: &str, now: Option<i64>) -> bool {
    if n.is_empty() {
        return false;
    }
    let now = now.unwrap_or_else(now_ms);
    let exp = APPLE_NONCES.lock().unwrap_or_else(|e| e.into_inner()).shift_remove(n);
    exp.is_some_and(|e| e != 0 && e > now)
}

/// An Apple id_token, checked against the nonce we issued for it. The name comes from the page (Apple's first sign-in only).
pub async fn verify_apple(token: &str, nonce: &str, client_id: Option<&str>, now: Option<DateTime<Utc>>) -> Option<ProviderPerson> {
    let now_ms_v = now.map(|d| d.timestamp_millis());
    if !take_apple_nonce(nonce, now_ms_v) {
        return None;
    }
    let aud = client_id.map(str::to_string).unwrap_or_else(|| config().apple_client_id.clone());
    let p = verify_id_token(Provider::Apple, token, IdOpts { audience: &aud, issuer: &["https://appleid.apple.com"], now }).await?;
    match p.get("nonce").and_then(Value::as_str) {
        Some(n) if safe_equal(n, nonce) => {}
        _ => return None,
    }
    let email = p.get("email").and_then(Value::as_str);
    let relay = email.is_some_and(|e| js_re!(r"@privaterelay\.appleid\.com$", "i").test(e));
    let email = if verified(&p) && !relay { email.map(str::to_lowercase) } else { None };
    Some(ProviderPerson { sub: crate::web::server::jsv::js_string_opt(p.get("sub")), email, name: None, nonce: None })
}

/* ---------------- one-time codes by text, iMessage or email ---------------- */

/// "sms" | "imessage" | "email"
pub type CodeVia = &'static str;
pub type CodeSender = Arc<dyn Fn(String, String) -> BoxFuture<'static, Result<()>> + Send + Sync>;
static SENDERS: LazyLock<Mutex<HashMap<&'static str, CodeSender>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// Tests: catch codes instead of sending them. None goes back to the real channel.
pub fn use_code_sender(via: CodeVia, s: Option<CodeSender>) {
    let mut g = SENDERS.lock().unwrap_or_else(|e| e.into_inner());
    match s {
        Some(s) => {
            g.insert(via, s);
        }
        None => {
            g.remove(via);
        }
    }
}
fn sender(via: &str) -> Option<CodeSender> {
    SENDERS.lock().unwrap_or_else(|e| e.into_inner()).get(via).cloned()
}

async fn real_send(via: &str, to: &str, text: &str) -> Result<()> {
    if via == "sms" {
        return crate::channels::sms::send_sms(to, text, None).await;
    }
    if via == "imessage" {
        return crate::channels::imessage::send_imessage(to, text).await;
    }
    if !crate::base::email::send_email(to, "Your lifeline code", text, Default::default()).await {
        bail!("email send failed");
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct CodeMethods { pub sms: bool, pub imessage: bool, pub email: bool }
impl CodeMethods {
    fn get(&self, via: &str) -> bool {
        match via {
            "sms" => self.sms,
            "imessage" => self.imessage,
            "email" => self.email,
            _ => false,
        }
    }
}

/// Which code routes are switched on. A test sender counts as on.
pub async fn code_methods() -> CodeMethods {
    CodeMethods {
        sms: sender("sms").is_some() || crate::channels::sms::sms_provider().is_some(),
        imessage: sender("imessage").is_some() || !config().imessage_provider.is_empty(),
        email: sender("email").is_some() || crate::base::email::can_email(),
    }
}

/// E.164 for phone routes (it must come with its country code), lowercase for email. None when it can't be one.
pub fn normalise_target(via: &str, raw: Option<&Value>) -> Option<String> {
    let s0 = crate::web::server::jsv::js_string_or_empty(raw);
    let s = js_trim(&s0);
    if via == "email" {
        let e = s.to_lowercase();
        return (js_len(&e) <= 254 && js_re!(r#"^[^\s@<>()",;:]+@[^\s@<>()",;:]+\.[a-z]{2,}$"#).test(&e)).then_some(e);
    }
    if !js_re!(r"^(?:\+|00)").test(s) || js_re!(r"[^\d\s()+.-]").test(s) {
        return None;
    }
    let digits = js_re!(r"\D", "g").replace(s, "");
    let digits = js_re!(r"^00").replace(&digits, "");
    js_re!(r"^[1-9]\d{7,14}$").test(&digits).then(|| format!("+{digits}"))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Said { pub ok: bool, pub status: u16, pub text: String, pub error: Option<String>, pub target: Option<String> }
impl Said {
    fn new(ok: bool, status: u16, error: Option<&str>, text: impl Into<String>) -> Said {
        Said { ok, status, text: text.into(), error: error.map(str::to_string), target: None }
    }
}

fn sent(via: &str) -> &'static str {
    match via {
        "sms" => "If that number can get texts, a code is on its way. It works for ten minutes.",
        "imessage" => "If that number can get iMessages, a code is on its way. It works for ten minutes.",
        _ => "If that address can get email, a code is on its way. It works for ten minutes.",
    }
}
fn off(via: &str) -> &'static str {
    match via {
        "sms" => "Codes by text aren't switched on here. Try another way in.",
        "imessage" => "Codes by iMessage aren't switched on here. Try another way in.",
        _ => "Codes by email aren't switched on here. Try another way in.",
    }
}
fn shape(via: &str) -> &'static str {
    match via {
        "sms" => "That doesn't look like a number with its country code. Write it like +44 7700 900123.",
        "imessage" => "That doesn't look like a number with its country code. Write it like +1 415 555 0100.",
        "email" => "That doesn't look like an email address. Check it and try again.",
        _ => "That doesn't look right. Check it and try again.",
    }
}

/// Make and send a code. The reply is the same whether or not anyone has that number.
pub async fn start_code(db: &Db, via: &str, raw: Option<&Value>, ip: &str, now: Option<DateTime<Utc>>) -> Result<Said> {
    let now = now.unwrap_or_else(Utc::now);
    if !["sms", "imessage", "email"].contains(&via) {
        return Ok(Said::new(false, 400, Some("method"), "I don't know that way in."));
    }
    if !code_methods().await.get(via) {
        return Ok(Said::new(false, 400, Some("off"), off(via)));
    }
    let Some(target) = normalise_target(via, raw) else { return Ok(Said::new(false, 400, Some("shape"), shape(via))) };
    if !STARTS_PER_IP.hit(ip, Some(now.timestamp_millis())) {
        return Ok(Said::new(false, 429, Some("limit"), "That's a lot of codes from here in one hour. Wait a while, then try again."));
    }
    let hour_ago = now - Duration::milliseconds(3_600_000);
    // A cap for the whole server too: per-address limits lean on a header a direct caller can fake, and texts cost money.
    let all = db.one("SELECT count(*)::text AS n FROM signin_codes WHERE via=$1 AND created_at > $2", params![via, hour_ago]).await?;
    if all.and_then(|r| r.str("n")).map(|n| js_number(&n)).unwrap_or(0.0) >= if via == "email" { 120.0 } else { 40.0 } {
        return Ok(Said::new(false, 429, Some("busy"), "A lot of codes have gone out in the last hour. Try another way in, or again a little later."));
    }
    let th = hmac(&format!("t:{target}"));
    let recent = db.one("SELECT count(*)::text AS n FROM signin_codes WHERE target_hash=$1 AND created_at > $2", params![th.as_str(), hour_ago]).await?;
    if recent.and_then(|r| r.str("n")).map(|n| js_number(&n)).unwrap_or(0.0) >= 3.0 {
        return Ok(Said::new(false, 429, Some("limit"), "That's three codes in the last hour. Wait a while, then ask again."));
    }
    let code = format!("{:06}", rand::random_range(0..1_000_000u32));
    db.exec("UPDATE signin_codes SET used=true WHERE target_hash=$1 AND NOT used", params![th.as_str()]).await?;
    db.exec(
        "INSERT INTO signin_codes (via, target_hash, code_hash, expires_at, created_at) VALUES ($1,$2,$3,$4,$5)",
        params![via, th.as_str(), hmac(&format!("c:{th}:{code}")), now + Duration::milliseconds(10 * 60_000), now],
    )
    .await?;
    let text = format!("Your lifeline code is {code}, and it works for ten minutes.");
    let res = match sender(via) {
        Some(s) => s(target.clone(), text).await,
        None => real_send(via, &target, &text).await,
    };
    if let Err(e) = res {
        let msg = js_re!(r"\d{6}", "g").replace(&e.to_string(), "[code]");
        warn!(via, to = %hint(&target), err = %js_slice(&msg, 0, Some(120)), "sign-in code not sent");
    }
    Ok(Said::new(true, 200, None, sent(via)))
}

/// Check a code. On success the code is spent and the normalised number or address comes back (in `target`).
pub async fn check_code(db: &Db, via: &str, raw: Option<&Value>, code: Option<&Value>, ip: &str, now: Option<DateTime<Utc>>) -> Result<Said> {
    let now = now.unwrap_or_else(Utc::now);
    let Some(target) = normalise_target(via, raw) else { return Ok(Said::new(false, 400, Some("shape"), shape(via))) };
    if !CHECKS_PER_IP.hit(ip, Some(now.timestamp_millis())) {
        return Ok(Said::new(false, 429, Some("limit"), "That's a lot of tries from here. Wait a while, then try again."));
    }
    let digits = js_re!(r"\s", "g").replace(&crate::web::server::jsv::js_string_or_empty(code), "");
    if !js_re!(r"^\d{6}$").test(&digits) {
        return Ok(Said::new(false, 400, Some("shape"), "The code is six digits. Check it and try again."));
    }
    let th = hmac(&format!("t:{target}"));
    let row = db
        .one("SELECT id, code_hash, attempts, expires_at FROM signin_codes WHERE target_hash=$1 AND via=$2 AND NOT used ORDER BY id DESC LIMIT 1", params![th.as_str(), via])
        .await?;
    let Some(row) = row.filter(|r| r.time("expires_at").is_some_and(|t| t.timestamp_millis() > now.timestamp_millis())) else {
        return Ok(Said::new(false, 400, Some("expired"), "That code has run out, or there isn't one for this. Ask for a new one."));
    };
    let id = row.i64("id").unwrap_or_default();
    // Claim a try in the same statement that checks the count, so a burst of guesses sent at once can't all
    // read "no tries yet" before any of them is counted. Only the first five ever get compared.
    let claimed = db.one("UPDATE signin_codes SET attempts=attempts+1 WHERE id=$1 AND NOT used AND attempts < 5 RETURNING attempts", params![id]).await?;
    let Some(claimed) = claimed else {
        db.exec("UPDATE signin_codes SET used=true WHERE id=$1", params![id]).await?;
        return Ok(Said::new(false, 400, Some("expired"), "That code has had too many tries. Ask for a new one."));
    };
    if !safe_equal(&row.string("code_hash"), &hmac(&format!("c:{th}:{digits}"))) {
        let left = 5 - claimed.int("attempts");
        if left <= 0 {
            db.exec("UPDATE signin_codes SET used=true WHERE id=$1", params![id]).await?;
        }
        let tries = ["", "One try", "Two tries", "Three tries", "Four tries"];
        let text = if left > 0 {
            format!("That code didn't match. Check the six digits and try again. {} left.", tries.get(left as usize).copied().unwrap_or("undefined"))
        } else {
            "That code didn't match, and it's had too many tries. Ask for a new one.".to_string()
        };
        return Ok(Said::new(false, 400, Some("wrong"), text));
    }
    // Spend it once: of two right answers sent together, only one signs in.
    if db.one("UPDATE signin_codes SET used=true WHERE id=$1 AND NOT used RETURNING id", params![id]).await?.is_none() {
        return Ok(Said::new(false, 400, Some("expired"), "That code has already been used. Ask for a new one."));
    }
    db.exec("UPDATE signin_codes SET used=true WHERE target_hash=$1 AND NOT used", params![th.as_str()]).await?;
    let mut ok = Said::new(true, 200, None, "That's the one.");
    ok.target = Some(target);
    Ok(ok)
}

/* ---------------- who that is: sign in, create, or link ---------------- */

#[derive(Debug, Clone, PartialEq)]
pub enum WayResult {
    SignedIn { user: User, created: bool },
    Linked { user: User },
    Already { user: User },
    Taken,
    Full,
}

pub async fn has_room(db: &Db) -> Result<bool> {
    let n = db.one("SELECT count(*)::text AS n FROM users", params![]).await?;
    Ok(n.and_then(|r| r.str("n")).map(|n| js_number(&n)).unwrap_or(0.0) < config().max_users as f64)
}

/// A verified email goes on file only if the person has none yet.
async fn keep_email(db: &Db, user: &User, email: Option<&str>) -> Result<()> {
    let Some(email) = email.filter(|e| !e.is_empty()) else { return Ok(()) };
    if user.email.as_deref().is_none_or(str::is_empty) {
        db.exec("UPDATE users SET email=$2 WHERE id=$1 AND email IS NULL", params![user.id, email]).await?;
    }
    if !user.pref("emailVerified").is_string() {
        db.exec("UPDATE users SET prefs = prefs || $2::jsonb WHERE id=$1", params![user.id, P::json(&json!({ "emailVerified": email }))]).await?;
    }
    Ok(())
}

async fn add_identity(db: &Db, user_id: i64, channel: Channel, external_id: &str, label: Option<&str>) -> Result<()> {
    db.exec("INSERT INTO identities (user_id, channel, external_id, label) VALUES ($1,$2,$3,$4) ON CONFLICT (channel, external_id) DO NOTHING", params![user_id, channel.as_str(), external_id, label]).await
}

/// A checked identity on its way in (`signInOrLink`'s argument).
#[derive(Debug, Clone)]
pub struct WayIn { pub channel: Channel, pub external_id: String, pub name: Option<String>, pub email: Option<String>, pub label: Option<String>, pub current: Option<User> }

/// The person behind a checked identity. With `current` (already signed in) the identity joins that
/// account, unless it's someone else's. Without it, they're signed in, or a new person is made if there's room.
pub async fn sign_in_or_link(db: &Db, w: WayIn) -> Result<WayResult> {
    let channel = w.channel;
    let external_id = w.external_id.as_str();
    let mut owner = find_user_by_identity(db, channel, external_id).await?;
    if owner.is_none() && channel == Channel::Telegram {
        owner = db.one("SELECT * FROM users WHERE telegram_id=$1", params![js_number(external_id)]).await?.map(|r| User::from_row(&r));
    }
    // An address someone confirmed in settings counts as theirs, even before it was an identity.
    if owner.is_none() && channel == Channel::Email {
        owner = db.one("SELECT * FROM users WHERE lower(prefs->>'emailVerified') = $1 ORDER BY id LIMIT 1", params![external_id]).await?.map(|r| User::from_row(&r));
    }
    let label = w.label.as_deref();
    if let Some(current) = &w.current {
        if owner.as_ref().is_some_and(|o| o.id != current.id) {
            return Ok(WayResult::Taken);
        }
        add_identity(db, current.id, channel, external_id, label).await?;
        if channel == Channel::Telegram {
            db.exec("UPDATE users SET telegram_id=$2 WHERE id=$1 AND telegram_id IS NULL", params![current.id, js_number(external_id)]).await?;
        }
        let email = if channel == Channel::Email { Some(external_id) } else { w.email.as_deref() };
        keep_email(db, current, email).await?;
        let user = get_user_by_id(db, current.id).await?.ok_or_else(|| anyhow!("user {} is gone", current.id))?;
        return Ok(if owner.is_some() { WayResult::Already { user } } else { WayResult::Linked { user } });
    }
    if let Some(owner) = owner {
        add_identity(db, owner.id, channel, external_id, label).await?;
        keep_email(db, &owner, w.email.as_deref()).await?;
        let user = get_user_by_id(db, owner.id).await?.ok_or_else(|| anyhow!("user {} is gone", owner.id))?;
        return Ok(WayResult::SignedIn { user, created: false });
    }
    if !has_room(db).await? {
        return Ok(WayResult::Full);
    }
    let email = if channel == Channel::Email { Some(external_id.to_string()) } else { w.email.clone() };
    let mut prefs = obj! { "firstRun" => true };
    if let Some(e) = email.as_ref().filter(|e| !e.is_empty()) {
        prefs.insert("emailVerified".into(), Value::String(e.clone()));
    }
    let name = w.name.as_ref().filter(|n| !n.is_empty()).map(|n| clean(Some(&Value::String(n.clone())), 80));
    let created = ensure_user(db, channel, external_id, name.as_deref(), EnsureOpts { prefs: Some(prefs), email }).await?;
    if let Some(label) = label.filter(|l| !l.is_empty()) {
        db.exec("UPDATE identities SET label=$3 WHERE channel=$1 AND external_id=$2", params![channel.as_str(), external_id, label]).await?;
    }
    info!(user = created.id, via = channel.as_str(), "new person from the website");
    Ok(WayResult::SignedIn { user: created, created: true })
}

/// Adding Telegram through the bot: the bot makes an account the moment someone presses Start, so a
/// person who was already signed in here may find a brand-new, empty one waiting. That one (made in the
/// last fifteen minutes, nothing said, no other way in) is folded into theirs. Anything older is a real
/// account and stays separate.
pub async fn adopt_telegram(db: &Db, current: &User, bot_user_id: i64) -> Result<WayResult> {
    if bot_user_id == current.id {
        return Ok(WayResult::Already { user: current.clone() });
    }
    let Some(stub) = db.one("SELECT id, telegram_id::text, (created_at > now() - interval '15 minutes') AS fresh FROM users WHERE id=$1", params![bot_user_id]).await? else {
        return Ok(WayResult::Taken);
    };
    let stub_id = stub.i64("id").unwrap_or_default();
    let ways = db.query("SELECT channel, external_id FROM identities WHERE user_id=$1", params![stub_id]).await?;
    let tg = ways.iter().find(|w| w.string("channel") == "telegram").map(|w| w.string("external_id")).or_else(|| stub.str("telegram_id"));
    let spoke = db.one("SELECT count(*)::text AS n FROM messages WHERE user_id=$1 AND role='user'", params![stub_id]).await?;
    let only_telegram = ways.iter().all(|w| w.string("channel") == "telegram" || w.string("channel") == "web");
    let Some(tg) = tg.filter(|t| !t.is_empty()) else { return Ok(WayResult::Taken) };
    if !stub.flag("fresh") || spoke.and_then(|r| r.str("n")).map(|n| js_number(&n)).unwrap_or(0.0) > 0.0 || !only_telegram {
        return Ok(WayResult::Taken);
    }
    if db.one("SELECT 1 FROM identities WHERE user_id=$1 AND channel='telegram'", params![current.id]).await?.is_some() {
        return Ok(WayResult::Taken);
    }
    db.exec("UPDATE users SET telegram_id=NULL WHERE id=$1", params![stub_id]).await?;
    db.exec("UPDATE identities SET user_id=$2 WHERE user_id=$1 AND channel='telegram'", params![stub_id, current.id]).await?;
    add_identity(db, current.id, Channel::Telegram, &tg, None).await?;
    db.exec("UPDATE users SET telegram_id=$2 WHERE id=$1 AND telegram_id IS NULL", params![current.id, js_number(&tg)]).await?;
    let cleanup = async {
        for t in ["jobs", "sessions", "messages", "pushes", "push_subscriptions", "identities", "link_codes", "audit_log"] {
            let _ = db.exec(&format!("DELETE FROM {t} WHERE user_id=$1"), params![stub_id]).await;
        }
        db.exec("DELETE FROM users WHERE id=$1", params![stub_id]).await
    };
    if let Err(e) = cleanup.await {
        warn!(stub = stub_id, err = %e, "empty Telegram account left in place");
    }
    let user = get_user_by_id(db, current.id).await?.ok_or_else(|| anyhow!("user {} is gone", current.id))?;
    Ok(WayResult::Linked { user })
}

/* ---------------- the "Ways to sign in" list ---------------- */

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Way { pub id: i64, pub channel: String, pub label: String }

fn names(ch: &str) -> Option<&'static str> {
    match ch {
        "telegram" => Some("Telegram"),
        "google" => Some("Google"),
        "apple" => Some("Apple"),
        "sms" => Some("Text messages"),
        "imessage" => Some("iMessage"),
        "email" => Some("Email"),
        _ => None,
    }
}

pub async fn ways_of(db: &Db, user_id: i64) -> Result<Vec<Way>> {
    let ways: Vec<String> = SIGN_IN_WAYS.iter().map(|c| c.as_str().to_string()).collect();
    let rows = db.query("SELECT id, channel, external_id, label FROM identities WHERE user_id=$1 AND verified AND channel = ANY($2::text[]) ORDER BY id", params![user_id, ways]).await?;
    Ok(rows
        .iter()
        .map(|r| {
            let channel = r.string("channel");
            let label = if channel == "sms" || channel == "imessage" || channel == "email" {
                r.string("external_id")
            } else {
                match r.str("label").filter(|l| !l.is_empty()) {
                    Some(l) => l,
                    None if channel == "telegram" => "Your Telegram account".into(),
                    None => format!("Your {} account", names(&channel).unwrap_or("undefined")),
                }
            };
            Way { id: r.int("id"), channel, label }
        })
        .collect())
}

pub fn way_name(ch: &str) -> String {
    names(ch).map(str::to_string).unwrap_or_else(|| ch.to_string())
}

/// Take one way off. Never the last one, so nobody can lock themselves out. "removed" | "last" | "missing"
pub async fn remove_way(db: &Db, user: &User, identity_id: i64) -> Result<&'static str> {
    let ways = ways_of(db, user.id).await?;
    let Some(w) = ways.iter().find(|x| x.id == identity_id) else { return Ok("missing") };
    if ways.len() <= 1 {
        return Ok("last");
    }
    let Some(row) = db.one("DELETE FROM identities WHERE id=$1 AND user_id=$2 RETURNING external_id", params![identity_id, user.id]).await? else {
        return Ok("missing");
    };
    let ext = row.string("external_id");
    if w.channel == "telegram" {
        db.exec("UPDATE users SET telegram_id=NULL WHERE id=$1 AND telegram_id=$2", params![user.id, js_number(&ext)]).await?;
    }
    if w.channel == "email" && crate::web::server::jsv::js_string_or_empty(user.prefs.get("emailVerified")).to_lowercase() == ext {
        db.exec("UPDATE users SET prefs = prefs - 'emailVerified' WHERE id=$1", params![user.id]).await?;
    }
    Ok("removed")
}

/// What each sign-in method needs on the page. Ids here are public by design.
pub async fn sign_in_methods(bot_username: &str) -> Value {
    let codes = code_methods().await;
    let c = config();
    let opt = |s: &str| if s.is_empty() { Value::Null } else { Value::String(s.to_string()) };
    Value::Object(obj! {
        "telegram" => !bot_username.is_empty(),
        "google" => opt(&c.google_client_id),
        "apple" => if c.apple_client_id.is_empty() { Value::Null } else { Value::Object(obj! { "clientId" => c.apple_client_id.as_str(), "redirectUri" => opt(&c.apple_redirect_uri) }) },
        "sms" => codes.sms,
        "imessage" => codes.imessage,
        "email" => codes.email,
    })
}

/// The words for each outcome, shared by every route.
pub fn say_result(r: &WayResult, what: &str) -> Said {
    match r {
        WayResult::Full => Said::new(false, 403, Some("full"), full_message()),
        WayResult::Taken => Said::new(false, 409, Some("taken"), format!("{} already belongs to another lifeline account. I won't merge the two. Sign out and sign in with it to use that one.", cap_first(what))),
        WayResult::Already { .. } => Said::new(true, 200, None, format!("{} is already one of your ways in.", cap_first(what))),
        WayResult::Linked { .. } => Said::new(true, 200, None, format!("{} is now a way into your account.", cap_first(what))),
        WayResult::SignedIn { created, .. } => Said::new(true, 200, None, if *created { "Welcome in." } else { "Welcome back." }),
    }
}
