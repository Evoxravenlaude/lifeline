//! Port of `lifeline-ts/src/modules/features/wellbeing/privacy.ts` (54 lines of TypeScript).
//!
//! "Delete my ...": every sensitive record in this area can be wiped by the person it belongs to.
//! Mood entries live in measures and are deleted with the core's "delete my mood data".

use super::shared::{rx, set_wb, stop_jobs};
use crate::base::plugins::{add_examples, add_rules};
use crate::prelude::*;

fn words(k: &str) -> &'static str {
    match k {
        "symptoms" => "your symptom log",
        "good" => "every good thing you've saved",
        "quit" => "your quit and no-contact counters",
        "remembrance" => "your remembrance dates",
        "people" => "your keep-in-touch list",
        "checkups" => "your checkup reminders",
        "capsules" => "your sealed time capsules, unread",
        "care" => "your caregiver reminders (texts stop too)",
        "buddies" => "your buddy pairings",
        _ => "undefined",
    }
}

fn done(k: &str) -> &'static str {
    match k {
        "symptoms" => "Your symptom log is gone.",
        "good" => "Your good things are gone, and the evening prompt is off.",
        "quit" => "Your counters are gone.",
        "remembrance" => "Your remembrance dates are gone, and nothing will be sent.",
        "people" => "Your keep-in-touch list is gone.",
        "checkups" => "Your checkup reminders are gone.",
        "capsules" => "Your time capsules are gone, unread.",
        "care" => "Your caregiver reminders are gone and the texts have stopped.",
        "buddies" => "Your buddy pairings have ended.",
        _ => "undefined",
    }
}

/// Top-level side effects of the TypeScript module, in source order.
pub fn register() {
    let forget = Action::new("wellbeing.forget", 2, r#"Delete one kind of private wellbeing record for good: symptoms, good (good things), quit (counters), remembrance, people (keep in touch), checkups, capsules, care (caregiver reminders), buddies."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"what":{"type":"string","enum":["symptoms","good","quit","remembrance","people","checkups","capsules","care","buddies"]}},"required":["what"]}"#)
        .echo(|a, _ctx| format!("This deletes {}. It can't be undone.", words(a["what"].as_str().unwrap_or(""))))
        .run(|args, mut ctx| async move {
            let u = ctx.user.id;
            let db = ctx.db.clone();
            let what = args["what"].as_str().unwrap_or("").to_string();
            match what.as_str() {
                "symptoms" => {
                    db.query(r"DELETE FROM well_symptoms WHERE user_id=$1", params![u]).await?;
                }
                "good" => {
                    db.query(r"DELETE FROM well_good WHERE user_id=$1", params![u]).await?;
                    stop_jobs(&db, u, "well_good").await?;
                    set_wb(&db, &mut ctx.user, obj! { "good" => Value::Null }).await?;
                }
                "quit" => {
                    db.query(r"DELETE FROM well_quits WHERE user_id=$1", params![u]).await?;
                    stop_jobs(&db, u, "well_quit").await?;
                }
                "remembrance" => {
                    db.query(r"DELETE FROM well_remembrance WHERE user_id=$1", params![u]).await?;
                    stop_jobs(&db, u, "well_remember").await?;
                }
                "people" => {
                    db.query(r"DELETE FROM well_people WHERE user_id=$1", params![u]).await?;
                    stop_jobs(&db, u, "well_touch").await?;
                }
                "checkups" => {
                    db.query(r"DELETE FROM well_checkups WHERE user_id=$1", params![u]).await?;
                }
                "capsules" => {
                    db.query(r"DELETE FROM well_capsules WHERE user_id=$1", params![u]).await?;
                    stop_jobs(&db, u, "well_capsule").await?;
                }
                "care" => {
                    db.query(r"UPDATE jobs SET active=false WHERE kind IN ('well_care_dose','well_care_check') AND user_id=$1", params![u]).await?;
                    db.query(r"DELETE FROM well_care_logs WHERE care_id IN (SELECT id FROM well_care WHERE user_id=$1)", params![u]).await?;
                    db.query(r"DELETE FROM well_care WHERE user_id=$1", params![u]).await?;
                }
                "buddies" => {
                    db.query(r"UPDATE well_buddies SET status='ended', ended_at=now() WHERE (from_user=$1 OR to_user=$1) AND status IN ('asked','active')", params![u]).await?;
                }
                _ => {}
            }
            Ok(ActionResult::reply(format!("Deleted. {}", done(&what))))
        });
    crate::policy::registry::register(vec![forget]);

    add_rules(vec![rule(
        rx(r"(?:delete|erase|clear|wipe|forget)\s+(?:all\s+)?(?:of\s+)?my\s+(symptoms?(?: log)?|good things|(?:quit |no[- ]contact )?counters?|remembrance(?: dates| days)?|keep[- ]in[- ]touch(?: list)?|people list|check ?-?ups?(?: reminders)?|time capsules?|capsules|sealed letters|caregiver reminders|buddies|buddy pairings)"),
        |m| {
            let map: [(&'static crate::js::JsRegex, &str); 9] = [
                (js_re!(r"symptoms?(?: log)?"), "symptoms"),
                (js_re!(r"good things"), "good"),
                (js_re!(r"(?:quit |no[- ]contact )?counters?"), "quit"),
                (js_re!(r"remembrance(?: dates| days)?"), "remembrance"),
                (js_re!(r"keep[- ]in[- ]touch(?: list)?|people list"), "people"),
                (js_re!(r"check ?-?ups?(?: reminders)?"), "checkups"),
                (js_re!(r"time capsules?|capsules|sealed letters"), "capsules"),
                (js_re!(r"caregiver reminders|reminders for (?:mum|mom|dad|others)"), "care"),
                (js_re!(r"buddies|buddy pairings"), "buddies"),
            ];
            let w = m.str(1).to_lowercase();
            let what = map.iter().find(|(re, _)| re.test(&w))?.1;
            Some(Intent::new("wellbeing.forget", obj! { "what" => what }))
        },
    )]);
    add_examples("wellbeing.forget", &["delete my symptom log", "delete my good things", "delete my quit counters", "erase my remembrance dates", "delete my time capsules"]);
}
