//! Port of `lifeline-ts/src/web/plans.ts` (74 lines of TypeScript).
//!
//! A plan's page: /plan/:id, a calm one-page write-up in the website's paper and ink, with a picture at the top,
//! the one thing to start first, then the visa, getting there, where to stay, the days, food, packing and sources.
//! Unlisted (the id is unguessable), never indexed, and gone once the person takes it down.
#![allow(unused_imports)]

use crate::prelude::*;
use crate::web::server::http::{bytes_at, empty, header, html_at, text_at, Res};
use crate::web::server::jsv::{js_string_or_empty, js_to_number};
use crate::web::server::AppState;
use axum::extract::{Path, State};

/// `String(s ?? "")` with the five HTML characters escaped.
fn esc_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}
fn esc(v: Option<&Value>) -> String {
    esc_str(&js_string_or_empty(v))
}

fn list(items: &[Value]) -> String {
    if items.is_empty() {
        return String::new();
    }
    format!("<ul>{}</ul>", items.iter().map(|i| format!("<li>{}</li>", esc(Some(i)))).collect::<String>())
}

fn section(title: &str, plate: &str, body: &str) -> String {
    if js_trim(body).is_empty() {
        return String::new();
    }
    format!("<section class=\"card\" style=\"--k:var(--k-{plate})\"><h2>{}</h2>{body}</section>", esc_str(title))
}

/// `new Date(made).toUTCString().slice(5, 16)`: "12 Dec 2026", or "id Date" when it isn't a date.
fn made_day(made: Option<&Value>) -> String {
    let at = match made {
        None => Some(Utc::now()),
        Some(Value::Null) => Some(from_ms(0)),
        Some(Value::Number(n)) => n.as_f64().filter(|f| f.is_finite()).map(|f| from_ms(f as i64)),
        Some(Value::String(s)) => parse_js_date(s),
        Some(Value::Bool(b)) => Some(from_ms(*b as i64)),
        Some(other) => parse_js_date(&crate::web::server::jsv::js_string(other)),
    };
    match at {
        Some(d) => d.format("%d %b %Y").to_string(),
        None => "id Date".into(),
    }
}

/// `planHtml(id, raw, hasHero)`. `raw` is the stored plan (a partial TripPlan); the TS spreads it over the defaults,
/// so a key that's there wins even when it's null. A list that isn't a list fails like `.map` would.
pub fn plan_html(id: &str, raw: &Value, has_hero: bool) -> Result<String> {
    let get = |k: &str| raw.get(k);
    // Strings default to "" (title to "A plan"); a present null stays null and prints as "".
    let field = |k: &str, default: &str| -> Value { get(k).cloned().unwrap_or_else(|| Value::String(default.to_string())) };
    let arr = |k: &str| -> Result<Vec<Value>> {
        match get(k) {
            None => Ok(vec![]),
            Some(Value::Array(a)) => Ok(a.clone()),
            Some(_) => bail!("p.{k}.map is not a function"),
        }
    };
    let opt = |k: &str| -> Value { get(k).cloned().unwrap_or(Value::Null) };
    let title = field("title", "A plan");
    let when = field("when", "");
    let from = opt("from");
    let style = opt("style");
    let clock = field("clock", "");
    let summary = field("summary", "");
    let visa = field("visa", "");
    let getting_there = field("gettingThere", "");
    let budget = field("budget", "");
    let passport = opt("passport");
    let stay = arr("stay")?;
    let days = arr("days")?;
    let food = arr("food")?;
    let tips = arr("tips")?;
    let packing = arr("packing")?;
    let sources = arr("sources")?;

    let mut days_html = String::new();
    for (i, d) in days.iter().enumerate() {
        let items = match d.get("items") {
            Some(Value::Array(a)) => a.clone(),
            _ => bail!("Cannot read properties of undefined (reading 'length')"),
        };
        days_html.push_str(&format!("<div class=\"day\"><h3><span>Day {}</span> {}</h3>{}</div>", i + 1, esc(d.get("title")), list(&items)));
    }
    let stay_html: String = stay.iter().map(|s| format!("<p><b>{}</b>. {}</p>", esc(s.get("area")), esc(s.get("why")))).collect();
    let sources_html = if sources.is_empty() {
        String::new()
    } else {
        format!(
            "<ol class=\"src\">{}</ol>",
            sources.iter().map(|s| format!("<li><a href=\"{}\" rel=\"noopener nofollow\" target=\"_blank\">{}</a></li>", esc(s.get("url")), esc(s.get("title")))).collect::<String>()
        )
    };
    let t = esc(Some(&title));
    let id_e = esc_str(id);
    let mut h = String::new();
    h.push_str("<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\n");
    h.push_str(&format!("<meta name=\"robots\" content=\"noindex,nofollow\"><title>{t} · lifeline</title>\n"));
    h.push_str(&format!("<meta property=\"og:title\" content=\"{t}\"><meta property=\"og:description\" content=\"{}\">", esc(Some(&clock))));
    if has_hero {
        h.push_str(&format!("<meta property=\"og:image\" content=\"/plan/{id_e}/hero\">"));
    }
    h.push_str(STYLE);
    h.push_str("</head><body><main class=\"wrap\">\n<div class=\"mark\">lifeline · a plan</div>\n");
    h.push_str(&format!("<h1>{t}</h1>\n"));
    h.push_str(&format!(
        "<p class=\"when\">{}{}{}</p>\n",
        esc(Some(&when)),
        if truthy(&from) { format!(", from {}", esc(Some(&from))) } else { String::new() },
        if truthy(&style) { format!(". {}", esc(Some(&style))) } else { String::new() }
    ));
    if has_hero {
        h.push_str(&format!("<img class=\"hero\" src=\"/plan/{id_e}/hero\" alt=\"\">"));
    }
    h.push('\n');
    if truthy(&clock) {
        h.push_str(&format!("<p class=\"clock\"><b>Start here.</b> {}</p>", esc(Some(&clock))));
    }
    h.push('\n');
    if truthy(&summary) {
        h.push_str(&format!("<p class=\"summary\">{}</p>", esc(Some(&summary))));
    }
    h.push('\n');
    let visa_title = if truthy(&passport) { format!("Visa, for a {} passport", js_string_or_empty(Some(&passport))) } else { "Visa".into() };
    let p_if = |v: &Value| if truthy(v) { format!("<p>{}</p>", esc(Some(v))) } else { String::new() };
    h.push_str(&section(&visa_title, "rem", &p_if(&visa)));
    h.push('\n');
    h.push_str(&section("Getting there", "event", &p_if(&getting_there)));
    h.push('\n');
    h.push_str(&section("Where to stay", "trip", &stay_html));
    h.push('\n');
    h.push_str(&section("The days", "class", &days_html));
    h.push('\n');
    h.push_str(&section("Food", "hack", &list(&food)));
    h.push('\n');
    h.push_str(&section("Good to know", "money", &(p_if(&budget) + &list(&tips))));
    h.push('\n');
    h.push_str(&section("Pack", "list", &list(&packing)));
    h.push('\n');
    if !sources.is_empty() {
        h.push_str(&section("Where this comes from", "scout", &sources_html));
    }
    h.push('\n');
    h.push_str(&format!(
        "<p class=\"foot\">Researched from live web search on {}. Check visa rules and prices with the official source before you pay for anything. Made with lifeline.</p>\n</main></body></html>",
        esc_str(&made_day(get("made")))
    ));
    Ok(h)
}

const STYLE: &str = r#"
<style>
@font-face{font-family:"Libre Caslon Display";font-display:swap;src:url("/fonts/libre-caslon-display-latin-400-normal.woff2") format("woff2")}
@font-face{font-family:"EB Garamond";font-display:swap;font-weight:400 800;src:url("/fonts/eb-garamond-latin-wght-normal.woff2") format("woff2")}
@font-face{font-family:"EB Garamond";font-style:italic;font-display:swap;font-weight:400 800;src:url("/fonts/eb-garamond-latin-wght-italic.woff2") format("woff2")}
:root{--paper:#EDE6D6;--panel:#F7F2E7;--ink:#1F1B16;--ink-2:#4F473C;--ink-3:#6F6658;--line:rgba(31,27,22,.16);--k-rem:#D9BD72;--k-event:#9FB6CF;--k-dose:#B9CCA6;--k-class:#C7B0CC;--k-trip:#DDB894;--k-money:#A9C9BD;--k-hack:#DCA99F;--k-scout:#BCB5DA;--k-list:#D8CFB4}
@media (prefers-color-scheme:dark){:root{--paper:#0F1411;--panel:#161D18;--ink:#ECE5D3;--ink-2:#C3BBA8;--ink-3:#959080;--line:rgba(236,229,211,.16);--k-rem:#7A6532;--k-event:#3E5571;--k-dose:#4D6340;--k-class:#5E4866;--k-trip:#7A5A3B;--k-money:#3E6559;--k-hack:#7A4840;--k-scout:#504A78;--k-list:#5C5544}}
*{box-sizing:border-box}body{margin:0;background:var(--paper);color:var(--ink);font:400 1.15rem/1.6 "EB Garamond",Georgia,serif;-webkit-font-smoothing:antialiased}
.wrap{max-width:760px;margin:0 auto;padding:24px 16px 64px}
.hero{width:100%;aspect-ratio:16/9;object-fit:cover;border:1.5px solid var(--ink);border-radius:14px;box-shadow:6px 6px 0 0 var(--k-trip),6px 6px 0 1.5px var(--ink);display:block;margin:8px 0 28px}
.mark{font-style:italic;color:var(--ink-3)}h1{font:400 clamp(2.2rem,7vw,3.4rem)/1.05 "Libre Caslon Display",Georgia,serif;margin:6px 0 6px}
.when{font-style:italic;color:var(--ink-2);margin:0 0 22px}
.clock{font-size:1.3rem;line-height:1.45;margin:0 0 10px}.summary{color:var(--ink-2)}
.card{position:relative;background:var(--panel);border:1.5px solid var(--ink);border-radius:12px;padding:18px 20px;margin:26px 0;box-shadow:5px 5px 0 0 var(--k,var(--k-list)),5px 5px 0 1.5px var(--ink)}
h2{font:400 1.6rem/1.2 "Libre Caslon Display",Georgia,serif;margin:0 0 8px}h3{font-size:1.15rem;margin:14px 0 4px}h3 span{font-style:italic;color:var(--ink-3);font-weight:400;margin-right:6px}
ul{margin:4px 0 0;padding-left:1.1em}li{margin:3px 0}p{margin:6px 0}a{color:inherit}
.src{font-size:.95rem;color:var(--ink-2);padding-left:1.3em}.foot{margin-top:34px;font-size:.95rem;color:var(--ink-3);border-top:1px solid var(--line);padding-top:14px}
</style>"#;

fn id_ok(id: &str) -> bool {
    js_re!(r"^[A-Za-z0-9_-]{16}$").test(id)
}

/// GET /plan/:id
pub async fn plan_page(State(st): State<AppState>, Path(id): Path<String>) -> Res {
    if !id_ok(&id) {
        return Ok(text_at(404, "Not found"));
    }
    let row = st.db.one("SELECT data, hero IS NOT NULL AS has_hero FROM plans WHERE id=$1 AND NOT deleted", [P::from(&id)]).await?;
    let Some(row) = row else {
        return Ok(html_at(404, "<!doctype html><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>lifeline</title><body style=\"font:1.1rem Georgia,serif;background:#EDE6D6;color:#1F1B16;padding:40px 16px;max-width:600px;margin:auto\"><p>This plan isn't here any more. Whoever shared it may have taken it down.</p></body>"));
    };
    let data = row.json("data");
    let html = plan_html(&id, &data, row.flag("has_hero"))?;
    let r = header(html_at(200, html), "x-robots-tag", "noindex");
    Ok(header(r, "cache-control", "private, max-age=60"))
}

/// GET /plan/:id/hero
pub async fn plan_hero(State(st): State<AppState>, Path(id): Path<String>) -> Res {
    if !id_ok(&id) {
        return Ok(empty(404));
    }
    let row = st.db.one("SELECT hero, hero_mime FROM plans WHERE id=$1 AND NOT deleted", [P::from(&id)]).await?;
    let Some(row) = row else { return Ok(empty(404)) };
    let hero = match row.get("hero") {
        Cell::Bytes(b) => b.clone(),
        _ => return Ok(empty(404)),
    };
    let mime = row.str("hero_mime").unwrap_or_else(|| "image/jpeg".into());
    Ok(header(bytes_at(200, hero, &mime), "cache-control", "private, max-age=600"))
}
