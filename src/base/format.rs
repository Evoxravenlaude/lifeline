//! Port of `lifeline-ts/src/core/format.ts` (175 lines of TypeScript).
//!
//! Replies are written in a small markdown: **bold**, *italic*, `code`, ```blocks```,
//! [links](url), "- " lists, and the odd header or table a model slips in.
//! Each channel gets it rendered its own way, so nobody ever sees a raw asterisk:
//!  - Telegram: HTML. `code` and blocks are tap-to-copy there.
//!  - SMS and iMessage: clean plain text.
//!  - Web: the browser renders the same markdown (web/app.js, md()).

use crate::js::JsRegex;
use crate::prelude::*;

fn fence() -> &'static JsRegex {
    js_re!(r"```[ \t]*([\w+-]*)[ \t]*\n?([\s\S]*?)```", "g")
}
fn inline_re() -> &'static JsRegex {
    js_re!(r"`([^`\n]+)`", "g")
}
/// Things people copy: EVM addresses and hashes, Solana-style base58 addresses.
fn evm() -> &'static JsRegex {
    js_re!(r"\b0x[0-9a-fA-F]{40}(?:[0-9a-fA-F]{24})?\b", "g")
}
fn base58() -> &'static JsRegex {
    js_re!(r"(?<![\w/.=?&#])(?=[1-9A-HJ-NP-Za-km-z]*\d)(?=[1-9A-HJ-NP-Za-km-z]*[A-Z])(?=[1-9A-HJ-NP-Za-km-z]*[a-z])[1-9A-HJ-NP-Za-km-z]{32,44}(?![\w/])", "g")
}

fn esc_html(t: &str) -> String {
    t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}
fn esc_attr(t: &str) -> String {
    esc_html(t).replace('"', "&quot;")
}

/// Markdown tables become one line per row: "a · b · c". The separator row goes.
fn untable(t: &str) -> String {
    t.split('\n')
        .flat_map(|l| {
            if !js_re!(r"^\s*\|.*\|\s*$").test(l) {
                return vec![l.to_string()];
            }
            if js_re!(r"^\s*\|[\s:|-]+\|\s*$").test(l) {
                return vec![];
            }
            let inner = js_re!(r"^\||\|$", "g").replace(js_trim(l), "");
            vec![inner.split('|').map(js_trim).filter(|c| !c.is_empty()).collect::<Vec<_>>().join(" · ")]
        })
        .collect::<Vec<_>>()
        .join("\n")
}

struct Block {
    lang: String,
    body: String,
}

struct Protected {
    text: String,
    blocks: Vec<Block>,
    spans: Vec<String>,
}

fn strip_trailing_nl(s: &str) -> String {
    s.strip_suffix('\n').unwrap_or(s).to_string()
}

/// Pull code out first so nothing inside it is touched, then put it back rendered.
fn protect(md: &str) -> Protected {
    let mut blocks: Vec<Block> = Vec::new();
    let mut spans: Vec<String> = Vec::new();
    let text = fence().replace_with(md, |c| {
        blocks.push(Block { lang: c.str(1).to_string(), body: strip_trailing_nl(c.str(2)) });
        format!("\u{0}B{}\u{0}", blocks.len() - 1)
    });
    let text = inline_re().replace_with(&text, |c| {
        spans.push(c.str(1).to_string());
        format!("\u{0}S{}\u{0}", spans.len() - 1)
    });
    Protected { text, blocks, spans }
}

fn inline_marks(t: &str, b: &dyn Fn(&str) -> String, i: &dyn Fn(&str) -> String) -> String {
    let t = js_re!(r"\*\*(?=\S)([^*\n]+?)(?<=\S)\*\*", "g").replace_with(t, |c| b(c.str(1)));
    let t = js_re!(r"(?<![\w])__(?=\S)([^_\n]+?)(?<=\S)__(?![\w])", "g").replace_with(&t, |c| b(c.str(1)));
    let t = js_re!(r"(?<![*\w])\*(?=[^\s*])([^*\n]+?)(?<=[^\s*])\*(?![*\w])", "g").replace_with(&t, |c| i(c.str(1)));
    js_re!(r"(?<![\w_])_(?=[^\s_])([^_\n]+?)(?<=[^\s_])_(?![\w_])", "g").replace_with(&t, |c| i(c.str(1)))
}

fn bold(s: &str) -> String {
    format!("<b>{s}</b>")
}
fn italic(s: &str) -> String {
    format!("<i>{s}</i>")
}

fn html_links(e: &str) -> String {
    js_re!(r"\[([^\]\n]+)\]\((https?:\/\/[^\s)]+)\)", "g").replace_with(e, |c| {
        format!("<a href=\"{}\">{}</a>", esc_attr(&c.str(2).replace("&amp;", "&")), c.str(1))
    })
}

fn span_at(spans: &[String], k: &str) -> Option<String> {
    k.parse::<usize>().ok().and_then(|i| spans.get(i).cloned())
}

fn render_block(b: &Block) -> String {
    if !b.lang.is_empty() {
        format!("<pre><code class=\"language-{}\">{}</code></pre>", esc_attr(&b.lang), esc_html(&b.body))
    } else {
        format!("<pre>{}</pre>", esc_html(&b.body))
    }
}

fn block_at<'a>(blocks: &'a [Block], k: &str) -> Option<&'a Block> {
    k.parse::<usize>().ok().and_then(|i| blocks.get(i))
}

/// Telegram HTML. Safe to send with parse_mode HTML: every tag it writes is closed, everything else is escaped.
pub fn to_telegram_html(md: &str) -> String {
    let Protected { text, blocks, spans } = protect(&untable(md));
    let lines: Vec<&str> = text.split('\n').collect();
    // Replies written by the app (no marks of their own) get a bold first line when it reads as a title.
    let marked = js_re!(r"\*\*|^\s*[-*•#]\s|\u0000", "m").test(&text);
    // Lists are drawn as a small tree, like a dashboard: "├" for each item and "└" for the last in a run.
    let bullet_re = js_re!(r"^\s*[-*+•]\s+");
    let is_bullet: Vec<bool> = lines.iter().map(|l| bullet_re.test(l)).collect();
    let out = lines
        .iter()
        .enumerate()
        .map(|(n, raw)| {
            let mut line = raw.to_string();
            let bullet = bullet_re.test(&line);
            if bullet {
                line = bullet_re.replace(&line, "");
            }
            let head = js_re!(r"^\s*#{1,6}\s+").test(&line);
            if head {
                line = js_re!(r"^\s*#{1,6}\s+").replace(&line, "");
                line = js_re!(r"\s*#+\s*$").replace(&line, "");
            }
            let mut e = esc_html(&line);
            e = html_links(&e);
            e = inline_marks(&e, &bold, &italic);
            // Addresses become tap-to-copy, but never inside a tag or a link.
            e = js_re!(r"(<a [^>]*>.*?<\/a>|<[^>]+>)")
                .split(&e)
                .into_iter()
                .map(|part| {
                    if part.starts_with('<') {
                        part
                    } else {
                        let p = evm().replace_with(&part, |m| format!("<code>{}</code>", m.full()));
                        base58().replace_with(&p, |m| format!("<code>{}</code>", m.full()))
                    }
                })
                .collect::<Vec<_>>()
                .join("");
            // A short line that reads like a label ("Evening:", or a first line followed by a body) is set in bold.
            let len = js_len(&line);
            let plain_label = !js_re!(r"[<*_]").test(&line)
                && ((js_re!(r"^[A-Z][^:]{1,40}:$").test(&line) && len < 44)
                    || (!marked && n == 0 && lines.len() >= 3 && len < 70 && js_re!(r"[.:!?]$").test(&line)));
            if head || plain_label {
                e = format!("<b>{e}</b>");
            }
            let prefix = if bullet {
                if is_bullet.get(n + 1).copied().unwrap_or(false) { "├ " } else { "└ " }
            } else {
                ""
            };
            format!("{prefix}{e}")
        })
        .collect::<Vec<_>>()
        .join("\n");
    let out = js_re!(r"\u0000S(\d+)\u0000", "g").replace_with(&out, |c| {
        format!("<code>{}</code>", esc_html(&span_at(&spans, c.str(1)).unwrap_or_default()))
    });
    js_re!(r"\u0000B(\d+)\u0000", "g").replace_with(&out, |c| block_at(&blocks, c.str(1)).map(render_block).unwrap_or_default())
}

/// Plain text for SMS and iMessage: the marks go, the words and links stay.
pub fn to_plain(md: &str) -> String {
    let Protected { text, blocks, spans } = protect(&untable(md));
    let out = text
        .split('\n')
        .map(|raw| {
            let line = js_re!(r"^\s*[-*+•]\s+").replace(raw, "- ");
            let line = js_re!(r"^\s*#{1,6}\s+").replace(&line, "");
            let line = js_re!(r"\s*#+\s*$").replace(&line, "");
            let line = js_re!(r"\[([^\]\n]+)\]\((https?:\/\/[^\s)]+)\)", "g").replace_with(&line, |c| {
                let (label, url) = (c.str(1), c.str(2));
                if label == url { url.to_string() } else { format!("{label} ({url})") }
            });
            inline_marks(&line, &|s| s.to_string(), &|s| s.to_string())
        })
        .collect::<Vec<_>>()
        .join("\n");
    let out = js_re!(r"\u0000S(\d+)\u0000", "g").replace_with(&out, |c| span_at(&spans, c.str(1)).unwrap_or_default());
    js_re!(r"\u0000B(\d+)\u0000", "g").replace_with(&out, |c| block_at(&blocks, c.str(1)).map(|b| b.body.clone()).unwrap_or_default())
}

/// What in a reply is meant to be copied, in order: blocks, then `code`, then addresses.
pub fn copyables(md: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for m in fence().match_all(md) {
        found.push(strip_trailing_nl(m.str(2)));
    }
    let rest = fence().replace(md, " ");
    for m in inline_re().match_all(&rest) {
        found.push(m.str(1).to_string());
    }
    let bare = inline_re().replace(&rest, " ");
    for m in evm().match_all(&bare) {
        found.push(m.full().to_string());
    }
    for m in base58().match_all(&bare) {
        found.push(m.full().to_string());
    }
    let mut out: Vec<String> = Vec::new();
    for s in found {
        let t = js_trim(&s).to_string();
        if !t.is_empty() && !out.contains(&t) {
            out.push(t);
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
pub struct CopyButton { pub label: String, pub text: String }

/// A copy button for Telegram when a reply has exactly one thing worth copying and it fits (Telegram allows 256 characters).
pub fn copy_button(md: &str) -> Option<CopyButton> {
    let all = copyables(md);
    // "7KQ2XM" and "link 7KQ2XM" are one thing to copy: keep the longer.
    let c: Vec<&String> = all.iter().filter(|x| !all.iter().any(|y| y != *x && y.contains(x.as_str()))).collect();
    if c.len() != 1 || js_len(c[0]) > 256 {
        return None;
    }
    let s = c[0].clone();
    let address = js_re!(r"^0x[0-9a-fA-F]{40}$").test(&s)
        || js_re!(r"^(?:(?<![\w/.=?&#])(?=[1-9A-HJ-NP-Za-km-z]*\d)(?=[1-9A-HJ-NP-Za-km-z]*[A-Z])(?=[1-9A-HJ-NP-Za-km-z]*[a-z])[1-9A-HJ-NP-Za-km-z]{32,44}(?![\w/]))$").test(&s);
    let label = if js_re!(r"^(?:link )?[A-Z0-9]{6}$").test(&s) {
        "Copy code"
    } else if address {
        "Copy address"
    } else if js_re!(r"\s").test(&s) && js_len(&s) > 40 {
        "Copy message"
    } else {
        "Copy"
    };
    Some(CopyButton { label: label.to_string(), text: s })
}

/// A Telegram rich message (Bot API 10.1) from the reply's markdown, as rich-message HTML: a "**Label**" line or a
/// header becomes a heading, "- " runs a list, "1." runs a numbered list, a markdown table a real table, a fenced
/// block a code block, and every other line a paragraph. Inline marks, links and code stay. The last "Sources"
/// list, if there is one, goes into a details block so a long answer ends tidily.
pub fn to_rich_html(md: &str) -> String {
    let Protected { text, blocks, spans } = protect(md);
    let inline = |line: &str| -> String {
        let e = esc_html(line);
        let e = html_links(&e);
        let e = inline_marks(&e, &bold, &italic);
        js_re!(r"\u0000S(\d+)\u0000", "g").replace_with(&e, |c| {
            format!("<code>{}</code>", esc_html(&span_at(&spans, c.str(1)).unwrap_or_default()))
        })
    };
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    let mut sources_at: isize = -1;
    let table_row = js_re!(r"^\s*\|.*\|\s*$");
    while i < lines.len() {
        let l = lines[i];
        let t = js_trim(l);
        if t.is_empty() {
            i += 1;
            continue;
        }
        if let Some(block) = js_re!(r"^\u0000B(\d+)\u0000$").exec(t) {
            if let Some(b) = block_at(&blocks, block.str(1)) {
                out.push(render_block(b));
            }
            i += 1;
            continue;
        }
        let head = js_re!(r"^#{1,6}\s+(.+?)\s*#*$").exec(t).or_else(|| js_re!(r"^\*\*([^*\n]{1,80})\*\*:?$").exec(t));
        if let Some(head) = head {
            if js_re!(r"^sources$", "i").test(js_trim(head.str(1))) {
                sources_at = out.len() as isize;
            }
            out.push(format!("<h3>{}</h3>", inline(head.str(1))));
            i += 1;
            continue;
        }
        if table_row.test(l) {
            let mut rows: Vec<Vec<String>> = Vec::new();
            while i < lines.len() && table_row.test(lines[i]) {
                if !js_re!(r"^\s*\|[\s:|-]+\|\s*$").test(lines[i]) {
                    let inner = js_re!(r"^\||\|$", "g").replace(js_trim(lines[i]), "");
                    rows.push(inner.split('|').map(|c| js_trim(c).to_string()).collect());
                }
                i += 1;
            }
            let body: String = rows
                .iter()
                .enumerate()
                .map(|(n, r)| {
                    let cells: String = r
                        .iter()
                        .map(|c| if n == 0 { format!("<th>{}</th>", inline(c)) } else { format!("<td>{}</td>", inline(c)) })
                        .collect();
                    format!("<tr>{cells}</tr>")
                })
                .collect();
            out.push(format!("<table>{body}</table>"));
            continue;
        }
        let bullet = js_re!(r"^\s*[-*+•]\s+");
        let num_re = js_re!(r"^\s*\d{1,3}[.)]\s+");
        if bullet.test(l) || num_re.test(l) {
            let is_bullet = bullet.test(l);
            let re = if is_bullet { bullet } else { num_re };
            let mut items: Vec<String> = Vec::new();
            while i < lines.len() && re.test(lines[i]) {
                items.push(format!("<li>{}</li>", inline(&re.replace(lines[i], ""))));
                i += 1;
            }
            out.push(if is_bullet { format!("<ul>{}</ul>", items.join("")) } else { format!("<ol>{}</ol>", items.join("")) });
            continue;
        }
        out.push(format!("<p>{}</p>", inline(t)));
        i += 1;
    }
    // A long answer's sources fold away under their heading.
    if sources_at >= 0 && sources_at == out.len() as isize - 2 {
        let list = out.pop().unwrap_or_default();
        out.pop();
        out.push(format!("<details><summary>Sources</summary>{list}</details>"));
    }
    out.join("")
}
