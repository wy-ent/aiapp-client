//! 把语言服务接成编辑器认的三样东西：补全、跳到定义、悬停。
//!
//! `gpui-base` 的编辑器并不要求这些来自 LSP 客户端协议层：它只认
//! `CompletionProvider` / `DefinitionProvider` / `HoverProvider` 三个 trait，
//! 界面（补全弹窗、hover 卡片、跳转）都是它自己画的。这里只负责把请求发给
//! [`LspClient`]、把回来的 JSON 转成那些 trait 要的类型。

use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::base::input::{
    CompletionProvider, DefinitionProvider, HoverProvider, Rope, RopeExt,
};
use gpui_kit::prelude::*;
use gpui_kit::*;
use lsp_types::{
    CompletionContext, CompletionItem, CompletionResponse, Hover, LocationLink,
};
use serde_json::{json, Value};

use super::client::{LspClient, Reply};

/// 等回执时轮询的间隔：请求都是用户触发的（补全 / 悬停 / 跳转），几十毫秒
/// 内就有结果，轮询比维护一套回调简单得多。
const POLL_MS: u64 = 4;

/// 一个文档的 provider：只知道「服务在哪」和「这份文档的 URI」。
#[derive(Clone)]
pub(crate) struct LspProviders {
    client: Arc<LspClient>,
    uri: String,
}

impl LspProviders {
    pub(crate) fn new(client: Arc<LspClient>, uri: String) -> Self {
        Self { client, uri }
    }

    fn position_params(&self, text: &Rope, offset: usize) -> Value {
        json!({
            "textDocument": { "uri": self.uri },
            "position": text.offset_to_position(offset),
        })
    }
}

impl CompletionProvider for LspProviders {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        _trigger: CompletionContext,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<gpui_kit::Result<CompletionResponse>> {
        let params = self.position_params(text, offset);
        let reply = self.client.request("textDocument/completion", params);
        let executor = cx.background_executor().clone();
        cx.background_spawn(async move {
            let value = wait_reply(reply, executor).await?;
            Ok(parse_completions(value))
        })
    }

    /// 什么时候该弹补全：敲的是标识符的一部分，或者 `.`（成员补全）。
    fn is_completion_trigger(&self, _offset: usize, new_text: &str, _cx: &mut App) -> bool {
        is_trigger_text(new_text)
    }
}

impl DefinitionProvider for LspProviders {
    fn definitions(
        &self,
        text: &Rope,
        offset: usize,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<gpui_kit::Result<Vec<LocationLink>>> {
        let params = self.position_params(text, offset);
        let reply = self.client.request("textDocument/definition", params);
        let executor = cx.background_executor().clone();
        cx.background_spawn(async move {
            let value = wait_reply(reply, executor).await?;
            Ok(parse_definitions(value))
        })
    }
}

impl HoverProvider for LspProviders {
    fn hover(
        &self,
        text: &Rope,
        offset: usize,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<gpui_kit::Result<Option<Hover>>> {
        let params = self.position_params(text, offset);
        let reply = self.client.request("textDocument/hover", params);
        let executor = cx.background_executor().clone();
        cx.background_spawn(async move {
            let value = wait_reply(reply, executor).await?;
            Ok(serde_json::from_value::<Option<Hover>>(value).unwrap_or(None))
        })
    }
}

/// 等一次请求的回执。`reply` 在发出去时就可能是 `Err`（管道断了）。
async fn wait_reply(
    reply: std::result::Result<mpsc::Receiver<Reply>, String>,
    executor: gpui_kit::BackgroundExecutor,
) -> gpui_kit::Result<Value> {
    let rx = reply.map_err(anyhow::Error::msg)?;
    loop {
        match rx.try_recv() {
            Ok(Ok(value)) => return Ok(value),
            Ok(Err(err)) => return Err(anyhow::Error::msg(err)),
            Err(mpsc::TryRecvError::Empty) => {
                executor.timer(Duration::from_millis(POLL_MS)).await
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                return Err(anyhow::Error::msg("语言服务已退出"))
            }
        }
    }
}

/// `textDocument/completion` 的回执：可能是 `CompletionItem[]`，也可能是
/// `CompletionList { items, … }`，两样都接。
pub(crate) fn parse_completions(value: Value) -> CompletionResponse {
    let items = match &value {
        Value::Array(_) => serde_json::from_value::<Vec<CompletionItem>>(value).unwrap_or_default(),
        Value::Object(map) if map.contains_key("items") => {
            match serde_json::from_value::<lsp_types::CompletionList>(value.clone()) {
                Ok(list) => list.items,
                Err(_) => map
                    .get("items")
                    .and_then(|items| {
                        serde_json::from_value::<Vec<CompletionItem>>(items.clone()).ok()
                    })
                    .unwrap_or_default(),
            }
        }
        _ => Vec::new(),
    };
    CompletionResponse::Array(items)
}

/// `textDocument/definition` 的回执：`Location` / `Location[]` / `LocationLink[]`
/// / `null` 都可能。统一转成编辑器要的 [`LocationLink`]。
pub(crate) fn parse_definitions(value: Value) -> Vec<LocationLink> {
    fn one(value: &Value) -> Option<LocationLink> {
        if value.get("targetUri").is_some() {
            return serde_json::from_value(value.clone()).ok();
        }
        let uri: lsp_types::Uri = serde_json::from_value(value.get("uri")?.clone()).ok()?;
        let range: lsp_types::Range = serde_json::from_value(value.get("range")?.clone()).ok()?;
        Some(LocationLink {
            origin_selection_range: None,
            target_uri: uri,
            target_range: range,
            target_selection_range: range,
        })
    }
    match value {
        Value::Array(items) => items.iter().filter_map(one).collect(),
        Value::Object(_) => one(&value).into_iter().collect(),
        _ => Vec::new(),
    }
}

/// 敲下这段文本要不要弹补全：标识符的一部分，或者 `.`（成员补全）。
pub(crate) fn is_trigger_text(new_text: &str) -> bool {
    !new_text.is_empty()
        && new_text
            .chars()
            .all(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '.' | '$'))
}

#[cfg(test)]
mod tests {
    // 显式列出用到的名字：`use super::*` 会把 gpui 的 `test` 宏一起带进来，
    // 那样 `#[test]` 就不是标准库的测试属性了。
    use super::{is_trigger_text, parse_completions, parse_definitions};
    use lsp_types::CompletionResponse;
    use serde_json::{json, Value};

    #[test]
    fn completion_list_and_plain_array_both_parse() {
        let array = json!([{"label": "loadOrders"}, {"label": "cache"}]);
        match parse_completions(array) {
            CompletionResponse::Array(items) => assert_eq!(items.len(), 2),
            _ => panic!("expected an array response"),
        }

        let list = json!({"isIncomplete": false, "items": [{"label": "formatPrice"}]});
        match parse_completions(list) {
            CompletionResponse::Array(items) => {
                assert_eq!(items.len(), 1);
                assert_eq!(items[0].label, "formatPrice");
            }
            _ => panic!("expected an array response"),
        }

        assert!(matches!(
            parse_completions(Value::Null),
            CompletionResponse::Array(items) if items.is_empty()
        ));
    }

    #[test]
    fn definition_locations_become_location_links() {
        let js = json!([{
            "uri": "file:///Users/peng/moon-web/src/api.js",
            "range": {
                "start": {"line": 3, "character": 0},
                "end": {"line": 3, "character": 9}
            }
        }]);
        let links = parse_definitions(js);
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].target_uri.as_str(), "file:///Users/peng/moon-web/src/api.js");
        assert_eq!(links[0].target_selection_range.start.line, 3);

        // 单个 Location（不是数组）与 null 也要接
        let single = json!({
            "uri": "file:///tmp/a.js",
            "range": {
                "start": {"line": 0, "character": 0},
                "end": {"line": 0, "character": 1}
            }
        });
        assert_eq!(parse_definitions(single).len(), 1);
        assert!(parse_definitions(Value::Null).is_empty());

        // LocationLink 原样收下
        let link = json!([{
            "targetUri": "file:///tmp/b.js",
            "targetRange": {
                "start": {"line": 1, "character": 0},
                "end": {"line": 1, "character": 4}
            },
            "targetSelectionRange": {
                "start": {"line": 1, "character": 0},
                "end": {"line": 1, "character": 4}
            }
        }]);
        let links = parse_definitions(link);
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].target_uri.as_str(), "file:///tmp/b.js");
    }

    #[test]
    fn completion_trigger_accepts_identifiers_and_dot() {
        assert!(is_trigger_text("a"));
        assert!(is_trigger_text("."));
        assert!(is_trigger_text("_$"));
        assert!(!is_trigger_text(" "));
        assert!(!is_trigger_text(""));
        assert!(!is_trigger_text("\n"));
    }
}
