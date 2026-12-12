//! Port of `lifeline-ts/src/intent/thread.ts` (25 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

pub fn skip() -> &'static crate::js::JsRegex { js_re!(r"^(?:skip|no idea|not sure|dunno|don'?t know|whenever|later|leave it|no dates?|none|nothing|n\/?a|doesn'?t matter|just (?:create|make|add) it|without)\b", "i") }
pub fn open_thread(user: &User, now: DateTime<Utc>) -> Option<Thread> { todo!("port: time-nlp") }
pub async fn set_thread(db: &Db, user: &User, thread: Option<&Thread>) -> Result<()> { todo!("port: time-nlp") }
