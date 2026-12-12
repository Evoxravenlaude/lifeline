//! Port of `lifeline-ts/src/web/replies.ts` (29 lines of TypeScript).
//!
//! A reply on its way to the web page. Everything an action attached goes along as it is (pictures, voice, buttons),
//! and a file is checked first: real base64, a plain file name with no folders in it, and a sensible type.
//! The page offers it as a "Save <name>" link.
#![allow(unused_imports)]

use crate::prelude::*;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PageFile { pub data: String, pub name: String, pub mime: String }

/// About 15 MB of bytes, as base64. A reply carrying more than that isn't something to hand to a browser.
const MAX_B64: usize = 20_000_000;

/// A file fit for the page, or None when it isn't one.
pub fn page_file(f: &Value) -> Option<PageFile> {
    let o = f.as_object()?;
    let data = o.get("data").and_then(Value::as_str)?;
    if data.is_empty() || js_len(data) > MAX_B64 || !js_re!(r"^[A-Za-z0-9+/]+={0,2}$").test(data) {
        return None;
    }
    let name = o.get("name").and_then(Value::as_str).unwrap_or("");
    let base = js_re!(r"[\\/]").split(name).pop().unwrap_or_default();
    let clean = js_re!(r#"[\u0000-\u001f\u007f<>:"|?*]"#, "g").replace(&base, "-");
    let clean = js_re!(r"^[.\s]+").replace(&clean, "");
    let clean = js_re!(r"\s+", "g").replace(&clean, " ");
    let clean = js_slice(js_trim(&clean), 0, Some(120));
    let mime = match o.get("mime").and_then(Value::as_str) {
        Some(m) if js_re!(r"^[a-z]+\/[a-z0-9.+-]+$", "i").test(m) => m.to_lowercase(),
        _ => "application/octet-stream".into(),
    };
    Some(PageFile { data: data.to_string(), name: if clean.is_empty() { "lifeline-file".into() } else { clean }, mime })
}

/// The same reply with its file checked: kept when it's sound, left off when it isn't.
pub fn page_reply(r: Value) -> Value {
    let Value::Object(mut m) = r else { return r };
    if !m.contains_key("file") {
        return Value::Object(m);
    }
    let file = m.shift_remove("file").unwrap_or(Value::Null);
    if let Some(ok) = page_file(&file) {
        m.insert("file".into(), serde_json::to_value(ok).unwrap_or(Value::Null));
    }
    Value::Object(m)
}
