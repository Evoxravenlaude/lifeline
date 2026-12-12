//! Port of `lifeline-ts/src/core/dispatch.ts` (52 lines of TypeScript).
//!
//! Outbound dispatcher. Each channel registers a sender; a push goes to the
//! user's preferred channel and falls back down the chain, ending in email.
//!
//! "Both" (prefs.alsoApp): the installed app gets every push as a notification as well,
//! and the usual chain still runs for Telegram. If the app was reached, the chain skips the
//! web inbox (the app already wrote there), and the email last resort is only for when
//! nothing reached the person at all.

use crate::base::email::{send_email, EmailOpts};
use crate::base::handler::identities_of;
use crate::prelude::*;
use std::sync::{LazyLock, RwLock};

/// (externalId, reply)
pub type Sender = Arc<dyn Fn(String, Reply) -> BoxFuture<'static, Result<()>> + Send + Sync>;

static SENDERS: LazyLock<RwLock<Vec<(Channel, Sender)>>> = LazyLock::new(Default::default);

/// Panics for sign-in-only channels, as TypeScript threw.
pub fn register_sender<F, Fut>(channel: Channel, f: F)
where F: Fn(String, Reply) -> Fut + Send + Sync + 'static, Fut: std::future::Future<Output = Result<()>> + Send + 'static {
    if SIGN_IN_ONLY.contains(&channel) {
        panic!("{channel} is a sign-in identity and never carries messages");
    }
    let s: Sender = Arc::new(move |id, r| Box::pin(f(id, r)));
    let mut g = SENDERS.write().unwrap_or_else(|e| e.into_inner());
    match g.iter_mut().find(|(c, _)| *c == channel) {
        Some(slot) => slot.1 = s,
        None => g.push((channel, s)),
    }
}

fn sender(channel: &str) -> Option<Sender> {
    SENDERS.read().unwrap_or_else(|e| e.into_inner()).iter().find(|(c, _)| c.as_str() == channel).map(|(_, s)| s.clone())
}

const ORDER: [&str; 6] = ["telegram", "app", "imessage", "sms", "web", "email"];

fn sign_in_only(c: &str) -> bool {
    SIGN_IN_ONLY.iter().any(|s| s.as_str() == c)
}

/// Preferred channel first, then the fallback chain, ending in email. true if someone was reached.
pub async fn dispatch(db: &Db, user: &User, reply: &Reply) -> Result<bool> {
    let ids = identities_of(db, user.id).await?;
    let preferred: String = user.preferred_channel.clone().unwrap_or_else(|| "telegram".into());
    let mut chain: Vec<String> = Vec::new();
    for c in std::iter::once(preferred.as_str()).chain(ORDER) {
        if !chain.iter().any(|x| x == c) && !sign_in_only(c) {
            chain.push(c.to_string());
        }
    }
    let try_send = |ch: String| {
        let id = ids.iter().find(|i| i.channel == ch).map(|i| i.external_id.clone());
        let s = sender(&ch);
        let reply = reply.clone();
        let uid = user.id;
        async move {
            let (Some(id), Some(s)) = (id.filter(|i| !i.is_empty()), s) else { return false };
            match s(id, reply).await {
                Ok(()) => true,
                Err(e) => {
                    warn!(channel = %ch, user = uid, err = %e, "send failed, falling back");
                    false
                }
            }
        }
    };
    let also_app = user.pref("alsoApp") == &Value::Bool(true) && preferred != "app";
    let app_reached = if also_app { try_send("app".into()).await } else { false };
    if app_reached {
        // "Both": the app already has it. Try only the preferred place too; never walk on to a paid text or another inbox.
        if preferred != "web" {
            try_send(preferred.clone()).await;
        }
        return Ok(true);
    }
    for ch in chain {
        if also_app && ch == "app" {
            continue;
        }
        if try_send(ch).await {
            return Ok(true);
        }
    }
    if let Some(verified) = user.pref("emailVerified").as_str().filter(|v| !v.is_empty())
        && send_email(verified, "lifeline", &reply.text, EmailOpts::default()).await
    {
        return Ok(true);
    }
    Ok(false)
}
