//! Port of `lifeline-ts/src/core/dashboard.ts` (279 lines of TypeScript).
//!
//! The dashboard: what matters right now, drawn as a picture that sits at the top of /menu and keeps itself current.
//! Only real things go on it: what's left today with times, doses, this week's money, what's coming (a trip, a
//! birthday, a renewal, a document running out), and anything waiting on a yes. Empty sections are left off, so a
//! quiet day looks quiet rather than padded.
//!
//! Each section of the menu (Today, Money, Health, Lists, Trips) has its own picture built the same way.
#![allow(unused_imports)]

use crate::base::cards::{esc, latin, pip_art, plate, plate_card, render_png, C};
use crate::base::money::money;
use crate::base::pipthings::{carried, kept_days, next_thing, things, things_art};
use crate::base::time::in_quiet_hours;
use crate::prelude::*;
use crate::web::server::jsv::js_string;
use crate::web::views::lux;
use futures::future::{FutureExt, Shared};
use indexmap::IndexMap;
use sha1::{Digest, Sha1};
use std::sync::{LazyLock, Mutex};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DashRow { #[serde(skip_serializing_if = "Option::is_none")] pub time: Option<String>, pub text: String, #[serde(skip_serializing_if = "Option::is_none")] pub plate: Option<String> }
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Tile { pub label: String, pub value: String, #[serde(skip_serializing_if = "Option::is_none")] pub note: Option<String>, pub plate: String }
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Dash {
    pub greeting: String, pub date: String, pub updated: String, pub today: Vec<DashRow>, pub later: Vec<DashRow>, pub tiles: Vec<Tile>,
    pub pose: String, pub quiet: bool, #[serde(skip_serializing_if = "Option::is_none")] pub things: Option<Vec<String>>,
}
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Section {
    pub title: String, #[serde(skip_serializing_if = "Option::is_none")] pub subtitle: Option<String>, pub plate: String, pub pose: String,
    pub rows: Vec<(String, String)>, pub updated: String, #[serde(skip_serializing_if = "Option::is_none")] pub things: Option<Vec<String>>,
}

fn cap(s: &str) -> String {
    cap_first(s)
}
fn first(u: &User) -> Option<String> {
    u.name.as_deref().filter(|n| !n.is_empty()).map(|n| n.split(' ').next().unwrap_or("").to_string())
}
fn greet(h: u32) -> &'static str {
    if h < 5 {
        "Still up"
    } else if h < 12 {
        "Good morning"
    } else if h < 17 {
        "Good afternoon"
    } else {
        "Good evening"
    }
}
/// A query that may touch a feature's table: if the table isn't there, it's simply empty.
async fn maybe<T>(p: impl std::future::Future<Output = Result<T>>, empty: T) -> T {
    p.await.unwrap_or(empty)
}
fn in_days(n: i64) -> String {
    if n <= 0 {
        "today".into()
    } else if n == 1 {
        "tomorrow".into()
    } else if n < 14 {
        format!("in {n} days")
    } else if n < 60 {
        format!("in {} weeks", js_num_str(js_round(n as f64 / 7.0)))
    } else {
        format!("in {} months", js_num_str(js_round(n as f64 / 30.4)))
    }
}

fn iso_date(s: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()
}

/// luxon `set({ year })` (Feb 29 in another year rolls to Mar 1).
fn set_year(d: NaiveDate, y: i32) -> NaiveDate {
    d.with_year(y).unwrap_or_else(|| NaiveDate::from_ymd_opt(y, 3, 1).unwrap_or(d))
}
/// luxon `plus({ years: 1 })` (the day is clamped to the month).
fn plus_year(d: NaiveDate) -> NaiveDate {
    d.with_year(d.year() + 1).unwrap_or_else(|| NaiveDate::from_ymd_opt(d.year() + 1, d.month(), 28).unwrap_or(d))
}

struct TimedRow { at: i64, row: DashRow }

/// Everything the home dashboard shows, from live data.
pub async fn dashboard_facts(db: &Db, u: &User, now: DateTime<Utc>) -> Result<Dash> {
    let tz = lux::tz_of(&u.tz);
    let local = now.with_timezone(&tz);
    let day_start = lux::start_of_day(&local).with_timezone(&Utc);
    let day_end = lux::end_of_day(&local).with_timezone(&Utc);
    let today = local.format("%Y-%m-%d").to_string();
    let hhmm = |d: DateTime<Utc>| lux::hhmm(&d.with_timezone(&tz));
    let week_start = lux::start_of_week(&local).with_timezone(&Utc);
    let (events, rems, doses, classes, spend, trip, dates, subs, docs, pend, open) = futures::try_join!(
        db.query("SELECT title, starts_at AS at FROM events WHERE user_id=$1 AND NOT deleted AND starts_at > $2 AND starts_at <= $3 ORDER BY starts_at LIMIT 4", params![u.id, now, day_end]),
        db.query("SELECT text AS title, due_at AS at FROM reminders WHERE user_id=$1 AND NOT done AND NOT deleted AND due_at > $2 AND due_at <= $3 ORDER BY due_at LIMIT 4", params![u.id, now, day_end]),
        db.query(
            "SELECT m.name, m.times, (SELECT count(*) FROM medication_logs l WHERE l.medication_id=m.id AND l.status='taken' AND l.scheduled_for >= $2 AND l.scheduled_for < $3)::text AS taken FROM medications m WHERE m.user_id=$1 AND m.active",
            params![u.id, day_start, day_end]
        ),
        db.query("SELECT name, start_time FROM classes WHERE user_id=$1 AND active AND weekday=$2 ORDER BY start_time", params![u.id, lux::weekday0(&local)]),
        db.query("SELECT currency, category, sum(amount)::text AS total FROM spend WHERE user_id=$1 AND spent_at >= $2 GROUP BY currency, category ORDER BY sum(amount) DESC", params![u.id, week_start]),
        db.one("SELECT destination, to_char(starts_on,'YYYY-MM-DD') AS starts_on FROM trips WHERE user_id=$1 AND starts_on >= $2::date AND status <> 'cancelled' ORDER BY starts_on LIMIT 1", params![u.id, today.as_str()]),
        db.query("SELECT label, kind, to_char(on_date,'YYYY-MM-DD') AS on_date, yearly FROM dates WHERE user_id=$1", params![u.id]),
        async {
            Ok(maybe(db.query("SELECT name, to_char(next_on,'YYYY-MM-DD') AS next_on, amount::text, currency FROM money_subs WHERE user_id=$1 AND active AND next_on BETWEEN $2::date AND $2::date + 7 ORDER BY next_on LIMIT 2", params![u.id, today.as_str()]), Vec::new()).await)
        },
        async {
            Ok(maybe(db.query("SELECT name, to_char(expires_on,'YYYY-MM-DD') AS expires_on FROM money_docs WHERE user_id=$1 AND active AND expires_on BETWEEN $2::date AND $2::date + 60 ORDER BY expires_on LIMIT 1", params![u.id, today.as_str()]), Vec::new()).await)
        },
        db.one("SELECT count(*)::text AS n FROM pending_actions WHERE user_id=$1 AND resolved IS NULL AND expires_at > $2", params![u.id, now]),
        db.one("SELECT count(*)::text AS n FROM todos WHERE user_id=$1 AND NOT done", params![u.id]),
    )?;

    // Today, in order: what's booked, what's due, classes and doses still to come.
    let mut rows: Vec<TimedRow> = Vec::new();
    for e in &events {
        let at = e.time("at").unwrap_or_default();
        rows.push(TimedRow { at: at.timestamp_millis(), row: DashRow { time: Some(hhmm(at)), text: cap(&e.string("title")), plate: Some("event".into()) } });
    }
    for r in &rems {
        let at = r.time("at").unwrap_or_default();
        rows.push(TimedRow { at: at.timestamp_millis(), row: DashRow { time: Some(hhmm(at)), text: cap(&r.string("title")), plate: Some("rem".into()) } });
    }
    let on_today = |t: &str| lux::parse_hh_mm(t).map(|(h, m)| lux::at_local(tz, local.date_naive().and_hms_opt(h, m, 0).unwrap_or_default(), now));
    for c in &classes {
        let st = c.string("start_time");
        if let Some(t) = on_today(&st).filter(|t| *t > local) {
            rows.push(TimedRow { at: t.timestamp_millis(), row: DashRow { time: Some(st.clone()), text: cap(&c.string("name")), plate: Some("class".into()) } });
        }
    }
    for m in &doses {
        for t in m.strings("times") {
            if let Some(d) = on_today(&t).filter(|d| *d > local) {
                rows.push(TimedRow { at: d.timestamp_millis(), row: DashRow { time: Some(t.clone()), text: cap(&m.string("name")), plate: Some("dose".into()) } });
            }
        }
    }
    rows.sort_by_key(|r| r.at);
    // Room left on the card: the next few days, so a light day still shows what's ahead.
    let room = 5usize.saturating_sub(rows.len());
    let later: Vec<DashRow> = if room > 0 {
        let until = lux::end_of_day(&lux::plus_days(&local, 6)).with_timezone(&Utc);
        db.query(
            "(SELECT title, starts_at AS at, 'event' AS kind FROM events WHERE user_id=$1 AND NOT deleted AND starts_at > $2 AND starts_at <= $3)\n     UNION ALL (SELECT text AS title, due_at AS at, 'rem' AS kind FROM reminders WHERE user_id=$1 AND NOT done AND NOT deleted AND due_at > $2 AND due_at <= $3)\n     ORDER BY at LIMIT $4",
            params![u.id, day_end, until, room.min(3)],
        )
        .await?
        .iter()
        .map(|r| DashRow {
            time: Some(r.time("at").unwrap_or_default().with_timezone(&tz).format("%a %H:%M").to_string()),
            text: cap(&r.string("title")),
            plate: Some(r.string("kind")),
        })
        .collect()
    } else {
        Vec::new()
    };

    let mut tiles: Vec<Tile> = Vec::new();
    let doses_due: usize = doses.iter().map(|m| m.strings("times").len()).sum();
    let doses_taken: f64 = doses.iter().map(|m| js_number(&m.string("taken"))).sum();
    if doses_due > 0 {
        tiles.push(Tile { label: "Doses today".into(), value: format!("{} of {doses_due} taken", js_num_str(doses_taken)), note: None, plate: "dose".into() });
    }
    if let Some(s0) = spend.first() {
        let cur = s0.string("currency");
        let total: f64 = spend.iter().filter(|s| s.string("currency") == cur).map(|s| js_number(&s.string("total"))).sum();
        let cat = s0.string("category");
        tiles.push(Tile {
            label: "This week".into(),
            value: format!("{} spent", money(total, &cur)),
            note: (!cat.is_empty() && cat != "other").then(|| format!("Most on {cat}")),
            plate: "money".into(),
        });
    }
    struct Coming { days: i64, text: String, plate: &'static str }
    let mut coming: Vec<Coming> = Vec::new();
    let today_d = local.date_naive();
    if let Some(t) = &trip
        && let Some(d) = iso_date(&t.string("starts_on"))
    {
        let n = lux::day_diff(d, today_d);
        coming.push(Coming { days: n, text: format!("{} {}", cap(&t.string("destination")), in_days(n)), plate: "trip" });
    }
    for d in &dates {
        let Some(mut on) = iso_date(&d.string("on_date")) else { continue };
        if d.flag("yearly") {
            on = set_year(on, local.year());
            if on < today_d {
                on = plus_year(on);
            }
        }
        let n = lux::day_diff(on, today_d);
        if (0..=30).contains(&n) {
            coming.push(Coming { days: n, text: format!("{} {}", cap(&d.string("label")), in_days(n)), plate: "rem" });
        }
    }
    for s in &subs {
        if let Some(d) = iso_date(&s.string("next_on")) {
            let n = lux::day_diff(d, today_d);
            coming.push(Coming { days: n, text: format!("{} renews {}", cap(&s.string("name")), in_days(n)), plate: "money" });
        }
    }
    for d in &docs {
        if let Some(e) = iso_date(&d.string("expires_on")) {
            let n = lux::day_diff(e, today_d);
            coming.push(Coming { days: n, text: format!("{} expires {}", cap(&d.string("name")), in_days(n)), plate: "hack" });
        }
    }
    coming.sort_by_key(|c| c.days);
    if let Some(c0) = coming.first() {
        tiles.push(Tile { label: "Coming up".into(), value: c0.text.clone(), note: coming.get(1).map(|c| c.text.clone()), plate: c0.plate.into() });
    }
    let p = pend.and_then(|r| r.str("n")).map(|n| js_number(&n)).unwrap_or(0.0) as i64;
    let o = open.and_then(|r| r.str("n")).map(|n| js_number(&n)).unwrap_or(0.0) as i64;
    if p != 0 {
        tiles.push(Tile { label: "Waiting on you".into(), value: format!("{p} to answer"), note: (o != 0).then(|| format!("{o} open on your lists")), plate: "rem".into() });
    } else if o != 0 {
        tiles.push(Tile { label: "Your lists".into(), value: format!("{o} open"), note: None, plate: "list".into() });
    }

    let quiet = in_quiet_hours(now, &u.tz, u.quiet_start, u.quiet_end);
    let hour = local.hour();
    tiles.truncate(3);
    Ok(Dash {
        greeting: format!("{}{}.", greet(hour), first(u).filter(|f| !f.is_empty()).map(|f| format!(", {f}")).unwrap_or_default()),
        date: lux::long_day(&local),
        updated: lux::hhmm(&local),
        today: rows.into_iter().take(5).map(|r| r.row).collect(),
        later,
        tiles,
        pose: if quiet {
            "asleep"
        } else if p != 0 {
            "waiting"
        } else if hour < 12 {
            "hello"
        } else if hour < 18 {
            "ontoit"
        } else {
            "later"
        }
        .into(),
        quiet,
        things: Some(carried(&u.prefs).iter().map(|t| t.key.to_string()).collect()),
    })
}

/// A fingerprint of what the dashboard says (not the minute it was drawn): when it changes, the picture is redrawn.
pub fn dash_signature(d: &Dash) -> String {
    let mut c = d.clone();
    c.updated = String::new();
    c.greeting = String::new();
    let s = serde_json::to_string(&c).unwrap_or_default();
    hex::encode(Sha1::digest(s.as_bytes()))[..16].to_string()
}

const DW: u32 = 1200;
const DH: u32 = 760;

fn n(x: f64) -> String {
    js_num_str(x)
}

/// The home dashboard as SVG: a header, today's timeline on the left, up to three tiles on the right.
pub fn dashboard_svg(d: &Dash) -> String {
    let line = |r: &DashRow, y: i64, wide: bool| {
        format!(
            "<rect x=\"96\" y=\"{}\" width=\"10\" height=\"40\" rx=\"3\" fill=\"{}\" stroke=\"{}\" stroke-width=\"2\"/>\n      <text x=\"124\" y=\"{y}\" font-size=\"{}\" font-family=\"Libre Caslon Display\">{}</text>\n      <text x=\"{}\" y=\"{y}\" font-size=\"31\">{}</text>",
            y - 30,
            plate(r.plate.as_deref().unwrap_or("event")),
            C.ink,
            if wide { 26 } else { 30 },
            esc(r.time.as_deref().unwrap_or("")),
            if wide { 268 } else { 228 },
            esc(&latin(&r.text, if wide { 23 } else { 26 }))
        )
    };
    let mut y: i64 = 330;
    let mut parts: Vec<String> = Vec::new();
    if !d.today.is_empty() {
        for r in &d.today {
            parts.push(line(r, y, false));
            y += 62;
        }
    } else {
        parts.push(format!("<text x=\"96\" y=\"{}\" font-size=\"32\" font-style=\"italic\" fill=\"{}\">Nothing else booked today.</text>", y + 6, C.ink2));
        y += 70;
    }
    if !d.later.is_empty() {
        parts.push(format!("<text x=\"96\" y=\"{}\" font-size=\"26\" font-style=\"italic\" fill=\"{}\">Later this week</text>", y + 4, C.ink2));
        y += 52;
        for r in &d.later {
            if y > 690 {
                break;
            }
            parts.push(line(r, y, true));
            y += 60;
        }
    }
    let rows = parts.join("\n");
    let tiles = d
        .tiles
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let (y, x, w, h) = (236.0 + i as f64 * 168.0, 772.0, 372.0, 140.0);
            format!(
                "{}\n    <text x=\"{}\" y=\"{}\" font-size=\"25\" font-style=\"italic\" fill=\"{}\">{}</text>\n    <text x=\"{}\" y=\"{}\" font-size=\"{}\" font-family=\"Libre Caslon Display\">{}</text>\n    {}",
                plate_card(x, y, w, h, plate(&t.plate), 16.0),
                n(x + 24.0),
                n(y + 40.0),
                C.ink2,
                esc(&latin(&t.label, 22)),
                n(x + 24.0),
                n(y + 86.0),
                if js_len(&latin(&t.value, 30)) > 17 { 30 } else { 38 },
                esc(&latin(&t.value, 24)),
                match &t.note {
                    Some(note) if !note.is_empty() => format!("<text x=\"{}\" y=\"{}\" font-size=\"23\" fill=\"{}\">{}</text>", n(x + 24.0), n(y + 120.0), C.ink3, esc(&latin(note, 30))),
                    _ => String::new(),
                }
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let carried_things: Vec<_> = things().iter().filter(|t| d.things.as_ref().is_some_and(|k| k.iter().any(|x| x == t.key))).cloned().collect();
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{DW}\" height=\"{DH}\" viewBox=\"0 0 {DW} {DH}\">\n  <rect width=\"{DW}\" height=\"{DH}\" fill=\"{}\"/>\n  <g font-family=\"EB Garamond\" fill=\"{}\">\n    <text x=\"56\" y=\"62\" font-size=\"30\" font-family=\"Libre Caslon Display\">lifeline</text>\n    <text x=\"178\" y=\"62\" font-size=\"26\" font-style=\"italic\" fill=\"{}\">· dashboard</text>\n    <text x=\"{}\" y=\"62\" font-size=\"24\" font-style=\"italic\" fill=\"{}\" text-anchor=\"end\">updated {}</text>\n    <line x1=\"56\" y1=\"86\" x2=\"{}\" y2=\"86\" stroke=\"{}\" stroke-width=\"2\"/>\n    <text x=\"56\" y=\"160\" font-size=\"{}\" font-family=\"Libre Caslon Display\">{}</text>\n    <text x=\"58\" y=\"206\" font-size=\"32\" font-style=\"italic\" fill=\"{}\">{}</text>\n    {}\n    {}\n    {}\n    <text x=\"96\" y=\"282\" font-size=\"26\" font-style=\"italic\" fill=\"{}\">Still to come today</text>\n    {rows}\n    {}\n  </g>\n</svg>",
        C.paper,
        C.ink,
        C.ink3,
        DW - 56,
        C.ink3,
        esc(&d.updated),
        DW - 56,
        C.line,
        if js_len(&latin(&d.greeting, 40)) > 24 { 54 } else { 64 },
        esc(&latin(&d.greeting, 34)),
        C.ink2,
        esc(&latin(&d.date, 40)),
        pip_art(&d.pose, (DW - 216) as f64, 100.0, 160.0),
        things_art(&carried_things, (DW - 216) as f64, 100.0, 160.0),
        plate_card(56.0, 236.0, 680.0, 470.0, plate("event"), 18.0),
        C.ink2,
        if !d.tiles.is_empty() {
            tiles
        } else {
            format!("<text x=\"790\" y=\"300\" font-size=\"28\" font-style=\"italic\" fill=\"{}\">Tell me something to keep,</text><text x=\"790\" y=\"340\" font-size=\"28\" font-style=\"italic\" fill=\"{}\">and it shows up here.</text>", C.ink3, C.ink3)
        }
    )
}

/// A section's picture: its title and a few real rows (label and value), with Pip.
pub fn section_svg(s: &Section) -> String {
    let rows = &s.rows[..s.rows.len().min(6)];
    let body = if !rows.is_empty() {
        rows.iter()
            .enumerate()
            .map(|(i, (k, v))| {
                let y = 326 + i as i64 * 64;
                format!(
                    "<text x=\"96\" y=\"{y}\" font-size=\"30\">{}</text>\n      <text x=\"704\" y=\"{y}\" font-size=\"30\" font-family=\"Libre Caslon Display\" text-anchor=\"end\">{}</text>\n      {}",
                    esc(&latin(k, 30)),
                    esc(&latin(v, 22)),
                    if i < rows.len() - 1 { format!("<line x1=\"96\" y1=\"{}\" x2=\"704\" y2=\"{}\" stroke=\"{}\" stroke-width=\"1.5\"/>", y + 24, y + 24, C.line) } else { String::new() }
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        format!("<text x=\"96\" y=\"320\" font-size=\"30\" font-style=\"italic\" fill=\"{}\">Nothing here yet.</text>", C.ink2)
    };
    let carried_things: Vec<_> = things().iter().filter(|t| s.things.as_ref().is_some_and(|k| k.iter().any(|x| x == t.key))).cloned().collect();
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{DW}\" height=\"{DH}\" viewBox=\"0 0 {DW} {DH}\">\n  <rect width=\"{DW}\" height=\"{DH}\" fill=\"{}\"/>\n  <g font-family=\"EB Garamond\" fill=\"{}\">\n    <text x=\"56\" y=\"62\" font-size=\"30\" font-family=\"Libre Caslon Display\">lifeline</text>\n    <text x=\"178\" y=\"62\" font-size=\"26\" font-style=\"italic\" fill=\"{}\">· {}</text>\n    <text x=\"{}\" y=\"62\" font-size=\"24\" font-style=\"italic\" fill=\"{}\" text-anchor=\"end\">updated {}</text>\n    <line x1=\"56\" y1=\"86\" x2=\"{}\" y2=\"86\" stroke=\"{}\" stroke-width=\"2\"/>\n    {}\n    <text x=\"96\" y=\"206\" font-size=\"58\" font-family=\"Libre Caslon Display\">{}</text>\n    {}\n    {body}\n    {}\n    {}\n  </g>\n</svg>",
        C.paper,
        C.ink,
        C.ink3,
        esc(&latin(&s.title.to_lowercase(), 24)),
        DW - 56,
        C.ink3,
        esc(&s.updated),
        DW - 56,
        C.line,
        plate_card(56.0, 130.0, 690.0, 576.0, plate(&s.plate), 18.0),
        esc(&latin(&s.title, 22)),
        match &s.subtitle {
            Some(st) if !st.is_empty() => format!("<text x=\"98\" y=\"246\" font-size=\"28\" font-style=\"italic\" fill=\"{}\">{}</text>", C.ink2, esc(&latin(st, 40))),
            _ => String::new(),
        },
        pip_art(&s.pose, 800.0, 210.0, 340.0),
        things_art(&carried_things, 800.0, 210.0, 340.0)
    )
}

/* Pictures are drawn once per what they say (to the minute): moving back and forth in the menu reuses them.
   The TypeScript kept the last 300 for good; a picture says the minute it was drawn, so one unseen for ten minutes
   won't be asked for again, and 32 covers several people paging the menu at once. A miss redraws the same bytes. */
type Drawing = Shared<BoxFuture<'static, std::result::Result<Arc<Vec<u8>>, String>>>;
static DRAWN: LazyLock<Mutex<IndexMap<String, (std::time::Instant, Drawing)>>> = LazyLock::new(|| Mutex::new(IndexMap::new()));
const DRAWN_MAX: usize = 32;
const DRAWN_FOR: std::time::Duration = std::time::Duration::from_secs(600);

async fn memo(svg: String) -> Result<Vec<u8>> {
    let key = hex::encode(Sha1::digest(svg.as_bytes()));
    let fut = {
        let mut g = DRAWN.lock().unwrap_or_else(|e| e.into_inner());
        // least recently shown first
        while g.first().is_some_and(|(_, (at, _))| at.elapsed() > DRAWN_FOR) {
            g.shift_remove_index(0);
        }
        if let Some((_, hit)) = g.shift_remove(&key) {
            g.insert(key.clone(), (std::time::Instant::now(), hit.clone()));
            hit
        } else {
            let k = key.clone();
            let p: Drawing = async move {
                let r = render_png(&svg, DW).await.map(Arc::new).map_err(|e| format!("{e:#}"));
                if r.is_err() {
                    DRAWN.lock().unwrap_or_else(|e| e.into_inner()).shift_remove(&k);
                }
                r
            }
            .boxed()
            .shared();
            g.insert(key, (std::time::Instant::now(), p.clone()));
            if g.len() > DRAWN_MAX {
                g.shift_remove_index(0);
            }
            p
        }
    };
    fut.await.map(|b| (*b).clone()).map_err(|e| anyhow!(e))
}

/// PNG bytes (memoised by SVG).
pub async fn render_dashboard(d: &Dash) -> Result<Vec<u8>> { memo(dashboard_svg(d)).await }
pub async fn render_section(s: &Section) -> Result<Vec<u8>> { memo(section_svg(s)).await }

/* ---------------- each section's picture ---------------- */

const SECTION: [(&str, &str, &str, &str); 10] = [
    ("today", "Today", "event", "ontoit"),
    ("lists", "Your lists", "list", "noted"),
    ("health", "Body and mind", "dose", "noted"),
    ("money", "Money", "money", "noted"),
    ("trips", "Trips", "trip", "carrying"),
    ("play", "Play", "hack", "cheers"),
    ("settings", "Settings", "scout", "thinking"),
    ("safety", "Safety", "rem", "noted"),
    ("you", "You", "hack", "cheers"),
    ("everything", "Everything", "class", "hello"),
];

/// `SECTION_KINDS`
pub fn section_kinds() -> Vec<&'static str> {
    SECTION.iter().map(|s| s.0).collect()
}

fn count_of(r: Option<Row>) -> i64 {
    r.and_then(|r| r.str("n")).map(|n| js_number(&n)).unwrap_or(0.0) as i64
}

/// The real rows for one section's picture.
pub async fn section_facts(db: &Db, u: &User, kind: &str, now: DateTime<Utc>) -> Result<Option<Section>> {
    let Some(&(_, title, plate_key, pose)) = SECTION.iter().find(|s| s.0 == kind) else { return Ok(None) };
    let tz = lux::tz_of(&u.tz);
    let local = now.with_timezone(&tz);
    let updated = lux::hhmm(&local);
    let mut rows: Vec<(String, String)> = Vec::new();
    let mut subtitle: Option<String> = None;
    let today_iso = local.format("%Y-%m-%d").to_string();
    match kind {
        "today" => {
            let d = dashboard_facts(db, u, now).await?;
            let mut sub = lux::long_day(&local);
            for r in d.today.iter().chain(d.later.iter()) {
                rows.push((r.text.clone(), r.time.clone().unwrap_or_default()));
            }
            if rows.is_empty() {
                sub = format!("{sub}. Nothing else booked");
            }
            subtitle = Some(sub);
        }
        "lists" => {
            let r = db.query("SELECT list, count(*)::text AS n FROM todos WHERE user_id=$1 AND NOT done GROUP BY list ORDER BY count(*) DESC LIMIT 6", params![u.id]).await?;
            for x in &r {
                rows.push((cap(&x.string("list")), format!("{} open", x.string("n"))));
            }
            subtitle = Some(if r.is_empty() { "Nothing open" } else { "What's still open" }.into());
        }
        "health" => {
            let day = lux::start_of_day(&local).with_timezone(&Utc);
            let end = lux::end_of_day(&local).with_timezone(&Utc);
            let week = lux::plus_days(&local, -7).with_timezone(&Utc);
            let six = lux::plus_days(&local, -6).format("%Y-%m-%d").to_string();
            let (meds, sleep, habits) = futures::try_join!(
                db.query("SELECT m.name, m.times, (SELECT count(*) FROM medication_logs l WHERE l.medication_id=m.id AND l.status='taken' AND l.scheduled_for >= $2 AND l.scheduled_for < $3)::text AS taken FROM medications m WHERE m.user_id=$1 AND m.active ORDER BY m.name LIMIT 3", params![u.id, day, end]),
                db.one("SELECT AVG(value)::text AS a FROM measures WHERE user_id=$1 AND name='sleep' AND at >= $2", params![u.id, week]),
                db.query("SELECT h.name, (SELECT count(*) FROM habit_checkins c WHERE c.habit_id=h.id AND c.day >= $2::date)::text AS n, h.target_per_week AS target FROM habits h WHERE h.user_id=$1 AND h.active ORDER BY h.name LIMIT 3", params![u.id, six.as_str()]),
            )?;
            for m in &meds {
                rows.push((cap(&m.string("name")), format!("{} of {} today", m.string("taken"), m.strings("times").len())));
            }
            if let Some(a) = sleep.and_then(|r| r.str("a")).filter(|a| !a.is_empty()) {
                rows.push(("Sleep, this week".into(), format!("{} h a night", js_num_str(js_round(js_number(&a) * 10.0) / 10.0))));
            }
            for h in &habits {
                rows.push((cap(&h.string("name")), format!("{} of {} this week", h.string("n"), h.string("target"))));
            }
            let kept = kept_days(db, u.id).await?;
            if kept != 0 {
                let next = next_thing(kept);
                rows.push(("Days kept, all time".into(), match next {
                    Some(t) => format!("{kept}, {} to go", t.at - kept),
                    None => kept.to_string(),
                }));
            }
            subtitle = Some("Kept between us".into());
        }
        "money" => {
            let spend = db
                .query("SELECT currency, category, sum(amount)::text AS total FROM spend WHERE user_id=$1 AND spent_at >= $2 GROUP BY currency, category ORDER BY sum(amount) DESC LIMIT 4", params![u.id, lux::start_of_week(&local).with_timezone(&Utc)])
                .await?;
            for s in &spend {
                rows.push((cap(&s.string("category")), money(js_number(&s.string("total")), &s.string("currency"))));
            }
            let subs = maybe(db.query("SELECT name, to_char(next_on,'YYYY-MM-DD') AS next_on FROM money_subs WHERE user_id=$1 AND active AND next_on BETWEEN $2::date AND $2::date + 14 ORDER BY next_on LIMIT 2", params![u.id, today_iso.as_str()]), Vec::new()).await;
            for s in &subs {
                let n = iso_date(&s.string("next_on")).map(|d| lux::day_diff(d, local.date_naive())).unwrap_or(0);
                rows.push((format!("{} renews", cap(&s.string("name"))), in_days(n)));
            }
            subtitle = Some(if spend.is_empty() { "Nothing spent this week" } else { "This week, so far" }.into());
        }
        "trips" => {
            let t = db
                .query(
                    "SELECT t.id, t.destination, to_char(t.starts_on,'YYYY-MM-DD') AS starts_on, (SELECT count(*) FROM trip_items i WHERE i.trip_id=t.id AND i.done)::text AS done, (SELECT count(*) FROM trip_items i WHERE i.trip_id=t.id)::text AS total\n       FROM trips t WHERE t.user_id=$1 AND (t.starts_on IS NULL OR t.starts_on >= $2::date) AND t.status <> 'cancelled' ORDER BY t.starts_on NULLS LAST LIMIT 3",
                    params![u.id, today_iso.as_str()],
                )
                .await?;
            for x in &t {
                let dest = cap(&x.string("destination"));
                let when = match x.str("starts_on").and_then(|s| iso_date(&s)) {
                    Some(d) => in_days(lux::day_diff(d, local.date_naive())),
                    None => "no date yet".into(),
                };
                rows.push((dest.clone(), when));
                if js_number(&x.string("total")) != 0.0 {
                    rows.push((format!("  Packing for {dest}"), format!("{} of {}", x.string("done"), x.string("total"))));
                }
            }
            subtitle = Some(if t.is_empty() { "No trips planned" } else { "Where you're going" }.into());
        }
        "play" => {
            let mut s = obj! { "played" => 0i64, "right" => 0i64, "streak" => 0i64, "best" => 0i64 };
            if let Some(Value::Object(g)) = u.prefs.get("gameScore") {
                for (k, v) in g {
                    s.insert(k.clone(), v.clone());
                }
            }
            if truthy(&s["played"]) {
                rows.push(("Played".into(), js_string(&s["played"])));
                rows.push(("Right".into(), format!("{} of {}", js_string(&s["right"]), js_string(&s["played"]))));
                rows.push(("Best run".into(), js_string(&s["best"])));
            }
            subtitle = Some("A quick game".into());
        }
        "settings" => {
            let hh = |h: i64| format!("{:0>2}:00", h);
            rows.push(("Morning brief".into(), hh(u.digest_hour)));
            rows.push(("Quiet hours".into(), format!("{} to {}", hh(u.quiet_start), hh(u.quiet_end))));
            rows.push(("Calm mode".into(), if u.pref("calm") == &Value::Bool(true) { "on" } else { "off" }.into()));
            rows.push(("Voice replies".into(), match u.pref("voiceReplies") {
                Value::Null => "when you speak".into(),
                v => js_string(v),
            }));
            subtitle = Some("Tap to change".into());
        }
        "safety" => {
            let n = |sql: &'static str| async move { count_of(maybe(db.one(sql, params![u.id]), None).await) };
            let ck = maybe(db.one("SELECT due_at FROM safety_checkins WHERE user_id=$1 AND status='active' ORDER BY due_at LIMIT 1", params![u.id]), None).await;
            let contacts = n("SELECT count(*)::text AS n FROM safety_contacts WHERE user_id=$1 AND status='confirmed'").await;
            let card = n("SELECT count(*)::text AS n FROM safety_ice WHERE user_id=$1").await;
            let inc = n("SELECT count(*)::text AS n FROM safety_incidents WHERE user_id=$1").await;
            rows.push(("Check-in".into(), match &ck {
                Some(r) => format!("due {}", lux::hhmm(&r.time("due_at").unwrap_or_default().with_timezone(&tz))),
                None => "none running".into(),
            }));
            rows.push(("Safety contacts".into(), contacts.to_string()));
            rows.push(("Emergency card".into(), if card != 0 { "ready" } else { "not set up" }.into()));
            rows.push(("Incident log".into(), if inc != 0 { format!("{inc} kept") } else { "empty".into() }));
            subtitle = Some(if ck.is_some() { "Someone's looking out" } else { "Here when you need it" }.into());
        }
        "you" => {
            let days = kept_days(db, u.id).await?;
            let mem = count_of(maybe(db.one("SELECT count(*)::text AS n FROM memories WHERE user_id=$1", params![u.id]), None).await);
            let has = carried(&u.prefs);
            let next = things().iter().find(|t| !has.iter().any(|x| x.key == t.key));
            rows.push(("Days kept".into(), days.to_string()));
            rows.push(("Pip carries".into(), has.len().to_string()));
            if let Some(t) = next {
                rows.push(("Next for Pip".into(), format!("{}, at {}", js_re!(r"^an? ").replace(t.name, ""), t.at)));
            }
            rows.push(("Things I remember".into(), mem.to_string()));
            rows.push(("Chat history kept".into(), "180 days".into()));
            subtitle = Some("Yours to keep or delete".into());
        }
        "everything" => {
            subtitle = Some("In drawers, not a wall".into());
        }
        _ => {}
    }
    Ok(Some(Section {
        title: title.into(),
        subtitle,
        plate: plate_key.into(),
        pose: pose.into(),
        rows,
        updated,
        things: Some(carried(&u.prefs).iter().map(|t| t.key.to_string()).collect()),
    }))
}
