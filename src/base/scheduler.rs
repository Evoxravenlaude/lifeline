//! Port of `lifeline-ts/src/core/scheduler.ts` (191 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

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
pub async fn schedule(db: &Db, j: NewJob) -> Result<i64> { todo!("port: core") }
pub async fn cancel_job(db: &Db, id: i64) -> Result<()> { todo!("port: core") }
pub async fn rezone(db: &Db, user_id: i64, tz: &str, digest_hour: Option<i64>, now: Option<DateTime<Utc>>) -> Result<()> { todo!("port: core") }
pub fn next_cron(expr: &str, tz: &str, from: DateTime<Utc>) -> Result<DateTime<Utc>> { todo!("port: core") }
pub async fn run_due(deps: &SchedulerDeps, now: DateTime<Utc>) -> Result<usize> { todo!("port: core") }
/// Spawns the 30-second loop.
pub fn start_loop(deps: SchedulerDeps, interval: std::time::Duration) { todo!("port: core") }
#[derive(Debug, Clone, Default)]
pub struct PushOpts { pub exempt: bool, pub buttons: Option<Vec<Button>>, pub now: Option<DateTime<Utc>> }
/// A proactive ping: quiet hours and the daily cap apply unless exempt. true if delivered.
pub async fn push(deps: &SchedulerDeps, user: &User, kind: &str, text: &str, opts: PushOpts) -> Result<bool> { todo!("port: core") }
