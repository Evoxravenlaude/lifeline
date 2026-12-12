//! Port of `lifeline-ts/src/modules/hackathons.ts` (254 lines of TypeScript).
//!
//! Hackathon discovery + the participant's own ledger.
//! Discovery rows come from pollers (src/pollers). The ledger holds what no
//! platform exposes: submission, outcome, results date, payout chase.

use crate::base::scheduler::{on_job, push, schedule, NewJob, PushOpts};
use crate::base::time::{fmt, human_delta, parse_when};
use crate::modules::prices::to_locale_string;
use crate::prelude::*;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hack {
    pub id: i64, pub source: String, pub title: String, pub url: String, pub deadline: Option<String>, pub prize_usd: Option<String>,
    pub registrations: Option<i64>, pub online: Option<bool>, pub tags: Vec<String>, pub quality: Option<f64>,
}
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RankedHack { #[serde(flatten)] pub hack: Hack, pub score: f64 }

impl Hack {
    /// A `SELECT h.* FROM hackathons h` row, as node-pg gave it (deadline as an ISO string here, numeric as text).
    pub fn from_row(r: &Row) -> Hack {
        Hack {
            id: r.int("id"),
            source: r.string("source"),
            title: r.string("title"),
            url: r.string("url"),
            deadline: r.time("deadline").map(|d| iso(&d)),
            prize_usd: r.str("prize_usd"),
            registrations: r.i64("registrations"),
            online: r.bool("online"),
            tags: r.strings("tags"),
            quality: r.f64("quality"),
        }
    }
}

/// `new Date(x)` for a stored deadline (None is JS `null`: the epoch).
fn when_of(d: Option<&str>) -> DateTime<Utc> {
    d.and_then(parse_js_date).unwrap_or_else(|| from_ms(0))
}

/// `fmt(d, tz)` for a deadline that may be missing (luxon prints "Invalid DateTime").
fn fmt_opt(d: Option<DateTime<Utc>>, tz: &str) -> String {
    match d {
        Some(d) => fmt(d, tz, true),
        None => "Invalid DateTime".into(),
    }
}

/// Odds-style score: prize per registrant, quality, remote eligibility, user tags.
pub fn score_hack(h: &Hack, tags: &[String], remote_only: bool, now: DateTime<Utc>) -> f64 {
    let mut s = 0.0;
    let prize = h.prize_usd.as_deref().map(js_number).unwrap_or(0.0);
    let regs = h.registrations.unwrap_or(0) as f64;
    if prize > 0.0 {
        s += f64::min(40.0, (prize + 1.0).log10() * 10.0);
    }
    if prize > 0.0 && regs > 0.0 {
        s += f64::min(25.0, (prize / regs) / 20.0); // $500/registrant → 25
    }
    if let Some(q) = h.quality.filter(|q| *q != 0.0 && !q.is_nan()) {
        s += q / 5.0; // 0-20
    }
    if h.online == Some(true) {
        s += 10.0;
    } else if remote_only {
        s -= 100.0;
    }
    let wanted: Vec<String> = tags.iter().map(|t| t.to_lowercase()).collect();
    let hit = h.tags.iter().filter(|t| wanted.iter().any(|w| t.to_lowercase().contains(w.as_str()))).count() as f64;
    s += f64::min(20.0, hit * 7.0);
    if let Some(d) = &h.deadline {
        let days = (when_of(Some(d)).timestamp_millis() - now.timestamp_millis()) as f64 / 86_400_000.0;
        if days < 0.0 {
            s -= 100.0;
        } else if days < 2.0 {
            s -= 15.0; // too late to build well
        } else if days <= 21.0 {
            s += 5.0;
        }
    }
    js_round(s)
}

/// `rankedForUser(db, user, now, limit = 8, { unseenOnly: true })`
pub async fn ranked_for_user(db: &Db, user: &User, now: DateTime<Utc>, limit: usize, unseen_only: bool) -> Result<Vec<RankedHack>> {
    let tags: Vec<String> = match user.prefs.get("tags") {
        Some(Value::Array(a)) => a.iter().map(|t| t.as_str().map(str::to_string).unwrap_or_else(|| t.to_string())).collect(),
        _ => vec![],
    };
    let remote_only = user.prefs.get("remoteOnly") != Some(&Value::Bool(false));
    let sql = format!(
        "SELECT h.* FROM hackathons h
     WHERE (h.deadline IS NULL OR h.deadline > $2)
       {}
     ORDER BY h.first_seen DESC LIMIT 300",
        if unseen_only { "AND NOT EXISTS (SELECT 1 FROM hackathon_seen s WHERE s.user_id=$1 AND s.hackathon_id=h.id)" } else { "AND $1::int IS NOT NULL" }
    );
    let rows = db.query(&sql, params![user.id, now]).await?;
    let mut list: Vec<RankedHack> = rows
        .iter()
        .map(|r| {
            let hack = Hack::from_row(r);
            let score = score_hack(&hack, &tags, remote_only, now);
            RankedHack { hack, score }
        })
        .filter(|h| h.score > 0.0)
        .collect();
    list.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
    list.truncate(limit);
    Ok(list)
}

/// Why this one fits, in a phrase: prize, crowd, how long is left, where.
fn why_fits(h: &Hack, now: DateTime<Utc>) -> String {
    let mut bits: Vec<String> = Vec::new();
    if let Some(p) = h.prize_usd.as_deref().filter(|p| !p.is_empty()) {
        bits.push(format!("${} in prizes", to_locale_string(js_number(p))));
    }
    if let Some(r) = h.registrations.filter(|r| *r != 0) {
        bits.push(format!("{r} signed up"));
    }
    if let Some(d) = &h.deadline {
        let days = ((when_of(Some(d)).timestamp_millis() - now.timestamp_millis()) as f64 / 86_400_000.0).floor();
        bits.push(if days <= 0.0 {
            "closes today".to_string()
        } else if days == 1.0 {
            "closes tomorrow".to_string()
        } else if days <= 21.0 {
            format!("{} days to build", js_num_str(days))
        } else {
            format!("plenty of time, {} days", js_num_str(days))
        });
    }
    bits.push(if h.online == Some(false) { "in person" } else { "remote" }.into());
    bits.join(", ")
}

pub fn hack_line(h: &Hack, tz: &str, now: DateTime<Utc>) -> String {
    let when = match &h.deadline {
        Some(d) => format!(", closes {}", fmt_opt(parse_js_date(d), tz)),
        None => String::new(),
    };
    format!("{}{when}. {}.\n{}", h.title, why_fits(h, now), h.url)
}

/// New hackathons in the morning note are opt-in: nobody gets them unless they ask (or set their interests).
pub fn wants_hackathon_news(user: &User) -> bool {
    let n = user.prefs.get("hackathonNews");
    n == Some(&Value::Bool(true)) || (n != Some(&Value::Bool(false)) && user.prefs.get("tags").and_then(Value::as_array).is_some_and(|a| !a.is_empty()))
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    let discover = Action::new("hackathon.discover", 1, r#"Show the top-ranked open hackathons for this user (prize/registrations, quality, tags, remote). Optional tag filter like 'ai', 'payments' or 'base'."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"tag":{"type":"string"},"limit":{"type":"integer","minimum":1,"maximum":15}}}"#)
        .run(|args, ctx| async move {
            let tag = args.get("tag").and_then(Value::as_str).filter(|t| !t.is_empty()).map(str::to_string);
            let mut u = ctx.user.clone();
            if let Some(t) = &tag {
                u.prefs.insert("tags".into(), json!([t]));
            }
            let limit = args.get("limit").and_then(Value::as_i64).unwrap_or(8);
            // Asked directly, show everything open that fits, including ones the morning brief already mentioned.
            let list = ranked_for_user(&ctx.db, &u, ctx.now, limit.max(0) as usize, false).await?;
            if list.is_empty() {
                return Ok(ActionResult::reply(match &tag {
                    Some(t) => format!("Nothing open for {t} right now. I check the sources every six hours; ask again later or drop the filter."),
                    None => "Nothing open that fits right now. I check the sources every six hours, and anything that fits lands in your morning brief. Tell me what you're into to widen it: \"interests: ai, payments, base\".".to_string(),
                }));
            }
            for h in &list {
                ctx.db.exec("INSERT INTO hackathon_seen (user_id, hackathon_id) VALUES ($1,$2) ON CONFLICT DO NOTHING", params![ctx.user.id, h.hack.id]).await?;
            }
            let head = if list.len() == 1 { "One worth a look.".to_string() } else { format!("{} worth a look, best fit first.", list.len()) };
            let mut lines = vec![head, String::new()];
            lines.extend(list.iter().map(|h| hack_line(&h.hack, &ctx.user.tz, ctx.now)));
            Ok(ActionResult::reply(lines.join("\n")))
        });

    let set_tags = Action::new("hackathon.set_interests", 1, r#"Set the tags used to rank hackathons for this user (e.g. ['ai','payments','base','ethereum'], any chains or themes) and whether remote-only."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"tags":{"maxItems":12,"type":"array","items":{"type":"string"}},"remote_only":{"type":"boolean"}},"required":["tags"]}"#)
        .run(|args, ctx| async move {
            let tags: Vec<String> = args["tags"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
            let remote_only = args.get("remote_only").and_then(Value::as_bool).unwrap_or(true);
            let mut prefs = ctx.user.prefs.clone();
            prefs.insert("tags".into(), json!(tags));
            prefs.insert("remoteOnly".into(), json!(remote_only));
            ctx.db.exec("UPDATE users SET prefs=$2 WHERE id=$1", params![ctx.user.id, Value::Object(prefs).to_string()]).await?;
            let where_ = if remote_only { "remote only" } else { "anywhere" };
            Ok(ActionResult::reply(if !tags.is_empty() {
                format!("I'll rank hackathons and launches on {}, {where_}. The next brief uses it.", tags.join(", "))
            } else {
                format!("No interests set, so I'll rank on prize and quality alone, {where_}.")
            }))
        });

    on_job("hack_deadline", |job, deps| async move {
        let Some(uid) = job.user_id else { return Ok(()) };
        let Some(user) = deps.get_user(uid).await else { return Ok(()) };
        let e = deps.db.one("SELECT title, deadline, status, url FROM hackathon_entries WHERE id=$1", params![job.payload.get("entryId").cloned().unwrap_or(Value::Null)]).await?;
        let Some(e) = e else { return Ok(()) };
        let status = e.string("status");
        if ["submitted", "won", "lost", "withdrawn"].contains(&status.as_str()) {
            return Ok(());
        }
        let deadline = e.time("deadline");
        let left = human_delta(Utc::now(), deadline.unwrap_or_else(|| from_ms(0)));
        let url = e.str("url").filter(|u| !u.is_empty()).map(|u| format!("\n{u}")).unwrap_or_default();
        let title = e.string("title");
        push(&deps, &user, "reminder", &format!("{title} closes {}, {left} from now. You're marked as {status}; say \"submitted {title}\" once it's in.{url}", fmt_opt(deadline, &user.tz)), PushOpts { exempt: true, ..Default::default() }).await?;
        Ok(())
    });

    on_job("hack_payout", |job, deps| async move {
        let Some(uid) = job.user_id else { return Ok(()) };
        let Some(user) = deps.get_user(uid).await else { return Ok(()) };
        let e = deps.db.one("SELECT title, payout_received, prize FROM hackathon_entries WHERE id=$1", params![job.payload.get("entryId").cloned().unwrap_or(Value::Null)]).await?;
        let Some(e) = e else { return Ok(()) };
        if !e.is_null("payout_received") {
            return Ok(());
        }
        let days = match job.payload.get("days") {
            Some(Value::Number(n)) => n.as_f64().map(js_num_str).unwrap_or_default(),
            Some(Value::String(s)) => s.clone(),
            Some(v) => v.to_string(),
            None => "undefined".into(),
        };
        let title = e.string("title");
        let prize = e.str("prize").filter(|p| !p.is_empty()).map(|p| format!(" for the {p}")).unwrap_or_default();
        push(&deps, &user, "reminder", &format!("{days} days since {title} results and no payout logged{prize}. Worth a message to the organiser. Say \"paid for {title}\" when it lands."), PushOpts { exempt: true, ..Default::default() }).await?;
        Ok(())
    });

    let track = Action::new("hackathon.track", 1, r#"Add a hackathon to the user's ledger by title (and url/deadline if known). Schedules alerts 3 days, 1 day and 6 hours before the deadline."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"title":{"type":"string","minLength":1},"url":{"type":"string","format":"uri"},"deadline":{"type":"string"},"notes":{"type":"string"}}}"#)
        .needs(|args, _ctx| async move {
            if !args.get("title").is_some_and(truthy) {
                return Ok(Some(Ask::new("title", "Which hackathon? Give me the name and I'll track it.")));
            }
            Ok(None)
        })
        .run(|a, ctx| async move {
            let title = a.get("title").and_then(Value::as_str).unwrap_or_default().to_string();
            let url = a.get("url").and_then(Value::as_str).map(str::to_string);
            let notes = a.get("notes").and_then(Value::as_str).map(str::to_string);
            let mut deadline = match a.get("deadline").and_then(Value::as_str).filter(|d| !d.is_empty()) {
                Some(d) => parse_when(d, &ctx.user.tz, ctx.now),
                None => None,
            };
            let mut hack_id: Option<i64> = None;
            let known = ctx.db.one("SELECT id, deadline, url FROM hackathons WHERE title ILIKE $1 OR url=$2 ORDER BY first_seen DESC LIMIT 1", params![format!("%{title}%"), url.clone().unwrap_or_default()]).await?;
            if let Some(k) = &known {
                hack_id = Some(k.int("id"));
                if deadline.is_none() {
                    deadline = k.time("deadline");
                }
            }
            let r = ctx
                .db
                .one(
                    "INSERT INTO hackathon_entries (user_id, hackathon_id, title, url, deadline, notes) VALUES ($1,$2,$3,$4,$5,$6) RETURNING id",
                    params![ctx.user.id, hack_id, title.clone(), url.clone().or_else(|| known.as_ref().and_then(|k| k.str("url"))), deadline, notes],
                )
                .await?;
            let rid = r.map(|r| r.int("id")).unwrap_or_default();
            let mut jobs: Vec<i64> = Vec::new();
            if let Some(d) = deadline {
                for h in [72, 24, 6] {
                    let at = from_ms(d.timestamp_millis() - h * 3_600_000);
                    if at > ctx.now {
                        jobs.push(schedule(&ctx.db, NewJob { user_id: Some(ctx.user.id), kind: "hack_deadline".into(), payload: Some(json!({ "entryId": rid })), run_at: Some(at), ..Default::default() }).await?);
                    }
                }
            }
            let when = match deadline {
                Some(d) => format!(" It closes {}; I'll nudge you three days, a day and six hours before.", fmt(d, &ctx.user.tz, true)),
                None => " No deadline yet; tell me when you know it and I'll set the nudges.".to_string(),
            };
            Ok(ActionResult::reply(format!("{title} is on your ledger.{when} Say \"submitted {title}\" when it's in.")).with_undo(json!({ "id": rid, "jobs": jobs })))
        })
        .undo(|p, ctx| async move {
            ctx.db.exec("DELETE FROM hackathon_entries WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            for j in p.get("jobs").and_then(Value::as_array).cloned().unwrap_or_default() {
                ctx.db.exec("UPDATE jobs SET active=false WHERE id=$1", params![j]).await?;
            }
            Ok("Taken off the ledger.".to_string())
        });

    let update = Action::new("hackathon.update", 1, r#"Update a ledger entry: status (interested|registered|building|submitted|won|lost|withdrawn), submission_url, prize, results_expected (natural date), payout_received ('today'), notes. Match by id or title."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"id":{"type":"integer","minimum":-9007199254740991,"maximum":9007199254740991},"match":{"type":"string"},"status":{"type":"string","enum":["interested","registered","building","submitted","won","lost","withdrawn"]},"submission_url":{"type":"string"},"prize":{"type":"string"},"results_expected":{"type":"string"},"payout_received":{"type":"string"},"deadline":{"type":"string"},"notes":{"type":"string"}}}"#)
        .run(|args, ctx| async move {
            let s = |k: &str| args.get(k).and_then(Value::as_str).filter(|v| !v.is_empty()).map(str::to_string);
            let tz = ctx.user.tz.clone();
            let id = args.get("id").and_then(Value::as_i64).filter(|i| *i != 0);
            let match_ = args.get("match").and_then(Value::as_str).map(str::to_string);
            let e = match id {
                Some(id) => ctx.db.one("SELECT * FROM hackathon_entries WHERE id=$1 AND user_id=$2", params![id, ctx.user.id]).await?,
                None => ctx.db.one("SELECT * FROM hackathon_entries WHERE user_id=$1 AND title ILIKE $2 ORDER BY id DESC LIMIT 1", params![ctx.user.id, format!("%{}%", match_.clone().unwrap_or_default())]).await?,
            };
            let Some(e) = e else {
                let m = match match_.as_deref().filter(|m| !m.is_empty()) {
                    Some(m) => format!(" \"{m}\""),
                    None => " that".to_string(),
                };
                return Ok(ActionResult::reply(format!("Nothing on your ledger matches{m}. Say \"ledger\" to see what's there.")));
            };
            let mut sets: Vec<String> = Vec::new();
            let mut vals: Vec<P> = vec![P::from(e.int("id"))];
            let mut set = |col: &str, v: P| {
                vals.push(v);
                sets.push(format!("{col}=${}", vals.len()));
            };
            let status = s("status");
            if let Some(v) = &status {
                set("status", P::from(v.clone()));
            }
            if let Some(v) = s("submission_url") {
                set("submission_url", P::from(v));
            }
            if let Some(v) = s("prize") {
                set("prize", P::from(v));
            }
            if let Some(v) = s("notes") {
                set("notes", P::from(v));
            }
            if let Some(v) = s("deadline") {
                set("deadline", P::from(parse_when(&v, &tz, ctx.now)));
            }
            if let Some(v) = s("results_expected") {
                set("results_expected", P::from(parse_when(&v, &tz, ctx.now)));
            }
            if let Some(v) = s("payout_received") {
                set("payout_received", P::from(parse_when(&v, &tz, ctx.now).unwrap_or(ctx.now)));
            }
            set("updated_at", P::from(ctx.now));
            ctx.db.exec(&format!("UPDATE hackathon_entries SET {} WHERE id=$1", sets.join(", ")), vals).await?;
            let mut extra = String::new();
            if status.as_deref() == Some("won") {
                for days in [30, 45] {
                    schedule(&ctx.db, NewJob { user_id: Some(ctx.user.id), kind: "hack_payout".into(), payload: Some(json!({ "entryId": e.int("id"), "days": days })), run_at: Some(from_ms(ctx.now.timestamp_millis() + days * 86_400_000)), ..Default::default() }).await?;
                }
                extra = " If no payout is logged in 30 days I'll remind you to chase it, and again at 45.".into();
            }
            if status.as_deref() == Some("submitted") && e.str("results_expected").is_none_or(|r| r.is_empty()) && s("results_expected").is_none() {
                extra = " When you know the results date, tell me and I'll watch for it. The big ones can take seven weeks.".into();
            }
            let changed: Vec<String> = sets.iter().filter(|x| !x.starts_with("updated_at")).map(|x| x.split('=').next().unwrap_or_default().to_string()).collect();
            let said = |c: &str| -> String {
                match c {
                    "status" => match status.as_deref() {
                        Some("won") => "marked won, well done".into(),
                        Some("submitted") => "marked submitted".into(),
                        other => format!("now {}", other.unwrap_or("undefined")),
                    },
                    "submission_url" => "submission link saved".into(),
                    "prize" => format!("prize {}", s("prize").unwrap_or_else(|| "undefined".into())),
                    "notes" => "notes saved".into(),
                    "deadline" => match s("deadline") {
                        Some(d) => format!("deadline {}", fmt(parse_when(&d, &tz, ctx.now).unwrap_or(ctx.now), &tz, true)),
                        None => String::new(),
                    },
                    "results_expected" => "results date saved".into(),
                    "payout_received" => "payout logged".into(),
                    _ => String::new(),
                }
            };
            let summary = changed.iter().map(|c| said(c)).filter(|x| !x.is_empty()).collect::<Vec<_>>().join(", ");
            let summary = if summary.is_empty() { "nothing changed".to_string() } else { summary };
            Ok(ActionResult::reply(format!("{}: {summary}.{extra}", e.string("title"))))
        });

    let ledger = Action::new("hackathon.ledger", 1, r#"Show the user's hackathon ledger: open entries by deadline, then outcomes and win rate."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .run(|_a, ctx| async move {
            let rows = ctx.db.query("SELECT * FROM hackathon_entries WHERE user_id=$1 ORDER BY (status IN ('won','lost','withdrawn')), deadline NULLS LAST, id", params![ctx.user.id]).await?;
            if rows.is_empty() {
                return Ok(ActionResult::reply("Nothing on the ledger yet. Say \"I'm entering <hackathon>\" and I'll keep it."));
            }
            let done = |r: &Row| ["won", "lost", "withdrawn"].contains(&r.string("status").as_str());
            let open: Vec<&Row> = rows.iter().filter(|r| !done(r)).collect();
            let closed: Vec<&Row> = rows.iter().filter(|r| done(r)).collect();
            let mut lines: Vec<String> = Vec::new();
            if !open.is_empty() {
                lines.push(if open.len() == 1 { "One in play.".to_string() } else { format!("{} in play.", open.len()) });
                for r in &open {
                    let dl = match r.time("deadline") {
                        Some(d) => format!(", closes {} ({} left)", fmt(d, &ctx.user.tz, true), human_delta(ctx.now, d)),
                        None => ", no deadline yet".to_string(),
                    };
                    lines.push(format!("{}, {}{dl}", r.string("title"), r.string("status")));
                }
            }
            if !closed.is_empty() {
                let won = closed.iter().filter(|r| r.string("status") == "won").count();
                let decided = closed.iter().filter(|r| r.string("status") != "withdrawn").count();
                if !lines.is_empty() {
                    lines.push(String::new());
                }
                let pct = if decided != 0 { format!(", {}%", js_num_str(js_round((won as f64 / decided as f64) * 100.0))) } else { String::new() };
                lines.push(format!("Decided so far: {won} won out of {decided}{pct}."));
                for r in &closed {
                    let prize = match r.str("prize").filter(|p| !p.is_empty()) {
                        Some(p) => format!(", {p}{}", if r.is_null("payout_received") { ", not paid yet" } else { ", paid" }),
                        None => String::new(),
                    };
                    lines.push(format!("{}, {}{prize}", r.string("title"), r.string("status")));
                }
            }
            Ok(ActionResult::reply(lines.join("\n")))
        });

    let news = Action::new("hackathon.news", 1, r#"Turn new-hackathon suggestions in the morning note on or off. Off by default; only people who ask get them."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"on":{"type":"boolean"}},"required":["on"]}"#)
        .run(|args, ctx| async move {
            let on = args["on"].as_bool().unwrap_or(false);
            ctx.db.exec("UPDATE users SET prefs = prefs || jsonb_build_object('hackathonNews', $2::boolean) WHERE id=$1", params![ctx.user.id, on]).await?;
            Ok(ActionResult::reply(if on {
                "New hackathons that fit you will be in your morning note, three at most. Say \"interests: ai, payments\" to aim them, or \"stop hackathons\" to end them."
            } else {
                "No more hackathon suggestions. Ones you're entered in still get their deadline reminders."
            }))
        });

    crate::policy::registry::register(vec![discover, set_tags, track, update, ledger, news]);
}
