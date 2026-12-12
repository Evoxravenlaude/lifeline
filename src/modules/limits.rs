//! Port of `lifeline-ts/src/modules/limits.ts` (190 lines of TypeScript).
//!
//! Knowing its limits, and selling what it can do instead. Some asks are out of reach for any assistant that lives in
//! messages (your inbox, your phone, your bank, your other apps). lifeline says so in one line, then offers the
//! nearest real thing with buttons. No beating around the bush, no pretending.
//!
//! And one thing most assistants can't do well: "find my personal data online" runs a real search from several angles
//! (privacy.scan), shows where you appear, and hands you removal requests ready to send. It can't delete anything
//! itself; sites remove things when you ask, so it makes asking easy.
#![allow(unused_imports)]

use crate::base::media::{allow, media_abilities, search};
use crate::base::plugins::{add_capability, add_examples, add_rules, Card};
use crate::modules::emaillink::linked_email;
use crate::modules::followup::lx;
use crate::prelude::*;

struct Reach { cant: &'static str, can: &'static [&'static str], buttons: &'static [(&'static str, &'static str)] }

/// `REACH`, in the TypeScript key order.
const REACH: [(&str, Reach); 8] = [
    (
        "inbox",
        Reach {
            cant: "I can't open your inbox, so I can't delete, archive or sort your emails myself. I only see what you send or forward me.",
            can: &[
                "**Gmail, in under a minute:** search `unsubscribe`, tick the select-all box, then \"Select all conversations\", then Archive (or the bin to delete). To keep it that way: search `unsubscribe`, open the search options, choose Create filter, then Skip the Inbox (Archive it).",
                "**Outlook:** search `unsubscribe`, select all, then Archive or Delete. For the future: Settings, Mail, Rules, Add a rule: message body includes \"unsubscribe\", move to Archive.",
                "**Apple Mail:** search `unsubscribe`, select all (Cmd+A on a Mac), then Archive.",
                "Archiving is the safer choice: nothing is lost, and receipts that say \"unsubscribe\" stay findable.",
            ],
            buttons: &[("Remind me Sunday", "say:remind me on Sunday at 10am to clean out my inbox"), ("Link my email", "say:link my email")],
        },
    ),
    (
        "call",
        Reach {
            cant: "I can't make phone calls.",
            can: &["I can write what you'd say as a text or WhatsApp message to send yourself, remind you to call at a good time, or set them up as a safety contact so I can reach them if you don't check in."],
            buttons: &[("Remind me to call", "say:remind me to make that call in an hour")],
        },
    ),
    (
        "social",
        Reach {
            cant: "I can't post or send messages on your social accounts.",
            can: &["I can draft the post or reply for you to paste, in your voice, and remind you when to post it."],
            buttons: &[("Draft it", "say:draft the post for me")],
        },
    ),
    (
        "order",
        Reach {
            cant: "I can't place orders or book things on other apps.",
            can: &["I can compare options with sources, keep a shopping list, plan the trip or the order, put the booking date in your calendar, and remind you. Bills I can pay through Flutterwave, after your yes."],
            buttons: &[("Compare options", "say:research the best options for this"), ("Add to a list", "p:ask:list")],
        },
    ),
    (
        "money",
        Reach {
            cant: "I can't send money to people or touch your bank account.",
            can: &["I can keep track of who you owe and who owes you, draft a friendly payment reminder, split a bill in a group, and pay utility bills through Flutterwave after your yes."],
            buttons: &[("Who owes me", "say:who owes me"), ("Log an IOU", "say:help me log an IOU")],
        },
    ),
    (
        "apps",
        Reach {
            cant: "I can't see into WhatsApp, Instagram, your phone or your other apps.",
            can: &["Forward me the message, or send a screenshot, and I'll read it, pull out what matters, check it for scams, or draft your reply."],
            buttons: &[],
        },
    ),
    (
        "alarm",
        Reach {
            cant: "I can't set an alarm on your phone.",
            can: &["I can ring you at that time instead: a reminder on Telegram, and as a notification if you've installed the app."],
            buttons: &[("Set a reminder", "p:ask:rem")],
        },
    ),
    (
        "delete_online",
        Reach {
            cant: "I can't delete things from other websites myself; only the site can, when you ask it to.",
            can: &["What I can do: search properly for where your details show up, from several angles, read the pages, and hand you removal requests ready to send, plus the opt-out pages for people-search sites."],
            buttons: &[("Find my data online", "say:find my personal data online")],
        },
    ),
];

fn reach_of(kind: &str) -> Option<&'static Reach> {
    REACH.iter().find(|(k, _)| *k == kind).map(|(_, r)| r)
}

fn reach_action() -> Action {
    Action::new("limits.reach", 1, r#"The person asks for something lifeline can't do from messages (clean or delete their emails, make a call, post on social media, order or book on another app, send money to a person, read their WhatsApp, set a phone alarm). Say so plainly and offer the nearest thing it can do."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"kind":{"type":"string","enum":["inbox","call","social","order","money","apps","alarm","delete_online"]}},"required":["kind"]}"#).run(|args, _ctx| async move {
        let kind = lx::arg_str(&args, "kind").unwrap_or_default();
        let r = reach_of(&kind).ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'cant')"))?;
        let mut lines = vec![r.cant.to_string(), String::new()];
        lines.extend(r.can.iter().map(|s| s.to_string()));
        let mut out = ActionResult::reply(lines.join("\n"));
        if !r.buttons.is_empty() {
            out = out.with_buttons(r.buttons.iter().map(|(l, d)| Button::new(*l, *d)).collect());
        }
        Ok(out)
    })
}

/* ---------------- finding your data online ---------------- */

#[derive(Debug, Clone)]
struct Hit { title: String, url: String, #[allow(dead_code)] why: String }

fn kind_of(url: &str) -> &'static str {
    if js_re!(r"spokeo|whitepages|beenverified|truepeoplesearch|fastpeoplesearch|radaris|mylife|intelius|peoplefinders|instantcheckmate|thatsthem|192\.com|zabasearch|nuwber|pipl|clustrmaps|rocketreach|zoominfo|apollo\.io|signalhire|contactout|lusha", "i").test(url) {
        "people-search"
    } else if js_re!(r"pastebin|ghostbin|justpaste|controlc|throwbin|paste\.ee", "i").test(url) {
        "paste"
    } else if js_re!(r"linkedin|facebook|instagram|x\.com|twitter|tiktok|github|medium|youtube|threads", "i").test(url) {
        "social"
    } else {
        "other"
    }
}

/// `new URL(u).hostname` without a leading `www.`, or `u` itself when it doesn't parse.
fn host(u: &str) -> String {
    match url::Url::parse(u) {
        Ok(p) => js_re!(r"^www\.", "").replace(p.host_str().unwrap_or(""), ""),
        Err(_) => u.to_string(),
    }
}

/// A removal request someone can send to a site, citing the law that fits where they live.
pub fn removal_request(name: &str, site: &str, country: Option<&str>) -> String {
    let c = country.unwrap_or("");
    let law = if country == Some("NG") {
        "the Nigeria Data Protection Act 2023 (section 34, right to erasure)"
    } else if ["GB", "UK"].contains(&c) {
        "UK GDPR (Article 17, right to erasure)"
    } else if ["US"].contains(&c) {
        "applicable US state privacy law (for example the CCPA, where it applies)"
    } else {
        "the GDPR (Article 17, right to erasure) and any local data protection law that applies"
    };
    [
        "Subject: Request to remove my personal data".to_string(),
        String::new(),
        "Hello,".to_string(),
        String::new(),
        format!("I'm writing to ask you to remove my personal information from {site}, including any profile, listing or page about me, and to stop processing it. My name is {name}."),
        String::new(),
        format!("I'm making this request under {law}. Please confirm when it's done, within one month."),
        String::new(),
        "Thank you,".to_string(),
        name.to_string(),
    ]
    .join("\n")
}

fn scan_action() -> Action {
    Action::new("privacy.scan", 1, r#"Search the web properly for where the person's OWN personal details appear (their name, email, phone, handles), read the results, and give removal steps and request drafts. Only for the person themselves, never about someone else."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"name":{"type":"string","maxLength":80},"extras":{"maxItems":5,"type":"array","items":{"type":"string","maxLength":80}},"city":{"type":"string","maxLength":60}}}"#).run(|args, ctx| async move {
        let delete_online = reach_of("delete_online").map(|r| r.cant).unwrap_or_default();
        if !media_abilities().search {
            return Ok(ActionResult::reply(format!("{delete_online} Searching the web isn't switched on for this circle yet, so here's the do-it-yourself version: search your name in quotes with your city, your email in quotes and your phone number; use Google's \"Results about you\" to ask for removals from Google search; and for people-search sites, look for an \"opt out\" link at the bottom of the page.")));
        }
        if !allow("search", ctx.user.id) {
            return Ok(ActionResult::reply("That's a lot of searching for one day; I'm out of searches until tomorrow."));
        }
        let name = js_trim(&lx::arg_str(&args, "name").or_else(|| ctx.user.name.clone()).unwrap_or_default()).to_string();
        if name.is_empty() {
            return Ok(ActionResult::reply("Whose details am I looking for? Say \"find my personal data online, my name is ...\". Only your own, please."));
        }
        let email = linked_email(&ctx.db, &ctx.user).await.filter(|e| !e.is_empty());
        let handle = match ctx.user.prefs.get("username") {
            Some(Value::String(u)) => Some(format!("@{u}")),
            _ => None,
        };
        let city = lx::arg_str(&args, "city").or_else(|| match ctx.user.prefs.get("city") {
            Some(Value::String(c)) => Some(c.clone()),
            _ => None,
        });
        let mut all: Vec<String> = lx::arg_strings(&args, "extras").unwrap_or_default();
        all.extend(email);
        all.extend(handle.filter(|h| !h.is_empty()));
        let mut extras: Vec<String> = Vec::new();
        for x in all {
            if !extras.contains(&x) {
                extras.push(x);
            }
        }
        extras.truncate(4);
        ctx.note(format!(
            "On it. I'll look for where \"{name}\" shows up{}, from a few angles, and read what comes back. I can't delete anything myself, but I'll make asking easy.",
            if extras.is_empty() { String::new() } else { format!(", and {}", extras.join(", ")) }
        ))
        .await;
        let mut queries = vec![
            format!("\"{name}\"{} personal information address phone", match city.as_deref() { Some(c) if !c.is_empty() => format!(" {c}"), _ => String::new() }),
            format!("\"{name}\" people search profile"),
        ];
        queries.extend(extras.iter().map(|x| format!("\"{x}\"")));
        queries.push(format!("\"{name}\" data leak OR paste OR exposed"));
        queries.truncate(5);
        let mut hits: Vec<Hit> = Vec::new();
        for q in &queries {
            if !allow("search", ctx.user.id) {
                break;
            }
            ctx.progress(format!("Searching: {}", if js_len(q) > 56 { format!("{}…", js_slice(q, 0, Some(53))) } else { q.clone() })).await;
            let f = search(&format!("Find web pages that mention or list this person or identifier, including people-search and data-broker sites: {q}. List pages only where it actually appears."), &ctx.user.tz).await;
            for s in f.map(|f| f.sources).unwrap_or_default() {
                if !s.uri.is_empty() && !hits.iter().any(|h| h.url == s.uri) {
                    hits.push(Hit { title: s.title.clone().unwrap_or_else(|| host(&s.uri)), url: s.uri.clone(), why: q.clone() });
                }
            }
        }
        ctx.progress("Sorting what I found").await;
        let mut people: Vec<Hit> = Vec::new();
        let mut paste: Vec<Hit> = Vec::new();
        let mut social: Vec<Hit> = Vec::new();
        let mut other: Vec<Hit> = Vec::new();
        for h in hits.iter().take(24) {
            match kind_of(&h.url) {
                "people-search" => people.push(h.clone()),
                "paste" => paste.push(h.clone()),
                "social" => social.push(h.clone()),
                _ => other.push(h.clone()),
            }
        }
        let line = |h: &Hit| format!("- [{}]({})", js_slice(&js_re!(r"[[\]]", "g").replace_all(&h.title, ""), 0, Some(60)), h.url);
        let country = match ctx.user.prefs.get("country") {
            Some(Value::String(c)) => Some(c.clone()),
            _ => None,
        };
        let first_broker = people.first();
        let n = hits.len();
        let mut out: Vec<String> = vec![if n > 0 {
            format!("I searched {} ways and found {n} page{} worth a look. Searches miss things and find namesakes, so check each one is really you.", queries.len(), if n == 1 { "" } else { "s" })
        } else {
            format!("I searched {} ways and found nothing that clearly lists your details. That's good news, though searches can miss pages, so it's worth checking again every few months.", queries.len())
        }];
        if !people.is_empty() {
            out.push(String::new());
            out.push("**People-search and data-broker sites** (each has an opt-out page, usually linked at the bottom):".into());
            out.extend(people.iter().map(line));
        }
        if !paste.is_empty() {
            out.push(String::new());
            out.push("**Paste sites** (report the paste to the site; if a password was in it, change that password now):".into());
            out.extend(paste.iter().map(line));
        }
        if !social.is_empty() {
            out.push(String::new());
            out.push("**Social profiles** (yours to tighten in privacy settings, or ask the owner to take down):".into());
            out.extend(social.iter().map(line));
        }
        if !other.is_empty() {
            out.push(String::new());
            out.push("**Other pages:**".into());
            out.extend(other.iter().take(8).map(line));
        }
        out.extend([
            String::new(),
            "**What to do next**".into(),
            "- Google search: use \"Results about you\" in the Google app to ask Google to drop results with your phone, address or email.".into(),
            "- Each site: use its opt-out or contact page, or send the request below.".into(),
            "- Breaches: check your email on haveibeenpwned.com, and change any reused password.".into(),
            String::new(),
            format!("A removal request{}, ready to send:", match first_broker { Some(b) => format!(" for {}", host(&b.url)), None => String::new() }),
            "```".into(),
            removal_request(&name, &first_broker.map(|b| host(&b.url)).unwrap_or_else(|| "your site".into()), country.as_deref()),
            "```".into(),
        ]);
        Ok(ActionResult::reply(out.join("\n")).with_rich().with_buttons(vec![Button::new("Check again in 3 months", "say:remind me in 3 months to check my personal data online")]))
    })
}

fn kind(k: &str) -> Option<Intent> {
    Some(Intent::new("limits.reach", obj! { "kind" => k }))
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    crate::policy::registry::register(vec![reach_action(), scan_action()]);

    add_rules(vec![
        // Inbox clean-up and anything that needs the mailbox itself.
        rule(js_re!(r"^(?:please\s+)?(?:can you\s+)?(?:archive|clean(?: up| out)?|clear|sort|organi[sz]e|tidy(?: up)?|go through|read|check)\s+(?:all\s+)?(?:of\s+)?(?:my\s+)?(?:e-?mails?|inbox|mails?|gmail|outlook)\b.*$", "i"), |_| kind("inbox")),
        rule(js_re!(r"^(?:please\s+)?(?:can you\s+)?(?:delete|remove|trash|bin)\s+(?:all\s+)?(?:of\s+)?(?:my\s+|the\s+)?(?:e-?mails|mails|inbox|messages in my inbox|spam|newsletters)\b.*$", "i"), |_| kind("inbox")),
        rule(js_re!(r"^(?:please\s+)?(?:can you\s+)?(?:unsubscribe me from|delete (?:all )?(?:the )?(?:e-?mails?|mails?) (?:with|containing|that say)|archive (?:all )?(?:the )?(?:e-?mails?|mails?) (?:with|containing))\b.*$", "i"), |_| kind("inbox")),
        // Only a clear ask to place the call ("can you call...", "...for me"): "call mum every Sunday" is a keep-in-touch rhythm.
        rule(js_re!(r"^(?:(?:please|can you|could you)\s+)+(?:call|phone|ring|dial)\s+(?!me\b)[\w' ]{2,40}?(?:\s+for me)?[.!?]*$|^(?:call|phone|ring|dial)\s+(?!me\b)[\w' ]{2,40}?\s+for me[.!?]*$", "i"), |m| {
            if js_re!(r"\b(?:every|each|on|at|tomorrow|today|tonight|weekly|daily|later|in \d|if we haven'?t)\b", "i").test(m.full()) {
                None
            } else {
                kind("call")
            }
        }),
        rule(js_re!(r"^(?:please\s+)?(?:can you\s+)?(?:post|tweet|share)\s+(?:this|it|that|something)?\s*(?:on|to)\s+(?:my\s+)?(?:twitter|x|instagram|ig|facebook|linkedin|tiktok|threads|status)\b.*$", "i"), |_| kind("social")),
        rule(js_re!(r"^(?:please\s+)?(?:can you\s+)?(?:order|book)\s+(?:me\s+)?(?:a\s+|an\s+|some\s+)?(?:food|pizza|uber|bolt|taxi|ride|flight|hotel|table|ticket|tickets|groceries)\b.*$", "i"), |_| kind("order")),
        rule(js_re!(r"^(?:please\s+)?(?:can you\s+)?(?:send|transfer|wire)\s+(?:₦|\$|£|€)?\s*\d[\d,.]*\s*(?:k|naira|dollars?|pounds?|euros?|cedis?)?\s+to\s+(?!(?:my\s+)?(?:electricity|bill|bills|dstv|gotv|startimes|showmax|ekedc|ikedc|aedc|phed|eedc|ibedc|kedco|jed|bedc|mtn|airtel|glo|9mobile|data|airtime|meter|prepaid)\b)[\w@' ]{2,40}[.!?]*$", "i"), |_| kind("money")),
        rule(js_re!(r"^(?:please\s+)?(?:can you\s+)?(?:read|check|open|see)\s+(?:my\s+)?(?:whatsapp|instagram|ig|dms?|texts?|sms|messages on)\b.*$", "i"), |_| kind("apps")),
        rule(js_re!(r"^(?:please\s+)?(?:can you\s+)?set (?:an?\s+)?alarm\b.*$", "i"), |_| kind("alarm")),
        // Personal data online: the agentic search.
        rule(js_re!(r"^(?:please\s+)?(?:can you\s+)?(?:find|search for|look for|check|scan for|remove|delete|wipe|erase|take down|get rid of|clean)\s+(?:all\s+)?(?:of\s+)?(?:my\s+)?(?:personal\s+)?(?:data|details|info|information|stuff)\s+(?:online|on the internet|from the internet|from the web|on the web|off the internet)(?:,?\s+my name is\s+(.{2,60}))?[.!?]*$", "i"), |m| {
            Some(match m.get(1).filter(|s| !s.is_empty()) {
                Some(n) => Intent::new("privacy.scan", obj! { "name" => js_trim(n) }),
                None => Intent::bare("privacy.scan"),
            })
        }),
        rule(js_re!(r"^(?:what(?:'s| is) (?:out there|online) about me|(?:google|search) me|am i (?:on|in) (?:any )?(?:data ?brokers?|people.?search sites?))\??$", "i"), |_| Some(Intent::bare("privacy.scan"))),
    ]);
    add_examples("limits.reach", &["delete all my emails containing unsubscribe", "clean up my inbox", "call my landlord for me", "post this on instagram", "order food for me", "send 5000 to Tunde", "read my whatsapp", "set an alarm for 6am"]);
    add_examples("privacy.scan", &["find my personal data online", "remove my personal data from the internet", "what's out there about me?"]);
    add_capability(
        Card {
            key: "privacy-scan".into(),
            name: "Your data online".into(),
            cues: ["personal data online", "remove my data", "data broker", "people search", "doxx", "exposed", "what's out there about me"].map(String::from).to_vec(),
            what: "Ask me to find your personal data online and I search properly, from several angles, read the results, show where you appear (people-search sites, paste sites, profiles), and hand you removal requests ready to send. I can't delete anything from other sites myself; I make asking easy.".into(),
            say: ["find my personal data online", "what's out there about me?"].map(String::from).to_vec(),
            then: "Only for your own details, never someone else's.".into(),
            limits: None,
        },
        "Safety",
    );
}
