//! Port of `lifeline-ts/src/core/spoken.ts` (47 lines of TypeScript).
//!
//! The spoken version of a reply, for the voice note that follows it. Text is for reading, a voice note for listening:
//! marks, links, code and tables don't survive being read aloud, and a long answer shouldn't be a five-minute note.
//! Short replies are read as they are (cleaned). Long ones become the gist in a few sentences, with the full version
//! in the chat. Something waiting on a yes is never "said yes to" by voice: the note points back to the buttons.

use crate::base::format::to_plain;
use crate::prelude::*;

pub const SPOKEN_MAX: usize = 520;
pub type GistFn = Arc<dyn Fn(String) -> BoxFuture<'static, Option<String>> + Send + Sync>;

/// Clean text for speech: no marks, no links or addresses, code and drafts named rather than read out.
pub fn for_speech(md: &str) -> String {
    let t = to_plain(&js_re!(r"```[\s\S]*?```", "g").replace(md, " (I've put that in the chat for you.) "));
    let t = js_re!(r"\bhttps?:\/\/\S+", "g").replace(&t, "the link in the chat");
    let t = js_re!(r"\b0x[0-9a-fA-F]{6,}\b", "g").replace(&t, "the address in the chat");
    let t = js_re!(r"[├└│•]", "g").replace(&t, "");
    let t = js_re!(r"^\s*-\s+", "gm").replace(&t, "");
    let t = js_re!(r"\s*\n+\s*", "g").replace(&t, ". ");
    let t = js_re!(r"\.\s*\.", "g").replace(&t, ".");
    let t = js_re!(r"\s{2,}", "g").replace(&t, " ");
    let t = js_re!(r"^\.\s*").replace(&t, "");
    js_trim(&t).to_string()
}

/// The first few sentences that fit, for when there's no model to write a gist.
fn first_sentences(t: &str, max: usize) -> String {
    let mut parts = js_re!(r"[^.!?]+[.!?]+", "g").match_strings(t);
    if parts.is_empty() {
        parts = vec![t.to_string()];
    }
    let mut out = String::new();
    for p in parts {
        if js_len(&out) + js_len(&p) > max {
            break;
        }
        out.push_str(&p);
    }
    let r = if out.is_empty() { js_slice(t, 0, Some(max as isize)) } else { out };
    js_trim(&r).to_string()
}

/// What the voice note says. `gist` writes a short spoken summary (a model call); without one, or if it fails, the
/// first sentences are used. Long or structured replies always end by pointing to the chat.
pub async fn spoken_version(text: &str, buttons: &[Button], gist: Option<GistFn>) -> String {
    if buttons.iter().any(|b| js_re!(r"^confirm:").test(&b.data)) {
        let head = js_re!(r"\n\nGo ahead\?").split(text).into_iter().next().unwrap_or_default();
        return format!("{} I need your yes on the button in the chat before I do it.", first_sentences(&for_speech(&head), 220));
    }
    let plain = for_speech(text);
    if js_len(&plain) <= SPOKEN_MAX && !js_re!(r"```|\|.*\||^\s*[-*]\s", "m").test(text) {
        return plain;
    }
    let short = match gist {
        Some(g) => g(plain.clone()).await,
        None => None,
    };
    let said = match short {
        Some(s) if js_len(&s) > 20 => for_speech(&s),
        _ => first_sentences(&plain, SPOKEN_MAX - 60),
    };
    format!("{said} The full version is in the chat.")
}
