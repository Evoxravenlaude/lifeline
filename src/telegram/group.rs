//! Port of `lifeline-ts/src/telegram/group.ts` (495 lines of TypeScript).
//!
//! lifeline in a Telegram group: things friends do together, and nothing personal.
//!   /split 120 dinner @ana @ben   split a bill; each person taps "I've paid" when they have
//!   /tab                          who still owes what in this group
//!   /list rice, eggs | /list      one shared list, ticked with a tap
//!   /when movie night             a poll of the next few evenings
//!   /trivia                       a quiz poll for everyone
//!   /birthday 12 March            lifeline says happy birthday here on the day
//! Personal things (reminders, health, money) never come out in a group: a group message never reaches
//! handleMessage. Help and mistakes are shown only to the person who asked, so the chat stays tidy.
//! Only someone in the lifeline circle can bring the bot into a group.

use crate::base::money::{money, user_currency};
use crate::base::plugins::{add_capability, add_schema, Card};
use crate::base::time::parse_money;
use crate::prelude::*;
use base64::Engine as _;
use chrono::{LocalResult, NaiveDate, NaiveDateTime};

const SCHEMA_1: &str = "CREATE TABLE IF NOT EXISTS group_chats (chat_id BIGINT PRIMARY KEY, title TEXT, added_by INT REFERENCES users(id), tz TEXT NOT NULL DEFAULT 'UTC', currency TEXT, active BOOLEAN NOT NULL DEFAULT true, created_at TIMESTAMPTZ DEFAULT now());
CREATE TABLE IF NOT EXISTS group_bills (id SERIAL PRIMARY KEY, chat_id BIGINT NOT NULL, title TEXT NOT NULL, amount NUMERIC NOT NULL, currency TEXT, payer_name TEXT NOT NULL, payer_tg BIGINT, created_at TIMESTAMPTZ DEFAULT now());
CREATE TABLE IF NOT EXISTS group_shares (id SERIAL PRIMARY KEY, bill_id INT NOT NULL REFERENCES group_bills(id) ON DELETE CASCADE, name TEXT NOT NULL, username TEXT, tg_id BIGINT, share NUMERIC NOT NULL, paid BOOLEAN NOT NULL DEFAULT false);
CREATE TABLE IF NOT EXISTS group_items (id SERIAL PRIMARY KEY, chat_id BIGINT NOT NULL, text TEXT NOT NULL, done BOOLEAN NOT NULL DEFAULT false, added_by TEXT, created_at TIMESTAMPTZ DEFAULT now());
CREATE TABLE IF NOT EXISTS group_birthdays (chat_id BIGINT NOT NULL, tg_id BIGINT NOT NULL, name TEXT NOT NULL, month INT NOT NULL, day INT NOT NULL, last_sent DATE, PRIMARY KEY (chat_id, tg_id))";
const SCHEMA_2: &str = "ALTER TABLE group_bills ADD COLUMN IF NOT EXISTS msg_id BIGINT;
CREATE TABLE IF NOT EXISTS group_polls (poll_id TEXT PRIMARY KEY, chat_id BIGINT NOT NULL, msg_id BIGINT, what TEXT NOT NULL, options JSONB NOT NULL, at_hour INT NOT NULL DEFAULT 19, at_minute INT NOT NULL DEFAULT 0, created_by BIGINT, closes_at TIMESTAMPTZ NOT NULL, closed BOOLEAN NOT NULL DEFAULT false, created_at TIMESTAMPTZ DEFAULT now());
CREATE TABLE IF NOT EXISTS group_votes (poll_id TEXT NOT NULL, tg_id BIGINT NOT NULL, name TEXT NOT NULL, options INT[] NOT NULL, PRIMARY KEY (poll_id, tg_id));
CREATE TABLE IF NOT EXISTS group_cards (id SERIAL PRIMARY KEY, chat_id BIGINT NOT NULL, name TEXT NOT NULL, username TEXT, tg_id BIGINT, day DATE NOT NULL, prompt_msg BIGINT, created_by BIGINT, sent BOOLEAN NOT NULL DEFAULT false, cancelled BOOLEAN NOT NULL DEFAULT false, created_at TIMESTAMPTZ DEFAULT now());
CREATE TABLE IF NOT EXISTS group_card_voices (card_id INT NOT NULL REFERENCES group_cards(id) ON DELETE CASCADE, tg_id BIGINT NOT NULL, name TEXT NOT NULL, file_id TEXT NOT NULL, seconds INT, created_at TIMESTAMPTZ DEFAULT now(), PRIMARY KEY (card_id, tg_id))";

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    // One entry per statement, split the way `applySchemas` splits each `addSchema` block, so the registered list
    // reads like the statements TypeScript runs.
    for sql in [SCHEMA_1, SCHEMA_2] {
        for stmt in js_re!(r";\s*\n", "").split(sql).iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
            add_schema(stmt);
        }
    }
    add_capability(
        Card {
            key: "groups".into(),
            name: "In a group chat".into(),
            cues: ["group", "split the bill", "split", "shared list", "find a time", "group chat", "friends"].iter().map(|s| s.to_string()).collect(),
            what: "Add me to a group and I help with what you do together: split a bill (each person sees their own share privately) and see who's paid, keep one shared list, make a poll to find a time and send the invite when it closes, run trivia, say happy birthday on the day, and record a voice card where everyone leaves a short message that lands together at midnight. Nothing personal of anyone's ever shows up there.".into(),
            say: ["/split 120 dinner @ana @ben", "/list rice, eggs", "/when movie night 8pm", "/card @ada 12 March"].iter().map(|s| s.to_string()).collect(),
            then: "Help and mistakes are shown only to whoever asked, so the group's chat stays about the group.".into(),
            limits: None,
        },
        "People",
    );
}

/// `Person { id?, name, username? }`
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Person {
    pub id: Option<i64>,
    pub name: String,
    pub username: Option<String>,
}
/// `GroupMsg`: `from` always has an id.
#[derive(Debug, Clone, PartialEq)]
pub struct GroupMsg {
    pub chat_id: i64,
    pub title: Option<String>,
    pub from: Person,
    pub cmd: String,
    pub args: String,
    pub mentions: Vec<Person>,
}
/// `GroupBtn { label, data }`
pub type GroupBtn = Button;
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Poll {
    pub question: String,
    pub options: Vec<String>,
    pub correct: Option<usize>,
    pub explanation: Option<String>,
    pub multiple: Option<bool>,
}
/// One option of a time poll: what it says and the day it stands for (null for "None of these work").
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PollOption {
    pub label: String,
    pub date: Option<String>,
}
#[derive(Debug, Clone, PartialEq)]
pub struct RememberPoll {
    pub what: String,
    pub options: Vec<PollOption>,
    pub hour: i64,
    pub minute: i64,
}
/// After posting: what the posted message was for, so the bot can remember its id (a bill, a poll, a card).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Remember {
    pub bill: Option<i64>,
    pub poll: Option<RememberPoll>,
    pub card: Option<i64>,
}
/// A message shown to one person, inside the group (their share of a bill).
#[derive(Debug, Clone, PartialEq)]
pub struct Privately {
    pub tg_id: i64,
    pub text: String,
    pub buttons: Option<Vec<Vec<GroupBtn>>>,
}
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GroupOut {
    pub text: Option<String>,
    pub buttons: Option<Vec<Vec<GroupBtn>>>,
    pub ephemeral: bool,
    pub poll: Option<Poll>,
    pub dm: bool,
    /// Messages shown to one person each, inside the group (their share of a bill).
    pub privately: Option<Vec<Privately>>,
    pub remember: Option<Remember>,
    /// A file to post with it (a calendar invite).
    pub file: Option<FileAtt>,
    /// Close this poll (its message id) before posting.
    pub stop_poll: Option<i64>,
}

fn say(text: impl Into<String>) -> GroupOut {
    GroupOut { text: Some(text.into()), ..Default::default() }
}
fn quiet(text: impl Into<String>) -> GroupOut {
    GroupOut { text: Some(text.into()), ephemeral: true, ..Default::default() }
}

/// `GROUP_HELP`
pub const GROUP_HELP: &str = "**In a group I do things together.**
- `/split 120 dinner @ana @ben` splits a bill
- `/tab` shows who still owes what
- `/list rice, eggs` adds to the group's list; `/list` shows it
- `/when movie night` makes a poll of the next few evenings
- `/trivia` starts a quiz
- `/birthday 12 March` and I'll say happy birthday here
- `/card @ada 12 March` records a birthday card: everyone replies with a short voice note, and it all lands together at midnight on the day
Your own things stay between you and me: message me directly for those.";

fn first(p: &Person) -> String {
    match p.username.as_deref().filter(|u| !u.is_empty()) {
        Some(u) => format!("@{u}"),
        None => p.name.split(' ').next().unwrap_or("").to_string(),
    }
}
fn amt(n: f64, cur: Option<&str>) -> String {
    match cur.filter(|c| !c.is_empty()) {
        Some(c) => money(n, c),
        None if n.is_finite() && n.fract() == 0.0 => js_num_str(n),
        None => to_fixed(n, 2),
    }
}

pub(crate) fn tz_of(name: &str) -> Tz {
    name.parse::<Tz>().unwrap_or(Tz::UTC)
}
/// A wall-clock time in a zone, the way luxon settles it (a gap moves forward, an overlap takes the earlier).
pub(crate) fn local_at(tz: Tz, n: NaiveDateTime) -> DateTime<Tz> {
    match tz.from_local_datetime(&n) {
        LocalResult::Single(d) => d,
        LocalResult::Ambiguous(a, _) => a,
        LocalResult::None => tz.from_local_datetime(&(n + Duration::hours(1))).earliest().unwrap_or_else(|| tz.from_utc_datetime(&n)),
    }
}
/// luxon `toISO()`: milliseconds and the offset, "Z" only for the fixed UTC zone.
fn luxon_iso(d: &DateTime<Tz>, tz_name: &str) -> String {
    let base = d.format("%Y-%m-%dT%H:%M:%S%.3f").to_string();
    let l = tz_name.to_ascii_lowercase();
    if l == "utc" || l == "gmt" {
        format!("{base}Z")
    } else {
        format!("{base}{}", d.format("%:z"))
    }
}
/// luxon's `set({ month, day })` on a date: an impossible day rolls over (Feb 30 is Mar 1 or 2).
fn date_with(year: i32, month: u32, day: u32) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(year, month, 1).map(|d| d + Duration::days(day as i64 - 1))
}
/// luxon `plus({ years: 1 })`: same month and day, clamped to the month's end.
fn plus_year(d: NaiveDate) -> NaiveDate {
    let y = d.year() + 1;
    let mut day = d.day();
    loop {
        if let Some(x) = NaiveDate::from_ymd_opt(y, d.month(), day) {
            return x;
        }
        day -= 1;
    }
}

/// Every `@name` (case-insensitive, followed by a word boundary) in `text`, as byte ranges.
/// `new RegExp(`@${name}\\b`, "ig")` for a Telegram username (letters, digits and underscores).
pub(crate) fn at_name_ranges(text: &str, name: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let pat = format!("@{name}");
    let tb = text.as_bytes();
    let pb = pat.as_bytes();
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut i = 0;
    while i + pb.len() <= tb.len() {
        if tb[i..i + pb.len()].eq_ignore_ascii_case(pb) {
            let end = i + pb.len();
            let last_word = pb.last().is_some_and(|b| word(*b));
            let next_word = tb.get(end).is_some_and(|b| word(*b));
            // `\b` after the name: a word character must not follow a word character (and vice versa).
            if last_word != next_word {
                out.push((i, end));
                i = end;
                continue;
            }
        }
        i += 1;
    }
    out
}
pub(crate) fn replace_at_name(text: &str, name: &str, with: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (a, b) in at_name_ranges(text, name) {
        out.push_str(&text[last..a]);
        out.push_str(with);
        last = b;
    }
    out.push_str(&text[last..]);
    out
}

/// A Telegram id for an @handle, when that person is in the circle (lifeline keeps handles current).
async fn tg_of_username(db: &Db, username: &str) -> Result<Option<i64>> {
    let r = db.one("SELECT COALESCE(i.external_id, u.telegram_id::text) AS id FROM users u LEFT JOIN identities i ON i.user_id=u.id AND i.channel='telegram' WHERE lower(u.prefs->>'username')=lower($1) LIMIT 1", params![username]).await?;
    let n = match &r {
        None => f64::NAN,
        Some(r) => match r.str("id") {
            None => 0.0,
            Some(s) => js_number(&s),
        },
    };
    Ok(if n.is_finite() && n > 0.0 { Some(n as i64) } else { None })
}

/// The member behind a Telegram id, without creating anyone.
pub async fn member_of(db: &Db, tg_id: i64) -> Result<Option<User>> {
    let r = db.one("SELECT u.* FROM users u LEFT JOIN identities i ON i.user_id=u.id AND i.channel='telegram' WHERE u.telegram_id=$1 OR i.external_id=$2 LIMIT 1", params![tg_id, tg_id.to_string()]).await?;
    Ok(r.as_ref().map(User::from_row))
}

/// Is lifeline switched on in this chat? It is once a circle member added it, or spoke in it.
pub async fn group_active(db: &Db, chat_id: i64, title: Option<&str>, from_tg: i64) -> Result<bool> {
    if let Some(g) = db.one("SELECT active FROM group_chats WHERE chat_id=$1", params![chat_id]).await? {
        return Ok(g.flag("active"));
    }
    let Some(m) = member_of(db, from_tg).await? else { return Ok(false) };
    activate_group(db, chat_id, title, &m).await?;
    Ok(true)
}
pub async fn activate_group(db: &Db, chat_id: i64, title: Option<&str>, by: &User) -> Result<()> {
    let tz = if by.tz.is_empty() { "UTC".to_string() } else { by.tz.clone() };
    db.query(
        "INSERT INTO group_chats (chat_id, title, added_by, tz, currency) VALUES ($1,$2,$3,$4,$5) ON CONFLICT (chat_id) DO UPDATE SET active=true, title=EXCLUDED.title",
        params![chat_id, title, by.id, tz, user_currency(by)],
    )
    .await?;
    Ok(())
}
pub async fn deactivate_group(db: &Db, chat_id: i64) -> Result<()> {
    db.query("UPDATE group_chats SET active=false WHERE chat_id=$1", params![chat_id]).await?;
    Ok(())
}
struct GroupRow {
    tz: String,
    currency: Option<String>,
}
async fn group_of(db: &Db, chat_id: i64) -> Result<Option<GroupRow>> {
    Ok(db
        .one("SELECT tz, currency, title FROM group_chats WHERE chat_id=$1", params![chat_id])
        .await?
        .map(|r| GroupRow { tz: r.string("tz"), currency: r.str("currency") }))
}

/* ---------------- split ---------------- */

async fn bill_text(db: &Db, bill_id: i64) -> Result<Option<GroupOut>> {
    let Some(b) = db.one("SELECT id, title, amount, currency, payer_name FROM group_bills WHERE id=$1", params![bill_id]).await? else {
        return Ok(None);
    };
    let cur = b.str("currency");
    let shares = db.query("SELECT name, username, share, paid FROM group_shares WHERE bill_id=$1 ORDER BY id", params![bill_id]).await?;
    let open = shares.iter().filter(|s| !s.flag("paid")).count();
    let mut distinct: Vec<f64> = Vec::new();
    for s in &shares {
        let v = s.num("share");
        if !distinct.iter().any(|d| *d == v || (d.is_nan() && v.is_nan())) {
            distinct.push(v);
        }
    }
    let each = if distinct.len() == 1 && !shares.is_empty() { format!("{} each", amt(shares[0].num("share"), cur.as_deref())) } else { String::new() };
    let mut lines = vec![
        format!("**{}, {}**", b.string("title"), amt(b.num("amount"), cur.as_deref())),
        format!("{} paid{}.", b.string("payer_name"), if each.is_empty() { String::new() } else { format!(". {each}") }),
    ];
    for s in &shares {
        let who = match s.str("username").filter(|u| !u.is_empty()) {
            Some(u) => format!("@{u}"),
            None => s.string("name"),
        };
        let state = if s.flag("paid") { "paid".to_string() } else { format!("owes {}", amt(s.num("share"), cur.as_deref())) };
        lines.push(format!("- {who}: {state}"));
    }
    lines.push(if open > 0 { String::new() } else { "All square. Thanks, everyone.".into() });
    let n = lines.len();
    let lines: Vec<String> = lines.into_iter().enumerate().filter(|(i, l)| !l.is_empty() || *i < n - 1).map(|(_, l)| l).collect();
    let id = b.int("id");
    Ok(Some(GroupOut {
        text: Some(js_trim(&lines.join("\n")).to_string()),
        buttons: if open > 0 {
            Some(vec![vec![Button::new("I've paid my share", format!("gr:pay:{id}"))], vec![Button::new("Mark all paid", format!("gr:all:{id}"))]])
        } else {
            None
        },
        ..Default::default()
    }))
}

async fn split(db: &Db, m: &GroupMsg) -> Result<GroupOut> {
    let g = group_of(db, m.chat_id).await?;
    let words = js_trim(&js_re!(r"\s+", "g").replace(&js_re!(r"@\w+", "g").replace(&m.args, " "), " ")).to_string();
    let said = parse_money(&words);
    let num = said.map(|s| (s.amount, s.currency)).or_else(|| {
        js_re!(r"(\d[\d,]*(?:\.\d+)?)\s*(k)?\b", "i").exec(&words).map(|x| {
            (js_number(&x.str(1).replace(',', "")) * if x.get(2).is_some() { 1000.0 } else { 1.0 }, String::new())
        })
    });
    let Some((amount, currency)) = num.filter(|(a, _)| *a > 0.0 && *a <= 1e10) else {
        return Ok(quiet("Tell me the amount and who's in, like `/split 120 dinner @ana @ben`. You're counted in unless you add \"not me\"."));
    };
    let between = js_re!(r"\bbetween (\d{1,2})\b|\b(\d{1,2}) ways\b", "i").exec(&words);
    let not_me = js_re!(r"\bnot me\b|\bwithout me\b", "i").test(&words);
    let stripped = js_re!(r"\b(?:between \d{1,2}|\d{1,2} ways|not me|without me|with|for|and|split)\b", "gi").replace(&words, " ");
    let stripped = js_re!(r"(?:US\$|R\$|A\$|C\$|[$€£₦¥₹₩₱₺₽₴₵₫฿₪])?\s*\d[\d,]*(?:\.\d+)?\s*(?:k\b)?\s*([A-Za-z]{2,7}\b)?", "").replace_with(&stripped, |c| match c.get(1) {
        Some(word) if !word.is_empty() && parse_money(&format!("1 {word}")).is_none() => format!(" {word} "),
        _ => " ".into(),
    });
    let stripped = js_trim(&js_re!(r"\s+", "g").replace(&stripped, " ")).to_string();
    let title = js_slice(if stripped.is_empty() { "The bill" } else { &stripped }, 0, Some(60));
    let cur: Option<String> = if !currency.is_empty() { Some(currency) } else { g.as_ref().and_then(|g| g.currency.clone()).filter(|c| !c.is_empty()) };
    let mut people: Vec<Person> = m.mentions.clone();
    if !not_me {
        people.insert(0, m.from.clone());
    }
    let snapshot = people.clone();
    people = snapshot
        .iter()
        .enumerate()
        .filter(|(i, p)| {
            snapshot.iter().position(|q| {
                (q.id.is_some_and(|x| x != 0) && q.id == p.id)
                    || (q.username.as_deref().is_some_and(|u| !u.is_empty()) && Some(q.username.as_deref().unwrap_or("").to_lowercase()) == p.username.as_ref().map(|u| u.to_lowercase()))
            }) == Some(*i)
        })
        .map(|(_, p)| p.clone())
        .collect();
    if let Some(b) = &between {
        let n = js_number(b.get(1).or(b.get(2)).unwrap_or(""));
        if n < 2.0 {
            return Ok(quiet("A split needs at least two people."));
        }
        while (people.len() as f64) < n {
            let name = format!("Person {}", people.len() + 1);
            people.push(Person { name, ..Default::default() });
        }
        people.truncate(n as usize);
    }
    if people.len() < 2 {
        return Ok(quiet("Who's in? Mention them, like `/split 60 pizza @ben @cy`, or say \"between 4\"."));
    }
    if people.len() > 30 {
        return Ok(quiet("That's more people than I can split between in one go. Thirty at most."));
    }
    let share = js_round((amount / people.len() as f64) * 100.0) / 100.0;
    let from_id = m.from.id.unwrap_or(0);
    let bill = db
        .one(
            "INSERT INTO group_bills (chat_id, title, amount, currency, payer_name, payer_tg) VALUES ($1,$2,$3,$4,$5,$6) RETURNING id",
            params![m.chat_id, cap_first(&title), amount, cur.clone(), first(&m.from), from_id],
        )
        .await?
        .ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'id')"))?;
    let bill_id = bill.int("id");
    let mut privately: Vec<Privately> = Vec::new();
    for p in &people {
        let is_payer = p.id == Some(from_id);
        let tg = match p.id {
            Some(id) => Some(id),
            None => match p.username.as_deref().filter(|u| !u.is_empty()) {
                Some(u) => tg_of_username(db, u).await?,
                None => None,
            },
        };
        db.query(
            "INSERT INTO group_shares (bill_id, name, username, tg_id, share, paid) VALUES ($1,$2,$3,$4,$5,$6)",
            params![bill_id, p.name.clone(), p.username.clone(), tg, share, is_payer],
        )
        .await?;
        // Each person's own share, shown only to them (Telegram's one-person messages in groups).
        if let Some(tg) = tg.filter(|t| *t != 0)
            && !is_payer
        {
            privately.push(Privately {
                tg_id: tg,
                text: format!("Your share of {} is {}, to {}. Only you can see this.", title.to_lowercase(), amt(share, cur.as_deref()), first(&m.from)),
                buttons: Some(vec![vec![Button::new("I've paid my share", format!("gr:pay:{bill_id}"))]]),
            });
        }
    }
    let shown = bill_text(db, bill_id).await?.unwrap_or_default();
    Ok(GroupOut { privately: Some(privately), remember: Some(Remember { bill: Some(bill_id), ..Default::default() }), ..shown })
}

async fn tab(db: &Db, m: &GroupMsg) -> Result<GroupOut> {
    let rows = db
        .query(
            "SELECT b.title, b.payer_name, s.name, s.username, s.share, b.currency FROM group_shares s JOIN group_bills b ON b.id=s.bill_id WHERE b.chat_id=$1 AND NOT s.paid ORDER BY b.id, s.id LIMIT 40",
            params![m.chat_id],
        )
        .await?;
    if rows.is_empty() {
        return Ok(say("Nobody owes anything here. All square."));
    }
    let mut lines = vec!["**Still open**".to_string()];
    for r in &rows {
        let who = match r.str("username").filter(|u| !u.is_empty()) {
            Some(u) => format!("@{u}"),
            None => r.string("name"),
        };
        lines.push(format!("- {who} owes {} {} for {}", r.string("payer_name"), amt(r.num("share"), r.str("currency").as_deref()), r.string("title").to_lowercase()));
    }
    Ok(say(lines.join("\n")))
}

/* ---------------- the group's list ---------------- */

async fn list_text(db: &Db, chat_id: i64) -> Result<GroupOut> {
    let items = db.query("SELECT id, text, done FROM group_items WHERE chat_id=$1 ORDER BY done, id LIMIT 30", params![chat_id]).await?;
    if items.is_empty() {
        return Ok(say("The group's list is empty. Add to it with `/list rice, eggs`."));
    }
    let mut buttons: Vec<Vec<GroupBtn>> = items
        .iter()
        .filter(|i| !i.flag("done"))
        .take(12)
        .map(|i| vec![Button::new(format!("Got {}", js_slice(&i.string("text"), 0, Some(30))), format!("gr:tick:{}", i.int("id")))])
        .collect();
    if items.iter().any(|i| i.flag("done")) {
        buttons.push(vec![Button::new("Clear the ticked ones", "gr:clear")]);
    }
    let mut lines = vec!["**The group's list**".to_string()];
    for i in &items {
        lines.push(format!("- {}{}", i.string("text"), if i.flag("done") { " (got it)" } else { "" }));
    }
    Ok(GroupOut { text: Some(lines.join("\n")), buttons: Some(buttons), ..Default::default() })
}
async fn list(db: &Db, m: &GroupMsg) -> Result<GroupOut> {
    let add = js_trim(&js_re!(r"^add\s+", "i").replace(&m.args, "")).to_string();
    if add.is_empty() {
        return list_text(db, m.chat_id).await;
    }
    let items: Vec<String> = js_re!(r"\s*(?:,|;|\n| and )\s*", "").split(&add).iter().map(|s| js_trim(s).to_string()).filter(|s| !s.is_empty()).take(20).collect();
    for it in &items {
        db.query("INSERT INTO group_items (chat_id, text, added_by) VALUES ($1,$2,$3)", params![m.chat_id, js_slice(it, 0, Some(80)), first(&m.from)]).await?;
    }
    let shown = list_text(db, m.chat_id).await?;
    let what = if items.len() == 1 { items[0].clone() } else { format!("{} things", items.len()) };
    let text = format!("Added {what}.\n\n{}", shown.text.clone().unwrap_or_else(|| "undefined".into()));
    Ok(GroupOut { text: Some(text), ..shown })
}

/* ---------------- polls ---------------- */

/// "/when movie night 8pm": the evenings as a poll; "/when done" closes the latest and sends the invite.
async fn when(db: &Db, m: &GroupMsg, now: DateTime<Utc>) -> Result<GroupOut> {
    if js_re!(r"^(?:done|close|stop|end|decide|pick)$", "i").test(js_trim(&m.args)) {
        let p = db.one("SELECT poll_id FROM group_polls WHERE chat_id=$1 AND NOT closed ORDER BY created_at DESC LIMIT 1", params![m.chat_id]).await?;
        let Some(p) = p else { return Ok(quiet("There's no open time poll here. Start one with `/when movie night`.")) };
        return Ok(close_poll(db, &p.string("poll_id"), now).await?.unwrap_or_else(|| quiet("Nobody's voted yet, so there's nothing to pick. Give it a little while.")));
    }
    let g = group_of(db, m.chat_id).await?;
    let mut raw = js_re!(r"[?.]+$", "").replace(js_trim(&m.args), "");
    // A time in the words ("at 8pm", "19:30") sets the invite's time; evenings default to 7pm.
    let (mut hour, mut minute) = (19i64, 0i64);
    if let Some(clock) = js_re!(r"\b(?:at\s+)?(\d{1,2})(?::(\d{2}))?\s*(am|pm)\b|\b(?:at\s+)?([01]?\d|2[0-3]):([0-5]\d)\b", "i").exec(&raw) {
        if let Some(ampm) = clock.get(3) {
            hour = (js_number(clock.str(1)) as i64 % 12) + if ampm.to_lowercase() == "pm" { 12 } else { 0 };
            minute = js_number(clock.get(2).unwrap_or("0")) as i64;
        } else {
            hour = js_number(clock.str(4)) as i64;
            minute = js_number(clock.str(5)) as i64;
        }
        let whole = clock.full().to_string();
        raw = js_trim(&js_re!(r"\s+", "g").replace(&raw.replacen(&whole, " ", 1), " ")).to_string();
    }
    let what = {
        let w = js_slice(&raw, 0, Some(120));
        if w.is_empty() { "we meet".to_string() } else { w }
    };
    let tz = g.as_ref().map(|g| g.tz.clone()).unwrap_or_else(|| "UTC".into());
    let local = now.with_timezone(&tz_of(&tz));
    let start: i64 = if local.hour() as i64 >= hour.min(17) { 1 } else { 0 };
    let days: Vec<NaiveDate> = (0..6).map(|i| local.date_naive() + Duration::days(start + i)).collect();
    let label = |d: &NaiveDate, i: usize| -> String {
        if i == 0 && start == 0 {
            (if hour >= 17 { "Tonight" } else { "Today" }).to_string()
        } else if i == 0 || (start == 0 && i == 1) {
            format!("Tomorrow, {}", d.format("%a %-d %b"))
        } else {
            d.format("%A %-d %b").to_string()
        }
    };
    let mut options: Vec<PollOption> = days.iter().enumerate().map(|(i, d)| PollOption { label: label(d, i), date: Some(d.format("%Y-%m-%d").to_string()) }).collect();
    options.push(PollOption { label: "None of these work".into(), date: None });
    Ok(GroupOut {
        poll: Some(Poll { question: format!("When works for {what}?"), options: options.iter().map(|o| o.label.clone()).collect(), multiple: Some(true), ..Default::default() }),
        remember: Some(Remember { poll: Some(RememberPoll { what, options, hour, minute }), ..Default::default() }),
        ..Default::default()
    })
}

/// Telegram calls the poll by its own id: keep what each option means and when it closes (a day later).
pub async fn remember_poll(db: &Db, chat_id: i64, poll_id: &str, msg_id: i64, by: i64, p: &RememberPoll, now: DateTime<Utc>) -> Result<()> {
    db.query(
        "INSERT INTO group_polls (poll_id, chat_id, msg_id, what, options, at_hour, at_minute, created_by, closes_at) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT (poll_id) DO NOTHING",
        params![poll_id, chat_id, msg_id, p.what.clone(), P::json(&p.options), p.hour, p.minute, by, now + Duration::milliseconds(24 * 3_600_000)],
    )
    .await?;
    Ok(())
}
/// A vote changed (Telegram sends the whole new choice; an empty one is a retraction).
pub async fn record_vote(db: &Db, poll_id: &str, voter: &Person, option_ids: &[i64]) -> Result<()> {
    if db.one("SELECT 1 AS x FROM group_polls WHERE poll_id=$1 AND NOT closed", params![poll_id]).await?.is_none() {
        return Ok(());
    }
    if option_ids.is_empty() {
        db.query("DELETE FROM group_votes WHERE poll_id=$1 AND tg_id=$2", params![poll_id, voter.id]).await?;
    } else {
        db.query(
            "INSERT INTO group_votes (poll_id, tg_id, name, options) VALUES ($1,$2,$3,$4) ON CONFLICT (poll_id, tg_id) DO UPDATE SET options=EXCLUDED.options, name=EXCLUDED.name",
            params![poll_id, voter.id, first(voter), option_ids.to_vec()],
        )
        .await?;
    }
    Ok(())
}

/// A calendar invite (.ics) for the picked evening, in the group's time zone. `inviteIcs(what, startIso, tz, minutes = 120)`
pub fn invite_ics(what: &str, start_iso: &str, tz: &str, minutes: i64) -> String {
    let _ = tz;
    let s = parse_js_date(start_iso).unwrap_or_else(|| from_ms(0));
    let f = |d: DateTime<Utc>| d.format("%Y%m%dT%H%M%SZ").to_string();
    let clean = |t: &str| js_re!(r"[\\;,]", "g").replace_with(t, |c| format!("\\{}", c.full())).replace('\n', " ");
    [
        "BEGIN:VCALENDAR".to_string(),
        "VERSION:2.0".into(),
        "PRODID:-//lifeline//group//EN".into(),
        "METHOD:PUBLISH".into(),
        "BEGIN:VEVENT".into(),
        format!("UID:{}-{}@lifeline", s.timestamp_millis(), (hash(what) as i64).abs()),
        format!("DTSTAMP:{}", f(Utc::now())),
        format!("DTSTART:{}", f(s)),
        format!("DTEND:{}", f(s + Duration::minutes(minutes))),
        format!("SUMMARY:{}", clean(&cap_first(what))),
        "END:VEVENT".into(),
        "END:VCALENDAR".into(),
        String::new(),
    ]
    .join("\r\n")
}
/// `[...t].reduce((h, c) => (h * 31 + c.charCodeAt(0)) | 0, 7)`
fn hash(t: &str) -> i32 {
    t.chars().fold(7i32, |h, c| {
        let mut buf = [0u16; 2];
        let unit = c.encode_utf16(&mut buf)[0] as i64;
        ((h as i64) * 31 + unit) as i32
    })
}

fn poll_options(r: &Row) -> Vec<PollOption> {
    serde_json::from_value(r.json("options")).unwrap_or_default()
}

/// Close a time poll: the evening most people can do wins (ties go to the sooner one), with an invite to keep.
pub async fn close_poll(db: &Db, poll_id: &str, now: DateTime<Utc>) -> Result<Option<GroupOut>> {
    let _ = now;
    let Some(p) = db.one("SELECT chat_id::text, msg_id::text, what, options, at_hour, at_minute, closed FROM group_polls WHERE poll_id=$1", params![poll_id]).await? else {
        return Ok(None);
    };
    if p.flag("closed") {
        return Ok(None);
    }
    let votes = db.query("SELECT name, options FROM group_votes WHERE poll_id=$1", params![poll_id]).await?;
    let voted: Vec<(String, Vec<i64>)> = votes.iter().map(|v| (v.string("name"), v.strings("options").iter().map(|s| js_number(s) as i64).collect())).collect();
    let what = p.string("what");
    struct Count {
        date: Option<String>,
        i: usize,
        n: usize,
        who: Vec<String>,
    }
    let counts: Vec<Count> = poll_options(&p)
        .into_iter()
        .enumerate()
        .map(|(i, o)| {
            let who: Vec<String> = voted.iter().filter(|(_, opts)| opts.contains(&(i as i64))).map(|(n, _)| n.clone()).collect();
            let n = if o.date.as_deref().is_some_and(|d| !d.is_empty()) { who.len() } else { 0 };
            Count { date: o.date, i, n, who }
        })
        .collect();
    let mut cands: Vec<&Count> = counts.iter().filter(|c| c.date.as_deref().is_some_and(|d| !d.is_empty()) && c.n > 0).collect();
    cands.sort_by(|a, b| b.n.cmp(&a.n).then(a.i.cmp(&b.i)));
    db.query("UPDATE group_polls SET closed=true WHERE poll_id=$1", params![poll_id]).await?;
    let stop = p.str("msg_id").filter(|s| !s.is_empty()).map(|s| js_number(&s) as i64);
    let Some(best) = cands.first() else {
        return Ok(Some(GroupOut {
            text: Some(format!("Nobody could make any of those for {what}. Try `/when {what}` again with other days?")),
            stop_poll: stop,
            ..Default::default()
        }));
    };
    let g = group_of(db, js_number(&p.string("chat_id")) as i64).await?;
    let tz = g.map(|g| g.tz).unwrap_or_else(|| "UTC".into());
    let date = NaiveDate::parse_from_str(best.date.as_deref().unwrap_or(""), "%Y-%m-%d").unwrap_or_default();
    let start = local_at(tz_of(&tz), date.and_hms_opt(p.int("at_hour") as u32, p.int("at_minute") as u32, 0).unwrap_or_default());
    let nice = start.format("%A %-d %B at %H:%M").to_string();
    let of = votes.len();
    let who = if best.who.len() <= 8 { format!(" ({})", best.who.join(", ")) } else { String::new() };
    let fname = {
        let s = js_re!(r"[^\w -]", "g").replace(&what, "");
        let s = js_re!(r"\s+", "g").replace(js_trim(&s), "-").to_lowercase();
        if s.is_empty() { "invite".to_string() } else { s }
    };
    Ok(Some(GroupOut {
        text: Some(
            [
                format!("**{}: {nice}**", cap_first(&what)),
                format!("{} of {of} can make it{who}. The invite is attached; tap below to put it in your lifeline calendar.", best.n),
            ]
            .join("\n"),
        ),
        buttons: Some(vec![vec![Button::new("Add to my calendar", format!("gr:cal:{}", best.i))]]),
        file: Some(FileAtt {
            data: base64::engine::general_purpose::STANDARD.encode(invite_ics(&what, &luxon_iso(&start, &tz), &tz, 120)),
            name: format!("{fname}.ics"),
            mime: "text/calendar".into(),
        }),
        stop_poll: stop,
        ..Default::default()
    }))
}
/// Polls past their day, to close on the quarter-hour timer. (chatId, out)
pub async fn due_polls(db: &Db, now: DateTime<Utc>) -> Result<Vec<(i64, GroupOut)>> {
    let rows = db.query("SELECT poll_id, chat_id::text FROM group_polls WHERE NOT closed AND closes_at <= $1", params![now]).await?;
    let mut out = Vec::new();
    for r in &rows {
        if let Some(o) = close_poll(db, &r.string("poll_id"), now).await? {
            out.push((js_number(&r.string("chat_id")) as i64, o));
        }
    }
    Ok(out)
}
#[derive(Debug, Clone, PartialEq)]
pub struct PollEvent {
    pub title: String,
    pub start_iso: String,
}
/// "Add to my calendar" under a closed poll: the latest closed poll in the chat, into the tapper's own calendar.
pub async fn poll_event(db: &Db, chat_id: i64, option: f64) -> Result<Option<PollEvent>> {
    let Some(p) = db.one("SELECT what, options, at_hour, at_minute FROM group_polls WHERE chat_id=$1 AND closed ORDER BY created_at DESC LIMIT 1", params![chat_id]).await? else {
        return Ok(None);
    };
    let opts = poll_options(&p);
    let o = if option.is_finite() && option >= 0.0 && option.fract() == 0.0 { opts.get(option as usize) } else { None };
    let Some(date) = o.and_then(|o| o.date.clone()).filter(|d| !d.is_empty()) else { return Ok(None) };
    let g = group_of(db, chat_id).await?;
    let tz = g.map(|g| g.tz).unwrap_or_else(|| "UTC".into());
    let d = NaiveDate::parse_from_str(&date, "%Y-%m-%d").unwrap_or_default();
    let start = local_at(tz_of(&tz), d.and_hms_opt(p.int("at_hour") as u32, p.int("at_minute") as u32, 0).unwrap_or_default());
    Ok(Some(PollEvent { title: cap_first(&p.string("what")), start_iso: luxon_iso(&start, &tz) }))
}
fn trivia(now: DateTime<Utc>) -> GroupOut {
    let all = crate::modules::fun::trivia();
    let i = ((now.timestamp_millis() as f64 / 1000.0) % all.len() as f64).floor() as usize;
    let (q, opts, answer, note) = all[i];
    GroupOut {
        poll: Some(Poll {
            question: q.to_string(),
            options: opts.iter().map(|s| s.to_string()).collect(),
            correct: Some(answer),
            explanation: Some(js_slice(note, 0, Some(200))),
            multiple: None,
        }),
        ..Default::default()
    }
}

/* ---------------- birthdays ---------------- */

const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DayMonth {
    pub month: u32,
    pub day: u32,
}
pub fn parse_day_month(text: &str) -> Option<DayMonth> {
    let lower = text.to_lowercase();
    let t = js_trim(&js_re!(r"(\d)(st|nd|rd|th)\b", "g").replace(&lower, "$1")).to_string();
    let month_of = |s: &str| MONTHS.iter().position(|m| *m == js_slice(s, 0, Some(3))).map(|i| i as f64 + 1.0).unwrap_or(0.0);
    let (mut day, mut month) = (0.0, 0.0);
    if let Some(m) = js_re!(r"^(\d{1,2})\s+([a-z]{3,9})\.?$", "").exec(&t) {
        day = js_number(m.str(1));
        month = month_of(m.str(2));
    } else if let Some(m) = js_re!(r"^([a-z]{3,9})\.?\s+(\d{1,2})$", "").exec(&t) {
        day = js_number(m.str(2));
        month = month_of(m.str(1));
    } else if let Some(m) = js_re!(r"^(\d{1,2})[/.-](\d{1,2})$", "").exec(&t) {
        day = js_number(m.str(1));
        month = js_number(m.str(2));
    }
    if month == 0.0 || month > 12.0 || day == 0.0 {
        return None;
    }
    NaiveDate::from_ymd_opt(2024, month as u32, day as u32).map(|_| DayMonth { month: month as u32, day: day as u32 })
}
fn month_name(month: u32) -> String {
    NaiveDate::from_ymd_opt(2024, month, 1).map(|d| d.format("%B").to_string()).unwrap_or_default()
}
async fn birthday(db: &Db, m: &GroupMsg) -> Result<GroupOut> {
    let a = js_trim(&m.args);
    let from_id = m.from.id.unwrap_or(0);
    if js_re!(r"^(?:forget|remove|delete|off)$", "i").test(a) {
        db.query("DELETE FROM group_birthdays WHERE chat_id=$1 AND tg_id=$2", params![m.chat_id, from_id]).await?;
        return Ok(quiet("Done, I've forgotten your birthday in this group."));
    }
    let Some(d) = parse_day_month(a) else {
        return Ok(quiet("Which day? Like `/birthday 12 March`. Just the day and month; your age is your business."));
    };
    let name = m.from.name.split(' ').next().unwrap_or("").to_string();
    db.query(
        "INSERT INTO group_birthdays (chat_id, tg_id, name, month, day) VALUES ($1,$2,$3,$4,$5) ON CONFLICT (chat_id, tg_id) DO UPDATE SET name=EXCLUDED.name, month=EXCLUDED.month, day=EXCLUDED.day",
        params![m.chat_id, from_id, name.clone(), d.month, d.day],
    )
    .await?;
    Ok(say(format!("Noted, {name}: {} {}. I'll say happy birthday here on the day. `/birthday forget` takes it back.", d.day, month_name(d.month))))
}

/// Birthdays due now: once a day per person, from 09:00 in the group's time zone. (chatId, text)
pub async fn due_birthdays(db: &Db, now: DateTime<Utc>) -> Result<Vec<(i64, String)>> {
    let rows = db
        .query(
            "SELECT b.chat_id::text, b.tg_id::text, b.name, b.month, b.day, to_char(b.last_sent, 'YYYY-MM-DD') AS last_sent, g.tz FROM group_birthdays b JOIN group_chats g ON g.chat_id=b.chat_id WHERE g.active",
            params![],
        )
        .await?;
    let mut by_chat: Vec<(String, Vec<String>)> = Vec::new();
    for r in &rows {
        let tz = r.str("tz").filter(|t| !t.is_empty()).unwrap_or_else(|| "UTC".into());
        let local = now.with_timezone(&tz_of(&tz));
        let today = local.format("%Y-%m-%d").to_string();
        if local.month() as i64 != r.int("month") || local.day() as i64 != r.int("day") || local.hour() < 9 || r.str("last_sent").as_deref() == Some(today.as_str()) {
            continue;
        }
        db.query("UPDATE group_birthdays SET last_sent=$3 WHERE chat_id=$1 AND tg_id=$2", params![r.string("chat_id"), r.string("tg_id"), today]).await?;
        let chat = r.string("chat_id");
        match by_chat.iter_mut().find(|(c, _)| *c == chat) {
            Some((_, names)) => names.push(r.string("name")),
            None => by_chat.push((chat, vec![r.string("name")])),
        }
    }
    Ok(by_chat
        .into_iter()
        .map(|(chat, names)| {
            let who = if names.len() == 1 { names[0].clone() } else { format!("{} and {}", names[..names.len() - 1].join(", "), names[names.len() - 1]) };
            (js_number(&chat) as i64, format!("Happy birthday, {who}. Have a good one."))
        })
        .collect())
}

/* ---------------- a voice card for someone's birthday ---------------- */

/// "/card @ada 12 March" (or "tomorrow", "friday"): everyone replies with a voice note; it lands together at midnight.
async fn card(db: &Db, m: &GroupMsg, now: DateTime<Utc>) -> Result<GroupOut> {
    let a = js_re!(r"^(?:a\s+)?(?:birthday\s+)?(?:card\s+)?for\s+", "i").replace(js_trim(&m.args), "");
    let g = group_of(db, m.chat_id).await?;
    let tz = g.map(|g| g.tz).unwrap_or_else(|| "UTC".into());
    if let Some(cancel) = js_re!(r"^(?:cancel|stop|forget)\s+(?:the\s+)?(?:card\s+(?:for\s+)?)?@?(\w[\w ]{0,40})$", "i").exec(&a) {
        let who = js_trim(cancel.str(1)).to_string();
        let r = db
            .query(
                "UPDATE group_cards SET cancelled=true WHERE chat_id=$1 AND NOT sent AND NOT cancelled AND (lower(name)=lower($2) OR lower(username)=lower($2)) RETURNING id",
                params![m.chat_id, who.clone()],
            )
            .await?;
        return Ok(quiet(if !r.is_empty() { format!("Cancelled the card for {who}. The voice notes won't be sent.") } else { "I couldn't find a card for them here.".to_string() }));
    }
    let dayword = js_re!(r"^(?:today|tomorrow|mon|tue|wed|thu|fri|sat|sun|jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec|for|on|\d)", "i");
    let who: Option<Person> = match m.mentions.first() {
        Some(p) => Some(p.clone()),
        None => js_re!(r"^([a-z][\w'-]{1,30})\b", "i").exec(&a).filter(|x| !dayword.test(x.str(1))).map(|x| Person { name: cap_first(x.str(1)), ..Default::default() }),
    };
    let Some(who) = who else {
        return Ok(quiet("Who's it for, and when? Like `/card @ada 12 March` or `/card Ada friday`."));
    };
    // `.replace(new RegExp(`^${who.name.replace(/[^\w]/g, "")}\\b`, "i"), " ")`: the name is ASCII word characters only.
    let rest = js_re!(r"@\w+", "").replace(&a, " ");
    let key = js_re!(r"[^\w]", "g").replace(&who.name, "");
    let rest = {
        let kb = key.as_bytes();
        let rb = rest.as_bytes();
        let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
        let starts = rb.len() >= kb.len() && rb[..kb.len()].eq_ignore_ascii_case(kb);
        let boundary = {
            let before = kb.last().is_some_and(|b| word(*b));
            let after = rb.get(kb.len()).is_some_and(|b| word(*b));
            before != after
        };
        if starts && boundary { format!(" {}", &rest[kb.len()..]) } else { rest }
    };
    let rest = js_re!(r"\b(?:for|on|is|birthday|bday)\b", "gi").replace(&rest, " ");
    let rest = js_trim(&js_re!(r"\s+", "g").replace(&rest, " ")).to_string();
    let local = now.with_timezone(&tz_of(&tz)).date_naive();
    let mut day: Option<NaiveDate> = None;
    if let Some(dm) = parse_day_month(&rest) {
        let mut d = date_with(local.year(), dm.month, dm.day).unwrap_or(local);
        if d < local {
            d = plus_year(d);
        }
        day = Some(d);
    } else if js_re!(r"^tomorrow$", "i").test(&rest) {
        day = Some(local + Duration::days(1));
    } else if js_re!(r"^today$", "i").test(&rest) {
        return Ok(quiet("Today's already begun, so there's no midnight left to land on. Start the card a day or more before, so everyone has time to record."));
    } else {
        let lower = rest.to_lowercase();
        let wd = ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"].iter().position(|w| lower.starts_with(&w[..3]));
        if let Some(wd) = wd {
            let mut d = local + Duration::days(1);
            while d.weekday().number_from_monday() as usize != wd + 1 {
                d += Duration::days(1);
            }
            day = Some(d);
        }
    }
    let Some(day) = day else {
        return Ok(quiet("Which day is the birthday? Like `/card @ada 12 March`, `/card Ada friday` or `/card Ada tomorrow`."));
    };
    if (day - local).num_days() > 60 {
        return Ok(quiet("That's more than two months away. Start the card closer to the day, so the voice notes are fresh."));
    }
    let name = match who.username.as_deref() {
        Some(u) if !u.is_empty() && who.name == u => u.to_string(),
        _ => who.name.split(' ').next().unwrap_or("").to_string(),
    };
    let tg = match who.id {
        Some(id) => Some(id),
        None => match who.username.as_deref().filter(|u| !u.is_empty()) {
            Some(u) => tg_of_username(db, u).await?,
            None => None,
        },
    };
    let row = db
        .one(
            "INSERT INTO group_cards (chat_id, name, username, tg_id, day, created_by) VALUES ($1,$2,$3,$4,$5,$6) RETURNING id",
            params![m.chat_id, name.clone(), who.username.clone(), tg, day, m.from.id],
        )
        .await?
        .ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'id')"))?;
    let shown = match who.username.as_deref().filter(|u| !u.is_empty()) {
        Some(u) => format!("@{u}"),
        None => name.clone(),
    };
    Ok(GroupOut {
        text: Some(
            [
                format!("**A birthday card for {shown}**"),
                format!("Reply to this message with a short voice note, ten seconds or so. Everyone's goes out together in one card at midnight on {}.", day.format("%A %-d %B")),
                format!("For a surprise, start it in a group {name} isn't in. `/card cancel {name}` stops it."),
            ]
            .join("\n"),
        ),
        remember: Some(Remember { card: Some(row.int("id")), ..Default::default() }),
        ..Default::default()
    })
}
/// The bot posted the card's prompt: replies to that message are the voice notes.
pub async fn remember_card(db: &Db, card_id: i64, msg_id: i64) -> Result<()> {
    db.query("UPDATE group_cards SET prompt_msg=$2 WHERE id=$1", params![card_id, msg_id]).await?;
    Ok(())
}
/// A voice note replying to a card's prompt. One per person; a second replaces the first.
/// "kept" | "replaced" | "too long", or None when the reply isn't to a card.
pub async fn card_voice(db: &Db, chat_id: i64, reply_to: i64, from: &Person, file_id: &str, seconds: f64) -> Result<Option<&'static str>> {
    let Some(c) = db.one("SELECT id FROM group_cards WHERE chat_id=$1 AND prompt_msg=$2 AND NOT sent AND NOT cancelled", params![chat_id, reply_to]).await? else {
        return Ok(None);
    };
    if seconds > 60.0 {
        return Ok(Some("too long"));
    }
    let id = c.int("id");
    let had = db.one("SELECT 1 AS x FROM group_card_voices WHERE card_id=$1 AND tg_id=$2", params![id, from.id]).await?;
    db.query(
        "INSERT INTO group_card_voices (card_id, tg_id, name, file_id, seconds) VALUES ($1,$2,$3,$4,$5) ON CONFLICT (card_id, tg_id) DO UPDATE SET file_id=EXCLUDED.file_id, seconds=EXCLUDED.seconds, name=EXCLUDED.name, created_at=now()",
        params![id, from.id, first(from), file_id, seconds],
    )
    .await?;
    Ok(Some(if had.is_some() { "replaced" } else { "kept" }))
}
#[derive(Debug, Clone, PartialEq)]
pub struct CardVoice {
    pub name: String,
    pub file_id: String,
    pub seconds: Option<i64>,
}
#[derive(Debug, Clone, PartialEq)]
pub struct DueCard {
    pub chat_id: i64,
    pub title: Option<String>,
    pub name: String,
    pub tg_id: Option<i64>,
    pub voices: Vec<CardVoice>,
}
/// Cards whose day has begun in the group's time zone (sent in the first quarter hour after midnight, or late if the server was down).
pub async fn due_cards(db: &Db, now: DateTime<Utc>) -> Result<Vec<DueCard>> {
    let rows = db
        .query(
            "SELECT c.id, c.chat_id::text, c.name, c.tg_id::text, to_char(c.day, 'YYYY-MM-DD') AS day, g.tz, g.title FROM group_cards c JOIN group_chats g ON g.chat_id=c.chat_id WHERE NOT c.sent AND NOT c.cancelled AND g.active",
            params![],
        )
        .await?;
    let mut out = Vec::new();
    for r in &rows {
        let tz = r.str("tz").filter(|t| !t.is_empty()).unwrap_or_else(|| "UTC".into());
        let today = now.with_timezone(&tz_of(&tz)).format("%Y-%m-%d").to_string();
        let day = r.string("day");
        if today < day {
            continue;
        }
        db.query("UPDATE group_cards SET sent=true WHERE id=$1", params![r.int("id")]).await?;
        if today > day {
            continue; // the day passed while we were down: a late card is worse than none
        }
        let voices = db.query("SELECT name, file_id, seconds FROM group_card_voices WHERE card_id=$1 ORDER BY created_at LIMIT 30", params![r.int("id")]).await?;
        out.push(DueCard {
            chat_id: js_number(&r.string("chat_id")) as i64,
            title: r.str("title"),
            name: r.string("name"),
            tg_id: r.str("tg_id").filter(|s| !s.is_empty()).map(|s| js_number(&s) as i64),
            voices: voices.iter().map(|v| CardVoice { name: v.string("name"), file_id: v.string("file_id"), seconds: v.i64("seconds") }).collect(),
        });
    }
    Ok(out)
}
/// The card as a rich message: a heading, a line, then each voice note with who it's from. `{ blocks }`
pub fn card_rich(c: &DueCard) -> Value {
    let from = if c.voices.len() == 1 {
        format!("One voice note from {}", c.voices[0].name)
    } else if !c.voices.is_empty() {
        format!("{} voice notes from {}", c.voices.len(), c.title.clone().unwrap_or_else(|| "your friends".into()))
    } else {
        String::new()
    };
    let mut blocks = vec![json!({ "type": "heading", "text": format!("Happy birthday, {}", c.name), "size": 1 })];
    if !from.is_empty() {
        blocks.push(json!({ "type": "paragraph", "text": format!("{from}. Press play.") }));
    } else {
        blocks.push(json!({ "type": "paragraph", "text": "From everyone here." }));
    }
    for v in &c.voices {
        let mut note = obj! { "type" => "voice_note", "media" => v.file_id.clone() };
        if let Some(s) = v.seconds.filter(|s| *s != 0) {
            note.insert("duration".into(), json!(s));
        }
        blocks.push(json!({ "type": "voice_note", "voice_note": note, "caption": { "text": format!("From {}", v.name) } }));
    }
    json!({ "blocks": blocks })
}

/* ---------------- entry points ---------------- */

/// `groupCommand(db, m, now = new Date())`
pub async fn group_command(db: &Db, m: &GroupMsg, now: DateTime<Utc>) -> Result<Option<GroupOut>> {
    Ok(Some(match m.cmd.as_str() {
        "split" => split(db, m).await?,
        "tab" | "owe" | "owes" => tab(db, m).await?,
        "list" => list(db, m).await?,
        "when" | "plan" => when(db, m, now).await?,
        "trivia" | "quiz" => trivia(now),
        "birthday" | "bday" => birthday(db, m).await?,
        "card" | "celebrate" | "voicecard" => card(db, m, now).await?,
        "help" | "start" | "menu" | "everything" => quiet(GROUP_HELP),
        _ => return Ok(None),
    }))
}

/// "@lifeline split 60 pizza with @ben" said in words: the same as the command. (cmd, args)
pub fn words_to_command(text: &str) -> Option<(String, String)> {
    let t = js_trim(text);
    let m = js_re!(r"^(split|tab|who owes|list|add|when|trivia|quiz|birthday|my birthday is|celebrate|voice card for|birthday card for|card for|help)\b[:,]?\s*(.*)$", "is").exec(t)?;
    let w = m.str(1).to_lowercase();
    let cmd = if w == "who owes" {
        "tab".to_string()
    } else if w == "add" {
        "list".to_string()
    } else if w == "my birthday is" {
        "birthday".to_string()
    } else if js_re!(r"card for$|^celebrate$", "").test(&w) {
        "card".to_string()
    } else {
        w
    };
    Some((cmd, m.str(2).to_string()))
}

/// A tap on a group button. Returns the new text for the message (or nothing), and a short toast.
pub async fn remember_bill(db: &Db, bill_id: i64, msg_id: i64) -> Result<()> {
    db.query("UPDATE group_bills SET msg_id=$2 WHERE id=$1", params![bill_id, msg_id]).await?;
    Ok(())
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ButtonOut {
    pub toast: String,
    pub edit: Option<GroupOut>,
    pub bill_msg: Option<i64>,
    pub calendar: Option<PollEvent>,
}
fn toast(t: impl Into<String>) -> ButtonOut {
    ButtonOut { toast: t.into(), ..Default::default() }
}

pub async fn group_button(db: &Db, chat_id: i64, from: &Person, data: &str) -> Result<ButtonOut> {
    let m = js_re!(r"^gr:(\w+)(?::(\d+))?$", "").exec(data);
    let kind = m.as_ref().and_then(|m| m.s(1)).unwrap_or_default();
    let id = m.as_ref().and_then(|m| m.get(2).map(js_number)).unwrap_or(f64::NAN);
    let from_id = from.id.unwrap_or(0);
    if kind == "pay" || kind == "all" {
        let Some(b) = db.one("SELECT id, payer_tg::text FROM group_bills WHERE id=$1 AND chat_id=$2", params![id, chat_id]).await? else {
            return Ok(toast("I can't find that bill any more."));
        };
        let bill_id = id as i64;
        if kind == "all" {
            if b.str("payer_tg").as_deref() != Some(from_id.to_string().as_str()) {
                return Ok(toast("Only whoever paid can mark everyone square."));
            }
            db.query("UPDATE group_shares SET paid=true WHERE bill_id=$1", params![id]).await?;
            return Ok(ButtonOut { toast: "Everyone's square.".into(), edit: bill_text(db, bill_id).await?, ..Default::default() });
        }
        let mine = db
            .one(
                "SELECT id, paid FROM group_shares WHERE bill_id=$1 AND (tg_id=$2 OR (username IS NOT NULL AND lower(username)=lower($3))) ORDER BY paid LIMIT 1",
                params![id, from_id, from.username.clone().unwrap_or_default()],
            )
            .await?;
        let Some(mine) = mine else { return Ok(toast("You're not in this split. Whoever made it can add you with a new /split.")) };
        if mine.flag("paid") {
            return Ok(toast("You're already marked as paid."));
        }
        db.query("UPDATE group_shares SET paid=true, tg_id=$2 WHERE id=$1", params![mine.int("id"), from_id]).await?;
        let msg = db.one("SELECT msg_id::text FROM group_bills WHERE id=$1", params![id]).await?;
        return Ok(ButtonOut {
            toast: "Marked as paid. Thank you.".into(),
            edit: bill_text(db, bill_id).await?,
            bill_msg: msg.and_then(|m| m.str("msg_id")).filter(|s| !s.is_empty()).map(|s| js_number(&s) as i64),
            calendar: None,
        });
    }
    if kind == "cal" {
        let ev = poll_event(db, chat_id, id).await?;
        return Ok(match ev {
            Some(ev) => ButtonOut { toast: "Adding it to your calendar.".into(), calendar: Some(ev), ..Default::default() },
            None => toast("That plan has moved on."),
        });
    }
    if kind == "tick" {
        let r = db.one("UPDATE group_items SET done=true WHERE id=$1 AND chat_id=$2 RETURNING text", params![id, chat_id]).await?;
        let t = match r {
            Some(r) => format!("Got {}.", r.string("text")),
            None => "That's gone from the list.".into(),
        };
        return Ok(ButtonOut { toast: t, edit: Some(list_text(db, chat_id).await?), ..Default::default() });
    }
    if kind == "clear" {
        db.query("DELETE FROM group_items WHERE chat_id=$1 AND done", params![chat_id]).await?;
        return Ok(ButtonOut { toast: "Cleared.".into(), edit: Some(list_text(db, chat_id).await?), ..Default::default() });
    }
    Ok(toast("That button has expired."))
}

/* ---------------- guest mode: summoned in a chat lifeline isn't in ---------------- */

/// Someone typed @lifeline in another chat. The answer is posted into that chat, so it is for everyone there:
/// a split worked out, a quick general answer for circle members, or a line about what lifeline is.
/// Never anything from the caller's own records.
pub async fn guest_answer(db: &Db, caller: &Person, text: &str, bot_username: &str) -> Result<String> {
    let t = js_trim(&js_re!(r"\s+", "g").replace(&replace_at_name(text, bot_username, " "), " ")).to_string();
    let w = words_to_command(&t);
    if let Some((cmd, args)) = &w
        && cmd == "split"
    {
        let words = js_re!(r"@\w+", "g").replace(args, " ");
        let said = parse_money(&words);
        let x = said.map(|s| (s.amount, s.currency)).or_else(|| js_re!(r"(\d[\d,]*(?:\.\d+)?)", "").exec(&words).map(|y| (js_number(&y.str(1).replace(',', "")), String::new())));
        let n = match js_re!(r"\bbetween (\d{1,2})\b|\b(\d{1,2}) ways\b", "i").exec(&words).and_then(|b| b.get(1).filter(|s| !s.is_empty()).or(b.get(2).filter(|s| !s.is_empty())).map(str::to_string)) {
            Some(s) => js_number(&s),
            None => (js_re!(r"@\w+", "g").match_strings(args).len() + 1) as f64,
        };
        if let Some((amount, currency)) = x
            && amount > 0.0
            && n >= 2.0
        {
            let cur = Some(currency.as_str()).filter(|c| !c.is_empty());
            return Ok(format!("{} between {} is {} each.", amt(amount, cur), js_num_str(n), amt(js_round((amount / n) * 100.0) / 100.0, cur)));
        }
    }
    let member = member_of(db, caller.id.unwrap_or(0)).await?;
    let about = format!("I'm lifeline, a personal assistant you talk to in plain words: reminders, lists, money, health, trips and more. Message @{bot_username} to start.");
    if t.is_empty() || js_re!(r"^(?:help|hi|hello|hey|what are you|who are you)\??$", "i").test(&t) {
        return Ok(about);
    }
    let Some(member) = member else { return Ok(about) };
    if crate::intent::providers::provider_name().is_none() || crate::base::budget::over_budget(db, member.id).await? {
        return Ok("I can't think that one through right now. Ask me again in a bit.".into());
    }
    let failed = "I couldn't come up with a good answer to that.".to_string();
    let r = crate::intent::providers::complete(
        crate::intent::providers::CompleteOpts {
            system: "You are lifeline, answering in someone else's chat because they called you in. Everyone there can read your answer. Answer the question briefly and plainly (at most 80 words). You know nothing about the person's own life here; never claim to. No emoji, no em dashes.".into(),
            messages: vec![crate::intent::providers::Msg::user(js_slice(&t, 0, Some(1500)))],
            max_tokens: Some(300),
            ..Default::default()
        },
        None,
    )
    .await;
    let Some(r) = r.filter(|r| !r.text.is_empty()) else { return Ok(failed) };
    if crate::base::budget::record_usage(db, member.id, r.usage.input, r.usage.output).await.is_err() {
        return Ok(failed);
    }
    Ok(js_slice(js_trim(&r.text), 0, Some(1500)))
}
