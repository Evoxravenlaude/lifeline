//! Port of chrono-node's casual English parsers (`src/locales/en/parsers/*`, `src/common/parsers/*`), in the order
//! `ENDefaultConfiguration.createCasualConfiguration()` puts them.

use super::constants::*;
use super::jsdate as jd;
use super::{assign_similar_date, js_substring, js_substring_from, most_likely_ad_year, relative_from_reference, year_closest_to_ref, Comp, Component as C, Ctx, Dur, Mt, Out, Refz, AM, PM};
use crate::js::{parse_int, JsRegex};
use std::sync::LazyLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Parser {
    YearMonthDay,
    IsoFormat,
    SlashDateFormat,
    TimeUnitWithinFormat,
    MonthNameLittleEndian,
    MonthNameMiddleEndian,
    Weekday,
    SlashMonthFormat,
    TimeExpression,
    TimeUnitAgoFormat,
    TimeUnitLaterFormat,
    YearMonthName,
    CasualDate,
    CasualTime,
    EndOfCurrentMonth,
    MonthName,
    RelativeDateFormat,
    TimeUnitCasualRelativeFormat,
}

/// The casual configuration's parsers (strictMode = false, littleEndian = false).
pub(super) const PARSERS: &[Parser] = &[
    Parser::YearMonthDay,
    Parser::IsoFormat,
    Parser::SlashDateFormat,
    Parser::TimeUnitWithinFormat,
    Parser::MonthNameLittleEndian,
    Parser::MonthNameMiddleEndian,
    Parser::Weekday,
    Parser::SlashMonthFormat,
    Parser::TimeExpression,
    Parser::TimeUnitAgoFormat,
    Parser::TimeUnitLaterFormat,
    Parser::YearMonthName,
    Parser::CasualDate,
    Parser::CasualTime,
    Parser::EndOfCurrentMonth,
    Parser::MonthName,
    Parser::RelativeDateFormat,
    Parser::TimeUnitCasualRelativeFormat,
];

/// `AbstractParserWithWordBoundaryChecking.pattern()`: `(\W|^)` + the inner pattern, same flags.
fn bounded(inner: String) -> JsRegex {
    leak_re(format!("(\\W|^){inner}"), "i")
}

static YEAR_MONTH_DAY: LazyLock<JsRegex> = LazyLock::new(|| {
    bounded(format!("([0-9]{{4}})[-\\.\\/\\s](?:({})|([0-9]{{1,2}}))[-\\.\\/\\s]([0-9]{{1,2}})(?=\\W|$)", match_any_pattern(MONTH_DICTIONARY)))
});
static ISO_FORMAT: LazyLock<JsRegex> = LazyLock::new(|| {
    bounded(r"([0-9]{4})\-([0-9]{1,2})\-([0-9]{1,2})(?:T([0-9]{1,2}):([0-9]{1,2})(?::([0-9]{1,2})(?:\.(\d{1,4}))?)?(Z|([+-]\d{2}):?(\d{2})?)?)?(?=\W|$)".to_string())
});
static SLASH_DATE_FORMAT: LazyLock<JsRegex> =
    LazyLock::new(|| leak_re(r"([^\d]|^)([0-3]{0,1}[0-9]{1})[\/\.\-]([0-3]{0,1}[0-9]{1})(?:[\/\.\-]([0-9]{4}|[0-9]{2}))?(\W|$)".to_string(), "i"));
static WITHIN_OPTIONAL_PREFIX: LazyLock<JsRegex> = LazyLock::new(|| {
    bounded(format!("(?:(?:within|in|for)\\s*)?(?:(?:about|around|roughly|approximately|just)\\s*(?:~\\s*)?)?({})(?=\\W|$)", *TIME_UNITS_PATTERN))
});
static WITHIN_PREFIX: LazyLock<JsRegex> = LazyLock::new(|| {
    bounded(format!("(?:within|in|for)\\s*(?:(?:about|around|roughly|approximately|just)\\s*(?:~\\s*)?)?({})(?=\\W|$)", *TIME_UNITS_PATTERN))
});
static MONTH_NAME_LITTLE_ENDIAN: LazyLock<JsRegex> = LazyLock::new(|| {
    let ord = &*ORDINAL_NUMBER_PATTERN;
    bounded(format!(
        "(?:on\\s{{0,3}})?({ord})(?:\\s{{0,3}}(?:to|\\-|–|until|through|till)\\s{{0,3}}({ord}))?(?:-|/|\\s{{0,3}}(?:of)?\\s{{0,3}})({})(?:(?:-|/|,?\\s{{0,3}})({YEAR_PATTERN}(?!\\w)))?(?=\\W|$)",
        match_any_pattern(MONTH_DICTIONARY)
    ))
});
static MONTH_NAME_MIDDLE_ENDIAN: LazyLock<JsRegex> = LazyLock::new(|| {
    let ord = &*ORDINAL_NUMBER_PATTERN;
    bounded(format!(
        "({})(?:-|/|\\s*,?\\s*)({ord})(?!\\s*(?:am|pm))\\s*(?:(?:to|\\-)\\s*({ord})\\s*)?(?:(?:-|/|\\s*,\\s*|\\s+)({YEAR_PATTERN}))?(?=\\W|$)(?!\\:\\d)",
        match_any_pattern(MONTH_DICTIONARY)
    ))
});
static WEEKDAY: LazyLock<JsRegex> = LazyLock::new(|| {
    bounded(format!(
        "(?:(?:\\,|\\(|（)\\s*)?(?:on\\s*?)?(?:(this|last|past|next)\\s*)?({}|weekend|weekday)(?:\\s*(?:\\,|\\)|）))?(?:\\s*(?:of\\s*)?(this|last|past|next)\\s*week)?(?=\\W|$)",
        match_any_pattern(WEEKDAY_DICTIONARY)
    ))
});
static SLASH_MONTH_FORMAT: LazyLock<JsRegex> = LazyLock::new(|| bounded(r"([0-9]|0[1-9]|1[012])/([0-9]{4})".to_string()));
/// `primaryTimePattern("(^|\\s|T|\\b)", ENTimeExpressionParser.primaryPrefix(), .primarySuffix(), "i")`.
static TIME_PRIMARY: LazyLock<JsRegex> = LazyLock::new(|| {
    leak_re(
        r"(^|\s|T|\b)(?:(?:at|from)\s*)??(\d{1,4})(?:(?:\.|:|：)(\d{1,2})(?:(?::|：)(\d{2})(?:\.(\d{1,6}))?)?)?(?:\s*(a\.m\.|p\.m\.|am?|pm?))?(?:\s*(?:o\W*clock|at\s*night|in\s*the\s*(?:morning|afternoon)))?(?!/)(?=\W|$)".to_string(),
        "i",
    )
});
/// `followingTimePatten(ENTimeExpressionParser.followingPhase(), followingSuffix())`.
static TIME_FOLLOWING: LazyLock<JsRegex> = LazyLock::new(|| {
    leak_re(
        r"^(\s*(?:\-|–|~|〜|to|until|through|till|\?)\s*)(\d{1,4})(?:(?:\.|:|：)(\d{1,2})(?:(?:\.|:|：)(\d{1,2})(?:\.(\d{1,6}))?)?)?(?:\s*(a\.m\.|p\.m\.|am?|pm?))?(?!/)(?=\W|$)".to_string(),
        "i",
    )
});
static AGO: LazyLock<JsRegex> = LazyLock::new(|| bounded(format!("({})\\s{{0,5}}(?:ago|before|earlier)(?=\\W|$)", *TIME_UNITS_PATTERN)));
static LATER: LazyLock<JsRegex> =
    LazyLock::new(|| bounded(format!("({})\\s{{0,5}}(?:later|after|from now|henceforth|forward|out)(?=(?:\\W|$))", *TIME_UNITS_PATTERN)));
static YEAR_MONTH_NAME: LazyLock<JsRegex> = LazyLock::new(|| {
    let year = r"(?:[1-9][0-9]{0,3}\s{0,2}(?:BE|AD|BC|BCE|CE)|[1-9][0-9]{3})";
    bounded(format!("({year})(?:\\s*[-.\\/,]?\\s*|\\s+of\\s+)({})(?=[^\\s\\w]|\\s+[^0-9]|\\s+$|$)", match_any_pattern(MONTH_DICTIONARY)))
});
static CASUAL_DATE: LazyLock<JsRegex> =
    LazyLock::new(|| bounded(r"(now|today|tonight|tomorrow|overmorrow|tmr|tmrw|yesterday|last\s*night)(?=\W|$)".to_string()));
static CASUAL_TIME: LazyLock<JsRegex> =
    LazyLock::new(|| bounded(r"(?:this)?\s{0,3}(morning|afternoon|evening|night|midnight|midday|noon)(?=\W|$)".to_string()));
static END_OF_CURRENT_MONTH: LazyLock<JsRegex> = LazyLock::new(|| bounded(r"(?:last\s+day|end)\s+of\s+(?:the\s+)?month(?=\W|$)".to_string()));
static MONTH_NAME: LazyLock<JsRegex> = LazyLock::new(|| {
    bounded(format!("((?:in)\\s*)?({})\\s*(?:(?:,|-|of)?\\s*({YEAR_PATTERN})?)?(?=[^\\s\\w]|\\s+[^0-9]|\\s+$|$)", match_any_pattern(MONTH_DICTIONARY)))
});
static RELATIVE_DATE_FORMAT: LazyLock<JsRegex> =
    LazyLock::new(|| bounded(format!("(this|last|past|next|after\\s*this)\\s*({})(?=\\s*)(?=\\W|$)", match_any_pattern(TIME_UNIT_DICTIONARY))));
static CASUAL_RELATIVE: LazyLock<JsRegex> =
    LazyLock::new(|| bounded(format!("(this|last|past|next|after|\\+|-)\\s*({})(?=\\W|$)", *TIME_UNITS_PATTERN)));

pub(super) fn pattern(p: Parser, ctx: &Ctx) -> &'static JsRegex {
    match p {
        Parser::YearMonthDay => &YEAR_MONTH_DAY,
        Parser::IsoFormat => &ISO_FORMAT,
        Parser::SlashDateFormat => &SLASH_DATE_FORMAT,
        Parser::TimeUnitWithinFormat => {
            if ctx.forward_date {
                &WITHIN_OPTIONAL_PREFIX
            } else {
                &WITHIN_PREFIX
            }
        }
        Parser::MonthNameLittleEndian => &MONTH_NAME_LITTLE_ENDIAN,
        Parser::MonthNameMiddleEndian => &MONTH_NAME_MIDDLE_ENDIAN,
        Parser::Weekday => &WEEKDAY,
        Parser::SlashMonthFormat => &SLASH_MONTH_FORMAT,
        Parser::TimeExpression => &TIME_PRIMARY,
        Parser::TimeUnitAgoFormat => &AGO,
        Parser::TimeUnitLaterFormat => &LATER,
        Parser::YearMonthName => &YEAR_MONTH_NAME,
        Parser::CasualDate => &CASUAL_DATE,
        Parser::CasualTime => &CASUAL_TIME,
        Parser::EndOfCurrentMonth => &END_OF_CURRENT_MONTH,
        Parser::MonthName => &MONTH_NAME,
        Parser::RelativeDateFormat => &RELATIVE_DATE_FORMAT,
        Parser::TimeUnitCasualRelativeFormat => &CASUAL_RELATIVE,
    }
}

pub(super) fn extract(p: Parser, ctx: &Ctx, m: &mut Mt) -> Option<Out> {
    match p {
        Parser::SlashDateFormat => slash_date_format(ctx, m),
        Parser::TimeExpression => time_expression(ctx, m),
        _ => {
            // AbstractParserWithWordBoundaryChecking.extract: drop the boundary group
            let header_len = m.str(1).len();
            m.index += header_len;
            let full = m.full()[header_len..].to_string();
            m.g[0] = Some(full);
            if m.g.len() > 1 {
                m.g.remove(1);
            }
            match p {
                Parser::YearMonthDay => year_month_day(m),
                Parser::IsoFormat => iso_format(ctx, m),
                Parser::TimeUnitWithinFormat => within(ctx, m),
                Parser::MonthNameLittleEndian => month_name_little_endian(ctx, m),
                Parser::MonthNameMiddleEndian => month_name_middle_endian(ctx, m),
                Parser::Weekday => weekday(ctx, m),
                Parser::SlashMonthFormat => slash_month_format(ctx, m),
                Parser::TimeUnitAgoFormat => ago(ctx, m),
                Parser::TimeUnitLaterFormat => later(ctx, m),
                Parser::YearMonthName => year_month_name(ctx, m),
                Parser::CasualDate => casual_date(ctx, m),
                Parser::CasualTime => casual_time(ctx, m),
                Parser::EndOfCurrentMonth => end_of_current_month(ctx),
                Parser::MonthName => month_name(ctx, m),
                Parser::RelativeDateFormat => relative_date_format(ctx, m),
                Parser::TimeUnitCasualRelativeFormat => casual_relative(ctx, m),
                Parser::SlashDateFormat | Parser::TimeExpression => None,
            }
        }
    }
}

fn month_of(name: &str) -> f64 {
    lookup(MONTH_DICTIONARY, &name.to_lowercase()).map(f64::from).unwrap_or(f64::NAN)
}

// ---------------------------------------------------------------- ENYearMonthDayParser (strictMonthDateOrder = false)

fn year_month_day(m: &Mt) -> Option<Out> {
    let year = parse_int(m.str(1));
    let mut day = parse_int(m.str(4));
    let mut month = if m.get(3).is_some_and(|s| !s.is_empty()) { parse_int(m.str(3)) } else { month_of(m.str(2)) };
    if (month < 1.0 || month > 12.0) && (1.0..=12.0).contains(&day) {
        std::mem::swap(&mut month, &mut day);
    }
    if day < 1.0 || day > 31.0 {
        return None;
    }
    Some(Out::Known(vec![(C::Day, day), (C::Month, month), (C::Year, year)]))
}

// ---------------------------------------------------------------- ISOFormatParser

fn iso_format(ctx: &Ctx, m: &Mt) -> Option<Out> {
    let mut c = Comp::with_known(ctx.reference, &[(C::Year, parse_int(m.str(1))), (C::Month, parse_int(m.str(2))), (C::Day, parse_int(m.str(3)))]);
    if m.get(4).is_some() {
        c.assign(C::Hour, parse_int(m.str(4)));
        c.assign(C::Minute, parse_int(m.str(5)));
        if m.get(6).is_some() {
            c.assign(C::Second, parse_int(m.str(6)));
        }
        if m.get(7).is_some() {
            c.assign(C::Millisecond, parse_int(m.str(7)));
        }
        if m.get(8).is_some() {
            // The Zulu time zone (Z) is equivalent to UTC
            let mut offset = 0.0;
            if m.get(9).is_some_and(|s| !s.is_empty()) {
                let hour_offset = parse_int(m.str(9));
                let minute_offset = if m.get(10).is_some() { parse_int(m.str(10)) } else { 0.0 };
                offset = hour_offset * 60.0;
                if offset < 0.0 {
                    offset -= minute_offset;
                } else {
                    offset += minute_offset;
                }
            }
            c.assign(C::TimezoneOffset, offset);
        }
    }
    c.add_tag("parser/ISOFormatParser");
    Some(Out::Comp(c))
}

// ---------------------------------------------------------------- SlashDateFormatParser (littleEndian = false)

fn slash_date_format(ctx: &Ctx, m: &Mt) -> Option<Out> {
    // Because of how pattern is executed on remaining text, the character before the match could still be a number
    let index = m.index + m.str(1).len();
    let index_end = m.index + m.full().len() - m.str(5).len();
    if index > 0 {
        let before = js_substring(ctx.text, 0, index);
        if crate::js_re!(r"\d/?$").test(before) {
            return None;
        }
    }
    if index_end < ctx.text.len() {
        let after = js_substring_from(ctx.text, index_end);
        if crate::js_re!(r"^/?\d").test(after) {
            return None;
        }
    }
    let text = js_substring(ctx.text, index, index_end);
    // '1.12', '1.12.12' is more like a version numbers
    if crate::js_re!(r"^\d\.\d$").test(text) || crate::js_re!(r"^\d\.\d{1,2}\.\d{1,2}\s*$").test(text) {
        return None;
    }
    // MM/dd -> OK, MM.dd -> NG
    if m.get(4).is_none_or(str::is_empty) && !text.contains('/') {
        return None;
    }
    let mut result = ctx.result(index, text);
    let mut month = parse_int(m.str(2));
    let mut day = parse_int(m.str(3));
    if month > 12.0 {
        if (1.0..=12.0).contains(&day) && month <= 31.0 {
            std::mem::swap(&mut day, &mut month);
        } else {
            return None;
        }
    }
    if day < 1.0 || day > 31.0 {
        return None;
    }
    result.start.assign(C::Day, day);
    result.start.assign(C::Month, month);
    if m.get(4).is_some_and(|s| !s.is_empty()) {
        let year = most_likely_ad_year(parse_int(m.str(4)));
        result.start.assign(C::Year, year);
    } else {
        let year = year_closest_to_ref(ctx.ref_date(), day, month);
        result.start.imply(C::Year, year);
    }
    result.add_tag("parser/SlashDateFormatParser");
    Some(Out::Res(result))
}

// ---------------------------------------------------------------- ENTimeUnitWithinFormatParser (strictMode = false)

fn within(ctx: &Ctx, m: &Mt) -> Option<Out> {
    // Exclude "for the unit" phases, e.g. "for the year"
    if crate::js_re!(r"^for\s*the\s*\w+", "i").test(m.full()) {
        return None;
    }
    let units = parse_duration(m.str(1))?;
    Some(Out::Comp(relative_from_reference(ctx.reference, units)))
}

// ---------------------------------------------------------------- ENMonthNameLittleEndianParser

fn month_name_little_endian(ctx: &Ctx, m: &mut Mt) -> Option<Out> {
    let mut result = ctx.result(m.index, m.full());
    let month = month_of(m.str(3));
    let day = parse_ordinal_number_pattern(m.str(1));
    if day > 31.0 {
        // e.g. "[96 Aug]" => "9[6 Aug]", we need to shift away from the next number
        m.index += m.str(1).len();
        return None;
    }
    result.start.assign(C::Month, month);
    result.start.assign(C::Day, day);
    if m.get(4).is_some_and(|s| !s.is_empty()) {
        result.start.assign(C::Year, parse_year(m.str(4)));
    } else {
        let year = year_closest_to_ref(ctx.ref_date(), day, month);
        result.start.imply(C::Year, year);
    }
    if m.get(2).is_some_and(|s| !s.is_empty()) {
        let end_date = parse_ordinal_number_pattern(m.str(2));
        let mut end = result.start.cloned();
        end.assign(C::Day, end_date);
        result.end = Some(end);
    }
    Some(Out::Res(result))
}

// ---------------------------------------------------------------- ENMonthNameMiddleEndianParser (shouldSkipYearLikeDate = false)

fn month_name_middle_endian(ctx: &Ctx, m: &Mt) -> Option<Out> {
    let month = month_of(m.str(1));
    let day = parse_ordinal_number_pattern(m.str(2));
    if day > 31.0 {
        return None;
    }
    let mut c = Comp::with_known(ctx.reference, &[(C::Day, day), (C::Month, month)]);
    c.add_tag("parser/ENMonthNameMiddleEndianParser");
    if m.get(4).is_some_and(|s| !s.is_empty()) {
        c.assign(C::Year, parse_year(m.str(4)));
    } else {
        let year = year_closest_to_ref(ctx.ref_date(), day, month);
        c.imply(C::Year, year);
    }
    if m.get(3).is_none_or(str::is_empty) {
        return Some(Out::Comp(c));
    }
    // Text can be 'range' value. Such as 'January 12 - 13, 2012'
    let end_date = parse_ordinal_number_pattern(m.str(3));
    let mut result = ctx.result(m.index, m.full());
    let mut end = c.cloned();
    end.assign(C::Day, end_date);
    result.start = c;
    result.end = Some(end);
    Some(Out::Res(result))
}

// ---------------------------------------------------------------- ENWeekdayParser

const SUNDAY: f64 = 0.0;
const MONDAY: f64 = 1.0;
const FRIDAY: f64 = 5.0;
const SATURDAY: f64 = 6.0;

#[derive(Clone, Copy, PartialEq)]
enum Modifier {
    This,
    Next,
    Last,
}

fn weekday(ctx: &Ctx, m: &Mt) -> Option<Out> {
    let prefix = m.get(1).filter(|s| !s.is_empty());
    let postfix = m.get(3).filter(|s| !s.is_empty());
    let modifier_word = prefix.or(postfix).unwrap_or("").to_lowercase();
    let modifier = match modifier_word.as_str() {
        "last" | "past" => Some(Modifier::Last),
        "next" => Some(Modifier::Next),
        "this" => Some(Modifier::This),
        _ => None,
    };
    let weekday_word = m.str(2).to_lowercase();
    let weekday: f64 = if let Some(w) = lookup(WEEKDAY_DICTIONARY, &weekday_word) {
        w as f64
    } else if weekday_word == "weekend" {
        // 'This/next weekend' means the coming Saturday, 'last weekend' means last Sunday.
        if modifier == Some(Modifier::Last) { SUNDAY } else { SATURDAY }
    } else if weekday_word == "weekday" {
        let ref_weekday = jd::day(ctx.reference.adjusted());
        if ref_weekday == SUNDAY || ref_weekday == SATURDAY {
            if modifier == Some(Modifier::Last) { FRIDAY } else { MONDAY }
        } else {
            let w = ref_weekday as i64 - 1;
            let w = if modifier == Some(Modifier::Last) { w - 1 } else { w + 1 };
            (w % 5 + 1) as f64
        }
    } else {
        return None;
    };
    Some(Out::Comp(components_at_weekday(ctx.reference, weekday, modifier)))
}

/// `createParsingComponentsAtWeekday(reference, weekday, modifier)`.
fn components_at_weekday(reference: Refz, weekday: f64, modifier: Option<Modifier>) -> Comp {
    let ref_date = reference.adjusted();
    let days = days_to_weekday(ref_date, weekday, modifier);
    let mut c = Comp::new(reference);
    c.add_duration_as_implied(Dur::days(days));
    c.assign(C::Weekday, weekday);
    c
}

/// `getDaysToWeekday(refDate, weekday, modifier)`.
fn days_to_weekday(ref_date: f64, weekday: f64, modifier: Option<Modifier>) -> f64 {
    let ref_weekday = jd::day(ref_date);
    match modifier {
        Some(Modifier::This) => days_forward_to_weekday(ref_date, weekday),
        Some(Modifier::Last) => backward_days_to_weekday(ref_date, weekday),
        Some(Modifier::Next) => {
            // From Sunday, the next Sunday is 7 days later.
            if ref_weekday == SUNDAY {
                return if weekday == SUNDAY { 7.0 } else { weekday };
            }
            // From Saturday, the next Saturday is 7 days later, the next Sunday is 8-days later.
            if ref_weekday == SATURDAY {
                if weekday == SATURDAY {
                    return 7.0;
                }
                if weekday == SUNDAY {
                    return 8.0;
                }
                return 1.0 + weekday;
            }
            // From weekdays, next Mon is the following week's Mon, next Tues the following week's Tues, and so on...
            if weekday < ref_weekday && weekday != SUNDAY {
                days_forward_to_weekday(ref_date, weekday)
            } else {
                days_forward_to_weekday(ref_date, weekday) + 7.0
            }
        }
        None => days_to_weekday_closest(ref_date, weekday),
    }
}

fn days_to_weekday_closest(ref_date: f64, weekday: f64) -> f64 {
    let backward = backward_days_to_weekday(ref_date, weekday);
    let forward = days_forward_to_weekday(ref_date, weekday);
    if forward < -backward { forward } else { backward }
}

/// `getDaysForwardToWeekday(refDate, weekday)`.
pub(super) fn days_forward_to_weekday(ref_date: f64, weekday: f64) -> f64 {
    let ref_weekday = jd::day(ref_date);
    let mut forward = weekday - ref_weekday;
    if forward < 0.0 {
        forward += 7.0;
    }
    forward
}

fn backward_days_to_weekday(ref_date: f64, weekday: f64) -> f64 {
    let ref_weekday = jd::day(ref_date);
    let mut backward = weekday - ref_weekday;
    if backward >= 0.0 {
        backward -= 7.0;
    }
    backward
}

// ---------------------------------------------------------------- ENSlashMonthFormatParser

fn slash_month_format(ctx: &Ctx, m: &Mt) -> Option<Out> {
    // Do not extract a month/year suffix from an invalid numeric date (e.g. "50/6/2018").
    if crate::js_re!(r"\d\/?$").test(js_substring(ctx.text, 0, m.index)) {
        return None;
    }
    let year = parse_int(m.str(2));
    let month = parse_int(m.str(1));
    let mut c = ctx.components();
    c.imply(C::Day, 1.0).assign(C::Month, month).assign(C::Year, year);
    Some(Out::Comp(c))
}

// ---------------------------------------------------------------- ENTimeExpressionParser (AbstractTimeExpressionParser, strictMode = false)

const HOUR_GROUP: usize = 2;
const MINUTE_GROUP: usize = 3;
const SECOND_GROUP: usize = 4;
const MILLI_SECOND_GROUP: usize = 5;
const AM_PM_HOUR_GROUP: usize = 6;

fn time_expression(ctx: &Ctx, m: &mut Mt) -> Option<Out> {
    let Some(start) = primary_time_components(ctx, m) else {
        // If the match seem like a year e.g. "2013.12:...", then skips the year part and try matching again.
        if crate::js_re!(r"^\d{4}").test(m.full()) {
            m.index += 4;
            return None;
        }
        m.index += m.full().len();
        return None;
    };
    let g1 = m.str(1).len();
    let index = m.index + g1;
    let text = m.full()[g1..].to_string();
    let mut result = super::Res::new(ctx.reference, index, text, Some(start), None);
    m.index += m.full().len();

    let remaining = js_substring_from(ctx.text, m.index);
    let following = TIME_FOLLOWING.exec(remaining);

    // Pattern "456-12", "2022-12" should not be time without proper context
    if let Some(f) = &following
        && crate::js_re!(r"^\d{3,4}").test(&result.text)
    {
        if crate::js_re!(r"^\s*([+-])\s*\d{2,4}$").test(f.full()) {
            return None;
        }
        if crate::js_re!(r"^\s*([+-])\s*\d{2}\W\d{2}").test(f.full()) {
            return None;
        }
    }
    let Some(f) = following.filter(|f| !crate::js_re!(r"^\s*([+-])\s*\d{3,4}$").test(f.full())) else {
        // Pattern "YY.YY -XXXX" is more like timezone offset
        return without_following_pattern(result).map(Out::Res);
    };
    let fm = Mt { index: f.index, g: f.groups.clone() };
    result.end = following_time_components(ctx, &fm, &mut result);
    if result.end.is_some() {
        result.text.push_str(f.full());
    }
    with_following_pattern(result).map(Out::Res)
}

/// `ENTimeExpressionParser.extractPrimaryTimeComponents` over the abstract one.
fn primary_time_components(ctx: &Ctx, m: &Mt) -> Option<Comp> {
    let mut c = abstract_primary_time_components(ctx, m)?;
    let full = m.full();
    if full.ends_with("night") {
        let hour = c.n(C::Hour);
        if (6.0..12.0).contains(&hour) {
            c.assign(C::Hour, c.n(C::Hour) + 12.0);
            c.assign(C::Meridiem, PM);
        } else if hour < 6.0 {
            c.assign(C::Meridiem, AM);
        }
    }
    if full.ends_with("afternoon") {
        c.assign(C::Meridiem, PM);
        let hour = c.n(C::Hour);
        if (0.0..=6.0).contains(&hour) {
            c.assign(C::Hour, c.n(C::Hour) + 12.0);
        }
    }
    if full.ends_with("morning") {
        c.assign(C::Meridiem, AM);
        let hour = c.n(C::Hour);
        if hour < 12.0 {
            c.assign(C::Hour, c.n(C::Hour));
        }
    }
    c.add_tag("parser/ENTimeExpressionParser");
    Some(c)
}

fn abstract_primary_time_components(ctx: &Ctx, m: &Mt) -> Option<Comp> {
    let mut c = ctx.components();
    let mut minute = 0.0;
    let mut meridiem: Option<f64> = None;

    // ----- Hours
    let mut hour = parse_int(m.str(HOUR_GROUP));
    if hour > 100.0 {
        // When time is like '2019', it is more likely a year. Especially if there is no minute part and no am/pm.
        if m.str(HOUR_GROUP).len() == 4 && m.get(MINUTE_GROUP).is_none() && m.get(AM_PM_HOUR_GROUP).is_none_or(str::is_empty) {
            return None;
        }
        if m.get(MINUTE_GROUP).is_some() {
            return None;
        }
        minute = hour % 100.0;
        hour = (hour / 100.0).floor();
    }
    if hour > 24.0 {
        return None;
    }

    // ----- Minutes
    if let Some(mg) = m.get(MINUTE_GROUP) {
        if mg.len() == 1 && m.get(AM_PM_HOUR_GROUP).is_none_or(str::is_empty) {
            // Skip single digit minute e.g. "at 1.1 xx"
            return None;
        }
        minute = parse_int(mg);
    }
    if minute >= 60.0 {
        return None;
    }
    if hour > 12.0 {
        meridiem = Some(PM);
    }

    // ----- AM & PM
    if let Some(ap) = m.get(AM_PM_HOUR_GROUP) {
        if hour > 12.0 {
            return None;
        }
        let ampm = ap.chars().next().map(|ch| ch.to_lowercase().to_string()).unwrap_or_default();
        if ampm == "a" {
            meridiem = Some(AM);
            if hour == 12.0 {
                hour = 0.0;
            }
        }
        if ampm == "p" {
            meridiem = Some(PM);
            if hour != 12.0 {
                hour += 12.0;
            }
        }
    }

    c.assign(C::Hour, hour);
    c.assign(C::Minute, minute);
    match meridiem {
        Some(v) => {
            c.assign(C::Meridiem, v);
        }
        None => {
            if hour < 12.0 {
                c.imply(C::Meridiem, AM);
            } else {
                c.imply(C::Meridiem, PM);
            }
        }
    }

    // ----- Millisecond
    if let Some(ms) = m.get(MILLI_SECOND_GROUP) {
        let millisecond = parse_int(&ms.chars().take(3).collect::<String>());
        if millisecond >= 1000.0 {
            return None;
        }
        c.assign(C::Millisecond, millisecond);
    }

    // ----- Second
    if let Some(s) = m.get(SECOND_GROUP) {
        let second = parse_int(s);
        if second >= 60.0 {
            return None;
        }
        c.assign(C::Second, second);
    }
    Some(c)
}

/// `extractFollowingTimeComponents` (abstract, then the EN tag).
fn following_time_components(ctx: &Ctx, m: &Mt, result: &mut super::Res) -> Option<Comp> {
    let mut c = ctx.components();

    // ----- Millisecond
    if let Some(ms) = m.get(MILLI_SECOND_GROUP) {
        let millisecond = parse_int(&ms.chars().take(3).collect::<String>());
        if millisecond >= 1000.0 {
            return None;
        }
        c.assign(C::Millisecond, millisecond);
    }

    // ----- Second
    if let Some(s) = m.get(SECOND_GROUP) {
        let second = parse_int(s);
        if second >= 60.0 {
            return None;
        }
        c.assign(C::Second, second);
    }

    let mut hour = parse_int(m.str(HOUR_GROUP));
    let mut minute = 0.0;
    let mut meridiem = -1.0;

    // ----- Minute
    if let Some(mg) = m.get(MINUTE_GROUP) {
        minute = parse_int(mg);
    } else if hour > 100.0 {
        minute = hour % 100.0;
        hour = (hour / 100.0).floor();
    }
    if minute >= 60.0 || hour > 24.0 {
        return None;
    }
    if hour >= 12.0 {
        meridiem = PM;
    }

    // ----- AM & PM
    if let Some(ap) = m.get(AM_PM_HOUR_GROUP) {
        if hour > 12.0 {
            return None;
        }
        let ampm = ap.chars().next().map(|ch| ch.to_lowercase().to_string()).unwrap_or_default();
        if ampm == "a" {
            meridiem = AM;
            if hour == 12.0 {
                hour = 0.0;
                if !c.is_certain(C::Day) {
                    c.add_duration_as_implied(Dur::days(1.0));
                }
            }
        }
        if ampm == "p" {
            meridiem = PM;
            if hour != 12.0 {
                hour += 12.0;
            }
        }
        if !result.start.is_certain(C::Meridiem) {
            if meridiem == AM {
                result.start.imply(C::Meridiem, AM);
                if result.start.get(C::Hour) == Some(12.0) {
                    result.start.assign(C::Hour, 0.0);
                }
            } else {
                result.start.imply(C::Meridiem, PM);
                if result.start.get(C::Hour) != Some(12.0) {
                    let h = result.start.n(C::Hour);
                    result.start.assign(C::Hour, h + 12.0);
                }
            }
        }
    }

    c.assign(C::Hour, hour);
    c.assign(C::Minute, minute);

    if meridiem >= 0.0 {
        c.assign(C::Meridiem, meridiem);
    } else {
        let start_at_pm = result.start.is_certain(C::Meridiem) && result.start.n(C::Hour) > 12.0;
        if start_at_pm {
            if result.start.n(C::Hour) - 12.0 > hour {
                // 10pm - 1 (am)
                c.imply(C::Meridiem, AM);
            } else if hour <= 12.0 {
                c.assign(C::Hour, hour + 12.0);
                c.assign(C::Meridiem, PM);
            }
        } else if hour > 12.0 {
            c.imply(C::Meridiem, PM);
        } else if hour <= 12.0 {
            c.imply(C::Meridiem, AM);
        }
    }

    if c.date() < result.start.date() {
        c.add_duration_as_implied(Dur::days(1.0));
    }
    c.add_tag("parser/ENTimeExpressionParser");
    Some(c)
}

fn without_following_pattern(result: super::Res) -> Option<super::Res> {
    let text = result.text.as_str();
    // Single digit (e.g "1") should not be counted as time expression (without proper context)
    if crate::js_re!(r"^\d$").test(text) {
        return None;
    }
    // Three or more digit (e.g. "203", "2014") should not be counted as time expression (without proper context)
    if crate::js_re!(r"^\d\d\d+$").test(text) {
        return None;
    }
    // Instead of "am/pm", it ends with "a" or "p" (e.g "1a", "123p"), this seems unlikely
    if crate::js_re!(r"\d[apAP]$").test(text) {
        return None;
    }
    // If it ends only with numbers or dots
    if let Some(ending) = crate::js_re!(r"[^\d:.](\d[\d.]+)$").exec(text) {
        let ending_numbers = ending.str(1);
        // If it ends only with dot single digit, e.g. "at 1.2"
        if ending_numbers.contains('.') && !crate::js_re!(r"\d(\.\d{2})+$").test(ending_numbers) {
            return None;
        }
        // If it ends only with numbers above 24, e.g. "at 25"
        if parse_int(ending_numbers) > 24.0 {
            return None;
        }
    }
    Some(result)
}

fn with_following_pattern(result: super::Res) -> Option<super::Res> {
    let text = result.text.as_str();
    if crate::js_re!(r"^\d+-\d+$").test(text) {
        return None;
    }
    // If it ends only with numbers or dots
    if let Some(ending) = crate::js_re!(r"[^\d:.](\d[\d.]+)\s*-\s*(\d[\d.]+)$").exec(text) {
        let starting_numbers = ending.str(1);
        let ending_numbers = ending.str(2);
        // If it ends only with dot single digit, e.g. "at 1.2"
        if ending_numbers.contains('.') && !crate::js_re!(r"\d(\.\d{2})+$").test(ending_numbers) {
            return None;
        }
        // If it ends only with numbers above 24, e.g. "at 25"
        if parse_int(ending_numbers) > 24.0 || parse_int(starting_numbers) > 24.0 {
            return None;
        }
    }
    Some(result)
}

// ---------------------------------------------------------------- ENTimeUnitAgoFormatParser / ENTimeUnitLaterFormatParser (strictMode = false)

fn ago(ctx: &Ctx, m: &Mt) -> Option<Out> {
    let duration = parse_duration(m.str(1))?;
    Some(Out::Comp(relative_from_reference(ctx.reference, duration.reversed())))
}

fn later(ctx: &Ctx, m: &Mt) -> Option<Out> {
    let units = parse_duration(m.str(1))?;
    Some(Out::Comp(relative_from_reference(ctx.reference, units)))
}

// ---------------------------------------------------------------- ENYearMonthNameParser

fn year_month_name(ctx: &Ctx, m: &Mt) -> Option<Out> {
    let year = parse_year(m.str(1));
    let month = month_of(m.str(2));
    let mut result = ctx.result(m.index, m.full());
    result.start.imply(C::Day, 1.0);
    result.start.assign(C::Month, month);
    result.start.assign(C::Year, year);
    result.start.add_tag("parser/ENYearMonthNameParser");
    Some(Out::Res(result))
}

// ---------------------------------------------------------------- ENCasualDateParser (common/casualReferences.ts)

fn casual_date(ctx: &Ctx, m: &Mt) -> Option<Out> {
    let mut target = ctx.ref_date();
    let lower = m.full().to_lowercase();
    let reference = ctx.reference;
    let mut c = match lower.as_str() {
        "now" => ref_now(reference),
        "today" => ref_today(reference),
        "yesterday" => {
            let mut c = the_day_after(reference, -1.0);
            c.add_tag("casualReference/yesterday");
            c
        }
        "tomorrow" | "tmr" | "tmrw" => {
            let mut c = the_day_after(reference, 1.0);
            c.add_tag("casualReference/tomorrow");
            c
        }
        "tonight" => ref_tonight(reference),
        "overmorrow" => the_day_after(reference, 2.0),
        _ => {
            let mut c = ctx.components();
            if crate::js_re!(r"last\s*night").test(&lower) {
                if jd::hours(target) > 6.0 {
                    target = jd::set_date(target, jd::date(target) - 1.0);
                }
                assign_similar_date(&mut c, target);
                c.imply(C::Hour, 0.0);
            }
            c
        }
    };
    c.add_tag("parser/ENCasualDateParser");
    Some(Out::Comp(c))
}

fn ref_now(reference: Refz) -> Comp {
    let target = reference.adjusted();
    let mut c = Comp::new(reference);
    assign_similar_date(&mut c, target);
    super::assign_similar_time(&mut c, target);
    c.assign(C::TimezoneOffset, reference.tz_offset());
    c.add_tag("casualReference/now");
    c
}

fn ref_today(reference: Refz) -> Comp {
    let target = reference.adjusted();
    let mut c = Comp::new(reference);
    assign_similar_date(&mut c, target);
    super::imply_similar_time(&mut c, target);
    c.delete(&[C::Meridiem]);
    c.add_tag("casualReference/today");
    c
}

/// `theDayAfter(reference, nDays)` (`theDayBefore` is this with -n).
fn the_day_after(reference: Refz, n_days: f64) -> Comp {
    let target = reference.adjusted();
    let mut c = Comp::new(reference);
    let new_date = jd::set_date(target, jd::date(target) + n_days);
    assign_similar_date(&mut c, new_date);
    super::imply_similar_time(&mut c, new_date);
    c.delete(&[C::Meridiem]);
    c
}

fn ref_tonight(reference: Refz) -> Comp {
    let target = reference.adjusted();
    let mut c = Comp::new(reference);
    assign_similar_date(&mut c, target);
    c.imply(C::Hour, 22.0);
    c.imply(C::Meridiem, PM);
    c.add_tag("casualReference/tonight");
    c
}

// ---------------------------------------------------------------- ENCasualTimeParser

fn casual_time(ctx: &Ctx, m: &Mt) -> Option<Out> {
    let reference = ctx.reference;
    let mut c = match m.str(1).to_lowercase().as_str() {
        "afternoon" => {
            let mut c = Comp::new(reference);
            c.imply(C::Meridiem, PM).imply(C::Hour, 15.0).imply(C::Minute, 0.0).imply(C::Second, 0.0).imply(C::Millisecond, 0.0);
            c.add_tag("casualReference/afternoon");
            c
        }
        "evening" | "night" => {
            let mut c = Comp::new(reference);
            c.imply(C::Meridiem, PM).imply(C::Hour, 20.0);
            c.add_tag("casualReference/evening");
            c
        }
        "midnight" => {
            let mut c = Comp::new(reference);
            if jd::hours(reference.adjusted()) > 2.0 {
                // Unless it's very early morning (0~2AM), we assume the midnight is the coming midnight.
                c.add_duration_as_implied(Dur::days(1.0));
            }
            c.assign(C::Hour, 0.0).imply(C::Minute, 0.0).imply(C::Second, 0.0).imply(C::Millisecond, 0.0);
            c.add_tag("casualReference/midnight");
            c
        }
        "morning" => {
            let mut c = Comp::new(reference);
            c.imply(C::Meridiem, AM).imply(C::Hour, 6.0).imply(C::Minute, 0.0).imply(C::Second, 0.0).imply(C::Millisecond, 0.0);
            c.add_tag("casualReference/morning");
            c
        }
        "noon" | "midday" => {
            let mut c = Comp::new(reference);
            c.imply(C::Meridiem, AM).assign(C::Hour, 12.0).imply(C::Minute, 0.0).imply(C::Second, 0.0).imply(C::Millisecond, 0.0);
            c.add_tag("casualReference/noon");
            c
        }
        _ => return None,
    };
    c.add_tag("parser/ENCasualTimeParser");
    Some(Out::Comp(c))
}

// ---------------------------------------------------------------- ENEndOfCurrentMonthParser

fn end_of_current_month(ctx: &Ctx) -> Option<Out> {
    let target = ctx.reference.adjusted();
    let year = jd::year(target);
    let month = jd::month(target) + 1.0;
    let last_day = jd::date(jd::local(year, month, 0.0, 0.0, 0.0, 0.0, 0.0));
    let mut c = ctx.components();
    c.assign(C::Day, last_day);
    c.assign(C::Month, month);
    c.assign(C::Year, year);
    c.add_tag("parser/ENEndOfCurrentMonthParser");
    Some(Out::Comp(c))
}

// ---------------------------------------------------------------- ENMonthNameParser

fn month_name(ctx: &Ctx, m: &Mt) -> Option<Out> {
    let month_name = m.str(2).to_lowercase();
    // skip some unlikely words "jan", "mar", ..
    if crate::js::js_len(m.full()) <= 3 && lookup(FULL_MONTH_NAME_DICTIONARY, &month_name).is_none() {
        return None;
    }
    let mut result = ctx.result_to(m.index + m.str(1).len(), m.index + m.full().len());
    result.start.imply(C::Day, 1.0);
    result.start.add_tag("parser/ENMonthNameParser");
    let month = month_of(&month_name);
    result.start.assign(C::Month, month);
    if m.get(3).is_some_and(|s| !s.is_empty()) {
        result.start.assign(C::Year, parse_year(m.str(3)));
    } else {
        let year = year_closest_to_ref(ctx.ref_date(), 1.0, month);
        result.start.imply(C::Year, year);
    }
    Some(Out::Res(result))
}

// ---------------------------------------------------------------- ENRelativeDateFormatParser

fn relative_date_format(ctx: &Ctx, m: &Mt) -> Option<Out> {
    let modifier = m.str(1).to_lowercase();
    let unit_word = m.str(2).to_lowercase();
    let unit = lookup(TIME_UNIT_DICTIONARY, &unit_word)?;

    if modifier == "next" || modifier.starts_with("after") {
        return Some(Out::Comp(relative_from_reference(ctx.reference, Dur::one(unit, 1.0))));
    }
    if modifier == "last" || modifier == "past" {
        return Some(Out::Comp(relative_from_reference(ctx.reference, Dur::one(unit, -1.0))));
    }

    let mut c = ctx.components();
    let mut date = ctx.reference.instant;
    if crate::js_re!(r"week", "i").test(&unit_word) {
        // This week
        date = jd::set_date(date, jd::date(date) - jd::day(date));
        c.imply(C::Day, jd::date(date));
        c.imply(C::Month, jd::month(date) + 1.0);
        c.imply(C::Year, jd::year(date));
    } else if crate::js_re!(r"month", "i").test(&unit_word) {
        // This month
        date = jd::set_date(date, 1.0);
        c.imply(C::Day, jd::date(date));
        c.assign(C::Year, jd::year(date));
        c.assign(C::Month, jd::month(date) + 1.0);
    } else if crate::js_re!(r"year", "i").test(&unit_word) {
        // This year
        date = jd::set_date(date, 1.0);
        date = jd::set_month(date, 0.0);
        c.imply(C::Day, jd::date(date));
        c.imply(C::Month, jd::month(date) + 1.0);
        c.assign(C::Year, jd::year(date));
    }
    Some(Out::Comp(c))
}

// ---------------------------------------------------------------- ENTimeUnitCasualRelativeFormatParser (allowAbbreviations = true)

fn casual_relative(ctx: &Ctx, m: &Mt) -> Option<Out> {
    let prefix = m.str(1).to_lowercase();
    let mut duration = parse_duration(m.str(2))?;
    if matches!(prefix.as_str(), "last" | "past" | "-") {
        duration = duration.reversed();
    }
    Some(Out::Comp(relative_from_reference(ctx.reference, duration)))
}
