//! Developer mode: project-grouped conversation records and the full chat
//! interface (shared message cards, permission / chat-mode selectors and
//! requirement confirmation with options or custom "其他" input).

use gpui_kit::assets::IconName;
use gpui_kit::base::SelectableText;
use gpui_kit::component::input::{Input, InputState, Textarea};
use gpui_kit::component::{h_flex, v_flex, Sizable};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::{
    Activity, AiMessage, App, ChatMode, ChatTray, DevTab, PermissionMode, RequirementConfirmation,
    Role, ToolTrace,
};
use crate::chat::{self, ConfirmationKind};
use crate::theme;
use crate::ui::{self, c};

const SIDEBAR_W: f32 = 304.;

struct ConvSnapshot {
    id: String,
    title: String,
    updated_at: u64,
    permission: PermissionMode,
    mode: ChatMode,
    pending: bool,
}

struct ProjectSnapshot {
    path: String,
    name: String,
    last_opened_at: u64,
    conversations: Vec<ConvSnapshot>,
}

fn permission_style(mode: PermissionMode) -> (u32, u32, IconName) {
    match mode {
        PermissionMode::ReadOnly => (theme::SURFACE_SOFT, theme::INK_3, IconName::Eye),
        PermissionMode::Ask => (theme::AMBER_50, theme::AMBER_INK, IconName::Shield),
        PermissionMode::AutoEdit => (theme::BRAND_50, theme::BRAND_600, IconName::ShieldCheck),
        PermissionMode::FullAccess => (theme::RED_50, theme::RED_INK, IconName::ShieldAlert),
    }
}

fn mode_style(mode: ChatMode) -> (u32, u32, IconName) {
    match mode {
        ChatMode::Ask => (theme::SURFACE_SOFT, theme::INK_2, IconName::CircleQuestionMark),
        ChatMode::Edit => (theme::BRAND_50, theme::BRAND_600, IconName::SquarePen),
        ChatMode::Plan => (theme::AMBER_50, theme::AMBER_INK, IconName::ListTodo),
        ChatMode::Debug => (theme::RED_50, theme::RED_INK, IconName::Bug),
    }
}

// -------------------------------------------------------------------------
// Full chat page: left project-grouped conversation records + right chat
// -------------------------------------------------------------------------

pub fn render(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let now = chat::now_ms();
    let mut projects: Vec<ProjectSnapshot> = app
        .chat
        .projects
        .iter()
        .map(|project| ProjectSnapshot {
            path: project.path.clone(),
            name: project.name.clone(),
            last_opened_at: project.last_opened_at,
            conversations: project
                .sorted_conversations()
                .into_iter()
                .map(|conv| ConvSnapshot {
                    id: conv.id.clone(),
                    title: conv.title.clone(),
                    updated_at: conv.updated_at,
                    permission: conv.permission.effective(conv.mode),
                    mode: conv.mode,
                    pending: conv.pending_confirmation_index().is_some(),
                })
                .collect(),
        })
        .collect();
    projects.sort_by(|a, b| b.last_opened_at.cmp(&a.last_opened_at));

    let active_project = app.active_project.clone();
    let active_conv_id = app.chat.active_conversation.clone();
    let collapsed = app.chat_collapsed.clone();

    let sidebar = project_sidebar(
        projects,
        &active_project,
        &active_conv_id,
        &collapsed,
        now,
        cx,
    );

    let active = app.active_conversation().cloned();
    let main: AnyElement = match active {
        Some(conv) => {
            let project_name = app
                .chat
                .projects
                .iter()
                .find(|p| p.path == app.active_project)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| app.ws.folder_name.clone());
            let project_path = app.active_project.clone();
            let title = conv.title.clone();
            let header = ui::h_flex()
                .h(px(46.))
                .w_full()
                .flex_shrink_0()
                .px(px(20.))
                .gap(px(10.))
                .items_center()
                .border_b_1()
                .border_color(c(theme::LINE))
                .child(
                    div()
                        .size(px(28.))
                        .rounded(px(8.))
                        .bg(c(theme::BRAND_50))
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .child(ui::icon(IconName::Sparkles, 14., theme::BRAND_600)),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(1.))
                        .child(ui::tb(title, 13., theme::INK, ui::ui_semibold()))
                        .child(div().min_w_0().overflow_hidden().child(ui::t(
                            format!("{project_name} · {project_path}"),
                            10.5,
                            theme::INK_4,
                        ))),
                )
                .child(
                    ui::btn_outline("chat-open-code", crate::i18n::tr("代码工作台", "Code workbench"))
                        .h(px(28.))
                        .px(px(10.))
                        .child(ui::icon(IconName::Code, 12., theme::INK_3))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.dev_tab = DevTab::Workbench;
                            this.activity = Activity::Code;
                            cx.notify();
                        })),
                );

            let notice = app.dev_notice.clone();
            let mut column = v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .bg(c(theme::SURFACE))
                .child(header);
            if let Some(note) = notice {
                column = column.child(
                    h_flex()
                        .w_full()
                        .flex_shrink_0()
                        .px(px(20.))
                        .py(px(7.))
                        .gap(px(7.))
                        .items_center()
                        .bg(c(theme::BRAND_50))
                        .border_b_1()
                        .border_color(c(theme::LINE_SOFT))
                        .child(ui::icon(IconName::Info, 12., theme::BRAND_600))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(ui::t(note, 11.5, theme::INK_2)),
                        )
                        .child(
                            div()
                                .id("chat-notice-close")
                                .size(px(20.))
                                .rounded(px(5.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(|h| h.bg(c(theme::BRAND)))
                                .child(ui::icon(IconName::X, 11., theme::INK_3))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dev_notice = None;
                                    cx.notify();
                                })),
                        ),
                );
            }
            column
                .child(render_messages(app, false, cx))
                .child(render_bottom(app, window, cx, false, true))
                .into_any_element()
        }
        None => v_flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(c(theme::SURFACE))
            .items_center()
            .justify_center()
            .gap(px(10.))
            .child(ui::icon(IconName::MessagesSquare, 32., theme::INK_4))
            .child(ui::tb(crate::i18n::tr("还没有对话", "No conversations yet"), 14., theme::INK, ui::ui_medium()))
            .child(ui::t(
                crate::i18n::tr("在左侧选择对话记录，或新建一个对话开始描述需求。", "Select a conversation on the left, or create a new one to describe your request."),
                12.,
                theme::INK_3,
            ))
            .child(
                ui::btn_primary("chat-empty-new", crate::i18n::tr("新建对话", "New chat")).on_click(cx.listener(
                    |this, _, window, cx| this.new_conversation(window, cx),
                )),
            )
            .into_any_element(),
    };

    h_flex()
        .size_full()
        .items_stretch()
        .bg(c(theme::SURFACE))
        .child(sidebar)
        .child(ui::vline(theme::LINE))
        .child(main)
        .into_any_element()
}

fn project_sidebar(
    projects: Vec<ProjectSnapshot>,
    active_project: &str,
    active_conv_id: &Option<String>,
    collapsed: &std::collections::HashSet<String>,
    now: u64,
    cx: &mut Context<App>,
) -> AnyElement {
    let mut sidebar = v_flex()
        .w(px(SIDEBAR_W))
        .h_full()
        .flex_shrink_0()
        .bg(c(theme::SURFACE_SOFT))
        .border_r_1()
        .border_color(c(theme::LINE));

    let header = ui::h_flex()
        .h(px(46.))
        .w_full()
        .flex_shrink_0()
        .px(px(12.))
        .gap(px(6.))
        .items_center()
        .border_b_1()
        .border_color(c(theme::LINE))
        .child(ui::icon(IconName::MessagesSquare, 14., theme::BRAND_600))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(ui::tb(crate::i18n::tr("项目与对话", "Projects & chats"), 12.5, theme::INK, ui::ui_semibold())),
        )
        .child(
            ui::icon_btn(
                "chat-open-dir",
                IconName::FolderPlus,
                theme::INK_3,
                theme::LINE_SOFT,
            )
            .on_click(cx.listener(|this, _, window, cx| this.pick_work_dir(window, cx))),
        );
    sidebar = sidebar.child(header);

    let mut list = v_flex()
        .id("chat-projects-scroll")
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scroll()
        .py(px(6.));

    let mut project_counter = 0usize;
    let mut row_counter = 0usize;
    for project in projects {
        let is_collapsed = collapsed.contains(&project.path);
        let is_active_project = project.path == active_project;
        let path_for_toggle = project.path.clone();
        let path_for_new = project.path.clone();
        let project_name = project.name.clone();
        let path_display = chat::truncate_chars(&project.path, 36);
        let conv_count = project.conversations.len();
        let project_index = project_counter;
        project_counter += 1;

        let group_header = ui::h_flex()
            .id(("project-header", project_index))
            .w_full()
            .px(px(10.))
            .pt(px(8.))
            .pb(px(3.))
            .gap(px(6.))
            .items_center()
            .cursor_pointer()
            .hover(|s| s.bg(c(theme::SURFACE)))
            .child(ui::icon(
                if is_collapsed {
                    IconName::ChevronRight
                } else {
                    IconName::ChevronDown
                },
                12.,
                theme::INK_4,
            ))
            .child(ui::icon(
                IconName::Folder,
                13.,
                if is_active_project {
                    theme::BRAND_600
                } else {
                    theme::INK_3
                },
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(ui::tb(
                        project_name,
                        12.,
                        if is_active_project {
                            theme::INK
                        } else {
                            theme::INK_2
                        },
                        ui::ui_medium(),
                    )),
            )
            .when(is_active_project, |s| s.child(ui::dot(theme::BRAND_600)))
            .child(ui::pill(
                format!("{conv_count}"),
                theme::LINE_SOFT,
                theme::INK_3,
            ))
            .child(
                div()
                    .id(("project-new-conv", project_index))
                    .occlude()
                    .size(px(20.))
                    .rounded(px(5.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .hover(|s| s.bg(c(theme::LINE_SOFT)))
                    .child(ui::icon(IconName::MessageSquarePlus, 12., theme::INK_3))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.new_conversation_in_project(&path_for_new, window, cx);
                    })),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_project_group(&path_for_toggle, cx);
            }));
        list = list.child(group_header);
        list = list.child(
            div()
                .w_full()
                .pl(px(36.))
                .pr(px(10.))
                .pb(px(6.))
                .overflow_hidden()
                .child(ui::mono(path_display, 10., theme::INK_4)),
        );

        if !is_collapsed {
            if project.conversations.is_empty() {
                list = list.child(
                    div()
                        .px(px(36.))
                        .py(px(6.))
                        .child(ui::t(crate::i18n::tr("暂无对话", "No conversations"), 11., theme::INK_4)),
                );
            }
            for conv in project.conversations {
                let is_active =
                    active_conv_id.as_deref() == Some(conv.id.as_str()) && is_active_project;
                let row_index = row_counter;
                row_counter += 1;
                let conv_id = conv.id.clone();
                let (perm_bg, perm_fg, perm_icon) = permission_style(conv.permission);
                let time = chat::format_relative(conv.updated_at, now);

                let title_color = if is_active {
                    theme::BRAND_600
                } else {
                    theme::INK
                };
                let row = ui::h_flex()
                    .id(("conv-row", row_index))
                    .mx(px(6.))
                    .px(px(8.))
                    .py(px(7.))
                    .gap(px(8.))
                    .items_start()
                    .rounded(px(8.))
                    .cursor_pointer()
                    .when(is_active, |s| s.bg(c(theme::BRAND_50)))
                    .when(!is_active, |s| s.hover(|h| h.bg(c(theme::SURFACE))))
                    .child(
                        div()
                            .mt(px(1.))
                            .size(px(20.))
                            .rounded(px(6.))
                            .bg(c(if is_active {
                                theme::BRAND_600
                            } else {
                                theme::SURFACE
                            }))
                            .border_1()
                            .border_color(c(if is_active {
                                theme::BRAND_600
                            } else {
                                theme::LINE
                            }))
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .child(ui::icon(
                                IconName::MessageSquare,
                                11.,
                                if is_active {
                                    theme::SURFACE
                                } else {
                                    theme::INK_3
                                },
                            )),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(3.))
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .child(ui::tb(
                                        conv.title.clone(),
                                        12.,
                                        title_color,
                                        if is_active {
                                            ui::ui_semibold()
                                        } else {
                                            ui::ui_medium()
                                        },
                                    )),
                            )
                            .child(
                                ui::h_flex()
                                    .w_full()
                                    .gap(px(5.))
                                    .items_center()
                                    .child(div().size(px(15.)).rounded(px(4.)).bg(c(perm_bg)).flex().items_center().justify_center().child(ui::icon(perm_icon, 9., perm_fg)))
                                    .child(ui::t(conv.permission.effective(conv.mode).label(), 10., theme::INK_3))
                                    .child(ui::t("·", 10., theme::INK_4))
                                    .child(ui::t(conv.mode.label(), 10., theme::INK_3))
                                    .child(div().flex_1())
                                    .when(conv.pending, |s| {
                                        s.child(ui::pill(
                                            crate::i18n::tr("待确认", "Pending"),
                                            theme::AMBER_50,
                                            theme::AMBER_INK,
                                        ))
                                    })
                                    .when(!conv.pending, |s| {
                                        s.child(ui::t(time, 10., theme::INK_4))
                                    }),
                            ),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select_conversation(&conv_id, window, cx);
                    }));
                list = list.child(row);
            }
        }
        list = list.child(
            div()
                .mx(px(10.))
                .my(px(4.))
                .child(ui::hline(theme::LINE_SOFT)),
        );
    }

    list = list.child(
        div()
            .px(px(12.))
            .py(px(8.))
            .child(ui::t(
                crate::i18n::tr("打开的工作目录会自动创建为项目；不同目录对应不同项目，对话记录按项目分组保存。", "Opened directories become projects automatically; each directory is a separate project and chats are grouped by project."),
                10.5,
                theme::INK_4,
            )),
    );

    sidebar.child(list).into_any_element()
}

// -------------------------------------------------------------------------
// Shared message list
// -------------------------------------------------------------------------

pub fn render_messages(
    app: &mut App,
    compact: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    let messages: Vec<AiMessage> = app
        .active_conversation()
        .map(|conv| conv.messages.clone())
        .unwrap_or_default();
    let applied_idx = messages
        .iter()
        .rposition(|m| m.role == Role::Ai && m.applied && !m.patches.is_empty());
    let prompt_idx = messages.iter().rposition(|m| m.commit_prompt);
    let other_target = app.chat_other_target.clone();
    let conv_id = app.chat.active_conversation.clone().unwrap_or_default();
    let other_input = app.chat_other_input.clone();
    let responding = app.chat_responding.contains(&conv_id);
    let message_count = messages.len();
    let live_output = app.chat_live.get(&conv_id).cloned().unwrap_or_default();
    let retry_state = app.chat_retry.get(&conv_id).cloned();
    // Child index of every user message inside the scrolling list, used by the
    // right-hand quick jump rail.
    let user_positions: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(_, m)| m.role == Role::User)
        .map(|(index, _)| index)
        .collect();

    // Scroll handle of the message list: stay pinned to the bottom while the
    // reply streams, but stop pulling once the user scrolled up to read
    // history. The compact panel and the full chat page keep separate
    // positions, and the follow state is remembered across frames so one big
    // append (an expanded tool panel, a whole reply landing at once) does not
    // drop the pin. `user_positions.len()` bumps when a message is sent, which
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

    for (index, msg) in messages.into_iter().enumerate() {
        match msg.role {
            Role::User => {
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
                                    .child(SelectableText::new(
                                        (
                                            if compact {
                                                "compact-user-msg"
                                            } else {
                                                "chat-user-msg"
                                            },
                                            index,
                                        ),
                                        msg.text.clone(),
                                    )),
                            ),
                        )
                        .child(copy_button(
                            (
                                if compact {
                                    "compact-copy-user"
                                } else {
                                    "chat-copy-user"
                                },
                                index,
                            ),
                            msg.text,
                            cx,
                        )),
                );
            }
            Role::Ai => {
                let has_text = !msg.text.trim().is_empty();
                let mut body = v_flex()
                    .flex_1()
                    .min_w_0()
                    .max_w(px(if compact { 224. } else { 760. }))
                    .gap(px(6.));

                // Timeline of this reply: each round's thinking, tool calls and
                // confirmation card render in the order they happened, so a
                // confirmation stays right where the model asked it.
                for (round_index, round) in msg.rounds.iter().enumerate() {
                    if !round.reasoning.trim().is_empty() {
                        body = body.child(crate::chat_live::render_thinking_panel(
                            format!("{conv_id}:m{index}:r{round_index}:think"),
                            round.reasoning.clone(),
                            false,
                            crate::chat_live::PANEL_DEFAULT_OPEN,
                            cx,
                        ));
                    }
                    // Text the model streamed before the tool calls of this
                    // round: kept in place so the timeline reads in order
                    // instead of collapsing into the final answer.
                    if !round.content.trim().is_empty() {
                        body = body.child(
                            div()
                                .w_full()
                                .text_size(px(12.))
                                .line_height(relative(1.5))
                                .text_color(c(theme::INK_2))
                                .child(SelectableText::new(
                                    (
                                        if compact {
                                            "compact-round-text"
                                        } else {
                                            "chat-round-text"
                                        },
                                        ((index as u64) << 16) | round_index as u64,
                                    ),
                                    round.content.clone(),
                                )),
                        );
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

                // 最终回答显示在最新处，也就是思考与工具输出之下。
                if has_text {
                    body = body.child(
                        div()
                            .text_size(px(12.))
                            .line_height(relative(1.5))
                            .text_color(c(theme::INK_2))
                            .child(SelectableText::new(
                                (
                                    if compact {
                                        "compact-ai-msg"
                                    } else {
                                        "chat-ai-msg"
                                    },
                                    index,
                                ),
                                msg.text.clone(),
                            )),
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
                        msg.text.clone(),
                        cx,
                    ));
                }

                if !responding
                    && retry_state
                        .as_ref()
                        .is_some_and(|state| state.message_index == index)
                {
                    if let Some(state) = retry_state.as_ref() {
                        let max = crate::app::AUTO_RETRY_MAX;
                        let (status_text, retry_label) = match state.seconds_left {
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
                }

                if !msg.patches.is_empty() {
                    let mut patch_card = v_flex()
                        .w_full()
                        .rounded(px(8.))
                        .bg(c(theme::SURFACE_SOFT))
                        .border_1()
                        .border_color(c(theme::LINE_SOFT))
                        .p(px(8.))
                        .gap(px(4.));
                    for patch in &msg.patches {
                        patch_card = patch_card.child(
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
            .max_w(px(if compact { 224. } else { 760. }))
            .pt(px(2.))
            .gap(px(5.));

        // Finished rounds of this turn keep their chronological timeline.
        for (round_index, round) in live_output.rounds.iter().enumerate() {
            if !round.reasoning.trim().is_empty() {
                live_body = live_body.child(crate::chat_live::render_thinking_panel(
                    format!("{conv_id}:live{message_count}:r{round_index}:think"),
                    round.reasoning.clone(),
                    false,
                    crate::chat_live::PANEL_DEFAULT_OPEN,
                    cx,
                ));
            }
            // Text streamed before the tool calls of that round stays above
            // them, matching the order it was produced in.
            if !round.content.trim().is_empty() {
                live_body = live_body.child(
                    div()
                        .w_full()
                        .text_size(px(12.))
                        .line_height(relative(1.5))
                        .text_color(c(theme::INK_2))
                        .child(SelectableText::new(
                            (
                                if compact {
                                    "compact-live-round-text"
                                } else {
                                    "chat-live-round-text"
                                },
                                ((message_count as u64) << 16) | round_index as u64,
                            ),
                            round.content.clone(),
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
        if !live_output.current_reasoning.trim().is_empty() {
            live_body = live_body.child(crate::chat_live::render_thinking_panel(
                format!("{conv_id}:live{message_count}:cur:think"),
                live_output.current_reasoning.clone(),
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
        // 流式正文同样显示在最新处（思考与工具输出之下）。
        if !live_output.current_content.trim().is_empty() {
            live_body = live_body.child(
                div()
                    .w_full()
                    .text_size(px(12.))
                    .line_height(relative(1.5))
                    .text_color(c(theme::INK_2))
                    .child(SelectableText::new(
                        (
                            if compact {
                                "compact-live-text"
                            } else {
                                "chat-live-text"
                            },
                            message_count,
                        ),
                        live_output.current_content.clone(),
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
                .child(ui::icon(IconName::LoaderCircle, 12., theme::BRAND_600))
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

    // 右侧快捷跳转：编号按钮对应每条用户消息，另有“顶部/最新”按钮快速滚动。
    if !compact && !user_positions.is_empty() {
        let mut rail = v_flex()
            .absolute()
            .top(px(12.))
            .right(px(14.))
            .gap(px(4.))
            .items_center();
        let to_top = scroll.clone();
        rail = rail.child(
            div()
                .id("chat-jump-top")
                .mb(px(2.))
                .h(px(20.))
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
                    to_top.scroll_to_item(0);
                    cx.notify();
                })),
        );
        let start = user_positions.len().saturating_sub(14);
        for (ordinal, child_index) in user_positions.iter().enumerate().skip(start) {
            let handle = scroll.clone();
            let target = *child_index;
            rail = rail.child(
                div()
                    .id(("chat-jump-user", ordinal))
                    .size(px(18.))
                    .rounded(px(9.))
                    .bg(c(theme::SURFACE_SOFT))
                    .border_1()
                    .border_color(c(theme::LINE))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(c(theme::BRAND)).border_color(c(theme::BRAND_600)))
                    .child(ui::t(format!("{}", ordinal + 1), 9.5, theme::INK_3))
                    .on_click(cx.listener(move |_this, _, _, cx| {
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
    }

    wrapper.into_any_element()
}

fn copy_button(
    id: impl Into<ElementId>,
    text: String,
    cx: &mut Context<App>,
) -> Stateful<Div> {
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
        .child(crate::i18n::tr("复制", "Copy"))
        .on_click(cx.listener(move |_this, _, _window, cx| {
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text.clone()));
            cx.notify();
        }))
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
            .child(copy_button(("confirm-copy", card_id), copy_text, cx))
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
            .child(SelectableText::new(
                ("confirm-question", card_id),
                conf.question.clone(),
            )),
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
    col = col.child(render_context_row(app, compact));
    if show_chips {
        col = col.child(render_chips(cx));
    }
    col = col.child(render_composer_row(app, compact, cx));
    col.into_any_element()
}

/// Context usage of the active conversation against the active model's window.
/// Returns `(used, remaining, total)` in estimated tokens.
fn context_usage_stats(app: &App) -> (u64, u64, u64) {
    let total = app.prefs.active_model_context_size().max(1);
    let used = app
        .active_conversation()
        .map(chat::conversation_tokens)
        .unwrap_or(0)
        .min(total);
    (used, total.saturating_sub(used), total)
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

fn render_context_row(app: &App, compact: bool) -> AnyElement {
    let (used, remaining, total) = context_usage_stats(app);
    let label = if compact {
        crate::trf!("上下文 已用 {} · 剩余 {}", "Context used {} · remaining {}", chat::format_token_count(used),
            chat::format_token_count(remaining))
    } else {
        crate::trf!("上下文 已用 {} · 剩余 {}（共 {}）", "Context used {} · remaining {} (total {})", chat::format_token_count(used),
            chat::format_token_count(remaining),
            chat::format_token_count(total))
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
            .child(context_ring(used, total))
            .child(ui::t(label, 10.5, theme::INK_3)),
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
    let action_button = if responding {
        div()
            .id("ai-stop")
            .size(px(if compact { 28. } else { 32. }))
            .rounded(px(7.))
            .bg(c(theme::BRAND))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|s| s.bg(c(theme::BRAND_600)))
            .child(
                div()
                    .size(px(if compact { 9. } else { 10. }))
                    .rounded(px(2.))
                    .bg(c(theme::SURFACE)),
            )
            .on_click(cx.listener(|this, _, _window, cx| {
                this.stop_ai_message(cx);
            }))
    } else {
        div()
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
            }))
    };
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
                        Textarea::new(&app.ws.ai_input)
                            .appearance(false)
                            .bordered(false)
                            .h(px(if compact { 58. } else { 72. }))
                            .w_full()
                            .px(px(6.))
                            .text_size(px(if compact { 12. } else { 12.5 }))
                            .text_color(c(theme::INK)),
                    ),
                )
                .child(action_button),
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
        .child(
            v_flex()
                .gap(px(6.))
                .child(ui::eyebrow(crate::i18n::tr("工作目录路径", "Working directory path"), theme::INK_3))
                .child(ui::field(
                    &app.open_dir_input,
                    "open-dir-input",
                    36.,
                    theme::SURFACE_SOFT,
                    theme::LINE,
                    theme::INK,
                )),
        );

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
