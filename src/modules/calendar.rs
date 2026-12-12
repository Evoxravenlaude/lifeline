//! Port of `lifeline-ts/src/modules/calendar.ts` (170 lines of TypeScript).
#![allow(unused_imports)]

use crate::base::scheduler::{cancel_job, on_job, push, schedule, NewJob, PushOpts};
use crate::base::time::{fmt, human, parse_when};
use crate::modules::followup::lx;
use crate::prelude::*;

async fn schedule_alert(ctx: &Ctx, event_id: i64, starts_at: DateTime<Utc>, remind_minutes: i64) -> Result<Option<i64>> {
    let at = starts_at - Duration::milliseconds(remind_minutes * 60_000);
    if at <= ctx.now {
        return Ok(None);
    }
    let id = schedule(&ctx.db, NewJob { user_id: Some(ctx.user.id), kind: "event_alert".into(), payload: Some(json!({ "eventId": event_id })), run_at: Some(at), cron: None, tz: None }).await?;
    Ok(Some(id))
}

fn add_action() -> Action {
    Action::new("calendar.add", 1, r#"Add a calendar event. `when` is natural language ('thursday 3pm', 'nov 2 10:00'); leave it empty if the user gave no time and the bot will ask. Optional duration in minutes, location, notes, and remind_minutes before start (default 30)."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"title":{"type":"string","minLength":1,"maxLength":200},"when":{"type":"string"},"duration_minutes":{"type":"integer","exclusiveMinimum":0,"maximum":9007199254740991},"location":{"type":"string"},"notes":{"type":"string"},"remind_minutes":{"type":"integer","minimum":0,"maximum":9007199254740991}},"required":["title"]}"#)
        .needs(|args, ctx| async move {
            let title = lx::arg_str(&args, "title").unwrap_or_default();
            if let Some(w) = lx::arg_text(&args, "when") {
                if parse_when(&w, &ctx.user.tz, ctx.now).is_some() {
                    return Ok(None);
                }
                return Ok(Some(Ask::new("when", format!("I couldn't read a time in \"{w}\". When is {title}?"))));
            }
            Ok(Some(Ask::new("when", format!("When is {title}?"))))
        })
        .run(|args, ctx| async move {
            let title = lx::arg_str(&args, "title").unwrap_or_default();
            let start = lx::arg_text(&args, "when").and_then(|w| parse_when(&w, &ctx.user.tz, ctx.now));
            let Some(start) = start else {
                bail!("I couldn't read a time in that. When is {title}?");
            };
            let end = lx::arg_i64(&args, "duration_minutes").filter(|d| *d != 0).map(|d| start + Duration::milliseconds(d * 60_000));
            let remind = lx::arg_i64(&args, "remind_minutes").unwrap_or(30);
            let location = lx::arg_str(&args, "location");
            let row = ctx
                .db
                .one(
                    "INSERT INTO events (user_id, title, starts_at, ends_at, location, notes, remind_minutes) VALUES ($1,$2,$3,$4,$5,$6,$7) RETURNING id",
                    params![ctx.user.id, title.clone(), start, end, location.clone(), lx::arg_str(&args, "notes"), remind],
                )
                .await?;
            let row_id = row.map(|r| r.int("id")).unwrap_or_default();
            let job_id = schedule_alert(&ctx, row_id, start, remind).await?;
            let clash = ctx
                .db
                .one(
                    "SELECT title FROM events WHERE user_id=$1 AND NOT deleted AND id<>$2 AND starts_at < $4 AND COALESCE(ends_at, starts_at + interval '1 hour') > $3 LIMIT 1",
                    params![ctx.user.id, row_id, start, end.unwrap_or(start + Duration::milliseconds(3_600_000))],
                )
                .await?;
            let at = location.as_deref().filter(|l| !l.is_empty()).map(|l| format!(" at {l}")).unwrap_or_default();
            let ping = if remind == 0 { "when it starts".to_string() } else { format!("{remind} minutes before") };
            let heads_up = clash.map(|c| format!(" Heads up, that overlaps with {}.", c.string("title"))).unwrap_or_default();
            Ok(ActionResult::reply(format!("{}, {}{at}. I'll ping you {ping}.{heads_up}", cap_first(&title), human(start, &ctx.user.tz, ctx.now))).with_undo(json!({ "eventId": row_id, "jobId": job_id })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("UPDATE events SET deleted=true WHERE id=$1 AND user_id=$2", params![&p["eventId"], ctx.user.id]).await?;
            if truthy(&p["jobId"]) {
                cancel_job(&ctx.db, p["jobId"].as_f64().unwrap_or_default() as i64).await?;
            }
            Ok("Taken off the calendar.".to_string())
        })
}

fn list_action() -> Action {
    Action::new("calendar.list", 1, r#"List events. `range` is 'today', 'tomorrow', 'week' (default) or 'month'."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"range":{"type":"string","enum":["today","tomorrow","week","month"]}}}"#).run(|args, ctx| async move {
        let range = lx::arg_str(&args, "range").unwrap_or_else(|| "week".into());
        let b = range_bounds(&range, &ctx.user.tz, ctx.now);
        let rows = ctx
            .db
            .query("SELECT id, title, starts_at, location FROM events WHERE user_id=$1 AND NOT deleted AND starts_at >= $2 AND starts_at < $3 ORDER BY starts_at LIMIT 40", params![ctx.user.id, b.from, b.to])
            .await?;
        let label = match range.as_str() {
            "today" => "today",
            "tomorrow" => "tomorrow",
            "week" => "this week",
            "month" => "this month",
            _ => "undefined",
        };
        if rows.is_empty() {
            return Ok(ActionResult::reply(format!("Nothing on the calendar {label}. Say \"dentist friday 3pm\" and I'll keep it.")));
        }
        let head = if rows.len() == 1 { format!("One thing {label}.") } else { format!("{} things {label}.", rows.len()) };
        let mut lines = vec![head];
        for r in &rows {
            let loc = r.str("location").filter(|l| !l.is_empty()).map(|l| format!(", {l}")).unwrap_or_default();
            lines.push(format!("{}: {}{loc}", fmt(r.time("starts_at").unwrap_or_default(), &ctx.user.tz, true), r.string("title")));
        }
        Ok(ActionResult::reply(lines.join("\n")))
    })
}

fn remove_action() -> Action {
    Action::new("calendar.delete", 2, r#"Delete a calendar event by id, or by `match` on its title. Deleting is irreversible so it is confirmed first."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"id":{"type":"integer","minimum":-9007199254740991,"maximum":9007199254740991},"match":{"type":"string"}}}"#)
        .echo(|a, _ctx| match lx::arg_i64(a, "id").filter(|i| *i != 0) {
            Some(id) => format!("This deletes the event you pointed at ({id})."),
            None => format!("This deletes the event called \"{}\".", lx::arg_str(a, "match").unwrap_or_else(|| "undefined".into())),
        })
        .run(|args, ctx| async move {
            let r = match lx::arg_i64(&args, "id").filter(|i| *i != 0) {
                Some(id) => ctx.db.query("UPDATE events SET deleted=true WHERE id=$1 AND user_id=$2 AND NOT deleted RETURNING title, starts_at", params![id, ctx.user.id]).await?,
                None => {
                    let m = lx::arg_str(&args, "match").unwrap_or_default();
                    ctx.db
                        .query(
                            "UPDATE events SET deleted=true WHERE id=(SELECT id FROM events WHERE user_id=$1 AND NOT deleted AND title ILIKE $2 ORDER BY starts_at LIMIT 1) RETURNING title, starts_at",
                            params![ctx.user.id, format!("%{m}%")],
                        )
                        .await?
                }
            };
            let Some(r0) = r.first() else {
                return Ok(ActionResult::reply("I couldn't find that event. Say \"what's on this week\" to see what's there."));
            };
            Ok(ActionResult::reply(format!("Deleted {}, {}.", r0.string("title"), fmt(r0.time("starts_at").unwrap_or_default(), &ctx.user.tz, true))))
        })
}

fn import_ics_action() -> Action {
    Action::new("calendar.import_ics", 1, r#"Import events from ICS text (an exported Google/Apple/Outlook calendar). The user sends the .ics file; pass its text content."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"ics":{"type":"string","minLength":10}},"required":["ics"]}"#).run(|args, ctx| async move {
        let events = parse_ics(&lx::arg_str(&args, "ics").unwrap_or_default())?;
        let mut n = 0;
        for e in &events {
            // An Invalid Date compares false, so it goes on to the insert, which Postgres refuses.
            if e.start.is_some_and(|s| s < ctx.now) {
                continue;
            }
            let (Some(start), true) = (e.start, !e.has_end || e.end.is_some()) else {
                bail!("invalid input syntax for type timestamp with time zone: \"NaN-NaN-NaNTNaN:NaN:NaN.NaN+NaN:NaN\"");
            };
            let r = ctx
                .db
                .query(
                    "INSERT INTO events (user_id, title, starts_at, ends_at, location, source, external_uid) VALUES ($1,$2,$3,$4,$5,'ics',$6)\n         ON CONFLICT (user_id, external_uid) DO UPDATE SET title=EXCLUDED.title, starts_at=EXCLUDED.starts_at, ends_at=EXCLUDED.ends_at RETURNING id",
                    params![ctx.user.id, e.title.clone(), start, e.end, e.location.clone(), e.uid.clone()],
                )
                .await?;
            if let Some(r0) = r.first() {
                schedule_alert(&ctx, r0.int("id"), start, 30).await?;
                n += 1;
            }
        }
        Ok(ActionResult::reply(if n == 0 {
            "That file had nothing upcoming in it, so nothing changed.".to_string()
        } else {
            format!("{n} upcoming event{} in from that file. Ask \"what's on this week\" to see them.", if n == 1 { "" } else { "s" })
        }))
    })
}

/// `rangeBounds(range, tz, now)`: `{ from, to }`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounds { pub from: DateTime<Utc>, pub to: DateTime<Utc> }

pub fn range_bounds(range: &str, tz: &str, now: DateTime<Utc>) -> Bounds {
    let d = lx::start_of_day(&lx::at(now, tz));
    let u = |x: DateTime<Tz>| x.with_timezone(&Utc);
    match range {
        "today" => Bounds { from: u(d), to: u(lx::plus_days(&d, 1)) },
        "tomorrow" => Bounds { from: u(lx::plus_days(&d, 1)), to: u(lx::plus_days(&d, 2)) },
        "month" => Bounds { from: u(d), to: u(lx::plus_months(&d, 1)) },
        _ => Bounds { from: u(d), to: u(lx::plus_days(&d, 7)) },
    }
}

/// One VEVENT. `start: None` is JavaScript's Invalid Date (a zone or format luxon couldn't read); so is
/// `end: None` while `has_end` is true.
#[derive(Debug, Clone, PartialEq)]
pub struct IcsEvent { pub uid: String, pub title: String, pub start: Option<DateTime<Utc>>, pub has_end: bool, pub end: Option<DateTime<Utc>>, pub location: Option<String> }

struct Prop { params: String, value: String }

/// Minimal ICS parser: VEVENT with DTSTART/DTEND/SUMMARY/LOCATION/UID. Handles UTC (Z), TZID, and all-day DATE values.
/// Fails where the TypeScript threw (an event with no UID whose start can't be read).
pub fn parse_ics(ics: &str) -> Result<Vec<IcsEvent>> {
    let unfolded = js_re!(r"\r?\n[ \t]", "g").replace(ics, "");
    let mut out = Vec::new();
    for block in unfolded.split("BEGIN:VEVENT").skip(1) {
        let body = block.split("END:VEVENT").next().unwrap_or("");
        // JS's multiline ^ and $ also break at \r,   and  ; Rust's only at \n.
        let lines = body.replace(['\r', '\u{2028}', '\u{2029}'], "\n");
        let pick = |re: &JsRegex| re.exec(&lines).map(|m| Prop { params: m.str(1).to_string(), value: js_trim(m.str(2)).to_string() });
        let get = |k: &str| match k {
            "DTSTART" => pick(js_re!(r"^DTSTART(?:;([^:]*))?:(.*)$", "m")),
            "DTEND" => pick(js_re!(r"^DTEND(?:;([^:]*))?:(.*)$", "m")),
            "UID" => pick(js_re!(r"^UID(?:;([^:]*))?:(.*)$", "m")),
            "SUMMARY" => pick(js_re!(r"^SUMMARY(?:;([^:]*))?:(.*)$", "m")),
            _ => pick(js_re!(r"^LOCATION(?:;([^:]*))?:(.*)$", "m")),
        };
        let Some(s) = get("DTSTART") else { continue };
        let start = ics_date(&s.value, &s.params);
        let e = get("DTEND");
        let uid = match get("UID") {
            Some(u) => u.value,
            None => {
                let Some(st) = start else { bail!("Invalid time value") };
                format!("{}-{}", iso(&st), get("SUMMARY").map(|x| x.value).unwrap_or_else(|| "undefined".into()))
            }
        };
        out.push(IcsEvent {
            uid,
            title: js_re!(r"\\,", "g").replace(&get("SUMMARY").map(|x| x.value).unwrap_or_else(|| "Untitled".into()), ","),
            start,
            has_end: e.is_some(),
            end: e.and_then(|e| ics_date(&e.value, &e.params)),
            location: get("LOCATION").map(|l| js_re!(r"\\,", "g").replace(&l.value, ",")),
        });
    }
    Ok(out)
}

fn ics_date(v: &str, params: &str) -> Option<DateTime<Utc>> {
    let tzid = js_re!(r"TZID=([^;]+)").exec(params).and_then(|m| m.s(1));
    let zone = |name: Option<&str>| -> Option<Tz> {
        match name {
            None => Some(Tz::UTC),
            Some(n) if n.eq_ignore_ascii_case("utc") => Some(Tz::UTC),
            Some(n) => n.parse::<Tz>().ok(),
        }
    };
    if js_re!(r"^\d{8}$").test(v) {
        let tz = zone(tzid.as_deref())?;
        let d = NaiveDate::parse_from_str(v, "%Y%m%d").ok()?;
        return Some(lx::local(tz, d.and_hms_opt(0, 0, 0)?).with_timezone(&Utc));
    }
    let z = v.ends_with('Z');
    let bare = v.replacen('Z', "", 1);
    let tz = if z { Some(Tz::UTC) } else { zone(tzid.as_deref()) }?;
    if !js_re!(r"^\d{8}T\d{6}$").test(&bare) {
        return None;
    }
    let n = chrono::NaiveDateTime::parse_from_str(&bare, "%Y%m%dT%H%M%S").ok()?;
    Some(lx::local(tz, n).with_timezone(&Utc))
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    on_job("event_alert", |job, deps| async move {
        let Some(user) = deps.get_user(job.user_id.unwrap_or_default()).await else { return Ok(()) };
        let e = deps.db.one("SELECT title, starts_at, location, deleted FROM events WHERE id=$1", params![&job.payload["eventId"]]).await?;
        let Some(e) = e.filter(|e| !e.flag("deleted")) else { return Ok(()) };
        let loc = e.str("location").filter(|l| !l.is_empty()).map(|l| format!(", {l}")).unwrap_or_default();
        let text = format!("{} at {}{loc}.", e.string("title"), fmt(e.time("starts_at").unwrap_or_default(), &user.tz, false));
        push(&deps, &user, "reminder", &text, PushOpts { exempt: true, buttons: None, now: None }).await?;
        Ok(())
    });

    crate::policy::registry::register(vec![add_action(), list_action(), remove_action(), import_ics_action()]);
}
