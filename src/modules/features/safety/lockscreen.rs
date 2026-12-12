//! Port of `lifeline-ts/src/modules/features/safety/lockscreen.ts` (81 lines of TypeScript).
//!
//! The emergency card as a lock-screen picture: a phone-shaped PNG (1080x2340), dark and calm, with the card in
//! light paper below the clock. The top third stays empty so the phone's clock and date sit on plain dark.
//! Only the fields the person put on their card are drawn. The card fonts only carry Latin letters, so anything
//! else is left off the picture and the caller says so.

use super::shared::trim_end_js;
use crate::base::cards::{esc, latin, plate, plate_card, render_png, C};
use crate::prelude::*;

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {}

pub const LOCK_W: i64 = 1080;
pub const LOCK_H: i64 = 2340;
/// `Math.round(LOCK_H / 3)`: the clock's third
const CLEAR: i64 = 780;
const X: i64 = 84;
const PAD: i64 = 60;
const CARD_W: i64 = LOCK_W - 2 * X - 10;
const TEXT_W: i64 = CARD_W - 2 * PAD;
const TOP: i64 = CLEAR + 50;
/// the bottom keeps clear of the torch and camera shortcuts
const BOTTOM_MAX: i64 = LOCK_H - 230;

#[derive(Debug, Clone, PartialEq)]
pub struct LockField {
    pub label: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LockCard {
    pub name: Option<String>,
    pub fields: Vec<LockField>,
    pub updated: String,
}

/// Letters the picture's fonts can't draw (other scripts, emoji). Currency signs are written as codes by latin(), so they're fine.
fn undrawn() -> &'static crate::js::JsRegex {
    js_re!(r"[^\s -ɏ‘-”–…€₦₹₩₱₺₽₴₵₫₪฿]", "u")
}

pub fn lock_drops_something(c: &LockCard) -> bool {
    std::iter::once(c.name.clone().unwrap_or_default()).chain(c.fields.iter().map(|f| f.value.clone())).any(|s| undrawn().test(&s))
}

fn has_name(c: &LockCard) -> bool {
    c.name.as_deref().is_some_and(|n| !n.is_empty())
}

/// Wrap by an average letter width (EB Garamond runs about half an em); a long word is cut to fit.
fn wrap(text: &str, size: i64, max_lines: usize) -> Vec<String> {
    let per = 8i64.max((TEXT_W as f64 / (size as f64 * 0.48)).floor() as i64);
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    for w0 in text.split(' ') {
        let mut w = w0.to_string();
        while js_len(&w) as i64 > per {
            if !line.is_empty() {
                lines.push(std::mem::take(&mut line));
            }
            lines.push(js_slice(&w, 0, Some(per as isize)));
            w = js_slice(&w, per as isize, None);
        }
        if line.is_empty() {
            line = w;
        } else if js_len(&format!("{line} {w}")) as i64 <= per {
            line = format!("{line} {w}");
        } else {
            lines.push(std::mem::replace(&mut line, w));
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    if lines.len() > max_lines {
        let mut kept: Vec<String> = lines[..max_lines].to_vec();
        let last = &kept[max_lines - 1];
        kept[max_lines - 1] = format!("{}…", trim_end_js(&js_slice(last, 0, Some((per - 1) as isize))));
        return kept;
    }
    lines
}

struct Block {
    label: String,
    lines: Vec<String>,
}

struct Layout {
    size: i64,
    lead: i64,
    blocks: Vec<Block>,
    height: i64,
}

/// Lays the fields out at the largest size that fits between the clock and the bottom shortcuts.
fn layout(c: &LockCard) -> Layout {
    let fields: Vec<(String, String)> = c.fields.iter().map(|f| (latin(&f.label, 40), latin(&f.value, 400))).filter(|(_, v)| !v.is_empty()).collect();
    for (size, max_lines) in [(60, 4), (54, 4), (48, 4), (44, 3), (40, 3), (36, 2)] {
        let lead = js_round(size as f64 * 1.22) as i64;
        let blocks: Vec<Block> = fields.iter().map(|(l, v)| Block { label: l.clone(), lines: wrap(v, size, max_lines) }).collect();
        let head = 64 + if has_name(c) { 92 } else { 0 } + 56;
        let body: i64 = blocks.iter().map(|b| 46 + b.lines.len() as i64 * lead + 34).sum();
        let height = PAD + head + body + 60;
        if TOP + height <= BOTTOM_MAX || size == 36 {
            return Layout { size, lead, blocks, height: height.min(BOTTOM_MAX - TOP) };
        }
    }
    unreachable!("unreachable")
}

pub fn lock_screen_svg(c: &LockCard) -> String {
    let Layout { size, lead, blocks, height } = layout(c);
    let mut parts: Vec<String> = Vec::new();
    let mut y = TOP + PAD + 40;
    parts.push(format!(r#"<text x="{}" y="{y}" font-size="34" letter-spacing="4" fill="{}">IN CASE OF EMERGENCY</text>"#, X + PAD, C.ink2));
    y += 24;
    if has_name(c) {
        y += 84;
        parts.push(format!(r#"<text x="{}" y="{y}" font-size="76" font-family="Libre Caslon Display">{}</text>"#, X + PAD, esc(&latin(c.name.as_deref().unwrap_or(""), 26))));
    }
    y += 32;
    parts.push(format!(r#"<line x1="{}" y1="{y}" x2="{}" y2="{y}" stroke="{}" stroke-width="3"/>"#, X + PAD, X + CARD_W - PAD, C.line));
    for b in &blocks {
        if y + 46 + lead > TOP + height - 70 {
            break;
        }
        y += 62;
        parts.push(format!(r#"<text x="{}" y="{y}" font-size="36" font-style="italic" fill="{}">{}</text>"#, X + PAD, C.ink2, esc(&b.label)));
        y += 8;
        for l in &b.lines {
            if y + lead > TOP + height - 70 {
                break;
            }
            y += lead;
            parts.push(format!(r#"<text x="{}" y="{y}" font-size="{size}" fill="{}">{}</text>"#, X + PAD, C.ink, esc(l)));
        }
        y += 10;
    }
    parts.push(format!(r#"<text x="{}" y="{}" font-size="30" font-style="italic" fill="{}">Updated {}</text>"#, X + PAD, TOP + height - 40, C.ink3, esc(&latin(&c.updated, 30))));
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{LOCK_W}\" height=\"{LOCK_H}\" viewBox=\"0 0 {LOCK_W} {LOCK_H}\">\n  <rect width=\"{LOCK_W}\" height=\"{LOCK_H}\" fill=\"#1B1915\"/>\n  <g font-family=\"EB Garamond\" fill=\"{}\">\n    {}\n    {}\n  </g>\n</svg>",
        C.ink,
        plate_card(X as f64, TOP as f64, CARD_W as f64, height as f64, plate("hack"), 40.0),
        parts.join("\n    ")
    )
}

pub async fn lock_screen_png(c: &LockCard) -> Result<Vec<u8>> {
    render_png(&lock_screen_svg(c), LOCK_W as u32).await
}
