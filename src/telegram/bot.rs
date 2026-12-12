//! Port of `lifeline-ts/src/telegram/bot.ts` (968 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

/// The Telegram bot (grammY in TypeScript). Long polling, chats handled concurrently, each chat in order.
pub struct Bot { pub db: Db }
pub async fn create_bot(db: Db) -> Result<Bot> { todo!("port: telegram") }
impl Bot {
    /// getMe().username
    pub async fn username(&self) -> Result<String> { todo!("port: telegram") }
    /// deleteWebhook, then poll until shutdown (backs off on 409 while an old container still polls).
    pub async fn run(self) -> Result<()> { todo!("port: telegram") }
}
