//! Port of `lifeline-ts/src/modules/features/tech/devtools.ts` (316 lines of TypeScript).
//!
//! Instant developer tools (no network): JSON formatting, base64, URL encoding, unix time, UUIDs,
//! cron in plain words, regex testing, hashes and JWT decoding. Results go in code blocks so they copy.
//! Also secret rotation reminders, which keep only a name, never the secret.
#![allow(unused_imports)]

use super::shared::*;
use crate::base::plugins::{add_buttons, add_capability, add_cues, add_examples, add_rules, add_schema, add_system_job, ButtonReply};
use crate::base::scheduler::{on_job, SchedulerDeps};
use crate::base::time::{human_delta, parse_when};
use crate::prelude::*;
use base64::Engine as _;
use sha2::Digest as _;

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    let t = |tool: &'static str| move |m: &Caps| Some(Intent::new("devtool.run", obj! { "tool" => tool, "input" => m.s(1) }));
    let either = |tool: &'static str| move |m: &Caps| Some(Intent::new("devtool.run", obj! { "tool" => tool, "input" => m.s(1).or_else(|| m.s(2)) }));
    add_rules(vec![
        rule(js_re!(r"^(?:format|pretty[- ]?print|prettify|beautify|indent|validate)\s+(?:this\s+|the\s+|my\s+)?json:?\s*([\s\S]+)$", "i"), t("json")),
        rule(js_re!(r"^json\s+(?:format|pretty|prettify):?\s*([\s\S]+)$", "i"), t("json")),
        rule(js_re!(r"^(?:base64|b64)\s+decode:?\s+([\s\S]+)$|^decode\s+(?:this\s+)?(?:base64|b64):?\s+([\s\S]+)$", "i"), either("base64_decode")),
        rule(js_re!(r"^(?:base64|b64)\s+encode:?\s+([\s\S]+)$|^encode\s+(?:this\s+)?(?:in\s+|as\s+|to\s+)?(?:base64|b64):?\s+([\s\S]+)$", "i"), either("base64_encode")),
        rule(js_re!(r"^url\s*encode:?\s+([\s\S]+)$|^(?:percent|uri)[- ]encode:?\s+([\s\S]+)$", "i"), either("url_encode")),
        rule(js_re!(r"^url\s*decode:?\s+([\s\S]+)$|^(?:percent|uri)[- ]decode:?\s+([\s\S]+)$", "i"), either("url_decode")),
        rule(
            js_re!(r"^(?:(?:unix|epoch)\s*(?:time|timestamp)?\s+now|timestamp\s+now|current\s+(?:unix\s+|epoch\s+)?(?:time\s*stamp|timestamp|unix time|epoch)|unix\s+now|epoch\s+now)$", "i"),
            |_| Some(Intent::new("devtool.run", obj! { "tool" => "now" })),
        ),
        rule(js_re!(r"^(?:unix|epoch)(?:\s+time|\s+timestamp)?\s+(?:of\s+|for\s+)?(.+)$|^timestamp\s+(-?\d{9,13}(?:\.\d+)?)$|^what (?:date|time) is\s+(-?\d{9,13})\??$", "i"), |m| {
            Some(Intent::new("devtool.run", obj! { "tool" => "unix", "input" => m.s(1).or_else(|| m.s(2)).or_else(|| m.s(3)) }))
        }),
        rule(js_re!(r"^(?:(?:generate|make|give me|new)\s+(?:an?\s+|a new\s+)?)?(?:(\d{1,2})\s+)?uuids?(?:\s+v4)?(?:\s+please)?$", "i"), t("uuid")),
        rule(js_re!(r"^(?:explain|what does|what is|read|translate)\s+(?:this\s+|the\s+)?cron(?:\s+line|\s+expression|\s+schedule)?:?\s+([\d*/,\-A-Za-z?\s]+?)(?:\s+mean)?\??$", "i"), t("cron")),
        rule(js_re!(r"^cron:?\s+([\d*/,\-?\s]{9,})$", "i"), t("cron")),
        rule(js_re!(r"^(?:test|try|check|run)\s+(?:this\s+|the\s+|my\s+)?(?:regex|regexp|pattern)\s+([\s\S]+)$|^(?:does|will)\s+(\/[\s\S]+\/[a-z]*\s+match\s+[\s\S]+?)\??$", "i"), |m| {
            Some(Intent::new("devtool.run", obj! { "tool" => "regex", "input" => m.s(1).or_else(|| m.get(2).map(|x| js_re!(r"\s+match\s+").replace(x, " against "))) }))
        }),
        rule(js_re!(r"^(sha-?256|sha-?1|sha-?512|md5)(?:\s+hash)?\s+(?:of|for)\s+([\s\S]+)$|^(?:hash|digest)\s+([\s\S]+?)\s+(?:with|using|in)\s+(sha-?256|sha-?1|sha-?512|md5)$", "i"), |m| {
            let tool = m.get(1).or_else(|| m.get(4)).unwrap_or("").to_lowercase().replacen('-', "", 1);
            Some(Intent::new("devtool.run", obj! { "tool" => tool, "input" => m.s(2).or_else(|| m.s(3)) }))
        }),
        rule(js_re!(r"^(?:decode|read|inspect|parse|what'?s in)\s+(?:this\s+|the\s+|my\s+)?jwt:?\s+([\s\S]+)$|^jwt\s+decode:?\s+([\s\S]+)$", "i"), either("jwt")),
    ]);
    add_examples(
        "devtool.run",
        &[
            "format this json {\"a\":1,\"b\":[1,2]}", "base64 decode aGVsbG8gd29ybGQ=", "base64 encode hello world", "url encode a b&c=d", "url decode a%20b%26c",
            "unix time 1730000000", "timestamp now", "uuid", "generate 3 uuids", "explain cron 0 9 * * 1-5", "test regex /a+b/ against aab", "sha256 of hello",
            "decode jwt eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjMifQ.c2lnbmF0dXJl",
        ],
    );
    add_cues("devtool", &["json", "base64", "url encode", "urlencode", "decode", "encode", "unix", "epoch", "timestamp", "uuid", "cron", "regex", "regexp", "sha256", "sha1", "md5", "hash", "jwt", "pretty print"]);

    /* ---------- secret rotation reminders ---------- */

    add_schema("CREATE TABLE IF NOT EXISTS tech_rotations (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), name TEXT NOT NULL, every_days INT NOT NULL, next_due DATE NOT NULL, reminded_for DATE, last_rotated DATE, active BOOLEAN NOT NULL DEFAULT true, created_at TIMESTAMPTZ DEFAULT now())");

    crate::policy::registry::register(vec![devtool(), rotation_add(), rotation_done()]);

    let rot = |action: &'static str| {
        move |m: &Caps| Some(Intent::new(action, obj! { "name" => m.s(1), "every_days" => to_days(m.str(2), m.str(3)) }))
    };
    add_rules(vec![
        rule(
            js_re!(r"^(?:remind me to\s+)?rotate\s+(?=[^\n]*\b(?:keys?|tokens?|secrets?|passwords?|credentials?|certs?|certificates?|api|pat|ssh|jwt|webhook)\b|[^\n]*\S{24,})(?:the\s+|my\s+|our\s+)?(.+?)\s+every\s+(\d{1,4})\s+(days?|weeks?|months?|years?)$", "i"),
            rot("rotation.add"),
        ),
        rule(
            js_re!(r"^(?:set (?:up )?an?\s+)?(?:rotation|key rotation|secret rotation)\s+(?:reminder\s+)?(?:for\s+)?(?:the\s+|my\s+)?(.+?)\s+every\s+(\d{1,4})\s+(days?|weeks?|months?|years?)$", "i"),
            rot("rotation.add"),
        ),
        rule(
            js_re!(r"^(?:i\s+)?(?:just\s+)?rotated\s+(?=[^\n]*\b(?:keys?|tokens?|secrets?|passwords?|credentials?|certs?|certificates?|api|pat|ssh|jwt|webhook)\b)(?:the\s+|my\s+|our\s+)?(.+)$", "i"),
            |m| Some(Intent::new("rotation.done", obj! { "match" => m.s(1) })),
        ),
    ]);
    add_examples("rotation.add", &["rotate the Stripe key every 90 days", "rotation reminder for the AWS keys every 3 months", "key rotation for the GitHub deploy token every 6 weeks"]);
    add_examples("rotation.done", &["rotated the Stripe key", "I just rotated the AWS keys"]);
    add_cues("rotation", &["rotate", "rotation", "rotated", "api key", "secret", "credentials", "token expires"]);

    add_buttons("tc", |db, user, data, now| async move {
        let parts: Vec<&str> = data.split(':').collect();
        let kind = parts.get(1).copied();
        let a = parts.get(2).copied();
        let b = parts.get(3).copied();
        let n = |x: Option<&str>| x.map(js_number).unwrap_or(f64::NAN);
        if kind == Some("rot") {
            let Some(row) = db.one("SELECT * FROM tech_rotations WHERE id=$1 AND user_id=$2", params![n(a), user.id]).await? else {
                return Ok(ButtonReply::text("I couldn't find that reminder any more."));
            };
            let today = local_date(now, &user.tz);
            let next = iso_date(today + Duration::days(row.num("every_days") as i64));
            db.query("UPDATE tech_rotations SET last_rotated=$2, next_due=$3, reminded_for=NULL WHERE id=$1", params![row.int("id"), iso_date(today), next.clone()]).await?;
            return Ok(ButtonReply::text(format!("Noted. Next rotation of the {} on {}.", rs(&row, "name"), day_label_str(&format!("{next}T12:00:00Z"), "UTC"))));
        }
        if kind == Some("mon") && a == Some("off") {
            let r = db.query("UPDATE tech_monitors SET active=false WHERE id=$1 AND user_id=$2 RETURNING host", params![n(b), user.id]).await?;
            return Ok(ButtonReply::text(match r.first() {
                Some(r) => format!("Stopped watching {}.", rs(r, "host")),
                None => "That one's already stopped.".into(),
            }));
        }
        if kind == Some("claim") {
            let r = db.query("UPDATE tech_claims SET done=true WHERE id=$1 AND user_id=$2 RETURNING title", params![n(a), user.id]).await?;
            return Ok(ButtonReply::text(match r.first() {
                Some(r) => format!("Marked {} as done. No more reminders for it.", rs(r, "title")),
                None => "I couldn't find that one any more.".into(),
            }));
        }
        Ok(ButtonReply::text("That button doesn't do anything any more."))
    });

    add_system_job("tech_flush", "5,15,25,35,45,55 * * * *");
    on_job("tech_flush", |_job, deps| async move {
        flush(&deps, Utc::now(), None).await?;
        Ok(())
    });

    add_capability(
        card(
            "devtools",
            "Developer tools",
            &["json", "base64", "url encode", "unix time", "timestamp", "uuid", "cron", "regex", "sha256", "hash", "jwt", "rotate", "api key rotation"],
            "Quick tools that answer instantly: format JSON, base64 and URL encode or decode, unix time both ways, UUIDs, cron lines in plain words with the next runs in your time zone, regex tests, SHA-256 and other hashes, and JWT decoding. I also remind you to rotate keys and tokens on a schedule.",
            &["format this json {\"a\":1}", "explain cron 0 9 * * 1-5", "unix time 1730000000", "test regex /a+b/ against aab", "decode jwt eyJ...", "rotate the Stripe key every 90 days"],
            "Results come in a block you can copy. JWTs are decoded, never verified.",
            Some("For rotation reminders I keep only the key's name. If you paste a real key or token, I don't keep it and I'll tell you to rotate it."),
        ),
        "Work, code and crypto",
    );
}

fn block(s: &str, lang: &str) -> String {
    format!("```{lang}\n{s}\n```")
}

/// "`hello`" or "\"hello\"" → hello: one pair of wrapping quotes or backticks comes off.
fn unwrap(s: &str) -> String {
    let a = js_re!(r"^```\w*\n?([\s\S]*?)\n?```$").replace(js_trim(s), "$1");
    js_re!(r#"^(["'`])([\s\S]*)\1$"#).replace(&a, "$2")
}

/* ---------- cron in words ---------- */

const DOW: [&str; 8] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
const MON: [&str; 13] = ["", "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

fn names(s: &str) -> Option<f64> {
    let n = match s.to_lowercase().as_str() {
        "sun" => 0,
        "mon" => 1,
        "tue" => 2,
        "wed" => 3,
        "thu" => 4,
        "fri" => 5,
        "sat" => 6,
        "jan" => 1,
        "feb" => 2,
        "mar" => 3,
        "apr" => 4,
        "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "oct" => 10,
        "nov" => 11,
        "dec" => 12,
        _ => return None,
    };
    Some(n as f64)
}

fn num(s: &str) -> f64 {
    names(s).unwrap_or_else(|| js_number(s))
}

/// JS `%` on numbers (sign of the dividend).
fn js_mod(a: f64, b: f64) -> f64 {
    a % b
}

fn ord(n: f64) -> String {
    let m100 = js_mod(n, 100.0);
    let suffix = if (11.0..=13.0).contains(&m100) {
        "th"
    } else {
        let m10 = js_mod(n, 10.0);
        if m10 == 1.0 {
            "st"
        } else if m10 == 2.0 {
            "nd"
        } else if m10 == 3.0 {
            "rd"
        } else {
            "th"
        }
    };
    format!("{}{suffix}", js_num_str(n))
}

fn two(n: f64) -> String {
    let s = js_num_str(n);
    if js_len(&s) < 2 { format!("0{s}") } else { s }
}

fn and_list(xs: &[String]) -> String {
    if xs.len() <= 1 { xs.join("") } else { format!("{} and {}", xs[..xs.len() - 1].join(", "), xs[xs.len() - 1]) }
}

/// `arr[n] ?? String(n)` for a JS array index.
fn pick(list: &[&str], n: f64) -> String {
    if n >= 0.0 && n.fract() == 0.0 && (n as usize) < list.len() { list[n as usize].to_string() } else { js_num_str(n) }
}

fn list_of(field: &str, name: &dyn Fn(f64) -> String) -> String {
    let parts: Vec<String> = field
        .split(',')
        .map(|part| {
            let mut rs = part.split('/');
            let range = rs.next().unwrap_or("");
            let step = rs.next();
            let mut ab = range.split('-');
            let a = ab.next().unwrap_or("");
            let b = ab.next();
            let step_t = step.filter(|s| !s.is_empty());
            if range == "*" && step_t.is_some() {
                return format!("every {}", step.unwrap_or(""));
            }
            if let Some(b) = b {
                return format!("{} to {}{}", name(num(a)), name(num(b)), step_t.map(|s| format!(", every {s}")).unwrap_or_default());
            }
            name(num(a))
        })
        .collect();
    and_list(&parts)
}

pub fn describe_cron(expr: &str) -> Result<String> {
    let mut f = js_re!(r"\s+").split(js_trim(expr));
    if f.len() == 6 {
        f.remove(0); // seconds
    }
    if f.len() != 5 {
        bail!("A cron line has five parts: minute, hour, day of month, month and day of week. Like `0 9 * * 1-5`.");
    }
    let (min, hour, dom, mon, dow) = (f[0].as_str(), f[1].as_str(), f[2].as_str(), f[3].as_str(), f[4].as_str());
    let single = |s: &str| js_re!(r"^\d+$").test(s);
    let hour_name = |h: f64| format!("{}:00", two(h));
    let time = if single(min) && single(hour) {
        format!("At {}:{}", two(js_number(hour)), two(js_number(min)))
    } else if single(min) && js_re!(r"^[\d,]+$").test(hour) {
        format!("At {}", and_list(&hour.split(',').map(|h| format!("{}:{}", two(js_number(h)), two(js_number(min)))).collect::<Vec<_>>()))
    } else if min == "*" && hour == "*" {
        "Every minute".to_string()
    } else if js_re!(r"^\*\/\d+$").test(min) && hour == "*" {
        format!("Every {} minutes", &min[2..])
    } else if js_re!(r"^\*\/\d+$").test(min) {
        format!("Every {} minutes, during {}", &min[2..], js_re!(r" to (\d\d):00", "g").replace(&list_of(hour, &hour_name), " to $1:59"))
    } else if single(min) && hour == "*" {
        if js_number(min) == 0.0 { "Every hour, on the hour".to_string() } else { format!("Every hour at {} minutes past", two(js_number(min))) }
    } else if single(min) && js_re!(r"^\*\/\d+$").test(hour) {
        format!("Every {} hours at {} minutes past", &hour[2..], two(js_number(min)))
    } else if single(min) {
        format!("At {} minutes past {}", two(js_number(min)), list_of(hour, &hour_name))
    } else {
        format!("At minute {} of {}", list_of(min, &|n| js_num_str(n)), if hour == "*" { "every hour".to_string() } else { list_of(hour, &hour_name) })
    };
    let mut days: Vec<String> = Vec::new();
    if dom != "*" && dom != "?" {
        days.push(format!("on the {} of the month", list_of(dom, &ord)));
    }
    if dow != "*" && dow != "?" {
        let d = dow.replace('7', "0");
        days.push(if d == "1-5" {
            "Monday to Friday".to_string()
        } else if js_re!(r"^(?:0,6|6,0)$").test(&d) {
            "on Saturday and Sunday".to_string()
        } else {
            format!("on {}", list_of(dow, &|n| pick(&DOW, n)))
        });
    }
    if days.is_empty() {
        days.push("every day".into());
    }
    let month = if mon != "*" { format!(" in {}", list_of(mon, &|n| pick(&MON, n))) } else { String::new() };
    Ok(format!("{time}, {}{month}.", days.join(" or ")))
}

pub fn next_cron_runs(expr: &str, tz: &str, now: DateTime<Utc>, n: usize) -> Result<Vec<DateTime<Utc>>> {
    let cron: croner::Cron = js_trim(expr).parse().map_err(|e: croner::errors::CronError| anyhow!("{e}"))?;
    let z = zone(tz);
    Ok(cron.iter_after(now.with_timezone(&z)).take(n).map(|d| d.with_timezone(&Utc)).collect())
}

/* ---------- the tools ---------- */

const TOOLS: [&str; 15] = ["json", "base64_encode", "base64_decode", "url_encode", "url_decode", "unix", "now", "uuid", "cron", "regex", "sha256", "sha1", "sha512", "md5", "jwt"];

/// Node's `Buffer.from(s, "base64")` after the URL-safe letters are swapped back.
fn b64decode(s: &str) -> Result<Vec<u8>> {
    let clean = js_re!(r"\s+", "g").replace(s, "").replace('-', "+").replace('_', "/");
    if !js_re!(r"^[A-Za-z0-9+/]*={0,2}$").test(&clean) {
        bail!("That isn't base64: it has characters base64 doesn't use. Check you copied all of it?");
    }
    let mut data = clean.trim_end_matches('=').to_string();
    if data.len() % 4 == 1 {
        data.pop(); // Node ignores a lone trailing character
    }
    let engine = base64::engine::GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        base64::engine::GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true).with_decode_padding_mode(base64::engine::DecodePaddingMode::RequireNone),
    );
    Ok(engine.decode(data.as_bytes()).unwrap_or_default())
}

fn printable(b: &[u8]) -> Option<String> {
    let t = String::from_utf8_lossy(b).to_string();
    if !t.contains('\u{FFFD}') && !js_re!(r"[\x00-\x08\x0E-\x1F]").test(&t) { Some(t) } else { None }
}

/// `decodeURIComponent(s)`; None where JS throws a URIError.
fn decode_uri_component(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let hex = |i: usize| -> Option<u8> {
        let h = s.get(i + 1..i + 3)?;
        if h.len() == 2 && h.bytes().all(|c| c.is_ascii_hexdigit()) { u8::from_str_radix(h, 16).ok() } else { None }
    };
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'%' {
            out.push(b[i]);
            i += 1;
            continue;
        }
        let first = hex(i)?;
        i += 3;
        if first < 0x80 {
            out.push(first);
            continue;
        }
        let n = if first & 0xE0 == 0xC0 {
            2
        } else if first & 0xF0 == 0xE0 {
            3
        } else if first & 0xF8 == 0xF0 {
            4
        } else {
            return None;
        };
        let mut seq = vec![first];
        for _ in 1..n {
            if b.get(i) != Some(&b'%') {
                return None;
            }
            let c = hex(i)?;
            if c & 0xC0 != 0x80 {
                return None;
            }
            seq.push(c);
            i += 3;
        }
        std::str::from_utf8(&seq).ok()?;
        out.extend(seq);
    }
    String::from_utf8(out).ok()
}

/// What `runRegex` returns for each match: the match, its UTF-16 index, and its groups ("(none)" when unset).
#[derive(Debug, Clone, PartialEq)]
pub struct RegexHit {
    pub matched: String,
    pub index: usize,
    pub groups: Vec<String>,
}

pub fn run_regex(source: &str, flags: &str, input: &str) -> Result<Vec<RegexHit>> {
    if js_len(source) > 300 || js_len(input) > 5000 {
        bail!("That's a bit long for me to test here. Keep the pattern under 300 characters and the text under 5000.");
    }
    let mut seen = String::new();
    for c in flags.chars() {
        if !"dgimsuvy".contains(c) || seen.contains(c) || (c == 'u' && seen.contains('v')) || (c == 'v' && seen.contains('u')) {
            bail!("That pattern doesn't compile: Invalid flags supplied to RegExp constructor '{flags}'.");
        }
        seen.push(c);
    }
    let pat = crate::js::translate_js_regex(source, flags);
    let re = match fancy_regex::RegexBuilder::new(&pat).backtrack_limit(1_000_000).build() {
        Ok(r) => r,
        Err(e) => bail!("That pattern doesn't compile: /{source}/{flags}: {e}."),
    };
    let sticky = flags.contains('y');
    let mut out: Vec<RegexHit> = Vec::new();
    let mut pos = 0usize;
    while pos <= input.len() {
        let caps = match re.captures_from_pos(input, pos) {
            Ok(Some(c)) => c,
            Ok(None) => break,
            Err(_) => bail!("That pattern took too long on this text (it backtracks a lot), so I stopped it. Try making the repeats less greedy."),
        };
        let Some(m0) = caps.get(0) else { break };
        if sticky && m0.start() != pos {
            break;
        }
        out.push(RegexHit {
            matched: m0.as_str().to_string(),
            index: js_len(&input[..m0.start()]),
            groups: (1..caps.len()).map(|i| caps.get(i).map(|g| g.as_str().to_string()).unwrap_or_else(|| "(none)".into())).collect(),
        });
        if out.len() >= 20 {
            break;
        }
        pos = if m0.end() == m0.start() {
            let mut j = m0.end() + 1;
            while j < input.len() && !input.is_char_boundary(j) {
                j += 1;
            }
            j
        } else {
            m0.end()
        };
    }
    Ok(out)
}

fn local_date(d: DateTime<Utc>, tz: &str) -> NaiveDate {
    d.with_timezone(&zone(tz)).date_naive()
}

fn iso_date(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

fn fmt_in(d: DateTime<Utc>, tz: &str, f: &str) -> String {
    d.with_timezone(&zone(tz)).format(f).to_string()
}

fn decode_jwt(token: &str, tz: &str, now: DateTime<Utc>) -> Result<String> {
    let parts: Vec<&str> = js_trim(token).split('.').collect();
    if parts.len() < 2 || parts.len() > 3 {
        bail!("A JWT has three parts separated by dots, like `xxxxx.yyyyy.zzzzz`. Check you copied all of it?");
    }
    let part = |s: &str, what: &str| -> Result<Value> {
        b64decode(s).ok().and_then(|b| serde_json::from_str::<Value>(&String::from_utf8_lossy(&b)).ok()).ok_or_else(|| anyhow!("I couldn't read the {what} of that token. Is it a JWT?"))
    };
    let header = part(parts[0], "header")?;
    let payload = part(parts[1], "payload")?;
    let when = |k: &str, label: &str| -> Option<String> {
        let v = payload.get(k)?.as_f64()?;
        let d = from_ms((v * 1000.0).trunc() as i64);
        let at = fmt_in(d, tz, "%a %-d %b %Y, %H:%M");
        Some(if k == "exp" {
            if d < now { format!("Expired {at} ({} ago).", human_delta(d, now)) } else { format!("Expires {at}, in {}.", human_delta(now, d)) }
        } else {
            format!("{label} {at}.")
        })
    };
    let times = [when("exp", ""), when("iat", "Issued"), when("nbf", "Not valid before")].into_iter().flatten().collect::<Vec<_>>().join(" ");
    let out = [
        "Header and payload below. The signature is NOT verified: anyone can make a token that says this, so check it with the issuer's key before you trust it.".to_string(),
        block(&js_stringify(&header, 2), "json"),
        block(&js_stringify(&payload, 2), "json"),
        times,
        "If this token is still live, treat it like a password. I haven't kept it.".to_string(),
    ];
    Ok(out.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n"))
}

fn uuid_v4() -> String {
    let mut b: [u8; 16] = rand::random();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = hex::encode(b);
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

pub fn run_tool(tool: &str, raw: Option<&str>, tz: &str, now: DateTime<Utc>) -> Result<String> {
    if !TOOLS.contains(&tool) {
        bail!("Unknown tool {tool}");
    }
    let input = unwrap(raw.unwrap_or(""));
    let need = |what: &str| -> Result<()> {
        if input.is_empty() {
            bail!("Give me the {what} after it, like \"{}\".", if what == "text" { "base64 decode aGVsbG8=" } else { what });
        }
        Ok(())
    };
    match tool {
        "json" => {
            need("JSON")?;
            match serde_json::from_str::<Value>(&input) {
                Ok(v) => Ok(block(&js_stringify(&v, 2), "json")),
                Err(e) => {
                    let msg = if e.is_eof() { "Unexpected end of JSON input".to_string() } else { e.to_string() };
                    let msg = js_re!(r"^JSON\.parse:\s*").replace(&msg, "");
                    let msg = js_re!(r"\.$").replace(&msg, "");
                    bail!("That isn't valid JSON ({msg}). Check for a missing quote or comma around there.")
                }
            }
        }
        "base64_encode" => {
            need("text")?;
            Ok(block(&base64::engine::general_purpose::STANDARD.encode(input.as_bytes()), ""))
        }
        "base64_decode" => {
            need("text")?;
            let b = b64decode(&input)?;
            Ok(match printable(&b) {
                Some(t) => block(&t, ""),
                None => format!("That decodes to {} bytes of binary, not text. In hex:\n{}", b.len(), block(&hex::encode(&b), "")),
            })
        }
        "url_encode" => {
            need("text")?;
            Ok(block(&encode_uri_component(&input), ""))
        }
        "url_decode" => {
            need("text")?;
            match decode_uri_component(&js_re!(r"\+", "g").replace(&input, " ")) {
                Some(s) => Ok(block(&s, "")),
                None => bail!("That has a broken % sequence, so it won't decode. Check you copied all of it?"),
            }
        }
        "now" => {
            let ms = now.timestamp_millis();
            Ok(format!("Now, in seconds and milliseconds:\n{}", block(&format!("{}\n{ms}\n{}", ms.div_euclid(1000), iso(&now)), "")))
        }
        "unix" => {
            need("timestamp")?;
            if js_re!(r"^-?\d{9,13}(?:\.\d+)?$").test(&input) {
                let n = js_number(&input);
                let digits = js_re!(r"^-").replace(&input, "").split('.').next().unwrap_or("").len();
                let ms = if digits >= 12 { n } else { n * 1000.0 };
                let d = from_ms(ms.trunc() as i64);
                return Ok(format!("`{input}` is {} your time ({tz}).\n{}", fmt_in(d, tz, "%A %-d %B %Y, %H:%M:%S"), block(&iso(&d), "")));
            }
            let Some(d) = parse_when(&input, tz, now) else {
                bail!("I couldn't read a time in that. Give me a unix timestamp like 1730000000, or a date like \"1 Dec 2026 09:00\".")
            };
            Ok(format!("{} your time is:\n{}", fmt_in(d, tz, "%a %-d %b %Y, %H:%M"), block(&d.timestamp_millis().div_euclid(1000).to_string(), "")))
        }
        "uuid" => {
            let n = if js_re!(r"^\d+$").test(&input) { js_number(&input) } else { 1.0 };
            let n = n.clamp(1.0, 10.0) as usize;
            Ok(block(&(0..n).map(|_| uuid_v4()).collect::<Vec<_>>().join("\n"), ""))
        }
        "cron" => {
            need("cron line")?;
            let runs = match next_cron_runs(&input, tz, now, 3) {
                Ok(r) => r,
                Err(e) => {
                    if js_re!(r"five parts").test(&e.to_string()) {
                        return Err(e);
                    }
                    bail!("That isn't a cron line I can read. It needs five parts, like `0 9 * * 1-5`.")
                }
            };
            let words = describe_cron(&input)?;
            let runs = runs.iter().map(|d| fmt_in(*d, tz, "%a %-d %b, %H:%M")).collect::<Vec<_>>().join("; ");
            Ok(format!("`{input}`: {words}\nNext, your time ({tz}): {runs}."))
        }
        "regex" => {
            let Some(m) = js_re!(r"^\/((?:\\.|[^/\\])+)\/([dgimsuvy]*)\s+(?:against|on|with|in|vs\.?|to)\s+([\s\S]+)$").exec(&input) else {
                bail!("Give me the pattern in slashes and the text after it, like \"test regex /a+b/ against aab\".")
            };
            let hits = run_regex(m.str(1), m.str(2), &unwrap(m.str(3)))?;
            if hits.is_empty() {
                return Ok(format!("/{}/{} doesn't match that text.", m.str(1), m.str(2)));
            }
            let lines: Vec<String> = hits
                .iter()
                .map(|h| {
                    let groups = if h.groups.is_empty() { String::new() } else { format!(", groups: {}", h.groups.iter().map(|g| js_stringify(&Value::String(g.clone()), 0)).collect::<Vec<_>>().join(", ")) };
                    format!("{} at {}{groups}", js_stringify(&Value::String(h.matched.clone()), 0), h.index)
                })
                .collect();
            let head = if hits.len() == 1 { "One match".to_string() } else { format!("{}{} matches", hits.len(), if hits.len() == 20 { " or more" } else { "" }) };
            Ok(format!("{head}:\n{}", block(&lines.join("\n"), "")))
        }
        "sha256" | "sha1" | "sha512" | "md5" => {
            need("text")?;
            let digest = match tool {
                "sha256" => hex::encode(sha2::Sha256::digest(input.as_bytes())),
                "sha1" => hex::encode(sha1::Sha1::digest(input.as_bytes())),
                "sha512" => hex::encode(sha2::Sha512::digest(input.as_bytes())),
                _ => hex::encode(md5::Md5::digest(input.as_bytes())),
            };
            let what = if js_len(&input) > 40 { "that text".to_string() } else { js_stringify(&Value::String(input.clone()), 0) };
            Ok(format!("{} of {what}:\n{}", tool.to_uppercase(), block(&digest, "")))
        }
        "jwt" => {
            need("token")?;
            decode_jwt(&input, tz, now)
        }
        _ => unreachable!(),
    }
}

fn devtool() -> Action {
    Action::new("devtool.run", 1, r#"Instant developer tools, no network: `tool` is json (format/pretty-print JSON), base64_encode, base64_decode, url_encode, url_decode, unix (convert a unix timestamp to a date, or a date to a timestamp), now (current unix time), uuid (input: how many), cron (explain a cron line in plain words with the next runs), regex (input like '/a+b/i against aab'), sha256, sha1, sha512, md5, jwt (decode header and payload; never verifies the signature). `input` is the text to work on."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"tool":{"type":"string","enum":["json","base64_encode","base64_decode","url_encode","url_decode","unix","now","uuid","cron","regex","sha256","sha1","sha512","md5","jwt"]},"input":{"type":"string","maxLength":20000}},"required":["tool"]}"#)
        .run(|args, ctx| async move { Ok(ActionResult::reply(run_tool(args["tool"].as_str().unwrap_or(""), args.get("input").and_then(Value::as_str), &ctx.user.tz, ctx.now)?)) })
}

fn clean_name(s: &str) -> String {
    let a = js_re!(r"^(?:the|my|our)\s+", "i").replace(js_trim(s), "");
    js_re!(r"\s+", "g").replace(&a, " ")
}

fn rotation_add() -> Action {
    Action::new("rotation.add", 1, r#"Remind the person to rotate a secret (API key, token, password, certificate) every N days. `name` is ONLY the secret's name, like 'Stripe key'; never pass the secret itself. Refuses anything that looks like a real key."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"name":{"type":"string","minLength":2,"maxLength":80},"every_days":{"type":"integer","minimum":1,"maximum":3650}},"required":["name","every_days"]}"#)
        .run(|args, ctx| async move {
            let raw = args["name"].as_str().unwrap_or("").to_string();
            if let Some(secret) = looks_secret(&raw) {
                bail!("{}", secret_refusal(secret));
            }
            let name = clean_name(&raw);
            let every = args["every_days"].as_f64().unwrap_or(0.0);
            let due = iso_date(local_date(ctx.now, &ctx.user.tz) + Duration::days(every as i64));
            let r = ctx.db.one("INSERT INTO tech_rotations (user_id, name, every_days, next_due) VALUES ($1,$2,$3,$4) RETURNING id", params![ctx.user.id, name.clone(), every, due.clone()]).await?;
            let id = id_of(r)?;
            let every_s = js_num_str(every);
            Ok(ActionResult::reply(format!(
                "I'll remind you to rotate the {name} every {every_s} days, next on {}. I keep only the name, never the key. Say \"rotated the {name}\" when you do it and I'll restart the clock.",
                day_label_str(&format!("{due}T12:00:00Z"), "UTC")
            ))
            .with_undo(json!({ "id": id })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM tech_rotations WHERE id=$1 AND user_id=$2", params![p.get("id"), ctx.user.id]).await?;
            Ok("Dropped that rotation reminder.".to_string())
        })
}

fn rotation_done() -> Action {
    Action::new("rotation.done", 1, r#"The person rotated a secret: restart its rotation clock. `match` is part of its name."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"match":{"type":"string","minLength":2}},"required":["match"]}"#)
        .run(|args, ctx| async move {
            let m = args["match"].as_str().unwrap_or("").to_string();
            if let Some(secret) = looks_secret(&m) {
                bail!("{}", secret_refusal(secret));
            }
            let like = format!("%{}%", js_re!(r"\s+(?:key|token|secret)s?$", "i").replace(&clean_name(&m), ""));
            let Some(row) = ctx.db.one("SELECT * FROM tech_rotations WHERE user_id=$1 AND active AND name ILIKE $2 ORDER BY next_due LIMIT 1", params![ctx.user.id, like]).await? else {
                return Ok(ActionResult::reply(format!("I don't have a rotation reminder matching \"{m}\". Say \"rotate the Stripe key every 90 days\" to set one.")));
            };
            let today = local_date(ctx.now, &ctx.user.tz);
            let next = iso_date(today + Duration::days(row.num("every_days") as i64));
            ctx.db.query("UPDATE tech_rotations SET last_rotated=$2, next_due=$3, reminded_for=NULL WHERE id=$1", params![row.int("id"), iso_date(today), next.clone()]).await?;
            Ok(ActionResult::reply(format!("Noted that the {} is fresh. Next rotation {}.", rs(&row, "name"), day_label_str(&format!("{next}T12:00:00Z"), "UTC"))).with_undo(json!({
                "id": row.int("id"),
                "next_due": row.get("next_due").to_json(),
                "last_rotated": row.get("last_rotated").to_json(),
                "reminded_for": row.get("reminded_for").to_json(),
            })))
        })
        .undo(|p, ctx| async move {
            ctx.db
                .query(
                    "UPDATE tech_rotations SET next_due=$2, last_rotated=$3, reminded_for=$4 WHERE id=$1 AND user_id=$5",
                    params![p.get("id"), p.get("next_due"), p.get("last_rotated"), p.get("reminded_for"), ctx.user.id],
                )
                .await?;
            Ok("Put the old date back.".to_string())
        })
}

fn to_days(n: &str, unit: &str) -> f64 {
    let f = if js_re!(r"^w", "i").test(unit) {
        7.0
    } else if js_re!(r"^m", "i").test(unit) {
        30.0
    } else if js_re!(r"^y", "i").test(unit) {
        365.0
    } else {
        1.0
    };
    js_number(n) * f
}

/// Hourly: rotation reminders on the due day, from 09:00 local. Claims run from the crypto file on the same tick.
pub async fn check_rotations(deps: &SchedulerDeps, now: DateTime<Utc>) -> Result<Vec<i64>> {
    let rows = deps.db.query("SELECT r.*, u.tz FROM tech_rotations r JOIN users u ON u.id=r.user_id WHERE r.active AND (r.reminded_for IS NULL OR r.reminded_for <> r.next_due)", params![]).await?;
    let mut touched: Vec<i64> = Vec::new();
    for r in &rows {
        let tz = r.string("tz");
        let local = now.with_timezone(&zone(&tz));
        let due = r.date("next_due").map(iso_date).unwrap_or_default();
        if iso_date(local.date_naive()) < due || local.hour() < 9 {
            continue;
        }
        let name = rs(r, "name");
        queue(
            &deps.db,
            r.int("user_id"),
            "rotation",
            "urgent",
            &format!("Time to rotate the {name} (every {} days). Say \"rotated the {name}\" when it's done.", rs(r, "every_days")),
            now,
            Some(Button::new("Rotated", format!("tc:rot:{}", r.int("id")))),
        )
        .await?;
        deps.db.query("UPDATE tech_rotations SET reminded_for=next_due WHERE id=$1", params![r.int("id")]).await?;
        touched.push(r.int("user_id"));
    }
    Ok(touched)
}
