//! Port of `lifeline-ts/src/modules/features/safety/checkin.ts` (479 lines of TypeScript).
//!
//! Safety contacts and check-ins. "Check on me: walking home, 25 min" sets a deadline; "I'm safe" ends it.
//! At the deadline the person gets a gentle ping; only after a grace period with no answer are their
//! confirmed contacts told, with the last shared location. Nobody is ever alerted unless the person
//! started a check-in, and only contacts who agreed (or, for email and phone, were told and can opt out).
//! This never replaces emergency services, and every message says so.

use super::shared::{email_re, emergency_number, find_member, first, fmt_in, full_name, map_link, own_email, phone_re, zone_abbr};
use crate::base::dispatch::dispatch;
use crate::base::email::{can_email, send_email, EmailOpts};
use crate::base::plugins::{
    add_brief_section, add_buttons, add_capability, add_cues, add_examples, add_first_look, add_location_handler, add_rules, add_schema, add_text_reply_handler, ButtonReply, Card,
};
use crate::base::scheduler::{cancel_job, on_job, push, schedule, NewJob, PushOpts, SchedulerDeps};
use crate::base::time::parse_when;
use crate::channels::sms::{send_sms, sms_provider};
use crate::intent::rules::parse_by_rules;
use crate::policy::engine::{propose, Decision};
use crate::policy::registry::register as register_actions;
use crate::prelude::*;

#[derive(Debug, Clone)]
struct Contact {
    id: i64,
    user_id: i64,
    /// "user" | "email" | "phone"
    kind: String,
    target: String,
    label: String,
    status: String,
    /// The row as node-pg gave it (what an undo payload holds).
    row: Value,
}

fn contact(r: &Row) -> Contact {
    Contact {
        id: r.int("id"),
        user_id: r.int("user_id"),
        kind: r.string("kind"),
        target: r.string("target"),
        label: r.string("label"),
        status: r.string("status"),
        row: r.to_json(),
    }
}

#[derive(Debug, Clone)]
struct Checkin {
    id: i64,
    user_id: i64,
    about: Option<String>,
    due_at: DateTime<Utc>,
    grace_min: i64,
    status: String,
    due_job: Option<i64>,
    alert_job: Option<i64>,
    lat: Option<f64>,
    lon: Option<f64>,
    loc_at: Option<DateTime<Utc>>,
}

fn checkin(r: &Row) -> Checkin {
    Checkin {
        id: r.int("id"),
        user_id: r.int("user_id"),
        about: r.str("about"),
        due_at: r.time("due_at").unwrap_or_default(),
        grace_min: r.int("grace_min"),
        status: r.string("status"),
        due_job: r.i64("due_job"),
        alert_job: r.i64("alert_job"),
        lat: r.f64("lat"),
        lon: r.f64("lon"),
        loc_at: r.time("loc_at"),
    }
}

const GRACE: i64 = 10;

fn hhmm(d: DateTime<Utc>, tz: &str) -> String {
    fmt_in(d, tz, "%H:%M")
}

/// `new Date(ms)` for a sum that may carry a fraction of a millisecond (TimeClip truncates).
fn at_ms(ms: f64) -> DateTime<Utc> {
    from_ms(ms.trunc() as i64)
}

/// Contacts who may be alerted: only those who said yes, by button, text or email reply.
async fn alertable(db: &Db, user_id: i64) -> Result<Vec<Contact>> {
    Ok(db.query("SELECT * FROM safety_contacts WHERE user_id=$1 AND status='confirmed' ORDER BY id", params![user_id]).await?.iter().map(contact).collect())
}

fn names(cs: &[Contact]) -> String {
    let l: Vec<&str> = cs.iter().map(|c| c.label.as_str()).collect();
    if l.len() <= 1 {
        return l.first().map(|s| s.to_string()).unwrap_or_default();
    }
    format!("{} and {}", l[..l.len() - 1].join(", "), l[l.len() - 1])
}

async fn active(db: &Db, user_id: i64) -> Result<Option<Checkin>> {
    Ok(db.one("SELECT * FROM safety_checkins WHERE user_id=$1 AND status IN ('active','alerted') ORDER BY id DESC LIMIT 1", params![user_id]).await?.as_ref().map(checkin))
}

fn digits(s: &str) -> String {
    js_re!(r"\D", "g").replace(s, "")
}

/* ---------------- contacts ---------------- */

enum Who {
    Email { target: String, label: String },
    Phone { target: String, label: String },
    User { target: String, label: String, user: Box<User> },
}

impl Who {
    fn kind(&self) -> &'static str {
        match self {
            Who::Email { .. } => "email",
            Who::Phone { .. } => "phone",
            Who::User { .. } => "user",
        }
    }
    fn target(&self) -> &str {
        match self {
            Who::Email { target, .. } | Who::Phone { target, .. } | Who::User { target, .. } => target,
        }
    }
    fn label(&self) -> &str {
        match self {
            Who::Email { label, .. } | Who::Phone { label, .. } | Who::User { label, .. } => label,
        }
    }
}

/// A contact to reach, or the question to ask instead.
async fn resolve_who(db: &Db, me: &User, raw: &str) -> Result<std::result::Result<Who, String>> {
    let who = js_re!(r"[.!]+$").replace(&js_re!(r"^(?:my |the )", "i").replace(js_trim(raw), ""), "");
    if email_re().test(&who) {
        return Ok(if can_email() {
            Ok(Who::Email { target: who.to_lowercase(), label: who.to_lowercase() })
        } else {
            Err("Email isn't switched on for this circle yet, so I can't reach an address. Someone who uses lifeline works.".into())
        });
    }
    if phone_re().test(&who) && digits(&who).len() >= 8 {
        if sms_provider().is_none() {
            return Ok(Err("Texts aren't switched on here, so I can't reach a phone number. Is there an email address, or someone in lifeline, I can use instead?".into()));
        }
        if !js_re!(r"^(?:\+|00)").test(&who) {
            return Ok(Err("What's the number with its country code, like +44 7700 900123? Then I reach the right phone.".into()));
        }
        let e164 = format!("+{}", js_re!(r"^00").replace(&digits(&who), ""));
        return Ok(Ok(Who::Phone { target: e164.clone(), label: e164 }));
    }
    let m = find_member(db, me, &who).await?;
    if m.many {
        return Ok(Err(format!("More than one person in lifeline is called {who}. What's their full name?")));
    }
    let Some(found) = m.found else {
        return Ok(Err(format!(
            "I can't find {who} in lifeline. Could you give me their email address{} instead? Or ask them to join first.",
            if sms_provider().is_some() { " or phone number with its country code" } else { "" }
        )));
    };
    Ok(Ok(Who::User { target: found.id.to_string(), label: found.name.clone().unwrap_or(who), user: Box::new(found) }))
}

fn who_arg(args: &Value) -> String {
    args.get("who").and_then(Value::as_str).unwrap_or("").to_string()
}

fn contact_add() -> Action {
    Action::new("safety.contact_add", 2, r#"Add a safety contact who is alerted if a safety check-in runs out: someone in lifeline (by name or @username, they get Yes/No buttons to agree), an email address, or a phone number with country code (they get a one-time notice). 'who' is the name, address or number."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"who":{"type":"string","minLength":2}},"required":["who"]}"#)
        .needs(|args, ctx| async move {
            Ok(match resolve_who(&ctx.db, &ctx.user, &who_arg(&args)).await? {
                Err(q) => Some(Ask::new("who", q)),
                Ok(_) => None,
            })
        })
        .fill(|_need, answer, _args, _ctx| {
            if js_len(js_trim(answer)) < 80 && !js_re!(r"\?\s*$").test(answer) && parse_by_rules(answer).is_none() {
                Some(obj! { "who" => js_trim(answer).to_string() })
            } else {
                None
            }
        })
        .echo(|a, _ctx| {
            let who = who_arg(a);
            let w = js_trim(&who);
            if email_re().test(w) {
                format!("This emails {w} once to ask them to be your safety contact and explain what that means. Only if they reply YES would they ever get an alert.")
            } else if js_re!(r"^\+|^00").test(w) {
                format!("This texts {w} once to ask them to be your safety contact and explain what that means. Only if they reply YES would they ever get an alert.")
            } else {
                format!("This asks {} in lifeline to be your safety contact, with Yes and No buttons. Only if they say yes would they ever get an alert.", js_re!(r"^@").replace(w, ""))
            }
        })
        .run(|args, ctx| async move {
            let w = match resolve_who(&ctx.db, &ctx.user, &who_arg(&args)).await? {
                Err(q) => bail!(q),
                Ok(w) => w,
            };
            let dup = ctx.db.one("SELECT * FROM safety_contacts WHERE user_id=$1 AND kind=$2 AND target=$3", params![ctx.user.id, w.kind(), w.target()]).await?.as_ref().map(contact);
            if let Some(d) = &dup {
                if d.status != "declined" {
                    return Ok(ActionResult::reply(format!(
                        "{} is already {}.",
                        w.label(),
                        if d.status == "pending" { "waiting to answer" } else { "one of your safety contacts" }
                    )));
                }
                ctx.db.query("DELETE FROM safety_contacts WHERE id=$1", params![d.id]).await?;
            }
            let row_id = ctx
                .db
                .one("INSERT INTO safety_contacts (user_id, kind, target, label, status) VALUES ($1,$2,$3,$4,'pending') RETURNING id", params![ctx.user.id, w.kind(), w.target(), w.label()])
                .await?
                .map(|r| r.int("id"))
                .unwrap_or_default();
            let me = full_name(ctx.user.name.as_deref());
            let f = first(ctx.user.name.as_deref());
            let what = format!("If {f} starts a safety check-in (walking home, a taxi, a first date) and doesn't confirm they're safe in time, lifeline sends you one message with what they were doing and where they last were. Nothing else is ever sent to you.");
            let mut ok = false;
            match &w {
                Who::User { user, .. } => {
                    let reply = Reply::text(format!("{me} would like you as a safety contact in lifeline.\n\n{what}\n\nYou can stop any time by saying \"stop being a safety contact\"."))
                        .with_buttons(vec![Button::new("Yes, I'll do it", format!("sf:ct:y:{row_id}")), Button::new("No, sorry", format!("sf:ct:n:{row_id}"))]);
                    ok = dispatch(&ctx.db, user, &reply).await?;
                }
                Who::Email { target, .. } => {
                    let reply = own_email(&ctx.db, &ctx.user).await?;
                    let inbox = config().inbound_email.clone();
                    let how = if !inbox.is_empty() {
                        "To agree, reply to this email with YES. To say no, or to stop at any time, reply STOP.".to_string()
                    } else {
                        format!("If you agree, tell {f}{}; they'll add you in lifeline once you've said yes.", reply.as_ref().filter(|r| !r.is_empty()).map(|r| format!(" ({r})")).unwrap_or_default())
                    };
                    let reply_to = if !inbox.is_empty() { Some(inbox) } else { reply.filter(|r| !r.is_empty()) };
                    ok = send_email(
                        target,
                        &format!("{me} would like you as a safety contact"),
                        &format!("Hello,\n\n{me} would like you as a safety contact in lifeline, a personal assistant.\n\n{what}\n\n{how} Nothing is sent to you unless you agree. This isn't an emergency service."),
                        EmailOpts { reply_to, ..Default::default() },
                    )
                    .await;
                }
                Who::Phone { target, .. } => {
                    match send_sms(target, &format!("{me} would like you as a safety contact in lifeline. If {f} starts a check-in and doesn't confirm they're safe in time, you'd get one text with where they last were. Nothing else. Reply YES to agree, or STOP to say no."), None).await {
                        Ok(()) => ok = true,
                        Err(e) => warn!(err = %e, "safety contact sms failed"),
                    }
                }
            }
            if !ok {
                ctx.db.query("DELETE FROM safety_contacts WHERE id=$1", params![row_id]).await?;
                return Ok(ActionResult::reply(format!("The message to {} didn't go out, so I haven't added them. Try again in a minute?", w.label())));
            }
            if w.kind() != "user" {
                ctx.db.query("UPDATE safety_contacts SET status='asked' WHERE id=$1", params![row_id]).await?;
            }
            let manual = w.kind() == "email" && config().inbound_email.is_empty();
            Ok(ActionResult::reply(match &w {
                Who::User { user, .. } => format!("Asked {}. I'll tell you when they answer; they're only alerted once they say yes.", first(user.name.as_deref())),
                _ if manual => format!("I've emailed {0} to ask. When they tell you yes, say \"{0} agreed to be my safety contact\" and I'll switch them on.", w.label()),
                _ => format!("Asked {}. They're only alerted once they reply YES; I'll tell you when they do.", w.label()),
            }))
        })
}

fn contact_list() -> Action {
    Action::new("safety.contacts", 1, r#"List the person's safety contacts and whether each has agreed."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#).run(|_a, ctx| async move {
        let rows: Vec<Contact> = ctx.db.query("SELECT * FROM safety_contacts WHERE user_id=$1 ORDER BY id", params![ctx.user.id]).await?.iter().map(contact).collect();
        if rows.is_empty() {
            return Ok(ActionResult::reply("You have no safety contacts yet. Say \"add my safety contact\" with a name in lifeline, an email address or a phone number."));
        }
        let st = |c: &Contact| if c.status == "confirmed" { "said yes" } else if c.status == "declined" { "said no" } else { "hasn't answered yet" };
        Ok(ActionResult::reply(format!("Your safety contacts:\n{}", rows.iter().map(|c| format!("- {}, {}", c.label, st(c))).collect::<Vec<_>>().join("\n"))))
    })
}

fn contact_remove() -> Action {
    Action::new("safety.contact_remove", 1, r#"Remove one of the person's safety contacts by name, email or number."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"who":{"type":"string","minLength":1}},"required":["who"]}"#)
        .run(|args, ctx| async move {
            let raw = who_arg(&args);
            let w = js_re!(r"^@").replace(js_trim(&raw), "").to_lowercase();
            let rows: Vec<Contact> = ctx.db.query("SELECT * FROM safety_contacts WHERE user_id=$1", params![ctx.user.id]).await?.iter().map(contact).collect();
            let wd = digits(&w);
            let hit: Vec<Contact> = rows
                .into_iter()
                .filter(|c| {
                    let l = c.label.to_lowercase();
                    l == w || l.split(' ').next() == Some(w.as_str()) || c.target == w || (digits(&c.target) == wd && wd.len() > 6)
                })
                .collect();
            if hit.is_empty() {
                return Ok(ActionResult::reply(format!("{raw} isn't one of your safety contacts. Say \"my safety contacts\" to see who is.")));
            }
            ctx.db.query("DELETE FROM safety_contacts WHERE id = ANY($1::int[])", params![hit.iter().map(|c| c.id).collect::<Vec<i64>>()]).await?;
            Ok(ActionResult::reply(format!("{} isn't your safety contact any more.", hit[0].label)).with_undo(json!({ "rows": hit.iter().map(|c| c.row.clone()).collect::<Vec<_>>() })))
        })
        .undo(|p, ctx| async move {
            for c in p.get("rows").and_then(Value::as_array).cloned().unwrap_or_default() {
                let g = |k: &str| c.get(k).cloned().unwrap_or(Value::Null);
                ctx.db
                    .query("INSERT INTO safety_contacts (user_id, kind, target, label, status) VALUES ($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING", params![ctx.user.id, g("kind"), g("target"), g("label"), g("status")])
                    .await?;
            }
            Ok("Put back.".to_string())
        })
}

fn contact_leave() -> Action {
    Action::new("safety.contact_leave", 1, r#"Stop being someone else's safety contact ('name' optional: whose). The other person is told kindly."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"name":{"type":"string"}}}"#).run(|args, ctx| async move {
        let rows = ctx
            .db
            .query("SELECT c.*, u.name AS owner FROM safety_contacts c JOIN users u ON u.id=c.user_id WHERE c.kind='user' AND c.target=$1", params![ctx.user.id.to_string()])
            .await?;
        let name = args.get("name").and_then(Value::as_str);
        let n = name.map(|s| js_trim(s).to_lowercase()).filter(|s| !s.is_empty());
        let hit: Vec<&Row> = match &n {
            Some(n) => rows
                .iter()
                .filter(|r| {
                    let o = r.string("owner").to_lowercase();
                    &o == n || o.split(' ').next() == Some(n.as_str())
                })
                .collect(),
            None => rows.iter().collect(),
        };
        if hit.is_empty() {
            return Ok(ActionResult::reply(if n.is_some() { format!("You aren't {}'s safety contact.", name.unwrap_or("")) } else { "You aren't anyone's safety contact.".to_string() }));
        }
        ctx.db.query("DELETE FROM safety_contacts WHERE id = ANY($1::int[])", params![hit.iter().map(|c| c.int("id")).collect::<Vec<i64>>()]).await?;
        for c in &hit {
            let owner = ctx.db.one("SELECT * FROM users WHERE id=$1", params![c.int("user_id")]).await?.as_ref().map(User::from_row);
            if let Some(owner) = owner {
                let _ = dispatch(&ctx.db, &owner, &Reply::text(format!("{} can't be your safety contact any more. Say \"my safety contacts\" to see who's left.", first(ctx.user.name.as_deref())))).await;
            }
        }
        Ok(ActionResult::reply(format!(
            "Done. You won't get safety alerts from {} now.",
            if hit.len() == 1 { first(hit[0].str("owner").as_deref()) } else { "anyone".to_string() }
        )))
    })
}

/* ---------------- check-ins ---------------- */

/// "walking home, 25 min" → when and what. Durations or a clock time; anything else is the trip.
pub fn parse_checkin(text: &str, tz: &str, now: DateTime<Utc>) -> (Option<DateTime<Utc>>, String) {
    let mut t = format!(" {} ", js_trim(text));
    let mut due: Option<DateTime<Utc>> = None;
    let now_ms = now.timestamp_millis() as f64;
    if let Some(dur) = js_re!(r"\s(?:in|for|after)?\s*(\d+(?:\.\d+)?|an?|half an?)\s*(minutes?|mins?|m|hours?|hrs?|h)\b", "i").exec(&t) {
        let n = if js_re!(r"^half", "i").test(dur.str(1)) {
            0.5
        } else if js_re!(r"^an?$", "i").test(dur.str(1)) {
            1.0
        } else {
            js_number(dur.str(1))
        };
        let unit = if js_re!(r"^h", "i").test(dur.str(2)) { 60.0 } else { 1.0 };
        due = Some(at_ms(now_ms + n * unit * 60_000.0));
        t = t.replacen(dur.full(), " ", 1);
    } else if js_re!(r"\bhalf an hour\b", "i").test(&t) {
        due = Some(at_ms(now_ms + 30.0 * 60_000.0));
        t = js_re!(r"\b(?:in )?half an hour\b", "i").replace(&t, " ");
    } else if let Some(clock) = js_re!(r"\s(?:at|by|around|before)?\s*((?:\d{1,2}(?::\d{2})?\s*(?:am|pm))|(?:\d{1,2}:\d{2})|midnight|noon)\b", "i").exec(&t) {
        let spoken = js_re!(r"^noon$", "i").replace(&js_re!(r"^midnight$", "i").replace(clock.str(1), "11:59pm"), "12pm");
        if let Some(d) = parse_when(&spoken, tz, now) {
            due = Some(if d < now { at_ms(d.timestamp_millis() as f64 + 86_400_000.0) } else { d });
            t = t.replacen(clock.full(), " ", 1);
        }
    }
    let about = js_re!(r"\bcheck (?:on|in on) me\b|\bcheck in\b", "gi").replace(&t, " ");
    let about = js_re!(r"\s+", "g").replace(&about, " ");
    let about = js_re!(r"^[\s,.:;-]+|[\s,.:;-]+$", "g").replace(&about, "");
    let about = js_re!(r"^(?:i'?m|i am)\s+", "i").replace(&about, "");
    (due, js_trim(&about).to_string())
}

async fn start_checkin(db: &Db, user: &User, due: DateTime<Utc>, about: &str) -> Result<i64> {
    if let Some(prev) = active(db, user.id).await? {
        end_checkin(db, &prev, "cancelled").await?;
    }
    let id = db
        .one("INSERT INTO safety_checkins (user_id, about, due_at, grace_min) VALUES ($1,$2,$3,$4) RETURNING id", params![user.id, if about.is_empty() { None } else { Some(about) }, due, GRACE])
        .await?
        .map(|r| r.int("id"))
        .unwrap_or_default();
    let job = schedule(db, NewJob { user_id: Some(user.id), kind: "safety_checkin_due".into(), run_at: Some(due), payload: Some(json!({ "id": id })), ..Default::default() }).await?;
    db.query("UPDATE safety_checkins SET due_job=$2 WHERE id=$1", params![id, job]).await?;
    Ok(id)
}

async fn end_checkin(db: &Db, c: &Checkin, status: &str) -> Result<()> {
    db.query("UPDATE safety_checkins SET status=$2, lat=NULL, lon=NULL, loc_at=NULL WHERE id=$1", params![c.id, status]).await?;
    for j in [c.due_job, c.alert_job].into_iter().flatten() {
        if j != 0 {
            cancel_job(db, j).await?;
        }
    }
    Ok(())
}

fn minutes_arg(args: &Value) -> Option<f64> {
    args.get("minutes").and_then(Value::as_f64).filter(|m| *m != 0.0 && !m.is_nan())
}

fn checkin_start() -> Action {
    Action::new("checkin.start", 1, r#"Start a safety check-in: the person is doing something (walking home, a taxi, a date) and wants checking on. 'text' is what they said, like 'walking home, 25 min' or 'taxi to the airport in 40 minutes' or 'at 11pm'. If they don't tap I'm safe by then and a 10-minute grace, their confirmed safety contacts are told with the last location."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"text":{"type":"string"},"minutes":{"type":"number","minimum":1,"maximum":1440}}}"#)
        .needs(|args, ctx| async move {
            if minutes_arg(&args).is_some() {
                return Ok(None);
            }
            let text = args.get("text").and_then(Value::as_str).unwrap_or("");
            Ok(if parse_checkin(text, &ctx.user.tz, ctx.now).0.is_some() {
                None
            } else {
                Some(Ask::new("when", "When should I check on you? Say something like \"in 30 minutes\" or \"at 11pm\"."))
            })
        })
        .fill(|_need, answer, args, ctx| {
            if parse_checkin(answer, &ctx.user.tz, ctx.now).0.is_some() {
                Some(obj! { "text" => format!("{}, {answer}", args.get("text").and_then(Value::as_str).unwrap_or("")) })
            } else {
                None
            }
        })
        .run(|args, ctx| async move {
            let (p_due, about) = parse_checkin(args.get("text").and_then(Value::as_str).unwrap_or(""), &ctx.user.tz, ctx.now);
            let due = match minutes_arg(&args) {
                Some(m) => Some(at_ms(ctx.now.timestamp_millis() as f64 + m * 60_000.0)),
                None => p_due,
            };
            let Some(due) = due else { bail!("I couldn't tell when to check on you. Say something like \"check on me in 30 minutes\".") };
            let mins = (due - ctx.now).num_milliseconds() as f64 / 60_000.0;
            if mins < 2.0 {
                bail!("That's too soon for a check-in. Give me at least a few minutes, like \"in 15 minutes\".");
            }
            if mins > 24.0 * 60.0 {
                bail!("Check-ins run for up to a day. Pick a time within the next 24 hours?");
            }
            let id = start_checkin(&ctx.db, &ctx.user, due, &about).await?;
            let cs = alertable(&ctx.db, ctx.user.id).await?;
            let tz = ctx.user.tz.clone();
            let who = if !cs.is_empty() {
                format!("If you don't answer by {}, I'll tell {} what you were doing and where you last were.", hhmm(due + Duration::milliseconds(GRACE * 60_000), &tz), names(&cs))
            } else {
                "No safety contact has agreed yet, so at that point it's only me checking on you. Say \"add my safety contact\" to add someone.".to_string()
            };
            Ok(ActionResult::reply(format!(
                "I'll check on you at {}{}. Tap I'm safe when you're there. {who} Share your live location here if you want it included.\n\nThis doesn't replace emergency services. If you're in danger, call {} straight away.",
                hhmm(due, &tz),
                if about.is_empty() { String::new() } else { format!(", {about}") },
                emergency_number(&ctx.user)
            ))
            .with_buttons(vec![Button::new("I'm safe", format!("sf:ci:safe:{id}")), Button::new("Cancel check-in", format!("sf:ci:cancel:{id}"))]))
        })
}

async fn safe_now(db: &Db, user: &User) -> Result<String> {
    let Some(c) = active(db, user.id).await? else { return Ok("Good to hear. There's no check-in running, so there's nothing to stop.".into()) };
    let was_alerted = c.status == "alerted";
    end_checkin(db, &c, "safe").await?;
    if was_alerted {
        let cs = alertable(db, user.id).await?;
        tell_contacts(db, user, &cs, &format!("{} says they're safe now. Thank you for looking out for them.", full_name(user.name.as_deref())), None).await;
        let n = names(&cs);
        return Ok(format!("Glad you're safe. I've told {} you're OK, ended the check-in and deleted your location.", if n.is_empty() { "your contacts".to_string() } else { n }));
    }
    Ok("Glad you're safe. Check-in ended, and I've deleted your location. Thanks for letting me know.".into())
}

fn checkin_safe() -> Action {
    Action::new("checkin.safe", 1, r#"The person is safe: end their running safety check-in, delete their location, and if contacts were alerted tell them they're OK."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .run(|_a, ctx| async move { Ok(ActionResult::reply(safe_now(&ctx.db, &ctx.user).await?)) })
}

fn checkin_cancel() -> Action {
    Action::new("checkin.cancel", 1, r#"Cancel the running safety check-in without alerting anyone; deletes the shared location."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#).run(|_a, ctx| async move {
        let Some(c) = active(&ctx.db, ctx.user.id).await? else { return Ok(ActionResult::reply("There's no check-in running.")) };
        if c.status == "alerted" {
            return Ok(ActionResult::reply(safe_now(&ctx.db, &ctx.user).await?)); // contacts were already told: they hear it's over
        }
        end_checkin(&ctx.db, &c, "cancelled").await?;
        Ok(ActionResult::reply("Check-in cancelled. Nothing will be sent, and your location is deleted."))
    })
}

async fn extend(db: &Db, user: &User, minutes: f64, now: DateTime<Utc>) -> Result<String> {
    let Some(c) = active(db, user.id).await? else { return Ok("There's no check-in running. Say \"check on me in 20 minutes\" to start one.".into()) };
    for j in [c.due_job, c.alert_job].into_iter().flatten() {
        if j != 0 {
            cancel_job(db, j).await?;
        }
    }
    let base = now.timestamp_millis().max(c.due_at.timestamp_millis()) as f64;
    let due = at_ms(base + minutes * 60_000.0);
    let job = schedule(db, NewJob { user_id: Some(user.id), kind: "safety_checkin_due".into(), run_at: Some(due), payload: Some(json!({ "id": c.id })), ..Default::default() }).await?;
    db.query("UPDATE safety_checkins SET due_at=$2, due_job=$3, alert_job=NULL, status='active' WHERE id=$1", params![c.id, due, job]).await?;
    Ok(format!("Okay, I'll check on you at {} instead.", hhmm(due, &user.tz)))
}

fn checkin_extend() -> Action {
    Action::new("checkin.extend", 1, r#"Give the running safety check-in more time: 'minutes' to add (default 15)."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"minutes":{"type":"number","minimum":1,"maximum":600}}}"#)
        .run(|args, ctx| async move {
            let minutes = args.get("minutes").and_then(Value::as_f64).unwrap_or(15.0);
            Ok(ActionResult::reply(extend(&ctx.db, &ctx.user, minutes, ctx.now).await?))
        })
}

/// When email replies can't reach lifeline, the person tells us their contact agreed (they asked them themselves).
fn contact_agreed() -> Action {
    Action::new("safety.contact_agreed", 1, r#"Mark an email safety contact as having agreed, when they told the person yes directly. 'who' is their address."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"who":{"type":"string","minLength":3}},"required":["who"]}"#)
        .run(|args, ctx| async move {
            let raw = who_arg(&args);
            let t = js_trim(&raw).to_lowercase();
            let r = ctx
                .db
                .one("UPDATE safety_contacts SET status='confirmed' WHERE user_id=$1 AND kind='email' AND status='asked' AND (target=$2 OR lower(label)=$2) RETURNING *", params![ctx.user.id, t])
                .await?
                .as_ref()
                .map(contact);
            Ok(ActionResult::reply(match r {
                Some(r) => format!("{} is one of your safety contacts now.", r.label),
                None => format!("I don't have a request out to {}. Say \"add my safety contact\" with their address first.", js_trim(&raw)),
            }))
        })
}

/* ---------------- the deadline ---------------- */

/// Send to each contact on their own channel. Returns who was reached.
async fn tell_contacts(db: &Db, user: &User, cs: &[Contact], text: &str, deps: Option<&SchedulerDeps>) -> Vec<Contact> {
    let mut reached: Vec<Contact> = Vec::new();
    for c in cs {
        let attempt: Result<bool> = async {
            let mut ok = false;
            if c.kind == "user" {
                let n = js_number(&c.target);
                let u = match deps {
                    Some(d) => d.get_user(if n.is_finite() { n as i64 } else { 0 }).await,
                    None => db.one("SELECT * FROM users WHERE id=$1", params![n]).await?.as_ref().map(User::from_row),
                };
                if let Some(u) = u {
                    ok = match deps {
                        Some(d) => d.send(&u, Reply::text(text)).await,
                        None => dispatch(db, &u, &Reply::text(text)).await?,
                    };
                }
            } else if c.kind == "email" {
                ok = send_email(&c.target, &format!("Safety check-in: {}", full_name(user.name.as_deref())), text, EmailOpts::default()).await;
            } else if sms_provider().is_some() {
                send_sms(&c.target, text, None).await?;
                ok = true;
            }
            Ok(ok)
        }
        .await;
        match attempt {
            Ok(true) => reached.push(c.clone()),
            Ok(false) => {}
            Err(e) => warn!(err = %e, contact = c.id, "safety alert failed"),
        }
    }
    reached
}

fn safe_buttons(id: i64, more: bool) -> Vec<Button> {
    let mut b = vec![Button::new("I'm safe", format!("sf:ci:safe:{id}"))];
    if more {
        b.push(Button::new("15 more minutes", format!("sf:ci:more:{id}")));
    }
    b
}

/// `job.payload.x` as a query parameter.
fn payload(job: &crate::base::scheduler::Job, key: &str) -> Value {
    job.payload.get(key).cloned().unwrap_or(Value::Null)
}

/* ---------------- buttons, location, brief ---------------- */

async fn on_button(db: Db, user: User, data: String, now: DateTime<Utc>) -> Result<ButtonReply> {
    let parts: Vec<&str> = data.split(':').collect();
    let kind = parts.get(1).copied();
    let verb = parts.get(2).copied();
    let id = parts.get(3).map(|s| js_number(s)).unwrap_or(f64::NAN);
    if kind == Some("ci") {
        if verb == Some("safe") {
            return Ok(ButtonReply::text(safe_now(&db, &user).await?));
        }
        if verb == Some("more") {
            return Ok(ButtonReply::text(extend(&db, &user, 15.0, now).await?));
        }
        if verb == Some("cancel") {
            let c = db.one("SELECT * FROM safety_checkins WHERE id=$1 AND user_id=$2 AND status IN ('active','alerted')", params![id, user.id]).await?.as_ref().map(checkin);
            let Some(c) = c else { return Ok(ButtonReply::text("That check-in has already ended.")) };
            if c.status == "alerted" {
                return Ok(ButtonReply::text(safe_now(&db, &user).await?));
            }
            end_checkin(&db, &c, "cancelled").await?;
            return Ok(ButtonReply::text("Check-in cancelled. Nothing will be sent, and your location is deleted."));
        }
    }
    if kind == Some("ct") {
        let c = db.one("SELECT * FROM safety_contacts WHERE id=$1 AND kind='user' AND target=$2", params![id, user.id.to_string()]).await?.as_ref().map(contact);
        let c = match c {
            Some(c) if c.status == "pending" => c,
            Some(_) => return Ok(ButtonReply::text("You've already answered that one.")),
            None => return Ok(ButtonReply::text("That request isn't there any more.")),
        };
        let yes = verb == Some("y");
        db.query("UPDATE safety_contacts SET status=$2 WHERE id=$1", params![id, if yes { "confirmed" } else { "declined" }]).await?;
        let owner = db.one("SELECT * FROM users WHERE id=$1", params![c.user_id]).await?.as_ref().map(User::from_row);
        if let Some(o) = &owner {
            let f = first(user.name.as_deref());
            let text = if yes { format!("{f} said yes to being your safety contact.") } else { format!("{f} can't be your safety contact right now. That's okay; you can add someone else.") };
            let _ = dispatch(&db, o, &Reply::text(text)).await;
        }
        return Ok(ButtonReply::text(if yes {
            format!(
                "Thank you. If {} starts a check-in and doesn't answer in time, I'll message you here. Say \"stop being a safety contact\" whenever you need to.",
                first(owner.as_ref().and_then(|o| o.name.as_deref()))
            )
        } else {
            "No problem. I've let them know, kindly.".to_string()
        }));
    }
    if kind == Some("sc") && verb == Some("report") {
        let ctx = Ctx::new(db.clone(), user.clone(), now).with_source(format!("[button {data}]"));
        let d = propose(&ctx, "scam.report", json!({})).await?;
        return Ok(match d {
            Decision::Ran { reply, undo_id, .. } => ButtonReply { text: reply, buttons: undo_id.map(|u| vec![Button::new("Undo", format!("undo:{u}"))]), ..Default::default() },
            Decision::Ask { reply, .. } | Decision::Refused { reply } | Decision::Error { reply } => ButtonReply::text(reply),
            Decision::Pending { .. } => ButtonReply::text("That didn't go through. Say \"report this as a scam\"."),
        });
    }
    if kind == Some("lg") {
        return super::legacy::legacy_button(&db, &user, verb.unwrap_or(""), now).await;
    }
    Ok(ButtonReply::text("That button doesn't do anything any more."))
}

/// After "Are you OK?", the natural answers ("I'm ok", "yes", "fine thanks") count as I'm safe.
fn okay_re() -> &'static crate::js::JsRegex {
    js_re!(r"^(?:(?:yes|yeah|yep|yup|ok|okay)(?:[,\s]+(?:i'?m|im) (?:ok|okay|fine|good|safe|home|here|alright|all right))?|(?:i'?m|im|i am) (?:ok|okay|fine|good|safe|home|here|alright|all right|back)(?: now)?|all good|all fine|fine|safe|got home|made it)(?:[,\s]+(?:thanks|thank you|thx|ty))?[.! ]*$", "i")
}

/* ---------------- a contact's own yes or stop, by text or email ---------------- */

/// A text or email reply from someone asked to be a safety contact: YES agrees to the most recent ask, STOP opts out of all.
/// `channel` is "sms" | "imessage" | "email".
pub async fn contact_reply(db: &Db, channel: &str, from: &str, text: &str) -> Result<Option<String>> {
    let kind = match channel {
        "email" => "email",
        "sms" => "phone",
        _ => return Ok(None),
    };
    let target = if kind == "email" {
        js_re!(r"^.*<([^>]+)>.*$").replace(&js_trim(from).to_lowercase(), "$1")
    } else {
        format!("+{}", js_re!(r"^00").replace(&digits(from), ""))
    };
    let first_line = js_re!(r"\n").split(js_trim(text)).into_iter().next().unwrap_or_default();
    let word = js_re!(r"[.!]+$").replace(&js_trim(&first_line).to_uppercase(), "");
    if !js_re!(r"^(?:YES|Y|STOP|NO|UNSUBSCRIBE)$").test(&word) {
        return Ok(None);
    }
    let rows: Vec<Contact> = db
        .query("SELECT * FROM safety_contacts WHERE kind=$1 AND target=$2 AND status IN ('asked','confirmed') ORDER BY id DESC", params![kind, target.clone()])
        .await?
        .iter()
        .map(contact)
        .collect();
    if rows.is_empty() {
        return Ok(None);
    }
    async fn owner_of(db: &Db, c: &Contact) -> Result<Option<User>> {
        Ok(db.one("SELECT * FROM users WHERE id=$1", params![c.user_id]).await?.as_ref().map(User::from_row))
    }
    if js_re!(r"^(?:STOP|NO|UNSUBSCRIBE)$").test(&word) {
        db.query("UPDATE safety_contacts SET status='declined' WHERE kind=$1 AND target=$2", params![kind, target.clone()]).await?;
        for c in &rows {
            if let Some(o) = owner_of(db, c).await? {
                let _ = dispatch(db, &o, &Reply::text(format!("{} said no to being a safety contact, so they won't be alerted. Say \"my safety contacts\" to see who is.", c.label))).await;
            }
        }
        return Ok(Some("Done. You won't hear from lifeline about anyone's safety check-ins. Thanks for letting us know.".into()));
    }
    let Some(ask) = rows.iter().find(|c| c.status == "asked") else { return Ok(Some("You're already a safety contact. Reply STOP any time to stop.".into())) };
    db.query("UPDATE safety_contacts SET status='confirmed' WHERE id=$1", params![ask.id]).await?;
    let o = owner_of(db, ask).await?;
    if let Some(o) = &o {
        let _ = dispatch(db, o, &Reply::text(format!("{} said yes. They're one of your safety contacts now.", ask.label))).await;
    }
    let more = rows.iter().filter(|c| c.status == "asked" && c.id != ask.id).count();
    Ok(Some(format!(
        "Thank you. You're {} safety contact now. You'd only hear from lifeline if a check-in runs out. Reply STOP any time to stop.{}",
        match &o {
            Some(o) => format!("{}'s", first(o.name.as_deref())),
            None => "a".to_string(),
        },
        if more > 0 { " Someone else asked too; reply YES again for them." } else { "" }
    )))
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    add_schema("CREATE TABLE IF NOT EXISTS safety_contacts (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), kind TEXT NOT NULL, target TEXT NOT NULL, label TEXT NOT NULL, status TEXT NOT NULL DEFAULT 'pending', created_at TIMESTAMPTZ DEFAULT now(), UNIQUE (user_id, kind, target))");
    add_schema("CREATE TABLE IF NOT EXISTS safety_checkins (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), about TEXT, due_at TIMESTAMPTZ NOT NULL, grace_min INT NOT NULL DEFAULT 10, status TEXT NOT NULL DEFAULT 'active', due_job INT, alert_job INT, lat DOUBLE PRECISION, lon DOUBLE PRECISION, loc_at TIMESTAMPTZ, alerted_at TIMESTAMPTZ, created_at TIMESTAMPTZ DEFAULT now())");
    add_schema("CREATE INDEX IF NOT EXISTS safety_checkins_user ON safety_checkins (user_id, status)");

    register_actions(vec![contact_add(), contact_list(), contact_remove(), contact_leave(), contact_agreed(), checkin_start(), checkin_safe(), checkin_cancel(), checkin_extend()]);

    /* ---------------- the deadline ---------------- */

    on_job("safety_checkin_due", |job, deps| async move {
        let Some(c) = deps.db.one("SELECT * FROM safety_checkins WHERE id=$1 AND status='active'", params![payload(&job, "id")]).await?.as_ref().map(checkin) else { return Ok(()) };
        let Some(user) = deps.get_user(c.user_id).await else { return Ok(()) };
        // A job that ran late (the server was down) still gives the person the full grace period.
        let alert_at = from_ms(c.due_at.timestamp_millis().max(now_ms()) + c.grace_min * 60_000);
        let last = deps.db.one("SELECT max(id) AS id FROM messages WHERE user_id=$1 AND role='user'", params![user.id]).await?;
        let after = last.and_then(|r| r.i64("id")).unwrap_or(0);
        let aj = schedule(&deps.db, NewJob { user_id: Some(user.id), kind: "safety_checkin_alert".into(), run_at: Some(alert_at), payload: Some(json!({ "id": c.id, "after": after })), ..Default::default() }).await?;
        deps.db.query("UPDATE safety_checkins SET alert_job=$2 WHERE id=$1", params![c.id, aj]).await?;
        let cs = alertable(&deps.db, user.id).await?;
        let tail = if cs.is_empty() { String::new() } else { format!(", or I'll let {} know at {}", names(&cs), hhmm(alert_at, &user.tz)) };
        push(&deps, &user, "safety", &format!("Are you OK? Tap I'm safe{tail}. If you're in danger, call {}.", emergency_number(&user)), PushOpts { exempt: true, buttons: Some(safe_buttons(c.id, true)), now: None }).await?;
        Ok(())
    });

    on_job("safety_checkin_alert", |job, deps| async move {
        let Some(c) = deps.db.one("SELECT * FROM safety_checkins WHERE id=$1 AND status='active'", params![payload(&job, "id")]).await?.as_ref().map(checkin) else { return Ok(()) };
        let Some(user) = deps.get_user(c.user_id).await else { return Ok(()) };
        let cs = alertable(&deps.db, user.id).await?;
        let after = payload(&job, "after");
        // They've written to me since the "Are you OK?" but haven't tapped I'm safe: ask once more, plainly, before anyone is told.
        if !after.is_null() && !truthy(&payload(&job, "asked")) && !cs.is_empty() {
            let spoke = deps.db.one("SELECT 1 FROM messages WHERE user_id=$1 AND role='user' AND id > $2 LIMIT 1", params![user.id, after.clone()]).await?;
            if spoke.is_some() {
                let again = from_ms(now_ms().max(job.run_at.timestamp_millis()) + c.grace_min * 60_000);
                let aj = schedule(&deps.db, NewJob { user_id: Some(user.id), kind: "safety_checkin_alert".into(), run_at: Some(again), payload: Some(json!({ "id": c.id, "after": after, "asked": true })), ..Default::default() }).await?;
                deps.db.query("UPDATE safety_checkins SET alert_job=$2 WHERE id=$1", params![c.id, aj]).await?;
                push(&deps, &user, "safety", &format!("You're here, but your check-in is still running. Tap I'm safe if you are, or I'll let {} know at {}.", names(&cs), hhmm(again, &user.tz)), PushOpts { exempt: true, buttons: Some(safe_buttons(c.id, true)), now: None }).await?;
                return Ok(());
            }
        }
        deps.db.query("UPDATE safety_checkins SET status='alerted', alerted_at=now() WHERE id=$1", params![c.id]).await?;
        let tz = user.tz.clone();
        let place = match (c.lat, c.lon) {
            (Some(lat), Some(lon)) => format!("Their last shared location, at {}: {}", hhmm(c.loc_at.unwrap_or(c.due_at), &tz), map_link(lat, lon)),
            _ => "They didn't share a location.".to_string(),
        };
        let text = format!(
            "{} asked lifeline to check on them{} at {} {}, and they haven't answered.\n\n{place}\n\nPlease try to reach them. If you think they're in danger, call the local emergency number where they are. You're getting this because {} chose you as a safety contact.",
            full_name(user.name.as_deref()),
            c.about.as_deref().filter(|a| !a.is_empty()).map(|a| format!(" ({a})")).unwrap_or_default(),
            hhmm(c.due_at, &tz),
            zone_abbr(c.due_at, &tz),
            first(user.name.as_deref())
        );
        let reached = tell_contacts(&deps.db, &user, &cs, &text, Some(&deps)).await;
        // The location isn't kept forever: two days after an alert the check-in closes and the point is deleted.
        schedule(&deps.db, NewJob { user_id: Some(user.id), kind: "safety_checkin_expire".into(), run_at: Some(from_ms(now_ms().max(job.run_at.timestamp_millis()) + 48 * 3_600_000)), payload: Some(json!({ "id": c.id })), ..Default::default() }).await?;
        let msg = if !reached.is_empty() {
            format!("I didn't hear back, so I've let {} know. Tap I'm safe as soon as you can and I'll tell them you're OK.", names(&reached))
        } else {
            format!("I didn't hear back, and there's no safety contact I could reach. If you need help, call {}. Tap I'm safe when you can.", emergency_number(&user))
        };
        push(&deps, &user, "safety", &msg, PushOpts { exempt: true, buttons: Some(safe_buttons(c.id, false)), now: None }).await?;
        Ok(())
    });

    on_job("safety_checkin_expire", |job, deps| async move {
        deps.db.query("UPDATE safety_checkins SET status='expired', lat=NULL, lon=NULL, loc_at=NULL WHERE id=$1 AND status='alerted'", params![payload(&job, "id")]).await?;
        Ok(())
    });

    /* ---------------- buttons, location, brief ---------------- */

    add_buttons("sf", on_button);

    add_location_handler(|db, user, loc, now| async move {
        let Some(c) = active(&db, user.id).await? else { return Ok(None) };
        let first_point = c.lat.is_none();
        db.query("UPDATE safety_checkins SET lat=$2, lon=$3, loc_at=$4 WHERE id=$1", params![c.id, loc.lat, loc.lon, now]).await?;
        Ok(if first_point { Some(ButtonReply::text("Got your location for the check-in. I keep only the latest point and delete it when the check-in ends.")) } else { None })
    });

    add_first_look(|db, user, text| async move {
        let t = js_trim(&text);
        if !okay_re().test(t) {
            return Ok(None);
        }
        let c = active(&db, user.id).await?;
        match &c {
            None => return Ok(None),
            Some(c) if c.status == "active" && c.alert_job.is_none_or(|j| j == 0) => return Ok(None), // only once the "Are you OK?" has gone out
            _ => {}
        }
        if js_re!(r"^(?:yes|yeah|yep|yup|ok|okay)\b", "i").test(t)
            && db.one("SELECT 1 FROM pending_actions WHERE user_id=$1 AND resolved IS NULL AND expires_at > now() LIMIT 1", params![user.id]).await?.is_some()
        {
            return Ok(None); // a yes for something waiting on it
        }
        Ok(Some(safe_now(&db, &user).await?))
    });

    add_brief_section("safety_checkin", 10.0, |db, user, now, _opts| async move {
        let c = db.one("SELECT * FROM safety_checkins WHERE user_id=$1 AND status='active' AND due_at > $2 ORDER BY id DESC LIMIT 1", params![user.id, now]).await?.as_ref().map(checkin);
        Ok(match c {
            Some(c) => vec![format!("Safety check-in running until {}.", hhmm(c.due_at, &user.tz))],
            None => vec![],
        })
    });

    /* ---------------- words ---------------- */

    add_rules(vec![
        rule(js_re!(r"^add (?:a |my )?safety contact[:,]?\s+(.+)$", "i"), |m| Some(Intent::new("safety.contact_add", obj! { "who" => m.s(1) }))),
        rule(js_re!(r"^(?:add|make) (.+?) (?:as )?(?:a |my )?safety contact$", "i"), |m| Some(Intent::new("safety.contact_add", obj! { "who" => m.s(1) }))),
        rule(js_re!(r"^(?:show |list )?(?:my |who are my )?safety contacts\??$", "i"), |_| Some(Intent::new("safety.contacts", obj! {}))),
        rule(js_re!(r"^(?:remove|delete) (?:my )?safety contact[:,]?\s+(.+)$", "i"), |m| Some(Intent::new("safety.contact_remove", obj! { "who" => m.s(1) }))),
        rule(js_re!(r"^remove (.+?) as (?:a |my )?safety contact$", "i"), |m| Some(Intent::new("safety.contact_remove", obj! { "who" => m.s(1) }))),
        rule(js_re!(r"^(?:stop|i don'?t want to) be(?:ing)? (?:a |the |their )?safety contact(?: for (.+))?$", "i"), |m| Some(Intent::new("safety.contact_leave", obj! { "name" => m.s(1) }))),
        rule(js_re!(r"^check (?:on|in on) me$|^(?:start )?(?:a )?safety check-?in$", "i"), |_| Some(Intent::new("checkin.start", obj! {}))),
        rule(js_re!(r"^(?:please )?check (?:on|in on) me\b[:,]?\s*(.+)$", "i"), |m| Some(Intent::new("checkin.start", obj! { "text" => m.s(1) }))),
        rule(js_re!(r"^(?:start )?(?:a )?safety check-?in[:,]?\s+(.+)$", "i"), |m| Some(Intent::new("checkin.start", obj! { "text" => m.s(1) }))),
        rule(js_re!(r"^(.{3,120}?)[,.;]?\s+(?:please )?check (?:on|in on) me\s+((?:in|at|by|after)\s+.+)$", "i"), |m| Some(Intent::new("checkin.start", obj! { "text" => format!("{}, {}", m.str(1), m.str(2)) }))),
        rule(js_re!(r"^check in (?:at|by|in) ((?:\d{1,2}(?::\d{2})?\s*(?:am|pm)?)|(?:\d+\s*(?:minutes?|mins?|hours?|h)))$", "i"), |m| {
            let text = js_re!(r"^at (\d+\s*(?:minutes?|mins?|hours?|h))$", "i").replace(&format!("at {}", m.str(1)), "in $1");
            Some(Intent::new("checkin.start", obj! { "text" => text }))
        }),
        rule(js_re!(r"^(?:i'?m|i am|im) (?:safe|home safe|home|safe now|safe and sound|back home safe)$|^(?:home safe|got home(?: safe)?|made it home(?: safe)?|arrived safe(?:ly)?|all good,? i'?m safe)$", "i"), |_| Some(Intent::new("checkin.safe", obj! {}))),
        rule(js_re!(r"^(?:cancel|stop|end) (?:the |my )?(?:safety )?check-?in$", "i"), |_| Some(Intent::new("checkin.cancel", obj! {}))),
        rule(js_re!(r"^(?:extend|push back) (?:the |my )?(?:safety )?check-?in(?: by (\d+)\s*(?:minutes?|mins?))?$|^give me (\d+) more minutes$", "i"), |m| {
            let minutes = m.get(1).or(m.get(2)).map(js_number).unwrap_or(15.0);
            Some(Intent::new("checkin.extend", obj! { "minutes" => num(minutes) }))
        }),
    ]);
    add_examples("safety.contact_add", &["add my safety contact @tunde", "add my safety contact ada@example.com", "add Bisi as my safety contact"]);
    add_rules(vec![rule(js_re!(r"^(\S+@\S+\.\w+) (?:agreed|said yes) to be my safety contact$", "i"), |m| Some(Intent::new("safety.contact_agreed", obj! { "who" => m.s(1) })))]);
    add_examples("safety.contact_agreed", &["ada@example.com agreed to be my safety contact"]);
    add_examples("safety.contacts", &["my safety contacts", "who are my safety contacts"]);
    add_examples("safety.contact_remove", &["remove my safety contact ada@example.com", "remove Bisi as my safety contact"]);
    add_examples("safety.contact_leave", &["stop being a safety contact", "stop being a safety contact for Ada"]);
    add_examples("checkin.start", &["check on me: walking home, 25 min", "I'm in a taxi to the airport, check on me in 40 minutes", "check in at 11pm", "check on me"]);
    add_examples("checkin.safe", &["I'm safe", "home safe", "made it home"]);
    add_examples("checkin.cancel", &["cancel the check-in", "stop my check-in"]);
    add_examples("checkin.extend", &["extend my check-in by 20 minutes", "give me 15 more minutes"]);
    add_cues("checkin", &["check on me", "check in on me", "walking home", "taxi", "uber", "first date", "get home", "safe", "check-in", "checkin", "going out alone"]);
    add_cues("safety", &["safety contact", "safety contacts", "emergency contact", "alert my", "if i don't"]);
    add_capability(
        Card {
            key: "safety_checkin".into(),
            name: "Safety check-ins".into(),
            cues: ["check on me", "walking home", "safety check", "safety contact", "get home safe", "check in on me"].map(String::from).to_vec(),
            what: "Tell me what you're doing and when to check on you. If you don't tap I'm safe in time, I tell the people you chose what you were doing and where you last were. Contacts agree first.".into(),
            say: ["add my safety contact @tunde", "check on me: walking home, 25 min", "I'm safe"].map(String::from).to_vec(),
            then: "This doesn't replace emergency services. If you're in danger, call your local emergency number first.".into(),
            limits: None,
        },
        "Safety",
    );

    add_text_reply_handler(|db, channel, from, text| async move { contact_reply(&db, &channel, &from, &text).await });
}
