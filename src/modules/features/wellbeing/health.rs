//! Port of `lifeline-ts/src/modules/features/wellbeing/health.ts` (296 lines of TypeScript).
//!
//! Health admin: checkup reminders on the person's own schedule, a private symptom log, and a one-page
//! plain summary of the last 90 days to show a doctor. The summary reports what was logged and nothing
//! else: no interpretation, no diagnosis, no advice.

use super::shared::{cap, days_between, day_of, first, fmt_day, iso_day, local, month_of, past_day, plus_days, plus_months, plus_years, rx, say_day, to_num, today, MONTHS};
use crate::base::plugins::{add_brief_section, add_capability, add_cues, add_examples, add_rules, add_schema, Card};
use crate::prelude::*;

/// Words that make something a health appointment, so "gym every week" never becomes a checkup.
pub const HEALTH_WORD: &str = r"(?:check ?-?ups?|checks?|tests?|screenings?|jabs?|shots?|vaccin\w*|boosters?|exams?|scans?|smears?|pap|mammograms?|dentist|dental|hygienist|eye|eyes|optician|hearing|physio|blood ?work|bloods|blood pressure|cholesterol|prostate|skin|mole|colonoscopy|appointment|review)";

#[derive(Debug, Clone)]
struct Checkup {
    id: i64,
    name: String,
    every_months: Option<i64>,
    month: Option<i64>,
    next_due: String,
    last_done: Option<String>,
}
impl Checkup {
    fn from_row(r: &Row) -> Checkup {
        Checkup { id: r.int("id"), name: r.string("name"), every_months: r.i64("every_months"), month: r.i64("month"), next_due: r.string("next_due"), last_done: r.str("last_done") }
    }
}
const CHECKUPS: &str = r"SELECT id, name, every_months, month, to_char(next_due,'YYYY-MM-DD') AS next_due, to_char(last_done,'YYYY-MM-DD') AS last_done FROM well_checkups WHERE user_id=$1 AND active";

fn say_interval(every_months: Option<i64>, month: Option<i64>) -> String {
    if let Some(m) = month.filter(|m| *m != 0) {
        return format!("every {}", cap(MONTHS.get((m - 1) as usize).copied().unwrap_or("undefined")));
    }
    let em = every_months.unwrap_or(0);
    if em == 1 {
        "every month".into()
    } else if em == 12 {
        "every year".into()
    } else if em % 12 == 0 {
        format!("every {} years", js_num_str(em as f64 / 12.0))
    } else {
        format!("every {} months", every_months.map(|e| e.to_string()).unwrap_or_else(|| "null".into()))
    }
}

/// The next due day after `from` (inclusive of this month when it's the named month and nothing's been done yet).
fn next_due(every_months: Option<i64>, month: Option<i64>, from: NaiveDate, fresh: bool) -> String {
    if let Some(m) = month.filter(|m| *m != 0) {
        let mut d = NaiveDate::from_ymd_opt(from.year(), m as u32, 1).unwrap_or(from);
        let past = if fresh { plus_months(d, 1).is_some_and(|x| x <= from) } else { d <= from };
        if past {
            d = plus_years(d, 1).unwrap_or(d);
        }
        return iso_day(d);
    }
    iso_day(plus_months(from, every_months.unwrap_or(12)).unwrap_or(from))
}

fn words(s: &str) -> Vec<String> {
    let t = s.to_lowercase();
    let t = js_re!(r"dentist", "g").replace(&t, "dental");
    let t = js_re!(r"eyes|optician", "g").replace(&t, "eye");
    let t = js_re!(r"check ?-?ups?|checks?", "g").replace(&t, "check");
    let mut out: Vec<String> = Vec::new();
    for w in js_re!(r"[^a-z]+").split(&t) {
        if js_len(&w) > 2 && !["the", "my", "and", "for"].contains(&w.as_str()) && !out.contains(&w) {
            out.push(w);
        }
    }
    out
}
async fn find_checkup(db: &Db, user: &User, name: &str) -> Result<Option<Checkup>> {
    let all: Vec<Checkup> = db.query(&format!("{CHECKUPS} ORDER BY id"), params![user.id]).await?.iter().map(Checkup::from_row).collect();
    let want = words(name);
    let score = |c: &Checkup| {
        let ws = words(&c.name);
        ws.iter().filter(|w| want.contains(w) && *w != "check" && *w != "test").count() * 2 + ws.iter().filter(|w| want.contains(w)).count()
    };
    let mut scored: Vec<(Checkup, usize)> = all.into_iter().map(|c| { let s = score(&c); (c, s) }).filter(|(_, s)| *s > 0).collect();
    scored.sort_by_key(|a| std::cmp::Reverse(a.1));
    Ok(scored.into_iter().next().map(|(c, _)| c))
}

/* ---------------- symptoms ---------------- */

fn severity_re() -> &'static JsRegex {
    js_re!(r"(?:[,;\s]+(?:it'?s\s+|it was\s+)?(very mild|mild|slight|moderate|bad|very bad|severe|awful|\d{1,2}\s*\/\s*10))$", "i")
}

/* ---------------- the doctor summary ---------------- */

fn n1(v: f64) -> String {
    if v.is_finite() && v.fract() == 0.0 { js_num_str(v) } else { to_fixed(v, 1) }
}
fn js_min(v: &[f64]) -> f64 {
    v.iter().fold(f64::INFINITY, |a, &b| if a.is_nan() || b.is_nan() { f64::NAN } else { a.min(b) })
}
fn js_max(v: &[f64]) -> f64 {
    v.iter().fold(f64::NEG_INFINITY, |a, &b| if a.is_nan() || b.is_nan() { f64::NAN } else { a.max(b) })
}

struct Measure {
    name: String,
    value: Option<String>,
    unit: Option<String>,
    note: Option<String>,
    at: Option<DateTime<Utc>>,
}

/// The last 90 days, as logged, in plain lines. Exported for tests. No interpretation.
pub async fn health_summary(db: &Db, user: &User, now: DateTime<Utc>) -> Result<Option<String>> {
    let t0 = today(user, now);
    let since = plus_days(t0, -90);
    let since_at = super::shared::day_start(since, &user.tz);
    let fmt = |d: Option<DateTime<Utc>>| d.map(|d| local(d, &user.tz).format("%-d %b").to_string()).unwrap_or_else(|| "Invalid DateTime".into());
    let mut body: Vec<String> = Vec::new();
    let m: Vec<Measure> = db
        .query(r"SELECT name, value::text, unit, note, at FROM measures WHERE user_id=$1 AND at >= $2 AND name IN ('blood pressure','weight','sleep','mood','heart rate','blood sugar') ORDER BY at", params![user.id, since_at])
        .await?
        .iter()
        .map(|r| Measure { name: r.string("name"), value: r.str("value"), unit: r.str("unit"), note: r.str("note"), at: r.time("at") })
        .collect();
    let of = |name: &str| m.iter().filter(|r| r.name == name).collect::<Vec<_>>();
    let bp: Vec<&Measure> = of("blood pressure").into_iter().filter(|r| r.note.as_deref().is_some_and(|n| !n.is_empty() && js_re!(r"\d+\/\d+").test(n))).collect();
    if !bp.is_empty() {
        let sys = |r: &Measure| js_number(r.note.as_deref().unwrap_or("").split('/').next().unwrap_or(""));
        let lo = bp.iter().skip(1).fold(bp[0], |a, b| if sys(b) < sys(a) { b } else { a });
        let hi = bp.iter().skip(1).fold(bp[0], |a, b| if sys(b) > sys(a) { b } else { a });
        let last = bp[bp.len() - 1];
        body.push(format!(
            "Blood pressure: {} reading{}, lowest {}, highest {}, latest {} ({}).",
            bp.len(),
            if bp.len() == 1 { "" } else { "s" },
            lo.note.as_deref().unwrap_or(""),
            hi.note.as_deref().unwrap_or(""),
            last.note.as_deref().unwrap_or(""),
            fmt(last.at)
        ));
    }
    for (name, label) in [("weight", "Weight"), ("heart rate", "Resting heart rate"), ("blood sugar", "Blood sugar")] {
        let rows: Vec<&Measure> = of(name).into_iter().filter(|r| r.value.is_some()).collect();
        if rows.is_empty() {
            continue;
        }
        let vals: Vec<f64> = rows.iter().map(|r| js_number(r.value.as_deref().unwrap_or(""))).collect();
        let last = rows[rows.len() - 1];
        let unit = match last.unit.as_deref() {
            Some(u) if !u.is_empty() => format!(" {u}"),
            _ => String::new(),
        };
        body.push(format!(
            "{label}: {} reading{}, {} to {}{unit}, latest {}{unit} ({}).",
            rows.len(),
            if rows.len() == 1 { "" } else { "s" },
            n1(js_min(&vals)),
            n1(js_max(&vals)),
            n1(vals[vals.len() - 1]),
            fmt(last.at)
        ));
    }
    let sleep: Vec<f64> = of("sleep").into_iter().filter(|r| r.value.is_some()).map(|r| js_number(r.value.as_deref().unwrap_or(""))).collect();
    if !sleep.is_empty() {
        body.push(format!(
            "Sleep: {} night{} logged, average {} hours ({} to {}).",
            sleep.len(),
            if sleep.len() == 1 { "" } else { "s" },
            n1(sleep.iter().sum::<f64>() / sleep.len() as f64),
            n1(js_min(&sleep)),
            n1(js_max(&sleep))
        ));
    }
    let mood: Vec<f64> = of("mood").into_iter().filter_map(|r| mood_score(r.value.as_deref(), r.note.as_deref())).collect();
    if !mood.is_empty() {
        body.push(format!(
            "Mood (self-rated): {} entr{}, average {} out of 5.",
            mood.len(),
            if mood.len() == 1 { "y" } else { "ies" },
            n1(mood.iter().sum::<f64>() / mood.len() as f64)
        ));
    }

    let meds = db
        .query(
            r"SELECT m.name, m.dose, m.times, m.active,
       count(*) FILTER (WHERE l.status='taken')::text AS taken, count(*) FILTER (WHERE l.status='skipped')::text AS skipped, count(*) FILTER (WHERE l.status='pending')::text AS open
     FROM medications m LEFT JOIN medication_logs l ON l.medication_id=m.id AND l.scheduled_for >= $2
     WHERE m.user_id=$1 GROUP BY m.id HAVING m.active OR count(l.id) > 0 ORDER BY m.name",
            params![user.id, since_at],
        )
        .await?;
    if !meds.is_empty() {
        body.push(String::new());
        body.push("Medication:".into());
        for x in &meds {
            let (t, s, o) = (js_number(&x.string("taken")), js_number(&x.string("skipped")), js_number(&x.string("open")));
            let dose = match x.str("dose") {
                Some(d) if !d.is_empty() => format!(" ({d})"),
                _ => String::new(),
            };
            let total = t + s + o;
            body.push(format!(
                "- {}{dose}, {}{}{}.",
                x.string("name"),
                x.strings("times").join(" and "),
                if x.flag("active") { "" } else { ", stopped" },
                if total != 0.0 && !total.is_nan() { format!(": {} taken, {} skipped, {} not answered", js_num_str(t), js_num_str(s), js_num_str(o)) } else { String::new() }
            ));
        }
    }

    let cyc = crate::modules::cycle::cycle_rows(db, user.id).await?;
    let horizon = iso_day(plus_days(since, -90));
    if cyc.iter().any(|c| c.started_on >= horizon) {
        let pic = crate::modules::cycle::cycle_picture(&cyc, &crate::modules::cycle::cycle_prefs(user), &iso_day(t0));
        body.push(String::new());
        body.push(format!(
            "Cycle: about {} days on average, periods about {} days, last started {}.",
            pic.length,
            pic.period_length,
            say_day(pic.last_start.as_deref().unwrap_or(""), &user.tz, now)
        ));
        let cs = db
            .query(r"SELECT lower(value) AS value, count(DISTINCT day)::text AS n FROM cycle_logs WHERE user_id=$1 AND kind='symptom' AND day >= $2::date GROUP BY lower(value) ORDER BY count(*) DESC LIMIT 6", params![user.id, iso_day(since)])
            .await?;
        if !cs.is_empty() {
            let parts: Vec<String> = cs.iter().map(|c| { let n = c.string("n"); format!("{} ({n} day{})", c.string("value"), if n == "1" { "" } else { "s" }) }).collect();
            body.push(format!("Logged with the cycle: {}.", parts.join(", ")));
        }
    }

    let sym = db.query(r"SELECT what, severity, at FROM well_symptoms WHERE user_id=$1 AND at >= $2 ORDER BY at DESC", params![user.id, since_at]).await?;
    if !sym.is_empty() {
        body.push(String::new());
        body.push("Symptoms logged:".into());
        for s in sym.iter().take(15) {
            let sev = match s.str("severity") {
                Some(v) if !v.is_empty() => format!(", {v}"),
                _ => String::new(),
            };
            body.push(format!("- {}: {}{sev}", fmt(s.time("at")), s.string("what")));
        }
        if sym.len() > 15 {
            body.push(format!("- and {} more", sym.len() - 15));
        }
    }
    if body.is_empty() {
        return Ok(None);
    }
    let who = user.name.clone().unwrap_or_else(|| "me".into());
    let mut lines = vec![
        format!("Health summary for {who}, {} to {}", fmt_day(since, "%-d %b"), fmt_day(t0, "%-d %b %Y")),
        "As logged in lifeline. Not a diagnosis or an interpretation.".to_string(),
        String::new(),
    ];
    for (i, l) in body.iter().enumerate() {
        if !(l.is_empty() && i > 0 && body[i - 1].is_empty()) {
            lines.push(l.clone());
        }
    }
    Ok(Some(js_re!(r"```", "g").replace(&lines.join("\n"), "'''")))
}

/// A mood entry on a 1 to 5 scale, whichever scale it was given on.
pub fn mood_score(value: Option<&str>, note: Option<&str>) -> Option<f64> {
    if let Some(f) = js_re!(r"(\d{1,2})\s*\/\s*(\d{1,2})").exec(note.unwrap_or("")) {
        let b = js_number(f.str(2));
        if b > 0.0 {
            return Some(js_round((js_number(f.str(1)) / b) * 50.0) / 10.0);
        }
    }
    let v = js_number(value?);
    if v <= 5.0 {
        Some(v)
    } else if v <= 10.0 {
        Some(v / 2.0)
    } else {
        None
    }
}

/* ---------------- words ---------------- */

const INTERVAL: &str = r"every\s+(\d+|two|three|four|five|six|twelve)\s+(months?|years?)|every\s+(month|year|other year)|(yearly|annually|monthly|once a year|every year|twice a year)";
fn interval(m: &Caps, at: usize) -> Map<String, Value> {
    let (n, unit, word, adverb) = (m.get(at), m.get(at + 1), m.get(at + 2), m.get(at + 3));
    if let Some(n) = n.filter(|n| !n.is_empty()) {
        let k = to_num(Some(n)).unwrap_or(1.0);
        return obj! { "every_months" => if js_re!(r"year", "i").test(unit.unwrap_or("undefined")) { k * 12.0 } else { k } };
    }
    let w = word.or(adverb).unwrap_or("").to_lowercase();
    if js_re!(r"other year").test(&w) {
        return obj! { "every_months" => 24 };
    }
    if js_re!(r"twice a year").test(&w) {
        return obj! { "every_months" => 6 };
    }
    if js_re!(r"month").test(&w) {
        return obj! { "every_months" => 1 };
    }
    obj! { "every_months" => 12 }
}

fn merge(mut a: Map<String, Value>, b: Map<String, Value>) -> Map<String, Value> {
    for (k, v) in b {
        a.insert(k, v);
    }
    a
}

/// Top-level side effects of the TypeScript module, in source order.
pub fn register() {
    add_schema(r"CREATE TABLE IF NOT EXISTS well_checkups (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), name TEXT NOT NULL, every_months INT, month INT, next_due DATE NOT NULL, last_done DATE, active BOOLEAN NOT NULL DEFAULT true, created_at TIMESTAMPTZ DEFAULT now())");
    add_schema(r"CREATE INDEX IF NOT EXISTS well_checkups_user ON well_checkups(user_id, active)");
    add_schema(r"CREATE TABLE IF NOT EXISTS well_symptoms (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), what TEXT NOT NULL, severity TEXT, at TIMESTAMPTZ NOT NULL DEFAULT now())");
    add_schema(r"CREATE INDEX IF NOT EXISTS well_symptoms_user ON well_symptoms(user_id, at)");

    let checkup_add = Action::new("checkup.add", 1, r#"A health checkup reminder on the person's own schedule: 'dental checkup every 6 months', 'eye test yearly', 'smear test every 3 years', 'flu jab every October'. `every_months` for an interval, or `month` 1-12 for a fixed month each year. Shown in the morning brief when due; never advice."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"name":{"type":"string","minLength":2,"maxLength":60},"every_months":{"type":"integer","minimum":1,"maximum":120},"month":{"type":"integer","minimum":1,"maximum":12}},"required":["name"]}"#)
        .run(|args, ctx| async move {
            let arg_name = args["name"].as_str().unwrap_or("").to_string();
            let every = args["every_months"].as_i64().filter(|v| *v != 0);
            let month = args["month"].as_i64().filter(|v| *v != 0);
            if every.is_none() && month.is_none() {
                bail!("How often is the {arg_name}? Say \"every 6 months\", \"yearly\" or \"every October\".");
            }
            let name = cap(&js_re!(r"^(?:my|a|an|the)\s+", "i").replace(js_trim(&arg_name), ""));
            let c_every = if month.is_some() { None } else { args["every_months"].as_i64() };
            let c_month = month;
            let t0 = today(&ctx.user, ctx.now);
            let due = next_due(c_every, c_month, t0, true);
            ctx.db.query(r"UPDATE well_checkups SET active=false WHERE user_id=$1 AND lower(name)=lower($2)", params![ctx.user.id, name.clone()]).await?;
            let r = ctx.db.one(r"INSERT INTO well_checkups (user_id, name, every_months, month, next_due) VALUES ($1,$2,$3,$4,$5) RETURNING id", params![ctx.user.id, name.clone(), c_every, c_month, due.clone()]).await?;
            let id = r.map(|r| r.int("id")).ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'id')"))?;
            let when = match day_of(&due) {
                Some(d) => fmt_day(d, if d.year() == t0.year() { "%B" } else { "%B %Y" }),
                None => "Invalid DateTime".into(),
            };
            let tail = if c_month.is_some() { String::new() } else { format!(" If you had one recently, say \"had my {} in March\" and I'll count from then.", name.to_lowercase()) };
            Ok(ActionResult::reply(format!("{name}, {}. I'll mention it in your morning brief when it's due, around {when}.{tail}", say_interval(c_every, c_month))).with_undo(json!({ "id": id })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query(r"UPDATE well_checkups SET active=false WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Taken back.".into())
        });

    let checkup_done = Action::new("checkup.done", 1, r#"Record that a checkup happened ('had my dental checkup', 'had my eye test in March'), which sets when the next one is due."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"name":{"type":"string","minLength":2,"maxLength":60},"when":{"type":"string"}},"required":["name"]}"#)
        .run(|args, ctx| async move {
            let arg_name = args["name"].as_str().unwrap_or("");
            let Some(c) = find_checkup(&ctx.db, &ctx.user, arg_name).await? else {
                return Ok(ActionResult::reply(format!("I'm not keeping a reminder for that. Say \"{} every year\" (or however often) to start one.", js_re!(r"^my\s+", "i").replace(arg_name, ""))));
            };
            let day = past_day(args["when"].as_str(), &ctx.user, ctx.now).unwrap_or_else(|| iso_day(today(&ctx.user, ctx.now)));
            let next = match day_of(&day) {
                Some(from) => next_due(c.every_months, c.month, from, false),
                None => String::new(),
            };
            ctx.db.query(r"UPDATE well_checkups SET last_done=$2, next_due=$3 WHERE id=$1", params![c.id, day, next.clone()]).await?;
            Ok(ActionResult::reply(format!("{}, done. The next one is due around {}.", c.name, say_day(&next, &ctx.user.tz, ctx.now)))
                .with_undo(json!({ "id": c.id, "last": c.last_done, "due": c.next_due })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query(r"UPDATE well_checkups SET last_done=$2, next_due=$3 WHERE id=$1 AND user_id=$4", params![&p["id"], &p["last"], &p["due"], ctx.user.id]).await?;
            Ok("Taken back.".into())
        });

    let checkup_list = Action::new("checkup.list", 1, r#"List health checkup reminders and when each is next due."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#).run(|_a, ctx| async move {
        let rows: Vec<Checkup> = ctx.db.query(&format!("{CHECKUPS} ORDER BY next_due"), params![ctx.user.id]).await?.iter().map(Checkup::from_row).collect();
        if rows.is_empty() {
            return Ok(ActionResult::reply(r#"No checkups yet. Say things like "dental checkup every 6 months" or "flu jab every October"."#));
        }
        let t = iso_day(today(&ctx.user, ctx.now));
        let lines: Vec<String> = rows
            .iter()
            .map(|c| {
                let next = if c.next_due <= t { "due now".to_string() } else { format!("around {}", say_day(&c.next_due, &ctx.user.tz, ctx.now)) };
                let last = match &c.last_done {
                    Some(l) if !l.is_empty() => format!(", last {}", say_day(l, &ctx.user.tz, ctx.now)),
                    _ => String::new(),
                };
                format!("- {}, {}: next {next}{last}", c.name, say_interval(c.every_months, c.month))
            })
            .collect();
        Ok(ActionResult::reply(lines.join("\n")))
    });

    let checkup_remove = Action::new("checkup.remove", 1, r#"Stop one health checkup reminder."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"name":{"type":"string","minLength":2}},"required":["name"]}"#)
        .run(|args, ctx| async move {
            let Some(c) = find_checkup(&ctx.db, &ctx.user, args["name"].as_str().unwrap_or("")).await? else {
                return Ok(ActionResult::reply("I wasn't keeping a reminder like that."));
            };
            ctx.db.query(r"UPDATE well_checkups SET active=false WHERE id=$1", params![c.id]).await?;
            Ok(ActionResult::reply(format!("No more reminders for the {}.", c.name.to_lowercase())).with_undo(json!({ "id": c.id })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query(r"UPDATE well_checkups SET active=true WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Back on.".into())
        });

    // A week ahead, on the day, then once a month while it's still open. Never daily.
    add_brief_section("well_checkups", 30.0, |db, user, now, _opts| async move {
        let t = iso_day(today(&user, now));
        let rows: Vec<Checkup> = db.query(&format!("{CHECKUPS} ORDER BY next_due"), params![user.id]).await?.iter().map(Checkup::from_row).collect();
        // What's due leads, and the "say ... once it's done" hint names that one; an older open one follows quietly.
        let mut said: Vec<(&Checkup, u8, String)> = rows
            .iter()
            .filter_map(|c| {
                let d = days_between(&t, &c.next_due);
                if d == 0 {
                    Some((c, 0, format!("{} is due now.", c.name)))
                } else if d == 7 {
                    Some((c, 1, format!("{} is due next week.", c.name)))
                } else if d < 0 && (-d) % 30 == 0 {
                    Some((c, 2, format!("{} is still open, no rush.", c.name)))
                } else {
                    None
                }
            })
            .collect();
        said.sort_by_key(|a| a.1);
        said.truncate(2);
        if said.is_empty() {
            return Ok(vec![]);
        }
        let mut parts = vec![said[0].2.clone(), format!("Say \"had my {}\" once it's done.", said[0].0.name.to_lowercase())];
        if let Some(second) = said.get(1).filter(|s| !s.2.is_empty()) {
            parts.push(second.2.clone());
        }
        Ok(vec![parts.join(" ")])
    });

    let symptom_log = Action::new("symptom.log", 1, r#"Log a symptom to the person's private symptom log ('log symptom: headache, mild'). `severity` in their words. For a doctor summary later; never interpreted."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"what":{"type":"string","minLength":2,"maxLength":120},"severity":{"type":"string","maxLength":30}},"required":["what"]}"#)
        .run(|args, ctx| async move {
            let mut what = js_trim(args["what"].as_str().unwrap_or("")).to_string();
            let mut sev: Option<String> = args["severity"].as_str().map(|s| js_trim(s).to_string());
            let has_sev = sev.as_deref().is_some_and(|s| !s.is_empty());
            if let Some(m) = (!has_sev).then(|| severity_re().exec(&what)).flatten() {
                sev = Some(js_re!(r"\s+", "g").replace(m.str(1), ""));
                what = js_trim(&what[..m.index]).to_string();
            }
            let r = ctx
                .db
                .one(r"INSERT INTO well_symptoms (user_id, what, severity, at) VALUES ($1,$2,$3,$4) RETURNING id", params![ctx.user.id, what.to_lowercase(), sev.as_ref().map(|s| s.to_lowercase()), ctx.now])
                .await?;
            let id = r.map(|r| r.int("id")).ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'id')"))?;
            let sev_txt = match &sev {
                Some(s) if !s.is_empty() => format!(", {}", s.to_lowercase()),
                _ => String::new(),
            };
            Ok(ActionResult::reply(format!("{}{sev_txt}, kept privately. Ask for \"my doctor summary\" before an appointment and it'll be in there.", cap(&what))).with_undo(json!({ "id": id })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query(r"DELETE FROM well_symptoms WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Taken off.".into())
        });

    let symptom_list = Action::new("symptom.list", 1, r#"Show the private symptom log for the last 30 days."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#).run(|_a, ctx| async move {
        let rows = ctx.db.query(r"SELECT what, severity, at FROM well_symptoms WHERE user_id=$1 AND at >= $2::timestamptz - interval '30 days' ORDER BY at DESC LIMIT 20", params![ctx.user.id, ctx.now]).await?;
        if rows.is_empty() {
            return Ok(ActionResult::reply(r#"Nothing in your symptom log this month. Say "log symptom: headache, mild" to add one."#));
        }
        let lines: Vec<String> = rows
            .iter()
            .map(|r| {
                let day = r.time("at").map(|d| local(d, &ctx.user.tz).format("%-d %b").to_string()).unwrap_or_else(|| "Invalid DateTime".into());
                let sev = match r.str("severity") {
                    Some(s) if !s.is_empty() => format!(", {s}"),
                    _ => String::new(),
                };
                format!("- {day}: {}{sev}", r.string("what"))
            })
            .collect();
        Ok(ActionResult::reply(lines.join("\n")))
    });

    let summary = Action::new("health.summary", 1, r#"A one-page plain summary of the last 90 days to show a doctor: blood pressure, weight, sleep, mood, medication and doses taken, cycle, symptoms, as logged. Emailed too if the person has a confirmed email. No interpretation."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#).run(|_a, ctx| async move {
        let Some(s) = health_summary(&ctx.db, &ctx.user, ctx.now).await? else {
            return Ok(ActionResult::reply(r#"There's nothing logged from the last 90 days yet, so the summary would be empty. Things like "bp 120/80", "slept 7 hours" and "log symptom: headache, mild" all go in it."#));
        };
        let to: Option<String> = ctx.user.pref("emailVerified").as_str().map(str::to_string);
        let to_ok = to.as_deref().filter(|t| !t.is_empty());
        let mailed = match to_ok {
            Some(t) if crate::base::email::can_email() => {
                let subject = format!("Health summary{}", first(&ctx.user).map(|f| format!(" for {f}")).unwrap_or_default());
                crate::base::email::send_email(t, &subject, &s, Default::default()).await
            }
            _ => false,
        };
        let after = if mailed {
            format!("I've emailed a copy to {} too.", to_ok.unwrap_or(""))
        } else if to_ok.is_some() {
            String::new()
        } else {
            r#"Want it by email next time? Say "my email is ..." and confirm the code."#.to_string()
        };
        Ok(ActionResult::reply(format!("Your last 90 days, as you logged them. Copy it or show it as it is.\n\n```\n{s}\n```{}", if after.is_empty() { String::new() } else { format!("\n\n{after}") })))
    });

    crate::policy::registry::register(vec![checkup_add, checkup_done, checkup_list, checkup_remove, symptom_log, symptom_list, summary]);

    add_rules(vec![
        rule(rx(&format!(r"(?:remind me (?:about|of) )?(?:my |a |an |the )?(.{{0,30}}?\b{HEALTH_WORD}\b.{{0,20}}?)\s+(?:{INTERVAL})")), |m| {
            Some(Intent::new("checkup.add", merge(obj! { "name" => m.s(1) }, interval(m, 2))))
        }),
        rule(rx(&format!(r"(?:my |a |an |the )?(.{{0,30}}?\b{HEALTH_WORD}\b.{{0,20}}?)\s+every\s+(january|february|march|april|may|june|july|august|september|october|november|december|jan|feb|mar|apr|jun|jul|aug|sep|sept|oct|nov|dec)")), |m| {
            Some(Intent::new("checkup.add", obj! { "name" => m.s(1), "month" => Some(month_of(m.str(2)).map(|v| Value::from(v as i64)).unwrap_or(Value::Null)) }))
        }),
        rule(rx(&format!(r"(?:i\s+)?(?:had|got|went for|went to|did)\s+(?:my|the|a|an)\s+(.{{0,30}}?\b{HEALTH_WORD}\b.{{0,20}}?)(?:\s+((?:today|yesterday|last \w+|this morning|in \w+|on .{{3,20}}|\d.{{2,20}})))?")), |m| {
            let when = m.get(2).filter(|s| !s.is_empty()).map(|w| js_re!(r"^(?:in|on)\s+", "i").replace(w, ""));
            Some(Intent::new("checkup.done", obj! { "name" => m.s(1), "when" => when }))
        }),
        rule(rx(r"(?:my |show my |list my )?(?:check ?-?ups|health admin|health reminders|screenings)"), |_| Some(Intent::bare("checkup.list"))),
        rule(rx(&format!(r"(?:stop|cancel|remove) (?:my |the )?(.{{0,30}}?\b{HEALTH_WORD}\b.{{0,10}}?) reminders?")), |m| Some(Intent::new("checkup.remove", obj! { "name" => m.s(1) }))),
        rule(rx(r"(?:log|add|track|record|note)\s+(?:a\s+)?symptoms?[:,\s]+(.{2,120})|symptoms?:\s*(.{2,120})"), |m| {
            Some(Intent::new("symptom.log", obj! { "what" => js_trim(m.get(1).or(m.get(2)).unwrap_or("")) }))
        }),
        rule(rx(r"(?:my |show my |show me my )?symptoms?(?: log)?"), |_| Some(Intent::bare("symptom.list"))),
        rule(
            js_re!(r"^(?=.{0,120}$)(?=.*\b(?:doctor|gp|clinic|nurse|physician|specialist|consultant|midwife)\b)(?=.*\bsummar(?:y|ies|ise|ize)\b).*$|^(?:my )?(?:health|medical) summary$", "i"),
            |_| Some(Intent::bare("health.summary")),
        ),
    ]);

    add_examples("checkup.add", &["dental checkup every 6 months", "eye test yearly", "smear test every 3 years", "blood pressure check monthly", "flu jab every October"]);
    add_examples("checkup.done", &["had my dental checkup", "had my eye test in March"]);
    add_examples("checkup.list", &["my checkups"]);
    add_examples("checkup.remove", &["stop the eye test reminders"]);
    add_examples("symptom.log", &["log symptom: headache, mild", "symptom: dizzy after standing"]);
    add_examples("symptom.list", &["my symptoms"]);
    add_examples("health.summary", &["doctor on Friday, give me my summary", "summary for my doctor", "my health summary"]);

    add_cues("checkup", &["checkup", "check-up", "dentist", "dental", "eye test", "smear", "screening", "flu jab", "vaccine", "booster"]);
    add_cues("symptom", &["symptom", "symptoms", "headache", "dizzy", "nausea", "rash"]);
    add_cues("health", &["doctor", "gp", "appointment", "summary", "clinic"]);

    add_capability(
        Card {
            key: "health_admin".into(),
            name: "Health admin and a doctor summary".into(),
            cues: ["checkup", "check-up", "dentist", "smear test", "doctor summary", "symptom log", "flu jab"].map(String::from).to_vec(),
            what: "Checkup reminders on your own schedule, a private symptom log, and before an appointment a plain one-page summary of the last 90 days: blood pressure, weight, sleep, mood, medication and doses, cycle and symptoms, as you logged them.".into(),
            say: ["dental checkup every 6 months", "flu jab every October", "log symptom: headache, mild", "doctor on Friday, give me my summary"].map(String::from).to_vec(),
            then: "Reminders come as a line in your morning brief. The summary comes as text to copy or show, and by email if you've confirmed one.".into(),
            limits: Some("It reports what you logged. It never interprets it or gives medical advice.".into()),
        },
        "Body and mind",
    );
}
