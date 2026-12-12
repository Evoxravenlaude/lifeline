//! Port of `lifeline-ts/src/modules/appinfo.ts` (54 lines of TypeScript).
//!
//! "Do you have a website?", "open the app", "/app": the website, the app inside Telegram, and installing it.
//! On Telegram the reply carries an Open button that opens the app in place (a Mini App).
#![allow(unused_imports)]

use crate::base::plugins::{add_examples, add_rules};
use crate::base::ways::web_address;
use crate::modules::followup::lx;
use crate::prelude::*;

fn open_action() -> Action {
    Action::new("app.open", 1, r#"The person asks about lifeline's website or app, or wants to open it: give the address, how to sign in, and how to install it."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#).run(|_a, _ctx| async move {
        let web = js_re!(r"\/$").replace(&web_address(), "");
        if web.is_empty() {
            return Ok(ActionResult::reply("There's a website and an app, but this server doesn't know its address yet. Whoever runs lifeline sets it as WEB_URL."));
        }
        let https = web.starts_with("https://");
        let reply = [
            "**lifeline on the web and as an app**".to_string(),
            format!("Everything you keep here is there too: {web}"),
            "- Sign in with Telegram, or the other ways on the page.".to_string(),
            "- To have it as an app, open the site on your phone and choose Install (on iPhone: Share, then Add to Home Screen). Reminders can then arrive as notifications, even with Telegram closed.".to_string(),
        ]
        .join("\n");
        let res = ActionResult::reply(reply);
        Ok(if https { res.with_buttons(vec![Button::new("Open the app", format!("webapp:{web}/"))]) } else { res })
    })
}

/// The picture above the menu can be switched off for a plain, text-only menu.
fn menu_card_action() -> Action {
    Action::new("menu.card", 1, r#"Show or hide the picture card above the Telegram menu (on by default)."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"on":{"type":"boolean"}},"required":["on"]}"#).run(|args, ctx| async move {
        let on = lx::arg_bool(&args, "on").unwrap_or(false);
        ctx.db.query("UPDATE users SET prefs = prefs || jsonb_build_object('menuCard', $2::boolean) WHERE id=$1", params![ctx.user.id, on]).await?;
        Ok(ActionResult::reply(if on { "The picture is back above your menu." } else { "Plain menu from now on, no picture. Say \"menu picture on\" to bring it back." }))
    })
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    crate::policy::registry::register(vec![open_action(), menu_card_action()]);

    add_rules(vec![
        rule(js_re!(r"^\/?app$|^(?:open|launch|show me)\s+(?:the\s+)?(?:lifeline\s+)?(?:app|web ?app|mini ?app|website|site|dashboard)$", "i"), |_| Some(Intent::bare("app.open"))),
        rule(
            js_re!(r"^(?:do you|does lifeline|is there)\s+(?:have\s+)?(?:a|an)\s+(?:website|site|web ?app|app|mobile app|phone app|dashboard)(?:\s+(?:too|as well|i can use))?\??$|^(?:what'?s|where'?s|what is|where is)\s+(?:your|the|lifeline'?s?)\s+(?:website|site|web ?app|app|link)\??$|^(?:can i|how do i)\s+(?:get|install|download|use)\s+(?:you|lifeline|this)\s+(?:as an app|on my phone|on the web|on my laptop|outside telegram)\??$", "i"),
            |_| Some(Intent::bare("app.open")),
        ),
    ]);
    add_rules(vec![
        rule(js_re!(r"^(?:plain menu|menu (?:pictures?|cards?|images?) off|(?:hide|turn off|no) (?:the )?menu (?:pictures?|cards?|images?))$", "i"), |_| Some(Intent::new("menu.card", obj! { "on" => false }))),
        rule(js_re!(r"^(?:menu (?:pictures?|cards?|images?) on|(?:show|turn on) (?:the )?menu (?:pictures?|cards?|images?))$", "i"), |_| Some(Intent::new("menu.card", obj! { "on" => true }))),
    ]);
    add_examples("menu.card", &["plain menu", "menu picture on"]);
    add_examples("app.open", &["open the app", "do you have a website?", "what's your website", "can I install you as an app", "/app"]);
}
