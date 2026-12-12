//! Port of `lifeline-ts/src/core/health.ts` (82 lines of TypeScript).
//!
//! The six numbers that say whether lifeline is trusted and growing, counted from its own database (no tracking
//! scripts): reminders on time, notifications that land, first wins, notifications on, week-4 retention, and what
//! thinking costs. Shown to the owner with /stats. The audit doc's "How we'll know" section explains the targets.

use crate::prelude::*;

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {
    // One `addSchema` string in TypeScript; `apply_schemas` splits it on ";\n" the same way, so each statement is
    // registered on its own (the form parity/fixtures records).
    for stmt in [
        "ALTER TABLE jobs ADD COLUMN IF NOT EXISTS attempts INT NOT NULL DEFAULT 0",
        "CREATE TABLE IF NOT EXISTS job_runs (id SERIAL PRIMARY KEY, kind TEXT NOT NULL, user_id INT, late_ms INT NOT NULL, ok BOOLEAN NOT NULL, at TIMESTAMPTZ NOT NULL DEFAULT now())",
        "CREATE INDEX IF NOT EXISTS job_runs_at ON job_runs (at)",
        "CREATE TABLE IF NOT EXISTS push_log (id SERIAL PRIMARY KEY, user_id INT, ok BOOLEAN NOT NULL, status INT, at TIMESTAMPTZ NOT NULL DEFAULT now())",
        "CREATE TABLE IF NOT EXISTS model_events (id SERIAL PRIMARY KEY, user_id INT, kind TEXT NOT NULL, at TIMESTAMPTZ NOT NULL DEFAULT now())",
    ] {
        crate::base::plugins::add_schema(stmt);
    }
}

/// Kinds of job a person is waiting on, for "reminders on time".
pub const TIMED: [&str; 10] = ["reminder", "med_slot", "class_alert", "assignment_alert", "event_alert", "trip_alert", "date_alert", "safety_checkin_due", "crt_drop", "well_care_dose"];

pub async fn record_run(db: &Db, kind: &str, user_id: Option<i64>, late_ms: i64, ok: bool) -> Result<()> {
    let _ = db
        .query("INSERT INTO job_runs (kind, user_id, late_ms, ok) VALUES ($1,$2,$3,$4)", params![kind, user_id, late_ms.clamp(0, 2_000_000_000), ok])
        .await;
    Ok(())
}
pub async fn record_push(db: &Db, user_id: i64, ok: bool, status: Option<i64>) -> Result<()> {
    let _ = db.query("INSERT INTO push_log (user_id, ok, status) VALUES ($1,$2,$3)", params![user_id, ok, status]).await;
    Ok(())
}
/// kind: "fast" | "smart" | "rescued"
pub async fn record_model(db: &Db, user_id: i64, kind: &str) -> Result<()> {
    let _ = db.query("INSERT INTO model_events (user_id, kind) VALUES ($1,$2)", params![user_id, kind]).await;
    Ok(())
}

async fn num_q(db: &Db, sql: &str, args: Vec<P>) -> f64 {
    match db.one(sql, args).await {
        Ok(Some(r)) => r.num("n"),
        _ => 0.0,
    }
}
fn pct(a: f64, b: f64) -> Option<f64> {
    if b != 0.0 { Some(js_round((a / b) * 1000.0) / 10.0) } else { None }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Pct { pub pct: Option<f64>, pub of: i64 }
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct CostStats { #[serde(rename = "perActiveDay")] pub per_active_day: Option<f64>, #[serde(rename = "rescuedPct")] pub rescued_pct: Option<f64>, pub answers: i64 }
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Stats {
    #[serde(rename = "onTime")] pub on_time: Pct, pub pushes: Pct, #[serde(rename = "firstWin")] pub first_win: Pct,
    #[serde(rename = "notificationsOn")] pub notifications_on: Pct, pub week4: Pct, pub cost: CostStats,
}

/// The last seven days (thirty for the slower numbers), as of `now`.
pub async fn stats(db: &Db, now: DateTime<Utc>) -> Result<Stats> {
    let ms = now.timestamp_millis();
    let d7 = from_ms(ms - 7 * 86_400_000);
    let d30 = from_ms(ms - 30 * 86_400_000);
    let timed: Vec<String> = TIMED.iter().map(|s| s.to_string()).collect();
    let timed_runs = num_q(db, "SELECT count(*)::text AS n FROM job_runs WHERE at >= $1 AND kind = ANY($2)", params![d7, timed.clone()]).await;
    let timed_ok = num_q(db, "SELECT count(*)::text AS n FROM job_runs WHERE at >= $1 AND kind = ANY($2) AND ok AND late_ms <= 60000", params![d7, timed]).await;
    let push_all = num_q(db, "SELECT count(*)::text AS n FROM push_log WHERE at >= $1", params![d7]).await;
    let push_ok = num_q(db, "SELECT count(*)::text AS n FROM push_log WHERE at >= $1 AND ok", params![d7]).await;
    // A first win: something real kept (an action that ran) within ten minutes of joining.
    let newcomers = num_q(db, "SELECT count(*)::text AS n FROM users WHERE created_at >= $1", params![d30]).await;
    let won = num_q(db, "SELECT count(*)::text AS n FROM users u WHERE u.created_at >= $1 AND EXISTS (SELECT 1 FROM audit_log a WHERE a.user_id=u.id AND a.outcome='ran' AND a.action NOT LIKE 'settings.%' AND a.action NOT LIKE 'persona.%' AND a.created_at <= u.created_at + interval '10 minutes')", params![d30]).await;
    let web_people = num_q(db, "SELECT count(DISTINCT user_id)::text AS n FROM sessions WHERE created_at >= $1", params![d30]).await;
    let with_push = num_q(db, "SELECT count(DISTINCT p.user_id)::text AS n FROM push_subscriptions p WHERE p.user_id IN (SELECT user_id FROM sessions WHERE created_at >= $1)", params![d30]).await;
    let c_from = from_ms(ms - 35 * 86_400_000);
    let c_to = from_ms(ms - 28 * 86_400_000);
    let cohort = num_q(db, "SELECT count(*)::text AS n FROM users WHERE created_at BETWEEN $1 AND $2", params![c_from, c_to]).await;
    let kept = num_q(db, "SELECT count(*)::text AS n FROM users u WHERE u.created_at BETWEEN $1 AND $2 AND EXISTS (SELECT 1 FROM audit_log a WHERE a.user_id=u.id AND a.outcome='ran' AND a.created_at >= $3)", params![c_from, c_to, d7]).await;
    let spend = num_q(db, "SELECT COALESCE(sum(usd),0)::text AS n FROM model_usage WHERE created_at >= $1", params![d7]).await;
    let active_days = num_q(db, "SELECT count(*)::text AS n FROM (SELECT DISTINCT user_id, (created_at AT TIME ZONE 'UTC')::date FROM messages WHERE role='user' AND created_at >= $1) x", params![d7]).await;
    let answers = num_q(db, "SELECT count(*)::text AS n FROM model_events WHERE at >= $1 AND kind IN ('fast','smart')", params![d7]).await;
    let rescued = num_q(db, "SELECT count(*)::text AS n FROM model_events WHERE at >= $1 AND kind='rescued'", params![d7]).await;
    Ok(Stats {
        on_time: Pct { pct: pct(timed_ok, timed_runs), of: timed_runs as i64 },
        pushes: Pct { pct: pct(push_ok, push_all), of: push_all as i64 },
        first_win: Pct { pct: pct(won, newcomers), of: newcomers as i64 },
        notifications_on: Pct { pct: pct(with_push, web_people), of: web_people as i64 },
        week4: Pct { pct: pct(kept, cohort), of: cohort as i64 },
        cost: CostStats {
            per_active_day: if active_days != 0.0 { Some(js_round((spend / active_days) * 10000.0) / 10000.0) } else { None },
            rescued_pct: pct(rescued, answers),
            answers: answers as i64,
        },
    })
}

/// For /stats: each number against its target, in plain lines.
pub fn stats_text(s: &Stats) -> String {
    let v = |x: &Pct, target: f64, what: &str| -> String {
        match x.pct {
            None => format!("{what}: nothing to count yet"),
            Some(p) => format!(
                "{what}: {}% of {} {}",
                js_num_str(p),
                x.of,
                if p >= target { "(on target)".to_string() } else { format!("(target {}%)", js_num_str(target)) }
            ),
        }
    };
    [
        "**How lifeline is doing** (last 7 days; first wins and notifications over 30)".to_string(),
        format!("- {}", v(&s.on_time, 99.0, "Reminders and doses on time, within a minute")),
        format!("- {}", v(&s.pushes, 95.0, "App notifications that reached a device")),
        format!("- {}", v(&s.first_win, 70.0, "New people who kept something real in their first 10 minutes")),
        format!("- {}", v(&s.notifications_on, 70.0, "Web and app people with notifications on")),
        format!("- {}", v(&s.week4, 40.0, "Week-4 people still keeping things")),
        format!(
            "- Thinking cost: {}; {}.",
            match s.cost.per_active_day {
                None => "nothing yet".to_string(),
                Some(d) => format!("${} per active person per day (target under $0.05)", js_num_str(d)),
            },
            match s.cost.rescued_pct {
                None => "no model replies counted yet".to_string(),
                Some(r) => format!("{}% of {} replies needed the stronger model to step in (target under 10%)", js_num_str(r), s.cost.answers),
            }
        ),
    ]
    .join("\n")
}
