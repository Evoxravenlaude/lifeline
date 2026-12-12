//! The luxon calls the web views and the dashboard make, with luxon's own handling of local times
//! (`fixOffset`), so days and clock times land where the TypeScript put them, DST included.

use chrono::{DateTime, Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime, Offset, TimeZone, Utc};
use chrono_tz::Tz;

/// The user's zone; luxon with an unknown zone gives an invalid DateTime, so this only falls back to UTC.
pub fn tz_of(name: &str) -> Tz {
    name.parse::<Tz>().unwrap_or(Tz::UTC)
}

/// Offset in minutes at a UTC instant.
fn offset_min(tz: Tz, ms: i64) -> i64 {
    let t = crate::js::from_ms(ms);
    tz.offset_from_utc_datetime(&t.naive_utc()).fix().local_minus_utc() as i64 / 60
}

/// luxon's `fixOffset(localTS, o, tz)`: the UTC milliseconds for a local wall time, starting from offset guess `o`.
pub fn fix_offset(local_ms: i64, o: i64, tz: Tz) -> i64 {
    let mut utc_guess = local_ms - o * 60_000;
    let o2 = offset_min(tz, utc_guess);
    if o == o2 {
        return utc_guess;
    }
    utc_guess -= (o2 - o) * 60_000;
    let o3 = offset_min(tz, utc_guess);
    if o2 == o3 {
        return utc_guess;
    }
    local_ms - o2.min(o3) * 60_000
}

fn naive_ms(n: &NaiveDateTime) -> i64 {
    n.and_utc().timestamp_millis()
}

/// A wall time in `tz`, resolved the way luxon does with `guess` (the offset luxon starts from).
pub fn at_local(tz: Tz, local: NaiveDateTime, guess_from: DateTime<Utc>) -> DateTime<Tz> {
    let o = offset_min(tz, guess_from.timestamp_millis());
    let ms = fix_offset(naive_ms(&local), o, tz);
    crate::js::from_ms(ms).with_timezone(&tz)
}

/// `DateTime.fromISO("YYYY-MM-DD", { zone })` (midnight, offset guessed from now).
pub fn from_iso_date(d: NaiveDate, tz: Tz) -> DateTime<Tz> {
    at_local(tz, d.and_time(NaiveTime::MIN), Utc::now())
}

/// `dt.set({ ...wall time })`: the new wall time, starting from dt's own offset.
pub fn set_local(dt: &DateTime<Tz>, local: NaiveDateTime) -> DateTime<Tz> {
    let tz = dt.timezone();
    let o = dt.offset().fix().local_minus_utc() as i64 / 60;
    crate::js::from_ms(fix_offset(naive_ms(&local), o, tz)).with_timezone(&tz)
}

/// `dt.startOf("day")`
pub fn start_of_day(dt: &DateTime<Tz>) -> DateTime<Tz> {
    set_local(dt, dt.date_naive().and_time(NaiveTime::MIN))
}

/// `dt.endOf("day")` (23:59:59.999)
pub fn end_of_day(dt: &DateTime<Tz>) -> DateTime<Tz> {
    let t = NaiveTime::from_hms_milli_opt(23, 59, 59, 999).unwrap_or(NaiveTime::MIN);
    set_local(dt, dt.date_naive().and_time(t))
}

/// `dt.startOf("week")` (Monday).
pub fn start_of_week(dt: &DateTime<Tz>) -> DateTime<Tz> {
    let d = dt.date_naive() - Duration::days(dt.weekday().num_days_from_monday() as i64);
    set_local(dt, d.and_time(NaiveTime::MIN))
}

/// `dt.plus({ days: n })`: same wall time n calendar days on.
pub fn plus_days(dt: &DateTime<Tz>, n: i64) -> DateTime<Tz> {
    set_local(dt, dt.naive_local() + Duration::days(n))
}

/// luxon `weekday % 7` (Sunday 0).
pub fn weekday0(dt: &DateTime<Tz>) -> i64 {
    dt.weekday().num_days_from_sunday() as i64
}

/// `toFormat("cccc d LLLL")`, e.g. "Monday 5 January".
pub fn long_day(dt: &DateTime<Tz>) -> String {
    dt.format("%A %-d %B").to_string()
}

/// `toFormat("HH:mm")`
pub fn hhmm(dt: &DateTime<Tz>) -> String {
    dt.format("%H:%M").to_string()
}

/// `DateTime.fromFormat(s, "HH:mm")`: two-digit hours under 24 and minutes under 60, nothing else.
pub fn parse_hh_mm(s: &str) -> Option<(u32, u32)> {
    let b = s.as_bytes();
    if b.len() != 5 || b[2] != b':' || !b.iter().enumerate().all(|(i, c)| i == 2 || c.is_ascii_digit()) {
        return None;
    }
    let h: u32 = s[..2].parse().ok()?;
    let m: u32 = s[3..].parse().ok()?;
    (h < 24 && m < 60).then_some((h, m))
}

/// `Math.round(a.diff(b, "days").days)` for two calendar days.
pub fn day_diff(a: NaiveDate, b: NaiveDate) -> i64 {
    (a - b).num_days()
}
