//! Port of `lifeline-ts/src/modules/features/creative/drops.ts` (251 lines of TypeScript).
//!
//! Mint calendar and allowlists: "Azuki Elementals mint opens 3 Nov 18:00 UTC, allowlist, 0.08 ETH",
//! "public mint for X at 5pm my time", "I'm on the allowlist for X with wallet 2", "reveal for X on Friday".
//! Times in the person's zone, both zones said when they gave UTC. Reminders an hour and ten minutes
//! before are their own time-critical reminders (push with exempt); the day itself gets a brief line.

use super::chains::{chain_label, ckey_of, nft_chain, token_of, NFT_CHAIN_WORDS, TOKEN_WORDS};
use super::shared::{self as sh, add_brief_items, arg, argf, by_name, cap, clean, js_num_of, parse_moment, re_dyn, refuse_secret, say_moment, today_of, tpl, BriefItem};
use crate::base::plugins::{add_cues, add_examples, add_rules, add_schema};
use crate::base::scheduler::{cancel_job, on_job, push, schedule, NewJob, PushOpts};
use crate::prelude::*;
use std::sync::LazyLock;

const STAGES: [(&str, &str); 14] = [
    ("free", "free mint"), ("public", "public mint"), ("allowlist", "allowlist mint"), ("whitelist", "allowlist mint"), ("wl", "allowlist mint"),
    ("presale", "presale"), ("pre-sale", "presale"), ("og", "OG mint"), ("holder", "holder mint"), ("gtd", "guaranteed mint"),
    ("guaranteed", "guaranteed mint"), ("fcfs", "first-come mint"), ("mint", "mint"), ("reveal", "reveal"),
];
fn stage_name(k: &str) -> Option<&'static str> {
    STAGES.iter().find(|(s, _)| *s == k).map(|(_, v)| *v)
}
fn stage_key(w: Option<&str>) -> String {
    let k = w.unwrap_or("mint").to_lowercase();
    match k.as_str() {
        "whitelist" | "wl" => "allowlist".into(),
        "pre-sale" => "presale".into(),
        "guaranteed" => "gtd".into(),
        _ if stage_name(&k).is_some() => k,
        _ => "mint".into(),
    }
}

/// A `crt_drops` row, as node-pg returned it (and as it travels in an undo payload).
#[derive(Debug, Clone)]
struct DropRow {
    id: i64,
    name: String,
    ckey: String,
    stage: String,
    at: Option<DateTime<Utc>>,
    timed: bool,
    utc: bool,
    price: Option<String>,
    token: Option<String>,
    chain: Option<String>,
    wallet: Option<String>,
    allowlisted: bool,
    link: Option<String>,
    jobs: Value,
    raw: Value,
}

impl DropRow {
    fn from_json(v: &Value) -> DropRow {
        let s = |k: &str| match v.get(k) {
            Some(Value::String(x)) => Some(x.clone()),
            Some(Value::Number(n)) => Some(js_num_str(n.as_f64().unwrap_or(f64::NAN))),
            _ => None,
        };
        DropRow {
            id: js_num_of(v.get("id")) as i64,
            name: s("name").unwrap_or_default(),
            ckey: s("ckey").unwrap_or_default(),
            stage: s("stage").unwrap_or_default(),
            at: s("at").and_then(|x| parse_js_date(&x)),
            timed: truthy(&v["timed"]),
            utc: truthy(&v["utc"]),
            price: s("price"),
            token: s("token"),
            chain: s("chain"),
            wallet: s("wallet"),
            allowlisted: truthy(&v["allowlisted"]),
            link: s("link"),
            jobs: v.get("jobs").cloned().unwrap_or(Value::Null),
            raw: v.clone(),
        }
    }
    fn from_row(r: &Row) -> DropRow {
        DropRow::from_json(&r.to_json())
    }
}

fn jobs_of(r: &DropRow) -> Vec<i64> {
    let v = match &r.jobs {
        Value::String(s) => serde_json::from_str(s).unwrap_or(Value::Null),
        v => v.clone(),
    };
    v.as_array().map(|a| a.iter().map(|x| js_num_of(Some(x)) as i64).collect()).unwrap_or_default()
}

fn title(name: &str, stage: &str) -> String {
    if stage == "reveal" { format!("the {name} reveal") } else { format!("{name} {}", stage_name(stage).unwrap_or("mint")) }
}

/// What the rest of a drop sentence after the time said: "allowlist, 0.08 ETH", "on base", "with wallet 2", a link.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DropTail {
    pub when: String,
    pub stage: Option<String>,
    pub price: Option<f64>,
    pub token: Option<String>,
    pub chain: Option<String>,
    pub wallet: Option<String>,
    pub link: Option<String>,
}

static TAIL_PRICE: LazyLock<&'static JsRegex> =
    LazyLock::new(|| re_dyn(tpl(r"^(?:at\s+|for\s+|price\s+)?(free|\d*\.?\d+)\s*(${TOKEN_WORDS})?\b(?:\s+each)?$", &[("TOKEN_WORDS", TOKEN_WORDS)]), "i"));
static TAIL_CHAIN: LazyLock<&'static JsRegex> = LazyLock::new(|| re_dyn(tpl(r"^(?:on\s+)?(${NFT_CHAIN_WORDS})(?:\s+chain)?$", &[("NFT_CHAIN_WORDS", NFT_CHAIN_WORDS)]), "i"));
static WHEN_PRICE: LazyLock<&'static JsRegex> = LazyLock::new(|| re_dyn(tpl(r"\s+(?:at|for)\s+(\d*\.?\d+)\s*(${TOKEN_WORDS})\b", &[("TOKEN_WORDS", TOKEN_WORDS)]), "i"));
static WHEN_CHAIN: LazyLock<&'static JsRegex> = LazyLock::new(|| re_dyn(tpl(r"\s+on\s+(${NFT_CHAIN_WORDS})\b", &[("NFT_CHAIN_WORDS", NFT_CHAIN_WORDS)]), "i"));

/// The rest of a drop sentence after the time: "allowlist, 0.08 ETH", "on base", "with wallet 2", a link.
pub fn drop_tail(tail: &str) -> DropTail {
    let parts: Vec<String> = js_re!(r"\s*,\s*|\s+(?=(?:with|using|from)\s+(?:my\s+)?(?:wallet|\w+\s+wallet))|\s+(?=https?:\/\/)", "i")
        .split(tail)
        .iter()
        .map(|p| js_trim(p).to_string())
        .filter(|p| !p.is_empty())
        .collect();
    let mut out = DropTail::default();
    let mut when_bits: Vec<String> = Vec::new();
    for p in &parts {
        if let Some(m) = js_re!(r"^(?:it'?s\s+|an?\s+)?(free|public|allowlist|whitelist|wl|presale|pre-sale|og|holder|gtd|guaranteed|fcfs)(?:\s+(?:mint|phase|sale|spot))?$", "i").exec(p) {
            out.stage = Some(stage_key(m.get(1)));
            if m.str(1).to_lowercase() == "free" {
                out.price = Some(0.0);
            }
            continue;
        }
        if let Some(m) = TAIL_PRICE.exec(p)
            && (m.get(2).is_some_and(|t| !t.is_empty()) || js_re!(r"\.").test(m.str(1)) || js_re!(r"free", "i").test(m.str(1))) {
                out.price = Some(if js_re!(r"free", "i").test(m.str(1)) { 0.0 } else { js_number(m.str(1)) });
                if let Some(t) = m.get(2).filter(|t| !t.is_empty()) {
                    out.token = Some(t.to_string());
                }
                continue;
            }
        if let Some(m) = TAIL_CHAIN.exec(p) {
            out.chain = m.s(1);
            continue;
        }
        if let Some(m) = js_re!(r"^(?:with|using|from|on)?\s*(?:my\s+)?((?:wallet\s*[\w-]{1,20})|(?:[\w-]{1,20}\s+wallet))$", "i").exec(p) {
            out.wallet = m.s(1);
            continue;
        }
        if js_re!(r"^https?:\/\/", "i").test(p) {
            out.link = Some(p.clone());
            continue;
        }
        when_bits.push(p.clone());
    }
    // "18:00 UTC at 0.08 ETH on base" without commas: lift a price and a chain out of the time words.
    let mut when = when_bits.join(" ");
    if let Some(pr) = WHEN_PRICE.exec(&when) {
        if out.price.is_none() {
            out.price = Some(js_number(pr.str(1)));
        }
        if out.token.is_none() {
            out.token = pr.s(2);
        }
        when = when.replacen(pr.full(), "", 1);
    }
    if let Some(ch) = WHEN_CHAIN.exec(&when)
        && !js_re!(r"\d").test(ch.str(1)) {
            if out.chain.is_none() {
                out.chain = ch.s(1);
            }
            when = when.replacen(ch.full(), "", 1);
        }
    out.when = js_trim(&when).to_string();
    out
}

async fn cancel_jobs(db: &Db, r: &DropRow) -> Result<()> {
    for id in jobs_of(r) {
        cancel_job(db, id).await?;
    }
    Ok(())
}

/// Reminders an hour and ten minutes before, when there's a time and it's still ahead.
async fn schedule_reminders(db: &Db, user: &User, id: i64, at: DateTime<Utc>, timed: bool, now: DateTime<Utc>) -> Result<Vec<i64>> {
    if !timed {
        return Ok(Vec::new());
    }
    let mut ids: Vec<i64> = Vec::new();
    for min in [60i64, 10] {
        let run_at = at - Duration::milliseconds(min * 60_000);
        if run_at <= now {
            continue;
        }
        let payload = json!({ "id": id, "min": min, "at": at.timestamp_millis() });
        ids.push(schedule(db, NewJob { user_id: Some(user.id), kind: "crt_drop".into(), run_at: Some(run_at), payload: Some(payload), ..Default::default() }).await?);
    }
    db.query("UPDATE crt_drops SET jobs=$2 WHERE id=$1", params![id, P::json(&ids)]).await?;
    Ok(ids)
}

async fn upcoming(db: &Db, user_id: i64, now: DateTime<Utc>) -> Result<Vec<DropRow>> {
    let rows = db
        .query("SELECT * FROM crt_drops WHERE user_id=$1 AND (at IS NULL OR at > $2) ORDER BY at NULLS LAST, id", params![user_id, now - Duration::milliseconds(3 * 3_600_000)])
        .await?;
    Ok(rows.iter().map(DropRow::from_row).collect())
}

fn details(r: &DropRow) -> Vec<String> {
    let mut bits: Vec<String> = Vec::new();
    if let Some(p) = &r.price {
        let n = js_number(p);
        bits.push(if n == 0.0 { "free".into() } else { format!("{} {}", sh::num(n), r.token.as_deref().unwrap_or("ETH")) });
    }
    if let Some(c) = r.chain.as_deref().filter(|c| !c.is_empty()) {
        bits.push(format!("on {}", chain_label(c)));
    }
    let wallet = r.wallet.as_deref().filter(|w| !w.is_empty());
    if r.allowlisted {
        bits.push(match wallet {
            Some(w) => format!("you're on the allowlist with {w}"),
            None => "you're on the allowlist".into(),
        });
    } else if let Some(w) = wallet {
        bits.push(format!("with {w}"));
    }
    bits
}

fn with_details(d: &[String]) -> String {
    if d.is_empty() { String::new() } else { format!(", {}", d.join(", ")) }
}

/* ---------------- words ---------------- */

const DATEY: &str = "(?=[^,]*?(?:\\d|\\b(?:jan|feb|mar|apr|may|jun|jul|aug|sep|sept|oct|nov|dec|today|tonight|tomorrow|next|mon|tue|tues|wed|thu|thur|thurs|fri|sat|sun)[a-z]*\\b))";
const PHASE: &str = "(free|public|allowlist|whitelist|wl|presale|pre-sale|og|holder|gtd|guaranteed|fcfs)";
const WALLET: &str = "(?:\\s+(?:with|using|on|from)\\s+(?:my\\s+)?((?:wallet\\s*[\\w-]{1,20})|(?:[\\w-]{1,20}\\s+wallet)))?";

fn from_tail(name: Option<&str>, stage: Option<&str>, tail: Option<&str>) -> Option<Intent> {
    let t = drop_tail(tail.unwrap_or(""));
    let st = if t.stage.as_deref().is_some_and(|s| !s.is_empty()) || stage.is_some_and(|s| !s.is_empty()) {
        Some(t.stage.clone().unwrap_or_else(|| stage_key(stage)))
    } else {
        None
    };
    let price = match t.price {
        Some(p) => Some(p),
        None if stage.is_some_and(|s| s.to_lowercase() == "free") => Some(0.0),
        None => None,
    };
    Some(Intent::new(
        "drop.add",
        obj! {
            "name" => name.map(str::to_string),
            "stage" => st,
            "when" => t.when,
            "price" => price,
            "token" => t.token.filter(|x| !x.is_empty()),
            "chain" => t.chain.filter(|x| !x.is_empty()),
            "wallet" => t.wallet.filter(|x| !x.is_empty()),
            "link" => t.link.filter(|x| !x.is_empty()),
        },
    ))
}

fn allowlist_intent(m: &Caps) -> Option<Intent> {
    if js_re!(r"^(?:nothing|free|it|that|this|me|you|us|them)$", "i").test(js_trim(m.str(1))) {
        return None;
    }
    Some(Intent::new("drop.allowlist", obj! { "name" => m.s(1), "wallet" => m.s(2).filter(|w| !w.is_empty()) }))
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    add_schema("CREATE TABLE IF NOT EXISTS crt_drops (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), name TEXT NOT NULL, ckey TEXT NOT NULL, stage TEXT NOT NULL DEFAULT 'mint', at TIMESTAMPTZ, timed BOOLEAN NOT NULL DEFAULT true, utc BOOLEAN NOT NULL DEFAULT false, price NUMERIC, token TEXT, chain TEXT, wallet TEXT, allowlisted BOOLEAN NOT NULL DEFAULT false, link TEXT, jobs JSONB NOT NULL DEFAULT '[]', created_at TIMESTAMPTZ DEFAULT now())");
    add_schema("CREATE INDEX IF NOT EXISTS crt_drops_user ON crt_drops (user_id, at)");

    let drop_add = Action::new("drop.add", 1, r#"Put an NFT mint, allowlist or public phase, or a reveal on the person's mint calendar, with reminders an hour and ten minutes before. `when` is in their words ('3 Nov 18:00 UTC', '5pm my time', 'Friday'). Optional price, token, chain, wallet label and link. Never mints for them."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"name":{"type":"string","minLength":1,"maxLength":120},"stage":{"type":"string","maxLength":20},"when":{"type":"string","maxLength":80},"price":{"type":"number","minimum":0},"token":{"type":"string","maxLength":10},"chain":{"type":"string","maxLength":30},"wallet":{"type":"string","maxLength":40},"link":{"type":"string","maxLength":300}},"required":["name"]}"#)
        .needs(|a, _ctx| async move {
            if arg(&a, "when").is_some_and(|w| !js_trim(w).is_empty()) {
                return Ok(None);
            }
            let name = clean(arg(&a, "name").unwrap_or(""));
            let verb = if arg(&a, "stage") == Some("reveal") { "reveal" } else { "open" };
            Ok(Some(Ask::new("when", format!("When does {name} {verb}? Like \"3 Nov 18:00 UTC\" or \"Friday at 5pm\"."))))
        })
        .fill(|need, answer, _a, ctx| (need == "when" && parse_moment(answer, &ctx.user, ctx.now).is_some()).then(|| obj! { "when" => answer }))
        .run(|a, ctx| async move {
            if let Some(bad) = refuse_secret(&[arg(&a, "name"), arg(&a, "wallet")]) {
                bail!(bad);
            }
            let name = cap(&clean(arg(&a, "name").unwrap_or("")));
            let Some(m) = parse_moment(arg(&a, "when").unwrap_or(""), &ctx.user, ctx.now) else {
                bail!("I couldn't read a time in \"{}\". When does it open? Like \"3 Nov 18:00 UTC\" or \"Friday at 5pm\".", arg(&a, "when").unwrap_or("undefined"));
            };
            if m.at.timestamp_millis() < ctx.now.timestamp_millis() - 3_600_000 {
                bail!("That time has already passed. When is it?");
            }
            let stage = stage_key(arg(&a, "stage"));
            let price = argf(&a, "price");
            let token = token_of(arg(&a, "token")).or_else(|| price.map(|_| if nft_chain(arg(&a, "chain")).as_deref() == Some("solana") { "SOL".into() } else { "ETH".into() }));
            let ck = ckey_of(&name);
            // An allowlist note waiting for a time, or the same phase again, is updated rather than doubled.
            let prev = ctx
                .db
                .one("SELECT * FROM crt_drops WHERE user_id=$1 AND ckey=$2 AND (stage=$3 OR (at IS NULL AND $3 <> 'reveal')) ORDER BY at NULLS FIRST LIMIT 1", params![ctx.user.id, ck.clone(), stage.clone()])
                .await?
                .map(|r| DropRow::from_row(&r));
            let id = if let Some(p) = &prev {
                cancel_jobs(&ctx.db, p).await?;
                let st = if p.stage == "allowlist" && stage == "mint" { "allowlist".to_string() } else { stage.clone() };
                ctx.db
                    .query(
                        "UPDATE crt_drops SET name=$2, stage=$3, at=$4, timed=$5, utc=$6, price=COALESCE($7, price), token=COALESCE($8, token), chain=COALESCE($9, chain), wallet=COALESCE($10, wallet), link=COALESCE($11, link) WHERE id=$1",
                        params![p.id, name.clone(), st, m.at, m.timed, m.utc, price, token.clone(), nft_chain(arg(&a, "chain")), arg(&a, "wallet"), arg(&a, "link")],
                    )
                    .await?;
                p.id
            } else {
                ctx.db
                    .one(
                        "INSERT INTO crt_drops (user_id, name, ckey, stage, at, timed, utc, price, token, chain, wallet, link) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12) RETURNING id",
                        params![ctx.user.id, name.clone(), ck.clone(), stage.clone(), m.at, m.timed, m.utc, price, token.clone(), nft_chain(arg(&a, "chain")), arg(&a, "wallet"), arg(&a, "link")],
                    )
                    .await?
                    .ok_or_else(|| anyhow!("no id returned"))?
                    .int("id")
            };
            schedule_reminders(&ctx.db, &ctx.user, id, m.at, m.timed, ctx.now).await?;
            let r = DropRow::from_row(&ctx.db.one("SELECT * FROM crt_drops WHERE id=$1", params![id]).await?.ok_or_else(|| anyhow!("drop {id} is gone"))?);
            let when = say_moment(m.at, m.timed, m.utc, &ctx.user, ctx.now);
            let extra = details(&r);
            let remind = if m.timed {
                if m.at.timestamp_millis() - ctx.now.timestamp_millis() > 3_600_000 { "I'll remind you an hour before and 10 minutes before." } else { "I'll remind you 10 minutes before." }
            } else {
                "I'll put it in your brief that morning; tell me the time if you want a reminder."
            };
            let kind = if r.stage == "reveal" { "reveal" } else { "mint" };
            let reply = format!("{}, {when}{}. {remind} Say \"cancel the {name} {kind}\" to drop it.", cap(&title(&r.name, &r.stage)), with_details(&extra));
            Ok(ActionResult::reply(reply).with_undo(json!({ "id": id, "prev": prev.map(|p| p.raw).unwrap_or(Value::Null) })))
        })
        .undo(|p, ctx| async move {
            if let Some(r) = ctx.db.one("SELECT * FROM crt_drops WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await? {
                cancel_jobs(&ctx.db, &DropRow::from_row(&r)).await?;
            }
            if !truthy(&p["prev"]) {
                ctx.db.query("DELETE FROM crt_drops WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
                return Ok("Taken off your mint calendar.".to_string());
            }
            let o = &p["prev"];
            ctx.db
                .query(
                    "UPDATE crt_drops SET name=$2, stage=$3, at=$4, timed=$5, utc=$6, price=$7, token=$8, chain=$9, wallet=$10, link=$11 WHERE id=$1",
                    params![&o["id"], &o["name"], &o["stage"], &o["at"], &o["timed"], &o["utc"], &o["price"], &o["token"], &o["chain"], &o["wallet"], &o["link"]],
                )
                .await?;
            let od = DropRow::from_json(o);
            if truthy(&o["at"])
                && let Some(at) = od.at {
                    schedule_reminders(&ctx.db, &ctx.user, od.id, at, od.timed, ctx.now).await?;
                }
            Ok("Back how it was.".to_string())
        });

    let drop_allowlist = Action::new("drop.allowlist", 1, r#"Note that the person is on the allowlist (whitelist, WL) for an NFT mint, optionally with which wallet. Joins the mint on their calendar if it's there."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"name":{"type":"string","minLength":1,"maxLength":120},"wallet":{"type":"string","maxLength":40}},"required":["name"]}"#)
        .run(|a, ctx| async move {
            if let Some(bad) = refuse_secret(&[arg(&a, "name"), arg(&a, "wallet")]) {
                bail!(bad);
            }
            let name = cap(&clean(arg(&a, "name").unwrap_or("")));
            let ck = ckey_of(&name);
            let rows: Vec<DropRow> = upcoming(&ctx.db, ctx.user.id, ctx.now).await?.into_iter().filter(|r| r.stage != "reveal").collect();
            let hit = rows.iter().find(|r| r.ckey == ck).cloned().or_else(|| by_name(&rows, |r: &DropRow| vec![Some(r.name.clone())], &name).into_iter().next());
            let wallet = arg(&a, "wallet");
            let with = wallet.filter(|w| !w.is_empty()).map(|w| format!(" with {w}")).unwrap_or_default();
            if let Some(hit) = hit {
                ctx.db.query("UPDATE crt_drops SET allowlisted=true, wallet=COALESCE($2, wallet) WHERE id=$1", params![hit.id, wallet]).await?;
                let when = match hit.at {
                    Some(at) => format!(" It opens {}, and I'll remind you before.", say_moment(at, hit.timed, hit.utc, &ctx.user, ctx.now)),
                    None => String::new(),
                };
                return Ok(ActionResult::reply(format!("You're on the allowlist for {}{with}.{when}", hit.name))
                    .with_undo(json!({ "id": hit.id, "was": { "allowlisted": hit.allowlisted, "wallet": hit.wallet } })));
            }
            let id = ctx
                .db
                .one("INSERT INTO crt_drops (user_id, name, ckey, stage, allowlisted, wallet) VALUES ($1,$2,$3,'allowlist',true,$4) RETURNING id", params![ctx.user.id, name.clone(), ck, wallet])
                .await?
                .ok_or_else(|| anyhow!("no id returned"))?
                .int("id");
            Ok(ActionResult::reply(format!("You're on the allowlist for {name}{with}. When does it open? Say it like \"{name} mint opens Friday 18:00 UTC\" and I'll remind you an hour and 10 minutes before."))
                .with_undo(json!({ "id": id, "created": true })))
        })
        .undo(|p, ctx| async move {
            if truthy(&p["created"]) {
                ctx.db.query("DELETE FROM crt_drops WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            } else {
                ctx.db.query("UPDATE crt_drops SET allowlisted=$2, wallet=$3 WHERE id=$1 AND user_id=$4", params![&p["id"], &p["was"]["allowlisted"], &p["was"]["wallet"], ctx.user.id]).await?;
            }
            Ok("Taken back.".to_string())
        });

    let drop_list = Action::new("drop.list", 1, r#"Show the person's upcoming NFT mints, allowlist phases and reveals, in their time zone."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .run(|_a, ctx| async move {
            let rows = upcoming(&ctx.db, ctx.user.id, ctx.now).await?;
            if rows.is_empty() {
                return Ok(ActionResult::reply("No mints on your calendar. Say \"Azuki Elementals mint opens 3 Nov 18:00 UTC, allowlist, 0.08 ETH\" and I'll remind you before it opens."));
            }
            let mut out = vec![if rows.len() == 1 { "One thing on your mint calendar:".to_string() } else { format!("{} things on your mint calendar:", rows.len()) }];
            for r in rows.iter().take(10) {
                let when = match r.at {
                    Some(at) => say_moment(at, r.timed, r.utc, &ctx.user, ctx.now),
                    None => "time not set".into(),
                };
                out.push(format!("- {}: {}{}", cap(&when), title(&r.name, &r.stage), with_details(&details(r))));
            }
            if rows.len() > 10 {
                out.push(format!("- and {} more", rows.len() - 10));
            }
            Ok(ActionResult::reply(out.join("\n")))
        });

    let drop_cancel = Action::new("drop.cancel", 1, r#"Take a mint, allowlist phase or reveal off the person's mint calendar, and its reminders with it. Matches by collection name."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"name":{"type":"string","minLength":1,"maxLength":120},"stage":{"type":"string","maxLength":20}},"required":["name"]}"#)
        .run(|a, ctx| async move {
            let rows = upcoming(&ctx.db, ctx.user.id, ctx.now).await?;
            let typed = arg(&a, "name").unwrap_or("");
            let ck = ckey_of(&clean(typed));
            let mut hits: Vec<DropRow> = rows.iter().filter(|r| r.ckey == ck).cloned().collect();
            if hits.is_empty() {
                hits = by_name(&rows, |r: &DropRow| vec![Some(r.name.clone())], typed);
            }
            match arg(&a, "stage") {
                Some("reveal") => hits.retain(|r| r.stage == "reveal"),
                Some(s) if !s.is_empty() => hits.retain(|r| r.stage != "reveal"),
                _ => {}
            }
            if hits.is_empty() {
                bail!("There's nothing called {} on your mint calendar. Say \"my upcoming mints\" to see what is.", clean(typed));
            }
            for r in &hits {
                cancel_jobs(&ctx.db, r).await?;
                ctx.db.query("DELETE FROM crt_drops WHERE id=$1", params![r.id]).await?;
            }
            let what = if hits.len() == 1 { cap(&title(&hits[0].name, &hits[0].stage)) } else { format!("{} {} dates", hits.len(), hits[0].name) };
            let pron = if hits.len() == 1 { "its" } else { "their" };
            Ok(ActionResult::reply(format!("{what}, off your calendar, with {pron} reminders.")).with_undo(json!({ "rows": hits.iter().map(|r| r.raw.clone()).collect::<Vec<_>>() })))
        })
        .undo(|p, ctx| async move {
            for o in p["rows"].as_array().cloned().unwrap_or_default() {
                let id = ctx
                    .db
                    .one(
                        "INSERT INTO crt_drops (user_id, name, ckey, stage, at, timed, utc, price, token, chain, wallet, allowlisted, link) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13) RETURNING id",
                        params![ctx.user.id, &o["name"], &o["ckey"], &o["stage"], &o["at"], &o["timed"], &o["utc"], &o["price"], &o["token"], &o["chain"], &o["wallet"], &o["allowlisted"], &o["link"]],
                    )
                    .await?
                    .ok_or_else(|| anyhow!("no id returned"))?
                    .int("id");
                let od = DropRow::from_json(&o);
                if truthy(&o["at"])
                    && let Some(at) = od.at {
                        schedule_reminders(&ctx.db, &ctx.user, id, at, od.timed, ctx.now).await?;
                    }
            }
            Ok("Back on your calendar.".to_string())
        });

    crate::policy::registry::register(vec![drop_add, drop_allowlist, drop_list, drop_cancel]);

    // The person's own reminder: through quiet hours and calm mode, since they set it and it can't wait.
    on_job("crt_drop", |job, deps| async move {
        let Some(row) = deps.db.one("SELECT * FROM crt_drops WHERE id=$1", params![&job.payload["id"]]).await? else { return Ok(()) };
        let r = DropRow::from_row(&row);
        let Some(at) = r.at else { return Ok(()) };
        if at.timestamp_millis() as f64 != js_num_of(job.payload.get("at")) {
            return Ok(());
        }
        let Some(user) = deps.get_user(job.user_id.unwrap_or_default()).await else { return Ok(()) };
        let tz = sh::tz_of(&user.tz);
        let local = at.with_timezone(&tz).format("%H:%M").to_string();
        let utc = if r.utc && sh::offset_min(tz, at) != 0 { format!(" ({} UTC)", at.format("%H:%M")) } else { String::new() };
        let verb = if r.stage == "reveal" { "is" } else { "opens" };
        let d = details(&r);
        let min60 = job.payload.get("min").and_then(Value::as_f64) == Some(60.0);
        let head = if min60 { format!("{} {verb} in an hour, at {local}{utc}.", cap(&title(&r.name, &r.stage))) } else { format!("{} {verb} in 10 minutes.", cap(&title(&r.name, &r.stage))) };
        let tail = if r.stage == "reveal" { "" } else if min60 { " Use only the project's official link, and never sign anything you don't understand." } else { "" };
        let dl = if d.is_empty() { String::new() } else { format!(" {}.", cap(&d.join(", "))) };
        let link = match r.link.as_deref() {
            Some(l) if !l.is_empty() && min60 => format!("\n{l}"),
            _ => String::new(),
        };
        push(&deps, &user, "reminder", &format!("{head}{dl}{tail}{link}"), PushOpts { exempt: true, buttons: None, now: Some(Utc::now()) }).await?;
        Ok(())
    });

    // The day of a drop, and the day before, in the brief.
    add_brief_items(|db, user, now, _peek| async move {
        let today = today_of(&user, now);
        let rows = db
            .query(
                "SELECT * FROM crt_drops WHERE user_id=$1 AND at IS NOT NULL AND at > $2 AND at < $3 ORDER BY at",
                params![user.id, now - Duration::milliseconds(3_600_000), now + Duration::milliseconds(2 * 86_400_000)],
            )
            .await?;
        let tz = sh::tz_of(&user.tz);
        let mut out: Vec<BriefItem> = Vec::new();
        for row in &rows {
            let r = DropRow::from_row(row);
            let Some(at) = r.at else { continue };
            let day = at.with_timezone(&tz).format("%Y-%m-%d").to_string();
            let when = say_moment(at, r.timed, r.utc, &user, now);
            if day == today {
                let al = if r.allowlisted { ", you're on the allowlist" } else { "" };
                out.push(BriefItem::new(5.0, format!("{} {}{al}", cap(&title(&r.name, &r.stage)), js_re!(r"^today").replace(&when, "today"))));
            } else if day > today && day <= sh::add_days(&today, 1) {
                out.push(BriefItem::new(18.0, format!("{} {when}", cap(&title(&r.name, &r.stage)))));
            }
        }
        Ok(out)
    });

    let vars: &[(&str, &str)] = &[("PHASE", PHASE), ("DATEY", DATEY), ("WALLET", WALLET)];
    add_rules(vec![
        rule(
            re_dyn(tpl(r"^(?!(?:remind|ping|tell|alert|nudge|don'?t|can you|please|cancel)\b)(?!(?:the\s+|my\s+)?(?:school|kids?|children|nursery|daycare|creche|laundry|parcel|price|prices|stock|stocks|market|temperature|weight|rain|rate|rates|pressure|petrol|fuel)\b)(?:the\s+)?(.+?)\s+(?:${PHASE}\s+)?(?:mint|drop)\s+(?:opens|starts|begins|goes live|is live|is|happens|on|at)\s+(?:on\s+|at\s+)?${DATEY}(.+)$", vars), "i"),
            |m| from_tail(m.get(1), m.get(2), m.get(3)),
        ),
        rule(
            re_dyn(tpl(r"^(?:the\s+)?(?:${PHASE}\s+)?mint\s+(?:for|of)\s+(.+?)\s+(?:(?:opens|starts|begins|goes live|is)\s+(?:on\s+|at\s+)?|(?:on|at)\s+)${DATEY}(.+)$", vars), "i"),
            |m| from_tail(m.get(2), m.get(1), m.get(3)),
        ),
        rule(re_dyn(tpl(r"^(?:the\s+)?reveal\s+(?:for|of)\s+(.+?)\s+(?:is\s+)?(?:on|at)\s+${DATEY}(.+)$", vars), "i"), |m| from_tail(m.get(1), Some("reveal"), m.get(2))),
        rule(
            re_dyn(tpl(r"^(?!(?:the\s+)?(?:gender|baby|big|grand|surprise|party)\b)(?:the\s+)?(.+?)\s+reveals?\s+(?:is\s+)?(?:on\s+|at\s+)?${DATEY}(.+)$", vars), "i"),
            |m| from_tail(m.get(1), Some("reveal"), m.get(2)),
        ),
        rule(re_dyn(tpl(r"^(?:i'?m|i am|we'?re)\s+(?:on\s+(?:the\s+)?(?:allowlist|whitelist|wl|al)|allowlisted|whitelisted|wl'?d)\s+(?:for|on)\s+(.+?)${WALLET}$", vars), "i"), allowlist_intent),
        rule(re_dyn(tpl(r"^(?:i\s+)?got\s+(?:the\s+|an?\s+)?(?:allowlist|whitelist|wl|al)(?:\s+spot)?\s+(?:for|on)\s+(.+?)${WALLET}$", vars), "i"), allowlist_intent),
        rule(re_dyn(tpl(r"^(?:i'?m|i am)\s+on\s+the\s+(.+?)\s+(?:allowlist|whitelist|wl)${WALLET}$", vars), "i"), allowlist_intent),
        rule(
            js_re!(r"^(?:my\s+|show\s+my\s+|any\s+)?(?:upcoming\s+(?:mints|drops|reveals)|mint\s+(?:calendar|schedule)|drop\s+calendar|allowlists|whitelists)(?:\s+coming\s+up)?\??$|^(?:what|which)\s+mints\s+(?:are|have i got)\s+coming(?:\s+up)?\??$", "i"),
            |_| Some(Intent::bare("drop.list")),
        ),
        rule(
            js_re!(r"^(?:cancel|remove|delete|drop|forget)\s+(?:the\s+|my\s+)?(.+?)\s+(mint|reveal|drop|allowlist)(?:\s+reminders?)?(?:\s+from\s+my\s+(?:mint\s+)?calendar)?$", "i"),
            |m| Some(Intent::new("drop.cancel", obj! { "name" => m.s(1), "stage" => if m.str(2).to_lowercase() == "reveal" { "reveal" } else { "mint" } })),
        ),
    ]);
    add_examples("drop.add", &["Azuki Elementals mint opens 3 Nov 18:00 UTC, allowlist, 0.08 ETH", "public mint for Lagos Nights Pass at 5pm my time", "reveal for Azuki Elementals on Friday", "Seoul Souls free mint starts tomorrow at 15:00 on base", "the Mad Lads drop is on 20 Nov at 17:00 UTC, 2 SOL"]);
    add_examples("drop.allowlist", &["I'm on the allowlist for Azuki Elementals with wallet 2", "got WL for Seoul Souls", "I'm on the Azuki Elementals allowlist"]);
    add_examples("drop.list", &["my upcoming mints", "mint calendar", "upcoming drops"]);
    add_examples("drop.cancel", &["cancel the Azuki Elementals mint", "remove the Seoul Souls reveal"]);
    add_cues("drop", &["mint opens", "mint calendar", "allowlist", "whitelist", "wl", "public mint", "presale", "reveal", "drop", "upcoming mints", "mint time"]);
}
