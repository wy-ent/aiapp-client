//! 确认流程：待批准的写操作（Ask 模式）与模型提出的需求确认。
//!
//! 确认卡片的解析、作答与续写都在这里；续写会把结果并进上一条回复而不是新起一条消息。

use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::chat::{self, Conversation, PermissionMode};
use super::shell::set_input;
use super::state::{
    AiMessage, App, OpenPermissionMenu, OtherTarget, PendingQuestion, PermissionMenu, RiskSpan,
};

/// Byte ranges of an approval card text that name a high-risk keyword, so the
/// card can paint them red. `commands` are the raw command texts the request
/// runs; each is located inside `question` and its
/// [`crate::agent::command_tools::high_risk_ranges`] are shifted into place.
pub(crate) fn confirmation_highlights(question: &str, commands: &[String]) -> Vec<RiskSpan> {
    let mut spans: Vec<RiskSpan> = Vec::new();
    let mut cursor = 0usize;
    for command in commands {
        let Some(offset) = question
            .get(cursor..)
            .and_then(|rest| rest.find(command.as_str()))
            .map(|found| cursor + found)
        else {
            continue;
        };
        cursor = offset + command.len();
        for range in crate::agent::command_tools::high_risk_ranges(command) {
            spans.push(RiskSpan {
                start: offset + range.start,
                end: offset + range.end,
            });
        }
    }
    spans
}

/// 权限确认卡片上一个选择管多久：本次 / 本对话 / 始终。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PermissionScope {
    Once,
    Chat,
    Always,
}

/// 权限确认卡片上的一个选择：允许还是拒绝，以及这个选择管多久。
///
/// 卡片上的文案同时是按钮的标签和写进确认记录里的答案（「已选择：始终允许 · 本
/// 对话」），所以 `label` 是唯一的文案来源。旧版本卡片上的「允许修改 / 允许执行 /
/// 拒绝修改 / 拒绝执行」也认，老对话里的卡片照样点得动。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PermissionChoice {
    pub allow: bool,
    pub scope: PermissionScope,
}

/// 卡片上的「允许一次」：放行这一次，什么都不改。
pub(crate) const ALLOW_ONCE: PermissionChoice = PermissionChoice {
    allow: true,
    scope: PermissionScope::Once,
};
/// 卡片上的「始终允许 · 本对话」：这条对话切到「完全访问」。
pub(crate) const ALLOW_CHAT: PermissionChoice = PermissionChoice {
    allow: true,
    scope: PermissionScope::Chat,
};
/// 卡片上的「始终允许 · 始终」：连同项目默认权限一起切到「完全访问」。
pub(crate) const ALLOW_FOREVER: PermissionChoice = PermissionChoice {
    allow: true,
    scope: PermissionScope::Always,
};
/// 卡片上的「拒绝 · 本次」：只拒绝这一次。
pub(crate) const DENY_ONCE: PermissionChoice = PermissionChoice {
    allow: false,
    scope: PermissionScope::Once,
};
/// 卡片上的「拒绝 · 本对话」：本对话之后的高危命令直接拒绝。
pub(crate) const DENY_CHAT: PermissionChoice = PermissionChoice {
    allow: false,
    scope: PermissionScope::Chat,
};
/// 卡片上的「拒绝 · 始终」：以后所有对话的高危命令都直接拒绝。
pub(crate) const DENY_FOREVER: PermissionChoice = PermissionChoice {
    allow: false,
    scope: PermissionScope::Always,
};

impl PermissionChoice {
    /// 这个选择在卡片上的文案（也是确认记录里记下的答案）。
    pub(crate) fn label(self) -> String {
        use crate::ui::i18n::tr;
        match (self.allow, self.scope) {
            (true, PermissionScope::Once) => tr("允许一次", "Allow once").to_string(),
            (true, PermissionScope::Chat) => {
                tr("始终允许 · 本对话", "Always allow · this chat").to_string()
            }
            (true, PermissionScope::Always) => {
                tr("始终允许 · 始终", "Always allow · always").to_string()
            }
            (false, PermissionScope::Once) => tr("拒绝 · 本次", "Deny · once").to_string(),
            (false, PermissionScope::Chat) => {
                tr("拒绝 · 本对话", "Deny · this chat").to_string()
            }
            (false, PermissionScope::Always) => tr("拒绝 · 始终", "Deny · always").to_string(),
        }
    }

    /// 从卡片上记下的答案认出是哪个选择；认不出（自定义输入）返回 `None`。
    pub(crate) fn from_label(label: &str) -> Option<Self> {
        use crate::ui::i18n::tr;
        let choices = [
            ALLOW_ONCE,
            ALLOW_CHAT,
            ALLOW_FOREVER,
            DENY_ONCE,
            DENY_CHAT,
            DENY_FOREVER,
        ];
        if let Some(choice) = choices.into_iter().find(|c| c.label() == label) {
            return Some(choice);
        }
        // 旧版本卡片上的两个按钮：只当「本次」，不做范围上的改动。
        if label == tr("允许修改", "Allow changes") || label == tr("允许执行", "Run") {
            return Some(ALLOW_ONCE);
        }
        if label == tr("拒绝修改", "Deny changes") || label == tr("拒绝执行", "Deny") {
            return Some(DENY_ONCE);
        }
        None
    }
}

/// Index of the reply a confirmation continuation should merge into, if any.
///
/// The reply that holds the confirmation card can absorb the continuation only
/// while it is still the last message of the conversation. A free-form "其他"
/// answer appends a user message after it, so the continuation must become a
/// new reply after that message; merging into the earlier one would place the
/// user's answer below the whole continuation once the turn finishes.
pub(crate) fn continuation_target_index(messages: &[AiMessage], message_index: usize) -> Option<usize> {
    (messages.len() == message_index + 1).then_some(message_index)
}

impl App {
    /// Resolve a pending model write confirmation before local confirmation
    /// handling; returns true when the answer belonged to a pending write.
    pub(crate) fn resolve_pending_write(
        &mut self,
        conversation_id: &str,
        message_index: usize,
        answer: &str,
        custom: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // Only this conversation's card is answered here; a card belonging to
        // another conversation stays in the map.
        let matches = self
            .pending_writes
            .get(conversation_id)
            .is_some_and(|pending| pending.message_index == message_index);
        if !matches {
            return false;
        }
        let Some(pending) = self.pending_writes.remove(conversation_id) else {
            return false;
        };
        // 这张卡片有了答案，展开着的二级菜单就该收起来了。
        self.confirm_menu = None;
        // 点的是卡片上的选择（含「始终允许 / 拒绝」的范围）就走范围落地；自定义输入
        // 一律当拒绝，并把输入内容作为给模型的说明带过去。
        let choice = if custom {
            None
        } else {
            PermissionChoice::from_label(answer)
        };
        if let Some(choice) = choice {
            self.apply_permission_choice(conversation_id, choice, cx);
        }
        let allow = choice.is_some_and(|choice| choice.allow);
        let decision = if allow {
            crate::agent::PendingDecision::Allow
        } else {
            crate::agent::PendingDecision::Deny(if custom {
                Some(answer.to_string())
            } else {
                None
            })
        };
        let now = chat::now_ms();
        if let Some(conv) = self.chat.conversation_mut(conversation_id) {
            if let Some(msg) = conv.messages.get_mut(message_index) {
                if let Some(conf) = msg.pending_confirmation_mut() {
                    conf.resolved = Some(answer.to_string());
                    conf.resolved_custom = custom;
                }
            }
            // Every other pending card in this conversation is superseded by
            // this answer.
            conv.resolve_pending_confirmations(answer);
            // Picking one of the offered options is recorded on the card itself
            // and the turn continues inside the same reply, so no extra message
            // is added. Free-form input is still a real user message.
            if custom {
                let prefix = crate::ui::i18n::tr("其他", "Other");
                let sep = crate::ui::i18n::tr("：", ": ");
                conv.messages
                    .push(AiMessage::user(format!("{prefix}{sep}{answer}")));
            }
            conv.updated_at = now;
        }
        self.mark_chat_dirty(cx);
        self.chat_other_target = None;
        self.continue_agent_turn(pending, decision, window, cx);
        true
    }

    /// 点卡片上的一个选择：记下答案、按范围落地副作用，再让这一轮继续跑。
    pub(crate) fn answer_permission_choice(
        &mut self,
        message_index: usize,
        choice: PermissionChoice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.confirm_menu = None;
        let label = choice.label();
        self.resolve_requirement_confirmation(message_index, &label, window, cx);
    }

    /// 展开 / 收起卡片上的二级菜单：点同一个按钮收起，点另一个按钮换过去。
    pub(crate) fn toggle_permission_menu(
        &mut self,
        message_index: usize,
        menu: PermissionMenu,
        cx: &mut Context<Self>,
    ) {
        let target = OpenPermissionMenu {
            message_index,
            menu,
        };
        self.confirm_menu = (self.confirm_menu != Some(target)).then_some(target);
        cx.notify();
    }

    /// 落地一个选择的范围：允许的「本对话 / 始终」改权限模式，拒绝的「本对话 /
    /// 始终」置自动拒绝标记；「本次」什么都不改。
    pub(crate) fn apply_permission_choice(
        &mut self,
        conversation_id: &str,
        choice: PermissionChoice,
        cx: &mut Context<Self>,
    ) {
        match (choice.allow, choice.scope) {
            (true, PermissionScope::Once) | (false, PermissionScope::Once) => {}
            // 本对话 = 这条对话切到「完全访问」；始终 = 再把项目默认权限也一起改掉。
            (true, PermissionScope::Chat) => self.allow_high_risk_for_chat(conversation_id, false, cx),
            (true, PermissionScope::Always) => {
                self.allow_high_risk_for_chat(conversation_id, true, cx)
            }
            // 拒绝 · 本对话：本对话之后的高危命令直接拒绝，不再弹卡片。
            (false, PermissionScope::Chat) => {
                if let Some(conv) = self.chat.conversation_mut(conversation_id) {
                    conv.deny_high_risk = true;
                    conv.updated_at = chat::now_ms();
                }
                self.mark_chat_dirty(cx);
            }
            // 拒绝 · 始终：本对话连同以后所有对话都直接拒绝。
            (false, PermissionScope::Always) => {
                if let Some(conv) = self.chat.conversation_mut(conversation_id) {
                    conv.deny_high_risk = true;
                    conv.updated_at = chat::now_ms();
                }
                self.mark_chat_dirty(cx);
                self.set_deny_high_risk_commands(true);
            }
        }
    }

    /// 「始终允许」：这条对话先切到「完全访问」并放行手上这一轮；`forever` 为真时
    /// 把项目默认权限也设成「完全访问」，以后在这个项目里新建的对话同样不再询问。
    fn allow_high_risk_for_chat(&mut self, conversation_id: &str, forever: bool, cx: &mut Context<Self>) {
        if let Some(conv) = self.chat.conversation_mut(conversation_id) {
            conv.permission = PermissionMode::FullAccess;
            conv.deny_high_risk = false;
            conv.updated_at = chat::now_ms();
        }
        self.mark_chat_dirty(cx);
        // 正在跑的这一轮读的是这个句柄，切过去马上生效。
        let live = self.live_permission(conversation_id, PermissionMode::FullAccess);
        live.set(PermissionMode::FullAccess);
        self.set_deny_high_risk_commands(false);
        if forever {
            if let Some(path) = self
                .conversation_project(conversation_id)
                .map(|project| project.path.clone())
            {
                self.set_project_permission(&path, Some(PermissionMode::FullAccess), cx);
            }
        }
    }

    /// 「始终拒绝高危命令」这个全局标记：改了才落盘。
    pub(crate) fn set_deny_high_risk_commands(&mut self, deny: bool) {
        if self.prefs.deny_high_risk_commands == deny {
            return;
        }
        self.prefs.deny_high_risk_commands = deny;
        let _ = crate::core::prefs::save_prefs(&self.prefs);
    }

    pub(crate) fn open_other_confirmation(
        &mut self,
        message_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(conversation_id) = self.chat.active_conversation.clone() else {
            return;
        };
        let target = OtherTarget {
            conversation_id,
            message_index,
        };
        if self.chat_other_target.as_ref() == Some(&target) {
            self.chat_other_target = None;
            cx.notify();
            return;
        }
        self.chat_other_target = Some(target);
        set_input(&self.chat_other_input, "", window, cx);
        self.chat_other_input
            .update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    pub(crate) fn cancel_other_confirmation(&mut self, cx: &mut Context<Self>) {
        self.chat_other_target = None;
        cx.notify();
    }

    pub(crate) fn submit_other_confirmation(
        &mut self,
        raw: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = raw.trim().to_string();
        if text.is_empty() {
            return;
        }
        let Some(target) = self.chat_other_target.clone() else {
            return;
        };
        if self.resolve_pending_write(
            &target.conversation_id,
            target.message_index,
            &text,
            true,
            window,
            cx,
        ) {
            cx.notify();
            return;
        }
        if let Some(pending) =
            self.take_matching_question(&target.conversation_id, target.message_index)
        {
            self.record_confirmation_answer(
                &target.conversation_id,
                target.message_index,
                &text,
                true,
                cx,
            );
            self.continue_question_turn(pending, &text, window, cx);
            cx.notify();
            return;
        }
        match self.resolve_legacy_confirmation(
            &target.conversation_id,
            target.message_index,
            &text,
            true,
        ) {
            Ok(()) => {
                self.chat_other_target = None;
                self.mark_chat_dirty(cx);
                self.start_model_turn_for_conversation(target.conversation_id, window, cx);
            }
            Err(err) => {
                self.dev_notice = Some(err);
            }
        }
        cx.notify();
    }

    pub(crate) fn resolve_requirement_confirmation(
        &mut self,
        message_index: usize,
        answer: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(conversation_id) = self.chat.active_conversation.clone() else {
            return;
        };
        if self.resolve_pending_write(
            &conversation_id,
            message_index,
            answer,
            false,
            window,
            cx,
        ) {
            cx.notify();
            return;
        }
        let answer = answer.trim().to_string();
        if answer.is_empty() {
            self.dev_notice = Some(
                crate::ui::i18n::tr("请输入确认内容", "Please enter a confirmation answer").to_string(),
            );
            cx.notify();
            return;
        }
        if let Some(pending) = self.take_matching_question(&conversation_id, message_index) {
            self.record_confirmation_answer(&conversation_id, message_index, &answer, false, cx);
            self.continue_question_turn(pending, &answer, window, cx);
            cx.notify();
            return;
        }
        match self.resolve_legacy_confirmation(&conversation_id, message_index, &answer, false) {
            Ok(()) => {
                self.chat_other_target = None;
                self.mark_chat_dirty(cx);
                self.start_model_turn_for_conversation(conversation_id, window, cx);
            }
            Err(err) => {
                self.dev_notice = Some(err);
            }
        }
        cx.notify();
    }

    /// Message a confirmation continuation merges into: the reply that holds
    /// the confirmation card, but only while it is still the last message of
    /// the conversation. A custom "其他" answer appends a user message after
    /// that reply, so the continuation has to start a new reply after it —
    /// otherwise the answer would end up below the whole continuation once the
    /// turn finishes.
    pub(crate) fn continuation_target(&self, conversation_id: &str, message_index: usize) -> Option<usize> {
        self.chat
            .conversation(conversation_id)
            .and_then(|conv| continuation_target_index(&conv.messages, message_index))
    }

    pub(crate) fn take_matching_question(
        &mut self,
        conversation_id: &str,
        message_index: usize,
    ) -> Option<PendingQuestion> {
        let matches = self
            .pending_question
            .get(conversation_id)
            .is_some_and(|pending| pending.message_index == message_index);
        if matches {
            self.pending_question.remove(conversation_id)
        } else {
            None
        }
    }

    /// Record the answer on the confirmation card (and as a user message for
    /// custom input, matching the pending-write flow).
    pub(crate) fn record_confirmation_answer(
        &mut self,
        conversation_id: &str,
        message_index: usize,
        answer: &str,
        custom: bool,
        cx: &mut Context<Self>,
    ) {
        let now = chat::now_ms();
        if let Some(conv) = self.chat.conversation_mut(conversation_id) {
            if let Some(msg) = conv.messages.get_mut(message_index) {
                if let Some(conf) = msg.pending_confirmation_mut() {
                    conf.resolved = Some(answer.to_string());
                    conf.resolved_custom = custom;
                }
            }
            conv.resolve_pending_confirmations(answer);
            if custom {
                let prefix = crate::ui::i18n::tr("其他", "Other");
                let sep = crate::ui::i18n::tr("：", ": ");
                conv.messages
                    .push(AiMessage::user(format!("{prefix}{sep}{answer}")));
            }
            conv.updated_at = now;
        }
        if self.chat_other_target.as_ref().is_some_and(|target| {
            target.conversation_id == conversation_id && target.message_index == message_index
        }) {
            self.chat_other_target = None;
        }
        self.mark_chat_dirty(cx);
    }

    /// Resolve a confirmation card from an older version that has no pending
    /// model turn attached: record the choice as a user message so the model
    /// can continue from there.
    pub(crate) fn resolve_legacy_confirmation(
        &mut self,
        conversation_id: &str,
        message_index: usize,
        answer: &str,
        custom: bool,
    ) -> Result<(), String> {
        let now = chat::now_ms();
        let Some(conv) = self.chat.conversation_mut(conversation_id) else {
            return Err(crate::ui::i18n::tr("对话已不存在", "Conversation no longer exists").to_string());
        };
        let Some(msg) = conv.messages.get_mut(message_index) else {
            return Err(crate::ui::i18n::tr(
                "找不到对应的需求确认",
                "Matching requirement confirmation not found",
            )
            .to_string());
        };
        let has_confirmation = msg.latest_confirmation().is_some();
        let Some(conf) = msg.pending_confirmation_mut() else {
            return Err(if has_confirmation {
                crate::ui::i18n::tr(
                    "该需求确认已经处理过了",
                    "This requirement confirmation was already resolved",
                )
                .to_string()
            } else {
                crate::ui::i18n::tr(
                    "该消息不包含需求确认",
                    "This message has no requirement confirmation",
                )
                .to_string()
            });
        };
        conf.resolved = Some(answer.to_string());
        conf.resolved_custom = custom;
        conv.resolve_pending_confirmations(answer);
        let (prefix, sep) = if custom {
            (crate::ui::i18n::tr("其他", "Other"), crate::ui::i18n::tr("：", ": "))
        } else {
            (crate::ui::i18n::tr("选择", "Choice"), crate::ui::i18n::tr("：", ": "))
        };
        conv.messages
            .push(AiMessage::user(format!("{prefix}{sep}{answer}")));
        conv.updated_at = now;
        Ok(())
    }
}
