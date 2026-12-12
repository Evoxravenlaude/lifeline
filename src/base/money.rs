//! Port of `lifeline-ts/src/core/money.ts` (53 lines of TypeScript).
//!
//! Whose money, in which currency. lifeline is used worldwide, so nothing assumes one country:
//! an amount with no currency is in the person's own, set by them ("my currency is EUR"), or by
//! the country they told us, or guessed from their time zone, or US dollars as a last resort.

use crate::prelude::*;

fn by_country(c: &str) -> Option<&'static str> {
    Some(match c {
        "NG" => "NGN", "GA" => "XAF", "CM" => "XAF", "CG" => "XAF", "TD" => "XAF", "CF" => "XAF", "GQ" => "XAF", "SN" => "XOF", "CI" => "XOF", "BJ" => "XOF", "TG" => "XOF", "BF" => "XOF", "ML" => "XOF", "NE" => "XOF",
        "GH" => "GHS", "KE" => "KES", "UG" => "UGX", "TZ" => "TZS", "RW" => "RWF", "ET" => "ETB", "ZA" => "ZAR", "EG" => "EGP", "MA" => "MAD", "DZ" => "DZD", "TN" => "TND", "ZM" => "ZMW", "ZW" => "USD", "AO" => "AOA",
        "US" => "USD", "CA" => "CAD", "MX" => "MXN", "BR" => "BRL", "AR" => "ARS", "CL" => "CLP", "CO" => "COP", "PE" => "PEN",
        "GB" => "GBP", "IE" => "EUR", "FR" => "EUR", "DE" => "EUR", "ES" => "EUR", "IT" => "EUR", "PT" => "EUR", "NL" => "EUR", "BE" => "EUR", "AT" => "EUR", "FI" => "EUR", "GR" => "EUR",
        "CH" => "CHF", "SE" => "SEK", "NO" => "NOK", "DK" => "DKK", "PL" => "PLN", "CZ" => "CZK", "HU" => "HUF", "RO" => "RON", "TR" => "TRY", "UA" => "UAH", "RU" => "RUB",
        "AE" => "AED", "SA" => "SAR", "QA" => "QAR", "IL" => "ILS", "IN" => "INR", "PK" => "PKR", "BD" => "BDT", "LK" => "LKR", "NP" => "NPR",
        "CN" => "CNY", "HK" => "HKD", "TW" => "TWD", "JP" => "JPY", "KR" => "KRW", "SG" => "SGD", "MY" => "MYR", "ID" => "IDR", "PH" => "PHP", "TH" => "THB", "VN" => "VND",
        "AU" => "AUD", "NZ" => "NZD",
        _ => return None,
    })
}

/// A time zone's country, for the common ones; enough to guess a currency until the person says.
fn tz_country(tz: &str) -> Option<&'static str> {
    Some(match tz {
        "Africa/Lagos" => "NG", "Africa/Libreville" => "GA", "Africa/Douala" => "CM", "Africa/Accra" => "GH", "Africa/Nairobi" => "KE", "Africa/Kampala" => "UG", "Africa/Dar_es_Salaam" => "TZ",
        "Africa/Kigali" => "RW", "Africa/Addis_Ababa" => "ET", "Africa/Johannesburg" => "ZA", "Africa/Cairo" => "EG", "Africa/Casablanca" => "MA", "Africa/Dakar" => "SN", "Africa/Abidjan" => "CI",
        "Europe/London" => "GB", "Europe/Dublin" => "IE", "Europe/Paris" => "FR", "Europe/Berlin" => "DE", "Europe/Madrid" => "ES", "Europe/Rome" => "IT", "Europe/Lisbon" => "PT", "Europe/Amsterdam" => "NL",
        "Europe/Brussels" => "BE", "Europe/Vienna" => "AT", "Europe/Zurich" => "CH", "Europe/Stockholm" => "SE", "Europe/Oslo" => "NO", "Europe/Copenhagen" => "DK", "Europe/Warsaw" => "PL",
        "Europe/Istanbul" => "TR", "Europe/Kyiv" => "UA", "Europe/Athens" => "GR", "Europe/Helsinki" => "FI",
        "Asia/Dubai" => "AE", "Asia/Riyadh" => "SA", "Asia/Qatar" => "QA", "Asia/Jerusalem" => "IL", "Asia/Kolkata" => "IN", "Asia/Karachi" => "PK", "Asia/Dhaka" => "BD", "Asia/Shanghai" => "CN",
        "Asia/Hong_Kong" => "HK", "Asia/Taipei" => "TW", "Asia/Tokyo" => "JP", "Asia/Seoul" => "KR", "Asia/Singapore" => "SG", "Asia/Kuala_Lumpur" => "MY", "Asia/Jakarta" => "ID", "Asia/Manila" => "PH",
        "Asia/Bangkok" => "TH", "Asia/Ho_Chi_Minh" => "VN", "Australia/Sydney" => "AU", "Australia/Melbourne" => "AU", "Pacific/Auckland" => "NZ",
        "America/Toronto" => "CA", "America/Vancouver" => "CA", "America/Mexico_City" => "MX", "America/Sao_Paulo" => "BR", "America/Argentina/Buenos_Aires" => "AR", "America/Bogota" => "CO",
        "America/Lima" => "PE", "America/Santiago" => "CL",
        _ => return None,
    })
}

pub fn country_of(user: &User) -> Option<String> {
    let c = user.pref("country").as_str().map(str::to_uppercase).unwrap_or_default();
    if !c.is_empty() {
        return Some(c);
    }
    if let Some(c) = tz_country(&user.tz) {
        return Some(c.to_string());
    }
    if js_re!(r"^America\/").test(&user.tz) {
        return Some("US".into());
    }
    if js_re!(r"^Europe\/").test(&user.tz) {
        return Some("DE".into()); // the euro, the commonest guess for Europe
    }
    None
}

pub fn user_currency(user: &User) -> String {
    let own = user.pref("currency").as_str().map(str::to_uppercase).unwrap_or_default();
    if js_re!(r"^[A-Z]{3}$").test(&own) {
        return own;
    }
    country_of(user).and_then(|c| by_country(&c)).unwrap_or("USD").to_string()
}

/// Node's ICU (en-GB, `currencyDisplay: "narrowSymbol"`) for every currency `Intl.supportedValuesOf("currency")`
/// lists: (code, symbol, default fraction digits, a no-break space between symbol and number).
const CURRENCIES: [(&str, &str, usize, bool); 162] = [
    ("AED", "AED", 2, true),
    ("AFN", "\u{60b}", 0, false),
    ("ALL", "ALL", 0, true),
    ("AMD", "\u{58f}", 2, false),
    ("ANG", "ANG", 2, true),
    ("AOA", "Kz", 2, true),
    ("ARS", "$", 2, false),
    ("AUD", "$", 2, false),
    ("AWG", "AWG", 2, true),
    ("AZN", "\u{20bc}", 2, false),
    ("BAM", "KM", 2, true),
    ("BBD", "$", 2, false),
    ("BDT", "\u{9f3}", 2, false),
    ("BGN", "BGN", 2, true),
    ("BHD", "BHD", 3, true),
    ("BIF", "BIF", 0, true),
    ("BMD", "$", 2, false),
    ("BND", "$", 2, false),
    ("BOB", "Bs", 2, true),
    ("BRL", "R$", 2, false),
    ("BSD", "$", 2, false),
    ("BTN", "BTN", 2, true),
    ("BWP", "P", 2, true),
    ("BYN", "BYN", 2, true),
    ("BZD", "$", 2, false),
    ("CAD", "$", 2, false),
    ("CDF", "CDF", 2, true),
    ("CHF", "CHF", 2, true),
    ("CLP", "$", 0, false),
    ("CNY", "\u{a5}", 2, false),
    ("COP", "$", 0, false),
    ("CRC", "\u{20a1}", 2, false),
    ("CUC", "$", 2, false),
    ("CUP", "$", 2, false),
    ("CVE", "CVE", 2, true),
    ("CZK", "K\u{10d}", 2, true),
    ("DJF", "DJF", 0, true),
    ("DKK", "kr", 2, true),
    ("DOP", "$", 2, false),
    ("DZD", "DZD", 2, true),
    ("EGP", "E\u{a3}", 2, false),
    ("ERN", "ERN", 2, true),
    ("ETB", "ETB", 2, true),
    ("EUR", "\u{20ac}", 2, false),
    ("FJD", "$", 2, false),
    ("FKP", "\u{a3}", 2, false),
    ("GBP", "\u{a3}", 2, false),
    ("GEL", "\u{20be}", 2, false),
    ("GHS", "GH\u{20b5}", 2, false),
    ("GIP", "\u{a3}", 2, false),
    ("GMD", "GMD", 2, true),
    ("GNF", "FG", 0, true),
    ("GTQ", "Q", 2, true),
    ("GYD", "$", 2, false),
    ("HKD", "$", 2, false),
    ("HNL", "L", 2, true),
    ("HRK", "kn", 2, true),
    ("HTG", "HTG", 2, true),
    ("HUF", "Ft", 0, true),
    ("IDR", "Rp", 0, true),
    ("ILS", "\u{20aa}", 2, false),
    ("INR", "\u{20b9}", 2, false),
    ("IQD", "IQD", 0, true),
    ("IRR", "IRR", 0, true),
    ("ISK", "kr", 0, true),
    ("JMD", "$", 2, false),
    ("JOD", "JOD", 3, true),
    ("JPY", "\u{a5}", 0, false),
    ("KES", "KES", 2, true),
    ("KGS", "\u{20c0}", 2, false),
    ("KHR", "\u{17db}", 2, false),
    ("KMF", "CF", 0, true),
    ("KPW", "\u{20a9}", 0, false),
    ("KRW", "\u{20a9}", 0, false),
    ("KWD", "KWD", 3, true),
    ("KYD", "$", 2, false),
    ("KZT", "\u{20b8}", 2, false),
    ("LAK", "\u{20ad}", 0, false),
    ("LBP", "L\u{a3}", 0, false),
    ("LKR", "Rs", 2, true),
    ("LRD", "$", 2, false),
    ("LSL", "LSL", 2, true),
    ("LYD", "LYD", 3, true),
    ("MAD", "MAD", 2, true),
    ("MDL", "MDL", 2, true),
    ("MGA", "Ar", 0, true),
    ("MKD", "MKD", 2, true),
    ("MMK", "K", 0, true),
    ("MNT", "\u{20ae}", 2, false),
    ("MOP", "MOP", 2, true),
    ("MRU", "MRU", 2, true),
    ("MUR", "Rs", 2, true),
    ("MVR", "MVR", 2, true),
    ("MWK", "MWK", 2, true),
    ("MXN", "$", 2, false),
    ("MYR", "RM", 2, true),
    ("MZN", "MZN", 2, true),
    ("NAD", "$", 2, false),
    ("NGN", "\u{20a6}", 2, false),
    ("NIO", "C$", 2, false),
    ("NOK", "kr", 2, true),
    ("NPR", "Rs", 2, true),
    ("NZD", "$", 2, false),
    ("OMR", "OMR", 3, true),
    ("PAB", "PAB", 2, true),
    ("PEN", "PEN", 2, true),
    ("PGK", "PGK", 2, true),
    ("PHP", "\u{20b1}", 2, false),
    ("PKR", "Rs", 0, true),
    ("PLN", "z\u{142}", 2, true),
    ("PYG", "\u{20b2}", 0, false),
    ("QAR", "QAR", 2, true),
    ("RON", "lei", 2, true),
    ("RSD", "RSD", 2, true),
    ("RUB", "\u{20bd}", 2, false),
    ("RWF", "RF", 0, true),
    ("SAR", "SAR", 2, true),
    ("SBD", "$", 2, false),
    ("SCR", "SCR", 2, true),
    ("SDG", "SDG", 2, true),
    ("SEK", "kr", 2, true),
    ("SGD", "$", 2, false),
    ("SHP", "\u{a3}", 2, false),
    ("SLE", "SLE", 2, true),
    ("SLL", "SLL", 0, true),
    ("SOS", "SOS", 0, true),
    ("SRD", "$", 2, false),
    ("SSP", "\u{a3}", 2, false),
    ("STN", "Db", 2, true),
    ("SVC", "SVC", 2, true),
    ("SYP", "\u{a3}", 0, false),
    ("SZL", "SZL", 2, true),
    ("THB", "\u{e3f}", 2, false),
    ("TJS", "TJS", 2, true),
    ("TMT", "TMT", 2, true),
    ("TND", "TND", 3, true),
    ("TOP", "T$", 2, false),
    ("TRY", "\u{20ba}", 2, false),
    ("TTD", "$", 2, false),
    ("TWD", "$", 2, false),
    ("TZS", "TZS", 2, true),
    ("UAH", "\u{20b4}", 2, false),
    ("UGX", "UGX", 0, true),
    ("USD", "$", 2, false),
    ("UYU", "$", 2, false),
    ("UZS", "UZS", 2, true),
    ("VES", "VES", 2, true),
    ("VND", "\u{20ab}", 0, false),
    ("VUV", "VUV", 0, true),
    ("WST", "WST", 2, true),
    ("XAF", "FCFA", 0, true),
    ("XCD", "$", 2, false),
    ("XCG", "Cg.", 2, true),
    ("XDR", "XDR", 2, true),
    ("XOF", "F\u{202f}CFA", 0, true),
    ("XPF", "CFPF", 0, true),
    ("XSU", "XSU", 2, true),
    ("YER", "YER", 0, true),
    ("ZAR", "R", 2, true),
    ("ZMW", "ZK", 2, true),
    ("ZWG", "ZWG", 2, true),
    ("ZWL", "ZWL", 2, true),
];

/// The decimal digits of |x| as the shortest round-trip form (what ICU formats from), and the power of ten of the
/// first digit's position: 1234.5 is ("12345", 4).
fn shortest_digits(x: f64) -> (Vec<u8>, i32) {
    let s = format!("{:e}", x.abs());
    let (m, e) = s.split_once('e').unwrap_or((&s, "0"));
    let e: i32 = e.parse().unwrap_or(0);
    let digits: Vec<u8> = m.bytes().filter(u8::is_ascii_digit).map(|b| b - b'0').collect();
    (digits, e + 1)
}

/// |x| with grouping and `min..=max` fraction digits, rounded half away from zero on the shortest decimal form.
fn group_decimal(x: f64, min_frac: usize, max_frac: usize) -> String {
    let (digits, point) = shortest_digits(x);
    // int part digits and fraction digits as a plain digit string
    let mut int_part: Vec<u8> = Vec::new();
    let mut frac: Vec<u8> = Vec::new();
    for (i, d) in digits.iter().enumerate() {
        if (i as i32) < point { int_part.push(*d) } else { frac.push(*d) }
    }
    if point > digits.len() as i32 {
        int_part.resize(point as usize, 0);
    }
    if point < 0 {
        let mut z = vec![0u8; (-point) as usize];
        z.extend(frac);
        frac = z;
    }
    if digits == [0] {
        int_part.clear();
        frac.clear();
    }
    if frac.len() > max_frac {
        let round_up = frac[max_frac] >= 5;
        frac.truncate(max_frac);
        if round_up {
            let mut carry = true;
            for d in frac.iter_mut().rev().chain(int_part.iter_mut().rev()) {
                if *d == 9 { *d = 0 } else { *d += 1; carry = false; break; }
            }
            if carry {
                int_part.insert(0, 1);
            }
        }
    }
    while frac.len() > min_frac && frac.last() == Some(&0) {
        frac.pop();
    }
    while frac.len() < min_frac {
        frac.push(0);
    }
    while int_part.len() > 1 && int_part[0] == 0 {
        int_part.remove(0);
    }
    if int_part.is_empty() {
        int_part.push(0);
    }
    let n = int_part.len();
    let mut out = String::new();
    for (i, d) in int_part.iter().enumerate() {
        if i > 0 && (n - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push((b'0' + d) as char);
    }
    if !frac.is_empty() {
        out.push('.');
        out.extend(frac.iter().map(|d| (b'0' + d) as char));
    }
    out
}

/// `n.toLocaleString("en-GB")` for a whole number (or NaN, ±Infinity).
fn locale_int(n: f64) -> String {
    if n.is_nan() {
        return "NaN".into();
    }
    let sign = if n.is_sign_negative() { "-" } else { "" };
    if n.is_infinite() {
        return format!("{sign}\u{221e}");
    }
    format!("{sign}{}", group_decimal(n, 0, 3))
}

/// "€12,450" style, in the person's locale-neutral English, with the symbol when one is known.
pub fn money(amount: f64, currency: &str) -> String {
    // `new Intl.NumberFormat("en-GB", { style: "currency", currency, currencyDisplay: "narrowSymbol",
    // maximumFractionDigits: amount % 1 ? 2 : 0 })`; a malformed code is a RangeError and takes the fallback.
    if !js_re!(r"^[A-Za-z]{3}$").test(currency) {
        // Math.round keeps the sign of a negative that rounds to zero (-0), and toLocaleString prints it.
        let r = js_round(amount);
        let r = if r == 0.0 && amount.is_sign_negative() { -0.0 } else { r };
        return format!("{} {currency}", locale_int(r));
    }
    let code = currency.to_ascii_uppercase();
    let (symbol, digits, space) = match CURRENCIES.iter().find(|(c, ..)| *c == code) {
        Some((_, s, d, sp)) => (s.to_string(), *d, *sp),
        None => (code.clone(), 2, true),
    };
    let fractional = amount % 1.0 != 0.0 && !(amount % 1.0).is_nan();
    let max = if fractional { 2 } else { 0 };
    let min = digits.min(max);
    let sign = if amount.is_sign_negative() && !amount.is_nan() { "-" } else { "" };
    let sep = if space && amount.is_finite() { "\u{a0}" } else { "" };
    let number = if amount.is_nan() {
        "NaN".to_string()
    } else if amount.is_infinite() {
        "\u{221e}".to_string()
    } else {
        group_decimal(amount, min, max)
    };
    format!("{sign}{symbol}{sep}{number}")
}
