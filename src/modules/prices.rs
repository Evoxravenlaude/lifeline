//! Port of `lifeline-ts/src/modules/prices.ts` (169 lines of TypeScript).
//!
//! Price / volatility alerts and a read-only portfolio. CoinGecko's public
//! endpoint needs no key at this volume; balances come from public RPCs.
//! Tier 1 throughout: information, no fund control.

use crate::base::scheduler::{on_job, push, PushOpts};
use crate::prelude::*;
use std::sync::LazyLock;

const ALIAS: [(&str, &str); 15] = [
    ("btc", "bitcoin"), ("eth", "ethereum"), ("sol", "solana"), ("bnb", "binancecoin"), ("usdc", "usd-coin"), ("usdt", "tether"),
    ("matic", "polygon-ecosystem-token"), ("pol", "polygon-ecosystem-token"), ("arb", "arbitrum"), ("op", "optimism"),
    ("ton", "the-open-network"), ("hype", "hyperliquid"), ("bonk", "bonk"), ("wif", "dogwifcoin"), ("jup", "jupiter-exchange-solana"),
];

/// `coinId(s)`: a ticker or name to its CoinGecko id.
pub fn coin_id(s: &str) -> String {
    let l = s.to_lowercase();
    ALIAS.iter().find(|(k, _)| *k == l).map(|(_, v)| v.to_string()).unwrap_or(l)
}

/// `n.toLocaleString()` in Node's default English locale (and `toLocaleString("en-GB")`, which formats numbers the
/// same way): up to three decimals, rounded half away from zero on the shortest decimal form, commas every three digits.
pub fn to_locale_string(x: f64) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "∞".into() } else { "-∞".into() };
    }
    let neg = x.is_sign_negative() && x != 0.0;
    let s = js_num_str(x.abs());
    // Exponent forms: expand to plain digits first (shortest digits, shifted).
    let plain = if let Some((m, e)) = s.split_once('e') {
        let e: i32 = e.parse().unwrap_or(0);
        let (ip, fp) = m.split_once('.').unwrap_or((m, ""));
        let digits = format!("{ip}{fp}");
        let point = ip.len() as i32 + e;
        if point <= 0 {
            format!("0.{}{}", "0".repeat((-point) as usize), digits)
        } else if point as usize >= digits.len() {
            format!("{digits}{}", "0".repeat(point as usize - digits.len()))
        } else {
            format!("{}.{}", &digits[..point as usize], &digits[point as usize..])
        }
    } else {
        s
    };
    let (ip, fp) = plain.split_once('.').unwrap_or((&plain, ""));
    let mut frac: Vec<u8> = fp.bytes().take(3).collect();
    while frac.len() < 3 {
        frac.push(b'0');
    }
    let mut all: Vec<u8> = ip.bytes().chain(frac).map(|b| b - b'0').collect();
    if fp.as_bytes().get(3).is_some_and(|&b| b >= b'5') {
        let mut i = all.len();
        loop {
            if i == 0 {
                all.insert(0, 1);
                break;
            }
            i -= 1;
            if all[i] == 9 {
                all[i] = 0;
            } else {
                all[i] += 1;
                break;
            }
        }
    }
    let digits: String = all.iter().map(|d| (d + b'0') as char).collect();
    let (int_part, frac_part) = digits.split_at(digits.len() - 3);
    let frac_part = frac_part.trim_end_matches('0');
    let int_part = int_part.trim_start_matches('0');
    let int_part = if int_part.is_empty() { "0" } else { int_part };
    let mut grouped = String::new();
    for (i, c) in int_part.chars().enumerate() {
        if i > 0 && (int_part.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    let out = if frac_part.is_empty() { grouped } else { format!("{grouped}.{frac_part}") };
    if neg { format!("-{out}") } else { out }
}

#[derive(Debug, Clone)]
struct Rpc {
    url: String,
    native: &'static str,
    /// "evm" | "sol"
    kind: &'static str,
}

static RPC: LazyLock<Vec<(&'static str, Rpc)>> = LazyLock::new(|| {
    let env = |k: &str, d: &str| crate::base::config::env_opt(k).unwrap_or_else(|| d.to_string());
    vec![
        ("ethereum", Rpc { url: env("RPC_ETHEREUM", "https://ethereum-rpc.publicnode.com"), native: "ethereum", kind: "evm" }),
        ("base", Rpc { url: env("RPC_BASE", "https://base-rpc.publicnode.com"), native: "ethereum", kind: "evm" }),
        ("arbitrum", Rpc { url: env("RPC_ARBITRUM", "https://arbitrum-one-rpc.publicnode.com"), native: "ethereum", kind: "evm" }),
        ("polygon", Rpc { url: env("RPC_POLYGON", "https://polygon-bor-rpc.publicnode.com"), native: "polygon-ecosystem-token", kind: "evm" }),
        ("bsc", Rpc { url: env("RPC_BSC", "https://bsc-rpc.publicnode.com"), native: "binancecoin", kind: "evm" }),
        ("solana", Rpc { url: env("RPC_SOLANA", "https://api.mainnet-beta.solana.com"), native: "solana", kind: "sol" }),
    ]
});

fn rpc(chain: &str) -> Result<&'static Rpc> {
    RPC.iter().find(|(k, _)| *k == chain).map(|(_, v)| v).ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'native')"))
}

/// The prices in the order CoinGecko returned them (`Object.entries(j)`).
async fn fetch_prices_list(ids: &[String]) -> Result<Vec<(String, f64)>> {
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let mut uniq: Vec<&str> = Vec::new();
    for i in ids {
        if !uniq.contains(&i.as_str()) {
            uniq.push(i);
        }
    }
    let url = format!("https://api.coingecko.com/api/v3/simple/price?ids={}&vs_currencies=usd", uniq.join(","));
    let r = crate::base::http::client().get(url).header("accept", "application/json").send().await?;
    if !r.status().is_success() {
        bail!("coingecko {}", r.status().as_u16());
    }
    let j: Value = r.json().await?;
    let Value::Object(m) = j else { return Ok(vec![]) };
    Ok(m.into_iter().map(|(k, v)| (k, num_of(v.get("usd")))).collect())
}

/// `Number(v)` for a JSON value (undefined → NaN).
fn num_of(v: Option<&Value>) -> f64 {
    match v {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(b)) => if *b { 1.0 } else { 0.0 },
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => js_number(s),
        Some(Value::Array(a)) if a.is_empty() => 0.0,
        Some(Value::Array(a)) if a.len() == 1 => num_of(a.first()),
        Some(_) => f64::NAN,
    }
}

pub async fn fetch_prices(ids: &[String]) -> Result<std::collections::HashMap<String, f64>> {
    Ok(fetch_prices_list(ids).await?.into_iter().collect())
}

async fn native_balance(chain: &str, address: &str) -> Result<f64> {
    let c = rpc(chain)?;
    let body = if c.kind == "evm" {
        json!({ "jsonrpc": "2.0", "id": 1, "method": "eth_getBalance", "params": [address, "latest"] })
    } else {
        json!({ "jsonrpc": "2.0", "id": 1, "method": "getBalance", "params": [address] })
    };
    let r = crate::base::http::client().post(&c.url).header("content-type", "application/json").body(body.to_string()).send().await?;
    let j: Value = r.json().await?;
    if let Some(e) = j.get("error").filter(|e| truthy(e)) {
        bail!("{}", e.get("message").and_then(Value::as_str).unwrap_or("undefined"));
    }
    if c.kind == "evm" {
        let hex = j.get("result").and_then(Value::as_str).ok_or_else(|| anyhow!("Cannot convert undefined to a BigInt"))?;
        let v = match hex.strip_prefix("0x").or_else(|| hex.strip_prefix("0X")) {
            Some(h) => u128::from_str_radix(h, 16).map_err(|_| anyhow!("Cannot convert {hex} to a BigInt"))?,
            None => hex.trim().parse::<u128>().map_err(|_| anyhow!("Cannot convert {hex} to a BigInt"))?,
        };
        Ok(v as f64 / 1e18)
    } else {
        let v = j.get("result").ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'value')"))?;
        Ok(num_of(v.get("value")) / 1e9)
    }
}

fn price_of(px: &[(String, f64)], id: &str) -> Option<f64> {
    px.iter().find(|(k, _)| k == id).map(|(_, v)| *v)
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    let alert = Action::new("price.alert", 1, r#"Alert when a coin crosses a USD price ('eth above 4000', 'btc below 60000') or moves by a percent within a window ('eth moves 10% in 24h' is op 'move', target 10, pct_window 24). Leave target empty if the user gave no level; the bot will ask."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"coin":{"type":"string"},"op":{"type":"string","enum":["above","below","move"]},"target":{"type":"number","exclusiveMinimum":0},"pct_window":{"type":"integer","exclusiveMinimum":0,"maximum":168}},"required":["coin","op"]}"#)
        .needs(|args, _ctx| async move {
            if args.get("target").is_none_or(Value::is_null) {
                let coin = args["coin"].as_str().unwrap_or_default();
                let op = args["op"].as_str().unwrap_or_default();
                let q = if op == "move" {
                    format!("How big a move in {coin} should I watch for? A percent, like 10.")
                } else {
                    format!("What level for {coin}? A dollar price, like {}.", if op == "above" { "4000" } else { "3000" })
                };
                return Ok(Some(Ask::new("target", q)));
            }
            Ok(None)
        })
        .fill(|need, answer, _args, _ctx| {
            if need != "target" {
                return None;
            }
            let m = js_re!(r"(\d[\d,]*(?:\.\d+)?)\s*(k|m)?", "i").exec(answer)?;
            let mut n = js_number(&m.str(1).replace(',', ""));
            if m.get(2).is_some_and(|s| s.to_lowercase() == "k") {
                n *= 1000.0;
            }
            if m.get(2).is_some_and(|s| s.to_lowercase() == "m") {
                n *= 1_000_000.0;
            }
            if n > 0.0 { Some(obj! { "target" => n }) } else { None }
        })
        .run(|args, ctx| async move {
            let coin = args["coin"].as_str().unwrap_or_default().to_string();
            let op = args["op"].as_str().unwrap_or_default().to_string();
            let id = coin_id(&coin);
            let px = fetch_prices_list(std::slice::from_ref(&id)).await?;
            let Some(now) = price_of(&px, &id) else {
                bail!("I don't know a coin called \"{coin}\". Try its full name, or the CoinGecko id.");
            };
            let target = args.get("target").and_then(Value::as_f64).unwrap_or(f64::NAN);
            let window = args.get("pct_window").and_then(Value::as_f64);
            let r = ctx.db.one("INSERT INTO price_alerts (user_id, coin, op, target, pct_window) VALUES ($1,$2,$3,$4,$5) RETURNING id", params![ctx.user.id, id.clone(), op.clone(), target, if op == "move" { Some(window.unwrap_or(24.0)) } else { None }]).await?;
            let desc = if op == "move" {
                format!("moves {}% in {} hours", js_num_str(target), js_num_str(window.unwrap_or(24.0)))
            } else {
                format!("goes {op} ${}", to_locale_string(target))
            };
            let tail = if op == "move" { " This one keeps watching after it fires." } else { " It rings once, then it's done." };
            let rid = r.map(|r| r.int("id")).unwrap_or_default();
            Ok(ActionResult::reply(format!("I'll tell you when {id} {desc}. It's ${} right now.{tail}", to_locale_string(now))).with_undo(json!({ "id": rid })))
        })
        .undo(|p, ctx| async move {
            ctx.db.exec("DELETE FROM price_alerts WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Alert dropped.".to_string())
        });

    let price = Action::new("price.check", 1, r#"Current USD price of one or more coins."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"coins":{"minItems":1,"maxItems":10,"type":"array","items":{"type":"string"}}},"required":["coins"]}"#)
        .run(|args, _ctx| async move {
            let ids: Vec<String> = args["coins"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(coin_id).collect()).unwrap_or_default();
            let px = fetch_prices_list(&ids).await?;
            let lines: Vec<String> = ids
                .iter()
                .map(|i| match price_of(&px, i) {
                    Some(v) => format!("{i} is ${}", to_locale_string(v)),
                    None => format!("I don't know {i}; try its full name"),
                })
                .collect();
            Ok(ActionResult::reply(if lines.len() == 1 { format!("{}.", lines[0]) } else { lines.join("\n") }))
        });

    let wallet_add = Action::new("wallet.add", 1, r#"Add a public address to the read-only portfolio. Chains: ethereum, base, arbitrum, polygon, bsc, solana. Never ask for private keys."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"chain":{"type":"string","enum":["ethereum","base","arbitrum","polygon","bsc","solana"]},"address":{"type":"string","minLength":20},"label":{"type":"string"}},"required":["chain","address"]}"#)
        .run(|args, ctx| async move {
            let chain_raw = args["chain"].as_str().unwrap_or_default().to_string();
            let address = args["address"].as_str().unwrap_or_default().to_string();
            let label = args.get("label").and_then(Value::as_str).map(str::to_string);
            if js_re!(r"^[0-9a-f]{64}$", "i").test(&address) || address.split(' ').count() >= 12 {
                bail!("That looks like a private key or seed phrase, so I haven't kept it. I only take public addresses, and you should move whatever is on that one.");
            }
            let r = ctx.db.one("INSERT INTO wallets (user_id, chain, address, label) VALUES ($1,$2,$3,$4) ON CONFLICT (user_id, chain, address) DO UPDATE SET label=EXCLUDED.label RETURNING id", params![ctx.user.id, chain_raw.clone(), address.clone(), label.clone()]).await?;
            let chain = cap_first(&chain_raw);
            let who = match &label {
                Some(l) => format!("{l} (`{address}`)"),
                None => format!("`{address}`"),
            };
            let rid = r.map(|r| r.int("id")).unwrap_or_default();
            Ok(ActionResult::reply(format!("Watching {who} on {chain}. Say \"portfolio\" any time for the balances.")).with_undo(json!({ "id": rid })))
        })
        .undo(|p, ctx| async move {
            ctx.db.exec("DELETE FROM wallets WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Stopped watching that wallet.".to_string())
        });

    let portfolio = Action::new("portfolio", 1, r#"Native-token balances and USD value across the user's watched wallets."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .run(|_a, ctx| async move {
            let ws = ctx.db.query("SELECT chain, address, label FROM wallets WHERE user_id=$1 ORDER BY chain", params![ctx.user.id]).await?;
            if ws.is_empty() {
                return Ok(ActionResult::reply("I'm not watching any wallets yet. Say \"watch wallet <address> on base\" (or ethereum, arbitrum, polygon, bsc, solana) and I'll keep an eye on it."));
            }
            let natives = ws.iter().map(|w| rpc(&w.string("chain")).map(|c| c.native.to_string())).collect::<Result<Vec<_>>>()?;
            let px = fetch_prices_list(&natives).await?;
            let mut total = 0.0;
            let mut lines: Vec<String> = Vec::new();
            for w in &ws {
                let chain = w.string("chain");
                let address = w.string("address");
                let who = w.str("label").unwrap_or_else(|| js_slice(&address, 0, Some(8)));
                match native_balance(&chain, &address).await {
                    Ok(bal) => {
                        let native = rpc(&chain).map(|c| c.native).unwrap_or_default();
                        let usd = bal * price_of(&px, native).unwrap_or(0.0);
                        total += usd;
                        lines.push(format!("{who} on {chain}: {}, about ${}", to_fixed(bal, 4), to_fixed(usd, 2)));
                    }
                    Err(_) => lines.push(format!("{who} on {chain}: couldn't reach the chain just now")),
                }
            }
            lines.push(format!("About ${} in native coins all together. Tokens aren't counted yet.", to_fixed(total, 2)));
            Ok(ActionResult::reply(lines.join("\n")))
        });

    on_job("poll_prices", |_job, deps| async move {
        let alerts = deps.db.query("SELECT a.*, u.telegram_id FROM price_alerts a JOIN users u ON u.id=a.user_id WHERE a.active", params![]).await?;
        if alerts.is_empty() {
            return Ok(());
        }
        let coins: Vec<String> = alerts.iter().map(|a| a.string("coin")).collect();
        let px = match fetch_prices_list(&coins).await {
            Ok(px) => px,
            Err(e) => {
                warn!(err = %e, "price poll");
                return Ok(());
            }
        };
        for (coin, usd) in &px {
            deps.db.exec("INSERT INTO price_history (coin, usd) VALUES ($1,$2)", params![coin, *usd]).await?;
        }
        deps.db.exec("DELETE FROM price_history WHERE at < now() - interval '8 days'", params![]).await?;
        for a in &alerts {
            let coin = a.string("coin");
            let Some(now) = price_of(&px, &coin) else { continue };
            let op = a.string("op");
            let target = a.f64("target").unwrap_or(0.0);
            let mut fire = false;
            let mut msg = String::new();
            if op == "above" && now >= target {
                fire = true;
                msg = format!("{coin} just went above ${}. It's ${} now.", to_locale_string(target), to_locale_string(now));
            }
            if op == "below" && now <= target {
                fire = true;
                msg = format!("{coin} just dropped below ${}. It's ${} now.", to_locale_string(target), to_locale_string(now));
            }
            if op == "move" {
                let window = a.str("pct_window").unwrap_or_else(|| "null".into());
                let past = deps.db.one("SELECT usd FROM price_history WHERE coin=$1 AND at <= now() - ($2 || ' hours')::interval ORDER BY at DESC LIMIT 1", params![coin.clone(), window.clone()]).await?;
                if let Some(past) = past {
                    let was = past.num("usd");
                    let chg = ((now - was) / was) * 100.0;
                    if chg.abs() >= target {
                        fire = true;
                        msg = format!("{coin} is {} {}% in the last {window} hours, now ${}.", if chg > 0.0 { "up" } else { "down" }, to_fixed(chg.abs(), 1), to_locale_string(now));
                    }
                }
            }
            if !fire {
                continue;
            }
            let Some(user) = deps.get_user(a.int("user_id")).await else { continue };
            push(&deps, &user, "reminder", &msg, PushOpts { exempt: true, ..Default::default() }).await?;
            // price-cross alerts fire once; move alerts re-arm after the window
            if op == "move" {
                deps.db.exec("UPDATE price_alerts SET fired_at=now() WHERE id=$1", params![a.int("id")]).await?;
            } else {
                deps.db.exec("UPDATE price_alerts SET active=false, fired_at=now() WHERE id=$1", params![a.int("id")]).await?;
            }
        }
        Ok(())
    });

    crate::policy::registry::register(vec![alert, price, wallet_add, portfolio]);
}

pub async fn ensure_price_job(db: &Db) -> Result<()> {
    let exists = db.one("SELECT 1 FROM jobs WHERE kind='poll_prices' AND active", params![]).await?;
    if exists.is_none() {
        db.exec("INSERT INTO jobs (kind, run_at, cron, tz) VALUES ('poll_prices', now(), '*/5 * * * *', 'UTC')", params![]).await?;
    }
    Ok(())
}
