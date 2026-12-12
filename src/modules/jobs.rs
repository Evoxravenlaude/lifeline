//! Port of `lifeline-ts/src/modules/jobs.ts` (101 lines of TypeScript).
//!
//! Jobs feed from keyless ATS boards (Greenhouse, Lever, Ashby) and remote
//! boards. Match-and-draft, never apply: the bot surfaces posts matching the
//! user's keywords and drafts outreach on request; the user sends it.

use crate::base::scheduler::on_job;
use crate::prelude::*;

struct Post {
    external_id: Value,
    title: Value,
    url: Value,
    location: Option<Value>,
}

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

fn field(x: &Value, k: &str) -> Value {
    x.get(k).cloned().unwrap_or(Value::Null)
}

/// `(j.jobs ?? []).map(...)`: nullish is an empty list; anything else that isn't an array throws, as `.map` would.
fn list_of(v: Option<&Value>) -> Result<Vec<Value>> {
    match v {
        None | Some(Value::Null) => Ok(vec![]),
        Some(Value::Array(a)) => Ok(a.clone()),
        Some(_) => bail!("(intermediate value).map is not a function"),
    }
}

async fn get_json(url: &str) -> Result<Value> {
    let r = crate::base::http::client().get(url).header("user-agent", "lifeline-bot/0.1").header("accept", "application/json").send().await?;
    if !r.status().is_success() {
        bail!("{url} → {}", r.status().as_u16());
    }
    Ok(r.json().await?)
}

async fn fetch_posts(ats: &str, slug: &str) -> Result<Vec<Post>> {
    Ok(match ats {
        "greenhouse" => {
            let j = get_json(&format!("https://boards-api.greenhouse.io/v1/boards/{slug}/jobs")).await?;
            list_of(j.get("jobs"))?
                .iter()
                .map(|x| Post { external_id: json!(js_str(x.get("id"))), title: field(x, "title"), url: field(x, "absolute_url"), location: x.get("location").and_then(|l| l.get("name")).cloned() })
                .collect()
        }
        "lever" => {
            let j = get_json(&format!("https://api.lever.co/v0/postings/{slug}?mode=json")).await?;
            list_of(Some(&j))?
                .iter()
                .map(|x| Post { external_id: field(x, "id"), title: field(x, "text"), url: field(x, "hostedUrl"), location: x.get("categories").and_then(|c| c.get("location")).cloned() })
                .collect()
        }
        "ashby" => {
            let j = get_json(&format!("https://api.ashbyhq.com/posting-api/job-board/{slug}")).await?;
            list_of(j.get("jobs"))?
                .iter()
                .map(|x| Post { external_id: field(x, "id"), title: field(x, "title"), url: field(x, "jobUrl"), location: x.get("location").cloned() })
                .collect()
        }
        "remoteok" => {
            let j = get_json("https://remoteok.com/api").await?;
            let all = if let Value::Array(a) = &j { a.clone() } else { vec![] };
            all.iter()
                .skip(1)
                .map(|x| Post {
                    external_id: json!(js_str(x.get("id"))),
                    title: json!(format!("{} at {}", js_str(x.get("position")), js_str(x.get("company")))),
                    url: field(x, "url"),
                    location: Some(json!("remote")),
                })
                .collect()
        }
        "remotive" => {
            let j = get_json("https://remotive.com/api/remote-jobs?limit=200").await?;
            list_of(j.get("jobs"))?
                .iter()
                .map(|x| Post {
                    external_id: json!(js_str(x.get("id"))),
                    title: json!(format!("{} at {}", js_str(x.get("title")), js_str(x.get("company_name")))),
                    url: field(x, "url"),
                    location: x.get("candidate_required_location").cloned(),
                })
                .collect()
        }
        _ => bail!("FETCHERS[w.ats] is not a function"),
    })
}

/// Unseen posts matching the person's watches, newest first.
pub async fn matches_for(db: &Db, user_id: i64, limit: i64) -> Result<Vec<Row>> {
    db.query(
        "SELECT DISTINCT p.id, p.title, p.url, p.location, p.first_seen FROM job_posts p
     JOIN job_watches w ON w.user_id=$1 AND w.active AND w.ats=p.ats AND (w.slug='-' OR w.slug=p.slug)
     WHERE NOT EXISTS (SELECT 1 FROM job_seen s WHERE s.user_id=$1 AND s.post_id=p.id)
       AND (cardinality(w.keywords)=0 OR EXISTS (SELECT 1 FROM unnest(w.keywords) k WHERE p.title ILIKE '%' || k || '%'))
     ORDER BY p.first_seen DESC LIMIT $2",
        params![user_id, limit],
    )
    .await
}

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    let watch = Action::new("jobs.watch", 1, r#"Watch a job board. `ats` is greenhouse | lever | ashby | remoteok | remotive; `slug` is the company's board slug (e.g. 'dorahacks' on lever), ignored for remoteok/remotive. `keywords` filter titles (e.g. ['growth','payments','remote'])."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{"ats":{"type":"string","enum":["greenhouse","lever","ashby","remoteok","remotive"]},"slug":{"type":"string"},"keywords":{"maxItems":10,"type":"array","items":{"type":"string"}}},"required":["ats"]}"#)
        .run(|args, ctx| async move {
            let ats = args["ats"].as_str().unwrap_or_default().to_string();
            let slug_arg = args.get("slug").and_then(Value::as_str).map(str::to_string);
            let slug = slug_arg.clone().unwrap_or_else(|| "-".into());
            let keywords: Option<Vec<String>> = args.get("keywords").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect());
            let r = ctx.db.one("INSERT INTO job_watches (user_id, ats, slug, keywords) VALUES ($1,$2,$3,$4) ON CONFLICT (user_id, ats, slug) DO UPDATE SET keywords=EXCLUDED.keywords, active=true RETURNING id", params![ctx.user.id, ats.clone(), slug, keywords.clone().unwrap_or_default()]).await?;
            let where_ = match &slug_arg {
                Some(s) if !s.is_empty() && !["remoteok", "remotive"].contains(&ats.as_str()) => format!("{s} on {ats}"),
                _ => ats.clone(),
            };
            let kw = match &keywords {
                Some(k) if !k.is_empty() => format!(" for {} roles", k.join(", ")),
                _ => String::new(),
            };
            let rid = r.map(|r| r.int("id")).unwrap_or_default();
            Ok(ActionResult::reply(format!("Watching {where_}{kw}. New matches land in your morning brief; say \"jobs\" to see them sooner.")).with_undo(json!({ "id": rid })))
        })
        .undo(|p, ctx| async move {
            ctx.db.exec("UPDATE job_watches SET active=false WHERE id=$1 AND user_id=$2", params![&p["id"], ctx.user.id]).await?;
            Ok("Stopped watching that board.".to_string())
        });

    let list = Action::new("jobs.list", 1, r#"Show unseen job matches for the user's watches."#, r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","type":"object","properties":{}}"#)
        .run(|_a, ctx| async move {
            let rows = matches_for(&ctx.db, ctx.user.id, 10).await?;
            if rows.is_empty() {
                return Ok(ActionResult::reply("Nothing new on the boards you watch. Say \"watch jobs at lever dorahacks for growth\" to add one."));
            }
            for r in &rows {
                ctx.db.exec("INSERT INTO job_seen (user_id, post_id) VALUES ($1,$2) ON CONFLICT DO NOTHING", params![ctx.user.id, r.int("id")]).await?;
            }
            let head = if rows.len() == 1 { "One new role.".to_string() } else { format!("{} new roles.", rows.len()) };
            let mut lines = vec![head];
            for r in &rows {
                let loc = r.str("location").filter(|l| !l.is_empty()).map(|l| format!(", {l}")).unwrap_or_default();
                lines.push(format!("{}{loc}\n{}", r.str("title").unwrap_or_else(|| "null".into()), r.str("url").unwrap_or_else(|| "null".into())));
            }
            Ok(ActionResult::reply(lines.join("\n")))
        });

    on_job("poll_jobs", |_job, deps| async move {
        let watches = deps.db.query("SELECT DISTINCT ats, slug FROM job_watches WHERE active", params![]).await?;
        for w in &watches {
            let (ats, slug) = (w.string("ats"), w.string("slug"));
            let res = async {
                let posts = fetch_posts(&ats, &slug).await?;
                for p in posts {
                    if !truthy(&p.url) || !truthy(&p.title) {
                        continue;
                    }
                    deps.db
                        .exec(
                            "INSERT INTO job_posts (ats, slug, external_id, title, url, location) VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT DO NOTHING",
                            params![ats.clone(), slug.clone(), p.external_id, p.title, p.url, p.location.unwrap_or(Value::Null)],
                        )
                        .await?;
                }
                Ok::<_, anyhow::Error>(())
            };
            if let Err(e) = res.await {
                warn!(ats = %ats, slug = %slug, err = %e, "job poll failed");
            }
        }
        Ok(())
    });

    crate::policy::registry::register(vec![watch, list]);
}
