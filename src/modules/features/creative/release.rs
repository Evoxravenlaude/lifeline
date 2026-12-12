//! Port of `lifeline-ts/src/modules/features/creative/release.ts` (285 lines of TypeScript).
//!
//! Releases and drops: "releasing my single Lagos Nights on 12 Dec" builds a backward checklist with
//! dates (music, books, NFT collections and a generic plan for shows, films, zines and the rest),
//! ticked off in words or with a button, with a brief line when a step is due.
//! Practice time: "drew for 45 minutes", "wrote 800 words", weekly totals and a kind run where one
//! rest day a week never breaks it, and streak freezes cover a missed day (the same rules as streakOf in src/modules/life.ts). No shame, ever.

use super::shared::{add_brief_items, add_cr_button, add_days, add_pinger, arg, argf, by_name, cap, clean, ensure_daily, locale_num, parse_day, re_dyn, refuse_secret, say_day, short_day, today_of, tpl, BriefItem, SweepItem};
use crate::base::plugins::{add_capability, add_cues, add_examples, add_rules, add_schema, ButtonReply, Card};
use crate::modules::life::{streak_note, streak_of};
use crate::prelude::*;

/* =====================================================================
 * 7. Release and drop planner
 * ===================================================================== */

/// "music" | "book" | "nft" | "other".
pub type Kind = &'static str;

/// "for shopping", "for tomorrow", "for my boss": a list, a day or a person, not a release.
fn not_release() -> &'static JsRegex {
    js_re!(r"^(?:the\s+|my\s+|our\s+)?(?:shopping|groceries|todo|to-?do|list|tomorrow|today|tonight|morning|evening|work|school|class|boss|manager|team|client|mum|mom|dad|kids|family|week|weekend|meeting|exam|test|homework|dinner|lunch|breakfast|party|trip|holiday)\b", "i")
}
fn tick(step: &str, title: &str) -> Option<Intent> {
    if not_release().test(js_trim(title)) {
        None
    } else {
        Some(Intent::new("release.tick", obj! { "step" => step, "title" => title }))
    }
}

/// Days before (negative) or after release day, and the step. Generic across countries and platforms.
pub const PLANS: [(Kind, &[(i64, &str)]); 4] = [
    (
        "music",
        &[
            (-35, "artwork done"),
            (-28, "upload to your distributor (4 weeks ahead leaves time for editorial pitching)"),
            (-21, "pitch to playlist editors"),
            (-21, "pre-save link live"),
            (-10, "teaser clip out"),
            (-7, "announce the date"),
            (0, "release day: share the link everywhere"),
            (2, "thank-you post"),
        ],
    ),
    (
        "book",
        &[(-60, "cover final"), (-45, "advance copies to reviewers"), (-30, "pre-order page live"), (-21, "announce the launch"), (-14, "launch event planned"), (-3, "reminder post"), (0, "launch day"), (3, "thank-you post")],
    ),
    (
        "nft",
        &[
            (-21, "art final"),
            (-14, "contract and metadata checked on a testnet"),
            (-10, "allowlist open"),
            (-7, "announce the date and price"),
            (-3, "allowlist closes"),
            (-1, "official mint link shared from your own accounts"),
            (0, "mint day"),
            (2, "reveal"),
        ],
    ),
    ("other", &[(-21, "final work done"), (-14, "announce it"), (-7, "teaser out"), (-1, "reminder post"), (0, "launch day"), (2, "thank-you post")]),
];
fn plan_of(kind: &str) -> &'static [(i64, &'static str)] {
    PLANS.iter().find(|(k, _)| *k == kind).map(|(_, p)| *p).unwrap_or(&[])
}

pub const STEP_WORD: &[(&str, &str)] = &[
    ("artwork", "artwork"),
    ("upload", "upload"),
    ("distributor", "upload"),
    ("pitch", "pitch"),
    ("presave", "pre-save"),
    ("pre-save", "pre-save"),
    ("teaser", "teaser"),
    ("announce", "announce"),
    ("cover", "cover"),
    ("reviewers", "advance copies"),
    ("arc", "advance copies"),
    ("pre-order", "pre-order"),
    ("preorder", "pre-order"),
    ("contract", "contract"),
    ("metadata", "contract"),
    ("allowlist", "allowlist"),
    ("art", "art final"),
    ("reveal", "reveal"),
];
fn step_word(w: &str) -> Option<&'static str> {
    STEP_WORD.iter().find(|(k, _)| *k == w).map(|(_, v)| *v)
}

pub fn kind_of(word: Option<&str>) -> Kind {
    let w = word.unwrap_or("").to_lowercase();
    if js_re!(r"single|ep\b|album|mixtape|track|song|record|lp\b|beat tape").test(&w) {
        return "music";
    }
    if js_re!(r"book|novel|memoir|poetry collection|anthology|comic|graphic novel").test(&w) {
        return "book";
    }
    if js_re!(r"nft|drop|pfp|generative|1\/1|edition").test(&w) {
        return "nft";
    }
    "other"
}

#[derive(Debug, Clone)]
#[allow(dead_code)] // the full row, as the TS type declares it
struct Step {
    id: i64,
    release_id: i64,
    label: String,
    due: String,
    done_on: Option<String>,
    title: Option<String>,
}
impl Step {
    fn from_row(r: &Row) -> Step {
        Step { id: r.int("id"), release_id: r.int("release_id"), label: r.string("label"), due: r.string("due"), done_on: r.str("done_on"), title: r.str("title") }
    }
}
#[derive(Debug, Clone)]
struct Rel {
    id: i64,
    title: String,
    on_date: String,
}
async fn rels_of(db: &Db, user_id: i64) -> Result<Vec<Rel>> {
    let rows = db.query("SELECT id, title, kind, to_char(on_date, 'YYYY-MM-DD') AS on_date FROM crt_releases WHERE user_id=$1 AND active ORDER BY on_date", params![user_id]).await?;
    Ok(rows.iter().map(|r| Rel { id: r.int("id"), title: r.string("title"), on_date: r.string("on_date") }).collect())
}
async fn steps_of(db: &Db, release_id: i64) -> Result<Vec<Step>> {
    let rows = db
        .query(
            "SELECT id, release_id, label, to_char(due, 'YYYY-MM-DD') AS due, ord, to_char(done_on, 'YYYY-MM-DD') AS done_on FROM crt_release_steps WHERE release_id=$1 ORDER BY due, ord",
            params![release_id],
        )
        .await?;
    Ok(rows.iter().map(Step::from_row).collect())
}
fn short(label: &str) -> String {
    js_re!(r"\s*\(.*\)$").replace(label, "")
}
fn has(s: &Option<String>) -> bool {
    s.as_deref().is_some_and(|x| !x.is_empty())
}

async fn tick_step(db: &Db, user_id: i64, step_id: f64, today: &str) -> Result<String> {
    let s = db
        .one(
            "SELECT s.id, s.label, r.title, to_char(r.on_date, 'YYYY-MM-DD') AS on_date, s.release_id FROM crt_release_steps s JOIN crt_releases r ON r.id=s.release_id WHERE s.id=$1 AND s.user_id=$2",
            params![step_id, user_id],
        )
        .await?;
    let Some(s) = s else { return Ok("That step isn't there any more. Say \"my releases\" to see your plans.".into()) };
    db.query("UPDATE crt_release_steps SET done_on=$2 WHERE id=$1", params![step_id, today]).await?;
    let next = steps_of(db, s.int("release_id")).await?.into_iter().find(|x| !has(&x.done_on));
    let tail = match next {
        Some(n) => format!(" Next: {}, {}.", short(&n.label), if n.due.as_str() <= today { "today".to_string() } else { format!("by {}", short_day(&n.due)) }),
        None => " That's the whole plan.".into(),
    };
    Ok(format!("{}: {}, ticked.{tail}", s.string("title"), short(&s.string("label"))))
}

async fn due_steps(db: &Db, user_id: i64, today: &str) -> Result<Vec<Step>> {
    let rows = db
        .query(
            "SELECT s.id, s.release_id, s.label, to_char(s.due, 'YYYY-MM-DD') AS due, s.ord, r.title FROM crt_release_steps s JOIN crt_releases r ON r.id=s.release_id WHERE s.user_id=$1 AND r.active AND s.done_on IS NULL AND s.due <= $2::date AND r.on_date >= $2::date - 7 ORDER BY s.due, s.ord",
            params![user_id, today],
        )
        .await?;
    Ok(rows.iter().map(Step::from_row).collect())
}

/* =====================================================================
 * 9. Practice time
 * ===================================================================== */

const VERB: &[(&str, &str)] = &[
    ("drew", "drawing"),
    ("sketched", "sketching"),
    ("painted", "painting"),
    ("inked", "inking"),
    ("sculpted", "sculpting"),
    ("wrote", "writing"),
    ("journaled", "journaling"),
    ("journalled", "journaling"),
    ("composed", "composing"),
    ("produced", "producing"),
    ("recorded", "recording"),
    ("edited", "editing"),
    ("designed", "design"),
    ("animated", "animation"),
    ("knitted", "knitting"),
    ("crocheted", "crochet"),
    ("sewed", "sewing"),
    ("sewn", "sewing"),
    ("danced", "dance"),
    ("sang", "singing"),
    ("rehearsed", "rehearsal"),
    ("practised", "practice"),
    ("practiced", "practice"),
    ("played", "practice"),
    ("shot", "shooting"),
    ("photographed", "photography"),
    ("modelled", "modelling"),
    ("modeled", "modelling"),
    ("beatboxed", "beatboxing"),
];
fn verb(v: &str) -> String {
    VERB.iter().find(|(k, _)| *k == v).map(|(_, x)| x.to_string()).unwrap_or_else(|| v.to_string())
}

/// "45 minutes", "2 hours", "1h30", "an hour", "half an hour", "1.5 hrs", "90 min".
pub fn minutes_of(text: &str) -> Option<f64> {
    let t = js_trim(&text.to_lowercase()).to_string();
    if js_re!(r"^(?:an?|one) hour$").test(&t) {
        return Some(60.0);
    }
    if js_re!(r"^half an hour$").test(&t) {
        return Some(30.0);
    }
    if js_re!(r"^(?:an?|one) hour and a half$").test(&t) {
        return Some(90.0);
    }
    if let Some(m) = js_re!(r"^(\d+(?:\.\d+)?)\s*(?:h|hrs?|hours?)(?:\s*(?:and\s*)?(\d{1,2})\s*(?:m|mins?|minutes?)?)?$").exec(&t) {
        return Some(js_round(js_number(m.str(1)) * 60.0 + m.get(2).map(js_number).unwrap_or(0.0)));
    }
    js_re!(r"^(\d{1,4})\s*(?:m|mins?|minutes?)$").exec(&t).map(|n| js_number(n.str(1)))
}
const DUR: &str = "((?:\\d+(?:\\.\\d+)?\\s*(?:h|hrs?|hours?)(?:\\s*(?:and\\s*)?\\d{1,2}\\s*(?:m|mins?|minutes?)?)?)|(?:\\d{1,4}\\s*(?:m|mins?|minutes?))|(?:an?|one) hour(?: and a half)?|half an hour)";
fn hm(mins: f64) -> String {
    let h = (mins / 60.0).floor();
    let m = mins % 60.0;
    if h != 0.0 {
        format!("{} hour{}{}", js_num_str(h), if h == 1.0 { "" } else { "s" }, if m != 0.0 && !m.is_nan() { format!(" {} minutes", js_num_str(m)) } else { String::new() })
    } else {
        format!("{} minute{}", js_num_str(m), if m == 1.0 { "" } else { "s" })
    }
}

/// This week (the last 7 days) and the run, said kindly.
#[allow(dead_code)]
struct Summary {
    line: String,
    minutes: f64,
    words: f64,
    days: usize,
    run: i64,
}
async fn summary(db: &Db, user_id: i64, today: &str) -> Result<Summary> {
    let week = db
        .query("SELECT minutes, words, to_char(day, 'YYYY-MM-DD') AS day, activity FROM crt_practice WHERE user_id=$1 AND day > $2::date - 7 AND day <= $2::date", params![user_id, today])
        .await?;
    let days: Vec<String> = db
        .query("SELECT DISTINCT to_char(day, 'YYYY-MM-DD') AS day FROM crt_practice WHERE user_id=$1 AND day <= $2::date ORDER BY day DESC LIMIT 800", params![user_id, today])
        .await?
        .iter()
        .map(|r| r.string("day"))
        .collect();
    let minutes: f64 = week.iter().map(|r| r.i64("minutes").unwrap_or(0) as f64).sum();
    let words: f64 = week.iter().map(|r| r.i64("words").unwrap_or(0) as f64).sum();
    let mut seen: Vec<String> = Vec::new();
    for r in &week {
        let d = r.string("day");
        if !seen.contains(&d) {
            seen.push(d);
        }
    }
    let n_days = seen.len();
    let st = if days.iter().any(|d| d == today) { Some(streak_of(&days, today, &[])) } else { None };
    let totals = [if minutes != 0.0 { hm(minutes) } else { String::new() }, if words != 0.0 { format!("{} words", locale_num(words, 3)) } else { String::new() }]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" and ");
    let run = match &st {
        Some(s) if s.run >= 2 => format!(" {} days running.{}", s.run, streak_note(s)),
        _ => String::new(),
    };
    Ok(Summary {
        line: format!("This week: {totals} across {}.{run}", if n_days == 1 { "1 day".to_string() } else { format!("{n_days} days") }),
        minutes,
        words,
        days: n_days,
        run: st.map(|s| s.run).unwrap_or(0),
    })
}

/* ---------------- words ---------------- */

const RKIND: &str = "(single|ep|album|mixtape|beat tape|track|song|record|lp|book|novel|memoir|poetry collection|comic|graphic novel|zine|nft collection|nft drop|nft|collection|pfp collection|drop|film|short film|documentary|music video|video|podcast|game|show|exhibition|solo show|play|photo book|photobook|clothing line|collection drop)";
const RDATE: &str = "((?=.*?(?:\\d|\\b(?:jan|feb|mar|apr|may|jun|jul|aug|sep|sept|oct|nov|dec|next|tomorrow|mon|tue|wed|thu|fri|sat|sun)[a-z]*\\b)).+)";
fn rel_rule(m: &Caps, kind_at: usize, title_at: usize, date_at: usize) -> Option<Intent> {
    let kind = m.str(kind_at);
    let t = js_trim(m.str(title_at)).to_string();
    let shown = js_re!(r"\bnft\b").replace(&kind.to_lowercase(), "NFT");
    let shown = js_re!(r"^(ep|lp)$").replace_with(&shown, |x| x.full().to_uppercase());
    let title = if t.is_empty() { format!("your {shown}") } else { t };
    Some(Intent::new("release.add", obj! { "title" => title, "kind" => kind, "date" => m.s(date_at) }))
}
const PRACTICE_VERBS: &str = "drew|sketched|painted|inked|sculpted|wrote|journall?ed|composed|produced|recorded|edited|designed|animated|knitted|crocheted|sewed|sewn|danced|sang|rehearsed|practi[sc]ed|beatboxed|photographed";
const INSTRUMENTS: &str = "guitar|piano|keys|keyboard|drums|violin|viola|bass|sax|saxophone|cello|flute|trumpet|trombone|ukulele|uke|kora|talking drum|djembe|organ|harp|clarinet|oboe|mandolin|banjo|sitar|tabla|oud|erhu|gayageum|berimbau|cavaquinho|accordion";

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    add_schema("CREATE TABLE IF NOT EXISTS crt_releases (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), title TEXT NOT NULL, kind TEXT NOT NULL, on_date DATE NOT NULL, active BOOLEAN NOT NULL DEFAULT true, created_at TIMESTAMPTZ DEFAULT now())");
    add_schema("CREATE TABLE IF NOT EXISTS crt_release_steps (id SERIAL PRIMARY KEY, release_id INT NOT NULL REFERENCES crt_releases(id) ON DELETE CASCADE, user_id INT NOT NULL REFERENCES users(id), label TEXT NOT NULL, due DATE NOT NULL, ord INT NOT NULL, done_on DATE)");
    add_schema("CREATE TABLE IF NOT EXISTS crt_practice (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), activity TEXT NOT NULL, minutes INT, words INT, day DATE NOT NULL, created_at TIMESTAMPTZ DEFAULT now())");
    add_schema("CREATE INDEX IF NOT EXISTS crt_practice_user ON crt_practice (user_id, day)");

    let release_add = Action::new("release.add", 1, r#"Plan a release or launch backwards from its date with a dated checklist: music (single, EP, album), a book, an NFT collection drop, or anything else (a show, film, zine, podcast). Steps already in the past are set for today. Saying the same title again moves the date."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"title":{"type":"string","minLength":1,"maxLength":100},"kind":{"type":"string","maxLength":40},"date":{"type":"string","minLength":1,"maxLength":60}},"required":["title","date"]}"#)
        .run(|a, ctx| async move {
            let a_title = arg(&a, "title").unwrap_or("").to_string();
            if let Some(bad) = refuse_secret(&[Some(&a_title)]) {
                bail!(bad);
            }
            let date = arg(&a, "date").unwrap_or("");
            let Some(on) = parse_day(date, &ctx.user, ctx.now) else { bail!("I couldn't read a date in \"{date}\". When does it come out?") };
            let today = today_of(&ctx.user, ctx.now);
            if on < today {
                bail!("That date has already passed. When does it come out?");
            }
            let kind = kind_of(Some(arg(&a, "kind").unwrap_or(&a_title)));
            let title = if js_re!(r"^your\s", "i").test(js_trim(&a_title)) { cap(js_trim(&a_title)) } else { cap(&clean(&a_title)) };
            let prev = rels_of(&ctx.db, ctx.user.id).await?.into_iter().find(|r| r.title.to_lowercase() == title.to_lowercase());
            let done_before: Vec<String> = match &prev {
                Some(p) => steps_of(&ctx.db, p.id).await?.into_iter().filter(|s| has(&s.done_on)).map(|s| s.label).collect(),
                None => Vec::new(),
            };
            if let Some(p) = &prev {
                ctx.db.query("UPDATE crt_releases SET active=false WHERE id=$1", params![p.id]).await?;
            }
            let id = ctx
                .db
                .one("INSERT INTO crt_releases (user_id, title, kind, on_date) VALUES ($1,$2,$3,$4) RETURNING id", params![ctx.user.id, title.clone(), kind, on.clone()])
                .await?
                .ok_or_else(|| anyhow!("no id returned"))?
                .int("id");
            let mut squeezed = 0;
            for (i, (off, label)) in plan_of(kind).iter().enumerate() {
                let mut due = add_days(&on, *off);
                if due < today {
                    due = today.clone();
                    squeezed += 1;
                }
                let done_on = if done_before.iter().any(|l| l == label) { Some(today.clone()) } else { None };
                ctx.db
                    .query("INSERT INTO crt_release_steps (release_id, user_id, label, due, ord, done_on) VALUES ($1,$2,$3,$4,$5,$6)", params![id, ctx.user.id, *label, due, i as i64, done_on])
                    .await?;
            }
            ensure_daily(&ctx.db, &ctx.user).await?;
            let steps = steps_of(&ctx.db, id).await?;
            let mut lines = vec![format!("{title}, out {}. Your plan:", say_day(&on, &ctx.user, ctx.now))];
            lines.extend(steps.iter().map(|s| format!("- {}: {}{}", short_day(&s.due), s.label, if has(&s.done_on) { " (done)" } else { "" })));
            let tight = if squeezed != 0 {
                format!(
                    " {} already due, so {} set for today; do what fits and skip the rest.",
                    if squeezed == 1 { "One step is".to_string() } else { format!("{squeezed} steps are") },
                    if squeezed == 1 { "it's" } else { "they're" }
                )
            } else {
                String::new()
            };
            let first = steps.iter().find(|s| !has(&s.done_on)).map(|s| s.label.clone()).unwrap_or_else(|| "artwork".into());
            let first = short(&first).split(' ').next().unwrap_or("").to_string();
            lines.push(String::new());
            lines.push(format!("I'll put each step in your brief on its day.{tight} Say \"tick {first} for {title}\" as you go."));
            Ok(ActionResult::reply(lines.join("\n")).with_undo(json!({ "id": id, "prev": prev.map(|p| p.id) })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM crt_releases WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            if truthy(&p["prev"]) {
                ctx.db.query("UPDATE crt_releases SET active=true WHERE id=$1 AND user_id=$2", params![&p["prev"], ctx.user.id]).await?;
            }
            Ok("Plan taken back.".to_string())
        });

    let release_tick = Action::new("release.tick", 1, r#"Tick off a step of a release plan ('artwork', 'upload', 'teaser', 'announce', 'allowlist'...). `title` picks the release when there's more than one."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"step":{"type":"string","minLength":1,"maxLength":80},"title":{"type":"string","maxLength":100}},"required":["step"]}"#)
        .run(|a, ctx| async move {
            let rels = rels_of(&ctx.db, ctx.user.id).await?;
            if rels.is_empty() {
                bail!("You don't have a release plan yet. Say \"releasing my single Lagos Nights on 12 Dec\" to make one.");
            }
            let a_title = arg(&a, "title").filter(|t| !t.is_empty());
            let pick = match a_title {
                Some(t) => by_name(&rels, |r: &Rel| vec![Some(r.title.clone())], t),
                None => rels.clone(),
            };
            if let (Some(t), true) = (a_title, pick.is_empty()) {
                bail!("I don't have a release called {}. Say \"my releases\" to see them.", clean(t));
            }
            let step = arg(&a, "step").unwrap_or("");
            let w = clean(step).to_lowercase();
            let word = step_word(&w).map(str::to_string).unwrap_or(w);
            for r in &pick {
                let steps: Vec<Step> = steps_of(&ctx.db, r.id).await?.into_iter().filter(|s| !has(&s.done_on)).collect();
                let s = steps.iter().find(|x| x.label.to_lowercase().starts_with(word.as_str())).or_else(|| steps.iter().find(|x| x.label.to_lowercase().contains(word.as_str())));
                if let Some(s) = s {
                    let reply = tick_step(&ctx.db, ctx.user.id, s.id as f64, &today_of(&ctx.user, ctx.now)).await?;
                    return Ok(ActionResult::reply(reply).with_undo(json!({ "id": s.id })));
                }
            }
            bail!("I couldn't find a step like \"{}\"{}. Say \"my releases\" to see the steps.", clean(step), if pick.len() == 1 { format!(" for {}", pick[0].title) } else { String::new() });
        })
        .undo(|p, ctx| async move {
            ctx.db.query("UPDATE crt_release_steps SET done_on=NULL WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Unticked.".to_string())
        });

    let release_list = Action::new("release.list", 1, r#"Show the person's release and launch plans with each step's date and what's done."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"title":{"type":"string","maxLength":100}}}"#)
        .run(|a, ctx| async move {
            let mut rels = rels_of(&ctx.db, ctx.user.id).await?;
            let a_title = arg(&a, "title").filter(|t| !t.is_empty());
            if let Some(t) = a_title {
                rels = by_name(&rels, |r: &Rel| vec![Some(r.title.clone())], t);
            }
            if rels.is_empty() {
                return Ok(ActionResult::reply(match a_title {
                    Some(t) => format!("I don't have a release called {}.", clean(t)),
                    None => "No release plans yet. Say \"releasing my single Lagos Nights on 12 Dec\" or \"my book launches 3 March\" and I'll plan it backwards from the date.".to_string(),
                }));
            }
            let mut out: Vec<String> = Vec::new();
            for r in rels.iter().take(3) {
                let steps = steps_of(&ctx.db, r.id).await?;
                let left = steps.iter().filter(|s| !has(&s.done_on)).count();
                out.push(format!(
                    "**{}**, out {}: {}",
                    r.title,
                    say_day(&r.on_date, &ctx.user, ctx.now),
                    if left != 0 { format!("{left} of {} steps to go", steps.len()) } else { "every step done".to_string() }
                ));
                out.extend(steps.iter().map(|s| format!("- {}: {}{}", short_day(&s.due), short(&s.label), if has(&s.done_on) { " (done)" } else { "" })));
            }
            Ok(ActionResult::reply(out.join("\n")))
        });

    add_cr_button("rs", |ctx, parts| async move {
        let id = parts.first().map(|p| js_number(p)).unwrap_or(f64::NAN);
        Ok(ButtonReply::text(tick_step(&ctx.db, ctx.user.id, id, &today_of(&ctx.user, ctx.now)).await?))
    });

    add_pinger("releases", |db, user, today, _now| async move {
        let due: Vec<Step> = due_steps(&db, user.id, &today).await?.into_iter().filter(|s| s.due == today).collect();
        let Some(s) = due.first() else { return Ok(vec![]) };
        let more = if due.len() > 1 { format!(" (and {} more step{})", due.len() - 1, if due.len() > 2 { "s" } else { "" }) } else { String::new() };
        Ok(vec![SweepItem {
            key: format!("rs:{}:{today}", s.id),
            text: format!("{}: {} is due today{more}.", s.title.clone().unwrap_or_default(), short(&s.label)),
            button: Some(Button::new(js_slice(&format!("Done: {}", short(&s.label)), 0, Some(30)), format!("cr:rs:{}", s.id))),
        }])
    });
    add_brief_items(|db, user, now, _peek| async move {
        let today = today_of(&user, now);
        let due = due_steps(&db, user.id, &today).await?;
        if due.is_empty() {
            return Ok(vec![]);
        }
        let mut by: Vec<(String, Vec<Step>)> = Vec::new();
        for s in due {
            let t = s.title.clone().unwrap_or_default();
            match by.iter_mut().find(|(k, _)| *k == t) {
                Some(e) => e.1.push(s),
                None => by.push((t, vec![s])),
            }
        }
        Ok(by
            .into_iter()
            .map(|(t, ss)| {
                let names = ss.iter().take(2).map(|s| short(&s.label)).collect::<Vec<_>>().join(" and ");
                let more = if ss.len() > 2 { format!(" and {} more", ss.len() - 2) } else { String::new() };
                let when = if ss.iter().any(|s| s.due < today) { "still to do" } else { "due today" };
                BriefItem::new(12.0, format!("{t}: {names}{more} {when}"))
            })
            .collect())
    });

    let practice_log = Action::new("practice.log", 1, r#"Log creative practice time or output: drawing, painting, writing, an instrument, dance, singing, design, editing and so on, in minutes, or words written. Shows the week so far and a kind run (one rest day a week keeps it going)."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"activity":{"type":"string","minLength":1,"maxLength":60},"minutes":{"type":"integer","minimum":1,"maximum":1440},"words":{"type":"integer","minimum":1,"maximum":200000},"day":{"type":"string","enum":["today","yesterday"]}},"required":["activity"]}"#)
        .run(|a, ctx| async move {
            let minutes = argf(&a, "minutes").filter(|m| *m != 0.0 && !m.is_nan());
            let words = argf(&a, "words").filter(|w| *w != 0.0 && !w.is_nan());
            if minutes.is_none() && words.is_none() {
                bail!("How long, or how many words? Say it like \"drew for 45 minutes\" or \"wrote 800 words\".");
            }
            let when = if arg(&a, "day") == Some("yesterday") { ctx.now - chrono::Duration::milliseconds(86_400_000) } else { ctx.now };
            let day = today_of(&ctx.user, when);
            let activity = clean(arg(&a, "activity").unwrap_or("")).to_lowercase();
            let r = ctx
                .db
                .one(
                    "INSERT INTO crt_practice (user_id, activity, minutes, words, day) VALUES ($1,$2,$3,$4,$5) RETURNING id",
                    params![ctx.user.id, activity.clone(), argf(&a, "minutes"), argf(&a, "words"), day],
                )
                .await?;
            let s = summary(&ctx.db, ctx.user.id, &today_of(&ctx.user, ctx.now)).await?;
            let what = match words {
                Some(w) => format!("{} words of {activity}", locale_num(w, 3)),
                None => format!("{} of {activity}", hm(minutes.unwrap_or(f64::NAN))),
            };
            Ok(ActionResult::reply(format!("{}, logged. {}", cap(&what), s.line)).with_undo(json!({ "id": r.map(|r| r.int("id")) })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM crt_practice WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Taken back.".to_string())
        });

    let practice_show = Action::new("practice.show", 1, r#"Show the person's creative practice for the last 7 days: total time and words, by activity, and their run."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .run(|_a, ctx| async move {
            let today = today_of(&ctx.user, ctx.now);
            let rows = ctx
                .db
                .query(
                    "SELECT activity, sum(minutes)::text AS minutes, sum(words)::text AS words FROM crt_practice WHERE user_id=$1 AND day > $2::date - 7 AND day <= $2::date GROUP BY activity ORDER BY sum(coalesce(minutes,0)) DESC",
                    params![ctx.user.id, today.clone()],
                )
                .await?;
            if rows.is_empty() {
                return Ok(ActionResult::reply("Nothing logged in the last week, and that's fine. Whenever you make something, say \"drew for 20 minutes\" or \"wrote 500 words\" and I'll keep count."));
            }
            let s = summary(&ctx.db, ctx.user.id, &today).await?;
            let mut out = vec![s.line];
            for r in &rows {
                let mins = r.str("minutes").map(|x| js_number(&x)).unwrap_or(0.0);
                let words = r.str("words").map(|x| js_number(&x)).unwrap_or(0.0);
                let bits = [
                    if mins != 0.0 && !mins.is_nan() { hm(mins) } else { String::new() },
                    if words != 0.0 && !words.is_nan() { format!("{} words", locale_num(words, 3)) } else { String::new() },
                ];
                out.push(format!("- {}: {}", cap(&r.string("activity")), bits.into_iter().filter(|b| !b.is_empty()).collect::<Vec<_>>().join(", ")));
            }
            Ok(ActionResult::reply(out.join("\n")))
        });

    crate::policy::registry::register(vec![release_add, release_tick, release_list, practice_log, practice_show]);

    /* ---------------- words ---------------- */

    let vars: &[(&str, &str)] = &[("RKIND", RKIND), ("RDATE", RDATE), ("PRACTICE_VERBS", PRACTICE_VERBS), ("INSTRUMENTS", INSTRUMENTS), ("DUR", DUR)];
    add_rules(vec![
        rule(
            re_dyn(tpl(r"^(?:i'?m\s+|we'?re\s+|i\s+am\s+)?(?:releasing|dropping|launching|publishing|putting out|premiering|opening)\s+(?:my\s+|our\s+|the\s+)?(?:new\s+|debut\s+|first\s+)?${RKIND}(?:\s+(?!on\b|in\b)(.+?))?\s+(?:on|in|for)\s+${RDATE}$", vars), "i"),
            |m| rel_rule(m, 1, 2, 3),
        ),
        rule(
            re_dyn(tpl(r"^(?:my|our)\s+(?:new\s+|debut\s+|first\s+)?${RKIND}(?:\s+(?!launches|comes|drops|releases|is|goes|premieres|opens)(.+?))?\s+(?:launches|comes out|drops|releases|is out|is released|goes live|premieres|opens)\s+(?:on\s+)?${RDATE}$", vars), "i"),
            |m| rel_rule(m, 1, 2, 3),
        ),
        rule(js_re!(r"^(?:tick|ticked|done)\s+(?:off\s+)?(?!with\b)(?:the\s+)?(.+?)\s+(?:for|on)\s+(?!(?:\d|an?\s+hour|half|today|yesterday))(.+?)$", "i"), |m| tick(m.str(1), m.str(2))),
        rule(js_re!(r"^mark\s+(?:off\s+)?(?:the\s+)?(.+?)\s+(?:for|on)\s+(.+?)\s+as\s+done$", "i"), |m| Some(Intent::new("release.tick", obj! { "step" => m.s(1), "title" => m.s(2) }))),
        rule(js_re!(r"^(.+?)\s+(?:is\s+)?done\s+for\s+(?!(?:\d|an?\s+hour|today|yesterday))(.+)$", "i"), |m| {
            if js_re!(r"^(?:homework|the report|report|laundry|dishes|cleaning|work|it|that|this|everything)\b", "i").test(js_trim(m.str(1))) {
                None
            } else {
                tick(m.str(1), m.str(2))
            }
        }),
        rule(js_re!(r"^(?:my\s+|show\s+my\s+)?(?:releases|release plans?|launch plans?|drop plans?)$|^(?:release|launch)\s+plan\s+for\s+(.+)$", "i"), |m| {
            Some(Intent::new("release.list", obj! { "title" => m.s(1).filter(|x| !x.is_empty()) }))
        }),
        rule(re_dyn(tpl(r"^(?:i\s+)?(?:just\s+)?(${PRACTICE_VERBS})(?:\s+(?!for\b)(.+?))?\s+for\s+${DUR}(?:\s+(today|yesterday))?$", vars), "i"), |m| {
            let v = m.str(1).to_lowercase();
            let obj = js_trim(&js_re!(r"^(?:my|the|some|a|an)\s+", "i").replace(m.str(2), "")).to_string();
            let activity = if js_re!(r"^practi[sc]ed$").test(&v) && !obj.is_empty() {
                obj
            } else if v == "rehearsed" {
                "rehearsal".to_string()
            } else if !obj.is_empty() && !js_re!(r"^(?:it|stuff|things)$", "i").test(&obj) && !js_re!(r"^(?:drew|sketched|painted|sang|danced)$").test(&v) {
                js_re!(r"^(\w+) (?:on |the )").replace(&format!("{} {obj}", verb(&v)), "$1 ")
            } else {
                verb(&v)
            };
            Some(Intent::new("practice.log", obj! { "activity" => activity, "minutes" => minutes_of(m.str(3)).unwrap_or(0.0), "day" => m.get(4).filter(|x| !x.is_empty()).map(|x| x.to_lowercase()) }))
        }),
        rule(re_dyn(tpl(r"^(?:i\s+)?(?:just\s+)?played\s+(?:the\s+|my\s+)?(${INSTRUMENTS})\s+for\s+${DUR}(?:\s+(today|yesterday))?$", vars), "i"), |m| {
            Some(Intent::new("practice.log", obj! { "activity" => m.str(1).to_lowercase(), "minutes" => minutes_of(m.str(2)).unwrap_or(0.0), "day" => m.get(3).filter(|x| !x.is_empty()).map(|x| x.to_lowercase()) }))
        }),
        rule(js_re!(r"^(?:i\s+)?(?:just\s+)?wrote\s+([\d,]+|\d+(?:\.\d)?k)\s+words(?:\s+(?:of|for|on|in)\s+(?:my\s+|the\s+)?(.+?))?(?:\s+(today|yesterday))?$", "i"), |m| {
            let raw = m.str(1).replace(',', "");
            let words = if js_re!(r"k$", "i").test(&raw) { js_round(js_number(&js_slice(&raw, 0, Some(-1))) * 1000.0) } else { js_number(&raw) };
            let activity = match m.get(2).filter(|x| !x.is_empty()) {
                Some(x) => format!("writing {x}"),
                None => "writing".to_string(),
            };
            Some(Intent::new("practice.log", obj! { "activity" => activity, "words" => words, "day" => m.get(3).filter(|x| !x.is_empty()).map(|x| x.to_lowercase()) }))
        }),
        rule(
            js_re!(r"^(?:my\s+|show\s+my\s+)?(?:practice|practice time|creative time|studio time)(?:\s+this\s+week)?$|^how much (?:have i|did i) (?:practi[sc]ed?|drawn|painted|written|made art)(?:\s+this\s+week)?\??$", "i"),
            |_| Some(Intent::bare("practice.show")),
        ),
    ]);

    add_examples("release.add", &["releasing my single Lagos Nights on 12 Dec", "my book launches 3 March", "dropping my NFT collection on 20 Jan", "I'm premiering my short film Danfo on 30 Jan", "our EP Seoul Summer comes out on 14 Feb"]);
    add_examples("release.tick", &["tick artwork for Lagos Nights", "upload done for Lagos Nights", "mark the teaser for Lagos Nights as done"]);
    add_examples("release.list", &["my releases", "release plan for Lagos Nights"]);
    add_examples("practice.log", &["drew for 45 minutes", "wrote 800 words", "practised guitar for 30 min", "painted for 2 hours yesterday", "played the kora for an hour", "sketched for 20 mins", "wrote 1.5k words of my novel"]);
    add_examples("practice.show", &["my practice this week", "how much have I practised this week"]);

    add_cues("release", &["releasing", "release", "launch", "launches", "dropping", "single", "ep", "album", "book launch", "pre-save", "distributor", "release plan", "tick"]);
    add_cues("practice", &["drew", "painted", "sketched", "wrote", "words", "practised", "practiced", "rehearsed", "practice", "minutes", "studio time"]);

    add_capability(
        Card {
            key: "releases".into(),
            name: "Releases and practice".into(),
            cues: ["release", "releasing", "launch", "single", "album", "ep", "book launch", "drop", "pre-save", "practice", "drew", "wrote", "words", "practised"].map(String::from).to_vec(),
            what: "Tell me a release date and I plan it backwards: for music, artwork, the upload to your distributor about 4 weeks ahead for editorial pitching, the pre-save, teaser and announcement; for a book, cover, advance copies and pre-orders; for an NFT drop, art, contract checks, allowlist, mint day and reveal. Each step shows in your brief on its day. Log practice in plain words and I keep the week's total and a kind run, where a rest day a week never breaks it.".into(),
            say: ["releasing my single Lagos Nights on 12 Dec", "my book launches 3 March", "dropping my NFT collection on 20 Jan", "tick artwork for Lagos Nights", "drew for 45 minutes", "wrote 800 words", "practised guitar for 30 min"].map(String::from).to_vec(),
            then: "Release steps go in the brief, with at most one creative ping a day for a step due. Practice never nags.".into(),
            limits: None,
        },
        "Creative and NFTs",
    );
}
