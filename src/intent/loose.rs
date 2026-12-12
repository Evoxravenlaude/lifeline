//! Port of `lifeline-ts/src/intent/loose.ts` (224 lines of TypeScript).
//!
//! Loose natural-language layer. Sits between the strict command rules and the model: it understands ordinary
//! sentences ("can you remind me about rent on the 1st", "how much is sol right now", "I spent 4500 naira on data",
//! "who's building perps on solana?") without a model key, and gives the model a cheaper first pass when there is one.
//!
//! Approach: normalise politeness, find the time expression with chrono and lift it out, then match intent families
//! by cue words and build the action arguments from what's left.

use crate::base::chrono_nl::{self, ParsingOption, ParsingReference};
use crate::prelude::*;
use std::sync::LazyLock;

pub fn normalise(text: &str) -> String {
    let filler = js_re!(r"^(?:hey|hi|yo|ok|okay|so|um|please|pls|plz|kindly|can you|could you|would you|will you|i want you to|i need you to|i'?d like you to|help me|let'?s|just)\s*,?\s+", "i");
    let trail = js_re!(r"(?:\s*,?\s*(?:please|pls|plz|thanks|thank you|for me|ok)|[?.!,])+\s*$", "i");
    let mut t = js_re!(r"\s+", "g").replace(js_trim(text), " ");
    for _ in 0..4 {
        t = filler.replace(&t, "");
    }
    js_trim(&trail.replace(&t, "")).to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SplitTime { pub when: Option<String>, pub rest: String }

/// `text.slice(a, b)` on the byte offsets chrono_nl reports.
fn byte_slice(s: &str, a: usize, b: usize) -> &str {
    let clamp = |mut i: usize| {
        i = i.min(s.len());
        while i > 0 && !s.is_char_boundary(i) {
            i -= 1;
        }
        i
    };
    let (a, b) = (clamp(a), clamp(b));
    if a >= b { "" } else { &s[a..b] }
}

/// Lift the first time/date expression out of a sentence.
pub fn split_time(text: &str, now: DateTime<Utc>) -> SplitTime {
    let r = chrono_nl::parse(text, ParsingReference { instant: now, timezone: None }, ParsingOption { forward_date: true });
    let Some(r) = r.into_iter().next() else {
        return SplitTime { when: None, rest: text.to_string() };
    };
    let before = js_re!(r"\s+(?:at|on|by|for|around|in|this|next|every)\s*$", "i").replace(byte_slice(text, 0, r.index), "");
    let after = byte_slice(text, r.index + r.text.len(), text.len());
    let rest = js_re!(r"\s+", "g").replace(&format!("{before} {after}"), " ");
    SplitTime { when: Some(r.text), rest: js_trim(&rest).to_string() }
}

/// `strip(s, ...res)`: each regex removed in turn, then whitespace collapsed and trimmed.
fn strip(s: &str, res: &[&JsRegex]) -> String {
    let mut a = s.to_string();
    for re in res {
        a = re.replace(&a, "");
    }
    js_trim(&js_re!(r"\s+", "g").replace(&a, " ")).to_string()
}

fn cur(s: Option<&str>) -> Option<String> {
    let v = s.unwrap_or("").to_lowercase();
    if v.is_empty() {
        return None;
    }
    if js_re!(r"naira|ngn|₦").test(&v) {
        return Some("NGN".into());
    }
    if js_re!(r"dollar|usd|\$").test(&v) {
        return Some("USD".into());
    }
    if js_re!(r"pound|gbp|£").test(&v) {
        return Some("GBP".into());
    }
    if js_re!(r"cfa|xaf").test(&v) {
        return Some("XAF".into());
    }
    if js_re!(r"euro|eur|€").test(&v) {
        return Some("EUR".into());
    }
    Some(js_slice(&v.to_uppercase(), 0, Some(3)))
}

/// `new RegExp(COIN.source, "gi")` where `COIN = /\b(btc|bitcoin|...)\b/i`.
fn coin_all() -> &'static JsRegex {
    js_re!(r"\b(btc|bitcoin|eth|ethereum|sol|solana|bnb|usdc|usdt|ton|hype|bonk|wif|jup|arb|op|matic|pol)\b", "gi")
}

macro_rules! measure_names {
    () => {
        "weight|sleep|water|mood|steps|blood pressure|bp|bench(?: press)?|squat|deadlift|heart rate|blood sugar|skincare|skin ?care|hair ?care"
    };
}

type Build = Box<dyn Fn(&str, &Caps, DateTime<Utc>) -> Option<Intent> + Send + Sync>;

struct LooseRule {
    test: &'static JsRegex,
    build: Build,
}

fn r(test: &'static JsRegex, build: impl Fn(&str, &Caps, DateTime<Utc>) -> Option<Intent> + Send + Sync + 'static) -> LooseRule {
    LooseRule { test, build: Box::new(build) }
}

fn n(s: &str) -> f64 {
    js_number(s)
}
fn no_commas(s: &str) -> String {
    js_re!(r",", "g").replace(s, "")
}
fn truthy_s(s: Option<&str>) -> bool {
    s.is_some_and(|s| !s.is_empty())
}
/// `{ ...(cond ? { key: value } : {}) }` merged after the other keys.
fn with(mut args: Map<String, Value>, key: &str, v: Option<Value>) -> Map<String, Value> {
    if let Some(v) = v {
        args.insert(key.to_string(), v);
    }
    args
}

fn norm(s: Option<&str>) -> Option<String> {
    let s = s.filter(|s| !s.is_empty())?;
    let v = s.to_lowercase();
    if v == "this week" || v == "next week" {
        return Some("week".into());
    }
    if v == "this month" {
        return Some("month".into());
    }
    Some(v)
}

static RULES: LazyLock<Vec<LooseRule>> = LazyLock::new(|| {
    vec![
        // ---- cycle (before memory, so "forget my cycle data" isn't read as a memory) ----
        r(js_re!(r"^(?:forget|delete|clear|wipe)\s+(?:all\s+)?(?:of\s+)?my\s+(?:cycle|period|menstrual)\s+(?:data|history|tracking|logs?)$", "i"), |_, _, _| Some(Intent::bare("cycle.forget"))),
        r(js_re!(r"^(?:my\s+)?period\s+(?:started|came|began|is here|arrived|just started|has started)(?:\s+(.+))?$|^(?:i\s+)?(?:started|got)\s+my\s+period(?:\s+(.+))?$|^(?:i'?m|i am)\s+on\s+my\s+period(?:\s+(?:since\s+)?(.+))?$", "i"), |_, m, _| {
            let w = m.get(1).or(m.get(2)).or(m.get(3));
            Some(Intent::new("cycle.start", if truthy_s(w) { obj! { "when" => w } } else { obj! {} }))
        }),
        r(js_re!(r"^(?:my\s+)?period\s+(?:ended|stopped|finished|is over|has ended|has stopped)(?:\s+(.+))?$|^(?:my\s+)?period'?s\s+(?:over|done|finished)(?:\s+(.+))?$", "i"), |_, m, _| {
            let w = m.get(1).or(m.get(2));
            Some(Intent::new("cycle.end", if truthy_s(w) { obj! { "when" => w } } else { obj! {} }))
        }),
        r(js_re!(r"^(?:when(?:'s| is| will be)\s+my\s+next\s+period|when\s+will\s+my\s+period\s+(?:come|start)|where\s+am\s+i\s+in\s+my\s+cycle|am\s+i\s+late|is\s+my\s+period\s+late|(?:show\s+)?my\s+cycle|cycle\s+status|how\s+long\s+(?:until|till)\s+my\s+(?:next\s+)?period|(?:my\s+)?fertile\s+window|when\s+am\s+i\s+(?:fertile|ovulating)|when\s+do\s+i\s+ovulate)$", "i"), |_, _, _| {
            Some(Intent::bare("cycle.status"))
        }),
        r(js_re!(r"^my\s+cycle\s+is\s+(?:usually\s+|normally\s+|about\s+|around\s+)?(\d{2})\s+days?(?:\s+long)?$", "i"), |_, m, _| {
            Some(Intent::new("cycle.settings", obj! { "avg_length" => n(m.str(1)) }))
        }),
        r(js_re!(r"^(?:my\s+)?periods?\s+(?:usually\s+|normally\s+)?lasts?\s+(?:about\s+|around\s+)?(\d{1,2})\s+days?$", "i"), |_, m, _| {
            Some(Intent::new("cycle.settings", obj! { "period_length" => n(m.str(1)) }))
        }),
        r(js_re!(r"^(stop|turn off|pause|no more|start|turn on|resume)\s+(?:my\s+)?(?:period|cycle)\s+reminders$", "i"), |_, m, _| {
            Some(Intent::new("cycle.settings", obj! { "reminders" => js_re!(r"^(?:start|turn on|resume)$", "i").test(m.str(1)) }))
        }),
        r(js_re!(r"^(don'?t|do not|stop)?\s*(?:put|show|include|putting|showing|including)\s+my\s+cycle\s+in\s+the\s+(?:morning\s+)?(?:brief|digest)$", "i"), |_, m, _| {
            Some(Intent::new("cycle.settings", obj! { "in_brief" => !truthy_s(m.get(1)) }))
        }),
        r(js_re!(r"^(?:i\s+)?took\s+(?:an?\s+)?(pregnancy|ovulation)\s+test[:,]?\s*(?:it(?:'s| was)\s+)?(.*)$", "i"), |_, m, _| {
            let extra = if truthy_s(m.get(2)) { format!(": {}", m.str(2)) } else { String::new() };
            Some(Intent::new("cycle.log", obj! { "what" => format!("{} test{extra}", m.str(1).to_lowercase()) }))
        }),
        r(js_re!(r"^(?:i\s+)?took\s+my\s+((?:birth control|contraceptive)\s+)?pill(?:\s+(today|yesterday|this morning|last night))?$", "i"), |_, m, _| {
            let what = js_re!(r"\s+", "g").replace(&format!("took my {}pill", m.str(1)), " ");
            Some(Intent::new("cycle.log", with(obj! { "what" => what }, "when", m.get(2).filter(|s| !s.is_empty()).map(|s| json!(s)))))
        }),
        r(js_re!(r"^(?:(?:i\s+have|i've\s+got|i\s+got|having|bad|really bad|some|a\s+bit\s+of)\s+)?((?:cramps|period pain|headache|migraine|bloating|bloated|spotting|heavy flow|light flow|medium flow|heavy bleeding|light bleeding|clots|tender breasts|sore breasts|back ?ache|lower back pain|acne|breakout|nausea|cravings|fatigue|mood swings?|low mood|mood low|irritable|anxious|emotional|teary|pms)(?:\s*(?:,|and)\s*(?:cramps|period pain|headache|migraine|bloating|bloated|spotting|clots|tender breasts|sore breasts|back ?ache|lower back pain|acne|nausea|cravings|fatigue|mood swings?|low mood|irritable|anxious|emotional|teary|pms))*)(\s+(?:today|yesterday|this morning|last night|tonight))?$", "i"), |_, m, _| {
            Some(Intent::new("cycle.log", with(obj! { "what" => m.s(1) }, "when", m.get(2).filter(|s| !s.is_empty()).map(|s| json!(js_trim(s))))))
        }),

        // ---- measures: weight, sleep, water, mood, steps, blood pressure, lifts, routines ----
        r(js_re!(r"^(?:my\s+)?(?:weight|body ?weight)(?:\s+(?:is|was|today))?\s*:?\s*(\d+(?:\.\d+)?)\s*(kg|kgs|kilos?|lbs?|pounds?)?$|^i\s+weigh(?:ed)?\s+(\d+(?:\.\d+)?)\s*(kg|kgs|kilos?|lbs?|pounds?)?(?:\s+(?:today|this morning))?$", "i"), |_, m, _| {
            Some(Intent::new(
                "measure.log",
                obj! { "name" => "weight", "value" => n(m.get(1).or(m.get(3)).unwrap_or("undefined")), "unit" => m.get(2).or(m.get(4)).unwrap_or("kg") },
            ))
        }),
        r(js_re!(r"^(?:i\s+)?(?:slept|sleep|got)\s+(?:for\s+|about\s+|around\s+)?(\d+(?:\.\d+)?)\s*(?:h|hrs?|hours?)(?:\s*(?:and\s*)?(\d{1,2})\s*(?:m|mins?|minutes?)?)?(?:\s+(?:of\s+sleep\s*)?(last night|yesterday))?$", "i"), |_, m, _| {
            let mins = if truthy_s(m.get(2)) { n(m.str(2)) / 60.0 } else { 0.0 };
            let value = js_round((n(m.str(1)) + mins) * 100.0) / 100.0;
            Some(Intent::new("measure.log", with(obj! { "name" => "sleep", "value" => value, "unit" => "hours" }, "when", m.get(3).filter(|s| !s.is_empty()).map(|s| json!(s)))))
        }),
        r(js_re!(r"^(?:i\s+)?(?:drank|had)\s+(\d+(?:\.\d+)?)\s*(litres?|liters?|l|ml|glasses|glass|cups?|bottles?)\s+(?:of\s+)?water(?:\s+today)?$|^(\d+(?:\.\d+)?)\s*(litres?|liters?|l|ml|glasses|glass|cups?|bottles?)\s+of\s+water(?:\s+today)?$|^water:?\s*(\d+(?:\.\d+)?)\s*(litres?|liters?|l|ml|glasses|cups?|bottles?)?$", "i"), |_, m, _| {
            Some(Intent::new(
                "measure.log",
                obj! {
                    "name" => "water",
                    "value" => n(m.get(1).or(m.get(3)).or(m.get(5)).unwrap_or("undefined")),
                    "unit" => m.get(2).or(m.get(4)).or(m.get(6)).unwrap_or("litres"),
                },
            ))
        }),
        r(js_re!(r"^(?:my\s+)?mood\s*:?\s*(\d{1,2})\s*(?:\/|out of)\s*(\d{1,2})$", "i"), |_, m, _| {
            Some(Intent::new("measure.log", obj! { "name" => "mood", "value" => n(m.str(1)), "note" => format!("{}/{}", m.str(1), m.str(2)) }))
        }),
        r(js_re!(r"^(?:my\s+)?mood\s*:\s*([a-z][a-z ,'-]{1,60})$", "i"), |_, m, _| {
            Some(Intent::new("measure.log", obj! { "name" => "mood", "note" => js_trim(m.str(1)) }))
        }),
        r(js_re!(r"^(?:my\s+)?(?:bp|blood pressure)(?:\s+(?:is|was|today))?\s*:?\s*(\d{2,3})\s*(?:\/|over)\s*(\d{2,3})$", "i"), |_, m, _| {
            Some(Intent::new(
                "measure.log",
                obj! { "name" => "blood pressure", "value" => n(m.str(1)), "note" => format!("{}/{}", m.str(1), m.str(2)), "unit" => "mmHg" },
            ))
        }),
        r(js_re!(r"^(?:i\s+)?(?:walked\s+|did\s+)?(\d{1,3}(?:,\d{3})+|\d{3,6}|\d+(?:\.\d+)?k)\s+steps(?:\s+today)?$|^steps:?\s*(\d[\d,]*)$", "i"), |_, m, _| {
            let raw = no_commas(m.get(1).or(m.get(2)).unwrap_or(""));
            let value = if js_re!(r"k$", "i").test(&raw) { n(&js_slice(&raw, 0, Some(-1))) * 1000.0 } else { n(&raw) };
            Some(Intent::new("measure.log", obj! { "name" => "steps", "value" => value, "unit" => "steps" }))
        }),
        r(js_re!(r"^(?:i\s+)?(bench(?:ed)?|bench press(?:ed)?|squat(?:ted)?|dead ?lift(?:ed)?|ohp|overhead pressed|pressed)\s+(\d+(?:\.\d+)?)\s*(kg|kgs|lbs?)?(?:\s*(?:x|for|×)\s*(\d+)(?:\s*reps?)?)?(?:\s*(?:x|for|×)\s*(\d+)\s*sets?)?$", "i"), |_, m, _| {
            let note = if truthy_s(m.get(4)) {
                let sets = if truthy_s(m.get(5)) { format!(", {} sets", m.str(5)) } else { String::new() };
                Some(json!(format!("x{}{sets}", m.str(4))))
            } else {
                None
            };
            Some(Intent::new("measure.log", with(obj! { "name" => m.s(1), "value" => n(m.str(2)), "unit" => m.get(3).unwrap_or("kg") }, "note", note)))
        }),
        r(js_re!(r"^(?:i\s+)?(?:did|done|finished)\s+my\s+((?:morning |night |evening )?(?:skin ?care|hair ?care|face|beard|wash day|nail|self[- ]care)(?:\s+routine)?|[a-z]+\s+routine)(?:\s+(today|this morning|last night))?$", "i"), |_, m, _| {
            let name = m.str(1).to_lowercase();
            let name = js_re!(r"\s+routine$").replace(&name, "");
            let name = js_re!(r"skin ?care").replace(&name, "skincare");
            let name = js_re!(r"hair ?care").replace(&name, "haircare");
            Some(Intent::new("measure.log", with(obj! { "name" => format!("{name} routine") }, "when", m.get(2).filter(|s| !s.is_empty()).map(|s| json!(s)))))
        }),
        r(js_re!(concat!(r"^(?:how(?:'s| is| has)|show(?: me)?|what(?:'s| is))\s+my\s+(", measure_names!(), r")(?:\s+(?:been|going|looking))?(?:\s+(this week|this month|lately|recently|over the last (\d+) days))?$"), "i"), |_, m, _| {
            let days = if truthy_s(m.get(2)) {
                Some(if truthy_s(m.get(3)) { num(n(m.str(3))) } else if js_re!(r"month", "i").test(m.str(2)) { json!(30) } else { json!(7) })
            } else {
                None
            };
            Some(Intent::new("measure.show", with(obj! { "name" => m.s(1) }, "days", days)))
        }),
        r(js_re!(concat!(r"^(?:my\s+)?(", measure_names!(), r")\s+(this week|this month|lately|recently|over the last (\d+) days)$"), "i"), |_, m, _| {
            let days = if truthy_s(m.get(3)) { n(m.str(3)) } else if js_re!(r"month", "i").test(m.str(2)) { 30.0 } else { 7.0 };
            Some(Intent::new("measure.show", obj! { "name" => m.s(1), "days" => days }))
        }),
        r(js_re!(concat!(r"^(?:delete|clear|wipe|erase)\s+(?:all\s+)?(?:of\s+)?my\s+(", measure_names!(), r")\s+(?:entries|data|history|logs?|records)$"), "i"), |_, m, _| {
            Some(Intent::new("measure.forget", obj! { "name" => m.s(1) }))
        }),
        r(js_re!(r"^(?:what\s+am\s+i\s+tracking|what\s+do\s+you\s+track\s+for\s+me|(?:my|show my)\s+(?:measures|trackers|stats))$", "i"), |_, _, _| Some(Intent::bare("measure.list"))),

        // ---- memory / meta ----
        r(js_re!(r"^(?:what do you (?:know|remember) about me|what have you got on me|show (?:my )?memory)", "i"), |_, _, _| Some(Intent::bare("memory.list"))),
        r(js_re!(r"^(?:remember|note that|keep in mind|don'?t forget that)\s+(?!to\b)(.+)", "i"), |_, m, _| Some(Intent::new("memory.remember", obj! { "fact" => m.s(1) }))),
        r(js_re!(r"^forget\s+(?:that |about |what i said about )?(.+)", "i"), |_, m, _| Some(Intent::new("memory.forget", obj! { "match" => m.s(1) }))),
        r(js_re!(r"^(?:talk|speak|sound|act)\s+(?:like|as)\s+(?:an? )?(.+)|^(?:change|switch|set)\s+(?:your )?(?:voice|tone|personality|persona)\s+(?:to )?(.+)|^be\s+(?:more\s+)?(hype|dry|formal|plain|direct|a coach|a butler|degen|a mentor)", "i"), |_, m, _| {
            let v = js_trim(m.get(1).or(m.get(2)).or(m.get(3)).unwrap_or("")).to_string();
            let lower = v.to_lowercase();
            let key = crate::intent::persona::personas().iter().map(|(k, _, _)| *k).find(|k| lower.contains(k)).or_else(|| {
                if js_re!(r"formal", "i").test(&v) {
                    Some("butler")
                } else if js_re!(r"direct", "i").test(&v) {
                    Some("plain")
                } else {
                    None
                }
            });
            Some(Intent::new("persona.set", match key { Some(k) => obj! { "preset" => k }, None => obj! { "custom" => v } }))
        }),
        r(js_re!(r"^(?:my )?(?:time ?zone|tz)\s+(?:is\s+)?(?:now\s+)?([A-Za-z]+\/[A-Za-z_]+)|^i(?:'m| am) (?:now )?in\s+([A-Za-z]+\/[A-Za-z_]+)", "i"), |_, m, _| {
            Some(Intent::new("settings.update", obj! { "tz" => m.s(1).or(m.s(2)) }))
        }),
        r(js_re!(r"^(?:send|do) (?:my |the )?(?:digest|brief|briefing|morning (?:message|update)) at (\d{1,2})", "i"), |_, m, _| {
            Some(Intent::new("settings.update", obj! { "digest_hour" => n(m.str(1)) }))
        }),
        r(js_re!(r"^(?:my )?(?:email|e-mail) (?:is |address is )?(\S+@\S+)", "i"), |_, m, _| Some(Intent::new("settings.update", obj! { "email" => m.s(1) }))),
        r(js_re!(r"^(?:call me|my name is|my name'?s)\s+([A-Za-z][\w'-]{1,30}(?:\s[A-Za-z][\w'-]{1,30})?)[.!]?$", "i"), |_, m, _| {
            let name = js_re!(r"\b[a-z]", "g").replace_with(m.str(1), |c| c.full().to_uppercase());
            Some(Intent::new("settings.update", obj! { "name" => name }))
        }),
        r(js_re!(r"^(?:what'?s|how'?s|give me)\s+(?:my |the )?(?:day|digest|brief|briefing|morning|rundown)(?: (?:look|looking) like)?$|^(?:brief|digest|rundown) me", "i"), |_, _, _| Some(Intent::bare("digest.now"))),

        // ---- lists ----
        r(js_re!(r"^(?:add|put) (.+?) (?:to|on) (?:my |the )?shopping(?: list)?$", "i"), |_, m, _| {
            Some(Intent::new("list.add", obj! { "list" => "shopping", "items" => js_re!(r"\s*(?:,|\band\b)\s*").split(m.str(1)) }))
        }),
        r(js_re!(r"^(?:add|put) (.+?) (?:to|on) (?:my |the )?(?:todo|to-?do|tasks?)(?: list)?$", "i"), |_, m, _| {
            Some(Intent::new("list.add", obj! { "list" => "todo", "items" => vec![m.str(1).to_string()] }))
        }),
        r(js_re!(r"^(?:i (?:need|have) to buy|add .+ to (?:my |the )?shopping|shopping(?: list)?:?)\s*(.+)", "i"), |_, m, _| {
            let items = strip(m.str(1), &[js_re!(r"^(?:i (?:need|have) to buy|add)\s+", "i"), js_re!(r"\s+to (?:my |the )?shopping(?: list)?$", "i")]);
            Some(Intent::new("list.add", obj! { "list" => "shopping", "items" => js_re!(r"\s*(?:,|\band\b)\s*").split(&items) }))
        }),
        r(js_re!(r"^(?:i (?:need|have|got) to|todo:?|to-?do:?|add .+ to (?:my |the )?(?:todo|to-?do|tasks?)(?: list)?)\s*(.+)", "i"), |_, m, _| {
            let items = strip(m.str(1), &[js_re!(r"^add\s+", "i"), js_re!(r"\s+to (?:my |the )?(?:todo|to-?do|tasks?)(?: list)?$", "i")]);
            Some(Intent::new("list.add", obj! { "list" => "todo", "items" => js_re!(r"\s*(?:,|\band then\b|\band\b)\s*").split(&items) }))
        }),
        r(js_re!(r"^(?:i )?(?:bought|got(?! paid)|picked up|grabbed)\s+(.+)", "i"), |_, m, _| {
            Some(Intent::new("list.done", obj! { "match" => m.s(1), "list" => "shopping" }))
        }),
        r(js_re!(r"^(?:i )?(?:finished|completed|did|done with|crossed off|tick(?:ed)? off)\s+(?:the |my )?(.+?)(?: task| todo)?$", "i"), |_, m, _| {
            Some(Intent::new("list.done", obj! { "match" => m.s(1) }))
        }),
        r(js_re!(r"^(?:what'?s on|show|what'?s in|open)\s+(?:my |the )?(shopping|todo|to-?do|task)s?(?: list)?|^(?:my )?(?:lists|todos|tasks)$", "i"), |_, m, _| {
            let list = m.get(1).filter(|s| !s.is_empty()).map(|s| js_re!(r"-").replace(&s.to_lowercase(), "").replacen("task", "todo", 1));
            Some(Intent::new("list.show", obj! { "list" => list }))
        }),

        // ---- reminders / calendar ----
        r(js_re!(r"^what'?s on\s+(today|tomorrow|this week|next week|this month)$", "i"), |_, m, _| Some(Intent::new("calendar.list", obj! { "range" => norm(m.get(1)) }))),
        r(js_re!(r"^(?:what|anything)\s+(?:do i have|is on|have i got|am i doing)\s*(?:on|for)?\s*(?:my )?(?:calendar|schedule|plan|day)?\s*(today|tomorrow|this week|next week|this month)?|^(?:my )?(?:schedule|calendar|agenda|plans?)\s*(?:for )?(today|tomorrow|this week|this month)?$|^(?:am i|anything)\s+(?:free|busy)\s*(today|tomorrow|this week)?", "i"), |_, m, _| {
            Some(Intent::new("calendar.list", obj! { "range" => norm(m.get(1).or(m.get(2)).or(m.get(3))) }))
        }),
        r(js_re!(r"^(?:what|which|any|list|show)\s+(?:are my |my )?reminders|^(?:reminders|what am i supposed to remember)$", "i"), |_, _, _| Some(Intent::bare("reminder.list"))),
        r(js_re!(r"^(?:remind me|nudge me|ping me|don'?t let me forget|make sure i|i (?:need|have) to remember)\s*(?:to|about|that|of)?\s*(.+)", "i"), |_, m, now| {
            let SplitTime { when, rest } = split_time(m.str(1), now);
            let text = if rest.is_empty() { m.str(1).to_string() } else { rest };
            Some(Intent::new("reminder.create", with(obj! { "text" => text }, "when", when.filter(|w| !w.is_empty()).map(Value::String))))
        }),
        r(js_re!(r"^(?:cancel|delete|remove|scrap|drop)\s+(?:the |my )?reminder\s*(?:to |about |for )?(.*)", "i"), |_, m, _| {
            Some(Intent::new("reminder.delete", if truthy_s(m.get(1)) { obj! { "match" => m.s(1) } } else { obj! {} }))
        }),
        r(js_re!(r"^(?:cancel|delete|remove|scrap)\s+(?:the |my )?(?:event|meeting|appointment)\s*#?(\d+)", "i"), |_, m, _| {
            Some(Intent::new("calendar.delete", obj! { "id" => n(m.str(1)) }))
        }),

        // ---- medications ----
        r(js_re!(r"^(?:i'?m (?:on|taking)|i take|add (?:my )?(?:meds?|medication|medicine|pills?)|meds?:?|medication:?)\s+(.+?)\s+(?:at|every day at|daily at|mornings? at|nights? at)\s+(.+)", "i"), |_, m, _| {
            Some(Intent::new(
                "medication.add",
                obj! { "name" => strip(m.str(1), &[js_re!(r"\b(?:tablets?|pills?|capsules?)\b", "i")]), "times" => js_re!(r"\s*(?:,|and|&)\s*").split(m.str(2)) },
            ))
        }),
        r(js_re!(r"^(?:what|which|list|show)\s+(?:meds|medications|medicine|pills)|^(?:my )?(?:meds|medications|pills)$|^(?:did i take|how'?s my adherence)", "i"), |_, _, _| Some(Intent::bare("medication.list"))),
        r(js_re!(r"^(?:stop|remove|delete|i'?m off)\s+(?:the |my )?(?:med(?:ication)?s?|pills?)\s*#?(\d+)", "i"), |_, m, _| {
            Some(Intent::new("medication.delete", obj! { "id" => n(m.str(1)) }))
        }),

        // ---- classes ----
        r(js_re!(r"^(?:i have|add|my)\s+(?:a )?(?:class|lecture|lab|tutorial)\s+(?:called |for )?(.+?)\s+(?:on\s+|every\s+)?(mon|tue|wed|thu|fri|sat|sun)[a-z]*\s+(?:at\s+|from\s+)?(\d{1,2}(?::\d{2})?\s*(?:am|pm)?)(?:\s*(?:-|–|to|till|until)\s*(\d{1,2}(?::\d{2})?\s*(?:am|pm)?))?(?:\s+(?:at|in)\s+(.+))?", "i"), |_, m, _| {
            Some(Intent::new(
                "class.add",
                obj! { "name" => m.s(1), "day" => m.s(2), "start" => js_trim(m.str(3)), "end" => m.get(4).map(js_trim), "location" => m.s(5) },
            ))
        }),
        r(js_re!(r"^(?:my )?(?:classes|timetable|lectures|school schedule)|^(?:what|which)\s+class(?:es)?\s+(?:do i have|today)", "i"), |_, _, _| Some(Intent::bare("class.list"))),
        r(js_re!(r"^(?:i have|add|there'?s)\s+(?:an? |my )?(?:assignment|homework|essay|exam|test|project|lab report)\s+(?:on |for |called |about )?(.+?)\s+(?:due|by|on)\s+(.+)", "i"), |_, m, _| {
            Some(Intent::new("assignment.add", obj! { "title" => m.s(1), "due" => m.s(2) }))
        }),
        r(js_re!(r"^(?:i )?(?:submitted|handed in|turned in|finished)\s+(?:my |the )?(?:assignment|homework|essay|lab)\s+(?:on |for )?(.+)", "i"), |_, m, _| {
            Some(Intent::new("assignment.done", obj! { "match" => m.s(1) }))
        }),

        // ---- trips ----
        r(js_re!(r"^(?:i'?m |we'?re )?(?:going|travel+ing|flying|heading)\s+to\s+(.+?)(?:\s+(?:on|from)\s+(.+?))?(?:\s+(?:to|until|till|through)\s+(.+?))?(?:\s+(?:with a )?budget\s+(?:of )?(\d[\d,]*)\s*([a-z]{3})?)?$|^plan(?:ning)?\s+(?:a |my )?trip\s+to\s+(.+)", "i"), |_, m, _| {
            if truthy_s(m.get(6)) {
                return Some(Intent::new("trip.create", obj! { "destination" => m.s(6) }));
            }
            Some(Intent::new(
                "trip.create",
                obj! {
                    "destination" => m.s(1), "start" => m.s(2), "end" => m.s(3),
                    "budget" => if truthy_s(m.get(4)) { Some(n(&no_commas(m.str(4)))) } else { None },
                    "currency" => m.get(5).map(str::to_uppercase),
                },
            ))
        }),
        r(js_re!(r"^(?:add|put|book(?:ed)?)\s+(?:a |the |my )?(flight|hotel|stay|airbnb|train|bus|transport|activity|tour|visit)\s+(.+?)\s+(?:to|on|for)\s+(?:the |my )?trip(?:\s+(?:on|at)\s+(.+))?", "i"), |_, m, _| {
            let lower = m.str(1).to_lowercase();
            let kind = match lower.as_str() {
                "hotel" | "airbnb" => "stay".to_string(),
                "train" | "bus" => "transport".to_string(),
                "tour" | "visit" => "activity".to_string(),
                _ => lower,
            };
            Some(Intent::new("trip.add_item", obj! { "kind" => kind, "title" => m.s(2), "at" => m.s(3) }))
        }),
        r(js_re!(r"^(?:i )?packed\s+(?:the |my )?(.+)|^(?:tick|check)\s+(.+?)\s+off (?:the )?(?:packing|trip)", "i"), |_, m, _| {
            Some(Intent::new("trip.tick", obj! { "match" => m.s(1).or(m.s(2)) }))
        }),
        r(js_re!(r"^(?:show|what'?s|how'?s)\s+(?:my |the )?(?:trip|itinerary|travel plan)|^(?:my )?trip$", "i"), |_, _, _| Some(Intent::bare("trip.show"))),

        // ---- habits / spend / notes / dates ----
        r(js_re!(r"^(?:start )?track(?:ing)?\s+(?:my |the |a )?(?:habit\s+)?(.+?)(?:\s+(\d)\s*(?:x|times)\s*(?:a|per|\/)\s*week)?$", "i"), |_, m, _| {
            Some(Intent::new("habit.add", obj! { "name" => m.s(1), "target_per_week" => if truthy_s(m.get(2)) { Some(n(m.str(2))) } else { None } }))
        }),
        r(js_re!(r"^(?:i )?(?:went to|hit|did|finished|completed)\s+(?:the |my )?(gym|workout|run|yoga|reading|meditation|.+?)(?:\s+(yesterday|today))?$|^(?:worked out|ran|meditated|read)(?:\s+(yesterday|today))?$", "i"), |t, m, _| {
            let name = match m.get(1) {
                Some(s) => s.to_string(),
                None => {
                    let x = js_re!(r"\s+(yesterday|today)$", "i").replace(t, "");
                    let x = js_re!(r"^worked out$", "i").replace(&x, "gym");
                    let x = js_re!(r"^ran$", "i").replace(&x, "run");
                    let x = js_re!(r"^meditated$", "i").replace(&x, "meditation");
                    js_re!(r"^read$", "i").replace(&x, "reading")
                }
            };
            Some(Intent::new("habit.checkin", obj! { "name" => name, "day" => if js_re!(r"yesterday", "i").test(t) { "yesterday" } else { "today" } }))
        }),
        r(js_re!(r"^(?:my )?habits|^(?:how am i doing|streaks?)(?: on my habits)?$", "i"), |_, _, _| Some(Intent::bare("habit.list"))),
        r(js_re!(r"^(?:i )?(?:spent|paid|dropped|blew|used)\s+(?:about |around )?(?:₦|\$|£|€)?([\d,.]+)\s*(naira|dollars?|pounds?|euros?|cfa|k\b|(?!for\b|on\b|at\b)[a-z]{3}\b)?\s*(?:on|for|at)?\s*(.+)?", "i"), |t, m, _| {
            let unit = m.get(2).map(str::to_lowercase);
            if let Some(u) = unit.as_deref().filter(|u| !u.is_empty())
                && u != "k"
                && !js_re!(r"^(naira|dollars?|pounds?|euros?|cfa|ngn|usd|gbp|eur|xaf|ghs|kes|zar)$").test(u)
            {
                return None;
            }
            let mut amt = n(&no_commas(m.str(1)));
            if unit.as_deref() == Some("k") {
                amt *= 1000.0;
            }
            let currency = if unit.as_deref() == Some("k") {
                Some("NGN".to_string())
            } else {
                let sym = js_re!(r"[₦$£€]").exec(t).map(|c| c.full().to_string());
                cur(m.get(2).or(sym.as_deref()))
            };
            Some(Intent::new(
                "spend.log",
                obj! { "amount" => amt, "currency" => currency, "category" => m.get(3).map(|s| js_re!(r"\s+").split(s).swap_remove(0)), "note" => m.s(3) },
            ))
        }),
        r(js_re!(r"^(?:how much (?:have i|did i) spen[dt]|what did i spend|spending|expenses|my spend)\s*(?:this )?(week|month)?", "i"), |_, m, _| {
            Some(Intent::new("spend.summary", obj! { "range" => m.get(1).map(str::to_lowercase) }))
        }),
        r(js_re!(r"^(?:note|jot|write)(?: down| this)?:?\s+(.+)", "i"), |_, m, _| Some(Intent::new("note.add", obj! { "text" => m.s(1) }))),
        r(js_re!(r"^(?:find|search|look up|what did i note about)\s+(?:my |in )?notes?\s*(?:about |for |on )?(.+)", "i"), |_, m, _| {
            Some(Intent::new("note.search", obj! { "query" => m.s(1) }))
        }),
        r(js_re!(r"^(.+?(?:'s)?\s+(?:birthday|bday|anniversary))\s+(?:is\s+)?(?:on\s+)?(.+)", "i"), |_, m, _| {
            Some(Intent::new("date.add", obj! { "label" => m.s(1), "on" => m.s(2) }))
        }),
        r(js_re!(r"^(?:count ?down|how (?:long|many days) (?:until|till|to))\s+(?:to\s+)?(.+?)(?:\s+(?:on|is)\s+(.+))?$", "i"), |_, m, now| {
            let s = split_time(m.get(2).or(m.get(1)).unwrap_or(""), now);
            match s.when.filter(|w| !w.is_empty()) {
                Some(when) => {
                    let label = if truthy_s(m.get(2)) || s.rest.is_empty() { m.str(1).to_string() } else { s.rest };
                    Some(Intent::new("date.add", obj! { "label" => label, "on" => when, "kind" => "countdown" }))
                }
                None => Some(Intent::bare("date.list")),
            }
        }),
        r(js_re!(r"^(?:upcoming |any )?(?:birthdays|dates|anniversaries|countdowns)(?: coming up)?", "i"), |_, _, _| Some(Intent::bare("date.list"))),

        // ---- weather / fx / summarise ----
        r(js_re!(r"^(?:what'?s |how'?s )?(?:the )?weather\s*(?:like )?(?:in |at |for )?(.+?)(?:\s+(today|tomorrow))?$|^(?:is it|will it)\s+(?:going to )?(?:rain|be hot|be cold)\s+(?:in\s+)?(.+?)(?:\s+(today|tomorrow))?$", "i"), |_, m, _| {
            let city = js_re!(r"\s+(?:right )?now$", "i").replace(m.get(1).or(m.get(3)).unwrap_or(""), "");
            Some(Intent::new("weather", obj! { "city" => city, "day" => m.get(2).or(m.get(4)).map(str::to_lowercase) }))
        }),
        r(js_re!(r"^(?:convert |how much is |what'?s )?([\d,.]+)\s*(naira|dollars?|pounds?|euros?|cfa|[a-z]{3,4})\s+(?:to|in|into)\s+(naira|dollars?|pounds?|euros?|cfa|[a-z]{3,4})", "i"), |_, m, _| {
            Some(Intent::new("fx", obj! { "amount" => n(&no_commas(m.str(1))), "from" => cur(m.get(2)), "to" => cur(m.get(3)) }))
        }),
        r(js_re!(r"^(?:summari[sz]e|tl;?dr|what'?s this about|read this)[:\s]+(?:this\s+)?(https?:\/\/\S+)(?:\s+(.+))?", "i"), |_, m, _| {
            Some(Intent::new("summarize", obj! { "url" => m.s(1), "focus" => m.s(2) }))
        }),

        // ---- hackathons ----
        r(js_re!(r"^(?:any|find|show|what|which|are there)\s+(?:me )?(?:new |good |open |upcoming )?hackathons?\s*(?:for |on |in |about )?(.*)", "i"), |_, m, _| {
            let tag = strip(m.str(1), &[js_re!(r"^(?:right now|this week|coming up|open)$", "i")]);
            Some(Intent::new("hackathon.discover", obj! { "tag" => if tag.is_empty() { None } else { Some(tag) } }))
        }),
        r(js_re!(r"^(?:i'?m (?:into|interested in)|my interests are|rank (?:hackathons )?by)\s+(.+)", "i"), |_, m, _| {
            Some(Intent::new("hackathon.set_interests", obj! { "tags" => js_re!(r"\s*(?:,|\band\b)\s*").split(m.str(1)) }))
        }),
        r(js_re!(r"^(?:i'?m (?:entering|doing|joining|in)|track|i registered for|add)\s+(?:the )?(.+?)(?:\s+hackathon)?(?:\s+(?:due|deadline|closes|ends)\s+(.+))?$", "i"), |_, m, _| {
            Some(Intent::new("hackathon.track", obj! { "title" => m.s(1), "deadline" => m.s(2) }))
        }),
        r(js_re!(r"^(?:i )?(?:submitted|shipped|won|lost|withdrew from|got paid for|registered for|started building)\s+(?:my |the )?(.+)", "i"), |t, m, _| {
            let s = js_re!(r"^(?:i )?(submitted|shipped|won|lost|withdrew|got paid|registered|started building)", "i").exec(t)?.str(1).to_lowercase();
            let status = match s.as_str() {
                "shipped" => "submitted".to_string(),
                "withdrew" => "withdrawn".to_string(),
                "registered" => "registered".to_string(),
                "started building" => "building".to_string(),
                _ => s.clone(),
            };
            if s == "got paid" {
                return Some(Intent::new("hackathon.update", obj! { "match" => m.s(1), "payout_received" => "today" }));
            }
            Some(Intent::new("hackathon.update", obj! { "match" => js_re!(r"\s+hackathon$", "i").replace(m.str(1), ""), "status" => status }))
        }),
        r(js_re!(r"^(.+?)\s+status\s+(interested|registered|building|submitted|won|lost|withdrawn)$", "i"), |_, m, _| {
            Some(Intent::new("hackathon.update", obj! { "match" => m.s(1), "status" => m.str(2).to_lowercase() }))
        }),
        r(js_re!(r"^(?:my )?(?:ledger|hackathon (?:entries|list|status)|what have i entered|win rate)", "i"), |_, _, _| Some(Intent::bare("hackathon.ledger"))),

        // ---- prices / portfolio ----
        r(js_re!(r"^(?:what'?s|how much is|price of|check)\s+(?:the )?(?:price of )?(.+?)(?:\s+(?:right )?now|\s+today|\s+at)?$", "i"), |_, m, _| {
            let coins = coin_all().match_strings(m.str(1));
            if coins.is_empty() { None } else { Some(Intent::new("price.check", obj! { "coins" => coins })) }
        }),
        r(js_re!(r"^(?:let me know|tell me|alert me|ping me|notify me)\s+(?:when|if|once)\s+(\w+)\s+(?:goes |gets |is |drops |rises |climbs )?(above|below|over|under|past|hits)\s+\$?([\d,.]+)(k)?", "i"), |_, m, _| {
            let op = if js_re!(r"above|over|past|hits", "i").test(m.str(2)) { "above" } else { "below" };
            let target = n(&no_commas(m.str(3))) * if truthy_s(m.get(4)) { 1000.0 } else { 1.0 };
            Some(Intent::new("price.alert", obj! { "coin" => m.s(1), "op" => op, "target" => target }))
        }),
        r(js_re!(r"^(?:let me know|tell me|alert me)\s+(?:when|if)\s+(\w+)\s+(?:moves|swings|changes)\s+(?:by )?(\d+)\s*%(?:\s+(?:in|within)\s+(\d+)\s*h)?", "i"), |_, m, _| {
            Some(Intent::new(
                "price.alert",
                obj! { "coin" => m.s(1), "op" => "move", "target" => n(m.str(2)), "pct_window" => if truthy_s(m.get(3)) { n(m.str(3)) } else { 24.0 } },
            ))
        }),
        r(js_re!(r"^(?:watch|track|add)\s+(?:my |this )?(?:wallet|address)\s+(\S{20,})\s+on\s+(\w+)(?:\s+(?:as|called|labelled)\s+(.+))?", "i"), |_, m, _| {
            Some(Intent::new("wallet.add", obj! { "address" => m.s(1), "chain" => m.str(2).to_lowercase(), "label" => m.s(3) }))
        }),
        r(js_re!(r"^(?:my )?(?:portfolio|balances?|holdings|net worth|what do i hold)", "i"), |_, _, _| Some(Intent::bare("portfolio"))),

        // ---- jobs / launches / scout / bills / trading ----
        r(js_re!(r"^(?:watch|follow|track)\s+(?:jobs? (?:at|on|from)\s+)?(greenhouse|lever|ashby|remoteok|remotive)(?:\s+(\S+))?(?:\s+(?:for|matching)\s+(.+))?", "i"), |_, m, _| {
            Some(Intent::new(
                "jobs.watch",
                obj! { "ats" => m.str(1).to_lowercase(), "slug" => m.s(2), "keywords" => m.get(3).map(|k| js_re!(r"\s*,\s*").split(k)) },
            ))
        }),
        r(js_re!(r"^(?:(?:any|new|show|find|me|open|the)\s+)*jobs?(?:\s+(?:for me|today|this week))?$", "i"), |_, _, _| Some(Intent::bare("jobs.list"))),
        r(js_re!(r"^(?:what'?s |any |show |new )?(?:launch(?:es|ing)|just launched|new (?:repos|tools|tokens))(?:\s+on\s+(showhn|github|dexboost|hn|dex))?", "i"), |_, m, _| {
            let lower = m.get(1).map(str::to_lowercase);
            let source = match lower.as_deref() {
                Some("hn") => Some("showhn".to_string()),
                Some("dex") => Some("dexboost".to_string()),
                _ => lower,
            };
            Some(Intent::new("launch.discover", obj! { "source" => source }))
        }),
        r(js_re!(r"^(?:contact|how do i reach|find (?:the )?contact for)\s+@?([\w-]+)$", "i"), |_, m, _| {
            Some(Intent::new("launch.contact", obj! { "github_login" => m.s(1) }))
        }),
        r(js_re!(r"^(?:scout|find|look for|who'?s building|who is building|search for|discover)\s+(?:me )?(?:new |upcoming |early )?(?:projects?|startups?|teams?|protocols?|founders?|people)?\s*(?:in|on|around|doing|working on)?\s*(.+?)(?:\s+(?:for|to|so i can|because i want to)\s+(.+))?$", "i"), |_, m, _| {
            if !truthy_s(m.get(1)) {
                return None;
            }
            Some(Intent::new(
                "scout.find",
                obj! { "niche" => js_re!(r"^(?:the )?(?:space|niche|area)\s+", "i").replace(m.str(1), ""), "objective" => m.s(2) },
            ))
        }),
        r(js_re!(r"^(?:keep (?:scouting|watching|an eye on)|watch (?:the )?(?:niche|space))\s+(.+?)(?:\s+(?:for|to)\s+(.+))?$", "i"), |_, m, _| {
            Some(Intent::new("scout.watch", obj! { "niche" => m.s(1), "objective" => m.s(2) }))
        }),
        r(js_re!(r"^(?:draft|write)\s+(?:an? )?(?:outreach|message|dm|email|intro)\s+(?:to|for)\s+(.+?)\s*(?:[:—-]|about|asking|saying)\s+(.+)", "i"), |_, m, _| {
            Some(Intent::new("scout.draft_outreach", obj! { "project" => m.s(1), "ask" => m.s(2) }))
        }),
        r(js_re!(r"^(?:which|list|show|find)\s+(?:billers?|providers?)\s+(?:for )?(.+)|^billers?\s+(.+)", "i"), |_, m, _| {
            Some(Intent::new("bill.billers", obj! { "category" => m.s(1).or(m.s(2)) }))
        }),
        r(js_re!(r"^(?:pay|top ?up|buy|recharge|send)\s+(?:₦|ngn)?\s*([\d,]+)\s*(?:naira|ngn)?\s+(?:of )?(?:airtime |data )?(?:to|for|on)\s+(\S+)\s+(?:for|on|to)\s+(\S+)", "i"), |_, m, _| {
            Some(Intent::new("bill.pay", obj! { "amount" => n(&no_commas(m.str(1))), "biller_code" => m.s(2), "customer" => m.s(3) }))
        }),
        r(js_re!(r"^(?:my )?(?:bill|payment|airtime)\s+history|^(?:what|which) bills (?:have i|did i) pa(?:y|id)", "i"), |_, _, _| Some(Intent::bare("bill.history"))),
        r(js_re!(r"^(?:copy|follow|shadow|mirror)\s+(?:wallet |trader )?(\S{20,})\s+on\s+(polymarket|pump ?fun|pumpfun)(?:.*?max\s+([\d.]+)(?:\/| per )?trade)?(?:.*?([\d.]+)(?:\/| per )?day)?", "i"), |_, m, _| {
            Some(Intent::new(
                "trading.follow_wallet",
                obj! {
                    "address" => m.s(1),
                    "venue" => js_re!(r"\s").replace(m.str(2), "").to_lowercase(),
                    "max_per_trade" => m.get(3).map(n).unwrap_or(10.0),
                    "max_per_day" => m.get(4).map(n).unwrap_or(50.0),
                },
            ))
        }),
        r(js_re!(r"^(?:unfollow|stop (?:following|copying|shadowing))\s+(.+)", "i"), |_, m, _| Some(Intent::new("trading.unfollow", obj! { "match" => m.s(1) }))),
        r(js_re!(r"^(?:how (?:are|is) (?:the |my )?(?:copy|shadow|followed)|shadow (?:report|results|performance)|how'?s the copy ?trading)", "i"), |_, _, _| Some(Intent::bare("trading.shadow_report"))),
        // lowest priority: generic 'something with a time' → calendar event
        r(js_re!(r"^(?:schedule|book|set up|put|block|i have|i'?ve got|there'?s)\s+(?:an? |my |the )?(.+)|^(?:meeting|call|dinner|lunch|appointment|interview|date|flight|exam)\b.*", "i"), |t, m, now| {
            let SplitTime { when, rest } = split_time(m.get(1).unwrap_or(t), now);
            let when = when.filter(|w| !w.is_empty())?;
            let title = strip(&rest, &[js_re!(r"^(?:an? |my |the )", "i"), js_re!(r"\s*(?:with|at|in)\s*$", "i")]);
            if title.is_empty() { None } else { Some(Intent::new("calendar.add", obj! { "title" => title, "when" => when })) }
        }),
        // last of all: a few words and a clock time ("standup today at 12:15", "gym 6pm") is an event
        r(js_re!(r"^(?![^]*\?$)(?!(?:what|when|where|who|why|how|is|are|can|could|do|does|should)\b)(.{2,48}?)\s+(?:today|tonight|tomorrow|on \w+|at|by)?\s*(?:at\s+)?\d{1,2}(?::\d{2})?\s*(?:am|pm)?$", "i"), |t, _, now| {
            let SplitTime { when, rest } = split_time(t, now);
            let when = when.filter(|w| !w.is_empty())?;
            if !js_re!(r"\d").test(&when) {
                return None;
            }
            let title = strip(&rest, &[js_re!(r"^(?:an? |my |the )", "i"), js_re!(r"\s+(?:today|tonight|tomorrow|at|on|by)$", "i")]);
            if !title.is_empty() && js_re!(r"\s+").split(&title).len() <= 6 {
                Some(Intent::new("calendar.add", obj! { "title" => title, "when" => when }))
            } else {
                None
            }
        }),
    ]
});

pub fn parse_loose(text: &str, now: DateTime<Utc>) -> Option<Intent> {
    let t = normalise(text);
    if t.is_empty() {
        return None;
    }
    for rule in RULES.iter() {
        let Some(m) = rule.test.exec(&t) else { continue };
        if let Some(i) = (rule.build)(&t, &m, now) {
            return Some(i);
        }
    }
    None
}
