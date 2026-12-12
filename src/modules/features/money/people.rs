//! Port of `lifeline-ts/src/modules/features/money/people.ts` (618 lines of TypeScript).
//!
//! Money between people: IOUs, freelance invoices and savings circles (ajo, esusu, tontine, chama,
//! tanda, susu, hui). All three are ledgers for the person only. Nothing here moves money, and the
//! only thing that ever reaches someone else is an invoice reminder the person confirms with a yes.

use super::common::{
    add_brief, add_money_button, add_period, add_pinger, amt, amt_source, arg_f, arg_s, by_name, cap, card, clean, days_until, dt,
    dyn_re, ensure_daily, first_name, fmt, fmt_s, has_card_number, list_words, norm_cur, nth, parse_day, period_of, plural, re,
    returned_id, run_from_button, say_date, spread_amt, today_of, totals, totals_rows, BriefItem, PingItem, NAME, PERIOD,
};
use crate::base::email::{can_email, send_email, EmailOpts};
use crate::base::plugins::{add_capability, add_cues, add_examples, add_rules, add_schema, ButtonReply};
use crate::prelude::*;
use std::sync::{LazyLock, Mutex};

#[derive(Debug, Clone)]
struct Iou { id: i64, who: String, direction: String, amount: String, paid: String, currency: String, note: Option<String>, due: Option<String> }
impl Iou {
    fn from_row(r: &Row) -> Iou {
        Iou {
            id: r.int("id"), who: r.string("who"), direction: r.string("direction"), amount: r.string("amount"), paid: r.string("paid"),
            currency: r.string("currency"), note: r.str("note"), due: r.str("due"),
        }
    }
}
#[derive(Debug, Clone)]
struct Invoice { id: i64, client: String, amount: String, currency: String, due_on: Option<String>, email: Option<String> }
impl Invoice {
    fn from_row(r: &Row) -> Invoice {
        Invoice { id: r.int("id"), client: r.string("client"), amount: r.string("amount"), currency: r.string("currency"), due_on: r.str("due_on"), email: r.str("email") }
    }
}
#[derive(Debug, Clone)]
struct Circle { id: i64, name: String, members: Vec<String>, amount: String, currency: String, period: String, start_on: String }
impl Circle {
    fn from_row(r: &Row) -> Circle {
        Circle {
            id: r.int("id"), name: r.string("name"), members: members_of(&r.json("members")), amount: r.string("amount"),
            currency: r.string("currency"), period: r.string("period"), start_on: r.string("start_on"),
        }
    }
}

fn left(r: &Iou) -> f64 {
    js_number(&r.amount) - js_number(&r.paid)
}
fn date_iso(d: Option<&str>) -> Option<String> {
    d.filter(|s| !s.is_empty()).map(|s| js_slice(s, 0, Some(10)))
}
async fn open_ious(db: &Db, user: &User) -> Result<Vec<Iou>> {
    let rows = db.query("SELECT id, who, direction, amount::text, paid::text, currency, note, due::text, settled_at FROM money_ious WHERE user_id=$1 AND settled_at IS NULL ORDER BY id", params![user.id]).await?;
    Ok(rows.iter().map(Iou::from_row).collect())
}
async fn open_invoices(db: &Db, user: &User) -> Result<Vec<Invoice>> {
    let rows = db.query("SELECT id, client, amount::text, currency, due_on::text, email, chased, paid_at FROM money_invoices WHERE user_id=$1 AND paid_at IS NULL ORDER BY due_on NULLS LAST, id", params![user.id]).await?;
    Ok(rows.iter().map(Invoice::from_row).collect())
}
/// `typeof members === "string" ? JSON.parse(members) : members`
fn members_of(v: &Value) -> Vec<String> {
    let v = match v {
        Value::String(s) => serde_json::from_str(s).unwrap_or(Value::Null),
        _ => v.clone(),
    };
    match v {
        Value::Array(a) => a.iter().map(|x| x.as_str().map(str::to_string).unwrap_or_else(|| x.to_string())).collect(),
        _ => Vec::new(),
    }
}
async fn circles(db: &Db, user: &User) -> Result<Vec<Circle>> {
    let rows = db.query("SELECT id, name, members, amount::text, currency, period, start_on::text FROM money_circles WHERE user_id=$1 AND active ORDER BY id DESC", params![user.id]).await?;
    Ok(rows.iter().map(Circle::from_row).collect())
}

/* ================= IOUs ================= */

fn iou_add() -> Action {
    Action::new("iou.add", 1, r#"Keep an IOU: someone owes the person money (direction they_owe, 'Ana owes me 40 for dinner') or the person owes someone (i_owe, 'I owe Tunde 15000'). 'due' is an optional date in their words. Currency as typed or an ISO code; leave it out to use theirs."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"who":{"type":"string","minLength":1,"maxLength":60},"amount":{"type":"number","exclusiveMinimum":0},"currency":{"type":"string","maxLength":8},"direction":{"type":"string","enum":["they_owe","i_owe"]},"note":{"type":"string","maxLength":120},"due":{"type":"string"}},"required":["who","amount","direction"]}"#)
        .run(|args, ctx| async move {
            let cur = norm_cur(arg_s(&args, "currency"), &ctx.user);
            let who = js_re!(r"'s$", "i").replace(&clean(arg_s(&args, "who").unwrap_or("")), "");
            let note = match arg_s(&args, "note") {
                Some(n) if !n.is_empty() && !has_card_number(n) => Some(js_re!(r"[.!?,]+$").replace(js_trim(n), "")),
                _ => None,
            };
            let due_arg = arg_s(&args, "due").filter(|s| !s.is_empty());
            let due = due_arg.and_then(|d| parse_day(d, &ctx.user, ctx.now));
            if let (Some(d), None) = (due_arg, &due) {
                bail!("I couldn't read a date in \"{d}\". When should it be paid back?");
            }
            let direction = arg_s(&args, "direction").unwrap_or("").to_string();
            let amount = arg_f(&args, "amount").unwrap_or(0.0);
            let r = ctx.db.one("INSERT INTO money_ious (user_id, who, direction, amount, currency, note, due) VALUES ($1,$2,$3,$4,$5,$6,$7) RETURNING id", params![ctx.user.id, cap(&who), direction.as_str(), amount, cur.as_str(), note.clone(), due.clone()]).await?;
            if due.is_some() {
                ensure_daily(&ctx.db, &ctx.user).await?;
            }
            let all: Vec<Iou> = open_ious(&ctx.db, &ctx.user).await?.into_iter().filter(|x| x.who.to_lowercase() == who.to_lowercase() && x.direction == direction && x.currency == cur).collect();
            let sum: f64 = all.iter().fold(0.0, |s, x| s + left(x));
            let more = if all.len() > 1 { format!(" That's {} in all.", fmt(sum, &cur)) } else { String::new() };
            let when = due.as_deref().map(|d| format!(", due {}", say_date(d, &ctx.user, ctx.now))).unwrap_or_default();
            let what = format!("{}{}{when}", fmt(amount, &cur), note.as_deref().map(|n| format!(" for {n}")).unwrap_or_default());
            let id = returned_id(r)?;
            let w = cap(&who);
            Ok(if direction == "they_owe" {
                ActionResult::reply(format!("{w} owes you {what}.{more} Say \"remind {w}\" for a friendly nudge to send, or \"{w} paid me back\" when it's sorted.")).with_undo(json!({ "id": id }))
            } else {
                ActionResult::reply(format!("You owe {w} {what}.{more} Say \"I paid {w} back\" when it's done.")).with_undo(json!({ "id": id }))
            })
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM money_ious WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Taken off.".to_string())
        })
}

fn iou_list() -> Action {
    Action::new("iou.list", 1, r#"Show open IOUs: who owes the person money and who they owe, with totals per currency."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"direction":{"type":"string","enum":["they_owe","i_owe"]}}}"#)
        .run(|args, ctx| async move {
            let rows = open_ious(&ctx.db, &ctx.user).await?;
            if rows.is_empty() {
                return Ok(ActionResult::reply("Nobody owes you anything I know of, and you don't owe anyone. Say \"Ana owes me 40 for dinner\" to keep one."));
            }
            let line = |r: &Iou| {
                format!(
                    "- {}: {}{}{}",
                    r.who,
                    fmt(left(r), &r.currency),
                    r.note.as_deref().filter(|n| !n.is_empty()).map(|n| format!(" for {n}")).unwrap_or_default(),
                    date_iso(r.due.as_deref()).map(|d| format!(", due {}", say_date(&d, &ctx.user, ctx.now))).unwrap_or_default()
                )
            };
            let they: Vec<&Iou> = rows.iter().filter(|r| r.direction == "they_owe").collect();
            let me: Vec<&Iou> = rows.iter().filter(|r| r.direction == "i_owe").collect();
            let mut out: Vec<String> = Vec::new();
            let sec = |out: &mut Vec<String>, head: &str, rs: &[&Iou]| {
                if !rs.is_empty() {
                    out.push(head.to_string());
                    out.extend(rs.iter().map(|r| line(r)));
                }
            };
            let tot = |rs: &[&Iou]| totals(&rs.iter().map(|r| (left(r), r.currency.clone())).collect::<Vec<_>>());
            let they_head = format!("Owed to you: {}.", tot(&they));
            let me_head = format!("You owe: {}.", tot(&me));
            let direction = arg_s(&args, "direction");
            if direction == Some("i_owe") {
                sec(&mut out, &me_head, &me);
                if !they.is_empty() {
                    out.push(String::new());
                    out.push(js_re!(r"\.$").replace(&they_head, " to you in all.").replacen("Owed to you: ", "And ", 1));
                }
            } else {
                sec(&mut out, &they_head, &they);
                if !me.is_empty() {
                    if !out.is_empty() {
                        out.push(String::new());
                    }
                    sec(&mut out, &me_head, &me);
                }
            }
            if out.is_empty() {
                out.push(if direction == Some("i_owe") { "You don't owe anyone that I know of." } else { "Nobody owes you anything right now." }.to_string());
            }
            Ok(ActionResult::reply(out.join("\n")))
        })
}

/// Pay off IOUs with one person, oldest first. Returns what changed so it can be undone.
async fn settle_ious(ctx: &Ctx, rows: &[Iou], amount: Option<f64>) -> Result<(Vec<Value>, f64)> {
    let mut changed: Vec<Value> = Vec::new();
    let mut pool = amount.unwrap_or(f64::INFINITY);
    let mut applied = 0.0;
    for r in rows {
        if pool <= 0.0 {
            break;
        }
        let take = left(r).min(pool);
        pool -= take;
        applied += take;
        changed.push(json!({ "id": r.id, "paid": r.paid }));
        let paid = js_number(&r.paid) + take;
        let settled = if paid >= js_number(&r.amount) - 1e-9 { Some(ctx.now) } else { None };
        ctx.db.query("UPDATE money_ious SET paid=$2, settled_at=$3 WHERE id=$1", params![r.id, paid, settled]).await?;
    }
    Ok((changed, applied))
}

async fn iou_settle_run(args: Value, ctx: Ctx) -> Result<ActionResult> {
    let all = open_ious(&ctx.db, &ctx.user).await?;
    let direction = arg_s(&args, "direction").filter(|s| !s.is_empty());
    let pool: Vec<Iou> = match direction {
        Some(d) => all.into_iter().filter(|r| r.direction == d).collect(),
        None => all,
    };
    let typed = arg_s(&args, "who").unwrap_or("");
    let Some(hit) = by_name(&pool, |r| &r.who, typed).cloned() else {
        if direction != Some("i_owe") {
            let invs = open_invoices(&ctx.db, &ctx.user).await?;
            if let Some(inv) = by_name(&invs, |i| &i.client, typed) {
                return pay_invoice(&ctx, inv).await;
            }
        }
        return Ok(ActionResult::reply(format!("I don't have anything open with {}. Say \"who owes me\" to see what I'm keeping.", cap(&clean(typed)))));
    };
    let currency = arg_s(&args, "currency").filter(|s| !s.is_empty());
    let want_cur = currency.map(|c| norm_cur(Some(c), &ctx.user));
    let rows: Vec<Iou> = pool
        .iter()
        .filter(|r| r.who == hit.who && r.direction == hit.direction && want_cur.as_ref().is_none_or(|c| &r.currency == c))
        .cloned()
        .collect();
    let before: f64 = rows.iter().fold(0.0, |s, r| s + left(r));
    let (changed, applied) = settle_ious(&ctx, &rows, arg_f(&args, "amount")).await?;
    let rest = before - applied;
    let Some(first) = rows.first() else { bail!("Cannot read properties of undefined (reading 'currency')") };
    let cur = first.currency.as_str();
    let they = hit.direction == "they_owe";
    let who = &hit.who;
    let reply = if rest <= 1e-9 {
        if they { format!("{who}'s paid you back {}. All square.", fmt(applied, cur)) } else { format!("You've paid {who} back {}. All square.", fmt(applied, cur)) }
    } else if they {
        format!("{who} paid {}; {} still to come.", fmt(applied, cur), fmt(rest, cur))
    } else {
        format!("You've paid {who} {}; {} still to go.", fmt(applied, cur), fmt(rest, cur))
    };
    Ok(ActionResult::reply(reply).with_undo(json!({ "changed": changed })))
}
async fn iou_settle_undo(p: Value, ctx: Ctx) -> Result<String> {
    for c in p["changed"].as_array().cloned().unwrap_or_default() {
        ctx.db.query("UPDATE money_ious SET paid=$2, settled_at=NULL WHERE id=$1 AND user_id=$3", params![&c["id"], &c["paid"], ctx.user.id]).await?;
    }
    Ok("Back to owing.".to_string())
}

fn iou_settle() -> Action {
    Action::new("iou.settle", 1, r#"Mark an IOU paid back, fully or by 'amount': 'Ana paid me back' (direction they_owe) or 'I paid Tunde back' (i_owe). Also settles a client's open invoice if that's what the name matches."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"who":{"type":"string","minLength":1},"amount":{"type":"number","exclusiveMinimum":0},"currency":{"type":"string","maxLength":8},"direction":{"type":"string","enum":["they_owe","i_owe"]}},"required":["who"]}"#)
        .run(iou_settle_run)
        .undo(iou_settle_undo)
}

const TONES: [&str; 3] = ["friendly", "normal", "direct"];
fn iou_draft(tone: &str, who: &str, owed: &str, note: Option<&str>, due: Option<&str>) -> String {
    let what = format!("{owed}{}", note.filter(|n| !n.is_empty()).map(|n| format!(" for {n}")).unwrap_or_default());
    if tone == "friendly" {
        return format!("Hey {who}, hope you're well. Just a gentle nudge about the {what} whenever you get a chance. No stress, thank you.");
    }
    if tone == "normal" {
        return format!("Hi {who}, quick reminder about the {what}. Could you send it over {}? Thanks.", due.map(|d| format!("by {d}")).unwrap_or_else(|| "this week".into()));
    }
    format!("Hi {who}, I still need the {what} back. Can you pay it {}, please?", due.map(|d| format!("by {d}")).unwrap_or_else(|| "by the end of the week".into()))
}

async fn iou_remind_run(args: Value, ctx: Ctx) -> Result<ActionResult> {
    let all = open_ious(&ctx.db, &ctx.user).await?;
    let typed = arg_s(&args, "who").unwrap_or("");
    let theirs: Vec<Iou> = all.iter().filter(|r| r.direction == "they_owe").cloned().collect();
    let Some(hit) = by_name(&theirs, |r| &r.who, typed).cloned() else {
        let mine_rows: Vec<Iou> = all.iter().filter(|r| r.direction == "i_owe").cloned().collect();
        if let Some(mine) = by_name(&mine_rows, |r| &r.who, typed) {
            return Ok(ActionResult::reply(format!(
                "You owe {} {}, so there's nothing to chase. Say \"I paid {} back\" when it's sorted.",
                mine.who,
                fmt(left(mine), &mine.currency),
                mine.who
            )));
        }
        let invs = open_invoices(&ctx.db, &ctx.user).await?;
        if let Some(inv) = by_name(&invs, |i| &i.client, typed) {
            return Ok(ActionResult::reply(format!("{} has an open invoice. Say \"chase {}\" and I'll draft a proper email for it.", inv.client, inv.client)));
        }
        let c = cap(&clean(typed));
        return Ok(ActionResult::reply(format!("I don't have anything {c} owes you. Say \"{c} owes me 40 for dinner\" first.")));
    };
    let rows: Vec<&Iou> = all.iter().filter(|r| r.who == hit.who && r.direction == "they_owe" && r.currency == hit.currency).collect();
    let owed = fmt(rows.iter().fold(0.0, |s, r| s + left(r)), &hit.currency);
    let note = if rows.len() == 1 { hit.note.clone() } else { None };
    let due = rows.iter().find(|r| r.due.as_deref().is_some_and(|d| !d.is_empty())).and_then(|r| r.due.clone());
    let tone = arg_s(&args, "tone").unwrap_or("friendly").to_string();
    let due_say = due.as_deref().and_then(|d| date_iso(Some(d))).map(|d| say_date(&d, &ctx.user, ctx.now));
    let text = iou_draft(&tone, &hit.who, &owed, note.as_deref(), due_say.as_deref());
    let label = if tone == "normal" { "A plain one" } else if tone == "direct" { "A direct one" } else { "A friendly one" };
    let buttons: Vec<Button> = TONES
        .iter()
        .filter(|t| **t != tone)
        .map(|t| Button::new(if *t == "direct" { "More direct" } else if *t == "normal" { "Plainer" } else { "Friendlier" }, format!("mn:iou:{}:{t}", hit.id)))
        .collect();
    Ok(ActionResult::reply(format!("{label} to send {} yourself:\n\n```\n{text}\n```\n\nI never send these for you.", hit.who)).with_buttons(buttons))
}

fn iou_remind() -> Action {
    Action::new("iou.remind", 1, r#"Draft a reminder the person sends themselves to someone who owes them money: tone friendly (default), normal or direct. Never sends anything."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"who":{"type":"string","minLength":1},"tone":{"type":"string","enum":["friendly","normal","direct"]}},"required":["who"]}"#)
        .run(iou_remind_run)
}

/* ================= invoices ================= */

fn inv_add() -> Action {
    Action::new("invoice.add", 1, r#"Keep an invoice the person (a freelancer) sent a client: 'client', 'amount', optional 'due' date in their words and the client's 'email'. I watch it and help chase it if it runs late."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"client":{"type":"string","minLength":1,"maxLength":80},"amount":{"type":"number","exclusiveMinimum":0},"currency":{"type":"string","maxLength":8},"due":{"type":"string"},"email":{"type":"string","format":"email","pattern":"^(?:[A-Za-z0-9_'+\\-]+\\.)*[A-Za-z0-9_'+\\-]*[A-Za-z0-9_+-]@(?:[A-Za-z0-9][A-Za-z0-9\\-]*\\.)+[A-Za-z]{2,}$"}},"required":["client","amount"]}"#)
        .run(|args, ctx| async move {
            let cur = norm_cur(arg_s(&args, "currency"), &ctx.user);
            let client = cap(&clean(arg_s(&args, "client").unwrap_or("")));
            let due_arg = arg_s(&args, "due").filter(|s| !s.is_empty());
            let due = due_arg.and_then(|d| parse_day(d, &ctx.user, ctx.now));
            if let (Some(d), None) = (due_arg, &due) {
                bail!("I couldn't read a date in \"{d}\". When is the invoice due?");
            }
            let amount = arg_f(&args, "amount").unwrap_or(0.0);
            let email = arg_s(&args, "email").map(str::to_string);
            let same = open_invoices(&ctx.db, &ctx.user)
                .await?
                .into_iter()
                .find(|i| i.client.to_lowercase() == client.to_lowercase() && js_number(&i.amount) == amount && i.currency == cur);
            let id = if let Some(same) = &same {
                ctx.db.query("UPDATE money_invoices SET due_on=COALESCE($2,due_on), email=COALESCE($3,email) WHERE id=$1", params![same.id, due.clone(), email.clone()]).await?;
                same.id
            } else {
                let r = ctx.db.one("INSERT INTO money_invoices (user_id, client, amount, currency, due_on, email) VALUES ($1,$2,$3,$4,$5,$6) RETURNING id", params![ctx.user.id, client.as_str(), amount, cur.as_str(), due.clone(), email.clone()]).await?;
                returned_id(r)?
            };
            ensure_daily(&ctx.db, &ctx.user).await?;
            let when = due.as_deref().map(|d| format!(", due {}", say_date(d, &ctx.user, ctx.now))).unwrap_or_default();
            let tail = if due.is_some() {
                format!("I'll tell you if it runs late, and \"chase {client}\" drafts a polite reminder.")
            } else {
                format!("Tell me the due date (\"invoice {} to {client} due 30 Nov\") and I'll watch it.", js_num_str(amount))
            };
            let r = ActionResult::reply(format!("Invoice to {client} for {}{when}. {tail} Say \"{client} paid\" when the money lands.", fmt(amount, &cur)));
            Ok(if same.is_some() { r } else { r.with_undo(json!({ "id": id })) })
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM money_invoices WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Invoice taken off.".to_string())
        })
}

async fn pay_invoice(ctx: &Ctx, inv: &Invoice) -> Result<ActionResult> {
    ctx.db.query("UPDATE money_invoices SET paid_at=$2 WHERE id=$1", params![inv.id, ctx.now]).await?;
    let year = dt(&today_of(&ctx.user, ctx.now)).year().to_string();
    let paid = ctx.db.query("SELECT amount::text, currency FROM money_invoices WHERE user_id=$1 AND paid_at IS NOT NULL AND EXTRACT(YEAR FROM paid_at AT TIME ZONE $2)::text=$3", params![ctx.user.id, ctx.user.tz.as_str(), year]).await?;
    Ok(ActionResult::reply(format!(
        "{} paid the {}. That's {} paid this year across {}.",
        inv.client,
        fmt_s(&inv.amount, &inv.currency),
        totals_rows(&paid),
        plural(paid.len() as i64, "invoice")
    ))
    .with_undo(json!({ "id": inv.id })))
}

fn inv_paid() -> Action {
    Action::new("invoice.paid", 1, r#"Mark a client's invoice paid ('Acme paid'). If the name isn't a client, it settles that person's IOU or marks them paid in a savings circle."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"client":{"type":"string","minLength":1}},"required":["client"]}"#)
        .run(|args, ctx| async move {
            let typed = arg_s(&args, "client").unwrap_or("").to_string();
            let invs = open_invoices(&ctx.db, &ctx.user).await?;
            if let Some(inv) = by_name(&invs, |i| &i.client, &typed) {
                return pay_invoice(&ctx, inv).await;
            }
            let theirs: Vec<Iou> = open_ious(&ctx.db, &ctx.user).await?.into_iter().filter(|r| r.direction == "they_owe").collect();
            if let Some(iou) = by_name(&theirs, |r| &r.who, &typed) {
                return iou_settle_run(json!({ "who": iou.who, "direction": "they_owe" }), ctx.clone()).await;
            }
            let cs = circles(&ctx.db, &ctx.user).await?;
            if let Some(c) = cs.iter().find(|x| by_name(&x.members, |m| m.as_str(), &typed).is_some()) {
                return savings_paid_run(json!({ "members": [typed], "circle": c.name }), ctx.clone()).await;
            }
            Ok(ActionResult::reply(format!("I don't have an open invoice for {}. Say \"my invoices\" to see them.", cap(&clean(&typed)))))
        })
        .undo(|p, ctx| async move {
            if truthy(&p["id"]) {
                ctx.db.query("UPDATE money_invoices SET paid_at=NULL WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            }
            if truthy(&p["changed"]) {
                iou_settle_undo(p.clone(), ctx.clone()).await?;
            }
            if truthy(&p["pays"]) {
                savings_paid_undo(p.clone(), ctx.clone()).await?;
            }
            Ok("Back to unpaid.".to_string())
        })
}

fn inv_list() -> Action {
    Action::new("invoice.list", 1, r#"Show the person's open invoices with due dates and anything overdue, plus what's been paid this year."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .run(|_a, ctx| async move {
            let rows = open_invoices(&ctx.db, &ctx.user).await?;
            if rows.is_empty() {
                return Ok(ActionResult::reply("No open invoices. Say \"invoice 1500 to Acme due 30 Nov\" when you send one."));
            }
            let lines: Vec<String> = rows
                .iter()
                .map(|i| {
                    let d = i.due_on.as_deref().filter(|s| !s.is_empty()).map(|due| days_until(due, &ctx.user, ctx.now));
                    let when = match d {
                        None => "no due date".to_string(),
                        Some(d) if d < 0 => format!("{} overdue", plural(-d, "day")),
                        Some(_) => format!("due {}", say_date(i.due_on.as_deref().unwrap_or(""), &ctx.user, ctx.now)),
                    };
                    format!("- {}: {}, {when}", i.client, fmt_s(&i.amount, &i.currency))
                })
                .collect();
            let late: Vec<&Invoice> = rows.iter().filter(|i| i.due_on.as_deref().is_some_and(|d| !d.is_empty() && days_until(d, &ctx.user, ctx.now) < 0)).collect();
            let head = format!(
                "{}, {} in all.",
                plural(rows.len() as i64, "open invoice"),
                totals(&rows.iter().map(|i| (js_number(&i.amount), i.currency.clone())).collect::<Vec<_>>())
            );
            let mut out = vec![head];
            out.extend(lines);
            if let Some(l) = late.first() {
                out.push(String::new());
                out.push(format!("Say \"chase {}\" for a polite reminder to send.", l.client));
            }
            Ok(ActionResult::reply(out.join("\n")))
        })
}

const TIERS: [&str; 3] = ["gentle", "firm", "final"];
fn tier_for(days_late: i64) -> &'static str {
    if days_late >= 21 {
        "final"
    } else if days_late >= 7 {
        "firm"
    } else {
        "gentle"
    }
}
struct Draft { subject: String, body: String }
fn invoice_draft(ctx: &Ctx, inv: &Invoice, tier: &str) -> Draft {
    let sum = fmt_s(&inv.amount, &inv.currency);
    let due_on = inv.due_on.as_deref().filter(|s| !s.is_empty());
    let due = due_on.map(|d| js_re!(r"^(today|tomorrow|yesterday)$").replace_with(&say_date(d, &ctx.user, ctx.now), |m| m.full().to_string()));
    let late = due_on.map(|d| -days_until(d, &ctx.user, ctx.now)).unwrap_or(0);
    let sign = Some(first_name(&ctx.user)).filter(|s| !s.is_empty()).unwrap_or_else(|| "Thanks".into());
    let hi = format!("Hi {} team,", inv.client);
    let due_s = due.clone().unwrap_or_else(|| "null".into());
    if tier == "gentle" {
        let line = if late > 0 {
            format!(
                "A friendly reminder that my invoice for {sum} was due {}. If it's already on its way, thank you, and please ignore this.",
                if due_s == "yesterday" { "yesterday".to_string() } else { format!("on {due_s}") }
            )
        } else {
            let when = match due.as_deref() {
                Some(d) if !d.is_empty() => {
                    if js_re!(r"^(today|tomorrow)$").test(d) { d.to_string() } else { format!("on {d}") }
                }
                _ => "soon".to_string(),
            };
            format!("A quick heads-up that my invoice for {sum} is due {when}.")
        };
        return Draft {
            subject: format!("Invoice for {sum}{}", due.as_deref().filter(|d| !d.is_empty()).map(|d| format!(", due {d}")).unwrap_or_default()),
            body: format!("{hi}\n\nI hope all's well. {line}\n\nCould you let me know when to expect payment?\n\nBest,\n{sign}"),
        };
    }
    let due_on_part = |trail: &str| due.as_deref().filter(|d| !d.is_empty()).map(|d| format!(", due on {d}{trail}")).unwrap_or_default();
    if tier == "firm" {
        return Draft {
            subject: format!("Overdue invoice: {sum}"),
            body: format!(
                "{hi}\n\nMy invoice for {sum}{} is now {} overdue. Please arrange payment this week, or let me know if something is holding it up.\n\nThanks,\n{sign}",
                due_on_part(","),
                plural(late, "day")
            ),
        };
    }
    let by = (dt(&today_of(&ctx.user, ctx.now)) + Duration::days(7)).format("%-d %B").to_string();
    Draft {
        subject: format!("Final reminder: invoice for {sum}"),
        body: format!(
            "{hi}\n\nThis is my final reminder about the invoice for {sum}{}, now {} overdue. Please pay by {by}, or reply to agree a date.\n\nRegards,\n{sign}",
            due_on_part(""),
            if late >= 14 { format!("{} weeks", js_num_str(js_round(late as f64 / 7.0))) } else { plural(late, "day") }
        ),
    }
}
async fn verified_email(db: &Db, user: &User) -> Result<Option<String>> {
    if let Value::String(s) = user.pref("emailVerified") {
        return Ok(Some(s.clone()));
    }
    let r = db.one("SELECT external_id FROM identities WHERE user_id=$1 AND channel='email' LIMIT 1", params![user.id]).await?;
    Ok(r.and_then(|r| r.str("external_id")))
}
fn block(subject: &str, body: &str) -> String {
    format!("```\nSubject: {subject}\n\n{body}\n```")
}

fn inv_chase() -> Action {
    Action::new("invoice.chase", 1, r#"Draft a polite payment reminder email for a client's open invoice, escalating with how late it is: gentle, firm or final ('tier' to choose). The person sends it themselves, or says 'send it to <client>' for me to email it."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"client":{"type":"string","minLength":1},"tier":{"type":"string","enum":["gentle","firm","final"]}},"required":["client"]}"#)
        .run(|args, ctx| async move {
            let typed = arg_s(&args, "client").unwrap_or("").to_string();
            let invs = open_invoices(&ctx.db, &ctx.user).await?;
            let Some(inv) = by_name(&invs, |i| &i.client, &typed).cloned() else {
                let theirs: Vec<Iou> = open_ious(&ctx.db, &ctx.user).await?.into_iter().filter(|r| r.direction == "they_owe").collect();
                if let Some(iou) = by_name(&theirs, |r| &r.who, &typed) {
                    return iou_remind_run(json!({ "who": iou.who }), ctx.clone()).await;
                }
                let c = cap(&clean(&typed));
                return Ok(ActionResult::reply(format!("I don't have an open invoice for {c}. Say \"invoice 1500 to {c} due 30 Nov\" first.")));
            };
            let late = inv.due_on.as_deref().filter(|s| !s.is_empty()).map(|d| -days_until(d, &ctx.user, ctx.now)).unwrap_or(0);
            let tier = arg_s(&args, "tier").map(str::to_string).unwrap_or_else(|| tier_for(late).to_string());
            let d = invoice_draft(&ctx, &inv, &tier);
            let head = if late > 0 {
                format!("A {tier} reminder for {}, {} late, ready to send yourself:", inv.client, plural(late, "day"))
            } else {
                format!("{}'s invoice isn't late yet. Here's a {tier} heads-up you can send yourself:", inv.client)
            };
            let me = verified_email(&ctx.db, &ctx.user).await?.filter(|s| !s.is_empty());
            let can = can_email();
            let tail = match (&me, can) {
                (Some(me), true) => format!("\n\nOr say \"send it to {}\" and I'll email it from lifeline, with replies going to {me}.", inv.client),
                (None, true) => "\n\nOnce your email is confirmed (\"my email is ...\"), I can send these for you.".to_string(),
                _ => String::new(),
            };
            let r = ActionResult::reply(format!("{head}\n\n{}{tail}", block(&d.subject, &d.body)));
            Ok(if can && me.is_some() { r.with_buttons(vec![Button::new("Send it for me", format!("mn:inv:send:{}:{tier}", inv.id))]) } else { r })
        })
}

/// What `invoice.send`'s `needs` settled for an exact set of arguments (TypeScript wrote these back into `args`, so
/// the echo, the pending row and the run all saw them). Keyed by user and the arguments as the engine passed them.
static SETTLED: LazyLock<Mutex<Vec<(String, Map<String, Value>)>>> = LazyLock::new(Default::default);
fn settled_key(user: &User, args: &Value) -> String {
    let mut kv: Vec<(String, String)> = args.as_object().map(|m| m.iter().map(|(k, v)| (k.clone(), v.to_string())).collect()).unwrap_or_default();
    kv.sort();
    format!("{}:{}", user.id, serde_json::to_string(&kv).unwrap_or_default())
}
fn settled_get(user: &User, args: &Value) -> Option<Map<String, Value>> {
    let key = settled_key(user, args);
    SETTLED.lock().unwrap_or_else(|e| e.into_inner()).iter().rev().find(|(k, _)| *k == key).map(|(_, v)| v.clone())
}
fn settled_put(user: &User, args: &Value, filled: Map<String, Value>) {
    let key = settled_key(user, args);
    let mut g = SETTLED.lock().unwrap_or_else(|e| e.into_inner());
    g.retain(|(k, _)| *k != key);
    g.push((key, filled));
    if g.len() > 64 {
        g.remove(0);
    }
}
/// The body of `invoice.send`'s `needs`: the arguments as it leaves them, and its question if it has one.
async fn send_settle(args: &Value, ctx: &Ctx) -> Result<(Map<String, Value>, Option<Ask>)> {
    let mut a = args.as_object().cloned().unwrap_or_default();
    let typed = arg_s(args, "client").unwrap_or("").to_string();
    let invs = open_invoices(&ctx.db, &ctx.user).await?;
    let Some(inv) = by_name(&invs, |i| &i.client, &typed).cloned() else {
        return Ok((a, Some(Ask::new("client", format!("I don't have an open invoice for {}. Which client is it?", cap(&clean(&typed)))))));
    };
    a.insert("client".into(), json!(inv.client));
    let late = inv.due_on.as_deref().filter(|s| !s.is_empty()).map(|d| -days_until(d, &ctx.user, ctx.now)).unwrap_or(0);
    let tier = a.get("tier").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| tier_for(late).to_string());
    a.insert("tier".into(), json!(tier));
    let d = invoice_draft(ctx, &inv, &tier);
    let subject = a.get("subject").and_then(Value::as_str).map(str::to_string).unwrap_or(d.subject);
    a.insert("subject".into(), json!(subject));
    let body = a.get("body").and_then(Value::as_str).map(str::to_string).unwrap_or(d.body);
    a.insert("body".into(), json!(body));
    let me = verified_email(&ctx.db, &ctx.user).await?.filter(|s| !s.is_empty());
    if !can_email() || me.is_none() {
        let why = if !can_email() {
            "Email isn't switched on here yet"
        } else {
            "I only send these once your own email is confirmed, so the reply comes back to you. Say \"my email is ...\" to do that"
        };
        return Ok((a, Some(Ask::new("verified", format!("{why}. Here's the draft to send yourself:\n\n{}", block(&subject, &body))))));
    }
    let to = a.get("to").and_then(Value::as_str).map(str::to_string).or(inv.email.clone());
    match to {
        Some(t) => {
            a.insert("to".into(), json!(t));
        }
        None => {
            a.remove("to");
        }
    }
    if a.get("to").and_then(Value::as_str).is_none_or(str::is_empty) {
        return Ok((a, Some(Ask::new("to", format!("What's {}'s email address?", inv.client)))));
    }
    Ok((a, None))
}

fn inv_send() -> Action {
    Action::new("invoice.send", 2, r#"Email a payment reminder for a client's open invoice from lifeline, with the person's own verified address as reply-to. 'to' is the client's email if not already known; 'tier' gentle, firm or final. Always confirmed first."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"client":{"type":"string","minLength":1},"to":{"type":"string","format":"email","pattern":"^(?:[A-Za-z0-9_'+\\-]+\\.)*[A-Za-z0-9_'+\\-]*[A-Za-z0-9_+-]@(?:[A-Za-z0-9][A-Za-z0-9\\-]*\\.)+[A-Za-z]{2,}$"},"tier":{"type":"string","enum":["gentle","firm","final"]},"subject":{"type":"string"},"body":{"type":"string"}},"required":["client"]}"#)
        // Everything the echo shows is settled here, so the yes is to exactly this email.
        .needs(|args, ctx| async move {
            let (filled, ask) = send_settle(&args, &ctx).await?;
            settled_put(&ctx.user, &args, filled);
            Ok(ask)
        })
        .fill(|need, answer, _args, _ctx| {
            if need == "to" {
                let m = js_re!(r"[^\s<>]+@[^\s<>]+\.[a-z]{2,}", "i").exec(answer)?;
                return Some(obj! { "to" => m.full() });
            }
            if need == "client" {
                return if js_len(answer) < 80 { Some(obj! { "client" => answer }) } else { None };
            }
            None
        })
        .echo(|args, ctx| {
            let a = settled_get(&ctx.user, args).unwrap_or_else(|| args.as_object().cloned().unwrap_or_default());
            let s = |k: &str| a.get(k).and_then(Value::as_str).unwrap_or("undefined").to_string();
            format!("This emails {} from lifeline, with replies going to you:\n\nSubject: {}\n\n{}", s("to"), s("subject"), s("body"))
        })
        .run(|args, ctx| async move {
            let a = match settled_get(&ctx.user, &args) {
                Some(a) => a,
                None => send_settle(&args, &ctx).await?.0,
            };
            let s = |k: &str| a.get(k).and_then(Value::as_str).map(str::to_string);
            let me = verified_email(&ctx.db, &ctx.user).await?.filter(|s| !s.is_empty());
            let Some(me) = me.filter(|_| can_email()) else {
                return Ok(ActionResult::reply("Nothing was sent: email isn't set up for you yet. The draft from \"chase\" is yours to send."));
            };
            let to = s("to").unwrap_or_else(|| "undefined".into());
            let ok = send_email(&to, &s("subject").unwrap_or_else(|| "undefined".into()), &s("body").unwrap_or_else(|| "undefined".into()), EmailOpts { reply_to: Some(me.clone()), ..Default::default() }).await;
            if !ok {
                return Ok(ActionResult::reply("The email didn't go out. Nothing was sent; try again in a minute?"));
            }
            let tier = s("tier").unwrap_or_else(|| "gentle".into());
            let n = TIERS.iter().position(|t| *t == tier).map(|i| i as i64).unwrap_or(-1) + 1;
            ctx.db.query("UPDATE money_invoices SET chased=$3, email=COALESCE(email,$4) WHERE user_id=$1 AND client=$2 AND paid_at IS NULL", params![ctx.user.id, s("client"), n, s("to")]).await?;
            Ok(ActionResult::reply(format!("Sent to {to}. Replies come to {me}.")))
        })
}

/* ================= savings circles ================= */

const CIRCLE_WORDS: &str = "savings circle|savings club|savings group|ajo|esusu|tontine|chama|tanda|susu|hui|rosca|stokvel|committee|pardner|paluwagan|arisan|njangi|cundina";

struct Rounds { round: i64, start: String, next: String }
fn rounds_of(c: &Circle, today_iso: &str) -> Rounds {
    let mut start = js_slice(&c.start_on, 0, Some(10));
    let mut round = 1;
    loop {
        let next = add_period(&start, &c.period, None);
        if next.as_str() > today_iso {
            return Rounds { round, start, next };
        }
        start = next.clone();
        round += 1;
        if round > 500 {
            return Rounds { round, start, next };
        }
    }
}
async fn paid_in(db: &Db, c: &Circle, round: i64) -> Result<Vec<String>> {
    let rows = db.query("SELECT member FROM money_circle_pay WHERE circle_id=$1 AND round=$2 ORDER BY id", params![c.id, round]).await?;
    Ok(rows.iter().map(|r| r.string("member")).collect())
}
async fn pick_circle(ctx: &Ctx, name: Option<&str>) -> Result<Option<Circle>> {
    let all = circles(&ctx.db, &ctx.user).await?;
    if all.is_empty() {
        return Ok(None);
    }
    let hit = name.filter(|n| !n.is_empty()).and_then(|n| by_name(&all, |c| &c.name, n)).cloned();
    Ok(hit.or_else(|| all.first().cloned()))
}
const NO_CIRCLE: &str = "You don't have a savings circle with me yet. Say \"start a savings circle: 6 people, 100 monthly, payout order Ana, Ben, Chi, Dayo, Efe, Femi\".";
fn split_names(s: &str) -> Vec<String> {
    js_re!(r"\s*(?:,|\band\b|&|\bthen\b)\s*", "i").split(s).iter().map(|x| clean(x)).filter(|x| !x.is_empty()).map(|x| cap(&x)).collect()
}

fn savings_start() -> Action {
    Action::new("savings.start", 1, r#"Start a savings circle ledger (ajo, esusu, tontine, chama, tanda, susu, hui, ROSCA): 'members' in payout order, 'amount' each person puts in per round, 'period' weekly, fortnightly or monthly, optional 'start' date and 'name'. A ledger only: it never holds or moves money."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"members":{"maxItems":60,"type":"array","items":{"type":"string"}},"amount":{"type":"number","exclusiveMinimum":0},"currency":{"type":"string","maxLength":8},"period":{"type":"string","enum":["weekly","fortnightly","monthly"]},"size":{"type":"integer","exclusiveMinimum":0,"maximum":9007199254740991},"name":{"type":"string","maxLength":40},"start":{"type":"string"}},"required":["members"]}"#)
        .needs(|args, _ctx| async move {
            if args["members"].as_array().map_or(0, Vec::len) < 2 {
                return Ok(Some(Ask::new("members", "Who's in it, in payout order? Like \"Ana, Ben, Chi\".")));
            }
            if !truthy(&args["amount"]) {
                return Ok(Some(Ask::new("amount", "How much does each person put in per round?")));
            }
            Ok(None)
        })
        .fill(|need, answer, _args, _ctx| {
            if need == "members" {
                let m = split_names(answer);
                return if m.len() >= 2 { Some(obj! { "members" => m }) } else { None };
            }
            if need == "amount" {
                static AMT_RE: LazyLock<&'static crate::js::JsRegex> = LazyLock::new(|| dyn_re(amt_source().to_string(), "iu"));
                let m = AMT_RE.exec(answer)?;
                return Some(amt(m.str(1)).into_map());
            }
            None
        })
        .run(|args, ctx| async move {
            let cur = norm_cur(arg_s(&args, "currency"), &ctx.user);
            let period = arg_s(&args, "period").unwrap_or("monthly").to_string();
            let start = arg_s(&args, "start").filter(|s| !s.is_empty()).and_then(|s| parse_day(s, &ctx.user, ctx.now)).unwrap_or_else(|| today_of(&ctx.user, ctx.now));
            let name = arg_s(&args, "name").filter(|s| !s.is_empty()).map(clean).unwrap_or_else(|| "savings circle".into());
            let members: Vec<String> = args["members"].as_array().map(|a| a.iter().map(|m| cap(&clean(m.as_str().unwrap_or("")))).collect()).unwrap_or_default();
            let each = arg_f(&args, "amount").unwrap_or(0.0);
            let r = ctx.db.one("INSERT INTO money_circles (user_id, name, members, amount, currency, period, start_on) VALUES ($1,$2,$3,$4,$5,$6,$7) RETURNING id", params![ctx.user.id, name.as_str(), P::json(&members), each, cur.as_str(), period.as_str(), start.as_str()]).await?;
            ensure_daily(&ctx.db, &ctx.user).await?;
            let n = members.len();
            let pot = fmt(each * n as f64, &cur);
            let second = add_period(&start, &period, None);
            let size = match arg_f(&args, "size") {
                Some(s) if s != 0.0 && s != n as f64 => format!(" You said {} people and named {n}, so I've gone with the {n} names.", js_num_str(s)),
                _ => String::new(),
            };
            Ok(ActionResult::reply(format!(
                "Your {name} is set: {n} people, {} {period}, so each payout is {pot}. {} collects first, {}; {} next, {}.{size}\n\nSay \"Ben paid this round\" as people pay, and \"whose turn is it\" any time. I only keep the ledger; I never hold or move the money.",
                fmt(each, &cur),
                nth(&members, 0),
                say_date(&start, &ctx.user, ctx.now),
                nth(&members, 1),
                say_date(&second, &ctx.user, ctx.now)
            ))
            .with_undo(json!({ "id": returned_id(r)? })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("UPDATE money_circles SET active=false WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Savings circle taken off.".to_string())
        })
}

async fn savings_paid_run(args: Value, ctx: Ctx) -> Result<ActionResult> {
    let Some(c) = pick_circle(&ctx, arg_s(&args, "circle")).await? else { return Ok(ActionResult::reply(NO_CIRCLE)) };
    let ms = c.members.clone();
    let today = today_of(&ctx.user, ctx.now);
    let round = arg_f(&args, "round").map(|r| r as i64).unwrap_or_else(|| rounds_of(&c, &today).round);
    if round > ms.len() as i64 {
        return Ok(ActionResult::reply(format!("Every round of the {} is done: all {} people have had their payout.", c.name, ms.len())));
    }
    let me = first_name(&ctx.user);
    let mut found: Vec<String> = Vec::new();
    let mut unknown: Vec<String> = Vec::new();
    for raw in args["members"].as_array().cloned().unwrap_or_default() {
        let raw = raw.as_str().unwrap_or("").to_string();
        let typed = if js_re!(r"^(?:me|i|myself)$", "i").test(js_trim(&raw)) && !me.is_empty() { me.clone() } else { raw.clone() };
        match by_name(&ms, |m| m.as_str(), &typed) {
            Some(hit) => found.push(hit.clone()),
            None => unknown.push(cap(&clean(&raw))),
        }
    }
    if found.is_empty() {
        return Ok(ActionResult::reply(format!(
            "{} {} in the {}. It's {}.",
            list_words(&unknown),
            if unknown.len() == 1 { "isn't" } else { "aren't" },
            c.name,
            list_words(&ms)
        )));
    }
    let mut pays: Vec<i64> = Vec::new();
    for m in &found {
        let r = ctx.db.one("INSERT INTO money_circle_pay (circle_id, round, member) VALUES ($1,$2,$3) ON CONFLICT DO NOTHING RETURNING id", params![c.id, round, m.as_str()]).await?;
        if let Some(r) = r {
            pays.push(r.int("id"));
        }
    }
    let paid = paid_in(&ctx.db, &c, round).await?;
    let still: Vec<String> = ms.iter().filter(|m| !paid.contains(m)).cloned().collect();
    let who = nth(&ms, (round - 1).max(0) as usize);
    let head = format!("{} marked paid for round {round}.", list_words(&found));
    let tail = if !still.is_empty() {
        format!(" {} of {} in; still to come: {}.", paid.len(), ms.len(), list_words(&still))
    } else {
        format!(" Everyone's in for round {round}, so {who} collects {}.", fmt(js_number(&c.amount) * ms.len() as f64, &c.currency))
    };
    let extra = if unknown.is_empty() { String::new() } else { format!(" I couldn't find {} in it.", list_words(&unknown)) };
    Ok(ActionResult::reply(format!("{head}{tail}{extra}")).with_undo(json!({ "pays": pays })))
}
async fn savings_paid_undo(p: Value, ctx: Ctx) -> Result<String> {
    for id in p["pays"].as_array().cloned().unwrap_or_default() {
        ctx.db.query("DELETE FROM money_circle_pay WHERE id=$1 AND circle_id IN (SELECT id FROM money_circles WHERE user_id=$2)", params![&id, ctx.user.id]).await?;
    }
    Ok("Taken back.".to_string())
}

fn savings_paid() -> Action {
    Action::new("savings.paid", 1, r#"Mark members of the person's savings circle as paid for the current round (or 'round'). 'members' are names; 'me' means the person themselves."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"members":{"minItems":1,"type":"array","items":{"type":"string","minLength":1}},"round":{"type":"integer","exclusiveMinimum":0,"maximum":9007199254740991},"circle":{"type":"string"}},"required":["members"]}"#)
        .run(savings_paid_run)
        .undo(savings_paid_undo)
}

fn savings_turn() -> Action {
    Action::new("savings.turn", 1, r#"Whose turn it is in the person's savings circle: this round's collector, who has paid, who hasn't, and who's next."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"circle":{"type":"string"}}}"#)
        .run(|args, ctx| async move {
            let Some(c) = pick_circle(&ctx, arg_s(&args, "circle")).await? else { return Ok(ActionResult::reply(NO_CIRCLE)) };
            let ms = &c.members;
            let Rounds { round, start, next } = rounds_of(&c, &today_of(&ctx.user, ctx.now));
            if round > ms.len() as i64 {
                return Ok(ActionResult::reply(format!("The {} has finished: all {} people have collected. Start a new one whenever you're ready.", c.name, ms.len())));
            }
            let paid = paid_in(&ctx.db, &c, round).await?;
            let still: Vec<String> = ms.iter().filter(|m| !paid.contains(m)).cloned().collect();
            let pot = fmt(js_number(&c.amount) * ms.len() as f64, &c.currency);
            let mut lines = vec![format!("Round {round} of {}: {} collects {pot}. It started {}.", ms.len(), nth(ms, (round - 1) as usize), say_date(&start, &ctx.user, ctx.now))];
            lines.push(if !paid.is_empty() { format!("Paid so far: {}.", list_words(&paid)) } else { "Nobody's marked paid yet.".to_string() });
            if !still.is_empty() && !paid.is_empty() {
                lines.push(format!("Still to mark: {}.", list_words(&still)));
            }
            if round < ms.len() as i64 {
                lines.push(format!("Next up: {}, {}.", nth(ms, round as usize), say_date(&next, &ctx.user, ctx.now)));
            }
            Ok(ActionResult::reply(lines.join(" ")))
        })
}

fn savings_status() -> Action {
    Action::new("savings.status", 1, r#"The whole savings circle at a glance: every round, who collects when, and how this round's contributions stand."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"circle":{"type":"string"}}}"#)
        .run(|args, ctx| async move {
            let Some(c) = pick_circle(&ctx, arg_s(&args, "circle")).await? else { return Ok(ActionResult::reply(NO_CIRCLE)) };
            let ms = &c.members;
            let today = today_of(&ctx.user, ctx.now);
            let round = rounds_of(&c, &today).round;
            let mut d = js_slice(&c.start_on, 0, Some(10));
            let mut lines: Vec<String> = Vec::new();
            for (i, m) in ms.iter().enumerate() {
                let i = i as i64;
                let state = if i + 1 < round {
                    "done".to_string()
                } else if i + 1 == round {
                    format!("now, {} of {} paid", paid_in(&ctx.db, &c, round).await?.len(), ms.len())
                } else {
                    String::new()
                };
                lines.push(format!("- Round {}, {m}, {}{}", i + 1, say_date(&d, &ctx.user, ctx.now), if state.is_empty() { String::new() } else { format!(": {state}") }));
                d = add_period(&d, &c.period, None);
            }
            let head = format!(
                "Your {}: {} each, {}, payout {}.",
                c.name,
                fmt_s(&c.amount, &c.currency),
                c.period,
                fmt(js_number(&c.amount) * ms.len() as f64, &c.currency)
            );
            let mut out = vec![head];
            out.extend(lines);
            Ok(ActionResult::reply(out.join("\n")))
        })
}

/* ---------------- words → actions ---------------- */

const DUE: &str = "(?:,?\\s+(?:by|due|before|until)\\s+(.+?))?";
const FOR: &str = "(?:\\s+for\\s+(.+?))?";
const PRON: &str = "(?!(?:me|us|myself|him|her|them|everyone|everybody|all)\\b)";
fn iou_args(who: &str, a: &str, direction: &str, note: Option<&str>, due: Option<&str>) -> Map<String, Value> {
    let mut m = obj! { "who" => who };
    spread_amt(&mut m, amt(a));
    m.insert("direction".into(), json!(direction));
    if let Some(n) = note.filter(|s| !s.is_empty()) {
        m.insert("note".into(), json!(n));
    }
    if let Some(d) = due.filter(|s| !s.is_empty()) {
        m.insert("due".into(), json!(d));
    }
    m
}

/// "6 people, 100 monthly, payout order Ana, Ben, Chi": the parts of a savings circle from one sentence.
fn circle_args(word: &str, name: Option<&str>, rest: &str) -> Map<String, Value> {
    static MONEY1: LazyLock<&'static crate::js::JsRegex> =
        LazyLock::new(|| dyn_re(format!("{}\\s*(?:a\\s+|per\\s+|each\\s+|every\\s+)?{PERIOD}", amt_source()), "iu"));
    static MONEY2: LazyLock<&'static crate::js::JsRegex> = LazyLock::new(|| dyn_re(format!("{}\\s+(?:each|per person)", amt_source()), "iu"));
    let size = js_re!(r"(\d{1,2})\s+(?:people|members|persons|of us|friends)", "i").exec(rest).and_then(|m| m.s(1));
    let money = MONEY1.exec(rest).or_else(|| MONEY2.exec(rest));
    let order = js_re!(r"(?:payout order|in (?:this )?order|order|members|with|people are)[:\s]+(.+)$", "i").exec(rest).and_then(|m| m.s(1));
    let a = money.as_ref().map(|m| amt(m.str(1)));
    let p = money.as_ref().and_then(|m| m.get(2).filter(|s| !s.is_empty())).and_then(|w| period_of(Some(w)));
    let mut out = obj! { "members" => order.map(|o| split_names(&o)).unwrap_or_default() };
    if let Some(a) = &a {
        if a.amount != 0.0 && !a.amount.is_nan() {
            out.insert("amount".into(), num(a.amount));
        }
        if let Some(c) = a.currency.as_deref().filter(|c| !c.is_empty()) {
            out.insert("currency".into(), json!(c));
        }
    }
    if let Some(p) = p.filter(|p| *p != "yearly") {
        out.insert("period".into(), json!(p));
    }
    if let Some(s) = size {
        out.insert("size".into(), num(js_number(&s)));
    }
    let name = match name {
        Some(n) => Some(n.to_string()),
        None => {
            if js_re!(r"^savings", "i").test(word) {
                None
            } else {
                Some(word.to_lowercase())
            }
        }
    };
    if let Some(n) = name {
        out.insert("name".into(), json!(n));
    }
    out
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    // One TypeScript addSchema call with four statements; applied statement by statement either way.
    add_schema("CREATE TABLE IF NOT EXISTS money_ious (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), who TEXT NOT NULL, direction TEXT NOT NULL, amount NUMERIC NOT NULL, paid NUMERIC NOT NULL DEFAULT 0, currency TEXT NOT NULL, note TEXT, due DATE, settled_at TIMESTAMPTZ, created_at TIMESTAMPTZ DEFAULT now())");
    add_schema("CREATE TABLE IF NOT EXISTS money_invoices (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), client TEXT NOT NULL, amount NUMERIC NOT NULL, currency TEXT NOT NULL, due_on DATE, email TEXT, paid_at TIMESTAMPTZ, chased INT NOT NULL DEFAULT 0, created_at TIMESTAMPTZ DEFAULT now())");
    add_schema("CREATE TABLE IF NOT EXISTS money_circles (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), name TEXT NOT NULL, members JSONB NOT NULL, amount NUMERIC NOT NULL, currency TEXT NOT NULL, period TEXT NOT NULL, start_on DATE NOT NULL, active BOOLEAN NOT NULL DEFAULT true, created_at TIMESTAMPTZ DEFAULT now())");
    add_schema("CREATE TABLE IF NOT EXISTS money_circle_pay (id SERIAL PRIMARY KEY, circle_id INT NOT NULL REFERENCES money_circles(id), round INT NOT NULL, member TEXT NOT NULL, at TIMESTAMPTZ DEFAULT now(), UNIQUE (circle_id, round, member))");

    add_money_button("iou", |ctx, parts| async move {
        let id = parts.first().map(|s| js_number(s)).unwrap_or(f64::NAN);
        let r = ctx.db.one("SELECT who FROM money_ious WHERE id=$1 AND user_id=$2", params![id, ctx.user.id]).await?;
        let Some(r) = r else { return Ok(ButtonReply::text("That one's been settled or taken off.")) };
        run_from_button(&ctx, "iou.remind", Value::Object(obj! { "who" => r.string("who"), "tone" => parts.get(1).cloned() })).await
    });

    add_money_button("inv", |ctx, parts| async move {
        let what = parts.first().cloned();
        let id = parts.get(1).map(|s| js_number(s)).unwrap_or(f64::NAN);
        let r = ctx.db.one("SELECT client FROM money_invoices WHERE id=$1 AND user_id=$2 AND paid_at IS NULL", params![id, ctx.user.id]).await?;
        let Some(r) = r else { return Ok(ButtonReply::text("That invoice is paid or gone, so there's nothing to chase.")) };
        if what.as_deref() == Some("send") {
            run_from_button(&ctx, "invoice.send", Value::Object(obj! { "client" => r.string("client"), "tier" => parts.get(2).cloned() })).await
        } else {
            run_from_button(&ctx, "invoice.chase", Value::Object(obj! { "client" => r.string("client") })).await
        }
    });

    crate::policy::registry::register(vec![
        iou_add(), iou_list(), iou_settle(), iou_remind(), inv_add(), inv_paid(), inv_list(), inv_chase(), inv_send(), savings_start(), savings_paid(),
        savings_turn(), savings_status(),
    ]);

    let amt_s = amt_source();
    add_rules(vec![
        rule(re("(?:who owes me(?: money)?|(?:my |show my |list my )?ious|money owed to me|who still owes me)\\??"), |_| Some(Intent::bare("iou.list"))),
        rule(re("(?:who do i owe(?: money)?|what do i owe|how much do i owe)\\??"), |_| Some(Intent::new("iou.list", obj! { "direction" => "i_owe" }))),
        // savings circle payments before generic "X paid"
        rule(re("(?:mark\\s+)?(.+?)\\s+(?:as\\s+)?(?:has\\s+|have\\s+)?paid\\s+(?:in\\s+)?(?:for\\s+)?(?:this round|this turn|their share|(?:the |this )?(?:ajo|esusu|tontine|chama|tanda|susu|hui|savings circle)|round (\\d+))"), |m| {
            Some(Intent::new("savings.paid", obj! { "members" => split_names(m.str(1)), "round" => m.get(2).filter(|s| !s.is_empty()).map(|r| num(js_number(r))) }))
        }),
        rule(re(&format!("{NAME}\\s+(?:has\\s+|have\\s+)?(?:paid me back|paid back|settled up|squared up|paid me)(?:\\s+{amt_s})?")), |m| {
            let mut a = obj! { "who" => m.s(1), "direction" => "they_owe" };
            if let Some(x) = m.get(2).filter(|s| !s.is_empty()) {
                spread_amt(&mut a, amt(x));
            }
            Some(Intent::new("iou.settle", a))
        }),
        rule(re(&format!("i(?:'ve| have)?\\s+(?:paid|repaid)\\s+{NAME}\\s+back(?:\\s+{amt_s})?|i(?:'ve| have)?\\s+paid back\\s+{NAME}(?:\\s+{amt_s})?|i(?:'ve| have)?\\s+settled up with\\s+{NAME}")), |m| {
            let mut a = obj! { "who" => m.s(1).or(m.s(3)).or(m.s(5)), "direction" => "i_owe" };
            if let Some(x) = m.get(2).or(m.get(4)).filter(|s| !s.is_empty()) {
                spread_amt(&mut a, amt(x));
            }
            Some(Intent::new("iou.settle", a))
        }),
        rule(re(&format!("{NAME}\\s+owes\\s+me\\s+{amt_s}{FOR}{DUE}")), |m| Some(Intent::new("iou.add", iou_args(m.str(1), m.str(2), "they_owe", m.get(3), m.get(4))))),
        rule(re(&format!("i\\s+owe\\s+{NAME}\\s+{amt_s}{FOR}{DUE}")), |m| Some(Intent::new("iou.add", iou_args(m.str(1), m.str(2), "i_owe", m.get(3), m.get(4))))),
        rule(re(&format!("(?:i\\s+)?lent\\s+{NAME}\\s+{amt_s}{FOR}{DUE}")), |m| Some(Intent::new("iou.add", iou_args(m.str(1), m.str(2), "they_owe", m.get(3), m.get(4))))),
        rule(re(&format!("(?:i\\s+)?borrowed\\s+{amt_s}\\s+from\\s+{NAME}{FOR}{DUE}")), |m| Some(Intent::new("iou.add", iou_args(m.str(2), m.str(1), "i_owe", m.get(3), m.get(4))))),
        rule(re(&format!("(?:draft|write)\\s+(?:me\\s+)?(?:a\\s+)?(friendly|normal|plain|direct)\\s+(?:reminder|nudge|message)\\s+(?:to|for)\\s+{NAME}")), |m| {
            let t = m.str(1).to_lowercase();
            Some(Intent::new("iou.remind", obj! { "who" => m.s(2), "tone" => if t == "plain" { "normal".to_string() } else { t } }))
        }),
        rule(re(&format!("(?:remind|nudge)\\s+{PRON}{NAME}(?:\\s+(?:about|of)\\s+(?:the\\s+|my\\s+|their\\s+|his\\s+|her\\s+)?(?:money|debt|loan|iou|cash|\\d.*))?")), |m| {
            Some(Intent::new("iou.remind", obj! { "who" => m.s(1) }))
        }),

        // invoices
        rule(re(&format!("(?:i\\s+)?(?:invoiced?|sent (?:an |the )?invoice(?: for| of)?|issued (?:an |the )?invoice(?: for| of)?)\\s+(?:for\\s+)?{amt_s}\\s+(?:to|for)\\s+(.+?)(?:\\s+\\(?([^\\s()]+@[^\\s()]+)\\)?)?(?:,?\\s+due\\s+(?:on\\s+|by\\s+)?(.+))?")), |m| {
            let mut a = obj! { "client" => m.s(2) };
            spread_amt(&mut a, amt(m.str(1)));
            if let Some(e) = m.get(3).filter(|s| !s.is_empty()) {
                a.insert("email".into(), json!(e));
            }
            if let Some(d) = m.get(4).filter(|s| !s.is_empty()) {
                a.insert("due".into(), json!(d));
            }
            Some(Intent::new("invoice.add", a))
        }),
        rule(re("(?:my |open |unpaid |show my |list my )?invoices|who hasn'?t paid (?:me|my invoices?)\\??|(?:any )?overdue invoices\\??"), |_| Some(Intent::bare("invoice.list"))),
        rule(re("chase\\s+(?:up\\s+)?(?:the\\s+)?(.+?)(?:'s)?(?:\\s+invoice)?(?:\\s+(gently|firmly|one last time))?"), |m| {
            let tier = m.get(2).filter(|s| !s.is_empty()).map(|t| if js_re!(r"gent", "i").test(t) { "gentle" } else if js_re!(r"firm", "i").test(t) { "firm" } else { "final" });
            Some(Intent::new("invoice.chase", obj! { "client" => m.s(1), "tier" => tier }))
        }),
        rule(re("(?:draft|write)\\s+(?:a\\s+)?(gentle|polite|firm|final)\\s+(?:invoice\\s+)?(?:reminder|chaser|email)\\s+(?:to|for)\\s+(.+)"), |m| {
            let t = m.str(1);
            let tier = if js_re!(r"firm", "i").test(t) { "firm" } else if js_re!(r"final", "i").test(t) { "final" } else { "gentle" };
            Some(Intent::new("invoice.chase", obj! { "client" => m.s(2), "tier" => tier }))
        }),
        rule(re("send\\s+(?:it|that|the (?:reminder|chaser|email))\\s+to\\s+(.+?)(?:\\s+at\\s+([^\\s]+@[^\\s]+))?"), |m| {
            Some(Intent::new("invoice.send", obj! { "client" => m.s(1), "to" => m.get(2).filter(|s| !s.is_empty()) }))
        }),
        rule(re(&format!("(?!(?:i|we|just|already|you|they|what|which|who|how|when|where|did|have|has|rent|mortgage|my|the rent|bills?|service charge)\\b){NAME}\\s+(?:has\\s+|have\\s+|finally\\s+)?paid(?:\\s+(?:the|their|my|our|his|her)\\s+invoices?|\\s+up)?")), |m| {
            Some(Intent::new("invoice.paid", obj! { "client" => m.s(1) }))
        }),

        // savings circles
        rule(re(&format!("(?:start|set up|create|new)\\s+(?:a\\s+|an\\s+|our\\s+|my\\s+)?({CIRCLE_WORDS})(?:\\s+called\\s+([^:,]+?))?\\s*[:,-]?\\s+(.+)")), |m| {
            Some(Intent::new("savings.start", circle_args(m.str(1), m.get(2), m.str(3))))
        }),
        rule(re("(?:whose|who'?s)\\s+turn\\s+(?:is\\s+it|it\\s+is)(?:\\s+(?:in|for)\\s+(?:the\\s+|our\\s+|my\\s+)?(.+?))?\\??|who(?:'s| is)\\s+(?:collecting|getting the (?:pot|payout))(?:\\s+in\\s+(?:the\\s+|our\\s+|my\\s+)?(.+?))?\\??"), |m| {
            let c = m.get(1).or(m.get(2)).filter(|s| !s.is_empty());
            Some(Intent::new("savings.turn", match c { Some(c) => obj! { "circle" => c }, None => obj! {} }))
        }),
        rule(re(&format!("(?:my |our |the )?({CIRCLE_WORDS})(?:\\s+(?:status|ledger|so far))?|how(?:'s| is) (?:the |our |my )?({CIRCLE_WORDS})(?: going)?\\??")), |_| Some(Intent::bare("savings.status"))),
    ]);

    add_examples("iou.add", &["Ana owes me 40 for dinner", "I owe Tunde 15000", "Kwame owes me ₵200 for the tickets by Friday", "lent Priya 50 euros", "borrowed 2000 from Sipho"]);
    add_examples("iou.list", &["who owes me", "who do I owe", "my IOUs"]);
    add_examples("iou.settle", &["Ana paid me back", "Ana paid me back 20", "I paid Tunde back"]);
    add_examples("iou.remind", &["remind Ana", "nudge Kwame about the money", "draft a direct reminder to Ana"]);
    add_examples("invoice.add", &["invoice 1500 to Acme due 30 Nov", "invoiced $800 to Studio Lima due next Friday", "sent an invoice for 2000 to Ndlovu Co (ap@ndlovu.co.za) due 15 December"]);
    add_examples("invoice.list", &["my invoices", "who hasn't paid me?"]);
    add_examples("invoice.chase", &["chase Acme", "chase the Acme invoice", "draft a firm reminder for Acme"]);
    add_examples("invoice.send", &["send it to Acme", "send the reminder to Acme at ap@acme.com"]);
    add_examples("invoice.paid", &["Acme paid", "Studio Lima paid the invoice"]);
    add_examples("savings.start", &["start a savings circle: 6 people, 100 monthly, payout order Ana, Ben, Chi, Dayo, Efe, Femi", "start an ajo: 20000 monthly, order Bola, Chidi, Funke", "start a chama called Wamama: 1000 weekly with Achieng, Wanjiru, Njeri"]);
    add_examples("savings.paid", &["Ben paid this round", "Chi and Dayo paid this round", "mark Efe paid for round 2"]);
    add_examples("savings.turn", &["whose turn is it", "who's collecting?"]);
    add_examples("savings.status", &["savings circle status", "how's the ajo going?", "my tontine"]);

    add_cues("iou", &["owes me", "owe", "lent", "borrowed", "pay me back", "paid me back", "who owes", "iou", "nudge"]);
    add_cues("invoice", &["invoice", "invoiced", "client", "chase", "overdue", "freelance", "paid the invoice", "payment reminder"]);
    add_cues("savings", &["savings circle", "ajo", "esusu", "tontine", "chama", "tanda", "susu", "hui", "rosca", "stokvel", "contribution", "payout", "whose turn", "this round"]);

    add_capability(
        card(
            "ious",
            "Money people owe you",
            &["owes me", "owe", "lent", "borrowed", "pay me back", "iou", "who owes"],
            "I keep track of who owes you and who you owe, in any currency, and draft a friendly, plain or direct reminder you send yourself.",
            &["Ana owes me 40 for dinner", "I owe Tunde 15000", "who owes me", "remind Ana", "Ana paid me back"],
            "Add a date (\"by Friday\") and your morning brief mentions it gently once it's due. I never message anyone for you.",
            None,
        ),
        "Money",
    );
    add_capability(
        card(
            "invoices",
            "Invoices and getting paid",
            &["invoice", "client", "freelance", "chase", "overdue", "get paid", "unpaid"],
            "For freelancers: I keep your invoices, tell you when one runs late, and draft a polite reminder that gets firmer with time (gentle, firm, final).",
            &["invoice 1500 to Acme due 30 Nov", "my invoices", "chase Acme", "Acme paid"],
            "You send the reminder yourself, or say \"send it to Acme\" and I email it from lifeline after your yes, with replies going to your own inbox once your email is confirmed.",
            None,
        ),
        "Money",
    );
    add_capability(
        card(
            "savings_circles",
            "Savings circles",
            &["savings circle", "ajo", "esusu", "tontine", "chama", "tanda", "susu", "hui", "rosca", "stokvel", "whose turn"],
            "A ledger for your ajo, esusu, tontine, chama, tanda, susu or hui: who's in, the payout order, who has paid this round and whose turn it is.",
            &["start a savings circle: 6 people, 100 monthly, payout order Ana, Ben, Chi, Dayo, Efe, Femi", "Ben paid this round", "whose turn is it", "savings circle status"],
            "If someone hasn't been marked paid a couple of days into a round, I tell you privately, once.",
            Some("It's a ledger only. I never hold, collect or move the money."),
        ),
        "Money",
    );

    /* ---------------- brief and pings ---------------- */

    add_brief("money", |db, user, today, now| async move {
        let mut out: Vec<BriefItem> = Vec::new();
        let ious: Vec<Iou> = db
            .query("SELECT id, who, direction, amount::text, paid::text, currency, note, due::text FROM money_ious WHERE user_id=$1 AND settled_at IS NULL AND due IS NOT NULL AND due <= $2::date AND due >= $2::date - 7 ORDER BY due", params![user.id, today.as_str()])
            .await?
            .iter()
            .map(Iou::from_row)
            .collect();
        let they: Vec<&Iou> = ious.iter().filter(|r| r.direction == "they_owe").collect();
        let me: Vec<&Iou> = ious.iter().filter(|r| r.direction == "i_owe").collect();
        let uniq = |rs: &[&Iou]| {
            let mut v: Vec<String> = Vec::new();
            for r in rs {
                if !v.contains(&r.who) {
                    v.push(r.who.clone());
                }
            }
            v
        };
        if they.len() == 1 {
            let t = they[0];
            out.push(BriefItem {
                p: 30.0,
                text: format!(
                    "{}'s {}{} was due back {}. \"remind {}\" drafts a friendly nudge.",
                    t.who,
                    fmt(left(t), &t.currency),
                    t.note.as_deref().filter(|n| !n.is_empty()).map(|n| format!(" for {n}")).unwrap_or_default(),
                    say_date(&date_iso(t.due.as_deref()).unwrap_or_default(), &user, now),
                    t.who
                ),
            });
        } else if they.len() > 1 {
            out.push(BriefItem { p: 30.0, text: format!("{} have money due back to you. \"who owes me\" shows it all.", list_words(&uniq(&they))) });
        }
        if let Some(first) = me.first() {
            out.push(BriefItem {
                p: 31.0,
                text: format!("You'd planned to pay {} back by {}.", list_words(&uniq(&me)), say_date(&date_iso(first.due.as_deref()).unwrap_or_default(), &user, now)),
            });
        }
        let invs = open_invoices(&db, &user).await?;
        let late: Vec<&Invoice> = invs.iter().filter(|i| i.due_on.as_deref().is_some_and(|d| !d.is_empty() && d <= today.as_str())).collect();
        if let Some(i) = late.first() {
            let d = -days_until(i.due_on.as_deref().unwrap_or(""), &user, now);
            out.push(BriefItem {
                p: 32.0,
                text: format!(
                    "{}'s {} invoice {}{}. \"chase {}\" drafts a reminder.",
                    i.client,
                    fmt_s(&i.amount, &i.currency),
                    if d == 0 { "is due today".to_string() } else { format!("is {} overdue", plural(d, "day")) },
                    if late.len() > 1 { format!(", and {}", plural(late.len() as i64 - 1, "more")) } else { String::new() },
                    i.client
                ),
            });
        }
        for c in circles(&db, &user).await? {
            let ms = &c.members;
            let Rounds { round, start, .. } = rounds_of(&c, &today);
            if round > ms.len() as i64 || days_until(&start, &user, now) < -7 {
                continue;
            }
            let paid = paid_in(&db, &c, round).await?;
            if paid.len() < ms.len() {
                out.push(BriefItem {
                    p: 40.0,
                    text: format!("{} round {round} ({} collects): {} of {} marked paid.", cap(&c.name), nth(ms, (round - 1) as usize), paid.len(), ms.len()),
                });
                break;
            }
        }
        Ok(out)
    });

    add_pinger("invoices", |db, user, today, now| async move {
        let mut out: Vec<PingItem> = Vec::new();
        for i in open_invoices(&db, &user).await? {
            let Some(due_on) = i.due_on.as_deref().filter(|d| !d.is_empty() && *d < today.as_str()) else { continue };
            let d = -days_until(due_on, &user, now);
            let step = if d >= 21 { 21 } else if d >= 7 { 7 } else { 1 };
            let weeks = || js_num_str(js_round(d as f64 / 7.0));
            let when = if step == 21 {
                format!("is {} weeks overdue", weeks())
            } else if step == 7 {
                format!("is {} overdue", if d >= 14 { format!("{} weeks", weeks()) } else { plural(d, "day") })
            } else if d == 1 {
                "was due yesterday".to_string()
            } else {
                format!("is {} overdue", plural(d, "day"))
            };
            out.push(PingItem {
                key: format!("inv:{}:{step}", i.id),
                text: format!("{}'s invoice for {} {when}.", i.client, fmt_s(&i.amount, &i.currency)),
                button: Some(Button::new(js_slice(&format!("Draft a reminder for {}", i.client), 0, Some(40)), format!("mn:inv:chase:{}", i.id))),
            });
        }
        out.truncate(2);
        Ok(out)
    });

    add_pinger("circle", |db, user, today, now| async move {
        let mut out: Vec<PingItem> = Vec::new();
        for c in circles(&db, &user).await? {
            let ms = &c.members;
            let Rounds { round, start, .. } = rounds_of(&c, &today);
            if round > ms.len() as i64 || days_until(&start, &user, now) > -2 {
                continue;
            }
            let paid = paid_in(&db, &c, round).await?;
            let still: Vec<String> = ms.iter().filter(|m| !paid.contains(m)).cloned().collect();
            if still.is_empty() {
                continue;
            }
            let names = if still.len() > 4 { format!("{} and {} more", still[..4].join(", "), still.len() - 4) } else { list_words(&still) };
            out.push(PingItem {
                key: format!("circ:{}:{round}", c.id),
                text: format!(
                    "{} round {round}: {names} {} been marked paid yet. Say \"{} paid this round\" when they do.",
                    cap(&c.name),
                    if still.len() == 1 { "hasn't" } else { "haven't" },
                    still[0]
                ),
                button: None,
            });
        }
        Ok(out)
    });
}
