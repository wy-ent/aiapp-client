//! Normal mode shell and the E1 "设置 · 关于与高级" page with the mode-switch
//! confirmation dialog. The top-left titled dropdown is the only mode-switch
//! entry: it switches to developer mode in the same client (with confirmation).

use gpui_kit::assets::IconName;
use gpui_kit::component::input::Textarea;
use gpui_kit::component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::{
    App, AppsTab, MarketFilter, MarketSync, Modal, NormalNav, NormalSettingsTab, Screen,
};
use crate::core::market::MarketSource;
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
    let rail = normal_rail(app, cx);
    let with_conversations = app.normal_nav == NormalNav::Generate;
    let chat_open = with_conversations && generate_shows_chat(app);

    let content = match app.normal_nav {
        NormalNav::Settings => normal_settings(app, window, cx),
        // AI 页的「对话」页：选中的是一条聊过的对话时，直接是同一个对话界面
        // （与代码页的 SOLO 是同一份渲染，页头右上角的「AI↗」换成「CODE↗」）。
        NormalNav::Generate if chat_open => crate::views::dev::chat_page(app, window, cx, true),
        // 新对话首页自己铺满主区（整块垂直居中），不走其它整页那层滚动容器。
        NormalNav::Generate => new_chat_home(app, window, cx),
        other => normal_page(app, other, window, cx),
    };
    // 右侧停靠面板与代码页是同一列、同一份状态：运行调起来的终端面板（以及
    // 预览 / 文件 / Git）在 AI 页也是它，不另起一套。
    let content = crate::views::dev::dock_right_panel(app, window, content, cx);

    // 对话页自带页头（头像 / 会话名 / 搜索 / 更多 / CODE↗），与代码页的 SOLO 一样
    // 不再叠一条顶栏；新对话首页与其它整页仍有顶栏。
    let main = v_flex()
        .size_full()
        .min_w_0()
        .when(!chat_open, |s| s.child(normal_topbar(app, window, cx)))
        .child(
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .child(content),
        );

    let body: AnyElement = if with_conversations {
        // 对话列表与代码页是同一份（`dev::project_sidebar_body`）：不区分 AI 会话
        // 与代码会话，普通模式与代码页看的是同一个列表。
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
        let sidebar = normal_conversation_sidebar(app, window, cx);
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
            .child(resizable_panel().child(main))
            .into_any_element()
    } else {
        main.into_any_element()
    };

    div()
        .size_full()
        .bg(c(theme::CANVAS))
        .child(
            h_flex()
                .size_full()
                .min_h_0()
                .child(rail)
                .child(div().flex_1().min_w_0().h_full().child(body)),
        )
        .into_any_element()
}

// -------------------------------------------------------------------------
// 图标栏 + 对话列表侧栏
// -------------------------------------------------------------------------

/// 中文 / 英文文案。
fn tr(zh: &'static str, en: &'static str) -> &'static str {
    crate::ui::i18n::tr(zh, en)
}

/// AI 页的「对话」页现在是对话界面还是新对话首页：选中的是一条已经聊过的对话
/// （有用户消息）时进对话，否则留在首页（口径与 `Conversation::is_fresh` 一致）。
fn generate_shows_chat(app: &App) -> bool {
    app.chat
        .active_conversation
        .as_deref()
        .and_then(|id| app.chat.conversation(id))
        .is_some_and(|conv| !conv.is_fresh())
}

/// 左侧 54px 图标栏：对话 / 应用 / 团队，底部是主题、设置、帮助与头像。
/// 市场与应用合成一页（页内两个标签页），所以这一栏不再单列「市场」。
/// 导航原来是侧栏里的一列文字（对话生成 / 我的应用 / ...），收进这条窄栏后把宽度
/// 让给与代码页共用的对话列表。
fn normal_rail(app: &mut App, cx: &mut Context<App>) -> AnyElement {
    let nav = app.normal_nav;
    v_flex()
        .w(px(54.))
        .h_full()
        .flex_shrink_0()
        .bg(c(theme::SURFACE_SOFT))
        .border_r_1()
        .border_color(c(theme::LINE))
        .items_center()
        .pt(px(10.))
        .pb(px(12.))
        .gap(px(4.))
        .child(
            div()
                .size(px(30.))
                .mb(px(10.))
                .rounded(px(9.))
                .bg(c(theme::BRAND))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .child(ui::icon(IconName::Sparkles, 15., theme::SURFACE)),
        )
        .child(rail_item(
            "rail-chat",
            IconName::MessageSquare,
            tr("对话", "Chat"),
            nav == NormalNav::Generate,
            NormalNav::Generate,
            cx,
        ))
        .child(rail_item(
            "rail-apps",
            IconName::LayoutDashboard,
            tr("应用", "Apps"),
            nav == NormalNav::Apps,
            NormalNav::Apps,
            cx,
        ))
        .child(rail_item(
            "rail-team",
            IconName::Users,
            tr("团队", "Team"),
            nav == NormalNav::Team,
            NormalNav::Team,
            cx,
        ))
        .child(div().flex_1())
        .child(crate::views::theme_menu::top_button(app, cx))
        .child(rail_item(
            "rail-settings",
            IconName::Settings,
            tr("设置", "Settings"),
            nav == NormalNav::Settings,
            NormalNav::Settings,
            cx,
        ))
        .child(rail_item(
            "rail-help",
            IconName::CircleQuestionMark,
            tr("帮助", "Help"),
            nav == NormalNav::Help,
            NormalNav::Help,
            cx,
        ))
        .child(
            div().mt(px(4.)).child(ui::avatar(
                tr("陈", "C"),
                28.,
                theme::BRAND_50,
                theme::BRAND_600,
            )),
        )
        .into_any_element()
}

/// 图标栏里的一格：图标在上、文字在下，选中是主色底 + 主色字。
fn rail_item(
    id: &'static str,
    icon: IconName,
    label: &'static str,
    active: bool,
    target: NormalNav,
    cx: &mut Context<App>,
) -> Stateful<Div> {
    v_flex()
        .id(id)
        .size(px(44.))
        .gap(px(2.))
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .rounded(px(10.))
        .cursor_pointer()
        .text_size(px(9.5))
        .line_height(relative(1.))
        .text_color(c(if active {
            theme::BRAND_600
        } else {
            theme::INK_3
        }))
        .when(active, |s| {
            s.bg(c(theme::BRAND_50)).font_weight(ui::ui_semibold())
        })
        .when(!active, |s| s.hover(|h| h.bg(c(theme::SURFACE))))
        .child(ui::icon(
            icon,
            15.,
            if active {
                theme::BRAND_600
            } else {
                theme::INK_3
            },
        ))
        .child(label)
        .on_click(cx.listener(move |this, _, _, cx| {
            this.normal_nav = target;
            cx.notify();
        }))
}

/// 与代码页共用的对话列表（新对话 + 搜索 + 按项目分组的会话记录）：两边看的是同一份
/// `ChatStore`，没有 AI 会话与代码会话之分。
fn normal_conversation_sidebar(
    app: &mut App,
    window: &mut Window,
    cx: &mut Context<App>,
) -> AnyElement {
    v_flex()
        .size_full()
        .min_w_0()
        .bg(c(theme::SURFACE_SOFT))
        .border_r_1()
        .border_color(c(theme::LINE))
        .child(crate::views::dev::project_sidebar_body(app, window, cx))
        .into_any_element()
}

// -------------------------------------------------------------------------
// Top bar
// -------------------------------------------------------------------------

fn normal_topbar(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    // 导航已经收进左侧图标栏，顶栏这里只写当前页的名字。
    let crumb = match app.normal_nav {
        NormalNav::Settings => crate::trf!("设置 / {}", "Settings / {}", settings_tab_label(app.normal_settings_tab)),
        NormalNav::Generate => tr("新对话", "New chat").to_string(),
        NormalNav::Apps => tr("应用", "Apps").to_string(),
        NormalNav::Team => tr("AI 团队", "AI team").to_string(),
        NormalNav::Help => tr("帮助与反馈", "Help & Feedback").to_string(),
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
        // 调试模式的「选择元素」：与「运行」并排放在右上角（新对话首页的输入框里
        // 不再有它）。
        .children(if show_run {
            crate::views::dev::select_element_slot(app, window, cx)
        } else {
            None
        })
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
        // 团队版：组织服务连通且没登录时是「登录」按钮，登录后是团队版标识 + 账号名；
        // 个人版（没配组织地址 / 连不上）时这里什么都不加。
        .children(crate::views::team::topbar_entry(app, cx))
        .child(ui::avatar(crate::ui::i18n::tr("陈", "C"), 30., theme::BRAND, theme::SURFACE))
        // 右上角「CODE↗」：进代码页。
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
        NormalSettingsTab::Team => crate::ui::i18n::tr("团队版", "Team edition"),
        NormalSettingsTab::Debug => crate::ui::i18n::tr("调试", "Debug"),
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
            "normal-settings-team",
            IconName::ShieldCheck,
            crate::ui::i18n::tr("团队版", "Team edition"),
            tab == NormalSettingsTab::Team,
            NormalSettingsTab::Team,
            cx,
        ))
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
        .child(div().px(px(8.)).py(px(6.)).mt(px(6.)).child(ui::eyebrow(crate::ui::i18n::tr("开发", "Development"), theme::INK_4)))
        .child(nav_item(
            "normal-settings-debug",
            IconName::Bug,
            crate::ui::i18n::tr("调试", "Debug"),
            tab == NormalSettingsTab::Debug,
            NormalSettingsTab::Debug,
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
        NormalSettingsTab::Team => crate::views::team::team_card(app, cx),
        NormalSettingsTab::Api => crate::views::settings::model_api_section(app, cx),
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
        NormalSettingsTab::Debug => crate::views::settings::debug_card(app, cx),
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

    // 「大模型 API」是模型列表 + 编辑器两栏，需要更宽的内容区；其余页保持 780。
    let content_w = match tab {
        NormalSettingsTab::Api => 1000.,
        _ => 780.,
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
                        .max_w(px(content_w))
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
                crate::ui::i18n::tr("预览与应用", "Preview & mini apps"),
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
        NormalNav::Generate => new_chat_home(app, window, cx),
        NormalNav::Apps => apps_page(app, cx),
        NormalNav::Team => team_page(app, cx),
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

/// 「应用市场」的 6 个模板：市场页的卡片与新对话首页的「从模板开始」共用这一份。
/// 返回 (名称, 说明, 标签, 图标, 点一下填进输入框的那句话)。
pub(crate) fn market_templates() -> [(&'static str, &'static str, &'static str, IconName, &'static str); 6] {
    [
        (
            tr("客户管理", "Customer management"),
            tr("客户跟进表、成交统计与导出", "Customer table, deal stats and export"),
            tr("免费", "Free"),
            IconName::ClipboardList,
            tr(
                "做一个客户管理表：登记客户、跟进状态和成交金额，按销售筛选，并生成本月成交统计。",
                "Build a customer management table: record customers, follow-up status and deal amount, filter by sales, and show this month's deal stats.",
            ),
        ),
        (
            tr("进销存", "Inventory"),
            tr("入库、出库与库存提醒", "Stock in/out and inventory alerts"),
            tr("免费", "Free"),
            IconName::Boxes,
            tr(
                "做一个进销存表：记录入库与出库，库存不足时给出提醒。",
                "Build an inventory app: record stock in and out, and alert when stock runs low.",
            ),
        ),
        (
            tr("排班表", "Shift schedule"),
            tr("按周排班并自动汇总工时", "Weekly shifts and automatic hour totals"),
            tr("会员", "Membership"),
            IconName::CalendarDays,
            tr(
                "做一个排班表：按周给成员排班，并自动汇总每人每周的工时。",
                "Build a shift schedule: assign weekly shifts and total each person's hours.",
            ),
        ),
        (
            tr("问卷收集", "Surveys"),
            tr("创建问卷并查看汇总结果", "Create surveys and view summaries"),
            tr("免费", "Free"),
            IconName::ClipboardCheck,
            tr(
                "做一个问卷收集应用：创建问卷、填写提交，并查看汇总结果。",
                "Build a survey app: create surveys, collect responses and view the summary.",
            ),
        ),
        (
            tr("内容日历", "Content calendar"),
            tr("规划每周发布节奏", "Plan weekly publishing cadence"),
            tr("会员", "Membership"),
            IconName::CalendarRange,
            tr(
                "做一个内容日历：规划每周要发布的内容，标出排期与负责人。",
                "Build a content calendar: plan weekly posts with schedule and owner.",
            ),
        ),
        (
            tr("报销审批", "Expense approval"),
            tr("提交报销并跟踪进度", "Submit expenses and track progress"),
            tr("免费", "Free"),
            IconName::Receipt,
            tr(
                "做一个报销审批应用：提交报销申请、登记发票，并跟踪审批进度。",
                "Build an expense approval app: submit claims, record invoices and track approval.",
            ),
        ),
    ]
}

/// 「我的应用」与首页「最近的应用」共用的 4 个应用：(名称, 说明, 修改时间, 底色, 名字首字)。
fn recent_apps() -> [(&'static str, &'static str, &'static str, u32, &'static str); 4] {
    [
        (
            tr("客户跟进系统", "Customer Follow-up"),
            tr("跟进记录与成交统计", "Follow-up records and deal stats"),
            tr("2 小时前", "2h ago"),
            theme::BRAND,
            tr("客", "C"),
        ),
        (
            tr("每周销量看板", "Weekly Sales Board"),
            tr("按门店汇总每周销量", "Weekly sales by store"),
            tr("昨天", "Yesterday"),
            theme::GREEN,
            tr("销", "S"),
        ),
        (
            tr("团队周报助手", "Team Weekly Report"),
            tr("整理本周进展与下周计划", "Summarize this week and plan next week"),
            tr("昨天", "Yesterday"),
            theme::VIOLET,
            tr("周", "W"),
        ),
        (
            tr("报销登记表", "Expense Tracker"),
            tr("随手记录发票与报销状态", "Quickly record invoices and reimbursement status"),
            tr("周一", "Monday"),
            theme::AMBER,
            tr("报", "E"),
        ),
    ]
}

/// 应用卡片左上角的品牌色方块：底色 + 名字首字。
fn app_mark(letter: impl Into<SharedString>, size: f32, bg: u32) -> Div {
    div()
        .size(px(size))
        .rounded(px(size * 0.28))
        .bg(c(bg))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .text_size(px(size * 0.46))
        .font_weight(ui::ui_semibold())
        .line_height(relative(1.))
        .text_color(c(theme::SURFACE))
        .child(letter.into())
}

/// AI 页的「新对话」首页：只有一句问候、一个输入框（模型选择贴在发送按钮旁边），
/// 下面是「从模板开始」（应用市场那 6 个模板）与「最近的应用」。
fn new_chat_home(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    // 首次进入这个项目的对话界面时后台检测一次可运行目标（同一项目只扫一次）。
    app.ensure_run_targets_auto(cx);

    let mut column = v_flex().w_full().max_w(px(760.)).gap(px(15.)).child(
        div().w_full().text_center().child(ui::tb(
            tr(
                "今天想做点什么？",
                "What would you like to do today?",
            ),
            23.,
            theme::INK,
            ui::ui_semibold(),
        )),
    );

    if let Some(text) = app.normal_notice.clone() {
        column = column.child(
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
                    text,
                    cx,
                )),
        );
    }

    // 模型选择展开的那一盘：与对话页同一个（`ChatTray::Model`），开在输入框上方。
    if let Some(tray) = crate::views::chat::render_tray(app, window, false, cx) {
        column = column.child(tray);
    }

    // 输入框左下角工作区入口的下拉：与对话页同一个（`dev::bind_project_menu`），
    // 开在输入框上方、左对齐 —— 首页上还没聊过的对话也能直接挑工作区，挑完入口就写
    // 那个工作区（项目名 / 临时文件夹名）。
    if app.chat_bind_menu_open && crate::views::chat::workspace_entry_visible(app, false) {
        column = column.child(crate::views::dev::bind_project_menu(app, cx));
    }

    // 输入框：与对话页共用同一个 `ws.ai_input`（Enter 发送、Shift+Enter 换行、
    // 草稿随对话保存都照旧）。附件（拖进来的图片 / 文件、「+」选进来的文件）与对话页
    // 是同一份状态：同一条附件条、同一个落点高亮。
    let composer = v_flex()
        .w_full()
        .rounded(px(16.))
        .border_1()
        .border_color(c(theme::LINE))
        .bg(c(theme::SURFACE))
        .shadow_md()
        .p(px(14.))
        .gap(px(12.))
        .when(app.chat_drop.is_some(), |s| {
            s.border_dashed()
                .border_color(c(theme::BRAND))
                .bg(c(theme::BRAND_50))
        })
        .on_drop::<ExternalPaths>(cx.listener(|this, paths: &ExternalPaths, window, cx| {
            this.drop_paths_on_composer(paths.paths(), window, cx);
        }))
        .on_drag_move::<ExternalPaths>(cx.listener(
            |this, ev: &DragMoveEvent<ExternalPaths>, _window, cx| {
                let summary = if ev.bounds.contains(&ev.event.position) {
                    ev.dragged_item()
                        .downcast_ref::<ExternalPaths>()
                        .and_then(|paths| crate::app::drop_summary_of(paths.paths()))
                } else {
                    None
                };
                if this.chat_drop != summary {
                    this.chat_drop = summary;
                    cx.notify();
                }
            },
        ))
        .on_file_drop_exit(cx.listener(|this, _: &FileDropEvent, _window, cx| {
            if this.chat_drop.is_some() {
                this.chat_drop = None;
                cx.notify();
            }
        }));
    let composer = match app.chat_drop {
        Some(drop) => composer.child(crate::views::chat::drop_target_hint(&drop)),
        None => composer
            .when_some(
                crate::views::chat::attachment_strip(app, false, cx),
                |s, strip| s.child(strip),
            )
            .child(
                div().w_full().min_h(px(56.)).child(
                    Textarea::new(&app.ws.ai_input)
                        .appearance(false)
                        .bordered(false)
                        .w_full()
                        .px(px(2.))
                        .text_size(px(13.))
                        .text_color(c(theme::INK)),
                ),
            )
            .child(
                ui::h_flex()
                    .w_full()
                    .gap(px(8.))
                    .items_center()
                    // 左下角是工作区入口（与对话页同一个 `workspace_chip`：没选工作区
                    // 时写「选择工作区」，选过之后写那个工作区），「+」紧挨着它。
                    .when_some(
                        crate::views::chat::workspace_chip(app, false, cx),
                        |s, chip| s.child(chip),
                    )
                    .child(crate::views::chat::attach_plus_button(app, false, cx))
                    .child(div().flex_1())
                    .child(crate::views::chat::model_picker_chip(app, false, cx))
                    .child(
                        div()
                            .id("home-send")
                            .size(px(30.))
                            .flex_shrink_0()
                            .rounded(px(9.))
                            .bg(c(theme::BRAND))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(c(theme::BRAND_600)))
                            .child(ui::icon(IconName::Send, 14., theme::SURFACE))
                            .on_click(cx.listener(|this, _, window, cx| {
                                let text = this.ws.ai_input.read(cx).value().to_string();
                                if text.trim().is_empty() && this.pending_attachments().is_empty() {
                                    return;
                                }
                                this.ws.ai_input.update(cx, |state, cx| {
                                    state.set_value(String::new(), window, cx)
                                });
                                this.send_ai_message(&text, window, cx);
                            })),
                    ),
            ),
    };

    // 从模板开始：应用市场那 6 个模板，点一下把描述填进输入框。
    // 初始引导里勾过的模板排在最前（`prefs.onboarding_picks` 里的 `tpl:…`）。
    let templates_all = market_templates();
    let mut order: Vec<usize> = Vec::new();
    for index in crate::core::onboarding::picked_template_indices(&app.prefs.onboarding_picks) {
        if index < templates_all.len() && !order.contains(&index) {
            order.push(index);
        }
    }
    for index in 0..templates_all.len() {
        if !order.contains(&index) {
            order.push(index);
        }
    }
    let mut tpl_row = h_flex().flex_wrap().gap(px(8.));
    for (index, tpl_index) in order.into_iter().enumerate() {
        let (name, _desc, _tag, icon, prompt) = templates_all[tpl_index];
        tpl_row = tpl_row.child(
            h_flex()
                .id(("home-template", index))
                .h(px(30.))
                .px(px(10.))
                .gap(px(6.))
                .items_center()
                .flex_shrink_0()
                .rounded(px(10.))
                .border_1()
                .border_color(c(theme::LINE))
                .bg(c(theme::SURFACE))
                .cursor_pointer()
                .hover(|s| s.border_color(c(theme::BRAND_600)))
                .child(ui::icon(icon, 12., theme::BRAND_600))
                .child(ui::t(name, 11.5, theme::INK_2))
                .on_click(cx.listener(move |this, _, window, cx| {
                    let caret = crate::app::caret_position_at(prompt, prompt.chars().count());
                    this.ws.ai_input.update(cx, |state, cx| {
                        state.set_value(prompt.to_string(), window, cx);
                        state.set_cursor_position(caret, window, cx);
                        state.focus(window, cx);
                    });
                    cx.notify();
                })),
        );
    }
    let templates = v_flex()
        .w_full()
        .gap(px(8.))
        .child(
            ui::h_flex()
                .w_full()
                .justify_between()
                .items_center()
                .child(ui::t(tr("从模板开始", "Start from a template"), 11., theme::INK_3))
                .child(
                    div()
                        .id("home-all-templates")
                        .cursor_pointer()
                        .text_size(px(10.5))
                        .font_weight(ui::ui_semibold())
                        .text_color(c(theme::BRAND_600))
                        .child(tr("全部模板 ›", "All templates ›"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.normal_nav = NormalNav::Apps;
                            this.normal_apps_tab = AppsTab::Plugins;
                            cx.notify();
                        })),
                ),
        )
        .child(tpl_row);

    // 最近的应用：与「我的应用」同一份列表（4 个），点「打开」进我的应用。
    let mut apps_row = h_flex().w_full().gap(px(10.));
    for (index, (name, desc, when, hue, letter)) in recent_apps().into_iter().enumerate() {
        apps_row = apps_row.child(
            v_flex()
                .id(("home-app", index))
                .flex_1()
                .min_w_0()
                .gap(px(7.))
                .p(px(10.))
                .rounded(px(12.))
                .border_1()
                .border_color(c(theme::LINE))
                .bg(c(theme::SURFACE))
                .child(
                    h_flex()
                        .gap(px(7.))
                        .items_center()
                        .min_w_0()
                        .child(app_mark(letter, 26., hue))
                        .child(
                            div().min_w_0().overflow_hidden().whitespace_nowrap().child(
                                ui::tb(name, 12., theme::INK, ui::ui_medium()),
                            ),
                        ),
                )
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(ui::t(desc, 10.5, theme::INK_3)),
                )
                .child(
                    h_flex()
                        .w_full()
                        .gap(px(6.))
                        .items_center()
                        .child(ui::t(when, 10., theme::INK_4))
                        .child(div().flex_1())
                        .child(
                            div()
                                .id(("home-app-open", index))
                                .h(px(24.))
                                .px(px(8.))
                                .flex_shrink_0()
                                .rounded(px(7.))
                                .border_1()
                                .border_color(c(theme::LINE))
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
                                .text_size(px(10.5))
                                .text_color(c(theme::INK_2))
                                .child(tr("打开", "Open"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.normal_notice = Some(crate::trf!(
                                        "已打开「{name}」",
                                        "Opened {name}"
                                    ));
                                    cx.notify();
                                })),
                        ),
                ),
        );
    }
    let apps = v_flex()
        .w_full()
        .gap(px(8.))
        .child(
            ui::h_flex()
                .w_full()
                .justify_between()
                .items_center()
                .child(ui::t(tr("最近的应用", "Recent apps"), 11., theme::INK_3))
                .child(
                    div()
                        .id("home-my-apps")
                        .cursor_pointer()
                        .text_size(px(10.5))
                        .font_weight(ui::ui_semibold())
                        .text_color(c(theme::BRAND_600))
                        .child(tr("我的应用 ›", "My apps ›"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.normal_nav = NormalNav::Apps;
                            this.normal_apps_tab = AppsTab::Mine;
                            cx.notify();
                        })),
                ),
        )
        .child(apps_row);

    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .px(px(30.))
        .pb(px(34.))
        .child(column.child(composer).child(templates).child(apps))
        .into_any_element()
}

fn page_header(title: &'static str, subtitle: &'static str) -> AnyElement {
    v_flex()
        .gap(px(2.))
        .child(ui::tb(title, 18., theme::INK, ui::ui_semibold()))
        .child(ui::t(subtitle, 12., theme::INK_3))
        .into_any_element()
}

/// 「应用」页：三个标签页 —— 我的应用 / 应用 / 插件。
///
/// 「应用」与「插件」都是市场，只是按 `kind` 分开：各自的卡片、分类与数量各算一套。
/// 来源默认是「自动」：登录了组织就先把组织内的排在最前，再补国内 · CNB
/// （CNB 取不到换国际 · GitHub）。
fn apps_page(app: &mut App, cx: &mut Context<App>) -> AnyElement {
    // 应用清单来自磁盘上的 `app.json`：进这一页时扫一次（列表空 = 还没扫过）。
    if app.apps_list.is_empty() {
        app.refresh_apps(cx);
    }
    let team_mode = app.team_login.in_team_space();
    let tab = app.normal_apps_tab;
    if tab != AppsTab::Mine {
        // 组织内那份跟着登录状态走：还没同步过就同步一次。
        if team_mode && app.team_login.market.sync == MarketSync::Idle {
            app.sync_team_market(cx);
        }
        app.sync_market(cx);
    }

    let subtitle = if team_mode {
        tr(
            "我的应用、组织内与公开市场的应用都在这一个页面。",
            "Your apps, the org market and the public market all live on this page.",
        )
    } else {
        tr(
            "从模板开始，再告诉 aiapp 你想怎么改。",
            "Start from a template, then tell aiapp what to change.",
        )
    };

    let mine_count = app.installed_apps().len() + app.installed_plugins().len();
    let apps_count = app.market_cards(crate::apps::AppKind::App).len();
    let plugins_count = app.market_cards(crate::apps::AppKind::Plugin).len();

    let tabs = h_flex()
        .w_full()
        .items_center()
        .gap(px(18.))
        .border_b_1()
        .border_color(c(theme::LINE))
        .child(apps_tab(
            "apps-tab-mine",
            tr("我的应用", "My apps"),
            mine_count,
            tab == AppsTab::Mine,
            AppsTab::Mine,
            cx,
        ))
        .child(apps_tab(
            "apps-tab-apps",
            tr("应用", "Apps"),
            apps_count,
            tab == AppsTab::Apps,
            AppsTab::Apps,
            cx,
        ))
        .child(apps_tab(
            "apps-tab-plugins",
            tr("插件", "Plugins"),
            plugins_count,
            tab == AppsTab::Plugins,
            AppsTab::Plugins,
            cx,
        ))
        .child(div().flex_1());

    let body = match tab {
        AppsTab::Mine => my_apps_grid(app, cx),
        _ => market_page(app, tab, cx),
    };

    v_flex()
        .gap(px(12.))
        .child(
            ui::h_flex()
                .w_full()
                .items_start()
                .gap(px(10.))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(page_header(tr("应用", "Apps"), subtitle)),
                )
                // 团队版下把当前的应用列表显示范围摆在页头：改它去设置 › 团队版。
                .when(team_mode, |s| s.child(app_scope_chip(app))),
        )
        .child(tabs)
        .child(body)
        .into_any_element()
}

/// 市场页（应用或插件）：分类筛选 + 来源下拉 + 卡片。
fn market_page(app: &mut App, tab: AppsTab, cx: &mut Context<App>) -> AnyElement {
    let kind = tab.kind().unwrap_or(crate::apps::AppKind::Plugin);
    let cards = app.market_cards(kind);
    let filter = app.market_filter.clone();

    // 「已安装」在插件页里是管理行（启用 / 升级 / 卸载），应用页里是自己做的那些卡片。
    if filter == MarketFilter::Installed {
        return match kind {
            crate::apps::AppKind::Plugin => {
                let body = plugin_manager(app, cx);
                v_flex()
                    .w_full()
                    .gap(px(12.))
                    .child(market_filter_row(app, &cards, cx))
                    .child(body)
                    .into_any_element()
            }
            crate::apps::AppKind::App => {
                let installed = app.installed_apps();
                v_flex()
                    .w_full()
                    .gap(px(12.))
                    .child(market_filter_row(app, &cards, cx))
                    .child(registry_apps_grid(app, cx, installed))
                    .into_any_element()
            }
        };
    }

    let visible: Vec<crate::app::MarketCard> = cards
        .iter()
        .filter(|card| match &filter {
            MarketFilter::All | MarketFilter::Installed => true,
            MarketFilter::Category(name) => card.item.category.trim() == name.as_str(),
        })
        .cloned()
        .collect();

    let mut grid = div().w_full().flex().flex_wrap().gap(px(12.));
    for card in visible.into_iter() {
        grid = grid.child(market_card(app, &card, cx));
    }

    let mut body = v_flex()
        .w_full()
        .gap(px(12.))
        .child(market_filter_row(app, &cards, cx));
    if grid_has_children(app, kind, &filter) {
        body = body.child(grid);
    } else {
        body = body.child(ui::t(
            tr("这个筛选下还没有条目。", "Nothing matches this filter yet."),
            11.5,
            theme::INK_4,
        ));
    }
    body.into_any_element()
}

/// 当前筛选下有没有卡片（空的时候给一句话，别留一片空白）。
fn grid_has_children(app: &App, kind: crate::apps::AppKind, filter: &MarketFilter) -> bool {
    app.market_cards(kind)
        .iter()
        .any(|card| match filter {
            MarketFilter::All | MarketFilter::Installed => true,
            MarketFilter::Category(name) => card.item.category.trim() == name.as_str(),
        })
}

/// 市场页上面那一行：分类 chip（全部 / 已安装 / 各分类）+ 右侧的来源下拉。
fn market_filter_row(
    app: &mut App,
    cards: &[crate::app::MarketCard],
    cx: &mut Context<App>,
) -> AnyElement {
    let filter = app.market_filter.clone();
    let total = cards.len();
    let installed = cards.iter().filter(|card| card.installed).count();
    let categories = crate::core::market::categories(
        &cards
            .iter()
            .map(|card| card.item.clone())
            .collect::<Vec<_>>(),
    );

    let mut row = h_flex().w_full().items_center().gap(px(8.)).flex_wrap();
    row = row
        .child(market_filter_chip(
            "market-filter-all",
            crate::trf!("全部 {}", "All {}", total),
            matches!(filter, MarketFilter::All),
            MarketFilter::All,
            cx,
        ))
        .child(market_filter_chip(
            "market-filter-installed",
            crate::trf!("已安装 {}", "Installed {}", installed),
            matches!(filter, MarketFilter::Installed),
            MarketFilter::Installed,
            cx,
        ));
    for category in categories {
        let count = cards
            .iter()
            .filter(|card| card.item.category.trim() == category.as_str())
            .count();
        let id = SharedString::from(format!("market-filter-cat-{}", category));
        let selected = matches!(&filter, MarketFilter::Category(name) if name == &category);
        let next = MarketFilter::Category(category.clone());
        row = row.child(
            chip_button(id, format!("{category} {count}"), selected).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.market_filter = next.clone();
                    this.market_source_open = false;
                    cx.notify();
                },
            )),
        );
    }
    row.child(div().flex_1())
        .child(market_source_picker(app, cx))
        .into_any_element()
}

/// 分类那一枚 chip。
fn market_filter_chip(
    id: &'static str,
    label: impl Into<SharedString>,
    selected: bool,
    next: MarketFilter,
    cx: &mut Context<App>,
) -> Stateful<Div> {
    chip_button(SharedString::from(id), label, selected).on_click(cx.listener(
        move |this, _, _, cx| {
            this.market_filter = next.clone();
            this.market_source_open = false;
            cx.notify();
        },
    ))
}

/// 市场页上那种小 chip 按钮（选中态主色）。
fn chip_button(id: SharedString, label: impl Into<SharedString>, selected: bool) -> Stateful<Div> {
    h_flex()
        .id(id)
        .h(px(22.))
        .px(px(9.))
        .items_center()
        .flex_shrink_0()
        .rounded(px(999.))
        .border_1()
        .border_color(c(if selected { theme::BRAND_50 } else { theme::LINE }))
        .bg(c(if selected {
            theme::BRAND_50
        } else {
            theme::SURFACE
        }))
        .cursor_pointer()
        .child(ui::t(
            label,
            11.,
            if selected {
                theme::BRAND_600
            } else {
                theme::INK_3
            },
        ))
}

/// 来源下拉：自动 / 组织内 · XX / 国内 · CNB / 国际 · GitHub。
fn market_source_picker(app: &mut App, cx: &mut Context<App>) -> AnyElement {
    let source = app.market_source();
    let open = app.market_source_open;
    let org = app.team_login.team_tag();
    let in_team = app.team_login.in_team_space();
    let org_items = if in_team { app.org_market_items().len() } else { 0 };
    let public_items = app.market_items.len();
    let loading = app.market_loading;

    let button = h_flex()
        .id("market-source-button")
        .h(px(28.))
        .px(px(9.))
        .gap(px(6.))
        .items_center()
        .flex_shrink_0()
        .rounded(px(7.))
        .border_1()
        .border_color(c(if open { theme::BRAND } else { theme::LINE }))
        .bg(c(if open {
            theme::BRAND_50
        } else {
            theme::SURFACE
        }))
        .cursor_pointer()
        .child(ui::icon(IconName::Globe, 12., theme::INK_4))
        .child(ui::t(
            source_display_label(source, org.as_deref()),
            11.5,
            if open { theme::BRAND_600 } else { theme::INK_2 },
        ))
        .child(ui::icon(IconName::ChevronDown, 11., theme::INK_3))
        .on_click(cx.listener(|this, _, _, cx| {
            this.market_source_open = !this.market_source_open;
            cx.notify();
        }));

    let mut wrap = div().relative().child(button);
    if !open {
        return wrap.into_any_element();
    }

    let mut menu = v_flex()
        .id("market-source-menu")
        .absolute()
        .top(px(32.))
        .right(px(0.))
        .w(px(268.))
        .p(px(6.))
        .gap(px(1.))
        .rounded(px(11.))
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .shadow_md()
        .occlude()
        .child(
            div().px(px(8.)).py(px(4.)).child(ui::t(
                tr("市场来源", "Market source"),
                10.5,
                theme::INK_4,
            )),
        );

    // 「自动」：组织内优先，再补公开来源。
    let auto_note = if in_team {
        tr(
            "组织内优先，再补国内 · CNB；CNB 取不到换 GitHub",
            "Org first, then CNB; falls back to GitHub",
        )
    } else {
        tr(
            "先试国内 · CNB，取不到再试国际 · GitHub",
            "Tries CNB first, falls back to GitHub",
        )
    };
    menu = menu.child(source_option(
        "market-source-auto",
        tr("自动", "Auto"),
        None,
        None,
        source == MarketSource::Auto,
        auto_note,
        true,
        cx,
    ));

    if in_team {
        menu = menu.child(source_option(
            "market-source-org",
            source_display_label(MarketSource::Org, org.as_deref()),
            None,
            Some(crate::trf!("{} 个", "{} items", org_items)),
            source == MarketSource::Org,
            "",
            true,
            cx,
        ));
    }

    let public_note = if loading {
        crate::trf!("正在抓取…", "Fetching…")
    } else if public_items == 0 {
        crate::trf!("还没抓到", "Not fetched yet")
    } else {
        crate::trf!("{} 个", "{} items", public_items)
    };
    let _ = public_note;
    menu = menu
        .child(source_option(
            "market-source-cnb",
            MarketSource::Cnb.label(),
            None,
            Some(crate::trf!("{} 个", "{} items", public_items)),
            source == MarketSource::Cnb,
            "",
            true,
            cx,
        ))
        .child(source_option(
            "market-source-github",
            MarketSource::Github.label(),
            None,
            Some(crate::trf!("{} 个", "{} items", public_items)),
            source == MarketSource::Github,
            "",
            true,
            cx,
        ))
        .child(
            div()
                .h(px(1.))
                .my(px(4.))
                .mx(px(4.))
                .bg(c(theme::LINE_SOFT)),
        )
        .child(
            h_flex()
                .id("market-source-refresh")
                .gap(px(8.))
                .items_center()
                .px(px(8.))
                .py(px(7.))
                .rounded(px(8.))
                .cursor_pointer()
                .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
                .child(ui::icon(IconName::RefreshCw, 13., theme::INK_4))
                .child(ui::t(
                    tr("刷新来源列表", "Refresh sources"),
                    12.,
                    theme::INK_2,
                ))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.market_source_open = false;
                    this.market_fetched_at = None;
                    this.sync_market(cx);
                    cx.notify();
                })),
        );

    wrap = wrap.child(menu);
    wrap.into_any_element()
}

/// 来源下拉里的一行：勾选态 + 名字 + 右边数量 + 下面一句说明。
#[allow(clippy::too_many_arguments)]
fn source_option(
    id: &'static str,
    label: impl Into<SharedString>,
    _badge: Option<&'static str>,
    meta: Option<String>,
    selected: bool,
    note: &'static str,
    enabled: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    let label = label.into();
    let id_string = SharedString::from(id);
    let is_org = id.contains("org");
    let is_cnb = id.contains("cnb");
    let is_github = id.contains("github");
    let picked = if is_org {
        Some(MarketSource::Org)
    } else if is_cnb {
        Some(MarketSource::Cnb)
    } else if is_github {
        Some(MarketSource::Github)
    } else {
        Some(MarketSource::Auto)
    };

    let mut row = h_flex()
        .id(id_string.clone())
        .gap(px(8.))
        .items_center()
        .px(px(8.))
        .py(px(7.))
        .rounded(px(8.))
        .when(selected, |s| s.bg(c(theme::BRAND_50)))
        .when(enabled, |s| {
            s.cursor_pointer().hover(|s| s.bg(c(theme::SURFACE_SOFT)))
        })
        .when(!enabled, |s| s.opacity(0.55));

    row = row.child(if selected {
        ui::icon(IconName::Check, 13., theme::BRAND_600).into_any_element()
    } else {
        div()
            .size(px(13.))
            .rounded(px(999.))
            .border_1()
            .border_color(c(theme::LINE))
            .into_any_element()
    });
    row = row.child(
        div().flex_1().min_w_0().child(ui::t(
            label,
            12.,
            if selected {
                theme::BRAND_600
            } else {
                theme::INK
            },
        )),
    );
    if let Some(meta) = meta {
        row = row.child(ui::t(meta, 10.5, theme::INK_4));
    }
    if enabled {
        if let Some(pick) = picked {
            row = row.on_click(cx.listener(move |this, _, _, cx| {
                this.set_market_source(pick, cx);
            }));
        }
    }

    let mut out = v_flex().gap(px(0.)).child(row);
    if !note.is_empty() {
        out = out.child(
            div().pl(px(30.)).pb(px(4.)).child(ui::t(note, 10.5, theme::INK_4)),
        );
    }
    out.into_any_element()
}

/// 来源按钮上那行字：自动 / 组织内 · 星辰科技 / 国内 · CNB / 国际 · GitHub。
fn source_display_label(source: MarketSource, org: Option<&str>) -> String {
    match source {
        MarketSource::Auto => tr("自动", "Auto").to_string(),
        MarketSource::Org => match org {
            Some(org) if !org.trim().is_empty() => {
                crate::trf!("组织内 · {}", "Org · {}", org.trim())
            }
            _ => tr("组织内", "Org").to_string(),
        },
        MarketSource::Cnb => MarketSource::Cnb.label().to_string(),
        MarketSource::Github => MarketSource::Github.label().to_string(),
    }
}

/// 市场里的一张卡片：名字（组织内条目上面挂组织 tag）、来源徽标、说明、仓库行、
/// 操作区（安装 / 打开，已装的换成已安装 + 卸载）。
fn market_card(
    app: &mut App,
    card: &crate::app::MarketCard,
    cx: &mut Context<App>,
) -> AnyElement {
    let item = card.item.clone();
    let id = item.id.clone();
    let name = item.title();
    let desc = item.desc.clone();
    let badge = item.host.badge();
    let (badge_bg, badge_fg) = match item.host {
        crate::core::market::MarketHost::Org => (theme::VIOLET_50, theme::VIOLET),
        crate::core::market::MarketHost::Cnb => (theme::BRAND_50, theme::BRAND_600),
        crate::core::market::MarketHost::Github => (theme::SURFACE_SOFT, theme::INK_3),
    };
    let repo_line = item.repo_line();
    let kind_label = item.kind.label();
    let org = if item.org.trim().is_empty() {
        None
    } else {
        Some(item.org.clone())
    };

    let mut top = h_flex().w_full().justify_between().items_center().gap(px(6.));
    top = top.child(
        div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .child(ui::tb(name.clone(), 13., theme::INK, ui::ui_medium())),
    );
    top = top.child(ui::pill(
        kind_label,
        if item.kind == crate::apps::AppKind::Plugin {
            theme::BRAND_50
        } else {
            theme::SURFACE_SOFT
        },
        if item.kind == crate::apps::AppKind::Plugin {
            theme::BRAND_600
        } else {
            theme::INK_3
        },
    ));

    let mut body = ui::card().w(px(228.)).p(px(14.)).gap(px(8.)).flex().flex_col();
    if let Some(org) = org.clone() {
        body = body.child(org_tag(&org));
    }
    body = body.child(top).child(ui::t(desc, 11., theme::INK_4));
    if !repo_line.is_empty() {
        body = body.child(
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .child(ui::mono(repo_line, 10.5, theme::INK_4)),
        );
    }
    body = body.child(
        h_flex()
            .gap(px(6.))
            .items_center()
            .child(ui::pill(badge, badge_bg, badge_fg))
            .when(card.installed, |s| {
                s.child(ui::pill(
                    tr("已安装", "Installed"),
                    theme::GREEN_50,
                    theme::GREEN_INK,
                ))
            }),
    );

    let mut acts = h_flex().gap(px(6.)).items_center();
    if card.installed {
        if item.kind == crate::apps::AppKind::Plugin {
            acts = acts
                .child(ui::t(
                    if card.enabled {
                        tr("已启用", "Enabled")
                    } else {
                        tr("已停用", "Disabled")
                    },
                    11.,
                    if card.enabled {
                        theme::GREEN_INK
                    } else {
                        theme::INK_4
                    },
                ))
                .child(div().flex_1())
                .child(
                    mini_btn(
                        SharedString::from(format!("market-uninstall-{id}")),
                        tr("卸载", "Uninstall"),
                    )
                    .on_click(cx.listener({
                        let id = id.clone();
                        move |this, _, _, cx| this.uninstall_app(&id, cx)
                    })),
                );
        } else {
            acts = acts.child(
                ui::btn_primary(
                    "market-app-open",
                    tr("打开", "Open"),
                )
                .id(SharedString::from(format!("market-open-{id}")))
                .on_click(cx.listener({
                    let id = id.clone();
                    move |this, _, window, cx| this.open_app(&id, window, cx)
                })),
            );
        }
    } else {
        acts = acts.child(
            ui::btn_primary("market-install", tr("安装", "Install"))
                .id(SharedString::from(format!("market-install-{id}")))
                .on_click(cx.listener({
                    let id = id.clone();
                    move |this, _, _, cx| this.install_market_item(&id, cx)
                })),
        );
    }
    let _ = &mut *app;
    body.child(acts).into_any_element()
}

/// 组织内条目的那一枚 tag：`组织内 · 星辰科技`。
fn org_tag(org: &str) -> AnyElement {
    let label = crate::trf!("组织内 · {}", "Org · {}", org.trim());
    h_flex()
        .gap(px(4.))
        .items_center()
        .child(ui::pill(label, theme::VIOLET_50, theme::VIOLET))
        .into_any_element()
}

/// 「应用」页的一个标签页：名字 + 数量，选中的下面有一条主色横线。
fn apps_tab(
    id: &'static str,
    label: &'static str,
    count: usize,
    active: bool,
    tab: AppsTab,
    cx: &mut Context<App>,
) -> Stateful<Div> {
    v_flex()
        .id(id)
        .h(px(32.))
        .justify_end()
        .gap(px(6.))
        .cursor_pointer()
        .child(
            h_flex()
                .gap(px(6.))
                .items_center()
                .child(ui::tb(
                    label,
                    12.5,
                    if active { theme::BRAND_600 } else { theme::INK_3 },
                    if active {
                        ui::ui_semibold()
                    } else {
                        ui::ui_medium()
                    },
                ))
                .child(ui::pill(
                    count.to_string(),
                    if active {
                        theme::BRAND_50
                    } else {
                        theme::SURFACE_SOFT
                    },
                    if active { theme::BRAND_600 } else { theme::INK_3 },
                )),
        )
        .child(
            div()
                .w_full()
                .h(px(2.))
                .rounded(px(1.))
                .when(active, |s| s.bg(c(theme::BRAND))),
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            this.normal_apps_tab = tab;
            this.apps_menu = None;
            // 换页签时把市场的筛选与来源下拉收回去，别把上一页的筛选带过去。
            this.market_filter = MarketFilter::All;
            this.market_source_open = false;
            cx.notify();
        }))
}

/// 团队成员 / 自己做的小应用：注册表里有就按注册表画（名字 + 分类），一条都没有
/// 的时候退回静态示例卡片（新装上的客户端 / 空项目）。
fn my_apps_grid(app: &mut App, cx: &mut Context<App>) -> AnyElement {
    let registry = app.installed_apps();
    if !registry.is_empty() {
        return registry_apps_grid(app, cx, registry);
    }
    let apps = recent_apps();
    let mut grid = div().w_full().flex().flex_wrap().gap(px(12.));
    for (index, (name, desc, when, hue, letter)) in apps.into_iter().enumerate() {
        let menu_open = app.apps_menu.as_deref() == Some(name);
        let entity = cx.entity();
        let mut tile = v_flex()
            .id(("normal-app", index))
            .relative()
            .w(px(174.))
            .items_center()
            .gap(px(8.))
            .pt(px(16.))
            .pb(px(12.))
            .px(px(10.))
            .rounded(px(12.))
            .border_1()
            .border_color(c(if menu_open {
                theme::BRAND
            } else {
                theme::LINE
            }))
            .bg(c(theme::SURFACE))
            .child(app_mark(letter, 42., hue))
            .child(
                div()
                    .max_w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(ui::tb(name, 12., theme::INK, ui::ui_medium())),
            )
            .child(
                div()
                    .id(("normal-app-more", index))
                    .absolute()
                    .top(px(6.))
                    .right(px(6.))
                    .size(px(20.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .when(menu_open, |s| s.bg(c(theme::SURFACE_SOFT)))
                    .child(ui::icon(IconName::Ellipsis, 13., theme::INK_4))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.apps_menu = if this.apps_menu.as_deref() == Some(name) {
                            None
                        } else {
                            Some(name.to_string())
                        };
                        cx.notify();
                    })),
            )
            // 右键菜单与「⋯ 更多」是同一套动作（打开 / 添加到对话 / 复制应用名）。
            .context_menu(app_context_menu(entity, name, desc));
        if menu_open {
            tile = tile.child(app_more_menu(name, desc, cx));
        }
        grid = grid.child(tile);
    }
    v_flex()
        .w_full()
        .gap(px(12.))
        .child(grid)
        .child(plugin_manager(app, cx))
        .into_any_element()
}

/// 「我的应用」里按注册表画的小应用宫格：一个应用一张卡片（名字 + 分类），
/// 右上角「⋯ 更多」，右键与「⋯」共用同一套动作。
fn registry_apps_grid(
    app: &mut App,
    cx: &mut Context<App>,
    apps: Vec<crate::apps::AppEntry>,
) -> AnyElement {
    let mut grid = div().w_full().flex().flex_wrap().gap(px(12.));
    for (index, entry) in apps.into_iter().enumerate() {
        let id = entry.id().to_string();
        let name = entry.panel_title();
        let subtitle = category_line(&entry);
        let menu_open = app.apps_menu.as_deref() == Some(id.as_str());
        let letter: String = name.chars().take(1).collect();
        let org = entry.org().map(str::to_string);
        let mut tile = v_flex()
            .id(("registry-app", index))
            .relative()
            .w(px(174.))
            .items_center()
            .gap(px(8.))
            .pt(px(16.))
            .pb(px(12.))
            .px(px(10.))
            .rounded(px(12.))
            .border_1()
            .border_color(c(if menu_open { theme::BRAND } else { theme::LINE }))
            .bg(c(theme::SURFACE))
            .cursor_pointer()
            .child(app_mark(&letter, 42., theme::BRAND))
            .when(org.is_some(), |s| s.child(org_tag(org.as_deref().unwrap_or(""))))
            .child(
                div()
                    .max_w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(ui::tb(name.clone(), 12., theme::INK, ui::ui_medium())),
            )
            .child(ui::t(subtitle, 10.5, theme::INK_4))
            .child(
                div()
                    .id(("registry-app-open", index))
                    .absolute()
                    .top(px(6.))
                    .right(px(6.))
                    .size(px(20.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .child(ui::icon(IconName::Ellipsis, 13., theme::INK_4))
                    .on_click(cx.listener({
                        let id = id.clone();
                        move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.apps_menu = if this.apps_menu.as_deref() == Some(id.as_str()) {
                                None
                            } else {
                                Some(id.clone())
                            };
                            cx.notify();
                        }
                    })),
            )
            // 点卡片就是打开这个应用（与 dock 栏图标、「打开应用」同一件事）。
            .on_click(cx.listener({
                let id = id.clone();
                move |this, _, window, cx| {
                    this.apps_menu = None;
                    this.open_app(&id, window, cx);
                }
            }));
        if menu_open {
            tile = tile.child(registry_app_menu(&entry, cx));
        }
        grid = grid.child(tile);
    }
    grid.into_any_element()
}

/// 卡片与插件行上那句副标题：`应用 · 数据源` / `插件 · 自动化 · 无界面`。
fn category_line(entry: &crate::apps::AppEntry) -> String {
    let kind = entry.manifest.kind.label();
    let category = entry.manifest.category.trim();
    if category.is_empty() {
        kind.to_string()
    } else {
        format!("{kind} · {category}")
    }
}

/// 「我的应用」卡片上「⋯」展开的菜单：打开应用 / 添加到对话 / 复制应用名 /
/// 停用这个图标 / 卸载插件（后两项跟着应用的状态出现）。
fn registry_app_menu(entry: &crate::apps::AppEntry, cx: &mut Context<App>) -> AnyElement {
    let id = entry.id().to_string();
    let name = entry.panel_title();
    let plugin = entry.manifest.kind == crate::apps::AppKind::Plugin;
    let pinned = entry.shows_dock_icon();
    let row_id = |suffix: &str| SharedString::from(format!("registry-app-menu-{suffix}-{id}"));
    let mut menu = v_flex()
        .id(row_id("panel"))
        .absolute()
        .top(px(28.))
        .right(px(6.))
        .w(px(184.))
        .p(px(6.))
        .rounded(px(11.))
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .shadow_md()
        .gap(px(1.))
        .occlude()
        .child(app_menu_row(
            row_id("open"),
            IconName::ExternalLink,
            tr("打开应用", "Open app"),
            false,
            cx,
            Box::new({
                let id = id.clone();
                move |this, window, cx| {
                    this.apps_menu = None;
                    this.open_app(&id, window, cx);
                }
            }),
        ))
        .child(app_menu_row(
            row_id("add"),
            IconName::MessageSquarePlus,
            tr("添加到对话", "Add to conversation"),
            false,
            cx,
            Box::new({
                let name = name.clone();
                move |this, window, cx| {
                    let block = format!("应用：{name}\n");
                    crate::views::git_panel::append_composer_snippet(this, &block, window, cx);
                    this.apps_menu = None;
                    this.normal_nav = NormalNav::Generate;
                    cx.notify();
                }
            }),
        ))
        .child(
            div()
                .h(px(1.))
                .my(px(4.))
                .mx(px(4.))
                .bg(c(theme::LINE_SOFT)),
        )
        .child(app_menu_row(
            row_id("copy"),
            IconName::Copy,
            tr("复制应用名", "Copy app name"),
            false,
            cx,
            Box::new({
                let name = name.clone();
                let id = id.clone();
                move |this, _, cx| {
                    this.apps_menu = None;
                    this.copy_with_feedback(format!("app:{id}"), name.clone(), cx);
                }
            }),
        ));
    if pinned {
        menu = menu.child(app_menu_row(
            row_id("hide"),
            IconName::EyeOff,
            tr("停用这个图标", "Hide this dock icon"),
            false,
            cx,
            Box::new({
                let id = id.clone();
                move |this, _, cx| {
                    this.apps_menu = None;
                    this.toggle_app_dock_icon(&id, cx);
                }
            }),
        ));
    }
    if plugin {
        menu = menu.child(app_menu_row(
            row_id("remove"),
            IconName::Trash,
            tr("卸载插件", "Uninstall plugin"),
            true,
            cx,
            Box::new({
                let id = id.clone();
                move |this, _, cx| {
                    this.apps_menu = None;
                    this.uninstall_app(&id, cx);
                }
            }),
        ));
    }
    menu.into_any_element()
}

/// 「我的应用 › 插件」：装进来的插件一行一条，启用开关 / dock 栏图标 / 升级 / 卸载
/// 都在这一行（设计稿 B 屏）。
fn plugin_manager(app: &mut App, cx: &mut Context<App>) -> AnyElement {
    let plugins = app.installed_plugins();
    if plugins.is_empty() {
        return div().into_any_element();
    }
    v_flex()
        .w_full()
        .gap(px(8.))
        .child(ui::eyebrow(
            crate::trf!("插件 · 已装 {} 个", "Plugins · {} installed", plugins.len()),
            theme::INK_4,
        ))
        .children(
            plugins
                .into_iter()
                .map(|entry| plugin_row(app, &entry, cx)),
        )
        .into_any_element()
}

/// 插件管理的一行。
fn plugin_row(
    app: &mut App,
    entry: &crate::apps::AppEntry,
    cx: &mut Context<App>,
) -> AnyElement {
    let id = entry.id().to_string();
    let title = entry.panel_title();
    let version = entry.manifest.version.clone();
    let has_ui = entry.manifest.has_ui;
    let enabled = entry.enabled();
    let upgradable = entry.upgradable();
    let pinned = entry
        .state
        .as_ref()
        .is_some_and(|state| state.dock_pinned);
    let org = entry.org().map(str::to_string);
    let mut meta = crate::trf!("已安装 v{version}", "Installed v{version}", version = version);
    if !has_ui {
        meta.push_str(&crate::trf!(" · 无界面", " · no UI"));
    }
    let toggle_id = SharedString::from(format!("plugin-enable-{id}"));
    let toggle = div()
        .id(toggle_id)
        .h(px(20.))
        .w(px(34.))
        .rounded(px(999.))
        .bg(c(if enabled { theme::BRAND } else { theme::LINE }))
        .flex()
        .items_center()
        .px(px(2.))
        .cursor_pointer()
        .child(
            div()
                .size(px(16.))
                .rounded(px(999.))
                .bg(c(theme::SURFACE)),
        )
        .on_click(cx.listener({
            let id = id.clone();
            move |this, _, _, cx| this.toggle_app_enabled(&id, cx)
        }));

    let mut row = h_flex()
        .id(SharedString::from(format!("plugin-row-{id}")))
        .w_full()
        .gap(px(10.))
        .items_center()
        .px(px(12.))
        .py(px(10.))
        .rounded(px(10.))
        .border_1()
        .border_color(c(theme::LINE))
        .bg(c(theme::SURFACE))
        .child(app_mark(
            &title.chars().take(1).collect::<String>(),
            30.,
            theme::VIOLET,
        ))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .when(org.is_some(), |s| s.child(org_tag(org.as_deref().unwrap_or(""))))
                .child(ui::tb(title, 12.5, theme::INK, ui::ui_medium()))
                .child(ui::t(meta, 11., theme::INK_4)),
        )
        .child(
            h_flex()
                .gap(px(6.))
                .items_center()
                .child(ui::t(
                    crate::trf!("启用", "Enabled"),
                    11.,
                    theme::INK_4,
                ))
                .child(toggle),
        );
    if has_ui {
        let label = if pinned {
            crate::trf!("dock 栏图标：开", "Dock icon: on")
        } else {
            crate::trf!("dock 栏图标：关", "Dock icon: off")
        };
        row = row.child(
            mini_btn(SharedString::from(format!("plugin-dock-{id}")), label).on_click(
                cx.listener({
                    let id = id.clone();
                    move |this, _, _, cx| this.toggle_app_dock_icon(&id, cx)
                }),
            ),
        );
    }
    if upgradable {
        let next = entry.manifest.version.clone();
        row = row.child(
            mini_btn(
                SharedString::from(format!("plugin-upgrade-{id}")),
                crate::trf!("升级到 v{next}", "Upgrade to v{next}", next = next),
            )
            .bg(c(theme::BRAND_50))
            .border_color(c(theme::BRAND_50))
            .on_click(cx.listener({
                let id = id.clone();
                move |this, _, _, cx| this.upgrade_app(&id, cx)
            })),
        );
    }
    row.child(
        mini_btn(
            SharedString::from(format!("plugin-uninstall-{id}")),
            crate::trf!("卸载", "Uninstall"),
        )
        .on_click(cx.listener({
            let id = id.clone();
            move |this, _, _, cx| this.uninstall_app(&id, cx)
        })),
    )
    .into_any_element()
}

/// 插件行上的小按钮（动态 id，样式对齐 `ui::btn_outline` 的小一号）。
fn mini_btn(id: SharedString, label: impl Into<SharedString>) -> Stateful<Div> {
    h_flex()
        .id(id)
        .h(px(26.))
        .px(px(9.))
        .gap(px(5.))
        .items_center()
        .flex_shrink_0()
        .rounded(px(7.))
        .border_1()
        .border_color(c(theme::LINE))
        .bg(c(theme::SURFACE))
        .cursor_pointer()
        .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
        .child(ui::t(label, 11.5, theme::INK_2))
}

/// 卡片「⋯ 更多」展开的菜单：绝对定位在卡片右上角下面。
fn app_more_menu(
    name: &'static str,
    desc: &'static str,
    cx: &mut Context<App>,
) -> AnyElement {
    v_flex()
        .id(SharedString::from(format!("normal-app-menu-{name}")))
        .absolute()
        .top(px(28.))
        .right(px(6.))
        .w(px(184.))
        .p(px(6.))
        .rounded(px(11.))
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .shadow_md()
        .gap(px(1.))
        .occlude()
        .child(app_menu_row(
            SharedString::from(format!("normal-app-menu-open-{name}")),
            IconName::ExternalLink,
            tr("打开应用", "Open app"),
            false,
            cx,
            Box::new(move |this, _window, cx| {
                this.normal_notice = Some(crate::trf!("已打开「{name}」", "Opened {name}"));
                this.apps_menu = None;
                this.normal_nav = NormalNav::Generate;
                cx.notify();
            }),
        ))
        .child(app_menu_row(
            SharedString::from(format!("normal-app-menu-add-{name}")),
            IconName::MessageSquarePlus,
            tr("添加到对话", "Add to conversation"),
            false,
            cx,
            Box::new(move |this, window, cx| {
                let block = format!("应用：{name}（{desc}）\n");
                crate::views::git_panel::append_composer_snippet(this, &block, window, cx);
                this.apps_menu = None;
                this.normal_nav = NormalNav::Generate;
                cx.notify();
            }),
        ))
        .child(
            div()
                .h(px(1.))
                .my(px(4.))
                .mx(px(4.))
                .bg(c(theme::LINE_SOFT)),
        )
        .child(app_menu_row(
            SharedString::from(format!("normal-app-menu-copy-{name}")),
            IconName::Copy,
            tr("复制应用名", "Copy app name"),
            false,
            cx,
            Box::new(move |this, _window, cx| {
                this.copy_with_feedback(format!("app:{name}"), name.to_string(), cx);
                this.apps_menu = None;
                cx.notify();
            }),
        ))
        .into_any_element()
}

/// 「⋯ 更多」菜单里的一行。
fn app_menu_row(
    id: SharedString,
    icon: IconName,
    label: &'static str,
    danger: bool,
    cx: &mut Context<App>,
    action: Box<dyn Fn(&mut App, &mut Window, &mut Context<App>)>,
) -> Stateful<Div> {
    h_flex()
        .id(id)
        .h(px(30.))
        .w_full()
        .px(px(8.))
        .gap(px(8.))
        .items_center()
        .rounded(px(7.))
        .cursor_pointer()
        .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
        .child(ui::icon(
            icon,
            13.,
            if danger { theme::RED_INK } else { theme::INK_3 },
        ))
        .child(ui::t(
            label,
            12.,
            if danger { theme::RED_INK } else { theme::INK_2 },
        ))
        .on_click(cx.listener(move |this, _, window, cx| action(this, window, cx)))
}

/// 页头右侧的「显示范围」胶囊（团队版下显示应用列表当前的范围）。
fn app_scope_chip(app: &App) -> AnyElement {
    ui::h_flex()
        .h(px(24.))
        .px(px(9.))
        .gap(px(5.))
        .items_center()
        .flex_shrink_0()
        .rounded(px(999.))
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .child(ui::icon(IconName::Users, 12., theme::INK_3))
        .child(ui::t(
            crate::trf!(
                "显示范围：{}",
                "Scope: {}",
                app.prefs.team_app_scope.label()
            ),
            11.,
            theme::INK_3,
        ))
        .into_any_element()
}

/// 「我的应用」里一张卡片的右键菜单。应用本身还只是本地的示例条目（没有真正的
/// 运行时会话），所以菜单里只放这三件当下真能做到的事。
fn app_context_menu(
    app: Entity<App>,
    name: &'static str,
    desc: &'static str,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    move |menu, _, _| {
        let app_open = app.clone();
        let app_add = app.clone();
        let app_copy = app.clone();
        menu.item(
            PopupMenuItem::new(tr("打开应用", "Open app"))
                .icon(IconName::ExternalLink)
                .on_click(move |_, _, cx| {
                    app_open.update(cx, |this, cx| {
                        this.normal_notice =
                            Some(crate::trf!("已打开「{name}」", "Opened {name}"));
                        this.normal_nav = NormalNav::Generate;
                        cx.notify();
                    });
                }),
        )
        .item(
            PopupMenuItem::new(tr("添加到对话", "Add to conversation"))
                .icon(IconName::MessageSquarePlus)
                .on_click(move |_, window, cx| {
                    app_add.update(cx, |this, cx| {
                        let block = format!("应用：{name}（{desc}）\n");
                        crate::views::git_panel::append_composer_snippet(
                            this, &block, window, cx,
                        );
                        this.normal_nav = NormalNav::Generate;
                        cx.notify();
                    });
                }),
        )
        .separator()
        .item(
            PopupMenuItem::new(tr("复制应用名", "Copy app name"))
                .icon(IconName::Copy)
                .on_click(move |_, _, cx| {
                    app_copy.update(cx, |this, cx| {
                        this.copy_with_feedback(
                            format!("app:{name}"),
                            name.to_string(),
                            cx,
                        );
                    });
                }),
        )
    }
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

fn help_page() -> AnyElement {
    let faqs = [
        (crate::ui::i18n::tr("怎么开始做第一个应用？", "How do I build my first app?"), crate::ui::i18n::tr("在「对话生成」里输入一句话，例如“一个客户跟进表”，然后点击生成应用。", "Enter a sentence in Generate, e.g. a customer follow-up table, then click Generate app.")),
        (crate::ui::i18n::tr("我的数据保存在哪里？", "Where is my data stored?"), crate::ui::i18n::tr("应用、对话与配置都保存在这台电脑的本地目录中，不会自动上传。", "Apps, chats and settings are stored in a local directory on this computer and are not uploaded automatically.")),
        (crate::ui::i18n::tr("预览面板为什么关闭后就没了？", "Why does the preview disappear after closing?"), crate::ui::i18n::tr("预览与应用只在打开时运行，关闭面板后会释放占用的资源，下一次打开再启动。", "Previews and mini apps run only while open; closing the panel frees resources and the next open starts them again.")),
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
