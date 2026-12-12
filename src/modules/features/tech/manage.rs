//! Port of `lifeline-ts/src/modules/features/tech/manage.ts` (150 lines of TypeScript).
//!
//! One list and one off switch for everything in Work, code and crypto:
//! "my watches" shows it all, "stop watching mysite.com" or "stop gas alerts" ends any of it.
#![allow(unused_imports)]

use super::crypto::watched_wallets;
use super::shared::*;
use crate::base::plugins::{add_cues, add_examples, add_rules};
use crate::prelude::*;
use std::collections::HashMap;

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    crate::policy::registry::register(vec![watches(), unwatch()]);

    let only = |only: &'static str| move |_m: &Caps| Some(Intent::new("tech.watches", obj! { "only" => only }));
    add_rules(vec![
        rule(
            js_re!(r"^(?:my|show(?: me)? my|list(?: my)?)\s+(?:tech\s+|dev\s+|crypto\s+)?watch(?:es|list)$|^what(?:'s| is| are) (?:you|u) watching(?: for me)?\??$|^what am i watching\??$", "i"),
            |_m| Some(Intent::new("tech.watches", obj! {})),
        ),
        rule(js_re!(r"^(?:my|show(?: me)? my|list(?: my)?)\s+(?:uptime\s+)?(monitors|monitored sites|watched sites|sites)$", "i"), only("sites")),
        rule(js_re!(r"^(?:my|show(?: me)? my|list(?: my)?)\s+(claims|unlocks|airdrops|claims and unlocks|airdrop claims)$", "i"), only("claims")),
        rule(js_re!(r"^(?:my|show(?: me)? my|list(?: my)?)\s+(?:key\s+|secret\s+)?rotations?(?: reminders)?$", "i"), only("rotations")),
        rule(js_re!(r"^(?:my|show(?: me)? my|list(?: my)?)\s+(?:crypto\s+)?alerts$", "i"), only("alerts")),
        rule(
            js_re!(r"^(?:stop|quit)\s+(?:watching|monitoring)\s+(?!(?:my|the|our)\s+(?:mood|sleep|weight|spending|money|budget|habits?|health|cycle|period|diet|food|steps|water|stress|energy|kids?|children|house|home|family|friends?|phone|screen ?time|jobs?)\b)(?!(?:jobs?|job boards?|tv|telly|me|us|him|her|them|it|that|this|the (?:game|match|news|show|film|movie)|movies?|films?|netflix|youtube|porn|anime|series|shows?|football|soccer|sports?|the clock|my back)\b)(.{3,})$|^unwatch\s+(.{2,})$", "i"),
            |m| Some(Intent::new("tech.unwatch", obj! { "match" => m.s(1).or_else(|| m.s(2)) })),
        ),
        rule(
            js_re!(r"^(?:stop|cancel|turn off|no more|mute)\s+(?:the\s+|my\s+|all\s+(?:my\s+|the\s+)?)?((?:[A-Za-z0-9.]{2,12}\s+)?(?:gas|funding|wallet|wallet activity|status|status page|uptime|site|github|ci|release|package|market|polymarket|perp|rotation|claim|unlock|airdrop))\s+(?:alerts?|watch(?:es)?|reminders?|pings?|notifications?)$", "i"),
            |m| Some(Intent::new("tech.unwatch", obj! { "match" => m.s(1) })),
        ),
    ]);
    add_examples("tech.watches", &["my watches", "what are you watching for me", "my monitors", "my claims", "my rotations"]);
    add_examples("tech.unwatch", &["stop watching mysite.com", "stop watching vercel/next.js", "unwatch react", "stop gas alerts", "stop the funding alerts", "stop wallet alerts"]);
    add_cues("tech", &["my watches", "watching", "stop watching", "unwatch", "stop alerts", "monitors"]);
}

/// `day(d, tz = "UTC")`: "d LLL" in the zone, or "" when there's no date.
fn day(r: &Row, col: &str, tz: &str) -> String {
    match r.get(col) {
        Cell::Null => String::new(),
        _ => match r.time(col) {
            Some(t) => t.with_timezone(&zone(tz)).format("%-d %b").to_string(),
            None => "Invalid DateTime".into(),
        },
    }
}

/// `${(x * 100).toFixed(4)}` without trailing zeros, as a percent.
fn pct(x: f64) -> String {
    let s = fixed(x * 100.0, 4);
    let s = js_re!(r"0+$").replace(&s, "");
    format!("{}%", js_re!(r"\.$").replace(&s, ""))
}

fn want(only: Option<&str>, k: &str) -> bool {
    only.is_none_or(|o| o == k)
}

async fn sections(db: &Db, user: &User, only: Option<&str>) -> Result<Vec<String>> {
    let q = |sql: &'static str| db.query(sql, params![user.id]);
    let mut out: Vec<String> = Vec::new();
    if want(only, "sites") {
        for m in q("SELECT * FROM tech_monitors WHERE user_id=$1 AND active ORDER BY id").await? {
            let last_status = m.str("last_status");
            let st = if !matches!(m.get("down_since"), Cell::Null) {
                match m.time("down_since") {
                    Some(t) => format!("down since {}", t.with_timezone(&zone(&user.tz)).format("%H:%M")),
                    None => "down since Invalid DateTime".to_string(),
                }
            } else if last_status.as_deref().is_some_and(|s| s.starts_with("up")) {
                "up".to_string()
            } else if last_status.as_deref().is_some_and(|s| !s.is_empty()) {
                "not answering".to_string()
            } else {
                "waiting for the first check".to_string()
            };
            let extra: Vec<String> = [
                if m.str("cert_expires").is_some() { format!("certificate to {}", day(&m, "cert_expires", &user.tz)) } else { String::new() },
                if m.str("domain_expires").is_some() { format!("domain to {}", day(&m, "domain_expires", &user.tz)) } else { String::new() },
            ]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect();
            let extra = extra.join(", ");
            let url = js_re!(r"\/$").replace(&js_re!(r"^https?:\/\/").replace(&m.string("url"), ""), "");
            out.push(format!("- {url}: {st}{}", if extra.is_empty() { String::new() } else { format!("; {extra}") }));
        }
    }
    if want(only, "github") {
        for g in q("SELECT repo, kind FROM tech_gh WHERE user_id=$1 AND active ORDER BY repo").await? {
            let what = match g.string("kind").as_str() {
                "releases" => "releases",
                "ci" => "failed CI runs",
                "mentions" => "mentions",
                _ => "undefined",
            };
            out.push(format!("- {}: {what}", rs(&g, "repo")));
        }
    }
    if want(only, "packages") {
        let p = q("SELECT registry, name, last_version FROM tech_pkgs WHERE user_id=$1 AND active ORDER BY name").await?;
        if !p.is_empty() {
            out.push(format!("- Packages: {}", p.iter().map(|x| format!("{} ({}, {})", rs(x, "name"), rs(x, "registry"), rs(x, "last_version"))).collect::<Vec<_>>().join(", ")));
        }
    }
    if want(only, "status") {
        let s = q("SELECT name FROM tech_status WHERE user_id=$1 AND active ORDER BY name").await?;
        if !s.is_empty() {
            out.push(format!("- Status pages: {}", s.iter().map(|x| rs(x, "name")).collect::<Vec<_>>().join(", ")));
        }
    }
    if want(only, "wallets") {
        let state: HashMap<String, Row> = q("SELECT * FROM tech_wallet_state WHERE user_id=$1").await?.into_iter().map(|s| (format!("{}|{}", rs(&s, "chain"), rs(&s, "address")), s)).collect();
        let no_key = std::env::var("ETHERSCAN_API_KEY").unwrap_or_default().is_empty();
        for w in watched_wallets(db, Some(user.id)).await? {
            let s = state.get(&format!("{}|{}", w.chain, w.address));
            let last_error = s.and_then(|s| s.str("last_error")).filter(|e| !e.is_empty());
            let note = if w.chain != "solana" && no_key {
                " (waiting for an Etherscan key on the server)".to_string()
            } else if let Some(err) = last_error {
                if js_re!(r"^etherscan: ").test(&err) {
                    format!(" (Etherscan said: {})", js_re!(r"\.$").replace(&js_re!(r"^etherscan: ").replace(&err, ""), ""))
                } else {
                    " (the last check didn't go through)".to_string()
                }
            } else {
                String::new()
            };
            out.push(format!("- Wallet {} on {}: activity alerts{note}", w.label.clone().unwrap_or_else(|| short(&w.address)), chain_name(&w.chain)));
        }
    }
    if want(only, "alerts") {
        for g in q("SELECT chain, below FROM tech_gas_alerts WHERE user_id=$1 AND active ORDER BY id").await? {
            out.push(format!("- {} gas under {} gwei", chain_name(&g.string("chain")), js_num_str(g.num("below"))));
        }
        for a in q("SELECT coin, kind, op, threshold FROM tech_perp_alerts WHERE user_id=$1 AND active ORDER BY id").await? {
            out.push(if a.string("kind") == "move" {
                format!("- {} perp moving {}%", rs(&a, "coin"), js_num_str(a.num("threshold")))
            } else {
                format!("- {} funding {} {} per 8 hours", rs(&a, "coin"), rs(&a, "op"), pct(a.num("threshold")))
            });
        }
        for a in q("SELECT coin, op, target, pct_window FROM price_alerts WHERE user_id=$1 AND active ORDER BY id").await? {
            out.push(if a.string("op") == "move" {
                format!("- {} moving {}% in {} hours", rs(&a, "coin"), js_num_str(a.num("target")), rs(&a, "pct_window"))
            } else {
                format!("- {} {} ${}", rs(&a, "coin"), rs(&a, "op"), locale_en(a.num("target"), None, None))
            });
        }
        for m in q("SELECT question, last, move_pts FROM tech_markets WHERE user_id=$1 AND active ORDER BY id").await? {
            let yes = match m.f64("last") {
                Some(l) => format!("{}%", js_num_str(js_round(l * 100.0))),
                None => "?".to_string(),
            };
            out.push(format!("- \"{}\": Yes {yes}, alert on {} points", rs(&m, "question"), js_num_str(m.num("move_pts"))));
        }
    }
    if want(only, "rotations") {
        for r in q("SELECT name, every_days, next_due FROM tech_rotations WHERE user_id=$1 AND active ORDER BY next_due").await? {
            out.push(format!("- Rotate the {} every {} days, next {}", rs(&r, "name"), rs(&r, "every_days"), day(&r, "next_due", "UTC")));
        }
    }
    if want(only, "claims") {
        for c in q("SELECT kind, title, due FROM tech_claims WHERE user_id=$1 AND NOT done AND due >= current_date - 1 ORDER BY due").await? {
            let kind = match c.string("kind").as_str() {
                "unlock" => "Unlock",
                "claim" => "Claim",
                _ => "Deadline",
            };
            out.push(format!("- {kind}: {}, {}", rs(&c, "title"), day(&c, "due", "UTC")));
        }
    }
    Ok(out)
}

fn empty_for(only: &str) -> Option<&'static str> {
    match only {
        "sites" => Some("I'm not watching any sites yet. Say \"watch https://mysite.com\" to start."),
        "claims" => Some("No claims or unlocks coming up. Say \"claim window for Jupiter closes 15 Dec\" to add one."),
        "rotations" => Some("No rotation reminders yet. Say \"rotate the Stripe key every 90 days\" to set one."),
        _ => None,
    }
}

fn watches() -> Action {
    Action::new("tech.watches", 1, r#"List what the person has asked me to watch in Work, code and crypto: sites (uptime), GitHub repos, packages, status pages, wallets, gas / funding / Polymarket alerts, key rotations and claims. `only` narrows it to one of: sites, github, packages, status, wallets, alerts, rotations, claims."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"only":{"type":"string","enum":["sites","github","packages","status","wallets","alerts","rotations","claims"]}}}"#)
        .run(|args, ctx| async move {
            let only = args.get("only").and_then(Value::as_str).map(str::to_string);
            let lines = sections(&ctx.db, &ctx.user, only.as_deref()).await?;
            if lines.is_empty() {
                return Ok(ActionResult::reply(
                    empty_for(only.as_deref().unwrap_or(""))
                        .unwrap_or("Nothing on watch yet. Try \"watch https://mysite.com\", \"watch npm react\", \"gas now\" or \"claim window for Jupiter closes 15 Dec\"."),
                ));
            }
            let mut out = vec![format!("{}:", if only.as_deref() == Some("claims") { "Coming up" } else { "On watch" })];
            out.extend(lines.iter().take(12).cloned());
            if lines.len() > 12 {
                out.push(format!("- and {} more", lines.len() - 12));
            }
            out.push("Say \"stop watching\" and a name to end any of them.".into());
            Ok(ActionResult::reply(out.join("\n")))
        })
}

/// Tables an off switch can reach, and how to find a match in each.
struct Target {
    table: &'static str,
    label: &'static str,
    where_: &'static str,
    cat: &'static JsRegex,
    off: &'static str,
    on: &'static str,
}

fn targets() -> [Target; 10] {
    [
        Target { table: "tech_monitors", label: "url", where_: "url ILIKE $2", cat: js_re!(r"^(?:uptime|sites?|monitors?|websites?)$", "i"), off: "active=false", on: "active=true" },
        Target { table: "tech_gh", label: "repo || ' ' || kind", where_: "repo ILIKE $2", cat: js_re!(r"^(?:github|ci|releases?|repos?|mentions?)$", "i"), off: "active=false", on: "active=true" },
        Target { table: "tech_pkgs", label: "name", where_: "(name ILIKE $2 OR registry || ' ' || name ILIKE $2)", cat: js_re!(r"^(?:packages?|npm|pypi|crates|releases?)$", "i"), off: "active=false", on: "active=true" },
        Target { table: "tech_status", label: "name || ' status'", where_: "(name ILIKE $2 OR service ILIKE $2 OR name || ' status' ILIKE $2)", cat: js_re!(r"^(?:status|status pages?|outages?|incidents?)$", "i"), off: "active=false", on: "active=true" },
        Target { table: "tech_wallets", label: "COALESCE(label, address)", where_: "(address ILIKE $2 OR label ILIKE $2)", cat: js_re!(r"^(?:wallets?|wallet activity|activity|transactions?)$", "i"), off: "alerts=false", on: "alerts=true" },
        Target { table: "tech_gas_alerts", label: "chain || ' gas'", where_: "(chain ILIKE $2 OR chain || ' gas' ILIKE $2)", cat: js_re!(r"^(?:gas|gwei|fees?)$", "i"), off: "active=false", on: "active=true" },
        Target { table: "tech_perp_alerts", label: "coin || ' ' || kind", where_: "(coin ILIKE $2 OR coin || ' ' || kind ILIKE $2 OR coin || ' perp' ILIKE $2)", cat: js_re!(r"^(?:funding|perps?|perp moves?)$", "i"), off: "active=false", on: "active=true" },
        Target { table: "tech_markets", label: "question", where_: "question ILIKE $2", cat: js_re!(r"^(?:markets?|polymarket|odds|prediction markets?)$", "i"), off: "active=false", on: "active=true" },
        Target { table: "tech_rotations", label: "name", where_: "name ILIKE $2", cat: js_re!(r"^(?:rotations?|rotation reminders?|keys?)$", "i"), off: "active=false", on: "active=true" },
        Target { table: "tech_claims", label: "title", where_: "title ILIKE $2", cat: js_re!(r"^(?:claims?|unlocks?|airdrops?)$", "i"), off: "done=true", on: "done=false" },
    ]
}

fn active_of(table: &str) -> &'static str {
    match table {
        "tech_wallets" => "alerts",
        "tech_claims" => "NOT done",
        _ => "active",
    }
}

struct Stopped {
    table: String,
    id: i64,
    label: String,
}

/// `label.replace(/ (releases|ci|mentions|funding|move)$/, ...)`
fn kind_suffix(s: &str) -> String {
    for (k, v) in [("releases", " releases"), ("ci", " CI"), ("mentions", " mentions"), ("funding", " funding"), ("move", " perp moves")] {
        if let Some(head) = s.strip_suffix(&format!(" {k}")) {
            return format!("{head}{v}");
        }
    }
    s.to_string()
}

fn unwatch() -> Action {
    Action::new("tech.unwatch", 1, r#"Stop watching something in Work, code and crypto: a site, repo, package, status page, wallet, market or rotation by name, or a whole kind ('gas', 'funding', 'wallet', 'status', 'claims', 'uptime', 'github', 'packages', 'markets', 'rotations'). Also mutes activity alerts for a portfolio wallet without removing it from the portfolio."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"match":{"type":"string","minLength":2,"maxLength":200}},"required":["match"]}"#)
        .run(|args, ctx| async move {
            let m = args["match"].as_str().unwrap_or("").to_string();
            let raw = js_re!(r"^(?:the|my|all(?: my)?)\s+", "i").replace(js_trim(&m), "");
            let raw = js_re!(r"\s+(?:alerts?|watch(?:es)?|reminders?|pings?|notifications?)$", "i").replace(&raw, "");
            let raw = js_re!(r"^https?:\/\/", "i").replace(&raw, "");
            let raw = js_re!(r"\/$").replace(&raw, "");
            let like = format!("%{raw}%");
            let mut stopped: Vec<Stopped> = Vec::new();
            let mut muted: Vec<i64> = Vec::new();
            let all = targets();
            let by_cat: Vec<&Target> = all.iter().filter(|t| t.cat.test(&raw)).collect();
            let list: Vec<&Target> = if by_cat.is_empty() { all.iter().collect() } else { by_cat.clone() };
            for t in list {
                let sql = format!(
                    "UPDATE {} SET {} WHERE user_id=$1 AND {} AND {} RETURNING id, {} AS label",
                    t.table,
                    t.off,
                    active_of(t.table),
                    if by_cat.is_empty() { t.where_ } else { "true" },
                    t.label
                );
                let rows = if by_cat.is_empty() { ctx.db.query(&sql, params![ctx.user.id, like.clone()]).await? } else { ctx.db.query(&sql, params![ctx.user.id]).await? };
                stopped.extend(rows.iter().map(|r| Stopped { table: t.table.to_string(), id: r.int("id"), label: rs(r, "label") }));
            }
            // Portfolio wallets (the core table, read only): mute their activity alerts with a row of our own.
            let raw_lower = raw.to_lowercase();
            let portfolio: Vec<_> = watched_wallets(&ctx.db, Some(ctx.user.id))
                .await?
                .into_iter()
                .filter(|w| {
                    w.source == "portfolio"
                        && (js_re!(r"^(?:wallets?|wallet activity|activity|transactions?)$", "i").test(&raw)
                            || (by_cat.is_empty() && (w.address.to_lowercase().contains(&raw_lower) || w.label.clone().unwrap_or_default().to_lowercase().contains(&raw_lower))))
                })
                .collect();
            for w in portfolio {
                let r = ctx
                    .db
                    .one(
                        "INSERT INTO tech_wallets (user_id, chain, address, label, alerts) VALUES ($1,$2,$3,$4,false) ON CONFLICT (user_id, chain, address) DO UPDATE SET alerts=false RETURNING id",
                        params![ctx.user.id, w.chain.clone(), w.address.clone(), w.label.clone()],
                    )
                    .await?;
                let id = id_of(r)?;
                muted.push(id);
                stopped.push(Stopped { table: "portfolio".into(), id, label: w.label.clone().unwrap_or_else(|| short(&w.address)) });
            }
            if stopped.is_empty() {
                return Ok(ActionResult::reply(format!("I'm not watching anything matching \"{m}\". Say \"my watches\" to see the list.")));
            }
            for s in stopped.iter_mut() {
                if s.table == "tech_gas_alerts" {
                    s.label = format!("{} gas", chain_name(&js_re!(r" gas$").replace(&s.label, "")));
                }
            }
            let names: Vec<String> = uniq(stopped.iter().map(|s| kind_suffix(&js_re!(r"\/$").replace(&js_re!(r"^https?:\/\/").replace(&s.label, ""), ""))));
            let list = if names.len() <= 3 { names.join(", ") } else { format!("{} and {} more", names[..3].join(", "), names.len() - 3) };
            let note = if muted.is_empty() { "" } else { " Wallets stay in your portfolio; only their activity alerts stop." };
            let what = if stopped.len() == 1 { "watching".to_string() } else { format!("{} watches:", stopped.len()) };
            let items: Vec<Value> = stopped.iter().filter(|s| s.table != "portfolio").map(|s| json!([s.table, s.id])).collect();
            Ok(ActionResult::reply(format!("Stopped {what} {list}.{note}")).with_undo(json!({ "items": items, "muted": muted })))
        })
        .undo(|p, ctx| async move {
            let all = targets();
            for item in arr(p.get("items")) {
                let table = jstr(item.get(0));
                if let Some(t) = all.iter().find(|x| x.table == table) {
                    ctx.db.query(&format!("UPDATE {} SET {} WHERE id=$1 AND user_id=$2", t.table, t.on), params![item.get(1), ctx.user.id]).await?;
                }
            }
            if jlen(p.get("muted")) > 0 {
                ctx.db.query("DELETE FROM tech_wallets WHERE id = ANY($1::int[]) AND user_id=$2 AND NOT alerts", params![p.get("muted"), ctx.user.id]).await?;
            }
            Ok("Back on watch.".to_string())
        })
}
