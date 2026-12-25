//! 项目需求与待办：AI 在对话里把一条需求 / 待办记进项目的工具通道。
//!
//! 模型调用 [`ITEMS_TOOL`]（`project_items`）把一条需求或待办交上来。模型说了不算：
//! 这里先过一遍参数（动作是否认识、标题非空、长度上限、优先级取值），产出带
//! [`ItemNotice`] 的提示条；条目本身由 App 侧写进 `chat_store.json`（agent 线程拿不到
//! chat store，见 `app/items.rs` 的 `commit_item_notices`）。
//!
//! 与 `remember_project_capability`（项目能力沉淀）的分工：需求 / 待办是**要做的事**
//! （项目详情 → 需求与待办，可以在对话里勾选随消息带给模型），规则 / 记忆是**长期
//! 约定**（进系统提示）。所以这里只记「事」，不收规则文本。

use serde_json::{json, Value};

use crate::chat::{self, ItemKind, ItemNotice, ItemNoticeStatus, ItemPriority};
use crate::ui::i18n::tr;

/// 工具名：模型通过它把一条需求 / 待办交上来。
pub const ITEMS_TOOL: &str = "project_items";

/// `project_items` 的工具定义。
pub fn tool_definition() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": ITEMS_TOOL,
            "description": "Record one requirement or to-do in this project (Project → Requirements & to-dos) so it is remembered without being written into the project memory notes. The user can tick these items above the composer to bring them into a message, and every chat of this project reads them from the system prompt. Call it with action \"create_requirement\" when the user asks for a feature/behaviour to be tracked, or action \"create_todo\" for a concrete follow-up task. One call per item; do not repeat an item that already exists. Do not use it for long-lived conventions or how-tos — those go to remember_project_capability.",
            "parameters": {
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["create_requirement", "create_todo"],
                        "description": "create_requirement = a feature / behaviour to build or confirm; create_todo = a concrete task to do"
                    },
                    "title": {
                        "type": "string",
                        "description": "Short title of the requirement or the to-do text, in the user's language"
                    },
                    "detail": {
                        "type": "string",
                        "description": "Optional one-paragraph description (requirements only)"
                    },
                    "priority": {
                        "type": "string",
                        "enum": ["high", "medium", "low"],
                        "description": "Optional priority of the requirement (default medium)"
                    },
                    "requirement": {
                        "type": "string",
                        "description": "For create_todo only: the exact title of the requirement this to-do belongs to, when it belongs to one"
                    }
                },
                "required": ["action", "title"],
                "additionalProperties": false
            }
        }
    })
}

struct ItemArgs {
    kind: ItemKind,
    title: String,
    detail: String,
    priority: ItemPriority,
    requirement: Option<String>,
}

fn parse_args(arguments: &str) -> Result<ItemArgs, String> {
    let value: Value = serde_json::from_str(arguments).map_err(|err| {
        crate::trf!(
            "工具参数不是有效 JSON：{err}",
            "Tool arguments are not valid JSON: {err}"
        )
    })?;
    let action = value
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    let kind = match action {
        "create_requirement" => ItemKind::Requirement,
        "create_todo" => ItemKind::Todo,
        other => {
            return Err(crate::trf!(
                "action 只能是 create_requirement / create_todo，收到的是「{other}」",
                "action must be create_requirement / create_todo, got \"{other}\""
            ));
        }
    };
    let title = value
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| tr("缺少 title 参数", "Missing title parameter").to_string())?
        .to_string();
    let detail = value
        .get("detail")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    let priority = value
        .get("priority")
        .and_then(Value::as_str)
        .and_then(ItemPriority::from_id)
        .unwrap_or_default();
    let requirement = value
        .get("requirement")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string);
    Ok(ItemArgs {
        kind,
        title,
        detail,
        priority,
        requirement,
    })
}

fn rejected_content(reason: &str) -> String {
    json!({
        "status": "rejected",
        "reason": reason,
        "next": tr(
            "没有记下；回复里如实说明，不要声称已经记入",
            "Nothing was stored; say so in your reply and do not claim it was stored",
        ),
    })
    .to_string()
}

/// 处理一次 `project_items` 调用：返回工具结果（给模型看）+ 要挂到这条回复上的
/// 提示条（`status` 先按 `Saved` 走，App 落盘后会把失败的改成 `Failed`）。
pub fn handle(arguments: &str) -> (String, Option<ItemNotice>) {
    let args = match parse_args(arguments) {
        Ok(args) => args,
        Err(err) => return (rejected_content(&err), None),
    };
    let title = chat::truncate_item_text(&args.title, chat::ITEM_TITLE_CHAR_LIMIT);
    if title.is_empty() {
        return (
            rejected_content(tr(
                "标题是空的，没有记",
                "The title was empty, so nothing was stored",
            )),
            None,
        );
    }
    let detail = match args.kind {
        ItemKind::Requirement => {
            chat::truncate_item_text(&args.detail, chat::ITEM_DETAIL_CHAR_LIMIT)
        }
        ItemKind::Todo => String::new(),
    };
    let notice = ItemNotice {
        id: String::new(),
        kind: args.kind,
        title: title.clone(),
        detail: detail.clone(),
        priority: if args.kind == ItemKind::Requirement {
            args.priority
        } else {
            ItemPriority::default()
        },
        requirement: if args.kind == ItemKind::Todo {
            args.requirement.clone()
        } else {
            None
        },
        status: ItemNoticeStatus::Saved,
        target_id: String::new(),
        reason: String::new(),
    };
    let content = json!({
        "status": "saved",
        "kind": match args.kind {
            ItemKind::Requirement => "requirement",
            ItemKind::Todo => "todo",
        },
        "title": title,
    })
    .to_string();
    (content, Some(notice))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requirement_and_todo_become_notices() {
        let (content, notice) = handle(
            &json!({
                "action": "create_requirement",
                "title": "订单列表支持导出 Excel",
                "detail": "按当前筛选导出 xlsx",
                "priority": "high"
            })
            .to_string(),
        );
        let notice = notice.expect("a created requirement carries a notice");
        assert_eq!(notice.kind, ItemKind::Requirement);
        assert_eq!(notice.priority, ItemPriority::High);
        assert_eq!(notice.status, ItemNoticeStatus::Saved);
        assert!(content.contains("\"status\":\"saved\""));

        let (_, notice) = handle(
            &json!({
                "action": "create_todo",
                "title": "补签名单测",
                "requirement": "支付回调签名校验"
            })
            .to_string(),
        );
        let notice = notice.expect("a created todo carries a notice");
        assert_eq!(notice.kind, ItemKind::Todo);
        assert_eq!(notice.requirement.as_deref(), Some("支付回调签名校验"));
        assert!(notice.detail.is_empty());
    }

    #[test]
    fn unknown_action_or_empty_title_is_rejected_without_a_notice() {
        let (content, notice) = handle(&json!({"action": "delete_all", "title": "x"}).to_string());
        assert!(notice.is_none());
        assert!(content.contains("\"status\":\"rejected\""));

        let (content, notice) = handle(&json!({"action": "create_todo", "title": "  "}).to_string());
        assert!(notice.is_none());
        assert!(content.contains("\"status\":\"rejected\""));

        let (content, notice) = handle("not json");
        assert!(notice.is_none());
        assert!(content.contains("rejected"));
    }

    #[test]
    fn long_title_is_truncated_to_the_limit() {
        let long = "需".repeat(chat::ITEM_TITLE_CHAR_LIMIT + 40);
        let (_, notice) = handle(
            &json!({"action": "create_todo", "title": long}).to_string(),
        );
        let notice = notice.expect("a notice is still produced");
        assert_eq!(notice.title.chars().count(), chat::ITEM_TITLE_CHAR_LIMIT);
        assert!(notice.title.ends_with('…'));
    }
}
