//! V5: developer settings. A 232px navigation splits into 通用 / 开发 / 关于;
//! the default entry shows the overview grid (interface mode, Git, remote
//! Linux, editor & terminal), and each navigation item opens its own card.

use gpui_kit::assets::IconName;
use gpui_kit::component::input::InputState;
use gpui_kit::component::{h_flex, v_flex, Sizable};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::{Activity, App, DevTab};
use crate::chat;
use crate::prefs::{self, Language, ModelConfig, ReasoningEffort, ThemeMode, UiMode};
use crate::theme;
use crate::ui::{self, c};

const NAV_W: f32 = 232.;

pub fn render(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let _ = window;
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
                    .child(mode_card_view(app, cx))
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
        1 => div()
            .w_full()
            .max_w(px(1000.))
            .child(model_api_view(app, cx))
            .into_any_element(),
        2 => single_column(simple_card(
            crate::i18n::tr("数据与备份", "Data & backup"),
            Some(crate::i18n::tr("应用、对话与配置都保存在本机。", "Apps, chats and settings are all stored locally.")),
            vec![
                (
                    crate::i18n::tr("数据目录", "Data directory"),
                    prefs::config_dir().display().to_string(),
                    true,
                ),
                (crate::i18n::tr("应用与对话", "Apps & chats"), crate::i18n::tr("本地数据 · 未上传", "Local data · not uploaded").to_string(), false),
                (crate::i18n::tr("备份策略", "Backup policy"), crate::i18n::tr("手动导出", "Manual export").to_string(), false),
            ],
        )),
        3 => single_column(git_card_view(app, cx)),
        4 => single_column(remote_card_view(app, cx)),
        5 => single_column(editor_card_view(app, cx)),
        6 => single_column(simple_card(
            crate::i18n::tr("版本与更新", "Version & updates"),
            Some(crate::i18n::tr("当前版本 1.1.0，已是最新版本。", "Current version 1.1.0, up to date.")),
            vec![
                (crate::i18n::tr("当前版本", "Current version"), crate::i18n::tr("1.1.0 · 桌面端", "1.1.0 · Desktop").to_string(), true),
                (crate::i18n::tr("更新通道", "Update channel"), crate::i18n::tr("稳定版", "Stable").to_string(), false),
            ],
        )),
        7 => single_column(appearance_card(app, window, cx)),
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
                .child(crate::i18n::tr("通用", "General")),
        )
        .child(nav_item(
            "settings-nav-mode",
            IconName::LayoutGrid,
            crate::i18n::tr("界面模式", "Interface mode"),
            0,
            None,
            cx,
        ))
        .child(nav_item(
            "settings-nav-api",
            IconName::Sparkles,
            crate::i18n::tr("大模型 API", "Model API"),
            1,
            None,
            cx,
        ))
        .child(nav_item(
            "settings-nav-appearance",
            IconName::Palette,
            crate::i18n::tr("外观与语言", "Appearance & language"),
            7,
            None,
            cx,
        ))
        .child(nav_item(
            "settings-nav-backup",
            IconName::HardDrive,
            crate::i18n::tr("数据与备份", "Data & backup"),
            2,
            None,
            cx,
        ))
        .child(group(crate::i18n::tr("开发", "Development")))
        .child(nav_item(
            "settings-nav-git",
            IconName::GitBranch,
            crate::i18n::tr("Git 与版本控制", "Git & version control"),
            3,
            None,
            cx,
        ))
        .child(nav_item(
            "settings-nav-remote",
            IconName::Server,
            crate::i18n::tr("远程 Linux", "Remote Linux"),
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
            crate::i18n::tr("终端与代码编辑", "Terminal & code editor"),
            5,
            None,
            cx,
        ))
        .child(group(crate::i18n::tr("关于", "About")))
        .child(nav_item(
            "settings-nav-about",
            IconName::Info,
            crate::i18n::tr("版本与更新", "Version & updates"),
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

// -------------------------------------------------------------------------
// Interface mode
// -------------------------------------------------------------------------

fn mode_card_view(app: &App, cx: &mut Context<App>) -> AnyElement {
    let current = app.prefs.mode;

    let normal = mode_card(
        "settings-mode-normal",
        IconName::Sparkles,
        theme::BRAND_50,
        theme::BRAND_600,
        crate::i18n::tr("普通模式", "Normal mode"),
        crate::i18n::tr("对话即入口，大输入框与实时预览，少术语、零配置。", "Chat is the entry point: a large input and live preview, less jargon, zero config."),
        current == UiMode::Normal,
        false,
        cx,
        |this, window, cx| {
            if this.prefs.mode != UiMode::Normal {
                this.set_mode(UiMode::Normal, window, cx);
            }
        },
    );
    let developer = mode_card(
        "settings-mode-developer",
        IconName::Code,
        theme::INK,
        0x93C5FD,
        crate::i18n::tr("开发者模式", "Developer mode"),
        crate::i18n::tr("增加代码与文件、Git 提交推送、远程 Linux 工作区；预览仍在独立窗口运行。", "Adds code and files, Git commit/push and remote Linux workspaces; preview still runs in a detached window."),
        current == UiMode::Developer,
        current == UiMode::Developer,
        cx,
        |this, window, cx| {
            if this.prefs.mode != UiMode::Developer {
                this.set_mode(UiMode::Developer, window, cx);
            }
        },
    );

    ui::card()
        .p(px(15.))
        .child(
            v_flex()
                .w_full()
                .gap(px(10.))
                .child(card_header(crate::i18n::tr("界面模式", "Interface mode"), Some(crate::i18n::tr("桌面端独有", "Desktop only").to_string())))
                .child(ui::t(
                    crate::i18n::tr("切换后立即生效；应用、对话、存储与模型配置完全互通。移动端始终使用普通模式。", "Takes effect immediately; apps, chats, storage and model settings are fully shared. Mobile always uses Normal mode."),
                    11.,
                    theme::INK_3,
                ))
                .child(
                    h_flex()
                        .w_full()
                        .items_stretch()
                        .gap(px(10.))
                        .child(normal)
                        .child(developer),
                )
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(px(7.))
                        .p(px(9.))
                        .rounded(px(8.))
                        .bg(c(theme::SURFACE_SOFT))
                        .border_1()
                        .border_color(c(theme::LINE_SOFT))
                        .child(ui::icon(IconName::Info, 13., theme::INK_3))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(11.))
                                .line_height(relative(1.55))
                                .text_color(c(theme::INK_3))
                                .child(crate::i18n::tr("开发者模式下主窗口仍不内嵌 WebView；只有打开预览或小程序时才启动独立 WebView 窗口，关闭即释放。", "Developer mode still does not embed WebView in the main window; a detached WebView window starts only when opening previews or mini apps and is freed on close.")),
                        ),
                ),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn mode_card(
    id: &'static str,
    icon: IconName,
    icon_bg: u32,
    icon_fg: u32,
    title: &'static str,
    desc: &'static str,
    active: bool,
    current: bool,
    cx: &mut Context<App>,
    on_click: fn(&mut App, &mut Window, &mut Context<App>),
) -> Stateful<Div> {
    let mut title_row = h_flex()
        .gap(px(6.))
        .items_center()
        .flex_wrap()
        .child(ui::tb(title, 11.5, theme::INK, ui::ui_bold()));
    if current {
        title_row = title_row.child(ui::pill(crate::i18n::tr("当前", "Current"), theme::BRAND_50, theme::BRAND_600));
    }

    h_flex()
        .id(id)
        .relative()
        .flex_1()
        .min_w_0()
        .items_start()
        .gap(px(9.))
        .p(px(10.))
        .rounded(px(12.))
        .border(px(1.5))
        .border_color(c(if active { theme::BRAND } else { theme::LINE }))
        .bg(c(if active {
            theme::BRAND_50
        } else {
            theme::SURFACE
        }))
        .cursor_pointer()
        .when(!active, |s| s.hover(|h| h.border_color(c(theme::INK_4))))
        .child(
            div()
                .size(px(30.))
                .rounded(px(9.))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .bg(c(icon_bg))
                .child(ui::icon(icon, 15., icon_fg)),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(3.))
                .pr(px(14.))
                .child(title_row)
                .child(
                    div()
                        .text_size(px(10.))
                        .line_height(relative(1.55))
                        .text_color(c(theme::INK_3))
                        .child(desc),
                ),
        )
        .child(
            div()
                .absolute()
                .top(px(9.))
                .right(px(9.))
                .size(px(14.))
                .rounded(px(999.))
                .border(px(1.5))
                .border_color(c(if active { theme::BRAND } else { theme::LINE }))
                .bg(c(if active {
                    theme::BRAND
                } else {
                    theme::SURFACE
                }))
                .flex()
                .items_center()
                .justify_center()
                .when(active, |s| {
                    s.child(
                        div()
                            .size(px(5.))
                            .rounded(px(999.))
                            .bg(c(theme::SURFACE)),
                    )
                }),
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            on_click(this, window, cx);
        }))
}

// -------------------------------------------------------------------------
// Git & version control
// -------------------------------------------------------------------------

fn git_card_view(app: &App, cx: &mut Context<App>) -> AnyElement {
    let remote = app
        .git
        .remote
        .clone()
        .unwrap_or_else(|| crate::i18n::tr("未配置远程仓库", "Remote not configured").to_string());
    let check_secrets = app.prefs.check_secrets;
    let pull_rebase = app.prefs.pull_rebase;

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
                .child(card_header(crate::i18n::tr("Git 与版本控制", "Git & version control"), Some(crate::i18n::tr("自动保存", "Auto save").to_string())))
                .child(field_row(
                    crate::i18n::tr("提交作者", "Commit author"),
                    &app.settings_author_name,
                    "settings-author-name",
                    170.,
                ))
                .child(field_row(
                    crate::i18n::tr("邮箱", "Email"),
                    &app.settings_author_email,
                    "settings-author-email",
                    170.,
                ))
                .child(field_row(
                    crate::i18n::tr("默认分支", "Default branch"),
                    &app.settings_branch,
                    "settings-branch",
                    120.,
                ))
                .child(key_row(
                    crate::i18n::tr("远程仓库", "Remote repository"),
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
                                        .child(crate::i18n::tr("提交前检查密码 / 密钥 / 本地路径泄漏", "Check for password / key / local path leaks before commit")),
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
                                        .child(crate::i18n::tr("推送前自动拉取并变基到最新", "Pull and rebase onto latest before pushing")),
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_pull_rebase(cx);
                                })),
                        )
                        .child(
                            h_flex()
                                .w_full()
                                .items_start()
                                .gap(px(8.))
                                .child(check_box(true))
                                .child(
                                    div()
                                        .flex_1()
                                        .text_size(px(11.))
                                        .line_height(relative(1.5))
                                        .text_color(c(theme::INK_2))
                                        .child(crate::i18n::tr("用 AI 根据变更生成提交信息建议", "Use AI to suggest a commit message from changes")),
                                ),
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
            crate::i18n::tr("主机", "Hosts"),
            value_text(crate::i18n::tr("尚未添加主机", "No hosts added yet")),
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
                        .child(crate::i18n::tr("可用", "Available")),
                )
                .into_any_element()
        } else {
            ui::pill(crate::i18n::tr("空闲", "Idle"), theme::SURFACE_SOFT, theme::INK_3).into_any_element()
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
                    this.activity = Activity::Remote;
                    this.remote_select_host(Some(name_for_click.clone()), window, cx);
                })),
        );
    }

    rows = rows
        .child(key_row(
            crate::i18n::tr("SSH 密钥", "SSH key"),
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
                .child(card_header(crate::i18n::tr("远程 Linux", "Remote Linux"), hint))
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
                            ui::btn_outline("settings-manage-hosts", crate::i18n::tr("管理主机", "Manage hosts"))
                                .child(ui::icon(IconName::Server, 13., theme::INK_2))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.dev_tab = DevTab::Remote;
                                    this.activity = Activity::Remote;
                                    this.remote_select_host(first_host.clone(), window, cx);
                                })),
                        )
                        .child(
                            ui::btn_ghost("settings-add-host", crate::i18n::tr("添加主机", "Add host"))
                                .child(ui::icon(IconName::Plus, 13., theme::INK_3))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.dev_tab = DevTab::Remote;
                                    this.activity = Activity::Remote;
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

fn step_pref(app: &mut App, kind: u8, delta: f32, cx: &mut Context<App>) {
    if kind == 0 {
        app.step_font_size(delta, cx);
    } else {
        app.step_line_height(delta, cx);
    }
}

fn stepper(
    dec_id: &'static str,
    inc_id: &'static str,
    value: String,
    kind: u8,
    cx: &mut Context<App>,
) -> AnyElement {
    let minus = div()
        .id(dec_id)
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
        .child("−")
        .on_click(cx.listener(move |this, _, _, cx| {
            step_pref(this, kind, if kind == 0 { -1.0 } else { -0.1 }, cx);
        }));
    let plus = div()
        .id(inc_id)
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
        .child("+")
        .on_click(cx.listener(move |this, _, _, cx| {
            step_pref(this, kind, if kind == 0 { 1.0 } else { 0.1 }, cx);
        }));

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

fn editor_card_view(app: &App, cx: &mut Context<App>) -> AnyElement {
    let font_label = format!("{:.0} px", app.prefs.code_font_size);
    let lh_label = format!("{:.1}", app.prefs.terminal_line_height);
    let auto_save = app.prefs.auto_save;
    let show_indent = app.prefs.show_indent;
    let shell = app.prefs.shell.clone();

    let auto_save_pill = toggle_pill(
        "settings-auto-save",
        if auto_save {
            crate::i18n::tr("已开启", "On").to_string()
        } else {
            crate::i18n::tr("已关闭", "Off").to_string()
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
                    crate::i18n::tr("显示空格: 2", "Spaces: 2")
                } else {
                    crate::i18n::tr("隐藏缩进提示", "Hide indent guides")
                }),
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.toggle_show_indent(cx);
        }));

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
                .child(card_header(crate::i18n::tr("终端与代码编辑", "Terminal & code editor"), Some(crate::i18n::tr("自动保存", "Auto save").to_string())))
                .child(key_row(
                    crate::i18n::tr("代码字体", "Code font"),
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
                    crate::i18n::tr("终端行高", "Terminal line height"),
                    stepper(
                        "settings-lh-dec",
                        "settings-lh-inc",
                        lh_label,
                        1,
                        cx,
                    ),
                ))
                .child(key_row(
                    crate::i18n::tr("自动保存", "Auto save"),
                    auto_save_pill.into_any_element(),
                ))
                .child(key_row(
                    crate::i18n::tr("默认终端 Shell", "Default terminal shell"),
                    shell_btn.into_any_element(),
                ))
                .child(key_row(
                    crate::i18n::tr("文件图标与缩进提示", "File icons and indent guides"),
                    indent_pill.into_any_element(),
                )),
        )
        .into_any_element()
}

// -------------------------------------------------------------------------
// Simple info cards (API / backup / update)
// -------------------------------------------------------------------------

// -------------------------------------------------------------------------
// Model API configuration (add / edit / fetch model list / test connection)
// -------------------------------------------------------------------------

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
                .child(crate::i18n::tr("还没有模型配置，点击上方按钮新增。", "No model configuration yet; click the button above to add one.")),
        );
    }
    for (index, model) in models.iter().enumerate() {
        let model_id = model.id.clone();
        let selected = selected_id == model.id;
        let is_active = active_id.as_deref() == Some(model.id.as_str());
        let display_name = if model.name.trim().is_empty() {
            crate::i18n::tr("未命名模型", "Untitled model").to_string()
        } else {
            model.name.clone()
        };
        let provider = if model.provider.trim().is_empty() {
            crate::i18n::tr("OpenAI 兼容", "OpenAI compatible").to_string()
        } else {
            model.provider.trim().to_string()
        };
        let model_label = if model.model.trim().is_empty() {
            crate::i18n::tr("未选择模型", "No model selected").to_string()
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
                            s.child(ui::pill(crate::i18n::tr("当前", "Current"), theme::GREEN_50, theme::GREEN_INK))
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
                    crate::i18n::tr("模型列表", "Models"),
                    Some(crate::trf!("{} 个配置", "{} configurations", models.len())),
                ))
                .child(
                    ui::btn_outline("model-add", crate::i18n::tr("新增模型", "Add model"))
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
                        crate::i18n::tr("新增一个模型配置后，即可获取模型列表并测试连接。", "Add a model configuration to fetch the model list and test the connection."),
                        11.5,
                        theme::INK_3,
                    ))
                    .child(
                        ui::btn_primary("model-add-empty", crate::i18n::tr("新增模型", "Add model")).on_click(cx.listener(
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
) -> AnyElement {
    div()
        .id(id)
        .w_full()
        .px(px(9.))
        .py(px(6.))
        .rounded(px(7.))
        .bg(c(bg))
        .text_size(px(11.))
        .line_height(relative(1.4))
        .text_color(c(fg))
        .child(text.into())
        .into_any_element()
}

fn model_status_view(result: &Result<String, String>) -> AnyElement {
    match result {
        Ok(msg) => status_banner(
            msg.clone(),
            theme::GREEN_50,
            theme::GREEN_INK,
            "model-status-ok",
        ),
        Err(msg) => status_banner(
            crate::trf!("请求失败：{msg}", "Request failed: {msg}"),
            theme::RED_50,
            theme::RED_INK,
            "model-status-err",
        ),
    }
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
            crate::i18n::tr("获取中…", "Fetching…")
        } else {
            crate::i18n::tr("获取模型列表", "Fetch models")
        },
    )
    .h(px(32.))
    .flex_shrink_0()
    .child(ui::icon(IconName::Sparkles, 12., theme::INK_3))
    .on_click(cx.listener(|this, _, _, cx| this.fetch_model_list(cx)));

    let test_btn = ui::btn_outline(
        "model-test",
        if app.settings_model_testing {
            crate::i18n::tr("测试中…", "Testing…")
        } else {
            crate::i18n::tr("测试连接", "Test connection")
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
            crate::i18n::tr("配置名称", "Config name"),
            Some(crate::i18n::tr("用于区分不同模型配置", "Used to distinguish model configurations").to_string()),
            &app.settings_model_name,
            "model-name",
        ))
        .child(model_input_row(
            crate::i18n::tr("服务提供方", "Provider"),
            Some(crate::i18n::tr("例如 DeepSeek / OpenAI / 通义千问", "e.g. DeepSeek / OpenAI / Qwen").to_string()),
            &app.settings_model_provider,
            "model-provider",
        ))
        .child(model_input_row(
            crate::i18n::tr("API 地址", "API base URL"),
            Some(crate::i18n::tr("OpenAI 兼容接口，末尾无需写 /chat/completions", "OpenAI-compatible endpoint; no need to append /chat/completions").to_string()),
            &app.settings_model_base_url,
            "model-base-url",
        ))
        .child(model_input_row(
            "API Key",
            Some(crate::credentials::storage_hint()),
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
                        .child(ui::eyebrow(crate::i18n::tr("模型", "Model"), theme::INK_3))
                        .child(ui::t(
                            crate::i18n::tr("支持从服务端获取模型列表后选择", "Fetch the model list from the provider and choose from it"),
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
        ));
    }
    if app.settings_model_fetching {
        form = form.child(status_banner(
            crate::i18n::tr("正在获取模型列表…", "Fetching model list…"),
            theme::BRAND_50,
            theme::BRAND_600,
            "model-fetch-pending",
        ));
    }
    if let Some(status) = &app.settings_model_fetch_status {
        form = form.child(model_status_view(status));
    }
    if app.settings_model_testing {
        form = form.child(status_banner(
            crate::i18n::tr("正在测试连接…", "Testing connection…"),
            theme::BRAND_50,
            theme::BRAND_600,
            "model-test-pending",
        ));
    }
    if let Some(status) = &app.settings_model_test_status {
        form = form.child(model_status_view(status));
    }

    if !app.settings_model_list.is_empty() {
        let current_model = app.settings_model_model.read(cx).value().trim().to_string();
        let mut grid = h_flex().w_full().flex_wrap().gap(px(5.));
        for (index, id) in app.settings_model_list.iter().enumerate() {
            let id_click = id.clone();
            let active = id.as_str() == current_model;
            grid = grid.child(
                div()
                    .id(("model-pick", index))
                    .h(px(24.))
                    .px(px(8.))
                    .rounded(px(999.))
                    .border_1()
                    .border_color(c(if active {
                        theme::BRAND
                    } else {
                        theme::LINE
                    }))
                    .bg(c(if active {
                        theme::BRAND_50
                    } else {
                        theme::SURFACE
                    }))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .hover(|s| s.border_color(c(theme::BRAND_600)))
                    .text_size(px(10.5))
                    .line_height(relative(1.))
                    .text_color(c(if active {
                        theme::BRAND_600
                    } else {
                        theme::INK_2
                    }))
                    .child(id.clone())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.choose_fetched_model(&id_click, window, cx);
                    })),
            );
        }
        form = form.child(
            v_flex()
                .w_full()
                .gap(px(4.))
                .child(ui::eyebrow(
                    crate::trf!("可用模型（{}）", "Available models ({})", app.settings_model_list.len()),
                    theme::INK_3,
                ))
                .child(
                    div()
                        .id("model-fetch-scroll")
                        .w_full()
                        .max_h(px(132.))
                        .overflow_y_scroll()
                        .child(grid),
                ),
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
                    .child(ui::eyebrow(crate::i18n::tr("上下文大小", "Context size"), theme::INK_3))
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
                crate::i18n::tr("用于估算对话的上下文占用；后续将基于该大小实现上下文压缩。", "Used to estimate chat context usage; context compression will build on this size later."),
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
            .child(ui::eyebrow(crate::i18n::tr("思考强度", "Reasoning effort"), theme::INK_3))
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
                    crate::i18n::tr("支持图片理解", "Vision enabled")
                } else {
                    crate::i18n::tr("未开启", "Disabled")
                }),
        )
        .on_click(cx.listener(|this, _, _, cx| this.toggle_model_vision(cx)));
    form = form.child(
        v_flex()
            .w_full()
            .gap(px(5.))
            .child(ui::eyebrow(crate::i18n::tr("图片理解（Vision）", "Vision"), theme::INK_3))
            .child(
                h_flex()
                    .w_full()
                    .gap(px(8.))
                    .items_center()
                    .child(vision_pill)
                    .child(ui::t(crate::i18n::tr("开启后该模型可接收图片输入", "When enabled, this model can accept image input"), 10., theme::INK_4)),
            ),
    );

    let header = h_flex()
        .w_full()
        .gap(px(7.))
        .items_center()
        .child(ui::tb(crate::i18n::tr("模型配置", "Model configuration"), 13., theme::INK, ui::ui_bold()))
        .when(is_active, |s| {
            s.child(ui::pill(crate::i18n::tr("当前使用", "In use"), theme::GREEN_50, theme::GREEN_INK))
        })
        .when(!is_active, |s| {
            s.child(ui::pill(crate::i18n::tr("未启用", "Not active"), theme::SURFACE_SOFT, theme::INK_3))
        })
        .child(div().flex_1())
        .child(
            ui::btn_outline(
                "model-set-active",
                if is_active {
                    crate::i18n::tr("当前模型", "Current model")
                } else {
                    crate::i18n::tr("设为当前模型", "Set as current model")
                },
            )
            .h(px(28.))
            .on_click(cx.listener(|this, _, _, cx| {
                let id = this.settings_model_selected.clone();
                this.set_active_model_config(&id, cx);
            })),
        )
        .child(
            ui::btn_ghost("model-delete", crate::i18n::tr("删除", "Delete"))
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
    use crate::i18n::tr;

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
            app.prefs.theme == mode,
            cx,
            match mode {
                ThemeMode::Light => |this, window, cx| this.set_theme(ThemeMode::Light, window, cx),
                ThemeMode::Dark => |this, window, cx| this.set_theme(ThemeMode::Dark, window, cx),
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
