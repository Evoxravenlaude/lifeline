//! Port of `lifeline-ts/src/modules/calm.ts` (83 lines of TypeScript).
//!
//! Calm mode and quiet days. Built for people on hard days as much as good ones:
//! - calm mode: gentler, shorter replies; nudges wait for the morning brief; no stickers or effects
//! - a quiet day: nothing but what you set yourself (reminders, doses, a safety check-in) until it ends
//!
//! Also the reference module for docs/PLUGINS.md: actions, rules, cues and a card, all from this one file.
#![allow(unused_imports)]

use crate::base::plugins::{add_brief_section, add_capability, add_cues, add_examples, add_rules, Card};
use crate::modules::followup::lx;
use crate::prelude::*;

/// `Number(v)` for a prefs value.
fn number(v: &Value) -> f64 {
    match v {
        Value::Null => 0.0,
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(s) => js_number(s),
        Value::Bool(b) => if *b { 1.0 } else { 0.0 },
        _ => f64::NAN,
    }
}

fn calm_set_action() -> Action {
    Action::new("calm.set", 1, r#"Turn calm mode on or off. Calm mode: gentler, shorter replies, no teasing or games unless asked, nudges wait for the morning brief, no stickers or effects."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"on":{"type":"boolean"}},"required":["on"]}"#).run(|args, ctx| async move {
        let on = lx::arg_bool(&args, "on").unwrap_or(false);
        ctx.db.query("UPDATE users SET prefs = prefs || $2::jsonb WHERE id=$1", params![ctx.user.id, P::json(&json!({ "calm": on }))]).await?;
        Ok(ActionResult::reply(if on {
            "Calm mode is on. I'll keep things short and gentle, and anything that can wait will wait for your morning note. Say \"calm mode off\" whenever you like."
        } else {
            "Calm mode is off. Back to normal."
        }))
    })
}

fn quiet_day_action() -> Action {
    Action::new("calm.quiet_day", 1, r#"Pause every nudge for a while (a quiet day): only reminders, doses and safety check-ins the person set themselves still come. 'hours' defaults to the rest of today and tonight."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"hours":{"type":"number","minimum":1,"maximum":168}}}"#)
        .run(|args, ctx| async move {
            let local = lx::at(ctx.now, &ctx.user.tz);
            let until = match lx::arg_f64(&args, "hours").filter(|h| *h != 0.0) {
                Some(h) => local + Duration::milliseconds(js_round(h * 3_600_000.0) as i64),
                None => {
                    let next = lx::plus_days(&local, 1);
                    lx::set_time(&next, 8, 0, 0, next.timestamp_subsec_millis())
                }
            };
            ctx.db.query("UPDATE users SET prefs = prefs || $2::jsonb WHERE id=$1", params![ctx.user.id, P::json(&json!({ "quietUntil": until.timestamp_millis() }))]).await?;
            let same_day = until.date_naive() == local.date_naive();
            let prev = match ctx.user.pref("quietUntil") {
                Value::Null => json!(0),
                v => v.clone(),
            };
            Ok(ActionResult::reply(format!(
                "Quiet until {}. I'll only bring the things you set yourself, like reminders and doses. Take care of yourself.",
                lx::format(&until, if same_day { "HH:mm" } else { "ccc HH:mm" })
            ))
            .with_undo(json!({ "prev": prev })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("UPDATE users SET prefs = prefs || $2::jsonb WHERE id=$1", params![ctx.user.id, P::json(&json!({ "quietUntil": p["prev"] }))]).await?;
            Ok("Quiet day cancelled.".to_string())
        })
}

fn resume_action() -> Action {
    Action::new("calm.resume", 1, r#"End a quiet day early and let nudges through again."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#).run(|_a, ctx| async move {
        ctx.db.query(r#"UPDATE users SET prefs = prefs || '{"quietUntil":0}'::jsonb WHERE id=$1"#, params![ctx.user.id]).await?;
        Ok(ActionResult::reply("Welcome back. Nudges are on again."))
    })
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    crate::policy::registry::register(vec![calm_set_action(), quiet_day_action(), resume_action()]);

    add_rules(vec![
        rule(js_re!(r"^calm(?: mode)?(?: (on|off))?$", "i"), |m| Some(Intent::new("calm.set", obj! { "on" => m.get(1).unwrap_or("on").to_lowercase() == "on" }))),
        rule(js_re!(r"^(?:turn (on|off) calm(?: mode)?)$", "i"), |m| Some(Intent::new("calm.set", obj! { "on" => m.str(1).to_lowercase() == "on" }))),
        rule(
            js_re!(r"^(?:i need a |give me a |have a )?quiet (?:day|night|evening)$|^pause (?:everything|nudges|notifications)(?: for (?:today|now))?$|^leave me alone (?:today|for now)$|^i(?:'m| am) not (?:ok|okay) today$", "i"),
            |_| Some(Intent::bare("calm.quiet_day")),
        ),
        rule(js_re!(r"^(?:quiet|pause(?: everything)?) for (\d{1,3}) hours?$", "i"), |m| Some(Intent::new("calm.quiet_day", obj! { "hours" => js_number(m.str(1)) }))),
        rule(js_re!(r"^(?:i'?m back|resume|unpause|end (?:the )?quiet day)$", "i"), |_| Some(Intent::bare("calm.resume"))),
    ]);
    add_examples("calm.set", &["calm mode on", "calm mode off", "calm"]);
    add_examples("calm.quiet_day", &["quiet day", "I need a quiet day", "pause everything", "quiet for 3 hours"]);
    add_examples("calm.resume", &["I'm back", "end quiet day"]);
    add_cues("calm", &["calm", "quiet day", "pause", "overwhelmed", "too much", "leave me alone", "break", "rest", "not ok", "not okay"]);
    add_capability(
        Card {
            key: "calm".into(),
            name: "Calm mode and quiet days".into(),
            cues: ["calm", "quiet day", "pause", "overwhelmed", "too many messages", "too much"].map(String::from).to_vec(),
            what: "On a hard day, say \"quiet day\" and I hold every nudge except what you set yourself. Calm mode keeps me gentle and brief, and lets anything that can wait arrive in your morning note instead.".into(),
            say: ["quiet day", "calm mode on", "pause for 3 hours", "I'm back"].map(String::from).to_vec(),
            then: "Reminders, doses and safety check-ins you set still come; nothing else does until you're ready.".into(),
            limits: None,
        },
        "Me",
    );

    /* The brief says so when a quiet day is on, so it never feels like the bot just went silent. */
    add_brief_section("calm", 1.0, |_db, user, now, _opts| async move {
        let q = number(user.pref("quietUntil"));
        if q > now.timestamp_millis() as f64 {
            let at = lx::at(from_ms(q as i64), &user.tz);
            return Ok(vec![format!("Quiet day on until {}. Say \"I'm back\" to end it early.", lx::format(&at, "ccc HH:mm"))]);
        }
        Ok(vec![])
    });
}
