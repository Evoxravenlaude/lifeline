//! Port of chrono-node's refiners for the casual English configuration (`src/common/refiners/*`,
//! `src/locales/en/refiners/*`, `src/common/abstractRefiners.ts`, `src/calculation/mergingCalculation.ts`).

use super::constants::{parse_duration, parse_year, YEAR_PATTERN};
use super::jsdate as jd;
use super::parsers::days_forward_to_weekday;
use super::{
    add_duration, assign_similar_date, imply_similar_date, js_substring, js_substring_from, relative_from_reference, year_closest_to_ref, Comp, Component as C, Ctx, Dur, Refz, Res, PM,
};
use crate::js::{js_len, js_trim, JsRegex};
use std::sync::LazyLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Refiner {
    EndOfPeriod,
    OverlapRemoval,
    MergeRelativeAfterDate,
    MergeRelativeFollowByDate,
    ExtractTimezoneOffset,
    MergeWeekdayComponent,
    MergeDateTime,
    ExtractTimezoneAbbr,
    ForwardDate,
    UnlikelyFormatFilter,
    ExtractYearSuffix,
    MergeDateRange,
    EnUnlikelyFormatFilter,
}

/// The casual configuration's refiners, in the order chrono applies them.
pub(super) const REFINERS: &[Refiner] = &[
    Refiner::EndOfPeriod,
    Refiner::OverlapRemoval,
    Refiner::MergeRelativeAfterDate,
    Refiner::MergeRelativeFollowByDate,
    Refiner::OverlapRemoval,
    Refiner::ExtractTimezoneOffset,
    Refiner::MergeWeekdayComponent,
    Refiner::MergeDateTime,
    Refiner::ExtractTimezoneAbbr,
    Refiner::OverlapRemoval,
    Refiner::ForwardDate,
    Refiner::UnlikelyFormatFilter,
    Refiner::MergeDateTime,
    Refiner::ExtractYearSuffix,
    Refiner::MergeDateRange,
    Refiner::EnUnlikelyFormatFilter,
];

pub(super) fn refine(r: Refiner, ctx: &Ctx, results: Vec<Res>) -> Vec<Res> {
    match r {
        Refiner::EndOfPeriod => end_of_period(ctx, results),
        Refiner::OverlapRemoval => overlap_removal(results),
        Refiner::MergeRelativeAfterDate => merging(ctx, results, merge_relative_after_date_should, merge_relative_after_date),
        Refiner::MergeRelativeFollowByDate => merging(ctx, results, merge_relative_follow_by_date_should, merge_relative_follow_by_date),
        Refiner::ExtractTimezoneOffset => extract_timezone_offset(ctx, results),
        Refiner::MergeWeekdayComponent => merging(ctx, results, merge_weekday_should, merge_weekday),
        Refiner::MergeDateTime => merging(ctx, results, merge_date_time_should, merge_date_time),
        Refiner::ExtractTimezoneAbbr => extract_timezone_abbr(ctx, results),
        Refiner::ForwardDate => forward_date(ctx, results),
        Refiner::UnlikelyFormatFilter => results.into_iter().filter(unlikely_format_valid).collect(),
        Refiner::ExtractYearSuffix => extract_year_suffix(ctx, results),
        Refiner::MergeDateRange => merging(ctx, results, merge_date_range_should, merge_date_range),
        Refiner::EnUnlikelyFormatFilter => results.into_iter().filter(|r| en_unlikely_format_valid(ctx, r)).collect(),
    }
}

// ---------------------------------------------------------------- MergingRefiner

type ShouldMerge = fn(&str, &Res, &Res) -> bool;
type Merge = fn(&str, Res, Res) -> Res;

/// `MergingRefiner.refine`.
fn merging(ctx: &Ctx, results: Vec<Res>, should: ShouldMerge, merge: Merge) -> Vec<Res> {
    if results.len() < 2 {
        return results;
    }
    let mut merged = Vec::new();
    let mut iter = results.into_iter();
    let mut cur = iter.next().unwrap();
    for next in iter {
        let between = js_substring(ctx.text, cur.index + cur.text.len(), next.index).to_string();
        if !should(&between, &cur, &next) {
            merged.push(cur);
            cur = next;
        } else {
            cur = merge(&between, cur, next);
        }
    }
    merged.push(cur);
    merged
}

// ---------------------------------------------------------------- ENEndOfPeriodRefiner

fn modifier_offset(modifier: &str) -> f64 {
    if modifier == "next" {
        1.0
    } else if modifier == "last" || modifier == "past" {
        -1.0
    } else {
        0.0
    }
}

fn end_of_period(ctx: &Ctx, mut results: Vec<Res>) -> Vec<Res> {
    for result in results.iter_mut() {
        let Some(prefix) = crate::js_re!(r"\b(?:last\s+day|end)\s+of\s+(?:the\s+)?$", "i").exec(js_substring(ctx.text, 0, result.index)) else {
            continue;
        };
        let prefix = prefix.full().to_string();
        if let Some(rel) = crate::js_re!(r"^(this|last|past|next)\s*(week|month|year)$", "i").exec(&result.text) {
            let modifier = rel.str(1).to_lowercase();
            move_to_end_of_relative_period(ctx, result, &modifier, &rel.str(2).to_lowercase());
        } else if result.start.is_certain(C::Month) && !result.start.is_certain(C::Day) {
            move_to_end_of_month(ctx, result);
        } else {
            continue;
        }
        // The end of a period is a whole day like a named month, and the reference offset is wrong across a DST change
        result.start.imply(C::Hour, 12.0);
        result.start.imply(C::Minute, 0.0);
        result.start.imply(C::Second, 0.0);
        result.start.imply(C::Millisecond, 0.0);
        if !result.start.is_certain(C::TimezoneOffset) {
            result.start.delete(&[C::TimezoneOffset]);
        }
        result.index -= prefix.len();
        result.text = format!("{prefix}{}", result.text);
        result.add_tag("refiner/ENEndOfPeriodRefiner");
    }
    results
}

fn move_to_end_of_relative_period(ctx: &Ctx, result: &mut Res, modifier: &str, period: &str) {
    let offset = modifier_offset(modifier);
    let reference_date = ctx.reference.adjusted();
    let last_day = if period == "week" {
        jd::set_date(reference_date, jd::date(reference_date) + (6.0 - jd::day(reference_date)) + offset * 7.0)
    } else if period == "month" {
        jd::local(jd::year(reference_date), jd::month(reference_date) + offset + 1.0, 0.0, 0.0, 0.0, 0.0, 0.0)
    } else {
        jd::local(jd::year(reference_date) + offset, 11.0, 31.0, 0.0, 0.0, 0.0, 0.0)
    };
    result.start.assign(C::Day, jd::date(last_day));
    result.start.assign(C::Month, jd::month(last_day) + 1.0);
    result.start.assign(C::Year, jd::year(last_day));
    result.start.delete(&[C::Weekday]);
    result.start.imply(C::Weekday, jd::day(last_day));
}

fn move_to_end_of_month(ctx: &Ctx, result: &mut Res) {
    let mut year = result.start.n(C::Year);
    let month = result.start.n(C::Month);
    let after = js_substring_from(ctx.text, result.index + result.text.len());
    if let Some(suffix) = crate::js_re!(r"^\s+(this|last|past|next)\s+year(?=\W|$)", "i").exec(after) {
        let modifier = suffix.str(1).to_lowercase();
        let reference_year = jd::year(ctx.reference.adjusted());
        year = reference_year + modifier_offset(&modifier);
        result.start.assign(C::Year, year);
        result.text.push_str(suffix.full());
    }
    if !result.start.is_certain(C::Year) {
        let last_day_in_reference_year = jd::date(jd::local(year, month, 0.0, 0.0, 0.0, 0.0, 0.0));
        year = year_closest_to_ref(ctx.reference.adjusted(), last_day_in_reference_year, month);
        result.start.imply(C::Year, year);
    }
    result.start.assign(C::Day, jd::date(jd::local(year, month, 0.0, 0.0, 0.0, 0.0, 0.0)));
}

// ---------------------------------------------------------------- OverlapRemovalRefiner

fn overlap_removal(results: Vec<Res>) -> Vec<Res> {
    if results.len() < 2 {
        return results;
    }
    let mut filtered = Vec::new();
    let mut iter = results.into_iter();
    let mut prev = iter.next().unwrap();
    for result in iter {
        if result.index >= prev.index + prev.text.len() {
            filtered.push(prev);
            prev = result;
            continue;
        }
        // If overlap, compare the length and discard the shorter one
        if js_len(&result.text) > js_len(&prev.text) {
            prev = result;
        }
    }
    filtered.push(prev);
    filtered
}

// ---------------------------------------------------------------- ENMergeRelativeAfterDateRefiner

fn is_positive_following_reference(r: &Res) -> bool {
    crate::js_re!(r"^[+-]", "i").test(&r.text)
}
fn is_negative_following_reference(r: &Res) -> bool {
    crate::js_re!(r"^-", "i").test(&r.text)
}

fn merge_relative_after_date_should(between: &str, _cur: &Res, next: &Res) -> bool {
    if !crate::js_re!(r"^\s*$", "i").test(between) {
        return false;
    }
    is_positive_following_reference(next) || is_negative_following_reference(next)
}

fn merge_relative_after_date(between: &str, cur: Res, next: Res) -> Res {
    // parseDuration finds the units of a "+2 weeks" / "-3 days" result; an empty one reads as no units.
    let mut units = parse_duration(&next.text).unwrap_or_default();
    if is_negative_following_reference(&next) {
        units = units.reversed();
    }
    let components = relative_from_reference(Refz::from_date(cur.start.date()), units);
    Res::new(cur.reference, cur.index, format!("{}{between}{}", cur.text, next.text), Some(components), None)
}

// ---------------------------------------------------------------- ENMergeRelativeFollowByDateRefiner

fn has_implied_earlier_reference_date(r: &Res) -> bool {
    crate::js_re!(r"\s+(before|from)$", "i").test(&r.text)
}
fn has_implied_later_reference_date(r: &Res) -> bool {
    crate::js_re!(r"\s+(after|since)$", "i").test(&r.text)
}

fn truthy(v: Option<f64>) -> bool {
    v.is_some_and(|x| x != 0.0 && !x.is_nan())
}

fn merge_relative_follow_by_date_should(between: &str, cur: &Res, next: &Res) -> bool {
    // Dates need to be next to each other to get merged
    if !crate::js_re!(r"^\s*$", "i").test(between) {
        return false;
    }
    // Check if any relative tokens were swallowed by the first date. E.g. [<relative_date1> from] [<date2>]
    if !has_implied_earlier_reference_date(cur) && !has_implied_later_reference_date(cur) {
        return false;
    }
    // make sure that <date2> implies an absolute date
    truthy(next.start.get(C::Day)) && truthy(next.start.get(C::Month)) && truthy(next.start.get(C::Year))
}

fn merge_relative_follow_by_date(between: &str, cur: Res, next: Res) -> Res {
    let mut duration = parse_duration(&cur.text).unwrap_or_default();
    if has_implied_earlier_reference_date(&cur) {
        duration = duration.reversed();
    }
    let components = relative_from_reference(Refz::from_date(next.start.date()), duration);
    Res::new(next.reference, cur.index, format!("{}{between}{}", cur.text, next.text), Some(components), None)
}

// ---------------------------------------------------------------- ExtractTimezoneOffsetRefiner

fn extract_timezone_offset(ctx: &Ctx, mut results: Vec<Res>) -> Vec<Res> {
    for result in results.iter_mut() {
        if result.start.is_certain(C::TimezoneOffset) {
            continue;
        }
        let suffix = js_substring_from(ctx.text, result.index + result.text.len());
        let Some(m) = crate::js_re!(r"^\s*(?:\(?(?:GMT|UTC)\s?)?([+-])(\d{1,2})(?::?(\d{2}))?\)?", "i").exec(suffix) else {
            continue;
        };
        let hour_offset = crate::js::parse_int(m.str(2));
        let minute_offset = crate::js::parse_int(if m.get(3).is_some_and(|s| !s.is_empty()) { m.str(3) } else { "0" });
        let mut offset = hour_offset * 60.0 + minute_offset;
        // No timezones have offsets greater than 14 hours, so disregard this match
        if offset > 14.0 * 60.0 {
            continue;
        }
        if m.str(1) == "-" {
            offset = -offset;
        }
        if let Some(e) = result.end.as_mut() {
            e.assign(C::TimezoneOffset, offset);
        }
        result.start.assign(C::TimezoneOffset, offset);
        result.text.push_str(m.full());
    }
    results
}

// ---------------------------------------------------------------- MergeWeekdayComponentRefiner

fn merge_weekday_should(between: &str, cur: &Res, next: &Res) -> bool {
    // A relative-offset date (e.g. "in 3 weeks") already resolves its own day-of-week; only label explicit dates.
    let weekday_then_normal_date = cur.start.is_only_weekday_component()
        && !cur.start.is_certain(C::Hour)
        && next.start.is_certain(C::Day)
        && !next.start.has_tag("result/relativeDate");
    weekday_then_normal_date && crate::js_re!(r"^,?\s*$").test(between)
}

fn merge_weekday(between: &str, cur: Res, next: Res) -> Res {
    let mut new = next.cloned();
    new.index = cur.index;
    new.text = format!("{}{between}{}", cur.text, new.text);
    let weekday = cur.start.n(C::Weekday);
    new.start.assign(C::Weekday, weekday);
    if let Some(e) = new.end.as_mut() {
        e.assign(C::Weekday, weekday);
    }
    new
}

// ---------------------------------------------------------------- ENMergeDateTimeRefiner (AbstractMergeDateTimeRefiner)

fn merge_date_time_should(between: &str, cur: &Res, next: &Res) -> bool {
    let date_then_time = cur.start.is_only_date() && next.start.is_only_time();
    let time_then_date = cur.start.is_only_time() && next.start.is_only_date();
    // A bare ":" between a time-only result and a date-only result is only a real connector "date:time" way round.
    if time_then_date && js_trim(between) == ":" {
        return false;
    }
    (date_then_time || time_then_date) && crate::js_re!(r"^\s*(T|at|after|before|on|of|,|-|\.|∙|:)?\s*$").test(between)
}

fn merge_date_time(between: &str, cur: Res, next: Res) -> Res {
    let index = cur.index;
    let text = format!("{}{between}{}", cur.text, next.text);
    let mut result = if cur.start.is_only_date() { merge_date_time_result(&cur, &next) } else { merge_date_time_result(&next, &cur) };
    result.index = index;
    result.text = text;
    result
}

/// `mergeDateTimeResult(dateResult, timeResult)`.
fn merge_date_time_result(date_result: &Res, time_result: &Res) -> Res {
    let mut result = date_result.cloned();
    let begin_date = &date_result.start;
    let begin_time = &time_result.start;
    result.start = merge_date_time_component(begin_date, begin_time);
    if date_result.end.is_some() || time_result.end.is_some() {
        let end_date = date_result.end.as_ref().unwrap_or(&date_result.start);
        let end_time = time_result.end.as_ref().unwrap_or(&time_result.start);
        let mut end_date_time = merge_date_time_component(end_date, end_time);
        if date_result.end.is_none() && end_date_time.date() < result.start.date() {
            // For example, "Tuesday 9pm - 1am" the ending should actually be 1am on the next day.
            let next_day = end_date_time.date();
            let next_day = jd::set_date(next_day, jd::date(next_day) + 1.0);
            if end_date_time.is_certain(C::Day) {
                assign_similar_date(&mut end_date_time, next_day);
            } else {
                imply_similar_date(&mut end_date_time, next_day);
            }
        }
        result.end = Some(end_date_time);
    }
    result
}

/// `mergeDateTimeComponent(dateComponent, timeComponent)`.
fn merge_date_time_component(date: &Comp, time: &Comp) -> Comp {
    let mut dt = date.cloned();
    if time.is_certain(C::Hour) {
        dt.assign(C::Hour, time.n(C::Hour));
        dt.assign(C::Minute, time.n(C::Minute));
        if time.is_certain(C::Second) {
            dt.assign(C::Second, time.n(C::Second));
            if time.is_certain(C::Millisecond) {
                dt.assign(C::Millisecond, time.n(C::Millisecond));
            } else {
                dt.imply(C::Millisecond, time.n(C::Millisecond));
            }
        } else {
            dt.imply(C::Second, time.n(C::Second));
            dt.imply(C::Millisecond, time.n(C::Millisecond));
        }
    } else {
        dt.imply(C::Hour, time.n(C::Hour));
        dt.imply(C::Minute, time.n(C::Minute));
        dt.imply(C::Second, time.n(C::Second));
        dt.imply(C::Millisecond, time.n(C::Millisecond));
    }
    if time.is_certain(C::TimezoneOffset) {
        dt.assign(C::TimezoneOffset, time.n(C::TimezoneOffset));
    }
    let date_has_meaningful_meridiem =
        date.get(C::Meridiem).is_some() && (date.is_certain(C::Meridiem) || date.tags().iter().any(|t| t.starts_with("casualReference/")));
    if time.is_certain(C::Meridiem) {
        dt.assign(C::Meridiem, time.n(C::Meridiem));
    } else if time.get(C::Meridiem).is_some() && !date_has_meaningful_meridiem {
        // Let the time component guide meridiem only when the date part doesn't already carry a meaningful hint.
        dt.imply(C::Meridiem, time.n(C::Meridiem));
    }
    if dt.get(C::Meridiem) == Some(PM) && dt.n(C::Hour) < 12.0 {
        if time.is_certain(C::Hour) {
            let h = dt.n(C::Hour);
            dt.assign(C::Hour, h + 12.0);
        } else {
            let h = dt.n(C::Hour);
            dt.imply(C::Hour, h + 12.0);
        }
    }
    dt.add_tags(&date.tags());
    dt.add_tags(&time.tags());
    dt
}

// ---------------------------------------------------------------- ExtractTimezoneAbbrRefiner

fn extract_timezone_abbr(ctx: &Ctx, mut results: Vec<Res>) -> Vec<Res> {
    for result in results.iter_mut() {
        let suffix = js_substring_from(ctx.text, result.index + result.text.len());
        let Some(m) = crate::js_re!(r"^\s*,?\s*\(?([A-Z]{2,4})\)?(?=\W|$)", "i").exec(suffix) else {
            continue;
        };
        let abbr = m.str(1).to_uppercase();
        let ref_date = result.start.date();
        let Some(extracted) = super::timezone::to_timezone_offset(&abbr, ref_date) else {
            continue;
        };
        let current = result.start.get(C::TimezoneOffset);
        if let Some(cur) = current
            && extracted != cur
        {
            // We may already have extracted the timezone offset e.g. "11 am GMT+0900 (JST)"
            if result.start.is_certain(C::TimezoneOffset) {
                continue;
            }
            // Relative time with inferred timezone (e.g. in 1 hour, tomorrow): double-check the abbr case
            if abbr != m.str(1) {
                continue;
            }
        }
        if result.start.is_only_date() {
            // If the time is not explicitly mentioned, double-check the abbr case (e.g. "GET" not "get")
            if abbr != m.str(1) {
                continue;
            }
        }
        result.text.push_str(m.full());
        if !result.start.is_certain(C::TimezoneOffset) {
            result.start.assign(C::TimezoneOffset, extracted);
        }
        if let Some(e) = result.end.as_mut()
            && !e.is_certain(C::TimezoneOffset)
        {
            e.assign(C::TimezoneOffset, extracted);
        }
    }
    results
}

// ---------------------------------------------------------------- ForwardDateRefiner

fn forward_date(ctx: &Ctx, mut results: Vec<Res>) -> Vec<Res> {
    if !ctx.forward_date {
        return results;
    }
    for result in results.iter_mut() {
        let ref_date = ctx.reference.adjusted();

        if result.start.is_only_time() && ctx.reference.instant > result.start.date() {
            let ref_date = ctx.reference.adjusted();
            let mut ref_following_day = jd::set_date(ref_date, jd::date(ref_date) + 1.0);
            imply_similar_date(&mut result.start, ref_following_day);
            if let Some(end) = result.end.as_mut()
                && end.is_only_time()
            {
                imply_similar_date(end, ref_following_day);
                if result.start.date() > end.date() {
                    ref_following_day = jd::set_date(ref_following_day, jd::date(ref_following_day) + 1.0);
                    imply_similar_date(end, ref_following_day);
                }
            }
        }

        if result.start.is_only_weekday_component() && ref_date > result.start.date() {
            let mut days_to_add = days_forward_to_weekday(ref_date, result.start.n(C::Weekday));
            if days_to_add == 0.0 || days_to_add.is_nan() {
                days_to_add = 7.0;
            }
            let forwarded = add_duration(ref_date, &mut Dur::days(days_to_add));
            imply_similar_date(&mut result.start, forwarded);
            let start_date = result.start.date();
            if let Some(end) = result.end.as_mut()
                && start_date > end.date()
            {
                let mut days_to_add = days_forward_to_weekday(ref_date, result.start.n(C::Weekday));
                if days_to_add == 0.0 || days_to_add.is_nan() {
                    days_to_add = 7.0;
                }
                let forwarded = add_duration(ref_date, &mut Dur::days(days_to_add));
                imply_similar_date(end, forwarded);
            }
        }

        // In case where we know the month, but not which year (e.g. "in December", "25th December"),
        // try move to another year (up-to 3 times)
        if result.start.is_date_with_unknown_year() && ref_date > result.start.date() {
            let mut i = 0;
            while i < 3 && ref_date > result.start.date() {
                let y = result.start.n(C::Year);
                result.start.imply(C::Year, y + 1.0);
                if let Some(end) = result.end.as_mut()
                    && !end.is_certain(C::Year)
                {
                    let y = end.n(C::Year);
                    end.imply(C::Year, y + 1.0);
                }
                i += 1;
            }
        }
    }
    results
}

// ---------------------------------------------------------------- UnlikelyFormatFilter (strictMode = false)

fn unlikely_format_valid(result: &Res) -> bool {
    if crate::js_re!(r"^\d*(\.\d*)?$").test(&result.text.replacen(' ', "", 1)) {
        return false;
    }
    if !result.start.is_valid_date() {
        return false;
    }
    if let Some(e) = &result.end
        && !e.is_valid_date()
    {
        return false;
    }
    true
}

// ---------------------------------------------------------------- ENExtractYearSuffixRefiner

static YEAR_SUFFIX_PATTERN: LazyLock<JsRegex> = LazyLock::new(|| super::constants::leak_re(format!("^\\s*({YEAR_PATTERN})"), "i"));

fn extract_year_suffix(ctx: &Ctx, mut results: Vec<Res>) -> Vec<Res> {
    for result in results.iter_mut() {
        if !result.start.is_date_with_unknown_year() {
            continue;
        }
        let suffix = js_substring_from(ctx.text, result.index + result.text.len());
        let Some(m) = YEAR_SUFFIX_PATTERN.exec(suffix) else {
            continue;
        };
        // If the suffix match is just a short number, e.g. "14/4 90", don't assume it year.
        if js_len(js_trim(m.full())) <= 3 {
            continue;
        }
        let year = parse_year(m.str(1));
        if let Some(e) = result.end.as_mut() {
            e.assign(C::Year, year);
        }
        result.start.assign(C::Year, year);
        result.text.push_str(m.full());
    }
    results
}

// ---------------------------------------------------------------- ENMergeDateRangeRefiner (AbstractMergeDateRangeRefiner)

fn merge_date_range_should(between: &str, cur: &Res, next: &Res) -> bool {
    cur.end.is_none() && next.end.is_none() && crate::js_re!(r"^\s*(to|-|–|until|through|till)\s*$", "i").test(between)
}

fn merge_date_range(between: &str, from: Res, to: Res) -> Res {
    let (mut from, mut to) = (from, to);
    if !from.start.is_only_weekday_component() && !to.start.is_only_weekday_component() {
        for key in to.start.certain_components() {
            if !from.start.is_certain(key) {
                let v = to.start.n(key);
                from.start.imply(key, v);
            }
        }
        for key in from.start.certain_components() {
            if !to.start.is_certain(key) {
                let v = from.start.n(key);
                to.start.imply(key, v);
            }
        }
    }
    if from.start.date() > to.start.date() {
        let mut from_date = from.start.date();
        let mut to_date = to.start.date();
        if to.start.is_only_weekday_component() && add_duration(to_date, &mut Dur::days(7.0)) > from_date {
            to_date = add_duration(to_date, &mut Dur::days(7.0));
            to.start.imply(C::Day, jd::date(to_date));
            to.start.imply(C::Month, jd::month(to_date) + 1.0);
            to.start.imply(C::Year, jd::year(to_date));
        } else if from.start.is_only_weekday_component() && add_duration(from_date, &mut Dur::days(-7.0)) < to_date {
            from_date = add_duration(from_date, &mut Dur::days(-7.0));
            from.start.imply(C::Day, jd::date(from_date));
            from.start.imply(C::Month, jd::month(from_date) + 1.0);
            from.start.imply(C::Year, jd::year(from_date));
        } else if to.start.is_date_with_unknown_year() && add_duration(to_date, &mut Dur::years(1.0)) > from_date {
            to_date = add_duration(to_date, &mut Dur::years(1.0));
            to.start.imply(C::Year, jd::year(to_date));
        } else if from.start.is_date_with_unknown_year() && add_duration(from_date, &mut Dur::years(-1.0)) < to_date {
            from_date = add_duration(from_date, &mut Dur::years(-1.0));
            from.start.imply(C::Year, jd::year(from_date));
        } else {
            std::mem::swap(&mut to, &mut from);
        }
    }
    let mut result = from.cloned();
    let index = from.index.min(to.index);
    result.text = if from.index < to.index { format!("{}{between}{}", from.text, to.text) } else { format!("{}{between}{}", to.text, from.text) };
    result.start = from.start;
    result.end = Some(to.start);
    result.index = index;
    result
}

// ---------------------------------------------------------------- ENUnlikelyFormatFilter

fn en_unlikely_format_valid(ctx: &Ctx, result: &Res) -> bool {
    let text = js_trim(&result.text);
    // If the result is consists of the whole text (e.g. "2024", "May", etc), then it is unlikely to be a date.
    if text == js_trim(ctx.text) {
        return true;
    }
    // In English, the word "may" is a month name, but it is also a modal verb.
    if text.to_lowercase() == "may" {
        let before = js_trim(js_substring(ctx.text, 0, result.index));
        if !crate::js_re!(r"\b(in)$", "i").test(before) {
            return false;
        }
    }
    // In English, "the second" could refer to the ordinal number or timeunit.
    !text.to_lowercase().ends_with("the second")
}
