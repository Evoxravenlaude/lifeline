//! Port of `lifeline-ts/src/modules/scout.ts` (264 lines of TypeScript).
//!
//! Scout: new and upcoming projects in a niche (web3, crypto, AI, tech, web2)
//! with their official socials and their founders'/handlers' public handles.
//!
//! Sources, all self-published or open: GitHub (repos, org members, profile
//! socials), CoinGecko (coin links), DefiLlama (protocol twitter/url), Show HN,
//! and — when a Gemini key is set — Google-grounded search to fill official
//! X/Telegram/Discord and founder handles with citations. No LinkedIn, no
//! Telegram-group scraping, no wallet-to-person attribution. Outreach is
//! drafted; the user sends it.

use crate::base::scheduler::on_job;
use crate::intent::providers::{complete, CompleteOpts, Msg};
use crate::prelude::*;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Founder { #[serde(default)] pub name: Option<String>, #[serde(default)] pub handle: Option<String>, #[serde(default)] pub role: Option<String>, pub source: String }
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScoutHit {
    pub name: String, #[serde(default)] pub url: Option<String>, #[serde(default)] pub twitter: Option<String>, #[serde(default)] pub telegram: Option<String>,
    #[serde(default)] pub discord: Option<String>, #[serde(default)] pub github: Option<String>, pub founders: Vec<Founder>,
    #[serde(default)] pub objective: Option<String>, pub sources: Vec<String>, #[serde(default)] pub raw: Option<Value>,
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

/// A JSON value as an optional string field: null/undefined → None, anything else as `String(v)`.
fn ostr(v: Option<&Value>) -> Option<String> {
    match v {
        None | Some(Value::Null) => None,
        Some(x) => Some(js_str(Some(x))),
    }
}

/// `a ?? b` for JSON fields: null and missing are both nullish.
fn nn(v: Option<&Value>) -> Option<&Value> {
    v.filter(|x| !x.is_null())
}

/// JS truthiness of an optional string field (`""` and null are falsy).
fn set(v: &Option<String>) -> bool {
    v.as_deref().is_some_and(|s| !s.is_empty())
}

/// `a ||= b`.
fn or_assign(a: &mut Option<String>, b: Option<String>) {
    if !set(a) {
        *a = b;
    }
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

/// `(x ?? []).slice/map(...)`: nullish is empty; a non-array throws, as the method call would.
fn arr(v: Option<&Value>) -> Result<Vec<Value>> {
    match v {
        None | Some(Value::Null) => Ok(vec![]),
        Some(Value::Array(a)) => Ok(a.clone()),
        Some(_) => bail!("(intermediate value).slice is not a function"),
    }
}

/// `s.slice(0, n)` on a field that must be a string (anything else throws, as `.slice` would on it).
fn str_slice(v: &Value, n: isize) -> Result<String> {
    match v {
        Value::String(s) => Ok(js_slice(s, 0, Some(n))),
        Value::Array(a) => Ok(js_str(Some(&Value::Array(a.iter().take(n.max(0) as usize).cloned().collect())))),
        _ => bail!("slice is not a function"),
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
fn handle(s: Option<&str>) -> Option<String> {
    let s = s.filter(|s| !s.is_empty())?;
    let s = js_re!(r"^https?:\/\/(www\.)?(x|twitter)\.com\/").replace(s, "");
    let s = js_re!(r"^@").replace(&s, "");
    Some(js_re!(r"[/?]").split(&s).into_iter().next().unwrap_or_default())
}

/// A founder as `JSON.stringify` wrote it: keys in order, undefined ones left out.
fn founder_json(f: &Founder) -> Value {
    Value::Object(obj! { "name" => f.name.clone(), "handle" => f.handle.clone(), "role" => f.role.clone(), "source" => f.source.clone() })
}

/// The hit as the TypeScript object was (for `fmtHit`): absent fields stay absent.
fn hit_json(h: &ScoutHit) -> Value {
    Value::Object(obj! {
        "name" => h.name.clone(), "url" => h.url.clone(), "twitter" => h.twitter.clone(), "telegram" => h.telegram.clone(),
        "discord" => h.discord.clone(), "github" => h.github.clone(), "founders" => h.founders.iter().map(founder_json).collect::<Vec<_>>(),
        "objective" => h.objective.clone(), "sources" => h.sources.clone(), "raw" => h.raw.clone(),
    })
}

/* ---------- structured sources ---------- */

pub async fn from_git_hub(niche: &str, limit: i64) -> Result<Vec<ScoutHit>> {
    let since = js_slice(&iso(&from_ms(now_ms() - 120 * 86_400_000)), 0, Some(10));
    let j = get_json(&format!("https://api.github.com/search/repositories?q={}+created:>{since}&sort=stars&order=desc&per_page={limit}", encode_uri_component(niche)), &gh()).await?;
    let mut out = Vec::new();
    for r in arr(j.get("items"))? {
        let homepage = r.get("homepage").filter(|v| truthy(v));
        let mut hit = ScoutHit {
            name: js_str(r.get("name")),
            url: ostr(homepage.or(r.get("html_url"))),
            github: ostr(r.get("html_url")),
            founders: vec![],
            objective: ostr(r.get("description")),
            sources: vec!["github".into()],
            raw: Some(Value::Object(obj! { "stars" => r.get("stargazers_count").cloned(), "topics" => r.get("topics").cloned() })),
            ..Default::default()
        };
        let partial = async {
            let owner = r.get("owner").filter(|o| !o.is_null()).ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'login')"))?;
            let login = js_str(owner.get("login"));
            if owner.get("type").and_then(Value::as_str) == Some("Organization") {
                let members = get_json(&format!("https://api.github.com/orgs/{login}/public_members?per_page=5"), &gh()).await?;
                let members = match members {
                    Value::Array(a) => a,
                    _ => bail!("members.slice is not a function"),
                };
                for m in members.iter().take(5) {
                    let p = get_json(&format!("https://api.github.com/users/{}", js_str(m.get("login"))), &gh()).await?;
                    hit.founders.push(Founder {
                        name: ostr(nn(p.get("name")).or_else(|| p.get("login"))),
                        handle: Some(if p.get("twitter_username").is_some_and(truthy) { format!("@{}", js_str(p.get("twitter_username"))) } else { format!("{} on GitHub", js_str(p.get("login"))) }),
                        role: None,
                        source: "github-public-member".into(),
                    });
                }
                let org = get_json(&format!("https://api.github.com/orgs/{login}"), &gh()).await?;
                if org.get("twitter_username").is_some_and(truthy) {
                    hit.twitter = Some(format!("@{}", js_str(org.get("twitter_username"))));
                }
                if org.get("blog").is_some_and(truthy) && !set(&hit.url) {
                    hit.url = ostr(org.get("blog"));
                }
            } else {
                let p = get_json(&format!("https://api.github.com/users/{login}"), &gh()).await?;
                hit.founders.push(Founder {
                    name: ostr(nn(p.get("name")).or_else(|| p.get("login"))),
                    handle: Some(if p.get("twitter_username").is_some_and(truthy) { format!("@{}", js_str(p.get("twitter_username"))) } else { format!("{} on GitHub", js_str(p.get("login"))) }),
                    role: None,
                    source: "github-profile".into(),
                });
                if p.get("twitter_username").is_some_and(truthy) && !set(&hit.twitter) {
                    hit.twitter = Some(format!("@{}", js_str(p.get("twitter_username"))));
                }
            }
            Ok::<_, anyhow::Error>(())
        };
        // partial is fine
        let _ = partial.await;
        out.push(hit);
    }
    Ok(out)
}

pub async fn from_coin_gecko(niche: &str, limit: i64) -> Result<Vec<ScoutHit>> {
    let s = get_json(&format!("https://api.coingecko.com/api/v3/search?query={}", encode_uri_component(niche)), &[]).await?;
    let mut out = Vec::new();
    for c in arr(s.get("coins"))?.into_iter().take(limit.max(0) as usize) {
        let one = async {
            let d = get_json(&format!("https://api.coingecko.com/api/v3/coins/{}?localization=false&tickers=false&market_data=false&community_data=false&developer_data=false", js_str(c.get("id"))), &[]).await?;
            let l = nn(d.get("links")).cloned().unwrap_or_else(|| json!({}));
            let homepage0 = l.get("homepage").filter(|h| !h.is_null()).and_then(|h| h.get(0));
            let discord = match nn(l.get("chat_url")) {
                None => None,
                Some(Value::Array(a)) => a.iter().find(|u| js_re!(r"discord").test(&js_str(Some(u)))).and_then(|u| ostr(Some(u))),
                Some(_) => bail!("(intermediate value).find is not a function"),
            };
            let github0 = l.get("repos_url").filter(|v| !v.is_null()).and_then(|r| r.get("github")).filter(|v| !v.is_null()).and_then(|g| g.get(0));
            let desc = d.get("description").filter(|v| !v.is_null()).and_then(|v| v.get("en")).filter(|v| !v.is_null());
            Ok::<_, anyhow::Error>(ScoutHit {
                name: js_str(d.get("name")),
                url: homepage0.filter(|v| truthy(v)).and_then(|v| ostr(Some(v))),
                twitter: if l.get("twitter_screen_name").is_some_and(truthy) { Some(format!("@{}", js_str(l.get("twitter_screen_name")))) } else { None },
                telegram: if l.get("telegram_channel_identifier").is_some_and(truthy) { Some(format!("t.me/{}", js_str(l.get("telegram_channel_identifier")))) } else { None },
                discord,
                github: ostr(github0),
                founders: vec![],
                objective: match desc {
                    Some(v) => Some(str_slice(v, 200)?),
                    None => None,
                },
                sources: vec!["coingecko".into()],
                raw: Some(Value::Object(obj! { "rank" => d.get("market_cap_rank").cloned(), "genesis" => d.get("genesis_date").cloned() })),
            })
        };
        // rate limited; skip
        if let Ok(h) = one.await {
            out.push(h);
        }
    }
    Ok(out)
}

pub async fn from_defi_llama(niche: &str, limit: i64) -> Result<Vec<ScoutHit>> {
    let j = get_json("https://api.llama.fi/protocols", &[]).await?;
    let Value::Array(list) = j else { bail!("j.filter is not a function") };
    let q = niche.to_lowercase();
    let join_part = |v: Option<&Value>| match v {
        None | Some(Value::Null) => String::new(),
        x => js_str(x),
    };
    let mut kept: Vec<Value> = Vec::new();
    for p in list {
        let mut parts = vec![join_part(p.get("name")), join_part(p.get("category")), join_part(p.get("description"))];
        for c in arr(p.get("chains")).map_err(|_| anyhow!("p.chains is not iterable"))? {
            parts.push(join_part(Some(&c)));
        }
        if parts.join(" ").to_lowercase().contains(&q) {
            kept.push(p);
        }
    }
    let listed = |p: &Value| -> f64 {
        match p.get("listedAt") {
            Some(v) if truthy(v) => {
                let n = match v {
                    Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
                    Value::String(s) => js_number(s),
                    Value::Bool(b) => if *b { 1.0 } else { 0.0 },
                    _ => f64::NAN,
                };
                let ms = n * 1000.0;
                // new Date(ms).getTime(): NaN past ±8.64e15
                if ms.is_finite() && ms.abs() <= 8.64e15 { ms.trunc() } else { f64::NAN }
            }
            _ => 0.0,
        }
    };
    kept.sort_by(|a, b| {
        let d = listed(b) - listed(a);
        if d < 0.0 { std::cmp::Ordering::Less } else if d > 0.0 { std::cmp::Ordering::Greater } else { std::cmp::Ordering::Equal }
    });
    let mut out = Vec::new();
    for p in kept.into_iter().take(limit.max(0) as usize) {
        let gh0 = p.get("github").filter(|v| !v.is_null()).and_then(|g| g.get(0)).filter(|v| truthy(v));
        out.push(ScoutHit {
            name: js_str(p.get("name")),
            url: ostr(p.get("url")),
            twitter: if p.get("twitter").is_some_and(truthy) { Some(format!("@{}", js_str(p.get("twitter")))) } else { None },
            telegram: None,
            discord: None,
            github: gh0.map(|g| format!("https://github.com/{}", js_str(Some(g)))),
            founders: vec![],
            objective: match p.get("description").filter(|v| !v.is_null()) {
                Some(v) => Some(str_slice(v, 200)?),
                None => None,
            },
            sources: vec!["defillama".into()],
            raw: Some(Value::Object(obj! { "tvl" => p.get("tvl").cloned(), "category" => p.get("category").cloned(), "chains" => p.get("chains").cloned() })),
        });
    }
    Ok(out)
}

pub async fn from_show_hn(niche: &str, limit: i64) -> Result<Vec<ScoutHit>> {
    let j = get_json(&format!("https://hn.algolia.com/api/v1/search_by_date?tags=show_hn&query={}&hitsPerPage={limit}", encode_uri_component(niche)), &[]).await?;
    let mut out = Vec::new();
    for h in arr(j.get("hits"))? {
        let title = h.get("title").and_then(Value::as_str).ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'replace')"))?;
        out.push(ScoutHit {
            name: js_slice(&js_re!(r"^Show HN:\s*", "i").replace(title, ""), 0, Some(80)),
            url: ostr(h.get("url")),
            founders: vec![Founder { name: None, handle: Some(format!("{} on Hacker News", js_str(h.get("author")))), role: None, source: "hn-author".into() }],
            objective: None,
            sources: vec!["showhn".into()],
            raw: Some(Value::Object(obj! { "points" => h.get("points").cloned(), "hn" => format!("https://news.ycombinator.com/item?id={}", js_str(h.get("objectID"))) })),
            ..Default::default()
        });
    }
    Ok(out)
}

/* ---------- grounded enrichment (Gemini + Google Search) ---------- */

struct EnrichFounder {
    name: Option<String>,
    handle: Option<String>,
    role: Option<String>,
}
struct EnrichProject {
    name: String,
    url: Option<String>,
    twitter: Option<String>,
    telegram: Option<String>,
    discord: Option<String>,
    stage: Option<String>,
    founders: Vec<EnrichFounder>,
}

/// `EnrichSchema.safeParse(v)`: `{ projects: [{ name, url?, twitter?, telegram?, discord?, stage? (string|null), founders = [] of { name?, handle?, role? } }] }`.
fn enrich_parse(v: &Value) -> Option<Vec<EnrichProject>> {
    let nullable = |o: &Map<String, Value>, k: &str| -> Option<Option<String>> {
        match o.get(k) {
            None | Some(Value::Null) => Some(None),
            Some(Value::String(s)) => Some(Some(s.clone())),
            Some(_) => None,
        }
    };
    let optional = |o: &Map<String, Value>, k: &str| -> Option<Option<String>> {
        match o.get(k) {
            None => Some(None),
            Some(Value::String(s)) => Some(Some(s.clone())),
            Some(_) => None,
        }
    };
    let projects = v.as_object()?.get("projects")?.as_array()?;
    let mut out = Vec::new();
    for p in projects {
        let o = p.as_object()?;
        let name = o.get("name")?.as_str()?.to_string();
        let founders = match o.get("founders") {
            None => vec![],
            Some(Value::Array(a)) => {
                let mut fs = Vec::new();
                for f in a {
                    let fo = f.as_object()?;
                    fs.push(EnrichFounder { name: optional(fo, "name")?, handle: optional(fo, "handle")?, role: optional(fo, "role")? });
                }
                fs
            }
            Some(_) => return None,
        };
        out.push(EnrichProject {
            name,
            url: nullable(o, "url")?,
            twitter: nullable(o, "twitter")?,
            telegram: nullable(o, "telegram")?,
            discord: nullable(o, "discord")?,
            stage: nullable(o, "stage")?,
            founders,
        });
    }
    Some(out)
}

pub async fn enrich_with_search(niche: &str, objective: Option<&str>, hits: Vec<ScoutHit>) -> Vec<ScoutHit> {
    if config().gemini_key.is_empty() {
        return hits;
    }
    let names: Vec<&str> = hits.iter().take(10).map(|h| h.name.as_str()).collect();
    let prompt = format!(
        "Niche: {niche}{}.\nFor each of these projects, and up to 5 more NEW or UPCOMING projects in this niche you find (launched or announced in the last 6 months, any of web3/crypto/AI/tech/web2 as the niche implies), return the OFFICIAL X/Twitter handle, Telegram, Discord, website, stage (pre-launch, testnet, beta, live, raising), and the founders or community handlers with their PUBLIC X handles and roles — only handles they publish themselves on the project site, X bio, GitHub, or press. Do not guess; use null when unsure.\nProjects: {}\nReturn JSON: {{\"projects\":[{{\"name\",\"url\",\"twitter\",\"telegram\",\"discord\",\"stage\",\"founders\":[{{\"name\",\"handle\",\"role\"}}]}}]}}",
        match objective {
            Some(o) if !o.is_empty() => format!(". User objective: {o}"),
            _ => String::new(),
        },
        names.join(", ")
    );
    let res = complete(
        CompleteOpts { system: "You are a research assistant. Use web search. Output only JSON.".into(), messages: vec![Msg::user(prompt)], grounded: true, json: true, max_tokens: Some(2500), ..Default::default() },
        Some("gemini"),
    )
    .await;
    let Some(res) = res.filter(|r| !r.text.is_empty()) else { return hits };
    let cleaned = js_trim(&js_re!(r"^```json|```$", "g").replace(&res.text, "")).to_string();
    let parsed_json: Value = match serde_json::from_str(&cleaned) {
        Ok(v) => v,
        Err(e) => {
            warn!(err = %e, "scout enrichment failed");
            return hits;
        }
    };
    let Some(projects) = enrich_parse(&parsed_json) else { return hits };
    let cites: Vec<String> = res.grounding.clone().unwrap_or_default().into_iter().map(|g| g.uri).collect();
    let mut by_name: Vec<(String, ScoutHit)> = hits.into_iter().map(|h| (h.name.to_lowercase(), h)).collect();
    for p in projects {
        let key = p.name.to_lowercase();
        let mut h = match by_name.iter().find(|(k, _)| *k == key) {
            Some((_, h)) => h.clone(),
            None => ScoutHit { name: p.name.clone(), founders: vec![], sources: vec![], raw: Some(json!({})), ..Default::default() },
        };
        or_assign(&mut h.url, p.url.clone());
        let tw = handle(p.twitter.as_deref()).filter(|s| !s.is_empty()).map(|t| format!("@{t}"));
        or_assign(&mut h.twitter, tw);
        or_assign(&mut h.telegram, p.telegram.clone());
        or_assign(&mut h.discord, p.discord.clone());
        if let Some(stage) = p.stage.as_deref().filter(|s| !s.is_empty()) {
            h.objective = Some(format!("{stage}{}", if set(&h.objective) { format!(": {}", h.objective.as_deref().unwrap_or_default()) } else { String::new() }));
        }
        for f in &p.founders {
            if set(&f.handle) || set(&f.name) {
                h.founders.push(Founder {
                    name: f.name.clone(),
                    handle: if set(&f.handle) { Some(format!("@{}", handle(f.handle.as_deref()).unwrap_or_else(|| "null".into()))) } else { None },
                    role: f.role.clone(),
                    source: "web-grounded".into(),
                });
            }
        }
        let mut sources = h.sources.clone();
        sources.push("gemini-search".into());
        sources.extend(cites.iter().take(3).cloned());
        let mut uniq: Vec<String> = Vec::new();
        for s in sources {
            if !uniq.contains(&s) {
                uniq.push(s);
            }
        }
        h.sources = uniq;
        let k = h.name.to_lowercase();
        match by_name.iter_mut().find(|(kk, _)| *kk == k) {
            Some(slot) => slot.1 = h,
            None => by_name.push((k, h)),
        }
    }
    by_name.into_iter().map(|(_, h)| h).collect()
}

/* ---------- orchestration ---------- */

/// `scout(db, niche, objective?, limit = 8)`
pub async fn scout(db: &Db, niche: &str, objective: Option<&str>, limit: usize) -> Result<Vec<ScoutHit>> {
    let mut results: Vec<ScoutHit> = Vec::new();
    let half = (limit as f64 / 2.0).ceil() as i64;
    for name in ["github", "coingecko", "defillama", "showhn"] {
        let got = match name {
            "github" => from_git_hub(niche, half).await,
            "coingecko" => from_coin_gecko(niche, half).await,
            "defillama" => from_defi_llama(niche, half).await,
            _ => from_show_hn(niche, half).await,
        };
        match got {
            Ok(v) => results.extend(v),
            Err(e) => warn!(source = name, err = %e, "scout source failed"),
        }
    }
    // merge by name
    let mut merged: Vec<(String, ScoutHit)> = Vec::new();
    for h in results {
        let k = h.name.to_lowercase();
        let Some((_, cur)) = merged.iter_mut().find(|(kk, _)| *kk == k) else {
            merged.push((k, h));
            continue;
        };
        or_assign(&mut cur.url, h.url);
        or_assign(&mut cur.twitter, h.twitter);
        or_assign(&mut cur.telegram, h.telegram);
        or_assign(&mut cur.discord, h.discord);
        or_assign(&mut cur.github, h.github);
        or_assign(&mut cur.objective, h.objective);
        cur.founders.extend(h.founders);
        let mut uniq = cur.sources.clone();
        for s in h.sources {
            if !uniq.contains(&s) {
                uniq.push(s);
            }
        }
        cur.sources = uniq;
    }
    let enriched = enrich_with_search(niche, objective, merged.into_iter().map(|(_, h)| h).collect()).await;
    for h in &enriched {
        db.exec(
            "INSERT INTO scout_results (niche, name, url, twitter, telegram, discord, github, founders, objective, sources, raw) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)
       ON CONFLICT (niche, name) DO UPDATE SET url=COALESCE(EXCLUDED.url, scout_results.url), twitter=COALESCE(EXCLUDED.twitter, scout_results.twitter), telegram=COALESCE(EXCLUDED.telegram, scout_results.telegram),
         discord=COALESCE(EXCLUDED.discord, scout_results.discord), github=COALESCE(EXCLUDED.github, scout_results.github), founders=EXCLUDED.founders, objective=COALESCE(EXCLUDED.objective, scout_results.objective), sources=EXCLUDED.sources",
            params![
                niche.to_lowercase(),
                h.name.clone(),
                h.url.clone(),
                h.twitter.clone(),
                h.telegram.clone(),
                h.discord.clone(),
                h.github.clone(),
                Value::Array(h.founders.iter().map(founder_json).collect()).to_string(),
                h.objective.clone(),
                h.sources.clone(),
                h.raw.clone().unwrap_or_else(|| json!({})).to_string()
            ],
        )
        .await?;
    }
    Ok(enriched)
}

/// `fmtHit(h)`: h is a ScoutHit or a scout_hits row as JSON.
pub fn fmt_hit(h: &Value) -> String {
    let socials = ["url", "twitter", "telegram", "discord", "github"].iter().filter_map(|k| h.get(*k).filter(|v| truthy(v))).map(|v| js_str(Some(v))).collect::<Vec<_>>().join(", ");
    let founders_v: Vec<Value> = match h.get("founders") {
        Some(Value::String(s)) => serde_json::from_str::<Value>(s).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default(),
        Some(Value::Array(a)) => a.clone(),
        _ => vec![],
    };
    let key = |f: &Value| nn(f.get("handle")).or_else(|| f.get("name")).cloned();
    let mut founders: Vec<String> = Vec::new();
    for (i, f) in founders_v.iter().enumerate() {
        if founders_v.iter().position(|x| key(x) == key(f)) != Some(i) {
            continue;
        }
        if founders.len() >= 4 {
            break;
        }
        let name = nn(f.get("name")).map(|v| js_str(Some(v))).unwrap_or_default();
        let handle = match f.get("handle") {
            Some(v) if truthy(v) => {
                let hs = js_str(Some(v));
                format!(" {}{}", js_re!(r"^gh:").replace(&hs, ""), if js_re!(r"^gh:").test(&hs) { " on GitHub" } else { "" })
            }
            _ => String::new(),
        };
        let role = match f.get("role") {
            Some(v) if truthy(v) => format!(" ({})", js_str(Some(v))),
            _ => String::new(),
        };
        founders.push(js_trim(&format!("{name}{handle}{role}")).to_string());
    }
    let founders = founders.join(", ");
    let what = match h.get("objective") {
        Some(v) if truthy(v) => format!(", {}", js_slice(&js_re!(r"\s*·\s*", "g").replace(&js_str(Some(v)), ": "), 0, Some(90))),
        _ => String::new(),
    };
    format!(
        "{}{what}\n{}{}",
        js_str(h.get("name")),
        if socials.is_empty() { "No socials found yet".to_string() } else { socials },
        if founders.is_empty() { String::new() } else { format!("\nPeople: {founders}") }
    )
}

pub async fn unseen_for_watches(db: &Db, user_id: i64, limit: i64) -> Result<Vec<Row>> {
    db.query(
        "SELECT r.* FROM scout_results r JOIN scout_watches w ON w.user_id=$1 AND w.active AND w.niche=r.niche
     WHERE NOT EXISTS (SELECT 1 FROM scout_seen s WHERE s.user_id=$1 AND s.result_id=r.id) ORDER BY r.first_seen DESC LIMIT $2",
        params![user_id, limit],
    )
    .await
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    let find = Action::new("scout.find", 1, r#"Find new/upcoming projects in a niche (e.g. 'payments on base', 'ai agents', 'fintech africa', 'devtools', 'perps on hyperliquid') with official socials and founders' public handles. `objective` tells the ranking what the user wants (partner, hire, invest, sponsor, apply, learn). Leave niche empty if the user didn't name one; the bot will ask."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"niche":{"type":"string","minLength":2},"objective":{"type":"string"},"limit":{"type":"integer","minimum":1,"maximum":15}}}"#)
        .needs(|args, _ctx| async move {
            if !args.get("niche").is_some_and(truthy) {
                let obj = match args.get("objective").and_then(Value::as_str) {
                    Some(o) if !o.is_empty() => format!(", for {o}"),
                    _ => String::new(),
                };
                return Ok(Some(Ask::new("niche", format!("Which niche should I scout? Something like \"payments on base\", \"ai agents\" or \"fintech in africa\"{obj}."))));
            }
            Ok(None)
        })
        .run(|a, ctx| async move {
            let niche = a.get("niche").and_then(Value::as_str).unwrap_or_default().to_string();
            let objective = a.get("objective").and_then(Value::as_str).map(str::to_string);
            let limit = a.get("limit").and_then(Value::as_i64).unwrap_or(8);
            let hits = scout(&ctx.db, &niche, objective.as_deref(), limit as usize).await?;
            if hits.is_empty() {
                return Ok(ActionResult::reply(format!("I couldn't surface anything for \"{niche}\". Try a broader phrase, or a different angle on it.")));
            }
            let rows = ctx.db.query("SELECT * FROM scout_results WHERE niche=$1 AND NOT EXISTS (SELECT 1 FROM scout_seen s WHERE s.user_id=$2 AND s.result_id=scout_results.id) ORDER BY first_seen DESC LIMIT $3", params![niche.to_lowercase(), ctx.user.id, limit]).await?;
            for r in &rows {
                ctx.db.exec("INSERT INTO scout_seen (user_id, result_id) VALUES ($1,$2) ON CONFLICT DO NOTHING", params![ctx.user.id, r.int("id")]).await?;
            }
            let shown: Vec<Value> = if !rows.is_empty() { rows.iter().map(Row::to_json).collect() } else { hits.iter().take(limit.max(0) as usize).map(hit_json).collect() };
            let body = shown.iter().map(fmt_hit).collect::<Vec<_>>().join("\n\n");
            let note = if config().gemini_key.is_empty() { "\n\nThis run used GitHub, CoinGecko, DefiLlama and Show HN only. With web search switched on, I also look for founders' handles." } else { "" };
            let obj = match &objective {
                Some(o) if !o.is_empty() => format!(", picked for {o}"),
                _ => String::new(),
            };
            let head = format!("{} in {niche}{obj}, newest first.", if shown.len() == 1 { "One project".to_string() } else { format!("{} projects", shown.len()) });
            Ok(ActionResult::reply(format!("{head}\n\n{body}{note}\n\nSay \"draft outreach to <project>\" and I'll write the first message for you to send.")))
        });

    let watch = Action::new("scout.watch", 1, r#"Keep scouting a niche every 12h and put new projects in the digest. Leave niche empty if the user didn't name one; the bot will ask."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"niche":{"type":"string","minLength":2},"objective":{"type":"string"}}}"#)
        .needs(|args, _ctx| async move {
            if !args.get("niche").is_some_and(truthy) {
                return Ok(Some(Ask::new("niche", "Which niche should I keep watching? Something like \"devtools on ethereum\" or \"ai agents\".")));
            }
            Ok(None)
        })
        .run(|a, ctx| async move {
            let niche = a.get("niche").and_then(Value::as_str).unwrap_or_default().to_string();
            let objective = a.get("objective").and_then(Value::as_str).map(str::to_string);
            let r = ctx.db.one("INSERT INTO scout_watches (user_id, niche, objective) VALUES ($1,$2,$3) ON CONFLICT (user_id, niche) DO UPDATE SET objective=EXCLUDED.objective, active=true RETURNING id", params![ctx.user.id, niche.to_lowercase(), objective.clone()]).await?;
            let obj = match &objective {
                Some(o) if !o.is_empty() => format!(" for {o}"),
                _ => String::new(),
            };
            let rid = r.map(|r| r.int("id")).unwrap_or_default();
            Ok(ActionResult::reply(format!("I'll keep scouting {niche}{obj} twice a day. New projects land in your morning brief.")).with_undo(json!({ "id": rid })))
        })
        .undo(|p, ctx| async move {
            ctx.db.exec("UPDATE scout_watches SET active=false WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Stopped scouting that niche.".to_string())
        });

    let outreach = Action::new("scout.draft_outreach", 1, r#"Draft a short outreach message to a scouted project or person, for the user to send themselves. Give the project name and what the user wants."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"project":{"type":"string"},"ask":{"type":"string"}},"required":["project","ask"]}"#)
        .run(|args, ctx| async move {
            let project = args["project"].as_str().unwrap_or_default().to_string();
            let ask = args["ask"].as_str().unwrap_or_default().to_string();
            let row = ctx.db.one("SELECT * FROM scout_results WHERE name ILIKE $1 ORDER BY first_seen DESC LIMIT 1", params![format!("%{project}%")]).await?;
            let truthy_col = |r: &Row, c: &str| r.str(c).filter(|s| !s.is_empty());
            let who = match &row {
                Some(r) => format!(
                    "{}{}{}",
                    r.string("name"),
                    truthy_col(r, "twitter").map(|t| format!(" ({t})")).unwrap_or_default(),
                    truthy_col(r, "objective").map(|o| format!(", {o}")).unwrap_or_default()
                ),
                None => project.clone(),
            };
            let draft = crate::intent::model::draft_reply(&ctx.db, &ctx.user, &format!("Project: {who}\nWhat I want: {ask}"), Some("Write a 3 to 5 sentence first message: specific, one concrete ask, no flattery, no em dashes, signed with the user's first name. Output the message only.")).await?;
            let route = match row.as_ref().and_then(|r| truthy_col(r, "twitter")) {
                Some(t) => format!("Send it as a public reply or a DM to {t}."),
                None => "Send it through their public channel or the contact on their site.".to_string(),
            };
            let msg = draft.unwrap_or_else(|| format!("Hi, I'm {}. {ask}. [add one specific line about their project]", ctx.user.name.as_deref().unwrap_or("[name]"))).replace("```", "");
            let name = row.as_ref().and_then(|r| r.str("name")).unwrap_or(project);
            Ok(ActionResult::reply(format!("Here's a first message for {name}. Edit it before you send:\n\n```\n{msg}\n```\n\n{route} In the UK, EU and Nigeria a personal email needs their consent first; a public reply doesn't.")))
        });

    on_job("poll_scout", |_job, deps| async move {
        let niches = deps.db.query("SELECT DISTINCT niche, objective FROM scout_watches WHERE active", params![]).await?;
        for n in &niches {
            let niche = n.string("niche");
            if let Err(e) = scout(&deps.db, &niche, n.str("objective").as_deref(), 8).await {
                warn!(niche = %niche, err = %e, "scout poll failed");
            }
        }
        Ok(())
    });

    crate::policy::registry::register(vec![find, watch, outreach]);
}
