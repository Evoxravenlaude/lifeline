//! Port of `lifeline-ts/src/modules/followup.ts` (247 lines of TypeScript).
//!
//! Following the conversation. People talk to an assistant the way they talk to a person:
//!   "What are my reminders?"  then  "Cancel the second one and remind me of Bunmi's birthday in 2 days"
//!   "Remind me of Evelyn's birthday on the 5th"  then  "Remind me at 6am instead"
//! Before this, "6am instead" became a new reminder called "at 6am instead", and "Cancel the second one and ..."
//! became a birthday named "Cancel the second one and remind me of bunmis birthday".
//!
//! This module gives lifeline three things: a memory of what it just listed and set (core/focus.ts), words that
//! point back at those ("the second one", "that", "instead"), and requests with two asks in one sentence, run in order.
#![allow(unused_imports)]

use crate::base::focus::{focus_of, ordinal, set_focus, FocusPatch, Thing};
use crate::base::plugins::{add_examples, add_rules};
use crate::base::scheduler::{next_cron, schedule, NewJob};
use crate::base::time::{human, parse_clock, parse_when, parse_when_or_morning};
use crate::prelude::*;
use std::collections::HashSet;

/* ---------------- tidy names ---------------- */

/// Names that end in s on their own, so "james birthday" stays James's, not Jame's.
const S_NAMES: &str = "chris louis lewis travis dennis alexis boris doris iris francis curtis otis elvis morris harris james charles thomas nicholas douglas marcus julius agnes frances lucas jonas andreas carlos moses amos silas tobias elias matthias cyrus darius atlas";

/// "remind me of bunmis birthday" → "Bunmi's birthday". Exported for tests.
pub fn clean_label(label: &str) -> String {
    let l = js_re!(r"^(?:please\s+)?(?:remind me (?:of|about)|don'?t let me forget|(?:save|add|remember|note|keep)(?: that)?|it'?s|its)\s+", "i").replace(js_trim(label), "");
    let l = js_re!(r"^(?:the|my)\s+(?=\S+\s+(?:birthday|bday|anniversary))", "i").replace(&l, "");
    // A possessive typed without its apostrophe: "bunmis birthday", "evelyns bday".
    let l = js_re!(r"\b([\p{L}]{2,})s'?\s+(birthday|bday|anniversary)\b", "iu").replace_with(&l, |m| {
        let stem = m.str(1);
        let what = m.str(2);
        let word = format!("{stem}s").to_lowercase();
        if js_re!(r"'s\s", "i").test(m.full()) {
            return m.full().to_string();
        }
        if S_NAMES.split(' ').any(|n| n == word) { format!("{stem}s's {what}") } else { format!("{stem}'s {what}") }
    });
    let l = js_re!(r"\bbday\b", "i").replace(&l, "birthday");
    cap_first(&l)
}

/* ---------------- what's coming up, in one numbered order ---------------- */

#[derive(Debug, Clone, PartialEq)]
pub struct Upcoming {
    /// "reminder" | "date"
    pub kind: String,
    pub id: i64,
    pub at: DateTime<Utc>,
    pub label: String,
    pub repeats: bool,
}

/// Reminders and saved dates (birthdays, countdowns) in the next two months, soonest first: one list, one numbering.
pub async fn upcoming(db: &Db, user: &User, now: DateTime<Utc>) -> Result<Vec<Upcoming>> {
    let rems = db.query("SELECT id, text, due_at, cron FROM reminders WHERE user_id=$1 AND NOT deleted AND NOT done ORDER BY due_at LIMIT 20", params![user.id]).await?;
    let dates = db
        .query("SELECT id, label, to_char(on_date,'YYYY-MM-DD') AS on_date, yearly FROM dates WHERE user_id=$1", params![user.id])
        .await
        .unwrap_or_default();
    let today = lx::start_of_day(&lx::at(now, &user.tz));
    let mut out: Vec<Upcoming> = rems
        .iter()
        .map(|r| Upcoming {
            kind: "reminder".into(),
            id: r.int("id"),
            at: r.time("due_at").unwrap_or_default(),
            label: r.string("text"),
            repeats: r.str("cron").is_some_and(|c| !c.is_empty()),
        })
        .collect();
    // A birthday saved as a reminder too shouldn't show twice.
    let named: HashSet<String> = out.iter().map(|u| u.label.to_lowercase()).collect();
    for d in &dates {
        let Some(mut when) = lx::from_iso_date(&d.string("on_date"), &user.tz).map(|w| lx::set_time(&w, 9, w.minute(), w.second(), 0)) else { continue };
        let yearly = d.flag("yearly");
        if yearly {
            when = lx::set_year(&when, today.year());
            if when < today {
                when = lx::plus_years(&when, 1);
            }
        }
        let label = d.string("label");
        if when < today || lx::diff_days(&when, &today) > 62.0 || named.contains(&label.to_lowercase()) {
            continue;
        }
        out.push(Upcoming { kind: "date".into(), id: d.int("id"), at: when.with_timezone(&Utc), label, repeats: yearly });
    }
    out.sort_by_key(|a| a.at);
    out.truncate(20);
    Ok(out)
}

/* ---------------- changing and dropping ---------------- */

fn clock_only() -> &'static JsRegex {
    js_re!(r"^(?:at\s+)?(\d{1,2}(?::\d{2})?\s*(?:am|pm)?|noon|midday|midnight|12\s*noon)$", "i")
}

/// The reminder a "that" or an "instead" means: the one just set or touched, else the newest made in the last two hours.
async fn last_reminder(ctx: &Ctx) -> Option<i64> {
    let f = focus_of(&ctx.user, ctx.now);
    if let Some(last) = f.as_ref().and_then(|f| f.last.as_ref()).filter(|l| l.kind == "reminder") {
        return Some(last.id);
    }
    let r = ctx
        .db
        .one(
            "SELECT id FROM reminders WHERE user_id=$1 AND NOT deleted AND created_at > $2 ORDER BY id DESC LIMIT 1",
            params![ctx.user.id, ctx.now - Duration::milliseconds(2 * 3_600_000)],
        )
        .await
        .ok()
        .flatten();
    r.and_then(|r| r.i64("id"))
}

/// The list they were shown, or, if it's been a while, the same list as it stands now.
async fn shown_list(ctx: &Ctx) -> Result<Vec<Thing>> {
    if let Some(list) = focus_of(&ctx.user, ctx.now).and_then(|f| f.list) {
        return Ok(list);
    }
    Ok(upcoming(&ctx.db, &ctx.user, ctx.now).await?.into_iter().map(|u| Thing { kind: u.kind, id: u.id }).collect())
}

fn update_action() -> Action {
    Action::new("reminder.update", 1, r#"Change when an existing reminder rings ('make it 6am', 'move the dentist one to Friday', '6am instead'). `id` or `match` (words from it) picks the reminder; with neither, the one just set. `when` is the new time in their words."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"id":{"type":"integer","minimum":-9007199254740991,"maximum":9007199254740991},"nth":{"type":"integer","minimum":1,"maximum":20},"match":{"type":"string","maxLength":80},"when":{"type":"string","minLength":1,"maxLength":80}},"required":["when"]}"#)
        .run(|args, ctx| async move {
            let a_id = lx::arg_i64(&args, "id");
            let a_nth = lx::arg_i64(&args, "nth").filter(|n| *n != 0);
            let a_match = lx::arg_str(&args, "match");
            let a_when = lx::arg_str(&args, "when").unwrap_or_default();
            // "the second one": the list they were shown, or the same list as it stands now.
            let id: Option<i64> = match a_id {
                Some(i) => Some(i),
                None => {
                    let from_list = match a_nth {
                        Some(n) => {
                            let list = shown_list(&ctx).await?;
                            usize::try_from(n - 1).ok().and_then(|i| list.get(i)).filter(|it| it.kind == "reminder").map(|it| it.id)
                        }
                        None => None,
                    };
                    match from_list {
                        Some(i) => Some(i),
                        None if a_nth.is_some() => None,
                        None => match a_match.as_deref().filter(|s| !s.is_empty()) {
                            Some(m) => ctx
                                .db
                                .one("SELECT id FROM reminders WHERE user_id=$1 AND NOT deleted AND text ILIKE $2 ORDER BY due_at LIMIT 1", params![ctx.user.id, format!("%{m}%")])
                                .await?
                                .and_then(|r| r.i64("id")),
                            None => last_reminder(&ctx).await,
                        },
                    }
                }
            };
            let row = match id.filter(|i| *i != 0) {
                Some(id) => ctx.db.one("SELECT id, text, due_at, cron, job_id FROM reminders WHERE id=$1 AND user_id=$2 AND NOT deleted", params![id, ctx.user.id]).await?,
                None => None,
            };
            let Some(row) = row else {
                return Ok(ActionResult::reply("Which reminder should I move? Say \"my reminders\", then something like \"move the second one to 6am\"."));
            };
            let when = js_re!(r"\s+instead$", "i").replace(js_trim(&a_when), "");
            let clock = clock_only().exec(&when);
            let text = row.string("text");
            let cap = cap_first(&text);
            let row_id = row.int("id");
            let row_cron = row.str("cron");
            let row_due = row.time("due_at");
            let row_job = row.i64("job_id");
            let tz = ctx.user.tz.clone();
            let due: DateTime<Utc>;
            let mut cron = row_cron.clone();
            if let Some(rc) = row_cron.as_deref().filter(|c| !c.is_empty()) {
                // A repeating one keeps its pattern; only the time of day changes.
                let hm = clock.as_ref().and_then(|c| parse_clock(c.str(1)));
                let mut f = js_re!(r"\s+").split(rc);
                let Some(hm) = hm.filter(|_| f.len() == 5) else {
                    return Ok(ActionResult::reply(format!("{cap} repeats, so tell me just the new time of day, like \"make it 7am\".")));
                };
                f[0] = hm.1.to_string();
                f[1] = hm.0.to_string();
                let c = f.join(" ");
                due = next_cron(&c, &tz, ctx.now)?;
                cron = Some(c);
            } else if let Some(clock) = &clock {
                // "6am" alone keeps the day it was on.
                let Some(hm) = parse_clock(clock.str(1)) else {
                    return Ok(ActionResult::reply(format!("I couldn't read a time in \"{a_when}\".")));
                };
                let base = lx::at(row_due.unwrap_or_default(), &tz);
                let mut local = lx::set_time(&base, hm.0, hm.1, 0, 0);
                if local.with_timezone(&Utc) <= ctx.now {
                    local = lx::plus_days(&local, 1);
                }
                due = local.with_timezone(&Utc);
            } else {
                let Some(d) = parse_when_or_morning(&when, &tz, ctx.now) else {
                    return Ok(ActionResult::reply(format!("I couldn't read a time in \"{a_when}\". Try \"tomorrow at 6am\" or \"Friday 5pm\".")));
                };
                due = d;
            }
            ctx.db.query("UPDATE reminders SET due_at=$2, cron=$3, done=false WHERE id=$1", params![row_id, due, cron.clone()]).await?;
            if let Some(job_id) = row_job.filter(|j| *j != 0) {
                ctx.db.query("UPDATE jobs SET run_at=$2, cron=$3, active=true, attempts=0 WHERE id=$1", params![job_id, due, cron.clone()]).await?;
            } else {
                let has_cron = cron.as_deref().is_some_and(|c| !c.is_empty());
                let job_id = schedule(
                    &ctx.db,
                    NewJob {
                        user_id: Some(ctx.user.id),
                        kind: "reminder".into(),
                        payload: Some(json!({ "reminderId": row_id })),
                        run_at: if has_cron { None } else { Some(due) },
                        cron: cron.clone(),
                        tz: Some(tz.clone()),
                    },
                )
                .await?;
                ctx.db.query("UPDATE reminders SET job_id=$2 WHERE id=$1", params![row_id, job_id]).await?;
            }
            set_focus(&ctx.db, &ctx.user, FocusPatch { list: None, last: Some(Thing { kind: "reminder".into(), id: row_id }) }, ctx.now).await?;
            let when_said = if cron.as_deref().is_some_and(|c| !c.is_empty()) {
                format!("repeating, next {}", human(due, &tz, ctx.now))
            } else {
                human(due, &tz, ctx.now)
            };
            Ok(ActionResult::reply(format!("Moved. {cap}, {when_said}.")).with_undo(json!({
                "id": row_id,
                "due_at": row_due.map(|d| iso(&d)),
                "cron": row_cron,
                "jobId": row_job,
            })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("UPDATE reminders SET due_at=$2, cron=$3 WHERE id=$1 AND user_id=$4", params![&p["id"], &p["due_at"], &p["cron"], ctx.user.id]).await?;
            if truthy(&p["jobId"]) {
                let run_at: P = match p["cron"].as_str().filter(|c| !c.is_empty()) {
                    Some(c) => next_cron(c, &ctx.user.tz, ctx.now)?.into(),
                    None => (&p["due_at"]).into(),
                };
                ctx.db.query("UPDATE jobs SET run_at=$2, cron=$3, active=true WHERE id=$1", vec![P::from(&p["jobId"]), run_at, P::from(&p["cron"])]).await?;
            }
            Ok("Put back where it was.".to_string())
        })
}

fn date_delete_action() -> Action {
    Action::new("date.delete", 1, r#"Forget a saved birthday, anniversary or countdown. `id`, or `match` with words from its name."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"id":{"type":"integer","minimum":-9007199254740991,"maximum":9007199254740991},"match":{"type":"string","maxLength":80}}}"#)
        .run(|args, ctx| async move {
            let row = match lx::arg_i64(&args, "id").filter(|i| *i != 0) {
                Some(id) => ctx.db.one("SELECT id, label, kind, on_date, yearly FROM dates WHERE id=$1 AND user_id=$2", params![id, ctx.user.id]).await?,
                None => {
                    let m = lx::arg_str(&args, "match").unwrap_or_default();
                    ctx.db.one("SELECT id, label, kind, on_date, yearly FROM dates WHERE user_id=$1 AND label ILIKE $2 ORDER BY id DESC LIMIT 1", params![ctx.user.id, format!("%{m}%")]).await?
                }
            };
            let Some(row) = row else {
                return Ok(ActionResult::reply("I couldn't find a date like that. Say \"my dates\" to see what's saved."));
            };
            ctx.db.query("UPDATE jobs SET active=false WHERE kind='date_alert' AND payload->>'dateId'=$1", params![row.string("id")]).await?;
            ctx.db.query("DELETE FROM dates WHERE id=$1", params![row.int("id")]).await?;
            Ok(ActionResult::reply(format!("Dropped {}.", row.string("label"))).with_undo(row.to_json()))
        })
        .undo(|p, ctx| async move {
            ctx.db
                .query(
                    "INSERT INTO dates (id, user_id, kind, label, on_date, yearly) VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT DO NOTHING",
                    params![&p["id"], ctx.user.id, &p["kind"], &p["label"], &p["on_date"], &p["yearly"]],
                )
                .await?;
            ctx.db
                .query("UPDATE jobs SET active=true WHERE kind='date_alert' AND payload->>'dateId'=$1 AND run_at > now()", params![lx::js_string(&p["id"])])
                .await?;
            Ok("Back on the list.".to_string())
        })
}

/* ---------------- words that point back ---------------- */

macro_rules! ord {
    () => {
        r"(first|second|third|fourth|fifth|sixth|seventh|last|final|top|bottom|1st|2nd|3rd|4th|5th|6th|7th|#?\d{1,2}|number\s+\d{1,2})"
    };
}
macro_rules! drop_words {
    () => {
        r"(?:cancel|delete|remove|drop|scrap|clear|forget|bin|kill)"
    };
}
macro_rules! lead {
    () => {
        r"(?:(?:no|nah|actually|sorry|wait|oh|oops|hmm|ok|okay)[,.!]?\s+)?(?:please\s+)?"
    };
}

fn drop_for(t: &Thing) -> Intent {
    if t.kind == "date" {
        Intent::new("date.delete", obj! { "id" => t.id })
    } else {
        Intent::new("reminder.delete", obj! { "id" => t.id })
    }
}

/// A message that points at something said before. None when it doesn't. Needs the person (what was just listed or
/// set), so it runs in the handler before the plain rules. Exported for tests.
pub async fn resolve_reference(ctx: &Ctx, text: &str) -> Result<Option<Intent>> {
    let t = js_re!(r"[.!?]+$").replace(js_trim(text), "");
    let nth = |word: String| async move {
        // The list they were shown, or, if it's been a while, the same list as it stands now.
        let list = shown_list(ctx).await?;
        let n = ordinal(&word, list.len());
        Ok::<Option<Thing>, anyhow::Error>(match n {
            Some(n) if n != 0 && n <= list.len() => list.get(n - 1).cloned(),
            _ => None,
        })
    };

    // "cancel the second one", "delete number 3"
    let re = js_re!(concat!("^", lead!(), drop_words!(), r"\s+(?:the\s+)?", ord!(), r"(?:\s+(?:one|reminder|item|date|birthday))?(?:\s+please)?$"), "i");
    if let Some(m) = re.exec(&t) {
        let it = nth(m.str(1).to_string()).await?;
        return Ok(it.map(|it| drop_for(&it)));
    }

    // "cancel that", "delete it"
    let re = js_re!(concat!("^", lead!(), drop_words!(), r"\s+(?:that|it|this)(?:\s+(?:one|reminder))?(?:\s+please)?$"), "i");
    if re.exec(&t).is_some() {
        let f = focus_of(&ctx.user, ctx.now);
        if let Some(last) = f.as_ref().and_then(|f| f.last.as_ref()) {
            return Ok(Some(drop_for(last)));
        }
        let id = last_reminder(ctx).await;
        return Ok(id.filter(|i| *i != 0).map(|id| Intent::new("reminder.delete", obj! { "id" => id })));
    }

    // "move the second one to 7am", "change number 2 to Friday"
    let re = js_re!(concat!("^", lead!(), r"(?:move|change|push|shift|set|make|reschedule)\s+(?:the\s+)?", ord!(), r"(?:\s+(?:one|reminder))?\s+(?:to|for|at)\s+(.+)$"), "i");
    if let Some(m) = re.exec(&t) {
        let it = nth(m.str(1).to_string()).await?;
        return Ok(match it {
            Some(it) if it.kind == "reminder" => Some(Intent::new("reminder.update", obj! { "id" => it.id, "when" => m.s(2) })),
            _ => None,
        });
    }

    // "remind me at 6am instead", "6am instead", "no, make it 7"
    let m = js_re!(concat!("^", lead!(), r"(?:(?:remind me|ring me|ping me|do it|make it|have it)\s+)?(?:at|on|by|for)?\s*(.+?)\s+instead$"), "i")
        .exec(&t)
        .or_else(|| js_re!(concat!("^", lead!(), r"(?:make|change|move|push|shift|set|reschedule)\s+(?:it|that|this|the time|the reminder)\s+(?:to\s+|for\s+|at\s+)?(.+?)(?:\s+instead)?$"), "i").exec(&t));
    if let Some(m) = m {
        let when = js_trim(m.str(1)).to_string();
        if !clock_only().test(&when) && parse_when(&when, &ctx.user.tz, ctx.now).is_none() {
            return Ok(None);
        }
        let id = last_reminder(ctx).await;
        return Ok(id.filter(|i| *i != 0).map(|id| Intent::new("reminder.update", obj! { "id" => id, "when" => when })));
    }
    Ok(None)
}

/* ---------------- two asks in one sentence ---------------- */

macro_rules! next_ask {
    () => {
        r"(?:remind me\b|ping me\b|(?:cancel|delete|remove|drop|scrap)\s+(?:the|that|it|this|my|number)\b|(?:move|change|make|push|reschedule)\s+(?:it|that|the)\b|set (?:a|an|another) (?:reminder|alarm|timer)\b|add\b.{1,60}\bto (?:my |the )?[\w ]{1,20}list\b|what(?:'s| is| are)\b|show (?:me )?my\b)"
    };
}

/// "Cancel the second one and remind me of Bunmi's birthday in 2 days" → the two asks. None for a single ask.
pub fn split_asks(text: &str) -> Option<Vec<String>> {
    let split = js_re!(concat!(r"\s*(?:[,;]\s*)?\b(?:and then|then|and also|also|and|plus)\s+(?=", next_ask!(), ")"), "i");
    let parts: Vec<String> = split.split(text).iter().map(|p| js_trim(p).to_string()).filter(|p| !p.is_empty()).collect();
    if parts.len() > 1 && parts.len() <= 3 { Some(parts) } else { None }
}

/* ---------------- words ---------------- */

/// Words that say a time ("6am", "Friday", "tomorrow at 5"), so "use tea instead" or "make it spicy" stay out.
fn timey() -> &'static JsRegex {
    js_re!(r"\d|\b(?:noon|midday|midnight|morning|afternoon|evening|tonight|tomorrow|today|next|week|weekend|month|mon|tue|wed|thu|fri|sat|sun)[a-z]*\b", "i")
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    crate::policy::registry::register(vec![update_action(), date_delete_action()]);

    add_rules(vec![
        // Every way of asking for the list: "what are the reminders I've given you", "what have I asked you to remind me".
        rule(
            js_re!(r"^(?:what|which)\s+(?:are\s+)?(?:the\s+|my\s+|all\s+(?:of\s+)?(?:the\s+|my\s+)?)?reminders(?:\s+(?:do i have|have i (?:got|given|set|asked for)(?: you)?|i'?ve (?:given|set|asked for|got)(?: you)?|you have(?: for me)?|are (?:set|there|coming up|on)|(?:are )?left|for (?:today|this week|me)))?\??$|^(?:show|list|tell me|give me|read)\s+(?:me\s+)?(?:all\s+)?(?:of\s+)?(?:my|the)\s+reminders\??$|^(?:any|do i have any|got any)\s+reminders\??$|^what (?:have i asked|did i ask|have i told|did i tell) you to remind me(?: of| about)?\??$|^what(?:'s| is) (?:coming up|on my list|left on my list)\??$", "i"),
            |_| Some(Intent::bare("reminder.list")),
        ),
        // "remind me of Bunmi's birthday in 2 days": a birthday to keep every year, not a one-off note.
        rule(js_re!(r"^(?:please\s+)?remind me (?:of|about)\s+(.+?(?:birthday|bday|anniversary))\s+(?:is\s+)?(?:on\s+)?(.+)$", "i"), |m| {
            Some(Intent::new("date.add", obj! { "label" => clean_label(m.str(1)), "on" => m.s(2) }))
        }),
    ]);

    // The same words without the conversation (the model path, other channels): resolved when the action runs.
    add_rules(vec![
        rule(
            js_re!(concat!("^", lead!(), r"(?:move|change|push|shift|set|make|reschedule)\s+(?:the\s+)?", ord!(), r"(?:\s+(?:one|reminder))?\s+(?:to|for|at)\s+(.+)$"), "i"),
            |m| {
                let n = ordinal(m.str(1), 20)?;
                if n != 0 && n < 20 { Some(Intent::new("reminder.update", obj! { "nth" => n, "when" => m.s(2) })) } else { None }
            },
        ),
        rule(
            js_re!(
                concat!(
                    "^",
                    lead!(),
                    r"(?:(?:remind me|ring me|ping me|do it|make it|have it)\s+)?(?:at|on|by|for)?\s*(.+?)\s+instead$|^",
                    lead!(),
                    r"(?:make|change|move|push|shift|reschedule)\s+(?:it|that|this|the time|the reminder)\s+(?:to\s+|for\s+|at\s+)?(.+?)(?:\s+instead)?$"
                ),
                "i"
            ),
            |m| {
                let when = js_trim(m.get(1).or(m.get(2)).unwrap_or("")).to_string();
                if timey().test(&when) { Some(Intent::new("reminder.update", obj! { "when" => when })) } else { None }
            },
        ),
        rule(js_re!(r"^(?:please\s+)?(?:forget|delete|remove|drop|cancel)\s+(.+?(?:'s|s')?\s+(?:birthday|bday|anniversary))$", "i"), |m| {
            let name = js_trim(&js_re!(r"^(?:the|my)\s+", "i").replace(m.str(1), "")).to_string();
            Some(Intent::new("date.delete", obj! { "match" => name }))
        }),
    ]);
    add_examples("reminder.update", &["make it 6am instead", "move the second one to Friday at 5"]);
    add_examples("date.delete", &["forget Ada's birthday"]);
}

/// Small stand-ins for the luxon and Intl calls the everyday modules make (zones, calendar arithmetic, `toFormat`,
/// `toLocaleString`), plus argument readers. Shared by the modules-A files.
pub(crate) mod lx {
    use crate::prelude::*;
    use chrono::offset::LocalResult;
    use chrono::{NaiveDateTime, Weekday};

    pub fn zone(tz: &str) -> Tz {
        tz.parse().unwrap_or(Tz::UTC)
    }
    /// `DateTime.fromJSDate(d).setZone(tz)`
    pub fn at(d: DateTime<Utc>, tz: &str) -> DateTime<Tz> {
        d.with_timezone(&zone(tz))
    }
    /// A wall-clock time in a zone, the way luxon resolves it: in a gap it moves forward by the gap, in an overlap
    /// it takes the earlier offset.
    pub fn local(tz: Tz, n: NaiveDateTime) -> DateTime<Tz> {
        match tz.from_local_datetime(&n) {
            LocalResult::Single(d) => d,
            LocalResult::Ambiguous(a, _) => a,
            LocalResult::None => {
                let before = tz.offset_from_utc_datetime(&(n - Duration::hours(3)));
                let off = chrono::Offset::fix(&before);
                let utc = n - Duration::seconds(off.local_minus_utc() as i64);
                Utc.from_utc_datetime(&utc).with_timezone(&tz)
            }
        }
    }
    /// `DateTime.fromISO("YYYY-MM-DD", { zone })`: midnight there.
    pub fn from_iso_date(s: &str, tz: &str) -> Option<DateTime<Tz>> {
        let d = NaiveDate::parse_from_str(s, "%Y-%m-%d").ok()?;
        Some(local(zone(tz), d.and_hms_opt(0, 0, 0)?))
    }
    pub fn start_of_day(d: &DateTime<Tz>) -> DateTime<Tz> {
        local(d.timezone(), d.date_naive().and_hms_opt(0, 0, 0).unwrap_or_default())
    }
    pub fn start_of_month(d: &DateTime<Tz>) -> DateTime<Tz> {
        let n = NaiveDate::from_ymd_opt(d.year(), d.month(), 1).and_then(|x| x.and_hms_opt(0, 0, 0)).unwrap_or_default();
        local(d.timezone(), n)
    }
    /// `.set({ hour, minute, second, millisecond })`
    pub fn set_time(d: &DateTime<Tz>, h: u32, m: u32, s: u32, ms: u32) -> DateTime<Tz> {
        let n = d.date_naive().and_hms_milli_opt(h, m, s, ms).unwrap_or_else(|| d.naive_local());
        local(d.timezone(), n)
    }
    /// A date that may overflow its month, normalised forward the way `Date.UTC` does (Feb 29 in 2027 is Mar 1).
    fn ymd_overflow(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, 1).map(|f| f + Duration::days(day as i64 - 1)).unwrap_or_default()
    }
    /// `.set({ year })` (no clamping: Feb 29 rolls into March).
    pub fn set_year(d: &DateTime<Tz>, y: i32) -> DateTime<Tz> {
        let n = ymd_overflow(y, d.month(), d.day()).and_time(d.time());
        local(d.timezone(), n)
    }
    /// `.set({ day })`
    pub fn set_day(d: &DateTime<Tz>, day: u32) -> DateTime<Tz> {
        let n = ymd_overflow(d.year(), d.month(), day).and_time(d.time());
        local(d.timezone(), n)
    }
    pub fn plus_days(d: &DateTime<Tz>, n: i64) -> DateTime<Tz> {
        local(d.timezone(), d.naive_local() + Duration::days(n))
    }
    /// `.plus({ months })`: the day is clamped to the end of the month.
    pub fn plus_months(d: &DateTime<Tz>, n: i32) -> DateTime<Tz> {
        let total = d.year() * 12 + d.month0() as i32 + n;
        let (y, m) = (total.div_euclid(12), total.rem_euclid(12) as u32 + 1);
        let day = d.day().min(days_in_month(y, m));
        let nd = NaiveDate::from_ymd_opt(y, m, day).unwrap_or_default().and_time(d.time());
        local(d.timezone(), nd)
    }
    pub fn plus_years(d: &DateTime<Tz>, n: i32) -> DateTime<Tz> {
        plus_months(d, n * 12)
    }
    pub fn days_in_month(y: i32, m: u32) -> u32 {
        let next = if m == 12 { NaiveDate::from_ymd_opt(y + 1, 1, 1) } else { NaiveDate::from_ymd_opt(y, m + 1, 1) };
        next.map(|n| (n - Duration::days(1)).day()).unwrap_or(28)
    }
    /// `a.diff(b, "days").days`
    pub fn diff_days(a: &DateTime<Tz>, b: &DateTime<Tz>) -> f64 {
        (a.timestamp_millis() - b.timestamp_millis()) as f64 / 86_400_000.0
    }
    /// `.offset`: minutes east of UTC.
    pub fn offset_minutes(d: &DateTime<Tz>) -> i32 {
        chrono::Offset::fix(d.offset()).local_minus_utc() / 60
    }
    pub fn iso_date<D: Datelike>(d: &D) -> String {
        format!("{:04}-{:02}-{:02}", d.year(), d.month(), d.day())
    }
    const WD_SHORT: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    const WD_LONG: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
    const MON_SHORT: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    const MON_LONG: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    pub fn weekday_long(w: Weekday) -> &'static str {
        WD_LONG[w.num_days_from_monday() as usize]
    }
    /// luxon `toFormat` (en-US) for the tokens these modules use: d, dd, L, LL, LLL, LLLL, ccc, cccc, H, HH, m, mm,
    /// yyyy. Anything else is copied as is.
    pub fn format<D: Datelike + Timelike>(d: &D, pat: &str) -> String {
        let chars: Vec<char> = pat.chars().collect();
        let mut out = String::new();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            let mut j = i;
            while j < chars.len() && chars[j] == c {
                j += 1;
            }
            let tok: String = chars[i..j].iter().collect();
            let wd = d.weekday().num_days_from_monday() as usize;
            let mo = d.month0() as usize;
            match tok.as_str() {
                "d" => out.push_str(&d.day().to_string()),
                "dd" => out.push_str(&format!("{:02}", d.day())),
                "L" => out.push_str(&d.month().to_string()),
                "LL" => out.push_str(&format!("{:02}", d.month())),
                "LLL" => out.push_str(MON_SHORT[mo]),
                "LLLL" => out.push_str(MON_LONG[mo]),
                "ccc" => out.push_str(WD_SHORT[wd]),
                "cccc" => out.push_str(WD_LONG[wd]),
                "H" => out.push_str(&d.hour().to_string()),
                "HH" => out.push_str(&format!("{:02}", d.hour())),
                "m" => out.push_str(&d.minute().to_string()),
                "mm" => out.push_str(&format!("{:02}", d.minute())),
                "yyyy" => out.push_str(&format!("{:04}", d.year())),
                _ => out.push_str(&tok),
            }
            i = j;
        }
        out
    }

    /// `v.toLocaleString("en-US", { maximumFractionDigits })`: rounds the shortest decimal form half away from
    /// zero, groups thousands with commas, drops trailing zeros. A negative that rounds to zero stays "-0".
    pub fn locale(v: f64, max_frac: usize) -> String {
        if v.is_nan() {
            return "NaN".into();
        }
        if v.is_infinite() {
            return if v > 0.0 { "∞".into() } else { "-∞".into() };
        }
        let neg = v.is_sign_negative();
        let s = format!("{}", v.abs());
        let (int_part, frac_part) = s.split_once('.').unwrap_or((&s, ""));
        let mut digits: Vec<u8> = int_part.bytes().map(|b| b - b'0').collect();
        let keep = frac_part.len().min(max_frac);
        digits.extend(frac_part.bytes().take(keep).map(|b| b - b'0'));
        if frac_part.len() > keep && frac_part.as_bytes()[keep] >= b'5' {
            let mut i = digits.len();
            loop {
                if i == 0 {
                    digits.insert(0, 1);
                    break;
                }
                i -= 1;
                if digits[i] == 9 {
                    digits[i] = 0;
                } else {
                    digits[i] += 1;
                    break;
                }
            }
        }
        let int_len = digits.len() - keep;
        let int_digits: String = digits[..int_len].iter().map(|d| (d + b'0') as char).collect();
        let mut frac: String = digits[int_len..].iter().map(|d| (d + b'0') as char).collect();
        while frac.ends_with('0') {
            frac.pop();
        }
        let mut grouped = String::new();
        for (i, ch) in int_digits.chars().enumerate() {
            if i > 0 && (int_digits.len() - i).is_multiple_of(3) {
                grouped.push(',');
            }
            grouped.push(ch);
        }
        let body = if frac.is_empty() { grouped } else { format!("{grouped}.{frac}") };
        if neg { format!("-{body}") } else { body }
    }

    /// `args.k` as a string (None when absent or not a string).
    pub fn arg_str(args: &Value, k: &str) -> Option<String> {
        args.get(k).and_then(Value::as_str).map(str::to_string)
    }
    /// `args.k` as a string, only when truthy (non-empty).
    pub fn arg_text(args: &Value, k: &str) -> Option<String> {
        arg_str(args, k).filter(|s| !s.is_empty())
    }
    pub fn arg_i64(args: &Value, k: &str) -> Option<i64> {
        args.get(k).and_then(Value::as_f64).map(|f| f as i64)
    }
    pub fn arg_f64(args: &Value, k: &str) -> Option<f64> {
        args.get(k).and_then(Value::as_f64)
    }
    pub fn arg_bool(args: &Value, k: &str) -> Option<bool> {
        args.get(k).and_then(Value::as_bool)
    }
    pub fn arg_strings(args: &Value, k: &str) -> Option<Vec<String>> {
        args.get(k).and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
    }
    /// `String(v)` for a JSON value.
    pub fn js_string(v: &Value) -> String {
        match v {
            Value::Null => "null".into(),
            Value::String(s) => s.clone(),
            Value::Number(n) => n.as_f64().map(js_num_str).unwrap_or_else(|| n.to_string()),
            Value::Bool(b) => b.to_string(),
            Value::Array(a) => a.iter().map(|x| if x.is_null() { String::new() } else { js_string(x) }).collect::<Vec<_>>().join(","),
            Value::Object(_) => "[object Object]".into(),
        }
    }
}
