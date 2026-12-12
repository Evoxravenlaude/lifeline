//! Port of `lifeline-ts/src/core/webapp.ts` (42 lines of TypeScript).
//!
//! Telegram Mini App sign-in. When lifeline's website opens inside Telegram (the "Open the app" button),
//! Telegram hands the page a signed `initData` string. We check its signature with the bot token, as
//! Telegram describes at https://core.telegram.org/bots/webapps#validating-data-received-via-the-mini-app,
//! and sign the person in without any login step.
#![allow(unused_imports)]

use crate::prelude::*;
use crate::web::server::jsv::safe_eq_bytes;
use hmac::{Hmac, Mac};
use sha2::Sha256;

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    // Sessions made inside Telegram's app are marked: they can use lifeline, but not add or remove ways to sign in.
    crate::base::plugins::add_schema("ALTER TABLE sessions ADD COLUMN IF NOT EXISTS tab_only BOOLEAN NOT NULL DEFAULT false");
}

/// The `user` in initData, as Telegram sent it.
#[derive(Debug, Clone, PartialEq)]
pub struct WebAppUser { pub id: i64, pub first_name: Option<Value>, pub last_name: Option<Value>, pub username: Option<Value> }

fn hmac256(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut m = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("hmac key");
    m.update(data);
    m.finalize().into_bytes().to_vec()
}

/// JS `<` on strings: UTF-16 code unit order.
fn js_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// The Telegram user in `initData`, or None when the signature is wrong, it's older than `max_age_sec`, or it has no user.
/// `verifyInitData(initData, botToken, nowMs = Date.now(), maxAgeSec = 86_400)`
pub fn verify_init_data(init_data: &str, bot_token: &str, now_ms: Option<i64>, max_age_sec: Option<f64>) -> Option<WebAppUser> {
    let now = now_ms.unwrap_or_else(crate::js::now_ms) as f64;
    let max_age = max_age_sec.unwrap_or(86_400.0);
    if init_data.is_empty() || bot_token.is_empty() || js_len(init_data) > 4096 {
        return None;
    }
    let mut params: Vec<(String, String)> = url::form_urlencoded::parse(init_data.as_bytes()).into_owned().collect();
    let hash = params.iter().find(|(k, _)| k == "hash").map(|(_, v)| v.clone())?;
    if !js_re!(r"^[0-9a-f]{64}$", "i").test(&hash) {
        return None;
    }
    params.retain(|(k, _)| k != "hash");
    let mut sorted = params.clone();
    sorted.sort_by(|(a, _), (b, _)| js_cmp(a, b));
    let check = sorted.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("\n");
    let secret = hmac256(b"WebAppData", bot_token.as_bytes());
    let expected = hmac256(&secret, check.as_bytes());
    let given = hex::decode(&hash).ok()?;
    if given.len() != expected.len() || !safe_eq_bytes(&given, &expected) {
        return None;
    }
    let get = |k: &str| params.iter().find(|(x, _)| x == k).map(|(_, v)| v.clone());
    let at = get("auth_date").map(|s| js_number(&s)).unwrap_or(0.0);
    if !at.is_finite() || now / 1000.0 - at > max_age || at - now / 1000.0 > 300.0 {
        return None;
    }
    let user: Value = serde_json::from_str(&get("user").unwrap_or_else(|| "null".into())).ok()?;
    let o = user.as_object()?;
    let id = o.get("id").and_then(Value::as_f64).filter(|f| f.fract() == 0.0 && *f > 0.0)?;
    Some(WebAppUser { id: id as i64, first_name: o.get("first_name").cloned(), last_name: o.get("last_name").cloned(), username: o.get("username").cloned() })
}

/// Build a signed initData string (for tests, and nothing else).
pub fn sign_init_data(fields: &[(&str, &str)], bot_token: &str) -> String {
    let mut sorted: Vec<&(&str, &str)> = fields.iter().collect();
    sorted.sort_by(|a, b| js_cmp(a.0, b.0));
    let check = sorted.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("\n");
    let secret = hmac256(b"WebAppData", bot_token.as_bytes());
    let hash = hex::encode(hmac256(&secret, check.as_bytes()));
    let mut s = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in fields {
        s.append_pair(k, v);
    }
    s.append_pair("hash", &hash);
    s.finish()
}
