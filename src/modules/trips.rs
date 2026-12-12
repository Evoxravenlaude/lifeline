//! Port of `lifeline-ts/src/modules/trips.ts` (211 lines of TypeScript).
//!
//! Trip planning as a ledger, not a booking engine. The bot keeps the plan,
//! the checklist and the budget; booking anything with money is out of scope
//! (the research found agents fail at payment and CAPTCHAs and the travel APIs
//! are paid-per-order). Flight/hotel items are tracked by the user pasting
//! confirmations; the bot extracts and echoes dates.
#![allow(unused_imports)]

use crate::base::chrono_nl::{self, ParsingOption, ParsingReference};
use crate::base::scheduler::{on_job, push, schedule, NewJob, PushOpts};
use crate::base::time::{fmt, fmt_date, parse_money, parse_range, parse_when, settle};
use crate::modules::followup::lx;
use crate::prelude::*;

const PACK_DEFAULTS: [&str; 6] = ["passport or ID", "charger and power bank", "SIM, eSIM or roaming", "cash in local currency", "medication", "travel insurance details"];

fn dates(starts_on: Option<DateTime<Utc>>, ends_on: Option<DateTime<Utc>>, tz: &str) -> String {
    let Some(s) = starts_on else { return String::new() };
    let s = lx::at(s, tz);
    let Some(e) = ends_on else { return format!("from {}", lx::format(&s, "d LLL")) };
    let e = lx::at(e, tz);
    if s.month() == e.month() {
        format!("{} to {}", lx::format(&s, "d"), lx::format(&e, "d LLLL"))
    } else {
        format!("{} to {}", lx::format(&s, "d LLL"), lx::format(&e, "d LLL"))
    }
}

/// Destinations get every word capitalised ("port harcourt"); other text just its first letter.
fn cap(s: &str, every: bool) -> String {
    if every {
        js_re!(r"\b[a-z]", "g").replace_with(s, |m| m.full().to_uppercase())
    } else {
        cap_first(s)
    }
}

/// `money(n, cur)`: `Number(n).toLocaleString("en-US", { maximumFractionDigits: 0 })` and the code.
fn money(n: f64, cur: &str) -> String {
    format!("{} {cur}", lx::locale(n, 0))
}

/// `Number(x)` for a numeric column (node-pg gives it as text).
fn number(r: &Row, col: &str) -> f64 {
    r.str(col).map(|s| js_number(&s)).unwrap_or(0.0)
}

/// A numeric column's JS truthiness: node-pg returns it as text, so any non-null value counts.
fn present(r: &Row, col: &str) -> bool {
    r.str(col).is_some_and(|s| !s.is_empty())
}

fn kind_word(k: &str) -> &'static str {
    match k {
        "flight" => "flight",
        "stay" => "stay",
        "transport" => "ride",
        "activity" => "plan",
        "pack" => "packing item",
        "todo" => "to-do",
        _ => "undefined",
    }
}

async fn schedule_nudges(ctx: &Ctx, trip_id: i64, start: DateTime<Utc>) -> Result<()> {
    ctx.db.query("UPDATE jobs SET active=false WHERE kind='trip_alert' AND payload->>'tripId'=$1", params![trip_id.to_string()]).await?;
    for days in [7i64, 1] {
        let at = start - Duration::milliseconds(days * 86_400_000) + Duration::milliseconds(9 * 3_600_000);
        if at > ctx.now {
            schedule(&ctx.db, NewJob { user_id: Some(ctx.user.id), kind: "trip_alert".into(), payload: Some(json!({ "tripId": trip_id, "daysBefore": days })), run_at: Some(at), cron: None, tz: None }).await?;
        }
    }
    Ok(())
}

async fn planned_spend(ctx: &Ctx, trip_id: i64) -> Result<f64> {
    let r = ctx.db.one("SELECT coalesce(sum(cost),0)::text AS s FROM trip_items WHERE trip_id=$1", params![trip_id]).await?;
    Ok(r.map(|r| number(&r, "s")).unwrap_or(0.0))
}

async fn pick_trip(ctx: &Ctx, id: Option<i64>, destination: Option<String>) -> Result<Option<Row>> {
    if let Some(id) = id.filter(|i| *i != 0) {
        return ctx.db.one("SELECT id, destination, starts_on, ends_on, budget, currency FROM trips WHERE id=$1 AND user_id=$2 AND status<>'cancelled'", params![id, ctx.user.id]).await;
    }
    if let Some(d) = destination.filter(|d| !d.is_empty()) {
        let t = ctx
            .db
            .one("SELECT id, destination, starts_on, ends_on, budget, currency FROM trips WHERE user_id=$1 AND status<>'cancelled' AND destination ILIKE $2 ORDER BY starts_on NULLS LAST, id DESC LIMIT 1", params![ctx.user.id, format!("%{d}%")])
            .await?;
        if t.is_some() {
            return Ok(t);
        }
    }
    ctx.db
        .one("SELECT id, destination, starts_on, ends_on, budget, currency FROM trips WHERE user_id=$1 AND status<>'cancelled' AND (ends_on IS NULL OR ends_on >= current_date) ORDER BY starts_on NULLS LAST, id DESC LIMIT 1", params![ctx.user.id])
        .await
}

fn create_action() -> Action {
    Action::new("trip.create", 1, r#"Start planning a trip. Dates in natural language (or ISO). Creates a default packing checklist and schedules nudges 7 and 1 days before departure. If the user gave no dates, leave start/end empty and the bot will ask."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"destination":{"type":"string","minLength":1},"start":{"type":"string"},"end":{"type":"string"},"budget":{"type":"number","exclusiveMinimum":0},"currency":{"type":"string","minLength":3,"maxLength":3},"notes":{"type":"string"}},"required":["destination"]}"#)
        .needs(|args, _ctx| async move {
            if lx::arg_text(&args, "start").is_none() {
                let dest = lx::arg_str(&args, "destination").unwrap_or_default();
                return Ok(Some(Ask::new("dates", format!("{}, nice. When are you going? Dates, or roughly, or say skip and I'll hold the trip without them.", cap(&dest, true)))));
            }
            Ok(None)
        })
        .fill(|need, answer, _args, ctx| {
            if need != "dates" {
                return None;
            }
            let r = parse_range(answer, &ctx.user.tz, ctx.now)?;
            let mut out = obj! { "start" => iso(&r.start), "end" => r.end.map(|e| iso(&e)) };
            let m = parse_money(&js_re!(r"\b\d{1,2}(?:st|nd|rd|th)?\b", "g").replace(answer, ""));
            if let Some(m) = m.filter(|m| m.amount >= 50.0) {
                out.insert("budget".into(), num(m.amount));
                out.insert("currency".into(), Value::String(m.currency));
            }
            Some(out)
        })
        .run(|args, ctx| async move {
            let tz = ctx.user.tz.clone();
            let s = lx::arg_text(&args, "start").and_then(|x| parse_when(&x, &tz, ctx.now));
            let e = lx::arg_text(&args, "end").and_then(|x| parse_when(&x, &tz, ctx.now));
            let dest = js_trim(&lx::arg_str(&args, "destination").unwrap_or_default()).to_string();
            let budget = lx::arg_f64(&args, "budget");
            let currency = lx::arg_str(&args, "currency");
            // Same place, no dates yet: this is the same trip, now with dates.
            let twin = ctx
                .db
                .one("SELECT id, destination, starts_on, ends_on, budget, currency FROM trips WHERE user_id=$1 AND status<>'cancelled' AND lower(destination)=lower($2) AND starts_on IS NULL ORDER BY id DESC LIMIT 1", params![ctx.user.id, dest.clone()])
                .await?;
            if let (Some(twin), Some(s)) = (&twin, s) {
                let twin_id = twin.int("id");
                ctx.db
                    .query("UPDATE trips SET starts_on=$2, ends_on=$3, budget=COALESCE($4, budget), currency=COALESCE($5, currency) WHERE id=$1", params![twin_id, s, e, budget, currency.clone()])
                    .await?;
                schedule_nudges(&ctx, twin_id, s).await?;
                let b = match budget.filter(|b| *b != 0.0) {
                    Some(b) => format!(" Budget {}.", money(b, &currency.clone().unwrap_or_else(|| twin.string("currency")))),
                    None => String::new(),
                };
                return Ok(ActionResult::reply(format!("{}, {}. Updated the trip you'd already started.{b}", cap(&dest, true), dates(Some(s), e, &tz))));
            }
            let existing = ctx
                .db
                .one(
                    "SELECT id, destination, starts_on, ends_on, budget, currency FROM trips WHERE user_id=$1 AND status<>'cancelled' AND lower(destination)=lower($2) AND (ends_on IS NULL OR ends_on >= current_date) ORDER BY id DESC LIMIT 1",
                    params![ctx.user.id, dest.clone()],
                )
                .await?;
            let row = ctx
                .db
                .one(
                    "INSERT INTO trips (user_id, destination, starts_on, ends_on, budget, currency, notes) VALUES ($1,$2,$3,$4,$5,$6,$7) RETURNING id",
                    params![ctx.user.id, dest.clone(), s, e, budget, currency.clone().unwrap_or_else(|| "USD".into()), lx::arg_str(&args, "notes")],
                )
                .await?;
            let trip_id = row.map(|r| r.int("id")).unwrap_or_default();
            for item in PACK_DEFAULTS {
                ctx.db.query("INSERT INTO trip_items (trip_id, kind, title) VALUES ($1,'pack',$2)", params![trip_id, item]).await?;
            }
            if let Some(s) = s {
                schedule_nudges(&ctx, trip_id, s).await?;
            }
            let head = match s {
                Some(s) => format!("{}, {}.", cap(&dest, true), dates(Some(s), e, &tz)),
                None => format!("{}, dates open.", cap(&dest, true)),
            };
            let has_budget = budget.is_some_and(|b| b != 0.0);
            let budget_said = if has_budget { format!(" Budget {}.", money(budget.unwrap_or_default(), &currency.clone().unwrap_or_else(|| "USD".into()))) } else { String::new() };
            let next = if s.is_some() {
                format!(" I've started a packing list and I'll nudge you a week before and the day before. Tell me flights and stays as you book them{}.", if has_budget { "" } else { ", and a budget if you want me to watch it" })
            } else {
                " I've started a packing list. Give me dates whenever you have them and I'll set the nudges.".to_string()
            };
            let twin_note = match &existing {
                Some(x) => {
                    let d = dates(x.time("starts_on"), x.time("ends_on"), &tz);
                    format!(" That's a second {} trip; the first is {}.", cap(&dest, true), if d.is_empty() { "undated".to_string() } else { d })
                }
                None => String::new(),
            };
            Ok(ActionResult::reply(format!("{head}{budget_said}{next}{twin_note}")).with_undo(json!({ "tripId": trip_id })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("UPDATE trips SET status='cancelled' WHERE id=$1 AND user_id=$2", params![&p["tripId"], ctx.user.id]).await?;
            ctx.db.query("UPDATE jobs SET active=false WHERE kind='trip_alert' AND payload->>'tripId'=$1", params![lx::js_string(&p["tripId"])]).await?;
            Ok("Trip scrapped.".to_string())
        })
}

fn add_item_action() -> Action {
    Action::new("trip.add_item", 1, r#"Add an item to a trip: kind is 'flight', 'stay', 'transport', 'activity', 'pack' or 'todo'. Optional `at` (natural datetime) and `cost`. If trip_id is omitted, uses the next upcoming trip. Use `destination` to name the trip instead of an id."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"trip_id":{"type":"integer","minimum":-9007199254740991,"maximum":9007199254740991},"destination":{"type":"string"},"kind":{"type":"string","enum":["flight","stay","transport","activity","pack","todo"]},"title":{"type":"string","minLength":1},"at":{"type":"string"},"cost":{"type":"number","minimum":0}},"required":["kind","title"]}"#)
        .run(|args, ctx| async move {
            let trip = pick_trip(&ctx, lx::arg_i64(&args, "trip_id"), lx::arg_str(&args, "destination")).await?;
            let Some(trip) = trip else {
                return Ok(ActionResult::reply("There's no trip to add that to yet. Say where you're going and I'll start one."));
            };
            let tz = ctx.user.tz.clone();
            let a_title = lx::arg_str(&args, "title").unwrap_or_default();
            let kind = lx::arg_str(&args, "kind").unwrap_or_default();
            let cost = lx::arg_f64(&args, "cost");
            let mut title = js_trim(&a_title).to_string();
            let mut at = lx::arg_text(&args, "at").and_then(|x| parse_when(&x, &tz, ctx.now));
            if at.is_none() {
                // "flight LOS to ACC on dec 20 at 7am": the time is in the title
                let r = lx::at(ctx.now, &tz);
                let found = chrono_nl::parse(&title, ParsingReference { instant: ctx.now, timezone: Some(lx::offset_minutes(&r)) }, ParsingOption { forward_date: true }).into_iter().next();
                if let Some(found) = found.filter(|f| js_re!(r"\d").test(&f.text)) {
                    at = Some(settle(&found.start, &tz, &found.text));
                    let t = title.replacen(&found.text, "", 1);
                    let t = js_re!(r"\s+(?:on|at|for)\s*$", "i").replace(&t, "");
                    let t = js_re!(r"\s{2,}", "g").replace(&t, " ");
                    let t = js_trim(&t).to_string();
                    title = if t.is_empty() { a_title.clone() } else { t };
                }
            }
            let trip_id = trip.int("id");
            let r = ctx.db.one("INSERT INTO trip_items (trip_id, kind, title, at, cost) VALUES ($1,$2,$3,$4,$5) RETURNING id", params![trip_id, kind.clone(), title.clone(), at, cost]).await?;
            let spent = planned_spend(&ctx, trip_id).await?;
            let cur = trip.string("currency");
            let has_cost = cost.is_some_and(|c| c != 0.0);
            let vs = if present(&trip, "budget") && has_cost { format!(" That's {} of your {}.", money(spent, &cur), money(number(&trip, "budget"), &cur)) } else { String::new() };
            let when = at.map(|a| format!(", {}", fmt(a, &tz, true))).unwrap_or_default();
            let price = if has_cost { format!(" ({})", money(cost.unwrap_or_default(), &cur)) } else { String::new() };
            Ok(ActionResult::reply(format!("{} on the {} {} list{when}{price}.{vs}", cap(&title, false), cap(&trip.string("destination"), true), kind_word(&kind))).with_undo(json!({ "id": r.map(|r| r.int("id")).unwrap_or_default() })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM trip_items WHERE id=$1 AND trip_id IN (SELECT id FROM trips WHERE user_id=$2)", params![&p["id"], ctx.user.id]).await?;
            Ok("Taken off the trip.".to_string())
        })
}

fn tick_action() -> Action {
    Action::new("trip.tick", 1, r#"Mark a trip checklist item done by title match (e.g. 'packed charger')."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"match":{"type":"string","minLength":1},"trip_id":{"type":"integer","minimum":-9007199254740991,"maximum":9007199254740991},"destination":{"type":"string"}},"required":["match"]}"#)
        .run(|args, ctx| async move {
            let trip = pick_trip(&ctx, lx::arg_i64(&args, "trip_id"), lx::arg_str(&args, "destination")).await?;
            let Some(trip) = trip else {
                return Ok(ActionResult::reply("No trip on the books right now."));
            };
            let m = lx::arg_str(&args, "match").unwrap_or_default();
            let trip_id = trip.int("id");
            let r = ctx
                .db
                .query("UPDATE trip_items SET done=true WHERE id=(SELECT id FROM trip_items WHERE trip_id=$1 AND NOT done AND title ILIKE $2 LIMIT 1) RETURNING id, title", params![trip_id, format!("%{m}%")])
                .await?;
            let Some(r0) = r.first() else {
                return Ok(ActionResult::reply(format!("Nothing like \"{m}\" is open on the {} list.", cap(&trip.string("destination"), true))));
            };
            let left = ctx.db.one("SELECT count(*)::text AS n FROM trip_items WHERE trip_id=$1 AND NOT done", params![trip_id]).await?;
            let n = left.map(|l| number(&l, "n")).unwrap_or(0.0);
            let said = if n == 0.0 { "That's everything.".to_string() } else { format!("{} left.", js_num_str(n)) };
            Ok(ActionResult::reply(format!("{}, ticked. {said}", cap(&r0.string("title"), false))).with_undo(json!({ "id": r0.int("id") })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("UPDATE trip_items SET done=false WHERE id=$1", params![&p["id"]]).await?;
            Ok("Unticked.".to_string())
        })
}

fn show_action() -> Action {
    Action::new("trip.show", 1, r#"Show a trip's plan, checklist and spend vs budget. Name the destination to pick one; otherwise the next upcoming trip."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"trip_id":{"type":"integer","minimum":-9007199254740991,"maximum":9007199254740991},"destination":{"type":"string"}}}"#).run(|args, ctx| async move {
        let trip = pick_trip(&ctx, lx::arg_i64(&args, "trip_id"), lx::arg_str(&args, "destination")).await?;
        let Some(trip) = trip else {
            return Ok(ActionResult::reply("No trips planned. Say where you're going and I'll start one."));
        };
        let tz = ctx.user.tz.clone();
        let cur = trip.string("currency");
        let items = ctx.db.query("SELECT kind, title, at, cost, done FROM trip_items WHERE trip_id=$1 ORDER BY at NULLS LAST, id", params![trip.int("id")]).await?;
        let spent = items.iter().fold(0.0, |s, i| s + number(i, "cost"));
        let when = if trip.is_null("starts_on") { ", dates open".to_string() } else { format!(", {}", dates(trip.time("starts_on"), trip.time("ends_on"), &tz)) };
        let mut lines = vec![format!("{}{when}.", cap(&trip.string("destination"), true))];
        if present(&trip, "budget") {
            lines.push(format!("Budget {}, {} planned so far.", money(number(&trip, "budget"), &cur), money(spent, &cur)));
        }
        let words = |k: &str| match k {
            "flight" => "Flights",
            "stay" => "Stays",
            "transport" => "Getting around",
            "activity" => "Plans",
            "todo" => "To do",
            _ => "Packing",
        };
        for k in ["flight", "stay", "transport", "activity", "todo", "pack"] {
            let g: Vec<&Row> = items.iter().filter(|i| i.str("kind").as_deref() == Some(k)).collect();
            if g.is_empty() {
                continue;
            }
            let open: Vec<&&Row> = g.iter().filter(|i| !i.flag("done")).collect();
            lines.push(String::new());
            if k == "pack" {
                let listed = if open.is_empty() { "all packed".to_string() } else { open.iter().map(|i| i.string("title")).collect::<Vec<_>>().join(", ") };
                let ticked = g.len() - open.len();
                let ticked = if ticked != 0 { format!(" ({ticked} ticked)") } else { String::new() };
                lines.push(format!("{}: {listed}{ticked}", words(k)));
            } else {
                lines.push(words(k).to_string());
                for i in &g {
                    let done = if i.flag("done") { "done: " } else { "" };
                    let at = i.time("at").map(|a| format!(", {}", fmt(a, &tz, true))).unwrap_or_default();
                    let price = if present(i, "cost") { format!(" ({})", money(number(i, "cost"), &cur)) } else { String::new() };
                    lines.push(format!("{done}{}{at}{price}", i.string("title")));
                }
            }
        }
        Ok(ActionResult::reply(lines.join("\n")))
    })
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    on_job("trip_alert", |job, deps| async move {
        let Some(user) = deps.get_user(job.user_id.unwrap_or_default()).await else { return Ok(()) };
        let t = deps.db.one("SELECT id, destination, starts_on, status FROM trips WHERE id=$1", params![&job.payload["tripId"]]).await?;
        let Some(t) = t.filter(|t| t.str("status").as_deref() != Some("cancelled")) else { return Ok(()) };
        let open = deps.db.query("SELECT title FROM trip_items WHERE trip_id=$1 AND NOT done ORDER BY id", params![t.int("id")]).await?;
        let days = &job.payload["daysBefore"];
        let dest = cap(&t.string("destination"), true);
        let head = if days.as_f64() == Some(1.0) {
            format!("{dest} is tomorrow.")
        } else {
            format!("{dest} in {} days, {}.", lx::js_string(days), fmt_date(t.time("starts_on").unwrap_or_default(), &user.tz))
        };
        let list = if open.is_empty() { " Everything on the list is ticked.".to_string() } else { format!(" Still open: {}.", open.iter().map(|o| o.string("title")).collect::<Vec<_>>().join(", ")) };
        push(&deps, &user, "trip", &format!("{head}{list}"), PushOpts::default()).await?;
        Ok(())
    });

    crate::policy::registry::register(vec![create_action(), add_item_action(), tick_action(), show_action()]);
}
