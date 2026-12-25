//! 确认流程：待批准的写操作（Ask 模式）与模型提出的需求确认。
//!
//! 确认卡片的解析、作答与续写都在这里；续写会把结果并进上一条回复而不是新起一条消息。

use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::chat::{self, Conversation};
use super::shell::set_input;
use super::state::{AiMessage, App, OtherTarget, PendingQuestion, RiskSpan};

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
        let allow = !custom
            && (answer == crate::ui::i18n::tr("允许修改", "Allow changes")
                || answer == crate::ui::i18n::tr("允许执行", "Run"));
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
