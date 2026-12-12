//! Port of `lifeline-ts/src/channels/sms.ts` (231 lines of TypeScript).
//!
//! SMS. Three routes, one behaviour:
//!
//!  twilio   Twilio number. Inbound: form-encoded webhook to /webhooks/twilio (signature-verified),
//!           reply in the TwiML response. Outbound: Twilio REST.
//!  httpsms  An Android phone with a local SIM running httpSMS (open source). Inbound: JSON
//!           CloudEvent to /webhooks/sms/httpsms, signed as an HS256 JWT in the Authorization
//!           header with the webhook's signing key. Outbound: POST /v1/messages/send.
//!  textbee  An Android phone running TextBee (open source). Inbound: JSON to /webhooks/sms/textbee
//!           with X-Signature = hex HMAC-SHA256 of the body. Outbound: POST /gateway/send-sms.
//!
//! Docs used (Oct 2026):
//!  https://docs.httpsms.com/webhooks/introduction   (JWT HS256 Authorization header, X-Event-Type)
//!  https://docs.httpsms.com/webhooks/events         (message.phone.received: data.contact, data.owner, data.content)
//!  https://github.com/caronc/apprise/wiki/Notify_httpsms (send endpoint and x-api-key)
//!  https://textbee.dev/quickstart                   (send-sms endpoint, x-api-key, recipients/message)
//!  https://textbee.dev/blog/receive-sms-webhook-android-gateway (MESSAGE_RECEIVED payload, X-Signature)
//!
//! Buttons are rendered as "1) Confirm  2) Cancel" and the person replies with the number.
//! A phone links to an account by texting "link <code>" (code from Telegram or the web app);
//! unknown numbers get one instruction and nothing else.
#![allow(unused_imports)]

use crate::base::dispatch::register_sender;
use crate::base::handler::{buttons_as_text, find_user_by_identity, handle_callback, handle_message, redeem_link_code, MsgOpts};
use crate::base::plugins::plugin_text_reply_handlers;
use crate::prelude::*;
use crate::web::server::jsv::{b64_lenient, b64url, js_stringify, safe_eq_bytes};
use hmac::{Hmac, Mac};
use indexmap::IndexMap;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

/// phone, Apple ID or email → buttons of the last message we sent it
static LAST_BUTTONS: LazyLock<Mutex<IndexMap<String, Vec<Button>>>> = LazyLock::new(|| Mutex::new(IndexMap::new()));

/// Every text channel records what its last message offered, so "1" means what the person was looking at.
pub fn remember_buttons(to: &str, buttons: Option<&[Button]>) {
    let mut g = LAST_BUTTONS.lock().unwrap_or_else(|e| e.into_inner());
    g.insert(to.to_string(), buttons.map(<[Button]>::to_vec).unwrap_or_default());
    if g.len() > 2000 {
        g.shift_remove_index(0);
    }
}

/// The live SMS route: SMS_PROVIDER if set and configured, else whichever is configured.
/// "twilio" | "httpsms" | "textbee"
pub fn sms_provider() -> Option<&'static str> {
    let c = config();
    let twilio = !c.twilio_sid.is_empty() && !c.twilio_token.is_empty() && !c.twilio_from.is_empty();
    let gateway = !c.sms_gateway_key.is_empty();
    match c.sms_provider.as_str() {
        "twilio" => return twilio.then_some("twilio"),
        "httpsms" => return gateway.then_some("httpsms"),
        "textbee" => return gateway.then_some("textbee"),
        _ => {}
    }
    if twilio {
        return Some("twilio");
    }
    if gateway {
        return Some("httpsms");
    }
    None
}

/// E.164 for numbers gateways report in local form: 0801 234 5678 → +2348012345678. Already-international numbers pass through.
/// `normalisePhone(raw, country = config.smsDefaultCountry)`
pub fn normalise_phone(raw: &str, country: Option<&str>) -> String {
    let country = country.unwrap_or(&config().sms_default_country);
    let s = js_trim(raw);
    if s.is_empty() {
        return s.to_string();
    }
    let plus = s.starts_with('+');
    let digits = js_re!(r"\D", "g").replace(s, "");
    if plus {
        return format!("+{digits}");
    }
    if let Some(rest) = digits.strip_prefix("00") {
        return format!("+{rest}");
    }
    if !country.is_empty() && digits.starts_with(country) && digits.len() > country.len() + 7 {
        return format!("+{digits}");
    }
    if digits.starts_with('0') && !country.is_empty() {
        return format!("+{country}{}", &digits[1..]);
    }
    format!("+{digits}")
}

pub async fn send_sms(to: &str, body: &str, via: Option<&str>) -> Result<()> {
    let p: &str = match via {
        Some(v) => v,
        None => match sms_provider() {
            Some(v) => v,
            None => bail!("sms not configured"),
        },
    };
    let c = config();
    let text = js_slice(body, 0, Some(1500));
    let http = crate::base::http::client();
    if p == "twilio" {
        use base64::Engine;
        let auth = base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", c.twilio_sid, c.twilio_token));
        let form = url::form_urlencoded::Serializer::new(String::new()).append_pair("To", to).append_pair("From", &c.twilio_from).append_pair("Body", &text).finish();
        let r = http
            .post(format!("https://api.twilio.com/2010-04-01/Accounts/{}/Messages.json", c.twilio_sid))
            .header("authorization", format!("Basic {auth}"))
            .header("content-type", "application/x-www-form-urlencoded")
            .body(form)
            .send()
            .await?;
        if !r.status().is_success() {
            bail!("twilio {}", r.status().as_u16());
        }
        return Ok(());
    }
    if p == "httpsms" {
        let r = http
            .post("https://api.httpsms.com/v1/messages/send")
            .header("x-api-key", &c.sms_gateway_key)
            .header("content-type", "application/json")
            .header("accept", "application/json")
            .body(js_stringify(&json!({ "from": normalise_phone(&c.sms_gateway_from, None), "to": to, "content": text })))
            .timeout(std::time::Duration::from_millis(15_000))
            .send()
            .await?;
        if !r.status().is_success() {
            let status = r.status().as_u16();
            bail!("httpsms {status}: {}", js_slice(&r.text().await.unwrap_or_default(), 0, Some(200)));
        }
        return Ok(());
    }
    let mut payload = obj! { "recipients" => vec![to.to_string()], "message" => text };
    if !c.sms_gateway_from.is_empty() {
        payload.insert("deviceId".into(), Value::String(c.sms_gateway_from.clone()));
    }
    let r = http
        .post("https://api.textbee.dev/api/v1/gateway/send-sms")
        .header("x-api-key", &c.sms_gateway_key)
        .header("content-type", "application/json")
        .body(js_stringify(&Value::Object(payload)))
        .timeout(std::time::Duration::from_millis(15_000))
        .send()
        .await?;
    if !r.status().is_success() {
        let status = r.status().as_u16();
        bail!("textbee {status}: {}", js_slice(&r.text().await.unwrap_or_default(), 0, Some(200)));
    }
    Ok(())
}

pub fn register_sms() {
    if sms_provider().is_none() {
        return;
    }
    register_sender(Channel::Sms, |phone, reply| async move {
        remember_buttons(&phone, reply.att.buttons.as_deref());
        send_sms(&phone, &buttons_as_text(&reply), None).await
    });
}

/// JS `<` on strings: UTF-16 code unit order.
fn js_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// Twilio request signature: HMAC-SHA1 of URL + sorted POST params, base64.
pub fn verify_twilio(url: &str, params: &IndexMap<String, String>, signature: &str) -> bool {
    let token = &config().twilio_token;
    if token.is_empty() {
        return false;
    }
    let mut keys: Vec<&String> = params.keys().collect();
    keys.sort_by(|a, b| js_cmp(a, b));
    let data = url.to_string() + &keys.iter().map(|k| format!("{k}{}", params[k.as_str()])).collect::<String>();
    let mut m = <Hmac<sha1::Sha1> as Mac>::new_from_slice(token.as_bytes()).expect("hmac key");
    m.update(data.as_bytes());
    use base64::Engine;
    let expected = base64::engine::general_purpose::STANDARD.encode(m.finalize().into_bytes());
    expected == signature
}

fn safe_eq(a: &str, b: &str) -> bool {
    safe_eq_bytes(a.as_bytes(), b.as_bytes())
}
fn hmac256(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut m = <Hmac<sha2::Sha256> as Mac>::new_from_slice(key).expect("hmac key");
    m.update(data);
    m.finalize().into_bytes().to_vec()
}

/// httpSMS: "Authorization: Bearer <JWT>" signed HS256 with the webhook signing key. Checks alg, signature, exp and nbf.
/// `verifyHttpSmsJwt(authorization, secret = config.smsWebhookSecret, now = Date.now())`
pub fn verify_http_sms_jwt(authorization: &str, secret: Option<&str>, now: Option<i64>) -> bool {
    let secret = secret.unwrap_or(&config().sms_webhook_secret);
    let now = now.unwrap_or_else(now_ms);
    if secret.is_empty() {
        return false;
    }
    let token = js_re!(r"^Bearer\s+", "i").replace(authorization, "");
    let token = js_trim(&token);
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return false;
    }
    let parse = |s: &str| serde_json::from_str::<Value>(&String::from_utf8_lossy(&b64_lenient(s)));
    let (Ok(header), Ok(claims)) = (parse(parts[0]), parse(parts[1])) else { return false };
    if header.get("alg").and_then(Value::as_str) != Some("HS256") {
        return false;
    }
    let expected = b64url(&hmac256(secret.as_bytes(), format!("{}.{}", parts[0], parts[1]).as_bytes()));
    if !safe_eq(&expected, parts[2]) {
        return false;
    }
    let sec = (now as f64 / 1000.0).floor();
    if let Some(exp) = claims.get("exp").and_then(Value::as_f64)
        && sec > exp + 60.0
    {
        return false;
    }
    if let Some(nbf) = claims.get("nbf").and_then(Value::as_f64)
        && sec + 60.0 < nbf
    {
        return false;
    }
    true
}

/// TextBee: X-Signature is a hex HMAC-SHA256 of the JSON body. We check the raw bytes and, failing that, the compact re-serialisation.
pub fn verify_text_bee(raw_body: &str, signature: &str, secret: Option<&str>) -> bool {
    let secret = secret.unwrap_or(&config().sms_webhook_secret);
    if secret.is_empty() || signature.is_empty() {
        return false;
    }
    let sig = js_re!(r"^sha256=", "i").replace(signature, "");
    let sig = js_trim(&sig).to_lowercase();
    let mut candidates = vec![raw_body.to_string()];
    if let Ok(v) = serde_json::from_str::<Value>(raw_body) {
        candidates.push(js_stringify(&v));
    }
    candidates.iter().any(|body| safe_eq(&hex::encode(hmac256(secret.as_bytes(), body.as_bytes())), &sig))
}

#[derive(Debug, Clone, PartialEq)]
pub struct InboundSms { pub from: String, pub text: String, pub own: bool }

/// Pull sender and text out of a gateway webhook body. Returns None for events that aren't incoming texts.
pub fn parse_gateway_inbound(provider: &str, body: &Value, event_header: &str) -> Option<InboundSms> {
    let c = config();
    let own = if c.sms_gateway_from.is_empty() { String::new() } else { normalise_phone(&c.sms_gateway_from, None) };
    let field = |v: &Value, k: &str| v.get(k).filter(|x| !x.is_null()).cloned();
    if provider == "httpsms" {
        let ty = field(body, "type").unwrap_or_else(|| Value::String(event_header.to_string()));
        if ty.as_str() != Some("message.phone.received") {
            return None;
        }
        let d = field(body, "data").unwrap_or_else(|| json!({}));
        let contact = d.get("contact").filter(|x| truthy(x))?;
        let content = d.get("content").and_then(Value::as_str)?;
        let from = normalise_phone(&crate::web::server::jsv::js_string(contact), None);
        let own_hit = !own.is_empty() && from == own;
        return Some(InboundSms { from, text: content.to_string(), own: own_hit });
    }
    let event = field(body, "webhookEvent").unwrap_or_else(|| Value::String(event_header.to_string()));
    if truthy(&event) && event.as_str() != Some("MESSAGE_RECEIVED") {
        return None;
    }
    let sender = body.get("sender").filter(|x| truthy(x))?;
    let message = body.get("message").and_then(Value::as_str)?;
    let from = normalise_phone(&crate::web::server::jsv::js_string(sender), None);
    let own_hit = !own.is_empty() && own.starts_with('+') && from == own;
    Some(InboundSms { from, text: message.to_string(), own: own_hit })
}

/*
 * Wrong link codes by text, iMessage or email: five per sender an hour, sixty across everyone, like /auth/link on the
 * web. A sender with their own mail domain could otherwise try codes cheaply until one lands on someone's account.
 */
static MISSES: LazyLock<Mutex<HashMap<String, Vec<i64>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
const HOUR: i64 = 3_600_000;
fn too_many_misses(from: &str, now: i64) -> bool {
    let g = MISSES.lock().unwrap_or_else(|e| e.into_inner());
    let recent = |k: &str| g.get(k).map(|l| l.iter().filter(|t| now - **t < HOUR).count()).unwrap_or(0);
    recent(from) >= 5 || recent("*") >= 60
}
fn missed(from: &str, now: i64) {
    let mut g = MISSES.lock().unwrap_or_else(|e| e.into_inner());
    for k in [from, "*"] {
        let mut l: Vec<i64> = g.get(k).map(|l| l.iter().copied().filter(|t| now - t < HOUR).collect()).unwrap_or_default();
        l.push(now);
        g.insert(k.to_string(), l);
    }
}
/// Tests: forget the link-code misses (`_linkMisses`).
pub fn clear_link_misses() {
    MISSES.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// Shared by SMS and iMessage: text in → reply text out. `channel`: Sms | Imessage | Email.
pub async fn handle_text_channel(db: &Db, channel: Channel, from: &str, text: &str, forwarded: bool) -> Result<String> {
    let t = js_trim(text).to_string();
    for h in plugin_text_reply_handlers() {
        let said = h(db.clone(), channel.as_str().to_string(), from.to_string(), t.clone()).await.ok().flatten();
        if let Some(said) = said.filter(|s| !s.is_empty()) {
            return Ok(said);
        }
    }
    let link = js_re!(r"^link\s+([a-z0-9]{6})\b", "i").exec(&t);
    let user = find_user_by_identity(db, channel, from).await?;
    let email = channel == Channel::Email;
    let thing = if email { "address" } else { "number" };
    let verb = if email { "email" } else { "text" };
    if let Some(link) = link {
        let now = now_ms();
        if too_many_misses(from, now) {
            return Ok("Too many codes that didn't work. Wait an hour, then get a fresh one: say \"link\" on Telegram or the web app.".into());
        }
        let u = redeem_link_code(db, link.str(1), channel, from).await?;
        if u.is_none() {
            missed(from, now);
        }
        return Ok(match u {
            Some(u) => format!(
                "Linked. This is the same me{}: {verb} me here like you would on Telegram, and reply 1 or 2 where I'd show buttons.{}",
                u.name.as_deref().filter(|n| !n.is_empty()).map(|n| format!(", {}", n.split(' ').next().unwrap_or(""))).unwrap_or_default(),
                if email { " You can forward me emails too, and I'll pull out what matters." } else { "" }
            ),
            None => "That code didn't work; it may have expired, they last fifteen minutes. Say \"link\" on Telegram or the web app for a fresh one.".into(),
        });
    }
    // Strangers get silence unless they're clearly trying to reach lifeline. The relay may sit on someone's own
    // phone or Mac, and their friends shouldn't get bot replies.
    let reaching = if email { js_re!(r"^\s*link\b|\blifeline\b", "i").test(&t) } else { js_re!(r"\b(?:lifeline|link)\b", "i").test(&t) };
    let Some(user) = user else {
        if !reaching {
            return Ok(String::new());
        }
        return Ok(format!("This {thing} isn't linked to anyone yet. Say \"link\" to me on Telegram or the web app, then {verb} me \"link\" and the code you get."));
    };
    let buttons = LAST_BUTTONS.lock().unwrap_or_else(|e| e.into_inner()).get(from).cloned().unwrap_or_default();
    let n: usize = if js_re!(r"^\d$").test(&t) { t.parse().unwrap_or(0) } else { 0 };
    let reply = if n > 0 && buttons.get(n - 1).is_some() {
        handle_callback(db, &user, &buttons[n - 1].data, Utc::now()).await?
    } else if n > 0 {
        Reply { text: "Those numbers were for an earlier message. Say what you'd like in words, or \"yes\" or \"no\" for anything waiting.".into(), ..Default::default() }
    } else {
        let mut opts = MsgOpts::new(channel);
        opts.forwarded = forwarded;
        handle_message(db, &user, &t, opts).await?
    };
    let kept: Option<Vec<Button>> = reply.att.buttons.as_ref().map(|b| b.iter().filter(|b| !b.data.starts_with("url:") && !b.data.starts_with("webapp:")).cloned().collect());
    remember_buttons(from, kept.as_deref());
    Ok(buttons_as_text(&reply))
}

/// The gateway webhook's answer: an HTTP status and a JSON body.
#[derive(Debug, Clone, PartialEq)]
pub struct HookAnswer { pub status: u16, pub body: Value }
fn answer(status: u16, body: Value) -> HookAnswer {
    HookAnswer { status, body }
}

/// A gateway webhook end to end: verify, parse, answer through the gateway.
/// Returns the HTTP status to send back. The reply goes out by API, not in the response.
/// `headers`: authorization, x-signature, x-event-type.
pub async fn handle_gateway_webhook(db: &Db, provider: &str, raw_body: &str, headers: &HashMap<&str, Option<String>>) -> Result<HookAnswer> {
    let h = |k: &str| headers.get(k).cloned().flatten().unwrap_or_default();
    if provider != "httpsms" && provider != "textbee" {
        return Ok(answer(404, json!({ "error": "unknown provider" })));
    }
    let ok = if provider == "httpsms" { verify_http_sms_jwt(&h("authorization"), None, None) } else { verify_text_bee(raw_body, &h("x-signature"), None) };
    if !ok {
        return Ok(answer(403, json!({ "error": "bad signature" })));
    }
    let Ok(body) = serde_json::from_str::<Value>(raw_body) else { return Ok(answer(400, json!({ "error": "not json" }))) };
    let Some(msg) = parse_gateway_inbound(provider, &body, &h("x-event-type")) else { return Ok(answer(200, json!({ "ignored": true }))) };
    if msg.own {
        return Ok(answer(200, json!({ "ignored": "own number" })));
    }
    let reply = handle_text_channel(db, Channel::Sms, &msg.from, &msg.text, false).await?;
    if reply.is_empty() {
        return Ok(answer(200, json!({ "ignored": "not linked" })));
    }
    if let Err(e) = send_sms(&msg.from, &reply, Some(provider)).await {
        warn!(err = %e, provider, "sms reply failed");
    }
    Ok(answer(200, json!({ "ok": true })))
}
