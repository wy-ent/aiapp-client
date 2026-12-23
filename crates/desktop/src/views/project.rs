//! Project detail page: AI team configuration, project memory, project file
//! configuration and the per-project artifacts folder.
//!
//! Opened from the sidebar project menu ("项目详情" / "查看产物"). Everything
//! here is scoped to one project: the
//! memory and the team live in the chat store next to that project, and the
//! artifacts live in an isolated folder per project
//! (`~/.aiapp/artifacts/<project-slug>`).

use gpui_kit::assets::IconName;
use gpui_kit::component::input::Textarea;
use gpui_kit::component::{h_flex, v_flex, Sizable};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::{App, ProjectDetail, ProjectTab};
use crate::chat::{self, ChatMode, PermissionMode};
use crate::prefs;
use crate::theme;
use crate::ui::{self, c};

const BODY_MAX_W: f32 = 760.;

pub fn render(app: &mut App, _window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let Some(detail) = app.project_detail.clone() else {
        return div().into_any_element();
    };
    let project = app
        .chat
        .projects
        .iter()
        .find(|p| p.path == detail.path)
        .cloned();
    let Some(project) = project else {
        // The project was deleted while its page was open.
        return v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .child(ui::icon(IconName::FolderX, 28., theme::INK_4))
            .child(ui::t(
                crate::i18n::tr("项目已被删除", "This project was deleted"),
                12.,
                theme::INK_3,
            ))
            .into_any_element();
    };

    let header = header(&project, cx);
    let tabs = tab_bar(detail.tab, cx);
    let body: AnyElement = match detail.tab {
        ProjectTab::Team => team_tab(app, &project, cx),
        ProjectTab::Memory => memory_tab(app, &project, cx),
        ProjectTab::Files => files_tab(app, &project, cx),
        ProjectTab::Artifacts => artifacts_tab(app, &detail, cx),
    };

    v_flex()
        .size_full()
        .bg(c(theme::SURFACE))
        .child(header)
        .child(tabs)
        .child(
            div()
                .id("project-detail-scroll")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scroll()
                .p(px(20.))
                .child(body),
        )
        .into_any_element()
}

// -------------------------------------------------------------------------
// Header + tabs
// -------------------------------------------------------------------------

fn header(project: &chat::Project, cx: &mut Context<App>) -> AnyElement {
    let name = project.name.clone();
    let path = project.path.clone();
    let browse_path = project.path.clone();
    let remote = project.remote.is_some();

    ui::h_flex()
        .h(px(46.))
        .w_full()
        .flex_shrink_0()
        .px(px(20.))
        .gap(px(10.))
        .items_center()
        .border_b_1()
        .border_color(c(theme::LINE))
        .child(
            ui::btn_outline(
                "project-detail-back",
                crate::i18n::tr("返回", "Back"),
            )
            .h(px(28.))
            .px(px(10.))
            .child(ui::icon(IconName::ArrowLeft, 12., theme::INK_3))
            .on_click(cx.listener(|this, _, _, cx| this.close_project_detail(cx))),
        )
        .child(
            div()
                .size(px(28.))
                .rounded(px(8.))
                .bg(c(theme::BRAND_50))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .child(ui::icon(
                    if remote {
                        IconName::Globe
                    } else {
                        IconName::FolderOpen
                    },
                    14.,
                    theme::BRAND_600,
                )),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(1.))
                .child(ui::tb(name, 13., theme::INK, ui::ui_semibold()))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .child(ui::mono(path, 10.5, theme::INK_4)),
                ),
        )
        .child(
            ui::btn_outline(
                "project-detail-browse",
                crate::i18n::tr("浏览文件", "Browse files"),
            )
            .h(px(28.))
            .px(px(10.))
            .child(ui::icon(IconName::FolderTree, 12., theme::INK_3))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.browse_project_files(&browse_path, window, cx);
            })),
        )
        .into_any_element()
}

fn tab_id(tab: ProjectTab) -> &'static str {
    match tab {
        ProjectTab::Team => "project-tab-team",
        ProjectTab::Memory => "project-tab-memory",
        ProjectTab::Files => "project-tab-files",
        ProjectTab::Artifacts => "project-tab-artifacts",
    }
}

fn tab_bar(active: ProjectTab, cx: &mut Context<App>) -> AnyElement {
    let tabs = [
        (
            ProjectTab::Team,
            crate::i18n::tr("AI 团队", "AI team"),
            IconName::Users,
        ),
        (
            ProjectTab::Memory,
            crate::i18n::tr("项目记忆", "Memory"),
            IconName::Brain,
        ),
        (
            ProjectTab::Files,
            crate::i18n::tr("文件配置", "Files"),
            IconName::FileCog,
        ),
        (
            ProjectTab::Artifacts,
            crate::i18n::tr("产物", "Artifacts"),
            IconName::Package,
        ),
    ];
    let mut bar = ui::h_flex()
        .w_full()
        .flex_shrink_0()
        .px(px(20.))
        .py(px(8.))
        .gap(px(6.))
        .items_center()
        .border_b_1()
        .border_color(c(theme::LINE_SOFT));
    for (tab, label, icon) in tabs {
        let selected = tab == active;
        bar = bar.child(
            div()
                .id(tab_id(tab))
                .h(px(28.))
                .px(px(10.))
                .rounded(px(7.))
                .flex()
                .items_center()
                .gap(px(6.))
                .flex_shrink_0()
                .cursor_pointer()
                .when(selected, |s| s.bg(c(theme::BRAND_50)))
                .when(!selected, |s| s.hover(|h| h.bg(c(theme::SURFACE_SOFT))))
                .text_size(px(12.))
                .line_height(relative(1.))
                .font_weight(ui::ui_medium())
                .text_color(c(if selected {
                    theme::BRAND_600
                } else {
                    theme::INK_2
                }))
                .child(ui::icon(
                    icon,
                    12.,
                    if selected {
                        theme::BRAND_600
                    } else {
                        theme::INK_3
                    },
                ))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| this.set_project_tab(tab, cx))),
        );
    }
    bar.into_any_element()
}

// -------------------------------------------------------------------------
// Small building blocks
// -------------------------------------------------------------------------

fn section(title: impl Into<SharedString>, hint: impl Into<SharedString>, body: AnyElement) -> AnyElement {
    let hint = hint.into();
    let hint_text = hint.to_string();
    v_flex()
        .w_full()
        .gap(px(8.))
        .child(
            v_flex()
                .gap(px(2.))
                .child(ui::tb(
                    title.into(),
                    12.5,
                    theme::INK,
                    ui::ui_semibold(),
                ))
                .when(!hint_text.is_empty(), |s| {
                    s.child(ui::t(hint_text, 11., theme::INK_4))
                }),
        )
        .child(body)
        .into_any_element()
}

fn choice_row(
    cx: &mut Context<App>,
    id: &'static str,
    selected: bool,
    title: String,
    desc: String,
    on_click: impl Fn(&mut App, &mut Window, &mut Context<App>) + 'static,
) -> Stateful<Div> {
    ui::h_flex()
        .id(id)
        .w_full()
        .px(px(10.))
        .py(px(7.))
        .gap(px(9.))
        .items_center()
        .rounded(px(8.))
        .border_1()
        .border_color(c(if selected {
            theme::BRAND_600
        } else {
            theme::LINE
        }))
        .bg(c(if selected {
            theme::BRAND_50
        } else {
            theme::SURFACE
        }))
        .cursor_pointer()
        .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
        .child(
            div()
                .size(px(14.))
                .rounded(px(999.))
                .border_1()
                .border_color(c(if selected {
                    theme::BRAND_600
                } else {
                    theme::LINE
                }))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .when(selected, |s| {
                    s.child(div().size(px(7.)).rounded(px(999.)).bg(c(theme::BRAND_600)))
                }),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(1.))
                .child(ui::tb(title, 12., theme::INK, ui::ui_medium()))
                .when(!desc.is_empty(), |s| s.child(ui::t(desc, 10.5, theme::INK_4))),
        )
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
}

fn option_chip(
    cx: &mut Context<App>,
    id: &'static str,
    selected: bool,
    label: String,
    on_click: impl Fn(&mut App, &mut Window, &mut Context<App>) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(28.))
        .px(px(10.))
        .rounded(px(7.))
        .border_1()
        .border_color(c(if selected {
            theme::BRAND_600
        } else {
            theme::LINE
        }))
        .bg(c(if selected {
            theme::BRAND_50
        } else {
            theme::SURFACE
        }))
        .flex()
        .items_center()
        .flex_shrink_0()
        .cursor_pointer()
        .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
        .text_size(px(11.5))
        .line_height(relative(1.))
        .font_weight(ui::ui_medium())
        .text_color(c(if selected {
            theme::BRAND_600
        } else {
            theme::INK_2
        }))
        .child(label)
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
}

// -------------------------------------------------------------------------
// AI team tab
// -------------------------------------------------------------------------

fn team_tab(app: &mut App, project: &chat::Project, cx: &mut Context<App>) -> AnyElement {
    let path = project.path.clone();
    let team = project.team.clone();

    let models: Vec<(String, String)> = app
        .prefs
        .models
        .iter()
        .map(|model| (model.id.clone(), model.name.clone()))
        .collect();
    let global_model = app
        .prefs
        .active_model_config()
        .map(|model| model.name.clone())
        .unwrap_or_default();

    // ---- default model -------------------------------------------------
    let mut model_rows = v_flex().w_full().gap(px(5.));
    {
        let path_for_global = path.clone();
        model_rows = model_rows.child(choice_row(
            cx,
            "project-model-global",
            team.model_id.trim().is_empty(),
            crate::i18n::tr("跟随全局默认模型", "Follow the global default model").to_string(),
            if global_model.is_empty() {
                crate::i18n::tr("未配置模型", "No model configured").to_string()
            } else {
                crate::trf!("当前全局：{name}", "Currently global: {name}", name = global_model)
            },
            move |this, _window, cx| this.set_project_model(&path_for_global, "", cx),
        ));
    }
    for (index, (model_id, model_name)) in models.into_iter().enumerate() {
        let selected = team.model_id.trim() == model_id;
        let path_for_model = path.clone();
        let id_for_click = model_id.clone();
        // A fixed set of element ids keeps the row identity stable while the
        // list is rebuilt every frame.
        let row_id: &'static str = match index {
            0 => "project-model-0",
            1 => "project-model-1",
            2 => "project-model-2",
            3 => "project-model-3",
            4 => "project-model-4",
            5 => "project-model-5",
            6 => "project-model-6",
            7 => "project-model-7",
            _ => "project-model-other",
        };
        model_rows = model_rows.child(choice_row(
            cx,
            row_id,
            selected,
            model_name,
            model_id.clone(),
            move |this, _window, cx| this.set_project_model(&path_for_model, &id_for_click, cx),
        ));
    }

    // ---- default permission --------------------------------------------
    let mut permission_chips = h_flex().w_full().flex_wrap().gap(px(6.)).items_center();
    {
        let path_for_default = path.clone();
        permission_chips = permission_chips.child(option_chip(
            cx,
            "project-perm-default",
            team.permission.is_none(),
            crate::i18n::tr("跟随默认", "Follow default").to_string(),
            move |this, _window, cx| this.set_project_permission(&path_for_default, None, cx),
        ));
    }
    for (index, permission) in PermissionMode::ALL.into_iter().enumerate() {
        let selected = team.permission == Some(permission);
        let path_for_perm = path.clone();
        let chip_id: &'static str = match index {
            0 => "project-perm-0",
            1 => "project-perm-1",
            _ => "project-perm-2",
        };
        permission_chips = permission_chips.child(option_chip(
            cx,
            chip_id,
            selected,
            permission.label().to_string(),
            move |this, _window, cx| this.set_project_permission(&path_for_perm, Some(permission), cx),
        ));
    }

    // ---- default chat mode ---------------------------------------------
    let mut mode_chips = h_flex().w_full().flex_wrap().gap(px(6.)).items_center();
    {
        let path_for_default = path.clone();
        mode_chips = mode_chips.child(option_chip(
            cx,
            "project-mode-default",
            team.mode.is_none(),
            crate::i18n::tr("跟随默认", "Follow default").to_string(),
            move |this, _window, cx| this.set_project_chat_mode(&path_for_default, None, cx),
        ));
    }
    for (index, mode) in ChatMode::ALL.into_iter().enumerate() {
        let selected = team.mode == Some(mode);
        let path_for_mode = path.clone();
        let chip_id: &'static str = match index {
            0 => "project-mode-0",
            1 => "project-mode-1",
            2 => "project-mode-2",
            _ => "project-mode-3",
        };
        mode_chips = mode_chips.child(option_chip(
            cx,
            chip_id,
            selected,
            mode.label().to_string(),
            move |this, _window, cx| this.set_project_chat_mode(&path_for_mode, Some(mode), cx),
        ));
    }

    // ---- team members ---------------------------------------------------
    let mut member_cards = div().flex().flex_wrap().gap(px(8.));
    for (index, member) in chat::TEAM_MEMBERS.iter().enumerate() {
        let enabled = team.member_enabled(member.id);
        let path_for_member = path.clone();
        let member_id = member.id.to_string();
        let card_id: &'static str = match index {
            0 => "project-member-0",
            1 => "project-member-1",
            2 => "project-member-2",
            3 => "project-member-3",
            4 => "project-member-4",
            _ => "project-member-5",
        };
        member_cards = member_cards.child(
            ui::h_flex()
                .id(card_id)
                .w(px(232.))
                .p(px(9.))
                .gap(px(8.))
                .items_center()
                .rounded(px(9.))
                .border_1()
                .border_color(c(if enabled {
                    theme::BRAND_600
                } else {
                    theme::LINE
                }))
                .bg(c(if enabled {
                    theme::SURFACE
                } else {
                    theme::SURFACE_SOFT
                }))
                .cursor_pointer()
                .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
                .child(ui::avatar(
                    member.name().chars().next().unwrap_or('a').to_string(),
                    26.,
                    if enabled { member.hue } else { theme::LINE },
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
                            if enabled {
                                theme::INK
                            } else {
                                theme::INK_3
                            },
                            ui::ui_medium(),
                        ))
                        .child(ui::t(member.desc(), 10., theme::INK_4)),
                )
                .when(enabled, |s| {
                    s.child(ui::icon(IconName::Check, 12., theme::BRAND_600))
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.toggle_project_member(&path_for_member, &member_id, cx)
                })),
        );
    }

    v_flex()
        .w_full()
        .max_w(px(BODY_MAX_W))
        .gap(px(18.))
        .child(section(
            crate::i18n::tr("默认模型", "Default model"),
            crate::i18n::tr(
                "这个项目的新对话使用哪个模型；默认跟随全局设置。",
                "Which model new chats in this project use; follows the global setting by default.",
            ),
            model_rows.into_any_element(),
        ))
        .child(section(
            crate::i18n::tr("默认权限模式", "Default permission"),
            crate::i18n::tr(
                "这个项目新建对话时的默认权限。",
                "Permission used when a new chat is created in this project.",
            ),
            permission_chips.into_any_element(),
        ))
        .child(section(
            crate::i18n::tr("默认对话模式", "Default chat mode"),
            crate::i18n::tr(
                "这个项目新建对话时的默认模式。",
                "Chat mode used when a new chat is created in this project.",
            ),
            mode_chips.into_any_element(),
        ))
        .child(section(
            crate::i18n::tr("团队成员", "Team members"),
            crate::i18n::tr(
                "启用的成员会作为 AI 团队写进提示词，点击卡片可开启或关闭。",
                "Enabled members are described to the model as its AI team; click a card to toggle it.",
            ),
            member_cards.into_any_element(),
        ))
        .into_any_element()
}

// -------------------------------------------------------------------------
// Project memory tab
// -------------------------------------------------------------------------

fn memory_tab(app: &mut App, project: &chat::Project, cx: &mut Context<App>) -> AnyElement {
    let path = project.path.clone();
    let input = app.project_memory_input.clone();
    let chars = project.memory.chars().count();

    v_flex()
        .w_full()
        .max_w(px(BODY_MAX_W))
        .gap(px(10.))
        .child(ui::t(
            crate::i18n::tr(
                "记录这个项目的约定、术语或偏好。保存后，新对话会把它一起发给模型。",
                "Notes, conventions and preferences for this project. Once saved, new chats send them to the model.",
            ),
            11.5,
            theme::INK_3,
        ))
        .child(
            div()
                .w_full()
                .rounded(px(9.))
                .bg(c(theme::SURFACE))
                .border_1()
                .border_color(c(theme::LINE))
                .overflow_hidden()
                .child(
                    Textarea::new(&input)
                        .appearance(false)
                        .bordered(false)
                        .h(px(240.))
                        .w_full()
                        .p(px(10.))
                        .text_size(px(12.))
                        .text_color(c(theme::INK)),
                ),
        )
        .child(
            ui::h_flex()
                .w_full()
                .gap(px(8.))
                .items_center()
                .child(ui::t(
                    crate::trf!("已保存 {chars} 字符", "{chars} characters saved", chars = chars),
                    10.5,
                    theme::INK_4,
                ))
                .child(div().flex_1())
                .child(
                    ui::btn_primary("project-memory-save", crate::i18n::tr("保存", "Save"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.save_project_memory(&path, window, cx)
                        })),
                ),
        )
        .into_any_element()
}

// -------------------------------------------------------------------------
// File configuration tab
// -------------------------------------------------------------------------

fn files_tab(app: &mut App, project: &chat::Project, cx: &mut Context<App>) -> AnyElement {
    let path = project.path.clone();
    let remote = project.remote.is_some();
    let config_files = app
        .project_detail
        .as_ref()
        .map(|detail| detail.config_files.clone())
        .unwrap_or_default();
    let artifacts_dir = prefs::project_artifacts_dir(&path).display().to_string();

    let mut rows = v_flex().w_full().gap(px(5.));
    if remote {
        rows = rows.child(ui::t(
            crate::i18n::tr(
                "远程项目不扫描本地配置文件；可在「浏览文件」中查看远端目录。",
                "Remote projects are not scanned for local config files; use Browse files to inspect the remote directory.",
            ),
            11.,
            theme::INK_4,
        ));
    }
    for (index, (rel, present, size)) in config_files.into_iter().enumerate() {
        let path_for_open = path.clone();
        let rel_for_open = rel.clone();
        let row_id: &'static str = match index {
            0 => "project-file-0",
            1 => "project-file-1",
            2 => "project-file-2",
            3 => "project-file-3",
            4 => "project-file-4",
            _ => "project-file-5",
        };
        rows = rows.child(
            ui::h_flex()
                .w_full()
                .px(px(10.))
                .py(px(7.))
                .gap(px(8.))
                .items_center()
                .rounded(px(8.))
                .border_1()
                .border_color(c(theme::LINE_SOFT))
                .child(ui::icon(
                    if present {
                        IconName::FileText
                    } else {
                        IconName::FileX
                    },
                    13.,
                    if present {
                        theme::INK_3
                    } else {
                        theme::INK_4
                    },
                ))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .child(ui::mono(
                            rel.clone(),
                            11.5,
                            if present { theme::INK } else { theme::INK_4 },
                        )),
                )
                .child(if present {
                    ui::pill(format!("{size} B"), theme::SURFACE_SOFT, theme::INK_3)
                } else {
                    ui::pill(
                        crate::i18n::tr("未找到", "Not found"),
                        theme::SURFACE_SOFT,
                        theme::INK_4,
                    )
                })
                .child(div().flex_1())
                .when(present, |s| {
                    s.child(
                        ui::btn_outline(row_id, crate::i18n::tr("打开", "Open"))
                            .h(px(24.))
                            .px(px(8.))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_project_file(&path_for_open, &rel_for_open, window, cx)
                            })),
                    )
                }),
        );
    }

    v_flex()
        .w_full()
        .max_w(px(BODY_MAX_W))
        .gap(px(18.))
        .child(section(
            crate::i18n::tr("工作目录", "Working directory"),
            crate::i18n::tr(
                "项目的文件与终端命令都在这个目录下。",
                "Project files and terminal commands all live in this directory.",
            ),
            div()
                .w_full()
                .px(px(10.))
                .py(px(8.))
                .rounded(px(8.))
                .bg(c(theme::SURFACE_SOFT))
                .child(ui::mono(path, 11.5, theme::INK_2))
                .into_any_element(),
        ))
        .child(section(
            crate::i18n::tr("配置文件", "Config files"),
            crate::i18n::tr(
                "项目根目录下常见的配置文件。",
                "Common configuration files in the project root.",
            ),
            rows.into_any_element(),
        ))
        .child(section(
            crate::i18n::tr("产物目录", "Artifacts folder"),
            crate::i18n::tr(
                "每个项目单独一个产物目录，互不混在一起。",
                "Every project has its own artifacts folder, isolated from the others.",
            ),
            div()
                .w_full()
                .px(px(10.))
                .py(px(8.))
                .rounded(px(8.))
                .bg(c(theme::SURFACE_SOFT))
                .child(ui::mono(artifacts_dir, 11.5, theme::INK_2))
                .into_any_element(),
        ))
        .into_any_element()
}

// -------------------------------------------------------------------------
// Artifacts tab
// -------------------------------------------------------------------------

fn artifacts_tab(app: &mut App, detail: &ProjectDetail, cx: &mut Context<App>) -> AnyElement {
    let dir = prefs::project_artifacts_dir(&detail.path);
    let dir_text = dir.display().to_string();
    let local = !detail.path.starts_with("ssh://");
    let dir_for_open = dir.clone();

    let mut list = v_flex().w_full().gap(px(5.));
    if let Some(err) = &detail.artifacts_error {
        list = list.child(ui::t(
            crate::trf!("读取产物目录失败：{err}", "Failed to read the artifacts folder: {err}"),
            11.,
            theme::RED_INK,
        ));
    } else if detail.artifacts.is_empty() {
        list = list.child(
            v_flex()
                .w_full()
                .py(px(24.))
                .items_center()
                .gap(px(6.))
                .child(ui::icon(IconName::PackageOpen, 24., theme::INK_4))
                .child(ui::t(
                    crate::i18n::tr("这个项目还没有产物", "No artifacts for this project yet"),
                    12.,
                    theme::INK_3,
                ))
                .child(ui::t(
                    crate::i18n::tr(
                        "把构建结果、截图或导出文件放进上面的产物目录即可在这里看到。",
                        "Put build results, screenshots or exports into the artifacts folder above to see them here.",
                    ),
                    10.5,
                    theme::INK_4,
                )),
        );
    }
    for (index, (name, is_dir)) in detail.artifacts.iter().enumerate() {
        let row_id: &'static str = match index {
            0 => "project-artifact-0",
            1 => "project-artifact-1",
            2 => "project-artifact-2",
            3 => "project-artifact-3",
            4 => "project-artifact-4",
            5 => "project-artifact-5",
            6 => "project-artifact-6",
            7 => "project-artifact-7",
            _ => "project-artifact-other",
        };
        let full = dir.join(name);
        list = list.child(
            ui::h_flex()
                .id(row_id)
                .w_full()
                .px(px(10.))
                .py(px(7.))
                .gap(px(8.))
                .items_center()
                .rounded(px(8.))
                .border_1()
                .border_color(c(theme::LINE_SOFT))
                .when(local, |s| s.cursor_pointer())
                .when(local, |s| s.hover(|h| h.bg(c(theme::SURFACE_SOFT))))
                .child(ui::icon(
                    if *is_dir {
                        IconName::Folder
                    } else {
                        IconName::File
                    },
                    13.,
                    theme::INK_3,
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .child(ui::mono(name.clone(), 11.5, theme::INK_2)),
                )
                .when(local, |s| {
                    s.on_click(cx.listener(move |_this, _, _, cx| {
                        crate::app::open_folder(&full);
                        cx.notify();
                    }))
                }),
        );
    }

    v_flex()
        .w_full()
        .max_w(px(BODY_MAX_W))
        .gap(px(12.))
        .child(
            ui::h_flex()
                .w_full()
                .gap(px(8.))
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .child(ui::mono(dir_text, 11.5, theme::INK_3)),
                )
                .child(
                    ui::btn_outline(
                        "project-artifacts-refresh",
                        crate::i18n::tr("刷新", "Refresh"),
                    )
                    .h(px(28.))
                    .px(px(10.))
                    .child(ui::icon(IconName::RotateCw, 12., theme::INK_3))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.refresh_project_detail();
                        cx.notify();
                    })),
                )
                .when(local, |s| {
                    s.child(
                        ui::btn_outline(
                            "project-artifacts-open",
                            crate::i18n::tr("打开目录", "Open folder"),
                        )
                        .h(px(28.))
                        .px(px(10.))
                        .child(ui::icon(IconName::FolderOpen, 12., theme::INK_3))
                        .on_click(cx.listener(move |_this, _, _, cx| {
                            let _ = std::fs::create_dir_all(&dir_for_open);
                            crate::app::open_folder(&dir_for_open);
                            cx.notify();
                        })),
                    )
                }),
        )
        .child(list.into_any_element())
        .into_any_element()
}
