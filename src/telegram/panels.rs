//! Port of `lifeline-ts/src/telegram/panels.ts` (367 lines of TypeScript).
//!
//! The Telegram menu: one message that changes in place as you move around it.
//! Home → Today, Lists, Health, Money, Trips, Play, Settings, Everything; each with ‹ Back and OK.
//! Panels are plain data (text in lifeline's small markdown + rows of buttons), so they're cheap to
//! render, easy to test, and the same message is edited rather than new ones piling up.

use crate::base::ways::web_address;
use crate::intent::persona::personas as persona_list;
use crate::policy::engine::propose;
use crate::prelude::*;
use crate::telegram::group::{local_at, tz_of};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NextUp { pub title: String, pub at: String }
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Spent { pub amount: f64, pub currency: String }
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HomeFacts { pub greeting: String, pub date: String, pub next: Option<NextUp>, pub open: i64, pub pending: i64, pub spent: Option<Spent>, pub hour: u32 }

/// "primary" | "success" | "danger"
pub type Style = &'static str;
/// `webApp`: open this https address as a Telegram Mini App instead of sending `data`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Btn {
    pub label: String,
    pub data: String,
    pub style: Option<Style>,
    pub web_app: Option<String>,
}
impl Btn {
    pub fn new(label: impl Into<String>, data: impl Into<String>) -> Btn {
        Btn { label: label.into(), data: data.into(), style: None, web_app: None }
    }
    fn styled(mut self, s: Style) -> Btn {
        self.style = Some(s);
        self
    }
}
/// `card`: the picture shown above the text (src/web/extras.ts draws it): "home" or a section name.
#[derive(Debug, Clone, PartialEq)]
pub struct Panel {
    pub text: String,
    pub rows: Vec<Vec<Btn>>,
    pub card: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PanelResult {
    pub panel: Option<Panel>,
    pub toast: Option<String>,
    pub ask: Option<AskKey>,
    pub close: bool,
    pub pass_on: Option<String>,
}
impl PanelResult {
    fn of(p: Panel) -> PanelResult {
        PanelResult { panel: Some(p), ..Default::default() }
    }
}

/// The website, opened inside Telegram. Only over https, which Telegram requires.
pub fn app_button() -> Option<Btn> {
    let w = web_address();
    if js_re!(r"^https:\/\/", "").test(&w) {
        Some(Btn { label: "Open the app".into(), data: "p:app".into(), style: None, web_app: Some(format!("{}/", js_re!(r"\/$", "").replace(&w, ""))) })
    } else {
        None
    }
}

/// `BACK(to = "home")`
#[allow(non_snake_case)]
pub fn BACK(to: &str) -> Btn {
    Btn::new("‹ Back", format!("p:{to}"))
}
/// `OK`
#[allow(non_snake_case)]
pub fn OK() -> Btn {
    Btn::new("OK", "p:ok").styled("primary")
}
fn nav(to: &str) -> Vec<Btn> {
    vec![BACK(to), OK()]
}

/* ---------------- typing prompts ---------------- */

/// "rem" | "list" | "spend" | "log" | "med"
pub type AskKey = &'static str;
/// Buttons that need words ask with a reply prompt; the answer is read with the right start.
pub struct AskDef {
    pub prompt: &'static str,
    pub placeholder: &'static str,
    pub shape: fn(&str) -> String,
}
/// `ASKS`, in key order.
pub static ASKS: [(AskKey, AskDef); 5] = [
    ("rem", AskDef { prompt: "What should I remind you about, and when?", placeholder: "call mum on sunday at 5", shape: shape_rem }),
    ("list", AskDef { prompt: "What should I add? Start with the list's name if it isn't your to-do list.", placeholder: "shopping: rice, eggs", shape: shape_list }),
    ("spend", AskDef { prompt: "What did you spend, and on what?", placeholder: "12 on lunch", shape: shape_spend }),
    ("log", AskDef { prompt: "What should I log?", placeholder: "slept 7 hours, weight 72kg, mood 4/5", shape: shape_log }),
    ("med", AskDef { prompt: "What do you take, and when? I'll ring you at each time with Taken and Skip.", placeholder: "vitamin D at 8am and 8pm", shape: shape_med }),
];
fn shape_rem(t: &str) -> String {
    if js_re!(r"^remind\b", "i").test(t) { t.to_string() } else { format!("remind me to {t}") }
}
fn shape_list(t: &str) -> String {
    if js_re!(r"^[\w -]{2,24}:", "").test(t) { t.to_string() } else { format!("todo: {t}") }
}
fn shape_spend(t: &str) -> String {
    if js_re!(r"^(?:i )?(?:spent|paid|bought)\b", "i").test(t) { t.to_string() } else { format!("I spent {t}") }
}
fn shape_log(t: &str) -> String {
    t.to_string()
}
fn shape_med(t: &str) -> String {
    if js_re!(r"^i take\b", "i").test(t) { t.to_string() } else { format!("I take {t}") }
}
/// `ASKS[key]`
pub fn ask(key: &str) -> Option<&'static AskDef> {
    ASKS.iter().find(|(k, _)| *k == key).map(|(_, a)| a)
}
/// If a message answers one of our prompts, shape it so it reads right.
pub fn shape_answer(prompt_text: Option<&str>, text: &str) -> String {
    match ASKS.iter().find(|(_, a)| Some(a.prompt) == prompt_text) {
        Some((_, a)) => (a.shape)(js_trim(text)),
        None => text.to_string(),
    }
}

/* ---------------- the panels ---------------- */

/// JS `String(x)` of a preference, or None when it is null/undefined (for `prefs.x ?? fallback`).
pub(crate) fn pref_string(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.as_f64().map(js_num_str).unwrap_or_else(|| n.to_string())),
        Value::Bool(b) => Some(b.to_string()),
        Value::Array(a) => Some(a.iter().map(|x| pref_string(x).unwrap_or_default()).collect::<Vec<_>>().join(",")),
        Value::Object(_) => Some("[object Object]".into()),
    }
}
/// `PERSONAS[key]?.label`
pub(crate) fn persona_label(key: &str) -> Option<&'static str> {
    persona_list().iter().find(|(k, _, _)| *k == key).map(|(_, l, _)| *l)
}

fn first(u: &User) -> Option<String> {
    u.name.as_deref().filter(|n| !n.is_empty()).map(|n| n.split(' ').next().unwrap_or("").to_string())
}
fn hhmm(d: DateTime<Utc>, tz: &str) -> String {
    d.with_timezone(&tz_of(tz)).format("%H:%M").to_string()
}
fn greeting(h: u32) -> &'static str {
    if h < 5 {
        "Still up"
    } else if h < 12 {
        "Good morning"
    } else if h < 17 {
        "Good afternoon"
    } else {
        "Good evening"
    }
}
fn start_of_day(local: &DateTime<Tz>) -> DateTime<Utc> {
    local_at(local.timezone(), local.date_naive().and_hms_opt(0, 0, 0).unwrap_or_default()).with_timezone(&Utc)
}
fn end_of_day(local: &DateTime<Tz>) -> DateTime<Utc> {
    local_at(local.timezone(), local.date_naive().and_hms_milli_opt(23, 59, 59, 999).unwrap_or_default()).with_timezone(&Utc)
}

/// What the home screen (and its picture card) shows: the next thing today, open list items, what's waiting, this week's spending.
pub async fn home_facts(db: &Db, u: &User, now: DateTime<Utc>) -> Result<HomeFacts> {
    let local = now.with_timezone(&tz_of(&u.tz));
    let end = end_of_day(&local);
    let monday = local.date_naive() - Duration::days(local.weekday().num_days_from_monday() as i64);
    let week = local_at(local.timezone(), monday.and_hms_opt(0, 0, 0).unwrap_or_default()).with_timezone(&Utc);
    let (ev, rem, pend, open, spent) = futures::try_join!(
        db.one("SELECT title, starts_at AS at FROM events WHERE user_id=$1 AND NOT deleted AND starts_at > $2 AND starts_at <= $3 ORDER BY starts_at LIMIT 1", params![u.id, now, end]),
        db.one("SELECT text AS title, due_at AS at FROM reminders WHERE user_id=$1 AND NOT done AND NOT deleted AND due_at > $2 AND due_at <= $3 ORDER BY due_at LIMIT 1", params![u.id, now, end]),
        db.one("SELECT count(*)::text AS n FROM pending_actions WHERE user_id=$1 AND resolved IS NULL AND expires_at > $2", params![u.id, now]),
        db.one("SELECT count(*)::text AS n FROM todos WHERE user_id=$1 AND NOT done", params![u.id]),
        db.one("SELECT currency, sum(amount)::text AS total FROM spend WHERE user_id=$1 AND spent_at > $2 GROUP BY currency ORDER BY sum(amount) DESC LIMIT 1", params![u.id, week]),
    )?;
    let mut next: Vec<Row> = [ev, rem].into_iter().flatten().collect();
    next.sort_by(|x, y| {
        let a = x.time("at").map(|t| t.timestamp_millis()).unwrap_or(0);
        let b = y.time("at").map(|t| t.timestamp_millis()).unwrap_or(0);
        a.cmp(&b)
    });
    let next = next.first().map(|n| NextUp { title: n.string("title"), at: n.time("at").map(|t| hhmm(t, &u.tz)).unwrap_or_default() });
    Ok(HomeFacts {
        greeting: format!("{}{}.", greeting(local.hour()), first(u).filter(|f| !f.is_empty()).map(|f| format!(", {f}")).unwrap_or_default()),
        date: local.format("%A %-d %B, %H:%M").to_string(),
        next,
        open: open.map(|r| js_number(&r.string("n"))).unwrap_or(0.0) as i64,
        pending: pend.map(|r| js_number(&r.string("n"))).unwrap_or(0.0) as i64,
        spent: spent.map(|s| Spent { amount: js_number(&s.string("total")), currency: s.string("currency") }),
        hour: local.hour(),
    })
}

/// Lines drawn like a small tree, the way a dashboard reads: one fact a line, the last one closing it.
pub fn tree(items: &[String]) -> Vec<String> {
    items.iter().enumerate().map(|(i, t)| format!("{} {t}", if i == items.len() - 1 { "└" } else { "├" })).collect()
}

async fn home(db: &Db, u: &User, now: DateTime<Utc>) -> Result<Panel> {
    let d = crate::base::dashboard::dashboard_facts(db, u, now).await?;
    let mut lines = vec![format!("**{}**", d.greeting), format!("_{}, updated {}_", d.date, d.updated), String::new()];
    let row = |r: &crate::base::dashboard::DashRow| format!("{} {}", r.time.as_deref().unwrap_or("undefined"), r.text);
    if !d.today.is_empty() {
        lines.push("**Still to come today**".into());
        lines.extend(tree(&d.today.iter().map(row).collect::<Vec<_>>()));
        lines.push(String::new());
    } else {
        lines.push("Nothing else booked today.".into());
        lines.push(String::new());
    }
    if !d.later.is_empty() {
        lines.push("**Later this week**".into());
        lines.extend(tree(&d.later.iter().map(row).collect::<Vec<_>>()));
        lines.push(String::new());
    }
    let tiles: Vec<String> = d.tiles.iter().map(|t| format!("{}: {}{}", t.label, t.value, t.note.as_deref().filter(|n| !n.is_empty()).map(|n| format!(". {n}")).unwrap_or_default())).collect();
    if !tiles.is_empty() {
        lines.extend(tree(&tiles));
    }
    let mut last: Vec<Btn> = app_button().into_iter().collect();
    last.push(Btn::new("Refresh", "p:home"));
    last.push(OK());
    Ok(Panel {
        text: js_trim(&lines.join("\n")).to_string(),
        card: Some("home".into()),
        rows: vec![
            vec![Btn::new("Today ›", "p:today"), Btn::new("Lists ›", "p:lists")],
            vec![Btn::new("Health ›", "p:health"), Btn::new("Money ›", "p:money")],
            vec![Btn::new("Trips ›", "p:trips"), Btn::new("Safety ›", "p:safety")],
            vec![Btn::new("Play ›", "p:play"), Btn::new("You ›", "p:you")],
            vec![Btn::new("Settings ›", "p:settings"), Btn::new("Everything ›", "ev:home")],
            last,
        ],
    })
}

async fn today(db: &Db, u: &User, now: DateTime<Utc>) -> Result<Panel> {
    Ok(Panel {
        text: crate::modules::digest::build_digest(db, u, now, true).await?,
        card: Some("today".into()),
        rows: vec![vec![Btn::new("Add a reminder", "p:ask:rem"), Btn::new("Lists ›", "p:lists")], nav("home")],
    })
}

async fn list_names(db: &Db, u: &User) -> Result<Vec<(String, f64)>> {
    Ok(db
        .query("SELECT list, count(*)::text AS n FROM todos WHERE user_id=$1 AND NOT done GROUP BY list ORDER BY list", params![u.id])
        .await?
        .iter()
        .map(|r| (r.string("list"), js_number(&r.string("n"))))
        .collect())
}

async fn lists(db: &Db, u: &User) -> Result<Panel> {
    let names = list_names(db, u).await?;
    if names.is_empty() {
        return Ok(Panel {
            text: "**Your lists**\n\nNothing open. Add something, or say \"I need to buy rice and eggs\".".into(),
            card: Some("lists".into()),
            rows: vec![vec![Btn::new("Add something", "p:ask:list")], nav("home")],
        });
    }
    let mut rows: Vec<Vec<Btn>> = Vec::new();
    let mut i = 0;
    while i < names.len().min(10) {
        rows.push(names[i..(i + 2).min(names.len())].iter().enumerate().map(|(j, (l, n))| Btn::new(format!("{} · {} ›", cap_first(l), js_num_str(*n)), format!("p:list:{}", i + j))).collect());
        i += 2;
    }
    let lines: Vec<String> = names.iter().map(|(l, n)| format!("{}, {} open", cap_first(l), js_num_str(*n))).collect();
    rows.push(vec![Btn::new("Add something", "p:ask:list")]);
    rows.push(nav("home"));
    Ok(Panel { text: format!("**Your lists**\n\n{}", tree(&lines).join("\n")), card: Some("lists".into()), rows })
}

/// `Number(x)` as an array index (`arr[Number(x)]`): only a whole, non-negative number reads an element.
pub(crate) fn index_of(x: Option<&str>) -> Option<usize> {
    let n = x.map(js_number).unwrap_or(f64::NAN);
    (n.is_finite() && n >= 0.0 && n.fract() == 0.0).then_some(n as usize)
}

async fn one_list(db: &Db, u: &User, i: Option<usize>) -> Result<Panel> {
    let names = list_names(db, u).await?;
    let Some((i, name)) = i.and_then(|i| names.get(i).map(|(l, _)| (i, l.clone()))).filter(|(_, l)| !l.is_empty()) else {
        return lists(db, u).await;
    };
    let items = db.query("SELECT id, text FROM todos WHERE user_id=$1 AND list=$2 AND NOT done ORDER BY id LIMIT 14", params![u.id, name.clone()]).await?;
    let mut rows: Vec<Vec<Btn>> = items.iter().map(|t| vec![Btn::new(js_slice(&format!("○  {}", t.string("text")), 0, Some(60)), format!("p:tick:{}:{i}", t.int("id")))]).collect();
    rows.push(vec![Btn::new("Add something", "p:ask:list")]);
    rows.push(nav("lists"));
    Ok(Panel { text: format!("**{}**\n\n{} open. Tap one to tick it off.", cap_first(&name), items.len()), card: Some("lists".into()), rows })
}

async fn health(db: &Db, u: &User, now: DateTime<Utc>) -> Result<Panel> {
    use crate::modules::cycle::{cycle_picture, cycle_prefs, cycle_rows, describe_cycle};
    let day = now.with_timezone(&tz_of(&u.tz));
    let iso = day.format("%Y-%m-%d").to_string();
    let mut lines: Vec<String> = vec!["**Health**".into(), String::new()];
    let pic = cycle_picture(&cycle_rows(db, u.id).await?, &cycle_prefs(u), &iso);
    let cyc = describe_cycle(&pic, &iso);
    if !cyc.is_empty() {
        lines.push("**Cycle**".into());
        lines.extend(cyc);
        lines.push(String::new());
    }
    let meds = db
        .query(
            "SELECT m.name, m.times, (SELECT count(*) FROM medication_logs l WHERE l.medication_id=m.id AND l.status='taken' AND l.scheduled_for >= $2 AND l.scheduled_for < $3)::text AS taken
     FROM medications m WHERE m.user_id=$1 AND m.active ORDER BY m.name",
            params![u.id, start_of_day(&day), end_of_day(&day)],
        )
        .await?;
    if !meds.is_empty() {
        lines.push("**Medication today**".into());
        lines.extend(meds.iter().map(|m| format!("{}: {} of {} taken", cap_first(&m.string("name")), m.string("taken"), m.strings("times").len())));
        lines.push(String::new());
    }
    let since = local_at(day.timezone(), day.naive_local() - Duration::days(7)).with_timezone(&Utc);
    let (sleep, weight, mood) = futures::try_join!(
        db.one("SELECT AVG(value)::text AS a, count(*)::text AS n FROM measures WHERE user_id=$1 AND name='sleep' AND at >= $2", params![u.id, since]),
        db.one("SELECT value::text, unit FROM measures WHERE user_id=$1 AND name='weight' ORDER BY at DESC LIMIT 1", params![u.id]),
        db.one("SELECT value::text FROM measures WHERE user_id=$1 AND name='mood' ORDER BY at DESC LIMIT 1", params![u.id]),
    )?;
    let mut body: Vec<String> = Vec::new();
    if let Some(a) = sleep.as_ref().and_then(|s| s.str("a")).filter(|a| !a.is_empty()) {
        body.push(format!("Sleep: about {} hours a night", js_num_str(js_round(js_number(&a) * 10.0) / 10.0)));
    }
    if let Some(w) = &weight {
        let unit = w.str("unit").filter(|x| !x.is_empty()).map(|x| format!(" {x}")).unwrap_or_default();
        body.push(format!("Weight: {}{unit}, last logged", js_num_str(js_number(&w.string("value")))));
    }
    if let Some(m) = &mood {
        body.push(format!("Mood: {}, last logged", js_num_str(js_number(&m.string("value")))));
    }
    let habits = db
        .query(
            "SELECT h.name, (SELECT count(*) FROM habit_checkins c WHERE c.habit_id=h.id AND c.day >= $2::date)::text AS n, h.target_per_week AS target FROM habits h WHERE h.user_id=$1 AND h.active ORDER BY h.name",
            params![u.id, since],
        )
        .await?;
    body.extend(habits.iter().map(|h| format!("{}: {} of {}", cap_first(&h.string("name")), h.string("n"), h.str("target").unwrap_or_else(|| "null".into()))));
    if !body.is_empty() {
        lines.push("**This week**".into());
        lines.extend(body);
    }
    if lines.len() == 2 {
        lines.push("Nothing tracked yet. Try \"slept 7 hours\", \"I take vitamin D at 8\" or \"my period started today\".".into());
    }
    let mut first_row = vec![Btn::new("Log something", "p:ask:log")];
    if !meds.is_empty() {
        first_row.push(Btn::new("Took my meds", "say:took my meds"));
    }
    Ok(Panel {
        text: js_trim(&lines.join("\n")).to_string(),
        card: Some("health".into()),
        rows: vec![first_row, vec![Btn::new("Doctor summary", "say:summary for my doctor"), Btn::new("Repair a streak", "say:repair my streak")], nav("home")],
    })
}

async fn via_action(db: &Db, u: &User, now: DateTime<Utc>, action: &str, args: Value) -> Result<String> {
    let Some(a) = crate::policy::registry::get_action(action) else { return Ok("That isn't available here.".into()) };
    let parsed = crate::policy::schema::check(&a.schema, &args).map_err(|e| anyhow!(e))?;
    Ok((a.run)(parsed, Ctx::new(db.clone(), u.clone(), now).with_source("[panel]")).await?.reply)
}

async fn money(db: &Db, u: &User, now: DateTime<Utc>, range: &str) -> Result<Panel> {
    let toggle = if range == "week" { Btn::new("This month", "p:money:month") } else { Btn::new("This week", "p:money") };
    Ok(Panel {
        text: format!("**Money**\n\n{}", via_action(db, u, now, "spend.summary", json!({ "range": range })).await?),
        card: Some("money".into()),
        rows: vec![
            vec![toggle, Btn::new("Log a spend", "p:ask:spend")],
            vec![Btn::new("Who owes me", "say:who owes me"), Btn::new("Subscriptions", "say:my subscriptions")],
            nav("home"),
        ],
    })
}

async fn trips(db: &Db, u: &User, now: DateTime<Utc>) -> Result<Panel> {
    Ok(Panel { text: format!("**Trips**\n\n{}", via_action(db, u, now, "trip.show", json!({})).await?), card: Some("trips".into()), rows: vec![nav("home")] })
}

async fn safety(db: &Db, u: &User, now: DateTime<Utc>) -> Result<Panel> {
    let _ = now;
    let n = |sql: &'static str| async move { db.one(sql, params![u.id]).await.ok().flatten().map(|r| js_number(&r.string("n"))).unwrap_or(0.0) };
    let (contacts, card, checkin, incidents, legacy) = futures::join!(
        n("SELECT count(*)::text AS n FROM safety_contacts WHERE user_id=$1 AND status='confirmed'"),
        n("SELECT count(*)::text AS n FROM safety_ice WHERE user_id=$1"),
        async { db.one("SELECT due_at, about FROM safety_checkins WHERE user_id=$1 AND status='active' ORDER BY due_at LIMIT 1", params![u.id]).await.ok().flatten() },
        n("SELECT count(*)::text AS n FROM safety_incidents WHERE user_id=$1"),
        async { db.one("SELECT status FROM safety_legacy WHERE user_id=$1", params![u.id]).await.ok().flatten() },
    );
    let legacy_status = legacy.and_then(|l| l.str("status")).filter(|s| !s.is_empty() && s != "off").unwrap_or_else(|| "off".into());
    let lines = tree(&[
        match &checkin {
            Some(c) => format!(
                "Check-in due at {}{}",
                c.time("due_at").map(|t| hhmm(t, &u.tz)).unwrap_or_default(),
                c.str("about").filter(|a| !a.is_empty()).map(|a| format!(": {a}")).unwrap_or_default()
            ),
            None => "No check-in running".into(),
        },
        if contacts != 0.0 { format!("{} safety contact{}", js_num_str(contacts), if contacts == 1.0 { "" } else { "s" }) } else { "No safety contacts yet".into() },
        if card != 0.0 { "Emergency card ready".into() } else { "No emergency card yet".into() },
        if incidents != 0.0 { format!("Incident log: {} entr{}, kept private", js_num_str(incidents), if incidents == 1.0 { "y" } else { "ies" }) } else { "Incident log: empty".into() },
        format!("If something happens to me: {legacy_status}"),
    ]);
    let mut text = vec!["**Safety**".to_string(), String::new()];
    text.extend(lines);
    text.push(String::new());
    text.push("_Forward me any message that feels off, and I'll give it a second look._".into());
    let first_row = if checkin.is_some() {
        vec![Btn::new("I'm safe", "say:I'm safe").styled("success"), Btn::new("15 more minutes", "say:give me 15 more minutes")]
    } else {
        vec![Btn::new("Check on me", "say:check on me"), Btn::new("Safety contacts", "say:my safety contacts")]
    };
    let mut card_row = vec![if card != 0.0 { Btn::new("Emergency card", "say:show my emergency card") } else { Btn::new("Set up my card", "say:set up my emergency card") }];
    if card != 0.0 {
        card_row.push(Btn::new("Lock-screen card", "say:emergency card picture"));
    }
    let mut log_row = vec![Btn::new("Incident log", "say:show my incident log")];
    if incidents != 0.0 {
        log_row.push(Btn::new("Export as PDF", "say:export my incident log"));
    }
    Ok(Panel { text: text.join("\n"), card: Some("safety".into()), rows: vec![first_row, card_row, log_row, nav("home")] })
}

async fn you(db: &Db, u: &User) -> Result<Panel> {
    use crate::base::pipthings::{carried, kept_days, things as all_things, things_line};
    let days = kept_days(db, u.id).await?;
    let carrying = carried(&u.prefs);
    let next = all_things().iter().find(|t| !carrying.iter().any(|x| x.key == t.key));
    let mem = db.one("SELECT count(*)::text AS n FROM memories WHERE user_id=$1", params![u.id]).await.ok().flatten().map(|r| js_number(&r.string("n"))).unwrap_or(0.0);
    let mut text = vec!["**You**".to_string(), String::new()];
    text.extend(tree(&[
        if !carrying.is_empty() { things_line(&carrying) } else { "Pip isn't carrying anything yet".into() },
        format!("{days} day{} kept{}", if days == 1 { "" } else { "s" }, next.map(|n| format!(", {} to {}", (n.at - days).max(0), n.name)).unwrap_or_default()),
        format!("{} thing{} I remember about you", js_num_str(mem), if mem == 1.0 { "" } else { "s" }),
        "Chat history kept 180 days".into(),
    ]));
    text.push(String::new());
    text.push("_Your data is yours. Take a copy any time, or delete it all._".into());
    let mut rows = vec![
        vec![Btn::new("Pip's things", "say:pip's things"), Btn::new("What you remember", "say:what do you know about me")],
        vec![Btn::new("Export my data", "say:export my data"), Btn::new("Delete my account", "say:delete my account").styled("danger")],
    ];
    if !web_address().is_empty() {
        rows.push(vec![Btn::new("Privacy", "p:privacy")]);
    }
    rows.push(nav("home"));
    Ok(Panel { text: text.join("\n"), card: Some("you".into()), rows })
}

fn privacy() -> Panel {
    let w = js_re!(r"\/$", "").replace(&web_address(), "");
    let mut text = vec!["**Privacy, in short**".to_string(), String::new()];
    text.extend(tree(&[
        "What you keep with me is used to help you, never sold or shown to anyone else".into(),
        "Passwords, seed phrases, keys and card numbers are never saved".into(),
        "Groups never see anything personal".into(),
        "Nothing spends money or reaches someone without your yes".into(),
        "Chat history goes after 180 days; the rest stays until you delete it".into(),
    ]));
    text.push(String::new());
    text.push(if w.is_empty() { String::new() } else { format!("The whole thing: {w}/privacy") });
    Panel { text: js_trim(&text.join("\n")).to_string(), card: Some("you".into()), rows: vec![nav("you")] }
}

fn play() -> Panel {
    Panel {
        text: "**Play**\n\nA quick game, a decision, or a roast.".into(),
        card: Some("play".into()),
        rows: vec![
            vec![Btn::new("Trivia", "g:new:trivia"), Btn::new("Would you rather", "g:new:wyr")],
            vec![Btn::new("A riddle", "g:new:riddle"), Btn::new("Surprise me", "g:new:any")],
            vec![Btn::new("Roll a dice", "say:roll a dice"), Btn::new("Roast my week", "say:roast me")],
            vec![Btn::new("Pip's things", "say:pip's things")],
            nav("home"),
        ],
    }
}

fn vr_label(k: &str) -> Option<&'static str> {
    match k {
        "mirror" => Some("when you send voice"),
        "always" => Some("always"),
        "off" => Some("never"),
        _ => None,
    }
}
fn vr_next(k: &str) -> Option<&'static str> {
    match k {
        "mirror" => Some("always"),
        "always" => Some("off"),
        "off" => Some("mirror"),
        _ => None,
    }
}

fn custom_persona(u: &User) -> bool {
    matches!(u.pref("personaCustom"), Value::String(s) if !s.is_empty())
}

fn settings(u: &User) -> Panel {
    let vr = pref_string(u.pref("voiceReplies")).unwrap_or_else(|| "mirror".into());
    let voice = pref_string(u.pref("ttsVoice")).unwrap_or_else(|| "warm".into());
    let persona = if custom_persona(u) {
        "your own".to_string()
    } else {
        persona_label(&pref_string(u.pref("persona")).unwrap_or_else(|| "plain".into())).unwrap_or("Plain").to_string()
    };
    let hh = |h: i64| format!("{:0>2}:00", h);
    let calm = u.pref("calm") == &Value::Bool(true);
    let reacts = u.pref("reactions") != &Value::Bool(false);
    let topics = match u.pref("topics") {
        Value::Object(m) => !m.is_empty(),
        Value::Array(a) => !a.is_empty(),
        _ => false,
    };
    let mut text = vec!["**Settings**".to_string(), String::new()];
    text.extend(tree(&[
        format!("Voice replies: {}", vr_label(&vr).map(str::to_string).unwrap_or_else(|| vr.clone())),
        format!("Voice: {voice}"),
        format!("Personality: {persona}"),
        format!("Morning brief: {}", hh(u.digest_hour)),
        format!("Quiet hours: {} to {}", hh(u.quiet_start), hh(u.quiet_end)),
        format!("Calm mode: {}", if calm { "on" } else { "off" }),
        format!("Quick logs: {}", if reacts { "a reaction" } else { "a reply" }),
        format!("Topics: {}", if topics { "on" } else { "off" }),
        format!("Menu picture: {}", if u.pref("menuCard") == &Value::Bool(false) { "off" } else { "on" }),
    ]));
    text.push(String::new());
    text.push("_Tap to change. Everything else, just say it._".into());
    Panel {
        text: text.join("\n"),
        card: Some("settings".into()),
        rows: vec![
            vec![Btn::new(format!("Switch voice replies to {}", vr_next(&vr).and_then(vr_label).unwrap_or("on")), "p:set:vr")],
            vec![Btn::new("Change voice ›", "p:set:voice"), Btn::new("Personality ›", "p:persona")],
            vec![Btn::new("Brief earlier", "p:set:brief:-1"), Btn::new("Brief later", "p:set:brief:1")],
            vec![Btn::new(if calm { "Calm mode off" } else { "Calm mode on" }, format!("say:calm mode {}", if calm { "off" } else { "on" })), Btn::new("Quiet day", "say:quiet day")],
            vec![
                Btn::new(if reacts { "Reply to my logs" } else { "React to my logs" }, format!("say:{}", if reacts { "reply to my logs" } else { "react to my logs" })),
                Btn::new(if topics { "Stop using topics" } else { "Use topics" }, format!("say:{}", if topics { "stop using topics" } else { "use topics" })),
            ],
            nav("home"),
        ],
    }
}

fn personas(u: &User) -> Panel {
    let cur = if custom_persona(u) { String::new() } else { pref_string(u.pref("persona")).unwrap_or_else(|| "plain".into()) };
    let keys: Vec<(&str, &str)> = persona_list().iter().map(|(k, l, _)| (*k, *l)).collect();
    let mut rows: Vec<Vec<Btn>> = keys
        .chunks(2)
        .map(|pair| {
            pair.iter()
                .map(|(k, l)| {
                    let b = Btn::new(if *k == cur { format!("{l} · now") } else { l.to_string() }, format!("p:persona:{k}"));
                    if *k == cur { b.styled("primary") } else { b }
                })
                .collect()
        })
        .collect();
    rows.push(nav("settings"));
    Panel { text: "**Personality**\n\nHow I talk to you. Or describe your own, like \"talk like a tired pirate\".".into(), card: Some("settings".into()), rows }
}

/* ---------------- routing ---------------- */

async fn fresh(db: &Db, id: i64) -> Result<User> {
    db.one("SELECT * FROM users WHERE id=$1", params![id])
        .await?
        .map(|r| User::from_row(&r))
        .ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'prefs')"))
}
fn ctx_of(db: &Db, u: &User, now: DateTime<Utc>) -> Ctx {
    Ctx::new(db.clone(), u.clone(), now).with_source("[panel]")
}

/// Everything a "p:…" button can do. Null panel means: nothing to redraw. `panel(db, user, key, now = new Date())`
pub async fn panel(db: &Db, user: &User, key: &str, now: DateTime<Utc>) -> Result<PanelResult> {
    let parts: Vec<&str> = key.split(':').collect();
    let k = parts[0];
    let a = parts.get(1).copied();
    let b = parts.get(2).copied();
    Ok(match k {
        "home" => PanelResult::of(home(db, user, now).await?),
        "ok" => PanelResult { panel: None, close: true, ..Default::default() },
        "today" => PanelResult::of(today(db, user, now).await?),
        "lists" => PanelResult::of(lists(db, user).await?),
        "list" => PanelResult::of(one_list(db, user, index_of(a)).await?),
        "tick" => {
            let id = a.map(js_number).unwrap_or(f64::NAN);
            let row = db.one("UPDATE todos SET done=true WHERE id=$1 AND user_id=$2 AND NOT done RETURNING text", params![id, user.id]).await?;
            PanelResult { panel: Some(one_list(db, user, index_of(b)).await?), toast: row.map(|r| format!("Ticked: {}", r.string("text"))), ..Default::default() }
        }
        "health" => PanelResult::of(health(db, user, now).await?),
        "money" => PanelResult::of(money(db, user, now, if a == Some("month") { "month" } else { "week" }).await?),
        "trips" => PanelResult::of(trips(db, user, now).await?),
        "play" => PanelResult::of(play()),
        "safety" => PanelResult::of(safety(db, user, now).await?),
        "you" => PanelResult::of(you(db, user).await?),
        "privacy" => PanelResult::of(privacy()),
        "settings" => PanelResult::of(settings(user)),
        "persona" => match a.filter(|a| !a.is_empty()).and_then(|a| persona_label(a).map(|l| (a, l))) {
            Some((a, label)) => {
                propose(&ctx_of(db, user, now), "persona.set", json!({ "preset": a })).await?;
                PanelResult { panel: Some(settings(&fresh(db, user.id).await?)), toast: Some(format!("Personality: {label}")), ..Default::default() }
            }
            None => PanelResult::of(personas(user)),
        },
        "set" => {
            if a == Some("vr") {
                let cur = pref_string(user.pref("voiceReplies")).unwrap_or_else(|| "mirror".into());
                let next = vr_next(&cur).unwrap_or("mirror");
                propose(&ctx_of(db, user, now), "speech.settings", json!({ "replies": next })).await?;
                return Ok(PanelResult {
                    panel: Some(settings(&fresh(db, user.id).await?)),
                    toast: Some(format!("Voice replies: {}", vr_label(next).unwrap_or("undefined"))),
                    ..Default::default()
                });
            }
            if a == Some("voice") {
                let keys: Vec<&str> = crate::base::media::VOICES.iter().map(|(k, _)| *k).collect();
                let cur = pref_string(user.pref("ttsVoice")).unwrap_or_else(|| "warm".into());
                let idx = keys.iter().position(|k| *k == cur).map(|i| i as i64).unwrap_or(-1);
                let next = keys[((idx + 1) as usize) % keys.len()];
                propose(&ctx_of(db, user, now), "speech.settings", json!({ "voice": next })).await?;
                return Ok(PanelResult {
                    panel: Some(settings(&fresh(db, user.id).await?)),
                    toast: Some(format!("Voice: {next}. Say \"read that to me\" to hear it.")),
                    ..Default::default()
                });
            }
            if a == Some("brief") {
                let step = b.map(js_number).filter(|x| !x.is_nan() && *x != 0.0).unwrap_or(0.0);
                let h = (user.digest_hour as f64 + step).clamp(0.0, 23.0);
                if h != user.digest_hour as f64 {
                    propose(&ctx_of(db, user, now), "settings.update", json!({ "digest_hour": num(h) })).await?;
                }
                return Ok(PanelResult {
                    panel: Some(settings(&fresh(db, user.id).await?)),
                    toast: Some(format!("Morning brief at {:0>2}:00", js_num_str(h))),
                    ..Default::default()
                });
            }
            PanelResult::of(settings(user))
        }
        "ask" => {
            let key = ["rem", "list", "spend", "log", "med"].into_iter().find(|k| Some(*k) == a).unwrap_or("log");
            PanelResult { panel: None, ask: Some(key), ..Default::default() }
        }
        _ => PanelResult::of(home(db, user, now).await?),
    })
}
