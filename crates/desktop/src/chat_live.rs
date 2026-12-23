//! Live streaming state + collapsible panel state for the developer chat.
//!
//! The chat UI needs three things that do not belong in the persisted store:
//!
//! * the assistant text / reasoning that is still streaming in,
//! * whether a "thinking" or tool-call preview panel is expanded,
//! * a scroll handle per conversation so the message list can auto-scroll
//!   while text is appended.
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
use crate::theme;
use crate::ui::{self, c};

/// Fixed body height of an expanded thinking panel: long reasoning scrolls
/// inside this box instead of pushing the conversation off screen.
const THINK_BODY_HEIGHT: f32 = 132.;
/// Fixed body height of an expanded tool-call preview box.
const TOOL_BODY_HEIGHT: f32 = 104.;

#[derive(Default)]
struct LiveStream {
    reasoning: String,
    content: String,
}

/// Per-list "stay glued to the newest content" bookkeeping.
#[derive(Clone, Copy)]
struct FollowState {
    /// Whether new content should keep pulling the list to the bottom.
    following: bool,
    /// Bottom offset the list was last pinned to. Comparing the live offset
    /// against this (instead of against `max_offset()`) is what separates "the
    /// content just got taller" from "the user scrolled up to read history".
    expected: f32,
    /// Number of user messages seen so far. A new one re-enables following so
    /// sending a message always lands on the newest turn.
    revision: usize,
}

#[derive(Default)]
struct LiveState {
    streams: HashMap<String, LiveStream>,
    /// Panel key -> expanded. Missing entries are treated as collapsed.
    panels: HashMap<String, bool>,
    /// Conversation id -> scroll handle of its message list.
    scroll: HashMap<String, ScrollHandle>,
    /// Panel scroll key -> scroll handle of its inner fixed-height body.
    panel_scroll: HashMap<String, ScrollHandle>,
    /// Message-list scroll key -> follow-to-bottom bookkeeping.
    follow: HashMap<String, FollowState>,
}

thread_local! {
    static STATE: RefCell<LiveState> = RefCell::new(LiveState::default());
}

fn with_state<R>(f: impl FnOnce(&mut LiveState) -> R) -> R {
    STATE.with(|state| f(&mut state.borrow_mut()))
}

// -------------------------------------------------------------------------
// Streaming buffers
// -------------------------------------------------------------------------

/// Drop the buffered fragments of a conversation (called when a new model
/// round starts).
pub fn reset_live(conv_id: &str) {
    with_state(|state| {
        state.streams.insert(conv_id.to_string(), LiveStream::default());
    });
}

pub fn push_reasoning(conv_id: &str, text: &str) {
    with_state(|state| {
        state
            .streams
            .entry(conv_id.to_string())
            .or_default()
            .reasoning
            .push_str(text);
    });
}

pub fn push_content(conv_id: &str, text: &str) {
    with_state(|state| {
        state
            .streams
            .entry(conv_id.to_string())
            .or_default()
            .content
            .push_str(text);
    });
}

/// `(reasoning, content)` streamed so far for a conversation.
pub fn live_text(conv_id: &str) -> (String, String) {
    with_state(|state| match state.streams.get(conv_id) {
        Some(stream) => (stream.reasoning.clone(), stream.content.clone()),
        None => (String::new(), String::new()),
    })
}

/// Remove the buffered fragments once the turn finished.
pub fn clear_live(conv_id: &str) {
    with_state(|state| {
        state.streams.remove(conv_id);
    });
}

// -------------------------------------------------------------------------
// Collapsible panels
// -------------------------------------------------------------------------

/// Default expanded state for the deep-thinking panel: reasoning is shown out
/// of the box, and a click on the header collapses the panel when the user
/// wants a compact answer.
pub const PANEL_DEFAULT_OPEN: bool = true;

/// Default expanded state per tool kind: file edits stay expanded so the
/// change is visible at a glance, while read / list / command previews start
/// collapsed to keep the conversation compact. A click on the header flips it.
pub fn tool_panel_default_open(kind: crate::chat::ToolKind) -> bool {
    use crate::chat::ToolKind;
    matches!(kind, ToolKind::Edit | ToolKind::Write)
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
        state.panels.insert(key.to_string(), !current);
    });
}

pub fn toggle_panel(key: &str) {
    toggle_panel_with_default(key, PANEL_DEFAULT_OPEN);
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
        if let Some(entry) = state.follow.get_mut(key) {
            entry.following = true;
        }
    });
}

/// Decide whether the message list should be pinned to the bottom on this
/// frame, and pin it when it should. `revision` is the number of user messages
/// in the list: when it grows the user just sent something, so following is
/// re-enabled even if they were reading history.
///
/// Layout runs *after* render, so `max_offset()` still describes the previous
/// frame's content. Comparing `offset` with `max_offset()` therefore cannot
/// tell "the reply just got taller" from "the user scrolled up": one big append
/// (an expanded tool panel, a whole reply landing at once) moves the bottom
/// away by more than any tolerance, the stateless check reads that as "user
/// scrolled away" and the pin is lost for good — new output then piles up
/// below the fold and has to be scrolled to by hand.
///
/// So the intent is remembered instead: while following, every frame re-pins
/// the list (the request is resolved against the next layout, so it lands on
/// the real bottom), and only an offset that falls behind the last pinned
/// bottom turns following off. Scrolling back to the bottom, clicking "latest"
/// or sending a message turns it on again.
pub fn sync_auto_scroll(key: &str, handle: &ScrollHandle, revision: usize) -> bool {
    let offset = f32::from(handle.offset().y);
    let max = f32::from(handle.max_offset().y);

    let follow = with_state(|state| {
        let entry = state.follow.entry(key.to_string()).or_insert(FollowState {
            following: true,
            expected: max,
            revision,
        });

        // A new user message always jumps to the newest turn, whatever the
        // scroll position was before.
        let new_message = revision > entry.revision;
        if new_message {
            entry.following = true;
        }
        entry.revision = revision;

        if entry.following && !new_message && offset < entry.expected - SCROLL_UP_EPSILON {
            // The viewport sits above where it was last pinned: the user
            // scrolled up to read history, stop pulling.
            entry.following = false;
        } else if (max - offset).abs() <= BOTTOM_EPSILON {
            // Back at the bottom (fresh list, manual scroll down, content
            // shrank): follow again.
            entry.following = true;
        }

        entry.following
    });

    if follow {
        handle.scroll_to_bottom();
        with_state(|state| {
            if let Some(entry) = state.follow.get_mut(key) {
                entry.expected = max;
            }
        });
    }
    follow
}

/// Stable scroll handle for the inner body of a thinking / tool panel.
fn panel_scroll_handle(key: &str) -> ScrollHandle {
    with_state(|state| {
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

fn copy_chip(id: SharedString, text: String, cx: &mut Context<App>) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(5.))
        .py(px(2.))
        .rounded(px(4.))
        .cursor_pointer()
        .text_size(px(10.))
        .line_height(relative(1.))
        .text_color(c(theme::INK_4))
        .hover(|s| s.bg(c(theme::SURFACE)).text_color(c(theme::BRAND_600)))
        .child(crate::i18n::tr("复制", "Copy"))
        .on_click(cx.listener(move |_this, _, _window, cx| {
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text.clone()));
            cx.notify();
        }))
}

/// Collapsible thinking / reasoning panel. Expanded by default so reasoning is
/// visible without a click; clicking the header collapses it.
pub fn render_thinking_panel(
    key: String,
    text: String,
    live: bool,
    default_open: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    let open = panel_open_with_default(&key, default_open);
    let chars = text.chars().count();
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
            crate::i18n::tr("深度思考", "Deep thinking"),
            11.,
            theme::INK_2,
            ui::ui_medium(),
        ))
        .child(ui::t(format!("{chars}"), 10., theme::INK_4))
        .child(div().flex_1())
        .when(live, |s| {
            s.child(ui::pill(
                crate::i18n::tr("生成中", "Streaming"),
                theme::BRAND_50,
                theme::BRAND_600,
            ))
        })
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
            toggle_panel_with_default(&toggle_key, default_open);
            cx.notify();
        }));
    card = card.child(header);

    if open {
        let scroll_key = format!("think-scroll-{key}");
        let body_scroll = panel_scroll_handle(&scroll_key);
        if live {
            body_scroll.scroll_to_bottom();
        }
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
                        .h(px(THINK_BODY_HEIGHT))
                        .overflow_y_scroll()
                        .child(
                            div()
                                .w_full()
                                .text_size(px(11.))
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
    let preview = if trace.preview.trim().is_empty() {
        crate::i18n::tr("（无预览）", "(no preview)").to_string()
    } else {
        trace.preview.clone()
    };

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
            crate::i18n::tr("执行中", "Running"),
            theme::BRAND_50,
            theme::BRAND_600,
        ))
    });
    header = header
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
            toggle_panel_with_default(&toggle_key, default_open);
            cx.notify();
        }));
    card = card.child(header);

    if open {
        let scroll_key = format!("tool-scroll-{key}");
        let body_scroll = panel_scroll_handle(&scroll_key);
        if live {
            body_scroll.scroll_to_bottom();
        }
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
                        .h(px(TOOL_BODY_HEIGHT))
                        .overflow_y_scroll()
                        .child(
                            div()
                                .w_full()
                                .font_family(theme::mono_font())
                                .text_size(px(10.5))
                                .line_height(relative(1.4))
                                .text_color(c(theme::INK_2))
                                .child(SelectableText::new(body_id, preview.clone())),
                        ),
                )
                .child(h_flex().w_full().justify_end().child(copy_chip(copy_id, preview, cx))),
        );
    }

    card.into_any_element()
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

/// Multi-line composer: the chat input is a `TextareaState` so Enter inserts a
/// newline and ⌘/Ctrl+Enter (or the send button) submits.
pub fn render_composer(
    app: &mut App,
    window: &mut Window,
    compact: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    let input: Entity<TextareaState> = app.ws.ai_input.clone();
    let height = if compact { 70. } else { 96. };

    let box_div = div()
        .flex_1()
        .min_w_0()
        .rounded(px(10.))
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .overflow_hidden()
        .child(
            Textarea::new(&input)
                .appearance(false)
                .bordered(false)
                .h(px(height))
                .w_full()
                .p(px(10.))
                .text_size(px(12.))
                .text_color(c(theme::INK)),
        );

    let send = ui::btn_primary("chat-send", crate::i18n::tr("发送", "Send"))
        .h(px(34.))
        .px(px(14.))
        .on_click(cx.listener(|this, _, window, cx| {
            let text = this.ws.ai_input.read(cx).value().to_string();
            if text.trim().is_empty() {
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
            crate::i18n::tr(
                "Enter 换行，⌘/Ctrl + Enter 发送",
                "Enter for a new line, ⌘/Ctrl + Enter to send",
            ),
            10.5,
            theme::INK_4,
        ))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{
        clear_live, live_text, panel_open, panel_open_with_default, push_content, push_reasoning,
        reset_live, toggle_panel, toggle_panel_with_default, tool_panel_default_open,
        PANEL_DEFAULT_OPEN,
    };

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
    fn tool_panels_default_by_kind() {
        use crate::chat::ToolKind;
        // Editing a file stays expanded; reading / running starts collapsed.
        assert!(tool_panel_default_open(ToolKind::Edit));
        assert!(tool_panel_default_open(ToolKind::Write));
        assert!(!tool_panel_default_open(ToolKind::Read));
        assert!(!tool_panel_default_open(ToolKind::List));
        assert!(!tool_panel_default_open(ToolKind::Command));
        assert!(!tool_panel_default_open(ToolKind::Confirm));
        assert!(!tool_panel_default_open(ToolKind::Other));

        // The effective state follows the kind until the user clicks.
        let edit_key = "tool-default-edit";
        assert!(panel_open_with_default(
            edit_key,
            tool_panel_default_open(ToolKind::Edit)
        ));
        let read_key = "tool-default-read";
        assert!(!panel_open_with_default(
            read_key,
            tool_panel_default_open(ToolKind::Read)
        ));
        // First click on a collapsed read panel expands it.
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

    #[test]
    fn live_buffers_accumulate_and_clear() {
        let id = "live-buffer-test";
        reset_live(id);
        push_reasoning(id, "先想");
        push_reasoning(id, "一下");
        push_content(id, "你好");
        push_content(id, "世界");
        let (reasoning, content) = live_text(id);
        assert_eq!(reasoning, "先想一下");
        assert_eq!(content, "你好世界");
        clear_live(id);
        let (reasoning, content) = live_text(id);
        assert!(reasoning.is_empty());
        assert!(content.is_empty());
    }
}
