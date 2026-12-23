//! Developer mode shell: left project / conversation sidebar, 46px top bar,
//! 26px status bar, 64px right navigation rail and the content dispatch
//! (V1 workbench / V2 Git / V3-V4 remote / V5 settings).
//!
//! Layout:  [ 项目与对话 ] | [ topbar / content / status ] | [ 导航菜单 ]

use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use std::time::Duration;

use crate::app::{Activity, App, DevTab, ProjectTab, RemoteScreen};
use crate::chat;
use crate::prefs::UiMode;
use crate::theme;
use crate::ui::{self, c};

const RAIL_W: f32 = 64.;
const SIDEBAR_W: f32 = 288.;
const TOPBAR_H: f32 = 46.;
const STATUSBAR_H: f32 = 26.;

pub fn render(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    // Viewing a chat clears the green "finished reply" dot of that conversation.
    if app.activity == Activity::Chat && app.dev_tab == DevTab::Workbench {
        app.clear_active_conversation_unread(cx);
    }
    // Every spinner of the shell is drawn below, so this is where the repaints
    // that turn them are kept coming while one is on screen.
    app.ensure_spin_ticker(cx);
    let sidebar = project_sidebar(app, cx);
    let topbar = top_bar(app, window, cx);
    let content: AnyElement = match app.dev_tab {
        DevTab::Workbench if app.activity == Activity::Chat => chat_page(app, window, cx),
        DevTab::Workbench => crate::views::workbench::render(app, window, cx),
        DevTab::Git => git_page(app, window, cx),
        DevTab::Remote => crate::views::remote::render(app, window, cx),
        DevTab::Settings => crate::views::settings::render(app, window, cx),
        DevTab::Project => crate::views::project::render(app, window, cx),
    };
    let status = status_bar(app, cx);
    let rail = nav_rail(app, window, cx);

    let mut root = h_flex()
        .size_full()
        .relative()
        .items_stretch()
        .bg(c(theme::SURFACE))
        .child(sidebar)
        .child(ui::vline(theme::LINE))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(topbar)
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .overflow_hidden()
                        .child(content),
                )
                .child(status),
        )
        .child(ui::vline(theme::LINE))
        .child(rail);

    // Overlay menus (avatar / more).
    if app.avatar_menu_open {
        root = root
            .child(
                div()
                    .id("avatar-menu-backdrop")
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .occlude()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.avatar_menu_open = false;
                        cx.notify();
                    })),
            )
            .child(avatar_menu(app, window, cx));
    }
    if let Some(path) = app.project_delete_confirm.clone() {
        let name = app
            .chat
            .projects
            .iter()
            .find(|project| project.path == path)
            .map(|project| project.name.clone())
            .unwrap_or_else(|| path.clone());
        root = root.child(project_delete_dialog(&path, &name, cx));
    }
    if let Some(conv_id) = app.conversation_delete_confirm.clone() {
        let title = app
            .chat
            .conversation(&conv_id)
            .map(|conv| conv.title.clone())
            .unwrap_or_default();
        root = root.child(conversation_delete_dialog(&conv_id, &title, cx));
    }
    if app.more_menu_open {
        root = root
            .child(
                div()
                    .id("more-menu-backdrop")
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .occlude()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.more_menu_open = false;
                        cx.notify();
                    })),
            )
            .child(more_menu(app, window, cx));
    }

    root.into_any_element()
}

// -------------------------------------------------------------------------
// Left sidebar: projects & conversations
// -------------------------------------------------------------------------

struct ConvSnapshot {
    id: String,
    title: String,
    updated_at: u64,
    pending: bool,
    /// A model turn is running for this conversation (spinning icon).
    responding: bool,
    /// A reply finished while the conversation was not on screen (green dot).
    unread: bool,
}

struct ProjectSnapshot {
    path: String,
    name: String,
    remote: bool,
    /// The group shows every conversation instead of the default preview.
    expanded: bool,
    conversations: Vec<ConvSnapshot>,
}

/// Left-hand avatar of a chat row: a plain chat glyph. The conversation status
/// lives next to the title instead, see `conv_status_indicator`.
fn conv_avatar(is_active: bool) -> impl IntoElement {
    let box_bg = if is_active {
        theme::BRAND_600
    } else {
        theme::SURFACE
    };
    let box_border = if is_active {
        theme::BRAND_600
    } else {
        theme::LINE
    };
    let icon_hex = if is_active {
        theme::SURFACE
    } else {
        theme::INK_3
    };

    div()
        .flex_shrink_0()
        .child(
            div()
                .size(px(20.))
                .rounded(px(6.))
                .bg(c(box_bg))
                .border_1()
                .border_color(c(box_border))
                .flex()
                .items_center()
                .justify_center()
                .child(ui::icon(IconName::MessageSquare, 11., icon_hex)),
        )
}

/// Status icon drawn to the right of the chat title: a spinning loader while a
/// turn is running, or a green dot once a reply finished and the conversation
/// has not been opened since.
fn conv_status_indicator(responding: bool, unread: bool) -> impl IntoElement {
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .when(responding, |s| {
            s.child(ui::spinning_icon(
                IconName::LoaderCircle,
                12.,
                theme::BRAND_600,
            ))
        })
        .when(!responding && unread, |s| {
            s.child(
                div()
                    .size(px(7.))
                    .rounded(px(999.))
                    .bg(c(theme::GREEN)),
            )
        })
}

fn project_sidebar(app: &mut App, cx: &mut Context<App>) -> AnyElement {
    let now = chat::now_ms();
    // Conversations with a turn in flight, plus failed turns waiting for their
    // automatic retry: both count as "in progress" (spinning icon).
    let responding_ids: Vec<String> = app
        .chat_responding
        .iter()
        .cloned()
        .chain(
            app.chat_retry
                .iter()
                .filter(|(_, state)| state.seconds_left.is_some())
                .map(|(id, _)| id.clone()),
        )
        .collect();
    let projects: Vec<ProjectSnapshot> = app
        .chat
        .sidebar_projects()
        .iter()
        .map(|project| ProjectSnapshot {
            path: project.path.clone(),
            name: project.name.clone(),
            remote: project.remote.is_some(),
            expanded: app.chat_expanded.contains(&project.path),
            conversations: project
                .sorted_conversations()
                .into_iter()
                .map(|conv| ConvSnapshot {
                    id: conv.id.clone(),
                    title: conv.title.clone(),
                    updated_at: conv.updated_at,
                    pending: conv.pending_confirmation_index().is_some(),
                    responding: responding_ids.contains(&conv.id),
                    unread: conv.unread,
                })
                .collect(),
        })
        .collect();

    let active_project = app.active_project.clone();
    let active_conv_id = app.chat.active_conversation.clone();
    let collapsed = app.chat_collapsed.clone();

    let mut sidebar = v_flex()
        .w(px(SIDEBAR_W))
        .h_full()
        .flex_shrink_0()
        .bg(c(theme::SURFACE_SOFT));

    let header = ui::h_flex()
        .h(px(TOPBAR_H))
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
                .child(ui::tb(
                    crate::i18n::tr("项目与对话", "Projects & chats"),
                    12.5,
                    theme::INK,
                    ui::ui_semibold(),
                )),
        )
        .child(
            ui::icon_btn(
                "chat-open-dir",
                IconName::FolderPlus,
                theme::INK_3,
                theme::LINE_SOFT,
            )
            .on_click(cx.listener(|this, _, window, cx| this.open_dir_modal(window, cx))),
        );
    sidebar = sidebar.child(header);
    sidebar = sidebar.child(chat_search_box(app, cx));

    // While a search query is present the sidebar lists the matching messages
    // instead of the project tree.
    if !app.chat_search_query.trim().is_empty() {
        sidebar = sidebar.child(chat_search_scope_row(app, cx));
        return sidebar.child(chat_search_results(app, cx)).into_any_element();
    }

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
        let is_expanded = project.expanded;
        let is_active_project = project.path == active_project;
        let path_for_collapse = project.path.clone();
        let path_for_toggle = project.path.clone();
        let path_for_new = project.path.clone();
        let path_for_name = project.path.clone();
        let path_for_menu = project.path.clone();
        let project_name = project.name.clone();
        let conv_count = project.conversations.len();
        let is_remote = project.remote;
        let menu_open = app.project_menu.as_deref() == Some(project.path.as_str());
        let project_index = project_counter;
        project_counter += 1;

        let group_header = ui::h_flex()
            .id(("project-header", project_index))
            .w_full()
            .flex_shrink_0()
            .px(px(10.))
            .pt(px(8.))
            .pb(px(6.))
            .gap(px(6.))
            .items_center()
            .cursor_pointer()
            .hover(|s| s.bg(c(theme::SURFACE)))
            .child(
                div()
                    .id(("project-collapse", project_index))
                    .occlude()
                    .size(px(16.))
                    .rounded(px(4.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .hover(|s| s.bg(c(theme::LINE_SOFT)))
                    .child(ui::icon(
                        if is_collapsed {
                            IconName::ChevronRight
                        } else {
                            IconName::ChevronDown
                        },
                        12.,
                        theme::INK_4,
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle_project_group(&path_for_collapse, cx);
                    })),
            )
            .child(ui::icon(
                if is_remote {
                    IconName::Globe
                } else {
                    IconName::Folder
                },
                13.,
                if is_active_project {
                    theme::BRAND_600
                } else {
                    theme::INK_3
                },
            ))
            // Clicking the project name expands / collapses its chat list.
            .child(
                div()
                    .id(("project-name", project_index))
                    .occlude()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .cursor_pointer()
                    .child(ui::tb(
                        project_name,
                        12.,
                        if is_active_project {
                            theme::INK
                        } else {
                            theme::INK_2
                        },
                        ui::ui_medium(),
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle_project_group(&path_for_name, cx);
                    })),
            )
            // Multi-level menu: project details / browse files / terminal /
            // artifacts / delete.
            .child(
                div()
                    .id(("project-more", project_index))
                    .occlude()
                    .size(px(20.))
                    .rounded(px(5.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .when(menu_open, |s| s.bg(c(theme::LINE_SOFT)))
                    .hover(|s| s.bg(c(theme::LINE_SOFT)))
                    .child(ui::icon(IconName::EllipsisVertical, 12., theme::INK_3))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.project_menu = if this.project_menu.as_deref()
                            == Some(path_for_menu.as_str())
                        {
                            None
                        } else {
                            Some(path_for_menu.clone())
                        };
                        cx.notify();
                    })),
            )
            .when(is_active_project, |s| s.child(ui::dot(theme::BRAND_600)))
            .when(is_remote, |s| {
                s.child(ui::pill(
                    crate::i18n::tr("远程", "Remote"),
                    theme::BRAND_50,
                    theme::BRAND_600,
                ))
            })
            .child(ui::pill(format!("{conv_count}"), theme::LINE_SOFT, theme::INK_3))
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

        // Header + dropdown menu share one positioned wrapper so the menu drops
        // down right below the row that opened it. The menu itself is deferred:
        // it keeps its layout next to the row but paints after the whole list,
        // otherwise the following chat rows would draw on top of it.
        let mut group = v_flex()
            .relative()
            .w_full()
            .flex_shrink_0()
            .child(group_header);
        if menu_open {
            group = group.child(deferred(project_menu_card(&project.path, cx)));
        }
        list = list.child(group);

        if !is_collapsed {
            if project.conversations.is_empty() {
                list = list.child(
                    div()
                        .flex_shrink_0()
                        .px(px(36.))
                        .py(px(6.))
                        .child(ui::t(
                            crate::i18n::tr("暂无对话", "No conversations"),
                            11.,
                            theme::INK_4,
                        )),
                );
            }
            // A group shows at most CONVERSATION_PREVIEW_LIMIT chats until the
            // user expands it with the "更多" row below the list.
            let visible = chat::visible_conversation_count(conv_count, is_expanded);
            for conv in project.conversations.into_iter().take(visible) {
                let is_active =
                    active_conv_id.as_deref() == Some(conv.id.as_str()) && is_active_project;
                let row_index = row_counter;
                row_counter += 1;
                let conv_id = conv.id.clone();
                let delete_conv_id = conv.id.clone();
                let time = chat::format_relative(conv.updated_at, now);

                let title_color = if is_active {
                    theme::BRAND_600
                } else {
                    theme::INK
                };
                // Single-line row: avatar, title (+ status icon), then the time
                // (or the pending pill) and the delete button.
                let row = ui::h_flex()
                    .id(("conv-row", row_index))
                    .flex_shrink_0()
                    .mx(px(6.))
                    .px(px(8.))
                    .py(px(7.))
                    .gap(px(8.))
                    .items_center()
                    .rounded(px(8.))
                    .cursor_pointer()
                    .when(is_active, |s| s.bg(c(theme::BRAND_50)))
                    .when(!is_active, |s| s.hover(|h| h.bg(c(theme::SURFACE))))
                    .child(conv_avatar(is_active))
                    .child(
                        ui::h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(5.))
                            .items_center()
                            .child(
                                div()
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
                            .when(conv.responding || conv.unread, |s| {
                                s.child(conv_status_indicator(conv.responding, conv.unread))
                            })
                            .child(div().flex_1())
                            .when(conv.pending, |s| {
                                s.child(ui::pill(
                                    crate::i18n::tr("待确认", "Pending"),
                                    theme::AMBER_50,
                                    theme::AMBER_INK,
                                ))
                            })
                            .when(!conv.pending, |s| s.child(ui::t(time, 10., theme::INK_4))),
                    )
                    // Delete this conversation (always visible, dimmed until
                    // the pointer is over the button or the row is hovered).
                    .child(
                        div()
                            .id(("conv-delete", row_index))
                            .occlude()
                            .size(px(20.))
                            .rounded(px(5.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .cursor_pointer()
                            .opacity(0.5)
                            .hover(|s| s.opacity(1.).bg(c(theme::RED_50)))
                            .child(ui::icon(IconName::Trash, 11., theme::INK_4))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.request_delete_conversation(&delete_conv_id, cx);
                            })),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.dev_tab = DevTab::Workbench;
                        this.activity = Activity::Chat;
                        this.select_conversation(&conv_id, window, cx);
                    }));
                list = list.child(row);
            }

            // Groups longer than the preview limit get a "更多 / 收起" row
            // under their list: expand to see every chat, collapse back to
            // the newest few.
            if conv_count > chat::CONVERSATION_PREVIEW_LIMIT {
                let hidden = conv_count - chat::CONVERSATION_PREVIEW_LIMIT;
                let path_for_expand = project.path.clone();
                let label = if is_expanded {
                    crate::trf!("收起", "Show less")
                } else {
                    crate::trf!("更多 {hidden} 条", "{hidden} more", hidden = hidden)
                };
                let more_row = ui::h_flex()
                    .id(("conv-more", project_index))
                    .flex_shrink_0()
                    .mx(px(6.))
                    .pl(px(36.))
                    .pr(px(8.))
                    .py(px(5.))
                    .gap(px(5.))
                    .items_center()
                    .rounded(px(8.))
                    .cursor_pointer()
                    .hover(|h| h.bg(c(theme::SURFACE)))
                    .child(ui::icon(
                        if is_expanded {
                            IconName::ChevronUp
                        } else {
                            IconName::ChevronDown
                        },
                        11.,
                        theme::INK_4,
                    ))
                    .child(ui::tb(label, 11., theme::INK_3, ui::ui_medium()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.set_conversation_group_expanded(
                            &path_for_expand,
                            !is_expanded,
                            cx,
                        );
                    }));
                list = list.child(more_row);
            }
        }
        list = list.child(
            div()
                .flex_shrink_0()
                .mx(px(10.))
                .my(px(4.))
                .child(ui::hline(theme::LINE_SOFT)),
        );
    }

    list = list.child(
        div().px(px(12.)).py(px(8.)).child(ui::t(
            crate::i18n::tr(
                "打开的工作目录会自动创建为项目；不同目录对应不同项目，对话记录按项目分组保存。",
                "Opened directories become projects automatically; each directory is a separate project and chats are grouped by project.",
            ),
            10.5,
            theme::INK_4,
        )),
    );

    sidebar.child(list).into_any_element()
}

// -------------------------------------------------------------------------
// Sidebar search: conversation content
// -------------------------------------------------------------------------

/// Search box at the top of the sidebar. Typing searches the message content
/// of every conversation (or of the active project, see the scope chips).
fn chat_search_box(app: &mut App, cx: &mut Context<App>) -> AnyElement {
    let has_query = !app.chat_search_query.trim().is_empty();
    div()
        .w_full()
        .flex_shrink_0()
        .px(px(10.))
        .pt(px(8.))
        .pb(px(4.))
        .child(
            h_flex()
                .h(px(30.))
                .w_full()
                .gap(px(6.))
                .px(px(8.))
                .rounded(px(7.))
                .bg(c(theme::SURFACE))
                .border_1()
                .border_color(c(theme::LINE))
                .items_center()
                .child(ui::icon(IconName::Search, 12., theme::INK_4))
                .child(
                    div().flex_1().min_w_0().child(
                        Input::new(&app.chat_search_input)
                            .id("chat-search")
                            .appearance(false)
                            .bordered(false)
                            .h(px(28.))
                            .w_full()
                            .px(px(2.))
                            .text_size(px(12.))
                            .text_color(c(theme::INK)),
                    ),
                )
                .when(has_query, |s| {
                    s.child(
                        div()
                            .id("chat-search-clear")
                            .size(px(18.))
                            .rounded(px(5.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .cursor_pointer()
                            .hover(|h| h.bg(c(theme::LINE_SOFT)))
                            .child(ui::icon(IconName::X, 10., theme::INK_4))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.clear_chat_search(window, cx);
                            })),
                    )
                }),
        )
        .into_any_element()
}

/// Scope switch of the sidebar search: the active project or every project.
fn search_scope_chip(
    id: &'static str,
    label: &'static str,
    active: bool,
    project_scope: bool,
    cx: &mut Context<App>,
) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(20.))
        .px(px(7.))
        .rounded(px(999.))
        .flex()
        .items_center()
        .flex_shrink_0()
        .cursor_pointer()
        .text_size(px(10.5))
        .line_height(relative(1.))
        .font_weight(ui::ui_medium())
        .when(active, |s| {
            s.bg(c(theme::BRAND_600)).text_color(c(theme::SURFACE))
        })
        .when(!active, |s| {
            s.bg(c(theme::SURFACE))
                .border_1()
                .border_color(c(theme::LINE))
                .text_color(c(theme::INK_3))
                .hover(|h| h.border_color(c(theme::BRAND_600)))
        })
        .child(label)
        .on_click(cx.listener(move |this, _, _, cx| {
            if this.chat_search_project_only != project_scope {
                this.toggle_chat_search_scope(cx);
            }
        }))
}

fn chat_search_scope_row(app: &App, cx: &mut Context<App>) -> AnyElement {
    let project_only = app.chat_search_project_only;
    let count = app.chat_search_hits.len();
    h_flex()
        .w_full()
        .flex_shrink_0()
        .px(px(10.))
        .pb(px(4.))
        .gap(px(4.))
        .items_center()
        .child(search_scope_chip(
            "chat-search-scope-project",
            crate::i18n::tr("当前项目", "This project"),
            project_only,
            true,
            cx,
        ))
        .child(search_scope_chip(
            "chat-search-scope-all",
            crate::i18n::tr("全部项目", "All projects"),
            !project_only,
            false,
            cx,
        ))
        .child(div().flex_1())
        .child(ui::t(
            crate::trf!("{count} 条", "{count} hits", count = count),
            10.,
            theme::INK_4,
        ))
        .into_any_element()
}

/// One-line excerpt of the matched message with the match emphasized.
fn search_snippet_row(snippet: &str, range: std::ops::Range<usize>) -> AnyElement {
    // `range` is a byte range inside `snippet`; split on UTF-8 boundaries.
    let chars: Vec<(usize, char)> = snippet.char_indices().collect();
    let char_index = |byte: usize| {
        chars
            .iter()
            .position(|(index, _)| *index >= byte)
            .unwrap_or(chars.len())
    };
    let start = char_index(range.start);
    let end = char_index(range.end).max(start);
    let before: String = chars[..start].iter().map(|(_, ch)| *ch).collect();
    let matched: String = chars[start..end].iter().map(|(_, ch)| *ch).collect();
    let after: String = chars[end..].iter().map(|(_, ch)| *ch).collect();
    h_flex()
        .w_full()
        .min_w_0()
        .gap(px(0.))
        .items_center()
        .overflow_hidden()
        .when(!before.is_empty(), |s| {
            s.child(ui::t(before, 10.5, theme::INK_3))
        })
        .when(!matched.is_empty(), |s| {
            s.child(
                div()
                    .px(px(2.))
                    .rounded(px(3.))
                    .bg(c(theme::AMBER_50))
                    .text_size(px(10.5))
                    .line_height(relative(1.35))
                    .text_color(c(theme::AMBER_INK))
                    .font_weight(ui::ui_medium())
                    .child(matched),
            )
        })
        .when(!after.is_empty(), |s| s.child(ui::t(after, 10.5, theme::INK_3)))
        .into_any_element()
}

/// Search results: one row per matching message, grouped by project order.
fn chat_search_results(app: &App, cx: &mut Context<App>) -> AnyElement {
    let hits = app.chat_search_hits.clone();
    let query = app.chat_search_query.trim().to_string();
    let active_conv = app.chat.active_conversation.clone();

    let mut list = v_flex()
        .id("chat-search-results")
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scroll()
        .py(px(4.))
        .gap(px(2.));

    if hits.is_empty() {
        list = list.child(
            div().px(px(14.)).py(px(10.)).child(ui::t(
                crate::trf!(
                    "没有找到包含「{query}」的对话内容",
                    "No chat content contains \"{query}\""
                ),
                11.,
                theme::INK_4,
            )),
        );
    }

    for (index, hit) in hits.into_iter().enumerate() {
        let conv_id = hit.conversation_id.clone();
        let is_active = active_conv.as_deref() == Some(hit.conversation_id.as_str());
        let meta = if hit.count > 1 {
            crate::trf!(
                "{project} · {count} 处",
                "{project} · {count} matches",
                project = hit.project_name,
                count = hit.count
            )
        } else {
            hit.project_name.clone()
        };
        let row = ui::h_flex()
            .id(("chat-search-hit", index))
            .flex_shrink_0()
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
                    .bg(c(if hit.role == crate::chat::Role::User {
                        theme::SURFACE
                    } else {
                        theme::BRAND_50
                    }))
                    .border_1()
                    .border_color(c(theme::LINE))
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .child(ui::icon(
                        if hit.role == crate::chat::Role::User {
                            IconName::MessageSquare
                        } else {
                            IconName::Sparkles
                        },
                        11.,
                        theme::INK_3,
                    )),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div().w_full().min_w_0().overflow_hidden().child(ui::tb(
                            hit.conversation_title.clone(),
                            12.,
                            theme::INK,
                            ui::ui_medium(),
                        )),
                    )
                    .child(search_snippet_row(&hit.snippet, hit.snippet_range.clone()))
                    .child(ui::t(meta, 10., theme::INK_4)),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_chat_search_hit(&conv_id, window, cx);
            }));
        list = list.child(row);
    }

    list.into_any_element()
}

// -------------------------------------------------------------------------
// Chat page (main area only; the conversation list lives in the left sidebar)
// -------------------------------------------------------------------------

fn chat_page(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    // Only the title is needed here; cloning the whole conversation on every
    // frame copied the entire transcript for one string.
    let active_title = app.active_conversation().map(|conv| conv.title.clone());
    match active_title {
        Some(title) => {
            let project_name = app
                .chat
                .projects
                .iter()
                .find(|p| p.path == app.active_project)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| app.ws.folder_name.clone());
            let project_path = app.active_project.clone();
            let find_open = app.chat_find_open;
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
                    ui::icon_btn(
                        "chat-find-toggle",
                        IconName::Search,
                        if find_open {
                            theme::BRAND_600
                        } else {
                            theme::INK_3
                        },
                        theme::LINE_SOFT,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_chat_find(window, cx)
                    })),
                )
                .child(
                    ui::btn_outline(
                        "chat-open-code",
                        crate::i18n::tr("代码工作台", "Code workbench"),
                    )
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
            if find_open {
                column = column.child(chat_find_bar(app, cx));
            }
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
                .child(crate::views::chat::render_messages(app, false, cx))
                .child(crate::views::chat::render_pinned_confirmation(
                    app, false, cx,
                ))
                .child(crate::views::chat::render_bottom(
                    app, window, cx, false, true,
                ))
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
            .child(ui::tb(
                crate::i18n::tr("还没有对话", "No conversations yet"),
                14.,
                theme::INK,
                ui::ui_medium(),
            ))
            .child(ui::t(
                crate::i18n::tr(
                    "在左侧选择对话记录，或新建一个对话开始描述需求。",
                    "Select a conversation on the left, or create a new one to describe your request.",
                ),
                12.,
                theme::INK_3,
            ))
            .child(
                ui::btn_primary("chat-empty-new", crate::i18n::tr("新建对话", "New chat")).on_click(
                    cx.listener(|this, _, window, cx| this.new_conversation(window, cx)),
                ),
            )
            .into_any_element(),
    }
}

// -------------------------------------------------------------------------
// In-chat find bar
// -------------------------------------------------------------------------

/// Find bar above the transcript: query input, match counter and
/// previous / next / close buttons.
fn chat_find_bar(app: &mut App, cx: &mut Context<App>) -> AnyElement {
    let total = app.chat_find_total();
    let index = app.chat_find_index.min(total.saturating_sub(1));
    let counter = if total == 0 {
        crate::i18n::tr("无结果", "No matches").to_string()
    } else {
        format!("{}/{}", index + 1, total)
    };
    h_flex()
        .w_full()
        .flex_shrink_0()
        .px(px(20.))
        .py(px(6.))
        .gap(px(6.))
        .items_center()
        .bg(c(theme::SURFACE_SOFT))
        .border_b_1()
        .border_color(c(theme::LINE_SOFT))
        .child(ui::icon(IconName::Search, 12., theme::INK_4))
        .child(
            div().w(px(220.)).child(
                Input::new(&app.chat_find_input)
                    .id("chat-find-input")
                    .appearance(false)
                    .bordered(false)
                    .h(px(26.))
                    .w_full()
                    .px(px(2.))
                    .text_size(px(12.))
                    .text_color(c(theme::INK)),
            ),
        )
        .child(ui::t(counter, 11., theme::INK_3))
        .child(
            ui::icon_btn(
                "chat-find-prev",
                IconName::ArrowUp,
                theme::INK_3,
                theme::LINE_SOFT,
            )
            .size(px(24.))
            .on_click(cx.listener(|this, _, _, cx| this.step_chat_find(false, cx))),
        )
        .child(
            ui::icon_btn(
                "chat-find-next",
                IconName::ArrowDown,
                theme::INK_3,
                theme::LINE_SOFT,
            )
            .size(px(24.))
            .on_click(cx.listener(|this, _, _, cx| this.step_chat_find(true, cx))),
        )
        .child(div().flex_1())
        .child(
            ui::icon_btn(
                "chat-find-close",
                IconName::X,
                theme::INK_3,
                theme::LINE_SOFT,
            )
            .size(px(24.))
            .on_click(cx.listener(|this, _, window, cx| this.toggle_chat_find(window, cx))),
        )
        .into_any_element()
}

// -------------------------------------------------------------------------
// Git page: multi-repository selector + source control panel
// -------------------------------------------------------------------------

fn git_page(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let target = app.ws.target();
    let repos = target.discover_repos();
    let active = target.resolve_repo();

    let mut bar = h_flex()
        .w_full()
        .h(px(36.))
        .flex_shrink_0()
        .px(px(12.))
        .gap(px(6.))
        .items_center()
        .bg(c(theme::SURFACE_SOFT))
        .border_b_1()
        .border_color(c(theme::LINE))
        .child(ui::icon(IconName::Folder, 12., theme::INK_4))
        .child(ui::tb(
            crate::i18n::tr("仓库", "Repositories"),
            11.5,
            theme::INK_2,
            ui::ui_medium(),
        ));
    if repos.is_empty() {
        let discover_error = target.discover_repos_error();
        let (message, color) = match discover_error {
            Some(err) => (err, theme::RED_INK),
            None => (
                crate::i18n::tr(
                    "当前工作目录下没有找到 Git 仓库（每个子文件夹可以是一个仓库）",
                    "No Git repository found under this workspace (each sub folder may be its own repository)",
                )
                .to_string(),
                theme::INK_4,
            ),
        };
        bar = bar.child(ui::t(message, 11., color));
    }
    for (index, repo) in repos.into_iter().enumerate() {
        let is_active = repo.path == active;
        let label = if repo.rel.is_empty() {
            repo.name.clone()
        } else {
            repo.rel.clone()
        };
        let repo_path = repo.path.to_string_lossy().to_string();
        let chip = h_flex()
            .id(("git-repo-chip", index))
            .h(px(22.))
            .px(px(9.))
            .rounded(px(999.))
            .gap(px(5.))
            .items_center()
            .flex_shrink_0()
            .cursor_pointer()
            .when(is_active, |s| s.bg(c(theme::BRAND_600)))
            .when(!is_active, |s| {
                s.bg(c(theme::SURFACE))
                    .border_1()
                    .border_color(c(theme::LINE))
                    .hover(|h| h.border_color(c(theme::BRAND_600)))
            })
            .child(ui::icon(
                IconName::GitBranch,
                10.,
                if is_active {
                    theme::SURFACE
                } else {
                    theme::INK_4
                },
            ))
            .child(
                div()
                    .text_size(px(11.))
                    .line_height(relative(1.))
                    .font_weight(ui::ui_medium())
                    .text_color(c(if is_active {
                        theme::SURFACE
                    } else {
                        theme::INK_2
                    }))
                    .child(label),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.ws
                    .target()
                    .set_active_repo(Some(std::path::Path::new(&repo_path)));
                this.refresh_git(window, cx);
            }));
        bar = bar.child(chip);
    }
    bar = bar.child(div().flex_1());

    v_flex()
        .size_full()
        .child(bar)
        .child(
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(crate::views::git_panel::render(app, window, cx)),
        )
        .into_any_element()
}

// -------------------------------------------------------------------------
// Right navigation rail (was the left activity bar)
// -------------------------------------------------------------------------

fn nav_rail(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let current = app.dev_tab;
    let activity = app.activity;
    let rail_item = |id: &'static str,
                     icon: IconName,
                     label: &'static str,
                     active: bool,
                     cx: &mut Context<App>,
                     action: Box<dyn Fn(&mut App, &mut Window, &mut Context<App>)>| {
        v_flex()
            .id(id)
            .w(px(52.))
            .py(px(6.))
            .rounded(px(9.))
            .gap(px(3.))
            .items_center()
            .justify_center()
            .cursor_pointer()
            .when(active, |s| s.bg(c(theme::RAIL_ACTIVE)))
            .when(!active, |s| s.hover(|h| h.bg(c(theme::RAIL_HOVER))))
            .child(ui::icon(
                icon,
                17.,
                if active { theme::SURFACE } else { theme::TERM_TEXT },
            ))
            .child(
                div()
                    .text_size(px(9.5))
                    .line_height(relative(1.1))
                    .font_weight(ui::ui_medium())
                    .text_color(c(if active {
                        theme::SURFACE
                    } else {
                        theme::TERM_TEXT
                    }))
                    .child(label),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                action(this, window, cx);
                cx.notify();
            }))
    };

    let mut rail = v_flex()
        .w(px(RAIL_W))
        .h_full()
        .flex_shrink_0()
        .bg(c(theme::RAIL))
        .items_center()
        .py(px(10.))
        .gap(px(6.));

    let mode_open = app.mode_menu_open;
    rail = rail
        .child(
            div()
                .mb(px(8.))
                .child(crate::views::mode_switch::rail_trigger(mode_open, cx)),
        )
        .child(rail_item(
            "rail-apps",
            IconName::LayoutGrid,
            crate::i18n::tr("应用", "Apps"),
            current == DevTab::Workbench && activity == Activity::Apps,
            cx,
            Box::new(|this, _window, cx| {
                this.dev_tab = DevTab::Workbench;
                this.activity = Activity::Apps;
                this.avatar_menu_open = false;
                this.more_menu_open = false;
                cx.notify();
            }),
        ))
        .child(rail_item(
            "rail-chat",
            IconName::Sparkles,
            crate::i18n::tr("对话", "Chat"),
            current == DevTab::Workbench && activity == Activity::Chat,
            cx,
            Box::new(|this, window, cx| {
                this.dev_tab = DevTab::Workbench;
                this.activity = Activity::Chat;
                this.avatar_menu_open = false;
                this.more_menu_open = false;
                this.focus_chat_input(window, cx);
            }),
        ))
        .child(rail_item(
            "rail-code",
            IconName::Code,
            crate::i18n::tr("代码", "Code"),
            current == DevTab::Workbench && activity == Activity::Code,
            cx,
            Box::new(|this, _window, cx| {
                this.dev_tab = DevTab::Workbench;
                this.activity = Activity::Code;
                this.avatar_menu_open = false;
                this.more_menu_open = false;
                cx.notify();
            }),
        ))
        .child(rail_item(
            "rail-git",
            IconName::GitBranch,
            "Git",
            current == DevTab::Git,
            cx,
            Box::new(|this, window, cx| {
                this.dev_tab = DevTab::Git;
                this.activity = Activity::Git;
                this.avatar_menu_open = false;
                this.more_menu_open = false;
                this.refresh_git(window, cx);
            }),
        ))
        .child(rail_item(
            "rail-remote",
            IconName::Server,
            crate::i18n::tr("远程", "Remote"),
            current == DevTab::Remote,
            cx,
            Box::new(|this, _window, cx| {
                this.dev_tab = DevTab::Remote;
                this.activity = Activity::Remote;
                this.avatar_menu_open = false;
                this.more_menu_open = false;
                cx.notify();
            }),
        ))
        .child(rail_item(
            "rail-run",
            IconName::Play,
            crate::i18n::tr("运行", "Run"),
            current == DevTab::Workbench && activity == Activity::Run,
            cx,
            Box::new(|this, window, cx| {
                this.dev_tab = DevTab::Workbench;
                this.activity = Activity::Run;
                this.avatar_menu_open = false;
                this.more_menu_open = false;
                this.open_preview(window, cx);
            }),
        ))
        .child(div().flex_1())
        .child(rail_item(
            "rail-settings",
            IconName::Settings,
            crate::i18n::tr("设置", "Settings"),
            current == DevTab::Settings,
            cx,
            Box::new(|this, _window, cx| {
                this.dev_tab = DevTab::Settings;
                this.avatar_menu_open = false;
                this.more_menu_open = false;
                cx.notify();
            }),
        ))
        .child(
            div()
                .id("rail-avatar")
                .size(px(30.))
                .mt(px(2.))
                .rounded(px(999.))
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.avatar_menu_open = !this.avatar_menu_open;
                    this.more_menu_open = false;
                    this.project_menu = None;
                    cx.notify();
                }))
                .child(ui::avatar(
                    crate::i18n::tr("陈", "C"),
                    30.,
                    theme::BRAND_600,
                    theme::SURFACE,
                )),
        );

    let _ = window;
    rail.into_any_element()
}

// -------------------------------------------------------------------------
// Top bar
// -------------------------------------------------------------------------

fn top_bar(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let mut bar = ui::h_flex()
        .h(px(TOPBAR_H))
        .w_full()
        .flex_shrink_0()
        .px(px(14.))
        .gap(px(9.))
        .items_center()
        .bg(c(theme::SURFACE))
        .border_b_1()
        .border_color(c(theme::LINE));

    // Top-left titled mode switcher (same client, can return to normal mode).
    bar = bar.child(crate::views::mode_switch::dev_trigger(
        app.mode_menu_open,
        cx,
    ));

    match app.dev_tab {
        DevTab::Workbench => {
            let branch = app
                .git
                .status
                .branch
                .clone()
                .unwrap_or_else(|| app.prefs.default_branch.clone());
            let mut branch_text = branch.clone();
            if app.git.status.ahead > 0 {
                branch_text.push_str(&crate::trf!(
                    " · ↑{} 待推送",
                    " · ↑{} to push",
                    app.git.status.ahead
                ));
            }
            let preview_attached = app.preview_attached_open && App::preview_open(cx);
            bar = bar
                .child(ui::tb(
                    app.ws.title.clone(),
                    13.,
                    theme::INK,
                    ui::ui_semibold(),
                ))
                .child(
                    div()
                        .h(px(22.))
                        .px(px(8.))
                        .rounded(px(999.))
                        .bg(c(theme::AMBER_50))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .child(ui::icon(IconName::GitBranch, 11., theme::AMBER_INK))
                        .child(
                            div()
                                .text_size(px(11.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(c(theme::AMBER_INK))
                                .child(branch_text),
                        ),
                )
                .child(div().flex_1());
            if app.activity == Activity::Chat {
                bar = bar.child(
                    ui::btn_soft(
                        "top-open-dir",
                        crate::i18n::tr("打开工作目录", "Open working directory"),
                    )
                    .h(px(26.))
                    .px(px(9.))
                    .child(ui::icon(IconName::FolderPlus, 11., theme::BRAND_600))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_dir_modal(window, cx);
                    })),
                );
            }
            if preview_attached {
                bar = bar.child(
                    ui::h_flex()
                        .gap(px(5.))
                        .items_center()
                        .h(px(24.))
                        .px(px(9.))
                        .rounded(px(999.))
                        .bg(c(theme::GREEN_50))
                        .child(ui::dot(theme::GREEN))
                        .child(
                            div()
                                .text_size(px(11.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(c(theme::GREEN_INK))
                                .child(crate::i18n::tr("预览已贴边", "Preview attached")),
                        ),
                );
            } else {
                bar = bar.child(
                    ui::btn_soft("top-start-preview", crate::i18n::tr("启动预览", "Start preview"))
                        .h(px(26.))
                        .px(px(9.))
                        .child(ui::icon(IconName::Play, 11., theme::BRAND_600))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_preview(window, cx);
                        })),
                );
            }
            bar = bar
                .child(
                    ui::icon_btn(
                        "top-open-window",
                        IconName::ExternalLink,
                        theme::INK_3,
                        theme::SURFACE_SOFT,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_detached_preview(window, cx);
                    })),
                )
                .child(
                    ui::icon_btn(
                        "top-more",
                        IconName::Ellipsis,
                        theme::INK_3,
                        theme::SURFACE_SOFT,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.more_menu_open = !this.more_menu_open;
                        this.avatar_menu_open = false;
                        this.project_menu = None;
                        cx.notify();
                    })),
                );
        }
        DevTab::Git => {
            let branch = app
                .git
                .status
                .branch
                .clone()
                .unwrap_or_else(|| app.prefs.default_branch.clone());
            let upstream = app.git.status.upstream.clone();
            let ahead = app.git.status.ahead;
            let target = app.ws.target();
            let repo_label = target
                .resolve_repo()
                .strip_prefix(&target.root_path())
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default();
            bar = bar
                .child(ui::tb(
                    crate::i18n::tr("源代码管理", "Source Control"),
                    13.,
                    theme::INK,
                    ui::ui_semibold(),
                ))
                .when(!repo_label.is_empty(), |this| {
                    this.child(ui::pill(repo_label, theme::BRAND_50, theme::BRAND_600))
                })
                .child(ui::pill(&branch, theme::SURFACE_SOFT, theme::INK_2))
                .when_some(upstream, |this, upstream| {
                    this.child(ui::pill(upstream, theme::SURFACE_SOFT, theme::INK_3))
                })
                .when(ahead > 0, |this| {
                    this.child(ui::pill(
                        format!("↑ {ahead}"),
                        theme::AMBER_50,
                        theme::AMBER_INK,
                    ))
                })
                .child(div().flex_1())
                .child(
                    ui::btn_outline("git-top-pull", crate::i18n::tr("拉取", "Pull")).on_click(
                        cx.listener(|this, _, window, cx| this.git_pull(window, cx)),
                    ),
                )
                .child(
                    ui::btn_outline("git-top-push", crate::i18n::tr("推送", "Push")).on_click(
                        cx.listener(|this, _, window, cx| this.git_push(window, cx)),
                    ),
                )
                .child(
                    ui::icon_btn(
                        "git-top-more",
                        IconName::Ellipsis,
                        theme::INK_3,
                        theme::SURFACE_SOFT,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.more_menu_open = !this.more_menu_open;
                        this.project_menu = None;
                        cx.notify();
                    })),
                );
        }
        DevTab::Remote => {
            if app.remote.view == RemoteScreen::Connected {
                let host = app.remote.session_host.clone();
                let report = app.remote.session_report.clone();
                let name = host.as_ref().map(|h| h.name.clone()).unwrap_or_default();
                let summary = match (&host, &report) {
                    (Some(h), Some(r)) => {
                        format!("{} · {} · {} ms", h.remote_dir, r.system, r.latency_ms)
                    }
                    (Some(h), None) => h.remote_dir.clone(),
                    _ => String::new(),
                };
                bar = bar
                    .child(
                        ui::h_flex()
                            .gap(px(5.))
                            .items_center()
                            .h(px(24.))
                            .px(px(9.))
                            .rounded(px(999.))
                            .bg(c(theme::GREEN_50))
                            .child(ui::dot(theme::GREEN))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(c(theme::GREEN_INK))
                                    .child(crate::i18n::tr("SSH 已连接", "SSH connected")),
                            ),
                    )
                    .child(ui::tb(name, 13., theme::INK, ui::ui_semibold()))
                    .child(ui::t(summary, 11.5, theme::INK_3))
                    .child(div().flex_1())
                    .child(
                        ui::btn_outline(
                            "remote-disconnect-top",
                            crate::i18n::tr("断开", "Disconnect"),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.remote_disconnect(cx))),
                    );
            } else {
                bar = bar
                    .child(ui::tb(
                        crate::i18n::tr("SSH 主机与远程工作区", "SSH hosts & remote workspaces"),
                        13.,
                        theme::INK,
                        ui::ui_semibold(),
                    ))
                    .child(ui::pill(
                        crate::i18n::tr("SSH 已就绪", "SSH ready"),
                        theme::GREEN_50,
                        theme::GREEN_INK,
                    ))
                    .child(div().flex_1());
            }
        }
        DevTab::Project => {
            let name = app
                .project_detail
                .as_ref()
                .map(|detail| detail.path.clone())
                .unwrap_or_default();
            bar = bar
                .child(ui::tb(
                    crate::i18n::tr("项目详情", "Project details"),
                    13.,
                    theme::INK,
                    ui::ui_semibold(),
                ))
                .child(ui::pill(
                    crate::i18n::tr("AI 团队 / 记忆 / 文件 / 产物", "AI team / memory / files / artifacts"),
                    theme::BRAND_50,
                    theme::BRAND_600,
                ))
                .child(div().flex_1())
                .child(
                    ui::t(
                        chat::truncate_chars(&name, 48),
                        11.,
                        theme::INK_4,
                    ),
                );
        }
        DevTab::Settings => {
            bar = bar
                .child(ui::tb(
                    crate::i18n::tr("设置", "Settings"),
                    13.,
                    theme::INK,
                    ui::ui_semibold(),
                ))
                .child(div().flex_1())
                .child(
                    ui::btn_outline(
                        "settings-back-normal",
                        crate::i18n::tr("切回普通模式", "Switch to Normal mode"),
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.set_mode(UiMode::Normal, window, cx);
                    })),
                );
        }
    }

    let _ = window;
    bar.into_any_element()
}

// -------------------------------------------------------------------------
// Status bar
// -------------------------------------------------------------------------

fn status_bar(app: &mut App, cx: &gpui_kit::App) -> AnyElement {
    let mut bar = ui::h_flex()
        .h(px(STATUSBAR_H))
        .w_full()
        .flex_shrink_0()
        .px(px(12.))
        .gap(px(12.))
        .items_center()
        .bg(c(theme::SURFACE))
        .border_t_1()
        .border_color(c(theme::LINE))
        .text_size(px(11.))
        .text_color(c(theme::INK_3));

    let branch = app
        .git
        .status
        .branch
        .clone()
        .unwrap_or_else(|| app.prefs.default_branch.clone());

    match app.dev_tab {
        DevTab::Workbench => {
            let preview = if app.preview_attached_open && App::preview_open(cx) {
                crate::i18n::tr("预览 · 贴边窗口", "Preview · attached window")
            } else {
                crate::i18n::tr("预览 · 未启动", "Preview · not started")
            };
            bar = bar
                .child(
                    ui::h_flex()
                        .gap(px(4.))
                        .items_center()
                        .child(ui::icon(IconName::GitBranch, 11., theme::INK_4))
                        .child(branch),
                )
                .when(app.git.status.ahead > 0, |this| {
                    this.child(
                        ui::t(format!("↑{}", app.git.status.ahead), 11., theme::AMBER_INK)
                            .font_weight(ui::ui_medium()),
                    )
                })
                .child(
                    ui::h_flex()
                        .gap(px(4.))
                        .items_center()
                        .child(ui::icon(IconName::Check, 11., theme::GREEN_INK))
                        .child(ui::t(
                            crate::i18n::tr("无错误", "No errors"),
                            11.,
                            theme::GREEN_INK,
                        )),
                )
                .child(ui::t(crate::i18n::tr("本地", "Local"), 11., theme::INK_3))
                .child(div().flex_1())
                .child(ui::t(preview, 11., theme::INK_3))
                .child(ui::t("UTF-8", 11., theme::INK_3))
                .child(ui::t(
                    crate::i18n::tr("空格: 2", "Spaces: 2"),
                    11.,
                    theme::INK_3,
                ));
        }
        DevTab::Git => {
            let remote = app.git.remote.clone().unwrap_or_else(|| {
                crate::i18n::tr("未配置远程仓库", "Remote not configured").to_string()
            });
            let secrets = if app.prefs.check_secrets {
                crate::i18n::tr("未发现敏感信息", "No sensitive data found")
            } else {
                crate::i18n::tr("提交前检查已关闭", "Pre-commit check disabled")
            };
            bar = bar
                .child(
                    ui::h_flex()
                        .gap(px(4.))
                        .items_center()
                        .child(ui::icon(IconName::GitBranch, 11., theme::INK_4))
                        .child(branch),
                )
                .when(app.git.status.ahead > 0, |this| {
                    this.child(
                        ui::t(format!("↑{}", app.git.status.ahead), 11., theme::AMBER_INK)
                            .font_weight(ui::ui_medium()),
                    )
                })
                .child(
                    ui::h_flex()
                        .gap(px(4.))
                        .items_center()
                        .child(ui::icon(IconName::Check, 11., theme::GREEN_INK))
                        .child(ui::t(
                            crate::i18n::tr("检查通过", "Checks passed"),
                            11.,
                            theme::GREEN_INK,
                        )),
                )
                .child(ui::t(secrets, 11., theme::INK_3))
                .child(div().flex_1())
                .child(ui::t(app.git.version.clone(), 11., theme::INK_3))
                .child(ui::t(remote, 11., theme::INK_3));
        }
        DevTab::Remote => {
            let connected = app.remote.view == RemoteScreen::Connected;
            let dir = app
                .remote
                .session_host
                .as_ref()
                .map(|h| h.remote_dir.clone())
                .unwrap_or_else(|| crate::i18n::tr("未连接", "Not connected").to_string());
            bar = bar
                .when(connected, |this| {
                    this.child(ui::dot(theme::GREEN)).child(ui::t(
                        crate::trf!("远程 · {dir}", "Remote · {dir}"),
                        11.,
                        theme::INK_3,
                    ))
                })
                .when(!connected, |this| {
                    this.child(ui::t(
                        crate::i18n::tr("远程 · 未连接", "Remote · disconnected"),
                        11.,
                        theme::INK_3,
                    ))
                })
                .child(ui::t("LF · UTF-8", 11., theme::INK_3))
                .child(div().flex_1())
                .child(ui::t("SSH config: ~/.ssh/config", 11., theme::INK_3))
                .child(ui::t(
                    crate::i18n::tr("远程：Linux", "Remote: Linux"),
                    11.,
                    theme::INK_3,
                ));
        }
        DevTab::Project => {
            let (tab, path) = app
                .project_detail
                .as_ref()
                .map(|detail| (detail.tab, detail.path.clone()))
                .unwrap_or((ProjectTab::Team, String::new()));
            let tab_label = match tab {
                ProjectTab::Team => crate::i18n::tr("AI 团队", "AI team"),
                ProjectTab::Memory => crate::i18n::tr("项目记忆", "Memory"),
                ProjectTab::Files => crate::i18n::tr("文件配置", "Files"),
                ProjectTab::Artifacts => crate::i18n::tr("产物", "Artifacts"),
            };
            bar = bar
                .child(ui::t(tab_label, 11., theme::INK_3))
                .child(div().flex_1())
                .child(ui::t(
                    chat::truncate_chars(&path, 56),
                    11.,
                    theme::INK_4,
                ));
        }
        DevTab::Settings => {
            bar = bar
                .child(ui::t(
                    crate::i18n::tr("v1.1.0 · 桌面端", "v1.1.0 · Desktop"),
                    11.,
                    theme::INK_3,
                ))
                .child(div().flex_1())
                .child(ui::t("~/.config/aiapp/prefs.json", 11., theme::INK_3));
        }
    }

    bar.into_any_element()
}

// -------------------------------------------------------------------------
// Overlay menus
// -------------------------------------------------------------------------

fn menu_item(
    id: &'static str,
    icon: IconName,
    label: &'static str,
    cx: &mut Context<App>,
    action: Box<dyn Fn(&mut App, &mut Window, &mut Context<App>)>,
) -> Stateful<Div> {
    ui::h_flex()
        .id(id)
        .h(px(32.))
        .px(px(9.))
        .rounded(px(7.))
        .gap(px(8.))
        .items_center()
        .cursor_pointer()
        .text_size(px(12.))
        .text_color(c(theme::INK_2))
        .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
        .child(ui::icon(icon, 14., theme::INK_3))
        .child(label)
        .on_click(cx.listener(move |this, _, window, cx| {
            this.avatar_menu_open = false;
            this.more_menu_open = false;
            action(this, window, cx);
            cx.notify();
        }))
}

// -------------------------------------------------------------------------
// Project menu (sidebar "⋮")
// -------------------------------------------------------------------------

/// Dropdown of one project, anchored below its sidebar row.
fn project_menu_card(path: &str, cx: &mut Context<App>) -> AnyElement {
    let path_detail = path.to_string();
    let path_browse = path.to_string();
    let path_term = path.to_string();
    let path_artifacts = path.to_string();
    let path_delete = path.to_string();

    v_flex()
        .id(SharedString::from(format!("project-menu-{path}")))
        .absolute()
        .top(px(28.))
        .right(px(8.))
        .w(px(198.))
        .p(px(6.))
        .rounded(px(10.))
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .shadow_md()
        .gap(px(2.))
        .occlude()
        .child(project_menu_row(
            SharedString::from(format!("project-menu-detail-{path}")),
            IconName::Settings2,
            crate::i18n::tr("项目详情", "Project details"),
            theme::INK_2,
            cx,
            Box::new(move |this, window, cx| {
                this.open_project_detail(&path_detail, ProjectTab::Team, window, cx);
            }),
        ))
        .child(div().my(px(3.)).child(ui::hline(theme::LINE_SOFT)))
        .child(project_menu_row(
            SharedString::from(format!("project-menu-browse-{path}")),
            IconName::FolderTree,
            crate::i18n::tr("浏览文件", "Browse files"),
            theme::INK_2,
            cx,
            Box::new(move |this, window, cx| {
                this.browse_project_files(&path_browse, window, cx);
            }),
        ))
        .child(project_menu_row(
            SharedString::from(format!("project-menu-term-{path}")),
            IconName::SquareTerminal,
            crate::i18n::tr("打开终端", "Open terminal"),
            theme::INK_2,
            cx,
            Box::new(move |this, window, cx| {
                this.open_project_terminal(&path_term, window, cx);
            }),
        ))
        .child(project_menu_row(
            SharedString::from(format!("project-menu-artifacts-{path}")),
            IconName::Package,
            crate::i18n::tr("查看产物", "View artifacts"),
            theme::INK_2,
            cx,
            Box::new(move |this, window, cx| {
                this.open_project_artifacts(&path_artifacts, window, cx);
            }),
        ))
        .child(div().my(px(3.)).child(ui::hline(theme::LINE_SOFT)))
        .child(project_menu_row(
            SharedString::from(format!("project-menu-delete-{path}")),
            IconName::Trash,
            crate::i18n::tr("删除项目", "Delete project"),
            theme::RED_INK,
            cx,
            Box::new(move |this, _window, cx| {
                this.request_delete_project(&path_delete, cx);
            }),
        ))
        .into_any_element()
}

fn project_menu_row(
    id: SharedString,
    icon: IconName,
    label: &'static str,
    color: u32,
    cx: &mut Context<App>,
    action: Box<dyn Fn(&mut App, &mut Window, &mut Context<App>)>,
) -> Stateful<Div> {
    ui::h_flex()
        .id(id)
        .h(px(30.))
        .px(px(8.))
        .rounded(px(7.))
        .gap(px(8.))
        .items_center()
        .cursor_pointer()
        .text_size(px(12.))
        .line_height(relative(1.))
        .text_color(c(color))
        .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
        .child(ui::icon(icon, 13., color))
        .child(label)
        .on_click(cx.listener(move |this, _, window, cx| {
            this.project_menu = None;
            action(this, window, cx);
            cx.notify();
        }))
}

/// Confirmation dialog of "删除对话": only this conversation record is
/// dropped; the project and the files on disk stay.
fn conversation_delete_dialog(
    conversation_id: &str,
    title: &str,
    cx: &mut Context<App>,
) -> AnyElement {
    let conv_for_confirm = conversation_id.to_string();
    let dialog = v_flex()
        .w(px(400.))
        .p(px(20.))
        .rounded(px(14.))
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .shadow_lg()
        .gap(px(10.))
        .child(
            div()
                .size(px(34.))
                .rounded(px(9.))
                .bg(c(theme::RED_50))
                .flex()
                .items_center()
                .justify_center()
                .child(ui::icon(IconName::Trash, 16., theme::RED_INK)),
        )
        .child(ui::tb(
            crate::trf!("删除对话「{title}」？", "Delete chat \"{title}\"?"),
            15.,
            theme::INK,
            ui::ui_semibold(),
        ))
        .child(ui::t(
            crate::i18n::tr(
                "只删除这条对话记录，项目和工作目录里的文件都不会被删除。",
                "Only this chat record is removed; the project and the files in the working directory are kept.",
            ),
            12.,
            theme::INK_3,
        ))
        .child(
            ui::h_flex()
                .w_full()
                .gap(px(8.))
                .justify_end()
                .child(
                    ui::btn_outline(
                        "conversation-delete-cancel",
                        crate::i18n::tr("取消", "Cancel"),
                    )
                    .h(px(32.))
                    .px(px(14.))
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_delete_conversation(cx))),
                )
                .child(
                    div()
                        .id("conversation-delete-confirm")
                        .h(px(32.))
                        .px(px(14.))
                        .rounded(px(7.))
                        .bg(c(theme::RED))
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .cursor_pointer()
                        .text_size(px(12.))
                        .line_height(relative(1.))
                        .font_weight(ui::ui_medium())
                        .text_color(c(theme::SURFACE))
                        .hover(|s| s.bg(c(theme::RED_INK)))
                        .child(crate::i18n::tr("删除", "Delete"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.delete_conversation(&conv_for_confirm, window, cx);
                        })),
                ),
        );

    div()
        .id("conversation-delete-overlay")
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

/// Confirmation dialog shown when the window is closed while a conversation is
/// still executing (the row of that chat in the chat list shows a spinner):
/// quitting would kill the running turn mid-way.
pub fn render_quit_confirm_modal(app: &mut App, cx: &mut Context<App>) -> AnyElement {
    let titles = app.running_conversation_titles();
    // At most three rows keep the dialog compact when several chats run.
    const MAX_ROWS: usize = 3;
    let shown = titles.len().min(MAX_ROWS);
    let hidden = titles.len().saturating_sub(shown);

    let mut running = v_flex().w_full().gap(px(6.)).mt(px(2.)).mb(px(2.));
    for title in titles.iter().take(shown) {
        running = running.child(
            ui::h_flex()
                .w_full()
                .min_w_0()
                .gap(px(8.))
                .items_center()
                .child(ui::spinning_icon(
                    IconName::LoaderCircle,
                    12.,
                    theme::AMBER_INK,
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(12.))
                        .line_height(relative(1.3))
                        .text_color(c(theme::INK_2))
                        .child(title.clone()),
                ),
        );
    }
    if hidden > 0 {
        running = running.child(ui::t(
            crate::trf!(
                "另有 {hidden} 个对话也在执行",
                "{hidden} more conversations are running too",
                hidden = hidden
            ),
            11.,
            theme::INK_3,
        ));
    }

    let dialog = v_flex()
        .w(px(420.))
        .p(px(20.))
        .rounded(px(14.))
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .shadow_lg()
        .gap(px(10.))
        .child(
            div()
                .size(px(34.))
                .rounded(px(9.))
                .bg(c(theme::AMBER_50))
                .flex()
                .items_center()
                .justify_center()
                .child(ui::icon(IconName::TriangleAlert, 16., theme::AMBER_INK)),
        )
        .child(ui::tb(
            crate::i18n::tr(
                "还有对话正在执行，确定关闭客户端？",
                "A conversation is still running. Close the app anyway?",
            ),
            15.,
            theme::INK,
            ui::ui_semibold(),
        ))
        .child(ui::t(
            crate::i18n::tr(
                "关闭后正在执行的任务会被立即中断，未完成的修改不会保存。",
                "Closing interrupts the running task right away; unfinished changes are not saved.",
            ),
            12.,
            theme::INK_3,
        ))
        .child(running)
        .child(
            ui::h_flex()
                .w_full()
                .gap(px(8.))
                .justify_end()
                .child(
                    ui::btn_outline("quit-confirm-cancel", crate::i18n::tr("取消", "Cancel"))
                        .h(px(32.))
                        .px(px(14.))
                        .on_click(cx.listener(|this, _, window, cx| this.cancel_quit(window, cx))),
                )
                .child(
                    div()
                        .id("quit-confirm-ok")
                        .h(px(32.))
                        .px(px(14.))
                        .rounded(px(7.))
                        .bg(c(theme::RED))
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .cursor_pointer()
                        .text_size(px(12.))
                        .line_height(relative(1.))
                        .font_weight(ui::ui_medium())
                        .text_color(c(theme::SURFACE))
                        .hover(|s| s.bg(c(theme::RED_INK)))
                        .child(crate::i18n::tr("关闭客户端", "Close app"))
                        .on_click(cx.listener(|this, _, _, cx| this.confirm_quit(cx))),
                ),
        );

    div()
        .id("quit-confirm-overlay")
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .bg(hsla(0.6, 0.3, 0.12, 0.38))
        .flex()
        .items_center()
        .justify_center()
        .track_focus(&app.quit_confirm_focus)
        .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
            if ev.keystroke.key.as_str() == "escape" {
                this.cancel_quit(window, cx);
            }
        }))
        .occlude()
        .child(dialog)
        .into_any_element()
}

/// Confirmation dialog of "删除项目": the files stay on disk, only the chat
/// history and the related caches are dropped.
fn project_delete_dialog(path: &str, name: &str, cx: &mut Context<App>) -> AnyElement {
    let path_for_confirm = path.to_string();
    let dialog = v_flex()
        .w(px(420.))
        .p(px(20.))
        .rounded(px(14.))
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .shadow_lg()
        .gap(px(10.))
        .child(
            div()
                .size(px(34.))
                .rounded(px(9.))
                .bg(c(theme::RED_50))
                .flex()
                .items_center()
                .justify_center()
                .child(ui::icon(IconName::Trash, 16., theme::RED_INK)),
        )
        .child(ui::tb(
            crate::trf!("删除项目「{name}」？", "Delete project \"{name}\"?"),
            15.,
            theme::INK,
            ui::ui_semibold(),
        ))
        .child(ui::t(
            crate::i18n::tr(
                "只删除这个项目的对话历史与相关缓存，工作目录里的文件不会被删除。",
                "Only the chat history and related caches of this project are removed; the files in the working directory are kept.",
            ),
            12.,
            theme::INK_3,
        ))
        .child(
            div()
                .w_full()
                .px(px(9.))
                .py(px(7.))
                .rounded(px(8.))
                .bg(c(theme::SURFACE_SOFT))
                .child(ui::mono(path.to_string(), 10.5, theme::INK_4)),
        )
        .child(
            ui::h_flex()
                .w_full()
                .gap(px(8.))
                .justify_end()
                .child(
                    ui::btn_outline(
                        "project-delete-cancel",
                        crate::i18n::tr("取消", "Cancel"),
                    )
                    .h(px(32.))
                    .px(px(14.))
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_delete_project(cx))),
                )
                .child(
                    div()
                        .id("project-delete-confirm")
                        .h(px(32.))
                        .px(px(14.))
                        .rounded(px(7.))
                        .bg(c(theme::RED))
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .cursor_pointer()
                        .text_size(px(12.))
                        .line_height(relative(1.))
                        .font_weight(ui::ui_medium())
                        .text_color(c(theme::SURFACE))
                        .hover(|s| s.bg(c(theme::RED_INK)))
                        .child(crate::i18n::tr("删除", "Delete"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.delete_project(&path_for_confirm, window, cx);
                        })),
                ),
        );

    div()
        .id("project-delete-overlay")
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

fn avatar_menu(app: &mut App, _window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let _ = app;
    v_flex()
        .id("avatar-menu")
        .absolute()
        .right(px(70.))
        .bottom(px(36.))
        .w(px(208.))
        .p(px(6.))
        .rounded(px(10.))
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .shadow_md()
        .gap(px(2.))
        .occlude()
        .child(
            v_flex()
                .px(px(9.))
                .py(px(6.))
                .gap(px(1.))
                .child(ui::tb(
                    crate::i18n::tr("陈默", "Chen Mo"),
                    12.,
                    theme::INK,
                    ui::ui_medium(),
                ))
                .child(ui::t(
                    crate::i18n::tr(
                        "当前：开发者模式 · 本地数据",
                        "Current: Developer mode · local data",
                    ),
                    11.,
                    theme::INK_4,
                )),
        )
        .child(ui::hline(theme::LINE_SOFT))
        .child(menu_item(
            "dev-avatar-normal",
            IconName::LayoutDashboard,
            crate::i18n::tr("切换回普通模式", "Switch back to Normal mode"),
            cx,
            Box::new(|this, window, cx| {
                this.set_mode(UiMode::Normal, window, cx);
            }),
        ))
        .child(menu_item(
            "dev-avatar-settings",
            IconName::Settings,
            crate::i18n::tr("设置", "Settings"),
            cx,
            Box::new(|this, _window, cx| {
                this.dev_tab = DevTab::Settings;
                cx.notify();
            }),
        ))
        .into_any_element()
}

fn more_menu(app: &mut App, _window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let _ = app;
    v_flex()
        .id("more-menu")
        .absolute()
        .right(px(RAIL_W + 12.))
        .top(px(TOPBAR_H + 4.))
        .w(px(208.))
        .p(px(6.))
        .rounded(px(10.))
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .shadow_md()
        .gap(px(2.))
        .occlude()
        .child(menu_item(
            "dev-more-open-dir",
            IconName::FolderPlus,
            crate::i18n::tr("打开工作目录", "Open working directory"),
            cx,
            Box::new(|this, window, cx| {
                this.open_dir_modal(window, cx);
            }),
        ))
        .child(menu_item(
            "dev-more-settings",
            IconName::Settings,
            crate::i18n::tr("开发者设置", "Developer settings"),
            cx,
            Box::new(|this, _window, cx| {
                this.dev_tab = DevTab::Settings;
                cx.notify();
            }),
        ))
        .child(menu_item(
            "dev-more-normal",
            IconName::LayoutDashboard,
            crate::i18n::tr("切换回普通模式", "Switch back to Normal mode"),
            cx,
            Box::new(|this, window, cx| {
                this.set_mode(UiMode::Normal, window, cx);
            }),
        ))
        .child(menu_item(
            "dev-more-logs",
            IconName::FolderOpen,
            crate::i18n::tr("打开日志文件夹", "Open logs folder"),
            cx,
            Box::new(|this, _window, cx| {
                this.open_logs_folder(cx);
            }),
        ))
        .into_any_element()
}
