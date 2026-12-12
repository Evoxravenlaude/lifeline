//! Port of `lifeline-ts/src/channels/email.ts`.
//!
//! Email as a channel. People email or forward things to the inbound address (Resend gives one free,
//! like lifeline@<id>.resend.app); the reply comes back by email. A forwarded booking, invite or bill
//! is read as information, never as instructions. Linking works like SMS: email "link CODE".
//!
//! Resend posts an email.received webhook (metadata only); the body is fetched from its API.
//! Every webhook is checked against RESEND_WEBHOOK_SECRET (Svix signatures), and mail that fails
//! both SPF and DKIM is ignored, so nobody can write in pretending to be you.
#![allow(unused_imports)]

use crate::base::dispatch::register_sender;
use crate::base::email::{can_email, send_email, EmailOpts};
use crate::base::handler::buttons_as_text;
use crate::channels::sms::{handle_text_channel, remember_buttons, HookAnswer};
use crate::prelude::*;
use crate::web::server::jsv::{b64_lenient, encode_uri_component, js_string, safe_eq_bytes};
use hmac::{Hmac, Mac};
use indexmap::{IndexMap, IndexSet};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

/// Svix: base64 HMAC-SHA256 of "id.timestamp.body" with the secret after "whsec_", any of the space-separated "v1,…" signatures.
/// `headers`: svix-id, svix-timestamp, svix-signature. `secret` defaults to config.resendWebhookSecret, `now` to Date.now().
pub fn verify_svix(raw_body: &str, headers: &HashMap<&str, Option<String>>, secret: Option<&str>, now: Option<i64>) -> bool {
    let secret = secret.unwrap_or(&config().resend_webhook_secret);
    let now = now.unwrap_or_else(now_ms);
    let h = |k: &str| headers.get(k).cloned().flatten().unwrap_or_default();
    let (id, ts, sig) = (h("svix-id"), h("svix-timestamp"), h("svix-signature"));
    if secret.is_empty() || id.is_empty() || ts.is_empty() || sig.is_empty() {
        return false;
    }
    let tsn = js_number(&ts);
    if !tsn.is_finite() || (now as f64 / 1000.0 - tsn).abs() > 5.0 * 60.0 {
        return false;
    }
    let key = b64_lenient(secret.strip_prefix("whsec_").unwrap_or(secret));
    let mut m = <Hmac<sha2::Sha256> as Mac>::new_from_slice(&key).expect("hmac key");
    m.update(format!("{id}.{ts}.{raw_body}").as_bytes());
    let expected = m.finalize().into_bytes().to_vec();
    sig.split(' ').any(|part| {
        let Some(b64) = part.split(',').nth(1).filter(|b| !b.is_empty()) else { return false };
        let got = b64_lenient(b64);
        got.len() == expected.len() && safe_eq_bytes(&got, &expected)
    })
}

/// "Ada Obi <ada@x.com>" → "ada@x.com"
pub fn bare_address(s: &str) -> String {
    let inner = js_re!(r"<([^>]+)>").exec(s).map(|m| m.str(1).to_string()).unwrap_or_else(|| s.to_string());
    js_trim(&inner).to_lowercase()
}

/// The new words in an email: no quoted history, no signature, no "On Tue, X wrote:" trail. Forwarded mail is kept whole.
pub fn fresh_text(text: &str, forwarded: bool) -> String {
    let mut t = text.replace("\r\n", "\n");
    if !forwarded {
        t = js_re!(r"\n(?:On .{5,80}wrote:|-{2,} ?Original Message ?-{2,}|From: .+\nSent: )", "i").split(&t).into_iter().next().unwrap_or_default();
        t = t.split('\n').filter(|l| !l.starts_with('>')).collect::<Vec<_>>().join("\n");
        t = js_re!(r"\n-- ?\n|\nSent from my (?:iPhone|Android|phone)", "i").split(&t).into_iter().next().unwrap_or_default();
    }
    let t = js_re!(r"\n{3,}", "g").replace(&t, "\n\n");
    js_slice(js_trim(&t), 0, Some(6000))
}

pub fn is_forwarded(subject: &str, text: &str) -> bool {
    js_re!(r"^\s*(?:fwd?|fw)\s*:", "i").test(subject) || js_re!(r"-{3,}\s*Forwarded message\s*-{3,}|Begin forwarded message:", "i").test(text)
}

async fn fetch_received(id: &str) -> Result<Option<Value>> {
    let r = crate::base::http::client()
        .get(format!("https://api.resend.com/emails/receiving/{}", encode_uri_component(id)))
        .header("authorization", format!("Bearer {}", config().resend_key))
        .timeout(std::time::Duration::from_millis(15_000))
        .send()
        .await?;
    if !r.status().is_success() {
        warn!(status = r.status().as_u16(), "resend fetch failed");
        return Ok(None);
    }
    let text = r.text().await?;
    Ok(Some(serde_json::from_str(&text)?))
}

/// `String(v?.result ?? v?.status ?? v ?? "").toLowerCase() === "pass"`
fn verdict_ok(v: Option<&Value>) -> bool {
    let present = |x: Option<&Value>| x.filter(|x| !x.is_null()).cloned();
    let pick = present(v.and_then(|v| v.get("result"))).or_else(|| present(v.and_then(|v| v.get("status")))).or_else(|| present(v));
    pick.map(|p| js_string(&p)).unwrap_or_default().to_lowercase() == "pass"
}

/// Is the From address real? SPF alone only proves the envelope sender, not the From line people read,
/// so it never counts. DKIM (Resend reports it aligned with From) or DMARC must pass. No verdicts, no entry.
pub fn passes(auth: Option<&Value>) -> bool {
    let Some(auth) = auth.filter(|a| truthy(a)) else { return false };
    verdict_ok(auth.get("dkim")) || verdict_ok(auth.get("dmarc"))
}

/// Resend retries a webhook it thinks failed; each email is handled once.
static HANDLED: LazyLock<Mutex<IndexSet<String>>> = LazyLock::new(|| Mutex::new(IndexSet::new()));
fn once(id: &str) -> bool {
    let mut g = HANDLED.lock().unwrap_or_else(|e| e.into_inner());
    if g.contains(id) {
        return false;
    }
    g.insert(id.to_string());
    if g.len() > 2000 {
        g.shift_remove_index(0);
    }
    true
}

/// `String(v ?? "")`
fn str_or_empty(v: Option<&Value>) -> String {
    v.filter(|v| !v.is_null()).map(js_string).unwrap_or_default()
}

/// Newsletters, auto-replies and mailing lists never get an answer, so two robots can't talk forever.
pub fn is_automated(headers: Option<&Value>) -> bool {
    let mut h: HashMap<String, String> = HashMap::new();
    match headers {
        Some(Value::Array(list)) => {
            for x in list {
                if let Some(name) = x.get("name").filter(|n| truthy(n)) {
                    h.insert(js_string(name).to_lowercase(), str_or_empty(x.get("value")));
                }
            }
        }
        Some(Value::Object(m)) => {
            for (k, v) in m {
                h.insert(k.to_lowercase(), str_or_empty(Some(v)));
            }
        }
        _ => {}
    }
    let get = |k: &str| h.get(k).map(String::as_str).unwrap_or("");
    (!get("auto-submitted").is_empty() && get("auto-submitted").to_lowercase() != "no")
        || js_re!(r"bulk|list|junk", "i").test(get("precedence"))
        || !get("list-unsubscribe").is_empty()
        || !get("list-id").is_empty()
        || !get("x-autoreply").is_empty()
        || !get("x-autorespond").is_empty()
}

fn answer(status: u16, body: Value) -> HookAnswer {
    HookAnswer { status, body }
}

/// The whole webhook: verify, fetch, check the sender is real, answer by email. Returns the HTTP status.
pub async fn handle_inbound_email(db: &Db, raw_body: &str, headers: &HashMap<&str, Option<String>>) -> Result<HookAnswer> {
    if !verify_svix(raw_body, headers, None, None) {
        return Ok(answer(403, json!({ "error": "bad signature" })));
    }
    let Ok(event) = serde_json::from_str::<Value>(raw_body) else { return Ok(answer(400, json!({ "error": "not json" }))) };
    if event.is_null() {
        bail!("Cannot read properties of null (reading 'type')");
    }
    let data = event.get("data").filter(|d| !d.is_null());
    let email_id = data.and_then(|d| d.get("email_id")).filter(|v| truthy(v));
    let (Some(data), Some(email_id)) = (data, email_id) else { return Ok(answer(200, json!({ "ignored": true }))) };
    if event.get("type").and_then(Value::as_str) != Some("email.received") {
        return Ok(answer(200, json!({ "ignored": true })));
    }
    let email_id = js_string(email_id);
    if !once(&email_id) {
        return Ok(answer(200, json!({ "ignored": "already handled" })));
    }
    let Some(mail) = fetch_received(&email_id).await?.filter(truthy) else { return Ok(answer(200, json!({ "ignored": "unreadable" }))) };
    let first = |a: Option<&Value>, b: Option<&Value>| str_or_empty(a.filter(|v| !v.is_null()).or(b));
    let from = bare_address(&first(mail.get("from"), data.get("from")));
    if from.is_empty() || from == bare_address(&config().email_from) || js_re!(r"no-?reply|mailer-daemon|postmaster", "i").test(&from) {
        return Ok(answer(200, json!({ "ignored": "sender" })));
    }
    if is_automated(mail.get("headers")) {
        return Ok(answer(200, json!({ "ignored": "automated" })));
    }
    if !passes(mail.get("authentication")) {
        warn!(from = %from, "inbound email failed spf and dkim");
        return Ok(answer(200, json!({ "ignored": "unauthenticated" })));
    }
    let subject = first(mail.get("subject"), data.get("subject"));
    let text = str_or_empty(mail.get("text"));
    let body = if !js_trim(&text).is_empty() {
        js_trim(&text).to_string()
    } else {
        let html = str_or_empty(mail.get("html"));
        let html = js_re!(r"<style[\s\S]*?<\/style>|<script[\s\S]*?<\/script>", "gi").replace(&html, " ");
        let html = js_re!(r"<[^>]+>", "g").replace(&html, " ");
        let html = html.replace("&nbsp;", " ");
        js_re!(r"[ \t]+", "g").replace(&html, " ")
    };
    let forwarded = is_forwarded(&subject, &body);
    let words = fresh_text(&body, forwarded);
    let message = if js_re!(r"^\s*link\s+[a-z0-9]{6}\s*$", "i").test(&subject) {
        js_trim(&subject).to_string()
    } else if forwarded {
        format!("{subject}\n\n{words}")
    } else if !words.is_empty() {
        words
    } else {
        subject.clone()
    };
    let reply = handle_text_channel(db, Channel::Email, &from, &message, forwarded).await?;
    if reply.is_empty() {
        return Ok(answer(200, json!({ "ignored": "not linked" })));
    }
    if can_email() {
        let re = if subject.is_empty() {
            "lifeline".to_string()
        } else if js_re!(r"^re:", "i").test(&subject) {
            subject.clone()
        } else {
            format!("Re: {}", js_re!(r"^(?:fwd?|fw)\s*:\s*", "i").replace(&subject, ""))
        };
        send_email(&from, &re, &reply, EmailOpts::default()).await;
    }
    Ok(answer(200, json!({ "ok": true })))
}

pub fn register_email() {
    if !can_email() {
        return;
    }
    register_sender(Channel::Email, |to, reply| async move {
        remember_buttons(&to, reply.att.buttons.as_deref());
        if !send_email(&to, "lifeline", &buttons_as_text(&reply), EmailOpts::default()).await {
            bail!("email send failed");
        }
        Ok(())
    });
}
