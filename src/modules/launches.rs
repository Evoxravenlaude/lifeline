//! Port of `lifeline-ts/src/modules/launches.ts` (127 lines of TypeScript).
//!
//! Launch discovery on the free stack: Show HN, GitHub new repos by topic,
//! DexScreener boosted tokens gated by GoPlus. Novelty = first seen here;
//! risk = scanner flags (negative filter only — a clean scan is not an
//! endorsement). Founder contact lookup is drafted from self-published
//! sources (GitHub profile) and never from scraping.

use crate::base::scheduler::on_job;
use crate::prelude::*;

#[derive(Debug, Clone)]
pub struct Launch {
    pub source: String,
    pub external_id: String,
    pub title: String,
    /// JS `undefined`/`null` stays `Value::Null` (node-pg sends NULL).
    pub url: Value,
    pub score: Option<Value>,
    pub risk: Option<String>,
    pub tags: Vec<Value>,
    pub raw: Value,
}

/// `String(v)` for a JSON value, `None` being `undefined`.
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

/// `a ?? b` for JSON fields: null and missing are both nullish.
fn nn(v: Option<&Value>) -> Option<&Value> {
    v.filter(|x| !x.is_null())
}

/// `encodeURIComponent(s)`.
fn encode_uri_component(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// A string field as a string (throws like `undefined.method()` when it isn't one).
fn need_str<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v.get(k).and_then(Value::as_str).ok_or_else(|| anyhow!("Cannot read properties of undefined (reading '{k}')"))
}

fn items_of(v: Option<&Value>) -> Result<Vec<Value>> {
    match v {
        None | Some(Value::Null) => Ok(vec![]),
        Some(Value::Array(a)) => Ok(a.clone()),
        Some(_) => bail!("(intermediate value) is not iterable"),
    }
}

async fn get_json(url: &str, headers: &[(&str, String)]) -> Result<Value> {
    let mut req = crate::base::http::client().get(url).header("user-agent", "lifeline-bot/0.1").header("accept", "application/json");
    for (k, v) in headers {
        req = req.header(*k, v);
    }
    let r = req.send().await?;
    if !r.status().is_success() {
        bail!("{url} → {}", r.status().as_u16());
    }
    Ok(r.json().await?)
}

fn gh() -> Vec<(&'static str, String)> {
    let t = &config().github_token;
    if t.is_empty() { vec![] } else { vec![("authorization", format!("Bearer {t}"))] }
}

pub async fn poll_show_hn() -> Result<Vec<Launch>> {
    let j = get_json("https://hn.algolia.com/api/v1/search_by_date?tags=show_hn&hitsPerPage=50", &[]).await?;
    let mut out = Vec::new();
    for h in items_of(j.get("hits"))? {
        let id = js_str(h.get("objectID"));
        let title = js_re!(r"^Show HN:\s*", "i").replace(need_str(&h, "title")?, "");
        out.push(Launch {
            source: "showhn".into(),
            external_id: id.clone(),
            title,
            url: nn(h.get("url")).cloned().unwrap_or_else(|| json!(format!("https://news.ycombinator.com/item?id={id}"))),
            score: h.get("points").cloned(),
            risk: None,
            tags: vec![json!("showhn")],
            raw: Value::Object(obj! { "hn" => format!("https://news.ycombinator.com/item?id={id}"), "author" => h.get("author").cloned() }),
        });
    }
    Ok(out)
}

pub async fn poll_git_hub(topics: &[String]) -> Result<Vec<Launch>> {
    let since = js_slice(&iso(&from_ms(now_ms() - 7 * 86_400_000)), 0, Some(10));
    let mut out = Vec::new();
    for t in topics {
        let j = get_json(&format!("https://api.github.com/search/repositories?q=topic:{}+created:>{since}&sort=stars&order=desc&per_page=20", encode_uri_component(t)), &gh()).await?;
        for r in items_of(j.get("items"))? {
            let desc = match r.get("description") {
                Some(d) if truthy(d) => format!(": {}", js_slice(d.as_str().unwrap_or_default(), 0, Some(100))),
                _ => String::new(),
            };
            let mut tags = vec![json!(t)];
            tags.extend(items_of(r.get("topics"))?);
            let owner = r.get("owner");
            out.push(Launch {
                source: "github".into(),
                external_id: js_str(r.get("id")),
                title: format!("{}{desc}", js_str(r.get("full_name"))),
                url: r.get("html_url").cloned().unwrap_or(Value::Null),
                score: r.get("stargazers_count").cloned(),
                risk: None,
                tags,
                raw: Value::Object(obj! {
                    "owner" => owner.and_then(|o| o.get("login")).cloned(),
                    "owner_url" => owner.and_then(|o| o.get("html_url")).cloned(),
                    "homepage" => r.get("homepage").cloned(),
                }),
            });
        }
    }
    Ok(out)
}

pub async fn poll_dex_boosts() -> Result<Vec<Launch>> {
    let j = get_json("https://api.dexscreener.com/token-boosts/top/v1", &[]).await?;
    let list = if let Value::Array(a) = &j { a.clone() } else { vec![] };
    let mut out = Vec::new();
    for t in list.into_iter().take(30) {
        let mut risk = "unscanned".to_string();
        let scan = async {
            let chain_id = t.get("chainId");
            if chain_id.and_then(Value::as_str) == Some("solana") {
                let addr = js_str(t.get("tokenAddress"));
                let g = get_json(&format!("https://api.gopluslabs.io/api/v1/solana/token_security?contract_addresses={addr}"), &[]).await?;
                let s = g.get("result").and_then(|r| r.get(&addr)).filter(|s| truthy(s));
                let status = |k: &str| s.and_then(|s| s.get(k)).and_then(|m| m.get("status")).cloned();
                return Ok::<_, anyhow::Error>(Some(match s {
                    Some(_) if status("mintable") == Some(json!("1")) || status("freezable") == Some(json!("1")) => "flagged",
                    Some(_) => "clean-scan",
                    None => "unscanned",
                }));
            }
            let chain = match chain_id.and_then(Value::as_str) {
                Some("ethereum") => Some(1),
                Some("bsc") => Some(56),
                Some("base") => Some(8453),
                Some("arbitrum") => Some(42161),
                Some("polygon") => Some(137),
                _ => None,
            };
            if let Some(chain) = chain {
                let addr = js_str(t.get("tokenAddress"));
                let g = get_json(&format!("https://api.gopluslabs.io/api/v1/token_security/{chain}?contract_addresses={addr}"), &[]).await?;
                let lower = need_str(&t, "tokenAddress")?.to_lowercase();
                let s = g.get("result").and_then(|r| r.get(&lower)).filter(|s| truthy(s));
                let is1 = |k: &str| s.and_then(|s| s.get(k)) == Some(&json!("1"));
                let buy_tax = s.and_then(|s| nn(s.get("buy_tax"))).cloned().unwrap_or(json!(0));
                let tax = match &buy_tax {
                    Value::String(x) => js_number(x),
                    Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
                    Value::Bool(b) => if *b { 1.0 } else { 0.0 },
                    _ => f64::NAN,
                };
                return Ok(Some(match s {
                    Some(_) if is1("is_honeypot") || is1("is_mintable") || is1("cannot_sell_all") || tax > 0.1 => "flagged",
                    Some(_) => "clean-scan",
                    None => "unscanned",
                }));
            }
            Ok(None)
        };
        // leave unscanned on any failure
        if let Ok(Some(r)) = scan.await {
            risk = r.to_string();
        }
        let chain_id = js_str(t.get("chainId"));
        let head = match nn(t.get("description")) {
            Some(Value::String(d)) => js_slice(d, 0, Some(80)),
            _ => js_str(t.get("tokenAddress")),
        };
        out.push(Launch {
            source: "dexboost".into(),
            external_id: format!("{chain_id}:{}", js_str(t.get("tokenAddress"))),
            title: format!("{head} on {chain_id}"),
            url: t.get("url").cloned().unwrap_or(Value::Null),
            score: t.get("totalAmount").cloned(),
            risk: Some(risk),
            tags: vec![json!("token"), t.get("chainId").cloned().unwrap_or(Value::Null)],
            raw: t.clone(),
        });
    }
    Ok(out)
}

pub async fn upsert_launches(db: &Db, rows: &[Launch]) -> Result<i64> {
    let mut n = 0;
    for r in rows {
        let res = db
            .query(
                "INSERT INTO launches (source, external_id, title, url, score, risk, tags, raw) VALUES ($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT (source, external_id) DO UPDATE SET score=EXCLUDED.score, risk=EXCLUDED.risk RETURNING (xmax=0) AS inserted",
                params![r.source.clone(), r.external_id.clone(), r.title.clone(), r.url.clone(), r.score.clone().unwrap_or(Value::Null), r.risk.clone(), Value::Array(r.tags.clone()), r.raw.to_string()],
            )
            .await?;
        if res.first().is_some_and(|x| x.flag("inserted")) {
            n += 1;
        }
    }
    Ok(n)
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    on_job("poll_launches", |_job, deps| async move {
        let topics: Vec<String> = crate::base::config::env_opt("GITHUB_TOPICS").unwrap_or_else(|| "ai-agents,defi,devtools,fintech,ethereum,solana".into()).split(',').map(str::to_string).collect();
        for name in ["showhn", "github", "dexboost"] {
            let rows = match name {
                "showhn" => poll_show_hn().await,
                "github" => poll_git_hub(&topics).await,
                _ => poll_dex_boosts().await,
            };
            match async { upsert_launches(&deps.db, &rows?).await }.await {
                Ok(fresh) => info!(source = name, fresh, "launch poll"),
                Err(e) => warn!(source = name, err = %e, "launch poll failed"),
            }
        }
        Ok(())
    });

    let discover = Action::new("launch.discover", 1, r#"New product/repo/token launches not shown before. `source` optional: showhn | github | dexboost. Flagged tokens are never shown."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"source":{"type":"string","enum":["showhn","github","dexboost"]},"limit":{"type":"integer","minimum":1,"maximum":15}}}"#)
        .run(|args, ctx| async move {
            let source = args.get("source").and_then(Value::as_str).map(str::to_string);
            let limit = args.get("limit").and_then(Value::as_i64).unwrap_or(8);
            let rows = ctx
                .db
                .query(
                    "SELECT l.* FROM launches l WHERE ($2::text IS NULL OR l.source=$2) AND COALESCE(l.risk,'') <> 'flagged'
       AND NOT EXISTS (SELECT 1 FROM launch_seen s WHERE s.user_id=$1 AND s.launch_id=l.id) ORDER BY l.first_seen DESC, l.score DESC NULLS LAST LIMIT $3",
                    params![ctx.user.id, source, limit],
                )
                .await?;
            if rows.is_empty() {
                return Ok(ActionResult::reply("Nothing new since you last looked. I check Show HN, GitHub and the token boards every three hours."));
            }
            for r in &rows {
                ctx.db.exec("INSERT INTO launch_seen (user_id, launch_id) VALUES ($1,$2) ON CONFLICT DO NOTHING", params![ctx.user.id, r.int("id")]).await?;
            }
            let tail = |r: &Row| {
                let src = r.string("source");
                let from = match src.as_str() {
                    "showhn" => "Show HN".to_string(),
                    "github" => "GitHub".to_string(),
                    "dexboost" => "token boards".to_string(),
                    _ => src.clone(),
                };
                let mut bits = vec![from];
                let score = r.i64("score").filter(|s| *s != 0);
                if src == "showhn" && let Some(s) = score {
                    bits.push(format!("{s} points"));
                }
                if src == "github" && let Some(s) = score {
                    bits.push(format!("{s} stars this week"));
                }
                if src == "dexboost" {
                    bits.push(if r.str("risk").as_deref() == Some("clean-scan") { "scan clean, not a recommendation" } else { "not scanned" }.into());
                }
                bits.join(", ")
            };
            let head = if rows.len() == 1 { "One new launch.".to_string() } else { format!("{} new launches, newest first.", rows.len()) };
            let mut lines = vec![head];
            for r in &rows {
                lines.push(format!("{}. {}.\n{}", r.string("title"), tail(r), r.string("url")));
            }
            Ok(ActionResult::reply(lines.join("\n")))
        });

    let contact = Action::new("launch.contact", 1, r#"Look up self-published contact info for a GitHub user or org (profile blog/website, public email, Twitter handle) and draft a short reply/outreach the user can send. Never sends."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"github_login":{"type":"string","minLength":1},"about":{"type":"string"}},"required":["github_login"]}"#)
        .run(|args, _ctx| async move {
            let login = args["github_login"].as_str().unwrap_or_default().to_string();
            let about = args.get("about").and_then(Value::as_str).map(str::to_string);
            let p = get_json(&format!("https://api.github.com/users/{}", encode_uri_component(&login)), &gh()).await?;
            let bio = match p.get("bio") {
                Some(b) if truthy(b) => format!(", {}", js_str(Some(b))),
                _ => String::new(),
            };
            let mut lines = vec![format!("{}{bio}.", js_str(nn(p.get("name")).or_else(|| p.get("login"))))];
            let mut ways: Vec<String> = Vec::new();
            if p.get("blog").is_some_and(truthy) {
                ways.push(format!("site {}", js_str(p.get("blog"))));
            }
            if p.get("email").is_some_and(truthy) {
                ways.push(format!("public email {}", js_str(p.get("email"))));
            }
            if p.get("twitter_username").is_some_and(truthy) {
                ways.push(format!("@{} on X", js_str(p.get("twitter_username"))));
            }
            ways.push(format!("GitHub {}", js_str(p.get("html_url"))));
            lines.push(format!("Ways in: {}.", ways.join(", ")));
            let first = match nn(p.get("name")) {
                Some(Value::String(n)) => n.split(' ').next().unwrap_or_default().to_string(),
                Some(_) => bail!("p.name?.split is not a function"),
                None => js_str(p.get("login")),
            };
            lines.push(String::new());
            lines.push("A first message you could send. Fill in the brackets first:".into());
            lines.push("```".into());
            lines.push(format!(
                "Hi {first}, saw {} on GitHub. I build on similar ground and had one concrete question: [your question]. Happy to share what we've learned if useful. [you]",
                about.as_deref().unwrap_or("your project")
            ));
            lines.push("```".into());
            lines.push(String::new());
            lines.push("A public reply or the project's own inbox is the safe route in the UK, EU and Nigeria; a personal email needs their consent first.".into());
            Ok(ActionResult::reply(lines.join("\n")))
        });

    crate::policy::registry::register(vec![discover, contact]);
}
