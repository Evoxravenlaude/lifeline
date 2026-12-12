//! Port of `lifeline-ts/src/core/dispatch.ts` (52 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

/// (externalId, reply)
pub type Sender = Arc<dyn Fn(String, Reply) -> BoxFuture<'static, Result<()>> + Send + Sync>;
/// Panics for sign-in-only channels, as TypeScript threw.
pub fn register_sender<F, Fut>(channel: Channel, f: F)
where F: Fn(String, Reply) -> Fut + Send + Sync + 'static, Fut: std::future::Future<Output = Result<()>> + Send + 'static {
    let _ = (channel, f); todo!("port: core")
}
/// Preferred channel first, then the fallback chain, ending in email. true if someone was reached.
pub async fn dispatch(db: &Db, user: &User, reply: &Reply) -> Result<bool> { todo!("port: core") }
