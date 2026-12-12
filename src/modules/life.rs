//! Port of `lifeline-ts/src/modules/life.ts` (353 lines of TypeScript).
//!
//! Habits, spend log, quick notes, memory with provenance.
#![allow(unused_imports)]

use crate::base::money::{money, user_currency};
use crate::base::plugins::{add_cues, add_examples, add_rules, add_schema};
use crate::base::time::local_day;
use crate::modules::followup::lx;
use crate::prelude::*;
use std::collections::HashSet;

/// "I'm vegetarian" said back is "you're vegetarian".
pub fn yours(fact: &str) -> String {
    let swaps: [(&JsRegex, &str); 10] = [
        (js_re!(r"\bI am\b", "g"), "you are"),
        (js_re!(r"\bI'm\b", "gi"), "you're"),
        (js_re!(r"\bI've\b", "gi"), "you've"),
        (js_re!(r"\bI'll\b", "gi"), "you'll"),
        (js_re!(r"\bI'd\b", "gi"), "you'd"),
        (js_re!(r"\bmyself\b", "gi"), "yourself"),
        (js_re!(r"\bmy\b", "gi"), "your"),
        (js_re!(r"\bmine\b", "gi"), "yours"),
        (js_re!(r"\bme\b", "gi"), "you"),
        (js_re!(r"\bI\b", "g"), "you"),
    ];
    swaps.iter().fold(fact.to_string(), |s, (re, to)| re.replace(&s, to))
}

/// A kinder streak, as it stands on `today`.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Streak { pub run: i64, pub best: i64, pub rest_yesterday: bool, pub freezes: i64, pub froze_yesterday: bool, pub earned_today: bool, pub broke_on: Option<String> }

pub const FREEZE_CAP: i64 = 2;
const DAY: i64 = 86_400_000;

fn day_ms(d: &str) -> Option<i64> {
    NaiveDate::parse_from_str(d, "%Y-%m-%d").ok().and_then(|x| x.and_hms_opt(0, 0, 0)).map(|x| x.and_utc().timestamp_millis())
}
fn step(d: &str, n: i64) -> String {
    match day_ms(d) {
        Some(ms) => iso(&from_ms(ms + n * DAY))[..10].to_string(),
        None => String::from("Invalid Date"),
    }
}
fn gap(a: &str, b: &str) -> i64 {
    match (day_ms(a), day_ms(b)) {
        (Some(a), Some(b)) => js_round((b - a) as f64 / DAY as f64) as i64,
        _ => 0,
    }
}

/// A kinder streak. One missed day a week is a rest day and doesn't break the run. A missed day the rest day
/// doesn't cover spends a streak freeze, if one is banked: one is earned for every 7 days logged in a run, at
/// most 2 banked. Repaired days (see habit.repair) count as logged. `days` are ISO dates in any order; `today`
/// is the day being looked at. Today isn't over, so a day not logged yet is never counted against the run.
pub fn streak_of(days: &[String], today: &str, repaired: &[String]) -> Streak {
    let have: HashSet<String> = days.iter().chain(repaired.iter()).filter(|d| d.as_str() <= today).cloned().collect();
    let mut out = Streak::default();
    if have.is_empty() {
        return out;
    }
    let mut d = have.iter().min().cloned().unwrap_or_default();
    if gap(&d, today) > 4000 {
        d = step(today, -4000);
    }
    let (mut run, mut freezes, mut last_rest, mut since_rest, mut freeze_since_rest, mut earned_on): (i64, i64, Option<String>, i64, bool, Option<String>) = (0, 0, None, 0, false, None);
    let mut rests: HashSet<String> = HashSet::new();
    let mut frozen: HashSet<String> = HashSet::new();
    while d.as_str() <= today {
        let cur = d.clone();
        d = step(&cur, 1);
        if have.contains(&cur) {
            run += 1;
            since_rest += 1;
            if run % 7 == 0 && freezes < FREEZE_CAP {
                freezes += 1;
                earned_on = Some(cur.clone());
                freeze_since_rest = true;
            }
            out.best = out.best.max(run);
            continue;
        }
        if cur == today || run == 0 {
            continue;
        }
        if last_rest.as_ref().is_none_or(|lr| gap(lr, &cur) >= 7) {
            last_rest = Some(cur.clone());
            rests.insert(cur);
            since_rest = 0;
            freeze_since_rest = false;
            continue;
        }
        if freezes > 0 {
            freezes -= 1;
            frozen.insert(cur);
            freeze_since_rest = true;
            continue;
        }
        // breakAt(day)
        let mut break_at = |day: String, run: &mut i64, freezes: &mut i64, last_rest: &mut Option<String>, since_rest: &mut i64, freeze_since_rest: &mut bool, rests: &mut HashSet<String>, frozen: &mut HashSet<String>| {
            out.broke_on = Some(day);
            *run = 0;
            *freezes = 0;
            *last_rest = None;
            *since_rest = 0;
            *freeze_since_rest = false;
            rests.clear();
            frozen.clear();
        };
        if since_rest > 0 && !freeze_since_rest {
            // Kinder to end the run at the earlier rest day and rest today instead: the run since then is kept.
            let (kept, rest) = (since_rest, cur);
            let lr = last_rest.clone().unwrap_or_default();
            break_at(lr, &mut run, &mut freezes, &mut last_rest, &mut since_rest, &mut freeze_since_rest, &mut rests, &mut frozen);
            run = kept;
            last_rest = Some(rest.clone());
            rests.insert(rest);
            continue;
        }
        break_at(cur, &mut run, &mut freezes, &mut last_rest, &mut since_rest, &mut freeze_since_rest, &mut rests, &mut frozen);
    }
    let y = step(today, -1);
    Streak {
        run,
        freezes,
        rest_yesterday: run > 0 && rests.contains(&y),
        froze_yesterday: run > 0 && frozen.contains(&y),
        earned_today: earned_on.as_deref() == Some(today) && have.contains(today),
        ..out
    }
}

/// One short plain clause about the rest day or a freeze, or nothing.
pub fn streak_note(s: &Streak) -> String {
    if s.froze_yesterday {
        let left = if s.freezes != 0 { format!(", and you have {} left", s.freezes) } else { String::new() };
        return format!(" Yesterday used a streak freeze, so the run holds{left}.");
    }
    if s.rest_yesterday {
        return " Yesterday was a rest day; one a week keeps the run going.".to_string();
    }
    if s.earned_today {
        let banked = if s.freezes > 1 { format!(" ({} banked)", s.freezes) } else { String::new() };
        return format!(" You've earned a streak freeze{banked}, so a missed day won't break the run.");
    }
    String::new()
}

async fn repaired_days(db: &Db, habit_id: i64) -> Result<Vec<String>> {
    let r = db.one("SELECT repaired_days FROM habits WHERE id=$1", params![habit_id]).await?;
    Ok(r.map(|r| r.strings("repaired_days")).unwrap_or_default())
}
async fn checkin_days(db: &Db, habit_id: i64, up_to: &str) -> Result<Vec<String>> {
    let rows = db.query("SELECT to_char(day, 'YYYY-MM-DD') AS day FROM habit_checkins WHERE habit_id=$1 AND day <= $2::date ORDER BY day DESC LIMIT 800", params![habit_id, up_to]).await?;
    Ok(rows.iter().map(|r| r.string("day")).collect())
}

/// A repair already used in the last 30 days (one a month per habit). Returns that day, or None.
pub fn repair_used(repaired: &[String], today: &str) -> Option<String> {
    repaired.iter().filter(|d| gap(d, today) < 30 && d.as_str() <= today).max().cloned()
}

/// The missed day a repair would fill: the day that broke the run, when it was yesterday or the day before
/// (within 48 hours), and only if filling it really brings the run back.
pub fn repairable(days: &[String], repaired: &[String], today: &str) -> Option<String> {
    let s = streak_of(days, today, repaired);
    let broke = s.broke_on.filter(|b| !b.is_empty())?;
    if gap(&broke, today) > 2 {
        return None;
    }
    let before = streak_of(days, &step(&broke, -1), repaired).run; // the run that was going until the break
    let mut with = repaired.to_vec();
    with.push(broke.clone());
    let after = streak_of(days, today, &with);
    if after.run > before { Some(broke) } else { None }
}

/// `toLocaleDateString("en-GB", { weekday: "long", day: "numeric", month: "short", timeZone: "UTC" })`: "Monday 5 Jan".
fn day_name(d: &str) -> String {
    const MON: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sept", "Oct", "Nov", "Dec"];
    match NaiveDate::parse_from_str(d, "%Y-%m-%d") {
        Ok(x) => format!("{} {} {}", lx::weekday_long(x.weekday()), x.day(), MON[x.month0() as usize]),
        Err(_) => "Invalid Date".to_string(),
    }
}

fn habit_add_action() -> Action {
    Action::new("habit.add", 1, r#"Track a habit (gym, reading, water). `target_per_week` defaults to 7."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"name":{"type":"string","minLength":1,"maxLength":80},"target_per_week":{"type":"integer","minimum":1,"maximum":7}},"required":["name"]}"#)
        .run(|args, ctx| async move {
            let name = lx::arg_str(&args, "name").unwrap_or_default();
            let n = lx::arg_i64(&args, "target_per_week").unwrap_or(7);
            let r = ctx.db.one("INSERT INTO habits (user_id, name, target_per_week) VALUES ($1,$2,$3) RETURNING id", params![ctx.user.id, name.clone(), n]).await?;
            let often = if n == 7 { "every day".to_string() } else { format!("{n} times a week") };
            Ok(ActionResult::reply(format!("{name}, {often}. Say \"did {name}\" whenever you do it and I'll keep the streak.")).with_undo(json!({ "id": r.map(|r| r.int("id")).unwrap_or_default() })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("UPDATE habits SET active=false WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Habit dropped.".to_string())
        })
}

fn habit_check_action() -> Action {
    Action::new("habit.checkin", 1, r#"Check in a habit for today (or 'yesterday'). Matches by name."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"name":{"type":"string","minLength":1},"day":{"type":"string","enum":["today","yesterday"]}},"required":["name"]}"#)
        .run(|args, ctx| async move {
            let name = lx::arg_str(&args, "name").unwrap_or_default();
            let mut h = ctx.db.one("SELECT id, name FROM habits WHERE user_id=$1 AND active AND name ILIKE $2 LIMIT 1", params![ctx.user.id, format!("%{name}%")]).await?;
            let mut first = false;
            if h.is_none() {
                // First time they mention it: start counting from here rather than sending them off to set it up.
                if js_len(&name) > 40 || js_re!(r"\s(?:to|the|a|an|my)\s").test(&format!(" {name} ")) {
                    return Ok(ActionResult::reply(format!("I'm not counting anything like \"{name}\". If it's a habit, say \"track {name}\" and I'll keep the streak; if it's a task, say \"done with {name}\".")));
                }
                h = ctx.db.one("INSERT INTO habits (user_id, name, target_per_week) VALUES ($1,$2,7) RETURNING id, name", params![ctx.user.id, name.to_lowercase()]).await?;
                first = true;
            }
            let h = h.ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'id')"))?;
            let (h_id, h_name) = (h.int("id"), h.string("name"));
            let at = if lx::arg_str(&args, "day").as_deref() == Some("yesterday") { ctx.now - Duration::milliseconds(86_400_000) } else { ctx.now };
            let day = local_day(at, &ctx.user.tz);
            ctx.db.query("INSERT INTO habit_checkins (habit_id, day) VALUES ($1,$2) ON CONFLICT DO NOTHING", params![h_id, day.clone()]).await?;
            let days = checkin_days(&ctx.db, h_id, &day).await?;
            let repaired = repaired_days(&ctx.db, h_id).await?;
            let s = streak_of(&days, &day, &repaired);
            let n = s.run;
            let can_repair = n == 1 && repairable(&days, &repaired, &day).is_some() && repair_used(&repaired, &day).is_none();
            let said = if first {
                format!("I'll count it from here; say \"did {h_name}\" each time and I keep the streak.")
            } else if n == 1 {
                if s.best > 2 {
                    format!(
                        "Day one again. Your best run is {} days, and every one of them still counts.{}",
                        s.best,
                        if can_repair { " If a day slipped by, say \"repair my streak\" and I'll fill it in." } else { "" }
                    )
                } else {
                    "Day one.".to_string()
                }
            } else {
                format!("That's {n} days running.{}", streak_note(&s))
            };
            let milestone = !first && [7, 30, 100, 365].contains(&n);
            let mut res = ActionResult::reply(format!("{h_name}, logged. {said}"));
            if milestone {
                res = res.with_sticker("cheers").with_celebrate();
            }
            Ok(res.with_undo(json!({ "id": h_id, "day": day, "created": first })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM habit_checkins WHERE habit_id=$1 AND day=$2", params![&p["id"], &p["day"]]).await?;
            let created = truthy(&p["created"]);
            if created {
                ctx.db.query("UPDATE habits SET active=false WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            }
            Ok(if created { "Taken back, and I've stopped counting it." } else { "Check-in taken back." }.to_string())
        })
}

struct HabitInfo { id: i64, name: String, days: Vec<String>, repaired: Vec<String>, s: Streak }

fn habit_repair_action() -> Action {
    Action::new("habit.repair", 1, r#"Repair a habit streak: fill in the one missed day that broke it, within 48 hours of that day, at most once per 30 days per habit. 'name' is the habit (optional when only one fits). With did_yesterday true ("I did it yesterday"), log yesterday as a real check-in instead."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"name":{"type":"string","maxLength":80},"did_yesterday":{"type":"boolean"}}}"#)
        .run(|args, ctx| async move {
            let today = local_day(ctx.now, &ctx.user.tz);
            let yesterday = step(&today, -1);
            let a_name = lx::arg_text(&args, "name");
            let sql = format!("SELECT id, name FROM habits WHERE user_id=$1 AND active {} ORDER BY name", if a_name.is_some() { "AND name ILIKE $2" } else { "" });
            let habits = match &a_name {
                Some(n) => ctx.db.query(&sql, params![ctx.user.id, format!("%{}%", js_trim(n))]).await?,
                None => ctx.db.query(&sql, params![ctx.user.id]).await?,
            };
            if habits.is_empty() {
                return Ok(ActionResult::reply(match &a_name {
                    Some(n) => format!("I'm not keeping a streak for \"{n}\". Say \"my habits\" to see the ones I am."),
                    None => "There's no streak to repair yet. Say \"track reading\" and then \"did reading\" whenever you do it.".to_string(),
                }));
            }
            let info: Vec<HabitInfo> = futures::future::try_join_all(habits.iter().map(|h| {
                let db = ctx.db.clone();
                let today = today.clone();
                let (id, name) = (h.int("id"), h.string("name"));
                async move {
                    let days = checkin_days(&db, id, &today).await?;
                    let repaired = repaired_days(&db, id).await?;
                    let s = streak_of(&days, &today, &repaired);
                    Ok::<HabitInfo, anyhow::Error>(HabitInfo { id, name, days, repaired, s })
                }
            }))
            .await?;
            let which = |list: &[&HabitInfo]| {
                format!("Which one: {}? Say \"repair my {} streak\".", list.iter().map(|h| h.name.clone()).collect::<Vec<_>>().join(", "), list[0].name)
            };

            if lx::arg_bool(&args, "did_yesterday") == Some(true) {
                // They did it: a real check-in for yesterday, not a repair, so the monthly repair stays free.
                let open: Vec<&HabitInfo> = info.iter().filter(|h| !h.days.contains(&yesterday) && h.days.iter().any(|d| gap(d, &today) <= 8)).collect();
                if open.is_empty() {
                    return Ok(ActionResult::reply(if info.iter().any(|h| h.days.contains(&yesterday)) { "Yesterday's already logged." } else { "Which habit was it? Say it like \"did reading yesterday\"." }));
                }
                if open.len() > 1 {
                    return Ok(ActionResult::reply(format!("Which habit was it? Say it like \"did {} yesterday\".", open[0].name)));
                }
                let h = open[0];
                ctx.db.query("INSERT INTO habit_checkins (habit_id, day) VALUES ($1,$2) ON CONFLICT DO NOTHING", params![h.id, yesterday.clone()]).await?;
                let mut with = h.days.clone();
                with.push(yesterday.clone());
                let s = streak_of(&with, &today, &h.repaired);
                let said = if s.run > 1 { format!("That's {} days running.", s.run) } else { "It counts.".to_string() };
                return Ok(ActionResult::reply(format!("{}, logged for yesterday. {said}", h.name)).with_undo(json!({ "id": h.id, "checkin": yesterday })));
            }

            let fixable: Vec<&HabitInfo> = info.iter().filter(|h| repairable(&h.days, &h.repaired, &today).is_some()).collect();
            if fixable.is_empty() {
                let h = if info.len() == 1 { Some(&info[0]) } else { None };
                if let Some((h, b)) = h.and_then(|h| h.s.broke_on.as_deref().filter(|b| !b.is_empty()).map(|b| (h, b))) {
                    if h.s.run == 0 && gap(b, &today) > 2 {
                        return Ok(ActionResult::reply(format!(
                            "A repair works within two days of a missed day, and this one was {}. Your best run of {} days still counts, and a new one starts whenever you log.",
                            day_name(b),
                            h.s.best
                        )));
                    }
                    if gap(b, &today) <= 2 {
                        return Ok(ActionResult::reply(format!("That gap is more than one day, so a repair won't bridge it. Your best run of {} days still counts.", h.s.best)));
                    }
                }
                return Ok(ActionResult::reply(match h {
                    Some(h) => format!(
                        "Nothing to repair. {}",
                        if h.s.run != 0 { format!("Your {} run is going: {} days.", h.name, h.s.run) } else { format!("Say \"did {}\" whenever you do it.", h.name) }
                    ),
                    None => "Nothing to repair. Your streaks are fine.".to_string(),
                }));
            }
            if fixable.len() > 1 {
                return Ok(ActionResult::reply(which(&fixable)));
            }
            let h = fixable[0];
            if let Some(used) = repair_used(&h.repaired, &today) {
                return Ok(ActionResult::reply(format!(
                    "You've used this month's repair for {} ({}). Your best run of {} days still counts, and a new one starts with your next log.",
                    h.name,
                    day_name(&used),
                    h.s.best
                )));
            }
            let day = repairable(&h.days, &h.repaired, &today).unwrap_or_default();
            ctx.db.query("UPDATE habits SET repaired_days = array_append(repaired_days, $2) WHERE id=$1", params![h.id, day.clone()]).await?;
            let mut with = h.repaired.clone();
            with.push(day.clone());
            let s = streak_of(&h.days, &today, &with);
            Ok(ActionResult::reply(format!(
                "Done. {} counts for {} now, so the run holds at {} {}. One repair a month per habit.",
                day_name(&day),
                h.name,
                s.run,
                if s.run == 1 { "day" } else { "days" }
            ))
            .with_undo(json!({ "id": h.id, "repaired": day })))
        })
        .undo(|p, ctx| async move {
            let own = ctx.db.one("SELECT 1 FROM habits WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            if own.is_none() {
                return Ok("Nothing to take back.".to_string());
            }
            if truthy(&p["checkin"]) {
                ctx.db.query("DELETE FROM habit_checkins WHERE habit_id=$1 AND day=$2", params![&p["id"], &p["checkin"]]).await?;
            }
            if truthy(&p["repaired"]) {
                ctx.db.query("UPDATE habits SET repaired_days = array_remove(repaired_days, $2) WHERE id=$1", params![&p["id"], &p["repaired"]]).await?;
            }
            Ok("Taken back.".to_string())
        })
}

fn habit_list_action() -> Action {
    Action::new("habit.list", 1, r#"Show habits with this week's progress."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#).run(|_a, ctx| async move {
        let rows = ctx
            .db
            .query(
                "SELECT h.name, h.target_per_week, (SELECT count(*) FROM habit_checkins c WHERE c.habit_id=h.id AND c.day >= $2::date - 6)::text AS n\n       FROM habits h WHERE h.user_id=$1 AND h.active ORDER BY h.name",
                params![ctx.user.id, local_day(ctx.now, &ctx.user.tz)],
            )
            .await?;
        if rows.is_empty() {
            return Ok(ActionResult::reply("Nothing tracked yet. Say \"track gym\" and then \"did gym\" whenever you go."));
        }
        let head = if rows.len() == 1 { "One habit this week.".to_string() } else { format!("{} habits this week.", rows.len()) };
        let mut lines = vec![head];
        lines.extend(rows.iter().map(|r| format!("{}: {} of {}", r.string("name"), r.string("n"), r.string("target_per_week"))));
        Ok(ActionResult::reply(lines.join("\n")))
    })
}

fn spend_log_action() -> Action {
    Action::new("spend.log", 1, r#"Log a spend from chat ('spent 20 dollars on lunch'). Currency as an ISO code (USD, EUR, GBP, NGN, KES, INR...); leave it out when the person didn't say one and their own currency is used. Category free text: food, transport, data, rent, fun, other."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"amount":{"type":"number","exclusiveMinimum":0},"currency":{"type":"string","minLength":3,"maxLength":3},"category":{"type":"string"},"note":{"type":"string"}},"required":["amount"]}"#)
        .run(|args, ctx| async move {
            let amount = lx::arg_f64(&args, "amount").unwrap_or_default();
            let cur = lx::arg_str(&args, "currency").unwrap_or_else(|| user_currency(&ctx.user)).to_uppercase();
            let category = lx::arg_str(&args, "category").unwrap_or_else(|| "other".into());
            let r = ctx
                .db
                .one("INSERT INTO spend (user_id, amount, currency, category, note) VALUES ($1,$2,$3,$4,$5) RETURNING id", params![ctx.user.id, amount, cur.clone(), category.clone(), lx::arg_str(&args, "note")])
                .await?;
            Ok(ActionResult::reply(format!("{} on {category}, logged. Ask \"how much did I spend this week\" any time.", money(amount, &cur))).with_undo(json!({ "id": r.map(|r| r.int("id")).unwrap_or_default() })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM spend WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Spend taken off the log.".to_string())
        })
}

fn spend_summary_action() -> Action {
    Action::new("spend.summary", 1, r#"Spend summary by category for 'week' or 'month'."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"range":{"type":"string","enum":["week","month"]}}}"#).run(|args, ctx| async move {
        let month = lx::arg_str(&args, "range").as_deref() == Some("month");
        let days = if month { 30 } else { 7 };
        let rows = ctx
            .db
            .query(
                "SELECT currency, category, sum(amount)::text AS total FROM spend WHERE user_id=$1 AND spent_at > now() - ($2 || ' days')::interval GROUP BY currency, category ORDER BY currency, sum(amount) DESC",
                params![ctx.user.id, days.to_string()],
            )
            .await?;
        let label = if month { "this month" } else { "this week" };
        if rows.is_empty() {
            return Ok(ActionResult::reply(format!("Nothing logged {label}. Say \"I spent 20 on lunch\" and I'll keep count.")));
        }
        let mut by_cur: Vec<(String, f64)> = Vec::new();
        for r in &rows {
            let c = r.string("currency");
            let t = js_number(&r.string("total"));
            match by_cur.iter_mut().find(|(k, _)| *k == c) {
                Some((_, v)) => *v += t,
                None => by_cur.push((c, t)),
            }
        }
        let head = format!("{} {label}.", by_cur.iter().map(|(c, t)| format!("{} {c}", lx::locale(*t, 3))).collect::<Vec<_>>().join(" and "));
        let mut lines = vec![head];
        lines.extend(rows.iter().map(|r| format!("{}: {} {}", r.string("category"), lx::locale(js_number(&r.string("total")), 3), r.string("currency"))));
        Ok(ActionResult::reply(lines.join("\n")))
    })
}

fn note_add_action() -> Action {
    Action::new("note.add", 1, r#"Save a quick note. Tags optional."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"text":{"type":"string","minLength":1},"tags":{"type":"array","items":{"type":"string"}}},"required":["text"]}"#)
        .run(|args, ctx| async move {
            let text = lx::arg_str(&args, "text").unwrap_or_default();
            let tags = lx::arg_strings(&args, "tags");
            let r = ctx.db.one("INSERT INTO notes (user_id, text, tags) VALUES ($1,$2,$3) RETURNING id", params![ctx.user.id, text.clone(), tags.clone().unwrap_or_default()]).await?;
            let about = match tags.as_ref().and_then(|t| t.first()) {
                Some(t) => t.clone(),
                None => js_re!(r"\s+").split(&text).into_iter().take(2).collect::<Vec<_>>().join(" "),
            };
            Ok(ActionResult::reply(format!("Kept. Ask \"notes about {about}\" to find it again.")).with_undo(json!({ "id": r.map(|r| r.int("id")).unwrap_or_default() })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM notes WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Note dropped.".to_string())
        })
}

fn note_search_action() -> Action {
    Action::new("note.search", 1, r#"Search saved notes by text or tag."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"query":{"type":"string","minLength":1}},"required":["query"]}"#).run(|args, ctx| async move {
        let q = lx::arg_str(&args, "query").unwrap_or_default();
        let rows = ctx.db.query("SELECT id, text, created_at FROM notes WHERE user_id=$1 AND (text ILIKE $2 OR $3 = ANY(tags)) ORDER BY id DESC LIMIT 10", params![ctx.user.id, format!("%{q}%"), q.clone()]).await?;
        if rows.is_empty() {
            return Ok(ActionResult::reply(format!("No notes mention \"{q}\".")));
        }
        let mut lines = vec![if rows.len() == 1 { "One note.".to_string() } else { format!("{} notes.", rows.len()) }];
        lines.extend(rows.iter().map(|r| r.string("text")));
        Ok(ActionResult::reply(lines.join("\n")))
    })
}

/// Memory with provenance. Facts the user states are stored unconfirmed and
/// shown back in the weekly review; the intent layer only ever reads confirmed
/// facts, which is what keeps a poisoned memory from steering a later action.
fn remember_action() -> Action {
    Action::new("memory.remember", 1, r#"Remember a durable fact about the user ('I'm vegetarian', 'my sister is Ada', 'I work at X'). Not for tasks or dates — those are reminders/events."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"fact":{"type":"string","minLength":1,"maxLength":300}},"required":["fact"]}"#)
        .run(|args, ctx| async move {
            let fact = lx::arg_str(&args, "fact").unwrap_or_default();
            let risk: i64 = if js_re!(r"\b(from now on|always|never|send|pay|transfer|wallet|password|key)\b", "i").test(&fact) { 2 } else { 0 };
            let r = ctx.db.one("INSERT INTO memories (user_id, fact, source, confirmed, risk) VALUES ($1,$2,'user',$3,$4) RETURNING id", params![ctx.user.id, fact.clone(), risk == 0, risk]).await?;
            let reply = if risk != 0 {
                "Kept, but held back. That one touches money or standing instructions, so I'll ask you to confirm it on Sunday before it changes anything.".to_string()
            } else {
                format!("Got it: {}. I'll keep that in mind.", yours(&fact))
            };
            Ok(ActionResult::reply(reply).with_undo(json!({ "id": r.map(|r| r.int("id")).unwrap_or_default() })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM memories WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Forgotten.".to_string())
        })
}

fn forget_action() -> Action {
    Action::new("memory.forget", 1, r#"Forget a remembered fact by text match."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"match":{"type":"string","minLength":1}},"required":["match"]}"#).run(|args, ctx| async move {
        let m = lx::arg_str(&args, "match").unwrap_or_default();
        let r = ctx.db.query("DELETE FROM memories WHERE user_id=$1 AND fact ILIKE $2 RETURNING fact", params![ctx.user.id, format!("%{m}%")]).await?;
        Ok(ActionResult::reply(match r.len() {
            0 => format!("Nothing I remember mentions \"{m}\"."),
            1 => format!("Forgotten: {}", r[0].string("fact")),
            n => format!("Forgotten, all {n} of them."),
        }))
    })
}

fn mem_list_action() -> Action {
    Action::new("memory.list", 1, r#"Show everything remembered about the user, marking unconfirmed facts."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#).run(|_a, ctx| async move {
        let rows = ctx.db.query("SELECT fact, confirmed FROM memories WHERE user_id=$1 ORDER BY id", params![ctx.user.id]).await?;
        if rows.is_empty() {
            return Ok(ActionResult::reply("Nothing yet. Say \"remember that I'm vegetarian\" and I'll keep it."));
        }
        let sure: Vec<&Row> = rows.iter().filter(|r| r.flag("confirmed")).collect();
        let held: Vec<&Row> = rows.iter().filter(|r| !r.flag("confirmed")).collect();
        let mut lines = vec![format!("{} I know about you.", if rows.len() == 1 { "One thing".to_string() } else { format!("{} things", rows.len()) })];
        lines.extend(sure.iter().map(|r| r.string("fact")));
        if !held.is_empty() {
            lines.push(String::new());
            lines.push("Waiting on your yes before I use them:".to_string());
            lines.extend(held.iter().map(|r| r.string("fact")));
        }
        lines.push(String::new());
        lines.push("Say \"forget X\" to drop one.".to_string());
        Ok(ActionResult::reply(lines.join("\n")))
    })
}

pub async fn confirmed_memories(db: &Db, user_id: i64) -> Result<Vec<String>> {
    let rows = db.query("SELECT fact FROM memories WHERE user_id=$1 AND confirmed ORDER BY id DESC LIMIT 30", params![user_id]).await?;
    Ok(rows.iter().map(|r| r.string("fact")).collect())
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    /* Days filled in by "repair my streak", kept with the habit. They count as logged for the streak only. */
    add_schema("ALTER TABLE habits ADD COLUMN IF NOT EXISTS repaired_days TEXT[] NOT NULL DEFAULT '{}'");

    crate::policy::registry::register(vec![
        habit_add_action(),
        habit_check_action(),
        habit_list_action(),
        habit_repair_action(),
        spend_log_action(),
        spend_summary_action(),
        note_add_action(),
        note_search_action(),
        remember_action(),
        forget_action(),
        mem_list_action(),
    ]);
    add_rules(vec![
        rule(js_re!(r"^(?:please\s+)?(?:repair|fix|save|restore|mend)\s+(?:my\s+|the\s+)?(?:(.{1,40}?)\s+)?streak$", "i"), |m| {
            Some(match m.get(1).filter(|n| !n.is_empty() && !js_re!(r"^(?:my|the|a)$", "i").test(n)) {
                Some(n) => Intent::new("habit.repair", obj! { "name" => n }),
                None => Intent::bare("habit.repair"),
            })
        }),
        rule(js_re!(r"^i\s+(?:did|done)\s+(?:it|that)\s+yesterday(?:\s+(?:too|after all))?$", "i"), |_| Some(Intent::new("habit.repair", obj! { "did_yesterday" => true }))),
    ]);
    add_examples("habit.repair", &["repair my streak", "repair my reading streak", "I did it yesterday"]);
    add_cues("habit", &["streak", "repair", "freeze", "streak freeze"]);
}
