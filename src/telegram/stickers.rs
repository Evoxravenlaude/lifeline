//! Port of `lifeline-ts/src/telegram/stickers.ts` (51 lines of TypeScript).
//!
//! Pip's own sticker set, made from assets/pip/*.png (rendered from the website's Pip by
//! scripts/dev/render-pip.cjs). The bot creates the set the first time it can, then keeps only the
//! Telegram file ids in memory, so sending one later costs nothing but an id.
//! Used sparingly, at real moments: the first hello, a streak, the week wrapped, a stumble.

use crate::prelude::*;
use crate::telegram::bot::api::{Api, InputFile, TgError};
use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{LazyLock, Mutex};

/// Order matters: Telegram keeps stickers in the order they were added. New poses go at the end.
pub const POSES: [&str; 10] = ["hello", "noted", "thinking", "waiting", "carrying", "asleep", "oops", "cheers", "later", "ontoit"];

static IDS: LazyLock<Mutex<HashMap<&'static str, String>>> = LazyLock::new(Default::default);
static TRIED: AtomicI64 = AtomicI64::new(0);

fn ids() -> std::sync::MutexGuard<'static, HashMap<&'static str, String>> {
    IDS.lock().unwrap_or_else(|e| e.into_inner())
}

/// `assets/pip`. The TypeScript resolved it from its own file; the app runs from the project root (Docker too),
/// so here it is found from the working directory.
fn dir() -> std::path::PathBuf {
    std::env::current_dir().unwrap_or_default().join("assets").join("pip")
}
pub fn set_name(bot_username: &str) -> String {
    format!("pip_by_{bot_username}")
}

fn sticker_input(id: &str, pose: &str) -> Value {
    json!({ "sticker": format!("attach://{id}"), "format": "static", "emoji_list": ["🐢"], "keywords": ["pip", "lifeline", pose] })
}

/// Find or make the set. Safe to call often: it does real work at most once every ten minutes until it succeeds.
pub async fn ensure_pip(api: &Api, db: &Db, bot_username: &str) {
    if ids().len() == POSES.len() || now_ms() - TRIED.load(Ordering::SeqCst) < 10 * 60_000 || bot_username.is_empty() {
        return;
    }
    TRIED.store(now_ms(), Ordering::SeqCst);
    let name = set_name(bot_username);
    if let Err(e) = try_ensure(api, db, &name).await {
        let err = match e.downcast_ref::<TgError>() {
            Some(t) => t.desc_or_message(),
            None => e.to_string(),
        };
        warn!(err = %err, "pip stickers not ready");
    }
}

async fn try_ensure(api: &Api, db: &Db, name: &str) -> Result<()> {
    let mut set = api.call("getStickerSet", json!({ "name": name })).await.ok();
    let files: Vec<std::path::PathBuf> = POSES.iter().map(|p| dir().join(format!("{p}.png"))).collect();
    if !files.iter().all(|f| f.exists()) {
        warn!(dir = %dir().display(), "pip sticker images missing");
        return Ok(());
    }
    let owner = match config().allowed_user_ids.first() {
        Some(o) => *o,
        None => {
            let r = db.one("SELECT telegram_id::text AS id FROM users WHERE telegram_id IS NOT NULL ORDER BY id LIMIT 1", params![]).await?;
            let n = r.and_then(|r| r.str("id")).map(|s| js_number(&s)).unwrap_or(0.0);
            if n.is_finite() { n as i64 } else { 0 }
        }
    };
    let count = |s: &Option<Value>| s.as_ref().and_then(|s| s.get("stickers")).and_then(Value::as_array).map(|a| a.len()).unwrap_or(0);
    if set.is_none() {
        if owner == 0 {
            return Ok(()); // nobody has started the bot yet; try again later
        }
        let mut stickers = Vec::new();
        let mut parts = Vec::new();
        for (i, p) in POSES.iter().enumerate() {
            let id = format!("file{i}");
            stickers.push(sticker_input(&id, p));
            parts.push((id, InputFile::from_path(&files[i])?));
        }
        api.call_files("createNewStickerSet", json!({ "user_id": owner, "name": name, "title": "Pip, from lifeline", "stickers": stickers }), parts).await?;
        set = Some(api.call("getStickerSet", json!({ "name": name })).await?);
    } else if count(&set) < POSES.len() && owner != 0 {
        for (i, pose) in POSES.iter().enumerate().skip(count(&set)) {
            let part = ("file0".to_string(), InputFile::from_path(&files[i])?);
            api.call_files("addStickerToSet", json!({ "user_id": owner, "name": name, "sticker": sticker_input("file0", pose) }), vec![part]).await?;
        }
        set = Some(api.call("getStickerSet", json!({ "name": name })).await?);
    }
    let stickers = set.as_ref().and_then(|s| s.get("stickers")).and_then(Value::as_array).cloned().unwrap_or_default();
    {
        let mut g = ids();
        for (i, s) in stickers.iter().take(POSES.len()).enumerate() {
            g.insert(POSES[i], s.get("file_id").and_then(Value::as_str).unwrap_or("").to_string());
        }
    }
    info!(set = name, stickers = ids().len(), "pip stickers ready");
    Ok(())
}

/// A pose's sticker file id, once the set is ready.
pub fn pip_sticker(pose: Option<&str>) -> Option<String> {
    pose.and_then(|p| ids().get(p).cloned()).filter(|s| !s.is_empty())
}
