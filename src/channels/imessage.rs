//! Port of `lifeline-ts/src/channels/imessage.ts` (50 lines of TypeScript).
//!
//! iMessage. Apple has no public API, so this goes through one of two relays:
//!  - BlueBubbles: self-hosted on any Mac you own (free). Server posts
//!    webhooks to /webhooks/imessage; we send via its REST API.
//!  - Sendblue: hosted, paid per message, same webhook shape mapped here.
//!
//! Identity = the sender's handle (phone or Apple ID email). Linking works
//! exactly like SMS: "link <code>".
#![allow(unused_imports)]

use crate::base::dispatch::register_sender;
use crate::base::handler::buttons_as_text;
use crate::channels::sms::remember_buttons;
use crate::prelude::*;
use crate::web::server::jsv::{encode_uri_component, js_stringify};

pub async fn send_imessage(to: &str, text: &str) -> Result<()> {
    let c = config();
    let http = crate::base::http::client();
    if c.imessage_provider == "bluebubbles" {
        let pw = encode_uri_component(&c.bluebubbles_password);
        let body = json!({ "chatGuid": format!("iMessage;-;{to}"), "message": text, "method": c.bluebubbles_method, "tempGuid": format!("lifeline-{}", now_ms()) });
        let r = http
            .post(format!("{}/api/v1/message/text?password={pw}", c.bluebubbles_url))
            .header("content-type", "application/json")
            .body(js_stringify(&body))
            .send()
            .await?;
        if !r.status().is_success() {
            bail!("bluebubbles {}", r.status().as_u16());
        }
        return Ok(());
    }
    if c.imessage_provider == "sendblue" {
        let r = http
            .post("https://api.sendblue.co/api/send-message")
            .header("content-type", "application/json")
            .header("sb-api-key-id", &c.sendblue_key)
            .header("sb-api-secret-key", &c.sendblue_secret)
            .body(js_stringify(&json!({ "number": to, "content": text })))
            .send()
            .await?;
        if !r.status().is_success() {
            bail!("sendblue {}", r.status().as_u16());
        }
        return Ok(());
    }
    bail!("imessage not configured")
}

pub fn register_imessage() {
    if config().imessage_provider.is_empty() {
        return;
    }
    register_sender(Channel::Imessage, |to, reply| async move {
        remember_buttons(&to, reply.att.buttons.as_deref());
        send_imessage(&to, &buttons_as_text(&reply)).await
    });
}

/// An inbound message, as the relay sent it. Values stay raw like the TS: the server reads `from` as text and
/// fails (500) when `text` isn't a string, as `text.trim()` would throw.
#[derive(Debug, Clone, PartialEq)]
pub struct Inbound { pub from: Value, pub text: Value }

/// Normalise the two providers' inbound webhook payloads to {from, text}.
pub fn parse_inbound(body: &Value) -> Option<Inbound> {
    // BlueBubbles: { type: "new-message", data: { text, handle: { address }, isFromMe } }
    let data = body.get("data").filter(|d| truthy(d));
    if body.get("type").and_then(Value::as_str) == Some("new-message") && data.is_some() && !data.and_then(|d| d.get("isFromMe")).is_some_and(truthy) {
        let d = data?;
        let address = d.get("handle").and_then(|h| h.get("address")).filter(|v| !v.is_null());
        let from = address.or_else(|| d.get("chats").and_then(|c| c.get(0)).and_then(|c| c.get("chatIdentifier")).filter(|v| !v.is_null()));
        let text = d.get("text").filter(|t| truthy(t));
        return match (from.filter(|f| truthy(f)), text) {
            (Some(from), Some(text)) => Some(Inbound { from: from.clone(), text: text.clone() }),
            _ => None,
        };
    }
    // Sendblue: { number, content, is_outbound, ... }
    let number = body.get("number").filter(|n| truthy(n))?;
    let content = body.get("content")?;
    if body.get("is_outbound").is_some_and(truthy) {
        return None;
    }
    Some(Inbound { from: number.clone(), text: content.clone() })
}
