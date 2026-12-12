//! Port of `lifeline-ts/src/modules/trading.ts` (181 lines of TypeScript).
//!
//! Copy-trading, shadow mode only.
//!
//! What exists here: follow a wallet (Tier 2: the standing rule and its caps
//! are echoed and confirmed once), watchers that log what copying would have
//! done, and a report. What does not exist, on purpose: execution. The research
//! is clear that execution belongs behind a TEE/MPC signer with caps enforced
//! in the signer, and every real loss in the ledger came from skipping that.
//! Promote a wallet from shadow to live only after a signer integration lands,
//! and only for your own dedicated wallet.

use std::collections::HashSet;
use std::sync::Arc;

use futures::{SinkExt, StreamExt};
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::Message;

use crate::base::config::config;
use crate::base::scheduler::on_job;
use crate::prelude::*;

// Polymarket blocks order placement from these; the watcher is read-only but we
// refuse to even shadow-follow for users whose stated country is blocked, so the
// product never grows an execution path for them. Keep in sync with docs.polymarket.com.
pub const POLYMARKET_BLOCKED: [&str; 32] = ["AU", "BE", "BY", "BI", "CF", "CD", "CU", "DE", "ET", "FR", "GB", "IR", "IQ", "IT", "KP", "LB", "LY", "MM", "NI", "PL", "RU", "SG", "SO", "SS", "SD", "SY", "TH", "TW", "UM", "US", "ES", "CA"];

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

/// `a ?? b` for JSON fields: the first one that is neither missing nor null.
fn nn<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().find_map(|k| v.get(*k).filter(|x| !x.is_null()))
}

/// `Math.min(a, b)`: NaN wins.
fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() { f64::NAN } else { a.min(b) }
}

/// `x.slice(0, n)` on a string.
fn head(s: &str, n: isize) -> String {
    js_slice(s, 0, Some(n))
}

fn venue_name(v: &str) -> &'static str {
    if v == "polymarket" { "Polymarket" } else { "pump.fun" }
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    let follow = Action::new("trading.follow_wallet", 2, r#"Shadow-follow a trader's wallet on 'polymarket' or 'pumpfun': logs what copying would have returned, executes nothing. Caps are per-trade and per-day in USD (polymarket) or SOL (pumpfun). Leave the caps empty if the user gave none; the bot will ask. Confirmed once as a standing rule."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"venue":{"type":"string","enum":["polymarket","pumpfun"]},"address":{"type":"string","minLength":20},"label":{"type":"string"},"max_per_trade":{"type":"number","exclusiveMinimum":0},"max_per_day":{"type":"number","exclusiveMinimum":0}},"required":["venue","address"]}"#)
        .needs(|args, _ctx| async move {
            let unit = if args.get("venue").and_then(Value::as_str) == Some("polymarket") { "dollars" } else { "SOL" };
            if args.get("max_per_trade").is_none() {
                return Ok(Some(Ask::new("max_per_trade", format!("How much per trade should the paper copy use, in {unit}? Say a number like 10."))));
            }
            if args.get("max_per_day").is_none() {
                return Ok(Some(Ask::new("max_per_day", format!("And the most per day, in {unit}?"))));
            }
            Ok(None)
        })
        .fill(|need, answer, _args, _ctx| {
            if need != "max_per_trade" && need != "max_per_day" {
                return None;
            }
            let m = js_re!(r"(\d[\d,]*(?:\.\d+)?)").exec(answer)?;
            let n = js_number(&m.str(1).replace(',', ""));
            if n > 0.0 {
                let mut o = Map::new();
                o.insert(need.to_string(), num(n));
                Some(o)
            } else {
                None
            }
        })
        .echo(|a, _ctx| {
            let venue = a.get("venue").and_then(Value::as_str).unwrap_or_default();
            let unit = if venue == "polymarket" { "dollars" } else { "SOL" };
            let who = match a.get("label").filter(|l| !l.is_null()) {
                Some(l) => js_str(Some(l)),
                None => head(a.get("address").and_then(Value::as_str).unwrap_or_default(), 8),
            };
            format!(
                "I'll mirror {who} on {} on paper, up to {} {unit} a trade and {} {unit} a day. Nothing is ever placed; this only shows what copying would have done.",
                venue_name(venue),
                js_str(a.get("max_per_trade")),
                js_str(a.get("max_per_day"))
            )
        })
        .run(|a, ctx| async move {
            let venue = a.get("venue").and_then(Value::as_str).unwrap_or_default().to_string();
            let address = a.get("address").and_then(Value::as_str).unwrap_or_default().to_string();
            let label = a.get("label").filter(|l| !l.is_null()).cloned();
            let per_trade = num_of(a.get("max_per_trade"));
            let per_day = num_of(a.get("max_per_day"));
            let country = match ctx.user.prefs.get("country") {
                None | Some(Value::Null) => String::new(),
                c => js_str(c),
            }
            .to_uppercase();
            if venue == "polymarket" && !country.is_empty() && POLYMARKET_BLOCKED.contains(&country.as_str()) {
                return Ok(ActionResult::reply(format!("Polymarket doesn't take orders from {country}, so I won't set up a follow that could ever turn live there.")));
            }
            if per_day < per_trade {
                bail!(
                    "The daily cap ({}) has to be at least the per-trade cap ({}). Give me the two numbers again?",
                    js_str(a.get("max_per_day")),
                    js_str(a.get("max_per_trade"))
                );
            }
            ctx.db
                .exec(
                    "INSERT INTO followed_wallets (user_id, venue, address, label, max_per_trade, max_per_day, mode)
       VALUES ($1,$2,$3,$4,$5,$6,'shadow') ON CONFLICT (user_id, venue, address) DO UPDATE SET label=EXCLUDED.label, max_per_trade=EXCLUDED.max_per_trade, max_per_day=EXCLUDED.max_per_day, active=true",
                    params![ctx.user.id, venue.clone(), address.clone(), label.as_ref().map(P::from), a.get("max_per_trade").map(P::from), a.get("max_per_day").map(P::from)],
                )
                .await?;
            let flag = if venue == "polymarket" { config().enable_polymarket_shadow } else { config().enable_pumpfun_shadow };
            let name = venue_name(&venue);
            let who = match &label {
                Some(l) => js_str(Some(l)),
                None => head(&address, 8),
            };
            let off = if flag { String::new() } else { format!(" The {name} watcher is switched off on this server, so nothing will be logged until it's on.") };
            Ok(ActionResult::reply(format!(
                "Following {who} on {name}, on paper.{off} Say \"shadow report\" any time; two weeks of it is enough to judge whether copying them is worth anything."
            )))
        });

    let unfollow = Action::new("trading.unfollow", 1, r#"Stop following a wallet by address or label."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"match":{"type":"string","minLength":1}},"required":["match"]}"#)
        .run(|args, ctx| async move {
            let m = js_str(args.get("match"));
            let r = ctx
                .db
                .query("UPDATE followed_wallets SET active=false WHERE user_id=$1 AND active AND (address ILIKE $2 OR label ILIKE $2) RETURNING id", params![ctx.user.id, format!("%{m}%")])
                .await?;
            Ok(ActionResult::reply(if r.is_empty() {
                format!("I'm not following anyone matching \"{m}\". Say \"shadow report\" to see who's on the list.")
            } else {
                format!("Stopped following {m}.")
            }))
        });

    let report = Action::new("trading.shadow_report", 1, r#"Show what the followed wallets did and the simulated copy result (counts, median latency, slippage proxy)."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .run(|_a, ctx| async move {
            let rows = ctx
                .db
                .query(
                    "SELECT w.venue, COALESCE(w.label, left(w.address, 10)) AS who, w.mode, count(t.id)::int AS trades,
              percentile_cont(0.5) WITHIN GROUP (ORDER BY t.latency_ms) AS p50_latency,
              avg(CASE WHEN t.our_price IS NOT NULL AND t.leader_price > 0 THEN (t.our_price - t.leader_price)/t.leader_price END) AS slip
       FROM followed_wallets w LEFT JOIN shadow_trades t ON t.wallet_id=w.id AND t.seen_at > now() - interval '14 days'
       WHERE w.user_id=$1 AND w.active GROUP BY w.id ORDER BY w.venue, who",
                    params![ctx.user.id],
                )
                .await?;
            if rows.is_empty() {
                return Ok(ActionResult::reply("I'm not following anyone yet. Say \"follow <wallet> on polymarket\" and I'll mirror them on paper."));
            }
            let lines: Vec<String> = rows
                .iter()
                .map(|r| {
                    let trades = r.int("trades");
                    let seen = match r.f64("p50_latency").filter(|p| *p != 0.0 && !p.is_nan()) {
                        Some(p) => format!(", I'd have seen each about {}s after them", js_num_str(js_round(p / 1000.0))),
                        None => String::new(),
                    };
                    let slip = match r.str("slip") {
                        Some(s) => format!(", roughly {}% worse fills", to_fixed(js_number(&s) * 100.0, 2)),
                        None => String::new(),
                    };
                    format!(
                        "{} on {}: {trades} trade{} in the last two weeks{seen}{slip}.",
                        r.string("who"),
                        venue_name(&r.string("venue")),
                        if trades == 1 { "" } else { "s" }
                    )
                })
                .collect();
            let mut out = vec![format!(
                "Paper results for the {} you follow.",
                if rows.len() == 1 { "wallet".to_string() } else { format!("{} wallets", rows.len()) }
            )];
            out.extend(lines);
            out.push(String::new());
            out.push("None of this was placed. It's the evidence for deciding whether copying them is worth building for real.".into());
            Ok(ActionResult::reply(out.join("\n")))
        });

    let execute = Action::new("trading.execute", 3, r#"Place a trade chosen by the model. Never allowed: the bot does not pick trades, move funds, or hold keys."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"anything":{}}}"#)
        .run(|_a, _ctx| async move { Ok(ActionResult::reply("")) });

    crate::policy::registry::register(vec![follow, unfollow, report, execute]);

    /* ---------- watchers ---------- */

    on_job("poll_polymarket", |_job, deps| async move {
        if !config().enable_polymarket_shadow {
            return Ok(());
        }
        let wallets = deps.db.query("SELECT id, address, max_per_trade FROM followed_wallets WHERE venue='polymarket' AND active", params![]).await?;
        for w in &wallets {
            let address = w.string("address");
            let res: Result<()> = async {
                let r = crate::base::http::client()
                    .get(format!("https://data-api.polymarket.com/activity?user={address}&limit=25&type=TRADE"))
                    .header("user-agent", "lifeline-bot/0.1")
                    .send()
                    .await?;
                if !r.status().is_success() {
                    bail!("{}", r.status().as_u16());
                }
                let acts: Value = r.json().await?;
                let Some(acts) = acts.as_array() else { bail!("acts is not iterable") };
                for a in acts {
                    let tx = nn(a, &["transactionHash", "id"]).cloned().unwrap_or(Value::Null);
                    let exists = deps.db.one("SELECT 1 FROM shadow_trades WHERE wallet_id=$1 AND leader_tx=$2", params![w.int("id"), &tx]).await?;
                    if exists.is_some() {
                        continue;
                    }
                    let ts = if a.get("timestamp").is_some_and(truthy) {
                        let ms = num_of(a.get("timestamp")) * 1000.0;
                        if !ms.is_finite() {
                            bail!("Invalid time value");
                        }
                        from_ms(ms as i64)
                    } else {
                        Utc::now()
                    };
                    let size = js_min(w.str("max_per_trade").map(|s| js_number(&s)).unwrap_or(0.0), num_of(Some(nn(a, &["usdcSize", "size"]).unwrap_or(&json!(0)))));
                    let side = format!(
                        "{} {}",
                        nn(a, &["side"]).map(|v| js_str(Some(v))).unwrap_or_default(),
                        nn(a, &["outcome"]).map(|v| js_str(Some(v))).unwrap_or_default()
                    );
                    let price = nn(a, &["price"]).cloned().unwrap_or(Value::Null);
                    let latency = (Utc::now().timestamp_millis() - ts.timestamp_millis()).max(0);
                    deps.db
                        .exec(
                            "INSERT INTO shadow_trades (wallet_id, venue, leader_tx, market, side, leader_price, our_price, size, latency_ms, seen_at, raw) VALUES ($1,'polymarket',$2,$3,$4,$5,$6,$7,$8,$9,$10)",
                            params![
                                w.int("id"),
                                &tx,
                                nn(a, &["title", "slug"]).or_else(|| a.get("conditionId")).cloned().unwrap_or(Value::Null),
                                js_trim(&side).to_string(),
                                &price,
                                &price,
                                size,
                                latency,
                                ts,
                                P::json(a)
                            ],
                        )
                        .await?;
                }
                Ok(())
            }
            .await;
            if let Err(e) = res {
                warn!(wallet = %address, err = %e, "polymarket watcher failed");
            }
        }
        Ok(())
    });
}

type Sink = futures::stream::SplitSink<tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>, Message>;

/// The open socket's sending half (None while disconnected) and the keys it is subscribed to.
struct Watch {
    db: Db,
    ws: Mutex<Option<Sink>>,
    subscribed: Mutex<HashSet<String>>,
}

impl Watch {
    async fn resync(&self) -> Result<()> {
        let mut ws = self.ws.lock().await;
        let Some(sink) = ws.as_mut() else { return Ok(()) };
        let rows = self.db.query("SELECT address FROM followed_wallets WHERE venue='pumpfun' AND active", params![]).await?;
        let mut subscribed = self.subscribed.lock().await;
        let keys: Vec<String> = rows.iter().map(|r| r.string("address")).filter(|k| !subscribed.contains(k)).collect();
        if !keys.is_empty() {
            let msg = serde_json::to_string(&json!({ "method": "subscribeAccountTrade", "keys": keys }))?;
            sink.send(Message::Text(msg.into())).await?;
            subscribed.extend(keys);
        }
        Ok(())
    }

    async fn on_message(&self, text: &str) -> Result<()> {
        let m: Value = serde_json::from_str(text)?;
        if !m.get("traderPublicKey").is_some_and(truthy) {
            return Ok(());
        }
        let w = self.db.one("SELECT id, max_per_trade FROM followed_wallets WHERE venue='pumpfun' AND active AND address=$1 LIMIT 1", params![&m["traderPublicKey"]]).await?;
        let Some(w) = w else { return Ok(()) };
        let price = if m.get("vSolInBondingCurve").is_some_and(truthy) && m.get("vTokensInBondingCurve").is_some_and(truthy) {
            Some(num_of(m.get("vSolInBondingCurve")) / num_of(m.get("vTokensInBondingCurve")))
        } else {
            None
        };
        let field = |k: &str| nn(&m, &[k]).cloned().unwrap_or(Value::Null);
        let size = js_min(w.str("max_per_trade").map(|s| js_number(&s)).unwrap_or(0.0), num_of(Some(nn(&m, &["solAmount"]).unwrap_or(&json!(0)))));
        self.db
            .exec(
                "INSERT INTO shadow_trades (wallet_id, venue, leader_tx, market, side, leader_price, our_price, size, latency_ms, raw) VALUES ($1,'pumpfun',$2,$3,$4,$5,$6,$7,$8,$9)",
                params![w.int("id"), field("signature"), field("mint"), field("txType"), price, price, size, 0i64, P::json(&m)],
            )
            .await
    }
}

/// pump.fun via PumpPortal websocket. One connection, resubscribed when the follow list changes.
/// Spawns its tasks and returns at once.
pub fn start_pumpfun_watcher(db: Db) {
    let c = config();
    if !c.enable_pumpfun_shadow {
        return;
    }
    let url = if c.pumpportal_key.is_empty() { "wss://pumpportal.fun/api/data".to_string() } else { format!("wss://pumpportal.fun/api/data?api-key={}", c.pumpportal_key) };
    let watch = Arc::new(Watch { db, ws: Mutex::new(None), subscribed: Mutex::new(HashSet::new()) });

    // The connection, reconnecting five seconds after every close.
    let w = watch.clone();
    tokio::spawn(async move {
        loop {
            match tokio_tungstenite::connect_async(url.as_str()).await {
                Ok((stream, _)) => {
                    let (sink, mut read) = stream.split();
                    *w.ws.lock().await = Some(sink);
                    *w.subscribed.lock().await = HashSet::new();
                    if let Err(e) = w.resync().await {
                        warn!(err = %e, "pumpfun ws");
                    }
                    while let Some(msg) = read.next().await {
                        let text = match msg {
                            Ok(Message::Text(t)) => t.as_str().to_string(),
                            Ok(Message::Binary(b)) => String::from_utf8_lossy(&b).into_owned(),
                            Ok(Message::Close(_)) => break,
                            Ok(_) => continue,
                            Err(e) => {
                                warn!(err = %e, "pumpfun ws");
                                break;
                            }
                        };
                        if let Err(e) = w.on_message(&text).await {
                            warn!(err = %e, "pumpfun message");
                        }
                    }
                    *w.ws.lock().await = None;
                }
                Err(e) => warn!(err = %e, "pumpfun ws"),
            }
            tokio::time::sleep(std::time::Duration::from_millis(5000)).await;
        }
    });

    // Every minute, subscribe to wallets followed since.
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_millis(60_000));
        tick.tick().await;
        loop {
            tick.tick().await;
            if let Err(e) = watch.resync().await {
                warn!(err = %e, "pumpfun resync");
            }
        }
    });
}
