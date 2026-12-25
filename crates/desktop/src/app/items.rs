//! 项目需求与待办的 App 侧动作：项目详情「需求与待办」tab 的增删改、对话里勾选
//! 条目（随消息带给模型），以及 AI 在对话里记入项目的条目如何记账与撤销。
//!
//! 数据结构与提示词片段在 `chat/mod.rs`（[`chat::ProjectRequirement`] /
//! [`chat::ProjectTodo`] / [`chat::ItemNotice`]）；agent 线程只做参数校验与上限截断
//! （`agent/items.rs`），条目本身必须由主线程写进 chat store 并经
//! [`App::mark_chat_dirty`] 去抖落盘。

use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::chat::{self, ItemKind, ItemNotice, ItemNoticeStatus, ItemPriority};
use super::state::{App, ChatTray, ItemFilter, ItemModalDraft};

impl App {
    // ---- 项目详情「需求与待办」tab ------------------------------------------

    pub(crate) fn set_item_filter(&mut self, filter: ItemFilter, cx: &mut Context<Self>) {
        if self.item_filter != filter {
            self.item_filter = filter;
            cx.notify();
        }
    }

    /// 打开「新建需求」弹窗（标题 / 描述输入框清空，优先级回到默认「中」）。
    pub(crate) fn open_item_modal(
        &mut self,
        project_path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.item_modal = Some(ItemModalDraft {
            project_path: project_path.to_string(),
            priority: ItemPriority::default(),
        });
        self.item_title_input
            .update(cx, |state, cx| state.set_value(String::new(), window, cx));
        self.item_detail_input
            .update(cx, |state, cx| state.set_value(String::new(), window, cx));
        cx.notify();
    }

    pub(crate) fn close_item_modal(&mut self, cx: &mut Context<Self>) {
        if self.item_modal.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn set_item_modal_priority(&mut self, priority: ItemPriority, cx: &mut Context<Self>) {
        if let Some(draft) = self.item_modal.as_mut() {
            draft.priority = priority;
            cx.notify();
        }
    }

    /// 提交「新建需求」弹窗：标题为空就什么都不做（弹窗留着让用户填）。
    pub(crate) fn submit_item_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self.item_modal.clone() else {
            return;
        };
        let title = self.item_title_input.read(cx).value().to_string();
        let detail = self.item_detail_input.read(cx).value().to_string();
        if title.trim().is_empty() {
            return;
        }
        let now = chat::now_ms();
        if let Some(project) = self.chat.project_mut(&draft.project_path) {
            project.add_requirement(&title, &detail, draft.priority, None, now);
        }
        self.item_modal = None;
        self.item_title_input
            .update(cx, |state, cx| state.set_value(String::new(), window, cx));
        self.item_detail_input
            .update(cx, |state, cx| state.set_value(String::new(), window, cx));
        self.mark_chat_dirty(cx);
        cx.notify();
    }

    /// 行内添加一条待办（回车提交）：保存后清空输入框，输入框留着继续加。
    pub(crate) fn submit_item_todo(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.item_todo_input.read(cx).value().to_string();
        if text.trim().is_empty() {
            return;
        }
        let now = chat::now_ms();
        if let Some(project) = self.chat.project_mut(path) {
            project.add_todo(&text, None, None, now);
        }
        self.item_todo_input
            .update(cx, |state, cx| state.set_value(String::new(), window, cx));
        self.mark_chat_dirty(cx);
        cx.notify();
    }

    pub(crate) fn toggle_project_todo(&mut self, path: &str, id: &str, cx: &mut Context<Self>) {
        if let Some(project) = self.chat.project_mut(path) {
            project.toggle_todo(id);
        }
        self.mark_chat_dirty(cx);
        cx.notify();
    }

    pub(crate) fn remove_project_todo(&mut self, path: &str, id: &str, cx: &mut Context<Self>) {
        if let Some(project) = self.chat.project_mut(path) {
            project.remove_todo(id);
        }
        self.mark_chat_dirty(cx);
        cx.notify();
    }

    /// 点需求的状态标签：切到下一个状态（待确认 → 进行中 → 已实现）。
    pub(crate) fn cycle_requirement_status(&mut self, path: &str, id: &str, cx: &mut Context<Self>) {
        if let Some(project) = self.chat.project_mut(path) {
            project.cycle_requirement_status(id);
        }
        self.mark_chat_dirty(cx);
        cx.notify();
    }

    pub(crate) fn remove_project_requirement(&mut self, path: &str, id: &str, cx: &mut Context<Self>) {
        if let Some(project) = self.chat.project_mut(path) {
            project.remove_requirement(id);
        }
        self.mark_chat_dirty(cx);
        cx.notify();
    }

    // ---- 对话里勾选需求 / 待办 ---------------------------------------------

    /// 这条对话所属的项目（key）。没归到项目就没有可勾选的条目。
    pub(crate) fn active_chat_items_project(&self) -> Option<(String, String)> {
        let conversation_id = self.chat.active_conversation.clone()?;
        let key = self.chat.find_conversation_project(&conversation_id)?;
        Some((conversation_id, key))
    }

    /// 勾选 / 取消一条需求或待办（`req:<id>` / `todo:<id>`）。
    pub(crate) fn toggle_picked_item(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some((conversation_id, project_key)) = self.active_chat_items_project() else {
            return;
        };
        // 条目已经不在项目里（被删了）就不勾，免得留下一枚点了没用的 chip。
        let valid = match key.split_once(':') {
            Some(("req", id)) => self
                .chat
                .project(&project_key)
                .is_some_and(|project| project.requirement(id).is_some()),
            Some(("todo", id)) => self
                .chat
                .project(&project_key)
                .is_some_and(|project| project.todo(id).is_some()),
            _ => false,
        };
        if !valid {
            return;
        }
        if let Some(conv) = self.chat.conversation_mut(&conversation_id) {
            match conv.picked_items.iter().position(|existing| existing == key) {
                Some(index) => {
                    conv.picked_items.remove(index);
                }
                None => {
                    // 上限：一条消息最多带 MAX_PICKED_ITEMS 项，多了不勾。
                    if conv.picked_items.len() < MAX_PICKED_ITEMS {
                        conv.picked_items.push(key.to_string());
                    }
                }
            }
        }
        self.mark_chat_dirty(cx);
        cx.notify();
    }

    pub(crate) fn clear_picked_items(&mut self, cx: &mut Context<Self>) {
        let Some(conversation_id) = self.chat.active_conversation.clone() else {
            return;
        };
        if let Some(conv) = self.chat.conversation_mut(&conversation_id) {
            if !conv.picked_items.is_empty() {
                conv.picked_items.clear();
                self.mark_chat_dirty(cx);
                cx.notify();
            }
        }
    }

    /// 打开 / 收起「需求与待办」下拉（和别的选择器下拉互斥）。
    pub(crate) fn toggle_item_tray(&mut self, cx: &mut Context<Self>) {
        if self.chat_tray == Some(ChatTray::Items) {
            self.chat_tray = None;
        } else {
            self.chat_tray = Some(ChatTray::Items);
            self.chat_picker = None;
        }
        cx.notify();
    }

    // ---- AI 在对话里记入项目的条目 -----------------------------------------

    /// 一轮结束后把 agent 交上来的条目写进项目：给每条补上 id、落盘成真实条目
    /// （需求 / 待办），失败的如实标 `Failed`。返回要挂到那条回复上的提示条。
    pub(crate) fn commit_item_notices(
        &mut self,
        conversation_id: &str,
        notices: &[ItemNotice],
        cx: &mut Context<Self>,
    ) -> Vec<ItemNotice> {
        if notices.is_empty() {
            return Vec::new();
        }
        let project_key = self.chat.find_conversation_project(conversation_id);
        let speaker = self
            .chat
            .conversation(conversation_id)
            .and_then(|conv| match &conv.kind {
                chat::TeamChatKind::Direct { member } => Some(member.clone()),
                _ => None,
            });
        let created_by = speaker.unwrap_or_else(|| "ai".to_string());
        let now = chat::now_ms();
        let mut dirty = false;
        let mut out: Vec<ItemNotice> = Vec::with_capacity(notices.len());
        for notice in notices.iter().take(chat::MAX_ITEM_NOTICES) {
            let mut notice = notice.clone();
            self.item_notice_seq = self.item_notice_seq.wrapping_add(1);
            notice.id = format!("itn_{}", self.item_notice_seq);
            if notice.status == ItemNoticeStatus::Failed {
                out.push(notice);
                continue;
            }
            let Some(project) = project_key
                .as_deref()
                .and_then(|key| self.chat.project_mut(key))
            else {
                notice.status = ItemNoticeStatus::Failed;
                notice.reason = crate::ui::i18n::tr(
                    "这条对话还不属于任何项目，没地方记",
                    "This chat does not belong to a project yet, so there is nowhere to store it",
                )
                .to_string();
                out.push(notice);
                continue;
            };
            match notice.kind {
                ItemKind::Requirement => {
                    // 同标题的需求已经有了就不重复建，提示条指回原来那条。
                    let existing = project
                        .requirements
                        .iter()
                        .find(|req| req.title.trim() == notice.title.trim())
                        .map(|req| req.id.clone());
                    match existing {
                        Some(id) => notice.target_id = id,
                        None => {
                            match project.add_requirement(
                                &notice.title,
                                &notice.detail,
                                notice.priority,
                                Some(&created_by),
                                now,
                            ) {
                                Some(id) => {
                                    notice.target_id = id;
                                    notice.title = chat::truncate_item_text(
                                        &notice.title,
                                        chat::ITEM_TITLE_CHAR_LIMIT,
                                    );
                                    dirty = true;
                                }
                                None => {
                                    notice.status = ItemNoticeStatus::Failed;
                                    notice.reason = crate::ui::i18n::tr(
                                        "标题是空的，没有记",
                                        "The title was empty, so nothing was stored",
                                    )
                                    .to_string();
                                }
                            }
                        }
                    }
                }
                ItemKind::Todo => {
                    // 待办可以挂在一条同名需求下；找不到就只记待办本身。
                    let requirement_id = notice.requirement.as_deref().and_then(|title| {
                        project
                            .requirements
                            .iter()
                            .find(|req| req.title.trim() == title.trim())
                            .map(|req| req.id.clone())
                    });
                    match project.add_todo(
                        &notice.title,
                        requirement_id.as_deref(),
                        Some(&created_by),
                        now,
                    ) {
                        Some(id) => {
                            notice.target_id = id;
                            notice.title =
                                chat::truncate_item_text(&notice.title, chat::ITEM_TITLE_CHAR_LIMIT);
                            dirty = true;
                        }
                        None => {
                            notice.status = ItemNoticeStatus::Failed;
                            notice.reason = crate::ui::i18n::tr(
                                "待办内容是空的，没有记",
                                "The to-do text was empty, so nothing was stored",
                            )
                            .to_string();
                        }
                    }
                }
            }
            out.push(notice);
        }
        if dirty {
            // 这条对话里创建了需求 / 待办：标题后自动亮起「待办」标签，一眼看出这
            // 条对话还留着要跟进的事项（用户仍可从右键菜单取消）。
            self.chat.mark_conversation_todo(conversation_id);
            self.mark_chat_dirty(cx);
        }
        out
    }

    /// 把提示条挂到这条回复上（`message_index == None` 就挂到最后一条）。
    pub(crate) fn attach_item_notices(
        &mut self,
        conversation_id: &str,
        message_index: Option<usize>,
        notices: &[ItemNotice],
    ) {
        if notices.is_empty() {
            return;
        }
        let Some(conv) = self.chat.conversation_mut(conversation_id) else {
            return;
        };
        let index = message_index.unwrap_or_else(|| conv.messages.len().saturating_sub(1));
        let Some(msg) = conv.messages.get_mut(index) else {
            return;
        };
        for notice in notices {
            if !msg.item_notices.iter().any(|existing| existing.id == notice.id) {
                msg.item_notices.push(notice.clone());
            }
        }
    }

    /// 撤销一条 AI 记入项目的条目：把项目里那条删掉，提示条改成「已撤销」。
    pub(crate) fn undo_item_notice(
        &mut self,
        conversation_id: &str,
        message_index: usize,
        notice_id: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(notice) = self
            .chat
            .conversation(conversation_id)
            .and_then(|conv| conv.messages.get(message_index))
            .and_then(|msg| msg.item_notices.iter().find(|n| n.id == notice_id))
            .cloned()
        else {
            return;
        };
        if notice.status != ItemNoticeStatus::Saved {
            return;
        }
        let project_key = self.chat.find_conversation_project(conversation_id);
        if let Some(project) = project_key
            .as_deref()
            .and_then(|key| self.chat.project_mut(key))
        {
            match notice.kind {
                ItemKind::Requirement => {
                    project.remove_requirement(&notice.target_id);
                }
                ItemKind::Todo => {
                    project.remove_todo(&notice.target_id);
                }
            }
        }
        if let Some(msg) = self
            .chat
            .conversation_mut(conversation_id)
            .and_then(|conv| conv.messages.get_mut(message_index))
        {
            if let Some(entry) = msg.item_notices.iter_mut().find(|n| n.id == notice_id) {
                entry.status = ItemNoticeStatus::Undone;
            }
        }
        self.mark_chat_dirty(cx);
        cx.notify();
    }
}

/// 一条消息最多随带几条勾选的需求 / 待办（超出不勾，下拉里给一句说明）。
pub(crate) const MAX_PICKED_ITEMS: usize = 8;
