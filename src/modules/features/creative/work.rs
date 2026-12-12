//! Port of `lifeline-ts/src/modules/features/creative/work.ts` (456 lines of TypeScript).
//!
//! Client work for artists: commissions (deposit, balance, revisions, deadline reminders 3 days and
//! 1 day before, a polite balance nudge the person sends themselves), open calls and submissions
//! (grants, residencies, competitions, festivals, labels and publishers; reminders 7 days and 1 day
//! before they close; a web search for new ones with real links only), and clean copyable quotes.

use super::shared::{
    add_brief_items, add_pinger, arg, argf, by_name, cap, clean, count_of, days_to, ensure_daily, parse_day, plural, re_dyn, refuse_secret, run_other, say_day, say_in, short_day, today_of, tpl,
    BriefItem, SweepItem,
};
use crate::base::media::{allow, media_abilities, search};
use crate::base::money::user_currency;
use crate::base::plugins::{add_capability, add_cues, add_examples, add_rules, add_schema, Card};
use crate::modules::features::money::common::{amt, amt_source, fmt, norm_cur};
use crate::prelude::*;
use std::sync::LazyLock;

fn calm(u: &User) -> bool {
    u.pref("calm") == &Value::Bool(true)
}

/// `AMT` from money/common, the amount pattern other patterns are built from.
fn amt_re() -> &'static str {
    amt_source()
}

/* =====================================================================
 * 5. Commissions
 * ===================================================================== */

#[derive(Debug, Clone)]
struct Comm {
    id: i64,
    client: Option<String>,
    title: String,
    price: Option<String>,
    currency: String,
    paid: String,
    due: Option<String>,
    revisions: i64,
    revisions_included: Option<i64>,
    status: String,
    delivered_on: Option<String>,
}

impl Comm {
    fn from_row(r: &Row) -> Comm {
        Comm {
            id: r.int("id"),
            client: r.str("client"),
            title: r.string("title"),
            price: r.str("price"),
            currency: r.string("currency"),
            paid: r.string("paid"),
            due: r.str("due"),
            revisions: r.int("revisions"),
            revisions_included: r.i64("revisions_included"),
            status: r.string("status"),
            delivered_on: r.str("delivered_on"),
        }
    }
}

async fn comms_of(db: &Db, user_id: i64, all: bool) -> Result<Vec<Comm>> {
    let sql = format!(
        "SELECT id, client, title, price, currency, paid, to_char(due, 'YYYY-MM-DD') AS due, revisions, revisions_included, status, to_char(delivered_on, 'YYYY-MM-DD') AS delivered_on FROM crt_commissions WHERE user_id=$1 {} ORDER BY due NULLS LAST, id",
        if all { "" } else { "AND status IN ('active','delivered')" }
    );
    Ok(db.query(&sql, params![user_id]).await?.iter().map(Comm::from_row).collect())
}

fn whose(client: Option<&str>, title: &str) -> String {
    match client.filter(|c| !c.is_empty()) {
        Some(c) => format!("{c}'s {title}"),
        None => cap(title),
    }
}
fn whose_c(c: &Comm) -> String {
    whose(c.client.as_deref(), &c.title)
}

fn balance(c: &Comm) -> Option<f64> {
    c.price.as_deref().map(|p| (js_number(p) - js_number(&c.paid)).max(0.0))
}

/// What a commission sentence said.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CommissionArgs {
    pub title: String,
    pub client: Option<String>,
    pub price: Option<f64>,
    pub currency: Option<String>,
    pub deposit: Option<f64>,
    pub due: Option<String>,
    pub revisions_included: Option<f64>,
}

impl CommissionArgs {
    pub fn to_map(&self) -> Map<String, Value> {
        obj! {
            "title" => self.title.clone(),
            "client" => self.client.clone(),
            "due" => self.due.clone(),
            "deposit" => self.deposit,
            "currency" => self.currency.clone(),
            "revisions_included" => self.revisions_included,
            "price" => self.price,
        }
    }
}

static DEP_A: LazyLock<&'static JsRegex> = LazyLock::new(|| re_dyn(tpl(r"^${AMT}\s+(?:deposit|upfront|up front|down)(?:\s+(?:paid|received|in))?$", &[("AMT", amt_re())]), "i"));
static DEP_B: LazyLock<&'static JsRegex> = LazyLock::new(|| re_dyn(tpl(r"^(?:deposit|upfront)(?:\s+(?:of|paid|received))?:?\s+${AMT}(?:\s+paid)?$", &[("AMT", amt_re())]), "i"));
static DEP_C: LazyLock<&'static JsRegex> = LazyLock::new(|| re_dyn(tpl(r"^${AMT}\s+(?:paid|received)$", &[("AMT", amt_re())]), "i"));
static COMM_PRICE: LazyLock<&'static JsRegex> = LazyLock::new(|| re_dyn(tpl(r"^(?:price|fee|total|at)?:?\s*${AMT}(?:\s+(?:total|fee|in total|all in))?$", &[("AMT", amt_re())]), "i"));

/// "portrait for Tolu, 150, due 20 Nov, 50 deposit paid" → title, client, price, deposit, due.
pub fn parse_commission(body: &str, from: Option<&str>) -> CommissionArgs {
    let mut parts: Vec<String> = js_re!(r"\s*[,;]\s*").split(body).iter().map(|p| js_trim(p).to_string()).filter(|p| !p.is_empty()).collect();
    let head = if parts.is_empty() { body.to_string() } else { parts.remove(0) };
    let mut title = head.clone();
    let mut client = from.map(|f| js_trim(f).to_string());
    let has_client = client.as_deref().is_some_and(|c| !c.is_empty());
    let f = js_re!(r"^(.+?)\s+for\s+(.+)$", "i").exec(&head);
    let pos = js_re!(r"^(.+?)'s\s+(.+)$").exec(&head);
    if let (Some(f), false) = (&f, has_client) {
        title = f.str(1).to_string();
        client = f.s(2);
    } else if let (Some(p), false) = (&pos, has_client) {
        client = p.s(1);
        title = p.str(2).to_string();
    }
    let t = clean(&title);
    let mut out = CommissionArgs {
        title: if t.is_empty() { head.clone() } else { t },
        client: client.filter(|c| !c.is_empty()).map(|c| clean(&c)),
        ..Default::default()
    };
    for p in &parts {
        if let Some(x) = js_re!(r"^(?:due|by|deadline|delivery|deliver by|for)\s+(?=.*(?:\d|jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec|day|tomorrow|next|week))(.+)$", "i").exec(p) {
            out.due = x.s(1);
            continue;
        }
        if js_re!(r"^no deposit(?: yet)?$", "i").test(p) {
            out.deposit = Some(0.0);
            continue;
        }
        if let Some(x) = DEP_A.exec(p).or_else(|| DEP_B.exec(p)).or_else(|| DEP_C.exec(p)) {
            let v = amt(x.str(1));
            out.deposit = Some(v.amount);
            if let Some(c) = v.currency.filter(|c| !c.is_empty())
                && out.currency.is_none() {
                    out.currency = Some(c);
                }
            continue;
        }
        if let Some(x) = js_re!(r"^(\d+|one|two|three|four|five)\s+(?:rounds? of\s+)?revisions?(?:\s+included)?$", "i").exec(p) {
            out.revisions_included = count_of(x.get(1));
            continue;
        }
        if out.price.is_none()
            && let Some(x) = COMM_PRICE.exec(p) {
                let v = amt(x.str(1));
                out.price = Some(v.amount);
                if let Some(c) = v.currency.filter(|c| !c.is_empty()) {
                    out.currency = Some(c);
                }
                continue;
            }
    }
    out
}

async fn find_comm(db: &Db, user: &User, m: &str) -> Result<Comm> {
    let rows = comms_of(db, user.id, false).await?;
    let hits = by_name(&rows, |c: &Comm| vec![c.client.clone(), Some(c.title.clone())], m);
    if hits.is_empty() {
        if rows.is_empty() {
            bail!("You don't have any commissions with me yet. Say \"commission: portrait for Tolu, 150, due 20 Nov\" to start one.");
        }
        bail!("I can't find a commission like \"{}\". Say \"my commissions\" to see them.", clean(m));
    }
    let mut names: Vec<String> = Vec::new();
    for h in &hits {
        let w = whose_c(h);
        if !names.contains(&w) {
            names.push(w);
        }
    }
    if hits.len() > 1 && names.len() > 1 {
        bail!("Which one: {}?", hits.iter().take(4).map(whose_c).collect::<Vec<_>>().join(", "));
    }
    Ok(hits[0].clone())
}

/* =====================================================================
 * 6. Open calls and submissions
 * ===================================================================== */

#[derive(Debug, Clone)]
struct Call {
    id: i64,
    name: String,
    closes: Option<String>,
    link: Option<String>,
    status: String,
    submitted_on: Option<String>,
}

async fn calls_of(db: &Db, user_id: i64) -> Result<Vec<Call>> {
    let rows = db
        .query(
            "SELECT id, name, to_char(closes, 'YYYY-MM-DD') AS closes, link, status, to_char(submitted_on, 'YYYY-MM-DD') AS submitted_on FROM crt_calls WHERE user_id=$1 ORDER BY closes NULLS LAST, id",
            params![user_id],
        )
        .await?;
    Ok(rows
        .iter()
        .map(|r| Call { id: r.int("id"), name: r.string("name"), closes: r.str("closes"), link: r.str("link"), status: r.string("status"), submitted_on: r.str("submitted_on") })
        .collect())
}

const PLACES: &str = "Places worth checking yourself: CaFE (callforentry.org), ArtConnect (artconnect.com), TransArtists (transartists.org) and Res Artis (resartis.org) for residencies.";

/* =====================================================================
 * 10. Quotes
 * ===================================================================== */

/// What a quote sentence said.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct QuoteArgs {
    pub item: String,
    pub quantity: Option<f64>,
    pub unit: Option<String>,
    pub rate: Option<f64>,
    pub flat: Option<f64>,
    pub revisions: Option<f64>,
    pub revision_price: Option<f64>,
    pub extras: Option<Vec<(String, f64)>>,
    pub deposit_pct: Option<f64>,
    pub currency: Option<String>,
}

impl QuoteArgs {
    pub fn to_map(&self) -> Map<String, Value> {
        obj! {
            "item" => self.item.clone(),
            "currency" => self.currency.clone(),
            "quantity" => self.quantity,
            "unit" => self.unit.clone(),
            "rate" => self.rate,
            "revisions" => self.revisions,
            "revision_price" => self.revision_price,
            "deposit_pct" => self.deposit_pct,
            "flat" => self.flat,
            "extras" => self.extras.as_ref().map(|e| e.iter().map(|(l, a)| json!({ "label": l, "amount": num(*a) })).collect::<Vec<Value>>()),
        }
    }
}

const UNITS: &str = "hours?|hrs?|h|days?|weeks?|sessions?|pages?|illustrations?|pieces?|images?|photos?|songs?|tracks?|minutes?|mins?|words?|looks?|designs?|frames?|shots?|videos?|edits?";

fn unit_word(u: &str) -> String {
    let w = u.to_lowercase();
    if js_re!(r"^(?:h|hrs?|hours?)$").test(&w) {
        "hour".into()
    } else if js_re!(r"^mins?$|^minutes?$").test(&w) {
        "minute".into()
    } else {
        js_re!(r"s$").replace(&w, "")
    }
}

static Q_TIME: LazyLock<&'static JsRegex> = LazyLock::new(|| {
    re_dyn(tpl(r"\s(\d+(?:\.\d+)?)\s*(${UNITS})\s+(?:at|@|x)\s+${AMT}\s*(?:\/\s*|an?\s+|per\s+|each)?\s*(?:${UNITS})?(?=[\s,])", &[("UNITS", UNITS), ("AMT", amt_re())]), "i")
});
static Q_REV: LazyLock<&'static JsRegex> = LazyLock::new(|| {
    re_dyn(
        tpl(r"\s(?:plus|with|and|\+)?\s*(\d+|one|two|three|four|five)\s+(?:rounds?\s+of\s+)?revisions?(?:\s+(?:at|@)\s+${AMT}\s*(?:each|per|a)?(?:\s+(?:revision|round))?)?(?:\s+included)?(?=[\s,])", &[("AMT", amt_re())]),
        "i",
    )
});
static Q_FLAT: LazyLock<&'static JsRegex> =
    LazyLock::new(|| re_dyn(tpl(r"\s(?:flat(?:\s+fee)?(?:\s+of)?\s+${AMT}|${AMT}\s+flat(?:\s+fee)?|(?:for|at)\s+${AMT}(?:\s+(?:total|all in))?)(?=[\s,])", &[("AMT", amt_re())]), "i"));
static Q_EXTRA_A: LazyLock<&'static JsRegex> =
    LazyLock::new(|| re_dyn(tpl(r"\s(?:plus|\+|and)\s+${AMT}\s+(?:for\s+)?(?:the\s+)?([a-z][a-z ]{1,30}?)(?=\s*(?:,|$|\s+plus\b|\s+and\b))", &[("AMT", amt_re())]), "i"));
static Q_EXTRA_B: LazyLock<&'static JsRegex> = LazyLock::new(|| re_dyn(tpl(r"\s(?:plus|\+|and)\s+(?:the\s+)?([a-z][a-z ]{1,30}?)\s+(?:at\s+|of\s+)?${AMT}(?=[\s,])", &[("AMT", amt_re())]), "i"));

/// "a logo, 12 hours at 40 an hour plus 2 revisions", "mural, 3000 flat plus 400 for materials, 50% deposit, in euros".
pub fn parse_quote(text: &str) -> QuoteArgs {
    let mut t = format!(" {} ", js_re!(r"[.!]+$").replace(js_trim(text), ""));
    let mut take = |re: &JsRegex| -> Option<Caps> {
        let m = re.exec(&t);
        if let Some(m) = &m {
            t = t.replacen(m.full(), " ", 1);
        }
        m
    };
    let mut out = QuoteArgs::default();
    if let Some(cur) = take(js_re!(r"\s(?:in|priced in)\s+(euros?|dollars?|pounds?|naira|cedis?|rand|reais|yen|won|rupees?|[a-z]{3})\s*$", "i")) {
        out.currency = cur.s(1);
    }
    if let Some(time) = take(&Q_TIME) {
        out.quantity = Some(js_number(time.str(1)));
        out.unit = Some(unit_word(time.str(2)));
        let v = amt(time.str(3));
        out.rate = Some(v.amount);
        if let Some(c) = v.currency.filter(|c| !c.is_empty()) {
            out.currency.get_or_insert(c);
        }
    }
    if let Some(rev) = take(&Q_REV) {
        out.revisions = count_of(rev.get(1));
        if let Some(p) = rev.get(2).filter(|p| !p.is_empty()) {
            out.revision_price = Some(amt(p).amount);
        }
    }
    if let Some(dep) = take(js_re!(r"\s(?:with\s+(?:a\s+)?)?(?:(\d{1,3})\s*%\s*(?:deposit|upfront|up front|down)|(?:deposit|upfront)\s+(?:of\s+)?(\d{1,3})\s*%)(?=[\s,])", "i")) {
        out.deposit_pct = Some(js_number(dep.get(1).or(dep.get(2)).unwrap_or("")));
    }
    if let Some(flat) = take(&Q_FLAT) {
        let v = amt(flat.get(1).or(flat.get(2)).or(flat.get(3)).unwrap_or(""));
        out.flat = Some(v.amount);
        if let Some(c) = v.currency.filter(|c| !c.is_empty()) {
            out.currency.get_or_insert(c);
        }
    }
    let mut extras: Vec<(String, f64)> = Vec::new();
    for _ in 0..4 {
        let Some(e) = take(&Q_EXTRA_A).or_else(|| take(&Q_EXTRA_B)) else { break };
        let (e1, e2) = (e.str(1), e.str(2));
        let (label, raw) = if js_re!(r"^\d|^[^a-z]", "i").test(e1) || js_re!(r"\d").test(e1) { (e2, e1) } else { (e1, e2) };
        let v = amt(raw);
        extras.push((js_trim(label).to_string(), v.amount));
        if let Some(c) = v.currency.filter(|c| !c.is_empty()) {
            out.currency.get_or_insert(c);
        }
    }
    if !extras.is_empty() {
        out.extras = Some(extras);
    }
    let first = t.split(',').next().unwrap_or("").to_string();
    let first = js_re!(r"\s+(?:plus|with|and)\s*$", "i").replace(&first, "");
    let first = js_re!(r"\s{2,}", "g").replace(&first, " ");
    let item = js_re!(r"^(?:for\s+)?(?:a|an|the)\s+", "i").replace(&clean(&first), "");
    out.item = if item.is_empty() { "the work".into() } else { item };
    out
}

/// Two columns, the labels padded to the longest plus three.
fn pad(rows: &[(String, String)]) -> String {
    let w = rows.iter().map(|(l, _)| js_len(l)).max().unwrap_or(0) + 3;
    rows.iter()
        .map(|(l, r)| if r.is_empty() { l.clone() } else { format!("{l}{}{r}", " ".repeat(w.saturating_sub(js_len(l)))) })
        .collect::<Vec<_>>()
        .join("\n")
}

/* ---------------- words ---------------- */

const OWNER: &str = "(?:the\\s+|their\\s+|her\\s+|his\\s+)?";
/// A rejection by a person or a life institution is not a submission: "my mum rejected me", "rejected by the bank", "didn't get into uni".
const PERSONAL: &str = "(?!(?:the\\s+)?(?:my|his|her|their|our|your|him|he|she|they|them|me|us|you|everyone|everybody|someone|somebody|nobody|people|mum|mom|mama|dad|papa|mother|father|parents?|boyfriend|girlfriend|husband|wife|partner|fianc[eé]e?|ex|crush|friends?|family|boss|landlord|landlady|employer|school|university|uni|college|bank|visa|embassy|job|team)\\b)";
const CALL_KIND: &str = "open call|call for (?:entries|submissions|artists|work|proposals)|grant|residency|competition|contest|festival|submission window|submissions|fellowship|prize|award|label submission|publisher submission";

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    add_schema("CREATE TABLE IF NOT EXISTS crt_commissions (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), client TEXT, title TEXT NOT NULL, price NUMERIC, currency TEXT NOT NULL, paid NUMERIC NOT NULL DEFAULT 0, due DATE, revisions INT NOT NULL DEFAULT 0, revisions_included INT, status TEXT NOT NULL DEFAULT 'active', delivered_on DATE, created_at TIMESTAMPTZ DEFAULT now())");
    add_schema("CREATE TABLE IF NOT EXISTS crt_calls (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), name TEXT NOT NULL, closes DATE, link TEXT, status TEXT NOT NULL DEFAULT 'open', submitted_on DATE, result_on DATE, created_at TIMESTAMPTZ DEFAULT now())");

    let comm_add = Action::new("commission.add", 1, r#"Keep a commission or piece of client work: what it is, who for, the price (in the person's currency unless they say), deposit paid so far, due date, and revisions included. Reminds them 3 days and 1 day before it's due."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"title":{"type":"string","minLength":1,"maxLength":120},"client":{"type":"string","maxLength":60},"price":{"type":"number","minimum":0},"currency":{"type":"string","maxLength":10},"deposit":{"type":"number","minimum":0},"due":{"type":"string","maxLength":60},"revisions_included":{"type":"integer","minimum":0,"maximum":50}},"required":["title"]}"#)
        .run(|a, ctx| async move {
            if let Some(bad) = refuse_secret(&[arg(&a, "title"), arg(&a, "client")]) {
                bail!(bad);
            }
            let cur = norm_cur(arg(&a, "currency"), &ctx.user);
            let due_text = arg(&a, "due").filter(|d| !d.is_empty());
            let due = due_text.and_then(|d| parse_day(d, &ctx.user, ctx.now));
            if let (Some(d), None) = (due_text, &due) {
                bail!("I couldn't read a date in \"{d}\". When is it due?");
            }
            let title = arg(&a, "title").unwrap_or("").to_string();
            let client = arg(&a, "client").filter(|c| !c.is_empty()).map(cap);
            let (price, deposit) = (argf(&a, "price"), argf(&a, "deposit"));
            let r = ctx
                .db
                .one(
                    "INSERT INTO crt_commissions (user_id, client, title, price, currency, paid, due, revisions_included) VALUES ($1,$2,$3,$4,$5,$6,$7,$8) RETURNING id",
                    params![ctx.user.id, client.clone(), title.clone(), price, cur.clone(), deposit.unwrap_or(0.0), due.clone(), argf(&a, "revisions_included")],
                )
                .await?;
            if due.is_some() {
                ensure_daily(&ctx.db, &ctx.user).await?;
            }
            let w = whose(client.as_deref(), &title);
            let dep = deposit.filter(|d| *d != 0.0 && !d.is_nan());
            let mut money: Vec<String> = Vec::new();
            if let Some(p) = price {
                money.push(fmt(p, &cur));
            }
            if let Some(d) = dep {
                money.push(format!("{} deposit paid", fmt(d, &cur)));
            }
            if let (Some(p), Some(d)) = (price, dep) {
                money.push(format!("{} to go", fmt((p - d).max(0.0), &cur)));
            }
            let when = due.as_deref().map(|d| format!(", due {}", say_day(d, &ctx.user, ctx.now))).unwrap_or_default();
            let remind = if due.is_some() { " I'll remind you 3 days and 1 day before." } else { " Add a due date any time and I'll remind you before it." };
            let money = if money.is_empty() { "no price yet".to_string() } else { money.join(", ") };
            Ok(ActionResult::reply(format!("{w}: {money}{when}.{remind} Say \"revision 2 sent for {w}\" or \"delivered {w}\" as it goes.")).with_undo(json!({ "id": r.map(|r| r.int("id")) })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM crt_commissions WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Commission taken out.".to_string())
        });

    let comm_update = Action::new("commission.update", 1, r#"Update a commission: a revision sent (`n` is its number), delivered, a deposit or part payment received (`amount`), the rest paid in full, or cancelled. `match` is the client and/or piece, like "Tolu's portrait"."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"match":{"type":"string","minLength":1,"maxLength":120},"event":{"type":"string","enum":["revision","delivered","deposit","payment","paid_rest","cancel"]},"n":{"type":"integer","minimum":1,"maximum":100},"amount":{"type":"number","minimum":0},"currency":{"type":"string","maxLength":10}},"required":["match","event"]}"#)
        .run(|a, ctx| async move {
            let c = find_comm(&ctx.db, &ctx.user, arg(&a, "match").unwrap_or("")).await?;
            let undo = json!({ "id": c.id, "prev": { "revisions": c.revisions, "status": c.status, "paid": c.paid, "delivered_on": c.delivered_on } });
            let name = whose_c(&c);
            let event = arg(&a, "event").unwrap_or("");
            if event == "revision" {
                let n = argf(&a, "n").map(|n| n as i64).unwrap_or(c.revisions + 1);
                ctx.db.query("UPDATE crt_commissions SET revisions=$2 WHERE id=$1", params![c.id, n]).await?;
                let over = match c.revisions_included {
                    Some(ri) if n > ri => format!(" That's past the {} included, so it's fair to quote extra from here.", plural(ri as f64, "revision", None)),
                    _ => String::new(),
                };
                return Ok(ActionResult::reply(format!("Revision {n} sent for {name}.{over}")).with_undo(undo));
            }
            if event == "cancel" {
                ctx.db.query("UPDATE crt_commissions SET status='cancelled' WHERE id=$1", params![c.id]).await?;
                return Ok(ActionResult::reply(format!("{name}, cancelled. No more reminders for it.")).with_undo(undo));
            }
            if event == "delivered" {
                let bal = balance(&c);
                let status = if bal == Some(0.0) { "done" } else { "delivered" };
                ctx.db.query("UPDATE crt_commissions SET status=$2, delivered_on=$3 WHERE id=$1", params![c.id, status, today_of(&ctx.user, ctx.now)]).await?;
                return Ok(match bal {
                    Some(0.0) => ActionResult::reply(format!("{name}, delivered and paid in full.{}", if calm(&ctx.user) { "" } else { " Nice work." })),
                    None => ActionResult::reply(format!("{name}, delivered.")),
                    Some(b) => {
                        let first = c.client.as_deref().filter(|x| !x.is_empty()).map(|x| x.split(' ').next().unwrap_or("").to_string()).unwrap_or_else(|| "them".into());
                        ActionResult::reply(format!("{name}, delivered. {} still to come; say \"draft a balance reminder for {first}\" when you want a note to send.", fmt(b, &c.currency)))
                    }
                }
                .with_undo(undo));
            }
            let mut paid = js_number(&c.paid);
            let amount = argf(&a, "amount");
            if event == "paid_rest" {
                if let Some(p) = &c.price {
                    paid = js_number(p);
                }
            } else {
                let Some(am) = amount else { bail!("How much did they pay?") };
                paid += am;
            }
            let done = c.price.as_deref().is_some_and(|p| paid >= js_number(p)) && (c.status == "delivered" || event == "paid_rest");
            let status = if done && c.status == "delivered" { "done".to_string() } else { c.status.clone() };
            ctx.db.query("UPDATE crt_commissions SET paid=$2, status=$3 WHERE id=$1", params![c.id, paid, status]).await?;
            let left = c.price.as_deref().map(|p| (js_number(p) - paid).max(0.0));
            let who = c.client.clone().unwrap_or_else(|| "They".into());
            if event == "paid_rest" {
                let full = c.price.as_deref().map(|p| format!(": {}", fmt(js_number(p), &c.currency))).unwrap_or_default();
                let keep = if c.status == "active" { " I'll keep the deadline reminder until you say it's delivered." } else { "" };
                return Ok(ActionResult::reply(format!("{who} paid the rest. {name} is paid in full{full}.{keep}")).with_undo(undo));
            }
            let tail = match left {
                Some(l) if l > 0.0 => format!(" {} to go.", fmt(l, &c.currency)),
                Some(_) => " That's everything.".to_string(),
                None => String::new(),
            };
            Ok(ActionResult::reply(format!("{} in for {name}.{tail}", fmt(amount.unwrap_or(f64::NAN), &c.currency))).with_undo(undo))
        })
        .undo(|p, ctx| async move {
            let pv = &p["prev"];
            ctx.db
                .query(
                    "UPDATE crt_commissions SET revisions=$2, status=$3, paid=$4, delivered_on=$5 WHERE id=$1 AND user_id=$6",
                    params![&p["id"], &pv["revisions"], &pv["status"], &pv["paid"], &pv["delivered_on"], ctx.user.id],
                )
                .await?;
            Ok("Back how it was.".to_string())
        });

    let comm_list = Action::new("commission.list", 1, r#"Show the person's open commissions and client work: who, what, what's paid and still owed, the deadline, revisions so far and whether it's delivered."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .run(|_a, ctx| async move {
            let rows = comms_of(&ctx.db, ctx.user.id, false).await?;
            if rows.is_empty() {
                return Ok(ActionResult::reply("No open commissions. Say \"commission: portrait for Tolu, 150, due 20 Nov, 50 deposit paid\" to keep one."));
            }
            let mut owed: Vec<(String, f64)> = Vec::new();
            let mut lines: Vec<String> = Vec::new();
            for c in &rows {
                let bal = balance(c).filter(|b| *b != 0.0 && !b.is_nan());
                if let Some(b) = bal {
                    match owed.iter_mut().find(|(k, _)| *k == c.currency) {
                        Some(e) => e.1 += b,
                        None => owed.push((c.currency.clone(), b)),
                    }
                }
                let mut bits: Vec<String> = Vec::new();
                if let Some(p) = &c.price {
                    bits.push(match bal {
                        Some(b) => format!("{} of {} to come", fmt(b, &c.currency), fmt(js_number(p), &c.currency)),
                        None => "paid in full".into(),
                    });
                }
                if c.status == "delivered" {
                    bits.push("delivered".into());
                } else if let Some(d) = c.due.as_deref().filter(|d| !d.is_empty()) {
                    bits.push(format!("due {}{}", short_day(d), if days_to(d, &ctx.user, ctx.now) < 0.0 { ", past the date" } else { "" }));
                }
                if c.revisions != 0 {
                    bits.push(format!("revision {}", c.revisions));
                }
                lines.push(format!("- {}: {}", whose_c(c), if bits.is_empty() { "no details yet".to_string() } else { bits.join(", ") }));
            }
            let total = owed.iter().map(|(cur, n)| fmt(*n, cur)).collect::<Vec<_>>().join(" and ");
            let mut out = vec![format!("{}{}:", plural(rows.len() as f64, "open commission", None), if total.is_empty() { String::new() } else { format!(", {total} still to come") })];
            out.extend(lines);
            Ok(ActionResult::reply(out.join("\n")))
        });

    let comm_nudge = Action::new("commission.nudge", 1, r#"Draft a polite note asking a client for the balance on a commission, for the person to send themselves (lifeline never sends it). `match` is the client or piece."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"match":{"type":"string","minLength":1,"maxLength":120}},"required":["match"]}"#)
        .run(|a, ctx| async move {
            let c = find_comm(&ctx.db, &ctx.user, arg(&a, "match").unwrap_or("")).await?;
            let bal = balance(&c);
            if bal == Some(0.0) {
                return Ok(ActionResult::reply(format!("{} is already paid in full. Nothing to chase.", whose_c(&c))));
            }
            let hi = match c.client.as_deref().filter(|x| !x.is_empty()) {
                Some(cl) => format!("Hi {},", cl.split(' ').next().unwrap_or("")),
                None => "Hi,".into(),
            };
            let amount = match bal {
                Some(b) => format!("the balance of {}", fmt(b, &c.currency)),
                None => "the balance".into(),
            };
            let body = if c.status == "delivered" {
                format!("{hi} I hope you're enjoying the {}. A gentle reminder that {amount} is still open. Could you send it when you get a chance? Thank you so much for the commission.", c.title)
            } else {
                let planned = c.due.as_deref().filter(|d| !d.is_empty()).map(|d| format!(", which is planned for {}", say_day(d, &ctx.user, ctx.now))).unwrap_or_default();
                format!("{hi} a quick note on the {}: {amount} is due on delivery{planned}. Thank you, I'm enjoying working on it.", c.title)
            };
            Ok(ActionResult::reply(format!("A gentle one to send {} yourself:\n\n```\n{body}\n```\nAdd how they can pay. I never send these for you.", c.client.as_deref().unwrap_or("your client"))))
        });

    add_pinger("commissions", |db, user, _today, now| async move {
        let mut out: Vec<SweepItem> = Vec::new();
        for c in comms_of(&db, user.id, false).await? {
            let Some(due) = c.due.as_deref().filter(|d| !d.is_empty() && c.status == "active") else { continue };
            let d = days_to(due, &user, now);
            if d == 3.0 || d == 1.0 {
                let soon = if d > 1.0 { format!(" ({})", say_in(d)) } else { String::new() };
                out.push(SweepItem { key: format!("cm:{}:{}:{due}", c.id, js_num_str(d)), text: format!("{} is due {}{soon}.", whose_c(&c), say_day(due, &user, now)), button: None });
            }
        }
        Ok(out)
    });
    add_brief_items(|db, user, now, _peek| async move {
        let mut out: Vec<BriefItem> = Vec::new();
        for c in comms_of(&db, user.id, false).await? {
            let Some(due) = c.due.as_deref().filter(|d| !d.is_empty() && c.status == "active") else { continue };
            let d = days_to(due, &user, now);
            if (0.0..=3.0).contains(&d) {
                out.push(BriefItem::new(10.0 + d, format!("{} is due {}", whose_c(&c), say_day(due, &user, now))));
            }
        }
        Ok(out)
    });

    let call_add = Action::new("opencall.add", 1, r#"Keep an open call the person wants to enter: a grant, residency, competition, festival, prize, or a label or publisher's submission window, with its closing date and link. Reminds them 7 days and 1 day before it closes."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"name":{"type":"string","minLength":1,"maxLength":140},"closes":{"type":"string","maxLength":60},"link":{"type":"string","maxLength":300}},"required":["name"]}"#)
        .run(|a, ctx| async move {
            if let Some(bad) = refuse_secret(&[arg(&a, "name")]) {
                bail!(bad);
            }
            let name = cap(&clean(arg(&a, "name").unwrap_or("")));
            let closes_text = arg(&a, "closes").filter(|c| !c.is_empty());
            let closes = closes_text.and_then(|c| parse_day(c, &ctx.user, ctx.now));
            if let (Some(c), None) = (closes_text, &closes) {
                bail!("I couldn't read a date in \"{c}\". When does it close?");
            }
            let rows = calls_of(&ctx.db, ctx.user.id).await?;
            let same = rows.iter().find(|r| r.name.to_lowercase() == name.to_lowercase() && r.status == "open");
            let id = match same {
                Some(s) => {
                    ctx.db.query("UPDATE crt_calls SET closes=COALESCE($2, closes), link=COALESCE($3, link) WHERE id=$1", params![s.id, closes.clone(), arg(&a, "link")]).await?;
                    s.id
                }
                None => ctx
                    .db
                    .one("INSERT INTO crt_calls (user_id, name, closes, link) VALUES ($1,$2,$3,$4) RETURNING id", params![ctx.user.id, name.clone(), closes.clone(), arg(&a, "link")])
                    .await?
                    .ok_or_else(|| anyhow!("no id returned"))?
                    .int("id"),
            };
            if closes.is_some() {
                ensure_daily(&ctx.db, &ctx.user).await?;
            }
            let when = match closes.as_deref() {
                Some(c) => format!(", closes {} ({}). I'll remind you 7 days and 1 day before.", say_day(c, &ctx.user, ctx.now), say_in(days_to(c, &ctx.user, ctx.now))),
                None => ". Tell me when it closes and I'll remind you before.".into(),
            };
            Ok(ActionResult::reply(format!("{name}{when} Say \"submitted to {name}\" when it's in.")).with_undo(json!({ "id": id, "created": same.is_none() })))
        })
        .undo(|p, ctx| async move {
            if truthy(&p["created"]) {
                ctx.db.query("DELETE FROM crt_calls WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            }
            Ok("Taken out.".to_string())
        });

    let call_update = Action::new("opencall.update", 1, r#"Record what happened with an open call or submission: submitted, shortlisted, accepted, rejected or withdrawn. Creates the entry if it isn't kept yet. A hackathon entry by the same name is updated instead."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"match":{"type":"string","minLength":1,"maxLength":140},"status":{"type":"string","enum":["submitted","shortlisted","accepted","rejected","withdrawn"]}},"required":["match","status"]}"#)
        .run(|a, ctx| async move {
            let typed = arg(&a, "match").unwrap_or("");
            let status = arg(&a, "status").unwrap_or("");
            let rows = calls_of(&ctx.db, ctx.user.id).await?;
            let mut hit = by_name(&rows, |c: &Call| vec![Some(c.name.clone())], typed).into_iter().next();
            if hit.is_none() && status == "submitted" {
                let hack = ctx.db.one("SELECT id, title FROM hackathon_entries WHERE user_id=$1 AND title ILIKE $2 LIMIT 1", params![ctx.user.id, format!("%{}%", clean(typed))]).await.ok().flatten();
                if let Some(h) = hack {
                    let r = run_other(&ctx, "hackathon.update", json!({ "id": h.int("id"), "status": "submitted" })).await?;
                    return Ok(ActionResult::reply(r.text));
                }
            }
            let today = today_of(&ctx.user, ctx.now);
            let mut created = false;
            let hit = match hit.take() {
                Some(h) => h,
                None => {
                    let nm = cap(&clean(typed));
                    let id = ctx
                        .db
                        .one("INSERT INTO crt_calls (user_id, name, status) VALUES ($1,$2,'open') RETURNING id", params![ctx.user.id, nm.clone()])
                        .await?
                        .ok_or_else(|| anyhow!("no id returned"))?
                        .int("id");
                    created = true;
                    Call { id, name: nm, closes: None, link: None, status: "open".into(), submitted_on: None }
                }
            };
            let prev = json!({ "status": hit.status, "submitted_on": hit.submitted_on });
            ctx.db
                .query(
                    "UPDATE crt_calls SET status=$2, submitted_on=CASE WHEN $2='submitted' THEN $3::date ELSE submitted_on END, result_on=CASE WHEN $2 IN ('accepted','rejected','shortlisted') THEN $3::date ELSE result_on END WHERE id=$1",
                    params![hit.id, status, today],
                )
                .await?;
            let n = &hit.name;
            let reply = match status {
                "submitted" => format!("Submitted to {n}. That's the hard part done. Tell me when you hear back, like \"accepted into {n}\" or \"rejected by {n}\"."),
                "shortlisted" => format!("Shortlisted for {n}. That means the work landed with them."),
                "accepted" => format!("Accepted into {n}. Congratulations{}", if calm(&ctx.user) { "." } else { ", that's a real one." }),
                "rejected" => "Logged. Every working artist has a long list of these; it means you're putting work out. Say \"find open calls\" whenever you want the next one.".to_string(),
                "withdrawn" => format!("{n}, withdrawn. No more reminders for it."),
                _ => bail!("unknown status {status}"),
            };
            Ok(ActionResult::reply(reply).with_undo(json!({ "id": hit.id, "prev": prev, "created": created })))
        })
        .undo(|p, ctx| async move {
            if truthy(&p["created"]) {
                ctx.db.query("DELETE FROM crt_calls WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            } else {
                ctx.db.query("UPDATE crt_calls SET status=$2, submitted_on=$3 WHERE id=$1 AND user_id=$4", params![&p["id"], &p["prev"]["status"], &p["prev"]["submitted_on"], ctx.user.id]).await?;
            }
            Ok("Back how it was.".to_string())
        });

    let call_list = Action::new("opencall.list", 1, r#"Show the open calls the person is keeping (closing dates first) and their submissions waiting for an answer, with this year's results."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .run(|_a, ctx| async move {
            let rows = calls_of(&ctx.db, ctx.user.id).await?;
            if rows.is_empty() {
                return Ok(ActionResult::reply("No open calls kept yet. Say \"open call: Lagos Photo Festival closes 15 Dec\", or \"find open calls for illustrators\" to look for some."));
            }
            let nonempty = |s: &Option<String>| s.as_deref().filter(|x| !x.is_empty()).map(str::to_string);
            let open: Vec<&Call> = rows.iter().filter(|r| r.status == "open" && nonempty(&r.closes).is_none_or(|c| days_to(&c, &ctx.user, ctx.now) >= 0.0)).collect();
            let waiting: Vec<&Call> = rows.iter().filter(|r| r.status == "submitted" || r.status == "shortlisted").collect();
            let year = js_slice(&today_of(&ctx.user, ctx.now), 0, Some(4));
            let acc = rows.iter().filter(|r| r.status == "accepted" && r.submitted_on.clone().unwrap_or_else(|| year.clone()).starts_with(year.as_str())).count();
            let mut lines: Vec<String> = Vec::new();
            if !open.is_empty() {
                lines.push("**Open**".into());
                for r in open.iter().take(8) {
                    let closes = nonempty(&r.closes).map(|c| format!(": closes {}", short_day(&c))).unwrap_or_default();
                    let link = nonempty(&r.link).map(|l| format!(" {l}")).unwrap_or_default();
                    lines.push(format!("- {}{closes}{link}", r.name));
                }
            }
            if !waiting.is_empty() {
                lines.push("**Waiting to hear**".into());
                for r in waiting.iter().take(8) {
                    let tail = if r.status == "shortlisted" {
                        ", shortlisted".to_string()
                    } else {
                        nonempty(&r.submitted_on).map(|s| format!(", sent {}", short_day(&s))).unwrap_or_default()
                    };
                    lines.push(format!("- {}{tail}", r.name));
                }
            }
            if lines.is_empty() {
                lines.push("Nothing open or waiting right now.".into());
            }
            let sent = rows.iter().filter(|r| nonempty(&r.submitted_on).is_some_and(|s| s.starts_with(year.as_str()))).count();
            if sent != 0 {
                lines.push(String::new());
                lines.push(format!("{} this year{}. Every one counts.", plural(sent as f64, "submission", None), if acc != 0 { format!(", {acc} accepted") } else { String::new() }));
            }
            Ok(ActionResult::reply(lines.join("\n")))
        });

    let call_find = Action::new("opencall.find", 1, r#"Search the web for current open calls (grants, residencies, competitions, festivals, label or publisher submissions) for a kind of artist or a place, with real links from the search only."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"query":{"type":"string","maxLength":140}}}"#)
        .run(|a, ctx| async move {
            if !media_abilities().search {
                return Ok(ActionResult::reply(format!("Web search isn't set up on this server, so I can't look right now. {PLACES}")));
            }
            if !allow("search", ctx.user.id) {
                return Ok(ActionResult::reply(format!("That's a lot of searching for today. Try again tomorrow. {PLACES}")));
            }
            let q = js_trim(arg(&a, "query").unwrap_or("")).to_string();
            let question = format!(
                "Current open calls for artists{}: grants, residencies, competitions, festivals and submission windows that are still open, with deadlines after today. For each one: the name, who it's for, the deadline, any entry fee, and where to apply.",
                if q.is_empty() { String::new() } else { format!(" {q}") }
            );
            let Some(f) = search(&question, &ctx.user.tz).await else {
                return Ok(ActionResult::reply(format!("I couldn't search just now. Try again in a minute. {PLACES}")));
            };
            let known: Vec<&str> = f.sources.iter().map(|s| s.uri.as_str()).collect();
            // Only links that came back from the search itself, never one written out of thin air.
            let text = js_re!(r"\[([^\]]+)\]\((https?:\/\/[^)]+)\)", "g").replace_with(&f.answer, |m| if known.contains(&m.str(2)) { format!("{} {}", m.str(1), m.str(2)) } else { m.str(1).to_string() });
            let text = js_re!(r"https?:\/\/[^\s)]+", "g").replace_with(&text, |m| if known.contains(&m.full()) { m.full().to_string() } else { String::new() });
            let text = js_re!(r"[ \t]+\n", "g").replace(&text, "\n");
            let text = js_trim(&text);
            let src = if f.sources.is_empty() {
                "\n\nI couldn't get source links for these, so find each one on the organiser's own site before you apply.".to_string()
            } else {
                format!(
                    "\n\nSources:\n{}",
                    f.sources.iter().map(|s| format!("- {}{}", s.title.as_deref().filter(|t| !t.is_empty()).map(|t| format!("{t}: ")).unwrap_or_default(), s.uri)).collect::<Vec<_>>().join("\n")
                )
            };
            Ok(ActionResult::reply(format!("{text}{src}\n\nBe wary of any call that charges a big fee to an organiser you can't verify. Say \"open call: <name> closes <date>\" to keep one.")))
        });

    add_pinger("calls", |db, user, _today, now| async move {
        let mut out: Vec<SweepItem> = Vec::new();
        for c in calls_of(&db, user.id).await? {
            let Some(closes) = c.closes.as_deref().filter(|d| !d.is_empty() && c.status == "open") else { continue };
            let d = days_to(closes, &user, now);
            if d == 7.0 || d == 1.0 {
                let soon = if d > 1.0 { format!(" ({})", say_in(d)) } else { String::new() };
                out.push(SweepItem { key: format!("oc:{}:{}:{closes}", c.id, js_num_str(d)), text: format!("{} closes {}{soon}.", c.name, say_day(closes, &user, now)), button: None });
            }
        }
        Ok(out)
    });
    add_brief_items(|db, user, now, _peek| async move {
        let mut out: Vec<BriefItem> = Vec::new();
        for c in calls_of(&db, user.id).await? {
            let Some(closes) = c.closes.as_deref().filter(|d| !d.is_empty() && c.status == "open") else { continue };
            let d = days_to(closes, &user, now);
            if (0.0..=7.0).contains(&d) {
                out.push(BriefItem::new(14.0 + d, format!("{} closes {}", c.name, say_day(closes, &user, now))));
            }
        }
        Ok(out)
    });

    let quote_make = Action::new("quote.make", 1, r#"Make a clean, copyable price quote for creative work: hours or days at a rate, or a flat fee, plus revisions (included or priced), extras like materials or travel, and an optional deposit percentage. In the person's own currency unless they name another."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"item":{"type":"string","minLength":1,"maxLength":80},"quantity":{"type":"number","exclusiveMinimum":0},"unit":{"type":"string","maxLength":20},"rate":{"type":"number","minimum":0},"flat":{"type":"number","minimum":0},"revisions":{"type":"integer","minimum":0,"maximum":50},"revision_price":{"type":"number","minimum":0},"extras":{"maxItems":6,"type":"array","items":{"type":"object","properties":{"label":{"type":"string","maxLength":40},"amount":{"type":"number","minimum":0}},"required":["label","amount"]}},"deposit_pct":{"type":"number","minimum":1,"maximum":100},"currency":{"type":"string","maxLength":12}},"required":["item"]}"#)
        .run(|a, ctx| async move {
            let cur = match arg(&a, "currency").filter(|c| !c.is_empty()) {
                Some(c) => norm_cur(Some(c), &ctx.user),
                None => user_currency(&ctx.user),
            };
            let f = |n: f64| fmt(n, &cur);
            let item = arg(&a, "item").unwrap_or("").to_string();
            let mut rows: Vec<(String, String)> = Vec::new();
            let mut total = 0.0f64;
            if let (Some(q), Some(rate)) = (argf(&a, "quantity").filter(|q| *q != 0.0 && !q.is_nan()), argf(&a, "rate")) {
                let u = arg(&a, "unit").unwrap_or("hour").to_string();
                let sub = q * rate;
                total += sub;
                let per = if u == "hour" { "an hour".to_string() } else if u == "day" || u == "week" { format!("a {u}") } else { format!("per {u}") };
                rows.push((format!("{} {} at {} {per}", js_num_str(q), if q == 1.0 { u.clone() } else { format!("{u}s") }, f(rate)), f(sub)));
            }
            if let Some(flat) = argf(&a, "flat") {
                total += flat;
                rows.push((cap(&item), f(flat)));
            }
            if rows.is_empty() {
                bail!("What's the price? Say it like \"quote for a logo, 12 hours at 40 an hour\" or \"quote for a mural, 3000 flat\".");
            }
            if let Some(revs) = argf(&a, "revisions").filter(|r| *r != 0.0 && !r.is_nan()) {
                let rp = argf(&a, "revision_price").filter(|p| *p != 0.0 && !p.is_nan());
                let r = rp.map(|p| revs * p).unwrap_or(0.0);
                total += r;
                rows.push((
                    format!("{} of revisions{}", plural(revs, "round", None), rp.map(|p| format!(" at {}", f(p))).unwrap_or_default()),
                    if r != 0.0 && !r.is_nan() { f(r) } else { "included".into() },
                ));
            }
            for e in a.get("extras").and_then(Value::as_array).cloned().unwrap_or_default() {
                let amount = e.get("amount").and_then(Value::as_f64).unwrap_or(0.0);
                total += amount;
                rows.push((cap(e.get("label").and_then(Value::as_str).unwrap_or("")), f(amount)));
            }
            rows.push(("Total".into(), f(total)));
            if let Some(pct) = argf(&a, "deposit_pct").filter(|p| *p != 0.0 && !p.is_nan()) {
                rows.push((format!("Deposit to start ({}%)", js_num_str(pct)), f(js_round(total * pct) / 100.0)));
            }
            let block = [format!("Quote: {}", cap(&item)), String::new(), pad(&rows), String::new(), "Valid for 30 days.".into()].join("\n");
            Ok(ActionResult::reply(format!(
                "{} for the {}. Here it is to copy:\n\n```\n{block}\n```\nSay it again with \"in EUR\" or \"50% deposit\" to change it.",
                f(total),
                item.to_lowercase()
            )))
        });

    crate::policy::registry::register(vec![comm_add, comm_update, comm_list, comm_nudge, call_add, call_update, call_list, call_find, quote_make]);

    /* ---------------- words ---------------- */

    let a = amt_re();
    let vars: &[(&str, &str)] = &[("A", a), ("OWNER", OWNER), ("PERSONAL", PERSONAL), ("CALL_KIND", CALL_KIND)];
    let first_some = |m: &Caps, i: usize, j: usize| m.s(i).or_else(|| m.s(j));
    add_rules(vec![
        rule(js_re!(r"^(?:new\s+)?commission(?:\s+from\s+([^:]+?))?\s*:\s*(.+)$", "i"), |m| Some(Intent::new("commission.add", parse_commission(m.str(2), m.get(1)).to_map()))),
        rule(js_re!(r"^(?:sent\s+)?revision\s+(?:#|no\.?\s*)?(\d+|one|two|three|four|five|six)?\s*(?:sent|done|delivered|out)?\s+(?:for|to|on)\s+(.+)$", "i"), |m| {
            let n = count_of(m.get(1)).filter(|n| *n != 0.0 && !n.is_nan());
            Some(Intent::new("commission.update", obj! { "match" => m.s(2), "event" => "revision", "n" => n }))
        }),
        rule(js_re!(r"^(?:i\s+)?sent\s+(?:the\s+)?(?:revision|revisions|edits|changes)\s+(?:#?(\d+)\s+)?(?:for|to|on)\s+(.+)$", "i"), |m| {
            Some(Intent::new("commission.update", obj! { "match" => m.s(2), "event" => "revision", "n" => m.get(1).filter(|x| !x.is_empty()).map(js_number) }))
        }),
        // Delivered a piece of work ("Tolu's portrait", "the logo for Acme"), not a pizza or the keys.
        rule(js_re!(r"^(?:i\s+)?(?:delivered|handed over|sent (?:off )?(?:the\s+)?final(?:\s+files)?(?:\s+(?:for|to))?)\s+(?:the\s+)?(.+)$", "i"), |m| {
            js_re!(r"'s\s|\b(?:commission|portrait|piece|logo|illustration|mural|painting|artwork|design|cover|files|edit|mix|master|beat|video|photos|shoot|sketch|drawing|print|book|manuscript|website|brand)\b", "i")
                .test(m.str(1))
                .then(|| Intent::new("commission.update", obj! { "match" => m.s(1), "event" => "delivered" }))
        }),
        rule(
            js_re!(r"^(?!(?:i|we|you)\b)(?!(?:my|the|our)\s+(?:landlord|landlady|tenant|boss|employer|bank|mum|mom|dad|mother|father|parents|brother|sister|friend|husband|wife|partner|uncle|aunt|cousin|insurance|company|office)\b)(.+?)\s+paid\s+(?:me\s+)?(?:the\s+)?(?:rest|balance|remainder|remaining balance|final payment|in full)(?:\s+(?:for|on)\s+(?:the\s+)?(.+))?$", "i"),
            |m| {
                let mt = match m.get(2).filter(|x| !x.is_empty()) {
                    Some(x) => format!("{} {x}", m.str(1)),
                    None => m.str(1).to_string(),
                };
                Some(Intent::new("commission.update", obj! { "match" => mt, "event" => "paid_rest" }))
            },
        ),
        rule(re_dyn(tpl(r"^(?!(?:i|we|you)\b)(.+?)\s+paid\s+(?:the|a|their|her|his)\s+(?:${A}\s+)?deposit(?:\s+(?:for|on)\s+(?:the\s+)?(.+))?$", vars), "i"), |m| {
            let mt = match m.get(3).filter(|x| !x.is_empty()) {
                Some(x) => format!("{} {x}", m.str(1)),
                None => m.str(1).to_string(),
            };
            let amount = m.get(2).filter(|x| !x.is_empty()).map(|x| amt(x).amount);
            Some(Intent::new("commission.update", obj! { "match" => mt, "event" => "deposit", "amount" => amount }))
        }),
        rule(re_dyn(tpl(r"^(?!(?:i|we|you)\b)(.+?)\s+paid\s+(?:me\s+)?(?:another\s+)?${A}\s+(?:more\s+)?towards\s+${OWNER}(.+)$", vars), "i"), |m| {
            Some(Intent::new("commission.update", obj! { "match" => format!("{} {}", m.str(1), m.str(3)), "event" => "payment", "amount" => amt(m.str(2)).amount }))
        }),
        rule(js_re!(r"^(?:cancel|drop|remove)\s+(?:the\s+)?(.+?)\s+commission$", "i"), |m| Some(Intent::new("commission.update", obj! { "match" => m.s(1), "event" => "cancel" }))),
        rule(js_re!(r"^(?:my\s+|show\s+my\s+)?(?:commissions|open commissions|client work|client jobs)$", "i"), |_| Some(Intent::bare("commission.list"))),
        rule(
            js_re!(r"^(?:draft|write)\s+(?:a\s+|me\s+a\s+)?(?:balance|payment|polite)\s+(?:reminder|nudge|note|message)\s+(?:for|to)\s+(.+)$|^(?:nudge|remind)\s+(.+?)\s+about\s+(?:the|their|her|his)\s+(?:balance|commission|final payment|rest)$", "i"),
            move |m| Some(Intent::new("commission.nudge", obj! { "match" => first_some(m, 1, 2) })),
        ),
        rule(
            re_dyn(tpl(r"^(?:new\s+)?(?:${CALL_KIND})\s*:\s*(.+?)(?:,?\s+(?:closes|close|deadline(?: is)?|due|ends|by|until)\s+(?:on\s+)?([^,]+?))?(?:,?\s+(https?:\/\/\S+))?$", vars), "i"),
            |m| Some(Intent::new("opencall.add", obj! { "name" => m.s(1), "closes" => m.s(2).filter(|x| !x.is_empty()), "link" => m.s(3).filter(|x| !x.is_empty()) })),
        ),
        rule(
            js_re!(r"^(?:the\s+)?(.+?\s(?:open call|call for (?:entries|submissions|artists|work|proposals)|grant|residency|submission window|submissions|fellowship))\s+(?:closes|deadline is|is due|ends|shuts)\s+(?:on\s+)?([^,]+?)(?:,?\s+(https?:\/\/\S+))?$", "i"),
            |m| Some(Intent::new("opencall.add", obj! { "name" => m.s(1), "closes" => m.s(2), "link" => m.s(3).filter(|x| !x.is_empty()) })),
        ),
        rule(
            js_re!(r"^(?:i\s+)?(?:just\s+)?(?:submitted|applied(?=\s+(?:my\s+\w+\s+)?to\s+(?!.*\bjobs?\b)))\s+(?:my\s+(?:work|portfolio|demo|manuscript|application|pitch|proposal|film|photos|entry|piece|track|song|art|artwork|poems?|story|book|ep|album)\s+)?(?:to|for|into)\s+(?:the\s+)?(.+)$|^(?:i\s+)?(?:just\s+)?sent\s+my\s+(?:work|portfolio|demo|manuscript|application|pitch|proposal|film|photos|entry|track|song|artwork|poems?|story|book)\s+to\s+(?:the\s+)?(.+)$", "i"),
            move |m| Some(Intent::new("opencall.update", obj! { "match" => first_some(m, 1, 2), "status" => "submitted" })),
        ),
        rule(
            re_dyn(tpl(r"^(?:i\s+)?(?:was\s+|got\s+|have been\s+|i'?ve been\s+|i'?m\s+|we\s+were\s+)?(?:(accepted|selected|shortlisted|longlisted|waitlisted)\s+(?:into|to|for|by|at|in)|(rejected|turned down)\s+(?:by|from))\s+(?:the\s+)?${PERSONAL}(.+)$", vars), "i"),
            move |m| {
                let s = first_some(m, 1, 2).unwrap_or_default().to_lowercase();
                let status = if js_re!(r"^(?:accepted|selected)$").test(&s) {
                    "accepted"
                } else if js_re!(r"listed$").test(&s) || s == "waitlisted" {
                    "shortlisted"
                } else {
                    "rejected"
                };
                Some(Intent::new("opencall.update", obj! { "match" => m.s(3), "status" => status }))
            },
        ),
        rule(
            js_re!(r"^(?:i\s+)?got into\s+(?:the\s+)?(.+?\s(?:residency|festival|show|exhibition|programme|program|biennale|biennial|fair|fellowship|open call|anthology|magazine|gallery|collective|art school|mfa))$", "i"),
            |m| Some(Intent::new("opencall.update", obj! { "match" => m.s(1), "status" => "accepted" })),
        ),
        rule(re_dyn(tpl(r"^(?:i\s+)?(?:didn'?t|did not)\s+get\s+into\s+(?:the\s+)?${PERSONAL}(.+)$|^(?:the\s+)?${PERSONAL}(.+?)\s+(?:rejected|turned down)\s+me$", vars), "i"), move |m| {
            let what = first_some(m, 1, 2);
            if js_re!(r"\b(?:club|party|bar|school|university|uni|college|team|course|class|gym|restaurant|car|bus|train|flight|building|house)\b", "i").test(what.as_deref().unwrap_or("")) {
                return None;
            }
            Some(Intent::new("opencall.update", obj! { "match" => what, "status" => "rejected" }))
        }),
        rule(js_re!(r"^(?:i\s+)?(?:withdrew|withdrawn)\s+my\s+(?:entry|submission|application)\s+(?:from|for|to)\s+(?:the\s+)?(.+)$", "i"), |m| {
            Some(Intent::new("opencall.update", obj! { "match" => m.s(1), "status" => "withdrawn" }))
        }),
        rule(js_re!(r"^(?:my\s+|show\s+my\s+)?(?:open calls|submissions|applications|grants|residencies)$", "i"), |_| Some(Intent::bare("opencall.list"))),
        rule(
            js_re!(r"^(?:find|search(?:\s+for)?|look\s+for|any|show\s+me)\s+(?:me\s+)?(?:some\s+|new\s+|good\s+)?(?:open\s+calls?|calls?\s+for\s+(?:entries|artists|submissions)|art\s+grants?|grants?\s+for\s+artists|artist\s+residenc(?:y|ies)|residenc(?:y|ies)|art\s+competitions?|competitions?\s+for\s+artists|art\s+prizes?)(?:\s+(.+?))?\??$", "i"),
            |m| Some(Intent::new("opencall.find", obj! { "query" => m.s(1).filter(|x| !x.is_empty()) })),
        ),
        rule(js_re!(r"^(?:make\s+(?:me\s+)?|draft\s+|write\s+(?:me\s+)?|give\s+me\s+|create\s+|do\s+)?(?:a\s+)?quote(?:\s+me)?(?:\s+for|:)\s+(?=.*\d)(.+)$", "i"), |m| {
            Some(Intent::new("quote.make", parse_quote(m.str(1)).to_map()))
        }),
    ]);

    add_examples("commission.add", &["commission: portrait for Tolu, 150, due 20 Nov, 50 deposit paid", "new commission from Ji-woo: album cover, 300000 KRW, due 5 Dec", "commission: mural for Café Lisboa, €1,200, due Friday, deposit 400"]);
    add_examples("commission.update", &["revision 2 sent for Tolu's portrait", "delivered Tolu's portrait", "Tolu paid the rest", "Ji-woo paid the deposit", "Marta paid 200 more towards the mural", "cancel the mural commission"]);
    add_examples("commission.list", &["my commissions", "client work"]);
    add_examples("commission.nudge", &["draft a balance reminder for Tolu", "nudge Tolu about the balance"]);
    add_examples("opencall.add", &["open call: Lagos Photo Festival closes 15 Dec", "residency: Cité internationale des arts deadline 1 Feb https://www.citedesartsparis.fr", "the São Paulo Biennial open call closes 30 Jan"]);
    add_examples("opencall.update", &["submitted to Lagos Photo Festival", "I sent my demo to Mavin Records", "accepted into the Berlin residency", "rejected by Lagos Photo Festival", "shortlisted for the Seoul illustration prize", "I got into the Gasworks residency"]);
    add_examples("opencall.list", &["my open calls", "my submissions"]);
    add_examples("opencall.find", &["find open calls for illustrators this month", "any residencies in Berlin", "find art grants for Nigerian artists"]);
    add_examples("quote.make", &["quote for a logo, 12 hours at 40 an hour plus 2 revisions", "make a quote for a mural, 3000 flat plus 400 for materials, 50% deposit", "quote: wedding shoot, 8 hours at 150 an hour, in EUR"]);

    add_cues("commission", &["commission", "commissions", "client", "deposit", "balance", "revision", "delivered", "paid the rest", "client work"]);
    add_cues("opencall", &["open call", "grant", "residency", "competition", "festival", "submitted to", "submission", "accepted into", "rejected by", "shortlisted", "fellowship", "prize"]);
    add_cues("quote", &["quote", "estimate", "price for", "hourly rate", "how much should i charge", "flat fee"]);

    add_capability(
        Card {
            key: "creativework".into(),
            name: "Commissions, quotes and open calls".into(),
            cues: ["commission", "client", "deposit", "balance", "revision", "quote", "estimate", "open call", "grant", "residency", "competition", "submission", "festival"].map(String::from).to_vec(),
            what: "Keep your commissions: who, what, deposit and balance, revisions and the deadline, with reminders 3 days and 1 day before, and a polite balance note you send yourself. Make a clean quote to copy in your own currency. Keep open calls, grants, residencies and submissions with reminders 7 days and 1 day before they close, track what you sent and what came back, and search for new ones.".into(),
            say: ["commission: portrait for Tolu, 150, due 20 Nov, 50 deposit paid", "revision 2 sent for Tolu's portrait", "Tolu paid the rest", "quote for a logo, 12 hours at 40 an hour plus 2 revisions", "open call: Lagos Photo Festival closes 15 Dec", "submitted to Lagos Photo Festival", "find open calls for illustrators this month"].map(String::from).to_vec(),
            then: "At most one creative ping a day, merged; everything else waits for your brief. Say \"stop creative pings\" to keep it all to the brief.".into(),
            limits: Some("I never message your clients for you. Search links come from the search itself, never made up.".into()),
        },
        "Creative and NFTs",
    );
}
