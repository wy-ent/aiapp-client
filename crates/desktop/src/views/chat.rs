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
    App, ChatMode, ChatPicker, ChatTray, DevTab, ItemTrayAction, ItemTrayScope, PermissionChoice,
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

/// 这一段正文里有没有查找命中。只有命中的那一条才改成「原文 + 高亮」：查找时整条
/// 对话都按原文排出来的话，标题、表格、加粗全变成 `##` / `|` / `**` 符号，没命中的
/// 消息跟着一起变丑，所以其余消息照旧按 markdown 渲染（见 `render_markdown`）。
fn has_find_hits(
    matches: &[chat::FindMatch],
    message_index: usize,
    target: chat::FindTarget,
) -> bool {
    matches
        .iter()
        .any(|m| m.message_index == message_index && m.target == target)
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
    // 聊天气泡形态：员工单聊 / 员工群聊，以及点名了团队成员协作的对话（普通 /
    // 开发者模式的「拉群协作」）。这些对话的发言按胶囊气泡展示（谁说了什么一眼
    // 分得清）；思考与工具调用照旧保留，只是默认收在过程条后面，点一下展开。
    let bubble = app
        .active_conversation()
        .is_some_and(|conv| conv.uses_chat_bubble());
    let prompt_idx = messages.iter().rposition(|m| m.commit_prompt);
    let other_target = app.chat_other_target.clone();
    let conv_id = app.chat.active_conversation.clone().unwrap_or_default();
    // 这条对话所属项目的员工名单（员工是项目级的数据）。
    let roster: Vec<chat::TeamMember> = app.roster_of_conversation(&conv_id).to_vec();
    // 这条对话现在在用的智能体（内置通用助手 / 自定义档案 / 外部 CLI）：老消息没记
    // 署名、正在回复的那一轮也没记时退回它，头像与名字跟协作下拉、设置页的智能体列表
    // 同一套。整帧只取一次。
    let conv_agent = chat::AgentStamp::of(&app.effective_agent(&conv_id));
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
        // 工作面并捆绑合适的技能。没有用户指定的工作目录（既没绑项目也没临时选文件夹）
        // 时「代码编辑」不能选 —— 它的工作面要列项目文件树（对话自己的临时目录不算）。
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
                // 只带附件、正文空着的一条没有可复制的话，不画「复制」。
                if !msg.text.trim().is_empty() {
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
                }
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
                        // 这条消息带的图片 / 文件：缩略图与文件条都靠右排在气泡上方
                        //（气泡正文为空 —— 只发了附件 —— 时这一块就是整条消息）。
                        .when(!msg.attachments.is_empty(), |s| {
                            s.child(message_attachments_row(&msg.attachments, compact))
                        })
                        .when(!msg.text.trim().is_empty(), |s| {
                            s.child(
                                // 气泡最宽 232 / 560，但不能超过这一栏实际给的宽度：外层
                                // `w_full + max_w` 取 min(栏宽, 上限)，内层气泡再按父宽收口。
                                // 窄栏（代码页右侧对话列默认只有 290px）里写死 560 会把
                                // 气泡顶出左右边界，文字贴着边框被裁掉。
                                h_flex().w_full().justify_end().child(
                                    h_flex()
                                        .w_full()
                                        .max_w(px(if compact { 232. } else { 560. }))
                                        .justify_end()
                                        .child(
                                            div()
                                                .max_w(relative(1.))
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
                                ),
                            )
                        })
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
                // 谁说了什么一眼分得清，头像也用这位员工的；其余回复由智能体（内置
                // 通用助手 / 自定义档案 / 外部 CLI）作答：署名跟着消息落盘（同一条
                // 对话中途换过智能体，每条回复仍署当时作答的那位），老消息没记过就
                // 退回这条对话现在在用的智能体。员工被删掉 / 老数据 / 远程项目还没读
                // 到名单时走内置名单兜底（见 `chat::resolve_member`），不会退化成
                // 助手气泡。
                let speaker = msg
                    .speaker
                    .as_deref()
                    .and_then(|id| chat::resolve_member(&roster, id));
                let actor = msg.agent.as_ref().unwrap_or(&conv_agent);
                let mut body = v_flex()
                    .flex_1()
                    .min_w_0()
                    .when(compact, |s| s.max_w(px(COMPACT_REPLY_MAX_W)))
                    .gap(px(6.));
                body = body.child(match speaker.as_deref() {
                    Some(member) => h_flex()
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
                    None => h_flex()
                        .w_full()
                        .items_center()
                        .gap(px(5.))
                        .child(ui::tb(
                            actor.name.clone(),
                            12.,
                            theme::INK,
                            ui::ui_semibold(),
                        )),
                });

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
                // 员工单聊 / 群聊与点名的「拉群协作」同样保留过程（见 `bubble`），
                // 只是默认收在下面的过程条后面，点一下就能展开。
                let timeline: &[chat::AgentRound] = &msg.rounds;
                // 任务完成后整个过程（思考、工具调用、中间轮文本）收起，只留最终输出，
                // 这条标题条是展开 / 收起它的开关。正文直排的对话里，没有最终输出可留
                // 的回复（这一轮只有过程）不收起，否则气泡里会什么都不剩；聊天气泡式的
                // 对话（`bubble`）本来就只留结论，过程一律收在标题条后面，没文字时留一句
                // 「这一轮没有文字输出」的占位。搜索时也不收起，否则命中在过程里的关键
                // 字会被藏起来。
                let process_key = format!("{conv_id}:m{index}:process");
                let collapsible = !timeline.is_empty() && (has_text || bubble);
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
                        let text_body: AnyElement = if !has_find_hits(
                            &find_matches,
                            index,
                            chat::FindTarget::Round(round_index),
                        ) {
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
                    let text_body: AnyElement = if !has_find_hits(
                        &find_matches,
                        index,
                        chat::FindTarget::Text,
                    ) {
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
                } else if bubble {
                    // 聊天气泡式的对话里，这句占位让「这一轮没有文字输出」也不至于变成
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

                // 员工发言用员工角色的头像（首字 + 角色配色），其余用这条回复署名的
                // 智能体的头像（名称首字 + 档案标识色）。
                let avatar = match speaker.as_deref() {
                    Some(member) => ui::avatar(member.initial(), 24., member.hue, theme::SURFACE),
                    None => ui::avatar(
                        actor.initial.clone(),
                        24.,
                        actor.hue,
                        theme::SURFACE,
                    ),
                };
                // 员工单聊 / 群聊 / 拉群协作里每条发言是一颗聊天气泡（飞书 / 企微
                // 式），普通编程对话的回复仍是正文直排。
                let body: AnyElement = if bubble {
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
        // 正在想 / 正在发言的那位是什么：优先取这一轮声明的发言人（群聊里成员轮换、
        // 组长接手时头像跟着换），还没声明时退回这一轮的发言人（单聊那位员工、
        // 群聊与 AI 协作的组长），与状态行上的名字同一份解析；都没有就是这条对话在
        // 用的智能体（内置通用助手 / 自定义档案 / 外部 CLI）。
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
        // 正在作答的智能体：这一轮开始时记下的快照（中途在对话里换智能体只影响下一条
        // 消息，不会把正在跑的这一轮挂到新智能体名下），没有就退回对话现在在用的。
        let live_agent = app.turn_agent_of(&conv_id).unwrap_or(&conv_agent);
        // 员工的名字写在状态行里（`姓名 · 角色 正在…`），智能体那一支没署名：在
        // 和已收尾的回复同一个位置补一行它的名字。
        if live_speaker.is_none() {
            live_body = live_body.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(5.))
                    .child(ui::tb(
                        live_agent.name.clone(),
                        12.,
                        theme::INK,
                        ui::ui_semibold(),
                    )),
            );
        }

        // 这一轮的过程：已收尾的轮次按发生顺序排开，再加上正在流出的一轮。
        // 聊天气泡式的对话（见 `bubble`）默认只留底部那行状态，过程收在一条
        // 「思考与执行过程」标题条后面，点一下展开；其余对话照旧直接展开。
        let live_rounds: &[chat::AgentRound] = live_output.rounds.as_slice();
        // The typewriter reveal only narrows what is shown: the streamed
        // buffers stay shared with the agent task and are sliced, never copied.
        let live_reasoning = visible_prefix(&live_output.current_reasoning, live_view.reasoning_shown);
        let live_content = visible_prefix(&live_output.current_content, live_view.content_shown);
        let live_process_key = format!("{conv_id}:live{message_count}:process");
        let live_process_open =
            !bubble || crate::chat::live::panel_open_with_default(&live_process_key, false);
        // 轮 / 步数按这一轮已经有的东西算：收起时过程条上也要有数字。
        let current_has_process = !live_reasoning.trim().is_empty()
            || !live_content.trim().is_empty()
            || !live_output.current_traces.is_empty();
        let live_round_count = live_rounds.len() + usize::from(current_has_process);
        let live_step_count: usize =
            live_rounds.iter().map(|round| round.tools.len()).sum::<usize>()
                + live_output.current_traces.len();
        let mut live_process = v_flex().w_full().min_w_0().gap(px(5.));
        if live_process_open {
            for (round_index, round) in live_rounds.iter().enumerate() {
                if !round.reasoning.trim().is_empty() {
                    live_process = live_process.child(crate::chat::live::render_thinking_panel(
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
                    live_process = live_process.child(
                        div().w_full().min_w_0().child(crate::ui::md::render_markdown(
                            SharedString::from(format!(
                                "{conv_id}-live-round-md-{message_count}-{round_index}"
                            )),
                            &round.content,
                        )),
                    );
                }
                if !round.tools.is_empty() {
                    live_process = live_process.child(render_tool_traces(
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
            let current_round = live_rounds.len();
            if !live_reasoning.trim().is_empty() {
                live_process = live_process.child(crate::chat::live::render_thinking_panel(
                    format!("{conv_id}:live{message_count}:r{current_round}:think"),
                    live_reasoning,
                    true,
                    true,
                    cx,
                ));
            }
            if !live_output.current_traces.is_empty() {
                live_process = live_process.child(render_tool_traces(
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
            if !live_content.trim().is_empty() {
                live_process = live_process.child(
                    div().w_full().min_w_0().child(crate::ui::md::render_markdown(
                        SharedString::from(format!("{conv_id}-live-md-{message_count}")),
                        live_content,
                    )),
                );
            }
        }
        if live_round_count > 0 {
            if bubble {
                live_body = live_body.child(process_bar(
                    &live_process_key,
                    live_round_count,
                    live_step_count,
                    live_process_open,
                    cx,
                ));
            }
            if live_process_open {
                live_body = live_body.child(live_process);
            }
        }

        // Status line ("正在调用模型（第 N 轮）…") sits at the bottom of the
        // conversation so the user never has to scroll up to see it.
        live_body = live_body.child(
            h_flex()
                .w_full()
                .gap(px(5.))
                .items_center()
                .child(ui::spinning_icon(
                    cx,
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
        // 头像：员工用他自己的首字与角色配色，其余用这一轮作答的智能体。
        let live_avatar = match live_speaker {
            Some(member) => ui::avatar(member.initial(), 22., member.hue, theme::SURFACE),
            None => ui::avatar(
                live_agent.initial.clone(),
                22.,
                live_agent.hue,
                theme::SURFACE,
            ),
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
                                ui::spinning_icon(cx, icon_name, 12., hex).into_any_element()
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

    if let Some(tray) = render_tray(app, window, compact, cx) {
        col = col.child(tray);
    }
    // 还没有项目的对话：输入框上方一句提示 —— 有临时工作区就写出那个文件夹，没选
    // 工作区就写出这条对话自己的临时目录。工作区入口在输入框左下角，它的下拉开在这里。
    if let Some(hint) = render_unbound_hint(app, compact) {
        col = col.child(hint);
    }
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
    // 输入框左下角工作区入口的下拉，开在输入框上方、左对齐（入口在哪些对话里显示，
    // 见 `workspace_entry_visible`）。
    if app.chat_bind_menu_open && workspace_entry_visible(app, compact) {
        col = col.child(crate::views::dev::bind_project_menu(app, cx));
    }
    col = col.child(render_composer_row(app, &usage, compact, cx));
    col.into_any_element()
}

/// Context usage of the active conversation against the active model's window.
struct ContextUsage {
    /// 已经占住模型窗口的 token：提供方为最近一次请求数出来的输入（本轮进行中再
    /// 加上这一轮涨出来的部分），一次 usage 都没收到过时才是本地估算。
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
            // 本地估算只用来拆分项（系统提示 / 工具定义 / 历史），以及一次 usage 都
            // 还没收到时的兜底：它按「一个汉字一个 token」折，中文会高估好几倍，
            // 不能拿它当上下文占用。
            let estimate = app.estimate_conversation_context(id);
            let conv_total = estimate.as_ref().map_or(0, |e| e.total);
            if let Some(estimate) = estimate.as_ref() {
                breakdown = estimate.breakdown;
            }
            // While a turn runs the agent reports the request it is about to
            // send: paired with the estimate of the request the provider last
            // counted, the difference is how much this turn added.
            let live = if responding {
                app.chat_context_live.get(id)
            } else {
                None
            };
            let live_sent = live.map(|footprint| footprint.sent.total);
            // 真正的上下文占用：提供方为最近一次请求数出来的输入 token（见
            // `ConversationStats::context_occupancy`）。
            used = conv.stats.context_occupancy(live_sent, conv_total);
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
            // 分项是按本地估算拆的，和提供方的口径对不上：加起来超过「已用」就按
            // 比例缩下来，剩下的差额进「其他」—— 五条分项条之和恰好等于「已用」。
            let accounted =
                breakdown.system + breakdown.tools + breakdown.history + breakdown.tool_results;
            if accounted > used && accounted > 0 {
                let scale = |part: u64| part.saturating_mul(used) / accounted;
                breakdown.system = scale(breakdown.system);
                breakdown.tools = scale(breakdown.tools);
                breakdown.history = scale(breakdown.history);
                breakdown.tool_results = scale(breakdown.tool_results);
            }
            let accounted =
                breakdown.system + breakdown.tools + breakdown.history + breakdown.tool_results;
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

/// 还没有项目的对话：输入框上方的一行提示（工作区入口与它的菜单在输入框左下角，
/// 见 `workspace_chip`）。
///
/// * 有临时工作区：写出那个文件夹的路径。
/// * 没有工作区：写出这条对话自己的临时目录 —— 文件与命令都落在那里
///   （见 `App::conversation_scratch_dir`），不动任何项目的文件。
fn render_unbound_hint(app: &App, compact: bool) -> Option<AnyElement> {
    let conv_id = app.chat.active_conversation.as_deref()?;
    if !app.chat.conversation_is_unbound(conv_id) {
        return None;
    }
    let temp_workspace = app.chat.conversation_temp_workspace(conv_id).map(str::to_string);
    let (label, dir) = match temp_workspace {
        Some(dir) => (
            crate::ui::i18n::tr("工作区 ·", "Workspace ·").to_string(),
            dir,
        ),
        None => (
            crate::ui::i18n::tr("临时目录 ·", "Scratch ·").to_string(),
            prefs::conversation_scratch_dir(conv_id)
                .display()
                .to_string(),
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
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(ui::mono(dir, 10., theme::INK_3)),
            )
            .into_any_element(),
    )
}

/// 输入框底部那行的左侧统计文字（缓存命中率 / 「由它自己管理上下文」那句）：挤了
/// 先截断，别把右边的模型下拉顶出去。
fn context_note(text: String, compact: bool) -> AnyElement {
    div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .child(ui::t(
            text,
            if compact { 10. } else { 10.5 },
            theme::INK_3,
        ))
        .into_any_element()
}

/// 输入框底部那一行的骨架（见 `render_composer_row`）：左边是工作区入口（只在还没
/// 绑定项目的对话里出现）+ 用量统计（缓存命中率 + 输出速度 + 上下文占比圆圈），
/// 右边是模型下拉，中间留空把两组分开。
fn context_row(
    workspace: Option<AnyElement>,
    note: Option<AnyElement>,
    speed: Option<AnyElement>,
    ring: Option<AnyElement>,
    model: AnyElement,
) -> AnyElement {
    h_flex()
        .w_full()
        .gap(px(6.))
        .items_center()
        .children(workspace)
        .children(note)
        .children(speed)
        .children(ring)
        .child(div().flex_1())
        .child(model)
        .into_any_element()
}

/// 「输出 200 token/s」：模型正在往外吐字时的那一格，速度来自这一轮流式进度里的
/// 滑动窗口（见 `chat::OutputSpeed`）；模型停下来（在想、在跑工具）就没有这个数，
/// 这一格也就不画。
fn output_speed_chip(app: &App, compact: bool) -> Option<AnyElement> {
    let conv_id = app.chat.active_conversation.as_deref()?;
    let tps = app.chat_live.get(conv_id)?.speed_tps?;
    Some(
        div()
            .flex_shrink_0()
            .whitespace_nowrap()
            .child(ui::t(
                crate::trf!("输出 {}", "{}", chat::format_token_speed(tps)),
                if compact { 10. } else { 10.5 },
                theme::INK_3,
            ))
            .into_any_element(),
    )
}

/// 输入框左下角的工作区入口在这条对话里显不显示：还没归入项目的对话都显示；已经归入
/// 项目的对话只在非窄栏显示 —— 代码页的窄对话列（`compact`）里工作区就是左边那棵
/// 文件树，不再重复写项目名。输入框上方的「选择工作区」下拉跟着它开关（见
/// `render_bottom` 与 `views::normal::new_chat_home`）。
pub(crate) fn workspace_entry_visible(app: &App, compact: bool) -> bool {
    let Some(conv_id) = app.chat.active_conversation.as_deref() else {
        return false;
    };
    app.chat.conversation_is_unbound(conv_id) || !compact
}

/// 输入框左下角的工作区入口（对话页与新对话首页都用它，见
/// `views::normal::new_chat_home`）：还没归入项目的对话写临时工作区那个文件夹的名字
/// （悬停看完整路径），没有临时工作区就写「选择工作区」；已经归入项目的对话写项目名
/// （远程项目用地球图标，悬停看主机与远端目录）—— 新对话首页上选过的工作区得看得见，
/// 不能选完就消失。点一下展开输入框上方的下拉（见 `views::dev::bind_project_menu`）。
pub(crate) fn workspace_chip(app: &App, compact: bool, cx: &mut Context<App>) -> Option<AnyElement> {
    let conv_id = app.chat.active_conversation.as_deref()?;
    if !workspace_entry_visible(app, compact) {
        return None;
    }
    let open = app.chat_bind_menu_open;
    let (label, hint, remote) = if app.chat.conversation_is_unbound(conv_id) {
        let temp_workspace = app
            .chat
            .conversation_temp_workspace(conv_id)
            .map(str::to_string);
        match temp_workspace {
            Some(dir) => (
                std::path::Path::new(&dir)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| dir.clone()),
                dir,
                false,
            ),
            None => (
                crate::ui::i18n::tr("选择工作区", "Choose workspace").to_string(),
                crate::ui::i18n::tr(
                    "还没有选工作区：文件与命令跑在这条对话自己的临时目录里，不碰项目文件",
                    "No workspace chosen: files and commands run in this chat's own scratch directory, away from project files",
                )
                .to_string(),
                false,
            ),
        }
    } else {
        // 已经归入项目：写项目名，悬停看它的路径（远程项目写主机与远端目录）。
        let key = app.chat.find_conversation_project(conv_id)?;
        let project = app.chat.project(&key)?;
        let name = project.name.trim();
        let label = if name.is_empty() {
            std::path::Path::new(&key)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| key.clone())
        } else {
            name.to_string()
        };
        let hint = match &project.remote {
            Some(remote) => format!("{}:{}", remote.host_name, remote.dir),
            None => key.clone(),
        };
        (label, hint, project.remote.is_some())
    };
    let fg = if open { theme::BRAND_600 } else { theme::INK };
    let hint: SharedString = hint.into();
    Some(
        ui::h_flex()
            .id("chat-bind-project")
            .h(px(if compact { 24. } else { 26. }))
            .px(px(if compact { 6. } else { 8. }))
            .gap(px(5.))
            .items_center()
            .flex_shrink_0()
            .max_w(px(180.))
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
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(hint.clone()).build(window, cx)
            })
            .child(ui::icon(
                if remote {
                    IconName::Globe
                } else {
                    IconName::Folder
                },
                if compact { 11. } else { 12. },
                if open { theme::BRAND_600 } else { theme::INK_3 },
            ))
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(ui::tb(
                        label,
                        if compact { 10.5 } else { 11. },
                        fg,
                        ui::ui_semibold(),
                    )),
            )
            .child(ui::icon(
                IconName::ChevronDown,
                10.,
                if open { theme::BRAND_600 } else { theme::INK_4 },
            ))
            .on_click(cx.listener(|this, _, _, cx| {
                this.chat_bind_menu_open = !this.chat_bind_menu_open;
                // 工作区的下拉与「+」的下拉都在输入框上方：开一个就收起另一个。
                this.chat_tray = None;
                this.chat_more_menu_open = false;
                this.more_menu_open = false;
                this.project_menu = None;
                this.theme_menu_open = false;
                cx.notify();
            }))
            .into_any_element(),
    )
}

fn render_context_row(
    app: &App,
    usage: &ContextUsage,
    compact: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    // 左下角先摆工作区入口（未归入项目的对话写「选择工作区」/ 临时工作区，已归入的
    // 写项目名，见 `workspace_chip`）。
    let workspace = workspace_chip(app, compact, cx);
    // 外部 CLI 智能体：用量报回来了、窗口也知道时，和内置模型同一行（左边缓存命中
    // + 占比圆圈，右边模型 chip）；报不回来（别的 CLI 不报、或清单里查不到窗口）就
    // 只说清楚由它自己管上下文。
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
            let (note, ring) = if usage.total > 0 {
                (
                    cache_label_text(usage),
                    Some(context_ring_button(app, usage, compact, cx)),
                )
            } else {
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
                (text, None)
            };
            return context_row(
                workspace,
                Some(context_note(note, compact)),
                output_speed_chip(app, compact),
                ring,
                model_chip,
            );
        }
    }
    // 内置模型：左下角并排是工作区入口（未绑定项目的对话）+ 缓存命中率（挤了先
    // 截断）+ 输出速度（正在吐字时）+ 占比圆圈（点圆圈展开统计面板，开在输入框
    // 上方），右下角是模型下拉。
    context_row(
        workspace,
        Some(context_note(cache_label_text(usage), compact)),
        output_speed_chip(app, compact),
        Some(context_ring_button(app, usage, compact, cx)),
        model_picker_chip(app, compact, cx),
    )
}

/// 「缓存命中 63.2%」这句：命中率还没算出来时是「缓存命中 —」。一位小数，否则
/// 99.6% 会显示成「100%」，看着像是没命中率可言。
fn cache_label_text(usage: &ContextUsage) -> String {
    match usage.cache_hit {
        Some(rate) => crate::trf!(
            "缓存命中 {}",
            "Cache hit {}",
            chat::format_percent_tenth(rate)
        ),
        None => crate::trf!("缓存命中 —", "Cache hit —"),
    }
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
                chat::format_percent_tenth(rate),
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
    // 调用轮数 + 累计 token + 缓存命中率：累计按主流 AI 软件的统计口径摆在面板上
    // （总量 + 输入 / 输出的拆开）。累计是每次调用的输入各算一遍再加起来，和下面
    // 那行「上下文 已用」（最近一次请求的体积）不是一回事，悬停提示里说明白。
    let cumulative = if stats.total_tokens > 0 {
        stats.total_tokens
    } else {
        stats.prompt_tokens.saturating_add(stats.completion_tokens)
    };
    let total_hint: SharedString = crate::trf!(
        "一共 {} 次模型调用，输入累加 {} tokens（其中缓存 {}）、输出 {} tokens。\
         输入是每次调用各算一遍再相加，不占上下文窗口",
        "{} model calls; prompt totals {} tokens ({} cached), completion {} tokens. \
         The prompt total adds up every call and does not fill the context window",
        stats.model_calls,
        chat::format_token_count(stats.prompt_tokens),
        chat::format_token_count(stats.cached_tokens),
        chat::format_token_count(stats.completion_tokens)
    )
    .into();
    panel = panel.child(
        h_flex()
            .w_full()
            .gap(px(10.))
            .items_center()
            .flex_wrap()
            .child(
                div()
                    .id(if compact {
                        "compact-chat-stats-rounds"
                    } else {
                        "chat-stats-rounds"
                    })
                    .child(ui::t(
                        crate::trf!("调用轮数 {}", "Rounds {}", stats.model_calls),
                        10.,
                        theme::INK_2,
                    )),
            )
            .child(
                div()
                    .id(if compact {
                        "compact-chat-stats-total"
                    } else {
                        "chat-stats-total"
                    })
                    .child(ui::t(
                        crate::trf!(
                            "累计 {} tokens（输入 {} / 输出 {}）",
                            "Total {} tokens (input {} / output {})",
                            chat::format_token_count(cumulative),
                            chat::format_token_count(stats.prompt_tokens),
                            chat::format_token_count(stats.completion_tokens)
                        ),
                        10.,
                        theme::INK_2,
                    ))
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(total_hint.clone())
                            .build(window, cx)
                    }),
            )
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
    // 圆环显示的是提供方为最近一次请求数出来的输入 token，也就是模型真正收到的
    // 那份请求的体积；压缩发生时说明这一轮发出去的是压缩后的版本。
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

// -------------------------------------------------------------------------
// 输入框里的选择器（权限 / 模式 / 技能 / 连接 / 需求 / 协作）
// -------------------------------------------------------------------------

/// 输入框里那一排选择器：权限 / 模式 / 技能 / 连接 / 需求 / 协作。
///
/// 每一格都是下拉，文字不超过 3 个字（当前选了什么、勾了几项收在角标和下拉里）。
/// 这一排原来在输入框外面单独占一行，现在收进输入框，输入框上方不再多一块高度。
fn composer_chips(app: &App, compact: bool, cx: &mut Context<App>) -> AnyElement {
    h_flex()
        .w_full()
        .gap(px(4.))
        .items_center()
        .flex_wrap()
        .child(attach_plus_button(app, compact, cx))
        .child(permission_chip(app, compact, cx))
        .child(mode_chip(app, compact, cx))
        .child(skills_chip(app, compact, cx))
        .child(connector_chip(app, compact, cx))
        .child(items_chip(app, compact, cx))
        .child(collab_chip(app, compact, cx))
        .into_any_element()
}

/// 输入框左下角的「+」：点开选图片 / 选文件 / 选文件夹（文件夹就是给这条对话选
/// 工作区，见 `ChatTray::Attach`）。展开时整枚提亮成主色。
pub(crate) fn attach_plus_button(app: &App, compact: bool, cx: &mut Context<App>) -> AnyElement {
    let open = app.chat_tray == Some(ChatTray::Attach);
    ui::h_flex()
        .id("chat-attach-trigger")
        .size(px(if compact { 22. } else { 24. }))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(px(7.))
        .border_1()
        .border_color(c(if open { theme::BRAND_600 } else { theme::LINE }))
        .bg(c(if open {
            theme::BRAND_50
        } else {
            theme::SURFACE_SOFT
        }))
        .cursor_pointer()
        .hover(|s| s.border_color(c(theme::BRAND)))
        .child(ui::icon(
            IconName::Plus,
            if compact { 11. } else { 12. },
            if open { theme::BRAND_600 } else { theme::INK_3 },
        ))
        .on_click(cx.listener(|this, _, _, cx| this.toggle_chat_tray(ChatTray::Attach, cx)))
        .into_any_element()
}

/// 图片附件：`size` 见方的圆角缩略图（读不到文件时留一块底色，不空着）。
fn attachment_thumb(attachment: &chat::Attachment, size: f32) -> AnyElement {
    div()
        .size(px(size))
        .flex_shrink_0()
        .rounded(px(8.))
        .overflow_hidden()
        .border_1()
        .border_color(c(theme::LINE_SOFT))
        .bg(c(theme::SURFACE_SOFT))
        .child(
            img(attachment.absolute_path())
                .size_full()
                .object_fit(ObjectFit::Cover),
        )
        .into_any_element()
}

/// 文件附件：图标（按类型上色，与文件树同一张表）+ 文件名 + 大小。
///
/// `state` 是传到远端主机的进度（`(文字, 颜色)`）：在传 / 失败时那一行换成它，
/// 已经发出去的消息里没有进度（`None`）。
fn attachment_file_body(
    attachment: &chat::Attachment,
    compact: bool,
    state: Option<&(String, u32)>,
) -> AnyElement {
    let line = match state {
        Some((label, color)) => (label.clone(), *color),
        None => (
            chat::attachments::format_size(attachment.size),
            theme::INK_4,
        ),
    };
    h_flex()
        .min_w_0()
        .gap(px(6.))
        .items_center()
        .child(crate::ui::file_icon::element(&attachment.name, 14.))
        .child(
            v_flex()
                .min_w_0()
                .gap(px(0.))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(ui::t(
                            attachment.name.clone(),
                            if compact { 10.5 } else { 11. },
                            theme::INK,
                        )),
                )
                .child(ui::t(line.0, 9.5, line.1)),
        )
        .into_any_element()
}

/// 附件条上一枚附件传到远端主机的进度：「上传中…」/「上传失败」（本地对话、已经
/// 传完的都是 `None`）。
fn attachment_upload_state(app: &App, attachment: &chat::Attachment) -> Option<(String, u32)> {
    match app.attachment_upload(&attachment.id) {
        Some(crate::app::AttachmentUpload::Pending) => Some((
            crate::ui::i18n::tr("上传中…", "Uploading…").to_string(),
            theme::BRAND_600,
        )),
        Some(crate::app::AttachmentUpload::Failed(_)) => Some((
            crate::ui::i18n::tr("上传失败", "Upload failed").to_string(),
            theme::RED_INK,
        )),
        None => None,
    }
}

/// 传失败了就把原因挂成 tooltip（省略号截断之外还能看到到底哪里出错）。
fn upload_failure_hint(app: &App, attachment: &chat::Attachment) -> Option<String> {
    match app.attachment_upload(&attachment.id) {
        Some(crate::app::AttachmentUpload::Failed(reason)) => Some(reason.clone()),
        _ => None,
    }
}

/// 输入框里的附件条（还没发出去的那几个）：图片是缩略图、文件是名字 + 大小，右上角
/// 「×」取下来（磁盘上那份拷贝一并删掉）。一个附件都没有就不画这一条。
pub(crate) fn attachment_strip(app: &App, compact: bool, cx: &mut Context<App>) -> Option<AnyElement> {
    let attachments = app.pending_attachments();
    if attachments.is_empty() {
        return None;
    }
    let mut row = h_flex()
        .id("chat-attachment-strip")
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(px(6.))
        .px(px(2.))
        .pt(px(2.));
    for attachment in attachments {
        row = row.child(composer_attachment_item(app, attachment, compact, cx));
    }
    Some(row.into_any_element())
}

/// 输入框附件条里的一枚：带上「×」取下来。远端开发的对话里还带着「上传中… /
/// 上传失败」的状态（失败原因挂在 tooltip 上）。
fn composer_attachment_item(
    app: &App,
    attachment: &chat::Attachment,
    compact: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    let id = attachment.id.clone();
    let state = attachment_upload_state(app, attachment);
    let failure = upload_failure_hint(app, attachment);
    let remove = div()
        .id(SharedString::from(format!("att-remove-{}", attachment.id)))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .size(px(15.))
        .rounded(px(8.))
        .bg(c(theme::INK_3))
        .cursor_pointer()
        .hover(|s| s.bg(c(theme::RED)))
        .child(ui::icon(IconName::X, 9., theme::SURFACE))
        .on_click(cx.listener(move |this, _, _, cx| this.remove_chat_attachment(&id, cx)));
    if attachment.is_image() {
        let size = if compact { 52. } else { 64. };
        let mut card = div()
            .id(SharedString::from(format!("att-chip-{}", attachment.id)))
            .relative()
            .flex_shrink_0()
            .child(attachment_thumb(attachment, size))
            .child(div().absolute().top(px(3.)).right(px(3.)).child(remove));
        // 图片没地方写字：进度压一条小标签在缩略图下沿（底色用 SURFACE，明暗两套都看得清）。
        if let Some((label, color)) = state {
            card = card.child(
                div()
                    .absolute()
                    .left(px(0.))
                    .right(px(0.))
                    .bottom(px(0.))
                    .flex()
                    .justify_center()
                    .pb(px(3.))
                    .child(
                        div()
                            .px(px(4.))
                            .py(px(1.))
                            .rounded(px(4.))
                            .bg(c(theme::SURFACE))
                            .border_1()
                            .border_color(c(theme::LINE))
                            .child(ui::t(label, 8.5, color)),
                    ),
            );
        }
        if let Some(reason) = failure {
            card = card.tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(SharedString::from(reason.clone()))
                    .build(window, cx)
            });
        }
        card.into_any_element()
    } else {
        let mut chip = h_flex()
            .id(SharedString::from(format!("att-chip-{}", attachment.id)))
            .h(px(if compact { 32. } else { 36. }))
            .max_w(px(if compact { 160. } else { 212. }))
            .flex_shrink_0()
            .px(px(8.))
            .gap(px(6.))
            .items_center()
            .rounded(px(8.))
            .border_1()
            .border_color(c(match &state {
                Some((_, color)) => *color,
                None => theme::LINE,
            }))
            .bg(c(theme::SURFACE_SOFT))
            .child(attachment_file_body(attachment, compact, state.as_ref()))
            .child(remove);
        if let Some(reason) = failure {
            chip = chip.tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(SharedString::from(reason.clone()))
                    .build(window, cx)
            });
        }
        chip.into_any_element()
    }
}

/// 对话里已发出去的一条消息带的附件：图片 72px 缩略图、文件一条名字 + 大小，
/// 都靠右排在气泡上方（窄栏里缩到 56px）。
fn message_attachments_row(attachments: &[chat::Attachment], compact: bool) -> AnyElement {
    let size = if compact { 56. } else { 72. };
    let mut row = h_flex()
        .w_full()
        .flex_wrap()
        .justify_end()
        .items_center()
        .gap(px(6.))
        .max_w(px(if compact { 232. } else { 480. }));
    for attachment in attachments {
        if attachment.is_image() {
            row = row.child(attachment_thumb(attachment, size));
        } else {
            row = row.child(
                h_flex()
                    .h(px(if compact { 32. } else { 36. }))
                    .max_w(px(if compact { 180. } else { 212. }))
                    .px(px(8.))
                    .gap(px(6.))
                    .items_center()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(c(theme::LINE))
                    .bg(c(theme::SURFACE_SOFT))
                    .child(attachment_file_body(attachment, compact, None)),
            );
        }
    }
    row.into_any_element()
}

/// 拖到输入框上时的那句提示：这次拖的是几张图片 / 几个文件 / 几个文件夹。
fn drop_hint_text(drop: &crate::app::DropSummary) -> String {
    let mut parts: Vec<String> = Vec::new();
    if drop.images > 0 {
        parts.push(crate::trf!("{} 张图片", "{} images", drop.images));
    }
    if drop.files > 0 {
        parts.push(crate::trf!("{} 个文件", "{} files", drop.files));
    }
    if drop.dirs > 0 {
        parts.push(crate::trf!(
            "{} 个文件夹（当工作区）",
            "{} folders (as workspace)",
            drop.dirs
        ));
    }
    if parts.is_empty() {
        crate::ui::i18n::tr("松开即可添加", "Drop to attach").to_string()
    } else {
        crate::trf!("松开即可添加：{}", "Drop to attach: {}", parts.join("、"))
    }
}

/// 输入框上「拖文件进来」的落点：整块框变成落点（虚线主色边框 + 主色浅底），松手
/// 加进来，拖出去或松手就清掉高亮。
pub(crate) fn drop_target_hint(drop: &crate::app::DropSummary) -> AnyElement {
    v_flex()
        .w_full()
        .items_center()
        .justify_center()
        .py(px(16.))
        .gap(px(4.))
        .child(
            h_flex()
                .gap(px(8.))
                .items_center()
                .child(ui::icon(IconName::ArrowDown, 14., theme::BRAND_600))
                .child(ui::tb(
                    drop_hint_text(drop),
                    12.,
                    theme::BRAND_600,
                    ui::ui_semibold(),
                )),
        )
        .child(ui::t(
            crate::ui::i18n::tr(
                "文件夹拖进来就是给这条对话选工作区",
                "A dropped folder becomes this chat's workspace",
            ),
            10.5,
            theme::INK_3,
        ))
        .into_any_element()
}

/// chip 左侧那一格：多数是图标，智能体 / 员工是它自己的头像（首字 + 配色）。
enum ChipLead {
    Icon(IconName),
    Avatar(String, u32),
}

/// 选择器 chip 的默认配色：`open` 是下拉正展开，`on` 是这一项有值（开了某个连接器 /
/// 挂了技能 / 勾了需求）；都没沾上整枚灰下去。
fn chip_look(open: bool, on: bool) -> (u32, u32, u32) {
    if open {
        (theme::BRAND_600, theme::BRAND_50, theme::BRAND_600)
    } else if on {
        (theme::LINE, theme::SURFACE_SOFT, theme::INK_2)
    } else {
        (theme::LINE, theme::SURFACE_SOFT, theme::INK_4)
    }
}

/// 输入框里的一格选择器：左侧图标（或头像）+ 不超过 3 个字的短标签 + 可选数字角标
/// + ▾。角标只画数字，具体是什么写在展开的下拉里。
fn composer_chip(
    id: &'static str,
    lead: ChipLead,
    label: &str,
    badge: Option<usize>,
    look: (u32, u32, u32),
    compact: bool,
    cx: &mut Context<App>,
    on_click: impl Fn(&mut App, &mut Window, &mut Context<App>) + 'static,
) -> AnyElement {
    let (border, bg, fg) = look;
    let lead: AnyElement = match lead {
        ChipLead::Icon(icon) => {
            ui::icon(icon, if compact { 11. } else { 12. }, fg).into_any_element()
        }
        ChipLead::Avatar(glyph, hue) => {
            ui::avatar(SharedString::from(glyph), 16., hue, theme::SURFACE).into_any_element()
        }
    };
    ui::h_flex()
        .id(id)
        .h(px(if compact { 22. } else { 24. }))
        .px(px(6.))
        .gap(px(4.))
        .items_center()
        .flex_shrink_0()
        .rounded(px(7.))
        .border_1()
        .border_color(c(border))
        .bg(c(bg))
        .cursor_pointer()
        .hover(|s| s.border_color(c(theme::BRAND)))
        .child(lead)
        .child(ui::t(
            label.to_string(),
            if compact { 10. } else { 10.5 },
            fg,
        ))
        .when_some(badge, |s, count| {
            s.child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(px(14.))
                    .min_w(px(14.))
                    .px(px(3.))
                    .rounded(px(4.))
                    .bg(c(theme::SURFACE))
                    .child(ui::t(count.to_string(), 9.5, theme::INK_3)),
            )
        })
        .child(ui::icon(IconName::ChevronDown, 9., theme::INK_4))
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        .into_any_element()
}

/// 「权限」下拉：标签是当前生效权限的短名（只读 / 询问 / 自动 / 完全，都是两个字），
/// 完整名字与说明在展开的面板里（`ChatTray::Permission`）。
fn permission_chip(app: &App, compact: bool, cx: &mut Context<App>) -> AnyElement {
    let permission = app
        .active_conversation()
        .map(|conv| conv.permission.effective(conv.mode))
        .unwrap_or_default();
    let open = app.chat_tray == Some(ChatTray::Permission);
    let (_, _, icon) = permission_style(permission);
    composer_chip(
        "chat-permission-trigger",
        ChipLead::Icon(icon),
        permission.short_label(),
        None,
        chip_look(open, true),
        compact,
        cx,
        |this, _, cx| this.toggle_chat_tray(ChatTray::Permission, cx),
    )
}

/// 「模式」下拉：标签是这条对话的模式短名（问答 / 编辑 / 规划 / 调试）。
fn mode_chip(app: &App, compact: bool, cx: &mut Context<App>) -> AnyElement {
    let mode = app
        .active_conversation()
        .map(|conv| conv.mode)
        .unwrap_or_default();
    let open = app.chat_tray == Some(ChatTray::Mode);
    let (_, _, icon) = mode_style(mode);
    composer_chip(
        "chat-mode-trigger",
        ChipLead::Icon(icon),
        mode.label(),
        None,
        chip_look(open, true),
        compact,
        cx,
        |this, _, cx| this.toggle_chat_tray(ChatTray::Mode, cx),
    )
}

/// 「需求」下拉：角标是已勾几项（没勾时是这条对话记下的未完成条目数 —— 面板默认
/// 显示「本对话」，角标跟着它走），点开是勾选面板（见 `render_tray` 的
/// `ChatTray::Items`）。勾上了整枚提亮成主色。
fn items_chip(app: &App, compact: bool, cx: &mut Context<App>) -> AnyElement {
    let picked = app
        .active_conversation()
        .map(|conv| conv.picked_items.len())
        .unwrap_or(0);
    let open_count = app
        .active_chat_items_project()
        .and_then(|(conversation_id, key)| {
            app.chat
                .project(&key)
                .map(|project| project.open_item_count_in_conversation(&conversation_id))
        })
        .unwrap_or(0);
    let open = app.chat_tray == Some(ChatTray::Items);
    let look = if picked > 0 {
        (theme::BRAND, theme::BRAND_50, theme::BRAND_600)
    } else {
        chip_look(open, open_count > 0)
    };
    let badge = if picked > 0 { Some(picked) } else { Some(open_count) };
    composer_chip(
        "chat-items-trigger",
        ChipLead::Icon(IconName::ListTodo),
        crate::ui::i18n::tr("需求", "Items"),
        badge,
        look,
        compact,
        cx,
        |this, _, cx| this.toggle_item_tray(cx),
    )
}

/// 「技能」下拉：角标是这条对话挂了几项技能，点开列出全局技能库（`~/.aiapp/skills/`）
/// 里扫出来的技能，点一下勾上、再点取消。
///
/// 能力（创意设计 / 代码编辑 / 普通）只在开新对话时选（见 [`capability_cards`]），
/// 对话里不再提供切换；想换工作面就新开一条对话。
fn skills_chip(app: &App, compact: bool, cx: &mut Context<App>) -> AnyElement {
    let Some(conv) = app.active_conversation() else {
        return div().into_any_element();
    };
    let active = conv.effective_skills_in(app.skill_project_key().as_deref());
    let open = app.chat_tray == Some(ChatTray::Skill);
    let count = active.len();
    composer_chip(
        "chat-skills-trigger",
        ChipLead::Icon(IconName::Sparkles),
        crate::ui::i18n::tr("技能", "Skill"),
        (count > 0).then_some(count),
        chip_look(open, count > 0),
        compact,
        cx,
        |this, _, cx| this.toggle_chat_tray(ChatTray::Skill, cx),
    )
}

/// 员工单聊 / 员工群聊：chip 的头像是这位员工（群聊是「群」字），标签「单聊」/
/// 「群聊」+ 群人数角标；点开的是成员面板——群聊里可以拉人、移出成员，单聊里可以
/// 把这位员工拉去建群。
fn team_chat_chip(
    conversation_id: &str,
    kind: &chat::TeamChatKind,
    roster: &[chat::TeamMember],
    open: bool,
    compact: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    let (lead, label, badge) = match kind {
        chat::TeamChatKind::Direct { member } => match chat::member_of(roster, member) {
            Some(member) => (
                ChipLead::Avatar(member.initial().to_string(), member.hue),
                crate::ui::i18n::tr("单聊", "Direct"),
                None,
            ),
            None => (
                ChipLead::Icon(IconName::MessageSquare),
                crate::ui::i18n::tr("单聊", "Direct"),
                None,
            ),
        },
        chat::TeamChatKind::Group { members } => (
            ChipLead::Icon(IconName::Users),
            crate::ui::i18n::tr("群聊", "Group"),
            (!members.is_empty()).then_some(members.len()),
        ),
        chat::TeamChatKind::Agent => (
            ChipLead::Icon(IconName::MessageSquare),
            crate::ui::i18n::tr("协作", "Team"),
            None,
        ),
    };
    let conversation_id = conversation_id.to_string();
    composer_chip(
        "chat-team-chat-chip",
        lead,
        label,
        badge,
        if open {
            (theme::VIOLET, theme::VIOLET_50, theme::VIOLET)
        } else {
            (theme::VIOLET, theme::SURFACE_SOFT, theme::VIOLET)
        },
        compact,
        cx,
        move |this, _, cx| {
            if conversation_id.is_empty() {
                return;
            }
            this.toggle_chat_tray(ChatTray::Team, cx);
        },
    )
}

/// 「协作」下拉：智能体与协作成员合在这一格 —— 点开先是这条对话的协作成员（点名
/// 一两位跟着干活），下面一节是这条对话用哪个智能体（`ChatTray::Team`）。
///
/// 头像是当前智能体（内置通用助手 / 自定义档案 / 外部 CLI），角标是点名的成员数；
/// 员工单聊 / 群聊换成那位员工 / 群聊（见 [`team_chat_chip`]）。
fn collab_chip(app: &App, compact: bool, cx: &mut Context<App>) -> AnyElement {
    let conversation_id = app.chat.active_conversation.clone().unwrap_or_default();
    let open = app.chat_tray == Some(ChatTray::Team);
    let kind = app
        .chat
        .conversation(&conversation_id)
        .map(|conv| conv.kind.clone())
        .unwrap_or(chat::TeamChatKind::Agent);
    if !kind.is_agent() {
        let roster = app.roster_of_conversation(&conversation_id).to_vec();
        return team_chat_chip(&conversation_id, &kind, &roster, open, compact, cx);
    }

    let agent = app.effective_agent(&conversation_id);
    let glyph = agent.initial();
    let picked: usize = app.team_picked(&conversation_id).len();
    let forced = app.prefs.mode.forces_team_collab();
    let available = app.team_collab_available(&conversation_id);
    let on = app.team_collab_on(&conversation_id) && available;
    // 团队模式是全员参与，没有「点名几位」这回事：角标只在按对话点名时出现。
    let badge = if !forced && on && picked > 0 {
        Some(picked)
    } else {
        None
    };
    let look = if open {
        (theme::VIOLET, theme::VIOLET_50, theme::VIOLET)
    } else if on {
        (theme::VIOLET, theme::VIOLET_50, theme::VIOLET)
    } else {
        (theme::LINE, theme::SURFACE_SOFT, if available { theme::INK_2 } else { theme::INK_4 })
    };
    composer_chip(
        "chat-team-collab-trigger",
        ChipLead::Avatar(glyph, agent.hue),
        crate::ui::i18n::tr("协作", "Team"),
        badge,
        look,
        compact,
        cx,
        move |this, _, cx| {
            if conversation_id.is_empty() {
                return;
            }
            // 一位员工都没启用就没有人能协作：指路到项目的 AI 团队页，而不是弹一个
            // 点不出结果的下拉。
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
        },
    )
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

/// 输入框「+」下拉里的一行：左边一枚图标格，右边标题 + 一句说明。
fn attach_menu_row(
    id: &'static str,
    icon: IconName,
    title: &'static str,
    desc: &'static str,
    cx: &mut Context<App>,
    on_click: impl Fn(&mut App, &mut Window, &mut Context<App>) + 'static,
) -> AnyElement {
    ui::h_flex()
        .id(id)
        .w_full()
        .px(px(7.))
        .py(px(6.))
        .gap(px(9.))
        .items_center()
        .flex_shrink_0()
        .rounded(px(7.))
        .cursor_pointer()
        .hover(|s| s.bg(c(theme::SURFACE)))
        .child(
            div()
                .size(px(26.))
                .flex_shrink_0()
                .rounded(px(8.))
                .border_1()
                .border_color(c(theme::LINE_SOFT))
                .bg(c(theme::SURFACE))
                .flex()
                .items_center()
                .justify_center()
                .child(ui::icon(icon, 13., theme::INK_3)),
        )
        .child(
            v_flex()
                .min_w_0()
                .gap(px(1.))
                .child(ui::t(title, 12., theme::INK))
                .child(ui::t(desc, 10., theme::INK_4)),
        )
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        .into_any_element()
}

pub(crate) fn render_tray(
    app: &App,
    window: &Window,
    compact: bool,
    cx: &mut Context<App>,
) -> Option<AnyElement> {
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
        // 输入框左下角「+」的下拉：选图片 / 选文件 / 选文件夹（文件夹＝选工作区）。
        ChatTray::Attach => {
            card = card.child(
                div()
                    .px(px(6.))
                    .pt(px(2.))
                    .pb(px(4.))
                    .child(ui::eyebrow(
                        crate::ui::i18n::tr("添加到这条消息", "Add to this message"),
                        theme::INK_4,
                    )),
            );
            card = card
                .child(attach_menu_row(
                    "attach-pick-image",
                    IconName::Image,
                    crate::ui::i18n::tr("选择图片…", "Choose images…"),
                    crate::ui::i18n::tr("从电脑里选图片，可多选", "Pick images, multiple allowed"),
                    cx,
                    |this, window, cx| {
                        this.chat_tray = None;
                        this.choose_chat_attachments_dialog(true, window, cx);
                    },
                ))
                .child(attach_menu_row(
                    "attach-pick-file",
                    IconName::Paperclip,
                    crate::ui::i18n::tr("选择文件…", "Choose files…"),
                    crate::ui::i18n::tr("文档、日志、代码，可多选", "Documents, logs, code, multiple allowed"),
                    cx,
                    |this, window, cx| {
                        this.chat_tray = None;
                        this.choose_chat_attachments_dialog(false, window, cx);
                    },
                ))
                .child(ui::hline(theme::LINE_SOFT))
                .child(attach_menu_row(
                    "attach-pick-folder",
                    IconName::Folder,
                    crate::ui::i18n::tr("选择文件夹…", "Choose folder…"),
                    crate::ui::i18n::tr(
                        "当作这条对话的工作区",
                        "Use it as this chat's workspace",
                    ),
                    cx,
                    |this, window, cx| {
                        this.chat_tray = None;
                        this.choose_conversation_workspace_dialog(window, cx);
                    },
                ));
        }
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
            // 范围：本对话（默认，只看这条对话记下的条目）/ 本项目（含项目详情里建的）。
            let conversation_id = app.chat.active_conversation.clone().unwrap_or_default();
            let scope = app.item_tray_scope;
            let conversation_count = project.open_item_count_in_conversation(&conversation_id);
            let project_count = project.open_item_count();
            let mut scope_row = h_flex().w_full().gap(px(6.)).items_center().px(px(6.)).pb(px(4.));
            for (index, (option, label)) in [
                (
                    ItemTrayScope::Conversation,
                    crate::trf!("本对话 · {n}", "This chat · {n}", n = conversation_count),
                ),
                (
                    ItemTrayScope::Project,
                    crate::trf!("本项目 · {n}", "This project · {n}", n = project_count),
                ),
            ]
            .into_iter()
            .enumerate()
            {
                let on = scope == option;
                scope_row = scope_row.child(
                    ui::h_flex()
                        .id(("chat-item-scope", index))
                        .h(px(22.))
                        .px(px(9.))
                        .items_center()
                        .rounded(px(7.))
                        .border_1()
                        .border_color(c(if on { theme::BRAND_600 } else { theme::LINE }))
                        .bg(c(if on { theme::BRAND_50 } else { theme::SURFACE }))
                        .cursor_pointer()
                        .hover(|s| s.border_color(c(theme::BRAND_600)))
                        .child(ui::tb(
                            label,
                            10.5,
                            if on { theme::BRAND_600 } else { theme::INK_2 },
                            if on { ui::ui_semibold() } else { ui::ui_medium() },
                        ))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_item_tray_scope(option, cx);
                        })),
                );
            }
            card = card.child(scope_row);
            let in_scope = |origin: &Option<String>| match scope {
                ItemTrayScope::Conversation => origin.as_deref() == Some(conversation_id.as_str()),
                ItemTrayScope::Project => true,
            };
            // 「本项目」里来自别的对话的条目标一句来源，便于分清哪些是哪条对话记的。
            let origin_label = |origin: &Option<String>| -> Option<String> {
                if scope != ItemTrayScope::Project {
                    return None;
                }
                let id = origin.as_deref()?;
                if id == conversation_id {
                    return None;
                }
                let title = app
                    .chat
                    .conversation(id)
                    .map(|conv| conv.title.trim().to_string())
                    .filter(|title| !title.is_empty())
                    .unwrap_or_else(|| {
                        crate::ui::i18n::tr("未命名对话", "Untitled chat").to_string()
                    });
                let short = chat::truncate_item_text(&title, 14);
                Some(crate::trf!("来自「{title}」", "from \"{title}\"", title = short))
            };
            let mut requirements: Vec<chat::ProjectRequirement> = project
                .requirements
                .iter()
                .filter(|req| in_scope(&req.conversation_id))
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
                .filter(|todo| !todo.done && in_scope(&todo.conversation_id))
                .take(20)
                .cloned()
                .collect();
            if requirements.is_empty() && todos.is_empty() {
                card = card.child(div().px(px(7.)).py(px(6.)).child(ui::t(
                    match scope {
                        ItemTrayScope::Conversation => crate::ui::i18n::tr(
                            "这条对话还没记下需求与待办：让 AI 把要跟进的事项记下来，或切到「本项目」看项目里的全部条目。",
                            "Nothing noted in this chat yet: ask the AI to record follow-ups, or switch to This project to see everything in the project.",
                        ),
                        ItemTrayScope::Project => crate::ui::i18n::tr(
                            "这个项目还没有未完成的需求与待办：在「项目详情 → 需求与待办」里新建，或让 AI 记下来。",
                            "No open requirements or to-dos in this project yet: add them under Project → Requirements & to-dos, or ask the AI to note them.",
                        ),
                    },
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
                let mut meta = crate::trf!(
                    "优先级 {priority} · {creator} · {time}",
                    "Priority {priority} · {creator} · {time}",
                    priority = req.priority.label(),
                    creator = creator,
                    time = chat::format_relative(req.created_at, now)
                );
                if let Some(origin) = origin_label(&req.conversation_id) {
                    meta = format!("{meta} · {origin}");
                }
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
                let mut sub = todo
                    .requirement_id
                    .as_deref()
                    .and_then(|req_id| project.requirement(req_id))
                    .map(|req| {
                        crate::trf!("关联需求：{title}", "Under: {title}", title = req.title.clone())
                    })
                    .unwrap_or_default();
                if let Some(origin) = origin_label(&todo.conversation_id) {
                    sub = if sub.is_empty() {
                        origin
                    } else {
                        format!("{sub} · {origin}")
                    };
                }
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

            // 智能体一节：智能体与协作合在同一个下拉里（「协作」），下面是这条对话由
            // 哪个智能体落地执行（内置通用助手 / 自定义档案 / 外部 CLI）。
            card = card.child(ui::hline(theme::LINE_SOFT));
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
    }

    // 「+」的下拉：一小块窄菜单，贴在输入框左边（与「+」对齐），不占满整行宽度。
    if matches!(tray, ChatTray::Attach) {
        let width = if compact { 236. } else { 258. };
        return Some(
            h_flex()
                .w_full()
                .child(div().id("chat-attach-tray").w(px(width)).child(card))
                .into_any_element(),
        );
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

    // 需求与待办 / 协作：条目一多，这盘下拉会把输入框整块顶上去（一屏全是列表）。
    // 这里限高并自己滚动，高度按窗口高度取（窗口小也不会吃掉输入框）。
    if matches!(tray, ChatTray::Items | ChatTray::Team) {
        let max_h = (window.bounds().size.height.as_f32() * 0.42).clamp(160., 400.);
        return Some(
            div()
                .id("chat-tray-scroll")
                .w_full()
                .max_h(px(max_h))
                .overflow_y_scroll()
                .child(card)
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

/// 「连接」下拉：角标是这条对话开了几个连接器，展开后每行一个开关
/// （`ChatTray::Connector`）。
fn connector_chip(app: &App, compact: bool, cx: &mut Context<App>) -> AnyElement {
    let Some(conv) = app.active_conversation() else {
        return div().into_any_element();
    };
    let count = conv.effective_connectors().len();
    let open = app.chat_tray == Some(ChatTray::Connector);
    composer_chip(
        "chat-connector-trigger",
        ChipLead::Icon(IconName::Plug),
        crate::ui::i18n::tr("连接", "Conn"),
        (count > 0).then_some(count),
        chip_look(open, count > 0),
        compact,
        cx,
        |this, _, cx| this.toggle_chat_tray(ChatTray::Connector, cx),
    )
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
            // 只带附件也能发：空文本有没有东西可发由 `send_ai_message` 判断。
            if text.trim().is_empty() && this.pending_attachments().is_empty() {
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
    // 输入框底部那一行：左边是缓存命中率（挤了先截断）+ 上下文占比圆圈，
    // 右下角是模型下拉（「选择元素」不在这里，它在页头右上角）。
    let meta_row = render_context_row(app, usage, compact, cx);
    // 输入框里的附件条（还没发出去的那几个）：拖拽落点提示开着时先不画。
    let attachments_strip = if app.chat_drop.is_some() {
        None
    } else {
        attachment_strip(app, compact, cx)
    };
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
                // 文件拖到输入框上：整块框变成落点（虚线主色边框 + 主色浅底 + 松开
                // 提示）；松手走 `drop_paths_on_composer`，拖出窗口由 `on_file_drop_exit`
                // 收掉高亮。`on_drag_move` 不带指针位置判定，这里自己比 bounds。
                .when(app.chat_drop.is_some(), |s| {
                    s.border_dashed()
                        .border_color(c(theme::BRAND))
                        .bg(c(theme::BRAND_50))
                })
                .on_drop::<ExternalPaths>(cx.listener(
                    |this, paths: &ExternalPaths, window, cx| {
                        this.drop_paths_on_composer(paths.paths(), window, cx);
                    },
                ))
                .on_drag_move::<ExternalPaths>(cx.listener(
                    |this, ev: &DragMoveEvent<ExternalPaths>, _window, cx| {
                        let summary = if ev.bounds.contains(&ev.event.position) {
                            ev.dragged_item()
                                .downcast_ref::<ExternalPaths>()
                                .and_then(|paths| crate::app::drop_summary_of(paths.paths()))
                        } else {
                            None
                        };
                        if this.chat_drop != summary {
                            this.chat_drop = summary;
                            cx.notify();
                        }
                    },
                ))
                .on_file_drop_exit(cx.listener(|this, _: &FileDropEvent, _window, cx| {
                    if this.chat_drop.is_some() {
                        this.chat_drop = None;
                        cx.notify();
                    }
                }))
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
                .when_some(app.chat_drop, |s, drop| s.child(drop_target_hint(&drop)))
                .when_some(attachments_strip, |s, strip| s.child(strip))
                .when(app.chat_drop.is_none(), |s| {
                    s.child(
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
                })
                // 选择器收进输入框：权限 / 模式 / 技能 / 连接 / 需求 / 协作，一格一个
                // 下拉、文字不超过 3 个字（原来这一排在输入框外面单独占一行）。
                .when(app.chat_drop.is_none(), |s| {
                    s.child(composer_chips(app, compact, cx)).child(meta_row)
                }),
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

    /// 查找高亮只落在真正命中的那一段正文上：命中的那条改成原文 + 高亮，其余消息
    /// 照旧按 markdown 渲染，不然整条对话的标题 / 表格 / 加粗都会退化成符号。
    #[test]
    fn find_hits_only_mark_the_matching_message() {
        use super::has_find_hits;
        use crate::chat::{FindMatch, FindTarget};

        let matches = vec![
            FindMatch {
                message_index: 1,
                target: FindTarget::Text,
                range: 0..2,
            },
            FindMatch {
                message_index: 1,
                target: FindTarget::Round(0),
                range: 3..5,
            },
        ];
        assert!(has_find_hits(&matches, 1, FindTarget::Text));
        assert!(has_find_hits(&matches, 1, FindTarget::Round(0)));
        assert!(!has_find_hits(&matches, 1, FindTarget::Round(1)));
        assert!(!has_find_hits(&matches, 0, FindTarget::Text));
        assert!(!has_find_hits(&[], 1, FindTarget::Text));
    }
}
