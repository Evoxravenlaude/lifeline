//! Port of `lifeline-ts/src/intent/select.ts` (77 lines of TypeScript).
//!
//! Pick the handful of tools that could plausibly apply to a message, so a
//! model call carries ~10 schemas instead of ~60. Keeps every provider cheaper
//! and keeps free tiers (Groq's per-minute token cap in particular) in range.
//! Scoring is lexical: message words against action names, descriptions and a
//! small cue map per module. Pure chat scores nothing and gets a tiny default set.

use crate::base::plugins::plugin_cues;
use crate::policy::registry::all_actions;
use crate::prelude::*;
use std::collections::HashSet;

const CUES: &[(&str, &[&str])] = &[
    ("cycle", &["period", "cycle", "menstrual", "fertile", "ovulat", "cramps", "spotting", "flow", "pms", "late", "pregnan", "bloating", "tampon", "pad"]),
    ("measure", &["weight", "weigh", "slept", "sleep", "water", "drank", "mood", "steps", "blood pressure", "bp", "bench", "squat", "deadlift", "kg", "hours", "tracking", "routine", "skincare", "heart rate"]),
    ("reminder", &["remind", "forget", "nudge", "ping", "alarm", "later", "tonight", "tomorrow"]),
    ("calendar", &["calendar", "schedule", "meeting", "call", "appointment", "event", "dinner", "lunch", "free", "busy", "week", "today", "tomorrow", "book"]),
    ("medication", &["med", "meds", "pill", "pills", "tablet", "dose", "medicine", "medication", "vitamin", "prescription", "take", "taking"]),
    ("class", &["class", "lecture", "lab", "timetable", "school", "uni", "course"]),
    ("assignment", &["assignment", "homework", "essay", "exam", "test", "due", "submit"]),
    ("trip", &["trip", "travel", "flight", "hotel", "airbnb", "pack", "packing", "going to", "visa", "itinerary"]),
    ("habit", &["habit", "gym", "workout", "run", "ran", "streak", "yoga", "meditat", "read", "did"]),
    ("spend", &["spent", "paid", "spend", "spending", "expense", "cost", "naira", "dollar", "money", "bought", "budget"]),
    ("note", &["note", "jot", "write down", "notes"]),
    ("memory", &["remember", "forget", "know about me", "memory"]),
    ("date", &["birthday", "bday", "anniversary", "countdown", "days until", "days till"]),
    ("weather", &["weather", "rain", "hot", "cold", "umbrella", "forecast"]),
    ("fx", &["convert", "usd", "ngn", "gbp", "eur", "xaf", "rate", "naira", "dollars", "pounds", " to ", " in "]),
    ("summarize", &["summar", "tldr", "http", "link", "article"]),
    ("hackathon", &["hackathon", "colosseum", "ethglobal", "devpost", "superteam", "bounty", "ledger", "submitted", "won", "prize", "deadline", "interests"]),
    ("price", &["price", "sol", "btc", "eth", "bnb", "coin", "token", "above", "below", "pump", "dump", "alert"]),
    ("wallet", &["wallet", "address", "portfolio", "balance", "holdings"]),
    ("jobs", &["job", "jobs", "hiring", "role", "greenhouse", "lever", "ashby", "remote"]),
    ("launch", &["launch", "launches", "new repo", "github", "show hn", "contact", "reach"]),
    ("scout", &["scout", "projects", "startups", "founders", "building", "niche", "outreach", "dm", "intro", "who's", "who is"]),
    ("bill", &["bill", "airtime", "data bundle", "top up", "topup", "recharge", "electricity", "dstv", "pay"]),
    ("trading", &["follow", "copy", "shadow", "polymarket", "pumpfun", "pump.fun", "trader"]),
    ("persona", &["voice", "persona", "talk like", "sound like", "tone", "personality", "be more"]),
    ("settings", &["timezone", "digest", "quiet", "email", "country", "my name"]),
    ("digest", &["digest", "brief", "rundown", "my day", "morning"]),
    ("image", &["draw", "picture", "image", "illustrat", "paint", "sketch", "generate", "wallpaper", "logo", "sticker", "artwork", "poster", "avatar", "pfp"]),
    ("web", &["search", "google", "look up", "lookup", "latest", "news", "who won", "current", "score", "online", "find out", "reviews", "release date", "open now"]),
    ("speech", &["voice note", "voice replies", "voice reply", "talk to me", "out loud", "read it", "read that", "read this", "say it", "speak", "voice message", "your voice", "sound like"]),
    ("email", &["email", "mail me", "inbox", "e-mail"]),
    ("game", &["play", "game", "trivia", "quiz", "riddle", "would you rather", "bored", "fun"]),
    ("fun", &["roast", "hype", "decide", "pick for me", "choose for me", "coin", "flip", "dice", "roll", "8 ball", "8-ball", "magic", "wrapped", "fortune", "compliment", "joke"]),
    ("list", &["todo", "to-do", "shopping", "list", "buy", "need to", "have to", "done", "finished", "bought", "task"]),
];

const ALWAYS: [&str; 4] = ["reminder.create", "note.add", "memory.remember", "list.add"];

/// `selectTools(text, max = 12)`
pub fn select_tools(text: &str, max: usize) -> Vec<Arc<Action>> {
    let edit = js_re!(r"\b(?:instead|move|change|reschedule|push|shift|make it|update|edit|earlier|later than)\b");
    let t = format!(" {} ", text.to_lowercase());
    let words: HashSet<String> = js_re!(r"[^a-z0-9']+").split(&t).into_iter().filter(|w| js_len(w) > 2).collect();
    let plugin = plugin_cues();
    let actions = all_actions();
    let mut scored: Vec<(Arc<Action>, i64)> = actions
        .iter()
        .filter(|a| a.tier != 3)
        .map(|a| {
            let module = a.name.split('.').next().unwrap_or("");
            let mut s: i64 = 0;
            // the module's own root word ("remind", "hackat", "calend") outranks shared cues like "tomorrow"
            if t.contains(js_slice(module, 0, Some(6)).as_str()) {
                s += 6;
            }
            let own = CUES.iter().find(|(k, _)| *k == module).map(|(_, v)| v.iter().map(|c| c.to_string()).collect::<Vec<_>>()).unwrap_or_default();
            let extra = plugin.iter().find(|(k, _)| k == module).map(|(_, v)| v.clone()).unwrap_or_default();
            for cue in own.iter().chain(extra.iter()) {
                let needle = if js_len(cue) > 3 || cue.contains(' ') { cue.clone() } else { format!(" {cue} ") };
                if t.contains(needle.as_str()) {
                    s += if cue.contains(' ') { 3 } else { 2 };
                }
            }
            for w in js_re!(r"[._]", "g").replace(&a.name, " ").split(' ') {
                if words.contains(w) {
                    s += 3;
                }
            }
            for w in js_re!(r"[^a-z0-9']+").split(&a.description.to_lowercase()) {
                if js_len(&w) > 4 && words.contains(&w) {
                    s += 1;
                }
            }
            // Changing something ranks below making it, unless the message talks about changing.
            if js_re!(r"\.(?:update|edit|move)$").test(&a.name) && !edit.test(&t) {
                s -= 3;
            }
            (a.clone(), s)
        })
        .collect();
    scored.sort_by_key(|x| std::cmp::Reverse(x.1));
    let mut picked: Vec<Arc<Action>> = scored.into_iter().filter(|x| x.1 > 0).take(max).map(|x| x.0).collect();
    for name in ALWAYS {
        if picked.len() < max && !picked.iter().any(|a| a.name == name)
            && let Some(a) = actions.iter().find(|x| x.name == name) {
                picked.push(a.clone());
            }
    }
    picked
}
