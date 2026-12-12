//! Port of `lifeline-ts/src/modules/features/safety/incident.ts` (145 lines of TypeScript).
//!
//! Evidence and incident log: harassment at work, a landlord dispute, a bad vendor. Each entry is stored
//! with its time and a SHA-256 hash that includes the previous entry's hash, so changing or removing any
//! entry breaks every hash after it. Private: never in the brief, Wrapped or any shared view.

use super::pdf::{incident_pdf, IncidentPdfEntry, IncidentPdfInput};
use super::shared::{fmt_in, keep_ending, looks_secret, own_email, secret_refusal, trim_end_js};
use crate::base::email::{can_email, send_email, EmailOpts};
use crate::base::plugins::{add_capability, add_cues, add_examples, add_rules, add_schema, Card};
use crate::policy::registry::register as register_actions;
use crate::prelude::*;
use base64::Engine as _;
use sha2::{Digest, Sha256};

/// `"0".repeat(64)`
pub const GENESIS: &str = "0000000000000000000000000000000000000000000000000000000000000000";

#[derive(Debug, Clone)]
pub struct Entry {
    pub id: i64,
    pub seq: i64,
    pub logged_at: DateTime<Utc>,
    pub text: String,
    pub prev_hash: String,
    pub hash: String,
}

fn entry(r: &Row) -> Entry {
    Entry {
        id: r.int("id"),
        seq: r.int("seq"),
        logged_at: r.time("logged_at").unwrap_or_default(),
        text: r.string("text"),
        prev_hash: r.string("prev_hash"),
        hash: r.string("hash"),
    }
}

/// The hash of one entry: its number, its time, its words and the hash before it.
pub fn entry_hash(seq: i64, logged_at: &str, text: &str, prev: &str) -> String {
    hex::encode(Sha256::digest(format!("{seq}\n{logged_at}\n{text}\n{prev}").as_bytes()))
}

async fn all(db: &Db, user_id: i64) -> Result<Vec<Entry>> {
    Ok(db.query("SELECT * FROM safety_incidents WHERE user_id=$1 ORDER BY seq", params![user_id]).await?.iter().map(entry).collect())
}

/// Walk the chain. Returns the first entry number that doesn't match, or null when it all holds.
pub fn verify_chain(rows: &[Entry]) -> Option<i64> {
    let mut prev = GENESIS.to_string();
    for r in rows {
        if r.prev_hash != prev || entry_hash(r.seq, &iso(&r.logged_at), &r.text, &r.prev_hash) != r.hash {
            return Some(r.seq);
        }
        prev = r.hash.clone();
    }
    None
}

fn when(d: DateTime<Utc>, tz: &str) -> String {
    fmt_in(d, tz, "%a %-d %b %Y, %H:%M")
}

fn incident_log() -> Action {
    Action::new("incident.log", 1, r#"Add an entry to the person's private incident log (harassment, a landlord or vendor dispute, anything they may need evidence of later). 'text' is what happened, in their words. Each entry is time-stamped and hash-chained so it's tamper-evident."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"text":{"type":"string","minLength":2,"maxLength":4000}},"required":["text"]}"#)
        .run(|args, ctx| async move {
            let raw = args.get("text").and_then(Value::as_str).unwrap_or("").to_string();
            if let Some(secret) = looks_secret(&raw) {
                return Ok(ActionResult::reply(secret_refusal(&secret)));
            }
            let last = ctx.db.one("SELECT * FROM safety_incidents WHERE user_id=$1 ORDER BY seq DESC LIMIT 1", params![ctx.user.id]).await?.as_ref().map(entry);
            let seq = last.as_ref().map(|l| l.seq).unwrap_or(0) + 1;
            let prev = last.as_ref().map(|l| l.hash.clone()).unwrap_or_else(|| GENESIS.to_string());
            let at = iso(&ctx.now);
            let text = keep_ending(&raw, ctx.source_message.as_deref());
            let hash = entry_hash(seq, &at, &text, &prev);
            let id = ctx
                .db
                .one("INSERT INTO safety_incidents (user_id, seq, logged_at, text, prev_hash, hash) VALUES ($1,$2,$3,$4,$5,$6) RETURNING id", params![ctx.user.id, seq, at, text, prev, hash])
                .await?
                .map(|r| r.int("id"))
                .unwrap_or_default();
            Ok(ActionResult::reply(format!(
                "Logged, {}. That's entry {seq} in your incident log. Say \"export my incident log\" for the full timeline.",
                when(ctx.now, &ctx.user.tz)
            ))
            .with_undo(json!({ "id": id, "seq": seq })))
        })
        .undo(|p, ctx| async move {
            let r = ctx
                .db
                .query(
                    "DELETE FROM safety_incidents WHERE id=$1 AND user_id=$2 AND seq = (SELECT max(seq) FROM safety_incidents WHERE user_id=$2) RETURNING id",
                    params![p.get("id").cloned().unwrap_or(Value::Null), ctx.user.id],
                )
                .await?;
            Ok(if !r.is_empty() { "Taken out of your incident log." } else { "A newer entry came after it, so I left it in to keep the log intact." }.to_string())
        })
}

fn incident_show() -> Action {
    Action::new("incident.show", 1, r#"Show the person's incident log, briefly: the latest entries with their times."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#).run(|_a, ctx| async move {
        let rows = all(&ctx.db, ctx.user.id).await?;
        if rows.is_empty() {
            return Ok(ActionResult::reply("Your incident log is empty. Say \"log incident:\" and what happened whenever you need to."));
        }
        let shown = &rows[rows.len().saturating_sub(8)..];
        let lines: Vec<String> = shown
            .iter()
            .map(|r| {
                let t = if js_len(&r.text) > 80 { format!("{}...", trim_end_js(&js_slice(&r.text, 0, Some(77)))) } else { r.text.clone() };
                format!("- {}: {t}", fmt_in(r.logged_at, &ctx.user.tz, "%-d %b, %H:%M"))
            })
            .collect();
        Ok(ActionResult::reply(format!(
            "Your incident log, {} {}{}:\n{}\n\nSay \"export my incident log\" for the full timeline with hashes.",
            rows.len(),
            if rows.len() == 1 { "entry" } else { "entries" },
            if rows.len() > shown.len() { ", the latest 8" } else { "" },
            lines.join("\n")
        )))
    })
}

pub fn timeline(rows: &[Entry], tz: &str, name: Option<&str>, now: DateTime<Utc>) -> String {
    let head = format!("Incident log{}, exported {} ({tz})", name.filter(|n| !n.is_empty()).map(|n| format!(" of {n}")).unwrap_or_default(), when(now, tz));
    let body = rows.iter().map(|r| format!("{}. {}\n{}\nsha256: {}", r.seq, when(r.logged_at, tz), r.text, r.hash)).collect::<Vec<_>>().join("\n\n");
    format!("{head}\nEach hash covers the entry and the hash before it.\n\n{body}")
}

fn incident_export() -> Action {
    Action::new("incident.export", 1, r#"Export the person's whole incident log as a PDF (and a plain-text timeline by email) with each entry's time and hash, check the chain is intact, and email it to their own confirmed address if they have one."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#).run(|_a, ctx| async move {
        let rows = all(&ctx.db, ctx.user.id).await?;
        if rows.is_empty() {
            return Ok(ActionResult::reply("Your incident log is empty, so there's nothing to export yet."));
        }
        let broken = verify_chain(&rows);
        let text = timeline(&rows, &ctx.user.tz, ctx.user.name.as_deref(), ctx.now);
        let to = if can_email() { own_email(&ctx.db, &ctx.user).await? } else { None };
        let mailed = match to.as_deref().filter(|t| !t.is_empty()) {
            Some(t) => send_email(t, "Your incident log", &text, EmailOpts::default()).await,
            None => false,
        };
        let check = match broken {
            Some(b) => format!("Entry {b} doesn't match its hash, so something changed from there on."),
            None => "The chain checks out: no entry has been changed or removed.".to_string(),
        };
        let sent = if mailed { format!(" I've emailed a copy to {}.", to.unwrap_or_default()) } else { String::new() };
        let pdf = export_pdf(&rows, &ctx.user.tz, ctx.user.name.as_deref(), ctx.now, &check).await;
        // No PDF (it failed to build): the whole timeline as text, as before.
        let Some((missing, file)) = pdf else { return Ok(ActionResult::reply(format!("{check}{sent}\n\n```\n{text}\n```"))) };
        let n = format!("{} {}", rows.len(), if rows.len() == 1 { "entry" } else { "entries" });
        let exact = if missing { format!("\n\nA few characters in your entries aren't in the PDF's font, so here is the exact text too:\n\n```\n{text}\n```") } else { String::new() };
        Ok(ActionResult::reply(format!("{check} Your incident log is attached as a PDF, {n} with their times and hashes.{sent}{exact}")).with_file(file))
    })
}

async fn export_pdf(rows: &[Entry], tz: &str, name: Option<&str>, now: DateTime<Utc>, status: &str) -> Option<(bool, FileAtt)> {
    let input = IncidentPdfInput {
        name: name.map(str::to_string),
        tz: tz.to_string(),
        status: status.to_string(),
        exported: when(now, tz),
        entries: rows.iter().map(|e| IncidentPdfEntry { seq: e.seq, when: when(e.logged_at, tz), text: e.text.clone(), hash: e.hash.clone() }).collect(),
    };
    match incident_pdf(input).await {
        Ok(r) => {
            let day = fmt_in(now, tz, "%Y-%m-%d");
            Some((r.missing, FileAtt { data: base64::engine::general_purpose::STANDARD.encode(&r.bytes), name: format!("incident-log-{day}.pdf"), mime: "application/pdf".into() }))
        }
        Err(e) => {
            warn!(err = %e, "incident pdf failed");
            None
        }
    }
}

fn incident_forget() -> Action {
    Action::new("incident.forget", 2, r#"Delete the person's whole incident log for good. Always confirmed first."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .echo(|_a, _ctx| "This deletes your whole incident log for good, every entry and its hash. Export it first if you might need it.".to_string())
        .run(|_a, ctx| async move {
            let r = ctx.db.query("DELETE FROM safety_incidents WHERE user_id=$1 RETURNING id", params![ctx.user.id]).await?;
            Ok(ActionResult::reply(if !r.is_empty() {
                format!("Your incident log is deleted, all {} {}.", r.len(), if r.len() == 1 { "entry" } else { "entries" })
            } else {
                "Your incident log was already empty.".to_string()
            }))
        })
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    add_schema("CREATE TABLE IF NOT EXISTS safety_incidents (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), seq INT NOT NULL, logged_at TIMESTAMPTZ NOT NULL, text TEXT NOT NULL, prev_hash TEXT NOT NULL, hash TEXT NOT NULL, UNIQUE (user_id, seq))");

    register_actions(vec![incident_log(), incident_show(), incident_export(), incident_forget()]);

    add_rules(vec![
        rule(js_re!(r"^(?:log|record|add) (?:an? )?(?:incident|evidence)(?: (?:log )?entry)?[:,-]?\s+([\s\S]{2,})$", "i"), |m| Some(Intent::new("incident.log", obj! { "text" => js_trim(m.str(1)).to_string() }))),
        rule(js_re!(r"^(?:show|open|see|view) (?:me )?my (?:incident|evidence) log$|^(?:my )?(?:incident|evidence) log$", "i"), |_| Some(Intent::new("incident.show", obj! {}))),
        rule(js_re!(r"^(?:export|download|send me|email me) (?:a copy of )?my (?:incident|evidence) log$|^verify my (?:incident|evidence) log$", "i"), |_| Some(Intent::new("incident.export", obj! {}))),
        rule(js_re!(r"^(?:forget|delete|erase|clear|wipe) (?:my )?(?:incident|evidence) log$", "i"), |_| Some(Intent::new("incident.forget", obj! {}))),
    ]);
    add_examples("incident.log", &["log incident: my manager shouted at me in front of the team again", "log incident landlord entered the flat without notice"]);
    add_examples("incident.show", &["show my incident log", "incident log"]);
    add_examples("incident.export", &["export my incident log", "verify my incident log"]);
    add_examples("incident.forget", &["delete my incident log"]);
    add_cues("incident", &["incident", "evidence", "harass", "landlord", "record what happened", "log what happened", "timeline", "dispute", "abuse", "bullying"]);
    add_capability(
        Card {
            key: "incident_log".into(),
            name: "Incident log".into(),
            cues: ["incident log", "evidence log", "harassment", "landlord dispute", "keep a record of what happened"].map(String::from).to_vec(),
            what: "A private, time-stamped record of things you may need evidence of later: harassment at work, a landlord or a bad vendor. Each entry is sealed with a hash linked to the one before, so any change shows.".into(),
            say: ["log incident: what happened", "show my incident log", "export my incident log"].map(String::from).to_vec(),
            then: "It's never in your brief or anywhere shared. Export it as a PDF whenever you need it; say \"delete my incident log\" to remove it.".into(),
            limits: None,
        },
        "Safety",
    );
}
