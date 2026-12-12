//! Port of `lifeline-ts/src/modules/features/home/util.ts` (135 lines of TypeScript).
//!
//! Shared bits for the home area: per-person settings under prefs.home, a small cache table,
//! one-ping-per-feature-per-day, a fetch that never throws, and plain-word helpers.
//! Also the few luxon operations the home files use (zones, start/end of day, calendar math, formats).

use crate::base::geo::{find_city, Place};
use crate::base::scheduler::{push, PushOpts, SchedulerDeps};
use crate::prelude::*;
use chrono::{LocalResult, Months, NaiveDateTime};
use std::future::Future;
use std::sync::LazyLock;

pub type HomePrefs = Map<String, Value>;

/// `homePrefs(u)`: prefs.home when it's an object, else `{}`.
pub fn home_prefs(u: &User) -> HomePrefs {
    match u.prefs.get("home") {
        Some(Value::Object(m)) => m.clone(),
        _ => Map::new(),
    }
}

/// Merge `patch` into prefs.home, in the database and on the user object in hand.
pub async fn set_home(db: &Db, user: &mut User, patch: Map<String, Value>) -> Result<()> {
    let mut next = home_prefs(user);
    for (k, v) in &patch {
        next.insert(k.clone(), v.clone());
    }
    db.query(
        "UPDATE users SET prefs = jsonb_set(prefs, '{home}', COALESCE(prefs->'home', '{}'::jsonb) || $2::jsonb) WHERE id=$1",
        params![user.id, P::json(&patch)],
    )
    .await?;
    user.prefs.insert("home".into(), Value::Object(next));
    Ok(())
}

/// Top-level prefs (country, for one): merged, never overwritten wholesale.
pub async fn set_prefs(db: &Db, user: &mut User, patch: Map<String, Value>) -> Result<()> {
    db.query("UPDATE users SET prefs = prefs || $2::jsonb WHERE id=$1", params![user.id, P::json(&patch)]).await?;
    for (k, v) in patch {
        user.prefs.insert(k, v);
    }
    Ok(())
}

// ---------------------------------------------------------------- luxon, the parts used here

/// A zone by IANA name (UTC when the name isn't one).
pub fn zone(tz: &str) -> Tz {
    tz.parse().unwrap_or(Tz::UTC)
}

/// `local(d, tz)`: the instant on the person's clock.
pub fn local(d: DateTime<Utc>, tz: &str) -> DateTime<Tz> {
    d.with_timezone(&zone(tz))
}

/// A wall-clock time in a zone, resolved the way luxon does: an hour skipped by a clock change moves forward,
/// an hour that happens twice takes the earlier one.
pub fn resolve(tz: Tz, naive: NaiveDateTime) -> DateTime<Tz> {
    match tz.from_local_datetime(&naive) {
        LocalResult::Single(d) => d,
        LocalResult::Ambiguous(a, _) => a,
        LocalResult::None => {
            let later = naive + Duration::hours(1);
            match tz.from_local_datetime(&later) {
                LocalResult::Single(d) | LocalResult::Ambiguous(d, _) => d,
                LocalResult::None => tz.from_utc_datetime(&naive),
            }
        }
    }
}

/// `d.startOf("day")`.
pub fn start_of_day(d: &DateTime<Tz>) -> DateTime<Tz> {
    resolve(d.timezone(), d.date_naive().and_hms_opt(0, 0, 0).unwrap_or_default())
}

/// `d.endOf("day")`: 23:59:59.999 on the same day.
pub fn end_of_day(d: &DateTime<Tz>) -> DateTime<Tz> {
    resolve(d.timezone(), d.date_naive().and_hms_milli_opt(23, 59, 59, 999).unwrap_or_default())
}

/// `d.startOf("month")`.
pub fn start_of_month(d: &DateTime<Tz>) -> DateTime<Tz> {
    let first = d.date_naive().with_day(1).unwrap_or(d.date_naive());
    resolve(d.timezone(), first.and_hms_opt(0, 0, 0).unwrap_or_default())
}

/// `d.plus({ days: n })`: calendar days, the wall clock kept.
pub fn plus_days(d: &DateTime<Tz>, n: i64) -> DateTime<Tz> {
    resolve(d.timezone(), d.naive_local() + Duration::days(n))
}

/// `d.plus({ months: n })`: the day clamped to the end of a shorter month, the wall clock kept.
pub fn plus_months(d: &DateTime<Tz>, n: i64) -> DateTime<Tz> {
    let naive = d.naive_local();
    let moved = if n >= 0 {
        naive.checked_add_months(Months::new(n as u32))
    } else {
        naive.checked_sub_months(Months::new((-n) as u32))
    };
    resolve(d.timezone(), moved.unwrap_or(naive))
}

/// `d.toISODate()`.
pub fn iso_date(d: &DateTime<Tz>) -> String {
    d.format("%Y-%m-%d").to_string()
}

/// `d.toFormat(luxon)` for the tokens the home files use, written as chrono's: HH:mm is `%H:%M`, ccc `%a`,
/// cccc `%A`, d `%-d`, dd `%d`, LLL `%b`, LLLL `%B`, MM `%m`, yyyy `%Y`. Luxon's English names match chrono's.
pub fn fmt_l(d: &DateTime<Tz>, chrono_fmt: &str) -> String {
    d.format(chrono_fmt).to_string()
}

/// Whole days between two local calendar days, `Math.round(a.startOf("day").diff(b.startOf("day"), "days").days)`.
pub fn day_diff(a: &DateTime<Tz>, b: &DateTime<Tz>) -> i64 {
    (a.date_naive() - b.date_naive()).num_days()
}

// ---------------------------------------------------------------- JS values

/// `String(v)` for a JSON value (`null` is "null", numbers as JS prints them).
pub fn js_string(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.as_f64().map(js_num_str).unwrap_or_else(|| n.to_string()),
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(|x| if x.is_null() { String::new() } else { js_string(x) }).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".into(),
    }
}

/// `Number(v)` for a JSON value.
pub fn js_to_number(v: &Value) -> f64 {
    match v {
        Value::Null => 0.0,
        Value::Bool(b) => if *b { 1.0 } else { 0.0 },
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(s) => js_number(s),
        Value::Array(a) if a.is_empty() => 0.0,
        Value::Array(a) if a.len() == 1 => js_number(&js_string(&a[0])),
        _ => f64::NAN,
    }
}

/// A row's column as a template literal prints it: NULL is "null".
pub fn tpl(row: &Row, col: &str) -> String {
    row.str(col).unwrap_or_else(|| "null".into())
}

/// `encodeURIComponent(s)`.
pub fn encode_uri_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `s.normalize("NFKD").replace(/[̀-ͯ]/g, "")`: accents off.
pub fn strip_marks(s: &str) -> String {
    icu_normalizer::DecomposingNormalizerBorrowed::new_nfkd()
        .normalize(s)
        .chars()
        .filter(|c| !('\u{0300}'..='\u{036f}').contains(c))
        .collect()
}

// ---------------------------------------------------------------- fetch and cache

/// What `getJson` gives back: the status and the parsed body (null when it isn't JSON).
#[derive(Debug, Clone)]
pub struct Got {
    pub status: u16,
    pub data: Value,
}

/// A fetch that never throws: None when the service can't be reached. `ms` is the whole request's timeout.
pub async fn get_json(url: &str, headers: &[(&str, &str)], ms: u64) -> Option<Got> {
    let mut req = crate::base::http::client().get(url).timeout(std::time::Duration::from_millis(ms));
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let r = req.send().await.ok()?;
    let status = r.status().as_u16();
    let text = r.text().await.ok()?;
    let data = if text.is_empty() { Value::Null } else { serde_json::from_str(&text).unwrap_or(Value::Null) };
    Some(Got { status, data })
}

/// Read a cached value younger than `max_age_ms`, or None.
pub async fn cache_get(db: &Db, key: &str, max_age_ms: i64, now: DateTime<Utc>) -> Result<Option<Value>> {
    let Some(row) = db.one("SELECT value, fetched_at FROM home_cache WHERE key=$1", params![key]).await? else { return Ok(None) };
    let fetched = row.time("fetched_at").map(|t| t.timestamp_millis() as f64).unwrap_or(f64::NAN);
    if now.timestamp_millis() as f64 - fetched > max_age_ms as f64 {
        return Ok(None);
    }
    let v = row.json("value");
    Ok(if v.is_null() { None } else { Some(v) })
}

pub async fn cache_put(db: &Db, key: &str, value: &Value, now: DateTime<Utc>) -> Result<()> {
    db.query(
        "INSERT INTO home_cache (key, value, fetched_at) VALUES ($1,$2,$3) ON CONFLICT (key) DO UPDATE SET value=EXCLUDED.value, fetched_at=EXCLUDED.fetched_at",
        params![key, P::json(value), now],
    )
    .await?;
    Ok(())
}

/// Cached, or fetched and kept. A failed fetch returns the stale value if there is one.
pub async fn cached<F, Fut>(db: &Db, key: &str, max_age_ms: i64, fetcher: F, now: DateTime<Utc>) -> Result<Option<Value>>
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Option<Value>>,
{
    if let Some(hit) = cache_get(db, key, max_age_ms, now).await? {
        return Ok(Some(hit));
    }
    match fetcher().await {
        Some(fresh) if !fresh.is_null() => {
            cache_put(db, key, &fresh, now).await?;
            Ok(Some(fresh))
        }
        _ => cache_get(db, key, 9_007_199_254_740_991, now).await,
    }
}

/// `pingOnce` options.
#[derive(Debug, Clone, Default)]
pub struct PingOpts {
    pub buttons: Option<Vec<Button>>,
    pub max: Option<i64>,
    pub now: Option<DateTime<Utc>>,
}

/// The calm rule in one place: at most `max` pings a day for this feature, through push()
/// (quiet hours, the daily cap, calm mode and quiet days all apply).
pub async fn ping_once(deps: &SchedulerDeps, user: &User, feature: &str, text: &str, opts: PingOpts) -> Result<bool> {
    let now = opts.now.unwrap_or_else(Utc::now);
    let day = crate::base::time::local_day(now, &user.tz);
    let n = deps
        .db
        .one("SELECT count(*)::text AS n FROM home_pings WHERE user_id=$1 AND feature=$2 AND day=$3", params![user.id, feature, day.clone()])
        .await?;
    if n.map(|r| r.num("n")).unwrap_or(0.0) >= opts.max.unwrap_or(1) as f64 {
        return Ok(false);
    }
    let ok = push(deps, user, &format!("home_{feature}"), text, PushOpts { exempt: false, buttons: opts.buttons, now: Some(now) }).await?;
    if ok {
        deps.db
            .query("INSERT INTO home_pings (user_id, feature, day, at) VALUES ($1,$2,$3,$4)", params![user.id, feature, day, now])
            .await?;
    }
    Ok(ok)
}

/// A saved place read back from prefs.home.place.
pub fn place_of(v: &Value) -> Option<Place> {
    if !truthy(v) {
        return None;
    }
    serde_json::from_value(v.clone()).ok()
}

/// Where the person is, for prayer times and sunsets: their saved city, looked up once.
pub async fn home_place(db: &Db, user: &mut User, city: Option<&str>) -> Result<Option<Place>> {
    let hp = home_prefs(user);
    let saved_v = hp.get("place").cloned().unwrap_or(Value::Null);
    let saved = place_of(&saved_v);
    let saved_from = saved_v.get("from").and_then(Value::as_str).map(str::to_string);
    let own = match user.prefs.get("city") {
        Some(Value::String(s)) => js_trim(s).to_string(),
        _ => String::new(),
    };
    let said = js_trim(city.unwrap_or("")).to_string();
    let want = if !said.is_empty() {
        said
    } else if !own.is_empty() && (saved.is_none() || saved_from.as_deref() != Some(own.to_lowercase().as_str())) {
        own
    } else {
        String::new()
    };
    if want.is_empty() {
        return Ok(saved);
    }
    if saved.is_some() && saved_from.as_deref() == Some(want.to_lowercase().as_str()) {
        return Ok(saved);
    }
    let Some(p) = find_city(&want).await else {
        return Ok(if city.is_some_and(|c| !c.is_empty()) { None } else { saved });
    };
    let mut place = match serde_json::to_value(&p)? {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    place.insert("from".into(), Value::String(want.to_lowercase()));
    set_home(db, user, obj! { "place" => place }).await?;
    Ok(Some(p))
}

// ---------------------------------------------------------------- money in words

/// `Intl.supportedValuesOf("currency")`, as Node 24's ICU lists it.
const CURRENCIES: [&str; 162] = [
    "AED", "AFN", "ALL", "AMD", "ANG", "AOA", "ARS", "AUD", "AWG", "AZN", "BAM", "BBD", "BDT", "BGN", "BHD", "BIF", "BMD", "BND", "BOB", "BRL",
    "BSD", "BTN", "BWP", "BYN", "BZD", "CAD", "CDF", "CHF", "CLP", "CNY", "COP", "CRC", "CUC", "CUP", "CVE", "CZK", "DJF", "DKK", "DOP", "DZD",
    "EGP", "ERN", "ETB", "EUR", "FJD", "FKP", "GBP", "GEL", "GHS", "GIP", "GMD", "GNF", "GTQ", "GYD", "HKD", "HNL", "HRK", "HTG", "HUF", "IDR",
    "ILS", "INR", "IQD", "IRR", "ISK", "JMD", "JOD", "JPY", "KES", "KGS", "KHR", "KMF", "KPW", "KRW", "KWD", "KYD", "KZT", "LAK", "LBP", "LKR",
    "LRD", "LSL", "LYD", "MAD", "MDL", "MGA", "MKD", "MMK", "MNT", "MOP", "MRU", "MUR", "MVR", "MWK", "MXN", "MYR", "MZN", "NAD", "NGN", "NIO",
    "NOK", "NPR", "NZD", "OMR", "PAB", "PEN", "PGK", "PHP", "PKR", "PLN", "PYG", "QAR", "RON", "RSD", "RUB", "RWF", "SAR", "SBD", "SCR", "SDG",
    "SEK", "SGD", "SHP", "SLE", "SLL", "SOS", "SRD", "SSP", "STN", "SVC", "SYP", "SZL", "THB", "TJS", "TMT", "TND", "TOP", "TRY", "TTD", "TWD",
    "TZS", "UAH", "UGX", "USD", "UYU", "UZS", "VES", "VND", "VUV", "WST", "XAF", "XCD", "XCG", "XDR", "XOF", "XPF", "XSU", "YER", "ZAR", "ZMW",
    "ZWG", "ZWL",
];
static ISO: LazyLock<std::collections::HashSet<&'static str>> = LazyLock::new(|| CURRENCIES.iter().copied().collect());

/// A cost: amount and ISO currency.
#[derive(Debug, Clone, PartialEq)]
pub struct Cost {
    pub amount: f64,
    pub currency: String,
}

/// "for 15000", "₦15,000", "15k", "for 20 euros": a cost in the person's own currency unless they named one.
pub fn parse_cost(text: &str, user: &User) -> Option<Cost> {
    let unit = js_re!(r"^(?:kg|kgs|kwh|units?|litres?|liters?|l|hrs?|hours?|days?|jerrycans?|drums?)$", "i");
    let mut cands = js_re!(r"(?:\bfor|\bcost|\bpaid|,)\s*([₦$£€]|ksh|kes|ngn|usd|gbp|eur|xaf|xof|ghs|zar|cfa)?\s*(\d[\d,]*(?:\.\d+)?)\s*(k\b)?\s*(naira|dollars?|pounds?|euros?|cedis?|shillings?|rand|cfa|francs?|[a-z]{1,8}\b)?", "gi").match_all(text);
    cands.extend(js_re!(r"([₦$£€])\s*(\d[\d,]*(?:\.\d+)?)\s*(k\b)?()", "g").match_all(text));
    cands.extend(js_re!(r"()(\d[\d,]*(?:\.\d+)?)\s*(k\b)?\s*(naira|dollars?|pounds?|euros?|cedis?|shillings?|rand|cfa|francs?|ngn|usd|gbp|eur|xaf|xof|ghs|kes|zar)\b", "gi").match_all(text));
    let m = cands.into_iter().find(|x| !unit.test(x.str(4)))?;
    let mut amount = js_number(&js_re!(r",", "g").replace(m.str(2), ""));
    if !amount.is_finite() || amount <= 0.0 {
        return None;
    }
    if m.get(3).is_some_and(|s| !s.is_empty()) {
        amount *= 1000.0;
    }
    let sym = m.str(1).to_lowercase();
    let word = m.str(4).to_lowercase();
    let by = |k: &str| -> Option<&'static str> {
        Some(match k {
            "₦" => "NGN", "$" => "USD", "£" => "GBP", "€" => "EUR", "ksh" => "KES", "cfa" => "XAF", "r" => "ZAR", "naira" => "NGN",
            "dollar" => "USD", "dollars" => "USD", "pound" => "GBP", "pounds" => "GBP", "euro" => "EUR", "euros" => "EUR", "cedi" => "GHS",
            "cedis" => "GHS", "shilling" => "KES", "shillings" => "KES", "rand" => "ZAR", "franc" => "XAF", "francs" => "XAF",
            _ => return None,
        })
    };
    let mut currency = match by(&sym) {
        Some(c) => c.to_string(),
        None if !sym.is_empty() => sym.to_uppercase(),
        None => String::new(),
    };
    if currency.is_empty() && !word.is_empty() {
        currency = match by(&word) {
            Some(c) => c.to_string(),
            None if js_re!(r"^[a-z]{3}$").test(&word) && ISO.contains(word.to_uppercase().as_str()) => word.to_uppercase(),
            None => String::new(),
        };
    }
    if currency == "CFA" {
        currency = "XAF".into();
    }
    Some(Cost { amount, currency: if currency.is_empty() { crate::base::money::user_currency(user) } else { currency } })
}

// ---------------------------------------------------------------- words

/// `cap(s)`.
pub fn cap(s: &str) -> String {
    cap_first(s)
}

/// `n.toLocaleString("en-GB")`: grouped thousands, at most three decimals (halves away from zero).
pub fn locale_num(n: f64) -> String {
    if n.is_nan() {
        return "NaN".into();
    }
    if n.is_infinite() {
        return if n > 0.0 { "∞".into() } else { "-∞".into() };
    }
    let neg = n.is_sign_negative();
    let s = format!("{}", n.abs());
    let (ip, fp) = s.split_once('.').unwrap_or((&s, ""));
    let mut digits: Vec<u8> = ip.bytes().map(|b| b - b'0').collect();
    let mut frac: Vec<u8> = fp.bytes().map(|b| b - b'0').collect();
    if frac.len() > 3 {
        let up = frac[3] >= 5;
        frac.truncate(3);
        if up {
            let mut carry = true;
            for d in frac.iter_mut().rev() {
                if *d == 9 {
                    *d = 0;
                } else {
                    *d += 1;
                    carry = false;
                    break;
                }
            }
            if carry {
                let mut i = digits.len();
                loop {
                    if i == 0 {
                        digits.insert(0, 1);
                        break;
                    }
                    i -= 1;
                    if digits[i] == 9 {
                        digits[i] = 0;
                    } else {
                        digits[i] += 1;
                        break;
                    }
                }
            }
        }
    }
    while frac.last() == Some(&0) {
        frac.pop();
    }
    let int: String = digits.iter().map(|d| (d + b'0') as char).collect();
    let mut grouped = String::new();
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(c);
    }
    let frac: String = frac.iter().map(|d| (d + b'0') as char).collect();
    let body = if frac.is_empty() { grouped } else { format!("{grouped}.{frac}") };
    if neg { format!("-{body}") } else { body }
}

/// `plural(n, one, many = one + "s")`.
pub fn plural(n: f64, one: &str) -> String {
    plural_as(n, one, &format!("{one}s"))
}

pub fn plural_as(n: f64, one: &str, many: &str) -> String {
    format!("{} {}", locale_num(n), if n == 1.0 { one } else { many })
}

/// "Arsenal, Chelsea and Spurs".
pub fn and_list<S: AsRef<str>>(xs: &[S]) -> String {
    match xs.len() {
        0 => String::new(),
        1 => xs[0].as_ref().to_string(),
        n => format!("{} and {}", xs[..n - 1].iter().map(|s| s.as_ref()).collect::<Vec<_>>().join(", "), xs[n - 1].as_ref()),
    }
}

/// "today", "tomorrow", "Friday", "Fri 6 Nov": a day the way people say it.
pub fn day_word(d: &DateTime<Tz>, now: &DateTime<Tz>) -> String {
    let days = day_diff(d, now);
    if days == 0 {
        return "today".into();
    }
    if days == 1 {
        return "tomorrow".into();
    }
    if days == -1 {
        return "yesterday".into();
    }
    if days > 1 && days < 7 {
        return fmt_l(d, "%A");
    }
    fmt_l(d, "%a %-d %b")
}

/// Every user who has rows in a table, with their full record.
pub async fn users_in(db: &Db, sql: &str, params: Vec<P>) -> Result<Vec<User>> {
    Ok(db.query(&format!("SELECT * FROM users WHERE id IN ({sql})"), params).await?.iter().map(User::from_row).collect())
}

/// `addSchema(sql)`, one statement at a time: the same statements apply_schemas would run, in the same order
/// (the parity fixture lists the TypeScript schemas statement by statement).
pub fn add_schemas(sql: &str) {
    for stmt in js_re!(r";\s*\n").split(sql) {
        let stmt = js_trim(&stmt);
        if !stmt.is_empty() {
            crate::base::plugins::add_schema(stmt);
        }
    }
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    add_schemas(
        "CREATE TABLE IF NOT EXISTS home_cache (key TEXT PRIMARY KEY, value JSONB, fetched_at TIMESTAMPTZ NOT NULL DEFAULT now());
CREATE TABLE IF NOT EXISTS home_pings (user_id INT NOT NULL REFERENCES users(id), feature TEXT NOT NULL, day TEXT NOT NULL, at TIMESTAMPTZ NOT NULL DEFAULT now());
CREATE INDEX IF NOT EXISTS home_pings_day ON home_pings(user_id, feature, day)",
    );
}
