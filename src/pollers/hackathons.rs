//! Port of `lifeline-ts/src/pollers/hackathons.ts` (244 lines of TypeScript).
//!
//! Hackathon pollers. Each returns normalised rows; `upsert_hacks` dedupes on
//! (source, external_id) and also on canonical URL across sources so the same
//! event seen on HackathonRadar and Devpost is one row.
//!
//! All three are best-effort against undocumented or semi-documented feeds:
//! a schema change breaks one source, not the bot. Failures are logged and
//! the next poll retries.

use crate::base::config::{config, env_opt};
use crate::base::scheduler::on_job;
use crate::prelude::*;

/// A normalised hackathon. `title`, `url` and `tags` keep whatever JSON the feed sent, as TypeScript did.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HackRow {
    pub source: String,
    pub external_id: String,
    pub title: Value,
    pub url: Value,
    pub deadline: Option<DateTime<Utc>>,
    pub starts_at: Option<DateTime<Utc>>,
    pub prize_usd: Option<f64>,
    pub registrations: Option<f64>,
    pub online: Option<bool>,
    pub tags: Vec<Value>,
    pub quality: Option<f64>,
    pub raw: Option<Value>,
}

const UA: &str = "lifeline-bot/0.1 (personal hackathon tracker)";

async fn get_json(url: &str, headers: &[(&str, &str)]) -> Result<Value> {
    let mut req = crate::base::http::client().get(url).header("user-agent", UA).header("accept", "application/json");
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let r = req.send().await?;
    if !r.status().is_success() {
        bail!("{url} → {}", r.status().as_u16());
    }
    Ok(r.json().await?)
}

async fn get_text(url: &str, name: &str) -> Result<String> {
    let r = crate::base::http::client().get(url).header("user-agent", UA).send().await?;
    if !r.status().is_success() {
        bail!("{name} {}", r.status().as_u16());
    }
    Ok(r.text().await?)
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

/// `a ?? b ?? c` over fields of a JSON object (missing and null both fall through).
fn nn<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().find_map(|k| v.get(*k).filter(|x| !x.is_null()))
}

/// The value of `a ?? b ?? c` as JSON (`undefined` comes back as None).
fn first(v: &Value, keys: &[&str]) -> Option<Value> {
    nn(v, keys).cloned()
}

/// `[...x]` for a JSON value: arrays spread their items, strings their characters, null/undefined
/// (after `?? []`) nothing; anything else is not iterable and throws.
fn spread(v: Option<&Value>) -> Result<Vec<Value>> {
    match v {
        None | Some(Value::Null) => Ok(vec![]),
        Some(Value::Array(a)) => Ok(a.clone()),
        Some(Value::String(s)) => Ok(s.chars().map(|c| Value::String(c.to_string())).collect()),
        Some(other) => bail!("{} is not iterable", js_str(Some(other))),
    }
}

/// `x.filter(Boolean).map(String)`
fn strings(items: Vec<Value>) -> Vec<Value> {
    items.into_iter().filter(truthy).map(|v| Value::String(js_str(Some(&v)))).collect()
}

/// `Array.isArray(data) ? data : data.k1 ?? data.k2 ?? ... ?? []`, which then must be an array.
fn list_of(data: &Value, keys: &[&str]) -> Result<Vec<Value>> {
    if let Value::Array(a) = data {
        return Ok(a.clone());
    }
    if data.is_null() {
        bail!("Cannot read properties of null (reading '{}')", keys.first().copied().unwrap_or_default());
    }
    match nn(data, keys) {
        None => Ok(vec![]),
        Some(Value::Array(a)) => Ok(a.clone()),
        Some(_) => bail!("items.map is not a function"),
    }
}

/// Canonical form of a URL: no query, no fragment, no trailing slash, lower case.
pub fn canon(url: &str) -> String {
    match url::Url::parse(url) {
        Ok(mut u) => {
            u.set_query(None);
            u.set_fragment(None);
            let s = u.to_string();
            s.strip_suffix('/').unwrap_or(&s).to_lowercase()
        }
        Err(_) => url.to_lowercase(),
    }
}

/// A loose number: numbers as they are, anything else with the non-digits stripped.
pub fn num(v: Option<&Value>) -> Option<f64> {
    match v {
        None | Some(Value::Null) => None,
        Some(Value::Number(n)) => n.as_f64(),
        Some(other) => {
            let m: String = js_str(Some(other)).chars().filter(|c| c.is_ascii_digit() || *c == '.').collect();
            if m.is_empty() { None } else { Some(js_number(&m)) }
        }
    }
}

/// `new Date(String(v))`, None for falsy input and invalid dates. RSS dates (RFC 2822) too.
pub fn date(v: Option<&Value>) -> Option<DateTime<Utc>> {
    let v = v.filter(|v| truthy(v))?;
    let s = js_str(Some(v));
    parse_js_date(&s).or_else(|| DateTime::parse_from_rfc2822(js_trim(&s)).ok().map(|d| d.with_timezone(&Utc)))
}

/// V8's legacy month words: the first three letters decide.
fn month_of(word: &str) -> Option<u32> {
    let w = word.to_lowercase();
    let p = w.get(..3)?;
    ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"].iter().position(|m| *m == p).map(|i| i as u32 + 1)
}

/// "Oct 01 - Nov 30, 2026" → end date, best effort.
pub fn parse_devpost_date(s: Option<&str>) -> Option<DateTime<Utc>> {
    let s = s.filter(|s| !s.is_empty())?;
    let m = js_re!(r"-\s*([A-Za-z]{3,9}\s+\d{1,2},?\s+\d{4})").exec(s).or_else(|| js_re!(r"([A-Za-z]{3,9}\s+\d{1,2},?\s+\d{4})\s*$").exec(s))?;
    // `new Date(`${m[1]} 23:59:00 UTC`)`: month word, day, year, read at 23:59 UTC.
    let parts: Vec<String> = js_re!(r"[\s,]+").split(m.str(1)).into_iter().filter(|p| !p.is_empty()).collect();
    let (month, day, year) = (month_of(parts.first()?)?, parts.get(1)?.parse::<u32>().ok()?, parts.get(2)?.parse::<i32>().ok()?);
    if !(1..=31).contains(&day) {
        return None;
    }
    // A day past the month's end rolls into the next month, as Date does.
    let d = NaiveDate::from_ymd_opt(year, month, 1)? + chrono::Duration::days(i64::from(day) - 1);
    Some(Utc.from_utc_datetime(&d.and_hms_opt(23, 59, 0)?))
}

/// HackathonRadar: 51 platforms, quality score, API + webhooks. Needs a key.
pub async fn poll_hackathon_radar() -> Result<Vec<HackRow>> {
    let key = config().hackathon_radar_key.clone();
    if key.is_empty() {
        return Ok(vec![]);
    }
    let base = env_opt("HACKATHONRADAR_API_URL").unwrap_or_else(|| "https://www.hackathonradar.com/api/v1/hackathons".into());
    let bearer = format!("Bearer {key}");
    let data = get_json(&format!("{base}?status=open&limit=200"), &[("authorization", &bearer), ("x-api-key", &key)]).await?;
    let items = list_of(&data, &["data", "hackathons", "items"])?;
    items
        .iter()
        .map(|h| {
            let online = match h.get("online") {
                Some(Value::Bool(b)) => Some(*b),
                _ if h.get("mode").is_some_and(truthy) => Some(js_re!("online|virtual|remote", "i").test(&js_str(h.get("mode")))),
                _ => None,
            };
            let mut tags = spread(nn(h, &["tags"]))?;
            tags.extend(spread(nn(h, &["categories"]))?);
            tags.push(h.get("platform").cloned().unwrap_or(Value::Null));
            Ok(HackRow {
                source: "hackathonradar".into(),
                external_id: js_str(nn(h, &["id", "slug", "url"]).or(h.get("url"))),
                title: first(h, &["name"]).or_else(|| h.get("title").cloned()).unwrap_or(Value::Null),
                url: first(h, &["url", "link"]).or_else(|| h.get("website").cloned()).unwrap_or(Value::Null),
                deadline: date(nn(h, &["submission_deadline", "deadline", "ends_at"]).or(h.get("end_date"))),
                starts_at: date(nn(h, &["starts_at"]).or(h.get("start_date"))),
                prize_usd: num(nn(h, &["prize_total_usd", "prize_usd"]).or(h.get("prize"))),
                registrations: num(nn(h, &["participants"]).or(h.get("registrations"))),
                online,
                tags: strings(tags),
                quality: num(nn(h, &["quality_score"]).or(h.get("score"))),
                raw: Some(h.clone()),
            })
        })
        .collect()
}

/// Devpost: public JSON behind the listing page.
pub async fn poll_devpost() -> Result<Vec<HackRow>> {
    if !config().enable_devpost {
        return Ok(vec![]);
    }
    let mut out: Vec<HackRow> = Vec::new();
    for page in 1..=3 {
        let data = get_json(&format!("https://devpost.com/api/hackathons?status[]=open&page={page}"), &[]).await?;
        let items = match nn(&data, &["hackathons"]) {
            None => vec![],
            Some(Value::Array(a)) => a.clone(),
            Some(_) => vec![],
        };
        if items.is_empty() {
            break;
        }
        for h in &items {
            let dl = match h.get("submission_period_dates") {
                Some(v) if truthy(v) => parse_devpost_date(Some(&js_str(Some(v)))),
                _ => None,
            };
            let prize = match h.get("prize_amount") {
                Some(Value::String(s)) => Some(Value::String(js_re!(r"<[^>]+>", "g").replace(s, ""))),
                other => other.cloned(),
            };
            let location = h.get("displayed_location").and_then(|l| l.get("location")).filter(|l| truthy(l));
            let themes = spread(nn(h, &["themes"]))?;
            out.push(HackRow {
                source: "devpost".into(),
                external_id: js_str(nn(h, &["id"]).or(h.get("url"))),
                title: h.get("title").cloned().unwrap_or(Value::Null),
                url: h.get("url").cloned().unwrap_or(Value::Null),
                deadline: dl,
                prize_usd: num(prize.as_ref()),
                registrations: num(h.get("registrations_count")),
                online: location.map(|l| js_re!("online", "i").test(&js_str(Some(l)))),
                tags: themes.into_iter().map(|t| nn(&t, &["name"]).cloned().unwrap_or(t)).filter(truthy).collect(),
                raw: Some(h.clone()),
                ..Default::default()
            });
        }
    }
    Ok(out)
}

/// Superteam Earn: undocumented /api/listings with deadline, reward, token, agentAccess.
pub async fn poll_superteam() -> Result<Vec<HackRow>> {
    if !config().enable_superteam {
        return Ok(vec![]);
    }
    let data = get_json("https://earn.superteam.fun/api/listings?type=hackathon,bounty&status=open&take=100", &[]).await?;
    let items = list_of(&data, &["data", "listings"])?;
    items
        .iter()
        .filter(|l| !l.get("isWinnersAnnounced").is_some_and(truthy))
        .map(|l| {
            let sponsor = l.get("sponsor").and_then(|s| s.get("name")).filter(|n| truthy(n));
            let submissions = l.get("_count").and_then(|c| c.get("Submission")).filter(|v| !v.is_null()).or(l.get("submissionCount"));
            let mut tags = vec![json!("solana"), l.get("type").cloned().unwrap_or(Value::Null), l.get("agentAccess").cloned().unwrap_or(Value::Null)];
            tags.extend(spread(nn(l, &["skills"]))?.into_iter().map(|s| nn(&s, &["skills"]).cloned().unwrap_or(s)));
            Ok(HackRow {
                source: "superteam".into(),
                external_id: js_str(nn(l, &["id"]).or(l.get("slug"))),
                title: Value::String(format!("{}{}", js_str(l.get("title")), sponsor.map(|n| format!(" by {}", js_str(Some(n)))).unwrap_or_default())),
                url: Value::String(format!("https://earn.superteam.fun/listing/{}", js_str(l.get("slug")))),
                deadline: date(l.get("deadline")),
                prize_usd: num(nn(l, &["usdValue"]).or(l.get("rewardAmount"))),
                registrations: num(submissions),
                online: Some(true),
                tags: strings(tags),
                raw: Some(l.clone()),
                ..Default::default()
            })
        })
        .collect()
}

/// One ETHGlobal event found anywhere in the page's Next.js data.
fn walk_eth(o: &Value, out: &mut Vec<HackRow>) {
    match o {
        Value::Array(a) => a.iter().for_each(|x| walk_eth(x, out)),
        Value::Object(m) => {
            let t = |k: &str| m.get(k).is_some_and(truthy);
            if t("slug") && t("name") && (t("startTime") || t("start_time") || t("startsAt")) {
                let ty = m.get("type");
                out.push(HackRow {
                    source: "ethglobal".into(),
                    external_id: js_str(m.get("slug")),
                    title: Value::String(format!("ETHGlobal {}", js_str(m.get("name")))),
                    url: Value::String(format!("https://ethglobal.com/events/{}", js_str(m.get("slug")))),
                    starts_at: date(nn(o, &["startTime", "start_time"]).or(m.get("startsAt"))),
                    deadline: date(nn(o, &["endTime", "end_time"]).or(m.get("endsAt"))),
                    online: if ty.is_some_and(truthy) { Some(js_re!("online|async", "i").test(&js_str(ty))) } else { None },
                    tags: ["ethereum".to_string(), "ethglobal".to_string(), match ty.filter(|v| !v.is_null()) { Some(v) => js_str(Some(v)), None => String::new() }]
                        .into_iter()
                        .filter(|s| !s.is_empty())
                        .map(Value::String)
                        .collect(),
                    raw: Some(o.clone()),
                    ..Default::default()
                });
            }
            m.values().for_each(|x| walk_eth(x, out));
        }
        _ => {}
    }
}

/// ETHGlobal: events page carries Next.js data with upcoming events.
pub async fn poll_eth_global() -> Result<Vec<HackRow>> {
    if !config().enable_ethglobal {
        return Ok(vec![]);
    }
    let html = get_text("https://ethglobal.com/events", "ethglobal").await?;
    let mut out: Vec<HackRow> = Vec::new();
    // Prefer embedded JSON (__NEXT_DATA__ or RSC payload); fall back to anchors.
    if let Some(m) = js_re!(r#"<script id="__NEXT_DATA__"[^>]*>([\s\S]*?)<\/script>"#).exec(&html)
        && let Ok(v) = serde_json::from_str::<Value>(m.str(1))
    {
        walk_eth(&v, &mut out);
    }
    if out.is_empty() {
        let doc = scraper::Html::parse_document(&html);
        if let Ok(sel) = scraper::Selector::parse("a[href^='/events/']") {
            for a in doc.select(&sel) {
                let href = a.value().attr("href").unwrap_or_default().to_string();
                let slug = href.split('/').nth(2).unwrap_or_default().to_string();
                let text: String = a.text().collect();
                let title = js_trim(&js_re!(r"\s+", "g").replace(&text, " ")).to_string();
                if !slug.is_empty() && !title.is_empty() && !out.iter().any(|o| o.external_id == slug) {
                    out.push(HackRow {
                        source: "ethglobal".into(),
                        external_id: slug,
                        title: Value::String(format!("ETHGlobal {}", js_slice(&title, 0, Some(80)))),
                        url: Value::String(format!("https://ethglobal.com{href}")),
                        tags: vec![json!("ethereum"), json!("ethglobal")],
                        ..Default::default()
                    });
                }
            }
        }
    }
    Ok(out)
}

/// Colosseum: blog RSS; announcements name the window, winners posts close them.
pub async fn poll_colosseum() -> Result<Vec<HackRow>> {
    if !config().enable_colosseum {
        return Ok(vec![]);
    }
    let xml = get_text("https://blog.colosseum.com/rss/", "colosseum").await?;
    let mut out: Vec<HackRow> = Vec::new();
    for item in xml.split("<item>").skip(1) {
        let title = js_re!(r"<title>(?:<!\[CDATA\[)?(.*?)(?:\]\]>)?<\/title>").exec(item).and_then(|m| m.s(1)).unwrap_or_default();
        let link = js_re!(r"<link>(.*?)<\/link>").exec(item).and_then(|m| m.s(1)).unwrap_or_default();
        let publ = js_re!(r"<pubDate>(.*?)<\/pubDate>").exec(item).and_then(|m| m.s(1));
        if !js_re!("hackathon|sprint|eternal", "i").test(&title) || js_re!("winners", "i").test(&title) {
            continue;
        }
        out.push(HackRow {
            source: "colosseum".into(),
            external_id: link.clone(),
            title: Value::String(title),
            url: Value::String(link),
            starts_at: date(publ.map(Value::String).as_ref()),
            online: Some(true),
            tags: vec![json!("solana"), json!("colosseum")],
            ..Default::default()
        });
    }
    Ok(out)
}

/// Hack Club: public JSON. Mostly high-school events; off by default.
pub async fn poll_hack_club() -> Result<Vec<HackRow>> {
    if !config().enable_hackclub {
        return Ok(vec![]);
    }
    let data = get_json("https://hackathons.hackclub.com/api/events/upcoming", &[]).await?;
    let items = data.as_array().cloned().unwrap_or_default();
    Ok(items
        .iter()
        .map(|h| HackRow {
            source: "hackclub".into(),
            external_id: js_str(nn(h, &["id"]).or(h.get("website"))),
            title: h.get("name").cloned().unwrap_or(Value::Null),
            url: h.get("website").cloned().unwrap_or(Value::Null),
            starts_at: date(h.get("start")),
            deadline: date(h.get("end")),
            online: Some(h.get("virtual") == Some(&Value::Bool(true)) || h.get("hybrid") == Some(&Value::Bool(true))),
            tags: vec![json!("student"), json!(if h.get("virtual").is_some_and(truthy) { "online" } else { "in-person" })],
            raw: Some(h.clone()),
            ..Default::default()
        })
        .collect())
}

pub async fn upsert_hacks(db: &Db, rows: &[HackRow]) -> Result<i64> {
    let mut fresh = 0;
    for r in rows {
        if !truthy(&r.title) || !truthy(&r.url) {
            continue;
        }
        let c = canon(&js_str(Some(&r.url)));
        let dupe = db.one("SELECT id FROM hackathons WHERE canonical_url=$1 AND source<>$2 LIMIT 1", params![c.clone(), r.source.clone()]).await?;
        if let Some(dupe) = dupe {
            // Same event already known from another source: enrich missing fields, don't create a second row.
            db.exec(
                "UPDATE hackathons SET last_seen=now(), prize_usd=COALESCE(prize_usd,$2), registrations=COALESCE(registrations,$3), quality=COALESCE(quality,$4), deadline=COALESCE(deadline,$5) WHERE id=$1",
                params![dupe.int("id"), r.prize_usd, r.registrations, r.quality, r.deadline],
            )
            .await?;
            continue;
        }
        let res = db
            .query(
                "INSERT INTO hackathons (source, external_id, title, url, canonical_url, deadline, starts_at, prize_usd, registrations, online, tags, quality, raw)
       VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)
       ON CONFLICT (source, external_id) DO UPDATE SET title=EXCLUDED.title, deadline=COALESCE(EXCLUDED.deadline, hackathons.deadline),
         prize_usd=COALESCE(EXCLUDED.prize_usd, hackathons.prize_usd), registrations=COALESCE(EXCLUDED.registrations, hackathons.registrations),
         quality=COALESCE(EXCLUDED.quality, hackathons.quality), tags=EXCLUDED.tags, last_seen=now()
       RETURNING (xmax = 0) AS inserted",
                params![
                    r.source.clone(),
                    r.external_id.clone(),
                    &r.title,
                    &r.url,
                    c,
                    r.deadline,
                    r.starts_at,
                    r.prize_usd,
                    r.registrations,
                    r.online,
                    P::from(&Value::Array(r.tags.clone())),
                    r.quality,
                    P::json(r.raw.as_ref().unwrap_or(&json!({})))
                ],
            )
            .await?;
        if res.first().is_some_and(|x| x.flag("inserted")) {
            fresh += 1;
        }
    }
    Ok(fresh)
}

pub async fn poll_all(db: &Db) -> Result<Map<String, Value>> {
    let mut result = Map::new();
    for name in ["hackathonradar", "devpost", "superteam", "ethglobal", "colosseum", "hackclub"] {
        let rows = match name {
            "hackathonradar" => poll_hackathon_radar().await,
            "devpost" => poll_devpost().await,
            "superteam" => poll_superteam().await,
            "ethglobal" => poll_eth_global().await,
            "colosseum" => poll_colosseum().await,
            _ => poll_hack_club().await,
        };
        let done = match rows {
            Ok(rows) => upsert_hacks(db, &rows).await,
            Err(e) => Err(e),
        };
        match done {
            Ok(n) => {
                result.insert(name.into(), json!(n));
            }
            Err(e) => {
                result.insert(name.into(), Value::String(format!("error: {e}")));
                warn!(source = name, err = %e, "poller failed");
            }
        }
    }
    Ok(result)
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    on_job("poll_hackathons", |_job, deps| async move {
        let r = poll_all(&deps.db).await?;
        let r = Value::Object(r);
        info!(result = %r, "hackathon poll");
        Ok(())
    });
}
