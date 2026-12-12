//! Port of `lifeline-ts/src/core/ways.ts` (60 lines of TypeScript).
//!
//! How to reach lifeline from each place, stated from what's actually switched on.
//! Used by "link", by "can you do iMessage", and given to the model so it never invents an app or a login.

use crate::prelude::*;

/// JS `encodeURIComponent`: everything but `A-Z a-z 0-9 - _ . ! ~ * ' ( )` is percent-encoded as UTF-8.
fn encode_uri_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn web_address() -> String {
    let c = config();
    if !c.web_url.is_empty() {
        return c.web_url.clone();
    }
    if let Some(o) = c.web_origins.first().filter(|o| !o.is_empty()) {
        return o.clone();
    }
    c.public_url.clone()
}

fn sms_on() -> bool {
    let c = config();
    (!c.twilio_sid.is_empty() && !c.twilio_token.is_empty() && !c.twilio_from.is_empty()) || !c.sms_gateway_key.is_empty()
}
fn imessage_on() -> bool {
    !config().imessage_provider.is_empty()
}
fn email_on() -> bool {
    let c = config();
    !c.resend_key.is_empty() && !c.resend_webhook_secret.is_empty() && !c.inbound_email.is_empty()
}
pub fn email_in_on() -> bool {
    email_on()
}

#[derive(Debug, Clone, PartialEq)]
pub struct MailLink { pub mailto: String, pub page: Option<String>, pub address: String }

/// One tap to link an email address: an email already addressed to lifeline, with the code as its subject and body,
/// so the person only presses Send. Telegram buttons can't open mailto: directly, so the button opens a small page on
/// the website that hands over to the mail app (web/mail-link.html). Null when email in isn't switched on.
pub fn mail_link(code: &str) -> Option<MailLink> {
    if !email_on() {
        return None;
    }
    let to = config().inbound_email.clone();
    let q = format!(
        "subject={}&body={}",
        encode_uri_component(&format!("link {code}")),
        encode_uri_component(&format!("link {code}\n\n(Just press send. This links this email address to your lifeline.)"))
    );
    let web = js_re!(r"\/$").replace(&web_address(), "");
    let page = if js_re!(r"^https:\/\/").test(&web) {
        Some(format!("{web}/mail-link?to={}&c={}", encode_uri_component(&to), encode_uri_component(code)))
    } else {
        None
    };
    Some(MailLink { mailto: format!("mailto:{to}?{q}"), page, address: to })
}

/// Where people can reach lifeline right now, as a phrase: "Telegram, the website and text messages".
pub fn active_places() -> String {
    let mut p: Vec<&str> = vec!["Telegram", "the website"];
    if sms_on() {
        p.push("text messages");
    }
    if imessage_on() {
        p.push("iMessage");
    }
    if email_on() {
        p.push("email");
    }
    if p.len() > 1 {
        format!("{} and {}", p[..p.len() - 1].join(", "), p[p.len() - 1])
    } else {
        p[0].to_string()
    }
}

/// One line per place, for a person. `code` is filled in when we've just made one.
pub fn ways_in(code: Option<&str>) -> String {
    let c = match code.filter(|c| !c.is_empty()) {
        Some(code) => format!("`link {code}`"),
        None => "link and the code".to_string(),
    };
    let cfg = config();
    let web = web_address();
    let mut lines: Vec<String> = vec![
        if !web.is_empty() {
            format!("On the website or the app: open {web} and sign in (Telegram, or the other ways shown there). You can install it from there as an app. Or type the code there.")
        } else {
            "On the website: sign in with Telegram, or type the code there.".to_string()
        },
        if sms_on() {
            if !cfg.sms_number.is_empty() {
                format!("By text message: send {c} to {}.", cfg.sms_number)
            } else {
                format!("By text message: send {c} to the lifeline number.")
            }
        } else {
            "By text message: not switched on for this circle yet.".to_string()
        },
        if imessage_on() {
            if !cfg.imessage_address.is_empty() {
                format!("On iMessage: send {c} to {} from your iPhone.", cfg.imessage_address)
            } else {
                format!("On iMessage: send {c} to the lifeline iMessage address from your iPhone.")
            }
        } else {
            "On iMessage: not switched on yet. Apple has no public way in, so it needs a Mac relay set up by whoever runs lifeline.".to_string()
        },
    ];
    if email_on() {
        lines.push(format!("By email: send {c} to {}, from the address you'll use. After that, email or forward me anything.", cfg.inbound_email));
    }
    lines.join("\n")
}

/// The same facts, for the model's instructions.
pub fn ways_in_for_model() -> String {
    let web = web_address();
    [
        "How someone uses lifeline in another place (answer from this, never invent an app, account, password or download):".to_string(),
        format!(
            "lifeline has a website and an app: {}. It opens inside Telegram too (\"Open the app\" in /menu, or say \"open the app\"), and it can be installed on a phone or computer from the site so reminders arrive as notifications even with Telegram closed. People sign in there with the options the page shows (Telegram first). Never claim there is no website or app.",
            if web.is_empty() { "the lifeline website" } else { web.as_str() }
        ),
        "Every place is the same assistant with the same memory. To join another place by message, the person says \"link\" here, gets a six-character code, and sends \"link CODE\" from the other place within fifteen minutes.".to_string(),
        ways_in(None),
    ]
    .join("\n")
}
