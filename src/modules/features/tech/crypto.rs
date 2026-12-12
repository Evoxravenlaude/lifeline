//! Port of `lifeline-ts/src/modules/features/tech/crypto.ts` (633 lines of TypeScript).
//!
//! Read-only crypto helpers: gas and fees, wallet activity alerts, a plain-words transaction explainer,
//! token and approval safety (GoPlus), and ENS / SNS name lookups.
//! Never trades, never signs, never asks for or keeps a seed phrase or private key.
#![allow(unused_imports)]

use super::shared::*;
use crate::base::plugins::{add_capability, add_cues, add_examples, add_rules, add_schema, add_system_job};
use crate::base::scheduler::{on_job, SchedulerDeps};
use crate::prelude::*;
use num_bigint::BigInt;
use std::collections::HashMap;

macro_rules! addr {
    () => {
        r"(0x[0-9a-fA-F]{40}|[1-9A-HJ-NP-Za-km-z]{32,44})"
    };
}
macro_rules! chain {
    () => {
        r"(eth|ethereum|mainnet|base|arb|arbitrum|op|optimism|polygon|matic|pol|bsc|bnb|bnb chain|binance|sol|solana)"
    };
}
macro_rules! safe {
    () => {
        "(?:safe|legit|ok|okay|a scam|a rug|a rug ?pull|a honeypot|risky)"
    };
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    add_schema("CREATE TABLE IF NOT EXISTS tech_gas_alerts (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), chain TEXT NOT NULL, below NUMERIC NOT NULL, active BOOLEAN NOT NULL DEFAULT true, fired_at TIMESTAMPTZ, created_at TIMESTAMPTZ DEFAULT now())");
    on_job("tech_gas", |_job, deps| async move { check_gas(&deps, Utc::now()).await });
    add_schema("CREATE TABLE IF NOT EXISTS tech_wallets (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), chain TEXT NOT NULL, address TEXT NOT NULL, label TEXT, alerts BOOLEAN NOT NULL DEFAULT true, created_at TIMESTAMPTZ DEFAULT now(), UNIQUE (user_id, chain, address))");
    add_schema("CREATE TABLE IF NOT EXISTS tech_wallet_state (user_id INT NOT NULL REFERENCES users(id), chain TEXT NOT NULL, address TEXT NOT NULL, last_block BIGINT, last_sig TEXT, last_error TEXT, checked_at TIMESTAMPTZ, PRIMARY KEY (user_id, chain, address))");
    on_job("tech_wallets", |_job, deps| async move { check_wallets(&deps, Utc::now()).await });

    crate::policy::registry::register(vec![gas_now(), gas_alert(), wallet_alerts(), tx_explain(), token_check(), approvals_check(), ens_lookup()]);

    /* ---------- jobs, words, cards ---------- */

    add_system_job("tech_gas", "1,6,11,16,21,26,31,36,41,46,51,56 * * * *");
    add_system_job("tech_wallets", "9,24,39,54 * * * *");

    let wallet = |m: &Caps| Some(Intent::new("walletwatch.add", obj! { "address" => m.s(1), "chain" => m.s(2), "label" => m.s(3) }));
    let token = |m: &Caps| Some(Intent::new("token.check", obj! { "address" => m.s(1), "chain" => m.s(2) }));
    add_rules(vec![
        rule(js_re!(r"^(?:gas now|gas fees?(?: now)?|network fees|current gas|gwei|gwei now|what'?s (?:the )?gas (?:now|at|right now)|(?:crypto|chain|onchain|on-chain) gas)\??$", "i"), |_| Some(Intent::new("gas.now", obj! {}))),
        rule(js_re!(concat!(r"^(?:what'?s\s+(?:the\s+)?)?(?:gas|fees|gas fees)(?:\s+now)?\s+(?:on|for)\s+", chain!(), r"(?:\s+now)?\??$"), "i"), |m| Some(Intent::new("gas.now", obj! { "chain" => m.s(1) }))),
        rule(js_re!(concat!(r"^", chain!(), r"\s+(?:gas|fees)(?:\s+now)?\??$"), "i"), |m| Some(Intent::new("gas.now", obj! { "chain" => m.s(1) }))),
        rule(
            js_re!(concat!(r"^(?:tell me|let me know|alert me|ping me|notify me)\s+(?:when|if|once)\s+(?:the\s+)?(?:", chain!(), r"\s+)?gas\s+(?:on\s+", chain!(), r"\s+)?(?:is|goes|drops|gets|falls|dips)?\s*(?:under|below|less than|<)\s*([\d.]+)\s*(?:gwei)?$"), "i"),
            |m| Some(Intent::new("gas.alert", obj! { "chain" => m.s(1).or_else(|| m.s(2)), "below" => js_number(m.str(3)) })),
        ),
        rule(js_re!(concat!(r"^(?:wallet|activity|transaction|tx)\s+alerts?\s+(?:for|on)\s+", addr!(), r"(?:\s+on\s+", chain!(), r")?(?:\s+(?:as|called)\s+(.+))?$"), "i"), wallet),
        rule(js_re!(concat!(r"^(?:watch|track|follow)\s+(?:the\s+)?(?:activity|transactions|txs)\s+(?:on|of|for)\s+", addr!(), r"(?:\s+on\s+", chain!(), r")?(?:\s+(?:as|called)\s+(.+))?$"), "i"), wallet),
        rule(
            js_re!(concat!(r"^(?:tell me|let me know|alert me|notify me|ping me)\s+(?:when|if)\s+", addr!(), r"\s+(?:moves|sends|receives|gets|transacts|has activity|does anything)(?:\s+(?:anything|funds|money|tokens))?(?:\s+on\s+", chain!(), r")?$"), "i"),
            |m| Some(Intent::new("walletwatch.add", obj! { "address" => m.s(1), "chain" => m.s(2) })),
        ),
        rule(
            js_re!(concat!(r"^(?:explain|decode|what (?:is|was|did)|what happened in|break down)\s+(?:this\s+|the\s+|my\s+)?(?:tx|txn|transaction)?\s*(0x[0-9a-fA-F]{64}|[1-9A-HJ-NP-Za-km-z]{64,90})(?:\s+(?:on|from)\s+", chain!(), r")?(?:\s+do)?\??$"), "i"),
            |m| Some(Intent::new("tx.explain", obj! { "hash" => m.s(1), "chain" => m.s(2) })),
        ),
        rule(js_re!(concat!(r"^is\s+(?:this\s+|the\s+)?(?:token|coin|contract|memecoin)\s+", safe!(), r"\??\s+", addr!(), r"(?:\s+on\s+", chain!(), r")?\??$"), "i"), token),
        rule(js_re!(concat!(r"^is\s+", addr!(), r"\s+(?:on\s+", chain!(), r"\s+)?", safe!(), r"(?:\s+on\s+", chain!(), r")?\??$"), "i"), |m| {
            Some(Intent::new("token.check", obj! { "address" => m.s(1), "chain" => m.s(2).or_else(|| m.s(3)) }))
        }),
        rule(js_re!(concat!(r"^(?:check|scan|audit|vet)\s+(?:this\s+|the\s+)?(?:token|coin|contract|memecoin)\s+", addr!(), r"(?:\s+on\s+", chain!(), r")?$"), "i"), token),
        rule(
            js_re!(concat!(r"^(?:check|scan|show|audit|review)\s+(?:my\s+|the\s+)?(?:token\s+)?(?:approvals?|allowances?)\s+(?:for\s+|of\s+|on\s+)?(0x[0-9a-fA-F]{40})(?:\s+on\s+", chain!(), r")?$"), "i"),
            |m| Some(Intent::new("approvals.check", obj! { "address" => m.s(1), "chain" => m.s(2) })),
        ),
        rule(js_re!(r"^(?:who\s+is|who'?s|whois|resolve|what(?:'s| is) the address (?:of|for))\s+([a-z0-9][a-z0-9_.-]*\.(?:eth|sol))\??$", "i"), |m| Some(Intent::new("ens.lookup", obj! { "query" => m.s(1) }))),
        rule(
            js_re!(concat!(r"^(?:who\s+is|whois|who owns|reverse(?:\s+lookup)?|(?:ens|sns)\s+name\s+(?:of|for)|what(?:'s| is) the name (?:of|for))\s+", addr!(), r"\??$"), "i"),
            |m| Some(Intent::new("ens.lookup", obj! { "query" => m.s(1) })),
        ),
    ]);
    const A: &str = "0x1234567890abcdef1234567890abcdef12345678";
    const S: &str = "7xKXtg2CW87d97TXJSDpbD5jBkheTqA83TZRuJosgAsU";
    add_examples("gas.now", &["gas now", "gas fees", "gas on base", "what's gas on arbitrum", "solana fees", "eth gas"]);
    add_examples("gas.alert", &["tell me when ETH gas is under 5 gwei", "alert me when gas on base drops below 0.01 gwei"]);
    let ww = [format!("wallet alerts for {A} on base"), format!("watch activity on {S}"), format!("tell me when {A} moves")];
    add_examples("walletwatch.add", &ww.iter().map(String::as_str).collect::<Vec<_>>());
    let tx = [format!("explain tx 0x{}", "ab".repeat(32)), format!("explain tx 0x{} on base", "cd".repeat(32)), "explain 5VERv8NMvzbJMEkV8xnrLkEaWRtSz9CosKDYjCJjBRnbJLgp8uirBgmQpjKhoR4tjF3ZpRzrFmBV6UjKdiSZkQUW".to_string()];
    add_examples("tx.explain", &tx.iter().map(String::as_str).collect::<Vec<_>>());
    let tk = [format!("is this token safe {A} on base"), format!("check token {A} on bsc"), format!("is {S} a scam")];
    add_examples("token.check", &tk.iter().map(String::as_str).collect::<Vec<_>>());
    let ap = [format!("check my approvals {A}"), format!("check approvals {A} on arbitrum")];
    add_examples("approvals.check", &ap.iter().map(String::as_str).collect::<Vec<_>>());
    let en = ["who is vitalik.eth".to_string(), "resolve toly.sol".to_string(), format!("who is {A}")];
    add_examples("ens.lookup", &en.iter().map(String::as_str).collect::<Vec<_>>());
    add_cues("gas", &["gas", "gwei", "fees", "network fee", "priority fee", "base fee"]);
    add_cues("walletwatch", &["wallet alert", "wallet activity", "incoming", "outgoing", "transactions on", "moves funds", "receives", "sends"]);
    add_cues("tx", &["tx", "txn", "transaction", "hash", "explain tx", "what happened in", "signature"]);
    add_cues("token", &["is this token safe", "honeypot", "rug", "scam token", "token safe", "contract safe", "red flags", "goplus"]);
    add_cues("approvals", &["approval", "approvals", "allowance", "revoke", "revoke.cash", "unlimited approval"]);
    add_cues("ens", &[".eth", ".sol", "ens", "sns", "resolve", "who is 0x", "name service"]);

    add_capability(
        card(
            "cryptosafety",
            "Transactions, tokens and names",
            &["explain tx", "transaction", "honeypot", "rug", "is this token safe", "approvals", "revoke", "ens", ".eth", ".sol", "who is"],
            "Paste a transaction and I explain it in plain words: who sent what to whom, whether it worked and the fee, on Ethereum, Base, Arbitrum, Optimism, Polygon, BNB Chain and Solana. I scan tokens for red flags like honeypots, minting and high taxes, list risky approvals on your wallet, and look up .eth and .sol names.",
            &["explain tx 0x...", "is this token safe 0x... on base", "check my approvals 0x...", "who is vitalik.eth", "resolve toly.sol"],
            "Token scans never say \"safe\", only what red flags were or weren't found. For approvals I give you a revoke.cash link to revoke them yourself.",
            Some("Read only. I never trade, sign or revoke, and I never ask for a seed phrase or private key."),
        ),
        "Work, code and crypto",
    );
}

/* =====================================================================
 * 7. Gas and fees
 * ===================================================================== */

pub fn gwei(n: f64) -> String {
    if n >= 10.0 {
        fixed(n, 0)
    } else if n >= 1.0 {
        fixed(n, 1)
    } else {
        js_num_str(to_precision_num(n, 2))
    }
}

pub async fn gas_price(chain: &str) -> Result<f64> {
    let c = evm_req(chain)?;
    let r = rpc(&c.rpc, "eth_gasPrice", vec![]).await?;
    Ok(big_f64(&js_bigint(Some(&r))?) / 1e9)
}

/// Ethereum's next base fee and the median tip over the last five blocks, in gwei.
async fn eth_fees() -> Result<Option<(f64, f64)>> {
    let Ok(h) = rpc(&evm_req("ethereum")?.rpc, "eth_feeHistory", vec![json!("0x5"), json!("latest"), json!([50])]).await else { return Ok(None) };
    let base_fees = arr(h.get("baseFeePerGas"));
    if base_fees.is_empty() {
        return Ok(None);
    }
    let mut tips: Vec<f64> = Vec::new();
    for r in arr(nn(h.get("reward"))) {
        tips.push(big_f64(&js_bigint(r.get(0))?) / 1e9);
    }
    tips.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let base = big_f64(&js_bigint(base_fees.last())?) / 1e9;
    Ok(Some((base, if tips.is_empty() { 0.0 } else { tips[tips.len() / 2] })))
}

/// Median priority fee (micro-lamports per compute unit) over recent slots.
pub async fn solana_priority() -> Option<f64> {
    let r = rpc(&solana_rpc(), "getRecentPrioritizationFees", vec![]).await.ok()?;
    let list = arr(Some(&r));
    if list.is_empty() {
        return None;
    }
    let mut fees: Vec<f64> = list.iter().map(|x| jnum(x.get("prioritizationFee"))).filter(|x| *x > 0.0).collect();
    fees.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    Some(if fees.is_empty() { 0.0 } else { fees[fees.len() / 2] })
}

const GAS_CHAINS: [&str; 5] = ["ethereum", "base", "arbitrum", "optimism", "polygon"];

fn gas_now() -> Action {
    Action::new("gas.now", 1, r#"Current gas and network fees: Ethereum, Base, Arbitrum, Optimism and Polygon (gwei, from public RPC) and Solana priority fees. `chain` optional to ask about one (ethereum, base, arbitrum, optimism, polygon, bsc, solana)."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"chain":{"type":"string"}}}"#)
        .run(|args, _ctx| async move {
            let arg = args.get("chain").and_then(Value::as_str).map(str::to_string);
            let one = chain_of(arg.as_deref());
            if arg.as_deref().is_some_and(|c| !c.is_empty()) && one.is_none() {
                bail!("I read gas on Ethereum, Base, Arbitrum, Optimism, Polygon, BNB Chain and Solana. Which of those?");
            }
            let mut lines: Vec<String> = Vec::new();
            if one == Some("solana") {
                let Some(p) = solana_priority().await else { return Err(sorry_msg("Solana's public RPC", "down")) };
                return Ok(ActionResult::reply(format!(
                    "Solana fees: the base fee is 0.000005 SOL a signature, and priority fees are around {} micro-lamports per compute unit lately.",
                    locale_en(js_round(p), None, None)
                )));
            }
            let chains: Vec<&'static str> = match one {
                Some(c) => vec![c],
                None => GAS_CHAINS.to_vec(),
            };
            let prices_f = futures::future::join_all(chains.iter().map(|c| async move { gas_price(c).await.ok() }));
            let fees_f = async {
                if chains.contains(&"ethereum") { eth_fees().await } else { Ok(None) }
            };
            let sol_f = async {
                if one.is_some() { None } else { solana_priority().await }
            };
            let px_f = async { crate::modules::prices::fetch_prices(&["ethereum".to_string()]).await.unwrap_or_default() };
            let (prices, fees, sol, px) = futures::join!(prices_f, fees_f, sol_f, px_f);
            let fees = fees?;
            if prices.iter().all(Option::is_none) {
                return Err(sorry_msg("the public RPCs", "down"));
            }
            for (i, c) in chains.iter().enumerate() {
                let Some(p) = prices[i] else {
                    lines.push(format!("- {}: couldn't reach it just now", chain_name(c)));
                    continue;
                };
                let extra = match fees {
                    Some((base, tip)) if *c == "ethereum" => format!(" (base {}, tip {})", gwei(base), gwei(tip)),
                    _ => String::new(),
                };
                lines.push(format!("- {} {} gwei{extra}", chain_name(c), gwei(p)));
            }
            if let Some(s) = sol {
                lines.push(format!("- Solana priority fees around {} micro-lamports per compute unit", locale_en(js_round(s), None, None)));
            }
            let eth_idx = chains.iter().position(|c| *c == "ethereum");
            let eth = px.get("ethereum").copied().unwrap_or(0.0);
            let tail = match eth_idx.and_then(|i| prices[i]) {
                Some(p) if eth != 0.0 && !eth.is_nan() => format!("\nA plain ETH transfer on Ethereum costs about ${} right now.", fixed(21000.0 * p * 1e-9 * eth, 2)),
                _ => String::new(),
            };
            Ok(ActionResult::reply(format!("Gas right now:\n{}{tail}", lines.join("\n"))))
        })
}

fn gas_alert() -> Action {
    Action::new("gas.alert", 1, r#"Tell the person once when gas on an EVM chain drops under a level in gwei ('tell me when ETH gas is under 5 gwei'), then stop. `chain` defaults to ethereum."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"chain":{"type":"string"},"below":{"type":"number","exclusiveMinimum":0,"maximum":100000}},"required":["below"]}"#)
        .run(|args, ctx| async move {
            let chain = chain_of(Some(args.get("chain").and_then(Value::as_str).unwrap_or("ethereum")));
            let chain = match chain {
                Some(c) if c != "solana" => c,
                _ => bail!("I can watch gas on Ethereum, Base, Arbitrum, Optimism, Polygon and BNB Chain. Solana fees don't work in gwei, so I can't set a level there."),
            };
            let below = args["below"].as_f64().unwrap_or(f64::NAN);
            let now = gas_price(chain).await.ok();
            let r = ctx.db.one("INSERT INTO tech_gas_alerts (user_id, chain, below) VALUES ($1,$2,$3) RETURNING id", params![ctx.user.id, chain, below]).await?;
            let id = id_of(r)?;
            let b = js_num_str(below);
            if let Some(n) = now.filter(|n| *n <= below) {
                return Ok(ActionResult::reply(format!("{} gas is already under {b} gwei: {} right now. I'll still tell you next time it dips after rising, once.", chain_name(chain), gwei(n))).with_undo(json!({ "id": id })));
            }
            let at = now.map(|n| format!(" It's {} gwei now.", gwei(n))).unwrap_or_default();
            Ok(ActionResult::reply(format!("I'll tell you once when {} gas drops under {b} gwei, then stop.{at}", chain_name(chain))).with_undo(json!({ "id": id })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM tech_gas_alerts WHERE id=$1 AND user_id=$2", params![p.get("id"), ctx.user.id]).await?;
            Ok("Gas alert dropped.".to_string())
        })
}

pub async fn check_gas(deps: &SchedulerDeps, now: DateTime<Utc>) -> Result<()> {
    let alerts = deps.db.query("SELECT * FROM tech_gas_alerts WHERE active ORDER BY id LIMIT 500", params![]).await?;
    if alerts.is_empty() {
        return Ok(());
    }
    let mut prices: HashMap<String, Option<f64>> = HashMap::new();
    for c in uniq(alerts.iter().map(|a| a.string("chain"))) {
        let p = gas_price(&c).await.ok();
        prices.insert(c, p);
    }
    let mut touched: Vec<i64> = Vec::new();
    for a in &alerts {
        let chain = a.string("chain");
        let Some(Some(p)) = prices.get(&chain).copied() else { continue };
        let below = a.num("below");
        if p > below {
            continue;
        }
        let uid = a.int("user_id");
        queue(&deps.db, uid, "gas", "urgent", &format!("{} gas is down to {} gwei, under your {}. That alert is done; set another any time.", chain_name(&chain), gwei(p), js_num_str(below)), now, None).await?;
        deps.db.query("UPDATE tech_gas_alerts SET active=false, fired_at=$2 WHERE id=$1", params![a.int("id"), now]).await?;
        if !touched.contains(&uid) {
            touched.push(uid);
        }
    }
    if !touched.is_empty() {
        flush(deps, now, Some(touched)).await?;
    }
    Ok(())
}

/* =====================================================================
 * 8. Wallet activity
 * ===================================================================== */

fn etherscan_key() -> String {
    std::env::var("ETHERSCAN_API_KEY").unwrap_or_default()
}

const KNOWN_MINTS: [(&str, &str); 5] = [
    ("EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v", "USDC"),
    ("Es9vMFrzaCERmJfrF4H2FYD4KCoNkY11McCe8BenwNYB", "USDT"),
    ("DezXAZ8z7PnrnRJjz3wXBoRgixCa6xjnB7YaB1pPB263", "BONK"),
    ("JUPyiwrYJFskUPiHa7hkeR8VUtAeFoSYbKedZNsDvCN", "JUP"),
    ("So11111111111111111111111111111111111111112", "wrapped SOL"),
];

fn mint_name(m: &str) -> String {
    KNOWN_MINTS.iter().find(|(k, _)| *k == m).map(|(_, v)| v.to_string()).unwrap_or_else(|| format!("of token {}", short(m)))
}

/// A wallet to watch: from the portfolio (`source` "portfolio") or an activity watch of our own ("tech").
#[derive(Debug, Clone, PartialEq)]
pub struct WatchedWallet {
    pub user_id: i64,
    pub chain: String,
    pub address: String,
    pub label: Option<String>,
    pub source: String,
}

/// Wallets to watch: the person's portfolio wallets (the core `wallets` table, read only) unless muted, plus their own activity watches.
pub async fn watched_wallets(db: &Db, user_id: Option<i64>) -> Result<Vec<WatchedWallet>> {
    let rows = db
        .query(
            "SELECT w.user_id, w.chain, w.address, w.label, 'portfolio' AS source FROM wallets w
       WHERE ($1::int IS NULL OR w.user_id=$1) AND NOT EXISTS (SELECT 1 FROM tech_wallets t WHERE t.user_id=w.user_id AND t.chain=w.chain AND lower(t.address)=lower(w.address))
     UNION ALL
     SELECT t.user_id, t.chain, t.address, t.label, 'tech' AS source FROM tech_wallets t WHERE t.alerts AND ($1::int IS NULL OR t.user_id=$1)",
            params![user_id],
        )
        .await?;
    Ok(rows
        .iter()
        .map(|r| WatchedWallet { user_id: r.int("user_id"), chain: r.string("chain"), address: r.string("address"), label: r.str("label"), source: r.string("source") })
        .collect())
}

fn wallet_alerts() -> Action {
    Action::new("walletwatch.add", 1, r#"Tell the person about new incoming and outgoing transactions on a public wallet address (read only): Solana for free, EVM chains (ethereum, base, arbitrum, optimism, polygon, bsc) through Etherscan. Merged, at most every 15 minutes. Wallets already in their portfolio are covered automatically. Never take private keys or seed phrases."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"address":{"type":"string","minLength":20,"maxLength":200},"chain":{"type":"string"},"label":{"type":"string","maxLength":40}},"required":["address"]}"#)
        .run(|args, ctx| async move {
            let address = js_trim(args["address"].as_str().unwrap_or("")).to_string();
            let arg_chain = args.get("chain").and_then(Value::as_str).map(str::to_string);
            let label = args.get("label").and_then(Value::as_str).map(str::to_string);
            if looks_secret(&address).is_some() && !is_evm_address(&address) && !is_sol_address(&address) {
                bail!("{SEED_REFUSAL}");
            }
            let sol = is_sol_address(&address) && !is_evm_address(&address);
            if !sol && !is_evm_address(&address) {
                bail!("That doesn't look like a wallet address. An EVM one starts with 0x and has 40 characters after it; a Solana one is 32 to 44 letters and numbers.");
            }
            let chain = if sol { Some("solana") } else { chain_of(Some(arg_chain.as_deref().unwrap_or("ethereum"))) };
            let chain = match chain {
                Some(c) if !(sol && arg_chain.as_deref().is_some_and(|a| !a.is_empty()) && chain_of(arg_chain.as_deref()) != Some("solana")) => c,
                _ => bail!("Which chain is it on? Ethereum, Base, Arbitrum, Optimism, Polygon, BNB Chain or Solana."),
            };
            let r = ctx
                .db
                .one(
                    "INSERT INTO tech_wallets (user_id, chain, address, label, alerts) VALUES ($1,$2,$3,$4,true) ON CONFLICT (user_id, chain, address) DO UPDATE SET alerts=true, label=COALESCE(EXCLUDED.label, tech_wallets.label) RETURNING id",
                    params![ctx.user.id, chain, address.clone(), label.clone()],
                )
                .await?;
            let id = id_of(r)?;
            let name = match label.as_deref().filter(|l| !l.is_empty()) {
                Some(l) => format!("{l} (`{address}`)"),
                None => format!("`{address}`"),
            };
            let key_note = if chain != "solana" && etherscan_key().is_empty() {
                " EVM activity comes from Etherscan, and this server doesn't have an Etherscan key yet (ETHERSCAN_API_KEY), so I'll start as soon as it does."
            } else {
                ""
            };
            Ok(ActionResult::reply(format!(
                "I'll tell you when {name} sends or receives on {}, a few transactions in one message, at most every 15 minutes, and never during your quiet hours.{key_note} Say \"stop watching {}\" to end it.",
                chain_name(chain),
                label.unwrap_or_else(|| short(&address))
            ))
            .with_undo(json!({ "id": id })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM tech_wallets WHERE id=$1 AND user_id=$2", params![p.get("id"), ctx.user.id]).await?;
            Ok("Stopped those wallet alerts.".to_string())
        })
}

struct Move {
    #[allow(dead_code)]
    key: String,
    block: f64,
    text: String,
}

fn lower_of(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).map(str::to_lowercase)
}

async fn evm_moves(chain: &str, address: &str, from_block: f64) -> Result<(Vec<Move>, f64)> {
    let c = evm_req(chain)?;
    let base = format!(
        "https://api.etherscan.io/v2/api?chainid={}&module=account&address={address}&startblock={}&endblock=99999999&page=1&offset=10&sort=desc&apikey={}",
        c.id,
        js_num_str(from_block),
        etherscan_key()
    );
    let get = |action: &'static str| {
        let url = format!("{base}&action={action}");
        async move {
            let j = get_json(&url, FetchOpts::default()).await?;
            let result = j.get("result");
            if j.get("status") == Some(&json!("1")) && result.is_some_and(Value::is_array) {
                return Ok(arr(result).to_vec());
            }
            if js_re!(r"no transactions found", "i").test(&jstr(j.get("message"))) || result.is_some_and(|r| r.as_array().is_some_and(Vec::is_empty)) {
                return Ok(Vec::new());
            }
            let why = match result {
                Some(Value::String(s)) => s.clone(),
                _ => nn(j.get("message")).map(|m| jstr(Some(m))).unwrap_or_else(|| "error".into()),
            };
            Err(anyhow!("etherscan: {why}"))
        }
    };
    let (txs, toks): (Vec<Value>, Vec<Value>) = futures::try_join!(get("txlist"), get("tokentx"))?;
    let me = address.to_lowercase();
    let mut out: Vec<Move> = Vec::new();
    for t in &txs {
        let v = units_of(Some(nn(t.get("value")).unwrap_or(&json!("0"))), 18.0)?;
        let failed = t.get("isError") == Some(&json!("1"));
        let fname = nn(t.get("functionName")).map(|f| jstr(Some(f))).unwrap_or_default();
        let fname = fname.split('(').next().unwrap_or("").to_string();
        let from_me = lower_of(t.get("from")).as_deref() == Some(me.as_str());
        let text = if from_me {
            if v > 0.0 {
                format!("sent {} {} to {}{}", amount(v), c.native, short(&jstr(t.get("to"))), if failed { " (it failed)" } else { "" })
            } else {
                format!("made a transaction{}{}", if fname.is_empty() { String::new() } else { format!(" ({fname})") }, if failed { " that failed" } else { "" })
            }
        } else {
            format!("received {} {} from {}", amount(v), c.native, short(&jstr(t.get("from"))))
        };
        if !from_me && v == 0.0 {
            continue;
        }
        out.push(Move { key: jstr(t.get("hash")), block: jnum(t.get("blockNumber")), text });
    }
    for t in &toks {
        let dec = jnum(Some(nn(t.get("tokenDecimal")).unwrap_or(&json!(18))));
        let v = units_of(Some(nn(t.get("value")).unwrap_or(&json!("0"))), dec)?;
        let sym = jstr(t.get("tokenSymbol"));
        let text = if lower_of(t.get("from")).as_deref() == Some(me.as_str()) {
            format!("sent {} {sym} to {}", amount(v), short(&jstr(t.get("to"))))
        } else {
            format!("received {} {sym} from {}", amount(v), short(&jstr(t.get("from"))))
        };
        out.push(Move { key: format!("{}:{sym}", jstr(t.get("hash"))), block: jnum(t.get("blockNumber")), text });
    }
    let mut max_block = 0.0f64;
    for t in txs.iter().chain(toks.iter()) {
        let b = jnum(t.get("blockNumber"));
        let b = if b.is_nan() { 0.0 } else { b };
        if b > max_block {
            max_block = b;
        }
    }
    out.sort_by(|a, b| b.block.partial_cmp(&a.block).unwrap_or(std::cmp::Ordering::Equal));
    Ok((out, max_block))
}

/// What a Solana transaction did to `address`: SOL in or out (fee excluded) and token changes.
pub fn solana_changes(tx: &Value, address: &str) -> Vec<String> {
    let keys: Vec<String> = arr(tx.get("transaction").and_then(|t| t.get("message")).and_then(|m| m.get("accountKeys")))
        .iter()
        .map(|k| if let Value::String(s) = k { s.clone() } else { jstr(k.get("pubkey")) })
        .collect();
    let empty = json!({});
    let meta = nn(tx.get("meta")).unwrap_or(&empty);
    let mut out: Vec<String> = Vec::new();
    if let Some(i) = keys.iter().position(|k| k == address) {
        let bal = |k: &str| jnum(Some(nn(meta.get(k).and_then(|b| b.get(i))).unwrap_or(&json!(0))));
        let mut d = (bal("postBalances") - bal("preBalances")) / 1e9;
        if i == 0 {
            d += jnum(Some(nn(meta.get("fee")).unwrap_or(&json!(0)))) / 1e9;
        }
        if d.abs() >= 0.000001 {
            out.push(if d > 0.0 { format!("received {} SOL", amount(d)) } else { format!("sent {} SOL", amount(-d)) });
        }
    }
    let bal = |list: Option<&Value>| -> Vec<(String, f64)> {
        let mut m: Vec<(String, f64)> = Vec::new();
        for b in arr(nn(list)).iter().filter(|b| b.get("owner").and_then(Value::as_str) == Some(address)) {
            let ui = b.get("uiTokenAmount");
            let amt = nn(ui.and_then(|u| u.get("uiAmountString"))).or_else(|| nn(ui.and_then(|u| u.get("uiAmount"))));
            let v = jnum(Some(amt.unwrap_or(&json!(0))));
            let mint = jstr(b.get("mint"));
            match m.iter_mut().find(|(k, _)| *k == mint) {
                Some(slot) => slot.1 = v,
                None => m.push((mint, v)),
            }
        }
        m
    };
    let pre = bal(meta.get("preTokenBalances"));
    let post = bal(meta.get("postTokenBalances"));
    let get = |l: &[(String, f64)], k: &str| l.iter().find(|(m, _)| m == k).map(|(_, v)| *v);
    for mint in uniq(pre.iter().chain(post.iter()).map(|(k, _)| k.clone())) {
        let d = get(&post, &mint).unwrap_or(0.0) - get(&pre, &mint).unwrap_or(0.0);
        if d.abs() > 0.0 {
            out.push(if d > 0.0 { format!("received {} {}", amount(d), mint_name(&mint)) } else { format!("sent {} {}", amount(-d), mint_name(&mint)) });
        }
    }
    out
}

pub async fn check_wallets(deps: &SchedulerDeps, now: DateTime<Utc>) -> Result<()> {
    let wallets = watched_wallets(&deps.db, None).await?;
    if wallets.is_empty() {
        return Ok(());
    }
    let state: HashMap<String, Row> = deps
        .db
        .query("SELECT * FROM tech_wallet_state", params![])
        .await?
        .into_iter()
        .map(|s| (format!("{}|{}|{}", rs(&s, "user_id"), rs(&s, "chain"), rs(&s, "address")), s))
        .collect();
    let key = |w: &WatchedWallet| format!("{}|{}|{}", w.user_id, w.chain, w.address);
    let checked = |w: &WatchedWallet| state.get(&key(w)).and_then(|s| s.time("checked_at")).map(|t| t.timestamp_millis()).unwrap_or(0);
    let mut list: Vec<WatchedWallet> = wallets.into_iter().filter(|w| w.chain == "solana" || (evm_chain(&w.chain).is_some() && !etherscan_key().is_empty())).collect();
    list.sort_by_key(|w| checked(w));
    list.truncate(40);
    let touched: std::sync::Mutex<Vec<i64>> = std::sync::Mutex::new(Vec::new());
    // Etherscan's free plan allows 3 calls a second, so EVM wallets go one at a time.
    in_batches(list, 1, |w: WatchedWallet| {
        let state = &state;
        let touched = &touched;
        let k = key(&w);
        async move {
            let s = state.get(&k);
            let who = match w.label.as_deref().filter(|l| !l.is_empty()) {
                Some(l) => l.to_string(),
                None => short(&w.address),
            };
            let mut lines: Vec<String> = Vec::new();
            // last_block as node-pg gives it (int8 as text), or the new number.
            let mut last_block: Option<String> = s.and_then(|s| s.str("last_block"));
            let mut last_sig: Option<String> = s.and_then(|s| s.str("last_sig"));
            let mut error: Option<String> = None;
            let mut link = String::new();
            let looked: Result<()> = async {
                if w.chain == "solana" {
                    let mut opts = Map::new();
                    opts.insert("limit".into(), json!(10));
                    if let Some(sig) = last_sig.as_ref().filter(|s| !s.is_empty()) {
                        opts.insert("until".into(), json!(sig));
                    }
                    let sigs_v = rpc(&solana_rpc(), "getSignaturesForAddress", vec![json!(w.address), Value::Object(opts)]).await?;
                    let sigs = arr(nn(Some(&sigs_v)));
                    if s.is_some() {
                        for sg in sigs.iter().take(3) {
                            let tx = rpc(&solana_rpc(), "getTransaction", vec![sg.get("signature").cloned().unwrap_or(Value::Null), json!({ "encoding": "jsonParsed", "maxSupportedTransactionVersion": 0 })]).await.ok();
                            let ch = match tx.as_ref().filter(|t| truthy(t)) {
                                Some(t) => solana_changes(t, &w.address),
                                None => vec![],
                            };
                            if ch.is_empty() {
                                lines.push(format!("made a transaction{}", if jtruthy(sg.get("err")) { " that failed" } else { "" }));
                            } else {
                                lines.extend(ch);
                            }
                        }
                        if sigs.len() > 3 {
                            let more = sigs.len() - 3;
                            lines.push(format!("{more} more transaction{}", if more == 1 { "" } else { "s" }));
                        }
                    }
                    if let Some(first) = sigs.first().and_then(|f| f.get("signature")).filter(|v| truthy(v)) {
                        last_sig = Some(jstr(Some(first)));
                    }
                    link = format!("https://solscan.io/account/{}", w.address);
                } else {
                    let from = match &last_block {
                        Some(b) => js_number(b) + 1.0,
                        None => 0.0,
                    };
                    let (moves, max_block) = evm_moves(&w.chain, &w.address, from).await?;
                    if s.is_some() {
                        lines = moves.iter().take(4).map(|m| m.text.clone()).collect();
                        if moves.len() > 4 {
                            lines.push(format!("{} more", moves.len() - 4));
                        }
                    }
                    let prev = last_block.as_deref().map(js_number).unwrap_or(0.0);
                    let lb = if prev.is_nan() || max_block.is_nan() { f64::NAN } else { prev.max(max_block) };
                    last_block = Some(js_num_str(lb));
                    link = format!("{}/address/{}", evm_req(&w.chain)?.explorer, w.address);
                }
                Ok(())
            }
            .await;
            if let Err(e) = looked {
                let msg = js_slice(&e.to_string(), 0, Some(200));
                warn!(chain = %w.chain, err = %msg, "wallet activity check failed");
                error = Some(msg);
            }
            if !lines.is_empty() {
                queue(&deps.db, w.user_id, "wallets", "live", &format!("{who} on {}: {}.\n{link}", chain_name(&w.chain), lines.join(", ")), now, None).await?;
                let mut t = touched.lock().unwrap_or_else(|e| e.into_inner());
                if !t.contains(&w.user_id) {
                    t.push(w.user_id);
                }
            }
            // A first look that failed sets no baseline, so the next good look doesn't replay old history as new.
            if error.is_some() && s.is_none() {
                return Ok(());
            }
            if let Some(err) = &error {
                deps.db
                    .query("UPDATE tech_wallet_state SET last_error=$4, checked_at=$5 WHERE user_id=$1 AND chain=$2 AND address=$3", params![w.user_id, w.chain.clone(), w.address.clone(), err.clone(), now])
                    .await?;
                return Ok(());
            }
            deps.db
                .query(
                    "INSERT INTO tech_wallet_state (user_id, chain, address, last_block, last_sig, last_error, checked_at) VALUES ($1,$2,$3,$4,$5,$6,$7)
       ON CONFLICT (user_id, chain, address) DO UPDATE SET last_block=EXCLUDED.last_block, last_sig=EXCLUDED.last_sig, last_error=EXCLUDED.last_error, checked_at=EXCLUDED.checked_at",
                    params![w.user_id, w.chain.clone(), w.address.clone(), last_block, last_sig, error, now],
                )
                .await?;
            Ok(())
        }
    })
    .await;
    let touched = touched.into_inner().unwrap_or_else(|e| e.into_inner());
    if !touched.is_empty() {
        flush(deps, now, Some(touched)).await?;
    }
    Ok(())
}

/* =====================================================================
 * 9. Transaction explainer
 * ===================================================================== */

const KNOWN_SIGS: [(&str, &str); 15] = [
    ("0xa9059cbb", "transfer(address,uint256)"),
    ("0x095ea7b3", "approve(address,uint256)"),
    ("0x23b872dd", "transferFrom(address,address,uint256)"),
    ("0xa22cb465", "setApprovalForAll(address,bool)"),
    ("0x3593564c", "execute(bytes,bytes[],uint256)"),
    ("0xac9650d8", "multicall(bytes[])"),
    ("0x5ae401dc", "multicall(uint256,bytes[])"),
    ("0xd0e30db0", "deposit()"),
    ("0x2e1a7d4d", "withdraw(uint256)"),
    ("0x38ed1739", "swapExactTokensForTokens(uint256,uint256,address[],address,uint256)"),
    ("0x7ff36ab5", "swapExactETHForTokens(uint256,address[],address,uint256)"),
    ("0x18cbafe5", "swapExactTokensForETH(uint256,uint256,address[],address,uint256)"),
    ("0x1249c58b", "mint()"),
    ("0x40c10f19", "mint(address,uint256)"),
    ("0x4e71d92d", "claim()"),
];
const TRANSFER_TOPIC: &str = "0xddf252ad1be2c89b69c2b068fc378daa952ba7f163c4a11628f55a4df523b3ef";

/// The function behind a 4-byte selector: a small built-in list, then 4byte.directory (cached).
pub async fn signature_of(db: &Db, selector: &str) -> Result<Option<String>> {
    let sel = selector.to_lowercase();
    if let Some((_, s)) = KNOWN_SIGS.iter().find(|(k, _)| *k == sel) {
        return Ok(Some(s.to_string()));
    }
    if let Some(c) = db.one("SELECT body FROM tech_cache WHERE key=$1", params![format!("4byte:{sel}")]).await? {
        return Ok(nn(c.json("body").get("sig")).map(|v| jstr(Some(v))));
    }
    let looked: Result<Option<String>> = async {
        let j = get_json(&format!("https://www.4byte.directory/api/v1/signatures/?hex_signature={sel}"), FetchOpts::default()).await?;
        let mut results: Vec<Value> = arr(j.get("results")).to_vec();
        results.sort_by(|a, b| jnum(a.get("id")).partial_cmp(&jnum(b.get("id"))).unwrap_or(std::cmp::Ordering::Equal));
        let sig = results.first().and_then(|r| nn(r.get("text_signature"))).map(|v| jstr(Some(v)));
        db.query(
            "INSERT INTO tech_cache (key, body) VALUES ($1,$2) ON CONFLICT (key) DO UPDATE SET body=EXCLUDED.body, at=now()",
            params![format!("4byte:{sel}"), P::json(&json!({ "sig": sig }))],
        )
        .await?;
        Ok(sig)
    }
    .await;
    Ok(looked.unwrap_or(None))
}

pub fn plain_call(sig: Option<&str>) -> String {
    let n = sig.unwrap_or("").split('(').next().unwrap_or("").to_string();
    if n.is_empty() {
        return "called a contract".into();
    }
    let r = |re: &JsRegex| re.test(&n);
    if r(js_re!(r"^setApprovalForAll$", "i")) {
        return "gave a contract permission over a whole NFT collection".into();
    }
    if r(js_re!(r"^approve$|^permit$", "i")) {
        return "gave permission to spend tokens".into();
    }
    if r(js_re!(r"^transfer(?:From)?$", "i")) {
        return "sent tokens".into();
    }
    if r(js_re!(r"swap", "i")) {
        return "made a swap".into();
    }
    if r(js_re!(r"^execute$", "i")) {
        return "made a trade through a router".into();
    }
    if r(js_re!(r"multicall", "i")) {
        return "bundled several actions into one".into();
    }
    if r(js_re!(r"bridge|outboundTransfer|depositETH|sendToL2", "i")) {
        return "bridged funds".into();
    }
    if r(js_re!(r"stake", "i")) {
        return "staked".into();
    }
    if r(js_re!(r"^deposit", "i")) {
        return "made a deposit".into();
    }
    if r(js_re!(r"^withdraw", "i")) {
        return "made a withdrawal".into();
    }
    if r(js_re!(r"mint", "i")) {
        return "minted".into();
    }
    if r(js_re!(r"claim", "i")) {
        return "claimed something".into();
    }
    format!("called {n}")
}

/// Node's `Buffer.from(hex, "hex")`: pairs of hex digits up to the first bad pair.
fn hex_bytes(h: &str) -> Vec<u8> {
    let b = h.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < b.len() {
        match (char::from(b[i]).to_digit(16), char::from(b[i + 1]).to_digit(16)) {
            (Some(x), Some(y)) => out.push((x * 16 + y) as u8),
            _ => break,
        }
        i += 2;
    }
    out
}

/// `parseInt(s, 16)`.
fn parse_hex_f64(s: &str) -> f64 {
    let t = js_trim(s);
    let t = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")).unwrap_or(t);
    let mut v = 0.0f64;
    let mut any = false;
    for c in t.chars() {
        let Some(d) = c.to_digit(16) else { break };
        v = v * 16.0 + d as f64;
        any = true;
    }
    if any { v } else { f64::NAN }
}

fn abi_string(hex: Option<&str>) -> Option<String> {
    let h = js_re!(r"^0x").replace(hex.unwrap_or(""), "");
    let len_h = js_len(&h);
    if len_h >= 192 {
        let len = parse_hex_f64(&js_slice(&h, 64, Some(128)));
        let end = 128.0 + len * 2.0;
        let end = if end.is_nan() { 0 } else if end > len_h as f64 { len_h as isize } else { end as isize };
        let s = String::from_utf8_lossy(&hex_bytes(&js_slice(&h, 128, Some(end)))).to_string();
        return if s.is_empty() { None } else { Some(s) };
    }
    if len_h == 64 {
        let s = String::from_utf8_lossy(&hex_bytes(&h)).to_string();
        let s = js_re!(r"\0+$").replace(&s, "");
        return if s.is_empty() { None } else { Some(s) };
    }
    None
}

struct TokenMeta {
    symbol: String,
    decimals: f64,
}

async fn token_meta(db: &Db, chain: &str, token: &str) -> Result<TokenMeta> {
    let key = format!("tok:{chain}:{}", token.to_lowercase());
    if let Some(c) = db.one("SELECT body FROM tech_cache WHERE key=$1", params![key.clone()]).await? {
        let b = c.json("body");
        return Ok(TokenMeta { symbol: jstr(b.get("symbol")), decimals: jnum(b.get("decimals")) });
    }
    let rpc_url = evm_req(chain)?.rpc.clone();
    let call = |data: &'static str| {
        let rpc_url = rpc_url.clone();
        let token = token.to_string();
        async move { rpc(&rpc_url, "eth_call", vec![json!({ "to": token, "data": data }), json!("latest")]).await.unwrap_or_else(|_| json!("0x")) }
    };
    let (d, s) = futures::join!(call("0x313ce567"), call("0x95d89b41"));
    let symbol = abi_string(s.as_str()).unwrap_or_else(|| short(token));
    let decimals = if truthy(&d) && d != json!("0x") { big_f64(&js_bigint(Some(&d))?) } else { 18.0 };
    db.query("INSERT INTO tech_cache (key, body) VALUES ($1,$2) ON CONFLICT (key) DO NOTHING", params![key, P::json(&json!({ "symbol": symbol, "decimals": num(decimals) }))]).await?;
    Ok(TokenMeta { symbol, decimals })
}

fn word(a: &str) -> String {
    format!("0x{}", js_slice(a, -40, None))
}

async fn explain_evm(db: &Db, hash: &str, only: Option<&str>) -> Result<String> {
    let order: Vec<&str> = match only {
        Some(o) => vec![o],
        None => vec!["ethereum", "base", "arbitrum", "optimism", "polygon", "bsc"],
    };
    let mut found: Option<(&str, Value)> = None;
    for c in order {
        let tx = match evm_chain(c) {
            Some(ch) => rpc(&ch.rpc, "eth_getTransactionByHash", vec![json!(hash)]).await.ok(),
            None => None,
        };
        if let Some(tx) = tx.filter(truthy) {
            found = Some((c, tx));
            break;
        }
    }
    let Some((chain, tx)) = found else {
        bail!(
            "I couldn't find that transaction on {}. Check the hash, or tell me the chain, like \"explain tx 0x... on base\".",
            match only {
                Some(o) => chain_name(o),
                None => "Ethereum, Base, Arbitrum, Optimism, Polygon or BNB Chain".into(),
            }
        )
    };
    let c = evm_req(chain)?;
    let receipt = rpc(&c.rpc, "eth_getTransactionReceipt", vec![json!(hash)]).await.ok().filter(truthy);
    let value = units_of(Some(nn(tx.get("value")).unwrap_or(&json!("0x0"))), 18.0)?;
    let input = nn(tx.get("input")).map(|v| jstr(Some(v))).unwrap_or_else(|| "0x".into());
    let from = jstr(tx.get("from"));
    let to = nn(tx.get("to")).map(|v| jstr(Some(v)));
    let mut lines: Vec<String> = Vec::new();
    let status = match &receipt {
        None => "it's still pending",
        Some(r) if r.get("status") == Some(&json!("0x1")) => "it worked",
        Some(_) => "it failed, so nothing moved apart from the fee",
    };
    lines.push(format!("On {}, {status}.", c.name));
    if input == "0x" || js_len(&input) < 10 {
        lines.push(format!("{} sent {} {} to {}.", short(&from), amount(value), c.native, short(to.as_deref().unwrap_or(""))));
    } else if !jtruthy(tx.get("to")) {
        let at = receipt.as_ref().and_then(|r| r.get("contractAddress")).filter(|v| truthy(v)).map(|v| format!(" at {}", short(&jstr(Some(v))))).unwrap_or_default();
        lines.push(format!("{} deployed a new contract{at}.", short(&from)));
    } else {
        let to = jstr(tx.get("to"));
        let sel = js_slice(&input, 0, Some(10));
        let sig = signature_of(db, &sel).await?;
        let name = sig.as_deref().unwrap_or("").split('(').next().unwrap_or("").to_string();
        if js_re!(r"^(?:transfer|approve)$").test(&name) && js_len(&input) >= 138 {
            let target = word(&js_slice(&input, 10, Some(74)));
            let raw = bigint_of_str(&format!("0x{}", js_slice(&input, 74, Some(138)))).ok_or_else(|| anyhow!("Cannot convert 0x{} to a BigInt", js_slice(&input, 74, Some(138))))?;
            let meta = token_meta(db, chain, &to).await?;
            if name == "transfer" {
                lines.push(format!("{} sent {} {} to {}.", short(&from), amount(units(&raw, meta.decimals)), meta.symbol, short(&target)));
            } else {
                let unlimited = raw >= (BigInt::from(1) << 255);
                let how = if unlimited { "an unlimited amount of".to_string() } else { amount(units(&raw, meta.decimals)) };
                lines.push(format!("{} gave {} permission to spend {how} {}.", short(&from), short(&target), meta.symbol));
                if unlimited {
                    lines.push("That's an unlimited approval. If you don't know that contract, revoke it at revoke.cash.".into());
                }
            }
        } else {
            let sending = if value > 0.0 { format!(", sending {} {} with it", amount(value), c.native) } else { String::new() };
            let func = sig.as_ref().filter(|s| !s.is_empty()).map(|s| format!(" Function: `{s}`.")).unwrap_or_default();
            lines.push(format!("{} {} at {}{sending}.{func}", short(&from), plain_call(sig.as_deref()), short(&to)));
        }
    }
    let logs = arr(receipt.as_ref().and_then(|r| nn(r.get("logs"))));
    let transfers: Vec<&Value> = logs.iter().filter(|l| arr(l.get("topics")).first() == Some(&json!(TRANSFER_TOPIC)) && arr(l.get("topics")).len() == 3).collect();
    if !transfers.is_empty() && !input.starts_with("0xa9059cbb") {
        let mut moved: Vec<String> = Vec::new();
        for l in transfers.iter().take(3) {
            let meta = token_meta(db, chain, &jstr(l.get("address"))).await?;
            let data = l.get("data").filter(|d| truthy(d) && **d != json!("0x")).cloned().unwrap_or(json!("0x0"));
            let topics = arr(l.get("topics"));
            moved.push(format!(
                "{} {} from {} to {}",
                amount(units_of(Some(&data), meta.decimals)?),
                meta.symbol,
                short(&word(&jstr(topics.get(1)))),
                short(&word(&jstr(topics.get(2))))
            ));
        }
        let more = if transfers.len() > 3 { format!("; and {} more", transfers.len() - 3) } else { String::new() };
        lines.push(format!("Tokens moved: {}{more}.", moved.join("; ")));
    }
    if let Some(r) = &receipt {
        let zero = json!("0x0");
        let gas_used = js_bigint(Some(nn(r.get("gasUsed")).unwrap_or(&zero)))?;
        let price = js_bigint(Some(nn(r.get("effectiveGasPrice")).or_else(|| nn(tx.get("gasPrice"))).unwrap_or(&zero)))?;
        let l1 = if jtruthy(r.get("l1Fee")) { js_bigint(r.get("l1Fee"))? } else { BigInt::from(0) };
        let fee = gas_used * price + l1;
        lines.push(format!("Fee: {} {}.", amount(units(&fee, 18.0)), c.native));
    }
    lines.push(format!("{}/tx/{hash}", c.explorer));
    Ok(lines.join("\n"))
}

async fn explain_solana(sig: &str) -> Result<String> {
    let tx = rpc(&solana_rpc(), "getTransaction", vec![json!(sig), json!({ "encoding": "jsonParsed", "maxSupportedTransactionVersion": 0, "commitment": "confirmed" })]).await?;
    if !truthy(&tx) {
        bail!("I couldn't find that Solana transaction. It may be too old for the public RPC, or still settling. Check the signature?");
    }
    let keys = arr(tx.get("transaction").and_then(|t| t.get("message")).and_then(|m| nn(m.get("accountKeys"))));
    let signer = keys
        .iter()
        .find(|k| jtruthy(k.get("signer")))
        .and_then(|k| nn(k.get("pubkey")))
        .or_else(|| keys.first().and_then(|k| nn(k.get("pubkey"))))
        .or_else(|| keys.first())
        .map(|v| jstr(Some(v)))
        .unwrap_or_else(|| "undefined".into());
    let empty = json!({});
    let meta = nn(tx.get("meta")).unwrap_or(&empty);
    let mut lines = vec![format!(
        "On Solana, {}. Signed by {}.",
        if jtruthy(meta.get("err")) { "it failed, so nothing moved apart from the fee" } else { "it worked" },
        short(&signer)
    )];
    let pubkeys: Vec<String> = keys.iter().map(|k| if let Value::String(s) = k { s.clone() } else { jstr(k.get("pubkey")) }).collect();
    let mut sol: Vec<String> = Vec::new();
    for (i, k) in pubkeys.iter().enumerate() {
        let bal = |key: &str| jnum(Some(nn(meta.get(key).and_then(|b| b.get(i))).unwrap_or(&json!(0))));
        let mut d = (bal("postBalances") - bal("preBalances")) / 1e9;
        if i == 0 {
            d += jnum(Some(nn(meta.get("fee")).unwrap_or(&json!(0)))) / 1e9;
        }
        if d.abs() >= 0.000001 {
            sol.push(format!("{} {}{}", short(k), if d > 0.0 { "+" } else { "-" }, amount(d.abs())));
        }
    }
    if !sol.is_empty() {
        lines.push(format!("SOL: {}{}.", sol[..sol.len().min(4)].join(", "), if sol.len() > 4 { ", and more" } else { "" }));
    }
    let owners = uniq(
        arr(nn(meta.get("preTokenBalances")))
            .iter()
            .chain(arr(nn(meta.get("postTokenBalances"))).iter())
            .filter_map(|b| b.get("owner").filter(|o| truthy(o)).map(|o| jstr(Some(o)))),
    );
    let mut stripped = meta.clone();
    if let Value::Object(m) = &mut stripped {
        m.insert("preBalances".into(), json!([]));
        m.insert("postBalances".into(), json!([]));
    }
    let only_tokens = json!({ "transaction": { "message": { "accountKeys": [] } }, "meta": stripped });
    let mut toks: Vec<String> = Vec::new();
    for o in &owners {
        for ch in solana_changes(&only_tokens, o) {
            toks.push(format!("{} {ch}", short(o)));
        }
    }
    if !toks.is_empty() {
        lines.push(format!("Tokens: {}{}.", toks[..toks.len().min(4)].join("; "), if toks.len() > 4 { "; and more" } else { "" }));
    }
    lines.push(format!("Fee: {} SOL.", amount(jnum(Some(nn(meta.get("fee")).unwrap_or(&json!(0)))) / 1e9)));
    lines.push(format!("https://solscan.io/tx/{sig}"));
    Ok(lines.join("\n"))
}

fn tx_explain() -> Action {
    Action::new("tx.explain", 1, r#"Explain a blockchain transaction in plain words for a non-expert: who, what, how much, the fee and whether it worked. `hash` is an EVM transaction hash (0x + 64 hex) or a Solana signature. `chain` optional (otherwise Ethereum, Base, Arbitrum, Optimism, Polygon and BNB Chain are tried)."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"hash":{"type":"string","minLength":40,"maxLength":100},"chain":{"type":"string"}},"required":["hash"]}"#)
        .run(|args, ctx| async move {
            let h = js_trim(args["hash"].as_str().unwrap_or("")).to_string();
            let chain = chain_of(args.get("chain").and_then(Value::as_str));
            let res: Option<Result<String>> = if is_evm_hash(&h) {
                Some(explain_evm(&ctx.db, &h, if chain == Some("solana") { None } else { chain }).await)
            } else if is_sol_signature(&h) {
                Some(explain_solana(&h).await)
            } else {
                None
            };
            match res {
                Some(Ok(reply)) => Ok(ActionResult::reply(reply)),
                Some(Err(e)) => {
                    if http_error(&e).is_some() || js_re!(r"rpc |fetch failed|timeout|abort", "i").test(&e.to_string()) {
                        return Err(sorry("the public RPC", &e));
                    }
                    Err(e)
                }
                None => bail!("That doesn't look like a transaction hash. An EVM one is 0x and 64 characters; a Solana one is a long string of letters and numbers."),
            }
        })
}

/* =====================================================================
 * 10. Token and approval safety (GoPlus)
 * ===================================================================== */

const GOPLUS: &str = "https://api.gopluslabs.io/api";

fn pct(x: Option<&Value>) -> String {
    format!("{}%", js_num_str(js_round(jnum(x) * 1000.0) / 10.0))
}

/// `Object.keys(x).length` for a value.
fn keys_len(v: Option<&Value>) -> usize {
    match v {
        Some(Value::Object(m)) => m.len(),
        Some(Value::Array(a)) => a.len(),
        Some(Value::String(s)) => js_len(s),
        _ => 0,
    }
}

pub fn token_flags(s: &Value, solana: bool) -> Vec<String> {
    let on = |k: &str| nn(s.get(k)).map(|v| jstr(Some(v))).unwrap_or_default() == "1";
    let status = |k: &str| s.get(k).and_then(|x| x.get("status")) == Some(&json!("1"));
    let mut f: Vec<String> = Vec::new();
    if solana {
        if status("mintable") {
            f.push("someone can still mint more of it".into());
        }
        if status("freezable") {
            f.push("someone can freeze your tokens".into());
        }
        if status("closable") {
            f.push("the token account can be closed by its authority".into());
        }
        if status("balance_mutable_authority") {
            f.push("an authority can change balances".into());
        }
        if s.get("non_transferable") == Some(&json!("1")) {
            f.push("it can't be transferred".into());
        }
        let tf = s.get("transfer_fee");
        if jtruthy(tf) && keys_len(tf) > 0 && jnum(Some(nn(tf.and_then(|t| t.get("fee_rate"))).unwrap_or(&json!(0)))) > 0.0 {
            f.push("it charges a fee on every transfer".into());
        }
        if jlen(s.get("transfer_hook")) > 0 {
            f.push("it runs extra code on every transfer".into());
        }
        return f;
    }
    let checks: [(&str, &str); 9] = [
        ("is_honeypot", "it looks like a honeypot: you may be able to buy but not sell"),
        ("cannot_sell_all", "you can't sell all of it at once"),
        ("is_mintable", "the owner can mint more"),
        ("owner_change_balance", "the owner can change balances"),
        ("hidden_owner", "it has a hidden owner"),
        ("can_take_back_ownership", "ownership can be taken back after being given up"),
        ("transfer_pausable", "transfers can be paused"),
        ("is_blacklisted", "it has a blacklist that can block wallets"),
        ("slippage_modifiable", "the owner can change the tax"),
    ];
    for (k, words) in checks {
        if on(k) {
            f.push(words.into());
        }
    }
    if on("selfdestruct") {
        f.push("the contract can self-destruct".into());
    }
    if on("is_proxy") {
        f.push("it's an upgradeable proxy, so its code can change".into());
    }
    if nn(s.get("is_open_source")).map(|v| jstr(Some(v))).unwrap_or_default() == "0" {
        f.push("its code isn't verified".into());
    }
    if on("trading_cooldown") {
        f.push("it has a trading cooldown".into());
    }
    let tax = |k: &str| jnum(Some(nn(s.get(k)).unwrap_or(&json!(0))));
    if tax("buy_tax") >= 0.1 {
        f.push(format!("buy tax is {}", pct(s.get("buy_tax"))));
    }
    if tax("sell_tax") >= 0.1 {
        f.push(format!("sell tax is {}", pct(s.get("sell_tax"))));
    }
    if nn(s.get("is_in_dex")).map(|v| jstr(Some(v))).unwrap_or_default() == "0" {
        f.push("it isn't trading on a DEX yet".into());
    }
    f
}

const CHAIN_QUESTION: &str = "Which chain is it on? Ethereum, Base, BNB Chain, Arbitrum, Optimism, Polygon or Solana.";

fn token_check() -> Action {
    Action::new("token.check", 1, r#"Scan a token contract for red flags with GoPlus: honeypot, owner can mint, high buy or sell tax, blacklist, pausable transfers, unverified code; Solana mint and freeze authority. Never says a token is safe, only whether red flags were found. `chain` needed for EVM addresses (ethereum, base, bsc, arbitrum, optimism, polygon); Solana addresses are detected."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"address":{"type":"string","minLength":32,"maxLength":60},"chain":{"type":"string"}},"required":["address"]}"#)
        .needs(|args, _ctx| async move {
            if is_evm_address(args["address"].as_str().unwrap_or("")) && chain_of(args.get("chain").and_then(Value::as_str)).is_none() {
                return Ok(Some(Ask::new("chain", CHAIN_QUESTION)));
            }
            Ok(None)
        })
        .fill(|need, answer, _args, _ctx| {
            let c = chain_of(Some(&js_re!(r"^(?:on|it'?s on)\s+", "i").replace(answer, "")));
            match c {
                Some(c) if need == "chain" => Some(obj! { "chain" => c }),
                _ => None,
            }
        })
        .run(|args, _ctx| async move {
            let addr = js_trim(args["address"].as_str().unwrap_or("")).to_string();
            let solana = !is_evm_address(&addr) && is_sol_address(&addr);
            if !solana && !is_evm_address(&addr) {
                bail!("That doesn't look like a token address. An EVM one is 0x and 40 characters; a Solana mint is 32 to 44 letters and numbers.");
            }
            let chain = if solana { "solana" } else { chain_of(args.get("chain").and_then(Value::as_str)).unwrap_or("ethereum") };
            if !solana && chain == "solana" {
                bail!("{CHAIN_QUESTION}");
            }
            let url = if solana { format!("{GOPLUS}/v1/solana/token_security?contract_addresses={addr}") } else { format!("{GOPLUS}/v1/token_security/{}?contract_addresses={addr}", evm_req(chain)?.id) };
            let j = match get_json(&url, FetchOpts::default()).await {
                Ok(j) => j,
                Err(e) => return Err(sorry("GoPlus", &e)),
            };
            let empty = json!({});
            let res = nn(j.get("result")).unwrap_or(&empty);
            let s = nn(res.get(addr.to_lowercase()))
                .or_else(|| nn(res.get(&addr)))
                .or_else(|| match res {
                    Value::Object(m) => js_entries(m).first().map(|(_, v)| *v),
                    Value::Array(a) => a.first(),
                    _ => None,
                })
                .filter(|v| truthy(v));
            let Some(s) = s else {
                return Ok(ActionResult::reply(format!("GoPlus has no data on that token on {}. Check the address and chain; a brand-new token may not be scanned yet.", chain_name(chain))));
            };
            let name = nn(s.get("token_symbol"))
                .or_else(|| nn(s.get("metadata").and_then(|m| m.get("symbol"))))
                .or_else(|| nn(s.get("token_name")))
                .map(|v| jstr(Some(v)))
                .unwrap_or_else(|| short(&addr));
            let flags = token_flags(s, solana);
            let holders = if jtruthy(s.get("holder_count")) { format!(" It has about {} holders.", locale_en(jnum(s.get("holder_count")), None, None)) } else { String::new() };
            if flags.is_empty() {
                return Ok(ActionResult::reply(format!(
                    "No red flags found by GoPlus for {name} on {}.{holders} That isn't a guarantee: scanners miss things, so only put in what you could lose.",
                    chain_name(chain)
                )));
            }
            Ok(ActionResult::reply(format!(
                "GoPlus found {} on {name} on {}:\n{}\nI'd stay away unless you know exactly why these are there.",
                if flags.len() == 1 { "a red flag".to_string() } else { format!("{} red flags", flags.len()) },
                chain_name(chain),
                flags.iter().take(8).map(|f| format!("- {f}")).collect::<Vec<_>>().join("\n")
            )))
        })
}

fn approvals_check() -> Action {
    Action::new("approvals.check", 1, r#"List risky token approvals on a public EVM wallet (unlimited allowances, flagged or unverified spenders) using GoPlus' approval security API, with a revoke.cash link so the person can revoke them themselves. `chain` optional, defaults to ethereum. Read only; never revokes or signs."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"address":{"type":"string","minLength":42,"maxLength":42},"chain":{"type":"string"}},"required":["address"]}"#)
        .run(|args, _ctx| async move {
            let addr = js_trim(args["address"].as_str().unwrap_or("")).to_string();
            if !is_evm_address(&addr) {
                bail!("Approvals need an EVM wallet address: 0x and 40 characters.");
            }
            let chain = match chain_of(Some(args.get("chain").and_then(Value::as_str).unwrap_or("ethereum"))) {
                Some(c) if c != "solana" => c,
                _ => bail!("I can check approvals on Ethereum, Base, Arbitrum, Optimism, Polygon and BNB Chain."),
            };
            let id = evm_req(chain)?.id;
            let j = match get_json(&format!("{GOPLUS}/v2/token_approval_security/{id}?addresses={addr}"), FetchOpts::default()).await {
                Ok(j) => j,
                Err(e) => return Err(sorry("GoPlus", &e)),
            };
            let tokens = arr(j.get("result"));
            let revoke = format!("https://revoke.cash/address/{addr}?chainId={id}");
            struct Approval {
                token: String,
                spender: String,
                why: Vec<&'static str>,
            }
            let mut all: Vec<Approval> = Vec::new();
            let empty = json!({});
            for t in tokens {
                for a in arr(nn(t.get("approved_list"))) {
                    let info = nn(a.get("address_info")).unwrap_or(&empty);
                    let mut why: Vec<&'static str> = Vec::new();
                    let amt = nn(a.get("approved_amount")).map(|v| jstr(Some(v))).unwrap_or_default();
                    if js_re!(r"unlimited", "i").test(&amt) || js_number(&amt) > 1e30 {
                        why.push("unlimited");
                    }
                    if jlen(Some(nn(info.get("malicious_behavior")).unwrap_or(&json!([])))) > 0 || jstr(info.get("doubt_list")) == "1" || jstr(t.get("malicious_address")) == "1" {
                        why.push("flagged as risky");
                    }
                    if jstr(info.get("is_open_source")) == "0" {
                        why.push("unverified contract");
                    }
                    let token = nn(t.get("token_symbol")).or_else(|| nn(t.get("token_name"))).map(|v| jstr(Some(v))).unwrap_or_else(|| short(&nn(t.get("token_address")).map(|v| jstr(Some(v))).unwrap_or_default()));
                    let spender = or(or(info.get("contract_name"), info.get("tag")), None)
                        .map(|v| jstr(Some(v)))
                        .unwrap_or_else(|| short(&nn(a.get("approved_contract")).map(|v| jstr(Some(v))).unwrap_or_default()));
                    all.push(Approval { token, spender, why });
                }
            }
            let mut risky: Vec<&Approval> = all.iter().filter(|a| !a.why.is_empty()).collect();
            risky.sort_by_key(|a| std::cmp::Reverse(a.why.contains(&"flagged as risky")));
            if all.is_empty() {
                return Ok(ActionResult::reply(format!("No open token approvals found for {} on {}. Good place to be.", short(&addr), chain_name(chain))));
            }
            if risky.is_empty() {
                return Ok(ActionResult::reply(format!("{} approval{} on {}, none unlimited or flagged. You can review them at {revoke}", all.len(), if all.len() == 1 { "" } else { "s" }, chain_name(chain))));
            }
            let mut lines = vec![format!("{} of {} approvals on {} are worth a look:", risky.len(), all.len(), chain_name(chain))];
            lines.extend(risky.iter().take(6).map(|r| format!("- {} to {}: {}", r.token, r.spender, r.why.join(", "))));
            if risky.len() > 6 {
                lines.push(format!("- and {} more", risky.len() - 6));
            }
            lines.push(format!("Revoke the ones you don't use at {revoke} (connect that wallet there; I can't do it for you)."));
            Ok(ActionResult::reply(lines.join("\n")))
        })
}

/* =====================================================================
 * 14. Names: ENS and SNS
 * ===================================================================== */

const SNS: &str = "https://sns-sdk-proxy.bonfida.workers.dev";

/// `getJson(url).catch((e) => { if (e instanceof HttpError && e.status === 404) return null; throw e; })`
async fn json_or_404(url: &str) -> Result<Value> {
    match get_json(url, FetchOpts::default()).await {
        Ok(v) => Ok(v),
        Err(e) if http_error(&e).is_some_and(|h| h.status == 404) => Ok(Value::Null),
        Err(e) => Err(e),
    }
}

async fn ens_reply(q: &str) -> Result<Option<String>> {
    if js_re!(r"\.eth$", "i").test(q) {
        let j = json_or_404(&format!("https://ensdata.net/{}", encode_uri_component(&q.to_lowercase()))).await?;
        return Ok(Some(match j.get("address").filter(|v| truthy(v)) {
            Some(a) => format!("The address for {} is `{}`.", q.to_lowercase(), jstr(Some(a))),
            None => format!("{q} doesn't point to an address right now."),
        }));
    }
    if js_re!(r"\.sol$", "i").test(q) {
        let lower = q.to_lowercase();
        let j = get_json(&format!("{SNS}/resolve/{}", encode_uri_component(&js_re!(r"\.sol$").replace(&lower, ""))), FetchOpts::default()).await?;
        return Ok(Some(match (j.get("s"), j.get("result")) {
            (Some(Value::String(s)), Some(Value::String(r))) if s == "ok" => format!("The owner of {lower} is `{r}`."),
            _ => format!("{q} isn't registered, or doesn't point anywhere."),
        }));
    }
    if is_evm_address(q) {
        let j = json_or_404(&format!("https://ensdata.net/{q}")).await?;
        let name = nn(j.get("ens_primary")).or_else(|| nn(j.get("ens"))).filter(|v| truthy(v));
        return Ok(Some(match name {
            Some(n) => format!("`{q}` is {}.", jstr(Some(n))),
            None => format!("`{}` has no primary ENS name set.", short(q)),
        }));
    }
    if is_sol_address(q) {
        let j = get_json(&format!("{SNS}/favorite-domain/{q}"), FetchOpts::default()).await?;
        let r = j.get("result");
        let name = match r {
            Some(Value::String(_)) => r,
            _ => r.and_then(|x| x.get("reverse")),
        };
        let ok = j.get("s") == Some(&json!("ok")) && jtruthy(name);
        return Ok(Some(if ok {
            format!("`{}` is {}.sol.", short(q), js_re!(r"\.sol$").replace(&jstr(name), ""))
        } else {
            format!("`{}` has no primary .sol name set.", short(q))
        }));
    }
    Ok(None)
}

fn ens_lookup() -> Action {
    Action::new("ens.lookup", 1, r#"Look up on-chain names: an ENS name (vitalik.eth) to its address, a Solana Name Service name (toly.sol) to its owner, or an address back to its primary .eth or .sol name."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"query":{"type":"string","minLength":3,"maxLength":100}},"required":["query"]}"#)
        .run(|args, _ctx| async move {
            let q = js_re!(r"\?$").replace(js_trim(args["query"].as_str().unwrap_or("")), "");
            match ens_reply(&q).await {
                Ok(Some(reply)) => Ok(ActionResult::reply(reply)),
                Ok(None) => bail!("Give me a .eth or .sol name, or an address, like \"who is vitalik.eth\"."),
                Err(e) => Err(sorry(if js_re!(r"\.sol$|^[1-9A-HJ-NP-Za-km-z]{32,44}$").test(&q) { "the Solana name service" } else { "the ENS lookup" }, &e)),
            }
        })
}
