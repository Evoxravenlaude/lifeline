//! Port of `lifeline-ts/src/core/redact.ts` (72 lines of TypeScript).
//!
//! What never goes into storage: keys, tokens, private keys, seed phrases, passwords and card numbers.
//! Messages are saved (for context) and every action is audited; both pass through `redact` first, so a key
//! pasted by mistake is used for nothing and kept nowhere. Features still refuse such things in their own words.

use crate::js::JsRegex;
use crate::prelude::*;

fn patterns() -> [(&'static JsRegex, &'static str); 13] {
    [
        (js_re!(r"-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?(?:-----END [A-Z ]*PRIVATE KEY-----|$)", "g"), "[hidden key]"),
        (js_re!(r"\b(?:sk|rk|pk)_(?:live|test)_[0-9a-zA-Z]{10,}", "g"), "[hidden key]"),
        (js_re!(r"\bsk-(?:ant-|proj-)?[A-Za-z0-9_-]{20,}", "g"), "[hidden key]"),
        (js_re!(r"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}|\bgithub_pat_[A-Za-z0-9_]{20,}", "g"), "[hidden token]"),
        (js_re!(r"\bxox[abposr]-[A-Za-z0-9-]{10,}", "g"), "[hidden token]"),
        (js_re!(r"\bAKIA[0-9A-Z]{16}\b", "g"), "[hidden key]"),
        (js_re!(r"\bAIza[0-9A-Za-z_-]{30,}", "g"), "[hidden key]"),
        (js_re!(r"\bglpat-[A-Za-z0-9_-]{20,}", "g"), "[hidden token]"),
        (js_re!(r"\beyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]+", "g"), "[hidden token]"),
        (js_re!(r"\b[5KL][1-9A-HJ-NP-Za-km-z]{50,51}\b", "g"), "[hidden key]"),
        (js_re!(r"\b[1-9A-HJ-NP-Za-km-z]{85,90}\b", "g"), "[hidden key]"),
        (
            js_re!(r"\b((?:password|passcode|passwd|pwd|pin(?: code| number)?)(?:\s+(?:for|to|of)\s+[\w .'-]{1,30}?)?\s*(?:is|:|=)\s*)(?!(?:in|on|at|inside|under|with|kept|stored|written|saved|the|my|a|an|behind|taped|somewhere|also)\b)\S+", "gi"),
            "$1[hidden]",
        ),
        (js_re!(r"\b((?:seed|recovery|secret|backup|mnemonic)\s*(?:phrase|words?|key)s?\s*(?:is|are|:|=)\s*)[^\n]+", "gi"), "$1[hidden]"),
    ]
}

/// Short words of ordinary sentences that aren't in the BIP39 list: a long run without any reads as a seed phrase.
const STOP: [&str; 52] = [
    "the", "and", "for", "with", "that", "was", "are", "have", "this", "your", "not", "but", "she", "her", "his", "they", "our", "from", "you", "has", "had",
    "were", "been", "can", "him", "them", "what", "when", "there", "here", "would", "could", "should", "then", "than", "because", "please", "tell", "always",
    "i", "a", "an", "to", "of", "in", "on", "at", "is", "it", "my", "me", "we",
];

fn is_stop(w: &str) -> bool {
    STOP.contains(&w)
}

fn luhn(digits: &str) -> bool {
    let mut sum = 0u32;
    let mut alt = false;
    for c in digits.bytes().rev() {
        let mut d = (c - b'0') as u32;
        if alt {
            d *= 2;
            if d > 9 {
                d -= 9;
            }
        }
        sum += d;
        alt = !alt;
    }
    sum.is_multiple_of(10)
}

pub fn redact(text: &str) -> String {
    if text.is_empty() {
        return text.to_string();
    }
    let mut t = text.to_string();
    for (re, to) in patterns() {
        t = re.replace(&t, to);
    }
    // A 64-character hex string is a private key, unless it's plainly a transaction or block hash.
    if !js_re!(r"\b(?:tx|txn|transaction|hash|block|explain|receipt)\b", "i").test(&t) {
        t = js_re!(r"\b(?:0x)?[0-9a-fA-F]{64}\b", "g").replace(&t, "[hidden key]");
    }
    // Card numbers: 13 to 19 digits (spaces or dashes allowed) that pass the Luhn check.
    t = js_re!(r"\b(?:\d[ -]?){12,18}\d\b", "g").replace_with(&t, |c| {
        let m = c.full();
        let d = js_re!(r"\D", "g").replace(m, "");
        if d.len() >= 13 && d.len() <= 19 && luhn(&d) { "[hidden card number]".to_string() } else { m.to_string() }
    });
    // A bare seed phrase: twelve or more short lowercase words in a row with none of a sentence's small words.
    // The run may start with a few ordinary words ("here they are abandon ability ..."): only the stretch without them goes.
    t = js_re!(r"(?:\b[a-z]{3,8}\b[ ,\n]+){11,47}\b[a-z]{3,8}\b", "g").replace_with(&t, |c| {
        let mut parts = js_re!(r"([ ,\n]+)").split(c.full()); // words at even indexes, separators at odd
        let mut start: Option<usize> = None;
        let mut spans: Vec<(usize, usize)> = Vec::new();
        let mut i = 0usize;
        while i <= parts.len() + 1 {
            if i < parts.len() && !is_stop(&parts[i]) {
                if start.is_none() {
                    start = Some(i);
                }
                i += 2;
                continue;
            }
            if let Some(s) = start
                && (i - s) / 2 >= 12
            {
                spans.push((s, i - 2));
            }
            start = None;
            i += 2;
        }
        for (a, b) in spans.into_iter().rev() {
            parts.splice(a..=b, ["[hidden seed phrase]".to_string()]);
        }
        parts.join("")
    });
    // The same phrase written the way wallets show it: numbered ("1. abandon 2. ability"), capitalised, or one word per
    // line. Numbers and case are set aside before the check, and the whole run goes.
    t = js_re!(r"(?:(?:\b\d{1,2}\s*[.):-]?\s*)?\b[A-Za-z]{3,8}\b[ ,;\t\r\n]*){12,48}", "g").replace_with(&t, |c| {
        let m = c.full();
        let lowered = js_re!(r"\b\d{1,2}\s*[.):-]?", "g").replace(m, " ").to_lowercase();
        let words = js_re!(r"[a-z]{3,8}", "g").match_strings(&lowered);
        if words.len() < 12 || words.iter().any(|w| is_stop(w)) {
            return m.to_string();
        }
        let trail = js_re!(r"[ ,;\t\r\n]*$").exec(m).map(|x| x.full().to_string()).unwrap_or_default();
        format!("[hidden seed phrase]{trail}")
    });
    t
}

/// The same for anything JSON-shaped (action arguments in the audit log).
pub fn redact_json(value: &Value) -> Value {
    match value {
        Value::String(s) => Value::String(redact(s)),
        Value::Array(a) => Value::Array(a.iter().map(redact_json).collect()),
        Value::Object(o) => Value::Object(o.iter().map(|(k, v)| (k.clone(), redact_json(v))).collect()),
        v => v.clone(),
    }
}
