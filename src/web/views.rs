//! Port of `lifeline-ts/src/web/views.ts` (280 lines of TypeScript).
//!
//! Read-only data for three of the website's views, each only ever for the signed-in person:
//!  GET /api/day?date=YYYY-MM-DD    one day as a timeline: events, reminders, classes, doses and trip items, done and left
//!  GET /api/cycle?month=YYYY-MM    the cycle calendar: logged period days, and the module's own predictions
//!  GET /api/emergency              the emergency card's text, for "Keep a copy on this phone" inside Telegram
//!
//! Mounted by src/web/server.rs after the /api sign-in check, so every route here has a user. Nothing here writes,
//! and every answer says no-store: health and safety details never sit in a cache.
#![allow(unused_imports)]

use crate::base::pipthings::{carried, kept_days, things};
use crate::base::time::local_day;
use crate::modules::cycle::{cycle_picture, cycle_prefs, cycle_rows};
use crate::policy::registry::get_action;
use crate::prelude::*;
use crate::web::server::http::{header, json_ok, query, refuse, Res};
use crate::web::server::AppState;
use axum::extract::{RawQuery, State};
use axum::response::Response;
use axum::Extension;
use chrono::NaiveDateTime;
use std::collections::{HashMap, HashSet};

/// How far from today the day view reaches, either way.
pub const DAY_REACH: i64 = 366;
/// How far the calendar reaches from this month, either way.
pub const MONTH_REACH: i64 = 24;

/// `cap(s)`: first letter up; null stays null.
fn cap(v: Option<String>) -> Value {
    match v {
        None => Value::Null,
        Some(s) if s.is_empty() => Value::String(s),
        Some(s) => Value::String(cap_first_unit(&s)),
    }
}
/// `s.charAt(0).toUpperCase() + s.slice(1)`
fn cap_first_unit(s: &str) -> String {
    cap_first(s)
}

/// `/^(\d{1,2}):(\d{2})/` with hours under 24 and minutes under 60.
fn clock(t: &str) -> Option<(u32, u32)> {
    let m = js_re!(r"^(\d{1,2}):(\d{2})").exec(t)?;
    let (h, mi): (u32, u32) = (m.str(1).parse().ok()?, m.str(2).parse().ok()?);
    (h < 24 && mi < 60).then_some((h, mi))
}

fn put(m: &mut Map<String, Value>, k: &str, v: Option<Value>) {
    if let Some(v) = v {
        m.insert(k.to_string(), v);
    }
}

fn actions(list: &[(&str, String)]) -> Value {
    Value::Array(list.iter().map(|(l, d)| json!({ "label": l, "data": d })).collect())
}

/// One day for the person, in their own time zone. `date` is an ISO day; the caller checks it.
pub async fn day_plan(db: &Db, u: &User, date: &str, now: DateTime<Utc>) -> Result<Value> {
    let tz = lux::tz_of(&u.tz);
    let d0 = NaiveDate::parse_from_str(date, "%Y-%m-%d").map_err(|e| anyhow!("{e}"))?;
    let day = lux::start_of_day(&lux::from_iso_date(d0, tz));
    let end_day = lux::plus_days(&day, 1);
    let (start, end) = (day.with_timezone(&Utc), end_day.with_timezone(&Utc));
    let local = now.with_timezone(&tz);
    let offset = lux::day_diff(day.date_naive(), lux::start_of_day(&local).date_naive());
    let at = |h: u32, m: u32| lux::set_local(&day, day.date_naive().and_hms_opt(h, m, 0).unwrap_or_default());
    let hhmm_ms = |ms: i64| lux::hhmm(&from_ms(ms).with_timezone(&tz));

    let (events, rems, classes, meds, logs, trip_items, trips) = futures::try_join!(
        db.query("SELECT title, starts_at, ends_at, location FROM events WHERE user_id=$1 AND NOT deleted AND starts_at >= $2 AND starts_at < $3 ORDER BY starts_at", [P::from(u.id), P::from(start), P::from(end)]),
        db.query("SELECT id, text, due_at, cron, done FROM reminders WHERE user_id=$1 AND NOT deleted AND due_at >= $2 AND due_at < $3 ORDER BY due_at", [P::from(u.id), P::from(start), P::from(end)]),
        db.query("SELECT name, start_time, end_time, location FROM classes WHERE user_id=$1 AND active AND weekday=$2 AND (term_end IS NULL OR term_end >= $3::date) ORDER BY start_time", [P::from(u.id), P::from(lux::weekday0(&day)), P::from(date)]),
        db.query("SELECT id, name, dose, times, created_at FROM medications WHERE user_id=$1 AND active AND created_at < $2 ORDER BY name", [P::from(u.id), P::from(end)]),
        db.query("SELECT l.id, l.medication_id, l.scheduled_for, l.status FROM medication_logs l JOIN medications m ON m.id=l.medication_id WHERE m.user_id=$1 AND l.scheduled_for >= $2 AND l.scheduled_for < $3 ORDER BY l.scheduled_for", [P::from(u.id), P::from(start), P::from(end)]),
        db.query("SELECT i.kind, i.title, i.at, i.done, t.destination FROM trip_items i JOIN trips t ON t.id=i.trip_id WHERE t.user_id=$1 AND t.status <> 'cancelled' AND i.at >= $2 AND i.at < $3 ORDER BY i.at", [P::from(u.id), P::from(start), P::from(end)]),
        db.query("SELECT destination, to_char(starts_on,'YYYY-MM-DD') AS starts_on, to_char(ends_on,'YYYY-MM-DD') AS ends_on FROM trips WHERE user_id=$1 AND status <> 'cancelled' AND starts_on <= $2::date AND COALESCE(ends_on, starts_on) >= $2::date ORDER BY starts_on", [P::from(u.id), P::from(date)]),
    )?;

    let mut items: Vec<(i64, Map<String, Value>)> = Vec::new();
    let now_ms = now.timestamp_millis();
    let ms_of = |r: &Row, col: &str| r.time(col).map(|t| t.timestamp_millis());
    // `push(ms, it)`: at and time first, then the item's own keys in the order written.
    let mut push = |ms: i64, it: Vec<(&str, Option<Value>)>| {
        let mut m = Map::new();
        m.insert("at".into(), Value::String(iso(&from_ms(ms))));
        m.insert("time".into(), Value::String(hhmm_ms(ms)));
        for (k, v) in it {
            put(&mut m, k, v);
        }
        items.push((ms, m));
    };
    let s = |v: &str| Some(Value::String(v.to_string()));

    for e in &events {
        let Some(st) = ms_of(e, "starts_at") else { continue };
        let ends = ms_of(e, "ends_at");
        let f = ends.unwrap_or(st);
        push(st, vec![
            ("kind", s("event")),
            ("title", Some(cap(e.str("title")))),
            ("sub", e.str("location").map(Value::String)),
            ("end", ends.map(|x| Value::String(hhmm_ms(x)))),
            ("state", s(if f < now_ms { "done" } else { "next" })),
        ]);
    }
    for r in &rems {
        let Some(st) = ms_of(r, "due_at") else { continue };
        let done = r.flag("done");
        let state = if done { "done" } else if st < now_ms { "passed" } else { "next" };
        let id = r.int("id");
        let acts = if done || offset < 0 {
            None
        } else {
            let mut a = vec![("Done", format!("rem:done:{id}"))];
            if offset == 0 {
                a.push(("Snooze", format!("rem:snooze:{id}")));
            }
            Some(actions(&a))
        };
        let cron = r.str("cron").filter(|c| !c.is_empty());
        push(st, vec![
            ("kind", s("rem")),
            ("title", Some(cap(r.str("text")))),
            ("sub", cron.map(|_| Value::String("repeats".into()))),
            ("state", s(state)),
            ("note", if done { s("Ticked off") } else if state == "passed" { s("Not ticked off") } else { None }),
            ("actions", acts),
        ]);
    }
    for c in &classes {
        let start_time = c.str("start_time").unwrap_or_default();
        let Some((h, m)) = clock(&start_time) else { continue };
        let st = at(h, m);
        let end_time = c.str("end_time").filter(|t| !t.is_empty());
        let z = match end_time.as_deref().and_then(clock) {
            Some((h2, m2)) => at(h2, m2),
            None => st,
        };
        push(st.timestamp_millis(), vec![
            ("kind", s("class")),
            ("title", Some(cap(c.str("name")))),
            ("sub", c.str("location").map(Value::String)),
            ("end", end_time.map(|_| Value::String(lux::hhmm(&z)))),
            ("state", s(if z.timestamp_millis() < now_ms { "done" } else { "next" })),
        ]);
    }
    // Doses: each time on the list is a slot; the log the reminder made (or a "took it") is matched to its nearest slot.
    for m in &meds {
        let created = ms_of(m, "created_at").map(|x| x as f64).unwrap_or(f64::NAN);
        let mut slots: Vec<i64> = m.strings("times").iter().filter_map(|t| clock(t)).map(|(h, mi)| at(h, mi).timestamp_millis()).filter(|s| *s as f64 >= created - 60_000.0).collect();
        slots.sort();
        let mut taken: HashMap<usize, &Row> = HashMap::new();
        for l in logs.iter().filter(|x| x.int("medication_id") == m.int("id")) {
            let t = ms_of(l, "scheduled_for").unwrap_or(0);
            let (mut best, mut gap): (i64, i64) = (-1, 6 * 3_600_000);
            for (i, s) in slots.iter().enumerate() {
                let g = (s - t).abs();
                if !taken.contains_key(&i) && g <= gap {
                    best = i as i64;
                    gap = g;
                }
            }
            if best >= 0 {
                taken.insert(best as usize, l);
            }
        }
        let title = cap(m.str("name"));
        let sub = m.str("dose").map(Value::String);
        for (i, ms) in slots.iter().copied().enumerate() {
            let l = taken.get(&i);
            let status = l.and_then(|l| l.str("status"));
            let base = |state: &str, note: Option<Value>| vec![("kind", s("dose")), ("title", Some(title.clone())), ("sub", sub.clone()), ("state", s(state)), ("note", note)];
            match (l, status.as_deref()) {
                (Some(_), Some("taken")) => push(ms, base("done", s("Taken"))),
                (Some(_), Some("skipped")) => push(ms, base("done", s("Skipped"))),
                (Some(l), _) => {
                    let id = l.int("id");
                    let mut it = base("passed", s("Waiting on you"));
                    it.push(("actions", Some(actions(&[("Taken", format!("med:taken:{id}")), ("Skip", format!("med:skip:{id}"))]))));
                    push(ms, it);
                }
                (None, _) => push(ms, base(if ms < now_ms { "passed" } else { "next" }, if ms < now_ms { s("Not marked") } else { None })),
            }
        }
    }
    for t in &trip_items {
        let Some(st) = ms_of(t, "at") else { continue };
        push(st, vec![
            ("kind", s("trip")),
            ("title", Some(cap(t.str("title")))),
            ("sub", Some(cap(t.str("destination")))),
            ("state", s(if t.flag("done") || st < now_ms { "done" } else { "next" })),
        ]);
    }
    items.sort_by_key(|(ms, _)| *ms);

    let all_day: Vec<Value> = trips
        .iter()
        .map(|t| {
            let first = t.str("starts_on").and_then(|s| NaiveDate::parse_from_str(&s, "%Y-%m-%d").ok());
            let last = t.str("ends_on").filter(|s| !s.is_empty()).and_then(|s| NaiveDate::parse_from_str(&s, "%Y-%m-%d").ok());
            let n = first.map(|f| lux::day_diff(day.date_naive(), f) + 1).unwrap_or(0);
            let total = match (last, first) {
                (Some(l), Some(f)) => Some(lux::day_diff(l, f) + 1),
                _ => None,
            };
            let sub = if n == 1 {
                "You set off".to_string()
            } else if total.is_some_and(|t| t != 0 && n == t) {
                "The last day".to_string()
            } else if let Some(t) = total.filter(|t| *t != 0) {
                format!("Day {n} of {t}")
            } else {
                format!("Day {n}")
            };
            let dest = match cap(t.str("destination")) {
                Value::String(s) => s,
                _ => "null".into(),
            };
            json!({ "title": format!("{dest} trip"), "sub": sub })
        })
        .collect();
    let done = items.iter().filter(|(_, i)| i.get("state").and_then(Value::as_str) != Some("next")).count();
    let total = items.len();
    let label = match offset {
        0 => "Today".to_string(),
        -1 => "Yesterday".to_string(),
        1 => "Tomorrow".to_string(),
        _ => lux::long_day(&day),
    };
    Ok(Value::Object(obj! {
        "date" => date,
        "offset" => offset,
        "items" => Value::Array(items.into_iter().map(|(_, m)| Value::Object(m)).collect()),
        "allDay" => Value::Array(all_day),
        "label" => label,
        "long" => lux::long_day(&day),
        "now" => iso(&now),
        "nowTime" => lux::hhmm(&local),
        "counts" => json!({ "done": done, "left": total - done }),
    }))
}

/* ---------- the cycle calendar ---------- */

/// `Object.keys(u.prefs.cycle ?? {}).length`
fn cycle_pref_keys(u: &User) -> usize {
    match u.prefs.get("cycle") {
        Some(Value::Object(m)) => m.len(),
        Some(Value::Array(a)) => a.len(),
        Some(Value::String(s)) => js_len(s),
        _ => 0,
    }
}

fn month_start(d: NaiveDate) -> NaiveDate {
    d.with_day(1).unwrap_or(d)
}
fn add_months(d: NaiveDate, n: i32) -> NaiveDate {
    let total = d.year() * 12 + d.month0() as i32 + n;
    NaiveDate::from_ymd_opt(total.div_euclid(12), total.rem_euclid(12) as u32 + 1, 1).unwrap_or(d)
}
fn month_end(first: NaiveDate) -> NaiveDate {
    add_months(first, 1).pred_opt().unwrap_or(first)
}
fn ymd(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}
fn parse_day(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()
}

/// One month of the cycle, only for someone who tracks it (a period logged, or cycle settings chosen).
/// Logged days come from what they told lifeline. Predictions are only the module's own: the next period (from its
/// start, for the usual period length) and the fertile window it works out, both left off when the period is late,
/// the same as everywhere else the cycle is described.
pub async fn cycle_month(db: &Db, u: &User, month: Option<&str>, now: DateTime<Utc>) -> Result<Value> {
    let rows = cycle_rows(db, u.id).await?;
    if rows.is_empty() && cycle_pref_keys(u) == 0 {
        return Ok(json!({ "shown": false }));
    }
    let today = local_day(now, &u.tz);
    let base = match month {
        Some(m) => parse_day(&format!("{m}-01")),
        None => parse_day(&today),
    }
    .ok_or_else(|| anyhow!("Invalid DateTime"))?;
    let first = month_start(base);
    let last = month_end(first);
    let pic = cycle_picture(&rows, &cycle_prefs(u), &today);
    let today_d = parse_day(&today);

    let mut period: HashSet<String> = HashSet::new();
    for (i, r) in rows.iter().enumerate() {
        let Some(s) = parse_day(&r.started_on) else { continue };
        let ended = r.ended_on.as_deref().filter(|e| !e.is_empty());
        // An open period runs for the usual length, and never past today.
        let mut e = match ended {
            Some(e) => match parse_day(e) {
                Some(e) => e,
                None => continue,
            },
            None => s + Duration::days(pic.period_length - 1),
        };
        if ended.is_none()
            && i == rows.len() - 1
            && let Some(t) = today_d.filter(|t| e > *t)
        {
            e = t;
        }
        if e < first || s > last {
            continue;
        }
        let mut d = s;
        while d <= e {
            period.insert(ymd(d));
            d += Duration::days(1);
        }
    }
    let mut predicted: HashSet<String> = HashSet::new();
    let mut fertile: HashSet<String> = HashSet::new();
    if pic.tracking
        && pic.late_by == 0
        && let Some(ns) = pic.next_start.as_deref().and_then(parse_day)
    {
        {
            let mut d = ns;
            for _ in 0..pic.period_length.max(0) {
                if !period.contains(&ymd(d)) {
                    predicted.insert(ymd(d));
                }
                d += Duration::days(1);
            }
            if let (Some(fs), Some(fe)) = (pic.fertile_start.as_deref().and_then(parse_day), pic.fertile_end.as_deref().and_then(parse_day)) {
                let mut d = fs;
                while d <= fe {
                    fertile.insert(ymd(d));
                    d += Duration::days(1);
                }
            }
        }
    }
    let logs = db
        .query("SELECT to_char(day,'YYYY-MM-DD') AS day, kind, value FROM cycle_logs WHERE user_id=$1 AND day >= $2::date AND day <= $3::date ORDER BY day, id", [P::from(u.id), P::from(ymd(first)), P::from(ymd(last))])
        .await?;
    let mut notes: HashMap<String, i64> = HashMap::new();
    for l in &logs {
        *notes.entry(l.string("day")).or_insert(0) += 1;
    }
    let mut days = Vec::new();
    let mut d = first;
    while d <= last {
        let k = ymd(d);
        days.push(json!({
            "date": k, "day": d.day(), "period": period.contains(&k), "predicted": predicted.contains(&k),
            "fertile": fertile.contains(&k) && !period.contains(&k), "today": k == today, "notes": notes.get(&k).copied().unwrap_or(0),
        }));
        d += Duration::days(1);
    }
    let picture = if pic.tracking {
        json!({ "day": pic.day, "length": pic.length, "periodLength": pic.period_length, "nextStart": pic.next_start, "fertileStart": pic.fertile_start, "fertileEnd": pic.fertile_end, "inPeriod": pic.in_period, "lateBy": pic.late_by, "irregular": pic.irregular })
    } else {
        Value::Null
    };
    Ok(json!({
        "shown": true, "tracking": pic.tracking, "month": first.format("%Y-%m").to_string(), "label": first.format("%B %Y").to_string(),
        "prev": add_months(first, -1).format("%Y-%m").to_string(), "next": add_months(first, 1).format("%Y-%m").to_string(), "today": today,
        "lead": first.weekday().num_days_from_monday(), "days": days, "logs": logs.iter().map(Row::to_json).collect::<Vec<_>>(),
        "picture": picture,
    }))
}

/* ---------- the emergency card ---------- */

/// The card's text, exactly as "show my emergency card" draws it (src/modules/features/safety/card.rs), or null
/// when there isn't one. Read through the action itself so the page and the chat never disagree.
pub async fn emergency_card(db: &Db, u: &User, now: DateTime<Utc>) -> Result<Value> {
    let Some(show) = get_action("emergency.card_show") else { return Ok(json!({ "card": null })) };
    let ctx = Ctx::new(db.clone(), u.clone(), now).with_source("[web] emergency card");
    let r = (show.run)(json!({}), ctx).await?;
    let card = js_re!(r"```\n([\s\S]*?)\n```").exec(&r.reply).map(|m| m.str(1).to_string());
    Ok(json!({ "card": card }))
}

/* ---------- routes ---------- */

fn fresh(r: Response) -> Response {
    header(r, "cache-control", "no-store, private")
}

/// GET /api/day
pub async fn day_route(State(st): State<AppState>, Extension(u): Extension<User>, RawQuery(q): RawQuery) -> Res {
    let now = Utc::now();
    let today = local_day(now, &u.tz);
    let date = query(q.as_deref(), "date").unwrap_or_else(|| today.clone());
    let d = if js_re!(r"^\d{4}-\d{2}-\d{2}$").test(&date) { parse_day(&date) } else { None };
    let Some(d) = d else { return Ok(refuse(400, "date", "I couldn't read that day. Try going back to today.")) };
    if let Some(t) = parse_day(&today)
        && lux::day_diff(d, t).abs() > DAY_REACH
    {
        return Ok(refuse(400, "range", "That's further than a year away. Try a day closer to today."));
    }
    Ok(fresh(json_ok(&day_plan(&st.db, &u, &date, now).await?)))
}

/// GET /api/cycle
pub async fn cycle_route(State(st): State<AppState>, Extension(u): Extension<User>, RawQuery(q): RawQuery) -> Res {
    let now = Utc::now();
    let month = query(q.as_deref(), "month");
    if let Some(m) = &month {
        let d = if js_re!(r"^\d{4}-\d{2}$").test(m) { parse_day(&format!("{m}-01")) } else { None };
        let Some(d) = d else { return Ok(refuse(400, "month", "I couldn't read that month. Try going back to this one.")) };
        if let Some(here) = parse_day(&local_day(now, &u.tz)).map(month_start) {
            let months = (d.year() - here.year()) as i64 * 12 + d.month() as i64 - here.month() as i64;
            if months.abs() > MONTH_REACH {
                return Ok(refuse(400, "range", "That month is too far away. Try one within two years."));
            }
        }
    }
    Ok(fresh(json_ok(&cycle_month(&st.db, &u, month.as_deref(), now).await?)))
}

/// GET /api/emergency
pub async fn emergency_route(State(st): State<AppState>, Extension(u): Extension<User>) -> Res {
    Ok(fresh(json_ok(&emergency_card(&st.db, &u, Utc::now()).await?)))
}

/// GET /api/safety: what's set up, and a check-in if one is running. Counts and states only.
pub async fn safety_route(State(st): State<AppState>, Extension(u): Extension<User>) -> Res {
    let db = &st.db;
    let id = [P::from(u.id)];
    let n = |sql: &'static str| async move { db.one(sql, [P::from(u.id)]).await.ok().flatten().map(|r| js_number(&r.string("n"))).unwrap_or(0.0) };
    let checkin = db.one("SELECT due_at, about FROM safety_checkins WHERE user_id=$1 AND status='active' ORDER BY due_at LIMIT 1", &id).await.ok().flatten();
    let legacy = db.one("SELECT status FROM safety_legacy WHERE user_id=$1", &id).await.ok().flatten();
    let checkin = checkin.map(|c| json!({ "due_at": c.get("due_at").to_json(), "about": c.get("about").to_json() })).unwrap_or(Value::Null);
    let contacts = n("SELECT count(*)::text AS n FROM safety_contacts WHERE user_id=$1 AND status='confirmed'").await;
    let waiting = n("SELECT count(*)::text AS n FROM safety_contacts WHERE user_id=$1 AND status IN ('pending','asked')").await;
    let card = n("SELECT count(*)::text AS n FROM safety_ice WHERE user_id=$1").await > 0.0;
    let incidents = n("SELECT count(*)::text AS n FROM safety_incidents WHERE user_id=$1").await;
    let legacy = legacy.and_then(|l| l.str("status")).unwrap_or_else(|| "off".into());
    Ok(fresh(json_ok(&Value::Object(obj! {
        "checkin" => checkin,
        "contacts" => num(contacts),
        "waiting" => num(waiting),
        "card" => card,
        "incidents" => num(incidents),
        "legacy" => legacy,
    }))))
}

/// GET /api/you: what Pip carries, days kept, and what's remembered.
pub async fn you_route(State(st): State<AppState>, Extension(u): Extension<User>) -> Res {
    let days = kept_days(&st.db, u.id).await?;
    let has = carried(&u.prefs);
    let next = things().iter().find(|t| !has.iter().any(|x| x.key == t.key));
    let mem = st.db.one("SELECT count(*)::text AS n FROM memories WHERE user_id=$1", [P::from(u.id)]).await.ok().flatten().map(|r| js_number(&r.string("n"))).unwrap_or(0.0);
    Ok(fresh(json_ok(&json!({
        "days": days,
        "things": has.iter().map(|t| json!({ "key": t.key, "name": t.name })).collect::<Vec<_>>(),
        "next": next.map(|t| json!({ "name": t.name, "at": t.at })),
        "memories": num(mem),
        "keepDays": 180,
    }))))
}

pub mod lux;
