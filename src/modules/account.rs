//! Port of `lifeline-ts/src/modules/account.ts` (162 lines of TypeScript).
//!
//! Your data, in your hands:
//!   "export my data"      everything lifeline keeps about you, as one JSON file
//!   "delete my account"   everything gone, after a yes (tier 2), in about a minute
//! And a retention rule for everyone: the conversation log is kept 180 days, the audit log a year.
//! What you asked lifeline to keep (reminders, lists, logs, memories) stays until you delete it.
//!
//! Both walk the database's own foreign keys, so a table a feature adds later is covered without a list to keep up:
//! every table with a `user_id`, and every row that hangs off one of those rows.
#![allow(unused_imports)]

use crate::base::plugins::{add_capability, add_examples, add_rules, add_system_job, Card};
use crate::base::scheduler::{on_job, schedule, NewJob};
use crate::prelude::*;
use base64::Engine as _;
use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

pub const KEEP_MESSAGES_DAYS: i64 = 180;
pub const KEEP_AUDIT_DAYS: i64 = 365;

#[derive(Debug, Clone, PartialEq)]
struct Fk { child: String, col: String, parent: String, pcol: String, nullable: bool }

fn ident(s: &str) -> String {
    format!("\"{}\"", js_re!(r#"""#, "g").replace(s, "\"\""))
}

async fn foreign_keys(db: &Db) -> Result<Vec<Fk>> {
    let rows = db
        .query(
            "\n    SELECT cl.relname AS child, a.attname AS col, pl.relname AS parent, pa.attname AS pcol, NOT a.attnotnull AS nullable\n    FROM pg_constraint c\n    JOIN pg_class cl ON cl.oid = c.conrelid JOIN pg_namespace n ON n.oid = cl.relnamespace\n    JOIN pg_class pl ON pl.oid = c.confrelid\n    JOIN pg_attribute a ON a.attrelid = c.conrelid AND a.attnum = c.conkey[1]\n    JOIN pg_attribute pa ON pa.attrelid = c.confrelid AND pa.attnum = c.confkey[1]\n    WHERE c.contype = 'f' AND n.nspname = current_schema() AND array_length(c.conkey, 1) = 1",
            params![],
        )
        .await?;
    Ok(rows.iter().map(|r| Fk { child: r.string("child"), col: r.string("col"), parent: r.string("parent"), pcol: r.string("pcol"), nullable: r.flag("nullable") }).collect())
}
async fn user_tables(db: &Db) -> Result<Vec<String>> {
    let r = db.query("SELECT table_name AS t FROM information_schema.columns WHERE table_schema = current_schema() AND column_name = 'user_id' ORDER BY table_name", params![]).await?;
    Ok(r.iter().map(|x| x.string("t")).filter(|t| t != "users").collect())
}

/// Everything about one person, table by table: their rows, and the rows that hang off them (a habit's check-ins).
pub async fn export_user(db: &Db, user_id: i64) -> Result<Map<String, Value>> {
    let mut out: Map<String, Value> = Map::new();
    let user = db.one("SELECT id, name, tz, digest_hour, quiet_start, quiet_end, prefs, email, preferred_channel, created_at FROM users WHERE id=$1", params![user_id]).await?;
    // Codes still in flight (an email being confirmed) would let someone holding the file finish what the person started.
    if let Some(user) = user {
        let mut u = match user.to_json() {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        let mut prefs = match user.json("prefs") {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        for k in ["homeMsg", "thread", "photoSuggestions", "emailPending"] {
            prefs.shift_remove(k);
        }
        u.insert("prefs".into(), Value::Object(prefs));
        out.insert("you".into(), Value::Array(vec![Value::Object(u)]));
    }
    let fks = foreign_keys(db).await?;
    // Sign-in tokens, link codes, in-flight buttons and notification keys: live secrets, so they stay out of the file.
    let skip = ["sessions", "pending_actions", "undo_stack", "link_codes", "push_subscriptions", "job_runs", "push_log", "model_events"];
    for t in user_tables(db).await? {
        if skip.contains(&t.as_str()) {
            continue;
        }
        let rows = db.query(&format!("SELECT * FROM {} WHERE user_id=$1", ident(&t)), params![user_id]).await.unwrap_or_default();
        if !rows.is_empty() {
            out.insert(t.clone(), Value::Array(rows.iter().map(Row::to_json).collect()));
        }
        for fk in fks.iter().filter(|f| f.parent == t && f.col != "user_id") {
            let kids = db
                .query(&format!("SELECT * FROM {} WHERE {} IN (SELECT {} FROM {} WHERE user_id=$1)", ident(&fk.child), ident(&fk.col), ident(&fk.pcol), ident(&t)), params![user_id])
                .await
                .unwrap_or_default();
            if !kids.is_empty() {
                out.insert(format!("{} (of {t})", fk.child), Value::Array(kids.iter().map(Row::to_json).collect()));
            }
        }
    }
    Ok(out)
}

struct Eraser<'a> { db: &'a Db, fks: &'a [Fk], user_id: i64, seen: Mutex<HashSet<String>>, n: AtomicUsize }

fn erase<'a>(e: &'a Eraser<'a>, table: String, where_: String, depth: usize) -> BoxFuture<'a, Result<()>> {
    Box::pin(async move {
        if depth > 6 {
            return Ok(());
        }
        for fk in e.fks.iter().filter(|f| f.parent == table) {
            let key = format!("{}.{}<{table}", fk.child, fk.col);
            {
                let mut seen = e.seen.lock().unwrap_or_else(|p| p.into_inner());
                if !seen.insert(format!("{key}|{where_}")) {
                    continue;
                }
            }
            let sub = format!("{} IN (SELECT {} FROM {} WHERE {where_})", ident(&fk.col), ident(&fk.pcol), ident(&table));
            if table == "users" && fk.col != "user_id" && fk.nullable {
                e.db.query(&format!("UPDATE {} SET {} = NULL WHERE {sub}", ident(&fk.child), ident(&fk.col)), params![e.user_id]).await?;
                continue;
            }
            erase(e, fk.child.clone(), sub, depth + 1).await?;
        }
        let r = e.db.query(&format!("DELETE FROM {} WHERE {where_} RETURNING 1", ident(&table)), params![e.user_id]).await?;
        e.n.fetch_add(r.len(), Ordering::SeqCst);
        Ok(())
    })
}

/// Delete one person and everything that hangs off them. Rows that only point at them in passing (a group chat they
/// brought lifeline into) lose the pointer instead of being deleted, so other people's things stay.
pub async fn erase_user(db: &Db, user_id: i64) -> Result<usize> {
    let fks = foreign_keys(db).await?;
    let e = Eraser { db, fks: &fks, user_id, seen: Mutex::new(HashSet::new()), n: AtomicUsize::new(0) };
    // Tables with a user_id but no foreign key to users still count as theirs.
    for t in user_tables(db).await? {
        if fks.iter().any(|f| f.child == t && f.col == "user_id" && f.parent == "users") {
            continue;
        }
        erase(&e, t, "user_id = $1".into(), 0).await?;
    }
    erase(&e, "users".into(), "id = $1".into(), 0).await?;
    Ok(e.n.load(Ordering::SeqCst))
}

fn exporter_action() -> Action {
    Action::new("account.export", 1, r#"Give the person a file with everything lifeline keeps about them (their data export)."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#).run(|_a, ctx| async move {
        let data = export_user(&ctx.db, ctx.user.id).await?;
        let tables: Vec<&String> = data.keys().filter(|k| k.as_str() != "you").collect();
        let rows: usize = tables.iter().map(|k| data[k.as_str()].as_array().map(Vec::len).unwrap_or(0)).sum();
        let n_tables = tables.len();
        let mut file = Map::new();
        file.insert("exported_at".into(), Value::String(iso(&ctx.now)));
        file.insert("note".into(), Value::String("Everything lifeline keeps about you. Sign-in tokens are left out.".into()));
        for (k, v) in &data {
            file.insert(k.clone(), v.clone());
        }
        let body = serde_json::to_string_pretty(&Value::Object(file))?;
        let reply = format!(
            "Here's everything I keep about you: {rows} record{} across {n_tables} kind{} of thing, in one file. Keep it somewhere private; it has your health and money logs in it if you keep those with me.",
            if rows == 1 { "" } else { "s" },
            if n_tables == 1 { "" } else { "s" }
        );
        Ok(ActionResult::reply(reply).with_file(FileAtt {
            data: base64::engine::general_purpose::STANDARD.encode(body.as_bytes()),
            name: format!("lifeline-export-{}.json", &iso(&ctx.now)[..10]),
            mime: "application/json".into(),
        }))
    })
}

fn deleter_action() -> Action {
    Action::new("account.delete", 2, r#"Delete the person's lifeline account and everything in it, everywhere (Telegram, web, text). Asked for a yes first; it can't be undone."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .echo(|_a, _ctx| "This deletes your lifeline account and everything I keep for you: reminders, lists, calendar, health and money logs, memories, trips, plans, contacts and settings, on every channel. It can't be undone. Say \"export my data\" first if you want a copy.".to_string())
        .run(|_a, ctx| async move {
            // The engine still writes its audit line for this yes, so the deleting happens a moment later, in the background.
            ctx.db.query(r#"UPDATE users SET prefs = prefs || '{"deleting":true}'::jsonb WHERE id=$1"#, params![ctx.user.id]).await?;
            schedule(&ctx.db, NewJob { user_id: None, kind: "account_erase".into(), payload: Some(json!({ "userId": ctx.user.id })), run_at: Some(ctx.now + Duration::milliseconds(30_000)), cron: None, tz: None }).await?;
            Ok(ActionResult::reply("Done. Your account and everything in it will be gone within a minute. Thank you for trying lifeline. If you ever want back in, just say hello."))
        })
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    crate::policy::registry::register(vec![exporter_action(), deleter_action()]);

    on_job("account_erase", |job, deps| async move {
        let id = match &job.payload["userId"] {
            Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
            Value::String(s) => js_number(s),
            Value::Bool(b) => if *b { 1.0 } else { 0.0 },
            Value::Null if job.payload.get("userId").is_some() => 0.0,
            _ => f64::NAN,
        };
        if id == 0.0 || id.is_nan() {
            return Ok(());
        }
        let id = id as i64;
        // A failure throws, so the scheduler tries again after one minute and then five; what was left goes on the retry.
        let n = match erase_user(&deps.db, id).await {
            Ok(n) => n,
            Err(e) => {
                error!(err = %e, user = id, "account erase failed");
                return Err(e);
            }
        };
        info!(user = id, rows = n, "account erased");
        Ok(())
    });

    /* Retention: the conversation log and the audit log don't grow forever. */
    add_system_job("retention", "23 4 * * *");
    on_job("retention", |_job, deps| async move {
        let m = deps.db.query("DELETE FROM messages WHERE created_at < now() - ($1 || ' days')::interval RETURNING 1", params![KEEP_MESSAGES_DAYS.to_string()]).await.unwrap_or_default();
        let a = deps.db.query("DELETE FROM audit_log WHERE created_at < now() - ($1 || ' days')::interval RETURNING 1", params![KEEP_AUDIT_DAYS.to_string()]).await.unwrap_or_default();
        // The delivery and cost records behind /stats are counts with no content; three months is plenty.
        for t in ["job_runs", "push_log", "model_events"] {
            let _ = deps.db.query(&format!("DELETE FROM {t} WHERE at < now() - interval '90 days'"), params![]).await;
        }
        if !m.is_empty() || !a.is_empty() {
            info!(messages = m.len(), audit = a.len(), "retention");
        }
        Ok(())
    });

    add_rules(vec![
        rule(
            js_re!(r"^(?:export|download|send me|give me)\s+(?:all\s+)?(?:of\s+)?my\s+(?:data|information|info|records|account data)(?:\s+(?:please|now))?[.!]*$|^what (?:do you|data do you) (?:keep|have|store) (?:on|about) me\??$", "i"),
            |_| Some(Intent::bare("account.export")),
        ),
        rule(
            js_re!(r"^(?:delete|close|erase|remove|wipe)\s+(?:my\s+)?(?:lifeline\s+)?account(?:\s+and\s+(?:all\s+)?my\s+data)?[.!]*$|^(?:delete|erase|wipe)\s+(?:all\s+(?:of\s+)?)?my\s+data(?:\s+and\s+(?:my\s+)?account)?[.!]*$|^forget everything about me[.!]*$", "i"),
            |_| Some(Intent::bare("account.delete")),
        ),
    ]);
    add_examples("account.export", &["export my data", "what do you keep about me?"]);
    add_examples("account.delete", &["delete my account", "forget everything about me"]);
    add_capability(
        Card {
            key: "account".into(),
            name: "Your data".into(),
            cues: ["my data", "delete my account", "export", "privacy", "what do you keep"].map(String::from).to_vec(),
            what: "Say \"export my data\" and I send you a file with everything I keep about you. Say \"delete my account\" and, after a yes, everything is gone on every channel. Conversation history is kept 180 days; what you ask me to keep stays until you delete it.".into(),
            say: ["export my data", "delete my account"].map(String::from).to_vec(),
            then: "Deleting can't be undone, so export first if you want a copy.".into(),
            limits: None,
        },
        "Me",
    );

    /* Delete-sentences for parts kept elsewhere that had no plain rule. */
    add_rules(vec![rule(js_re!(r"^(?:forget|delete|erase|clear|wipe)\s+(?:all\s+)?(?:of\s+)?my\s+(?:cycle|period)(?:\s+(?:data|logs?|history|tracking))?[.!]*$", "i"), |_| Some(Intent::bare("cycle.forget")))]);
    add_rules(vec![rule(js_re!(r"^what (?:do you|did you) (?:know|remember|keep) about me\??$", "i"), |_| Some(Intent::bare("memory.list")))]);
}
