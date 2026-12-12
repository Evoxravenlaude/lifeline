//! Port of `lifeline-ts/src/modules/features/home/flights.ts` (171 lines of TypeScript).
//!
//! Flight status for trips, through AviationStack when AVIATIONSTACK_KEY is set (free plan: 100 requests
//! a month, live data only). "status of BA75 tomorrow" on request, and one automatic check a few hours
//! before each flight saved in a trip (trip_items of kind 'flight', read only). Frugal: every request is
//! counted, automatic checks stop at 80 a month so asking still works, and nothing is fetched twice a day.

use super::util::{cache_get, cache_put, day_diff, day_word, encode_uri_component, end_of_day, fmt_l, get_json, home_prefs, iso_date, js_string, js_to_number, local, ping_once, plus_days, set_home, start_of_day, tpl, users_in, Got, PingOpts};
use crate::base::plugins::{self, Card};
use crate::base::scheduler;
use crate::base::time::local_day;
use crate::prelude::*;
use std::sync::{LazyLock, Mutex};

fn key() -> String {
    std::env::var("AVIATIONSTACK_KEY").unwrap_or_default()
}

/// The API base; it moves to plain http when the plan asks for that and AVIATIONSTACK_ALLOW_HTTP allows it.
static BASE: LazyLock<Mutex<String>> = LazyLock::new(|| {
    let b = std::env::var("AVIATIONSTACK_BASE").unwrap_or_else(|_| "https://api.aviationstack.com/v1".into());
    Mutex::new(js_re!(r"\/$").replace(&b, ""))
});

fn base() -> String {
    BASE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

const MONTHLY: f64 = 100.0;
const AUTO_MAX: f64 = 80.0;

pub fn flight_code(s: &str) -> Option<String> {
    js_re!(r"\b([A-Z]{2}|[A-Z][0-9]|[0-9][A-Z])\s?([0-9]{1,4})\b").exec(s).map(|m| format!("{}{}", m.str(1), m.str(2)))
}

fn month_key(now: DateTime<Utc>) -> String {
    format!("aviationstack:{}", now.format("%Y-%m"))
}

async fn used(db: &Db, now: DateTime<Utc>) -> Result<f64> {
    let hit = cache_get(db, &month_key(now), 40 * 86_400_000, now).await?;
    Ok(match hit.as_ref().and_then(|h| h.get("n")) {
        None | Some(Value::Null) => 0.0,
        Some(n) => js_to_number(n),
    })
}

/// What a lookup found.
pub enum Lookup {
    Flights(Vec<Value>),
    Error(String),
}

/// Live flights for one flight number. None when the service can't be reached; an error when it said no.
pub async fn lookup(db: &Db, code: &str, now: DateTime<Utc>) -> Result<Option<Lookup>> {
    let month = month_key(now);
    let call = || async {
        let n = used(db, now).await?;
        cache_put(db, &month, &json!({ "n": num(n + 1.0) }), now).await?;
        let url = format!("{}/flights?access_key={}&flight_iata={}", base(), encode_uri_component(&key()), encode_uri_component(code));
        anyhow::Ok(get_json(&url, &[], 12_000).await)
    };
    let restricted = |r: &Option<Got>| r.as_ref().and_then(|r| r.data.get("error")).and_then(|e| e.get("code")).and_then(Value::as_str) == Some("https_access_restricted");
    let mut r = call().await?;
    // Some free plans only answer over plain http. The key would travel in the clear, so we don't fall back; say so instead.
    if restricted(&r) && std::env::var("AVIATIONSTACK_ALLOW_HTTP").ok().as_deref() != Some("true") {
        return Ok(Some(Lookup::Error("https_access_restricted".into())));
    }
    if restricted(&r) && base().starts_with("https://") {
        {
            let mut b = BASE.lock().unwrap_or_else(|e| e.into_inner());
            *b = js_re!(r"^https:").replace(&b, "http:");
        }
        r = call().await?;
    }
    let Some(r) = r else { return Ok(None) };
    if let Some(err) = r.data.get("error").filter(|e| truthy(e)) {
        let pick = [err.get("code"), err.get("type")].into_iter().flatten().find(|v| !v.is_null()).map(js_string).unwrap_or_else(|| "error".into());
        return Ok(Some(Lookup::Error(pick)));
    }
    if r.status >= 400 {
        return Ok(Some(Lookup::Error(r.status.to_string())));
    }
    Ok(Some(Lookup::Flights(r.data.get("data").and_then(Value::as_array).cloned().unwrap_or_default())))
}

/// AviationStack writes airport-local clock times with a +00:00 offset; read the clock part as local time at that airport.
fn clock(s: Option<&Value>) -> Option<String> {
    match s {
        Some(Value::String(s)) if js_len(s) >= 16 => Some(js_slice(s, 11, Some(16))),
        _ => None,
    }
}

/// `a ?? b` for JSON fields (missing and null both fall through).
fn either<'a>(a: Option<&'a Value>, b: Option<&'a Value>) -> Option<&'a Value> {
    a.filter(|v| !v.is_null()).or(b.filter(|v| !v.is_null()))
}

pub fn describe(f: &Value) -> String {
    let code = either(f.get("flight").and_then(|x| x.get("iata")), None).map(js_string).unwrap_or_else(|| "This flight".into());
    let airline = match f.get("airline").and_then(|a| a.get("name")).filter(|n| truthy(n)) {
        Some(n) => format!(" ({})", js_string(n)),
        None => String::new(),
    };
    let dep_airport = f.get("departure").and_then(|d| d.get("airport")).filter(|v| truthy(v));
    let arr_airport = f.get("arrival").and_then(|d| d.get("airport")).filter(|v| truthy(v));
    let route = match (dep_airport, arr_airport) {
        (Some(d), Some(a)) => format!(", {} to {}", js_string(d), js_string(a)),
        _ => String::new(),
    };
    let empty = json!({});
    let dep = either(f.get("departure"), None).unwrap_or(&empty);
    let arr = either(f.get("arrival"), None).unwrap_or(&empty);
    let delay = either(dep.get("delay"), None).map(js_to_number).unwrap_or(0.0);
    let s = either(f.get("flight_status"), None).map(js_string).unwrap_or_else(|| "scheduled".into());
    let state = match s.as_str() {
        "cancelled" => "cancelled. Check with the airline about rebooking".to_string(),
        "landed" => format!("landed{}", clock(either(arr.get("actual"), arr.get("estimated"))).map(|c| format!(" at {c} local time")).unwrap_or_default()),
        "active" => format!("in the air{}", clock(either(arr.get("estimated"), arr.get("scheduled"))).map(|c| format!(", due in at {c} local time")).unwrap_or_default()),
        "diverted" => "diverted. The airline will have the details".to_string(),
        "incident" => "showing an incident. Check with the airline".to_string(),
        _ => format!(
            "scheduled to leave at {} local time{}",
            clock(dep.get("scheduled")).unwrap_or_else(|| "?".into()),
            if delay >= 15.0 { format!(", about {} minutes late, now {}", js_num_str(delay), clock(dep.get("estimated")).unwrap_or_else(|| "later".into())) } else { ", on time so far".into() }
        ),
    };
    let gate = if s == "scheduled" || s == "active" {
        let parts = [
            dep.get("terminal").filter(|v| truthy(v)).map(|t| format!("Terminal {}", js_string(t))).unwrap_or_default(),
            dep.get("gate").filter(|v| truthy(v)).map(|g| format!("gate {}", js_string(g))).unwrap_or_default(),
        ];
        parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(", ")
    } else {
        String::new()
    };
    let tail = if gate.is_empty() { String::new() } else { format!(" {}.", cap_first(&gate)) };
    format!("{code}{airline}{route}: {state}.{tail}")
}

const NO_KEY: &str = "Flight status needs an AviationStack key on the server (AVIATIONSTACK_KEY; the free plan covers 100 checks a month). Until then, the airline's app or website has it.";

struct TripFlight {
    id: i64,
    title: String,
    at: DateTime<Utc>,
    code: Option<String>,
}

async fn trip_flights(db: &Db, user: &User, from: DateTime<Utc>, to: DateTime<Utc>) -> Result<Vec<TripFlight>> {
    let rows = db
        .query(
            "SELECT ti.id, ti.title, ti.at FROM trip_items ti JOIN trips t ON t.id=ti.trip_id WHERE t.user_id=$1 AND t.status<>'cancelled' AND ti.kind='flight' AND ti.at >= $2 AND ti.at < $3 ORDER BY ti.at",
            params![user.id, from, to],
        )
        .await?;
    Ok(rows
        .iter()
        .map(|r| {
            let title = tpl(r, "title");
            TripFlight { id: r.int("id"), code: flight_code(&title), title, at: r.time("at").unwrap_or_default() }
        })
        .collect())
}

fn status_action() -> Action {
    Action::new("flight.status", 1, r#"Live status of a flight by its number (like BA75 or KQ532) for today, tomorrow or yesterday: departure time, delay, gate, landed or cancelled. With no number, the person's next flight saved in a trip. Needs an AviationStack key on the server."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"flight":{"type":"string","maxLength":10},"day":{"type":"string","enum":["today","tomorrow","yesterday"]}}}"#)
        .run(|a, ctx| async move {
            let flight = a.get("flight").and_then(Value::as_str).map(str::to_string);
            let mut code = flight.as_deref().filter(|f| !f.is_empty()).map(|f| js_re!(r"\s+", "g").replace(&f.to_uppercase(), "")).unwrap_or_default();
            let mut day = a.get("day").and_then(Value::as_str).map(str::to_string);
            if code.is_empty() {
                let l = local(ctx.now, &ctx.user.tz);
                let from = start_of_day(&l).with_timezone(&Utc);
                let to = end_of_day(&plus_days(&l, 2)).with_timezone(&Utc);
                let mine = trip_flights(&ctx.db, &ctx.user, from, to).await?.into_iter().find(|f| f.code.is_some());
                let Some(mine) = mine else {
                    return Ok(ActionResult::reply("Which flight? Say the number, like \"status of BA75 tomorrow\". Flights saved in a trip with their number get checked on the day."));
                };
                code = mine.code.clone().unwrap_or_default();
                let diff = day_diff(&start_of_day(&local(mine.at, &ctx.user.tz)), &start_of_day(&l));
                day = Some(["today", "tomorrow"][diff.clamp(0, 1) as usize].to_string());
            }
            if !js_re!(r"^(?:[A-Z]{2}|[A-Z][0-9]|[0-9][A-Z])[0-9]{1,4}$").test(&code) {
                bail!("\"{}\" doesn't look like a flight number. It's the airline's two characters and a number, like BA75 or KQ532.", flight.unwrap_or_else(|| "undefined".into()));
            }
            if key().is_empty() {
                return Ok(ActionResult::reply(NO_KEY));
            }
            if used(&ctx.db, ctx.now).await? >= MONTHLY {
                return Ok(ActionResult::reply(format!("I've used this month's {MONTHLY} free flight checks, so I can't look {code} up until next month. The airline's app will have it.")));
            }
            let Some(r) = lookup(&ctx.db, &code, ctx.now).await? else {
                bail!("I couldn't reach the flight status service just now. Try again in a few minutes.");
            };
            let flights = match r {
                Lookup::Error(e) => {
                    return Ok(ActionResult::reply(if e == "https_access_restricted" {
                        "The flight service's plan only answers over an unencrypted connection, which would expose the server's key, so I didn't ask it. A paid plan, or AVIATIONSTACK_ALLOW_HTTP=true if you accept the risk, turns it on.".to_string()
                    } else if js_re!(r"usage_limit|limit_reached", "i").test(&e) {
                        format!("The flight service says this month's free checks are used up. The airline's app will have {code}.")
                    } else if js_re!(r"invalid_access_key|missing_access_key|inactive_user", "i").test(&e) {
                        "The flight service turned the server's key away; it may need renewing.".to_string()
                    } else {
                        format!("The flight service couldn't look up {code} just now. Try again later.")
                    }));
                }
                Lookup::Flights(f) => f,
            };
            let shift = match day.as_deref() {
                Some("tomorrow") => 1,
                Some("yesterday") => -1,
                _ => 0,
            };
            let target = iso_date(&plus_days(&local(ctx.now, &ctx.user.tz), shift));
            let Some(f) = flights.iter().find(|x| x.get("flight_date").and_then(Value::as_str) == Some(target.as_str())) else {
                if day.as_deref() == Some("tomorrow") {
                    return Ok(ActionResult::reply(format!("{code} isn't in the live data for tomorrow yet; flights usually show up on the day. If it's saved in a trip, I'll check it a few hours before it leaves.")));
                }
                return Ok(ActionResult::reply(if flights.is_empty() {
                    format!("I can't find a flight {code} in the live data. Check the number on your booking?")
                } else {
                    format!("I can't see {code} for {}. The latest I have: {}", day.as_deref().unwrap_or("today"), describe(&flights[0]))
                }));
            };
            Ok(ActionResult::reply(describe(f)))
        })
}

fn checks_action() -> Action {
    Action::new("flight.checks", 1, r#"Turn the automatic status check (and its one ping) for flights saved in trips on or off."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"on":{"type":"boolean"}},"required":["on"]}"#)
        .run(|a, ctx| async move {
            let mut user = ctx.user.clone();
            let prev = home_prefs(&user).get("flightChecks") != Some(&Value::Bool(false));
            let on = a.get("on").cloned().unwrap_or(Value::Null);
            set_home(&ctx.db, &mut user, obj! { "flightChecks" => on.clone() }).await?;
            Ok(ActionResult::reply(if truthy(&on) {
                "I'll check flights saved in your trips a few hours before they leave."
            } else {
                "No more automatic flight checks. You can still ask, like \"status of BA75\"."
            })
            .with_undo(json!({ "prev": prev })))
        })
        .undo(|p, ctx| async move {
            let mut user = ctx.user.clone();
            set_home(&ctx.db, &mut user, obj! { "flightChecks" => p.get("prev").cloned().unwrap_or(Value::Null) }).await?;
            Ok("Put back as it was.".to_string())
        })
}

pub fn register() {
    super::util::add_schemas("CREATE TABLE IF NOT EXISTS home_flight_checks (item_id INT NOT NULL, day TEXT NOT NULL, user_id INT NOT NULL REFERENCES users(id), line TEXT, checked_at TIMESTAMPTZ NOT NULL DEFAULT now(), PRIMARY KEY (item_id, day))");

    crate::policy::registry::register(vec![status_action(), checks_action()]);

    plugins::add_rules(vec![
        rule(js_re!(r#"^(?:what'?s\s+the\s+)?(?:flight\s+)?status\s+(?:of|for)\s+(?:flight\s+)?([a-z0-9]{2}\s?\d{1,4})(?:\s+(today|tomorrow|yesterday))?\??$|^flight\s+status\s+(?:of\s+|for\s+)?([a-z0-9]{2}\s?\d{1,4})(?:\s+(today|tomorrow|yesterday))?\??$|^(?:is|has)\s+(?:flight\s+)?([a-z0-9]{2}\s?\d{1,4})\s+(?:on time|delayed|late|landed|cancelled)(?:\s+(today|tomorrow|yesterday))?\??$|^(?:track|check)\s+(?:my\s+)?flight\s+([a-z0-9]{2}\s?\d{1,4})(?:\s+(today|tomorrow|yesterday))?$"#, "i"), |m| {
            let c = m.get(1).or(m.get(3)).or(m.get(5)).or(m.get(7)).unwrap_or("");
            let mut args = obj! { "flight" => js_re!(r"\s+", "g").replace(c, "").to_uppercase() };
            if let Some(d) = m.get(2).or(m.get(4)).or(m.get(6)).or(m.get(8)).filter(|d| !d.is_empty()) {
                args.insert("day".into(), json!(d.to_lowercase()));
            }
            Some(Intent::new("flight.status", args))
        }),
        rule(js_re!(r#"^(?:is\s+my\s+flight\s+(?:on time|delayed|late)|(?:my\s+)?flight\s+status|how'?s\s+my\s+flight(?:\s+looking)?)\??$"#, "i"), |_m| Some(Intent::new("flight.status", obj! {}))),
        rule(js_re!(r#"^(stop|turn off|no more|start|turn on)\s+(?:the\s+)?(?:automatic\s+)?flight\s+(?:checks|status checks|status pings)$"#, "i"), |m| {
            Some(Intent::new("flight.checks", obj! { "on" => js_re!(r"^(?:start|turn on)$", "i").test(m.str(1)) }))
        }),
    ]);
    plugins::add_examples("flight.status", &["status of BA75 tomorrow", "flight status KQ532", "is ET900 on time", "is my flight on time"]);
    plugins::add_examples("flight.checks", &["stop flight checks", "turn on flight checks"]);
    plugins::add_cues("flight", &["flight status", "on time", "delayed", "gate", "boarding", "departure", "landed", "flight number"]);
    plugins::add_capability(
        Card {
            key: "flight_status".into(),
            name: "Flight status".into(),
            cues: ["flight status", "on time", "delayed", "gate", "landed", "my flight"].map(String::from).to_vec(),
            what: "Live status for a flight number: on time or late, gate and terminal, landed or cancelled. Flights saved in a trip with their number get checked automatically a few hours before they leave.".into(),
            say: ["status of BA75 tomorrow", "is my flight on time"].map(String::from).to_vec(),
            then: "The automatic check is one ping on the day; say \"stop flight checks\" to turn it off. Add the flight to your trip with its number, like \"add flight BA75 to the trip on dec 20 10:40\".".into(),
            limits: Some("Needs an AviationStack key on the server; its free plan covers 100 checks a month, so I use them sparingly.".into()),
        },
        "Your day",
    );

    plugins::add_system_job("home_flights", "23 * * * *");
    scheduler::on_job("home_flights", |_job, deps| async move {
        if key().is_empty() {
            return Ok(());
        }
        let now = Utc::now();
        let soon = now + Duration::milliseconds(5 * 3_600_000);
        let users = users_in(&deps.db, "SELECT DISTINCT t.user_id FROM trip_items ti JOIN trips t ON t.id=ti.trip_id WHERE ti.kind='flight' AND ti.at > $1 AND ti.at <= $2", params![now, soon]).await?;
        for user in users {
            if home_prefs(&user).get("flightChecks") == Some(&Value::Bool(false)) {
                continue;
            }
            for f in trip_flights(&deps.db, &user, now, soon).await? {
                let day = local_day(now, &user.tz);
                let Some(code) = f.code.clone() else { continue };
                if deps.db.one("SELECT 1 FROM home_flight_checks WHERE item_id=$1 AND day=$2", params![f.id, day.clone()]).await?.is_some() {
                    continue;
                }
                if used(&deps.db, now).await? >= AUTO_MAX {
                    return Ok(());
                }
                let r = lookup(&deps.db, &code, now).await?;
                let target = iso_date(&local(f.at, &user.tz));
                let hit = match &r {
                    Some(Lookup::Flights(list)) => list.iter().find(|x| x.get("flight_date").and_then(Value::as_str) == Some(target.as_str())),
                    _ => None,
                };
                let line = hit.map(describe);
                deps.db
                    .query("INSERT INTO home_flight_checks (item_id, day, user_id, line, checked_at) VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING", params![f.id, day, user.id, line.clone(), now])
                    .await?;
                if let Some(line) = line {
                    ping_once(&deps, &user, "flight", &format!("{line} Safe travels. Say \"stop flight checks\" to turn these off."), PingOpts { now: Some(now), ..Default::default() }).await?;
                }
            }
        }
        Ok(())
    });

    plugins::add_brief_section("home_flight", 15.0, |db, user, now, _opts| async move {
        let l = local(now, &user.tz);
        let fs = trip_flights(&db, &user, now, end_of_day(&l).with_timezone(&Utc)).await?;
        let Some(f) = fs.first() else { return Ok(vec![]) };
        let checked = db.one("SELECT line FROM home_flight_checks WHERE item_id=$1 AND day=$2", params![f.id, local_day(now, &user.tz)]).await?;
        if let Some(line) = checked.and_then(|c| c.str("line")).filter(|s| !s.is_empty()) {
            return Ok(vec![line]);
        }
        let at = local(f.at, &user.tz);
        let when = format!("{} at {}", day_word(&at, &l), fmt_l(&at, "%H:%M"));
        let tail = if f.code.is_some() && !key().is_empty() { " I'll check its status a few hours before." } else { "" };
        Ok(vec![format!("Flight {} {when}.{tail}", f.code.clone().unwrap_or_else(|| f.title.clone()))])
    });
}
