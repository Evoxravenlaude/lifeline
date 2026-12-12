//! Port of `lifeline-ts/src/modules/emaillink.ts` (68 lines of TypeScript).
//!
//! Linking an email address, in one tap: "link my email" makes a code and a button that opens the person's mail app
//! with an email to lifeline already written (subject and body "link CODE"). They press send; that address is theirs.
//! Or they copy `link CODE` and send it themselves. "my email is ..." (a code sent to the address) still works too.
//!
//! Sending email needs a linked address either way: to someone else (replies must come back to the person) or to
//! themselves (lifeline has to know where "me" is). Until then, lifeline says so and offers the link.
#![allow(unused_imports)]

use crate::base::email::can_email;
use crate::base::plugins::{add_capability, add_examples, add_rules, Card};
use crate::base::ways::{email_in_on, mail_link};
use crate::prelude::*;

/// The person's own email address, if it's linked (an email identity, or one confirmed by code).
/// TypeScript takes `Pick<Ctx, "db" | "user">`; here the two parts are passed directly.
pub async fn linked_email(db: &Db, user: &User) -> Option<String> {
    let r = db.one("SELECT external_id FROM identities WHERE user_id=$1 AND channel='email' ORDER BY id LIMIT 1", params![user.id]).await.ok().flatten();
    if let Some(r) = r.filter(|r| !r.is_null("external_id")) {
        return Some(r.string("external_id"));
    }
    match user.prefs.get("emailVerified") {
        Some(Value::String(s)) => Some(s.clone()),
        _ => None,
    }
}

/// "Link your email first", with the one-tap button and the line to copy. `why` leads, in the person's terms.
pub async fn email_link_offer(ctx: &Ctx, why: &str) -> Result<ActionResult> {
    if !email_in_on() {
        return Ok(ActionResult::reply(format!("{why} Say \"my email is\" and your address, and I'll send a code there to confirm it's yours. Once it's confirmed, I can send for you.")));
    }
    let code = crate::base::handler::create_link_code(&ctx.db, ctx.user.id, None).await?;
    let m = mail_link(&code).ok_or_else(|| anyhow!("Cannot read properties of null (reading 'page')"))?;
    let reply = [
        why.to_string(),
        String::new(),
        if m.page.is_some() {
            "Tap **Link my email**: your mail app opens with an email to me already written. Just press send, from the address you want to use.".to_string()
        } else {
            format!("Send this to {} from the address you want to use:", m.address)
        },
        format!("`link {code}`"),
        format!("To: {}. The code lasts fifteen minutes.", m.address),
    ]
    .join("\n");
    let mut out = ActionResult::reply(reply);
    if let Some(page) = &m.page {
        out = out.with_buttons(vec![Button::new("Link my email", format!("url:{page}"))]);
    }
    Ok(out)
}

fn link_action() -> Action {
    Action::new("email.link", 1, r#"Link the person's email address to lifeline (so they can email it, forward things, and have emails sent with replies to them). Gives a one-tap button that writes the email for them."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#).run(|_a, ctx| async move {
        let have = linked_email(&ctx.db, &ctx.user).await;
        if let Some(have) = have.filter(|h| !h.is_empty()) {
            return Ok(ActionResult::reply(format!("{have} is already linked. To use another address too, send me `link` and a fresh code from it: say \"link\" for one.")));
        }
        if !can_email() && !email_in_on() {
            return Ok(ActionResult::reply("Email isn't switched on for this circle yet, so there's nothing to link it to. Whoever runs lifeline can turn it on."));
        }
        email_link_offer(&ctx, "Let's link your email.").await
    })
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    crate::policy::registry::register(vec![link_action()]);

    add_rules(vec![rule(
        js_re!(r"^(?:link|connect|add|set ?up|hook up)\s+(?:my\s+)?(?:email|e-mail|gmail|mail|inbox)(?:\s+(?:address|account))?(?:\s+(?:to|with)\s+(?:you|lifeline))?[.!]*$|^(?:how (?:do|can) i )?link (?:my )?email\??$", "i"),
        |_| Some(Intent::bare("email.link")),
    )]);
    add_examples("email.link", &["link my email", "connect my email", "set up my email"]);
    add_capability(
        Card {
            key: "email-link".into(),
            name: "Email".into(),
            cues: ["email", "mail", "inbox", "send an email", "forward"].map(String::from).to_vec(),
            what: "Link your email in one tap and you can email or forward me anything, and I can send emails for you (always after your yes, with replies coming back to you). I can't open or tidy your inbox itself.".into(),
            say: ["link my email", "email Ana the plan for Saturday", "email me my shopping list"].map(String::from).to_vec(),
            then: "Sending needs a linked email, so replies reach you.".into(),
            limits: Some("I see what you send or forward me, never your inbox.".into()),
        },
        "Voice, photos and search",
    );
}
