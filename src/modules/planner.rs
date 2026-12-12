//! Port of `lifeline-ts/src/modules/planner.ts` (221 lines of TypeScript).
//!
//! Plan a trip properly: a few anchors first (when, from where, what kind of trip), then real research (visas for the
//! person's passport, getting there, where to stay, what to do, food), written up as a page they can open and share,
//! with a short reply that leads with the one thing that sets the clock (usually the visa).
//! Every fact comes from a live web search; the model only arranges what was found and says when something is unsure.
//! Without a model or search it says so and starts a simple trip with a packing list instead.

use crate::base::budget::{over_budget, record_usage};
use crate::base::geo::find_city;
use crate::base::media::{allow, draw, parse_json, search};
use crate::base::plugins::{add_capability, add_cues, add_examples, add_rules, add_schema, Card};
use crate::base::time::parse_when;
use crate::base::ways::web_address;
use crate::intent::providers::{complete, provider_name, CompleteOpts, Msg};
use crate::js::translate_js_regex;
use crate::policy::engine::propose;
use crate::prelude::*;
use base64::Engine as _;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StayArea { pub area: String, pub why: String }
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanDay { pub title: String, pub items: Vec<String> }
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanSource { pub title: String, pub url: String }
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TripPlan {
    pub title: String, pub destination: String, pub when: String, pub from: Option<String>, pub style: Option<String>,
    pub clock: String, pub summary: String, pub visa: String, pub getting_there: String, pub budget: String,
    pub stay: Vec<StayArea>, pub days: Vec<PlanDay>, pub food: Vec<String>, pub tips: Vec<String>, pub packing: Vec<String>,
    pub questions: Vec<String>, pub sources: Vec<PlanSource>, pub passport: Option<String>, pub made: String,
}

/// Where the plan pages are served: the server's own address (it renders them), else the website.
/// Plans live on the website's own address (it forwards /plan to the server), so links never show the server's host.
pub fn plan_base() -> String {
    let w = web_address();
    let b = if !w.is_empty() { w } else { config().public_url.clone() };
    js_re!(r"\/$").replace(&b, "")
}
pub fn plan_url(id: &str) -> String {
    format!("{}/plan/{id}", plan_base())
}

/// `s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")`
fn escape_re(s: &str) -> String {
    js_re!(r"[.*+?^${}()|[\]\\]", "g").replace(s, "\\$&")
}

/// `s.replace(new RegExp(source, flags), rep)` for a source built at run time (first match only, no `$` patterns
/// in `rep`). Compiled through the same JS→Rust translation `js_re!` uses.
fn replace_dynamic(s: &str, source: &str, flags: &str, rep: &str) -> String {
    let Ok(re) = fancy_regex::Regex::new(&translate_js_regex(source, flags)) else { return s.to_string() };
    match re.find(s) {
        Ok(Some(m)) => format!("{}{rep}{}", &s[..m.start()], &s[m.end()..]),
        _ => s.to_string(),
    }
}

/// "February 2027, from Abuja. Hikes and food" → the anchors (keys `when`, `from`, `style`, each only when found).
pub fn read_anchors(text: &str) -> Map<String, Value> {
    let t = js_re!(r"\s+", "g").replace(js_trim(text), " ");
    let from = js_re!(r"\b(?:from|leaving from|flying from|out of)\s+([A-Za-zÀ-ÿ' .-]{2,40}?)(?=[,.;]|\s+(?:in|on|around|for|and|with)\b|$)", "i")
        .exec(&t)
        .and_then(|m| m.s(1))
        .map(|f| js_trim(&f).to_string());
    let when = js_re!(r"\b((?:early |mid |late |mid-|end of |start of )?(?:jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*(?:\s+\d{4})?|\d{1,2}(?:st|nd|rd|th)?\s+(?:of\s+)?(?:jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*(?:\s+\d{4})?(?:\s+(?:to|until|-)\s+\d{1,2}(?:st|nd|rd|th)?(?:\s+(?:jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*)?(?:\s+\d{4})?)?|next (?:week|month|year|summer|winter|spring|autumn)|this (?:summer|winter|spring|autumn|weekend)|christmas|easter|new year)", "i")
        .exec(&t)
        .and_then(|m| m.s(1));
    let from = from.filter(|f| !f.is_empty());
    let when = when.filter(|w| !w.is_empty());
    let mut rest = t.clone();
    if let Some(f) = &from {
        rest = replace_dynamic(&rest, &format!("\\b(?:from|leaving from|flying from|out of)\\s+{}", escape_re(f)), "i", " ");
    }
    if let Some(w) = &when {
        rest = replace_dynamic(&rest, &escape_re(w), "i", " ");
    }
    let rest = js_re!(r"^[\s,.;-]+|[\s,.;-]+$", "g").replace(&rest, "");
    let rest = js_re!(r"\s*[,.;]\s*", "g").replace(&rest, ", ");
    let rest = js_re!(r"^(?:and|,)\s*", "i").replace(&rest, "");
    let rest = js_trim(&rest).to_string();
    obj! {
        "when" => when,
        "from" => from,
        "style" => if js_len(&rest) >= 3 { Some(js_slice(&rest, 0, Some(120))) } else { None },
    }
}

async fn say(ctx: &Ctx, step: &str) {
    ctx.progress(step).await;
}
/// A line said along the way ("On it.", "Your plan is built."), as its own message where the channel can.
async fn note(ctx: &Ctx, text: &str) {
    ctx.note(text).await;
}

/// Places so small a long trip isn't needed.
fn tiny() -> &'static JsRegex {
    js_re!(r"^(?:liechtenstein|monaco|san marino|vatican(?: city)?|andorra|malta|luxembourg|singapore|bahrain|gibraltar|zanzibar)$", "i")
}

struct Found {
    answer: String,
    sources: Vec<PlanSource>,
}

async fn research(ctx: &Ctx, q: &str) -> Option<Found> {
    let r = search(q, &ctx.user.tz).await?;
    Some(Found {
        answer: r.answer,
        sources: r.sources.iter().take(4).map(|s| PlanSource { title: js_slice(s.title.as_deref().unwrap_or(&s.uri), 0, Some(90)), url: s.uri.clone() }).collect(),
    })
}

/// `s.replace(/\b\w/g, (c) => c.toUpperCase())`
fn title_case(s: &str) -> String {
    js_re!(r"\b\w", "g").replace_with(s, |m| m.full().to_uppercase())
}

/// `String(v)` for a JSON value.
fn js_str(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::String(s) => s.clone(),
        Value::Number(n) => n.as_f64().map(js_num_str).unwrap_or_else(|| n.to_string()),
        Value::Bool(b) => b.to_string(),
        Value::Array(a) => a.iter().map(|x| if x.is_null() { String::new() } else { js_str(x) }).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".into(),
    }
}

/// `String(x ?? "")` for a field of an object (reading a field of null/undefined throws, as in JS).
fn field_str(x: &Value, k: &str) -> Result<String> {
    if x.is_null() {
        bail!("Cannot read properties of null (reading '{k}')");
    }
    Ok(match x.get(k) {
        None | Some(Value::Null) => String::new(),
        Some(v) => js_str(v),
    })
}

/// `arr(x, n)`: the first n items when x is an array, else none.
fn arr(x: Option<&Value>, n: usize) -> Vec<Value> {
    match x {
        Some(Value::Array(a)) => a.iter().take(n).cloned().collect(),
        _ => vec![],
    }
}

fn home_city(ctx: &Ctx) -> Option<String> {
    match ctx.user.prefs.get("city") {
        Some(Value::String(c)) => Some(c.clone()),
        _ => None,
    }
}

/// `randomBytes(12).toString("base64url")`
fn plan_id() -> String {
    let b: [u8; 12] = rand::random();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

/// "itinerary for tomorrow", "a visit to my parents", "my meal plan": a day, people at home or another kind of plan.
fn place(s: &str) -> bool {
    !js_re!(r"^(?:my|our|his|her|their|the (?:meeting|party|office|kids|family|wedding|day|week|weekend|event|conference)|tomorrow|today|tonight|next (?:week|month)|the week|work|school|class|meal|diet|workout|phone|data|payment|savings|study|business|lesson|training|insurance|pension|health|mobile|cell|budget|project|marketing|content)\b", "i").test(js_trim(s))
}

fn tz_of(tz: &str) -> Tz {
    tz.parse::<Tz>().unwrap_or(Tz::UTC)
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    add_schema("CREATE TABLE IF NOT EXISTS plans (id TEXT PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), kind TEXT NOT NULL DEFAULT 'trip', title TEXT NOT NULL, data JSONB NOT NULL, hero BYTEA, hero_mime TEXT, created_at TIMESTAMPTZ DEFAULT now(), deleted BOOLEAN NOT NULL DEFAULT false)");

    let plan = Action::new("trip.plan", 1, r#"Research and write up a full trip plan (visa for their passport, getting there, where to stay, a day-by-day, food, tips) as a page they can open, for when someone says 'help me plan a trip to X' or 'plan my trip to X'. Asks for when and where they're travelling from first. For simply recording a trip with dates, use trip.create instead."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"destination":{"type":"string","minLength":2,"maxLength":60},"when":{"type":"string","maxLength":60},"from":{"type":"string","maxLength":60},"style":{"type":"string","maxLength":120}},"required":["destination"]}"#)
        .needs(|args, ctx| async move {
            let home = home_city(&ctx);
            let has = |k: &str| args.get(k).and_then(Value::as_str).is_some_and(|s| !s.is_empty());
            if has("when") && (has("from") || home.as_deref().is_some_and(|h| !h.is_empty())) {
                return Ok(None);
            }
            let destination = args["destination"].as_str().unwrap_or_default();
            let d = title_case(destination);
            let tiny = if tiny().test(destination) { format!(" {d} is small, so even two or three days covers it nicely.") } else { String::new() };
            let question = match home.filter(|h| !h.is_empty()) {
                Some(home) => format!("Happy to plan it!{tiny}\n\nA couple of anchors so I build the right trip: when are you thinking, and is it more hikes and sights, or food and slow days? I'll plan it from {home}; say if you're leaving from somewhere else."),
                None => format!("Happy to plan it!{tiny}\n\nA couple of anchors so I build the right trip: when are you thinking, and where are you travelling from? And is it more hikes and sights, or food and slow days?"),
            };
            Ok(Some(Ask::new("anchors", question)))
        })
        .fill(|need, answer, _args, _ctx| {
            if need != "anchors" {
                return None;
            }
            let a = read_anchors(answer);
            if a.contains_key("when") || a.contains_key("from") { Some(a) } else { None }
        })
        .run(|args, ctx| async move {
            let destination = args["destination"].as_str().unwrap_or_default().to_string();
            let a_when = args.get("when").and_then(Value::as_str).map(str::to_string);
            let a_from = args.get("from").and_then(Value::as_str).map(str::to_string);
            let a_style = args.get("style").and_then(Value::as_str).map(str::to_string);
            let when_set = a_when.as_deref().is_some_and(|w| !w.is_empty());
            let style_set = a_style.as_deref().is_some_and(|s| !s.is_empty());
            let dest = title_case(js_trim(&destination));
            if provider_name().is_none() || over_budget(&ctx.db, ctx.user.id).await? {
                return Ok(ActionResult::reply(format!(
                    "I can't research a full plan right now (that needs the model and web search). Say \"I'm going to {dest}{}\" and I'll start the trip with a packing list and reminders.",
                    if when_set { format!(" {}", a_when.as_deref().unwrap_or_default()) } else { String::new() }
                )));
            }
            let from_city = a_from.clone().or_else(|| home_city(&ctx));
            let home = match from_city.as_deref().filter(|c| !c.is_empty()) {
                Some(c) => find_city(c).await,
                None => None,
            };
            let passport = match ctx.user.prefs.get("passport") {
                Some(Value::String(p)) => Some(p.clone()),
                _ => None,
            }
            .or_else(|| home.as_ref().and_then(|h| h.country_name.clone()));
            let when = a_when.clone().unwrap_or_else(|| "soon".into());
            let tz = ctx.user.tz.clone();
            // Say what's about to happen, the way a person would, before going quiet to work.
            let day = match &a_when {
                Some(w) if !w.is_empty() && js_re!(r"\d").test(w) => parse_when(w, &tz, ctx.now),
                _ => None,
            };
            let when_say = match (day, &a_when) {
                (Some(d), _) => format!(" from {}", d.with_timezone(&tz_of(&tz)).format("%-d %B")),
                (None, Some(w)) if !w.is_empty() => format!(" in {}", js_re!(r"^\w").replace_with(w, |m| m.full().to_uppercase())),
                _ => String::new(),
            };
            let from_set = from_city.as_deref().is_some_and(|c| !c.is_empty());
            let from_say = if from_set { format!(", from {}", from_city.as_deref().unwrap_or_default()) } else { String::new() };
            let style_say = if style_set { format!(", {}", a_style.as_deref().unwrap_or_default().to_lowercase()) } else { String::new() };
            let passport_set = passport.as_deref().is_some_and(|p| !p.is_empty());
            let lead = if passport_set { format!("Visa rules for {} passport holders come first, since they set the clock, then", passport.as_deref().unwrap_or_default()) } else { "First".to_string() };
            note(&ctx, &format!("On it. {dest}{when_say}{from_say}{style_say}. {lead} how to get there, where to stay and what to eat.")).await;
            say(&ctx, &if passport_set { format!("Visa rules for {} passports", passport.as_deref().unwrap_or_default()) } else { "Visa rules".to_string() }).await;
            let home_country = home.as_ref().and_then(|h| h.country_name.clone()).filter(|c| !c.is_empty());
            let visa = research(
                &ctx,
                &format!(
                    "Visa requirements for {} passport holders visiting {dest} in {when}{}: which visa, where to apply, how long it takes, documents.",
                    passport.as_deref().unwrap_or("travellers"),
                    home_country.as_ref().map(|c| format!(", applying from {c}")).unwrap_or_default()
                ),
            )
            .await;
            say(&ctx, &format!("Getting there{}", if from_set { format!(" from {}", from_city.as_deref().unwrap_or_default()) } else { String::new() })).await;
            let route = research(
                &ctx,
                &format!(
                    "How to travel to {dest}{} in {when}: usual routes, connections, nearest airport, typical journey time and rough fares.",
                    if from_set { format!(" from {}", from_city.as_deref().unwrap_or_default()) } else { String::new() }
                ),
            )
            .await;
            say(&ctx, "Where to stay, what to do, where to eat").await;
            let things = research(
                &ctx,
                &format!(
                    "{dest} in {when}{}: best areas or towns to stay, specific hotels by name, top things to do (with what's open or good that season), notable restaurants including any Michelin-starred ones, local food to try, weather.",
                    if style_set { format!(" for someone who wants {}", a_style.as_deref().unwrap_or_default()) } else { String::new() }
                ),
            )
            .await;
            if visa.is_none() && route.is_none() && things.is_none() {
                return Ok(ActionResult::reply(format!("I couldn't reach web search just now, so I won't guess at a plan. Try again in a few minutes, or say \"I'm going to {dest}\" to start a simple trip.")));
            }
            say(&ctx, "Writing it up").await;
            let facts = [
                visa.as_ref().map(|v| format!("VISA:\n{}", v.answer)),
                route.as_ref().map(|v| format!("GETTING THERE:\n{}", v.answer)),
                things.as_ref().map(|v| format!("STAY, DO, EAT:\n{}", v.answer)),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("\n\n");
            let r = complete(
                CompleteOpts {
                    system: "You turn research notes into a trip plan and talk like a well-travelled friend: warm, direct, specific, first person ('I'd base you in...'). Use only facts in the notes; when they're unsure or silent, say so briefly rather than inventing (no made-up prices, opening hours or names). No emoji, no em dashes. Output JSON only.".into(),
                    messages: vec![Msg::user(format!(
                        "Trip: {dest}, {when}{}{}. Passport: {}.\n\nNotes:\n{facts}\n\nJSON with keys: title (short), clock (one sentence: the single thing to start first and why, e.g. \"as a Nigerian passport holder you need a Schengen visa, filed at the Swiss Embassy in Abuja, so that starts before any flight money moves\"), summary (2 to 3 sentences in your own voice: where you'd base them and why, the one big dinner, the one activity that suits the season), visa (2 to 4 sentences), gettingThere (2 to 4 sentences), budget (1 to 2 sentences, only what the notes support), stay (up to 3 {{area, why}}), days (2 to 5 {{title, items: 2 to 4 short strings}}), food (up to 5), tips (up to 5), packing (up to 8 short items for that place and season), questions (2 short questions that would shape the next pass, e.g. when the next trip should follow or who's coming).",
                        if from_set { format!(", from {}", from_city.as_deref().unwrap_or_default()) } else { String::new() },
                        if style_set { format!(", style: {}", a_style.as_deref().unwrap_or_default()) } else { String::new() },
                        passport.as_deref().unwrap_or("unknown")
                    ))],
                    json: true,
                    max_tokens: Some(1800),
                    ..Default::default()
                },
                None,
            )
            .await;
            let Some(r) = r else {
                return Ok(ActionResult::reply("I did the research but couldn't write it up just now. Try again in a minute?"));
            };
            record_usage(&ctx.db, ctx.user.id, r.usage.input, r.usage.output).await?;
            let j = parse_json(&r.text);
            if !j.get("clock").is_some_and(truthy) || !j.get("days").is_some_and(Value::is_array) {
                return Ok(ActionResult::reply("I did the research but the write-up came out garbled. Try again in a minute?"));
            }
            let strs = |x: Option<&Value>, n: usize| arr(x, n).iter().map(js_str).collect::<Vec<_>>();
            let jf = |k: &str| j.get(k).filter(|v| !v.is_null()).map(js_str);
            let mut stay = Vec::new();
            for x in arr(j.get("stay"), 3) {
                stay.push(StayArea { area: field_str(&x, "area")?, why: field_str(&x, "why")? });
            }
            let mut days = Vec::new();
            for d in arr(j.get("days"), 6) {
                let title = field_str(&d, "title")?;
                days.push(PlanDay { title, items: strs(d.get("items"), 5) });
            }
            let mut sources: Vec<PlanSource> = Vec::new();
            for s in [&visa, &route, &things].into_iter().flatten().flat_map(|f| f.sources.iter()) {
                if js_re!(r"^https?:\/\/").test(&s.url) && !sources.iter().any(|y| y.url == s.url) {
                    sources.push(s.clone());
                }
            }
            sources.truncate(10);
            let p = TripPlan {
                title: js_slice(&jf("title").unwrap_or_else(|| dest.clone()), 0, Some(80)),
                destination: dest.clone(),
                when: when.clone(),
                from: from_city.clone(),
                style: a_style.clone(),
                clock: js_str(&j["clock"]),
                summary: jf("summary").unwrap_or_default(),
                visa: jf("visa").unwrap_or_default(),
                getting_there: jf("gettingThere").unwrap_or_default(),
                budget: jf("budget").unwrap_or_default(),
                stay,
                days,
                food: strs(j.get("food"), 6),
                tips: strs(j.get("tips"), 6),
                packing: strs(j.get("packing"), 10),
                questions: strs(j.get("questions"), 2),
                sources,
                passport: passport.clone(),
                made: iso(&ctx.now),
            };
            note(&ctx, &format!("Your {dest} plan is built. Publishing the full itinerary now.")).await;
            let mut hero = None;
            if allow("image", ctx.user.id) {
                say(&ctx, "A picture for the top").await;
                let month = js_re!(r"(?:jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*", "i").exec(&when).map(|m| m.full().to_string()).unwrap_or_default();
                hero = draw(&format!("A calm, wide landscape photograph of {dest}{}, soft natural light, no people in focus, no text", if month.is_empty() { String::new() } else { format!(" in {month}") })).await;
            }
            let id = plan_id();
            ctx.db
                .exec(
                    "INSERT INTO plans (id, user_id, kind, title, data, hero, hero_mime) VALUES ($1,$2,'trip',$3,$4,$5,$6)",
                    params![id.clone(), ctx.user.id, p.title.clone(), P::json(&p), hero.as_ref().map(|h| format!("\\x{}", hex::encode(&h.data))), hero.as_ref().map(|h| h.mime.clone())],
                )
                .await?;
            // Keep it among their trips too (with a date when there is one), so packing and reminders come for free.
            let start = match &a_when {
                Some(w) if !w.is_empty() => parse_when(w, &tz, ctx.now),
                _ => None,
            };
            let existing = ctx.db.one("SELECT 1 FROM trips WHERE user_id=$1 AND lower(destination)=lower($2) AND (starts_on IS NULL OR starts_on >= $3::date)", params![ctx.user.id, dest.clone(), ctx.now]).await?;
            let mut kept = false;
            if existing.is_none() && start.is_some() {
                let mut c2 = ctx.clone();
                c2.source_message = Some(format!("[plan {id}]"));
                c2.skip_ask = true;
                let start_arg = a_when.clone().map(Value::String).unwrap_or(Value::Null);
                if propose(&c2, "trip.create", json!({ "destination": dest, "start": start_arg })).await.is_ok() {
                    kept = true;
                }
            }
            let url = plan_url(&id);
            let fix_q = |s: &str| js_re!(r"\?*$").replace(s, "?");
            let q = if p.questions.len() == 2 {
                let q1 = &p.questions[1];
                format!("Two things to shape the next pass: {} And {}{}", fix_q(&p.questions[0]), js_slice(q1, 0, Some(1)).to_lowercase(), fix_q(&js_slice(q1, 1, None)))
            } else {
                p.questions.first().cloned().unwrap_or_default()
            };
            let clock_end = if js_re!(r"[.!?]$").test(&p.clock) { "" } else { "." };
            let mut lines = vec![
                format!("Your {dest} plan is ready: {url}"),
                String::new(),
                format!(
                    "The one thing that sets the clock: {}{}{clock_end}{}",
                    js_slice(&p.clock, 0, Some(1)).to_lowercase(),
                    js_slice(&p.clock, 1, None),
                    if p.summary.is_empty() { String::new() } else { format!(" {}", p.summary) }
                ),
            ];
            if !q.is_empty() {
                lines.push(String::new());
                lines.push(q);
            }
            if kept {
                lines.push(String::new());
                lines.push(format!("I've also added {dest} to your trips, with a packing list and a nudge before you go."));
            }
            lines.push(String::new());
            let pass = p.passport.as_deref().is_some_and(|x| !x.is_empty());
            let frm = p.from.as_deref().is_some_and(|x| !x.is_empty());
            let mentions = if pass || frm {
                let bits: Vec<&str> = [if pass { "your passport" } else { "" }, if frm { "where you're leaving from" } else { "" }].into_iter().filter(|s| !s.is_empty()).collect();
                format!(" (it mentions {})", bits.join(" and "))
            } else {
                String::new()
            };
            lines.push(format!("_Anyone with the link can open it{mentions}; say \"delete my {dest} plan\" to take it down._"));
            let mut buttons = Vec::new();
            if js_re!(r"^https:\/\/").test(&url) {
                buttons.push(Button::new("Open the plan", format!("webapp:{url}")));
            }
            if !kept && existing.is_none() {
                buttons.push(Button::new("Add to my trips", js_slice(&format!("say:I'm going to {dest}{}", if when_set { format!(" {}", a_when.as_deref().unwrap_or_default()) } else { String::new() }), 0, Some(64))));
            }
            let mut res = ActionResult::reply(lines.join("\n")).with_buttons(buttons).with_undo(json!({ "id": id }));
            if let Some(h) = hero {
                res = res.with_image(Image { data: base64::engine::general_purpose::STANDARD.encode(&h.data), mime: h.mime });
            }
            Ok(res)
        })
        .undo(|p, ctx| async move {
            ctx.db.exec("UPDATE plans SET deleted=true WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Plan taken down. The link no longer opens.".to_string())
        });

    let plan_delete = Action::new("plan.delete", 1, r#"Take down a shared plan page (the link stops working). 'match' is the destination or title."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"match":{"type":"string","minLength":2}},"required":["match"]}"#)
        .run(|args, ctx| async move {
            let m = js_trim(args["match"].as_str().unwrap_or_default()).to_string();
            let rows = ctx.db.query("UPDATE plans SET deleted=true WHERE user_id=$1 AND NOT deleted AND (title ILIKE $2 OR data->>'destination' ILIKE $2) RETURNING id, title", params![ctx.user.id, format!("%{m}%")]).await?;
            Ok(ActionResult::reply(if !rows.is_empty() {
                format!("Taken down: {}. The link{} no longer open.", rows.iter().map(|r| r.string("title")).collect::<Vec<_>>().join(", "), if rows.len() > 1 { "s" } else { "" })
            } else {
                format!("I don't have a plan for {m}.")
            }))
        });

    let plan_list = Action::new("plan.list", 1, r#"List the person's plan pages with their links."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .run(|_a, ctx| async move {
            let rows = ctx.db.query("SELECT id, title, created_at FROM plans WHERE user_id=$1 AND NOT deleted ORDER BY created_at DESC LIMIT 8", params![ctx.user.id]).await?;
            if rows.is_empty() {
                return Ok(ActionResult::reply("No plans yet. Say \"help me plan a trip to Lisbon\" and I'll research one."));
            }
            let tz = tz_of(&ctx.user.tz);
            let mut lines = vec!["**Your plans**".to_string()];
            for r in &rows {
                let when = r.time("created_at").map(|d| d.with_timezone(&tz).format("%-d %b").to_string()).unwrap_or_else(|| "Invalid DateTime".into());
                lines.push(format!("- {}, {when}: {}", r.string("title"), plan_url(&r.string("id"))));
            }
            Ok(ActionResult::reply(lines.join("\n")))
        });

    crate::policy::registry::register(vec![plan, plan_delete, plan_list]);

    add_rules(vec![
        // "plan a trip to X" stays the quick trip (dates and a packing list); asking for help, research or an itinerary gets the full plan.
        rule(
            js_re!(r"^(?:(?:can you |could you |please )?help me plan|(?:can you |could you |please )?plan|plan me|plan out|research|map out|put together|build me|make me)\s+(?:a |my |our |the )?(?:trip|holiday|vacation|getaway|weekend away|honeymoon|visit|itinerary)\s+(?:to|in|for)\s+([^\d,?]{2,40}?)(?:\s+(?:in|for|around)\s+((?:early |mid |late )?(?:jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*(?:\s+\d{4})?|next (?:week|month|year|summer|winter)))?(?:,?\s+from\s+([A-Za-zÀ-ÿ' .-]{2,40}))?\??$", "i"),
            |m| {
                if !place(m.str(1)) {
                    return None;
                }
                // "from March" is a when, not a city.
                let from_is_when = m.get(3).is_some_and(|f| !f.is_empty() && js_re!(r"^(?:early |mid |late )?(?:jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*(?:\s+\d{4})?$|^next ", "i").test(js_trim(f)));
                let when = m.s(2).or_else(|| if from_is_when { m.get(3).map(|f| js_trim(f).to_string()) } else { None }).filter(|w| !w.is_empty());
                let from = m.get(3).filter(|f| !f.is_empty() && !from_is_when).map(|f| js_trim(f).to_string());
                Some(Intent::new("trip.plan", obj! { "destination" => js_trim(m.str(1)), "when" => when, "from" => from }))
            },
        ),
        rule(js_re!(r"^(?:an? )?itinerary for\s+([^\d,?]{2,40}?)\??$", "i"), |m| if place(m.str(1)) { Some(Intent::new("trip.plan", obj! { "destination" => js_trim(m.str(1)) })) } else { None }),
        rule(js_re!(r"^(?:delete|remove|take down)\s+(?:my |the )?(.+?)\s+plan(?: page)?$", "i"), |m| if place(m.str(1)) { Some(Intent::new("plan.delete", obj! { "match" => m.str(1) })) } else { None }),
        rule(js_re!(r"^(?:my plans|my trip plans|show my plans)$", "i"), |_| Some(Intent::bare("plan.list"))),
    ]);
    add_examples("trip.plan", &["Plan a trip to Tunisia", "plan a trip to Nairobi", "help me plan a trip to Liechtenstein", "help me plan a trip to Bali in March from Lagos", "research a weekend away in Porto", "itinerary for Kyoto"]);
    add_examples("plan.delete", &["delete my Liechtenstein plan"]);
    add_examples("plan.list", &["my plans"]);
    add_cues("trip", &["plan a trip", "itinerary", "visa", "holiday", "vacation", "getaway", "where to stay"]);
    add_capability(
        Card {
            key: "tripplan".into(),
            name: "Trip plans, researched".into(),
            cues: ["plan a trip", "itinerary", "visa", "holiday", "where to stay", "what to do in"].map(String::from).to_vec(),
            what: "Say where you want to go. I ask when and from where, then look up the visa for your passport, how to get there, where to stay, what to do and where to eat, and write it up as a page you can open and share.".into(),
            say: ["help me plan a trip to Liechtenstein", "help me plan a trip to Bali in March from Lagos", "my plans"].map(String::from).to_vec(),
            then: "The reply leads with the one thing to start first, usually the visa. Tap Add to my trips to keep reminders and a packing list.".into(),
            limits: Some("Needs the model and web search. Facts come from live search; check prices and visa rules with the official source before paying.".into()),
        },
        "Your day",
    );
}
