//! Port of `lifeline-ts/src/core/cards.ts` (120 lines of TypeScript).
//!
//! The picture cards shown above the Telegram menu: the website's paper, ink and letterpress plates, Pip on the right.
//! Drawn as SVG and rendered to PNG with resvg, using the site's own fonts (the woff2 files are unpacked once).
//! Only Latin text is drawn on a card; anything else (a name in another script, an emoji) is left to the message below.
#![allow(unused_imports)]

use crate::prelude::*;
use resvg::{tiny_skia, usvg};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};
use tokio::sync::OnceCell;

// The shared web/ and assets/ folders sit at the repo root; the server runs from there.
const W: u32 = 1200;
const H: u32 = 630;

pub struct Palette { pub paper: &'static str, pub panel: &'static str, pub ink: &'static str, pub ink2: &'static str, pub ink3: &'static str, pub line: &'static str }
pub const C: Palette = Palette { paper: "#EDE6D6", panel: "#F7F2E7", ink: "#1F1B16", ink2: "#4F473C", ink3: "#6F6658", line: "rgba(31,27,22,.16)" };
pub const PLATES: [(&str, &str); 9] = [("rem", "#D9BD72"), ("event", "#9FB6CF"), ("dose", "#B9CCA6"), ("class", "#C7B0CC"), ("trip", "#DDB894"), ("money", "#A9C9BD"), ("hack", "#DCA99F"), ("scout", "#BCB5DA"), ("list", "#D8CFB4")];
pub fn plate(key: &str) -> &'static str { PLATES.iter().find(|(k, _)| *k == key).map(|(_, v)| *v).unwrap_or(PLATES[0].1) }

fn root() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// resvg reads fonts from files: the site's woff2 fonts are unpacked to TTF once, into the temp folder.
/// Unpacked once; everyone drawing at the same moment waits for the same unpacking, so no card is drawn without fonts.
static FONT_FILES: OnceCell<Vec<String>> = OnceCell::const_new();
static FONT_DB: OnceCell<Arc<usvg::fontdb::Database>> = OnceCell::const_new();

async fn load_fonts() -> Vec<String> {
    FONT_FILES
        .get_or_init(|| async {
            tokio::task::spawn_blocking(|| {
                let dir = root().join("web/fonts");
                let out = std::env::temp_dir().join("lifeline-fonts");
                let _ = std::fs::create_dir_all(&out);
                let files = ["eb-garamond-latin-wght-normal.woff2", "eb-garamond-latin-wght-italic.woff2", "libre-caslon-display-latin-400-normal.woff2"];
                let mut done = Vec::new();
                for f in files {
                    let ttf = out.join(f.trim_end_matches(".woff2").to_string() + ".ttf");
                    let ok = (|| -> Result<()> {
                        if !ttf.exists() {
                            let tmp = PathBuf::from(format!("{}.{}.tmp", ttf.display(), std::process::id()));
                            let raw = std::fs::read(dir.join(f))?;
                            let data = wuff::decompress_woff2(&raw).map_err(|e| anyhow!("{e:?}"))?;
                            std::fs::write(&tmp, data)?;
                            std::fs::rename(&tmp, &ttf)?;
                        }
                        Ok(())
                    })();
                    // a missing font only changes the look
                    if ok.is_ok() {
                        done.push(ttf.to_string_lossy().into_owned());
                    }
                }
                done
            })
            .await
            .unwrap_or_default()
        })
        .await
        .clone()
}

/// Paths of the TTF fonts the cards draw with (decompressed from web/fonts): EB Garamond normal and italic,
/// Libre Caslon Display, for anything else that draws text (a PDF export).
pub async fn card_font_files() -> Result<Vec<String>> {
    Ok(load_fonts().await)
}

async fn font_db() -> Arc<usvg::fontdb::Database> {
    FONT_DB
        .get_or_init(|| async {
            let files = load_fonts().await;
            let mut db = usvg::fontdb::Database::new();
            for f in files {
                let _ = db.load_font_file(&f);
            }
            Arc::new(db)
        })
        .await
        .clone()
}

static PIP_CACHE: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn pip(pose: &str) -> Option<String> {
    if let Some(u) = PIP_CACHE.lock().unwrap_or_else(|e| e.into_inner()).get(pose) {
        return Some(u.clone());
    }
    let f = root().join("assets/pip").join(format!("{pose}.png"));
    let bytes = std::fs::read(&f).ok()?;
    use base64::Engine;
    let uri = format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes));
    PIP_CACHE.lock().unwrap_or_else(|e| e.into_inner()).insert(pose.to_string(), uri.clone());
    Some(uri)
}

/// Currency signs the card fonts don't carry are written as their code ("NGN 84,500"), so nothing turns into a blank.
const SIGN_CODE: [(&str, &str); 11] = [("\u{20A6}", "NGN "), ("\u{20B9}", "INR "), ("\u{20A9}", "KRW "), ("\u{20B1}", "PHP "), ("\u{20BA}", "TRY "), ("\u{20BD}", "RUB "), ("\u{20B4}", "UAH "), ("\u{20B5}", "GHS "), ("\u{20AB}", "VND "), ("\u{20AA}", "ILS "), ("\u{0E3F}", "THB ")];

/// Keep only what the card's fonts can draw; trim to fit.
pub fn latin(s: &str, max: usize) -> String {
    use unicode_normalization::UnicodeNormalization;
    let nfc: String = s.nfc().collect();
    let signs = js_re!(r"[₦₹₩₱₺₽₴₵₫₪฿]\s?", "g").replace_with(&nfc, |m| {
        let k = js_trim(m.full());
        SIGN_CODE.iter().find(|(c, _)| *c == k).map(|(_, v)| v.to_string()).unwrap_or_default()
    });
    let kept = js_re!(r"[^ -ɏ‘-”–…€]", "g").replace(&signs, "");
    let spaced = js_re!(r"\s+", "g").replace(&kept, " ");
    let t = js_trim(&spaced);
    if js_len(t) > max {
        let cut = js_slice(t, 0, Some(max as isize - 1));
        format!("{}\u{2026}", cut.trim_end_matches(|c: char| c.is_whitespace() || c == '\u{feff}'))
    } else {
        t.to_string()
    }
}

pub fn esc(s: &str) -> String { s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;") }

fn n(x: f64) -> String {
    js_num_str(x)
}

/// A letterpress card: ink edge, paper face, a coloured plate offset behind it (as on the website).
/// `plateCard(x, y, w, h, plate, r = 18)`
pub fn plate_card(x: f64, y: f64, w: f64, h: f64, plate: &str, r: f64) -> String {
    format!(
        "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" rx=\"{}\" fill=\"{plate}\" stroke=\"{}\" stroke-width=\"3\"/>\n  <rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" rx=\"{}\" fill=\"{}\" stroke=\"{}\" stroke-width=\"3\"/>",
        n(x + 10.0), n(y + 10.0), n(w), n(h), n(r), C.ink, n(x), n(y), n(w), n(h), n(r), C.panel, C.ink
    )
}

/// Pip without his caption: the top of the sticker image, clipped.
pub fn pip_art(pose: &str, x: f64, y: f64, size: f64) -> String {
    let Some(uri) = pip(pose) else { return String::new() };
    let id = format!("clip{}{}", n(js_round(x)), n(js_round(y)));
    format!(
        "<clipPath id=\"{id}\"><rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\"/></clipPath>\n  <image href=\"{uri}\" x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" clip-path=\"url(#{id})\"/>",
        n(x), n(y), n(size), n(size * 0.69), n(x), n(y - size * 0.08), n(size), n(size)
    )
}

fn frame(inner: &str) -> String {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{W}\" height=\"{H}\" viewBox=\"0 0 {W} {H}\">\n  <rect width=\"{W}\" height=\"{H}\" fill=\"{}\"/>\n  <g font-family=\"EB Garamond\" fill=\"{}\">{inner}</g>\n  <text x=\"64\" y=\"{}\" font-family=\"EB Garamond\" font-style=\"italic\" font-size=\"26\" fill=\"{}\">lifeline</text>\n</svg>",
        C.paper, C.ink, H - 34, C.ink3
    )
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stat { pub label: String, pub value: String, pub plate: String }
#[derive(Debug, Clone, PartialEq)]
pub struct HomeCard { pub greeting: String, pub date: String, pub stats: Vec<Stat>, pub pose: String }
#[derive(Debug, Clone, PartialEq)]
pub struct PageCard { pub title: String, pub subtitle: Option<String>, pub plate: String, pub pose: String, pub lines: Option<Vec<String>> }

pub fn home_svg(c: &HomeCard) -> String {
    let stats = &c.stats[..c.stats.len().min(3)];
    let (w, gap, y, h) = (300.0, 28.0, 352.0, 170.0);
    let tiles = stats
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let x = 64.0 + i as f64 * (w + gap);
            format!(
                "{}\n    <text x=\"{}\" y=\"{}\" font-size=\"26\" fill=\"{}\" font-style=\"italic\">{}</text>\n    <text x=\"{}\" y=\"{}\" font-size=\"{}\" font-family=\"Libre Caslon Display\">{}</text>",
                plate_card(x, y, w, h, plate(&s.plate), 18.0),
                n(x + 26.0), n(y + 50.0), C.ink2, esc(&latin(&s.label, 22)),
                n(x + 26.0), n(y + 112.0), if js_len(&latin(&s.value, 40)) > 15 { 34 } else { 46 }, esc(&latin(&s.value, 26))
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    frame(&format!(
        "\n  <text x=\"64\" y=\"128\" font-size=\"{}\" font-family=\"Libre Caslon Display\">{}</text>\n  <text x=\"66\" y=\"190\" font-size=\"36\" font-style=\"italic\" fill=\"{}\">{}</text>\n  <line x1=\"64\" y1=\"236\" x2=\"{}\" y2=\"236\" stroke=\"{}\" stroke-width=\"2\"/>\n  {}\n  {tiles}",
        if js_len(&latin(&c.greeting, 60)) > 26 { 60 } else { 76 },
        esc(&latin(&c.greeting, 40)),
        C.ink2,
        esc(&latin(&c.date, 60)),
        W - 64,
        C.line,
        pip_art(&c.pose, (W - 330) as f64, 18.0, 300.0)
    ))
}

pub fn page_svg(c: &PageCard) -> String {
    let lines: Vec<String> = c.lines.clone().unwrap_or_default().into_iter().take(3).collect();
    frame(&format!(
        "\n  {}\n  <text x=\"104\" y=\"254\" font-size=\"{}\" font-family=\"Libre Caslon Display\">{}</text>\n  {}\n  {}\n  {}",
        plate_card(64.0, 140.0, 720.0, 300.0, plate(&c.plate), 24.0),
        if js_len(&latin(&c.title, 30)) > 16 { 64 } else { 84 },
        esc(&latin(&c.title, 26)),
        match &c.subtitle {
            Some(s) if !s.is_empty() => format!("<text x=\"106\" y=\"316\" font-size=\"36\" font-style=\"italic\" fill=\"{}\">{}</text>", C.ink2, esc(&latin(s, 40))),
            _ => String::new(),
        },
        lines
            .iter()
            .enumerate()
            .map(|(i, l)| format!("<text x=\"106\" y=\"{}\" font-size=\"30\" fill=\"{}\">{}</text>", 374 + i * 40, C.ink2, esc(&latin(l, 46))))
            .collect::<Vec<_>>()
            .join("\n"),
        pip_art(&c.pose, (W - 380) as f64, 150.0, 340.0)
    ))
}

/// tiny-skia's own `encode_png` uses the png crate's fast deflate, about twice the size resvg-js gives. The default
/// level, with the same un-premultiplied RGBA and Sub filter, comes out a little smaller than the TypeScript's.
fn encode_png(pixmap: &tiny_skia::Pixmap) -> Result<Vec<u8>> {
    let rgba: Vec<u8> = pixmap.pixels().iter().flat_map(|p| {
        let c = p.demultiply();
        [c.red(), c.green(), c.blue(), c.alpha()]
    }).collect();
    let mut out = Vec::new();
    {
        let mut e = png::Encoder::new(&mut out, pixmap.width(), pixmap.height());
        e.set_color(png::ColorType::Rgba);
        e.set_depth(png::BitDepth::Eight);
        e.set_compression(png::Compression::Default);
        e.set_filter(png::FilterType::Sub);
        let mut w = e.write_header()?;
        w.write_image_data(&rgba)?;
    }
    Ok(out)
}

/// SVG → PNG at `width` (TypeScript default W = 1200). Rendering takes tens of milliseconds; callers cache.
pub async fn render_png(svg: &str, width: u32) -> Result<Vec<u8>> {
    let fontdb = font_db().await;
    let svg = svg.to_string();
    tokio::task::spawn_blocking(move || -> Result<Vec<u8>> {
        let opt = usvg::Options { font_family: "EB Garamond".into(), fontdb, ..Default::default() };
        let tree = usvg::Tree::from_str(&svg, &opt)?;
        let size = tree.size().to_int_size().scale_to_width(width).ok_or_else(|| anyhow!("bad card size"))?;
        let mut pixmap = tiny_skia::Pixmap::new(size.width(), size.height()).ok_or_else(|| anyhow!("bad card size"))?;
        let ts = tiny_skia::Transform::from_scale(size.width() as f32 / tree.size().width(), size.height() as f32 / tree.size().height());
        resvg::render(&tree, ts, &mut pixmap.as_mut());
        encode_png(&pixmap)
    })
    .await?
}

/// The default width (`renderPng(svg)`).
pub const CARD_WIDTH: u32 = W;
