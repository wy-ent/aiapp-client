//! Developer mode shell: left project / conversation sidebar, 46px top bar,
//! 26px status bar, 64px right navigation rail and the content dispatch
//! (V1 workbench / V2 Git / V3-V4 remote / V5 settings).
//!
//! Layout:  [ 项目与对话 ] | [ topbar / content / status ] | [ 导航菜单 ]

use gpui_kit::assets::IconName;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::{Activity, App, ChatMode, DevTab, PermissionMode, RemoteScreen};
use crate::chat;
use crate::prefs::UiMode;
use crate::theme;
use crate::ui::{self, c};

const RAIL_W: f32 = 64.;
const SIDEBAR_W: f32 = 288.;
const TOPBAR_H: f32 = 46.;
const STATUSBAR_H: f32 = 26.;

pub fn render(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let sidebar = project_sidebar(app, cx);
    let topbar = top_bar(app, window, cx);
    let content: AnyElement = match app.dev_tab {
        DevTab::Workbench if app.activity == Activity::Chat => chat_page(app, window, cx),
        DevTab::Workbench => crate::views::workbench::render(app, window, cx),
        DevTab::Git => git_page(app, window, cx),
        DevTab::Remote => crate::views::remote::render(app, window, cx),
        DevTab::Settings => crate::views::settings::render(app, window, cx),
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

fn project_sidebar(app: &mut App, cx: &mut Context<App>) -> AnyElement {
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
        let path_display = chat::truncate_chars(&project.path, 34);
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
                        .child(ui::t(
                            crate::i18n::tr("暂无对话", "No conversations"),
                            11.,
                            theme::INK_4,
                        )),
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
                                    .child(
                                        div()
                                            .size(px(15.))
                                            .rounded(px(4.))
                                            .bg(c(perm_bg))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(ui::icon(perm_icon, 9., perm_fg)),
                                    )
                                    .child(ui::t(conv.permission.label(), 10., theme::INK_3))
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
                        this.dev_tab = DevTab::Workbench;
                        this.activity = Activity::Chat;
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
// Chat page (main area only; the conversation list lives in the left sidebar)
// -------------------------------------------------------------------------

fn chat_page(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let active = app.active_conversation().cloned();
    match active {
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
// Git page: multi-repository selector + source control panel
// -------------------------------------------------------------------------

fn git_page(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let repos = crate::git::discover_repos(&app.ws.root);
    let active = crate::git::resolve_repo(&app.ws.root);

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
        bar = bar.child(ui::t(
            crate::i18n::tr(
                "当前工作目录下没有找到 Git 仓库（每个子文件夹可以是一个仓库）",
                "No Git repository found under this workspace (each sub folder may be its own repository)",
            ),
            11.,
            theme::INK_4,
        ));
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
                crate::git::set_active_repo(Some(std::path::Path::new(&repo_path)));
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
                        this.pick_work_dir(window, cx);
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
            let repo_label = crate::git::resolve_repo(&app.ws.root)
                .strip_prefix(&app.ws.root)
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
                this.pick_work_dir(window, cx);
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
