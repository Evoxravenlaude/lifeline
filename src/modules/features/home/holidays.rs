//! Port of `lifeline-ts/src/modules/features/home/holidays.ts` (282 lines of TypeScript).
//!
//! Public holidays and long weekends from Nager.Date (free, no key, about 120 countries) for the
//! person's own country. "next public holiday", "long weekends this year" (where a day or two off makes
//! a long break, with the country's own weekend), and a line in the brief a week before and the day before.
//! Where Nager.Date has no list, Calendarific is tried when CALENDARIFIC_KEY is set, then a small built-in
//! list (Gabon for now: fixed dates plus Easter Monday, Ascension and Whit Monday). Replies say when a list
//! is the built-in one. Countries with none of these are named plainly.

use super::util::{cache_get, cached, encode_uri_component, get_json, js_string, local, plural, set_prefs, strip_marks};
use crate::base::config::config;
use crate::base::money::country_of;
use crate::base::plugins::{self, Card};
use crate::base::scheduler;
use crate::prelude::*;
use chrono::NaiveDate;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

const NAGER: &str = "https://date.nager.at/api/v3";

/// `Intl.DisplayNames(["en"], { type: "region" })` as Node 24's ICU answers it: every two-letter code it names
/// (deprecated ones such as UK included), in AA..ZZ order, the order the TypeScript walked them.
const REGIONS: [(&str, &str); 280] = [
    ("AC", "Ascension Island"), ("AD", "Andorra"), ("AE", "United Arab Emirates"), ("AF", "Afghanistan"), ("AG", "Antigua & Barbuda"),
    ("AI", "Anguilla"), ("AL", "Albania"), ("AM", "Armenia"), ("AN", "Curaçao"), ("AO", "Angola"), ("AQ", "Antarctica"), ("AR", "Argentina"),
    ("AS", "American Samoa"), ("AT", "Austria"), ("AU", "Australia"), ("AW", "Aruba"), ("AX", "Åland Islands"), ("AZ", "Azerbaijan"),
    ("BA", "Bosnia & Herzegovina"), ("BB", "Barbados"), ("BD", "Bangladesh"), ("BE", "Belgium"), ("BF", "Burkina Faso"), ("BG", "Bulgaria"),
    ("BH", "Bahrain"), ("BI", "Burundi"), ("BJ", "Benin"), ("BL", "St. Barthélemy"), ("BM", "Bermuda"), ("BN", "Brunei"), ("BO", "Bolivia"),
    ("BQ", "Caribbean Netherlands"), ("BR", "Brazil"), ("BS", "Bahamas"), ("BT", "Bhutan"), ("BU", "Myanmar (Burma)"), ("BV", "Bouvet Island"),
    ("BW", "Botswana"), ("BY", "Belarus"), ("BZ", "Belize"), ("CA", "Canada"), ("CC", "Cocos (Keeling) Islands"), ("CD", "Congo - Kinshasa"),
    ("CF", "Central African Republic"), ("CG", "Congo - Brazzaville"), ("CH", "Switzerland"), ("CI", "Côte d’Ivoire"), ("CK", "Cook Islands"),
    ("CL", "Chile"), ("CM", "Cameroon"), ("CN", "China"), ("CO", "Colombia"), ("CP", "Clipperton Island"), ("CQ", "Sark"), ("CR", "Costa Rica"),
    ("CS", "Serbia"), ("CU", "Cuba"), ("CV", "Cape Verde"), ("CW", "Curaçao"), ("CX", "Christmas Island"), ("CY", "Cyprus"), ("CZ", "Czechia"),
    ("DD", "Germany"), ("DE", "Germany"), ("DG", "Diego Garcia"), ("DJ", "Djibouti"), ("DK", "Denmark"), ("DM", "Dominica"),
    ("DO", "Dominican Republic"), ("DY", "Benin"), ("DZ", "Algeria"), ("EA", "Ceuta & Melilla"), ("EC", "Ecuador"), ("EE", "Estonia"), ("EG", "Egypt"),
    ("EH", "Western Sahara"), ("ER", "Eritrea"), ("ES", "Spain"), ("ET", "Ethiopia"), ("EU", "European Union"), ("EZ", "Eurozone"), ("FI", "Finland"),
    ("FJ", "Fiji"), ("FK", "Falkland Islands"), ("FM", "Micronesia"), ("FO", "Faroe Islands"), ("FR", "France"), ("FX", "France"), ("GA", "Gabon"),
    ("GB", "United Kingdom"), ("GD", "Grenada"), ("GE", "Georgia"), ("GF", "French Guiana"), ("GG", "Guernsey"), ("GH", "Ghana"), ("GI", "Gibraltar"),
    ("GL", "Greenland"), ("GM", "Gambia"), ("GN", "Guinea"), ("GP", "Guadeloupe"), ("GQ", "Equatorial Guinea"), ("GR", "Greece"),
    ("GS", "South Georgia & South Sandwich Islands"), ("GT", "Guatemala"), ("GU", "Guam"), ("GW", "Guinea-Bissau"), ("GY", "Guyana"),
    ("HK", "Hong Kong SAR China"), ("HM", "Heard & McDonald Islands"), ("HN", "Honduras"), ("HR", "Croatia"), ("HT", "Haiti"), ("HU", "Hungary"),
    ("HV", "Burkina Faso"), ("IC", "Canary Islands"), ("ID", "Indonesia"), ("IE", "Ireland"), ("IL", "Israel"), ("IM", "Isle of Man"), ("IN", "India"),
    ("IO", "British Indian Ocean Territory"), ("IQ", "Iraq"), ("IR", "Iran"), ("IS", "Iceland"), ("IT", "Italy"), ("JE", "Jersey"), ("JM", "Jamaica"),
    ("JO", "Jordan"), ("JP", "Japan"), ("KE", "Kenya"), ("KG", "Kyrgyzstan"), ("KH", "Cambodia"), ("KI", "Kiribati"), ("KM", "Comoros"),
    ("KN", "St. Kitts & Nevis"), ("KP", "North Korea"), ("KR", "South Korea"), ("KW", "Kuwait"), ("KY", "Cayman Islands"), ("KZ", "Kazakhstan"),
    ("LA", "Laos"), ("LB", "Lebanon"), ("LC", "St. Lucia"), ("LI", "Liechtenstein"), ("LK", "Sri Lanka"), ("LR", "Liberia"), ("LS", "Lesotho"),
    ("LT", "Lithuania"), ("LU", "Luxembourg"), ("LV", "Latvia"), ("LY", "Libya"), ("MA", "Morocco"), ("MC", "Monaco"), ("MD", "Moldova"),
    ("ME", "Montenegro"), ("MF", "St. Martin"), ("MG", "Madagascar"), ("MH", "Marshall Islands"), ("MK", "North Macedonia"), ("ML", "Mali"),
    ("MM", "Myanmar (Burma)"), ("MN", "Mongolia"), ("MO", "Macao SAR China"), ("MP", "Northern Mariana Islands"), ("MQ", "Martinique"),
    ("MR", "Mauritania"), ("MS", "Montserrat"), ("MT", "Malta"), ("MU", "Mauritius"), ("MV", "Maldives"), ("MW", "Malawi"), ("MX", "Mexico"),
    ("MY", "Malaysia"), ("MZ", "Mozambique"), ("NA", "Namibia"), ("NC", "New Caledonia"), ("NE", "Niger"), ("NF", "Norfolk Island"), ("NG", "Nigeria"),
    ("NH", "Vanuatu"), ("NI", "Nicaragua"), ("NL", "Netherlands"), ("NO", "Norway"), ("NP", "Nepal"), ("NR", "Nauru"), ("NU", "Niue"),
    ("NZ", "New Zealand"), ("OM", "Oman"), ("PA", "Panama"), ("PE", "Peru"), ("PF", "French Polynesia"), ("PG", "Papua New Guinea"),
    ("PH", "Philippines"), ("PK", "Pakistan"), ("PL", "Poland"), ("PM", "St. Pierre & Miquelon"), ("PN", "Pitcairn Islands"), ("PR", "Puerto Rico"),
    ("PS", "Palestinian Territories"), ("PT", "Portugal"), ("PW", "Palau"), ("PY", "Paraguay"), ("QA", "Qatar"), ("QO", "Outlying Oceania"),
    ("RE", "Réunion"), ("RH", "Zimbabwe"), ("RO", "Romania"), ("RS", "Serbia"), ("RU", "Russia"), ("RW", "Rwanda"), ("SA", "Saudi Arabia"),
    ("SB", "Solomon Islands"), ("SC", "Seychelles"), ("SD", "Sudan"), ("SE", "Sweden"), ("SG", "Singapore"), ("SH", "St. Helena"), ("SI", "Slovenia"),
    ("SJ", "Svalbard & Jan Mayen"), ("SK", "Slovakia"), ("SL", "Sierra Leone"), ("SM", "San Marino"), ("SN", "Senegal"), ("SO", "Somalia"),
    ("SR", "Suriname"), ("SS", "South Sudan"), ("ST", "São Tomé & Príncipe"), ("SU", "Russia"), ("SV", "El Salvador"), ("SX", "Sint Maarten"),
    ("SY", "Syria"), ("SZ", "Eswatini"), ("TA", "Tristan da Cunha"), ("TC", "Turks & Caicos Islands"), ("TD", "Chad"),
    ("TF", "French Southern Territories"), ("TG", "Togo"), ("TH", "Thailand"), ("TJ", "Tajikistan"), ("TK", "Tokelau"), ("TL", "Timor-Leste"),
    ("TM", "Turkmenistan"), ("TN", "Tunisia"), ("TO", "Tonga"), ("TP", "Timor-Leste"), ("TR", "Türkiye"), ("TT", "Trinidad & Tobago"),
    ("TV", "Tuvalu"), ("TW", "Taiwan"), ("TZ", "Tanzania"), ("UA", "Ukraine"), ("UG", "Uganda"), ("UK", "United Kingdom"),
    ("UM", "U.S. Outlying Islands"), ("UN", "United Nations"), ("US", "United States"), ("UY", "Uruguay"), ("UZ", "Uzbekistan"),
    ("VA", "Vatican City"), ("VC", "St. Vincent & Grenadines"), ("VD", "Vietnam"), ("VE", "Venezuela"), ("VG", "British Virgin Islands"),
    ("VI", "U.S. Virgin Islands"), ("VN", "Vietnam"), ("VU", "Vanuatu"), ("WF", "Wallis & Futuna"), ("WS", "Samoa"), ("XA", "Pseudo-Accents"),
    ("XB", "Pseudo-Bidi"), ("XK", "Kosovo"), ("YD", "Yemen"), ("YE", "Yemen"), ("YT", "Mayotte"), ("YU", "Serbia"), ("ZA", "South Africa"),
    ("ZM", "Zambia"), ("ZR", "Congo - Kinshasa"), ("ZW", "Zimbabwe"), ("ZZ", "Unknown Region"),
];
/// The numeric (UN M.49) region codes the same API names.
const M49: [(&str, &str); 31] = [
    ("001", "world"), ("002", "Africa"), ("003", "North America"), ("005", "South America"), ("009", "Oceania"), ("011", "Western Africa"),
    ("013", "Central America"), ("014", "Eastern Africa"), ("015", "Northern Africa"), ("017", "Middle Africa"), ("018", "Southern Africa"),
    ("019", "Americas"), ("021", "Northern America"), ("029", "Caribbean"), ("030", "Eastern Asia"), ("034", "Southern Asia"),
    ("035", "Southeast Asia"), ("039", "Southern Europe"), ("053", "Australasia"), ("054", "Melanesia"), ("057", "Micronesian Region"),
    ("061", "Polynesia"), ("142", "Asia"), ("143", "Central Asia"), ("145", "Western Asia"), ("150", "Europe"), ("151", "Eastern Europe"),
    ("154", "Northern Europe"), ("155", "Western Europe"), ("202", "Sub-Saharan Africa"), ("419", "Latin America"),
];

/// Weekends that aren't Saturday and Sunday (luxon weekdays: 5 Friday, 6 Saturday, 7 Sunday).
fn weekend_of(cc: &str) -> &'static [u32] {
    match cc {
        "SA" | "EG" | "KW" | "QA" | "BH" | "OM" | "JO" | "IQ" | "IL" | "DZ" | "LY" | "SD" | "YE" | "SY" | "BD" | "MV" => &[5, 6],
        "IR" => &[5],
        "AF" => &[4, 5],
        "NP" => &[6],
        _ => &[6, 7],
    }
}

/// `countryName(cc)`: the English name for a region code, or the code itself.
pub fn country_name(cc: &str) -> String {
    REGIONS.iter().chain(M49.iter()).find(|(c, _)| *c == cc).map(|(_, n)| n.to_string()).unwrap_or_else(|| cc.to_string())
}

const ALIAS: &[(&str, &str)] = &[
    ("uk", "GB"),
    ("great britain", "GB"),
    ("britain", "GB"),
    ("england", "GB"),
    ("scotland", "GB"),
    ("wales", "GB"),
    ("northern ireland", "GB"),
    ("usa", "US"),
    ("us", "US"),
    ("america", "US"),
    ("united states of america", "US"),
    ("uae", "AE"),
    ("emirates", "AE"),
    ("drc", "CD"),
    ("dr congo", "CD"),
    ("congo kinshasa", "CD"),
    ("congo brazzaville", "CG"),
    ("ivory coast", "CI"),
    ("cote d'ivoire", "CI"),
    ("holland", "NL"),
    ("the netherlands", "NL"),
    ("south korea", "KR"),
    ("korea", "KR"),
    ("russia", "RU"),
    ("czechia", "CZ"),
    ("czech republic", "CZ"),
    ("turkey", "TR"),
    ("turkiye", "TR"),
    ("swaziland", "SZ"),
    ("eswatini", "SZ"),
    ("cape verde", "CV"),
    ("burma", "MM"),
    ("vatican", "VA"),
];

static NAME_TO_CODE: LazyLock<HashMap<String, String>> = LazyLock::new(|| {
    let mut m = HashMap::new();
    for (cc, n) in REGIONS.iter() {
        if !js_re!(r"unknown", "i").test(n) {
            m.insert(strip_marks(&n.to_lowercase()), cc.to_string());
        }
    }
    for (k, v) in ALIAS {
        m.insert(k.to_string(), v.to_string());
    }
    m
});

pub fn resolve_country(s: &str) -> Option<String> {
    let t = strip_marks(&js_trim(s).to_lowercase());
    let t = js_re!(r"^the\s+").replace(&t, "");
    let t = js_re!(r"[.!?]$").replace(&t, "");
    if js_re!(r"^[a-z]{2}$").test(&t) && country_name(&t.to_uppercase()) != t.to_uppercase() {
        return Some(t.to_uppercase());
    }
    NAME_TO_CODE.get(&t).or_else(|| NAME_TO_CODE.get(&format!("the {t}"))).cloned()
}

/// Which country, and whether it's a guess from the time zone.
fn country_for(user: &User, said: Option<&str>) -> (Option<String>, bool) {
    if let Some(s) = said.filter(|s| !s.is_empty()) {
        return (resolve_country(s), false);
    }
    if let Some(Value::String(c)) = user.prefs.get("country")
        && !c.is_empty()
    {
        return (Some(c.to_uppercase()), false);
    }
    (country_of(user), true)
}

/// A tz-only guess is solid for zones in money.ts's table; "America/..." and "Europe/..." fallbacks are not, so the brief waits for the person to say.
fn solid(user: &User) -> bool {
    matches!(user.prefs.get("country"), Some(Value::String(c)) if !c.is_empty()) || (country_of(user).is_some() && !js_re!(r"^(?:America|Europe)\/").test(&user.tz))
}

async fn covered(db: &Db, cc: &str) -> Result<Option<bool>> {
    let list = cached(
        db,
        "nager:countries",
        30 * 86_400_000,
        || async {
            let r = get_json(&format!("{NAGER}/AvailableCountries"), &[], 10_000).await?;
            match &r.data {
                Value::Array(a) if r.status < 400 => Some(Value::Array(a.iter().map(|c| Value::String(und(c.get("countryCode")))).collect())),
                _ => None,
            }
        },
        Utc::now(),
    )
    .await?;
    Ok(list.map(|l| l.as_array().is_some_and(|a| a.iter().any(|c| c.as_str() == Some(cc)))))
}

/// `${v}` for a value that may be missing (undefined prints "undefined").
fn und(v: Option<&Value>) -> String {
    v.map(js_string).unwrap_or_else(|| "undefined".into())
}

fn arr(v: Option<Value>) -> Option<Vec<Value>> {
    v.map(|v| v.as_array().cloned().unwrap_or_default())
}

pub async fn holidays(db: &Db, cc: &str, year: i32) -> Result<Option<Vec<Value>>> {
    let url = format!("{NAGER}/PublicHolidays/{year}/{cc}");
    let got = cached(
        db,
        &format!("nager:{cc}:{year}"),
        7 * 86_400_000,
        || async move {
            let r = get_json(&url, &[], 10_000).await?;
            if r.status >= 400 || (r.status != 204 && !r.data.is_array()) {
                return None;
            }
            let list = r.data.as_array().cloned().unwrap_or_default();
            let public = |h: &Value| match h.get("types") {
                None => true,
                Some(t) if !truthy(t) => true,
                Some(Value::Array(a)) => a.iter().any(|x| x.as_str() == Some("Public")),
                Some(Value::String(s)) => s.contains("Public"),
                Some(_) => false,
            };
            let out: Vec<Value> = list
                .iter()
                .filter(|h| public(h))
                .map(|h| {
                    let mut m = Map::new();
                    for k in ["date", "localName", "name"] {
                        if let Some(v) = h.get(k) {
                            m.insert(k.into(), v.clone());
                        }
                    }
                    m.insert("global".into(), Value::Bool(h.get("global") != Some(&Value::Bool(false))));
                    m.insert("counties".into(), h.get("counties").cloned().unwrap_or(Value::Null));
                    if let Some(t) = h.get("types") {
                        m.insert("types".into(), t.clone());
                    }
                    Value::Object(m)
                })
                .collect();
            Some(Value::Array(out))
        },
        Utc::now(),
    )
    .await?;
    Ok(arr(got))
}

/* ---------------- fallbacks: Calendarific, then a built-in list ---------------- */

const CALENDARIFIC: &str = "https://calendarific.com/api/v2/holidays";

/// Calendarific's national holidays for one country and year (cached a week). None when there's no key or it can't be reached.
pub async fn calendarific(db: &Db, cc: &str, year: i32) -> Result<Option<Vec<Value>>> {
    let key = &config().calendarific_key;
    if key.is_empty() {
        return Ok(None);
    }
    let url = format!("{CALENDARIFIC}?api_key={}&country={cc}&year={year}", encode_uri_component(key));
    let got = cached(
        db,
        &format!("cal:{cc}:{year}"),
        7 * 86_400_000,
        || async move {
            let r = get_json(&url, &[], 10_000).await;
            let list = match &r {
                Some(r) if r.status < 400 && r.data.get("meta").and_then(|m| m.get("code")).and_then(Value::as_f64) == Some(200.0) => {
                    r.data.get("response").and_then(|x| x.get("holidays")).cloned()
                }
                _ => None,
            };
            let Some(Value::Array(list)) = list else { return None };
            let mut seen: HashSet<String> = HashSet::new();
            let mut out: Vec<Value> = Vec::new();
            for h in &list {
                let types: Vec<Option<&Value>> = match h.get("type") {
                    Some(Value::Array(a)) => a.iter().map(Some).collect(),
                    t => vec![t],
                };
                if !types.iter().any(|t| js_re!(r"national holiday", "i").test(&und(*t))) {
                    continue;
                }
                let iso = match h.get("date").and_then(|d| d.get("iso")) {
                    None | Some(Value::Null) => String::new(),
                    Some(v) => js_string(v),
                };
                let name = match h.get("name") {
                    None | Some(Value::Null) => String::new(),
                    Some(v) => js_string(v),
                };
                let date = js_slice(&iso, 0, Some(10));
                let global = !h.get("locations").is_some_and(truthy) || h.get("locations").and_then(Value::as_str) == Some("All");
                let k = format!("{date}|{name}");
                if !js_re!(r"^\d{4}-\d{2}-\d{2}$").test(&date) || name.is_empty() || seen.contains(&k) {
                    continue;
                }
                seen.insert(k);
                out.push(json!({ "date": date, "localName": name, "name": name, "global": global, "counties": null, "types": ["Public"] }));
            }
            out.sort_by(|a, b| a["date"].as_str().unwrap_or("").cmp(b["date"].as_str().unwrap_or("")));
            Some(Value::Array(out))
        },
        Utc::now(),
    )
    .await?;
    Ok(arr(got))
}

/// Western Easter Sunday (the anonymous Gregorian algorithm), as a UTC date.
pub fn easter(year: i32) -> NaiveDate {
    let y = year as i64;
    let (a, b, c) = (y.rem_euclid(19), y.div_euclid(100), y.rem_euclid(100));
    let (d, e, f) = (b.div_euclid(4), b.rem_euclid(4), (b + 8).div_euclid(25));
    let g = (b - f + 1).div_euclid(3);
    let h = (19 * a + b - d - g + 15).rem_euclid(30);
    let (i, k) = (c.div_euclid(4), c.rem_euclid(4));
    let l = (32 + 2 * e + 2 * i - h - k).rem_euclid(7);
    let m = (a + 11 * h + 22 * l).div_euclid(451);
    let month = (h + l - 7 * m + 114).div_euclid(31);
    let day = (h + l - 7 * m + 114).rem_euclid(31) + 1;
    NaiveDate::from_ymd_opt(year, month as u32, day as u32).unwrap_or_default()
}

/// Built-in public holidays for countries no service covers. Checked against Wikipedia's "Public holidays in Gabon",
/// holidaydb.com and calendarific.com (Oct 2026). Eid dates follow the moon and are announced each year, so they're
/// left out, and so is 30 August (Liberation Day, decreed a national day in 2024; sources differ on whether it's a day off).
struct Builtin {
    fixed: &'static [(u32, u32, &'static str)],
    after_easter: &'static [(i64, &'static str)],
    note: &'static str,
}

fn builtin(cc: &str) -> Option<Builtin> {
    match cc {
        "GA" => Some(Builtin {
            fixed: &[
                (1, 1, "New Year's Day"),
                (4, 17, "Women's Day"),
                (5, 1, "Labour Day"),
                (8, 15, "Assumption Day"),
                (8, 16, "Independence Day"),
                (8, 17, "Independence Day holiday"),
                (11, 1, "All Saints' Day"),
                (12, 25, "Christmas Day"),
            ],
            after_easter: &[(1, "Easter Monday"), (39, "Ascension Day"), (50, "Whit Monday")],
            note: "Eid al-Fitr and Eid al-Adha move with the moon each year, so they aren't on it",
        }),
        _ => None,
    }
}

pub fn has_builtin(cc: &str) -> bool {
    builtin(cc).is_some()
}

pub fn builtin_holidays(cc: &str, year: i32) -> Option<Vec<Value>> {
    let b = builtin(cc)?;
    let e = easter(year);
    let mk = |d: NaiveDate, name: &str| json!({ "date": iso(d), "localName": name, "name": name, "global": true, "counties": null, "types": ["Public"] });
    let mut out: Vec<Value> = b.fixed.iter().map(|(m, d, n)| mk(NaiveDate::from_ymd_opt(year, *m, *d).unwrap_or_default(), n)).collect();
    out.extend(b.after_easter.iter().map(|(n, name)| mk(e + Duration::days(*n), name)));
    out.sort_by(|x, y| x["date"].as_str().unwrap_or("").cmp(y["date"].as_str().unwrap_or("")));
    Some(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Nager,
    Calendarific,
    Builtin,
}

/// One country's list for one year, from the first source that has it. `cov` is Nager.Date's coverage (None when unknown).
pub async fn holiday_list(db: &Db, cc: &str, year: i32, cov: Option<bool>) -> Result<Option<(Vec<Value>, Source)>> {
    if cov != Some(false)
        && let Some(l) = holidays(db, cc, year).await?
    {
        return Ok(Some((l, Source::Nager)));
    }
    if let Some(c) = calendarific(db, cc, year).await?.filter(|c| !c.is_empty()) {
        return Ok(Some((c, Source::Calendarific)));
    }
    Ok(builtin_holidays(cc, year).map(|b| (b, Source::Builtin)))
}

fn builtin_note(cc: &str) -> String {
    format!(" That's from my own list for {}, since my holiday service doesn't cover it. {}.", country_name(cc), builtin(cc).map(|b| b.note).unwrap_or("undefined"))
}

/// A holiday as the replies read it (the list itself stays in its cached JSON shape).
#[derive(Debug, Clone)]
pub struct Holiday {
    pub date: Option<String>,
    pub name: String,
    name_raw: Option<Value>,
    local_raw: Option<Value>,
    pub global: bool,
}

impl Holiday {
    pub fn of(v: &Value) -> Holiday {
        Holiday {
            date: v.get("date").and_then(Value::as_str).map(str::to_string),
            name: und(v.get("name")),
            name_raw: v.get("name").cloned(),
            local_raw: v.get("localName").cloned(),
            global: v.get("global").is_some_and(truthy),
        }
    }
    fn day(&self) -> Option<NaiveDate> {
        self.date.as_deref().and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
    }
}

fn views(list: &[Value]) -> Vec<Holiday> {
    list.iter().map(Holiday::of).collect()
}

/// A holiday's stretch of days off, and where a day or two of leave would join it to the next weekend.
#[derive(Debug, Clone)]
pub struct Break {
    pub holiday: Holiday,
    pub start: NaiveDate,
    pub end: NaiveDate,
    pub days: i64,
    pub take: Option<Vec<NaiveDate>>,
    /// start, end, days
    pub joined: Option<(NaiveDate, NaiveDate, i64)>,
}

fn iso(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

pub fn long_breaks(list: &[Holiday], cc: &str, from: NaiveDate) -> Vec<Break> {
    let wk = weekend_of(cc);
    let off: HashSet<String> = list.iter().filter(|h| h.global).filter_map(|h| h.date.clone()).collect();
    let is_off = |d: NaiveDate| wk.contains(&d.weekday().number_from_monday()) || off.contains(&iso(d));
    let run = |d: NaiveDate| {
        let (mut s, mut e) = (d, d);
        while is_off(s - Duration::days(1)) {
            s -= Duration::days(1);
        }
        while is_off(e + Duration::days(1)) {
            e += Duration::days(1);
        }
        (s, e)
    };
    let from_iso = iso(from);
    let mut out: Vec<Break> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for h in list.iter().filter(|x| x.global) {
        let Some(date) = h.date.as_deref() else { continue };
        if date < from_iso.as_str() {
            continue;
        }
        let Some(d) = h.day() else { continue };
        let (s, e) = run(d);
        if !seen.insert(iso(s)) {
            continue;
        }
        let days = (e - s).num_days() + 1;
        let mut b = Break { holiday: h.clone(), start: s, end: e, days, take: None, joined: None };
        // A bridge: one or two working days next to the break that reach another day off.
        let mut best: Option<(NaiveDate, NaiveDate, i64, Vec<NaiveDate>)> = None;
        for dir in [1i64, -1] {
            for k in [1i64, 2] {
                let mut take: Vec<NaiveDate> = Vec::new();
                let edge = if dir > 0 { e } else { s };
                let mut ok = true;
                for i in 1..=k {
                    let x = edge + Duration::days(dir * i);
                    if is_off(x) {
                        ok = false;
                        break;
                    }
                    take.push(x);
                }
                if !ok {
                    continue;
                }
                let beyond = edge + Duration::days(dir * (k + 1));
                if !is_off(beyond) {
                    continue;
                }
                let r = run(beyond);
                let (ns, ne) = if dir > 0 { (s, r.1) } else { (r.0, e) };
                let total = (ne - ns).num_days() + 1;
                let better = match &best {
                    None => true,
                    Some((_, _, bd, bt)) => total as f64 / take.len() as f64 > *bd as f64 / bt.len() as f64,
                };
                if total >= 4 && better {
                    take.sort();
                    best = Some((ns, ne, total, take));
                }
            }
        }
        if let Some((bs, be, bd, bt)) = best {
            b.take = Some(bt);
            b.joined = Some((bs, be, bd));
        }
        if days >= 3 || b.take.is_some() {
            out.push(b);
        }
    }
    out
}

fn dd(d: NaiveDate) -> String {
    d.format("%a %-d %b").to_string()
}

fn dd_of(h: &Holiday) -> String {
    h.day().map(dd).unwrap_or_else(|| "Invalid DateTime".into())
}

fn take_words(t: &[NaiveDate]) -> String {
    if t.len() == 1 {
        dd(t[0])
    } else {
        format!("{} and {}", t[0].format("%a %-d"), dd(t[1]))
    }
}

fn break_line(b: &Break) -> String {
    match (&b.take, &b.joined) {
        (Some(t), Some(j)) => format!("{} ({}): take {} off for {} days in a row.", dd_of(&b.holiday), b.holiday.name, take_words(t), j.2),
        _ => format!("{} ({}): {} days off, {} to {}.", dd_of(&b.holiday), b.holiday.name, b.days, b.start.format("%a"), b.end.format("%a")),
    }
}

/* ---------------- actions ---------------- */

const ASK_Q: &str = "Which country should I use for public holidays? The name or a two-letter code works, like Kenya or FR.";

fn ask_needed(a: &Value, user: &User) -> Option<Ask> {
    if a.get("country").is_some_and(truthy) || country_for(user, None).0.is_some() {
        None
    } else {
        Some(Ask::new("country", ASK_Q))
    }
}

fn fill_country(need: &str, answer: &str) -> Option<Map<String, Value>> {
    if need != "country" {
        return None;
    }
    resolve_country(answer).map(|cc| obj! { "country" => cc, "remember" => true })
}

async fn prepare(db: &Db, user: &mut User, a: &Value) -> Result<(String, String, Option<bool>)> {
    let said = a.get("country").and_then(Value::as_str).filter(|s| !s.is_empty());
    let (cc, guessed) = country_for(user, said);
    let Some(cc) = cc else {
        match said {
            Some(s) => bail!("I don't know a country called \"{s}\". Try its English name or its two-letter code?"),
            None => bail!("{ASK_Q}"),
        }
    };
    if a.get("remember").is_some_and(truthy) && !user.prefs.get("country").is_some_and(truthy) {
        set_prefs(db, user, obj! { "country" => cc.clone() }).await?;
    }
    let cov = covered(db, &cc).await?;
    if cov == Some(false) && config().calendarific_key.is_empty() && !has_builtin(&cc) {
        bail!("Nager.Date, where I get public holidays, doesn't cover {} yet, so I can't list them. The government's own site will have them.", country_name(&cc));
    }
    let note = if guessed { " (I'm going by your time zone; say \"my country is ...\" if that's wrong.)".to_string() } else { String::new() };
    Ok((cc, note, cov))
}

fn unreachable_err() -> anyhow::Error {
    anyhow!("I couldn't reach the public holidays service just now. Try again in a few minutes.")
}

fn not_listed(cc: &str) -> anyhow::Error {
    anyhow!("I couldn't find a list of public holidays for {} just now. The government's own site will have them.", country_name(cc))
}

fn next_action() -> Action {
    Action::new("holiday.next", 1, r#"The next public holiday in the person's country (or a named one), with any long weekend it makes. Data from Nager.Date, Calendarific where Nager.Date has none, or a small built-in list (Gabon)."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"country":{"type":"string","maxLength":40},"remember":{"type":"boolean"}}}"#)
        .needs(|a, ctx| async move { Ok(ask_needed(&a, &ctx.user)) })
        .fill(|need, answer, _args, _ctx| fill_country(need, answer))
        .run(|a, ctx| async move {
            let mut user = ctx.user.clone();
            let (cc, guess, cov) = prepare(&ctx.db, &mut user, &a).await?;
            let today = local(ctx.now, &user.tz).date_naive();
            let Some((now_list, source)) = holiday_list(&ctx.db, &cc, today.year(), cov).await? else {
                return Err(if cov == Some(false) { not_listed(&cc) } else { unreachable_err() });
            };
            let later = if today.month() >= 10 { holiday_list(&ctx.db, &cc, today.year() + 1, cov).await? } else { None };
            let mut raw = now_list;
            raw.extend(later.map(|l| l.0).unwrap_or_default());
            let list = views(&raw);
            let note = format!("{}{guess}", if source == Source::Builtin { builtin_note(&cc) } else { String::new() });
            let today_iso = iso(today);
            let ahead: Vec<&Holiday> = list.iter().filter(|h| h.date.as_deref().is_some_and(|d| d >= today_iso.as_str())).collect();
            if ahead.is_empty() {
                return Ok(ActionResult::reply(format!("No more public holidays listed for {} this year.{note}", country_name(&cc))));
            }
            let h = ahead[0];
            let d = h.day();
            let days = d.map(|d| (d - today).num_days() as f64).unwrap_or(f64::NAN);
            let br = long_breaks(&list, &cc, today).into_iter().find(|b| b.holiday.date == h.date || d.is_some_and(|hd| b.start <= hd && b.end >= hd));
            let extra = match &br {
                Some(b) => match (&b.take, &b.joined) {
                    (Some(t), Some(j)) => format!(" Taking {} off makes it {} days in a row.", take_words(t), j.2),
                    _ if b.days >= 3 => format!(" That's {} days off, {} to {}.", b.days, b.start.format("%a"), b.end.format("%a")),
                    _ => String::new(),
                },
                None => String::new(),
            };
            let region = if h.global { "" } else { " (some regions only)" };
            let after = ahead.get(1).map(|n| format!(" After that: {}, {}.", n.name, dd_of(n))).unwrap_or_default();
            let local_name = match &h.local_raw {
                Some(l) if truthy(l) && h.local_raw != h.name_raw => format!(" ({})", js_string(l)),
                _ => String::new(),
            };
            let when = if days == 0.0 {
                "today".to_string()
            } else if days == 1.0 {
                "tomorrow".to_string()
            } else {
                format!("in {}", plural(days, "day"))
            };
            Ok(ActionResult::reply(format!("Next public holiday in {}: {}{local_name}{region}, {}, {when}.{extra}{after}{note}", country_name(&cc), h.name, dd_of(h))))
        })
}

fn long_action() -> Action {
    Action::new("holiday.long", 1, r#"Long weekends left this year (or a given year) in the person's country: breaks of three days or more, and where taking one or two days off joins a holiday to a weekend."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"country":{"type":"string","maxLength":40},"year":{"type":"integer","minimum":2000,"maximum":2100},"remember":{"type":"boolean"}}}"#)
        .needs(|a, ctx| async move { Ok(ask_needed(&a, &ctx.user)) })
        .fill(|need, answer, _args, _ctx| fill_country(need, answer))
        .run(|a, ctx| async move {
            let mut user = ctx.user.clone();
            let (cc, guess, cov) = prepare(&ctx.db, &mut user, &a).await?;
            let today = local(ctx.now, &user.tz).date_naive();
            let year = a.get("year").and_then(Value::as_i64).map(|y| y as i32).unwrap_or(today.year());
            let Some((got, source)) = holiday_list(&ctx.db, &cc, year, cov).await? else {
                return Err(if cov == Some(false) { not_listed(&cc) } else { unreachable_err() });
            };
            let note = format!("{guess}{}", if source == Source::Builtin { format!("\n\n{}", js_trim(&builtin_note(&cc))) } else { String::new() });
            let from = if year == today.year() { today } else { NaiveDate::from_ymd_opt(year, 1, 1).unwrap_or_default() };
            let next = holiday_list(&ctx.db, &cc, year + 1, cov).await?.map(|l| l.0).unwrap_or_default();
            let cutoff = format!("{}-01-08", year + 1);
            let mut all = views(&got);
            all.extend(views(&next).into_iter().filter(|h| h.date.as_deref().is_some_and(|d| d < cutoff.as_str())));
            let ys = year.to_string();
            let brs: Vec<Break> = long_breaks(&all, &cc, from).into_iter().filter(|b| b.holiday.date.as_deref().is_some_and(|d| d.starts_with(&ys))).collect();
            if brs.is_empty() {
                return Ok(ActionResult::reply(format!("No long weekends left in {} for {year}, even with a day or two off.{note}", country_name(&cc))));
            }
            let mut lines = vec![format!("Long weekends in {}{}:", country_name(&cc), if year == today.year() { " for the rest of the year".to_string() } else { format!(" in {year}") })];
            lines.extend(brs.iter().take(8).map(|b| format!("- {}", break_line(b))));
            Ok(ActionResult::reply(lines.join("\n") + &note))
        })
}

/// Only what's already cached (or built in), so the brief never waits on the network.
async fn year_cached(db: &Db, cc: &str, y: i32, now: DateTime<Utc>) -> Result<Vec<Value>> {
    if let Some(v) = cache_get(db, &format!("nager:{cc}:{y}"), 30 * 86_400_000, now).await? {
        return Ok(v.as_array().cloned().unwrap_or_default());
    }
    if let Some(v) = cache_get(db, &format!("cal:{cc}:{y}"), 30 * 86_400_000, now).await? {
        return Ok(v.as_array().cloned().unwrap_or_default());
    }
    Ok(builtin_holidays(cc, y).unwrap_or_default())
}

fn trimmed(m: &Caps, a: usize, b: usize) -> Option<String> {
    m.get(a).or(m.get(b)).filter(|s| !s.is_empty()).map(|s| js_trim(s).to_string())
}

/// `holidays` or `calendarific`, as the daily job picks between them.
async fn load(db: &Db, nager: bool, cc: &str, y: i32) -> Result<()> {
    if nager {
        holidays(db, cc, y).await?;
    } else {
        calendarific(db, cc, y).await?;
    }
    Ok(())
}

pub fn register() {
    crate::policy::registry::register(vec![next_action(), long_action()]);

    plugins::add_rules(vec![
        rule(js_re!(r#"^(?:when'?s|when is|what'?s)?\s*(?:the\s+)?next\s+(?:public\s+|bank\s+|national\s+)?holiday(?:\s+(?:in|for)\s+(?:the\s+)?([a-z][a-z .'-]{1,38}?))?\??$|^(?:any\s+)?(?:public|bank)\s+holidays?\s+(?:coming up|soon)(?:\s+(?:in|for)\s+(?:the\s+)?([a-z][a-z .'-]{1,38}?))?$"#, "i"), |m| {
            Some(Intent::new("holiday.next", match trimmed(m, 1, 2) {
                Some(c) => obj! { "country" => c },
                None => obj! {},
            }))
        }),
        rule(js_re!(r#"^(?:any\s+|show\s+|my\s+)?long weekends?(?:\s+(?:this year|left|coming up|in (\d{4})))?(?:\s+(?:in|for)\s+(?:the\s+)?([a-z][a-z .'-]{1,38}?))?$|^(?:public|bank)\s+holidays\s+(?:this year|in (\d{4}))(?:\s+(?:in|for)\s+(?:the\s+)?([a-z][a-z .'-]{1,38}?))?$|^when (?:can|should) i take (?:a )?(?:day|days) off$"#, "i"), |m| {
            let mut args = Map::new();
            if let Some(y) = m.get(1).or(m.get(3)).filter(|s| !s.is_empty()) {
                args.insert("year".into(), json!(y.parse::<i64>().unwrap_or(0)));
            }
            if let Some(c) = trimmed(m, 2, 4) {
                args.insert("country".into(), json!(c));
            }
            Some(Intent::new("holiday.long", args))
        }),
    ]);
    plugins::add_examples("holiday.next", &["next public holiday", "when is the next holiday", "next bank holiday in the UK"]);
    plugins::add_examples("holiday.long", &["long weekends this year", "long weekends", "public holidays this year in Kenya"]);
    plugins::add_cues("holiday", &["holiday", "holidays", "public holiday", "bank holiday", "long weekend", "day off", "days off", "my country"]);
    plugins::add_capability(
        Card {
            key: "holidays".into(),
            name: "Holidays and long weekends".into(),
            cues: ["public holiday", "bank holiday", "holidays", "long weekend", "day off", "days off"].map(String::from).to_vec(),
            what: "Your country's public holidays, and the long weekends in them, including where taking a day or two off makes a long break.".into(),
            say: ["next public holiday", "long weekends this year", "my country is Kenya"].map(String::from).to_vec(),
            then: "A line in your morning note a week before a holiday and the day before. I use your country; say \"my country is ...\" if I have it wrong.".into(),
            limits: Some("From Nager.Date, which covers about 120 countries, with Calendarific and a small built-in list (Gabon) behind it. If I have nothing for your country I'll say so.".into()),
        },
        "Your day",
    );

    plugins::add_brief_section("home_holiday", 35.0, |db, user, now, _opts| async move {
        if !solid(&user) {
            return Ok(vec![]);
        }
        let cc = country_for(&user, None).0.unwrap_or_default();
        let today = local(now, &user.tz).date_naive();
        let mut raw = year_cached(&db, &cc, today.year(), now).await?;
        raw.extend(year_cached(&db, &cc, today.year() + 1, now).await?);
        let list = views(&raw);
        for n in [1i64, 7] {
            let want = iso(today + Duration::days(n));
            if let Some(h) = list.iter().find(|x| x.global && x.date.as_deref() == Some(want.as_str())) {
                return Ok(vec![if n == 1 { format!("Tomorrow is {}, a public holiday.", h.name) } else { format!("{} is a week today, {}, a public holiday.", h.name, dd_of(h)) }]);
            }
        }
        Ok(vec![])
    });

    // Once a day, keep each member country's holidays fresh in the cache (one request a country a week), so the brief never waits on the network.
    plugins::add_system_job("home_holidays", "37 3 * * *");
    scheduler::on_job("home_holidays", |_job, deps| async move {
        let now = Utc::now();
        let users: Vec<User> = deps.db.query("SELECT * FROM users", params![]).await?.iter().map(User::from_row).collect();
        let mut ccs: Vec<String> = Vec::new();
        for u in users.iter().filter(|u| solid(u)) {
            let cc = country_for(u, None).0.unwrap_or_default();
            if !ccs.contains(&cc) {
                ccs.push(cc);
            }
        }
        for cc in ccs.iter().take(40) {
            let utc = local(now, "UTC");
            let y = utc.year();
            let nager = covered(&deps.db, cc).await? != Some(false);
            load(&deps.db, nager, cc, y).await?;
            if utc.month() >= 11 {
                load(&deps.db, nager, cc, y + 1).await?;
            }
        }
        Ok(())
    });
}
