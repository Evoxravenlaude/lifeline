//! Port of `lifeline-ts/src/modules/recap.ts` (64 lines of TypeScript).
//!
//! "What I did for you this week", once, in Sunday's morning brief. An assistant that works quietly is easy to forget;
//! one line a week shows the value without a ping of its own. Counts only, never health details: doses are a number,
//! never a name. Silent when there's nothing worth saying.

use crate::base::plugins::{add_brief_section, add_examples, add_rules};
use crate::prelude::*;

async fn n(db: &Db, sql: &str, args: Vec<P>) -> f64 {
    match db.one(sql, args).await {
        Ok(Some(r)) => r.str("n").map(|v| js_number(&v)).unwrap_or(0.0),
        _ => 0.0,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WeekCounts {
    pub reminders: f64,
    pub doses: f64,
    pub logs: f64,
    pub pings: f64,
}

/// The week's counts, for the person. Exported for tests.
pub async fn week_counts(db: &Db, user: &User, now: DateTime<Utc>) -> WeekCounts {
    let since = from_ms(now.timestamp_millis() - 7 * 86_400_000);
    let (reminders, doses, logs, pings) = futures::join!(
        n(db, "SELECT count(*)::text AS n FROM reminders WHERE user_id=$1 AND NOT deleted AND due_at BETWEEN $2 AND $3", params![user.id, since, now]),
        n(db, "SELECT count(*)::text AS n FROM medication_logs l JOIN medications m ON m.id=l.medication_id WHERE m.user_id=$1 AND l.status='taken' AND l.scheduled_for BETWEEN $2 AND $3", params![user.id, since, now]),
        n(db, "SELECT ((SELECT count(*) FROM measures WHERE user_id=$1 AND at BETWEEN $2 AND $3) + (SELECT count(*) FROM spend WHERE user_id=$1 AND spent_at BETWEEN $2 AND $3) + (SELECT count(*) FROM habit_checkins c JOIN habits h ON h.id=c.habit_id WHERE h.user_id=$1 AND c.day BETWEEN $2::date AND $3::date))::text AS n", params![user.id, since, now]),
        n(db, "SELECT count(*)::text AS n FROM pushes WHERE user_id=$1 AND sent_at BETWEEN $2 AND $3 AND kind <> 'digest'", params![user.id, since, now]),
    );
    WeekCounts { reminders, doses, logs, pings }
}

fn pl(n: f64) -> &'static str {
    if n == 1.0 { "" } else { "s" }
}

pub fn recap_line(c: &WeekCounts) -> Option<String> {
    let parts: Vec<String> = [
        if c.reminders != 0.0 { format!("rang {} reminder{}", js_num_str(c.reminders), pl(c.reminders)) } else { String::new() },
        if c.doses != 0.0 { format!("logged {} dose{}", js_num_str(c.doses), pl(c.doses)) } else { String::new() },
        if c.logs != 0.0 { format!("kept {} thing{} you tracked", js_num_str(c.logs), pl(c.logs)) } else { String::new() },
    ]
    .into_iter()
    .filter(|p| !p.is_empty())
    .collect();
    if parts.is_empty() {
        return None;
    }
    let said = if parts.len() == 1 { parts[0].clone() } else { format!("{} and {}", parts[..parts.len() - 1].join(", "), parts[parts.len() - 1]) };
    let pings = if c.pings != 0.0 { format!(", and only tapped you on the shoulder {} time{}", js_num_str(c.pings), pl(c.pings)) } else { String::new() };
    Some(format!("Your week with me: I {said}{pings}."))
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    add_brief_section("week_recap", 6.0, |db, user, now, _opts| async move {
        let tz = user.tz.parse::<Tz>().unwrap_or(Tz::UTC);
        if now.with_timezone(&tz).weekday().number_from_monday() != 7 {
            return Ok(vec![]);
        }
        let line = recap_line(&week_counts(&db, &user, now).await);
        Ok(line.into_iter().collect())
    });

    // Asked for, any day: the same counts, with a nudge toward a first thing when the week was empty.
    crate::policy::registry::register(vec![
        Action::new("recap.week", 1, r#"The person asks what lifeline did for them this week, or how their week went with it. Counts of reminders rung, doses logged and things tracked."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
            .run(|_args, ctx| async move {
                let line = recap_line(&week_counts(&ctx.db, &ctx.user, ctx.now).await);
                Ok(match line {
                    Some(l) => ActionResult::reply(l),
                    None => ActionResult::reply("A quiet week: nothing rang and nothing got logged. Give me one thing to hold, like \"remind me to call mum Sunday at 5\", and next week's count starts there."),
                })
            }),
    ]);
    add_rules(vec![rule(js_re!(r"^(?:what (?:did|have) you (?:do|done) for me|my week with you|weekly recap|week recap)(?: this week)?\??[.!]*$", "i"), |_| Some(Intent::bare("recap.week")))]);
    add_examples("recap.week", &["what did you do for me this week?", "weekly recap"]);
}
