//! Lightweight markdown renderer for assistant output.
//!
//! The chat transcript used to show the model answer as raw plain text, so
//! headings, bold, lists and fenced code blocks all came out as literal
//! `**` / ```` ``` ```` noise. This module parses a small, safe subset of
//! markdown (headings, paragraphs, lists, blockquotes, fenced code blocks,
//! horizontal rules and inline bold / italic / code / strike / links) and
//! renders it with the same native GPUI primitives the rest of the UI uses.
//! Inline markers are stripped and their ranges styled, so the text reads
//! cleanly while staying selectable.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use gpui_kit::base::SelectableText;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::theme;
use crate::ui::{self, c};

#[derive(Debug, PartialEq, Eq, Clone)]
enum Block {
    Paragraph(String),
    Heading { level: usize, text: String },
    CodeBlock { lang: String, code: String },
    ListItem { marker: String, text: String, indent: usize },
    Quote(String),
    Rule,
}

/// Split markdown source into block-level pieces. Unrecognised lines collect
/// into a paragraph so plain text always renders.
fn parse_blocks(text: &str) -> Vec<Block> {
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
        // Heading.
        let hashes = start.chars().take_while(|ch| *ch == '#').count();
        if (1..=6).contains(&hashes)
            && start.chars().nth(hashes).is_some_and(|ch| ch == ' ')
        {
            flush_paragraph(&mut blocks, &mut paragraph);
            blocks.push(Block::Heading {
                level: hashes,
                text: start[hashes..].trim().to_string(),
            });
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
        // Blockquote (consecutive `>` lines merge).
        if let Some(rest) = start.strip_prefix('>') {
            flush_paragraph(&mut blocks, &mut paragraph);
            let mut quote = rest.trim().to_string();
            i += 1;
            while i < lines.len() {
                if let Some(next) = lines[i].trim_start().strip_prefix('>') {
                    quote.push('\n');
                    quote.push_str(next.trim());
                    i += 1;
                } else {
                    break;
                }
            }
            blocks.push(Block::Quote(quote));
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
struct ParseCache<V> {
    map: HashMap<(u64, usize), Arc<V>>,
    limit: usize,
}

impl<V> ParseCache<V> {
    fn new(limit: usize) -> Self {
        Self {
            map: HashMap::new(),
            limit,
        }
    }

    fn get(&self, key: &(u64, usize)) -> Option<Arc<V>> {
        self.map.get(key).cloned()
    }

    fn insert(&mut self, key: (u64, usize), value: Arc<V>) {
        if self.map.contains_key(&key) {
            return;
        }
        if self.map.len() >= self.limit {
            self.map.clear();
        }
        self.map.insert(key, value);
    }
}

type InlineRuns = (SharedString, Vec<(Range<usize>, HighlightStyle)>);

thread_local! {
    /// Source text hash -> `(clean text, highlight runs)` of one paragraph.
    static INLINE_CACHE: RefCell<ParseCache<InlineRuns>> =
        RefCell::new(ParseCache::new(2048));
    /// Source text hash -> block list of one markdown document. Parsing the
    /// blocks of a reply on every frame (a message list re-renders on every
    /// keystroke, scroll tick and streaming frame) was pure repeated work: the
    /// text only changes when the model streams more of it.
    static BLOCK_CACHE: RefCell<ParseCache<Vec<Block>>> =
        RefCell::new(ParseCache::new(1024));
}

/// `(hash, length)` of a source text: the length is part of the key so a hash
/// collision cannot make two different texts share an entry.
fn cache_key(text: &str) -> (u64, usize) {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    (hasher.finish(), text.len())
}

fn inline_cached(text: &str) -> Arc<InlineRuns> {
    let key = cache_key(text);
    if let Some(hit) = INLINE_CACHE.with(|cache| cache.borrow().get(&key)) {
        return hit;
    }
    let (clean, marks) = inline_markdown(text);
    let parsed = Arc::new((SharedString::from(clean), marks));
    INLINE_CACHE.with(|cache| cache.borrow_mut().insert(key, parsed.clone()));
    parsed
}

/// Block-level parse of a markdown document, memoised on the source text.
fn blocks_cached(text: &str) -> Arc<Vec<Block>> {
    let key = cache_key(text);
    if let Some(hit) = BLOCK_CACHE.with(|cache| cache.borrow().get(&key)) {
        return hit;
    }
    let parsed = Arc::new(parse_blocks(text));
    BLOCK_CACHE.with(|cache| cache.borrow_mut().insert(key, parsed.clone()));
    parsed
}

// -------------------------------------------------------------------------
// Rendering
// -------------------------------------------------------------------------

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
    let blocks = blocks_cached(text);
    let mut col = v_flex().w_full().min_w_0().gap(px(5.));
    for (index, block) in blocks.iter().enumerate() {
        let id = SharedString::from(format!("{base}-md-{index}"));
        match block {
            Block::Paragraph(text) => {
                col = col.child(paragraph(id, text, 12., theme::INK_2));
            }
            Block::Heading { level, text } => {
                // Size and weight carry the hierarchy; only the two top levels
                // get a hairline so a long answer reads as sections.
                let (size, rule) = match *level {
                    1 => (16., true),
                    2 => (14.5, true),
                    3 => (13.2, false),
                    _ => (12.5, false),
                };
                let mut heading = div()
                    .w_full()
                    .min_w_0()
                    .text_size(px(size))
                    .line_height(relative(1.35))
                    .font_weight(ui::ui_semibold())
                    .text_color(c(theme::INK))
                    .child(styled_text(id, text));
                if rule {
                    heading = heading
                        .pb(px(4.))
                        .border_b_1()
                        .border_color(c(theme::LINE_SOFT));
                }
                col = col.child(heading);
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
                            .text_size(px(9.5))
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
                        .text_size(px(11.))
                        .line_height(relative(1.45))
                        .text_color(c(theme::INK_2))
                        .child(SelectableText::new(id, SharedString::from(code.clone()))),
                );
                col = col.child(card);
            }
            Block::ListItem {
                marker,
                text,
                indent,
            } => {
                col = col.child(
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
                                .text_size(px(12.))
                                .line_height(relative(1.5))
                                .text_color(c(theme::INK_3))
                                .child(marker.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(paragraph(id, text, 12., theme::INK_2)),
                        ),
                );
            }
            Block::Quote(text) => {
                col = col.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .pl(px(8.))
                        .border_l_2()
                        .border_color(c(theme::LINE))
                        .child(paragraph(id, text, 12., theme::INK_3)),
                );
            }
            Block::Rule => {
                col = col.child(div().w_full().h(px(1.)).bg(c(theme::LINE_SOFT)));
            }
        }
    }
    col.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{inline_markdown, parse_blocks, Block};
    use crate::theme;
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
}
