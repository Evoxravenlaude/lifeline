//! Port of `lifeline-ts/src/core/budget.ts` (25 lines of TypeScript).
//!
//! Per-user model spend tracking and a daily cap. Alerts without enforcement
//! are what let the $47k loop run; the cap here is enforced before the call.

use crate::prelude::*;
use std::sync::LazyLock;

/// `Number(process.env[name] ?? fallback)`.
fn env_number(name: &str, fallback: f64) -> f64 {
    match std::env::var(name) {
        Ok(v) => js_number(&v),
        Err(_) => fallback,
    }
}

// USD per million tokens; override with MODEL_PRICE_IN / MODEL_PRICE_OUT.
static PRICE_IN: LazyLock<f64> = LazyLock::new(|| env_number("MODEL_PRICE_IN", 1.0));
static PRICE_OUT: LazyLock<f64> = LazyLock::new(|| env_number("MODEL_PRICE_OUT", 5.0));

pub async fn spent_today(db: &Db, user_id: i64) -> Result<f64> {
    let r = db
        .one("SELECT COALESCE(sum(usd),0)::text AS usd FROM model_usage WHERE user_id=$1 AND created_at > now() - interval '1 day'", params![user_id])
        .await?;
    Ok(r.map(|r| r.num("usd")).unwrap_or(0.0))
}

pub async fn over_budget(db: &Db, user_id: i64) -> Result<bool> {
    Ok(spent_today(db, user_id).await? >= config().daily_model_budget_usd)
}

pub async fn record_usage(db: &Db, user_id: i64, input_tokens: i64, output_tokens: i64) -> Result<()> {
    let usd = (input_tokens as f64 * *PRICE_IN + output_tokens as f64 * *PRICE_OUT) / 1_000_000.0;
    db.query("INSERT INTO model_usage (user_id, input_tokens, output_tokens, usd) VALUES ($1,$2,$3,$4)", params![user_id, input_tokens, output_tokens, usd]).await?;
    Ok(())
}
