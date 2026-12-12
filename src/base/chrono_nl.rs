//! A port of the parts of chrono-node (casual English, v2) this app relies on: `chrono.parse(text, ref, opts)`.
//! Results must match chrono-node for the phrases in parity/fixtures (time.json, rules.json). Owner: time-nlp agent.
//!
//! Port of chrono-node 2.10.3 `src/chrono.ts`, `src/results.ts`, the casual English configuration
//! (`src/locales/en/configuration.ts` + `src/configurations.ts`), its parsers and refiners, in chrono's own order.
//! Dates are JS time values (`f64` ms) with the host zone being UTC, as on the server (see `jsdate`).

mod constants;
pub(crate) mod jsdate;
mod parsers;
mod refiners;
mod timezone;

use crate::prelude::*;
use jsdate as jd;

/// `{ instant, timezone }`: the reference instant and the zone offset in minutes to read wall-clock words in.
/// `timezone: None` is chrono's default, the host zone (UTC on the server).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ParsingReference { pub instant: DateTime<Utc>, pub timezone: Option<i32> }
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ParsingOption { pub forward_date: bool }
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Component { Year, Month, Day, Weekday, Hour, Minute, Second, Millisecond, Meridiem, TimezoneOffset }

/// chrono's ParsingComponents: known (certain) values, implied values, and the reference they came from.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedComponents {
    pub known: Vec<(Component, i32)>,
    pub implied: Vec<(Component, i32)>,
    pub reference: ParsingReference,
}
impl ParsedComponents {
    /// `get(c)`: the known value, else the implied one.
    pub fn get(&self, c: Component) -> Option<i32> {
        self.known.iter().chain(self.implied.iter()).find(|(k, _)| *k == c).map(|(_, v)| *v)
    }
    pub fn is_certain(&self, c: Component) -> bool { self.known.iter().any(|(k, _)| *k == c) }
    /// `date()`: the instant these components describe (applying the timezone offset).
    pub fn date(&self) -> DateTime<Utc> {
        let g = |c: Component| self.get(c).map(f64::from).unwrap_or(0.0);
        let offset = self.get(Component::TimezoneOffset).map(f64::from).or(self.reference.timezone.map(f64::from));
        let t = components_ms(g(Component::Year), g(Component::Month), g(Component::Day), g(Component::Hour), g(Component::Minute), g(Component::Second), g(Component::Millisecond));
        let t = match offset {
            None => t,
            Some(o) => t - o * 60_000.0,
        };
        ms_to_utc(t)
    }
}
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedResult {
    /// Byte offset of the match in the input.
    pub index: usize,
    pub text: String,
    pub start: ParsedComponents,
    pub end: Option<ParsedComponents>,
}
/// `chrono.parse(text, ref, opts)`: every date/time expression found, in order.
pub fn parse(text: &str, reference: ParsingReference, opts: ParsingOption) -> Vec<ParsedResult> {
    let ctx = Ctx {
        text,
        forward_date: opts.forward_date,
        reference: Refz { instant: reference.instant.timestamp_millis() as f64, tz: reference.timezone.map(f64::from) },
    };
    let mut results: Vec<Res> = Vec::new();
    for p in parsers::PARSERS {
        results.extend(execute_parser(&ctx, *p));
    }
    results.sort_by_key(|r| r.index);
    for r in refiners::REFINERS {
        results = refiners::refine(*r, &ctx, results);
    }
    results.iter().map(Res::to_public).collect()
}

/// `Date.UTC(y, m - 1, d, h, mi, s, ms)` then `setUTCFullYear(y)`, as `ParsingComponents.date()` builds it.
fn components_ms(y: f64, mo: f64, d: f64, h: f64, mi: f64, s: f64, ms: f64) -> f64 {
    let t = jd::local(y, mo - 1.0, d, h, mi, s, ms);
    jd::set_full_year(t, y)
}

fn ms_to_utc(t: f64) -> DateTime<Utc> {
    if t.is_nan() {
        return DateTime::<Utc>::default();
    }
    crate::js::from_ms(t as i64)
}

// ---------------------------------------------------------------- internals (chrono's results.ts)

/// `ReferenceWithTimezone`: the instant (ms) and the zone offset in minutes, or none (the host zone, UTC).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Refz {
    pub instant: f64,
    pub tz: Option<f64>,
}

impl Refz {
    /// `ReferenceWithTimezone.fromDate(date)`.
    pub fn from_date(t: f64) -> Refz {
        Refz { instant: t, tz: None }
    }
    /// `getDateWithAdjustedTimezone()`: a host-zone date whose wall clock is the reference's.
    pub fn adjusted(&self) -> f64 {
        let date = self.instant;
        if self.tz.is_some() {
            return jd::set_minutes(date, jd::minutes(date) - self.system_adjustment_minute());
        }
        date
    }
    /// `getSystemTimezoneAdjustmentMinute(date)`: host offset (-0 for UTC) minus the reference's.
    fn system_adjustment_minute(&self) -> f64 {
        let current = -0.0;
        current - self.tz.unwrap_or(current)
    }
    /// `getTimezoneOffset()`.
    pub fn tz_offset(&self) -> f64 {
        self.tz.unwrap_or(-0.0)
    }
}

const N: usize = 10;

fn ci(c: Component) -> usize {
    match c {
        Component::Year => 0,
        Component::Month => 1,
        Component::Day => 2,
        Component::Weekday => 3,
        Component::Hour => 4,
        Component::Minute => 5,
        Component::Second => 6,
        Component::Millisecond => 7,
        Component::Meridiem => 8,
        Component::TimezoneOffset => 9,
    }
}
const ALL: [Component; N] = [
    Component::Year,
    Component::Month,
    Component::Day,
    Component::Weekday,
    Component::Hour,
    Component::Minute,
    Component::Second,
    Component::Millisecond,
    Component::Meridiem,
    Component::TimezoneOffset,
];

pub(crate) const AM: f64 = 0.0;
pub(crate) const PM: f64 = 1.0;

/// chrono's `ParsingComponents`.
#[derive(Debug)]
pub(crate) struct Comp {
    known: [Option<f64>; N],
    implied: [Option<f64>; N],
    pub reference: Refz,
    tags: Vec<&'static str>,
}

impl Comp {
    /// `new ParsingComponents(reference)`.
    pub fn new(reference: Refz) -> Comp {
        Comp::with_known(reference, &[])
    }
    /// `new ParsingComponents(reference, knownComponents)`.
    pub fn with_known(reference: Refz, known: &[(Component, f64)]) -> Comp {
        let mut c = Comp { known: [None; N], implied: [None; N], reference, tags: Vec::new() };
        for (k, v) in known {
            c.known[ci(*k)] = Some(*v);
        }
        let date = reference.adjusted();
        c.imply(Component::Day, jd::date(date));
        c.imply(Component::Month, jd::month(date) + 1.0);
        c.imply(Component::Year, jd::year(date));
        c.imply(Component::Hour, 12.0);
        c.imply(Component::Minute, 0.0);
        c.imply(Component::Second, 0.0);
        c.imply(Component::Millisecond, 0.0);
        c
    }
    pub fn get(&self, c: Component) -> Option<f64> {
        self.known[ci(c)].or(self.implied[ci(c)])
    }
    /// `get(c)` as a number, `null` reading as 0 the way `Date.UTC` and arithmetic read it.
    pub fn n(&self, c: Component) -> f64 {
        self.get(c).unwrap_or(0.0)
    }
    pub fn is_certain(&self, c: Component) -> bool {
        self.known[ci(c)].is_some()
    }
    pub fn certain_components(&self) -> Vec<Component> {
        ALL.iter().copied().filter(|c| self.is_certain(*c)).collect()
    }
    pub fn imply(&mut self, c: Component, v: f64) -> &mut Self {
        if self.is_certain(c) {
            return self;
        }
        self.implied[ci(c)] = Some(v);
        self
    }
    pub fn assign(&mut self, c: Component, v: f64) -> &mut Self {
        self.known[ci(c)] = Some(v);
        self.implied[ci(c)] = None;
        self
    }
    pub fn delete(&mut self, cs: &[Component]) {
        for c in cs {
            self.known[ci(*c)] = None;
            self.implied[ci(*c)] = None;
        }
    }
    /// `addDurationAsImplied(duration)`.
    pub fn add_duration_as_implied(&mut self, duration: Dur) -> &mut Self {
        let mut duration = duration;
        let current = self.date_without_tz_adjustment();
        let date = add_duration(current, &mut duration);
        if duration.day.is_some() || duration.week.is_some() || duration.month.is_some() || duration.year.is_some() {
            self.delete(&[Component::Day, Component::Weekday, Component::Month, Component::Year]);
            self.imply(Component::Day, jd::date(date));
            self.imply(Component::Weekday, jd::day(date));
            self.imply(Component::Month, jd::month(date) + 1.0);
            self.imply(Component::Year, jd::year(date));
        }
        if duration.second.is_some() || duration.minute.is_some() || duration.hour.is_some() {
            self.delete(&[Component::Second, Component::Minute, Component::Hour]);
            self.imply(Component::Second, jd::seconds(date));
            self.imply(Component::Minute, jd::minutes(date));
            self.imply(Component::Hour, jd::hours(date));
        }
        self
    }
    /// `clone()`: values and reference; tags are not carried over (chrono's clone starts a fresh tag set).
    pub fn cloned(&self) -> Comp {
        Comp { known: self.known, implied: self.implied, reference: self.reference, tags: Vec::new() }
    }
    pub fn is_only_date(&self) -> bool {
        !self.is_certain(Component::Hour) && !self.is_certain(Component::Minute) && !self.is_certain(Component::Second)
    }
    pub fn is_only_time(&self) -> bool {
        !self.is_certain(Component::Weekday) && !self.is_certain(Component::Day) && !self.is_certain(Component::Month) && !self.is_certain(Component::Year)
    }
    pub fn is_only_weekday_component(&self) -> bool {
        self.is_certain(Component::Weekday) && !self.is_certain(Component::Day) && !self.is_certain(Component::Month)
    }
    pub fn is_date_with_unknown_year(&self) -> bool {
        self.is_certain(Component::Month) && !self.is_certain(Component::Year)
    }
    pub fn is_valid_date(&self) -> bool {
        let y = self.n(Component::Year);
        let date = components_ms(y, self.n(Component::Month), self.n(Component::Day), self.n(Component::Hour), self.n(Component::Minute), self.n(Component::Second), self.n(Component::Millisecond));
        // JS `!==`: NaN never equals.
        if jd::year(date) != y {
            return false;
        }
        if jd::month(date) != self.n(Component::Month) - 1.0 {
            return false;
        }
        if jd::date(date) != self.n(Component::Day) {
            return false;
        }
        if let Some(h) = self.get(Component::Hour)
            && jd::hours(date) != h
        {
            return false;
        }
        if let Some(m) = self.get(Component::Minute)
            && jd::minutes(date) != m
        {
            return false;
        }
        true
    }
    /// `date()` as a time value.
    pub fn date(&self) -> f64 {
        let offset = self.get(Component::TimezoneOffset).or(self.reference.tz);
        match offset {
            None => self.date_without_tz_adjustment(),
            Some(o) => {
                let t = components_ms(self.n(Component::Year), self.n(Component::Month), self.n(Component::Day), self.n(Component::Hour), self.n(Component::Minute), self.n(Component::Second), self.n(Component::Millisecond));
                t - o * 60_000.0
            }
        }
    }
    /// `dateWithoutTimezoneAdjustment()`: the components read as host-local (UTC) time.
    pub fn date_without_tz_adjustment(&self) -> f64 {
        let y = self.n(Component::Year);
        let t = jd::local(y, self.n(Component::Month) - 1.0, self.n(Component::Day), self.n(Component::Hour), self.n(Component::Minute), self.n(Component::Second), self.n(Component::Millisecond));
        jd::set_full_year(t, y)
    }
    pub fn add_tag(&mut self, tag: &'static str) -> &mut Self {
        if !self.tags.contains(&tag) {
            self.tags.push(tag);
        }
        self
    }
    pub fn add_tags(&mut self, tags: &[&'static str]) -> &mut Self {
        for t in tags {
            self.add_tag(t);
        }
        self
    }
    pub fn tags(&self) -> Vec<&'static str> {
        self.tags.clone()
    }
    pub fn has_tag(&self, tag: &str) -> bool {
        self.tags.contains(&tag)
    }

    fn to_public(&self) -> ParsedComponents {
        let pick = |vals: &[Option<f64>; N]| -> Vec<(Component, i32)> {
            ALL.iter().filter_map(|c| vals[ci(*c)].map(|v| (*c, if v.is_finite() { v as i32 } else { 0 }))).collect()
        };
        ParsedComponents {
            known: pick(&self.known),
            implied: pick(&self.implied),
            reference: ParsingReference { instant: ms_to_utc(self.reference.instant), timezone: self.reference.tz.map(|t| t as i32) },
        }
    }
}

/// chrono's `ParsingResult`.
#[derive(Debug)]
pub(crate) struct Res {
    pub reference: Refz,
    pub index: usize,
    pub text: String,
    pub start: Comp,
    pub end: Option<Comp>,
}

impl Res {
    /// `new ParsingResult(reference, index, text, start?, end?)`.
    pub fn new(reference: Refz, index: usize, text: String, start: Option<Comp>, end: Option<Comp>) -> Res {
        Res { reference, index, text, start: start.unwrap_or_else(|| Comp::new(reference)), end }
    }
    pub fn cloned(&self) -> Res {
        Res { reference: self.reference, index: self.index, text: self.text.clone(), start: self.start.cloned(), end: self.end.as_ref().map(Comp::cloned) }
    }
    pub fn add_tag(&mut self, tag: &'static str) -> &mut Self {
        self.start.add_tag(tag);
        if let Some(e) = self.end.as_mut() {
            e.add_tag(tag);
        }
        self
    }
    fn to_public(&self) -> ParsedResult {
        ParsedResult { index: self.index, text: self.text.clone(), start: self.start.to_public(), end: self.end.as_ref().map(Comp::to_public) }
    }
}

/// chrono's `ParsingContext`.
pub(crate) struct Ctx<'a> {
    pub text: &'a str,
    pub forward_date: bool,
    pub reference: Refz,
}

impl Ctx<'_> {
    /// `refDate` (deprecated in chrono, still used by several parsers): the reference instant.
    pub fn ref_date(&self) -> f64 {
        self.reference.instant
    }
    pub fn components(&self) -> Comp {
        Comp::new(self.reference)
    }
    /// `createParsingResult(index, text)`.
    pub fn result(&self, index: usize, text: &str) -> Res {
        Res::new(self.reference, index, text.to_string(), None, None)
    }
    /// `createParsingResult(index, endIndex)`.
    pub fn result_to(&self, index: usize, end: usize) -> Res {
        Res::new(self.reference, index, js_substring(self.text, index, end).to_string(), None, None)
    }
}

/// `s.substring(a, b)` on byte offsets: clamped, and swapped when a > b, as JS does.
pub(crate) fn js_substring(s: &str, a: usize, b: usize) -> &str {
    let (a, b) = if a > b { (b, a) } else { (a, b) };
    let a = floor_boundary(s, a.min(s.len()));
    let b = floor_boundary(s, b.min(s.len()));
    &s[a..b]
}
/// `s.substring(a)`.
pub(crate) fn js_substring_from(s: &str, a: usize) -> &str {
    &s[ceil_boundary(s, a.min(s.len()))..]
}
fn floor_boundary(s: &str, mut i: usize) -> usize {
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}
pub(crate) fn ceil_boundary(s: &str, mut i: usize) -> usize {
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

// ---------------------------------------------------------------- duration (calculation/duration.ts)

/// chrono's `Duration`: which units are present matters (`"hour" in duration`), so each is an Option.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Dur {
    pub year: Option<f64>,
    pub quarter: Option<f64>,
    pub month: Option<f64>,
    pub week: Option<f64>,
    pub day: Option<f64>,
    pub hour: Option<f64>,
    pub minute: Option<f64>,
    pub second: Option<f64>,
    pub millisecond: Option<f64>,
}

impl Dur {
    pub fn days(n: f64) -> Dur {
        Dur { day: Some(n), ..Dur::default() }
    }
    pub fn years(n: f64) -> Dur {
        Dur { year: Some(n), ..Dur::default() }
    }
    /// `EmptyDuration`.
    #[allow(dead_code)] // part of chrono-node's API surface; nothing in Lifeline calls it
    pub fn empty() -> Dur {
        Dur { day: Some(0.0), second: Some(0.0), millisecond: Some(0.0), ..Dur::default() }
    }
    pub fn is_empty(&self) -> bool {
        *self == Dur::default()
    }
    /// `reverseDuration(duration)`.
    pub fn reversed(&self) -> Dur {
        let neg = |v: Option<f64>| v.map(|x| -x);
        Dur {
            year: neg(self.year),
            quarter: neg(self.quarter),
            month: neg(self.month),
            week: neg(self.week),
            day: neg(self.day),
            hour: neg(self.hour),
            minute: neg(self.minute),
            second: neg(self.second),
            millisecond: neg(self.millisecond),
        }
    }
}

/// `addDuration(ref, duration)`: also mutates `duration` the way chrono does (fractions spill into smaller units).
pub(crate) fn add_duration(reference: f64, d: &mut Dur) -> f64 {
    let mut date = reference;
    if let Some(y) = d.year {
        let floor = y.floor();
        date = jd::set_full_year(date, jd::year(date) + floor);
        let rem = y - floor;
        if rem > 0.0 {
            d.month = Some(d.month.unwrap_or(0.0) + rem * 12.0);
        }
    }
    if let Some(q) = d.quarter {
        let floor = q.floor();
        date = jd::set_month(date, jd::month(date) + floor * 3.0);
        let rem = q - floor;
        if rem > 0.0 {
            d.month = Some(d.month.unwrap_or(0.0) + rem * 3.0);
        }
    }
    if let Some(m) = d.month {
        let floor = m.floor();
        date = jd::set_month(date, jd::month(date) + floor);
        let rem = m - floor;
        if rem > 0.0 {
            d.week = Some(d.week.unwrap_or(0.0) + rem * 4.0);
        }
    }
    if let Some(w) = d.week {
        let floor = w.floor();
        date = jd::set_date(date, jd::date(date) + floor * 7.0);
        let rem = w - floor;
        if rem > 0.0 {
            d.day = Some(d.day.unwrap_or(0.0) + js_round(rem * 7.0));
        }
    }
    if let Some(dd) = d.day {
        let floor = dd.floor();
        date = jd::set_date(date, jd::date(date) + floor);
        let rem = dd - floor;
        if rem > 0.0 {
            d.hour = Some(d.hour.unwrap_or(0.0) + js_round(rem * 24.0));
        }
    }
    if let Some(h) = d.hour {
        let floor = h.floor();
        date = jd::set_hours(date, jd::hours(date) + floor);
        let rem = h - floor;
        if rem > 0.0 {
            d.minute = Some(d.minute.unwrap_or(0.0) + js_round(rem * 60.0));
        }
    }
    if let Some(m) = d.minute {
        let floor = m.floor();
        date = jd::set_minutes(date, jd::minutes(date) + floor);
        let rem = m - floor;
        if rem > 0.0 {
            d.second = Some(d.second.unwrap_or(0.0) + js_round(rem * 60.0));
        }
    }
    if let Some(s) = d.second {
        let floor = s.floor();
        date = jd::set_seconds(date, jd::seconds(date) + floor);
        let rem = s - floor;
        if rem > 0.0 {
            d.millisecond = Some(d.millisecond.unwrap_or(0.0) + js_round(rem * 1000.0));
        }
    }
    if let Some(ms) = d.millisecond {
        let floor = ms.floor();
        date = jd::set_milliseconds(date, jd::milliseconds(date) + floor);
    }
    date
}

// ---------------------------------------------------------------- utils/dates.ts

pub(crate) fn assign_similar_date(c: &mut Comp, target: f64) {
    c.assign(Component::Day, jd::date(target));
    c.assign(Component::Month, jd::month(target) + 1.0);
    c.assign(Component::Year, jd::year(target));
}
pub(crate) fn assign_similar_time(c: &mut Comp, target: f64) {
    c.assign(Component::Hour, jd::hours(target));
    c.assign(Component::Minute, jd::minutes(target));
    c.assign(Component::Second, jd::seconds(target));
    c.assign(Component::Millisecond, jd::milliseconds(target));
    c.assign(Component::Meridiem, if jd::hours(target) < 12.0 { AM } else { PM });
}
pub(crate) fn imply_similar_date(c: &mut Comp, target: f64) {
    c.imply(Component::Day, jd::date(target));
    c.imply(Component::Month, jd::month(target) + 1.0);
    c.imply(Component::Year, jd::year(target));
}
pub(crate) fn imply_similar_time(c: &mut Comp, target: f64) {
    c.imply(Component::Hour, jd::hours(target));
    c.imply(Component::Minute, jd::minutes(target));
    c.imply(Component::Second, jd::seconds(target));
    c.imply(Component::Millisecond, jd::milliseconds(target));
    c.imply(Component::Meridiem, if jd::hours(target) < 12.0 { AM } else { PM });
}

/// `ParsingComponents.createRelativeFromReference(reference, duration)`.
pub(crate) fn relative_from_reference(reference: Refz, duration: Dur) -> Comp {
    let mut duration = duration;
    let date = add_duration(reference.adjusted(), &mut duration);
    let mut c = Comp::new(reference);
    c.add_tag("result/relativeDate");
    if duration.hour.is_some() || duration.minute.is_some() || duration.second.is_some() || duration.millisecond.is_some() {
        c.add_tag("result/relativeDateAndTime");
        assign_similar_time(&mut c, date);
        assign_similar_date(&mut c, date);
        c.assign(Component::TimezoneOffset, reference.tz_offset());
    } else {
        imply_similar_time(&mut c, date);
        c.imply(Component::TimezoneOffset, reference.tz_offset());
        if duration.day.is_some() {
            c.assign(Component::Day, jd::date(date));
            c.assign(Component::Month, jd::month(date) + 1.0);
            c.assign(Component::Year, jd::year(date));
            c.assign(Component::Weekday, jd::day(date));
        } else if duration.week.is_some() {
            c.assign(Component::Day, jd::date(date));
            c.assign(Component::Month, jd::month(date) + 1.0);
            c.assign(Component::Year, jd::year(date));
            c.imply(Component::Weekday, jd::day(date));
        } else {
            c.imply(Component::Day, jd::date(date));
            if duration.month.is_some() {
                c.assign(Component::Month, jd::month(date) + 1.0);
                c.assign(Component::Year, jd::year(date));
            } else {
                c.imply(Component::Month, jd::month(date) + 1.0);
                if duration.year.is_some() {
                    c.assign(Component::Year, jd::year(date));
                } else {
                    c.imply(Component::Year, jd::year(date));
                }
            }
        }
    }
    c
}

// ---------------------------------------------------------------- calculation/years.ts

/// `findMostLikelyADYear(yearNumber)`.
pub(crate) fn most_likely_ad_year(y: f64) -> f64 {
    if y < 100.0 {
        if y > 50.0 { y + 1900.0 } else { y + 2000.0 }
    } else {
        y
    }
}

/// `findYearClosestToRef(refDate, day, month)`.
pub(crate) fn year_closest_to_ref(ref_date: f64, day: f64, month: f64) -> f64 {
    let mut date = jd::set_month(ref_date, month - 1.0);
    date = jd::set_date(date, day);
    let next_year = add_duration(date, &mut Dur::years(1.0));
    let last_year = add_duration(date, &mut Dur::years(-1.0));
    if (next_year - ref_date).abs() < (date - ref_date).abs() {
        date = next_year;
    } else if (last_year - ref_date).abs() < (date - ref_date).abs() {
        date = last_year;
    }
    jd::year(date)
}

// ---------------------------------------------------------------- chrono.ts: running one parser over the text

/// A regex match chrono's parsers can adjust (`match.index`, shifted groups).
pub(crate) struct Mt {
    pub index: usize,
    pub g: Vec<Option<String>>,
}
impl Mt {
    pub fn get(&self, i: usize) -> Option<&str> {
        self.g.get(i).and_then(|g| g.as_deref())
    }
    pub fn str(&self, i: usize) -> &str {
        self.get(i).unwrap_or("")
    }
    pub fn full(&self) -> &str {
        self.str(0)
    }
}

/// What a parser's `extract` returns.
#[allow(clippy::large_enum_variant)] // short-lived: one per parser match
pub(crate) enum Out {
    Comp(Comp),
    Res(Res),
    Known(Vec<(Component, f64)>),
}

/// `Chrono.executeParser(context, parser)`.
fn execute_parser(ctx: &Ctx, parser: parsers::Parser) -> Vec<Res> {
    let mut results = Vec::new();
    let pattern = parsers::pattern(parser, ctx);
    let text = ctx.text;
    let mut from = 0usize;
    let mut caps = pattern.exec(js_substring_from(text, from));
    while let Some(c) = caps {
        let mut m = Mt { index: c.index + from, g: c.groups };
        let Some(out) = parsers::extract(parser, ctx, &mut m) else {
            // If fails, move on by 1
            from = ceil_boundary(text, (m.index + 1).min(text.len()));
            caps = pattern.exec(js_substring_from(text, from));
            continue;
        };
        let r = match out {
            Out::Res(r) => r,
            Out::Comp(comp) => {
                let mut r = ctx.result(m.index, m.full());
                r.start = comp;
                r
            }
            Out::Known(k) => Res::new(ctx.reference, m.index, m.full().to_string(), Some(Comp::with_known(ctx.reference, &k)), None),
        };
        from = ceil_boundary(text, (r.index + r.text.len()).min(text.len()));
        results.push(r);
        caps = pattern.exec(js_substring_from(text, from));
    }
    results
}
