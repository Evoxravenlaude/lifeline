//! Port of `lifeline-ts/src/cli.ts` (40 lines of TypeScript).
//!
//! Local CLI: the same brain without any channel.
//!   lifeline chat            # interactive; "1"/"2" press the last buttons
//!   lifeline poll            # hackathon pollers once
//!   lifeline scout "<niche>" # scout once
//!   lifeline digest          # today's digest for the CLI user
#![allow(unused_imports)]

use crate::base::db::get_db;
use crate::base::handler::{buttons_as_text, ensure_user, handle_callback, handle_message, EnsureOpts, MsgOpts};
use crate::modules::digest::build_digest;
use crate::modules::scout::{fmt_hit, scout};
use crate::pollers::hackathons::poll_all;
use crate::prelude::*;
use std::io::Write as _;
use tokio::io::AsyncBufReadExt;

/// Node's quoting for a string in `console.log` of an object: single quotes unless the string has one.
fn node_str(s: &str) -> String {
    let q = if !s.contains('\'') {
        '\''
    } else if !s.contains('"') {
        '"'
    } else if !s.contains('`') && !s.contains("${") {
        '`'
    } else {
        '\''
    };
    let mut out = String::new();
    out.push(q);
    for c in s.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '\\' => out.push_str("\\\\"),
            c if c == q => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => out.push_str(&format!("\\x{:02X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push(q);
    out
}

fn node_value(v: &Value) -> String {
    match v {
        Value::String(s) => node_str(s),
        Value::Number(n) => js_num_str(n.as_f64().unwrap_or(f64::NAN)),
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        other => other.to_string(),
    }
}

/// `console.log(obj)` for a flat object, the way Node's util.inspect lays it out (breakLength 80).
pub fn node_inspect(m: &Map<String, Value>) -> String {
    if m.is_empty() {
        return "{}".into();
    }
    let output: Vec<String> = m
        .iter()
        .map(|(k, v)| {
            let key = if js_re!(r"^[a-zA-Z_][a-zA-Z_0-9]*$").test(k) { k.clone() } else { node_str(k) };
            format!("{key}: {}", node_value(v))
        })
        .collect();
    let start = output.len() + 1 + 10;
    let total = output.len() + start + output.iter().map(|o| o.encode_utf16().count()).sum::<usize>();
    if total + output.len() <= 80 {
        return format!("{{ {} }}", output.join(", "));
    }
    format!("{{\n  {}\n}}", output.join(",\n  "))
}

/// `lifeline digest` and the other CLI commands (lifeline-ts/src/cli.ts). args excludes the program name.
pub async fn run(args: Vec<String>) -> Result<()> {
    let cmd = args.first().cloned().unwrap_or_else(|| "chat".into());
    let db = get_db().await?;
    let user = ensure_user(&db, Channel::Web, "cli", Some("cli"), EnsureOpts::default()).await?;

    match cmd.as_str() {
        "poll" => println!("{}", node_inspect(&poll_all(&db).await?)),
        "digest" => println!("{}", build_digest(&db, &user, Utc::now(), false).await?),
        "scout" => {
            let niche = args.get(1).cloned().unwrap_or_else(|| "solana".into());
            let hits = scout(&db, &niche, args.get(2).map(String::as_str), 8).await?;
            let lines: Vec<String> = hits.iter().map(|h| fmt_hit(&serde_json::to_value(h).unwrap_or(Value::Null))).collect();
            println!("{}", lines.join("\n"));
        }
        _ => {
            println!("lifeline cli. Type a sentence; 'quit' to exit");
            let prompt = || {
                print!("> ");
                let _ = std::io::stdout().flush();
            };
            prompt();
            let mut buttons: Vec<Button> = Vec::new();
            let mut lines = tokio::io::BufReader::new(tokio::io::stdin()).lines();
            while let Some(line) = lines.next_line().await? {
                let t = js_trim(&line).to_string();
                if t == "quit" {
                    std::process::exit(0);
                }
                let u = ensure_user(&db, Channel::Web, "cli", None, EnsureOpts::default()).await?;
                let n: usize = if js_re!(r"^\d$").test(&t) { t.parse().unwrap_or(0) } else { 0 };
                let r = if n > 0 && buttons.get(n - 1).is_some() {
                    handle_callback(&db, &u, &buttons[n - 1].data, Utc::now()).await?
                } else {
                    handle_message(&db, &u, &t, MsgOpts::new(Channel::Web)).await?
                };
                buttons = r.att.buttons.clone().unwrap_or_default();
                println!("{}", buttons_as_text(&r));
                prompt();
            }
        }
    }
    Ok(())
}
