//! Port of `lifeline-ts/src/index.ts`: register everything, open the database, schedule the system jobs, start
//! the channels and the web server, run the scheduler, and poll Telegram. `lifeline <command>` runs the CLI instead.

use lifeline::base::{config::config, db::get_db, handler::get_user_by_id, scheduler};
use lifeline::prelude::*;
use std::time::Duration as StdDuration;

fn main() -> anyhow::Result<()> {
    lifeline::base::config::load_dotenv();
    lifeline::base::log::init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    // A small circle needs few threads; fewer threads also means less memory. TOKIO_WORKER_THREADS overrides.
    let workers = std::env::var("TOKIO_WORKER_THREADS").ok().and_then(|v| v.parse().ok()).unwrap_or(2);
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(workers).enable_all().build()?;
    rt.block_on(async move {
        lifeline::boot::register_all();
        if !args.is_empty() {
            return lifeline::cli::run(args).await;
        }
        if let Err(e) = run().await {
            error!(err = %format!("{e:#}"), "fatal");
            std::process::exit(1);
        }
        Ok(())
    })
}

async fn run() -> Result<()> {
    let db = get_db().await?;

    // System jobs (idempotent). Minutes are jittered so nothing lands on :00.
    let mut system_jobs: Vec<(String, String)> = [
        ("poll_hackathons", "17 */6 * * *"),
        ("poll_launches", "23 */3 * * *"),
        ("poll_jobs", "41 */4 * * *"),
        ("poll_scout", "7 */12 * * *"),
        ("poll_polymarket", "*/2 * * * *"),
    ]
    .iter()
    .map(|(k, c)| (k.to_string(), c.to_string()))
    .collect();
    system_jobs.extend(lifeline::base::plugins::plugin_system_jobs());
    for (kind, cron) in system_jobs {
        // The Polymarket watcher returns at once when its feature is off, yet it would still be claimed and
        // rescheduled every two minutes (720 times a day). Park it while off; a boot with the feature on brings it back.
        if kind == "poll_polymarket" && !config().enable_polymarket_shadow {
            db.exec("UPDATE jobs SET active=false WHERE kind=$1 AND active AND user_id IS NULL", params![kind.as_str()]).await?;
            continue;
        }
        let exists = db.one("SELECT 1 FROM jobs WHERE kind=$1 AND active AND user_id IS NULL", params![kind.as_str()]).await?;
        if exists.is_none() {
            scheduler::schedule(&db, scheduler::NewJob { kind, cron: Some(cron), tz: Some("UTC".into()), ..Default::default() }).await?;
        }
    }
    lifeline::modules::prices::ensure_price_job(&db).await?;

    // Channels
    let mut bot_username = String::new();
    let mut bot = None;
    if !config().telegram_token.is_empty() {
        let b = lifeline::telegram::bot::create_bot(db.clone()).await?;
        bot_username = b.username().await?;
        bot = Some(b);
    } else {
        warn!("TELEGRAM_BOT_TOKEN not set; running web/SMS/iMessage only");
    }
    lifeline::channels::sms::register_sms();
    lifeline::channels::imessage::register_imessage();
    lifeline::channels::email::register_email();
    lifeline::web::server::start_web(db.clone(), bot_username.clone()).await?;

    let send_db = db.clone();
    let user_db = db.clone();
    scheduler::start_loop(
        scheduler::SchedulerDeps {
            db: db.clone(),
            send: Arc::new(move |user, reply| {
                let db = send_db.clone();
                Box::pin(async move { lifeline::base::dispatch::dispatch(&db, &user, &reply).await.unwrap_or(false) })
            }),
            get_user: Arc::new(move |id| {
                let db = user_db.clone();
                Box::pin(async move { get_user_by_id(&db, id).await.ok().flatten() })
            }),
        },
        StdDuration::from_secs(30),
    );
    lifeline::modules::trading::start_pumpfun_watcher(db.clone());

    let members = db.one("SELECT count(*)::text AS n FROM users", []).await?.map(|r| r.string("n")).unwrap_or_else(|| "0".into());
    let c = config();
    info!(
        circle = %format!("{members} of {}", c.max_users),
        owners = c.allowed_user_ids.len(),
        model = lifeline::intent::providers::provider_name().unwrap_or("rules-only"),
        stt = !c.openai_key.is_empty(),
        sms = %lifeline::channels::sms::sms_provider().map(str::to_string).unwrap_or_else(|| "false".into()),
        imessage = %if c.imessage_provider.is_empty() { "false".to_string() } else { c.imessage_provider.clone() },
        email = !c.smtp_url.is_empty(),
        web = c.port,
        "lifeline starting"
    );

    match bot {
        Some(b) => {
            info!(username = %bot_username, "telegram polling");
            tokio::select! {
                r = b.run() => r?,
                _ = shutdown() => {}
            }
        }
        None => shutdown().await,
    }
    Ok(())
}

/// SIGTERM (a Railway redeploy) or Ctrl-C.
async fn shutdown() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("signal handler");
        tokio::select! { _ = term.recv() => {}, _ = tokio::signal::ctrl_c() => {} }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
