//! 消息内「产物引用」的识别（纯函数，无 IO）。
//!
//! 助手消息正文里提到的产物（设计稿预览页 `.html`、设计稿 `.md`、其它落在项目
//! 产物目录里的文件）要变成可点的 chip（见 `views/artifact_links.rs`）。识别只认
//! `App::browser_artifacts` 里**真实存在**的条目，所以正文里随手写的 `xxx.html`、
//! `Cargo.toml` 这类普通文件名不会被误做成链接。
//!
//! 渲染路径每帧都会走到这里，所以这里不读目录、不 `stat`：先给产物清单建两张小表
//! （相对路径 / basename），再线性扫一遍正文的「路径 token」查表，成本只和正文长度
//! 有关。

use std::collections::HashMap;

/// 一条消息里最多列几个产物 chip；超出的按「+N」计数，不逐个渲染。
pub(crate) const MAX_LINKS: usize = 8;

/// `App::artifact_link_memo` 的条目上限：超限整表清空（见 `app/preview.rs`）。
pub(crate) const MEMO_CAP: usize = 256;

/// 正文里出现过的产物条目（`browser_artifacts` 里的相对路径，按正文出现顺序，
/// 同一条目只留一次）。
pub(crate) fn artifact_links(text: &str, artifacts: &[String]) -> Vec<String> {
    if text.is_empty() || artifacts.is_empty() {
        return Vec::new();
    }
    // 两张表：相对路径（`aiapp-client/xxx-v1.html`）与 basename（`xxx-v1.html`）。
    // 同名条目取清单里靠前的那个，清单本身已按相对路径排序，结果稳定。
    let mut by_rel: HashMap<&str, usize> = HashMap::with_capacity(artifacts.len());
    let mut by_base: HashMap<&str, usize> = HashMap::with_capacity(artifacts.len());
    for (index, rel) in artifacts.iter().enumerate() {
        by_rel.entry(rel.as_str()).or_insert(index);
        by_base.entry(basename(rel)).or_insert(index);
    }
    let mut seen = vec![false; artifacts.len()];
    let mut hits: Vec<String> = Vec::new();
    for token in text.split(is_token_break).map(|part| part.trim_matches('.')) {
        let Some(index) = lookup(token, &by_rel, &by_base) else {
            continue;
        };
        if seen[index] {
            continue;
        }
        seen[index] = true;
        hits.push(artifacts[index].clone());
    }
    hits
}

/// 用正文里的一个 token 去查产物清单：先整串（相对路径 / basename），再按 `/`
/// 逐个后缀查（认 `/…/artifacts/<slug>/aiapp-client/xxx-v1.html` 这种绝对路径）。
fn lookup(
    token: &str,
    by_rel: &HashMap<&str, usize>,
    by_base: &HashMap<&str, usize>,
) -> Option<usize> {
    if token.is_empty() {
        return None;
    }
    if let Some(&index) = by_rel.get(token) {
        return Some(index);
    }
    if let Some(&index) = by_base.get(token) {
        return Some(index);
    }
    let mut rest = token;
    while let Some(pos) = rest.find('/') {
        rest = &rest[pos + 1..];
        if let Some(&index) = by_rel.get(rest) {
            return Some(index);
        }
        if let Some(&index) = by_base.get(rest) {
            return Some(index);
        }
    }
    None
}

/// token 的断点：空白、中英文标点、markdown 记号。`/` `-` `_` `.` 与字母数字保留
/// 在 token 里（路径就是靠它们成形的）；句末的 `.` 由调用方 trim 掉。
fn is_token_break(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '"' | '\''
                | '`'
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '<'
                | '>'
                | ','
                | ';'
                | ':'
                | '!'
                | '?'
                | '*'
                | '|'
                | '#'
                | '\\'
                | '='
                | '，'
                | '。'
                | '；'
                | '：'
                | '（'
                | '）'
                | '、'
                | '“'
                | '”'
                | '‘'
                | '’'
                | '《'
                | '》'
                | '—'
                | '…'
        )
}

/// 相对路径的 basename（chip 上只显示这一段，完整路径进 tooltip）。
pub(crate) fn basename(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

/// `.html` 预览页是主 chip（蓝色、可点开看效果）；`.md` 设计稿与其它产物是次 chip。
pub(crate) fn is_preview_page(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    lower.ends_with(".html") || lower.ends_with(".htm")
}

/// 文件名尾的版号：`xxx-v1.html` → `Some("v1")`；没有版号（或 `v` 后面不是数字）
/// 返回 `None`，chip 上就不显示版号徽标。
pub(crate) fn version_badge(rel: &str) -> Option<String> {
    let name = basename(rel);
    let stem = match name.rfind('.') {
        Some(pos) if pos > 0 => &name[..pos],
        _ => name,
    };
    let (_, tail) = stem.rsplit_once('-')?;
    let digits = tail.strip_prefix('v')?;
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(tail.to_string())
}

/// 正文的内容键（FNV-1a 64）：给渲染缓存当键用，够便宜也够稳。
pub(crate) fn content_key(text: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    fn artifacts() -> Vec<String> {
        vec![
            "aiapp-client/artifact-link-preview-dock-v1.html".to_string(),
            "aiapp-client/artifact-link-preview-dock-v1.md".to_string(),
            "aiapp-client/design-drafts.html".to_string(),
        ]
    }

    #[test]
    fn matches_bare_basename_and_keeps_text_order() {
        let text = "先看 artifact-link-preview-dock-v1.html，再看 design-drafts.html。";
        assert_eq!(
            artifact_links(text, &artifacts()),
            vec![
                "aiapp-client/artifact-link-preview-dock-v1.html".to_string(),
                "aiapp-client/design-drafts.html".to_string(),
            ]
        );
    }

    #[test]
    fn matches_relative_and_absolute_paths() {
        let rel = "产物在 aiapp-client/artifact-link-preview-dock-v1.md 里";
        assert_eq!(
            artifact_links(rel, &artifacts()),
            vec!["aiapp-client/artifact-link-preview-dock-v1.md".to_string()]
        );

        let abs = "/Users/peng/.aiapp/artifacts/aiapp-c931efe8/aiapp-client/design-drafts.html";
        assert_eq!(
            artifact_links(abs, &artifacts()),
            vec!["aiapp-client/design-drafts.html".to_string()]
        );
    }

    #[test]
    fn matches_artifacts_sitting_at_the_artifacts_folder_root() {
        // 产物直接躺在 `~/.aiapp/artifacts/<slug>/` 下（没有仓库子目录）时，
        // 消息里写绝对路径也要认出来。
        let flat = vec![
            "artifact-link-preview-dock-v1.html".to_string(),
            "design-drafts.html".to_string(),
        ];
        let text = "- 列表页：`/Users/peng/.aiapp/artifacts/aiapp-c931efe8/design-drafts.html`";
        assert_eq!(
            artifact_links(text, &flat),
            vec!["design-drafts.html".to_string()]
        );
    }

    #[test]
    fn ignores_names_outside_the_artifact_list() {
        let text = "随手写的 foo.html 与 Cargo.toml 都不该变成链接";
        assert!(artifact_links(text, &artifacts()).is_empty());
        assert!(artifact_links("", &artifacts()).is_empty());
        assert!(artifact_links("design-drafts.html", &[]).is_empty());
    }

    #[test]
    fn same_artifact_appears_once_markdown_marks_do_not_block() {
        let text = "- `artifact-link-preview-dock-v1.html`\n- [稿子](aiapp-client/artifact-link-preview-dock-v1.html)";
        assert_eq!(
            artifact_links(text, &artifacts()),
            vec!["aiapp-client/artifact-link-preview-dock-v1.html".to_string()]
        );
    }

    #[test]
    fn trailing_sentence_dot_is_trimmed() {
        let text = "See aiapp-client/design-drafts.html.";
        assert_eq!(
            artifact_links(text, &artifacts()),
            vec!["aiapp-client/design-drafts.html".to_string()]
        );
    }

    #[test]
    fn helpers_read_basename_badge_and_kind() {
        assert_eq!(
            basename("aiapp-client/artifact-link-preview-dock-v1.html"),
            "artifact-link-preview-dock-v1.html"
        );
        assert_eq!(
            version_badge("aiapp-client/artifact-link-preview-dock-v1.html").as_deref(),
            Some("v1")
        );
        assert_eq!(version_badge("aiapp-client/design-drafts.html"), None);
        assert_eq!(version_badge("aiapp-client/draft-v12.md").as_deref(), Some("v12"));
        assert!(is_preview_page("aiapp-client/design-drafts.html"));
        assert!(!is_preview_page("aiapp-client/design-drafts.md"));
    }

    #[test]
    fn content_key_is_stable_and_distinguishes_texts() {
        assert_eq!(content_key("abc"), content_key("abc"));
        assert_ne!(content_key("abc"), content_key("abd"));
    }
}
