//! Port of `lifeline-ts/src/core/time.ts` (142 lines of TypeScript).
//! chrono-node is `crate::base::chrono_nl`; luxon's `DateTime` (zone math, `set`, `plus`, `startOf`, `toFormat`) is
//! mirrored below with chrono-tz offsets and luxon's own offset-guessing (`fixOffset`), so DST gaps and overlaps
//! resolve the way luxon resolves them.

use crate::base::chrono_nl::{self, jsdate as jd, Component, ParsedComponents, ParsingOption, ParsingReference};
use crate::prelude::*;
use chrono::Offset;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Range { pub start: DateTime<Utc>, pub end: Option<DateTime<Utc>> }
#[derive(Debug, Clone, PartialEq)]
pub struct MoneyAmount { pub amount: f64, pub currency: String }

// ---------------------------------------------------------------- a luxon DateTime, enough of it

/// luxon's zone: an IANA zone or a fixed offset (`"utc"`, `"UTC+3"`).
#[derive(Debug, Clone, Copy)]
enum Zone {
    Iana(Tz),
    Fixed(f64),
}

impl Zone {
    /// luxon's `normalizeZone(input)`. An unknown zone name reads as UTC.
    fn parse(name: &str) -> Zone {
        let lowered = name.to_lowercase();
        if lowered == "utc" || lowered == "gmt" {
            return Zone::Fixed(0.0);
        }
        if let Some(m) = js_re!(r"^utc(?:([+-]\d{1,2})(?::(\d{2}))?)?$", "i").exec(&lowered) {
            let h = parse_int(m.str(1));
            let mi = if m.get(2).is_some() { parse_int(m.str(2)) } else { 0.0 };
            let h = if h.is_nan() { 0.0 } else { h };
            let sign_negative = m.str(1).starts_with('-');
            return Zone::Fixed(h * 60.0 + if sign_negative { -mi } else { mi });
        }
        // Intl resolves zone names case-insensitively, and so does luxon's IANAZone
        name.parse::<Tz>()
            .ok()
            .or_else(|| chrono_tz::TZ_VARIANTS.iter().copied().find(|tz| tz.name().eq_ignore_ascii_case(name)))
            .map(Zone::Iana)
            .unwrap_or(Zone::Fixed(0.0))
    }
    /// `zone.offset(ts)`: minutes east of UTC at that instant.
    fn offset(&self, ts: f64) -> f64 {
        match self {
            Zone::Fixed(o) => *o,
            Zone::Iana(tz) => {
                let Some(utc) = DateTime::<Utc>::from_timestamp_millis(ts as i64) else { return 0.0 };
                tz.offset_from_utc_datetime(&utc.naive_utc()).fix().local_minus_utc() as f64 / 60.0
            }
        }
    }
}

/// luxon's `objToLocalTS(obj)`: the wall-clock fields as if they were UTC.
fn obj_to_local_ts(y: f64, mo: f64, d: f64, h: f64, mi: f64, s: f64, ms: f64) -> f64 {
    let mut t = jd::local(y, mo - 1.0, d, h, mi, s, ms);
    // for legacy reasons, years between 0 and 99 are interpreted as 19XX; revert that
    if (0.0..100.0).contains(&y) {
        let within = t.rem_euclid(86_400_000.0);
        t = jd::time_clip(jd::make_date(jd::make_day(y, mo - 1.0, d), within));
    }
    t
}

/// luxon's `fixOffset(localTS, o, tz)`: settle on the offset that gives this wall time (holes move forward).
fn fix_offset(local_ts: f64, o: f64, zone: Zone) -> (f64, f64) {
    let mut utc_guess = local_ts - o * 60_000.0;
    let o2 = zone.offset(utc_guess);
    if o == o2 {
        return (utc_guess, o);
    }
    utc_guess -= (o2 - o) * 60_000.0;
    let o3 = zone.offset(utc_guess);
    if o2 == o3 {
        return (utc_guess, o2);
    }
    (local_ts - o2.min(o3) * 60_000.0, o2.max(o3))
}

/// luxon's `daysInMonth(year, month)`.
fn days_in_month(year: f64, month: f64) -> f64 {
    let mod_month = (month - 1.0).rem_euclid(12.0) + 1.0;
    let mod_year = year + (month - mod_month) / 12.0;
    if mod_month == 2.0 {
        let leap = mod_year % 4.0 == 0.0 && (mod_year % 100.0 != 0.0 || mod_year % 400.0 == 0.0);
        if leap { 29.0 } else { 28.0 }
    } else {
        [31.0, 0.0, 31.0, 30.0, 31.0, 30.0, 31.0, 31.0, 30.0, 31.0, 30.0, 31.0][(mod_month - 1.0) as usize]
    }
}

/// A luxon `DateTime`: an instant, its zone and the offset in force.
#[derive(Debug, Clone, Copy)]
struct Lx {
    ts: f64,
    o: f64,
    zone: Zone,
}

/// Local calendar fields of a DateTime.
struct Cal {
    year: f64,
    month: f64,
    day: f64,
    hour: f64,
    minute: f64,
    second: f64,
    millisecond: f64,
    weekday: f64,
}

impl Lx {
    /// `DateTime.fromJSDate(d).setZone(tz)`.
    fn at(d: DateTime<Utc>, zone: Zone) -> Lx {
        let ts = d.timestamp_millis() as f64;
        Lx { ts, o: zone.offset(ts), zone }
    }
    fn c(&self) -> Cal {
        let l = self.ts + self.o * 60_000.0;
        Cal {
            year: jd::year(l),
            month: jd::month(l) + 1.0,
            day: jd::date(l),
            hour: jd::hours(l),
            minute: jd::minutes(l),
            second: jd::seconds(l),
            millisecond: jd::milliseconds(l),
            weekday: jd::day(l),
        }
    }
    /// `dt.set({ hour, minute, second, millisecond })`.
    fn set_time(&self, h: f64, mi: f64, s: f64, ms: f64) -> Lx {
        let c = self.c();
        // the day wasn't set: keep it within the month
        let day = days_in_month(c.year, c.month).min(c.day);
        let (ts, o) = fix_offset(obj_to_local_ts(c.year, c.month, day, h, mi, s, ms), self.o, self.zone);
        Lx { ts, o, zone: self.zone }
    }
    /// `dt.startOf("day")`.
    fn start_of_day(&self) -> Lx {
        self.set_time(0.0, 0.0, 0.0, 0.0)
    }
    /// `dt.plus({ days, months })` (luxon's `adjustTime` for whole calendar units).
    fn plus(&self, months: f64, days: f64) -> Lx {
        let c = self.c();
        let year = c.year;
        let month = c.month + months;
        let day = c.day.min(days_in_month(year, month)) + days;
        let local = obj_to_local_ts(year, month, day, c.hour, c.minute, c.second, c.millisecond);
        let (ts, o) = fix_offset(local, self.o, self.zone);
        Lx { ts, o, zone: self.zone }
    }
    fn to_date(self) -> DateTime<Utc> {
        DateTime::<Utc>::from_timestamp_millis(self.ts as i64).unwrap_or_default()
    }
    /// `toFormat("HH:mm")`.
    fn hh_mm(&self) -> String {
        let c = self.c();
        format!("{:02}:{:02}", c.hour as i64, c.minute as i64)
    }
    /// `toFormat("ccc d LLL")`.
    fn ccc_d_lll(&self) -> String {
        let c = self.c();
        format!("{} {} {}", &WEEKDAYS[c.weekday as usize][..3], c.day as i64, &MONTHS[(c.month - 1.0) as usize][..3])
    }
    /// `toFormat("cccc")`.
    fn cccc(&self) -> &'static str {
        WEEKDAYS[self.c().weekday as usize]
    }
}

const WEEKDAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

/// `DateTime.fromObject({ year, month, day, hour, minute, second }, { zone })`: None where luxon says invalid.
fn from_object(y: f64, mo: f64, d: f64, h: f64, mi: f64, s: f64, zone: Zone) -> Option<DateTime<Utc>> {
    let int = |x: f64| x.is_finite() && x.fract() == 0.0;
    let valid_date = int(y) && int(mo) && (1.0..=12.0).contains(&mo) && int(d) && d >= 1.0 && d <= days_in_month(y, mo);
    let valid_time = int(h) && ((0.0..=23.0).contains(&h) || (h == 24.0 && mi == 0.0 && s == 0.0)) && int(mi) && (0.0..=59.0).contains(&mi) && int(s) && (0.0..=59.0).contains(&s);
    if !valid_date || !valid_time {
        return None;
    }
    // luxon guesses the offset the zone has right now, then corrects it
    let guess = zone.offset(Utc::now().timestamp_millis() as f64);
    let (ts, _) = fix_offset(obj_to_local_ts(y, mo, d, h, mi, s, 0.0), guess, zone);
    if !ts.is_finite() || ts.abs() > 8.64e15 {
        return None;
    }
    DateTime::<Utc>::from_timestamp_millis(ts as i64)
}

/// The zone offset luxon reports for `now` in `tz` (`DateTime.fromJSDate(now).setZone(tz).offset`).
fn ref_offset(zone: Zone, now: DateTime<Utc>) -> i32 {
    zone.offset(now.timestamp_millis() as f64) as i32
}

fn chrono_parse(text: &str, zone: Zone, now: DateTime<Utc>) -> Vec<chrono_nl::ParsedResult> {
    chrono_nl::parse(text, ParsingReference { instant: now, timezone: Some(ref_offset(zone, now)) }, ParsingOption { forward_date: true })
}

// ---------------------------------------------------------------- time.ts

/// chrono reads the words against today's UTC offset, so "Tuesday at 9am" across a clock change came out an hour off.
/// Anything said as a clock time or a date is rebuilt from its wall-clock parts in the person's own zone; only
/// "in 20 minutes" keeps chrono's instant, since that's a span, not a time on the clock.
pub fn settle(c: &crate::base::chrono_nl::ParsedComponents, tz: &str, text: &str) -> DateTime<Utc> {
    if js_re!(r"\b(?:in\s+(?:a|an|a few|half an?|\d+(?:\.\d+)?)\s*(?:secs?|seconds?|mins?|minutes?|hrs?|hours?)|from now)\b", "i").test(text) {
        return c.date();
    }
    settle_in(c, Zone::parse(tz))
}

fn settle_in(c: &ParsedComponents, zone: Zone) -> DateTime<Utc> {
    let g = |k: Component| c.get(k).map(f64::from);
    let dt = from_object(
        g(Component::Year).unwrap_or(f64::NAN),
        g(Component::Month).unwrap_or(f64::NAN),
        g(Component::Day).unwrap_or(f64::NAN),
        g(Component::Hour).unwrap_or(0.0),
        g(Component::Minute).unwrap_or(0.0),
        g(Component::Second).unwrap_or(0.0),
        zone,
    );
    dt.unwrap_or_else(|| c.date())
}

/// Parse "tomorrow 9am", "next friday 14:00", "in 20 minutes" in the user's timezone.
pub fn parse_when(text: &str, tz: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let zone = Zone::parse(tz);
    // chrono works in the host tz; we give it a reference instant and the user's offset, then settle() fixes the zone.
    let r = chrono_parse(text, zone, now);
    let first = r.first()?;
    Some(settle(&first.start, tz, &first.text))
}

/// Parse an "HH:MM" or "9am" style clock time into [hour, minute].
pub fn parse_clock(text: &str) -> Option<(u32, u32)> {
    if js_re!(r"^\s*(?:noon|midday|12\s*noon)\s*$", "i").test(text) {
        return Some((12, 0));
    }
    if js_re!(r"^\s*midnight\s*$", "i").test(text) {
        return Some((0, 0));
    }
    let m = js_re!(r"^\s*(\d{1,2})(?::(\d{2}))?\s*(am|pm)?\s*$", "i").exec(text)?;
    let mut h = js_number(m.str(1));
    let min = js_number(m.get(2).unwrap_or("0"));
    let ap = m.get(3).map(str::to_lowercase);
    if ap.as_deref() == Some("pm") && h < 12.0 {
        h += 12.0;
    }
    if ap.as_deref() == Some("am") && h == 12.0 {
        h = 0.0;
    }
    if h > 23.0 || min > 59.0 {
        return None;
    }
    Some((h as u32, min as u32))
}

/// "today at 14:00", "tomorrow at 09:00", "Fri 30 Oct at 15:00": how a person says when.
pub fn human(d: DateTime<Utc>, tz: &str, now: DateTime<Utc>) -> String {
    let zone = Zone::parse(tz);
    let dt = Lx::at(d, zone);
    let today = Lx::at(now, zone).start_of_day();
    let days = calendar_days_between(&today, &dt.start_of_day());
    let t = dt.hh_mm();
    if days == 0.0 {
        return format!("today at {t}");
    }
    if days == 1.0 {
        return format!("tomorrow at {t}");
    }
    if days > 1.0 && days < 7.0 {
        return format!("{} at {t}", dt.cccc());
    }
    format!("{} at {t}", dt.ccc_d_lll())
}

/// `Math.round(later.diff(earlier, "days").days)` for two start-of-day DateTimes in one zone: whole local days.
fn calendar_days_between(earlier: &Lx, later: &Lx) -> f64 {
    let day_of = |x: &Lx| {
        let c = x.c();
        jd::make_day(c.year, c.month - 1.0, c.day)
    };
    js_round(day_of(later) - day_of(earlier))
}

/// Parse a time, and when only a day was given ("tomorrow", "friday"), settle on 09:00 rather than the current hour.
pub fn parse_when_or_morning(text: &str, tz: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let zone = Zone::parse(tz);
    let r = chrono_parse(text, zone, now);
    let first = r.first()?;
    let d = settle(&first.start, tz, &first.text);
    if first.start.is_certain(Component::Hour) || js_re!(r"\b(?:in \d|hours?|minutes?|mins?)\b", "i").test(text) {
        return Some(d);
    }
    Some(Lx::at(d, zone).set_time(9.0, 0.0, 0.0, 0.0).to_date())
}

/// `fmt(d, tz, withDate = true)`
pub fn fmt(d: DateTime<Utc>, tz: &str, with_date: bool) -> String {
    let dt = Lx::at(d, Zone::parse(tz));
    if with_date { format!("{}, {}", dt.ccc_d_lll(), dt.hh_mm()) } else { dt.hh_mm() }
}

pub fn fmt_date(d: DateTime<Utc>, tz: &str) -> String {
    Lx::at(d, Zone::parse(tz)).ccc_d_lll()
}

/// YYYY-MM-DD in tz
pub fn local_day(now: DateTime<Utc>, tz: &str) -> String {
    let c = Lx::at(now, Zone::parse(tz)).c();
    format!("{:04}-{:02}-{:02}", c.year as i64, c.month as i64, c.day as i64)
}

/// Next occurrence of a local clock time after `now` in `tz`.
pub fn next_clock(h: u32, m: u32, tz: &str, now: DateTime<Utc>) -> DateTime<Utc> {
    let mut dt = Lx::at(now, Zone::parse(tz)).set_time(h as f64, m as f64, 0.0, 0.0);
    if dt.ts <= now.timestamp_millis() as f64 {
        dt = dt.plus(0.0, 1.0);
    }
    dt.to_date()
}

pub fn in_quiet_hours(now: DateTime<Utc>, tz: &str, start: i64, end: i64) -> bool {
    let h = Lx::at(now, Zone::parse(tz)).c().hour as i64;
    if start > end { h >= start || h < end } else { h >= start && h < end }
}

pub fn human_delta(from: DateTime<Utc>, to: DateTime<Utc>) -> String {
    let ms = to.timestamp_millis() - from.timestamp_millis();
    if ms < 0 {
        return "already past".into();
    }
    let d = ms / 86_400_000;
    let h = (ms % 86_400_000) / 3_600_000;
    let m = (ms % 3_600_000) / 60_000;
    if d >= 14 {
        return format!("{} weeks", js_num_str(js_round(d as f64 / 7.0)));
    }
    if d >= 2 {
        return format!("{d} days");
    }
    if d == 1 {
        return if h >= 12 { "2 days".into() } else { "a day".into() };
    }
    if h >= 2 {
        return format!("{h} hours");
    }
    if h == 1 {
        return if m >= 30 { "2 hours".into() } else { "an hour".into() };
    }
    if m >= 2 {
        return format!("{m} minutes");
    }
    "a minute".into()
}

/// "dec 20 to dec 27", "20 to 27 december", "from the 3rd until the 9th", "next weekend": a start and maybe an end.
pub fn parse_range(text: &str, tz: &str, now: DateTime<Utc>) -> Option<Range> {
    let zone = Zone::parse(tz);
    let cleaned = js_re!(r"\b(?:from|between)\b", "gi").replace(text, " ");
    let cleaned = js_re!(r"\bthe\s+(?=\d)", "gi").replace(&cleaned, "");
    let cleaned = js_re!(r"\b(?:until|till|through|thru|to|and|-|–)\b", "gi").replace(&cleaned, " to ");
    let r = chrono_parse(&cleaned, zone, now);
    let first = r.first()?;
    let start = settle(&first.start, tz, &first.text);
    let mut end = match (&first.end, r.get(1)) {
        (Some(e), _) => Some(settle(e, tz, &first.text)),
        (None, Some(second)) => Some(settle(&second.start, tz, &second.text)),
        (None, None) => None,
    };
    if let Some(e) = end
        && e < start
    {
        // "20 to 27 dec" where chrono put the first number in the wrong month
        end = Some(Lx::at(e, Zone::Fixed(0.0)).plus(1.0, 0.0).to_date());
    }
    Some(Range { start, end })
}

/// "600 usd", "$600", "600 dollars", "80k naira" -> amount and ISO-ish currency.
const SYMBOLS: &[(&str, &str)] = &[
    ("$", "USD"),
    ("US$", "USD"),
    ("€", "EUR"),
    ("£", "GBP"),
    ("₦", "NGN"),
    ("¥", "JPY"),
    ("₹", "INR"),
    ("₩", "KRW"),
    ("₱", "PHP"),
    ("₺", "TRY"),
    ("₽", "RUB"),
    ("₴", "UAH"),
    ("₵", "GHS"),
    ("R$", "BRL"),
    ("A$", "AUD"),
    ("C$", "CAD"),
    ("₫", "VND"),
    ("฿", "THB"),
    ("₪", "ILS"),
    ("zł", "PLN"),
    ("Kč", "CZK"),
];

fn words() -> [(&'static JsRegex, &'static str); 17] {
    [
        (js_re!(r"^(?:usd|dollars?|bucks)$"), "USD"),
        (js_re!(r"^(?:eur|euros?)$"), "EUR"),
        (js_re!(r"^(?:gbp|pounds?|quid)$"), "GBP"),
        (js_re!(r"^(?:ngn|naira)$"), "NGN"),
        (js_re!(r"^(?:ghs|cedis?)$"), "GHS"),
        (js_re!(r"^(?:xaf|xof|cfa)$"), "XAF"),
        (js_re!(r"^(?:kes|shillings?)$"), "KES"),
        (js_re!(r"^(?:zar|rand)$"), "ZAR"),
        (js_re!(r"^(?:inr|rupees?|rs)$"), "INR"),
        (js_re!(r"^(?:jpy|yen)$"), "JPY"),
        (js_re!(r"^(?:cny|rmb|yuan)$"), "CNY"),
        (js_re!(r"^(?:brl|reais|real)$"), "BRL"),
        (js_re!(r"^(?:mxn|pesos?)$"), "MXN"),
        (js_re!(r"^(?:aed|dirhams?)$"), "AED"),
        (js_re!(r"^(?:egp)$"), "EGP"),
        (js_re!(r"^(?:cad|aud|chf|sgd|hkd|nzd|sek|nok|dkk|pln|php|idr|myr|thb|krw|vnd|pkr|bdt|try|sar|qar|ils|uah|cop|clp|pen|ars|mad|tzs|ugx|rwf|etb)$"), ""),
        (js_re!(r"^(?:usdt|usdc|eth|btc|sol)$"), ""),
    ]
}

/// "€40", "1,200 dollars", "80k naira", "2500 INR", "R$ 90". Needs a currency sign or word; a bare number isn't money.
pub fn parse_money(text: &str) -> Option<MoneyAmount> {
    let m = js_re!(r"(?:(US\$|R\$|A\$|C\$|zł|Kč|[$€£₦¥₹₩₱₺₽₴₵₫฿₪])\s*)?(\d[\d,]*(?:\.\d+)?)\s*(k|m)?\b\s*([A-Za-z]{2,7})?").exec(text)?;
    let word = m.str(4).to_lowercase();
    let hit = if word.is_empty() { None } else { words().into_iter().find(|(re, _)| re.test(&word)) };
    if m.get(1).is_none_or(str::is_empty) && hit.is_none() {
        return None;
    }
    let mut amount = js_number(&js_re!(r",", "g").replace(m.str(2), ""));
    let unit = m.get(3).map(str::to_lowercase);
    if unit.as_deref() == Some("k") {
        amount *= 1000.0;
    }
    if unit.as_deref() == Some("m") {
        amount *= 1_000_000.0;
    }
    let cur = match m.get(1).filter(|s| !s.is_empty()) {
        Some(sym) => SYMBOLS.iter().find(|(k, _)| *k == sym).map(|(_, v)| v.to_string()).unwrap_or_default(),
        None => {
            let code = hit.map(|(_, c)| c).unwrap_or("");
            if code.is_empty() { word.to_uppercase() } else { code.to_string() }
        }
    };
    Some(MoneyAmount { amount, currency: cur })
}
