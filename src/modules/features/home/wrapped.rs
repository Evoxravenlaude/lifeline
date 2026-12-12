//! Port of `lifeline-ts/src/modules/features/home/wrapped.ts` (188 lines of TypeScript).
//!
//! Year Wrapped: a calm year in numbers, from what people already keep here. In December (once, through
//! push, so quiet hours and calm mode apply) and on request. Five to seven short cards. Never health,
//! cycle, mood or anything sensitive; sleep and steps only as a gentle average and total.
//! "compare my year with the circle" is opt in, uses only people who opted in too, needs at least three
//! of them, and compares counts only (trips, places, longest habit streak, reminders done), never names or money.

use super::util::{and_list, home_prefs, local, locale_num, ping_once, plural, resolve, set_home, zone, PingOpts};
use crate::base::money::money;
use crate::base::plugins::{self, Card};
use crate::base::scheduler;
use crate::prelude::*;
use chrono::{NaiveDate, Timelike};

#[derive(Debug, Clone, PartialEq)]
pub struct Spend {
    pub currency: String,
    pub total: f64,
    pub top: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Streak {
    pub days: f64,
    pub habit: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct YearStats {
    pub year: i32,
    pub messages: f64,
    pub busiest_month: Option<String>,
    pub reminders_done: f64,
    pub list_done: f64,
    pub spend: Vec<Spend>,
    pub sleep_avg: Option<f64>,
    pub steps: Option<f64>,
    pub checkins: f64,
    pub streak: Option<Streak>,
    pub trips: f64,
    pub places: Vec<String>,
    pub refills: f64,
    pub jobs_done: f64,
}

/// Days in a row, the longest run in a sorted list of ISO days.
fn longest_run(days: &[String]) -> f64 {
    let mut uniq: Vec<&String> = Vec::new();
    for d in days {
        if !uniq.contains(&d) {
            uniq.push(d);
        }
    }
    uniq.sort();
    let (mut best, mut cur) = (0.0f64, 0.0f64);
    // None: no previous day yet; Some(None): the previous one didn't parse (luxon's invalid DateTime).
    let mut prev: Option<Option<NaiveDate>> = None;
    for d in uniq {
        let x = NaiveDate::parse_from_str(d, "%Y-%m-%d").ok();
        let next = matches!((prev, x), (Some(Some(p)), Some(x)) if (x - p).num_days() == 1);
        cur = if next { cur + 1.0 } else { 1.0 };
        best = best.max(cur);
        prev = Some(x);
    }
    best
}

/// Midnight on 1 January of `year` on the person's clock.
fn new_year(year: i32, tz: &str) -> DateTime<Utc> {
    let naive = NaiveDate::from_ymd_opt(year, 1, 1).unwrap_or_default().and_hms_opt(0, 0, 0).unwrap_or_default();
    resolve(zone(tz), naive).with_timezone(&Utc)
}

/// `str.replace(/\b\p{Ll}/gu, (c) => c.toUpperCase())`.
fn title_words(s: &str) -> String {
    js_re!(r"\b\p{Ll}", "gu").replace_with(s, |c| c.full().to_uppercase())
}

pub async fn year_stats(db: &Db, user: &User, year: i32) -> Result<YearStats> {
    let from = new_year(year, &user.tz);
    let to = new_year(year + 1, &user.tz);
    let n = |sql: &'static str| async move {
        let row = db.one(sql, params![user.id, from, to]).await?;
        anyhow::Ok(match row {
            Some(r) if !r.is_null("n") => js_number(&r.string("n")),
            _ => 0.0,
        })
    };
    let busiest = db
        .one(
            "SELECT to_char(created_at AT TIME ZONE $4, 'FMMonth') AS m FROM messages WHERE user_id=$1 AND role='user' AND created_at >= $2 AND created_at < $3 GROUP BY 1 ORDER BY count(*) DESC LIMIT 1",
            params![user.id, from, to, user.tz.clone()],
        )
        .await?;
    let spend = db
        .query(
            "SELECT currency, SUM(amount)::text AS total, (SELECT category FROM spend s2 WHERE s2.user_id=$1 AND s2.spent_at >= $2 AND s2.spent_at < $3 AND s2.currency=s.currency GROUP BY category ORDER BY SUM(amount) DESC LIMIT 1) AS top
       FROM spend s WHERE user_id=$1 AND spent_at >= $2 AND spent_at < $3 GROUP BY currency ORDER BY SUM(amount) DESC",
            params![user.id, from, to],
        )
        .await?;
    let sleep = db.one("SELECT AVG(value)::text AS a FROM measures WHERE user_id=$1 AND name='sleep' AND at >= $2 AND at < $3", params![user.id, from, to]).await?;
    let steps = db.one("SELECT SUM(value)::text AS s FROM measures WHERE user_id=$1 AND name='steps' AND at >= $2 AND at < $3", params![user.id, from, to]).await?;
    let checks: Vec<(String, String)> = db
        .query(
            "SELECT h.name, to_char(c.day, 'YYYY-MM-DD') AS day FROM habit_checkins c JOIN habits h ON h.id=c.habit_id WHERE h.user_id=$1 AND c.day >= $2::date AND c.day < $3::date",
            params![user.id, from, to],
        )
        .await?
        .iter()
        .map(|r| (r.string("name"), r.string("day")))
        .collect();
    let mut streak: Option<Streak> = None;
    let mut names: Vec<&String> = Vec::new();
    for (name, _) in &checks {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    for name in names {
        let days: Vec<String> = checks.iter().filter(|(n, _)| n == name).map(|(_, d)| d.clone()).collect();
        let run = longest_run(&days);
        if streak.as_ref().is_none_or(|s| run > s.days) {
            streak = Some(Streak { days: run, habit: name.clone() });
        }
    }
    let trips: Vec<String> = db
        .query(
            "SELECT destination FROM trips WHERE user_id=$1 AND status<>'cancelled' AND starts_on >= $2::date AND starts_on < $3::date AND starts_on <= current_date",
            params![user.id, from, to],
        )
        .await?
        .iter()
        .map(|r| r.string("destination"))
        .collect();
    // A Map keyed by the lower-case name: first appearance keeps its place, the last spelling wins.
    let mut places: Vec<(String, String)> = Vec::new();
    for t in &trips {
        let k = js_trim(t).to_lowercase();
        let v = title_words(js_trim(t));
        match places.iter_mut().find(|(pk, _)| *pk == k) {
            Some(p) => p.1 = v,
            None => places.push((k, v)),
        }
    }
    let messages = n("SELECT count(*)::text AS n FROM messages WHERE user_id=$1 AND role='user' AND created_at >= $2 AND created_at < $3").await?;
    let busiest_month = busiest.and_then(|r| r.str("m"));
    let reminders_done = n("SELECT count(*)::text AS n FROM reminders WHERE user_id=$1 AND done AND due_at >= $2 AND due_at < $3").await?;
    let list_done = n("SELECT count(*)::text AS n FROM todos WHERE user_id=$1 AND done AND created_at >= $2 AND created_at < $3").await?;
    let spend: Vec<Spend> = spend.iter().map(|r| Spend { currency: r.string("currency"), total: js_number(&r.string("total")), top: r.str("top") }).collect();
    let sleep_avg = sleep.and_then(|r| r.str("a")).filter(|a| !a.is_empty()).map(|a| js_round(js_number(&a) * 10.0) / 10.0);
    let steps = steps.and_then(|r| r.str("s")).filter(|s| !s.is_empty()).map(|s| js_round(js_number(&s)));
    let refills = n("SELECT count(*)::text AS n FROM home_refills WHERE user_id=$1 AND kind IN ('gas','power','fuel','water') AND at >= $2 AND at < $3").await?;
    let jobs_done = n("SELECT count(*)::text AS n FROM home_job_log WHERE user_id=$1 AND done_at >= $2 AND done_at < $3").await?;
    Ok(YearStats {
        year,
        messages,
        busiest_month,
        reminders_done,
        list_done,
        spend,
        sleep_avg,
        steps,
        checkins: checks.len() as f64,
        streak,
        trips: trips.len() as f64,
        places: places.into_iter().map(|p| p.1).collect(),
        refills,
        jobs_done,
    })
}

fn big_num(n: f64) -> String {
    if n >= 1_000_000.0 {
        format!("{} million", js_num_str(js_round(n / 100_000.0) / 10.0))
    } else {
        locale_num(n)
    }
}

/// `x` as a JavaScript condition (0 and NaN are false).
fn t(x: f64) -> bool {
    x != 0.0 && !x.is_nan()
}

fn t_opt(x: Option<f64>) -> bool {
    x.is_some_and(t)
}

/// The cards, each a short label and one line. Only the ones with something in them.
pub fn cards(s: &YearStats) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let joined = |parts: Vec<String>| and_list(&parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>()) + ".";
    if t(s.messages) {
        let busiest = s.busiest_month.as_ref().filter(|m| !m.is_empty()).map(|m| format!(", most of them in {m}")).unwrap_or_default();
        out.push(("You and me".into(), format!("{}{busiest}.", plural(s.messages, "message"))));
    }
    if t(s.reminders_done) || t(s.list_done) {
        out.push((
            "Things done".into(),
            joined(vec![
                if t(s.reminders_done) { plural(s.reminders_done, "reminder") + " done" } else { String::new() },
                if t(s.list_done) { format!("{} ticked off", plural(s.list_done, "list item")) } else { String::new() },
            ]),
        ));
    }
    if !s.spend.is_empty() {
        let parts: Vec<String> = s
            .spend
            .iter()
            .take(2)
            .map(|x| {
                let top = x.top.as_ref().filter(|t| !t.is_empty() && t.as_str() != "other").map(|t| format!(", mostly on {t}")).unwrap_or_default();
                format!("{} spent{top}", money(js_round(x.total), &x.currency))
            })
            .collect();
        out.push(("Money".into(), format!("{}.", and_list(&parts))));
    }
    if t_opt(s.sleep_avg) || t_opt(s.steps) {
        out.push((
            "Rest and steps".into(),
            joined(vec![
                s.sleep_avg.filter(|x| t(*x)).map(|x| format!("{} hours of sleep a night on average", js_num_str(x))).unwrap_or_default(),
                s.steps.filter(|x| t(*x)).map(|x| format!("{} steps", big_num(x))).unwrap_or_default(),
            ]),
        ));
    }
    if t(s.checkins) {
        let run = match &s.streak {
            Some(st) if st.days > 1.0 => format!(
                "; your longest run was {} days{}",
                js_num_str(st.days),
                if js_re!(r"\b(?:no|not|quit|stop|sober|drink|drinking|alcohol|smok|vap|bet|gambl|porn|weed|drug|meds?|pill|therapy|insulin|fast|diet|purg|binge|cut|self)", "i").test(&st.habit) {
                    String::new()
                } else {
                    format!(" of {}", st.habit)
                }
            ),
            _ => String::new(),
        };
        out.push(("Habits".into(), format!("{}{run}.", plural(s.checkins, "check-in"))));
    }
    if t(s.trips) {
        let to = if s.places.is_empty() {
            String::new()
        } else {
            let more = if s.places.len() > 4 { format!(" and {} more", s.places.len() - 4) } else { String::new() };
            format!(" to {}{more}", and_list(&s.places[..s.places.len().min(4)]))
        };
        out.push(("Out in the world".into(), format!("{}{to}.", plural(s.trips, "trip"))));
    }
    if t(s.refills) || t(s.jobs_done) {
        out.push((
            "Home".into(),
            joined(vec![
                if t(s.refills) { format!("{} logged", plural(s.refills, "refill")) } else { String::new() },
                if t(s.jobs_done) { format!("{} done", plural(s.jobs_done, "home job")) } else { String::new() },
            ]),
        ));
    }
    out.truncate(7);
    out
}

pub fn story(s: &YearStats) -> Option<String> {
    let cs = cards(s);
    if cs.len() < 2 {
        return None;
    }
    let mut parts = vec![format!("**{}, wrapped**", s.year)];
    parts.extend(cs.iter().map(|(k, v)| format!("**{k}**\n{v}")));
    Some(parts.join("\n\n"))
}

fn year_of(now: DateTime<Utc>, user: &User, y: Option<i32>) -> i32 {
    y.unwrap_or_else(|| {
        let l = local(now, &user.tz);
        if l.month() == 1 && l.day() <= 15 { l.year() - 1 } else { l.year() }
    })
}

fn show_action() -> Action {
    Action::new("yearwrap.show", 1, r#"The person's year, wrapped: a calm year in numbers from what they keep here (messages, reminders and list items done, spending by currency, sleep and steps averages, habits and longest streak, trips and places, home refills and jobs). Never health, mood or cycle details."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"year":{"type":"integer","minimum":2000,"maximum":2100}}}"#)
        .run(|a, ctx| async move {
            let y = year_of(ctx.now, &ctx.user, a.get("year").and_then(Value::as_i64).map(|y| y as i32));
            let Some(text) = story(&year_stats(&ctx.db, &ctx.user, y).await?) else {
                return Ok(ActionResult::reply(format!("{y} is still a quiet page here. Keep telling me what you do, spend and plan, and December will have a story in it.")));
            };
            let opted = home_prefs(&ctx.user).get("yearCompare") == Some(&Value::Bool(true));
            let tail = if opted {
                "Say \"compare my year with the circle\" to see it beside the others who opted in."
            } else {
                "If you'd like, \"compare my year with the circle\" sets it beside others who opt in, counts only."
            };
            let r = ActionResult::reply(format!("{text}\n\n{tail}"));
            Ok(if ctx.user.prefs.get("calm") == Some(&Value::Bool(true)) { r } else { r.with_sticker("cheers") })
        })
}

/// Only counts that say nothing sensitive.
type Metric = (&'static str, fn(&YearStats) -> f64, &'static str);
const METRICS: [Metric; 4] = [
    ("Trips", |s| s.trips, "trip"),
    ("Places", |s| s.places.len() as f64, "place"),
    ("Longest habit run", |s| s.streak.as_ref().map(|x| x.days).unwrap_or(0.0), "day"),
    ("Reminders done", |s| s.reminders_done, "reminder"),
];

fn median(xs: &[f64]) -> f64 {
    let mut a = xs.to_vec();
    a.sort_by(|x, y| x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal));
    let m = a.len() / 2;
    if a.len() % 2 == 1 {
        a[m]
    } else if a.is_empty() {
        f64::NAN
    } else {
        js_round(((a[m - 1] + a[m]) / 2.0) * 10.0) / 10.0
    }
}

fn compare_action() -> Action {
    Action::new("yearwrap.compare", 1, r#"Compare the person's year with the circle: asking opts them in. Uses only members who also opted in (at least five in all), and only counts: trips, places, longest habit streak, reminders done. Never names, money, health, mood or cycle."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .run(|_a, ctx| async move {
            let mut user = ctx.user.clone();
            let was = home_prefs(&user).get("yearCompare") == Some(&Value::Bool(true));
            if !was {
                set_home(&ctx.db, &mut user, obj! { "yearCompare" => true }).await?;
            }
            let y = year_of(ctx.now, &user, None);
            let others: Vec<User> = ctx.db.query("SELECT * FROM users WHERE id<>$1 AND prefs->'home'->>'yearCompare' = 'true'", params![user.id]).await?.iter().map(User::from_row).collect();
            let intro = if was {
                String::new()
            } else {
                "You're in. Only counts are compared (trips, places, longest habit run, reminders done), never names, money or health, and only with people who opted in too. Say \"stop comparing my year\" to leave.\n\n".to_string()
            };
            let with_undo = |r: ActionResult| if was { r } else { r.with_undo(json!({})) };
            if others.len() < 4 {
                let who = if others.is_empty() {
                    "Nobody else has opted in yet".to_string()
                } else {
                    format!("Only {} opted in so far", if others.len() == 1 { "one other person has".to_string() } else { format!("{} others have", others.len()) })
                };
                return Ok(with_undo(ActionResult::reply(format!("{intro}{who}, and I wait for at least five of you so nobody can be picked out. I'll have it when there are."))));
            }
            let mine = year_stats(&ctx.db, &user, y).await?;
            let theirs = futures::future::try_join_all(others.iter().map(|o| year_stats(&ctx.db, o, y))).await?;
            let lines: Vec<String> = METRICS
                .iter()
                .map(|(label, f, unit)| format!("- {label}: you {}, the middle of the circle {}", plural(f(&mine), unit), plural(median(&theirs.iter().map(f).collect::<Vec<_>>()), unit)))
                .collect();
            Ok(with_undo(ActionResult::reply(format!("{intro}{y} beside {} others who opted in:\n{}", others.len(), lines.join("\n")))))
        })
        .undo(|_p, ctx| async move {
            let mut user = ctx.user.clone();
            set_home(&ctx.db, &mut user, obj! { "yearCompare" => false }).await?;
            Ok("You're out of the comparison.".to_string())
        })
}

fn settings_action() -> Action {
    Action::new("yearwrap.settings", 1, r#"Year Wrapped settings: 'december' false stops the December message (true brings it back); 'compare' false leaves the circle comparison."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"december":{"type":"boolean"},"compare":{"type":"boolean"}}}"#)
        .run(|a, ctx| async move {
            let mut user = ctx.user.clone();
            let hp = home_prefs(&user);
            let or_false = |k: &str| hp.get(k).filter(|v| !v.is_null()).cloned().unwrap_or(Value::Bool(false));
            let prev = obj! { "yearWrapOff" => or_false("yearWrapOff"), "yearCompare" => or_false("yearCompare") };
            let december = a.get("december").and_then(Value::as_bool);
            let compare = a.get("compare").and_then(Value::as_bool);
            let mut patch = Map::new();
            if let Some(d) = december {
                patch.insert("yearWrapOff".into(), Value::Bool(!d));
            }
            if let Some(c) = compare {
                patch.insert("yearCompare".into(), Value::Bool(c));
            }
            set_home(&ctx.db, &mut user, patch).await?;
            let bits: Vec<&str> = [
                match december {
                    Some(false) => "No year wrapped in December; you can still ask for it",
                    Some(true) => "Your year, wrapped, comes in late December",
                    None => "",
                },
                match compare {
                    Some(false) => "you're out of the circle comparison",
                    Some(true) => "you're in the circle comparison",
                    None => "",
                },
            ]
            .into_iter()
            .filter(|b| !b.is_empty())
            .collect();
            let text = format!("{}.", bits.join(", and "));
            let text = js_re!(r"^.").replace_with(&text, |c| c.full().to_uppercase());
            Ok(ActionResult::reply(text).with_undo(Value::Object(prev)))
        })
        .undo(|p, ctx| async move {
            let mut user = ctx.user.clone();
            set_home(&ctx.db, &mut user, p.as_object().cloned().unwrap_or_default()).await?;
            Ok("Put back as it was.".to_string())
        })
}

pub fn register() {
    crate::policy::registry::register(vec![show_action(), compare_action(), settings_action()]);

    plugins::add_rules(vec![
        rule(js_re!(r#"^(?:my\s+)?(?:year\s+(?:wrapped|in numbers|in review)|(\d{4})\s+wrapped|wrapped\s+(\d{4}))$|^my year$|^how was my year$|^(?:show\s+)?my\s+(\d{4})(?:\s+wrapped)?$"#, "i"), |m| {
            Some(Intent::new("yearwrap.show", match m.get(1).or(m.get(2)).or(m.get(3)).filter(|y| !y.is_empty()) {
                Some(y) => obj! { "year" => y.parse::<i64>().unwrap_or(0) },
                None => obj! {},
            }))
        }),
        rule(js_re!(r#"^compare my year(?:\s+(?:with|to|against)\s+(?:the\s+)?(?:circle|others|everyone))?$|^how does my year compare(?:\s+(?:with|to)\s+(?:the\s+)?circle)?\??$"#, "i"), |_m| Some(Intent::new("yearwrap.compare", obj! {}))),
        rule(js_re!(r#"^(?:no|stop|skip|turn off)\s+(?:the\s+)?(?:year wrapped|yearly wrapped|year in review)(?:\s+in december)?$"#, "i"), |_m| Some(Intent::new("yearwrap.settings", obj! { "december" => false }))),
        rule(js_re!(r#"^(?:send|turn on|start)\s+(?:the\s+|my\s+)?(?:year wrapped|year in review)(?:\s+in december)?$"#, "i"), |_m| Some(Intent::new("yearwrap.settings", obj! { "december" => true }))),
        rule(js_re!(r#"^(?:stop comparing my year|leave the (?:year )?comparison|don'?t compare my year)$"#, "i"), |_m| Some(Intent::new("yearwrap.settings", obj! { "compare" => false }))),
    ]);
    plugins::add_examples("yearwrap.show", &["my year wrapped", "year wrapped", "2026 wrapped", "my year in numbers"]);
    plugins::add_examples("yearwrap.compare", &["compare my year with the circle", "how does my year compare"]);
    plugins::add_examples("yearwrap.settings", &["no year wrapped", "stop comparing my year", "turn on year wrapped"]);
    plugins::add_cues("yearwrap", &["year wrapped", "my year", "year in numbers", "year in review", "compare my year", "circle"]);
    plugins::add_capability(
        Card {
            key: "year_wrapped".into(),
            name: "Your year, wrapped".into(),
            cues: ["year wrapped", "my year", "year in review", "year in numbers", "wrapped"].map(String::from).to_vec(),
            what: "At the end of the year, a calm story of it in numbers: what you got done, where you went, your habits and what you spent. Never health, mood or anything private.".into(),
            say: ["my year wrapped", "compare my year with the circle"].map(String::from).to_vec(),
            then: "It comes once in late December, or whenever you ask. Comparing with the circle is opt in, counts only, and needs at least three people. Say \"no year wrapped\" to skip the December one.".into(),
            limits: None,
        },
        "Fun",
    );

    // Late December, once a year: through push, so quiet hours, the daily cap and calm mode all apply; it retries until the 31st.
    plugins::add_system_job("home_yearwrap", "41 * 25-31 12 *");
    scheduler::on_job("home_yearwrap", |_job, deps| async move {
        let now = Utc::now();
        let users: Vec<User> = deps.db.query("SELECT * FROM users", params![]).await?.iter().map(User::from_row).collect();
        for mut user in users {
            let l = local(now, &user.tz);
            if l.month() != 12 || l.day() < 28 || l.hour() < 10 || l.hour() > 19 {
                continue;
            }
            let hp = home_prefs(&user);
            if hp.get("yearWrapOff") == Some(&Value::Bool(true))
                || user.prefs.get("wrapped") == Some(&Value::Bool(false))
                || hp.get("yearWrapSent").and_then(Value::as_f64) == Some(l.year() as f64)
            {
                continue;
            }
            let Some(text) = story(&year_stats(&deps.db, &user, l.year()).await?) else { continue };
            let opts = PingOpts { now: Some(now), buttons: Some(vec![Button::new("Compare with the circle", "hm:wr:cmp")]), ..Default::default() };
            if ping_once(&deps, &user, "wrapped", &format!("{text}\n\nSay \"no year wrapped\" to skip this next December."), opts).await? {
                set_home(&deps.db, &mut user, obj! { "yearWrapSent" => l.year() }).await?;
            }
        }
        Ok(())
    });
}
