//! One shared HTTP client (connection pooling, rustls). TypeScript used the global fetch.
//! No default timeout, like fetch: set `.timeout(...)` per request where TypeScript used AbortSignal.timeout.

use std::sync::LazyLock;

static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .user_agent("lifeline")
        .pool_idle_timeout(std::time::Duration::from_secs(30))
        .build()
        .expect("http client")
});

/// The shared client. Cheap to clone if you need an owned one.
pub fn client() -> &'static reqwest::Client {
    &CLIENT
}
