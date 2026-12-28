//! 「选择元素」拾取器：注入进预览 WebView 的那段 JS（`picker.js`），以及它回传
//! 的数据。
//!
//! 页面上的高亮层、点击拦截都在 `picker.js` 里；Rust 这边只做三件事：把脚本挂上
//! 去、按开关下发 `arm()` / `disarm()`、把回传的 JSON 读成 [`PickedElement`] 并
//! 写成给对话看的一行文字。
//!
//! 拾取器对正式版也生效（预览面板里的 web 页面都能选），范围只做单帧、单选、
//! 顶层元素：没有 iframe、没有多选、没有截图。

use serde::{Deserialize, Serialize};

/// 注入脚本本体。脚本自己带幂等保护，导航后可以被重复执行。
pub(super) const SCRIPT: &str = include_str!("picker.js");

/// 让页面进入 / 退出拾取模式。页面上没有这段脚本（脚本被 CSP 拦下、或还没加载
/// 完）时什么都不发生：`&&` 短路即可，不需要额外判断。
pub(super) const ARM_JS: &str = "window.__aiappPicker && window.__aiappPicker.arm()";
pub(super) const DISARM_JS: &str = "window.__aiappPicker && window.__aiappPicker.disarm()";

/// 页面里被点中的那一个元素（坐标是视口坐标，单位 CSS px）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PickedElement {
    /// 页面上唯一的 CSS 选择器：有 id 就是 `#id`，否则是一段带 `:nth-of-type`
    /// 的路径。
    pub selector: String,
    #[serde(default)]
    pub tag: String,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub classes: Vec<String>,
    /// 可见文本（压成一行，超长截断）。
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub x: i32,
    #[serde(default)]
    pub y: i32,
    #[serde(default)]
    pub width: i32,
    #[serde(default)]
    pub height: i32,
    /// 祖先链，从父节点往上，最多三层（`div.toolbar-right`、`div.toolbar`…）。
    #[serde(default)]
    pub ancestors: Vec<String>,
}

impl PickedElement {
    /// 追加进对话输入框的那一行：标签、可见文本、尺寸位置、祖先链。
    ///
    /// 定位器放最前面——模型照着它就能在源码里找到这个元素；祖先链是给「这是
    /// 哪个区域里的东西」用的，光一个 `div` 看不出来。
    pub fn note(&self) -> String {
        let mut line = format!("[元素] {}", self.selector);
        if !self.tag.is_empty() && self.selector.is_empty() {
            line.push_str(&self.tag);
        }
        let text = self.text.trim();
        if !text.is_empty() {
            line.push_str(&format!("  「{text}」"));
        }
        line.push_str(&format!(
            "  {}×{} @({},{})",
            self.width, self.height, self.x, self.y
        ));
        if !self.ancestors.is_empty() {
            line.push_str(&format!("  ← {}", self.ancestors.join(" < ")));
        }
        line
    }
}

/// 页面里发生、要带回 Rust 的事。
#[derive(Debug, PartialEq, Eq)]
pub(super) enum PageMessage {
    Pick(PickedElement),
    /// 页面里按了 Esc：拾取模式退出（工具栏按钮跟着不再高亮）。
    Cancel,
}

/// 脚本 `postMessage` 上来的 JSON 外壳。
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Wire {
    Pick { element: PickedElement },
    Cancel,
}

/// 解析一条 IPC 消息。读不懂就当没有——脚本版本对不上、或别的通道也走了 IPC
/// 时不该影响拾取。
pub(super) fn parse(body: &str) -> Option<PageMessage> {
    match serde_json::from_str::<Wire>(body).ok()? {
        Wire::Pick { element } => Some(PageMessage::Pick(element)),
        Wire::Cancel => Some(PageMessage::Cancel),
    }
}

#[cfg(test)]
mod tests {
    use super::{parse, PageMessage, PickedElement};

    #[test]
    fn a_picked_element_becomes_one_readable_line() {
        let element = PickedElement {
            selector: "div.toolbar > button#preview-select-element.btn".to_string(),
            tag: "button".to_string(),
            id: "preview-select-element".to_string(),
            classes: vec!["btn".to_string()],
            text: "选择元素".to_string(),
            x: 642,
            y: 54,
            width: 88,
            height: 30,
            ancestors: vec!["div.toolbar-right".to_string(), "div.toolbar".to_string()],
        };
        let note = element.note();
        assert!(note.contains("button#preview-select-element"), "{note}");
        assert!(note.contains("「选择元素」"), "{note}");
        assert!(note.contains("88×30 @(642,54)"), "{note}");
        assert!(note.contains("div.toolbar-right < div.toolbar"), "{note}");
    }

    #[test]
    fn an_element_without_text_keeps_the_line_tidy() {
        let element = PickedElement {
            selector: "#hero".to_string(),
            tag: "div".to_string(),
            ..PickedElement::default()
        };
        let note = element.note();
        assert_eq!(note, "[元素] #hero  0×0 @(0,0)");
    }

    #[test]
    fn the_wire_payload_of_the_injected_script_parses() {
        let body = r##"{"kind":"pick","element":{"selector":"#logo","tag":"img",
            "id":"logo","classes":[],"text":"","x":10,"y":20,"width":30,"height":40,
            "ancestors":["header.top"]}}"##;
        let Some(PageMessage::Pick(element)) = parse(body) else {
            panic!("pick payload did not parse");
        };
        assert_eq!(element.selector, "#logo");
        assert_eq!((element.width, element.height), (30, 40));
        assert_eq!(element.ancestors, vec!["header.top".to_string()]);
    }

    #[test]
    fn escape_from_the_page_and_garbage_are_read_back() {
        assert_eq!(parse(r#"{"kind":"cancel"}"#), Some(PageMessage::Cancel));
        assert_eq!(parse("not json"), None);
        assert_eq!(parse(r#"{"kind":"something-else"}"#), None);
    }
}
