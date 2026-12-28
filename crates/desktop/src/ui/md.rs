//! Lightweight markdown renderer for assistant output.
//!
//! The chat transcript used to show the model answer as raw plain text, so
//! headings, bold, lists and fenced code blocks all came out as literal
//! `**` / ```` ``` ```` noise. This module parses a small, safe subset of
//! markdown (headings, paragraphs, lists, blockquotes, pipe tables, fenced
//! code blocks, horizontal rules and inline bold / italic / code / strike /
//! links) and renders it with the same native GPUI primitives the rest of the
//! UI uses. Inline markers are stripped and their ranges styled, so the text
//! reads cleanly while staying selectable.
//!
//! Block recognition is deliberately a little looser than CommonMark: models
//! write `##标题`, `> ## 标题` and `| a | b |` tables far more often than the
//! strict spec allows, and anything a block parser misses falls through to a
//! paragraph and shows its markers verbatim.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use gpui_kit::base::SelectableText;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::ui::theme;
use crate::ui::{self, c};

#[derive(Debug, PartialEq, Eq, Clone)]
enum Block {
    Paragraph(String),
    Heading { level: usize, text: String },
    CodeBlock { lang: String, code: String },
    ListItem { marker: String, text: String, indent: usize },
    /// A blockquote holds fully parsed blocks of its own: `> ## 标题` and
    /// `> - 一项` stay a heading and a list item instead of collapsing into a
    /// paragraph that shows its `##` / `-` markers.
    Quote(Vec<Block>),
    Table { header: Vec<String>, rows: Vec<Vec<String>> },
    Rule,
}

/// How deep `> > >` nesting is expanded into real blocks. Past that the quote
/// body stays one paragraph: nesting that deep is machine-generated noise and
/// recursing on it is only stack risk.
const MAX_QUOTE_DEPTH: usize = 3;

/// Split markdown source into block-level pieces. Unrecognised lines collect
/// into a paragraph so plain text always renders.
fn parse_blocks(text: &str) -> Vec<Block> {
    // A lone `\r` line ending would squeeze the whole answer onto one line
    // (`lines` only splits on `\n`), so every heading fell into that paragraph
    // and its `##` showed verbatim. Normalise first; the parse is cached, so
    // this runs once per document.
    if text.contains('\r') {
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        return parse_blocks_at(&normalized, 0);
    }
    parse_blocks_at(text, 0)
}

fn parse_blocks_at(text: &str, depth: usize) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    let mut paragraph: Vec<&str> = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0usize;
    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim_end();
        let start = trimmed.trim_start();
        // Fenced code block.
        if let Some(rest) = start.strip_prefix("```") {
            flush_paragraph(&mut blocks, &mut paragraph);
            let lang = rest.trim().to_string();
            let mut code = String::new();
            i += 1;
            while i < lines.len() {
                if lines[i].trim_start().starts_with("```") {
                    break;
                }
                if !code.is_empty() {
                    code.push('\n');
                }
                code.push_str(lines[i]);
                i += 1;
            }
            blocks.push(Block::CodeBlock { lang, code });
            i += 1;
            continue;
        }
        if start.is_empty() {
            flush_paragraph(&mut blocks, &mut paragraph);
            i += 1;
            continue;
        }
        // Heading. CommonMark demands a space after the `#` run, but models
        // (Chinese ones especially) write `##标题`, `###**加粗**` or put a
        // full-width space there, and every strict miss shows the `#` run to
        // the reader. Any run of 1..=6 `#` at the start of a line is a heading
        // unless the next character is ASCII letter / digit — that is `#1`、
        // `#include`、`#tag` in running text, not a heading.
        let hashes = start.chars().take_while(|ch| *ch == '#').count();
        if (1..=6).contains(&hashes)
            && start[hashes..]
                .chars()
                .next()
                .is_none_or(|ch| !ch.is_ascii_alphanumeric())
        {
            flush_paragraph(&mut blocks, &mut paragraph);
            // `trim` also eats the full-width space `　` and tabs.
            let title = start[hashes..].trim();
            if !title.is_empty() {
                blocks.push(Block::Heading {
                    level: hashes,
                    text: title.to_string(),
                });
            }
            i += 1;
            continue;
        }
        // Horizontal rule.
        if matches!(start, "---" | "***" | "___") {
            flush_paragraph(&mut blocks, &mut paragraph);
            blocks.push(Block::Rule);
            i += 1;
            continue;
        }
        // Blockquote (consecutive `>` lines merge). The body is parsed as
        // markdown again, so headings / lists / code inside a quote keep their
        // shape instead of showing raw markers.
        if let Some(rest) = start.strip_prefix('>') {
            flush_paragraph(&mut blocks, &mut paragraph);
            let mut inner = rest.trim().to_string();
            i += 1;
            while i < lines.len() {
                if let Some(next) = lines[i].trim_start().strip_prefix('>') {
                    inner.push('\n');
                    inner.push_str(next.trim());
                    i += 1;
                } else {
                    break;
                }
            }
            let quoted = if depth >= MAX_QUOTE_DEPTH {
                vec![Block::Paragraph(inner)]
            } else {
                parse_blocks_at(&inner, depth + 1)
            };
            blocks.push(Block::Quote(quoted));
            continue;
        }
        // Pipe table: a row line plus a `| --- | :--: |` delimiter line, then
        // as many pipe rows as follow. Without this every `|` and dash line
        // lands in a paragraph verbatim.
        if is_table_row(start)
            && lines
                .get(i + 1)
                .is_some_and(|next| is_table_delimiter(next.trim()))
        {
            flush_paragraph(&mut blocks, &mut paragraph);
            let header = table_cells(start);
            i += 2;
            let mut rows: Vec<Vec<String>> = Vec::new();
            while i < lines.len() {
                let row = lines[i].trim();
                if row.is_empty() || !is_table_row(row) {
                    break;
                }
                rows.push(table_cells(row));
                i += 1;
            }
            blocks.push(Block::Table { header, rows });
            continue;
        }
        // List item.
        if let Some((marker, rest)) = split_list_marker(start) {
            flush_paragraph(&mut blocks, &mut paragraph);
            let indent = line.chars().take_while(|ch| *ch == ' ').count() / 2;
            blocks.push(Block::ListItem {
                marker,
                text: rest.to_string(),
                indent,
            });
            i += 1;
            continue;
        }
        paragraph.push(line);
        i += 1;
    }
    flush_paragraph(&mut blocks, &mut paragraph);
    blocks
}

fn flush_paragraph(blocks: &mut Vec<Block>, paragraph: &mut Vec<&str>) {
    if paragraph.is_empty() {
        return;
    }
    let text = paragraph.join("\n");
    paragraph.clear();
    blocks.push(Block::Paragraph(text));
}

fn split_list_marker(line: &str) -> Option<(String, &str)> {
    for prefix in ["- ", "* ", "+ "] {
        if let Some(rest) = line.strip_prefix(prefix) {
            return Some(("•".to_string(), rest));
        }
    }
    let digits: String = line.chars().take_while(|ch| ch.is_ascii_digit()).collect();
    if !digits.is_empty() {
        let rest = &line[digits.len()..];
        if let Some(rest) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            return Some((format!("{digits}."), rest));
        }
    }
    None
}

/// A table row is a line with at least one pipe in it.
fn is_table_row(line: &str) -> bool {
    line.contains('|')
}

/// `| --- | :--: |` / `---|---`: only dashes, colons, pipes and spaces, with
/// at least one dash.
fn is_table_delimiter(line: &str) -> bool {
    let mut dashes = 0usize;
    for ch in line.chars() {
        match ch {
            '-' => dashes += 1,
            ':' | '|' | ' ' | '\t' => {}
            _ => return false,
        }
    }
    dashes > 0 && is_table_row(line)
}

/// Split one pipe row into trimmed cells. The outer pipes are optional, and
/// `\|` inside a cell is an escaped literal pipe.
fn table_cells(line: &str) -> Vec<String> {
    let trimmed = line.trim();
    let body = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let body = body.strip_suffix('|').unwrap_or(body);
    let mut cells: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut chars = body.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' if chars.peek() == Some(&'|') => {
                current.push('|');
                chars.next();
            }
            '|' => {
                cells.push(current.trim().to_string());
                current.clear();
            }
            _ => current.push(ch),
        }
    }
    cells.push(current.trim().to_string());
    cells
}

// -------------------------------------------------------------------------
// Inline formatting
// -------------------------------------------------------------------------

fn plain_style() -> HighlightStyle {
    HighlightStyle::default()
}

fn has_style(style: &HighlightStyle) -> bool {
    style.color.is_some()
        || style.font_weight.is_some()
        || style.font_style.is_some()
        || style.background_color.is_some()
        || style.strikethrough.is_some()
        || style.underline.is_some()
}

fn push_run(
    out: &mut String,
    marks: &mut Vec<(Range<usize>, HighlightStyle)>,
    text: &str,
    style: &HighlightStyle,
) {
    if text.is_empty() {
        return;
    }
    let start = out.len();
    out.push_str(text);
    let end = out.len();
    if has_style(style) {
        marks.push((start..end, style.clone()));
    }
}

fn find_next_special(rest: &str) -> usize {
    rest.char_indices()
        .find(|(_, ch)| matches!(ch, '`' | '*' | '~' | '[' | '_'))
        .map(|(index, _)| index)
        .unwrap_or(rest.len())
}

/// Strip inline markers from `src`, appending the visible text to `out` and
/// recording the styled ranges (non-overlapping, in order).
fn scan_inline(
    src: &str,
    out: &mut String,
    marks: &mut Vec<(Range<usize>, HighlightStyle)>,
    style: &HighlightStyle,
) {
    let mut i = 0usize;
    while i < src.len() {
        let rest = &src[i..];
        let Some(ch) = rest.chars().next() else {
            break;
        };
        // Inline code. Neutral ink on a soft chip: markdown does not declare a
        // colour here, so no accent is invented (only links get the brand blue).
        if ch == '`' {
            if let Some(rel) = rest[1..].find('`') {
                let inner = &rest[1..1 + rel];
                let mut code_style = style.clone();
                code_style.background_color = Some(c(theme::LINE_SOFT));
                code_style.color = Some(c(theme::INK));
                push_run(out, marks, inner, &code_style);
                i += 1 + rel + 1;
                continue;
            }
        }
        // Bold.
        if rest.starts_with("**") || rest.starts_with("__") {
            let marker = &rest[..2];
            if let Some(rel) = rest[2..].find(marker) {
                let inner = &rest[2..2 + rel];
                let mut bold = style.clone();
                bold.font_weight = Some(ui::ui_semibold());
                scan_inline(inner, out, marks, &bold);
                i += 2 + rel + 2;
                continue;
            }
        }
        // Strikethrough.
        if rest.starts_with("~~") {
            if let Some(rel) = rest[2..].find("~~") {
                let inner = &rest[2..2 + rel];
                let mut strike = style.clone();
                strike.strikethrough = Some(StrikethroughStyle {
                    thickness: px(1.),
                    color: Some(c(theme::INK_4)),
                });
                scan_inline(inner, out, marks, &strike);
                i += 2 + rel + 2;
                continue;
            }
        }
        // Italic (`*text*` or `_text_` at a word boundary).
        if ch == '*' || (ch == '_' && is_word_boundary(src, i)) {
            if let Some(rel) = rest[1..].find(ch) {
                let inner = &rest[1..1 + rel];
                if !inner.is_empty() && !inner.starts_with(' ') && !inner.ends_with(' ') {
                    let mut italic = style.clone();
                    italic.font_style = Some(FontStyle::Italic);
                    scan_inline(inner, out, marks, &italic);
                    i += 1 + rel + 1;
                    continue;
                }
            }
        }
        // Link `[text](url)` → styled text, url dropped.
        if ch == '[' {
            if let Some(close) = rest.find("](") {
                if let Some(paren) = rest[close + 2..].find(')') {
                    let text = &rest[1..close];
                    let mut link = style.clone();
                    link.color = Some(c(theme::BRAND_600));
                    link.underline = Some(UnderlineStyle {
                        thickness: px(1.),
                        color: Some(c(theme::BRAND_600)),
                        wavy: false,
                    });
                    scan_inline(text, out, marks, &link);
                    i += close + 2 + paren + 1;
                    continue;
                }
            }
        }
        // Plain run up to the next marker.
        let end = ch.len_utf8() + find_next_special(&rest[ch.len_utf8()..]);
        push_run(out, marks, &rest[..end], style);
        i += end;
    }
}

fn is_word_boundary(src: &str, index: usize) -> bool {
    src[..index]
        .chars()
        .next_back()
        .is_none_or(|prev| prev.is_whitespace())
}

/// Render inline markdown into `(clean_text, highlights)`.
pub fn inline_markdown(text: &str) -> (String, Vec<(Range<usize>, HighlightStyle)>) {
    let mut out = String::new();
    let mut marks = Vec::new();
    scan_inline(text, &mut out, &mut marks, &plain_style());
    (out, marks)
}

// -------------------------------------------------------------------------
// Inline parse cache
// -------------------------------------------------------------------------

/// The chat transcript is rebuilt on every frame (a keystroke, a scroll tick,
/// a streaming frame), so scanning every paragraph of every message for
/// markdown markers each time was a large share of the frame cost once a few
/// tool rounds had accumulated. Parsed inline runs are cached by source text
/// and reused until the text changes. The cache is bounded and simply drops
/// everything when full: a streaming paragraph adds one entry per frame, so it
/// is cleared every few hundred frames and refilled on demand.
///
/// Bounded by **bytes** as well as by entry count: a single entry can be tens
/// of kilobytes (a long code block's highlight runs, a whole reply's block
/// list), and a session that opened many conversations and long tool previews
/// filled the entry-count bound with tens of megabytes of cached parse trees —
/// all of it a second copy of text the conversation store already holds.
struct ParseCache<V> {
    map: HashMap<(u64, usize), Arc<V>>,
    limit: usize,
    /// Approximate heap footprint of the entries currently held.
    bytes: usize,
    max_bytes: usize,
}

impl<V> ParseCache<V> {
    fn new(limit: usize, max_bytes: usize) -> Self {
        Self {
            map: HashMap::new(),
            limit,
            bytes: 0,
            max_bytes,
        }
    }

    fn get(&self, key: &(u64, usize)) -> Option<Arc<V>> {
        self.map.get(key).cloned()
    }

    /// `bytes` is the entry's approximate heap footprint; the entry is dropped
    /// (and the whole map cleared) once either bound would be exceeded.
    fn insert(&mut self, key: (u64, usize), value: Arc<V>, bytes: usize) {
        if self.map.contains_key(&key) {
            return;
        }
        if self.map.len() >= self.limit || self.bytes.saturating_add(bytes) > self.max_bytes {
            self.map.clear();
            self.bytes = 0;
        }
        self.bytes = self.bytes.saturating_add(bytes);
        self.map.insert(key, value);
    }

    fn clear(&mut self) {
        self.map.clear();
        self.bytes = 0;
    }
}

type InlineRuns = (SharedString, Vec<(Range<usize>, HighlightStyle)>);

/// Entry-count / byte budget of the two parse caches. The byte budgets are the
/// ones that matter: 1MB of highlight runs and 2MB of block lists is far more
/// than one screen of transcript ever needs.
const INLINE_CACHE_ENTRIES: usize = 2048;
const INLINE_CACHE_BYTES: usize = 1024 * 1024;
const BLOCK_CACHE_ENTRIES: usize = 1024;
const BLOCK_CACHE_BYTES: usize = 2 * 1024 * 1024;
/// Per-entry bookkeeping overhead (map slot, Arc header, Vec header).
const ENTRY_OVERHEAD: usize = 64;

thread_local! {
    /// Source text hash -> `(clean text, highlight runs)` of one paragraph.
    static INLINE_CACHE: RefCell<ParseCache<InlineRuns>> =
        RefCell::new(ParseCache::new(INLINE_CACHE_ENTRIES, INLINE_CACHE_BYTES));
    /// Source text hash -> block list of one markdown document. Parsing the
    /// blocks of a reply on every frame (a message list re-renders on every
    /// keystroke, scroll tick and streaming frame) was pure repeated work: the
    /// text only changes when the model streams more of it.
    static BLOCK_CACHE: RefCell<ParseCache<Vec<Block>>> =
        RefCell::new(ParseCache::new(BLOCK_CACHE_ENTRIES, BLOCK_CACHE_BYTES));
}

/// Drop every cached parse tree. Called when the visible transcript changes
/// wholesale (switching conversations), where the old entries are pure waste
/// and the next frame re-parses only what it shows, and when the palette in
/// effect changes ([`cache_key`] already keys them by palette, so this only
/// releases the entries that can no longer be hit).
pub fn clear_caches() {
    INLINE_CACHE.with(|cache| cache.borrow_mut().clear());
    BLOCK_CACHE.with(|cache| cache.borrow_mut().clear());
}

/// Approximate footprint of a paragraph's cached inline runs.
fn inline_entry_bytes(clean: &str, marks: &[(Range<usize>, HighlightStyle)]) -> usize {
    ENTRY_OVERHEAD + clean.len() + marks.len() * std::mem::size_of::<(Range<usize>, HighlightStyle)>()
}

/// Approximate footprint of one document's cached block list.
fn blocks_entry_bytes(blocks: &[Block]) -> usize {
    let text: usize = blocks
        .iter()
        .map(|block| match block {
            Block::Paragraph(text) => text.len(),
            Block::Heading { text, .. } => text.len(),
            Block::ListItem { marker, text, .. } => marker.len() + text.len(),
            Block::CodeBlock { lang, code } => lang.len() + code.len(),
            Block::Quote(inner) => blocks_entry_bytes(inner),
            Block::Table { header, rows } => {
                header.iter().map(String::len).sum::<usize>()
                    + rows
                        .iter()
                        .flat_map(|row| row.iter())
                        .map(String::len)
                        .sum::<usize>()
            }
            Block::Rule => 0,
        })
        .sum();
    ENTRY_OVERHEAD + blocks.len() * std::mem::size_of::<Block>() + text
}

/// `(hash, length)` of a source text under the palette in effect: the length
/// is part of the key so a hash collision cannot make two different texts
/// share an entry, and the palette is mixed in because parsed inline runs
/// carry colours resolved against it (inline code chip, link, strikethrough).
/// Without it a theme switch kept serving runs painted in the previous
/// palette until something else dropped the cache — switching conversations.
fn cache_key(text: &str) -> (u64, usize) {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    theme::theme().hash(&mut hasher);
    (hasher.finish(), text.len())
}

fn inline_cached(text: &str) -> Arc<InlineRuns> {
    let key = cache_key(text);
    if let Some(hit) = INLINE_CACHE.with(|cache| cache.borrow().get(&key)) {
        return hit;
    }
    let (clean, marks) = inline_markdown(text);
    let bytes = inline_entry_bytes(&clean, &marks);
    let parsed = Arc::new((SharedString::from(clean), marks));
    INLINE_CACHE.with(|cache| cache.borrow_mut().insert(key, parsed.clone(), bytes));
    parsed
}

/// Block-level parse of a markdown document, memoised on the source text.
fn blocks_cached(text: &str) -> Arc<Vec<Block>> {
    let key = cache_key(text);
    if let Some(hit) = BLOCK_CACHE.with(|cache| cache.borrow().get(&key)) {
        return hit;
    }
    let parsed = Arc::new(parse_blocks(text));
    let bytes = blocks_entry_bytes(&parsed);
    BLOCK_CACHE.with(|cache| cache.borrow_mut().insert(key, parsed.clone(), bytes));
    parsed
}

// -------------------------------------------------------------------------
// Rendering
// -------------------------------------------------------------------------

/// 对话正文里一档字号按当前「对话字号」缩放后的值（见 [`ui::chat_text_size`]）：
/// 段落、标题、列表、代码块与表格一起按比例变，层级关系保持不变。
fn scaled(size: f32) -> f32 {
    ui::chat_text_size(size)
}

fn styled_text(id: SharedString, text: &str) -> SelectableText {

    let parsed = inline_cached(text);
    let text = SelectableText::new(id, parsed.0.clone());
    if parsed.1.is_empty() {
        text
    } else {
        text.highlights(parsed.1.clone())
    }
}

fn paragraph(id: SharedString, text: &str, size: f32, color: u32) -> AnyElement {
    div()
        .w_full()
        .min_w_0()
        .text_size(px(size))
        .line_height(relative(1.5))
        .text_color(c(color))
        .child(styled_text(id, text))
        .into_any_element()
}

/// Render markdown source as a vertical stack of blocks. `id` must be unique
/// within the element tree (per message / per streaming round).
pub fn render_markdown(id: impl Into<SharedString>, text: &str) -> AnyElement {
    let base: SharedString = id.into();
    let prefix = base.to_string();
    let blocks = blocks_cached(text);
    v_flex()
        .w_full()
        .min_w_0()
        .gap(px(5.))
        .children(block_children(&prefix, &blocks, false))
        .into_any_element()
}

/// One column's worth of rendered blocks. `muted` is set inside a blockquote,
/// where body text drops to the tertiary ink so the quote reads as an aside.
fn block_children(prefix: &str, blocks: &[Block], muted: bool) -> Vec<AnyElement> {
    let body_ink = if muted { theme::INK_3 } else { theme::INK_2 };
    let mut out: Vec<AnyElement> = Vec::with_capacity(blocks.len());
    for (index, block) in blocks.iter().enumerate() {
        let id = SharedString::from(format!("{prefix}-md-{index}"));
        match block {
            Block::Paragraph(text) => {
                out.push(paragraph(id, text, scaled(12.), body_ink));
            }
            Block::Heading { level, text } => {
                // Size and weight carry the hierarchy; only the two top levels
                // get a hairline so a long answer reads as sections.
                let (size, rule) = match *level {
                    1 => (scaled(16.), true),
                    2 => (scaled(14.5), true),
                    3 => (scaled(13.2), false),
                    _ => (scaled(12.5), false),
                };
                let mut heading = div()
                    .w_full()
                    .min_w_0()
                    .text_size(px(size))
                    .line_height(relative(1.35))
                    .font_weight(ui::ui_semibold())
                    .text_color(c(if muted { theme::INK_2 } else { theme::INK }))
                    .child(styled_text(id, text));
                if rule {
                    heading = heading
                        .pb(px(4.))
                        .border_b_1()
                        .border_color(c(theme::LINE_SOFT));
                }
                out.push(heading.into_any_element());
            }
            Block::CodeBlock { lang, code } => {
                let mut card = v_flex()
                    .w_full()
                    .min_w_0()
                    .rounded(px(7.))
                    .bg(c(theme::SURFACE_SOFT))
                    .border_1()
                    .border_color(c(theme::LINE_SOFT))
                    .overflow_hidden();
                if !lang.is_empty() {
                    card = card.child(
                        div()
                            .w_full()
                            .px(px(9.))
                            .pt(px(5.))
                            .text_size(px(scaled(9.5)))
                            .line_height(relative(1.2))
                            .text_color(c(theme::INK_4))
                            .child(lang.clone()),
                    );
                }
                card = card.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .px(px(9.))
                        .py(px(7.))
                        .font_family(theme::mono_font())
                        .text_size(px(scaled(11.)))
                        .line_height(relative(1.45))
                        .text_color(c(theme::INK_2))
                        .child(SelectableText::new(id, SharedString::from(code.clone()))),
                );
                out.push(card.into_any_element());
            }
            Block::ListItem {
                marker,
                text,
                indent,
            } => {
                out.push(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .items_start()
                        .gap(px(6.))
                        .pl(px(*indent as f32 * 10.))
                        .child(
                            div()
                                .flex_shrink_0()
                                .min_w(px(14.))
                                .text_size(px(scaled(12.)))
                                .line_height(relative(1.5))
                                .text_color(c(theme::INK_3))
                                .child(marker.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(paragraph(
                                    SharedString::from(format!("{id}-li")),
                                    text,
                                    scaled(12.),
                                    body_ink,
                                )),
                        )
                        .into_any_element(),
                );
            }
            Block::Quote(inner) => {
                let inner_prefix = format!("{id}-q");
                out.push(
                    div()
                        .w_full()
                        .min_w_0()
                        .pl(px(8.))
                        .border_l_2()
                        .border_color(c(theme::LINE))
                        .child(
                            v_flex()
                                .w_full()
                                .min_w_0()
                                .gap(px(4.))
                                .children(block_children(&inner_prefix, inner, true)),
                        )
                        .into_any_element(),
                );
            }
            Block::Table { header, rows } => {
                let cols = rows
                    .iter()
                    .map(Vec::len)
                    .chain(std::iter::once(header.len()))
                    .max()
                    .unwrap_or(0);
                if cols == 0 {
                    continue;
                }
                let mut table = v_flex()
                    .w_full()
                    .min_w_0()
                    .rounded(px(7.))
                    .border_1()
                    .border_color(c(theme::LINE_SOFT))
                    .overflow_hidden();
                table = table.child(table_row(
                    format!("{id}-h"),
                    header,
                    cols,
                    true,
                ));
                for (row_index, row) in rows.iter().enumerate() {
                    table = table.child(table_row(
                        format!("{id}-r{row_index}"),
                        row,
                        cols,
                        false,
                    ));
                }
                out.push(table.into_any_element());
            }
            Block::Rule => {
                out.push(
                    div()
                        .w_full()
                        .h(px(1.))
                        .bg(c(theme::LINE_SOFT))
                        .into_any_element(),
                );
            }
        }
    }
    out
}

/// One row of a pipe table: equal-width cells separated by hairlines. The
/// header row is semibold with a rule underneath; body rows keep the normal
/// body ink. Missing cells are padded so every row lines up.
fn table_row(prefix: String, cells: &[String], cols: usize, header: bool) -> AnyElement {
    let mut row = h_flex()
        .w_full()
        .min_w_0()
        .items_start()
        .text_size(px(scaled(if header { 11.5 } else { 12. })))
        .line_height(relative(1.45))
        .text_color(c(if header { theme::INK } else { theme::INK_2 }))
        .when(header, |s| {
            s.font_weight(ui::ui_semibold())
                .border_b_1()
                .border_color(c(theme::LINE_SOFT))
        });
    for col in 0..cols {
        let cell = cells.get(col).map(String::as_str).unwrap_or("");
        row = row.child(
            div()
                .flex_1()
                .min_w_0()
                .px(px(8.))
                .py(px(5.))
                .when(col > 0, |s| {
                    s.border_l_1().border_color(c(theme::LINE_SOFT))
                })
                .child(styled_text(
                    SharedString::from(format!("{prefix}-c{col}")),
                    cell,
                )),
        );
    }
    row.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{inline_markdown, parse_blocks, Block};
    use crate::ui::theme;
    use crate::ui::c;

    #[test]
    fn parses_blocks_and_inline_markup() {
        let (clean, marks) = inline_markdown("**bold** and `code` and *it* and ~~gone~~");
        assert_eq!(clean, "bold and code and it and gone");
        assert_eq!(marks.len(), 4);
        assert_eq!(&clean[marks[0].0.clone()], "bold");
        assert!(marks[0].1.font_weight.is_some());
        assert_eq!(&clean[marks[1].0.clone()], "code");
        assert!(marks[1].1.background_color.is_some());
        assert_eq!(&clean[marks[2].0.clone()], "it");
        assert!(marks[2].1.font_style.is_some());
        assert_eq!(&clean[marks[3].0.clone()], "gone");
        assert!(marks[3].1.strikethrough.is_some());
    }

    #[test]
    fn link_text_keeps_label_and_drops_url() {
        let (clean, marks) = inline_markdown("see [docs](https://example.com/x) now");
        assert_eq!(clean, "see docs now");
        assert_eq!(marks.len(), 1);
        assert_eq!(&clean[marks[0].0.clone()], "docs");
    }

    #[test]
    fn only_links_use_the_brand_accent_colour() {
        let (clean, marks) =
            inline_markdown("call `foo` and **bold** then [docs](https://example.com)");
        assert_eq!(clean, "call foo and bold then docs");
        let brand = Some(c(theme::BRAND_600));
        // Inline code keeps its chip background but stays neutral ink.
        let code = marks
            .iter()
            .find(|(range, _)| &clean[range.clone()] == "foo")
            .expect("inline code mark");
        assert!(code.1.background_color.is_some());
        assert_ne!(code.1.color, brand);
        // Bold only changes weight, never colour.
        let bold = marks
            .iter()
            .find(|(range, _)| &clean[range.clone()] == "bold")
            .expect("bold mark");
        assert!(bold.1.font_weight.is_some());
        assert_eq!(bold.1.color, None);
        // The link is the single accented run.
        let accented: Vec<_> = marks.iter().filter(|(_, style)| style.color == brand).collect();
        assert_eq!(accented.len(), 1);
        assert_eq!(&clean[accented[0].0.clone()], "docs");
    }

    #[test]
    fn underscores_inside_words_are_not_italic() {
        let (clean, marks) = inline_markdown("snake_case_name");
        assert_eq!(clean, "snake_case_name");
        assert!(marks.is_empty());
    }

    #[test]
    fn splits_headings_lists_code_and_quotes() {
        let source = "# Title\n\n- one\n- two\n\n```rust\nfn main() {}\n```\n\n> quoted\n\n---";
        let blocks = parse_blocks(source);
        assert!(matches!(blocks[0], Block::Heading { level: 1, .. }));
        assert!(matches!(blocks[1], Block::ListItem { .. }));
        assert!(matches!(blocks[2], Block::ListItem { .. }));
        match &blocks[3] {
            Block::CodeBlock { lang, code } => {
                assert_eq!(lang, "rust");
                assert_eq!(code, "fn main() {}");
            }
            other => panic!("expected code block, got {other:?}"),
        }
        assert!(matches!(blocks[4], Block::Quote(_)));
        assert!(matches!(blocks[5], Block::Rule));
    }

    #[test]
    fn plain_text_stays_a_paragraph() {
        let blocks = parse_blocks("hello\nworld");
        assert_eq!(blocks, vec![Block::Paragraph("hello\nworld".to_string())]);
    }

    #[test]
    fn headings_do_not_need_a_space_after_the_hashes() {
        // 模型常见写法：`##标题`、全角空格、紧跟加粗。这些以前落回段落，
        // `##` 就原样显示给读者了。
        let blocks = parse_blocks("##一、背景\n###　二、方案\n#**三、结论**\n## 4. 细节");
        assert_eq!(
            blocks,
            vec![
                Block::Heading {
                    level: 2,
                    text: "一、背景".to_string()
                },
                Block::Heading {
                    level: 3,
                    text: "二、方案".to_string()
                },
                Block::Heading {
                    level: 1,
                    text: "**三、结论**".to_string()
                },
                Block::Heading {
                    level: 2,
                    text: "4. 细节".to_string()
                },
            ]
        );
    }

    #[test]
    fn hash_followed_by_ascii_text_is_not_a_heading() {
        // `#1 问题` / `#tag` / `#include` 是正文，不能被当成标题吃掉。
        let blocks = parse_blocks("#1 问题\n#tag\n#include <stdio.h>");
        assert!(
            blocks
                .iter()
                .all(|block| matches!(block, Block::Paragraph(_))),
            "got {blocks:?}"
        );
        // 七个 `#` 也不是标题。
        let too_deep = parse_blocks("####### 七个");
        assert!(matches!(&too_deep[0], Block::Paragraph(text) if text.starts_with("#######")));
    }

    #[test]
    fn a_quote_keeps_its_inner_blocks() {
        let blocks = parse_blocks("> ## 小标题\n> - 一\n> - 二");
        match &blocks[0] {
            Block::Quote(inner) => {
                assert!(matches!(&inner[0], Block::Heading { level: 2, .. }));
                assert!(matches!(&inner[1], Block::ListItem { .. }));
                assert!(matches!(&inner[2], Block::ListItem { .. }));
            }
            other => panic!("expected a quote, got {other:?}"),
        }
        // 深层引用不会无限递归：超过上限后退回一段文字。
        let deep = "> > > > > 很深的引用";
        let nested = parse_blocks(deep);
        assert!(matches!(&nested[0], Block::Quote(_)));
    }

    #[test]
    fn pipe_tables_become_rows() {
        let blocks = parse_blocks("| 名称 | 状态 |\n| --- | :--: |\n| 预览 | 完成 |\n| 导出 | 待办 |");
        assert_eq!(
            blocks,
            vec![Block::Table {
                header: vec!["名称".to_string(), "状态".to_string()],
                rows: vec![
                    vec!["预览".to_string(), "完成".to_string()],
                    vec!["导出".to_string(), "待办".to_string()],
                ],
            }]
        );
        // 竖线在正文里（没有分隔行）时仍是段落。
        let prose = parse_blocks("用 A | B 表示二选一");
        assert!(matches!(&prose[0], Block::Paragraph(text) if text.contains("A | B")));
    }

    #[test]
    fn carriage_return_line_endings_still_split_blocks() {
        let blocks = parse_blocks("## 标题\r\n\r\n正文\r\n- 一");
        assert!(matches!(&blocks[0], Block::Heading { level: 2, text } if text == "标题"));
        assert!(matches!(&blocks[1], Block::Paragraph(text) if text == "正文"));
        assert!(matches!(&blocks[2], Block::ListItem { .. }));
    }

    #[test]
    fn table_cells_trim_and_unescape_pipes() {
        use super::table_cells;
        assert_eq!(
            table_cells("| a | b \\| c |"),
            vec!["a".to_string(), "b | c".to_string()]
        );
        assert_eq!(table_cells("a | b"), vec!["a".to_string(), "b".to_string()]);
    }

    #[test]
    fn inline_cache_reuses_entries_for_unchanged_text() {
        use super::inline_cached;
        use std::sync::Arc;

        let runs = inline_cached("**粗体** 与 `code`");
        let again = inline_cached("**粗体** 与 `code`");
        // The transcript re-renders every frame: an unchanged paragraph must
        // not be scanned again.
        assert!(Arc::ptr_eq(&runs, &again));
        assert_eq!(runs.0, "粗体 与 code");
        assert_eq!(runs.1.len(), 2);
        // A streaming paragraph changes every tick and gets its own entry.
        let grown = inline_cached("**粗体** 与 `code` 以及更多");
        assert!(!Arc::ptr_eq(&runs, &grown));
    }

    #[test]
    fn parse_caches_drop_entries_once_over_their_byte_budget() {
        use super::{blocks_cached, inline_cached, INLINE_CACHE_BYTES};
        use std::sync::Arc;

        // A paragraph far over the inline cache's byte budget: inserting it
        // clears the cache instead of holding every long paragraph seen in the
        // session (the parse trees are a second copy of text the store owns).
        let first = inline_cached("短段落 first");
        assert!(Arc::ptr_eq(&first, &inline_cached("短段落 first")));
        let huge = "长".repeat(INLINE_CACHE_BYTES + 1);
        let big = inline_cached(&huge);
        let again = inline_cached("短段落 first");
        assert!(!Arc::ptr_eq(&first, &again), "cleared by the byte budget");
        assert_eq!(big.0.len(), huge.len());

        // Same for the block-level cache: a document larger than the budget
        // clears what was cached before it.
        let doc = blocks_cached("之前的小文档");
        assert!(Arc::ptr_eq(&doc, &blocks_cached("之前的小文档")));
        let huge_doc = format!("# 标题\n\n{}", "文".repeat(super::BLOCK_CACHE_BYTES + 1));
        let _big_doc = blocks_cached(&huge_doc);
        let doc_again = blocks_cached("之前的小文档");
        assert!(
            !Arc::ptr_eq(&doc, &doc_again),
            "cleared by the byte budget"
        );
    }

    #[test]
    fn clearing_the_caches_forgets_parsed_documents() {
        use super::{blocks_cached, clear_caches, inline_cached};
        use std::sync::Arc;

        let runs = inline_cached("**切换对话** 前的段落");
        let blocks = blocks_cached("切换对话前的正文");
        clear_caches();
        // Switching conversations throws the old parse trees away instead of
        // carrying them for the rest of the session.
        assert!(!Arc::ptr_eq(
            &runs,
            &inline_cached("**切换对话** 前的段落")
        ));
        assert!(!Arc::ptr_eq(
            &blocks,
            &blocks_cached("切换对话前的正文")
        ));
    }

    #[test]
    fn cached_inline_runs_follow_the_palette() {
        use super::inline_cached;
        use crate::core::prefs::ThemeMode;
        use std::sync::Arc;

        // Inline runs bake the palette's colours (inline code chip, link,
        // strikethrough), so a theme switch must not keep serving runs parsed
        // under the previous palette — that used to stick until the transcript
        // changed wholesale (switching conversations).
        let previous = theme::choice();
        theme::set_theme(ThemeMode::Light);
        let light = inline_cached("看 [文档](https://example.com)");
        theme::set_theme(ThemeMode::DeepBlue);
        let deep_blue = inline_cached("看 [文档](https://example.com)");
        theme::set_theme(previous);

        assert_eq!(light.0, deep_blue.0);
        assert_ne!(light.1[0].1.color, deep_blue.1[0].1.color);
        // 切回浅色命中的还是原来那条，不必重新解析。
        theme::set_theme(ThemeMode::Light);
        assert!(Arc::ptr_eq(
            &light,
            &inline_cached("看 [文档](https://example.com)")
        ));
        theme::set_theme(previous);
    }
}
