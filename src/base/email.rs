//! Port of `lifeline-ts/src/core/email.ts` (39 lines of TypeScript).
//!
//! Sending email. Two routes, whichever is set:
//!  - SMTP_URL (Gmail with an app password works: smtps://you%40gmail.com:app-password@smtp.gmail.com:465)
//!  - RESEND_API_KEY. Without a verified domain Resend only delivers to the account owner's own address,
//!    so SMTP is the better choice for emailing other people.
//!
//! EMAIL_FROM is the sender, e.g. "lifeline <you@gmail.com>".
//!
//! TypeScript sent SMTP through nodemailer's `createTransport(SMTP_URL)`; this uses lettre with the same reading of
//! the URL: `smtps://` is TLS from the start (port 465 by default), `smtp://` upgrades with STARTTLS when the server
//! offers it (port 587 by default), and the user and password come from the URL.

use crate::prelude::*;
use lettre::message::{header::ContentType, Mailbox, MultiPart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::transport::smtp::client::{Tls, TlsParameters};
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use std::sync::OnceLock;

#[derive(Debug, Clone, Default)]
pub struct EmailOpts { pub reply_to: Option<String>, pub html: Option<String> }

static TRANSPORT: OnceLock<AsyncSmtpTransport<Tokio1Executor>> = OnceLock::new();

pub fn can_email() -> bool {
    let c = config();
    !c.email_from.is_empty() && (!c.smtp_url.is_empty() || !c.resend_key.is_empty())
}

/// nodemailer's `createTransport(url)`.
fn smtp_transport(url: &str) -> Result<AsyncSmtpTransport<Tokio1Executor>> {
    let u = url::Url::parse(url)?;
    let host = u.host_str().ok_or_else(|| anyhow!("SMTP_URL has no host"))?.to_string();
    let query_secure = u.query_pairs().find(|(k, _)| k == "secure").map(|(_, v)| v == "true");
    let secure = query_secure.unwrap_or(u.scheme() == "smtps");
    let port = u.port().unwrap_or(if secure { 465 } else { 587 });
    let params = TlsParameters::new(host.clone())?;
    let mut b = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(host)
        .port(port)
        .tls(if secure { Tls::Wrapper(params) } else { Tls::Opportunistic(params) });
    if !u.username().is_empty() {
        let user = urlencoding::decode(u.username())?.into_owned();
        let pass = urlencoding::decode(u.password().unwrap_or(""))?.into_owned();
        b = b.credentials(Credentials::new(user, pass));
    }
    Ok(b.build())
}

async fn send_smtp(to: &str, subject: &str, text: &str, opts: &EmailOpts) -> Result<()> {
    let c = config();
    let transport = match TRANSPORT.get() {
        Some(t) => t,
        None => {
            let t = smtp_transport(&c.smtp_url)?;
            TRANSPORT.get_or_init(|| t)
        }
    };
    let mut m = Message::builder().from(c.email_from.parse::<Mailbox>()?).to(to.parse::<Mailbox>()?).subject(subject);
    if let Some(r) = opts.reply_to.as_deref() {
        m = m.reply_to(r.parse::<Mailbox>()?);
    }
    let msg = match opts.html.as_deref() {
        Some(html) => m.multipart(MultiPart::alternative_plain_html(text.to_string(), html.to_string()))?,
        None => m.header(ContentType::TEXT_PLAIN).body(text.to_string())?,
    };
    transport.send(msg).await?;
    Ok(())
}

/// false when sending isn't set up or failed (never errors, like TypeScript).
pub async fn send_email(to: &str, subject: &str, text: &str, opts: EmailOpts) -> bool {
    if !can_email() {
        return false;
    }
    let c = config();
    let r: Result<bool> = async {
        if !c.smtp_url.is_empty() {
            send_smtp(to, subject, text, &opts).await?;
            return Ok(true);
        }
        let mut body = obj! { "from" => c.email_from.as_str(), "to" => vec![to.to_string()], "subject" => subject, "text" => text };
        if let Some(h) = opts.html.as_deref().filter(|h| !h.is_empty()) {
            body.insert("html".into(), Value::String(h.to_string()));
        }
        if let Some(rt) = opts.reply_to.as_deref().filter(|r| !r.is_empty()) {
            body.insert("reply_to".into(), Value::String(rt.to_string()));
        }
        let r = crate::base::http::client()
            .post("https://api.resend.com/emails")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {}", c.resend_key))
            .timeout(std::time::Duration::from_secs(20))
            .body(serde_json::to_string(&Value::Object(body))?)
            .send()
            .await?;
        let status = r.status();
        if !status.is_success() {
            let text = r.text().await.unwrap_or_default();
            warn!(status = status.as_u16(), body = %js_slice(&text, 0, Some(200)), "resend send failed");
            return Ok(false);
        }
        Ok(true)
    }
    .await;
    match r {
        Ok(ok) => ok,
        Err(e) => {
            warn!(err = %e, "email send failed");
            false
        }
    }
}
