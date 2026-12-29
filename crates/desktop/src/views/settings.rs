//! V5: developer settings. A 232px navigation splits into 通用 / 开发 / 关于;
//! the default entry shows the overview grid (chat list, task alerts, Git,
//! remote Linux, editor & terminal), and each navigation item opens its own card.

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{InputState, Textarea};
use gpui_kit::component::{h_flex, v_flex, Sizable};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::{App, DevTab};
use crate::views::connectors::connectors_card;
use crate::chat;
use crate::core::prefs::{self, Language, ModelConfig, NodePackageManager, ReasoningEffort, ThemeMode};
use crate::ui::theme;
use crate::ui::{self, c};

const NAV_W: f32 = 232.;

pub fn render(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let selected = app.settings_selected;

    let nav = settings_nav(app, cx);

    let body: AnyElement = match selected {
        0 => h_flex()
            .w_full()
            .items_start()
            .gap(px(16.))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(16.))
                    .child(chat_list_card(app, cx))
                    .child(task_alert_card(app, cx))
                    .child(git_card_view(app, cx)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(16.))
                    .child(remote_card_view(app, cx))
                    .child(editor_card_view(app, cx)),
            )
            .into_any_element(),
        1 => model_api_section(app, cx),
        2 => single_column(simple_card(
            crate::ui::i18n::tr("数据与备份", "Data & backup"),
            Some(crate::ui::i18n::tr("应用、对话与配置都保存在本机。", "Apps, chats and settings are all stored locally.")),
            vec![
                (
                    crate::ui::i18n::tr("数据目录", "Data directory"),
                    prefs::config_dir().display().to_string(),
                    true,
                ),
                (crate::ui::i18n::tr("应用与对话", "Apps & chats"), crate::ui::i18n::tr("本地数据 · 未上传", "Local data · not uploaded").to_string(), false),
                (crate::ui::i18n::tr("备份策略", "Backup policy"), crate::ui::i18n::tr("手动导出", "Manual export").to_string(), false),
            ],
        )),
        3 => single_column(git_card_view(app, cx)),
        4 => single_column(remote_card_view(app, cx)),
        5 => single_column(editor_card_view(app, cx)),
        6 => crate::views::update::page(app, window, cx),
        7 => single_column(appearance_card(app, window, cx)),
        8 => single_column(global_memory_card(app, window, cx)),
        crate::app::SETTINGS_CONNECTORS => single_column(connectors_card(app, cx)),
        crate::app::SETTINGS_AGENTS => crate::views::agents::agents_page(app, cx),
        crate::app::SETTINGS_DEBUG => single_column(debug_card(app, cx)),
        crate::app::SETTINGS_TEAM => single_column(crate::views::team::team_card(app, cx)),
        _ => div().into_any_element(),
    };

    h_flex()
        .size_full()
        .items_stretch()
        .child(nav)
        .child(
            div()
                .id("settings-scroll")
                .flex_1()
                .min_w_0()
                .h_full()
                .bg(c(theme::CANVAS))
                .overflow_y_scroll()
                .child(
                    div()
                        .w_full()
                        .p(px(18.))
                        .pr(px(20.))
                        .child(body),
                ),
        )
        .into_any_element()
}

fn single_column(card: AnyElement) -> AnyElement {
    v_flex()
        .w_full()
        .max_w(px(820.))
        .child(card)
        .into_any_element()
}

// -------------------------------------------------------------------------
// Navigation
// -------------------------------------------------------------------------

fn settings_nav(app: &App, cx: &mut Context<App>) -> AnyElement {
    let selected = app.settings_selected;
    let host_count = app.prefs.hosts.len();

    let nav_item = |id: &'static str,
                    icon: IconName,
                    label: &'static str,
                    target: usize,
                    badge: Option<usize>,
                    cx: &mut Context<App>| {
        let active = selected == target;
        h_flex()
            .id(id)
            .h(px(34.))
            .px(px(10.))
            .rounded(px(9.))
            .gap(px(9.))
            .items_center()
            .flex_shrink_0()
            .cursor_pointer()
            .text_size(px(12.))
            .text_color(c(if active {
                theme::BRAND_600
            } else {
                theme::INK_2
            }))
            .when(active, |s| {
                s.bg(c(theme::BRAND_50))
                    .font_weight(ui::ui_semibold())
            })
            .when(!active, |s| {
                s.font_weight(ui::ui_medium())
                    .hover(|h| h.bg(c(theme::SURFACE_SOFT)))
            })
            .child(ui::icon(
                icon,
                15.,
                if active { theme::BRAND } else { theme::INK_3 },
            ))
            .child(label)
            .when_some(badge, |s, count| {
                s.child(div().flex_1()).child(
                    div()
                        .px(px(5.))
                        .py(px(1.))
                        .rounded(px(5.))
                        .bg(c(theme::AMBER_50))
                        .text_size(px(9.))
                        .font_weight(ui::ui_bold())
                        .line_height(relative(1.2))
                        .text_color(c(theme::AMBER_INK))
                        .child(count.to_string()),
                )
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.settings_selected = target;
                cx.notify();
            }))
    };

    let group = |label: &'static str| {
        div()
            .px(px(10.))
            .pt(px(12.))
            .pb(px(5.))
            .text_size(px(10.))
            .font_weight(ui::ui_bold())
            .line_height(relative(1.3))
            .text_color(c(theme::INK_4))
            .child(label)
    };

    v_flex()
        .w(px(NAV_W))
        .h_full()
        .flex_shrink_0()
        .bg(c(theme::SURFACE))
        .border_r_1()
        .border_color(c(theme::LINE))
        .px(px(10.))
        .pt(px(4.))
        .gap(px(2.))
        .child(
            div()
                .px(px(10.))
                .pt(px(2.))
                .pb(px(5.))
                .text_size(px(10.))
                .font_weight(ui::ui_bold())
                .line_height(relative(1.3))
                .text_color(c(theme::INK_4))
                .child(crate::ui::i18n::tr("通用", "General")),
        )
        .child(nav_item(
            "settings-nav-overview",
            IconName::LayoutGrid,
            crate::ui::i18n::tr("概览", "Overview"),
            0,
            None,
            cx,
        ))
        .child(nav_item(
            "settings-nav-team",
            IconName::ShieldCheck,
            crate::ui::i18n::tr("团队版", "Team edition"),
            crate::app::SETTINGS_TEAM,
            None,
            cx,
        ))
        .child(nav_item(
            "settings-nav-api",
            IconName::Sparkles,
            crate::ui::i18n::tr("大模型 API", "Model API"),
            1,
            None,
            cx,
        ))
        .child(nav_item(
            "settings-nav-agents",
            IconName::Bot,
            crate::ui::i18n::tr("智能体", "Agents"),
            crate::app::SETTINGS_AGENTS,
            None,
            cx,
        ))
        .child(nav_item(
            "settings-nav-appearance",
            IconName::Palette,
            crate::ui::i18n::tr("外观与语言", "Appearance & language"),
            7,
            None,
            cx,
        ))
        .child(nav_item(
            "settings-nav-backup",
            IconName::HardDrive,
            crate::ui::i18n::tr("数据与备份", "Data & backup"),
            2,
            None,
            cx,
        ))
        .child(nav_item(
            "settings-nav-memory",
            IconName::Brain,
            crate::ui::i18n::tr("全局记忆", "Global memory"),
            8,
            None,
            cx,
        ))
        .child(nav_item(
            "settings-nav-connectors",
            IconName::Plug,
            crate::ui::i18n::tr("连接器", "Connectors"),
            crate::app::SETTINGS_CONNECTORS,
            None,
            cx,
        ))
        .child(group(crate::ui::i18n::tr("开发", "Development")))
        .child(nav_item(
            "settings-nav-git",
            IconName::GitBranch,
            crate::ui::i18n::tr("Git 与版本控制", "Git & version control"),
            3,
            None,
            cx,
        ))
        .child(nav_item(
            "settings-nav-remote",
            IconName::Server,
            crate::ui::i18n::tr("远程 Linux", "Remote Linux"),
            4,
            if host_count > 0 {
                Some(host_count)
            } else {
                None
            },
            cx,
        ))
        .child(nav_item(
            "settings-nav-editor",
            IconName::Terminal,
            crate::ui::i18n::tr("终端与代码编辑", "Terminal & code editor"),
            5,
            None,
            cx,
        ))
        .child(nav_item(
            "settings-nav-debug",
            IconName::Bug,
            crate::ui::i18n::tr("调试", "Debug"),
            crate::app::SETTINGS_DEBUG,
            None,
            cx,
        ))
        .child(group(crate::ui::i18n::tr("关于", "About")))
        .child(nav_item(
            "settings-nav-about",
            IconName::Info,
            crate::ui::i18n::tr("版本与更新", "Version & updates"),
            6,
            None,
            cx,
        ))
        .into_any_element()
}

// -------------------------------------------------------------------------
// Shared card pieces
// -------------------------------------------------------------------------

fn card_header(title: &'static str, hint: Option<String>) -> AnyElement {
    h_flex()
        .w_full()
        .items_center()
        .gap(px(7.))
        .child(ui::tb(title, 13., theme::INK, ui::ui_bold()))
        .child(div().flex_1())
        .children(hint.map(|h| ui::t(h, 10.5, theme::INK_4)))
        .into_any_element()
}

fn key_row(label: &'static str, value: AnyElement) -> AnyElement {
    h_flex()
        .w_full()
        .min_h(px(30.))
        .items_center()
        .justify_between()
        .gap(px(10.))
        .border_b_1()
        .border_color(c(theme::LINE_SOFT))
        .pb(px(5.))
        .pt(px(4.))
        .child(
            div()
                .flex_shrink_0()
                .child(ui::t(label, 11.5, theme::INK_3)),
        )
        .child(value)
        .into_any_element()
}

fn value_mono(text: impl Into<SharedString>, size: f32) -> AnyElement {
    h_flex()
        .min_w_0()
        .overflow_hidden()
        .child(ui::mono(text, size, theme::INK))
        .into_any_element()
}

fn value_text(text: impl Into<SharedString>) -> AnyElement {
    div()
        .min_w_0()
        .overflow_hidden()
        .text_size(px(11.))
        .line_height(relative(1.35))
        .font_weight(ui::ui_medium())
        .text_color(c(theme::INK))
        .child(text.into())
        .into_any_element()
}

fn check_box(checked: bool) -> Div {
    div()
        .size(px(15.))
        .rounded(px(4.))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .mt(px(1.))
        .border(px(1.))
        .border_color(c(if checked {
            theme::BRAND
        } else {
            theme::LINE
        }))
        .bg(c(if checked {
            theme::BRAND
        } else {
            theme::SURFACE
        }))
        .when(checked, |s| s.child(ui::icon(IconName::Check, 10., theme::SURFACE)))
}

fn toggle_pill(
    id: &'static str,
    label: String,
    on: bool,
    cx: &mut Context<App>,
    kind: u8,
) -> Stateful<Div> {
    h_flex()
        .id(id)
        .h(px(22.))
        .px(px(8.))
        .rounded(px(999.))
        .gap(px(4.))
        .items_center()
        .flex_shrink_0()
        .cursor_pointer()
        .bg(c(if on { theme::GREEN_50 } else { theme::SURFACE_SOFT }))
        .when(on, |s| s.child(ui::dot(theme::GREEN)))
        .child(
            div()
                .text_size(px(11.))
                .line_height(relative(1.))
                .font_weight(ui::ui_medium())
                .text_color(c(if on {
                    theme::GREEN_INK
                } else {
                    theme::INK_3
                }))
                .child(label),
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            if kind == 0 {
                this.toggle_auto_save(cx);
            } else {
                this.toggle_show_indent(cx);
            }
        }))
}

/// 「已开启 / 已关闭」胶囊开关：外观和 [`toggle_pill`] 一样，切哪个设置由调用方给
/// （带上 `window`，需要刷新的开关用得到）。
fn on_off_pill(
    id: &'static str,
    on: bool,
    toggle: impl Fn(&mut App, &mut Window, &mut Context<App>) + 'static,
    cx: &mut Context<App>,
) -> Stateful<Div> {
    h_flex()
        .id(id)
        .h(px(22.))
        .px(px(8.))
        .rounded(px(999.))
        .gap(px(4.))
        .items_center()
        .flex_shrink_0()
        .cursor_pointer()
        .bg(c(if on { theme::GREEN_50 } else { theme::SURFACE_SOFT }))
        .when(on, |s| s.child(ui::dot(theme::GREEN)))
        .child(
            div()
                .text_size(px(11.))
                .line_height(relative(1.))
                .font_weight(ui::ui_medium())
                .text_color(c(if on {
                    theme::GREEN_INK
                } else {
                    theme::INK_3
                }))
                .child(if on {
                    crate::ui::i18n::tr("已开启", "On")
                } else {
                    crate::ui::i18n::tr("已关闭", "Off")
                }),
        )
        .on_click(cx.listener(move |this, _, window, cx| toggle(this, window, cx)))
}

// -------------------------------------------------------------------------
// Git & version control
// -------------------------------------------------------------------------

fn git_card_view(app: &App, cx: &mut Context<App>) -> AnyElement {
    let remote = app
        .git
        .remote
        .clone()
        .unwrap_or_else(|| crate::ui::i18n::tr("未配置远程仓库", "Remote not configured").to_string());
    let check_secrets = app.prefs.check_secrets;
    let pull_rebase = app.prefs.pull_rebase;
    let auto_stage_ai = app.prefs.auto_stage_ai;

    let field_row = |label: &'static str,
                     state: &Entity<InputState>,
                     id: &'static str,
                     width: f32|
     -> AnyElement {
        key_row(
            label,
            div()
                .w(px(width))
                .child(ui::field(
                    state,
                    id,
                    28.,
                    theme::SURFACE_SOFT,
                    theme::LINE,
                    theme::INK,
                ))
                .into_any_element(),
        )
    };

    ui::card()
        .p(px(15.))
        .child(
            v_flex()
                .w_full()
                .gap(px(2.))
                .child(card_header(crate::ui::i18n::tr("Git 与版本控制", "Git & version control"), Some(crate::ui::i18n::tr("自动保存", "Auto save").to_string())))
                .child(field_row(
                    crate::ui::i18n::tr("提交作者", "Commit author"),
                    &app.settings_author_name,
                    "settings-author-name",
                    170.,
                ))
                .child(field_row(
                    crate::ui::i18n::tr("邮箱", "Email"),
                    &app.settings_author_email,
                    "settings-author-email",
                    170.,
                ))
                .child(field_row(
                    crate::ui::i18n::tr("默认分支", "Default branch"),
                    &app.settings_branch,
                    "settings-branch",
                    120.,
                ))
                .child(key_row(
                    crate::ui::i18n::tr("远程仓库", "Remote repository"),
                    value_mono(remote, 11.),
                ))
                .child(
                    v_flex()
                        .w_full()
                        .gap(px(8.))
                        .pt(px(9.))
                        .child(
                            h_flex()
                                .id("settings-check-secrets")
                                .w_full()
                                .items_start()
                                .gap(px(8.))
                                .rounded(px(6.))
                                .cursor_pointer()
                                .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
                                .child(check_box(check_secrets))
                                .child(
                                    div()
                                        .flex_1()
                                        .text_size(px(11.))
                                        .line_height(relative(1.5))
                                        .text_color(c(theme::INK_2))
                                        .child(crate::ui::i18n::tr("提交前检查密码 / 密钥 / 本地路径泄漏", "Check for password / key / local path leaks before commit")),
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_check_secrets(cx);
                                })),
                        )
                        .child(
                            h_flex()
                                .id("settings-check-rebase")
                                .w_full()
                                .items_start()
                                .gap(px(8.))
                                .rounded(px(6.))
                                .cursor_pointer()
                                .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
                                .child(check_box(pull_rebase))
                                .child(
                                    div()
                                        .flex_1()
                                        .text_size(px(11.))
                                        .line_height(relative(1.5))
                                        .text_color(c(theme::INK_2))
                                        .child(crate::ui::i18n::tr("推送前自动拉取并变基到最新", "Pull and rebase onto latest before pushing")),
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_pull_rebase(cx);
                                })),
                        )
                        .child(
                            h_flex()
                                .id("settings-auto-stage-ai")
                                .w_full()
                                .items_start()
                                .gap(px(8.))
                                .rounded(px(6.))
                                .cursor_pointer()
                                .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
                                .child(check_box(auto_stage_ai))
                                .child(
                                    div()
                                        .flex_1()
                                        .text_size(px(11.))
                                        .line_height(relative(1.5))
                                        .text_color(c(theme::INK_2))
                                        .child(crate::ui::i18n::tr("AI 或编辑器改完文件后自动暂存（本地与远程），可直接提交", "Stage files changed by AI or the editor automatically (local and remote) so they can be committed right away")),
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_auto_stage_ai(cx);
                                })),
                        ),
                ),
        )
        .into_any_element()
}

// -------------------------------------------------------------------------
// Remote Linux
// -------------------------------------------------------------------------

fn remote_card_view(app: &App, cx: &mut Context<App>) -> AnyElement {
    let hosts = app.prefs.hosts.clone();
    let hint = Some(crate::trf!("{} 台主机", "{} hosts", hosts.len()));

    let mut rows = v_flex().w_full().gap(px(0.));
    if hosts.is_empty() {
        rows = rows.child(key_row(
            crate::ui::i18n::tr("主机", "Hosts"),
            value_text(crate::ui::i18n::tr("尚未添加主机", "No hosts added yet")),
        ));
    }
    for (index, host) in hosts.iter().enumerate() {
        let name_for_click = host.name.clone();
        let available = host
            .last_system
            .as_ref()
            .is_some_and(|s| !s.is_empty());
        let status = if available {
            ui::h_flex()
                .gap(px(4.))
                .items_center()
                .child(ui::dot(theme::GREEN))
                .child(
                    div()
                        .text_size(px(11.))
                        .font_weight(ui::ui_medium())
                        .line_height(relative(1.))
                        .text_color(c(theme::GREEN_INK))
                        .child(crate::ui::i18n::tr("可用", "Available")),
                )
                .into_any_element()
        } else {
            ui::pill(crate::ui::i18n::tr("空闲", "Idle"), theme::SURFACE_SOFT, theme::INK_3).into_any_element()
        };
        rows = rows.child(
            h_flex()
                .id(("settings-host", index))
                .w_full()
                .min_h(px(30.))
                .items_center()
                .justify_between()
                .gap(px(10.))
                .border_b_1()
                .border_color(c(theme::LINE_SOFT))
                .pb(px(5.))
                .pt(px(4.))
                .rounded(px(6.))
                .cursor_pointer()
                .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
                .child(
                    div()
                        .flex_shrink_0()
                        .max_w(px(118.))
                        .overflow_hidden()
                        .child(ui::tb(
                            host.name.clone(),
                            11.5,
                            theme::INK,
                            ui::ui_semibold(),
                        )),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_size(px(11.))
                        .line_height(relative(1.35))
                        .font_weight(ui::ui_medium())
                        .text_color(c(theme::INK_2))
                        .child(host.summary()),
                )
                .child(status)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.dev_tab = DevTab::Remote;
                    this.remote_select_host(Some(name_for_click.clone()), window, cx);
                })),
        );
    }

    rows = rows
        .child(key_row(
            crate::ui::i18n::tr("SSH 密钥", "SSH key"),
            h_flex()
                .gap(px(8.))
                .items_center()
                .child(ui::mono("~/.ssh/id_ed25519", 11., theme::INK))
                .child(ui::pill("ssh-agent", theme::BRAND_50, theme::BRAND_600))
                .into_any_element(),
        ));

    let first_host = hosts.first().map(|h| h.name.clone());

    ui::card()
        .p(px(15.))
        .child(
            v_flex()
                .w_full()
                .gap(px(2.))
                .child(card_header(crate::ui::i18n::tr("远程 Linux", "Remote Linux"), hint))
                .child(rows)
                .child(
                    h_flex()
                        .w_full()
                        .gap(px(8.))
                        .items_center()
                        .mt(px(10.))
                        .pt(px(10.))
                        .border_t_1()
                        .border_color(c(theme::LINE_SOFT))
                        .child(
                            ui::btn_outline("settings-manage-hosts", crate::ui::i18n::tr("管理主机", "Manage hosts"))
                                .child(ui::icon(IconName::Server, 13., theme::INK_2))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.dev_tab = DevTab::Remote;
                                    this.remote_select_host(first_host.clone(), window, cx);
                                })),
                        )
                        .child(
                            ui::btn_ghost("settings-add-host", crate::ui::i18n::tr("添加主机", "Add host"))
                                .child(ui::icon(IconName::Plus, 13., theme::INK_3))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.dev_tab = DevTab::Remote;
                                    this.remote_select_host(None, window, cx);
                                })),
                        ),
                ),
        )
        .into_any_element()
}

// -------------------------------------------------------------------------
// Terminal & editor preferences
// -------------------------------------------------------------------------

/// 设置页里三个步进器共用的回调分发：`kind` 0 = 代码字体、1 = 终端行高、
/// 2 = 对话字号（见 [`stepper`]）。
fn step_pref(app: &mut App, kind: u8, delta: f32, cx: &mut Context<App>) {
    match kind {
        0 => app.step_font_size(delta, cx),
        1 => app.step_line_height(delta, cx),
        _ => app.step_chat_font_size(delta, cx),
    }
}

/// 步进器的一个 −/+ 按钮：点击时回调 `on_click(app, window, cx)`。
fn stepper_button(
    id: &'static str,
    label: &'static str,
    on_click: impl Fn(&mut App, &mut Window, &mut Context<App>) + 'static,
    cx: &mut Context<App>,
) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(22.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .bg(c(theme::SURFACE_SOFT))
        .hover(|s| s.bg(c(theme::LINE_SOFT)))
        .text_size(px(12.))
        .line_height(relative(1.))
        .text_color(c(theme::INK_3))
        .child(label)
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
}

/// −/数值/+ 步进器的外观（按钮由 [`stepper_button`] 构造）。
fn stepper_shell(minus: Stateful<Div>, value: String, plus: Stateful<Div>) -> AnyElement {
    h_flex()
        .h(px(24.))
        .items_center()
        .flex_shrink_0()
        .rounded(px(7.))
        .border_1()
        .border_color(c(theme::LINE))
        .overflow_hidden()
        .child(minus)
        .child(
            div()
                .h(px(22.))
                .px(px(8.))
                .flex()
                .items_center()
                .border_l_1()
                .border_r_1()
                .border_color(c(theme::LINE))
                .child(
                    ui::mono(value, 10.5, theme::INK)
                        .font_weight(ui::ui_semibold()),
                ),
        )
        .child(plus)
        .into_any_element()
}

fn stepper(
    dec_id: &'static str,
    inc_id: &'static str,
    value: String,
    kind: u8,
    cx: &mut Context<App>,
) -> AnyElement {
    // 终端行高按 0.1 步进，两个字号按 1px 步进。
    let (dec_delta, inc_delta) = if kind == 1 { (-0.1, 0.1) } else { (-1.0, 1.0) };
    let minus = stepper_button(
        dec_id,
        "−",
        move |this, _window, cx| step_pref(this, kind, dec_delta, cx),
        cx,
    );
    let plus = stepper_button(
        inc_id,
        "+",
        move |this, _window, cx| step_pref(this, kind, inc_delta, cx),
        cx,
    );
    stepper_shell(minus, value, plus)
}

/// 「对话字号」步进器：开发者设置页与普通模式设置页的外观卡片共用（两处显示和
/// 行为必须一致）。显示的是生效值（已按区间钳过），一次 1px。
pub(crate) fn chat_font_stepper(app: &App, cx: &mut Context<App>) -> AnyElement {
    let label = format!("{:.0} px", app.prefs.chat_font_size_clamped());
    stepper(
        "settings-chat-font-dec",
        "settings-chat-font-inc",
        label,
        2,
        cx,
    )
}

/// 限流参数的步进器：点击后按 `delta` 调整并立刻同步到请求闸门。
fn rate_stepper(
    dec_id: &'static str,
    inc_id: &'static str,
    value: String,
    kind: u8,
    delta: i64,
    cx: &mut Context<App>,
) -> AnyElement {
    let minus = stepper_button(
        dec_id,
        "−",
        move |this, _window, cx| this.step_rate_limit(kind, -delta, cx),
        cx,
    );
    let plus = stepper_button(
        inc_id,
        "+",
        move |this, _window, cx| this.step_rate_limit(kind, delta, cx),
        cx,
    );
    stepper_shell(minus, value, plus)
}

/// Node / Vue 项目用哪个包管理器（`npm` / `pnpm`）：检测时只产出选中的那一种命令，
/// 切换后由 `set_run_node_pm` 写 prefs 并重扫运行目标。
fn node_pm_pills(current: NodePackageManager, cx: &mut Context<App>) -> AnyElement {
    let mut pills = h_flex().gap(px(4.)).items_center().flex_shrink_0();
    for (index, pm) in NodePackageManager::ALL.into_iter().enumerate() {
        let active = pm == current;
        let change = cx.listener(move |this, _, _, cx| this.set_run_node_pm(pm, cx));
        pills = pills.child(
            div()
                .id(("settings-node-pm", index))
                .h(px(22.))
                .px(px(9.))
                .rounded(px(6.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_size(px(11.))
                .line_height(relative(1.))
                .font_weight(if active {
                    ui::ui_medium()
                } else {
                    ui::ui_regular()
                })
                .bg(c(if active { theme::BRAND_50 } else { theme::SURFACE }))
                .border_1()
                .border_color(c(if active { theme::BRAND } else { theme::LINE }))
                .text_color(c(if active { theme::BRAND_600 } else { theme::INK_3 }))
                .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
                .child(pm.label())
                .on_click(change),
        );
    }
    pills.into_any_element()
}

fn editor_card_view(app: &App, cx: &mut Context<App>) -> AnyElement {
    let font_label = format!("{:.0} px", app.prefs.code_font_size);
    let lh_label = format!("{:.1}", app.prefs.terminal_line_height);
    let auto_save = app.prefs.auto_save;
    let show_indent = app.prefs.show_indent;
    let lsp_auto_start = app.prefs.lsp_auto_start;
    let light_mode = app.prefs.light_mode;
    let shell = app.prefs.shell.clone();

    let lsp_auto_start_pill = on_off_pill(
        "settings-lsp-auto-start",
        lsp_auto_start,
        |this, _window, cx| this.toggle_lsp_auto_start(cx),
        cx,
    );
    let light_mode_pill = on_off_pill(
        "settings-light-mode",
        light_mode,
        |this, window, cx| this.toggle_light_mode(window, cx),
        cx,
    );

    let auto_save_pill = toggle_pill(
        "settings-auto-save",
        if auto_save {
            crate::ui::i18n::tr("已开启", "On").to_string()
        } else {
            crate::ui::i18n::tr("已关闭", "Off").to_string()
        },
        auto_save,
        cx,
        0,
    );

    let indent_pill = div()
        .id("settings-indent")
        .h(px(22.))
        .px(px(8.))
        .rounded(px(999.))
        .flex()
        .items_center()
        .flex_shrink_0()
        .cursor_pointer()
        .bg(c(if show_indent {
            theme::BRAND_50
        } else {
            theme::SURFACE_SOFT
        }))
        .child(
            div()
                .text_size(px(11.))
                .line_height(relative(1.))
                .font_weight(ui::ui_medium())
                .text_color(c(if show_indent {
                    theme::BRAND_600
                } else {
                    theme::INK_3
                }))
                .child(if show_indent {
                    crate::ui::i18n::tr("显示空格: 2", "Spaces: 2")
                } else {
                    crate::ui::i18n::tr("隐藏缩进提示", "Hide indent guides")
                }),
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.toggle_show_indent(cx);
        }));

    let node_pm = node_pm_pills(app.prefs.run_node_package_manager, cx);

    let shell_btn = div()
        .id("settings-shell")
        .h(px(24.))
        .px(px(8.))
        .rounded(px(7.))
        .flex()
        .items_center()
        .flex_shrink_0()
        .cursor_pointer()
        .border_1()
        .border_color(c(theme::LINE))
        .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
        .text_size(px(11.))
        .line_height(relative(1.))
        .font_weight(ui::ui_medium())
        .text_color(c(theme::INK_2))
        .child(shell)
        .on_click(cx.listener(|this, _, _, cx| {
            this.cycle_shell(cx);
        }));

    ui::card()
        .p(px(15.))
        .child(
            v_flex()
                .w_full()
                .gap(px(2.))
                .child(card_header(crate::ui::i18n::tr("终端与代码编辑", "Terminal & code editor"), Some(crate::ui::i18n::tr("自动保存", "Auto save").to_string())))
                .child(key_row(
                    crate::ui::i18n::tr("代码字体", "Code font"),
                    h_flex()
                        .gap(px(10.))
                        .items_center()
                        .child(ui::mono("JetBrains Mono", 11., theme::INK))
                        .child(stepper(
                            "settings-font-dec",
                            "settings-font-inc",
                            font_label,
                            0,
                            cx,
                        ))
                        .into_any_element(),
                ))
                .child(key_row(
                    crate::ui::i18n::tr("终端行高", "Terminal line height"),
                    stepper(
                        "settings-lh-dec",
                        "settings-lh-inc",
                        lh_label,
                        1,
                        cx,
                    ),
                ))
                .child(key_row(
                    crate::ui::i18n::tr("自动保存", "Auto save"),
                    auto_save_pill.into_any_element(),
                ))
                .child(key_row(
                    crate::ui::i18n::tr("默认终端 Shell", "Default terminal shell"),
                    shell_btn.into_any_element(),
                ))
                .child(key_row(
                    crate::ui::i18n::tr("Node 包管理器", "Node package manager"),
                    node_pm,
                ))
                .child(key_row(
                    crate::ui::i18n::tr("文件图标与缩进提示", "File icons and indent guides"),
                    indent_pill.into_any_element(),
                ))
                .child(key_row(
                    crate::ui::i18n::tr(
                        "进入代码页时自动启动语言服务",
                        "Start language services when entering the code page",
                    ),
                    lsp_auto_start_pill.into_any_element(),
                ))
                .child(key_row(
                    crate::ui::i18n::tr("轻量模式", "Light mode"),
                    light_mode_pill.into_any_element(),
                ))
                .child(
                    div()
                        .w_full()
                        .pt(px(6.))
                        .text_size(px(10.5))
                        .line_height(relative(1.4))
                        .text_color(c(theme::INK_4))
                        .child(crate::ui::i18n::tr(
                            "轻量模式：不启动语言服务，并暂停 Git / 文件树的后台自动刷新与可运行目标检测（在 Git 面板里手动刷新）。",
                            "Light mode: language services stay off, and Git / file-tree auto refresh and run-target detection are paused (refresh manually from the Git panel).",
                        )),
                ),
        )
        .into_any_element()
}

// -------------------------------------------------------------------------
// Debug
// -------------------------------------------------------------------------

/// 设置 → 调试：目前只有「调试模式」一个开关。开启后预览面板工具栏与界面顶栏都
/// 显示「选择元素」按钮，点一下即可把选中的元素发给对话。代码页设置与 AI 页设置共用。
pub(crate) fn debug_card(app: &App, cx: &mut Context<App>) -> AnyElement {
    use crate::ui::i18n::tr;

    let on = app.prefs.debug_mode;
    let row = h_flex()
        .id("settings-debug-mode")
        .w_full()
        .items_center()
        .justify_between()
        .gap(px(14.))
        .py(px(6.))
        .cursor_pointer()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(3.))
                .child(ui::t(tr("调试模式", "Debug mode"), 12., theme::INK))
                .child(ui::t(
                    tr(
                        "开启后，预览面板和界面顶栏都显示「选择元素」按钮，点一下即可把元素发到对话",
                        "When on, the preview panel and the top bar both show \"Select element\": click it, then click any element to send it to the chat",
                    ),
                    10.5,
                    theme::INK_4,
                )),
        )
        .child(ui::switch(on))
        .on_click(cx.listener(|this, _, window, cx| this.toggle_debug_mode(window, cx)));

    ui::card()
        .p(px(15.))
        .child(
            v_flex()
                .w_full()
                .gap(px(2.))
                .child(card_header(
                    tr("调试", "Debug"),
                    Some(tr("排错用的开关，平常保持关闭。", "Troubleshooting switches; keep them off normally.").to_string()),
                ))
                .child(row),
        )
        .into_any_element()
}

// -------------------------------------------------------------------------
// Chat list retention
// -------------------------------------------------------------------------

/// 聊天列表保留条数的步进器：改完立刻按新条数归档超出保留条数的对话。
fn chat_limit_stepper(value: String, cx: &mut Context<App>) -> AnyElement {
    const STEP: i64 = 5;
    let minus = stepper_button(
        "settings-chat-limit-dec",
        "−",
        move |this, window, cx| this.step_chat_history_limit(-STEP, window, cx),
        cx,
    );
    let plus = stepper_button(
        "settings-chat-limit-inc",
        "+",
        move |this, window, cx| this.step_chat_history_limit(STEP, window, cx),
        cx,
    );
    stepper_shell(minus, value, plus)
}

fn chat_list_card(app: &App, cx: &mut Context<App>) -> AnyElement {
    use crate::ui::i18n::tr;

    let limit = app.prefs.chat_history_limit_clamped();
    // 当前最大的那个项目有多少条主列表里的对话（已归档的不算），用来说明新条数
    // 会不会把东西归档掉。
    let largest = app
        .chat
        .projects
        .iter()
        .map(|project| project.sorted_conversations().len())
        .max()
        .unwrap_or(0);

    let mut card = v_flex()
        .w_full()
        .gap(px(2.))
        .child(card_header(
            tr("聊天列表", "Chat list"),
            Some(tr("每个项目各自保留", "Kept per project").to_string()),
        ))
        .child(
            div().pb(px(6.)).child(ui::t(
                tr(
                    "每个项目最多保留这么多条对话。超过后更早的对话会自动归档，不会删除（可在项目名称菜单的「已归档」里查看、取消归档或删除），正在执行的对话不会被归档。",
                    "Each project keeps at most this many chats in the list. Older ones are archived automatically instead of being deleted (see \"Archived\" in the project name menu to view, unarchive or delete them); a chat that is still executing is never archived.",
                ),
                11.,
                theme::INK_3,
            )),
        )
        .child(key_row(
            tr("保留条数", "Chats kept"),
            h_flex()
                .gap(px(8.))
                .items_center()
                .child(ui::t(tr("条", "chats"), 10.5, theme::INK_4))
                .child(chat_limit_stepper(limit.to_string(), cx))
                .into_any_element(),
        ));

    let note = crate::trf!(
        "可选 {}–{} 条（默认 50）；当前最多的项目有 {} 条对话。",
        "Choose {}–{} (default 50); the largest project currently has {} chats.",
        prefs::CHAT_HISTORY_LIMIT_MIN,
        prefs::CHAT_HISTORY_LIMIT_MAX,
        largest
    );
    card = card.child(
        div()
            .w_full()
            .pt(px(6.))
            .text_size(px(10.5))
            .line_height(relative(1.4))
            .text_color(c(theme::INK_4))
            .child(note),
    );

    ui::card().p(px(15.)).child(card).into_any_element()
}

// -------------------------------------------------------------------------
// Task alerts (sound + system notification)
// -------------------------------------------------------------------------

/// 一行「标题 + 说明 + 开关」，点整行或开关都能切。
fn switch_row(
    id: &'static str,
    label: &'static str,
    hint: &'static str,
    on: bool,
    cx: &mut Context<App>,
    toggle: fn(&mut App, &mut Context<App>),
) -> AnyElement {
    h_flex()
        .id(id)
        .w_full()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .py(px(5.))
        .cursor_pointer()
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(ui::t(label, 12., theme::INK))
                .child(ui::t(hint, 10.5, theme::INK_4)),
        )
        .child(switch_knob(on))
        .on_click(cx.listener(move |this, _, _, cx| toggle(this, cx)))
        .into_any_element()
}

/// 开 / 关小开关（静态绘制，点击由外面那一行接管）。项目详情「能力」页的
/// 「自动沉淀」开关也用同一个样式。
pub(crate) fn switch_knob(on: bool) -> Div {
    h_flex()
        .w(px(34.))
        .h(px(19.))
        .p(px(2.))
        .rounded(px(999.))
        .flex_shrink_0()
        .items_center()
        .when(on, |s| s.justify_end())
        .bg(c(if on { theme::BRAND } else { theme::LINE }))
        .child(div().size(px(15.)).rounded(px(999.)).bg(c(theme::SURFACE)))
}

/// 任务完成提醒：提示音 / 系统通知两个开关 + 一次试听。
/// 普通模式的设置页也用这张卡片（见 `views/normal.rs`）。
pub fn task_alert_card(app: &App, cx: &mut Context<App>) -> AnyElement {
    use crate::ui::i18n::tr;

    let sound = app.prefs.task_done_sound;
    let banner = app.prefs.task_done_notification;

    ui::card()
        .p(px(15.))
        .child(
            v_flex()
                .w_full()
                .gap(px(10.))
                .child(card_header(
                    tr("任务完成提醒", "Task alerts"),
                    Some(
                        tr(
                            "等结果时切走也不会错过",
                            "So you never miss a finished task",
                        )
                        .to_string(),
                    ),
                ))
                .child(switch_row(
                    "settings-task-sound",
                    tr("提示音", "Sound"),
                    tr(
                        "任务（一次对话回复）结束时播放一声提示音",
                        "Plays a chime when a task (a chat reply) finishes",
                    ),
                    sound,
                    cx,
                    App::toggle_task_done_sound,
                ))
                .child(switch_row(
                    "settings-task-notification",
                    tr("系统通知", "System notification"),
                    tr(
                        "结束时发一条系统通知（应用在后台也能看到）",
                        "Sends a system notification when it finishes, even in the background",
                    ),
                    banner,
                    cx,
                    App::toggle_task_done_notification,
                ))
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .child(
                            div().flex_1().min_w_0().child(ui::t(
                                tr(
                                    "正在看这条对话且窗口在前台时不打扰；等待确认、执行失败也会提醒，等待确认用的是另一种提示音。",
                                    "Silent while you are watching that chat in the foreground; waiting for confirmation and failures alert as well, with a different chime for confirmation.",
                                ),
                                10.5,
                                theme::INK_4,
                            )),
                        )
                        .child(
                            ui::btn_outline("settings-task-alert-preview", tr("试听", "Test"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.preview_task_alert(cx);
                                })),
                        ),
                ),
        )
        .into_any_element()
}

// -------------------------------------------------------------------------
// Simple info cards (API / backup / update)
// -------------------------------------------------------------------------

// -------------------------------------------------------------------------
// Model API configuration (add / edit / fetch model list / test connection)
// -------------------------------------------------------------------------

/// 大模型 API 配置区：模型列表 + 编辑器 + 请求限流。代码页设置与 AI 页设置共用。
pub(crate) fn model_api_section(app: &App, cx: &mut Context<App>) -> AnyElement {
    v_flex()
        .w_full()
        .max_w(px(1000.))
        .gap(px(14.))
        .child(model_api_view(app, cx))
        .child(rate_limit_card(app, cx))
        .into_any_element()
}

fn model_api_view(app: &App, cx: &mut Context<App>) -> AnyElement {
    let selected_id = app.settings_model_selected.clone();
    let active_id = app.prefs.active_model.clone();
    let models = app.prefs.models.clone();

    let mut list_rows = v_flex().w_full().gap(px(4.));
    if models.is_empty() {
        list_rows = list_rows.child(
            div()
                .px(px(8.))
                .py(px(14.))
                .text_size(px(11.))
                .line_height(relative(1.45))
                .text_color(c(theme::INK_3))
                .child(crate::ui::i18n::tr("还没有模型配置，点击上方按钮新增。", "No model configuration yet; click the button above to add one.")),
        );
    }
    for (index, model) in models.iter().enumerate() {
        let model_id = model.id.clone();
        let selected = selected_id == model.id;
        let is_active = active_id.as_deref() == Some(model.id.as_str());
        let display_name = if model.name.trim().is_empty() {
            crate::ui::i18n::tr("未命名模型", "Untitled model").to_string()
        } else {
            model.name.clone()
        };
        let provider = if model.provider.trim().is_empty() {
            crate::ui::i18n::tr("OpenAI 兼容", "OpenAI compatible").to_string()
        } else {
            model.provider.trim().to_string()
        };
        let model_label = if model.model.trim().is_empty() {
            crate::ui::i18n::tr("未选择模型", "No model selected").to_string()
        } else {
            model.model.trim().to_string()
        };
        list_rows = list_rows.child(
            v_flex()
                .id(("model-row", index))
                .w_full()
                .gap(px(2.))
                .p(px(8.))
                .rounded(px(9.))
                .border_1()
                .border_color(c(if selected {
                    theme::BRAND
                } else {
                    theme::LINE_SOFT
                }))
                .bg(c(if selected {
                    theme::BRAND_50
                } else {
                    theme::SURFACE
                }))
                .cursor_pointer()
                .hover(|s| s.border_color(c(theme::BRAND_600)))
                .child(
                    h_flex()
                        .w_full()
                        .gap(px(5.))
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .child(ui::tb(
                                    display_name,
                                    11.5,
                                    if selected {
                                        theme::BRAND_600
                                    } else {
                                        theme::INK
                                    },
                                    ui::ui_semibold(),
                                )),
                        )
                        .when(is_active, |s| {
                            s.child(ui::pill(crate::ui::i18n::tr("当前", "Current"), theme::GREEN_50, theme::GREEN_INK))
                        }),
                )
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .overflow_hidden()
                        .text_size(px(10.))
                        .line_height(relative(1.4))
                        .text_color(c(theme::INK_3))
                        .child(format!("{provider} · {model_label}")),
                )
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .overflow_hidden()
                        .child(ui::mono(model.masked_key(), 10., theme::INK_4)),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.select_model_config(&model_id, window, cx);
                })),
        );
    }

    let list_card = ui::card()
        .p(px(13.))
        .w(px(238.))
        .flex_shrink_0()
        .child(
            v_flex()
                .w_full()
                .gap(px(8.))
                .child(card_header(
                    crate::ui::i18n::tr("模型列表", "Models"),
                    Some(crate::trf!("{} 个配置", "{} configurations", models.len())),
                ))
                .child(
                    ui::btn_outline("model-add", crate::ui::i18n::tr("新增模型", "Add model"))
                        .w_full()
                        .child(ui::icon(IconName::Plus, 13., theme::INK_2))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.add_model_config(window, cx);
                        })),
                )
                .child(list_rows),
        )
        .into_any_element();

    let editor: AnyElement = match app
        .prefs
        .models
        .iter()
        .find(|m| m.id == selected_id)
        .cloned()
    {
        Some(model) => {
            let is_active = active_id.as_deref() == Some(model.id.as_str());
            model_editor_card(app, &model, is_active, cx)
        }
        None => ui::card()
            .p(px(15.))
            .flex_1()
            .min_w_0()
            .child(
                v_flex()
                    .w_full()
                    .items_center()
                    .py(px(28.))
                    .gap(px(8.))
                    .child(ui::icon(IconName::Sparkles, 22., theme::INK_4))
                    .child(ui::t(
                        crate::ui::i18n::tr("新增一个模型配置后，即可获取模型列表并测试连接。", "Add a model configuration to fetch the model list and test the connection."),
                        11.5,
                        theme::INK_3,
                    ))
                    .child(
                        ui::btn_primary("model-add-empty", crate::ui::i18n::tr("新增模型", "Add model")).on_click(cx.listener(
                            |this, _, window, cx| {
                                this.add_model_config(window, cx);
                            },
                        )),
                    ),
            )
            .into_any_element(),
    };

    h_flex()
        .w_full()
        .items_start()
        .gap(px(14.))
        .child(list_card)
        .child(editor)
        .into_any_element()
}

/// 请求限流（进程级请求闸门）：并发上限 / 请求最小间隔 / 429 默认冷却。
///
/// 多对话、团队协作和附带请求（标题、历史压缩）共用同一个闸门，这三个值保存在
/// `prefs.json` 里，改动立刻生效。
fn rate_limit_card(app: &App, cx: &mut Context<App>) -> AnyElement {
    use crate::model::rate_limit as rl;
    use crate::ui::i18n::tr;

    let gate = rl::gate();
    // 显示生效值（已按步进器区间钳过），而不是 prefs.json 里的原始值。
    let config = app.prefs.rate_limit_config();
    let concurrency = config.max_concurrency;
    let gap_ms = config.min_gap_ms();
    let cooldown = config.default_cooldown_secs();

    let mut notes: Vec<String> = Vec::new();
    match gate.budgets() {
        (Some(tpm), Some(rpm)) => notes.push(crate::trf!(
            "已从 429 报错里学到配额档位：TPM {} / RPM {}，本地按 80% 预算排队。",
            "Learned the quota from a 429: TPM {} / RPM {}. Queueing locally at 80%.",
            tpm,
            rpm
        )),
        (Some(tpm), None) => notes.push(crate::trf!(
            "已从 429 报错里学到 TPM 配额：{}，本地按 80% 预算排队。",
            "Learned the TPM quota from a 429: {}. Queueing locally at 80%.",
            tpm
        )),
        (None, Some(rpm)) => notes.push(crate::trf!(
            "已从 429 报错里学到 RPM 配额：{}，本地按 80% 预算排队。",
            "Learned the RPM quota from a 429: {}. Queueing locally at 80%.",
            rpm
        )),
        (None, None) => notes.push(
            tr(
                "还没收到过 429：配额档位未知，收到后会从报错里自动学习 TPM / RPM。",
                "No 429 seen yet: the quota is unknown; it is learned from the error text once one arrives.",
            )
            .to_string(),
        ),
    }
    if let Some(left) = gate.cooldown_remaining_secs() {
        notes.push(crate::trf!(
            "当前处于全局冷却，还需约 {} 秒。",
            "Global cooldown in effect, about {}s left.",
            left
        ));
    }

    let mut card = v_flex()
        .w_full()
        .gap(px(2.))
        .child(card_header(
            tr("请求限流", "Request throttle"),
            Some(tr("多对话 / 团队协作共用", "Shared by chats & team runs").to_string()),
        ))
        .child(
            div().pb(px(6.)).child(ui::t(
                tr(
                    "整个应用共用一个请求闸门：同一时刻最多发出这么多个模型请求，两次请求之间至少间隔一段时间，收到 429 后全局一起冷却。多个对话、团队协作并行时靠它避免自己把自己打成限流。",
                    "One gate for the whole app: this many model requests in flight at most, a minimum gap between two requests, and a shared cooldown after a 429. It keeps parallel chats and team runs from rate-limiting themselves.",
                ),
                11.,
                theme::INK_3,
            )),
        )
        .child(key_row(
            tr("同时请求上限", "Concurrent requests"),
            h_flex()
                .gap(px(8.))
                .items_center()
                .child(ui::t(tr("个", "requests"), 10.5, theme::INK_4))
                .child(rate_stepper(
                    "settings-rl-concurrency-dec",
                    "settings-rl-concurrency-inc",
                    concurrency.to_string(),
                    0,
                    1,
                    cx,
                ))
                .into_any_element(),
        ))
        .child(key_row(
            tr("请求最小间隔", "Minimum gap"),
            h_flex()
                .gap(px(8.))
                .items_center()
                .child(ui::t(tr("毫秒", "ms"), 10.5, theme::INK_4))
                .child(rate_stepper(
                    "settings-rl-gap-dec",
                    "settings-rl-gap-inc",
                    gap_ms.to_string(),
                    1,
                    50,
                    cx,
                ))
                .into_any_element(),
        ))
        .child(key_row(
            tr("429 默认冷却", "Default 429 cooldown"),
            h_flex()
                .gap(px(8.))
                .items_center()
                .child(ui::t(tr("秒", "s"), 10.5, theme::INK_4))
                .child(rate_stepper(
                    "settings-rl-cooldown-dec",
                    "settings-rl-cooldown-inc",
                    cooldown.to_string(),
                    2,
                    5,
                    cx,
                ))
                .into_any_element(),
        ));

    for note in notes {
        card = card.child(
            div()
                .w_full()
                .pt(px(6.))
                .text_size(px(10.5))
                .line_height(relative(1.4))
                .text_color(c(theme::INK_4))
                .child(note),
        );
    }

    ui::card().p(px(15.)).child(card).into_any_element()
}

fn model_input_row(
    label: &'static str,
    hint: Option<String>,
    state: &Entity<InputState>,
    id: &'static str,
) -> AnyElement {
    v_flex()
        .w_full()
        .gap(px(4.))
        .child(
            h_flex()
                .w_full()
                .gap(px(6.))
                .items_center()
                .child(ui::eyebrow(label, theme::INK_3))
                .children(hint.map(|text| ui::t(text, 10., theme::INK_4))),
        )
        .child(ui::field(
            state,
            id,
            32.,
            theme::SURFACE_SOFT,
            theme::LINE,
            theme::INK,
        ))
        .into_any_element()
}

fn status_banner(
    text: impl Into<SharedString>,
    bg: u32,
    fg: u32,
    id: &'static str,
    cx: &mut Context<App>,
) -> AnyElement {
    let text: SharedString = text.into();
    h_flex()
        .id(id)
        .w_full()
        .items_start()
        .gap(px(6.))
        .px(px(9.))
        .py(px(6.))
        .rounded(px(7.))
        .bg(c(bg))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(11.))
                .line_height(relative(1.4))
                .text_color(c(fg))
                .child(text.clone()),
        )
        .child(crate::chat::live::feedback_copy_chip(
            SharedString::from(format!("{id}-copy")),
            text,
            cx,
        ))
        .into_any_element()
}

fn model_status_view(result: &Result<String, String>, cx: &mut Context<App>) -> AnyElement {
    match result {
        Ok(msg) => status_banner(
            msg.clone(),
            theme::GREEN_50,
            theme::GREEN_INK,
            "model-status-ok",
            cx,
        ),
        Err(msg) => status_banner(
            crate::trf!("请求失败：{msg}", "Request failed: {msg}"),
            theme::RED_50,
            theme::RED_INK,
            "model-status-err",
            cx,
        ),
    }
}

/// 「可用模型」下拉：获取到模型列表后，那些模型收进这里多选（不再平铺成一大片标签）。
///
/// 收起时只占一行：已选几个 + 头一个名字（两个以内就都写出来）；点开是一列带复选框
/// 的选项（可滚动）+ 底部「全选 / 清空 / 已选 N / 总数」。
fn model_dropdown_field(app: &App, model: &ModelConfig, cx: &mut Context<App>) -> AnyElement {
    let total = app.settings_model_list.len();
    let picked: Vec<&String> = app
        .settings_model_list
        .iter()
        .filter(|id| model.model_enabled(id))
        .collect();
    let open = app.settings_model_dropdown_open;

    let count = picked.len();
    let summary: SharedString = if count == 0 {
        crate::trf!("选择模型（共 {total} 个）", "Choose models ({total} total)").into()
    } else {
        crate::trf!("已选 {count} 个模型", "{count} models selected").into()
    };
    // 收起时顺带露一手选了哪些：两个以内全写出来，再多就只写第一个 + 「等」。
    let names: Option<String> = if count == 0 {
        None
    } else if count <= 2 {
        Some(
            picked
                .iter()
                .map(|id| id.as_str())
                .collect::<Vec<_>>()
                .join("、"),
        )
    } else {
        Some(crate::trf!("{} 等", "{} etc.", picked[0]))
    };

    let trigger = h_flex()
        .id("model-dropdown-trigger")
        .w_full()
        .h(px(32.))
        .px(px(9.))
        .gap(px(8.))
        .items_center()
        .rounded(px(8.))
        .border_1()
        .border_color(c(if open { theme::BRAND_600 } else { theme::LINE }))
        .bg(c(theme::SURFACE_SOFT))
        .cursor_pointer()
        .child(ui::t(summary, 12., theme::INK))
        .children(names.map(|names| ui::t(names, 10.5, theme::INK_4)))
        .child(div().flex_1())
        .child(ui::icon(
            if open {
                IconName::ChevronUp
            } else {
                IconName::ChevronDown
            },
            12.,
            theme::INK_3,
        ))
        .on_click(cx.listener(|this, _, _, cx| {
            this.settings_model_dropdown_open = !this.settings_model_dropdown_open;
            cx.notify();
        }));

    div()
        .relative()
        .w_full()
        .child(trigger)
        .when(open, |s| {
            s.child(deferred(model_dropdown_panel(app, model, cx)))
        })
        .into_any_element()
}

/// 「可用模型」下拉展开的面板：一列带复选框的模型（可滚动）+ 底部动作条。
fn model_dropdown_panel(app: &App, model: &ModelConfig, cx: &mut Context<App>) -> AnyElement {
    let total = app.settings_model_list.len();
    let count = app
        .settings_model_list
        .iter()
        .filter(|id| model.model_enabled(id))
        .count();

    let mut list = v_flex().w_full().gap(px(1.));
    for (index, id) in app.settings_model_list.iter().enumerate() {
        let id_click = id.clone();
        let active = model.model_enabled(id);
        // 主模型（「模型」输入框里那个）就是这个配置的默认模型：改不了勾，只标一下。
        let primary = model.model.trim() == id.trim();
        // 选中前先测一次：正测着就别再点，测通才勾上，没测通标「不可用」（点一下重测）。
        let probe = app.settings_model_probes.get(id);
        let testing = matches!(probe, Some(crate::app::ModelProbe::Testing));
        let failed = matches!(probe, Some(crate::app::ModelProbe::Failed(_)));
        let mut row = h_flex()
            .id(("model-pick", index))
            .w_full()
            .h(px(28.))
            .px(px(8.))
            .gap(px(8.))
            .items_center()
            .rounded(px(6.))
            .when(active, |s| s.bg(c(theme::BRAND_50)))
            .when(!primary && !testing, |s| {
                s.cursor_pointer().hover(|h| h.bg(c(theme::SURFACE_SOFT)))
            })
            .child(if testing {
                ui::spinning_icon(cx, IconName::LoaderCircle, 13., theme::BRAND_600).into_any_element()
            } else {
                check_box(active).into_any_element()
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(ui::mono(
                        id.clone(),
                        11.5,
                        if active {
                            theme::INK
                        } else if failed {
                            theme::INK_3
                        } else {
                            theme::INK_2
                        },
                    )),
            );
        if primary {
            row = row.child(ui::t(crate::ui::i18n::tr("默认", "Default"), 9.5, theme::INK_4));
        } else if testing {
            row = row.child(ui::t(
                crate::ui::i18n::tr("测试中…", "Testing…"),
                9.5,
                theme::BRAND_600,
            ));
        } else if failed {
            row = row.child(ui::t(
                crate::ui::i18n::tr("不可用", "Unavailable"),
                9.5,
                theme::RED_INK,
            ));
        }
        if !primary && !testing {
            row = row.on_click(cx.listener(move |this, _, _, cx| {
                if active {
                    this.unuse_model(&id_click, cx);
                } else {
                    this.use_model(&id_click, cx);
                }
            }));
        }
        list = list.child(row);
    }

    let footer_link = |id: &'static str, label: &'static str| {
        div()
            .id(id)
            .cursor_pointer()
            .text_size(px(10.5))
            .font_weight(ui::ui_medium())
            .text_color(c(theme::BRAND_600))
            .child(label)
    };

    v_flex()
        .id("model-dropdown-panel")
        .absolute()
        .top(px(36.))
        .left(px(0.))
        .right(px(0.))
        .rounded(px(10.))
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .shadow_md()
        .occlude()
        .child(
            div()
                .id("model-fetch-scroll")
                .w_full()
                .max_h(px(216.))
                .overflow_y_scroll()
                .p(px(5.))
                .child(list),
        )
        .child(
            h_flex()
                .w_full()
                .gap(px(12.))
                .items_center()
                .px(px(10.))
                .py(px(7.))
                .border_t_1()
                .border_color(c(theme::LINE_SOFT))
                .child(
                    footer_link("model-dropdown-all", crate::ui::i18n::tr("全选", "Select all"))
                        .on_click(cx.listener(|this, _, _, cx| this.probe_all_models_for_use(cx))),
                )
                .child(
                    footer_link("model-dropdown-none", crate::ui::i18n::tr("清空", "Clear"))
                        .on_click(cx.listener(|this, _, _, cx| this.disable_all_models(cx))),
                )
                .when(app.settings_model_probe_progress.is_some(), |s| {
                    s.child(
                        footer_link("model-dropdown-stop", crate::ui::i18n::tr("停止测试", "Stop"))
                            .on_click(cx.listener(|this, _, _, cx| this.stop_model_probes(cx))),
                    )
                })
                .child(div().flex_1())
                .child(ui::t(
                    crate::trf!("已选 {count} / {total}", "{count} of {total} selected"),
                    10.,
                    theme::INK_4,
                )),
        )
        .into_any_element()
}

fn model_editor_card(
    app: &App,
    model: &ModelConfig,
    is_active: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    let fetch_btn = ui::btn_outline(
        "model-fetch-list",
        if app.settings_model_fetching {
            crate::ui::i18n::tr("获取中…", "Fetching…")
        } else {
            crate::ui::i18n::tr("获取模型列表", "Fetch models")
        },
    )
    .h(px(32.))
    .flex_shrink_0()
    .child(ui::icon(IconName::Sparkles, 12., theme::INK_3))
    .on_click(cx.listener(|this, _, _, cx| this.fetch_model_list(cx)));

    let test_btn = ui::btn_outline(
        "model-test",
        if app.settings_model_testing {
            crate::ui::i18n::tr("测试中…", "Testing…")
        } else {
            crate::ui::i18n::tr("测试连接", "Test connection")
        },
    )
    .h(px(32.))
    .flex_shrink_0()
    .child(ui::icon(IconName::Play, 12., theme::INK_3))
    .on_click(cx.listener(|this, _, _, cx| this.test_model_connection(cx)));

    let mut form = v_flex()
        .w_full()
        .gap(px(10.))
        .child(model_input_row(
            crate::ui::i18n::tr("配置名称", "Config name"),
            Some(crate::ui::i18n::tr("用于区分不同模型配置", "Used to distinguish model configurations").to_string()),
            &app.settings_model_name,
            "model-name",
        ))
        .child(model_input_row(
            crate::ui::i18n::tr("服务提供方", "Provider"),
            Some(crate::ui::i18n::tr("例如 DeepSeek / OpenAI / 通义千问", "e.g. DeepSeek / OpenAI / Qwen").to_string()),
            &app.settings_model_provider,
            "model-provider",
        ))
        .child(model_input_row(
            crate::ui::i18n::tr("API 地址", "API base URL"),
            Some(crate::ui::i18n::tr("OpenAI 兼容接口，末尾无需写 /chat/completions", "OpenAI-compatible endpoint; no need to append /chat/completions").to_string()),
            &app.settings_model_base_url,
            "model-base-url",
        ))
        .child(model_input_row(
            "API Key",
            Some(crate::core::credentials::storage_hint()),
            &app.settings_model_api_key,
            "model-api-key",
        ))
        .child(
            v_flex()
                .w_full()
                .gap(px(4.))
                .child(
                    h_flex()
                        .w_full()
                        .gap(px(6.))
                        .items_center()
                        .child(ui::eyebrow(crate::ui::i18n::tr("模型", "Model"), theme::INK_3))
                        .child(ui::t(
                            crate::ui::i18n::tr("支持从服务端获取模型列表后选择", "Fetch the model list from the provider and choose from it"),
                            10.,
                            theme::INK_4,
                        )),
                )
                .child(
                    h_flex()
                        .w_full()
                        .gap(px(6.))
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(ui::field(
                                    &app.settings_model_model,
                                    "model-name-id",
                                    32.,
                                    theme::SURFACE_SOFT,
                                    theme::LINE,
                                    theme::INK,
                                )),
                        )
                        .child(fetch_btn)
                        .child(test_btn),
                ),
        );

    if let Some(err) = &app.settings_model_key_error {
        form = form.child(status_banner(
            crate::trf!(
                "保存 API Key 失败：{err}",
                "Failed to save API key: {err}",
                err = err
            ),
            theme::RED_50,
            theme::RED_INK,
            "model-key-error",
            cx,
        ));
    }
    if app.settings_model_fetching {
        form = form.child(status_banner(
            crate::ui::i18n::tr("正在获取模型列表…", "Fetching model list…"),
            theme::BRAND_50,
            theme::BRAND_600,
            "model-fetch-pending",
            cx,
        ));
    }
    if let Some(status) = &app.settings_model_fetch_status {
        form = form.child(model_status_view(status, cx));
    }
    if app.settings_model_testing {
        form = form.child(status_banner(
            crate::ui::i18n::tr("正在测试连接…", "Testing connection…"),
            theme::BRAND_50,
            theme::BRAND_600,
            "model-test-pending",
            cx,
        ));
    }
    // 「可用模型」里选了一个就测一个：正在测的这一个 / 这一批都在这儿报进度。
    if let Some((done, total)) = app.settings_model_probe_progress {
        let name = app.settings_model_probe_active.clone().unwrap_or_default();
        let text: SharedString = if total <= 1 {
            crate::trf!(
                "正在测试 {name}…（测通后才勾上）",
                "Testing {name}… (ticked only if it passes)"
            )
            .into()
        } else {
            crate::trf!(
                "正在逐个测试模型 {}/{total}：{name}（测通的自动勾上）",
                "Testing models one by one {}/{total}: {name} (passing ones get ticked)",
                (done + 1).min(total)
            )
            .into()
        };
        form = form.child(status_banner(
            text,
            theme::BRAND_50,
            theme::BRAND_600,
            "model-probe-pending",
            cx,
        ));
    }
    if let Some(status) = &app.settings_model_test_status {
        form = form.child(model_status_view(status, cx));
    }

    // 同一个配置（同一个地址 + API Key）下可以开多个模型：获取到的列表收进一个下拉里
    // 多选（复选框 + 可滚动），勾上的都进「已开启的模型」，对话的模型下拉会把它们逐个
    // 列出来。
    if !app.settings_model_list.is_empty() {
        form = form.child(model_dropdown_field(app, model, cx));
    }

    // 已开启的模型（主模型 + 勾上的）：没重新获取模型列表时（比如重启后）也看得到、
    // 也能点掉。
    let enabled_models = model.selectable_models();
    if !enabled_models.is_empty() {
        let mut row = h_flex().w_full().flex_wrap().gap(px(5.));
        for (index, name) in enabled_models.iter().enumerate() {
            let name_click = name.clone();
            let primary = model.model.trim() == name.trim();
            let mut chip = div()
                .id(("model-enabled", index))
                .h(px(24.))
                .px(px(8.))
                .rounded(px(999.))
                .border_1()
                .border_color(c(theme::LINE))
                .bg(c(theme::SURFACE))
                .flex()
                .items_center()
                .gap(px(4.))
                .flex_shrink_0()
                .text_size(px(10.5))
                .line_height(relative(1.))
                .text_color(c(theme::INK_2))
                .child(name.clone());
            if primary {
                chip = chip.child(ui::t(
                    crate::ui::i18n::tr("默认", "Default"),
                    9.5,
                    theme::INK_4,
                ));
            } else {
                chip = chip
                    .cursor_pointer()
                    .hover(|s| s.border_color(c(theme::BRAND_600)).text_color(c(theme::BRAND_600)))
                    .child(ui::icon(IconName::X, 10., theme::INK_4))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.unuse_model(&name_click, cx);
                    }));
            }
            row = row.child(chip);
        }
        form = form.child(
            v_flex()
                .w_full()
                .gap(px(4.))
                .child(ui::eyebrow(
                    crate::trf!(
                        "已开启的模型（{}）",
                        "Enabled models ({})",
                        enabled_models.len()
                    ),
                    theme::INK_3,
                ))
                .child(row),
        );
    }

    let current_context = model.context_size;
    let mut context_pills = h_flex().w_full().gap(px(6.)).items_center().flex_wrap();
    for (index, preset) in prefs::CONTEXT_PRESETS.iter().enumerate() {
        let preset = *preset;
        let active = current_context == preset;
        context_pills = context_pills.child(
            div()
                .id(("model-ctx", index))
                .h(px(26.))
                .px(px(10.))
                .rounded(px(999.))
                .border_1()
                .border_color(c(if active { theme::BRAND } else { theme::LINE }))
                .bg(c(if active {
                    theme::BRAND_50
                } else {
                    theme::SURFACE
                }))
                .flex()
                .items_center()
                .cursor_pointer()
                .hover(|s| s.border_color(c(theme::BRAND_600)))
                .text_size(px(11.))
                .line_height(relative(1.))
                .font_weight(ui::ui_medium())
                .text_color(c(if active {
                    theme::BRAND_600
                } else {
                    theme::INK_2
                }))
                .child(chat::format_token_count(preset))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_model_context_size(preset, cx);
                })),
        );
    }
    form = form.child(
        v_flex()
            .w_full()
            .gap(px(5.))
            .child(
                h_flex()
                    .w_full()
                    .gap(px(6.))
                    .items_center()
                    .child(ui::eyebrow(crate::ui::i18n::tr("上下文大小", "Context size"), theme::INK_3))
                    .child(div().flex_1())
                    .child(ui::t(
                        crate::trf!("当前 {} tokens（{}）", "Current {} tokens ({})", chat::format_token_count(current_context),
                            current_context),
                        10.,
                        theme::INK_4,
                    )),
            )
            .child(context_pills)
            .child(ui::t(
                crate::ui::i18n::tr("用于估算对话的上下文占用；后续将基于该大小实现上下文压缩。", "Used to estimate chat context usage; context compression will build on this size later."),
                10.,
                theme::INK_4,
            )),
    );

    let mut effort_pills = h_flex().w_full().gap(px(6.)).items_center().flex_wrap();
    for (index, effort) in ReasoningEffort::ALL.iter().enumerate() {
        let effort = *effort;
        let active = model.reasoning_effort == effort;
        effort_pills = effort_pills.child(
            div()
                .id(("model-effort", index))
                .h(px(26.))
                .px(px(12.))
                .rounded(px(8.))
                .border_1()
                .border_color(c(if active { theme::BRAND } else { theme::LINE }))
                .bg(c(if active {
                    theme::BRAND_50
                } else {
                    theme::SURFACE
                }))
                .flex()
                .items_center()
                .cursor_pointer()
                .hover(|s| s.border_color(c(theme::BRAND_600)))
                .text_size(px(11.))
                .line_height(relative(1.))
                .font_weight(ui::ui_medium())
                .text_color(c(if active {
                    theme::BRAND_600
                } else {
                    theme::INK_2
                }))
                .child(effort.label())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_model_reasoning_effort(effort, cx);
                })),
        );
    }
    form = form.child(
        v_flex()
            .w_full()
            .gap(px(5.))
            .child(ui::eyebrow(crate::ui::i18n::tr("思考强度", "Reasoning effort"), theme::INK_3))
            .child(effort_pills)
            .child(ui::t(
                format!(
                    "{}：{}",
                    model.reasoning_effort.label(),
                    model.reasoning_effort.desc()
                ),
                10.,
                theme::INK_4,
            )),
    );

    let vision_on = model.vision;
    let vision_pill = h_flex()
        .id("model-vision")
        .h(px(26.))
        .px(px(10.))
        .rounded(px(999.))
        .gap(px(5.))
        .items_center()
        .flex_shrink_0()
        .cursor_pointer()
        .border_1()
        .border_color(c(if vision_on {
            theme::GREEN
        } else {
            theme::LINE
        }))
        .bg(c(if vision_on {
            theme::GREEN_50
        } else {
            theme::SURFACE_SOFT
        }))
        .when(vision_on, |s| s.child(ui::dot(theme::GREEN)))
        .child(
            div()
                .text_size(px(11.))
                .line_height(relative(1.))
                .font_weight(ui::ui_medium())
                .text_color(c(if vision_on {
                    theme::GREEN_INK
                } else {
                    theme::INK_3
                }))
                .child(if vision_on {
                    crate::ui::i18n::tr("支持图片理解", "Vision enabled")
                } else {
                    crate::ui::i18n::tr("未开启", "Disabled")
                }),
        )
        .on_click(cx.listener(|this, _, _, cx| this.toggle_model_vision(cx)));
    form = form.child(
        v_flex()
            .w_full()
            .gap(px(5.))
            .child(ui::eyebrow(crate::ui::i18n::tr("图片理解（Vision）", "Vision"), theme::INK_3))
            .child(
                h_flex()
                    .w_full()
                    .gap(px(8.))
                    .items_center()
                    .child(vision_pill)
                    .child(ui::t(crate::ui::i18n::tr("开启后该模型可接收图片输入", "When enabled, this model can accept image input"), 10., theme::INK_4)),
            ),
    );

    let header = h_flex()
        .w_full()
        .gap(px(7.))
        .items_center()
        .child(ui::tb(crate::ui::i18n::tr("模型配置", "Model configuration"), 13., theme::INK, ui::ui_bold()))
        .when(is_active, |s| {
            s.child(ui::pill(crate::ui::i18n::tr("当前使用", "In use"), theme::GREEN_50, theme::GREEN_INK))
        })
        .when(!is_active, |s| {
            s.child(ui::pill(crate::ui::i18n::tr("未启用", "Not active"), theme::SURFACE_SOFT, theme::INK_3))
        })
        .child(div().flex_1())
        .child(
            ui::btn_outline(
                "model-set-active",
                if is_active {
                    crate::ui::i18n::tr("当前模型", "Current model")
                } else {
                    crate::ui::i18n::tr("设为当前模型", "Set as current model")
                },
            )
            .h(px(28.))
            .on_click(cx.listener(|this, _, _, cx| {
                let id = this.settings_model_selected.clone();
                this.set_active_model_config(&id, cx);
            })),
        )
        .child(
            ui::btn_ghost("model-delete", crate::ui::i18n::tr("删除", "Delete"))
                .h(px(28.))
                .text_color(c(theme::RED_INK))
                .on_click(cx.listener(|this, _, window, cx| {
                    let id = this.settings_model_selected.clone();
                    this.delete_model_config(&id, window, cx);
                })),
        );

    ui::card()
        .p(px(15.))
        .flex_1()
        .min_w_0()
        .child(
            v_flex()
                .w_full()
                .gap(px(10.))
                .child(header)
                .child(ui::hline(theme::LINE_SOFT))
                .child(form),
        )
        .into_any_element()
}

fn simple_card(
    title: &'static str,
    sub: Option<&'static str>,
    rows: Vec<(&'static str, String, bool)>,
) -> AnyElement {
    let mut card = ui::card().p(px(15.)).child(
        v_flex()
            .w_full()
            .gap(px(8.))
            .child(card_header(title, None))
            .children(sub.map(|s| ui::t(s, 11., theme::INK_3))),
    );
    let mut body = v_flex().w_full().gap(px(0.)).pt(px(4.));
    for (label, value, mono) in rows {
        let rendered = if mono {
            value_mono(value, 11.)
        } else {
            value_text(value)
        };
        body = body.child(key_row(label, rendered));
    }
    card = card.child(body);
    card.into_any_element()
}

// -------------------------------------------------------------------------
// Appearance & language
// -------------------------------------------------------------------------

fn appearance_card(app: &App, _window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    use crate::ui::i18n::tr;

    fn option_pill(
        id: (&'static str, usize),
        label: &'static str,
        active: bool,
        cx: &mut Context<App>,
        action: fn(&mut App, &mut Window, &mut Context<App>),
    ) -> Stateful<Div> {
        div()
            .id(id)
            .h(px(30.))
            .px(px(14.))
            .rounded(px(8.))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .cursor_pointer()
            .border_1()
            .border_color(c(if active { theme::BRAND } else { theme::LINE }))
            .bg(c(if active { theme::BRAND_50 } else { theme::SURFACE }))
            .text_size(px(12.))
            .line_height(relative(1.))
            .font_weight(ui::ui_medium())
            .text_color(c(if active { theme::BRAND_600 } else { theme::INK_2 }))
            .when(active, |s| s.child(ui::dot(theme::BRAND)))
            .child(label)
            .on_click(cx.listener(move |this, _, window, cx| action(this, window, cx)))
    }

    let mut theme_row = h_flex().gap(px(8.));
    for (index, mode) in ThemeMode::ALL.into_iter().enumerate() {
        theme_row = theme_row.child(option_pill(
            ("settings-theme-option", index),
            mode.label(),
            app.shown_theme() == mode,
            cx,
            match mode {
                ThemeMode::Light => |this, window, cx| this.set_theme(ThemeMode::Light, window, cx),
                ThemeMode::Dark => |this, window, cx| this.set_theme(ThemeMode::Dark, window, cx),
                ThemeMode::DeepBlue => {
                    |this, window, cx| this.set_theme(ThemeMode::DeepBlue, window, cx)
                }
                ThemeMode::Green => {
                    |this, window, cx| this.set_theme(ThemeMode::Green, window, cx)
                }
                ThemeMode::System => {
                    |this, window, cx| this.set_theme(ThemeMode::System, window, cx)
                }
            },
        ));
    }
    let mut lang_row = h_flex().gap(px(8.));
    for (index, language) in Language::ALL.into_iter().enumerate() {
        lang_row = lang_row.child(option_pill(
            ("settings-language-option", index),
            language.native_name(),
            app.prefs.language == language,
            cx,
            match language {
                Language::Zh => |this, window, cx| this.set_language(Language::Zh, window, cx),
                Language::En => |this, window, cx| this.set_language(Language::En, window, cx),
            },
        ));
    }

    ui::card()
        .p(px(15.))
        .child(
            v_flex()
                .w_full()
                .gap(px(12.))
                .child(card_header(
                    tr("外观与语言", "Appearance & language"),
                    None,
                ))
                .child(
                    key_row(
                        tr("外观", "Theme"),
                        h_flex()
                            .gap(px(8.))
                            .items_center()
                            .child(ui::t(tr("界面配色", "Color theme"), 11., theme::INK_4))
                            .child(theme_row)
                            .into_any_element(),
                    ),
                )
                .child(key_row(
                    tr("界面语言", "Language"),
                    lang_row.into_any_element(),
                ))
                .child(key_row(
                    tr("对话字号", "Chat font size"),
                    h_flex()
                        .gap(px(8.))
                        .items_center()
                        .child(ui::t(tr("对话正文", "Chat body text"), 11., theme::INK_4))
                        .child(chat_font_stepper(app, cx))
                        .into_any_element(),
                ))
                .child(ui::t(
                    tr(
                        "切换后立即生效，并保存到本机 prefs.json。",
                        "Changes take effect immediately and are saved to local prefs.json.",
                    ),
                    10.5,
                    theme::INK_4,
                )),
        )
        .into_any_element()
}

// -------------------------------------------------------------------------
// Global memory
// -------------------------------------------------------------------------

/// Global memory: notes that apply to every project. Stored in the chat store
/// (`ChatStore::global_memory`) and sent to the model with every chat, before
/// the per-project memory.
fn global_memory_card(app: &mut App, _window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    use crate::ui::i18n::tr;

    let input = app.global_memory_input.clone();
    let chars = app.chat.global_memory.chars().count();

    ui::card()
        .p(px(15.))
        .child(
            v_flex()
                .w_full()
                .gap(px(10.))
                .child(card_header(tr("全局记忆", "Global memory"), None))
                .child(ui::t(
                    tr(
                        "对所有项目生效的通用约定或偏好。保存后，新对话会把它一起发给模型；项目详情里的「项目记忆」会追加在这段内容之后。",
                        "Notes and preferences shared by every project. Once saved, new chats send them to the model; the project memory on the project page is appended after this text.",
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
                    h_flex()
                        .w_full()
                        .gap(px(8.))
                        .items_center()
                        .child(ui::t(
                            crate::trf!(
                                "已保存 {chars} 字符",
                                "{chars} characters saved",
                                chars = chars
                            ),
                            10.5,
                            theme::INK_4,
                        ))
                        .child(div().flex_1())
                        .child(
                            ui::btn_primary("global-memory-save", tr("保存", "Save"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.save_global_memory(window, cx)
                                })),
                        ),
                ),
        )
        .into_any_element()
}
