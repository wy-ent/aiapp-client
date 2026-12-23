//! Developer mode: project-grouped conversation records and the full chat
//! interface (shared message cards, permission / chat-mode selectors and
//! requirement confirmation with options or custom "其他" input).

use gpui_kit::assets::IconName;
use gpui_kit::base::SelectableText;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::{h_flex, v_flex, Sizable};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::{
    Activity, App, ChatMode, ChatTray, DevTab, PermissionMode, RequirementConfirmation, Role,
    ToolTrace,
};
use crate::chat::{self, ConfirmationKind};
use crate::theme;
use crate::ui::{self, c};

pub(crate) fn permission_style(mode: PermissionMode) -> (u32, u32, IconName) {
    match mode {
        PermissionMode::ReadOnly => (theme::SURFACE_SOFT, theme::INK_3, IconName::Eye),
        PermissionMode::Ask => (theme::AMBER_50, theme::AMBER_INK, IconName::Shield),
        PermissionMode::AutoEdit => (theme::BRAND_50, theme::BRAND_600, IconName::ShieldCheck),
        PermissionMode::FullAccess => (theme::RED_50, theme::RED_INK, IconName::ShieldAlert),
    }
}

pub(crate) fn mode_style(mode: ChatMode) -> (u32, u32, IconName) {
    match mode {
        ChatMode::Ask => (theme::SURFACE_SOFT, theme::INK_2, IconName::CircleQuestionMark),
        ChatMode::Edit => (theme::BRAND_50, theme::BRAND_600, IconName::SquarePen),
        ChatMode::Plan => (theme::AMBER_50, theme::AMBER_INK, IconName::ListTodo),
        ChatMode::Debug => (theme::RED_50, theme::RED_INK, IconName::Bug),
    }
}

// -------------------------------------------------------------------------
// In-chat find bar: match highlighting
// -------------------------------------------------------------------------

/// Highlight style of one find match: the focused match is filled with amber,
/// the other matches are only tinted.
fn find_highlight(current: bool) -> HighlightStyle {
    HighlightStyle {
        background_color: Some(c(if current {
            theme::AMBER
        } else {
            theme::AMBER_50
        })),
        color: Some(c(theme::INK)),
        ..Default::default()
    }
}

/// Highlights of the find bar inside one text of a message.
fn find_text_highlights(
    matches: &[chat::FindMatch],
    current: Option<usize>,
    message_index: usize,
    target: chat::FindTarget,
) -> Vec<(std::ops::Range<usize>, HighlightStyle)> {
    matches
        .iter()
        .enumerate()
        .filter(|(_, m)| m.message_index == message_index && m.target == target)
        .map(|(ordinal, m)| (m.range.clone(), find_highlight(current == Some(ordinal))))
        .collect()
}

/// Range of the focused match when it lives in this text; the message list
/// reveals (scrolls to) it once.
fn find_reveal_range(
    matches: &[chat::FindMatch],
    current: Option<usize>,
    message_index: usize,
    target: chat::FindTarget,
) -> Option<std::ops::Range<usize>> {
    let current = current?;
    matches
        .get(current)
        .filter(|m| m.message_index == message_index && m.target == target)
        .map(|m| m.range.clone())
}

/// Attach find highlights (and the reveal of the focused match) to a
/// selectable text run.
fn with_find_highlights(
    text: SelectableText,
    matches: &[chat::FindMatch],
    current: Option<usize>,
    message_index: usize,
    target: chat::FindTarget,
) -> SelectableText {
    let mut text = text;
    let highlights = find_text_highlights(matches, current, message_index, target);
    if !highlights.is_empty() {
        text = text.highlights(highlights);
    }
    if let Some(range) = find_reveal_range(matches, current, message_index, target) {
        text = text.reveal_range(range);
    }
    text
}

/// Width cap of the AI reply column inside the compact AI panel, which is
/// itself a fixed 292px wide. The full chat page has no fixed cap: the reply
/// fills the available width, so maximizing the window widens the output
/// instead of leaving it at its original 760px column.
const COMPACT_REPLY_MAX_W: f32 = 224.;

/// How many rounds of one AI reply are rendered by default. The newest ones
/// stay visible; older rounds collapse behind a clickable bar (see
/// `earlier_rounds_bar`), so a long turn does not lay out hundreds of thinking
/// and tool panels on every frame.
const VISIBLE_ROUNDS: usize = 8;

/// Geometry of the right-hand quick jump rail. The hover label is a sibling of
/// the rail (see `render_messages`), so it needs these metrics to line up with
/// the entry the pointer is on.
const JUMP_RAIL_TOP: f32 = 12.;
const JUMP_RAIL_RIGHT: f32 = 14.;
const JUMP_ENTRY: f32 = 18.;
const JUMP_ENTRY_GAP: f32 = 4.;
const JUMP_TOP_BTN_H: f32 = 20.;
const JUMP_TOP_BTN_MB: f32 = 2.;

/// Wrapper-relative top of the jump entry at `slot` (0-based, counted from the
/// first entry actually drawn, i.e. after the rail's "top" button).
fn jump_entry_top(slot: usize) -> f32 {
    JUMP_RAIL_TOP
        + JUMP_TOP_BTN_H
        + JUMP_TOP_BTN_MB
        + JUMP_ENTRY_GAP
        + slot as f32 * (JUMP_ENTRY + JUMP_ENTRY_GAP)
}

/// One-line preview of a user message, used as the quick jump rail hover label.
fn jump_preview(text: &str) -> SharedString {
    const MAX_CHARS: usize = 20;
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    let mut preview: String = line.chars().take(MAX_CHARS).collect();
    if line.chars().count() > MAX_CHARS {
        preview.push('…');
    }
    if preview.is_empty() {
        crate::i18n::tr("（空消息）", "(empty message)").into()
    } else {
        preview.into()
    }
}

// -------------------------------------------------------------------------
// Shared message list
// -------------------------------------------------------------------------

pub fn render_messages(
    app: &App,
    compact: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    // Borrowed, not cloned: this runs on every frame (each keystroke, each
    // scroll tick, each streaming frame), and copying the whole transcript —
    // rounds, reasoning, tool previews — per frame was a large share of the
    // chat's frame cost once a few tool rounds had accumulated.
    let messages: &[crate::app::AiMessage] = app
        .active_conversation()
        .map(|conv| conv.messages.as_slice())
        .unwrap_or(&[]);
    let applied_idx = messages
        .iter()
        .rposition(|m| m.role == Role::Ai && m.applied && !m.patches.is_empty());
    let prompt_idx = messages.iter().rposition(|m| m.commit_prompt);
    let other_target = app.chat_other_target.clone();
    let conv_id = app.chat.active_conversation.clone().unwrap_or_default();
    let other_input = app.chat_other_input.clone();
    let edit_target = app.chat_edit.clone();
    let edit_input = app.chat_edit_input.clone();
    let responding = app.chat_responding.contains(&conv_id);
    let message_count = messages.len();
    let empty_live = crate::app::LiveView::default();
    let live_view: &crate::app::LiveView = app.chat_live.get(&conv_id).unwrap_or(&empty_live);
    let live_output = live_view.output.as_ref();
    let retry_state = app.chat_retry.get(&conv_id).cloned();
    // A failed reply keeps its retry button even without in-memory retry state
    // (after an app restart the state map is empty while the error text is
    // persisted with the conversation): fall back to the last AI message when
    // it is a failed model call.
    let retry_fallback_index = if responding {
        None
    } else {
        let state_index = retry_state.as_ref().map(|state| state.message_index);
        messages.len().checked_sub(1).filter(|&index| {
            Some(index) != state_index
                && messages[index].role == Role::Ai
                && crate::app::is_model_error_text(&messages[index].text)
        })
    };
    // Child index of every user message inside the scrolling list, used by the
    // right-hand quick jump rail.
    let user_positions: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(_, m)| m.role == Role::User)
        .map(|(index, _)| index)
        .collect();
    // Only the latest request may be edited in place: re-sending an earlier
    // one would drop everything that came after it.
    let editable_index = user_positions.last().copied();

    // In-chat find bar: every match is highlighted and the focused one is
    // revealed (scrolled into view). The compact panel has no find bar.
    let find_query = if compact {
        String::new()
    } else {
        app.chat_find_query.clone()
    };
    let find_matches = chat::conversation_find_matches(&messages, &find_query);
    let find_current = if find_matches.is_empty() {
        None
    } else {
        Some(app.chat_find_index.min(find_matches.len() - 1))
    };
    // Message previews for the same entries, shown as the rail's hover label.
    // Built on demand below: rebuilding one per user message on every frame was
    // wasted work, since only the hovered entry is ever shown.

    // Scroll handle of the message list: stay pinned to the bottom while the
    // reply streams, but stop pulling once the user scrolled up to read
    // history. The compact panel and the full chat page keep separate
    // positions, and the follow state is remembered across frames so one big
    // append (an expanded tool panel, a whole reply landing at once) does not
    // drop the pin. The pin is requested here and resolved by GPUI in prepaint
    // of the same frame, so it lands on the true bottom even when the list just
    // grew. `user_positions.len()` bumps when a message is sent, which
    // re-enables following.
    let scroll_key = format!("{conv_id}:{}", if compact { "compact" } else { "page" });
    let scroll = crate::chat_live::scroll_handle(&scroll_key);
    crate::chat_live::sync_auto_scroll(&scroll_key, &scroll, user_positions.len());

    let mut chat = v_flex()
        .id(if compact {
            "ai-chat"
        } else {
            "chat-page-messages"
        })
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scroll()
        .track_scroll(&scroll)
        .px(px(if compact { 12. } else { 24. }))
        .when(!compact, |s| s.pr(px(40.)))
        .py(px(if compact { 10. } else { 16. }))
        .gap(px(if compact { 10. } else { 14. }));

    if messages.is_empty() {
        chat = chat.child(
            v_flex()
                .w_full()
                .py(px(24.))
                .items_center()
                .gap(px(6.))
                .child(ui::icon(IconName::Sparkles, 22., theme::INK_4))
                .child(ui::t(
                    crate::i18n::tr("描述你的需求，有歧义时我会先与你确认。", "Describe your request; I will ask to confirm when anything is ambiguous."),
                    12.,
                    theme::INK_3,
                )),
        );
    }

    for (index, msg) in messages.iter().enumerate() {
        match msg.role {
            Role::User => {
                // A sent message can be edited in place: the bubble turns into
                // a textarea, and sending it again counts another attempt.
                let editing = edit_target.as_ref().is_some_and(|target| {
                    target.conversation_id == conv_id && target.message_index == index
                });
                if editing {
                    chat = chat.child(user_message_editor(&edit_input, compact, cx));
                    continue;
                }
                let mut footer = h_flex()
                    .w_full()
                    .justify_end()
                    .gap(px(6.))
                    .items_center();
                if msg.attempts > 0 {
                    footer = footer.child(ui::t(
                        crate::trf!("第 {} 次发起", "Attempt {}", msg.attempts),
                        10.,
                        theme::INK_4,
                    ));
                }
                let copy_key = format!(
                    "{}-copy-user-{index}",
                    if compact { "compact" } else { "chat" }
                );
                footer = footer.child(copy_button(
                    (
                        if compact {
                            "compact-copy-user"
                        } else {
                            "chat-copy-user"
                        },
                        index,
                    ),
                    copy_key,
                    msg.text.clone(),
                    cx,
                ));
                let edit_id = (
                    if compact {
                        "compact-edit-user"
                    } else {
                        "chat-edit-user"
                    },
                    index,
                );
                let edit_label = crate::i18n::tr("编辑", "Edit");
                if responding {
                    footer = footer.child(text_button_disabled(edit_id, edit_label));
                } else if editable_index == Some(index) {
                    footer = footer.child(
                        text_button(edit_id, edit_label)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.begin_edit_message(index, window, cx);
                            })),
                    );
                } else {
                    // Earlier requests keep a greyed-out edit label.
                    footer = footer.child(text_button_disabled(edit_id, edit_label));
                }
                chat = chat.child(
                    v_flex()
                        .w_full()
                        .items_end()
                        .gap(px(2.))
                        .child(
                            h_flex().w_full().justify_end().child(
                                div()
                                    .max_w(px(if compact { 232. } else { 560. }))
                                    .px(px(10.))
                                    .py(px(8.))
                                    .rounded(px(10.))
                                    .bg(c(theme::BRAND))
                                    .text_size(px(12.))
                                    .line_height(relative(1.45))
                                    .text_color(c(theme::SURFACE))
                                    .child(with_find_highlights(
                                        SelectableText::new(
                                            (
                                                if compact {
                                                    "compact-user-msg"
                                                } else {
                                                    "chat-user-msg"
                                                },
                                                index,
                                            ),
                                            msg.text.clone(),
                                        ),
                                        &find_matches,
                                        find_current,
                                        index,
                                        chat::FindTarget::Text,
                                    )),
                            ),
                        )
                        .child(footer),
                );
            }
            Role::Ai => {
                let has_text = !msg.text.trim().is_empty();
                let mut body = v_flex()
                    .flex_1()
                    .min_w_0()
                    .when(compact, |s| s.max_w(px(COMPACT_REPLY_MAX_W)))
                    .gap(px(6.));

                // Timeline of this reply: each round's thinking, tool calls and
                // confirmation card render in the order they happened, so a
                // confirmation stays right where the model asked it.
                //
                // Only the newest `VISIBLE_ROUNDS` rounds are rendered: a long
                // turn can accumulate hundreds of them (each with a thinking
                // panel and a pile of tool cards), and laying all of them out
                // on every frame was what made the message list cost megabytes
                // of text shaping per frame. The rest collapse behind one
                // clickable bar.
                let skipped = msg.rounds.len().saturating_sub(VISIBLE_ROUNDS);
                let rounds_open = if skipped == 0 {
                    false
                } else {
                    crate::chat_live::panel_open_with_default(
                        &format!("rounds:{conv_id}:m{index}"),
                        false,
                    )
                };
                if skipped > 0 {
                    body = body.child(earlier_rounds_bar(
                        &format!("rounds:{conv_id}:m{index}"),
                        skipped,
                        rounds_open,
                        cx,
                    ));
                }
                let first_round = if rounds_open { 0 } else { skipped };
                for (round_index, round) in msg.rounds.iter().enumerate().skip(first_round) {
                    if !round.reasoning.trim().is_empty() {
                        body = body.child(crate::chat_live::render_thinking_panel(
                            format!("{conv_id}:m{index}:r{round_index}:think"),
                            &round.reasoning,
                            false,
                            crate::chat_live::PANEL_DEFAULT_OPEN,
                            cx,
                        ));
                    }
                    // Text the model streamed before the tool calls of this
                    // round: kept in place so the timeline reads in order
                    // instead of collapsing into the final answer.
                    if !round.content.trim().is_empty() {
                        let text_body: AnyElement = if find_query.trim().is_empty() {
                            crate::md::render_markdown(
                                SharedString::from(format!(
                                    "{}-round-md-{index}-{round_index}",
                                    if compact { "compact" } else { "chat" }
                                )),
                                &round.content,
                            )
                        } else {
                            div()
                                .w_full()
                                .text_size(px(12.))
                                .line_height(relative(1.5))
                                .text_color(c(theme::INK_2))
                                .child(with_find_highlights(
                                    SelectableText::new(
                                        (
                                            if compact {
                                                "compact-round-text"
                                            } else {
                                                "chat-round-text"
                                            },
                                            ((index as u64) << 16) | round_index as u64,
                                        ),
                                        round.content.clone(),
                                    ),
                                    &find_matches,
                                    find_current,
                                    index,
                                    chat::FindTarget::Round(round_index),
                                ))
                                .into_any_element()
                        };
                        body = body.child(div().w_full().min_w_0().child(text_body));
                    }
                    if !round.tools.is_empty() {
                        body = body.child(render_tool_traces(
                            &round.tools,
                            compact,
                            false,
                            &format!("m{index}:r{round_index}"),
                            &conv_id,
                            cx,
                        ));
                    }
                    if let Some(conf) = round.confirmation.as_ref() {
                        // A pending confirmation is pinned above the composer
                        // (`render_pinned_confirmation`) so approving never
                        // needs scrolling back through the transcript; only the
                        // resolved history stays inline where it was asked.
                        if !conf.pending() {
                            let other_open = other_target.as_ref().is_some_and(|target| {
                                target.conversation_id == conv_id
                                    && target.message_index == index
                            });
                            body = body.child(confirmation_card(
                                &other_input,
                                index,
                                round_index,
                                conf,
                                other_open,
                                compact,
                                cx,
                            ));
                        }
                    }
                }

                // 最终回答显示在最新处，也就是思考与工具输出之下。
                if has_text {
                    let text_body: AnyElement = if find_query.trim().is_empty() {
                        crate::md::render_markdown(
                            SharedString::from(format!(
                                "{}-ai-md-{index}",
                                if compact { "compact" } else { "chat" }
                            )),
                            &msg.text,
                        )
                    } else {
                        div()
                            .w_full()
                            .text_size(px(12.))
                            .line_height(relative(1.5))
                            .text_color(c(theme::INK_2))
                            .child(with_find_highlights(
                                SelectableText::new(
                                    (
                                        if compact {
                                            "compact-ai-msg"
                                        } else {
                                            "chat-ai-msg"
                                        },
                                        index,
                                    ),
                                    msg.text.clone(),
                                ),
                                &find_matches,
                                find_current,
                                index,
                                chat::FindTarget::Text,
                            ))
                            .into_any_element()
                    };
                    body = body.child(div().w_full().min_w_0().child(text_body));
                    let copy_key = format!(
                        "{}-copy-ai-{index}",
                        if compact { "compact" } else { "chat" }
                    );
                    body = body.child(copy_button(
                        (
                            if compact {
                                "compact-copy-ai"
                            } else {
                                "chat-copy-ai"
                            },
                            index,
                        ),
                        copy_key,
                        msg.text.clone(),
                        cx,
                    ));
                }

                let retry_here = retry_state
                    .as_ref()
                    .is_some_and(|state| state.message_index == index)
                    || retry_fallback_index == Some(index);
                if !responding && retry_here {
                    let state = retry_state
                        .as_ref()
                        .filter(|state| state.message_index == index);
                    let max = crate::app::AUTO_RETRY_MAX;
                    let (status_text, retry_label) = match state {
                        Some(state) => match state.seconds_left {
                            Some(secs) => {
                                let attempt = (state.auto_attempts + 1).min(max.max(1));
                                (
                                    crate::trf!(
                                        "{secs} 秒后自动重试（第 {attempt}/{max} 次）…",
                                        "Auto-retrying in {secs}s (attempt {attempt}/{max})…",
                                        secs = secs,
                                        attempt = attempt,
                                        max = max
                                    ),
                                    crate::i18n::tr("立即重试", "Retry now"),
                                )
                            }
                            None => (
                                crate::i18n::tr(
                                    "自动重试仍未成功，请检查网络或 API Key 后重试。",
                                    "Automatic retries did not succeed. Check the network or API key and retry.",
                                )
                                .to_string(),
                                crate::i18n::tr("重试", "Retry"),
                            ),
                        },
                        None => (
                            crate::i18n::tr(
                                "上次模型调用失败，请检查网络或 API Key 后重试。",
                                "The last model call failed. Check the network or API key and retry.",
                            )
                            .to_string(),
                            crate::i18n::tr("重试", "Retry"),
                        ),
                    };
                    body = body.child(
                        h_flex()
                            .w_full()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.))
                            .pt(px(2.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(ui::t(status_text, 11., theme::INK_3)),
                            )
                            .child(
                                ui::btn_soft(
                                    if compact {
                                        "compact-retry-ai"
                                    } else {
                                        "chat-retry-ai"
                                    },
                                    retry_label,
                                )
                                .h(px(24.))
                                .px(px(8.))
                                .child(ui::icon(IconName::RotateCw, 11., theme::BRAND_600))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.retry_failed_ai_message(window, cx);
                                })),
                            ),
                    );
                }

                if !msg.patches.is_empty() {
                    // The change list starts collapsed so a finished turn only
                    // shows how many files changed; a click on the header
                    // reveals the per-file rows (viewing the actual diff comes
                    // later).
                    let patch_count = msg.patches.len();
                    let panel_key = format!("patches:{conv_id}:m{index}");
                    let open = crate::chat_live::panel_open_with_default(&panel_key, false);
                    let toggle_key = panel_key.clone();
                    let count_label = if patch_count == 1 {
                        crate::i18n::tr("1 个文件变更", "1 file changed").to_string()
                    } else {
                        crate::trf!("{} 个文件变更", "{} files changed", patch_count)
                    };

                    let mut patch_card = v_flex()
                        .w_full()
                        .rounded(px(8.))
                        .bg(c(theme::SURFACE_SOFT))
                        .border_1()
                        .border_color(c(theme::LINE_SOFT))
                        .overflow_hidden();

                    let header = h_flex()
                        .id(SharedString::from(format!("patches-head-{panel_key}")))
                        .w_full()
                        .px(px(8.))
                        .py(px(6.))
                        .gap(px(6.))
                        .items_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(c(theme::SURFACE)))
                        .child(ui::icon(
                            if open {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            },
                            11.,
                            theme::INK_4,
                        ))
                        .child(ui::icon(IconName::FilePen, 11., theme::INK_4))
                        .child(ui::tb(
                            count_label,
                            11.,
                            theme::INK_2,
                            ui::ui_medium(),
                        ))
                        .child(div().flex_1())
                        .child(ui::t(
                            if open {
                                crate::i18n::tr("收起", "Collapse")
                            } else {
                                crate::i18n::tr("展开", "Expand")
                            },
                            10.,
                            theme::INK_4,
                        ))
                        .on_click(cx.listener(move |_this, _, _, cx| {
                            crate::chat_live::toggle_panel_with_default(&toggle_key, false);
                            cx.notify();
                        }));
                    patch_card = patch_card.child(header);

                    if open {
                        let mut list = v_flex()
                            .w_full()
                            .px(px(8.))
                            .pb(px(8.))
                            .gap(px(4.));
                        for patch in &msg.patches {
                            list = list.child(
                                h_flex()
                                    .w_full()
                                    .gap(px(6.))
                                    .items_center()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .child(ui::mono(
                                                patch.rel.clone(),
                                                11.,
                                                theme::INK_2,
                                            )),
                                    )
                                    .child(ui::t(
                                        format!("+{}", patch.added),
                                        11.,
                                        theme::GREEN_INK,
                                    ))
                                    .child(ui::t(
                                        format!("−{}", patch.removed),
                                        11.,
                                        theme::RED_INK,
                                    )),
                            );
                        }
                        patch_card = patch_card.child(list);
                    }
                    body = body.child(patch_card);

                    if applied_idx == Some(index) {
                        body = body.child(
                            h_flex()
                                .gap(px(12.))
                                .items_center()
                                .child(
                                    div()
                                        .id("ai-view-changes")
                                        .cursor_pointer()
                                        .text_size(px(11.5))
                                        .font_weight(ui::ui_medium())
                                        .text_color(c(theme::BRAND_600))
                                        .hover(|s| s.text_color(c(theme::BRAND)))
                                        .child(crate::i18n::tr("查看变更", "View changes"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.view_ai_changes(window, cx);
                                        })),
                                )
                                .child(
                                    div()
                                        .id("ai-revert-changes")
                                        .cursor_pointer()
                                        .text_size(px(11.5))
                                        .text_color(c(theme::INK_3))
                                        .hover(|s| s.text_color(c(theme::RED_INK)))
                                        .child(crate::i18n::tr("撤销", "Revert"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.revert_ai_changes(window, cx);
                                        })),
                                ),
                        );
                    }
                }

                if msg.commit_prompt && prompt_idx == Some(index) {
                    body = body.child(
                        div()
                            .text_size(px(12.))
                            .line_height(relative(1.45))
                            .text_color(c(theme::INK))
                            .font_weight(ui::ui_medium())
                            .child(crate::i18n::tr("需要我把这次修改提交到 Git 吗？", "Should I commit these changes to Git?")),
                    );
                    body = body.child(
                        h_flex()
                            .gap(px(4.))
                            .items_center()
                            .child(
                                ui::btn_soft("ai-commit-push", crate::i18n::tr("提交并推送", "Commit & push"))
                                    .h(px(28.))
                                    .px(px(10.))
                                    .child(ui::icon(IconName::GitMerge, 11., theme::BRAND_600))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.ai_commit_and_push(true, window, cx);
                                    })),
                            )
                            .child(
                                ui::btn_ghost("ai-skip-commit", crate::i18n::tr("先不提交", "Not now"))
                                    .h(px(28.))
                                    .px(px(8.))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.ai_skip_commit(cx);
                                    })),
                            ),
                    );
                }

                chat = chat.child(
                    h_flex()
                        .w_full()
                        .items_start()
                        .gap(px(7.))
                        .child(ui::avatar("a", 22., theme::BRAND, theme::SURFACE))
                        .child(body),
                );
            }
        }
    }

    if responding {
        let status_text = app
            .chat_status
            .get(&conv_id)
            .cloned()
            .unwrap_or_else(|| crate::i18n::tr("正在思考…", "Thinking…").to_string());
        let mut live_body = v_flex()
            .flex_1()
            .min_w_0()
            .when(compact, |s| s.max_w(px(COMPACT_REPLY_MAX_W)))
            .pt(px(2.))
            .gap(px(5.));

        // Finished rounds of this turn keep their chronological timeline.
        for (round_index, round) in live_output.rounds.iter().enumerate() {
            if !round.reasoning.trim().is_empty() {
                live_body = live_body.child(crate::chat_live::render_thinking_panel(
                    format!("{conv_id}:live{message_count}:r{round_index}:think"),
                    &round.reasoning,
                    false,
                    crate::chat_live::PANEL_DEFAULT_OPEN,
                    cx,
                ));
            }
            // Text streamed before the tool calls of that round stays above
            // them, matching the order it was produced in.
            if !round.content.trim().is_empty() {
                live_body = live_body.child(
                    div().w_full().min_w_0().child(crate::md::render_markdown(
                        SharedString::from(format!(
                            "{conv_id}-live-round-md-{message_count}-{round_index}"
                        )),
                        &round.content,
                    )),
                );
            }
            if !round.tools.is_empty() {
                live_body = live_body.child(render_tool_traces(
                    &round.tools,
                    compact,
                    false,
                    &format!("live{message_count}:r{round_index}"),
                    &conv_id,
                    cx,
                ));
            }
        }

        // Current round streaming in: thinking / tool panels update live.
        // The thinking panel is keyed by the index this round will occupy once
        // it is closed, so collapsing it while it streams keeps its state when
        // the round moves into the finished list above.
        let current_round = live_output.rounds.len();
        // The typewriter reveal only narrows what is shown: the streamed
        // buffers stay shared with the agent task and are sliced, never copied.
        let live_reasoning =
            visible_prefix(&live_output.current_reasoning, live_view.reasoning_shown);
        if !live_reasoning.trim().is_empty() {
            live_body = live_body.child(crate::chat_live::render_thinking_panel(
                format!("{conv_id}:live{message_count}:r{current_round}:think"),
                live_reasoning,
                true,
                true,
                cx,
            ));
        }
        if !live_output.current_traces.is_empty() {
            live_body = live_body.child(render_tool_traces(
                &live_output.current_traces,
                compact,
                true,
                &format!("live{message_count}:cur"),
                &conv_id,
                cx,
            ));
        }
        // Text streamed *after* the tool calls of the current round (rare):
        // text produced before them was already closed into a finished round
        // above, so it never shares a block with a running tool.
        let live_content =
            visible_prefix(&live_output.current_content, live_view.content_shown);
        if !live_content.trim().is_empty() {
            live_body = live_body.child(
                div().w_full().min_w_0().child(crate::md::render_markdown(
                    SharedString::from(format!("{conv_id}-live-md-{message_count}")),
                    live_content,
                )),
            );
        }

        // Status line ("正在调用模型（第 N 轮）…") sits at the bottom of the
        // conversation so the user never has to scroll up to see it.
        live_body = live_body.child(
            h_flex()
                .w_full()
                .gap(px(5.))
                .items_center()
                .child(ui::spinning_icon(
                    IconName::LoaderCircle,
                    12.,
                    theme::BRAND_600,
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(12.))
                        .line_height(relative(1.45))
                        .text_color(c(theme::INK_3))
                        .child(SelectableText::new(
                            (
                                if compact {
                                    "compact-live-status"
                                } else {
                                    "chat-live-status"
                                },
                                0usize,
                            ),
                            status_text.clone(),
                        )),
                )
                .child(copy_button(
                    (
                        if compact {
                            "compact-live-copy-status"
                        } else {
                            "chat-live-copy-status"
                        },
                        0usize,
                    ),
                    if compact {
                        "compact-live-copy-status"
                    } else {
                        "chat-live-copy-status"
                    },
                    status_text,
                    cx,
                )),
        );
        chat = chat.child(
            h_flex()
                .w_full()
                .items_start()
                .gap(px(7.))
                .child(ui::avatar("a", 22., theme::BRAND, theme::SURFACE))
                .child(live_body),
        );
    }

    let mut wrapper = v_flex()
        .relative()
        .flex_1()
        .min_h_0()
        .w_full()
        .child(chat)
        // Always-visible scrollbar so the message list can be dragged instead
        // of wheel-only.
        .child(crate::chat_live::render_scrollbar(&scroll, &scroll_key));

    // 右侧快捷跳转：每个条目对应一条用户消息（悬停显示消息名称，点击滚动到该条），
    // 另有“顶部/最新”按钮快速滚动。
    if !compact && !user_positions.is_empty() {
        let mut rail = v_flex()
            .absolute()
            .top(px(JUMP_RAIL_TOP))
            .right(px(JUMP_RAIL_RIGHT))
            .gap(px(JUMP_ENTRY_GAP))
            .items_center();
        let to_top = scroll.clone();
        let top_key = scroll_key.clone();
        rail = rail.child(
            div()
                .id("chat-jump-top")
                .mb(px(JUMP_TOP_BTN_MB))
                .h(px(JUMP_TOP_BTN_H))
                .px(px(6.))
                .rounded(px(10.))
                .bg(c(theme::SURFACE_SOFT))
                .border_1()
                .border_color(c(theme::LINE))
                .flex()
                .items_center()
                .gap(px(3.))
                .cursor_pointer()
                .hover(|s| s.bg(c(theme::LINE_SOFT)))
                .child(ui::icon(IconName::ArrowUp, 10., theme::INK_3))
                .child(ui::t(
                    crate::i18n::tr("顶部", "Top"),
                    9.5,
                    theme::INK_3,
                ))
                .on_click(cx.listener(move |_this, _, _, cx| {
                    crate::chat_live::release_scroll(&top_key);
                    to_top.scroll_to_item(0);
                    cx.notify();
                })),
        );
        let start = user_positions.len().saturating_sub(14);
        for (ordinal, child_index) in user_positions.iter().enumerate().skip(start) {
            let handle = scroll.clone();
            let jump_key = scroll_key.clone();
            let target = *child_index;
            rail = rail.child(
                div()
                    .id(("chat-jump-user", ordinal))
                    .size(px(JUMP_ENTRY))
                    .rounded(px(JUMP_ENTRY / 2.))
                    .bg(c(theme::SURFACE_SOFT))
                    .border_1()
                    .border_color(c(theme::LINE))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(c(theme::BRAND)).border_color(c(theme::BRAND_600)))
                    .child(ui::icon(IconName::Minus, 10., theme::INK_3))
                    .on_hover(cx.listener(move |this, hovered: &bool, _window, cx| {
                        let next = if *hovered {
                            Some(ordinal)
                        } else if this.chat_jump_hover == Some(ordinal) {
                            None
                        } else {
                            this.chat_jump_hover
                        };
                        if this.chat_jump_hover != next {
                            this.chat_jump_hover = next;
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |_this, _, _, cx| {
                        crate::chat_live::release_scroll(&jump_key);
                        handle.scroll_to_item(target);
                        cx.notify();
                    })),
            );
        }
        let latest = scroll.clone();
        let latest_key = scroll_key.clone();
        rail = rail.child(
            div()
                .id("chat-jump-latest")
                .mt(px(2.))
                .h(px(20.))
                .px(px(6.))
                .rounded(px(10.))
                .bg(c(theme::BRAND_50))
                .border_1()
                .border_color(c(theme::BRAND_600))
                .flex()
                .items_center()
                .gap(px(3.))
                .cursor_pointer()
                .hover(|s| s.bg(c(theme::BRAND)))
                .child(ui::icon(IconName::ArrowDown, 10., theme::BRAND_600))
                .child(ui::t(
                    crate::i18n::tr("最新", "Latest"),
                    9.5,
                    theme::BRAND_600,
                ))
                .on_click(cx.listener(move |_this, _, _, cx| {
                    crate::chat_live::pin_scroll(&latest_key);
                    latest.scroll_to_bottom();
                    cx.notify();
                })),
        );
        wrapper = wrapper.child(rail);

        // Hover label: the message that the entry under the pointer jumps to.
        // It is drawn as the wrapper's last child (so it paints above the
        // message list) and outside the 18px entry, so its width is not
        // constrained by the entry's own box.
        if let Some(ordinal) = app.chat_jump_hover {
            let preview = user_positions
                .get(ordinal)
                .and_then(|&child_index| messages.get(child_index))
                .filter(|msg| msg.role == Role::User)
                .map(|msg| jump_preview(&msg.text));
            if let Some(preview) = preview {
                let slot = ordinal.saturating_sub(start);
                wrapper = wrapper.child(
                    div()
                        .absolute()
                        .top(px(jump_entry_top(slot) - 3.))
                        .right(px(JUMP_RAIL_RIGHT + JUMP_ENTRY + 6.))
                        .max_w(px(300.))
                        .whitespace_nowrap()
                        .px(px(8.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .bg(c(theme::INK))
                        .text_color(c(theme::SURFACE))
                        .text_size(px(11.))
                        .line_height(relative(1.4))
                        .child(preview),
                );
            }
        }
    }

    wrapper.into_any_element()
}

/// The pending confirmation of the active conversation, pinned just above the
/// composer so approving never requires scrolling back through the transcript.
/// Renders nothing while no confirmation is waiting.
pub fn render_pinned_confirmation(
    app: &mut App,
    compact: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    let conv_id = app.chat.active_conversation.clone().unwrap_or_default();
    // Copy out what the card needs, so the conversation borrow ends before the
    // card builds its click listeners.
    let pending = app.active_conversation().and_then(|conv| {
        let message_index = conv.pending_confirmation_index()?;
        let msg = conv.messages.get(message_index)?;
        let (round_index, conf) = msg
            .rounds
            .iter()
            .enumerate()
            .rev()
            .find_map(|(round_index, round)| {
                round
                    .confirmation
                    .as_ref()
                    .filter(|conf| conf.pending())
                    .map(|conf| (round_index, conf.clone()))
            })?;
        Some((message_index, round_index, conf))
    });
    let Some((message_index, round_index, conf)) = pending else {
        return div().into_any_element();
    };
    let other_open = app.chat_other_target.as_ref().is_some_and(|target| {
        target.conversation_id == conv_id && target.message_index == message_index
    });
    let input = app.chat_other_input.clone();
    let card = confirmation_card(
        &input,
        message_index,
        round_index,
        &conf,
        other_open,
        compact,
        cx,
    );
    v_flex()
        .w_full()
        .flex_shrink_0()
        .px(px(if compact { 10. } else { 24. }))
        .pb(px(8.))
        .child(card)
        .into_any_element()
}

fn copy_button(
    id: impl Into<ElementId>,
    key: impl Into<SharedString>,
    text: String,
    cx: &mut Context<App>,
) -> Stateful<Div> {
    let key: SharedString = key.into();
    let copied = crate::chat_live::chip_copied(&key);
    let label = if copied {
        crate::i18n::tr("已复制", "Copied")
    } else {
        crate::i18n::tr("复制", "Copy")
    };
    let mut button = text_button(id, label);
    if copied {
        button = button.bg(c(theme::GREEN_50)).text_color(c(theme::GREEN_INK));
    }
    button.on_click(cx.listener(move |this, _, _window, cx| {
        this.copy_with_feedback(key.to_string(), text.clone(), cx);
    }))
}

/// Small text-only button used for the per-message actions (copy / edit).
fn text_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(5.))
        .py(px(2.))
        .rounded(px(4.))
        .cursor_pointer()
        .text_size(px(10.))
        .line_height(relative(1.))
        .text_color(c(theme::INK_4))
        .hover(|s| s.bg(c(theme::SURFACE_SOFT)).text_color(c(theme::BRAND_600)))
        .child(label.into())
}

/// Same look as [`text_button`] but inert: only the latest request can be
/// edited in place, earlier ones keep a greyed-out edit label.
fn text_button_disabled(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(5.))
        .py(px(2.))
        .rounded(px(4.))
        .text_size(px(10.))
        .line_height(relative(1.))
        .text_color(c(theme::INK_4))
        .opacity(0.4)
        .child(label.into())
}

/// Inline editor of a sent user message: the bubble is replaced by a textarea
/// with cancel / send, and sending counts another attempt.
fn user_message_editor(
    input: &Entity<TextareaState>,
    compact: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    v_flex()
        .w_full()
        .items_end()
        .gap(px(4.))
        .child(
            div()
                .w_full()
                .max_w(px(if compact { 260. } else { 560. }))
                .p(px(8.))
                .rounded(px(10.))
                .border_1()
                .border_color(c(theme::BRAND_600))
                .bg(c(theme::SURFACE))
                .child(
                    Textarea::new(input)
                        .appearance(false)
                        .bordered(false)
                        .w_full()
                        .px(px(2.))
                        .text_size(px(12.))
                        .text_color(c(theme::INK)),
                ),
        )
        .child(
            h_flex()
                .w_full()
                .justify_end()
                .gap(px(6.))
                .items_center()
                .child(
                    ui::btn_outline("chat-edit-cancel", crate::i18n::tr("取消", "Cancel"))
                        .h(px(26.))
                        .px(px(9.))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.cancel_edit_message(window, cx);
                        })),
                )
                .child(
                    ui::btn_primary("chat-edit-submit", crate::i18n::tr("发送", "Send"))
                        .h(px(26.))
                        .px(px(9.))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.submit_edit_message(window, cx);
                        })),
                ),
        )
        .into_any_element()
}

/// Visible prefix of a streamed buffer according to the typewriter reveal.
///
/// The reveal offsets come from `Typewriter::advance`, which only ever stops on
/// a character boundary; the clamp below is a defensive guard so a stale offset
/// can never panic the render.
fn visible_prefix(text: &str, shown: usize) -> &str {
    if shown >= text.len() {
        return text;
    }
    let mut end = shown;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Collapsible bar standing in for the rounds of a long reply that are not
/// rendered. Clicking it expands / collapses the whole timeline again.
fn earlier_rounds_bar(
    key: &str,
    hidden: usize,
    open: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    let toggle_key = key.to_string();
    let label = crate::trf!("更早的 {} 轮", "{} earlier rounds", hidden);
    h_flex()
        .id(SharedString::from(format!("rounds-head-{key}")))
        .w_full()
        .px(px(8.))
        .py(px(6.))
        .gap(px(6.))
        .items_center()
        .cursor_pointer()
        .rounded(px(7.))
        .bg(c(theme::SURFACE_SOFT))
        .border_1()
        .border_color(c(theme::LINE_SOFT))
        .hover(|s| s.bg(c(theme::SURFACE)))
        .child(ui::icon(
            if open {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            },
            11.,
            theme::INK_4,
        ))
        .child(ui::tb(label, 11., theme::INK_2, ui::ui_medium()))
        .child(div().flex_1())
        .child(ui::t(
            if open {
                crate::i18n::tr("收起", "Collapse")
            } else {
                crate::i18n::tr("展开", "Expand")
            },
            10.,
            theme::INK_4,
        ))
        .on_click(cx.listener(move |_this, _, _, cx| {
            crate::chat_live::toggle_panel_with_default(&toggle_key, false);
            cx.notify();
        }))
        .into_any_element()
}

/// Collapsible preview cards for tool calls (file reads / writes / list /
/// commands). Each card has an expand / collapse header and the live turn
/// streams new cards in as the tools finish.
fn render_tool_traces(
    traces: &[ToolTrace],
    compact: bool,
    live: bool,
    key: &str,
    conv_id: &str,
    cx: &mut Context<App>,
) -> AnyElement {
    let prefix = format!("{conv_id}:{key}:{}", if compact { "c" } else { "f" });
    crate::chat_live::render_tool_panels(traces, &prefix, live, cx)
}

/// Red highlight runs for the high-risk keywords of a permission request:
/// `conf.highlights` are byte ranges of `conf.question`, painted in red so the
/// reason the command is being confirmed is obvious at a glance.
fn question_highlights(
    conf: &RequirementConfirmation,
) -> Vec<(std::ops::Range<usize>, HighlightStyle)> {
    let text = &conf.question;
    let style = HighlightStyle {
        color: Some(c(theme::RED_INK)),
        background_color: Some(c(theme::RED_50)),
        font_weight: Some(ui::ui_semibold()),
        ..Default::default()
    };
    let mut highlights: Vec<(std::ops::Range<usize>, HighlightStyle)> = Vec::new();
    for span in &conf.highlights {
        let valid = span.start < span.end
            && span.end <= text.len()
            && text.is_char_boundary(span.start)
            && text.is_char_boundary(span.end);
        // The runs must be in order and non-overlapping.
        let after_previous = highlights
            .last()
            .is_none_or(|(previous, _)| span.start >= previous.end);
        if valid && after_previous {
            highlights.push((span.start..span.end, style));
        }
    }
    highlights
}

fn confirmation_card(
    input: &Entity<InputState>,
    message_index: usize,
    round_index: usize,
    conf: &RequirementConfirmation,
    other_open: bool,
    compact: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    let resolved = conf.resolved.as_ref();
    let permission = conf.kind == ConfirmationKind::Permission;
    let card_id = ((message_index as u64) << 16) | round_index as u64;
    let mut card = v_flex()
        .w_full()
        .rounded(px(10.))
        .bg(c(if resolved.is_some() {
            theme::GREEN_50
        } else {
            theme::SURFACE_SOFT
        }))
        .border_1()
        .border_color(c(if resolved.is_some() {
            0xA7F3D0
        } else {
            theme::LINE
        }))
        .p(px(if compact { 8. } else { 10. }))
        .gap(px(6.));

    // The copy chip copies the whole card text, so the file paths / command
    // shown in a permission request can be reused straight away.
    let mut copy_text = conf.question.clone();
    if let Some(answer) = resolved {
        copy_text.push('\n');
        copy_text.push_str(answer);
    }

    card = card.child(
        h_flex()
            .w_full()
            .gap(px(5.))
            .items_center()
            .child(ui::icon(
                match (permission, resolved.is_some()) {
                    (true, false) => IconName::ShieldAlert,
                    (true, true) => IconName::ShieldCheck,
                    (false, false) => IconName::CircleQuestionMark,
                    (false, true) => IconName::CircleCheck,
                },
                12.,
                if resolved.is_some() {
                    theme::GREEN_INK
                } else if permission {
                    theme::AMBER_INK
                } else {
                    theme::BRAND_600
                },
            ))
            .child(ui::tb(conf.kind.label(), 11., theme::INK, ui::ui_semibold()))
            .child(div().flex_1())
            .child(copy_button(
                ("confirm-copy", card_id),
                format!("confirm-copy-{card_id}"),
                copy_text,
                cx,
            ))
            .child(if resolved.is_some() {
                ui::pill(crate::i18n::tr("已确认", "Confirmed"), theme::GREEN, theme::SURFACE)
            } else {
                ui::pill(crate::i18n::tr("待确认", "Pending"), theme::AMBER_50, theme::AMBER_INK)
            }),
    );
    card = card.child(
        div()
            .w_full()
            .text_size(px(12.))
            .line_height(relative(1.45))
            .font_weight(ui::ui_medium())
            .text_color(c(theme::INK))
            .child(
                SelectableText::new(("confirm-question", card_id), conf.question.clone())
                    .highlights(question_highlights(conf)),
            ),
    );

    if let Some(answer) = resolved {
        let custom = conf.resolved_custom;
        card = card.child(
            h_flex()
                .w_full()
                .items_start()
                .gap(px(5.))
                .child(ui::icon(IconName::Check, 12., theme::GREEN_INK))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.5))
                        .line_height(relative(1.45))
                        .text_color(c(theme::INK_2))
                        .child(SelectableText::new(
                            ("confirm-answer", card_id),
                            format!(
                                "{}：{answer}",
                                if custom { crate::i18n::tr("其他输入", "Custom input") } else { crate::i18n::tr("已选择", "Selected") }
                            ),
                        )),
                ),
        );
        return card.into_any_element();
    }

    for (option_index, option) in conf.options.iter().enumerate() {
        let option_text = option.clone();
        let row = ui::h_flex()
            .id(("confirm-option", ((message_index as u64) << 16) | option_index as u64))
            .w_full()
            .min_h(px(28.))
            .px(px(9.))
            .py(px(5.))
            .gap(px(6.))
            .items_center()
            .rounded(px(7.))
            .bg(c(theme::SURFACE))
            .border_1()
            .border_color(c(theme::LINE))
            .cursor_pointer()
            .text_size(px(11.5))
            .line_height(relative(1.35))
            .text_color(c(theme::INK_2))
            .hover(|s| {
                s.bg(c(theme::BRAND_50))
                    .border_color(c(theme::BRAND_600))
                    .text_color(c(theme::BRAND_600))
            })
            .child(ui::icon(IconName::ChevronRight, 11., theme::INK_4))
            .child(option.clone())
            .on_click(cx.listener(move |this, _, window, cx| {
                this.resolve_requirement_confirmation(
                    message_index,
                    &option_text,
                    window,
                    cx,
                );
            }));
        card = card.child(row);
    }

    if other_open {
        let input_entity = input.clone();
        let row = h_flex()
            .w_full()
            .gap(px(5.))
            .items_center()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(px(30.))
                    .rounded(px(7.))
                    .border_1()
                    .border_color(c(theme::BRAND_600))
                    .bg(c(theme::SURFACE))
                    .overflow_hidden()
                    .child(
                        Input::new(&input_entity)
                            .id("chat-other-input")
                            .appearance(false)
                            .bordered(false)
                            .h(px(30.))
                            .w_full()
                            .px(px(7.))
                            .text_size(px(11.5))
                            .text_color(c(theme::INK)),
                    ),
            )
            .child(
                ui::btn_primary("chat-other-submit", crate::i18n::tr("确认", "Confirm"))
                    .h(px(30.))
                    .px(px(9.))
                    .on_click(cx.listener(|this, _, window, cx| {
                        let text = this.chat_other_input.read(cx).value().to_string();
                        let empty = text.trim().is_empty();
                        this.chat_other_input
                            .update(cx, |state, cx| state.set_value(String::new(), window, cx));
                        if empty {
                            return;
                        }
                        this.submit_other_confirmation(&text, window, cx);
                    })),
            )
            .child(
                ui::icon_btn("chat-other-cancel", IconName::X, theme::INK_3, theme::LINE_SOFT)
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_other_confirmation(cx))),
            );
        card = card.child(row);
    } else {
        let row = ui::h_flex()
            .id(("confirm-other", message_index))
            .w_full()
            .min_h(px(28.))
            .px(px(9.))
            .py(px(5.))
            .gap(px(6.))
            .items_center()
            .rounded(px(7.))
            .bg(c(theme::SURFACE))
            .border_1()
            .border_color(c(theme::LINE))
            .cursor_pointer()
            .hover(|s| {
                s.bg(c(theme::BRAND_50))
                    .border_color(c(theme::BRAND_600))
            })
            .child(ui::icon(IconName::SquarePen, 11., theme::INK_3))
            .child(ui::t(crate::i18n::tr("其他：输入自定义要求…", "Other: enter custom requirements…"), 11.5, theme::INK_3))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_other_confirmation(message_index, window, cx);
            }));
        card = card.child(row);
    }

    card.into_any_element()
}

// -------------------------------------------------------------------------
// Shared bottom composer: permission / mode selectors, tray, chips, input
// -------------------------------------------------------------------------

/// Execution plan of the active conversation (plan mode): a compact list above
/// the composer with one progress segment per step and the status of each
/// step. Empty element when the conversation has no plan yet.
fn render_plan_panel(app: &App, compact: bool) -> AnyElement {
    use chat::PlanStepStatus;
    let Some(conv) = app.active_conversation() else {
        return div().into_any_element();
    };
    if conv.plan.is_empty() {
        return div().into_any_element();
    }
    let steps = conv.plan.clone();
    let (done, total) = conv.plan_progress();
    let running = app.chat_responding.contains(&conv.id);
    let active = steps
        .iter()
        .position(|step| step.status == PlanStepStatus::InProgress);

    // A short, fixed-length bar: just enough to hint at overall progress
    // without stretching across the whole header.
    let segments = h_flex()
        .w(px(if compact { 56. } else { 72. }))
        .flex_shrink_0()
        .gap(px(3.))
        .children(steps.iter().map(|step| {
            let hex = match step.status {
                PlanStepStatus::Done => theme::GREEN,
                PlanStepStatus::InProgress => theme::AMBER,
                PlanStepStatus::Pending => theme::LINE,
            };
            div().flex_1().h(px(4.)).rounded(px(999.)).bg(c(hex))
        }));

    let title = if total > 0 && done == total {
        crate::i18n::tr("执行计划 · 已完成", "Plan · done")
    } else if running {
        crate::i18n::tr("执行计划 · 进行中", "Plan · in progress")
    } else {
        crate::i18n::tr("执行计划", "Plan")
    };

    let header = h_flex()
        .w_full()
        .items_center()
        .gap(px(6.))
        .child(ui::icon(IconName::ListTodo, 13., theme::AMBER_INK))
        .child(ui::tb(title, 11.5, theme::INK, ui::ui_semibold()))
        .child(ui::t(
            format!("{done}/{total}"),
            11.,
            if total > 0 && done == total {
                theme::GREEN_INK
            } else {
                theme::INK_3
            },
        ))
        .child(segments);

    let rows = v_flex()
        .w_full()
        .gap(px(4.))
        .children(steps.iter().enumerate().map(|(index, step)| {
            let is_active = active == Some(index);
            let (icon_name, hex) = match step.status {
                PlanStepStatus::Done => (IconName::CircleCheck, theme::GREEN),
                PlanStepStatus::InProgress => (IconName::LoaderCircle, theme::AMBER_INK),
                PlanStepStatus::Pending => (IconName::Circle, theme::INK_4),
            };
            let glyph: AnyElement = if is_active && running {
                ui::spinning_icon(icon_name, 12., hex).into_any_element()
            } else {
                ui::icon(icon_name, 12., hex).into_any_element()
            };
            let text_hex = match step.status {
                PlanStepStatus::Done => theme::INK_3,
                _ => theme::INK,
            };
            h_flex()
                .w_full()
                .items_start()
                .gap(px(6.))
                .child(div().flex_shrink_0().mt(px(1.)).child(glyph))
                .child(
                    ui::t(step.title.clone(), 11.5, text_hex)
                        .flex_1()
                        .min_w_0(),
                )
        }));

    v_flex()
        .w_full()
        .flex_shrink_0()
        .mb(px(6.))
        .p(px(if compact { 7. } else { 9. }))
        .gap(px(7.))
        .rounded(px(10.))
        .border_1()
        .border_color(c(theme::LINE))
        .bg(c(theme::SURFACE_SOFT))
        .child(header)
        .child(
            div()
                .id("chat-plan-steps")
                .w_full()
                .max_h(px(118.))
                .overflow_y_scroll()
                .child(rows),
        )
        .into_any_element()
}

pub fn render_bottom(
    app: &mut App,
    window: &mut Window,
    cx: &mut Context<App>,
    compact: bool,
    show_chips: bool,
) -> AnyElement {
    let _ = window;
    let mut col = if compact {
        v_flex()
            .w_full()
            .flex_shrink_0()
            .px(px(10.))
            .pb(px(10.))
    } else {
        v_flex()
            .w_full()
            .flex_shrink_0()
            .px(px(24.))
            .pt(px(10.))
            .pb(px(16.))
            .bg(c(theme::SURFACE))
            .border_t_1()
            .border_color(c(theme::LINE))
    };

    if let Some(tray) = render_tray(app, compact, cx) {
        col = col.child(tray);
    }
    col = col.child(render_selectors(app, compact, cx));
    // Computed once per frame: it rebuilds the request messages to estimate
    // the context split, so the row, the warning and the stats panel share it.
    let usage = context_usage_stats(app);
    col = col.child(render_context_row(app, &usage, compact, cx));
    if let Some(warning) = render_context_warning(app, &usage, compact) {
        col = col.child(warning);
    }
    if app.chat_stats_open {
        col = col.child(render_stats_panel(app, &usage, compact, cx));
    }
    if show_chips {
        col = col.child(render_chips(cx));
    }
    col = col.child(render_plan_panel(app, compact));
    col = col.child(render_composer_row(app, compact, cx));
    col.into_any_element()
}

/// Context usage of the active conversation against the active model's window.
struct ContextUsage {
    used: u64,
    remaining: u64,
    total: u64,
    /// Cache hit rate of the latest request (or cumulative when unknown).
    cache_hit: Option<f32>,
    /// Token split of the context currently in use.
    breakdown: chat::ContextBreakdown,
}

fn context_usage_stats(app: &App) -> ContextUsage {
    let total = app.prefs.active_model_context_size().max(1);
    let conv_id = app.chat.active_conversation.clone();
    let responding = conv_id
        .as_deref()
        .is_some_and(|id| app.chat_responding.contains(id));
    let mut breakdown = chat::ContextBreakdown::default();
    let mut used = 0u64;
    let mut cache_hit = None;
    if let Some(id) = conv_id.as_deref() {
        if let Some(conv) = app.chat.conversation(id) {
            cache_hit = conv.stats.cache_hit_rate();
            // Size of the conversation itself (full, untrimmed history): what
            // has to fit in the window. It is the baseline so the ring keeps
            // reporting the real occupancy even when the request sent to the
            // model had to be compacted or trimmed — previously the estimate
            // used the trimmed history, so the moment a conversation went over
            // the budget the ring collapsed to ~0.
            let estimate = app.estimate_conversation_context(id);
            let conv_total = estimate.as_ref().map_or(0, |e| e.total);
            if let Some(estimate) = estimate.as_ref() {
                breakdown = estimate.breakdown;
            }
            // While a turn runs the agent reports the request it is about to
            // send, which also carries this turn's tool results.
            let live = if responding {
                app.chat_context_live.get(id)
            } else {
                None
            };
            if let Some(live) = live {
                if live.total >= conv_total {
                    breakdown = live.breakdown;
                }
            }
            let live_total = live.map_or(0, |e| e.total);
            used = conv_total
                .max(live_total)
                .max(conv.stats.last_prompt_tokens);
            // A stored split that still matches the conversation came from the
            // provider and covers the tool calls of the finished turn.
            if !responding
                && conv.stats.last_prompt_tokens > 0
                && conv.stats.breakdown_matches(conv.messages.len())
            {
                breakdown = conv.stats.last_breakdown;
            }
        }
    }
    // Deliberately not clamped to `total`: a conversation that no longer fits
    // the window shows its real size (`used > total`, remaining 0) instead of
    // pretending it exactly fills the window.
    ContextUsage {
        used,
        remaining: total.saturating_sub(used),
        total,
        cache_hit,
        breakdown,
    }
}

fn context_ring(used: u64, total: u64) -> AnyElement {
    let fraction = if total == 0 {
        0.0
    } else {
        (used as f32 / total as f32).clamp(0.0, 1.0)
    };
    let percent = (fraction * 100.0).round() as u32;
    let hex = if fraction >= 0.9 {
        theme::RED
    } else if fraction >= 0.7 {
        theme::AMBER
    } else {
        theme::BRAND
    };
    let ring_color = theme::color(hex);
    let track_color = theme::color(theme::LINE);
    let diameter = 26.0_f32;
    let stroke = 3.0_f32;
    let radius = (diameter - stroke) / 2.0;

    let ring = div()
        .absolute()
        .top_0()
        .left_0()
        .size(px(diameter))
        .child(
            canvas(
                |_bounds, _window, _cx| {},
                move |bounds, _prepaint, window, _cx| {
                    let width = f32::from(bounds.size.width);
                    let height = f32::from(bounds.size.height);
                    let cx_f = f32::from(bounds.origin.x) + width / 2.0;
                    let cy_f = f32::from(bounds.origin.y) + height / 2.0;
                    let r = ((width.min(height) - stroke) / 2.0).max(0.5);
                    let builder = || {
                        PathBuilder::stroke(px(stroke)).with_style(PathStyle::Stroke(
                            StrokeOptions {
                                line_width: stroke,
                                line_cap: LineCap::Round,
                                line_join: LineJoin::Round,
                                miter_limit: 4.0,
                            },
                        ))
                    };
                    let top = point(px(cx_f), px(cy_f - r));
                    let bottom = point(px(cx_f), px(cy_f + r));
                    let radii = point(px(r), px(r));
                    let mut track = builder();
                    track.move_to(top);
                    track.arc_to(radii, px(0.), false, true, bottom);
                    track.arc_to(radii, px(0.), false, true, top);
                    if let Ok(path) = track.build() {
                        window.paint_path(path, track_color);
                    }
                    if fraction > 0.001 {
                        if fraction >= 0.999 {
                            let mut full = builder();
                            full.move_to(top);
                            full.arc_to(radii, px(0.), false, true, bottom);
                            full.arc_to(radii, px(0.), false, true, top);
                            if let Ok(path) = full.build() {
                                window.paint_path(path, ring_color);
                            }
                        } else {
                            let angle = fraction * std::f32::consts::TAU;
                            let end = point(
                                px(cx_f + r * angle.sin()),
                                px(cy_f - r * angle.cos()),
                            );
                            let mut arc = builder();
                            arc.move_to(top);
                            arc.arc_to(
                                radii,
                                px(0.),
                                angle > std::f32::consts::PI,
                                true,
                                end,
                            );
                            if let Ok(path) = arc.build() {
                                window.paint_path(path, ring_color);
                            }
                        }
                    }
                },
            )
            .size_full(),
        );

    div()
        .relative()
        .size(px(diameter))
        .flex_shrink_0()
        .child(ring)
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size(px(diameter))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .text_size(px(8.))
                        .line_height(relative(1.))
                        .font_weight(ui::ui_semibold())
                        .text_color(c(theme::INK_2))
                        .child(format!("{percent}%")),
                ),
        )
        .into_any_element()
}

fn render_context_row(
    app: &App,
    usage: &ContextUsage,
    compact: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    let cache_label = match usage.cache_hit {
        Some(rate) => crate::trf!(
            "缓存命中 {}",
            "Cache hit {}",
            chat::format_percent(rate)
        ),
        None => crate::trf!("缓存命中 —", "Cache hit —"),
    };
    let label = if compact {
        crate::trf!(
            "已用 {} · 剩 {} · {}",
            "Used {} · left {} · {}",
            chat::format_token_count(usage.used),
            chat::format_token_count(usage.remaining),
            cache_label
        )
    } else {
        crate::trf!(
            "上下文 已用 {} · 剩余 {}（共 {}）· {}",
            "Context used {} · remaining {} (total {}) · {}",
            chat::format_token_count(usage.used),
            chat::format_token_count(usage.remaining),
            chat::format_token_count(usage.total),
            cache_label
        )
    };
    let mut row = h_flex()
        .w_full()
        .pb(px(6.))
        .gap(px(6.))
        .items_center()
        .child(div().flex_1());
    if !compact {
        if let Some(model) = app.prefs.active_model_config() {
            let name = model.model.trim();
            if !name.is_empty() {
                row = row.child(ui::pill(name, theme::SURFACE_SOFT, theme::INK_3));
            }
        }
    }
    row.child(
        h_flex()
            .gap(px(5.))
            .items_center()
            .flex_shrink_0()
            .child(context_ring(usage.used, usage.total))
            .child(ui::t(label, 10.5, theme::INK_3))
            .child(stats_button(app, compact, cx)),
    )
    .into_any_element()
}

/// Warning banner shown when the conversation no longer fits the model window.
///
/// Instead of silently overwriting the earlier conversation, the composer tells
/// the user what the model actually saw: how many earlier messages were
/// summarized away (or left out entirely when the summary call failed), or
/// that the context is about to hit the limit. The local transcript is never
/// touched — only the request sent to the model is compacted.
fn render_context_warning(
    app: &App,
    usage: &ContextUsage,
    compact: bool,
) -> Option<AnyElement> {
    let conv = app.active_conversation()?;
    let summarized = conv.stats.last_summarized;
    let dropped = conv.stats.last_dropped;
    let fraction = if usage.total == 0 {
        0.0
    } else {
        (usage.used as f32 / usage.total as f32).clamp(0.0, 1.0)
    };
    let (bg, fg, text) = if dropped > 0 {
        (
            theme::RED_50,
            theme::RED_INK,
            crate::trf!(
                "上下文不足：上一轮省略了 {dropped} 条早期对话（本地记录仍保留）。建议新开对话，或在设置里调大模型的上下文大小。",
                "Context is full: the last turn left out {dropped} earlier messages (the local transcript is kept). Start a new chat, or raise the model context size in Settings."
            ),
        )
    } else if summarized > 0 {
        (
            theme::AMBER_50,
            theme::AMBER_INK,
            crate::trf!(
                "上下文不足：上一轮已把 {summarized} 条早期对话摘要压缩后再发送（本地记录仍保留）。",
                "Context is full: the last turn sent a summary of {summarized} earlier messages instead (the local transcript is kept)."
            ),
        )
    } else if fraction >= 0.8 {
        let percent = chat::format_percent(fraction);
        let used = chat::format_token_count(usage.used);
        let total = chat::format_token_count(usage.total);
        (
            theme::AMBER_50,
            theme::AMBER_INK,
            crate::trf!(
                "上下文已用 {percent}（{used} / {total}），接近模型窗口上限：继续对话会先压缩早期消息，建议新开对话或调大上下文大小。",
                "Context is {percent} full ({used} / {total}), close to the model window: continuing will compact earlier messages — start a new chat or raise the context size."
            ),
        )
    } else {
        return None;
    };
    let size = if compact { 10. } else { 10.5 };
    Some(
        h_flex()
            .w_full()
            .mb(px(6.))
            .px(px(8.))
            .py(px(5.))
            .gap(px(6.))
            .items_start()
            .rounded(px(7.))
            .bg(c(bg))
            .child(ui::icon(IconName::TriangleAlert, 11., fg))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(size))
                    .line_height(relative(1.35))
                    .text_color(c(fg))
                    .child(text),
            )
            .into_any_element(),
    )
}

/// Toggle button of the per-conversation stats panel.
fn stats_button(app: &App, compact: bool, cx: &mut Context<App>) -> impl IntoElement {
    let open = app.chat_stats_open;
    let accent = if open { theme::BRAND_600 } else { theme::INK_3 };
    ui::h_flex()
        .id(if compact {
            "compact-chat-stats"
        } else {
            "chat-stats-toggle"
        })
        .h(px(22.))
        .px(px(7.))
        .gap(px(4.))
        .items_center()
        .rounded(px(6.))
        .border_1()
        .border_color(c(if open { theme::BRAND_600 } else { theme::LINE }))
        .bg(c(if open {
            theme::BRAND_50
        } else {
            theme::SURFACE_SOFT
        }))
        .cursor_pointer()
        .hover(|s| s.border_color(c(theme::BRAND_600)))
        .child(ui::icon(IconName::LayoutDashboard, 10., accent))
        .child(ui::t(
            crate::i18n::tr("统计", "Stats"),
            10.5,
            if open { theme::BRAND_600 } else { theme::INK_2 },
        ))
        .on_click(cx.listener(|this, _, _, cx| this.toggle_chat_stats(cx)))
}

/// One row of the context split: label, bar, percentage and token count.
fn breakdown_row(
    label: String,
    tokens: u64,
    total: u64,
    color: u32,
) -> AnyElement {
    let fraction = if total == 0 {
        0.0
    } else {
        (tokens as f32 / total as f32).clamp(0.0, 1.0)
    };
    h_flex()
        .w_full()
        .gap(px(6.))
        .items_center()
        .child(
            div()
                .w(px(56.))
                .flex_shrink_0()
                .child(ui::t(label, 10., theme::INK_3)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .h(px(5.))
                .rounded(px(3.))
                .bg(c(theme::LINE_SOFT))
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(relative(fraction))
                        .rounded(px(3.))
                        .bg(c(color)),
                ),
        )
        .child(
            div()
                .w(px(34.))
                .flex_shrink_0()
                .flex()
                .justify_end()
                .child(ui::t(chat::format_percent(fraction), 10., theme::INK_3)),
        )
        .child(
            div()
                .w(px(52.))
                .flex_shrink_0()
                .flex()
                .justify_end()
                .child(ui::t(
                    chat::format_token_count(tokens),
                    10.,
                    theme::INK_2,
                )),
        )
        .into_any_element()
}

/// Stats panel of the active conversation: model call rounds, cumulative
/// token usage, cache hit rate and the token split of the context in use.
fn render_stats_panel(
    app: &App,
    usage: &ContextUsage,
    compact: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    let stats = app
        .active_conversation()
        .map(|conv| conv.stats.clone())
        .unwrap_or_default();
    let cache_text = match stats.cache_hit_rate() {
        Some(rate) => {
            let cached = if stats.last_prompt_tokens > 0 {
                stats.last_cached_tokens
            } else {
                stats.cached_tokens
            };
            format!(
                "{}（{}）",
                chat::format_percent(rate),
                chat::format_token_count(cached)
            )
        }
        None => "—".to_string(),
    };
    let mut panel = v_flex()
        .w_full()
        .rounded(px(9.))
        .bg(c(theme::SURFACE_SOFT))
        .border_1()
        .border_color(c(theme::LINE))
        .px(px(10.))
        .py(px(8.))
        .mb(px(6.))
        .gap(px(6.));
    panel = panel.child(
        h_flex()
            .w_full()
            .items_center()
            .gap(px(6.))
            .child(ui::icon(IconName::LayoutDashboard, 11., theme::BRAND_600))
            .child(ui::tb(
                crate::i18n::tr("对话统计", "Chat stats"),
                11.5,
                theme::INK,
                ui::ui_semibold(),
            ))
            .child(div().flex_1())
            .child(
                div()
                    .id(if compact {
                        "compact-chat-stats-close"
                    } else {
                        "chat-stats-close"
                    })
                    .size(px(18.))
                    .rounded(px(5.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(c(theme::LINE_SOFT)))
                    .child(ui::icon(IconName::X, 10., theme::INK_3))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_chat_stats(cx))),
            ),
    );
    // Rounds + cumulative token usage.
    panel = panel.child(
        h_flex()
            .w_full()
            .gap(px(10.))
            .items_center()
            .flex_wrap()
            .child(ui::t(
                crate::trf!("调用轮数 {}", "Rounds {}", stats.model_calls),
                10.5,
                theme::INK_2,
            ))
            .child(ui::t(
                crate::trf!(
                    "累计 {} tokens（输入 {} / 输出 {}）",
                    "Total {} tokens (prompt {} / completion {})",
                    chat::format_token_count(stats.total_tokens),
                    chat::format_token_count(stats.prompt_tokens),
                    chat::format_token_count(stats.completion_tokens)
                ),
                10.5,
                theme::INK_2,
            ))
            .child(ui::t(
                crate::trf!("缓存命中 {}", "Cache hit {}", cache_text),
                10.5,
                theme::INK_2,
            )),
    );
    // Context split of what is currently in use.
    let total = usage.used.max(1);
    panel = panel.child(ui::t(
        crate::trf!(
            "当前上下文占用 {}（{}）",
            "Current context {} ({})",
            chat::format_token_count(usage.used),
            chat::format_token_count(usage.total)
        ),
        10.,
        theme::INK_3,
    ));
    panel = panel
        .child(breakdown_row(
            crate::i18n::tr("系统提示", "System").to_string(),
            usage.breakdown.system,
            total,
            theme::BRAND,
        ))
        .child(breakdown_row(
            crate::i18n::tr("工具定义", "Tools").to_string(),
            usage.breakdown.tools,
            total,
            theme::VIOLET,
        ))
        .child(breakdown_row(
            crate::i18n::tr("对话历史", "History").to_string(),
            usage.breakdown.history,
            total,
            theme::GREEN,
        ))
        .child(breakdown_row(
            crate::i18n::tr("工具结果", "Tool results").to_string(),
            usage.breakdown.tool_results,
            total,
            theme::AMBER,
        ))
        .child(breakdown_row(
            crate::i18n::tr("其他", "Other").to_string(),
            usage.breakdown.other,
            total,
            theme::INK_4,
        ));
    panel.into_any_element()
}

fn render_selectors(app: &App, compact: bool, cx: &mut Context<App>) -> AnyElement {
    let (permission, mode) = app
        .active_conversation()
        .map(|conv| (conv.permission.effective(conv.mode), conv.mode))
        .unwrap_or_default();
    let tray = app.chat_tray;
    let permission_open = tray == Some(ChatTray::Permission);
    let mode_open = tray == Some(ChatTray::Mode);
    let (perm_bg, perm_fg, perm_icon) = permission_style(permission);
    let (mode_bg, mode_fg, mode_icon) = mode_style(mode);

    let perm_btn = ui::h_flex()
        .id("chat-permission-trigger")
        .h(px(28.))
        .px(px(7.))
        .gap(px(5.))
        .items_center()
        .rounded(px(8.))
        .border_1()
        .border_color(c(if permission_open {
            theme::BRAND_600
        } else {
            theme::LINE
        }))
        .bg(c(if permission_open {
            theme::BRAND_50
        } else {
            theme::SURFACE_SOFT
        }))
        .cursor_pointer()
        .hover(|s| s.border_color(c(theme::BRAND_600)))
        .child(
            div()
                .size(px(18.))
                .rounded(px(5.))
                .bg(c(perm_bg))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .child(ui::icon(perm_icon, 11., perm_fg)),
        )
        .child(ui::t(
            crate::trf!("权限：{}", "Permission: {}", permission.label()),
            11.,
            if permission_open {
                theme::BRAND_600
            } else {
                theme::INK_2
            },
        ))
        .child(ui::icon(IconName::ChevronDown, 10., theme::INK_4))
        .on_click(cx.listener(|this, _, _, cx| {
            this.toggle_chat_tray(ChatTray::Permission, cx);
        }));

    let mode_btn = ui::h_flex()
        .id("chat-mode-trigger")
        .h(px(28.))
        .px(px(7.))
        .gap(px(5.))
        .items_center()
        .rounded(px(8.))
        .border_1()
        .border_color(c(if mode_open {
            theme::BRAND_600
        } else {
            theme::LINE
        }))
        .bg(c(if mode_open {
            theme::BRAND_50
        } else {
            theme::SURFACE_SOFT
        }))
        .cursor_pointer()
        .hover(|s| s.border_color(c(theme::BRAND_600)))
        .child(
            div()
                .size(px(18.))
                .rounded(px(5.))
                .bg(c(mode_bg))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .child(ui::icon(mode_icon, 11., mode_fg)),
        )
        .child(ui::t(
            crate::trf!("模式：{}", "Mode: {}", mode.label()),
            11.,
            if mode_open {
                theme::BRAND_600
            } else {
                theme::INK_2
            },
        ))
        .child(ui::icon(IconName::ChevronDown, 10., theme::INK_4))
        .on_click(cx.listener(|this, _, _, cx| {
            this.toggle_chat_tray(ChatTray::Mode, cx);
        }));

    let mut row = h_flex()
        .w_full()
        .pb(px(6.))
        .gap(px(6.))
        .items_center()
        .child(perm_btn)
        .child(mode_btn);
    if !compact {
        row = row
            .child(div().flex_1())
            .child(ui::t(crate::i18n::tr("权限与模式按对话保存", "Permission and mode are saved per chat"), 10.5, theme::INK_4));
    }
    row.into_any_element()
}

fn render_tray(app: &App, compact: bool, cx: &mut Context<App>) -> Option<AnyElement> {
    let tray = app.chat_tray?;
    let (active_permission, active_mode) = app
        .active_conversation()
        .map(|conv| (conv.permission.effective(conv.mode), conv.mode))
        .unwrap_or_default();
    let mut card = v_flex()
        .w_full()
        .mb(px(6.))
        .p(px(if compact { 6. } else { 8. }))
        .rounded(px(10.))
        .border_1()
        .border_color(c(theme::LINE))
        .bg(c(theme::SURFACE_SOFT))
        .gap(px(2.));

    match tray {
        ChatTray::Permission => {
            card = card.child(
                div()
                    .px(px(6.))
                    .pt(px(2.))
                    .pb(px(4.))
                    .child(ui::eyebrow(crate::i18n::tr("对话权限", "Chat permission"), theme::INK_4)),
            );
            if matches!(active_mode, ChatMode::Ask) {
                // 问答模式固定只读：权限不是可选项，这里只说明当前生效状态。
                card = card.child(
                    div().px(px(7.)).py(px(6.)).child(ui::t(
                        crate::i18n::tr(
                            "问答模式固定为只读：只解释与回答，不改文件也不执行命令。切到「编辑」或「调试」后可选择权限。",
                            "Ask mode is always read-only: it only explains and answers, without editing files or running commands. Switch to Edit or Debug to pick a permission.",
                        ),
                        if compact { 10. } else { 10.5 },
                        theme::INK_3,
                    )),
                );
            } else {
                for (index, option) in PermissionMode::ALL.into_iter().enumerate() {
                    let (bg, fg, icon) = permission_style(option);
                    let selected = option == active_permission;
                    let row = ui::h_flex()
                        .id(("tray-perm", index))
                        .w_full()
                        .px(px(7.))
                        .py(px(6.))
                        .gap(px(8.))
                        .items_start()
                        .rounded(px(7.))
                        .cursor_pointer()
                        .when(selected, |s| s.bg(c(theme::BRAND_50)))
                        .when(!selected, |s| s.hover(|h| h.bg(c(theme::SURFACE))))
                        .child(
                            div()
                                .size(px(22.))
                                .rounded(px(6.))
                                .bg(c(bg))
                                .flex()
                                .items_center()
                                .justify_center()
                                .flex_shrink_0()
                                .child(ui::icon(icon, 12., fg)),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(1.))
                                .child(ui::tb(
                                    option.label(),
                                    11.5,
                                    if selected {
                                        theme::BRAND_600
                                    } else {
                                        theme::INK
                                    },
                                    ui::ui_medium(),
                                ))
                                .child(ui::t(
                                    option.desc(),
                                    if compact { 10. } else { 10.5 },
                                    theme::INK_3,
                                )),
                        )
                        .when(selected, |s| {
                            s.child(ui::icon(IconName::Check, 13., theme::BRAND_600))
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.set_permission_mode(option, window, cx);
                        }));
                        card = card.child(row);
                }
            }
        }
        ChatTray::Mode => {
            card = card.child(
                div()
                    .px(px(6.))
                    .pt(px(2.))
                    .pb(px(4.))
                    .child(ui::eyebrow(crate::i18n::tr("对话模式", "Chat mode"), theme::INK_4)),
            );
            for (index, option) in ChatMode::ALL.into_iter().enumerate() {
                let (bg, fg, icon) = mode_style(option);
                let selected = option == active_mode;
                let row = ui::h_flex()
                    .id(("tray-mode", index))
                    .w_full()
                    .px(px(7.))
                    .py(px(6.))
                    .gap(px(8.))
                    .items_start()
                    .rounded(px(7.))
                    .cursor_pointer()
                    .when(selected, |s| s.bg(c(theme::BRAND_50)))
                    .when(!selected, |s| s.hover(|h| h.bg(c(theme::SURFACE))))
                    .child(
                        div()
                            .size(px(22.))
                            .rounded(px(6.))
                            .bg(c(bg))
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .child(ui::icon(icon, 12., fg)),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(ui::tb(
                                option.label(),
                                11.5,
                                if selected {
                                    theme::BRAND_600
                                } else {
                                    theme::INK
                                },
                                ui::ui_medium(),
                            ))
                            .child(ui::t(
                                option.desc(),
                                if compact { 10. } else { 10.5 },
                                theme::INK_3,
                            )),
                    )
                    .when(selected, |s| {
                        s.child(ui::icon(IconName::Check, 13., theme::BRAND_600))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_chat_mode(option, cx);
                    }));
                card = card.child(row);
            }
        }
    }

    Some(card.into_any_element())
}

fn chip(id: &'static str, label: &'static str, cx: &mut Context<App>) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(24.))
        .px(px(9.))
        .rounded(px(999.))
        .bg(c(theme::SURFACE_SOFT))
        .border_1()
        .border_color(c(theme::LINE))
        .flex()
        .items_center()
        .cursor_pointer()
        .text_size(px(11.))
        .text_color(c(theme::INK_2))
        .hover(|s| s.bg(c(theme::BRAND_50)))
        .child(label)
        .on_click(cx.listener(move |this, _, window, cx| {
            this.send_ai_chip(label, window, cx);
        }))
}

fn render_chips(cx: &mut Context<App>) -> AnyElement {
    h_flex()
        .w_full()
        .pb(px(6.))
        .gap(px(6.))
        .items_center()
        .child(chip("ai-chip-export", crate::i18n::tr("导出 CSV", "Export CSV"), cx))
        .child(chip("ai-chip-filter", crate::i18n::tr("按日期筛选", "Filter by date"), cx))
        .into_any_element()
}

fn render_composer_row(app: &App, compact: bool, cx: &mut Context<App>) -> AnyElement {
    let active_id = app.chat.active_conversation.clone().unwrap_or_default();
    let responding = app.chat_responding.contains(&active_id);
    // Sending stays available while a reply streams: a new request interrupts
    // the running turn instead of waiting for it to finish.
    let send_button = div()
        .id("ai-send")
        .size(px(if compact { 28. } else { 32. }))
        .rounded(px(7.))
        .bg(c(theme::BRAND))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|s| s.bg(c(theme::BRAND_600)))
        .child(ui::icon(
            IconName::Send,
            if compact { 14. } else { 15. },
            theme::SURFACE,
        ))
        .on_click(cx.listener(|this, _, window, cx| {
            let text = this.ws.ai_input.read(cx).value().to_string();
            if text.trim().is_empty() {
                return;
            }
            this.ws
                .ai_input
                .update(cx, |state, cx| state.set_value(String::new(), window, cx));
            this.send_ai_message(&text, window, cx);
        }));
    let stop_button = div()
        .id("ai-stop")
        .size(px(if compact { 28. } else { 32. }))
        .rounded(px(7.))
        .bg(c(theme::SURFACE_SOFT))
        .border_1()
        .border_color(c(theme::LINE))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|s| s.bg(c(theme::LINE_SOFT)))
        .child(
            div()
                .size(px(if compact { 9. } else { 10. }))
                .rounded(px(2.))
                .bg(c(theme::INK_2)),
        )
        .on_click(cx.listener(|this, _, _window, cx| {
            this.stop_ai_message(cx);
        }));
    let mut actions = h_flex().gap(px(6.)).items_center().child(send_button);
    if responding {
        actions = actions.child(stop_button);
    }
    v_flex()
        .w_full()
        .gap(px(4.))
        .child(
            h_flex()
                .id("chat-composer-box")
                .w_full()
                .p(px(6.))
                .gap(px(6.))
                .flex_shrink_0()
                .items_end()
                .rounded(px(10.))
                .border_1()
                .border_color(c(theme::LINE))
                .bg(c(theme::SURFACE))
                .cursor_text()
                // 点击输入框任意位置（含内边距）都把焦点交给输入框，显示光标。
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        this.ws
                            .ai_input
                            .update(cx, |state, cx| state.focus(window, cx));
                    }),
                )
                .child(
                    div().flex_1().min_w_0().child(
                        // Height follows the content (`auto_grow(1, 10)` on the
                        // state): one row when empty, up to 10 rows, then it
                        // scrolls. No fixed `.h()` here — that would pin the box
                        // to one height and defeat the auto-grow.
                        Textarea::new(&app.ws.ai_input)
                            .appearance(false)
                            .bordered(false)
                            .w_full()
                            .px(px(6.))
                            .text_size(px(if compact { 12. } else { 12.5 }))
                            .text_color(c(theme::INK)),
                    ),
                )
                .child(actions),
        )
        .child(ui::t(
            if responding {
                crate::i18n::tr(
                    "Enter 立即发送并中断当前执行，Shift + Enter 换行",
                    "Enter sends and interrupts the running turn, Shift + Enter for a new line",
                )
            } else {
                crate::i18n::tr(
                    "Enter 发送，Shift + Enter 换行",
                    "Enter to send, Shift + Enter for a new line",
                )
            },
            10.5,
            theme::INK_4,
        ))
        .into_any_element()
}

// -------------------------------------------------------------------------
// Open working directory modal
// -------------------------------------------------------------------------

pub fn render_open_dir_modal(
    app: &mut App,
    _window: &mut Window,
    cx: &mut Context<App>,
) -> AnyElement {
    let mut recent: Vec<(String, String)> = app
        .chat
        .projects
        .iter()
        .map(|project| (project.path.clone(), project.name.clone()))
        .collect();
    recent.sort_by(|a, b| a.1.cmp(&b.1));
    recent.truncate(4);

    let remote_mode = app.open_dir_remote;

    let mut dialog = v_flex()
        .w(px(540.))
        .p(px(22.))
        .rounded(px(16.))
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .shadow_lg()
        .gap(px(12.))
        .child(
            div()
                .size(px(38.))
                .rounded(px(10.))
                .bg(c(theme::BRAND_50))
                .flex()
                .items_center()
                .justify_center()
                .child(ui::icon(IconName::FolderPlus, 18., theme::BRAND_600)),
        )
        .child(
            v_flex()
                .gap(px(4.))
                .child(ui::tb(
                    crate::i18n::tr("打开工作目录", "Open working directory"),
                    16.,
                    theme::INK,
                    ui::ui_semibold(),
                ))
                .child(ui::t(
                    crate::i18n::tr("每个工作目录会自动创建为一个项目，不同目录对应不同项目；对话记录按项目分组保存。", "Each working directory becomes a project automatically; different directories are separate projects and chats are grouped by project."),
                    12.,
                    theme::INK_3,
                )),
        )
        // Local / remote segmented toggle.
        .child(
            h_flex()
                .gap(px(2.))
                .p(px(3.))
                .rounded(px(8.))
                .bg(c(theme::SURFACE_SOFT))
                .border_1()
                .border_color(c(theme::LINE))
                .items_center()
                .child(
                    h_flex()
                        .id("open-dir-mode-local")
                        .h(px(26.))
                        .px(px(12.))
                        .gap(px(5.))
                        .items_center()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .when(!remote_mode, |s| s.bg(c(theme::BRAND_600)))
                        .child(ui::icon(
                            IconName::Folder,
                            12.,
                            if remote_mode { theme::INK_3 } else { theme::SURFACE },
                        ))
                        .child(ui::t(
                            crate::i18n::tr("本地", "Local"),
                            12.,
                            if remote_mode { theme::INK_2 } else { theme::SURFACE },
                        ))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_dir_set_remote(false, window, cx);
                        })),
                )
                .child(
                    h_flex()
                        .id("open-dir-mode-remote")
                        .h(px(26.))
                        .px(px(12.))
                        .gap(px(5.))
                        .items_center()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .when(remote_mode, |s| s.bg(c(theme::BRAND_600)))
                        .child(ui::icon(
                            IconName::Globe,
                            12.,
                            if remote_mode { theme::SURFACE } else { theme::INK_3 },
                        ))
                        .child(ui::t(
                            crate::i18n::tr("远程", "Remote"),
                            12.,
                            if remote_mode { theme::SURFACE } else { theme::INK_2 },
                        ))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_dir_set_remote(true, window, cx);
                        })),
                ),
        );

    // Remote host picker (only shown in remote mode).
    if remote_mode {
        let hosts = app.prefs.hosts.clone();
        let selected = app.open_dir_host.clone();
        let mut host_row = h_flex().w_full().gap(px(6.)).flex_wrap();
        if hosts.is_empty() {
            host_row = host_row.child(ui::t(
                crate::i18n::tr(
                    "还没有保存的远程主机，请先在「远程 Linux」中连接并保存。",
                    "No saved remote hosts yet; connect and save one in Remote Linux first.",
                ),
                11.5,
                theme::INK_4,
            ));
        }
        for (host_index, host) in hosts.into_iter().enumerate() {
            let name = host.name.clone();
            let is_selected = selected.as_deref() == Some(host.name.as_str());
            host_row = host_row.child(
                h_flex()
                    .id(("open-dir-host", host_index))
                    .h(px(26.))
                    .px(px(9.))
                    .gap(px(5.))
                    .items_center()
                    .rounded(px(999.))
                    .cursor_pointer()
                    .when(is_selected, |s| s.bg(c(theme::BRAND_600)))
                    .when(!is_selected, |s| {
                        s.bg(c(theme::SURFACE_SOFT))
                            .border_1()
                            .border_color(c(theme::LINE))
                            .hover(|h| h.border_color(c(theme::BRAND_600)))
                    })
                    .child(ui::icon(
                        IconName::Globe,
                        10.,
                        if is_selected { theme::SURFACE } else { theme::INK_3 },
                    ))
                    .child(ui::t(
                        name.clone(),
                        11.5,
                        if is_selected { theme::SURFACE } else { theme::INK_2 },
                    ))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_dir_select_host(&name, window, cx);
                    })),
            );
        }
        dialog = dialog.child(
            v_flex()
                .gap(px(6.))
                .child(ui::eyebrow(crate::i18n::tr("远程主机", "Remote host"), theme::INK_3))
                .child(host_row),
        );
    }

    let browse_label = if remote_mode {
        crate::i18n::tr("浏览", "Browse")
    } else {
        crate::i18n::tr("浏览…", "Browse…")
    };
    let browse_button = ui::btn_outline(
        if remote_mode {
            "open-dir-browse-remote"
        } else {
            "open-dir-browse-local"
        },
        browse_label,
    )
    .h(px(36.))
    .px(px(12.))
    .on_click(cx.listener(move |this, _, window, cx| {
        if remote_mode {
            let dir = this.open_dir_input.read(cx).value().to_string();
            this.open_dir_browse_remote(&dir, window, cx);
        } else {
            this.open_dir_browse_local(window, cx);
        }
    }));

    dialog = dialog.child(
        v_flex()
            .gap(px(6.))
            .child(ui::eyebrow(
                if remote_mode {
                    crate::i18n::tr("远程工作目录路径", "Remote working directory path")
                } else {
                    crate::i18n::tr("工作目录路径", "Working directory path")
                },
                theme::INK_3,
            ))
            .child(
                h_flex()
                    .w_full()
                    .gap(px(6.))
                    .items_center()
                    .child(
                        div().flex_1().min_w_0().child(ui::field(
                            &app.open_dir_input,
                            "open-dir-input",
                            36.,
                            theme::SURFACE_SOFT,
                            theme::LINE,
                            theme::INK,
                        )),
                    )
                    .child(browse_button),
            ),
    );

    // Remote directory browser (only in remote mode once browsing started).
    if remote_mode
        && (app.open_dir_browse_loading
            || !app.open_dir_browse_dir.is_empty()
            || app.open_dir_browse_error.is_some())
    {
        let dir_label = if app.open_dir_browse_dir.is_empty() {
            "~".to_string()
        } else {
            app.open_dir_browse_dir.clone()
        };
        // Show the host too: "host:/dir" makes it obvious what is being listed.
        let dir_label = match app.open_dir_host.clone() {
            Some(host) if !host.is_empty() => format!("{host}:{dir_label}"),
            _ => dir_label,
        };
        let entry_count = app.open_dir_browse_entries.len();
        let count_label = if entry_count > 0 {
            format!(" · {entry_count}")
        } else {
            String::new()
        };
        let mut panel = v_flex()
            .w_full()
            .gap(px(4.))
            .p(px(6.))
            .rounded(px(8.))
            .bg(c(theme::SURFACE_SOFT))
            .border_1()
            .border_color(c(theme::LINE))
            .child(
                h_flex()
                    .w_full()
                    .gap(px(6.))
                    .items_center()
                    .child(ui::icon(IconName::Globe, 12., theme::INK_3))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .child(ui::mono(
                                format!("{}{}", chat::truncate_chars(&dir_label, 40), count_label),
                                11.,
                                theme::INK_2,
                            )),
                    )
                    .child(
                        ui::btn_soft("open-dir-browse-root", "/")
                            .h(px(24.))
                            .px(px(8.))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_dir_browse_remote_root(window, cx);
                            })),
                    )
                    .child(
                        ui::btn_soft("open-dir-browse-up", crate::i18n::tr("上级", "Up"))
                            .h(px(24.))
                            .px(px(8.))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_dir_browse_remote_up(window, cx);
                            })),
                    )
                    .child(
                        ui::btn_soft(
                            "open-dir-browse-pick",
                            crate::i18n::tr("用此目录", "Use this dir"),
                        )
                        .h(px(24.))
                        .px(px(8.))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_dir_browse_remote_pick(window, cx);
                        })),
                    ),
            );
        if app.open_dir_browse_loading {
            panel = panel.child(ui::t(
                crate::i18n::tr("正在读取远程目录…", "Loading remote directory…"),
                11.5,
                theme::INK_4,
            ));
        } else if let Some(err) = app.open_dir_browse_error.clone() {
            panel = panel.child(ui::t(err, 11.5, theme::RED_INK));
        } else if app.open_dir_browse_entries.is_empty() {
            panel = panel.child(ui::t(
                crate::i18n::tr(
                    "该目录下没有文件或目录（.git / node_modules / target 已隐藏）",
                    "No files or directories here (.git / node_modules / target are hidden)",
                ),
                11.5,
                theme::INK_4,
            ));
        } else {
            let mut list = v_flex()
                .id("open-dir-browse-list")
                .w_full()
                .gap(px(2.))
                .max_h(px(200.))
                .overflow_y_scroll();
            for (index, (name, is_dir)) in app.open_dir_browse_entries.clone().into_iter().enumerate() {
                // Dotfiles are listed too (dimmed): a home directory may hold
                // nothing else, and hiding them looked like an empty dir.
                let hidden = name.starts_with('.');
                let ink = if hidden { theme::INK_4 } else { theme::INK_2 };
                let mut row = h_flex()
                    .id(("open-dir-browse-entry", index))
                    .w_full()
                    .h(px(26.))
                    .px(px(6.))
                    .gap(px(6.))
                    .items_center()
                    .rounded(px(6.));
                if is_dir {
                    let label = name.clone();
                    row = row
                        .cursor_pointer()
                        .hover(|s| s.bg(c(theme::BRAND_50)))
                        .child(ui::icon(
                            IconName::Folder,
                            12.,
                            if hidden { theme::INK_4 } else { theme::BRAND_600 },
                        ))
                        .child(ui::t(name, 12., ink))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_dir_browse_remote_enter(&label, window, cx);
                        }));
                } else {
                    row = row
                        .child(ui::icon(IconName::FileText, 12., theme::INK_4))
                        .child(ui::t(name, 12., ink));
                }
                list = list.child(row);
            }
            panel = panel.child(list);
        }
        dialog = dialog.child(panel);
    }

    if let Some(err) = &app.open_dir_error {
        dialog = dialog.child(
            div()
                .w_full()
                .p(px(9.))
                .rounded(px(8.))
                .bg(c(theme::RED_50))
                .child(ui::t(err.clone(), 11.5, theme::RED_INK)),
        );
    }

    if !recent.is_empty() {
        let mut list = v_flex()
            .w_full()
            .gap(px(4.))
            .child(ui::eyebrow(crate::i18n::tr("最近项目", "Recent projects"), theme::INK_4));
        for (index, (path, name)) in recent.into_iter().enumerate() {
            let path_for_click = path.clone();
            let row = ui::h_flex()
                .id(("open-dir-recent", index))
                .w_full()
                .h(px(36.))
                .px(px(9.))
                .gap(px(8.))
                .items_center()
                .rounded(px(8.))
                .border_1()
                .border_color(c(theme::LINE_SOFT))
                .bg(c(theme::SURFACE_SOFT))
                .cursor_pointer()
                .hover(|s| {
                    s.bg(c(theme::BRAND_50))
                        .border_color(c(theme::BRAND_600))
                })
                .child(ui::icon(IconName::Folder, 13., theme::INK_3))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .child(ui::tb(name, 12., theme::INK_2, ui::ui_medium())),
                )
                .child(ui::mono(
                    chat::truncate_chars(&path, 38),
                    10.5,
                    theme::INK_4,
                ))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_dir_and_close(&path_for_click, window, cx);
                }));
            list = list.child(row);
        }
        dialog = dialog.child(list);
    }

    dialog = dialog.child(
        h_flex()
            .gap(px(8.))
            .justify_end()
            .items_center()
            .child(
                ui::btn_outline("open-dir-cancel", crate::i18n::tr("取消", "Cancel"))
                    .h(px(34.))
                    .px(px(16.))
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_open_dir(cx))),
            )
            .child(
                ui::btn_primary("open-dir-submit", crate::i18n::tr("打开并创建项目", "Open and create project"))
                    .h(px(34.))
                    .px(px(16.))
                    .child(ui::icon(IconName::FolderOpen, 14., theme::SURFACE))
                    .on_click(cx.listener(|this, _, window, cx| this.submit_open_dir(window, cx))),
            ),
    );

    div()
        .id("open-dir-overlay")
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .bg(hsla(0.6, 0.3, 0.12, 0.38))
        .flex()
        .items_center()
        .justify_center()
        .occlude()
        .child(dialog)
        .into_any_element()
}
