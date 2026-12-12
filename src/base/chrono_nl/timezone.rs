//! Port of chrono-node `src/timezone.ts`: timezone abbreviations and `toTimezoneOffset`.

use super::jsdate as jd;

/// An abbreviation whose offset depends on whether the date falls in daylight saving time.
pub(super) struct Ambiguous {
    during_dst: f64,
    non_dst: f64,
    dst_start: fn(f64) -> f64,
    dst_end: fn(f64) -> f64,
}

pub(super) enum Tz {
    Fixed(f64),
    Ambiguous(Ambiguous),
}

const MARCH: f64 = 3.0;
const OCTOBER: f64 = 10.0;
const NOVEMBER: f64 = 11.0;
const SUNDAY: f64 = 0.0;

/// `getNthWeekdayOfMonth(year, month, weekday, n, hour)`.
fn nth_weekday_of_month(year: f64, month: f64, weekday: f64, n: u32, hour: f64) -> f64 {
    let mut day_of_month = 0.0;
    let mut i = 0;
    while i < n {
        day_of_month += 1.0;
        let date = jd::local(year, month - 1.0, day_of_month, 0.0, 0.0, 0.0, 0.0);
        if jd::day(date) == weekday {
            i += 1;
        }
    }
    jd::local(year, month - 1.0, day_of_month, hour, 0.0, 0.0, 0.0)
}

/// `getLastWeekdayOfMonth(year, month, weekday, hour)`.
fn last_weekday_of_month(year: f64, month: f64, weekday: f64, hour: f64) -> f64 {
    let one_indexed_weekday = if weekday == 0.0 { 7.0 } else { weekday };
    let date = jd::local(year, month - 1.0 + 1.0, 1.0, 12.0, 0.0, 0.0, 0.0);
    let first_weekday_next_month = if jd::day(date) == 0.0 { 7.0 } else { jd::day(date) };
    let day_diff = if first_weekday_next_month == one_indexed_weekday {
        7.0
    } else if first_weekday_next_month < one_indexed_weekday {
        7.0 + first_weekday_next_month - one_indexed_weekday
    } else {
        first_weekday_next_month - one_indexed_weekday
    };
    let date = jd::set_date(date, jd::date(date) - day_diff);
    jd::local(year, month - 1.0, jd::date(date), hour, 0.0, 0.0, 0.0)
}

fn us_dst_start(year: f64) -> f64 {
    nth_weekday_of_month(year, MARCH, SUNDAY, 2, 2.0)
}
fn us_dst_end(year: f64) -> f64 {
    nth_weekday_of_month(year, NOVEMBER, SUNDAY, 1, 2.0)
}

const fn us(during_dst: f64, non_dst: f64) -> Tz {
    Tz::Ambiguous(Ambiguous { during_dst, non_dst, dst_start: us_dst_start, dst_end: us_dst_end })
}

/// `TIMEZONE_ABBR_MAP`, in chrono's order.
static TIMEZONE_ABBR_MAP: &[(&str, Tz)] = &[
    ("ACDT", Tz::Fixed(630.0)),
    ("ACST", Tz::Fixed(570.0)),
    ("ADT", Tz::Fixed(-180.0)),
    ("AEDT", Tz::Fixed(660.0)),
    ("AEST", Tz::Fixed(600.0)),
    ("AFT", Tz::Fixed(270.0)),
    ("AKDT", Tz::Fixed(-480.0)),
    ("AKST", Tz::Fixed(-540.0)),
    ("ALMT", Tz::Fixed(360.0)),
    ("AMST", Tz::Fixed(-180.0)),
    ("AMT", Tz::Fixed(-240.0)),
    ("ANAST", Tz::Fixed(720.0)),
    ("ANAT", Tz::Fixed(720.0)),
    ("AQTT", Tz::Fixed(300.0)),
    ("ART", Tz::Fixed(-180.0)),
    ("AST", Tz::Fixed(-240.0)),
    ("AWDT", Tz::Fixed(540.0)),
    ("AWST", Tz::Fixed(480.0)),
    ("AZOST", Tz::Fixed(0.0)),
    ("AZOT", Tz::Fixed(-60.0)),
    ("AZST", Tz::Fixed(300.0)),
    ("AZT", Tz::Fixed(240.0)),
    ("BNT", Tz::Fixed(480.0)),
    ("BOT", Tz::Fixed(-240.0)),
    ("BRST", Tz::Fixed(-120.0)),
    ("BRT", Tz::Fixed(-180.0)),
    ("BST", Tz::Fixed(60.0)),
    ("BTT", Tz::Fixed(360.0)),
    ("CAST", Tz::Fixed(480.0)),
    ("CAT", Tz::Fixed(120.0)),
    ("CCT", Tz::Fixed(390.0)),
    ("CDT", Tz::Fixed(-300.0)),
    ("CEST", Tz::Fixed(120.0)),
    // Note: Many sources define CET as a constant UTC+1. In common usage, however,
    // CET usually refers to the time observed in most of Europe, be it standard time or daylight saving time.
    ("CET", Tz::Ambiguous(Ambiguous { during_dst: 120.0, non_dst: 60.0, dst_start: cet_dst_start, dst_end: cet_dst_end })),
    ("CHADT", Tz::Fixed(825.0)),
    ("CHAST", Tz::Fixed(765.0)),
    ("CKT", Tz::Fixed(-600.0)),
    ("CLST", Tz::Fixed(-180.0)),
    ("CLT", Tz::Fixed(-240.0)),
    ("COT", Tz::Fixed(-300.0)),
    ("CST", Tz::Fixed(-360.0)),
    ("CT", us(-300.0, -360.0)),
    ("CVT", Tz::Fixed(-60.0)),
    ("CXT", Tz::Fixed(420.0)),
    ("ChST", Tz::Fixed(600.0)),
    ("DAVT", Tz::Fixed(420.0)),
    ("EASST", Tz::Fixed(-300.0)),
    ("EAST", Tz::Fixed(-360.0)),
    ("EAT", Tz::Fixed(180.0)),
    ("ECT", Tz::Fixed(-300.0)),
    ("EDT", Tz::Fixed(-240.0)),
    ("EEST", Tz::Fixed(180.0)),
    ("EET", Tz::Fixed(120.0)),
    ("EGST", Tz::Fixed(0.0)),
    ("EGT", Tz::Fixed(-60.0)),
    ("EST", Tz::Fixed(-300.0)),
    ("ET", us(-240.0, -300.0)),
    ("FJST", Tz::Fixed(780.0)),
    ("FJT", Tz::Fixed(720.0)),
    ("FKST", Tz::Fixed(-180.0)),
    ("FKT", Tz::Fixed(-240.0)),
    ("FNT", Tz::Fixed(-120.0)),
    ("GALT", Tz::Fixed(-360.0)),
    ("GAMT", Tz::Fixed(-540.0)),
    ("GET", Tz::Fixed(240.0)),
    ("GFT", Tz::Fixed(-180.0)),
    ("GILT", Tz::Fixed(720.0)),
    ("GMT", Tz::Fixed(0.0)),
    ("GST", Tz::Fixed(240.0)),
    ("GYT", Tz::Fixed(-240.0)),
    ("HAA", Tz::Fixed(-180.0)),
    ("HAC", Tz::Fixed(-300.0)),
    ("HADT", Tz::Fixed(-540.0)),
    ("HAE", Tz::Fixed(-240.0)),
    ("HAP", Tz::Fixed(-420.0)),
    ("HAR", Tz::Fixed(-360.0)),
    ("HAST", Tz::Fixed(-600.0)),
    ("HAT", Tz::Fixed(-90.0)),
    ("HAY", Tz::Fixed(-480.0)),
    ("HKT", Tz::Fixed(480.0)),
    ("HLV", Tz::Fixed(-210.0)),
    ("HNA", Tz::Fixed(-240.0)),
    ("HNC", Tz::Fixed(-360.0)),
    ("HNE", Tz::Fixed(-300.0)),
    ("HNP", Tz::Fixed(-480.0)),
    ("HNR", Tz::Fixed(-420.0)),
    ("HNT", Tz::Fixed(-150.0)),
    ("HNY", Tz::Fixed(-540.0)),
    ("HOVT", Tz::Fixed(420.0)),
    ("ICT", Tz::Fixed(420.0)),
    ("IDT", Tz::Fixed(180.0)),
    ("IOT", Tz::Fixed(360.0)),
    ("IRDT", Tz::Fixed(270.0)),
    ("IRKST", Tz::Fixed(540.0)),
    ("IRKT", Tz::Fixed(540.0)),
    ("IRST", Tz::Fixed(210.0)),
    ("IST", Tz::Fixed(330.0)),
    ("JST", Tz::Fixed(540.0)),
    ("KGT", Tz::Fixed(360.0)),
    ("KRAST", Tz::Fixed(480.0)),
    ("KRAT", Tz::Fixed(480.0)),
    ("KST", Tz::Fixed(540.0)),
    ("KUYT", Tz::Fixed(240.0)),
    ("LHDT", Tz::Fixed(660.0)),
    ("LHST", Tz::Fixed(630.0)),
    ("LINT", Tz::Fixed(840.0)),
    ("MAGST", Tz::Fixed(720.0)),
    ("MAGT", Tz::Fixed(720.0)),
    ("MART", Tz::Fixed(-510.0)),
    ("MAWT", Tz::Fixed(300.0)),
    ("MDT", Tz::Fixed(-360.0)),
    ("MESZ", Tz::Fixed(120.0)),
    ("MEZ", Tz::Fixed(60.0)),
    ("MHT", Tz::Fixed(720.0)),
    ("MMT", Tz::Fixed(390.0)),
    ("MSD", Tz::Fixed(240.0)),
    ("MSK", Tz::Fixed(180.0)),
    ("MST", Tz::Fixed(-420.0)),
    ("MT", us(-360.0, -420.0)),
    ("MUT", Tz::Fixed(240.0)),
    ("MVT", Tz::Fixed(300.0)),
    ("MYT", Tz::Fixed(480.0)),
    ("NCT", Tz::Fixed(660.0)),
    ("NDT", Tz::Fixed(-90.0)),
    ("NFT", Tz::Fixed(690.0)),
    ("NOVST", Tz::Fixed(420.0)),
    ("NOVT", Tz::Fixed(360.0)),
    ("NPT", Tz::Fixed(345.0)),
    ("NST", Tz::Fixed(-150.0)),
    ("NUT", Tz::Fixed(-660.0)),
    ("NZDT", Tz::Fixed(780.0)),
    ("NZST", Tz::Fixed(720.0)),
    ("OMSST", Tz::Fixed(420.0)),
    ("OMST", Tz::Fixed(420.0)),
    ("PDT", Tz::Fixed(-420.0)),
    ("PET", Tz::Fixed(-300.0)),
    ("PETST", Tz::Fixed(720.0)),
    ("PETT", Tz::Fixed(720.0)),
    ("PGT", Tz::Fixed(600.0)),
    ("PHOT", Tz::Fixed(780.0)),
    ("PHT", Tz::Fixed(480.0)),
    ("PKT", Tz::Fixed(300.0)),
    ("PMDT", Tz::Fixed(-120.0)),
    ("PMST", Tz::Fixed(-180.0)),
    ("PONT", Tz::Fixed(660.0)),
    ("PST", Tz::Fixed(-480.0)),
    ("PT", us(-420.0, -480.0)),
    ("PWT", Tz::Fixed(540.0)),
    ("PYST", Tz::Fixed(-180.0)),
    ("PYT", Tz::Fixed(-240.0)),
    ("RET", Tz::Fixed(240.0)),
    ("SAMT", Tz::Fixed(240.0)),
    ("SAST", Tz::Fixed(120.0)),
    ("SBT", Tz::Fixed(660.0)),
    ("SCT", Tz::Fixed(240.0)),
    ("SGT", Tz::Fixed(480.0)),
    ("SRT", Tz::Fixed(-180.0)),
    ("SST", Tz::Fixed(-660.0)),
    ("TAHT", Tz::Fixed(-600.0)),
    ("TFT", Tz::Fixed(300.0)),
    ("TJT", Tz::Fixed(300.0)),
    ("TKT", Tz::Fixed(780.0)),
    ("TLT", Tz::Fixed(540.0)),
    ("TMT", Tz::Fixed(300.0)),
    ("TVT", Tz::Fixed(720.0)),
    ("ULAT", Tz::Fixed(480.0)),
    ("UTC", Tz::Fixed(0.0)),
    ("UYST", Tz::Fixed(-120.0)),
    ("UYT", Tz::Fixed(-180.0)),
    ("UZT", Tz::Fixed(300.0)),
    ("VET", Tz::Fixed(-210.0)),
    ("VLAST", Tz::Fixed(660.0)),
    ("VLAT", Tz::Fixed(660.0)),
    ("VUT", Tz::Fixed(660.0)),
    ("WAST", Tz::Fixed(120.0)),
    ("WAT", Tz::Fixed(60.0)),
    ("WEST", Tz::Fixed(60.0)),
    ("WESZ", Tz::Fixed(60.0)),
    ("WET", Tz::Fixed(0.0)),
    ("WEZ", Tz::Fixed(0.0)),
    ("WFT", Tz::Fixed(720.0)),
    ("WGST", Tz::Fixed(-120.0)),
    ("WGT", Tz::Fixed(-180.0)),
    ("WIB", Tz::Fixed(420.0)),
    ("WIT", Tz::Fixed(540.0)),
    ("WITA", Tz::Fixed(480.0)),
    ("WST", Tz::Fixed(780.0)),
    ("WT", Tz::Fixed(0.0)),
    ("YAKST", Tz::Fixed(600.0)),
    ("YAKT", Tz::Fixed(600.0)),
    ("YAPT", Tz::Fixed(600.0)),
    ("YEKST", Tz::Fixed(360.0)),
    ("YEKT", Tz::Fixed(360.0)),
];

fn cet_dst_start(year: f64) -> f64 {
    last_weekday_of_month(year, MARCH, SUNDAY, 2.0)
}
fn cet_dst_end(year: f64) -> f64 {
    last_weekday_of_month(year, OCTOBER, SUNDAY, 3.0)
}

/// `toTimezoneOffset(abbreviation, date)` (no overrides: the app never passes `timezones`).
pub(super) fn to_timezone_offset(abbr: &str, date: f64) -> Option<f64> {
    let (_, tz) = TIMEZONE_ABBR_MAP.iter().find(|(k, _)| *k == abbr)?;
    match tz {
        Tz::Fixed(o) => Some(*o),
        Tz::Ambiguous(a) => {
            let y = jd::year(date);
            // Return DST offset if the refDate is during daylight savings
            if date > (a.dst_start)(y) && date.partial_cmp(&(a.dst_end)(y)) != Some(std::cmp::Ordering::Greater) {
                return Some(a.during_dst);
            }
            Some(a.non_dst)
        }
    }
}
