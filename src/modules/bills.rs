//! Port of `lifeline-ts/src/modules/bills.ts` (77 lines of TypeScript).
//!
//! Nigerian airtime, data and bills via Flutterwave Bills v3. Tier 2: the
//! echo names biller, customer and amount; nothing is sent before Confirm.
//! Needs FLUTTERWAVE_SECRET_KEY, completed KYC, a funded balance and a
//! whitelisted server IP. Untested here — run against the sandbox first.

use crate::base::time::fmt_date;
use crate::modules::prices::to_locale_string;
use crate::prelude::*;

/// `String(v)` for a JSON value, `None` being `undefined`.
fn js_str(v: Option<&Value>) -> String {
    match v {
        None => "undefined".into(),
        Some(Value::Null) => "null".into(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.as_f64().map(js_num_str).unwrap_or_else(|| n.to_string()),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Array(a)) => a.iter().map(|x| if x.is_null() { String::new() } else { js_str(Some(x)) }).collect::<Vec<_>>().join(","),
        Some(Value::Object(_)) => "[object Object]".into(),
    }
}

/// `a ?? b` for JSON fields: null and missing are both nullish.
fn nn(v: Option<&Value>) -> Option<&Value> {
    v.filter(|x| !x.is_null())
}

/// `Number(v)` for a JSON value (undefined → NaN).
fn num_of(v: Option<&Value>) -> f64 {
    match v {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(b)) => if *b { 1.0 } else { 0.0 },
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => js_number(s),
        Some(_) => f64::NAN,
    }
}

/// `crypto.randomUUID()`.
fn random_uuid() -> String {
    let mut b: [u8; 16] = rand::random();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = hex::encode(b);
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

async fn fw(path: &str, method: &str, body: Option<String>) -> Result<Value> {
    let c = config();
    if c.flutterwave_key.is_empty() {
        bail!("Bills aren't switched on for this server yet; it needs a Flutterwave key. Everything else still works.");
    }
    let url = format!("{}{}", c.flutterwave_base, path);
    let client = crate::base::http::client();
    let mut req = if method == "POST" { client.post(url) } else { client.get(url) };
    req = req.header("authorization", format!("Bearer {}", c.flutterwave_key)).header("content-type", "application/json");
    if let Some(b) = body {
        req = req.body(b);
    }
    let r = req.send().await?;
    let status = r.status();
    let j: Value = match r.text().await {
        Ok(t) => serde_json::from_str(&t).unwrap_or_else(|_| json!({})),
        Err(_) => json!({}),
    };
    if !status.is_success() || j.get("status").and_then(Value::as_str) == Some("error") {
        if j.get("message").is_some_and(truthy) {
            bail!("Flutterwave turned that down: {}", js_re!(r"\.?$").replace(&js_str(j.get("message")), "."));
        }
        bail!("Flutterwave {}", status.as_u16());
    }
    Ok(j)
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    let billers = Action::new("bill.billers", 1, r#"List Nigerian billers for a category: airtime, data, cable, power, internet."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"category":{"type":"string"}},"required":["category"]}"#)
        .run(|args, _ctx| async move {
            let category = args["category"].as_str().unwrap_or_default().to_string();
            let j = fw("/bills/categories?country=NG", "GET", None).await?;
            let cat = category.to_lowercase();
            let data = nn(j.get("data")).cloned().unwrap_or_else(|| json!([]));
            let rows: Vec<&Value> = data
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter(|b| {
                            let name = nn(b.get("biller_name")).or_else(|| nn(b.get("name"))).cloned().unwrap_or_else(|| json!(""));
                            let label = nn(b.get("label_name")).cloned().unwrap_or_else(|| json!(""));
                            js_str(Some(&name)).to_lowercase().contains(&cat) || js_str(Some(&label)).to_lowercase().contains(&cat)
                        })
                        .collect()
                })
                .unwrap_or_default();
            if rows.is_empty() {
                return Ok(ActionResult::reply(format!("No billers match \"{category}\". Try airtime, data, cable, power or internet.")));
            }
            let head = format!("Billers for {category}. Say \"pay <amount> to <code> for <number>\" and I'll check with you before anything moves.");
            let mut lines = vec![head];
            for b in rows.iter().take(15) {
                let name = js_str(nn(b.get("biller_name")).or_else(|| b.get("name")));
                let code = js_str(nn(b.get("biller_code")).or_else(|| b.get("code")));
                let amount = if b.get("amount").is_some_and(truthy) { format!(", {} naira", to_locale_string(num_of(b.get("amount")))) } else { String::new() };
                lines.push(format!("{name}, code {code}{amount}"));
            }
            Ok(ActionResult::reply(lines.join("\n")))
        });

    let pay = Action::new("bill.pay", 2, r#"Pay a Nigerian bill or buy airtime/data: biller_code (from bill.billers), customer (phone number, meter or smartcard), amount in NGN, optional item_code. Confirmed with an echo of all three before anything is sent."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"biller_code":{"type":"string"},"customer":{"type":"string","minLength":5},"amount":{"type":"number","exclusiveMinimum":0},"item_code":{"type":"string"},"label":{"type":"string"}},"required":["biller_code"]}"#)
        .needs(|args, _ctx| async move {
            let to = js_str(nn(args.get("label")).or_else(|| args.get("biller_code")));
            let Some(amount) = args.get("amount").and_then(Value::as_f64) else {
                return Ok(Some(Ask::new("amount", format!("How much, in naira, to {to}?"))));
            };
            if !args.get("customer").is_some_and(truthy) {
                return Ok(Some(Ask::new("customer", format!("Which number (or meter or smartcard) is the {} naira for?", to_locale_string(amount)))));
            }
            Ok(None)
        })
        .echo(|a, _ctx| {
            let to = js_str(nn(a.get("label")).or_else(|| a.get("biller_code")));
            let item = if a.get("item_code").is_some_and(truthy) { format!(" ({})", js_str(a.get("item_code"))) } else { String::new() };
            format!(
                "This sends {} naira to {to} for {}{item}. It comes out of the funded balance and can't be pulled back.",
                to_locale_string(num_of(a.get("amount"))),
                js_str(a.get("customer"))
            )
        })
        .run(|a, ctx| async move {
            let biller_code = js_str(a.get("biller_code"));
            let item_code = a.get("item_code").and_then(Value::as_str).map(str::to_string);
            let customer = js_str(a.get("customer"));
            let amount = num_of(a.get("amount"));
            let label = nn(a.get("label")).map(|l| js_str(Some(l)));
            let reference = format!("lifeline-{}", random_uuid());
            let row = ctx.db.one("INSERT INTO bill_payments (user_id, provider, biller_code, item_code, customer, amount, reference) VALUES ($1,'flutterwave',$2,$3,$4,$5,$6) RETURNING id", params![ctx.user.id, biller_code.clone(), item_code.clone(), customer.clone(), amount, reference.clone()]).await?;
            let id = row.map(|r| r.int("id")).unwrap_or_default();
            let attempt = async {
                let body = json!({ "country": "NG", "customer_id": customer, "amount": num(amount), "reference": reference });
                let j = fw(&format!("/billers/{}/items/{}/payment", biller_code, item_code.as_deref().unwrap_or("default")), "POST", Some(body.to_string())).await?;
                let data = j.get("data");
                let status = nn(data.and_then(|d| d.get("status"))).cloned().unwrap_or_else(|| json!("submitted"));
                ctx.db.exec("UPDATE bill_payments SET status=$2, response=$3 WHERE id=$1", params![id, status.clone(), j.to_string()]).await?;
                let st = js_str(Some(&status)).to_lowercase();
                let went = if st == "successful" || st == "success" { ", and it went through".to_string() } else { format!(", status {st}") };
                let fee = match data.and_then(|d| d.get("fee")) {
                    Some(f) if truthy(f) => format!(", fee {} naira", to_locale_string(num_of(Some(f)))),
                    _ => String::new(),
                };
                let to = label.clone().unwrap_or_else(|| biller_code.clone());
                Ok::<_, anyhow::Error>(ActionResult::reply(format!("{} naira is on its way to {to} for {customer}{went}{fee}. Reference {reference} if you ever need to chase it.", to_locale_string(amount))))
            };
            match attempt.await {
                Ok(r) => Ok(r),
                Err(e) => {
                    ctx.db.exec("UPDATE bill_payments SET status='failed', response=$2 WHERE id=$1", params![id, json!({ "error": e.to_string() }).to_string()]).await?;
                    Err(e)
                }
            }
        });

    let history = Action::new("bill.history", 1, r#"Recent bill and airtime payments made through the bot."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .run(|_a, ctx| async move {
            let rows = ctx.db.query("SELECT biller_code, customer, amount, status, created_at FROM bill_payments WHERE user_id=$1 ORDER BY id DESC LIMIT 10", params![ctx.user.id]).await?;
            if rows.is_empty() {
                return Ok(ActionResult::reply("No payments through me yet."));
            }
            let head = if rows.len() == 1 { "One payment so far.".to_string() } else { format!("Your last {} payments, newest first.", rows.len()) };
            let mut lines = vec![head];
            for r in &rows {
                let when = r.time("created_at").map(|d| fmt_date(d, &ctx.user.tz)).unwrap_or_else(|| "Invalid DateTime".into());
                lines.push(format!(
                    "{when}: {} naira to {} for {}, {}",
                    to_locale_string(r.num("amount")),
                    r.str("biller_code").unwrap_or_else(|| "null".into()),
                    r.str("customer").unwrap_or_else(|| "null".into()),
                    r.str("status").unwrap_or_else(|| "null".into())
                ));
            }
            Ok(ActionResult::reply(lines.join("\n")))
        });

    crate::policy::registry::register(vec![billers, pay, history]);
}
