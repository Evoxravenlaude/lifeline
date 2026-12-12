//! Port of `lifeline-ts/src/modules/features/creative/nft.ts` (689 lines of TypeScript).
//!
//! NFT collectors: a mint log in plain words, sales and listings, floors and a rough P&L in the
//! token you paid in (never converted to money), mints spotted on wallets the person already
//! watches (offered, never added without a yes), and a mint-link check that hands off to the
//! safety area's scam check. Read only: nothing here signs, mints, lists or trades.
//!
//! Floors: OpenSea API v2 collection stats (OPENSEA_API_KEY) for EVM chains, Magic Eden's public
//! Solana collection stats. Cached for an hour, fetched a few at a time.

pub use super::chains::{chain_label, ckey_of, nft_chain, token_of, NFT_CHAINS, NFT_CHAIN_WORDS, TOKEN_WORDS};
use super::chains::{chain_for_token, nft_chain_info};
use super::shared::{
    self as sh, add_brief_items, add_cr_button, add_days, arg, argf, by_name, cache_get, cache_put, cap, clean, count_of, days_to, encode_uri_component, get_json, in_batches,
    js_num_of, js_str_of, list_words, mark_pinged, parse_day, plural, re_dyn, refuse_secret, render, set_prefs, today_of, tpl, was_pinged, BriefItem, HttpError, COUNT,
};
use crate::base::plugins::{add_capability, add_cues, add_examples, add_rules, add_schema, add_system_job, ButtonReply, Card};
use crate::base::scheduler::{on_job, push, PushOpts, SchedulerDeps};
use crate::modules::features::tech::shared::{evm, is_evm_hash, is_sol_signature, rpc};
use crate::policy::engine::propose;
use crate::prelude::*;
use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};

/* ---------------- reading a mint sentence ---------------- */

/// What a mint sentence said. Fields in the order TypeScript set them.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MintArgs {
    pub collection: String,
    pub quantity: Option<f64>,
    pub token_ids: Option<Vec<String>>,
    pub price: Option<f64>,
    pub total: Option<f64>,
    pub token: Option<String>,
    pub free: Option<bool>,
    pub chain: Option<String>,
    pub wallet: Option<String>,
    pub tx: Option<String>,
    pub day: Option<String>,
}

impl MintArgs {
    pub fn to_map(&self) -> Map<String, Value> {
        obj! {
            "collection" => self.collection.clone(),
            "quantity" => self.quantity,
            "token_ids" => self.token_ids.clone(),
            "price" => self.price,
            "total" => self.total,
            "token" => self.token.clone(),
            "free" => self.free,
            "chain" => self.chain.clone(),
            "wallet" => self.wallet.clone(),
            "tx" => self.tx.clone(),
            "day" => self.day.clone(),
        }
    }
}

static MINT_PRICE: LazyLock<&'static JsRegex> = LazyLock::new(|| {
    re_dyn(
        tpl(r"\s(?:at|for|@|paid|price)\s+(free|nothing|\d*\.?\d+)\s*(${TOKEN_WORDS})?\b\s*(each|apiece|a piece|per piece|per|total|in total|all in|altogether)?(?=\s)", &[("TOKEN_WORDS", TOKEN_WORDS)]),
        "i",
    )
});
static MINT_CHAIN: LazyLock<&'static JsRegex> =
    LazyLock::new(|| re_dyn(tpl(r"\s(?:on|from|via)\s+(?:the\s+)?(${NFT_CHAIN_WORDS})(?:\s+(?:chain|network|mainnet))?(?=\s)", &[("NFT_CHAIN_WORDS", NFT_CHAIN_WORDS)]), "i"));
static MINT_COUNT: LazyLock<&'static JsRegex> = LazyLock::new(|| re_dyn(tpl(r"^\s*${COUNT}\s+(?:x\s+)?(?:of\s+)?", &[("COUNT", COUNT)]), "i"));

/// "2 Pudgy Penguins at 0.05 ETH", "Chromie Squiggle #1234 on ethereum for 0.1", "3 Mad Lads on solana at 2 SOL each with wallet 2".
pub fn parse_mint(raw: &str, free: bool) -> MintArgs {
    let mut t = format!(" {} ", js_re!(r"[.!]+$").replace(js_trim(raw), ""));
    let mut take = |re: &JsRegex| -> Option<Caps> {
        let m = re.exec(&t);
        if let Some(m) = &m {
            t = t.replacen(m.full(), " ", 1);
        }
        m
    };
    let tx = take(js_re!(r"\s(?:with\s+|in\s+)?(?:tx|txn|hash|transaction)?:?\s*(0x[0-9a-fA-F]{64}|[1-9A-HJ-NP-Za-km-z]{64,90})(?=\s)", "i"));
    let wallet = take(js_re!(r"\s(?:with|from|using|on|in|into|to)\s+(?:my\s+)?((?:wallet|vault)\s*[\w-]{1,20}|[\w-]{1,20}\s+(?:wallet|vault))(?=\s)", "i"));
    let price = take(&MINT_PRICE);
    let chain = take(&MINT_CHAIN);
    let day = take(js_re!(r"\s(today|yesterday|last night|this morning|on\s+\d{1,2}\s+[a-z]{3,9}|on\s+[a-z]{3,9}\s+\d{1,2}|on\s+(?:mon|tues?|wed(?:nes)?|thu(?:rs)?|fri|sat(?:ur)?|sun)(?:day)?)(?=\s)", "i"));
    let ids: Vec<String> = js_re!(r"#\s?(\d{1,9})", "g").match_all(&t).iter().map(|m| m.str(1).to_string()).collect();
    t = js_re!(r"#\s?\d{1,9}(?:\s*(?:,|and|&)\s*)?", "g").replace(&t, " ");
    let q = MINT_COUNT.exec(&t);
    if let Some(q) = &q {
        t = t[q.full().len()..].to_string();
    }
    let name = js_re!(r"\s+", "g").replace(&t, " ");
    let name = js_re!(r"^(?:of|from|the)\s+", "i").replace(js_trim(&name), "");
    let name = js_re!(r"\s+(?:nfts?|tokens?|pieces?|editions?)$", "i").replace(&name, "");
    let name = js_re!(r"[,;]+$").replace(&name, "");
    let name = js_trim(&name).to_string();
    let mut out = MintArgs { collection: if name.is_empty() { js_trim(raw).to_string() } else { name }, ..Default::default() };
    let qty = count_of(q.as_ref().and_then(|q| q.get(1)));
    if let Some(n) = qty.filter(|n| *n != 0.0 && !n.is_nan()) {
        out.quantity = Some(n);
    } else if ids.len() > 1 {
        out.quantity = Some(ids.len() as f64);
    }
    if !ids.is_empty() {
        out.token_ids = Some(ids);
    }
    if let Some(p) = &price {
        let v = if js_re!(r"^(?:free|nothing)$", "i").test(p.str(1)) { 0.0 } else { js_number(p.str(1)) };
        let each = js_re!(r"each|apiece|piece|per", "i").test(p.str(3)) || (!js_re!(r"total|all in|altogether", "i").test(p.str(3)) && js_re!(r"^\s(?:at|@)", "i").test(p.full()));
        if each {
            out.price = Some(v);
        } else {
            out.total = Some(v);
        }
        if let Some(tok) = p.get(2).filter(|s| !s.is_empty()) {
            out.token = Some(tok.to_string());
        }
    }
    if free {
        out.free = Some(true);
    }
    if let Some(c) = &chain {
        out.chain = c.s(1);
    }
    if let Some(w) = &wallet {
        out.wallet = w.s(1);
    }
    if let Some(x) = &tx {
        out.tx = x.s(1);
    }
    if let Some(d) = &day {
        out.day = Some(js_re!(r"^on\s+", "i").replace(d.str(1), ""));
    }
    out
}

/// The day a mint happened: "yesterday", "on Monday" (the last one), "on 3 Oct"; never in the future.
fn past_day(text: Option<&str>, user: &User, now: DateTime<Utc>) -> String {
    let today = today_of(user, now);
    let Some(text) = text.filter(|t| !t.is_empty()) else { return today };
    if js_re!(r"^(?:today|this morning)$", "i").test(text) {
        return today;
    }
    if js_re!(r"^(?:yesterday|last night)$", "i").test(text) {
        return add_days(&today, -1);
    }
    let d = match parse_day(text, user, now) {
        None => return today,
        Some(d) if d.is_empty() || d <= today => return d,
        Some(d) => d,
    };
    let back = add_days(&d, -7);
    if days_to(&d, user, now) <= 7.0 && back <= today {
        back
    } else {
        format!("{}{}", js_num_str(js_number(&js_slice(&d, 0, Some(4))) - 1.0), js_slice(&d, 4, None))
    }
}

/* ---------------- rows ---------------- */

#[derive(Debug, Clone)]
#[allow(dead_code)] // the full row, as the TS type declares it
struct MintRow {
    id: i64,
    collection: String,
    ckey: String,
    qty: i64,
    sold: i64,
    transferred: i64,
    listed: i64,
    list_price: Option<String>,
    list_token: Option<String>,
    price: Option<String>,
    token: String,
    chain: String,
    wallet: Option<String>,
    tx: Option<String>,
    token_ids: Option<String>,
    contract: Option<String>,
    proceeds: String,
    proceeds_token: Option<String>,
    minted_on: Option<String>,
}

impl MintRow {
    fn from_row(r: &Row) -> MintRow {
        MintRow {
            id: r.int("id"),
            collection: r.string("collection"),
            ckey: r.string("ckey"),
            qty: r.int("qty"),
            sold: r.int("sold"),
            transferred: r.int("transferred"),
            listed: r.int("listed"),
            list_price: r.str("list_price"),
            list_token: r.str("list_token"),
            price: r.str("price"),
            token: r.string("token"),
            chain: r.string("chain"),
            wallet: r.str("wallet"),
            tx: r.str("tx"),
            token_ids: r.str("token_ids"),
            contract: r.str("contract"),
            proceeds: r.string("proceeds"),
            proceeds_token: r.str("proceeds_token"),
            minted_on: r.str("minted_on"),
        }
    }
}

fn held(r: &MintRow) -> i64 {
    r.qty - r.sold - r.transferred
}

async fn mints_of(db: &Db, user_id: i64) -> Result<Vec<MintRow>> {
    let rows = db.query("SELECT *, to_char(minted_on, 'YYYY-MM-DD') AS minted_on FROM crt_mints WHERE user_id=$1 ORDER BY id", params![user_id]).await?;
    Ok(rows.iter().map(MintRow::from_row).collect())
}

/// The collections matching what someone typed, by key first, then by name.
fn match_rows(rows: &[MintRow], typed: &str) -> Vec<MintRow> {
    let k = ckey_of(typed);
    let exact: Vec<MintRow> = rows.iter().filter(|r| r.ckey == k).cloned().collect();
    if !exact.is_empty() {
        return exact;
    }
    let loose: Vec<MintRow> = rows
        .iter()
        .filter(|r| r.ckey.ends_with(&format!(" {k}")) || r.ckey.starts_with(&format!("{k} ")) || r.ckey.contains(k.as_str()) || (k.contains(r.ckey.as_str()) && js_len(&r.ckey) > 3))
        .cloned()
        .collect();
    if !loose.is_empty() {
        loose
    } else {
        by_name(rows, |r: &MintRow| vec![Some(r.collection.clone())], typed)
    }
}

fn distinct_names(rows: &[MintRow]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for r in rows {
        if !out.contains(&r.collection) {
            out.push(r.collection.clone());
        }
    }
    out
}

/// `name.replace(/s$/, "")`
fn one_of(name: &str) -> String {
    js_re!(r"s$").replace(name, "")
}

/* ---------------- floors ---------------- */

const HOUR: i64 = 3_600_000;
const OS: &str = "https://api.opensea.io/api/v2";
const ME: &str = "https://api-mainnet.magiceden.dev/v2";
fn os_key() -> String {
    std::env::var("OPENSEA_API_KEY").unwrap_or_default()
}
fn me_headers() -> Vec<(&'static str, String)> {
    match std::env::var("MAGICEDEN_API_KEY") {
        Ok(k) if !k.is_empty() => vec![("authorization", format!("Bearer {k}"))],
        _ => Vec::new(),
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Floor {
    floor: Option<f64>,
    token: String,
}

impl Floor {
    fn from_json(v: &Value) -> Floor {
        Floor { floor: v.get("floor").and_then(Value::as_f64), token: js_str_of(v.get("token")) }
    }
    fn to_json(&self) -> Value {
        json!({ "floor": self.floor.map(num).unwrap_or(Value::Null), "token": self.token })
    }
}

/// `Floor | null | "busy"`
#[derive(Debug, Clone, PartialEq)]
enum Got {
    Floor(Floor),
    Missing,
    Busy,
}

fn http_status(e: &anyhow::Error) -> Option<u16> {
    e.downcast_ref::<HttpError>().map(|h| h.status)
}

/// OpenSea collection stats: total.floor_price in total.floor_price_symbol. Missing when there's no such collection.
async fn os_stats(db: &Db, slug: &str, now: DateTime<Utc>) -> Result<Got> {
    let key = format!("os:stats:{slug}");
    if let Some(c) = cache_get(db, &key, HOUR, now).await?.filter(truthy) {
        return Ok(if truthy(&c["missing"]) { Got::Missing } else { Got::Floor(Floor::from_json(&c)) });
    }
    let attempt: Result<Floor> = async {
        let k = os_key();
        let j = get_json(&format!("{OS}/collections/{}/stats", encode_uri_component(slug)), &[("x-api-key", k.as_str())]).await?;
        let total = j.get("total");
        let f = js_num_of(total.and_then(|t| t.get("floor_price")));
        let sym = total.and_then(|t| t.get("floor_price_symbol")).filter(|v| truthy(v)).map(|v| js_str_of(Some(v))).unwrap_or_else(|| "ETH".into());
        let out = Floor { floor: if f.is_finite() && f > 0.0 { Some(f) } else { None }, token: token_of(Some(&sym)).unwrap_or_else(|| "ETH".into()) };
        cache_put(db, &key, &out.to_json(), now).await?;
        Ok(out)
    }
    .await;
    match attempt {
        Ok(f) => Ok(Got::Floor(f)),
        Err(e) => {
            if matches!(http_status(&e), Some(404 | 400)) {
                cache_put(db, &key, &json!({ "missing": true }), now).await?;
                return Ok(Got::Missing);
            }
            warn!(err = %e, "opensea stats failed");
            Ok(Got::Busy)
        }
    }
}

/// Magic Eden's Solana collection stats: floorPrice in lamports.
async fn me_stats(db: &Db, symbol: &str, now: DateTime<Utc>) -> Result<Got> {
    let key = format!("me:stats:{symbol}");
    if let Some(c) = cache_get(db, &key, HOUR, now).await?.filter(truthy) {
        return Ok(if truthy(&c["missing"]) { Got::Missing } else { Got::Floor(Floor::from_json(&c)) });
    }
    let attempt: Result<Option<Floor>> = async {
        let hs = me_headers();
        let headers: Vec<(&str, &str)> = hs.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let j = get_json(&format!("{ME}/collections/{}/stats", encode_uri_component(symbol)), &headers).await?;
        if !truthy(&j) || (j.get("floorPrice").is_none() && !j.get("symbol").is_some_and(truthy)) {
            cache_put(db, &key, &json!({ "missing": true }), now).await?;
            return Ok(None);
        }
        let f = js_num_of(j.get("floorPrice")) / 1e9;
        let out = Floor { floor: if f.is_finite() && f > 0.0 { Some(f) } else { None }, token: "SOL".into() };
        cache_put(db, &key, &out.to_json(), now).await?;
        Ok(Some(out))
    }
    .await;
    match attempt {
        Ok(Some(f)) => Ok(Got::Floor(f)),
        Ok(None) => Ok(Got::Missing),
        Err(e) => {
            if matches!(http_status(&e), Some(404 | 400)) {
                cache_put(db, &key, &json!({ "missing": true }), now).await?;
                return Ok(Got::Missing);
            }
            warn!(err = %e, "magic eden stats failed");
            Ok(Got::Busy)
        }
    }
}

/// The OpenSea collection slug behind a contract, when the mint came with one.
async fn os_slug_for_contract(db: &Db, chain: &str, address: &str, now: DateTime<Utc>) -> Result<Option<String>> {
    let Some(os) = nft_chain_info(chain).and_then(|c| c.os) else { return Ok(None) };
    let key = format!("os:contract:{os}:{}", address.to_lowercase());
    if let Some(c) = cache_get(db, &key, 30 * 24 * HOUR, now).await?.filter(truthy) {
        return Ok(c.get("slug").and_then(Value::as_str).map(str::to_string));
    }
    let attempt: Result<Option<String>> = async {
        let k = os_key();
        let j = get_json(&format!("{OS}/chain/{os}/contract/{address}"), &[("x-api-key", k.as_str())]).await?;
        let slug = j.get("collection").and_then(Value::as_str).map(str::to_string);
        cache_put(db, &key, &json!({ "slug": slug }), now).await?;
        Ok(slug)
    }
    .await;
    Ok(attempt.unwrap_or(None))
}

/// Likely slugs from a name: "pudgypenguins", "pudgy-penguins"; on Solana "mad_lads", "madlads".
pub fn slug_guesses(name: &str, solana: bool) -> Vec<String> {
    let t = js_re!(r"#\s?\d+", "g").replace(&name.to_lowercase(), " ");
    let t = js_re!(r"[^a-z0-9\s-]", "g").replace(&t, "");
    let w: Vec<String> = js_re!(r"[\s-]+").split(js_trim(&t)).into_iter().filter(|x| !x.is_empty()).collect();
    let out = if solana { [w.join("_"), w.join("")] } else { [w.join(""), w.join("-")] };
    let mut uniq: Vec<String> = Vec::new();
    for s in out {
        if js_len(&s) >= 2 && !uniq.contains(&s) {
            uniq.push(s);
        }
    }
    uniq
}

#[derive(Debug, Clone, PartialEq)]
enum FloorState {
    Ok(Floor),
    NoKey,
    Unknown { asked: bool },
    Busy,
    None,
}

#[derive(Debug, Clone)]
struct Group {
    ckey: String,
    /// "evm" | "solana"
    grp: &'static str,
    name: String,
    chain: String,
    contract: Option<String>,
}

async fn floor_of(db: &Db, user: &User, g: &Group, now: DateTime<Utc>) -> Result<FloorState> {
    let ch = nft_chain_info(&g.chain);
    if ch.is_none_or(|c| c.os.is_none() && !c.me) {
        return Ok(FloorState::None);
    }
    if g.grp == "evm" && os_key().is_empty() {
        return Ok(FloorState::NoKey);
    }
    let solana = g.grp == "solana";
    let stats = |s: String| {
        let db = db.clone();
        async move { if solana { me_stats(&db, &s, now).await } else { os_stats(&db, &s, now).await } }
    };
    let saved = db.one("SELECT slug, asked FROM crt_slugs WHERE user_id=$1 AND ckey=$2 AND grp=$3", params![user.id, g.ckey.clone(), g.grp]).await?;
    if let Some(saved) = &saved {
        if let Some(slug) = saved.str("slug").filter(|s| !s.is_empty()) {
            return Ok(match stats(slug).await? {
                Got::Busy => FloorState::Busy,
                Got::Floor(f) => FloorState::Ok(f),
                Got::Missing => FloorState::Unknown { asked: saved.flag("asked") },
            });
        }
        return Ok(FloorState::Unknown { asked: saved.flag("asked") });
    }
    let mut tries: Vec<String> = Vec::new();
    if g.grp == "evm"
        && let Some(c) = g.contract.as_deref().filter(|c| !c.is_empty())
            && let Some(s) = os_slug_for_contract(db, &g.chain, c, now).await?.filter(|s| !s.is_empty()) {
                tries.push(s);
            }
    tries.extend(slug_guesses(&g.name, solana));
    let mut uniq: Vec<String> = Vec::new();
    for s in tries {
        if !uniq.contains(&s) {
            uniq.push(s);
        }
    }
    for s in uniq.into_iter().take(3) {
        match stats(s.clone()).await? {
            Got::Busy => return Ok(FloorState::Busy),
            Got::Floor(f) => {
                db.query(
                    "INSERT INTO crt_slugs (user_id, ckey, grp, slug) VALUES ($1,$2,$3,$4) ON CONFLICT (user_id, ckey, grp) DO UPDATE SET slug=EXCLUDED.slug",
                    params![user.id, g.ckey.clone(), g.grp, s],
                )
                .await?;
                return Ok(FloorState::Ok(f));
            }
            Got::Missing => {}
        }
    }
    db.query("INSERT INTO crt_slugs (user_id, ckey, grp, slug) VALUES ($1,$2,$3,NULL) ON CONFLICT DO NOTHING", params![user.id, g.ckey.clone(), g.grp]).await?;
    Ok(FloorState::Unknown { asked: false })
}

fn grp_of(chain: &str) -> &'static str {
    if chain == "solana" { "solana" } else { "evm" }
}

/// Floors for the collections still held, a few at a time and at most `max` of them per look.
async fn floors_for(db: &Db, user: &User, rows: &[MintRow], now: DateTime<Utc>, max: usize) -> HashMap<String, FloorState> {
    let mut groups: Vec<(String, Group)> = Vec::new();
    for r in rows {
        if held(r) <= 0 {
            continue;
        }
        let grp = grp_of(&r.chain);
        let k = format!("{}|{grp}", r.ckey);
        if !groups.iter().any(|(x, _)| *x == k) {
            groups.push((k, Group { ckey: r.ckey.clone(), grp, name: r.collection.clone(), chain: r.chain.clone(), contract: r.contract.clone() }));
        }
    }
    let out: Arc<Mutex<HashMap<String, FloorState>>> = Arc::new(Mutex::new(HashMap::new()));
    groups.truncate(max);
    in_batches(groups, 3, |(k, g)| {
        let out = out.clone();
        let (db, user) = (db.clone(), user.clone());
        async move {
            let f = floor_of(&db, &user, &g, now).await?;
            out.lock().unwrap_or_else(|e| e.into_inner()).insert(k, f);
            Ok(())
        }
    })
    .await;
    
    out.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn gkey(ckey: &str, chain: &str) -> String {
    format!("{ckey}|{}", grp_of(chain))
}

/* ---------------- my mints, my P&L ---------------- */

#[derive(Debug, Clone)]
struct Agg {
    name: String,
    ckey: String,
    chain: String,
    qty: i64,
    held: i64,
    sold: i64,
    transferred: i64,
    listed: i64,
    list_price: Option<f64>,
    list_token: Option<String>,
    prices: Vec<Option<f64>>,
    token: String,
    proceeds: f64,
    proceeds_token: Option<String>,
    ids: Vec<String>,
}

fn aggregate(rows: &[MintRow]) -> Vec<Agg> {
    let mut m: Vec<(String, Agg)> = Vec::new();
    for r in rows {
        let k = format!("{}|{}|{}", r.ckey, r.chain, r.token);
        let i = match m.iter().position(|(x, _)| *x == k) {
            Some(i) => i,
            None => {
                m.push((
                    k,
                    Agg {
                        name: r.collection.clone(),
                        ckey: r.ckey.clone(),
                        chain: r.chain.clone(),
                        qty: 0,
                        held: 0,
                        sold: 0,
                        transferred: 0,
                        listed: 0,
                        list_price: None,
                        list_token: None,
                        prices: Vec::new(),
                        token: r.token.clone(),
                        proceeds: 0.0,
                        proceeds_token: None,
                        ids: Vec::new(),
                    },
                ));
                m.len() - 1
            }
        };
        let a = &mut m[i].1;
        a.qty += r.qty;
        a.held += held(r);
        a.sold += r.sold;
        a.transferred += r.transferred;
        a.listed += r.listed;
        if let Some(lp) = &r.list_price {
            a.list_price = Some(js_number(lp));
            a.list_token = r.list_token.clone();
        }
        for _ in 0..r.qty.max(0) {
            a.prices.push(r.price.as_deref().map(js_number));
        }
        a.proceeds += js_number(&r.proceeds);
        if a.proceeds_token.is_none() {
            a.proceeds_token = r.proceeds_token.clone();
        }
        if let Some(ids) = r.token_ids.as_deref().filter(|s| !s.is_empty()) {
            a.ids.extend(ids.split(',').map(str::to_string));
        }
    }
    m.into_iter().map(|(_, a)| a).collect()
}

fn avg(xs: &[Option<f64>]) -> Option<f64> {
    let k: Vec<f64> = xs.iter().flatten().copied().collect();
    if k.len() == xs.len() && !k.is_empty() { Some(k.iter().sum::<f64>() / k.len() as f64) } else { None }
}

/// The notes under the list: a missing key once, and one collection's slug, asked once and remembered.
async fn floor_notes(db: &Db, user: &User, aggs: &[Agg], floors: &HashMap<String, FloorState>) -> Result<Vec<String>> {
    let mut notes: Vec<String> = Vec::new();
    if floors.values().any(|f| *f == FloorState::NoKey) {
        notes.push("Floors on Ethereum and the other EVM chains need an OpenSea key on this server, so those show what you paid only.".into());
    }
    if floors.values().any(|f| *f == FloorState::Busy) {
        notes.push("The floor service was busy for some of them; ask again in a few minutes.".into());
    }
    let ask = aggs.iter().find(|a| matches!(floors.get(&gkey(&a.ckey, &a.chain)), Some(FloorState::Unknown { asked: false })));
    if let Some(ask) = ask {
        notes.push(format!("I couldn't find a floor for {}. Send its OpenSea or Magic Eden link, like \"{} is https://opensea.io/collection/...\", and I'll remember it.", ask.name, ask.name));
        db.query("UPDATE crt_slugs SET asked=true WHERE user_id=$1 AND ckey=$2 AND grp=$3", params![user.id, ask.ckey.clone(), grp_of(&ask.chain)]).await?;
    }
    Ok(notes)
}

/* ---------------- 2. mints spotted on watched wallets ---------------- */

const ZERO: &str = "0x0000000000000000000000000000000000000000";
fn eth_key() -> String {
    std::env::var("ETHERSCAN_API_KEY").unwrap_or_default()
}

#[derive(Debug, Clone)]
struct Watched {
    user_id: i64,
    chain: String,
    address: String,
    label: Option<String>,
}

/// Wallets the person already watches (the core `wallets` table and tech_wallets), read only. EVM chains Etherscan covers.
async fn watched(db: &Db) -> Result<Vec<Watched>> {
    let rows = match db.query("SELECT user_id, chain, address, label FROM wallets UNION ALL SELECT user_id, chain, address, label FROM tech_wallets", params![]).await {
        Ok(r) => r,
        Err(_) => db.query("SELECT user_id, chain, address, label FROM wallets", params![]).await?,
    };
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<Watched> = Vec::new();
    for r in &rows {
        let w = Watched { user_id: r.int("user_id"), chain: r.string("chain"), address: r.string("address"), label: r.str("label") };
        let k = format!("{}|{}|{}", w.user_id, w.chain, w.address.to_lowercase());
        if seen.contains(&k) || !evm().iter().any(|c| c.key == w.chain) || !js_re!(r"^0x[0-9a-fA-F]{40}$").test(&w.address) {
            continue;
        }
        seen.insert(k);
        out.push(w);
    }
    Ok(out)
}

async fn etherscan(chain_id: i64, action: &str, address: &str, start: f64, sort: &str) -> Result<Vec<Value>> {
    let j = get_json(
        &format!(
            "https://api.etherscan.io/v2/api?chainid={chain_id}&module=account&action={action}&address={address}&startblock={}&endblock=99999999&page=1&offset=100&sort={sort}&apikey={}",
            js_num_str(start),
            eth_key()
        ),
        &[],
    )
    .await?;
    if j.get("status").and_then(Value::as_str) == Some("1")
        && let Some(a) = j.get("result").and_then(Value::as_array) {
            return Ok(a.clone());
        }
    if js_re!(r"no transactions found", "i").test(&js_str_of(j.get("message"))) || j.get("result").and_then(Value::as_array).is_some_and(|a| a.is_empty()) {
        return Ok(Vec::new());
    }
    let why = match j.get("result") {
        Some(Value::String(s)) => s.clone(),
        _ => match j.get("message") {
            None | Some(Value::Null) => "error".into(),
            m => js_str_of(m),
        },
    };
    bail!("etherscan: {why}")
}

/// `Number(BigInt(x))` for a transaction value (hex or decimal text); None where BigInt would throw.
fn bigint_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Bool(b) => Some(f64::from(u8::from(*b))),
        Value::Number(n) => n.as_f64().filter(|f| f.fract() == 0.0),
        Value::String(s) => {
            let t = js_trim(s);
            if t.is_empty() {
                return Some(0.0);
            }
            let (radix, digits) = match t.get(..2).map(str::to_ascii_lowercase).as_deref() {
                Some("0x") => (16, &t[2..]),
                Some("0o") => (8, &t[2..]),
                Some("0b") => (2, &t[2..]),
                _ => (10, t),
            };
            let (neg, digits) = if radix == 10 {
                match digits.strip_prefix('-') {
                    Some(d) => (true, d),
                    None => (false, digits.strip_prefix('+').unwrap_or(digits)),
                }
            } else {
                (false, digits)
            };
            if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
                return None;
            }
            let v = match u128::from_str_radix(digits, radix) {
                Ok(v) => v as f64,
                Err(_) => digits.chars().fold(0.0, |acc, c| acc * radix as f64 + c.to_digit(radix).unwrap_or(0) as f64),
            };
            Some(if neg { -v } else { v })
        }
        _ => None,
    }
}

/// JS `Math.max(1, x)`: NaN stays NaN.
fn js_max1(x: f64) -> f64 {
    if x.is_nan() { f64::NAN } else { x.max(1.0) }
}

/// One pass: new ERC-721 and ERC-1155 transfers from the zero address to each watched wallet become offers.
pub async fn scan_mints(deps: &SchedulerDeps, now: DateTime<Utc>) -> Result<()> {
    if eth_key().is_empty() {
        return Ok(());
    }
    let off: HashSet<i64> = deps.db.query("SELECT id FROM users WHERE prefs->>'crtDetect' = 'false'", params![]).await?.iter().map(|u| u.int("id")).collect();
    let mut list: Vec<Watched> = watched(&deps.db).await?.into_iter().filter(|w| !off.contains(&w.user_id)).collect();
    if list.is_empty() {
        return Ok(());
    }
    let mut state: HashMap<String, Row> = HashMap::new();
    for s in deps.db.query("SELECT * FROM crt_scan", params![]).await? {
        let k = format!("{}|{}|{}", s.int("user_id"), s.string("chain"), s.string("address").to_lowercase());
        state.insert(k, s);
    }
    let k = |w: &Watched| format!("{}|{}|{}", w.user_id, w.chain, w.address.to_lowercase());
    let checked = |w: &Watched| -> f64 {
        match state.get(&k(w)) {
            Some(s) => s.time("checked_at").map(|t| t.timestamp_millis() as f64).unwrap_or(0.0),
            None => 0.0,
        }
    };
    list.sort_by(|a, b| checked(a).partial_cmp(&checked(b)).unwrap_or(std::cmp::Ordering::Equal));
    list.truncate(20);
    let mut touched: Vec<i64> = Vec::new();
    // Etherscan's free plan allows a few calls a second, so wallets go one at a time.
    for w in &list {
        let s = state.get(&k(w));
        let Some(c) = evm().iter().find(|c| c.key == w.chain) else { continue };
        let me = w.address.to_lowercase();
        let attempt: Result<()> = async {
            let start = match s {
                Some(s) if !s.is_null("last_block") => s.num("last_block") + 1.0,
                _ => 0.0,
            };
            let sort = if s.is_some() { "asc" } else { "desc" };
            let a721 = etherscan(c.id, "tokennfttx", &w.address, start, sort).await?;
            let a1155 = etherscan(c.id, "token1155tx", &w.address, start, sort).await?;
            let mut all: Vec<(Value, f64)> = a721.into_iter().map(|t| (t, 1.0)).collect();
            for t in a1155 {
                let v = match t.get("tokenValue") {
                    None | Some(Value::Null) => 1.0,
                    x => js_num_of(x),
                };
                all.push((t, js_max1(v)));
            }
            let base = match s {
                Some(s) if !s.is_null("last_block") => s.f64("last_block").unwrap_or(f64::NAN),
                _ => 0.0,
            };
            // Math.max(base, ...blocks): a NaN anywhere makes it NaN; `Number(x) || 0` keeps the blocks numbers.
            let max_block = all.iter().fold(base, |acc, (t, _)| {
                let b = js_num_of(t.get("blockNumber"));
                let b = if b.is_nan() { 0.0 } else { b };
                if acc.is_nan() { acc } else { acc.max(b) }
            });
            if s.is_some() {
                struct G {
                    key: String,
                    tx: String,
                    contract: String,
                    name: String,
                    qty: f64,
                }
                let mut groups: Vec<G> = Vec::new();
                for (t, n) in &all {
                    if js_str_of(t.get("from")).to_lowercase() != ZERO || js_str_of(t.get("to")).to_lowercase() != me {
                        continue;
                    }
                    let contract = js_str_of(t.get("contractAddress")).to_lowercase();
                    let hash = js_str_of(t.get("hash"));
                    let gk = format!("{hash}|{contract}");
                    let i = match groups.iter().position(|g| g.key == gk) {
                        Some(i) => i,
                        None => {
                            let name = [t.get("tokenName"), t.get("tokenSymbol")].into_iter().flatten().find(|v| truthy(v)).map(|v| js_str_of(Some(v))).unwrap_or_else(|| "an NFT collection".into());
                            groups.push(G { key: gk, tx: hash, contract, name, qty: 0.0 });
                            groups.len() - 1
                        }
                    };
                    groups[i].qty += n;
                }
                let mut per_tx: Vec<(String, f64)> = Vec::new();
                for g in &groups {
                    match per_tx.iter_mut().find(|(t, _)| *t == g.tx) {
                        Some(e) => e.1 += g.qty,
                        None => per_tx.push((g.tx.clone(), g.qty)),
                    }
                }
                for g in &groups {
                    let known = deps
                        .db
                        .one(
                            "SELECT 1 FROM crt_mints WHERE user_id=$1 AND lower(tx)=lower($2) UNION ALL SELECT 1 FROM crt_offers WHERE user_id=$1 AND chain=$3 AND lower(tx)=lower($2) AND contract=$4 LIMIT 1",
                            params![w.user_id, g.tx.clone(), w.chain.clone(), g.contract.clone()],
                        )
                        .await?;
                    if known.is_some() {
                        continue;
                    }
                    let mut price: Option<f64> = None;
                    if let Ok(tx) = rpc(&c.rpc, "eth_getTransactionByHash", vec![json!(g.tx)]).await
                        && let Some(v) = tx.get("value")
                            && let Some(wei) = bigint_f64(v) {
                                let per = per_tx.iter().find(|(t, _)| *t == g.tx).map(|(_, q)| *q).unwrap_or(g.qty);
                                price = Some(wei / 1e18 / per);
                            }
                    deps.db
                        .query(
                            "INSERT INTO crt_offers (user_id, chain, address, wallet, contract, collection, qty, price, token, tx, created_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11) ON CONFLICT DO NOTHING",
                            params![w.user_id, w.chain.clone(), w.address.clone(), w.label.clone(), g.contract.clone(), g.name.clone(), g.qty, price, c.native, g.tx.clone(), now],
                        )
                        .await?;
                    if !touched.contains(&w.user_id) {
                        touched.push(w.user_id);
                    }
                }
            }
            deps.db
                .query(
                    "INSERT INTO crt_scan (user_id, chain, address, last_block, last_error, checked_at) VALUES ($1,$2,$3,$4,NULL,$5) ON CONFLICT (user_id, chain, address) DO UPDATE SET last_block=EXCLUDED.last_block, last_error=NULL, checked_at=EXCLUDED.checked_at",
                    params![w.user_id, w.chain.clone(), w.address.clone(), max_block, now],
                )
                .await?;
            Ok(())
        }
        .await;
        if let Err(e) = attempt {
            let err = js_slice(&e.to_string(), 0, Some(200));
            warn!(chain = %w.chain, err = %err, "mint scan failed");
            // A first look that failed sets no baseline, so the next good look doesn't offer old history as new.
            if s.is_some() {
                deps.db
                    .query("UPDATE crt_scan SET last_error=$4, checked_at=$5 WHERE user_id=$1 AND chain=$2 AND address=$3", params![w.user_id, w.chain.clone(), w.address.clone(), err, now])
                    .await?;
            }
        }
    }
    for uid in touched {
        if let Some(u) = deps.get_user(uid).await {
            offer_ping(deps, &u, now).await?;
        }
    }
    Ok(())
}

#[derive(Debug, Clone)]
struct Offer {
    id: i64,
    chain: String,
    collection: String,
    qty: i64,
    price: Option<String>,
    token: String,
    wallet: Option<String>,
    tx: String,
    contract: String,
    pinged_at: Option<String>,
}

impl Offer {
    fn from_row(r: &Row) -> Offer {
        Offer {
            id: r.int("id"),
            chain: r.string("chain"),
            collection: r.string("collection"),
            qty: r.int("qty"),
            price: r.str("price"),
            token: r.string("token"),
            wallet: r.str("wallet"),
            tx: r.string("tx"),
            contract: r.string("contract"),
            pinged_at: r.str("pinged_at"),
        }
    }
}

async fn open_offers(db: &Db, user_id: i64) -> Result<Vec<Offer>> {
    Ok(db.query("SELECT * FROM crt_offers WHERE user_id=$1 AND status='open' ORDER BY id LIMIT 6", params![user_id]).await?.iter().map(Offer::from_row).collect())
}

fn offer_words(o: &[Offer]) -> String {
    list_words(&o.iter().map(|x| format!("{} from {} on {}", x.qty, x.collection, chain_label(&x.chain))).collect::<Vec<_>>())
}

const DETECT_STOP: &str = "Say \"stop mint detection\" to stop these.";

/// One merged line, at most once a day; anything that can't go out waits in the brief.
pub async fn offer_ping(deps: &SchedulerDeps, user: &User, now: DateTime<Utc>) -> Result<bool> {
    let fresh: Vec<Offer> = open_offers(&deps.db, user.id).await?.into_iter().filter(|o| o.pinged_at.is_none()).collect();
    if fresh.is_empty() {
        return Ok(false);
    }
    let day = today_of(user, now);
    if was_pinged(&deps.db, user.id, &format!("offers:{day}")).await? {
        return Ok(false);
    }
    let ids = fresh.iter().map(|o| o.id.to_string()).collect::<Vec<_>>().join(".");
    let text = format!("Looks like you minted {}. {} {DETECT_STOP}", offer_words(&fresh), if fresh.len() == 1 { "Add to your mints?" } else { "Add them to your mints?" });
    let buttons = vec![Button::new("Yes, add", format!("cr:of:y:{ids}")), Button::new("No", format!("cr:of:n:{ids}"))];
    let ok = push(deps, user, "creative", &text, PushOpts { exempt: false, buttons: Some(buttons), now: Some(now) }).await?;
    if !ok {
        return Ok(false);
    }
    deps.db.query("UPDATE crt_offers SET pinged_at=$2 WHERE id = ANY($1::int[])", params![fresh.iter().map(|o| o.id).collect::<Vec<i64>>(), now]).await?;
    mark_pinged(&deps.db, user.id, &[format!("offers:{day}")]).await?;
    Ok(true)
}

async fn answer_offers(db: &Db, user: &User, yes: bool, ids: Option<Vec<f64>>) -> Result<String> {
    let rows: Vec<Offer> = match ids {
        Some(ids) => db
            .query("SELECT * FROM crt_offers WHERE user_id=$1 AND status='open' AND id = ANY($2::int[]) ORDER BY id", params![user.id, P::array(ids.iter().map(|x| js_num_str(*x)))])
            .await?,
        None => db.query("SELECT * FROM crt_offers WHERE user_id=$1 AND status='open' ORDER BY id", params![user.id]).await?,
    }
    .iter()
    .map(Offer::from_row)
    .collect();
    if rows.is_empty() {
        return Ok("Nothing waiting there any more. Say \"my mints\" to see your log.".into());
    }
    let row_ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
    if !yes {
        db.query("UPDATE crt_offers SET status='dismissed' WHERE id = ANY($1::int[])", params![row_ids]).await?;
        return Ok("Left out. I won't ask about those again.".into());
    }
    for o in &rows {
        db.query(
            "INSERT INTO crt_mints (user_id, collection, ckey, qty, price, token, chain, wallet, tx, contract, minted_on) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",
            params![user.id, o.collection.clone(), ckey_of(&o.collection), o.qty, o.price.clone(), o.token.clone(), o.chain.clone(), o.wallet.clone(), o.tx.clone(), o.contract.clone(), today_of(user, Utc::now())],
        )
        .await?;
    }
    db.query("UPDATE crt_offers SET status='added' WHERE id = ANY($1::int[])", params![row_ids]).await?;
    let priced = rows.iter().all(|o| o.price.is_some());
    Ok(format!(
        "Added {} to your mints.{}",
        offer_words(&rows),
        if priced { "" } else { " I couldn't read what one of them cost; log it again with the price if you want it in your P&L." }
    ))
}

/* ---------------- 4. safe by design ---------------- */

const MINT_TIPS: &str = "For any mint: use only the link from the project's own verified account, read the domain letter by letter, and never sign a \"setApprovalForAll\" or a message you don't understand. A real mint never needs your seed phrase. I can't mint or sign for you; that always happens in your own wallet.";

/* ---------------- words ---------------- */

const PRICE: &str = "((?:\\d*\\.\\d+)|(?:\\d+(?=\\s*(?:${TOKEN_WORDS})\\b)))\\s*(${TOKEN_WORDS})?\\s*(each|apiece|total|in total)?";
const WHO: &str = "(?:(${COUNT})\\s+(?:of\\s+)?(?:my\\s+)?|my\\s+)?";

fn to_upd(kind: &str, m: &Caps) -> Option<Intent> {
    let n = count_of(m.get(1)).filter(|n| *n != 0.0 && !n.is_nan());
    let v = js_number(m.str(3));
    let each = js_re!(r"each|apiece", "i").test(m.str(5)) || (!js_re!(r"total", "i").test(m.str(5)) && kind == "listed");
    Some(Intent::new(
        "mint.update",
        obj! {
            "collection" => m.s(2),
            "kind" => kind,
            "quantity" => n,
            "price" => each.then_some(v),
            "total" => (!each).then_some(v),
            "token" => m.s(4).filter(|t| !t.is_empty()),
        },
    ))
}

/// Everyday things people sell, list or send that are not NFTs.
fn not_nft() -> &'static JsRegex {
    js_re!(r"\b(?:laptop|phone|iphone|car|house|flat|apartment|land|shares?|stocks?|bike|motorbike|tv|clothes|shoes|sneakers|tickets?|money|cash|funds|savings|salary|rent|furniture|couch|sofa|gold|dollars|naira|euros|pounds|usdc|usdt|eth|sol|btc|crypto|tokens?|coins?)\b", "i")
}

/// A sale or listing reads as an NFT when it names a crypto price or a token number, and isn't one of those everyday things.
fn nft_sale(m: &Caps, kind: &str) -> Option<Intent> {
    if not_nft().test(m.str(2)) {
        return None;
    }
    // No token named: still an NFT when it has a token number, or the price reads like one (a small decimal, "0.5").
    if m.get(4).is_none_or(str::is_empty) && !js_re!(r"#\s?\d").test(m.str(2)) && !(js_re!(r"\.").test(m.str(3)) && js_number(m.str(3)) < 50.0) {
        return None;
    }
    to_upd(kind, m)
}

/// For tests and the brief: everything a person holds, by collection.
#[derive(Debug, Clone, PartialEq)]
pub struct Held {
    pub name: String,
    pub held: i64,
}

pub async fn held_by(db: &Db, user: &User) -> Result<Vec<Held>> {
    Ok(aggregate(&mints_of(db, user.id).await?).into_iter().map(|a| Held { name: a.name, held: a.held }).collect())
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    add_schema("CREATE TABLE IF NOT EXISTS crt_mints (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), collection TEXT NOT NULL, ckey TEXT NOT NULL, qty INT NOT NULL, sold INT NOT NULL DEFAULT 0, transferred INT NOT NULL DEFAULT 0, listed INT NOT NULL DEFAULT 0, list_price NUMERIC, list_token TEXT, price NUMERIC, token TEXT NOT NULL, chain TEXT NOT NULL, wallet TEXT, tx TEXT, token_ids TEXT, contract TEXT, proceeds NUMERIC NOT NULL DEFAULT 0, proceeds_token TEXT, minted_on DATE, created_at TIMESTAMPTZ DEFAULT now())");
    add_schema("CREATE INDEX IF NOT EXISTS crt_mints_user ON crt_mints (user_id, ckey)");
    add_schema("CREATE TABLE IF NOT EXISTS crt_slugs (user_id INT NOT NULL REFERENCES users(id), ckey TEXT NOT NULL, grp TEXT NOT NULL, slug TEXT, asked BOOLEAN NOT NULL DEFAULT false, PRIMARY KEY (user_id, ckey, grp))");
    add_schema("CREATE TABLE IF NOT EXISTS crt_scan (user_id INT NOT NULL REFERENCES users(id), chain TEXT NOT NULL, address TEXT NOT NULL, last_block BIGINT, last_error TEXT, checked_at TIMESTAMPTZ, PRIMARY KEY (user_id, chain, address))");
    add_schema("CREATE TABLE IF NOT EXISTS crt_offers (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), chain TEXT NOT NULL, address TEXT NOT NULL, wallet TEXT, contract TEXT NOT NULL, collection TEXT NOT NULL, qty INT NOT NULL, price NUMERIC, token TEXT NOT NULL, tx TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'open', pinged_at TIMESTAMPTZ, created_at TIMESTAMPTZ DEFAULT now(), UNIQUE (user_id, chain, tx, contract))");

    /* ---------------- 1. the mint log ---------------- */

    let mint_add = Action::new("mint.add", 1, r#"Log NFTs the person minted, for their own mint log: collection name, how many, price (each, or total), token (ETH, SOL...), chain, optional wallet label, tx hash and token ids. A free mint has price 0. Read only: never mints or signs anything."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"collection":{"type":"string","minLength":1,"maxLength":120},"quantity":{"type":"integer","minimum":1,"maximum":100000},"price":{"type":"number","minimum":0},"total":{"type":"number","minimum":0},"token":{"type":"string","maxLength":10},"chain":{"type":"string","maxLength":30},"wallet":{"type":"string","maxLength":40},"tx":{"type":"string","maxLength":100},"token_ids":{"maxItems":50,"type":"array","items":{"type":"string","maxLength":20}},"day":{"type":"string","maxLength":40},"free":{"type":"boolean"}},"required":["collection"]}"#)
        .run(|a, ctx| async move {
            if let Some(bad) = refuse_secret(&[arg(&a, "collection"), arg(&a, "wallet")]) {
                bail!(bad);
            }
            let name = cap(&js_re!(r"\s+", "g").replace(&clean(arg(&a, "collection").unwrap_or("")), " "));
            if name.is_empty() || js_len(&name) < 2 {
                bail!("Which collection did you mint? Say it like \"minted 2 Pudgy Penguins at 0.05 ETH\".");
            }
            let token = token_of(arg(&a, "token"));
            let chain = nft_chain(arg(&a, "chain")).or_else(|| token.as_deref().and_then(chain_for_token).map(str::to_string)).unwrap_or_else(|| "ethereum".into());
            let tok = token.clone().or_else(|| nft_chain_info(&chain).map(|c| c.native.to_string())).unwrap_or_else(|| "ETH".into());
            let token_ids: Vec<String> = a.get("token_ids").and_then(Value::as_array).map(|x| x.iter().map(|v| js_str_of(Some(v))).collect()).unwrap_or_default();
            let qty = argf(&a, "quantity").unwrap_or(if token_ids.is_empty() { 1.0 } else { token_ids.len() as f64 });
            let each: Option<f64> = if truthy(&a["free"]) { Some(0.0) } else { argf(&a, "price").or_else(|| argf(&a, "total").map(|t| t / qty)) };
            let tx = arg(&a, "tx").filter(|t| !t.is_empty() && (is_evm_hash(t) || is_sol_signature(t)));
            let minted_on = past_day(arg(&a, "day"), &ctx.user, ctx.now);
            let wallet = arg(&a, "wallet");
            let r = ctx
                .db
                .one(
                    "INSERT INTO crt_mints (user_id, collection, ckey, qty, price, token, chain, wallet, tx, token_ids, minted_on) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11) RETURNING id",
                    params![ctx.user.id, name.clone(), ckey_of(&name), qty, each, tok.clone(), chain.clone(), wallet, tx, if token_ids.is_empty() { None } else { Some(token_ids.join(",")) }, minted_on],
                )
                .await?;
            let ids = if token_ids.is_empty() { String::new() } else { format!(" {}", token_ids.iter().map(|i| format!("#{i}")).collect::<Vec<_>>().join(", ")) };
            let what = format!("{}{name}{ids}", if qty > 1.0 { format!("{} ", js_num_str(qty)) } else { String::new() });
            let cost = match each {
                Some(0.0) => "a free mint".to_string(),
                None => "no price yet".to_string(),
                Some(e) => format!("{} {tok}{}", sh::num(e), if qty > 1.0 { " each" } else { "" }),
            };
            let from = wallet.filter(|w| !w.is_empty()).map(|w| format!(", from {w}")).unwrap_or_default();
            let one = one_of(&name);
            Ok(ActionResult::reply(format!("{what} on {}, {cost}{from}. It's in your mints. Say \"sold 1 {one} for 0.2 {tok}\" when you sell, or \"my mints\" to see them all.", chain_label(&chain)))
                .with_undo(json!({ "id": r.map(|r| r.int("id")) })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM crt_mints WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Taken out of your mints.".to_string())
        });

    let mint_update = Action::new("mint.update", 1, r#"Mark NFTs from the person's mint log as sold (with the price), listed (with the asking price), delisted, or transferred to another of their wallets. `price` is each, `total` is for all of them. Record only: never lists or sells anything."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"collection":{"type":"string","minLength":1,"maxLength":120},"kind":{"type":"string","enum":["sold","listed","delisted","transferred"]},"quantity":{"type":"integer","minimum":1,"maximum":100000},"price":{"type":"number","minimum":0},"total":{"type":"number","minimum":0},"token":{"type":"string","maxLength":10},"to":{"type":"string","maxLength":60}},"required":["collection","kind"]}"#)
        .run(|a, ctx| async move {
            let typed = arg(&a, "collection").unwrap_or("");
            let kind = arg(&a, "kind").unwrap_or("");
            let all = mints_of(&ctx.db, ctx.user.id).await?;
            let still_held: Vec<MintRow> = all.iter().filter(|r| held(r) > 0).cloned().collect();
            let rows = match_rows(&still_held, typed);
            if rows.is_empty() {
                let gone = match_rows(&all, typed);
                if let Some(g) = gone.first() {
                    bail!("You don't hold any {} any more, by my log. Say \"my mints\" to check.", g.collection);
                }
                let c = clean(typed);
                bail!("I don't have {c} in your mints. Log it first, like \"minted 2 {c} at 0.05 ETH\", or say \"my mints\" to see what's there.");
            }
            let names = distinct_names(&rows);
            if names.len() > 1 {
                bail!("Which one: {}? Say it again with the full name.", list_words(&names));
            }
            let before: Vec<Value> = rows
                .iter()
                .map(|r| json!({ "id": r.id, "sold": r.sold, "transferred": r.transferred, "listed": r.listed, "list_price": r.list_price, "list_token": r.list_token, "proceeds": r.proceeds, "proceeds_token": r.proceeds_token }))
                .collect();
            let undo = json!({ "before": before });
            let name = names[0].clone();
            let have: i64 = rows.iter().map(held).sum();
            let n = (argf(&a, "quantity").unwrap_or(1.0) as i64).min(have);
            let tok = token_of(arg(&a, "token")).unwrap_or_else(|| rows[0].token.clone());
            let thing = |k: i64| if k == 1 { one_of(&name) } else { name.clone() };
            let (price, total) = (argf(&a, "price"), argf(&a, "total"));
            if kind == "listed" {
                let each = price.or_else(|| total.map(|t| t / n as f64));
                let mut left = n;
                for r in &rows {
                    let k = left.min(held(r));
                    left -= k;
                    ctx.db.query("UPDATE crt_mints SET listed=$2, list_price=$3, list_token=$4 WHERE id=$1", params![r.id, k, each, tok.clone()]).await?;
                }
                let at = each.map(|e| format!(" at {} {tok}{}", sh::num(e), if n > 1 { " each" } else { "" })).unwrap_or_default();
                let goes = if n == 1 { "it goes" } else { "they go" };
                return Ok(ActionResult::reply(format!(
                    "{n} {} listed{at}. I only keep the note; the listing itself lives on the marketplace. Say \"sold {} {} for ...\" when {goes}.",
                    thing(n),
                    if n == 1 { "1".to_string() } else { n.to_string() },
                    thing(n)
                ))
                .with_undo(undo));
            }
            if kind == "delisted" {
                for r in &rows {
                    ctx.db.query("UPDATE crt_mints SET listed=0, list_price=NULL, list_token=NULL WHERE id=$1", params![r.id]).await?;
                }
                return Ok(ActionResult::reply(format!("{name}, no longer listed.")).with_undo(undo));
            }
            let each = if kind == "sold" { price.unwrap_or_else(|| total.map(|t| t / n as f64).unwrap_or(0.0)) } else { 0.0 };
            let mut left = n;
            let (mut cost, mut cost_known) = (0.0f64, true);
            for r in &rows {
                if left == 0 {
                    break;
                }
                let k = left.min(held(r));
                if k == 0 {
                    continue;
                }
                left -= k;
                match &r.price {
                    None => cost_known = false,
                    Some(p) => cost += k as f64 * js_number(p),
                }
                if kind == "sold" {
                    ctx.db
                        .query(
                            "UPDATE crt_mints SET sold=sold+$2, listed=GREATEST(0, listed-$2), proceeds=proceeds+$3, proceeds_token=COALESCE(proceeds_token,$4) WHERE id=$1",
                            params![r.id, k, k as f64 * each, tok.clone()],
                        )
                        .await?;
                } else {
                    ctx.db.query("UPDATE crt_mints SET transferred=transferred+$2, listed=GREATEST(0, listed-$2) WHERE id=$1", params![r.id, k]).await?;
                }
            }
            let still = have - n;
            let rest = if still != 0 { format!(" You still hold {still}.") } else { format!(" That was your last {}.", one_of(&name)) };
            if kind == "transferred" {
                let to = arg(&a, "to").filter(|t| !t.is_empty()).map(|t| format!(" to {t}")).unwrap_or_else(|| " to another wallet".into());
                return Ok(ActionResult::reply(format!("{n} {} moved{to}. I count {} as gone from this log, not sold.{rest}", thing(n), if n == 1 { "it" } else { "them" })).with_undo(undo));
            }
            let got = each * n as f64;
            let same_tok = tok == rows[0].token;
            let diff = got - cost;
            let priced = price.is_some() || total.is_some();
            let pl = if cost_known && same_tok && priced {
                format!(
                    " That's {} {} {tok}{}, before fees.",
                    if diff >= 0.0 { "about" } else { "a loss of about" },
                    sh::num(diff.abs()),
                    if diff >= 0.0 { " over what you paid" } else { " on what you paid" }
                )
            } else {
                String::new()
            };
            let for_ = if priced { format!(" for {} {tok}", sh::num(got)) } else { String::new() };
            Ok(ActionResult::reply(format!("Sold {n} {}{for_}.{pl}{rest}", thing(n))).with_undo(undo))
        })
        .undo(|p, ctx| async move {
            for b in p["before"].as_array().cloned().unwrap_or_default() {
                ctx.db
                    .query(
                        "UPDATE crt_mints SET sold=$2, transferred=$3, listed=$4, list_price=$5, list_token=$6, proceeds=$7, proceeds_token=$8 WHERE id=$1 AND user_id=$9",
                        params![&b["id"], &b["sold"], &b["transferred"], &b["listed"], &b["list_price"], &b["list_token"], &b["proceeds"], &b["proceeds_token"], ctx.user.id],
                    )
                    .await?;
            }
            Ok("Back how it was.".to_string())
        });

    let mint_list = Action::new("mint.list", 1, r#"Show the person's NFT mint log grouped by chain: each collection, how many are still held, what they cost, sales and listings, and the floor with a rough paper gain or loss when it's known."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .run(|_a, ctx| async move {
            let rows = mints_of(&ctx.db, ctx.user.id).await?;
            if rows.is_empty() {
                return Ok(ActionResult::reply("No mints logged yet. Say \"minted 2 Pudgy Penguins at 0.05 ETH\" or \"free mint of Base Day on base\" and I'll keep the tab."));
            }
            let aggs = aggregate(&rows);
            let floors = floors_for(&ctx.db, &ctx.user, &rows, ctx.now, 10).await;
            let mut chains: Vec<String> = Vec::new();
            for a in &aggs {
                if !chains.contains(&a.chain) {
                    chains.push(a.chain.clone());
                }
            }
            let mut out: Vec<String> = Vec::new();
            let held_total: i64 = aggs.iter().map(|a| a.held).sum();
            out.push(format!("{}, {held_total} {} still held.", plural(aggs.len() as f64, "collection", None), if held_total == 1 { "piece" } else { "pieces" }));
            for c in &chains {
                out.push(String::new());
                out.push(format!("**{}**", chain_label(c)));
                for a in aggs.iter().filter(|x| x.chain == *c) {
                    let ids = if !a.ids.is_empty() && a.ids.len() <= 3 { format!(" {}", a.ids.iter().map(|i| format!("#{i}")).collect::<Vec<_>>().join(", ")) } else { String::new() };
                    let mut parts: Vec<String> = Vec::new();
                    parts.push(if a.held == a.qty { format!("{} held", a.qty) } else if a.held == 0 { format!("none held of {}", a.qty) } else { format!("{} of {} held", a.held, a.qty) });
                    let each = avg(&a.prices);
                    parts.push(if a.prices.iter().all(|p| *p == Some(0.0)) {
                        "free mint".into()
                    } else {
                        match each {
                            None => "cost not logged".into(),
                            Some(e) => format!("cost {} {}{}", sh::num(e), a.token, if a.qty > 1 { " each" } else { "" }),
                        }
                    });
                    if a.sold != 0 {
                        let f = if a.proceeds != 0.0 && !a.proceeds.is_nan() { format!(" for {} {}", sh::num(a.proceeds), a.proceeds_token.as_deref().unwrap_or(&a.token)) } else { String::new() };
                        parts.push(format!("{} sold{f}", a.sold));
                    }
                    if a.listed != 0 {
                        let at = a.list_price.map(|lp| format!(" at {} {}", sh::num(lp), a.list_token.as_deref().unwrap_or(&a.token))).unwrap_or_default();
                        parts.push(format!("{} listed{at}", a.listed));
                    }
                    if a.transferred != 0 {
                        parts.push(format!("{} moved to another wallet", a.transferred));
                    }
                    match floors.get(&gkey(&a.ckey, &a.chain)) {
                        Some(FloorState::Ok(f)) if a.held != 0 => match f.floor {
                            Some(fl) => {
                                parts.push(format!("floor {} {}", sh::num(fl), f.token));
                                if let Some(e) = each
                                    && f.token == a.token {
                                        let d = a.held as f64 * (fl - e);
                                        parts.push(format!("{}{} {} on paper", if d >= 0.0 { "+" } else { "-" }, sh::num(d.abs()), a.token));
                                    }
                            }
                            None => parts.push("no floor right now".into()),
                        },
                        _ => {}
                    }
                    out.push(format!("- {}{ids}: {}", a.name, parts.join(", ")));
                }
            }
            let notes = floor_notes(&ctx.db, &ctx.user, &aggs, &floors).await?;
            if !notes.is_empty() {
                out.push(String::new());
                out.extend(notes);
            }
            Ok(ActionResult::reply(out.join("\n")))
        });

    let mint_pnl = Action::new("mint.pnl", 1, r#"A rough NFT profit and loss from the person's mint log, totalled per token (ETH, SOL...): spent on mints, got back from sales, and what's still held at floor. Never converted to money."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .run(|_a, ctx| async move {
            let rows = mints_of(&ctx.db, ctx.user.id).await?;
            if rows.is_empty() {
                return Ok(ActionResult::reply("No mints logged yet, so nothing to total. Say \"minted 2 Pudgy Penguins at 0.05 ETH\" to start."));
            }
            let floors = floors_for(&ctx.db, &ctx.user, &rows, ctx.now, 10).await;
            #[derive(Default)]
            struct B {
                spent: f64,
                back: f64,
                held_val: f64,
                held: i64,
                at_cost: i64,
                unknown_cost: i64,
            }
            let mut by: Vec<(String, B)> = Vec::new();
            fn bucket<'a>(by: &'a mut Vec<(String, B)>, t: &str) -> &'a mut B {
                let i = match by.iter().position(|(k, _)| k == t) {
                    Some(i) => i,
                    None => {
                        by.push((t.to_string(), B::default()));
                        by.len() - 1
                    }
                };
                &mut by[i].1
            }
            for r in &rows {
                {
                    let b = bucket(&mut by, &r.token);
                    match &r.price {
                        None => b.unknown_cost += r.qty,
                        Some(p) => b.spent += r.qty as f64 * js_number(p),
                    }
                }
                let proceeds = js_number(&r.proceeds);
                if proceeds != 0.0 && !proceeds.is_nan() {
                    bucket(&mut by, r.proceeds_token.as_deref().unwrap_or(&r.token)).back += proceeds;
                }
                let h = held(r);
                if h == 0 {
                    continue;
                }
                let b = bucket(&mut by, &r.token);
                b.held += h;
                match floors.get(&gkey(&r.ckey, &r.chain)) {
                    Some(FloorState::Ok(Floor { floor: Some(fl), token })) if *token == r.token => b.held_val += h as f64 * fl,
                    _ => {
                        if let Some(p) = &r.price {
                            b.held_val += h as f64 * js_number(p);
                            b.at_cost += h;
                        }
                    }
                }
            }
            let lines: Vec<String> = by
                .iter()
                .map(|(t, b)| {
                    let pl = b.back + b.held_val - b.spent;
                    let mut bits = vec![format!("spent {}", sh::num(b.spent))];
                    if b.back != 0.0 && !b.back.is_nan() {
                        bits.push(format!("sold for {}", sh::num(b.back)));
                    }
                    if b.held != 0 {
                        bits.push(format!("{} held worth about {}", b.held, sh::num(b.held_val)));
                    }
                    format!("- {t}: {}. Rough P&L {}{} {t}.", bits.join(", "), if pl >= 0.0 { "+" } else { "-" }, sh::num(pl.abs()))
                })
                .collect();
            let at_cost = by.iter().any(|(_, b)| b.at_cost != 0);
            let unknown = by.iter().any(|(_, b)| b.unknown_cost != 0);
            let mut tail = vec!["Gas and marketplace fees aren't counted, and a floor is a rough guide, not a sale price."];
            if at_cost {
                tail.push("Pieces with no floor are counted at what you paid.");
            }
            if unknown {
                tail.push("Mints with no price logged are left out of what you spent.");
            }
            if floors.values().any(|f| *f == FloorState::NoKey) {
                tail.push("EVM floors need an OpenSea key on this server.");
            }
            let mut out = vec!["Your NFT P&L, in the tokens you paid with:".to_string()];
            out.extend(lines);
            out.push(String::new());
            out.push(tail.join(" "));
            Ok(ActionResult::reply(out.join("\n")))
        });

    let mint_slug = Action::new("mint.slug", 1, r#"Tell lifeline which marketplace collection a logged mint is, so its floor can be read: an OpenSea collection link or slug (EVM chains) or a Magic Eden link or symbol (Solana). Remembered for next time."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"collection":{"type":"string","minLength":1,"maxLength":120},"slug":{"type":"string","minLength":2,"maxLength":200}},"required":["collection","slug"]}"#)
        .run(|a, ctx| async move {
            let s = js_trim(arg(&a, "slug").unwrap_or("")).to_string();
            let typed = arg(&a, "collection").unwrap_or("");
            let os = js_re!(r"opensea\.io\/collection\/([\w-]+)", "i").exec(&s).and_then(|m| m.s(1));
            let me = js_re!(r"magiceden\.(?:io|us)\/(?:marketplace|collections\/\w+)\/([\w-]+)", "i").exec(&s).and_then(|m| m.s(1));
            let me_chain = js_re!(r"magiceden\.(?:io|us)\/collections\/(\w+)\/", "i").exec(&s).and_then(|m| m.s(1)).map(|x| x.to_lowercase());
            let slug = os.clone().or_else(|| me.clone()).or_else(|| js_re!(r"^[\w-]{2,100}$").test(&s).then(|| s.clone()));
            let Some(slug) = slug else {
                bail!("That doesn't look like a collection link. Send the OpenSea link (opensea.io/collection/...) or the Magic Eden one.");
            };
            let rows = match_rows(&mints_of(&ctx.db, ctx.user.id).await?, typed);
            let ck = rows.first().map(|r| r.ckey.clone()).unwrap_or_else(|| ckey_of(typed));
            let grp = if me.as_deref().is_some_and(|m| !m.is_empty()) && me_chain.as_deref().is_none_or(|c| c.is_empty() || c == "solana") {
                "solana"
            } else if os.as_deref().is_some_and(|o| !o.is_empty()) {
                "evm"
            } else if rows.first().is_some_and(|r| r.chain == "solana") {
                "solana"
            } else {
                "evm"
            };
            ctx.db
                .query(
                    "INSERT INTO crt_slugs (user_id, ckey, grp, slug, asked) VALUES ($1,$2,$3,$4,true) ON CONFLICT (user_id, ckey, grp) DO UPDATE SET slug=EXCLUDED.slug, asked=true",
                    params![ctx.user.id, ck, grp, slug.clone()],
                )
                .await?;
            let name = rows.first().map(|r| r.collection.clone()).unwrap_or_else(|| cap(&clean(typed)));
            Ok(ActionResult::reply(format!("{name} is `{slug}` on {}. I'll read its floor from there.", if grp == "solana" { "Magic Eden" } else { "OpenSea" })))
        });

    add_cr_button("of", |ctx, parts| async move {
        let yn = parts.first().cloned().unwrap_or_default();
        let ids: Vec<f64> = parts.get(1).map(String::as_str).unwrap_or("").split('.').map(js_number).filter(|x| *x != 0.0 && !x.is_nan()).collect();
        Ok(ButtonReply::text(answer_offers(&ctx.db, &ctx.user, yn == "y", Some(ids)).await?))
    });

    let mint_detected = Action::new("mint.detected", 1, r#"Answer the mints lifeline spotted on the person's watched wallets: add them all to the mint log (accept true) or ignore them (accept false)."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"accept":{"type":"boolean"}},"required":["accept"]}"#)
        .run(|a, ctx| async move { Ok(ActionResult::reply(answer_offers(&ctx.db, &ctx.user, a["accept"].as_bool().unwrap_or(false), None).await?)) });

    let mint_detect = Action::new("mint.detect", 1, r#"Turn mint spotting on or off: lifeline watches the wallets the person already follows for new NFT mints (EVM chains, through Etherscan) and asks before adding any."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"on":{"type":"boolean"}},"required":["on"]}"#)
        .run(|a, mut ctx| async move {
            let on = a["on"].as_bool().unwrap_or(false);
            let prev = ctx.user.prefs.get("crtDetect").cloned();
            set_prefs(&ctx.db, &mut ctx.user, obj! { "crtDetect" => on }).await?;
            let undo = Value::Object(obj! { "prev" => prev });
            if !on {
                return Ok(ActionResult::reply("Mint spotting is off. Your mint log stays as it is. Say \"turn on mint detection\" to bring it back.").with_undo(undo));
            }
            let n = watched(&ctx.db).await?.iter().filter(|w| w.user_id == ctx.user.id).count();
            let how = if eth_key().is_empty() {
                " It reads mints through Etherscan, and this server doesn't have an Etherscan key yet, so it starts once it does."
            } else if n != 0 {
                ""
            } else {
                " You don't have a wallet I'm watching yet; say \"watch wallet 0x... on base\" first."
            };
            Ok(ActionResult::reply(format!("Mint spotting is on. When a wallet you watch receives a fresh mint, I'll ask once before adding it, at most once a day.{how} Say \"stop mint detection\" to end it.")).with_undo(undo))
        })
        .undo(|p, mut ctx| async move {
            let prev = p.get("prev").cloned().unwrap_or(Value::Null);
            set_prefs(&ctx.db, &mut ctx.user, obj! { "crtDetect" => prev }).await?;
            Ok("Back how it was.".to_string())
        });

    let mint_check = Action::new("mint.checklink", 1, r#"Check a mint, claim or drop link before connecting a wallet: runs the safety scam check on the link and adds plain mint safety advice. Never connects, signs or mints."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"url":{"type":"string","minLength":4,"maxLength":500}},"required":["url"]}"#)
        .run(|a, ctx| async move {
            let d = propose(&ctx, "scam.check", json!({ "text": arg(&a, "url").unwrap_or("") })).await?;
            let r = render(&ctx, d).await?;
            let mut out = ActionResult::reply(format!("{}\n\n{MINT_TIPS}", r.text));
            out.att.buttons = r.buttons.map(|b| b.into_iter().filter(|b| !js_re!(r"^undo:").test(&b.data)).collect());
            Ok(out)
        });

    let secret = Action::new("nft.secret", 1, r#"Someone sent or offered their seed phrase, recovery phrase or private key: refuse plainly, keep nothing, and tell them to move funds if it was real."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .run(|_a, _ctx| async move {
            Ok(ActionResult::reply("Please don't send that. A seed phrase or private key is the whole wallet, so I never take or keep one, and nobody genuine will ever ask for it. If you've shared it anywhere, move everything to a fresh wallet now. For your mints I only need names, prices and public addresses."))
        });

    crate::policy::registry::register(vec![mint_add, mint_update, mint_list, mint_pnl, mint_slug, mint_detected, mint_detect, mint_check, secret]);

    on_job("crt_mintscan", |_job, deps| async move { scan_mints(&deps, Utc::now()).await });
    add_system_job("crt_mintscan", "13,43 * * * *");

    // Mints waiting for a yes, in the brief.
    add_brief_items(|db, user, _now, _peek| async move {
        let o = open_offers(&db, user.id).await?;
        Ok(if o.is_empty() {
            Vec::new()
        } else {
            vec![BriefItem::new(30.0, format!("Possible new mints: {}. Say \"add the detected mints\" or \"ignore the detected mints\"", offer_words(&o)))]
        })
    });

    let price = tpl(PRICE, &[("TOKEN_WORDS", TOKEN_WORDS)]);
    let who = tpl(WHO, &[("COUNT", &COUNT[1..COUNT.len() - 1])]);
    let vars: &[(&str, &str)] = &[("WHO", &who), ("PRICE", &price)];
    add_rules(vec![
        rule(
            js_re!(r"^(?:here'?s\s+|this is\s+)?my\s+(?:wallet'?s?\s+)?(?:seed(?: phrase)?|recovery phrase|secret (?:recovery )?phrase|mnemonic|private key)\s*(?:is|are|:|=)\s*(?!(?:in|on|at|inside|under|with|kept|stored|written|saved|safe|somewhere|offline)\b)\S[\s\S]*$", "i"),
            |_| Some(Intent::bare("nft.secret")),
        ),
        rule(js_re!(r"^(?:i\s+)?(?:just\s+)?minted\s+(?!(?:it|that|this|one|them|something|nothing|anything)\b\s*$)(.{2,})$", "i"), |m| Some(Intent::new("mint.add", parse_mint(m.str(1), false).to_map()))),
        rule(js_re!(r"^(?:i\s+)?(?:just\s+)?(?:got\s+|did\s+|claimed\s+|grabbed\s+)?(?:a\s+|the\s+)?free\s+mint(?:ed)?\s+(?:of|for|from)?\s*(.{2,})$", "i"), |m| {
            Some(Intent::new("mint.add", parse_mint(m.str(1), true).to_map()))
        }),
        rule(re_dyn(tpl(r"^(?:i\s+)?(?:just\s+)?sold\s+${WHO}(.+?)\s+(?:for|at)\s+${PRICE}$", vars), "i"), |m| nft_sale(m, "sold")),
        rule(re_dyn(tpl(r"^(?:i\s+)?(?:just\s+)?listed\s+${WHO}(.+?)\s+(?:for|at)\s+${PRICE}$", vars), "i"), |m| nft_sale(m, "listed")),
        rule(js_re!(r"^(?:i\s+)?(?:just\s+)?(?:delisted|unlisted|cancelled the listing for|took down the listing for)\s+(?:my\s+)?(.+)$", "i"), |m| {
            Some(Intent::new("mint.update", obj! { "collection" => m.s(1), "kind" => "delisted" }))
        }),
        rule(
            re_dyn(
                tpl(r"^(?:i\s+)?(?:just\s+)?(?:transferred|moved|sent)\s+(?![$€£₦¥₹]?[\d,.]+\s*k?\s*(?:[a-z]{2,8}\s+)?to\s)${WHO}(.+?)\s+to\s+(?:my\s+|a\s+|another\s+|the\s+)?((?:[\w-]+\s+)?(?:wallet|vault|ledger|trezor|cold storage|hardware wallet)(?:\s*[\w-]+)?)$", vars),
                "i",
            ),
            |m| {
                if not_nft().test(m.str(2)) {
                    return None;
                }
                let n = count_of(m.get(1)).filter(|n| *n != 0.0 && !n.is_nan());
                Some(Intent::new("mint.update", obj! { "collection" => m.s(2), "kind" => "transferred", "quantity" => n, "to" => m.s(3) }))
            },
        ),
        rule(js_re!(r"^(?:my|show my|show me my|list my)\s+(?:nft\s+)?(?:mints|mint log|nfts|nft collection)$|^what (?:have i|did i) mint(?:ed)?$|^mints$", "i"), |_| Some(Intent::bare("mint.list"))),
        rule(js_re!(r"^(?:my\s+)?(?:nft|nfts|mint|mints)\s+(?:p\s*&\s*l|pnl|p\/l|profits?(?: and loss)?|returns|gains)\??$|^how (?:are|is) my (?:nfts|mints) doing\??$", "i"), |_| Some(Intent::bare("mint.pnl"))),
        rule(js_re!(r"^(.+?)\s+is\s+(https?:\/\/(?:www\.)?(?:opensea\.io\/collection\/[\w-]+|magiceden\.(?:io|us)\/(?:marketplace|collections\/\w+)\/[\w-]+)\S*)$", "i"), |m| {
            Some(Intent::new("mint.slug", obj! { "collection" => m.s(1), "slug" => m.s(2) }))
        }),
        rule(js_re!(r"^(?:the\s+)?(?:opensea\s+|magic eden\s+|collection\s+)?(?:slug|symbol)\s+(?:for|of)\s+(.+?)\s+is\s+([\w-]{2,80})$", "i"), |m| {
            Some(Intent::new("mint.slug", obj! { "collection" => m.s(1), "slug" => m.s(2) }))
        }),
        rule(js_re!(r"^(?:yes,?\s+)?(?:add|keep|log)\s+(?:the|my|those|these)\s+(?:detected|found|new|spotted)\s+mints$", "i"), |_| Some(Intent::new("mint.detected", obj! { "accept" => true }))),
        rule(js_re!(r"^(?:ignore|skip|dismiss|no to)\s+(?:the|my|those|these)\s+(?:detected|found|new|spotted)\s+mints$", "i"), |_| Some(Intent::new("mint.detected", obj! { "accept" => false }))),
        rule(js_re!(r"^(?:stop|turn off|no more|pause)\s+(?:the\s+)?mint\s+(?:detection|detecting|offers|spotting)$", "i"), |_| Some(Intent::new("mint.detect", obj! { "on" => false }))),
        rule(js_re!(r"^(?:turn on|start|resume)\s+(?:the\s+)?mint\s+(?:detection|spotting)$|^(?:detect|spot)\s+my\s+(?:new\s+)?mints$|^watch my wallets for (?:new )?mints$", "i"), |_| {
            Some(Intent::new("mint.detect", obj! { "on" => true }))
        }),
        rule(js_re!(r"^(?:check|scan|is)\s+(?:this|the|my|that)\s+(?:mint|minting|drop|claim|allowlist|whitelist)\s+(?:link|site|page|url|website)(?:\s+(?:safe|legit|real))?[\s:,-]+(https?:\/\/\S+|\S+\.\S+?)\??$", "i"), |m| {
            Some(Intent::new("mint.checklink", obj! { "url" => m.s(1) }))
        }),
        rule(js_re!(r"^is\s+(https?:\/\/\S+|\S+\.\S+)\s+(?:a\s+)?(?:legit|safe|real|the real|the official)\s+(?:mint|drop|claim)(?:\s+(?:link|site|page))?\??$", "i"), |m| {
            Some(Intent::new("mint.checklink", obj! { "url" => m.s(1) }))
        }),
    ]);

    add_examples("mint.add", &["minted 2 Pudgy Penguins at 0.05 ETH", "minted Chromie Squiggle #1234 on ethereum for 0.1", "free mint of Base Day on base", "minted 3 Mad Lads on solana at 2 SOL", "I just minted 5 Lagos Nights Passes on base for 0.01 with wallet 2"]);
    add_examples("mint.update", &["sold 1 Pudgy Penguin for 0.2 ETH", "listed 2 Squiggles at 0.5", "sold 2 Mad Lads at 45 SOL each", "transferred 1 Pudgy Penguin to my vault", "delisted my Squiggles"]);
    add_examples("mint.list", &["my mints", "my nfts", "what have I minted"]);
    add_examples("mint.pnl", &["my nft pnl", "nft p&l", "how are my mints doing"]);
    add_examples("mint.slug", &["Chromie Squiggle is https://opensea.io/collection/chromie-squiggle-by-snowfro", "slug for Mad Lads is mad_lads"]);
    add_examples("mint.detected", &["add the detected mints", "ignore the detected mints"]);
    add_examples("mint.detect", &["stop mint detection", "turn on mint detection", "watch my wallets for mints"]);
    add_examples("mint.checklink", &["check this mint link https://azuki-elementals-claim.xyz/mint", "is https://base-day-mint.app the real mint?"]);
    add_examples("nft.secret", &["my seed phrase is apple river stone cloud house tiger lemon paper glass night ocean bread"]);

    add_cues("mint", &["minted", "mint", "mints", "nft", "nfts", "floor", "floor price", "collection", "opensea", "magic eden", "sold", "listed", "pnl", "p&l", "pudgy", "squiggle", "free mint"]);
    add_cues("nft", &["seed phrase", "private key", "recovery phrase", "mnemonic"]);

    add_capability(
        Card {
            key: "nftmints".into(),
            name: "Your NFT mints".into(),
            cues: ["mint", "minted", "nft", "nfts", "floor", "p&l", "pnl", "opensea", "magic eden", "my mints", "collection"].map(String::from).to_vec(),
            what: "Tell me what you mint and I keep the tab: how many, what you paid and on which chain, then sales, listings and transfers. \"My mints\" shows it by chain with floors where I can read them (OpenSea for EVM chains, Magic Eden for Solana), and \"my nft pnl\" totals it in ETH, SOL and the rest, never in money. If you watch a wallet, I spot fresh mints on it and ask before adding them.".into(),
            say: ["minted 2 Pudgy Penguins at 0.05 ETH", "minted 3 Mad Lads on solana at 2 SOL", "free mint of Base Day on base", "sold 1 Pudgy Penguin for 0.2 ETH", "my mints", "my nft pnl", "check this mint link https://..."].map(String::from).to_vec(),
            then: "Floors are cached for an hour and are a rough guide, not a sale price. Gas isn't counted.".into(),
            limits: Some("Read only. I never mint, sign, list or trade, and I never ask for or keep a seed phrase or private key.".into()),
        },
        "Creative and NFTs",
    );
}
