//! Port of `lifeline-ts/src/modules/features/safety/pdf.ts` (151 lines of TypeScript).
//!
//! The incident log as a PDF: a title, whose log it is, when it was exported and in which time zone, then each
//! entry numbered with its time, its words and its sha256. Text is drawn with the site's own fonts (unpacked once
//! by src/base/cards.rs). Those are Latin fonts, so for any other script a wider font already on the machine is
//! used when there is one (Noto Sans, DejaVu Sans, FreeSans). A character no font has is drawn as a blank box and
//! reported back, so the caller can hand over the exact text as well.
//!
//! TypeScript drew with pdf-lib and @pdf-lib/fontkit; this writes the same page with pdf-writer: TrueType fonts are
//! shaped with rustybuzz (fontkit's layout: ligatures, no kerning in the advances), subset with subsetter and
//! embedded as CID fonts with a ToUnicode map; the built-in fallbacks are Times-Roman and Courier in WinAnsi, with
//! pdf-lib's own metrics (tables at the end of this file).

use crate::base::cards::card_font_files;
use crate::prelude::*;
use pdf_writer::types::{CidFontType, FontFlags, SystemInfo, UnicodeCmap};
use pdf_writer::{Content, Date, Filter, Finish, Name, Pdf, Rect, Ref, Str, TextStr};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Write as _;

/// Top-level side effects of the TypeScript module (register, addRules, onJob, addSchema, ...), in source order.
/// `crate::boot::register_all` calls this at the point the TypeScript module was evaluated.
pub fn register() {}

/// Wide-coverage fonts that may already be installed. Single-font files only (pdf-lib can't read .ttc collections).
const WIDE: [&str; 7] = [
    "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/noto/NotoSans-Regular.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/truetype/freefont/FreeSans.ttf",
    "/Library/Fonts/Arial Unicode.ttf",
    "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
];

type Rgb = (f32, f32, f32);
const INK: Rgb = (0x1f as f32 / 255.0, 0x1b as f32 / 255.0, 0x16 as f32 / 255.0);
const INK2: Rgb = (0x4f as f32 / 255.0, 0x47 as f32 / 255.0, 0x3c as f32 / 255.0);
const INK3: Rgb = (0x6f as f32 / 255.0, 0x66 as f32 / 255.0, 0x58 as f32 / 255.0);
const LINE: Rgb = (0.82, 0.8, 0.76);

#[derive(Debug, Clone, PartialEq)]
pub struct IncidentPdfEntry {
    pub seq: i64,
    pub when: String,
    pub text: String,
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IncidentPdfInput {
    pub name: Option<String>,
    pub exported: String,
    pub tz: String,
    pub status: String,
    pub entries: Vec<IncidentPdfEntry>,
}

/// `{ bytes, pages, missing }`: `missing` is true when some character couldn't be drawn by any font available.
#[derive(Debug, Clone, PartialEq)]
pub struct IncidentPdf {
    pub bytes: Vec<u8>,
    pub pages: usize,
    pub missing: bool,
}

/* ---------------- fonts ---------------- */

enum Kind<'a> {
    /// An embedded TrueType font (subset when written).
    Ttf { data: &'a [u8], face: Box<rustybuzz::Face<'a>> },
    /// The PDF's built-in Times, which only draws Western European letters.
    Times,
    Courier,
}

struct Font<'a> {
    kind: Kind<'a>,
    used: bool,
    remap: subsetter::GlyphRemapper,
    /// New glyph id → the text it stands for (ToUnicode).
    unicode: BTreeMap<u16, String>,
}

impl<'a> Font<'a> {
    fn new(kind: Kind<'a>) -> Font<'a> {
        Font { kind, used: false, remap: subsetter::GlyphRemapper::new(), unicode: BTreeMap::new() }
    }
}

/// `/\s/` in JS.
fn is_js_space(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}

fn win_ansi(c: char) -> Option<&'static (u32, u8, u16, u8)> {
    WIN_ANSI.binary_search_by_key(&(c as u32), |e| e.0).ok().map(|i| &WIN_ANSI[i])
}

/// pdf-lib's `WinAnsi cannot encode "x" (0x…)`.
fn win_ansi_or_err(c: char) -> Result<&'static (u32, u8, u16, u8)> {
    win_ansi(c).ok_or_else(|| anyhow!("WinAnsi cannot encode \"{c}\" (0x{:x})", c as u32))
}

fn times_kern(l: u8, r: u8) -> f64 {
    TIMES_KERN.binary_search_by_key(&(l, r), |e| (e.0, e.1)).map(|i| TIMES_KERN[i].2 as f64).unwrap_or(0.0)
}

/// Shaped glyphs of `text` (fontkit's `layout`): (glyph id, byte offset of its cluster).
fn shape(face: &rustybuzz::Face<'_>, text: &str) -> Vec<(u16, usize)> {
    let mut buf = rustybuzz::UnicodeBuffer::new();
    buf.push_str(text);
    buf.guess_segment_properties();
    let out = rustybuzz::shape(face, &[], buf);
    out.glyph_infos().iter().map(|g| (g.glyph_id as u16, g.cluster as usize)).collect()
}

/// `fontkit.create(bytes)` and `doc.embedFont(bytes, { subset: true })` succeeding: a TrueType face we can shape.
fn ttf_ok(bytes: &[u8]) -> bool {
    rustybuzz::Face::from_slice(bytes, 0).is_some_and(|f| f.raw_face().table(ttf_parser::Tag::from_bytes(b"glyf")).is_some())
}

fn read_ttf(file: Option<&str>) -> Option<Vec<u8>> {
    let bytes = std::fs::read(file?).ok()?;
    if ttf_ok(&bytes) { Some(bytes) } else { None }
}

type Chain = Vec<usize>;

/// A text run drawn with one font.
struct Run {
    font: usize,
    text: String,
}

struct Doc<'a> {
    fonts: Vec<Font<'a>>,
    pages: Vec<Content>,
    missing: bool,
}

impl<'a> Doc<'a> {
    fn has(&self, font: usize, c: char) -> bool {
        match &self.fonts[font].kind {
            // fontkit's hasGlyphForCodePoint: a cmap entry pointing at .notdef counts as missing.
            Kind::Ttf { face, .. } => face.glyph_index(c).is_some_and(|g| g.0 != 0),
            Kind::Times | Kind::Courier => win_ansi(c).is_some(),
        }
    }

    /// Text split into runs, each drawn with the first font that has its letters.
    fn runs(&mut self, text: &str, chain: &Chain) -> Vec<Run> {
        let mut out: Vec<Run> = Vec::new();
        for ch in text.chars() {
            let mut face = if is_js_space(ch) { Some(chain[0]) } else { chain.iter().copied().find(|f| self.has(*f, ch)) };
            let mut c = ch;
            if face.is_none() {
                self.missing = true;
                face = Some(chain[0]);
                // A built-in PDF font can't even draw a blank box for a letter it lacks; a TTF draws its .notdef box.
                if !matches!(self.fonts[chain[0]].kind, Kind::Ttf { .. }) && win_ansi(ch).is_none() {
                    c = '?';
                }
            }
            let face = face.unwrap_or(chain[0]);
            match out.last_mut() {
                Some(last) if last.font == face => last.text.push(c),
                _ => out.push(Run { font: face, text: c.to_string() }),
            }
        }
        out
    }

    /// `font.widthOfTextAtSize(text, size)`
    fn width(&self, font: usize, text: &str, size: f64) -> Result<f64> {
        Ok(match &self.fonts[font].kind {
            Kind::Ttf { face, .. } => {
                let total: f64 = shape(face, text).iter().map(|(g, _)| face.glyph_hor_advance(ttf_parser::GlyphId(*g)).unwrap_or(0) as f64).sum();
                total * size / face.units_per_em() as f64
            }
            Kind::Times => {
                let glyphs = text.chars().map(win_ansi_or_err).collect::<Result<Vec<_>>>()?;
                let mut total = 0.0;
                for (i, g) in glyphs.iter().enumerate() {
                    let kern = glyphs.get(i + 1).map(|r| times_kern(g.3, r.3)).unwrap_or(0.0);
                    total += g.2 as f64 + kern;
                }
                total * size / 1000.0
            }
            Kind::Courier => text.chars().map(win_ansi_or_err).collect::<Result<Vec<_>>>()?.len() as f64 * 600.0 * size / 1000.0,
        })
    }

    fn width_of(&self, runs: &[Run], size: f64) -> Result<f64> {
        let mut w = 0.0;
        for r in runs {
            w += self.width(r.font, &r.text, size)?;
        }
        Ok(w)
    }

    /// `font.encodeText(text)`: the bytes a content stream shows, noting each glyph used.
    fn encode(&mut self, font: usize, text: &str) -> Result<Vec<u8>> {
        let f = &mut self.fonts[font];
        f.used = true;
        match &f.kind {
            Kind::Ttf { face, .. } => {
                let glyphs = shape(face, text);
                let mut bounds: Vec<usize> = glyphs.iter().map(|g| g.1).collect();
                bounds.sort_unstable();
                bounds.dedup();
                let mut out = Vec::with_capacity(glyphs.len() * 2);
                let mut seen_cluster: Vec<usize> = Vec::new();
                for (gid, cluster) in glyphs {
                    let new = f.remap.remap(gid);
                    out.extend_from_slice(&new.to_be_bytes());
                    if !seen_cluster.contains(&cluster) {
                        seen_cluster.push(cluster);
                        let end = bounds.iter().copied().find(|b| *b > cluster).unwrap_or(text.len());
                        f.unicode.entry(new).or_insert_with(|| text[cluster..end].to_string());
                    }
                }
                Ok(out)
            }
            Kind::Times | Kind::Courier => text.chars().map(|c| win_ansi_or_err(c).map(|e| e.1)).collect(),
        }
    }

    /// `page.drawText(text, { x, y, size, font, color })`
    fn draw_text(&mut self, page: usize, text: &str, font: usize, x: f64, y: f64, size: f64, color: Rgb) -> Result<()> {
        let bytes = self.encode(font, text)?;
        let name = format!("F{font}");
        let c = &mut self.pages[page];
        c.save_state();
        c.set_fill_rgb(color.0, color.1, color.2);
        c.begin_text();
        c.set_font(Name(name.as_bytes()), size as f32);
        c.set_text_matrix([1.0, 0.0, 0.0, 1.0, x as f32, y as f32]);
        c.show(Str(&bytes));
        c.end_text();
        c.restore_state();
        Ok(())
    }

    /// Greedy word wrap; a word longer than the line (a long link) is broken between letters.
    fn wrap(&mut self, text: &str, chain: &Chain, size: f64, max: f64) -> Result<Vec<String>> {
        let mut lines: Vec<String> = Vec::new();
        let normal = js_re!(r"\t", "g").replace(&js_re!(r"\r\n?", "g").replace(text, "\n"), "    ");
        for para in normal.split('\n') {
            let mut line = String::new();
            for word in js_re!(r" +").split(para) {
                let try_line = if line.is_empty() { word.clone() } else { format!("{line} {word}") };
                let rs = self.runs(&try_line, chain);
                if self.width_of(&rs, size)? <= max {
                    line = try_line;
                    continue;
                }
                if !line.is_empty() {
                    lines.push(std::mem::take(&mut line));
                }
                let mut piece = String::new();
                for ch in word.chars() {
                    let next = format!("{piece}{ch}");
                    let rs = self.runs(&next, chain);
                    if self.width_of(&rs, size)? > max && !piece.is_empty() {
                        lines.push(std::mem::take(&mut piece));
                    }
                    piece.push(ch);
                }
                line = piece;
            }
            lines.push(line);
        }
        Ok(lines)
    }
}

/// Builds the PDF. `missing` is true when some character couldn't be drawn by any font available.
pub async fn incident_pdf(input: IncidentPdfInput) -> Result<IncidentPdf> {
    let files = card_font_files().await.unwrap_or_default();
    let pick = |re: &crate::js::JsRegex| files.iter().find(|f| re.test(f)).map(String::as_str);
    let body = read_ttf(pick(js_re!(r"garamond.*normal")));
    let italic = read_ttf(pick(js_re!(r"garamond.*italic")));
    let head = read_ttf(pick(js_re!(r"caslon")));
    let wide = read_ttf(WIDE.iter().copied().find(|f| std::path::Path::new(f).exists()));
    build(&input, body.as_deref(), italic.as_deref(), head.as_deref(), wide.as_deref())
}

fn ttf_font(data: Option<&[u8]>) -> Option<Font<'_>> {
    let data = data?;
    Some(Font::new(Kind::Ttf { data, face: Box::new(rustybuzz::Face::from_slice(data, 0)?) }))
}

fn add_font<'a>(fonts: &mut Vec<Font<'a>>, f: Option<Font<'a>>) -> Option<usize> {
    let f = f?;
    fonts.push(f);
    Some(fonts.len() - 1)
}

fn build(input: &IncidentPdfInput, body: Option<&[u8]>, italic: Option<&[u8]>, head: Option<&[u8]>, wide: Option<&[u8]>) -> Result<IncidentPdf> {
    // Fonts in order of preference for body, italic and headings, each with the wide fallback behind it.
    let mut fonts: Vec<Font> = Vec::new();
    let body_i = add_font(&mut fonts, ttf_font(body));
    let italic_i = add_font(&mut fonts, ttf_font(italic));
    let head_i = add_font(&mut fonts, ttf_font(head));
    let wide_i = add_font(&mut fonts, ttf_font(wide));
    let base = match body_i.or(wide_i) {
        Some(b) => b,
        None => {
            fonts.push(Font::new(Kind::Times));
            fonts.len() - 1
        }
    };
    let chain = |f: Option<usize>| -> Chain {
        let mut c: Chain = Vec::new();
        for x in [f, wide_i, Some(base)].into_iter().flatten() {
            if !c.contains(&x) {
                c.push(x);
            }
        }
        c
    };
    let (f_body, f_italic, f_head) = (chain(body_i), chain(italic_i), chain(head_i));
    fonts.push(Font::new(Kind::Courier));
    let mono = fonts.len() - 1;

    let mut doc = Doc { fonts, pages: vec![Content::new()], missing: false };
    const W: f64 = 595.28;
    const H: f64 = 841.89;
    const M: f64 = 56.0;
    const FOOT: f64 = 40.0;
    let max = W - 2.0 * M;
    let mut page = 0usize;
    let mut y = H - M;

    let room = |doc: &mut Doc, page: &mut usize, y: &mut f64, h: f64| {
        if *y - h < M + FOOT - 16.0 {
            doc.pages.push(Content::new());
            *page = doc.pages.len() - 1;
            *y = H - M;
        }
    };
    let draw = |doc: &mut Doc, page: usize, y: f64, text: &str, chain: &Chain, size: f64, color: Rgb| -> Result<()> {
        let mut cx = M;
        for r in doc.runs(text, chain) {
            doc.draw_text(page, &r.text, r.font, cx, y, size, color)?;
            cx += doc.width(r.font, &r.text, size)?;
        }
        Ok(())
    };
    let para = |doc: &mut Doc, page: &mut usize, y: &mut f64, text: &str, chain: &Chain, size: f64, lead: f64, color: Rgb| -> Result<()> {
        for l in doc.wrap(text, chain, size, max)? {
            room(doc, page, y, lead);
            *y -= lead;
            draw(doc, *page, *y, &l, chain, size, color)?;
        }
        Ok(())
    };

    // Header.
    y -= 6.0;
    para(&mut doc, &mut page, &mut y, "Incident log", &f_head, 26.0, 30.0, INK)?;
    if let Some(name) = input.name.as_deref().filter(|n| !n.is_empty()) {
        para(&mut doc, &mut page, &mut y, name, &f_body, 14.0, 20.0, INK2)?;
    }
    para(&mut doc, &mut page, &mut y, &format!("Exported {}, time zone {}", input.exported, input.tz), &f_body, 11.0, 16.0, INK2)?;
    para(&mut doc, &mut page, &mut y, &format!("{} {}. {}", input.entries.len(), if input.entries.len() == 1 { "entry" } else { "entries" }, input.status), &f_body, 11.0, 16.0, INK2)?;
    y -= 4.0;
    para(&mut doc, &mut page, &mut y, "How the hashes work: each entry's sha256 covers its number, its logged time, its words and the hash of the entry before it (the first starts from 64 zeros). Changing or removing any entry breaks every hash after it, so any change shows.", &f_italic, 10.0, 14.0, INK3)?;
    y -= 12.0;
    {
        let c = &mut doc.pages[page];
        c.save_state();
        c.set_stroke_rgb(LINE.0, LINE.1, LINE.2);
        c.set_line_width(0.8);
        c.set_dash_pattern([], 0.0);
        c.move_to(M as f32, y as f32);
        c.line_to((W - M) as f32, y as f32);
        c.stroke();
        c.restore_state();
    }
    y -= 6.0;

    for e in &input.entries {
        room(&mut doc, &mut page, &mut y, 18.0 + 16.0 + 14.0);
        y -= 14.0;
        para(&mut doc, &mut page, &mut y, &format!("{}.  {}", e.seq, e.when), &f_head, 13.0, 18.0, INK)?;
        y -= 2.0;
        para(&mut doc, &mut page, &mut y, if e.text.is_empty() { " " } else { &e.text }, &f_body, 11.5, 15.5, INK)?;
        room(&mut doc, &mut page, &mut y, 14.0);
        y -= 13.0;
        doc.draw_text(page, &format!("sha256: {}", e.hash), mono, M, y, 8.5, INK2)?;
        y -= 4.0;
    }

    let pages = doc.pages.len();
    for i in 0..pages {
        doc.draw_text(i, &format!("Incident log, page {} of {pages}", i + 1), f_italic[0], M, M - 20.0, 8.5, INK3)?;
    }
    let title = match input.name.as_deref().filter(|n| !n.is_empty()) {
        Some(n) => format!("Incident log of {n}"),
        None => "Incident log".to_string(),
    };
    let missing = doc.missing;
    Ok(IncidentPdf { bytes: write(doc, W, H, &title)?, pages, missing })
}

fn deflate(data: &[u8]) -> Result<Vec<u8>> {
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    z.write_all(data)?;
    Ok(z.finish()?)
}

/// The font's PostScript name (name id 6), as fontkit's `postscriptName`.
fn postscript_name(face: &rustybuzz::Face<'_>) -> String {
    let name = face
        .names()
        .into_iter()
        .filter(|n| n.name_id == ttf_parser::name_id::POST_SCRIPT_NAME)
        .find_map(|n| n.to_string())
        .unwrap_or_else(|| "Font".to_string());
    name.chars().filter(|c| c.is_ascii_graphic() && !"[](){}<>/%#".contains(*c)).collect()
}

/// pdf-lib's subset tag is six random capitals; this one is derived from the font and the glyphs used, so the
/// same log gives the same file.
fn subset_tag(name: &str, gids: &[u16]) -> String {
    let mut h = Sha256::new();
    h.update(name.as_bytes());
    for g in gids {
        h.update(g.to_be_bytes());
    }
    h.finalize().iter().take(6).map(|b| (b'A' + b % 26) as char).collect()
}

/// `doc.save()`: the catalog, the pages, the fonts that were drawn with and the document info.
fn write(doc: Doc, w: f64, h: f64, title: &str) -> Result<Vec<u8>> {
    let mut pdf = Pdf::new();
    let mut alloc = Ref::new(1);
    let catalog_id = alloc.bump();
    let tree_id = alloc.bump();
    let page_ids: Vec<Ref> = doc.pages.iter().map(|_| alloc.bump()).collect();
    let content_ids: Vec<Ref> = doc.pages.iter().map(|_| alloc.bump()).collect();
    let font_ids: Vec<Option<Ref>> = doc.fonts.iter().map(|f| f.used.then(|| alloc.bump())).collect();

    pdf.catalog(catalog_id).pages(tree_id);
    pdf.pages(tree_id).kids(page_ids.iter().copied()).count(page_ids.len() as i32);
    for (i, content) in doc.pages.into_iter().enumerate() {
        {
            let mut page = pdf.page(page_ids[i]);
            page.media_box(Rect::new(0.0, 0.0, w as f32, h as f32));
            page.parent(tree_id);
            page.contents(content_ids[i]);
            let mut res = page.resources();
            let mut fonts = res.fonts();
            for (k, id) in font_ids.iter().enumerate() {
                if let Some(id) = id {
                    fonts.pair(Name(format!("F{k}").as_bytes()), *id);
                }
            }
        }
        let data = deflate(&content.finish())?;
        pdf.stream(content_ids[i], &data).filter(Filter::FlateDecode);
    }

    for (k, font) in doc.fonts.iter().enumerate() {
        let Some(id) = font_ids[k] else { continue };
        match &font.kind {
            Kind::Times | Kind::Courier => {
                let base: &[u8] = if matches!(font.kind, Kind::Times) { b"Times-Roman" } else { b"Courier" };
                pdf.type1_font(id).base_font(Name(base)).encoding_predefined(Name(b"WinAnsiEncoding"));
            }
            Kind::Ttf { data, face } => {
                let (cid_id, desc_id, cmap_id, file_id) = (alloc.bump(), alloc.bump(), alloc.bump(), alloc.bump());
                let gids: Vec<u16> = font.remap.remapped_gids().collect();
                let ps = postscript_name(face);
                let base = format!("{}+{ps}", subset_tag(&ps, &gids));
                let scale = 1000.0 / face.units_per_em() as f32;
                let info = SystemInfo { registry: Str(b"Adobe"), ordering: Str(b"Identity"), supplement: 0 };

                {
                    let mut t0 = pdf.type0_font(id);
                    t0.base_font(Name(base.as_bytes()));
                    t0.encoding_predefined(Name(b"Identity-H"));
                    t0.descendant_font(cid_id);
                    t0.to_unicode(cmap_id);
                }
                {
                    let mut cid = pdf.cid_font(cid_id);
                    cid.subtype(CidFontType::Type2);
                    cid.base_font(Name(base.as_bytes()));
                    cid.system_info(info);
                    cid.font_descriptor(desc_id);
                    cid.cid_to_gid_map_predefined(Name(b"Identity"));
                    let widths: Vec<f32> = gids.iter().map(|g| face.glyph_hor_advance(ttf_parser::GlyphId(*g)).unwrap_or(0) as f32 * scale).collect();
                    cid.widths().consecutive(0, widths);
                }
                {
                    let bbox = face.global_bounding_box();
                    let italic = face.italic_angle();
                    let mut flags = FontFlags::SYMBOLIC;
                    if italic != 0.0 || face.is_italic() {
                        flags |= FontFlags::ITALIC;
                    }
                    if face.is_monospaced() {
                        flags |= FontFlags::FIXED_PITCH;
                    }
                    let mut d = pdf.font_descriptor(desc_id);
                    d.name(Name(base.as_bytes()));
                    d.flags(flags);
                    d.bbox(Rect::new(bbox.x_min as f32 * scale, bbox.y_min as f32 * scale, bbox.x_max as f32 * scale, bbox.y_max as f32 * scale));
                    d.italic_angle(italic);
                    d.ascent(face.ascender() as f32 * scale);
                    d.descent(face.descender() as f32 * scale);
                    d.cap_height(face.capital_height().unwrap_or(face.ascender()) as f32 * scale);
                    d.stem_v(0.0);
                    d.font_file2(file_id);
                }
                let mut cmap = UnicodeCmap::new(Name(b"Custom"), info);
                for (g, text) in &font.unicode {
                    cmap.pair_with_multiple(*g, text.chars());
                }
                let cmap = deflate(&cmap.finish())?;
                pdf.cmap(cmap_id, &cmap).filter(Filter::FlateDecode);
                let sub = subsetter::subset(data, 0, &font.remap).map_err(|e| anyhow!("font subset failed: {e:?}"))?;
                let sub = deflate(&sub)?;
                pdf.stream(file_id, &sub).filter(Filter::FlateDecode);
            }
        }
    }

    let now = chrono::Utc::now();
    let date = || {
        Date::new(now.year() as u16)
            .month(now.month() as u8)
            .day(now.day() as u8)
            .hour(now.hour() as u8)
            .minute(now.minute() as u8)
            .second(now.second() as u8)
            .utc_offset_hour(0)
            .utc_offset_minute(0)
    };
    let info_id = alloc.bump();
    pdf.document_info(info_id)
        .title(TextStr(title))
        .creator(TextStr("lifeline"))
        .producer(TextStr("lifeline"))
        .creation_date(date())
        .modified_date(date());
    Ok(pdf.finish())
}

/* ---------------- pdf-lib's metrics for the built-in fonts ---------------- */

/// WinAnsi: (unicode, code, Times-Roman width, glyph-name id) from @pdf-lib/standard-fonts.
const WIN_ANSI: [(u32, u8, u16, u8); 218] = [
    (32, 32, 250, 0), (33, 33, 333, 1), (34, 34, 408, 2), (35, 35, 500, 3), (36, 36, 500, 4), (37, 37, 833, 5), (38, 38, 778, 6), (39, 39, 180, 7),
    (40, 40, 333, 8), (41, 41, 333, 9), (42, 42, 500, 10), (43, 43, 564, 11), (44, 44, 250, 12), (45, 45, 333, 13), (46, 46, 250, 14), (47, 47, 278, 15),
    (48, 48, 500, 16), (49, 49, 500, 17), (50, 50, 500, 18), (51, 51, 500, 19), (52, 52, 500, 20), (53, 53, 500, 21), (54, 54, 500, 22), (55, 55, 500, 23),
    (56, 56, 500, 24), (57, 57, 500, 25), (58, 58, 278, 26), (59, 59, 278, 27), (60, 60, 564, 28), (61, 61, 564, 29), (62, 62, 564, 30), (63, 63, 444, 31),
    (64, 64, 921, 32), (65, 65, 722, 33), (66, 66, 667, 34), (67, 67, 667, 35), (68, 68, 722, 36), (69, 69, 611, 37), (70, 70, 556, 38), (71, 71, 722, 39),
    (72, 72, 722, 40), (73, 73, 333, 41), (74, 74, 389, 42), (75, 75, 722, 43), (76, 76, 611, 44), (77, 77, 889, 45), (78, 78, 722, 46), (79, 79, 722, 47),
    (80, 80, 556, 48), (81, 81, 722, 49), (82, 82, 667, 50), (83, 83, 556, 51), (84, 84, 611, 52), (85, 85, 722, 53), (86, 86, 722, 54), (87, 87, 944, 55),
    (88, 88, 722, 56), (89, 89, 722, 57), (90, 90, 611, 58), (91, 91, 333, 59), (92, 92, 278, 60), (93, 93, 333, 61), (94, 94, 469, 62), (95, 95, 500, 63),
    (96, 96, 333, 64), (97, 97, 444, 65), (98, 98, 500, 66), (99, 99, 444, 67), (100, 100, 500, 68), (101, 101, 444, 69), (102, 102, 333, 70), (103, 103, 500, 71),
    (104, 104, 500, 72), (105, 105, 278, 73), (106, 106, 278, 74), (107, 107, 500, 75), (108, 108, 278, 76), (109, 109, 778, 77), (110, 110, 500, 78), (111, 111, 500, 79),
    (112, 112, 500, 80), (113, 113, 500, 81), (114, 114, 333, 82), (115, 115, 389, 83), (116, 116, 278, 84), (117, 117, 500, 85), (118, 118, 500, 86), (119, 119, 722, 87),
    (120, 120, 500, 88), (121, 121, 500, 89), (122, 122, 444, 90), (123, 123, 480, 91), (124, 124, 200, 92), (125, 125, 480, 93), (126, 126, 541, 94), (160, 160, 250, 0),
    (161, 161, 333, 96), (162, 162, 500, 97), (163, 163, 500, 98), (164, 164, 500, 99), (165, 165, 500, 100), (166, 166, 200, 101), (167, 167, 500, 102), (168, 168, 333, 103),
    (169, 169, 760, 104), (170, 170, 276, 105), (171, 171, 500, 106), (172, 172, 564, 107), (173, 173, 333, 13), (174, 174, 760, 109), (175, 175, 333, 110), (176, 176, 400, 111),
    (177, 177, 564, 112), (178, 178, 300, 113), (179, 179, 300, 114), (180, 180, 333, 115), (181, 181, 500, 116), (182, 182, 453, 117), (183, 183, 250, 118), (184, 184, 333, 119),
    (185, 185, 300, 120), (186, 186, 310, 121), (187, 187, 500, 122), (188, 188, 750, 123), (189, 189, 750, 124), (190, 190, 750, 125), (191, 191, 444, 126), (192, 192, 722, 127),
    (193, 193, 722, 128), (194, 194, 722, 129), (195, 195, 722, 130), (196, 196, 722, 131), (197, 197, 722, 132), (198, 198, 889, 133), (199, 199, 667, 134), (200, 200, 611, 135),
    (201, 201, 611, 136), (202, 202, 611, 137), (203, 203, 611, 138), (204, 204, 333, 139), (205, 205, 333, 140), (206, 206, 333, 141), (207, 207, 333, 142), (208, 208, 722, 143),
    (209, 209, 722, 144), (210, 210, 722, 145), (211, 211, 722, 146), (212, 212, 722, 147), (213, 213, 722, 148), (214, 214, 722, 149), (215, 215, 564, 150), (216, 216, 722, 151),
    (217, 217, 722, 152), (218, 218, 722, 153), (219, 219, 722, 154), (220, 220, 722, 155), (221, 221, 722, 156), (222, 222, 556, 157), (223, 223, 500, 158), (224, 224, 444, 159),
    (225, 225, 444, 160), (226, 226, 444, 161), (227, 227, 444, 162), (228, 228, 444, 163), (229, 229, 444, 164), (230, 230, 667, 165), (231, 231, 444, 166), (232, 232, 444, 167),
    (233, 233, 444, 168), (234, 234, 444, 169), (235, 235, 444, 170), (236, 236, 278, 171), (237, 237, 278, 172), (238, 238, 278, 173), (239, 239, 278, 174), (240, 240, 500, 175),
    (241, 241, 500, 176), (242, 242, 500, 177), (243, 243, 500, 178), (244, 244, 500, 179), (245, 245, 500, 180), (246, 246, 500, 181), (247, 247, 564, 182), (248, 248, 500, 183),
    (249, 249, 500, 184), (250, 250, 500, 185), (251, 251, 500, 186), (252, 252, 500, 187), (253, 253, 500, 188), (254, 254, 500, 189), (255, 255, 500, 190), (338, 140, 889, 191),
    (339, 156, 722, 192), (352, 138, 556, 193), (353, 154, 389, 194), (376, 159, 500, 190), (381, 142, 611, 196), (382, 158, 444, 197), (402, 131, 500, 198), (710, 136, 333, 199),
    (732, 152, 333, 200), (8211, 150, 500, 201), (8212, 151, 1000, 202), (8216, 145, 333, 203), (8217, 146, 333, 204), (8218, 130, 333, 205), (8220, 147, 444, 206), (8221, 148, 444, 207),
    (8222, 132, 444, 208), (8224, 134, 500, 209), (8225, 135, 500, 210), (8226, 149, 350, 211), (8230, 133, 1000, 212), (8240, 137, 1000, 213), (8249, 139, 333, 214), (8250, 155, 333, 215),
    (8364, 128, 500, 216), (8482, 153, 980, 217),
];
/// Times-Roman kerning between WinAnsi glyph names: (left name id, right name id, amount).
const TIMES_KERN: [(u8, u8, i16); 935] = [
    (0, 33, -55), (0, 52, -18), (0, 54, -50), (0, 55, -30), (0, 57, -90), (0, 127, -55), (0, 128, -55), (0, 129, -55), (0, 130, -55), (0, 131, -55), (0, 132, -55), (0, 156, -90),
    (12, 204, -70), (12, 207, -70), (14, 204, -70), (14, 207, -70), (33, 35, -40), (33, 39, -40), (33, 47, -55), (33, 49, -55), (33, 52, -111), (33, 53, -55), (33, 54, -135), (33, 55, -90),
    (33, 57, -105), (33, 86, -74), (33, 87, -92), (33, 89, -92), (33, 134, -40), (33, 145, -55), (33, 146, -55), (33, 147, -55), (33, 148, -55), (33, 149, -55), (33, 151, -55), (33, 152, -55),
    (33, 153, -55), (33, 154, -55), (33, 155, -55), (33, 156, -105), (33, 188, -92), (33, 190, -92), (33, 204, -111), (34, 33, -35), (34, 53, -10), (34, 127, -35), (34, 128, -35), (34, 129, -35),
    (34, 130, -35), (34, 131, -35), (34, 132, -35), (34, 152, -10), (34, 153, -10), (34, 154, -10), (34, 155, -10), (36, 33, -40), (36, 54, -40), (36, 55, -30), (36, 57, -55), (36, 127, -40),
    (36, 128, -40), (36, 129, -40), (36, 130, -40), (36, 131, -40), (36, 132, -40), (36, 156, -55), (38, 12, -80), (38, 14, -80), (38, 33, -74), (38, 65, -15), (38, 79, -15), (38, 127, -74),
    (38, 128, -74), (38, 129, -74), (38, 130, -74), (38, 131, -74), (38, 132, -74), (38, 159, -15), (38, 160, -15), (38, 161, -15), (38, 162, -15), (38, 163, -15), (38, 164, -15), (38, 177, -15),
    (38, 178, -15), (38, 179, -15), (38, 180, -15), (38, 181, -15), (38, 183, -15), (42, 33, -60), (42, 127, -60), (42, 128, -60), (42, 129, -60), (42, 130, -60), (42, 131, -60), (42, 132, -60),
    (43, 47, -30), (43, 69, -25), (43, 79, -35), (43, 85, -15), (43, 89, -25), (43, 145, -30), (43, 146, -30), (43, 147, -30), (43, 148, -30), (43, 149, -30), (43, 151, -30), (43, 167, -25),
    (43, 168, -25), (43, 169, -25), (43, 170, -25), (43, 177, -35), (43, 178, -35), (43, 179, -35), (43, 180, -35), (43, 181, -35), (43, 183, -35), (43, 184, -15), (43, 185, -15), (43, 186, -15),
    (43, 187, -15), (43, 188, -25), (43, 190, -25), (44, 52, -92), (44, 54, -100), (44, 55, -74), (44, 57, -100), (44, 89, -55), (44, 156, -100), (44, 188, -55), (44, 190, -55), (44, 204, -92),
    (46, 33, -35), (46, 127, -35), (46, 128, -35), (46, 129, -35), (46, 130, -35), (46, 131, -35), (46, 132, -35), (47, 33, -35), (47, 52, -40), (47, 54, -50), (47, 55, -35), (47, 56, -40),
    (47, 57, -50), (47, 127, -35), (47, 128, -35), (47, 129, -35), (47, 130, -35), (47, 131, -35), (47, 132, -35), (47, 156, -50), (48, 12, -111), (48, 14, -111), (48, 33, -92), (48, 65, -15),
    (48, 127, -92), (48, 128, -92), (48, 129, -92), (48, 130, -92), (48, 131, -92), (48, 132, -92), (48, 159, -15), (48, 160, -15), (48, 161, -15), (48, 162, -15), (48, 163, -15), (48, 164, -15),
    (49, 53, -10), (49, 152, -10), (49, 153, -10), (49, 154, -10), (49, 155, -10), (50, 47, -40), (50, 52, -60), (50, 53, -40), (50, 54, -80), (50, 55, -55), (50, 57, -65), (50, 145, -40),
    (50, 146, -40), (50, 147, -40), (50, 148, -40), (50, 149, -40), (50, 151, -40), (50, 152, -40), (50, 153, -40), (50, 154, -40), (50, 155, -40), (50, 156, -65), (52, 12, -74), (52, 13, -92),
    (52, 14, -74), (52, 26, -50), (52, 27, -55), (52, 33, -93), (52, 47, -18), (52, 65, -80), (52, 69, -70), (52, 73, -35), (52, 79, -80), (52, 82, -35), (52, 85, -45), (52, 87, -80),
    (52, 89, -80), (52, 127, -93), (52, 128, -93), (52, 129, -93), (52, 130, -93), (52, 131, -93), (52, 132, -93), (52, 145, -18), (52, 146, -18), (52, 147, -18), (52, 148, -18), (52, 149, -18),
    (52, 151, -18), (52, 159, -40), (52, 160, -80), (52, 161, -80), (52, 162, -40), (52, 163, -40), (52, 164, -80), (52, 167, -70), (52, 168, -70), (52, 169, -70), (52, 170, -30), (52, 172, -35),
    (52, 177, -80), (52, 178, -80), (52, 179, -80), (52, 180, -80), (52, 181, -80), (52, 183, -80), (52, 184, -45), (52, 185, -45), (52, 186, -45), (52, 187, -45), (52, 188, -80), (52, 190, -80),
    (53, 33, -40), (53, 127, -40), (53, 128, -40), (53, 129, -40), (53, 130, -40), (53, 131, -40), (53, 132, -40), (54, 12, -129), (54, 13, -100), (54, 14, -129), (54, 26, -74), (54, 27, -74),
    (54, 33, -135), (54, 39, -15), (54, 47, -40), (54, 65, -111), (54, 69, -111), (54, 73, -60), (54, 79, -129), (54, 85, -75), (54, 127, -135), (54, 128, -135), (54, 129, -135), (54, 130, -135),
    (54, 131, -135), (54, 132, -135), (54, 145, -40), (54, 146, -40), (54, 147, -40), (54, 148, -40), (54, 149, -40), (54, 151, -40), (54, 159, -71), (54, 160, -111), (54, 161, -71), (54, 162, -71),
    (54, 163, -71), (54, 164, -111), (54, 167, -71), (54, 168, -111), (54, 169, -71), (54, 170, -71), (54, 171, -20), (54, 172, -60), (54, 173, -20), (54, 174, -20), (54, 177, -89), (54, 178, -129),
    (54, 179, -129), (54, 180, -89), (54, 181, -89), (54, 183, -129), (54, 184, -75), (54, 185, -75), (54, 186, -75), (54, 187, -75), (55, 12, -92), (55, 13, -65), (55, 14, -92), (55, 26, -37),
    (55, 27, -37), (55, 33, -120), (55, 47, -10), (55, 65, -80), (55, 69, -80), (55, 73, -40), (55, 79, -80), (55, 85, -50), (55, 89, -73), (55, 127, -120), (55, 128, -120), (55, 129, -120),
    (55, 130, -120), (55, 131, -120), (55, 132, -120), (55, 145, -10), (55, 146, -10), (55, 147, -10), (55, 148, -10), (55, 149, -10), (55, 151, -10), (55, 159, -80), (55, 160, -80), (55, 161, -80),
    (55, 162, -80), (55, 163, -80), (55, 164, -80), (55, 167, -40), (55, 168, -80), (55, 169, -80), (55, 170, -40), (55, 172, -40), (55, 177, -80), (55, 178, -80), (55, 179, -80), (55, 180, -80),
    (55, 181, -80), (55, 183, -80), (55, 184, -50), (55, 185, -50), (55, 186, -50), (55, 187, -50), (55, 188, -73), (55, 190, -73), (57, 12, -129), (57, 13, -111), (57, 14, -129), (57, 26, -92),
    (57, 27, -92), (57, 33, -120), (57, 47, -30), (57, 65, -100), (57, 69, -100), (57, 73, -55), (57, 79, -110), (57, 85, -111), (57, 127, -120), (57, 128, -120), (57, 129, -120), (57, 130, -120),
    (57, 131, -120), (57, 132, -120), (57, 145, -30), (57, 146, -30), (57, 147, -30), (57, 148, -30), (57, 149, -30), (57, 151, -30), (57, 159, -60), (57, 160, -100), (57, 161, -100), (57, 162, -60),
    (57, 163, -60), (57, 164, -100), (57, 167, -60), (57, 168, -100), (57, 169, -100), (57, 170, -60), (57, 172, -55), (57, 177, -70), (57, 178, -110), (57, 179, -110), (57, 180, -70), (57, 181, -70),
    (57, 183, -110), (57, 184, -71), (57, 185, -111), (57, 186, -111), (57, 187, -71), (65, 86, -20), (65, 87, -15), (66, 14, -40), (66, 85, -20), (66, 86, -15), (66, 184, -20), (66, 185, -20),
    (66, 186, -20), (66, 187, -20), (67, 89, -15), (67, 188, -15), (67, 190, -15), (69, 71, -15), (69, 86, -25), (69, 87, -25), (69, 88, -15), (69, 89, -15), (69, 188, -15), (69, 190, -15),
    (70, 65, -10), (70, 70, -25), (70, 73, -20), (70, 159, -10), (70, 160, -10), (70, 161, -10), (70, 162, -10), (70, 163, -10), (70, 164, -10), (70, 172, -20), (70, 204, 55), (71, 65, -5),
    (71, 159, -5), (71, 160, -5), (71, 161, -5), (71, 162, -5), (71, 163, -5), (71, 164, -5), (72, 89, -5), (72, 188, -5), (72, 190, -5), (73, 86, -25), (75, 69, -10), (75, 79, -10),
    (75, 89, -15), (75, 167, -10), (75, 168, -10), (75, 169, -10), (75, 170, -10), (75, 177, -10), (75, 178, -10), (75, 179, -10), (75, 180, -10), (75, 181, -10), (75, 183, -10), (75, 188, -15),
    (75, 190, -15), (76, 87, -10), (78, 86, -40), (78, 89, -15), (78, 188, -15), (78, 190, -15), (79, 86, -15), (79, 87, -25), (79, 89, -10), (79, 188, -10), (79, 190, -10), (80, 89, -10),
    (80, 188, -10), (80, 190, -10), (82, 12, -40), (82, 13, -20), (82, 14, -55), (82, 71, -18), (86, 12, -65), (86, 14, -65), (86, 65, -25), (86, 69, -15), (86, 79, -20), (86, 159, -25),
    (86, 160, -25), (86, 161, -25), (86, 162, -25), (86, 163, -25), (86, 164, -25), (86, 167, -15), (86, 168, -15), (86, 169, -15), (86, 170, -15), (86, 177, -20), (86, 178, -20), (86, 179, -20),
    (86, 180, -20), (86, 181, -20), (86, 183, -20), (87, 12, -65), (87, 14, -65), (87, 65, -10), (87, 79, -10), (87, 159, -10), (87, 160, -10), (87, 161, -10), (87, 162, -10), (87, 163, -10),
    (87, 164, -10), (87, 177, -10), (87, 178, -10), (87, 179, -10), (87, 180, -10), (87, 181, -10), (87, 183, -10), (88, 69, -15), (88, 167, -15), (88, 168, -15), (88, 169, -15), (88, 170, -15),
    (89, 12, -65), (89, 14, -65), (127, 35, -40), (127, 39, -40), (127, 47, -55), (127, 49, -55), (127, 52, -111), (127, 53, -55), (127, 54, -135), (127, 55, -90), (127, 57, -105), (127, 86, -74),
    (127, 87, -92), (127, 89, -92), (127, 134, -40), (127, 145, -55), (127, 146, -55), (127, 147, -55), (127, 148, -55), (127, 149, -55), (127, 151, -55), (127, 152, -55), (127, 153, -55), (127, 154, -55),
    (127, 155, -55), (127, 156, -105), (127, 188, -92), (127, 190, -92), (127, 204, -111), (128, 35, -40), (128, 39, -40), (128, 47, -55), (128, 49, -55), (128, 52, -111), (128, 53, -55), (128, 54, -135),
    (128, 55, -90), (128, 57, -105), (128, 86, -74), (128, 87, -92), (128, 89, -92), (128, 134, -40), (128, 145, -55), (128, 146, -55), (128, 147, -55), (128, 148, -55), (128, 149, -55), (128, 151, -55),
    (128, 152, -55), (128, 153, -55), (128, 154, -55), (128, 155, -55), (128, 156, -105), (128, 188, -92), (128, 190, -92), (128, 204, -111), (129, 35, -40), (129, 39, -40), (129, 47, -55), (129, 49, -55),
    (129, 52, -111), (129, 53, -55), (129, 54, -135), (129, 55, -90), (129, 57, -105), (129, 86, -74), (129, 87, -92), (129, 89, -92), (129, 134, -40), (129, 145, -55), (129, 146, -55), (129, 147, -55),
    (129, 148, -55), (129, 149, -55), (129, 151, -55), (129, 152, -55), (129, 153, -55), (129, 154, -55), (129, 155, -55), (129, 156, -105), (129, 188, -92), (129, 190, -92), (129, 204, -111), (130, 35, -40),
    (130, 39, -40), (130, 47, -55), (130, 49, -55), (130, 52, -111), (130, 53, -55), (130, 54, -135), (130, 55, -90), (130, 57, -105), (130, 86, -74), (130, 87, -92), (130, 89, -92), (130, 134, -40),
    (130, 145, -55), (130, 146, -55), (130, 147, -55), (130, 148, -55), (130, 149, -55), (130, 151, -55), (130, 152, -55), (130, 153, -55), (130, 154, -55), (130, 155, -55), (130, 156, -105), (130, 188, -92),
    (130, 190, -92), (130, 204, -111), (131, 35, -40), (131, 39, -40), (131, 47, -55), (131, 49, -55), (131, 52, -111), (131, 53, -55), (131, 54, -135), (131, 55, -90), (131, 57, -105), (131, 86, -74),
    (131, 87, -92), (131, 89, -92), (131, 134, -40), (131, 145, -55), (131, 146, -55), (131, 147, -55), (131, 148, -55), (131, 149, -55), (131, 151, -55), (131, 152, -55), (131, 153, -55), (131, 154, -55),
    (131, 155, -55), (131, 156, -105), (131, 188, -92), (131, 190, -92), (131, 204, -111), (132, 35, -40), (132, 39, -40), (132, 47, -55), (132, 49, -55), (132, 52, -111), (132, 53, -55), (132, 54, -135),
    (132, 55, -90), (132, 57, -105), (132, 86, -74), (132, 87, -92), (132, 89, -92), (132, 134, -40), (132, 145, -55), (132, 146, -55), (132, 147, -55), (132, 148, -55), (132, 149, -55), (132, 151, -55),
    (132, 152, -55), (132, 153, -55), (132, 154, -55), (132, 155, -55), (132, 156, -105), (132, 188, -92), (132, 190, -92), (132, 204, -111), (144, 33, -35), (144, 127, -35), (144, 128, -35), (144, 129, -35),
    (144, 130, -35), (144, 131, -35), (144, 132, -35), (145, 33, -35), (145, 52, -40), (145, 54, -50), (145, 55, -35), (145, 56, -40), (145, 57, -50), (145, 127, -35), (145, 128, -35), (145, 129, -35),
    (145, 130, -35), (145, 131, -35), (145, 132, -35), (145, 156, -50), (146, 33, -35), (146, 52, -40), (146, 54, -50), (146, 55, -35), (146, 56, -40), (146, 57, -50), (146, 127, -35), (146, 128, -35),
    (146, 129, -35), (146, 130, -35), (146, 131, -35), (146, 132, -35), (146, 156, -50), (147, 33, -35), (147, 52, -40), (147, 54, -50), (147, 55, -35), (147, 56, -40), (147, 57, -50), (147, 127, -35),
    (147, 128, -35), (147, 129, -35), (147, 130, -35), (147, 131, -35), (147, 132, -35), (147, 156, -50), (148, 33, -35), (148, 52, -40), (148, 54, -50), (148, 55, -35), (148, 56, -40), (148, 57, -50),
    (148, 127, -35), (148, 128, -35), (148, 129, -35), (148, 130, -35), (148, 131, -35), (148, 132, -35), (148, 156, -50), (149, 33, -35), (149, 52, -40), (149, 54, -50), (149, 55, -35), (149, 56, -40),
    (149, 57, -50), (149, 127, -35), (149, 128, -35), (149, 129, -35), (149, 130, -35), (149, 131, -35), (149, 132, -35), (149, 156, -50), (151, 33, -35), (151, 52, -40), (151, 54, -50), (151, 55, -35),
    (151, 56, -40), (151, 57, -50), (151, 127, -35), (151, 128, -35), (151, 129, -35), (151, 130, -35), (151, 131, -35), (151, 132, -35), (151, 156, -50), (152, 33, -40), (152, 127, -40), (152, 128, -40),
    (152, 129, -40), (152, 130, -40), (152, 131, -40), (152, 132, -40), (153, 33, -40), (153, 127, -40), (153, 128, -40), (153, 129, -40), (153, 130, -40), (153, 131, -40), (153, 132, -40), (154, 33, -40),
    (154, 127, -40), (154, 128, -40), (154, 129, -40), (154, 130, -40), (154, 131, -40), (154, 132, -40), (155, 33, -40), (155, 127, -40), (155, 128, -40), (155, 129, -40), (155, 130, -40), (155, 131, -40),
    (155, 132, -40), (156, 12, -129), (156, 13, -111), (156, 14, -129), (156, 26, -92), (156, 27, -92), (156, 33, -120), (156, 47, -30), (156, 65, -100), (156, 69, -100), (156, 73, -55), (156, 79, -110),
    (156, 85, -111), (156, 127, -120), (156, 128, -120), (156, 129, -120), (156, 130, -120), (156, 131, -120), (156, 132, -120), (156, 145, -30), (156, 146, -30), (156, 147, -30), (156, 148, -30), (156, 149, -30),
    (156, 151, -30), (156, 159, -60), (156, 160, -100), (156, 161, -100), (156, 162, -60), (156, 163, -60), (156, 164, -100), (156, 167, -60), (156, 168, -100), (156, 169, -100), (156, 170, -60), (156, 172, -55),
    (156, 177, -70), (156, 178, -110), (156, 179, -110), (156, 180, -70), (156, 181, -70), (156, 183, -110), (156, 184, -71), (156, 185, -111), (156, 186, -111), (156, 187, -71), (159, 86, -20), (159, 87, -15),
    (160, 86, -20), (160, 87, -15), (161, 86, -20), (161, 87, -15), (162, 86, -20), (162, 87, -15), (163, 86, -20), (163, 87, -15), (164, 86, -20), (164, 87, -15), (166, 89, -15), (166, 188, -15),
    (166, 190, -15), (167, 71, -15), (167, 86, -25), (167, 87, -25), (167, 88, -15), (167, 89, -15), (167, 188, -15), (167, 190, -15), (168, 71, -15), (168, 86, -25), (168, 87, -25), (168, 88, -15),
    (168, 89, -15), (168, 188, -15), (168, 190, -15), (169, 71, -15), (169, 86, -25), (169, 87, -25), (169, 88, -15), (169, 89, -15), (169, 188, -15), (169, 190, -15), (170, 71, -15), (170, 86, -25),
    (170, 87, -25), (170, 88, -15), (170, 89, -15), (170, 188, -15), (170, 190, -15), (171, 86, -25), (172, 86, -25), (173, 86, -25), (174, 86, -25), (176, 86, -40), (176, 89, -15), (176, 188, -15),
    (176, 190, -15), (177, 86, -15), (177, 87, -25), (177, 89, -10), (177, 188, -10), (177, 190, -10), (178, 86, -15), (178, 87, -25), (178, 89, -10), (178, 188, -10), (178, 190, -10), (179, 86, -15),
    (179, 87, -25), (179, 89, -10), (179, 188, -10), (179, 190, -10), (180, 86, -15), (180, 87, -25), (180, 89, -10), (180, 188, -10), (180, 190, -10), (181, 86, -15), (181, 87, -25), (181, 89, -10),
    (181, 188, -10), (181, 190, -10), (183, 86, -15), (183, 87, -25), (183, 89, -10), (183, 188, -10), (183, 190, -10), (188, 12, -65), (188, 14, -65), (190, 12, -65), (190, 14, -65), (203, 33, -80),
    (203, 127, -80), (203, 128, -80), (203, 129, -80), (203, 130, -80), (203, 131, -80), (203, 132, -80), (203, 203, -74), (204, 0, -74), (204, 68, -50), (204, 76, -10), (204, 82, -50), (204, 83, -55),
    (204, 84, -18), (204, 86, -50), (204, 194, -55), (204, 204, -74), (206, 33, -80), (206, 127, -80), (206, 128, -80), (206, 129, -80), (206, 130, -80), (206, 131, -80), (206, 132, -80),
];
