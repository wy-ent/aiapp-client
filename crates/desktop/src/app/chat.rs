//! 会话与消息：会话列表、输入框、草稿、搜索与删除。
//!
//! 消息真正发给模型是在 `turn` 子模块里；这里只管界面上的一轮交互：谁在输入、草稿
//! 属于谁、会话列表怎么筛。

use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::time::Duration;

use gpui_kit::component::input::Position;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::chat::{self, Conversation};
use crate::core::prefs::{self, ModelConfig};
use crate::preview;
use crate::workspace;
use crate::workspace::target::WorkspaceTarget;
use super::prompt::{
    CONTEXT_ESTIMATE_CACHE, build_agent_messages_excluding_with_agent,
    build_agent_messages_with_agent, context_estimate_key,
};
use super::shell::set_input;
use super::state::{
    AiMessage, App, ChatEditTarget, ChatMode, ChatTray, DevTab, NormalNav, PermissionMode,
    Role, Screen,
};
use super::turn::{RetryState, retry_counting_down};

/// 输入框候选弹层的键盘动作：候选打开时（`Picker > Input` 上下文）接管
/// 上下键 / 回车 / 左右键 / Esc / Backspace，不让输入框先把它们吃掉。
gpui_kit::actions!(
    chat_picker,
    [
        PickerUp,
        PickerDown,
        PickerAccept,
        PickerRight,
        PickerLeft,
        PickerCancel,
        PickerBackspace
    ]
);

/// 注册候选弹层的键位：只在 `Picker > Input` 上下文里生效 —— 输入框所在容器
/// 在候选打开时挂上 `Picker` 上下文，没打开时所有键照旧归输入框。
pub(crate) fn init_picker_key_bindings(cx: &mut gpui_kit::App) {
    const CONTEXT: &str = "Picker > Input";
    cx.bind_keys([
        gpui_kit::KeyBinding::new("up", PickerUp, Some(CONTEXT)),
        gpui_kit::KeyBinding::new("down", PickerDown, Some(CONTEXT)),
        gpui_kit::KeyBinding::new("enter", PickerAccept, Some(CONTEXT)),
        gpui_kit::KeyBinding::new("right", PickerRight, Some(CONTEXT)),
        gpui_kit::KeyBinding::new("left", PickerLeft, Some(CONTEXT)),
        gpui_kit::KeyBinding::new("escape", PickerCancel, Some(CONTEXT)),
        gpui_kit::KeyBinding::new("backspace", PickerBackspace, Some(CONTEXT)),
    ]);
}

/// How long a copy chip keeps its "已复制" label after being clicked.
pub(crate) const COPIED_FLASH_MS: u64 = 1400;

/// Debounce window for writing `chat_store.json`: a burst of edits (a turn
/// finishing several tool rounds, a plan update, a title change) collapses into
/// a single write instead of rewriting the whole store each time.
pub(crate) const CHAT_SAVE_DEBOUNCE_MS: u64 = 500;

/// Debounce window for writing `drafts.json` (unsent composer text): typing
/// pauses of a few hundred ms collapse into one small write.
pub(crate) const DRAFTS_SAVE_DEBOUNCE_MS: u64 = 600;

/// Merge the text of a continued reply into the message it continues, so the
/// follow-up after a confirmation reads as one answer instead of a new one.
pub(crate) fn merge_ai_text(existing: &str, addition: &str) -> String {
    let existing = existing.trim_end();
    let addition = addition.trim();
    if addition.is_empty() {
        existing.to_string()
    } else if existing.is_empty() {
        addition.to_string()
    } else {
        format!("{existing}\n\n{addition}")
    }
}

/// Append the streamed timeline of a finished turn to `msg`. When the reply
/// could not stream (no `ReasoningDelta` progress events), fall back to the
/// reasoning carried by the final result so it is not lost.
pub(crate) fn append_rounds(
    msg: &mut AiMessage,
    mut rounds: Vec<chat::AgentRound>,
    result_reasoning: &str,
) {
    if !result_reasoning.trim().is_empty()
        && rounds
            .iter()
            .all(|round| round.reasoning.trim().is_empty())
    {
        rounds.insert(
            0,
            chat::AgentRound {
                reasoning: result_reasoning.to_string(),
                ..Default::default()
            },
        );
    }
    msg.rounds.extend(rounds);
}

/// Apply a finished turn to an existing reply message. A retried turn replaces
/// the previous error text and timeline instead of appending to them.
pub(crate) fn apply_turn_to_message(
    msg: &mut AiMessage,
    text: &str,
    rounds: Vec<chat::AgentRound>,
    reasoning: &str,
    replace: bool,
) {
    if replace {
        msg.text = text.trim().to_string();
        msg.rounds.clear();
        msg.patches.clear();
        msg.applied = false;
        msg.commit_prompt = false;
    } else {
        msg.text = merge_ai_text(&msg.text, text);
    }
    append_rounds(msg, rounds, reasoning);
}

/// Text of the most recent user request in the conversation.
pub(crate) fn last_user_text(conv: &Conversation) -> Option<String> {
    conv.messages
        .iter()
        .rev()
        .find(|msg| msg.role == Role::User)
        .map(|msg| {
            // 只发了附件、正文空着的一条：拿文件名顶上（CLI 那边的请求、
            // 检查点的标签都要一句能看的话）。
            if msg.text.trim().is_empty() && !msg.attachments.is_empty() {
                msg.attachments
                    .iter()
                    .map(|attachment| attachment.name.clone())
                    .collect::<Vec<_>>()
                    .join("、")
            } else {
                msg.text.clone()
            }
        })
}

/// Caret position at the very end of `text`, used when a draft is put back into
/// the composer so typing continues where the user left off. `set_value`
/// resets a multi-line input's selection to `0..0`, hence the explicit move.
/// `None` for an empty draft (nothing to place the caret after).
pub(crate) fn draft_caret_position(text: &str) -> Option<Position> {
    if text.is_empty() {
        return None;
    }
    let line = text.matches('\n').count() as u32;
    let character = text.rsplit('\n').next().unwrap_or_default().chars().count() as u32;
    Some(Position::new(line, character))
}

/// 输入框光标的字符下标：`TextareaState::cursor` 给的是 UTF-8 字节偏移，而
/// `@` / `/` 的定位（见 [`chat::mention_query_at`]）按字符算。
///
/// 光标落在多字节字符中间（输入法组字）或越界时退到最近的字符边界，不 panic。
pub(crate) fn caret_char_index(cursor_bytes: usize, text: &str) -> usize {
    let mut end = cursor_bytes.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].chars().count()
}

/// `caret`（字符下标）在输入框里对应的行列位置，用于把光标放回句中而不是末尾
/// （`set_cursor_position` 要的是行 / 列）。
pub(crate) fn caret_position_at(text: &str, caret: usize) -> Position {
    let before: String = text.chars().take(caret).collect();
    let line = before.matches('\n').count() as u32;
    let character = before.rsplit('\n').next().unwrap_or_default().chars().count() as u32;
    Position::new(line, character)
}

/// Swap the composer between conversations: `typed` is what the composer holds
/// right now for the conversation `owner` points at. It is stashed as that
/// conversation's draft and the draft of `active` is returned for display, so
/// unsent text never leaks into another chat. Whitespace-only text leaves no
/// draft behind. Switching to the conversation the composer already belongs to
/// changes nothing.
pub(crate) fn swap_composer_draft(
    drafts: &mut HashMap<String, String>,
    owner: &mut Option<String>,
    active: Option<String>,
    typed: &str,
) -> String {
    if *owner == active {
        return typed.to_string();
    }
    if let Some(previous) = std::mem::replace(owner, active.clone()) {
        if typed.trim().is_empty() {
            drafts.remove(&previous);
        } else {
            drafts.insert(previous, typed.to_string());
        }
    }
    active
        .as_deref()
        .and_then(|id| drafts.get(id).cloned())
        .unwrap_or_default()
}

/// Conversations that are executing right now, i.e. exactly the rows whose
/// chat-list icon spins: a turn in flight, or a failed turn whose automatic
/// retry is counting down.
pub(crate) fn executing_chat_ids(
    responding: &HashSet<String>,
    retry: &HashMap<String, RetryState>,
) -> Vec<String> {
    let mut ids: Vec<String> = responding.iter().cloned().collect();
    ids.extend(
        retry
            .iter()
            .filter(|(_, state)| retry_counting_down(state))
            .map(|(id, _)| id.clone()),
    );
    ids.sort();
    ids.dedup();
    ids
}

/// Titles of `ids`, in the order the sidebar chat list shows them: project
/// order, then conversation order inside each project.
pub(crate) fn titles_in_chat_list_order(store: &chat::ChatStore, ids: &[String]) -> Vec<String> {
    store
        .projects
        .iter()
        .flat_map(|project| project.conversations.iter())
        .filter(|conv| ids.iter().any(|id| id == &conv.id))
        .map(|conv| conv.title.clone())
        .collect()
}

/// Sidebar expansion (`chat_expanded`, the "更多" groups) after a conversation
/// switch: opening a different chat folds every expanded group back to the
/// default preview. The group of the chat just opened stays expanded when that
/// chat sits past the preview limit — collapsing it would hide the row the
/// user just selected.
pub(crate) fn folded_expanded_groups(
    expanded: &mut HashSet<String>,
    switched: bool,
    next_project: &str,
    next_hidden_by_preview: bool,
) {
    if switched {
        expanded.clear();
    }
    if next_hidden_by_preview {
        expanded.insert(next_project.to_string());
    }
}

impl App {
    pub(crate) fn active_conversation(&self) -> Option<&Conversation> {
        let id = self.chat.active_conversation.as_deref()?;
        self.chat.conversation(id)
    }

    pub(crate) fn active_conversation_mut(&mut self) -> Option<&mut Conversation> {
        let id = self.chat.active_conversation.clone()?;
        self.chat.conversation_mut(&id)
    }

    /// Toggle the per-conversation stats panel.
    pub(crate) fn toggle_chat_stats(&mut self, cx: &mut Context<Self>) {
        self.chat_stats_open = !self.chat_stats_open;
        cx.notify();
    }

    /// 输入框上边缘把手的拖动：按指针的上下位移改输入框的最小行数（1..=30 行），
    /// 内容变多时输入框照样自动长高。松手后由 [`Self::finish_composer_drag`] 写回 prefs。
    pub(crate) fn drag_composer_rows(&mut self, pointer_y: f32, cx: &mut Context<Self>) {
        let Some(last_y) = self.composer_drag_y.replace(pointer_y) else {
            // 拖动的第一帧：只记下起点，行数不变。
            return;
        };
        // 行高按输入框的字号估算（12.5px 的字，一行约 19px）。
        const ROW_PX: f32 = 19.;
        // 往上拖 = 变高。
        let delta = (last_y - pointer_y) / ROW_PX;
        if delta.abs() < 0.01 {
            return;
        }
        let rows = (self.prefs.chat_composer_rows + delta)
            .clamp(prefs::COMPOSER_ROWS_MIN as f32, prefs::COMPOSER_ROWS_MAX as f32);
        let before = self.prefs.chat_composer_rows.round() as usize;
        self.prefs.chat_composer_rows = rows;
        let after = rows.round() as usize;
        if after == before {
            return;
        }
        self.apply_composer_rows(after, cx);
    }

    /// 松手：把拖到的输入框高度写回 prefs.json，重启后仍是这个高度。
    pub(crate) fn finish_composer_drag(&mut self) {
        if self.composer_drag_y.take().is_none() {
            return;
        }
        let _ = prefs::save_prefs(&self.prefs);
    }

    /// 把输入框的最小行数落到输入框 state 上（`auto_grow(min, max)`，上限至少 10 行）。
    pub(crate) fn apply_composer_rows(&mut self, rows: usize, cx: &mut Context<Self>) {
        let rows = rows.clamp(prefs::COMPOSER_ROWS_MIN, prefs::COMPOSER_ROWS_MAX);
        self.ws
            .ai_input
            .update(cx, |state, cx| state.set_auto_grow(rows, rows.max(10), cx));
        cx.notify();
    }

    /// Estimate the request context split (system prompt + tool definitions +
    /// history) of a conversation.
    ///
    /// Memoized: the estimate rebuilds the whole request (system prompt,
    /// history JSON, tool definitions) and counts its tokens, so it costs
    /// O(conversation). The chat view asks for it on every frame — every
    /// keystroke, every scroll tick, every streaming frame — so recomputing it
    /// each time made a long conversation crawl.
    pub(crate) fn estimate_conversation_context(
        &self,
        conversation_id: &str,
    ) -> Option<chat::ContextEstimate> {
        let conv = self.chat.conversation(conversation_id)?;
        let (root_label, prompt_root) = self.conversation_prompt_root(conversation_id);
        let project_context = self.memory_prompt_context(conversation_id);
        let key = context_estimate_key(conv, &root_label, &project_context, prompt_root.as_deref());
        if let Some(hit) = CONTEXT_ESTIMATE_CACHE.with(|cache| {
            cache
                .borrow()
                .as_ref()
                .filter(|(cached, _)| *cached == key)
                .map(|(_, estimate)| *estimate)
        }) {
            return Some(hit);
        }
        let permission = conv.permission.effective(conv.mode);
        let agent = conv
            .agent_id
            .as_deref()
            .and_then(|id| self.prefs.agent(id).cloned());
        let allowed = self.agent_allowed_tools(&conv.id);
        let tools = crate::agent::agent_tool_definitions_filtered(
            permission,
            conv.mode,
            allowed.as_deref(),
        );
        let roster = self.roster_of_conversation(&conv.id);
        let artifacts_label = self.conversation_artifacts_label(&conv.id);
        let messages = build_agent_messages_excluding_with_agent(
            conv,
            roster,
            &root_label,
            None,
            &project_context,
            artifacts_label.as_deref(),
            prompt_root.as_deref(),
            agent.as_ref(),
        );
        let breakdown = chat::estimate_messages_tokens(&messages, &tools);
        let estimate = chat::ContextEstimate {
            total: breakdown.total(),
            breakdown,
        };
        CONTEXT_ESTIMATE_CACHE.with(|cache| {
            *cache.borrow_mut() = Some((key, estimate));
        });
        Some(estimate)
    }

    /// Ensure the active workspace has a project and an active conversation.
    pub(crate) fn ensure_active_conversation(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let target = self.ws.target();
        let key = target.project_key();
        let title = self.ws.title.clone();
        let now = chat::now_ms();
        // 在当前工作目录里发消息 / 新建对话，等于主动重新打开一个删掉过的项目：
        // 清掉删除记录，项目条目照常建回来。
        self.chat.revive_project(&key);
        let project_index = match &self.ws.remote {
            Some(remote) => self.chat.ensure_remote_project(
                &key,
                &title,
                chat::RemoteProjectRef {
                    host_name: remote.host_name.clone(),
                    dir: remote.dir.clone(),
                },
                now,
            ),
            None => self.chat.ensure_project(&key, &title, now),
        };
        self.active_project = key;
        if let Some(project) = self.chat.projects.get(project_index) {
            if let Some(id) = project.latest_conversation_id() {
                self.chat.set_active_conversation(&id);
                self.sync_chat_draft(window, cx);
                return Some(id);
            }
        }
        let (name, path) = match self.chat.projects.get(project_index) {
            Some(project) => (project.name.clone(), project.path.clone()),
            None => return None,
        };
        let welcome = vec![AiMessage::ai(crate::trf!("项目「{name}」已创建。\n工作目录：{path}\n描述需求即可开始；需求不明确时我会先向你确认。", "Project {name} created.\nWorking directory: {path}\nDescribe your request to start; if anything is ambiguous I will confirm with you first."))];
        let (permission, mode) = self.project_chat_defaults(project_index);
        let id = self.chat.create_conversation(
            project_index,
            crate::ui::i18n::tr("新对话", "New Chat"),
            permission,
            mode,
            welcome,
            now,
        );
        self.chat.set_active_conversation(&id);
        self.seed_onboarding_skills(&id, cx);
        self.sync_chat_draft(window, cx);
        Some(id)
    }

    pub(crate) fn send_ai_message(&mut self, raw: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = raw.trim().to_string();
        // 只带附件不写字也能发（图配一句话很常见，纯截图也有）。
        if text.is_empty() && self.pending_attachments().is_empty() {
            return;
        }
        // Keep the composer focused so the caret stays visible while waiting.
        self.ws
            .ai_input
            .update(cx, |state, cx| state.focus(window, cx));
        if self.active_conversation().is_none() {
            self.ensure_active_conversation(window, cx);
        }
        let Some(conversation_id) = self.chat.active_conversation.clone() else {
            return;
        };
        // 远端开发（SSH 工作区）：本地附件远端读不到，要先传上远端主机才发得出去，
        // 还没传完的这条消息先排队，传完自动接着发（见 `app/attachments.rs`）。
        if self.defer_until_attachments_uploaded(&conversation_id, &text, window, cx) {
            return;
        }
        // 输入框里还没发出去的附件：随这条消息快照进消息，发完输入框里的附件条清空
        //（磁盘上那份拷贝留给消息）。
        let attachments = self
            .chat_attachments
            .remove(&conversation_id)
            .unwrap_or_default();
        // The text left the composer for good: it is no longer a draft of this
        // chat, so switching away and back must not bring it up again.
        self.chat_drafts.remove(&conversation_id);
        self.mark_drafts_dirty(cx);
        let now = chat::now_ms();
        // A new request supersedes a pending write confirmation in this chat.
        if self.pending_writes.remove(&conversation_id).is_some() {
            if let Some(conv) = self.chat.conversation_mut(&conversation_id) {
                conv.resolve_pending_confirmations(crate::ui::i18n::tr(
                    "已跳过（继续输入新需求）",
                    "Skipped (sent a new request)",
                ));
                conv.messages.push(AiMessage::ai(
                    crate::ui::i18n::tr(
                        "已跳过上次未确认的操作。",
                        "Skipped the unconfirmed action.",
                    ),
                ));
            }
        }
        // A new request also supersedes a pending requirement confirmation.
        if self.pending_question.remove(&conversation_id).is_some() {
            if let Some(conv) = self.chat.conversation_mut(&conversation_id) {
                conv.resolve_pending_confirmations(crate::ui::i18n::tr(
                    "已跳过（继续输入新需求）",
                    "Skipped (sent a new request)",
                ));
                conv.messages.push(AiMessage::ai(
                    crate::ui::i18n::tr(
                        "已跳过上次未确认的需求。",
                        "Skipped the unconfirmed requirement confirmation.",
                    ),
                ));
            }
        }
        // Sending while the model is still streaming interrupts the running
        // turn instead of making the user wait for it to finish.
        if self.chat_responding.contains(&conversation_id) {
            self.interrupt_conversation(&conversation_id, None);
        }
        // An open inline editor is abandoned by a brand new request.
        self.chat_edit = None;
        // A new request supersedes any pending automatic retry in this chat.
        self.chat_retry.remove(&conversation_id);
        // 输入框上方勾选的需求 / 待办：发送这一刻快照进这条消息（之后改项目里的
        // 条目不影响已发出的消息），并把勾选清空。
        let picked = self
            .chat
            .conversation(&conversation_id)
            .map(|conv| conv.picked_items.clone())
            .unwrap_or_default();
        let snapshots = self
            .chat
            .find_conversation_project(&conversation_id)
            .and_then(|key| self.chat.project(&key))
            .map(|project| project.picked_item_snapshots(&picked))
            .unwrap_or_default();
        if let Some(conv) = self.chat.conversation_mut(&conversation_id) {
            let mut message = AiMessage::user_request(&text);
            message.items = snapshots;
            message.attachments = attachments;
            conv.messages.push(message);
            conv.picked_items.clear();
            conv.updated_at = now;
            // 已归档的对话又来了新消息：取消归档，让它回到聊天列表里。
            conv.unarchive();
        }
        self.resolve_message_skill_refs(&conversation_id);
        self.chat_other_target = None;
        self.confirm_menu = None;
        self.chat_tray = None;
        self.dev_notice = None;
        self.dispatch_turn(conversation_id, window, cx);
    }

    /// Send the conversation's last user request to the model: build the
    /// history, launch the background turn and (while the chat still carries a
    /// placeholder title) ask the model for one. Used both by a brand new
    /// message and by an edited message that is sent again.
    pub(crate) fn dispatch_turn(
        &mut self,
        conversation_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = chat::now_ms();
        // 这条对话选的是外部 CLI 智能体：不走模型循环，直接把消息交给本机进程。
        if let Some(agent) = self
            .conversation_agent(&conversation_id)
            .filter(|agent| agent.kind == crate::core::prefs::AgentKind::Cli)
        {
            self.dispatch_cli_turn(conversation_id, agent, window, cx);
            return;
        }
        let agent_for_prompt = self.conversation_agent(&conversation_id).filter(|agent| {
            agent.kind == crate::core::prefs::AgentKind::Model
        });
        let config = self.model_config_for_conversation(&conversation_id);
        let Some(config) = config else {
            self.chat_retry.remove(&conversation_id);
            if let Some(conv) = self.chat.conversation_mut(&conversation_id) {
                // No model available to name the chat: keep the first-line
                // fallback title so the conversation is still identifiable.
                if conv.title_is_placeholder() {
                    if let Some(text) = last_user_text(conv) {
                        conv.title = chat::title_from_text(&text);
                    }
                }
                conv.updated_at = now;
                conv.messages.push(AiMessage::ai(crate::ui::i18n::tr(
                    "尚未配置可用的大模型 API（设置 → 大模型 API）。请先配置 API Key，我会在理解需求后按需向你确认。",
                    "No usable model API is configured (Settings → Model API). Configure an API key first; I will confirm requirements with you only when needed.",
                )));
            }
            self.chat_other_target = None;
            self.confirm_menu = None;
            self.chat_tray = None;
            self.dev_notice = Some(
                crate::ui::i18n::tr(
                    "尚未配置可用的大模型 API（设置 → 大模型 API）。",
                    "No usable model API is configured (Settings → Model API).",
                )
                .to_string(),
            );
            self.mark_chat_dirty(cx);
            cx.notify();
            return;
        };
        let target = self.conversation_workspace_target(&conversation_id);
        // 首条消息常常只是一句「hi」：那时拿不到话题，标题先留着占位名，等用户
        // 说到正题再推（`title_source` 跳过寒暄，把后面几句一起带上）。
        let title_text = self
            .chat
            .conversation(&conversation_id)
            .and_then(chat::title_source)
            .unwrap_or_default();
        let provisional_title = chat::title_from_text(&title_text);
        // Project memory + AI team of the owning project go into the prompt.
        // 未绑定项目的对话没有项目上下文；工作目录是它自己的临时目录（见
        // `conversation_prompt_root`）。
        let project_context = self.memory_prompt_context(&conversation_id);
        let (root_label, prompt_root) = self.conversation_prompt_root(&conversation_id);
        let artifacts_label = self.conversation_artifacts_label(&conversation_id);
        // 这条对话所属项目的员工名单（员工是项目级的数据）。
        let roster = self.roster_of_conversation(&conversation_id).to_vec();
        let (permission, mode, messages, needs_auto_title) = {
            let Some(conv) = self.chat.conversation_mut(&conversation_id) else {
                return;
            };
            // Requests whose earlier turn was stopped are dispatched again
            // together with the new message, so they count another attempt.
            // The brand new request is the last message and was already
            // counted when it was created.
            let pending: Vec<usize> = conv.pending_user_requests();
            let last = conv.messages.len().saturating_sub(1);
            for index in pending {
                if index < last {
                    conv.messages[index].bump_attempts();
                }
            }
            let needs_auto_title = !title_text.trim().is_empty()
                && conv.accepts_auto_title(&provisional_title);
            if needs_auto_title && conv.title_is_placeholder() {
                // Shown until the model returns a real title. 已经有一版临时标题时
                // 不覆盖成占位符 —— 免得每轮都闪一下「生成标题中…」。
                conv.title = chat::title_pending();
            }
            conv.updated_at = now;
            let permission = conv.permission;
            let mode = conv.mode;
            let messages = build_agent_messages_with_agent(
                conv,
                &roster,
                &root_label,
                &project_context,
                artifacts_label.as_deref(),
                prompt_root.as_deref(),
                agent_for_prompt.as_ref(),
            );
            (permission, mode, messages, needs_auto_title)
        };
        self.chat_other_target = None;
        self.confirm_menu = None;
        self.chat_tray = None;
        self.dev_notice = None;
        self.mark_chat_dirty(cx);
        let title_config = config.clone();
        self.start_agent_turn(
            conversation_id.clone(),
            config,
            target,
            permission,
            mode,
            messages,
            window,
            cx,
        );
        if needs_auto_title {
            self.spawn_auto_title(
                conversation_id,
                title_config,
                title_text,
                provisional_title,
                window,
                cx,
            );
        }
    }

    /// Rewrite the latest sent user message and send it to the model again.
    /// The message keeps its position in the transcript, the attempt counter
    /// goes up and any reply that already followed it is dropped.
    pub(crate) fn submit_edit_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.chat_edit.clone() else {
            return;
        };
        let text = self.chat_edit_input.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        let now = chat::now_ms();
        let Some(conv) = self.chat.conversation_mut(&target.conversation_id) else {
            self.chat_edit = None;
            cx.notify();
            return;
        };
        if !conv.edit_user_message(target.message_index, &text, now) {
            return;
        }
        let conversation_id = target.conversation_id;
        self.chat_edit = None;
        self.chat_edit_input
            .update(cx, |state, cx| state.set_value(String::new(), window, cx));
        // Hand the caret back to the composer once the edit is on its way.
        self.ws
            .ai_input
            .update(cx, |state, cx| state.focus(window, cx));
        // The edited request supersedes a running turn and any pending retry.
        if self.chat_responding.contains(&conversation_id) {
            self.interrupt_conversation(&conversation_id, None);
        }
        self.chat_retry.remove(&conversation_id);
        self.chat_other_target = None;
        self.confirm_menu = None;
        self.chat_tray = None;
        self.dev_notice = None;
        self.dispatch_turn(conversation_id, window, cx);
    }

    /// Open the inline editor on a user message, prefilled with its text. Only
    /// the latest request is editable: re-sending an earlier one would discard
    /// every message that followed it.
    pub(crate) fn begin_edit_message(
        &mut self,
        message_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(conversation_id) = self.chat.active_conversation.clone() else {
            return;
        };
        if self.chat_responding.contains(&conversation_id) {
            return;
        }
        let Some(conv) = self.chat.conversation(&conversation_id) else {
            return;
        };
        let latest_user = conv
            .messages
            .iter()
            .rposition(|msg| msg.role == Role::User);
        if latest_user != Some(message_index) {
            return;
        }
        let Some(msg) = conv.messages.get(message_index).cloned() else {
            return;
        };
        self.chat_edit = Some(ChatEditTarget {
            conversation_id,
            message_index,
        });
        self.chat_edit_input.update(cx, |state, cx| {
            state.set_value(msg.text.clone(), window, cx);
            state.focus(window, cx);
        });
        cx.notify();
    }

    /// Close the inline editor without sending anything.
    pub(crate) fn cancel_edit_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.chat_edit.take().is_none() {
            return;
        }
        self.chat_edit_input
            .update(cx, |state, cx| state.set_value(String::new(), window, cx));
        self.ws
            .ai_input
            .update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    /// Copy `text` to the clipboard and flash the "已复制" label on the copy
    /// chip `key` for a moment. Clicking a copy chip used to be completely
    /// silent, which made it feel like the click did nothing.
    pub(crate) fn copy_with_feedback(
        &mut self,
        key: impl Into<String>,
        text: String,
        cx: &mut Context<Self>,
    ) {
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
        self.flash_chip(key, cx);
    }

    /// 让 chip `key` 亮一下它的结果文案（「已复制」「已添加」这类），过一会儿自己
    /// 熄灭。与 [`Self::copy_with_feedback`] 共用一个闪光槽，但不碰剪贴板 —— 那些
    /// 有结果反馈、却没往剪贴板写东西的动作（例如「添加到对话」）用它。
    pub(crate) fn flash_chip(&mut self, key: impl Into<String>, cx: &mut Context<Self>) {
        let seq = crate::chat::live::mark_chip_copied(&key.into());
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(COPIED_FLASH_MS))
                .await;
            // A newer click owns the label now; leave its state alone.
            if crate::chat::live::clear_chip_copied(seq) {
                let _ = this.update(cx, |_, cx| cx.notify());
            }
        })
        .detach();
        cx.notify();
    }

    /// Mark the conversation store as changed and arm a debounced save.
    ///
    /// `chat_store.json` can be well over 10MB, so serialising and writing it
    /// on every edit — 60+ call sites, some inside the streaming loop — blocked
    /// the UI thread for tens of milliseconds at a time. Instead the flag is
    /// set here, at most one debounce timer is in flight, and the actual write
    /// happens once on a background thread after the edits stop.
    pub(crate) fn mark_chat_dirty(&mut self, cx: &mut Context<Self>) {
        self.chat_save_dirty = true;
        if self.chat_save_timer_active {
            return;
        }
        self.chat_save_timer_active = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(CHAT_SAVE_DEBOUNCE_MS))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.chat_save_timer_active = false;
                this.flush_chat_save(cx);
            });
        })
        .detach();
    }

    /// Write the conversation store to disk (on a background thread) if it has
    /// unsaved changes. A failed write leaves the store dirty so the next
    /// change retries it.
    pub(crate) fn flush_chat_save(&mut self, cx: &mut Context<Self>) {
        if !self.chat_save_dirty {
            return;
        }
        self.chat_save_dirty = false;
        // Ephemeral runs (the offscreen snapshot harness) must never replace
        // the user's real conversation history.
        if crate::core::prefs::is_ephemeral() {
            return;
        }
        // Serialise into the reusable buffer instead of deep-cloning the store
        // for a background thread: a clone of a >10MB store is tens of
        // thousands of small string allocations every save, and the freed
        // pages stayed in the allocator for the rest of the session. Only the
        // write (and the temp-file rename) happens off the UI thread now.
        let mut buf = std::mem::take(&mut self.chat_save_buf);
        if let Err(err) = chat::encode_store_into(&mut buf, &self.chat) {
            eprintln!(
                "{}",
                crate::trf!(
                    "aiapp: 保存对话记录失败：{err}",
                    "aiapp: failed to save the conversation store: {err}",
                    err = err
                )
            );
            self.chat_save_buf = buf;
            // Keep the store dirty so the next change retries the write
            // instead of losing the edits silently.
            self.chat_save_dirty = true;
            return;
        }
        let path = chat::store_path();
        let task = cx.background_spawn(async move {
            let written = chat::write_encoded_store(&path, &buf);
            (written, buf)
        });
        cx.spawn(async move |this, cx| {
            let (written, buf) = task.await;
            let _ = this.update(cx, |this, _| {
                // Keep the buffer (and its capacity) for the next save.
                this.chat_save_buf = buf;
                if let Err(err) = written {
                    eprintln!(
                        "{}",
                        crate::trf!(
                            "aiapp: 保存对话记录失败：{err}",
                            "aiapp: failed to save the conversation store: {err}",
                            err = err
                        )
                    );
                    // Keep the store dirty so the next change retries the
                    // write instead of losing the edits silently.
                    this.chat_save_dirty = true;
                }
            });
        })
        .detach();
    }

    /// 输入框内容变了（`ai_input` 的观察者回调）：把这条对话正在写的文字记进
    /// `chat_drafts`，并去抖写 `drafts.json`，重启后能接着写。
    ///
    /// 观察者会因光标闪烁等原因被频繁唤醒，所以先比对内容：没变就直接返回，
    /// 不分配也不写盘。
    pub(crate) fn note_composer_draft(&mut self, cx: &mut Context<Self>) {
        let Some(owner) = self.chat_draft_owner.clone() else {
            return;
        };
        let typed = self.ws.ai_input.read(cx).value().to_string();
        let unchanged = match self.chat_drafts.get(&owner) {
            Some(existing) => existing == &typed,
            None => typed.trim().is_empty(),
        };
        if unchanged {
            return;
        }
        if typed.trim().is_empty() {
            self.chat_drafts.remove(&owner);
        } else {
            self.chat_drafts.insert(owner, typed);
        }
        self.mark_drafts_dirty(cx);
    }

    /// 草稿有改动：arm 一个去抖写盘（`drafts.json` 很小，但 typing 时每按一个键
    /// 都写一次没必要，和 `mark_chat_dirty` 同一套节奏）。
    pub(crate) fn mark_drafts_dirty(&mut self, cx: &mut Context<Self>) {
        self.drafts_dirty = true;
        if self.drafts_save_active {
            return;
        }
        self.drafts_save_active = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(DRAFTS_SAVE_DEBOUNCE_MS))
                .await;
            let _ = this.update(cx, |this, _| {
                this.drafts_save_active = false;
                this.flush_drafts_save();
            });
        })
        .detach();
    }

    /// 把草稿写上盘（有改动才写）。写失败保持 dirty，下次改动再试。
    pub(crate) fn flush_drafts_save(&mut self) {
        if !self.drafts_dirty {
            return;
        }
        self.drafts_dirty = false;
        if let Err(err) = chat::save_drafts(&self.chat_drafts) {
            self.drafts_dirty = true;
            eprintln!(
                "{}",
                crate::trf!(
                    "aiapp: 保存输入框草稿失败：{err}",
                    "aiapp: failed to save composer drafts: {err}",
                    err = err
                )
            );
        }
    }

    /// Ask the model for a short conversation title in the background and
    /// apply it once it arrives. The "生成标题中…" placeholder stays in place
    /// until then; if the request fails the first line of the request is used
    /// as the fallback title.
    pub(crate) fn spawn_auto_title(
        &mut self,
        conversation_id: String,
        config: ModelConfig,
        title_text: String,
        provisional: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            let generated = cx
                .background_spawn(async move {
                    crate::agent::generate_title(&config, &title_text)
                })
                .await;
            let (title, auto) = match generated {
                Ok(title) => (title, true),
                Err(_) => (provisional.clone(), false),
            };
            let _ = this.update_in(cx, move |this, _window, cx| {
                let Some(conv) = this.chat.conversation_mut(&conversation_id) else {
                    return;
                };
                if !conv.accepts_auto_title(&provisional) {
                    return;
                }
                conv.title = title;
                conv.title_auto = auto;
                this.mark_chat_dirty(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// The project that owns `conversation_id`, if any.
    pub(crate) fn conversation_project(&self, conversation_id: &str) -> Option<&chat::Project> {
        self.chat
            .find_conversation_project(conversation_id)
            .and_then(|key| self.chat.projects.iter().find(|p| p.path == key))
    }

    /// Publish the set of conversations that currently run a turn into the
    /// workspace gate (see [`crate::workspace::project_gate`]).
    ///
    /// The tool layer runs on a background thread and cannot see `App`, so the
    /// edit lease needs this process-wide mirror: only a conversation that is
    /// *still running* counts as "currently editing that file", while a chat
    /// that already finished its turn leaves the file free again. Call it after
    /// every insert / remove on `chat_responding`.
    pub(crate) fn publish_active_chats(&self) {
        crate::workspace::project_gate::set_active_scopes(
            self.chat_responding.iter().cloned(),
        );
    }

    /// Whether the chat page of `conversation_id` is on screen right now, i.e.
    /// the developer shell shows the workbench chat with that conversation.
    ///
    /// 代码页的对话在右侧对话列里：整列收起（或没停在对话页）就算没在看 —— 否则
    /// 盯着输出看的时候，回复结束会被误标绿点、还弹一次提示音。
    pub(crate) fn conversation_on_screen(&self, conversation_id: &str) -> bool {
        if self.screen != Screen::Developer
            || self.dev_tab != DevTab::Workbench
            || self.chat.active_conversation.as_deref() != Some(conversation_id)
        {
            return false;
        }
        self.ide_chat_col_open
    }

    /// Flag a conversation whose reply just finished, so the chat list shows a
    /// green dot. Nothing is flagged while the user is looking at that chat.
    pub(crate) fn flag_finished_conversation(&mut self, conversation_id: &str) {
        if self.conversation_on_screen(conversation_id) {
            return;
        }
        self.chat.mark_conversation_unread(conversation_id);
    }

    /// 一个任务（对话回合）结束时提醒用户：提示音 + 系统通知（macOS 另外弹一下
    /// Dock 图标）。窗口在前台、而且用户正看着这条对话时不打扰；切走了 / 在看别的
    /// 对话 / 应用在后台时提醒一次。两个开关都在设置里（`prefs.json` 也能改）。
    pub(crate) fn alert_task_finished(
        &self,
        conversation_id: &str,
        alert: crate::core::notify::TaskAlert,
        window: &Window,
    ) {
        let sound = self.prefs.task_done_sound;
        let banner = self.prefs.task_done_notification;
        if !sound && !banner {
            return;
        }
        if window.is_window_active() && self.conversation_visible(conversation_id) {
            return;
        }
        let title = self
            .chat
            .conversation(conversation_id)
            .map(|conv| conv.title.clone())
            .unwrap_or_default();
        crate::core::notify::task_finished(alert, &title, sound, banner);
        crate::core::notify::bounce_dock_icon();
    }

    /// 这条对话此刻是否真的显示在屏幕上：开发者工作台的对话页，或者普通模式的
    /// 生成页（普通模式的主页面就是当前对话）。
    pub(crate) fn conversation_visible(&self, conversation_id: &str) -> bool {
        if self.conversation_on_screen(conversation_id) {
            return true;
        }
        matches!(self.screen, Screen::Normal)
            && self.normal_nav == NormalNav::Generate
            && self.chat.active_conversation.as_deref() == Some(conversation_id)
    }

    /// Clear the green dot of the active conversation: it is being viewed.
    /// Called while rendering the chat page so returning from another tab (or
    /// clicking back into the conversation) removes the dot right away.
    pub(crate) fn clear_active_conversation_unread(&mut self, cx: &mut Context<Self>) {
        let Some(conversation_id) = self.chat.active_conversation.clone() else {
            return;
        };
        if self.chat.mark_conversation_read(&conversation_id) {
            self.mark_chat_dirty(cx);
        }
    }

    /// Whether any conversation is executing right now (a spinner is shown for
    /// it in the chat list).
    pub(crate) fn has_running_chat_turn(&self) -> bool {
        !self.chat_responding.is_empty()
            || self.chat_retry.values().any(retry_counting_down)
    }

    /// Titles of the executing conversations, in the order the chat list shows
    /// them (project order, then conversation order inside the project).
    pub(crate) fn running_conversation_titles(&self) -> Vec<String> {
        let ids = executing_chat_ids(&self.chat_responding, &self.chat_retry);
        titles_in_chat_list_order(&self.chat, &ids)
    }

    /// A window close was requested. While a conversation is still executing,
    /// keep the window open and raise the confirmation dialog instead: closing
    /// would kill the turn (and its in-flight edits) mid-way.
    ///
    /// Returns whether the close was held back.
    pub(crate) fn request_close_confirm(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.has_running_chat_turn() {
            return false;
        }
        if !self.quit_confirm {
            self.quit_confirm = true;
            // The dialog owns the keyboard while it is up (Esc = cancel).
            window.focus(&self.quit_confirm_focus, cx);
            cx.notify();
        }
        true
    }

    /// Whether the close-confirmation dialog should be on screen. The warning
    /// only makes sense while something is still executing, so it dismisses
    /// itself once the last running conversation finishes.
    pub(crate) fn quit_confirm_visible(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.quit_confirm && !self.has_running_chat_turn() {
            self.quit_confirm = false;
            // The dialog held the keyboard: hand it back to the composer.
            if self.screen == Screen::Developer {
                self.focus_chat_input(window, cx);
            }
        }
        self.quit_confirm
    }

    /// "关闭客户端" of the close confirmation: really quit the app.
    pub(crate) fn confirm_quit(&mut self, cx: &mut Context<Self>) {
        self.quit_confirm = false;
        cx.quit();
    }

    /// "取消" of the close confirmation: stay in the app, the executing turns
    /// keep running.
    pub(crate) fn cancel_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.quit_confirm = false;
        // Hand the keyboard back to the composer: the dialog took the focus.
        if self.screen == Screen::Developer {
            self.focus_chat_input(window, cx);
        } else {
            cx.notify();
        }
    }

    /// Point the composer at the draft of the conversation that is now active,
    /// stashing the text typed for the conversation being left. Every path that
    /// changes `chat.active_conversation` calls this, so a half-written message
    /// stays with its own chat instead of leaking into the next one. Unsent
    /// drafts live in memory only; nothing is written to the chat store.
    pub(crate) fn sync_chat_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let active = self.chat.active_conversation.clone();
        if self.chat_draft_owner == active {
            return;
        }
        let typed = self.ws.ai_input.read(cx).value().to_string();
        let draft = swap_composer_draft(
            &mut self.chat_drafts,
            &mut self.chat_draft_owner,
            active,
            &typed,
        );
        let caret = draft_caret_position(&draft);
        self.ws.ai_input.update(cx, |state, cx| {
            state.set_value(draft, window, cx);
            if let Some(caret) = caret {
                state.set_cursor_position(caret, window, cx);
            }
        });
        self.mark_drafts_dirty(cx);
    }

    /// Put keyboard focus on the chat composer so its blinking caret is
    /// visible as soon as a conversation is opened (or a message is sent).
    pub(crate) fn focus_chat_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ws
            .ai_input
            .update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    /// 切换这条对话的能力（创意设计 / 代码编辑 / 普通）：自动捆绑该能力合适的
    /// 技能与连接器，并进入对应的对话工作面（设计 → 设计稿预览，代码 → 开发者
    /// 工作台，普通 → 对话）。
    pub(crate) fn set_capability(
        &mut self,
        capability: chat::Capability,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 没有工作目录的对话：「代码编辑」要读写工作区文件，先选一个工作区再选。
        if matches!(capability, chat::Capability::Code)
            && self
                .chat
                .active_conversation
                .as_deref()
                .is_some_and(|id| !self.conversation_has_workspace(id))
        {
            self.dev_notice = Some(crate::ui::i18n::tr(
                "这条对话还没有工作区：先在输入框左下角「选择工作区」里选一个文件夹，再选代码编辑。",
                "This chat has no workspace yet: pick a folder from the workspace menu at the bottom left of the composer before picking code editing.",
            ).to_string());
            cx.notify();
            return;
        }
        let now = chat::now_ms();
        let mut changed = false;
        if let Some(conv) = self.active_conversation_mut() {
            if conv.capability != capability {
                conv.set_capability(capability);
                conv.updated_at = now;
                changed = true;
            }
        }
        self.chat_tray = None;
        self.chat_picker = None;
        if changed {
            self.mark_chat_dirty(cx);
        }
        // 选完能力就进对应的工作面（哪怕这条对话本来就挂着这个能力）。
        self.enter_capability_surface(capability, window, cx);
        cx.notify();
    }

    /// 进入能力对应的对话工作面：设计 → 打开设计稿效果（最新的一张 html 预览页，
    /// 还没有稿子就切到侧边栏浏览器的产物列表）；代码 → 开发者工作台；普通 → 对话。
    pub(crate) fn enter_capability_surface(
        &mut self,
        capability: chat::Capability,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match capability {
            chat::Capability::Design => {
                if self.screen == Screen::Developer {
                    self.dev_tab = DevTab::Workbench;
                }
                if let Some(name) = self.latest_design_preview() {
                    self.open_browser_artifact(&name, window, cx);
                } else {
                    // 还没有设计稿：只把产物清单扫一遍，对话页的产物面板会列出它。
                    self.refresh_browser_lists(cx);
                }
            }
            chat::Capability::Code => {
                if self.screen == Screen::Developer {
                    self.dev_tab = DevTab::Workbench;
                }
            }
            chat::Capability::Plain => {
                if self.screen == Screen::Developer {
                    self.dev_tab = DevTab::Workbench;
                }
            }
        }
    }

    /// 当前对话的产物目录里最新的一张 html 预览页（设计稿的效果页）。
    fn latest_design_preview(&self) -> Option<String> {
        let dir = preview::drafts::draft_dir(&self.active_workspace_target())?;

        preview::drafts::preview_slots(&dir)
            .into_iter()
            .filter(|slot| slot.name.to_ascii_lowercase().ends_with(".html"))
            .max_by_key(|slot| slot.mtime_ns)
            .map(|slot| slot.name)
    }

    /// 勾上 / 取消这条对话的一项技能（技能下拉里的开关）：内置规则与全局技能库
    /// （`~/.aiapp/skills/`）里扫出来的技能都按 id 走同一条路。
    pub(crate) fn toggle_chat_skill(&mut self, id: &str, cx: &mut Context<Self>) {
        let now = chat::now_ms();
        if let Some(conv) = self.active_conversation_mut() {
            conv.toggle_skill(id);
            conv.updated_at = now;
        }
        self.mark_chat_dirty(cx);
        cx.notify();
    }

    /// 挂上 / 摘掉这条对话的一个外部服务（见 [`chat::CONNECTORS`]）。连接器面板里的
    /// 开关就是它：没连上的连接器挂不上（面板上那行给的是「去连接」）。
    pub(crate) fn toggle_chat_connector(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.prefs.connector_connected(id) {
            return;
        }
        let now = chat::now_ms();
        if let Some(conv) = self.active_conversation_mut() {
            conv.toggle_connector(id);
            conv.updated_at = now;
        }
        self.mark_chat_dirty(cx);
        cx.notify();
    }

    /// 当前工作区根（远程 / 空工作区返回 `None`：读不到项目配置）。
    pub(crate) fn local_project_root(&self) -> Option<std::path::PathBuf> {
        if self.ws.remote.is_some() || self.ws.root.as_os_str().is_empty() {
            return None;
        }
        Some(self.ws.root.clone())
    }

    /// 技能解析用的当前项目 key：本地项目是它的根目录，远程项目是 `ssh://host/dir`
    /// （项目自己的技能包在远端主机上，靠这个 key 读 SSH 扫描缓存）。
    pub(crate) fn skill_project_key(&self) -> Option<String> {
        if self.ws.remote.is_some() {
            return Some(self.ws.target().project_key());
        }
        self.local_project_root()
            .map(|root| root.to_string_lossy().into_owned())
    }

    /// 这条对话临时选的工作区目录（用户挑了一个没有项目记录的文件夹）。
    pub(crate) fn conversation_temp_workspace_dir(
        &self,
        conversation_id: &str,
    ) -> Option<std::path::PathBuf> {
        self.chat
            .conversation_temp_workspace(conversation_id)
            .map(std::path::PathBuf::from)
    }

    /// 这条对话自己的临时目录（`~/.aiapp/scratch/<对话 slug>`）：没绑定项目、也没
    /// 临时选文件夹的对话在这里干活 —— 跑命令、读写文件、联网都落在它里面，不碰任何
    /// 项目的文件。第一次用到时创建；建不出来就退回系统临时目录，命令工具总得有能跑
    /// 的地方。
    pub(crate) fn conversation_scratch_dir(&self, conversation_id: &str) -> std::path::PathBuf {
        let dir = prefs::conversation_scratch_dir(conversation_id);
        if std::fs::create_dir_all(&dir).is_ok() {
            return dir;
        }
        let fallback = std::env::temp_dir()
            .join("aiapp-scratch")
            .join(prefs::project_slug(conversation_id));
        let _ = std::fs::create_dir_all(&fallback);
        fallback
    }

    /// 这条对话有没有**用户指定的**工作目录：绑定了项目，或者临时选了一个文件夹。
    /// 都没有时对话仍然有一个自己的临时目录（[`Self::conversation_scratch_dir`]），
    /// 只是它不属于任何项目 —— 「代码编辑」这类要看得到项目文件树的能力仍然要求
    /// 先选一个真文件夹。
    pub(crate) fn conversation_has_workspace(&self, conversation_id: &str) -> bool {
        !self.chat.conversation_is_unbound(conversation_id)
            || self.conversation_temp_workspace_dir(conversation_id).is_some()
    }

    /// 这条对话这一轮的工作区目标：绑定了项目的对话就是当前工作区；未绑定项目的
    /// 对话有临时工作区就用那个文件夹；都没有时用这条对话自己的临时目录
    /// （[`Self::conversation_scratch_dir`]）—— 原生能力（读写文件 / 跑命令 / 联网）
    /// 照常能用，只是不碰任何项目的文件。
    pub(crate) fn conversation_workspace_target(&self, conversation_id: &str) -> WorkspaceTarget {
        if self.chat.conversation_is_unbound(conversation_id) {
            return match self.conversation_temp_workspace_dir(conversation_id) {
                Some(dir) => WorkspaceTarget::local(dir),
                None => WorkspaceTarget::local(self.conversation_scratch_dir(conversation_id)),
            };
        }
        self.ws.target()
    }

    /// 提示词里的工作目录标签与项目 key：没有项目归属的对话（没绑项目、也没临时选
    /// 文件夹）工作目录是它自己的临时目录，标签写清楚、key 仍为 `None` —— 项目自建
    /// 的技能包 / 项目记忆都不参与。远程项目的 key 是 `ssh://host/dir`，它自己的技能
    /// 包（在远端主机上）靠这个 key 解析。
    pub(crate) fn conversation_prompt_root(
        &self,
        conversation_id: &str,
    ) -> (String, Option<String>) {
        if !self.conversation_has_workspace(conversation_id) {
            let dir = prefs::conversation_scratch_dir(conversation_id);
            return (
                crate::ui::i18n::tr_owned(
                    format!(
                        "（对话临时目录 {} —— 未绑定项目，文件与命令都写在这里）",
                        dir.display()
                    ),
                    format!(
                        "(chat scratch directory {} — no project bound; files and commands run here)",
                        dir.display()
                    ),
                ),
                None,
            );
        }
        let target = self.conversation_workspace_target(conversation_id);
        (target.display_root(), Some(target.project_key()))
    }

    /// 这条对话的产物目录标签（设计稿）：跟着工作目录走。没有项目归属的对话也有
    /// —— 临时目录有自己的产物目录，稿子照常能出、能在对话里点开预览。
    pub(crate) fn conversation_artifacts_label(&self, conversation_id: &str) -> Option<String> {
        crate::preview::drafts::draft_dir_label(&self.conversation_workspace_target(conversation_id))
    }

    /// `/技能名` 引用的技能：`AiMessage::user` 只按内置表与全局技能库解析，项目自己
    /// 的技能包（`.aiapp/skills/`）要等有了项目根 / 远程项目 key 才认得出来，所以发送
    /// 时在这里补一次。
    fn resolve_message_skill_refs(&mut self, conversation_id: &str) {
        let Some(project_key) = self.conversation_prompt_root(conversation_id).1 else {
            return;
        };
        let Some(conv) = self.chat.conversation_mut(conversation_id) else {
            return;
        };
        let Some(msg) = conv.messages.last_mut() else {
            return;
        };
        let catalog = crate::skill::catalog(Some(project_key.as_str()));
        for id in crate::skill::extract_skill_refs(&msg.text, &catalog.skills) {
            if !msg.skills.contains(&id) {
                msg.skills.push(id);
            }
        }
    }

    /// 一个目录下一层的文件候选（相对工作区根的路径，文件夹带尾部 `/`）。
    /// 远程工作区没有本地目录可读：按已经读出来的文件树取同一层。
    fn dir_layer(&self, cwd: &[String]) -> Vec<String> {
        const MAX_ENTRIES: usize = 200;
        if self.ws.remote.is_some() {
            let prefix = cwd.join("/");
            let mut dirs: Vec<String> = Vec::new();
            let mut files: Vec<String> = Vec::new();
            for node in self.ws.tree.iter().filter(|node| !node.rel.is_empty()) {
                let (parent, _name) = match node.rel.rsplit_once('/') {
                    Some((parent, name)) => (parent, name),
                    None => ("", node.rel.as_str()),
                };
                if parent != prefix {
                    continue;
                }
                if node.is_dir {
                    dirs.push(format!("{}/", node.rel));
                } else {
                    files.push(node.rel.clone());
                }
            }
            dirs.sort_by_key(|path| path.to_lowercase());
            files.sort_by_key(|path| path.to_lowercase());
            dirs.extend(files);
            dirs.truncate(MAX_ENTRIES);
            return dirs;
        }
        workspace::dir_entries(&self.ws.root, &cwd.join("/"), MAX_ENTRIES)
    }

    /// `@` 的搜索模式：按查询串过滤整个工作区的文件与文件夹，最多
    /// [`chat::MAX_MENTION_CANDIDATES`] 条，名字前缀命中优先、层级浅的排前面。
    pub(crate) fn search_file_candidates(&self, query: &str) -> Vec<String> {
        let needle = query.to_lowercase();
        let entries: Vec<String> = match &self.ws.remote {
            // 远程工作区只能看到已经读出来的那棵树。
            Some(_) => self
                .ws
                .tree
                .iter()
                .filter(|node| !node.rel.is_empty())
                .map(|node| {
                    if node.is_dir {
                        format!("{}/", node.rel)
                    } else {
                        node.rel.clone()
                    }
                })
                .collect(),
            None => workspace::mention_entries(&self.ws.root, 4000),
        };
        let mut hits: Vec<String> = entries
            .into_iter()
            .filter(|path| needle.is_empty() || path.to_lowercase().contains(&needle))
            .collect();
        // 先看名字（最后一段），再看整条路径，再看层级与长度：`@app` 想先看到
        // `app.rs` 而不是 `src/deep/app.rs`。
        hits.sort_by(|a, b| {
            let name_a = a.trim_end_matches('/').rsplit('/').next().unwrap_or(a);
            let name_b = b.trim_end_matches('/').rsplit('/').next().unwrap_or(b);
            let key = |path: &str, name: &str| {
                (
                    !name.to_lowercase().starts_with(&needle),
                    path.matches('/').count(),
                    path.len(),
                    path.to_string(),
                )
            };
            key(a, name_a).cmp(&key(b, name_b))
        });
        hits.truncate(chat::MAX_MENTION_CANDIDATES);
        hits
    }

    /// `/` 的技能候选：本项目分配 → 内置规则 → 本机技能目录；名字前缀命中优先。
    /// 返回（候选, 解析失败 / 找不到的技能 id）。
    pub(crate) fn skill_candidates(&self, query: &str) -> (Vec<crate::skill::Skill>, Vec<String>) {
        let project_key = self.skill_project_key();
        let catalog = crate::skill::catalog(project_key.as_deref());
        let needle = query.trim().to_lowercase();
        let mut hits: Vec<(u8, crate::skill::Skill)> = catalog
            .skills
            .into_iter()
            .filter_map(|skill| {
                if needle.is_empty() {
                    return Some((0, skill));
                }
                let name = skill.name.to_lowercase();
                let desc = skill.desc.to_lowercase();
                if name.starts_with(&needle) {
                    Some((0, skill))
                } else if name.contains(&needle) {
                    Some((1, skill))
                } else if skill.id.to_lowercase().contains(&needle) || desc.contains(&needle) {
                    Some((2, skill))
                } else {
                    None
                }
            })
            .collect();
        // 稳定排序：同一命中档位里保持「本项目 → 内置规则 → 本机」的分组顺序。
        hits.sort_by_key(|(rank, _)| *rank);
        let skills = hits
            .into_iter()
            .map(|(_, skill)| skill)
            .take(crate::chat::MAX_SKILL_CANDIDATES)
            .collect();
        (skills, catalog.problems)
    }

    /// 按输入框里的文本刷新候选弹层：光标前的 `@<查询>` 弹员工 + 文件候选、`/<查询>`
    /// 弹技能候选，否则收起。由输入框的 Change 事件调用。
    pub(crate) fn sync_picker(&mut self, cx: &mut Context<Self>) {
        let input = self.ws.ai_input.read(cx);
        let text = input.value().to_string();
        // `@` / `/` 认光标前面那一段：`@` 写在句中、光标在文本中间一样弹候选。
        let caret = caret_char_index(input.cursor(), &text);
        let previous = self.chat_picker.clone();
        let next = if let Some((trigger, query)) = crate::skill::skill_ref_query(&text) {
            // `/` 技能引用：查询串为空时即使一条技能都没有也弹出（显示空态提示）；
            // 敲了查询串却一条都没命中就收起，和 `@` 搜索一致。
            let (skills, problems) = self.skill_candidates(&query);
            if !query.trim().is_empty() && skills.is_empty() {
                None
            } else {
                Some(super::state::ChatPicker {
                    kind: super::state::PickerKind::Skill,
                    trigger,
                    query,
                    cwd: Vec::new(),
                    members: Vec::new(),
                    entries: Vec::new(),
                    skills,
                    problems,
                    index: 0,
                })
            }
        } else if let Some((trigger, query)) = chat::mention_query_at(&text, caret) {
            // 同一个 `@` 期间保持已进入的目录（切回浏览模式时回到进去前那一层）。
            let cwd = match &previous {
                Some(picker)
                    if picker.kind == super::state::PickerKind::File && picker.trigger == trigger =>
                {
                    picker.cwd.clone()
                }
                _ => Vec::new(),
            };
            let entries = if query.is_empty() {
                self.dir_layer(&cwd)
            } else {
                self.search_file_candidates(&query)
            };
            // 员工和文件一起筛：`@` 后面既可以写文件名，也可以写员工姓名 / 角色。
            let roster = self.mention_members();
            let members: Vec<chat::TeamMember> = chat::mention_member_candidates(&roster, &query)
                .into_iter()
                .cloned()
                .collect();
            // 两边都没命中就收起弹层；浏览模式即使空目录也弹（显示空目录提示）。
            if !query.is_empty() && entries.is_empty() && members.is_empty() {
                None
            } else {
                Some(super::state::ChatPicker {
                    kind: super::state::PickerKind::File,
                    trigger,
                    query,
                    cwd,
                    members,
                    entries,
                    skills: Vec::new(),
                    problems: Vec::new(),
                    index: 0,
                })
            }
        } else {
            None
        };
        if previous != next {
            self.chat_picker = next;
            cx.notify();
        }
    }

    /// 键盘上下移动候选的高亮项（循环）。
    pub(crate) fn move_picker(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(picker) = self.chat_picker.as_mut() else {
            return;
        };
        let len = picker.len() as isize;
        if len <= 0 {
            return;
        }
        picker.index = ((picker.index as isize + delta).rem_euclid(len)) as usize;
        cx.notify();
    }

    /// 鼠标悬停 / 点击时高亮第 `index` 个候选。
    pub(crate) fn highlight_picker(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(picker) = self.chat_picker.as_mut() {
            if index < picker.len() && picker.index != index {
                picker.index = index;
                cx.notify();
            }
        }
    }

    /// 收起候选弹层（Esc / 点空白）。
    pub(crate) fn close_picker(&mut self, cx: &mut Context<Self>) {
        if self.chat_picker.take().is_some() {
            cx.notify();
        }
    }

    /// 把输入框里正在敲的 `@<查询>` / `/<查询>` 换成 `insertion`，光标跟在后面。
    /// 返回是否替换成功（候选已被消费）。
    fn insert_picker_text(
        &mut self,
        insertion: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(picker) = self.chat_picker.take() else {
            return false;
        };
        let text = self.ws.ai_input.read(cx).value().to_string();
        let chars: Vec<char> = text.chars().collect();
        let start = picker.trigger.min(chars.len());
        let end = (start + 1 + picker.query.chars().count()).min(chars.len());
        let before: String = chars[..start].iter().collect();
        let after: String = chars[end..].iter().collect();
        let cursor = draft_caret_position(&format!("{before}{insertion}"));
        let next = format!("{before}{insertion}{after}");
        self.ws.ai_input.update(cx, |state, cx| {
            state.set_value(next, window, cx);
            if let Some(cursor) = cursor {
                state.set_cursor_position(cursor, window, cx);
            }
        });
        cx.notify();
        true
    }

    /// 进入下一级目录（`@` 浏览模式下的文件夹）：目录换成该层条目，高亮回第 1 行。
    pub(crate) fn enter_picker_dir(&mut self, path: &str, cx: &mut Context<Self>) -> bool {
        let Some(picker) = self.chat_picker.as_ref() else {
            return false;
        };
        if picker.kind != super::state::PickerKind::File {
            return false;
        }
        let cwd: Vec<String> = path
            .trim_end_matches('/')
            .split('/')
            .filter(|segment| !segment.is_empty())
            .map(str::to_string)
            .collect();
        let entries = self.dir_layer(&cwd);
        if let Some(picker) = self.chat_picker.as_mut() {
            picker.cwd = cwd;
            picker.entries = entries;
            // 员工仍排在最前面：高亮落到这一层的第一个文件条目上，不再停在员工上。
            picker.index = picker.members.len();
        }
        cx.notify();
        true
    }

    /// 面包屑跳层：直接跳到第 `depth` 层（0 = 工作区根），高亮回第 1 行。
    pub(crate) fn picker_goto(&mut self, depth: usize, cx: &mut Context<Self>) {
        let Some(picker) = self.chat_picker.as_ref() else {
            return;
        };
        if picker.kind != super::state::PickerKind::File {
            return;
        }
        let mut cwd = picker.cwd.clone();
        cwd.truncate(depth.min(cwd.len()));
        let entries = self.dir_layer(&cwd);
        if let Some(picker) = self.chat_picker.as_mut() {
            picker.cwd = cwd;
            picker.entries = entries;
            picker.index = picker.members.len();
        }
        cx.notify();
    }

    /// 返回上一级目录：面包屑退一段，高亮停在刚才进来的那个文件夹上。
    pub(crate) fn picker_up_level(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(picker) = self.chat_picker.as_ref() else {
            return false;
        };
        if !picker.browsing() || picker.cwd.is_empty() {
            return false;
        }
        let mut cwd = picker.cwd.clone();
        let leaving = cwd.pop().unwrap_or_default();
        let left_path = if cwd.is_empty() {
            format!("{leaving}/")
        } else {
            format!("{}/{leaving}/", cwd.join("/"))
        };
        let entries = self.dir_layer(&cwd);
        // `@` 候选是「员工 → 文件」连成一份索引，文件那一段要加上员工数。
        let offset = self
            .chat_picker
            .as_ref()
            .map(|picker| picker.members.len())
            .unwrap_or(0);
        let index = entries
            .iter()
            .position(|entry| entry == &left_path)
            .unwrap_or(0)
            + offset;
        if let Some(picker) = self.chat_picker.as_mut() {
            picker.cwd = cwd;
            picker.entries = entries;
            picker.index = index;
        }
        cx.notify();
        true
    }

    /// `@` 浏览模式下退一级，否则删掉光标前的一个字符（继续删查询串）。
    ///
    /// 删的是**光标前**那个字符而不是文本末尾：`@` 可以在句中（光标在中间），
    /// 退格要退掉正在敲的查询串，不能动句子后面的字。
    pub(crate) fn picker_backspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let browsing_in_dir = self
            .chat_picker
            .as_ref()
            .is_some_and(|picker| picker.browsing() && !picker.cwd.is_empty());
        if browsing_in_dir && self.picker_up_level(cx) {
            return;
        }
        let (text, caret) = {
            let input = self.ws.ai_input.read(cx);
            let text = input.value().to_string();
            let caret = caret_char_index(input.cursor(), &text);
            (text, caret)
        };
        if caret == 0 {
            return;
        }
        let mut chars: Vec<char> = text.chars().collect();
        chars.remove(caret - 1);
        let next: String = chars.into_iter().collect();
        let cursor = caret_position_at(&next, caret - 1);
        self.ws.ai_input.update(cx, |state, cx| {
            state.set_value(next, window, cx);
            state.set_cursor_position(cursor, window, cx);
        });
        self.sync_picker(cx);
        cx.notify();
    }

    /// Enter / 点击候选：文件夹进下一级、文件插路径、技能插 `/技能名 `。
    /// 返回 `false` 表示候选弹层没开（Enter 继续走发送）。
    pub(crate) fn accept_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(picker) = self.chat_picker.clone() else {
            return false;
        };
        match picker.kind {
            super::state::PickerKind::Skill => {
                let Some(skill) = picker.highlighted_skill() else {
                    self.chat_picker = None;
                    return false;
                };
                let insertion = format!("/{} ", skill.name);
                self.insert_picker_text(&insertion, window, cx)
            }
            super::state::PickerKind::File => {
                // 员工排在文件前面：高亮落在员工上就是「点名这位员工」（插入 `@姓名 `）。
                if let Some(member) = picker.highlighted_member() {
                    let insertion = format!("@{} ", member.name);
                    return self.insert_picker_text(&insertion, window, cx);
                }
                let Some(path) = picker.highlighted().map(str::to_string) else {
                    self.chat_picker = None;
                    return false;
                };
                // 浏览模式下的文件夹：进入下一级目录，不插入。
                if picker.query.is_empty() && path.ends_with('/') {
                    if self.enter_picker_dir(&path, cx) {
                        return true;
                    }
                }
                let insertion = format!("@{path} ");
                self.insert_picker_text(&insertion, window, cx)
            }
        }
    }



    pub(crate) fn toggle_chat_tray(&mut self, tray: ChatTray, cx: &mut Context<Self>) {
        self.chat_tray = if self.chat_tray == Some(tray) {
            None
        } else {
            Some(tray)
        };
        // 托盘与输入框左下角「选择工作区」的下拉开在同一处（输入框上方）：开托盘
        // 就收起那份下拉（见 `views::chat::workspace_chip`）。
        if self.chat_tray.is_some() {
            self.chat_bind_menu_open = false;
        }
        if self.chat_tray == Some(ChatTray::Model) {
            // 外部 CLI 智能体的模型清单是它自己报的（如 `codex debug models`）：第一次
            // 展开模型下拉时后台取一次，取到就留着（见 `ensure_cli_models`）。
            let program = self.active_cli_agent_program();
            if let Some(program) = program {
                self.ensure_cli_models(&program, cx);
            }
        }
        cx.notify();
    }

    /// 展开 / 收起右侧「聊天信息 / 角色详情」面板。
    pub(crate) fn toggle_chat_info_panel(&mut self, cx: &mut Context<Self>) {
        self.chat_info_open = !self.chat_info_open;
        cx.notify();
    }

    pub(crate) fn set_permission_mode(
        &mut self,
        mode: PermissionMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = chat::now_ms();
        let conversation_id = self.chat.active_conversation.clone();
        if let Some(conv) = self.active_conversation_mut() {
            conv.permission = mode;
            // 手动选了权限模式 = 把之前「拒绝 · 本对话」的自动拒绝收回去。
            conv.deny_high_risk = false;
            conv.updated_at = now;
        }
        // 也是「拒绝 · 始终」的回头路：卡片不再弹时，重新选一次权限模式就把那条
        // 全局自动拒绝收回去（否则在自动编辑下再也点不到「始终允许」）。
        self.set_deny_high_risk_commands(false);
        self.mark_chat_dirty(cx);
        self.chat_tray = None;
        if let Some(conversation_id) = conversation_id {
            // The running turn reads this handle before every tool call, so the
            // switch applies to the turn already in flight.
            let live = self.live_permission(&conversation_id, mode);
            live.set(mode);
            // A confirmation card that is still waiting may no longer need an
            // answer under the new mode: continue right away.
            let recheck = mode != PermissionMode::Ask
                && self.pending_writes.contains_key(&conversation_id);
            // Under full access the model may decide the details a requirement
            // question was asking about, so resume automatically.
            let pending_question = if mode == PermissionMode::FullAccess
                && !recheck
                && self.pending_question.contains_key(&conversation_id)
            {
                self.pending_question.remove(&conversation_id)
            } else {
                None
            };
            let has_pending_question = self.pending_question.contains_key(&conversation_id);
            let mut resumed = false;
            if recheck {
                if let Some(pending) = self.pending_writes.remove(&conversation_id) {
                    if let Some(conv) = self.chat.conversation_mut(&conversation_id) {
                        conv.resolve_pending_confirmations(mode.label());
                    }
                    self.mark_chat_dirty(cx);
                    self.continue_agent_turn(
                        pending,
                        crate::agent::PendingDecision::Recheck,
                        window,
                        cx,
                    );
                    resumed = true;
                }
            }
            if let Some(pending) = pending_question {
                let answer = crate::ui::i18n::tr(
                    "按你的最佳判断继续",
                    "Proceed with your best judgment",
                )
                .to_string();
                self.record_confirmation_answer(
                    &conversation_id,
                    pending.message_index,
                    &answer,
                    false,
                    cx,
                );
                self.continue_question_turn(pending, &answer, window, cx);
                resumed = true;
            }
            // Clear any stale pending card so the "pending" marker never
            // lingers after switching away from "ask every time".
            if !resumed && mode != PermissionMode::Ask && !has_pending_question {
                if let Some(conv) = self.chat.conversation_mut(&conversation_id) {
                    if conv.resolve_pending_confirmations(mode.label()) {
                        self.mark_chat_dirty(cx);
                    }
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn set_chat_mode(&mut self, mode: ChatMode, cx: &mut Context<Self>) {
        let now = chat::now_ms();
        if let Some(conv) = self.active_conversation_mut() {
            conv.mode = mode;
            conv.updated_at = now;
            self.mark_chat_dirty(cx);
        }
        self.chat_tray = None;
        cx.notify();
    }

    pub(crate) fn new_conversation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_active_conversation(window, cx);
        let key = self.active_project.clone();
        let Some(project_index) = self.chat.project_index(&key) else {
            return;
        };
        let now = chat::now_ms();
        // 这个项目里已经有一条还没聊过的新对话：切回它，不再另开一条空的
        // （`ensure_active_conversation` 刚建出来的那条也算在内）。
        if let Some(existing) = self
            .chat
            .untouched_conversation_in(project_index)
            .map(|conv| conv.id.clone())
        {
            self.select_conversation(&existing, window, cx);
            cx.notify();
            return;
        }
        let welcome = vec![AiMessage::ai(
            crate::ui::i18n::tr("新对话已创建。描述你想做的修改；需求不明确时我会先向你确认。", "New chat created. Describe the changes you want; if anything is ambiguous I will confirm with you first."),
        )];
        let (permission, mode) = self.project_chat_defaults(project_index);
        let id = self.chat.create_conversation(
            project_index,
            crate::ui::i18n::tr("新对话", "New Chat"),
            permission,
            mode,
            welcome,
            now,
        );
        self.chat.set_active_conversation(&id);
        self.seed_onboarding_skills(&id, cx);
        // 新对话的产物目录可能与上一条不同（上一条可能是临时对话）：跟着换。
        self.rescan_artifacts_deferred(cx);
        // 超过保留条数时把最早的对话归档（置顶与正在执行的不动，记录不删）。
        self.archive_chat_history(cx);
        // A brand-new chat starts with an empty composer; whatever was typed
        // for the previous chat stays with that chat.
        self.sync_chat_draft(window, cx);
        self.chat_other_target = None;
        self.confirm_menu = None;
        self.chat_tray = None;
        self.mark_chat_dirty(cx);
        self.dev_tab = DevTab::Workbench;
        self.focus_chat_input(window, cx);
    }

    /// 侧栏顶部「新对话」：开一条**不绑定项目**的对话。
    ///
    /// 不切项目，也不建项目：对话挂在未绑定桶里（[`chat::UNBOUND_PROJECT_KEY`]），
    /// 侧栏里直接列在项目分组上面。要读写文件就在输入框左下角「选择工作区」里挑一个文件夹
    /// —— 有项目记录的归入那个项目，没有记录的只当这条对话的临时工作区。
    pub(crate) fn new_unbound_conversation(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 未绑定桶里已经有一条还没聊过的新对话：切回它，不再另开一条空的 ——
        // 不然每点一次「新对话」侧栏就多一行空对话。
        if let Some(existing) = self
            .chat
            .untouched_unbound_conversation()
            .map(|conv| conv.id.clone())
        {
            self.select_conversation(&existing, window, cx);
            cx.notify();
            return;
        }
        let now = chat::now_ms();
        let welcome = vec![AiMessage::ai(crate::ui::i18n::tr(
            "新对话已创建。可以直接提问，跑命令、读写文件都落在这条对话自己的临时目录里；要动你的项目文件，先在输入框左下角「选择工作区」里选一个文件夹。",
            "New chat created. Ask right away — commands and files run inside this chat's own scratch directory; to touch your project files, pick a folder from the workspace menu at the bottom left of the composer.",
        ))];
        let id = self.chat.create_unbound_conversation(
            crate::ui::i18n::tr("新对话", "New Chat"),
            PermissionMode::default(),
            ChatMode::default(),
            welcome,
            now,
        );
        self.chat.set_active_conversation(&id);
        self.active_project = chat::UNBOUND_PROJECT_KEY.to_string();
        // 新开的临时对话有自己的产物目录：产物清单跟着换过去。
        self.rescan_artifacts_deferred(cx);
        self.sync_chat_draft(window, cx);
        self.chat_other_target = None;
        self.confirm_menu = None;
        self.chat_tray = None;
        self.chat_bind_menu_open = false;
        self.mark_chat_dirty(cx);
        self.dev_tab = DevTab::Workbench;
        self.focus_chat_input(window, cx);
        cx.notify();
    }

    /// 把当前（未绑定项目的）对话绑定到一个**已经有项目记录**的项目。
    ///
    /// 选中的是已列出的项目（`project_key` 就是它的 key）或用户挑的文件夹
    /// （[`App::bind_conversation_to_folder`] 先按 canonical key 找到记录才调这里）。
    /// 没有项目记录时不会新建项目 —— 对话留在未绑定状态。
    pub(crate) fn bind_conversation_to_project(
        &mut self,
        project_key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(conversation_id) = self.chat.active_conversation.clone() else {
            return;
        };
        let Some(project_index) = self.chat.project_index(project_key) else {
            return;
        };
        if self.chat.projects[project_index].is_unbound() {
            return;
        }
        // 绑定到别的项目时先切过去：工作区、文件树、终端都跟着这个项目走。
        let current_key = self.ws.target().project_key();
        if project_key != current_key && !self.switch_to_project_key(project_key, window, cx) {
            return;
        }
        // 切项目可能给 store 里加了新条目，下标重新取一次。
        let Some(project_index) = self.chat.project_index(project_key) else {
            return;
        };
        if !self
            .chat
            .bind_conversation_to_project(&conversation_id, project_index)
        {
            return;
        }
        self.active_project = project_key.to_string();
        self.chat_collapsed.remove(project_key);
        self.chat_bind_menu_open = false;
        self.chat.set_active_conversation(&conversation_id);
        // 绑上项目之后产物目录从「这条对话自己的」换成「项目的」：清单跟着换。
        self.rescan_artifacts_deferred(cx);
        // 绑上项目之后「代码编辑」这一类能力才可以选；原先选着它（未绑定时点不了）
        // 的情况不存在，这里不用改能力。
        self.sync_chat_draft(window, cx);
        self.mark_chat_dirty(cx);
        self.dev_tab = DevTab::Workbench;
        self.focus_chat_input(window, cx);
        cx.notify();
    }

    /// 「选择工作区」→「选择文件夹…」：挑一个本地目录，按它自己的情况自动落地。
    ///
    /// * 这个目录**本来就有项目记录** → 对话归入那个项目，工作目录跟项目走。
    /// * 没有项目记录 → 只给这条对话一个**临时工作区**：不建项目、不进侧栏项目
    ///   列表（见 [`chat::Conversation::temp_workspace`]）；之后想留下这个文件夹就
    ///   用「保存为项目」（[`App::save_conversation_workspace_as_project`]）。
    pub(crate) fn choose_conversation_workspace_folder(
        &mut self,
        dir: &std::path::Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = chat::canonical_key(dir);
        if self.chat.project_index(&key).is_some() {
            self.bind_conversation_to_project(&key, window, cx);
            return;
        }
        let Some(conversation_id) = self.chat.active_conversation.clone() else {
            return;
        };
        // 已经在项目里的对话不临时换目录：它的工作目录由项目决定。
        if !self.chat.conversation_is_unbound(&conversation_id) {
            return;
        }
        if !self
            .chat
            .set_conversation_temp_workspace(&conversation_id, Some(key.as_str()))
        {
            return;
        }
        // 这条对话换了工作区：产物目录跟着换，产物清单与预览服务一起重扫。
        self.rescan_artifacts_deferred(cx);
        self.chat_bind_menu_open = false;
        self.mark_chat_dirty(cx);
        self.dev_tab = DevTab::Workbench;
        self.focus_chat_input(window, cx);
        cx.notify();
    }

    /// 「保存为项目」：把这条对话的临时工作区记成项目条目，对话归入其中，工作区
    /// 切到那个目录（文件树、终端都跟着走）。
    ///
    /// 只对「有临时工作区、还没绑定项目」的对话有效，其余情况返回 `false`。
    pub(crate) fn save_conversation_workspace_as_project(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(conversation_id) = self.chat.active_conversation.clone() else {
            return false;
        };
        // 已经在项目里的对话不换工作区：它的工作目录由项目决定。
        if !self.chat.conversation_is_unbound(&conversation_id) {
            return false;
        }
        let now = chat::now_ms();
        let Some(key) = self
            .chat
            .save_temp_workspace_as_project(&conversation_id, now)
        else {
            return false;
        };
        // 对话已经在项目里了：切到那个目录，工作区跟着项目走。
        if !self.switch_to_project_key(&key, window, cx) {
            return false;
        }
        self.active_project = key;
        self.chat_bind_menu_open = false;
        self.chat.set_active_conversation(&conversation_id);
        self.sync_chat_draft(window, cx);
        self.mark_chat_dirty(cx);
        self.dev_tab = DevTab::Workbench;
        self.focus_chat_input(window, cx);
        cx.notify();
        true
    }

    /// 「选择工作区」下拉里的「选择文件夹…」：目录选择面板，挑完走
    /// [`App::choose_conversation_workspace_folder`]（有项目记录就归入项目，没有
    /// 记录就当这条对话的临时工作区）。
    pub(crate) fn choose_conversation_workspace_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rx = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(crate::ui::i18n::tr("选择文件夹", "Choose folder").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = rx.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(Ok(Some(paths))) => {
                    if let Some(dir) = paths.into_iter().next() {
                        this.choose_conversation_workspace_folder(&dir, window, cx);
                    }
                }
                Ok(Ok(None)) => {}
                Ok(Err(err)) => {
                    this.dev_notice = Some(crate::trf!(
                        "无法打开文件夹面板：{err}",
                        "Unable to open the folder picker: {err}"
                    ));
                    cx.notify();
                }
                Err(_) => {}
            });
        })
        .detach();
        cx.notify();
    }

    /// 「选择工作区」下拉里的「远程开发（SSH）…」：复用「打开工作目录」弹窗的远程
    /// 模式（主机 + 远端路径 + 目录浏览），提交后把这条对话归入所选远端目录对应的
    /// 远程项目（见 [`App::bind_conversation_to_remote_dir`]）。
    pub(crate) fn choose_conversation_workspace_remote_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(conversation_id) = self.chat.active_conversation.clone() else {
            return;
        };
        // 已经在项目里的对话不再换工作区：工作目录由项目决定。
        if !self.chat.conversation_is_unbound(&conversation_id) {
            return;
        }
        self.chat_bind_menu_open = false;
        self.open_dir_open = true;
        self.open_dir_for_conversation = true;
        self.open_dir_remote = true;
        self.open_dir_error = None;
        self.reset_open_dir_browse();
        set_input(&self.open_dir_input, "", window, cx);
        // 默认选第一台已保存的主机并列出它的目录，省掉一次点击。
        if self.open_dir_host.is_none() {
            self.open_dir_host = self.prefs.hosts.first().map(|h| h.name.clone());
        }
        if let Some(host_name) = self.open_dir_host.clone() {
            if let Some(host) = self.prefs.hosts.iter().find(|h| h.name == host_name) {
                set_input(&self.open_dir_input, &host.remote_dir, window, cx);
            }
            self.open_dir_browse_remote("", window, cx);
        }
        cx.notify();
    }

    /// 把当前（未绑定项目的）对话绑定到一个远端目录（远程开发）。
    ///
    /// 远端目录按 `ssh://<主机>/<目录>` 记成远程项目（同一主机同一目录只记一条，
    /// 已有就复用），工作区切到那台主机，对话归入这个项目：和本地一样，之后这条
    /// 对话就在远端目录里读写文件、跑命令。成功返回 `true`。
    pub(crate) fn bind_conversation_to_remote_dir(
        &mut self,
        host_name: &str,
        dir: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let dir = dir.trim();
        if dir.is_empty() || host_name.is_empty() {
            return false;
        }
        let Some(conversation_id) = self.chat.active_conversation.clone() else {
            return false;
        };
        if !self.chat.conversation_is_unbound(&conversation_id) {
            return false;
        }
        let Some(host) = self.prefs.hosts.iter().find(|h| h.name == host_name).cloned() else {
            return false;
        };
        let password = crate::core::credentials::read_ssh_password(&host.name);
        let target = WorkspaceTarget::Remote(crate::workspace::target::RemoteTarget {
            host_name: host.name.clone(),
            host,
            dir: dir.to_string(),
            password,
        });
        let key = target.project_key();
        let title = target.quick_title();
        // 先记下远程项目，`bind_conversation_to_project` 才找得到它。
        self.chat.revive_project(&key);
        self.chat.ensure_remote_project(
            &key,
            &title,
            chat::RemoteProjectRef {
                host_name: host_name.to_string(),
                dir: dir.to_string(),
            },
            chat::now_ms(),
        );
        self.bind_conversation_to_project(&key, window, cx);
        true
    }

    /// Create a new conversation inside a specific project. Switches the active
    /// workspace first when the target project is not the current one, so the
    /// user can start chats in several projects from the sidebar.
    pub(crate) fn new_conversation_in_project(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current_key = self.ws.target().project_key();
        if path != current_key && !self.switch_to_project_key(path, window, cx) {
            return;
        }
        // The new conversation must be visible right away.
        self.chat_collapsed.remove(path);
        self.active_project = path.to_string();
        self.new_conversation(window, cx);
    }

    /// 打开（没有就新建）和某位员工的单聊。一位员工在一个项目里只有一条单聊，
    /// 再次点击会回到那条对话，历史不丢。
    pub(crate) fn open_direct_chat(
        &mut self,
        project_path: &str,
        member_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 员工是项目级的数据：从这位对话所属项目的员工名单里取。
        let Some(member) = chat::member_of(self.roster_of_project(project_path), member_id).cloned()
        else {
            return;
        };
        // 已经有一条和这位员工的单聊：直接切过去。
        let existing = self
            .chat
            .projects
            .iter()
            .find(|project| project.path == project_path)
            .and_then(|project| {
                project
                    .conversations
                    .iter()
                    .find(|conv| {
                        matches!(&conv.kind, chat::TeamChatKind::Direct { member } if member == member_id)
                    })
                    .map(|conv| conv.id.clone())
            });
        if let Some(id) = existing {
            self.select_conversation(&id, window, cx);
            return;
        }
        let current_key = self.ws.target().project_key();
        if project_path != current_key && !self.switch_to_project_key(project_path, window, cx) {
            return;
        }
        let Some(project_index) = self.chat.project_index(project_path) else {
            return;
        };
        let (permission, mode) = self.project_chat_defaults(project_index);
        let now = chat::now_ms();
        // 开场白就是这位员工的自我介绍（用它的口吻，带 employee 的 speaker）。
        let intro = crate::trf!(
            "我是{}（{}），负责{}。有什么要我做的直接说，我这条对话里的工作由我来做。",
            "I am {} ({}), responsible for: {}. Tell me what you need — the work in this chat is mine to do.",
            member.name(),
            member.role(),
            member.desc()
        );
        let welcome = vec![AiMessage::ai_from(member.id.clone(), intro)];
        let id = self.chat.create_conversation(
            project_index,
            member.label().as_str(),
            permission,
            mode,
            welcome,
            now,
        );
        if let Some(conv) = self.chat.conversation_mut(&id) {
            conv.kind = chat::TeamChatKind::Direct {
                member: member_id.to_string(),
            };
        }
        self.chat.set_active_conversation(&id);
        self.chat_collapsed.remove(project_path);
        self.active_project = project_path.to_string();
        self.archive_chat_history(cx);
        self.sync_chat_draft(window, cx);
        self.chat_other_target = None;
        self.confirm_menu = None;
        self.chat_tray = None;
        self.mark_chat_dirty(cx);
        self.dev_tab = DevTab::Workbench;
        self.focus_chat_input(window, cx);
        cx.notify();
    }

    pub(crate) fn select_conversation(
        &mut self,
        conversation_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project_path) = self.chat.find_conversation_project(conversation_id) else {
            return;
        };
        // Read before the project switch below, which re-points the active
        // conversation at the target project's newest chat.
        let previous_conversation = self.chat.active_conversation.clone();
        let current_key = self.ws.target().project_key();
        // 未绑定项目的对话不挂任何工作目录：选中它不切项目（工作区留在原地）。
        let unbound = chat::is_unbound_key(&project_path);
        if !unbound && project_path != current_key && !self.switch_to_project_key(&project_path, window, cx) {
            return;
        }
        // A chat picked from search can sit past the preview limit: expand its
        // group so the selected row is actually on screen.
        let hidden_by_preview = self
            .chat
            .projects
            .iter()
            .find(|p| p.path == project_path)
            .and_then(|p| p.conversation_rank(conversation_id))
            .is_some_and(chat::rank_is_hidden_by_preview);
        if self.chat.set_active_conversation(conversation_id) {
            // Switching to another chat (in any project) collapses the groups
            // the user had expanded, so the sidebar returns to its preview.
            folded_expanded_groups(
                &mut self.chat_expanded,
                previous_conversation.as_deref() != Some(conversation_id),
                &project_path,
                hidden_by_preview,
            );
            // The markdown parse caches hold one copy of the previous
            // conversation's text; nothing of it will be drawn again for a
            // while, so drop it instead of carrying it for the rest of the
            // session.
            crate::ui::md::clear_caches();
            self.active_project = project_path;
            self.chat_other_target = None;
            self.confirm_menu = None;
            self.chat_bind_menu_open = false;
            // The inline editor belongs to the conversation it was opened in.
            self.chat_edit = None;
            self.chat_tray = None;
            self.chat_find_index = 0;
            // Opening the conversation clears its "finished reply" dot.
            self.chat.mark_conversation_read(conversation_id);
            if self.chat_search_project_only {
                self.refresh_chat_search();
            }
            self.mark_chat_dirty(cx);
            self.dev_tab = DevTab::Workbench;
        }
        // The composer follows the conversation: its own draft (or an empty box)
        // replaces whatever was typed for the chat we just left.
        self.sync_chat_draft(window, cx);
        self.focus_chat_input(window, cx);
        // 产物清单跟着这条对话的工作区目标走：临时对话的稿子在它自己的产物目录里，
        // 换到这条对话就得重扫一次，否则消息里的产物 chip 与产物面板都看不到它。
        self.rescan_artifacts_deferred(cx);
    }

    pub(crate) fn toggle_project_group(&mut self, path: &str, cx: &mut Context<Self>) {
        self.project_menu = None;
        if !self.chat_collapsed.remove(path) {
            self.chat_collapsed.insert(path.to_string());
            // Collapsing the whole group resets it to the default preview:
            // re-opening the project shows the newest chats again.
            self.chat_expanded.remove(path);
            self.project_menu_archived.remove(path);
        }
        cx.notify();
    }

    /// Show every conversation of a project group ("更多") or go back to the
    /// default preview of [`chat::CONVERSATION_PREVIEW_LIMIT`] chats ("收起").
    pub(crate) fn set_conversation_group_expanded(
        &mut self,
        path: &str,
        expanded: bool,
        cx: &mut Context<Self>,
    ) {
        self.project_menu = None;
        let changed = if expanded {
            self.chat_expanded.insert(path.to_string())
        } else {
            self.chat_expanded.remove(path)
        };
        if changed {
            cx.notify();
        }
    }

    /// 展开 / 收起项目名称菜单里的「已归档」区（默认收起，展开后在菜单里列出
    /// 这个项目已归档的对话）。菜单本身保持展开 —— 这一下就是在菜单里点的。
    pub(crate) fn set_menu_archived_expanded(
        &mut self,
        path: &str,
        expanded: bool,
        cx: &mut Context<Self>,
    ) {
        let changed = if expanded {
            self.project_menu_archived.insert(path.to_string())
        } else {
            self.project_menu_archived.remove(path)
        };
        if changed {
            cx.notify();
        }
    }

    /// Recompute the sidebar search hits for the current query and scope.
    pub(crate) fn refresh_chat_search(&mut self) {
        if self.chat_search_query.trim().is_empty() {
            self.chat_search_hits.clear();
            return;
        }
        let scope = if self.chat_search_project_only {
            Some(self.active_project.as_str())
        } else {
            None
        };
        self.chat_search_hits =
            chat::search_conversations(&self.chat.projects, &self.chat_search_query, scope, 60);
    }

    pub(crate) fn set_chat_search_query(&mut self, query: String, cx: &mut Context<Self>) {
        self.chat_search_query = query;
        self.refresh_chat_search();
        cx.notify();
    }

    /// Switch the sidebar search between "this project" and "all projects".
    pub(crate) fn toggle_chat_search_scope(&mut self, cx: &mut Context<Self>) {
        self.chat_search_project_only = !self.chat_search_project_only;
        self.refresh_chat_search();
        cx.notify();
    }

    pub(crate) fn clear_chat_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.chat_search_query.clear();
        self.chat_search_hits.clear();
        set_input(&self.chat_search_input, "", window, cx);
        cx.notify();
    }

    /// Open a sidebar search hit: select its conversation and highlight the
    /// same term inside it with the find bar.
    pub(crate) fn open_chat_search_hit(
        &mut self,
        conversation_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_conversation(conversation_id, window, cx);
        let query = self.chat_search_query.clone();
        if query.trim().is_empty() {
            return;
        }
        self.chat_find_open = true;
        self.chat_find_query = query.clone();
        self.chat_find_index = 0;
        set_input(&self.chat_find_input, &query, window, cx);
        self.release_chat_scroll();
        cx.notify();
    }

    /// Jumping to a match must not be pulled back to the bottom by the
    /// streaming auto-scroll pin of the message list.
    pub(crate) fn release_chat_scroll(&self) {
        if let Some(conv_id) = self.chat.active_conversation.clone() {
            crate::chat::live::release_scroll(&format!("{conv_id}:page"));
        }
    }

    pub(crate) fn toggle_chat_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.chat_find_open = !self.chat_find_open;
        if self.chat_find_open {
            self.chat_find_input
                .update(cx, |state, cx| state.focus(window, cx));
        } else {
            self.chat_find_query.clear();
            self.chat_find_index = 0;
            set_input(&self.chat_find_input, "", window, cx);
        }
        cx.notify();
    }

    pub(crate) fn set_chat_find_query(&mut self, query: String, cx: &mut Context<Self>) {
        self.chat_find_query = query;
        self.chat_find_index = 0;
        if !self.chat_find_query.trim().is_empty() {
            self.release_chat_scroll();
        }
        cx.notify();
    }

    /// Number of matches of the in-chat find bar in the active conversation.
    pub(crate) fn chat_find_total(&self) -> usize {
        if self.chat_find_query.trim().is_empty() {
            return 0;
        }
        self.active_conversation()
            .map(|conv| {
                chat::conversation_find_matches(&conv.messages, &self.chat_find_query).len()
            })
            .unwrap_or(0)
    }

    /// Move the in-chat find bar to the next / previous match (wraps around).
    pub(crate) fn step_chat_find(&mut self, forward: bool, cx: &mut Context<Self>) {
        let total = self.chat_find_total();
        if total == 0 {
            self.chat_find_index = 0;
        } else {
            // The stored index can be stale after the query or the conversation
            // changed, so clamp it to the current match list first.
            let current = self.chat_find_index.min(total - 1);
            self.chat_find_index = if forward {
                (current + 1) % total
            } else {
                (current + total - 1) % total
            };
        }
        self.release_chat_scroll();
        cx.notify();
    }

    /// Chat list right-click menu: pin / unpin one conversation. A pinned chat
    /// sorts ahead of the rest of its project group and is never dropped by the
    /// retention limit. Returns the new state, or `None` when the id is unknown.
    pub(crate) fn toggle_conversation_pinned(
        &mut self,
        conversation_id: &str,
        cx: &mut Context<Self>,
    ) -> Option<bool> {
        let pinned = self.chat.toggle_conversation_pinned(conversation_id)?;
        self.mark_chat_dirty(cx);
        cx.notify();
        Some(pinned)
    }

    /// Chat list right-click menu: mark / unmark one conversation as 待办 (a
    /// marker only — it does not change the order). Returns the new state, or
    /// `None` when the id is unknown.
    pub(crate) fn toggle_conversation_todo(
        &mut self,
        conversation_id: &str,
        cx: &mut Context<Self>,
    ) -> Option<bool> {
        let todo = self.chat.toggle_conversation_todo(conversation_id)?;
        self.mark_chat_dirty(cx);
        cx.notify();
        Some(todo)
    }

    /// Sidebar "删除对话": ask for confirmation before dropping the record.
    pub(crate) fn request_delete_conversation(
        &mut self,
        conversation_id: &str,
        cx: &mut Context<Self>,
    ) {
        self.conversation_delete_confirm = Some(conversation_id.to_string());
        cx.notify();
    }

    pub(crate) fn cancel_delete_conversation(&mut self, cx: &mut Context<Self>) {
        self.conversation_delete_confirm = None;
        cx.notify();
    }

    /// Drop every per-conversation runtime cache (streaming buffers, status,
    /// retry countdown, pending confirmation, unsent draft, inline editor…)
    /// and stop a turn that is still streaming for this chat. The project and
    /// the files on disk are left untouched.
    pub(crate) fn forget_conversation_runtime(
        &mut self,
        conversation_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Stop a reply that is still streaming for this chat.
        if let Some(cancel) = self.chat_cancel.remove(conversation_id) {
            cancel.store(true, Ordering::SeqCst);
        }
        self.chat_live.remove(conversation_id);
        self.chat_status.remove(conversation_id);
        self.chat_responding.remove(conversation_id);
        self.publish_active_chats();
        self.chat_retry.remove(conversation_id);
        self.chat_permission.remove(conversation_id);
        self.chat_turn.remove(conversation_id);
        self.chat_turn_message.remove(conversation_id);
        self.chat_turn_agent.remove(conversation_id);
        // The chat's unsent draft goes with it.
        self.chat_drafts.remove(conversation_id);
        self.mark_drafts_dirty(cx);
        // 输入框里还没发出去的附件也一起丢掉（磁盘上那份拷贝删掉）。
        self.discard_chat_attachments(conversation_id);
        if self.chat_draft_owner.as_deref() == Some(conversation_id) {
            // Dropping the chat the composer belongs to drops its text too,
            // instead of carrying it over into the chat that becomes active.
            self.chat_draft_owner = None;
            self.ws
                .ai_input
                .update(cx, |state, cx| state.set_value(String::new(), window, cx));
        }
        if self
            .chat_other_target
            .as_ref()
            .is_some_and(|target| target.conversation_id == conversation_id)
        {
            self.chat_other_target = None;
            self.confirm_menu = None;
        }
        if self
            .chat_edit
            .as_ref()
            .is_some_and(|target| target.conversation_id == conversation_id)
        {
            self.chat_edit = None;
        }
    }

    /// Delete one conversation: its messages and the related caches are
    /// dropped, while the project and the files on disk stay untouched. The
    /// active conversation falls back to the newest chat of the same project.
    pub(crate) fn delete_conversation(
        &mut self,
        conversation_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.conversation_delete_confirm = None;
        let title = self
            .chat
            .conversation(conversation_id)
            .map(|conv| conv.title.clone())
            .unwrap_or_default();
        if self.chat.remove_conversation(conversation_id).is_none() {
            return;
        }
        self.forget_conversation_runtime(conversation_id, window, cx);
        self.chat_find_index = 0;
        self.refresh_chat_search();
        // The active conversation falls back to the newest chat of the project;
        // the composer follows it.
        self.sync_chat_draft(window, cx);
        self.mark_chat_dirty(cx);
        self.dev_notice = Some(crate::trf!(
            "已删除对话「{title}」",
            "Deleted chat \"{title}\""
        ));
        cx.notify();
    }

    /// Apply the chat-list retention limit: every project keeps its newest
    /// `prefs::chat_history_limit_clamped()` chats in the list and 归档 the
    /// older ones instead of deleting them (记录、消息与统计都留在磁盘上，可以在
    /// 项目名称菜单的「已归档」里查看、取消归档或删除). 置顶的对话与还在执行的
    /// 对话（spinning / waiting for an auto retry）不会被归档。Returns how many
    /// chats were archived.
    pub(crate) fn archive_chat_history(&mut self, cx: &mut Context<Self>) -> usize {
        let limit = self.prefs.chat_history_limit_clamped();
        let responding: Vec<String> = self.chat_responding.iter().cloned().collect();
        let retrying: Vec<String> = self.chat_retry.keys().cloned().collect();
        let archived = self.chat.archive_conversations(limit, |id| {
            responding.iter().any(|running| running == id)
                || retrying.iter().any(|waiting| waiting == id)
        });
        if archived.is_empty() {
            return 0;
        }
        // 归档不删记录，所以这里不调 `forget_conversation_runtime`：正在看的
        // 那条对话被归档时既不切走、也不清草稿，只是从主列表挪到「已归档」。
        self.refresh_chat_search();
        self.mark_chat_dirty(cx);
        self.dev_notice = Some(crate::trf!(
            "已归档 {} 条超出保留条数的对话",
            "Archived {} chats beyond the retention limit",
            archived.len()
        ));
        cx.notify();
        archived.len()
    }

    /// 聊天列表右键菜单：「归档」/「取消归档」。归档不看保留条数，也不删记录；归档
    /// 一条置顶对话时置顶一并清掉。Returns the new state, or `None` when the id is
    /// unknown.
    pub(crate) fn set_conversation_archived(
        &mut self,
        conversation_id: &str,
        archived: bool,
        cx: &mut Context<Self>,
    ) -> Option<bool> {
        let state = self
            .chat
            .set_conversation_archived(conversation_id, archived)?;
        self.refresh_chat_search();
        self.mark_chat_dirty(cx);
        cx.notify();
        Some(state)
    }

    /// 设置里的「聊天列表保留条数」步进器：改完立刻按新条数归档已超出的对话。
    pub(crate) fn step_chat_history_limit(
        &mut self,
        delta: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = (self.prefs.chat_history_limit as i64 + delta).clamp(
            prefs::CHAT_HISTORY_LIMIT_MIN as i64,
            prefs::CHAT_HISTORY_LIMIT_MAX as i64,
        ) as usize;
        if next == self.prefs.chat_history_limit {
            return;
        }
        self.prefs.chat_history_limit = next;
        let _ = prefs::save_prefs(&self.prefs);
        self.archive_chat_history(cx);
        cx.notify();
    }

    /// Default permission / chat mode for a new conversation in a project,
    /// taken from the project's AI team configuration when it is set.
    pub(crate) fn project_chat_defaults(&self, project_index: usize) -> (PermissionMode, ChatMode) {
        self.chat
            .projects
            .get(project_index)
            .map(|project| {
                (
                    project.team.permission.unwrap_or_default(),
                    project.team.mode.unwrap_or_default(),
                )
            })
            .unwrap_or_default()
    }
}
