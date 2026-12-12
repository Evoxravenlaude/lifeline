//! Port of `lifeline-ts/src/modules/features/money/spending.ts` (349 lines of TypeScript).
//!
//! Spending with a pause button, and a way out of debt. The cool-off parks an impulse buy for a while
//! and asks again gently, with this week's spending for context. The debt planner is arithmetic:
//! snowball and avalanche orders and how long each takes at what the person can afford.

use super::common::{
    add_brief, add_money_button, amt, amt_source, arg_f, arg_s, by_name, cap, card, clean, fmt, fmt_s, mark_pinged, muted, norm_cur, plural, re,
    returned_id, run_from_button, set_prefs, spread_amt, today_of, totals, was_pinged, BriefItem, STOP_LINE,
};
use crate::base::plugins::{add_capability, add_cues, add_examples, add_rules, add_schema, ButtonReply};
use crate::base::scheduler::{on_job, push, schedule, NewJob, PushOpts};
use crate::base::time::human;
use crate::policy::engine::{propose, Decision};
use crate::prelude::*;
use std::cmp::Ordering;
use std::collections::HashMap;

/* ================= impulse cool-off ================= */

#[derive(Debug, Clone)]
struct Want { id: i64, item: String, amount: String, currency: String, park_until: DateTime<Utc>, status: String, job_id: Option<i64> }
impl Want {
    fn from_row(r: &Row) -> Want {
        Want {
            id: r.int("id"),
            item: r.string("item"),
            amount: r.string("amount"),
            currency: r.string("currency"),
            park_until: r.time("park_until").unwrap_or_else(|| from_ms(0)),
            status: r.string("status"),
            job_id: r.i64("job_id"),
        }
    }
}
fn them(item: &str) -> &'static str {
    if js_re!(r"s$", "i").test(item) && !js_re!(r"ss$", "i").test(item) { "them" } else { "it" }
}
async fn open_wants(db: &Db, user: &User) -> Result<Vec<Want>> {
    let rows = db.query("SELECT id, item, amount::text, currency, park_until, status, job_id FROM money_wants WHERE user_id=$1 AND status IN ('parked','asked') ORDER BY park_until", params![user.id]).await?;
    Ok(rows.iter().map(Want::from_row).collect())
}
async fn saved_by_waiting(db: &Db, user: &User) -> Result<Option<String>> {
    let rows = db.query("SELECT sum(amount)::text AS amount, currency FROM money_wants WHERE user_id=$1 AND status='skipped' GROUP BY currency", params![user.id]).await?;
    Ok(if rows.is_empty() { None } else { Some(super::common::totals_rows(&rows)) })
}
async fn week_spend(db: &Db, user: &User, now: DateTime<Utc>) -> Result<Option<String>> {
    let rows = db
        .query("SELECT sum(amount)::text AS amount, currency FROM spend WHERE user_id=$1 AND spent_at > $2::timestamptz - interval '7 days' GROUP BY currency ORDER BY sum(amount) DESC", params![user.id, now])
        .await?;
    Ok(if rows.is_empty() { None } else { Some(super::common::totals_rows(&rows)) })
}
/// "a week", "3 days", "48 hours" → hours, between an hour and a month.
fn hours_in(text: Option<&str>) -> Option<f64> {
    let text = text.filter(|s| !s.is_empty())?;
    let t = text.to_lowercase();
    let n = match js_re!(r"(\d+)").exec(&t) {
        Some(m) => js_number(m.str(1)),
        None => {
            if js_re!(r"\btwo\b").test(&t) {
                2.0
            } else if js_re!(r"\bthree\b").test(&t) {
                3.0
            } else {
                1.0
            }
        }
    };
    let h = if js_re!(r"week").test(&t) {
        Some(n * 168.0)
    } else if js_re!(r"month").test(&t) {
        Some(n * 720.0)
    } else if js_re!(r"day").test(&t) {
        Some(n * 24.0)
    } else if js_re!(r"hour").test(&t) {
        Some(n)
    } else {
        None
    };
    match h {
        Some(h) if h != 0.0 && !h.is_nan() => Some(720f64.min(1f64.max(h))),
        _ => None,
    }
}

fn park() -> Action {
    Action::new("cooloff.park", 1, r#"Park an impulse buy for a cool-off ('I want to buy AirPods for 249'): 'item', 'amount', and 'hours' (default 48; a week is 168). I ask again gently afterwards, with this week's spending for context."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"item":{"type":"string","minLength":1,"maxLength":80},"amount":{"type":"number","exclusiveMinimum":0},"currency":{"type":"string","maxLength":8},"hours":{"type":"integer","minimum":1,"maximum":720}},"required":["item","amount"]}"#)
        .run(|args, ctx| async move {
            let cur = norm_cur(arg_s(&args, "currency"), &ctx.user);
            let item = clean(arg_s(&args, "item").unwrap_or(""));
            let hours = arg_f(&args, "hours").unwrap_or(48.0);
            let until = from_ms(ctx.now.timestamp_millis() + (hours * 3_600_000.0) as i64);
            let amount = arg_f(&args, "amount").unwrap_or(0.0);
            let r = ctx.db.one("INSERT INTO money_wants (user_id, item, amount, currency, park_until) VALUES ($1,$2,$3,$4,$5) RETURNING id", params![ctx.user.id, item.as_str(), amount, cur.as_str(), until]).await?;
            let id = returned_id(r)?;
            let job = schedule(&ctx.db, NewJob { user_id: Some(ctx.user.id), kind: "money_cooloff".into(), run_at: Some(until), payload: Some(json!({ "id": id })), ..Default::default() }).await?;
            ctx.db.query("UPDATE money_wants SET job_id=$2 WHERE id=$1", params![id, job]).await?;
            let it = them(&item);
            Ok(ActionResult::reply(format!(
                "{}, {}, parked until {}. I'll ask you again then; if you still want {it}, {} still be there.",
                cap(&item),
                fmt(amount, &cur),
                human(until, &ctx.user.tz, ctx.now),
                if it == "them" { "they'll" } else { "it'll" }
            ))
            .with_undo(json!({ "id": id, "job": job })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM money_wants WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            ctx.db.query("UPDATE jobs SET active=false WHERE id=$1 AND user_id=$2", params![&p["job"], ctx.user.id]).await?;
            Ok("Unparked.".to_string())
        })
}

fn decide() -> Action {
    Action::new("cooloff.decide", 1, r#"After (or during) a cool-off, the person decides on a parked buy: 'decision' buy (still want it) or skip. Skipped amounts add up in a quiet 'saved by waiting' total. 'item' picks which one; otherwise the most recent."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"decision":{"type":"string","enum":["buy","skip"]},"item":{"type":"string"}},"required":["decision"]}"#)
        .run(|args, ctx| async move {
            let rows = open_wants(&ctx.db, &ctx.user).await?;
            let ready: Vec<&Want> = rows.iter().filter(|w| w.park_until <= ctx.now).collect();
            let w = arg_s(&args, "item")
                .filter(|s| !s.is_empty())
                .and_then(|i| by_name(&rows, |w| &w.item, i))
                .or_else(|| ready.last().copied())
                .or_else(|| rows.last())
                .cloned();
            let Some(w) = w else {
                return Ok(ActionResult::reply("Nothing's parked right now. Say \"I want to buy AirPods for 249\" and I'll hold it for 48 hours first."));
            };
            let buy = arg_s(&args, "decision") == Some("buy");
            ctx.db.query("UPDATE money_wants SET status=$2, decided_at=$3 WHERE id=$1", params![w.id, if buy { "bought" } else { "skipped" }, ctx.now]).await?;
            if let Some(job) = w.job_id.filter(|j| *j != 0) {
                ctx.db.query("UPDATE jobs SET active=false WHERE id=$1", params![job]).await?;
            }
            let undo = json!({ "id": w.id, "status": w.status, "job": w.job_id, "until": iso(&w.park_until) });
            if buy {
                return Ok(ActionResult::reply(format!("Then it's a considered buy. Enjoy the {}.", w.item))
                    .with_buttons(vec![Button::new("Log the spend", format!("mn:cool:log:{}", w.id))])
                    .with_undo(undo));
            }
            let saved = saved_by_waiting(&ctx.db, &ctx.user).await?;
            Ok(ActionResult::reply(format!(
                "Skipped. That's {} not spent{}.",
                fmt_s(&w.amount, &w.currency),
                saved.map(|s| format!("; {s} saved by waiting so far")).unwrap_or_default()
            ))
            .with_undo(undo))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("UPDATE money_wants SET status=$2, decided_at=NULL WHERE id=$1 AND user_id=$3", params![&p["id"], &p["status"], ctx.user.id]).await?;
            let until_later = p["until"].as_str().and_then(parse_js_date).is_some_and(|u| u > ctx.now);
            if truthy(&p["job"]) && until_later {
                ctx.db.query("UPDATE jobs SET active=true WHERE id=$1 AND user_id=$2", params![&p["job"], ctx.user.id]).await?;
            }
            Ok("Back in the cool-off.".to_string())
        })
}

fn wishlist() -> Action {
    Action::new("cooloff.list", 1, r#"Show what the person has parked in the cool-off, when each is up, and the 'saved by waiting' total."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .run(|_a, ctx| async move {
            let rows = open_wants(&ctx.db, &ctx.user).await?;
            let saved = saved_by_waiting(&ctx.db, &ctx.user).await?;
            if rows.is_empty() {
                return Ok(ActionResult::reply(format!(
                    "Nothing parked.{} Say \"I want to buy AirPods for 249\" to cool off on something first.",
                    saved.as_ref().map(|s| format!(" {s} saved by waiting so far.")).unwrap_or_default()
                )));
            }
            let mut out = vec![format!("{} cooling off:", plural(rows.len() as i64, "thing"))];
            for w in &rows {
                out.push(format!(
                    "- {}, {}: {}",
                    cap(&w.item),
                    fmt_s(&w.amount, &w.currency),
                    if w.park_until <= ctx.now { "ready to decide".to_string() } else { format!("until {}", human(w.park_until, &ctx.user.tz, ctx.now)) }
                ));
            }
            if let Some(s) = saved {
                out.push(String::new());
                out.push(format!("{s} saved by waiting so far."));
            }
            Ok(ActionResult::reply(out.join("\n")))
        })
}

/* ================= debt payoff planner ================= */

#[derive(Debug, Clone)]
pub struct Debt { pub id: i64, pub name: String, pub balance: String, pub currency: String, pub rate: String, pub rate_period: String, pub minimum: Option<String> }
impl Debt {
    fn from_row(r: &Row) -> Debt {
        Debt {
            id: r.int("id"),
            name: r.string("name"),
            balance: r.string("balance"),
            currency: r.string("currency"),
            rate: r.string("rate"),
            rate_period: r.string("rate_period"),
            minimum: r.str("minimum"),
        }
    }
    fn to_json(&self) -> Value {
        json!({ "id": self.id, "name": self.name, "balance": self.balance, "currency": self.currency, "rate": self.rate, "rate_period": self.rate_period, "minimum": self.minimum })
    }
}
async fn open_debts(db: &Db, user: &User) -> Result<Vec<Debt>> {
    let rows = db.query("SELECT id, name, balance::text, currency, rate::text, rate_period, minimum::text FROM money_debts WHERE user_id=$1 AND closed_at IS NULL ORDER BY id", params![user.id]).await?;
    Ok(rows.iter().map(Debt::from_row).collect())
}
fn monthly_rate(d: &Debt) -> f64 {
    if d.rate_period == "month" { js_number(&d.rate) / 100.0 } else { js_number(&d.rate) / 1200.0 }
}
fn yearly_rate(d: &Debt) -> f64 {
    js_round((if d.rate_period == "month" { js_number(&d.rate) * 12.0 } else { js_number(&d.rate) }) * 10.0) / 10.0
}
/// When no minimum is known: the interest plus 1% of the balance, or 3%, whichever is more.
fn min_of(d: &Debt) -> f64 {
    match d.minimum.as_deref().filter(|m| !m.is_empty()) {
        Some(m) => js_number(m),
        None => (js_number(&d.balance) * 0.03f64.max(monthly_rate(d) + 0.01)).ceil(),
    }
}

/// `Math.min` over numbers: NaN if any is NaN.
fn js_min(xs: &[f64]) -> f64 {
    let mut out = f64::INFINITY;
    for &x in xs {
        if x.is_nan() {
            return f64::NAN;
        }
        if x < out {
            out = x;
        }
    }
    out
}

pub struct Sim { pub months: f64, pub interest: f64 }
/// Months to clear every debt at `budget` a month, paying minimums and putting the rest on the first in `order`.
pub fn simulate(debts: &[Debt], order: &[i64], budget: f64) -> Sim {
    let mut bal: HashMap<i64, f64> = HashMap::new();
    let mut ids: Vec<i64> = Vec::new();
    for d in debts {
        if !ids.contains(&d.id) {
            ids.push(d.id);
        }
        bal.insert(d.id, js_number(&d.balance));
    }
    let mut interest = 0.0;
    for m in 1..=600 {
        let mut left = budget;
        for d in debts {
            let b = bal[&d.id];
            if b <= 0.0 {
                continue;
            }
            let i = b * monthly_rate(d);
            interest += i;
            bal.insert(d.id, b + i);
        }
        for d in debts {
            let b = bal[&d.id];
            if b <= 0.0 {
                continue;
            }
            let pay = js_min(&[b, min_of(d), left]);
            bal.insert(d.id, b - pay);
            left -= pay;
        }
        for id in order {
            if left <= 0.0 {
                break;
            }
            let b = bal[id];
            if b <= 0.0 {
                continue;
            }
            let pay = js_min(&[b, left]);
            bal.insert(*id, b - pay);
            left -= pay;
        }
        if ids.iter().all(|id| bal[id] <= 0.005) {
            return Sim { months: m as f64, interest };
        }
    }
    Sim { months: f64::INFINITY, interest }
}
fn yrs(m: f64) -> String {
    if m <= 18.0 {
        plural(m as i64, "month")
    } else {
        let rest = m % 12.0;
        format!("{} years{}", js_num_str((m / 12.0).floor()), if rest != 0.0 { format!(" and {}", plural(rest as i64, "month")) } else { String::new() })
    }
}

fn debt_add() -> Action {
    Action::new("debt.add", 1, r#"Add a debt to the payoff planner (or update one by name): 'name', 'balance', interest 'rate' in percent with 'rate_period' year (APR, the default) or month (common for loan apps), and the monthly 'minimum' payment."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"name":{"type":"string","minLength":1,"maxLength":60},"balance":{"type":"number","exclusiveMinimum":0},"currency":{"type":"string","maxLength":8},"rate":{"type":"number","minimum":0,"maximum":1000},"rate_period":{"type":"string","enum":["year","month"]},"minimum":{"type":"number","exclusiveMinimum":0}},"required":["name","balance","rate"]}"#)
        .run(|args, ctx| async move {
            let name = clean(arg_s(&args, "name").unwrap_or("")).to_lowercase();
            let cur = norm_cur(arg_s(&args, "currency"), &ctx.user);
            let period = arg_s(&args, "rate_period").unwrap_or("year").to_string();
            let balance = arg_f(&args, "balance").unwrap_or(0.0);
            let rate = arg_f(&args, "rate").unwrap_or(0.0);
            let minimum = arg_f(&args, "minimum");
            let all = open_debts(&ctx.db, &ctx.user).await?;
            let prev = by_name(&all, |d| &d.name, &name).filter(|p| p.name == name).cloned();
            let id = match &prev {
                Some(p) => {
                    ctx.db
                        .query("UPDATE money_debts SET balance=$2, currency=$3, rate=$4, rate_period=$5, minimum=COALESCE($6,minimum) WHERE id=$1", params![p.id, balance, cur.as_str(), rate, period.as_str(), minimum])
                        .await?;
                    p.id
                }
                None => returned_id(
                    ctx.db
                        .one(
                            "INSERT INTO money_debts (user_id, name, balance, currency, rate, rate_period, minimum) VALUES ($1,$2,$3,$4,$5,$6,$7) RETURNING id",
                            params![ctx.user.id, name.as_str(), balance, cur.as_str(), rate, period.as_str(), minimum],
                        )
                        .await?,
                )?,
            };
            let yearly = if period == "month" { format!(" That's about {}% a year, the dearest kind of borrowing.", js_num_str(js_round(rate * 12.0))) } else { String::new() };
            let has_min = minimum.is_some_and(|m| m != 0.0 && !m.is_nan());
            let min = match minimum {
                Some(m) if has_min => format!(", minimum {} a month", fmt(m, &cur)),
                _ => String::new(),
            };
            let guess = min_of(&Debt { id, name: name.clone(), balance: js_num_str(balance), currency: cur.clone(), rate: js_num_str(rate), rate_period: period.clone(), minimum: None });
            let ask = if has_min {
                String::new()
            } else {
                format!(
                    " Tell me the minimum payment for a sharper plan, like \"debt: {name} {} at {}%{}, minimum {}\".",
                    js_num_str(balance),
                    js_num_str(rate),
                    if period == "month" { " monthly" } else { "" },
                    js_num_str(guess)
                )
            };
            Ok(ActionResult::reply(format!(
                "{}, {} at {}% a {period}{min}.{yearly} Say \"my debt plan\" to see the ways out.{ask}",
                cap(&name),
                fmt(balance, &cur),
                js_num_str(rate)
            ))
            .with_undo(json!({ "id": id, "prev": prev.map(|p| p.to_json()).unwrap_or(Value::Null) })))
        })
        .undo(|p, ctx| async move {
            let pr = &p["prev"];
            if truthy(pr) {
                ctx.db
                    .query("UPDATE money_debts SET balance=$2, currency=$3, rate=$4, rate_period=$5, minimum=$6 WHERE id=$1 AND user_id=$7", params![&p["id"], &pr["balance"], &pr["currency"], &pr["rate"], &pr["rate_period"], &pr["minimum"], ctx.user.id])
                    .await?;
            } else {
                ctx.db.query("DELETE FROM money_debts WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            }
            Ok("Taken back.".to_string())
        })
}

fn debt_budget() -> Action {
    Action::new("debt.budget", 1, r#"Set how much the person can put toward all their debts each month; the debt plan works out how long each order takes at that amount."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"amount":{"type":"number","exclusiveMinimum":0},"currency":{"type":"string","maxLength":8}},"required":["amount"]}"#)
        .run(|args, mut ctx| async move {
            let prev = ctx.user.pref("moneyDebtBudget").clone();
            let cur = norm_cur(arg_s(&args, "currency"), &ctx.user);
            let amount = arg_f(&args, "amount").unwrap_or(0.0);
            set_prefs(&mut ctx, obj! { "moneyDebtBudget" => obj! { "amount" => amount, "currency" => cur.as_str() } }).await?;
            Ok(ActionResult::reply(format!("{} a month toward your debts. Say \"my debt plan\" to see how long each way takes.", fmt(amount, &cur))).with_undo(json!({ "prev": prev })))
        })
        .undo(|p, mut ctx| async move {
            set_prefs(&mut ctx, obj! { "moneyDebtBudget" => p.get("prev").cloned().unwrap_or(Value::Null) }).await?;
            Ok("Taken back.".to_string())
        })
}

fn debt_plan() -> Action {
    Action::new("debt.plan", 1, r#"The person's debt payoff plan: snowball (smallest balance first) and avalanche (highest interest first) orders, with months to clear and interest paid at their monthly debt budget. Arithmetic, not financial advice."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"amount":{"type":"number","exclusiveMinimum":0}}}"#)
        .run(|args, ctx| async move {
            let all = open_debts(&ctx.db, &ctx.user).await?;
            if all.is_empty() {
                return Ok(ActionResult::reply("No debts in the planner. Add one like \"debt: credit card 2400 at 24%, minimum 60\" or \"loan app 300 at 10% monthly\"."));
            }
            let b = ctx.user.pref("moneyDebtBudget");
            let b_cur = b.get("currency").and_then(Value::as_str).filter(|c| !c.is_empty());
            let cur = match b_cur {
                Some(c) if all.iter().any(|d| d.currency == c) => c.to_string(),
                _ => all[0].currency.clone(),
            };
            let debts: Vec<Debt> = all.iter().filter(|d| d.currency == cur).cloned().collect();
            let others: Vec<&Debt> = all.iter().filter(|d| d.currency != cur).collect();
            let budget = match arg_f(&args, "amount") {
                Some(a) => Some(a),
                None if b.get("currency").and_then(Value::as_str) == Some(cur.as_str()) => b.get("amount").and_then(Value::as_f64),
                None => None,
            };
            let mins = debts.iter().fold(0.0, |s, d| s + min_of(d));
            let mut snow = debts.clone();
            snow.sort_by(|x, y| js_cmp(js_number(&x.balance) - js_number(&y.balance)));
            let mut aval = debts.clone();
            aval.sort_by(|x, y| {
                let c = monthly_rate(y) - monthly_rate(x);
                js_cmp(if c != 0.0 && !c.is_nan() { c } else { js_number(&x.balance) - js_number(&y.balance) })
            });
            let names = |ds: &[Debt]| ds.iter().map(|d| d.name.clone()).collect::<Vec<_>>().join(", then ");
            let mut lines = vec![format!(
                "{} across {}; minimums come to about {} a month.",
                totals(&debts.iter().map(|d| (js_number(&d.balance), d.currency.clone())).collect::<Vec<_>>()),
                plural(debts.len() as i64, "debt"),
                fmt(mins, &cur)
            )];
            if debts.len() == 1 {
                lines.push(format!("It's {}% a year.", js_num_str(yearly_rate(&debts[0]))));
            } else {
                lines.push(String::new());
                lines.push(format!("**Avalanche**, highest interest first: {}.", names(&aval)));
                lines.push(format!("**Snowball**, smallest balance first: {}.", names(&snow)));
            }
            let k = 0f64.max(js_len(&js_num_str(js_round(mins))) as f64 - 2.0);
            let scale = 10f64.powf(k);
            let example = ((mins * 1.5) / scale).ceil() * scale;
            let one = debts.len() == 1;
            match budget {
                None => {
                    lines.push(String::new());
                    lines.push(format!(
                        "Tell me what you can put toward {} each month, like \"debt budget {}\", and I'll work out how long {}.",
                        if one { "it" } else { "them" },
                        js_num_str(example),
                        if one { "it takes" } else { "each way takes" }
                    ));
                }
                Some(budget) if budget < mins => {
                    lines.push(String::new());
                    lines.push(format!(
                        "{} a month is less than the minimums, so the balances would grow. Covering the minimums first keeps them steady; anything above that goes to the top of either list.",
                        fmt(budget, &cur)
                    ));
                }
                Some(budget) => {
                    let a = simulate(&debts, &aval.iter().map(|d| d.id).collect::<Vec<_>>(), budget);
                    let s = simulate(&debts, &snow.iter().map(|d| d.id).collect::<Vec<_>>(), budget);
                    let say = |r: &Sim| {
                        if r.months.is_finite() {
                            format!("clear in {}, about {} in interest", yrs(r.months), fmt(js_round(r.interest), &cur))
                        } else {
                            "this wouldn't clear them; the interest outpaces it".to_string()
                        }
                    };
                    lines.push(String::new());
                    lines.push(if one {
                        format!("At {} a month: {}.", fmt(budget, &cur), say(&a))
                    } else {
                        format!("At {} a month, avalanche: {}. Snowball: {}.", fmt(budget, &cur), say(&a), say(&s))
                    });
                    if debts.len() > 1 && a.months.is_finite() && s.months.is_finite() {
                        lines.push(if js_round(s.interest) - js_round(a.interest) > 0.0 {
                            "Avalanche costs less; snowball gives you a win sooner. Either works if you stick with it.".to_string()
                        } else {
                            "Both cost about the same here, so pick whichever keeps you going.".to_string()
                        });
                    }
                }
            }
            if !others.is_empty() {
                lines.push(String::new());
                lines.push(format!("Also in other currencies: {}.", others.iter().map(|d| format!("{} {}", d.name, fmt_s(&d.balance, &d.currency))).collect::<Vec<_>>().join(", ")));
            }
            lines.push(String::new());
            lines.push("This is arithmetic, not financial advice.".to_string());
            Ok(ActionResult::reply(lines.join("\n")))
        })
}
/// A JS sort comparator's number as an Ordering (NaN and 0 keep the pair as they are).
fn js_cmp(c: f64) -> Ordering {
    if c < 0.0 {
        Ordering::Less
    } else if c > 0.0 {
        Ordering::Greater
    } else {
        Ordering::Equal
    }
}

fn debt_pay() -> Action {
    Action::new("debt.pay", 1, r#"Record a payment off one of the person's debts ('paid 200 off the credit card'); celebrates gently when one is cleared. A name that's a person they owe settles that IOU instead."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"name":{"type":"string","minLength":1},"amount":{"type":"number","exclusiveMinimum":0},"currency":{"type":"string","maxLength":8}},"required":["name","amount"]}"#)
        .run(|args, ctx| async move {
            let typed = arg_s(&args, "name").unwrap_or("");
            let amount = arg_f(&args, "amount").unwrap_or(0.0);
            let all = open_debts(&ctx.db, &ctx.user).await?;
            let Some(d) = by_name(&all, |d| &d.name, typed).cloned() else {
                let iou = ctx
                    .db
                    .one("SELECT who FROM money_ious WHERE user_id=$1 AND direction='i_owe' AND settled_at IS NULL AND lower(who)=lower($2) LIMIT 1", params![ctx.user.id, clean(typed)])
                    .await?;
                if let Some(iou) = iou {
                    let r = propose(&ctx, "iou.settle", Value::Object(obj! { "who" => iou.string("who"), "amount" => amount, "currency" => arg_s(&args, "currency"), "direction" => "i_owe" })).await?;
                    return Ok(match r {
                        Decision::Ran { reply, undo_id, .. } => {
                            let res = ActionResult::reply(reply);
                            match undo_id {
                                Some(u) => res.with_buttons(vec![Button::new("Undo", format!("undo:{u}"))]),
                                None => res,
                            }
                        }
                        Decision::Pending { .. } => ActionResult::reply("Done."),
                        Decision::Ask { reply, .. } | Decision::Refused { reply } | Decision::Error { reply } => ActionResult::reply(reply),
                    });
                }
                let n = clean(typed);
                return Ok(ActionResult::reply(format!("I don't have a debt called {n}. Say \"my debts\" to see them, or add it like \"debt: {n} 2400 at 24%\".")));
            };
            let bal = 0f64.max(js_number(&d.balance) - amount);
            let closed = if bal <= 0.005 { Some(ctx.now) } else { None };
            ctx.db.query("UPDATE money_debts SET balance=$2, closed_at=$3 WHERE id=$1", params![d.id, bal, closed]).await?;
            let undo = json!({ "id": d.id, "balance": d.balance });
            let rest: Vec<&Debt> = all.iter().filter(|x| x.id != d.id).collect();
            if bal <= 0.005 {
                let tail = if rest.is_empty() {
                    " That was the last one. You're debt-free.".to_string()
                } else {
                    format!(
                        " {} left, {} to go.",
                        plural(rest.len() as i64, "debt"),
                        totals(&rest.iter().map(|x| (js_number(&x.balance), x.currency.clone())).collect::<Vec<_>>())
                    )
                };
                return Ok(ActionResult::reply(format!("That's the {} cleared. One less thing to carry.{tail}", d.name)).with_undo(undo));
            }
            Ok(ActionResult::reply(format!("{} off the {}; {} left.", fmt(amount, &d.currency), d.name, fmt(bal, &d.currency))).with_undo(undo))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("UPDATE money_debts SET balance=$2, closed_at=NULL WHERE id=$1 AND user_id=$3", params![&p["id"], &p["balance"], ctx.user.id]).await?;
            Ok("Payment taken back.".to_string())
        })
}

/* ---------------- words → actions ---------------- */

const DUR: &str = "(a week|a month|a day|one week|\\d+\\s+(?:days?|hours?|weeks?)|two days|three days|two weeks)";
const RATE: &str = "(\\d+(?:\\.\\d+)?)\\s*%";
const RP: &str = "(?:\\s*(?:a\\s+|per\\s+)?(month|monthly|year|yearly|annual|annually|apr|p\\.?a\\.?))";
fn min_src() -> String {
    format!("(?:,?\\s+(?:with\\s+(?:a\\s+)?)?(?:min(?:imum)?(?:\\s+payment)?|minimum)\\s+(?:of\\s+)?{})", amt_source())
}
fn debt_args(name: &str, bal: &str, rate: &str, rp: Option<&str>, min: Option<&str>) -> Map<String, Value> {
    let b = amt(bal);
    let mut m = obj! { "name" => name, "balance" => b.amount };
    if let Some(c) = b.currency.filter(|c| !c.is_empty()) {
        m.insert("currency".into(), json!(c));
    }
    m.insert("rate".into(), num(js_number(rate)));
    if rp.is_some_and(|rp| !rp.is_empty() && js_re!(r"month", "i").test(rp)) {
        m.insert("rate_period".into(), json!("month"));
    }
    if let Some(min) = min.filter(|s| !s.is_empty()) {
        m.insert("minimum".into(), num(amt(min).amount));
    }
    m
}
fn park_args(item: &str, a: &str, dur: Option<&str>) -> Map<String, Value> {
    let mut m = obj! { "item" => item };
    spread_amt(&mut m, amt(a));
    if let Some(h) = hours_in(dur) {
        m.insert("hours".into(), num(h));
    }
    m
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    // One TypeScript addSchema call with two statements; applied statement by statement either way.
    add_schema("CREATE TABLE IF NOT EXISTS money_wants (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), item TEXT NOT NULL, amount NUMERIC NOT NULL, currency TEXT NOT NULL, park_until TIMESTAMPTZ NOT NULL, status TEXT NOT NULL DEFAULT 'parked', job_id INT, decided_at TIMESTAMPTZ, created_at TIMESTAMPTZ DEFAULT now())");
    add_schema("CREATE TABLE IF NOT EXISTS money_debts (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), name TEXT NOT NULL, balance NUMERIC NOT NULL, currency TEXT NOT NULL, rate NUMERIC NOT NULL DEFAULT 0, rate_period TEXT NOT NULL DEFAULT 'year', minimum NUMERIC, closed_at TIMESTAMPTZ, created_at TIMESTAMPTZ DEFAULT now())");

    add_money_button("cool", |ctx, parts| async move {
        let what = parts.first().cloned().unwrap_or_default();
        let id = parts.get(1).map(|s| js_number(s)).unwrap_or(f64::NAN);
        let w = ctx.db.one("SELECT id, item, amount::text, currency, park_until, status, job_id FROM money_wants WHERE id=$1 AND user_id=$2", params![id, ctx.user.id]).await?;
        let Some(w) = w.as_ref().map(Want::from_row) else { return Ok(ButtonReply::text("That one's gone from the cool-off.")) };
        if what == "log" {
            return run_from_button(
                &ctx,
                "spend.log",
                Value::Object(obj! { "amount" => js_number(&w.amount), "currency" => w.currency.as_str(), "category" => "shopping", "note" => w.item.as_str() }),
            )
            .await;
        }
        if !["parked", "asked"].contains(&w.status.as_str()) {
            return Ok(ButtonReply::text(format!("You've already decided on the {}.", w.item)));
        }
        run_from_button(&ctx, "cooloff.decide", Value::Object(obj! { "decision" => if what == "buy" { "buy" } else { "skip" }, "item" => w.item.as_str() })).await
    });

    on_job("money_cooloff", |job, deps| async move {
        let Some(user) = deps.get_user(job.user_id.unwrap_or_default()).await else { return Ok(()) };
        let w = deps
            .db
            .one("SELECT id, item, amount::text, currency, park_until, status, job_id, created_at FROM money_wants WHERE id=$1 AND user_id=$2", params![&job.payload["id"], user.id])
            .await?;
        let Some(row) = w else { return Ok(()) };
        let w = Want::from_row(&row);
        if w.status != "parked" {
            return Ok(());
        }
        let now = Utc::now();
        let today = today_of(&user, now);
        // One cool-off question a day; the rest wait for the brief.
        let m = muted(&user);
        if m.contains(&json!("cooloff")) || m.contains(&json!("all")) || was_pinged(&deps.db, &user, &format!("cooloff:day:{today}")).await? {
            return Ok(());
        }
        let created = row.time("created_at").unwrap_or_else(|| from_ms(0));
        let days = js_round((now.timestamp_millis() - created.timestamp_millis()) as f64 / 86_400_000.0);
        let ago = if days <= 1.0 {
            "Yesterday".to_string()
        } else if days == 2.0 {
            "Two days ago".to_string()
        } else if days < 7.0 {
            format!("{} days ago", js_num_str(days))
        } else if days < 14.0 {
            "A week ago".to_string()
        } else {
            format!("{} weeks ago", js_num_str(js_round(days / 7.0)))
        };
        let spent = week_spend(&deps.db, &user, now).await?;
        let it = them(&w.item);
        let text = format!(
            "{ago} you wanted the {} for {}.{} Still want {it}?\n\n{}",
            w.item,
            fmt_s(&w.amount, &w.currency),
            spent.map(|s| format!(" This week you've spent {s} so far.")).unwrap_or_default(),
            STOP_LINE.replacen("money pings", "cool-off pings", 1)
        );
        let buttons = vec![Button::new(format!("Still want {it}"), format!("mn:cool:buy:{}", w.id)), Button::new("Skip it", format!("mn:cool:skip:{}", w.id))];
        let ok = push(&deps, &user, "money", &text, PushOpts { buttons: Some(buttons), now: Some(now), ..Default::default() }).await?;
        if ok {
            deps.db.query("UPDATE money_wants SET status='asked' WHERE id=$1", params![w.id]).await?;
            mark_pinged(&deps.db, &user, &[format!("cooloff:day:{today}")]).await?;
        }
        Ok(())
    });

    add_brief("money", |db, user, _today, now| async move {
        let ready: Vec<Want> = open_wants(&db, &user)
            .await?
            .into_iter()
            .filter(|w| w.park_until <= now && now.timestamp_millis() - w.park_until.timestamp_millis() < 4 * 86_400_000)
            .collect();
        let Some(w) = ready.first() else { return Ok(Vec::new()) };
        Ok(vec![BriefItem {
            p: 28.0,
            text: format!(
                "Your cool-off on the {} ({}) is over. Still want {}? Say \"still want it\" or \"skip it\".",
                w.item,
                fmt_s(&w.amount, &w.currency),
                them(&w.item)
            ),
        }])
    });

    crate::policy::registry::register(vec![park(), decide(), wishlist(), debt_add(), debt_budget(), debt_plan(), debt_pay()]);

    let amt_s = amt_source();
    let min = min_src();
    add_rules(vec![
        rule(
            re(&format!("i\\s+(?:really\\s+)?(?:want|wanna|'d like|would like|'m dying)\\s+(?:to\\s+)?buy\\s+(?:a\\s+|an\\s+|the\\s+|some\\s+)?(.+?)\\s+(?:for|at|which is|that'?s|it'?s|costing|that costs)\\s+{amt_s}(?:,?\\s+(?:(?:park|hold) it|wait|cool off|let me sleep on it)?\\s*(?:for\\s+)?{DUR})?")),
            |m| Some(Intent::new("cooloff.park", park_args(m.str(1), m.str(2), m.get(3)))),
        ),
        rule(re(&format!("(?:should i buy|thinking (?:of|about) buying|tempted to buy|i'?m tempted to buy|i'?m eyeing)\\s+(?:a\\s+|an\\s+|the\\s+|some\\s+)?(.+?)\\s+(?:for|at)\\s+{amt_s}\\??")), |m| {
            Some(Intent::new("cooloff.park", park_args(m.str(1), m.str(2), None)))
        }),
        rule(re(&format!("(?:park|cool off on|let me sleep on)\\s+(?:the\\s+|a\\s+|an\\s+)?(.+?)\\s+(?:for|at)\\s+{amt_s}(?:\\s+for\\s+{DUR})?")), |m| {
            Some(Intent::new("cooloff.park", park_args(m.str(1), m.str(2), m.get(3))))
        }),
        rule(re("(?:yes,?\\s+)?(?:i\\s+)?still want (?:it|them|the\\s+(.+))|(?:i'?ll\\s+)?buy (?:it|them) (?:after all|then)"), |m| {
            let mut a = obj! { "decision" => "buy" };
            if let Some(item) = m.get(1).filter(|s| !s.is_empty()) {
                a.insert("item".into(), json!(item));
            }
            Some(Intent::new("cooloff.decide", a))
        }),
        rule(re("skip (?:it|them|that one)|(?:i\\s+)?don'?t (?:want|need) (?:it|them) any ?more"), |_| Some(Intent::new("cooloff.decide", obj! { "decision" => "skip" }))),
        rule(re("(?:my\\s+)?(?:wishlist|wish list|cool[- ]?offs?|cooling off list|parked (?:buys|purchases|things))|what(?:'s| is) parked\\??|(?:how much have i\\s+)?saved by waiting\\??"), |_| {
            Some(Intent::bare("cooloff.list"))
        }),

        rule(re(&format!("(?:add\\s+(?:a\\s+)?|new\\s+)?debt[:,]?\\s+(.+?)\\s+{amt_s}\\s+at\\s+{RATE}{RP}?{min}?")), |m| {
            Some(Intent::new("debt.add", debt_args(m.str(1), m.str(2), m.str(3), m.get(4), m.get(5))))
        }),
        rule(re(&format!("(?!(?:i|we|rent|my rent)\\b)(?:my\\s+)?(.{{1,40}}?)\\s+{amt_s}\\s+at\\s+{RATE}{RP}{min}?")), |m| {
            Some(Intent::new("debt.add", debt_args(m.str(1), m.str(2), m.str(3), m.get(4), m.get(5))))
        }),
        rule(re(&format!("(?!(?:i|we|rent|my rent)\\b)(?:my\\s+)?(.{{1,40}}?)\\s+{amt_s}\\s+at\\s+{RATE}{min}")), |m| {
            Some(Intent::new("debt.add", debt_args(m.str(1), m.str(2), m.str(3), None, m.get(4))))
        }),
        rule(
            re(&format!("(?:my\\s+)?debt budget(?:\\s+is)?\\s+{amt_s}(?:\\s+(?:a|per)\\s+month)?|i\\s+can\\s+(?:put|pay|afford|spare)\\s+{amt_s}\\s+(?:a\\s+|per\\s+)month\\s+(?:to(?:wards?)?|on|into|for)\\s+(?:my\\s+)?debts?")),
            |m| Some(Intent::new("debt.budget", amt(m.get(1).or(m.get(2)).unwrap_or("")).into_map())),
        ),
        rule(re("(?:my\\s+)?debt\\s+(?:plan|payoff(?:\\s+plan)?|snowball|avalanche)|(?:my\\s+)?debts|how (?:long|soon) (?:until|till|before) i'?m debt[- ]free\\??|(?:my\\s+)?(?:snowball|avalanche)(?:\\s+plan)?"), |_| {
            Some(Intent::bare("debt.plan"))
        }),
        rule(re(&format!("(?:i\\s+)?paid\\s+{amt_s}\\s+(?:off|towards?|into|on|against)\\s+(?:the\\s+|my\\s+)?(.+?)(?:\\s+(?:debt|loan|balance))?")), |m| {
            let mut a = obj! { "name" => m.str(2) };
            spread_amt(&mut a, amt(m.str(1)));
            Some(Intent::new("debt.pay", a))
        }),
    ]);

    add_examples("cooloff.park", &["I want to buy AirPods for 249", "I want to buy a PS5 for 450000 naira, park it for a week", "should I buy new trainers for €120?"]);
    add_examples("cooloff.decide", &["still want it", "skip it"]);
    add_examples("cooloff.list", &["my wishlist", "saved by waiting"]);
    add_examples("debt.add", &["debt: credit card 2400 at 24%, minimum 60", "loan app 300 at 10% monthly", "new debt car loan 5000 at 9% minimum 150"]);
    add_examples("debt.budget", &["debt budget 400", "I can put 300 a month towards my debts"]);
    add_examples("debt.plan", &["my debt plan", "how long until I'm debt-free?"]);
    add_examples("debt.pay", &["paid 200 off the credit card", "paid ₦50,000 towards the loan app"]);

    add_cues("cooloff", &["want to buy", "should i buy", "tempted", "impulse", "cool off", "wishlist", "still want", "skip it", "saved by waiting"]);
    add_cues("debt", &["debt", "debts", "loan", "credit card", "interest", "apr", "minimum payment", "snowball", "avalanche", "debt-free", "paid off"]);

    add_capability(
        card(
            "cooloff",
            "Impulse-buy cool-off",
            &["want to buy", "should i buy", "impulse", "tempted", "cool off", "wishlist"],
            "Tell me something you want to buy and I park it for 48 hours (or a week), then ask again gently with this week's spending beside it.",
            &["I want to buy AirPods for 249", "park it for a week", "still want it", "skip it", "saved by waiting"],
            "Whatever you skip adds up quietly in a \"saved by waiting\" total. No judgement either way.",
            None,
        ),
        "Money",
    );
    add_capability(
        card(
            "debt_plan",
            "Debt payoff planner",
            &["debt", "loan", "credit card", "interest", "snowball", "avalanche", "debt-free"],
            "Add your debts and what you can pay each month, and I show the snowball and avalanche orders and how long each takes to clear.",
            &["debt: credit card 2400 at 24%, minimum 60", "loan app 300 at 10% monthly", "debt budget 400", "my debt plan", "paid 200 off the credit card"],
            "Log payments as you make them and I keep the balances; when one hits zero, I'll mark it cleared.",
            Some("Arithmetic, not financial advice."),
        ),
        "Money",
    );
}
