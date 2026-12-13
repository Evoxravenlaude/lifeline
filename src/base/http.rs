//! One shared HTTP client (connection pooling, rustls). TypeScript used the global fetch.
//! No default timeout, like fetch: set `.timeout(...)` per request where TypeScript used AbortSignal.timeout.
//!
//! TCP keepalive starts after 60 s idle, not reqwest's 15 s: a pooled connection is dropped after 30 s idle anyway,
//! and the Telegram long poll (50 s) would otherwise send a probe every 15 s while it waits. A long poll that dies
//! is caught by its own request timeout instead.

use std::sync::LazyLock;

static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .user_agent("lifeline")
        .pool_idle_timeout(std::time::Duration::from_secs(30))
        .tcp_keepalive(std::time::Duration::from_secs(60))
        .build()
        .expect("http client")
});

/// The shared client. Cheap to clone if you need an owned one.
pub fn client() -> &'static reqwest::Client {
    &CLIENT
}
