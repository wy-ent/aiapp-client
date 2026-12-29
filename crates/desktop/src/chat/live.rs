//! Collapsible panel state, auto-scroll bookkeeping and streaming-reveal state
//! for the developer chat.
//!
//! The chat UI needs a few things that do not belong in the persisted store:
//!
//! * whether a "thinking" or tool-call preview panel is expanded,
//! * a scroll handle per conversation so the message list can auto-scroll
//!   while text is appended,
//! * the typewriter reveal state of the text that is still streaming in (the
//!   text itself lives in `App::chat_live`, shared with the agent task).
//!
//! They live in a thread-local registry keyed by conversation id so the chat
//! views can use them without threading extra fields through the root state.

use std::cell::RefCell;
use std::collections::HashMap;

use gpui_kit::assets::IconName;
use gpui_kit::base::SelectableText;
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::{h_flex, v_flex, Sizable};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::App;
use crate::chat::ToolTrace;
use crate::ui::theme;
use crate::ui::{self, c};

/// Maximum body height of an expanded thinking panel: it grows with the
/// reasoning text (one line → one line tall) and only scrolls once the text
/// exceeds 10 lines. 10 lines × 11px × 1.5 line-height = 165px.
const THINK_BODY_MAX_H: f32 = 165.;
/// Maximum body height of an expanded tool-call preview box, likewise sized
/// to the content up to 10 lines. 10 lines × 10.5px × 1.4 + 9 × 1px diff gap
/// ≈ 156px.
const TOOL_BODY_MAX_H: f32 = 156.;

/// Per-list "stay glued to the newest content" bookkeeping.
#[derive(Clone, Copy)]
struct FollowState {
    /// Whether new content should keep pulling the list to the bottom.
    following: bool,
    /// One-frame override set by [`pin_scroll`] / [`release_scroll`]. A click
    /// is handled before the next render, but the scroll geometry is still
    /// from the *last* frame at that point, so the click's intent has to win
    /// over the stale measurement for exactly one frame.
    override_follow: Option<bool>,
    /// Number of user messages seen so far. A new one re-enables following so
    /// sending a message always lands on the newest turn.
    revision: usize,
}

#[derive(Default)]
struct LiveState {
    /// Panel key -> expanded. Missing entries are treated as collapsed.
    panels: HashMap<String, bool>,
    /// Panel key -> which option a multi-way tab strip shows (the composer
    /// status panel has three tabs, which one on/off flag cannot express).
    /// Missing entries fall back to the caller's own default.
    choices: HashMap<String, String>,
    /// Message key -> how many extra (older) rounds the user asked to show
    /// beyond the newest `VISIBLE_ROUNDS` of that reply. See [`extra_rounds`]
    /// and [`reveal_earlier_rounds`].
    extra_rounds: HashMap<String, usize>,
    /// Conversation id -> scroll handle of its message list.
    scroll: HashMap<String, ScrollHandle>,
    /// Panel scroll key -> scroll handle of its inner fixed-height body.
    panel_scroll: HashMap<String, ScrollHandle>,
    /// Message-list scroll key -> follow-to-bottom bookkeeping.
    follow: HashMap<String, FollowState>,
    /// Copy chip that was just clicked, keyed by the chip's id. The chip shows
    /// "已复制" while this matches, so a click gives visible feedback.
    copied_chip: Option<String>,
    /// Bumped on every click so a stale flash timer cannot clear a newer click.
    copied_seq: u64,
}

/// Cap on the remembered panel open/closed states. The map is keyed by
/// conversation + message + round and used to grow forever: a transcript with
/// thousands of tool panels left every one of them in it for the lifetime of
/// the process. Clearing wholesale once the cap is reached keeps it bounded
/// without per-entry bookkeeping (the only cost is losing a few remembered
/// toggles, which default back to their kind's default).
const MAX_PANEL_STATES: usize = 4096;

/// Cap on the cached inner scroll handles of expanded panels, for the same
/// reason: every panel the user ever expanded added an entry that was never
/// released.
const MAX_PANEL_SCROLLS: usize = 1024;

thread_local! {
    static STATE: RefCell<LiveState> = RefCell::new(LiveState::default());
}

fn with_state<R>(f: impl FnOnce(&mut LiveState) -> R) -> R {
    STATE.with(|state| f(&mut state.borrow_mut()))
}

// -------------------------------------------------------------------------
// Typewriter reveal
// -------------------------------------------------------------------------

/// Frame interval of the streaming reveal in milliseconds (~30 fps). Model
/// output arrives in bursts — some providers send a whole line per SSE event —
/// so the UI renders a growing prefix of the received text instead of letting
/// the reply jump a line at a time. 30 fps looks the same as 60 fps for a
/// typewriter and halves the repaint work while a turn streams.
pub const REVEAL_TICK_MS: u64 = 33;

/// Characters revealed on one frame: at least one, and a quarter of the
/// backlog so a large burst catches up within a few frames instead of lagging
/// far behind the network.
fn reveal_step(backlog: usize) -> usize {
    backlog.div_ceil(4).max(1)
}

/// How much of one streamed string is currently visible.
#[derive(Default)]
struct Typewriter {
    /// Characters shown so far.
    shown: usize,
    /// Characters received so far.
    received: usize,
    /// Byte length of the received text. The streamed buffer only grows within
    /// a round, so the character count is advanced from the new tail instead
    /// of rescanning the whole text on every frame.
    received_bytes: usize,
    /// Byte offset just past the visible prefix.
    shown_bytes: usize,
}

impl Typewriter {
    /// Advance one frame against the streamed text and return the byte offset
    /// just past the visible prefix. The text itself is never copied: the
    /// caller renders `&text[..shown_bytes]`.
    fn advance(&mut self, text: &str) -> usize {
        if text.len() < self.received_bytes {
            // A new model round started: the buffer restarted from empty.
            *self = Typewriter::default();
        }
        if text.len() > self.received_bytes {
            self.received += text[self.received_bytes..].chars().count();
            self.received_bytes = text.len();
        }
        let backlog = self.received.saturating_sub(self.shown);
        if backlog > 0 {
            let step = reveal_step(backlog).min(backlog);
            let mut taken = 0usize;
            let mut end = self.shown_bytes;
            for (offset, ch) in text[self.shown_bytes..].char_indices() {
                if taken == step {
                    break;
                }
                end = self.shown_bytes + offset + ch.len_utf8();
                taken += 1;
            }
            self.shown += taken;
            self.shown_bytes = end;
        }
        self.shown_bytes
    }

    /// Whether received characters are still waiting to be revealed.
    fn pending(&self) -> bool {
        self.shown < self.received
    }
}

/// Typewriter state for the text streamed in one model turn: the visible
/// answer and the reasoning are revealed independently, one frame at a time.
#[derive(Default)]
pub struct LiveReveal {
    content: Typewriter,
    reasoning: Typewriter,
}

impl LiveReveal {
    /// Reveal one frame of `output`, returning the byte lengths of the visible
    /// prefixes of its content and reasoning, plus whether more characters are
    /// still waiting (the caller keeps ticking while that is true).
    ///
    /// `output` is borrowed: the streamed buffers are shared with the agent
    /// task and are never copied or trimmed here — the renderer slices the
    /// prefix it is told to show.
    pub fn frame(&mut self, output: &crate::app::LiveOutput) -> (usize, usize, bool) {
        let content = self.content.advance(&output.current_content);
        let reasoning = self.reasoning.advance(&output.current_reasoning);
        let pending = self.content.pending() || self.reasoning.pending();
        (content, reasoning, pending)
    }
}

// -------------------------------------------------------------------------
// Collapsible panels
// -------------------------------------------------------------------------

/// Default expanded state for the deep-thinking panel: reasoning is shown out
/// of the box, and a click on the header collapses the panel when the user
/// wants a compact answer.
pub const PANEL_DEFAULT_OPEN: bool = true;

/// Default expanded state per tool kind: only command execution shows its
/// output out of the box, so a finished turn reads as a transcript of what the
/// assistant actually ran. Every other tool call (read / list / edit / write /
/// plan) starts collapsed behind its one-line summary — a long turn can hold
/// thousands of these panels, and expanding them all is what made the message
/// list layout and shape megabytes of text every frame. A click on the header
/// expands a panel the user wants to inspect.
pub fn tool_panel_default_open(kind: crate::chat::ToolKind) -> bool {
    matches!(kind, crate::chat::ToolKind::Command)
}

/// Whether a thinking / tool preview panel is expanded.
pub fn panel_open(key: &str) -> bool {
    panel_open_with_default(key, PANEL_DEFAULT_OPEN)
}

/// Whether a panel is expanded, using `default` for panels the user has not
/// toggled yet.
pub fn panel_open_with_default(key: &str, default: bool) -> bool {
    with_state(|state| state.panels.get(key).copied().unwrap_or(default))
}

/// Toggle a panel relative to its effective state (stored value, else
/// `default`), so a panel that starts open collapses on the first click.
pub fn toggle_panel_with_default(key: &str, default: bool) {
    with_state(|state| {
        let current = state.panels.get(key).copied().unwrap_or(default);
        if state.panels.len() >= MAX_PANEL_STATES && !state.panels.contains_key(key) {
            state.panels.clear();
        }
        state.panels.insert(key.to_string(), !current);
    });
}

pub fn toggle_panel(key: &str) {
    toggle_panel_with_default(key, PANEL_DEFAULT_OPEN);
}

/// Set a panel's state outright (e.g. picking a tab in a tab strip, where the
/// click means "show this one" rather than "flip"). Shares the `panels` map and
/// its cap with the toggle helpers above.
pub fn set_panel(key: &str, open: bool) {
    with_state(|state| {
        if state.panels.len() >= MAX_PANEL_STATES && !state.panels.contains_key(key) {
            state.panels.clear();
        }
        state.panels.insert(key.to_string(), open);
    });
}

/// 多标签条当前选中的是哪一枚标签（输入框上方的状态面板现在是三选一，一个
/// on/off 标志装不下）。没点过的标签条返回 `None`，由调用方决定默认看哪一页。
pub fn panel_choice(key: &str) -> Option<String> {
    with_state(|state| state.choices.get(key).cloned())
}

/// 记下多标签条里点中的那一枚标签；容量上限与上面的面板开关共用。
pub fn set_panel_choice(key: &str, choice: &str) {
    with_state(|state| {
        if state.choices.len() >= MAX_PANEL_STATES && !state.choices.contains_key(key) {
            state.choices.clear();
        }
        state.choices.insert(key.to_string(), choice.to_string());
    });
}

/// How many extra rounds of the reply `key` are revealed on top of the newest
/// `VISIBLE_ROUNDS`.
pub fn extra_rounds(key: &str) -> usize {
    with_state(|state| state.extra_rounds.get(key).copied().unwrap_or(0))
}

/// Reveal `step` more older rounds of the reply `key` (and return the new
/// total). Deliberately a page at a time instead of "expand the whole
/// timeline" in one click: a long reply holds hundreds of rounds, and laying
/// all of them out in one frame is what left the renderer with tens of
/// megabytes of primitives and text layouts that it then kept for the rest of
/// the session.
pub fn reveal_earlier_rounds(key: &str, step: usize) -> usize {
    with_state(|state| {
        if state.extra_rounds.len() >= MAX_PANEL_STATES && !state.extra_rounds.contains_key(key) {
            state.extra_rounds.clear();
        }
        let total = state.extra_rounds.get(key).copied().unwrap_or(0) + step;
        state.extra_rounds.insert(key.to_string(), total);
        total
    })
}

/// Collapse the revealed older rounds of the reply `key` again, keeping only
/// the newest `VISIBLE_ROUNDS`.
pub fn reset_earlier_rounds(key: &str) {
    with_state(|state| {
        state.extra_rounds.remove(key);
    });
}

// -------------------------------------------------------------------------
// Copy feedback
// -------------------------------------------------------------------------

/// Whether the copy chip `key` currently shows its "已复制" state.
pub fn chip_copied(key: &str) -> bool {
    with_state(|state| state.copied_chip.as_deref() == Some(key))
}

/// Mark `key` as the just-clicked copy chip; returns the click generation used
/// by [`clear_chip_copied`] to drop only its own flash.
pub fn mark_chip_copied(key: &str) -> u64 {
    with_state(|state| {
        state.copied_seq = state.copied_seq.wrapping_add(1);
        state.copied_chip = Some(key.to_string());
        state.copied_seq
    })
}

/// Clear the "已复制" label if `seq` is still the newest click. Returns
/// whether anything changed (the caller then re-renders).
pub fn clear_chip_copied(seq: u64) -> bool {
    with_state(|state| {
        if state.copied_seq != seq {
            return false;
        }
        state.copied_chip = None;
        true
    })
}

// -------------------------------------------------------------------------
// Auto-scroll
// -------------------------------------------------------------------------

/// Stable scroll handle for a conversation's message list.
pub fn scroll_handle(conv_id: &str) -> ScrollHandle {
    with_state(|state| {
        state
            .scroll
            .entry(conv_id.to_string())
            .or_insert_with(ScrollHandle::new)
            .clone()
    })
}

/// Pin the message list to the bottom (called while streaming / after appends).
pub fn scroll_to_bottom(conv_id: &str) {
    let handle = scroll_handle(conv_id);
    handle.scroll_to_bottom();
}

/// Distance from the bottom that still counts as "the user is at the bottom".
/// Small on purpose: a tiny scroll up must not be swallowed as "still at the
/// bottom", otherwise the auto-scroll fights the user.
const BOTTOM_EPSILON: f32 = 2.;
/// How far the offset must move up before it counts as a manual scroll.
const SCROLL_UP_EPSILON: f32 = 4.;

/// Re-enable following for a list (used by the "latest" jump button).
pub fn pin_scroll(key: &str) {
    with_state(|state| {
        let entry = state
            .follow
            .entry(key.to_string())
            .or_insert(FollowState {
                following: true,
                override_follow: None,
                revision: 0,
            });
        entry.following = true;
        entry.override_follow = Some(true);
    });
}

/// Stop following the bottom (used when jumping to an older message: the jump
/// is applied in prepaint, so a pin requested on the same frame would override
/// it).
pub fn release_scroll(key: &str) {
    with_state(|state| {
        let entry = state
            .follow
            .entry(key.to_string())
            .or_insert(FollowState {
                following: false,
                override_follow: None,
                revision: 0,
            });
        entry.following = false;
        entry.override_follow = Some(false);
    });
}

/// How far the viewport currently sits above the bottom.
///
/// GPUI reports the two numbers in opposite spaces and they must be combined,
/// never compared directly: `ScrollHandle::offset()` is a non-positive
/// distance from the top (`0` at the very top, `-max` at the bottom) while
/// `max_offset()` is the positive scrollable extent. `offset < max - eps` is
/// true for *any* scrolled list, so the old check read "the user scrolled up"
/// on the first frame of every list with history and dropped the pin for good.
fn distance_from_bottom(max: f32, offset: f32) -> f32 {
    (max + offset).max(0.)
}

/// Decide whether the list should stay pinned to the bottom.
fn next_follow(prev: Option<FollowState>, max: f32, offset: f32, revision: usize) -> FollowState {
    let Some(prev) = prev else {
        // First frame of this list: land on the newest content.
        return FollowState {
            following: true,
            override_follow: None,
            revision,
        };
    };

    let distance = distance_from_bottom(max, offset);
    let mut following = prev.following;
    if revision > prev.revision {
        // A new user message jumps to the newest turn whatever the position.
        following = true;
    } else if let Some(forced) = prev.override_follow {
        // A click asked for a jump; the geometry predates it, so trust the
        // click for this one frame.
        following = forced;
    } else if distance <= BOTTOM_EPSILON {
        // The viewport is (back) at the bottom: follow the newest content.
        following = true;
    } else if distance > SCROLL_UP_EPSILON {
        // The viewport sits above the bottom: the user scrolled up to read
        // history, stop pulling.
        following = false;
    }

    FollowState {
        following,
        override_follow: None,
        revision,
    }
}

/// Decide whether the message list should be pinned to the bottom on this
/// frame, and pin it when it should. `revision` is the number of user messages
/// in the list: when it grows the user just sent something, so following is
/// re-enabled even if they were reading history.
///
/// The pin is requested during render and resolved by GPUI in prepaint of the
/// *same* frame against that frame's content size, so it lands on the true
/// bottom even when the list just grew by a whole reply or an expanded panel —
/// which is what keeps thinking / tool output from piling up below the fold.
///
/// What cannot be re-derived each frame is the user's intent, so it is
/// remembered: following stays on until the viewport is measured *above* the
/// bottom (a manual scroll up). Scrolling back to the bottom, clicking
/// "latest" or sending a message turns it on again.
pub fn sync_auto_scroll(key: &str, handle: &ScrollHandle, revision: usize) -> bool {
    let max = f32::from(handle.max_offset().y);
    let offset = f32::from(handle.offset().y);

    let follow = with_state(|state| {
        let next = next_follow(state.follow.get(key).copied(), max, offset, revision);
        state.follow.insert(key.to_string(), next);
        next.following
    });

    if follow {
        handle.scroll_to_bottom();
    }
    follow
}

/// 「我发过的消息」卡片里那张消息列表的滚动句柄：卡片要把与轨道符号对齐的那一段
/// 锚到列表顶部，所以句柄得跨帧稳定。跟思考 / 工具面板的内层列表共用同一个句柄
/// 缓存，只是 key 固定。
pub fn jump_card_scroll() -> ScrollHandle {
    panel_scroll_handle("chat-jump-card")
}

/// Stable scroll handle for the inner body of a thinking / tool panel.
fn panel_scroll_handle(key: &str) -> ScrollHandle {
    keyed_scroll_handle(key)
}

/// 按 key 缓存的滚动句柄：同一个 key 跨帧拿到同一个句柄。思考 / 工具面板的内层
/// 列表、终端正文（运行输出要贴着底部看最新一行）都用它。
pub fn keyed_scroll_handle(key: &str) -> ScrollHandle {
    with_state(|state| {
        if state.panel_scroll.len() >= MAX_PANEL_SCROLLS && !state.panel_scroll.contains_key(key) {
            state.panel_scroll.clear();
        }
        state
            .panel_scroll
            .entry(key.to_string())
            .or_insert_with(ScrollHandle::new)
            .clone()
    })
}

// -------------------------------------------------------------------------
// Shared small widgets
// -------------------------------------------------------------------------

pub fn copy_chip(id: SharedString, text: SharedString, cx: &mut Context<App>) -> Stateful<Div> {
    let copied = chip_copied(&id);
    let mut chip = div()
        .id(id.clone())
        .px(px(5.))
        .py(px(2.))
        .rounded(px(4.))
        .cursor_pointer()
        .text_size(px(10.))
        .line_height(relative(1.))
        .text_color(c(if copied {
            theme::GREEN_INK
        } else {
            theme::INK_4
        }))
        .hover(|s| s.bg(c(theme::SURFACE)).text_color(c(theme::BRAND_600)))
        .child(if copied {
            crate::ui::i18n::tr("已复制", "Copied")
        } else {
            crate::ui::i18n::tr("复制", "Copy")
        });
    if copied {
        chip = chip.bg(c(theme::GREEN_50));
    }
    chip.on_click(cx.listener(move |this, _, _window, cx| {
        this.copy_with_feedback(id.to_string(), text.to_string(), cx);
    }))
}

/// Dynamic feedback text (error / status / notice) with a one-click copy chip.
///
/// Every place that shows runtime text — settings errors, git failures, SSH
/// and directory errors, notices — goes through this so the exact message can
/// be pasted into a bug report or a terminal. `key` is the flash key: it must
/// be unique per feedback surface so "已复制" only lights up on the clicked one.
pub fn copyable_text(
    key: impl Into<SharedString>,
    text: impl Into<SharedString>,
    size: f32,
    hex: u32,
    cx: &mut Context<App>,
) -> AnyElement {
    let key: SharedString = key.into();
    let text: SharedString = text.into();
    h_flex()
        .w_full()
        .items_start()
        .gap(px(6.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(size))
                .line_height(relative(1.4))
                .text_color(c(hex))
                .child(text.clone()),
        )
        .child(copy_chip(key, text, cx))
        .into_any_element()
}

/// Same as [`copyable_text`] for feedback already living inside a coloured
/// banner: only the copy chip is added, the banner keeps its own layout.
pub fn feedback_copy_chip(
    key: impl Into<SharedString>,
    text: impl Into<SharedString>,
    cx: &mut Context<App>,
) -> Stateful<Div> {
    copy_chip(key.into(), text.into(), cx)
}

/// Collapsible thinking / reasoning panel. Expanded by default so reasoning is
/// visible without a click; clicking the header collapses it.
///
/// `text` is borrowed on purpose: a collapsed panel never touches it, and the
/// transcript can hold thousands of these. Building the `SharedString` only
/// inside `if open` keeps a collapsed panel free of any text copy.
pub fn render_thinking_panel(
    key: String,
    text: &str,
    live: bool,
    default_open: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    let open = panel_open_with_default(&key, default_open);
    let toggle_key = key.clone();
    let header_id = SharedString::from(format!("think-head-{key}"));
    let body_id = SharedString::from(format!("think-body-{key}"));
    let copy_id = SharedString::from(format!("think-copy-{key}"));

    let mut card = v_flex()
        .w_full()
        .rounded(px(7.))
        .bg(c(theme::SURFACE_SOFT))
        .border_1()
        .border_color(c(theme::LINE_SOFT))
        .overflow_hidden();

    let header = h_flex()
        .id(header_id)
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
        .child(ui::icon(IconName::Sparkles, 11., theme::BRAND_600))
        .child(ui::tb(
            crate::ui::i18n::tr("深度思考", "Deep thinking"),
            11.,
            theme::INK_2,
            ui::ui_medium(),
        ))
        .child(div().flex_1())
        .when(live, |s| {
            s.child(ui::pill(
                crate::ui::i18n::tr("生成中", "Streaming"),
                theme::BRAND_50,
                theme::BRAND_600,
            ))
        })
        .child(ui::t(
            if open {
                crate::ui::i18n::tr("收起", "Collapse")
            } else {
                crate::ui::i18n::tr("展开", "Expand")
            },
            10.,
            theme::INK_4,
        ))
        .on_click(cx.listener(move |_this, _, _, cx| {
            toggle_panel_with_default(&toggle_key, default_open);
            cx.notify();
        }));
    card = card.child(header);

    if open {
        // One shared copy of the reasoning for both the body and the copy
        // chip; `SelectableText` takes a `SharedString`, so the second user is
        // a refcount bump instead of another copy of the whole text.
        let text: SharedString = SharedString::from(text);
        let scroll_key = format!("think-scroll-{key}");
        let body_scroll = panel_scroll_handle(&scroll_key);
        if live {
            body_scroll.scroll_to_bottom();
        }
        // 面板自己滚的时候把滚轮事件截住，不再冒泡给外层对话列表（不然滚思考
        // 内容时整个对话跟着一起滚）。内容没超限高（没什么可滚）时不截，滚轮照旧
        // 滚对话。
        let stop_scroll = body_scroll.clone();
        card = card.child(
            v_flex()
                .w_full()
                .px(px(9.))
                .pb(px(8.))
                .gap(px(4.))
                .child(
                    div()
                        .id(SharedString::from(scroll_key))
                        .track_scroll(&body_scroll)
                        .w_full()
                        .max_h(px(THINK_BODY_MAX_H))
                        .overflow_y_scroll()
                        .on_scroll(move |_, _, cx| {
                            if stop_scroll.max_offset().y > px(0.) {
                                cx.stop_propagation();
                            }
                        })
                        .child(
                            div()
                                .w_full()
                                .text_size(px(ui::chat_text_size(11.)))
                                .line_height(relative(1.5))
                                .text_color(c(theme::INK_3))
                                .child(SelectableText::new(body_id, text.clone())),
                        ),
                )
                .child(h_flex().w_full().justify_end().child(copy_chip(copy_id, text, cx))),
        );
    }

    card.into_any_element()
}

/// Icon matching the tool kind of a trace.
fn tool_icon(kind: crate::chat::ToolKind) -> IconName {
    use crate::chat::ToolKind;
    match kind {
        ToolKind::Read => IconName::FileText,
        ToolKind::Edit => IconName::FilePen,
        ToolKind::Write => IconName::FilePlus,
        ToolKind::List => IconName::ListTree,
        ToolKind::Command => IconName::SquareTerminal,
        ToolKind::Confirm => IconName::CircleQuestionMark,
        ToolKind::Plan => IconName::ListTodo,
        ToolKind::Team => IconName::Users,
        ToolKind::Capture => IconName::Brain,
        ToolKind::ProjectItem => IconName::ListTodo,
        ToolKind::Other => IconName::FileCode,
    }
}

/// Range / diff suffix chips of a tool summary row: `L55-124` in muted ink,
/// `+14` in green and `−1` in red.
fn tool_suffix_chips(trace: &ToolTrace) -> Vec<(String, u32)> {
    use crate::chat::ToolKind;
    match trace.kind {
        ToolKind::Edit | ToolKind::Write => {
            if trace.added == 0 && trace.removed == 0 {
                Vec::new()
            } else {
                vec![
                    (format!("+{}", trace.added), theme::GREEN_INK),
                    (format!("−{}", trace.removed), theme::RED_INK),
                ]
            }
        }
        _ => {
            let suffix = trace.suffix();
            if suffix.is_empty() {
                Vec::new()
            } else {
                vec![(suffix, theme::INK_4)]
            }
        }
    }
}

/// Collapsible tool-call row: a compact summary line
/// (`已读取 file_tools.rs L55-124`, `编辑 agent.rs +14 −1`) that expands to the
/// recorded result preview.
pub fn render_tool_panel(
    key: String,
    trace: &ToolTrace,
    live: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    let default_open = tool_panel_default_open(trace.kind);
    let open = panel_open_with_default(&key, default_open);
    let toggle_key = key.clone();
    let header_id = SharedString::from(format!("tool-head-{key}"));
    let body_id = SharedString::from(format!("tool-body-{key}"));
    let copy_id = SharedString::from(format!("tool-copy-{key}"));

    let verb = trace.verb();
    let target = trace.target_label();
    let chips = tool_suffix_chips(trace);

    let mut card = v_flex()
        .w_full()
        .rounded(px(7.))
        .bg(c(theme::SURFACE_SOFT))
        .border_1()
        .border_color(c(theme::LINE_SOFT))
        .overflow_hidden();

    let mut header = h_flex()
        .id(header_id)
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
        .child(ui::icon(
            tool_icon(trace.kind),
            10.5,
            if trace.failed {
                theme::RED_INK
            } else {
                theme::INK_4
            },
        ))
        .child(ui::tb(
            verb,
            11.,
            if trace.failed {
                theme::RED_INK
            } else {
                theme::INK_2
            },
            ui::ui_medium(),
        ));
    if !target.is_empty() {
        header = header.child(
            div()
                .min_w_0()
                .overflow_hidden()
                .child(ui::mono(target, 10.5, theme::INK)),
        );
    }
    for (text, hex) in chips {
        header = header.child(
            div()
                .flex_shrink_0()
                .child(ui::mono(text, 10.5, hex)),
        );
    }
    header = header.child(div().flex_1()).when(live, |s| {
        s.child(ui::pill(
            crate::ui::i18n::tr("执行中", "Running"),
            theme::BRAND_50,
            theme::BRAND_600,
        ))
    });
    header = header
        .child(ui::t(
            if open {
                crate::ui::i18n::tr("收起", "Collapse")
            } else {
                crate::ui::i18n::tr("展开", "Expand")
            },
            10.,
            theme::INK_4,
        ))
        .on_click(cx.listener(move |_this, _, _, cx| {
            toggle_panel_with_default(&toggle_key, default_open);
            cx.notify();
        }));
    card = card.child(header);

    if open {
        // Built only for an expanded panel: a collapsed row never shows it, so
        // copying the preview on every frame was wasted work.
        let preview: SharedString = if trace.preview.trim().is_empty() {
            SharedString::from(if live {
                crate::ui::i18n::tr("正在执行，等待输出…", "Running, waiting for output…").to_string()
            } else {
                crate::ui::i18n::tr("（无预览）", "(no preview)").to_string()
            })
        } else {
            SharedString::from(trace.preview.as_str())
        };
        let scroll_key = format!("tool-scroll-{key}");
        let body_scroll = panel_scroll_handle(&scroll_key);
        if live {
            body_scroll.scroll_to_bottom();
        }
        // 同思考面板：工具输出自己滚时截住滚轮，不再带动外层对话。
        let stop_scroll = body_scroll.clone();
        card = card.child(
            v_flex()
                .w_full()
                .px(px(9.))
                .pb(px(8.))
                .gap(px(4.))
                .child(
                    div()
                        .id(SharedString::from(scroll_key))
                        .track_scroll(&body_scroll)
                        .w_full()
                        .max_h(px(TOOL_BODY_MAX_H))
                        .overflow_y_scroll()
                        .on_scroll(move |_, _, cx| {
                            if stop_scroll.max_offset().y > px(0.) {
                                cx.stop_propagation();
                            }
                        })
                        .child(tool_preview_body(body_id, trace, &preview)),
                )
                .child(h_flex().w_full().justify_end().child(copy_chip(copy_id, preview, cx))),
        );
    }

    card.into_any_element()
}

/// Body of an expanded tool panel: an `edit_file` preview is rendered as a
/// colored diff (`-` removed in red, `+` added in green), like the diff view
/// of a code assistant, while every other tool stays plain monospaced text.
fn tool_preview_body(body_id: SharedString, trace: &ToolTrace, preview: &SharedString) -> AnyElement {
    if trace.kind == crate::chat::ToolKind::Edit {
        if let Some((head, lines)) = split_diff_preview(preview) {
            let mut body = v_flex().w_full().gap(px(1.));
            if !head.trim().is_empty() {
                // The note above the diff (e.g. a pending-approval request).
                body = body.child(
                    div()
                        .w_full()
                        .pb(px(2.))
                        .font_family(theme::mono_font())
                        .text_size(px(10.5))
                        .line_height(relative(1.4))
                        .text_color(c(theme::INK_3))
                        .child(SelectableText::new(
                            SharedString::from(format!("{body_id}:head")),
                            head,
                        )),
                );
            }
            for (index, line) in lines.into_iter().enumerate() {
                body = body.child(diff_line_row(
                    SharedString::from(format!("{body_id}:{index}")),
                    line,
                ));
            }
            return body.into_any_element();
        }
    }
    div()
        .w_full()
        .font_family(theme::mono_font())
        .text_size(px(10.5))
        .line_height(relative(1.4))
        .text_color(c(theme::INK_2))
        .child(SelectableText::new(body_id, preview.clone()))
        .into_any_element()
}

/// Split a tool preview into the note in front of a diff plus the diff lines,
/// or `None` when the preview is not a diff (an error message, a plain note…).
fn split_diff_preview(text: &str) -> Option<(String, Vec<String>)> {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines
        .iter()
        .position(|line| line.starts_with(' ') || line.starts_with('+') || line.starts_with('-'))?;
    let diff = &lines[start..];
    let is_diff = diff.iter().all(|line| {
        line.starts_with(' ')
            || line.starts_with('+')
            || line.starts_with('-')
            || line.starts_with('…')
    });
    // Require at least one changed line so plain text that merely starts with
    // a space is never styled as a diff.
    let has_change = diff
        .iter()
        .any(|line| line.starts_with('+') || line.starts_with('-'));
    if !is_diff || !has_change {
        return None;
    }
    Some((
        lines[..start].join("\n"),
        diff.iter().map(|line| line.to_string()).collect(),
    ))
}

/// One line of a diff preview: `+` on a green background, `-` on a red one,
/// omission markers muted, context lines plain.
fn diff_line_row(id: SharedString, line: String) -> AnyElement {
    let (bg, fg) = if line.starts_with('+') {
        (Some(theme::DIFF_ADD_BG), theme::GREEN_INK)
    } else if line.starts_with('-') {
        (Some(theme::DIFF_DEL_BG), theme::RED_INK)
    } else if line.starts_with('…') {
        (None, theme::INK_4)
    } else {
        (None, theme::INK_2)
    };
    let mut row = div()
        .w_full()
        .px(px(3.))
        .rounded(px(2.))
        .font_family(theme::mono_font())
        .text_size(px(10.5))
        .line_height(relative(1.4))
        .text_color(c(fg))
        .child(SelectableText::new(id, line));
    if let Some(bg) = bg {
        row = row.bg(c(bg));
    }
    row.into_any_element()
}

/// Render a list of tool traces as collapsible cards.
pub fn render_tool_panels(
    traces: &[ToolTrace],
    prefix: &str,
    live: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    let mut list = v_flex().w_full().gap(px(5.));
    for (index, trace) in traces.iter().enumerate() {
        list = list.child(render_tool_panel(
            format!("{prefix}:{index}"),
            trace,
            live,
            cx,
        ));
    }
    list.into_any_element()
}

// -------------------------------------------------------------------------
// Scrollbar
// -------------------------------------------------------------------------

/// Always-visible vertical scrollbar for the message list. Bound to the same
/// scroll handle the list uses, so dragging the thumb and the auto-scroll stay
/// in sync. Meant to be placed inside the `.relative()` wrapper that holds the
/// scroll area.
pub fn render_scrollbar(handle: &ScrollHandle, key: &str) -> AnyElement {
    use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
    div()
        .absolute()
        .inset_0()
        .child(
            Scrollbar::vertical(handle)
                .id(SharedString::from(format!("chat-scrollbar-{key}")))
                .mode(ScrollbarMode::Always)
                .viewport_from_layout()
                .styles(|styles| {
                    styles
                        .track(|track| track.bg(c(theme::SURFACE_SOFT)).width(px(10.)))
                        .thumb(|thumb| {
                            thumb
                                .bg(c(theme::LINE))
                                .width(px(6.))
                                .radius(px(3.))
                                .min_length(px(32.))
                        })
                        .thumb_hover(|thumb| {
                            thumb
                                .bg(c(theme::INK_4))
                                .width(px(7.))
                                .radius(px(3.5))
                        })
                        .thumb_active(|thumb| {
                            thumb
                                .bg(c(theme::BRAND_600))
                                .width(px(7.))
                                .radius(px(3.5))
                        })
                }),
        )
        .into_any_element()
}

// -------------------------------------------------------------------------
// Multi-line composer
// -------------------------------------------------------------------------

/// Multi-line composer: the chat input is a `TextareaState` with
/// `submit_on_enter`, so Enter (or the send button) submits and Shift+Enter
/// inserts a newline.
pub fn render_composer(
    app: &mut App,
    window: &mut Window,
    _compact: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    let input: Entity<TextareaState> = app.ws.ai_input.clone();

    let box_div = div()
        .flex_1()
        .min_w_0()
        .rounded(px(10.))
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .overflow_hidden()
        .child(
            // Height follows the content (`auto_grow(1, 10)` on the state).
            Textarea::new(&input)
                .appearance(false)
                .bordered(false)
                .w_full()
                .p(px(10.))
                .text_size(px(ui::chat_font_size()))
                .text_color(c(theme::INK)),
        );

    let send = ui::btn_primary("chat-send", crate::ui::i18n::tr("发送", "Send"))
        .h(px(34.))
        .px(px(14.))
        .on_click(cx.listener(|this, _, window, cx| {
            let text = this.ws.ai_input.read(cx).value().to_string();
            if text.trim().is_empty() && this.pending_attachments().is_empty() {
                return;
            }
            this.ws.ai_input.update(cx, |state, cx| {
                state.set_value(String::new(), window, cx);
            });
            this.send_ai_message(&text, window, cx);
        }));

    v_flex()
        .w_full()
        .gap(px(5.))
        .child(
            h_flex()
                .w_full()
                .items_end()
                .gap(px(8.))
                .child(box_div)
                .child(send),
        )
        .child(ui::t(
            crate::ui::i18n::tr(
                "Enter 发送，Shift + Enter 换行",
                "Enter to send, Shift + Enter for a new line",
            ),
            10.5,
            theme::INK_4,
        ))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{
        extra_rounds, panel_choice, panel_open, panel_open_with_default, reset_earlier_rounds,
        reveal_earlier_rounds, set_panel, set_panel_choice, toggle_panel,
        toggle_panel_with_default, tool_panel_default_open, PANEL_DEFAULT_OPEN,
    };

    #[test]
    fn earlier_rounds_reveal_a_page_at_a_time() {
        let key = "rounds-paging-test";
        // Nothing extra until the bar is clicked.
        assert_eq!(extra_rounds(key), 0);
        // Each click reveals one more page, and the count is kept per message.
        assert_eq!(reveal_earlier_rounds(key, 8), 8);
        assert_eq!(extra_rounds(key), 8);
        assert_eq!(reveal_earlier_rounds(key, 8), 16);
        assert_eq!(extra_rounds("rounds-paging-other"), 0);
        // Collapsing drops back to the newest page.
        reset_earlier_rounds(key);
        assert_eq!(extra_rounds(key), 0);
    }

    #[test]
    fn panel_uses_default_until_toggled() {
        let key = "panel-default-test";
        assert!(PANEL_DEFAULT_OPEN);
        // Thinking panels are open by default so reasoning is visible.
        assert!(panel_open(key));
        assert!(panel_open_with_default(key, true));
        assert!(!panel_open_with_default(key, false));
        // The first click collapses a default-open panel.
        toggle_panel(key);
        assert!(!panel_open(key));
        assert!(!panel_open_with_default(key, true));
        toggle_panel(key);
        assert!(panel_open(key));
        // Once toggled, the explicit state wins over any default.
        toggle_panel_with_default(key, false);
        assert!(!panel_open_with_default(key, true));
        assert!(!panel_open(key));
    }

    #[test]
    fn set_panel_overrides_the_default_both_ways() {
        // A tab strip's click means "show this one", not "flip": `set_panel` writes
        // the state outright, so picking the already-open tab keeps it open.
        let key = "panel-set-test";
        assert!(panel_open_with_default(key, true));
        set_panel(key, true);
        assert!(panel_open_with_default(key, false));
        set_panel(key, true);
        assert!(panel_open_with_default(key, false));
        set_panel(key, false);
        assert!(panel_open_with_default(key, true) == false);
    }

    #[test]
    fn panel_choice_remembers_the_picked_tab() {
        // The composer status panel has three tabs (changes / task list /
        // artifacts): one on/off flag cannot say which of the three is showing,
        // so the picked tab is remembered by name and wins over the default.
        let key = "panel-choice-test";
        assert_eq!(panel_choice(key), None);
        set_panel_choice(key, "artifacts");
        assert_eq!(panel_choice(key).as_deref(), Some("artifacts"));
        set_panel_choice(key, "plan");
        assert_eq!(panel_choice(key).as_deref(), Some("plan"));
    }

    #[test]
    fn tool_panels_default_by_kind() {
        use crate::chat::ToolKind;
        // Only command execution starts expanded; every other tool call stays
        // collapsed behind its summary line.
        assert!(tool_panel_default_open(ToolKind::Command));
        assert!(!tool_panel_default_open(ToolKind::Edit));
        assert!(!tool_panel_default_open(ToolKind::Write));
        assert!(!tool_panel_default_open(ToolKind::Read));
        assert!(!tool_panel_default_open(ToolKind::List));
        assert!(!tool_panel_default_open(ToolKind::Confirm));
        assert!(!tool_panel_default_open(ToolKind::Plan));
        assert!(!tool_panel_default_open(ToolKind::Other));

        // The effective state follows the kind until the user clicks: a
        // command panel starts open and collapses on the first click.
        let cmd_key = "tool-default-command";
        assert!(panel_open_with_default(
            cmd_key,
            tool_panel_default_open(ToolKind::Command)
        ));
        toggle_panel_with_default(cmd_key, tool_panel_default_open(ToolKind::Command));
        assert!(!panel_open_with_default(
            cmd_key,
            tool_panel_default_open(ToolKind::Command)
        ));

        // A read panel starts collapsed and expands on the first click.
        let read_key = "tool-default-read";
        assert!(!panel_open_with_default(
            read_key,
            tool_panel_default_open(ToolKind::Read)
        ));
        toggle_panel_with_default(read_key, tool_panel_default_open(ToolKind::Read));
        assert!(panel_open_with_default(
            read_key,
            tool_panel_default_open(ToolKind::Read)
        ));
    }

    #[test]
    fn message_list_follows_new_content_by_default() {
        use super::{pin_scroll, scroll_handle, sync_auto_scroll};
        let key = "follow-default-test";
        let handle = scroll_handle(key);
        // A fresh list follows new content without any user interaction.
        assert!(sync_auto_scroll(key, &handle, 0));
        // A newly sent user message keeps following on, and pinning the list
        // (the "latest" button) does not turn it off either.
        assert!(sync_auto_scroll(key, &handle, 1));
        pin_scroll(key);
        assert!(sync_auto_scroll(key, &handle, 1));
    }

    /// Regression: GPUI reports `offset()` as a non-positive distance from the
    /// top (`-max` at the bottom) and `max_offset()` as a positive extent. The
    /// first version compared them directly, so a list sitting exactly at the
    /// bottom (`offset == -max`) read as "the user scrolled up" and the pin was
    /// dropped for good — thinking / tool output then piled up below the fold.
    #[test]
    fn following_survives_being_pinned_at_the_bottom() {
        use super::{next_follow, FollowState};
        let following = FollowState {
            following: true,
            override_follow: None,
            revision: 0,
        };

        // At the bottom: offset == -max must keep following, not stop it.
        assert!(next_follow(Some(following), 500., -500., 0).following);
        // A fresh list pins to the newest content on its first frame.
        assert!(next_follow(None, 500., 0., 0).following);
        // Hysteresis: a sub-threshold jitter keeps the current intent.
        assert!(next_follow(Some(following), 500., -497., 0).following);
    }

    #[test]
    fn scrolling_up_stops_following_and_scrolling_back_resumes() {
        use super::{next_follow, FollowState};
        let following = FollowState {
            following: true,
            override_follow: None,
            revision: 0,
        };

        // The user scrolls up to read history: stop pulling.
        let stopped = next_follow(Some(following), 500., -300., 0);
        assert!(!stopped.following);
        // New output keeps arriving while reading history: still not pulled.
        assert!(!next_follow(Some(stopped), 900., -300., 0).following);
        // Scrolling back to the bottom resumes following.
        assert!(next_follow(Some(stopped), 900., -900., 0).following);
        // Sending a message jumps to the newest turn whatever the position.
        assert!(next_follow(Some(stopped), 900., -100., 1).following);
    }

    /// A click is handled before the next render, when the geometry is still
    /// from the previous frame: "latest" must pin and a jump to an older
    /// message must not be overridden by the pin.
    #[test]
    fn click_override_wins_over_stale_geometry_for_one_frame() {
        use super::{next_follow, FollowState};
        let following = FollowState {
            following: true,
            override_follow: None,
            revision: 0,
        };

        // "latest" clicked while scrolled up: the stale geometry still says
        // "far from the bottom", the click wins and the pin is requested.
        let pinned = FollowState {
            override_follow: Some(true),
            ..following
        };
        let next = next_follow(Some(pinned), 900., -100., 0);
        assert!(next.following);
        // The override is spent; the following frame reads the geometry again.
        assert!(next.override_follow.is_none());

        // Jumped to an older message while sitting at the bottom: the stale
        // "at the bottom" geometry must not re-arm the pin and undo the jump.
        let released = FollowState {
            override_follow: Some(false),
            ..following
        };
        let next = next_follow(Some(released), 900., -900., 0);
        assert!(!next.following);
        assert!(next.override_follow.is_none());
        // Once the jump lands, the geometry confirms "above the bottom".
        assert!(!next_follow(Some(next), 900., -200., 0).following);
    }

    #[test]
    fn typewriter_reveals_char_by_char_and_catches_up() {
        use super::LiveReveal;
        use crate::app::LiveOutput;

        let mut reveal = LiveReveal::default();
        let output = LiveOutput {
            current_content: "你好世界".to_string(),
            current_reasoning: "先想".to_string(),
            ..Default::default()
        };

        // A whole chunk arriving at once is still revealed character by
        // character: one character on the first frame for each field.
        let (content, reasoning, pending) = reveal.frame(&output);
        assert_eq!(&output.current_content[..content], "你");
        assert_eq!(&output.current_reasoning[..reasoning], "先");
        assert!(pending);

        // Catching up converges instead of lagging behind the network.
        let mut frames = 1;
        loop {
            let (content, reasoning, pending) = reveal.frame(&output);
            frames += 1;
            if !pending || frames > 32 {
                assert_eq!(&output.current_content[..content], "你好世界");
                assert_eq!(&output.current_reasoning[..reasoning], "先想");
                break;
            }
        }
        // A four-character burst takes a handful of frames, not one.
        assert!(frames > 1 && frames <= 32, "frames = {frames}");
    }

    #[test]
    fn typewriter_starts_over_for_a_new_round() {
        use super::LiveReveal;
        use crate::app::LiveOutput;

        let mut reveal = LiveReveal::default();
        let first_round = LiveOutput {
            current_content: "第一轮输出".to_string(),
            ..Default::default()
        };
        for _ in 0..32 {
            let (_, _, pending) = reveal.frame(&first_round);
            if !pending {
                break;
            }
        }
        // Next model round: the streaming buffer restarted from empty, so the
        // reveal must not keep the previous length and swallow the new text.
        let second_round = LiveOutput {
            current_content: "第二轮".to_string(),
            ..Default::default()
        };
        let (content, _, pending) = reveal.frame(&second_round);
        assert_eq!(&second_round.current_content[..content], "第");
        assert!(pending);
    }

    #[test]
    fn typewriter_advances_as_the_stream_grows() {
        use super::LiveReveal;
        use crate::app::LiveOutput;

        let mut reveal = LiveReveal::default();
        let mut shown = String::new();
        // The buffer only grows within a round; the reveal must follow it
        // without ever revealing more than arrived or going backwards.
        for text in ["你", "你好", "你好世界呀", "你好世界呀，继续输出很长的一段话"] {
            let output = LiveOutput {
                current_content: text.to_string(),
                ..Default::default()
            };
            let (content, _reasoning, _pending) = reveal.frame(&output);
            let frame = &text[..content];
            assert!(
                text.starts_with(frame),
                "revealed more than arrived: {:?}",
                frame
            );
            assert!(
                frame.starts_with(&shown),
                "reveal went backwards: {:?} -> {:?}",
                shown,
                frame
            );
            assert!(!frame.is_empty());
            shown = frame.to_string();
        }
    }

    #[test]
    fn copy_chip_flashes_only_for_the_clicked_chip() {
        use super::{chip_copied, clear_chip_copied, mark_chip_copied};
        let first = mark_chip_copied("copy-a");
        assert!(chip_copied("copy-a"));
        assert!(!chip_copied("copy-b"));
        // A newer click takes over; the older timer must not clear it.
        let second = mark_chip_copied("copy-b");
        assert!(chip_copied("copy-b"));
        assert!(!chip_copied("copy-a"));
        assert!(!clear_chip_copied(first));
        assert!(chip_copied("copy-b"));
        // The newest timer clears the label again.
        assert!(clear_chip_copied(second));
        assert!(!chip_copied("copy-b"));
    }

    #[test]
    fn split_diff_preview_accepts_only_diff_text() {
        use super::split_diff_preview;
        let diff = " fn main() {\n-  old();\n+  new();\n }\n… 省略 3 行未变内容";
        let (head, lines) = split_diff_preview(diff).unwrap();
        assert!(head.is_empty());
        assert_eq!(
            lines,
            vec![
                " fn main() {",
                "-  old();",
                "+  new();",
                " }",
                "… 省略 3 行未变内容"
            ]
        );
        // A note in front of the diff stays plain text, the rest is the diff.
        let with_note = "等待确认编辑 src/app.rs（替换 1 处，+1 −0）\n alpha\n-beta\n+BETA";
        let (head, lines) = split_diff_preview(with_note).unwrap();
        assert!(head.starts_with("等待确认编辑"));
        assert_eq!(lines, vec![" alpha", "-beta", "+BETA"]);
        // Plain notes (errors) are not styled as a diff.
        assert!(split_diff_preview("Error: old_text was not found").is_none());
        assert!(split_diff_preview("").is_none());
        // Context-only text has no change to highlight.
        assert!(split_diff_preview(" only context").is_none());
    }
}
