//! Port of `lifeline-ts/src/modules/features/tech/watch.ts` (557 lines of TypeScript).
//!
//! Dev watches: uptime (with TLS certificate and domain expiry), GitHub releases / CI / mentions,
//! package releases on npm, PyPI and crates.io, and service status pages.
//! Polled by system jobs; everything they find goes through the outbox in shared.rs, merged.
#![allow(unused_imports)]

use super::shared::*;
use crate::base::plugins::{add_capability, add_cues, add_examples, add_rules, add_schema, add_system_job};
use crate::base::safefetch::{check_public, public_fetch, safe_lookup, FetchInit};
use crate::base::scheduler::{on_job, SchedulerDeps};
use crate::prelude::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Mutex;

macro_rules! repo {
    () => {
        r"((?:https?:\/\/)?(?:github\.com\/)?[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+)"
    };
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    add_schema("CREATE TABLE IF NOT EXISTS tech_monitors (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), url TEXT NOT NULL, host TEXT NOT NULL, active BOOLEAN NOT NULL DEFAULT true, fails INT NOT NULL DEFAULT 0, first_fail_at TIMESTAMPTZ, down_since TIMESTAMPTZ, last_status TEXT, last_checked TIMESTAMPTZ, cert_expires TIMESTAMPTZ, cert_warned INT, domain_expires TIMESTAMPTZ, domain_warned INT, expiry_checked TIMESTAMPTZ, created_at TIMESTAMPTZ DEFAULT now(), UNIQUE (user_id, url))");
    add_schema("CREATE TABLE IF NOT EXISTS tech_gh (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), repo TEXT NOT NULL, kind TEXT NOT NULL, last_seen TEXT, login TEXT, checked_at TIMESTAMPTZ, active BOOLEAN NOT NULL DEFAULT true, created_at TIMESTAMPTZ DEFAULT now(), UNIQUE (user_id, repo, kind))");
    add_schema("CREATE TABLE IF NOT EXISTS tech_pkgs (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), registry TEXT NOT NULL, name TEXT NOT NULL, last_version TEXT, active BOOLEAN NOT NULL DEFAULT true, created_at TIMESTAMPTZ DEFAULT now(), UNIQUE (user_id, registry, name))");
    add_schema("CREATE TABLE IF NOT EXISTS tech_status (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), service TEXT NOT NULL, name TEXT NOT NULL, url TEXT NOT NULL, kind TEXT NOT NULL, seen JSONB NOT NULL DEFAULT '{}'::jsonb, active BOOLEAN NOT NULL DEFAULT true, created_at TIMESTAMPTZ DEFAULT now(), UNIQUE (user_id, service))");

    on_job("tech_uptime", |_job, deps| async move {
        let rows = deps.db.query("SELECT * FROM tech_monitors WHERE active ORDER BY last_checked NULLS FIRST LIMIT 300", params![]).await?;
        let now = Utc::now();
        check_monitors(&deps, rows, now).await
    });
    on_job("tech_expiry", |_job, deps| async move { check_expiry(&deps, Utc::now()).await });
    on_job("tech_github", |_job, deps| async move { check_github(&deps, Utc::now()).await });
    on_job("tech_packages", |_job, deps| async move { check_packages(&deps, Utc::now()).await });
    on_job("tech_status", |_job, deps| async move { check_status(&deps, Utc::now()).await });

    crate::policy::registry::register(vec![monitor_watch(), github_watch(), package_watch(), status_watch(), status_now()]);

    /* ---------- jobs, words, cards ---------- */

    add_system_job("tech_uptime", "2,7,12,17,22,27,32,37,42,47,52,57 * * * *");
    add_system_job("tech_expiry", "19 5 * * *");
    add_system_job("tech_github", "6,16,26,36,46,56 * * * *");
    add_system_job("tech_packages", "29 */3 * * *");
    add_system_job("tech_status", "4,14,24,34,44,54 * * * *");

    let gh = |what: &'static str| move |m: &Caps| Some(Intent::new("github.watch", obj! { "repo" => m.s(1), "what" => what }));
    add_rules(vec![
        rule(js_re!(r"^(?:watch|follow)\s+(?:https?:\/\/)?(?:www\.)?github\.com\/([A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+?)\/?$", "i"), gh("releases")),
        rule(js_re!(r"^watch\s+(?:the\s+)?(?:repo\s+)?(?!(?:tv|telly|netflix|youtube|movies?|films?|shows?|series|anime|football|games?)\/)([A-Za-z0-9_-][A-Za-z0-9_.-]*\/[A-Za-z0-9_.-]+)$", "i"), gh("releases")),
        rule(js_re!(r"^(?:watch|monitor|keep an eye on|uptime(?: monitor)?(?: for)?)\s+(https?:\/\/\S+|(?!\S+\.(?:eth|sol)$)(?:www\.)?[a-z0-9-]+(?:\.[a-z0-9-]+)*\.[a-z]{2,}(?:\/\S*)?)(?:\s+for (?:me|downtime|uptime))?$", "i"), |m| {
            Some(Intent::new("monitor.watch", obj! { "url" => m.s(1) }))
        }),
        rule(js_re!(r"^(?:tell me|let me know|alert me|ping me)\s+(?:when|if)\s+(https?:\/\/\S+|[a-z0-9-]+(?:\.[a-z0-9-]+)*\.[a-z]{2,})\s+(?:goes |is |gets )?down$", "i"), |m| {
            Some(Intent::new("monitor.watch", obj! { "url" => m.s(1) }))
        }),
        rule(js_re!(concat!(r"^(?:watch|follow|track)\s+(?:the\s+)?(?:new\s+)?releases\s+(?:of|for|on|from)\s+", repo!(), r"$"), "i"), gh("releases")),
        rule(js_re!(concat!(r"^(?:watch|follow)\s+", repo!(), r"\s+releases$"), "i"), gh("releases")),
        rule(
            js_re!(concat!(r"^(?:tell me|let me know|alert me|ping me|notify me)\s+(?:when|if)\s+(?:the\s+)?(?:ci|build|builds|actions|github actions|checks|tests)\s+(?:fails?|breaks?|goes red|is red)\s+(?:on|in|for)\s+", repo!(), r"$"), "i"),
            gh("ci"),
        ),
        rule(js_re!(concat!(r"^(?:watch|monitor)\s+(?:the\s+)?(?:ci|builds|actions)\s+(?:on|of|for)\s+", repo!(), r"$"), "i"), gh("ci")),
        rule(
            js_re!(concat!(r"^(?:watch|tell me about)\s+(?:issues|prs|pull requests|issues and prs)?\s*(?:mentioning me|that mention me|mentions(?: of me)?)\s+(?:in|on)\s+", repo!(), r"$"), "i"),
            gh("mentions"),
        ),
        rule(js_re!(r"^(?:watch|follow|track)\s+(?:the\s+)?(npm|pypi|pip|crates?|cargo|crates\.io)\s+(?:package\s+|crate\s+)?(@?[\w.-]+(?:\/[\w.-]+)?)$", "i"), |m| {
            Some(Intent::new("package.watch", obj! { "registry" => registry_of(m.str(1)).map(Value::from).unwrap_or(Value::Null), "name" => m.s(2) }))
        }),
        rule(js_re!(r"^(?:watch|follow|track)\s+(@?[\w.-]+(?:\/[\w.-]+)?)\s+on\s+(npm|pypi|crates(?:\.io)?|cargo)$", "i"), |m| {
            Some(Intent::new("package.watch", obj! { "registry" => registry_of(m.str(2)).map(Value::from).unwrap_or(Value::Null), "name" => m.s(1) }))
        }),
        rule(js_re!(r"^(?:watch|follow|track)\s+(?:the\s+)?status\s+(?:page\s+)?(?:of|for)\s+(.+)$", "i"), |m| {
            Some(Intent::new("status.watch", obj! { "services" => svc_list(m.str(1)) }))
        }),
        rule(js_re!(r"^(?:watch|follow)\s+(.+?)\s+status(?: pages?)?$", "i"), |m| Some(Intent::new("status.watch", obj! { "services" => svc_list(m.str(1)) }))),
        rule(
            js_re!(r"^(?:is|are)\s+(github|vercel|cloudflare|openai|anthropic|discord|npm|netlify|digitalocean|twilio|supabase|bitbucket|circleci|coinbase|claude|chatgpt)\s+(?:down|up|having (?:issues|problems|an outage)|ok|okay)(?:\s+(?:right\s+)?now)?\??$", "i"),
            |m| Some(Intent::new("status.now", obj! { "service" => m.s(1) })),
        ),
        rule(js_re!(r"^(?:status of|check status of|check the status of)\s+(\S+)\??$", "i"), |m| Some(Intent::new("status.now", obj! { "service" => m.s(1) }))),
    ]);
    add_examples("monitor.watch", &["watch https://mysite.com", "monitor example.org", "uptime monitor for shop.example.co.uk", "tell me when mysite.com goes down"]);
    add_examples("github.watch", &["watch releases of vercel/next.js", "tell me when CI fails on myorg/myrepo", "watch issues mentioning me in owner/repo", "watch denoland/deno releases", "watch the ci on myorg/api"]);
    add_examples("package.watch", &["watch npm react", "watch pypi fastapi", "watch crates tokio", "watch @types/node on npm"]);
    add_examples("status.watch", &["watch status of GitHub, Vercel, Cloudflare, OpenAI", "watch the status of supabase", "follow cloudflare and discord status"]);
    add_examples("status.now", &["is github down", "is vercel down right now?", "status of openai"]);
    add_cues("monitor", &["uptime", "monitor", "website down", "site down", "is my site", "downtime", "certificate", "ssl", "domain expir"]);
    add_cues("github", &["github", "repo", "releases", "release", " ci ", "actions", "build fails", "pull request", "issues"]);
    add_cues("package", &["npm", "pypi", "crates", "cargo", "package", "new version", "release"]);
    add_cues("status", &["status page", "outage", "is github down", "is vercel down", "incident", "down right now", "status of"]);

    add_capability(
        card(
            "devwatch",
            "Site, repo and package watch",
            &["uptime", "website down", "monitor my site", "github releases", "ci fails", "npm", "pypi", "crates", "status page", "outage", "ssl certificate", "domain expiry"],
            "I watch your sites, repos and dependencies: an uptime check every 5 minutes with certificate and domain expiry warnings, GitHub releases and failed CI runs, new versions on npm, PyPI and crates.io, and status pages like GitHub, Vercel, Cloudflare and OpenAI.",
            &["watch https://mysite.com", "tell me when CI fails on myorg/myrepo", "watch npm react", "watch status of GitHub, Vercel, Cloudflare", "my watches"],
            "A site going down, a failed build or a big outage comes straight away, several in one message. Releases and new versions wait for your morning note. \"stop watching mysite.com\" ends any of them.",
            Some("Public repos work without a token; mentions and private repos need a GitHub token on the server."),
        ),
        "Work, code and crypto",
    );

    /* Flap counting, added after the table existed. */
    add_schema("ALTER TABLE tech_monitors ADD COLUMN IF NOT EXISTS alert_day TEXT");
    add_schema("ALTER TABLE tech_monitors ADD COLUMN IF NOT EXISTS alert_n INT NOT NULL DEFAULT 0");
}

fn svc_list(s: &str) -> Vec<String> {
    js_re!(r"\s*(?:,|\band\b|&)\s*").split(s).iter().map(|x| js_trim(x).to_string()).filter(|x| !x.is_empty()).collect()
}

/* =====================================================================
 * 1. Uptime, certificates and domains
 * ===================================================================== */

pub fn normalise_url(raw: &str) -> Result<url::Url> {
    let s = js_re!(r"[),.;]+$").replace(js_trim(raw), "");
    let full = if js_re!(r"^https?:\/\/", "i").test(&s) { s.clone() } else { format!("https://{s}") };
    let u = url::Url::parse(&full).map_err(|_| anyhow!("Invalid URL"))?;
    if !js_re!(r"^https?:$").test(&format!("{}:", u.scheme())) || !u.host_str().unwrap_or("").contains('.') {
        bail!("That doesn't look like a web address. Try something like https://mysite.com.");
    }
    Ok(u)
}

fn pretty_url(u: &str) -> String {
    let s = js_re!(r"^https?:\/\/").replace(u, "");
    js_re!(r"\/$").replace(&s, "")
}

/// The part of a host you register: example.co.uk, mysite.com.ng, mysite.com.
pub fn registrable(host: &str) -> String {
    let lower = host.to_lowercase();
    let h = js_re!(r"^www\.").replace(&lower, "");
    let parts: Vec<&str> = h.split('.').collect();
    let n = parts.len();
    if n > 2 && js_len(parts[n - 1]) == 2 && js_re!(r"^(?:co|com|net|org|gov|edu|ac|gob|or|ne|go|nic)$").test(parts[n - 2]) {
        return parts[n - 3..].join(".");
    }
    parts[n.saturating_sub(2)..].join(".")
}

fn is_up(status: u16) -> bool {
    status < 400 || status == 401 || status == 403 || status == 429
}

/// Why a fetch failed, in plain words (the TypeScript read the error's name, message and cause code).
fn why(e: &anyhow::Error) -> &'static str {
    let timed_out = e.chain().any(|c| c.downcast_ref::<reqwest::Error>().is_some_and(reqwest::Error::is_timeout)) || e.chain().any(|c| c.is::<tokio::time::error::Elapsed>());
    let text = format!("{e:#}");
    if timed_out || js_re!(r"timeout|abort|timed out", "i").test(&text) {
        return "no answer within 10 seconds";
    }
    if js_re!(r"ENOTFOUND|EAI_AGAIN|dns error|failed to lookup address|no such host|Name or service not known", "i").test(&text) {
        return "its name doesn't resolve";
    }
    if js_re!(r"CERT|SSL|TLS", "i").test(&text) {
        return "its certificate failed";
    }
    "the connection failed"
}

#[derive(Debug, Clone)]
pub struct Probe {
    pub up: bool,
    pub status: Option<u16>,
    pub ms: i64,
    pub reason: Option<String>,
}

async fn go(url: &str, method: &str) -> Result<u16> {
    let init = FetchInit { method: Some(method.into()), headers: vec![("user-agent".into(), UA.into())], body: None, timeout: Some(std::time::Duration::from_millis(10_000)) };
    let r = public_fetch(url, init, 5).await?;
    Ok(r.status().as_u16())
}

/// HEAD first, then GET if HEAD fails or isn't allowed. 10 seconds each.
pub async fn probe(url: &str) -> Probe {
    let t0 = now_ms();
    let mut status = go(url, "HEAD").await.ok();
    if status.is_none_or(|s| !is_up(s)) {
        match go(url, "GET").await {
            Ok(s) => status = Some(s),
            Err(e) => {
                let reason = if is_blocked(&e) { "it isn't on the public internet".to_string() } else { why(&e).to_string() };
                return Probe { up: false, status: None, ms: now_ms() - t0, reason: Some(reason) };
            }
        }
    }
    let s = status.unwrap_or(0);
    Probe { up: is_up(s), status: Some(s), ms: now_ms() - t0, reason: if is_up(s) { None } else { Some(format!("it answered {s}")) } }
}

/// Read a host's certificate expiry with a TLS handshake (no verification: an expired or self-signed
/// certificate still has a date worth reporting).
pub async fn tls_expiry(host: &str) -> Option<DateTime<Utc>> {
    let host = host.to_string();
    tokio::time::timeout(std::time::Duration::from_millis(10_000), async move {
        let ips = safe_lookup(&host).await.ok()?;
        let ip = *ips.first()?;
        let tcp = tokio::net::TcpStream::connect((ip, 443)).await.ok()?;
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let cfg = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .ok()?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(NoVerify))
            .with_no_client_auth();
        let name = rustls::pki_types::ServerName::try_from(host.clone()).ok()?;
        let tls = tokio_rustls::TlsConnector::from(Arc::new(cfg)).connect(name, tcp).await.ok()?;
        let der = tls.get_ref().1.peer_certificates()?.first()?.as_ref().to_vec();
        cert_not_after(&der)
    })
    .await
    .ok()
    .flatten()
}

#[derive(Debug)]
struct NoVerify;
impl rustls::client::danger::ServerCertVerifier for NoVerify {
    fn verify_server_cert(
        &self, _: &rustls::pki_types::CertificateDer<'_>, _: &[rustls::pki_types::CertificateDer<'_>], _: &rustls::pki_types::ServerName<'_>, _: &[u8], _: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, _: &[u8], _: &rustls::pki_types::CertificateDer<'_>, _: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }
    fn verify_tls13_signature(&self, _: &[u8], _: &rustls::pki_types::CertificateDer<'_>, _: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        rustls::crypto::aws_lc_rs::default_provider().signature_verification_algorithms.supported_schemes()
    }
}

/// One DER element: (tag, contents, what follows).
fn der(b: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let tag = *b.first()?;
    let l0 = *b.get(1)? as usize;
    let mut i = 2;
    let len = if l0 < 0x80 {
        l0
    } else {
        let n = l0 & 0x7f;
        if n == 0 || n > 4 {
            return None;
        }
        let mut l = 0usize;
        for _ in 0..n {
            l = (l << 8) | *b.get(i)? as usize;
            i += 1;
        }
        l
    };
    let body = b.get(i..i + len)?;
    Some((tag, body, &b[i + len..]))
}

/// The certificate's notAfter (what Node reports as `valid_to`).
fn cert_not_after(cert: &[u8]) -> Option<DateTime<Utc>> {
    let (_, c, _) = der(cert)?;
    let (_, tbs, _) = der(c)?;
    let (tag, _, mut rest) = der(tbs)?;
    if tag == 0xA0 {
        rest = der(rest)?.2; // serial after the explicit version
    }
    rest = der(rest)?.2; // signature algorithm
    rest = der(rest)?.2; // issuer
    let (_, validity, _) = der(rest)?;
    let (_, _, after) = der(validity)?;
    let (t, v, _) = der(after)?;
    let s = std::str::from_utf8(v).ok()?;
    let s = s.trim_end_matches('Z');
    let full = match t {
        0x17 => {
            let yy: i32 = s.get(0..2)?.parse().ok()?;
            format!("{}{}", if yy >= 50 { 1900 + yy } else { 2000 + yy }, s.get(2..)?)
        }
        0x18 => s.to_string(),
        _ => return None,
    };
    let full = if full.len() == 12 { format!("{full}00") } else { full };
    chrono::NaiveDateTime::parse_from_str(full.get(0..14)?, "%Y%m%d%H%M%S").ok().map(|d| Utc.from_utc_datetime(&d))
}

/// Registration expiry from RDAP (rdap.org redirects to the registry). Null when the registry has no RDAP.
pub async fn domain_expiry(domain: &str) -> Result<Option<DateTime<Utc>>> {
    let j = get_json(
        &format!("https://rdap.org/domain/{}", encode_uri_component(domain)),
        FetchOpts { headers: vec![("accept".into(), "application/rdap+json, application/json".into())], ..Default::default() },
    )
    .await?;
    let ev = arr(j.get("events")).iter().find(|e| jstr(e.get("eventAction")).to_lowercase() == "expiration");
    Ok(ev.and_then(|e| if jtruthy(e.get("eventDate")) { parse_js_date(&jstr(e.get("eventDate"))) } else { None }))
}

fn monitor_watch() -> Action {
    Action::new("monitor.watch", 1, r#"Watch a website for downtime (uptime monitor): checked every 5 minutes, alerts after two failures in a row and again when it's back, plus warnings before its TLS certificate (14 and 3 days) and domain registration (30 and 7 days) expire. `url` like https://mysite.com or mysite.com."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"url":{"type":"string","minLength":4}},"required":["url"]}"#)
        .run(|args, ctx| async move {
            let u = normalise_url(args["url"].as_str().unwrap_or(""))?;
            let url = u.as_str().to_string();
            let host = u.host_str().unwrap_or("").to_string();
            // a name that doesn't resolve yet is still watchable
            if let Err(e) = check_public(&url).await
                && is_blocked(&e)
            {
                return Err(e);
            }
            let p = probe(&url).await;
            let last = if p.up { format!("up {}", p.status.unwrap_or(0)) } else { format!("down {}", p.reason.clone().unwrap_or_default()) };
            let r = ctx
                .db
                .one(
                    "INSERT INTO tech_monitors (user_id, url, host, last_status, last_checked, fails, first_fail_at) VALUES ($1,$2,$3,$4,$5,$6,$7)
       ON CONFLICT (user_id, url) DO UPDATE SET active=true, fails=EXCLUDED.fails, first_fail_at=EXCLUDED.first_fail_at, down_since=NULL, last_status=EXCLUDED.last_status, last_checked=EXCLUDED.last_checked RETURNING id",
                    params![ctx.user.id, url.clone(), host.clone(), last, ctx.now, if p.up { 0 } else { 1 }, if p.up { None } else { Some(ctx.now) }],
                )
                .await?;
            let id = id_of(r)?;
            let now = if p.up {
                format!("It's up now ({} in {} ms).", p.status.unwrap_or(0), p.ms)
            } else {
                format!("It isn't answering right now ({}); I'll tell you if it's still down in five minutes.", p.reason.unwrap_or_default())
            };
            Ok(ActionResult::reply(format!(
                "Watching {} every 5 minutes. {now} I'll also warn you before its certificate or domain expires. Say \"stop watching {host}\" to end it.",
                pretty_url(&url)
            ))
            .with_undo(json!({ "id": id })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM tech_monitors WHERE id=$1 AND user_id=$2", params![p.get("id"), ctx.user.id]).await?;
            Ok("Stopped watching that site.".to_string())
        })
}

pub async fn check_monitors(deps: &SchedulerDeps, rows: Vec<Row>, now: DateTime<Utc>) -> Result<()> {
    let mut touched: Vec<i64> = Vec::new();
    // One probe per URL even when several people watch it.
    let results: Mutex<HashMap<String, Probe>> = Mutex::new(HashMap::new());
    let urls = uniq(rows.iter().map(|r| r.string("url")));
    in_batches(urls, 8, |url: String| {
        let results = &results;
        async move {
            let p = probe(&url).await;
            results.lock().unwrap_or_else(|e| e.into_inner()).insert(url, p);
            Ok(())
        }
    })
    .await;
    let results = results.into_inner().unwrap_or_else(|e| e.into_inner());
    for m in &rows {
        let url = m.string("url");
        let Some(p) = results.get(&url) else { continue };
        let label = pretty_url(&url);
        /* A site that keeps flapping: the first two downs (and their recoveries) ping; the rest of the day waits for the brief. */
        let today = iso(&now)[..10].to_string();
        let n = if m.str("alert_day").as_deref() == Some(today.as_str()) { m.num("alert_n") } else { 0.0 };
        let how = if n < 3.0 { "urgent" } else { "daily" };
        let id = m.int("id");
        let user_id = m.int("user_id");
        let counted = || deps.db.query("UPDATE tech_monitors SET alert_day=$2, alert_n=$3 WHERE id=$1", params![id, today.clone(), n + 1.0]);
        if p.up {
            if !m.is_null("down_since") {
                let since = m.time("first_fail_at").or_else(|| m.time("down_since")).map(|d| d.timestamp_millis() as f64).unwrap_or(f64::NAN);
                queue(&deps.db, user_id, "uptime", how, &format!("{label} is back up after {} down.", duration(now.timestamp_millis() as f64 - since)), now, None).await?;
                counted().await?;
                if !touched.contains(&user_id) {
                    touched.push(user_id);
                }
            }
            deps.db
                .query(
                    "UPDATE tech_monitors SET fails=0, first_fail_at=NULL, down_since=NULL, last_status=$2, last_checked=$3 WHERE id=$1",
                    params![id, format!("up {}", p.status.unwrap_or(0)), now],
                )
                .await?;
            continue;
        }
        let fails = m.num("fails") + 1.0;
        let first = m.time("first_fail_at").unwrap_or(now);
        let reason = p.reason.clone().unwrap_or_default();
        if fails == 2.0 && m.is_null("down_since") {
            let tail = if n == 2.0 { "It keeps going up and down today, so any more changes go in your morning note." } else { "I'll tell you when it's back." };
            queue(&deps.db, user_id, "uptime", how, &format!("{label} looks down: {reason}, twice in a row. {tail}"), now, Some(Button::new("Stop watching", format!("tc:mon:off:{id}")))).await?;
            counted().await?;
            if !touched.contains(&user_id) {
                touched.push(user_id);
            }
        }
        deps.db
            .query(
                "UPDATE tech_monitors SET fails=$2, first_fail_at=$3, down_since=CASE WHEN $2 >= 2 THEN COALESCE(down_since, $3) ELSE down_since END, last_status=$4, last_checked=$5 WHERE id=$1",
                params![id, fails, first, format!("down {reason}"), now],
            )
            .await?;
    }
    if !touched.is_empty() {
        flush(deps, now, Some(touched)).await?;
    }
    Ok(())
}

/// Once a day: certificate and domain expiry for every watched host.
pub async fn check_expiry(deps: &SchedulerDeps, now: DateTime<Utc>) -> Result<()> {
    let rows = deps
        .db
        .query(
            "SELECT * FROM tech_monitors WHERE active AND (expiry_checked IS NULL OR expiry_checked < $1) ORDER BY expiry_checked NULLS FIRST LIMIT 100",
            params![now - Duration::milliseconds(20 * 3_600_000)],
        )
        .await?;
    let mut certs: HashMap<String, Option<DateTime<Utc>>> = HashMap::new();
    let mut domains: HashMap<String, Option<DateTime<Utc>>> = HashMap::new();
    for host in uniq(rows.iter().filter(|r| r.string("url").starts_with("https:")).map(|r| r.string("host"))) {
        let cert = match check_public(&format!("https://{host}/")).await {
            Ok(_) => tls_expiry(&host).await,
            Err(_) => None,
        };
        certs.insert(host, cert);
    }
    for d in uniq(rows.iter().map(|r| registrable(&r.string("host")))) {
        match domain_expiry(&d).await {
            Ok(v) => {
                domains.insert(d, v);
            }
            Err(e) => {
                warn!(domain = %d, err = %e, "rdap failed");
                domains.insert(d, None);
            }
        }
    }
    let mut touched: Vec<i64> = Vec::new();
    for m in &rows {
        let host = m.string("host");
        let user_id = m.int("user_id");
        let cert = certs.get(&host).copied().flatten();
        let dom = domains.get(&registrable(&host)).copied().flatten();
        let mut cert_warned = m.i64("cert_warned");
        let mut dom_warned = m.i64("domain_warned");
        if let Some(cert) = cert {
            let left = days_until(cert, now);
            if left > 14 {
                cert_warned = None; // renewed
            }
            for stage in [3, 14] {
                if left <= stage && cert_warned.is_none_or(|w| w > stage) {
                    let when = if left < 0 {
                        "has expired".to_string()
                    } else if left == 0 {
                        "expires today".to_string()
                    } else {
                        format!("expires in {left} day{}, on {}", if left == 1 { "" } else { "s" }, day_label(cert, "UTC"))
                    };
                    queue(&deps.db, user_id, "expiry", if stage == 3 { "urgent" } else { "daily" }, &format!("The certificate for {host} {when}. Renew it before visitors see a warning."), now, None).await?;
                    if !touched.contains(&user_id) {
                        touched.push(user_id);
                    }
                    cert_warned = Some(stage);
                    break;
                }
            }
        }
        if let Some(dom) = dom {
            let left = days_until(dom, now);
            if left > 30 {
                dom_warned = None;
            }
            for stage in [7, 30] {
                if left <= stage && dom_warned.is_none_or(|w| w > stage) {
                    let when = if left <= 0 { "is due for renewal now".to_string() } else { format!("expires in {left} days, on {}", day_label(dom, "UTC")) };
                    queue(&deps.db, user_id, "expiry", if stage == 7 { "urgent" } else { "daily" }, &format!("The domain {} {when}. Check auto-renew with your registrar.", registrable(&host)), now, None).await?;
                    if !touched.contains(&user_id) {
                        touched.push(user_id);
                    }
                    dom_warned = Some(stage);
                    break;
                }
            }
        }
        deps.db
            .query(
                "UPDATE tech_monitors SET cert_expires=$2, cert_warned=$3, domain_expires=$4, domain_warned=$5, expiry_checked=$6 WHERE id=$1",
                params![m.int("id"), cert, cert_warned, dom.or_else(|| m.time("domain_expires")), dom_warned, now],
            )
            .await?;
    }
    if !touched.is_empty() {
        flush(deps, now, Some(touched)).await?;
    }
    Ok(())
}

/* =====================================================================
 * 2. GitHub
 * ===================================================================== */

const GH: &str = "https://api.github.com";
static GH_PAUSED_UNTIL: AtomicI64 = AtomicI64::new(0);

fn gh_headers() -> Vec<(String, String)> {
    let mut h = vec![("accept".to_string(), "application/vnd.github+json".to_string()), ("x-github-api-version".to_string(), "2022-11-28".to_string())];
    let token = &config().github_token;
    if !token.is_empty() {
        h.push(("authorization".into(), format!("Bearer {token}")));
    }
    h
}

/// Conditional GET (ETag) against the GitHub API, pausing when the rate limit runs low.
pub async fn gh_get(db: &Db, path: &str) -> Result<Value> {
    if now_ms() < GH_PAUSED_UNTIL.load(Ordering::Relaxed) {
        bail!("GitHub asked me to slow down. I'll try again shortly.");
    }
    match cached_json(db, &format!("{GH}{path}"), gh_headers()).await {
        Ok(r) => {
            let header = |k: &str, d: f64| r.headers.get(k).map(|v| js_number(v.to_str().unwrap_or(""))).unwrap_or(d);
            let left = header("x-ratelimit-remaining", 99.0);
            let reset = header("x-ratelimit-reset", 0.0);
            if left < 5.0 && reset != 0.0 && !reset.is_nan() {
                GH_PAUSED_UNTIL.store((reset * 1000.0) as i64, Ordering::Relaxed);
            }
            Ok(r.body)
        }
        Err(e) => {
            if let Some(h) = http_error(&e)
                && (h.status == 403 || h.status == 429)
                && js_re!(r"rate limit", "i").test(h.body.as_deref().unwrap_or(""))
            {
                GH_PAUSED_UNTIL.store(now_ms() + 15 * 60_000, Ordering::Relaxed);
            }
            Err(e)
        }
    }
}

pub fn reset_github_pause() {
    GH_PAUSED_UNTIL.store(0, Ordering::Relaxed);
}

/// The person who runs this lifeline (an ALLOWED_USER_IDS owner, or the first person in when none are set).
async fn runs_the_circle(db: &Db, user: &User) -> Result<bool> {
    let first = db.one("SELECT min(id) AS id FROM users", params![]).await?;
    let ids = &config().allowed_user_ids;
    Ok(if !ids.is_empty() { ids.contains(&user.telegram_id) } else { first.and_then(|f| f.i64("id")) == Some(user.id) })
}

pub fn repo_of(s: &str) -> Option<String> {
    js_re!(r"^(?:https?:\/\/)?(?:www\.)?(?:github\.com\/)?([A-Za-z0-9_.-]+)\/([A-Za-z0-9_.-]+?)(?:\.git)?\/?$").exec(js_trim(s)).map(|m| format!("{}/{}", m.str(1), m.str(2)))
}

fn github_watch() -> Action {
    Action::new("github.watch", 1, r#"Watch a GitHub repo (owner/repo): `what` is 'releases' (new releases, merged into one message), 'ci' (tell me when GitHub Actions runs fail) or 'mentions' (issues and pull requests that mention the server's GitHub user; needs GITHUB_TOKEN). Public repos work without a token."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"repo":{"type":"string","minLength":3},"what":{"type":"string","enum":["releases","ci","mentions"]}},"required":["repo","what"]}"#)
        .run(|args, ctx| async move {
            let Some(repo) = repo_of(args["repo"].as_str().unwrap_or("")) else { bail!("I need the repo as owner/name, like vercel/next.js.") };
            let what = args["what"].as_str().unwrap_or("").to_string();
            let has_token = !config().github_token.is_empty();
            if what == "mentions" && !has_token {
                bail!("Mentions need a GitHub token on the server (GITHUB_TOKEN), because GitHub only tells a signed-in account who it mentions. Releases and CI on public repos work without one.");
            }
            let info = match gh_get(&ctx.db, &format!("/repos/{repo}")).await {
                Ok(v) => v,
                Err(e) => {
                    if http_error(&e).is_some_and(|h| h.status == 404) {
                        bail!("I couldn't find {repo} on GitHub. If it's private, the server's GITHUB_TOKEN needs access to it.");
                    }
                    return Err(sorry("GitHub", &e));
                }
            };
            /* The server's token belongs to whoever runs lifeline: private repos and mentions are theirs only. */
            let owner = runs_the_circle(&ctx.db, &ctx.user).await?;
            if jtruthy(info.get("private")) && !owner {
                bail!("{repo} is private, and I can only watch public repos for you. The server's GitHub access belongs to whoever runs this lifeline.");
            }
            if what == "mentions" && !owner {
                bail!("Mentions use the server's own GitHub account, so only the person who runs this lifeline can watch them. Releases and CI on public repos work for anyone.");
            }
            let full = nn(info.get("full_name")).map(|v| jstr(Some(v))).unwrap_or_else(|| repo.clone());
            let looked: Result<(Option<String>, Option<String>, String)> = async {
                if what == "releases" {
                    let rel = gh_get(&ctx.db, &format!("/repos/{full}/releases?per_page=5")).await?;
                    let top = arr(Some(&rel)).iter().find(|r| !jtruthy(r.get("draft")));
                    let last = top.map(|t| jstr(t.get("id"))).unwrap_or_else(|| "0".into());
                    let tail = match top {
                        Some(t) => format!(" The latest is {}.", jstr(or(t.get("name"), t.get("tag_name")))),
                        None => " It has no releases yet.".into(),
                    };
                    Ok((Some(last), None, tail))
                } else if what == "ci" {
                    let runs = gh_get(&ctx.db, &format!("/repos/{full}/actions/runs?status=failure&per_page=5")).await?;
                    Ok((Some(js_num_str(js_max0(arr(runs.get("workflow_runs")).iter().map(|r| jnum(r.get("id")))))), None, String::new()))
                } else {
                    let me = gh_get(&ctx.db, "/user").await?;
                    let login = me.get("login").filter(|v| truthy(v)).map(|v| jstr(Some(v)));
                    let Some(login) = login else { bail!("The server's GitHub token didn't tell me whose mentions to watch. /doctor shows it.") };
                    Ok((Some(iso(&ctx.now)), Some(login), String::new()))
                }
            }
            .await;
            let (last_seen, login, tail) = match looked {
                Ok(v) => v,
                Err(e) => {
                    if http_error(&e).is_some() {
                        return Err(sorry("GitHub", &e));
                    }
                    return Err(e);
                }
            };
            let r = ctx
                .db
                .one(
                    "INSERT INTO tech_gh (user_id, repo, kind, last_seen, login, checked_at) VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT (user_id, repo, kind) DO UPDATE SET active=true, last_seen=EXCLUDED.last_seen, login=EXCLUDED.login, checked_at=EXCLUDED.checked_at RETURNING id",
                    params![ctx.user.id, full.clone(), what.clone(), last_seen, login.clone(), ctx.now],
                )
                .await?;
            let id = id_of(r)?;
            let how = if what == "ci" {
                format!("I'll tell you when CI fails on {full}. I check every {} minutes and put several failures in one message.", if has_token { 10 } else { 30 })
            } else if what == "releases" {
                format!("Watching releases of {full}.{tail} New ones come in one message, at most once a day; the rest wait for your morning note.")
            } else {
                format!("Watching {full} for issues and pull requests that mention {}. They come together, at most once a day.", login.unwrap_or_else(|| "null".into()))
            };
            Ok(ActionResult::reply(format!("{how} Say \"stop watching {full}\" to end it.")).with_undo(json!({ "id": id })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM tech_gh WHERE id=$1 AND user_id=$2", params![p.get("id"), ctx.user.id]).await?;
            Ok("Stopped that GitHub watch.".to_string())
        })
}

/// `Math.max(0, ...xs)` (NaN anywhere makes it NaN).
fn js_max0(xs: impl Iterator<Item = f64>) -> f64 {
    let mut m = 0.0f64;
    for x in xs {
        if x.is_nan() {
            return f64::NAN;
        }
        if x > m {
            m = x;
        }
    }
    m
}

/// Minutes between checks, per kind. Unauthenticated calls get 60 an hour, so CI slows down without a token.
fn gh_every(kind: &str) -> f64 {
    match kind {
        "releases" => 120.0,
        "ci" => if config().github_token.is_empty() { 30.0 } else { 10.0 },
        "mentions" => 15.0,
        _ => f64::NAN,
    }
}

async fn gh_cached(db: &Db, fetched: &mut HashMap<String, Value>, path: String) -> Result<Value> {
    if let Some(v) = fetched.get(&path) {
        return Ok(v.clone());
    }
    let v = gh_get(db, &path).await?;
    fetched.insert(path, v.clone());
    Ok(v)
}

async fn github_one(deps: &SchedulerDeps, w: &Row, now: DateTime<Utc>, fetched: &mut HashMap<String, Value>, touched: &mut Vec<i64>) -> Result<()> {
    let repo = w.string("repo");
    let kind = w.string("kind");
    let user_id = w.int("user_id");
    let mut last_seen: Option<String> = w.str("last_seen");
    let last_num = |ls: &Option<String>| ls.as_deref().map(js_number).unwrap_or(0.0);
    let touch = |touched: &mut Vec<i64>| {
        if !touched.contains(&user_id) {
            touched.push(user_id);
        }
    };
    if kind == "releases" {
        let rel = gh_cached(&deps.db, fetched, format!("/repos/{repo}/releases?per_page=5")).await?;
        let ls = last_num(&last_seen);
        let mut fresh: Vec<&Value> = arr(Some(&rel)).iter().filter(|r| !jtruthy(r.get("draft")) && jnum(r.get("id")) > ls).collect();
        fresh.sort_by(|a, b| jnum(a.get("id")).partial_cmp(&jnum(b.get("id"))).unwrap_or(std::cmp::Ordering::Equal));
        for r in &fresh[fresh.len().saturating_sub(3)..] {
            let pre = if jtruthy(r.get("prerelease")) { " (a pre-release)" } else { "" };
            queue(&deps.db, user_id, "github", "daily", &format!("{repo} released {}{pre}.\n{}", jstr(or(r.get("name"), r.get("tag_name"))), jstr(r.get("html_url"))), now, None).await?;
        }
        if let Some(last) = fresh.last() {
            touch(touched);
            last_seen = Some(jstr(last.get("id")));
        }
    } else if kind == "ci" {
        let runs = gh_cached(&deps.db, fetched, format!("/repos/{repo}/actions/runs?status=failure&per_page=10")).await?;
        let ls = last_num(&last_seen);
        let mut fresh: Vec<&Value> = arr(nn(runs.get("workflow_runs"))).iter().filter(|r| jnum(r.get("id")) > ls).collect();
        fresh.sort_by(|a, b| jnum(b.get("id")).partial_cmp(&jnum(a.get("id"))).unwrap_or(std::cmp::Ordering::Equal));
        if let Some(top) = fresh.first() {
            let what = format!(
                "{} on {}",
                nn(top.get("name")).map(|v| jstr(Some(v))).unwrap_or_else(|| "a workflow".into()),
                nn(top.get("head_branch")).map(|v| jstr(Some(v))).unwrap_or_else(|| "a branch".into())
            );
            // The first CI failure of the day for a repo pings; later ones the same day join the morning note.
            let pinged = deps
                .db
                .one(
                    "SELECT 1 FROM tech_outbox WHERE user_id=$1 AND feature='github' AND level='urgent' AND text LIKE $2 AND created_at > $3 LIMIT 1",
                    params![user_id, format!("%CI%failed on {repo}%"), now - Duration::milliseconds(20 * 3_600_000)],
                )
                .await?;
            let text = if fresh.len() == 1 {
                format!("CI failed on {repo}: {what}.\n{}", jstr(top.get("html_url")))
            } else {
                format!("{} CI runs failed on {repo}, the latest {what}.\n{}", fresh.len(), jstr(top.get("html_url")))
            };
            queue(&deps.db, user_id, "github", if pinged.is_some() { "daily" } else { "urgent" }, &text, now, None).await?;
            touch(touched);
            last_seen = Some(jstr(top.get("id")));
        }
    } else if kind == "mentions" && !config().github_token.is_empty() && w.str("login").is_some_and(|l| !l.is_empty()) {
        let login = w.string("login");
        let since = last_seen.clone().unwrap_or_else(|| iso(&now));
        let items = gh_cached(
            &deps.db,
            fetched,
            format!("/repos/{repo}/issues?mentioned={}&state=all&sort=updated&since={}&per_page=10", encode_uri_component(&login), encode_uri_component(&since)),
        )
        .await?;
        let after = match &last_seen {
            Some(s) => parse_js_date(s),
            None => Some(from_ms(0)),
        };
        let fresh: Vec<&Value> = arr(nn(Some(&items)))
            .iter()
            .filter(|i| {
                let u = i.get("updated_at").and_then(Value::as_str).and_then(parse_js_date);
                matches!((u, after), (Some(u), Some(a)) if u > a)
            })
            .collect();
        if let Some(first) = fresh.first() {
            let text = if fresh.len() == 1 {
                format!("\"{}\" in {repo} mentions you.\n{}", jstr(first.get("title")), jstr(first.get("html_url")))
            } else {
                format!("{} issues or pull requests in {repo} mention you, the latest \"{}\".\n{}", fresh.len(), jstr(first.get("title")), jstr(first.get("html_url")))
            };
            queue(&deps.db, user_id, "github", "daily", &text, now, None).await?;
            touch(touched);
            let mut stamps: Vec<String> = fresh.iter().map(|i| jstr(i.get("updated_at"))).collect();
            stamps.sort();
            last_seen = stamps.pop();
        }
    }
    deps.db.query("UPDATE tech_gh SET last_seen=$2, checked_at=$3 WHERE id=$1", params![w.int("id"), last_seen, now]).await?;
    Ok(())
}

pub async fn check_github(deps: &SchedulerDeps, now: DateTime<Utc>) -> Result<()> {
    let rows = deps.db.query("SELECT * FROM tech_gh WHERE active ORDER BY checked_at NULLS FIRST LIMIT 60", params![]).await?;
    let due: Vec<&Row> = rows
        .iter()
        .filter(|r| match r.time("checked_at") {
            None => true,
            Some(c) => (now.timestamp_millis() - c.timestamp_millis()) as f64 >= gh_every(&r.string("kind")) * 60_000.0 - 30_000.0,
        })
        .collect();
    let mut touched: Vec<i64> = Vec::new();
    let mut fetched: HashMap<String, Value> = HashMap::new();
    for w in due {
        if let Err(e) = github_one(deps, w, now, &mut fetched, &mut touched).await {
            warn!(repo = %w.string("repo"), kind = %w.string("kind"), err = %e, "github watch failed");
            if js_re!(r"slow down").test(&e.to_string()) {
                break;
            }
        }
    }
    if !touched.is_empty() {
        flush(deps, now, Some(touched)).await?;
    }
    Ok(())
}

/* =====================================================================
 * 3. Packages
 * ===================================================================== */

/// `REGISTRY[key].name`.
pub fn registry_name(reg: &str) -> Option<&'static str> {
    match reg {
        "npm" => Some("npm"),
        "pypi" => Some("PyPI"),
        "crates" => Some("crates.io"),
        _ => None,
    }
}

/// `REGISTRY[key].url(pkg)`.
pub fn registry_url(reg: &str, p: &str) -> String {
    match reg {
        "npm" => format!("https://www.npmjs.com/package/{p}"),
        "pypi" => format!("https://pypi.org/project/{p}/"),
        _ => format!("https://crates.io/crates/{p}"),
    }
}

/// `REGISTRY[key].latest(pkg)`.
pub async fn registry_latest(reg: &str, p: &str) -> Result<Option<String>> {
    let s = |v: Option<&Value>| nn(v).map(|x| jstr(Some(x)));
    match reg {
        "npm" => {
            let path = if p.starts_with('@') { format!("@{}", encode_uri_component(&js_slice(p, 1, None))) } else { encode_uri_component(p) };
            let j = get_json(&format!("https://registry.npmjs.org/{path}/latest"), FetchOpts::default()).await?;
            Ok(s(j.get("version")))
        }
        "pypi" => {
            let j = get_json(&format!("https://pypi.org/pypi/{}/json", encode_uri_component(p)), FetchOpts::default()).await?;
            Ok(s(j.get("info").and_then(|i| i.get("version"))))
        }
        "crates" => {
            let j = get_json(&format!("https://crates.io/api/v1/crates/{}", encode_uri_component(p)), FetchOpts::default()).await?;
            let c = j.get("crate");
            let v = or(or(c.and_then(|c| c.get("max_stable_version")), c.and_then(|c| c.get("newest_version"))), None);
            Ok(v.filter(|x| truthy(x)).map(|x| jstr(Some(x))))
        }
        _ => bail!("Cannot read properties of undefined (reading 'latest')"),
    }
}

pub fn registry_of(w: &str) -> Option<&'static str> {
    match w.to_lowercase().as_str() {
        "npm" | "node" => Some("npm"),
        "pypi" | "pip" | "python" => Some("pypi"),
        "crates" | "crate" | "cargo" | "crates.io" | "rust" => Some("crates"),
        _ => None,
    }
}

fn major(v: &str) -> f64 {
    js_re!(r"^v?(\d+)").exec(v).map(|m| js_number(m.str(1))).unwrap_or(f64::NAN)
}

fn package_watch() -> Action {
    Action::new("package.watch", 1, r#"Watch a package for new versions: `registry` npm, pypi or crates (crates.io). Minor and patch releases go in the morning brief; a new major version may ping."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"registry":{"type":"string","enum":["npm","pypi","crates"]},"name":{"type":"string","minLength":1,"maxLength":214}},"required":["registry","name"]}"#)
        .run(|args, ctx| async move {
            let reg = args["registry"].as_str().unwrap_or("").to_string();
            let reg_name = registry_name(&reg).unwrap_or("");
            let name = js_trim(args["name"].as_str().unwrap_or("")).to_string();
            let v = match registry_latest(&reg, &name).await {
                Ok(v) => v,
                Err(e) => {
                    if http_error(&e).is_some_and(|h| h.status == 404) {
                        bail!("I couldn't find {name} on {reg_name}. Check the spelling?");
                    }
                    return Err(sorry(reg_name, &e));
                }
            };
            let Some(v) = v.filter(|v| !v.is_empty()) else { bail!("{reg_name} didn't give me a version for {name}. Check the spelling?") };
            let r = ctx
                .db
                .one(
                    "INSERT INTO tech_pkgs (user_id, registry, name, last_version) VALUES ($1,$2,$3,$4) ON CONFLICT (user_id, registry, name) DO UPDATE SET active=true, last_version=EXCLUDED.last_version RETURNING id",
                    params![ctx.user.id, reg.clone(), name.clone(), v.clone()],
                )
                .await?;
            let id = id_of(r)?;
            Ok(ActionResult::reply(format!(
                "Watching {name} on {reg_name}, now at `{v}`. New versions go in your morning note; a new major version gets a ping. Say \"stop watching {name}\" to end it."
            ))
            .with_undo(json!({ "id": id })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM tech_pkgs WHERE id=$1 AND user_id=$2", params![p.get("id"), ctx.user.id]).await?;
            Ok("Stopped watching that package.".to_string())
        })
}

pub async fn check_packages(deps: &SchedulerDeps, now: DateTime<Utc>) -> Result<()> {
    let rows = deps.db.query("SELECT * FROM tech_pkgs WHERE active ORDER BY id LIMIT 500", params![]).await?;
    let latest: Mutex<HashMap<String, Option<String>>> = Mutex::new(HashMap::new());
    let keys = uniq(rows.iter().map(|r| format!("{}:{}", r.string("registry"), r.string("name"))));
    in_batches(keys, 5, |k: String| {
        let latest = &latest;
        async move {
            let parts: Vec<&str> = k.split(':').collect();
            let reg = parts[0];
            if registry_name(reg).is_none() {
                bail!("Cannot read properties of undefined (reading 'latest')");
            }
            let v = registry_latest(reg, &parts[1..].join(":")).await.ok().flatten();
            latest.lock().unwrap_or_else(|e| e.into_inner()).insert(k.clone(), v);
            Ok(())
        }
    })
    .await;
    let latest = latest.into_inner().unwrap_or_else(|e| e.into_inner());
    let mut touched: Vec<i64> = Vec::new();
    for p in &rows {
        let reg = p.string("registry");
        let name = p.string("name");
        let Some(Some(v)) = latest.get(&format!("{reg}:{name}")) else { continue };
        let last = p.str("last_version");
        if v.is_empty() || last.as_deref() == Some(v.as_str()) {
            continue;
        }
        let is_major = last.as_deref().is_some_and(|l| !l.is_empty() && major(v) > major(l));
        let extra = if is_major { format!(", a new major version (was {})", last.clone().unwrap_or_default()) } else { String::new() };
        queue(
            &deps.db,
            p.int("user_id"),
            "packages",
            if is_major { "daily" } else { "brief" },
            &format!("{name} {v} is out on {}{extra}.\n{}", registry_name(&reg).unwrap_or(""), registry_url(&reg, &name)),
            now,
            None,
        )
        .await?;
        if is_major && !touched.contains(&p.int("user_id")) {
            touched.push(p.int("user_id"));
        }
        deps.db.query("UPDATE tech_pkgs SET last_version=$2 WHERE id=$1", params![p.int("id"), v.clone()]).await?;
    }
    if !touched.is_empty() {
        flush(deps, now, Some(touched)).await?;
    }
    Ok(())
}

/* =====================================================================
 * 4. Service status
 * ===================================================================== */

/// Public status pages: (key, name, base, kind). Atlassian Statuspage pages serve /api/v2/summary.json;
/// OpenAI moved to incident.io (/api/v1/summary).
pub const SERVICES: [(&str, &str, &str, &str); 14] = [
    ("github", "GitHub", "https://www.githubstatus.com", "statuspage"),
    ("vercel", "Vercel", "https://www.vercel-status.com", "statuspage"),
    ("cloudflare", "Cloudflare", "https://www.cloudflarestatus.com", "statuspage"),
    ("openai", "OpenAI", "https://status.openai.com", "incidentio"),
    ("anthropic", "Anthropic", "https://status.claude.com", "statuspage"),
    ("discord", "Discord", "https://discordstatus.com", "statuspage"),
    ("npm", "npm", "https://status.npmjs.org", "statuspage"),
    ("netlify", "Netlify", "https://www.netlifystatus.com", "statuspage"),
    ("digitalocean", "DigitalOcean", "https://status.digitalocean.com", "statuspage"),
    ("twilio", "Twilio", "https://status.twilio.com", "statuspage"),
    ("supabase", "Supabase", "https://status.supabase.com", "statuspage"),
    ("bitbucket", "Bitbucket", "https://bitbucket.status.atlassian.com", "statuspage"),
    ("circleci", "CircleCI", "https://status.circleci.com", "statuspage"),
    ("coinbase", "Coinbase", "https://status.coinbase.com", "statuspage"),
];
const SERVICE_ALIAS: [(&str, &str); 8] = [("claude", "anthropic"), ("chatgpt", "openai"), ("open ai", "openai"), ("do", "digitalocean"), ("digital ocean", "digitalocean"), ("gh", "github"), ("cf", "cloudflare"), ("atlassian", "bitbucket")];

#[derive(Debug, Clone, PartialEq)]
pub struct Svc {
    pub service: String,
    pub name: String,
    pub base: String,
    pub kind: String,
}

fn known_service(key: &str) -> Option<&'static (&'static str, &'static str, &'static str, &'static str)> {
    SERVICES.iter().find(|s| s.0 == key)
}

pub fn service_of(raw: &str) -> Option<Svc> {
    let lower = js_trim(raw).to_lowercase();
    let w = js_re!(r"^the\s+").replace(&lower, "");
    let w = js_re!(r"\s+status$").replace(&w, "");
    let key = SERVICE_ALIAS.iter().find(|(a, _)| *a == w).map(|(_, k)| k.to_string()).unwrap_or_else(|| js_re!(r"\s+", "g").replace(&w, ""));
    if let Some(s) = known_service(&key) {
        return Some(Svc { service: key, name: s.1.into(), base: s.2.into(), kind: s.3.into() });
    }
    let host = js_re!(r"\/.*$").replace(&js_re!(r"^https?:\/\/").replace(&w, ""), "");
    if js_re!(r"^[a-z0-9-]+(?:\.[a-z0-9-]+)+$").test(&host) {
        return Some(Svc { service: host.clone(), name: host.clone(), base: format!("https://{host}"), kind: "statuspage".into() });
    }
    None
}

#[derive(Debug, Clone, PartialEq)]
pub struct Incident {
    pub id: String,
    pub name: String,
    pub status: String,
    pub impact: String,
    /// Only when truthy.
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StatusNow {
    pub indicator: String,
    pub description: String,
    pub incidents: Vec<Incident>,
}

fn truthy_str(v: Option<&Value>) -> Option<String> {
    if jtruthy(v) { Some(jstr(v)) } else { None }
}

pub async fn fetch_status(base: &str, kind: &str) -> Result<StatusNow> {
    let typed = !SERVICES.iter().any(|s| s.2 == base);
    if kind == "incidentio" {
        match get_json(&format!("{base}/api/v1/summary"), FetchOpts { public: typed, ..Default::default() }).await {
            Ok(j) => {
                let incidents: Vec<Incident> = arr(j.get("ongoing_incidents"))
                    .iter()
                    .map(|i| Incident {
                        id: jstr(i.get("id")),
                        name: jstr(i.get("name")),
                        status: jstr(i.get("status")),
                        impact: match jstr(i.get("current_worst_impact")).as_str() {
                            "full_outage" => "critical",
                            "partial_outage" => "major",
                            "degraded_performance" => "minor",
                            _ => "minor",
                        }
                        .to_string(),
                        url: truthy_str(i.get("url")),
                    })
                    .collect();
                let indicator = if incidents.is_empty() {
                    "none"
                } else if incidents.iter().any(|i| i.impact != "minor") {
                    "major"
                } else {
                    "minor"
                };
                let description = if incidents.is_empty() { "All Systems Operational" } else { "Incident in progress" };
                return Ok(StatusNow { indicator: indicator.into(), description: description.into(), incidents });
            }
            Err(e) => {
                if !http_error(&e).is_some_and(|h| h.status == 404) {
                    return Err(e);
                }
            }
        }
    }
    let j = get_json(&format!("{base}/api/v2/summary.json"), FetchOpts { public: typed, ..Default::default() }).await?;
    let st = j.get("status");
    Ok(StatusNow {
        indicator: nn(st.and_then(|s| s.get("indicator"))).map(|v| jstr(Some(v))).unwrap_or_else(|| "none".into()),
        description: nn(st.and_then(|s| s.get("description"))).map(|v| jstr(Some(v))).unwrap_or_default(),
        incidents: arr(j.get("incidents"))
            .iter()
            .filter(|i| !js_re!(r"resolved|postmortem", "i").test(&jstr(i.get("status"))))
            .map(|i| Incident {
                id: jstr(i.get("id")),
                name: jstr(i.get("name")),
                status: jstr(i.get("status")),
                impact: nn(i.get("impact")).map(|v| jstr(Some(v))).unwrap_or_else(|| "minor".into()),
                url: truthy_str(i.get("shortlink")),
            })
            .collect(),
    })
}

fn impact_words(i: &str) -> &'static str {
    match i {
        "critical" => "a major outage",
        "major" => "a partial outage",
        "minor" => "minor trouble",
        "none" => "a notice",
        _ => "trouble",
    }
}

/// `JSON.stringify(Object.fromEntries(incidents.map((i) => [i.id, i.name])))`.
fn seen_json(incidents: &[Incident]) -> String {
    let mut m = Map::new();
    for i in incidents {
        m.insert(i.id.clone(), Value::String(i.name.clone()));
    }
    js_stringify(&Value::Object(m), 0)
}

fn status_watch() -> Action {
    Action::new("status.watch", 1, r#"Follow public status pages and get told about incidents, merged: services like GitHub, Vercel, Cloudflare, OpenAI, Anthropic, Discord, npm, Netlify, DigitalOcean, Twilio, Supabase, Bitbucket, CircleCI, Coinbase, or any Atlassian Statuspage address (status.example.com)."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"services":{"minItems":1,"maxItems":10,"type":"array","items":{"type":"string","minLength":2}}},"required":["services"]}"#)
        .run(|args, ctx| async move {
            let services: Vec<String> = arr(args.get("services")).iter().map(|s| jstr(Some(s))).collect();
            let found: Vec<(String, Option<Svc>)> = services.iter().map(|s| (s.clone(), service_of(s))).collect();
            let unknown: Vec<String> = found.iter().filter(|f| f.1.is_none()).map(|f| f.0.clone()).collect();
            if unknown.len() == services.len() {
                bail!("I don't know a status page for {}. Give me its status page address, like status.example.com.", unknown.join(", "));
            }
            let mut lines: Vec<String> = Vec::new();
            let mut names: Vec<String> = Vec::new();
            let mut ids: Vec<i64> = Vec::new();
            for svc in found.iter().filter_map(|f| f.1.as_ref()) {
                let st = match fetch_status(&svc.base, &svc.kind).await {
                    Ok(s) => Some(s),
                    Err(e) => {
                        if is_blocked(&e) {
                            return Err(e);
                        }
                        if known_service(&svc.service).is_none() {
                            bail!("{} doesn't look like a status page I can read. Most use Atlassian Statuspage; check the address?", svc.base);
                        }
                        None
                    }
                };
                let seen = seen_json(st.as_ref().map(|s| s.incidents.as_slice()).unwrap_or(&[]));
                let r = ctx
                    .db
                    .one(
                        "INSERT INTO tech_status (user_id, service, name, url, kind, seen) VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT (user_id, service) DO UPDATE SET active=true, seen=EXCLUDED.seen RETURNING id",
                        params![ctx.user.id, svc.service.clone(), svc.name.clone(), svc.base.clone(), svc.kind.clone(), seen],
                    )
                    .await?;
                ids.push(id_of(r)?);
                names.push(svc.name.clone());
                if let Some(first) = st.as_ref().and_then(|s| s.incidents.first()) {
                    lines.push(format!("{} has {} right now: {}.", svc.name, impact_words(&first.impact), first.name));
                }
            }
            let list = if names.len() == 1 { names[0].clone() } else { format!("{} and {}", names[..names.len() - 1].join(", "), names.last().cloned().unwrap_or_default()) };
            let head = format!("Following {list} status. {} I'll tell you about new incidents, several in one message.", if lines.is_empty() { "All normal right now.".to_string() } else { lines.join(" ") });
            let tail = if unknown.is_empty() { String::new() } else { format!(" I don't know a status page for {}; send me its address to add it.", unknown.join(", ")) };
            Ok(ActionResult::reply(format!("{head}{tail} Say \"stop watching {} status\" to end one.", names.first().cloned().unwrap_or_else(|| "undefined".into()))).with_undo(json!({ "ids": ids })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM tech_status WHERE id = ANY($1::int[]) AND user_id=$2", params![p.get("ids"), ctx.user.id]).await?;
            Ok("Stopped following those status pages.".to_string())
        })
}

fn status_now() -> Action {
    Action::new("status.now", 1, r#"Is a service down right now? Reads its public status page (GitHub, Vercel, Cloudflare, OpenAI, Anthropic, Discord, npm and others)."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"service":{"type":"string","minLength":2}},"required":["service"]}"#)
        .run(|args, _ctx| async move {
            let service = args["service"].as_str().unwrap_or("").to_string();
            let Some(svc) = service_of(&service) else { bail!("I don't know a status page for {service}. Give me its status page address, like status.example.com.") };
            let st = match fetch_status(&svc.base, &svc.kind).await {
                Ok(s) => s,
                Err(e) => return Err(if is_blocked(&e) { e } else { sorry(&format!("{}'s status page", svc.name), &e) }),
            };
            if st.incidents.is_empty() && st.indicator == "none" {
                let d = if st.description.is_empty() { "no open incidents".to_string() } else { st.description.clone() };
                return Ok(ActionResult::reply(format!("{} looks fine right now: {d}.", svc.name)));
            }
            let inc = st.incidents.iter().take(2).map(|i| format!("{} ({})", i.name, i.status)).collect::<Vec<_>>().join("; ");
            let what = if st.description.is_empty() { impact_words(&st.indicator).to_string() } else { st.description.to_lowercase() };
            let url = st.incidents.first().and_then(|i| i.url.clone()).map(|u| format!("\n{u}")).unwrap_or_default();
            Ok(ActionResult::reply(format!("{} reports {what}.{}{url}", svc.name, if inc.is_empty() { String::new() } else { format!(" {inc}.") })))
        })
}

pub async fn check_status(deps: &SchedulerDeps, now: DateTime<Utc>) -> Result<()> {
    let rows = deps.db.query("SELECT * FROM tech_status WHERE active ORDER BY id LIMIT 500", params![]).await?;
    let pages: Mutex<HashMap<String, Option<StatusNow>>> = Mutex::new(HashMap::new());
    let keys = uniq(rows.iter().map(|r| format!("{}|{}", r.string("kind"), r.string("url"))));
    in_batches(keys, 5, |k: String| {
        let pages = &pages;
        async move {
            let parts: Vec<&str> = k.split('|').collect();
            let (kind, url) = (parts[0], parts.get(1).copied().unwrap_or("undefined"));
            let st = fetch_status(url, kind).await.ok();
            pages.lock().unwrap_or_else(|e| e.into_inner()).insert(k.clone(), st);
            Ok(())
        }
    })
    .await;
    let pages = pages.into_inner().unwrap_or_else(|e| e.into_inner());
    let mut touched: Vec<i64> = Vec::new();
    for w in &rows {
        let Some(Some(st)) = pages.get(&format!("{}|{}", w.string("kind"), w.string("url"))) else { continue };
        let seen = match w.json("seen") {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        let name = w.string("name");
        let user_id = w.int("user_id");
        for i in st.incidents.iter().filter(|x| !seen.contains_key(&x.id)) {
            let loud = i.impact == "major" || i.impact == "critical";
            let url = i.url.as_ref().map(|u| format!("\n{u}")).unwrap_or_default();
            queue(&deps.db, user_id, "status", if loud { "urgent" } else { "daily" }, &format!("{name} has {}: {}.{url}", impact_words(&i.impact), i.name), now, None).await?;
            if !touched.contains(&user_id) {
                touched.push(user_id);
            }
        }
        let open: Vec<&String> = st.incidents.iter().map(|i| &i.id).collect();
        for (id, n) in js_entries(&seen) {
            if !open.contains(&id) {
                queue(&deps.db, user_id, "status", "brief", &format!("{name}: {} is resolved", jstr(Some(n))), now, None).await?;
            }
        }
        deps.db.query("UPDATE tech_status SET seen=$2 WHERE id=$1", params![w.int("id"), seen_json(&st.incidents)]).await?;
    }
    if !touched.is_empty() {
        flush(deps, now, Some(touched)).await?;
    }
    Ok(())
}
