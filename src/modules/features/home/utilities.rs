//! Port of `lifeline-ts/src/modules/features/home/utilities.ts` (424 lines of TypeScript).
//!
//! Utilities and refills: gas cylinders, prepaid electricity, generator fuel and hours, water deliveries,
//! and power, water or internet cuts. It learns how long a refill lasts for this person, warns gently
//! a couple of days before the likely end (brief line, one ping), keeps the monthly cost in their own
//! currency, and turns cuts into hours of supply a week: plain evidence for a complaint, anywhere.

use super::util::{
    add_schemas, and_list, cap, day_word, fmt_l, home_prefs, local, parse_cost, ping_once, plural, set_home, start_of_month, plus_months,
    users_in, Cost, PingOpts,
};
use crate::base::chrono_nl::{self, Component, ParsingOption, ParsingReference};
use crate::base::money::{money, user_currency};
use crate::base::plugins::{self, Card};
use crate::base::scheduler;
use crate::prelude::*;
use chrono::Offset;

const WATCHED: [&str; 3] = ["gas", "power", "water"];
const DAY: i64 = 86_400_000;

fn word(k: &str) -> &'static str {
    match k {
        "gas" => "gas",
        "power" => "power units",
        "water" => "water",
        "fuel" => "generator fuel",
        _ => "undefined",
    }
}

fn out_word(k: &str) -> &'static str {
    match k {
        "power" => "power",
        "water" => "water",
        "internet" => "internet",
        _ => "undefined",
    }
}

fn days_ago(now: DateTime<Utc>, days: f64) -> DateTime<Utc> {
    from_ms((now.timestamp_millis() as f64 - days * DAY as f64) as i64)
}

/// One row of home_refills, read back.
#[derive(Debug, Clone)]
pub struct Refill {
    pub id: i64,
    pub kind: String,
    pub qty: Option<f64>,
    pub unit: Option<String>,
    pub cost: Option<f64>,
    pub currency: Option<String>,
    pub at: DateTime<Utc>,
    pub pinged: bool,
}

pub async fn refill_rows(db: &Db, user_id: i64, since: Option<DateTime<Utc>>) -> Result<Vec<Refill>> {
    let rows = db
        .query("SELECT id, kind, qty::text, unit, cost::text, currency, at, pinged FROM home_refills WHERE user_id=$1 AND ($2::timestamptz IS NULL OR at >= $2) ORDER BY at, id", params![user_id, since])
        .await?;
    Ok(rows
        .iter()
        .map(|r| Refill {
            id: r.int("id"),
            kind: r.string("kind"),
            qty: r.str("qty").map(|s| js_number(&s)),
            unit: r.str("unit"),
            cost: r.str("cost").map(|s| js_number(&s)),
            currency: r.str("currency"),
            at: r.time("at").unwrap_or_default(),
            pinged: r.flag("pinged"),
        })
        .collect())
}

/* ---------------- reading what people say ---------------- */

/// A time in the past ("6pm", "yesterday at 4", "this morning"), never pushed into tomorrow.
pub fn past_time(text: Option<&str>, tz: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let text = text.filter(|t| !t.is_empty())?;
    let offset = local(now, tz).offset().fix().local_minus_utc() / 60;
    let r = chrono_nl::parse(text, ParsingReference { instant: now, timezone: Some(offset) }, ParsingOption::default()).into_iter().next()?;
    let mut d = r.start.date();
    if d.timestamp_millis() > now.timestamp_millis() + 10 * 60_000 && !r.start.is_certain(Component::Day) {
        d -= Duration::milliseconds(DAY);
    }
    Some(d)
}

fn qty_re(kind: &str) -> Option<&'static JsRegex> {
    Some(match kind {
        "gas" => js_re!(r"(\d+(?:\.\d+)?)\s*(kg|kgs|kilos?)\b", "i"),
        "power" => js_re!(r"(\d+(?:\.\d+)?)\s*(kwh|units?)\b", "i"),
        "power_reading" => js_re!(r"(\d+(?:\.\d+)?)\s*(kwh|units?)?", "i"),
        "fuel" => js_re!(r"(\d+(?:\.\d+)?)\s*(l|litres?|liters?)\b", "i"),
        "water" => js_re!(r"(\d+(?:\.\d+)?)\s*(l|litres?|liters?|jerrycans?|drums?|tankers?)\b", "i"),
        "gen_run" => js_re!(r"(\d+(?:\.\d+)?)\s*(h|hrs?|hours?)\b", "i"),
        _ => return None,
    })
}

fn when_re() -> &'static JsRegex {
    js_re!(r"\b(today|yesterday|this morning|this evening|last night|tonight|on (?:mon|tue|wed|thu|fri|sat|sun)[a-z]*|(?:mon|tue|wed|thu|fri|sat|sun)[a-z]*|\d+ days? ago)\b", "i")
}

/* ---------------- forecasts ---------------- */

#[derive(Debug, Clone)]
pub struct Forecast {
    pub kind: String,
    pub last: Refill,
    pub end_at: DateTime<Utc>,
    pub avg_days: Option<f64>,
    pub per_day: Option<f64>,
}

fn avg(xs: &[f64]) -> f64 {
    xs.iter().sum::<f64>() / xs.len() as f64
}

fn last_n(xs: &[f64], n: usize) -> &[f64] {
    &xs[xs.len().saturating_sub(n)..]
}

/// How long a refill usually lasts here, and when this one likely ends. None until there's enough to say.
pub fn forecast(rows: &[Refill], kind: &str) -> Option<Forecast> {
    let ev: Vec<&Refill> = rows.iter().filter(|r| r.kind == kind).collect();
    let last = ev.last();
    let mut gaps: Vec<f64> = Vec::new();
    for i in 1..ev.len() {
        let d = (ev[i].at.timestamp_millis() - ev[i - 1].at.timestamp_millis()) as f64 / DAY as f64;
        if (1.0..=400.0).contains(&d) {
            gaps.push(d);
        }
    }
    let avg_days = if gaps.is_empty() { None } else { Some(avg(last_n(&gaps, 4))) };
    if kind == "power" {
        // Meter readings give a burn rate: units before, plus top-ups between, minus units after, over the days.
        let readings: Vec<&Refill> = rows.iter().filter(|r| r.kind == "power_reading" && r.qty.is_some()).collect();
        let mut rates: Vec<f64> = Vec::new();
        for i in 1..readings.len() {
            let (a, b) = (readings[i - 1], readings[i]);
            let days = (b.at.timestamp_millis() - a.at.timestamp_millis()) as f64 / DAY as f64;
            let added: f64 = rows.iter().filter(|r| r.kind == "power" && r.at > a.at && r.at <= b.at).map(|r| r.qty.unwrap_or(0.0)).sum();
            let used = a.qty.unwrap_or(0.0) + added - b.qty.unwrap_or(0.0);
            if days >= 0.25 && used > 0.0 {
                rates.push(used / days);
            }
        }
        if !rates.is_empty() {
            let per_day = avg(last_n(&rates, 3));
            let r = readings[readings.len() - 1];
            let mut bal = r.qty.unwrap_or(0.0);
            let mut t = r.at;
            for top in rows.iter().filter(|x| x.kind == "power" && x.at > r.at) {
                bal = (bal - per_day * ((top.at.timestamp_millis() - t.timestamp_millis()) as f64 / DAY as f64)).max(0.0) + top.qty.unwrap_or(0.0);
                t = top.at;
            }
            let latest = rows.iter().rfind(|x| x.kind == "power" || x.kind == "power_reading")?.clone();
            let end = t.timestamp_millis() as f64 + (bal / per_day) * DAY as f64;
            return Some(Forecast { kind: kind.into(), last: latest, end_at: from_ms(end as i64), avg_days, per_day: Some(per_day) });
        }
    }
    let last = last?;
    let avg_days = avg_days?;
    Some(Forecast { kind: kind.into(), last: (*last).clone(), end_at: from_ms((last.at.timestamp_millis() as f64 + avg_days * DAY as f64) as i64), avg_days: Some(avg_days), per_day: None })
}

fn lasts(f: &Forecast) -> String {
    match f.per_day.filter(|p| *p != 0.0 && !p.is_nan()) {
        Some(p) => format!("you use about {} units a day", js_num_str(round(p))),
        None => format!(
            "{} lasts you about {}",
            if f.kind == "gas" { "a cylinder" } else if f.kind == "water" { "a delivery" } else { "a top-up" },
            plural(js_round(f.avg_days.unwrap_or(f64::NAN)), "day")
        ),
    }
}

fn round(n: f64) -> f64 {
    if n >= 10.0 { js_round(n) } else { js_round(n * 10.0) / 10.0 }
}

/* ---------------- outages ---------------- */

#[derive(Debug, Clone)]
pub struct Outage {
    pub id: i64,
    pub kind: String,
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
}

async fn outages(db: &Db, user_id: i64, kind: &str, from: DateTime<Utc>) -> Result<Vec<Outage>> {
    let rows = db
        .query("SELECT id, kind, started_at, ended_at FROM home_outages WHERE user_id=$1 AND kind=$2 AND (ended_at IS NULL OR ended_at > $3) ORDER BY started_at", params![user_id, kind, from])
        .await?;
    Ok(rows
        .iter()
        .map(|r| Outage { id: r.int("id"), kind: r.string("kind"), started_at: r.time("started_at").unwrap_or_default(), ended_at: r.time("ended_at") })
        .collect())
}

/// Hours without supply in [from, to], the cuts that touched it and the longest one.
pub struct Supply {
    pub off: f64,
    pub total: f64,
    pub on: f64,
    pub pct: f64,
    pub cuts: Vec<Outage>,
    /// (when it started, hours)
    pub longest: Option<(DateTime<Utc>, f64)>,
}

pub fn supply(rows: &[Outage], from: DateTime<Utc>, to: DateTime<Utc>) -> Supply {
    let mut off = 0.0;
    let mut longest: Option<(DateTime<Utc>, f64)> = None;
    let cuts: Vec<Outage> = rows.iter().filter(|o| o.started_at < to && o.ended_at.unwrap_or(to) > from).cloned().collect();
    for o in &cuts {
        let s = o.started_at.timestamp_millis().max(from.timestamp_millis());
        let e = o.ended_at.unwrap_or(to).timestamp_millis().min(to.timestamp_millis());
        let h = ((e - s) as f64 / 3_600_000.0).max(0.0);
        off += h;
        if longest.is_none_or(|(_, lh)| h > lh) {
            longest = Some((o.started_at, h));
        }
    }
    let total = (to.timestamp_millis() - from.timestamp_millis()) as f64 / 3_600_000.0;
    let pct = if total != 0.0 { js_round(((total - off) / total) * 100.0) } else { 100.0 };
    Supply { off, total, on: total - off, pct, cuts, longest }
}

fn hrs(h: f64) -> String {
    if h < 1.0 { format!("{} minutes", js_num_str(js_round(h * 60.0).max(1.0))) } else { plural(js_round(h * 10.0) / 10.0, "hour") }
}

/// The copyable log for a complaint: generic wording, any provider, any country.
pub async fn outage_log(db: &Db, user: &User, kind: &str, days: f64, now: DateTime<Utc>) -> Result<String> {
    let from = days_ago(now, days);
    let rows = outages(db, user.id, kind, from).await?;
    let s = supply(&rows, from, now);
    let (f, t) = (local(from, &user.tz), local(now, &user.tz));
    if s.cuts.is_empty() {
        return Ok(format!("No {} cuts logged in the last {} days.", out_word(kind), js_num_str(days)));
    }
    let tail = &s.cuts[s.cuts.len().saturating_sub(14)..];
    let lines: Vec<String> = tail
        .iter()
        .map(|o| {
            let a = local(o.started_at, &user.tz);
            let b = o.ended_at.map(|e| local(e, &user.tz));
            let h = (o.ended_at.unwrap_or(now).timestamp_millis() - o.started_at.timestamp_millis()) as f64 / 3_600_000.0;
            let to = match b {
                Some(b) if b.date_naive() == a.date_naive() => fmt_l(&b, "%H:%M"),
                Some(b) => fmt_l(&b, "%a %H:%M"),
                None => "still off".into(),
            };
            format!("{}: off {} to {to} ({})", fmt_l(&a, "%a %-d %b"), fmt_l(&a, "%H:%M"), hrs(h))
        })
        .collect();
    let mut out = vec![format!("{} supply log, {} to {}", cap(out_word(kind)), fmt_l(&f, "%-d %b"), fmt_l(&t, "%-d %b %Y"))];
    out.extend(lines);
    out.push(format!(
        "Total: {} without {} across {}, {} of {} hours supplied ({}%).",
        hrs(s.off),
        out_word(kind),
        plural(s.cuts.len() as f64, "interruption"),
        js_num_str(js_round(s.on)),
        js_num_str(js_round(s.total)),
        js_num_str(s.pct)
    ));
    Ok(out.join("\n"))
}

/* ---------------- generator hours (also used by home jobs) ---------------- */

pub async fn gen_hours_since(db: &Db, user_id: i64, since: DateTime<Utc>, now: DateTime<Utc>) -> Result<f64> {
    let rows = db.query("SELECT qty::text, at FROM home_refills WHERE user_id=$1 AND kind='gen_run' AND at >= $2", params![user_id, since]).await?;
    Ok(rows.iter().fold(0.0, |s, r| {
        s + match r.str("qty") {
            Some(q) => js_number(&q),
            None => (24.0f64).min((now.timestamp_millis() as f64 - r.time("at").map(|t| t.timestamp_millis() as f64).unwrap_or(f64::NAN)) / 3_600_000.0),
        }
    }))
}

/* ---------------- actions ---------------- */

/// `${x}` for an optional string (undefined prints "undefined").
fn und(s: &Option<String>) -> String {
    s.clone().unwrap_or_else(|| "undefined".into())
}

fn qty_truthy(q: Option<f64>) -> bool {
    q.is_some_and(|x| x != 0.0 && !x.is_nan())
}

fn log_action() -> Action {
    Action::new("utility.log", 1, r#"Log a home utility refill or reading: kind 'gas' (cylinder, qty in kg), 'power' (prepaid electricity top-up, qty in kWh or units), 'power_reading' (units left on the meter), 'fuel' (generator fuel, litres), 'water' (a water delivery), 'gen_run' (generator ran for qty hours, or qty empty when it was just switched on), 'gen_off' (generator switched off). Optional cost and currency; 'text' is the person's own words, used to find quantity, cost and day."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"kind":{"type":"string","enum":["gas","power","power_reading","fuel","water","gen_run","gen_off"]},"qty":{"type":"number","minimum":0},"unit":{"type":"string","maxLength":12},"cost":{"type":"number","exclusiveMinimum":0},"currency":{"type":"string","minLength":3,"maxLength":3},"when":{"type":"string","maxLength":40},"text":{"type":"string","maxLength":200}},"required":["kind"]}"#)
        .run(|a, ctx| async move {
            let kind = a["kind"].as_str().unwrap_or("").to_string();
            let t = a.get("text").and_then(Value::as_str).unwrap_or("").to_string();
            let mut qty = a.get("qty").and_then(Value::as_f64);
            let mut unit = a.get("unit").and_then(Value::as_str).map(str::to_string);
            let rest = js_re!(r"^(?:.*?\b(?:gas|cylinder|bottle|generator|gen|genset|electricity|power|light|meter|prepaid|delivery|tanker))\b", "i").replace(&t, "");
            let q = qty_re(&kind).and_then(|re| re.exec(&if kind == "power_reading" { js_re!(r"^\D+").replace(&t, "") } else { t.clone() }));
            if let (None, Some(q)) = (qty, &q) {
                qty = Some(js_number(q.str(1)));
                if unit.is_none() {
                    unit = q.get(2).map(|u| {
                        let u = u.to_lowercase();
                        let u = js_re!(r"^kgs?$|^kilos?$").replace(&u, "kg");
                        let u = js_re!(r"^liters?$|^litres?$").replace(&u, "litres");
                        let u = js_re!(r"^l$").replace(&u, "litres");
                        let u = js_re!(r"^units?$").replace(&u, "units");
                        js_re!(r"^kwh$").replace(&u, "kWh")
                    });
                }
            }
            let cost = a.get("cost").and_then(Value::as_f64).filter(|c| *c != 0.0 && !c.is_nan());
            let c: Option<Cost> = match cost {
                Some(amount) => {
                    let cur = a.get("currency").and_then(Value::as_str).unwrap_or("").to_uppercase();
                    Some(Cost { amount, currency: if cur.is_empty() { user_currency(&ctx.user) } else { cur } })
                }
                None if kind == "power_reading" || kind == "gen_off" => None,
                None => parse_cost(if rest.is_empty() { &t } else { &rest }, &ctx.user),
            };
            let when_word: Option<String> = a.get("when").and_then(Value::as_str).map(str::to_string).or_else(|| when_re().exec(&t).map(|m| m.full().to_string()));
            let said = if js_re!(r"^(?:today|tonight|this (?:morning|evening))$", "i").test(when_word.as_deref().unwrap_or("")) {
                None
            } else {
                past_time(when_word.as_deref(), &ctx.user.tz, ctx.now)
            };
            let at = match said {
                Some(s) if s < ctx.now => s,
                _ => ctx.now,
            };

            if kind == "gen_off" {
                let Some(open) = ctx.db.one("SELECT id, at FROM home_refills WHERE user_id=$1 AND kind='gen_run' AND qty IS NULL ORDER BY at DESC LIMIT 1", params![ctx.user.id]).await? else {
                    return Ok(ActionResult::reply("I didn't have the generator down as on. Say \"ran the generator 4 hours\" to log a run."));
                };
                let opened = open.time("at").map(|t| t.timestamp_millis() as f64).unwrap_or(f64::NAN);
                let h = (24.0f64).min((at.timestamp_millis() as f64 - opened) / 3_600_000.0).max(0.0);
                ctx.db.query("UPDATE home_refills SET qty=$2, unit='hours' WHERE id=$1", params![open.get("id").to_json(), js_round(h * 100.0) / 100.0]).await?;
                return Ok(ActionResult::reply(format!("Generator off after {}.", hrs(h))).with_undo(json!({ "reopen": open.get("id").to_json() })));
            }
            if kind == "gen_run" && qty.is_none() {
                let open = ctx.db.one("SELECT id FROM home_refills WHERE user_id=$1 AND kind='gen_run' AND qty IS NULL AND at > $2", params![ctx.user.id, ctx.now - Duration::milliseconds(DAY)]).await?;
                if open.is_some() {
                    return Ok(ActionResult::reply("The generator's already on in my notes. Say \"generator off\" when it stops."));
                }
            }
            if kind == "power_reading" && qty.is_none() {
                bail!("I didn't catch the number on the meter. How many units are left?");
            }
            let row = ctx
                .db
                .one(
                    "INSERT INTO home_refills (user_id, kind, qty, unit, cost, currency, at) VALUES ($1,$2,$3,$4,$5,$6,$7) RETURNING id",
                    params![
                        ctx.user.id,
                        kind.clone(),
                        qty,
                        unit.clone().or_else(|| if kind == "gen_run" { Some("hours".to_string()) } else { None }),
                        c.as_ref().map(|c| c.amount),
                        c.as_ref().map(|c| c.currency.clone()),
                        at
                    ],
                )
                .await?;
            let undo = json!({ "id": row.map(|r| r.get("id").to_json()).unwrap_or(Value::Null) });
            let cost_bit = c.as_ref().map(|c| format!(" for {}", money(c.amount, &c.currency))).unwrap_or_default();
            let when = if (at.timestamp_millis() - ctx.now.timestamp_millis()).abs() > 6 * 3_600_000 {
                format!(" {}", day_word(&local(at, &ctx.user.tz), &local(ctx.now, &ctx.user.tz)))
            } else {
                String::new()
            };
            if kind == "gen_run" {
                return Ok(ActionResult::reply(match qty {
                    Some(q) => format!("Generator, {}{when}. I count these toward its service.", hrs(q)),
                    None => "Generator on. Say \"generator off\" when it stops and I'll log the hours.".to_string(),
                })
                .with_undo(undo));
            }

            let rows = refill_rows(&ctx.db, ctx.user.id, Some(ctx.now - Duration::milliseconds(400 * DAY))).await?;
            if kind == "power_reading" {
                let f = forecast(&rows, "power");
                let left = match f.as_ref().filter(|f| f.per_day.is_some_and(|p| p != 0.0 && !p.is_nan())) {
                    Some(f) => format!(
                        " At your pace that's about {} left.",
                        plural(js_round((f.end_at.timestamp_millis() - ctx.now.timestamp_millis()) as f64 / DAY as f64).max(0.0), "day")
                    ),
                    None => " Tell me the units again in a day or two and I'll learn how fast you use them.".to_string(),
                };
                return Ok(ActionResult::reply(format!("{} units on the meter.{left}", js_num_str(round(qty.unwrap_or(f64::NAN))))).with_undo(undo));
            }
            let what = match kind.as_str() {
                "gas" => format!(
                    "Gas{}",
                    if qty_truthy(qty) {
                        format!(", {}{}", js_num_str(qty.unwrap_or(0.0)), if unit.as_deref() == Some("kg") { "kg".to_string() } else { format!(" {}", und(&unit)) })
                    } else {
                        String::new()
                    }
                ),
                "power" => format!("Power{}", if qty_truthy(qty) { format!(", {} {}", js_num_str(round(qty.unwrap_or(0.0))), unit.clone().unwrap_or_else(|| "units".into())) } else { String::new() }),
                "fuel" => format!("Generator fuel{}", if qty_truthy(qty) { format!(", {} {}", js_num_str(round(qty.unwrap_or(0.0))), unit.clone().unwrap_or_else(|| "litres".into())) } else { String::new() }),
                _ => format!("Water delivery{}", if qty_truthy(qty) { format!(", {} {}", js_num_str(round(qty.unwrap_or(0.0))), unit.clone().unwrap_or_else(|| "litres".into())) } else { String::new() }),
            };
            let mut next = String::new();
            if WATCHED.contains(&kind.as_str()) {
                let f = forecast(&rows, &kind);
                let count = rows.iter().filter(|r| r.kind == kind).count();
                match f.filter(|f| f.avg_days.is_some_and(|d| d != 0.0 && !d.is_nan())) {
                    Some(f) => {
                        next = format!(
                            " {}, so I'd expect the next one around {}. I'll mention it a couple of days before; say \"stop the {kind} reminders\" if you'd rather I didn't.",
                            cap(&lasts(&f)),
                            fmt_l(&local(f.end_at, &ctx.user.tz), "%a %-d %b")
                        )
                    }
                    None if count == 1 => {
                        next = format!(
                            " After the next {} I'll know how long one lasts you and can warn you before it runs out.",
                            if kind == "gas" { "refill" } else if kind == "power" { "top-up" } else { "delivery" }
                        )
                    }
                    None => {}
                }
            }
            Ok(ActionResult::reply(format!("{what}{cost_bit}{when}, logged.{next}")).with_undo(undo))
        })
        .undo(|p, ctx| async move {
            if truthy(&p["reopen"]) {
                ctx.db.query("UPDATE home_refills SET qty=NULL WHERE id=$1 AND user_id=$2", params![&p["reopen"], ctx.user.id]).await?;
                return Ok("Taken back. The generator's on again in my notes.".to_string());
            }
            ctx.db.query("DELETE FROM home_refills WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Taken off the log.".to_string())
        })
}

fn outage_action() -> Action {
    Action::new("utility.outage", 1, r#"Log a cut in the person's own power, water or internet supply: state 'off' (it just went, optional 'since'), 'on' (it's back, optional 'since'), or 'range' with 'from' and 'to' (a cut that already ended, like 'from 6pm to 11pm'). For their own record of hours of supply; never shared."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"kind":{"type":"string","enum":["power","water","internet"]},"state":{"type":"string","enum":["off","on","range"]},"from":{"type":"string","maxLength":40},"to":{"type":"string","maxLength":40},"since":{"type":"string","maxLength":40}},"required":["kind","state"]}"#)
        .run(|a, ctx| async move {
            let kind = a["kind"].as_str().unwrap_or("").to_string();
            let state = a["state"].as_str().unwrap_or("");
            let (tz, now, w) = (ctx.user.tz.clone(), ctx.now, out_word(&kind));
            let arg = |k: &str| a.get(k).and_then(Value::as_str).map(str::to_string);
            let open = ctx.db.one("SELECT id, started_at FROM home_outages WHERE user_id=$1 AND kind=$2 AND ended_at IS NULL ORDER BY started_at DESC LIMIT 1", params![ctx.user.id, kind.clone()]).await?;
            if state == "range" {
                let (from_s, to_s) = (arg("from"), arg("to"));
                let day = when_re().exec(&format!("{} {}", to_s.as_deref().unwrap_or(""), from_s.as_deref().unwrap_or(""))).map(|m| m.full().to_string()).unwrap_or_default();
                let bare = |s: &Option<String>| js_trim(&when_re().replace(s.as_deref().unwrap_or(""), "")).to_string();
                let s_text = js_trim(&format!("{} {day}", bare(&from_s))).to_string();
                let e_text = js_trim(&format!("{} {day}", bare(&to_s))).to_string();
                let (Some(mut s), Some(mut e)) = (past_time(Some(&s_text), &tz, now), past_time(Some(&e_text), &tz, now)) else {
                    bail!("I couldn't read the times in that. Say it like \"power cut from 6pm to 11pm\".");
                };
                if e <= s {
                    if s > now {
                        s -= Duration::milliseconds(DAY);
                    } else {
                        e += Duration::milliseconds(DAY);
                    }
                }
                if e > now && s < now && day.is_empty() {
                    e = now;
                }
                let row = ctx.db.one("INSERT INTO home_outages (user_id, kind, started_at, ended_at) VALUES ($1,$2,$3,$4) RETURNING id", params![ctx.user.id, kind.clone(), s, e]).await?;
                let (sl, el) = (local(s, &tz), local(e, &tz));
                return Ok(ActionResult::reply(format!(
                    "{} cut {}, {} to {} ({}), logged. Say \"{kind} this week\" for your hours of supply.",
                    cap(w),
                    day_word(&sl, &local(now, &tz)),
                    fmt_l(&sl, "%H:%M"),
                    fmt_l(&el, "%H:%M"),
                    hrs((e.timestamp_millis() - s.timestamp_millis()) as f64 / 3_600_000.0)
                ))
                .with_undo(json!({ "del": row.map(|r| r.get("id").to_json()).unwrap_or(Value::Null) })));
            }
            if state == "off" {
                if let Some(open) = &open {
                    let since = open.time("started_at").map(|t| fmt_l(&local(t, &tz), "%H:%M")).unwrap_or_else(|| "Invalid DateTime".into());
                    return Ok(ActionResult::reply(format!("I already have {w} off since {since}. Say \"{} is back\" when it returns.", if kind == "power" { "power" } else { &kind })));
                }
                let s = past_time(arg("since").as_deref(), &tz, now).unwrap_or(now);
                let row = ctx.db.one("INSERT INTO home_outages (user_id, kind, started_at) VALUES ($1,$2,$3) RETURNING id", params![ctx.user.id, kind.clone(), s]).await?;
                return Ok(ActionResult::reply(format!("{} off since {}, noted. Say \"{kind} is back\" when it returns and I'll count the hours.", cap(w), fmt_l(&local(s, &tz), "%H:%M")))
                    .with_undo(json!({ "del": row.map(|r| r.get("id").to_json()).unwrap_or(Value::Null) })));
            }
            let Some(open) = open else {
                return Ok(ActionResult::reply(format!("Good. I didn't have {w} down as off; say \"{kind} cut from 6pm to 11pm\" to log one after the fact.")));
            };
            let e = past_time(arg("since").as_deref(), &tz, now).unwrap_or(now);
            ctx.db.query("UPDATE home_outages SET ended_at=$2 WHERE id=$1", params![open.get("id").to_json(), e]).await?;
            let h = (e.timestamp_millis() as f64 - open.time("started_at").map(|t| t.timestamp_millis() as f64).unwrap_or(f64::NAN)) / 3_600_000.0;
            let from = now - Duration::milliseconds(7 * DAY);
            let st = supply(&outages(&ctx.db, ctx.user.id, &kind, from).await?, from, now);
            Ok(ActionResult::reply(format!("{} back after {}. This week so far: {}% supply, {} without.", cap(w), hrs(h), js_num_str(st.pct), hrs(st.off)))
                .with_undo(json!({ "reopen": open.get("id").to_json() })))
        })
        .undo(|p, ctx| async move {
            if truthy(&p["reopen"]) {
                ctx.db.query("UPDATE home_outages SET ended_at=NULL WHERE id=$1 AND user_id=$2", params![&p["reopen"], ctx.user.id]).await?;
                return Ok("Taken back. It's down as off again.".to_string());
            }
            ctx.db.query("DELETE FROM home_outages WHERE id=$1 AND user_id=$2", params![&p["del"], ctx.user.id]).await?;
            Ok("Taken off the log.".to_string())
        })
}

async fn overview(db: &Db, user: &User, now: DateTime<Utc>) -> Result<String> {
    let rows = refill_rows(db, user.id, Some(now - Duration::milliseconds(400 * DAY))).await?;
    let tz = &user.tz;
    let l = local(now, tz);
    let mut lines: Vec<String> = Vec::new();
    for k in ["gas", "power", "fuel", "water"] {
        let Some(last) = rows.iter().rfind(|r| r.kind == k) else { continue };
        let f = if k == "fuel" { None } else { forecast(&rows, k) };
        let qty = if qty_truthy(last.qty) {
            let u = if last.unit.as_deref() == Some("kg") { "kg".to_string() } else { format!(" {}", last.unit.clone().unwrap_or_default()).trim_end().to_string() };
            format!(" ({}{u})", js_num_str(round(last.qty.unwrap_or(0.0))))
        } else {
            String::new()
        };
        let verb = match k {
            "gas" => "refilled",
            "power" => "topped up",
            "fuel" => "filled",
            _ => "delivered",
        };
        let last_bit = format!("last {verb} {}{qty}", day_word(&local(last.at, tz), &l));
        let ahead = match &f {
            Some(f) if f.end_at < now => "; it may have run out by now".to_string(),
            Some(f) => format!("; {}, so around {}", lasts(f), fmt_l(&local(f.end_at, tz), "%a %-d %b")),
            None => String::new(),
        };
        lines.push(format!("{}: {last_bit}{ahead}.", cap(if word(k) == "power units" { "power" } else { word(k) })));
    }
    let gen_h = gen_hours_since(db, user.id, start_of_month(&l).with_timezone(&Utc), now).await?;
    if gen_h > 0.0 {
        lines.push(format!("Generator: {} run this month.", hrs(gen_h)));
    }
    // Money: this month, and the monthly average over the months before it, per currency.
    let month = start_of_month(&l).with_timezone(&Utc);
    let spend = db
        .query(
            "SELECT currency, SUM(CASE WHEN at >= $2 THEN cost ELSE 0 END)::text AS this, SUM(CASE WHEN at < $2 THEN cost ELSE 0 END)::text AS before,
            COUNT(DISTINCT CASE WHEN at < $2 THEN to_char(at AT TIME ZONE $3, 'YYYY-MM') END)::text AS months
       FROM home_refills WHERE user_id=$1 AND cost IS NOT NULL AND at >= $4 GROUP BY currency ORDER BY SUM(cost) DESC",
            params![user.id, month, tz.clone(), plus_months(&start_of_month(&l), -6).with_timezone(&Utc)],
        )
        .await?;
    if !spend.is_empty() {
        let bits: Vec<String> = spend
            .iter()
            .take(2)
            .map(|s| {
                let cur = s.string("currency");
                let months = s.num("months");
                let before = if months != 0.0 && !months.is_nan() {
                    format!(" (about {} a month before)", money(js_round(s.num("before") / months), &cur))
                } else {
                    String::new()
                };
                format!("{}{before}", money(s.num("this"), &cur))
            })
            .collect();
        lines.push(format!("This month on utilities: {}.", bits.join(", and ")));
    }
    let from = now - Duration::milliseconds(7 * DAY);
    for k in ["power", "water", "internet"] {
        let st = supply(&outages(db, user.id, k, from).await?, from, now);
        if !st.cuts.is_empty() {
            lines.push(format!("{} this week: {}% supply, {} without. Say \"{k} this week\" for the log.", cap(out_word(k)), js_num_str(st.pct), hrs(st.off)));
        }
    }
    if lines.is_empty() {
        return Ok("Nothing logged yet. Tell me when you refill, like \"refilled the gas 12.5kg for 15000\", \"topped up 50 kWh of electricity\" or \"power cut from 6pm to 11pm\", and I'll learn how long things last and what they cost.".to_string());
    }
    lines.truncate(7);
    Ok(lines.join("\n"))
}

fn show_action() -> Action {
    Action::new("utility.show", 1, r#"Show the person's utilities: refills, when gas or prepaid power will likely run out, monthly cost, and hours of supply. 'focus' power, water or internet shows that supply over 'days' (default 7) with a copyable log for a complaint to the provider."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"focus":{"type":"string","enum":["power","water","internet","gas"]},"days":{"type":"integer","minimum":1,"maximum":92}}}"#)
        .run(|a, ctx| async move {
            let focus = a.get("focus").and_then(Value::as_str).filter(|s| !s.is_empty());
            let Some(focus) = focus.filter(|f| *f != "gas") else {
                return Ok(ActionResult::reply(overview(&ctx.db, &ctx.user, ctx.now).await?));
            };
            let days = a.get("days").and_then(Value::as_f64).unwrap_or(7.0);
            let from = days_ago(ctx.now, days);
            let st = supply(&outages(&ctx.db, ctx.user.id, focus, from).await?, from, ctx.now);
            let w = out_word(focus);
            let span = if days == 7.0 {
                "this week".to_string()
            } else if (28.0..=31.0).contains(&days) {
                "this month".to_string()
            } else {
                format!("over the last {} days", js_num_str(days))
            };
            if st.cuts.is_empty() {
                return Ok(ActionResult::reply(format!("No {w} cuts logged {span}. When it goes, say \"{focus} is out\", and \"{focus} is back\" when it returns.")));
            }
            let longest = match st.longest {
                Some((at, hours)) if st.cuts.len() > 1 => format!(" Longest: {}, {}.", fmt_l(&local(at, &ctx.user.tz), "%a %-d %b"), hrs(hours)),
                _ => String::new(),
            };
            Ok(ActionResult::reply(format!(
                "{} {span}: off for {} across {}, so about {} of {} hours of supply ({}%).{longest}",
                cap(w),
                hrs(st.off),
                plural(st.cuts.len() as f64, "cut"),
                js_num_str(js_round(st.on)),
                js_num_str(js_round(st.total)),
                js_num_str(st.pct)
            ))
            .with_buttons(vec![Button::new("Copy the log", format!("hm:log:{focus}:{}", js_num_str(days)))]))
        })
}

fn quiet_of(u: &User) -> Map<String, Value> {
    match home_prefs(u).get("quiet") {
        Some(Value::Object(m)) => m.clone(),
        _ => Map::new(),
    }
}

fn stop_action() -> Action {
    Action::new("utility.stop", 1, r#"Turn the gentle 'running out soon' warnings for gas, power or water on or off ('all' for every kind). The log itself stays."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"kind":{"type":"string","enum":["gas","power","water","all"]},"on":{"type":"boolean"}},"required":["kind"]}"#)
        .run(|a, mut ctx| async move {
            let kind = a["kind"].as_str().unwrap_or("").to_string();
            let on = a.get("on").and_then(Value::as_bool).unwrap_or(false);
            let mut quiet = quiet_of(&ctx.user);
            let prev = quiet.clone();
            let kinds: Vec<&str> = if kind == "all" { WATCHED.to_vec() } else { vec![kind.as_str()] };
            for k in kinds {
                quiet.insert(k.to_string(), Value::Bool(!on));
            }
            set_home(&ctx.db, &mut ctx.user, obj! { "quiet" => quiet }).await?;
            let what = if kind == "all" { "running-out warnings".to_string() } else { format!("{} reminders", word(&kind)) };
            Ok(ActionResult::reply(if on {
                format!("{} are back on. I'll mention it a couple of days before.", cap(&what))
            } else {
                format!("No more {what}. I'll keep the log; say \"start the {} reminders\" to have them back.", if kind == "all" { "utility" } else { &kind })
            })
            .with_undo(json!({ "prev": prev })))
        })
        .undo(|p, mut ctx| async move {
            set_home(&ctx.db, &mut ctx.user, obj! { "quiet" => &p["prev"] }).await?;
            Ok("Put back as it was.".to_string())
        })
}

/* ---------------- words ---------------- */

fn out_kind(w: &str) -> &'static str {
    if js_re!(r"^(?:water)$", "i").test(w) {
        "water"
    } else if js_re!(r"^(?:internet|wi-?fi|network|broadband)$", "i").test(w) {
        "internet"
    } else {
        "power"
    }
}

fn first<'a>(m: &'a Caps, idx: &[usize]) -> Option<&'a str> {
    idx.iter().find_map(|&i| m.get(i))
}

/* ---------------- the brief and the one ping ---------------- */

async fn watch_list(db: &Db, user: &User, now: DateTime<Utc>) -> Result<Vec<Forecast>> {
    let quiet = quiet_of(user);
    let rows = refill_rows(db, user.id, Some(now - Duration::milliseconds(400 * DAY))).await?;
    Ok(WATCHED.iter().filter(|k| !quiet.get(**k).is_some_and(truthy)).filter_map(|k| forecast(&rows, k)).collect())
}

fn end_line(fs: &[Forecast], tz: &str, now: DateTime<Utc>) -> String {
    let l = local(now, tz);
    let bits: Vec<String> = fs
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let name = if i == 0 { cap(word(&f.kind)) } else { word(&f.kind).to_string() };
            let state = if f.end_at < now {
                "may have run out".to_string()
            } else {
                let dw = day_word(&local(f.end_at, tz), &l);
                format!("may run out {}", if dw == "today" { "today".to_string() } else { format!("around {dw}") })
            };
            format!("{name} {state}")
        })
        .collect();
    format!("{}{}.", and_list(&bits), if fs.len() == 1 { format!("; {}", lasts(&fs[0])) } else { String::new() })
}

fn days_left(f: &Forecast, now: DateTime<Utc>) -> f64 {
    (f.end_at.timestamp_millis() - now.timestamp_millis()) as f64 / DAY as f64
}

/// Buttons from the ping: "hm:ref:gas" logs a refill like the last one, "hm:quiet:gas" stops the warnings, "hm:log:power:7" sends the log.
pub async fn utility_button(db: &Db, user: &mut User, parts: &[String], now: DateTime<Utc>) -> Result<Option<String>> {
    let kind = parts.first().map(String::as_str).unwrap_or("");
    let a = parts.get(1).map(String::as_str).unwrap_or("");
    let b = parts.get(2).map(String::as_str);
    if kind == "ref" && WATCHED.contains(&a) {
        let last = db.one("SELECT qty::text, unit FROM home_refills WHERE user_id=$1 AND kind=$2 ORDER BY at DESC LIMIT 1", params![user.id, a]).await?;
        db.query(
            "INSERT INTO home_refills (user_id, kind, qty, unit, at) VALUES ($1,$2,$3,$4,$5)",
            params![user.id, a, last.as_ref().and_then(|r| r.str("qty")), last.as_ref().and_then(|r| r.str("unit")), now],
        )
        .await?;
        return Ok(Some(format!(
            "{} logged for today. Tell me the cost any time, like \"{} for 15000\".",
            cap(if a == "power" { "power top-up" } else if a == "gas" { "gas refill" } else { "water delivery" }),
            if a == "gas" { "gas refill" } else if a == "power" { "topped up electricity" } else { "water delivery" }
        )));
    }
    if kind == "quiet" && WATCHED.contains(&a) {
        let mut quiet = quiet_of(user);
        quiet.insert(a.to_string(), Value::Bool(true));
        set_home(db, user, obj! { "quiet" => quiet }).await?;
        return Ok(Some(format!("No more {} reminders. The log stays; say \"start the {a} reminders\" to have them back.", word(a))));
    }
    if kind == "log" && ["power", "water", "internet"].contains(&a) {
        let n = b.map(js_number).unwrap_or(f64::NAN);
        let days = (92.0f64).min((1.0f64).max(if n != 0.0 && !n.is_nan() { n } else { 7.0 }));
        return Ok(Some(format!("```\n{}\n```", outage_log(db, user, a, days, now).await?)));
    }
    Ok(None)
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    add_schemas(
        "CREATE TABLE IF NOT EXISTS home_refills (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), kind TEXT NOT NULL, qty NUMERIC, unit TEXT, cost NUMERIC, currency TEXT, at TIMESTAMPTZ NOT NULL DEFAULT now(), pinged BOOLEAN NOT NULL DEFAULT false);
CREATE INDEX IF NOT EXISTS home_refills_user ON home_refills(user_id, kind, at);
CREATE TABLE IF NOT EXISTS home_outages (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), kind TEXT NOT NULL, started_at TIMESTAMPTZ NOT NULL, ended_at TIMESTAMPTZ);
CREATE INDEX IF NOT EXISTS home_outages_user ON home_outages(user_id, kind, started_at)",
    );

    crate::policy::registry::register(vec![log_action(), outage_action(), show_action(), stop_action()]);

    let text = |kind: &'static str| move |m: &Caps| Some(Intent::new("utility.log", obj! { "kind" => kind, "text" => m.full() }));
    plugins::add_rules(vec![
        // gas
        rule(js_re!(r#"^(?:i\s+)?(?:just\s+)?(?:refilled|refill|changed|swapped|replaced|bought|got)\s+(?:the\s+|my\s+|a\s+|an\s+)?(?:new\s+)?(?:\d+(?:\.\d+)?\s*kg\s+)?(?:cooking\s+)?gas(?:\s+(?:cylinder|bottle|tank))?\b.*$"#, "i"), text("gas")),
        rule(js_re!(r#"^(?:new\s+)?(?:\d+(?:\.\d+)?\s*kg\s+)?(?:cooking\s+)?gas\s+(?:cylinder\s+|bottle\s+)?(?:refill(?:ed)?|changed|bought|delivered)\b.*$|^new\s+(?:\d+(?:\.\d+)?\s*kg\s+)?gas\s+(?:cylinder|bottle)\b.*$"#, "i"), text("gas")),
        // prepaid power
        rule(js_re!(r#"^(?:i\s+)?(?:just\s+)?(?:topped up|top up|recharged|loaded|bought|got|paid for)\s+(?:the\s+|my\s+)?(?:\d+(?:\.\d+)?\s*(?:kwh|units?)\s+(?:of\s+)?)?(?:electricity|power|light|prepaid|meter|nepa)(?:\s+(?:units?|meter|token))?\b.*$|^(?:i\s+)?(?:just\s+)?(?:topped up|recharged|loaded|bought|got)\s+\d+(?:\.\d+)?\s*(?:kwh|units)\b.*$"#, "i"), text("power")),
        rule(js_re!(r#"^(?:my\s+)?(?:power|electricity|light|meter|prepaid)\s+(?:units?\s+|balance\s+|meter\s+)?(?:is\s+|are\s+|at\s+|left:?\s+|reads\s+|now\s+|on\s+)+(\d+(?:\.\d+)?)\s*(?:kwh|units?)?(?:\s+left)?$|^(\d+(?:\.\d+)?)\s*(?:kwh|units?)\s+left(?:\s+on\s+(?:the\s+|my\s+)?meter)?$"#, "i"), |m| {
            Some(Intent::new("utility.log", obj! { "kind" => "power_reading", "qty" => first(m, &[1, 2]).map(js_number).unwrap_or(f64::NAN), "unit" => "units" }))
        }),
        // generator
        rule(js_re!(r#"^(?:i\s+)?(?:filled|fuelled|fueled|topped up|refuelled|refueled)\s+(?:up\s+)?(?:the\s+|my\s+)?(?:generator|gen|genset)\b.*$|^(?:i\s+)?(?:put|bought|got)\s+\d+(?:\.\d+)?\s*(?:l|litres?|liters?)\s+(?:of\s+)?(?:diesel|petrol|fuel|gas)?\s*(?:in|into|for)\s+(?:the\s+|my\s+)?(?:generator|gen|genset)\b.*$"#, "i"), text("fuel")),
        rule(js_re!(r#"^(?:i\s+)?(?:ran|used|run)\s+(?:the\s+|my\s+)?(?:generator|gen|genset)\s+(?:for\s+)?(\d+(?:\.\d+)?)\s*(?:h|hrs?|hours?)(?:\s+(today|yesterday|last night))?$"#, "i"), |m| {
            Some(Intent::new("utility.log", obj! { "kind" => "gen_run", "qty" => js_number(m.str(1)), "unit" => "hours", "when" => m.s(2).filter(|s| !s.is_empty()) }))
        }),
        rule(js_re!(r#"^(?:the\s+)?(?:generator|gen|genset)\s+(?:is\s+)?(on|off)$|^(?:i\s+)?(?:turned|switched|put)\s+(on|off)\s+the\s+(?:generator|gen|genset)$|^(?:i\s+)?(?:turned|switched)\s+the\s+(?:generator|gen|genset)\s+(on|off)$"#, "i"), |m| {
            Some(Intent::new("utility.log", obj! { "kind" => if first(m, &[1, 2, 3]).unwrap_or("").to_lowercase() == "on" { "gen_run" } else { "gen_off" } }))
        }),
        // water deliveries
        rule(js_re!(r#"^(?:(?:we|i)\s+(?:got|had)\s+(?:a\s+)?)?water\s+(?:delivery|tanker|truck|delivered|came|refill(?:ed)?)\b.*$|^(?:the\s+)?water\s+tanker\s+came\b.*$"#, "i"), text("water")),
        // cuts in my own supply (a neighbourhood name, "in Rumuola", is the circle alert instead)
        rule(js_re!(r#"^(?:the\s+)?(power|light|electricity|nepa|current|water|internet|wi-?fi|network|broadband)\s+(?:was\s+|went\s+)?(?:cut|out|off|gone|down)\s+(?:from\s+|between\s+)(.+?)\s+(?:to|till|until|and)\s+(.+?)$|^no\s+(power|light|electricity|nepa|current|water|internet|wi-?fi|network|broadband)\s+from\s+(.+?)\s+(?:to|till|until)\s+(.+?)$"#, "i"), |m| {
            Some(Intent::new("utility.outage", obj! { "kind" => out_kind(first(m, &[1, 4]).unwrap_or("")), "state" => "range", "from" => first(m, &[2, 5]), "to" => first(m, &[3, 6]) }))
        }),
        rule(js_re!(r#"^(?:the\s+)?(power|light|electricity|nepa|current|water|internet|wi-?fi|network|broadband)\s+(?:is\s+|has\s+|just\s+)*(?:out|off|gone|down|cut|gone off|went off|been cut)(?:\s+(?:since|from)\s+(?!.*\bin\s)(.+))?$|^no\s+(power|light|electricity|nepa|current|water|internet|wi-?fi|network|broadband)(?:\s+since\s+(.+))?$|^(power|light|electricity|nepa|current|water|internet|wi-?fi|network|broadband)\s+(?:cut|outage)$"#, "i"), |m| {
            Some(Intent::new("utility.outage", obj! { "kind" => out_kind(first(m, &[1, 3, 5]).unwrap_or("")), "state" => "off", "since" => first(m, &[2, 4]).filter(|s| !s.is_empty()) }))
        }),
        rule(js_re!(r#"^(?:the\s+)?(power|light|electricity|nepa|current|water|internet|wi-?fi|network|broadband)\s+(?:is\s+|has\s+|just\s+)*(?:back|restored|came back|come back|returned)(?:\s+on)?(?:\s+(?:at|since)\s+(.+))?$|^(?:they(?:'ve| have)?\s+)?brought\s+(?:the\s+)?light(?:\s+back)?$"#, "i"), |m| {
            Some(Intent::new("utility.outage", obj! { "kind" => match m.get(1).filter(|s| !s.is_empty()) { Some(k) => out_kind(k), None => "power" }, "state" => "on", "since" => m.s(2).filter(|s| !s.is_empty()) }))
        }),
        // views
        rule(js_re!(r#"^(?:show\s+)?(?:my\s+)?(?:utilities|utility (?:costs|bills|log)|refills)$|^when will (?:my|the) (?:gas|power|electricity|light|units) run out$|^(?:my|how'?s my) gas$"#, "i"), |_| Some(Intent::bare("utility.show"))),
        // "water this week" is drinking water (measures); the supply needs the word "supply".
        rule(js_re!(r#"^(?:my\s+|show\s+my\s+)?(?:(power|light|electricity|nepa|current|internet|wi-?fi|network|broadband)\s+(?:supply\s+)?|(water)\s+supply\s+)(this week|this month|report|log|hours)$|^(?:how many\s+)?hours of (power|light|electricity|nepa|current|water|internet|wi-?fi|network|broadband)(?:\s+supply)?(\s+this week|\s+this month)?$"#, "i"), |m| {
            Some(Intent::new("utility.show", obj! { "focus" => out_kind(first(m, &[1, 2, 4]).unwrap_or("")), "days" => if js_re!(r"month", "i").test(first(m, &[3, 5]).unwrap_or("")) { 30i64 } else { 7 } }))
        }),
        rule(js_re!(r#"^(stop|turn off|no more|mute|start|turn on|resume)\s+(?:the\s+|my\s+)?(gas|power|electricity|light|water|utility|utilities|refill)\s+(?:reminders|warnings|nudges)$"#, "i"), |m| {
            let w = m.str(2);
            let kind = if js_re!(r"utilit|refill", "i").test(w) { "all" } else if js_re!(r"water", "i").test(w) { "water" } else if js_re!(r"gas", "i").test(w) { "gas" } else { "power" };
            Some(Intent::new("utility.stop", obj! { "kind" => kind, "on" => js_re!(r"^(?:start|turn on|resume)$", "i").test(m.str(1)) }))
        }),
    ]);
    plugins::add_examples("utility.log", &["refilled the gas 12.5kg for 15000", "new gas cylinder 12.5kg", "gas refill 6kg for ₦9,000", "topped up 50 kWh of electricity", "recharged the meter 30 units for 10000", "power units at 20", "45 units left on the meter", "filled the generator with 10 litres", "ran the generator 4 hours", "generator on", "generator off", "water delivery today", "water tanker came, 2000 litres for 8000"]);
    plugins::add_examples("utility.outage", &["power cut from 6pm to 11pm", "no light from 2pm to 6pm yesterday", "power is out", "no light since 4pm", "water is off", "internet is down", "power is back", "light is back", "they brought light"]);
    plugins::add_examples("utility.show", &["my utilities", "utilities", "when will my gas run out", "power this week", "hours of power this week", "water supply this month"]);
    plugins::add_examples("utility.stop", &["stop the gas reminders", "stop utility reminders", "start the gas reminders"]);
    plugins::add_cues("utility", &["gas", "cylinder", "kwh", "units", "prepaid", "meter", "electricity", "power cut", "light", "nepa", "generator", "diesel", "petrol", "water delivery", "tanker", "outage", "blackout", "load shedding", "utilities", "supply", "refill", "topped up"]);
    plugins::add_capability(
        Card {
            key: "utilities".into(),
            name: "Utilities and refills".into(),
            cues: ["gas", "cylinder", "electricity", "prepaid", "meter", "units", "generator", "power cut", "outage", "utilities", "water delivery", "load shedding", "blackout"].map(String::from).to_vec(),
            what: "Tell me when you refill gas, top up prepaid electricity, fuel the generator or get water delivered, and I learn how long each lasts for you, warn you a couple of days before it runs out, and keep the monthly cost. Log power, water or internet cuts and I'll show your hours of supply a week, with a log you can send your provider.".into(),
            say: ["refilled the gas 12.5kg for 15000", "topped up 50 kWh of electricity", "power cut from 6pm to 11pm", "my utilities"].map(String::from).to_vec(),
            then: "Running-out warnings come in your morning note, with one ping two days before; say \"stop the gas reminders\" to turn them off. \"power this week\" gives the supply log to copy.".into(),
            limits: None,
        },
        "Home and paperwork",
    );

    plugins::add_brief_section("home_utilities", 30.0, |db, user, now, _opts| async move {
        let soon: Vec<Forecast> = watch_list(&db, &user, now).await?.into_iter().filter(|f| { let d = days_left(f, now); (-1.0..=3.0).contains(&d) }).collect();
        Ok(if soon.is_empty() { vec![] } else { vec![end_line(&soon, &user.tz, now)] })
    });

    plugins::add_system_job("home_utilities", "17 * * * *");
    scheduler::on_job("home_utilities", |_job, deps| async move {
        let now = Utc::now();
        for user in users_in(&deps.db, "SELECT DISTINCT user_id FROM home_refills WHERE at > $1", params![now - Duration::milliseconds(400 * DAY)]).await? {
            let h = local(now, &user.tz).hour();
            if !(9..=20).contains(&h) {
                continue;
            }
            let due: Vec<Forecast> = watch_list(&deps.db, &user, now).await?.into_iter().filter(|f| { let d = days_left(f, now); d > 0.5 && d <= 2.5 && !f.last.pinged }).collect();
            if due.is_empty() {
                continue;
            }
            let kinds: Vec<&str> = due.iter().map(|f| f.kind.as_str()).collect();
            let text = format!("{} Say \"stop the {} reminders\" to turn these off.", end_line(&due, &user.tz, now), if kinds.len() == 1 { kinds[0] } else { "utility" });
            let buttons = if kinds.len() == 1 {
                let k = kinds[0];
                Some(vec![
                    Button::new(if k == "gas" { "Refilled" } else if k == "power" { "Topped up" } else { "Delivered" }, format!("hm:ref:{k}")),
                    Button::new("Stop these", format!("hm:quiet:{k}")),
                ])
            } else {
                None
            };
            if ping_once(&deps, &user, "utilities", &text, PingOpts { buttons, now: Some(now), ..Default::default() }).await? {
                let ids: Vec<i64> = due.iter().map(|f| f.last.id).collect();
                deps.db.query("UPDATE home_refills SET pinged=true WHERE id = ANY($1)", params![ids]).await?;
            }
        }
        Ok(())
    });
}
