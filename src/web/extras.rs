//! Port of `lifeline-ts/src/web/extras.ts` (102 lines of TypeScript).
//!
//! Pages and images the bot links to: the picture card shown above the Telegram menu, and shared plans.
//! Mounted by src/web/server.rs; owned separately so the sign-in work there and this can move independently.
//!
//! Card links are signed (person, card and minute), expire in half an hour (Telegram fetches the picture once, when the
//! message is sent or edited), and the picture holds only what the menu text under it says anyway.
#![allow(unused_imports)]

use crate::base::cards::{home_svg, page_svg, render_png, HomeCard, PageCard, Stat, CARD_WIDTH};
use crate::base::handler::get_user_by_id;
use crate::base::money::money;
use crate::base::time::in_quiet_hours;
use crate::prelude::*;
use crate::telegram::panels::home_facts;
use crate::web::server::http::{bytes_at, empty, header, query, Res};
use crate::web::server::jsv::{safe_eq_bytes, to_base36};
use crate::web::server::AppState;
use crate::web::views::lux;
use axum::extract::{Path, RawQuery, State};
use hmac::{Hmac, Mac};
use indexmap::IndexMap;
use sha2::{Digest, Sha256};
use std::sync::{LazyLock, Mutex};

fn key() -> Vec<u8> {
    Sha256::digest(format!("lifeline-cards:{}", config().telegram_token).as_bytes()).to_vec()
}
fn sign(s: &str) -> String {
    let mut m = <Hmac<Sha256> as Mac>::new_from_slice(&key()).expect("hmac key");
    m.update(s.as_bytes());
    hex::encode(m.finalize().into_bytes())[..32].to_string()
}

pub struct Page { pub title: &'static str, pub plate: &'static str, pub pose: &'static str, pub subtitle: Option<&'static str> }

pub const PAGES: [(&str, Page); 8] = [
    ("today", Page { title: "Today", plate: "event", pose: "ontoit", subtitle: None }),
    ("lists", Page { title: "Your lists", plate: "list", pose: "noted", subtitle: None }),
    ("health", Page { title: "Body and mind", plate: "dose", pose: "noted", subtitle: Some("Kept between us") }),
    ("money", Page { title: "Money", plate: "money", pose: "noted", subtitle: Some("This week, so far") }),
    ("trips", Page { title: "Trips", plate: "trip", pose: "carrying", subtitle: None }),
    ("play", Page { title: "Play", plate: "hack", pose: "cheers", subtitle: Some("A quick game") }),
    ("settings", Page { title: "Settings", plate: "scout", pose: "thinking", subtitle: Some("Tap to change") }),
    ("everything", Page { title: "Everything", plate: "class", pose: "hello", subtitle: Some("In drawers, not a wall") }),
];

/// `CARD_KINDS`: "home" and every page.
pub fn card_kinds() -> Vec<&'static str> {
    std::iter::once("home").chain(PAGES.iter().map(|(k, _)| *k)).collect()
}

fn page(kind: &str) -> Option<&'static Page> {
    PAGES.iter().find(|(k, _)| *k == kind).map(|(_, p)| p)
}

/// A signed, expiring address for one person's card, or None when the server has no public https address
/// (Telegram must be able to fetch it). The minute in it makes Telegram fetch a fresh picture each time.
pub fn card_url(user_id: i64, kind: &str, now: DateTime<Utc>) -> Option<String> {
    let c = config();
    let base = c.public_url.strip_suffix('/').unwrap_or(&c.public_url);
    if !base.starts_with("https://") || c.telegram_token.is_empty() || !card_kinds().contains(&kind) {
        return None;
    }
    let ms = now.timestamp_millis();
    let exp = ms.div_euclid(1000) + 30 * 60;
    let v = to_base36(ms.div_euclid(60_000));
    Some(format!("{base}/card/{kind}.png?u={user_id}&e={exp}&v={v}&s={}", sign(&format!("{user_id}.{kind}.{exp}.{v}"))))
}

/// Whether a card address checks out. `user_id` and `exp` are JS numbers, as read from the query.
pub fn card_ok(user_id: f64, kind: &str, exp: f64, sig: &str, now: DateTime<Utc>, v: &str) -> bool {
    if config().telegram_token.is_empty() {
        return false; // the signing key comes from the bot token; without one, nothing is signed
    }
    let now_ms = now.timestamp_millis() as f64;
    if !exp.is_finite() || exp * 1000.0 < now_ms || exp * 1000.0 > now_ms + 31.0 * 60_000.0 || !js_re!(r"^[0-9a-f]{32}$").test(sig) {
        return false;
    }
    let want = sign(&format!("{}.{kind}.{}.{v}", js_num_str(user_id), js_num_str(exp)));
    safe_eq_bytes(want.as_bytes(), sig.as_bytes())
}

fn pose_for(hour: u32, quiet: bool, pending: i64) -> &'static str {
    if quiet {
        "asleep"
    } else if pending != 0 {
        "waiting"
    } else if hour < 12 {
        "hello"
    } else if hour < 18 {
        "ontoit"
    } else {
        "later"
    }
}

/// The picture for a card: built from live data each time (cached for a minute by the route).
pub async fn card_png(db: &Db, user_id: i64, kind: &str, now: DateTime<Utc>) -> Result<Option<Vec<u8>>> {
    let Some(user) = get_user_by_id(db, user_id).await? else { return Ok(None) };
    if kind == "home" {
        let f = home_facts(db, &user, now).await?;
        let quiet = in_quiet_hours(now, &user.tz, user.quiet_start, user.quiet_end);
        let stat = |label: String, value: String, plate: &str| Stat { label, value, plate: plate.to_string() };
        let svg = home_svg(&HomeCard {
            greeting: f.greeting.clone(),
            date: f.date.clone(),
            pose: pose_for(f.hour, quiet, f.pending).to_string(),
            stats: vec![
                stat("Next".into(), f.next.as_ref().map(|n| format!("{}, {}", n.title, n.at)).unwrap_or_else(|| "A clear day".into()), "event"),
                stat(
                    if f.pending != 0 { "Waiting on you".into() } else { "On your lists".into() },
                    if f.pending != 0 {
                        format!("{} to answer", f.pending)
                    } else if f.open != 0 {
                        format!("{} open", f.open)
                    } else {
                        "All clear".into()
                    },
                    if f.pending != 0 { "rem" } else { "list" },
                ),
                stat("This week".into(), f.spent.as_ref().map(|s| format!("{} spent", money(s.amount, &s.currency))).unwrap_or_else(|| "Nothing spent".into()), "money"),
            ],
        });
        return Ok(Some(render_png(&svg, CARD_WIDTH).await?));
    }
    let Some(p) = page(kind) else { return Ok(None) };
    let subtitle = if kind == "today" { Some(lux::long_day(&now.with_timezone(&lux::tz_of(&user.tz)))) } else { p.subtitle.map(str::to_string) };
    let svg = page_svg(&PageCard { title: p.title.into(), subtitle, plate: p.plate.into(), pose: p.pose.into(), lines: None });
    Ok(Some(render_png(&svg, CARD_WIDTH).await?))
}

static CACHE: LazyLock<Mutex<IndexMap<String, (i64, Arc<Vec<u8>>)>>> = LazyLock::new(|| Mutex::new(IndexMap::new()));

/// GET /card/:file
pub async fn card_route(State(st): State<AppState>, Path(file): Path<String>, RawQuery(q): RawQuery) -> Res {
    let q = q.as_deref();
    let m = js_re!(r"^([a-z]+)\.png$").exec(&file);
    let kind = m.as_ref().map(|m| m.str(1).to_string()).unwrap_or_default();
    let num = |k: &str| query(q, k).map(|s| js_number(&s)).unwrap_or(f64::NAN);
    let (user_id, exp) = (num("u"), num("e"));
    let sig = query(q, "s").unwrap_or_default();
    let v = query(q, "v").unwrap_or_default();
    let is_int = user_id.is_finite() && user_id.fract() == 0.0;
    if m.is_none() || !card_kinds().contains(&kind.as_str()) || !is_int || !card_ok(user_id, &kind, exp, &sig, Utc::now(), &v) {
        return Ok(empty(404));
    }
    let id = format!("{}.{kind}.{v}", js_num_str(user_id));
    let hit = CACHE.lock().unwrap_or_else(|e| e.into_inner()).get(&id).cloned();
    let png = match hit {
        Some((at, png)) if now_ms() - at <= 60_000 => png,
        _ => match card_png(&st.db, user_id as i64, &kind, Utc::now()).await {
            Ok(None) => return Ok(empty(404)),
            Ok(Some(png)) => {
                let png = Arc::new(png);
                let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
                // A card older than a minute is never served again (it's redrawn), so it needn't wait for 300 newer
                // ones to push it out, as it did in the TypeScript.
                let now = now_ms();
                c.retain(|_, (at, _)| now - *at <= 60_000);
                c.insert(id, (now, png.clone()));
                if c.len() > 300 {
                    c.shift_remove_index(0);
                }
                png
            }
            Err(e) => {
                warn!(err = %e, kind = %kind, "card render failed");
                return Ok(empty(500));
            }
        },
    };
    let r = header(bytes_at(200, png.to_vec(), "image/png"), "cache-control", "private, max-age=60");
    Ok(header(r, "x-robots-tag", "noindex"))
}
