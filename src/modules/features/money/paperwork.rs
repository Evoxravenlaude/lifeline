//! Port of `lifeline-ts/src/modules/features/money/paperwork.ts` (368 lines of TypeScript).
//!
//! Paperwork: document and ID expiry dates, warranties and return windows, and a relocation checklist.
//! Only names and dates are kept, never document numbers or scans: a long ID in a message is dropped
//! and the person is told so.

use super::common::{
    add_brief, add_pinger, arg_s, by_name, cap, card, clean, days_until, dt, ensure_daily, parse_day, plural, re, returned_id, say_date, say_in,
    think, today_of, BriefItem, PingItem, DATEISH,
};
use crate::base::plugins::{add_capability, add_cues, add_examples, add_photo_action, add_rules, add_schema};
use crate::js::JsRegex;
use crate::policy::engine::{propose, Decision};
use crate::prelude::*;
use chrono::Months;

/* ================= documents ================= */

/// Long ID-like tokens: passport, licence and card numbers. Dates and amounts are left alone.
pub fn ids_in(text: &str) -> Vec<String> {
    js_re!(r"\s+")
        .split(text)
        .iter()
        .map(|t| js_re!(r#"^[#(:"']+|[)"',.:;!?]+$"#, "g").replace(t, ""))
        .filter(|t| {
            if t.is_empty() || js_re!(r"[/.]").test(t) || js_re!(r"^\d{4}-\d{2}-\d{2}$").test(t) || js_re!(r"^\d{1,2}(?:st|nd|rd|th)$", "i").test(t) {
                return false;
            }
            if !js_re!(r"^[\p{L}\p{N}-]+$", "u").test(t) {
                return false;
            }
            let digits = js_re!(r"\d", "g").match_strings(t).len();
            let letters = js_re!(r"\p{L}", "gu").match_strings(t).len();
            digits >= 6 || (digits >= 3 && letters >= 1 && js_len(t) >= 7)
        })
        .collect()
}
fn kind_of(name: &str) -> &'static str {
    let kinds: [(&'static JsRegex, &'static str); 5] = [
        (js_re!(r"passport", "i"), "passport"),
        (js_re!(r"visa|permit|residen|green card|brp\b", "i"), "visa"),
        (js_re!(r"licen[cs]e", "i"), "licence"),
        (js_re!(r"insurance|policy", "i"), "insurance"),
        (js_re!(r"\bid\b|identity|national id|ghana card|aadhaar|\bnin\b", "i"), "id"),
    ];
    kinds.iter().find(|(r, _)| r.test(name)).map(|(_, k)| *k).unwrap_or("other")
}
#[derive(Debug, Clone)]
struct Doc { id: i64, name: String, kind: String, expires_on: String }
impl Doc {
    fn from_row(r: &Row) -> Doc {
        Doc { id: r.int("id"), name: r.string("name"), kind: r.string("kind"), expires_on: r.string("expires_on") }
    }
    fn to_json(&self) -> Value {
        json!({ "id": self.id, "name": self.name, "kind": self.kind, "expires_on": self.expires_on })
    }
}
async fn docs(db: &Db, user: &User) -> Result<Vec<Doc>> {
    let rows = db.query("SELECT id, name, kind, expires_on::text FROM money_docs WHERE user_id=$1 AND active ORDER BY expires_on", params![user.id]).await?;
    Ok(rows.iter().map(Doc::from_row).collect())
}

struct PassWarn { doc: Doc, dest: String, starts: String, trip_id: i64 }
/// Upcoming trips that would start with less than six months left on the passport.
async fn passport_warnings(db: &Db, user: &User, today: &str) -> Result<Vec<PassWarn>> {
    let pass: Vec<Doc> = docs(db, user).await?.into_iter().filter(|d| d.kind == "passport").collect();
    if pass.is_empty() {
        return Ok(Vec::new());
    }
    let trips = db.query("SELECT id, destination, starts_on::text FROM trips WHERE user_id=$1 AND status<>'cancelled' AND starts_on >= $2::date ORDER BY starts_on LIMIT 5", params![user.id, today]).await?;
    let mut out = Vec::new();
    for t in &trips {
        let starts = t.string("starts_on");
        for p in &pass {
            let start = dt(&starts);
            if dt(&p.expires_on) < start.checked_add_months(Months::new(6)).unwrap_or(start) {
                out.push(PassWarn { doc: p.clone(), dest: cap(&t.string("destination")), starts: starts.clone(), trip_id: t.int("id") });
            }
        }
    }
    Ok(out)
}
fn warn_line(w: &PassWarn, user: &User, now: DateTime<Utc>) -> String {
    format!(
        "Your passport will have under six months left when you go to {} {}. Some countries refuse entry with less, so check the rules for {} before you fly.",
        w.dest,
        say_date(&w.starts, user, now),
        w.dest
    )
}

fn doc_add() -> Action {
    Action::new("doc.add", 1, r#"Keep a document's expiry or renewal date: passport, visa, driving licence, ID card, residence permit, car or home insurance, police certificate, language test. Only the document's name and the date; never its number or a scan."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"name":{"type":"string","minLength":2,"maxLength":80},"when":{"type":"string","minLength":2}},"required":["name","when"]}"#)
        .run(|args, ctx| async move {
            let arg_name = arg_s(&args, "name").unwrap_or("").to_string();
            let when = arg_s(&args, "when").unwrap_or("").to_string();
            let source = ctx.source_message.clone().unwrap_or_default();
            let mut found: Vec<String> = Vec::new();
            for id in ids_in(&arg_name).into_iter().chain(ids_in(&source)) {
                if !found.contains(&id) {
                    found.push(id);
                }
            }
            let mut name = arg_name.clone();
            for id in &found {
                name = name.replacen(id.as_str(), " ", 1);
                // The number shouldn't sit in the conversation log either.
                ctx.db.query("UPDATE messages SET content = replace(content, $2, '[number removed]') WHERE user_id=$1 AND role='user' AND content LIKE '%' || $2 || '%'", params![ctx.user.id, id.as_str()]).await?;
            }
            let stripped = js_re!(r"\b(?:number|no\.?|num)\b", "gi").replace(&name, " ");
            let name = cap(&clean(&js_re!(r"\s+", "g").replace(&stripped, " ")));
            if name.is_empty() || js_len(&name) < 2 {
                bail!("Which document is it? Tell me its name and date, like \"my passport expires 3 March 2027\", without the number.");
            }
            let Some(d) = parse_day(&when, &ctx.user, ctx.now) else {
                bail!("I couldn't read a date in \"{when}\". When does your {} expire?", name.to_lowercase());
            };
            let kind = kind_of(&name);
            let all = docs(&ctx.db, &ctx.user).await?;
            let same = all
                .iter()
                .find(|x| x.name.to_lowercase() == name.to_lowercase())
                .or_else(|| if kind == "passport" { all.iter().find(|x| x.kind == "passport") } else { None })
                .cloned();
            let id = if let Some(same) = &same {
                ctx.db.query("UPDATE money_docs SET expires_on=$2, name=$3 WHERE id=$1", params![same.id, d.as_str(), name.as_str()]).await?;
                same.id
            } else {
                returned_id(ctx.db.one("INSERT INTO money_docs (user_id, name, kind, expires_on) VALUES ($1,$2,$3,$4) RETURNING id", params![ctx.user.id, name.as_str(), kind, d.as_str()]).await?)?
            };
            ensure_daily(&ctx.db, &ctx.user).await?;
            let left = days_until(&d, &ctx.user, ctx.now);
            let head = if left < 0 {
                format!("{name}, expired {}. That date's passed, so it may need renewing now.", say_date(&d, &ctx.user, ctx.now))
            } else {
                format!(
                    "{name}, {} {}, {}. I'll bring it up at 6 months, 90, 30 and 7 days before, with a ping at 30 and 7.",
                    if js_re!(r"renew|insurance|policy|membership", "i").test(&format!("{name} {source}")) { "renews" } else { "expires" },
                    say_date(&d, &ctx.user, ctx.now),
                    say_in(left)
                )
            };
            let id_note = if found.is_empty() { "" } else { " I've left the number out: I only keep the name and the date, never document numbers or scans." };
            let warn = if kind == "passport" {
                passport_warnings(&ctx.db, &ctx.user, &today_of(&ctx.user, ctx.now)).await?.into_iter().find(|w| w.doc.id == id)
            } else {
                None
            };
            let warn_s = warn.map(|w| format!("\n\n{}", warn_line(&w, &ctx.user, ctx.now))).unwrap_or_default();
            Ok(ActionResult::reply(format!("{head}{id_note}{warn_s}")).with_undo(json!({ "id": id, "prev": same.map(|s| s.to_json()).unwrap_or(Value::Null) })))
        })
        .undo(|p, ctx| async move {
            if truthy(&p["prev"]) {
                ctx.db.query("UPDATE money_docs SET expires_on=$2, name=$3 WHERE id=$1 AND user_id=$4", params![&p["id"], &p["prev"]["expires_on"], &p["prev"]["name"], ctx.user.id]).await?;
            } else {
                ctx.db.query("DELETE FROM money_docs WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            }
            Ok("Taken back.".to_string())
        })
}

fn doc_list() -> Action {
    Action::new("doc.list", 1, r#"Show the person's documents and their expiry dates, soonest first ('name' to ask about one, e.g. when does my passport expire), with any passport warning for an upcoming trip."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"name":{"type":"string"}}}"#)
        .run(|args, ctx| async move {
            let mut rows = docs(&ctx.db, &ctx.user).await?;
            let name = arg_s(&args, "name").filter(|s| !s.is_empty());
            if let Some(n) = name {
                let hit = by_name(&rows, |r| &r.name, n).or_else(|| rows.iter().find(|r| r.kind == kind_of(n) && r.kind != "other")).cloned();
                rows = hit.into_iter().collect();
            }
            if rows.is_empty() {
                return Ok(ActionResult::reply(match name {
                    Some(n) => {
                        let l = clean(n).to_lowercase();
                        format!("I don't have a date for your {l}. Say \"my {l} expires 3 March 2027\" and I'll watch it.")
                    }
                    None => "No documents kept yet. Say \"my passport expires 3 March 2027\" or \"car insurance renews 1 Jan\".".to_string(),
                }));
            }
            let line = |r: &Doc| {
                let d = days_until(&r.expires_on, &ctx.user, ctx.now);
                format!("{}: {}, {}", r.name, say_date(&r.expires_on, &ctx.user, ctx.now), if d < 0 { "already passed".to_string() } else { say_in(d) })
            };
            let warns: Vec<String> = passport_warnings(&ctx.db, &ctx.user, &today_of(&ctx.user, ctx.now)).await?.iter().map(|w| warn_line(w, &ctx.user, ctx.now)).collect();
            let body = if rows.len() == 1 {
                format!("{}.", line(&rows[0]))
            } else {
                let mut v = vec![format!("{}, soonest first:", plural(rows.len() as i64, "document"))];
                v.extend(rows.iter().map(|r| format!("- {}", line(r))));
                v.join("\n")
            };
            let mut out = vec![body];
            if let Some(w) = warns.first() {
                out.push(String::new());
                out.push(w.clone());
            }
            Ok(ActionResult::reply(out.join("\n")))
        })
}

fn doc_remove() -> Action {
    Action::new("doc.remove", 1, r#"Stop tracking one of the person's document dates (it was renewed elsewhere, or they no longer have it)."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"name":{"type":"string","minLength":2}},"required":["name"]}"#)
        .run(|args, ctx| async move {
            let typed = arg_s(&args, "name").unwrap_or("");
            let all = docs(&ctx.db, &ctx.user).await?;
            let Some(d) = by_name(&all, |r| &r.name, typed) else {
                return Ok(ActionResult::reply(format!("I'm not keeping a date for {}.", clean(typed).to_lowercase())));
            };
            ctx.db.query("UPDATE money_docs SET active=false WHERE id=$1", params![d.id]).await?;
            Ok(ActionResult::reply(format!("{} is off your documents.", d.name)).with_undo(json!({ "id": d.id })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("UPDATE money_docs SET active=true WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Back on your documents.".to_string())
        })
}

/* ================= warranties and returns ================= */

#[derive(Debug, Clone)]
struct War { id: i64, item: String, kind: String, ends_on: String }
async fn wars(db: &Db, user: &User) -> Result<Vec<War>> {
    let rows = db.query("SELECT id, item, kind, ends_on::text FROM money_warranty WHERE user_id=$1 AND NOT done ORDER BY ends_on", params![user.id]).await?;
    Ok(rows.iter().map(|r| War { id: r.int("id"), item: r.string("item"), kind: r.string("kind"), ends_on: r.string("ends_on") }).collect())
}

fn war_add() -> Action {
    Action::new("warranty.add", 1, r#"Keep when a warranty ends (kind warranty) or a return window closes (kind return) for something the person bought: 'item' and 'when'. I remind them before it runs out."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"item":{"type":"string","minLength":1,"maxLength":60},"kind":{"type":"string","enum":["warranty","return"]},"when":{"type":"string","minLength":2}},"required":["item","kind","when"]}"#)
        .run(|args, ctx| async move {
            let when_arg = arg_s(&args, "when").unwrap_or("");
            let kind = arg_s(&args, "kind").unwrap_or("").to_string();
            let Some(d) = parse_day(when_arg, &ctx.user, ctx.now) else {
                bail!("I couldn't read a date in \"{when_arg}\". When does it {}?", if kind == "return" { "close" } else { "end" });
            };
            let item = clean(arg_s(&args, "item").unwrap_or("")).to_lowercase();
            let r = ctx.db.one("INSERT INTO money_warranty (user_id, item, kind, ends_on) VALUES ($1,$2,$3,$4) RETURNING id", params![ctx.user.id, item.as_str(), kind.as_str(), d.as_str()]).await?;
            ensure_daily(&ctx.db, &ctx.user).await?;
            let when = say_date(&d, &ctx.user, ctx.now);
            let left = days_until(&d, &ctx.user, ctx.now);
            let reply = if kind == "return" {
                format!(
                    "{}: the return window closes {when}.{} Say \"returned the {item}\" or \"I'm keeping the {item}\" to clear it.",
                    cap(&item),
                    if left <= 1 { " That's very soon, so return it now if you're going to." } else { " I'll remind you a day or two before." }
                )
            } else {
                format!("{} warranty, until {when}, {}. I'll remind you a month before, in case anything needs fixing while it's covered.", cap(&item), say_in(left))
            };
            Ok(ActionResult::reply(reply).with_undo(json!({ "id": returned_id(r)? })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM money_warranty WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Taken off.".to_string())
        })
}

fn war_list() -> Action {
    Action::new("warranty.list", 1, r#"Show the person's open return windows and warranties, soonest first."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .run(|_a, ctx| async move {
            let rows = wars(&ctx.db, &ctx.user).await?;
            if rows.is_empty() {
                return Ok(ActionResult::reply("No warranties or return windows kept. Say \"warranty for the laptop ends 12 May 2027\" or \"return window for the shoes closes Friday\"."));
            }
            Ok(ActionResult::reply(
                rows.iter()
                    .map(|r| format!("- {}: {} {}", cap(&r.item), if r.kind == "return" { "return by" } else { "warranty until" }, say_date(&r.ends_on, &ctx.user, ctx.now)))
                    .collect::<Vec<_>>()
                    .join("\n"),
            ))
        })
}

fn war_done() -> Action {
    Action::new("warranty.done", 1, r#"Clear a return window or warranty: the person returned the item, decided to keep it, or no longer needs the warranty reminder."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"item":{"type":"string","minLength":1},"kept":{"type":"boolean"}},"required":["item"]}"#)
        .run(|args, ctx| async move {
            let typed = arg_s(&args, "item").unwrap_or("");
            let all = wars(&ctx.db, &ctx.user).await?;
            let Some(w) = by_name(&all, |r| &r.item, typed) else {
                return Ok(ActionResult::reply(format!("I don't have a return or warranty for {}.", clean(typed).to_lowercase())));
            };
            ctx.db.query("UPDATE money_warranty SET done=true WHERE id=$1", params![w.id]).await?;
            let reply = if w.kind == "return" {
                if args["kept"].as_bool().unwrap_or(false) {
                    format!("Keeping the {}. I've cleared the return reminder.", w.item)
                } else {
                    format!("{} returned; reminder cleared. Keep an eye out for the refund.", cap(&w.item))
                }
            } else {
                format!("{} warranty cleared.", cap(&w.item))
            };
            Ok(ActionResult::reply(reply).with_undo(json!({ "id": w.id })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("UPDATE money_warranty SET done=false WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Back on.".to_string())
        })
}

/* ================= relocation ================= */

struct Check { key: &'static str, label: &'static str, matches: &'static JsRegex, doc: Option<&'static JsRegex> }
fn checklist_spec() -> [Check; 8] {
    [
        Check { key: "passport", label: "Passport valid long enough (many countries want six months beyond your stay)", matches: js_re!(r"passport", "i"), doc: Some(js_re!(r"passport", "i")) },
        Check { key: "visa", label: "Visa or permit type chosen and applied for", matches: js_re!(r"visa|permit|residen", "i"), doc: Some(js_re!(r"visa|permit|residen", "i")) },
        Check { key: "police", label: "Police certificate", matches: js_re!(r"police|criminal|background|good conduct|clearance", "i"), doc: Some(js_re!(r"police|clearance|criminal", "i")) },
        Check { key: "funds", label: "Proof of funds (bank statements)", matches: js_re!(r"fund|bank statement|savings|money", "i"), doc: None },
        Check {
            key: "language",
            label: "Language test still valid (IELTS, TOEFL, DELF, Goethe or similar)",
            matches: js_re!(r"language|ielts|toefl|pte|celpip|delf|dalf|\btef\b|goethe|testdaf|jlpt|hsk|duolingo|english test|french test", "i"),
            doc: Some(js_re!(r"language|ielts|toefl|pte|celpip|delf|dalf|\btef\b|goethe|testdaf|jlpt|hsk|duolingo", "i")),
        },
        Check {
            key: "credentials",
            label: "Degree or credential evaluation",
            matches: js_re!(r"credential|evaluation|\bwes\b|ecctis|naric|degree|transcript|qualification", "i"),
            doc: Some(js_re!(r"credential|evaluation|\bwes\b|ecctis|naric", "i")),
        },
        Check { key: "flights", label: "Flights", matches: js_re!(r"flight|ticket|plane", "i"), doc: None },
        Check { key: "home", label: "Somewhere to stay when you land", matches: js_re!(r"accommodation|housing|stay|apartment|flat|airbnb|place to live|room|lease|home|hotel", "i"), doc: None },
    ]
}
#[derive(Debug, Clone)]
struct Move { id: i64, destination: String, move_on: Option<String> }
impl Move {
    fn from_row(r: &Row) -> Move {
        Move { id: r.int("id"), destination: r.string("destination"), move_on: r.str("move_on") }
    }
}
async fn active_move(db: &Db, user: &User) -> Result<Option<Move>> {
    Ok(db.one("SELECT id, destination, move_on::text FROM money_moves WHERE user_id=$1 AND active ORDER BY id DESC LIMIT 1", params![user.id]).await?.as_ref().map(Move::from_row))
}

async fn checklist(ctx: &Ctx, m: &Move) -> Result<Vec<String>> {
    let items = ctx.db.query("SELECT key, label, done FROM money_move_items WHERE move_id=$1 ORDER BY id", params![m.id]).await?;
    let ds = docs(&ctx.db, &ctx.user).await?;
    let spec = checklist_spec();
    Ok(items
        .iter()
        .map(|it| {
            let key = it.string("key");
            let s = spec.iter().find(|c| c.key == key);
            let d = s.and_then(|s| s.doc).and_then(|re| ds.iter().find(|x| re.test(&x.name)));
            let mut note = match d {
                Some(d) => format!(
                    " ({} {} {})",
                    d.name.to_lowercase(),
                    if days_until(&d.expires_on, &ctx.user, ctx.now) < 0 { "expired" } else { "expires" },
                    say_date(&d.expires_on, &ctx.user, ctx.now)
                ),
                None => String::new(),
            };
            if let (Some(d), Some(move_on)) = (d, m.move_on.as_deref().filter(|s| !s.is_empty())) {
                let mv = dt(move_on);
                if key == "passport" && dt(&d.expires_on) < mv.checked_add_months(Months::new(6)).unwrap_or(mv) {
                    note.push_str(", under six months left at your move date");
                }
            }
            format!("- {}{note}{}", it.string("label"), if it.flag("done") { ": done" } else { "" })
        })
        .collect())
}

fn move_start() -> Action {
    Action::new("relocation.start", 1, r#"Start a relocation checklist for moving to another country ('destination', optional 'when'): passport validity, visa type, police certificate, proof of funds, language test, credential evaluation, flights, accommodation. Expiry dates go in the documents vault."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"destination":{"type":"string","minLength":2,"maxLength":60},"when":{"type":"string"}},"required":["destination"]}"#)
        .run(|args, ctx| async move {
            let dest = cap(&clean(arg_s(&args, "destination").unwrap_or("")));
            let on = arg_s(&args, "when").filter(|s| !s.is_empty()).and_then(|w| parse_day(w, &ctx.user, ctx.now));
            let prev = active_move(&ctx.db, &ctx.user).await?;
            if let Some(prev) = &prev {
                ctx.db.query("UPDATE money_moves SET active=false WHERE id=$1", params![prev.id]).await?;
            }
            let m = ctx
                .db
                .one("INSERT INTO money_moves (user_id, destination, move_on) VALUES ($1,$2,$3) RETURNING id, destination, move_on::text", params![ctx.user.id, dest.as_str(), on.clone()])
                .await?
                .as_ref()
                .map(Move::from_row)
                .ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'id')"))?;
            for c in checklist_spec() {
                ctx.db.query("INSERT INTO money_move_items (move_id, key, label) VALUES ($1,$2,$3)", params![m.id, c.key, c.label]).await?;
            }
            ensure_daily(&ctx.db, &ctx.user).await?;
            let tip = think(
                &ctx.db,
                &ctx.user,
                &format!("Someone is moving to {dest}. In one short sentence, name the single most useful official place to check visa and entry rules for {dest} (the government's immigration authority by name). No advice on eligibility. Output the sentence only."),
                80,
            )
            .await?;
            let lines = checklist(&ctx, &m).await?;
            let mut out = vec![format!("{dest}{}. Your move checklist:", on.as_deref().map(|o| format!(", {}", say_date(o, &ctx.user, ctx.now))).unwrap_or_default())];
            out.extend(lines);
            out.push(String::new());
            out.push(format!(
                "Tick things off with \"tick flights\". Anything with an expiry, tell me like \"my police certificate expires 3 May 2027\" and I'll watch it.{}",
                tip.filter(|t| !t.is_empty()).map(|t| format!(" {t}")).unwrap_or_default()
            ));
            Ok(ActionResult::reply(out.join("\n")).with_undo(json!({ "id": m.id, "prev": prev.map(|p| json!(p.id)).unwrap_or(Value::Null) })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("UPDATE money_moves SET active=false WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            if truthy(&p["prev"]) {
                ctx.db.query("UPDATE money_moves SET active=true WHERE id=$1 AND user_id=$2", params![&p["prev"], ctx.user.id]).await?;
            }
            Ok("Move checklist taken back.".to_string())
        })
}

fn move_show() -> Action {
    Action::new("relocation.show", 1, r#"Show the person's relocation checklist: what's done, what's left, and any expiry dates from their documents."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .run(|_a, ctx| async move {
            let Some(m) = active_move(&ctx.db, &ctx.user).await? else {
                return Ok(ActionResult::reply("No move checklist yet. Say \"I'm moving to Canada\" (or wherever) and I'll set one up."));
            };
            let lines = checklist(&ctx, &m).await?;
            let done = lines.iter().filter(|l| l.ends_with(": done")).count();
            let on = m.move_on.as_deref().filter(|s| !s.is_empty()).map(|o| format!(", {}", say_date(o, &ctx.user, ctx.now))).unwrap_or_default();
            let mut out = vec![format!("{}{on}: {done} of {} done.", m.destination, lines.len())];
            out.extend(lines);
            Ok(ActionResult::reply(out.join("\n")))
        })
}

fn move_tick() -> Action {
    Action::new("relocation.tick", 1, r#"Tick an item off the person's relocation checklist ('item' in their words: flights, police certificate, IELTS). If there's no move checklist, it ticks it off their to-do or shopping list instead."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"item":{"type":"string","minLength":1}},"required":["item"]}"#)
        .run(|args, ctx| async move {
            let item = arg_s(&args, "item").unwrap_or("").to_string();
            let m = active_move(&ctx.db, &ctx.user).await?;
            let spec = checklist_spec().into_iter().find(|c| c.matches.test(&item));
            let (Some(m), Some(spec)) = (m.clone(), spec) else {
                let d = propose(&ctx, "list.done", json!({ "match": item })).await?;
                if let Decision::Ran { reply, undo_id, .. } = &d {
                    let r = ActionResult::reply(reply.clone());
                    return Ok(match undo_id.filter(|&i| i != 0) {
                        Some(id) => r.with_buttons(vec![Button::new("Undo", format!("undo:{id}"))]),
                        None => r,
                    });
                }
                return Ok(ActionResult::reply(if m.is_some() {
                    "That's not on your move checklist. Say \"my move checklist\" to see what is.".to_string()
                } else {
                    match d {
                        Decision::Error { reply } | Decision::Refused { reply } => reply,
                        _ => "There's nothing to tick there.".to_string(),
                    }
                }));
            };
            let it = ctx.db.one("SELECT id, label, done FROM money_move_items WHERE move_id=$1 AND key=$2", params![m.id, spec.key]).await?;
            let Some(it) = it else { return Ok(ActionResult::reply("That's not on your move checklist.")) };
            ctx.db.query("UPDATE money_move_items SET done=true WHERE id=$1", params![it.int("id")]).await?;
            let left = ctx.db.query("SELECT label FROM money_move_items WHERE move_id=$1 AND NOT done ORDER BY id", params![m.id]).await?;
            let label = it.string("label");
            let short = label.split(" (").next().unwrap_or("");
            let reply = if let Some(next) = left.first() {
                format!(
                    "{short}: done. {} left for {}; next, {}.",
                    plural(left.len() as i64, "thing"),
                    m.destination,
                    next.string("label").split(" (").next().unwrap_or("").to_lowercase()
                )
            } else {
                format!("{short}: done. That's everything on the list for {}. Safe travels when the day comes.", m.destination)
            };
            Ok(ActionResult::reply(reply).with_undo(json!({ "id": it.int("id"), "was": it.flag("done") })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("UPDATE money_move_items SET done=$2 WHERE id=$1 AND move_id IN (SELECT id FROM money_moves WHERE user_id=$3)", params![&p["id"], &p["was"], ctx.user.id]).await?;
            Ok("Unticked.".to_string())
        })
}

/* ---------------- words → actions ---------------- */

const DOCW: &str = "passport|visa|e-?visa|permit|licen[cs]e|insurance|policy|registration|residence card|residency|id|id card|identity card|national id|ghana card|nin|aadhaar|green card|brp|mot|road ?tax|roadworthy|vignette|certificate|membership|lease|tenancy|contract|ielts|toefl|pte|celpip|delf|vaccination card|yellow card|eta|esta";
const W: &str = "[\\p{L}'’-]+";

/* ---------------- brief and pings ---------------- */

const DOC_MARKS: [i64; 3] = [182, 90, 30];
fn doc_due(d: i64) -> bool {
    (0..=7).contains(&d) || DOC_MARKS.iter().any(|m| d <= *m && d >= m - 2)
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    // One TypeScript addSchema call with four statements; applied statement by statement either way.
    add_schema("CREATE TABLE IF NOT EXISTS money_docs (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), name TEXT NOT NULL, kind TEXT NOT NULL DEFAULT 'other', expires_on DATE NOT NULL, active BOOLEAN NOT NULL DEFAULT true, created_at TIMESTAMPTZ DEFAULT now())");
    add_schema("CREATE TABLE IF NOT EXISTS money_warranty (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), item TEXT NOT NULL, kind TEXT NOT NULL, ends_on DATE NOT NULL, done BOOLEAN NOT NULL DEFAULT false, created_at TIMESTAMPTZ DEFAULT now())");
    add_schema("CREATE TABLE IF NOT EXISTS money_moves (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), destination TEXT NOT NULL, move_on DATE, active BOOLEAN NOT NULL DEFAULT true, created_at TIMESTAMPTZ DEFAULT now())");
    add_schema("CREATE TABLE IF NOT EXISTS money_move_items (id SERIAL PRIMARY KEY, move_id INT NOT NULL REFERENCES money_moves(id), key TEXT NOT NULL, label TEXT NOT NULL, done BOOLEAN NOT NULL DEFAULT false)");

    crate::policy::registry::register(vec![doc_add(), doc_list(), doc_remove(), war_add(), war_list(), war_done(), move_start(), move_show(), move_tick()]);
    add_photo_action("warranty.add");

    add_rules(vec![
        // warranties and returns come before documents, so "warranty for the laptop ends ..." isn't a document
        rule(re(&format!("(?:the\\s+)?warranty\\s+(?:for|on)\\s+(?:the\\s+|my\\s+)?(.+?)\\s+(?:ends|expires|runs out|lasts until|is valid until|runs until|is until|until)\\s+(?:on\\s+)?{DATEISH}")), |m| {
            Some(Intent::new("warranty.add", obj! { "item" => m.s(1), "kind" => "warranty", "when" => m.s(2) }))
        }),
        rule(re(&format!("(?:the\\s+|my\\s+)?(.+?)(?:'s)?\\s+warranty\\s+(?:ends|expires|runs out|lasts until|is until|until)\\s+(?:on\\s+)?{DATEISH}")), |m| {
            Some(Intent::new("warranty.add", obj! { "item" => m.s(1), "kind" => "warranty", "when" => m.s(2) }))
        }),
        rule(re(&format!("(?:the\\s+)?(?:return window|returns? period|return deadline|returns? policy)\\s+(?:for|on)\\s+(?:the\\s+|my\\s+)?(.+?)\\s+(?:closes|ends|is|shuts|runs out|expires)\\s+(?:on\\s+)?{DATEISH}")), |m| {
            Some(Intent::new("warranty.add", obj! { "item" => m.s(1), "kind" => "return", "when" => m.s(2) }))
        }),
        rule(re(&format!("(?:i\\s+)?(?:can|have to|must|need to)\\s+return\\s+(?:the\\s+|my\\s+)?(.+?)\\s+(?:by|before|until)\\s+{DATEISH}")), |m| {
            Some(Intent::new("warranty.add", obj! { "item" => m.s(1), "kind" => "return", "when" => m.s(2) }))
        }),
        rule(re("(?:my\\s+|show my\\s+)?(?:warranties|returns|return windows|warranty list)"), |_| Some(Intent::bare("warranty.list"))),
        rule(re("(?:i(?:'ve| have)?\\s+)?(?:returned|sent back|took back)\\s+(?!(?:the\\s+)?(?:call|calls|favou?r|home|from|to|fire|serve|ball)\\b)(?:the\\s+|my\\s+)?(.+)"), |m| {
            Some(Intent::new("warranty.done", obj! { "item" => m.s(1) }))
        }),
        rule(re("i(?:'m| am)\\s+keeping\\s+(?:the\\s+|my\\s+)?(.+)"), |m| Some(Intent::new("warranty.done", obj! { "item" => m.s(1), "kept" => true }))),

        // documents
        rule(re(&format!("(?:my\\s+|our\\s+|the\\s+)?(.{{2,60}}?)\\s+(?:expires|expire|expiring|expired|is valid until|valid until|valid till|good until)\\s+(?:on\\s+|in\\s+)?{DATEISH}")), |m| {
            Some(Intent::new("doc.add", obj! { "name" => m.s(1), "when" => m.s(2) }))
        }),
        rule(re(&format!("(?:my\\s+|our\\s+|the\\s+)?((?:{W}\\s+){{0,4}}?(?:{DOCW})(?:\\s+{W}){{0,2}}?)\\s+(?:ends|runs out|renews|is due for renewal|due for renewal|needs renewing)\\s+(?:on\\s+|in\\s+)?{DATEISH}")), |m| {
            Some(Intent::new("doc.add", obj! { "name" => m.s(1), "when" => m.s(2) }))
        }),
        rule(re("(?:my\\s+|show my\\s+)?(?:documents|docs|papers|paperwork|document vault|expiry dates)"), |_| Some(Intent::bare("doc.list"))),
        rule(re("when\\s+(?:does|do|is)\\s+(?:my\\s+)?(.+?)\\s+(?:expire|run out|end|due for renewal)\\??"), |m| Some(Intent::new("doc.list", obj! { "name" => m.s(1) }))),
        rule(re(&format!("(?:remove|delete|drop)\\s+(?:my\\s+|the\\s+)?(.+?)\\s+from\\s+(?:my\\s+)?(?:documents|docs|paperwork)|(?:remove|delete|drop)\\s+(?:my\\s+|the\\s+)?((?:{W}\\s+){{0,2}}?(?:{DOCW}))(?:\\s+date)?")), |m| {
            Some(Intent::new("doc.remove", obj! { "name" => m.s(1).or(m.s(2)) }))
        }),

        // relocation
        rule(re("(?:i(?:'m| am)|we(?:'re| are))\\s+(?:moving|relocating|emigrating)\\s+(?:abroad\\s+)?to\\s+(?!(?:a|an|the|my|our|new|another|his|her)\\b)(.+?)(?:\\s+((?:in|on|by|around|next|this|early|late|end of)\\s+.+))?|(?:help me\\s+)?(?:relocate|emigrate)\\s+to\\s+(.+)|(?:start\\s+(?:a\\s+)?)?(?:move|relocation)\\s+checklist\\s+(?:for\\s+)?(.+)"), |m| {
            Some(Intent::new("relocation.start", obj! { "destination" => m.s(1).or(m.s(3)).or(m.s(4)), "when" => m.get(2).filter(|s| !s.is_empty()) }))
        }),
        rule(re("(?:my\\s+|show my\\s+)?(?:move|moving|relocation)\\s+(?:checklist|list|plan|tracker)"), |_| Some(Intent::bare("relocation.show"))),
        rule(re("tick\\s+(?:off\\s+)?(?:the\\s+|my\\s+)?(.+?)(?:\\s+(?:on|off)\\s+(?:my\\s+|the\\s+)?(?:move|moving|relocation)(?:\\s+(?:checklist|list))?)?"), |m| {
            Some(Intent::new("relocation.tick", obj! { "item" => m.s(1) }))
        }),
    ]);

    add_examples("warranty.add", &["warranty for the laptop ends 12 May 2027", "return window for the shoes closes Friday", "the fridge warranty expires June 2028", "I can return the jacket by 15 November"]);
    add_examples("warranty.list", &["my warranties", "my returns"]);
    add_examples("warranty.done", &["returned the shoes", "I'm keeping the jacket"]);
    add_examples("doc.add", &["my passport expires 3 March 2027", "driving licence expires June 2028", "visa ends 30 Nov", "car insurance renews 1 Jan", "my residence permit expires 14 August 2027"]);
    add_examples("doc.list", &["my documents", "when does my passport expire?"]);
    add_examples("doc.remove", &["remove my visa", "delete the car insurance from my documents"]);
    add_examples("relocation.start", &["I'm moving to Canada", "I'm relocating to Germany in March", "we're moving to Dubai"]);
    add_examples("relocation.show", &["my move checklist", "relocation checklist"]);
    add_examples("relocation.tick", &["tick flights", "tick off the police certificate"]);

    add_cues("doc", &["passport", "visa", "licence", "license", "permit", "expires", "expiry", "insurance", "documents", "id card", "renewal"]);
    add_cues("warranty", &["warranty", "guarantee", "return window", "return by", "returned", "refund", "receipt"]);
    add_cues("relocation", &["moving to", "relocating", "relocation", "emigrate", "move abroad", "checklist", "police certificate", "ielts", "proof of funds"]);

    add_capability(
        card(
            "documents",
            "Documents and ID expiry",
            &["passport", "visa", "licence", "license", "permit", "expires", "expiry", "insurance", "documents", "id card"],
            "I keep the expiry dates of your passport, visa, licence, ID, permits and insurance, and bring each up well before it runs out. If your passport will have under six months left on a trip you've told me about, I say so.",
            &["my passport expires 3 March 2027", "driving licence expires June 2028", "visa ends 30 Nov", "car insurance renews 1 Jan", "my documents"],
            "Your morning brief mentions each one at 6 months, 90, 30 and 7 days before; at 30 and 7 days I ping you too.",
            Some("I keep only the name and the date. Never send me document numbers or scans; I won't keep them."),
        ),
        "Home and paperwork",
    );
    add_capability(
        card(
            "warranties",
            "Warranties and returns",
            &["warranty", "guarantee", "return window", "return by", "refund", "receipt"],
            "I remember when a return window closes and when a warranty ends, and remind you before either runs out.",
            &["warranty for the laptop ends 12 May 2027", "return window for the shoes closes Friday", "returned the shoes", "my warranties"],
            "Returns get a reminder a day or two before; warranties a month before. A receipt photo can start one.",
            None,
        ),
        "Home and paperwork",
    );
    add_capability(
        card(
            "relocation",
            "Moving abroad checklist",
            &["moving to", "relocating", "relocation", "emigrate", "move abroad", "police certificate", "proof of funds"],
            "Tell me where you're moving and I set up a short checklist: passport validity, visa type, police certificate, proof of funds, language test, credential evaluation, flights and somewhere to stay.",
            &["I'm moving to Canada", "my move checklist", "tick flights", "my police certificate expires 3 May 2027"],
            "Anything with an expiry date goes in your documents, so I watch it for you.",
            Some("General steps for any country. For the rules themselves, the destination's official immigration site decides."),
        ),
        "Home and paperwork",
    );

    add_brief("paperwork", |db, user, today, now| async move {
        let mut out: Vec<BriefItem> = Vec::new();
        let due: Vec<Doc> = docs(&db, &user)
            .await?
            .into_iter()
            .filter(|r| {
                let d = days_until(&r.expires_on, &user, now);
                doc_due(d) || (-3..0).contains(&d)
            })
            .collect();
        if !due.is_empty() {
            let say = |r: &Doc| {
                let d = days_until(&r.expires_on, &user, now);
                if d < 0 {
                    format!("your {} expired {}", r.name.to_lowercase(), say_date(&r.expires_on, &user, now))
                } else {
                    format!("your {} {} {}, {}", r.name.to_lowercase(), if r.kind == "insurance" { "renews" } else { "expires" }, say_date(&r.expires_on, &user, now), say_in(d))
                }
            };
            out.push(BriefItem { p: 10.0, text: cap(&format!("{}.", due.iter().take(2).map(say).collect::<Vec<_>>().join(", and "))) });
        }
        for w in passport_warnings(&db, &user, &today).await? {
            let d = days_until(&w.starts, &user, now);
            if (58..=60).contains(&d) || (28..=30).contains(&d) || d <= 14 {
                out.push(BriefItem { p: 9.0, text: warn_line(&w, &user, now) });
                break;
            }
        }
        let ws = wars(&db, &user).await?;
        let ret: Vec<&War> = ws.iter().filter(|w| w.kind == "return" && (0..=3).contains(&days_until(&w.ends_on, &user, now))).collect();
        if !ret.is_empty() {
            out.push(BriefItem {
                p: 12.0,
                text: format!("Last days to return: {}.", ret.iter().map(|w| format!("the {} ({})", w.item, say_date(&w.ends_on, &user, now))).collect::<Vec<_>>().join(", ")),
            });
        }
        let war: Vec<&War> = ws
            .iter()
            .filter(|w| {
                let d = days_until(&w.ends_on, &user, now);
                w.kind == "warranty" && ((28..=30).contains(&d) || (0..=7).contains(&d))
            })
            .collect();
        if let Some(w) = war.first() {
            out.push(BriefItem {
                p: 14.0,
                text: format!("The {} warranty ends {}, {}.", w.item, say_date(&w.ends_on, &user, now), say_in(days_until(&w.ends_on, &user, now))),
            });
        }
        Ok(out)
    });

    add_pinger("docs", |db, user, today, now| async move {
        let mut out: Vec<PingItem> = Vec::new();
        for r in docs(&db, &user).await? {
            let d = days_until(&r.expires_on, &user, now);
            let step = if (0..=7).contains(&d) { 7 } else if d > 7 && d <= 30 { 30 } else { 0 };
            if step != 0 {
                out.push(PingItem {
                    key: format!("doc:{}:{}:{step}", r.id, r.expires_on),
                    text: format!("Your {} {} {}, {}.", r.name.to_lowercase(), if r.kind == "insurance" { "renews" } else { "expires" }, say_date(&r.expires_on, &user, now), say_in(d)),
                    button: None,
                });
            }
        }
        for w in passport_warnings(&db, &user, &today).await? {
            if days_until(&w.starts, &user, now) <= 90 {
                out.push(PingItem { key: format!("passtrip:{}:{}:{}", w.doc.id, w.trip_id, w.doc.expires_on), text: warn_line(&w, &user, now), button: None });
            }
        }
        out.truncate(3);
        Ok(out)
    });
    add_pinger("warranty", |db, user, _today, now| async move {
        let mut out: Vec<PingItem> = Vec::new();
        for w in wars(&db, &user).await? {
            let d = days_until(&w.ends_on, &user, now);
            if w.kind == "return" && (0..=2).contains(&d) {
                out.push(PingItem {
                    key: format!("ret:{}:{}", w.id, if d == 0 { "today" } else { "soon" }),
                    text: format!("The return window for the {} closes {}. Say \"I'm keeping the {}\" if you've decided.", w.item, say_date(&w.ends_on, &user, now), w.item),
                    button: None,
                });
            }
            if w.kind == "warranty" && d > 0 && d <= 30 {
                out.push(PingItem {
                    key: format!("war:{}:30", w.id),
                    text: format!("The {} warranty ends {}, {}. If anything's wrong with it, now's the time to claim.", w.item, say_date(&w.ends_on, &user, now), say_in(d)),
                    button: None,
                });
            }
        }
        out.truncate(2);
        Ok(out)
    });
}
