//! Port of `lifeline-ts/src/modules/features/home/faith.ts` (334 lines of TypeScript).
//!
//! Faith rhythms, only for people who ask, any faith or none. Prayer times from Aladhan for the person's
//! city; Fajr-to-Isha reminders they choose; suhoor and iftar in Ramadan when they ask; and plain reminders
//! for any practice they describe ("Sunday service at 10", "Shabbat candle lighting Friday sunset",
//! "daily devotional at 6am"), with sunrise and sunset from Open-Meteo. Nothing here assumes a religion.

use super::util::{add_schemas, and_list, cache_get, cached, cap, fmt_l, get_json, home_place, home_prefs, js_string, js_to_number, local, place_of, plus_days, resolve, set_home, users_in, zone};
use crate::base::geo::Place;
use crate::base::plugins::{self, Card};
use crate::base::scheduler::{self, NewJob, PushOpts};
use crate::base::time::{local_day, parse_clock};
use crate::prelude::*;

pub const PRAYERS: [&str; 5] = ["Fajr", "Dhuhr", "Asr", "Maghrib", "Isha"];

fn prayer_alias(k: &str) -> Option<&'static str> {
    Some(match k {
        "fajr" | "subh" => "Fajr",
        "dhuhr" | "zuhr" | "duhr" => "Dhuhr",
        "asr" => "Asr",
        "maghrib" => "Maghrib",
        "isha" | "ishaa" => "Isha",
        _ => return None,
    })
}

/// `${v}` for a value that may be missing (undefined prints "undefined").
fn und(v: Option<&Value>) -> String {
    v.map(js_string).unwrap_or_else(|| "undefined".into())
}

struct Item {
    id: i64,
    kind: String,
    label: String,
    spec: Value,
}

/// Aladhan's day as cached: `{ times, hijriMonth, tz }`.
#[derive(Clone)]
pub struct Timings(pub Value);

impl Timings {
    fn time(&self, k: &str) -> Option<&Value> {
        self.0.get("times").and_then(|t| t.get(k))
    }
    fn has(&self, k: &str) -> bool {
        self.time(k).is_some_and(truthy)
    }
    fn t(&self, k: &str) -> String {
        und(self.time(k))
    }
    fn hijri9(&self) -> bool {
        self.0.get("hijriMonth").and_then(Value::as_f64) == Some(9.0)
    }
    fn tz(&self) -> String {
        und(self.0.get("tz"))
    }
}

/* ---------------- sources ---------------- */

fn method_of(user: &User) -> Option<Value> {
    home_prefs(user).get("prayerMethod").cloned()
}

/// Aladhan's timings for a day at a place: GET /v1/timings/{DD-MM-YYYY}?latitude=&longitude=.
pub async fn prayer_times(db: &Db, place: &Place, day: &DateTime<Tz>, user: &User) -> Result<Option<Timings>> {
    let date = fmt_l(&day.with_timezone(&zone(&place.tz)), "%d-%m-%Y");
    let method = method_of(user);
    let key = format!("aladhan:{},{}:{date}:{}", to_fixed(place.lat, 3), to_fixed(place.lon, 3), method.as_ref().filter(|m| !m.is_null()).map(js_string).unwrap_or_default());
    let url = format!(
        "https://api.aladhan.com/v1/timings/{date}?latitude={}&longitude={}{}",
        js_num_str(place.lat),
        js_num_str(place.lon),
        match &method {
            Some(m) => format!("&method={}", js_num_str(js_to_number(m))),
            None => String::new(),
        }
    );
    let place_tz = place.tz.clone();
    let got = cached(
        db,
        &key,
        3 * 86_400_000,
        || async move {
            let r = get_json(&url, &[], 10_000).await;
            let t = r.as_ref().and_then(|r| r.data.get("data")).and_then(|d| d.get("timings")).cloned().unwrap_or(Value::Null);
            let r = r?;
            if !truthy(&t) || r.status >= 400 {
                return None;
            }
            let mut times = Map::new();
            for k in ["Imsak", "Fajr", "Sunrise", "Dhuhr", "Asr", "Sunset", "Maghrib", "Isha"] {
                if let Some(Value::String(s)) = t.get(k) {
                    times.insert(k.into(), Value::String(js_slice(s, 0, Some(5))));
                }
            }
            let d = &r.data["data"];
            let hm = d.get("date").and_then(|x| x.get("hijri")).and_then(|x| x.get("month")).and_then(|x| x.get("number"));
            let n = hm.map(js_to_number).unwrap_or(f64::NAN);
            let hijri = if n == 0.0 || n.is_nan() { Value::Null } else { num(n) };
            let tz = match d.get("meta").and_then(|m| m.get("timezone")) {
                Some(v) if truthy(v) => v.clone(),
                _ => Value::String(place_tz),
            };
            Some(json!({ "times": times, "hijriMonth": hijri, "tz": tz }))
        },
        Utc::now(),
    )
    .await?;
    Ok(got.map(Timings))
}

/// Open-Meteo's sunrise and sunset for a day at a place (local clock times).
pub async fn sun_times(db: &Db, place: &Place, day: &DateTime<Tz>) -> Result<Option<(String, String)>> {
    let iso = day.with_timezone(&zone(&place.tz)).format("%Y-%m-%d").to_string();
    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={}&longitude={}&daily=sunrise,sunset&timezone=auto&forecast_days=7",
        js_num_str(place.lat),
        js_num_str(place.lon)
    );
    let key = format!("sun:{},{}:{iso}", to_fixed(place.lat, 2), to_fixed(place.lon, 2));
    let all = cached(
        db,
        &key,
        2 * 86_400_000,
        || async move {
            let r = get_json(&url, &[], 10_000).await?;
            let d = r.data.get("daily").cloned().unwrap_or(Value::Null);
            if !d.get("time").is_some_and(truthy) || r.status >= 400 {
                return None;
            }
            let mut out = Map::new();
            let col = |name: &str, i: usize| -> String { js_slice(&und(d.get(name).and_then(|a| a.get(i))), 11, Some(16)) };
            if let Some(times) = d["time"].as_array() {
                for (i, t) in times.iter().enumerate() {
                    out.insert(js_string(t), json!({ "sunrise": col("sunrise", i), "sunset": col("sunset", i) }));
                }
            }
            Some(Value::Object(out))
        },
        Utc::now(),
    )
    .await?;
    Ok(all.and_then(|a| a.get(&iso).cloned()).filter(|v| !v.is_null()).map(|v| (und(v.get("sunrise")), und(v.get("sunset")))))
}

/// `day.setZone(tz).set({ hour, minute, second: 0, millisecond: 0 })`; None where luxon's DateTime would be invalid.
fn at(day: &DateTime<Tz>, hhmm: &str, tz: &str) -> Option<DateTime<Tz>> {
    let mut parts = hhmm.split(':').map(js_number);
    let h = parts.next().unwrap_or(f64::NAN);
    let m = parts.next().unwrap_or(f64::NAN);
    if !(0.0..24.0).contains(&h) || !(0.0..60.0).contains(&m) || h.fract() != 0.0 || m.fract() != 0.0 {
        return None;
    }
    let z = zone(tz);
    let naive = day.with_timezone(&z).date_naive().and_hms_opt(h as u32, m as u32, 0)?;
    Some(resolve(z, naive))
}

fn minutes(n: f64) -> Duration {
    Duration::milliseconds((n * 60_000.0).round() as i64)
}

/* ---------------- planning a day ---------------- */

async fn items(db: &Db, user_id: i64) -> Result<Vec<Item>> {
    let rows = db.query("SELECT id, kind, label, spec FROM home_faith WHERE user_id=$1 AND active ORDER BY id", params![user_id]).await?;
    Ok(rows.iter().map(|r| Item { id: r.int("id"), kind: r.string("kind"), label: r.string("label"), spec: r.json("spec") }).collect())
}

struct Ping {
    at: DateTime<Utc>,
    text: String,
    item: i64,
    stop: String,
}

/// Today's pings for one person, scheduled as one-off jobs. Returns ok=false when a source couldn't be reached (the hourly job tries again).
pub async fn plan_day(db: &Db, user: &mut User, now: DateTime<Utc>) -> Result<(bool, Option<Timings>, Option<Place>)> {
    let list = items(db, user.id).await?;
    let place = home_place(db, user, None).await?;
    let today = local(now, &user.tz);
    let mut ok = true;
    let needs_prayer = list.iter().any(|i| i.kind != "practice");
    let timings = match (&place, needs_prayer) {
        (Some(p), true) => prayer_times(db, p, &today, user).await?,
        _ => None,
    };
    if needs_prayer && timings.is_none() {
        ok = false;
    }
    let mut pings: Vec<Ping> = Vec::new();
    let all_days = || json!([1, 2, 3, 4, 5, 6, 7]);
    for it in &list {
        if it.kind == "prayer"
            && let Some(t) = &timings
        {
            let chosen: Vec<String> = match it.spec.get("prayers") {
                Some(Value::Array(a)) if !a.is_empty() => a.iter().map(js_string).collect(),
                Some(Value::String(s)) if !s.is_empty() => s.chars().map(String::from).collect(),
                _ => PRAYERS.iter().map(|s| s.to_string()).collect(),
            };
            for p in chosen {
                if t.has(&p)
                    && let Some(when) = at(&today, &t.t(&p), &t.tz())
                {
                    pings.push(Ping { at: when.with_timezone(&Utc), text: format!("{p}, {}.", t.t(&p)), item: it.id, stop: "stop the prayer reminders".into() });
                }
            }
        }
        if it.kind == "ramadan"
            && let Some(t) = timings.as_ref().filter(|t| t.hijri9())
        {
            let (fajr, mag) = (t.time("Fajr").filter(|v| truthy(v)), t.time("Maghrib").filter(|v| truthy(v)));
            if let Some(f) = fajr.map(js_string)
                && let Some(when) = at(&today, &f, &t.tz())
            {
                pings.push(Ping { at: (when - minutes(45.0)).with_timezone(&Utc), text: format!("Suhoor: Fajr is at {f}, about 45 minutes from now."), item: it.id, stop: "stop the ramadan reminders".into() });
            }
            if let Some(mg) = mag.map(js_string)
                && let Some(when) = at(&today, &mg, &t.tz())
            {
                pings.push(Ping { at: when.with_timezone(&Utc), text: format!("Iftar time, Maghrib {mg}."), item: it.id, stop: "stop the ramadan reminders".into() });
            }
        }
        if it.kind == "practice" {
            let days = match it.spec.get("days") {
                None | Some(Value::Null) => all_days(),
                Some(v) => v.clone(),
            };
            let wd = today.weekday().number_from_monday() as f64;
            let on_today = days.as_array().is_some_and(|a| a.iter().any(|d| d.as_f64() == Some(wd)));
            if !on_today {
                continue;
            }
            // None: no base; Some(None): a base luxon would hold as an invalid DateTime (never scheduled).
            let mut base: Option<Option<DateTime<Tz>>> = None;
            let time = it.spec.get("time").filter(|v| truthy(v));
            let anchor = it.spec.get("anchor").filter(|v| truthy(v));
            if let Some(tm) = time {
                base = Some(at(&today, &js_string(tm), &user.tz));
            } else if let (Some(anchor), Some(p)) = (anchor, &place) {
                match sun_times(db, p, &today).await? {
                    Some((sunrise, sunset)) => {
                        let hhmm = if anchor.as_str() == Some("sunrise") { sunrise } else { sunset };
                        let off = match it.spec.get("offset") {
                            None | Some(Value::Null) => 0.0,
                            Some(v) => js_to_number(v),
                        };
                        base = Some(at(&today, &hhmm, &p.tz).filter(|_| off.is_finite()).map(|b| b + minutes(off)));
                    }
                    None => ok = false,
                }
            }
            if let Some(Some(b)) = base {
                let lead = match it.spec.get("lead") {
                    None | Some(Value::Null) => 0.0,
                    Some(v) => js_to_number(v),
                };
                if lead.is_finite() {
                    let when = fmt_l(&b.with_timezone(&zone(&user.tz)), "%H:%M");
                    let text = if lead != 0.0 { format!("{} at {when}, in {} minutes.", it.label, js_num_str(lead)) } else { format!("{}, {when}.", it.label) };
                    pings.push(Ping { at: (b - minutes(lead)).with_timezone(&Utc), text, item: it.id, stop: format!("stop the {} reminder", it.label.to_lowercase()) });
                }
            }
        }
    }
    db.query("UPDATE jobs SET active=false WHERE user_id=$1 AND kind='home_faith_ping' AND active AND run_at > $2", params![user.id, now]).await?;
    for p in &pings {
        if p.at > now {
            scheduler::schedule(
                db,
                NewJob { user_id: Some(user.id), kind: "home_faith_ping".into(), run_at: Some(p.at), payload: Some(json!({ "text": p.text, "item": p.item, "stop": p.stop })), ..Default::default() },
            )
            .await?;
        }
    }
    if ok {
        db.query("INSERT INTO home_faith_plans (user_id, day) VALUES ($1,$2) ON CONFLICT DO NOTHING", params![user.id, local_day(now, &user.tz)]).await?;
    }
    Ok((ok, timings, place))
}

/* ---------------- reading a practice ---------------- */

/// A practice read from the person's words.
#[derive(Debug, Clone, PartialEq)]
pub struct Practice {
    pub label: String,
    pub days: Vec<i64>,
    pub time: Option<String>,
    pub anchor: Option<&'static str>,
    pub offset: i64,
    pub lead: i64,
}

impl Practice {
    /// The stored spec: everything but the label, in the TypeScript's key order.
    fn spec(&self) -> Value {
        let mut m = Map::new();
        m.insert("days".into(), json!(self.days));
        if let Some(t) = &self.time {
            m.insert("time".into(), json!(t));
        }
        if let Some(a) = self.anchor {
            m.insert("anchor".into(), json!(a));
        }
        if self.offset != 0 {
            m.insert("offset".into(), json!(self.offset));
        }
        m.insert("lead".into(), json!(self.lead));
        Value::Object(m)
    }
}

fn day_num(s: &str) -> Option<i64> {
    Some(match s {
        "mon" => 1,
        "tue" => 2,
        "wed" => 3,
        "thu" => 4,
        "fri" => 5,
        "sat" => 6,
        "sun" => 7,
        _ => return None,
    })
}

pub fn read_practice(text: &str) -> Option<Practice> {
    let t = js_trim(text);
    let anchor = if js_re!(r"\b(sunset|sundown|nightfall|dusk)\b", "i").test(t) {
        Some("sunset")
    } else if js_re!(r"\b(sunrise|dawn)\b", "i").test(t) {
        Some("sunrise")
    } else {
        None
    };
    let tm = js_re!(r"(?:\bat\s+|@\s*)?(\d{1,2}(?::\d{2})?\s*(?:am|pm)?|\d{1,2}\.\d{2})\s*$", "i")
        .exec(t)
        .or_else(|| js_re!(r"\bat\s+(\d{1,2}(?::\d{2})?\s*(?:am|pm)?)\b", "i").exec(t));
    let clock = tm.as_ref().and_then(|m| parse_clock(&m.str(1).replacen('.', ":", 1)));
    if clock.is_none() && anchor.is_none() {
        return None;
    }
    let mut days: Vec<i64> = Vec::new();
    if js_re!(r"\bweekdays\b", "i").test(t) {
        days = vec![1, 2, 3, 4, 5];
    } else if js_re!(r"\bweekends?\b", "i").test(t) {
        days = vec![6, 7];
    }
    for m in js_re!(r"\b(mon|tue|wed|thu|fri|sat|sun)(?:day|nesday|sday|rsday|urday)?s?\b", "gi").match_all(t) {
        if let Some(d) = day_num(&m.str(1).to_lowercase())
            && !days.contains(&d)
        {
            days.push(d);
        }
    }
    if days.is_empty() {
        days = vec![1, 2, 3, 4, 5, 6, 7];
    }
    let whole = tm.as_ref().map(|m| m.full().to_string()).unwrap_or_else(|| "\u{0}".into());
    let label = t.replacen(&whole, " ", 1);
    let label = js_re!(r"\b(?:at\s+)?(?:sunset|sundown|nightfall|dusk|sunrise|dawn)\b", "gi").replace(&label, " ");
    let label = js_re!(r"\b(?:daily|every day|each day|every|weekly|on|at)\b", "gi").replace(&label, " ");
    let label = js_re!(r"\b(?:weekdays|weekends?)\b", "gi").replace(&label, " ");
    // A day name inside the label stays when it opens it ("Sunday service"); a trailing one ("candle lighting Friday") goes.
    let label = js_re!(r"\s+(?:mon|tues|wednes|thurs|fri|satur|sun)days?\s*$", "i").replace(&label, " ");
    let label = js_re!(r"\s+", "g").replace(&label, " ");
    let label = js_trim(&label).to_string();
    if js_len(&label) < 2 {
        return None;
    }
    let offset = if anchor.is_some() && js_re!(r"\bcandle", "i").test(t) && anchor == Some("sunset") { -18 } else { 0 };
    days.sort_by_key(|d| d.to_string());
    Some(Practice {
        label: js_slice(&cap(&label), 0, Some(60)),
        days,
        time: clock.map(|(h, m)| format!("{h:02}:{m:02}")),
        anchor,
        offset,
        lead: if js_re!(r"\b(?:service|mass|church|jumu'?ah|jummah|synagogue|temple|gurdwara|fellowship|bible study|candle)", "i").test(t) { 30 } else { 0 },
    })
}

fn weekday_name(d: &Value) -> String {
    match d.as_f64() {
        Some(n) if n.fract() == 0.0 && (1.0..=7.0).contains(&n) => ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"][n as usize - 1].into(),
        _ => "Invalid DateTime".into(),
    }
}

fn day_names(days: &[Value]) -> String {
    let joined = days.iter().map(|d| if d.is_null() { String::new() } else { js_string(d) }).collect::<Vec<_>>().join(",");
    if days.len() == 7 {
        "every day".into()
    } else if joined == "1,2,3,4,5" {
        "weekdays".into()
    } else if joined == "6,7" {
        "weekends".into()
    } else {
        and_list(&days.iter().map(|d| weekday_name(d) + "s").collect::<Vec<_>>())
    }
}

fn spec_days(spec: &Value) -> Vec<Value> {
    match spec.get("days") {
        None | Some(Value::Null) => (1..=7).map(|d| json!(d)).collect(),
        Some(Value::Array(a)) => a.clone(),
        Some(v) => vec![v.clone()],
    }
}

/* ---------------- actions ---------------- */

fn city_q() -> Ask {
    Ask::new("city", "Which city should I use? Say the city, like Kano, Birmingham or Jakarta.")
}

fn has_place(u: &User, city: Option<&Value>) -> bool {
    city.is_some_and(truthy) || home_prefs(u).get("place").is_some_and(truthy) || u.prefs.get("city").is_some_and(truthy)
}

fn city_fill(need: &str, answer: &str) -> Option<Map<String, Value>> {
    (need == "city" && js_len(answer) < 60).then(|| obj! { "city" => answer })
}

fn no_place(a: &Value, user: &User) -> anyhow::Error {
    let said = match a.get("city") {
        Some(v) if !v.is_null() => js_string(v),
        _ => und(user.prefs.get("city")),
    };
    anyhow!("I couldn't find a place called \"{said}\". Try the city with its country?")
}

fn arg_str(a: &Value, k: &str) -> Option<String> {
    a.get(k).and_then(Value::as_str).map(str::to_string)
}

const NO_SERVICE: &str = " I couldn't reach the prayer times service just now; I'll try again within the hour.";

fn times_action() -> Action {
    Action::new("faith.times", 1, r#"Islamic prayer times (Fajr, Sunrise, Dhuhr, Asr, Maghrib, Isha) for today or tomorrow in the person's city or a named one, from Aladhan; 'which' can name one (also iftar, suhoor, sunset, sunrise)."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"which":{"type":"string","maxLength":20},"day":{"type":"string","enum":["today","tomorrow"]},"city":{"type":"string","maxLength":60}}}"#)
        .needs(|a, ctx| async move { Ok(if has_place(&ctx.user, a.get("city")) { None } else { Some(city_q()) }) })
        .fill(|need, answer, _args, _ctx| city_fill(need, answer))
        .run(|a, ctx| async move {
            let mut user = ctx.user.clone();
            let city = arg_str(&a, "city");
            let Some(place) = home_place(&ctx.db, &mut user, city.as_deref()).await? else { return Err(no_place(&a, &ctx.user)) };
            let tomorrow = a.get("day").and_then(Value::as_str) == Some("tomorrow");
            let day = plus_days(&local(ctx.now, &place.tz), if tomorrow { 1 } else { 0 });
            let Some(t) = prayer_times(&ctx.db, &place, &day, &user).await? else {
                bail!("I couldn't reach the prayer times service just now. Try again in a few minutes.");
            };
            let when = if tomorrow { "tomorrow" } else { "today" };
            let w = arg_str(&a, "which").unwrap_or_default().to_lowercase();
            let name = &place.name;
            if !w.is_empty() {
                if w.contains("iftar") {
                    return Ok(ActionResult::reply(format!("Iftar in {name} {when} is at Maghrib, {}.", t.t("Maghrib"))));
                }
                if js_re!(r"suhoor|sehri|suhur").test(&w) {
                    let imsak = if t.has("Imsak") { format!(" (Imsak {})", t.t("Imsak")) } else { String::new() };
                    return Ok(ActionResult::reply(format!("Suhoor in {name} {when} ends at Fajr, {}{imsak}.", t.t("Fajr"))));
                }
                let k = prayer_alias(&w).or(match w.as_str() {
                    "sunset" => Some("Sunset"),
                    "sunrise" => Some("Sunrise"),
                    _ => None,
                });
                if let Some(k) = k.filter(|k| t.has(k)) {
                    return Ok(ActionResult::reply(format!("{k} in {name} {when} is at {}.", t.t(k))));
                }
            }
            let list: Vec<String> = ["Fajr", "Sunrise", "Dhuhr", "Asr", "Maghrib", "Isha"].iter().filter(|k| t.has(k)).map(|k| format!("{k} {}", t.t(k))).collect();
            Ok(ActionResult::reply(format!("Prayer times {when} in {name}: {}.", list.join(", "))))
        })
}

fn prayers_action() -> Action {
    Action::new("faith.prayers", 1, r#"Opt in to Islamic prayer time reminders at the person's city's times: 'prayers' lists which of Fajr, Dhuhr, Asr, Maghrib, Isha (empty means all five). Only when they ask."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"prayers":{"maxItems":5,"type":"array","items":{"type":"string"}},"city":{"type":"string","maxLength":60}}}"#)
        .needs(|a, ctx| async move { Ok(if has_place(&ctx.user, a.get("city")) { None } else { Some(city_q()) }) })
        .fill(|need, answer, _args, _ctx| city_fill(need, answer))
        .run(|a, ctx| async move {
            let mut user = ctx.user.clone();
            let city = arg_str(&a, "city");
            let Some(place) = home_place(&ctx.db, &mut user, city.as_deref()).await? else { return Err(no_place(&a, &ctx.user)) };
            let mut chosen: Vec<&'static str> = Vec::new();
            for p in a.get("prayers").and_then(Value::as_array).cloned().unwrap_or_default() {
                if let Some(k) = prayer_alias(js_trim(&js_string(&p).to_lowercase()))
                    && !chosen.contains(&k)
                {
                    chosen.push(k);
                }
            }
            let list: Vec<&str> = if chosen.is_empty() { PRAYERS.to_vec() } else { PRAYERS.iter().copied().filter(|p| chosen.contains(p)).collect() };
            let spec = json!({ "prayers": list });
            let prev = ctx.db.one("SELECT id, spec FROM home_faith WHERE user_id=$1 AND kind='prayer' AND active", params![user.id]).await?;
            let id = match &prev {
                Some(r) => {
                    let id = r.int("id");
                    ctx.db.query("UPDATE home_faith SET spec=$2 WHERE id=$1", params![id, P::json(&spec)]).await?;
                    id
                }
                None => ctx
                    .db
                    .one("INSERT INTO home_faith (user_id, kind, label, spec) VALUES ($1,'prayer','Prayer times',$2) RETURNING id", params![user.id, P::json(&spec)])
                    .await?
                    .map(|r| r.int("id"))
                    .ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'id')"))?,
            };
            let (_, timings, _) = plan_day(&ctx.db, &mut user, ctx.now).await?;
            let names = if list.len() == 5 { "All five prayer".to_string() } else { and_list(&list) };
            let today = match &timings {
                Some(t) => format!(" Today: {}.", list.iter().map(|p| format!("{p} {}", t.t(p))).collect::<Vec<_>>().join(", ")),
                None => NO_SERVICE.to_string(),
            };
            let undo = match &prev {
                Some(r) => json!({ "id": id, "spec": r.json("spec") }),
                None => json!({ "id": id, "drop": true }),
            };
            Ok(ActionResult::reply(format!("{names} reminders, by the times in {}.{today} I'll ping you at each one. Say \"stop the prayer reminders\" to turn them off.", place.name)).with_undo(undo))
        })
        .undo(|p, ctx| async move {
            let mut user = ctx.user.clone();
            if p.get("drop").is_some_and(truthy) {
                ctx.db.query("UPDATE home_faith SET active=false WHERE id=$1 AND user_id=$2", params![&p["id"], user.id]).await?;
            } else {
                ctx.db.query("UPDATE home_faith SET spec=$2 WHERE id=$1 AND user_id=$3", params![&p["id"], P::json(&p["spec"]), user.id]).await?;
            }
            plan_day(&ctx.db, &mut user, ctx.now).await?;
            Ok("Taken back.".to_string())
        })
}

fn ramadan_action() -> Action {
    Action::new("faith.ramadan", 1, r#"Opt in to Ramadan reminders: suhoor 45 minutes before Fajr and iftar at Maghrib, at the person's city's times, only during Ramadan (checked against the Islamic calendar each day)."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"city":{"type":"string","maxLength":60}}}"#)
        .needs(|a, ctx| async move { Ok(if has_place(&ctx.user, a.get("city")) { None } else { Some(city_q()) }) })
        .fill(|need, answer, _args, _ctx| city_fill(need, answer))
        .run(|a, ctx| async move {
            let mut user = ctx.user.clone();
            let city = arg_str(&a, "city");
            let Some(place) = home_place(&ctx.db, &mut user, city.as_deref()).await? else { return Err(no_place(&a, &ctx.user)) };
            let prev = ctx.db.one("SELECT id FROM home_faith WHERE user_id=$1 AND kind='ramadan' AND active", params![user.id]).await?;
            let id = match &prev {
                Some(r) => r.int("id"),
                None => ctx
                    .db
                    .one("INSERT INTO home_faith (user_id, kind, label) VALUES ($1,'ramadan','Suhoor and iftar') RETURNING id", params![user.id])
                    .await?
                    .map(|r| r.int("id"))
                    .ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'id')"))?,
            };
            let (_, timings, _) = plan_day(&ctx.db, &mut user, ctx.now).await?;
            let head = format!("Suhoor and iftar reminders for {}.", place.name);
            let body = match &timings {
                None => NO_SERVICE.to_string(),
                Some(t) if t.hijri9() => format!(" I'll ping you 45 minutes before Fajr ({} today) and at Maghrib ({}).", t.t("Fajr"), t.t("Maghrib")),
                Some(_) => " They'll start when Ramadan does; I check the Islamic calendar each day.".to_string(),
            };
            let r = ActionResult::reply(format!("{head}{body} Say \"stop the ramadan reminders\" to turn them off."));
            Ok(if prev.is_some() { r } else { r.with_undo(json!({ "id": id })) })
        })
        .undo(|p, ctx| async move {
            let mut user = ctx.user.clone();
            ctx.db.query("UPDATE home_faith SET active=false WHERE id=$1 AND user_id=$2", params![&p["id"], user.id]).await?;
            plan_day(&ctx.db, &mut user, ctx.now).await?;
            Ok("Taken back.".to_string())
        })
}

fn practice_action() -> Action {
    Action::new("faith.practice", 1, r#"A reminder for any faith practice the person describes, at a clock time or at sunrise or sunset where they live: 'Sunday service at 10', 'Shabbat candle lighting Friday sunset', 'daily devotional at 6am'. 'text' is their words."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"text":{"type":"string","minLength":3,"maxLength":120},"city":{"type":"string","maxLength":60}},"required":["text"]}"#)
        .needs(|a, ctx| async move {
            let Some(p) = read_practice(a["text"].as_str().unwrap_or("")) else {
                return Ok(Some(Ask::new("text", "When is it? Say it with a time or sunset, like \"Sunday service at 10\".")));
            };
            Ok(if p.anchor.is_some() && !has_place(&ctx.user, a.get("city")) { Some(city_q()) } else { None })
        })
        .fill(|need, answer, args, _ctx| {
            if need == "city" && js_len(answer) < 60 {
                Some(obj! { "city" => answer })
            } else if need == "text" {
                Some(obj! { "text" => format!("{} {answer}", und(args.get("text"))) })
            } else {
                None
            }
        })
        .run(|a, ctx| async move {
            let mut user = ctx.user.clone();
            let Some(p) = read_practice(a["text"].as_str().unwrap_or("")) else {
                bail!("I couldn't find a time in that. Say it like \"Sunday service at 10\" or \"candle lighting Friday sunset\".");
            };
            if let Some(city) = arg_str(&a, "city").filter(|c| !c.is_empty())
                && home_place(&ctx.db, &mut user, Some(&city)).await?.is_none()
            {
                bail!("I couldn't find a place called \"{city}\". Try the city with its country?");
            }
            let row = ctx.db.one("INSERT INTO home_faith (user_id, kind, label, spec) VALUES ($1,'practice',$2,$3) RETURNING id", params![user.id, p.label.clone(), P::json(&p.spec())]).await?;
            plan_day(&ctx.db, &mut user, ctx.now).await?;
            let when = match &p.time {
                Some(t) => format!("at {t}"),
                None => format!("{}{}", if p.offset != 0 { format!("{} minutes before ", p.offset.abs()) } else { "at ".into() }, p.anchor.unwrap_or("undefined")),
            };
            let then = if p.lead != 0 { format!("{} minutes before", p.lead) } else { "then".into() };
            let days: Vec<Value> = p.days.iter().map(|d| json!(d)).collect();
            let id = row.map(|r| r.int("id")).ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'id')"))?;
            Ok(ActionResult::reply(format!("{}, {} {when}. I'll ping you {then}. Say \"stop the {} reminder\" to stop it.", p.label, day_names(&days), p.label.to_lowercase())).with_undo(json!({ "id": id })))
        })
        .undo(|p, ctx| async move {
            let mut user = ctx.user.clone();
            ctx.db.query("UPDATE home_faith SET active=false WHERE id=$1 AND user_id=$2", params![&p["id"], user.id]).await?;
            plan_day(&ctx.db, &mut user, ctx.now).await?;
            Ok("Taken back.".to_string())
        })
}

fn list_action() -> Action {
    Action::new("faith.list", 1, r#"The faith reminders the person has set (prayer times, Ramadan, practices)."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#).run(|_a, ctx| async move {
        let all = items(&ctx.db, ctx.user.id).await?;
        if all.is_empty() {
            return Ok(ActionResult::reply("None set. You can say \"Fajr and Maghrib reminders\", \"Sunday service at 10\" or \"daily devotional at 6am\", for any practice you keep."));
        }
        let lines: Vec<String> = all
            .iter()
            .map(|i| {
                let body = if i.kind == "prayer" {
                    let ps: Vec<String> = match i.spec.get("prayers") {
                        None | Some(Value::Null) => PRAYERS.iter().map(|s| s.to_string()).collect(),
                        Some(Value::Array(a)) => a.iter().map(js_string).collect(),
                        Some(v) => js_string(v).chars().map(String::from).collect(),
                    };
                    format!("Prayer times: {}", and_list(&ps))
                } else if i.kind == "ramadan" {
                    "Suhoor and iftar in Ramadan".to_string()
                } else {
                    let tail = match i.spec.get("time").filter(|v| truthy(v)) {
                        Some(t) => format!("at {}", js_string(t)),
                        None => format!("at {}", und(i.spec.get("anchor"))),
                    };
                    format!("{}, {} {tail}", i.label, day_names(&spec_days(&i.spec)))
                };
                format!("- {body}")
            })
            .collect();
        Ok(ActionResult::reply(lines.join("\n")))
    })
}

fn stop_action() -> Action {
    Action::new("faith.stop", 1, r#"Stop faith reminders: 'which' is 'prayer', 'ramadan', a practice's name, or 'all'."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"which":{"type":"string","minLength":2,"maxLength":60}},"required":["which"]}"#)
        .run(|a, ctx| async move {
            let mut user = ctx.user.clone();
            let which = a["which"].as_str().unwrap_or("").to_string();
            let w = js_trim(&which.to_lowercase()).to_string();
            let all = items(&ctx.db, user.id).await?;
            let hit: Vec<&Item> = if js_re!(r"^(?:all|faith|every)").test(&w) {
                all.iter().collect()
            } else if js_re!(r"prayer|salah|salat|adhan|azan|namaz").test(&w) {
                all.iter().filter(|i| i.kind == "prayer").collect()
            } else if js_re!(r"ramadan|suhoor|iftar|sehri").test(&w) {
                all.iter().filter(|i| i.kind == "ramadan").collect()
            } else {
                all.iter().filter(|i| i.kind == "practice" && (i.label.to_lowercase().contains(&w) || w.contains(&i.label.to_lowercase()))).collect()
            };
            if hit.is_empty() {
                return Ok(ActionResult::reply(if all.is_empty() {
                    "There are no faith reminders to stop.".to_string()
                } else {
                    format!("I don't have a reminder like \"{which}\". Say \"my faith reminders\" to see them.")
                }));
            }
            let ids: Vec<i64> = hit.iter().map(|i| i.id).collect();
            ctx.db.query("UPDATE home_faith SET active=false WHERE id = ANY($1)", params![ids.clone()]).await?;
            plan_day(&ctx.db, &mut user, ctx.now).await?;
            let names: Vec<String> = hit
                .iter()
                .map(|i| match i.kind.as_str() {
                    "prayer" => "prayer time reminders".to_string(),
                    "ramadan" => "suhoor and iftar".to_string(),
                    _ => i.label.to_lowercase(),
                })
                .collect();
            Ok(ActionResult::reply(format!("Stopped: {}.", and_list(&names))).with_undo(json!({ "ids": ids })))
        })
        .undo(|p, ctx| async move {
            let mut user = ctx.user.clone();
            ctx.db.query("UPDATE home_faith SET active=true WHERE id = ANY($1) AND user_id=$2", params![&p["ids"], user.id]).await?;
            plan_day(&ctx.db, &mut user, ctx.now).await?;
            Ok("They're back on.".to_string())
        })
}

/* ---------------- words ---------------- */

fn split_prayers(s: &str) -> Value {
    json!(js_re!(r"\s*(?:,|and|&)\s*", "i").split(s))
}

fn day_arg(m: &Caps, a: usize, b: usize) -> Option<String> {
    m.get(a).or(m.get(b)).map(|d| d.to_lowercase())
}

pub fn register() {
    add_schemas(
        "CREATE TABLE IF NOT EXISTS home_faith (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), kind TEXT NOT NULL, label TEXT NOT NULL, spec JSONB NOT NULL DEFAULT '{}'::jsonb, active BOOLEAN NOT NULL DEFAULT true, created_at TIMESTAMPTZ NOT NULL DEFAULT now());
CREATE TABLE IF NOT EXISTS home_faith_plans (user_id INT NOT NULL REFERENCES users(id), day TEXT NOT NULL, PRIMARY KEY (user_id, day))",
    );

    scheduler::on_job("home_faith_ping", |job, deps| async move {
        let Some(uid) = job.user_id else { return Ok(()) };
        let Some(mut user) = deps.get_user(uid).await else { return Ok(()) };
        let item = job.payload.get("item").cloned().unwrap_or(Value::Null);
        if deps.db.one("SELECT 1 FROM home_faith WHERE id=$1 AND active", params![&item]).await?.is_none() {
            return Ok(());
        }
        let hinted = home_prefs(&user).get("faithHinted") == Some(&Value::Bool(true));
        // The person set these themselves, like a reminder: they come through quiet days, and the first one says how to stop them.
        let tail = if hinted { String::new() } else { format!(" Say \"{}\" to turn these off.", und(job.payload.get("stop"))) };
        let ok = scheduler::push(&deps, &user, "reminder", &format!("{}{tail}", und(job.payload.get("text"))), PushOpts { exempt: true, ..Default::default() }).await?;
        if ok && !hinted {
            set_home(&deps.db, &mut user, obj! { "faithHinted" => true }).await?;
        }
        Ok(())
    });

    plugins::add_system_job("home_faith", "11 * * * *");
    scheduler::on_job("home_faith", |_job, deps| async move {
        let now = Utc::now();
        for mut user in users_in(&deps.db, "SELECT DISTINCT user_id FROM home_faith WHERE active", vec![]).await? {
            if deps.db.one("SELECT 1 FROM home_faith_plans WHERE user_id=$1 AND day=$2", params![user.id, local_day(now, &user.tz)]).await?.is_some() {
                continue;
            }
            plan_day(&deps.db, &mut user, now).await?;
        }
        Ok(())
    });

    crate::policy::registry::register(vec![times_action(), prayers_action(), ramadan_action(), practice_action(), list_action(), stop_action()]);

    plugins::add_rules(vec![
        rule(js_re!(r#"^(?:my|show my|list my)\s+(?:faith|prayer|worship|church|religious|devotional)\s+reminders$|^(?:faith|religious)\s+reminders$"#, "i"), |_m| Some(Intent::new("faith.list", obj! {}))),
        rule(js_re!(r#"^(?:(?:turn on|set up|start|add|give me)\s+)?(?:the\s+|my\s+|all\s+(?:the\s+)?|all five\s+|five\s+|daily\s+)?(?:prayer|salah|salat|adhan|azan|namaz)(?:\s+times?)?\s+(?:reminders|alerts|notifications)(?:\s+for\s+((?:(?:fajr|subh|dhuhr|zuhr|duhr|asr|maghrib|isha))(?:(?:\s*,\s*|\s+and\s+|\s*&\s*)(?:fajr|subh|dhuhr|zuhr|duhr|asr|maghrib|isha))*))?(?:\s+(?:in|for)\s+(.{2,40}?))?$"#, "i"), |m| {
            let mut args = obj! { "prayers" => m.get(1).filter(|s| !s.is_empty()).map(split_prayers).unwrap_or_else(|| json!([])) };
            if let Some(c) = m.get(2).filter(|s| !s.is_empty()) {
                args.insert("city".into(), json!(c));
            }
            Some(Intent::new("faith.prayers", args))
        }),
        rule(js_re!(r#"^remind me (?:of|about|for)\s+((?:(?:fajr|subh|dhuhr|zuhr|duhr|asr|maghrib|isha))(?:(?:\s*,\s*|\s+and\s+|\s*&\s*)(?:fajr|subh|dhuhr|zuhr|duhr|asr|maghrib|isha))*)(?:\s+prayers?)?(?:\s+(?:in|for)\s+(.{2,40}?))?$"#, "i"), |m| {
            let mut args = obj! { "prayers" => split_prayers(m.str(1)) };
            if let Some(c) = m.get(2).filter(|s| !s.is_empty()) {
                args.insert("city".into(), json!(c));
            }
            Some(Intent::new("faith.prayers", args))
        }),
        rule(js_re!(r#"^((?:(?:fajr|subh|dhuhr|zuhr|duhr|asr|maghrib|isha))(?:(?:\s*,\s*|\s+and\s+|\s*&\s*)(?:fajr|subh|dhuhr|zuhr|duhr|asr|maghrib|isha))*)\s+(?:prayer\s+)?(?:reminders|alerts)(?:\s+(?:in|for)\s+(.{2,40}?))?$"#, "i"), |m| {
            let mut args = obj! { "prayers" => split_prayers(m.str(1)) };
            if let Some(c) = m.get(2).filter(|s| !s.is_empty()) {
                args.insert("city".into(), json!(c));
            }
            Some(Intent::new("faith.prayers", args))
        }),
        rule(js_re!(r#"^(?:(?:turn on|set up|start)\s+)?(?:ramadan|suhoor and iftar|iftar and suhoor|sehri and iftar|suhoor|iftar)\s+(?:reminders|alerts)(?:\s+(?:in|for)\s+(.{2,40}?))?$"#, "i"), |m| {
            Some(Intent::new("faith.ramadan", match m.get(1).filter(|s| !s.is_empty()) {
                Some(c) => obj! { "city" => c },
                None => obj! {},
            }))
        }),
        rule(js_re!(r#"^(?:(?:today'?s|the)\s+)?(?:prayer|salah|salat|namaz)\s+times(?:\s+(today|tomorrow))?(?:\s+(?:in|for)\s+(.{2,40}?))?(?:\s+(today|tomorrow))?$"#, "i"), |m| {
            let mut args = Map::new();
            if let Some(d) = day_arg(m, 1, 3) {
                args.insert("day".into(), json!(d));
            }
            if let Some(c) = m.get(2).filter(|s| !s.is_empty()) {
                args.insert("city".into(), json!(c));
            }
            Some(Intent::new("faith.times", args))
        }),
        rule(js_re!(r#"^(?:what time is|when is|when'?s|what time'?s)\s+((?:fajr|subh|dhuhr|zuhr|duhr|asr|maghrib|isha)|iftar|suhoor|sehri)(?:\s+(today|tomorrow))?(?:\s+in\s+(.{2,40}?))?(?:\s+(today|tomorrow))?$"#, "i"), |m| {
            let mut args = obj! { "which" => m.str(1).to_lowercase() };
            if let Some(d) = day_arg(m, 2, 4) {
                args.insert("day".into(), json!(d));
            }
            if let Some(c) = m.get(3).filter(|s| !s.is_empty()) {
                args.insert("city".into(), json!(c));
            }
            Some(Intent::new("faith.times", args))
        }),
        rule(js_re!(r#"^(?!.*\b(?:remind|reminders?|wedding|funeral|meeting|appointment)\b)(?=.*\b(?:service|mass|church|devotions?|devotional|prayers?|bible|quran|qur'an|worship|jumu'?ah|jummah|temple|puja|pooja|synagogue|shabbat|sabbath|candle lighting|havdalah|rosary|vespers|fellowship|satsang|gurdwara|kirtan|aarti|dhikr|zikr|tahajjud|novena|angelus|quiet time|meditation|sangha|mincha|maariv|shacharit)\b)(?=.*(?:^(?:every\s+)?(?:mon|tue|wed|thu|fri|sat|sun)[a-z]*\b|\b(?:daily|every|weekly|each|weekdays|weekends?)\b|\b(?:shabbat|sabbath|candle lighting|devotional|devotions|jumu'?ah|jummah|quiet time|havdalah)\b))(?=.*(?:\d{1,2}(?::\d{2})?\s*(?:am|pm)?\s*$|\bat\s+\d|\b(?:sunset|sundown|sunrise|dawn|nightfall)\b)).{3,100}$"#, "i"), |m| {
            Some(Intent::new("faith.practice", obj! { "text" => m.full() }))
        }),
        rule(js_re!(r#"^(?:stop|turn off|no more|end)\s+(?:the\s+|my\s+|all\s+(?:the\s+|my\s+)?)?(?:(faith|prayer|prayer time|salah|ramadan|suhoor|iftar|suhoor and iftar)\s+reminders|((?=[^]*\b(?:service|mass|church|devotions?|devotional|prayers?|bible|quran|qur'an|worship|jumu'?ah|jummah|temple|puja|pooja|synagogue|shabbat|sabbath|candle lighting|havdalah|rosary|vespers|fellowship|satsang|gurdwara|kirtan|aarti|dhikr|zikr|tahajjud|novena|angelus|quiet time|meditation|sangha|mincha|maariv|shacharit)\b).{2,50}?)\s+reminders?)$"#, "i"), |m| {
            Some(Intent::new("faith.stop", obj! { "which" => js_trim(m.get(1).or(m.get(2)).unwrap_or("")) }))
        }),
    ]);
    plugins::add_examples("faith.prayers", &["remind me of Fajr and Maghrib", "prayer reminders", "Fajr and Maghrib reminders", "prayer time reminders for fajr and isha", "all five prayer reminders in Kano"]);
    plugins::add_examples("faith.ramadan", &["suhoor and iftar reminders", "ramadan reminders"]);
    plugins::add_examples("faith.times", &["prayer times today", "prayer times in Nairobi", "when is maghrib", "what time is iftar"]);
    plugins::add_examples("faith.practice", &["Sunday service at 10", "Shabbat candle lighting Friday sunset", "daily devotional at 6am", "Friday prayers at 1pm"]);
    plugins::add_examples("faith.list", &["my faith reminders", "my prayer reminders"]);
    plugins::add_examples("faith.stop", &["stop the prayer reminders", "stop the ramadan reminders", "stop the Sunday service reminder"]);
    plugins::add_cues(
        "faith",
        &["prayer", "prayers", "pray", "fajr", "dhuhr", "asr", "maghrib", "isha", "salah", "ramadan", "suhoor", "iftar", "church", "service", "mass", "devotional", "shabbat", "candle lighting", "sabbath", "worship", "temple", "puja", "faith"],
    );
    plugins::add_capability(
        Card {
            key: "faith".into(),
            name: "Faith rhythms".into(),
            cues: ["prayer", "prayer times", "fajr", "maghrib", "ramadan", "suhoor", "iftar", "church", "service", "devotional", "shabbat", "sabbath", "faith", "worship"].map(String::from).to_vec(),
            what: "If you keep a practice, I can keep its rhythm: prayer times for your city with the reminders you choose, suhoor and iftar in Ramadan, or any practice you describe, at a time or at sunset where you live. Only when you ask.".into(),
            say: ["Fajr and Maghrib reminders", "Sunday service at 10", "Shabbat candle lighting Friday sunset", "prayer times today"].map(String::from).to_vec(),
            then: "I use your city (\"my city is ...\") for prayer times and sunsets. Say \"stop the prayer reminders\" or \"my faith reminders\" any time.".into(),
            limits: Some("Prayer times come from Aladhan's calculation for your location; your local mosque's timetable may differ by a few minutes.".into()),
        },
        "Your day",
    );

    plugins::add_brief_section("home_faith", 50.0, |db, user, now, _opts| async move {
        let kinds: Vec<String> = db
            .query("SELECT DISTINCT kind FROM home_faith WHERE user_id=$1 AND active AND kind IN ('prayer','ramadan')", params![user.id])
            .await?
            .iter()
            .map(|r| r.string("kind"))
            .collect();
        let hp = home_prefs(&user);
        let place = hp.get("place").and_then(place_of);
        let Some(place) = place.filter(|_| !kinds.is_empty()) else { return Ok(vec![]) };
        let date = fmt_l(&local(now, &place.tz), "%d-%m-%Y");
        let method = hp.get("prayerMethod").filter(|m| !m.is_null()).map(js_string).unwrap_or_default();
        let key = format!("aladhan:{},{}:{date}:{method}", to_fixed(place.lat, 3), to_fixed(place.lon, 3));
        let Some(t) = cache_get(&db, &key, 3 * 86_400_000, now).await?.map(Timings) else { return Ok(vec![]) };
        if kinds.iter().any(|k| k == "ramadan") && t.hijri9() {
            return Ok(vec![format!("Ramadan in {}: suhoor until Fajr at {}, iftar at {}.", place.name, t.t("Fajr"), t.t("Maghrib"))]);
        }
        Ok(if kinds.iter().any(|k| k == "prayer") {
            vec![format!("Prayer times in {}: {}.", place.name, PRAYERS.iter().filter(|p| t.has(p)).map(|p| format!("{p} {}", t.t(p))).collect::<Vec<_>>().join(", "))]
        } else {
            vec![]
        })
    });
}
