//! Port of `lifeline-ts/src/modules/digest.ts` (214 lines of TypeScript).
//!
//! One morning message per user: today's events and classes, meds, open
//! reminders, nearest hackathon deadlines, trip countdowns, top new hackathons.
//! Also the weekly memory review (Sunday) so unconfirmed facts get confirmed
//! or dropped.

use crate::base::plugins::{brief_extras, BriefOpts};
use crate::base::scheduler::{on_job, push, rezone, PushOpts};
use crate::base::time::{fmt, human_delta};
use crate::modules::hackathons::{hack_line, ranked_for_user, wants_hackathon_news};
use crate::prelude::*;

const DAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

fn tz_of(tz: &str) -> Tz {
    tz.parse::<Tz>().unwrap_or(Tz::UTC)
}

/// Local midnight of a calendar day in `tz` (luxon `startOf("day")`, earliest instant when ambiguous).
fn start_of_day(date: NaiveDate, tz: &Tz) -> DateTime<Utc> {
    let mut t = date.and_hms_opt(0, 0, 0).unwrap_or_default();
    // A zone that skips midnight (a DST jump at 00:00) starts its day at the first real minute after it.
    for _ in 0..180 {
        if let Some(d) = tz.from_local_datetime(&t).earliest() {
            return d.with_timezone(&Utc);
        }
        t += chrono::Duration::minutes(1);
    }
    Utc.from_utc_datetime(&t)
}

/// `rangeBounds("today", tz, now)` from calendar.ts: the person's own day, midnight to midnight.
fn today_bounds(tz: &str, now: DateTime<Utc>) -> (DateTime<Utc>, DateTime<Utc>) {
    let z = tz_of(tz);
    let day = now.with_timezone(&z).date_naive();
    let next = day.succ_opt().unwrap_or(day);
    (start_of_day(day, &z), start_of_day(next, &z))
}

/// `a.localeCompare(b)` for the short "HH:mm" style keys the day list sorts on: punctuation and spaces
/// before digits before letters, letters case-insensitively first (ICU root collation, simplified).
fn locale_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    fn key(c: char) -> (u8, String) {
        let class = if c.is_whitespace() || c.is_ascii_punctuation() {
            0
        } else if c.is_numeric() {
            1
        } else {
            2
        };
        (class, c.to_lowercase().collect())
    }
    let ka: Vec<_> = a.chars().map(key).collect();
    let kb: Vec<_> = b.chars().map(key).collect();
    ka.cmp(&kb).then_with(|| {
        // Same letters: lowercase sorts before uppercase.
        let la: Vec<bool> = a.chars().map(char::is_uppercase).collect();
        let lb: Vec<bool> = b.chars().map(char::is_uppercase).collect();
        la.cmp(&lb)
    })
}

/// One line of the day: (time, label).
struct DayLine {
    t: String,
    l: String,
}

/// The day in one message. `peek` reads it without marking new jobs and hackathons as seen (the Today panel).
pub async fn build_digest(db: &Db, user: &User, now: DateTime<Utc>, peek: bool) -> Result<String> {
    let (from, to) = today_bounds(&user.tz, now);
    let zone = tz_of(&user.tz);
    let local = now.with_timezone(&zone);
    let wd = local.weekday().number_from_monday() % 7; // the person's own weekday, 0 = Sunday
    let (events, classes, meds, reminders, hacks, trips, assignments) = futures::try_join!(
        db.query("SELECT title, starts_at, location FROM events WHERE user_id=$1 AND NOT deleted AND starts_at >= $2 AND starts_at < $3 ORDER BY starts_at", params![user.id, from, to]),
        db.query("SELECT name, start_time, location FROM classes WHERE user_id=$1 AND active AND weekday=$2 AND (term_end IS NULL OR term_end >= current_date) ORDER BY start_time", params![user.id, wd as i64]),
        db.query("SELECT name, times FROM medications WHERE user_id=$1 AND active ORDER BY name", params![user.id]),
        db.query("SELECT text, due_at FROM reminders WHERE user_id=$1 AND NOT deleted AND NOT done AND due_at >= $2 AND due_at < $3 ORDER BY due_at", params![user.id, from, to]),
        db.query("SELECT title, deadline, status FROM hackathon_entries WHERE user_id=$1 AND status NOT IN ('submitted','won','lost','withdrawn') AND deadline > $2 ORDER BY deadline LIMIT 3", params![user.id, now]),
        db.query("SELECT destination, starts_on FROM trips WHERE user_id=$1 AND status<>'cancelled' AND starts_on >= current_date ORDER BY starts_on LIMIT 1", params![user.id]),
        db.query("SELECT title, due_at FROM assignments WHERE user_id=$1 AND NOT done AND due_at < $2::timestamptz + interval '3 days' ORDER BY due_at LIMIT 3", params![user.id, now]),
    )?;
    let first = user.name.as_deref().filter(|n| !n.is_empty()).map(|n| n.split(' ').next().unwrap_or_default().to_string());
    let when = |r: &Row, col: &str| -> String {
        match r.time(col) {
            Some(d) => fmt(d, &user.tz, false),
            None => "Invalid DateTime".into(),
        }
    };
    let delta = |r: &Row, col: &str| human_delta(now, r.time(col).unwrap_or_else(|| from_ms(0)));
    let with_place = |name: String, loc: Option<String>| match loc.filter(|l| !l.is_empty()) {
        Some(l) => format!("{name}, {l}"),
        None => name,
    };
    let mut today: Vec<DayLine> = Vec::new();
    for e in &events {
        today.push(DayLine { t: when(e, "starts_at"), l: with_place(e.string("title"), e.str("location")) });
    }
    for c in &classes {
        today.push(DayLine { t: c.string("start_time"), l: with_place(c.string("name"), c.str("location")) });
    }
    for r in &reminders {
        today.push(DayLine { t: when(r, "due_at"), l: r.string("text") });
    }
    today.sort_by(|a, b| locale_cmp(&a.t, &b.t));
    let day_name = local.format("%A").to_string();
    let trip_days: Option<f64> = trips.first().map(|t| {
        let start = t.time("starts_on").map(|d| d.timestamp_millis() as f64).unwrap_or(f64::NAN);
        ((start - now.timestamp_millis() as f64) / 86_400_000.0).ceil()
    });
    let trip_dest = trips.first().map(|t| t.string("destination")).unwrap_or_default();

    // The one thing that matters most goes in the greeting.
    let lead = if !today.is_empty() {
        format!(
            "{} on today, first up {} at {}.",
            if today.len() == 1 { "one thing".to_string() } else { format!("{} things", today.len()) },
            today[0].l,
            today[0].t
        )
    } else if let Some(a) = assignments.first() {
        format!("nothing booked, but {} is due in {}.", a.string("title"), delta(a, "due_at"))
    } else if let Some(h) = hacks.first() {
        format!("a clear day. {} closes in {}.", h.string("title"), delta(h, "deadline"))
    } else if let Some(td) = trip_days {
        let out = if td == 0.0 {
            "today".to_string()
        } else if td == 1.0 {
            "tomorrow".to_string()
        } else {
            format!("{} days out", js_num_str(td))
        };
        format!("a clear day, and {trip_dest} is {out}.")
    } else {
        "nothing booked. A good day to plan something.".to_string()
    };
    let mut lines: Vec<String> = vec![format!("{day_name}{}: {lead}", first.map(|f| format!(", {f}")).unwrap_or_default())];

    if today.len() > 1 {
        lines.push(String::new());
        lines.extend(today.iter().map(|x| format!("{} {}", x.t, x.l)));
    }
    let mut side: Vec<String> = Vec::new();
    if !meds.is_empty() {
        side.push(format!(
            "Meds: {}.",
            meds.iter().map(|m| format!("{} at {}", m.string("name"), m.strings("times").join(" and "))).collect::<Vec<_>>().join(", ")
        ));
    }
    if !assignments.is_empty() {
        side.push(format!(
            "Due soon: {}.",
            assignments.iter().map(|a| format!("{} in {}", a.string("title"), delta(a, "due_at"))).collect::<Vec<_>>().join(", ")
        ));
    }
    if !hacks.is_empty() {
        side.push(format!(
            "Hackathon deadlines: {}.",
            hacks.iter().map(|h| format!("{} in {}", h.string("title"), delta(h, "deadline"))).collect::<Vec<_>>().join(", ")
        ));
    }
    // Cycle: one line, only for the person who tracks it, and only if they haven't turned it off.
    if user.prefs.get("cycle").and_then(|c| c.get("inBrief")) != Some(&Value::Bool(false)) {
        use crate::modules::cycle::{cycle_picture, cycle_prefs, cycle_rows};
        let today_iso = local.format("%Y-%m-%d").to_string();
        let pic = cycle_picture(&cycle_rows(db, user.id).await?, &cycle_prefs(user), &today_iso);
        if let (true, Some(next_start), Some(day)) = (pic.tracking, pic.next_start.as_deref(), pic.day) {
            let next = NaiveDate::parse_from_str(next_start, "%Y-%m-%d").map(|d| d.format("%a %-d %b").to_string()).unwrap_or_else(|_| "Invalid DateTime".into());
            side.push(if pic.in_period {
                format!("Cycle: day {day}, on your period.")
            } else if pic.late_by > 0 {
                format!("Cycle: day {day}, period about {} day{} later than expected.", pic.late_by, if pic.late_by == 1 { "" } else { "s" })
            } else {
                format!("Cycle: day {day}, next period around {next}.")
            });
        }
    }
    if let Some(td) = trip_days
        && !lead.contains(&trip_dest)
    {
        let name = js_re!(r"\b[a-z]", "g").replace_with(&trip_dest, |m| m.full().to_uppercase());
        side.push(format!("{name} in {} day{}.", js_num_str(td), if td == 1.0 { "" } else { "s" }));
    }
    if !side.is_empty() {
        lines.push(String::new());
        lines.extend(side);
    }
    let extras = brief_extras(db, user, now, 6, BriefOpts { peek }).await;
    if !extras.is_empty() {
        lines.push(String::new());
        lines.extend(extras);
    }

    let jobs = crate::modules::jobs::matches_for(db, user.id, 3).await?;
    if !jobs.is_empty() {
        lines.push(String::new());
        lines.push(format!("{}:", if jobs.len() == 1 { "A job that fits you".to_string() } else { format!("{} jobs that fit you", jobs.len()) }));
        lines.extend(jobs.iter().map(|j| format!("{}, {}", j.string("title"), j.string("url"))));
        if !peek {
            for j in &jobs {
                db.exec("INSERT INTO job_seen (user_id, post_id) VALUES ($1,$2) ON CONFLICT DO NOTHING", params![user.id, j.int("id")]).await?;
            }
        }
    }
    let fresh = if wants_hackathon_news(user) { ranked_for_user(db, user, now, 3, true).await? } else { vec![] };
    if !fresh.is_empty() {
        lines.push(String::new());
        lines.push(format!(
            "New since yesterday, {} worth a look:",
            if fresh.len() == 1 { "one hackathon".to_string() } else { format!("{} hackathons", fresh.len()) }
        ));
        lines.extend(fresh.iter().map(|h| hack_line(&h.hack, &user.tz, now)));
        if !peek {
            for h in &fresh {
                db.exec("INSERT INTO hackathon_seen (user_id, hackathon_id) VALUES ($1,$2) ON CONFLICT DO NOTHING", params![user.id, h.hack.id]).await?;
            }
        }
    }
    // Sundays: the week, wrapped.
    if local.weekday().number_from_monday() == 7 && user.prefs.get("wrapped") != Some(&Value::Bool(false)) {
        use crate::modules::fun::{week_stats, wrapped_lines};
        let w = wrapped_lines(&week_stats(db, user, now).await?);
        if w.len() >= 2 {
            lines.push(String::new());
            lines.push("Your week, wrapped:".into());
            lines.extend(w.iter().map(|l| format!("- {l}")));
        }
    }
    Ok(lines.join("\n"))
}

/// `Number(v)` for an optional JSON value (`undefined` is NaN, `null` is 0).
fn num_of(v: Option<&Value>) -> f64 {
    match v {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(b)) => f64::from(u8::from(*b)),
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => js_number(s),
        Some(Value::Array(a)) if a.is_empty() => 0.0,
        Some(Value::Array(a)) if a.len() == 1 => num_of(a.first()),
        Some(_) => f64::NAN,
    }
}

/// `String(v)` for an optional JSON value.
fn js_str(v: Option<&Value>) -> String {
    match v {
        None => "undefined".into(),
        Some(Value::Null) => "null".into(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.as_f64().map(js_num_str).unwrap_or_else(|| n.to_string()),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Array(a)) => a.iter().map(|x| if x.is_null() { String::new() } else { js_str(Some(x)) }).collect::<Vec<_>>().join(","),
        Some(Value::Object(_)) => "[object Object]".into(),
    }
}

/// `new Intl.DateTimeFormat("en", { timeZone })` accepts a zone: IANA names, any letter case.
fn known_zone(tz: &str) -> bool {
    tz.parse::<Tz>().is_ok() || chrono_tz::TZ_VARIANTS.iter().any(|z| z.name().eq_ignore_ascii_case(tz))
}

/// The last part of an IANA zone, spaced: "America/New_York" → "New York".
fn zone_place(tz: &str) -> String {
    tz.rsplit('/').next().unwrap_or_default().replace('_', " ")
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    on_job("digest", |job, deps| async move {
        let Some(user) = deps.get_user(job.user_id.unwrap_or_default()).await else { return Ok(()) };
        // After an outage, a morning brief three hours late is worse than none: skip it, tomorrow's comes on time.
        if job.late_ms.unwrap_or(0) > 3 * 3_600_000 {
            return Ok(());
        }
        let text = build_digest(&deps.db, &user, Utc::now(), false).await?;
        push(&deps, &user, "digest", &text, PushOpts { exempt: true, ..Default::default() }).await?;
        Ok(())
    });

    on_job("memory_review", |job, deps| async move {
        let Some(user) = deps.get_user(job.user_id.unwrap_or_default()).await else { return Ok(()) };
        let rows = deps.db.query("SELECT id, fact FROM memories WHERE user_id=$1 AND NOT confirmed ORDER BY id LIMIT 5", params![user.id]).await?;
        let Some((first, rest)) = rows.split_first() else { return Ok(()) };
        // One message, not five: the first thing to check with its buttons, and the rest named so they can be reviewed in words.
        let more = if rest.is_empty() {
            String::new()
        } else {
            format!(
                "\n\nAlso picked up: {}. Say \"what do you know about me\" to go through them.",
                rest.iter().map(|r| format!("\"{}\"", r.string("fact"))).collect::<Vec<_>>().join(", ")
            )
        };
        let id = first.int("id");
        push(
            &deps,
            &user,
            "memory",
            &format!("Sunday check. I picked this up and haven't used it yet: \"{}\". Keep it?{more}", first.string("fact")),
            PushOpts {
                buttons: Some(vec![Button { label: "Keep".into(), data: format!("mem:keep:{id}") }, Button { label: "Drop".into(), data: format!("mem:drop:{id}") }]),
                ..Default::default()
            },
        )
        .await?;
        Ok(())
    });

    let now = Action::new("digest.now", 1, r#"Show today's digest right now (schedule, meds, deadlines, trips, new hackathons)."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .run(|_a, ctx| async move { Ok(ActionResult::reply(build_digest(&ctx.db, &ctx.user, ctx.now, false).await?)) });

    let settings = Action::new("settings.update", 1, r#"Update user settings: timezone (IANA like 'Africa/Lagos' or 'Europe/London'), digest_hour (0-23), quiet hours start/end, name, country (ISO-2, used only for venue geoblock checks)."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"tz":{"type":"string"},"digest_hour":{"type":"integer","minimum":0,"maximum":23},"quiet_start":{"type":"integer","minimum":0,"maximum":23},"quiet_end":{"type":"integer","minimum":0,"maximum":23},"name":{"type":"string","maxLength":60},"country":{"type":"string","minLength":2,"maxLength":2},"email":{"type":"string","format":"email","pattern":"^(?:[A-Za-z0-9_'+\\-]+\\.)*[A-Za-z0-9_'+\\-]*[A-Za-z0-9_+-]@(?:[A-Za-z0-9][A-Za-z0-9\\-]*\\.)+[A-Za-z]{2,}$"},"currency":{"type":"string","pattern":"^[A-Za-z]{3}$"}}}"#)
        .run(|args, ctx| async move {
            let s = |k: &str| args.get(k).and_then(Value::as_str).map(str::to_string);
            let n = |k: &str| args.get(k).and_then(Value::as_f64);
            let tz = s("tz");
            let digest_hour = n("digest_hour");
            let quiet_start = n("quiet_start");
            let quiet_end = n("quiet_end");
            let name = s("name");
            let country = s("country").filter(|c| !c.is_empty());
            let email = s("email").filter(|e| !e.is_empty());
            let currency = s("currency").filter(|c| !c.is_empty());
            if let Some(t) = tz.as_deref().filter(|t| !t.is_empty())
                && !known_zone(t)
            {
                bail!("I don't know a timezone called \"{t}\". Try the city, like Africa/Lagos or Europe/London.");
            }
            let mut prefs = ctx.user.prefs.clone();
            if let Some(c) = &country {
                prefs.insert("country".into(), Value::String(c.to_uppercase()));
            }
            if let Some(c) = &currency {
                prefs.insert("currency".into(), Value::String(c.to_uppercase()));
            }
            // A new email address is only used once its owner proves it: a six-digit code goes there first.
            let mut email_note = String::new();
            if let Some(e) = &email {
                let verified = match prefs.get("emailVerified") {
                    None | Some(Value::Null) => String::new(),
                    v => js_str(v),
                };
                if e.to_lowercase() != verified.to_lowercase() {
                    let code = js_num_str((100000.0 + crate::js::math_random() * 900000.0).floor());
                    prefs.insert("emailPending".into(), json!({ "email": e.to_lowercase(), "code": code, "at": now_ms() }));
                    use crate::base::email::{can_email, send_email, EmailOpts};
                    let sent = can_email()
                        && send_email(
                            e,
                            &format!("Your lifeline code: {code}"),
                            &format!("Your code is {code}. Send \"verify {code}\" to lifeline to confirm this address. If you didn't ask for this, ignore it."),
                            EmailOpts::default(),
                        )
                        .await;
                    email_note = if sent {
                        format!("I've sent a code to {e}. Send me \"verify\" and the code to confirm it's yours.")
                    } else {
                        format!("I'll remember {e}. Email isn't switched on here yet, so I can't confirm it; I won't send anything there until I can.")
                    };
                }
            }
            ctx.db
                .exec(
                    "UPDATE users SET tz=COALESCE($2,tz), digest_hour=COALESCE($3,digest_hour), quiet_start=COALESCE($4,quiet_start), quiet_end=COALESCE($5,quiet_end), name=COALESCE($6,name), prefs=$7 WHERE id=$1",
                    params![ctx.user.id, tz.clone(), digest_hour, quiet_start, quiet_end, name.clone(), P::json(&prefs)],
                )
                .await?;
            if tz.as_deref().is_some_and(|t| !t.is_empty()) || digest_hour.is_some() {
                let zone = tz.clone().unwrap_or_else(|| ctx.user.tz.clone());
                let hour = digest_hour.map(|h| h as i64).unwrap_or(ctx.user.digest_hour);
                rezone(&ctx.db, ctx.user.id, &zone, Some(hour), Some(ctx.now)).await?;
            }
            let hh = |h: f64| format!("{:0>2}:00", js_num_str(h));
            let mut bits: Vec<String> = Vec::new();
            if let Some(t) = tz.as_deref().filter(|t| !t.is_empty()) {
                bits.push(format!("your clock is set to {} time", zone_place(t)));
            }
            if let Some(h) = digest_hour {
                bits.push(format!("your morning brief comes at {}", hh(h)));
            }
            if quiet_start.is_some() || quiet_end.is_some() {
                bits.push(format!(
                    "quiet hours run {} to {}",
                    hh(quiet_start.unwrap_or(ctx.user.quiet_start as f64)),
                    hh(quiet_end.unwrap_or(ctx.user.quiet_end as f64))
                ));
            }
            if let Some(nm) = name.as_deref().filter(|n| !n.is_empty()) {
                bits.push(format!("I'll call you {nm}"));
            }
            if let Some(c) = &country {
                bits.push(format!("your country is {}", c.to_uppercase()));
            }
            if let Some(c) = &currency {
                bits.push(format!("amounts without a currency are in {}", c.to_uppercase()));
            }
            let said = bits.join(", ");
            let head = if bits.is_empty() { String::new() } else { format!("Saved. {}.", cap_first(&said)) };
            let out = [head, email_note].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" ");
            Ok(ActionResult::reply(if out.is_empty() { "Nothing to change there.".to_string() } else { out }))
        });

    let verify_email = Action::new("settings.verify_email", 1, r#"Confirm the user's email address with the six-digit code that was emailed to it."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"code":{"type":"string","pattern":"^\\d{6}$"}},"required":["code"]}"#)
        .run(|args, ctx| async move {
            let code = args.get("code").and_then(Value::as_str).unwrap_or_default().to_string();
            let p = ctx.user.prefs.get("emailPending").filter(|p| truthy(p)).cloned();
            // `Date.now() - p.at > 30 min` is false for a missing `at` (NaN), so such a code still counts.
            let stale = |p: &Value| (now_ms() as f64 - num_of(p.get("at"))) > 30.0 * 60_000.0;
            let Some(p) = p.filter(|p| !stale(p)) else {
                return Ok(ActionResult::reply("There's no code waiting. Say \"my email is …\" and I'll send a fresh one."));
            };
            if p.get("code") != Some(&Value::String(code)) {
                let tries = match p.get("tries") {
                    None | Some(Value::Null) => 1.0,
                    t => num_of(t) + 1.0,
                };
                let pending = if tries >= 5.0 {
                    Value::Null
                } else {
                    let mut o = p.as_object().cloned().unwrap_or_default();
                    o.insert("tries".into(), num(tries));
                    Value::Object(o)
                };
                ctx.db.exec("UPDATE users SET prefs = prefs || $2::jsonb WHERE id=$1", params![ctx.user.id, P::json(&json!({ "emailPending": pending }))]).await?;
                return Ok(ActionResult::reply(if tries >= 5.0 {
                    "That's too many wrong codes. Say \"my email is …\" again for a new one."
                } else {
                    "That code doesn't match. Check the email and try again?"
                }));
            }
            let email = p.get("email").cloned().unwrap_or(Value::Null);
            // JSON.stringify drops an undefined address but keeps a null one.
            let mut patch = Map::new();
            if let Some(e) = p.get("email") {
                patch.insert("emailVerified".into(), e.clone());
            }
            ctx.db
                .exec("UPDATE users SET email=$2, prefs = (prefs - 'emailPending') || $3::jsonb WHERE id=$1", params![ctx.user.id, email.as_str().map(str::to_string), P::json(&patch)])
                .await?;
            Ok(ActionResult::reply(format!("Confirmed. {} is yours; I'll send things there when you ask.", js_str(p.get("email")))))
        });

    // "I live in Berlin": clock, country and currency from a city name, anywhere.
    let set_city = Action::new("settings.city", 1, r#"Set where the user lives from a city name (any city worldwide): sets their time zone, country and so their default currency."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"city":{"type":"string","minLength":2}},"required":["city"]}"#)
        .run(|args, ctx| async move {
            let city = args.get("city").and_then(Value::as_str).unwrap_or_default().to_string();
            let Some(p) = crate::base::geo::find_city(&city).await else {
                bail!("I couldn't find a place called \"{city}\". Try the city with its country?");
            };
            let mut prefs = ctx.user.prefs.clone();
            if let Some(c) = p.country.as_deref().filter(|c| !c.is_empty()) {
                prefs.insert("country".into(), Value::String(c.to_string()));
            }
            prefs.insert("city".into(), Value::String(p.name.clone()));
            ctx.db.exec("UPDATE users SET tz=$2, prefs=$3 WHERE id=$1", params![ctx.user.id, p.tz.clone(), P::json(&prefs)]).await?;
            rezone(&ctx.db, ctx.user.id, &p.tz, None, Some(ctx.now)).await?;
            let mut who = ctx.user.clone();
            who.tz = p.tz.clone();
            who.prefs = prefs;
            let cur = crate::base::money::user_currency(&who);
            let country_name = p.country_name.as_deref().filter(|c| !c.is_empty()).map(|c| format!(", {c}")).unwrap_or_default();
            Ok(ActionResult::reply(format!(
                "{}{country_name}. Your clock is on {} time now, and amounts without a currency are in {cur}. Say \"my currency is …\" to change that.",
                p.name,
                zone_place(&p.tz)
            )))
        });

    crate::policy::registry::register(vec![now, settings, verify_email, set_city]);
}

/// Export a small summary for the "what do you know" command.
pub fn weekday_name(i: usize) -> Option<&'static str> {
    DAYS.get(i).copied()
}
