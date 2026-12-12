//! Port of chrono-node `src/locales/en/constants.ts` and `src/utils/pattern.ts`.

use super::{most_likely_ad_year, Dur};
use crate::js::{parse_float, parse_int, JsRegex};
use std::sync::LazyLock;

pub(super) const WEEKDAY_DICTIONARY: &[(&str, i32)] = &[
    ("sunday", 0),
    ("sun", 0),
    ("sun.", 0),
    ("monday", 1),
    ("mon", 1),
    ("mon.", 1),
    ("tuesday", 2),
    ("tue", 2),
    ("tue.", 2),
    ("wednesday", 3),
    ("wed", 3),
    ("wed.", 3),
    ("thursday", 4),
    ("thurs", 4),
    ("thurs.", 4),
    ("thur", 4),
    ("thur.", 4),
    ("thu", 4),
    ("thu.", 4),
    ("friday", 5),
    ("fri", 5),
    ("fri.", 5),
    ("saturday", 6),
    ("sat", 6),
    ("sat.", 6),
];

pub(super) const FULL_MONTH_NAME_DICTIONARY: &[(&str, i32)] = &[
    ("january", 1),
    ("february", 2),
    ("march", 3),
    ("april", 4),
    ("may", 5),
    ("june", 6),
    ("july", 7),
    ("august", 8),
    ("september", 9),
    ("october", 10),
    ("november", 11),
    ("december", 12),
];

pub(super) const MONTH_DICTIONARY: &[(&str, i32)] = &[
    ("january", 1),
    ("february", 2),
    ("march", 3),
    ("april", 4),
    ("may", 5),
    ("june", 6),
    ("july", 7),
    ("august", 8),
    ("september", 9),
    ("october", 10),
    ("november", 11),
    ("december", 12),
    ("jan", 1),
    ("jan.", 1),
    ("feb", 2),
    ("feb.", 2),
    ("mar", 3),
    ("mar.", 3),
    ("apr", 4),
    ("apr.", 4),
    ("jun", 6),
    ("jun.", 6),
    ("jul", 7),
    ("jul.", 7),
    ("aug", 8),
    ("aug.", 8),
    ("sep", 9),
    ("sep.", 9),
    ("sept", 9),
    ("sept.", 9),
    ("oct", 10),
    ("oct.", 10),
    ("nov", 11),
    ("nov.", 11),
    ("dec", 12),
    ("dec.", 12),
];

pub(super) const INTEGER_WORD_DICTIONARY: &[(&str, i32)] = &[
    ("one", 1),
    ("two", 2),
    ("three", 3),
    ("four", 4),
    ("five", 5),
    ("six", 6),
    ("seven", 7),
    ("eight", 8),
    ("nine", 9),
    ("ten", 10),
    ("eleven", 11),
    ("twelve", 12),
];

pub(super) const ORDINAL_WORD_DICTIONARY: &[(&str, i32)] = &[
    ("first", 1),
    ("second", 2),
    ("third", 3),
    ("fourth", 4),
    ("fifth", 5),
    ("sixth", 6),
    ("seventh", 7),
    ("eighth", 8),
    ("ninth", 9),
    ("tenth", 10),
    ("eleventh", 11),
    ("twelfth", 12),
    ("thirteenth", 13),
    ("fourteenth", 14),
    ("fifteenth", 15),
    ("sixteenth", 16),
    ("seventeenth", 17),
    ("eighteenth", 18),
    ("nineteenth", 19),
    ("twentieth", 20),
    ("twenty first", 21),
    ("twenty-first", 21),
    ("twenty second", 22),
    ("twenty-second", 22),
    ("twenty third", 23),
    ("twenty-third", 23),
    ("twenty fourth", 24),
    ("twenty-fourth", 24),
    ("twenty fifth", 25),
    ("twenty-fifth", 25),
    ("twenty sixth", 26),
    ("twenty-sixth", 26),
    ("twenty seventh", 27),
    ("twenty-seventh", 27),
    ("twenty eighth", 28),
    ("twenty-eighth", 28),
    ("twenty ninth", 29),
    ("twenty-ninth", 29),
    ("thirtieth", 30),
    ("thirty first", 31),
    ("thirty-first", 31),
];

/// chrono's `Timeunit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Unit {
    Second,
    Minute,
    Hour,
    Day,
    Week,
    Month,
    Quarter,
    Year,
}

impl Dur {
    pub(super) fn set(&mut self, unit: Unit, v: f64) {
        let slot = match unit {
            Unit::Second => &mut self.second,
            Unit::Minute => &mut self.minute,
            Unit::Hour => &mut self.hour,
            Unit::Day => &mut self.day,
            Unit::Week => &mut self.week,
            Unit::Month => &mut self.month,
            Unit::Quarter => &mut self.quarter,
            Unit::Year => &mut self.year,
        };
        *slot = Some(v);
    }
    pub(super) fn one(unit: Unit, v: f64) -> Dur {
        let mut d = Dur::default();
        d.set(unit, v);
        d
    }
}

#[allow(dead_code)] // chrono-node's strict-mode variants, ported with the rest; Lifeline uses casual mode only
pub(super) const TIME_UNIT_DICTIONARY_NO_ABBR: &[(&str, Unit)] = &[
    ("second", Unit::Second),
    ("seconds", Unit::Second),
    ("minute", Unit::Minute),
    ("minutes", Unit::Minute),
    ("hour", Unit::Hour),
    ("hours", Unit::Hour),
    ("day", Unit::Day),
    ("days", Unit::Day),
    ("week", Unit::Week),
    ("weeks", Unit::Week),
    ("month", Unit::Month),
    ("months", Unit::Month),
    ("quarter", Unit::Quarter),
    ("quarters", Unit::Quarter),
    ("year", Unit::Year),
    ("years", Unit::Year),
];

/// `TIME_UNIT_DICTIONARY` (the spread of the no-abbreviation entries adds no new keys, so the order is this one).
pub(super) const TIME_UNIT_DICTIONARY: &[(&str, Unit)] = &[
    ("s", Unit::Second),
    ("sec", Unit::Second),
    ("second", Unit::Second),
    ("seconds", Unit::Second),
    ("m", Unit::Minute),
    ("min", Unit::Minute),
    ("mins", Unit::Minute),
    ("minute", Unit::Minute),
    ("minutes", Unit::Minute),
    ("h", Unit::Hour),
    ("hr", Unit::Hour),
    ("hrs", Unit::Hour),
    ("hour", Unit::Hour),
    ("hours", Unit::Hour),
    ("d", Unit::Day),
    ("day", Unit::Day),
    ("days", Unit::Day),
    ("w", Unit::Week),
    ("week", Unit::Week),
    ("weeks", Unit::Week),
    ("mo", Unit::Month),
    ("mon", Unit::Month),
    ("mos", Unit::Month),
    ("month", Unit::Month),
    ("months", Unit::Month),
    ("qtr", Unit::Quarter),
    ("quarter", Unit::Quarter),
    ("quarters", Unit::Quarter),
    ("y", Unit::Year),
    ("yr", Unit::Year),
    ("year", Unit::Year),
    ("years", Unit::Year),
];

/// `dictionary[key]`.
pub(super) fn lookup<T: Copy>(dict: &[(&str, T)], key: &str) -> Option<T> {
    dict.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

/// `matchAnyPattern(dictionary)`: the keys, longest first (stable), joined, dots escaped.
pub(super) fn match_any_pattern<T>(dict: &[(&str, T)]) -> String {
    let mut keys: Vec<&str> = dict.iter().map(|(k, _)| *k).collect();
    keys.sort_by_key(|a| std::cmp::Reverse(crate::js::js_len(a)));
    format!("(?:{})", keys.join("|").replace('.', "\\."))
}

/// `repeatedTimeunitPattern(prefix, singleTimeunitPattern, connectorPattern)`.
fn repeated_timeunit_pattern(prefix: &str, single: &str, connector: &str) -> String {
    // singleTimeunitPattern.replace(/\((?!\?)/g, "(?:")
    let mut no_capture = String::with_capacity(single.len() + 16);
    let chars: Vec<char> = single.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        if *c == '(' && chars.get(i + 1) != Some(&'?') {
            no_capture.push_str("(?:");
        } else {
            no_capture.push(*c);
        }
    }
    format!("{prefix}{no_capture}(?:{connector}{no_capture}){{0,10}}")
}

/// Builds a JsRegex from a pattern assembled at runtime (compiled once, kept for the process).
pub(super) fn leak_re(src: String, flags: &'static str) -> JsRegex {
    JsRegex::new(Box::leak(src.into_boxed_str()), flags)
}

pub(super) static NUMBER_PATTERN: LazyLock<String> = LazyLock::new(|| {
    format!(
        "(?:{}|[0-9]+|[0-9]+\\.[0-9]+|half(?:\\s{{0,2}}an?)?|an?\\b(?:\\s{{0,2}}few)?|few|several|the|a?\\s{{0,2}}couple\\s{{0,2}}(?:of)?)",
        match_any_pattern(INTEGER_WORD_DICTIONARY)
    )
});

/// `parseNumberPattern(match)`.
pub(super) fn parse_number_pattern(m: &str) -> f64 {
    let num = m.to_lowercase();
    if let Some(v) = lookup(INTEGER_WORD_DICTIONARY, &num) {
        return v as f64;
    } else if num == "a" || num == "an" || num == "the" {
        return 1.0;
    } else if num.contains("few") {
        return 3.0;
    } else if num.contains("half") {
        return 0.5;
    } else if num.contains("couple") {
        return 2.0;
    } else if num.contains("several") {
        return 7.0;
    }
    parse_float(&num)
}

pub(super) static ORDINAL_NUMBER_PATTERN: LazyLock<String> =
    LazyLock::new(|| format!("(?:{}|[0-9]{{1,2}}(?:st|nd|rd|th)?)", match_any_pattern(ORDINAL_WORD_DICTIONARY)));

/// `parseOrdinalNumberPattern(match)`.
pub(super) fn parse_ordinal_number_pattern(m: &str) -> f64 {
    let num = m.to_lowercase();
    if let Some(v) = lookup(ORDINAL_WORD_DICTIONARY, &num) {
        return v as f64;
    }
    let num = crate::js_re!(r"(?:st|nd|rd|th)$", "i").replace(&num, "");
    parse_int(&num)
}

pub(super) const YEAR_PATTERN: &str = r"(?:[1-9][0-9]{0,3}\s{0,2}(?:BE|AD|BC|BCE|CE)|[1-9][0-9]{3}|[0-9]{2}(?!\w|:\d|\s+(?:am|pm|o\s*clock|jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)))";

/// `parseYear(match)`.
pub(super) fn parse_year(m: &str) -> f64 {
    if crate::js_re!(r"BE", "i").test(m) {
        // Buddhist Era
        let m = crate::js_re!(r"BE", "i").replace(m, "");
        return parse_int(&m) - 543.0;
    }
    if crate::js_re!(r"BCE?", "i").test(m) {
        // Before Christ, Before Common Era
        let m = crate::js_re!(r"BCE?", "i").replace(m, "");
        return -parse_int(&m);
    }
    if crate::js_re!(r"(AD|CE)", "i").test(m) {
        // Anno Domini, Common Era
        let m = crate::js_re!(r"(AD|CE)", "i").replace(m, "");
        return parse_int(&m);
    }
    most_likely_ad_year(parse_int(m))
}

static SINGLE_TIME_UNIT_PATTERN: LazyLock<String> =
    LazyLock::new(|| format!("({})\\s{{0,3}}({})", *NUMBER_PATTERN, match_any_pattern(TIME_UNIT_DICTIONARY)));
static SINGLE_TIME_UNIT_REGEX: LazyLock<JsRegex> = LazyLock::new(|| leak_re(SINGLE_TIME_UNIT_PATTERN.clone(), "i"));
#[allow(dead_code)]
static SINGLE_TIME_UNIT_NO_ABBR_PATTERN: LazyLock<String> =
    LazyLock::new(|| format!("({})\\s{{0,3}}({})", *NUMBER_PATTERN, match_any_pattern(TIME_UNIT_DICTIONARY_NO_ABBR)));

const TIME_UNIT_CONNECTOR_PATTERN: &str = r"\s{0,5},?(?:\s*and)?\s{0,5}";

pub(super) static TIME_UNITS_PATTERN: LazyLock<String> =
    LazyLock::new(|| repeated_timeunit_pattern(r"(?:(?:about|around)\s{0,3})?", &SINGLE_TIME_UNIT_PATTERN, TIME_UNIT_CONNECTOR_PATTERN));
#[allow(dead_code)]
pub(super) static TIME_UNITS_NO_ABBR_PATTERN: LazyLock<String> =
    LazyLock::new(|| repeated_timeunit_pattern(r"(?:(?:about|around)\s{0,3})?", &SINGLE_TIME_UNIT_NO_ABBR_PATTERN, TIME_UNIT_CONNECTOR_PATTERN));

/// `parseDuration(timeunitText)`.
pub(super) fn parse_duration(text: &str) -> Option<Dur> {
    let mut fragments = Dur::default();
    let mut remaining = text.to_string();
    let mut m = SINGLE_TIME_UNIT_REGEX.exec(&remaining);
    while let Some(c) = m {
        collect_date_time_fragment(&mut fragments, &c);
        let next = super::js_substring_from(&remaining, c.full().len());
        remaining = crate::js::js_trim(next).to_string();
        m = SINGLE_TIME_UNIT_REGEX.exec(&remaining);
    }
    if fragments.is_empty() {
        return None;
    }
    Some(fragments)
}

fn collect_date_time_fragment(fragments: &mut Dur, m: &crate::js::Caps) {
    if crate::js_re!(r"^[a-zA-Z]+$").test(m.full()) {
        return;
    }
    let num = parse_number_pattern(m.str(1));
    if let Some(unit) = lookup(TIME_UNIT_DICTIONARY, &m.str(2).to_lowercase()) {
        fragments.set(unit, num);
    }
}
