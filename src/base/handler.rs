//! Port of `lifeline-ts/src/core/handler.ts` (417 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

pub use crate::policy::types::{Channel, Reply, SIGN_IN_ONLY};
#[derive(Debug, Clone, Default)]
pub struct EnsureOpts { pub prefs: Option<Map<String, Value>>, pub email: Option<String> }
pub async fn find_user_by_identity(db: &Db, channel: Channel, external_id: &str) -> Result<Option<User>> { todo!("port: ai") }
pub async fn ensure_user(db: &Db, channel: Channel, external_id: &str, name: Option<&str>, opts: EnsureOpts) -> Result<User> { todo!("port: ai") }
pub async fn get_user_by_id(db: &Db, id: i64) -> Result<Option<User>> { todo!("port: ai") }
#[derive(Debug, Clone, PartialEq)]
pub struct Identity { pub channel: String, pub external_id: String }
pub async fn identities_of(db: &Db, user_id: i64) -> Result<Vec<Identity>> { todo!("port: ai") }
pub async fn create_link_code(db: &Db, user_id: i64, channel: Option<Channel>) -> Result<String> { todo!("port: ai") }
pub async fn redeem_link_code(db: &Db, code: &str, channel: Channel, external_id: &str) -> Result<Option<User>> { todo!("port: ai") }
pub fn render_decision(d: &crate::policy::engine::Decision) -> Reply { todo!("port: ai") }
/// `handleMessage` options.
#[derive(Clone)]
pub struct MsgOpts {
    pub forwarded: bool, pub channel: Channel, pub now: Option<DateTime<Utc>>,
    pub progress: Option<StepFn>, pub note: Option<StepFn>, pub draft: Option<DraftFn>,
    pub stop: Option<tokio_util::sync::CancellationToken>, pub voice: bool,
}
impl MsgOpts {
    pub fn new(channel: Channel) -> MsgOpts { MsgOpts { forwarded: false, channel, now: None, progress: None, note: None, draft: None, stop: None, voice: false } }
}
pub async fn handle_message(db: &Db, user: &User, text: &str, opts: MsgOpts) -> Result<Reply> { todo!("port: ai") }
pub async fn handle_callback(db: &Db, user: &User, data: &str, now: DateTime<Utc>) -> Result<Reply> { todo!("port: ai") }
pub fn buttons_as_text(r: &Reply) -> String { todo!("port: ai") }
pub async fn handle_photo(db: &Db, user: &User, image: Vec<u8>, mime: &str, caption: &str, channel: Channel) -> Result<Reply> { todo!("port: ai") }
