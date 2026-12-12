//! Port of `lifeline-ts/src/modules/senses.ts` (205 lines of TypeScript).
//!
//! Drawing, searching, speaking and emailing, as actions anyone can ask for in plain words.

use crate::base::email::{can_email, send_email, EmailOpts};
use crate::base::media::{allow, draw, media_abilities, refuse_drawing, search, Source, VOICES};
use crate::base::plugins::{add_examples, add_rules};
use crate::base::scheduler::{on_job, push, schedule, NewJob, PushOpts};
use crate::prelude::*;
use base64::Engine as _;

/// Pip, described for a picture model, so "draw yourself as a pirate" gets the real Pip.
pub const PIP_LOOKS: &str = "Pip, a small friendly tortoise with round brass spectacles and a domed olive-green shell with brass edging, warm storybook illustration";

pub fn pip_prompt(p: &str) -> String {
    if js_re!(r"\b(pip|yourself|your ?self)\b", "i").test(p) { js_re!(r"\b(pip|yourself|your ?self)\b", "gi").replace(p, PIP_LOOKS) } else { p.to_string() }
}

/// `encodeURIComponent(s)`.
fn encode_uri_component(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn sources_line(sources: &[Source]) -> Result<String> {
    if sources.is_empty() {
        return Ok(String::new());
    }
    let mut parts = Vec::new();
    for s in sources {
        let title = match &s.title {
            Some(t) => t.clone(),
            None => url::Url::parse(&s.uri).map_err(|_| anyhow!("Invalid URL"))?.host_str().unwrap_or_default().to_string(),
        };
        parts.push(format!("[{}]({})", js_re!(r"[[\]]", "g").replace(&title, ""), s.uri));
    }
    Ok(format!("\n\nSources: {}", parts.join(", ")))
}

/// "Find me pictures of an Oxford shirt and a chore jacket": lifeline can't fetch photos from the web into the chat, so
/// it hands over the next best thing, a picture search for each item, one tap away, and offers to draw one.
pub fn items_of(text: &str) -> Vec<String> {
    let t = js_re!(r"^(?:help\s+(?:me\s+)?)?(?:generate|make|draw|create|search|find|get|show me|look up|pull up|google)(?:\s+(?:or|and)\s+(?:generate|make|draw|search|find|get))?\s+(?:the\s+)?(?:net|web|internet|online)?\s*(?:for\s+)?(?:some\s+)?(?:images?|pictures?|photos?|pics?)\s+(?:of|for)\s+", "i").replace(text, "");
    js_re!(r"\s*(?:,|;|\band\b|\n)\s*", "i")
        .split(&t)
        .iter()
        .map(|x| js_trim(&js_re!(r"^(?:an?|the|some)\s+", "i").replace(x, "")).to_string())
        .filter(|x| js_len(x) > 1)
        .take(6)
        .collect()
}

/// Only an address that's been proven: a linked email identity, or one confirmed with a code.
async fn address_of(ctx: &Ctx) -> Result<Option<String>> {
    let r = ctx.db.one("SELECT external_id FROM identities WHERE user_id=$1 AND channel='email' LIMIT 1", params![ctx.user.id]).await?;
    Ok(r.and_then(|r| r.str("external_id")).or_else(|| match ctx.user.prefs.get("emailVerified") {
        Some(Value::String(s)) => Some(s.clone()),
        _ => None,
    }))
}

/// `linkedEmail(ctx)` from modules/emaillink.ts. The frozen Rust contract has no such export in
/// `crate::modules::emaillink`, so it lives here, line for line, until the merge wires the real one in.
async fn linked_email(ctx: &Ctx) -> Option<String> {
    let r = ctx.db.one("SELECT external_id FROM identities WHERE user_id=$1 AND channel='email' ORDER BY id LIMIT 1", params![ctx.user.id]).await.ok().flatten();
    r.and_then(|r| r.str("external_id")).or_else(|| match ctx.user.prefs.get("emailVerified") {
        Some(Value::String(s)) => Some(s.clone()),
        _ => None,
    })
}

/// `emailLinkOffer(ctx, why)` from modules/emaillink.ts (not in the frozen Rust contract either; see `linked_email`).
async fn email_link_offer(ctx: &Ctx, why: &str) -> Result<ActionResult> {
    use crate::base::ways::{email_in_on, mail_link};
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
    let mut r = ActionResult::reply(reply);
    if let Some(page) = &m.page {
        r = r.with_buttons(vec![Button::new("Link my email", format!("url:{page}"))]);
    }
    Ok(r)
}

/// "my shopping list", "my brief", "my notes" mean the real thing, not those words.
async fn resolve_body(body: &str, ctx: &Ctx) -> Result<(String, String)> {
    let b = js_re!(r"[.!]+$").replace(js_trim(body), "");
    let list = js_re!(r"^(?:my |the )?(?:(\w+) )?list$", "i").exec(&b).or_else(|| js_re!(r"^(?:my |the )?(shopping|todo|to-do)(?: list)?$", "i").exec(&b));
    if let Some(list) = list {
        let name = list.get(1).unwrap_or("todo").to_lowercase().replacen("to-do", "todo", 1);
        let rows = ctx.db.query("SELECT text FROM todos WHERE user_id=$1 AND list=$2 AND NOT done ORDER BY id", params![ctx.user.id, name.clone()]).await?;
        let body = if rows.is_empty() { format!("Your {name} list is empty.") } else { rows.iter().map(|r| format!("- {}", r.str("text").unwrap_or_else(|| "null".into()))).collect::<Vec<_>>().join("\n") };
        return Ok((format!("Your {name} list"), body));
    }
    if js_re!(r"^(?:my |the |today'?s )?(?:brief|day|digest|morning brief)$", "i").test(&b) {
        return Ok(("Your day".into(), crate::modules::digest::build_digest(&ctx.db, &ctx.user, ctx.now, false).await?));
    }
    if js_re!(r"^(?:my |the )?notes$", "i").test(&b) {
        let rows = ctx.db.query("SELECT text FROM notes WHERE user_id=$1 ORDER BY id DESC LIMIT 50", params![ctx.user.id]).await?;
        let body = if rows.is_empty() { "No notes yet.".to_string() } else { rows.iter().map(|r| format!("- {}", r.str("text").unwrap_or_else(|| "null".into()))).collect::<Vec<_>>().join("\n") };
        return Ok(("Your notes".into(), body));
    }
    Ok(("From lifeline".into(), body.to_string()))
}

fn voice_names() -> String {
    VOICES.iter().map(|(k, _)| *k).collect::<Vec<_>>().join(", ")
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    let image_draw = Action::new("image.draw", 1, r#"Draw / generate / make a picture, image, illustration, wallpaper, sticker or logo idea from a description. 'prompt' is the full visual description in English, enriched with style and detail. Use when the user asks for an image; 'draw yourself' or 'Pip' means the tortoise mascot."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"prompt":{"type":"string","minLength":2},"style":{"type":"string"}},"required":["prompt"]}"#)
        .run(|args, ctx| async move {
            let raw_prompt = args["prompt"].as_str().unwrap_or_default().to_string();
            let style = args.get("style").and_then(Value::as_str).map(str::to_string);
            let prompt = pip_prompt(&match &style {
                Some(s) if !s.is_empty() => format!("{raw_prompt}, {s}"),
                _ => raw_prompt.clone(),
            });
            if let Some(no) = refuse_drawing(&format!("{raw_prompt} {}", style.as_deref().unwrap_or(""))).or_else(|| refuse_drawing(&prompt)) {
                return Ok(ActionResult::reply(no));
            }
            if js_re!(r"^\[(?:sms|imessage|email)\]").test(ctx.source_message.as_deref().unwrap_or("")) {
                return Ok(ActionResult::reply("I can only send pictures on Telegram or the website. Ask me there and I'll draw it."));
            }
            if !media_abilities().draw {
                return Ok(ActionResult::reply("Drawing isn't switched on for this circle yet. Whoever runs lifeline can turn it on with a free Cloudflare key."));
            }
            if !allow("image", ctx.user.id) {
                return Ok(ActionResult::reply("That's today's pictures used up. I can draw again tomorrow."));
            }
            let Some(pic) = draw(&prompt).await else {
                return Ok(ActionResult::reply("The picture didn't come back this time. Try again in a minute, or describe it a little differently."));
            };
            let what = if js_len(&raw_prompt) > 80 { "your picture".to_string() } else { js_re!(r"^(?:a|an|the)\s+", "i").replace_with(&raw_prompt, |m| m.full().to_lowercase()) };
            Ok(ActionResult::reply(format!("Here's {what}. Say \"again\" for another take, or tell me what to change.")).with_image(Image { data: base64::engine::general_purpose::STANDARD.encode(&pic.data), mime: pic.mime }))
        });

    // A search that failed is tried again a minute later, then three minutes after that; the answer is sent when it lands.
    on_job("search_retry", |job, deps| async move {
        let Some(uid) = job.user_id else { return Ok(()) };
        let Some(user) = deps.get_user(uid).await else { return Ok(()) };
        let query = match job.payload.get("query") {
            Some(Value::String(s)) => s.clone(),
            Some(v) => v.to_string(),
            None => "undefined".into(),
        };
        let tries = job.payload.get("tries").and_then(Value::as_f64).unwrap_or(f64::NAN);
        let f = search(&query, &user.tz).await;
        if let Some(f) = f {
            push(&deps, &user, "search", &format!("About \"{query}\":\n\n{}{}", f.answer, sources_line(&f.sources)?), PushOpts { exempt: true, ..Default::default() }).await?;
            return Ok(());
        }
        if tries < 2.0 {
            schedule(&deps.db, NewJob { user_id: Some(user.id), kind: "search_retry".into(), payload: Some(json!({ "query": query, "tries": num(tries + 1.0) })), run_at: Some(from_ms(now_ms() + 180_000)), ..Default::default() }).await?;
            return Ok(());
        }
        push(&deps, &user, "search", &format!("I still couldn't get an answer for \"{query}\". Searching is having a bad day; ask me again later and I'll go straight to it."), PushOpts { exempt: true, ..Default::default() }).await?;
        Ok(())
    });

    let find_images = Action::new("images.find", 1, r#"The person wants photos or images of real things from the internet ('search the net for images of an Oxford shirt and a chore jacket', 'show me pictures of ...'). Gives a picture search for each item and offers to draw one. 'items' lists the things."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"items":{"minItems":1,"maxItems":6,"type":"array","items":{"type":"string","minLength":1,"maxLength":80}}},"required":["items"]}"#)
        .run(|args, _ctx| async move {
            let items: Vec<String> = args["items"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(|x| js_trim(x).to_string()).filter(|x| !x.is_empty()).take(6).collect()).unwrap_or_default();
            let buttons = items.iter().map(|x| Button::new(cap_first(x), format!("url:https://www.google.com/search?tbm=isch&q={}", encode_uri_component(x)))).collect();
            let draw = if media_abilities().draw { format!(" If you'd rather see an idea of one, say \"draw {}\" and I'll make a picture.", items.first().map(String::as_str).unwrap_or("undefined")) } else { String::new() };
            let which = if items.len() == 1 { "it".to_string() } else { format!("each of the {}", items.len()) };
            Ok(ActionResult::reply(format!("I can't pull photos from the web into this chat, but here's a picture search for {which}, one tap away.{draw}")).with_buttons(buttons))
        });

    let web_search = Action::new("web.search", 1, r#"Search the web for anything current or factual you'd otherwise guess: news, scores, prices of things, opening hours, who won, release dates, how to do something, reviews. 'query' is a clear search question."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"query":{"type":"string","minLength":2}},"required":["query"]}"#)
        .run(|args, ctx| async move {
            let query = args["query"].as_str().unwrap_or_default().to_string();
            if !media_abilities().search {
                return Ok(ActionResult::reply("Looking things up on the web isn't switched on for this circle yet. Whoever runs lifeline can turn it on."));
            }
            if !allow("search", ctx.user.id) {
                return Ok(ActionResult::reply("That's a lot of searching for one day; I'm out of searches until tomorrow."));
            }
            let Some(f) = search(&query, &ctx.user.tz).await else {
                // Rather than "try again": lifeline tries again itself, and the answer arrives here when it comes.
                schedule(&ctx.db, NewJob { user_id: Some(ctx.user.id), kind: "search_retry".into(), payload: Some(json!({ "query": query, "tries": 1 })), run_at: Some(from_ms(ctx.now.timestamp_millis() + 60_000)), ..Default::default() }).await?;
                return Ok(ActionResult::reply("Search is slow right now. I'll look again in a minute and send you the answer here, no need to ask twice."));
            };
            Ok(ActionResult::reply(format!("{}{}", f.answer, sources_line(&f.sources)?)))
        });

    let speech_settings = Action::new("speech.settings", 1, r#"Voice replies: 'replies' is off (text only), mirror (talk back when they send a voice note; the default) or always. 'voice' picks how it sounds: warm, upbeat, calm, deep, lively, gentle, bright, easy."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"replies":{"type":"string","enum":["off","mirror","always"]},"voice":{"type":"string"}}}"#)
        .run(|args, ctx| async move {
            let mut patch = Map::new();
            let mut bits: Vec<String> = Vec::new();
            let replies = args.get("replies").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
            let voice = args.get("voice").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
            if let Some(r) = &replies {
                patch.insert("voiceReplies".into(), json!(r));
                bits.push(
                    if r == "off" {
                        "I'll reply in text only"
                    } else if r == "always" {
                        "I'll send a voice note with every reply"
                    } else {
                        "I'll talk back whenever you send me a voice note"
                    }
                    .into(),
                );
            }
            if let Some(v) = &voice {
                let key = js_trim(&v.to_lowercase()).to_string();
                let known = if VOICES.iter().any(|(k, _)| *k == key) { Some(key.clone()) } else { VOICES.iter().find(|(_, n)| n.to_lowercase() == key).map(|(k, _)| k.to_string()) };
                let Some(known) = known else {
                    return Ok(ActionResult::reply(format!("I have these voices: {}. Which one?", voice_names())));
                };
                patch.insert("ttsVoice".into(), json!(known));
                bits.push(format!("I'll sound {known}"));
            }
            if bits.is_empty() {
                return Ok(ActionResult::reply(format!("Say \"voice replies always\", \"only when I send voice notes\" or \"text only\", and pick a voice: {}.", voice_names())));
            }
            ctx.db.exec("UPDATE users SET prefs = prefs || $2::jsonb WHERE id=$1", params![ctx.user.id, Value::Object(patch).to_string()]).await?;
            let said = bits.join(", and ");
            let mut r = ActionResult::reply(format!("{}.", cap_first(&said)));
            if voice.is_some() {
                r = r.with_speak(Speak::Text("This is how I sound now.".into()));
            }
            Ok(r)
        });

    let speech_say = Action::new("speech.say", 1, r#"Read something out loud as a voice note: 'text' to read, or leave it empty to read the last thing you said."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"text":{"type":"string"}}}"#)
        .run(|args, ctx| async move {
            if !media_abilities().speak {
                return Ok(ActionResult::reply("My voice isn't switched on for this circle yet. Whoever runs lifeline can turn it on."));
            }
            let mut words = args.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
            if words.is_none() {
                let last = ctx.db.one("SELECT content FROM messages WHERE user_id=$1 AND role='assistant' ORDER BY id DESC LIMIT 1", params![ctx.user.id]).await?;
                words = last.and_then(|r| r.str("content"));
            }
            let Some(words) = words.filter(|w| !w.is_empty()) else {
                return Ok(ActionResult::reply("There's nothing for me to read yet."));
            };
            Ok(ActionResult::reply("Here it is, out loud.").with_speak(Speak::Text(words)))
        });

    let email_me = Action::new("email.me", 1, r#"Email something to the user themselves: a list, a note, a summary, their brief, a draft. 'body' is the full text to send; 'subject' a short subject."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"subject":{"type":"string"},"body":{"type":"string","minLength":1}},"required":["body"]}"#)
        .gate(|_args, ctx| async move {
            if !can_email() {
                return Ok(Some(ActionResult::reply("Sending email isn't switched on for this circle yet. I can put it in a note, or show it here for you to copy.")));
            }
            if linked_email(&ctx).await.is_some() {
                return Ok(None);
            }
            Ok(Some(email_link_offer(&ctx, "I'll email you as soon as your email is linked, so I know where \"me\" is.").await?))
        })
        .run(|args, ctx| async move {
            let Some(to) = address_of(&ctx).await? else {
                return Ok(ActionResult::reply("Link your email first: say \"link my email\"."));
            };
            let (subject, body) = resolve_body(args["body"].as_str().unwrap_or_default(), &ctx).await?;
            let subj = args.get("subject").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| subject.clone());
            let ok = send_email(&to, &subj, &body, EmailOpts::default()).await;
            Ok(ActionResult::reply(if ok {
                format!("{} to {to}.", if subject == "From lifeline" { "Sent".to_string() } else { format!("{subject}, sent") })
            } else {
                "The email didn't go out. Try again in a minute?".to_string()
            }))
        });

    let email_send = Action::new("email.send", 2, r#"Send an email to someone else on the user's behalf. 'to' is their address, 'subject' and 'body' the full email, signed with the user's name. Always confirmed first."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"to":{"type":"string","format":"email","pattern":"^(?:[A-Za-z0-9_'+\\-]+\\.)*[A-Za-z0-9_'+\\-]*[A-Za-z0-9_+-]@(?:[A-Za-z0-9][A-Za-z0-9\\-]*\\.)+[A-Za-z]{2,}$"},"subject":{"type":"string","minLength":1},"body":{"type":"string","minLength":1}},"required":["to","subject","body"]}"#)
        .echo(|a, _ctx| format!("This emails {}:\n\nSubject: {}\n\n{}", a["to"].as_str().unwrap_or_default(), a["subject"].as_str().unwrap_or_default(), a["body"].as_str().unwrap_or_default()))
        // No yes is asked for until it can actually go: email switched on, and the person's own address linked so replies reach them.
        .gate(|args, ctx| async move {
            let draft = format!(
                "\n\nHere's the draft meanwhile, to send yourself if you'd rather:\n```\nTo: {}\nSubject: {}\n\n{}\n```",
                args["to"].as_str().unwrap_or_default(),
                args["subject"].as_str().unwrap_or_default(),
                args["body"].as_str().unwrap_or_default()
            );
            if !can_email() {
                return Ok(Some(ActionResult::reply(format!("Sending email isn't switched on for this circle yet.{draft}"))));
            }
            if linked_email(&ctx).await.is_some() {
                return Ok(None);
            }
            let mut offer = email_link_offer(&ctx, "Link your email first, so I can send this from lifeline with replies coming back to you. It takes one tap.").await?;
            offer.reply = format!("{}{draft}", offer.reply);
            Ok(Some(offer))
        })
        .run(|args, ctx| async move {
            let to = args["to"].as_str().unwrap_or_default().to_string();
            let from = address_of(&ctx).await?;
            let ok = send_email(&to, args["subject"].as_str().unwrap_or_default(), args["body"].as_str().unwrap_or_default(), EmailOpts { reply_to: from.clone(), html: None }).await;
            Ok(ActionResult::reply(if ok {
                format!("Sent to {to}.{}", if from.is_some() { " Replies come to your own inbox." } else { "" })
            } else {
                "The email didn't go out. Nothing was sent; try again in a minute?".to_string()
            }))
        });

    crate::policy::registry::register(vec![find_images, image_draw, web_search, speech_settings, speech_say, email_me, email_send]);

    add_rules(vec![rule(
        js_re!(r"^(?:help\s+(?:me\s+)?)?(?:generate|make|draw|create|search|find|get|show me|look up|pull up|google)(?:\s+(?:or|and)\s+(?:generate|make|draw|search|find|get))?\s+(?:the\s+)?(?:net|web|internet|online)\s*(?:for\s+)?(?:some\s+)?(?:images?|pictures?|photos?|pics?)\s+(?:of|for)\s+.+|^(?:search|find|get|show me|look up|google)\s+(?:me\s+)?(?:some\s+)?(?:images?|pictures?|photos?|pics?)\s+(?:of|for)\s+.+", "i"),
        |m| {
            let items = items_of(m.full());
            if items.is_empty() { None } else { Some(Intent::new("images.find", obj! { "items" => items })) }
        },
    )]);
    add_examples("images.find", &["search the net for images of an Oxford shirt and a chore jacket", "show me pictures of gingham dresses"]);
}
