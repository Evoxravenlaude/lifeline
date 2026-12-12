//! Port of `lifeline-ts/src/modules/fun.ts` (309 lines of TypeScript).
//!
//! The fun bits: games, decisions, dice, roasts, hype and the week wrapped.
//! Everything works without a model (small built-in banks); with one, it's fresh every time.

use crate::base::budget::{over_budget, record_usage};
use crate::base::media::parse_json;
use crate::base::plugins::ButtonReply;
use crate::intent::persona::persona_prompt;
use crate::intent::providers::{complete, provider_name, CompleteOpts, Msg};
use crate::intent::rules::parse_by_rules;
use crate::modules::prices::to_locale_string;
use crate::prelude::*;

/// `a[Math.floor(Math.random() * a.length)]`
fn pick<T: Clone>(a: &[T]) -> T {
    crate::js::pick(a)
}

/// `String(v)` for an optional JSON value.
fn js_str(v: Option<&Value>) -> String {
    match v {
        None => "undefined".into(),
        Some(Value::Null) => "null".into(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.as_f64().map(js_num_str).unwrap_or_else(|| n.to_string()),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Array(a)) => a.iter().map(|x| if x.is_null() { String::new() } else { js_str(Some(x)) }).collect::<Vec<_>>().join(","),
        Some(Value::Object(_)) => "[object Object]".into(),
    }
}

/// `Number(v)` for an optional JSON value (`undefined` is NaN, `null` is 0).
fn num_of(v: Option<&Value>) -> f64 {
    match v {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(b)) => f64::from(u8::from(*b)),
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => js_number(s),
        Some(Value::Array(a)) if a.is_empty() => 0.0,
        Some(Value::Array(a)) if a.len() == 1 => num_of(a.first()),
        Some(_) => f64::NAN,
    }
}

/// JS truthiness of an optional value (`undefined` is falsy).
fn ok(v: Option<&Value>) -> bool {
    v.is_some_and(truthy)
}

/// `s.charAt(0).toUpperCase() + s.slice(1, end)`
fn upper_first(s: &str, end: Option<isize>) -> String {
    format!("{}{}", js_slice(s, 0, Some(1)).to_uppercase(), js_slice(s, 1, end))
}

/// A short model call in the user's voice. None when there's no model or it's over budget.
async fn think(db: &Db, user: &User, instruction: &str, json: bool, max: Option<u32>) -> Result<Option<String>> {
    if provider_name().is_none() || over_budget(db, user.id).await? {
        return Ok(None);
    }
    let r = complete(
        CompleteOpts {
            system: format!(
                "You are lifeline, a quick-witted personal assistant for a small circle of friends; your mascot is Pip, a tortoise in brass spectacles. {}\nNo emoji unless the voice uses them. No em dashes.",
                persona_prompt(&user.prefs)
            ),
            messages: vec![Msg::user(instruction)],
            json,
            max_tokens: Some(max.unwrap_or(500)),
            ..Default::default()
        },
        None,
    )
    .await;
    let Some(r) = r else { return Ok(None) };
    if let Err(e) = record_usage(db, user.id, r.usage.input, r.usage.output).await {
        warn!(err = %e, "fun model call failed");
        return Ok(None);
    }
    Ok(if r.text.is_empty() { None } else { Some(r.text) })
}

/* ---------------- games ---------------- */

/// A game as it sits in `prefs.game`: { kind, q, options?, answer?, note?, hint?, at, misses? }.
/// Kept as the JSON object so whatever a model sent survives the round trip exactly as in TypeScript.
type Game = Map<String, Value>;

fn kind_of(g: &Game) -> String {
    g.get("kind").and_then(Value::as_str).unwrap_or_default().to_string()
}

fn options_of(g: &Game) -> Vec<Value> {
    g.get("options").and_then(Value::as_array).cloned().unwrap_or_default()
}

/// `g.options[i]` as text ("undefined" past the end).
fn option_at(g: &Game, i: f64) -> String {
    let opts = options_of(g);
    let v = if i >= 0.0 && i.fract() == 0.0 { opts.get(i as usize) } else { None };
    js_str(v)
}

/// `LETTERS[i]`
fn letter(i: f64) -> String {
    if i >= 0.0 && i.fract() == 0.0 {
        LETTERS.get(i as usize).map(|s| s.to_string()).unwrap_or_else(|| "undefined".into())
    } else {
        "undefined".into()
    }
}

/// A game's short id, carried in its buttons so an old message can't answer a newer game.
pub fn gid(g: &Game) -> String {
    let at = num_of(g.get("at"));
    let r = at % 46656.0;
    if !r.is_finite() {
        return "NaN".into();
    }
    to_base36(r)
}

/// `Number.prototype.toString(36)` for the integers a game id is made of.
fn to_base36(x: f64) -> String {
    const D: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let neg = x < 0.0;
    let mut n = x.abs().trunc() as u64;
    let mut out = Vec::new();
    loop {
        out.push(D[(n % 36) as usize]);
        n /= 36;
        if n == 0 {
            break;
        }
    }
    out.reverse();
    let s = String::from_utf8(out).unwrap_or_default();
    if neg { format!("-{s}") } else { s }
}

const TRIVIA: &[Trivia] = &[
    ("Which planet has the shortest day?", &["Jupiter", "Earth", "Mars", "Venus"], 0, "Jupiter spins once in under ten hours."),
    ("How many hearts does an octopus have?", &["One", "Two", "Three", "Eight"], 2, "Two pump blood to the gills, one to the rest of the body."),
    ("What's the most widely spoken language in Africa by total speakers?", &["Swahili", "Arabic", "Hausa", "Yoruba"], 1, "Arabic, counting North Africa; Swahili is the biggest lingua franca south of the Sahara."),
    ("Which country has the most pyramids?", &["Egypt", "Mexico", "Sudan", "Peru"], 2, "Sudan has around 200 Nubian pyramids, more than Egypt."),
    ("How long can a tortoise live?", &["About 30 years", "About 60 years", "Over 150 years", "About 10 years"], 2, "Some giant tortoises pass 150. Pip plans to."),
    ("What's the hardest natural substance?", &["Quartz", "Diamond", "Titanium", "Graphene"], 1, "Diamond, though lab-made materials push close."),
    ("Which city hosted the first modern Olympics in 1896?", &["Paris", "London", "Athens", "Rome"], 2, "Athens, fittingly."),
    ("What colour is a polar bear's skin?", &["White", "Pink", "Black", "Grey"], 2, "Black skin, see-through fur."),
    ("Which is the longest river in the world by most measures?", &["Amazon", "Nile", "Yangtze", "Congo"], 1, "The Nile, by the usual measure, though the Amazon has its fans."),
    ("How many bones are in the adult human body?", &["186", "206", "226", "256"], 1, "206. Babies start with closer to 300."),
];
const WYR: &[(&str, &str, &str, &str)] = &[
    ("have a personal chef", "a personal driver", "Fed like royalty.", "Never stuck in traffic again."),
    ("always be ten minutes early", "always be five minutes late", "The quiet power of the early.", "Fashionably, consistently late."),
    ("know every language", "play every instrument", "Talk to anyone, anywhere.", "The life of every party."),
    ("live by the beach", "live in the mountains", "Salt air it is.", "Cool air and a view."),
    ("give up music for a year", "give up your phone for a month", "Silence is brave.", "A month of being unreachable. Respect."),
    ("have free flights forever", "free food forever", "The world is yours.", "Never paying for jollof again."),
];
const RIDDLES: &[(&str, &str, &str)] = &[
    ("What has keys but can't open locks?", "a piano", "You play it."),
    ("The more you take, the more you leave behind. What are they?", "footsteps", "Think about walking."),
    ("What gets wetter the more it dries?", "a towel", "You use it after a bath."),
    ("What has a neck but no head?", "a bottle", "You drink from it."),
    ("I'm tall when I'm young and short when I'm old. What am I?", "a candle", "I give light."),
    ("What can travel around the world while staying in a corner?", "a stamp", "Think post."),
];

/// The built-in trivia bank (group chats use it too).
pub fn trivia() -> &'static [Trivia] {
    TRIVIA
}

fn seen_of(user: &User) -> Vec<Value> {
    user.prefs.get("gameSeen").and_then(Value::as_array).cloned().unwrap_or_default()
}

async fn new_game(db: &Db, user: &User, kind: &str, topic: Option<&str>) -> Result<Game> {
    let seen = seen_of(user);
    let avoid = if seen.is_empty() {
        String::new()
    } else {
        let tail = &seen[seen.len().saturating_sub(8)..];
        format!(" Don't repeat any of these: {}.", tail.iter().map(|v| if v.is_null() { String::new() } else { js_str(Some(v)) }).collect::<Vec<_>>().join(" | "))
    };
    let about = match topic.filter(|t| !t.is_empty()) {
        Some(t) => format!(" about {t}"),
        None => String::new(),
    };
    let at = now_ms();
    if kind == "trivia" {
        let topic_text = if about.is_empty() { " on any topic: science, history, Africa, music, sport, film, food, geography".to_string() } else { about.clone() };
        let said = think(db, user, &format!("One fun multiple-choice trivia question{topic_text}. Medium difficulty, surprising answer. JSON: {{\"question\": string, \"options\": [4 short options], \"answer\": index 0-3, \"fact\": one fun line explaining it}}.{avoid}"), true, None).await?;
        let j = parse_json(said.as_deref().unwrap_or(""));
        let answer = j.get("answer").and_then(Value::as_f64);
        if ok(j.get("question"))
            && j.get("options").and_then(Value::as_array).is_some_and(|o| o.len() == 4)
            && answer.is_some_and(|a| a.fract() == 0.0 && (0.0..=3.0).contains(&a))
        {
            let options: Vec<Value> = j["options"].as_array().map(|o| o.iter().map(|x| Value::String(js_str(Some(x)))).collect()).unwrap_or_default();
            let mut g = Game::new();
            g.insert("kind".into(), json!("trivia"));
            g.insert("q".into(), j["question"].clone());
            g.insert("options".into(), Value::Array(options));
            g.insert("answer".into(), num(answer.unwrap_or_default()));
            if let Some(f) = j.get("fact") {
                g.insert("note".into(), f.clone());
            }
            g.insert("at".into(), json!(at));
            return Ok(g);
        }
        let fresh: Vec<Trivia> = TRIVIA.iter().copied().filter(|t| !seen.contains(&Value::String(t.0.to_string()))).collect();
        let (q, options, answer, note) = pick(if fresh.is_empty() { TRIVIA } else { &fresh[..] });
        let mut g = Game::new();
        g.insert("kind".into(), json!("trivia"));
        g.insert("q".into(), json!(q));
        g.insert("options".into(), json!(options));
        g.insert("answer".into(), json!(answer));
        g.insert("note".into(), json!(note));
        g.insert("at".into(), json!(at));
        return Ok(g);
    }
    if kind == "wyr" {
        let said = think(db, user, &format!("One playful \"would you rather\"{about}, two short options that are genuinely hard to choose between. JSON: {{\"a\": string, \"b\": string, \"after_a\": a short witty reaction if they pick a, \"after_b\": the same for b}}.{avoid}"), true, None).await?;
        let j = parse_json(said.as_deref().unwrap_or(""));
        let mut g = Game::new();
        g.insert("kind".into(), json!("wyr"));
        if ok(j.get("a")) && ok(j.get("b")) {
            let after = |k: &str, d: &str| j.get(k).filter(|v| !v.is_null()).cloned().unwrap_or_else(|| json!(d));
            g.insert("q".into(), json!(format!("Would you rather {}, or {}?", js_str(j.get("a")), js_str(j.get("b")))));
            g.insert("options".into(), json!([js_str(j.get("a")), js_str(j.get("b"))]));
            g.insert("note".into(), json!(serde_json::to_string(&json!([after("after_a", "Bold."), after("after_b", "Respect.")])).unwrap_or_default()));
            g.insert("at".into(), json!(at));
            return Ok(g);
        }
        let (a, b, ra, rb) = pick(WYR);
        g.insert("q".into(), json!(format!("Would you rather {a}, or {b}?")));
        g.insert("options".into(), json!([a, b]));
        g.insert("note".into(), json!(serde_json::to_string(&json!([ra, rb])).unwrap_or_default()));
        g.insert("at".into(), json!(at));
        return Ok(g);
    }
    let said = think(db, user, &format!("One clever riddle{about} with a short, fair answer. JSON: {{\"riddle\": string, \"answer\": a few words, \"hint\": one nudge}}.{avoid}"), true, None).await?;
    let j = parse_json(said.as_deref().unwrap_or(""));
    let mut g = Game::new();
    g.insert("kind".into(), json!(kind));
    if ok(j.get("riddle")) && ok(j.get("answer")) {
        g.insert("q".into(), j["riddle"].clone());
        g.insert("answer".into(), json!(js_str(j.get("answer"))));
        if let Some(h) = j.get("hint") {
            g.insert("hint".into(), h.clone());
        }
        g.insert("at".into(), json!(at));
        return Ok(g);
    }
    let (q, answer, hint) = pick(RIDDLES);
    g.insert("q".into(), json!(q));
    g.insert("answer".into(), json!(answer));
    g.insert("hint".into(), json!(hint));
    g.insert("at".into(), json!(at));
    Ok(g)
}

/// Saves the game (or clears it) and the score, and keeps `user.prefs` in step like TypeScript's `Object.assign`.
async fn save_game(db: &Db, user: &mut User, g: Option<&Game>, score: Option<&Map<String, Value>>) -> Result<()> {
    let seen = seen_of(user);
    let mut patch = Map::new();
    patch.insert("game".into(), g.map(|g| Value::Object(g.clone())).unwrap_or(Value::Null));
    if let Some(g) = g {
        let mut all = seen;
        all.push(g.get("q").cloned().unwrap_or(Value::Null));
        let from = all.len().saturating_sub(30);
        patch.insert("gameSeen".into(), Value::Array(all[from..].to_vec()));
    }
    if let Some(s) = score {
        patch.insert("gameScore".into(), Value::Object(s.clone()));
    }
    db.exec("UPDATE users SET prefs = prefs || $2::jsonb WHERE id=$1", params![user.id, P::json(&patch)]).await?;
    for (k, v) in patch {
        user.prefs.insert(k, v);
    }
    Ok(())
}

/// `{ played: 0, right: 0, streak: 0, best: 0, ...user.prefs.gameScore }`
struct Score {
    all: Map<String, Value>,
}

impl Score {
    fn of(user: &User) -> Score {
        let mut all = Map::new();
        for k in ["played", "right", "streak", "best"] {
            all.insert(k.into(), json!(0));
        }
        if let Some(Value::Object(o)) = user.prefs.get("gameScore") {
            for (k, v) in o {
                all.insert(k.clone(), v.clone());
            }
        }
        Score { all }
    }
    fn get(&self, k: &str) -> f64 {
        num_of(self.all.get(k))
    }
    fn set(&mut self, k: &str, v: f64) {
        self.all.insert(k.into(), num(v));
    }
    /// `s.k++`
    fn bump(&mut self, k: &str) {
        let v = self.get(k) + 1.0;
        self.set(k, v);
    }
    /// `s.best = Math.max(s.best, s.streak)`
    fn best_of(&mut self) {
        let (b, s) = (self.get("best"), self.get("streak"));
        self.set("best", if b.is_nan() || s.is_nan() { f64::NAN } else { b.max(s) });
    }
}

const LETTERS: [&str; 4] = ["A", "B", "C", "D"];
const KINDS: [&str; 3] = ["trivia", "wyr", "riddle"];

fn button(label: impl Into<String>, data: impl Into<String>) -> Button {
    Button { label: label.into(), data: data.into() }
}

pub fn game_reply(g: &Game) -> (String, Vec<Button>) {
    let id = gid(g);
    let q = js_str(g.get("q"));
    match kind_of(g).as_str() {
        "trivia" => (
            q,
            options_of(g).iter().enumerate().map(|(i, o)| button(js_slice(&format!("{}. {}", letter(i as f64), js_str(Some(o))), 0, Some(60)), format!("g:t:{id}:{i}"))).collect(),
        ),
        "wyr" => (q, options_of(g).iter().enumerate().map(|(i, o)| button(upper_first(&js_str(Some(o)), Some(58)), format!("g:w:{id}:{i}"))).collect()),
        _ => (format!("{q}\n\nType your answer."), riddle_buttons(g)),
    }
}

fn riddle_buttons(g: &Game) -> Vec<Button> {
    let id = gid(g);
    vec![button("A hint", format!("g:r:{id}:hint")), button("Tell me", format!("g:r:{id}:show"))]
}

fn again(kind: &str) -> Vec<Button> {
    vec![button("Another one", format!("g:new:{kind}")), button("Something else", "g:new:any")]
}

fn reply(text: impl Into<String>, buttons: Option<Vec<Button>>, sticker: Option<&str>) -> ButtonReply {
    ButtonReply { text: text.into(), buttons, sticker: sticker.map(str::to_string), speak: None }
}

fn norm(s: &str) -> String {
    let s = s.to_lowercase();
    let s = js_re!(r"^(?:an?|the)\s+").replace(&s, "");
    let s = js_re!(r"[^\p{L}\p{N} ]", "gu").replace(&s, "");
    let s = js_re!(r"\s+", "g").replace(&s, " ");
    js_trim(&s).to_string()
}

/// The open game in prefs, when there is one (JS truthiness).
fn open_game(user: &User) -> Option<Game> {
    match user.prefs.get("game") {
        Some(Value::Object(o)) => Some(o.clone()),
        _ => None,
    }
}

/// A typed answer to an open riddle or quiz. None when the message isn't one, so it's read as normal.
pub async fn game_answer(db: &Db, user: &User, text: &str) -> Result<Option<ButtonReply>> {
    let mut user = user.clone();
    let Some(g) = open_game(&user) else { return Ok(None) };
    if now_ms() as f64 - num_of(g.get("at")) > 15.0 * 60_000.0 {
        return Ok(None);
    }
    let t = js_trim(text).to_string();
    // Anything that reads as a request is a request: the game steps aside.
    if parse_by_rules(&t).is_some() {
        save_game(db, &mut user, None, None).await?;
        return Ok(None);
    }
    let kind = kind_of(&g);
    if js_re!(r"^(?:stop|quit|end|no|nah|skip|enough|cancel|i give up|give up)[.!]*$", "i").test(&t) {
        save_game(db, &mut user, None, None).await?;
        let a = num_of(g.get("answer"));
        let text = match kind.as_str() {
            "riddle" => format!("Fair. It was {}.", js_str(g.get("answer"))),
            "trivia" => format!("Fair. It was {}, {}.", letter(a), option_at(&g, a)),
            _ => "Fair enough.".to_string(),
        };
        return Ok(Some(reply(text, None, None)));
    }
    if kind == "trivia" {
        let i: i64 = if js_re!(r"^[a-d]$", "i").test(&t) {
            LETTERS.iter().position(|l| *l == t.to_uppercase()).map(|i| i as i64).unwrap_or(-1)
        } else {
            let nt = norm(&t);
            options_of(&g).iter().position(|o| norm(&js_str(Some(o))) == nt && !nt.is_empty()).map(|i| i as i64).unwrap_or(-1)
        };
        if i < 0 {
            return Ok(None);
        }
        return Ok(Some(answer_game(db, &user, &format!("t:{}:{i}", gid(&g))).await?));
    }
    if kind == "riddle" {
        if js_re!(r"\s+").split(&t).len() > 6 || js_re!(r"\?$").test(&t) {
            return Ok(None);
        }
        let answer = js_str(g.get("answer"));
        let guess = norm(&t);
        let want = {
            let w = norm(&answer);
            if w.is_empty() { js_trim(&answer.to_lowercase()).to_string() } else { w }
        };
        let right = !guess.is_empty() && (guess == want || (js_len(&guess) > 2 && want.contains(&guess)) || guess.contains(&want));
        let mut s = Score::of(&user);
        if right {
            s.bump("played");
            s.bump("right");
            s.bump("streak");
            s.best_of();
            save_game(db, &mut user, None, Some(&s.all)).await?;
            let streak = s.get("streak");
            let tail = if streak > 1.0 { format!(" That's {} in a row.", js_num_str(streak)) } else { String::new() };
            return Ok(Some(reply(
                format!("{} It's {answer}.{tail}", pick(&["Yes!", "Got it.", "Sharp.", "Correct."])),
                Some(again("riddle")),
                if streak >= 3.0 { Some("cheers") } else { None },
            )));
        }
        let misses = match g.get("misses") {
            None | Some(Value::Null) => 1.0,
            m => num_of(m) + 1.0,
        };
        if misses >= 3.0 {
            s.bump("played");
            s.set("streak", 0.0);
            save_game(db, &mut user, None, Some(&s.all)).await?;
            return Ok(Some(reply(format!("Three guesses down. It was {answer}."), Some(again("riddle")), None)));
        }
        let mut next = g.clone();
        next.insert("misses".into(), num(misses));
        save_game(db, &mut user, Some(&next), None).await?;
        return Ok(Some(reply(pick(&["Not quite. Another guess?", "Nope, but close-ish. Try again?", "Good guess, wrong answer. Again?"]), Some(riddle_buttons(&g)), None)));
    }
    Ok(None)
}

/// A game button: "t:2", "w:0", "r:hint", "r:show", "new:trivia".
pub async fn answer_game(db: &Db, user: &User, data: &str) -> Result<ButtonReply> {
    let mut user = user.clone();
    let parts: Vec<&str> = data.split(':').collect();
    let k = parts[0];
    if k == "new" {
        let v = parts.get(1).copied();
        let kind = match v {
            Some(v) if v != "any" && KINDS.contains(&v) => v.to_string(),
            _ => pick(&KINDS).to_string(),
        };
        let g = new_game(db, &user, &kind, None).await?;
        save_game(db, &mut user, Some(&g), None).await?;
        let (text, buttons) = game_reply(&g);
        return Ok(reply(text, Some(buttons), None));
    }
    let g = open_game(&user);
    let (id, v) = if parts.len() >= 3 { (Some(parts[1]), parts.get(2).copied()) } else { (None, parts.get(1).copied()) };
    let Some(g) = g.filter(|g| id.is_none_or(|id| id == gid(g))) else {
        let kind = match user.prefs.get("game") {
            Some(Value::Object(o)) => match o.get("kind") {
                None | Some(Value::Null) => "trivia".to_string(),
                k => js_str(k),
            },
            _ => "trivia".to_string(),
        };
        return Ok(reply("That game's finished. Want another?", Some(again(&kind)), None));
    };
    let kind = kind_of(&g);
    let mut s = Score::of(&user);
    // `Number(v)`: undefined is NaN, "" is 0.
    let vn = v.map(js_number).unwrap_or(f64::NAN);
    if k == "t" && kind == "trivia" {
        let i = vn;
        if !(i >= 0.0 && i < options_of(&g).len() as f64) {
            return Ok(reply("That game's moved on. Want another?", Some(again("trivia")), None));
        }
        let a = num_of(g.get("answer"));
        let right = g.get("answer").is_some_and(Value::is_number) && i == a;
        s.bump("played");
        if right {
            s.bump("right");
            s.bump("streak");
            s.best_of();
        } else {
            s.set("streak", 0.0);
        }
        save_game(db, &mut user, None, Some(&s.all)).await?;
        let head = if right {
            pick(&["Correct!", "Yes, that's it.", "Nailed it.", "Right!"]).to_string()
        } else {
            format!("Not this time. It's {}, {}.", letter(a), option_at(&g, a))
        };
        let (st, best) = (s.get("streak"), s.get("best"));
        let streak = if right && st > 1.0 {
            format!(" {} in a row{}.", js_num_str(st), if st >= best && st > 2.0 { ", your best yet" } else { "" })
        } else {
            String::new()
        };
        let note = if ok(g.get("note")) { format!("\n\n{}", js_str(g.get("note"))) } else { String::new() };
        return Ok(reply(
            format!("{head}{streak}{note}\n\nYou're on {} of {}.", js_num_str(s.get("right")), js_num_str(s.get("played"))),
            Some(again("trivia")),
            if right && st >= 3.0 { Some("cheers") } else { None },
        ));
    }
    if k == "w" && kind == "wyr" {
        let opts = options_of(&g);
        let chosen = if vn >= 0.0 && vn.fract() == 0.0 { opts.get(vn as usize).filter(|o| truthy(o)) } else { None };
        let Some(chosen) = chosen else {
            return Ok(reply("That game's moved on. Want another?", Some(again("wyr")), None));
        };
        let note = match g.get("note") {
            None | Some(Value::Null) => "[]".to_string(),
            n => js_str(n),
        };
        let after: Value = serde_json::from_str(&note).unwrap_or_else(|_| json!([]));
        let line = match after.get(vn as usize) {
            None | Some(Value::Null) => "Interesting choice.".to_string(),
            x => js_str(x),
        };
        save_game(db, &mut user, None, None).await?;
        return Ok(reply(format!("{}. {line}", upper_first(&js_str(Some(chosen)), None)), Some(again("wyr")), None));
    }
    if k == "r" && kind == "riddle" {
        if v == Some("hint") {
            let text = if ok(g.get("hint")) { format!("Hint: {}", js_str(g.get("hint"))) } else { "No hints on this one. Have a guess.".to_string() };
            return Ok(reply(text, Some(vec![button("Tell me", format!("g:r:{}:show", gid(&g)))]), None));
        }
        s.bump("played");
        s.set("streak", 0.0);
        save_game(db, &mut user, None, Some(&s.all)).await?;
        return Ok(reply(format!("It's {}.", js_str(g.get("answer"))), Some(again("riddle")), None));
    }
    Ok(reply("That game's moved on. Want another?", Some(again(&kind)), None))
}

/* ---------------- roast, hype and the week wrapped ---------------- */

#[derive(Debug, Clone, PartialEq)]
pub struct Spend {
    pub currency: String,
    pub total: f64,
    pub top: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WeekStats {
    pub messages: f64,
    pub reminders_done: f64,
    pub spend: Vec<Spend>,
    pub sleep_avg: Option<f64>,
    pub steps: Option<f64>,
    pub checkins: f64,
    pub top_habit: Option<String>,
}

pub async fn week_stats(db: &Db, user: &User, now: DateTime<Utc>) -> Result<WeekStats> {
    let zone = user.tz.parse::<Tz>().unwrap_or(Tz::UTC);
    let local = now.with_timezone(&zone).naive_local() - chrono::Duration::days(7);
    let since = zone.from_local_datetime(&local).earliest().map(|d| d.with_timezone(&Utc)).unwrap_or_else(|| now - chrono::Duration::days(7));
    let n = |sql: &'static str| async move {
        let r = db.one(sql, params![user.id, since]).await?;
        Ok::<f64, anyhow::Error>(match r.as_ref().and_then(|r| r.str("n")) {
            Some(s) => js_number(&s),
            None => 0.0,
        })
    };
    let spend = db
        .query(
            "SELECT currency, SUM(amount)::text AS total, (SELECT category FROM spend s2 WHERE s2.user_id=$1 AND s2.spent_at >= $2 AND s2.currency=s.currency GROUP BY category ORDER BY SUM(amount) DESC LIMIT 1) AS top
     FROM spend s WHERE user_id=$1 AND spent_at >= $2 GROUP BY currency ORDER BY SUM(amount) DESC",
            params![user.id, since],
        )
        .await?;
    let sleep = db.one("SELECT AVG(value)::text AS a FROM measures WHERE user_id=$1 AND name='sleep' AND at >= $2", params![user.id, since]).await?;
    let steps = db.one("SELECT SUM(value)::text AS s FROM measures WHERE user_id=$1 AND name='steps' AND at >= $2", params![user.id, since]).await?;
    let habit = db.one("SELECT h.name, count(*)::text AS n FROM habit_checkins c JOIN habits h ON h.id=c.habit_id WHERE h.user_id=$1 AND c.day >= $2::date GROUP BY h.name ORDER BY count(*) DESC LIMIT 1", params![user.id, since]).await?;
    let messages = n("SELECT count(*)::text AS n FROM messages WHERE user_id=$1 AND role='user' AND created_at >= $2").await?;
    let reminders_done = n("SELECT count(*)::text AS n FROM reminders WHERE user_id=$1 AND done AND due_at >= $2").await?;
    let checkins = n("SELECT count(*)::text AS n FROM habit_checkins c JOIN habits h ON h.id=c.habit_id WHERE h.user_id=$1 AND c.day >= $2::date").await?;
    let text_of = |r: &Option<Row>, col: &str| r.as_ref().and_then(|r| r.str(col)).filter(|s| !s.is_empty());
    Ok(WeekStats {
        messages,
        reminders_done,
        spend: spend.iter().map(|r| Spend { currency: r.string("currency"), total: r.str("total").map(|t| js_number(&t)).unwrap_or(0.0), top: r.str("top") }).collect(),
        sleep_avg: text_of(&sleep, "a").map(|a| js_round(js_number(&a) * 10.0) / 10.0),
        steps: text_of(&steps, "s").map(|s| js_round(js_number(&s))),
        checkins,
        top_habit: habit.as_ref().and_then(|h| h.str("name")),
    })
}

/// fun.ts's own `money`: en-GB currency, narrow symbol, whole units.
fn money(amount: f64, currency: &str) -> String {
    crate::base::money::money(amount.round(), currency)
}

/// JS truthiness of a number.
fn yes(x: f64) -> bool {
    x != 0.0 && !x.is_nan()
}

pub fn wrapped_lines(s: &WeekStats) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    if yes(s.messages) {
        lines.push(format!("{} messages to me", js_num_str(s.messages)));
    }
    if yes(s.reminders_done) {
        lines.push(format!("{} reminder{} done", js_num_str(s.reminders_done), if s.reminders_done == 1.0 { "" } else { "s" }));
    }
    for sp in s.spend.iter().take(2) {
        let top = match sp.top.as_deref() {
            Some(t) if !t.is_empty() && t != "other" => format!(", mostly on {t}"),
            _ => String::new(),
        };
        lines.push(format!("{} spent{top}", money(sp.total, &sp.currency)));
    }
    if let Some(a) = s.sleep_avg.filter(|a| yes(*a)) {
        lines.push(format!("{} hours of sleep a night", js_num_str(a)));
    }
    if let Some(st) = s.steps.filter(|st| yes(*st)) {
        lines.push(format!("{} steps", to_locale_string(st)));
    }
    if yes(s.checkins) {
        lines.push(format!(
            "{} habit check-in{}{}",
            js_num_str(s.checkins),
            if s.checkins == 1.0 { "" } else { "s" },
            s.top_habit.as_deref().filter(|h| !h.is_empty()).map(|h| format!(", {h} leading")).unwrap_or_default()
        ));
    }
    lines
}

const BALL: [&str; 12] = ["Without a doubt.", "Yes, and soon.", "Signs point to yes.", "Ask again after you've eaten.", "The shell is cloudy. Try later.", "Don't count on it.", "No. Respectfully.", "It's looking good.", "Unclear, but I like your odds.", "Absolutely not.", "Yes, if you stop overthinking it.", "Only if you ask nicely."];

/// (emoji, sides) for each luck game.
fn dice_of(kind: &str) -> (&'static str, i64) {
    match kind {
        "darts" => ("🎯", 6),
        "basketball" => ("🏀", 5),
        "football" => ("⚽", 5),
        "bowling" => ("🎳", 6),
        "slots" => ("🎰", 64),
        _ => ("🎲", 6),
    }
}

/// (question, choices, index of the right answer, explanation)
pub type Trivia = (&'static str, &'static [&'static str], usize, &'static str);

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    let game_play = Action::new("game.play", 1, r#"Play a quick game: kind is trivia (quiz), wyr (would you rather) or riddle; 'topic' optional (e.g. football, Nollywood, science). Use for 'I'm bored', 'play a game', 'quiz me', 'give me a riddle'."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"kind":{"type":"string","enum":["trivia","wyr","riddle"]},"topic":{"type":"string"}}}"#)
        .run(|args, ctx| async move {
            let kind = args.get("kind").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| pick(&KINDS).to_string());
            let topic = args.get("topic").and_then(Value::as_str).map(str::to_string);
            let mut user = ctx.user.clone();
            let g = new_game(&ctx.db, &user, &kind, topic.as_deref()).await?;
            save_game(&ctx.db, &mut user, Some(&g), None).await?;
            let (text, buttons) = game_reply(&g);
            Ok(ActionResult::reply(text).with_buttons(buttons))
        });

    let decide = Action::new("fun.decide", 1, r#"Decide for the user: pick one of their 'options' (e.g. jollof or fried rice), or flip a coin when there are none. For 'pick for me', 'choose', 'flip a coin', 'heads or tails'."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"options":{"type":"array","items":{"type":"string","minLength":1}}}}"#)
        .run(|args, _ctx| async move {
            let opts: Vec<String> = args
                .get("options")
                .and_then(Value::as_array)
                .map(|a| a.iter().map(|s| js_trim(&js_str(Some(s))).to_string()).filter(|s| !s.is_empty()).collect())
                .unwrap_or_default();
            if opts.len() < 2 {
                return Ok(ActionResult::reply(format!(
                    "{} {}",
                    pick(&["Heads.", "Tails."]),
                    pick(&["The coin has spoken.", "No take-backs.", "Best of three if you must."])
                )));
            }
            let x = pick(&opts);
            Ok(ActionResult::reply(pick(&[
                format!("{x}. Final answer."),
                format!("Go with {x}. Don't overthink it."),
                format!("{x}, obviously."),
                format!("Pip's shell says {x}."),
                format!("{x}. You already knew that."),
            ])))
        });

    let roll = Action::new("fun.roll", 1, r#"Roll a die or play a quick luck game: kind is dice, darts, basketball, football, bowling or slots."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"kind":{"type":"string","enum":["dice","darts","basketball","football","bowling","slots"]}}}"#)
        .run(|args, _ctx| async move {
            let kind = args.get("kind").and_then(Value::as_str).filter(|k| !k.is_empty()).map(str::to_string);
            let (emoji, sides) = dice_of(kind.as_deref().unwrap_or("dice"));
            let n = 1 + (crate::js::math_random() * sides as f64).floor() as i64;
            let text = match kind.as_deref() {
                Some(k) if k != "dice" => format!("Your shot: {n} out of {sides}."),
                _ => format!("You rolled a {n}."),
            };
            let mut r = ActionResult::reply(text);
            r.att.dice = Some(emoji.to_string());
            Ok(r)
        });

    let eight_ball = Action::new("fun.eightball", 1, r#"Answer a yes-or-no question like a magic 8 ball, for fun."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"question":{"type":"string"}}}"#)
        .run(|_args, _ctx| async move { Ok(ActionResult::reply(pick(&BALL))) });

    let wrapped = Action::new("fun.wrapped", 1, r#"The user's week, wrapped: their last seven days in numbers (messages, reminders done, spending, sleep, steps, habits) with a playful line."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .run(|_a, ctx| async move {
            let s = week_stats(&ctx.db, &ctx.user, ctx.now).await?;
            let lines = wrapped_lines(&s);
            if lines.is_empty() {
                return Ok(ActionResult::reply("Your week, wrapped: it's a blank page so far. Tell me what you spend, sleep and get done, and next week's will have numbers in it."));
            }
            let quip = think(&ctx.db, &ctx.user, &format!("Here is someone's week in numbers: {}. Write one short, playful, specific line about it, warm not mean. Output the line only.", lines.join("; ")), false, Some(120))
                .await?
                .map(|q| js_trim(&q).to_string())
                .filter(|q| !q.is_empty());
            Ok(ActionResult::reply(format!(
                "**Your week, wrapped**\n{}{}",
                lines.iter().map(|l| format!("- {l}")).collect::<Vec<_>>().join("\n"),
                quip.map(|q| format!("\n\n{q}")).unwrap_or_default()
            ))
            .with_sticker("cheers"))
        });

    let roast = Action::new("fun.roast", 1, r#"Roast the user affectionately, using their real week (spending, sleep, reminders, habits) or something they name. Only when they ask to be roasted."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"about":{"type":"string"}}}"#)
        .run(|args, ctx| async move {
            let lines = wrapped_lines(&week_stats(&ctx.db, &ctx.user, ctx.now).await?);
            let who = match ctx.user.name.as_deref() {
                Some(n) => n.split(' ').next().unwrap_or_default().to_string(),
                None => "the user".to_string(),
            };
            let about = args.get("about").and_then(Value::as_str).filter(|a| !a.is_empty()).map(|a| format!(" Roast this: {a}.")).unwrap_or_default();
            let week = if lines.is_empty() { "they've told me almost nothing, which is its own roast".to_string() } else { lines.join("; ") };
            let t = think(&ctx.db, &ctx.user, &format!("Roast me, {who}, like a funny friend would: sharp, specific, affectionate, never cruel about looks, body or anything they can't change. Three to five short lines.{about} My week: {week}."), false, Some(300)).await?;
            if let Some(t) = t {
                return Ok(ActionResult::reply(js_trim(&t).to_string()));
            }
            let sp = lines.iter().find(|l| l.contains("spent"));
            Ok(ActionResult::reply(match sp {
                Some(sp) => format!("{sp}. Bold strategy. Let's see if it pays off."),
                None => "You asked a tortoise to roast you. That's the roast.".to_string(),
            }))
        });

    let hype = Action::new("fun.hype", 1, r#"Hype the user up before something (an exam, a pitch, a date, the gym): an energetic pep talk, sent as a voice note too."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"about":{"type":"string"}}}"#)
        .run(|args, ctx| async move {
            let about = args.get("about").and_then(Value::as_str).map(str::to_string);
            let for_what = about.as_deref().filter(|a| !a.is_empty()).map(|a| format!(" for {a}")).unwrap_or_default();
            let t = think(&ctx.db, &ctx.user, &format!("Hype me up{for_what}. Three or four punchy lines, specific, like a best friend in my corner. Spoken out loud, so no lists or symbols."), false, Some(220)).await?;
            let text = t.map(|t| js_trim(&t).to_string()).filter(|t| !t.is_empty()).unwrap_or_else(|| {
                format!("You've done harder things than {}. Walk in like you belong there, because you do. Go.", about.as_deref().unwrap_or("this"))
            });
            Ok(ActionResult::reply(text).with_speak(Speak::Yes(true)))
        });

    crate::policy::registry::register(vec![game_play, decide, roll, eight_ball, wrapped, roast, hype]);
}
