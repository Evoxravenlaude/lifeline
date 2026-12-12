//! Port of `lifeline-ts/src/modules/features/wellbeing/mind.ts` (392 lines of TypeScript).
//!
//! Mind: mood check-ins, a quiet burnout radar, three good things, plain patterns, and the crisis path.
//! Everything here is opt-in and private. Low days get kindness and fewer words. Nothing here appears in
//! the brief unless the person turned it on, and never in Wrapped or anything shared.

use super::health::mood_score;
use super::shared::{clock_of, crisis, crisis_reply, daily_cron, day_start, ensure_cron, iso_day, job_user, leak_re, local, local_date, on_button, part_num, plus_days, read_clock, rx, say_day, set_wb, stop_hint, stop_jobs, today, wb, CRISIS_SRC};
use crate::base::plugins::{add_brief_section, add_capability, add_cues, add_examples, add_first_look, add_rules, add_schema, ButtonReply, Card};
use crate::base::scheduler::{on_job, push, PushOpts};
use crate::intent::thread::set_thread;
use crate::prelude::*;

/// A message that reads as a request rather than an answer to an open question.
fn is_request(t: &str) -> bool {
    crate::intent::rules::parse_by_rules(t).is_some() || crate::intent::loose::parse_loose(t, Utc::now()).is_some()
}

fn mood_btns() -> Vec<Button> {
    (1..=5).map(|n| Button::new(n.to_string(), format!("wb:m:{n}"))).collect()
}

/* ---------------- the burnout radar ---------------- */

fn mean(a: &[f64]) -> f64 {
    a.iter().sum::<f64>() / a.len() as f64
}

/// One measure row as the radar and the patterns read it: mood on a 1 to 5 scale, anything else as its number.
fn measure_value(r: &Row) -> Option<f64> {
    if r.string("name") == "mood" {
        mood_score(r.str("value").as_deref(), r.str("note").as_deref())
    } else {
        r.str("value").map(|v| js_number(&v))
    }
}

/// Mood and sleep both lower than the person's own usual, in each of the last two weeks. Needs enough data to be fair.
pub async fn radar_sees(db: &Db, user: &User, now: DateTime<Utc>) -> Result<bool> {
    let t0d = plus_days(today(user, now), 1);
    let t0 = day_start(t0d, &user.tz);
    let rows = db
        .query(r"SELECT name, value::text, note, at FROM measures WHERE user_id=$1 AND name IN ('mood','sleep') AND at >= $2 AND at < $3", params![user.id, day_start(plus_days(t0d, -42), &user.tz), t0])
        .await?;
    let bucket = |name: &str, from: f64, to: f64| -> Vec<f64> {
        rows.iter()
            .filter(|r| r.string("name") == name)
            .filter(|r| {
                let at = r.time("at").map(|a| a.timestamp_millis() as f64).unwrap_or(f64::NAN);
                let d = (t0.timestamp_millis() as f64 - at) / 86_400_000.0;
                d > from && d <= to
            })
            .filter_map(measure_value)
            .collect()
    };
    let check = |name: &str, gap: f64| {
        let (w1, w2, base) = (bucket(name, 0.0, 7.0), bucket(name, 7.0, 14.0), bucket(name, 14.0, 42.0));
        w1.len() >= 2 && w2.len() >= 2 && base.len() >= 4 && mean(&w1) <= mean(&base) - gap && mean(&w2) <= mean(&base) - gap
    };
    Ok(check("mood", 0.5) && check("sleep", 0.5))
}

pub const RADAR_TEXT: &str = "Something I noticed, just between us: your mood and your sleep have both been lower than usual for about two weeks. That's okay. Hard stretches happen. If it would help to talk to someone, a doctor or someone you trust is a good start, and https://findahelpline.com lists free, confidential support near you.";

/* ---------------- patterns ---------------- */

#[derive(Debug, Clone, Default)]
struct Day {
    sleep: Option<f64>,
    mood: Option<f64>,
    spend: Option<f64>,
    habit: Option<bool>,
}
#[derive(Clone, Copy)]
enum Y {
    Sleep,
    Mood,
}
impl Day {
    fn y(&self, y: Y) -> Option<f64> {
        match y {
            Y::Sleep => self.sleep,
            Y::Mood => self.mood,
        }
    }
}
fn js_sign(x: f64) -> f64 {
    if x > 0.0 {
        1.0
    } else if x < 0.0 {
        -1.0
    } else {
        x
    }
}

/// Plain patterns that hold across the whole period and both halves of it. Patterns, never causes. Exported for tests.
pub async fn patterns(db: &Db, user: &User, now: DateTime<Utc>) -> Result<Vec<String>> {
    let t0d = plus_days(today(user, now), 1);
    let fromd = plus_days(t0d, -56);
    let (t0, from) = (day_start(t0d, &user.tz), day_start(fromd, &user.tz));
    let mut days: Vec<(String, Day)> = Vec::new();
    fn get<'a>(days: &'a mut Vec<(String, Day)>, k: &str) -> &'a mut Day {
        let i = match days.iter().position(|(d, _)| d == k) {
            Some(i) => i,
            None => {
                days.push((k.to_string(), Day::default()));
                days.len() - 1
            }
        };
        &mut days[i].1
    }
    let at = |d: Option<DateTime<Utc>>| d.map(|d| iso_day(local_date(d, &user.tz))).unwrap_or_default();
    let ms = db.query(r"SELECT name, value::text, note, at FROM measures WHERE user_id=$1 AND name IN ('sleep','mood') AND at >= $2 AND at < $3", params![user.id, from, t0]).await?;
    let mut acc: Vec<(String, Vec<f64>)> = Vec::new();
    for m in &ms {
        let Some(v) = measure_value(m) else { continue };
        let k = format!("{}|{}", m.string("name"), at(m.time("at")));
        match acc.iter_mut().find(|(x, _)| *x == k) {
            Some((_, list)) => list.push(v),
            None => acc.push((k, vec![v])),
        }
    }
    for (k, v) in &acc {
        let mut it = k.split('|');
        let (name, d) = (it.next().unwrap_or(""), it.next().unwrap_or(""));
        let day = get(&mut days, d);
        match name {
            "mood" => day.mood = Some(mean(v)),
            "sleep" => day.sleep = Some(mean(v)),
            _ => {}
        }
    }
    let cur = crate::base::money::user_currency(user);
    let sp = db.query(r"SELECT amount::text, currency, spent_at FROM spend WHERE user_id=$1 AND spent_at >= $2 AND spent_at < $3", params![user.id, from, t0]).await?;
    let main = if sp.is_empty() {
        cur
    } else {
        let mut counts: Vec<(String, usize)> = Vec::new();
        for s in &sp {
            let c = s.string("currency");
            match counts.iter_mut().find(|(x, _)| *x == c) {
                Some((_, n)) => *n += 1,
                None => counts.push((c, 1)),
            }
        }
        counts.sort_by_key(|a| std::cmp::Reverse(a.1));
        counts[0].0.clone()
    };
    for s in sp.iter().filter(|x| x.string("currency") == main) {
        let d = get(&mut days, &at(s.time("spent_at")));
        d.spend = Some(d.spend.unwrap_or(0.0) + js_number(&s.string("amount")));
    }
    let hc = db
        .query(r"SELECT DISTINCT to_char(c.day,'YYYY-MM-DD') AS day FROM habit_checkins c JOIN habits h ON h.id=c.habit_id WHERE h.user_id=$1 AND c.day >= $2::date", params![user.id, iso_day(fromd)])
        .await?;
    let has_habits = !hc.is_empty();
    for h in &hc {
        get(&mut days, &h.string("day")).habit = Some(true);
    }

    let mut all = days;
    all.sort_by(|a, b| a.0.cmp(&b.0));
    let span = if all.is_empty() { 0 } else { super::shared::days_between(&all[0].0, &all[all.len() - 1].0) };
    if span < 21 {
        return Ok(vec![]);
    }
    let mid = all[all.len() / 2].0.clone();
    // The difference in `y` between days where `split` is true and false, if it's big enough and points the same way in both halves.
    let compare = |y: Y, split: &dyn Fn(&Day) -> Option<bool>, min_diff: f64| -> Option<f64> {
        let pick = |rows: Vec<&(String, Day)>| -> (usize, usize, Option<f64>) {
            let a: Vec<f64> = rows.iter().filter(|(_, d)| d.y(y).is_some() && split(d) == Some(true)).filter_map(|(_, d)| d.y(y)).collect();
            let b: Vec<f64> = rows.iter().filter(|(_, d)| d.y(y).is_some() && split(d) == Some(false)).filter_map(|(_, d)| d.y(y)).collect();
            let diff = if !a.is_empty() && !b.is_empty() { Some(mean(&a) - mean(&b)) } else { None };
            (a.len(), b.len(), diff)
        };
        let whole = pick(all.iter().collect());
        let h1 = pick(all.iter().filter(|(k, _)| *k < mid).collect());
        let h2 = pick(all.iter().filter(|(k, _)| *k >= mid).collect());
        let wd = whole.2?;
        if whole.0 < 6 || whole.1 < 6 || wd.abs() < min_diff {
            return None;
        }
        let (d1, d2) = (h1.2?, h2.2?);
        if js_sign(d1) != js_sign(wd) || js_sign(d2) != js_sign(wd) {
            return None;
        }
        Some(wd)
    };
    let mut out: Vec<String> = Vec::new();
    let mut spends: Vec<f64> = all.iter().filter_map(|(_, d)| d.spend).collect();
    spends.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    if spends.len() >= 6 {
        let usual = mean(&spends);
        let split = move |x: &Day| x.sleep.map(|_| x.spend.unwrap_or(0.0) > usual);
        if let Some(d) = compare(Y::Sleep, &split, 25.0 / 60.0) {
            out.push(format!(
                "You slept about {} minutes {} on days you spent more than usual.",
                js_num_str(js_round((d.abs() * 60.0) / 5.0) * 5.0),
                if d < 0.0 { "less" } else { "more" }
            ));
        }
    }
    let mut sleeps: Vec<f64> = all.iter().filter_map(|(_, d)| d.sleep).collect();
    sleeps.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    if sleeps.len() >= 12 {
        let cut = js_round(sleeps[sleeps.len() / 2] * 2.0) / 2.0;
        let split = move |x: &Day| x.sleep.map(|s| s >= cut);
        if let Some(d) = compare(Y::Mood, &split, 0.4) {
            out.push(format!(
                "Your mood was about {} points {} (out of 5) on days you slept {} hours or more.",
                to_fixed(js_round(d.abs() * 10.0) / 10.0, 1),
                if d > 0.0 { "higher" } else { "lower" },
                js_num_str(cut)
            ));
        }
    }
    if has_habits {
        let split = |x: &Day| Some(x.habit.unwrap_or(false));
        if let Some(d) = compare(Y::Mood, &split, 0.4) {
            out.push(format!(
                "Your mood was about {} points {} (out of 5) on days you checked in a habit.",
                to_fixed(js_round(d.abs() * 10.0) / 10.0, 1),
                if d > 0.0 { "higher" } else { "lower" }
            ));
        }
    }
    Ok(out)
}

/// `{ hour, minute }` from a clock, or `{}`.
fn at_args(s: Option<&str>) -> Map<String, Value> {
    match read_clock(s) {
        Some((h, m)) => obj! { "hour" => h, "minute" => m },
        None => Map::new(),
    }
}
fn merge(mut a: Map<String, Value>, b: Map<String, Value>) -> Map<String, Value> {
    for (k, v) in b {
        a.insert(k, v);
    }
    a
}

/// Top-level side effects of the TypeScript module, in source order.
pub fn register() {
    add_schema(r"CREATE TABLE IF NOT EXISTS well_good (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), text TEXT NOT NULL, day DATE NOT NULL, created_at TIMESTAMPTZ DEFAULT now())");
    add_schema(r"CREATE INDEX IF NOT EXISTS well_good_user ON well_good(user_id, day)");

    /* ---------------- crisis ---------------- */

    let crisis_help = Action::new("crisis.help", 1, r#"When a message suggests the person may harm themselves or not want to be alive: a warm reply pointing to findahelpline.com (free, confidential, worldwide) and the local emergency number. Nothing is stored."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .run(|_a, ctx| async move { Ok(ActionResult::reply(crisis_reply(&ctx.user))) });

    /* ---------------- mood check-ins ---------------- */

    let mood_checkins = Action::new("mood.checkins", 1, r#"Turn opt-in mood check-ins on or off: a 1 to 5 tap in the evening (daily) or once a week, with room for a few words. `hour` 0-23 local. Also watches, privately, for mood and sleep dipping together for two weeks."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"on":{"type":"boolean"},"cadence":{"type":"string","enum":["daily","weekly"]},"hour":{"type":"integer","minimum":0,"maximum":23},"minute":{"type":"integer","minimum":0,"maximum":59}},"required":["on"]}"#)
        .run(|args, ctx| async move {
            let mut ctx = ctx;
            if args["on"] != Value::Bool(true) {
                stop_jobs(&ctx.db, ctx.user.id, "well_mood").await?;
                stop_jobs(&ctx.db, ctx.user.id, "well_radar").await?;
                set_wb(&ctx.db, &mut ctx.user, obj! { "mood" => Value::Null, "radar" => Value::Null }).await?;
                return Ok(ActionResult::reply(r#"Mood check-ins are off. What you logged stays private; "delete my mood data" removes it."#));
            }
            let cadence = args["cadence"].as_str().unwrap_or("daily").to_string();
            let weekly = cadence == "weekly";
            let hour = args["hour"].as_i64().unwrap_or(if weekly { 19 } else { 20 });
            let minute = args["minute"].as_i64().unwrap_or(if args["hour"].is_null() { 3 } else { 0 });
            ensure_cron(&ctx.db, &ctx.user, "well_mood", &daily_cron(hour, Some(minute), if weekly { "0" } else { "*" }), None).await?;
            ensure_cron(&ctx.db, &ctx.user, "well_radar", &daily_cron(17, Some(41), "0"), None).await?;
            set_wb(&ctx.db, &mut ctx.user, obj! { "mood" => json!({ "cadence": cadence, "hour": hour, "minute": minute }), "radar" => true }).await?;
            let shown = clock_of(hour, args["minute"].as_i64().unwrap_or(0));
            let when = if weekly { format!("every Sunday at {shown}") } else { format!("every evening at {shown}") };
            Ok(ActionResult::reply(format!("I'll check in {when} with a quick 1 to 5. Tap a number, add a few words if you like, or ignore it. It stays between us. Say \"stop mood check-ins\" any time.")))
        });

    let mood_note = Action::new("mood.note", 1, r#"Add a few private words to today's mood ('mood note: long day but okay')."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"words":{"type":"string","minLength":1,"maxLength":500},"id":{"type":"integer","minimum":-9007199254740991,"maximum":9007199254740991}},"required":["words"]}"#)
        .fill(|need, answer, _args, _ctx| {
            if need != "words" || js_len(answer) > 500 || is_request(answer) {
                return None;
            }
            Some(obj! { "words" => answer })
        })
        .run(|args, ctx| async move {
            let words = args["words"].as_str().unwrap_or("").to_string();
            if crisis().test(&words) {
                return Ok(ActionResult::reply(crisis_reply(&ctx.user)));
            }
            let row = if truthy(&args["id"]) {
                ctx.db.one(r"SELECT id, note FROM measures WHERE id=$1 AND user_id=$2", params![&args["id"], ctx.user.id]).await?
            } else {
                ctx.db.one(r"SELECT id, note FROM measures WHERE user_id=$1 AND name='mood' AND at >= $2 ORDER BY at DESC LIMIT 1", params![ctx.user.id, day_start(today(&ctx.user, ctx.now), &ctx.user.tz)]).await?
            };
            if let Some(row) = row {
                let note = row.str("note");
                let prefix = match note.as_deref() {
                    Some(n) if !n.is_empty() => format!("{n}, "),
                    _ => String::new(),
                };
                ctx.db.query(r"UPDATE measures SET note=$2 WHERE id=$1", params![row.int("id"), format!("{prefix}{}", js_trim(&words))]).await?;
                return Ok(ActionResult::reply("Kept, just for you.").with_undo(json!({ "id": row.int("id"), "note": note, "created": false })));
            }
            let r = ctx.db.one(r"INSERT INTO measures (user_id, name, note, at) VALUES ($1,'mood',$2,$3) RETURNING id", params![ctx.user.id, js_trim(&words), ctx.now]).await?;
            let id = r.map(|r| r.int("id")).ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'id')"))?;
            Ok(ActionResult::reply("Kept, just for you.").with_undo(json!({ "id": id, "created": true })))
        })
        .undo(|p, ctx| async move {
            if truthy(&p["created"]) {
                ctx.db.query(r"DELETE FROM measures WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            } else {
                ctx.db.query(r"UPDATE measures SET note=$2 WHERE id=$1 AND user_id=$3", params![&p["id"], &p["note"], ctx.user.id]).await?;
            }
            Ok("Taken back.".into())
        });

    let mood_radar = Action::new("mood.radar", 1, r#"Turn the private burnout radar on or off: one soft message if mood and sleep both trend down for two weeks."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"on":{"type":"boolean"}},"required":["on"]}"#)
        .run(|args, ctx| async move {
            let mut ctx = ctx;
            if args["on"] != Value::Bool(true) {
                stop_jobs(&ctx.db, ctx.user.id, "well_radar").await?;
                set_wb(&ctx.db, &mut ctx.user, obj! { "radar" => false }).await?;
                return Ok(ActionResult::reply("I'll stop watching for that."));
            }
            ensure_cron(&ctx.db, &ctx.user, "well_radar", &daily_cron(17, Some(41), "0"), None).await?;
            set_wb(&ctx.db, &mut ctx.user, obj! { "radar" => true }).await?;
            Ok(ActionResult::reply(r#"I'll keep a quiet eye on your mood and sleep. If both dip for a couple of weeks, I'll say so once, gently, just to you. Say "stop watching my mood" any time."#))
        });

    on_job("well_mood", |job, deps| async move {
        let Some(mut user) = job_user(&job, &deps).await else { return Ok(()) };
        if !wb(&user).get("mood").is_some_and(truthy) {
            return Ok(());
        }
        // The radar spoke today: no more words than that.
        if wb(&user).get("radarAt").and_then(Value::as_str) == Some(iso_day(today(&user, Utc::now())).as_str()) {
            return Ok(());
        }
        let weekly = wb(&user).get("mood").and_then(|m| m.get("cadence")).and_then(Value::as_str) == Some("weekly");
        let hint = stop_hint(&deps.db, &mut user, "mood", "stop mood check-ins").await?;
        let mut buttons = mood_btns();
        buttons.push(Button::new("Stop these", "wb:m:stop"));
        push(&deps, &user, "well_mood", &format!("{}, 1 to 5? Tap a number, or ignore this.{hint}", if weekly { "How was your week" } else { "How was today" }), PushOpts { buttons: Some(buttons), ..Default::default() }).await?;
        Ok(())
    });

    on_button("m", |db, user, parts, now| async move {
        let mut user = user;
        let v = parts.first().cloned();
        if v.as_deref() == Some("stop") {
            stop_jobs(&db, user.id, "well_mood").await?;
            set_wb(&db, &mut user, obj! { "mood" => Value::Null }).await?;
            return Ok(ButtonReply::text("Mood check-ins are off. Say \"check on my mood every evening\" if you ever want them back."));
        }
        let n = part_num(&parts, 0);
        if !(1.0..=5.0).contains(&n) {
            return Ok(ButtonReply::text("That button's moved on."));
        }
        let r = db.one(r"INSERT INTO measures (user_id, name, value, note, at) VALUES ($1,'mood',$2,$3,$4) RETURNING id", params![user.id, n, format!("{}/5", js_num_str(n)), now]).await?;
        let id = r.map(|r| r.int("id")).ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'id')"))?;
        let thread = Thread { action: "mood.note".into(), args: obj! { "id" => id }, need: "words".into(), question: "a few words about today, if you like".into(), asked_at: now.timestamp_millis() };
        set_thread(&db, &user, Some(&thread)).await?;
        if n <= 2.0 {
            let g = db.one(r"SELECT 1 FROM well_good WHERE user_id=$1 AND day < $2::date - 1 LIMIT 1", params![user.id, iso_day(today(&user, now))]).await?;
            return Ok(ButtonReply {
                text: "Thank you for telling me. Go gently tonight. If you want to say more, I'm listening.".into(),
                buttons: g.map(|_| vec![Button::new("Something you wrote", "wb:g:one")]),
                ..Default::default()
            });
        }
        Ok(ButtonReply::text(if n == 3.0 { "Thanks. A middling day counts too. Add a few words if you like." } else { "Good to hear. Add a few words if you like." }))
    });

    on_job("well_radar", |job, deps| async move {
        let Some(mut user) = job_user(&job, &deps).await else { return Ok(()) };
        if wb(&user).get("radar") != Some(&Value::Bool(true)) {
            return Ok(());
        }
        let last = wb(&user).get("radarAt").and_then(Value::as_str).map(str::to_string);
        let now = Utc::now();
        if let Some(last) = last.filter(|l| !l.is_empty()) {
            // DateTime.fromISO(last) (UTC midnight) against the person's local midnight 28 days ago
            let cutoff = day_start(plus_days(today(&user, now), -28), &user.tz);
            if parse_js_date(&last).is_some_and(|l| l > cutoff) {
                return Ok(());
            }
        }
        if !radar_sees(&deps.db, &user, now).await? {
            return Ok(());
        }
        let ok = push(&deps, &user, "well_radar", RADAR_TEXT, PushOpts::default()).await?;
        // Held back (calm mode, a quiet day): it waits, once, in the person's own morning brief.
        let patch = obj! { "radarAt" => iso_day(today(&user, now)), "radarHeld" => if ok { Value::Null } else { Value::Bool(true) } };
        set_wb(&deps.db, &mut user, patch).await?;
        Ok(())
    });

    add_brief_section("well_radar", 20.0, |db, user, _now, opts| async move {
        let mut user = user;
        if wb(&user).get("radar") != Some(&Value::Bool(true)) || !wb(&user).get("radarHeld").is_some_and(truthy) {
            return Ok(vec![]);
        }
        if !opts.peek {
            set_wb(&db, &mut user, obj! { "radarHeld" => Value::Null }).await?;
        }
        Ok(vec![RADAR_TEXT.to_string()])
    });

    /* ---------------- three good things ---------------- */

    let good_settings = Action::new("good.settings", 1, r#"Turn the opt-in evening 'three good things' prompt on or off. `hour` 0-23 local (default 21)."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"on":{"type":"boolean"},"hour":{"type":"integer","minimum":0,"maximum":23},"minute":{"type":"integer","minimum":0,"maximum":59}},"required":["on"]}"#)
        .run(|args, ctx| async move {
            let mut ctx = ctx;
            if args["on"] != Value::Bool(true) {
                stop_jobs(&ctx.db, ctx.user.id, "well_good").await?;
                set_wb(&ctx.db, &mut ctx.user, obj! { "good" => Value::Null }).await?;
                return Ok(ActionResult::reply(r#"No more good-things prompts. What you wrote stays private; "my good things" shows it."#));
            }
            let hour = args["hour"].as_i64().unwrap_or(21);
            let minute = args["minute"].as_i64().unwrap_or(0);
            ensure_cron(&ctx.db, &ctx.user, "well_good", &daily_cron(hour, Some(if minute == 0 { 2 } else { minute }), "*"), None).await?;
            set_wb(&ctx.db, &mut ctx.user, obj! { "good" => json!({ "hour": hour, "minute": minute }) }).await?;
            Ok(ActionResult::reply(format!("Every evening at {} I'll ask for three good things from your day. Small ones count. Reply in words or a voice note, or skip it. Say \"stop good things\" any time.", clock_of(hour, minute))))
        });

    let good_add = Action::new("good.add", 1, r#"Save the person's good things from today, privately ('good things: the bus was on time, lunch with Ada, finished the book')."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"text":{"type":"string","minLength":1,"maxLength":1000}},"required":["text"]}"#)
        .fill(|need, answer, _args, _ctx| {
            if need != "text" || js_len(answer) > 1000 || is_request(answer) {
                return None;
            }
            Some(obj! { "text" => answer })
        })
        .run(|args, ctx| async move {
            let text = args["text"].as_str().unwrap_or("").to_string();
            if crisis().test(&text) {
                return Ok(ActionResult::reply(crisis_reply(&ctx.user)));
            }
            let items: Vec<String> = js_re!(r"\n+|;\s*|,\s*|\s+(?=\d[.)]\s)")
                .split(&text)
                .iter()
                .map(|s| {
                    let s = js_re!(r"^(?:[-*•]|\d[.)])\s*").replace(js_trim(s), "");
                    let s = js_re!(r"^and\s+", "i").replace(&s, "");
                    js_re!(r"[.]+$").replace(&s, "")
                })
                .filter(|s| js_len(s) > 1)
                .take(6)
                .collect();
            if items.is_empty() {
                bail!("I didn't catch the good things in that. Say them in a line, like \"good things: a long walk, a call with Mum\".");
            }
            let day = iso_day(today(&ctx.user, ctx.now));
            let mut ids: Vec<i64> = Vec::new();
            for t in &items {
                let r = ctx.db.one(r"INSERT INTO well_good (user_id, text, day) VALUES ($1,$2,$3) RETURNING id", params![ctx.user.id, t.clone(), day.clone()]).await?;
                ids.push(r.map(|r| r.int("id")).ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'id')"))?);
            }
            let reply = if items.len() >= 3 { "Kept, all of them. Sleep well." } else if items.len() == 2 { "Kept, both. Sleep well." } else { "Kept. Sleep well." };
            Ok(ActionResult::reply(reply).with_undo(json!({ "ids": ids })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query(r"DELETE FROM well_good WHERE id = ANY($1::int[]) AND user_id=$2", params![&p["ids"], ctx.user.id]).await?;
            Ok("Taken back.".into())
        });

    let good_list = Action::new("good.list", 1, r#"Show the person's recent good things."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#).run(|_a, ctx| async move {
        let rows = ctx.db.query(r"SELECT text, to_char(day,'YYYY-MM-DD') AS day FROM well_good WHERE user_id=$1 ORDER BY day DESC, id DESC LIMIT 12", params![ctx.user.id]).await?;
        if rows.is_empty() {
            return Ok(ActionResult::reply(r#"Nothing yet. Say "good things: ..." any evening, or "ask me for three good things at 9pm" and I'll ask."#));
        }
        let lines: Vec<String> = rows.iter().map(|r| format!("- {}: {}", say_day(&r.string("day"), &ctx.user.tz, ctx.now), r.string("text"))).collect();
        Ok(ActionResult::reply(lines.join("\n")))
    });

    on_job("well_good", |job, deps| async move {
        let Some(mut user) = job_user(&job, &deps).await else { return Ok(()) };
        if !wb(&user).get("good").is_some_and(truthy) {
            return Ok(());
        }
        let hint = stop_hint(&deps.db, &mut user, "good", "stop good things").await?;
        let ok = push(
            &deps,
            &user,
            "well_good",
            &format!("Three good things from today? Small ones count. Just reply with them.{hint}"),
            PushOpts { buttons: Some(vec![Button::new("Not tonight", "wb:g:skip"), Button::new("Stop these", "wb:g:stop")]), ..Default::default() },
        )
        .await?;
        if ok {
            let thread = Thread { action: "good.add".into(), args: Map::new(), need: "text".into(), question: "three good things from today".into(), asked_at: now_ms() };
            set_thread(&deps.db, &user, Some(&thread)).await?;
        }
        Ok(())
    });

    on_button("g", |db, user, parts, _now| async move {
        let mut user = user;
        let v = parts.first().map(String::as_str);
        if v == Some("stop") {
            stop_jobs(&db, user.id, "well_good").await?;
            set_wb(&db, &mut user, obj! { "good" => Value::Null }).await?;
            return Ok(ButtonReply::text("No more good-things prompts. Say \"ask me for three good things at 9pm\" if you want them back."));
        }
        if v == Some("skip") {
            set_thread(&db, &user, None).await?;
            return Ok(ButtonReply::text("That's fine. Rest well."));
        }
        let rows = db.query(r"SELECT text, to_char(day,'YYYY-MM-DD') AS day FROM well_good WHERE user_id=$1 ORDER BY id DESC LIMIT 40", params![user.id]).await?;
        if rows.is_empty() {
            return Ok(ButtonReply::text("Nothing saved yet."));
        }
        let r = &rows[(crate::js::math_random() * rows.len() as f64).floor() as usize];
        Ok(ButtonReply::text(format!("On {} you wrote: \"{}\"", say_day(&r.string("day"), &user.tz, Utc::now()), r.string("text"))))
    });

    /* ---------------- patterns ---------------- */

    let insight_settings = Action::new("insight.settings", 1, r#"Turn opt-in life patterns on or off: at most weekly, one plain pattern from what's tracked (sleep, mood, spending, habits) that has held for several weeks. Always a pattern, never a cause."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"on":{"type":"boolean"}},"required":["on"]}"#)
        .run(|args, ctx| async move {
            let mut ctx = ctx;
            let on = args["on"] == Value::Bool(true);
            set_wb(&ctx.db, &mut ctx.user, obj! { "insights" => if on { Value::Bool(true) } else { Value::Null } }).await?;
            if !on {
                return Ok(ActionResult::reply("No more patterns."));
            }
            let p = patterns(&ctx.db, &ctx.user, ctx.now).await?;
            let lead = match p.first() {
                Some(first) => format!("Here's one that holds right now: {first} A pattern, not a cause.\n\n"),
                None => "Nothing holds steadily enough yet; it takes a few weeks of sleep, mood, spending or habits. ".to_string(),
            };
            Ok(ActionResult::reply(format!("{lead}I'll look once a week and put anything new in your Monday brief. Say \"stop the patterns\" any time.")))
        });

    add_brief_section("well_insight", 70.0, |db, user, now, _opts| async move {
        if wb(&user).get("insights") != Some(&Value::Bool(true)) || local(now, &user.tz).weekday().number_from_monday() != 1 {
            return Ok(vec![]);
        }
        let p = patterns(&db, &user, now).await?;
        if p.is_empty() {
            return Ok(vec![]);
        }
        let i = now.iso_week().week() as usize % p.len();
        Ok(vec![format!("A pattern from the last few weeks: {} A pattern, not a cause.", p[i])])
    });

    crate::policy::registry::register(vec![crisis_help, mood_checkins, mood_note, mood_radar, good_settings, good_add, good_list, insight_settings]);

    /* ---------------- words ---------------- */

    const AT: &str = r"(?:\s+at\s+(\d{1,2}(?::\d{2})?\s*(?:am|pm)?))?";

    add_rules(vec![
        // The crisis path is checked before anything else in this area, anywhere in a message.
        rule(leak_re(format!(r"^(?!\s*(?:remind|search|google|look up|find)\b)[\s\S]*?(?:{CRISIS_SRC})"), "i"), |_| Some(Intent::bare("crisis.help"))),
        rule(
            rx(&format!(r"(?:check (?:in )?on my mood|mood check-?ins?(?: on)?|ask (?:me )?how i'?m (?:feeling|doing))(?:\s+(every evening|every night|every day|daily|nightly|each evening|weekly|every week|once a week|every sunday))?{AT}")),
            |m| {
                let cadence = if js_re!(r"week|sunday", "i").test(m.str(1)) { "weekly" } else { "daily" };
                Some(Intent::new("mood.checkins", merge(obj! { "on" => true, "cadence" => cadence }, at_args(m.get(2)))))
            },
        ),
        rule(rx(r"(?:stop|turn off|pause|no more|end|cancel) (?:the |my )?mood check-?ins?|stop (?:checking|asking) (?:on|about) my mood|mood check-?ins? off"), |_| Some(Intent::new("mood.checkins", obj! { "on" => false }))),
        rule(rx(r"(?:mood note|note (?:on|for) my mood|about my mood today)[:,]\s*(.{1,500})"), |m| Some(Intent::new("mood.note", obj! { "words" => m.s(1) }))),
        rule(rx(r"(?:watch|keep an eye on) (?:my )?(?:mood and sleep|burnout|for burnout)|(?:turn on |start )?(?:the )?burnout radar(?: on)?"), |_| Some(Intent::new("mood.radar", obj! { "on" => true }))),
        rule(rx(r"stop watching (?:my mood|for burnout)|(?:turn off|stop) (?:the )?burnout radar|burnout radar off"), |_| Some(Intent::new("mood.radar", obj! { "on" => false }))),
        rule(rx(&format!(r"(?:ask me for|remind me of|prompt me for|start) (?:three|3) good things(?: every (?:evening|night|day))?{AT}")), |m| {
            Some(Intent::new("good.settings", merge(obj! { "on" => true }, at_args(m.get(1)))))
        }),
        rule(rx(r"(?:stop|no more|turn off|pause) (?:the )?(?:three |3 )?good things(?: prompts?)?"), |_| Some(Intent::new("good.settings", obj! { "on" => false }))),
        rule(rx(r"(?:(?:three|3|my|today'?s) )?good things?(?: today)?\s*[:,-]\s*([\s\S]{2,1000})"), |m| Some(Intent::new("good.add", obj! { "text" => m.s(1) }))),
        rule(rx(r"(?:show )?(?:me )?my good things|(?:my )?good things list|what were my good things"), |_| Some(Intent::bare("good.list"))),
        rule(rx(r"show me (?:my )?patterns|(?:turn on|start) (?:life )?(?:patterns|insights)|(?:life )?(?:patterns|insights) on|find patterns in my (?:life|week|data)"), |_| Some(Intent::new("insight.settings", obj! { "on" => true }))),
        rule(rx(r"(?:stop|no more|turn off) (?:the )?(?:life )?(?:patterns|insights)"), |_| Some(Intent::new("insight.settings", obj! { "on" => false }))),
    ]);

    add_examples("crisis.help", &["I want to kill myself", "I don't want to be alive anymore", "i keep thinking about ending my life"]);
    add_examples("mood.checkins", &["check on my mood every evening", "check on my mood weekly", "mood check-ins every evening at 9pm", "stop mood check-ins"]);
    add_examples("mood.note", &["mood note: long day but okay"]);
    add_examples("mood.radar", &["watch for burnout", "stop watching my mood"]);
    add_examples("good.settings", &["ask me for three good things at 9pm", "stop good things"]);
    add_examples("good.add", &["good things: the bus was on time, lunch with Ada, finished my book", "three good things: sunshine; a nap; Mum called"]);
    add_examples("good.list", &["my good things"]);
    add_examples("insight.settings", &["show me patterns", "stop the patterns"]);

    add_cues("crisis", &["kill myself", "suicide", "suicidal", "self harm", "want to die", "end my life", "hurt myself", "not worth living"]);
    add_cues("mood", &["mood", "feeling", "check in on my mood", "burnout", "how i'm doing", "low", "down"]);
    add_cues("good", &["good things", "gratitude", "grateful", "thankful"]);
    add_cues("insight", &["patterns", "insights", "correlation", "trend"]);

    add_capability(
        Card {
            key: "mood_checkins".into(),
            name: "Mood check-ins".into(),
            cues: ["mood check", "check on my mood", "how i'm feeling", "burnout", "mental health"].map(String::from).to_vec(),
            what: "If you'd like, I check in each evening or once a week with a 1 to 5 tap and room for a few words. If your mood and sleep both dip for a couple of weeks, I tell you once, gently, and where support is.".into(),
            say: ["check on my mood every evening", "check on my mood weekly", "mood note: long day but okay", "stop mood check-ins"].map(String::from).to_vec(),
            then: "Only you see it. It never goes in Wrapped or anything shared. If things get very dark, findahelpline.com finds free, confidential help wherever you are.".into(),
            limits: Some("I'm not a therapist and I never diagnose.".into()),
        },
        "Body and mind",
    );
    add_capability(
        Card {
            key: "good_things".into(),
            name: "Three good things".into(),
            cues: ["good things", "gratitude", "gratitude journal", "grateful"].map(String::from).to_vec(),
            what: "An evening prompt for three good things from your day, small ones count, kept privately. On a hard day I can offer one of your own lines back.".into(),
            say: ["ask me for three good things at 9pm", "good things: a long walk, a call with Mum", "my good things", "stop good things"].map(String::from).to_vec(),
            then: "Answer in words or a voice note. Skip any evening; nothing counts against you.".into(),
            limits: None,
        },
        "Body and mind",
    );
    add_capability(
        Card {
            key: "patterns".into(),
            name: "Patterns in your life".into(),
            cues: ["patterns", "insights", "correlation", "what affects my mood"].map(String::from).to_vec(),
            what: "From what you already track, at most once a week, one plain pattern that has held for several weeks, like \"you slept about 40 minutes less on days you spent more than usual\".".into(),
            say: ["show me patterns", "stop the patterns"].map(String::from).to_vec(),
            then: "It goes in your Monday brief. Always a pattern, never a cause.".into(),
            limits: None,
        },
        "Body and mind",
    );

    // Seen before anything else reads the message: an open question or a "note:" never swallows this.
    add_first_look(|_db, user, text| async move {
        if !crisis().test(&text) {
            return Ok(None);
        }
        // Only a bare word like "suicide" in a clear request ("remind me to call the suicide prevention line for my friend")
        // lets the request through; anything in the first person, or not a clear request, gets the gentle reply.
        let weak_only = !crisis().test(&js_re!(r"\b(?:suicid\w*|self[- ]?harm\w*)", "gi").replace(&text, " "));
        if weak_only && !js_re!(r"\b(?:i|i'm|im|myself)\b", "i").test(&js_re!(r"^(?:remind me|tell me|ask me)\b", "i").replace(&text, ""))
            && crate::intent::rules::parse_by_rules(&text).is_some_and(|i| i.action != "crisis.help")
        {
            return Ok(None);
        }
        Ok(Some(crisis_reply(&user)))
    });
}
