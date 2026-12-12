//! Port of `lifeline-ts/src/modules/features/creative/ideas.ts` (277 lines of TypeScript).
//!
//! Ideas and sparks: a private idea inbox ("idea: a zine about Lagos danfo drivers"), a spark when
//! someone's stuck (the model when there is one, a built-in set otherwise), and an opt-in daily
//! creative prompt in the morning brief ("stop the prompts" ends it).
//! Portfolio shelf: the person's links (Behance, Instagram, Foundation, objkt, Bandcamp...) and a
//! short bio line to copy.

use super::shared::{arg, cap, clean, plural, re_dyn, refuse_secret, set_prefs, think, today_of, tpl};
use crate::base::plugins::{add_brief_section, add_capability, add_cues, add_examples, add_rules, add_schema, Card};
use crate::prelude::*;

/* =====================================================================
 * 8. Ideas, sparks and the daily prompt
 * ===================================================================== */

/// Ideas are private: a key or seed phrase is still refused, but ordinary long sentences are not mistaken for one.
fn idea_secret(text: &str) -> Option<String> {
    if js_re!(r"\b(?:seed|recovery|mnemonic|private key|password)\b|\b(?:0x)?[0-9a-fA-F]{64}\b", "i").test(text) {
        refuse_secret(&[Some(text)])
    } else {
        None
    }
}

async fn idea_count(db: &Db, user_id: i64) -> Result<f64> {
    let r = db.one("SELECT count(*)::text AS n FROM crt_ideas WHERE user_id=$1", params![user_id]).await?;
    Ok(js_number(&r.map(|r| r.string("n")).unwrap_or_default()))
}

pub const SPARKS: [&str; 30] = [
    "Draw or describe the busiest street corner you passed today, from the point of view of someone selling something there.",
    "Make a piece using only three colours you can see from where you're sitting.",
    "Take a family recipe and turn its steps into a short poem or a four-panel comic.",
    "Pick an object in your home that's older than you and give it a voice for one page.",
    "Sketch or photograph ten hands doing ten different jobs.",
    "Rework something you made a year ago in a style you've never tried.",
    "Make a tiny map of a place that now only exists in your memory.",
    "Make the soundtrack of your commute: what does each stop sound like?",
    "Design a stamp for your neighbourhood. What would it celebrate?",
    "Take one sentence from the last voice note you got and build something around it.",
    "Draw a self-portrait using only shapes, no outlines.",
    "Make a piece about waiting: a bus stop, a queue, a loading screen.",
    "Pick a proverb from your language and illustrate it literally.",
    "Set a timer for 20 minutes, make something, and stop when it rings, finished or not.",
    "Describe today's weather as if it were a guest arriving at a party.",
    "Make a cover for an album that doesn't exist, named after the street you grew up on.",
    "Collect five textures from outside and turn them into a pattern.",
    "Write a letter from a market trader in Lagos to one in Seoul.",
    "Make a piece using only the colours of a fruit in season where you are.",
    "Draw the same cup five ways: quick, slow, huge, tiny, upside down.",
    "Write a two-line chorus about something small that annoyed you this week.",
    "Turn a receipt into a story: who bought these things, and why?",
    "Make a portrait of someone using only the things in their bag.",
    "Draw a building in your city as if it were alive and in a bad mood.",
    "Record 30 seconds of sound outside and make something that matches it.",
    "Make a piece about a festival from your childhood without showing a single person.",
    "Retell a folk tale from where you're from, set in the year 2080.",
    "Make one thing in a medium you're bad at, and enjoy being bad at it.",
    "Design a flag for your group of friends.",
    "Make a piece about the first light of the morning where you live.",
];
/// `[...s].reduce((h, c) => (h * 31 + c.charCodeAt(0)) >>> 0, 7)`: per code point, its first UTF-16 unit.
fn hash(s: &str) -> u64 {
    s.chars().fold(7u64, |h, ch| {
        let mut buf = [0u16; 2];
        let c = ch.encode_utf16(&mut buf)[0] as u64;
        (h * 31 + c) % 4_294_967_296
    })
}
pub fn spark_for(seed: &str) -> &'static str {
    SPARKS[(hash(seed) % SPARKS.len() as u64) as usize]
}

/* =====================================================================
 * 11. Portfolio shelf
 * ===================================================================== */

fn hosts() -> [(&'static JsRegex, &'static str); 31] {
    [
        (js_re!(r"behance\.net$"), "Behance"),
        (js_re!(r"instagram\.com$"), "Instagram"),
        (js_re!(r"foundation\.app$"), "Foundation"),
        (js_re!(r"objkt\.com$"), "objkt"),
        (js_re!(r"bandcamp\.com$"), "Bandcamp"),
        (js_re!(r"soundcloud\.com$"), "SoundCloud"),
        (js_re!(r"spotify\.com$"), "Spotify"),
        (js_re!(r"music\.apple\.com$"), "Apple Music"),
        (js_re!(r"(?:youtube\.com|youtu\.be)$"), "YouTube"),
        (js_re!(r"tiktok\.com$"), "TikTok"),
        (js_re!(r"(?:^|\.)(?:x|twitter)\.com$"), "X"),
        (js_re!(r"dribbble\.com$"), "Dribbble"),
        (js_re!(r"artstation\.com$"), "ArtStation"),
        (js_re!(r"linktr\.ee$"), "Linktree"),
        (js_re!(r"zora\.co$"), "Zora"),
        (js_re!(r"opensea\.io$"), "OpenSea"),
        (js_re!(r"magiceden\.(?:io|us)$"), "Magic Eden"),
        (js_re!(r"substack\.com$"), "Substack"),
        (js_re!(r"etsy\.com$"), "Etsy"),
        (js_re!(r"vimeo\.com$"), "Vimeo"),
        (js_re!(r"audiomack\.com$"), "Audiomack"),
        (js_re!(r"boomplay\.com$"), "Boomplay"),
        (js_re!(r"deviantart\.com$"), "DeviantArt"),
        (js_re!(r"cara\.app$"), "Cara"),
        (js_re!(r"github\.com$"), "GitHub"),
        (js_re!(r"pinterest\.\w+$"), "Pinterest"),
        (js_re!(r"patreon\.com$"), "Patreon"),
        (js_re!(r"ko-fi\.com$"), "Ko-fi"),
        (js_re!(r"medium\.com$"), "Medium"),
        (js_re!(r"threads\.net$"), "Threads"),
        (js_re!(r"superrare\.com$"), "SuperRare"),
    ]
}
const HANDLE_SITES: &[(&str, &str)] = &[
    ("instagram", "https://instagram.com/"),
    ("insta", "https://instagram.com/"),
    ("ig", "https://instagram.com/"),
    ("x", "https://x.com/"),
    ("twitter", "https://x.com/"),
    ("tiktok", "https://tiktok.com/@"),
    ("threads", "https://threads.net/@"),
    ("behance", "https://behance.net/"),
    ("dribbble", "https://dribbble.com/"),
    ("artstation", "https://artstation.com/"),
    ("soundcloud", "https://soundcloud.com/"),
    ("github", "https://github.com/"),
];
const LABELS: &[(&str, &str)] = &[
    ("portfolio", "Portfolio"),
    ("website", "Website"),
    ("site", "Website"),
    ("shop", "Shop"),
    ("store", "Shop"),
    ("insta", "Instagram"),
    ("ig", "Instagram"),
    ("twitter", "X"),
    ("x", "X"),
    ("kofi", "Ko-fi"),
    ("ko-fi", "Ko-fi"),
    ("apple music", "Apple Music"),
    ("linktree", "Linktree"),
];
fn lookup(table: &[(&str, &'static str)], k: &str) -> Option<&'static str> {
    table.iter().find(|(key, _)| *key == k).map(|(_, v)| *v)
}

pub fn label_for(url: &str, said: Option<&str>) -> String {
    let s = js_trim(&said.unwrap_or("").to_lowercase()).to_string();
    if !s.is_empty()
        && let Some(l) = lookup(LABELS, &s) {
            return l.to_string();
        }
    let host = url::Url::parse(url).ok().and_then(|u| u.host_str().map(|h| js_re!(r"^www\.").replace(h, ""))).unwrap_or_default();
    let known = hosts().iter().find(|(re, _)| re.test(&host)).map(|(_, l)| *l);
    if !s.is_empty() && known.is_none() {
        return cap(&s);
    }
    match known {
        Some(k) => k.to_string(),
        None if !s.is_empty() => cap(&s),
        None if !host.is_empty() => host,
        None => "Link".into(),
    }
}

/// "behance.net/ada" → "https://behance.net/ada"; "@ada" for Instagram → "https://instagram.com/ada". None when it isn't a link.
pub fn link_of(raw: &str, site: Option<&str>) -> Option<String> {
    let t = js_re!(r"[.,;]+$").replace(js_trim(raw), "");
    if let Some(h) = js_re!(r"^@([\w.]{1,40})$").exec(&t) {
        return lookup(HANDLE_SITES, &site.unwrap_or("").to_lowercase()).map(|base| format!("{base}{}", h.str(1)));
    }
    let u = if js_re!(r"^https?:\/\/", "i").test(&t) {
        t.clone()
    } else if js_re!(r"^(?:www\.)?[\w-]+(?:\.[\w-]+)+(?:\/\S*)?$", "i").test(&t) {
        format!("https://{t}")
    } else {
        return None;
    };
    let p = url::Url::parse(&u).ok()?;
    if p.scheme() == "https" || p.scheme() == "http" {
        Some(js_re!(r"\/$").replace(p.as_str(), ""))
    } else {
        None
    }
}
fn bare(u: &str) -> String {
    js_re!(r"^https?:\/\/(?:www\.)?", "i").replace(u, "")
}

/* ---------------- words ---------------- */

const SITES: &str = "portfolio|website|site|behance|instagram|insta|ig|foundation|objkt|bandcamp|soundcloud|spotify|youtube|tiktok|x|twitter|threads|dribbble|artstation|linktree|zora|opensea|superrare|substack|etsy|vimeo|audiomack|boomplay|apple music|deviantart|cara|shop|store|github|pinterest|patreon|ko-?fi|medium";
const URLISH: &str = "(https?:\\/\\/\\S+|@[\\w.]{1,40}|(?:www\\.)?[\\w-]+(?:\\.[\\w-]+)+(?:\\/\\S*)?)";
const MEDIA: &str = "art|drawing|painting|writing|poetry|photo|photography|music|song|songwriting|dance|design|film|illustration|sketch|sketching|story";

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    add_schema("CREATE TABLE IF NOT EXISTS crt_ideas (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), text TEXT NOT NULL, tag TEXT, created_at TIMESTAMPTZ DEFAULT now())");
    add_schema("CREATE TABLE IF NOT EXISTS crt_links (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), label TEXT NOT NULL, url TEXT NOT NULL, created_at TIMESTAMPTZ DEFAULT now(), UNIQUE (user_id, url))");

    let idea_add = Action::new("idea.add", 1, r#"Save a creative idea privately in the person's idea inbox (never shown in the brief or anywhere shared). `tag` is optional, like 'song' or 'zine'."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"text":{"type":"string","minLength":2,"maxLength":1000},"tag":{"type":"string","maxLength":30}},"required":["text"]}"#)
        .run(|a, ctx| async move {
            let text = arg(&a, "text").unwrap_or("").to_string();
            if let Some(bad) = idea_secret(&text) {
                bail!(bad);
            }
            let tag = arg(&a, "tag").filter(|t| !t.is_empty()).map(|t| clean(t).to_lowercase());
            let r = ctx.db.one("INSERT INTO crt_ideas (user_id, text, tag) VALUES ($1,$2,$3) RETURNING id", params![ctx.user.id, js_trim(&text), tag]).await?;
            let n = idea_count(&ctx.db, ctx.user.id).await?;
            Ok(ActionResult::reply(format!("Saved, just for you. That's {} in your inbox; say \"my ideas\" to see them.", plural(n, "idea", None))).with_undo(json!({ "id": r.map(|r| r.int("id")) })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM crt_ideas WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Idea taken out.".to_string())
        });

    let idea_list = Action::new("idea.list", 1, r#"Show the person's saved creative ideas, newest first. `tag` narrows to one kind (song, zine...)."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"tag":{"type":"string","maxLength":30}}}"#)
        .run(|a, ctx| async move {
            let tag = arg(&a, "tag").filter(|t| !t.is_empty());
            let sql = format!("SELECT text, tag, created_at FROM crt_ideas WHERE user_id=$1 {} ORDER BY id DESC LIMIT 10", if tag.is_some() { "AND tag ILIKE $2" } else { "" });
            let rows = match tag {
                Some(t) => ctx.db.query(&sql, params![ctx.user.id, format!("%{}%", clean(t))]).await?,
                None => ctx.db.query(&sql, params![ctx.user.id]).await?,
            };
            if rows.is_empty() {
                return Ok(ActionResult::reply("No ideas saved yet. Say \"idea: a zine about Lagos danfo drivers\" whenever one turns up, and it stays here, private."));
            }
            let n = idea_count(&ctx.db, ctx.user.id).await?;
            let head = if n > rows.len() as f64 { format!("Your {} newest of {} ideas:", rows.len(), js_num_str(n)) } else { format!("{}:", plural(n, "idea", None)) };
            let mut out = vec![head];
            out.extend(rows.iter().map(|r| format!("- {}{}", r.string("text"), r.str("tag").filter(|t| !t.is_empty()).map(|t| format!(" ({t})")).unwrap_or_default())));
            Ok(ActionResult::reply(out.join("\n")))
        });

    let idea_forget = Action::new("idea.forget", 1, r#"Delete all of the person's saved ideas, for good."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .run(|_a, ctx| async move {
            let rows = ctx.db.query("DELETE FROM crt_ideas WHERE user_id=$1 RETURNING id", params![ctx.user.id]).await?;
            Ok(ActionResult::reply(if rows.is_empty() { "There were no ideas to delete.".to_string() } else { format!("Deleted {}. They're gone for good.", plural(rows.len() as f64, "idea", None)) }))
        });

    let spark_get = Action::new("spark.get", 1, r#"Give the person one fresh creative prompt to get going (a spark), optionally for a medium like drawing, writing, music or photography."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"medium":{"type":"string","maxLength":40}}}"#)
        .run(|a, ctx| async move {
            let m = arg(&a, "medium").filter(|x| !x.is_empty()).map(clean).unwrap_or_default();
            let instr = format!(
                "Give one fresh, specific creative prompt{}, one or two sentences, doable in under an hour, rooted in ordinary life somewhere in the world. Only the prompt.",
                if m.is_empty() { String::new() } else { format!(" for {m}") }
            );
            let made = think(&ctx.db, &ctx.user, &instr, 120).await?;
            let spark = match made {
                Some(s) if !s.is_empty() && js_len(&s) < 400 => s,
                _ => spark_for(&format!("{}:{}", ctx.user.id, ctx.now.timestamp_millis())).to_string(),
            };
            let tail = if ctx.user.pref("crtPrompts") == &Value::Bool(true) { "" } else { " Want one every morning? Say \"a creative prompt every morning\"." };
            Ok(ActionResult::reply(format!("{spark}{tail}")))
        });

    let spark_daily = Action::new("spark.daily", 1, r#"Turn the daily creative prompt in the morning brief on or off."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"on":{"type":"boolean"}},"required":["on"]}"#)
        .run(|a, mut ctx| async move {
            let on = a["on"].as_bool().unwrap_or(false);
            let prev = ctx.user.pref("crtPrompts") == &Value::Bool(true);
            set_prefs(&ctx.db, &mut ctx.user, obj! { "crtPrompts" => on }).await?;
            let reply = if on {
                "A creative prompt in your brief every morning, starting tomorrow. Say \"stop the prompts\" whenever you've had enough."
            } else {
                "No more daily prompts. Say \"give me a spark\" any time you want one."
            };
            Ok(ActionResult::reply(reply).with_undo(json!({ "prev": prev })))
        })
        .undo(|p, mut ctx| async move {
            set_prefs(&ctx.db, &mut ctx.user, obj! { "crtPrompts" => p.get("prev").cloned() }).await?;
            Ok("Back how it was.".to_string())
        });

    add_brief_section("creative_prompt", 85.0, |_db, user, now, _opts| async move {
        if user.pref("crtPrompts") != &Value::Bool(true) {
            return Ok(vec![]);
        }
        Ok(vec![format!("Creative prompt: {} (Say \"stop the prompts\" to end these.)", spark_for(&format!("{}:{}", user.id, today_of(&user, now))))])
    });

    let links_add = Action::new("links.add", 1, r#"Keep one of the person's own portfolio or profile links (portfolio site, Behance, Instagram, Foundation, objkt, Bandcamp, SoundCloud...). `label` is what it is, if they said."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"url":{"type":"string","minLength":3,"maxLength":300},"label":{"type":"string","maxLength":30}},"required":["url"]}"#)
        .run(|a, ctx| async move {
            let raw = arg(&a, "url").unwrap_or("");
            let said = arg(&a, "label");
            let Some(url) = link_of(raw, said) else {
                let t = js_trim(raw);
                if js_re!(r"^@").test(t) {
                    bail!("Which site is {t} on? Say it like \"my instagram is {t}\".");
                }
                bail!("That doesn't look like a link. Send it like https://behance.net/yourname.");
            };
            let label = label_for(&url, said);
            let r = ctx
                .db
                .one("INSERT INTO crt_links (user_id, label, url) VALUES ($1,$2,$3) ON CONFLICT (user_id, url) DO UPDATE SET label=EXCLUDED.label RETURNING id", params![ctx.user.id, label.clone(), url.clone()])
                .await?;
            Ok(ActionResult::reply(format!("{label}: `{}`, on your shelf. Say \"my links\" for all of them and a bio line to copy.", bare(&url))).with_undo(json!({ "id": r.map(|r| r.int("id")) })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM crt_links WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Link taken off.".to_string())
        });

    let links_show = Action::new("links.show", 1, r#"Show the person's portfolio and profile links and a short bio line they can copy into a profile, an application or an email signature."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .run(|_a, ctx| async move {
            let rows = ctx.db.query("SELECT label, url FROM crt_links WHERE user_id=$1 ORDER BY id", params![ctx.user.id]).await?;
            let bio = ctx.user.pref("crtBio").as_str().unwrap_or("").to_string();
            if rows.is_empty() && bio.is_empty() {
                return Ok(ActionResult::reply("No links kept yet. Say \"my portfolio is https://...\" or \"my instagram is @yourname\", and \"bio: illustrator in Lagos drawing city life\" for a line to copy."));
            }
            let name = ctx.user.name.clone().unwrap_or_default();
            let who = if !bio.is_empty() {
                let first = name.split(' ').next().unwrap_or("").to_lowercase();
                if !name.is_empty() && !bio.to_lowercase().contains(first.as_str()) {
                    format!("{name}, {}{}", js_slice(&bio, 0, Some(1)).to_lowercase(), js_slice(&bio, 1, None))
                } else {
                    cap(&bio)
                }
            } else {
                name.clone()
            };
            let urls = rows.iter().take(3).map(|r| bare(&r.string("url"))).collect::<Vec<_>>().join(" · ");
            let line = [who, urls].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(". ");
            let line = js_re!(r"\.\.", "g").replace(&line, ".");
            let mut out: Vec<String> = rows.iter().map(|r| format!("- {}: {}", r.string("label"), r.string("url"))).collect();
            out.extend([String::new(), "A line to copy:".into(), String::new(), format!("```\n{line}\n```")]);
            if bio.is_empty() {
                out.extend([String::new(), "Add a short bio with \"bio: ...\" and I'll put it in.".into()]);
            }
            Ok(ActionResult::reply(js_re!(r"^\n+").replace(&out.join("\n"), "")))
        });

    let links_bio = Action::new("links.bio", 1, r#"Set the person's short artist bio, used in the copyable bio line with their links."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"bio":{"type":"string","minLength":2,"maxLength":300}},"required":["bio"]}"#)
        .run(|a, mut ctx| async move {
            let raw = arg(&a, "bio").unwrap_or("").to_string();
            if let Some(bad) = refuse_secret(&[Some(&raw)]) {
                bail!(bad);
            }
            let prev = ctx.user.pref("crtBio").clone();
            let bio = js_re!(r"\.$").replace(js_trim(&raw), "");
            set_prefs(&ctx.db, &mut ctx.user, obj! { "crtBio" => bio.clone() }).await?;
            Ok(ActionResult::reply(format!("Bio kept: \"{bio}\". Say \"my links\" to see it with your links, ready to copy.")).with_undo(json!({ "prev": prev })))
        })
        .undo(|p, mut ctx| async move {
            set_prefs(&ctx.db, &mut ctx.user, obj! { "crtBio" => p.get("prev").cloned() }).await?;
            Ok("Bio back how it was.".to_string())
        });

    let links_remove = Action::new("links.remove", 1, r#"Remove one of the person's portfolio links, by its site or label (Behance, Instagram, portfolio...)."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"match":{"type":"string","minLength":1,"maxLength":60}},"required":["match"]}"#)
        .run(|a, ctx| async move {
            let m = arg(&a, "match").unwrap_or("");
            let q = clean(m).to_lowercase();
            let rows = ctx.db.query("SELECT id, label, url FROM crt_links WHERE user_id=$1", params![ctx.user.id]).await?;
            let want = lookup(LABELS, &q).map(|l| l.to_lowercase()).unwrap_or_else(|| q.clone());
            let hit = rows.iter().find(|r| r.string("label").to_lowercase() == want).or_else(|| rows.iter().find(|r| r.string("url").to_lowercase().contains(q.as_str())));
            let Some(hit) = hit else { bail!("I don't have a {} link. Say \"my links\" to see them.", clean(m)) };
            ctx.db.query("DELETE FROM crt_links WHERE id=$1", params![hit.int("id")]).await?;
            Ok(ActionResult::reply(format!("{} link removed.", hit.string("label"))).with_undo(hit.to_json()))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("INSERT INTO crt_links (user_id, label, url) VALUES ($1,$2,$3) ON CONFLICT DO NOTHING", params![ctx.user.id, &p["label"], &p["url"]]).await?;
            Ok("Link back on your shelf.".to_string())
        });

    crate::policy::registry::register(vec![idea_add, idea_list, idea_forget, spark_get, spark_daily, links_add, links_show, links_bio, links_remove]);

    /* ---------------- words ---------------- */

    let vars: &[(&str, &str)] = &[("SITES", SITES), ("URLISH", URLISH), ("MEDIA", MEDIA)];
    add_rules(vec![
        rule(js_re!(r"^(?:new\s+|save\s+(?:this|an?)\s+)?idea(?:\s+for\s+(?:a\s+|an\s+|my\s+)?([\p{L}\s'-]{2,30}?))?\s*:\s*(.{2,})$", "iu"), |m| {
            Some(Intent::new("idea.add", obj! { "text" => m.s(2), "tag" => m.s(1).filter(|x| !x.is_empty()) }))
        }),
        rule(js_re!(r"^i\s+(?:have|had|got|just had)\s+an?\s+idea(?:\s+for\s+(?:a\s+|an\s+|my\s+)?([\p{L}\s'-]{2,30}?))?\s*[:,-]\s*(.{2,})$", "iu"), |m| {
            Some(Intent::new("idea.add", obj! { "text" => m.s(2), "tag" => m.s(1).filter(|x| !x.is_empty()) }))
        }),
        rule(js_re!(r"^(?:my\s+|show\s+my\s+|list\s+my\s+)?(?:ideas|idea inbox|idea list)(?:\s+for\s+(.+))?$", "i"), |m| Some(Intent::new("idea.list", obj! { "tag" => m.s(1).filter(|x| !x.is_empty()) }))),
        rule(js_re!(r"^(?:delete|forget|clear|wipe|erase)\s+(?:all\s+)?(?:of\s+)?my\s+(?:saved\s+)?ideas$", "i"), |_| Some(Intent::bare("idea.forget"))),
        rule(
            re_dyn(
                tpl(r"^(?:send me |give me |i want |i'?d like )?(?:a\s+)?(?:daily\s+)?(?:creative|${MEDIA})?\s*prompts?\s+(?:every|each)\s+(?:morning|day)$|^(?:daily|morning)\s+(?:creative\s+)?prompts?(?:\s+on)?$|^(?:turn on|start)\s+(?:the\s+)?(?:daily\s+)?(?:creative\s+)?prompts$", vars),
                "i",
            ),
            |_| Some(Intent::new("spark.daily", obj! { "on" => true })),
        ),
        rule(js_re!(r"^(?:stop|no more|turn off|pause|end)\s+(?:the\s+|my\s+)?(?:daily\s+)?(?:creative\s+)?prompts$|^(?:daily\s+|creative\s+)?prompts\s+off$", "i"), |_| {
            Some(Intent::new("spark.daily", obj! { "on" => false }))
        }),
        rule(
            re_dyn(tpl(r"^(?:give me |send me |i need |got |hit me with )?(?:a\s+|another\s+)?(?:creative\s+)?(?:spark|(?:(?:creative|${MEDIA})\s+)?prompt)(?:\s+(?:for|about)\s+(.+?))?\??$", vars), "i"),
            |m| Some(Intent::new("spark.get", obj! { "medium" => m.s(1).filter(|x| !x.is_empty()) })),
        ),
        rule(re_dyn(tpl(r"^(?:give me |send me |i need )(?:a\s+)?(${MEDIA})\s+(?:prompt|spark)\??$", vars), "i"), |m| Some(Intent::new("spark.get", obj! { "medium" => m.s(1) }))),
        rule(js_re!(r"^(?:i'?m|i am|i feel|feeling)\s+(?:creatively\s+(?:stuck|blocked|dry)|(?:stuck|blocked)\s+creatively|uninspired)$|^(?:i\s+have\s+|i'?ve\s+got\s+)?(?:art|creative|writer'?s)\s+block$", "i"), |_| {
            Some(Intent::bare("spark.get"))
        }),
        rule(re_dyn(tpl(r"^my\s+(${SITES})(?:\s+(?:link|page|profile|account|url|handle))?\s+is\s+${URLISH}$", vars), "i"), |m| Some(Intent::new("links.add", obj! { "url" => m.s(2), "label" => m.s(1) }))),
        rule(re_dyn(tpl(r"^(?:add|save)\s+(?:my\s+)?(?:portfolio\s+)?link:?\s+${URLISH}(?:\s+(?:as|for)\s+(?:my\s+)?(.+))?$", vars), "i"), |m| {
            Some(Intent::new("links.add", obj! { "url" => m.s(1), "label" => m.s(2).filter(|x| !x.is_empty()) }))
        }),
        rule(js_re!(r"^(?:my\s+|show\s+my\s+)?(?:links|portfolio links|creative links|link in bio|bio links|bio line|artist bio)$|^my\s+bio$", "i"), |_| Some(Intent::bare("links.show"))),
        rule(js_re!(r"^(?:my\s+)?(?:artist\s+|short\s+)?bio(?:\s+is)?\s*:\s*(.{2,})$|^my\s+(?:artist\s+|short\s+)?bio\s+is\s+(.{2,})$", "i"), |m| {
            Some(Intent::new("links.bio", obj! { "bio" => m.s(1).or_else(|| m.s(2)) }))
        }),
        rule(re_dyn(tpl(r"^(?:remove|delete|drop)\s+(?:my\s+|the\s+)?(${SITES})\s+link$", vars), "i"), |m| Some(Intent::new("links.remove", obj! { "match" => m.s(1) }))),
    ]);

    add_examples("idea.add", &["idea: a zine about Lagos danfo drivers", "idea for a song: the last bus out of São Paulo", "I had an idea: paint the Seoul subway map as a river"]);
    add_examples("idea.list", &["my ideas", "my ideas for song"]);
    add_examples("idea.forget", &["delete my ideas"]);
    add_examples("spark.get", &["give me a spark", "writing prompt", "I'm creatively stuck", "give me a drawing prompt"]);
    add_examples("spark.daily", &["a creative prompt every morning", "stop the prompts"]);
    add_examples("links.add", &["my portfolio is https://adaobi.art", "my behance is behance.net/adaobi", "my instagram is @adaobi.draws", "add link https://foundation.app/@adaobi"]);
    add_examples("links.show", &["my links", "my bio"]);
    add_examples("links.bio", &["bio: illustrator in Lagos drawing city life", "my bio is painter and muralist based in Berlin"]);
    add_examples("links.remove", &["remove my behance link"]);

    add_cues("idea", &["idea", "ideas", "idea inbox", "save this idea"]);
    add_cues("spark", &["spark", "prompt", "creative prompt", "stuck", "art block", "writer's block", "uninspired", "inspiration"]);
    add_cues("links", &["portfolio", "my links", "behance", "instagram", "bandcamp", "foundation", "objkt", "bio", "link in bio"]);

    add_capability(
        Card {
            key: "ideaslinks".into(),
            name: "Ideas, sparks and your links".into(),
            cues: ["idea", "ideas", "spark", "prompt", "stuck", "art block", "portfolio", "links", "bio", "behance", "instagram", "bandcamp"].map(String::from).to_vec(),
            what: "Drop ideas in a private inbox the moment they turn up and see them later. Ask for a spark when you're stuck, or get a creative prompt in your morning brief. Keep your portfolio and profile links in one place with a short bio line ready to copy.".into(),
            say: ["idea: a zine about Lagos danfo drivers", "my ideas", "give me a spark", "a creative prompt every morning", "my portfolio is https://...", "my instagram is @yourname", "my links"].map(String::from).to_vec(),
            then: "Ideas never appear in the brief or anywhere shared. The daily prompt is opt in; \"stop the prompts\" ends it.".into(),
            limits: None,
        },
        "Creative and NFTs",
    );
}
