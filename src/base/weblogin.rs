//! Port of `lifeline-ts/src/core/weblogin.ts` (57 lines of TypeScript).
//!
//! Signing in on the web through the bot itself, for when the Telegram login
//! widget can't be used (domain not set in BotFather, or its confirmation
//! lands in the "Telegram" service chat and gets missed).
//!
//!   1. The page asks for a request and opens t.me/<bot>?start=web_<id>.
//!   2. The bot asks "Sign in on the web?" with Yes / No. Only Yes approves it,
//!      so a link someone else sends you can't sign them in as you.
//!   3. The page polls; once approved, that one browser gets a session.
//!
//! Requests live in memory for five minutes and can be used once. One server
//! instance is assumed, which is how lifeline runs on Railway.
#![allow(unused_imports)]

use crate::prelude::*;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

#[derive(Debug, Clone, Copy, PartialEq)]
enum State { Waiting, Approved, Declined, Used }

/// "signin": sign this browser in. "link": add this Telegram account to the web account `for_user_id` (named `for_name`).
#[derive(Debug, Clone)]
struct LoginRequest { created_at: i64, user_id: Option<i64>, state: State, purpose: &'static str, for_user_id: Option<i64>, for_name: Option<String> }

const TTL_MS: i64 = 5 * 60_000;
static REQUESTS: LazyLock<Mutex<HashMap<String, LoginRequest>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn sweep(map: &mut HashMap<String, LoginRequest>) {
    let now = now_ms();
    map.retain(|_, v| now - v.created_at <= TTL_MS);
}

fn requests() -> std::sync::MutexGuard<'static, HashMap<String, LoginRequest>> {
    let mut g = REQUESTS.lock().unwrap_or_else(|e| e.into_inner());
    sweep(&mut g);
    g
}

/// `startWebLogin(link?)`: `link` is (forUserId, forName).
pub fn start_web_login(link: Option<(i64, Option<String>)>) -> String {
    let mut g = requests();
    let id = crate::web::server::jsv::b64url(&crate::web::server::jsv::random_bytes(12));
    let (purpose, for_user_id, for_name) = match link {
        Some((uid, name)) => ("link", Some(uid), name),
        None => ("signin", None, None),
    };
    g.insert(id.clone(), LoginRequest { created_at: now_ms(), user_id: None, state: State::Waiting, purpose, for_user_id, for_name });
    id
}

#[derive(Debug, Clone, PartialEq)]
pub struct LoginPurpose { pub purpose: &'static str, pub for_name: Option<String> }

/// What a request is for, so the bot can say it plainly ("add this Telegram to Ada's account?").
pub fn web_login_purpose(id: &str) -> Option<LoginPurpose> {
    let g = requests();
    g.get(id).filter(|r| r.state == State::Waiting).map(|r| LoginPurpose { purpose: r.purpose, for_name: r.for_name.clone() })
}

/// Called by the bot when the person taps Yes or No. "ok" | "expired"
pub fn answer_web_login(id: &str, user_id: i64, approve: bool) -> &'static str {
    let mut g = requests();
    match g.get_mut(id) {
        Some(r) if r.state == State::Waiting => {
            r.user_id = Some(user_id);
            r.state = if approve { State::Approved } else { State::Declined };
            "ok"
        }
        _ => "expired",
    }
}

pub fn web_login_exists(id: &str) -> bool {
    requests().get(id).is_some_and(|r| r.state == State::Waiting)
}

/// What the page sees when it polls.
#[derive(Debug, Clone, PartialEq)]
pub enum Poll { Waiting, Declined, Expired, Approved(i64) }

impl Poll {
    pub fn state(&self) -> &'static str {
        match self {
            Poll::Waiting => "waiting",
            Poll::Declined => "declined",
            Poll::Expired => "expired",
            Poll::Approved(_) => "approved",
        }
    }
}

/// Polled by the page. Returns the user id exactly once, when approved. `link_for`: `{ purpose: "link", forUserId }`;
/// None is `{ purpose: "signin" }`.
pub fn poll_web_login(id: &str, link_for: Option<i64>) -> Poll {
    let mut g = requests();
    let Some(r) = g.get_mut(id) else { return Poll::Expired };
    let want = if link_for.is_some() { "link" } else { "signin" };
    // A sign-in request can't be used to link, a link request only joins the account that asked for it.
    if r.state == State::Used || r.purpose != want || (want == "link" && r.for_user_id != link_for) {
        return Poll::Expired;
    }
    if r.state == State::Approved && r.user_id.is_some_and(|u| u != 0) {
        r.state = State::Used;
        return Poll::Approved(r.user_id.unwrap_or_default());
    }
    if r.state == State::Declined { Poll::Declined } else { Poll::Waiting }
}
