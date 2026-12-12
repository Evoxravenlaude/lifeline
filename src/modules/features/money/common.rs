//! Port of `lifeline-ts/src/modules/features/money/common.ts` (353 lines of TypeScript).
//!
//! Money and paperwork: the shared parts. Amounts and currencies in anyone's words, dates in the
//! person's own time zone, one calm daily sweep that combines every time-sensitive money thing into
//! a single ping, and the brief lines that carry everything else.

use crate::base::budget::{over_budget, record_usage};
use crate::base::money::{money, user_currency};
use crate::base::plugins::{add_brief_section, add_buttons, add_cues, add_examples, add_rules, add_schema, ButtonReply};
use crate::base::scheduler::{on_job, push, schedule, NewJob, PushOpts, SchedulerDeps};
use crate::base::time::{local_day, parse_when};
use crate::intent::providers::{complete, provider_name, CompleteOpts, Msg};
use crate::intent::thread::set_thread;
use crate::js::JsRegex;
use crate::policy::engine::{propose, Decision};
use crate::prelude::*;
use chrono::Months;
use std::future::Future;
use std::sync::{LazyLock, RwLock};

/* ---------------- amounts ---------------- */

const ISO: &str = "usd|eur|gbp|ngn|ghs|kes|ugx|tzs|rwf|etb|zar|egp|mad|xaf|xof|cad|mxn|brl|ars|clp|cop|pen|chf|sek|nok|dkk|pln|czk|huf|ron|uah|aed|sar|qar|ils|inr|pkr|bdt|lkr|npr|cny|hkd|twd|jpy|krw|sgd|myr|idr|php|thb|vnd|aud|nzd|zmw|aoa|dzd|tnd|usdt|usdc|btc|eth|sol";
const WORDS: &str = "naira|cedis?|shillings?|rand|rupees?|pesos?|reais|real|yen|yuan|rmb|dirhams?|francs?|cfa|euros?|dollars?|bucks|pounds?|quid";
const SYM: &str = "(?:R\\$|US\\$|KSh|[$€£₦¥₹₵₱₩₺₫₴]|R(?=\\d))";

static AMT: LazyLock<String> = LazyLock::new(|| {
    format!("((?:{SYM}\\s?)?\\d[\\d,]*(?:\\.\\d+)?(?:\\s?(?:k|m|bn|million|billion|thousand)\\b)?(?:\\s?(?:{ISO}|{WORDS})\\b)?|(?:{ISO})\\s?\\d[\\d,]*(?:\\.\\d+)?(?:\\s?(?:k|m|bn|million|billion|thousand)\\b)?)")
});

/// The `AMT` regex source (an amount with an optional currency), for building other patterns.
/// An amount as people type it: "40", "€40", "15,000", "15k", "1.8m", "99 dollars", "USD 15.49", "0.5 ETH".
pub fn amt_source() -> &'static str {
    AMT.as_str()
}
/// A person, company or thing: one to four words.
pub const NAME: &str = "([\\p{L}@][\\p{L}\\p{N}_.'&+-]*(?:\\s[\\p{L}\\p{N}][\\p{L}\\p{N}_.'&+-]*){0,3})";

/// Leaks a pattern built at run time so it can live as long as the rules (built once, in `register()`).
pub fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}
/// `new RegExp(source, flags)` for a pattern built at run time, kept for the life of the process.
pub fn dyn_re(source: String, flags: &'static str) -> &'static JsRegex {
    Box::leak(Box::new(JsRegex::new(leak(source), flags)))
}
/// `re(s)`: `new RegExp(`^(?:${s})$`, "iu")`.
pub fn re(s: &str) -> &'static JsRegex {
    dyn_re(format!("^(?:{s})$"), "iu")
}

#[derive(Debug, Clone, PartialEq)]
pub struct Amt { pub amount: f64, pub currency: Option<String> }

impl Amt {
    /// `...amt(x)` spread into an object literal: `amount`, then `currency` when there is one.
    pub fn into_map(self) -> Map<String, Value> {
        obj! { "amount" => self.amount, "currency" => self.currency }
    }
}

/// `...amt(x)` spread into `m` (keys appended in order, replacing any already there).
pub fn spread_amt(m: &mut Map<String, Value>, a: Amt) {
    for (k, v) in a.into_map() {
        m.insert(k, v);
    }
}

/// "€40" → { amount: 40, currency: "€" }. The currency stays as typed; `normCur` turns it into a code for the person.
pub fn amt(text: &str) -> Amt {
    static SYM_RE: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new(leak(format!("^{SYM}")), "i"));
    static ISO_FIRST: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new(leak(format!("^({ISO})\\s?(?=\\d)")), "i"));
    static WORD: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new(leak(format!("({ISO}|{WORDS})$")), "i"));
    let t = js_trim(text);
    let sym = SYM_RE.exec(t).map(|m| m.full().to_string());
    let iso_first = ISO_FIRST.exec(t).and_then(|m| m.s(1));
    let num = js_re!(r"\d[\d,]*(?:\.\d+)?").exec(t).map(|m| m.full().to_string()).unwrap_or_default();
    let mut amount = js_number(&js_re!(r",", "g").replace(&num, ""));
    let at = t.find(num.as_str()).unwrap_or(0);
    let after = js_trim(&t[at + num.len()..]).to_lowercase();
    let mult = js_re!(r"^(k|m|bn|million|billion|thousand)\b").exec(&after).and_then(|m| m.s(1));
    if let Some(mult) = mult.as_deref() {
        amount *= if mult == "k" || mult == "thousand" { 1e3 } else if mult == "m" || mult == "million" { 1e6 } else { 1e9 };
    }
    let rest = js_re!(r"^(k|m|bn|million|billion|thousand)\b\s?").replace(&after, "");
    let word = WORD.exec(&rest).and_then(|m| m.s(1));
    Amt { amount: js_round(amount * 1e8) / 1e8, currency: sym.or(iso_first).or(word) }
}

const DOLLARS: [&str; 12] = ["USD", "CAD", "AUD", "NZD", "SGD", "HKD", "TWD", "JMD", "TTD", "LRD", "BSD", "BBD"];
const RUPEES: [&str; 4] = ["INR", "PKR", "LKR", "NPR"];
const SHILLINGS: [&str; 3] = ["KES", "UGX", "TZS"];
const PESOS: [&str; 5] = ["MXN", "ARS", "CLP", "COP", "PHP"];
const FRANCS: [&str; 4] = ["CHF", "XAF", "XOF", "RWF"];

/// The currency code meant by what someone typed, read in their own context ("dollars" for a Canadian is CAD).
pub fn norm_cur(raw: Option<&str>, user: &User) -> String {
    let own = user_currency(user);
    let Some(raw) = raw.filter(|r| !r.is_empty()) else { return own };
    let r = js_trim(raw);
    let l = r.to_lowercase();
    let pick = |set: &[&str], fallback: &str| if set.contains(&own.as_str()) { own.clone() } else { fallback.to_string() };
    if r == "US$" {
        return "USD".into();
    }
    if r == "R$" || js_re!(r"^rea(l|is)$").test(&l) {
        return "BRL".into();
    }
    if r == "$" || js_re!(r"^(dollars?|bucks)$").test(&l) {
        return pick(&DOLLARS, "USD");
    }
    if r == "€" || js_re!(r"^euros?$").test(&l) {
        return "EUR".into();
    }
    if r == "£" || js_re!(r"^(pounds?|quid)$").test(&l) {
        return if own == "EGP" { "EGP".into() } else { "GBP".into() };
    }
    if r == "₦" || l == "naira" {
        return "NGN".into();
    }
    if r == "¥" {
        return if own == "CNY" { "CNY".into() } else { "JPY".into() };
    }
    if r == "₹" || js_re!(r"^rupees?$").test(&l) {
        return pick(&RUPEES, "INR");
    }
    if r == "₵" || js_re!(r"^cedis?$").test(&l) {
        return "GHS".into();
    }
    if r == "R" || l == "rand" {
        return "ZAR".into();
    }
    if js_re!(r"^ksh$", "i").test(r) {
        return "KES".into();
    }
    if js_re!(r"^shillings?$").test(&l) {
        return pick(&SHILLINGS, "KES");
    }
    if js_re!(r"^pesos?$").test(&l) {
        return pick(&PESOS, "MXN");
    }
    if l == "yen" {
        return "JPY".into();
    }
    if l == "yuan" || l == "rmb" {
        return "CNY".into();
    }
    if js_re!(r"^dirhams?$").test(&l) {
        return if own == "MAD" { "MAD".into() } else { "AED".into() };
    }
    if js_re!(r"^francs?$").test(&l) {
        return pick(&FRANCS, "CHF");
    }
    if l == "cfa" {
        return if own == "XOF" { "XOF".into() } else { "XAF".into() };
    }
    let syms: [(&str, &str); 5] = [("₱", "PHP"), ("₩", "KRW"), ("₺", "TRY"), ("₫", "VND"), ("₴", "UAH")];
    if let Some((_, c)) = syms.iter().find(|(s, _)| *s == r) {
        return c.to_string();
    }
    if js_re!(r"^[a-z]{3,4}$", "i").test(r) {
        return r.to_uppercase();
    }
    own
}

const CRYPTO: [&str; 5] = ["BTC", "ETH", "SOL", "USDT", "USDC"];
pub fn is_crypto(c: &str) -> bool {
    CRYPTO.contains(&c.to_uppercase().as_str())
}
/// An amount in its currency, the way people read it. (TypeScript took `number | string`: pass `js_number(s)`.)
pub fn fmt(amount: f64, currency: &str) -> String {
    let n = amount;
    if is_crypto(currency) {
        return format!("{} {}", js_num_str(js_number(&to_fixed(n, 8))), currency.to_uppercase());
    }
    money(js_round(n * 100.0) / 100.0, &currency.to_uppercase())
}
/// `fmt` of an amount held as text (a NUMERIC column read as `amount::text`).
pub fn fmt_s(amount: &str, currency: &str) -> String {
    fmt(js_number(amount), currency)
}
/// Totals per currency in one phrase: "€40 and ₦15,000". Rows are (amount, currency).
pub fn totals(rows: &[(f64, String)]) -> String {
    let mut by: Vec<(String, f64)> = Vec::new();
    for (a, c) in rows {
        match by.iter_mut().find(|(k, _)| k == c) {
            Some((_, t)) => *t += a,
            None => by.push((c.clone(), 0.0 + a)),
        }
    }
    by.iter().map(|(c, t)| fmt(*t, c)).collect::<Vec<_>>().join(" and ")
}
/// `totals(rows)` for rows with `amount` (text) and `currency` columns.
pub fn totals_rows(rows: &[Row]) -> String {
    let v: Vec<(f64, String)> = rows.iter().map(|r| (r.num("amount"), r.string("currency"))).collect();
    totals(&v)
}

/// Never keep a card number.
pub fn has_card_number(text: &str) -> bool {
    js_re!(r"\b(?:\d[ -]?){13,19}\b").test(text)
}

/* ---------------- dates, always in the person's own zone ---------------- */

pub fn today_of(user: &User, now: DateTime<Utc>) -> String {
    local_day(now, &user.tz)
}
/// `DateTime.fromISO(iso.slice(0, 10))` as a calendar day. (An unreadable date, which nothing here produces,
/// reads as 1970-01-01.)
pub fn dt(iso: &str) -> NaiveDate {
    NaiveDate::parse_from_str(&js_slice(iso, 0, Some(10)), "%Y-%m-%d").unwrap_or_default()
}
pub fn iso_day(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}
/// `isoOf(d)` for a string.
pub fn iso_of(d: &str) -> String {
    js_slice(d, 0, Some(10))
}
/// `isoOf(d)` for a Date (the process runs in UTC).
pub fn iso_of_date(d: DateTime<Utc>) -> String {
    iso_day(d.date_naive())
}
pub fn days_until(iso: &str, user: &User, now: DateTime<Utc>) -> i64 {
    (dt(iso) - dt(&today_of(user, now))).num_days()
}
/// "today", "tomorrow", "Sunday", "3 November", "3 March 2027".
pub fn say_date(iso: &str, user: &User, now: DateTime<Utc>) -> String {
    let d = days_until(iso, user, now);
    let day = dt(iso);
    if d == 0 {
        return "today".into();
    }
    if d == 1 {
        return "tomorrow".into();
    }
    if d == -1 {
        return "yesterday".into();
    }
    if d > 1 && d < 7 {
        return day.format("%A").to_string();
    }
    if day.year() == dt(&today_of(user, now)).year() { day.format("%-d %B").to_string() } else { day.format("%-d %B %Y").to_string() }
}
/// "in 3 days", "in 5 weeks", "in 4 months".
pub fn say_in(days: i64) -> String {
    if days == 0 {
        return "today".into();
    }
    if days == 1 {
        return "tomorrow".into();
    }
    if days < 0 {
        return if days == -1 { "yesterday".into() } else { format!("{} days ago", -days) };
    }
    if days < 14 {
        return format!("in {days} days");
    }
    if days < 60 {
        return format!("in {} weeks", js_num_str(js_round(days as f64 / 7.0)));
    }
    format!("in {} months", js_num_str(js_round(days as f64 / 30.4)))
}

/// A date someone typed ("Friday", "30 Nov", "3 March 2027", "June 2028"), as a local ISO day.
pub fn parse_day(text: &str, user: &User, now: DateTime<Utc>) -> Option<String> {
    let t = js_re!(r"^(?:on|by|the|before|until)\s+", "i").replace(js_trim(text), "");
    let t = js_re!(r"\bthe\s+(?=\d)", "i").replace(&t, "");
    let d = parse_when(&t, &user.tz, now)?;
    let tz: Tz = user.tz.parse().ok()?;
    Some(d.with_timezone(&tz).format("%Y-%m-%d").to_string())
}
/// "the 1st", "3rd", "on the 15th of each month": a day of the month, or null.
pub fn day_of_month(text: &str) -> Option<u32> {
    let m = js_re!(r"^(?:on\s+)?(?:the\s+)?(\d{1,2})(?:st|nd|rd|th)?(?:\s+of\s+(?:each|every|the)\s+month)?(?:\s+(?:of\s+)?(?:each|every)\s+month)?$", "i").exec(js_trim(text))?;
    let n = js_number(m.str(1));
    if (1.0..=31.0).contains(&n) { Some(n as u32) } else { None }
}
fn days_in_month(d: NaiveDate) -> u32 {
    let first = d.with_day(1).unwrap_or(d);
    let next = first.checked_add_months(Months::new(1)).unwrap_or(first);
    (next - first).num_days() as u32
}
fn start_of_month(d: NaiveDate) -> NaiveDate {
    d.with_day(1).unwrap_or(d)
}
fn set_day(d: NaiveDate, day: u32) -> NaiveDate {
    d.with_day(day).unwrap_or(d)
}
/// The next date on day `d` of a month, from `fromIso` on (today counts).
pub fn next_monthly(d: u32, from_iso: &str) -> String {
    let from = dt(from_iso);
    let mut x = start_of_month(from);
    for _ in 0..3 {
        let cand = set_day(x, d.min(days_in_month(x)));
        if cand >= from {
            return iso_day(cand);
        }
        x = x.checked_add_months(Months::new(1)).unwrap_or(x);
    }
    iso_day(x)
}
/// Move a date on by one period, keeping a monthly anchor day where there is one.
pub fn add_period(iso: &str, period: &str, anchor: Option<i64>) -> String {
    let d = dt(iso);
    if period == "weekly" {
        return iso_day(d + Duration::weeks(1));
    }
    if period == "fortnightly" {
        return iso_day(d + Duration::weeks(2));
    }
    if period == "yearly" {
        return iso_day(d.checked_add_months(Months::new(12)).unwrap_or(d));
    }
    let n = start_of_month(d.checked_add_months(Months::new(1)).unwrap_or(d));
    let day = anchor.unwrap_or(d.day() as i64).min(days_in_month(n) as i64);
    iso_day(set_day(n, day.max(0) as u32))
}
pub fn period_of(word: Option<&str>) -> Option<&'static str> {
    let w = word?.to_lowercase();
    if js_re!(r"^(?:a |per |every )?(?:week|weekly|wk)$").test(&w) {
        return Some("weekly");
    }
    if js_re!(r"fortnight|biweekly|two weeks|2 weeks").test(&w) {
        return Some("fortnightly");
    }
    if js_re!(r"year|annual|yr|p\.?a").test(&w) {
        return Some("yearly");
    }
    if js_re!(r"month|mo\b|^mo$|pm").test(&w) {
        return Some("monthly");
    }
    None
}
/// A "when" that looks like a date: a number, a month, a weekday, next or tomorrow. Keeps "my patience expires soon" out.
pub const DATEISH: &str = "((?=.*?(?:\\d|\\b(?:jan|feb|mar|apr|may|jun|jul|aug|sep|sept|oct|nov|dec|next|tomorrow|today|tonight|mon|tue|tues|wed|thu|thur|thurs|fri|sat|sun|monday|tuesday|wednesday|thursday|friday|saturday|sunday|end of)))\\S.*)";
pub const PERIOD: &str = "(week|weekly|wk|fortnight|fortnightly|biweekly|month|monthly|mo|year|yearly|annually|annual|yr)";

/* ---------------- people and things by name ---------------- */

pub fn clean(s: &str) -> String {
    let t = js_re!(r"^(?:the|my|our|a|an)\s+", "i").replace(js_trim(s), "");
    let t = js_re!(r"[.?!,]+$").replace(&t, "");
    js_trim(&t).to_string()
}
/// The row whose name best matches what someone typed: exact, then starts-with, then contains.
pub fn by_name<'a, T>(rows: &'a [T], field: impl Fn(&T) -> &str, typed: &str) -> Option<&'a T> {
    let q = clean(typed).to_lowercase();
    if q.is_empty() {
        return None;
    }
    let n = |r: &T| field(r).to_lowercase();
    rows.iter()
        .find(|r| n(r) == q)
        .or_else(|| rows.iter().find(|r| {
            let x = n(r);
            x.starts_with(&q) || q.starts_with(&x)
        }))
        .or_else(|| rows.iter().find(|r| {
            let x = n(r);
            x.contains(&q) || q.contains(&x)
        }))
}
pub fn cap(s: &str) -> String {
    cap_first(s)
}
pub fn first_name(user: &User) -> String {
    match user.name.as_deref() {
        Some(n) if !n.is_empty() => n.split(' ').next().unwrap_or("").to_string(),
        _ => String::new(),
    }
}
pub fn list_words(xs: &[String]) -> String {
    if xs.len() <= 1 {
        return xs.join("");
    }
    format!("{} and {}", xs[..xs.len() - 1].join(", "), xs[xs.len() - 1])
}
pub fn plural(n: i64, one: &str) -> String {
    plural_m(n, one, &format!("{one}s"))
}
pub fn plural_m(n: i64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}
/// `xs[i]` in a template: "undefined" when there's no such item.
pub fn nth(xs: &[String], i: usize) -> &str {
    xs.get(i).map(String::as_str).unwrap_or("undefined")
}

/* ---------------- small port helpers (no TypeScript counterpart) ---------------- */

/// `args.k` as a string (None when absent or not a string).
pub fn arg_s<'a>(args: &'a Value, k: &str) -> Option<&'a str> {
    args.get(k).and_then(Value::as_str)
}
/// `args.k` as a number (None when absent).
pub fn arg_f(args: &Value, k: &str) -> Option<f64> {
    args.get(k).and_then(Value::as_f64)
}
/// `r!.id` from an `INSERT ... RETURNING id`.
pub fn returned_id(r: Option<Row>) -> Result<i64> {
    r.map(|r| r.int("id")).ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'id')"))
}
/// An `addCapability` card literal.
pub fn card(key: &str, name: &str, cues: &[&str], what: &str, say: &[&str], then: &str, limits: Option<&str>) -> crate::base::plugins::Card {
    crate::base::plugins::Card {
        key: key.into(),
        name: name.into(),
        cues: cues.iter().map(|s| s.to_string()).collect(),
        what: what.into(),
        say: say.iter().map(|s| s.to_string()).collect(),
        then: then.into(),
        limits: limits.map(str::to_string),
    }
}

/* ---------------- the daily sweep: one combined ping, only when time matters ---------------- */

/// "ious" | "subs" | "docs" | "rent" | "warranty" | "cooloff" | "debt" | "invoices" | "tax" | "circle" | "move"
pub type Feature = &'static str;
#[derive(Debug, Clone, PartialEq)]
pub struct PingItem { pub key: String, pub text: String, pub button: Option<Button> }
pub type Pinger = Arc<dyn Fn(Db, User, String, DateTime<Utc>) -> BoxFuture<'static, Result<Vec<PingItem>>> + Send + Sync>;
static PINGERS: LazyLock<RwLock<Vec<(Feature, Pinger)>>> = LazyLock::new(Default::default);
pub fn add_pinger<F, Fut>(f: Feature, func: F)
where
    F: Fn(Db, User, String, DateTime<Utc>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Vec<PingItem>>> + Send + 'static,
{
    let p: Pinger = Arc::new(move |a, b, c, d| Box::pin(func(a, b, c, d)));
    PINGERS.write().unwrap_or_else(|e| e.into_inner()).push((f, p));
}

#[derive(Debug, Clone, PartialEq)]
pub struct BriefItem { pub p: f64, pub text: String }
pub type Collector = Arc<dyn Fn(Db, User, String, DateTime<Utc>) -> BoxFuture<'static, Result<Vec<BriefItem>>> + Send + Sync>;
/// ("money" | "paperwork", collector)
static COLLECTORS: LazyLock<RwLock<Vec<(&'static str, Collector)>>> = LazyLock::new(Default::default);
pub fn add_brief<F, Fut>(section: &'static str, func: F)
where
    F: Fn(Db, User, String, DateTime<Utc>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Vec<BriefItem>>> + Send + 'static,
{
    let c: Collector = Arc::new(move |a, b, c, d| Box::pin(func(a, b, c, d)));
    COLLECTORS.write().unwrap_or_else(|e| e.into_inner()).push((section, c));
}

pub const STOP_LINE: &str = "Say \"stop money pings\" to keep these to your morning brief.";

/// Which features the person has quietened (pings only; the brief still carries them).
pub fn muted(user: &User) -> Vec<Value> {
    match user.pref("moneyQuiet") {
        Value::Array(a) => a.clone(),
        _ => Vec::new(),
    }
}
/// `muted(user).includes(f)`
pub fn is_muted(user: &User, f: &str) -> bool {
    muted(user).iter().any(|v| v.as_str() == Some(f))
}

pub async fn was_pinged(db: &Db, user: &User, key: &str) -> Result<bool> {
    Ok(db.one("SELECT 1 FROM money_pings WHERE user_id=$1 AND key=$2", params![user.id, key]).await?.is_some())
}
pub async fn mark_pinged(db: &Db, user: &User, keys: &[String]) -> Result<()> {
    for k in keys {
        db.query("INSERT INTO money_pings (user_id, key) VALUES ($1,$2) ON CONFLICT DO NOTHING", params![user.id, k]).await?;
    }
    Ok(())
}

/// The person's own daily money check, created the first time they keep something with a date.
pub async fn ensure_daily(db: &Db, user: &User) -> Result<()> {
    let j = db.one("SELECT id, tz FROM jobs WHERE user_id=$1 AND kind='money_daily' AND active LIMIT 1", params![user.id]).await?;
    let Some(j) = j else {
        schedule(db, NewJob { user_id: Some(user.id), kind: "money_daily".into(), cron: Some("41 9 * * *".into()), tz: Some(user.tz.clone()), ..Default::default() }).await?;
        return Ok(());
    };
    if j.str("tz").as_deref() != Some(user.tz.as_str()) {
        db.query("UPDATE jobs SET tz=$2 WHERE id=$1", params![j.int("id"), user.tz.as_str()]).await?;
    }
    Ok(())
}

/// Everything time-sensitive today, at most one line per feature, in one message. Returns what was sent, or null.
pub async fn money_sweep(deps: &SchedulerDeps, user: &User, now: DateTime<Utc>) -> Result<Option<String>> {
    let today = today_of(user, now);
    let off = muted(user);
    let off_has = |f: &str| off.iter().any(|v| v.as_str() == Some(f));
    if off_has("all") {
        return Ok(None);
    }
    struct Part { text: String, keys: Vec<String>, button: Option<Button> }
    let mut parts: Vec<Part> = Vec::new();
    let pingers: Vec<(Feature, Pinger)> = PINGERS.read().unwrap_or_else(|e| e.into_inner()).clone();
    for (f, func) in pingers {
        if off_has(f) {
            continue;
        }
        let items = match func(deps.db.clone(), user.clone(), today.clone(), now).await {
            Ok(v) => v,
            Err(e) => {
                warn!(err = %e, f, "money pinger failed");
                Vec::new()
            }
        };
        let day_key = format!("{f}:day:{today}");
        let mut fresh: Vec<PingItem> = Vec::new();
        for it in items {
            if !was_pinged(&deps.db, user, &it.key).await? && !was_pinged(&deps.db, user, &day_key).await? {
                fresh.push(it);
            }
        }
        if fresh.is_empty() {
            continue;
        }
        let mut keys: Vec<String> = fresh.iter().map(|x| x.key.clone()).collect();
        keys.push(day_key);
        parts.push(Part {
            text: fresh.iter().map(|x| x.text.as_str()).collect::<Vec<_>>().join(" "),
            keys,
            button: fresh.iter().find(|x| x.button.is_some()).and_then(|x| x.button.clone()),
        });
    }
    if parts.is_empty() {
        return Ok(None);
    }
    let body = if parts.len() == 1 {
        parts[0].text.clone()
    } else {
        format!("A few money things today:\n{}", parts.iter().map(|p| format!("- {}", p.text)).collect::<Vec<_>>().join("\n"))
    };
    let text = format!("{body}\n\n{STOP_LINE}");
    let buttons: Vec<Button> = parts.iter().filter_map(|p| p.button.clone()).take(3).collect();
    let ok = push(deps, user, "money", &text, PushOpts { buttons: if buttons.is_empty() { None } else { Some(buttons) }, now: Some(now), ..Default::default() }).await?;
    if !ok {
        return Ok(None);
    }
    let keys: Vec<String> = parts.into_iter().flat_map(|p| p.keys).collect();
    mark_pinged(&deps.db, user, &keys).await?;
    Ok(Some(text))
}

async fn section_lines(section: &'static str, db: Db, user: User, now: DateTime<Utc>) -> Result<Vec<String>> {
    let today = today_of(&user, now);
    let mut all: Vec<BriefItem> = Vec::new();
    let collectors: Vec<Collector> =
        COLLECTORS.read().unwrap_or_else(|e| e.into_inner()).iter().filter(|(s, _)| *s == section).map(|(_, c)| c.clone()).collect();
    for func in collectors {
        match func(db.clone(), user.clone(), today.clone(), now).await {
            Ok(v) => all.extend(v),
            Err(e) => warn!(err = %e, section, "money brief failed"),
        }
    }
    all.sort_by(|a, b| a.p.partial_cmp(&b.p).unwrap_or(std::cmp::Ordering::Equal));
    Ok(all.into_iter().take(2).map(|x| x.text).collect())
}

/* ---------------- buttons ---------------- */

pub type ButtonFn = Arc<dyn Fn(Ctx, Vec<String>) -> BoxFuture<'static, Result<ButtonReply>> + Send + Sync>;
static BUTTON_FNS: LazyLock<RwLock<Vec<(String, ButtonFn)>>> = LazyLock::new(Default::default);
/// A button "mn:<name>:..." comes to `fn` with the parts after the name.
pub fn add_money_button<F, Fut>(name: &str, func: F)
where
    F: Fn(Ctx, Vec<String>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<ButtonReply>> + Send + 'static,
{
    let b: ButtonFn = Arc::new(move |c, p| Box::pin(func(c, p)));
    let mut g = BUTTON_FNS.write().unwrap_or_else(|e| e.into_inner());
    match g.iter_mut().find(|(k, _)| k == name) {
        Some(slot) => slot.1 = b,
        None => g.push((name.to_string(), b)),
    }
}

/// Run an action from a button and say what happened, the same way a typed message would.
pub async fn run_from_button(ctx: &Ctx, action: &str, args: Value) -> Result<ButtonReply> {
    let d = propose(ctx, action, args).await?;
    render(ctx, d).await
}
pub async fn render(ctx: &Ctx, d: Decision) -> Result<ButtonReply> {
    Ok(match d {
        Decision::Ran { reply, undo_id, extra } => {
            let mut buttons = extra.and_then(|e| e.buttons).unwrap_or_default();
            if let Some(id) = undo_id.filter(|&i| i != 0) {
                buttons.push(Button::new("Undo", format!("undo:{id}")));
            }
            ButtonReply { text: reply, buttons: Some(buttons), ..Default::default() }
        }
        Decision::Pending { pending_id, echo } => ButtonReply {
            text: format!("{echo}\n\nGo ahead? This waits ten minutes for a yes."),
            buttons: Some(vec![Button::new("Yes, go ahead", format!("confirm:{pending_id}")), Button::new("No", format!("cancel:{pending_id}"))]),
            ..Default::default()
        },
        Decision::Ask { reply, thread } => {
            set_thread(&ctx.db, &ctx.user, Some(&thread)).await?;
            ButtonReply::text(reply)
        }
        Decision::Refused { reply } | Decision::Error { reply } => ButtonReply::text(reply),
    })
}

/* ---------------- a short model call, only where it earns its cost ---------------- */

pub async fn think(db: &Db, user: &User, instruction: &str, max: u32) -> Result<Option<String>> {
    if provider_name().is_none_or(str::is_empty) || over_budget(db, user.id).await? {
        return Ok(None);
    }
    let r = complete(
        CompleteOpts {
            system: "You are lifeline, a calm personal assistant. Plain sentences, no emoji, no em dashes. Information only: never legal, tax or financial advice.".into(),
            messages: vec![Msg::user(instruction)],
            max_tokens: Some(max),
            ..Default::default()
        },
        None,
    )
    .await;
    let Some(r) = r.filter(|r| !r.text.is_empty()) else { return Ok(None) };
    if let Err(e) = record_usage(db, user.id, r.usage.input, r.usage.output).await {
        warn!(err = %e, "money model call failed");
        return Ok(None);
    }
    Ok(Some(js_trim(&r.text).to_string()))
}

pub async fn set_prefs(ctx: &mut Ctx, patch: Map<String, Value>) -> Result<()> {
    ctx.db.query("UPDATE users SET prefs = prefs || $2::jsonb WHERE id=$1", params![ctx.user.id, P::json(&patch)]).await?;
    for (k, v) in patch {
        ctx.user.prefs.insert(k, v);
    }
    Ok(())
}

/* ---------------- the off switch, in words ---------------- */

fn feature_words() -> [(&'static JsRegex, &'static str); 10] {
    [
        (js_re!(r"^(?:money|paperwork|money and paperwork)$"), "all"),
        (js_re!(r"^(?:subscriptions?|renewals?|subs?)$"), "subs"),
        (js_re!(r"^(?:documents?|docs?|expiry|expiries|passport|visa|id)$"), "docs"),
        (js_re!(r"^(?:rent|mortgage|home payments?)$"), "rent"),
        (js_re!(r"^(?:warranty|warranties|returns?|return windows?)$"), "warranty"),
        (js_re!(r"^(?:invoices?|invoice chasing)$"), "invoices"),
        (js_re!(r"^(?:tax|taxes|tax deadline)$"), "tax"),
        (js_re!(r"^(?:savings circle|circle|ajo|esusu|tontine|chama|tanda|susu|hui|rosca)$"), "circle"),
        (js_re!(r"^(?:cool[- ]?off|wishlist|impulse)$"), "cooloff"),
        (js_re!(r"^(?:ious?|debts? owed)$"), "ious"),
    ]
}
fn feature_say(f: &str) -> &'static str {
    match f {
        "all" => "money and paperwork",
        "subs" => "subscription",
        "docs" => "document",
        "rent" => "rent",
        "warranty" => "warranty and return",
        "invoices" => "invoice",
        "tax" => "tax",
        "circle" => "savings circle",
        "cooloff" => "cool-off",
        "ious" => "IOU",
        _ => "undefined",
    }
}

fn quiet() -> Action {
    Action::new("money.quiet", 1, r#"Turn money and paperwork pings off or back on, for everything ('feature' all) or one of: subs, docs, rent, warranty, invoices, tax, circle, cooloff, ious. Off means it waits for the morning brief instead of pinging."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"feature":{"type":"string"},"on":{"type":"boolean"}},"required":["on"]}"#)
        .run(|args, mut ctx| async move {
            let w = js_trim(&args["feature"].as_str().unwrap_or("money").to_lowercase()).to_string();
            let f = feature_words().iter().find(|(r, _)| r.test(&w)).map(|(_, f)| *f).unwrap_or("all");
            let prev = muted(&ctx.user);
            let on = args["on"].as_bool().unwrap_or(false);
            let next: Vec<Value> = if on {
                if f == "all" { Vec::new() } else { prev.iter().filter(|x| x.as_str() != Some(f)).cloned().collect() }
            } else {
                let mut out: Vec<Value> = Vec::new();
                for x in prev.iter().cloned().chain(std::iter::once(json!(f))) {
                    if !(x.is_string() && out.contains(&x)) {
                        out.push(x);
                    }
                }
                out
            };
            set_prefs(&mut ctx, obj! { "moneyQuiet" => next }).await?;
            let label = feature_say(f);
            let undo = json!({ "prev": prev });
            Ok(if on {
                ActionResult::reply(format!("{} pings are back on. I still only ping when a date is close, once a day at most.", cap(label))).with_undo(undo)
            } else {
                ActionResult::reply(format!(
                    "No more {label} pings. They'll wait for your morning brief instead. Say \"{} pings on\" to bring them back.",
                    if label == "money and paperwork" { "money" } else { label }
                ))
                .with_undo(undo)
            })
        })
        .undo(|p, mut ctx| async move {
            set_prefs(&mut ctx, obj! { "moneyQuiet" => p.get("prev").cloned().unwrap_or(Value::Null) }).await?;
            Ok("Back how it was.".to_string())
        })
}

const FW: &str = "(money|paperwork|money and paperwork|subscriptions?|subscription|renewals?|documents?|document|docs?|expiry|passport|visa|rent|mortgage|warranty|warranties|returns?|invoices?|invoice|tax|taxes|savings circle|circle|ajo|esusu|tontine|chama|tanda|susu|cool[- ]?off|wishlist|ious?)";

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    add_schema("CREATE TABLE IF NOT EXISTS money_pings (user_id INT NOT NULL REFERENCES users(id), key TEXT NOT NULL, at TIMESTAMPTZ DEFAULT now(), PRIMARY KEY (user_id, key))");

    on_job("money_daily", |job, deps| async move {
        let Some(user) = deps.get_user(job.user_id.unwrap_or_default()).await else { return Ok(()) };
        if job.tz.as_deref() != Some(user.tz.as_str()) {
            deps.db.query("UPDATE jobs SET tz=$2 WHERE id=$1", params![job.id, user.tz.as_str()]).await?;
        }
        money_sweep(&deps, &user, Utc::now()).await?;
        Ok(())
    });

    add_brief_section("money_paperwork", 15.0, |db, user, now, _o| section_lines("paperwork", db, user, now));
    add_brief_section("money_money", 25.0, |db, user, now, _o| section_lines("money", db, user, now));

    add_buttons("mn", |db, user, data, now| async move {
        let mut it = data.split(':').map(str::to_string);
        it.next();
        let name = it.next().unwrap_or_default();
        let parts: Vec<String> = it.collect();
        let func = BUTTON_FNS.read().unwrap_or_else(|e| e.into_inner()).iter().find(|(k, _)| *k == name).map(|(_, f)| f.clone());
        let Some(func) = func else { return Ok(ButtonReply::text("That button doesn't do anything any more.")) };
        let ctx = Ctx::new(db, user, now).with_source(format!("[button {data}]"));
        func(ctx, parts).await
    });

    crate::policy::registry::register(vec![quiet()]);
    add_rules(vec![
        rule(re(&format!("(?:stop|no more|mute|pause|turn off|quiet)(?: the| my)? {FW} (?:pings|reminders|nudges|alerts|check-?ins|notifications)")), |m| {
            Some(Intent::new("money.quiet", obj! { "feature" => m.s(1), "on" => false }))
        }),
        rule(
            re(&format!("(?:turn on|resume|unmute|start)(?: the| my)? {FW} (?:pings|reminders|nudges|alerts|check-?ins|notifications)|{FW} (?:pings|reminders|nudges|alerts) (?:back )?on")),
            |m| Some(Intent::new("money.quiet", obj! { "feature" => m.s(1).or(m.s(2)), "on" => true })),
        ),
    ]);
    add_examples("money.quiet", &["stop money pings", "stop the subscription reminders", "no more rent reminders", "money pings on"]);
    add_cues("money", &["money pings", "stop money", "paperwork pings", "money reminders"]);
}
