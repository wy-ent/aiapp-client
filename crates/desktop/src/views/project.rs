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

use crate::app::{App, ItemFilter, ProjectDetail, ProjectTab};
use crate::chat::{self, ChatMode, PermissionMode};
use crate::core::prefs;
use crate::ui::theme;
use crate::ui::{self, c};

const BODY_MAX_W: f32 = 760.;

pub fn render(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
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
                crate::ui::i18n::tr("项目已被删除", "This project was deleted"),
                12.,
                theme::INK_3,
            ))
            .into_any_element();
    };

    let header = header(&project, cx);
    let tabs = tab_bar(detail.tab, cx);
    let body: AnyElement = match detail.tab {
        ProjectTab::Team => team_tab(app, &project, window, cx),
        ProjectTab::Memory => memory_tab(app, &project, cx),
        ProjectTab::Items => items_tab(app, &project, window, cx),
        ProjectTab::Capabilities => capabilities_tab(&project, cx),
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
                crate::ui::i18n::tr("返回", "Back"),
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
                crate::ui::i18n::tr("浏览文件", "Browse files"),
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
        ProjectTab::Items => "project-tab-items",
        ProjectTab::Capabilities => "project-tab-capabilities",
        ProjectTab::Files => "project-tab-files",
        ProjectTab::Artifacts => "project-tab-artifacts",
    }
}

fn tab_bar(active: ProjectTab, cx: &mut Context<App>) -> AnyElement {
    let tabs = [
        (
            ProjectTab::Team,
            crate::ui::i18n::tr("AI 团队", "AI team"),
            IconName::Users,
        ),
        (
            ProjectTab::Memory,
            crate::ui::i18n::tr("项目记忆", "Memory"),
            IconName::Brain,
        ),
        (
            ProjectTab::Items,
            crate::ui::i18n::tr("需求与待办", "Requirements & to-dos"),
            IconName::ListTodo,
        ),
        (
            ProjectTab::Capabilities,
            crate::ui::i18n::tr("能力", "Capabilities"),
            IconName::Sparkles,
        ),
        (
            ProjectTab::Files,
            crate::ui::i18n::tr("文件配置", "Files"),
            IconName::FileCog,
        ),
        (
            ProjectTab::Artifacts,
            crate::ui::i18n::tr("产物", "Artifacts"),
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

fn team_tab(
    app: &mut App,
    project: &chat::Project,
    window: &mut Window,
    cx: &mut Context<App>,
) -> AnyElement {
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
            crate::ui::i18n::tr("跟随全局默认模型", "Follow the global default model").to_string(),
            if global_model.is_empty() {
                crate::ui::i18n::tr("未配置模型", "No model configured").to_string()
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
            crate::ui::i18n::tr("跟随默认", "Follow default").to_string(),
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
            crate::ui::i18n::tr("跟随默认", "Follow default").to_string(),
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

    // ---- 员工名单（项目级，可自定义） --------------------------------------
    // 每位员工都能直接开一条单聊（卡片上的「对话」），也能编辑 / 删除；「新增员工」
    // 打开弹窗加一位自己的员工，「恢复默认」换回自带的角色名单，「拉群协作」把名单
    // 里的人先勾上、打开建群弹窗（至少 2 位才能建群）。
    let roster: Vec<chat::TeamMember> = team.members.clone();
    let all_ids: Vec<String> = roster.iter().map(|member| member.id.clone()).collect();
    let path_for_group = path.clone();
    let group_button = ui::btn_soft(
        "project-team-group",
        crate::ui::i18n::tr("发起协作", "Start collaboration"),
    )
    .h(px(28.))
    .px(px(10.))
    .child(ui::icon(IconName::Users, 12., theme::VIOLET))
    .on_click(cx.listener(move |this, _, _window, cx| {
        this.open_group_modal(&path_for_group, &all_ids, cx);
    }));
    let path_for_reset = path.clone();
    let reset_button = ui::btn_ghost(
        "project-team-reset",
        crate::ui::i18n::tr("恢复默认", "Reset to defaults"),
    )
    .h(px(28.))
    .px(px(8.))
    .on_click(cx.listener(move |this, _, _, cx| {
        this.reset_project_members(&path_for_reset, cx);
    }));
    let path_for_add = path.clone();
    let add_button = ui::btn_soft(
        "project-team-add",
        crate::ui::i18n::tr("新增员工", "Add employee"),
    )
    .h(px(28.))
    .px(px(10.))
    .child(ui::icon(IconName::Plus, 12., theme::BRAND_600))
    .on_click(cx.listener(move |this, _, window, cx| {
        this.open_member_modal(&path_for_add, None, window, cx);
    }));

    let mut member_cards = div().flex().flex_wrap().gap(px(8.));
    for (index, member) in roster.iter().enumerate() {
        let path_for_chat = path.clone();
        let member_for_chat = member.id.clone();
        let path_for_edit = path.clone();
        let member_for_edit = member.id.clone();
        let path_for_remove = path.clone();
        let member_for_remove = member.id.clone();
        let card_id: &'static str = match index {
            0 => "project-member-0",
            1 => "project-member-1",
            2 => "project-member-2",
            3 => "project-member-3",
            4 => "project-member-4",
            5 => "project-member-5",
            6 => "project-member-6",
            _ => "project-member-7",
        };
        let chat_btn_id: &'static str = match index {
            0 => "project-member-chat-0",
            1 => "project-member-chat-1",
            2 => "project-member-chat-2",
            3 => "project-member-chat-3",
            4 => "project-member-chat-4",
            5 => "project-member-chat-5",
            6 => "project-member-chat-6",
            _ => "project-member-chat-7",
        };
        let edit_btn_id: &'static str = match index {
            0 => "project-member-edit-0",
            1 => "project-member-edit-1",
            2 => "project-member-edit-2",
            3 => "project-member-edit-3",
            4 => "project-member-edit-4",
            5 => "project-member-edit-5",
            6 => "project-member-edit-6",
            _ => "project-member-edit-7",
        };
        let remove_btn_id: &'static str = match index {
            0 => "project-member-remove-0",
            1 => "project-member-remove-1",
            2 => "project-member-remove-2",
            3 => "project-member-remove-3",
            4 => "project-member-remove-4",
            5 => "project-member-remove-5",
            6 => "project-member-remove-6",
            _ => "project-member-remove-7",
        };
        member_cards = member_cards.child(
            ui::h_flex()
                .id(card_id)
                .w(px(300.))
                .p(px(9.))
                .gap(px(8.))
                .items_center()
                .rounded(px(9.))
                .border_1()
                .border_color(c(theme::LINE))
                .bg(c(theme::SURFACE))
                .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
                .child(ui::avatar(member.initial(), 26., member.hue, theme::SURFACE))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(1.))
                        .child(ui::tb(
                            member.label(),
                            11.5,
                            theme::INK,
                            ui::ui_medium(),
                        ))
                        .child(ui::t(member.desc(), 10., theme::INK_4)),
                )
                // 和这位员工单聊（一位员工在一个项目里只有一条单聊）。
                .child(
                    ui::btn_soft(chat_btn_id, crate::ui::i18n::tr("对话", "Chat"))
                        .h(px(24.))
                        .px(px(8.))
                        .child(ui::icon(IconName::MessageSquare, 11., theme::BRAND_600))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.open_direct_chat(&path_for_chat, &member_for_chat, window, cx);
                        })),
                )
                // 改这位员工的姓名 / 角色 / 职责。
                .child(
                    div()
                        .id(edit_btn_id)
                        // 只挡点击不挡滚轮：`occlude()` 会让后面的滚动容器收不到滚轮。
                        .block_mouse_except_scroll()
                        .size(px(24.))
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(c(theme::LINE_SOFT)))
                        .child(ui::icon(IconName::Pencil, 11., theme::INK_3))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.open_member_modal(
                                &path_for_edit,
                                Some(&member_for_edit),
                                window,
                                cx,
                            );
                        })),
                )
                // 从名单里删掉这位员工。
                .child(
                    div()
                        .id(remove_btn_id)
                        .block_mouse_except_scroll()
                        .size(px(24.))
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(c(theme::RED_50)))
                        .child(ui::icon(IconName::Trash, 11., theme::INK_4))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.remove_project_member(&path_for_remove, &member_for_remove, cx);
                        })),
                ),
        );
    }
    let members_body = v_flex()
        .w_full()
        .gap(px(8.))
        .child(
            ui::h_flex()
                .w_full()
                .items_center()
                .gap(px(8.))
                .child(ui::t(
                    crate::ui::i18n::tr(
                        "员工是每个项目自己的：可以改名字 / 角色 / 职责，也可以新增、删除。自带的是角色名（产品经理 / 设计师 / 前端工程师 / 后端工程师 / 测试工程师）。",
                        "Employees belong to this project: rename them, change their role or duty, add your own or remove one. The built-in ones are named by role (product manager, frontend engineer, backend engineer, QA engineer …).",
                    ),
                    11.,
                    theme::INK_4,
                ))
                .child(div().flex_1())
                .child(reset_button)
                .child(add_button)
                .child(group_button),
        )
        .child(member_cards);

    v_flex()
        .w_full()
        .max_w(px(BODY_MAX_W))
        .gap(px(18.))
        .child(section(
            crate::ui::i18n::tr("默认模型", "Default model"),
            crate::ui::i18n::tr(
                "这个项目的新对话使用哪个模型；默认跟随全局设置。",
                "Which model new chats in this project use; follows the global setting by default.",
            ),
            model_rows.into_any_element(),
        ))
        .child(section(
            crate::ui::i18n::tr("默认权限模式", "Default permission"),
            crate::ui::i18n::tr(
                "这个项目新建对话时的默认权限。",
                "Permission used when a new chat is created in this project.",
            ),
            permission_chips.into_any_element(),
        ))
        .child(section(
            crate::ui::i18n::tr("默认对话模式", "Default chat mode"),
            crate::ui::i18n::tr(
                "这个项目新建对话时的默认模式。",
                "Chat mode used when a new chat is created in this project.",
            ),
            mode_chips.into_any_element(),
        ))
        .child(section(
            crate::ui::i18n::tr("团队成员", "Team members"),
            crate::ui::i18n::tr(
                "一个角色就是一位 AI 员工：可以单独对话，也可以拉几位一起协作、互相发消息、执行任务。",
                "Each role is an AI employee: talk to one directly, or put several into a collaboration where they message each other and get work done.",
            ),
            members_body.into_any_element(),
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
            crate::ui::i18n::tr(
                "记录这个项目的约定、术语或偏好。保存后，新对话会把它一起发给模型。所有项目通用的约定请写在「设置 → 全局记忆」，那段内容会排在这里之前。",
                "Notes, conventions and preferences for this project. Once saved, new chats send them to the model. Notes shared by every project belong in Settings → Global memory; that text is sent before this one.",
            ),
            11.5,
            theme::INK_3,
        ))
        // 需求 / 待办有自己的一页，不用抄进记忆文档：这里只给一行引导。
        .when(project.requirements.len() + project.todos.len() > 0, |s| {
            s.child(
                ui::h_flex()
                    .w_full()
                    .px(px(10.))
                    .py(px(8.))
                    .gap(px(8.))
                    .items_center()
                    .rounded(px(9.))
                    .bg(c(theme::SURFACE_SOFT))
                    .border_1()
                    .border_color(c(theme::LINE_SOFT))
                    .child(ui::icon(IconName::ListTodo, 13., theme::INK_3))
                    .child(
                        div().flex_1().min_w_0().child(ui::t(
                            crate::trf!(
                                "待办 {todos} 条、需求 {requirements} 条记在「需求与待办」，不用抄到这里来。",
                                "To-dos {todos}, requirements {requirements} live under Requirements & to-dos — no need to copy them here.",
                                todos = project.todos.len(),
                                requirements = project.requirements.len()
                            ),
                            11.,
                            theme::INK_3,
                        )),
                    )
                    .child(
                        ui::btn_outline(
                            "project-memory-goto-items",
                            crate::ui::i18n::tr("去查看", "Open"),
                        )
                        .h(px(24.))
                        .px(px(8.))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_project_tab(ProjectTab::Items, cx);
                        })),
                    ),
            )
        })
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
                    ui::btn_primary("project-memory-save", crate::ui::i18n::tr("保存", "Save"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.save_project_memory(&path, window, cx)
                        })),
                ),
        )
        .into_any_element()
}

// -------------------------------------------------------------------------
// Capabilities tab (项目能力沉淀)
// -------------------------------------------------------------------------

/// 每个分区最多画多少行（规则 / 记忆合计上限 200 条，超出的在底部说明）。
const CAPABILITY_ROWS_SHOWN: usize = 50;

fn capabilities_tab(project: &chat::Project, cx: &mut Context<App>) -> AnyElement {
    let path = project.path.clone();
    let auto = project.capabilities.auto;
    let skills = crate::app::project_skill_packages(&path);
    let rules = project.capabilities.rules.clone();
    let notes = project.capabilities.notes.clone();

    // ---- 顶部：标题 + 「自动沉淀」开关 --------------------------------
    let path_for_switch = path.clone();
    let header = ui::h_flex()
        .w_full()
        .items_center()
        .gap(px(10.))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(ui::tb(
                    crate::ui::i18n::tr("项目能力", "Project capabilities"),
                    13.,
                    theme::INK,
                    ui::ui_semibold(),
                ))
                .child(ui::t(
                    crate::ui::i18n::tr(
                        "对话里识别到的做法、规则与偏好会沉淀到这里，这个项目的后续对话自动用上。",
                        "How-tos, rules and preferences spotted in a chat are captured here and reused by later chats of this project.",
                    ),
                    11.,
                    theme::INK_4,
                )),
        )
        .child(
            ui::h_flex()
                .id("project-capture-auto")
                .gap(px(7.))
                .items_center()
                .flex_shrink_0()
                .cursor_pointer()
                .child(ui::t(
                    crate::ui::i18n::tr("自动沉淀", "Auto-capture"),
                    11.5,
                    theme::INK_3,
                ))
                .child(crate::views::settings::switch_knob(auto))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let next = !this
                        .chat
                        .projects
                        .iter()
                        .find(|p| p.path == path_for_switch)
                        .map(|p| p.capabilities.auto)
                        .unwrap_or(true);
                    this.set_project_capture_auto(&path_for_switch, next, cx);
                })),
        );

    // ---- 三个分区 --------------------------------------------------------
    let skill_count = skills.len();
    let rule_count = rules.len();
    let note_count = notes.len();

    let mut skill_rows = v_flex().w_full().gap(px(4.));
    for (index, skill) in skills.iter().take(CAPABILITY_ROWS_SHOWN).enumerate() {
        let path_for_remove = path.clone();
        let id_for_remove = skill.id.clone();
        let source = format!(".aiapp/skills/{}", skill.id);
        skill_rows = skill_rows.child(
            ui::h_flex()
                .id(("project-capability-skill", index))
                .w_full()
                .px(px(10.))
                .py(px(6.))
                .gap(px(8.))
                .items_center()
                .rounded(px(9.))
                .border_1()
                .border_color(c(theme::LINE_SOFT))
                .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
                .child(ui::icon(IconName::Brain, 15., theme::VIOLET))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(1.))
                        .child(ui::tb(
                            skill.name().to_string(),
                            12.,
                            theme::INK,
                            ui::ui_semibold(),
                        ))
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(ui::t(
                                    clip_text(skill.desc(), 60),
                                    11.,
                                    theme::INK_3,
                                )),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .max_w(px(200.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(ui::mono(source, 10.5, theme::INK_4)),
                )
                .child(
                    div()
                        .id(("project-capability-skill-remove", index))
                        .block_mouse_except_scroll()
                        .size(px(24.))
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .cursor_pointer()
                        .hover(|s| s.bg(c(theme::RED_50)))
                        .child(ui::icon(IconName::Trash, 11., theme::INK_4))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.remove_project_capability(
                                &path_for_remove,
                                chat::CapabilityKind::Skill,
                                &id_for_remove,
                                cx,
                            );
                        })),
                ),
        );
    }

    let rule_rows = capability_entry_rows(
        &path,
        &rules,
        chat::CapabilityKind::Rule,
        theme::AMBER_INK,
        cx,
    );
    let note_rows = capability_entry_rows(
        &path,
        &notes,
        chat::CapabilityKind::Memory,
        theme::BRAND,
        cx,
    );

    let skills_body: AnyElement = if skills.is_empty() {
        empty_hint(crate::ui::i18n::tr(
            "还没有项目技能：对话里给出一套做法，模型会问要不要存成技能。",
            "No project skills yet: when a chat produces a reusable how-to the model offers to save it.",
        ))
    } else {
        skill_rows.into_any_element()
    };

    let total = skill_count + rule_count + note_count;
    let mut body = v_flex()
        .w_full()
        .max_w(px(BODY_MAX_W))
        .gap(px(16.))
        .child(header);
    if total == 0 {
        // 空态：三类都还没有东西时给一张说明卡 + 一个直奔项目记忆的按钮。
        body = body.child(
            div()
                .w_full()
                .py(px(26.))
                .px(px(16.))
                .rounded(px(12.))
                .border_1()
                .border_color(c(theme::LINE_SOFT))
                .bg(c(theme::SURFACE_SOFT))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.))
                .child(ui::icon(IconName::Brain, 24., theme::INK_4))
                .child(ui::t(
                    crate::ui::i18n::tr(
                        "这个项目还没有沉淀任何能力",
                        "Nothing captured for this project yet",
                    ),
                    12.5,
                    theme::INK_2,
                ))
                .child(ui::t(
                    crate::ui::i18n::tr(
                        "在对话里给出做法或规则，我会说一句「已沉淀到本项目」。",
                        "Give a how-to or a rule in a chat and I will say \"saved to this project\".",
                    ),
                    11.,
                    theme::INK_4,
                ))
                .child(
                    ui::btn_outline(
                        "project-capabilities-empty-memory",
                        crate::ui::i18n::tr("去项目记忆", "Project memory"),
                    )
                    .h(px(26.))
                    .px(px(10.))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_project_tab(ProjectTab::Memory, cx)
                    })),
                ),
        );
    }

    body = body
        .child(section(
            crate::trf!(
                "技能（{count}）",
                "Skills ({count})",
                count = skill_count
            ),
            crate::ui::i18n::tr(
                "本项目自建的技能包，落在 .aiapp/skills/，在 / 候选里排在「本项目」分组。",
                "Skill packages written for this project under .aiapp/skills/; they sit in the \"This project\" group of the / picker.",
            ),
            skills_body,
        ))
        .child(section(
            crate::trf!("规则（{count}）", "Rules ({count})", count = rule_count),
            crate::ui::i18n::tr(
                "硬约束，每轮都写进系统提示的 Project rules 段。",
                "Hard constraints, sent in the system prompt's Project rules section on every turn.",
            ),
            rule_rows,
        ))
        .child(section(
            crate::trf!("记忆（{count}）", "Memory ({count})", count = note_count),
            crate::ui::i18n::tr(
                "事实与偏好，与「项目记忆」文本框一起注入 Project memory 段。",
                "Facts and preferences, injected into the Project memory section together with the memory text box.",
            ),
            note_rows,
        ));
    body.into_any_element()
}

/// 规则 / 记忆两类条目的行（小圆点 + 正文 + 来源 + 删除）。
fn capability_entry_rows(
    path: &str,
    entries: &[chat::CapabilityEntry],
    kind: chat::CapabilityKind,
    dot: u32,
    cx: &mut Context<App>,
) -> AnyElement {
    if entries.is_empty() {
        return empty_hint(crate::ui::i18n::tr(
            "还没有",
            "Nothing yet",
        ));
    }
    let mut rows = v_flex().w_full().gap(px(4.));
    for (index, entry) in entries.iter().take(CAPABILITY_ROWS_SHOWN).enumerate() {
        let path_for_remove = path.to_string();
        let id_for_remove = entry.id.clone();
        let source = crate::app::entry_source_label(entry);
        rows = rows.child(
            ui::h_flex()
                .id(("project-capability-entry", index + kind_offset(kind)))
                .w_full()
                .px(px(10.))
                .py(px(6.))
                .gap(px(8.))
                .items_center()
                .rounded(px(9.))
                .border_1()
                .border_color(c(theme::LINE_SOFT))
                .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
                .child(
                    div()
                        .size(px(6.))
                        .rounded(px(999.))
                        .flex_shrink_0()
                        .bg(c(dot)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(12.))
                        .line_height(relative(1.4))
                        .text_color(c(theme::INK))
                        .child(clip_text(entry.text.trim(), 160)),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .max_w(px(160.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(ui::t(source, 10.5, theme::INK_4)),
                )
                .child(
                    div()
                        .id(("project-capability-remove", index + kind_offset(kind)))
                        .block_mouse_except_scroll()
                        .size(px(24.))
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .cursor_pointer()
                        .hover(|s| s.bg(c(theme::RED_50)))
                        .child(ui::icon(IconName::Trash, 11., theme::INK_4))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.remove_project_capability(
                                &path_for_remove,
                                kind,
                                &id_for_remove,
                                cx,
                            );
                        })),
                ),
        );
    }
    if entries.len() > CAPABILITY_ROWS_SHOWN {
        let rest = entries.len() - CAPABILITY_ROWS_SHOWN;
        rows = rows.child(ui::t(
            crate::trf!("还有 {rest} 条", "{rest} more"),
            11.,
            theme::INK_4,
        ));
    }
    let _ = cx;
    rows.into_any_element()
}

/// 两类条目共用一组行 id，用偏移量错开，避免规则与记忆的行 id 撞车。
fn kind_offset(kind: chat::CapabilityKind) -> usize {
    match kind {
        chat::CapabilityKind::Rule => 0,
        chat::CapabilityKind::Memory => 1000,
        chat::CapabilityKind::Skill => 2000,
    }
}

/// 分区里的空态一行灰字。
fn empty_hint(text: impl Into<SharedString>) -> AnyElement {
    div()
        .w_full()
        .px(px(10.))
        .py(px(8.))
        .rounded(px(8.))
        .bg(c(theme::SURFACE_SOFT))
        .child(ui::t(text, 11., theme::INK_4))
        .into_any_element()
}

/// 单行截断（列表里不撑高）。
fn clip_text(text: &str, limit: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= limit {
        text
    } else {
        let mut out: String = text.chars().take(limit).collect();
        out.push('…');
        out
    }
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
            crate::ui::i18n::tr(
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
                        crate::ui::i18n::tr("未找到", "Not found"),
                        theme::SURFACE_SOFT,
                        theme::INK_4,
                    )
                })
                .child(div().flex_1())
                .when(present, |s| {
                    s.child(
                        ui::btn_outline(row_id, crate::ui::i18n::tr("打开", "Open"))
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
            crate::ui::i18n::tr("工作目录", "Working directory"),
            crate::ui::i18n::tr(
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
            crate::ui::i18n::tr("配置文件", "Config files"),
            crate::ui::i18n::tr(
                "项目根目录下常见的配置文件。",
                "Common configuration files in the project root.",
            ),
            rows.into_any_element(),
        ))
        .child(section(
            crate::ui::i18n::tr("产物目录", "Artifacts folder"),
            crate::ui::i18n::tr(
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
    let local = !detail.path.starts_with("ssh://");
    // 远程项目的产物在远端工作区里面（要改的那个仓库下 `.aiapp/artifacts/`），本机盘上
    // 那份目录里什么都没有 —— 路径照远端写，别把人指到一个空的本地目录。
    let dir_text = if local {
        dir.display().to_string()
    } else {
        format!(
            "{}（{}）",
            crate::remote::artifacts::ARTIFACTS_REL,
            crate::ui::i18n::tr("远端工作区内", "inside the remote workspace")
        )
    };
    let dir_for_open = dir.clone();

    let mut list = v_flex().w_full().gap(px(5.));
    if let Some(err) = &detail.artifacts_error {
        list = list.child(crate::chat::live::copyable_text(
            "project-artifacts-error-copy",
            crate::trf!("读取产物目录失败：{err}", "Failed to read the artifacts folder: {err}"),
            11.,
            theme::RED_INK,
            cx,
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
                    crate::ui::i18n::tr("这个项目还没有产物", "No artifacts for this project yet"),
                    12.,
                    theme::INK_3,
                ))
                .child(ui::t(
                    if local {
                        crate::ui::i18n::tr(
                            "把构建结果、截图或导出文件放进上面的产物目录即可在这里看到。",
                            "Put build results, screenshots or exports into the artifacts folder above to see them here.",
                        )
                    } else {
                        crate::ui::i18n::tr(
                            "远端出稿后写在工作区的 .aiapp/artifacts/ 里，点「刷新」就会列在这里。",
                            "Drafts written on the remote host land in the workspace's .aiapp/artifacts/ — hit Refresh to list them here.",
                        )
                    },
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
                        crate::ui::i18n::tr("刷新", "Refresh"),
                    )
                    .h(px(28.))
                    .px(px(10.))
                    .child(ui::icon(IconName::RotateCw, 12., theme::INK_3))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.refresh_project_detail(cx);
                        cx.notify();
                    })),
                )
                .when(local, |s| {
                    s.child(
                        ui::btn_outline(
                            "project-artifacts-open",
                            crate::ui::i18n::tr("打开目录", "Open folder"),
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

// -------------------------------------------------------------------------
// Requirements & to-dos tab (项目需求与待办)
// -------------------------------------------------------------------------

/// 每个分区最多画多少行（超出的在底部说明，比 st 上限由 chat::MAX_PROJECT_* 控制）。
const ITEM_ROWS_SHOWN: usize = 50;

/// 「需求与待办」：上半是需求卡片（点状态标签切换状态、右边删除），下半是待办行
/// （勾选框完成、关联需求、删除），底部一行行内添加待办（回车保存）。AI 与用户都能
/// 建：AI 在对话里记的条目也落在这里（见 `agent/items.rs`）。
fn items_tab(
    app: &mut App,
    project: &chat::Project,
    _window: &mut Window,
    cx: &mut Context<App>,
) -> AnyElement {
    let path = project.path.clone();
    let filter = app.item_filter;
    let requirements = project.requirements.clone();
    let todos = project.todos.clone();
    let requirement_count = requirements.len();
    let todo_count = todos.len();
    let now = chat::now_ms();

    // ---- 顶部：筛选 + 新建需求 -------------------------------------------
    let mut seg = ui::h_flex()
        .h(px(28.))
        .p(px(2.))
        .gap(px(2.))
        .items_center()
        .rounded(px(8.))
        .border_1()
        .border_color(c(theme::LINE))
        .bg(c(theme::SURFACE_SOFT));
    for (option, label) in [
        (
            ItemFilter::All,
            crate::trf!(
                "全部 · {n}",
                "All · {n}",
                n = requirement_count + todo_count
            ),
        ),
        (
            ItemFilter::Requirements,
            crate::trf!("需求 · {n}", "Requirements · {n}", n = requirement_count),
        ),
        (
            ItemFilter::Todos,
            crate::trf!("待办 · {n}", "To-dos · {n}", n = todo_count),
        ),
    ] {
        let selected = filter == option;
        seg = seg.child(
            div()
                .id(("project-item-filter", option as usize))
                .h(px(22.))
                .px(px(9.))
                .flex()
                .items_center()
                .rounded(px(6.))
                .cursor_pointer()
                .when(selected, |d| d.bg(c(theme::SURFACE)))
                .child(ui::t(
                    label,
                    11.,
                    if selected { theme::INK } else { theme::INK_3 },
                ))
                .on_click(cx.listener(move |this, _, _, cx| this.set_item_filter(option, cx))),
        );
    }
    let path_for_new = path.clone();
    let toolbar = ui::h_flex()
        .w_full()
        .gap(px(6.))
        .items_center()
        .child(seg)
        .child(div().flex_1())
        .child(
            ui::btn_soft(
                "project-item-new-requirement",
                crate::ui::i18n::tr("新建需求", "New requirement"),
            )
            .h(px(28.))
            .px(px(10.))
            .child(ui::icon(IconName::Plus, 12., theme::BRAND_600))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_item_modal(&path_for_new, window, cx);
            })),
        );

    // ---- 需求卡片 ---------------------------------------------------------
    let show_requirements = matches!(filter, ItemFilter::All | ItemFilter::Requirements);
    let mut requirements_section: Option<AnyElement> = None;
    if show_requirements {
        let mut col = v_flex().w_full().gap(px(8.));
        col = col.child(
            ui::h_flex()
                .gap(px(7.))
                .items_center()
                .child(ui::icon(IconName::ClipboardList, 13., theme::INK_2))
                .child(ui::tb(
                    crate::ui::i18n::tr("需求", "Requirements"),
                    12.5,
                    theme::INK,
                    ui::ui_semibold(),
                ))
                .child(ui::pill(
                    format!("{requirement_count}"),
                    theme::SURFACE_SOFT,
                    theme::INK_3,
                )),
        );
        if requirements.is_empty() {
            col = col.child(empty_hint(crate::ui::i18n::tr(
                "还没有需求：点右上角「新建需求」加一条，或者在对话里让 AI 记。",
                "No requirements yet: click New requirement above, or ask the AI to note one in a chat.",
            )));
        } else {
            for (index, requirement) in requirements.iter().take(ITEM_ROWS_SHOWN).enumerate() {
                let id = requirement.id.clone();
                let path_for_status = path.clone();
                let id_for_status = id.clone();
                let path_for_remove = path.clone();
                let id_for_remove = id.clone();
                // 状态标签的配色：待确认=琥珀、进行中=品牌蓝、已实现=绿。
                let (status_bg, status_fg) = match requirement.status {
                    chat::RequirementStatus::Open => (theme::AMBER_50, theme::AMBER_INK),
                    chat::RequirementStatus::InProgress => (theme::BRAND_50, theme::BRAND_600),
                    chat::RequirementStatus::Done => (theme::GREEN_50, theme::GREEN_INK),
                };
                let creator = chat::Project::item_creator_label(&requirement.created_by);
                let title_color = if requirement.status == chat::RequirementStatus::Done {
                    theme::INK_3
                } else {
                    theme::INK
                };
                let mut meta = ui::h_flex()
                    .w_full()
                    .gap(px(7.))
                    .items_center()
                    .flex_wrap()
                    .child(ui::pill(
                        creator.unwrap_or_else(|| {
                            crate::ui::i18n::tr("我", "Me").to_string()
                        }),
                        theme::SURFACE_SOFT,
                        theme::INK_3,
                    ))
                    .child(ui::t(
                        crate::trf!(
                            "优先级 {label}",
                            "Priority {label}",
                            label = requirement.priority.label()
                        ),
                        10.5,
                        theme::INK_4,
                    ))
                    .child(ui::t(
                        chat::format_relative(requirement.created_at, now),
                        10.5,
                        theme::INK_4,
                    ));
                meta = meta.child(div().flex_1());
                meta = meta.child(
                    div()
                        .id(("project-requirement-remove", index))
                        .size(px(24.))
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(c(theme::RED_50)))
                        .child(ui::icon(IconName::Trash, 11., theme::INK_4))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.remove_project_requirement(&path_for_remove, &id_for_remove, cx);
                        })),
                );
                let mut card = v_flex()
                    .id(("project-requirement", index))
                    .w_full()
                    .p(px(10.))
                    .gap(px(5.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(c(theme::LINE))
                    .bg(c(theme::SURFACE))
                    .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
                    .child(
                        ui::h_flex()
                            .w_full()
                            .gap(px(7.))
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(ui::tb(
                                        requirement.title.clone(),
                                        12.5,
                                        title_color,
                                        ui::ui_semibold(),
                                    )),
                            )
                            // 点一下状态标签切到下一个状态（待确认 → 进行中 → 已实现）。
                            .child(
                                div()
                                    .id(("project-requirement-status", index))
                                    .h(px(20.))
                                    .px(px(7.))
                                    .rounded(px(999.))
                                    .bg(c(status_bg))
                                    .flex()
                                    .items_center()
                                    .flex_shrink_0()
                                    .cursor_pointer()
                                    .child(ui::t(
                                        requirement.status.label(),
                                        10.,
                                        status_fg,
                                    ))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.cycle_requirement_status(
                                            &path_for_status,
                                            &id_for_status,
                                            cx,
                                        );
                                    })),
                            ),
                    );
                if !requirement.detail.trim().is_empty() {
                    card = card.child(ui::t(requirement.detail.clone(), 11., theme::INK_3));
                }
                card = card.child(meta);
                col = col.child(card);
            }
            if requirements.len() > ITEM_ROWS_SHOWN {
                col = col.child(ui::t(
                    crate::trf!(
                        "还有 {n} 条需求没显示（新加的排在后面）",
                        "{n} more requirements not shown (newer ones come later)",
                        n = requirements.len() - ITEM_ROWS_SHOWN
                    ),
                    10.5,
                    theme::INK_4,
                ));
            }
        }
        requirements_section = Some(col.into_any_element());
    }

    // ---- 待办行 -----------------------------------------------------------
    let show_todos = matches!(filter, ItemFilter::All | ItemFilter::Todos);
    let mut todos_section: Option<AnyElement> = None;
    if show_todos {
        let mut col = v_flex().w_full().gap(px(6.));
        col = col.child(
            ui::h_flex()
                .gap(px(7.))
                .items_center()
                .child(ui::icon(IconName::ListTodo, 13., theme::INK_2))
                .child(ui::tb(
                    crate::ui::i18n::tr("待办", "To-dos"),
                    12.5,
                    theme::INK,
                    ui::ui_semibold(),
                ))
                .child(ui::pill(
                    format!("{todo_count}"),
                    theme::SURFACE_SOFT,
                    theme::INK_3,
                )),
        );
        if todos.is_empty() {
            col = col.child(empty_hint(crate::ui::i18n::tr(
                "还没有待办：在下面一行里写一条，回车就存下。",
                "No to-dos yet: type one in the row below and press Enter.",
            )));
        } else {
            for (index, todo) in todos.iter().take(ITEM_ROWS_SHOWN).enumerate() {
                let id = todo.id.clone();
                let path_for_toggle = path.clone();
                let id_for_toggle = id.clone();
                let path_for_remove = path.clone();
                let id_for_remove = id.clone();
                let linked = todo
                    .requirement_id
                    .as_deref()
                    .and_then(|req_id| requirements.iter().find(|req| req.id == req_id));
                let creator = chat::Project::item_creator_label(&todo.created_by);
                let mut row = ui::h_flex()
                    .id(("project-todo", index))
                    .w_full()
                    .px(px(10.))
                    .py(px(7.))
                    .gap(px(8.))
                    .items_center()
                    .rounded(px(9.))
                    .border_1()
                    .border_color(c(theme::LINE_SOFT))
                    .bg(c(theme::SURFACE))
                    .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
                    // 勾选框：点一下完成 / 取消完成。
                    .child(
                        div()
                            .id(("project-todo-check", index))
                            .size(px(15.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(c(if todo.done {
                                theme::BRAND_600
                            } else {
                                theme::LINE
                            }))
                            .when(todo.done, |d| d.bg(c(theme::BRAND_600)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .cursor_pointer()
                            .when(todo.done, |d| {
                                d.child(ui::icon(IconName::Check, 10., theme::SURFACE))
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.toggle_project_todo(&path_for_toggle, &id_for_toggle, cx);
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(ui::t(
                                todo.text.clone(),
                                12.,
                                if todo.done {
                                    theme::INK_4
                                } else {
                                    theme::INK
                                },
                            )),
                    );
                if let Some(req) = linked {
                    row = row.child(ui::pill(
                        crate::trf!("需求：{title}", "Req: {title}", title = clip_text(&req.title, 18)),
                        theme::SURFACE_SOFT,
                        theme::INK_3,
                    ));
                }
                row = row.child(ui::pill(
                    creator.unwrap_or_else(|| crate::ui::i18n::tr("我", "Me").to_string()),
                    theme::SURFACE_SOFT,
                    theme::INK_3,
                ));
                row = row.child(ui::t(
                    chat::format_relative(todo.created_at, now),
                    10.5,
                    theme::INK_4,
                ));
                row = row.child(
                    div()
                        .id(("project-todo-remove", index))
                        .size(px(24.))
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(c(theme::RED_50)))
                        .child(ui::icon(IconName::Trash, 11., theme::INK_4))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.remove_project_todo(&path_for_remove, &id_for_remove, cx);
                        })),
                );
                col = col.child(row);
            }
            if todos.len() > ITEM_ROWS_SHOWN {
                col = col.child(ui::t(
                    crate::trf!(
                        "还有 {n} 条待办没显示",
                        "{n} more to-dos not shown",
                        n = todos.len() - ITEM_ROWS_SHOWN
                    ),
                    10.5,
                    theme::INK_4,
                ));
            }
        }
        // 行内添加待办：输入框 + 加号按钮（回车也会提交，见 `app/shell.rs` 的订阅）。
        let path_for_add = path.clone();
        col = col.child(
            ui::h_flex()
                .w_full()
                .gap(px(7.))
                .items_center()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(ui::field(
                            &app.item_todo_input,
                            "project-item-todo-input",
                            32.,
                            theme::SURFACE,
                            theme::LINE,
                            theme::INK,
                        )),
                )
                .child(
                    ui::btn_soft(
                        "project-item-todo-add",
                        crate::ui::i18n::tr("添加", "Add"),
                    )
                    .h(px(28.))
                    .px(px(10.))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.submit_item_todo(&path_for_add, window, cx);
                    })),
                ),
        );
        todos_section = Some(col.into_any_element());
    }

    // ---- 空态：两条都没有时给一张说明卡 -----------------------------------
    let total = requirement_count + todo_count;
    let mut body = v_flex()
        .w_full()
        .max_w(px(BODY_MAX_W))
        .gap(px(14.))
        .child(toolbar);
    if total == 0 {
        body = body.child(
            div()
                .w_full()
                .py(px(26.))
                .px(px(16.))
                .rounded(px(12.))
                .border_1()
                .border_color(c(theme::LINE_SOFT))
                .bg(c(theme::SURFACE_SOFT))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.))
                .child(ui::icon(IconName::ListTodo, 24., theme::INK_4))
                .child(ui::t(
                    crate::ui::i18n::tr(
                        "这个项目还没有需求与待办",
                        "No requirements or to-dos for this project yet",
                    ),
                    12.5,
                    theme::INK_2,
                ))
                .child(ui::t(
                    crate::ui::i18n::tr(
                        "在上面点「新建需求」加一条，或者在对话里让 AI 记；对话时可以在输入框上方的「需求与待办」里勾选，随消息一起带给模型。",
                        "Click New requirement above, or ask the AI to note one in a chat; during a chat you can tick items in Requirements & to-dos above the composer so they travel with the message.",
                    ),
                    11.,
                    theme::INK_4,
                )),
        );
    }
    if let Some(section) = requirements_section {
        body = body.child(section);
    }
    if let Some(section) = todos_section {
        body = body.child(section);
    }
    body.into_any_element()
}

/// 「新建需求」弹窗（`App::item_modal` 非空时由 root 叠加渲染）。
pub fn render_item_modal(
    app: &mut App,
    _window: &mut Window,
    cx: &mut Context<App>,
) -> AnyElement {
    let Some(draft) = app.item_modal.clone() else {
        return div().into_any_element();
    };
    let mut priority_chips = h_flex().w_full().gap(px(6.)).items_center();
    for priority in chat::ItemPriority::ALL {
        let selected = draft.priority == priority;
        priority_chips = priority_chips.child(
            div()
                .id(("item-modal-priority", priority as usize))
                .h(px(26.))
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
                .cursor_pointer()
                .child(ui::t(
                    priority.label(),
                    11.,
                    if selected {
                        theme::BRAND_600
                    } else {
                        theme::INK_2
                    },
                ))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_item_modal_priority(priority, cx);
                })),
        );
    }

    let dialog = v_flex()
        .w(px(460.))
        .p(px(20.))
        .rounded(px(14.))
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .shadow_lg()
        .gap(px(11.))
        .child(
            ui::h_flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .size(px(30.))
                        .rounded(px(8.))
                        .bg(c(theme::BRAND_50))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(ui::icon(IconName::ClipboardList, 15., theme::BRAND_600)),
                )
                .child(ui::tb(
                    crate::ui::i18n::tr("新建需求", "New requirement"),
                    14.,
                    theme::INK,
                    ui::ui_semibold(),
                ))
                .child(div().flex_1())
                .child(
                    div()
                        .id("item-modal-close")
                        .size(px(24.))
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(c(theme::LINE_SOFT)))
                        .child(ui::icon(IconName::X, 13., theme::INK_3))
                        .on_click(cx.listener(|this, _, _, cx| this.close_item_modal(cx))),
                ),
        )
        .child(
            v_flex()
                .w_full()
                .gap(px(4.))
                .child(ui::eyebrow(
                    crate::ui::i18n::tr("标题", "Title"),
                    theme::INK_4,
                ))
                .child(ui::field(
                    &app.item_title_input,
                    "item-modal-title",
                    32.,
                    theme::SURFACE,
                    theme::LINE,
                    theme::INK,
                )),
        )
        .child(
            v_flex()
                .w_full()
                .gap(px(4.))
                .child(ui::eyebrow(
                    crate::ui::i18n::tr("描述", "Description"),
                    theme::INK_4,
                ))
                .child(ui::field(
                    &app.item_detail_input,
                    "item-modal-detail",
                    32.,
                    theme::SURFACE,
                    theme::LINE,
                    theme::INK,
                )),
        )
        .child(
            v_flex()
                .w_full()
                .gap(px(4.))
                .child(ui::eyebrow(
                    crate::ui::i18n::tr("优先级", "Priority"),
                    theme::INK_4,
                ))
                .child(priority_chips),
        )
        .child(
            h_flex()
                .w_full()
                .gap(px(8.))
                .justify_end()
                .items_center()
                .child(
                    ui::btn_outline("item-modal-cancel", crate::ui::i18n::tr("取消", "Cancel"))
                        .h(px(32.))
                        .px(px(14.))
                        .on_click(cx.listener(|this, _, _, cx| this.close_item_modal(cx))),
                )
                .child(
                    ui::btn_primary("item-modal-submit", crate::ui::i18n::tr("保存", "Save"))
                        .h(px(32.))
                        .px(px(14.))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.submit_item_modal(window, cx);
                        })),
                ),
        );

    div()
        .id("item-modal-overlay")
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
