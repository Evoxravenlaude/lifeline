//! Port of `lifeline-ts/src/modules/chatstyle.ts` (86 lines of TypeScript).
//!
//! How the Telegram chat itself behaves: topics (Money, Health, Trips, Work, Home threads) and reactions on
//! quick logs. Both are switched with a sentence, and both quietly do nothing outside Telegram.
#![allow(unused_imports)]

use crate::base::plugins::{add_capability, add_examples, add_rules, Card};
use crate::base::topics::{area_name, topic_maker, topics_of, AREAS};
use crate::modules::followup::lx;
use crate::prelude::*;

async fn telegram_chat(ctx: &Ctx) -> Result<Option<i64>> {
    let r = ctx.db.one("SELECT external_id FROM identities WHERE user_id=$1 AND channel='telegram' LIMIT 1", params![ctx.user.id]).await?;
    let id = match r.and_then(|r| r.str("external_id")) {
        Some(e) => js_number(&e),
        None => ctx.user.telegram_id as f64,
    };
    Ok(if id.is_finite() && id > 0.0 { Some(id as i64) } else { None })
}

fn setup_action() -> Action {
    Action::new("topics.setup", 1, r#"Split the person's Telegram chat with lifeline into topics (Money, Health, Trips, Work, Home), so pings land in their own thread and the main chat stays tidy."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#).run(|_a, ctx| async move {
        let chat = telegram_chat(&ctx).await?;
        let make = topic_maker();
        let (Some(chat), Some(make)) = (chat, make) else {
            return Ok(ActionResult::reply("Topics are a Telegram thing, so this only works in your Telegram chat with me."));
        };
        let topics = match make(chat, topics_of(&ctx.user.prefs).unwrap_or_default()).await {
            Ok(t) => t,
            Err(why) => {
                return Ok(ActionResult::reply(if why == "off" {
                    "Telegram hasn't switched topics on for me yet. Whoever runs lifeline turns it on in @BotFather (the bot's settings, under topics in private chats). Then say \"use topics\" again."
                } else {
                    "I couldn't make the topics just now. Try again in a minute?"
                }));
            }
        };
        let as_obj: Map<String, Value> = topics.iter().map(|(k, v)| (k.clone(), Value::from(*v))).collect();
        ctx.db.query("UPDATE users SET prefs = prefs || jsonb_build_object('topics', $2::jsonb) WHERE id=$1", params![ctx.user.id, P::json(&as_obj)]).await?;
        let have: Vec<&str> = AREAS.iter().copied().filter(|a| topics.iter().any(|(k, v)| k == a && *v != 0)).collect();
        let mut lines = vec!["Your chat has topics now:".to_string()];
        for (i, a) in have.iter().enumerate() {
            lines.push(format!("{} {}", if i == have.len() - 1 { "└" } else { "├" }, area_name(a)));
        }
        lines.push(String::new());
        lines.push("Pings about money go to Money, doses and your cycle to Health, and so on. Reminders, your morning brief and anything about your safety stay here in the main chat, so you never miss them. Ask me anything inside a topic and I answer there. Say \"stop using topics\" to go back.".to_string());
        Ok(ActionResult::reply(lines.join("\n")))
    })
}

fn off_action() -> Action {
    Action::new("topics.off", 1, r#"Stop filing messages into Telegram topics; everything comes to the main chat again."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#).run(|_a, ctx| async move {
        if topics_of(&ctx.user.prefs).is_none() {
            return Ok(ActionResult::reply("Topics aren't on, so everything already comes to the main chat."));
        }
        ctx.db.query("UPDATE users SET prefs = prefs - 'topics' WHERE id=$1", params![ctx.user.id]).await?;
        Ok(ActionResult::reply("Everything comes to the main chat again. The old topics stay in Telegram with what's in them; you can delete them there if you like."))
    })
}

fn reactions_action() -> Action {
    Action::new("reactions.set", 1, r#"Whether quick logs (took my meds, slept 7 hours, spent 20 on lunch) get a reaction on the person's message instead of a reply. On by default, Telegram only."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"on":{"type":"boolean"}},"required":["on"]}"#).run(|args, ctx| async move {
        let on = lx::arg_bool(&args, "on").unwrap_or(false);
        ctx.db.query("UPDATE users SET prefs = prefs || jsonb_build_object('reactions', $2::boolean) WHERE id=$1", params![ctx.user.id, on]).await?;
        Ok(ActionResult::reply(if on { "Quick logs get a reaction from me again instead of a message." } else { "I'll answer every log in words from now on. Say \"react to my logs\" to go back." }))
    })
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    crate::policy::registry::register(vec![setup_action(), off_action(), reactions_action()]);

    add_rules(vec![
        rule(js_re!(r"^(?:use|turn on|switch on|set up|start using)\s+topics$|^(?:tidy|split|organi[sz]e|sort)\s+(?:my|the|our|this)\s+chat(?:\s+(?:into|with)\s+topics)?$|^topics on$", "i"), |_| Some(Intent::bare("topics.setup"))),
        rule(js_re!(r"^(?:stop using|turn off|switch off|no more|no)\s+topics$|^topics off$", "i"), |_| Some(Intent::bare("topics.off"))),
        rule(js_re!(r"^(?:reply to|answer|words for)\s+(?:my|every)\s+logs?$|^(?:no|stop the|turn off)\s+reactions$|^reactions off$", "i"), |_| Some(Intent::new("reactions.set", obj! { "on" => false }))),
        rule(js_re!(r"^(?:react to my logs|reactions on|turn on reactions)$", "i"), |_| Some(Intent::new("reactions.set", obj! { "on" => true }))),
    ]);
    add_examples("topics.setup", &["use topics", "tidy my chat into topics"]);
    add_examples("topics.off", &["stop using topics"]);
    add_examples("reactions.set", &["reply to my logs", "react to my logs"]);
    add_capability(
        Card {
            key: "topics".into(),
            name: "A tidy chat".into(),
            cues: ["topics", "tidy", "organise", "too many messages", "threads"].map(String::from).to_vec(),
            what: "On Telegram I can split our chat into topics: Money, Health, Trips, Work and Home. Pings land in their own thread, and reminders and your brief stay in the main chat. Quick logs like \"took my meds\" get a reaction instead of a whole message.".into(),
            say: ["use topics", "reply to my logs"].map(String::from).to_vec(),
            then: "Topics take a moment to appear in Telegram. Reactions start with your next log.".into(),
            limits: Some("Topics need Telegram's topic mode switched on for the bot in @BotFather.".into()),
        },
        "Me",
    );
}
