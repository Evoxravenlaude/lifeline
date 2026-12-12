//! Port of `lifeline-ts/src/modules/features/wellbeing/remember.ts` (376 lines of TypeScript).
//!
//! Remembering: grief and remembrance dates, the time capsule, and on this day.
//!
//! Remembrance dates are kept quietly. On the day, one gentle message in the person's own words, only
//! if they asked for it, per date. They never appear in on this day, Wrapped or anything cheerful.
//! A time capsule is delivered once, on its date, exactly as written. On this day offers at most one
//! gentle memory a day in the brief, from the person's own trips, notes and confirmed memories, and
//! never anything about grief, health, cycles or quitting.

use super::shared::{at_local, cancel_job, day_month, day_of, is_calm, iso_day, job_user, js_string, local, local_date, next_yearly, on_button, part_num, person_name, plus_months, plus_years, rx, set_wb, today, wb, MONTHS};
use crate::base::plugins::{add_brief_section, add_capability, add_cues, add_examples, add_rules, add_schema, ButtonReply, Card};
use crate::base::scheduler::{on_job, push, schedule, NewJob, PushOpts};
use crate::base::time::parse_when;
use crate::intent::loose::parse_loose;
use crate::intent::rules::parse_by_rules;
use crate::modules::life::yours;
use crate::prelude::*;
use std::collections::HashMap;
use std::sync::{LazyLock, RwLock};

/* =====================================================================
 * 6. Remembrance
 * ===================================================================== */

#[derive(Debug, Clone)]
struct Rem {
    id: i64,
    who: String,
    kind: String,
    month: i64,
    day: i64,
    words: Option<String>,
    notify: bool,
    job_id: Option<i64>,
}
impl Rem {
    fn from_row(r: &Row) -> Rem {
        Rem {
            id: r.int("id"),
            who: r.string("who"),
            kind: r.string("kind"),
            month: r.int("month"),
            day: r.int("day"),
            words: r.str("words"),
            notify: r.flag("notify"),
            job_id: r.i64("job_id"),
        }
    }
    fn has_words(&self) -> bool {
        self.words.as_deref().is_some_and(|w| !w.is_empty())
    }
}

fn say_md(month: i64, day: i64) -> String {
    let m = MONTHS[(month - 1).clamp(0, 11) as usize];
    format!("{day} {}", js_re!(r"^.").replace_with(m, |c| c.full().to_uppercase()))
}

async fn find_rem(db: &Db, user: &User, who: &str) -> Result<Option<Rem>> {
    let w = js_re!(r"'s(?: birthday)?$").replace(&person_name(who).to_lowercase(), "");
    let rows: Vec<Rem> = db.query(r"SELECT * FROM well_remembrance WHERE user_id=$1 ORDER BY id DESC", params![user.id]).await?.iter().map(Rem::from_row).collect();
    if let Some(r) = rows.iter().find(|r| r.who.to_lowercase() == w) {
        return Ok(Some(r.clone()));
    }
    Ok(rows.into_iter().find(|r| {
        let lw = r.who.to_lowercase();
        lw.starts_with(&w) || w.starts_with(&lw)
    }))
}

/// Arm (or re-arm) the one gentle message for the next time the day comes round.
async fn arm(db: &Db, user: &User, r: &Rem, now: DateTime<Utc>) -> Result<()> {
    if let Some(j) = r.job_id.filter(|j| *j != 0) {
        cancel_job(db, j).await?;
    }
    if !r.notify {
        db.query(r"UPDATE well_remembrance SET job_id=NULL WHERE id=$1", params![r.id]).await?;
        return Ok(());
    }
    let id = schedule(db, NewJob { user_id: Some(user.id), kind: "well_remember".into(), payload: Some(json!({ "id": r.id })), run_at: Some(next_yearly(r.month, r.day, user, now, 10)), cron: None, tz: None }).await?;
    db.query(r"UPDATE well_remembrance SET job_id=$2 WHERE id=$1", params![r.id, id]).await?;
    Ok(())
}

fn rem_text(r: &Rem) -> String {
    let lead = if r.kind == "birthday" { format!("Today is {}'s birthday. Thinking of you.", r.who) } else { format!("Thinking of {} with you today.", r.who) };
    match r.words.as_deref().filter(|w| !w.is_empty()) {
        Some(w) => format!("{lead} You wrote:\n\n\"{w}\""),
        None => format!("{lead} Go gently."),
    }
}

async fn set_notify(db: &Db, user: &User, r: &Rem, on: bool, now: DateTime<Utc>) -> Result<String> {
    db.query(r"UPDATE well_remembrance SET notify=$2 WHERE id=$1", params![r.id, on]).await?;
    arm(db, user, &Rem { notify: on, ..r.clone() }, now).await?;
    Ok(if on {
        let more = if r.has_words() { String::new() } else { format!(" If there are words you'd like to hear that day, say \"words for {}: ...\"", r.who) };
        format!("I'll send you one gentle message on {}.{more}", say_md(r.month, r.day))
    } else {
        format!("I'll keep {} quietly and won't send anything.", say_md(r.month, r.day))
    })
}

/* =====================================================================
 * 9. Time capsule
 * ===================================================================== */

/// What the birthday answer to a capsule question set on the in-memory user (TypeScript wrote `ctx.user.prefs`
/// directly in fill, which can't mutate here), so the very next look sees it before the database write lands.
static BIRTHDAYS: LazyLock<RwLock<HashMap<i64, (i64, i64)>>> = LazyLock::new(Default::default);

/// The person's own birthday, if they told me ("my birthday is 3 May") or keep it in their dates.
async fn own_birthday(db: &Db, user: &User) -> Result<Option<(i64, i64)>> {
    if let Some(b) = wb(user).get("birthday").filter(|b| truthy(&b["month"]) && truthy(&b["day"])) {
        return Ok(Some((b["month"].as_f64().unwrap_or(0.0) as i64, b["day"].as_f64().unwrap_or(0.0) as i64)));
    }
    if let Some(b) = BIRTHDAYS.read().unwrap_or_else(|e| e.into_inner()).get(&user.id) {
        return Ok(Some(*b));
    }
    let r = db.one(r"SELECT extract(month from on_date)::int AS m, extract(day from on_date)::int AS d FROM dates WHERE user_id=$1 AND label ~* '^(my )?(own )?(birthday|bday)$' ORDER BY id DESC LIMIT 1", params![user.id]).await?;
    Ok(r.map(|r| (r.int("m"), r.int("d"))))
}

/// luxon `plus({ [unit]: n })` on a day; None when the result is out of range (luxon's invalid DateTime).
fn plus_unit(d: NaiveDate, unit: &str, n: f64) -> Option<NaiveDate> {
    if !n.is_finite() || n.abs() > 1e9 {
        return None;
    }
    let n = n as i64;
    match unit {
        "days" => d.checked_add_signed(Duration::try_days(n)?),
        "weeks" => d.checked_add_signed(Duration::try_days(n.checked_mul(7)?)?),
        "months" => plus_months(d, n),
        _ => plus_years(d, n),
    }
}

/// When a capsule should arrive, as an ISO day, or "birthday" when it needs the person's birthday first.
async fn capsule_day(db: &Db, user: &User, when: &str, now: DateTime<Utc>) -> Result<Option<String>> {
    let t0 = today(user, now);
    let w = js_trim(&when.to_lowercase()).to_string();
    if js_re!(r"\bbirthday|bday\b").test(&w) {
        let Some((bm, bd)) = own_birthday(db, user).await? else { return Ok(Some("birthday".into())) };
        let mut d = local_date(next_yearly(bm, bd, user, now, 0), &user.tz);
        if d <= t0 {
            d = plus_years(d, 1).unwrap_or(d);
        }
        if js_re!(r"next year").test(&w) && d.year() == t0.year() {
            d = plus_years(d, 1).unwrap_or(d);
        }
        return Ok(Some(iso_day(d)));
    }
    if let Some(m) = js_re!(r"^(?:in\s+)?(\d+|a|an|one|two|three|six|twelve)\s+(days?|weeks?|months?|years?)$").exec(&js_re!(r"^in\s+").replace(&w, "in ")) {
        let n = match m.str(1) {
            "a" | "an" | "one" => 1.0,
            "two" => 2.0,
            "three" => 3.0,
            "six" => 6.0,
            "twelve" => 12.0,
            s => js_number(s),
        };
        let unit = format!("{}s", js_re!(r"s$").replace(m.str(2), ""));
        return Ok(plus_unit(t0, &unit, n).map(iso_day));
    }
    if js_re!(r"^(?:next year|a year from now|this time next year)$").test(&w) {
        return Ok(plus_years(t0, 1).map(iso_day));
    }
    Ok(parse_when(&w, &user.tz, now).map(|d| iso_day(local_date(d, &user.tz))))
}

/* =====================================================================
 * 10. On this day
 * ===================================================================== */

/// Never grief, health, cycles, quitting or heartbreak, even in the person's own notes.
fn sensitive() -> &'static crate::js::JsRegex {
    js_re!(r"\b(?:died|dead|death|passed|funeral|grave|grief|griev\w*|mourn\w*|condolence\w*|rip|cancer|tumou?r|diagnos\w*|hospital\w*|surgery|operation|doctor|clinic|sick|ill|illness|pain|symptom\w*|pills?|meds?|medication|therapy|therapist|depress\w*|anxiety|panic|period|cycle|pregnan\w*|miscarr\w*|fertility|ivf|quit|quitting|relapse\w*|slipped|sober|sobriety|rehab|smok\w*|drink\w*|betting|gambl\w*|divorce\w*|breakup|broke up|ex|no contact|fired|redundan\w*|debt|overdraft)\b", "i")
}

pub async fn on_this_day(db: &Db, user: &User, now: DateTime<Utc>) -> Result<Option<String>> {
    let t = today(user, now);
    let md = t.format("%m-%d").to_string();
    let names: Vec<String> = db.query(r"SELECT who FROM well_remembrance WHERE user_id=$1", params![user.id]).await?.iter().map(|r| r.string("who").to_lowercase()).collect();
    let safe = |s: &str| !sensitive().test(s) && !names.iter().any(|n| s.to_lowercase().contains(n.as_str()));
    let years = |y: i64| if t.year() as i64 - y == 1 { "A year ago today".to_string() } else { format!("{} years ago today", t.year() as i64 - y) };
    let trips = db
        .query(
            "SELECT destination, extract(year from starts_on)::int AS y FROM trips WHERE user_id=$1 AND status<>'cancelled' AND starts_on IS NOT NULL AND extract(year from starts_on) < $2\n       AND to_char(starts_on,'MM-DD') <= $3 AND to_char(COALESCE(ends_on, starts_on),'MM-DD') >= $3 AND extract(year from COALESCE(ends_on, starts_on)) = extract(year from starts_on) ORDER BY starts_on DESC LIMIT 3",
            params![user.id, t.year(), md.clone()],
        )
        .await?;
    let notes = db.query(r"SELECT text, extract(year from created_at AT TIME ZONE $2)::int AS y FROM notes WHERE user_id=$1 AND to_char(created_at AT TIME ZONE $2,'MM-DD')=$3 AND extract(year from created_at AT TIME ZONE $2) < $4 ORDER BY id DESC LIMIT 5", params![user.id, user.tz.clone(), md.clone(), t.year()]).await?;
    let mems = db.query(r"SELECT fact AS text, extract(year from created_at AT TIME ZONE $2)::int AS y FROM memories WHERE user_id=$1 AND confirmed AND to_char(created_at AT TIME ZONE $2,'MM-DD')=$3 AND extract(year from created_at AT TIME ZONE $2) < $4 ORDER BY id DESC LIMIT 5", params![user.id, user.tz.clone(), md, t.year()]).await?;
    let mut options: Vec<String> = Vec::new();
    for x in trips.iter().filter(|x| safe(&x.string("destination"))) {
        let dest = js_re!(r"\b[a-z]", "g").replace_with(&x.string("destination"), |c| c.full().to_uppercase());
        options.push(format!("{} you were in {dest}.", years(x.int("y"))));
    }
    for x in notes.iter().filter(|x| safe(&x.string("text"))) {
        options.push(format!("{} you noted: \"{}\"", years(x.int("y")), clip(&x.string("text"))));
    }
    for x in mems.iter().filter(|x| safe(&x.string("text"))) {
        options.push(format!("{} you told me {}.", years(x.int("y")), clip(&yours(&x.string("text")))));
    }
    Ok(if options.is_empty() { None } else { Some(options[t.ordinal() as usize % options.len()].clone()) })
}
fn clip(s: &str) -> String {
    if js_len(s) > 100 {
        format!("{}...", js_slice(s, 0, Some(97)).trim_end_matches(|c: char| c.is_whitespace() || c == '\u{feff}'))
    } else {
        s.to_string()
    }
}

/* ---------------- words ---------------- */

const DATE: &str = r"((?:\d{1,2}(?:st|nd|rd|th)?\s+(?:of\s+)?(?:jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*|(?:jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*\s+\d{1,2}(?:st|nd|rd|th)?)(?:,?\s+\d{4})?)";

fn day_kind(k: Option<&str>) -> &'static str {
    if k.map(str::to_lowercase).as_deref() == Some("birthday") { "birthday" } else { "day" }
}

/// Top-level side effects of the TypeScript module, in source order.
pub fn register() {
    add_schema(r"CREATE TABLE IF NOT EXISTS well_remembrance (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), who TEXT NOT NULL, kind TEXT NOT NULL DEFAULT 'passing', month INT NOT NULL, day INT NOT NULL, year INT, words TEXT, notify BOOLEAN NOT NULL DEFAULT false, job_id INT, created_at TIMESTAMPTZ DEFAULT now())");
    add_schema(r"CREATE INDEX IF NOT EXISTS well_remembrance_user ON well_remembrance(user_id)");
    add_schema(r"CREATE TABLE IF NOT EXISTS well_capsules (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), body TEXT NOT NULL, deliver_on DATE NOT NULL, delivered_at TIMESTAMPTZ, job_id INT, created_at TIMESTAMPTZ DEFAULT now())");

    let rem_add = Action::new("remembrance.add", 1, r#"Keep a grief or remembrance date quietly: the day someone died ('Dad passed on 4 June 2019') or a day to remember them ('remembrance: Grandma's birthday, 12 August'). Nothing is sent unless the person then asks for one gentle message on the day. `kind` passing, birthday or day."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"who":{"type":"string","minLength":1,"maxLength":40},"on":{"type":"string","minLength":3,"maxLength":40},"kind":{"type":"string","enum":["passing","birthday","day"]},"words":{"type":"string","maxLength":500}},"required":["who","on"]}"#)
        .run(|args, ctx| async move {
            let on = args["on"].as_str().unwrap_or("");
            let Some(d) = day_month(on, &ctx.user, ctx.now) else {
                bail!("I couldn't read a day in \"{on}\". Which day should I keep, like 4 June?");
            };
            let kind = args["kind"].as_str().unwrap_or("passing").to_string();
            let who = js_re!(r"'s$", "i").replace(&person_name(args["who"].as_str().unwrap_or("")), "");
            let words = args["words"].as_str().map(str::to_string);
            ctx.db.query(r"DELETE FROM well_remembrance WHERE user_id=$1 AND lower(who)=lower($2) AND kind=$3", params![ctx.user.id, who.clone(), kind.clone()]).await?;
            let r = ctx
                .db
                .one(
                    r"INSERT INTO well_remembrance (user_id, who, kind, month, day, year, words, notify) VALUES ($1,$2,$3,$4,$5,$6,$7,$8) RETURNING *",
                    params![ctx.user.id, who.clone(), kind.clone(), d.month, d.day, d.year, words.clone(), words.as_deref().is_some_and(|w| !w.is_empty())],
                )
                .await?
                .map(|r| Rem::from_row(&r))
                .ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'notify')"))?;
            if r.notify {
                arm(&ctx.db, &ctx.user, &r, ctx.now).await?;
            }
            let md = say_md(d.month as i64, d.day as i64);
            let lead = if kind == "passing" {
                format!("I'm so sorry about {who}. I've kept {md}, quietly.")
            } else {
                format!("I've kept {who}{}, {md}, quietly.", if kind == "birthday" { "'s birthday" } else { "'s day" })
            };
            if r.notify {
                return Ok(ActionResult::reply(format!("{lead} On the day I'll send you your words, and nothing else.")).with_undo(json!({ "id": r.id })));
            }
            Ok(ActionResult::reply(format!("{lead} It won't show up anywhere unless you want it to. Would you like one gentle message from me on the day?"))
                .with_buttons(vec![Button::new("Yes, on the day", format!("wb:r:on:{}", r.id)), Button::new("No, just keep it", format!("wb:r:off:{}", r.id))])
                .with_undo(json!({ "id": r.id })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query(r"UPDATE jobs SET active=false WHERE kind='well_remember' AND user_id=$1 AND payload->>'id'=$2", params![ctx.user.id, js_string(&p["id"])]).await?;
            ctx.db.query(r"DELETE FROM well_remembrance WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Taken back.".into())
        });

    let rem_words = Action::new("remembrance.words", 1, r#"The person's own words for a remembrance day ('words for Dad: ...'). Turns on the one gentle message for that day, which carries these words."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"who":{"type":"string","minLength":1,"maxLength":40},"words":{"type":"string","minLength":1,"maxLength":500}},"required":["who","words"]}"#).run(|args, ctx| async move {
        let who = args["who"].as_str().unwrap_or("");
        let words = args["words"].as_str().unwrap_or("").to_string();
        let Some(r) = find_rem(&ctx.db, &ctx.user, who).await? else {
            let p = person_name(who);
            return Ok(ActionResult::reply(format!("I don't have a day kept for {p}. Tell me the day first, like \"{p} passed on 4 June\".")));
        };
        ctx.db.query(r"UPDATE well_remembrance SET words=$2, notify=true WHERE id=$1", params![r.id, js_trim(&words)]).await?;
        arm(&ctx.db, &ctx.user, &Rem { words: Some(words), notify: true, ..r.clone() }, ctx.now).await?;
        Ok(ActionResult::reply(format!("Kept. On {} I'll send you your words, and nothing else.", say_md(r.month, r.day))))
    });

    let rem_notify = Action::new("remembrance.notify", 1, r#"Turn the one gentle message on a remembrance day on or off, for one person."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"who":{"type":"string","minLength":1,"maxLength":40},"on":{"type":"boolean"}},"required":["who","on"]}"#).run(|args, ctx| async move {
        let who = args["who"].as_str().unwrap_or("");
        let Some(r) = find_rem(&ctx.db, &ctx.user, who).await? else {
            return Ok(ActionResult::reply(format!("I don't have a day kept for {}.", person_name(who))));
        };
        Ok(ActionResult::reply(set_notify(&ctx.db, &ctx.user, &r, args["on"] == Value::Bool(true), ctx.now).await?))
    });

    on_button("r", |db, user, parts, now| async move {
        let r = db.one(r"SELECT * FROM well_remembrance WHERE id=$1 AND user_id=$2", params![part_num(&parts, 1), user.id]).await?.map(|r| Rem::from_row(&r));
        let Some(r) = r else { return Ok(ButtonReply::text("I don't have that day any more.")) };
        Ok(ButtonReply::text(set_notify(&db, &user, &r, parts.first().map(String::as_str) == Some("on"), now).await?))
    });

    let rem_list = Action::new("remembrance.list", 1, r#"Show the remembrance dates the person has kept."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#).run(|_a, ctx| async move {
        let rows: Vec<Rem> = ctx.db.query(r"SELECT * FROM well_remembrance WHERE user_id=$1 ORDER BY month, day", params![ctx.user.id]).await?.iter().map(Rem::from_row).collect();
        if rows.is_empty() {
            return Ok(ActionResult::reply("There are no remembrance dates kept."));
        }
        Ok(ActionResult::reply(
            rows.iter()
                .map(|r| format!("- {}{}, {}{}", r.who, if r.kind == "birthday" { "'s birthday" } else { "" }, say_md(r.month, r.day), if r.notify { ", a gentle message on the day" } else { ", kept quietly" }))
                .collect::<Vec<_>>()
                .join("\n"),
        ))
    });

    on_job("well_remember", |job, deps| async move {
        let Some(user) = job_user(&job, &deps).await else { return Ok(()) };
        let r = deps.db.one(r"SELECT * FROM well_remembrance WHERE id=$1", params![&job.payload["id"]]).await?.map(|r| Rem::from_row(&r));
        let Some(r) = r.filter(|r| r.notify) else { return Ok(()) };
        // A quiet day holds it; calm mode moves it into the morning brief (see below).
        push(&deps, &user, "well_remember", &rem_text(&r), PushOpts::default()).await?;
        arm(&deps.db, &user, &r, Utc::now() + Duration::milliseconds(86_400_000)).await?;
        Ok(())
    });

    // Only in calm mode, where pings wait for the brief, and only on the day, and only if asked for.
    add_brief_section("well_remembrance", 15.0, |db, user, now, _opts| async move {
        if !is_calm(&user) {
            return Ok(vec![]);
        }
        let t = today(&user, now);
        let rows = db.query(r"SELECT * FROM well_remembrance WHERE user_id=$1 AND notify AND month=$2 AND day=$3", params![user.id, t.month(), t.day()]).await?;
        Ok(rows.iter().take(1).map(|r| js_re!(r"\n+", "g").replace(&rem_text(&Rem::from_row(r)), " ")).collect())
    });

    let capsule_add = Action::new("capsule.add", 1, r#"A time capsule: a message or letter to the person's future self, delivered once on a date, exactly as written. `when` in words: 'in 6 months', 'next year', 'on my birthday next year', '1 January 2028'. `body` is their message."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"when":{"type":"string","minLength":2,"maxLength":60},"body":{"type":"string","maxLength":4000}},"required":["when"]}"#)
        .needs(|args, ctx| async move {
            let when = args["when"].as_str().unwrap_or("");
            let d = capsule_day(&ctx.db, &ctx.user, when, ctx.now).await?;
            if d.as_deref() == Some("birthday") {
                return Ok(Some(Ask::new("birthday", "When's your birthday? I'll deliver it then.")));
            }
            if d.is_none() {
                return Ok(Some(Ask::new("when", format!("I couldn't read a date in \"{when}\". When should it arrive?"))));
            }
            if js_trim(args["body"].as_str().unwrap_or("")).is_empty() {
                return Ok(Some(Ask::new("body", "What would you like to say to future you? Write it all in one message.")));
            }
            Ok(None)
        })
        .fill(|need, answer, _args, ctx| {
            if need == "body" {
                return if !js_trim(answer).is_empty() && parse_by_rules(answer).is_none() && parse_loose(answer, Utc::now()).is_none() { Some(obj! { "body" => answer }) } else { None };
            }
            if need == "when" {
                return parse_when(answer, &ctx.user.tz, ctx.now).map(|_| obj! { "when" => answer });
            }
            if need == "birthday" {
                let d = day_month(answer, &ctx.user, ctx.now)?;
                let mut next = wb(&ctx.user);
                next.insert("birthday".into(), json!({ "month": d.month, "day": d.day }));
                BIRTHDAYS.write().unwrap_or_else(|e| e.into_inner()).insert(ctx.user.id, (d.month as i64, d.day as i64));
                let db = ctx.db.clone();
                let id = ctx.user.id;
                tokio::spawn(async move {
                    let _ = db.query(r"UPDATE users SET prefs = jsonb_set(prefs, '{wb}', $2::jsonb, true) WHERE id=$1", params![id, P::json(&next)]).await;
                });
                return Some(Map::new());
            }
            None
        })
        .run(|args, ctx| async move {
            let Some(day) = capsule_day(&ctx.db, &ctx.user, args["when"].as_str().unwrap_or(""), ctx.now).await?.filter(|d| d != "birthday") else {
                bail!("I couldn't work out when to send it. When should it arrive?");
            };
            let t0 = today(&ctx.user, ctx.now);
            if day <= iso_day(t0) {
                bail!("That day is already here. Pick a day in the future and I'll keep it sealed until then.");
            }
            if plus_years(t0, 25).is_some_and(|l| day > iso_day(l)) {
                bail!("That's further than I can promise to keep it. Pick a day within 25 years?");
            }
            let raw = args["body"].as_str().unwrap_or("").to_string();
            if js_trim(&raw).is_empty() {
                bail!("What would you like to say to future you?");
            }
            // Untouched: the sentence parser trims a closing full stop, so take the words from the message itself when they're in it.
            let src = js_re!(r"^\[[^\]]+\]\s*").replace(ctx.source_message.as_deref().unwrap_or(""), "");
            let body = match src.find(&raw) {
                Some(at) => src[at..].to_string(),
                None => raw,
            };
            let id = ctx.db.one(r"INSERT INTO well_capsules (user_id, body, deliver_on) VALUES ($1,$2,$3) RETURNING id", params![ctx.user.id, body, day.clone()]).await?.map(|r| r.int("id")).ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'id')"))?;
            let d = day_of(&day).ok_or_else(|| anyhow!("Invalid DateTime"))?;
            let run_at = at_local(d, 9, 0, &ctx.user.tz);
            let job_id = schedule(&ctx.db, NewJob { user_id: Some(ctx.user.id), kind: "well_capsule".into(), payload: Some(json!({ "id": id })), run_at: Some(run_at), cron: None, tz: None }).await?;
            ctx.db.query(r"UPDATE well_capsules SET job_id=$2 WHERE id=$1", params![id, job_id]).await?;
            Ok(ActionResult::reply(format!("Sealed. I'll send it to you on {}, exactly as you wrote it, and not before.", d.format("%a %-d %B %Y"))).with_undo(json!({ "id": id, "job": job_id })))
        })
        .undo(|p, ctx| async move {
            cancel_job(&ctx.db, p["job"].as_f64().unwrap_or(0.0) as i64).await?;
            ctx.db.query(r"DELETE FROM well_capsules WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Unsealed and gone.".into())
        });

    let capsule_list = Action::new("capsule.list", 1, r#"Show sealed time capsules: only when each arrives, never what's inside."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#).run(|_a, ctx| async move {
        let rows = ctx.db.query(r"SELECT to_char(deliver_on,'YYYY-MM-DD') AS deliver_on FROM well_capsules WHERE user_id=$1 AND delivered_at IS NULL ORDER BY deliver_on", params![ctx.user.id]).await?;
        if rows.is_empty() {
            return Ok(ActionResult::reply(r#"Nothing sealed. Say "a letter to myself in 6 months: ..." to write one."#));
        }
        let days: Vec<String> = rows.iter().map(|r| day_of(&r.string("deliver_on")).map(|d| d.format("%-d %b %Y").to_string()).unwrap_or_else(|| "Invalid DateTime".into())).collect();
        let count = if rows.len() == 1 { "One sealed letter".to_string() } else { format!("{} sealed letters", rows.len()) };
        Ok(ActionResult::reply(format!("{count}, arriving {}. What's inside stays sealed until then.", days.join(", "))))
    });

    on_job("well_capsule", |job, deps| async move {
        let Some(user) = job_user(&job, &deps).await else { return Ok(()) };
        let c = deps.db.one(r"SELECT id, body, created_at, delivered_at FROM well_capsules WHERE id=$1", params![&job.payload["id"]]).await?;
        let Some(c) = c.filter(|c| c.is_null("delivered_at")) else { return Ok(()) };
        let written = local(c.time("created_at").unwrap_or_else(|| from_ms(0)), &user.tz).format("%-d %B %Y").to_string();
        // The person set this up themselves, for this day: it comes like their own reminder. The words go inside a block so nothing reformats them.
        let text = format!("A letter from you, written on {written}:\n\n```\n{}\n```", c.string("body").replace("```", "'''"));
        let ok = push(&deps, &user, "reminder", &text, PushOpts { exempt: true, ..Default::default() }).await?;
        if ok {
            deps.db.query(r"UPDATE well_capsules SET delivered_at=now() WHERE id=$1", params![c.int("id")]).await?;
        } else {
            schedule(&deps.db, NewJob { user_id: Some(user.id), kind: "well_capsule".into(), payload: Some(json!({ "id": c.int("id") })), run_at: Some(Utc::now() + Duration::milliseconds(3 * 3_600_000)), cron: None, tz: None }).await?;
        }
        Ok(())
    });

    let otd_settings = Action::new("onthisday.settings", 1, r#"Turn 'on this day' in the morning brief on or off: one gentle memory a day at most, from the person's own trips, notes and memories from a year or more ago."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"on":{"type":"boolean"}},"required":["on"]}"#).run(|args, mut ctx| async move {
        let on = args["on"] == Value::Bool(true);
        set_wb(&ctx.db, &mut ctx.user, obj! { "otdOff" => if on { Value::Null } else { Value::Bool(true) } }).await?;
        Ok(ActionResult::reply(if on { "On this day is back in your morning brief, when there's something gentle to show." } else { r#"No more on this day in your brief. Say "start on this day" if you want it back."# }))
    });

    let otd_show = Action::new("onthisday.show", 1, r#"Show today's 'on this day' memory, from the person's own trips, notes and confirmed memories a year or more ago."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#).run(|_a, ctx| async move {
        Ok(ActionResult::reply(on_this_day(&ctx.db, &ctx.user, ctx.now).await?.unwrap_or_else(|| "Nothing from this day in earlier years yet. Notes, trips and things you tell me now become the memories later.".into())))
    });

    add_brief_section("well_otd", 80.0, |db, user, now, _opts| async move {
        if wb(&user).get("otdOff").is_some_and(truthy) {
            return Ok(vec![]);
        }
        Ok(on_this_day(&db, &user, now).await?.into_iter().collect())
    });

    crate::policy::registry::register(vec![rem_add, rem_words, rem_notify, rem_list, capsule_add, capsule_list, otd_settings, otd_show]);

    add_rules(vec![
        // Things die too ("my phone died on 3 March", "the deadline passed on 4 June"): those are not losses to remember.
        rule(rx(&[r"(?:my\s+)?(?!(?:the|a|an|my|our)?\s*(?:phone|laptop|battery|car|tv|computer|pc|plant|plants|deadline|offer|bill|exam|test|power|lights?|generator|engine|hard ?drive|printer|router|wifi|internet|dream|project|sale|deal|visa|card|account|app|game|show|series|vote|motion|law|bill|storm|fever|cold)s?\b)(.{1,30}?)\s+(?:passed away|passed|died|left us)\s+(?:on\s+)?", DATE].concat()), |m| {
            Some(Intent::new("remembrance.add", obj! { "who" => m.s(1), "on" => m.s(2), "kind" => "passing" }))
        }),
        rule(rx(&[r"(?:we|i) lost (?:my\s+|our\s+)?(.{1,30}?)\s+on\s+", DATE].concat()), |m| Some(Intent::new("remembrance.add", obj! { "who" => m.s(1), "on" => m.s(2), "kind" => "passing" }))),
        rule(rx(&[r"(?:remembrance(?: day)?|in memory(?: of)?|keep in remembrance)[:,]?\s+(?:my\s+)?(.{1,30}?)(?:'s)?\s+(birthday|day)?[,]?\s*(?:on\s+|is\s+)?", DATE].concat()), |m| {
            Some(Intent::new("remembrance.add", obj! { "who" => m.s(1), "on" => m.s(3), "kind" => day_kind(m.get(2)) }))
        }),
        rule(rx(&[r"(?:remembrance(?: day)?|in memory(?: of)?|keep in remembrance)[:,]?\s+", DATE, r"[,:]?\s+(?:for\s+)?(?:my\s+)?(.{1,30}?)(?:'s)?(?:\s+(birthday|day))?"].concat()), |m| {
            Some(Intent::new("remembrance.add", obj! { "who" => m.s(2), "on" => m.s(1), "kind" => day_kind(m.get(3)) }))
        }),
        rule(rx(r"(?:words|a message|my words) for (?:my\s+)?(.{1,30}?)(?:'s day)?\s*[:,-]\s*(.{1,500})"), |m| Some(Intent::new("remembrance.words", obj! { "who" => m.s(1), "words" => m.s(2) }))),
        rule(rx(r"(?:no message|don'?t (?:send|message) me|stop the message|no messages?) (?:for|about|on) (?:my\s+)?(.{1,30}?)(?:'s day)?"), |m| Some(Intent::new("remembrance.notify", obj! { "who" => m.s(1), "on" => false }))),
        rule(rx(r"(?:send me a (?:gentle )?message|message me) on (?:my\s+)?(.{1,30}?)(?:'s)? day"), |m| Some(Intent::new("remembrance.notify", obj! { "who" => m.s(1), "on" => true }))),
        rule(rx(r"(?:my )?remembrance(?: dates| days)?|(?:show )?(?:my )?remembrance list"), |_| Some(Intent::bare("remembrance.list"))),
        rule(rx(r"(?:send (?:this|it) to me|a letter to (?:myself|me|future me)|(?:a )?time capsule|a note to (?:myself|future me)|write to (?:myself|future me))\s+((?:in|on|for)\s+.{2,40}?|next year)\s*[:,-]\s*([\s\S]{1,4000})"), |m| {
            Some(Intent::new("capsule.add", obj! { "when" => js_re!(r"^(?:on|for)\s+", "i").replace(m.str(1), ""), "body" => m.s(2) }))
        }),
        rule(rx(r"(?:a letter to (?:myself|me|future me)|(?:a )?time capsule|a note to (?:myself|future me)|write to (?:myself|future me))\s+((?:in|on|for)\s+.{2,40}?|next year)"), |m| {
            Some(Intent::new("capsule.add", obj! { "when" => js_re!(r"^(?:on|for)\s+", "i").replace(m.str(1), "") }))
        }),
        rule(rx(r"(?:my )?(?:time capsules|sealed letters|letters to (?:myself|future me))"), |_| Some(Intent::bare("capsule.list"))),
        rule(rx(r"(stop|start|turn off|turn on|no more|pause|resume) (?:the )?on this day"), |m| Some(Intent::new("onthisday.settings", obj! { "on" => js_re!(r"^(?:start|turn on|resume)$", "i").test(m.str(1)) }))),
        rule(rx(r"(?:what happened )?on this day|(?:show me )?on this day"), |_| Some(Intent::bare("onthisday.show"))),
    ]);

    add_examples("remembrance.add", &["Dad passed on 4 June 2019", "remembrance: 12 August, Grandma's birthday", "in memory of Grandpa on 9 May", "we lost Mum on 3 March 2021"]);
    add_examples("remembrance.words", &["words for Dad: you taught me to be brave"]);
    add_examples("remembrance.notify", &["no message for Dad", "send me a message on Dad's day"]);
    add_examples("remembrance.list", &["my remembrance dates"]);
    add_examples("capsule.add", &["a letter to myself in 6 months: be proud of how far you've come", "time capsule for next year: did you start the band?", "send this to me in 2 years: hello future me"]);
    add_examples("capsule.list", &["my time capsules"]);
    add_examples("onthisday.settings", &["stop on this day", "start on this day"]);
    add_examples("onthisday.show", &["on this day"]);

    add_cues("remembrance", &["passed away", "passed", "died", "lost my", "anniversary of", "remembrance", "in memory", "grief"]);
    add_cues("capsule", &["time capsule", "letter to myself", "future me", "future self"]);
    add_cues("onthisday", &["on this day", "a year ago", "memories"]);

    add_capability(
        Card {
            key: "remembrance".into(),
            name: "Remembrance dates".into(),
            cues: ["passed away", "remembrance", "anniversary of", "grief", "in memory"].map(String::from).to_vec(),
            what: "Keep the days that matter for someone you've lost, quietly. If you'd like, one gentle message on the day, in your own words.".into(),
            say: ["Dad passed on 4 June 2019", "remembrance: 12 August, Grandma's birthday", "words for Dad: you taught me to be brave"].map(String::from).to_vec(),
            then: "Nothing is sent unless you ask, date by date. These days never appear in on this day, Wrapped or anything cheerful.".into(),
            limits: None,
        },
        "Body and mind",
    );
    add_capability(
        Card {
            key: "time_capsule".into(),
            name: "Time capsule".into(),
            cues: ["time capsule", "letter to myself", "future me", "future self"].map(String::from).to_vec(),
            what: "Write to your future self. I keep it sealed and send it once, on the day you chose, exactly as you wrote it.".into(),
            say: ["a letter to myself in 6 months: ...", "time capsule for my birthday: ...", "my time capsules"].map(String::from).to_vec(),
            then: "Your letter stays sealed; even the list shows only the dates.".into(),
            limits: None,
        },
        "Your day",
    );
    add_capability(
        Card {
            key: "on_this_day".into(),
            name: "On this day".into(),
            cues: ["on this day", "a year ago today", "memories"].map(String::from).to_vec(),
            what: "Some mornings, one gentle memory in your brief from a year or more ago: a trip, a note, something you told me.".into(),
            say: ["on this day", "stop on this day"].map(String::from).to_vec(),
            then: "Never anything about grief, health, your cycle or quitting.".into(),
            limits: None,
        },
        "Your day",
    );
}
