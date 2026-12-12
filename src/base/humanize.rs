//! Port of `lifeline-ts/src/core/humanize.ts` (66 lines of TypeScript).
//!
//! Turn whatever an action threw into a sentence a person can act on.
//! Modules throw plain sentences on purpose ("I couldn't read a time from…"); those pass through.
//! Everything else (HTTP codes, validation dumps, database errors) is translated or replaced.

use crate::js::JsRegex;
use crate::prelude::*;

/// Who an action talks to, in words.
fn sources() -> [(&'static JsRegex, &'static str); 10] {
    [
        (js_re!(r"^prices?\.|^wallet|^portfolio"), "the price service"),
        (js_re!(r"^bills?\."), "Flutterwave"),
        (js_re!(r"^jobs?\."), "that job board"),
        (js_re!(r"^scout\."), "the company search"),
        (js_re!(r"^hackathons?\.|^ledger"), "the hackathon feeds"),
        (js_re!(r"^tools?\.(weather)|weather"), "the weather service"),
        (js_re!(r"^tools?\.(fx|convert)|currency|fx"), "the exchange-rate service"),
        (js_re!(r"^tools?\.(tldr|summar)"), "that page"),
        (js_re!(r"^trading\."), "Polymarket"),
        (js_re!(r"^launches\."), "GitHub"),
    ]
}

fn source_for(action: Option<&str>) -> &'static str {
    let action = action.unwrap_or("");
    sources().iter().find(|(re, _)| re.test(action)).map(|(_, s)| *s).unwrap_or("the service I use for that")
}

fn field_words(k: &str) -> String {
    let w = match k {
        "when" => "when",
        "at" => "when",
        "time" => "the time",
        "date" => "the date",
        "due" => "when it's due",
        "title" => "what it's called",
        "text" => "what it's about",
        "name" => "the name",
        "amount" => "the amount",
        "currency" => "the currency",
        "to" => "where to",
        "destination" => "where you're going",
        "city" => "the city",
        "address" => "the address",
        "coin" => "which coin",
        "value" => "the number",
        "list" => "which list",
        "item" => "what to add",
        "items" => "what to add",
        _ => return k.replace('_', " "),
    };
    w.to_string()
}

/// A validation failure carrying zod-style issue paths (`issues[i].path[0]`), for code that validates by hand and
/// wants `human_error` to name the missing fields the way a thrown `ZodError` did.
#[derive(Debug, Clone)]
pub struct Issues(pub Vec<String>);

impl std::fmt::Display for Issues {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "invalid input: {}", self.0.join(", "))
    }
}
impl std::error::Error for Issues {}

/// A message that already reads like a sentence for a person.
pub fn is_human(msg: &str) -> bool {
    js_re!(r#"^[A-Z"'“]"#).test(msg)
        && js_re!(r#"[.?!"”)]$"#).test(js_trim(msg))
        && js_re!(r"\s").test(msg)
        && !js_re!(r"→|:\/\/|\b(?:ECONN|TypeError|undefined|null|SQL|violates|syntax error|status code|stack)\b|^\w+ \d{3}\b").test(msg)
}

/// `err.message` as the TypeScript saw it. Node's fetch threw `TypeError: fetch failed` for anything that never got
/// a response, and an `AbortSignal.timeout` abort read "The operation was aborted due to timeout"; reqwest errors are
/// read the same way. Database errors carry the SQL after " [sql: "; node-pg's message didn't, so it goes.
pub fn error_message(e: &anyhow::Error) -> String {
    for cause in e.chain() {
        if let Some(r) = cause.downcast_ref::<reqwest::Error>() {
            if r.is_timeout() {
                return "The operation was aborted due to timeout".into();
            }
            if r.is_status() {
                break;
            }
            return "fetch failed".into();
        }
    }
    let msg = e.to_string();
    match msg.rfind(" [sql: ") {
        Some(p) if msg.ends_with(']') => msg[..p].to_string(),
        _ => msg,
    }
}

pub fn human_error(e: &anyhow::Error, action: Option<&str>) -> String {
    // Validation: something essential was missing or the wrong shape.
    if let Some(Issues(paths)) = e.downcast_ref::<Issues>()
        && !paths.is_empty()
    {
        let mut uniq: Vec<&str> = Vec::new();
        for p in paths.iter().filter(|p| !p.is_empty()) {
            if !uniq.contains(&p.as_str()) {
                uniq.push(p);
            }
        }
        let fields: Vec<String> = uniq.into_iter().map(field_words).collect();
        return if !fields.is_empty() {
            let first: Vec<String> = fields.iter().take(2).cloned().collect();
            format!("I didn't get {} from that. Say it again with {} in?", first.join(" or "), if fields.len() > 1 { "those" } else { "that" })
        } else {
            "I didn't quite get all of that. Say it again a little differently?".into()
        };
    }

    let raw = error_message(e);
    let msg = js_trim(&raw);

    if js_re!(r"fetch failed|ECONN|ENOTFOUND|ETIMEDOUT|EAI_AGAIN|socket hang up|network|aborted|timeout|timed out", "i").test(msg) {
        return format!("I couldn't reach {} just now. Try again in a minute.", source_for(action));
    }

    let status: u32 = js_re!(r"\b([45]\d\d)\b").exec(msg).and_then(|m| m.str(1).parse().ok()).unwrap_or(0);
    if status != 0 {
        let src = source_for(action);
        let cap = cap_first(src);
        if status == 429 {
            return format!("{cap} is busy and asked me to slow down. Try again in a few minutes.");
        }
        if status == 401 || status == 403 {
            return format!("{cap} turned me away; the key on the server may need renewing. /doctor will show it.");
        }
        if status == 404 {
            return format!("{cap} doesn't have that. Check the name or address and try again?");
        }
        if status >= 500 {
            return format!("{cap} is having trouble right now. Try again later.");
        }
        return format!("{cap} didn't accept that. Check the details and try again?");
    }

    if !msg.is_empty() && is_human(msg) {
        return msg.to_string();
    }
    "That didn't work on my side, so it may not have gone through. Try once more, and if it keeps happening, /doctor shows what's wrong.".into()
}

/// For a whole message that fell over before any action ran.
pub const BROKE: &str = "Something on my side broke while I was on that, so it may not have been kept. Try once more in a moment; if it keeps happening, /doctor shows what's wrong.";
