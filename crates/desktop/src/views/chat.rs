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
    App, ChatMode, ChatPicker, ChatTray, DevTab, ItemTrayAction, PermissionChoice,
    PermissionMenu, PermissionMode, PickerKind, RequirementConfirmation, Role, ToolTrace,
    ALLOW_CHAT, ALLOW_FOREVER, ALLOW_ONCE, DENY_CHAT, DENY_FOREVER, DENY_ONCE,
};
use crate::chat::{self, ConfirmationKind};
use crate::core::prefs::{self, ReasoningEffort};
use crate::ui::theme;
use crate::ui::{self, c};

/// 输入框高度拖动：把手上按下时携带的拖拽载荷类型（GPUI 靠载荷类型区分一次拖拽）。
struct ComposerGrip;

/// 拖动时跟着指针的空预览：拖高度不需要额外画面。
struct ComposerGripGhost;

impl Render for ComposerGripGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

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

/// Geometry of the right-hand quick jump rail. The 「我发过的消息」card is a
/// sibling of the rail (see `render_messages`), so it needs these metrics to
/// line up with the entries the pointer hovers.
const JUMP_RAIL_TOP: f32 = 12.;
const JUMP_RAIL_RIGHT: f32 = 14.;
const JUMP_ENTRY: f32 = 18.;
const JUMP_ENTRY_GAP: f32 = 4.;

/// 轨道最多画多少枚符号（最近的那些）。卡片列的是**全部**用户消息，所以它跟符号
/// 对得上的那一段就是这么多行。
const JUMP_RAIL_SLOTS: usize = 14;

/// 一个符号 / 一行的竖排步长：行与符号同高（`JUMP_ENTRY`）、同间距（`JUMP_ENTRY_GAP`），
/// 卡片里的第 i 行才正好压在第 i 枚符号上。
const JUMP_PITCH: f32 = JUMP_ENTRY + JUMP_ENTRY_GAP;

/// 「我发过的消息」卡片的宽度。
const JUMP_CARD_W: f32 = 288.;

/// 卡片自己的外框 / 内衬 / 抬头高度：卡片顶边到第一行顶边的那一段，用来把整张卡片
/// 上移这么多，行 `i` 的顶边才等于 `jump_entry_top(i)`。
const JUMP_CARD_PAD: f32 = 6.;
const JUMP_CARD_BORDER: f32 = 1.;
const JUMP_CARD_HEAD_H: f32 = 20.;
const JUMP_CARD_HEAD_RULE: f32 = 1.;
const JUMP_CARD_GAP: f32 = 1.;
const JUMP_CARD_ROWS_OFFSET: f32 = JUMP_CARD_BORDER
    + JUMP_CARD_PAD
    + JUMP_CARD_HEAD_H
    + JUMP_CARD_GAP
    + JUMP_CARD_HEAD_RULE
    + JUMP_CARD_GAP;

/// 卡片列表的高度上限 = 与轨道同样多的行数，指针停在任意一枚符号上时它对应的
/// 那一行都在可见范围内；更早的消息在卡片里往上翻。
const JUMP_CARD_LIST_MAX_H: f32 = JUMP_RAIL_SLOTS as f32 * JUMP_PITCH - JUMP_ENTRY_GAP;

/// Wrapper-relative top of the jump entry at `slot` (0-based, counted from the
/// first entry actually drawn — the rail starts at the top-most symbol now).
fn jump_entry_top(slot: usize) -> f32 {
    JUMP_RAIL_TOP + slot as f32 * JUMP_PITCH
}

/// 卡片列表锚到第 `row` 行（与第一枚符号对得上的那一行）之后应有的滚动偏移。
/// GPUI 的偏移是从内容顶边算起的负距离，一行一个 `JUMP_PITCH`，所以「第 `row`
/// 行顶到可视区顶端」就是 `-row * JUMP_PITCH`。
fn jump_card_anchor_offset(row: usize) -> f32 {
    -(row as f32 * JUMP_PITCH)
}

/// 一行预览：一条用户消息在「我发过的消息」卡片里显示的样子（首个非空行，
/// 超长截断）。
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
        crate::ui::i18n::tr("（空消息）", "(empty message)").into()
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
    // 新对话（还没有用户消息）：消息区顶部显示三张能力卡。
    let fresh_capability = app
        .active_conversation()
        .filter(|conv| conv.is_fresh())
        .map(|conv| conv.capability);
    // 只显示最终输出：员工单聊 / 员工群聊，以及点名了团队成员协作的对话（普通 /
    // 开发者模式的「拉群协作」）。这些对话里思考、工具调用、中间轮文本都不上屏，
    // 聊天区只留大模型完成后的结论。
    let final_only = app
        .active_conversation()
        .is_some_and(|conv| conv.shows_final_output_only());
    let prompt_idx = messages.iter().rposition(|m| m.commit_prompt);
    let other_target = app.chat_other_target.clone();
    let conv_id = app.chat.active_conversation.clone().unwrap_or_default();
    // 这条对话所属项目的员工名单（员工是项目级的数据）。
    let roster: Vec<chat::TeamMember> = app.roster_of_conversation(&conv_id).to_vec();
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
    let scroll = crate::chat::live::scroll_handle(&scroll_key);
    crate::chat::live::sync_auto_scroll(&scroll_key, &scroll, user_positions.len());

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

    if let Some(capability) = fresh_capability {
        // 新对话空态：先选能力（创意设计 / 代码编辑 / 普通），选完自动进入对应的
        // 工作面并捆绑合适的技能。没有工作目录的对话（既没绑项目也没临时选文件夹）
        // 「代码编辑」不能选。
        let no_workspace = !app.conversation_has_workspace(&conv_id);
        chat = chat.child(capability_cards(capability, compact, no_workspace, cx));
    }
    if messages.is_empty() {
        chat = chat.child(
            v_flex()
                .w_full()
                .py(px(24.))
                .items_center()
                .gap(px(6.))
                .child(ui::icon(IconName::Sparkles, 22., theme::INK_4))
                .child(ui::t(
                    crate::ui::i18n::tr("描述你的需求，有歧义时我会先与你确认。", "Describe your request; I will ask to confirm when anything is ambiguous."),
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
                let edit_label = crate::ui::i18n::tr("编辑", "Edit");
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
                                    .text_size(px(ui::chat_font_size()))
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
                        // 这条消息用 `/技能名` 引用的技能：气泡里按芯片列出来。
                        .when(!msg.skills.is_empty(), |s| {
                            s.child(user_skill_chips(
                                &msg.skills,
                                app.skill_project_key().as_deref(),
                                compact,
                            ))
                        })
                        .child(footer),
                );
            }
            Role::Ai => {
                let has_text = !msg.text.trim().is_empty();
                // 员工发言（单聊 / 群聊 / 拉群协作）：正文上方标出「姓名 · 角色」，
                // 谁说了什么一眼分得清，头像也用这位员工的；普通对话里 AI 回复
                // 仍是默认助手样式。员工被删掉 / 老数据 / 远程项目还没读到名单时
                // 走内置名单兜底（见 `chat::resolve_member`），不会退化成助手气泡。
                let speaker = msg
                    .speaker
                    .as_deref()
                    .and_then(|id| chat::resolve_member(&roster, id));
                let mut body = v_flex()
                    .flex_1()
                    .min_w_0()
                    .when(compact, |s| s.max_w(px(COMPACT_REPLY_MAX_W)))
                    .gap(px(6.));
                if let Some(member) = speaker.as_deref() {
                    body = body.child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .gap(px(5.))
                            .child(ui::tb(
                                member.name().to_string(),
                                12.,
                                theme::INK,
                                ui::ui_semibold(),
                            ))
                            .when(!member.role().trim().is_empty(), |s| {
                                s.child(ui::pill(
                                    member.role().to_string(),
                                    theme::LINE_SOFT,
                                    member.hue,
                                ))
                            }),
                    );
                }

                // Timeline of this reply: each round's thinking, tool calls and
                // confirmation card render in the order they happened, so a
                // confirmation stays right where the model asked it.
                //
                // Only the newest `VISIBLE_ROUNDS` rounds are rendered: a long
                // turn can accumulate hundreds of them (each with a thinking
                // panel and a pile of tool cards), and laying all of them out
                // on every frame was what made the message list cost megabytes
                // of text shaping per frame. The rest collapse behind one
                // clickable bar, which reveals them a page at a time for the
                // same reason — one click must not put hundreds of rounds into
                // a single frame.
                let rounds_key = format!("rounds:{conv_id}:m{index}");
                let extra = crate::chat::live::extra_rounds(&rounds_key);
                let shown = VISIBLE_ROUNDS.saturating_add(extra);
                // 员工单聊 / 群聊与点名的「拉群协作」不画过程（见 `final_only`），
                // 普通编程对话照旧。
                let timeline: &[chat::AgentRound] = if final_only {
                    &[]
                } else {
                    &msg.rounds
                };
                // 任务完成后整个过程（思考、工具调用、中间轮文本）收起，只留最终输出，
                // 这条标题条是展开 / 收起它的开关。没有最终输出可留的回复（这一轮只有
                // 过程）不收起，否则气泡里会什么都不剩；搜索时也不收起，否则命中在过程
                // 里的关键字会被藏起来。
                let process_key = format!("{conv_id}:m{index}:process");
                let collapsible = has_text && !timeline.is_empty();
                let process_open = !collapsible
                    || !find_query.trim().is_empty()
                    || crate::chat::live::panel_open_with_default(&process_key, false);
                if collapsible {
                    let steps: usize = timeline.iter().map(|round| round.tools.len()).sum();
                    body = body.child(process_bar(
                        &process_key,
                        timeline.len(),
                        steps,
                        process_open,
                        cx,
                    ));
                }
                let hidden = timeline.len().saturating_sub(shown);
                if process_open && (hidden > 0 || extra > 0) {
                    body = body.child(earlier_rounds_bar(&rounds_key, hidden, extra, cx));
                }
                // 收起时把起点推到末尾，下面这一圈就一轮都不画。
                let first_round = if process_open {
                    timeline.len().saturating_sub(shown)
                } else {
                    timeline.len()
                };
                for (round_index, round) in timeline.iter().enumerate().skip(first_round) {
                    if !round.reasoning.trim().is_empty() {
                        body = body.child(crate::chat::live::render_thinking_panel(
                            format!("{conv_id}:m{index}:r{round_index}:think"),
                            &round.reasoning,
                            false,
                            crate::chat::live::PANEL_DEFAULT_OPEN,
                            cx,
                        ));
                    }
                    // Text the model streamed before the tool calls of this
                    // round: kept in place so the timeline reads in order
                    // instead of collapsing into the final answer.
                    if !round.content.trim().is_empty() {
                        let text_body: AnyElement = if find_query.trim().is_empty() {
                            crate::ui::md::render_markdown(
                                SharedString::from(format!(
                                    "{}-round-md-{index}-{round_index}",
                                    if compact { "compact" } else { "chat" }
                                )),
                                &round.content,
                            )
                        } else {
                            div()
                                .w_full()
                                .text_size(px(ui::chat_font_size()))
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
                                None,
                                compact,
                                cx,
                            ));
                        }
                    }
                }

                // 最终回答显示在最新处，也就是思考与工具输出之下。
                if has_text {
                    let text_body: AnyElement = if find_query.trim().is_empty() {
                        crate::ui::md::render_markdown(
                            SharedString::from(format!(
                                "{}-ai-md-{index}",
                                if compact { "compact" } else { "chat" }
                            )),
                            &msg.text,
                        )
                    } else {
                        div()
                            .w_full()
                            .text_size(px(ui::chat_font_size()))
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
                    // 正文里提到的产物（设计稿预览页 / 设计稿 / 其它产物文件）在正文
                    // 正下方列成一行可点的 chip，点一下直接开预览（附着或独立窗口由
                    // 偏好决定，⌥ / Alt 点击反向）。没有命中就整行不出现。
                    if let Some(links) = crate::views::artifact_links::render_artifact_links(
                        app, &msg.text, compact, index, cx,
                    ) {
                        body = body.child(links);
                    }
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
                } else if final_only {
                    // 过程不上屏的对话里，这句占位让「这一轮没有文字输出」也不至于变成
                    // 空气泡。
                    body = body.child(ui::t(
                        crate::ui::i18n::tr("（这一轮没有文字输出）", "(no text in this turn)"),
                        11.,
                        theme::INK_4,
                    ));
                }

                // 这条回复沉到项目里的能力（技能 / 规则 / 记忆）：紧贴正文下方出提示条，
                // 已落盘的给「撤销」、拿不准的给四个确认按钮，同一条最多 3 条。
                if !msg.captures.is_empty() {
                    if let Some(strips) = crate::views::capture::render_capture_strips(
                        app,
                        &msg.captures,
                        index,
                        compact,
                        cx,
                    ) {
                        body = body.child(strips);
                    }
                }

                // 这条回复由 AI 记入项目的需求 / 待办：同款提示条，已记入的给「撤销」。
                if !msg.item_notices.is_empty() {
                    if let Some(strips) = crate::views::items::render_item_strips(
                        app,
                        &msg.item_notices,
                        index,
                        compact,
                        cx,
                    ) {
                        body = body.child(strips);
                    }
                }

                let retry_here = retry_state
                    .as_ref()
                    .is_some_and(|state| state.message_index == index)
                    || retry_fallback_index == Some(index);
                if !responding && retry_here {
                    let state = retry_state
                        .as_ref()
                        .filter(|state| state.message_index == index);
                    let max = state
                        .map(|state| state.max_attempts)
                        .unwrap_or(crate::app::AUTO_RETRY_MAX);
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
                                    crate::ui::i18n::tr("立即重试", "Retry now"),
                                )
                            }
                            None => (
                                crate::ui::i18n::tr(
                                    "自动重试仍未成功，请检查网络或 API Key 后重试。",
                                    "Automatic retries did not succeed. Check the network or API key and retry.",
                                )
                                .to_string(),
                                crate::ui::i18n::tr("重试", "Retry"),
                            ),
                        },
                        None => (
                            crate::ui::i18n::tr(
                                "上次模型调用失败，请检查网络或 API Key 后重试。",
                                "The last model call failed. Check the network or API key and retry.",
                            )
                            .to_string(),
                            crate::ui::i18n::tr("重试", "Retry"),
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

                if msg.commit_prompt && prompt_idx == Some(index) {
                    body = body.child(
                        div()
                            .text_size(px(ui::chat_font_size()))
                            .line_height(relative(1.45))
                            .text_color(c(theme::INK))
                            .font_weight(ui::ui_medium())
                            .child(crate::ui::i18n::tr("需要我把这次修改提交到 Git 吗？", "Should I commit these changes to Git?")),
                    );
                    body = body.child(
                        h_flex()
                            .flex_wrap()
                            .gap(px(4.))
                            .items_center()
                            // 只提交不推送：远端暂时推不上去（或者只想在本地留个提交）时
                            // 也能把这次修改落到分支上。
                            .child(
                                ui::btn_soft("ai-commit", crate::ui::i18n::tr("提交", "Commit"))
                                    .h(px(28.))
                                    .px(px(10.))
                                    .child(ui::icon(IconName::Check, 11., theme::BRAND_600))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.ai_commit_and_push(false, window, cx);
                                    })),
                            )
                            .child(
                                ui::btn_soft("ai-commit-push", crate::ui::i18n::tr("提交并推送", "Commit & push"))
                                    .h(px(28.))
                                    .px(px(10.))
                                    .child(ui::icon(IconName::GitMerge, 11., theme::BRAND_600))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.ai_commit_and_push(true, window, cx);
                                    })),
                            )
                            .child(
                                ui::btn_ghost("ai-skip-commit", crate::ui::i18n::tr("先不提交", "Not now"))
                                    .h(px(28.))
                                    .px(px(8.))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.ai_skip_commit(cx);
                                    })),
                            ),
                    );
                }

                // 员工发言用员工角色的头像（首字 + 角色配色），普通回复保持助手头像。
                let avatar = match speaker.as_deref() {
                    Some(member) => ui::avatar(member.initial(), 24., member.hue, theme::SURFACE),
                    None => ui::avatar("a", 24., theme::BRAND, theme::SURFACE),
                };
                // 员工单聊 / 群聊 / 拉群协作里每条发言是一颗聊天气泡（飞书 / 企微
                // 式），普通编程对话的回复仍是正文直排。
                let body: AnyElement = if final_only {
                    div()
                        .flex_1()
                        .min_w_0()
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(px(10.))
                        .bg(c(theme::SURFACE_SOFT))
                        .border_1()
                        .border_color(c(theme::LINE_SOFT))
                        .child(body)
                        .into_any_element()
                } else {
                    body.into_any_element()
                };
                chat = chat.child(
                    h_flex()
                        .w_full()
                        .items_start()
                        .gap(px(7.))
                        .child(avatar)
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
            .unwrap_or_else(|| crate::ui::i18n::tr("正在思考…", "Thinking…").to_string());
        let mut live_body = v_flex()
            .flex_1()
            .min_w_0()
            .when(compact, |s| s.max_w(px(COMPACT_REPLY_MAX_W)))
            .pt(px(2.))
            .gap(px(5.));

        // Finished rounds of this turn keep their chronological timeline. 过程
        // 不上屏的对话（员工单聊 / 群聊、点名的「拉群协作」）只在底部留一行状态：
        // 谁在想、谁在发言。
        let live_rounds: &[chat::AgentRound] = if final_only {
            &[]
        } else {
            live_output.rounds.as_slice()
        };
        for (round_index, round) in live_rounds.iter().enumerate() {
            if !round.reasoning.trim().is_empty() {
                live_body = live_body.child(crate::chat::live::render_thinking_panel(
                    format!("{conv_id}:live{message_count}:r{round_index}:think"),
                    &round.reasoning,
                    false,
                    crate::chat::live::PANEL_DEFAULT_OPEN,
                    cx,
                ));
            }
            // Text streamed before the tool calls of that round stays above
            // them, matching the order it was produced in.
            if !round.content.trim().is_empty() {
                live_body = live_body.child(
                    div().w_full().min_w_0().child(crate::ui::md::render_markdown(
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
        let live_reasoning = if final_only {
            ""
        } else {
            visible_prefix(&live_output.current_reasoning, live_view.reasoning_shown)
        };
        if !live_reasoning.trim().is_empty() {
            live_body = live_body.child(crate::chat::live::render_thinking_panel(
                format!("{conv_id}:live{message_count}:r{current_round}:think"),
                live_reasoning,
                true,
                true,
                cx,
            ));
        }
        if !final_only && !live_output.current_traces.is_empty() {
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
        let live_content = if final_only {
            ""
        } else {
            visible_prefix(&live_output.current_content, live_view.content_shown)
        };
        if !live_content.trim().is_empty() {
            live_body = live_body.child(
                div().w_full().min_w_0().child(crate::ui::md::render_markdown(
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
                        .text_size(px(ui::chat_font_size()))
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
        // 正在想 / 正在发言的那位员工：优先取这一轮声明的发言人（群聊里成员轮换、
        // 组长接手时头像跟着换），还没声明时退回这一轮的发言人（单聊那位员工、
        // 群聊与 AI 协作的组长），与状态行上的名字同一份解析。
        let live_speaker = live_view
            .speaker_id
            .as_deref()
            .and_then(|id| chat::resolve_member(&roster, id))
            .map(|member| member.into_owned())
            .or_else(|| {
                app.opening_speaker_of(&conv_id)
                    .and_then(|speaker| chat::resolve_member(&roster, &speaker.id))
                    .map(|member| member.into_owned())
            });
        let live_avatar = match live_speaker {
            Some(member) => ui::avatar(member.initial(), 22., member.hue, theme::SURFACE),
            None => ui::avatar("a", 22., theme::BRAND, theme::SURFACE),
        };
        chat = chat.child(
            h_flex()
                .w_full()
                .items_start()
                .gap(px(7.))
                .child(live_avatar)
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
        .child(crate::chat::live::render_scrollbar(&scroll, &scroll_key));

    // 右侧快捷跳转：每个条目对应一条用户消息（悬停显示消息名称，点击滚动到该条）。
    if !compact && !user_positions.is_empty() {
        let mut rail = v_flex()
            .absolute()
            .top(px(JUMP_RAIL_TOP))
            .right(px(JUMP_RAIL_RIGHT))
            .gap(px(JUMP_ENTRY_GAP))
            .items_center();
        let start = user_positions.len().saturating_sub(JUMP_RAIL_SLOTS);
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
                        crate::chat::live::release_scroll(&jump_key);
                        handle.scroll_to_item(target);
                        cx.notify();
                    })),
            );
        }
        wrapper = wrapper.child(rail);

        // 「我发过的消息」卡片：鼠标停在轨道任意一条符号上就弹出，列出这条对话里我发
        // 过的全部消息（轨道只画最近 14 条，卡片列全），鼠标正停住的那条高亮，点一行
        // 就滚到那条。它画成 wrapper 的最后一个子节点（压在消息列表上面），放在 18px
        // 的轨道符号之外，宽度不受符号那一格约束。
        //
        // 卡片自己也能点，所以指针从轨道挪到卡片上时不能立刻收起来：轨道符号与卡片各
        // 自上报悬停（`chat_jump_hover` / `chat_jump_card_hover`），两边都没有指针时
        // 才收起。
        if app.chat_jump_hover.is_some() || app.chat_jump_card_hover {
            // 行与轨道的符号同高同步长（`JUMP_PITCH`），卡片整体再上移抬头那一段，
            // 于是第 i 行正好压在卡片外第 i 枚符号的高度上：卡片读起来就是轨道的
            // 「展开图」。卡片顶边由 `JUMP_CARD_ROWS_OFFSET` 反推得到。
            let card_scroll = crate::chat::live::jump_card_scroll();
            let mut rows = v_flex()
                .id("chat-jump-card-list")
                .w_full()
                .max_h(px(JUMP_CARD_LIST_MAX_H))
                .overflow_y_scroll()
                .track_scroll(&card_scroll)
                .gap(px(JUMP_ENTRY_GAP));
            // 行在列表里的下标（缺消息的那条会被跳过，行号不等于 ordinal），以及
            // 与第一枚符号对得上的那一行 —— 卡片要把列表锚到它，否则消息一多，
            // 列表顶端是第 1 条而符号是最近 14 条，两边就对不上了。
            let mut row_ix = 0usize;
            let mut aligned_row = None;
            for (ordinal, child_index) in user_positions.iter().enumerate() {
                let Some(msg) = messages.get(*child_index) else {
                    continue;
                };
                if msg.role != Role::User {
                    continue;
                }
                let preview = jump_preview(&msg.text);
                let highlighted = app.chat_jump_hover == Some(ordinal);
                if ordinal == start && aligned_row.is_none() {
                    aligned_row = Some(row_ix);
                }
                row_ix += 1;
                let handle = scroll.clone();
                let jump_key = scroll_key.clone();
                let target = *child_index;
                rows = rows.child(
                    h_flex()
                        .id(("chat-jump-row", ordinal))
                        .w_full()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(6.))
                        .px(px(6.))
                        .h(px(JUMP_ENTRY))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .when(highlighted, |s| s.bg(c(theme::BRAND_50)))
                        .when(!highlighted, |s| {
                            s.hover(|h| h.bg(c(theme::SURFACE_SOFT)))
                        })
                        .child(ui::t(
                            format!("{}", ordinal + 1),
                            10.5,
                            if highlighted {
                                theme::BRAND_600
                            } else {
                                theme::INK_4
                            },
                        ))
                        .child(
                            div().flex_1().min_w_0().overflow_hidden().child(ui::t(
                                preview,
                                11.5,
                                if highlighted {
                                    theme::BRAND_600
                                } else {
                                    theme::INK_2
                                },
                            )),
                        )
                        .on_click(cx.listener(move |_this, _, _, cx| {
                            cx.stop_propagation();
                            crate::chat::live::release_scroll(&jump_key);
                            handle.scroll_to_item(target);
                            cx.notify();
                        })),
                );
            }
            let count = user_positions.len();
            // 指针在轨道上时把列表锚到「与符号对得上的那一段」：第 `aligned_row` 行
            // 顶到列表可视区顶端，于是每一行都压在自己那枚符号的高度上，悬停的那条
            // 也一定看得见（列表再长也不会把高亮那行挤到视口外）。指针挪到卡片上就
            // 不再锚 —— 否则用户在卡片里往上翻会被立刻拉回去。
            if app.chat_jump_hover.is_some() {
                if let Some(row) = aligned_row {
                    if (f32::from(card_scroll.offset().y) - jump_card_anchor_offset(row)).abs() > 0.5
                    {
                        card_scroll.scroll_to_top_of_item(row);
                    }
                }
            }
            wrapper = wrapper.child(
                v_flex()
                    .id("chat-jump-card")
                    .absolute()
                    .top(px(jump_entry_top(0) - JUMP_CARD_ROWS_OFFSET))
                    .right(px(JUMP_RAIL_RIGHT + JUMP_ENTRY + 6.))
                    .w(px(JUMP_CARD_W))
                    .p(px(JUMP_CARD_PAD))
                    .gap(px(JUMP_CARD_GAP))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(c(theme::LINE))
                    .bg(c(theme::SURFACE))
                    .shadow_md()
                    .occlude()
                    .on_hover(cx.listener(move |this, hovered: &bool, _window, cx| {
                        if this.chat_jump_card_hover != *hovered {
                            this.chat_jump_card_hover = *hovered;
                            cx.notify();
                        }
                    }))
                    .child(
                        h_flex()
                            .w_full()
                            .flex_shrink_0()
                            .h(px(JUMP_CARD_HEAD_H))
                            .items_center()
                            .gap(px(5.))
                            .px(px(6.))
                            .child(ui::icon(IconName::MessageSquare, 11., theme::INK_4))
                            .child(ui::tb(
                                crate::ui::i18n::tr("我发过的消息", "My messages"),
                                11.,
                                theme::INK_2,
                                ui::ui_semibold(),
                            ))
                            .child(div().flex_1())
                            .child(ui::t(
                                crate::trf!("{} 条", "{} messages", count),
                                10.5,
                                theme::INK_4,
                            )),
                    )
                    // 抬头和列表之间的分隔线画成一个固定 1px 的块，而不是抬头的下边框：
                    // 抬头高度是定值，`JUMP_CARD_ROWS_OFFSET` 才算得准。
                    .child(
                        div()
                            .w_full()
                            .flex_shrink_0()
                            .h(px(JUMP_CARD_HEAD_RULE))
                            .bg(c(theme::LINE_SOFT)),
                    )
                    .child(rows),
            );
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
    let permission_menu = app.confirm_menu.and_then(|open| {
        (open.message_index == message_index).then_some(open.menu)
    });
    let input = app.chat_other_input.clone();
    let card = confirmation_card(
        &input,
        message_index,
        round_index,
        &conf,
        other_open,
        permission_menu,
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
    let copied = crate::chat::live::chip_copied(&key);
    let label = if copied {
        crate::ui::i18n::tr("已复制", "Copied")
    } else {
        crate::ui::i18n::tr("复制", "Copy")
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
                        .text_size(px(ui::chat_font_size()))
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
                    ui::btn_outline("chat-edit-cancel", crate::ui::i18n::tr("取消", "Cancel"))
                        .h(px(26.))
                        .px(px(9.))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.cancel_edit_message(window, cx);
                        })),
                )
                .child(
                    ui::btn_primary("chat-edit-submit", crate::ui::i18n::tr("发送", "Send"))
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

/// 一条回复的过程（思考、工具调用、中间轮文本）在任务完成后整条收起，只留最终
/// 输出。这条标题条把整个过程概括成一行，点一下展开 / 收起；展开后里面仍是按发生
/// 顺序排开的时间线，与 `earlier_rounds_bar` 的长回复翻页并存。
fn process_bar(
    key: &str,
    rounds: usize,
    steps: usize,
    open: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    let toggle_key = key.to_string();
    let label = if steps > 0 {
        crate::trf!(
            "思考与执行过程 · {} 轮 · {} 步",
            "Thinking and execution · {} rounds · {} steps",
            rounds,
            steps
        )
    } else {
        crate::trf!(
            "思考与执行过程 · {} 轮",
            "Thinking and execution · {} rounds",
            rounds
        )
    };
    let action = if open {
        crate::ui::i18n::tr("收起", "Collapse")
    } else {
        crate::ui::i18n::tr("展开", "Expand")
    };
    h_flex()
        .id(SharedString::from(format!("process-head-{key}")))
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
        .child(ui::t(action, 10., theme::INK_4))
        .on_click(cx.listener(move |_this, _, _, cx| {
            crate::chat::live::toggle_panel_with_default(&toggle_key, false);
            cx.notify();
        }))
        .into_any_element()
}

/// Collapsible bar standing in for the rounds of a long reply that are not
/// rendered. Clicking it shows the next page of older rounds; once every round
/// is on screen it collapses the timeline back to the newest `VISIBLE_ROUNDS`.
fn earlier_rounds_bar(
    key: &str,
    hidden: usize,
    extra: usize,
    cx: &mut Context<App>,
) -> AnyElement {
    let toggle_key = key.to_string();
    let expanded = extra > 0;
    let label = if hidden > 0 {
        crate::trf!("更早的 {} 轮", "{} earlier rounds", hidden)
    } else {
        crate::trf!("更早的轮次已全部展开", "All earlier rounds shown")
    };
    let action = if hidden > 0 {
        crate::trf!("再展开 {} 轮", "Show {} more", VISIBLE_ROUNDS)
    } else {
        crate::trf!("收起", "Collapse")
    };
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
            if expanded {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            },
            11.,
            theme::INK_4,
        ))
        .child(ui::tb(label, 11., theme::INK_2, ui::ui_medium()))
        .child(div().flex_1())
        .child(ui::t(action, 10., theme::INK_4))
        .on_click(cx.listener(move |_this, _, _, cx| {
            if hidden > 0 {
                crate::chat::live::reveal_earlier_rounds(&toggle_key, VISIBLE_ROUNDS);
            } else {
                crate::chat::live::reset_earlier_rounds(&toggle_key);
            }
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
    crate::chat::live::render_tool_panels(traces, &prefix, live, cx)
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

/// 设计稿确认卡片上的「查看设计稿」入口：点一下按 `prefs.preview_detached` 打开那张
/// 界面稿（附着 → 右侧停靠栏，独立 → 独立窗口）。
fn draft_entry_chip(draft: &str, card_id: u64, cx: &mut Context<App>) -> AnyElement {
    let target = draft.to_string();
    let name = crate::preview::links::basename(draft).to_string();
    let hint = format!(
        "{draft} · {}",
        crate::ui::i18n::tr("点一下查看这张设计稿", "Click to view this design draft")
    );
    div()
        .id(("confirm-draft", card_id))
        .h(px(26.))
        .px(px(8.))
        .gap(px(5.))
        .rounded(px(8.))
        .border_1()
        .border_color(c(theme::BRAND))
        .bg(c(theme::BRAND_50))
        .flex()
        .items_center()
        .cursor_pointer()
        .hover(|s| s.border_color(c(theme::BRAND_600)))
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(hint.clone()).build(window, cx)
        })
        .child(ui::icon(IconName::Eye, 12., theme::BRAND_600))
        .child(ui::t(
            crate::trf!("查看设计稿 · {name}", "View design draft · {name}", name = name),
            11.5,
            theme::BRAND_600,
        ))
        .on_click(cx.listener(move |this, _, window, cx| {
            this.open_browser_artifact(&target, window, cx);
        }))
        .into_any_element()
}

fn confirmation_card(
    input: &Entity<InputState>,
    message_index: usize,
    round_index: usize,
    conf: &RequirementConfirmation,
    other_open: bool,
    permission_menu: Option<PermissionMenu>,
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
                ui::pill(crate::ui::i18n::tr("已确认", "Confirmed"), theme::GREEN, theme::SURFACE)
            } else {
                ui::pill(crate::ui::i18n::tr("待确认", "Pending"), theme::AMBER_50, theme::AMBER_INK)
            }),
    );
    // A permission request can carry a very long file list or command, which
    // used to stretch the card over the whole window and push the action
    // buttons off-screen. The question body therefore gets a bounded height
    // and scrolls on its own, so the options below stay reachable.
    let question_max_h = if compact { 112. } else { 150. };
    card = card.child(
        div()
            .id(("confirm-question-scroll", card_id))
            .w_full()
            .max_h(px(question_max_h))
            .overflow_y_scroll()
            .child(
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
            ),
    );

    // 设计稿固定规则：这次确认针对的是哪张设计稿，就在卡片上给一个点得开的入口
    // —— 弹窗出现时稿子已经自动打开过，用户切走了也能从这里回到那张稿子。
    if let Some(draft) = conf.draft.as_deref() {
        card = card.child(draft_entry_chip(draft, card_id, cx));
    }

    if let Some(answer) = resolved {
        let custom = conf.resolved_custom;
        card = card.child(
            h_flex()
                .id(("confirm-answer-scroll", card_id))
                .w_full()
                .items_start()
                .gap(px(5.))
                .max_h(px(if compact { 84. } else { 110. }))
                .overflow_y_scroll()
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
                                if custom { crate::ui::i18n::tr("其他输入", "Custom input") } else { crate::ui::i18n::tr("已选择", "Selected") }
                            ),
                        )),
                ),
        );
        return card.into_any_element();
    }

    // 自动编辑模式的高危确认：卡片上就是「允许一次 / 始终允许 ▾ / 拒绝 ▾」三枚按钮，
    // 后两枚各带一层二级菜单（本对话 · 始终 / 本次 · 本对话 · 始终），不再用普通
    // 选项列表，也不留「其他」输入行。
    if conf.scoped_choices {
        card = card.child(permission_choice_bar(message_index, permission_menu, cx));
        return card.into_any_element();
    }

    // Options also get a bounded, independently scrollable area: a model that
    // returns many choices must not bury the rest of the card either.
    let mut option_rows = v_flex().w_full().gap(px(6.));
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
        option_rows = option_rows.child(row);
    }

    if !conf.options.is_empty() {
        card = card.child(
            div()
                .id(("confirm-options-scroll", card_id))
                .w_full()
                .max_h(px(if compact { 132. } else { 170. }))
                .overflow_y_scroll()
                .child(option_rows),
        );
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
                ui::btn_primary("chat-other-submit", crate::ui::i18n::tr("确认", "Confirm"))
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
            .child(ui::t(crate::ui::i18n::tr("其他：输入自定义要求…", "Other: enter custom requirements…"), 11.5, theme::INK_3))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_other_confirmation(message_index, window, cx);
            }));
        card = card.child(row);
    }

    card.into_any_element()
}

/// 自动编辑模式高危确认上的那条操作栏：允许一次 / 始终允许 ▾ / 拒绝 ▾。
///
/// 「始终允许」和「拒绝」各带一层二级菜单（本对话 · 始终 / 本次 · 本对话 ·
/// 始终）；`menu` 是当前展开的那一侧，`None` = 都收着。
fn permission_choice_bar(
    message_index: usize,
    menu: Option<PermissionMenu>,
    cx: &mut Context<App>,
) -> AnyElement {
    let allow_open = menu == Some(PermissionMenu::Allow);
    let deny_open = menu == Some(PermissionMenu::Deny);

    // 允许一次：主操作，放行这一次，不改任何设置。
    let allow_once = div()
        .id(("perm-allow-once", message_index))
        .h(px(28.))
        .px(px(10.))
        .rounded(px(7.))
        .flex()
        .items_center()
        .gap(px(4.))
        .flex_shrink_0()
        .cursor_pointer()
        .bg(c(theme::BRAND))
        .text_color(c(theme::SURFACE))
        .text_size(px(11.5))
        .line_height(relative(1.))
        .font_weight(ui::ui_medium())
        .hover(|s| s.bg(c(theme::BRAND_600)))
        .child(ALLOW_ONCE.label())
        .on_click(cx.listener(move |this, _, window, cx| {
            this.answer_permission_choice(message_index, ALLOW_ONCE, window, cx);
        }));

    // 始终允许：警告色 —— 放行之后高危操作直接运行。
    let allow_toggle = div()
        .id(("perm-allow-toggle", message_index))
        .h(px(28.))
        .px(px(10.))
        .rounded(px(7.))
        .flex()
        .items_center()
        .gap(px(4.))
        .flex_shrink_0()
        .cursor_pointer()
        .border_1()
        .border_color(c(if allow_open { theme::AMBER } else { theme::LINE }))
        .bg(c(if allow_open { theme::AMBER_50 } else { theme::SURFACE }))
        .text_color(c(theme::AMBER_INK))
        .text_size(px(11.5))
        .line_height(relative(1.))
        .font_weight(ui::ui_medium())
        .hover(|s| s.border_color(c(theme::AMBER)))
        .child(crate::ui::i18n::tr("始终允许", "Always allow"))
        .child(ui::icon(IconName::ChevronDown, 11., theme::AMBER_INK))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.toggle_permission_menu(message_index, PermissionMenu::Allow, cx);
        }));

    // 拒绝：默认只拒绝这一次，展开后可选本对话 / 始终。
    let deny_toggle = div()
        .id(("perm-deny-toggle", message_index))
        .h(px(28.))
        .px(px(10.))
        .rounded(px(7.))
        .flex()
        .items_center()
        .gap(px(4.))
        .flex_shrink_0()
        .cursor_pointer()
        .border_1()
        .border_color(c(if deny_open {
            theme::BRAND_600
        } else {
            theme::LINE
        }))
        .bg(c(theme::SURFACE))
        .text_color(c(if deny_open {
            theme::BRAND_600
        } else {
            theme::INK_3
        }))
        .text_size(px(11.5))
        .line_height(relative(1.))
        .font_weight(ui::ui_medium())
        .hover(|s| s.border_color(c(theme::BRAND_600)))
        .child(crate::ui::i18n::tr("拒绝", "Deny"))
        .child(ui::icon(
            IconName::ChevronDown,
            11.,
            if deny_open {
                theme::BRAND_600
            } else {
                theme::INK_4
            },
        ))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.toggle_permission_menu(message_index, PermissionMenu::Deny, cx);
        }));

    let mut bar = v_flex()
        .w_full()
        .gap(px(6.))
        .child(
            h_flex()
                .w_full()
                .gap(px(6.))
                .flex_wrap()
                .items_center()
                .child(allow_once)
                .child(allow_toggle)
                .child(deny_toggle),
        );

    if allow_open {
        bar = bar.child(permission_menu_note(crate::ui::i18n::tr(
            "放行后不再询问，高危操作会直接执行",
            "Once allowed, high-risk actions run without asking",
        )));
        bar = bar.child(permission_menu_item(
            message_index,
            0,
            ALLOW_CHAT,
            crate::ui::i18n::tr("本对话", "This chat"),
            crate::ui::i18n::tr(
                "本对话的权限切为「完全访问」，之后的高危命令直接运行",
                "This chat switches to Full access; later high-risk commands run",
            ),
            true,
            false,
            cx,
        ));
        bar = bar.child(permission_menu_item(
            message_index,
            1,
            ALLOW_FOREVER,
            crate::ui::i18n::tr("始终", "Always"),
            crate::ui::i18n::tr(
                "把默认权限设为「完全访问」，以后新建的对话也直接运行",
                "Sets the default permission to Full access for new chats too",
            ),
            true,
            false,
            cx,
        ));
    }

    if deny_open {
        bar = bar.child(permission_menu_item(
            message_index,
            2,
            DENY_ONCE,
            crate::ui::i18n::tr("本次", "Once"),
            crate::ui::i18n::tr(
                "只拒绝这一次，AI 收到拒绝后继续对话",
                "Deny just this once; the AI continues with the denial",
            ),
            false,
            true,
            cx,
        ));
        bar = bar.child(permission_menu_item(
            message_index,
            3,
            DENY_CHAT,
            crate::ui::i18n::tr("本对话", "This chat"),
            crate::ui::i18n::tr(
                "本对话之后的高危命令直接拒绝，不再询问",
                "High-risk commands in this chat are denied from now on",
            ),
            false,
            false,
            cx,
        ));
        bar = bar.child(permission_menu_item(
            message_index,
            4,
            DENY_FOREVER,
            crate::ui::i18n::tr("始终", "Always"),
            crate::ui::i18n::tr(
                "以后所有对话的高危命令都直接拒绝",
                "High-risk commands in every chat are denied from now on",
            ),
            false,
            false,
            cx,
        ));
    }

    bar.into_any_element()
}

/// 二级菜单上方那句警告：「始终允许」那一侧的提示。
fn permission_menu_note(text: &'static str) -> AnyElement {
    h_flex()
        .w_full()
        .gap(px(5.))
        .items_center()
        .px(px(2.))
        .child(ui::icon(IconName::TriangleAlert, 11., theme::AMBER_INK))
        .child(ui::t(text, 10.5, theme::AMBER_INK))
        .into_any_element()
}

/// 二级菜单里的一行：标题 + 一句提示。`warn` 是「始终允许」那一侧（琥珀底），
/// `default_tag` 是「拒绝 · 本次」后面那枚「默认」小标签。
fn permission_menu_item(
    message_index: usize,
    slot: usize,
    choice: PermissionChoice,
    title: &'static str,
    hint: &'static str,
    warn: bool,
    default_tag: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    let title_color = if warn { theme::AMBER_INK } else { theme::INK };
    let mut title_row = h_flex()
        .gap(px(5.))
        .items_center()
        .child(ui::tb(title, 11.5, title_color, ui::ui_medium()));
    if default_tag {
        title_row = title_row.child(
            div()
                .px(px(6.))
                .rounded(px(999.))
                .bg(c(theme::LINE_SOFT))
                .text_size(px(9.5))
                .line_height(relative(1.4))
                .font_weight(ui::ui_medium())
                .text_color(c(theme::INK_3))
                .child(crate::ui::i18n::tr("默认", "Default")),
        );
    }
    h_flex()
        .id(("perm-menu-item", message_index * 8 + slot))
        .w_full()
        .items_start()
        .gap(px(7.))
        .px(px(9.))
        .py(px(6.))
        .rounded(px(7.))
        .cursor_pointer()
        .border_1()
        .border_color(c(if warn { theme::AMBER } else { theme::LINE }))
        .bg(c(if warn { theme::AMBER_50 } else { theme::SURFACE }))
        .hover(|s| {
            s.border_color(c(if warn {
                theme::AMBER_INK
            } else {
                theme::BRAND_600
            }))
        })
        .child(ui::icon(
            IconName::ChevronRight,
            11.,
            if warn { theme::AMBER_INK } else { theme::INK_4 },
        ))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(1.))
                .child(title_row)
                .child(ui::t(hint, 10.5, theme::INK_3)),
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            this.answer_permission_choice(message_index, choice, window, cx);
        }))
        .into_any_element()
}

// -------------------------------------------------------------------------
// Shared bottom composer: permission / mode selectors, tray, chips, input
// -------------------------------------------------------------------------

/// 输入框上方状态面板里的三个标签。
#[derive(Clone, Copy, PartialEq, Eq)]
enum StatusTab {
    /// 这一轮改过的文件（「查看变更」/「撤销」跟着它走）。
    Patches,
    /// 执行计划：一位员工一份。
    Plan,
    /// 这条对话出过的产物（点一行就在预览里打开）。
    Artifacts,
}

impl StatusTab {
    /// 记在面板状态里的名字（`chat::live::panel_choice` 用的就是它）。
    fn key(self) -> &'static str {
        match self {
            StatusTab::Patches => "patches",
            StatusTab::Plan => "plan",
            StatusTab::Artifacts => "artifacts",
        }
    }
}

/// 标签页内容区的高度上限：同一时刻只展开一个标签，所以几页共用同一个封顶高度，
/// 文件多 / 步骤多 / 产物多也不会把输入框顶下去，超出就在面板内滚动。
const STATUS_BODY_MAX_H: f32 = 180.;

/// 这条对话的产物：正文（用户 / 助手都算）里点到名的产物清单条目，按出现顺序去重。
/// 最近提到的那条排在最后，展示时倒过来就是「最新的在最上面」。
///
/// 用正文里的产物引用来认，而不是把项目的整个产物目录搬进来：目录是项目级的（别的
/// 对话出的稿子也在里面），只有正文点到名的那几个才属于这条对话。命中查询走
/// `artifact_links_for` 的缓存，不读目录。
fn conversation_artifacts(app: &App, conv: &chat::Conversation) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for msg in &conv.messages {
        for rel in app.artifact_links_for(&msg.text) {
            if !found.iter().any(|seen| seen == &rel) {
                found.push(rel);
            }
        }
    }
    found
}

/// 状态面板标签条上的一枚标签：图标 + 名字 + 计数；选中时填品牌色，点一下切到这一页。
fn status_tab_chip(
    id: &'static str,
    icon: IconName,
    label: &'static str,
    count: SharedString,
    active: bool,
    tab_key: &str,
    choice: &'static str,
    cx: &mut Context<App>,
) -> Stateful<Div> {
    let key = tab_key.to_string();
    h_flex()
        .id(id)
        .h(px(20.))
        .px(px(7.))
        .gap(px(5.))
        .flex_shrink_0()
        .items_center()
        .rounded(px(6.))
        .cursor_pointer()
        .when(active, |s| s.bg(c(theme::BRAND_600)))
        .when(!active, |s| {
            s.hover(|h| h.bg(c(theme::SURFACE_SOFT)))
        })
        .child(ui::icon(
            icon,
            12.,
            if active {
                theme::SURFACE
            } else {
                theme::INK_3
            },
        ))
        .child(ui::tb(
            label,
            11.5,
            if active {
                theme::SURFACE
            } else {
                theme::INK_3
            },
            ui::ui_semibold(),
        ))
        .child(ui::t(
            count,
            10.5,
            if active {
                theme::SURFACE
            } else {
                theme::INK_4
            },
        ))
        .on_click(cx.listener(move |_this, _, _, cx| {
            crate::chat::live::set_panel_choice(&key, choice);
            cx.notify();
        }))
}

/// 输入框上方的状态面板：一块面板、三个标签页 ——「文件变更」「任务列表」「产物」。
///
/// 这些块以前是上下叠着的独立面板（各自收起 / 展开），一起出现时把输入框往上顶掉
/// 一大截；现在合成一块，同一时刻只展开其中一个标签，标签上仍带着各自的计数
/// （「文件变更 5」「任务列表 3/6」「产物 3」）。面板本身还能整体收起，收起后只剩
/// 标签条，计数照样看得见。
///
/// 默认看哪一页：回合还在跑就先看任务列表（进度是此刻最关心的），回合结束先看文件
/// 变更（刚改了哪些文件），两样都没有就看产物；用户点过标签之后按用户的选择。没有
/// 内容的标签不出现，只剩一枚标签时不出现切换。三页内容：文件行可以点（右侧预览那
/// 个文件），任务列表按员工分段（头像 / 姓名 / 进度条 / 消息 #N），产物只列这条对话
/// 自己的产物，点一行就在预览里打开。
fn render_status_panel(app: &App, compact: bool, cx: &mut Context<App>) -> AnyElement {
    use chat::PlanStepStatus;
    let Some(conv) = app.active_conversation() else {
        return div().into_any_element();
    };
    let patch_index = conv
        .messages
        .iter()
        .rposition(|m| m.role == Role::Ai && !m.patches.is_empty());
    let slots = conv.plan_slots();
    // 这条对话自己的产物：清单扫过一次之后才有（对话页每帧兜底扫，见 `chat_page`）。
    let artifacts = conversation_artifacts(app, conv);
    if patch_index.is_none() && slots.is_empty() && artifacts.is_empty() {
        return div().into_any_element();
    }
    let conv_id = conv.id.clone();
    let running = app.chat_responding.contains(&conv_id);

    // 默认标签：在跑的回合先看计划，跑完先看文件变更，两样都没有就看产物。
    let default_tab = if !slots.is_empty() && (patch_index.is_none() || running) {
        StatusTab::Plan
    } else if patch_index.is_some() {
        StatusTab::Patches
    } else if !slots.is_empty() {
        StatusTab::Plan
    } else {
        StatusTab::Artifacts
    };
    let tab_key = format!("status-tab:{conv_id}");
    // 用户点过的标签优先，但它此刻没内容（撤销后没有改动、产物被删掉）就退回默认。
    let active = match crate::chat::live::panel_choice(&tab_key).as_deref() {
        Some("patches") if patch_index.is_some() => StatusTab::Patches,
        Some("plan") if !slots.is_empty() => StatusTab::Plan,
        Some("artifacts") if !artifacts.is_empty() => StatusTab::Artifacts,
        _ => default_tab,
    };
    // 整体收起状态：默认展开（只剩一个标签在展开，高度已经封顶）。
    let open_key = format!("status:{conv_id}");
    let open = crate::chat::live::panel_open_with_default(&open_key, true);

    // ---- 标签条：折叠箭头 + 分段标签 + 右侧操作 ----
    let toggle_key = open_key.clone();
    let chevron = div()
        .id("chat-status-toggle")
        .size(px(16.))
        .rounded(px(5.))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .cursor_pointer()
        .hover(|s| s.bg(c(theme::LINE_SOFT)))
        .child(ui::icon(
            if open {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            },
            11.,
            theme::INK_4,
        ))
        .on_click(cx.listener(move |_this, _, _, cx| {
            crate::chat::live::toggle_panel_with_default(&toggle_key, true);
            cx.notify();
        }));

    let mut seg = h_flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(2.))
        .p(px(2.))
        .rounded(px(8.))
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE));
    if let Some(index) = patch_index {
        seg = seg.child(status_tab_chip(
            "chat-status-tab-patches",
            IconName::FilePen,
            crate::ui::i18n::tr("文件变更", "Changes"),
            SharedString::from(conv.messages[index].patches.len().to_string()),
            active == StatusTab::Patches,
            &tab_key,
            StatusTab::Patches.key(),
            cx,
        ));
    }
    if !slots.is_empty() {
        let (done, total) = slots.iter().fold((0usize, 0usize), |(done, total), slot| {
            let (d, t) = slot.progress();
            (done + d, total + t)
        });
        seg = seg.child(status_tab_chip(
            "chat-status-tab-plan",
            IconName::ListTodo,
            crate::ui::i18n::tr("任务列表", "Task list"),
            SharedString::from(format!("{done}/{total}")),
            active == StatusTab::Plan,
            &tab_key,
            StatusTab::Plan.key(),
            cx,
        ));
    }
    if !artifacts.is_empty() {
        seg = seg.child(status_tab_chip(
            "chat-status-tab-artifacts",
            IconName::PackageOpen,
            crate::ui::i18n::tr("产物", "Artifacts"),
            SharedString::from(artifacts.len().to_string()),
            active == StatusTab::Artifacts,
            &tab_key,
            StatusTab::Artifacts.key(),
            cx,
        ));
    }

    // 「查看变更」「撤销」跟着文件变更那一页走（原来挂在文件变更面板头部右侧）：
    // 只有这一页被选中、且这轮改动已经落到工作区时才出现。
    let actions: Option<AnyElement> = match (active, patch_index) {
        (StatusTab::Patches, Some(index)) if conv.messages[index].applied => Some(
            h_flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .id("ai-view-changes")
                        .cursor_pointer()
                        .text_size(px(11.))
                        .font_weight(ui::ui_medium())
                        .text_color(c(theme::BRAND_600))
                        .hover(|s| s.text_color(c(theme::BRAND)))
                        .child(crate::ui::i18n::tr("查看变更", "View changes"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            // 标签条上：操作不能顺手把面板折叠了。
                            cx.stop_propagation();
                            this.view_ai_changes(window, cx);
                        })),
                )
                .child(
                    div()
                        .id("ai-revert-changes")
                        .cursor_pointer()
                        .text_size(px(11.))
                        .text_color(c(theme::INK_3))
                        .hover(|s| s.text_color(c(theme::RED_INK)))
                        .child(crate::ui::i18n::tr("撤销", "Revert"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.revert_ai_changes(window, cx);
                        })),
                )
                .into_any_element(),
        ),
        // 产物清单是扫出来的：重扫一次（出稿、导出之后不用等下一次进对话页）。
        (StatusTab::Artifacts, _) => Some(
            div()
                .id("chat-artifacts-refresh")
                .cursor_pointer()
                .text_size(px(11.))
                .text_color(c(theme::INK_3))
                .hover(|s| s.text_color(c(theme::BRAND_600)))
                .child(crate::ui::i18n::tr("刷新", "Refresh"))
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.refresh_browser_lists(cx);
                }))
                .into_any_element(),
        ),
        _ => None,
    };

    let tabbar = h_flex()
        .w_full()
        .items_center()
        .gap(px(6.))
        .child(chevron)
        .child(seg)
        .child(div().flex_1())
        .when_some(actions, |s, actions| s.child(actions));

    // ---- 当前标签的内容 ----
    let body: AnyElement = match active {
        StatusTab::Patches => {
            let msg = &conv.messages[patch_index.unwrap_or_default()];
            // 这一轮的改动还在工作区里：逐行的「撤销」只在这时给。
            let applied = msg.applied;
            // 右侧预览面板打开时，高亮它正在显示的那个文件；点任意一行就在右侧
            // 面板预览这个文件（不再整页跳到源代码管理）。
            let preview_rel = if crate::views::git_panel::diff_preview_open() {
                app.git.selected.as_ref().map(|(path, _)| path.clone())
            } else {
                None
            };
            v_flex()
                .w_full()
                .gap(px(2.))
                .children(msg.patches.iter().enumerate().map(|(index, patch)| {
                    let rel = patch.rel.clone();
                    let revert_rel = patch.rel.clone();
                    let is_active = preview_rel.as_deref() == Some(patch.rel.as_str());
                    // 逐行的「撤销」：只把这一个文件恢复成这条对话动手之前的样子，同一轮
                    // 改过的别的文件不动。改动已经不在工作区（没 applied）时不给。
                    let revert: Option<AnyElement> = applied.then(|| {
                        div()
                            .id(("chat-patch-revert", index))
                            .flex_shrink_0()
                            .cursor_pointer()
                            .text_size(px(10.5))
                            .text_color(c(theme::INK_4))
                            .hover(|s| s.text_color(c(theme::RED_INK)))
                            .child(crate::ui::i18n::tr("撤销", "Revert"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                // 行本身点了是预览这个文件：撤销不能顺手把预览也打开。
                                cx.stop_propagation();
                                this.revert_ai_file(&revert_rel, window, cx);
                            }))
                            .into_any_element()
                    });
                    h_flex()
                        .id(("chat-patch-row", index))
                        // 状态面板内容区是滚动容器：行必须 flex_shrink_0，否则改动
                        // 一多（几十个文件）每行会被压扁成一两像素。
                        .flex_shrink_0()
                        .w_full()
                        .gap(px(6.))
                        .items_center()
                        .px(px(4.))
                        .py(px(2.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .when(is_active, |s| s.bg(c(theme::BRAND_50)))
                        .when(!is_active, |s| s.hover(|h| h.bg(c(theme::SURFACE))))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .child(ui::mono(
                                    patch.rel.clone(),
                                    11.5,
                                    if is_active {
                                        theme::BRAND_600
                                    } else {
                                        theme::INK_2
                                    },
                                )),
                        )
                        .child(ui::t(
                            format!("+{}", patch.added),
                            11.5,
                            theme::GREEN_INK,
                        ))
                        .child(ui::t(
                            format!("−{}", patch.removed),
                            11.5,
                            theme::RED_INK,
                        ))
                        .when_some(revert, |s, revert| s.child(revert))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            crate::views::git_panel::show_diff_preview(this, &rel, window, cx);
                        }))
                }))
                .into_any_element()
        }
        StatusTab::Plan => {
            // 员工的姓名 / 头像 / 配色来自这条对话所属项目的员工名单（找不到就走
            // 内置名单兜底，见 `chat::resolve_member`）。
            let roster: Vec<chat::TeamMember> = app.roster_of_conversation(&conv_id).to_vec();
            let mut blocks = v_flex().w_full().gap(px(4.));
            // 几位员工同时有各自的计划：抬头点明有几位，下面按员工分段。
            if slots.len() > 1 {
                blocks = blocks.child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(px(5.))
                        .child(ui::icon(IconName::ListTodo, 12., theme::AMBER_INK))
                        .child(ui::tb(
                            crate::trf!(
                                "{} 位员工各有任务列表",
                                "{} employees each have a task list",
                                slots.len()
                            ),
                            11.,
                            theme::INK_3,
                            ui::ui_medium(),
                        )),
                );
            }
            for (slot_index, slot) in slots.iter().enumerate() {
                if slot_index > 0 {
                    blocks = blocks.child(
                        div()
                            .w_full()
                            .h(px(1.))
                            .my(px(3.))
                            .bg(c(theme::LINE_SOFT)),
                    );
                }
                let member = slot
                    .speaker
                    .as_deref()
                    .and_then(|id| chat::resolve_member(&roster, id));
                let steps = &slot.steps;
                let record_index = conv.plan_message_index_for(slot);
                let (done, total) = slot.progress();
                let active_step = slot.active_step();

                // 一位员工一份：谁（头像 / 姓名 · 角色）+ 进度 + 进度条 + 消息 #N。
                let owner: AnyElement = match member {
                    Some(member) => h_flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(5.))
                        .child(ui::avatar(member.initial(), 16., member.hue, theme::SURFACE))
                        .child(ui::tb(member.label(), 11.5, theme::INK, ui::ui_semibold()))
                        .into_any_element(),
                    None => h_flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(5.))
                        .child(ui::icon(IconName::ListTodo, 13., theme::AMBER_INK))
                        .child(ui::tb(
                            crate::ui::i18n::tr("任务列表", "Task list"),
                            11.5,
                            theme::INK,
                            ui::ui_semibold(),
                        ))
                        .into_any_element(),
                };
                // 进度条：每步一小段，只够示意整体进度，不横贯整行。
                let segments = h_flex()
                    .w(px(if compact { 48. } else { 64. }))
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
                // 这份计划是哪条回复发布的：点「消息 #N」跳到那条消息。
                let record_chip: Option<AnyElement> = record_index.map(|index| {
                    let scroll_key =
                        format!("{conv_id}:{}", if compact { "compact" } else { "page" });
                    let scroll = crate::chat::live::scroll_handle(&scroll_key);
                    h_flex()
                        .id(("chat-plan-record", slot_index * 1024 + index))
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(4.))
                        .px(px(6.))
                        .py(px(2.))
                        .rounded(px(7.))
                        .border_1()
                        .border_color(c(theme::LINE))
                        .bg(c(theme::SURFACE))
                        .cursor_pointer()
                        .hover(|s| {
                            s.bg(c(theme::BRAND_50))
                                .border_color(c(theme::BRAND_600))
                        })
                        .child(ui::icon(IconName::MessageSquare, 10., theme::INK_3))
                        .child(ui::t(
                            crate::trf!("消息 #{}", "Message #{}", index + 1),
                            10.5,
                            theme::INK_3,
                        ))
                        .on_click(cx.listener(move |_this, _, _, cx| {
                            cx.stop_propagation();
                            crate::chat::live::release_scroll(&scroll_key);
                            scroll.scroll_to_item(index);
                            cx.notify();
                        }))
                        .into_any_element()
                });

                blocks = blocks.child(
                    h_flex()
                        .id(("chat-plan-header", slot_index))
                        .flex_shrink_0()
                        .w_full()
                        .items_center()
                        .gap(px(6.))
                        .child(owner)
                        .child(ui::t(
                            format!("{done}/{total}"),
                            11.,
                            if total > 0 && done == total {
                                theme::GREEN_INK
                            } else {
                                theme::INK_3
                            },
                        ))
                        .child(segments)
                        .child(div().flex_1())
                        .when_some(record_chip, |s, chip| s.child(chip)),
                );
                blocks = blocks.child(
                    v_flex()
                        .w_full()
                        .gap(px(4.))
                        .children(steps.iter().enumerate().map(|(index, step)| {
                            let is_active = active_step == Some(index);
                            let (icon_name, hex) = match step.status {
                                PlanStepStatus::Done => (IconName::CircleCheck, theme::GREEN),
                                PlanStepStatus::InProgress => {
                                    (IconName::LoaderCircle, theme::AMBER_INK)
                                }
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
                                .flex_shrink_0()
                                .w_full()
                                .items_start()
                                .gap(px(6.))
                                .child(div().flex_shrink_0().mt(px(1.)).child(glyph))
                                .child(
                                    ui::t(step.title.clone(), 11.5, text_hex).flex_1().min_w_0(),
                                )
                        })),
                );
            }
            blocks.into_any_element()
        }
        StatusTab::Artifacts => {
            // 最近提到的排最上面（并打上「最新」），点一行就在预览里打开它。
            let mut rows = v_flex().w_full().gap(px(2.)).child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(5.))
                    .child(ui::icon(IconName::PackageOpen, 12., theme::BRAND_600))
                    .child(ui::t(
                        crate::ui::i18n::tr(
                            "本对话的产物 · 点一行即预览",
                            "Artifacts of this conversation · click a row to preview",
                        ),
                        11.,
                        theme::INK_3,
                    )),
            );
            for (index, rel) in artifacts.iter().rev().enumerate() {
                let target = rel.clone();
                let icon = crate::views::dev::doc_icon(rel);
                rows = rows.child(
                    h_flex()
                        .id(("chat-artifact-row", index))
                        .flex_shrink_0()
                        .w_full()
                        .items_center()
                        .gap(px(6.))
                        .px(px(4.))
                        .py(px(2.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .hover(|s| s.bg(c(theme::SURFACE)))
                        .child(ui::icon(icon, 12., theme::INK_3))
                        .child(
                            ui::mono(rel.clone(), 11.5, theme::INK_2)
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden(),
                        )
                        .when(index == 0, |s| {
                            s.child(
                                div()
                                    .flex_shrink_0()
                                    .px(px(4.))
                                    .rounded(px(4.))
                                    .bg(c(theme::BRAND_50))
                                    .text_size(px(9.5))
                                    .line_height(relative(1.4))
                                    .font_weight(ui::ui_semibold())
                                    .text_color(c(theme::BRAND_600))
                                    .child(crate::ui::i18n::tr("最新", "Latest")),
                            )
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_browser_artifact(&target, window, cx);
                        })),
                );
            }
            rows.into_any_element()
        }
    };

    let mut panel = v_flex()
        .w_full()
        .flex_shrink_0()
        .mb(px(6.))
        .p(px(if compact { 7. } else { 9. }))
        .gap(px(7.))
        .rounded(px(10.))
        .border_1()
        .border_color(c(theme::LINE))
        .bg(c(theme::SURFACE_SOFT))
        .child(tabbar);
    // 收起时只剩标签条：两个计数仍在，随时能看出有改动 / 有任务在跑。
    if open {
        panel = panel.child(
            div()
                .id("chat-status-body")
                .w_full()
                .max_h(px(STATUS_BODY_MAX_H))
                .overflow_y_scroll()
                .child(body),
        );
    }
    panel.into_any_element()
}

pub fn render_bottom(
    app: &mut App,
    window: &mut Window,
    cx: &mut Context<App>,
    compact: bool,
) -> AnyElement {
    // 输入框高度拖动结束（松手）：GPUI 把 active_drag 清掉之后，把手记录的行数写回 prefs。
    if app.composer_drag_y.is_some() && !cx.has_active_drag() {
        app.finish_composer_drag();
    }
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
    // 还没有项目的对话：输入框上方一句提示 —— 没选工作区就不读写任何文件，有临时
    // 工作区就写出那个文件夹。右侧链接展开页头「选择工作区」那个菜单。
    if let Some(hint) = render_unbound_hint(app, compact, cx) {
        col = col.child(hint);
    }
    col = col.child(render_selectors(app, compact, cx));
    // Computed once per frame: it rebuilds the request messages to estimate
    // the context split, so the row, the warning and the stats panel share it.
    let usage = context_usage_stats(app);
    // 统计面板开在圆圈「上面」：圆圈在输入框里的右下角，面板右对齐排在它上方。
    // 外部 CLI 对话窗口未知时（usage.total = 0）没有圆圈可按，面板也不画。
    if app.chat_stats_open && usage.total > 0 {
        col = col.child(render_stats_panel(app, &usage, compact, cx));
    }
    if let Some(warning) = render_context_warning(app, &usage, compact, cx) {
        col = col.child(warning);
    }
    // 输入框上方的状态面板：「文件变更」/「任务列表」两个标签页合成一块，
    // 同一时刻只展开一个标签（以前是上下两块面板叠在一起）。
    col = col.child(render_status_panel(app, compact, cx));
    // 输入框上方勾选的需求 / 待办（chip 行）：发送时随这条消息带给模型并清空。
    if let Some(row) = render_picked_items(app, compact, cx) {
        col = col.child(row);
    }
    // 候选弹层（`@` 文件钻取 / `/` 技能引用）：贴在输入框上方。
    if let Some(picker) = render_picker(app, compact, cx) {
        col = col.child(picker);
    }
    col = col.child(render_composer_row(app, window, &usage, compact, cx));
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

/// 外部 CLI 对话的上下文窗口：这条对话在模型下拉里选的模型（没选就看 codex 自己
/// 配的默认模型）在它的模型清单里的有效窗口。清单还没取到 / 清单里没这个模型 /
/// 这个模型没写窗口 → `None`（这时输入框上方保持原来那句「由它自己管理」）。
fn cli_context_window(app: &App, program: &str, slug: Option<&str>) -> Option<u64> {
    let models = match app.cli_models.get(program) {
        Some(crate::app::CliModelsState::Ready(models)) => models,
        _ => return None,
    };
    let slug = slug
        .map(str::trim)
        .filter(|slug| !slug.is_empty())
        .map(str::to_string)
        .or_else(crate::agent::cli::default_codex_model)?;
    models
        .iter()
        .find(|model| model.slug == slug)
        .map(|model| model.context_window)
        .filter(|window| *window > 0)
}

/// 外部 CLI 对话的用量：窗口取 [`cli_context_window`]，已用取 CLI 上一轮报回的
/// 「一次请求的输入」（见 `agent::cli::CliUsage` 的 `last`），缓存命中率同样是那份
/// 数字算的。窗口查不到就返回 `None` —— 上下文行退回原来那句说明。
fn cli_context_usage(app: &App, conversation_id: &str, program: &str) -> Option<ContextUsage> {
    let conv = app.chat.conversation(conversation_id)?;
    let window = cli_context_window(app, program, conv.cli_model.as_deref())?;
    let used = conv.stats.last_prompt_tokens;
    Some(ContextUsage {
        used,
        remaining: window.saturating_sub(used),
        total: window,
        cache_hit: conv.stats.cache_hit_rate(),
        // CLI 只报整条请求的总数，不报系统提示 / 工具定义 / 历史各自的拆分：分项条
        // 留给内置模型，CLI 的统计面板列它自己报的那几项。
        breakdown: chat::ContextBreakdown::default(),
    })
}

fn context_usage_stats(app: &App) -> ContextUsage {
    let conv_id = app.chat.active_conversation.clone();
    // 外部 CLI 智能体：用量是它自己报回来的（窗口来自它的模型清单，见
    // [`cli_context_usage`]）。窗口查不到就退回 0 —— 上下文行那时走的是「由它自己
    // 管理」那句说明，不用这几个数。
    if let Some(id) = conv_id.as_deref() {
        let agent = app.effective_agent(id);
        if agent.kind == crate::core::prefs::AgentKind::Cli {
            let program = agent.program().to_string();
            return cli_context_usage(app, id, &program).unwrap_or(ContextUsage {
                used: 0,
                remaining: 0,
                total: 0,
                cache_hit: None,
                breakdown: chat::ContextBreakdown::default(),
            });
        }
    }
    // 上下文窗口按这条对话选中的模型来算（模型下拉里可以切模型 / 上下文大小）。
    let total = conv_id
        .as_deref()
        .and_then(|id| app.selected_model_for_conversation(id))
        .map(|model| model.context_size)
        .filter(|size| *size > 0)
        .unwrap_or_else(|| app.prefs.active_model_context_size())
        .max(1);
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
            // The provider-calibrated watermark of the whole conversation, plus
            // how much the history grew since it was taken. This is what keeps
            // the ring honest after compaction: the requests sent no longer
            // carry the whole history, so no provider number reports it.
            let anchored = conv.stats.context_occupancy(conv_total, conv.messages.len());
            // While a turn runs the agent reports both the request it is about
            // to send and the complete request it was cut down from (this
            // turn's tool results included), which is the real size.
            let live = if responding {
                app.chat_context_live.get(id)
            } else {
                None
            };
            let live_sent = live.map_or(0, |footprint| footprint.sent.total);
            let live_full = live.map_or(0, |footprint| footprint.full.total);
            used = anchored
                .max(conv_total)
                .max(live_sent)
                .max(live_full)
                .max(conv.stats.last_prompt_tokens);
            // Tool results never enter the stored conversation, so only the
            // agent's report of the complete request knows how big they are:
            // take them from this turn when it is running, otherwise from the
            // last finished turn (as long as it still describes the chat).
            let tool_results = match live {
                Some(footprint) => footprint.full.breakdown.tool_results,
                None if conv.stats.breakdown_matches(conv.messages.len()) => {
                    conv.stats.last_full_breakdown.tool_results
                }
                None => 0,
            };
            breakdown.tool_results = tool_results;
            // Whatever the parts do not account for is the provider/estimate
            // gap (tokenizer, message framing, tool calls of past turns): the
            // rows have to add up to the number the ring shows.
            let accounted =
                breakdown.system + breakdown.tools + breakdown.history + breakdown.tool_results;
            used = used.max(accounted);
            breakdown.other = used.saturating_sub(accounted);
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

/// 还没有项目的对话：输入框上方的一行提示。
///
/// * 没有工作区：这条对话不读写任何文件，右侧「选择工作区」直接展开页头那个菜单。
/// * 有临时工作区：写出那个文件夹的路径，右侧「保存为项目」把它记成项目条目，
///   再右边「更换」换一个。
fn render_unbound_hint(app: &App, compact: bool, cx: &mut Context<App>) -> Option<AnyElement> {
    let conv_id = app.chat.active_conversation.as_deref()?;
    if !app.chat.conversation_is_unbound(conv_id) {
        return None;
    }
    let temp_workspace = app.chat.conversation_temp_workspace(conv_id).map(str::to_string);
    let (label, link) = match &temp_workspace {
        Some(_) => (
            crate::ui::i18n::tr("工作区 ·", "Workspace ·").to_string(),
            crate::ui::i18n::tr("更换", "Change"),
        ),
        None => (
            crate::ui::i18n::tr(
                "还没有工作区 · 这条对话不读写任何文件",
                "No workspace yet · this chat does not read or write files",
            )
            .to_string(),
            crate::ui::i18n::tr("选择工作区", "Choose workspace"),
        ),
    };
    Some(
        h_flex()
            .w_full()
            .flex_shrink_0()
            .gap(px(6.))
            .items_center()
            .px(px(if compact { 4. } else { 6. }))
            .py(px(2.))
            .child(ui::icon(IconName::Folder, 11., theme::INK_4))
            .child(ui::t(label, 10.5, theme::INK_4))
            .when_some(temp_workspace.clone(), |s, dir| {
                s.child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(ui::mono(dir, 10., theme::INK_3)),
                )
            })
            .child(div().flex_1())
            // 临时工作区：给一个「保存为项目」，把那个文件夹记成项目条目（见
            // `App::save_conversation_workspace_as_project`）。
            .when(temp_workspace.is_some(), |s| {
                s.child(
                    ui::h_flex()
                        .id("chat-unbound-save-project")
                        .flex_shrink_0()
                        .cursor_pointer()
                        .text_size(px(10.5))
                        .font_weight(ui::ui_semibold())
                        .text_color(c(theme::BRAND_600))
                        .hover(|s| s.text_color(c(theme::BRAND)))
                        .child(crate::ui::i18n::tr("保存为项目", "Save as project"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.save_conversation_workspace_as_project(window, cx);
                        })),
                )
                .child(ui::t("·", 10.5, theme::INK_4))
            })
            .child(
                ui::h_flex()
                    .id("chat-unbound-pick-project")
                    .flex_shrink_0()
                    .cursor_pointer()
                    .text_size(px(10.5))
                    .font_weight(ui::ui_semibold())
                    .text_color(c(theme::BRAND_600))
                    .hover(|s| s.text_color(c(theme::BRAND)))
                    .child(link)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.chat_bind_menu_open = true;
                        this.chat_more_menu_open = false;
                        this.more_menu_open = false;
                        this.project_menu = None;
                        cx.notify();
                    })),
            )
            .into_any_element(),
    )
}

fn render_context_row(
    app: &App,
    usage: &ContextUsage,
    compact: bool,
    leading: Option<AnyElement>,
    cx: &mut Context<App>,
) -> AnyElement {
    // 外部 CLI 智能体：用量报回来了、窗口也知道时，和内置模型同一行（缓存命中 /
    // 模型 chip / 占比圆圈）；报不回来（别的 CLI 不报、或清单里查不到窗口）就只说
    // 清楚由它自己管上下文。
    if let Some(conversation_id) = app.chat.active_conversation.as_deref() {
        let agent = app.effective_agent(conversation_id);
        if agent.kind == crate::core::prefs::AgentKind::Cli {
            let name = if agent.name.trim().is_empty() {
                crate::ui::i18n::tr("外部 CLI", "External CLI").to_string()
            } else {
                agent.name.clone()
            };
            let program = agent.program().to_string();
            let model_chip = if crate::agent::cli::model_flag(&program).is_some() {
                cli_model_chip(app, conversation_id, &name, &program, compact, cx)
            } else {
                // 这个 CLI 不认模型开关（也没模型清单可列）：还是那句「由它自己决定」。
                div()
                    .h(px(if compact { 24. } else { 26. }))
                    .px(px(8.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(c(theme::LINE))
                    .bg(c(theme::SURFACE_SOFT))
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .child(ui::t(
                        crate::trf!(
                            "模型：由 {name} 自己决定",
                            "Model: decided by {name}",
                            name = name
                        ),
                        if compact { 10. } else { 10.5 },
                        theme::INK_3,
                    ))
                    .into_any_element()
            };
            if usage.total > 0 {
                let cache_label = match usage.cache_hit {
                    Some(rate) => crate::trf!(
                        "缓存命中 {}",
                        "Cache hit {}",
                        chat::format_percent(rate)
                    ),
                    None => crate::trf!("缓存命中 —", "Cache hit —"),
                };
                return h_flex()
                    .gap(px(6.))
                    .items_center()
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(ui::t(
                                cache_label,
                                if compact { 10. } else { 10.5 },
                                theme::INK_3,
                            )),
                    )
                    .when_some(leading, |s, leading| s.child(leading))
                    .child(model_chip)
                    .child(context_ring_button(app, usage, compact, cx))
                    .into_any_element();
            }
            let text = if agent.cli.remember_session {
                crate::trf!(
                    "上下文由 {name} 自己管理（记住会话续跑）· 客户端不再裁剪历史",
                    "Context is managed by {name} itself (session memory on) · the client does not trim history",
                    name = name
                )
            } else {
                crate::trf!(
                    "上下文由 {name} 自己管理 · 每条消息独立发送",
                    "Context is managed by {name} itself · each message is sent on its own",
                    name = name
                )
            };
            return h_flex()
                .gap(px(6.))
                .items_center()
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(ui::t(
                            text,
                            if compact { 10. } else { 10.5 },
                            theme::INK_3,
                        )),
                )
                .when_some(leading, |s, leading| s.child(leading))
                .child(model_chip)
                .into_any_element();
        }
    }
    let cache_label = match usage.cache_hit {
        Some(rate) => crate::trf!(
            "缓存命中 {}",
            "Cache hit {}",
            chat::format_percent(rate)
        ),
        None => crate::trf!("缓存命中 —", "Cache hit —"),
    };
    // 这组元素摆在输入框里的右下角（见 `render_composer_row`）：缓存命中率（挤了
    // 先截断）→ 模型下拉 → 占比圆圈。统计面板点圆圈展开，开在输入框上方。
    h_flex()
        .gap(px(6.))
        .items_center()
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .child(ui::t(
                    cache_label,
                    if compact { 10. } else { 10.5 },
                    theme::INK_3,
                )),
        )
        .when_some(leading, |s, leading| s.child(leading))
        .child(model_picker_chip(app, compact, cx))
        .child(context_ring_button(app, usage, compact, cx))
        .into_any_element()
}

/// 大模型下拉的触发按钮：显示这条对话用的模型配置名（如「腾讯云」）与模型名，
/// 点一下展开模型下拉（选模型 + 调上下文大小 / 思考强度）。
pub(crate) fn model_picker_chip(app: &App, compact: bool, cx: &mut Context<App>) -> AnyElement {
    let open = app.chat_tray == Some(ChatTray::Model);
    let active = app
        .chat
        .active_conversation
        .as_deref()
        .and_then(|id| app.selected_model_for_conversation(id));
    let config_name = active
        .map(|model| model.name.trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| crate::ui::i18n::tr("未选模型", "No model").to_string());
    let model_name = app
        .chat
        .active_conversation
        .as_deref()
        .and_then(|id| app.selected_model_name_for_conversation(id))
        .unwrap_or_default();
    let fg = if open { theme::BRAND_600 } else { theme::INK_2 };
    let mut chip = ui::h_flex()
        .id("chat-model-trigger")
        .h(px(if compact { 24. } else { 26. }))
        .px(px(if compact { 6. } else { 8. }))
        .gap(px(5.))
        .items_center()
        .flex_shrink_0()
        .rounded(px(8.))
        .border_1()
        .border_color(c(if open { theme::BRAND_600 } else { theme::LINE }))
        .bg(c(if open {
            theme::BRAND_50
        } else {
            theme::SURFACE
        }))
        .cursor_pointer()
        .hover(|s| s.border_color(c(theme::BRAND_600)))
        .child(ui::icon(
            IconName::Cpu,
            if compact { 11. } else { 12. },
            if open { theme::BRAND_600 } else { theme::INK_3 },
        ))
        .child(ui::tb(
            config_name,
            if compact { 10.5 } else { 11. },
            if open { theme::BRAND_600 } else { theme::INK },
            ui::ui_semibold(),
        ));
    if !model_name.is_empty() {
        // 窄面板里模型名要短一点（同一个配置下开了多个模型时，靠它区分在跑哪个）。
        let shown = if compact && model_name.chars().count() > 14 {
            let mut clipped: String = model_name.chars().take(14).collect();
            clipped.push('…');
            clipped
        } else {
            model_name
        };
        chip = chip.child(
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .child(ui::t(
                    format!("· {shown}"),
                    if compact { 10. } else { 10.5 },
                    if open { theme::BRAND_600 } else { theme::INK_3 },
                )),
        );
    }
    chip.child(ui::icon(
        IconName::ChevronDown,
        10.,
        if open { theme::BRAND_600 } else { theme::INK_4 },
    ))
    .on_click(cx.listener(|this, _, _, cx| {
        this.toggle_chat_tray(ChatTray::Model, cx);
    }))
    .into_any_element()
}

/// 上下文占比圆圈：点一下展开 / 收起统计面板（原来的「统计」按钮已去掉，圆圈自己就是
/// 触发按钮，展开时给一圈主色底）。
fn context_ring_button(
    app: &App,
    usage: &ContextUsage,
    compact: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    let open = app.chat_stats_open;
    div()
        .id(if compact {
            "compact-context-ring"
        } else {
            "chat-context-ring"
        })
        .size(px(26.))
        .flex_shrink_0()
        .rounded(px(999.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .when(open, |s| s.bg(c(theme::BRAND_50)))
        .hover(|s| s.bg(c(theme::BRAND_50)))
        .child(context_ring(usage.used, usage.total))
        .on_click(cx.listener(|this, _, _, cx| this.toggle_chat_stats(cx)))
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
    cx: &mut Context<App>,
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
        // 外部 CLI 的窗口不归客户端管（也调不了）：提醒它快满了、建议新开对话。
        let cli_agent = app.effective_agent(&conv.id);
        if cli_agent.kind == crate::core::prefs::AgentKind::Cli {
            let name = if cli_agent.name.trim().is_empty() {
                crate::ui::i18n::tr("外部 CLI", "External CLI").to_string()
            } else {
                cli_agent.name.clone()
            };
            (
                theme::AMBER_50,
                theme::AMBER_INK,
                crate::trf!(
                    "上下文已用 {percent}（{used} / {total}），接近模型窗口上限：继续对话 {name} 会自己压缩早期对话，建议新开对话。",
                    "Context is {percent} full ({used} / {total}), close to the model window: {name} will compact earlier messages on its own — starting a new chat is recommended."
                ),
            )
        } else {
            (
                theme::AMBER_50,
                theme::AMBER_INK,
                crate::trf!(
                    "上下文已用 {percent}（{used} / {total}），接近模型窗口上限：继续对话会先压缩早期消息，建议新开对话或调大上下文大小。",
                    "Context is {percent} full ({used} / {total}), close to the model window: continuing will compact earlier messages — start a new chat or raise the context size."
                ),
            )
        }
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
                    .child(text.clone()),
            )
            .child(crate::chat::live::feedback_copy_chip(
                "chat-context-warning-copy",
                text,
                cx,
            ))
            .into_any_element(),
    )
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
                .w(px(46.))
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
                .w(px(28.))
                .flex_shrink_0()
                .flex()
                .justify_end()
                .child(ui::t(chat::format_percent(fraction), 10., theme::INK_3)),
        )
        .child(
            div()
                .w(px(44.))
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

/// One number of the model health grid: zero stays muted, a non-zero count gets
/// emphasis (tabular, right-aligned in its column).
fn health_cell(value: u64) -> AnyElement {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .justify_end()
        .child(if value == 0 {
            ui::t("0", 10., theme::INK_4).into_any_element()
        } else {
            ui::tb(value.to_string(), 10., theme::INK_2, ui::ui_semibold()).into_any_element()
        })
        .into_any_element()
}

/// Header cell of the health grid (今天 / 本周 / 本月), right-aligned like the
/// numbers below it.
fn health_head_cell(label: String) -> AnyElement {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .justify_end()
        .child(ui::t(label, 10., theme::INK_3))
        .into_any_element()
}

/// One category row of the health grid: colour dot + label, then the three
/// period counts.
fn health_row(label: String, dot_color: u32, today: u64, week: u64, month: u64) -> AnyElement {
    h_flex()
        .w_full()
        .gap(px(4.))
        .items_center()
        .child(
            h_flex()
                .w(px(62.))
                .flex_shrink_0()
                .gap(px(5.))
                .items_center()
                .child(div().size(px(6.)).rounded(px(3.)).bg(c(dot_color)))
                .child(ui::t(label, 10., theme::INK_2)),
        )
        .child(health_cell(today))
        .child(health_cell(week))
        .child(health_cell(month))
        .into_any_element()
}

/// 一个模型的「模型健康」小表：今天 / 本周 / 本月 × 超时 / 失败 / 限流（记录见
/// `model::health`）。只出现在选模型列表的悬浮详情卡里，标签列 62px 好塞进 248px
/// 宽（外带 8px 边距）的卡。
fn health_grid(periods: &crate::model::health::HealthPeriods) -> AnyElement {
    v_flex()
        .w_full()
        .gap(px(3.))
        .child(
            h_flex()
                .w_full()
                .gap(px(4.))
                .items_center()
                .child(div().w(px(62.)).flex_shrink_0())
                .child(health_head_cell(
                    crate::ui::i18n::tr("今天", "Today").to_string(),
                ))
                .child(health_head_cell(
                    crate::ui::i18n::tr("本周", "This week").to_string(),
                ))
                .child(health_head_cell(
                    crate::ui::i18n::tr("本月", "This month").to_string(),
                )),
        )
        .child(health_row(
            crate::ui::i18n::tr("超时", "Timeouts").to_string(),
            theme::AMBER,
            periods.today.timeout,
            periods.week.timeout,
            periods.month.timeout,
        ))
        .child(health_row(
            crate::ui::i18n::tr("失败", "Failures").to_string(),
            theme::RED,
            periods.today.failure,
            periods.week.failure,
            periods.month.failure,
        ))
        .child(health_row(
            crate::ui::i18n::tr("限流", "Rate limits").to_string(),
            theme::VIOLET,
            periods.today.rate_limit,
            periods.week.rate_limit,
            periods.month.rate_limit,
        ))
        .into_any_element()
}

/// 选模型列表里一行右侧的健康点：今天没有异常就是一颗绿点；有异常时按最严重的那
/// 一类上色并带上今天的次数（失败 → 红，超时 / 限流 → 琥珀）。明细在悬浮卡里。
fn model_health_badge(today: &crate::model::health::DayCounts) -> AnyElement {
    let (dot, ink) = if today.failure > 0 {
        (theme::RED, theme::RED_INK)
    } else if today.rate_limit > 0 || today.timeout > 0 {
        (theme::AMBER, theme::AMBER_INK)
    } else {
        (theme::GREEN, theme::GREEN_INK)
    };
    let total = today.total();
    h_flex()
        .flex_shrink_0()
        .gap(px(4.))
        .items_center()
        .child(div().size(px(6.)).rounded(px(3.)).bg(c(dot)))
        .when(total > 0, |s| {
            s.child(ui::tb(total.to_string(), 10., ink, ui::ui_semibold()))
        })
        .into_any_element()
}

/// 模型名上悬浮弹出的「模型详情」卡：模型名 + 配置 / 上下文 / 思考强度，下面接这个
/// 模型自己的模型健康（今天 / 本周 / 本月 × 超时 / 失败 / 限流）。
///
/// 卡的内容由 `.tooltip(...)` 每次悬浮时现搭一次，所以参数都是按值传进来的
/// 快照：统计只在打开托盘的那一帧取，卡片打开期间不会去再上一次锁。
fn model_detail_card(
    config_name: String,
    model_name: String,
    context_size: u64,
    effort: String,
    periods: crate::model::health::HealthPeriods,
    in_use: bool,
) -> AnyElement {
    let today_total = periods.today.total();
    let (pill_bg, pill_fg, pill_text) = if today_total == 0 {
        (
            theme::GREEN_50,
            theme::GREEN_INK,
            crate::ui::i18n::tr("今日正常", "All good today").to_string(),
        )
    } else {
        (
            theme::AMBER_50,
            theme::AMBER_INK,
            crate::trf!("今日 {} 次异常", "{} issues today", today_total),
        )
    };
    let meta = crate::trf!(
        "{} · 上下文 {} · 思考 {}",
        "{} · context {} · reasoning {}",
        config_name,
        chat::format_token_count(context_size),
        effort
    );
    let hint = if in_use {
        crate::ui::i18n::tr("当前对话正在用", "In use in this chat").to_string()
    } else {
        crate::trf!("点一下切换到 {}", "Click to switch to {}", model_name)
    };
    v_flex()
        .w_full()
        .gap(px(5.))
        .child(
            h_flex()
                .w_full()
                .items_center()
                .gap(px(5.))
                .child(ui::icon(IconName::Cpu, 11., theme::BRAND_600))
                .child(ui::tb(
                    crate::ui::i18n::tr("模型详情", "Model details"),
                    11.,
                    theme::INK,
                    ui::ui_semibold(),
                )),
        )
        .child(ui::tb(model_name, 12.5, theme::INK, ui::ui_semibold()))
        .child(ui::t(meta, 10., theme::INK_3))
        .child(div().w_full().h(px(1.)).bg(c(theme::LINE_SOFT)))
        .child(
            h_flex()
                .w_full()
                .items_center()
                .gap(px(5.))
                .child(ui::icon(IconName::Activity, 11., theme::INK_3))
                .child(ui::tb(
                    crate::ui::i18n::tr("模型健康", "Model health"),
                    10.5,
                    theme::INK_2,
                    ui::ui_semibold(),
                ))
                .child(div().flex_1())
                .child(
                    div()
                        .rounded(px(999.))
                        .bg(c(pill_bg))
                        .px(px(6.))
                        .py(px(1.))
                        .child(ui::t(pill_text, 9.5, pill_fg)),
                ),
        )
        .child(health_grid(&periods))
        .child(ui::t(hint, 9.5, theme::INK_4))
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
    // 面板做小、靠右贴着圆圈：宽 272px（窄面板 292px 里也放得下），右对齐在触发圆
    // 圈上方。
    let mut panel = v_flex()
        .w(px(272.))
        .max_w_full()
        .rounded(px(10.))
        .bg(c(theme::SURFACE_SOFT))
        .border_1()
        .border_color(c(theme::LINE))
        .px(px(8.))
        .py(px(7.))
        .gap(px(5.));
    panel = panel.child(
        h_flex()
            .w_full()
            .items_center()
            .gap(px(6.))
            .child(ui::icon(IconName::LayoutDashboard, 11., theme::BRAND_600))
            .child(ui::tb(
                crate::ui::i18n::tr("对话统计", "Chat stats"),
                11.,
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
                10.,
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
                10.,
                theme::INK_2,
            ))
            .child(ui::t(
                crate::trf!("缓存命中 {}", "Cache hit {}", cache_text),
                10.,
                theme::INK_2,
            )),
    );
    // 上下文用量：原来贴在输入框上方那行字（已用 / 剩余 / 共）挪进面板，输入框
    // 上方只留缓存命中率与占比圆圈。分项条之和就等于这里的「已用」。
    let percent = if usage.total == 0 {
        "0%".to_string()
    } else {
        chat::format_percent(usage.used as f32 / usage.total as f32)
    };
    panel = panel.child(ui::t(
        crate::trf!(
            "上下文 已用 {} · 剩余 {}（共 {} · {}）",
            "Context used {} · remaining {} (total {} · {})",
            chat::format_token_count(usage.used),
            chat::format_token_count(usage.remaining),
            chat::format_token_count(usage.total),
            percent
        ),
        10.,
        theme::INK_2,
    ));
    // 圆环显示的是整条对话的真实体积；压缩发生时说明这一轮发出去的是压缩后的版本。
    if stats.last_dropped > 0 {
        panel = panel.child(ui::t(
            crate::trf!(
                "上一轮省略了 {} 条早期对话（本地记录仍保留）",
                "The last turn left out {} earlier messages (the transcript is kept)",
                stats.last_dropped
            ),
            9.5,
            theme::RED_INK,
        ));
    } else if stats.last_summarized > 0 {
        panel = panel.child(ui::t(
            crate::trf!(
                "上一轮已把 {} 条早期对话摘要压缩后再发送（本地记录仍保留）",
                "The last turn sent a summary of {} earlier messages (the transcript is kept)",
                stats.last_summarized
            ),
            9.5,
            theme::AMBER_INK,
        ));
    }
    // 外部 CLI 对话：它只报整条请求的输入 / 缓存 / 输出 / 思考，不报系统提示与工具
    // 定义的拆分，所以那五条分项条换成它自己报的那几项（加上窗口大小）。
    let cli_program = app.chat.active_conversation.as_deref().and_then(|id| {
        let agent = app.effective_agent(id);
        (agent.kind == crate::core::prefs::AgentKind::Cli).then(|| agent.program().to_string())
    });
    if let Some(program) = cli_program.filter(|_| usage.total > 0) {
        let window = usage.total.max(1);
        panel = panel
            .child(cli_usage_row(
                crate::ui::i18n::tr("本轮输入", "Input").to_string(),
                stats.last_prompt_tokens,
                window,
                theme::BRAND,
            ))
            .child(cli_usage_row(
                crate::ui::i18n::tr("其中缓存", "Cached").to_string(),
                stats.last_cached_tokens,
                window,
                theme::GREEN,
            ))
            .child(cli_usage_row(
                crate::ui::i18n::tr("本轮输出", "Output").to_string(),
                stats.last_completion_tokens,
                window,
                theme::AMBER,
            ))
            .child(cli_usage_row(
                crate::ui::i18n::tr("其中思考", "Thinking").to_string(),
                stats.last_reasoning_tokens,
                window,
                theme::VIOLET,
            ))
            .child(cli_usage_row(
                crate::ui::i18n::tr("窗口", "Window").to_string(),
                window,
                window,
                theme::INK_4,
            ))
            .child(ui::t(
                crate::trf!(
                    "用量取自 {program} 报回的 usage；它报的是这一轮的累计值，按这一轮的模型调用次数摊到每次请求",
                    "Usage reported by {program}; it reports the turn total, split across this turn's model calls",
                    program = program
                ),
                9.5,
                theme::INK_4,
            ));
    } else {
        // Context split of what is currently in use.
        let total = usage.used.max(1);
        panel = panel
            .child(breakdown_row(
                crate::ui::i18n::tr("系统提示", "System").to_string(),
                usage.breakdown.system,
                total,
                theme::BRAND,
            ))
            .child(breakdown_row(
                crate::ui::i18n::tr("工具定义", "Tools").to_string(),
                usage.breakdown.tools,
                total,
                theme::VIOLET,
            ))
            .child(breakdown_row(
                crate::ui::i18n::tr("对话历史", "History").to_string(),
                usage.breakdown.history,
                total,
                theme::GREEN,
            ))
            .child(breakdown_row(
                crate::ui::i18n::tr("工具结果", "Tool results").to_string(),
                usage.breakdown.tool_results,
                total,
                theme::AMBER,
            ))
            .child(breakdown_row(
                crate::ui::i18n::tr("其他", "Other").to_string(),
                usage.breakdown.other,
                total,
                theme::INK_4,
            ));
    }
    h_flex()
        .w_full()
        .justify_end()
        .pb(px(6.))
        .child(panel)
        .into_any_element()
}

/// 外部 CLI 对话统计面板里的一行：标签 + 一条占比条（占总窗口的多少）+ 数值。
fn cli_usage_row(label: String, tokens: u64, window: u64, color: u32) -> AnyElement {
    let fraction = if window == 0 {
        0.0
    } else {
        (tokens as f32 / window as f32).clamp(0.0, 1.0)
    };
    h_flex()
        .w_full()
        .gap(px(6.))
        .items_center()
        .child(
            div()
                .w(px(46.))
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
                .flex_shrink_0()
                .child(ui::t(
                    chat::format_token_count(tokens),
                    10.,
                    theme::INK_2,
                )),
        )
        .into_any_element()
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

    // 一行放完五个选择器：权限、模式、技能、连接器、协作（团队成员 / 群聊拉人）。
    // 能力只在开新对话时选（见 `capability_cards`），这里放的是这条对话的开关。
    let mut row = h_flex()
        .w_full()
        .pb(px(6.))
        .gap(px(6.))
        .items_center()
        .flex_wrap()
        .child(perm_btn)
        .child(mode_btn)
        .child(agent_chip(app, compact, cx))
        .child(skills_dropdown(app, compact, cx))
        .child(connector_dropdown(app, compact, cx))
        .child(items_dropdown(app, compact, cx))
        .child(team_collab_btn(app, cx));
    if !compact {
        row = row
            .child(div().flex_1())
            .child(ui::t(crate::ui::i18n::tr("权限与模式按对话保存", "Permission and mode are saved per chat"), 10.5, theme::INK_4));
    }
    row.into_any_element()
}

/// 输入框上方选择器行里的「智能体」chip：显示这条对话用的智能体（内置的通用助手
/// 或自定义档案 / 外部 CLI），点一下展开智能体面板（见 `render_tray` 的
/// `ChatTray::Agent`）。
fn agent_chip(app: &App, compact: bool, cx: &mut Context<App>) -> AnyElement {
    let conversation_id = app.chat.active_conversation.clone().unwrap_or_default();
    let agent = app.effective_agent(&conversation_id);
    let open = app.chat_tray == Some(ChatTray::Agent);
    let name = if agent.name.trim().is_empty() {
        crate::ui::i18n::tr("通用助手", "Assistant").to_string()
    } else {
        agent.name.clone()
    };
    let glyph: String = name
        .chars()
        .find(|ch| !ch.is_whitespace())
        .map(|ch| ch.to_string())
        .unwrap_or_else(|| "?".to_string());
    let fg = if open { theme::BRAND_600 } else { theme::INK_2 };
    ui::h_flex()
        .id("chat-agent-trigger")
        .h(px(28.))
        .px(px(7.))
        .gap(px(5.))
        .items_center()
        .rounded(px(8.))
        .border_1()
        .border_color(c(if open {
            theme::BRAND_600
        } else {
            theme::LINE
        }))
        .bg(c(if open {
            theme::BRAND_50
        } else {
            theme::SURFACE_SOFT
        }))
        .cursor_pointer()
        .hover(|s| s.border_color(c(theme::BRAND_600)))
        .child(ui::avatar(
            SharedString::from(glyph),
            18.,
            agent.hue,
            theme::SURFACE,
        ))
        .child(ui::t(
            crate::trf!("智能体：{name}", "Agent: {name}"),
            if compact { 10.5 } else { 11. },
            fg,
        ))
        .child(ui::icon(IconName::ChevronDown, 10., theme::INK_4))
        .on_click(cx.listener(|this, _, _, cx| {
            this.toggle_chat_tray(ChatTray::Agent, cx);
        }))
        .into_any_element()
}

/// 输入框上方选择器行里的「需求与待办」下拉：折叠态显示已勾几项（没勾时显示项目
/// 里未完成的条目数），点开是勾选面板（见 `render_tray` 的 `ChatTray::Items`）。
fn items_dropdown(app: &App, compact: bool, cx: &mut Context<App>) -> AnyElement {
    let picked = app
        .active_conversation()
        .map(|conv| conv.picked_items.len())
        .unwrap_or(0);
    let open_count = app
        .active_chat_items_project()
        .and_then(|(_, key)| app.chat.project(&key))
        .map(|project| project.open_item_count())
        .unwrap_or(0);
    let open = app.chat_tray == Some(ChatTray::Items);
    let label = if picked > 0 {
        crate::trf!("需求与待办 · {n}", "Requirements & to-dos · {n}", n = picked)
    } else if open_count > 0 {
        crate::trf!(
            "需求与待办 · {n}",
            "Requirements & to-dos · {n}",
            n = open_count
        )
    } else {
        crate::ui::i18n::tr("需求与待办", "Requirements & to-dos").to_string()
    };
    let fg = if picked > 0 || open {
        theme::BRAND_600
    } else if open_count > 0 {
        theme::INK_2
    } else {
        theme::INK_4
    };
    ui::h_flex()
        .id("chat-items-trigger")
        .h(px(28.))
        .px(px(7.))
        .gap(px(5.))
        .items_center()
        .rounded(px(8.))
        .border_1()
        .border_color(c(if open { theme::BRAND_600 } else { theme::LINE }))
        .bg(c(if open {
            theme::BRAND_50
        } else {
            theme::SURFACE
        }))
        .cursor_pointer()
        .hover(|s| s.border_color(c(theme::BRAND)))
        .child(ui::icon(IconName::ListTodo, if compact { 12. } else { 13. }, fg))
        .child(ui::t(label, if compact { 10.5 } else { 11. }, fg))
        .child(ui::icon(IconName::ChevronDown, 11., theme::INK_3))
        .on_click(cx.listener(|this, _, _, cx| {
            this.toggle_item_tray(cx);
        }))
        .into_any_element()
}

/// 输入框上方选择器行里的「技能」下拉：折叠态写明这条对话挂了哪几项技能，展开后
/// 列出全局技能库（`~/.aiapp/skills/`）里扫出来的技能，点一下勾上、再点取消。
///
/// 能力（创意设计 / 代码编辑 / 普通）只在开新对话时选（见 [`capability_cards`]），
/// 对话里不再提供切换；想换工作面就新开一条对话。
fn skills_dropdown(app: &App, compact: bool, cx: &mut Context<App>) -> AnyElement {
    let Some(conv) = app.active_conversation() else {
        return div().into_any_element();
    };
    let active = conv.effective_skills_in(app.skill_project_key().as_deref());
    let open = app.chat_tray == Some(ChatTray::Skill);
    let label = match active.as_slice() {
        [] => crate::ui::i18n::tr("技能 · 未启用", "Skills · off").to_string(),
        [only] => crate::trf!("技能 · {}", "Skills · {}", only.name()),
        [first, rest @ ..] => {
            let count = rest.len() + 1;
            crate::trf!(
                "技能 · {} 等 {} 个",
                "Skills · {} +{}",
                first.name(),
                count
            )
        }
    };
    let fg = if active.is_empty() {
        theme::INK_4
    } else {
        theme::INK_2
    };
    ui::h_flex()
        .id("chat-skills-trigger")
        .h(px(28.))
        .px(px(7.))
        .gap(px(5.))
        .items_center()
        .rounded(px(8.))
        .border_1()
        .border_color(c(if open { theme::BRAND_600 } else { theme::LINE }))
        .bg(c(if open {
            theme::BRAND_50
        } else {
            theme::SURFACE
        }))
        .cursor_pointer()
        .hover(|s| s.border_color(c(theme::BRAND)))
        .child(ui::icon(IconName::Sparkles, if compact { 12. } else { 13. }, fg))
        .child(ui::t(label, if compact { 10.5 } else { 11. }, fg))
        .child(ui::icon(IconName::ChevronDown, 11., theme::INK_3))
        .on_click(cx.listener(|this, _, _, cx| {
            this.toggle_chat_tray(ChatTray::Skill, cx);
        }))
        .into_any_element()
}

/// 员工单聊 / 员工群聊的 chip：显示这条对话是谁（单聊：一位员工；群聊：几位员工），
/// 点开的是成员面板——群聊里可以拉人、移出成员，单聊里可以把这位员工拉去建群。
fn team_chat_chip(
    conversation_id: &str,
    kind: &chat::TeamChatKind,
    roster: &[chat::TeamMember],
    cx: &mut Context<App>,
) -> AnyElement {
    let (label, icon, hue) = match kind {
        chat::TeamChatKind::Agent => (
            String::new(),
            IconName::MessageSquare,
            theme::BRAND,
        ),
        chat::TeamChatKind::Direct { member } => match chat::member_of(roster, member) {
            Some(member) => (
                member.label(),
                IconName::MessageSquare,
                member.hue,
            ),
            None => (
                crate::ui::i18n::tr("员工单聊", "Direct chat").to_string(),
                IconName::MessageSquare,
                theme::BRAND,
            ),
        },
        chat::TeamChatKind::Group { members } => {
            let names: Vec<String> = members
                .iter()
                .filter_map(|id| chat::member_of(roster, id))
                .map(|member| member.name.clone())
                .collect();
            let label = if names.is_empty() {
                crate::ui::i18n::tr("协作", "Collaboration").to_string()
            } else {
                crate::trf!("协作：{}", "Collaboration: {}", names.join("、"))
            };
            (label, IconName::Users, theme::VIOLET)
        }
    };
    let conversation_id = conversation_id.to_string();
    ui::h_flex()
        .id("chat-team-chat-chip")
        .h(px(28.))
        .px(px(7.))
        .gap(px(5.))
        .items_center()
        .rounded(px(8.))
        .border_1()
        .border_color(c(hue))
        .bg(c(theme::SURFACE_SOFT))
        .cursor_pointer()
        .hover(|s| s.bg(c(theme::SURFACE)))
        .child(
            div()
                .size(px(18.))
                .rounded(px(5.))
                .bg(c(hue))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .child(ui::icon(icon, 11., theme::SURFACE)),
        )
        .child(ui::t(label, 11., theme::INK_2))
        .on_click(cx.listener(move |this, _, _window, cx| {
            if conversation_id.is_empty() {
                return;
            }
            this.toggle_chat_tray(ChatTray::Team, cx);
        }))
        .into_any_element()
}

/// 协作 chip（在输入框下面那一行）: names the AI team members that will work
/// on this chat.
///
/// * AI 团队模式: the project's whole enabled team runs on every turn, so the
///   chip reads 协作：全员（团队模式） and is not switchable per chat;
/// * 普通 / 开发者模式: the user names one or two members (a click opens the
///   picker tray) — a turn then costs at most two extra requests instead of one
///   per member, which keeps tokens and rate limits under control. With nobody
///   named the chip reads 协作：无.
///
/// Muted when the project has no member enabled yet.
fn team_collab_btn(app: &App, cx: &mut Context<App>) -> AnyElement {
    let conversation_id = app.chat.active_conversation.clone().unwrap_or_default();
    // 和员工的单聊 / 员工群聊：chip 换成这位员工 / 这个群的标记，点开的是成员
    // 面板（见 render_tray 的 ChatTray::Team），不再叠加普通对话的团队协作。
    let kind = app
        .chat
        .conversation(&conversation_id)
        .map(|conv| conv.kind.clone())
        .unwrap_or(chat::TeamChatKind::Agent);
    if !kind.is_agent() {
        let roster = app.roster_of_conversation(&conversation_id).to_vec();
        return team_chat_chip(&conversation_id, &kind, &roster, cx);
    }
    let available = app.team_collab_available(&conversation_id);
    // AI 团队模式 forces collaboration on, so the chip reflects the effective
    // state rather than the per-chat pick alone.
    let forced = app.prefs.mode.forces_team_collab();
    let picked: Vec<String> = app
        .team_picked(&conversation_id)
        .into_iter()
        .map(|member| member.name)
        .collect();
    let on = app.team_collab_on(&conversation_id);
    let label = if forced {
        crate::ui::i18n::tr(
            "协作：全员（团队模式）",
            "Collaboration: everyone (team mode)",
        )
        .to_string()
    } else if picked.is_empty() {
        crate::ui::i18n::tr("协作：无", "Collaboration: none").to_string()
    } else {
        crate::trf!("协作：{}", "Collaboration: {}", picked.join(" + "))
    };
    let (border, bg, fg) = if on && available {
        (theme::VIOLET, theme::VIOLET_50, theme::VIOLET)
    } else if available && !on {
        (theme::LINE, theme::SURFACE_SOFT, theme::INK_2)
    } else {
        // Either no member is enabled, or team mode is on without members:
        // nothing will actually run, so keep the chip muted.
        (theme::LINE, theme::SURFACE_SOFT, theme::INK_4)
    };
    ui::h_flex()
        .id("chat-team-collab-trigger")
        .h(px(28.))
        .px(px(7.))
        .gap(px(5.))
        .items_center()
        .rounded(px(8.))
        .border_1()
        .border_color(c(border))
        .bg(c(bg))
        .cursor_pointer()
        .hover(|s| s.border_color(c(theme::VIOLET)))
        .child(
            div()
                .size(px(18.))
                .rounded(px(5.))
                .bg(c(if on && available {
                    theme::VIOLET
                } else {
                    theme::LINE_SOFT
                }))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .child(ui::icon(
                    IconName::Users,
                    11.,
                    if on && available {
                        theme::SURFACE
                    } else {
                        theme::INK_3
                    },
                )),
        )
        .child(ui::t(label, 11., fg))
        .on_click(cx.listener(move |this, _, _window, cx| {
            if conversation_id.is_empty() {
                return;
            }
            // Without an enabled team member there is nobody to collaborate
            // with: point the user at the project's AI team tab instead.
            if !this.team_collab_available(&conversation_id) {
                this.dev_notice = Some(
                    crate::ui::i18n::tr(
                        "还没有启用 AI 团队成员：请在「项目 → AI 团队」里勾选要参与的成员。",
                        "No AI team member is enabled yet: turn some on under Project → AI team.",
                    )
                    .to_string(),
                );
                cx.notify();
                return;
            }
            if this.prefs.mode.forces_team_collab() {
                // The whole roster runs in AI team mode: say so instead of
                // opening a picker that would not change anything.
                this.note_team_mode_locked(cx);
                return;
            }
            this.toggle_chat_tray(ChatTray::Team, cx);
        }))
        .into_any_element()
}

/// 员工单聊 / 员工群聊的成员面板（ChatTray::Team）：
/// * 单聊：这位员工的资料 +「拉人协作」；
/// * 群聊：全部员工列表，点一下拉进群，再点一下移出群。
fn team_chat_tray(
    app: &App,
    conversation_id: &str,
    kind: &chat::TeamChatKind,
    mut card: Div,
    compact: bool,
    cx: &mut Context<App>,
) -> Div {
    let roster: Vec<chat::TeamMember> = app.roster_of_conversation(conversation_id).to_vec();
    match kind {
        chat::TeamChatKind::Agent => card,
        chat::TeamChatKind::Direct { member } => {
            card = card.child(
                div().px(px(6.)).pt(px(2.)).pb(px(4.)).child(ui::eyebrow(
                    crate::ui::i18n::tr("员工单聊", "Direct chat"),
                    theme::INK_4,
                )),
            );
            let Some(member) = chat::member_of(&roster, member) else {
                return card;
            };
            card = card.child(
                ui::h_flex()
                    .px(px(7.))
                    .py(px(6.))
                    .gap(px(8.))
                    .items_start()
                    .child(ui::avatar(
                        member.name().chars().next().unwrap_or('a').to_string(),
                        22.,
                        member.hue,
                        theme::SURFACE,
                    ))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(ui::tb(
                                format!("{} · {}", member.name(), member.role()),
                                11.5,
                                theme::INK,
                                ui::ui_medium(),
                            ))
                            .child(ui::t(
                                member.desc(),
                                if compact { 10. } else { 10.5 },
                                theme::INK_3,
                            )),
                    ),
            );
            let path = app.active_project.clone();
            let member_id = member.id.to_string();
            card = card.child(
                div().px(px(7.)).pt(px(4.)).child(
                    ui::btn_soft(
                        "tray-direct-group",
                        crate::ui::i18n::tr("拉人协作", "Invite to collaborate"),
                    )
                    .h(px(28.))
                    .px(px(8.))
                    .child(ui::icon(IconName::Users, 11., theme::VIOLET))
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        this.open_group_modal(&path, &[member_id.clone()], cx);
                        this.chat_tray = None;
                        cx.notify();
                    })),
                ),
            );
            card
        }
        chat::TeamChatKind::Group { members } => {
            card = card.child(div().px(px(6.)).pt(px(2.)).pb(px(4.)).child(
                ui::eyebrow(
                    crate::trf!(
                        "协作成员（{} 人）：点一下加入协作，再点一下移出协作",
                        "Collaborators ({}): click to add, click again to remove",
                        members.len()
                    ),
                    theme::INK_4,
                ),
            ));
            card = card.child(div().px(px(7.)).pb(px(4.)).child(ui::t(
                crate::ui::i18n::tr(
                    "发一句话，成员依次发言、可以互相 @ 交办；@ 谁的姓名就由谁落地执行。",
                    "Send a message: members speak in turn and can @ each other; @ someone's name to have them execute the work.",
                ),
                if compact { 10. } else { 10.5 },
                theme::INK_3,
            )));
            for (index, member) in roster.iter().enumerate() {
                let selected = members.iter().any(|id| id == &member.id);
                let member_id = member.id.clone();
                let conversation_id = conversation_id.to_string();
                let row = ui::h_flex()
                    .id(("tray-group-member", index))
                    .w_full()
                    .px(px(7.))
                    .py(px(6.))
                    .gap(px(8.))
                    .items_start()
                    .rounded(px(7.))
                    .cursor_pointer()
                    .when(selected, |s| s.bg(c(theme::VIOLET_50)))
                    .when(!selected, |s| s.hover(|h| h.bg(c(theme::SURFACE))))
                    .child(ui::avatar(
                        member.name().chars().next().unwrap_or('a').to_string(),
                        22.,
                        if selected { member.hue } else { theme::LINE },
                        if selected {
                            theme::SURFACE
                        } else {
                            theme::INK_3
                        },
                    ))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(ui::tb(
                                format!("{} · {}", member.name(), member.role()),
                                11.5,
                                if selected { theme::VIOLET } else { theme::INK },
                                ui::ui_medium(),
                            ))
                            .child(ui::t(
                                member.desc(),
                                if compact { 10. } else { 10.5 },
                                theme::INK_3,
                            )),
                    )
                    .when(selected, |s| s.child(ui::icon(IconName::Check, 13., theme::VIOLET)))
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        this.toggle_group_member(&conversation_id, &member_id, cx);
                    }));
                card = card.child(row);
            }
            card
        }
    }
}

/// 托盘面板（权限 / 模式 / 技能 / 连接器 / 团队 / 大模型）：所有触发按钮都在输入框
/// 上方那一行（选择器行 + 上下文行），面板统一贴在选择器行上方渲染。
/// 弹窗里行尾的编辑 / 删除按钮：平时透明，悬停到这一行（`group_hover`）才显出来。
/// `group` 必须按行唯一 —— 同名组只会记住最后 push 的那一行，别的行就永远显不出来。
fn item_row_actions(
    group: SharedString,
    kind: chat::ItemKind,
    index: usize,
    id: String,
    cx: &mut Context<App>,
) -> AnyElement {
    let (edit_id_tag, delete_id_tag) = match kind {
        chat::ItemKind::Requirement => ("tray-item-req-edit", "tray-item-req-delete"),
        chat::ItemKind::Todo => ("tray-item-todo-edit", "tray-item-todo-delete"),
    };
    let edit_id = id.clone();
    let delete_id = id;
    h_flex()
        .gap(px(2.))
        .flex_shrink_0()
        .opacity(0.)
        .group_hover(group, |s| s.opacity(1.))
        .child(
            div()
                .id((edit_id_tag, index))
                .size(px(22.))
                .rounded(px(6.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(crate::ui::i18n::tr("编辑", "Edit"))
                        .build(window, cx)
                })
                .child(ui::icon(IconName::Pencil, 12., theme::INK_4))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.begin_item_edit(kind, &edit_id, window, cx);
                })),
        )
        .child(
            div()
                .id((delete_id_tag, index))
                .size(px(22.))
                .rounded(px(6.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.bg(c(theme::RED_50)))
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(crate::ui::i18n::tr("删除", "Delete"))
                        .build(window, cx)
                })
                .child(ui::icon(IconName::Trash, 12., theme::INK_4))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.ask_delete_item(kind, &delete_id, window, cx);
                })),
        )
        .into_any_element()
}

/// 弹窗里一条条目的行内编辑表单：标题输入框（需求与待办共用）、需求的描述文本域
/// 与优先级三选一，右下角取消 / 保存。回车保存、Esc 取消（容器挂着 `ItemTrayEdit`
/// 上下文，Esc 由 `init_item_tray_key_bindings` 绑到 `ItemTrayCancel`）。
fn item_editor_row(
    kind: chat::ItemKind,
    title_input: &Entity<InputState>,
    detail_input: &Entity<TextareaState>,
    priority: chat::ItemPriority,
    compact: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    let is_requirement = kind == chat::ItemKind::Requirement;
    let mut body = v_flex()
        .flex_1()
        .min_w_0()
        .gap(px(4.))
        .child(ui::field(
            title_input,
            "item-tray-edit-title",
            if compact { 26. } else { 28. },
            theme::SURFACE,
            theme::BRAND_600,
            theme::INK,
        ));
    if is_requirement {
        body = body.child(ui::textarea_box(
            detail_input,
            "item-tray-edit-detail",
            if compact { 50. } else { 58. },
            theme::SURFACE,
            theme::LINE,
            theme::INK,
        ));
    }
    let mut tools = h_flex().w_full().gap(px(6.)).items_center();
    if is_requirement {
        tools = tools.child(ui::t(
            crate::ui::i18n::tr("优先级", "Priority"),
            10.,
            theme::INK_4,
        ));
        let mut seg = h_flex()
            .gap(px(0.))
            .rounded(px(6.))
            .border_1()
            .border_color(c(theme::LINE))
            .bg(c(theme::SURFACE))
            .overflow_hidden();
        for (index, option) in chat::ItemPriority::ALL.into_iter().enumerate() {
            let selected = option == priority;
            seg = seg.child(
                div()
                    .id(("tray-item-priority", index))
                    .h(px(22.))
                    .px(px(9.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .when(selected, |s| s.bg(c(theme::BRAND_50)))
                    .when(!selected, |s| s.hover(|h| h.bg(c(theme::SURFACE_SOFT))))
                    .child(ui::t(
                        option.label(),
                        10.,
                        if selected { theme::BRAND_600 } else { theme::INK_3 },
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.set_item_tray_priority(option, cx);
                    })),
            );
        }
        tools = tools.child(seg);
    }
    tools = tools
        .child(div().flex_1())
        .child(
            ui::btn_outline(
                "tray-item-edit-cancel",
                crate::ui::i18n::tr("取消", "Cancel"),
            )
            .h(px(24.))
            .px(px(9.))
            .on_click(cx.listener(|this, _, window, cx| {
                cx.stop_propagation();
                this.cancel_item_edit(window, cx);
            })),
        )
        .child(
            ui::btn_primary("tray-item-edit-save", crate::ui::i18n::tr("保存", "Save"))
                .h(px(24.))
                .px(px(9.))
                .on_click(cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.submit_item_edit(window, cx);
                })),
        );
    let hint = if is_requirement {
        crate::ui::i18n::tr(
            "Enter 保存 · Esc 取消 · 描述里 Shift+Enter 换行",
            "Enter to save · Esc to cancel · Shift+Enter for a new line in the description",
        )
    } else {
        crate::ui::i18n::tr("Enter 保存 · Esc 取消", "Enter to save · Esc to cancel")
    };
    body = body.child(tools).child(ui::t(hint, 9.5, theme::INK_4));
    h_flex()
        .w_full()
        .px(px(8.))
        .py(px(8.))
        .gap(px(8.))
        .items_start()
        .rounded(px(8.))
        .border_1()
        .border_color(c(theme::LINE))
        .bg(c(theme::SURFACE))
        .key_context("ItemTrayEdit")
        .on_action(
            cx.listener(|this, _: &crate::app::ItemTrayCancel, window, cx| {
                this.cancel_item_edit(window, cx);
            }),
        )
        .child(
            div()
                .size(px(20.))
                .rounded(px(5.))
                .border_1()
                .border_color(c(theme::LINE_SOFT))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .child(ui::icon(
                    if is_requirement {
                        IconName::ClipboardList
                    } else {
                        IconName::ListTodo
                    },
                    11.,
                    theme::INK_3,
                )),
        )
        .child(body)
        .into_any_element()
}

/// 弹窗里一条的删除确认条：红框里写清后果，点「确认删除」才真的删，点「取消」回到
/// 普通行。确认前条目不动、勾选也不动。
fn item_delete_confirm_row(
    icon: IconName,
    title: String,
    detail: Option<String>,
    warn: &'static str,
    compact: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    ui::h_flex()
        .w_full()
        .px(px(7.))
        .py(px(7.))
        .gap(px(8.))
        .items_start()
        .rounded(px(8.))
        .border_1()
        .border_color(c(theme::RED))
        .bg(c(theme::RED_50))
        .child(
            div()
                .size(px(20.))
                .rounded(px(5.))
                .border_1()
                .border_color(c(theme::RED))
                .bg(c(theme::SURFACE))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .child(ui::icon(icon, 11., theme::RED_INK)),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(3.))
                .child(ui::t(
                    title,
                    if compact { 10.5 } else { 11.5 },
                    theme::INK,
                ))
                .when_some(detail, |s, preview| {
                    s.child(
                        ui::t(preview, 10.5, theme::INK_3)
                            .w_full()
                            .min_w_0()
                            .line_clamp(2),
                    )
                })
                .child(
                    h_flex()
                        .w_full()
                        .gap(px(8.))
                        .items_center()
                        .pt(px(5.))
                        .mt(px(1.))
                        .border_t_1()
                        .border_color(c(theme::RED))
                        .child(ui::t(warn, 10., theme::RED_INK).flex_1().min_w_0())
                        .child(
                            ui::btn_outline(
                                "tray-item-delete-cancel",
                                crate::ui::i18n::tr("取消", "Cancel"),
                            )
                            .h(px(24.))
                            .px(px(9.))
                            .flex_shrink_0()
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.cancel_item_delete(cx);
                            })),
                        )
                        .child(
                            div()
                                .id("tray-item-delete-confirm")
                                .h(px(24.))
                                .px(px(10.))
                                .rounded(px(6.))
                                .bg(c(theme::RED))
                                .flex()
                                .items_center()
                                .flex_shrink_0()
                                .cursor_pointer()
                                .hover(|s| s.bg(c(theme::RED_INK)))
                                .child(ui::t(
                                    crate::ui::i18n::tr("确认删除", "Delete"),
                                    10.5,
                                    theme::SURFACE,
                                ))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.confirm_item_delete(cx);
                                })),
                        ),
                ),
        )
        .into_any_element()
}

/// 外部 CLI 智能体的模型 chip（输入框上方那行的最右边）：显示这条对话给这个 CLI 选的
/// 模型，点一下展开模型下拉（清单由 CLI 自己给，见 [`render_cli_model_tray`]）。
fn cli_model_chip(
    app: &App,
    conversation_id: &str,
    agent_name: &str,
    program: &str,
    compact: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    let open = app.chat_tray == Some(ChatTray::Model);
    let selected = app
        .chat
        .conversation(conversation_id)
        .and_then(|conv| conv.cli_model.clone())
        .map(|model| model.trim().to_string())
        .filter(|model| !model.is_empty());
    let model_label = match selected.as_deref() {
        Some(slug) => cli_model_label(app, program, slug),
        None => crate::ui::i18n::tr("由它自己决定", "decided by itself").to_string(),
    };
    let accent = if open { theme::BRAND_600 } else { theme::INK_2 };
    h_flex()
        .id("chat-cli-model-trigger")
        .h(px(if compact { 24. } else { 26. }))
        .px(px(if compact { 6. } else { 8. }))
        .gap(px(5.))
        .items_center()
        .flex_shrink_0()
        .rounded(px(8.))
        .border_1()
        .border_color(c(if open { theme::BRAND_600 } else { theme::LINE }))
        .bg(c(if open {
            theme::BRAND_50
        } else {
            theme::SURFACE
        }))
        .cursor_pointer()
        .hover(|s| s.border_color(c(theme::BRAND_600)))
        .child(ui::icon(
            IconName::Cpu,
            if compact { 11. } else { 12. },
            if open { theme::BRAND_600 } else { theme::INK_3 },
        ))
        .child(ui::tb(
            agent_name.to_string(),
            if compact { 10.5 } else { 11. },
            accent,
            ui::ui_semibold(),
        ))
        .child(ui::t(
            format!("· {model_label}"),
            if compact { 10. } else { 10.5 },
            if open { theme::BRAND_600 } else { theme::INK_3 },
        ))
        .child(ui::icon(
            IconName::ChevronDown,
            10.,
            if open { theme::BRAND_600 } else { theme::INK_4 },
        ))
        .on_click(cx.listener(|this, _, _, cx| this.toggle_chat_tray(ChatTray::Model, cx)))
        .into_any_element()
}

/// 模型下拉里那一项怎么显示：能查到这个 CLI 报出来的显示名就用它，查不到（清单还没取
/// 到 / 这一项已经从清单里没了）就原样显示 slug。
fn cli_model_label(app: &App, program: &str, slug: &str) -> String {
    if let Some(crate::app::CliModelsState::Ready(models)) = app.cli_models.get(program) {
        if let Some(model) = models.iter().find(|model| model.slug == slug) {
            return model.name.clone();
        }
    }
    slug.to_string()
}

/// 外部 CLI 智能体的模型下拉：第一项是「由它自己决定」（不传模型参数），后面是这个 CLI
/// 自己报出来的模型清单（如 `codex debug models`），选中的那一项打勾。清单还没取到 /
/// 取不到时只列第一项，配一句说明。
fn render_cli_model_tray(
    app: &App,
    program: &str,
    compact: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    let conversation_id = app.chat.active_conversation.clone().unwrap_or_default();
    let agent = app.effective_agent(&conversation_id);
    let name = {
        let trimmed = agent.name.trim();
        if trimmed.is_empty() {
            crate::ui::i18n::tr("外部 CLI", "External CLI").to_string()
        } else {
            trimmed.to_string()
        }
    };
    let selected = app
        .chat
        .conversation(&conversation_id)
        .and_then(|conv| conv.cli_model.clone())
        .map(|model| model.trim().to_string())
        .filter(|model| !model.is_empty());
    let flag = crate::agent::cli::model_flag(program).unwrap_or("-m");
    let mut card = v_flex()
        .w_full()
        .mb(px(6.))
        .p(px(if compact { 6. } else { 8. }))
        .rounded(px(10.))
        .border_1()
        .border_color(c(theme::LINE))
        .bg(c(theme::SURFACE_SOFT))
        .gap(px(2.));
    card = card.child(
        div().px(px(6.)).pt(px(2.)).pb(px(4.)).child(ui::eyebrow(
            crate::trf!(
                "{name} 的模型（点一项切换）",
                "{name} models (click to switch)",
                name = name
            ),
            theme::INK_4,
        )),
    );

    // 第一项：不指定模型，由 CLI 自己决定（沿用它的默认模型）。
    let auto_on = selected.is_none();
    let auto_conversation = conversation_id.clone();
    card = card.child(
        ui::h_flex()
            .id("tray-cli-model-auto")
            .w_full()
            .px(px(8.))
            .py(px(5.))
            .gap(px(8.))
            .items_center()
            .rounded(px(8.))
            .cursor_pointer()
            .when(auto_on, |s| s.bg(c(theme::BRAND_50)))
            .when(!auto_on, |s| s.hover(|h| h.bg(c(theme::SURFACE))))
            .child(
                div()
                    .size(px(20.))
                    .rounded(px(6.))
                    .bg(c(if auto_on {
                        theme::BRAND
                    } else {
                        theme::LINE_SOFT
                    }))
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .child(ui::icon(
                        IconName::Cpu,
                        11.,
                        if auto_on { theme::SURFACE } else { theme::INK_3 },
                    )),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    .child(ui::tb(
                        crate::trf!(
                            "由 {name} 自己决定",
                            "Decided by {name}",
                            name = name
                        ),
                        if compact { 11. } else { 11.5 },
                        if auto_on { theme::BRAND_600 } else { theme::INK },
                        ui::ui_medium(),
                    ))
                    .child(ui::t(
                        crate::trf!(
                            "不传 {flag}，用 {name} 自己的默认模型",
                            "No {flag}; {name} uses its own default model",
                            flag = flag,
                            name = name
                        ),
                        10.,
                        theme::INK_4,
                    )),
            )
            .when(auto_on, |s| {
                s.child(ui::icon(IconName::Check, 13., theme::BRAND_600))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.set_conversation_cli_model(&auto_conversation, None, cx);
            })),
    );

    // 清单：还没取到 / 取不到时说清楚，取到了就一行一个模型（显示名 + slug）。
    match app.cli_models.get(program) {
        Some(crate::app::CliModelsState::Ready(models)) if !models.is_empty() => {
            let mut list = v_flex().w_full().min_w_0().gap(px(2.));
            for (index, model) in models.iter().enumerate() {
                let on = selected.as_deref() == Some(model.slug.as_str());
                let slug = model.slug.clone();
                let conversation_for_click = conversation_id.clone();
                list = list.child(
                    ui::h_flex()
                        .id(("tray-cli-model", index))
                        .w_full()
                        .px(px(8.))
                        .py(px(5.))
                        .gap(px(8.))
                        .items_center()
                        .rounded(px(8.))
                        .cursor_pointer()
                        .when(on, |s| s.bg(c(theme::BRAND_50)))
                        .when(!on, |s| s.hover(|h| h.bg(c(theme::SURFACE))))
                        .child(
                            div()
                                .size(px(20.))
                                .rounded(px(6.))
                                .bg(c(if on { theme::BRAND } else { theme::LINE_SOFT }))
                                .flex()
                                .items_center()
                                .justify_center()
                                .flex_shrink_0()
                                .child(ui::icon(
                                    IconName::Cpu,
                                    11.,
                                    if on { theme::SURFACE } else { theme::INK_3 },
                                )),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(ui::tb(
                                    model.name.clone(),
                                    if compact { 11. } else { 11.5 },
                                    if on { theme::BRAND_600 } else { theme::INK },
                                    ui::ui_medium(),
                                )),
                        )
                        .child(ui::mono(
                            model.slug.clone(),
                            10.,
                            if on { theme::BRAND_600 } else { theme::INK_4 },
                        ))
                        .when(on, |s| {
                            s.child(ui::icon(IconName::Check, 13., theme::BRAND_600))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_conversation_cli_model(
                                &conversation_for_click,
                                Some(&slug),
                                cx,
                            );
                        })),
                );
            }
            card = card.child(list);
        }
        Some(crate::app::CliModelsState::Loading) | None => {
            card = card.child(div().px(px(6.)).pb(px(4.)).child(ui::t(
                crate::trf!(
                    "正在读取 {name} 的模型清单…",
                    "Reading the model list of {name}…",
                    name = name
                ),
                10.5,
                theme::INK_4,
            )));
        }
        Some(crate::app::CliModelsState::Failed(message)) => {
            card = card.child(
                div()
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(8.))
                    .bg(c(theme::SURFACE))
                    .border_1()
                    .border_color(c(theme::LINE_SOFT))
                    .child(ui::t(message.clone(), 10.5, theme::INK_3)),
            );
        }
        _ => {}
    }

    card = card.child(div().w_full().h(px(1.)).my(px(4.)).bg(c(theme::LINE_SOFT)));
    card = card.child(
        div().px(px(6.)).pb(px(2.)).child(ui::t(
            crate::trf!(
                "点一项就用 {flag} 带给 {name}，对下一条消息生效。",
                "Picking one passes {flag} to {name} on the next message.",
                flag = flag,
                name = name
            ),
            if compact { 10. } else { 10.5 },
            theme::INK_4,
        )),
    );

    let width = if compact { 280. } else { 320. };
    h_flex()
        .w_full()
        .justify_end()
        .child(
            div()
                .id("chat-cli-model-tray")
                .w(px(width))
                .max_h(px(340.))
                .overflow_y_scroll()
                .child(card),
        )
        .into_any_element()
}

pub(crate) fn render_tray(app: &App, compact: bool, cx: &mut Context<App>) -> Option<AnyElement> {
    let tray = app.chat_tray?;
    // 外部 CLI 智能体的模型下拉单独一套：模型清单由 CLI 自己给，没有内置模型那套
    // 配置分组 / 上下文大小 / 思考强度。
    if tray == ChatTray::Model {
        let program = app.active_cli_agent_program();
        if let Some(program) = program {
            return Some(render_cli_model_tray(app, &program, compact, cx));
        }
    }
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
                    .child(ui::eyebrow(crate::ui::i18n::tr("对话权限", "Chat permission"), theme::INK_4)),
            );
            if matches!(active_mode, ChatMode::Ask) {
                // 问答模式固定只读：权限不是可选项，这里只说明当前生效状态。
                card = card.child(
                    div().px(px(7.)).py(px(6.)).child(ui::t(
                        crate::ui::i18n::tr(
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
                    .child(ui::eyebrow(crate::ui::i18n::tr("对话模式", "Chat mode"), theme::INK_4)),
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
        ChatTray::Skill => {
            // 技能目录 = 全局技能库（`~/.aiapp/skills/`）里扫出来的技能 + 本项目分配的
            // 技能 + 内置规则；全局技能库排最前，那是用户自己生成 / 安装的那一批。
            let mut catalog = crate::skill::catalog(app.skill_project_key().as_deref());
            catalog.skills.sort_by_key(|skill| match skill.source {
                chat::SkillSource::Local => 0u8,
                chat::SkillSource::Project => 1,
                chat::SkillSource::Builtin => 2,
            });
            card = card.child(
                div().px(px(6.)).pt(px(2.)).pb(px(4.)).child(ui::eyebrow(
                    crate::ui::i18n::tr(
                        "技能（点一下勾上，再点取消）",
                        "Skills (click to toggle)",
                    ),
                    theme::INK_4,
                )),
            );
            if catalog.skills.is_empty() {
                card = card.child(div().px(px(7.)).py(px(6.)).child(ui::t(
                    crate::ui::i18n::tr(
                        "还没有技能：把技能包放进 ~/.aiapp/skills/，或在项目里分配技能",
                        "No skills yet: drop a skill package into ~/.aiapp/skills/, or assign skills in the project",
                    ),
                    10.5,
                    theme::INK_3,
                )));
            }
            let active_ids: Vec<String> = app
                .active_conversation()
                .map(|conv| {
                    conv.effective_skills_in(app.skill_project_key().as_deref())
                        .into_iter()
                        .map(|skill| skill.id)
                        .collect()
                })
                .unwrap_or_default();
            let mut group: Option<chat::SkillSource> = None;
            let mut list = v_flex()
                .id("chat-skill-list")
                .w_full()
                .max_h(px(if compact { 220. } else { 280. }))
                .overflow_y_scroll()
                .gap(px(1.));
            for (index, skill) in catalog.skills.iter().enumerate() {
                if group != Some(skill.source) {
                    group = Some(skill.source);
                    list = list.child(
                        div()
                            .px(px(7.))
                            .pt(px(4.))
                            .pb(px(2.))
                            .child(ui::eyebrow(skill.source_label(), theme::INK_4)),
                    );
                }
                let on = active_ids.iter().any(|id| id == &skill.id);
                let (icon, hue) = match skill.source {
                    chat::SkillSource::Builtin => (IconName::Sparkles, theme::BRAND),
                    chat::SkillSource::Local => (IconName::Blocks, theme::VIOLET),
                    chat::SkillSource::Project => (IconName::Folder, theme::AMBER_INK),
                };
                let id = skill.id.clone();
                let name = skill.name.clone();
                let desc = skill.desc.clone();
                list = list.child(
                    ui::h_flex()
                        .id(("tray-skill", index))
                        .w_full()
                        .px(px(7.))
                        .py(px(6.))
                        .gap(px(8.))
                        .items_start()
                        .rounded(px(7.))
                        .cursor_pointer()
                        .when(on, |s| s.bg(c(theme::BRAND_50)))
                        .when(!on, |s| s.hover(|h| h.bg(c(theme::SURFACE))))
                        .child(
                            div()
                                .size(px(22.))
                                .rounded(px(6.))
                                .bg(c(if on { hue } else { theme::SURFACE }))
                                .border_1()
                                .border_color(c(hue))
                                .flex()
                                .items_center()
                                .justify_center()
                                .flex_shrink_0()
                                .child(ui::icon(
                                    icon,
                                    12.,
                                    if on { theme::SURFACE } else { hue },
                                )),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(1.))
                                .child(ui::tb(
                                    name,
                                    11.5,
                                    if on { theme::BRAND_600 } else { theme::INK },
                                    ui::ui_medium(),
                                ))
                                .child(ui::t(
                                    desc,
                                    if compact { 10. } else { 10.5 },
                                    theme::INK_3,
                                )),
                        )
                        .when(on, |s| s.child(ui::icon(IconName::Check, 13., theme::BRAND_600)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_chat_skill(&id, cx);
                        })),
                );
            }
            card = card.child(list);
            if !catalog.problems.is_empty() {
                card = card.child(ui::hline(theme::LINE_SOFT)).child(
                    div().px(px(7.)).pt(px(4.)).child(ui::t(
                        crate::trf!(
                            "跳过 {} 个读不出来的技能：{}",
                            "Skipped {} unreadable skill(s): {}",
                            catalog.problems.len(),
                            catalog.problems.join("、")
                        ),
                        10.,
                        theme::INK_4,
                    )),
                );
            }
            card = card.child(ui::hline(theme::LINE_SOFT)).child(
                div().px(px(7.)).pt(px(4.)).pb(px(2.)).child(ui::t(
                    crate::trf!(
                        "全局技能库：{}",
                        "Global skills library: {}",
                        crate::skill::skills_dir().display()
                    ),
                    10.,
                    theme::INK_4,
                )),
            );
        }
        ChatTray::Connector => {
            card = card.child(
                div().px(px(6.)).pt(px(2.)).pb(px(4.)).child(ui::eyebrow(
                    crate::ui::i18n::tr(
                        "连接器 · 外部服务（可同时开多个）",
                        "Connectors · external services (several can be on)",
                    ),
                    theme::INK_4,
                )),
            );
            let active_ids: Vec<String> = app
                .active_conversation()
                .map(|conv| {
                    conv.effective_connectors()
                        .into_iter()
                        .map(|connector| connector.id.to_string())
                        .collect()
                })
                .unwrap_or_default();
            for (index, connector) in chat::CONNECTORS.iter().enumerate() {
                let on = active_ids.iter().any(|id| id == connector.id);
                // 没连上的外部服务挂不上：行尾不是开关，而是「去连接」（跳到设置 → 连接器）。
                let link = app.prefs.connector_link(connector.id).cloned();
                let connected = link.is_some();
                let mut text = v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    .child({
                        let name_row = ui::h_flex()
                            .gap(px(6.))
                            .items_center()
                            .child(ui::tb(
                                connector.name(),
                                11.5,
                                if on { theme::INK } else { theme::INK_2 },
                                ui::ui_medium(),
                            ));
                        if connected {
                            name_row.child(ui::pill(
                                crate::ui::i18n::tr("已连接", "Connected"),
                                theme::GREEN_50,
                                theme::GREEN_INK,
                            ))
                        } else {
                            name_row.child(ui::t(
                                crate::ui::i18n::tr("未连接", "Not connected"),
                                10.,
                                theme::INK_4,
                            ))
                        }
                    })
                    .child(ui::t(connector.desc(), 10.5, theme::INK_3));
                if let Some(link) = link.as_ref() {
                    text = text.child(ui::t(link.target.clone(), 10., theme::INK_4));
                }
                let connector_id = connector.id.to_string();
                let trailing: AnyElement = if connected {
                    ui::switch(on).into_any_element()
                } else {
                    h_flex()
                        .flex_shrink_0()
                        .px(px(7.))
                        .py(px(2.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(c(theme::LINE))
                        .child(ui::t(
                            crate::ui::i18n::tr("去连接", "Connect"),
                            10.5,
                            theme::BRAND_600,
                        ))
                        .into_any_element()
                };
                card = card.child(
                    ui::h_flex()
                        .id(("tray-connector", index))
                        .w_full()
                        .px(px(8.))
                        .py(px(7.))
                        .gap(px(9.))
                        .items_center()
                        .rounded(px(8.))
                        .cursor_pointer()
                        .hover(|h| h.bg(c(theme::SURFACE)))
                        .child(ui::icon(connector_icon(connector), 14., connector.hue))
                        .child(text)
                        .child(trailing)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if connected {
                                this.toggle_chat_connector(&connector_id, cx);
                            } else {
                                this.open_connector_settings(Some(&connector_id), window, cx);
                            }
                        })),
                );
            }
            card = card.child(ui::t(
                crate::ui::i18n::tr(
                    "连接器把外部服务接进这条对话；没连上或关掉就完全不写进提示。",
                    "Connectors bring external services into this chat; not connected or switched off means nothing is written into the prompt.",
                ),
                if compact { 10. } else { 10.5 },
                theme::INK_4,
            ));
        }
        ChatTray::Agent => {
            let conversation_id = app.chat.active_conversation.clone().unwrap_or_default();
            let selected_id = app
                .active_conversation()
                .and_then(|conv| conv.agent_id.clone())
                .filter(|id| app.prefs.agent(id).is_some());
            card = card.child(
                div().px(px(6.)).pt(px(2.)).pb(px(4.)).child(ui::eyebrow(
                    crate::ui::i18n::tr("智能体（点一项切换）", "Agent (click to switch)"),
                    theme::INK_4,
                )),
            );
            for (index, choice) in app.agent_choices().into_iter().enumerate() {
                let on = selected_id == choice.id;
                let id = choice.id.clone().unwrap_or_default();
                let glyph: String = choice
                    .name
                    .chars()
                    .find(|ch| !ch.is_whitespace())
                    .map(|ch| ch.to_string())
                    .unwrap_or_else(|| "?".to_string());
                let mut sub_row = h_flex().gap(px(5.)).items_center().child(ui::t(
                    choice.subtitle.clone(),
                    if compact { 10. } else { 10.5 },
                    theme::INK_3,
                ));
                if let Some(installed) = choice.installed {
                    sub_row = sub_row.child(ui::t(
                        if installed {
                            crate::ui::i18n::tr("· 已安装", "· installed")
                        } else {
                            crate::ui::i18n::tr("· 未检测到", "· not found")
                        },
                        10.5,
                        if installed {
                            theme::GREEN_INK
                        } else {
                            theme::AMBER_INK
                        },
                    ));
                }
                let conversation_for_click = conversation_id.clone();
                card = card.child(
                    ui::h_flex()
                        .id(("tray-agent", index))
                        .w_full()
                        .px(px(7.))
                        .py(px(6.))
                        .gap(px(8.))
                        .items_center()
                        .rounded(px(7.))
                        .cursor_pointer()
                        .when(on, |s| s.bg(c(theme::BRAND_50)))
                        .when(!on, |s| s.hover(|h| h.bg(c(theme::SURFACE))))
                        .child(ui::avatar(
                            SharedString::from(glyph),
                            22.,
                            choice.hue,
                            theme::SURFACE,
                        ))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(1.))
                                .child(ui::tb(
                                    choice.name.clone(),
                                    11.5,
                                    if on { theme::BRAND_600 } else { theme::INK },
                                    if on { ui::ui_semibold() } else { ui::ui_medium() },
                                ))
                                .child(sub_row),
                        )
                        .when(on, |s| s.child(ui::icon(IconName::Check, 13., theme::BRAND_600)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_conversation_agent(&conversation_for_click, &id, cx);
                        })),
                );
            }
            card = card
                .child(ui::hline(theme::LINE_SOFT))
                // 「管理智能体」：跳到设置 → 智能体（新增 / 编辑档案、配外部 CLI）。
                .child(
                    ui::h_flex()
                        .id("tray-agent-settings")
                        .w_full()
                        .px(px(7.))
                        .py(px(6.))
                        .gap(px(7.))
                        .items_center()
                        .rounded(px(7.))
                        .cursor_pointer()
                        .hover(|h| h.bg(c(theme::SURFACE)))
                        .child(ui::icon(IconName::Settings2, 12., theme::BRAND_600))
                        .child(ui::tb(
                            crate::ui::i18n::tr("管理智能体", "Manage agents"),
                            if compact { 11. } else { 11.5 },
                            theme::BRAND_600,
                            ui::ui_medium(),
                        ))
                        .child(div().flex_1())
                        .child(ui::icon(IconName::ChevronRight, 11., theme::INK_4))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_agent_settings(cx);
                        })),
                )
                .child(div().px(px(7.)).pt(px(4.)).child(ui::t(
                    if app.chat_responding.contains(&conversation_id) {
                        crate::ui::i18n::tr(
                            "切换对下一条消息生效；正在回复的这一轮仍由当前智能体跑完。",
                            "The switch applies to the next message; the running turn still finishes with the current agent.",
                        )
                    } else {
                        crate::ui::i18n::tr(
                            "切换对下一条消息生效。",
                            "The switch applies to the next message.",
                        )
                    },
                    if compact { 10. } else { 10.5 },
                    theme::INK_4,
                )));
        }
        ChatTray::Model => {
            let conversation_id = app.chat.active_conversation.clone().unwrap_or_default();
            let selected = app
                .selected_model_for_conversation(&conversation_id)
                .cloned();
            let selected_id = selected.as_ref().map(|model| model.id.clone()).unwrap_or_default();
            let selected_name = selected
                .as_ref()
                .map(|model| model.name.trim().to_string())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| crate::ui::i18n::tr("未选模型", "No model").to_string());
            // 同一个配置（同一个地址 + Key）下可以开多个模型：面板上凡是写「当前是哪个」
            // 的地方都带上选中的模型名，两个模型才不会看着一样。
            let selected_model_name = app
                .selected_model_name_for_conversation(&conversation_id)
                .unwrap_or_default();
            let selected_label = if selected_model_name.is_empty() {
                selected_name.clone()
            } else {
                format!("{selected_name} · {selected_model_name}")
            };
            card = card.child(
                div().px(px(6.)).pt(px(2.)).pb(px(4.)).child(ui::eyebrow(
                    crate::ui::i18n::tr("大模型（点一项切换）", "Model (click to switch)"),
                    theme::INK_4,
                )),
            );
            // 按配置分组，组头写配置名（腾讯云 / 中转站…）与这份配置的上下文 / 思考强度，
            // 组内把开启的模型逐个列出来（主模型在前），选中的那一项打勾。
            let mut list = v_flex().w_full().min_w_0().gap(px(2.));
            let mut row_index = 0usize;
            for config in app.prefs.models.iter() {
                let config_name = {
                    let name = config.name.trim();
                    if name.is_empty() {
                        crate::ui::i18n::tr("未命名配置", "Unnamed config").to_string()
                    } else {
                        name.to_string()
                    }
                };
                list = list.child(
                    ui::h_flex()
                        .w_full()
                        .min_w_0()
                        .items_center()
                        .gap(px(6.))
                        .px(px(8.))
                        .pt(px(4.))
                        .pb(px(2.))
                        .child(ui::tb(config_name.clone(), 10.5, theme::INK_3, ui::ui_medium()))
                        .child(ui::t(
                            crate::trf!(
                                "上下文 {} · 思考 {}",
                                "context {} · reasoning {}",
                                chat::format_token_count(config.context_size.max(1)),
                                config.reasoning_effort.label()
                            ),
                            10.,
                            theme::INK_4,
                        )),
                );
                let names = config.selectable_models();
                if names.is_empty() {
                    list = list.child(
                        div().px(px(8.)).py(px(5.)).child(ui::t(
                            crate::ui::i18n::tr(
                                "这个配置还没填模型名",
                                "No model name in this config yet",
                            ),
                            10.5,
                            theme::INK_3,
                        )),
                    );
                    continue;
                }
                for name in names {
                    let index = row_index;
                    row_index += 1;
                    let on = config.id == selected_id && name == selected_model_name;
                    let config_id = config.id.clone();
                    let model_name = name.clone();
                    let conversation_id = conversation_id.clone();
                    // 行尾的健康点看这个模型自己的「今天」，明细（今天 / 本周 / 本月）
                    // 在悬浮在模型名上的「模型详情」卡里；两个都只按当前帧的快照渲染，
                    // 卡片打开期间不再去上一次锁。
                    let periods = crate::model::health::snapshot(&config.id, &name);
                    let badge = model_health_badge(&periods.today);
                    let tip_config = config_name.clone();
                    let tip_model = name.clone();
                    let tip_effort = config.reasoning_effort.label().to_string();
                    let tip_context = config.context_size;
                    let tooltip = move |window: &mut Window, cx: &mut gpui_kit::App| {
                        let config_name = tip_config.clone();
                        let model_name = tip_model.clone();
                        let effort = tip_effort.clone();
                        gpui_kit::component::tooltip::Tooltip::element(move |_, _| {
                            model_detail_card(
                                config_name.clone(),
                                model_name.clone(),
                                tip_context,
                                effort.clone(),
                                periods,
                                on,
                            )
                        })
                        .p(px(8.))
                        .w(px(256.))
                        .build(window, cx)
                    };
                    list = list.child(
                        ui::h_flex()
                            .id(("tray-model", index))
                            .w_full()
                            .px(px(8.))
                            .py(px(5.))
                            .gap(px(8.))
                            .items_center()
                            .rounded(px(8.))
                            .cursor_pointer()
                            .when(on, |s| s.bg(c(theme::BRAND_50)))
                            .when(!on, |s| s.hover(|h| h.bg(c(theme::SURFACE))))
                            .child(
                                div()
                                    .size(px(20.))
                                    .rounded(px(6.))
                                    .bg(c(if on { theme::BRAND } else { theme::LINE_SOFT }))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .flex_shrink_0()
                                    .child(ui::icon(
                                        IconName::Cpu,
                                        11.,
                                        if on { theme::SURFACE } else { theme::INK_3 },
                                    )),
                            )
                            .child(
                                div()
                                    .id(("tray-model-name", index))
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .tooltip(tooltip)
                                    .child(ui::tb(
                                        name,
                                        if compact { 11. } else { 11.5 },
                                        if on { theme::BRAND_600 } else { theme::INK },
                                        ui::ui_medium(),
                                    )),
                            )
                            .child(badge)
                            .when(on, |s| {
                                s.child(ui::icon(IconName::Check, 13., theme::BRAND_600))
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_conversation_model(
                                    &conversation_id,
                                    &config_id,
                                    &model_name,
                                    cx,
                                );
                            })),
                    );
                }
            }
            card = card.child(
                div()
                    .id("tray-model-scroll")
                    .w_full()
                    .min_w_0()
                    .max_h(px(220.))
                    .overflow_y_scroll()
                    .child(list),
            );
            // 上下文大小与思考强度：都写在当前选中的那份模型配置上，写回 prefs.json。
            let current_size = selected.as_ref().map(|model| model.context_size).unwrap_or(0);
            let current_effort = selected.as_ref().map(|model| model.reasoning_effort);
            let conversation_id = conversation_id.clone();
            card = card.child(div().w_full().h(px(1.)).my(px(4.)).bg(c(theme::LINE_SOFT)));
            card = card.child(
                div().px(px(6.)).pb(px(4.)).child(ui::eyebrow(
                    crate::trf!(
                        "上下文大小 · {}",
                        "Context size · {}",
                        selected_label
                    ),
                    theme::INK_4,
                )),
            );
            let mut size_row = h_flex().w_full().gap(px(6.)).flex_wrap().px(px(6.)).pb(px(4.));
            for (index, size) in prefs::CONTEXT_PRESETS.into_iter().enumerate() {
                let on = size == current_size;
                let conversation_id = conversation_id.clone();
                size_row = size_row.child(
                    ui::h_flex()
                        .id(("tray-model-context", index))
                        .h(px(24.))
                        .px(px(9.))
                        .items_center()
                        .rounded(px(7.))
                        .border_1()
                        .border_color(c(if on { theme::BRAND_600 } else { theme::LINE }))
                        .bg(c(if on { theme::BRAND_50 } else { theme::SURFACE }))
                        .cursor_pointer()
                        .hover(|s| s.border_color(c(theme::BRAND_600)))
                        .child(ui::tb(
                            chat::format_token_count(size),
                            10.5,
                            if on { theme::BRAND_600 } else { theme::INK_2 },
                            if on { ui::ui_semibold() } else { ui::ui_medium() },
                        ))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_chat_model_context_size(&conversation_id, size, cx);
                        })),
                );
            }
            card = card.child(size_row);
            card = card.child(
                div().px(px(6.)).pb(px(4.)).child(ui::eyebrow(
                    crate::trf!("思考强度 · {}", "Reasoning effort · {}", selected_label),
                    theme::INK_4,
                )),
            );
            let mut effort_row = h_flex().w_full().gap(px(6.)).flex_wrap().px(px(6.)).pb(px(4.));
            for (index, effort) in ReasoningEffort::ALL.into_iter().enumerate() {
                let on = Some(effort) == current_effort;
                let conversation_id = conversation_id.clone();
                effort_row = effort_row.child(
                    ui::h_flex()
                        .id(("tray-model-effort", index))
                        .h(px(24.))
                        .px(px(9.))
                        .items_center()
                        .rounded(px(7.))
                        .border_1()
                        .border_color(c(if on { theme::BRAND_600 } else { theme::LINE }))
                        .bg(c(if on { theme::BRAND_50 } else { theme::SURFACE }))
                        .cursor_pointer()
                        .hover(|s| s.border_color(c(theme::BRAND_600)))
                        .child(ui::tb(
                            effort.label(),
                            10.5,
                            if on { theme::BRAND_600 } else { theme::INK_2 },
                            if on { ui::ui_semibold() } else { ui::ui_medium() },
                        ))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_chat_model_reasoning_effort(&conversation_id, effort, cx);
                        })),
                );
            }
            card = card.child(effort_row);
            let responding = app.chat_responding.contains(&conversation_id);
            card = card.child(ui::t(
                if responding {
                    crate::ui::i18n::tr(
                        "正在回复：切换的模型与参数在发送下一条消息时生效；设置已保存到本机，重启后仍在。",
                        "Replying: the model and settings you switch to apply to the next message; they are saved on this machine and survive a restart.",
                    )
                } else {
                    crate::ui::i18n::tr(
                        "按对话保存，切换后发送下一条消息生效；上下文与思考强度已保存到本机，重启后仍在。",
                        "Saved per chat and applied on the next message; context size and reasoning effort are saved on this machine and survive a restart.",
                    )
                },
                if compact { 10. } else { 10.5 },
                theme::INK_4,
            ));
        }
        ChatTray::Items => {
            // 勾选这个项目的需求 / 待办：勾上的随下一条消息带给模型（发送时快照进
            // 消息，随后清空）。列表里列还没做完的条目 + 本轮刚切成「已实现」的那几条
            // （置底显示，重新展开不再列出）；每行带描述预览，行尾悬停出编辑 / 删除，
            // 状态胶囊点一下切下一个状态，删除先在行内确认。
            let project = app
                .active_chat_items_project()
                .and_then(|(_, key)| app.chat.project(&key).cloned());
            let picked: Vec<String> = app
                .active_conversation()
                .map(|conv| conv.picked_items.clone())
                .unwrap_or_default();
            let action = app.item_tray_action.clone();
            let tray_priority = app.item_tray_priority;
            let show_done = app.item_tray_show_done.clone();
            let title_input = app.item_tray_title_input.clone();
            let detail_input = app.item_tray_detail_input.clone();
            card = card.child(
                div()
                    .px(px(6.))
                    .pt(px(2.))
                    .pb(px(4.))
                    .child(ui::eyebrow(
                        crate::ui::i18n::tr("需求与待办（勾选后随消息带给模型）", "Requirements & to-dos (picked ones travel with the message)"),
                        theme::INK_4,
                    )),
            );
            let Some(project) = project else {
                card = card.child(div().px(px(7.)).py(px(6.)).child(ui::t(
                    crate::ui::i18n::tr(
                        "这条对话还没有归属的项目，没有可勾选的需求与待办。",
                        "This chat has no project yet, so there is nothing to pick.",
                    ),
                    if compact { 10. } else { 10.5 },
                    theme::INK_3,
                )));
                return Some(card.into_any_element());
            };
            let mut requirements: Vec<chat::ProjectRequirement> = project
                .requirements
                .iter()
                .filter(|req| {
                    req.status != chat::RequirementStatus::Done
                        || show_done.iter().any(|kept| kept == &req.id)
                })
                .take(20)
                .cloned()
                .collect();
            // 已实现的沉底：本轮刚切过去的那几条仍留在列表里，但排到最后。
            requirements.sort_by_key(|req| req.status == chat::RequirementStatus::Done);
            let todos: Vec<chat::ProjectTodo> = project
                .todos
                .iter()
                .filter(|todo| !todo.done)
                .take(20)
                .cloned()
                .collect();
            if requirements.is_empty() && todos.is_empty() {
                card = card.child(div().px(px(7.)).py(px(6.)).child(ui::t(
                    crate::ui::i18n::tr(
                        "这个项目还没有未完成的需求与待办：在「项目详情 → 需求与待办」里新建，或让 AI 记下来。",
                        "No open requirements or to-dos in this project yet: add them under Project → Requirements & to-dos, or ask the AI to note them.",
                    ),
                    if compact { 10. } else { 10.5 },
                    theme::INK_3,
                )));
                return Some(card.into_any_element());
            }
            let title_size = if compact { 10.5 } else { 11.5 };
            let small_size = if compact { 10. } else { 10.5 };
            let now = chat::now_ms();
            let check_box = |checked: bool| {
                div()
                    .size(px(15.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(c(if checked { theme::BRAND_600 } else { theme::LINE }))
                    .when(checked, |d| d.bg(c(theme::BRAND_600)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .mt(px(2.))
                    .when(checked, |d| d.child(ui::icon(IconName::Check, 10., theme::SURFACE)))
            };
            let icon_chip = |icon: IconName, checked: bool| {
                div()
                    .size(px(20.))
                    .rounded(px(5.))
                    .border_1()
                    .border_color(c(if checked { theme::BRAND_50 } else { theme::LINE_SOFT }))
                    .bg(c(theme::SURFACE))
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .child(ui::icon(
                        icon,
                        11.,
                        if checked { theme::BRAND_600 } else { theme::INK_3 },
                    ))
            };
            if !requirements.is_empty() {
                card = card.child(
                    ui::h_flex()
                        .w_full()
                        .gap(px(6.))
                        .items_center()
                        .px(px(6.))
                        .pt(px(5.))
                        .pb(px(3.))
                        .child(ui::eyebrow(
                            crate::ui::i18n::tr("需求", "Requirements"),
                            theme::INK_4,
                        ))
                        .child(ui::pill(
                            format!("{}", requirements.len()),
                            theme::SURFACE,
                            theme::INK_4,
                        )),
                );
            }
            for (index, req) in requirements.iter().enumerate() {
                let id = req.id.clone();
                let path = project.path.clone();
                let key = chat::picked_item_key(chat::PickedItemKind::Requirement, &id);
                let checked = picked.iter().any(|existing| existing == &key);
                let done = req.status == chat::RequirementStatus::Done;
                // 正在编辑这一条：整行换成编辑表单（回车保存 / Esc 取消）。
                let editing = matches!(
                    &action,
                    Some(ItemTrayAction::Edit { kind: chat::ItemKind::Requirement, id: editing })
                        if editing == &id
                );
                if editing {
                    card = card.child(item_editor_row(
                        chat::ItemKind::Requirement,
                        &title_input,
                        &detail_input,
                        tray_priority,
                        compact,
                        cx,
                    ));
                    continue;
                }
                // 正在确认删除这一条：整行换成红框确认条。
                let confirming = matches!(
                    &action,
                    Some(ItemTrayAction::ConfirmDelete { kind: chat::ItemKind::Requirement, id: confirming })
                        if confirming == &id
                );
                if confirming {
                    card = card.child(item_delete_confirm_row(
                        IconName::ClipboardList,
                        req.title.clone(),
                        chat::item_detail_preview(&req.detail, 120),
                        crate::ui::i18n::tr(
                            "确认删除这条需求？删掉后不可恢复，它下面的待办会保留但不再关联需求。",
                            "Delete this requirement? This cannot be undone; its to-dos stay but lose the link.",
                        ),
                        compact,
                        cx,
                    ));
                    continue;
                }
                let group = SharedString::from(format!("item-tray-req-{index}"));
                let (status_bg, status_fg) = match req.status {
                    chat::RequirementStatus::Open => (theme::AMBER_50, theme::AMBER_INK),
                    chat::RequirementStatus::InProgress => (theme::BRAND_50, theme::BRAND_600),
                    chat::RequirementStatus::Done => (theme::GREEN_50, theme::GREEN_INK),
                };
                let title_color = if done {
                    theme::INK_3
                } else if checked {
                    theme::BRAND_600
                } else {
                    theme::INK
                };
                let status_path = path.clone();
                let status_id = id.clone();
                let next_label = req.status.next().label();
                // 边框平时与底色同色（看不出来），悬停才描品牌色 —— 一直留着
                // 1px 边框，悬停时不会把这一行挤动。
                let status_pill = div()
                    .id(("tray-item-req-status", index))
                    .h(px(18.))
                    .px(px(7.))
                    .rounded(px(999.))
                    .bg(c(status_bg))
                    .border_1()
                    .border_color(c(status_bg))
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .flex_shrink_0()
                    .cursor_pointer()
                    .hover(|s| s.border_color(c(theme::BRAND_600)))
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(SharedString::from(crate::trf!(
                            "点击切到「{next}」",
                            "Click to switch to \"{next}\"",
                            next = next_label
                        )))
                        .build(window, cx)
                    })
                    .child(ui::t(req.status.label(), 10., status_fg))
                    .child(ui::icon(IconName::ChevronRight, 8., status_fg))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.cycle_tray_requirement_status(&status_path, &status_id, cx);
                    }));
                let creator = chat::Project::item_creator_label(&req.created_by)
                    .unwrap_or_else(|| crate::ui::i18n::tr("我", "Me").to_string());
                let meta = crate::trf!(
                    "优先级 {priority} · {creator} · {time}",
                    "Priority {priority} · {creator} · {time}",
                    priority = req.priority.label(),
                    creator = creator,
                    time = chat::format_relative(req.created_at, now)
                );
                let pick_key = key.clone();
                card = card.child(
                    ui::h_flex()
                        .id(("tray-item-req", index))
                        .group(group.clone())
                        .w_full()
                        .px(px(7.))
                        .py(px(6.))
                        .gap(px(8.))
                        .items_start()
                        .rounded(px(7.))
                        .cursor_pointer()
                        .when(checked, |s| s.bg(c(theme::BRAND_50)))
                        .when(!checked, |s| s.hover(|h| h.bg(c(theme::SURFACE))))
                        .child(check_box(checked))
                        .child(icon_chip(IconName::ClipboardList, checked))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.))
                                .child(ui::t(req.title.clone(), title_size, title_color))
                                .when_some(chat::item_detail_preview(&req.detail, 120), |s, preview| {
                                    s.child(
                                        ui::t(
                                            preview,
                                            small_size,
                                            if done { theme::INK_4 } else { theme::INK_3 },
                                        )
                                        .w_full()
                                        .min_w_0()
                                        .line_clamp(2),
                                    )
                                })
                                .child(
                                    ui::h_flex()
                                        .w_full()
                                        .gap(px(6.))
                                        .items_center()
                                        .flex_wrap()
                                        .child(status_pill)
                                        .child(ui::t(meta, 10., theme::INK_4)),
                                ),
                        )
                        .child(item_row_actions(
                            group.clone(),
                            chat::ItemKind::Requirement,
                            index,
                            id.clone(),
                            cx,
                        ))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle_picked_item(&pick_key, cx);
                        })),
                );
            }

            if !todos.is_empty() {
                card = card.child(
                    ui::h_flex()
                        .w_full()
                        .gap(px(6.))
                        .items_center()
                        .px(px(6.))
                        .pt(px(5.))
                        .pb(px(3.))
                        .child(ui::eyebrow(
                            crate::ui::i18n::tr("待办", "To-dos"),
                            theme::INK_4,
                        ))
                        .child(ui::pill(
                            format!("{}", todos.len()),
                            theme::SURFACE,
                            theme::INK_4,
                        )),
                );
            }
            for (index, todo) in todos.iter().enumerate() {
                let id = todo.id.clone();
                let key = chat::picked_item_key(chat::PickedItemKind::Todo, &id);
                let checked = picked.iter().any(|existing| existing == &key);
                let editing = matches!(
                    &action,
                    Some(ItemTrayAction::Edit { kind: chat::ItemKind::Todo, id: editing })
                        if editing == &id
                );
                if editing {
                    card = card.child(item_editor_row(
                        chat::ItemKind::Todo,
                        &title_input,
                        &detail_input,
                        tray_priority,
                        compact,
                        cx,
                    ));
                    continue;
                }
                let confirming = matches!(
                    &action,
                    Some(ItemTrayAction::ConfirmDelete { kind: chat::ItemKind::Todo, id: confirming })
                        if confirming == &id
                );
                if confirming {
                    card = card.child(item_delete_confirm_row(
                        IconName::ListTodo,
                        todo.text.clone(),
                        None,
                        crate::ui::i18n::tr(
                            "确认删除这条待办？删掉后不可恢复。",
                            "Delete this to-do? This cannot be undone.",
                        ),
                        compact,
                        cx,
                    ));
                    continue;
                }
                let group = SharedString::from(format!("item-tray-todo-{index}"));
                let sub = todo
                    .requirement_id
                    .as_deref()
                    .and_then(|req_id| project.requirement(req_id))
                    .map(|req| {
                        crate::trf!("关联需求：{title}", "Under: {title}", title = req.title.clone())
                    })
                    .unwrap_or_default();
                let pick_key = key.clone();
                card = card.child(
                    ui::h_flex()
                        .id(("tray-item-todo", index))
                        .group(group.clone())
                        .w_full()
                        .px(px(7.))
                        .py(px(6.))
                        .gap(px(8.))
                        .items_start()
                        .rounded(px(7.))
                        .cursor_pointer()
                        .when(checked, |s| s.bg(c(theme::BRAND_50)))
                        .when(!checked, |s| s.hover(|h| h.bg(c(theme::SURFACE))))
                        .child(check_box(checked))
                        .child(icon_chip(IconName::ListTodo, checked))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.))
                                .child(ui::t(
                                    todo.text.clone(),
                                    title_size,
                                    if checked { theme::BRAND_600 } else { theme::INK },
                                ))
                                .when(!sub.is_empty(), |s| {
                                    s.child(ui::t(sub, small_size, theme::INK_3))
                                }),
                        )
                        .child(item_row_actions(
                            group.clone(),
                            chat::ItemKind::Todo,
                            index,
                            id.clone(),
                            cx,
                        ))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle_picked_item(&pick_key, cx);
                        })),
                );
            }

            let full = picked.len() >= crate::app::MAX_PICKED_ITEMS;
            card = card.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .px(px(7.))
                    .pt(px(5.))
                    .child(
                        ui::t(
                            if full {
                                crate::trf!(
                                    "已勾 {n} 项（上限 {max}）· 发送时随这条消息带给模型",
                                    "{n} picked (max {max}) · travels with the next message",
                                    n = picked.len(),
                                    max = crate::app::MAX_PICKED_ITEMS
                                )
                            } else {
                                crate::trf!(
                                    "已勾 {n} 项 · 发送时随这条消息带给模型",
                                    "{n} picked · travels with the next message",
                                    n = picked.len()
                                )
                            },
                            10.,
                            theme::INK_4,
                        )
                        .flex_1()
                        .min_w_0(),
                    )
                    .child(ui::t(
                        crate::ui::i18n::tr(
                            "点状态胶囊切换 · 悬停行可编辑 / 删除",
                            "Click a status pill to switch · hover a row to edit / delete",
                        ),
                        10.,
                        theme::INK_4,
                    )),
            );
        }
        ChatTray::Team => {
            let conversation_id = app.chat.active_conversation.clone().unwrap_or_default();
            // 员工单聊 / 员工群聊：面板换成这条对话的成员（拉人 / 移出 / 建群）。
            let kind = app
                .chat
                .conversation(&conversation_id)
                .map(|conv| conv.kind.clone())
                .unwrap_or(chat::TeamChatKind::Agent);
            if !kind.is_agent() {
                card = team_chat_tray(app, &conversation_id, &kind, card, compact, cx);
                return Some(card.into_any_element());
            }
            let forced = app.prefs.mode.forces_team_collab();
            card = card.child(
                div().px(px(6.)).pt(px(2.)).pb(px(4.)).child(ui::eyebrow(
                    if forced {
                        crate::ui::i18n::tr(
                            "协作成员（团队模式：全员参与）",
                            "Collaborators (team mode: everyone)",
                        )
                        .to_string()
                    } else {
                        crate::trf!(
                            "协作成员（最多 {} 人：省 token、少撞限流）",
                            "Collaborators (up to {}: saves tokens, avoids rate limits)",
                            crate::chat::MAX_CHAT_TEAM_MEMBERS
                        )
                    },
                    theme::INK_4,
                )),
            );
            let members = app.project_team_members(&conversation_id);
            if members.is_empty() {
                card = card.child(div().px(px(7.)).py(px(6.)).child(ui::t(
                    crate::ui::i18n::tr(
                        "这个项目还没有启用 AI 团队成员：请到「项目 → AI 团队」勾选。",
                        "This project has no AI team member enabled: turn some on under Project → AI team.",
                    ),
                    if compact { 10. } else { 10.5 },
                    theme::INK_3,
                )));
            }
            let picked: Vec<String> = app
                .team_picked(&conversation_id)
                .into_iter()
                .map(|member| member.id)
                .collect();
            for (index, member) in members.iter().enumerate() {
                let selected = forced || picked.iter().any(|id| id == &member.id);
                // At the cap the remaining members stay visible but muted, so
                // it is clear why a click does nothing until one is unpicked.
                let full = !forced && !selected && picked.len() >= crate::chat::MAX_CHAT_TEAM_MEMBERS;
                let member_id = member.id.to_string();
                let conversation_id = conversation_id.clone();
                let row = ui::h_flex()
                    .id(("tray-team", index))
                    .w_full()
                    .px(px(7.))
                    .py(px(6.))
                    .gap(px(8.))
                    .items_start()
                    .rounded(px(7.))
                    .cursor_pointer()
                    .when(selected, |s| s.bg(c(theme::VIOLET_50)))
                    .when(!selected, |s| s.hover(|h| h.bg(c(theme::SURFACE))))
                    .child(
                        div()
                            .size(px(22.))
                            .rounded(px(6.))
                            .bg(c(member.hue))
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .child(ui::icon(IconName::Users, 12., theme::SURFACE)),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(ui::tb(
                                member.name(),
                                11.5,
                                if selected {
                                    theme::VIOLET
                                } else if full {
                                    theme::INK_4
                                } else {
                                    theme::INK
                                },
                                ui::ui_medium(),
                            ))
                            .child(ui::t(
                                member.desc(),
                                if compact { 10. } else { 10.5 },
                                theme::INK_3,
                            )),
                    )
                    .when(selected, |s| s.child(ui::icon(IconName::Check, 13., theme::VIOLET)))
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        this.toggle_team_member(&conversation_id, &member_id, cx);
                    }));
                card = card.child(row);
            }
        }
    }

    // 大模型选择：给一个窄下拉（贴右，对齐上面那一行的模型 chip），不再占满整行宽度。
    if matches!(tray, ChatTray::Model) {
        let width = if compact { 280. } else { 320. };
        return Some(
            h_flex()
                .w_full()
                .justify_end()
                .child(
                    div()
                        .id("chat-model-tray")
                        .w(px(width))
                        .max_h(px(340.))
                        .overflow_y_scroll()
                        .child(card),
                )
                .into_any_element(),
        );
    }

    Some(card.into_any_element())
}

/// 能力的图标与强调色。
fn capability_style(capability: chat::Capability) -> (IconName, u32) {
    match capability {
        chat::Capability::Design => (IconName::Palette, theme::VIOLET),
        chat::Capability::Code => (IconName::Code, theme::BRAND),
        chat::Capability::Plain => (IconName::MessageSquare, theme::GREEN),
    }
}

/// 新对话空态的三张能力卡：点一张就进入对应的对话工作面，并自动捆绑合适的技能
/// （技能随后可在输入框上方的「技能」下拉里增减；连接器是外部服务，在输入框下方单独开关）。
fn capability_cards(
    current: chat::Capability,
    compact: bool,
    no_workspace: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    let mut row = h_flex().w_full().gap(px(10.)).items_stretch().flex_wrap();
    for (index, capability) in chat::Capability::ALL.into_iter().enumerate() {
        let (icon, hue) = capability_style(capability);
        let active = capability == current;
        // 没有工作区的对话：代码编辑要读写工作区文件，没有工作目录就用不了。
        let locked = no_workspace && matches!(capability, chat::Capability::Code);
        let mut card = v_flex()
            .id(("capability-card", index))
            .flex_1()
            .min_w(px(if compact { 150. } else { 190. }))
            .p(px(12.))
            .gap(px(7.))
            .rounded(px(12.))
            .bg(c(theme::SURFACE))
            .border_1()
            .border_color(c(if active {
                hue
            } else if locked {
                theme::LINE_SOFT
            } else {
                theme::LINE
            }));
        if !locked {
            card = card.cursor_pointer().hover(|s| s.border_color(c(hue)));
        }
        card = card
            .child(
                h_flex()
                    .gap(px(8.))
                    .items_center()
                    .child(
                        div()
                            .size(px(28.))
                            .rounded(px(8.))
                            .bg(c(if active { hue } else { theme::SURFACE_SOFT }))
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .child(ui::icon(
                                icon,
                                15.,
                                if active { theme::SURFACE } else { theme::INK_2 },
                            )),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(ui::tb(
                                capability.label(),
                                12.5,
                                if locked { theme::INK_3 } else { theme::INK },
                                ui::ui_semibold(),
                            ))
                            .child(ui::t(capability.desc(), 10.5, theme::INK_3)),
                    )
                    .when(active, |s| {
                        s.child(ui::icon(IconName::Check, 13., hue))
                    }),
            )
            .child(ui::hline(theme::LINE_SOFT))
            .children(capability.bullets().into_iter().map(|bullet| {
                h_flex()
                    .gap(px(5.))
                    .items_center()
                    .child(ui::icon(
                        IconName::Check,
                        10.,
                        if locked { theme::INK_4 } else { theme::GREEN_INK },
                    ))
                    .child(ui::t(
                        bullet,
                        10.5,
                        if locked { theme::INK_4 } else { theme::INK_2 },
                    ))
            }));
        if locked {
            card = card.child(ui::pill(
                crate::ui::i18n::tr("先选工作区", "Pick a workspace first"),
                theme::AMBER_50,
                theme::AMBER_INK,
            ));
        } else {
            // 点一张卡就切到这条对话的能力（并进入对应工作面）。卡片以前只画了
            // 边框和勾，没挂点击，点了没反应。
            card = card.on_click(cx.listener(move |this, _, window, cx| {
                this.set_capability(capability, window, cx);
            }));
        }
        row = row.child(card);
    }
    v_flex()
        .w_full()
        .gap(px(6.))
        .child(
            h_flex()
                .gap(px(6.))
                .items_center()
                .child(ui::icon(IconName::Sparkles, 13., theme::BRAND))
                .child(ui::tb(
                    crate::ui::i18n::tr(
                        "这条对话要做什么？选一个能力开始",
                        "What is this chat for? Pick a capability to start",
                    ),
                    12.5,
                    theme::INK,
                    ui::ui_semibold(),
                )),
        )
        .child(row)
        .child(ui::t(
            crate::ui::i18n::tr(
                "选完会进入对应的工作面，并自动捆绑合适的技能；技能可在输入框上方的「技能」下拉里增减。",
                "Picking one enters its working surface and bundles the right skills; skills can be adjusted in the Skills dropdown above the composer.",
            ),
            10.5,
            theme::INK_4,
        ))
        .into_any_element()
}

/// 候选弹层容器：贴着输入框上方，`@` 文件与 `/` 技能共用同一套容器规格。
fn picker_card(compact: bool) -> Div {
    v_flex()
        .w_full()
        .mb(px(6.))
        .p(px(if compact { 5. } else { 6. }))
        .rounded(px(10.))
        .border_1()
        .border_color(c(theme::LINE))
        .bg(c(theme::SURFACE))
        .gap(px(1.))
}

/// 候选弹层：`@` 文件钻取与 `/` 技能引用共用一个弹层，只是数据源不同。
/// 用户消息气泡里引用的技能芯片（`/代码规则`）：找不到的技能标灰并加删除线。
fn user_skill_chips(
    ids: &[String],
    project_key: Option<&str>,
    compact: bool,
) -> AnyElement {
    let mut row = h_flex().gap(px(4.)).flex_wrap().justify_end();
    for id in ids {
        let (label, missing) = match crate::skill::lookup_in(project_key, id) {
            Some(skill) => (skill.name().to_string(), false),
            None => (id.clone(), true),
        };
        row = row.child(
            div()
                .h(px(18.))
                .px(px(6.))
                .rounded(px(5.))
                .border_1()
                .border_color(c(if missing { theme::LINE } else { theme::BRAND }))
                .bg(c(if missing {
                    theme::SURFACE_SOFT
                } else {
                    theme::BRAND_50
                }))
                .flex()
                .items_center()
                .child(ui::t(
                    label,
                    if compact { 10. } else { 10.5 },
                    if missing {
                        theme::INK_4
                    } else {
                        theme::BRAND_600
                    },
                )),
        );
    }
    row.into_any_element()
}

fn render_picker(app: &App, compact: bool, cx: &mut Context<App>) -> Option<AnyElement> {
    let picker = app.chat_picker.as_ref()?;
    match picker.kind {
        PickerKind::File => Some(render_file_picker(picker, compact, cx)),
        PickerKind::Skill => Some(render_skill_picker(picker, compact, cx)),
    }
}

/// `@` 文件候选：面包屑 + 当前这一层的条目（或全库搜索结果）。
fn render_file_picker(
    picker: &ChatPicker,
    compact: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    let searching = !picker.query.is_empty();
    let query = picker.query.clone();
    // 高亮下标是「员工 → 文件」连成一份数的，文件那一段要加上员工数。
    let offset = picker.members.len();
    let mut card = picker_card(compact);
    if !picker.members.is_empty() {
        card = card.child(
            div().px(px(6.)).pt(px(2.)).pb(px(4.)).child(ui::eyebrow(
                if searching {
                    crate::trf!("员工 · {query}", "Teammates · {query}")
                } else {
                    crate::ui::i18n::tr("员工", "Teammates").to_string()
                },
                theme::INK_4,
            )),
        );
        for (index, member) in picker.members.iter().enumerate() {
            let active = index == picker.index;
            card = card.child(
                h_flex()
                    .id(("picker-member", index))
                    .w_full()
                    .px(px(7.))
                    .py(px(4.))
                    .gap(px(7.))
                    .items_center()
                    .rounded(px(7.))
                    .cursor_pointer()
                    .when(active, |s| s.bg(c(theme::BRAND_50)))
                    .when(!active, |s| s.hover(|h| h.bg(c(theme::SURFACE_SOFT))))
                    .child(ui::avatar(member.initial(), 18., member.hue, theme::SURFACE))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(ui::tb(
                                member.name.clone(),
                                if compact { 11. } else { 11.5 },
                                if active { theme::BRAND_600 } else { theme::INK },
                                ui::ui_semibold(),
                            ))
                            .when(!member.role.trim().is_empty(), |s| {
                                s.child(div().w_full().overflow_hidden().child(ui::t(
                                    member.role.clone(),
                                    10.,
                                    theme::INK_3,
                                )))
                            }),
                    )
                    .when(active, |s| {
                        s.child(ui::t(
                            crate::ui::i18n::tr("Enter 点名", "Enter to mention"),
                            10.,
                            theme::INK_4,
                        ))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.highlight_picker(index, cx);
                        this.accept_picker(window, cx);
                    })),
            );
        }
        if !picker.entries.is_empty() {
            card = card.child(ui::hline(theme::LINE_SOFT));
        }
    }
    let mut header = h_flex()
        .w_full()
        .px(px(6.))
        .pt(px(2.))
        .pb(px(4.))
        .gap(px(3.))
        .items_center();
    if searching {
        header = header.child(ui::eyebrow(
            if offset > 0 {
                crate::trf!("文件 · {query}", "Files · {query}")
            } else {
                crate::trf!("@ 搜索结果 · {query}", "@ search results · {query}")
            },
            theme::INK_4,
        ));
    } else {
        // 上面已经有「员工」一节时，文件这一节也标出来，两节不混在一起。
        if offset > 0 {
            header = header.child(ui::eyebrow(
                crate::ui::i18n::tr("文件", "Files"),
                theme::INK_4,
            ));
            header = header.child(ui::t("/", 10.5, theme::INK_4));
        }
        // 面包屑：工作区 / src / app，每一段可点，点了直接跳回那一层。
        let crumbs = {
            let mut out: Vec<String> = vec![crate::ui::i18n::tr("工作区", "Workspace").to_string()];
            out.extend(picker.cwd.iter().cloned());
            out
        };
        let last = crumbs.len().saturating_sub(1);
        for (depth, label) in crumbs.iter().enumerate() {
            let current = depth == last;
            if depth > 0 {
                header = header.child(ui::t("/", 10.5, theme::INK_4));
            }
            header = header.child(
                div()
                    .id(("picker-crumb", depth))
                    .px(px(2.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
                    .child(ui::eyebrow(
                        label.clone(),
                        if current { theme::INK_2 } else { theme::INK_4 },
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.picker_goto(depth, cx);
                    })),
            );
        }
    }
    card = card.child(header);
    if picker.entries.is_empty() {
        return card
            .child(div().px(px(7.)).py(px(6.)).child(ui::t(
                crate::ui::i18n::tr("这个目录下没有文件", "Nothing in this folder"),
                10.5,
                theme::INK_3,
            )))
            .into_any_element();
    }
    for (index, path) in picker.entries.iter().enumerate() {
        // 高亮下标是「员工 → 文件」连成一份数的，这一行要加上员工那一段。
        let row = offset + index;
        let active = row == picker.index;
        let is_dir = path.ends_with('/');
        // 浏览模式只显示名字（就在这一层），搜索模式显示整条相对路径。
        let label = if searching {
            path.clone()
        } else {
            path.trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or(path)
                .to_string()
        };
        let hint = if is_dir {
            if searching {
                crate::ui::i18n::tr("Enter 插入路径", "Enter to insert path")
            } else {
                crate::ui::i18n::tr("Enter 进入", "Enter to open")
            }
        } else {
            crate::ui::i18n::tr("Enter 插入", "Enter to insert")
        };
        card = card.child(
            h_flex()
                .id(("picker-entry", index))
                .w_full()
                .px(px(7.))
                .py(px(5.))
                .gap(px(7.))
                .items_center()
                .rounded(px(7.))
                .cursor_pointer()
                .when(active, |s| s.bg(c(theme::BRAND_50)))
                .when(!active, |s| s.hover(|h| h.bg(c(theme::SURFACE_SOFT))))
                .child(ui::icon(
                    if is_dir {
                        IconName::Folder
                    } else {
                        IconName::File
                    },
                    12.,
                    if is_dir { theme::AMBER_INK } else { theme::INK_3 },
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_size(px(if compact { 11. } else { 11.5 }))
                        .text_color(c(if active {
                            theme::BRAND_600
                        } else {
                            theme::INK_2
                        }))
                        .child(label),
                )
                .when(active, |s| s.child(ui::t(hint, 10., theme::INK_4)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.highlight_picker(row, cx);
                    this.accept_picker(window, cx);
                })),
        );
    }
    card.into_any_element()
}

/// `/` 技能候选：本项目分配 → 内置规则 → 本机技能，按来源分组并标出来源徽标。
fn render_skill_picker(
    picker: &ChatPicker,
    compact: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    let query = picker.query.clone();
    let mut card = picker_card(compact).child(
        div().px(px(6.)).pt(px(2.)).pb(px(4.)).child(ui::eyebrow(
            if query.trim().is_empty() {
                crate::ui::i18n::tr("/ 引用技能", "/ reference a skill").to_string()
            } else {
                crate::trf!("/ 引用技能 · {query}", "/ reference a skill · {query}")
            },
            theme::INK_4,
        )),
    );
    if picker.skills.is_empty() {
        card = card.child(div().px(px(7.)).py(px(6.)).child(ui::t(
            crate::ui::i18n::tr(
                "还没有技能：把技能包放进 ~/.aiapp/skills/，或在项目里分配技能",
                "No skills yet: drop a skill package into ~/.aiapp/skills/, or assign skills in the project",
            ),
            10.5,
            theme::INK_3,
        )));
    }
    let mut group: Option<chat::SkillSource> = None;
    for (index, skill) in picker.skills.iter().enumerate() {
        if group != Some(skill.source) {
            group = Some(skill.source);
            card = card.child(
                div()
                    .px(px(7.))
                    .pt(px(4.))
                    .pb(px(2.))
                    .child(ui::eyebrow(skill.source_label(), theme::INK_4)),
            );
        }
        let active = index == picker.index;
        let (icon, hue) = match skill.source {
            chat::SkillSource::Builtin => (IconName::Sparkles, theme::BRAND),
            chat::SkillSource::Local => (IconName::Blocks, theme::VIOLET),
            chat::SkillSource::Project => (IconName::Folder, theme::AMBER_INK),
        };
        let name = skill.name.clone();
        let desc = skill.desc.clone();
        let badge = skill.source_label();
        card = card.child(
            h_flex()
                .id(("picker-skill", index))
                .w_full()
                .px(px(7.))
                .py(px(5.))
                .gap(px(7.))
                .items_center()
                .rounded(px(7.))
                .cursor_pointer()
                .when(active, |s| s.bg(c(theme::BRAND_50)))
                .when(!active, |s| s.hover(|h| h.bg(c(theme::SURFACE_SOFT))))
                .child(ui::icon(icon, 12., hue))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(1.))
                        .child(
                            h_flex()
                                .gap(px(6.))
                                .items_center()
                                .child(ui::tb(
                                    name,
                                    if compact { 11. } else { 11.5 },
                                    if active {
                                        theme::BRAND_600
                                    } else {
                                        theme::INK
                                    },
                                    ui::ui_semibold(),
                                ))
                                .child(ui::t(badge, 9.5, theme::INK_4)),
                        )
                        .child(
                            div()
                                .w_full()
                                .overflow_hidden()
                                .child(ui::t(desc, 10.5, theme::INK_3)),
                        ),
                )
                .when(active, |s| {
                    s.child(ui::t(
                        crate::ui::i18n::tr("Enter 引用", "Enter to reference"),
                        10.,
                        theme::INK_4,
                    ))
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.highlight_picker(index, cx);
                    this.accept_picker(window, cx);
                })),
        );
    }
    if !picker.problems.is_empty() {
        card = card.child(ui::hline(theme::LINE_SOFT)).child(
            div().px(px(7.)).pt(px(4.)).child(ui::t(
                crate::trf!(
                    "跳过 {} 个读不出来的技能：{}",
                    "Skipped {} unreadable skill(s): {}",
                    picker.problems.len(),
                    picker.problems.join("、")
                ),
                10.,
                theme::INK_4,
            )),
        );
    }
    card.into_any_element()
}

/// 连接器下拉：折叠态一个按钮（写明当前挂了哪几个），展开后每行一个开关。
fn connector_dropdown(app: &App, compact: bool, cx: &mut Context<App>) -> AnyElement {
    let Some(conv) = app.active_conversation() else {
        return div().into_any_element();
    };
    let active = conv.effective_connectors();
    let open = app.chat_tray == Some(ChatTray::Connector);
    let label = match active.as_slice() {
        [] => crate::ui::i18n::tr("连接器 · 未启用", "Connectors · off").to_string(),
        [only] => crate::trf!("连接器 · {}", "Connectors · {}", only.name()),
        [first, rest @ ..] => {
            let count = rest.len() + 1;
            crate::trf!(
                "连接器 · {} 等 {} 个",
                "Connectors · {} +{}",
                first.name(),
                count
            )
        }
    };
    let fg = if active.is_empty() {
        theme::INK_4
    } else {
        theme::INK_2
    };
    ui::h_flex()
        .id("chat-connector-trigger")
        .h(px(28.))
        .px(px(7.))
        .gap(px(5.))
        .items_center()
        .rounded(px(8.))
        .border_1()
        .border_color(c(if open { theme::BRAND_600 } else { theme::LINE }))
        .bg(c(if open {
            theme::BRAND_50
        } else {
            theme::SURFACE
        }))
        .cursor_pointer()
        .hover(|s| s.border_color(c(theme::BRAND)))
        .child(ui::icon(IconName::Plug, if compact { 12. } else { 13. }, fg))
        .child(ui::t(label, if compact { 10.5 } else { 11. }, fg))
        .child(ui::icon(IconName::ChevronDown, 11., theme::INK_3))
        .on_click(cx.listener(|this, _, _, cx| {
            this.toggle_chat_tray(ChatTray::Connector, cx);
        }))
        .into_any_element()
}

/// 连接器自己的图标（沿用既有图标集，和设置 → 连接器里的一致）。
fn connector_icon(connector: &chat::Connector) -> IconName {
    crate::views::connectors::icon(connector)
}

/// 输入框上方那一排已勾选的需求 / 待办 chip（没勾就返回 `None`）。每枚点 × 取消，
/// 发送后整排清空（快照进那条消息，见 `app/chat.rs` 的 `send_ai_message`）。
fn render_picked_items(app: &App, compact: bool, cx: &mut Context<App>) -> Option<AnyElement> {
    let conv = app.active_conversation()?;
    if conv.picked_items.is_empty() {
        return None;
    }
    // 用项目里的条目把 id 解析成标题 / 状态；已经删掉的条目显示 id 并仍可点掉。
    let project = app
        .active_chat_items_project()
        .and_then(|(_, key)| app.chat.project(&key))
        .cloned();
    let mut row = h_flex()
        .w_full()
        .pb(px(6.))
        .gap(px(6.))
        .items_center()
        .flex_wrap();
    let mut shown = 0usize;
    for (index, key) in conv.picked_items.iter().enumerate() {
        let (kind, title) = match (key.split_once(':'), project.as_ref()) {
            (Some(("req", id)), Some(project)) => (
                crate::chat::PickedItemKind::Requirement,
                project
                    .requirement(id)
                    .map(|req| req.title.clone())
                    .unwrap_or_else(|| id.to_string()),
            ),
            (Some(("todo", id)), Some(project)) => (
                crate::chat::PickedItemKind::Todo,
                project
                    .todo(id)
                    .map(|todo| todo.text.clone())
                    .unwrap_or_else(|| id.to_string()),
            ),
            _ => continue,
        };
        let key_for_click = key.clone();
        let (bg, fg) = match kind {
            crate::chat::PickedItemKind::Requirement => (theme::BRAND_50, theme::BRAND_600),
            crate::chat::PickedItemKind::Todo => (theme::GREEN_50, theme::GREEN_INK),
        };
        shown += 1;
        row = row.child(
            h_flex()
                .id(("picked-item-chip", index))
                .h(px(24.))
                .px(px(6.))
                .gap(px(5.))
                .items_center()
                .rounded(px(7.))
                .bg(c(bg))
                .flex_shrink_0()
                .child(ui::pill(
                    kind.label(),
                    theme::SURFACE,
                    theme::INK_3,
                ))
                .child(ui::t(
                    chat::truncate_chars(&title, 24),
                    if compact { 10. } else { 10.5 },
                    fg,
                ))
                .child(
                    div()
                        .id(("picked-item-chip-remove", index))
                        .size(px(16.))
                        .rounded(px(4.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(c(theme::SURFACE)))
                        .child(ui::icon(IconName::X, 10., fg))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle_picked_item(&key_for_click, cx);
                        })),
                ),
        );
    }
    if shown == 0 {
        return None;
    }
    Some(row.into_any_element())
}

/// 输入框正上方居中的「最新」按钮：点一下把消息列表钉回底部并继续跟随新内容。
/// 只在这条对话已经发过消息（有东西可回）时出现。
fn jump_latest_chip(app: &App, compact: bool, cx: &mut Context<App>) -> Option<AnyElement> {
    let has_user_message = app
        .active_conversation()
        .is_some_and(|conv| conv.messages.iter().any(|m| m.role == Role::User));
    if !has_user_message {
        return None;
    }
    let conv_id = app.chat.active_conversation.clone().unwrap_or_default();
    let scroll_key = format!("{conv_id}:{}", if compact { "compact" } else { "page" });
    let scroll = crate::chat::live::scroll_handle(&scroll_key);
    Some(
        h_flex()
            .w_full()
            .flex_shrink_0()
            .justify_center()
            .child(
                div()
                    .id("chat-jump-latest")
                    .h(px(20.))
                    .px(px(8.))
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
                        crate::ui::i18n::tr("最新", "Latest"),
                        9.5,
                        theme::BRAND_600,
                    ))
                    .on_click(cx.listener(move |_this, _, _, cx| {
                        crate::chat::live::pin_scroll(&scroll_key);
                        scroll.scroll_to_bottom();
                        cx.notify();
                    })),
            )
            .into_any_element(),
    )
}

fn render_composer_row(
    app: &App,
    window: &Window,
    usage: &ContextUsage,
    compact: bool,
    cx: &mut Context<App>,
) -> AnyElement {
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
    // 输入框上边缘的拖动把手：上下拖动改输入框的高度（最小 1 行，最多 30 行），
    // 松手后写回 prefs；内容变多时输入框仍会自动长高。
    let grip = div()
        .id("chat-composer-grip")
        .w_full()
        .py(px(3.))
        .flex()
        .justify_center()
        .cursor(CursorStyle::ResizeUpDown)
        .hover(|s| s.bg(c(theme::BRAND_50)))
        .child(div().w(px(38.)).h(px(4.)).rounded(px(2.)).bg(c(theme::LINE)))
        .on_drag(ComposerGrip, |_, _, _, cx| cx.new(|_| ComposerGripGhost));
    // 输入框里右下角那一组：缓存命中率（挤了先截断）+ 选择元素（调试模式才有）
    // + 模型下拉 + 上下文占比圆圈。
    let select_element = if app.prefs.debug_mode {
        let picking = app.app_element_picking(window, cx);
        Some(crate::views::dev::select_element_button(picking, cx))
    } else {
        None
    };
    let meta_row = h_flex()
        .w_full()
        .gap(px(6.))
        .items_center()
        .justify_end()
        .child(render_context_row(app, usage, compact, select_element, cx));
    v_flex()
        .id("chat-composer-col")
        .w_full()
        .gap(px(4.))
        // 拖动的后续移动：指针拖到输入框外面也照样收到（GPUI 把拖拽的鼠标移动派给
        // 本帧注册过的每个 `on_drag_move` 监听，不看指针位置）。
        .on_drag_move::<ComposerGrip>(cx.listener(
            |this, ev: &DragMoveEvent<ComposerGrip>, _window, cx| {
                this.drag_composer_rows(f32::from(ev.event.position.y), cx);
            },
        ))
        .child(grip)
        .when_some(jump_latest_chip(app, compact, cx), |s, chip| s.child(chip))
        .child(
            v_flex()
                .id("chat-composer-box")
                .w_full()
                .p(px(6.))
                .gap(px(4.))
                .flex_shrink_0()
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
                // 候选弹层开着时挂上 `Picker` 上下文：上下键 / 回车 / 左右键 / Esc /
                // Backspace 由 key binding 先接管（见 `init_picker_key_bindings`），
                // 否则输入框持有焦点会先把这些键吃掉。没开候选时所有键照旧归输入框。
                .when(app.chat_picker.is_some(), |s| s.key_context("Picker"))
                .on_action(cx.listener(|this, _: &crate::app::PickerUp, _, cx| {
                    this.move_picker(-1, cx);
                }))
                .on_action(cx.listener(|this, _: &crate::app::PickerDown, _, cx| {
                    this.move_picker(1, cx);
                }))
                .on_action(cx.listener(|this, _: &crate::app::PickerAccept, window, cx| {
                    this.accept_picker(window, cx);
                }))
                .on_action(cx.listener(|this, _: &crate::app::PickerRight, window, cx| {
                    // `→` 只在浏览模式下的文件夹上进入下一级。
                    if let Some(picker) = this.chat_picker.clone() {
                        let is_dir = picker
                            .highlighted()
                            .is_some_and(|path| path.ends_with('/'));
                        if picker.query.is_empty() && is_dir {
                            if let Some(path) = picker.highlighted().map(str::to_string) {
                                this.enter_picker_dir(&path, cx);
                            }
                        } else {
                            this.accept_picker(window, cx);
                        }
                    }
                }))
                .on_action(cx.listener(|this, _: &crate::app::PickerLeft, _, cx| {
                    this.picker_up_level(cx);
                }))
                .on_action(cx.listener(|this, _: &crate::app::PickerCancel, _, cx| {
                    this.close_picker(cx);
                }))
                .on_action(cx.listener(|this, _: &crate::app::PickerBackspace, window, cx| {
                    this.picker_backspace(window, cx);
                }))
                .child(
                    h_flex()
                        .w_full()
                        .gap(px(6.))
                        .items_end()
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
                .child(meta_row),
        )
        .child(ui::t(
            if responding {
                crate::ui::i18n::tr(
                    "Enter 立即发送并中断当前执行，Shift + Enter 换行",
                    "Enter sends and interrupts the running turn, Shift + Enter for a new line",
                )
            } else {
                crate::ui::i18n::tr(
                    "Enter 发送，Shift + Enter 换行 · @ 文件 · / 技能",
                    "Enter to send, Shift + Enter for a new line · @ files · / skills",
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

    // 对话模式：这个弹窗是给未绑定项目的对话挑远程工作区（「选择工作区 → 远程
    // 开发（SSH）…」），固定远程、不显示本地 / 远程分段开关。
    let conversation_mode = app.open_dir_for_conversation;
    let remote_mode = app.open_dir_remote || conversation_mode;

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
                .child(ui::icon(
                    if conversation_mode {
                        IconName::Globe
                    } else {
                        IconName::FolderPlus
                    },
                    18.,
                    theme::BRAND_600,
                )),
        )
        .child(
            v_flex()
                .gap(px(4.))
                .child(ui::tb(
                    if conversation_mode {
                        crate::ui::i18n::tr("选择远程工作区", "Choose remote workspace")
                    } else {
                        crate::ui::i18n::tr("打开工作目录", "Open working directory")
                    },
                    16.,
                    theme::INK,
                    ui::ui_semibold(),
                ))
                .child(ui::t(
                    if conversation_mode {
                        crate::ui::i18n::tr("选一台远程主机和远端目录，这条对话就在那个目录里读写文件、跑命令；这个远端目录会记成一个远程项目。", "Pick a remote host and directory: this chat reads, writes and runs commands there, and the directory is saved as a remote project.")
                    } else {
                        crate::ui::i18n::tr("每个工作目录会自动创建为一个项目，不同目录对应不同项目；对话记录按项目分组保存。", "Each working directory becomes a project automatically; different directories are separate projects and chats are grouped by project.")
                    },
                    12.,
                    theme::INK_3,
                )),
        );

    // Local / remote segmented toggle（对话模式已经固定远程，不给切）。
    if !conversation_mode {
        dialog = dialog.child(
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
                            crate::ui::i18n::tr("本地", "Local"),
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
                            crate::ui::i18n::tr("远程", "Remote"),
                            12.,
                            if remote_mode { theme::SURFACE } else { theme::INK_2 },
                        ))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_dir_set_remote(true, window, cx);
                        })),
                ),
        );
    }

    // Remote host picker (only shown in remote mode).
    if remote_mode {
        let hosts = app.prefs.hosts.clone();
        let selected = app.open_dir_host.clone();
        let mut host_row = h_flex().w_full().gap(px(6.)).flex_wrap();
        if hosts.is_empty() {
            host_row = host_row.child(ui::t(
                crate::ui::i18n::tr(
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
                .child(ui::eyebrow(crate::ui::i18n::tr("远程主机", "Remote host"), theme::INK_3))
                .child(host_row),
        );
    }

    let browse_label = if remote_mode {
        crate::ui::i18n::tr("浏览", "Browse")
    } else {
        crate::ui::i18n::tr("浏览…", "Browse…")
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
                    crate::ui::i18n::tr("远程工作目录路径", "Remote working directory path")
                } else {
                    crate::ui::i18n::tr("工作目录路径", "Working directory path")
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
                        ui::btn_soft("open-dir-browse-up", crate::ui::i18n::tr("上级", "Up"))
                            .h(px(24.))
                            .px(px(8.))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_dir_browse_remote_up(window, cx);
                            })),
                    )
                    .child(
                        ui::btn_soft(
                            "open-dir-browse-pick",
                            crate::ui::i18n::tr("用此目录", "Use this dir"),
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
                crate::ui::i18n::tr("正在读取远程目录…", "Loading remote directory…"),
                11.5,
                theme::INK_4,
            ));
        } else if let Some(err) = app.open_dir_browse_error.clone() {
            panel = panel.child(crate::chat::live::copyable_text(
                "open-dir-browse-error-copy",
                err,
                11.5,
                theme::RED_INK,
                cx,
            ));
        } else if app.open_dir_browse_entries.is_empty() {
            panel = panel.child(ui::t(
                crate::ui::i18n::tr(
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
            h_flex()
                .w_full()
                .items_start()
                .gap(px(6.))
                .p(px(9.))
                .rounded(px(8.))
                .bg(c(theme::RED_50))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(ui::t(err.clone(), 11.5, theme::RED_INK)),
                )
                .child(crate::chat::live::feedback_copy_chip(
                    "open-dir-error-copy",
                    err.clone(),
                    cx,
                )),
        );
    }

    if !recent.is_empty() {
        let mut list = v_flex()
            .w_full()
            .gap(px(4.))
            .child(ui::eyebrow(crate::ui::i18n::tr("最近项目", "Recent projects"), theme::INK_4));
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
                ui::btn_outline("open-dir-cancel", crate::ui::i18n::tr("取消", "Cancel"))
                    .h(px(34.))
                    .px(px(16.))
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_open_dir(cx))),
            )
            .child(
                ui::btn_primary("open-dir-submit", crate::ui::i18n::tr("打开并创建项目", "Open and create project"))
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

// -------------------------------------------------------------------------
// 建群弹窗：把几位员工拉进一个群聊
// -------------------------------------------------------------------------

/// 建群弹窗（`App::team_group_modal` 非空时由 root 叠加渲染）：勾选员工组成一个
/// 群聊，至少 2 位（1 位那是单聊）。点「创建协作」后按员工表的固定顺序建群并切
/// 过去，见 `App::confirm_group_chat`。
pub fn render_team_group_modal(
    app: &mut App,
    _window: &mut Window,
    cx: &mut Context<App>,
) -> AnyElement {
    let Some(draft) = app.team_group_modal.clone() else {
        return div().into_any_element();
    };
    let selected_count = draft.selected.len();

    let mut dialog = v_flex()
        .w(px(560.))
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
                .bg(c(theme::VIOLET_50))
                .flex()
                .items_center()
                .justify_center()
                .child(ui::icon(IconName::Users, 18., theme::VIOLET)),
        )
        .child(
            v_flex()
                .gap(px(4.))
                .child(ui::tb(
                    crate::ui::i18n::tr("发起协作", "Start collaboration"),
                    16.,
                    theme::INK,
                    ui::ui_semibold(),
                ))
                .child(ui::t(
                    crate::ui::i18n::tr(
                        "勾选 2 位及以上员工开始一次协作：你发一句话，大家依次发言、可以互相 @ 交办，最后由组长（@ 谁就由谁）落地执行。",
                        "Pick at least 2 employees to collaborate: your message is answered by everyone in turn (they can @ each other), then the lead carries out the work — @ someone's name to have them execute it.",
                    ),
                    12.,
                    theme::INK_3,
                )),
        );

    // 员工卡片：点一下勾选 / 取消（按建群顺序即项目员工名单的顺序）。
    let roster: Vec<chat::TeamMember> = app.roster_of_project(&draft.project_path).to_vec();
    let mut grid = div().flex().flex_wrap().gap(px(8.));
    for (index, member) in roster.iter().enumerate() {
        let checked = draft.selected.iter().any(|id| id == &member.id);
        let member_id = member.id.clone();
        // 固定的 element id，避免列表重建时行身份漂移。
        let card_id: &'static str = match index {
            0 => "team-group-member-0",
            1 => "team-group-member-1",
            2 => "team-group-member-2",
            3 => "team-group-member-3",
            4 => "team-group-member-4",
            _ => "team-group-member-5",
        };
        grid = grid.child(
            ui::h_flex()
                .id(card_id)
                .w(px(248.))
                .p(px(9.))
                .gap(px(8.))
                .items_center()
                .rounded(px(9.))
                .border_1()
                .border_color(c(if checked { theme::VIOLET } else { theme::LINE }))
                .bg(c(if checked {
                    theme::VIOLET_50
                } else {
                    theme::SURFACE_SOFT
                }))
                .cursor_pointer()
                .hover(|s| s.border_color(c(theme::VIOLET)))
                .child(ui::avatar(
                    member.name().chars().next().unwrap_or('a').to_string(),
                    26.,
                    if checked { member.hue } else { theme::LINE },
                    if checked {
                        theme::SURFACE
                    } else {
                        theme::INK_3
                    },
                ))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(1.))
                        .child(ui::tb(
                            format!("{} · {}", member.name(), member.role()),
                            11.5,
                            if checked { theme::INK } else { theme::INK_3 },
                            ui::ui_medium(),
                        ))
                        .child(ui::t(member.desc(), 10., theme::INK_4)),
                )
                .when(checked, |s| s.child(ui::icon(IconName::Check, 12., theme::VIOLET)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.toggle_group_draft_member(&member_id, cx);
                })),
        );
    }
    dialog = dialog.child(grid);
    dialog = dialog.child(ui::t(
        crate::trf!(
            "已选 {} 位员工（至少 2 位）",
            "{} selected (at least 2)",
            selected_count
        ),
        10.5,
        theme::INK_4,
    ));

    dialog = dialog.child(
        h_flex()
            .gap(px(8.))
            .justify_end()
            .items_center()
            .child(
                ui::btn_outline("team-group-cancel", crate::ui::i18n::tr("取消", "Cancel"))
                    .h(px(34.))
                    .px(px(16.))
                    .on_click(cx.listener(|this, _, _, cx| this.close_group_modal(cx))),
            )
            .child(
                ui::btn_primary("team-group-submit", crate::ui::i18n::tr("创建协作", "Create collaboration"))
                    .h(px(34.))
                    .px(px(16.))
                    .child(ui::icon(IconName::Users, 14., theme::SURFACE))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.confirm_group_chat(window, cx);
                    })),
            ),
    );

    div()
        .id("team-group-overlay")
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

/// 添加 / 编辑员工的弹窗：姓名 / 角色 / 职责三个输入框。员工是项目级的数据，
/// 弹窗里改的就是 `draft.project_path` 那个项目的员工名单。
pub fn render_team_member_modal(
    app: &mut App,
    _window: &mut Window,
    cx: &mut Context<App>,
) -> AnyElement {
    let Some(draft) = app.team_member_modal.clone() else {
        return div().into_any_element();
    };
    let editing = draft.member_id.is_some();
    let name_input = app.team_member_name.clone();
    let role_input = app.team_member_role.clone();
    let desc_input = app.team_member_desc.clone();

    let mut dialog = v_flex()
        .w(px(460.))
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
                .child(ui::icon(IconName::Users, 18., theme::BRAND_600)),
        )
        .child(
            v_flex()
                .gap(px(4.))
                .child(ui::tb(
                    if editing {
                        crate::ui::i18n::tr("编辑员工", "Edit employee")
                    } else {
                        crate::ui::i18n::tr("添加员工", "Add employee")
                    },
                    16.,
                    theme::INK,
                    ui::ui_semibold(),
                ))
                .child(ui::t(
                    crate::ui::i18n::tr(
                        "一个角色就是一位员工：名字、角色和职责会写进它的系统提示，也是聊天区里显示的那一行。",
                        "One role is one employee: the name, role and duty go into its system prompt and are what the chat shows above its messages.",
                    ),
                    12.,
                    theme::INK_3,
                )),
        );

    for (label, placeholder, input, id) in [
        (
            crate::ui::i18n::tr("姓名", "Name"),
            "",
            &name_input,
            "team-member-name-input",
        ),
        (
            crate::ui::i18n::tr("角色 / 岗位", "Role"),
            "",
            &role_input,
            "team-member-role-input",
        ),
        (
            crate::ui::i18n::tr("职责（一句话）", "Duty (one line)"),
            "",
            &desc_input,
            "team-member-desc-input",
        ),
    ] {
        let _ = placeholder;
        dialog = dialog.child(
            v_flex()
                .w_full()
                .gap(px(4.))
                .child(ui::eyebrow(label, theme::INK_4))
                .child(ui::field(
                    input,
                    id,
                    32.,
                    theme::SURFACE_SOFT,
                    theme::LINE,
                    theme::INK,
                )),
        );
    }

    dialog = dialog.child(
        h_flex()
            .gap(px(8.))
            .justify_end()
            .items_center()
            .child(
                ui::btn_outline("team-member-cancel", crate::ui::i18n::tr("取消", "Cancel"))
                    .h(px(34.))
                    .px(px(16.))
                    .on_click(cx.listener(|this, _, _, cx| this.close_member_modal(cx))),
            )
            .child(
                ui::btn_primary(
                    "team-member-submit",
                    if editing {
                        crate::ui::i18n::tr("保存", "Save")
                    } else {
                        crate::ui::i18n::tr("添加", "Add")
                    },
                )
                .h(px(34.))
                .px(px(16.))
                .on_click(cx.listener(|this, _, _window, cx| {
                    this.confirm_member_modal(cx);
                })),
            ),
    );

    div()
        .id("team-member-overlay")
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

// -------------------------------------------------------------------------
// 右侧「聊天信息」面板：角色详情（角色 / 技能 / 能力）与群成员
// -------------------------------------------------------------------------

/// 角色详情里的一个小节：标题 + 正文。
fn detail_section(label: &'static str, content: AnyElement) -> AnyElement {
    v_flex()
        .w_full()
        .gap(px(4.))
        .child(ui::eyebrow(label, theme::INK_4))
        .child(content)
        .into_any_element()
}

/// 一位员工的角色详情卡片：角色、职责、技能标签与能力说明。
fn role_detail_card(member: &chat::TeamMember) -> AnyElement {
    let skills: Vec<AnyElement> = member
        .skills()
        .into_iter()
        .map(|skill| {
            ui::pill(
                skill.to_string(),
                theme::LINE_SOFT,
                member.hue,
            )
            .into_any_element()
        })
        .collect();

    let card = v_flex()
        .id("role-card")
        .w_full()
        .gap(px(10.))
        .p(px(12.))
        .rounded(px(12.))
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .child(
            h_flex()
                .w_full()
                .gap(px(10.))
                .items_center()
                .child(ui::avatar(member.initial(), 40., member.hue, theme::SURFACE))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(3.))
                        .child(ui::tb(
                            member.name().to_string(),
                            14.,
                            theme::INK,
                            ui::ui_semibold(),
                        ))
                        .child(ui::pill(
                            member.role().to_string(),
                            theme::SURFACE_SOFT,
                            member.hue,
                        )),
                ),
        )
        .child(detail_section(
            crate::ui::i18n::tr("职责", "Responsibility"),
            div()
                .child(ui::t(member.desc().to_string(), 11.5, theme::INK_2))
                .into_any_element(),
        ))
        .child(detail_section(
            crate::ui::i18n::tr("技能", "Skills"),
            h_flex()
                .w_full()
                .flex_wrap()
                .gap(px(4.))
                .children(skills)
                .into_any_element(),
        ))
        .child(detail_section(
            crate::ui::i18n::tr("能力", "Ability"),
            div()
                .child(
                    div()
                        .text_size(px(11.5))
                        .line_height(relative(1.5))
                        .text_color(c(theme::INK_2))
                        .child(member.ability().to_string()),
                )
                .into_any_element(),
        ));
    card.into_any_element()
}

/// 普通对话的「助手」卡片：这条对话里干活的是 aiapp 主助手。
fn assistant_detail_card() -> AnyElement {
    let skills = [
        crate::ui::i18n::tr("改代码", "Edit code"),
        crate::ui::i18n::tr("跑命令", "Run commands"),
        crate::ui::i18n::tr("看差异", "Review diffs"),
        crate::ui::i18n::tr("提交 Git", "Commit"),
    ]
    .into_iter()
    .map(|skill| {
        ui::pill(skill.to_string(), theme::LINE_SOFT, theme::BRAND)
            .into_any_element()
    })
    .collect::<Vec<_>>();

    v_flex()
        .id("role-card-assistant")
        .w_full()
        .gap(px(10.))
        .p(px(12.))
        .rounded(px(12.))
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .child(
            h_flex()
                .w_full()
                .gap(px(10.))
                .items_center()
                .child(ui::avatar("a", 40., theme::BRAND, theme::SURFACE))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(3.))
                        .child(ui::tb(
                            crate::ui::i18n::tr("aiapp 助手", "aiapp assistant"),
                            14.,
                            theme::INK,
                            ui::ui_semibold(),
                        ))
                        .child(ui::pill(
                            crate::ui::i18n::tr("编程助手", "Coding assistant"),
                            theme::SURFACE_SOFT,
                            theme::BRAND,
                        )),
                ),
        )
        .child(detail_section(
            crate::ui::i18n::tr("技能", "Skills"),
            h_flex()
                .w_full()
                .flex_wrap()
                .gap(px(4.))
                .children(skills)
                .into_any_element(),
        ))
        .child(detail_section(
            crate::ui::i18n::tr("能力", "Ability"),
            div()
                .text_size(px(11.5))
                .line_height(relative(1.5))
                .text_color(c(theme::INK_2))
                .child(
                    crate::ui::i18n::tr(
                        "读写工作区文件、执行命令、查看差异与提交；有歧义或涉及风险操作时会先向你确认。",
                        "Reads and writes workspace files, runs commands, reviews diffs and commits; asks before anything ambiguous or risky.",
                    )
                    .to_string(),
                )
                .into_any_element(),
        ))
        .into_any_element()
}

/// 右侧「聊天信息」面板（飞书 / 企微式的聊天信息栏）：
/// * 单聊：这位员工的角色详情（角色、职责、技能、能力）+「拉人协作」；
/// * 群聊：群成员列表（各人的角色 / 技能 / 能力），点一下拉进群、再点一下移出群；
/// * 普通对话：主助手的能力卡片。
pub fn render_peer_panel(app: &App, cx: &mut Context<App>) -> AnyElement {
    let conversation_id = app.chat.active_conversation.clone().unwrap_or_default();
    let kind = app
        .chat
        .conversation(&conversation_id)
        .map(|conv| conv.kind.clone())
        .unwrap_or(chat::TeamChatKind::Agent);

    let roster: Vec<chat::TeamMember> = app.roster_of_conversation(&conversation_id).to_vec();
    // 点名的「拉群协作」（普通 / 开发者模式）：主助手 + 这几位员工一起干活，面板按
    // 群信息展示，列出每位协作员工的角色详情。
    let picked: Vec<String> = app
        .chat
        .conversation(&conversation_id)
        .map(|conv| conv.team_pick())
        .unwrap_or_default();
    let group_like = kind.is_group() || !picked.is_empty();

    let title = match &kind {
        chat::TeamChatKind::Direct { .. } => crate::ui::i18n::tr("角色详情", "Role details"),
        _ if group_like => crate::ui::i18n::tr("协作信息", "Collaboration info"),
        _ => crate::ui::i18n::tr("助手信息", "Assistant"),
    };

    let mut body = v_flex().flex_1().min_h_0().w_full().gap(px(10.)).p(px(12.));
    match &kind {
        // 拉群协作：列出点名的员工的角色详情（角色 / 职责 / 技能 / 能力）。
        chat::TeamChatKind::Agent if !picked.is_empty() => {
            body = body.child(
                v_flex()
                    .w_full()
                    .gap(px(3.))
                    .child(ui::tb(
                        crate::trf!("{} 位协作员工", "{} coworkers", picked.len()),
                        12.5,
                        theme::INK,
                        ui::ui_semibold(),
                    ))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .line_height(relative(1.5))
                            .text_color(c(theme::INK_4))
                            .child(
                                crate::ui::i18n::tr(
                                    "主助手带着他们一起做：先各自动脑（只读），再由主助手汇总落地。改协作成员点输入框上方的「团队」标记。",
                                    "The lead assistant works with them: they each look into the request (read-only) first, then the lead merges and does the work. Change who joins from the Team chip above the composer.",
                                )
                                .to_string(),
                            ),
                    ),
            );
            for id in &picked {
                if let Some(member) = chat::resolve_member(&roster, id) {
                    body = body.child(role_detail_card(&member));
                }
            }
        }
        chat::TeamChatKind::Agent => {
            body = body.child(assistant_detail_card());
        }
        chat::TeamChatKind::Direct { member } => {
            if let Some(member) = chat::member_of(&roster, member) {
                body = body.child(role_detail_card(member));
                let path = app.active_project.clone();
                let member_id = member.id.clone();
                body = body.child(
                    div().w_full().child(
                        ui::btn_soft(
                            "peer-direct-group",
                            crate::ui::i18n::tr("拉人协作", "Invite to collaborate"),
                        )
                        .h(px(30.))
                        .px(px(10.))
                        .child(ui::icon(IconName::Users, 12., theme::VIOLET))
                        .on_click(cx.listener(move |this, _, _window, cx| {
                            this.open_group_modal(&path, &[member_id.clone()], cx);
                        })),
                    ),
                );
            }
        }
        chat::TeamChatKind::Group { members } => {
            let names: Vec<String> = members
                .iter()
                .filter_map(|id| chat::member_of(&roster, id))
                .map(|member| member.name.clone())
                .collect();
            body = body.child(
                v_flex()
                    .w_full()
                    .gap(px(3.))
                    .child(ui::tb(
                        crate::trf!("{} 位成员", "{} members", members.len()),
                        12.5,
                        theme::INK,
                        ui::ui_semibold(),
                    ))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .line_height(relative(1.45))
                            .text_color(c(theme::INK_4))
                            .child(if names.is_empty() {
                                crate::ui::i18n::tr("还没有成员", "No members yet").to_string()
                            } else {
                                names.join("、")
                            }),
                    ),
            );
            body = body.child(
                div()
                    .w_full()
                    .text_size(px(10.5))
                    .line_height(relative(1.5))
                    .text_color(c(theme::INK_4))
                    .child(
                        crate::ui::i18n::tr(
                            "发一句话，成员依次发言、可以互相 @ 交办；@ 谁的姓名就由谁落地执行。点一下员工加入协作，再点一下移出协作。",
                            "Send a message: members speak in turn and can @ each other; @ someone's name to have them execute. Click a member to add, click again to remove.",
                        )
                        .to_string(),
                    ),
            );
            for (index, member) in roster.iter().enumerate() {
                let selected = members.iter().any(|id| id == &member.id);
                let member_id = member.id.clone();
                let conversation_id = conversation_id.clone();
                body = body.child(
                    v_flex()
                        .id(("peer-group-member", index))
                        .w_full()
                        .p(px(9.))
                        .gap(px(6.))
                        .rounded(px(10.))
                        .border_1()
                        .border_color(c(if selected {
                            theme::VIOLET
                        } else {
                            theme::LINE
                        }))
                        .bg(c(if selected {
                            theme::VIOLET_50
                        } else {
                            theme::SURFACE
                        }))
                        .cursor_pointer()
                        .child(
                            h_flex()
                                .w_full()
                                .gap(px(8.))
                                .items_center()
                                .child(ui::avatar(
                                    member.initial(),
                                    24.,
                                    if selected { member.hue } else { theme::LINE },
                                    if selected {
                                        theme::SURFACE
                                    } else {
                                        theme::INK_3
                                    },
                                ))
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(px(1.))
                                        .child(ui::tb(
                                            member.label(),
                                            11.5,
                                            if selected { theme::VIOLET } else { theme::INK },
                                            ui::ui_medium(),
                                        ))
                                        .child(ui::t(member.desc().to_string(), 10., theme::INK_4)),
                                )
                                .when(selected, |s| {
                                    s.child(ui::icon(IconName::Check, 13., theme::VIOLET))
                                }),
                        )
                        .child(
                            h_flex()
                                .w_full()
                                .flex_wrap()
                                .gap(px(4.))
                                .children(
                                    member
                                        .skills()
                                        .into_iter()
                                        .map(|skill| {
                                            ui::pill(
                                                skill.to_string(),
                                                theme::LINE_SOFT,
                                                member.hue,
                                            )
                                            .into_any_element()
                                        })
                                        .collect::<Vec<_>>(),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .text_size(px(10.))
                                .line_height(relative(1.45))
                                .text_color(c(theme::INK_3))
                                .child(member.ability().to_string()),
                        )
                        .on_click(cx.listener(move |this, _, _window, cx| {
                            this.toggle_group_member(&conversation_id, &member_id, cx);
                        })),
                );
            }
        }
    }

    v_flex()
        .h_full()
        .w(px(288.))
        .flex_shrink_0()
        .bg(c(theme::SURFACE_SOFT))
        .border_l_1()
        .border_color(c(theme::LINE))
        .child(
            h_flex()
                .w_full()
                .flex_shrink_0()
                .h(px(46.))
                .px(px(12.))
                .gap(px(6.))
                .items_center()
                .border_b_1()
                .border_color(c(theme::LINE))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(ui::tb(title, 12.5, theme::INK, ui::ui_semibold())),
                )
                .child(
                    ui::icon_btn(
                        "chat-peer-close",
                        IconName::PanelRightClose,
                        theme::INK_3,
                        theme::LINE_SOFT,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_chat_info_panel(cx))),
                ),
        )
        .child(
            v_flex()
                .id("chat-peer-scroll")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scroll()
                .child(body),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{
        jump_card_anchor_offset, jump_entry_top, JUMP_CARD_LIST_MAX_H, JUMP_CARD_ROWS_OFFSET,
        JUMP_ENTRY, JUMP_PITCH, JUMP_RAIL_SLOTS,
    };

    /// 卡片里的第 i 行要正好压在轨道第 i 枚符号的高度上：卡片顶边由同一个
    /// `JUMP_CARD_ROWS_OFFSET` 反推，行距与符号步长同为 `JUMP_PITCH`。
    #[test]
    fn jump_card_rows_line_up_with_rail_entries() {
        let card_top = jump_entry_top(0) - JUMP_CARD_ROWS_OFFSET;
        for slot in 0..JUMP_RAIL_SLOTS {
            let row_top = card_top + JUMP_CARD_ROWS_OFFSET + slot as f32 * JUMP_PITCH;
            assert!(
                (row_top - jump_entry_top(slot)).abs() < 0.01,
                "第 {slot} 行顶边 {row_top} 与符号顶边 {} 不一致",
                jump_entry_top(slot)
            );
        }
    }

    /// 列表可视区刚好装下与轨道同样多的行：悬停最下面那枚符号时，它对应的行
    /// 仍在可视范围内（`JUMP_CARD_LIST_MAX_H` 不能再大，否则最后一行露不全）。
    #[test]
    fn jump_card_list_fits_a_whole_rail_window() {
        let last_row_bottom = (JUMP_RAIL_SLOTS - 1) as f32 * JUMP_PITCH + JUMP_ENTRY;
        assert!(JUMP_CARD_LIST_MAX_H >= last_row_bottom);
        assert!(JUMP_CARD_LIST_MAX_H < JUMP_RAIL_SLOTS as f32 * JUMP_PITCH);
    }

    /// 消息多于轨道枚数时列表要往上滚 `row` 行，那段才与符号对得上；消息不多时
    /// `row == 0`，偏移为 0（没有可滚的）。
    #[test]
    fn jump_card_anchor_scrolls_the_aligned_window_to_the_top() {
        assert_eq!(jump_card_anchor_offset(0), 0.);
        for row in 1..JUMP_RAIL_SLOTS {
            assert_eq!(jump_card_anchor_offset(row), -(row as f32 * JUMP_PITCH));
        }
    }
}
