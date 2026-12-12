//! Port of `lifeline-ts/src/modules/features/wellbeing/change.ts` (340 lines of TypeScript).
//!
//! Change, gently: quit and no-contact counters, and the dreaded-task breaker.
//!
//! Counters are private by default: they appear in the brief only if the person asks. A slip resets
//! kindly and the longest run stays on the record. Milestones are marked quietly, once each.
//! The task breaker turns one dreaded thing into a few five-minute steps, one at a time.

use super::shared::{cap, cheers, days_between, iso_day, job_user, js_string, keep_daily, local, on_button, part_num, past_day, rx, say_day, set_wb, stop_hint, think, today, wb};
use crate::base::money::{money, user_currency};
use crate::base::plugins::{add_brief_section, add_capability, add_cues, add_examples, add_rules, add_schema, ButtonReply, Card};
use crate::base::scheduler::{on_job, push, schedule, NewJob, PushOpts};
use crate::modules::life::yours;
use crate::prelude::*;

/* =====================================================================
 * 5. Quit and no-contact counters
 * ===================================================================== */

#[derive(Debug, Clone)]
struct Quit {
    id: i64,
    kind: String,
    what: String,
    started_on: String,
    cost_per_day: Option<String>,
    currency: Option<String>,
    reason: Option<String>,
    longest: i64,
    milestone: i64,
}
impl Quit {
    fn from_row(r: &Row) -> Quit {
        Quit {
            id: r.int("id"),
            kind: r.string("kind"),
            what: r.string("what"),
            started_on: r.string("started_on"),
            cost_per_day: r.str("cost_per_day"),
            currency: r.str("currency"),
            reason: r.str("reason"),
            longest: r.int("longest"),
            milestone: r.int("milestone"),
        }
    }
}
const QUITS: &str = r"SELECT id, kind, what, to_char(started_on,'YYYY-MM-DD') AS started_on, cost_per_day::text, currency, reason, longest, slips, milestone FROM well_quits WHERE user_id=$1 AND active";
async fn quits(db: &Db, user: &User) -> Result<Vec<Quit>> {
    Ok(db.query(&format!("{QUITS} ORDER BY id"), params![user.id]).await?.iter().map(Quit::from_row).collect())
}
async fn pick_quit(db: &Db, user: &User, what: Option<&str>) -> Result<Option<Quit>> {
    let all = quits(db, user).await?;
    let Some(what) = what.filter(|w| !w.is_empty()) else { return Ok(all.last().cloned()) };
    let w = js_re!(r"^(?:my|on|with|the)\s+").replace(&what.to_lowercase(), "");
    Ok(all.into_iter().find(|q| q.what.to_lowercase().contains(&w) || w.contains(&js_re!(r"^my\s+").replace(&q.what.to_lowercase(), ""))))
}
fn days_of(q: &Quit, user: &User, now: DateTime<Utc>) -> i64 {
    days_between(&q.started_on, &iso_day(today(user, now))).max(0)
}
fn label(q: &Quit) -> String {
    if q.kind == "nocontact" { format!("No contact with {}", yours(&q.what)) } else { cap(&q.what) }
}
const MILESTONES: [i64; 11] = [1, 3, 7, 14, 21, 30, 60, 90, 100, 180, 365];
pub fn is_milestone(d: i64) -> bool {
    MILESTONES.contains(&d) || (d > 365 && d % 365 == 0)
}
fn day_word(d: i64) -> String {
    if d == 0 { "starting today".into() } else { format!("{d} day{}", if d == 1 { "" } else { "s" }) }
}

fn line(q: &Quit, user: &User, now: DateTime<Utc>) -> String {
    let d = days_of(q, user, now);
    let cost = q.cost_per_day.as_deref().filter(|c| !c.is_empty()).map(js_number);
    let saved = match cost {
        Some(c) if c > 0.0 && d > 0 => format!(", about {} not spent on it", money(js_round(d as f64 * c), &q.currency.clone().unwrap_or_else(|| user_currency(user)))),
        _ => String::new(),
    };
    let best = if q.longest > d { format!(". Longest run {} days", q.longest) } else { String::new() };
    let since = if d != 0 { format!(" since {}", say_day(&q.started_on, &user.tz, now)) } else { String::new() };
    format!("{}: {}{since}{saved}{best}.", label(q), day_word(d))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Cost {
    pub cost: f64,
    pub per: &'static str,
    pub currency: Option<String>,
}
/// "a pack is 12", "I spend 20 a week on it", "12 euros a day" → money per day.
pub fn read_cost(text: &str) -> Option<Cost> {
    let t = text.to_lowercase();
    let m = js_re!(r"(?:^|\b)(?:an?|one|each)\s+[a-z ]{2,20}?\s+(?:is|costs?|was|cost me)\s+(?:about\s+|around\s+)?(.+?)$")
        .exec(&t)
        .or_else(|| js_re!(r"(?:i\s+)?(?:spent|spend|spending|it costs?(?: me)?|costs? me|that'?s)\s+(?:about\s+|around\s+)?(.+?)$").exec(&t))
        .or_else(|| js_re!(r"^(?:about\s+)?([$€£₦]?\s*\d.*)$").exec(&t))?;
    let rest = m.str(1);
    let per = if js_re!(r"\b(?:a|per|each|every)\s+week\b").test(rest) {
        "week"
    } else if js_re!(r"\b(?:a|per|each|every)\s+month\b").test(rest) {
        "month"
    } else {
        "day"
    };
    let pm = crate::base::time::parse_money(rest);
    let n = match &pm {
        Some(p) => p.amount,
        None => js_re!(r"(\d[\d,]*(?:\.\d+)?)").exec(rest).map(|x| js_number(&x.str(1).replace(',', ""))).unwrap_or(f64::NAN),
    };
    if n.is_nan() || n <= 0.0 {
        return None;
    }
    Some(Cost { cost: n, per, currency: pm.map(|p| p.currency).filter(|c| !c.is_empty()) })
}

fn talk_down(q: &Quit, user: &User, now: DateTime<Utc>) -> String {
    let d = days_of(q, user, now);
    let lead = if q.kind == "nocontact" {
        "The pull to reach out is strong right now, and it will ease. Put the phone face down for ten minutes."
    } else {
        "Breathe in for four, hold for four, out for six. Do it three times. A craving rises and passes, usually within a few minutes, and you don't have to act on it."
    };
    let why = match q.reason.as_deref() {
        Some(r) if !r.is_empty() => format!("\n\nYou wrote: \"{r}\""),
        _ => String::new(),
    };
    let so_far = if d != 0 { format!("{d} day{} so far.", if d == 1 { "" } else { "s" }) } else { "You started today.".into() };
    format!("{lead}{why}\n\n{so_far} You've got this one too.")
}

fn talk_button(id: i64) -> Vec<Button> {
    vec![Button::new("Talk me down", format!("wb:q:t:{id}"))]
}

/* =====================================================================
 * 8. Dreaded-task breaker
 * ===================================================================== */

const DEFAULT_STEPS: [&str; 5] = ["Get out everything you need for it.", "Set a five-minute timer and start the smallest part.", "Do the next small piece.", "Do one more small piece.", "Write down where you stopped and what comes next."];
pub fn generic_steps(task: &str) -> Vec<String> {
    let generic: [(&'static JsRegex, &[&str]); 4] = [
        (
            js_re!(r"\b(?:clean|tidy|kitchen|bathroom|room|dishes|laundry|declutter|wardrobe|closet|garage|fridge|hoover|vacuum)\b", "i"),
            &["Put on music or a podcast and set a five-minute timer.", "Clear one surface completely, just one.", "Gather everything that lives somewhere else into one pile.", "Deal with the sink or the floor, whichever bothers you most.", "Wipe down the surface you cleared.", "Take the rubbish out."],
        ),
        (
            js_re!(r"\b(?:tax|taxes|admin|forms?|paperwork|bills?|insurance|application|visa|passport|bank|pension|benefits|claim|invoice|accounts?)\b", "i"),
            &["Find last year's papers or letters and put them in one place.", "Open the website or the form and just log in.", "Write down what it asks for, nothing more.", "Fill in the easy parts you already know.", "Note the one or two things you're missing and where to get them.", "Save it, even half done."],
        ),
        (
            js_re!(r"\b(?:emails?|inbox|messages|reply|replies|dms?)\b", "i"),
            &["Open your inbox and only look, no replying yet.", "Archive anything you don't need to answer.", "Reply to the quickest one, two lines is fine.", "Reply to the one you've been dreading, short and honest.", "Flag what's left for tomorrow."],
        ),
        (
            js_re!(r"\b(?:essay|thesis|report|write|writing|study|revise|revision|homework|assignment|project|cv|resume|cover letter|deck|presentation)\b", "i"),
            &["Open the document and give it a working title.", "Write three bullet points of what it needs to say.", "Write one rough paragraph. Badly is fine.", "Find one source, note or example you need.", "Read back what you wrote and fix one thing.", "Write down where to start next time."],
        ),
    ];
    let steps: &[&str] = generic.iter().find(|(re, _)| re.test(task)).map(|(_, s)| *s).unwrap_or(&DEFAULT_STEPS);
    steps.iter().map(|s| s.to_string()).collect()
}

#[derive(Debug, Clone)]
struct Task {
    id: i64,
    title: String,
    steps: Vec<String>,
    idx: i64,
    skipped: i64,
    done: bool,
}
fn step_buttons(id: i64) -> Vec<Button> {
    vec![Button::new("Done", format!("wb:t:d:{id}")), Button::new("Skip", format!("wb:t:s:{id}")), Button::new("Check in at 25 min", format!("wb:t:c:{id}"))]
}
fn step_text(t: &Task) -> String {
    format!("**Step {} of {}**\n{}", t.idx + 1, t.steps.len(), t.steps.get(t.idx as usize).cloned().unwrap_or_else(|| "undefined".into()))
}

async fn load_task(db: &Db, user: &User, id: P) -> Result<Option<Task>> {
    let t = db.one(r"SELECT id, title, steps, idx, skipped, done_at FROM well_tasks WHERE id=$1 AND user_id=$2", vec![id, P::from(user.id)]).await?;
    Ok(t.map(|r| Task {
        id: r.int("id"),
        title: r.string("title"),
        steps: match r.json("steps") {
            Value::Array(a) => a.iter().map(js_string).collect(),
            _ => Vec::new(),
        },
        idx: r.int("idx"),
        skipped: r.int("skipped"),
        done: !r.is_null("done_at"),
    }))
}

/* ---------------- words ---------------- */

const QUIT_THINGS: &str = r"(?:smoking|vaping|drinking|alcohol|booze|sugar|caffeine|coffee|energy drinks|soda|fizzy drinks|betting|gambling|porn|weed|cannabis|nicotine|cigarettes|cigs|social media|doomscrolling|tiktok|instagram|junk food|fast food|online shopping|biting my nails|nail biting)"; // no catch-all: "I stopped caring" or "I stopped eating" must never become a counter with milestones
const WHEN: &str = r"(?:\s+(?:on|since|from)\s+(.{2,30}?)|\s+(today|yesterday|last \w+|this morning|\d+ days? ago|a week ago))?";
const COST: &str = r"(?:[,;.]\s*(.{3,60}))?";
fn quit_args(what: &str, since: Option<&str>, cost: Option<&str>, kind: &str) -> Intent {
    let c = cost.filter(|c| !c.is_empty()).and_then(read_cost);
    let mut args = obj! { "what" => what, "kind" => kind, "since" => since.filter(|s| !s.is_empty()) };
    if let Some(c) = c {
        args.insert("cost".into(), num(c.cost));
        args.insert("per".into(), Value::String(c.per.into()));
        if let Some(cur) = c.currency.filter(|cur| js_re!(r"^[A-Z]{3}$").test(cur)) {
            args.insert("currency".into(), Value::String(cur));
        }
    }
    Intent::new("quit.start", args)
}
const QUIT_HOOK: &str = r"(?:talk me down|i'?m (?:really )?craving (?:a |some |one )?(?:cigarette|cig|smoke|vape|drink|beer|wine|bet|joint|weed)s?|i really want (?:a |to )(?:smoke|drink|cigarette|vape|bet|text (?:him|her|them)|call (?:him|her|them)))";

/// Top-level side effects of the TypeScript module, in source order.
pub fn register() {
    add_schema(r"CREATE TABLE IF NOT EXISTS well_quits (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), kind TEXT NOT NULL DEFAULT 'quit', what TEXT NOT NULL, started_on DATE NOT NULL, cost_per_day NUMERIC, currency TEXT, reason TEXT, longest INT NOT NULL DEFAULT 0, slips INT NOT NULL DEFAULT 0, milestone INT NOT NULL DEFAULT 0, active BOOLEAN NOT NULL DEFAULT true, created_at TIMESTAMPTZ DEFAULT now())");
    add_schema(r"CREATE INDEX IF NOT EXISTS well_quits_user ON well_quits(user_id, active)");
    add_schema(r"CREATE TABLE IF NOT EXISTS well_tasks (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), title TEXT NOT NULL, steps JSONB NOT NULL, idx INT NOT NULL DEFAULT 0, skipped INT NOT NULL DEFAULT 0, done_at TIMESTAMPTZ, created_at TIMESTAMPTZ DEFAULT now())");

    let quit_start = Action::new("quit.start", 1, r#"Start a private counter for something the person quit or stopped (smoking, drinking, betting) or a no-contact run (an ex): days since, money not spent, quiet milestones. `kind` 'quit' or 'nocontact'; `since` in words; `cost` and `per` (day, week, month) for money saved, with the person's currency unless they said one."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"what":{"type":"string","minLength":2,"maxLength":60},"kind":{"type":"string","enum":["quit","nocontact"]},"since":{"type":"string","maxLength":40},"cost":{"type":"number","exclusiveMinimum":0},"per":{"type":"string","enum":["day","week","month"]},"currency":{"type":"string","minLength":3,"maxLength":3}},"required":["what"]}"#)
        .run(|args, ctx| async move {
            let kind = args["kind"].as_str().unwrap_or("quit").to_string();
            let since = args["since"].as_str();
            let Some(started) = past_day(since, &ctx.user, ctx.now) else {
                bail!("I couldn't read when you started from \"{}\". When was your first day?", since.unwrap_or("undefined"));
            };
            let what = js_trim(args["what"].as_str().unwrap_or(""));
            let what = js_re!(r"[.!]+$").replace(what, "").to_lowercase();
            let what = js_re!(r"\bmy\s+ex\b").replace(&what, "my ex");
            let per = args["per"].as_str();
            let per_day = args["cost"].as_f64().filter(|c| *c != 0.0).map(|c| c / if per == Some("week") { 7.0 } else if per == Some("month") { 30.0 } else { 1.0 });
            let cur = args["currency"].as_str().map(str::to_string).unwrap_or_else(|| user_currency(&ctx.user)).to_uppercase();
            ctx.db.query(r"UPDATE well_quits SET active=false WHERE user_id=$1 AND lower(what)=$2 AND active", params![ctx.user.id, what.clone()]).await?;
            let r = ctx.db.one(r"INSERT INTO well_quits (user_id, kind, what, started_on, cost_per_day, currency) VALUES ($1,$2,$3,$4,$5,$6) RETURNING id", params![ctx.user.id, kind.clone(), what, started, per_day, cur]).await?;
            let id = r.map(|r| r.int("id")).ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'id')"))?;
            keep_daily(&ctx.db, &ctx.user, "well_quit", "43 19 * * *").await?;
            let q = ctx.db.one(&format!("{QUITS} AND id=$2"), params![ctx.user.id, id]).await?.map(|r| Quit::from_row(&r)).ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'kind')"))?;
            let after = if kind == "nocontact" {
                r#"I'll keep count, privately. When it's hard, say "talk me down"."#
            } else {
                r#"I'll count quietly and mark the milestones. If you tell me why you're doing it ("my reason: ..."), I'll show it to you when it's hard. "Talk me down" is there for cravings."#
            };
            Ok(ActionResult::reply(format!("{} {after}", line(&q, &ctx.user, ctx.now))).with_buttons(talk_button(q.id)).with_undo(json!({ "id": id })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query(r"DELETE FROM well_quits WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Taken back.".into())
        });

    let quit_reason = Action::new("quit.reason", 1, r#"Keep the person's own reason for quitting or no contact, shown back when they ask to be talked down."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"text":{"type":"string","minLength":2,"maxLength":300},"what":{"type":"string"}},"required":["text"]}"#)
        .run(|args, ctx| async move {
            let Some(q) = pick_quit(&ctx.db, &ctx.user, args["what"].as_str()).await? else {
                return Ok(ActionResult::reply(r#"Start a counter first, like "I quit smoking on 1 Oct" or "no contact with my ex since Monday", and then tell me your reason."#));
            };
            ctx.db.query(r"UPDATE well_quits SET reason=$2 WHERE id=$1", params![q.id, js_trim(args["text"].as_str().unwrap_or(""))]).await?;
            Ok(ActionResult::reply("Kept. I'll show you this when it's hard.").with_undo(json!({ "id": q.id, "prev": q.reason })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query(r"UPDATE well_quits SET reason=$2 WHERE id=$1 AND user_id=$3", params![&p["id"], &p["prev"], ctx.user.id]).await?;
            Ok("Taken back.".into())
        });

    let quit_status = Action::new("quit.status", 1, r#"Show the person's quit and no-contact counters: days, money not spent, longest run."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"what":{"type":"string"}}}"#).run(|args, ctx| async move {
        let all: Vec<Quit> = match args["what"].as_str().filter(|w| !w.is_empty()) {
            Some(w) => pick_quit(&ctx.db, &ctx.user, Some(w)).await?.into_iter().collect(),
            None => quits(&ctx.db, &ctx.user).await?,
        };
        if all.is_empty() {
            return Ok(ActionResult::reply(r#"No counters yet. Say "I quit smoking on 1 Oct, a pack is 12" or "no contact with my ex since Monday"."#));
        }
        let milestone = all.iter().any(|q| is_milestone(days_of(q, &ctx.user, ctx.now)));
        let mut r = ActionResult::reply(all.iter().map(|q| line(q, &ctx.user, ctx.now)).collect::<Vec<_>>().join("\n"));
        if all.len() == 1 {
            r = r.with_buttons(talk_button(all[0].id));
        }
        if milestone {
            r.att.sticker = cheers(&ctx.user);
        }
        Ok(r)
    });

    let quit_slip = Action::new("quit.slip", 1, r#"The person slipped (smoked, drank, made contact). Reset the counter kindly, with no shame, keeping the longest run on the record."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"what":{"type":"string"}}}"#)
        .run(|args, ctx| async move {
            let all = quits(&ctx.db, &ctx.user).await?;
            let q = match args["what"].as_str().filter(|w| !w.is_empty()) {
                Some(w) => pick_quit(&ctx.db, &ctx.user, Some(w)).await?,
                None if all.len() == 1 => Some(all[0].clone()),
                None => None,
            };
            let Some(q) = q else {
                return Ok(ActionResult::reply(if all.is_empty() {
                    "Thank you for telling me. There's no counter running, so there's nothing to reset.".to_string()
                } else {
                    format!("Thank you for telling me. Which one, {}? Say \"slipped on {}\".", all.iter().map(|x| x.what.clone()).collect::<Vec<_>>().join(" or "), all[0].what)
                }));
            };
            let d = days_of(&q, &ctx.user, ctx.now);
            let longest = q.longest.max(d);
            ctx.db.query(r"UPDATE well_quits SET started_on=$2, longest=$3, slips=slips+1, milestone=0 WHERE id=$1", params![q.id, iso_day(today(&ctx.user, ctx.now)), longest]).await?;
            let kept = if d > 0 {
                format!(" {d} day{} still happened, and your longest run, {longest} days, stays on the record.", if d == 1 { "" } else { "s" })
            } else if longest != 0 {
                format!(" Your longest run, {longest} days, stays on the record.")
            } else {
                String::new()
            };
            Ok(ActionResult::reply(format!("Thank you for telling me. A slip isn't a failure.{kept} Today is day one again, and that's allowed."))
                .with_undo(json!({ "id": q.id, "started": q.started_on, "longest": q.longest, "milestone": q.milestone })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query(r"UPDATE well_quits SET started_on=$2, longest=$3, milestone=$4, slips=GREATEST(slips-1,0) WHERE id=$1 AND user_id=$5", params![&p["id"], &p["started"], &p["longest"], &p["milestone"], ctx.user.id]).await?;
            Ok("Taken back. The counter's as it was.".into())
        });

    let quit_talk = Action::new("quit.talk", 1, r#"Talk the person down from a craving or the urge to make contact: a short grounding message and the reason they wrote down."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"what":{"type":"string"}}}"#).run(|args, ctx| async move {
        let Some(q) = pick_quit(&ctx.db, &ctx.user, args["what"].as_str()).await? else {
            return Ok(ActionResult::reply("Breathe in for four, hold for four, out for six. Do it three times. Whatever the urge is, it rises and passes. I'm here."));
        };
        Ok(ActionResult::reply(talk_down(&q, &ctx.user, ctx.now)))
    });

    let quit_stop = Action::new("quit.stop", 1, r#"Stop one quit or no-contact counter (the record is kept until the person deletes it)."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"what":{"type":"string","minLength":1}},"required":["what"]}"#)
        .run(|args, ctx| async move {
            let Some(q) = pick_quit(&ctx.db, &ctx.user, args["what"].as_str()).await? else {
                return Ok(ActionResult::reply("I'm not counting anything like that."));
            };
            ctx.db.query(r"UPDATE well_quits SET active=false WHERE id=$1", params![q.id]).await?;
            let what = if q.kind == "nocontact" { format!("no contact with {}", yours(&q.what)) } else { q.what.clone() };
            Ok(ActionResult::reply(format!("I've stopped counting {what}. \"delete my quit counters\" removes the record too.")).with_undo(json!({ "id": q.id })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query(r"UPDATE well_quits SET active=true WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Counting again.".into())
        });

    let quit_settings = Action::new("quit.settings", 1, r#"Counters are private by default. `in_brief` true shows them in the morning brief; `milestones` false stops the quiet milestone messages."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"in_brief":{"type":"boolean"},"milestones":{"type":"boolean"}}}"#).run(|args, ctx| async move {
        let mut ctx = ctx;
        let (in_brief, milestones) = (args["in_brief"].as_bool(), args["milestones"].as_bool());
        let mut patch = Map::new();
        if let Some(b) = in_brief {
            patch.insert("quitBrief".into(), if b { Value::Bool(true) } else { Value::Null });
        }
        if let Some(m) = milestones {
            patch.insert("quitQuiet".into(), if m { Value::Null } else { Value::Bool(true) });
        }
        set_wb(&ctx.db, &mut ctx.user, patch).await?;
        let bits: Vec<&str> = [
            match in_brief {
                Some(true) => "Your counters will show in your morning brief.",
                Some(false) => "Your counters stay out of the brief.",
                None => "",
            },
            match milestones {
                Some(false) => "No more milestone messages.",
                Some(true) => "I'll mark the milestones again.",
                None => "",
            },
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect();
        let reply = bits.join(" ");
        Ok(ActionResult::reply(if reply.is_empty() { "Nothing to change.".to_string() } else { reply }))
    });

    on_button("q", |db, user, parts, now| async move {
        let q = db.one(&format!("{QUITS} AND id=$2"), params![user.id, part_num(&parts, 1)]).await?.map(|r| Quit::from_row(&r));
        let Some(q) = q else { return Ok(ButtonReply::text("That counter's gone.")) };
        if parts.first().map(String::as_str) == Some("t") {
            return Ok(ButtonReply::text(talk_down(&q, &user, now)));
        }
        Ok(ButtonReply::text("That button's moved on."))
    });

    // Milestones, once each, quietly. Through push(), so calm mode and quiet days hold them.
    on_job("well_quit", |job, deps| async move {
        let Some(mut user) = job_user(&job, &deps).await else { return Ok(()) };
        if wb(&user).get("quitQuiet").is_some_and(truthy) {
            return Ok(());
        }
        let now = Utc::now();
        for q in quits(&deps.db, &user).await? {
            let d = days_of(&q, &user, now);
            if !is_milestone(d) || q.milestone >= d {
                continue;
            }
            let hint = stop_hint(&deps.db, &mut user, "quit", "stop milestone messages").await?;
            let s = if d == 1 { "" } else { "s" };
            let text = if q.kind == "nocontact" { format!("{d} day{s} of no contact with {}. That takes strength.", yours(&q.what)) } else { format!("{d} day{s} without {} today. Quietly proud of you.", q.what) };
            let ok = push(&deps, &user, "well_quit", &format!("{text}{hint}"), PushOpts { buttons: Some(talk_button(q.id)), ..Default::default() }).await?;
            if ok {
                deps.db.query(r"UPDATE well_quits SET milestone=$2 WHERE id=$1", params![q.id, d]).await?;
            }
            break; // one a day at most
        }
        Ok(())
    });

    add_brief_section("well_quit", 55.0, |db, user, now, _opts| async move {
        if wb(&user).get("quitBrief") != Some(&Value::Bool(true)) {
            return Ok(vec![]);
        }
        let all = quits(&db, &user).await?;
        Ok(if all.is_empty() { vec![] } else { vec![all.iter().map(|q| format!("{}: {}.", label(q), day_word(days_of(q, &user, now)))).collect::<Vec<_>>().join(" ")] })
    });

    let task_break = Action::new("task.break", 1, r#"Break a dreaded or put-off task ('help me do my taxes', 'I keep putting off cleaning the kitchen') into 3 to 6 five-minute steps, shown one at a time with Done and Skip, and an optional check-in after 25 minutes."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"task":{"type":"string","minLength":2,"maxLength":120}},"required":["task"]}"#).run(|args, ctx| async move {
        let task = js_re!(r"[.!?]+$").replace(js_trim(args["task"].as_str().unwrap_or("")), "");
        let raw = think(
            &ctx.db,
            &ctx.user,
            &format!("Someone keeps putting off: \"{task}\". Break it into 3 to 6 tiny steps, each doable in about five minutes, concrete and kind, easiest first. JSON: {{\"steps\": [string]}}. Each step under 15 words. No emoji."),
            true,
            Some(300),
        )
        .await?;
        let j = crate::base::media::parse_json(raw.as_deref().unwrap_or(""));
        let from_model: Vec<String> = match j.get("steps") {
            Some(Value::Array(a)) => a.iter().map(|s| js_trim(&js_string(s)).to_string()).filter(|s| !s.is_empty() && js_len(s) < 140).take(6).collect(),
            _ => Vec::new(),
        };
        let steps = if from_model.len() >= 3 { from_model } else { generic_steps(&task) };
        let title = cap(&yours(&js_re!(r"^(?:to\s+|do\s+|doing\s+)", "i").replace(&task, "")));
        let r = ctx.db.one(r"INSERT INTO well_tasks (user_id, title, steps) VALUES ($1,$2,$3) RETURNING id", params![ctx.user.id, title.clone(), P::json(&steps)]).await?;
        let id = r.map(|r| r.int("id")).ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'id')"))?;
        let t = Task { id, title: title.clone(), steps, idx: 0, skipped: 0, done: false };
        Ok(ActionResult::reply(format!("{title}, in {} small steps of about five minutes. Just this one for now:\n\n{}", t.steps.len(), step_text(&t))).with_buttons(step_buttons(t.id)))
    });

    on_button("t", |db, user, parts, now| async move {
        let k = parts.first().cloned().unwrap_or_default();
        let t = load_task(&db, &user, P::from(part_num(&parts, 1))).await?;
        let Some(t) = t.filter(|t| !t.done) else { return Ok(ButtonReply::text("That one's already finished.")) };
        if k == "c" {
            let at = now + Duration::milliseconds(25 * 60_000);
            schedule(&db, NewJob { user_id: Some(user.id), kind: "well_task_check".into(), payload: Some(json!({ "taskId": t.id, "idx": t.idx })), run_at: Some(at), cron: None, tz: None }).await?;
            return Ok(ButtonReply {
                text: format!("I'll check in at {}. Keep going with this one.", local(at, &user.tz).format("%H:%M")),
                buttons: Some(step_buttons(t.id).into_iter().take(2).collect()),
                ..Default::default()
            });
        }
        let idx = t.idx + 1;
        let skipped = t.skipped + if k == "s" { 1 } else { 0 };
        if idx >= t.steps.len() as i64 {
            db.query(r"UPDATE well_tasks SET idx=$2, skipped=$3, done_at=$4 WHERE id=$1", params![t.id, idx, skipped, now]).await?;
            let text = if skipped != 0 { "That's the list. You got through it; the skipped bits can wait for another day.".to_string() } else { format!("That's all of it. {}, done. That was the hard part, and you did it.", t.title) };
            return Ok(ButtonReply { text, sticker: cheers(&user), ..Default::default() });
        }
        db.query(r"UPDATE well_tasks SET idx=$2, skipped=$3 WHERE id=$1", params![t.id, idx, skipped]).await?;
        let next = Task { idx, ..t };
        Ok(ButtonReply { text: format!("{} Next:\n\n{}", if k == "s" { "Skipped, that's fine." } else { "Nice." }, step_text(&next)), buttons: Some(step_buttons(next.id)), ..Default::default() })
    });

    on_job("well_task_check", |job, deps| async move {
        let Some(user) = job_user(&job, &deps).await else { return Ok(()) };
        let Some(t) = load_task(&deps.db, &user, P::from(&job.payload["taskId"])).await?.filter(|t| !t.done) else { return Ok(()) };
        // They asked for this check-in, so it comes like a reminder they set.
        let mut chars = t.title.chars();
        let title = match chars.next() {
            Some(c) => c.to_lowercase().collect::<String>() + chars.as_str(),
            None => String::new(),
        };
        push(&deps, &user, "reminder", &format!("25 minutes. How's {title} going? You're on step {} of {}.", t.idx + 1, t.steps.len()), PushOpts { exempt: true, buttons: Some(step_buttons(t.id).into_iter().take(2).collect()), now: None }).await?;
        Ok(())
    });

    crate::policy::registry::register(vec![quit_start, quit_reason, quit_status, quit_slip, quit_talk, quit_stop, quit_settings, task_break]);

    add_rules(vec![
        rule(rx(&format!(r"(?:i\s+)?(?:have\s+|'ve\s+)?(?:quit|stopped|gave up|given up)\s+({QUIT_THINGS}){WHEN}{COST}")), |m| Some(quit_args(m.str(1), m.get(2).or(m.get(3)), m.get(4), "quit"))),
        // Needs a start ("since Monday", "today"): "no contact with the client yet" is just news.
        rule(rx(r"(?:i'?m\s+)?(?:on\s+|going\s+|gone\s+)?(?:no contact|no-contact)\s+(?:with\s+)?(.{2,30}?)(?:\s+(?:on|since|from)\s+(.{2,30}?)|\s+(today|yesterday|last \w+|this morning|\d+ days? ago|a week ago))"), |m| {
            Some(quit_args(m.str(1), m.get(2).or(m.get(3)), None, "nocontact"))
        }),
        rule(rx(r"(?:my )?reason(?: for quitting| for (?:no contact|this))?\s*(?:is)?\s*[:,-]\s*(.{2,300})"), |m| Some(Intent::new("quit.reason", obj! { "text" => m.s(1) }))),
        rule(rx(&format!(r"(?:my )?(?:quit |no-contact |no contact )?counters?|how am i doing (?:on|with) (?:the )?({QUIT_THINGS}|no contact)|how long since i (?:quit|stopped|gave up) (.{{2,30}})")), |m| {
            Some(Intent::new("quit.status", obj! { "what" => m.s(1).or(m.s(2)).filter(|s| !s.is_empty()) }))
        }),
        // "I slipped on the ice" is a fall, not a slip: plain "slipped" needs the thing it was ("slipped with smoking").
        rule(rx(r"(?:i\s+)?(?:relapsed|had a slip|had a relapse)(?:\s+(?:today|yesterday|last night))?(?:\s+(?:on|with)\s+(.{2,30}))?"), |m| Some(Intent::new("quit.slip", obj! { "what" => m.s(1).filter(|s| !s.is_empty()) }))),
        rule(rx(&format!(r"(?:i\s+)?slipped(?:\s+(?:today|yesterday|last night))?\s+(?:on|with)\s+({QUIT_THINGS}|no contact)(?:\s+(?:today|yesterday|last night))?")), |m| Some(Intent::new("quit.slip", obj! { "what" => m.s(1) }))),
        rule(rx(QUIT_HOOK), |_| Some(Intent::bare("quit.talk"))),
        rule(rx(r"(?:stop|end) (?:the |my )?(?:counter|counting) (?:for |on )?(.{2,30})"), |m| Some(Intent::new("quit.stop", obj! { "what" => m.s(1) }))),
        rule(rx(r"(show|put|keep|leave) my (?:quit )?counters (?:in|out of) (?:the|my) (?:morning )?brief"), |m| Some(Intent::new("quit.settings", obj! { "in_brief" => !js_re!(r"out of", "i").test(m.full()) }))),
        rule(rx(r"(stop|start) (?:the )?milestone messages"), |m| Some(Intent::new("quit.settings", obj! { "milestones" => js_re!(r"start", "i").test(m.str(1)) }))),
        rule(rx(r"help me (?:to )?(?:do|start|get through|tackle|get started on|finish)\s+(.{2,80})"), |m| Some(Intent::new("task.break", obj! { "task" => m.s(1) }))),
        rule(rx(r"i (?:keep|kept) putting off\s+(.{2,80})|i(?:'ve| have) been putting off\s+(.{2,80})|break (?:down|into (?:small )?steps)[:\s]\s*(.{2,80})"), |m| {
            Some(Intent::new("task.break", obj! { "task" => m.s(1).or(m.s(2)).or(m.s(3)) }))
        }),
    ]);

    add_examples("quit.start", &["I quit smoking on 1 Oct, a pack is 12", "no contact with my ex since Monday", "stopped betting today", "I gave up drinking 3 days ago"]);
    add_examples("quit.reason", &["my reason: I want to run with my kids"]);
    add_examples("quit.status", &["my counters", "how am I doing on smoking"]);
    add_examples("quit.slip", &["had a slip today", "I relapsed", "I slipped on smoking"]);
    add_examples("quit.talk", &["talk me down", "I'm craving a cigarette"]);
    add_examples("quit.stop", &["stop the counter for betting"]);
    add_examples("quit.settings", &["show my counters in the brief", "stop milestone messages"]);
    add_examples("task.break", &["help me do my taxes", "I keep putting off cleaning the kitchen", "I've been putting off my emails"]);

    add_cues("quit", &["quit", "stopped", "gave up", "no contact", "craving", "slipped", "relapse", "sober", "days since"]);
    add_cues("task", &["putting off", "avoiding", "dreading", "procrastinat", "overwhelming", "break it down", "small steps"]);

    add_capability(
        Card {
            key: "quit_counters".into(),
            name: "Quit and no-contact counters".into(),
            cues: ["quit smoking", "stopped drinking", "no contact", "sober", "days since", "craving"].map(String::from).to_vec(),
            what: "A private count of the days since you quit or stopped something, or went no contact, with the money not spent, quiet milestones, and a \"talk me down\" for the hard moments that shows you your own reason.".into(),
            say: ["I quit smoking on 1 Oct, a pack is 12", "no contact with my ex since Monday", "talk me down", "slipped today"].map(String::from).to_vec(),
            then: "A slip resets the count kindly and your longest run stays on the record. Private by default; \"show my counters in the brief\" if you want them there.".into(),
            limits: None,
        },
        "Body and mind",
    );
    add_capability(
        Card {
            key: "task_breaker".into(),
            name: "Dreaded-task breaker".into(),
            cues: ["putting off", "procrastinating", "dreading", "avoiding", "can't start"].map(String::from).to_vec(),
            what: "Tell me the thing you keep putting off and I'll split it into a few five-minute steps, then hand them to you one at a time with Done and Skip.".into(),
            say: ["help me do my taxes", "I keep putting off cleaning the kitchen"].map(String::from).to_vec(),
            then: "Tap \"Check in at 25 min\" and I'll look in on you, like someone working alongside you.".into(),
            limits: None,
        },
        "Body and mind",
    );
}
