//! Port of `lifeline-ts/src/modules/features/home/outages.ts` (196 lines of TypeScript).
//!
//! Circle outage alerts, crowdsourced and opt in. Someone says "power is out in Rumuola" (a neighbourhood
//! name, never an address); members who asked to hear about Rumuola get one quiet line, merged, at most
//! a couple a day. "light is back in Rumuola" closes it. No names are shared and no exact places are kept.

use super::util::{and_list, cap, fmt_l, local, ping_once, strip_marks, tpl, PingOpts};
use crate::base::plugins::{self, Card};
use crate::base::scheduler::{self, NewJob};
use crate::prelude::*;

const OPEN_HOURS: i64 = 12;

fn kind_word(k: &str) -> &'static str {
    match k {
        "power" => "power",
        "water" => "water",
        "internet" => "internet",
        _ => "undefined",
    }
}

/// A neighbourhood's key: lower case, plain letters, no "the".
pub fn area_key(s: &str) -> String {
    let t = strip_marks(&s.to_lowercase());
    let t = js_re!(r"^(?:the|my|our)\s+").replace(&t, "");
    let t = js_re!(r"\s+(?:area|axis|estate|neighbourhood|neighborhood)$").replace(&t, "");
    let t = js_re!(r"[^a-z0-9 ]", "g").replace(&t, " ");
    let t = js_re!(r"\s+", "g").replace(&t, " ");
    js_slice(js_trim(&t), 0, Some(40))
}

fn titled(s: &str) -> String {
    let t = js_re!(r"\s+", "g").replace(js_trim(s), " ");
    let t = js_re!(r"\b\p{Ll}", "gu").replace_with(&t, |c| c.full().to_uppercase());
    js_slice(&t, 0, Some(40))
}

/// Neighbourhood names only. A house number, a street or a flat is an address, and we never keep those.
fn check_area(area: &str) -> Option<&'static str> {
    let a = js_trim(area);
    if js_len(a) < 2 || js_len(a) > 40 {
        return Some("Which neighbourhood is it? Just the area's name, like Rumuola or Kilimani.");
    }
    if js_re!(r"\d").test(a) && js_re!(r"\b(?:street|st|road|rd|avenue|ave|close|crescent|lane|ln|drive|dr|way|flat|apt|apartment|house|no|block|plot|floor|unit)\b", "i").test(a)
        || js_re!(r"^\s*(?:no\.?\s*)?\d+[a-z]?\s+\w", "i").test(a)
        || js_re!(r"\b(?:flat|apt|apartment|plot|block)\s*\d", "i").test(a)
        || js_re!(r"\b\d{4,}\b").test(a)
    {
        return Some("I only share neighbourhood names, never addresses. Which area is it, like Rumuola or Kilimani?");
    }
    None
}

async fn followers(db: &Db, key: &str) -> Result<f64> {
    Ok(db.one("SELECT count(*)::text AS n FROM home_area_subs WHERE area_key=$1", params![key]).await?.map(|r| r.num("n")).unwrap_or(0.0))
}

fn back_word(kind: &str) -> &str {
    if kind == "power" { "light" } else { kind }
}

fn report() -> Action {
    Action::new("outage.report", 2, r#"Tell circle members who follow a neighbourhood that power, water or internet is out there. 'area' is a neighbourhood name only (never an address). Nobody is told who reported it."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"area":{"type":"string","minLength":2,"maxLength":60},"kind":{"type":"string","enum":["power","water","internet"]}},"required":["area","kind"]}"#)
        .echo(|a, _ctx| {
            format!(
                "This tells anyone in the circle who follows outages in {} that {} is out there. Your name isn't shared.",
                titled(a["area"].as_str().unwrap_or("")),
                kind_word(a["kind"].as_str().unwrap_or(""))
            )
        })
        .needs(|a, _ctx| async move { Ok(check_area(a["area"].as_str().unwrap_or("")).map(|bad| Ask::new("area", bad))) })
        .run(|a, ctx| async move {
            let raw = a["area"].as_str().unwrap_or("");
            let kind = a["kind"].as_str().unwrap_or("");
            if let Some(bad) = check_area(raw) {
                bail!("{bad}");
            }
            let key = area_key(raw);
            let area = titled(raw);
            let since = ctx.now - Duration::milliseconds(OPEN_HOURS * 3_600_000);
            let mine = ctx.db.one("SELECT id FROM home_area_reports WHERE user_id=$1 AND area_key=$2 AND kind=$3 AND ended_at IS NULL AND started_at > $4", params![ctx.user.id, key.clone(), kind, since]).await?;
            if mine.is_some() {
                return Ok(ActionResult::reply(format!("You've already reported {} out in {area}. Say \"{} is back in {area}\" when it returns.", kind_word(kind), back_word(kind))));
            }
            let row = ctx.db.one("INSERT INTO home_area_reports (user_id, area_key, area, kind, started_at) VALUES ($1,$2,$3,$4,$5) RETURNING id", params![ctx.user.id, key.clone(), area.clone(), kind, ctx.now]).await?;
            // One alert job per neighbourhood at a time: reports that land together go out as one line.
            let pending = ctx.db.one("SELECT id FROM jobs WHERE kind='home_area_alert' AND active AND payload->>'key'=$1", params![key.clone()]).await?;
            if pending.is_none() {
                scheduler::schedule(&ctx.db, NewJob { kind: "home_area_alert".into(), run_at: Some(ctx.now + Duration::milliseconds(3 * 60_000)), payload: Some(json!({ "key": key })), ..Default::default() }).await?;
            }
            let n = followers(&ctx.db, &key).await?;
            let subbed = ctx.db.one("SELECT 1 FROM home_area_subs WHERE user_id=$1 AND area_key=$2", params![ctx.user.id, key.clone()]).await?.is_some();
            let who = n - if subbed { 1.0 } else { 0.0 };
            let reach = if who > 0.0 {
                format!("Thanks. {} {area} will hear in a few minutes, without your name.", if who == 1.0 { "One person following".to_string() } else { format!("{} people following", js_num_str(who)) })
            } else {
                format!("Thanks. Nobody else follows {area} yet, so it waits in the log for anyone who does.")
            };
            let tail = if subbed { String::new() } else { format!(" To hear when others report it, say \"alert me about outages in {area}\".") };
            let id = row.map(|r| r.get("id").to_json()).unwrap_or(Value::Null);
            Ok(ActionResult::reply(format!("{reach} Say \"{} is back in {area}\" when it returns.{tail}", back_word(kind))).with_undo(json!({ "id": id })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM home_area_sent WHERE report_id=$1", params![&p["id"]]).await?;
            ctx.db.query("DELETE FROM home_area_reports WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Taken back. Anyone not told yet won't be.".to_string())
        })
}

fn clear() -> Action {
    Action::new("outage.clear", 1, r#"Say power, water or internet is back in a neighbourhood: closes the open reports there. Followers see it in their morning note; no ping."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"area":{"type":"string","minLength":2,"maxLength":60},"kind":{"type":"string","enum":["power","water","internet"]}},"required":["area","kind"]}"#)
        .run(|a, ctx| async move {
            let raw = a["area"].as_str().unwrap_or("");
            let kind = a["kind"].as_str().unwrap_or("");
            let key = area_key(raw);
            let area = titled(raw);
            let rows = ctx.db.query("UPDATE home_area_reports SET ended_at=$3 WHERE area_key=$1 AND kind=$2 AND ended_at IS NULL RETURNING id", params![key, kind, ctx.now]).await?;
            if rows.is_empty() {
                return Ok(ActionResult::reply(format!("Good to hear. Nobody had {} down as out in {area}.", kind_word(kind))));
            }
            let ids: Vec<Value> = rows.iter().map(|r| r.get("id").to_json()).collect();
            Ok(ActionResult::reply(format!("Good news. {} back in {area}; anyone following sees it in their morning note.", cap(kind_word(kind)))).with_undo(json!({ "ids": ids })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("UPDATE home_area_reports SET ended_at=NULL WHERE id = ANY($1)", params![&p["ids"]]).await?;
            Ok("Taken back. It's down as out again.".to_string())
        })
}

fn follow() -> Action {
    Action::new("outage.follow", 1, r#"Opt in to quiet alerts when circle members report a power, water or internet outage in a neighbourhood (a name, never an address)."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"area":{"type":"string","minLength":2,"maxLength":60}},"required":["area"]}"#)
        .needs(|a, _ctx| async move { Ok(check_area(a["area"].as_str().unwrap_or("")).map(|bad| Ask::new("area", bad))) })
        .run(|a, ctx| async move {
            let raw = a["area"].as_str().unwrap_or("");
            if let Some(bad) = check_area(raw) {
                bail!("{bad}");
            }
            let key = area_key(raw);
            let area = titled(raw);
            let n = ctx.db.one("SELECT count(*)::text AS n FROM home_area_subs WHERE user_id=$1", params![ctx.user.id]).await?.map(|r| r.num("n")).unwrap_or(0.0);
            if n >= 5.0 {
                return Ok(ActionResult::reply("You follow five neighbourhoods already, which is as many as I keep. Say \"stop outage alerts for ...\" to make room."));
            }
            ctx.db.query("INSERT INTO home_area_subs (user_id, area_key, area) VALUES ($1,$2,$3) ON CONFLICT (user_id, area_key) DO NOTHING", params![ctx.user.id, key.clone(), area.clone()]).await?;
            Ok(ActionResult::reply(format!("I'll tell you when someone in the circle reports power, water or internet out in {area}: one quiet line, a couple a day at most, and nobody's name. Say \"stop outage alerts for {area}\" to stop.")).with_undo(json!({ "key": key })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM home_area_subs WHERE user_id=$1 AND area_key=$2", params![ctx.user.id, &p["key"]]).await?;
            Ok("Unfollowed.".to_string())
        })
}

fn unfollow() -> Action {
    Action::new("outage.unfollow", 1, r#"Stop outage alerts for one neighbourhood, or all of them when no area is given."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"area":{"type":"string","maxLength":60}}}"#)
        .run(|a, ctx| async move {
            let area = a.get("area").and_then(Value::as_str).filter(|s| !s.is_empty());
            let rows = match area {
                Some(ar) => ctx.db.query("DELETE FROM home_area_subs WHERE user_id=$1 AND area_key=$2 RETURNING area_key, area", params![ctx.user.id, area_key(ar)]).await?,
                None => ctx.db.query("DELETE FROM home_area_subs WHERE user_id=$1 RETURNING area_key, area", params![ctx.user.id]).await?,
            };
            if rows.is_empty() {
                return Ok(ActionResult::reply(match area {
                    Some(ar) => format!("You weren't following {}.", titled(ar)),
                    None => "You weren't following any neighbourhoods.".to_string(),
                }));
            }
            let names: Vec<String> = rows.iter().map(|r| tpl(r, "area")).collect();
            let saved: Vec<Value> = rows.iter().map(Row::to_json).collect();
            Ok(ActionResult::reply(format!("No more outage alerts for {}.", and_list(&names))).with_undo(json!({ "rows": saved })))
        })
        .undo(|p, ctx| async move {
            for r in p["rows"].as_array().cloned().unwrap_or_default() {
                ctx.db.query("INSERT INTO home_area_subs (user_id, area_key, area) VALUES ($1,$2,$3) ON CONFLICT DO NOTHING", params![ctx.user.id, &r["area_key"], &r["area"]]).await?;
            }
            Ok("Following again.".to_string())
        })
}

fn kind_of(w: &str) -> &'static str {
    if js_re!(r"^water$", "i").test(w) {
        "water"
    } else if js_re!(r"^(?:internet|wi-?fi|network|broadband)$", "i").test(w) {
        "internet"
    } else {
        "power"
    }
}

/// `(m[a] ?? m[b] ?? ...)`: the first group that took part.
fn first<'a>(m: &'a Caps, idx: &[usize]) -> &'a str {
    idx.iter().find_map(|&i| m.get(i)).unwrap_or("")
}

/// One merged line: what's out, where, since when, and how many reports.
fn alert_line(rows: &[Row], user: &User) -> String {
    let mut kinds: Vec<String> = Vec::new();
    for r in rows {
        let k = r.string("kind");
        if !kinds.contains(&k) {
            kinds.push(k);
        }
    }
    let first = rows.iter().fold(&rows[0], |a, r| {
        let (rt, at) = (r.time("started_at"), a.time("started_at"));
        if rt.is_some() && at.is_some() && rt < at { r } else { a }
    });
    let n = rows.len();
    let words: Vec<&str> = kinds.iter().map(|k| kind_word(k)).collect();
    let since = first.time("started_at").map(|t| fmt_l(&local(t, &user.tz), "%H:%M")).unwrap_or_else(|| "Invalid DateTime".into());
    format!("{} reported out in {} since {since}{}.", cap(&and_list(&words)), tpl(&rows[0], "area"), if n > 1 { format!(" ({n} reports)") } else { String::new() })
}

/// The "Stop these" button under an alert: unfollows that neighbourhood.
pub async fn area_button(db: &Db, user: &User, parts: &[String]) -> Result<Option<String>> {
    if parts.first().map(String::as_str) != Some("area") || parts.get(1).is_none_or(|s| s.is_empty()) {
        return Ok(None);
    }
    let rows = db.query("DELETE FROM home_area_subs WHERE user_id=$1 AND area_key=$2 RETURNING area", params![user.id, parts[1..].join(":")]).await?;
    Ok(Some(match rows.first() {
        Some(r) => format!("No more outage alerts for {}.", tpl(r, "area")),
        None => "You weren't following that neighbourhood any more.".to_string(),
    }))
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    super::util::add_schemas(
        "CREATE TABLE IF NOT EXISTS home_area_subs (user_id INT NOT NULL REFERENCES users(id), area_key TEXT NOT NULL, area TEXT NOT NULL, created_at TIMESTAMPTZ NOT NULL DEFAULT now(), PRIMARY KEY (user_id, area_key));
CREATE TABLE IF NOT EXISTS home_area_reports (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), area_key TEXT NOT NULL, area TEXT NOT NULL, kind TEXT NOT NULL, started_at TIMESTAMPTZ NOT NULL DEFAULT now(), ended_at TIMESTAMPTZ);
CREATE INDEX IF NOT EXISTS home_area_reports_key ON home_area_reports(area_key, started_at);
CREATE TABLE IF NOT EXISTS home_area_sent (user_id INT NOT NULL REFERENCES users(id), report_id INT NOT NULL REFERENCES home_area_reports(id), sent_at TIMESTAMPTZ NOT NULL DEFAULT now(), PRIMARY KEY (user_id, report_id))",
    );

    crate::policy::registry::register(vec![report(), clear(), follow(), unfollow()]);

    plugins::add_rules(vec![
        rule(js_re!(r#"^(?:the\s+)?(power|light|electricity|nepa|current|water|internet|wi-?fi|network|broadband)\s+(?:is\s+|has\s+|just\s+)*(?:out|off|gone|down|cut|gone off|went off|been cut)\s+(?:in|at|around)\s+([\p{L}\p{N}][\p{L}\p{N} .,'-]{1,39})$|^no\s+(power|light|electricity|nepa|current|water|internet|wi-?fi|network|broadband)\s+in\s+([\p{L}\p{N}][\p{L}\p{N} .,'-]{1,39})$|^(power|light|electricity|nepa|current|water|internet|wi-?fi|network|broadband)\s+(?:cut|outage|blackout)\s+in\s+([\p{L}\p{N}][\p{L}\p{N} .,'-]{1,39})$"#, "iu"), |m| {
            Some(Intent::new("outage.report", obj! { "kind" => kind_of(first(m, &[1, 3, 5])), "area" => js_trim(first(m, &[2, 4, 6])) }))
        }),
        rule(js_re!(r#"^(?:the\s+)?(power|light|electricity|nepa|current|water|internet|wi-?fi|network|broadband)\s+(?:is\s+|has\s+|just\s+)*(?:back|restored|came back|come back|returned)(?:\s+on)?\s+in\s+([\p{L}\p{N}][\p{L}\p{N} .,'-]{1,39})$"#, "iu"), |m| {
            Some(Intent::new("outage.clear", obj! { "kind" => kind_of(m.str(1)), "area" => js_trim(m.str(2)) }))
        }),
        rule(js_re!(r#"^(?:alert|tell|notify|warn|ping)\s+me\s+(?:about|of|when there are|if there(?:'s| is| are))\s+(?:any\s+)?(?:power\s+|light\s+|water\s+|internet\s+)?(?:outages?|cuts?|blackouts?)\s+in\s+([\p{L}\p{N}][\p{L}\p{N} .,'-]{1,39})$|^follow\s+(?:the\s+)?outages\s+in\s+([\p{L}\p{N}][\p{L}\p{N} .,'-]{1,39})$"#, "iu"), |m| {
            Some(Intent::new("outage.follow", obj! { "area" => js_trim(first(m, &[1, 2])) }))
        }),
        rule(js_re!(r#"^(?:stop|no more|turn off|mute|end)\s+(?:the\s+)?outage alerts(?:\s+(?:for|in|about)\s+([\p{L}\p{N}][\p{L}\p{N} .,'-]{1,39}))?$"#, "iu"), |m| {
            Some(Intent::new("outage.unfollow", match m.get(1).filter(|s| !s.is_empty()) { Some(a) => obj! { "area" => js_trim(a) }, None => obj! {} }))
        }),
    ]);
    plugins::add_examples("outage.report", &["power is out in Rumuola", "water cut in Akanda", "internet down in Kilimani", "no light in Wuse"]);
    plugins::add_examples("outage.clear", &["light is back in Rumuola", "water is back in Akanda"]);
    plugins::add_examples("outage.follow", &["alert me about outages in Rumuola", "tell me about power cuts in Soweto"]);
    plugins::add_examples("outage.unfollow", &["stop outage alerts for Rumuola", "stop outage alerts"]);
    plugins::add_cues("outage", &["outage", "outages", "blackout", "power is out in", "light is back in", "water cut in", "internet down in", "neighbourhood", "area", "alert me about outages"]);
    plugins::add_capability(
        Card {
            key: "area_outages".into(),
            name: "Outages near you".into(),
            cues: ["outage", "outages", "blackout", "neighbourhood", "power is out in", "light in", "water cut in", "internet down in"].map(String::from).to_vec(),
            what: "When someone in the circle says \"power is out in Rumuola\", people who asked to hear about Rumuola get one quiet line. Neighbourhood names only, never addresses, and never who reported it.".into(),
            say: ["alert me about outages in Rumuola", "power is out in Rumuola", "light is back in Rumuola"].map(String::from).to_vec(),
            then: "A report waits for your yes before anyone is told. Alerts are merged, a couple a day at most, and the all-clear comes in the morning note. Say \"stop outage alerts\" any time.".into(),
            limits: None,
        },
        "Home and paperwork",
    );

    // ---------------- the merged alert ----------------

    scheduler::on_job("home_area_alert", |job, deps| async move {
        let key = match job.payload.get("key") {
            None | Some(Value::Null) => String::new(),
            Some(v) => super::util::js_string(v),
        };
        let now = Utc::now();
        let open = deps.db.query("SELECT id, user_id, area, kind, started_at FROM home_area_reports WHERE area_key=$1 AND ended_at IS NULL AND started_at > $2 ORDER BY started_at", params![key.clone(), now - Duration::milliseconds(OPEN_HOURS * 3_600_000)]).await?;
        if open.is_empty() {
            return Ok(());
        }
        let subs = deps.db.query("SELECT user_id FROM home_area_subs WHERE area_key=$1", params![key.clone()]).await?;
        for s in &subs {
            let uid = s.int("user_id");
            let mut fresh: Vec<&Row> = Vec::new();
            for r in &open {
                if r.int("user_id") == uid {
                    continue;
                }
                if deps.db.one("SELECT 1 FROM home_area_sent WHERE user_id=$1 AND report_id=$2", params![uid, r.int("id")]).await?.is_none() {
                    fresh.push(r);
                }
            }
            if fresh.is_empty() {
                continue;
            }
            let Some(user) = deps.get_user(uid).await else { continue };
            let others: Vec<Row> = open.iter().filter(|r| r.int("user_id") != uid).cloned().collect();
            let text = alert_line(&others, &user) + &format!(" Say \"stop outage alerts for {}\" to stop these.", tpl(&open[0], "area"));
            let data = js_slice(&format!("hm:area:{key}"), 0, Some(63));
            if ping_once(&deps, &user, "area", &text, PingOpts { max: Some(2), now: Some(now), buttons: Some(vec![Button::new("Stop these", data)]) }).await? {
                for r in &fresh {
                    deps.db.query("INSERT INTO home_area_sent (user_id, report_id, sent_at) VALUES ($1,$2,$3) ON CONFLICT DO NOTHING", params![uid, r.int("id"), now]).await?;
                }
            }
        }
        Ok(())
    });

    plugins::add_brief_section("home_area", 20.0, |db, user, now, _opts| async move {
        let subs = db.query("SELECT area_key, area FROM home_area_subs WHERE user_id=$1", params![user.id]).await?;
        let mut out: Vec<String> = Vec::new();
        for s in &subs {
            let open = db.query("SELECT area, kind, started_at FROM home_area_reports WHERE area_key=$1 AND ended_at IS NULL AND started_at > $2 AND user_id<>$3", params![s.string("area_key"), now - Duration::milliseconds(OPEN_HOURS * 3_600_000), user.id]).await?;
            if !open.is_empty() {
                out.push(alert_line(&open, &user));
                continue;
            }
            let back = db.query("SELECT kind, max(ended_at) AS ended_at FROM home_area_reports WHERE area_key=$1 AND ended_at > $2 GROUP BY kind", params![s.string("area_key"), now - Duration::milliseconds(18 * 3_600_000)]).await?;
            if !back.is_empty() {
                let words: Vec<&str> = back.iter().map(|b| kind_word(b.str("kind").as_deref().unwrap_or(""))).collect();
                let since = back[0].time("ended_at").map(|t| fmt_l(&local(t, &user.tz), "%H:%M")).unwrap_or_else(|| "Invalid DateTime".into());
                out.push(format!("{} back in {} since {since}.", cap(&and_list(&words)), tpl(s, "area")));
            }
        }
        out.truncate(2);
        Ok(out)
    });
}
