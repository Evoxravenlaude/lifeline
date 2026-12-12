//! Port of `lifeline-ts/src/core/scheduler.ts` (191 lines of TypeScript).
//!
//! Durable job queue on the jobs table. Telegram has no server-side scheduling
//! for bots, so this is the one scheduler for reminders, medication slots,
//! class alerts, digests, pollers and trading watchers.
//!
//! Jobs are either one-shot (run_at) or cron (recomputed after each run, in the
//! job's tz). Handlers are registered by kind. Every proactive message goes
//! through `push()` which enforces quiet hours and the per-day cap; reminders
//! and medication slots are exempt from the cap because the user asked for them.

use crate::base::health::{record_run, TIMED};
use crate::base::time::{in_quiet_hours, local_day};
use crate::prelude::*;
use futures::FutureExt as _;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub id: i64, pub user_id: Option<i64>, pub kind: String, pub payload: Value, pub run_at: DateTime<Utc>,
    pub cron: Option<String>, pub tz: Option<String>,
    /// How late this run is, on the scheduler's clock (set when the job is claimed).
    pub late_ms: Option<i64>,
}
pub type SendFn = Arc<dyn Fn(User, Reply) -> BoxFuture<'static, bool> + Send + Sync>;
pub type GetUserFn = Arc<dyn Fn(i64) -> BoxFuture<'static, Option<User>> + Send + Sync>;
#[derive(Clone)]
pub struct SchedulerDeps {
    pub db: Db,
    /// Deliver to the user's preferred channel with fallback. false if no channel reached them.
    pub send: SendFn,
    pub get_user: GetUserFn,
}
impl SchedulerDeps {
    pub async fn send(&self, user: &User, reply: Reply) -> bool { (self.send)(user.clone(), reply).await }
    pub async fn get_user(&self, id: i64) -> Option<User> { (self.get_user)(id).await }
}
pub type JobHandler = Arc<dyn Fn(Job, SchedulerDeps) -> BoxFuture<'static, Result<()>> + Send + Sync>;

static HANDLERS: std::sync::LazyLock<std::sync::RwLock<Vec<(String, JobHandler)>>> = std::sync::LazyLock::new(Default::default);

/// `onJob(kind, handler)`: a later registration for the same kind replaces the earlier one (Map.set).
pub fn on_job<F, Fut>(kind: &str, f: F)
where F: Fn(Job, SchedulerDeps) -> Fut + Send + Sync + 'static, Fut: std::future::Future<Output = Result<()>> + Send + 'static {
    let h: JobHandler = Arc::new(move |j, d| Box::pin(f(j, d)));
    let mut g = HANDLERS.write().unwrap_or_else(|e| e.into_inner());
    match g.iter_mut().find(|(k, _)| k == kind) { Some(slot) => slot.1 = h, None => g.push((kind.to_string(), h)) }
}
pub fn job_handler(kind: &str) -> Option<JobHandler> {
    HANDLERS.read().unwrap_or_else(|e| e.into_inner()).iter().find(|(k, _)| k == kind).map(|(_, h)| h.clone())
}
pub fn job_kinds() -> Vec<String> { HANDLERS.read().unwrap_or_else(|e| e.into_inner()).iter().map(|(k, _)| k.clone()).collect() }

/// `schedule(db, { userId, kind, payload, runAt, cron, tz })`
#[derive(Debug, Clone, Default)]
pub struct NewJob { pub user_id: Option<i64>, pub kind: String, pub payload: Option<Value>, pub run_at: Option<DateTime<Utc>>, pub cron: Option<String>, pub tz: Option<String> }

pub async fn schedule(db: &Db, j: NewJob) -> Result<i64> {
    let run_at = match (j.run_at, j.cron.as_deref().filter(|c| !c.is_empty())) {
        (Some(r), _) => r,
        (None, Some(cron)) => next_cron(cron, j.tz.as_deref().unwrap_or(&config().default_tz), Utc::now())?,
        (None, None) => Utc::now(),
    };
    let payload = match j.payload {
        None | Some(Value::Null) => json!({}),
        Some(p) => p,
    };
    let row = db
        .one(
            "INSERT INTO jobs (user_id, kind, payload, run_at, cron, tz) VALUES ($1,$2,$3,$4,$5,$6) RETURNING id",
            params![j.user_id, j.kind, serde_json::to_string(&payload)?, run_at, j.cron, j.tz],
        )
        .await?;
    row.map(|r| r.int("id")).ok_or_else(|| anyhow!("Cannot read properties of undefined (reading 'id')"))
}

pub async fn cancel_job(db: &Db, id: i64) -> Result<()> {
    db.query("UPDATE jobs SET active=false WHERE id=$1", params![id]).await?;
    Ok(())
}

/// The person moved or changed their brief hour: every repeating job of theirs takes the new zone, and its next run is
/// worked out again now. Updating only the cron left the old run_at in place, so the next brief came at the old time.
pub async fn rezone(db: &Db, user_id: i64, tz: &str, digest_hour: Option<i64>, now: Option<DateTime<Utc>>) -> Result<()> {
    let now = now.unwrap_or_else(Utc::now);
    let jobs = db.query("SELECT id, kind, cron FROM jobs WHERE user_id=$1 AND active AND cron IS NOT NULL", params![user_id]).await?;
    for j in jobs {
        let id = j.int("id");
        let cron = match digest_hour {
            Some(h) if j.string("kind") == "digest" => format!("0 {h} * * *"),
            _ => j.string("cron"),
        };
        let r: Result<()> = async {
            let next = next_cron(&cron, tz, now)?;
            db.query("UPDATE jobs SET cron=$2, tz=$3, run_at=$4 WHERE id=$1", params![id, cron.as_str(), tz, next]).await?;
            Ok(())
        }
        .await;
        if let Err(e) = r {
            warn!(err = %format!("{e:#}"), job = id, "rezone skipped a job");
        }
    }
    Ok(())
}

/// croner's `new Cron(expr, { timezone: tz }).nextRun(from)`: the first run strictly after `from` (whole seconds).
pub fn next_cron(expr: &str, tz: &str, from: DateTime<Utc>) -> Result<DateTime<Utc>> {
    let cron = croner::parser::CronParser::new().parse(expr).map_err(|e| anyhow!("CronPattern: {e}"))?;
    let zone: Tz = tz.parse().map_err(|_| anyhow!("Invalid time zone specified: {tz}"))?;
    let start = from.with_timezone(&zone);
    let Ok(mut n) = cron.find_next_occurrence(&start, false) else { bail!("cron {expr} has no next run") };
    if let Some(later) = feb_overflow(&cron, &start, &n) {
        n = later;
    }
    let n = n.with_timezone(&Utc);
    Ok(n.with_nanosecond(0).unwrap_or(n))
}

/// croner for JavaScript scans day slots 1-31 in every month, and in February the slots past its end (29-31, or
/// 30-31 in a leap year) stand for March 1-3 with their real weekdays. When such a slot matches, the date rolls over
/// into March and the search starts again from there, so the March days before it are never looked at:
/// `0 9 1 * 1` from February gives Monday March 2 and skips Sunday March 1. Returns croner-JS's answer when it
/// differs from the true next run `n`.
fn feb_overflow(cron: &croner::Cron, start: &DateTime<Tz>, n: &DateTime<Tz>) -> Option<DateTime<Tz>> {
    use chrono::Weekday;
    // croner's component bits (not exported): any occurrence, fifth occurrence, last occurrence.
    const ALL_BIT: u8 = 1;
    const NTH_5TH_BIT: u8 = 1 << 5;
    const LAST_BIT: u8 = 1 << 6;
    let nl = n.naive_local();
    if nl.month() != 3 || nl.day() > 2 {
        return None;
    }
    let year = nl.year();
    let march1 = NaiveDate::from_ymd_opt(year, 3, 1)?;
    let feb_len = march1.pred_opt()?.day();
    let p = &cron.pattern;
    // croner-JS steps one whole second past `start` and scans from that day. Starting on February's last day, a day
    // that matches but whose times have passed rolls over into a real March 1, and nothing is skipped.
    let first = (start.with_nanosecond(0).unwrap_or(*start) + Duration::seconds(1)).naive_local();
    if first.date() >= march1 {
        return None;
    }
    if first.year() == year && first.month() == 2 && first.day() == feb_len {
        let wd = croner::Weekday::from_days_from_sunday(first.weekday().num_days_from_sunday());
        if p.day_match(year, 2, feb_len, wd).unwrap_or(false) {
            return None;
        }
    }
    let bit = |c: &croner::CronComponent, pos: u16, b: u8| c.is_bit_set(pos, b).unwrap_or(false);
    for slot in (feb_len + 1)..=31 {
        let k = slot - feb_len;
        let date = NaiveDate::from_ymd_opt(year, 3, k)?;
        let wd = date.weekday().num_days_from_sunday() as u16;
        let dom = bit(&p.days, slot as u16, ALL_BIT);
        let dow_bit = |b: u8| bit(&p.days_of_week, wd, b) || (date.weekday() == Weekday::Sun && bit(&p.days_of_week, 7, b));
        // Slots past the month's end are the fifth of their weekday and the last one.
        let dow = dow_bit(ALL_BIT) || dow_bit(NTH_5TH_BIT) || dow_bit(LAST_BIT);
        let hit = if p.is_dow_wildcard() {
            dom
        } else if p.matches_dom_and_dow() || p.is_dom_wildcard() {
            dom && dow
        } else {
            dom || dow
        };
        if hit {
            if nl.day() >= k {
                return None;
            }
            let midnight = date.and_hms_opt(0, 0, 0)?;
            let from = start.timezone().from_local_datetime(&midnight).earliest()?;
            return cron.find_next_occurrence(&from, true).ok();
        }
    }
    None
}

/// How long a claimed job is held before another instance may take it (a crash mid-run frees it after this).
const LEASE: &str = "3 minutes";
/// One-off jobs that throw are tried again: after one minute, then five, then given up.
const RETRY_MS: [i64; 2] = [60_000, 300_000];

struct Claimed {
    job: Job,
    attempts: i64,
}

async fn claim(deps: &SchedulerDeps, now: DateTime<Utc>) -> Result<Option<Claimed>> {
    let sql = format!(
        "WITH due AS (
       SELECT id, run_at FROM jobs WHERE active AND run_at <= $1 ORDER BY run_at LIMIT 1 FOR UPDATE SKIP LOCKED
     )
     UPDATE jobs j SET run_at = GREATEST($1::timestamptz, now()) + interval '{LEASE}' FROM due WHERE j.id = due.id
     RETURNING j.id, j.user_id, j.kind, j.payload, due.run_at AS was, j.cron, j.tz, j.attempts"
    );
    let row = deps.db.one(&sql, params![now]).await?;
    Ok(row.map(|r| Claimed {
        job: Job {
            id: r.int("id"),
            user_id: r.i64("user_id"),
            kind: r.string("kind"),
            payload: r.json("payload"),
            run_at: r.time("was").unwrap_or(now),
            cron: r.str("cron"),
            tz: r.str("tz"),
            late_ms: None,
        },
        attempts: r.int("attempts"),
    }))
}

/// Claims and runs what's due. The claim moves run_at forward by a lease inside one statement, with SKIP LOCKED, so
/// two instances overlapping during a redeploy can never both take the same reminder. Each timed run is logged with
/// how late it was, for /stats.
pub async fn run_due(deps: &SchedulerDeps, now: DateTime<Utc>) -> Result<usize> {
    let tick_start = now_ms();
    // One at a time, each claim with its own fresh lease: a slow batch (everyone's 07:00 brief) can't let the jobs
    // still waiting at the back be claimed again by another instance and sent twice.
    let mut count = 0usize;
    let mut next = claim(deps, now).await?;
    while let Some(Claimed { mut job, attempts }) = next {
        count += 1;
        let h = job_handler(&job.kind);
        let mut ok = true;
        let started = now_ms();
        let late_ms = (now.timestamp_millis() + (started - tick_start) - job.run_at.timestamp_millis()).max(0);
        job.late_ms = Some(late_ms);
        let (id, kind, user_id, cron, tz) = (job.id, job.kind.clone(), job.user_id, job.cron.clone(), job.tz.clone());
        match h {
            Some(h) => {
                let r = std::panic::AssertUnwindSafe(h(job, deps.clone())).catch_unwind().await;
                let err = match r {
                    Ok(Ok(())) => None,
                    Ok(Err(e)) => Some(format!("{e:#}")),
                    Err(p) => Some(p.downcast_ref::<String>().cloned().or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_else(|| "panic".into())),
                };
                if let Some(err) = err {
                    ok = false;
                    error!(err = %err, job = id, kind = %kind, attempt = attempts + 1, "job failed");
                }
            }
            None => warn!(kind = %kind, "no handler for job"),
        }
        if TIMED.contains(&kind.as_str()) {
            // Lateness: from when it was due to when its handler began (the tick's clock plus time spent on earlier jobs).
            record_run(&deps.db, &kind, user_id, late_ms, ok).await?;
        }
        // The tick's clock, moved on by however long this tick has run so far.
        let at = from_ms(now.timestamp_millis() + (now_ms() - tick_start));
        if let Some(cron) = cron.as_deref().filter(|c| !c.is_empty()) {
            let next_run = next_cron(cron, tz.as_deref().unwrap_or(&config().default_tz), at)?;
            deps.db.query("UPDATE jobs SET last_run=$2, run_at=$3, attempts=0 WHERE id=$1", params![id, now, next_run]).await?;
        } else if !ok && (attempts as usize) < RETRY_MS.len() {
            let retry = from_ms(now.timestamp_millis() + RETRY_MS[attempts.max(0) as usize]);
            deps.db.query("UPDATE jobs SET attempts=attempts+1, run_at=$2 WHERE id=$1", params![id, retry]).await?;
        } else {
            deps.db.query("UPDATE jobs SET last_run=$2, active=false WHERE id=$1", params![id, now]).await?;
        }
        next = if count < 50 { claim(deps, now).await? } else { None };
    }
    Ok(count)
}

/// Clears the busy flag however the tick ends.
struct Busy(Arc<AtomicBool>);
impl Drop for Busy {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Spawns the 30-second loop.
pub fn start_loop(deps: SchedulerDeps, interval: std::time::Duration) {
    // A tick that runs long (a busy 07:00) isn't joined by the next one from the same instance.
    let busy = Arc::new(AtomicBool::new(false));
    let tick = move || {
        if busy.swap(true, Ordering::SeqCst) {
            return;
        }
        let guard = Busy(busy.clone());
        let deps = deps.clone();
        tokio::spawn(async move {
            let _guard = guard;
            if let Err(e) = run_due(&deps, Utc::now()).await {
                error!(err = %format!("{e:#}"), "scheduler tick failed");
            }
        });
    };
    tick();
    tokio::spawn(async move {
        let mut iv = tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
        iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            iv.tick().await;
            tick();
        }
    });
}

#[derive(Debug, Clone, Default)]
pub struct PushOpts { pub exempt: bool, pub buttons: Option<Vec<Button>>, pub now: Option<DateTime<Utc>> }

/// `Number(x)` for a JSON value.
fn number_of(v: &Value) -> f64 {
    match v {
        Value::Null => 0.0,
        Value::Bool(b) => if *b { 1.0 } else { 0.0 },
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(s) => js_number(s),
        Value::Array(a) if a.is_empty() => 0.0,
        Value::Array(a) if a.len() == 1 => match &a[0] {
            Value::Array(_) | Value::Object(_) => f64::NAN,
            Value::Null => 0.0,
            x => js_number(&match x { Value::String(s) => s.clone(), o => o.to_string() }),
        },
        _ => f64::NAN,
    }
}

/// A proactive ping: quiet hours and the daily cap apply unless exempt. true if delivered.
///
/// Proactive send with quiet-hours and daily-cap enforcement.
/// `exempt` bypasses the cap (user-requested reminders, medication slots).
/// Returns false if suppressed; the caller can reschedule to the next allowed time.
pub async fn push(deps: &SchedulerDeps, user: &User, kind: &str, text: &str, opts: PushOpts) -> Result<bool> {
    let now = opts.now.unwrap_or_else(Utc::now);
    if !opts.exempt {
        if in_quiet_hours(now, &user.tz, user.quiet_start, user.quiet_end) {
            return Ok(false);
        }
        // A quiet day the person asked for: only what they set themselves (reminders, doses, check-ins) gets through.
        let quiet_until = number_of(user.pref("quietUntil"));
        if quiet_until > now.timestamp_millis() as f64 {
            return Ok(false);
        }
        // Calm mode: nudges wait for the morning brief instead of arriving as pings.
        if user.pref("calm") == &Value::Bool(true) && kind != "digest" {
            return Ok(false);
        }
        let day = local_day(now, &user.tz);
        let c = deps
            .db
            .one(
                "SELECT count(*)::text AS n FROM pushes WHERE user_id=$1 AND kind NOT IN ('reminder','medication') AND (sent_at AT TIME ZONE $2)::date = $3::date",
                params![user.id, user.tz.as_str(), day],
            )
            .await?;
        if c.map(|r| r.num("n")).unwrap_or(0.0) >= config().max_pushes_per_day {
            return Ok(false);
        }
    }
    // The kind travels with it so a lock-screen notification can keep health, mood and safety details private.
    let mut reply = Reply::text(text);
    reply.att.buttons = opts.buttons;
    reply.kind = Some(kind.to_string());
    let ok = deps.send(user, reply).await;
    if ok {
        deps.db.query("INSERT INTO pushes (user_id, kind, sent_at) VALUES ($1,$2,$3)", params![user.id, kind, now]).await?;
    }
    Ok(ok)
}
