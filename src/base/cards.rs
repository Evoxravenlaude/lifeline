//! Port of `lifeline-ts/src/core/cards.ts` (120 lines of TypeScript).
#![allow(unused_imports)]

use crate::prelude::*;

pub struct Palette { pub paper: &'static str, pub panel: &'static str, pub ink: &'static str, pub ink2: &'static str, pub ink3: &'static str, pub line: &'static str }
pub const C: Palette = Palette { paper: "#EDE6D6", panel: "#F7F2E7", ink: "#1F1B16", ink2: "#4F473C", ink3: "#6F6658", line: "rgba(31,27,22,.16)" };
pub const PLATES: [(&str, &str); 9] = [("rem", "#D9BD72"), ("event", "#9FB6CF"), ("dose", "#B9CCA6"), ("class", "#C7B0CC"), ("trip", "#DDB894"), ("money", "#A9C9BD"), ("hack", "#DCA99F"), ("scout", "#BCB5DA"), ("list", "#D8CFB4")];
pub fn plate(key: &str) -> &'static str { PLATES.iter().find(|(k, _)| *k == key).map(|(_, v)| *v).unwrap_or(PLATES[0].1) }
/// Paths of the TTF fonts the cards draw with (decompressed from web/fonts).
pub async fn card_font_files() -> Result<Vec<String>> { todo!("port: web") }
pub fn latin(s: &str, max: usize) -> String { todo!("port: web") }
pub fn esc(s: &str) -> String { s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;") }
/// `plateCard(x, y, w, h, plate, r = 18)`
pub fn plate_card(x: f64, y: f64, w: f64, h: f64, plate: &str, r: f64) -> String { todo!("port: web") }
/// SVG → PNG at `width` (TypeScript default W = 1200).
pub async fn render_png(svg: &str, width: u32) -> Result<Vec<u8>> { todo!("port: web") }
