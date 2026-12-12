//! Port of `lifeline-ts/src/modules/features/money/recurring.ts` (509 lines of TypeScript).
//!
//! Money that comes round again: subscriptions with a renewal radar, rent and home payments, and the
//! tax year (your own deadline, your own income log). Information only, never legal or tax advice.

use super::common::{
    add_brief, add_period, add_pinger, amt, amt_source, arg_f, arg_s, by_name, cap, card, clean, day_of_month, days_until, dt, ensure_daily, fmt,
    fmt_s, is_crypto, iso_day, next_monthly, norm_cur, parse_day, period_of, plural, re, returned_id, say_date, say_in, set_prefs, spread_amt,
    today_of, totals, totals_rows, BriefItem, PingItem, DATEISH, PERIOD,
};
use crate::base::media::{allow, media_abilities, search};
use crate::base::money::{country_of, user_currency};
use crate::base::plugins::{add_capability, add_cues, add_examples, add_photo_action, add_rules, add_schema};
use crate::prelude::*;
use chrono::Months;
use std::sync::LazyLock;

fn per(p: &str) -> &'static str {
    if p == "yearly" {
        "a year"
    } else if p == "weekly" {
        "a week"
    } else if p == "fortnightly" {
        "every two weeks"
    } else {
        "a month"
    }
}
fn monthly_of(amount: f64, p: &str) -> f64 {
    if p == "yearly" {
        amount / 12.0
    } else if p == "weekly" {
        (amount * 52.0) / 12.0
    } else if p == "fortnightly" {
        (amount * 26.0) / 12.0
    } else {
        amount
    }
}

struct Next { next: String, day: Option<i64> }
/// The next renewal from what someone said: "the 3rd", "12 March", "Friday". Rolled forward past today.
fn next_from(when: &str, period: &str, user: &User, now: DateTime<Utc>) -> Option<Next> {
    let today = today_of(user, now);
    if let Some(dom) = day_of_month(when) {
        return Some(Next { next: next_monthly(dom, &today), day: Some(dom as i64) });
    }
    let mut d = parse_day(when, user, now)?;
    let mut i = 0;
    while d < today && i < 600 {
        d = add_period(&d, period, None);
        i += 1;
    }
    let day = if period == "monthly" { Some(dt(&d).day() as i64) } else { None };
    Some(Next { next: d, day })
}

/* ================= subscriptions ================= */

#[derive(Debug, Clone)]
struct Sub { id: i64, name: String, amount: String, currency: String, period: String, day: Option<i64>, next_on: Option<String> }
impl Sub {
    fn to_json(&self) -> Value {
        json!({ "id": self.id, "name": self.name, "amount": self.amount, "currency": self.currency, "period": self.period, "day": self.day, "next_on": self.next_on })
    }
}
async fn subs(db: &Db, user: &User, now: DateTime<Utc>) -> Result<Vec<Sub>> {
    let today = today_of(user, now);
    let rows = db.query("SELECT id, name, amount::text, currency, period, day, next_on::text FROM money_subs WHERE user_id=$1 AND active ORDER BY next_on NULLS LAST, name", params![user.id]).await?;
    let mut out: Vec<Sub> = rows
        .iter()
        .map(|r| Sub {
            id: r.int("id"),
            name: r.string("name"),
            amount: r.string("amount"),
            currency: r.string("currency"),
            period: r.string("period"),
            day: r.i64("day"),
            next_on: r.str("next_on"),
        })
        .collect();
    for r in out.iter_mut() {
        let Some(next_on) = r.next_on.clone().filter(|n| !n.is_empty()) else { continue };
        if next_on >= today {
            continue;
        }
        let mut d = next_on;
        let mut i = 0;
        while d < today && i < 600 {
            d = add_period(&d, &r.period, r.day);
            i += 1;
        }
        db.query("UPDATE money_subs SET next_on=$2 WHERE id=$1", params![r.id, d.as_str()]).await?;
        r.next_on = Some(d);
    }
    out.sort_by(|a, b| a.next_on.as_deref().unwrap_or("9999").cmp(b.next_on.as_deref().unwrap_or("9999")));
    Ok(out)
}
fn monthly_total(rows: &[Sub]) -> String {
    totals(&rows.iter().map(|r| (js_round(monthly_of(js_number(&r.amount), &r.period) * 100.0) / 100.0, r.currency.clone())).collect::<Vec<_>>())
}

fn sub_add() -> Action {
    Action::new("sub.add", 1, r#"Keep a subscription (Netflix, Spotify, a gym, an app) with its 'amount', 'period' monthly/yearly/weekly and when it renews ('when': 'the 3rd', '12 March'). Also updates one already kept, e.g. just its renewal date. I ping 3 days before each renewal."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"name":{"type":"string","minLength":1,"maxLength":50},"amount":{"type":"number","exclusiveMinimum":0},"currency":{"type":"string","maxLength":8},"period":{"type":"string","enum":["weekly","fortnightly","monthly","yearly"]},"when":{"type":"string"}},"required":["name"]}"#)
        .run(|args, ctx| async move {
            let name = cap(&js_re!(r"\s+(?:subscription|membership|sub|plan)$", "i").replace(&clean(arg_s(&args, "name").unwrap_or("")), ""));
            let kept = subs(&ctx.db, &ctx.user, ctx.now).await?;
            let existing = by_name(&kept, |s| &s.name, &name).cloned();
            let period = arg_s(&args, "period").map(str::to_string).or_else(|| existing.as_ref().map(|e| e.period.clone())).unwrap_or_else(|| "monthly".into());
            let when = arg_s(&args, "when").filter(|s| !s.is_empty());
            let nx = when.and_then(|w| next_from(w, &period, &ctx.user, ctx.now));
            if let (Some(w), None) = (when, &nx) {
                bail!("I couldn't read when {name} renews from \"{w}\". Say it like \"on the 3rd\" or \"12 March\".");
            }
            let amount = arg_f(&args, "amount").filter(|a| *a != 0.0 && !a.is_nan());
            let mut prev: Option<Sub> = None;
            let id = match &existing {
                Some(e) if amount.is_none() || e.name.to_lowercase() == name.to_lowercase() => {
                    prev = Some(e.clone());
                    ctx.db
                        .query(
                            "UPDATE money_subs SET amount=COALESCE($2,amount), currency=COALESCE($3,currency), period=$4, next_on=COALESCE($5,next_on), day=COALESCE($6,day) WHERE id=$1",
                            params![e.id, amount, amount.map(|_| norm_cur(arg_s(&args, "currency"), &ctx.user)), period.as_str(), nx.as_ref().map(|n| n.next.clone()), nx.as_ref().and_then(|n| n.day)],
                        )
                        .await?;
                    e.id
                }
                _ => {
                    let Some(amount) = amount else {
                        bail!("How much is {name}, and is it monthly or yearly? Like \"{name} 15.49 monthly renews on the 3rd\".");
                    };
                    returned_id(
                        ctx.db
                            .one(
                                "INSERT INTO money_subs (user_id, name, amount, currency, period, day, next_on) VALUES ($1,$2,$3,$4,$5,$6,$7) RETURNING id",
                                params![ctx.user.id, name.as_str(), amount, norm_cur(arg_s(&args, "currency"), &ctx.user), period.as_str(), nx.as_ref().and_then(|n| n.day), nx.as_ref().map(|n| n.next.clone())],
                            )
                            .await?,
                    )?
                }
            };
            ensure_daily(&ctx.db, &ctx.user).await?;
            let all = subs(&ctx.db, &ctx.user, ctx.now).await?;
            let Some(s) = all.iter().find(|x| x.id == id) else { bail!("Cannot read properties of undefined (reading 'next_on')") };
            let next_on = s.next_on.as_deref().filter(|n| !n.is_empty());
            let renew = next_on.map(|n| format!(", renews {}", say_date(n, &ctx.user, ctx.now))).unwrap_or_default();
            let ping = if next_on.is_some() {
                "I'll ping you 3 days before each renewal.".to_string()
            } else {
                format!("Tell me when it renews (\"{} renews on the 3rd\") and I'll ping you 3 days before.", s.name)
            };
            let sum = if all.len() > 1 { format!(" That's about {} a month across {} subscriptions.", monthly_total(&all), all.len()) } else { String::new() };
            Ok(ActionResult::reply(format!("{}, {} {}{renew}. {ping}{sum}", s.name, fmt_s(&s.amount, &s.currency), per(&s.period)))
                .with_undo(json!({ "id": id, "prev": prev.map(|p| p.to_json()).unwrap_or(Value::Null) })))
        })
        .undo(|p, ctx| async move {
            let pr = &p["prev"];
            if truthy(pr) {
                ctx.db.query("UPDATE money_subs SET amount=$2, currency=$3, period=$4, day=$5, next_on=$6 WHERE id=$1 AND user_id=$7", params![&p["id"], &pr["amount"], &pr["currency"], &pr["period"], &pr["day"], &pr["next_on"], ctx.user.id]).await?;
            } else {
                ctx.db.query("DELETE FROM money_subs WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            }
            Ok("Taken back.".to_string())
        })
}

fn sub_list() -> Action {
    Action::new("sub.list", 1, r#"Show the person's subscriptions, when each renews, and the monthly total in their currency (per currency when they differ)."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .run(|_a, ctx| async move {
            let rows = subs(&ctx.db, &ctx.user, ctx.now).await?;
            if rows.is_empty() {
                return Ok(ActionResult::reply("No subscriptions kept yet. Say \"Netflix 15.49 monthly renews on the 3rd\" and I'll warn you before each renewal."));
            }
            let lines = rows.iter().map(|r| {
                format!(
                    "- {}: {} {}{}",
                    r.name,
                    fmt_s(&r.amount, &r.currency),
                    per(&r.period),
                    r.next_on.as_deref().filter(|n| !n.is_empty()).map(|n| format!(", renews {}", say_date(n, &ctx.user, ctx.now))).unwrap_or_default()
                )
            });
            let mut out = vec![format!("About {} a month across {}.", monthly_total(&rows), plural(rows.len() as i64, "subscription"))];
            out.extend(lines);
            out.push(String::new());
            out.push("\"cancel Netflix\" gives the steps to get out of one.".to_string());
            Ok(ActionResult::reply(out.join("\n")))
        })
}

fn generic_cancel(name: &str) -> String {
    [
        format!("Here's the usual way out of {name}:"),
        format!("- Open {name}'s app or website and sign in."),
        "- Go to Account or Settings, then Subscription, Membership or Billing.".to_string(),
        "- Choose Cancel and follow it to the end; there's often an offer to stay first.".to_string(),
        "- Bought through the App Store or Google Play? Cancel there instead: Settings, your name, Subscriptions on iPhone; Play Store, Payments and subscriptions on Android.".to_string(),
        "- Screenshot the confirmation, and check your next statement.".to_string(),
    ]
    .join("\n")
}

fn sub_cancel_help() -> Action {
    Action::new("sub.cancel_help", 1, r#"How to cancel a subscription, in plain steps (looked up on the web when possible). I never cancel anything myself."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"name":{"type":"string","minLength":1,"maxLength":50}},"required":["name"]}"#)
        .run(|args, ctx| async move {
            let typed = arg_s(&args, "name").unwrap_or("");
            let all = subs(&ctx.db, &ctx.user, ctx.now).await?;
            let kept = by_name(&all, |s| &s.name, typed);
            let name = match kept {
                Some(k) => k.name.clone(),
                None => cap(&js_re!(r"\s+(?:subscription|membership|plan)$", "i").replace(&clean(typed), "")),
            };
            let renews = kept
                .and_then(|k| k.next_on.as_deref().filter(|n| !n.is_empty()))
                .map(|n| format!(" It next renews {}.", say_date(n, &ctx.user, ctx.now)))
                .unwrap_or_default();
            let after = format!("\n\nI can't cancel it for you. Once it's done, say \"I cancelled {name}\" and I'll stop watching it.{renews}");
            if media_abilities().search && allow("search", ctx.user.id) {
                let country = country_of(&ctx.user).filter(|c| !c.is_empty());
                let f = search(
                    &format!(
                        "How do I cancel a {name} subscription{}? Give the official steps as a short numbered list, and say if it differs when billed through the App Store, Google Play or a mobile carrier.",
                        country.map(|c| format!(" (I'm in country code {c})")).unwrap_or_default()
                    ),
                    &ctx.user.tz,
                )
                .await;
                if let Some(f) = f.filter(|f| !f.answer.is_empty()) {
                    let src = if f.sources.is_empty() {
                        String::new()
                    } else {
                        let mut parts: Vec<String> = Vec::new();
                        for s in f.sources.iter().take(2) {
                            let title = match &s.title {
                                Some(t) => t.clone(),
                                None => url::Url::parse(&s.uri).map_err(|_| anyhow!("Invalid URL"))?.host_str().unwrap_or("").to_string(),
                            };
                            parts.push(format!("[{}]({})", js_re!(r"[[\]]", "g").replace(&title, ""), s.uri));
                        }
                        format!("\n\nSources: {}", parts.join(", "))
                    };
                    return Ok(ActionResult::reply(format!("{}{src}{after}", js_slice(js_trim(&f.answer), 0, Some(1200)))));
                }
            }
            Ok(ActionResult::reply(generic_cancel(&name) + &after))
        })
}

fn sub_cancelled() -> Action {
    Action::new("sub.cancelled", 1, r#"The person has cancelled a subscription themselves: stop tracking it and its renewal pings."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"name":{"type":"string","minLength":1,"maxLength":50}},"required":["name"]}"#)
        .run(|args, ctx| async move {
            let typed = arg_s(&args, "name").unwrap_or("");
            let all = subs(&ctx.db, &ctx.user, ctx.now).await?;
            let Some(s) = by_name(&all, |s| &s.name, &js_re!(r"\s+(?:subscription|membership|plan)$", "i").replace(typed, "")) else {
                return Ok(ActionResult::reply(format!("I wasn't keeping {}, so there's nothing to stop. Say \"my subscriptions\" to see what I have.", cap(&clean(typed)))));
            };
            ctx.db.query("UPDATE money_subs SET active=false, cancelled_at=$2 WHERE id=$1", params![s.id, ctx.now]).await?;
            Ok(ActionResult::reply(format!(
                "{} is off the list. That's {} a month back with you.",
                s.name,
                fmt(js_round(monthly_of(js_number(&s.amount), &s.period) * 100.0) / 100.0, &s.currency)
            ))
            .with_undo(json!({ "id": s.id })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("UPDATE money_subs SET active=true, cancelled_at=NULL WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Back on the list.".to_string())
        })
}

/* ================= rent and home payments ================= */

#[derive(Debug, Clone)]
struct Rent { id: i64, label: String, amount: String, currency: String, period: String, day: Option<i64>, next_on: String }
impl Rent {
    fn from_row(r: &Row) -> Rent {
        Rent {
            id: r.int("id"),
            label: r.string("label"),
            amount: r.string("amount"),
            currency: r.string("currency"),
            period: r.string("period"),
            day: r.i64("day"),
            next_on: r.string("next_on"),
        }
    }
}
async fn rent_rows(db: &Db, user: &User) -> Result<Vec<Rent>> {
    let rows = db.query("SELECT id, label, amount::text, currency, period, day, next_on::text FROM money_rent WHERE user_id=$1 AND active ORDER BY id", params![user.id]).await?;
    Ok(rows.iter().map(Rent::from_row).collect())
}
fn saving_target(r: &Rent, user: &User, now: DateTime<Utc>) -> Option<String> {
    if r.period != "yearly" {
        return None;
    }
    let months = (days_until(&r.next_on, user, now) as f64 / 30.4).ceil().max(1.0);
    Some(format!(
        "{} putting aside about {} a month gets you there.",
        if months == 1.0 { "That's about a month away, so".to_string() } else { format!("That's {} away, so", plural(months as i64, "month")) },
        fmt((js_number(&r.amount) / months).ceil(), &r.currency)
    ))
}
fn ordinal(n: i64) -> String {
    let suffix = if n % 10 == 1 && n != 11 {
        "st"
    } else if n % 10 == 2 && n != 12 {
        "nd"
    } else if n % 10 == 3 && n != 13 {
        "rd"
    } else {
        "th"
    };
    format!("{n}{suffix}")
}

fn rent_set() -> Action {
    Action::new("rent.set", 1, r#"Keep the person's rent or another home payment (mortgage, service charge): 'amount', 'period' monthly or yearly, and when it's due ('when': 'the 1st', '1 March'). I count down to it and, for yearly rent, work out a monthly saving target. Information only."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"amount":{"type":"number","exclusiveMinimum":0},"currency":{"type":"string","maxLength":8},"period":{"type":"string","enum":["monthly","yearly"]},"when":{"type":"string"},"label":{"type":"string","maxLength":40}},"required":["amount"]}"#)
        .needs(|args, _ctx| async move {
            Ok(if arg_s(&args, "when").is_some_and(|w| !w.is_empty()) {
                None
            } else {
                Some(Ask::new("when", "When is it due? Like \"the 1st\" for monthly, or \"1 March\" for a yearly payment."))
            })
        })
        .fill(|need, answer, _args, _ctx| {
            if need == "when" && (day_of_month(answer).is_some() || js_re!(r"\d|jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec|next|end", "i").test(answer)) {
                Some(obj! { "when" => answer })
            } else {
                None
            }
        })
        .run(|args, ctx| async move {
            let period = arg_s(&args, "period").unwrap_or("monthly").to_string();
            let label = clean(arg_s(&args, "label").unwrap_or("rent")).to_lowercase();
            let Some(when) = arg_s(&args, "when") else { bail!("Cannot read properties of undefined (reading 'trim')") };
            let Some(nx) = next_from(when, &period, &ctx.user, ctx.now) else {
                bail!("I couldn't read a date in \"{when}\". When is your {label} due?");
            };
            let cur = norm_cur(arg_s(&args, "currency"), &ctx.user);
            let amount = arg_f(&args, "amount").unwrap_or(0.0);
            let old: Vec<i64> = rent_rows(&ctx.db, &ctx.user).await?.into_iter().filter(|r| r.label == label).map(|r| r.id).collect();
            if !old.is_empty() {
                ctx.db.query("UPDATE money_rent SET active=false WHERE id = ANY($1::int[])", params![old.clone()]).await?;
            }
            let r = ctx
                .db
                .one(
                    "INSERT INTO money_rent (user_id, label, amount, currency, period, day, next_on) VALUES ($1,$2,$3,$4,$5,$6,$7) RETURNING id, label, amount::text, currency, period, day, next_on::text",
                    params![ctx.user.id, label.as_str(), amount, cur.as_str(), period.as_str(), nx.day, nx.next.as_str()],
                )
                .await?
                .as_ref()
                .map(Rent::from_row)
                .ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'next_on')"))?;
            ensure_daily(&ctx.db, &ctx.user).await?;
            let when = match nx.day.filter(|d| *d != 0) {
                Some(day) if period == "monthly" => format!("due on the {} of each month; next on {}", ordinal(day), say_date(&r.next_on, &ctx.user, ctx.now)),
                _ => format!("due {}", say_date(&r.next_on, &ctx.user, ctx.now)),
            };
            let head = format!("{}, {} {}, {when}.", cap(&label), fmt(amount, &cur), per(&period));
            let tail = if period == "yearly" {
                format!(" {} I'll remind you 30 and 7 days before.", saving_target(&r, &ctx.user, ctx.now).unwrap_or_else(|| "null".into()))
            } else {
                format!(" I'll remind you 3 days before, and \"paid {label}\" logs it.")
            };
            Ok(ActionResult::reply(head + &tail).with_undo(json!({ "id": r.id, "old": old })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM money_rent WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            if p["old"].as_array().is_some_and(|a| !a.is_empty()) {
                ctx.db.query("UPDATE money_rent SET active=true WHERE id = ANY($1::int[]) AND user_id=$2", params![&p["old"], ctx.user.id]).await?;
            }
            Ok("Taken back.".to_string())
        })
}

fn rent_paid() -> Action {
    Action::new("rent.paid", 1, r#"Log that the person paid their rent (or mortgage, service charge), and move the countdown to the next due date."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"amount":{"type":"number","exclusiveMinimum":0},"currency":{"type":"string","maxLength":8},"label":{"type":"string"}}}"#)
        .run(|args, ctx| async move {
            let rows = rent_rows(&ctx.db, &ctx.user).await?;
            let r = arg_s(&args, "label").filter(|s| !s.is_empty()).and_then(|l| by_name(&rows, |r| &r.label, l)).or_else(|| rows.first()).cloned();
            let Some(r) = r else {
                return Ok(ActionResult::reply("I'm not keeping your rent yet. Say \"rent 1200 due on the 1st monthly\" and I'll count down to it."));
            };
            let arg_amount = arg_f(&args, "amount").filter(|a| *a != 0.0 && !a.is_nan());
            let amount = arg_f(&args, "amount").unwrap_or_else(|| js_number(&r.amount));
            let cur = if arg_amount.is_some() { norm_cur(Some(arg_s(&args, "currency").unwrap_or(&r.currency)), &ctx.user) } else { r.currency.clone() };
            let pay = ctx
                .db
                .one(
                    "INSERT INTO money_rent_paid (user_id, rent_id, amount, currency, for_on, paid_at) VALUES ($1,$2,$3,$4,$5,$6) RETURNING id",
                    params![ctx.user.id, r.id, amount, cur.as_str(), r.next_on.as_str(), ctx.now],
                )
                .await?;
            let next = add_period(&r.next_on, &r.period, r.day);
            ctx.db.query("UPDATE money_rent SET next_on=$2 WHERE id=$1", params![r.id, next.as_str()]).await?;
            let short = if amount < js_number(&r.amount) && cur == r.currency {
                format!(" That's {} short of the usual; tell me if the rest is coming.", fmt(js_number(&r.amount) - amount, &cur))
            } else {
                String::new()
            };
            Ok(ActionResult::reply(format!("{} paid, {}, logged. Next due {}.{short}", cap(&r.label), fmt(amount, &cur), say_date(&next, &ctx.user, ctx.now)))
                .with_undo(json!({ "id": r.id, "pay": returned_id(pay)?, "prev": r.next_on })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM money_rent_paid WHERE id=$1 AND user_id=$2", params![&p["pay"], ctx.user.id]).await?;
            ctx.db.query("UPDATE money_rent SET next_on=$2 WHERE id=$1 AND user_id=$3", params![&p["id"], &p["prev"], ctx.user.id]).await?;
            Ok("Payment taken off; the countdown is back.".to_string())
        })
}

fn rent_show() -> Action {
    Action::new("rent.show", 1, r#"When the person's rent (or other home payment) is next due, how long until then, the saving target for yearly rent, and when they last paid."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .run(|_a, ctx| async move {
            let rows = rent_rows(&ctx.db, &ctx.user).await?;
            if rows.is_empty() {
                return Ok(ActionResult::reply("I'm not keeping your rent yet. Say \"rent 1200 due on the 1st monthly\", or \"rent 1.8m due 1 March yearly\"."));
            }
            let mut out: Vec<String> = Vec::new();
            for r in &rows {
                let d = days_until(&r.next_on, &ctx.user, ctx.now);
                let last = ctx.db.one("SELECT paid_at, amount::text, currency FROM money_rent_paid WHERE rent_id=$1 ORDER BY id DESC LIMIT 1", params![r.id]).await?;
                let last_line = match last {
                    Some(l) => {
                        let paid = iso(&l.time("paid_at").unwrap_or_else(|| from_ms(0)));
                        format!(" Last paid {}.", say_date(&js_slice(&paid, 0, Some(10)), &ctx.user, ctx.now))
                    }
                    None => String::new(),
                };
                let due = if d < 0 {
                    format!("was due {}; say \"paid {}\" once it's sorted", say_date(&r.next_on, &ctx.user, ctx.now), r.label)
                } else {
                    format!("next due {}, {}", say_date(&r.next_on, &ctx.user, ctx.now), say_in(d))
                };
                let target = match saving_target(r, &ctx.user, ctx.now) {
                    Some(t) if d >= 0 => format!(" {t}"),
                    _ => String::new(),
                };
                out.push(format!("{}: {} {}, {due}.{last_line}{target}", cap(&r.label), fmt_s(&r.amount, &r.currency), per(&r.period)));
            }
            Ok(ActionResult::reply(out.join("\n")))
        })
}

/* ================= tax year ================= */

fn authority(c: &str) -> Option<&'static str> {
    Some(match c {
        "NG" => "the Federal Inland Revenue Service (FIRS), or your state's Internal Revenue Service",
        "GH" => "the Ghana Revenue Authority",
        "KE" => "the Kenya Revenue Authority on iTax",
        "ZA" => "SARS",
        "UG" => "the Uganda Revenue Authority",
        "TZ" => "the Tanzania Revenue Authority",
        "RW" => "the Rwanda Revenue Authority",
        "EG" => "the Egyptian Tax Authority",
        "MA" => "the Direction Générale des Impôts",
        "SN" => "the Direction Générale des Impôts et des Domaines",
        "CI" => "the Direction Générale des Impôts",
        "CM" => "the Direction Générale des Impôts",
        "GA" => "the Direction Générale des Impôts",
        "GB" => "HMRC on GOV.UK",
        "IE" => "Revenue (revenue.ie)",
        "US" => "the IRS, plus your state's tax department",
        "CA" => "the Canada Revenue Agency",
        "AU" => "the Australian Taxation Office",
        "NZ" => "Inland Revenue",
        "IN" => "the Income Tax Department's e-filing portal",
        "PK" => "the Federal Board of Revenue",
        "BD" => "the National Board of Revenue",
        "DE" => "your Finanzamt (ELSTER)",
        "FR" => "impots.gouv.fr",
        "ES" => "the Agencia Tributaria",
        "IT" => "the Agenzia delle Entrate",
        "NL" => "the Belastingdienst",
        "BE" => "SPF Finances (MyMinfin)",
        "PT" => "the Portal das Finanças",
        "BR" => "the Receita Federal",
        "MX" => "the SAT",
        "AR" => "AFIP",
        "CO" => "the DIAN",
        "JP" => "the National Tax Agency",
        "KR" => "the National Tax Service",
        "SG" => "IRAS",
        "MY" => "LHDN (Inland Revenue Board)",
        "PH" => "the BIR",
        "ID" => "the Direktorat Jenderal Pajak",
        "AE" => "the Federal Tax Authority",
        "SA" => "ZATCA",
        "TR" => "the Gelir İdaresi Başkanlığı",
        "PL" => "the Krajowa Administracja Skarbowa",
        "SE" => "Skatteverket",
        "NO" => "Skatteetaten",
        "DK" => "Skattestyrelsen",
        "CH" => "your canton's tax office",
        _ => return None,
    })
}
fn authority_for(c: Option<&str>) -> &'static str {
    c.filter(|c| !c.is_empty()).and_then(authority).unwrap_or("your country's official tax authority")
}
fn alias(t: &str) -> Option<&'static str> {
    Some(match t {
        "uk" => "GB",
        "great britain" => "GB",
        "england" => "GB",
        "scotland" => "GB",
        "wales" => "GB",
        "northern ireland" => "GB",
        "usa" => "US",
        "us" => "US",
        "america" => "US",
        "united states of america" => "US",
        "uae" => "AE",
        "emirates" => "AE",
        "ivory coast" => "CI",
        "drc" => "CD",
        "dr congo" => "CD",
        "holland" => "NL",
        "south korea" => "KR",
        "korea" => "KR",
        "russia" => "RU",
        "the netherlands" => "NL",
        "czech republic" => "CZ",
        _ => return None,
    })
}

/// `new Intl.DisplayNames(["en"], { type: "region" }).of(code)` for every two-letter code from AA to ZZ that has a
/// name of its own, in that order (Node 24, ICU as shipped). Codes it doesn't know name themselves.
const REGIONS: &[(&str, &str)] = &[
    ("AC", "Ascension Island"), ("AD", "Andorra"), ("AE", "United Arab Emirates"), ("AF", "Afghanistan"),
    ("AG", "Antigua & Barbuda"), ("AI", "Anguilla"), ("AL", "Albania"), ("AM", "Armenia"), ("AN", "Curaçao"),
    ("AO", "Angola"), ("AQ", "Antarctica"), ("AR", "Argentina"), ("AS", "American Samoa"), ("AT", "Austria"),
    ("AU", "Australia"), ("AW", "Aruba"), ("AX", "Åland Islands"), ("AZ", "Azerbaijan"),
    ("BA", "Bosnia & Herzegovina"), ("BB", "Barbados"), ("BD", "Bangladesh"), ("BE", "Belgium"),
    ("BF", "Burkina Faso"), ("BG", "Bulgaria"), ("BH", "Bahrain"), ("BI", "Burundi"), ("BJ", "Benin"),
    ("BL", "St. Barthélemy"), ("BM", "Bermuda"), ("BN", "Brunei"), ("BO", "Bolivia"),
    ("BQ", "Caribbean Netherlands"), ("BR", "Brazil"), ("BS", "Bahamas"), ("BT", "Bhutan"),
    ("BU", "Myanmar (Burma)"), ("BV", "Bouvet Island"), ("BW", "Botswana"), ("BY", "Belarus"), ("BZ", "Belize"),
    ("CA", "Canada"), ("CC", "Cocos (Keeling) Islands"), ("CD", "Congo - Kinshasa"),
    ("CF", "Central African Republic"), ("CG", "Congo - Brazzaville"), ("CH", "Switzerland"),
    ("CI", "Côte d’Ivoire"), ("CK", "Cook Islands"), ("CL", "Chile"), ("CM", "Cameroon"), ("CN", "China"),
    ("CO", "Colombia"), ("CP", "Clipperton Island"), ("CQ", "Sark"), ("CR", "Costa Rica"), ("CS", "Serbia"),
    ("CU", "Cuba"), ("CV", "Cape Verde"), ("CW", "Curaçao"), ("CX", "Christmas Island"), ("CY", "Cyprus"),
    ("CZ", "Czechia"), ("DD", "Germany"), ("DE", "Germany"), ("DG", "Diego Garcia"), ("DJ", "Djibouti"),
    ("DK", "Denmark"), ("DM", "Dominica"), ("DO", "Dominican Republic"), ("DY", "Benin"), ("DZ", "Algeria"),
    ("EA", "Ceuta & Melilla"), ("EC", "Ecuador"), ("EE", "Estonia"), ("EG", "Egypt"), ("EH", "Western Sahara"),
    ("ER", "Eritrea"), ("ES", "Spain"), ("ET", "Ethiopia"), ("EU", "European Union"), ("EZ", "Eurozone"),
    ("FI", "Finland"), ("FJ", "Fiji"), ("FK", "Falkland Islands"), ("FM", "Micronesia"), ("FO", "Faroe Islands"),
    ("FR", "France"), ("FX", "France"), ("GA", "Gabon"), ("GB", "United Kingdom"), ("GD", "Grenada"),
    ("GE", "Georgia"), ("GF", "French Guiana"), ("GG", "Guernsey"), ("GH", "Ghana"), ("GI", "Gibraltar"),
    ("GL", "Greenland"), ("GM", "Gambia"), ("GN", "Guinea"), ("GP", "Guadeloupe"), ("GQ", "Equatorial Guinea"),
    ("GR", "Greece"), ("GS", "South Georgia & South Sandwich Islands"), ("GT", "Guatemala"), ("GU", "Guam"),
    ("GW", "Guinea-Bissau"), ("GY", "Guyana"), ("HK", "Hong Kong SAR China"), ("HM", "Heard & McDonald Islands"),
    ("HN", "Honduras"), ("HR", "Croatia"), ("HT", "Haiti"), ("HU", "Hungary"), ("HV", "Burkina Faso"),
    ("IC", "Canary Islands"), ("ID", "Indonesia"), ("IE", "Ireland"), ("IL", "Israel"), ("IM", "Isle of Man"),
    ("IN", "India"), ("IO", "British Indian Ocean Territory"), ("IQ", "Iraq"), ("IR", "Iran"), ("IS", "Iceland"),
    ("IT", "Italy"), ("JE", "Jersey"), ("JM", "Jamaica"), ("JO", "Jordan"), ("JP", "Japan"), ("KE", "Kenya"),
    ("KG", "Kyrgyzstan"), ("KH", "Cambodia"), ("KI", "Kiribati"), ("KM", "Comoros"), ("KN", "St. Kitts & Nevis"),
    ("KP", "North Korea"), ("KR", "South Korea"), ("KW", "Kuwait"), ("KY", "Cayman Islands"), ("KZ", "Kazakhstan"),
    ("LA", "Laos"), ("LB", "Lebanon"), ("LC", "St. Lucia"), ("LI", "Liechtenstein"), ("LK", "Sri Lanka"),
    ("LR", "Liberia"), ("LS", "Lesotho"), ("LT", "Lithuania"), ("LU", "Luxembourg"), ("LV", "Latvia"),
    ("LY", "Libya"), ("MA", "Morocco"), ("MC", "Monaco"), ("MD", "Moldova"), ("ME", "Montenegro"),
    ("MF", "St. Martin"), ("MG", "Madagascar"), ("MH", "Marshall Islands"), ("MK", "North Macedonia"),
    ("ML", "Mali"), ("MM", "Myanmar (Burma)"), ("MN", "Mongolia"), ("MO", "Macao SAR China"),
    ("MP", "Northern Mariana Islands"), ("MQ", "Martinique"), ("MR", "Mauritania"), ("MS", "Montserrat"),
    ("MT", "Malta"), ("MU", "Mauritius"), ("MV", "Maldives"), ("MW", "Malawi"), ("MX", "Mexico"), ("MY", "Malaysia"),
    ("MZ", "Mozambique"), ("NA", "Namibia"), ("NC", "New Caledonia"), ("NE", "Niger"), ("NF", "Norfolk Island"),
    ("NG", "Nigeria"), ("NH", "Vanuatu"), ("NI", "Nicaragua"), ("NL", "Netherlands"), ("NO", "Norway"),
    ("NP", "Nepal"), ("NR", "Nauru"), ("NU", "Niue"), ("NZ", "New Zealand"), ("OM", "Oman"), ("PA", "Panama"),
    ("PE", "Peru"), ("PF", "French Polynesia"), ("PG", "Papua New Guinea"), ("PH", "Philippines"),
    ("PK", "Pakistan"), ("PL", "Poland"), ("PM", "St. Pierre & Miquelon"), ("PN", "Pitcairn Islands"),
    ("PR", "Puerto Rico"), ("PS", "Palestinian Territories"), ("PT", "Portugal"), ("PW", "Palau"),
    ("PY", "Paraguay"), ("QA", "Qatar"), ("QO", "Outlying Oceania"), ("RE", "Réunion"), ("RH", "Zimbabwe"),
    ("RO", "Romania"), ("RS", "Serbia"), ("RU", "Russia"), ("RW", "Rwanda"), ("SA", "Saudi Arabia"),
    ("SB", "Solomon Islands"), ("SC", "Seychelles"), ("SD", "Sudan"), ("SE", "Sweden"), ("SG", "Singapore"),
    ("SH", "St. Helena"), ("SI", "Slovenia"), ("SJ", "Svalbard & Jan Mayen"), ("SK", "Slovakia"),
    ("SL", "Sierra Leone"), ("SM", "San Marino"), ("SN", "Senegal"), ("SO", "Somalia"), ("SR", "Suriname"),
    ("SS", "South Sudan"), ("ST", "São Tomé & Príncipe"), ("SU", "Russia"), ("SV", "El Salvador"),
    ("SX", "Sint Maarten"), ("SY", "Syria"), ("SZ", "Eswatini"), ("TA", "Tristan da Cunha"),
    ("TC", "Turks & Caicos Islands"), ("TD", "Chad"), ("TF", "French Southern Territories"), ("TG", "Togo"),
    ("TH", "Thailand"), ("TJ", "Tajikistan"), ("TK", "Tokelau"), ("TL", "Timor-Leste"), ("TM", "Turkmenistan"),
    ("TN", "Tunisia"), ("TO", "Tonga"), ("TP", "Timor-Leste"), ("TR", "Türkiye"), ("TT", "Trinidad & Tobago"),
    ("TV", "Tuvalu"), ("TW", "Taiwan"), ("TZ", "Tanzania"), ("UA", "Ukraine"), ("UG", "Uganda"),
    ("UK", "United Kingdom"), ("UM", "U.S. Outlying Islands"), ("UN", "United Nations"), ("US", "United States"),
    ("UY", "Uruguay"), ("UZ", "Uzbekistan"), ("VA", "Vatican City"), ("VC", "St. Vincent & Grenadines"),
    ("VD", "Vietnam"), ("VE", "Venezuela"), ("VG", "British Virgin Islands"), ("VI", "U.S. Virgin Islands"),
    ("VN", "Vietnam"), ("VU", "Vanuatu"), ("WF", "Wallis & Futuna"), ("WS", "Samoa"), ("XA", "Pseudo-Accents"),
    ("XB", "Pseudo-Bidi"), ("XK", "Kosovo"), ("YD", "Yemen"), ("YE", "Yemen"), ("YT", "Mayotte"), ("YU", "Serbia"),
    ("ZA", "South Africa"), ("ZM", "Zambia"), ("ZR", "Congo - Kinshasa"), ("ZW", "Zimbabwe"),
    ("ZZ", "Unknown Region"),
];
/// name (lowercase) → code, the first code to claim a name keeping it, in AA..ZZ order.
static NAMES: LazyLock<Vec<(String, &'static str)>> = LazyLock::new(|| {
    let mut v: Vec<(String, &'static str)> = Vec::new();
    for (code, name) in REGIONS {
        let n = name.to_lowercase();
        if n != code.to_lowercase() && !v.iter().any(|(k, _)| *k == n) {
            v.push((n, code));
        }
    }
    v
});
/// Any country, by name or two-letter code, from the runtime's own list of regions.
pub fn country_code(text: &str) -> Option<String> {
    let t = js_re!(r"[.!]$").replace(&js_re!(r"^the\s+").replace(&js_trim(text).to_lowercase(), ""), "");
    if let Some(a) = alias(&t) {
        return Some(a.to_string());
    }
    if js_re!(r"^[a-z]{2}$").test(&t) {
        let up = t.to_uppercase();
        return if NAMES.iter().any(|(_, c)| *c == up) { Some(up) } else { None };
    }
    if let Some((_, c)) = NAMES.iter().find(|(n, _)| *n == t) {
        return Some(c.to_string());
    }
    NAMES.iter().find(|(n, _)| n.starts_with(&t) && js_len(&t) >= 4).map(|(_, c)| c.to_string())
}
fn country_name(c: &str) -> String {
    REGIONS.iter().find(|(code, _)| *code == c).map(|(_, n)| n.to_string()).unwrap_or_else(|| c.to_string())
}

/// `user.prefs.moneyTax ?? {}`: deadline?, yearStart?, askedCountry?
fn tax_prefs(user: &User) -> Map<String, Value> {
    match user.pref("moneyTax") {
        Value::Object(m) => m.clone(),
        _ => Map::new(),
    }
}
fn next_of_month_day(md: &str, today: &str) -> String {
    let y = dt(today).year();
    let mut d = NaiveDate::parse_from_str(&format!("{y}-{md}"), "%Y-%m-%d")
        .ok()
        .or_else(|| NaiveDate::parse_from_str(&format!("{y}-{}28", js_slice(md, 0, Some(3))), "%Y-%m-%d").ok())
        .unwrap_or_default();
    if iso_day(d).as_str() < today {
        d = d.checked_add_months(Months::new(12)).unwrap_or(d);
    }
    iso_day(d)
}
fn tax_year_start(user: &User, today: &str) -> String {
    let tp = tax_prefs(user);
    let md = tp.get("yearStart").and_then(Value::as_str).unwrap_or("01-01");
    let y = dt(today).year();
    let d = format!("{y}-{md}");
    if d.as_str() <= today { d } else { format!("{}-{md}", y - 1) }
}
fn day_month(iso: &str) -> String {
    dt(iso).format("%-d %B").to_string()
}
async fn country_note(ctx: &mut Ctx) -> Result<String> {
    let c = ctx.user.pref("country").as_str().map(str::to_uppercase).filter(|c| !c.is_empty());
    if let Some(c) = c {
        return Ok(format!(" I don't give tax advice; {} has the official rules.", authority_for(Some(&c))));
    }
    let mut tp = tax_prefs(&ctx.user);
    if tp.get("askedCountry").is_some_and(truthy) {
        return Ok(format!(" I don't give tax advice; {} has the official rules.", authority_for(country_of(&ctx.user).as_deref())));
    }
    tp.insert("askedCountry".into(), json!(true));
    set_prefs(ctx, obj! { "moneyTax" => tp }).await?;
    Ok(" I don't give tax advice, but I can point you to the right official site: which country do you file in? Say \"I file taxes in Kenya\", for example.".to_string())
}

fn tax_deadline() -> Action {
    Action::new("tax.deadline", 1, r#"Set the person's own tax filing deadline ('when', e.g. '31 January'); I remind them 30 and 7 days before, every year. Never tax advice."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"when":{"type":"string","minLength":2}},"required":["when"]}"#)
        .run(|args, mut ctx| async move {
            let when = arg_s(&args, "when").unwrap_or("");
            let Some(d) = parse_day(when, &ctx.user, ctx.now) else {
                bail!("I couldn't read a date in \"{when}\". When is your tax deadline?");
            };
            let tp = tax_prefs(&ctx.user);
            let md = js_slice(&d, 5, None);
            let mut next_tp = tp.clone();
            next_tp.insert("deadline".into(), json!(md));
            set_prefs(&mut ctx, obj! { "moneyTax" => next_tp }).await?;
            ensure_daily(&ctx.db, &ctx.user).await?;
            let next = next_of_month_day(&md, &today_of(&ctx.user, ctx.now));
            let head = format!("Your tax deadline: {}, {}. I'll remind you 30 and 7 days before.", day_month(&next), say_in(days_until(&next, &ctx.user, ctx.now)));
            let note = country_note(&mut ctx).await?;
            Ok(ActionResult::reply(format!("{head}{note}")).with_undo(json!({ "prev": tp })))
        })
        .undo(|p, mut ctx| async move {
            set_prefs(&mut ctx, obj! { "moneyTax" => p.get("prev").cloned().unwrap_or(Value::Null) }).await?;
            Ok("Tax deadline taken back.".to_string())
        })
}

fn tax_year() -> Action {
    Action::new("tax.year", 1, r#"Set when the person's tax year starts ('when', e.g. '6 April' or '1 July'), so 'my income this year' counts the right months."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"when":{"type":"string","minLength":2}},"required":["when"]}"#)
        .run(|args, mut ctx| async move {
            let when = arg_s(&args, "when").unwrap_or("");
            let Some(d) = parse_day(when, &ctx.user, ctx.now) else {
                bail!("I couldn't read a date in \"{when}\". When does your tax year start?");
            };
            let tp = tax_prefs(&ctx.user);
            let mut next_tp = tp.clone();
            next_tp.insert("yearStart".into(), json!(js_slice(&d, 5, None)));
            set_prefs(&mut ctx, obj! { "moneyTax" => next_tp }).await?;
            Ok(ActionResult::reply(format!("Your tax year starts {}. \"my income this year\" counts from there.", day_month(&d))).with_undo(json!({ "prev": tp })))
        })
        .undo(|p, mut ctx| async move {
            set_prefs(&mut ctx, obj! { "moneyTax" => p.get("prev").cloned().unwrap_or(Value::Null) }).await?;
            Ok("Taken back.".to_string())
        })
}

fn tax_country() -> Action {
    Action::new("tax.country", 1, r#"Set the country the person files taxes in (any country, by name or two-letter code), so I can point to its official tax authority. Also sets their home country."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"country":{"type":"string","minLength":2,"maxLength":60}},"required":["country"]}"#)
        .run(|args, mut ctx| async move {
            let typed = arg_s(&args, "country").unwrap_or("");
            let Some(c) = country_code(typed) else {
                bail!("I don't know a country called \"{typed}\". Try its full name, like \"Kenya\" or \"United Kingdom\".");
            };
            let prev = ctx.user.pref("country").clone();
            set_prefs(&mut ctx, obj! { "country" => c.as_str() }).await?;
            let cur = if ctx.user.pref("currency").is_string() {
                String::new()
            } else {
                format!(" Amounts without a currency are in {} now; say \"my currency is ...\" to change that.", user_currency(&ctx.user))
            };
            Ok(ActionResult::reply(format!("{}. For the rules themselves, {} is the official source.{cur}", country_name(&c), authority_for(Some(&c)))).with_undo(json!({ "prev": prev })))
        })
        .undo(|p, mut ctx| async move {
            if truthy(&p["prev"]) {
                set_prefs(&mut ctx, obj! { "country" => &p["prev"] }).await?;
            } else {
                ctx.db.query("UPDATE users SET prefs = prefs - 'country' WHERE id=$1", params![ctx.user.id]).await?;
                ctx.user.prefs.remove("country");
            }
            Ok("Country taken back.".to_string())
        })
}

fn crypto_source() -> &'static crate::js::JsRegex {
    js_re!(r"stak|airdrop|mining|mined|defi|yield|validator|liquidity|lp\b|nft|trading", "i")
}
fn income_log() -> Action {
    Action::new("tax.income_log", 1, r#"Log income for the person's own tax-year record (freelance work, crypto earnings, side jobs): 'amount', 'source' (client or where it came from), optional 'kind' freelance, crypto or other, optional 'when'."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"amount":{"type":"number","exclusiveMinimum":0},"currency":{"type":"string","maxLength":8},"source":{"type":"string","maxLength":80},"kind":{"type":"string","enum":["freelance","crypto","salary","other"]},"when":{"type":"string"}},"required":["amount"]}"#)
        .run(|args, ctx| async move {
            let cur = norm_cur(arg_s(&args, "currency"), &ctx.user);
            let on = arg_s(&args, "when").filter(|s| !s.is_empty()).and_then(|w| parse_day(w, &ctx.user, ctx.now)).unwrap_or_else(|| today_of(&ctx.user, ctx.now));
            let source = arg_s(&args, "source").filter(|s| !s.is_empty()).map(|s| cap(&clean(s)));
            let kind = arg_s(&args, "kind").map(str::to_string).unwrap_or_else(|| {
                if is_crypto(&cur) || source.as_deref().is_some_and(|s| !s.is_empty() && crypto_source().test(s)) { "crypto".into() } else { "freelance".into() }
            });
            let amount = arg_f(&args, "amount").unwrap_or(0.0);
            let r = ctx.db.one("INSERT INTO money_income (user_id, amount, currency, source, kind, earned_on) VALUES ($1,$2,$3,$4,$5,$6) RETURNING id", params![ctx.user.id, amount, cur.as_str(), source.clone(), kind.as_str(), on.as_str()]).await?;
            let since = tax_year_start(&ctx.user, &today_of(&ctx.user, ctx.now));
            let tot = ctx.db.query("SELECT sum(amount)::text AS amount, currency FROM money_income WHERE user_id=$1 AND earned_on >= $2 AND currency=$3 GROUP BY currency", params![ctx.user.id, since.as_str(), cur.as_str()]).await?;
            Ok(ActionResult::reply(format!(
                "{}{}, logged. {} so far this tax year. \"my income this year\" shows it all.",
                fmt(amount, &cur),
                source.as_deref().map(|s| format!(" from {s}")).unwrap_or_default(),
                totals_rows(&tot)
            ))
            .with_undo(json!({ "id": returned_id(r)? })))
        })
        .undo(|p, ctx| async move {
            ctx.db.query("DELETE FROM money_income WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Taken off the income log.".to_string())
        })
}

fn income_summary() -> Action {
    Action::new("tax.income_summary", 1, r#"The person's logged income this tax year: totals per currency, split freelance and crypto, and the biggest sources. Their own record, not tax advice."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .run(|_a, ctx| async move {
            let today = today_of(&ctx.user, ctx.now);
            let since = tax_year_start(&ctx.user, &today);
            let rows = ctx.db.query("SELECT amount::text, currency, source, kind FROM money_income WHERE user_id=$1 AND earned_on >= $2 ORDER BY earned_on", params![ctx.user.id, since.as_str()]).await?;
            if rows.is_empty() {
                return Ok(ActionResult::reply(format!("Nothing logged since {}. Say \"log income 2000 from Acme\" whenever money comes in.", day_month(&since))));
            }
            let mut lines = vec![format!("Since {}: {}, across {}.", day_month(&since), totals_rows(&rows), plural(rows.len() as i64, "payment"))];
            let mut kinds: Vec<String> = Vec::new();
            for r in &rows {
                let k = r.string("kind");
                if !kinds.contains(&k) {
                    kinds.push(k);
                }
            }
            if kinds.len() > 1 {
                for k in &kinds {
                    let of: Vec<Row> = rows.iter().filter(|r| r.string("kind") == *k).cloned().collect();
                    lines.push(format!("- {}: {}", cap(k), totals_rows(&of)));
                }
            }
            let mut by: Vec<(String, f64, String)> = Vec::new();
            for r in &rows {
                let Some(source) = r.str("source").filter(|s| !s.is_empty()) else { continue };
                let cur = r.string("currency");
                let k = format!("{source}|{cur}");
                match by.iter_mut().find(|(key, _, _)| *key == k) {
                    Some(e) => {
                        e.1 += r.num("amount");
                        e.2 = cur;
                    }
                    None => by.push((k, 0.0 + r.num("amount"), cur)),
                }
            }
            by.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
            let top: Vec<String> = by.iter().take(3).map(|(k, amount, cur)| format!("{} ({})", k.split('|').next().unwrap_or(""), fmt(*amount, cur))).collect();
            if !top.is_empty() {
                lines.push(format!("Biggest: {}.", top.join(", ")));
            }
            let c = match ctx.user.pref("country") {
                Value::String(s) => Some(s.clone()),
                _ => country_of(&ctx.user),
            };
            lines.push(format!("It's your own record, not tax advice; {} has the rules on what to declare.", authority_for(c.as_deref())));
            Ok(ActionResult::reply(lines.join("\n")))
        })
}

/* ---------------- words → actions ---------------- */

const NOT_SUB: &str = "(?!(?:rent|my rent|house rent|mortgage|i|i'm|im|we|debt|loan|invoice|income|salary|log|add debt|new debt|debt:)\\b)";
const KNOWN: &str = "netflix|spotify|apple music|apple tv\\+?|apple one|icloud\\+?|youtube premium|youtube music|youtube tv|disney\\+|disney plus|amazon prime|prime video|hbo max|hulu|paramount\\+|peacock|showmax|dstv|gotv|startimes|canal\\+|deezer|tidal|boomplay|audiomack|anghami|crunchyroll|chatgpt(?: plus)?|claude(?: pro)?|github copilot|google one|microsoft 365|office 365|xbox game pass|game pass|playstation plus|ps plus|nintendo switch online|duolingo(?: plus)?|headspace|strava|peloton|canva(?: pro)?|adobe(?: creative cloud)?|dropbox|notion|figma|zoom|linkedin premium|patreon|audible|kindle unlimited|starlink|nordvpn|nord vpn|expressvpn|surfshark|uber one|bolt plus|glovo prime|jumia prime|careem plus|deliveroo plus|gym membership|(?:the |my )?gym";
fn sub_args(name: &str, a: &str, p: Option<&str>, when: Option<&str>) -> Map<String, Value> {
    let mut m = obj! { "name" => name };
    spread_amt(&mut m, amt(a));
    if let Some(p) = period_of(p) {
        m.insert("period".into(), json!(p));
    }
    if let Some(w) = when.filter(|s| !s.is_empty()) {
        m.insert("when".into(), json!(w));
    }
    m
}

/// Added after the documents rules (see index.ts): "Netflix renews on the 3rd" with no amount updates a kept subscription.
pub fn sub_renew_rule() {
    add_rules(vec![rule(
        re(&format!("{NOT_SUB}(?:my\\s+)?(.{{1,40}}?)\\s+(?:subscription\\s+)?(?:renews|renewal is|bills me|charges me)\\s+(?:on\\s+)?(?:every\\s+)?{DATEISH}")),
        |m| Some(Intent::new("sub.add", obj! { "name" => m.s(1), "when" => m.s(2) })),
    )]);
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    // One TypeScript addSchema call with four statements; applied statement by statement either way.
    add_schema("CREATE TABLE IF NOT EXISTS money_subs (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), name TEXT NOT NULL, amount NUMERIC NOT NULL, currency TEXT NOT NULL, period TEXT NOT NULL DEFAULT 'monthly', day INT, next_on DATE, active BOOLEAN NOT NULL DEFAULT true, cancelled_at TIMESTAMPTZ, created_at TIMESTAMPTZ DEFAULT now())");
    add_schema("CREATE TABLE IF NOT EXISTS money_rent (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), label TEXT NOT NULL DEFAULT 'rent', amount NUMERIC NOT NULL, currency TEXT NOT NULL, period TEXT NOT NULL, day INT, next_on DATE NOT NULL, active BOOLEAN NOT NULL DEFAULT true, created_at TIMESTAMPTZ DEFAULT now())");
    add_schema("CREATE TABLE IF NOT EXISTS money_rent_paid (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), rent_id INT NOT NULL REFERENCES money_rent(id), amount NUMERIC NOT NULL, currency TEXT NOT NULL, for_on DATE NOT NULL, paid_at TIMESTAMPTZ DEFAULT now())");
    add_schema("CREATE TABLE IF NOT EXISTS money_income (id SERIAL PRIMARY KEY, user_id INT NOT NULL REFERENCES users(id), amount NUMERIC NOT NULL, currency TEXT NOT NULL, source TEXT, kind TEXT NOT NULL DEFAULT 'income', earned_on DATE NOT NULL, created_at TIMESTAMPTZ DEFAULT now())");

    crate::policy::registry::register(vec![
        sub_add(), sub_list(), sub_cancel_help(), sub_cancelled(), rent_set(), rent_paid(), rent_show(), tax_deadline(), tax_year(), tax_country(), income_log(),
        income_summary(),
    ]);
    add_photo_action("sub.add");

    let amt_s = amt_source();
    add_rules(vec![
        // rent first, so "rent 1200 monthly" is never read as a subscription
        rule(
            re(&format!("(?:my\\s+)?(rent|house rent|mortgage|service charge|home loan)(?:\\s+is)?\\s+{amt_s}(?:\\s*(?:a\\s+|per\\s+|every\\s+|\\/\\s*)?{PERIOD})?,?(?:\\s+(?:and\\s+)?(?:it'?s\\s+)?(?:due|payable|paid))?(?:\\s+(?:on\\s+)?(?:the\\s+)?(.+?))?(?:,?\\s*(?:a\\s+|per\\s+|every\\s+)?{PERIOD})?")),
            |m| {
                let p = period_of(m.get(3).or(m.get(5)));
                let mut a = obj! { "label" => m.str(1).to_lowercase() };
                spread_amt(&mut a, amt(m.str(2)));
                if let Some(p) = p.filter(|p| *p == "yearly" || *p == "monthly") {
                    a.insert("period".into(), json!(p));
                }
                if let Some(w) = m.get(4).filter(|s| !s.is_empty()) {
                    a.insert("when".into(), json!(w));
                }
                Some(Intent::new("rent.set", a))
            },
        ),
        rule(
            re(&format!("(?:i\\s+(?:just\\s+|have\\s+|'ve\\s+)?)?paid\\s+(?:the\\s+|my\\s+|this month'?s\\s+|this year'?s\\s+)?(rent|mortgage|service charge)(?:\\s+{amt_s})?(?:\\s+(?:today|this month|for (?:this|the) month))?|(?:my\\s+|the\\s+)?(rent|mortgage)(?:'s| is)?\\s+paid")),
            |m| {
                let mut a = Map::new();
                if let Some(x) = m.get(2).filter(|s| !s.is_empty()) {
                    spread_amt(&mut a, amt(x));
                }
                a.insert("label".into(), json!(m.get(1).or(m.get(3)).unwrap_or("").to_lowercase()));
                Some(Intent::new("rent.paid", a))
            },
        ),
        rule(re("(?:my\\s+)?(?:rent|mortgage)(?:\\s+countdown)?|when(?:'s| is)\\s+(?:my\\s+|the\\s+)?(?:rent|mortgage)\\s+due\\??|how long (?:until|till) (?:my )?rent(?: is due)?\\??"), |_| Some(Intent::bare("rent.show"))),

        // subscriptions with an amount
        rule(
            re(&format!("{NOT_SUB}(?:my\\s+)?(.{{1,40}}?)\\s+(?:subscription\\s+|sub\\s+|plan\\s+|membership\\s+)?(?:is\\s+|costs?\\s+)?{amt_s}\\s*(?:a\\s+|per\\s+|every\\s+|\\/\\s*)?{PERIOD}(?:,?\\s+(?:and\\s+)?(?:it\\s+)?(?:renews|renewing|billed|charged|due|bills|comes out|goes out|on)(?:\\s+(?:on|every))?\\s+(.+))?")),
            |m| Some(Intent::new("sub.add", sub_args(m.str(1), m.str(2), m.get(3), m.get(4)))),
        ),
        rule(re(&format!("{NOT_SUB}(?:my\\s+)?(.{{1,40}}?)\\s+(?:subscription\\s+)?{PERIOD}\\s+{amt_s}(?:,?\\s+(?:renews\\s+|renewing\\s+|due\\s+|billed\\s+)?(?:on\\s+)?(.+))?")), |m| {
            Some(Intent::new("sub.add", sub_args(m.str(1), m.str(3), m.get(2), m.get(4))))
        }),
        rule(re("(?:my |list my |show my |all my )?(?:subscriptions|subs)|what am i subscribed to\\??|how much (?:do i spend|am i paying|do i pay) (?:on|for) subscriptions(?: a month)?\\??"), |_| Some(Intent::bare("sub.list"))),
        rule(
            re(&format!("(?:how (?:do i|to|can i)\\s+)?cancel\\s+(?:my\\s+)?({KNOWN})(?:\\s+(?:subscription|membership|plan|account))?\\??|(?:how (?:do i|to|can i)\\s+)?cancel\\s+(?:my\\s+|the\\s+)?(.{{1,40}}?)\\s+(?:subscription|membership)\\??|(?:how (?:do i|to|can i)\\s+)?unsubscribe from\\s+(?:my\\s+)?(.{{1,40}}?)\\??")),
            |m| Some(Intent::new("sub.cancel_help", obj! { "name" => m.s(1).or(m.s(2)).or(m.s(3)) })),
        ),
        rule(
            re(&format!("i(?:'ve| have| just)?\\s+(?:cancell?ed|stopped|ended|unsubscribed from|got rid of)\\s+(?:my\\s+)?({KNOWN})(?:\\s+(?:subscription|membership|plan))?|i(?:'ve| have| just)?\\s+(?:cancell?ed|stopped|ended)\\s+(?:my\\s+|the\\s+)?(.{{1,40}}?)\\s+(?:subscription|membership)")),
            |m| Some(Intent::new("sub.cancelled", obj! { "name" => m.s(1).or(m.s(2)) })),
        ),

        // tax
        rule(
            re("(?:my\\s+)?tax(?:es)?\\s+(?:return\\s+)?(?:deadline|filing deadline|due date|return is due|are due|is due)\\s+(?:is\\s+)?(?:on\\s+|by\\s+)?(.+)|i\\s+(?:have\\s+to|need\\s+to|must)\\s+file\\s+(?:my\\s+)?tax(?:es| return)?\\s+by\\s+(.+)"),
            |m| Some(Intent::new("tax.deadline", obj! { "when" => m.s(1).or(m.s(2)) })),
        ),
        rule(re("(?:my\\s+)?tax\\s+year\\s+(?:starts|begins|runs from)\\s+(?:on\\s+)?(.+?)(?:\\s+to\\s+.+)?"), |m| Some(Intent::new("tax.year", obj! { "when" => m.s(1) }))),
        rule(re("(?:my\\s+)?tax\\s+country\\s+is\\s+(.{2,60})|i\\s+(?:file|pay)\\s+(?:my\\s+)?tax(?:es)?\\s+in\\s+(.{2,60})"), |m| {
            Some(Intent::new("tax.country", obj! { "country" => m.s(1).or(m.s(2)) }))
        }),
        rule(re(&format!("(?:log|add|record)\\s+(?:my\\s+)?(?:(freelance|crypto|side)\\s+)?income\\s+(?:of\\s+)?{amt_s}(?:\\s+(?:from|for)\\s+(.+?))?")), |m| {
            let mut a = amt(m.str(2)).into_map();
            if let Some(s) = m.get(3).filter(|s| !s.is_empty()) {
                a.insert("source".into(), json!(s));
            }
            if let Some(k) = m.get(1).filter(|s| !s.is_empty() && s.to_lowercase() != "side") {
                a.insert("kind".into(), json!(k.to_lowercase()));
            }
            Some(Intent::new("tax.income_log", a))
        }),
        rule(re(&format!("(?:i\\s+)?(?:earned|got paid|received)\\s+{amt_s}\\s+(?:from|for|by)\\s+(.+)")), |m| {
            let mut a = amt(m.str(1)).into_map();
            a.insert("source".into(), json!(m.str(2)));
            Some(Intent::new("tax.income_log", a))
        }),
        rule(re("(?:my\\s+)?(?:income|earnings)(?:\\s+(?:this|so far this)\\s+(?:tax\\s+)?year|\\s+so far)?|how much (?:have i|did i) (?:earn|earned|make|made)(?:\\s+this (?:tax )?year)?\\??"), |_| {
            Some(Intent::bare("tax.income_summary"))
        }),
    ]);

    add_examples("sub.add", &["Netflix 15.49 monthly renews on the 3rd", "Spotify yearly 99 on 12 March", "Netflix subscription 15.49 monthly", "Showmax 2900 naira monthly renews on the 15th", "Netflix renews on the 5th"]);
    add_examples("sub.list", &["my subscriptions", "what am I subscribed to?"]);
    add_examples("sub.cancel_help", &["cancel Netflix", "cancel my gym membership", "cancel my Canal+ subscription", "unsubscribe from Showmax"]);
    add_examples("sub.cancelled", &["I cancelled Spotify", "I've cancelled my Duolingo subscription"]);
    add_examples("rent.set", &["rent 1200 due on the 1st monthly", "rent 1.8m due 1 March yearly", "my rent is 950 a month, due on the 5th"]);
    add_examples("rent.paid", &["paid rent", "I paid the rent", "rent paid"]);
    add_examples("rent.show", &["when is rent due?", "my rent"]);
    add_examples("tax.deadline", &["my tax deadline is 31 January", "taxes are due 30 April"]);
    add_examples("tax.year", &["my tax year starts 6 April"]);
    add_examples("tax.country", &["I file taxes in Ghana", "my tax country is Canada"]);
    add_examples("tax.income_log", &["log income 2000 from Acme", "log crypto income 0.5 ETH from staking", "received $600 from Studio Lima"]);
    add_examples("tax.income_summary", &["my income this year", "how much have I earned this year?"]);

    add_cues("sub", &["subscription", "subscriptions", "subscribed", "renews", "renewal", "netflix", "spotify", "monthly", "yearly", "cancel", "membership"]);
    add_cues("rent", &["rent", "landlord", "mortgage", "service charge", "lease", "house"]);
    add_cues("tax", &["tax", "taxes", "tax return", "tax year", "income", "earned", "deadline", "filing", "country"]);

    add_capability(
        card(
            "subscriptions",
            "Subscriptions and renewals",
            &["subscription", "subscriptions", "renews", "renewal", "netflix", "spotify", "cancel", "membership"],
            "I keep your subscriptions and their renewal dates, add up what they cost you a month, and give you the plain steps to cancel one.",
            &["Netflix 15.49 monthly renews on the 3rd", "Spotify yearly 99 on 12 March", "my subscriptions", "cancel Netflix", "I cancelled Spotify"],
            "Three days before a renewal I ping you once, with any others due the same week in the same message. A receipt photo can become one too.",
            Some("I never cancel anything for you; you do it, and tell me."),
        ),
        "Money",
    );
    add_capability(
        card(
            "rent",
            "Rent and home payments",
            &["rent", "landlord", "mortgage", "service charge", "paid rent"],
            "I count down to your rent, monthly or yearly, and for yearly rent work out how much to put aside each month to have it ready.",
            &["rent 1200 due on the 1st monthly", "rent 1.8m due 1 March yearly", "paid rent", "when is rent due?"],
            "Monthly rent gets a reminder 3 days before; yearly rent at 30 and 7 days. \"paid rent\" logs it and starts the next countdown.",
            Some("Information only, never legal advice about tenancies."),
        ),
        "Home and paperwork",
    );
    add_capability(
        card(
            "tax_year",
            "Tax year companion",
            &["tax", "taxes", "tax return", "tax deadline", "tax year", "income", "freelance income", "crypto income"],
            "Set your own tax deadline and I remind you 30 and 7 days before. Freelancers and crypto earners can log income as it comes in and see the year's total any time.",
            &["my tax deadline is 31 January", "log income 2000 from Acme", "my income this year", "I file taxes in Ghana"],
            "Tell me your country once and I'll point you to its official tax authority whenever it matters.",
            Some("Never tax advice. Your tax authority's official site has the rules."),
        ),
        "Money",
    );

    /* ---------------- brief and pings ---------------- */

    add_brief("money", |db, user, today, now| async move {
        let soon: Vec<Sub> = subs(&db, &user, now)
            .await?
            .into_iter()
            .filter(|s| s.next_on.as_deref().is_some_and(|n| !n.is_empty() && (0..=3).contains(&days_until(n, &user, now))))
            .collect();
        let mut out: Vec<BriefItem> = Vec::new();
        if !soon.is_empty() {
            out.push(BriefItem {
                p: 20.0,
                text: format!(
                    "Renewing soon: {}.",
                    soon.iter()
                        .map(|s| format!("{} {} ({})", s.name, say_date(s.next_on.as_deref().unwrap_or(""), &user, now), fmt_s(&s.amount, &s.currency)))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            });
        }
        let tp = tax_prefs(&user);
        if let Some(deadline) = tp.get("deadline").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            let next = next_of_month_day(deadline, &today);
            let d = days_until(&next, &user, now);
            if d <= 7 || (27..=30).contains(&d) {
                out.push(BriefItem { p: 22.0, text: format!("Your tax deadline is {}, {}.", day_month(&next), say_in(d)) });
            }
        }
        Ok(out)
    });
    add_brief("paperwork", |db, user, _today, now| async move {
        let mut out: Vec<BriefItem> = Vec::new();
        for r in rent_rows(&db, &user).await? {
            let d = days_until(&r.next_on, &user, now);
            let label = cap(&r.label);
            if (-5..0).contains(&d) {
                out.push(BriefItem { p: 18.0, text: format!("{label} was due {}. Say \"paid {}\" once it's sorted.", say_date(&r.next_on, &user, now), r.label) });
            } else if d >= 0 && (if r.period == "monthly" { d <= 3 } else { d <= 30 }) {
                out.push(BriefItem {
                    p: 17.0,
                    text: format!(
                        "{label} ({}) is due {}.",
                        fmt_s(&r.amount, &r.currency),
                        if d == 0 { "today".to_string() } else { format!("{}, {}", say_date(&r.next_on, &user, now), say_in(d)) }
                    ),
                });
            }
        }
        Ok(out)
    });

    add_pinger("subs", |db, user, _today, now| async move {
        let due: Vec<Sub> = subs(&db, &user, now)
            .await?
            .into_iter()
            .filter(|s| s.next_on.as_deref().is_some_and(|n| !n.is_empty() && (1..=3).contains(&days_until(n, &user, now))))
            .collect();
        let n = due.len();
        Ok(due
            .iter()
            .map(|s| {
                let next_on = s.next_on.clone().unwrap_or_default();
                PingItem {
                    key: format!("sub:{}:{next_on}", s.id),
                    text: format!(
                        "{} renews {} for {}{}.",
                        s.name,
                        say_date(&next_on, &user, now),
                        fmt_s(&s.amount, &s.currency),
                        if n == 1 { format!("; \"cancel {}\" gives the steps if you want out", s.name) } else { String::new() }
                    ),
                    button: None,
                }
            })
            .collect())
    });
    add_pinger("rent", |db, user, _today, now| async move {
        let mut out: Vec<PingItem> = Vec::new();
        for r in rent_rows(&db, &user).await? {
            let d = days_until(&r.next_on, &user, now);
            let step = if r.period == "monthly" {
                if (0..=3).contains(&d) { 3 } else { 0 }
            } else if (0..=7).contains(&d) {
                7
            } else if d > 7 && d <= 30 {
                30
            } else {
                0
            };
            if step == 0 {
                continue;
            }
            let target = if r.period == "yearly" && step == 30 { format!(" {}", saving_target(&r, &user, now).unwrap_or_else(|| "null".into())) } else { String::new() };
            out.push(PingItem {
                key: format!("rent:{}:{}:{step}", r.id, r.next_on),
                text: format!(
                    "{} of {} is due {}.{target}",
                    cap(&r.label),
                    fmt_s(&r.amount, &r.currency),
                    if d == 0 { "today".to_string() } else { format!("{}, {}", say_date(&r.next_on, &user, now), say_in(d)) }
                ),
                button: None,
            });
        }
        Ok(out)
    });
    add_pinger("tax", |_db, user, today, now| async move {
        let tp = tax_prefs(&user);
        let Some(deadline) = tp.get("deadline").and_then(Value::as_str).filter(|s| !s.is_empty()) else { return Ok(Vec::new()) };
        let next = next_of_month_day(deadline, &today);
        let d = days_until(&next, &user, now);
        let step = if (0..=7).contains(&d) {
            7
        } else if d > 7 && d <= 30 {
            30
        } else {
            0
        };
        if step == 0 {
            return Ok(Vec::new());
        }
        let c = match user.pref("country") {
            Value::String(s) => Some(s.clone()),
            _ => country_of(&user),
        };
        let who = js_re!(r"^.").replace_with(authority_for(c.as_deref()), |m| m.full().to_uppercase());
        Ok(vec![PingItem { key: format!("tax:{next}:{step}"), text: format!("Your tax deadline is {}, {}. {who} has the official forms.", day_month(&next), say_in(d)), button: None }])
    });
}
