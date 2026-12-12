//! Port of `lifeline-ts/src/core/voice.ts` (61 lines of TypeScript).
//!
//! The last thing every reply passes through before it reaches a person.
//! See docs/VOICE.md. The modules are written in plain voice already; this
//! pass catches what slips (model output, pasted content, old strings) and
//! applies the light accent of a chosen persona when no model did.

use crate::prelude::*;
use std::sync::LazyLock;

// `js_re!` can't carry `\p{...}` (its `{` handling escapes the braces), so the two Unicode-property patterns of
// voice.ts are compiled directly, with the same meaning as the TypeScript `u` regexes.

/// `/[\p{Extended_Pictographic}\u{1F000}-\u{1FAFF}\u{2600}-\u{27BF}\u{FE0F}\u{200D}\u{20E3}]/gu`
static EMOJI: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"[\p{Extended_Pictographic}\x{1F000}-\x{1FAFF}\x{2600}-\x{27BF}\x{FE0F}\x{200D}\x{20E3}]").expect("emoji regex")
});
/// `/(\p{L})[–](?=\p{L})/gu`
static LETTER_DASH: LazyLock<fancy_regex::Regex> = LazyLock::new(|| fancy_regex::Regex::new(r"(\p{L})[–](?=\p{L})").expect("letter dash regex"));
const KEEP_EMOJI_VOICES: [&str; 2] = ["hype", "degen"];

#[derive(Debug, Clone, Default)]
pub struct VoiceOpts {
    pub persona: Option<String>,
    /// Model-written text keeps its own paragraphing; we only enforce the hard rules.
    pub from_model: bool,
}

/// JS `trimEnd()`.
fn trim_end_js(s: &str) -> &str {
    s.trim_end_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

pub fn polish(text: &str, opts: VoiceOpts) -> String {
    // Code and drafted messages pass through untouched: indentation, dashes and all.
    let mut kept: Vec<String> = Vec::new();
    let mut t = js_re!(r"```[\s\S]*?```|`[^`\n]+`", "g").replace_with(text, |c| {
        kept.push(c.full().to_string());
        format!("\u{1}{}\u{1}", kept.len() - 1)
    });
    // Dashes. A range keeps its meaning ("1–2 min" is "1 to 2 min", never "1, 2 min"); a joined pair keeps a hyphen ("Lagos–Accra");
    // a dash used as a pause becomes a comma.
    t = js_re!(r"(\d)\s*[–—]\s*(?=\d)", "g").replace(&t, "$1 to ");
    t = LETTER_DASH.replace_all(&t, "$1-").into_owned();
    t = js_re!(r"\s*[—–]\s*", "g").replace(&t, ", ");
    t = js_re!(r",\s*,", "g").replace(&t, ",");
    t = js_re!(r",\s*([.!?])", "g").replace(&t, "$1");
    t = js_re!(r"\n, ", "g").replace(&t, "\n");
    t = js_re!(r"^, ", "gm").replace(&t, "");
    // Decorative emoji go, unless the user picked a voice that lives on them. Even then: one, at the end.
    if !KEEP_EMOJI_VOICES.contains(&opts.persona.as_deref().unwrap_or("")) {
        t = EMOJI.replace_all(&t, "").into_owned();
    } else {
        let found: Vec<String> = EMOJI.find_iter(&t).map(|m| m.as_str().to_string()).collect();
        t = EMOJI.replace_all(&t, "").into_owned();
        if let Some(first) = found.first() {
            t = format!("{} {first}", trim_end_js(&t));
        }
    }
    // Robotic residue.
    t = js_re!(r"\bSuccessfully\s+", "gi").replace(&t, "");
    t = js_re!(r"\bhas been (added|created|removed|deleted|saved|updated)\b", "gi").replace(&t, "is $1");
    t = js_re!(r"^(?:Error|Invalid)[:\s]+", "gim").replace(&t, "");
    // A reply starts with a capital, unless it starts with a handle, an address, a link or code.
    if js_re!(r"^[a-z]").test(&t) && !js_re!(r"^(?:https?:|0x|@|\$)").test(&t) {
        t = cap_first(&t);
    }
    // Whitespace: no trailing spaces, no triple blank lines, no double spaces. List indentation is flattened.
    let joined = t
        .split('\n')
        .map(|l| {
            let l = js_re!(r"[ \t]+$", "g").replace(l, "");
            let l = js_re!(r"^[ \t]+(?=\S)").replace(&l, "");
            js_re!(r" {2,}", "g").replace(&l, " ")
        })
        .collect::<Vec<_>>()
        .join("\n");
    let joined = js_re!(r"\n{3,}", "g").replace(&joined, "\n\n");
    let t = js_trim(&joined);
    js_re!(r"\u0001(\d+)\u0001", "g").replace_with(t, |c| {
        c.str(1).parse::<usize>().ok().and_then(|k| kept.get(k).cloned()).unwrap_or_else(|| "undefined".into())
    })
}

/// Light accent for replies written without a model. Register only; nothing factual changes.
pub fn accent(text: &str, persona: Option<&str>) -> String {
    let s = text;
    match persona {
        Some("hype") => js_re!(r"\.$").replace(s, "!"),
        Some("pidgin") => {
            let s = js_re!(r"^Sure\.").replace(s, "No wahala.");
            let s = js_re!(r"^Anytime\.").replace(&s, "Anytime, my guy.");
            let s = js_re!(r"^(?:Hey|Hi|Hello)\.").replace(&s, "How far.");
            js_re!(r"^No rush\.").replace(&s, "No rush at all.")
        }
        Some("butler") => {
            let s = js_re!(r"^Sure\.").replace(s, "Very good.");
            let s = js_re!(r"^Anytime\.").replace(&s, "At your service.");
            js_re!(r"^(?:Hey|Hi)\.").replace(&s, "Good day.")
        }
        Some("degen") => {
            let s = js_re!(r"^(?:Hey|Hi)\.").replace(s, "gm ser.");
            let s = js_re!(r"^Anytime\.").replace(&s, "wagmi.");
            js_re!(r"^Sure\.").replace(&s, "say less.")
        }
        Some("dry") => {
            let s = js_re!(r"^Anytime\.").replace(s, "Sure.");
            js_re!(r"!$").replace(&s, ".")
        }
        _ => s.to_string(),
    }
}

pub fn persona_of(prefs: &Map<String, Value>) -> Option<String> {
    if prefs.get("personaCustom").and_then(Value::as_str).is_some_and(|s| !s.is_empty()) {
        return Some("custom".into());
    }
    prefs.get("persona").and_then(Value::as_str).map(str::to_string)
}
