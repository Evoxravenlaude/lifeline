//! JavaScript `Date` arithmetic as chrono-node uses it, on a host whose zone is UTC (the server, and the zone the
//! fixtures were made in): a date is its time value in ms (`f64`, NaN for an Invalid Date), and the local getters and
//! setters are the UTC ones. Follows ECMA-262 MakeDay / MakeTime / MakeDate / TimeClip, overflow and all.

const MS_PER_DAY: f64 = 86_400_000.0;

fn to_integer(x: f64) -> f64 {
    if x.is_nan() { 0.0 } else { x.trunc() }
}

/// Days from 1970-01-01 to `y-m-01` (m 1-based), proleptic Gregorian.
fn days_from_civil(y: i64, m: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// (year, month 1-based, day) of a day number.
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// MakeDay(year, month, date): month is 0-based and may overflow either way.
pub fn make_day(year: f64, month: f64, date: f64) -> f64 {
    if !year.is_finite() || !month.is_finite() || !date.is_finite() {
        return f64::NAN;
    }
    let (y, m, dt) = (to_integer(year), to_integer(month), to_integer(date));
    let ym = y + (m / 12.0).floor();
    if ym.abs() > 400_000.0 {
        return f64::NAN;
    }
    let mn = m.rem_euclid(12.0);
    days_from_civil(ym as i64, mn as i64 + 1) as f64 + dt - 1.0
}

/// MakeTime(hour, min, sec, ms).
pub fn make_time(h: f64, m: f64, s: f64, ms: f64) -> f64 {
    if !h.is_finite() || !m.is_finite() || !s.is_finite() || !ms.is_finite() {
        return f64::NAN;
    }
    to_integer(h) * 3_600_000.0 + to_integer(m) * 60_000.0 + to_integer(s) * 1000.0 + to_integer(ms)
}

pub fn make_date(day: f64, time: f64) -> f64 {
    if !day.is_finite() || !time.is_finite() {
        return f64::NAN;
    }
    day * MS_PER_DAY + time
}

pub fn time_clip(t: f64) -> f64 {
    if !t.is_finite() || t.abs() > 8.64e15 {
        return f64::NAN;
    }
    to_integer(t) + 0.0
}

fn split(t: f64) -> Option<(i64, i64, i64, i64)> {
    if t.is_nan() {
        return None;
    }
    let day = (t / MS_PER_DAY).floor();
    let within = t - day * MS_PER_DAY;
    let (y, m, d) = civil_from_days(day as i64);
    Some((y, m, d, within as i64))
}

/// `new Date(y, m, d, h, mi, s, ms)` (local = UTC) and `Date.UTC(...)`: a year 0..=99 means 1900 + year.
pub fn local(y: f64, m: f64, d: f64, h: f64, mi: f64, s: f64, ms: f64) -> f64 {
    let yr = if !y.is_nan() && (0.0..=99.0).contains(&to_integer(y)) { 1900.0 + to_integer(y) } else { y };
    time_clip(make_date(make_day(yr, m, d), make_time(h, mi, s, ms)))
}

pub fn year(t: f64) -> f64 {
    split(t).map(|(y, ..)| y as f64).unwrap_or(f64::NAN)
}
/// `getMonth()`: 0-based.
pub fn month(t: f64) -> f64 {
    split(t).map(|(_, m, ..)| (m - 1) as f64).unwrap_or(f64::NAN)
}
/// `getDate()`.
pub fn date(t: f64) -> f64 {
    split(t).map(|(_, _, d, _)| d as f64).unwrap_or(f64::NAN)
}
/// `getDay()`: 0 is Sunday.
pub fn day(t: f64) -> f64 {
    if t.is_nan() {
        return f64::NAN;
    }
    ((t / MS_PER_DAY).floor() + 4.0).rem_euclid(7.0)
}
fn within(t: f64) -> f64 {
    split(t).map(|(.., w)| w as f64).unwrap_or(f64::NAN)
}
pub fn hours(t: f64) -> f64 {
    (within(t) / 3_600_000.0).floor()
}
pub fn minutes(t: f64) -> f64 {
    ((within(t) / 60_000.0).floor()).rem_euclid(60.0)
}
pub fn seconds(t: f64) -> f64 {
    ((within(t) / 1000.0).floor()).rem_euclid(60.0)
}
pub fn milliseconds(t: f64) -> f64 {
    within(t).rem_euclid(1000.0)
}

/// `d.setFullYear(y)` (an Invalid Date counts as +0).
pub fn set_full_year(t: f64, y: f64) -> f64 {
    let t = if t.is_nan() { 0.0 } else { t };
    time_clip(make_date(make_day(y, month(t), date(t)), within(t)))
}
pub fn set_month(t: f64, m: f64) -> f64 {
    if t.is_nan() {
        return f64::NAN;
    }
    time_clip(make_date(make_day(year(t), m, date(t)), within(t)))
}
pub fn set_date(t: f64, d: f64) -> f64 {
    if t.is_nan() {
        return f64::NAN;
    }
    time_clip(make_date(make_day(year(t), month(t), d), within(t)))
}
fn day_start(t: f64) -> f64 {
    (t / MS_PER_DAY).floor()
}
pub fn set_hours(t: f64, h: f64) -> f64 {
    if t.is_nan() {
        return f64::NAN;
    }
    time_clip(make_date(day_start(t), make_time(h, minutes(t), seconds(t), milliseconds(t))))
}
pub fn set_minutes(t: f64, m: f64) -> f64 {
    if t.is_nan() {
        return f64::NAN;
    }
    time_clip(make_date(day_start(t), make_time(hours(t), m, seconds(t), milliseconds(t))))
}
pub fn set_seconds(t: f64, s: f64) -> f64 {
    if t.is_nan() {
        return f64::NAN;
    }
    time_clip(make_date(day_start(t), make_time(hours(t), minutes(t), s, milliseconds(t))))
}
pub fn set_milliseconds(t: f64, ms: f64) -> f64 {
    if t.is_nan() {
        return f64::NAN;
    }
    time_clip(make_date(day_start(t), make_time(hours(t), minutes(t), seconds(t), ms)))
}
