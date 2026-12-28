//! Normal mode shell and the E1 "设置 · 关于与高级" page with the mode-switch
//! confirmation dialog. The top-left titled dropdown is the only mode-switch
//! entry: it switches to developer mode in the same client (with confirmation).

use gpui_kit::assets::IconName;
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::{App, Modal, NormalNav, NormalSettingsTab, Screen};
use crate::chat;
use crate::core::prefs::{Language, ThemeMode};
use crate::ui::theme;
use crate::ui::{self, c};

/// How narrow / wide the navigation sidebar may be dragged. The current width
/// lives in `prefs.normal_sidebar_width`; the default is 236
/// (`core::prefs::Prefs::default`).
const SIDEBAR_MIN_W: f32 = 180.;
const SIDEBAR_MAX_W: f32 = 360.;
const SETTINGS_NAV_W: f32 = 208.;

pub fn render(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let sidebar_w = ui::split::panel_width(
        &app.normal_split,
        0,
        app.prefs
            .normal_sidebar_width
            .clamp(SIDEBAR_MIN_W, SIDEBAR_MAX_W),
        cx,
    );
    if !ui::split::is_resizing(&app.normal_split, cx)
        && (sidebar_w - app.prefs.normal_sidebar_width).abs() > 0.5
    {
        app.prefs.normal_sidebar_width = sidebar_w;
        let _ = crate::core::prefs::save_prefs(&app.prefs);
    }
    let sidebar = normal_sidebar(app, cx);
    let topbar = normal_topbar(app, window, cx);
    let content = match app.normal_nav {
        NormalNav::Settings => normal_settings(app, window, cx),
        other => normal_page(app, other, window, cx),
    };
    // 右侧停靠面板与代码页是同一列、同一份状态：运行调起来的终端面板（以及
    // 预览 / 文件 / Git）在 AI 页也是它，不另起一套。
    let content = crate::views::dev::dock_right_panel(app, window, content, cx);

    div()
        .size_full()
        .bg(c(theme::CANVAS))
        .child(
            h_resizable("normal-root")
                .with_state(&app.normal_split)
                .child(
                    resizable_panel()
                        .size(px(sidebar_w))
                        .size_range(px(SIDEBAR_MIN_W)..px(SIDEBAR_MAX_W))
                        // Keeps the dragged width when the window resizes.
                        .fixed()
                        .child(sidebar),
                )
                .child(resizable_panel().child(
                    v_flex()
                        .size_full()
                        .min_w_0()
                        .child(topbar)
                        .child(
                            div()
                                .flex_1()
                                .min_h_0()
                                .w_full()
                                .overflow_hidden()
                                .child(content),
                        ),
                )),
        )
        .into_any_element()
}

// -------------------------------------------------------------------------
// Sidebar
// -------------------------------------------------------------------------

fn normal_sidebar(app: &mut App, cx: &mut Context<App>) -> AnyElement {
    let nav = app.normal_nav;

    let item = |id: &'static str,
                icon: IconName,
                label: &'static str,
                badge: Option<&'static str>,
                active: bool,
                target: NormalNav,
                cx: &mut Context<App>| {
        let mut row = ui::h_flex()
            .id(id)
            .h(px(34.))
            .px(px(10.))
            .rounded(px(8.))
            .gap(px(9.))
            .items_center()
            .cursor_pointer()
            .text_size(px(13.))
            .text_color(c(if active { theme::BRAND_600 } else { theme::INK_2 }))
            .when(active, |s| s.bg(c(theme::BRAND_50)).font_weight(FontWeight::MEDIUM))
            .when(!active, |s| s.hover(|h| h.bg(c(theme::SURFACE_SOFT))))
            .child(ui::icon(
                icon,
                15.,
                if active { theme::BRAND_600 } else { theme::INK_3 },
            ))
            .child(div().flex_1().min_w_0().child(label));
        if let Some(badge) = badge {
            row = row.child(
                div()
                    .text_size(px(11.))
                    .text_color(c(theme::INK_4))
                    .child(badge.to_string()),
            );
        }
        row.on_click(cx.listener(move |this, _, _, cx| {
            this.normal_nav = target;
            if target == NormalNav::Settings {
                // Keep the last settings tab; default is 关于与高级.
            }
            cx.notify();
        }))
    };

    // Width comes from the surrounding resizable panel (drag handle), not from
    // the sidebar itself.
    let mut sidebar = v_flex()
        .size_full()
        .min_w_0()
        .bg(c(theme::SURFACE))
        .border_r_1()
        .border_color(c(theme::LINE))
        .p(px(14.))
        .gap(px(6.));

    // AI 页没有模式开关：进代码页走右上角的「CODE↗」，这里只留主操作。
    sidebar = sidebar
        .child(
            div()
                .id("normal-new-app")
                .h(px(36.))
                .w_full()
                .rounded(px(9.))
                .bg(c(theme::BRAND))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .cursor_pointer()
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(c(theme::SURFACE))
                .hover(|s| s.bg(c(theme::BRAND_600)))
                .child(ui::icon(IconName::Plus, 14., theme::SURFACE))
                .child(crate::ui::i18n::tr("做应用", "Build"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.normal_nav = NormalNav::Generate;
                    cx.notify();
                })),
        )
        .child(div().h(px(6.)))
        .child(div().px(px(4.)).pb(px(2.)).child(ui::eyebrow(crate::ui::i18n::tr("开始", "Start"), theme::INK_4)))
        .child(item(
            "normal-nav-generate",
            IconName::MessageSquare,
            crate::ui::i18n::tr("对话生成", "Generate"),
            None,
            nav == NormalNav::Generate,
            NormalNav::Generate,
            cx,
        ))
        .child(item(
            "normal-nav-apps",
            IconName::LayoutDashboard,
            crate::ui::i18n::tr("我的应用", "My Apps"),
            Some("4"),
            nav == NormalNav::Apps,
            NormalNav::Apps,
            cx,
        ))
        .child(item(
            "normal-nav-team",
            IconName::Users,
            crate::ui::i18n::tr("AI 团队", "AI Team"),
            Some("6"),
            nav == NormalNav::Team,
            NormalNav::Team,
            cx,
        ))
        .child(item(
            "normal-nav-market",
            IconName::Store,
            crate::ui::i18n::tr("应用市场", "Marketplace"),
            None,
            nav == NormalNav::Market,
            NormalNav::Market,
            cx,
        ))
        .child(div().h(px(6.)))
        .child(div().px(px(4.)).pb(px(2.)).child(ui::eyebrow(crate::ui::i18n::tr("其他", "Other"), theme::INK_4)))
        .child(item(
            "normal-nav-settings",
            IconName::Settings,
            crate::ui::i18n::tr("设置", "Settings"),
            None,
            nav == NormalNav::Settings,
            NormalNav::Settings,
            cx,
        ))
        .child(item(
            "normal-nav-help",
            IconName::CircleQuestionMark,
            crate::ui::i18n::tr("帮助与反馈", "Help & Feedback"),
            None,
            nav == NormalNav::Help,
            NormalNav::Help,
            cx,
        ))
        .child(div().flex_1());

    // Quota card.
    sidebar = sidebar.child(
        ui::card()
            .p(px(12.))
            .mb(px(8.))
            .child(
                ui::h_flex()
                    .justify_between()
                    .items_center()
                    .mb(px(6.))
                    .child(ui::tb(crate::ui::i18n::tr("本月 AI 调用", "AI calls this month"), 12., theme::INK_2, ui::ui_medium()))
                    .child(ui::t("68%", 12., theme::BRAND_600).font_weight(ui::ui_semibold())),
            )
            .child(
                div()
                    .h(px(6.))
                    .w_full()
                    .rounded(px(999.))
                    .bg(c(theme::LINE_SOFT))
                    .child(
                        div()
                            .h(px(6.))
                            .w(px(140.))
                            .rounded(px(999.))
                            .bg(c(theme::BRAND)),
                    ),
            )
            .child(
                div()
                    .mt(px(6.))
                    .child(ui::t(crate::ui::i18n::tr("已用 1,360 次 / 2,000 次", "1,360 of 2,000 used"), 11., theme::INK_4)),
            ),
    );

    // 侧边工具（文件 / 终端 / Git）：与代码页对话侧栏是同一排按钮、同一列右侧面板，
    // 运行调起来的终端面板在这里也点得开、收得起。
    sidebar = sidebar.child(crate::views::dev::solo_sidebar_tools(app, cx));

    // User row.
    sidebar = sidebar.child(
        ui::h_flex()
            .gap(px(9.))
            .items_center()
            .px(px(2.))
            .child(ui::avatar(crate::ui::i18n::tr("陈", "C"), 30., theme::BRAND_50, theme::BRAND_600))
            .child(
                v_flex()
                    .gap(px(1.))
                    .child(ui::tb(crate::ui::i18n::tr("陈默", "Chen Mo"), 12., theme::INK, ui::ui_medium()))
                    .child(ui::t(crate::ui::i18n::tr("对话 · 本地数据", "Chat · local data"), 11., theme::INK_4)),
            ),
    );

    sidebar.into_any_element()
}

// -------------------------------------------------------------------------
// Top bar
// -------------------------------------------------------------------------

fn normal_topbar(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let crumb = match app.normal_nav {
        NormalNav::Settings => crate::trf!("设置 / {}", "Settings / {}", settings_tab_label(app.normal_settings_tab)),
        NormalNav::Generate => crate::ui::i18n::tr("开始 / 对话生成", "Start / Generate").to_string(),
        NormalNav::Apps => crate::ui::i18n::tr("开始 / 我的应用", "Start / My Apps").to_string(),
        NormalNav::Team => crate::ui::i18n::tr("开始 / AI 团队", "Start / AI Team").to_string(),
        NormalNav::Market => crate::ui::i18n::tr("开始 / 应用市场", "Start / Marketplace").to_string(),
        NormalNav::Help => crate::ui::i18n::tr("其他 / 帮助与反馈", "Other / Help & Feedback").to_string(),
    };

    // 「运行」入口不限开发者模式：普通模式的对话界面（「对话生成」页）也显示，
    // 与开发者模式共用同一个组件与同一份状态。其它页（我的应用 / 设置…）不显示。
    let show_run = app.normal_nav == NormalNav::Generate;
    let run_chip = if show_run {
        crate::views::run_panel::running_chip(app, cx)
    } else {
        None
    };
    let run_button = if show_run {
        Some(crate::views::run_panel::top_button(app.run_menu_open, cx))
    } else {
        None
    };

    // 设置里开了「调试模式」才有：点一下在界面上选控件（「选择元素」），与代码页顶栏
    // 是同一枚按钮、同一份拾取状态。AI 页（普通模式的顶栏）在任何子页面都放它。
    let select_element = if app.prefs.debug_mode {
        let picking = app.app_element_picking(window, cx);
        Some(crate::views::dev::select_element_button(picking, cx))
    } else {
        None
    };

    ui::h_flex()
        .h(px(52.))
        .w_full()
        .flex_shrink_0()
        .px(px(20.))
        .gap(px(10.))
        .items_center()
        .bg(c(theme::SURFACE))
        .border_b_1()
        .border_color(c(theme::LINE))
        .child(ui::tb(crumb, 13., theme::INK, ui::ui_medium()))
        .child(div().flex_1())
        .child(
            div()
                .w(px(224.))
                .flex()
                .items_center()
                .gap(px(6.))
                .pl(px(8.))
                .h(px(30.))
                .rounded(px(8.))
                .bg(c(theme::SURFACE_SOFT))
                .border_1()
                .border_color(c(theme::LINE))
                .child(ui::icon(IconName::Search, 13., theme::INK_4))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            gpui_kit::component::input::Input::new(&app.normal_search)
                                .id("normal-search")
                                .appearance(false)
                                .bordered(false)
                                .h(px(28.))
                                .w_full()
                                .px(px(2.))
                                .text_size(px(12.))
                                .text_color(c(theme::INK_2)),
                        ),
                )
                .child(
                    div()
                        .pr(px(8.))
                        .text_size(px(11.))
                        .text_color(c(theme::INK_4))
                        .child("⌘K"),
                ),
        )
        .children(run_chip)
        .children(run_button)
        .children(select_element)
        .child(
            ui::icon_btn(
                "normal-bell",
                IconName::Bell,
                theme::INK_3,
                theme::SURFACE_SOFT,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.normal_notice = Some(crate::ui::i18n::tr("暂无新通知", "No new notifications").to_string());
                cx.notify();
            })),
        )
        // 右上角外观切换（浅色 / 深色 / 深蓝色 / 跟随系统）：任何普通模式页面都能直接切。
        .child(crate::views::theme_menu::top_button(app, cx))
        .child(ui::avatar(crate::ui::i18n::tr("陈", "C"), 30., theme::BRAND, theme::SURFACE))
        // 右上角「CODE↗」：进代码页（SOLO / IDE 在那边的左上角切）。
        .child(crate::views::dev::jump_button(
            "jump-code",
            IconName::Code,
            "CODE",
            cx,
            Box::new(|this, window, cx| this.open_code_page(window, cx)),
        ))
        .into_any_element()
}

fn settings_tab_label(tab: NormalSettingsTab) -> &'static str {
    match tab {
        NormalSettingsTab::About => crate::ui::i18n::tr("关于与高级", "About & Advanced"),
        NormalSettingsTab::Api => crate::ui::i18n::tr("大模型 API", "Model API"),
        NormalSettingsTab::Appearance => crate::ui::i18n::tr("外观与语言", "Appearance & language"),
        NormalSettingsTab::Backup => crate::ui::i18n::tr("数据与备份", "Data & backup"),
        NormalSettingsTab::Update => crate::ui::i18n::tr("版本与更新", "Version & updates"),
        NormalSettingsTab::Help => crate::ui::i18n::tr("帮助与反馈", "Help & Feedback"),
        NormalSettingsTab::Connectors => crate::ui::i18n::tr("连接器", "Connectors"),
        NormalSettingsTab::Agents => crate::ui::i18n::tr("智能体", "Agents"),
    }
}

// -------------------------------------------------------------------------
// Settings (E1 for 关于与高级)
// -------------------------------------------------------------------------

fn normal_settings(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    // Left settings navigation (208px).
    let tab = app.normal_settings_tab;
    let nav_item = |id: &'static str,
                    icon: IconName,
                    label: &'static str,
                    active: bool,
                    target: NormalSettingsTab,
                    cx: &mut Context<App>| {
        ui::h_flex()
            .id(id)
            .h(px(32.))
            .px(px(10.))
            .rounded(px(8.))
            .gap(px(8.))
            .items_center()
            .cursor_pointer()
            .text_size(px(12.))
            .text_color(c(if active { theme::INK } else { theme::INK_3 }))
            .when(active, |s| s.bg(c(theme::SURFACE_SOFT)).font_weight(FontWeight::MEDIUM))
            .when(!active, |s| s.hover(|h| h.bg(c(theme::SURFACE_SOFT))))
            .child(ui::icon(icon, 14., if active { theme::INK_2 } else { theme::INK_4 }))
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.normal_settings_tab = target;
                cx.notify();
            }))
    };

    let settings_nav = v_flex()
        .w(px(SETTINGS_NAV_W))
        .h_full()
        .flex_shrink_0()
        .bg(c(theme::SURFACE))
        .border_r_1()
        .border_color(c(theme::LINE))
        .p(px(12.))
        .gap(px(2.))
        .child(div().px(px(8.)).py(px(6.)).child(ui::eyebrow(crate::ui::i18n::tr("通用", "General"), theme::INK_4)))
        .child(nav_item(
            "normal-settings-api",
            IconName::KeyRound,
            crate::ui::i18n::tr("大模型 API", "Model API"),
            tab == NormalSettingsTab::Api,
            NormalSettingsTab::Api,
            cx,
        ))
        .child(nav_item(
            "normal-settings-connectors",
            IconName::Plug,
            crate::ui::i18n::tr("连接器", "Connectors"),
            tab == NormalSettingsTab::Connectors,
            NormalSettingsTab::Connectors,
            cx,
        ))
        .child(nav_item(
            "normal-settings-agents",
            IconName::Bot,
            crate::ui::i18n::tr("智能体", "Agents"),
            tab == NormalSettingsTab::Agents,
            NormalSettingsTab::Agents,
            cx,
        ))
        .child(nav_item(
            "normal-settings-appearance",
            IconName::Palette,
            crate::ui::i18n::tr("外观与语言", "Appearance & language"),
            tab == NormalSettingsTab::Appearance,
            NormalSettingsTab::Appearance,
            cx,
        ))
        .child(nav_item(
            "normal-settings-backup",
            IconName::HardDrive,
            crate::ui::i18n::tr("数据与备份", "Data & backup"),
            tab == NormalSettingsTab::Backup,
            NormalSettingsTab::Backup,
            cx,
        ))
        .child(div().px(px(8.)).py(px(6.)).mt(px(6.)).child(ui::eyebrow(crate::ui::i18n::tr("关于", "About"), theme::INK_4)))
        .child(nav_item(
            "normal-settings-about",
            IconName::Info,
            crate::ui::i18n::tr("关于与高级", "About & Advanced"),
            tab == NormalSettingsTab::About,
            NormalSettingsTab::About,
            cx,
        ))
        .child(nav_item(
            "normal-settings-update",
            IconName::RefreshCw,
            crate::ui::i18n::tr("版本与更新", "Version & updates"),
            tab == NormalSettingsTab::Update,
            NormalSettingsTab::Update,
            cx,
        ))
        .child(nav_item(
            "normal-settings-help",
            IconName::CircleQuestionMark,
            crate::ui::i18n::tr("帮助与反馈", "Help & Feedback"),
            tab == NormalSettingsTab::Help,
            NormalSettingsTab::Help,
            cx,
        ));

    let body = match tab {
        NormalSettingsTab::About => about_and_advanced(app, window, cx),
        NormalSettingsTab::Api => simple_settings_card(
            crate::ui::i18n::tr("大模型 API", "Model API"),
            crate::ui::i18n::tr("应用与对话使用的本地模型配置。", "Local model configuration used by apps and chats."),
            &[
                (crate::ui::i18n::tr("服务提供方", "Provider"), "DeepSeek", false),
                (crate::ui::i18n::tr("模型", "Model"), "deepseek-chat", true),
                ("API Key", crate::ui::i18n::tr("已配置 · 仅保存在本机", "Configured · stored locally only"), false),
            ],
        ),
        NormalSettingsTab::Appearance => appearance_settings(app, window, cx),
        NormalSettingsTab::Backup => simple_settings_card(
            crate::ui::i18n::tr("数据与备份", "Data & backup"),
            crate::ui::i18n::tr("应用、对话与配置都保存在本机。", "Apps, chats and settings are all stored locally."),
            &[
                (crate::ui::i18n::tr("数据目录", "Data directory"), "~/Library/Application Support/aiapp", true),
                (crate::ui::i18n::tr("应用与对话", "Apps & chats"), crate::ui::i18n::tr("本地数据 · 未上传", "Local data · not uploaded"), false),
                (crate::ui::i18n::tr("备份策略", "Backup policy"), crate::ui::i18n::tr("手动导出", "Manual export"), false),
            ],
        ),
        NormalSettingsTab::Update => simple_settings_card(
            crate::ui::i18n::tr("版本与更新", "Version & updates"),
            crate::ui::i18n::tr("当前版本 1.2.0，已是最新版本。", "Current version 1.2.0, up to date."),
            &[(crate::ui::i18n::tr("当前版本", "Current version"), "1.2.0", true), (crate::ui::i18n::tr("更新通道", "Update channel"), crate::ui::i18n::tr("稳定版", "Stable"), false)],
        ),
        NormalSettingsTab::Connectors => crate::views::connectors::connectors_card(app, cx),
        NormalSettingsTab::Agents => crate::views::agents::agents_page(app, cx),
        NormalSettingsTab::Help => simple_settings_card(
            crate::ui::i18n::tr("帮助与反馈", "Help & Feedback"),
            crate::ui::i18n::tr("遇到问题时可以先查看常见问题。", "Check the FAQ first when you run into issues."),
            &[
                (crate::ui::i18n::tr("对话生成没有结果", "Chat generation has no result"), crate::ui::i18n::tr("检查大模型 API 是否已配置", "Check whether the model API is configured"), false),
                (crate::ui::i18n::tr("预览面板打不开", "Preview panel does not open"), crate::ui::i18n::tr("关闭面板后重新点击预览即可按需启动", "Close the panel and click Preview again to start on demand"), false),
                (crate::ui::i18n::tr("反馈方式", "Feedback"), crate::ui::i18n::tr("设置 → 帮助与反馈", "Settings → Help & Feedback"), false),
            ],
        ),
    };

    h_flex()
        .size_full()
        .items_stretch()
        .child(settings_nav)
        .child(
            div()
                .id("normal-settings-scroll")
                .flex_1()
                .min_w_0()
                .h_full()
                .bg(c(theme::CANVAS))
                .overflow_y_scroll()
                .child(
                    v_flex()
                        .w_full()
                        .max_w(px(780.))
                        .p(px(24.))
                        .gap(px(16.))
                        .child(body),
                ),
        )
        .into_any_element()
}

fn about_and_advanced(
    app: &mut App,
    window: &mut Window,
    cx: &mut Context<App>,
) -> AnyElement {
    let about_card = ui::card().child(
        v_flex()
            .p(px(18.))
            .gap(px(12.))
            .child(
                ui::h_flex()
                    .gap(px(12.))
                    .items_center()
                    .child(ui::brand_mark(42., theme::BRAND, theme::SURFACE))
                    .child(
                        v_flex()
                            .gap(px(2.))
                            .child(ui::tb(
                                crate::ui::i18n::tr("aiapp 桌面端", "aiapp Desktop"),
                                15.,
                                theme::INK,
                                ui::ui_semibold(),
                            ))
                            .child(ui::t(
                                crate::ui::i18n::tr("版本 1.2.0 · 说一句话，生成一个能用的应用", "Version 1.2.0 · Say a sentence, generate a usable app"),
                                12.,
                                theme::INK_3,
                            )),
                    )
                    .child(div().flex_1())
                    .child(ui::pill(crate::ui::i18n::tr("已是最新", "Up to date"), theme::GREEN_50, theme::GREEN_INK))
                    .child(
                        ui::btn_outline("normal-check-update", crate::ui::i18n::tr("检查更新", "Check for updates")).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.normal_notice = Some(crate::ui::i18n::tr("已是最新版本 1.2.0", "Version 1.2.0 is up to date").to_string());
                                cx.notify();
                            },
                        )),
                    ),
            )
            .child(ui::hline(theme::LINE_SOFT))
            .child(about_row(
                crate::ui::i18n::tr("运行方式", "Runtime"),
                crate::ui::i18n::tr("本地数据 · 应用与对话保存在这台电脑", "Local data · apps and chats stay on this computer"),
                false,
            ))
            .child(ui::hline(theme::LINE_SOFT))
            .child(about_row(
                crate::ui::i18n::tr("预览与小程序", "Preview & mini apps"),
                crate::ui::i18n::tr("停靠右侧面板，打开时启动、关闭即释放", "Docks on the right panel; starts on open and frees resources on close"),
                false,
            ))
            .child(ui::hline(theme::LINE_SOFT))
            .child(about_row(
                crate::ui::i18n::tr("数据存放位置", "Data location"),
                "~/Library/Application Support/aiapp",
                true,
            )),
    );

    let mut notice_row = None;
    if let Some(notice) = &app.normal_notice {
        notice_row = Some(
            h_flex()
                .w_full()
                .items_start()
                .gap(px(6.))
                .px(px(10.))
                .py(px(7.))
                .rounded(px(8.))
                .bg(c(theme::BRAND_50))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.))
                        .text_color(c(theme::BRAND_600))
                        .child(notice.clone()),
                )
                .child(crate::chat::live::feedback_copy_chip(
                    "normal-settings-notice-copy",
                    notice.clone(),
                    cx,
                )),
        );
    }

    let advanced_card = ui::card().child(
        v_flex()
            .p(px(18.))
            .gap(px(12.))
            .child(
                ui::h_flex()
                    .gap(px(8.))
                    .items_center()
                    .child(ui::tb(crate::ui::i18n::tr("高级", "Advanced"), 13., theme::INK, ui::ui_semibold()))
                    .child(ui::t(crate::ui::i18n::tr("普通用户无需改动", "No changes needed for regular users"), 11., theme::INK_4)),
            )
            .child(ui::hline(theme::LINE_SOFT))
            .child(
                ui::h_flex()
                    .justify_between()
                    .items_center()
                    .child(
                        v_flex()
                            .gap(px(2.))
                            .child(ui::tb(crate::ui::i18n::tr("运行区内核", "Runtime core"), 13., theme::INK, ui::ui_medium()))
                            .child(ui::t(crate::ui::i18n::tr("预览面板按需创建，关闭即释放", "The preview panel is created on demand and freed on close"), 11., theme::INK_3)),
                    )
                    .child(ui::pill(
                        crate::ui::i18n::tr("按需启动 WebView", "Start WebView on demand"),
                        theme::GREEN_50,
                        theme::GREEN_INK,
                    )),
            )
            .child(ui::hline(theme::LINE_SOFT))
            .child(
                ui::h_flex()
                    .justify_between()
                    .items_center()
                    .child(ui::tb(crate::ui::i18n::tr("诊断日志", "Diagnostic logs"), 13., theme::INK, ui::ui_medium()))
                    .child(
                        div()
                            .id("normal-open-logs")
                            .px(px(8.))
                            .py(px(5.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(c(theme::BRAND_600))
                            .hover(|s| s.bg(c(theme::BRAND_50)))
                            .child(crate::ui::i18n::tr("打开日志文件夹", "Open logs folder"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_logs_folder(cx);
                            })),
                    ),
            )
            .children(notice_row),
    );

    v_flex()
        .gap(px(16.))
        .child(about_card)
        .child(advanced_card)
        .into_any_element()
}

fn appearance_settings(
    app: &App,
    _window: &mut Window,
    cx: &mut Context<App>,
) -> AnyElement {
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
            .gap(px(6.))
            .cursor_pointer()
            .border_1()
            .border_color(c(if active { theme::BRAND } else { theme::LINE }))
            .bg(c(if active { theme::BRAND_50 } else { theme::SURFACE }))
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(c(if active { theme::BRAND_600 } else { theme::INK_2 }))
            .when(active, |s| s.child(ui::dot(theme::BRAND)))
            .child(label)
            .on_click(cx.listener(move |this, _, window, cx| action(this, window, cx)))
    }

    let mut theme_row = h_flex().gap(px(8.));
    for (index, mode) in ThemeMode::ALL.into_iter().enumerate() {
        theme_row = theme_row.child(option_pill(
            ("normal-theme-option", index),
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
            ("normal-language-option", index),
            language.native_name(),
            app.prefs.language == language,
            cx,
            match language {
                Language::Zh => |this, window, cx| this.set_language(Language::Zh, window, cx),
                Language::En => |this, window, cx| this.set_language(Language::En, window, cx),
            },
        ));
    }

    v_flex()
        .w_full()
        .gap(px(16.))
        .child(
            ui::card().child(
                v_flex()
                    .p(px(18.))
                    .gap(px(12.))
                    .child(ui::tb(crate::ui::i18n::tr("外观与语言", "Appearance & language"), 14., theme::INK, ui::ui_semibold()))
                    .child(ui::t(crate::ui::i18n::tr("调整界面的显示方式。", "Adjust how the interface is displayed."), 12., theme::INK_3))
                    .child(ui::hline(theme::LINE_SOFT))
                    .child(
                        ui::h_flex()
                            .justify_between()
                            .items_center()
                            .gap(px(16.))
                            .child(ui::t(crate::ui::i18n::tr("外观", "Theme"), 12., theme::INK_3))
                            .child(theme_row),
                    )
                    .child(ui::hline(theme::LINE_SOFT))
                    .child(
                        ui::h_flex()
                            .justify_between()
                            .items_center()
                            .gap(px(16.))
                            .child(ui::t(crate::ui::i18n::tr("界面语言", "Language"), 12., theme::INK_3))
                            .child(lang_row),
                    )
                    .child(ui::hline(theme::LINE_SOFT))
                    .child(
                        ui::h_flex()
                            .justify_between()
                            .items_center()
                            .gap(px(16.))
                            .child(ui::t(crate::ui::i18n::tr("对话字号", "Chat font size"), 12., theme::INK_3))
                            .child(crate::views::settings::chat_font_stepper(app, cx)),
                    ),
            ),
        )
        // 任务完成提醒（提示音 + 系统通知）：与开发者模式的设置页共用同一张卡片。
        .child(crate::views::settings::task_alert_card(app, cx))
        .into_any_element()
}

fn about_row(label: &'static str, value: &'static str, mono: bool) -> Div {
    ui::h_flex()
        .justify_between()
        .items_center()
        .gap(px(16.))
        .child(ui::t(label, 12., theme::INK_3))
        .child(if mono {
            ui::mono(value, 11.5, theme::INK_2)
        } else {
            ui::t(value, 12., theme::INK_2)
        })
}

fn simple_settings_card(
    title: &'static str,
    subtitle: &'static str,
    rows: &[(&'static str, &'static str, bool)],
) -> AnyElement {
    let mut card = ui::card().child(
        v_flex()
            .p(px(18.))
            .gap(px(10.))
            .child(ui::tb(title, 14., theme::INK, ui::ui_semibold()))
            .child(ui::t(subtitle, 12., theme::INK_3)),
    );
    for (label, value, mono) in rows {
        card = card.child(ui::hline(theme::LINE_SOFT)).child(about_row(label, value, *mono));
    }
    card.into_any_element()
}

// -------------------------------------------------------------------------
// Other normal-mode pages
// -------------------------------------------------------------------------

fn normal_page(
    app: &mut App,
    nav: NormalNav,
    window: &mut Window,
    cx: &mut Context<App>,
) -> AnyElement {
    let body: AnyElement = match nav {
        NormalNav::Generate => generate_page(app, window, cx),
        NormalNav::Apps => apps_page(cx),
        NormalNav::Team => team_page(app, cx),
        NormalNav::Market => market_page(),
        NormalNav::Help => help_page(),
        NormalNav::Settings => unreachable!(),
    };
    div()
        .id("normal-page-scroll")
        .size_full()
        .bg(c(theme::CANVAS))
        .overflow_y_scroll()
        .child(
            v_flex()
                .w_full()
                .max_w(px(780.))
                .p(px(24.))
                .gap(px(16.))
                .child(body),
        )
        .into_any_element()
}

fn generate_page(app: &mut App, _window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    // 首次进入这个项目的对话界面时后台检测一次可运行目标（同一项目只扫一次）。
    app.ensure_run_targets_auto(cx);
    let mut notice = None;
    if let Some(text) = &app.normal_notice {
        notice = Some(
            h_flex()
                .w_full()
                .items_start()
                .gap(px(6.))
                .px(px(10.))
                .py(px(8.))
                .rounded(px(8.))
                .bg(c(theme::BRAND_50))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(12.))
                        .text_color(c(theme::BRAND_600))
                        .child(text.clone()),
                )
                .child(crate::chat::live::feedback_copy_chip(
                    "normal-generate-notice-copy",
                    text.clone(),
                    cx,
                )),
        );
    }

    v_flex()
        .gap(px(16.))
        .child(
            ui::card().child(
                v_flex()
                    .p(px(22.))
                    .gap(px(12.))
                    .child(ui::tb(
                        crate::ui::i18n::tr("说一句话，做个应用", "Say a sentence, build an app"),
                        20.,
                        theme::INK,
                        ui::ui_bold(),
                    ))
                    .child(ui::t(
                        crate::ui::i18n::tr("描述你想做的应用，aiapp 会生成界面、数据与可运行的本地预览。", "Describe the app you want; aiapp generates the UI, data and a runnable local preview."),
                        12.,
                        theme::INK_3,
                    ))
                    .child(
                        ui::h_flex()
                            .gap(px(8.))
                            .items_center()
                            .mt(px(4.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(ui::field(
                                        &app.normal_prompt,
                                        "normal-prompt",
                                        36.,
                                        theme::SURFACE_SOFT,
                                        theme::LINE,
                                        theme::INK,
                                    )),
                            )
                            .child(
                                ui::btn_primary("normal-generate", crate::ui::i18n::tr("生成应用", "Generate app"))
                                    .h(px(36.))
                                    .px(px(16.))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let prompt = this.normal_prompt.read(cx).value().to_string();
                                        if prompt.trim().is_empty() {
                                            this.normal_notice = Some(crate::ui::i18n::tr("先描述一下你想做的应用", "Describe the app you want first").to_string());
                                        } else {
                                            this.normal_notice = Some(crate::trf!("已开始生成：{prompt}", "Started generating: {prompt}"));
                                            this.normal_prompt.update(cx, |state, cx| {
                                                state.set_value(String::new(), window, cx)
                                            });
                                        }
                                        cx.notify();
                                    })),
                            ),
                    )
                    .children(notice),
            ),
        )
        .child(ui::eyebrow(crate::ui::i18n::tr("最近的应用", "Recent apps"), theme::INK_4))
        .child(
            div()
                .w_full()
                .flex()
                .flex_wrap()
                .gap(px(12.))
                .children(
                    [
                        (crate::ui::i18n::tr("客户跟进系统", "Customer Follow-up"), crate::ui::i18n::tr("跟进记录与成交统计", "Follow-up records and deal stats"), theme::BRAND, "a"),
                        (crate::ui::i18n::tr("每周销量看板", "Weekly Sales Board"), crate::ui::i18n::tr("按门店汇总每周销量", "Weekly sales by store"), theme::GREEN, "b"),
                        (crate::ui::i18n::tr("团队周报助手", "Team Weekly Report"), crate::ui::i18n::tr("整理本周进展与下周计划", "Summarize this week and plan next week"), theme::VIOLET, "c"),
                        (crate::ui::i18n::tr("报销登记表", "Expense Tracker"), crate::ui::i18n::tr("随手记录发票与报销状态", "Quickly record invoices and reimbursement status"), theme::AMBER, "d"),
                    ]
                    .into_iter()
                    .map(|(name, desc, hue, _letter)| {
                        ui::card()
                            .w(px(252.))
                            .p(px(14.))
                            .child(
                                ui::h_flex()
                                    .gap(px(9.))
                                    .items_center()
                                    .child(ui::brand_mark(30., hue, theme::SURFACE))
                                    .child(
                                        v_flex()
                                            .gap(px(1.))
                                            .child(ui::tb(name, 13., theme::INK, ui::ui_medium()))
                                            .child(ui::t(desc, 11., theme::INK_4)),
                                    ),
                            )
                    }),
                ),
        )
        .into_any_element()
}

fn page_header(title: &'static str, subtitle: &'static str) -> AnyElement {
    v_flex()
        .gap(px(2.))
        .child(ui::tb(title, 18., theme::INK, ui::ui_semibold()))
        .child(ui::t(subtitle, 12., theme::INK_3))
        .into_any_element()
}

fn apps_page(cx: &mut Context<App>) -> AnyElement {
    let apps: [(&'static str, &'static str, u32); 4] = [
        (crate::ui::i18n::tr("客户跟进系统", "Customer Follow-up"), crate::ui::i18n::tr("客户跟进 · 最近更新", "Customer follow-up · recently updated"), theme::BRAND),
        (crate::ui::i18n::tr("每周销量看板", "Weekly Sales Board"), crate::ui::i18n::tr("按门店汇总销量", "Sales by store"), theme::GREEN),
        (crate::ui::i18n::tr("团队周报助手", "Team Weekly Report"), crate::ui::i18n::tr("整理每周进展", "Weekly progress summary"), theme::VIOLET),
        (crate::ui::i18n::tr("报销登记表", "Expense Tracker"), crate::ui::i18n::tr("记录发票与报销", "Record invoices and expenses"), theme::AMBER),
    ];
    v_flex()
        .gap(px(12.))
        .child(page_header(crate::ui::i18n::tr("我的应用", "My Apps"), crate::ui::i18n::tr("共 4 个应用，全部保存在这台电脑。", "4 apps in total, all stored on this computer.")))
        .child(
            v_flex()
                .gap(px(10.))
                .children(apps.into_iter().map(|(name, desc, hue)| {
                    ui::card()
                        .p(px(14.))
                        .child(
                            ui::h_flex()
                                .gap(px(10.))
                                .items_center()
                                .child(ui::brand_mark(32., hue, theme::SURFACE))
                                .child(
                                    v_flex()
                                        .gap(px(1.))
                                        .child(ui::tb(name, 13., theme::INK, ui::ui_medium()))
                                        .child(ui::t(desc, 11., theme::INK_4)),
                                )
                                .child(div().flex_1())
                                .child(
                                    ui::btn_outline("normal-app-open", crate::ui::i18n::tr("打开", "Open")).on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.normal_notice = Some(crate::trf!("已打开「{name}」", "Opened {name}"));
                                            this.normal_nav = NormalNav::Generate;
                                            cx.notify();
                                        },
                                    )),
                                ),
                        )
                })),
        )
        .into_any_element()
}

fn team_page(app: &App, cx: &mut Context<App>) -> AnyElement {
    // 一个角色就是一位 AI 员工：每张卡片可以直接和这位员工单聊，「拉群协作」把
    // 几位员工拉进一个群聊（见建群弹窗 render_team_group_modal）。对话都落在当前
    // 项目里；还没有打开项目时给出提示而不是静默失败。
    let path = app.active_project.clone();
    let group_btn = ui::btn_soft(
        "normal-team-group",
        crate::ui::i18n::tr("发起协作", "Start collaboration"),
    )
    .h(px(30.))
    .px(px(12.))
    .child(ui::icon(IconName::Users, 12., theme::VIOLET))
    .on_click(cx.listener(|this, _, _window, cx| {
        let path = this.active_project.clone();
        if path.trim().is_empty() || this.chat.project_index(&path).is_none() {
            this.normal_notice = Some(
                crate::ui::i18n::tr(
                    "请先在编辑器打开一个项目目录，再发起协作。",
                    "Open a project directory in the Editor first, then start a collaboration.",
                )
                .to_string(),
            );
            cx.notify();
            return;
        }
        let enabled: Vec<String> = this
            .roster_of_project(&path)
            .iter()
            .map(|member| member.id.clone())
            .collect();
        this.open_group_modal(&path, &enabled, cx);
    }));

    // 当前打开项目的员工名单（员工是项目级的数据）。
    let roster: Vec<chat::TeamMember> = app.active_roster().to_vec();
    let mut cards = div().flex().flex_wrap().gap(px(12.));
    for (index, member) in roster.iter().enumerate() {
        let path_for_chat = path.clone();
        let member_id = member.id.clone();
        let chat_btn_id: &'static str = match index {
            0 => "normal-team-chat-0",
            1 => "normal-team-chat-1",
            2 => "normal-team-chat-2",
            3 => "normal-team-chat-3",
            4 => "normal-team-chat-4",
            5 => "normal-team-chat-5",
            6 => "normal-team-chat-6",
            _ => "normal-team-chat-7",
        };
        cards = cards.child(
            ui::card()
                .w(px(252.))
                .p(px(14.))
                .child(
                    ui::h_flex()
                        .gap(px(9.))
                        .items_center()
                        .child(ui::avatar(member.initial(), 32., member.hue, theme::SURFACE))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(1.))
                                .child(ui::tb(
                                    member.label(),
                                    12.5,
                                    theme::INK,
                                    ui::ui_medium(),
                                ))
                                .child(ui::t(member.desc(), 11., theme::INK_4)),
                        ),
                )
                .child(
                    ui::h_flex().pt(px(10.)).child(
                        ui::btn_soft(
                            chat_btn_id,
                            crate::ui::i18n::tr("和 TA 对话", "Chat"),
                        )
                        .h(px(26.))
                        .px(px(9.))
                        .child(ui::icon(IconName::MessageSquare, 11., theme::BRAND_600))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let path = path_for_chat.clone();
                            if path.trim().is_empty() || this.chat.project_index(&path).is_none() {
                                this.normal_notice = Some(
                                    crate::ui::i18n::tr(
                                        "请先在编辑器打开一个项目目录，再和员工对话。",
                                        "Open a project directory in the Editor first, then chat with an employee.",
                                    )
                                    .to_string(),
                                );
                                cx.notify();
                                return;
                            }
                            this.open_direct_chat(&path, &member_id, window, cx);
                        })),
                    ),
                ),
        );
    }

    v_flex()
        .gap(px(12.))
        .child(
            ui::h_flex()
                .w_full()
                .items_center()
                .gap(px(10.))
                .child(
                    div().flex_1().min_w_0().child(page_header(
                        crate::ui::i18n::tr("AI 团队", "AI Team"),
                        crate::ui::i18n::tr(
                            "一个角色就是一位员工：可以单独对话，也可以拉几位一起协作、互相发消息、执行任务。",
                            "Each role is an employee: chat one-to-one, or pull several into a collaboration where they message each other and get work done.",
                        ),
                    )),
                )
                .child(group_btn),
        )
        .child(cards)
        .into_any_element()
}

fn market_page() -> AnyElement {
    let items = [
        (crate::ui::i18n::tr("客户管理", "Customer management"), crate::ui::i18n::tr("客户跟进表、成交统计与导出", "Customer table, deal stats and export"), crate::ui::i18n::tr("免费", "Free")),
        (crate::ui::i18n::tr("进销存", "Inventory"), crate::ui::i18n::tr("入库、出库与库存提醒", "Stock in/out and inventory alerts"), crate::ui::i18n::tr("免费", "Free")),
        (crate::ui::i18n::tr("排班表", "Shift schedule"), crate::ui::i18n::tr("按周排班并自动汇总工时", "Weekly shifts and automatic hour totals"), crate::ui::i18n::tr("会员", "Membership")),
        (crate::ui::i18n::tr("问卷收集", "Surveys"), crate::ui::i18n::tr("创建问卷并查看汇总结果", "Create surveys and view summaries"), crate::ui::i18n::tr("免费", "Free")),
        (crate::ui::i18n::tr("内容日历", "Content calendar"), crate::ui::i18n::tr("规划每周发布节奏", "Plan weekly publishing cadence"), crate::ui::i18n::tr("会员", "Membership")),
        (crate::ui::i18n::tr("报销审批", "Expense approval"), crate::ui::i18n::tr("提交报销并跟踪进度", "Submit expenses and track progress"), crate::ui::i18n::tr("免费", "Free")),
    ];
    v_flex()
        .gap(px(12.))
        .child(page_header(crate::ui::i18n::tr("应用市场", "Marketplace"), crate::ui::i18n::tr("从模板开始，再告诉 aiapp 你想怎么改。", "Start from a template, then tell aiapp what to change.")))
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(12.))
                .children(items.into_iter().map(|(name, desc, tag)| {
                    ui::card()
                        .w(px(252.))
                        .p(px(14.))
                        .gap(px(8.))
                        .flex()
                        .flex_col()
                        .child(
                            ui::h_flex()
                                .justify_between()
                                .items_center()
                                .child(ui::tb(name, 13., theme::INK, ui::ui_medium()))
                                .child(ui::pill(
                                    tag,
                                    theme::SURFACE_SOFT,
                                    theme::INK_3,
                                )),
                        )
                        .child(ui::t(desc, 11., theme::INK_4))
                })),
        )
        .into_any_element()
}

fn help_page() -> AnyElement {
    let faqs = [
        (crate::ui::i18n::tr("怎么开始做第一个应用？", "How do I build my first app?"), crate::ui::i18n::tr("在「对话生成」里输入一句话，例如“一个客户跟进表”，然后点击生成应用。", "Enter a sentence in Generate, e.g. a customer follow-up table, then click Generate app.")),
        (crate::ui::i18n::tr("我的数据保存在哪里？", "Where is my data stored?"), crate::ui::i18n::tr("应用、对话与配置都保存在这台电脑的本地目录中，不会自动上传。", "Apps, chats and settings are stored in a local directory on this computer and are not uploaded automatically.")),
        (crate::ui::i18n::tr("预览面板为什么关闭后就没了？", "Why does the preview disappear after closing?"), crate::ui::i18n::tr("预览与小程序只在打开时运行，关闭面板后会释放占用的资源，下一次打开再启动。", "Previews and mini apps run only while open; closing the panel frees resources and the next open starts them again.")),
        (crate::ui::i18n::tr("如何调整界面？", "How do I adjust the interface?"), crate::ui::i18n::tr("打开「设置 → 关于与高级」可以查看运行方式与数据位置。", "Open Settings → About & Advanced to check runtime and data location.")),
    ];
    v_flex()
        .gap(px(12.))
        .child(page_header(crate::ui::i18n::tr("帮助与反馈", "Help & Feedback"), crate::ui::i18n::tr("常见问题与使用说明。", "FAQ and usage guide.")))
        .child(
            v_flex()
                .gap(px(10.))
                .children(faqs.into_iter().map(|(q, a)| {
                    ui::card().p(px(14.)).child(
                        v_flex()
                            .gap(px(4.))
                            .child(ui::tb(q, 13., theme::INK, ui::ui_medium()))
                            .child(ui::t(a, 12., theme::INK_3)),
                    )
                })),
        )
        .into_any_element()
}

// -------------------------------------------------------------------------
// Confirm dialog (E1: 切换到开发者模式？)
// -------------------------------------------------------------------------

pub fn render_confirm_modal(
    app: &mut App,
    _window: &mut Window,
    cx: &mut Context<App>,
) -> AnyElement {
    let _ = app;
    let list_row = |label: &'static str, label_bg: u32, label_fg: u32, text: &'static str| {
        ui::h_flex()
            .gap(px(9.))
            .items_start()
            .child(
                div()
                    .mt(px(1.))
                    .px(px(7.))
                    .h(px(20.))
                    .rounded(px(999.))
                    .bg(c(label_bg))
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .text_size(px(11.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(label_fg))
                    .child(label),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(12.))
                    .line_height(relative(1.55))
                    .text_color(c(theme::INK_2))
                    .child(text),
            )
    };

    let dialog = v_flex()
        .id("confirm-dialog-card")
        .w(px(500.))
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
                .child(ui::icon(IconName::Code, 18., theme::BRAND_600)),
        )
        .child(
            v_flex()
                .gap(px(4.))
                .child(ui::tb(
                    crate::ui::i18n::tr("切换到编辑器？", "Switch to the Editor?"),
                    16.,
                    theme::INK,
                    ui::ui_semibold(),
                ))
                .child(ui::t(
                    crate::ui::i18n::tr("确认后界面会立即切换为开发者工作台，并记住这次选择。", "After confirming, the UI switches to the developer workbench immediately and remembers this choice."),
                    12.,
                    theme::INK_3,
                )),
        )
        .child(
            v_flex()
                .gap(px(9.))
                .mt(px(2.))
                .mb(px(4.))
                .child(list_row(
                    crate::ui::i18n::tr("新增", "Added"),
                    theme::BRAND_50,
                    theme::BRAND_600,
                    crate::ui::i18n::tr("代码与文件树、终端、Git 提交与推送、SSH 远程 Linux 工作区", "Code, file tree, terminal, Git commit/push, SSH remote Linux workspaces"),
                ))
                .child(list_row(
                    crate::ui::i18n::tr("保留", "Kept"),
                    theme::GREEN_50,
                    theme::GREEN_INK,
                    crate::ui::i18n::tr("我的应用、AI 对话、AI 团队与本地数据完全不变，两种模式互通", "My apps, AI chats, AI team and local data stay exactly the same; both modes share them"),
                ))
                .child(list_row(
                    crate::ui::i18n::tr("可回退", "Reversible"),
                    theme::AMBER_50,
                    theme::AMBER_INK,
                    crate::ui::i18n::tr("随时在左上角的模式开关切回对话", "Switch back to Chat anytime from the mode switch at the top left"),
                )),
        )
        .child(
            ui::h_flex()
                .gap(px(8.))
                .justify_end()
                .items_center()
                .child(
                    // Default focus target: stay in normal mode.
                    ui::btn_outline("dialog-stay-normal", crate::ui::i18n::tr("留在对话", "Stay in Chat"))
                        .h(px(34.))
                        .px(px(16.))
                        .border_color(c(theme::BRAND))
                        .border_2()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.cancel_modal(cx);
                        })),
                )
                .child(
                    ui::btn_dark("dialog-enter-developer", crate::ui::i18n::tr("进入编辑器", "Enter Editor"))
                        .h(px(34.))
                        .px(px(16.))
                        .child(ui::icon(IconName::Code, 14., theme::SURFACE))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.confirm_developer_mode(window, cx);
                        })),
                ),
        )
        .child(
            ui::t(
                crate::ui::i18n::tr("也可以在命令面板（⌘K）输入「切换界面模式」快速到达。", "You can also type Switch interface mode in the command palette (⌘K)."),
                11.,
                theme::INK_4,
            )
            .text_align(TextAlign::Center),
        );

    // Overlay with default focus on the dialog (Esc / Enter keeps normal mode).
    div()
        .id("confirm-dialog-overlay")
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .bg(hsla(0.6, 0.3, 0.12, 0.38))
        .flex()
        .items_center()
        .justify_center()
        .track_focus(&app.dialog_focus)
        .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _window, cx| {
            let key = ev.keystroke.key.as_str();
            if key == "escape" || key == "enter" {
                this.cancel_modal(cx);
            }
        }))
        .occlude()
        .child(dialog)
        .into_any_element()
}
