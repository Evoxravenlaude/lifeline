//! Port of `lifeline-ts/src/modules/features/tech/markets.ts` (351 lines of TypeScript).
//!
//! Dates and markets: airdrop claim windows and token unlocks the person enters themselves,
//! perps funding (Hyperliquid, with Binance as a second opinion) and perp price-move alerts,
//! and Polymarket markets they want to keep an eye on. Read only throughout.
#![allow(unused_imports)]

use super::devtools::check_rotations;
use super::shared::*;
use crate::base::plugins::{add_brief_section, add_capability, add_cues, add_examples, add_rules, add_schema, add_system_job};
use crate::base::scheduler::{on_job, SchedulerDeps};
use crate::base::time::parse_when;
use crate::prelude::*;
use std::collections::HashMap;

macro_rules! coin {
    () => {
        r"([A-Za-z]{2,10})"
    };
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    add_schema("CREATE TABLE IF NOT EXISTS tech_claims (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), kind TEXT NOT NULL, title TEXT NOT NULL, due DATE NOT NULL, sent INT[] NOT NULL DEFAULT '{}', done BOOLEAN NOT NULL DEFAULT false, created_at TIMESTAMPTZ DEFAULT now())");

    on_job("tech_hourly", |_job, deps| async move {
        let now = Utc::now();
        let mut touched = check_claims(&deps, now).await?;
        touched.extend(check_rotations(&deps, now).await?);
        if !touched.is_empty() {
            flush(&deps, now, Some(uniq(touched))).await?;
        }
        Ok(())
    });

    // Time-sensitive things near the top of the brief: claims and unlocks within a week, rotations due.
    add_brief_section("tech_due", 12.0, |db, user, now, _opts| async move {
        let today = iso_date(local_date(now, &user.tz));
        let claims = db
            .query("SELECT kind, title, due FROM tech_claims WHERE user_id=$1 AND NOT done AND due >= $2::date AND due <= $2::date + 7 ORDER BY due LIMIT 3", params![user.id, today.clone()])
            .await?;
        let rot = db.query("SELECT name, next_due FROM tech_rotations WHERE user_id=$1 AND active AND next_due <= $2::date + 3 ORDER BY next_due LIMIT 2", params![user.id, today]).await?;
        let mut bits: Vec<String> = Vec::new();
        for c in &claims {
            let l = days_left(&iso_of(c, "due"), &user.tz, now);
            let when = match l {
                0 => "today".to_string(),
                1 => "tomorrow".to_string(),
                _ => format!("in {l} days"),
            };
            bits.push(format!("{} {} {when}", rs(c, "title"), if c.string("kind") == "unlock" { "unlocks" } else { "closes" }));
        }
        for r in &rot {
            let l = days_left(&iso_of(r, "next_due"), &user.tz, now);
            let when = if l < 0 {
                format!("({} days overdue)", -l)
            } else if l == 0 {
                "today".to_string()
            } else {
                format!("in {l} days")
            };
            bits.push(format!("rotate the {} {when}", rs(r, "name")));
        }
        Ok(if bits.is_empty() { vec![] } else { vec![format!("Coming up: {}.", bits.join("; "))] })
    });

    add_schema("CREATE TABLE IF NOT EXISTS tech_perp_alerts (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), coin TEXT NOT NULL, kind TEXT NOT NULL, op TEXT NOT NULL, threshold NUMERIC NOT NULL, ref NUMERIC, armed BOOLEAN NOT NULL DEFAULT true, fired_at TIMESTAMPTZ, active BOOLEAN NOT NULL DEFAULT true, created_at TIMESTAMPTZ DEFAULT now())");
    on_job("tech_perps", |_job, deps| async move { check_perps(&deps, Utc::now()).await });

    add_schema("CREATE TABLE IF NOT EXISTS tech_markets (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), market_id TEXT NOT NULL, slug TEXT, question TEXT NOT NULL, ref NUMERIC, last NUMERIC, move_pts NUMERIC NOT NULL DEFAULT 10, fired_at TIMESTAMPTZ, active BOOLEAN NOT NULL DEFAULT true, created_at TIMESTAMPTZ DEFAULT now(), UNIQUE (user_id, market_id))");
    on_job("tech_markets", |_job, deps| async move { check_markets(&deps, Utc::now()).await });

    crate::policy::registry::register(vec![claim_add(), claim_done(), funding_check(), funding_alert(), market_watch(), market_alert()]);

    /* ---------- jobs, words, cards ---------- */

    add_system_job("tech_hourly", "37 * * * *");
    add_system_job("tech_perps", "3,13,23,33,43,53 * * * *");
    add_system_job("tech_markets", "8,23,38,53 * * * *");

    let claim = |kind: &'static str| move |m: &Caps| Some(Intent::new("claim.add", obj! { "kind" => kind, "title" => m.s(1), "due" => m.s(2) }));
    let done = |m: &Caps| Some(Intent::new("claim.done", obj! { "match" => m.s(1) }));
    let funding = |m: &Caps| {
        Some(Intent::new(
            "funding.alert",
            obj! { "coin" => m.s(1), "kind" => "funding", "op" => if js_re!(r"above|over", "i").test(m.str(2)) { "above" } else { "below" }, "percent" => js_number(m.str(3)) },
        ))
    };
    add_rules(vec![
        rule(js_re!(r"^(?:the\s+)?(?:airdrop\s+)?claim(?:\s+window)?\s+(?:for|on)\s+(.+?)\s+(?:closes|ends|expires|is due|deadline is)\s+(?:on\s+)?(.+)$", "i"), claim("claim")),
        rule(js_re!(r"^(?:the\s+)?(.+?)\s+(?:airdrop(?:\s+claim)?(?:\s+window)?|claim\s+window)\s+(?:closes|ends|expires)\s+(?:on\s+)?(.+)$", "i"), claim("claim")),
        rule(js_re!(r"^(?:the\s+|a\s+)?(?:token\s+)?unlock\s+(?:for|of)\s+(.+?)\s+(?:on|is on|happens on|lands on|is)\s+(.+)$", "i"), claim("unlock")),
        rule(js_re!(r"^(\$?[A-Z][A-Z0-9]{1,9}|[\w$ .-]{2,30}?\s+[Tt]oken)\s+[Uu]nlocks?\s+(?:on|is on)\s+(.+)$"), claim("unlock")),
        rule(js_re!(r"^(?:i\s+)?(?:claimed|have claimed|already claimed)\s+(?:the\s+|my\s+)?(.+?)\s+(?:airdrop|tokens|allocation|drop|claim)$", "i"), done),
        rule(js_re!(r"^(?:i\s+)?(?:claimed|have claimed|already claimed)\s+(?!(?:my|the|a|an|our|his|her|their|it|that|this)\b)([A-Z][\w$.-]{1,20}|\$[A-Za-z]{2,10})$"), done),
        rule(js_re!(concat!(r"^(?:what(?:'s| is)\s+(?:the\s+)?)?funding(?:\s+rate)?\s+(?:on|for)\s+", coin!(), r"(?:\s+(?:now|right now))?\??$"), "i"), |m| Some(Intent::new("funding.check", obj! { "coin" => m.s(1) }))),
        rule(js_re!(concat!(r"^", coin!(), r"\s+funding(?:\s+rate)?(?:\s+now)?\??$"), "i"), |m| Some(Intent::new("funding.check", obj! { "coin" => m.s(1) }))),
        rule(js_re!(concat!(r"^(?:alert|tell|ping|notify)\s+me\s+(?:when|if)\s+", coin!(), r"\s+funding(?:\s+rate)?\s+(?:goes|gets|is|rises|drops|falls|turns)?\s*(above|over|below|under)\s+(-?[\d.]+)\s*%?$"), "i"), funding),
        rule(js_re!(concat!(r"^(?:alert|tell|ping|notify)\s+me\s+(?:when|if)\s+(?:funding\s+(?:on|for)\s+)", coin!(), r"\s+(?:goes|gets|is|rises|drops|falls|turns)?\s*(above|over|below|under)\s+(-?[\d.]+)\s*%?$"), "i"), funding),
        rule(js_re!(concat!(r"^(?:alert|tell|ping|notify)\s+me\s+(?:when|if)\s+(?:the\s+)?", coin!(), r"\s+perps?\s+(?:moves?|swings?|changes?)\s+(?:by\s+)?([\d.]+)\s*%$"), "i"), |m| {
            Some(Intent::new("funding.alert", obj! { "coin" => m.s(1), "kind" => "move", "percent" => js_number(m.str(2)) }))
        }),
        rule(
            js_re!(r"^(?:watch|follow|track)\s+(?:the\s+)?(?:polymarket\s+)?(?:market|odds|prediction market)(?:\s+on\s+polymarket)?\s+(?:for\s+|on\s+)?(.+?)(?:,?\s+(?:and\s+)?(?:alert|tell|ping) me if it moves\s+(\d{1,2})\s*(?:points?|pts|percentage points))?$", "i"),
            |m| Some(Intent::new("market.watch", obj! { "query" => unq(m.str(1)), "points" => m.s(2).filter(|s| !s.is_empty()).map(|s| js_number(&s)) })),
        ),
        rule(js_re!(r"^(?:watch|follow|track)\s+(.+?)\s+on\s+polymarket$", "i"), |m| Some(Intent::new("market.watch", obj! { "query" => unq(m.str(1)) }))),
        rule(
            js_re!(r"^(?:alert|tell|ping|notify)\s+me\s+(?:if|when)\s+(?:it|that(?: market)?|the market|the odds|the polymarket)\s+(?:moves?|swings?|changes?)\s+(?:by\s+)?(\d{1,2})\s*(?:points?|pts|percentage points)$", "i"),
            |m| Some(Intent::new("market.alert", obj! { "points" => js_number(m.str(1)) })),
        ),
    ]);
    add_examples("claim.add", &["claim window for Jupiter closes 15 Dec", "token unlock for Arbitrum on 1 Feb", "the LayerZero airdrop claim closes on friday", "ZRO unlock on 20 June"]);
    add_examples("claim.done", &["claimed the Jupiter airdrop", "I claimed the LayerZero airdrop"]);
    add_examples("funding.check", &["funding on ETH", "BTC funding", "what's the funding rate on SOL"]);
    add_examples("funding.alert", &["alert me when BTC funding goes above 0.05%", "tell me if ETH funding drops below -0.01%", "alert me if the SOL perp moves 5%"]);
    add_examples("market.watch", &["watch the market 'Will X happen'", "watch the polymarket market \"Fed cuts rates in December\"", "watch the market Bitcoin above 150k and alert me if it moves 10 points"]);
    add_examples("market.alert", &["alert me if it moves 10 points", "tell me if the market moves 5 points"]);
    add_cues("claim", &["airdrop", "claim", "claim window", "unlock", "token unlock", "vesting", "my claims"]);
    add_cues("funding", &["funding", "funding rate", "perp", "perps", "perpetual", "hyperliquid", "longs pay", "shorts pay"]);
    add_cues("market", &["polymarket", "prediction market", "odds", "will it happen", "market moves", "points"]);

    add_capability(
        card(
            "cryptoalerts",
            "Crypto alerts and dates",
            &["gas", "gwei", "wallet alerts", "incoming", "airdrop", "claim", "unlock", "funding", "perp", "polymarket", "prediction market", "odds"],
            "Alerts you set for crypto: gas under a level, activity on your wallets, perp funding above or below a rate, a perp moving a percent, a Polymarket market moving some points. And the dates you'd hate to miss: airdrop claim windows and token unlocks, with reminders a week before, the day before and on the day.",
            &["gas now", "tell me when ETH gas is under 5 gwei", "wallet alerts for 0x... on base", "alert me when BTC funding goes above 0.05%", "watch the market 'Will X happen'", "claim window for Jupiter closes 15 Dec", "my claims"],
            "Alerts you set come when they trigger, several in one message, and never in your quiet hours. Everything else waits for your morning note. Say \"stop gas alerts\" or \"stop watching ...\" to end any of them.",
            Some("Read only: I never trade, sign or move funds. Claims and unlocks are the dates you give me; I don't scrape them."),
        ),
        "Work, code and crypto",
    );
}

/// `s.trim().replace(/^["“'‘]|["”'’]$/g, "").trim()`
fn unq(s: &str) -> String {
    js_trim(&js_re!(r#"^["“'‘]|["”'’]$"#, "g").replace(js_trim(s), "")).to_string()
}

/* =====================================================================
 * 11. Claims, unlocks and other crypto deadlines
 * ===================================================================== */

fn kind_word(k: &str) -> &'static str {
    match k {
        "claim" => "Claim window for",
        "unlock" => "Token unlock for",
        "deadline" => "Deadline for",
        _ => "undefined",
    }
}

fn verb(k: &str) -> &'static str {
    if k == "unlock" { "is on" } else { "closes" }
}

fn local_date(d: DateTime<Utc>, tz: &str) -> NaiveDate {
    d.with_timezone(&zone(tz)).date_naive()
}

fn iso_date(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

/// `isoOf(row.col)`: node-pg hands a DATE back as a Date at the server's midnight (UTC here), so its UTC date.
fn iso_of(r: &Row, col: &str) -> String {
    r.date(col).map(iso_date).unwrap_or_else(|| js_slice(&r.string(col), 0, Some(10)))
}

/// `DateTime.fromISO(iso).toFormat("ccc d LLL")` in the server's zone (UTC).
fn pretty(iso: &str) -> String {
    match NaiveDate::parse_from_str(iso, "%Y-%m-%d") {
        Ok(d) => d.format("%a %-d %b").to_string(),
        Err(_) => "Invalid DateTime".into(),
    }
}

/// Whole days from today (in `tz`) to the date `iso`: luxon's calendar diff between the two local midnights, rounded.
fn days_left(iso: &str, tz: &str, now: DateTime<Utc>) -> i64 {
    match NaiveDate::parse_from_str(iso, "%Y-%m-%d") {
        Ok(d) => (d - local_date(now, tz)).num_days(),
        Err(_) => 0,
    }
}

fn claim_add() -> Action {
    Action::new("claim.add", 1, r#"Keep a crypto date the person gives: an airdrop claim window closing (`kind` claim), a token unlock (`kind` unlock) or another deadline. Reminders 7 days before, the day before and on the day. Manual entries only."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"kind":{"type":"string","enum":["claim","unlock","deadline"]},"title":{"type":"string","minLength":1,"maxLength":80},"due":{"type":"string","minLength":2}},"required":["kind","title","due"]}"#)
        .run(|args, ctx| async move {
            let kind = args["kind"].as_str().unwrap_or("").to_string();
            let due = args["due"].as_str().unwrap_or("").to_string();
            let Some(d) = parse_when(&due, &ctx.user.tz, ctx.now) else {
                bail!("I couldn't read a date in \"{due}\". When is it, like \"15 Dec\"?");
            };
            let iso = iso_date(local_date(d, &ctx.user.tz));
            let left = days_left(&iso, &ctx.user.tz, ctx.now);
            if left < 0 {
                bail!("{} has already passed. Did you mean next year?", pretty(&iso));
            }
            let title = js_re!(r"^the\s+", "i").replace(js_trim(args["title"].as_str().unwrap_or("")), "");
            let sent: Vec<i64> = if left < 7 { vec![7] } else { vec![] };
            let r = ctx
                .db
                .one("INSERT INTO tech_claims (user_id, kind, title, due, sent) VALUES ($1,$2,$3,$4,$5::int[]) RETURNING id", params![ctx.user.id, kind.clone(), title.clone(), iso.clone(), sent])
                .await?;
            let id = id_of(r)?;
            let plan = if left >= 7 {
                "I'll remind you 7 days before, the day before and on the day."
            } else if left >= 1 {
                "That's soon, so I'll remind you the day before and on the day."
            } else {
                "That's today, so I'll remind you this morning if it's not too late."
            };
            Ok(ActionResult::reply(format!("{} {title} {} {}. {plan}", kind_word(&kind), verb(&kind), pretty(&iso))).with_undo(json!({ "id": id })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM tech_claims WHERE id=$1 AND user_id=$2", params![p.get("id"), ctx.user.id]).await?;
            Ok("Dropped that date.".to_string())
        })
}

fn claim_done() -> Action {
    Action::new("claim.done", 1, r#"The person claimed an airdrop or dealt with an unlock or deadline: stop its reminders. `match` is part of its name."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"match":{"type":"string","minLength":1}},"required":["match"]}"#)
        .run(|args, ctx| async move {
            let m = args["match"].as_str().unwrap_or("").to_string();
            let cleaned = js_re!(r"\s+(?:airdrop|claim|tokens?)$", "i").replace(&js_re!(r"^(?:the|my)\s+", "i").replace(js_trim(&m), ""), "");
            let r = ctx.db.query("UPDATE tech_claims SET done=true WHERE user_id=$1 AND NOT done AND title ILIKE $2 RETURNING id, title", params![ctx.user.id, format!("%{cleaned}%")]).await?;
            if r.is_empty() {
                return Ok(ActionResult::reply(format!("I don't have a claim or unlock matching \"{m}\". Say \"my claims\" to see them.")));
            }
            let titles: Vec<String> = r.iter().map(|x| rs(x, "title")).collect();
            let ids: Vec<i64> = r.iter().map(|x| x.int("id")).collect();
            Ok(ActionResult::reply(format!("Nice. {} is done, no more reminders.", titles.join(", "))).with_undo(json!({ "ids": ids })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("UPDATE tech_claims SET done=false WHERE id = ANY($1::int[]) AND user_id=$2", params![p.get("ids"), ctx.user.id]).await?;
            Ok("Back on the list.".to_string())
        })
}

/// Hourly from 09:00 local: 7 days before (one gentle ping), the day before and the day itself (reminders).
pub async fn check_claims(deps: &SchedulerDeps, now: DateTime<Utc>) -> Result<Vec<i64>> {
    let rows = deps.db.query("SELECT c.*, u.tz FROM tech_claims c JOIN users u ON u.id=c.user_id WHERE NOT c.done AND c.due >= current_date - 1", params![]).await?;
    let mut touched: Vec<i64> = Vec::new();
    for c in &rows {
        let tz = c.string("tz");
        let local = now.with_timezone(&zone(&tz));
        if local.hour() < 9 {
            continue;
        }
        let iso = iso_of(c, "due");
        let left = days_left(&iso, &tz, now);
        let sent: Vec<i64> = c.strings("sent").iter().map(|s| js_number(s) as i64).collect();
        let Some(stage) = [0i64, 1, 7].into_iter().find(|s| left <= *s && left >= 0 && !sent.contains(s)) else { continue };
        let kind = c.string("kind");
        let what = format!("{} {}", kind_word(&kind), rs(c, "title"));
        let text = match stage {
            0 => format!("{what} {}.", if kind == "unlock" { "is today" } else { "closes today" }),
            1 => format!("{what} {}, {}.", if kind == "unlock" { "is tomorrow" } else { "closes tomorrow" }, pretty(&iso)),
            _ => format!("{what} {} {}, in {left} days.", verb(&kind), pretty(&iso)),
        };
        let button = if kind == "unlock" { None } else { Some(Button::new("Done", format!("tc:claim:{}", c.int("id")))) };
        queue(&deps.db, c.int("user_id"), "claims", if stage == 7 { "daily" } else { "urgent" }, &text, now, button).await?;
        // Passing a stage covers the earlier ones too, so a late entry never sends two at once.
        let next: Vec<i64> = uniq(sent.iter().copied().chain([0i64, 1, 7].into_iter().filter(|s| *s >= stage)));
        deps.db.query("UPDATE tech_claims SET sent=$2::int[] WHERE id=$1", params![c.int("id"), next]).await?;
        touched.push(c.int("user_id"));
    }
    Ok(touched)
}

/* =====================================================================
 * 12. Perps funding and price moves
 * ===================================================================== */

const COIN_ALIAS: [(&str, &str); 9] = [
    ("bitcoin", "BTC"),
    ("ethereum", "ETH"),
    ("ether", "ETH"),
    ("solana", "SOL"),
    ("hyperliquid", "HYPE"),
    ("dogecoin", "DOGE"),
    ("ripple", "XRP"),
    ("pepe", "kPEPE"),
    ("bonk", "kBONK"),
];

pub fn perp_coin(s: &str) -> String {
    let lower = s.to_lowercase();
    if let Some((_, v)) = COIN_ALIAS.iter().find(|(k, _)| *k == lower) {
        return v.to_string();
    }
    if js_re!(r"^k[A-Z]+$").test(s) { s.to_string() } else { s.to_uppercase() }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PerpCtx {
    pub coin: String,
    pub funding: f64,
    pub mark: f64,
    pub prev_day: f64,
    pub oi: f64,
}

/// Every Hyperliquid perp's context in one call: funding is the hourly rate as a fraction.
pub async fn hyperliquid() -> Result<HashMap<String, PerpCtx>> {
    let j = get_json("https://api.hyperliquid.xyz/info", FetchOpts { body: Some(json!({ "type": "metaAndAssetCtxs" })), ..Default::default() }).await?;
    // `const [meta, ctxs] = ...`: arrays and strings destructure, anything else is not iterable.
    let (meta, ctxs): (Option<Value>, Option<Value>) = match &j {
        Value::Array(a) => (a.first().cloned(), a.get(1).cloned()),
        Value::String(s) => {
            let mut cs = s.chars().map(|c| Value::String(c.to_string()));
            (cs.next(), cs.next())
        }
        _ => bail!("object is not iterable"),
    };
    let mut out: HashMap<String, PerpCtx> = HashMap::new();
    for (i, u) in arr(meta.as_ref().and_then(|m| nn(m.get("universe")))).iter().enumerate() {
        let c = ctxs.as_ref().and_then(|x| x.get(i));
        let Some(c) = c.filter(|c| truthy(c)) else { continue };
        if jtruthy(u.get("isDelisted")) {
            continue;
        }
        out.insert(
            jstr(u.get("name")).to_uppercase(),
            PerpCtx { coin: jstr(u.get("name")), funding: jnum(c.get("funding")), mark: jnum(c.get("markPx")), prev_day: jnum(c.get("prevDayPx")), oi: jnum(c.get("openInterest")) },
        );
    }
    Ok(out)
}

fn p4(x: f64) -> String {
    let s = fixed(x * 100.0, 4);
    let s = js_re!(r"0+$").replace(&s, "");
    format!("{}%", js_re!(r"\.$").replace(&s, ""))
}

fn usd(n: f64) -> String {
    if n >= 100.0 {
        format!("${}", locale_en(js_round(n), None, None))
    } else {
        format!("${}", js_num_str(to_precision_num(n, 4)))
    }
}

/// `DateTime.fromMillis(ms).toUTC().toFormat("HH:mm")`.
fn utc_hhmm(ms: f64) -> String {
    if !ms.is_finite() || ms.abs() > 8.64e15 {
        return "Invalid DateTime".into();
    }
    from_ms(ms as i64).format("%H:%M").to_string()
}

fn funding_check() -> Action {
    Action::new("funding.check", 1, r#"Current perpetual futures funding rate for a coin (Hyperliquid, plus Binance when it answers), with mark price and which side pays."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"coin":{"type":"string","minLength":1,"maxLength":15}},"required":["coin"]}"#)
        .run(|args, _ctx| async move {
            let coin = perp_coin(args["coin"].as_str().unwrap_or(""));
            let hl = match hyperliquid().await {
                Ok(h) => h,
                Err(e) => return Err(sorry("Hyperliquid", &e)),
            };
            let c = hl.get(&coin.to_uppercase());
            let binance = get_json(
                &format!("https://fapi.binance.com/fapi/v1/premiumIndex?symbol={}USDT", js_re!(r"^k").replace(&coin, "1000")),
                FetchOpts { timeout_ms: Some(6000), ..Default::default() },
            )
            .await
            .ok();
            let rate = binance.as_ref().and_then(|b| b.get("lastFundingRate"));
            if c.is_none() && !jtruthy(rate) {
                bail!("I couldn't find a {coin} perp on Hyperliquid or Binance. Check the ticker, like BTC or ETH?");
            }
            let mut lines: Vec<String> = Vec::new();
            if let Some(c) = c {
                let side = if c.funding > 0.0 {
                    "longs pay shorts"
                } else if c.funding < 0.0 {
                    "shorts pay longs"
                } else {
                    "nobody pays"
                };
                lines.push(format!(
                    "{coin} funding on Hyperliquid is {} an hour ({} per 8 hours, about {}% a year); {side}. Mark {}.",
                    p4(c.funding),
                    p4(c.funding * 8.0),
                    fixed(c.funding * 24.0 * 365.0 * 100.0, 1),
                    usd(c.mark)
                ));
            }
            if rate.is_some() {
                let next = binance.as_ref().and_then(|b| b.get("nextFundingTime"));
                lines.push(format!("Binance: {} per funding period, next {} UTC.", p4(jnum(rate)), utc_hhmm(jnum(next))));
            }
            Ok(ActionResult::reply(lines.join("\n")))
        })
}

fn funding_alert() -> Action {
    Action::new("funding.alert", 1, r#"Alert on perps: `kind` funding (funding rate goes above or below a percent, read per 8 hours like most exchanges quote it; Hyperliquid's hourly rate is converted) or move (the coin's Hyperliquid perp price moves by a percent from now). Keeps watching, at most one alert every 12 hours for funding and every hour for moves."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"coin":{"type":"string","minLength":1,"maxLength":15},"kind":{"type":"string","enum":["funding","move"]},"op":{"type":"string","enum":["above","below","move"]},"percent":{"type":"number","minimum":-10,"maximum":100}},"required":["coin","kind","percent"]}"#)
        .run(|args, ctx| async move {
            let coin = perp_coin(args["coin"].as_str().unwrap_or(""));
            let hl = match hyperliquid().await {
                Ok(h) => h,
                Err(e) => return Err(sorry("Hyperliquid", &e)),
            };
            let Some(c) = hl.get(&coin.to_uppercase()) else {
                bail!("Hyperliquid doesn't list a {coin} perp. Check the ticker, like BTC or ETH?");
            };
            let percent = args["percent"].as_f64().unwrap_or(f64::NAN);
            if args["kind"].as_str() == Some("move") {
                if percent <= 0.0 {
                    bail!("Give me the size of the move as a percent, like 5.");
                }
                let r = ctx.db.one("INSERT INTO tech_perp_alerts (user_id, coin, kind, op, threshold, ref) VALUES ($1,$2,'move','move',$3,$4) RETURNING id", params![ctx.user.id, coin.clone(), percent, c.mark]).await?;
                let id = id_of(r)?;
                return Ok(ActionResult::reply(format!(
                    "I'll tell you when the {coin} perp moves {}% from {}, then measure from there again. At most one of these an hour. Say \"stop {coin} perp alerts\" to end it.",
                    js_num_str(percent),
                    usd(c.mark)
                ))
                .with_undo(json!({ "id": id })));
            }
            let op = if args.get("op").and_then(Value::as_str) == Some("below") { "below" } else { "above" };
            let thr = percent / 100.0;
            let now8 = c.funding * 8.0;
            let armed = if op == "above" { now8 < thr } else { now8 > thr };
            let r = ctx.db.one("INSERT INTO tech_perp_alerts (user_id, coin, kind, op, threshold, armed) VALUES ($1,$2,'funding',$3,$4,$5) RETURNING id", params![ctx.user.id, coin.clone(), op, thr, armed]).await?;
            let id = id_of(r)?;
            Ok(ActionResult::reply(format!(
                "I'll tell you when {coin} funding goes {op} {} per 8 hours ({} an hour on Hyperliquid). It's {} per 8 hours now. After it fires it waits until funding comes back before it can fire again, and never more than every 12 hours. Say \"stop {coin} funding alerts\" to end it.",
                p4(thr),
                p4(thr / 8.0),
                p4(now8)
            ))
            .with_undo(json!({ "id": id })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM tech_perp_alerts WHERE id=$1 AND user_id=$2", params![p.get("id"), ctx.user.id]).await?;
            Ok("Perp alert dropped.".to_string())
        })
}

pub async fn check_perps(deps: &SchedulerDeps, now: DateTime<Utc>) -> Result<()> {
    let alerts = deps.db.query("SELECT * FROM tech_perp_alerts WHERE active ORDER BY id LIMIT 500", params![]).await?;
    if alerts.is_empty() {
        return Ok(());
    }
    let Ok(hl) = hyperliquid().await else { return Ok(()) };
    let mut touched: Vec<i64> = Vec::new();
    for a in &alerts {
        let coin = rs(a, "coin");
        let Some(c) = hl.get(&coin.to_uppercase()) else { continue };
        let since = match a.time("fired_at") {
            Some(t) => (now.timestamp_millis() - t.timestamp_millis()) as f64,
            None => f64::INFINITY,
        };
        let uid = a.int("user_id");
        if a.string("kind") == "funding" {
            let f8 = c.funding * 8.0;
            let thr = a.num("threshold");
            let above = a.string("op") == "above";
            let hit = if above { f8 >= thr } else { f8 <= thr };
            if hit && a.flag("armed") && since >= 12.0 * 3_600_000.0 {
                queue(
                    &deps.db,
                    uid,
                    "perps",
                    "urgent",
                    &format!(
                        "{coin} funding is {} per 8 hours on Hyperliquid, {} your {}. {}.",
                        p4(f8),
                        rs(a, "op"),
                        p4(thr),
                        if c.funding > 0.0 { "Longs are paying shorts" } else { "Shorts are paying longs" }
                    ),
                    now,
                    None,
                )
                .await?;
                deps.db.query("UPDATE tech_perp_alerts SET armed=false, fired_at=$2 WHERE id=$1", params![a.int("id"), now]).await?;
                if !touched.contains(&uid) {
                    touched.push(uid);
                }
            } else if !hit && !a.flag("armed") {
                // Re-arm only once it has clearly come back (a tenth of the way past the line), so it can't flap.
                let back = if above { f8 < thr - thr.abs() * 0.1 } else { f8 > thr + thr.abs() * 0.1 };
                if back {
                    deps.db.query("UPDATE tech_perp_alerts SET armed=true WHERE id=$1", params![a.int("id")]).await?;
                }
            }
        } else {
            let r = a.num("ref");
            let mv = if r != 0.0 && !r.is_nan() { (c.mark / r - 1.0) * 100.0 } else { 0.0 };
            if mv.abs() >= a.num("threshold") && since >= 3_600_000.0 {
                queue(
                    &deps.db,
                    uid,
                    "perps",
                    "urgent",
                    &format!("The {coin} perp is {} {}% to {} (from {}).", if mv > 0.0 { "up" } else { "down" }, fixed(mv.abs(), 1), usd(c.mark), usd(r)),
                    now,
                    None,
                )
                .await?;
                deps.db.query("UPDATE tech_perp_alerts SET ref=$2, fired_at=$3 WHERE id=$1", params![a.int("id"), c.mark, now]).await?;
                if !touched.contains(&uid) {
                    touched.push(uid);
                }
            }
        }
    }
    if !touched.is_empty() {
        flush(deps, now, Some(touched)).await?;
    }
    Ok(())
}

/* =====================================================================
 * 13. Polymarket
 * ===================================================================== */

const GAMMA: &str = "https://gamma-api.polymarket.com";

/// `Array.isArray(v) ? v : JSON.parse(String(v ?? "[]"))`, with anything unreadable (or not a list) as empty.
fn json_list(v: Option<&Value>) -> Vec<Value> {
    match nn(v) {
        Some(Value::Array(a)) => a.clone(),
        None => Vec::new(),
        Some(x) => match serde_json::from_str::<Value>(&jstr(Some(x))) {
            Ok(Value::Array(a)) => a,
            _ => Vec::new(),
        },
    }
}

/// The "Yes" price as a probability (0 to 1). Gamma sends outcomes and outcomePrices as JSON strings.
pub fn yes_price(m: &Value) -> Option<f64> {
    let outcomes: Vec<String> = json_list(m.get("outcomes")).iter().map(|o| jstr(Some(o))).collect();
    let prices: Vec<f64> = json_list(m.get("outcomePrices")).iter().map(|p| jnum(Some(p))).collect();
    if prices.is_empty() {
        return None;
    }
    let i = outcomes.iter().position(|o| js_re!(r"^yes$", "i").test(o)).unwrap_or(0);
    prices.get(i).copied().filter(|p| p.is_finite())
}

fn pts(p: f64) -> String {
    format!("{}%", js_num_str(js_round(p * 100.0)))
}

pub async fn find_market(q: &str) -> Result<Option<Value>> {
    let j = get_json(&format!("{GAMMA}/public-search?q={}", encode_uri_component(q)), FetchOpts::default()).await?;
    let mut markets: Vec<Value> = Vec::new();
    for e in arr(nn(j.get("events"))) {
        for m in arr(nn(e.get("markets"))) {
            let mut m = m.clone();
            if let Value::Object(o) = &mut m {
                o.insert("eventTitle".into(), e.get("title").cloned().unwrap_or(Value::Null));
            }
            if !jtruthy(m.get("closed")) && m.get("active") != Some(&Value::Bool(false)) && yes_price(&m).is_some() {
                markets.push(m);
            }
        }
    }
    let lower = q.to_lowercase();
    let words: Vec<String> = js_re!(r"\W+").split(&lower).into_iter().filter(|w| js_len(w) > 2).collect();
    let score = |m: &Value| -> i64 {
        let question = nn(m.get("question")).map(|v| jstr(Some(v))).unwrap_or_default().to_lowercase();
        words.iter().filter(|w| question.contains(w.as_str())).count() as i64
    };
    let volume = |m: &Value| jnum(Some(nn(m.get("volume")).unwrap_or(&json!(0))));
    markets.sort_by(|a, b| {
        let d = (score(b) - score(a)) as f64;
        let d = if d != 0.0 { d } else { volume(b) - volume(a) };
        d.partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal)
    });
    Ok(markets.into_iter().next())
}

fn market_watch() -> Action {
    Action::new("market.watch", 1, r#"Watch a Polymarket prediction market found by search ('Will X happen'), read only: tells the person when the Yes price moves by `points` percentage points (default 10), and when it resolves."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"query":{"type":"string","minLength":3,"maxLength":200},"points":{"type":"number","minimum":1,"maximum":90}},"required":["query"]}"#)
        .run(|args, ctx| async move {
            let query = args["query"].as_str().unwrap_or("").to_string();
            let m = match find_market(&query).await {
                Ok(m) => m,
                Err(e) => return Err(sorry("Polymarket", &e)),
            };
            let Some(m) = m else {
                bail!("I couldn't find an open Polymarket market for \"{query}\". Try a few words from its question?");
            };
            let p = yes_price(&m).unwrap_or(f64::NAN);
            let points = args.get("points").and_then(Value::as_f64);
            let mv = points.unwrap_or(10.0);
            let r = ctx
                .db
                .one(
                    "INSERT INTO tech_markets (user_id, market_id, slug, question, ref, last, move_pts) VALUES ($1,$2,$3,$4,$5,$5,$6) ON CONFLICT (user_id, market_id) DO UPDATE SET active=true, ref=EXCLUDED.ref, last=EXCLUDED.last, move_pts=EXCLUDED.move_pts RETURNING id",
                    params![ctx.user.id, jstr(m.get("id")), nn(m.get("slug")), m.get("question"), p, mv],
                )
                .await?;
            let id = id_of(r)?;
            let tip = if points.is_some_and(|x| x != 0.0 && !x.is_nan()) { "" } else { " Say \"alert me if it moves 5 points\" to change that." };
            Ok(ActionResult::reply(format!(
                "Watching \"{}\" on Polymarket, Yes at {} now. I'll tell you if it moves {} points, and when it resolves.{tip}",
                jstr(m.get("question")),
                pts(p),
                js_num_str(mv)
            ))
            .with_undo(json!({ "id": id })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM tech_markets WHERE id=$1 AND user_id=$2", params![p.get("id"), ctx.user.id]).await?;
            Ok("Stopped watching that market.".to_string())
        })
}

fn market_alert() -> Action {
    Action::new("market.alert", 1, r#"Change how big a move (in percentage points of the Yes price) triggers an alert on a watched Polymarket market. `match` picks the market by words in its question; without it, the most recently watched one."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"points":{"type":"number","minimum":1,"maximum":90},"match":{"type":"string"}},"required":["points"]}"#)
        .run(|args, ctx| async move {
            let m = args.get("match").and_then(Value::as_str).map(str::to_string);
            let points = args["points"].as_f64().unwrap_or(f64::NAN);
            let Some(row) = ctx
                .db
                .one("SELECT * FROM tech_markets WHERE user_id=$1 AND active AND ($2::text IS NULL OR question ILIKE '%' || $2 || '%') ORDER BY id DESC LIMIT 1", params![ctx.user.id, m.clone()])
                .await?
            else {
                let matching = match m.as_deref().filter(|s| !s.is_empty()) {
                    Some(s) => format!(" matching \"{s}\""),
                    None => String::new(),
                };
                return Ok(ActionResult::reply(format!("I'm not watching a Polymarket market{matching} for you yet. Say \"watch the market 'Will X happen'\" first.")));
            };
            ctx.db.query("UPDATE tech_markets SET move_pts=$2, ref=COALESCE(last, ref) WHERE id=$1", params![row.int("id"), points]).await?;
            let from = match row.f64("last") {
                Some(l) => pts(l),
                None => "here".to_string(),
            };
            Ok(ActionResult::reply(format!("I'll tell you if \"{}\" moves {} points from {from}.", rs(&row, "question"), js_num_str(points))).with_undo(json!({
                "id": row.int("id"),
                "move": row.get("move_pts").to_json(),
                "ref": row.get("ref").to_json(),
            })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("UPDATE tech_markets SET move_pts=$2, ref=$3 WHERE id=$1 AND user_id=$4", params![p.get("id"), p.get("move"), p.get("ref"), ctx.user.id]).await?;
            Ok("Put the old threshold back.".to_string())
        })
}

pub async fn check_markets(deps: &SchedulerDeps, now: DateTime<Utc>) -> Result<()> {
    let rows = deps.db.query("SELECT * FROM tech_markets WHERE active ORDER BY id LIMIT 300", params![]).await?;
    let mut cache: HashMap<String, Option<Value>> = HashMap::new();
    let mut touched: Vec<i64> = Vec::new();
    for w in &rows {
        let market_id = rs(w, "market_id");
        if !cache.contains_key(&market_id) {
            let got = get_json(&format!("{GAMMA}/markets/{}", encode_uri_component(&market_id)), FetchOpts::default()).await.ok();
            cache.insert(market_id.clone(), got);
        }
        let Some(m) = cache.get(&market_id).and_then(|m| m.as_ref()).filter(|m| truthy(m)) else { continue };
        let p = yes_price(m);
        let uid = w.int("user_id");
        if jtruthy(m.get("closed")) {
            let outcome = match p {
                Some(p) if p >= 0.99 => ": Yes",
                Some(p) if p <= 0.01 => ": No",
                _ => "",
            };
            queue(&deps.db, uid, "markets", "daily", &format!("\"{}\" has closed on Polymarket{outcome}.", rs(w, "question")), now, None).await?;
            deps.db.query("UPDATE tech_markets SET active=false, last=$2 WHERE id=$1", params![w.int("id"), p]).await?;
            if !touched.contains(&uid) {
                touched.push(uid);
            }
            continue;
        }
        let Some(p) = p else { continue };
        let r = w.f64("ref").unwrap_or(p);
        let moved = (p - r) * 100.0;
        let recent = w.time("fired_at").is_some_and(|t| now.timestamp_millis() - t.timestamp_millis() < 3_600_000);
        if moved.abs() >= w.num("move_pts") && !recent {
            let link = match m.get("slug").filter(|s| truthy(s)) {
                Some(s) => format!("\nhttps://polymarket.com/market/{}", jstr(Some(s))),
                None => String::new(),
            };
            queue(
                &deps.db,
                uid,
                "markets",
                "urgent",
                &format!("\"{}\" moved {} {} points: Yes is {}, from {}.{link}", rs(w, "question"), if moved > 0.0 { "up" } else { "down" }, js_num_str(js_round(moved.abs())), pts(p), pts(r)),
                now,
                None,
            )
            .await?;
            deps.db.query("UPDATE tech_markets SET ref=$2, last=$2, fired_at=$3 WHERE id=$1", params![w.int("id"), p, now]).await?;
            if !touched.contains(&uid) {
                touched.push(uid);
            }
        } else {
            deps.db.query("UPDATE tech_markets SET last=$2 WHERE id=$1", params![w.int("id"), p]).await?;
        }
    }
    if !touched.is_empty() {
        flush(deps, now, Some(touched)).await?;
    }
    Ok(())
}
