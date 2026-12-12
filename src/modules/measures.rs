//! Port of `lifeline-ts/src/modules/measures.ts` (138 lines of TypeScript).
//!
//! Measures: anything a person wants to keep a number (or a word) on over
//! time. Weight, sleep, water, mood, steps, blood pressure, lifts, routines.
//! One table, names normalised so "slept 7 hours" and "sleep 7h" land together.
#![allow(unused_imports)]

use crate::base::time::parse_when;
use crate::modules::followup::lx;
use crate::prelude::*;

/// Common ways of naming the same thing.
fn names() -> [(&'static JsRegex, &'static str, Option<&'static str>); 12] {
    [
        (js_re!(r"^(?:weigh(?:t|ed|s)?|body ?weight)$", "i"), "weight", Some("kg")),
        (js_re!(r"^(?:slept|sleep|sleeping)$", "i"), "sleep", Some("hours")),
        (js_re!(r"^(?:water|drank|drink|hydration)$", "i"), "water", Some("litres")),
        (js_re!(r"^mood$", "i"), "mood", None),
        (js_re!(r"^(?:steps?|walked)$", "i"), "steps", Some("steps")),
        (js_re!(r"^(?:bp|blood ?pressure)$", "i"), "blood pressure", Some("mmHg")),
        (js_re!(r"^(?:bench(?:ed)?|bench ?press)$", "i"), "bench press", Some("kg")),
        (js_re!(r"^(?:squat(?:ted)?|squats)$", "i"), "squat", Some("kg")),
        (js_re!(r"^(?:dead ?lift(?:ed)?|deadlifts)$", "i"), "deadlift", Some("kg")),
        (js_re!(r"^(?:ohp|pressed|overhead press|military press)$", "i"), "overhead press", Some("kg")),
        (js_re!(r"^(?:resting )?(?:heart ?rate|hr|pulse)$", "i"), "heart rate", Some("bpm")),
        (js_re!(r"^(?:(?:blood )?sugar|glucose)$", "i"), "blood sugar", None),
    ]
}

/// `{ name, unit }`
#[derive(Debug, Clone, PartialEq)]
pub struct Measure { pub name: String, pub unit: Option<String> }

pub fn normalise_measure(name: &str) -> Measure {
    let n = js_trim(name).to_lowercase();
    let n = js_re!(r"^my\s+").replace(&n, "");
    let n = js_re!(r"\s+", "g").replace(&n, " ");
    for (re, canon, unit) in names() {
        if re.test(&n) {
            return Measure { name: canon.to_string(), unit: unit.map(str::to_string) };
        }
    }
    Measure { name: n, unit: None }
}

fn unit_of(u: &str) -> Option<&'static str> {
    Some(match u {
        "kg" | "kgs" | "kilo" | "kilos" => "kg",
        "lb" | "lbs" | "pound" | "pounds" => "lb",
        "h" | "hr" | "hrs" | "hour" | "hours" => "hours",
        "l" | "litre" | "litres" | "liter" | "liters" => "litres",
        "ml" => "ml",
        "glass" | "glasses" => "glasses",
        "cup" | "cups" => "cups",
        "bottle" | "bottles" => "bottles",
        "step" | "steps" => "steps",
        "bpm" => "bpm",
        _ => return None,
    })
}
pub fn normalise_unit(u: Option<&str>) -> Option<String> {
    let u = u.filter(|u| !u.is_empty())?;
    Some(unit_of(&u.to_lowercase()).map(str::to_string).unwrap_or_else(|| u.to_string()))
}

/// `num(v)`: whole numbers grouped, others to one decimal (en-US).
fn number_said(v: f64) -> String {
    if v.is_finite() && v.fract() == 0.0 { lx::locale(v, 3) } else { lx::locale(v, 1) }
}
/// "72.4 kg", "120/80 mmHg", "80 kg, x5", "10,000" (steps say themselves), or the word for a word-only entry.
fn say(v: Option<f64>, unit: Option<&str>, note: Option<&str>) -> String {
    let u = match unit.filter(|u| !u.is_empty() && *u != "steps") {
        Some(u) => format!(" {u}"),
        None => String::new(),
    };
    let Some(v) = v else { return note.unwrap_or("").to_string() };
    let note = note.filter(|n| !n.is_empty());
    if let Some(n) = note.filter(|n| js_re!(r"\/").test(n)) {
        return format!("{n}{}", if unit == Some("mmHg") { u.as_str() } else { "" });
    }
    format!("{}{u}{}", number_said(v), note.map(|n| format!(", {n}")).unwrap_or_default())
}

fn log_action() -> Action {
    Action::new("measure.log", 1, r#"Log a measurement or yes/no for anything tracked over time: weight, sleep hours, water, mood (number or word), steps, blood pressure (value=systolic, note='120/80'), lifts (value=weight, note='x5'), routines like skincare (no value). Optional `when` in words."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"name":{"type":"string","minLength":1,"maxLength":60},"value":{"type":"number"},"unit":{"type":"string","maxLength":20},"note":{"type":"string","maxLength":120},"when":{"type":"string"}},"required":["name"]}"#)
        .run(|args, ctx| async move {
            let Measure { name, unit: def_unit } = normalise_measure(&lx::arg_str(&args, "name").unwrap_or_default());
            let value = lx::arg_f64(&args, "value");
            let note = lx::arg_str(&args, "note");
            let unit = normalise_unit(lx::arg_str(&args, "unit").as_deref()).or(if value.is_some() { def_unit } else { None });
            let at = lx::arg_text(&args, "when").and_then(|w| parse_when(&w, &ctx.user.tz, ctx.now)).unwrap_or(ctx.now);
            let when = if at > ctx.now { ctx.now } else { at };
            let r = ctx
                .db
                .one("INSERT INTO measures (user_id, name, value, unit, note, at) VALUES ($1,$2,$3,$4,$5,$6) RETURNING id", params![ctx.user.id, name.clone(), value, unit.clone(), note.clone(), when])
                .await?;
            let id = r.map(|r| r.int("id")).unwrap_or_default();
            let mut compare = String::new();
            if let Some(v) = value {
                let week_ago = ctx
                    .db
                    .one(
                        "SELECT value::text, unit FROM measures WHERE user_id=$1 AND name=$2 AND value IS NOT NULL AND id<>$3 AND at <= $4::timestamptz - interval '6 days' ORDER BY at DESC LIMIT 1",
                        params![ctx.user.id, name.clone(), id, when],
                    )
                    .await?;
                let prev = match &week_ago {
                    Some(w) => Some(w.clone()),
                    None => ctx.db.one("SELECT value::text, unit FROM measures WHERE user_id=$1 AND name=$2 AND value IS NOT NULL AND id<>$3 ORDER BY at DESC LIMIT 1", params![ctx.user.id, name.clone(), id]).await?,
                };
                if let Some(prev) = prev.filter(|p| p.str("unit") == unit) {
                    let d = v - js_number(&prev.string("value"));
                    let word = if week_ago.is_some() { "on last week" } else { "on last time" };
                    compare = if d == 0.0 {
                        format!(" Same as {}.", if week_ago.is_some() { "last week" } else { "last time" })
                    } else {
                        let u = unit.as_deref().filter(|u| !u.is_empty() && *u != "steps").map(|u| format!(" {u}")).unwrap_or_default();
                        format!(" That's {}{u} {} {word}.", number_said(d.abs()), if d > 0.0 { "up" } else { "down" })
                    };
                }
            }
            let has_note = note.as_deref().is_some_and(|n| !n.is_empty());
            let what = match value {
                None if !has_note => format!("{}, done for today", cap_first(&name)),
                None => format!("{}: {}", cap_first(&name), note.clone().unwrap_or_default()),
                Some(v) => format!("{} {}", cap_first(&name), say(Some(v), unit.as_deref(), note.as_deref())),
            };
            Ok(ActionResult::reply(format!("{what}. Logged.{compare}")).with_undo(json!({ "id": id })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM measures WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Taken off.".to_string())
        })
}

fn show_action() -> Action {
    Action::new("measure.show", 1, r#"Show how one tracked measure has gone: average, low, high and change, over `days` (default 7; 30 for 'this month')."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"name":{"type":"string","minLength":1},"days":{"type":"integer","minimum":1,"maximum":365}},"required":["name"]}"#).run(|args, ctx| async move {
        let name = normalise_measure(&lx::arg_str(&args, "name").unwrap_or_default()).name;
        let days = lx::arg_i64(&args, "days").unwrap_or(7);
        let rows = ctx
            .db
            .query(
                "SELECT value::text, unit, note, at FROM measures WHERE user_id=$1 AND name=$2 AND at >= $3::timestamptz - ($4::int * interval '1 day') ORDER BY at",
                params![ctx.user.id, name.clone(), ctx.now, days],
            )
            .await?;
        let period = match days {
            7 => "this week".to_string(),
            30 => "this month".to_string(),
            n => format!("in the last {n} days"),
        };
        if rows.is_empty() {
            let any = ctx.db.one("SELECT 1 FROM measures WHERE user_id=$1 AND name=$2", params![ctx.user.id, name.clone()]).await?;
            return Ok(ActionResult::reply(if any.is_some() {
                format!("Nothing logged for {name} {period}.")
            } else {
                let eg = match name.as_str() {
                    "weight" => "weight 72kg".to_string(),
                    "sleep" => "slept 7 hours".to_string(),
                    _ => format!("{name} ..."),
                };
                format!("I'm not tracking {name} yet. Log one, like \"{eg}\", and I'll keep the trend.")
            }));
        }
        let vals: Vec<f64> = rows.iter().filter(|r| !r.is_null("value")).map(|r| js_number(&r.string("value"))).collect();
        let unit = rows.iter().find_map(|r| r.str("unit").filter(|u| !u.is_empty()));
        let u = unit.as_deref().filter(|u| *u != "steps").map(|u| format!(" {u}")).unwrap_or_default();
        let fmt_at = |at: DateTime<Utc>| lx::format(&lx::at(at, &ctx.user.tz), "ccc d LLL");
        let head = if !vals.is_empty() {
            let avg = vals.iter().sum::<f64>() / vals.len() as f64;
            let change = if vals.len() > 1 { vals[vals.len() - 1] - vals[0] } else { 0.0 };
            let lo = vals.iter().copied().fold(f64::INFINITY, f64::min);
            let hi = vals.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let moved = if vals.len() > 1 {
                format!(" {} from first to last.", if change == 0.0 { "No change".to_string() } else { format!("{} {}{u}", if change > 0.0 { "Up" } else { "Down" }, number_said(change.abs())) })
            } else {
                String::new()
            };
            format!("{} {period}: about {}{u} on average, low {}, high {}.{moved}", cap_first(&name), number_said(avg), number_said(lo), number_said(hi))
        } else {
            format!("{} {period}: {} time{}.", cap_first(&name), rows.len(), if rows.len() == 1 { "" } else { "s" })
        };
        let mut lines = vec![head];
        for r in rows.iter().rev().take(7) {
            let v = if r.is_null("value") { None } else { Some(js_number(&r.string("value"))) };
            let s = say(v, r.str("unit").as_deref(), r.str("note").as_deref());
            lines.push(format!("{}: {}", fmt_at(r.time("at").unwrap_or_default()), if s.is_empty() { "done".to_string() } else { s }));
        }
        Ok(ActionResult::reply(lines.join("\n")))
    })
}

fn list_action() -> Action {
    Action::new("measure.list", 1, r#"List everything the user is tracking as measures, with the latest value of each."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#).run(|_a, ctx| async move {
        let rows = ctx
            .db
            .query(
                "SELECT DISTINCT ON (name) name, value::text, unit, note, (SELECT count(*) FROM measures m2 WHERE m2.user_id=m.user_id AND m2.name=m.name)::text AS n FROM measures m WHERE user_id=$1 ORDER BY name, at DESC",
                params![ctx.user.id],
            )
            .await?;
        if rows.is_empty() {
            return Ok(ActionResult::reply("Nothing tracked yet. Say things like \"weight 72kg\", \"slept 7 hours\" or \"mood 4/5\" and I'll keep the trend."));
        }
        let mut lines = vec![if rows.len() == 1 { "One thing tracked.".to_string() } else { format!("{} things tracked.", rows.len()) }];
        for r in &rows {
            let v = if r.is_null("value") { None } else { Some(js_number(&r.string("value"))) };
            let s = say(v, r.str("unit").as_deref(), r.str("note").as_deref());
            let n = r.string("n");
            lines.push(format!("{}: last {}, {n} entr{}", cap_first(&r.string("name")), if s.is_empty() { "done".to_string() } else { s }, if n == "1" { "y" } else { "ies" }));
        }
        Ok(ActionResult::reply(lines.join("\n")))
    })
}

fn forget_action() -> Action {
    Action::new("measure.forget", 2, r#"Delete every entry for one tracked measure."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"name":{"type":"string","minLength":1}},"required":["name"]}"#)
        .echo(|a, _ctx| format!("This deletes every {} entry you've logged. It can't be undone.", normalise_measure(&lx::arg_str(a, "name").unwrap_or_default()).name))
        .run(|args, ctx| async move {
            let name = normalise_measure(&lx::arg_str(&args, "name").unwrap_or_default()).name;
            let r = ctx.db.query("DELETE FROM measures WHERE user_id=$1 AND name=$2 RETURNING id", params![ctx.user.id, name.clone()]).await?;
            Ok(ActionResult::reply(if r.is_empty() {
                format!("There was nothing logged for {name}.")
            } else {
                format!("Deleted {} {name} entr{}.", r.len(), if r.len() == 1 { "y" } else { "ies" })
            }))
        })
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    crate::policy::registry::register(vec![log_action(), show_action(), list_action(), forget_action()]);
}
