//! Port of `lifeline-ts/src/core/log.ts` (pino): one JSON object per line on stdout. Use the `tracing` macros:
//! `info!(migration = m.id, "migration applied")` is pino's `log.info({ migration: m.id }, "migration applied")`.
//! LOG_LEVEL (trace|debug|info|warn|error) works as it did with pino; default info.

pub fn init() {
    let level = std::env::var("LOG_LEVEL").unwrap_or_else(|_| "info".into());
    let filter = tracing_subscriber::EnvFilter::try_new(format!("{level},hyper=warn,reqwest=warn,tokio_postgres=warn,rustls=warn"))
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .json()
        .flatten_event(true)
        .with_current_span(false)
        .with_span_list(false)
        .with_target(false)
        .with_env_filter(filter)
        .try_init();
}
