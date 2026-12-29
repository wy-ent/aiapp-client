//! 代码页外壳：左边一列文件树侧栏（工作区文件树 + AI 已修改 + 设置），右边是
//! 46px 顶栏、内容区（工作台 / Git / 远程 / 设置）与工作台底部的 26px 状态栏。
//!
//! Layout:  [ 侧栏：文件树 / 设置 ] | [ topbar / content / status ]
//!
//! 代码页以前还分 SOLO（聊天列表 + 对话）与 IDE（文件树 + 编辑区 + 对话列）两种
//! 视图，左上角有两段开关；现在只剩这一套：工作台就是文件树 + 代码编辑 + 右侧
//! 对话区（整列可以收起）。右侧对话区里对话列表与对话界面是并排的两栏，不再
//! 一栏压一栏；对话界面在 AI 页那边是同一份渲染。

use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use std::collections::HashSet;
use std::time::Duration;

use crate::app::{App, DevTab, ProjectTab, RemoteScreen, RightDockTab};
use crate::chat;
use crate::core::prefs::UiMode;
use crate::ui::theme;
use crate::ui::{self, c};

/// How narrow / wide the sidebar (chat list, file tree, …) may be dragged. The
/// current width lives in `prefs.dev_sidebar_width`; the default is 288
/// (`core::prefs::Prefs::default`).
const SIDEBAR_MIN_W: f32 = 200.;
const SIDEBAR_MAX_W: f32 = 520.;
/// How narrow / wide the docked browser column on the right may be dragged. The
/// current width lives in `prefs.browser_width`.
const BROWSER_MIN_W: f32 = 300.;
const BROWSER_MAX_W: f32 = 820.;
/// 右侧对话列的宽度范围：默认宽度沿用 `prefs.ai_panel_width`。
const CHAT_COL_MIN_W: f32 = 260.;
const CHAT_COL_MAX_W: f32 = 560.;
/// 右侧对话区内「对话列表」那一栏的宽度范围：列表在左、当前对话在右，两栏并排，
/// 不再是列表压在对话上面。宽度可拖动，当前宽度存在 `prefs.ide_chat_list_width`
/// （默认 216，见 `core::prefs::Prefs::default`）。
const CHAT_LIST_MIN_W: f32 = 160.;
const CHAT_LIST_MAX_W: f32 = 360.;
const TOPBAR_H: f32 = 46.;
const STATUSBAR_H: f32 = 26.;
/// 左侧会话列表的标题字号：列表只有标题一行，字比正文略大一点更好认。
const CONV_TITLE_FONT: f32 = 13.;

pub fn render(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    // 正在看的对话清掉「回复完了」的绿点：对话在右侧对话列里，整列收起就不算在看。
    if app.dev_tab == DevTab::Workbench && app.ide_chat_col_open {
        app.clear_active_conversation_unread(cx);
    }
    // Sidebar width: the drag result while there is one, else the saved
    // preference. It is written back to `prefs` once the drag has ended, so the
    // width survives a restart.
    let sidebar_w = ui::split::panel_width(
        &app.dev_split,
        0,
        app.prefs
            .dev_sidebar_width
            .clamp(SIDEBAR_MIN_W, SIDEBAR_MAX_W),
        cx,
    );
    if !ui::split::is_resizing(&app.dev_split, cx)
        && (sidebar_w - app.prefs.dev_sidebar_width).abs() > 0.5
    {
        app.prefs.dev_sidebar_width = sidebar_w;
        let _ = crate::core::prefs::save_prefs(&app.prefs);
    }
    let sidebar = ide_sidebar(app, window, cx);
    // 代码页一直有顶栏（运行、预览、对话、AI↗ 都在上面）。
    let topbar = top_bar(app, window, cx);
    // 工作台是代码编辑区 + 右侧对话列；Git / 远程 / 项目详情 / 设置是整页。
    let content: AnyElement = match app.dev_tab {
        DevTab::Workbench => ide_workbench(app, window, cx),
        DevTab::Git => git_page(app, window, cx),
        DevTab::Remote => crate::views::remote::render(app, window, cx),
        DevTab::Settings => crate::views::settings::render(app, window, cx),
        DevTab::Project => crate::views::project::render(app, window, cx),
    };
    let content = dock_right_panel(app, window, content, cx);

    // Sidebar | (topbar / content), split by a draggable handle: the sidebar
    // width is what the user last dragged it to. 状态栏（分支 / 语言服务）只贴在
    // 代码编辑区底部，这里不再铺一条。
    let mut root = div()
        .size_full()
        .relative()
        .bg(c(theme::SURFACE))
        .child(
            h_resizable("developer-root")
                .with_state(&app.dev_split)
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
        );

    // Overlay menus (more).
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
    if let Some(parent) = app.open_subproject_for.clone() {
        let (parent_name, remote_host) = app
            .chat
            .projects
            .iter()
            .find(|project| project.path == parent)
            .map(|project| {
                (
                    project.name.clone(),
                    project.remote.as_ref().map(|remote| remote.host_name.clone()),
                )
            })
            .unwrap_or_else(|| (parent.clone(), None));
        let candidates = app.subproject_candidates.clone();
        root = root.child(subproject_dialog(
            &parent_name,
            remote_host.as_deref(),
            app.subproject_loading,
            app.subproject_error.as_deref(),
            &candidates,
            cx,
        ));
    }
    if let Some(conv_id) = app.conversation_delete_confirm.clone() {
        let (title, archived) = app
            .chat
            .conversation(&conv_id)
            .map(|conv| (conv.title.clone(), conv.archived))
            .unwrap_or_default();
        root = root.child(conversation_delete_dialog(&conv_id, &title, archived, cx));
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
    // 状态栏上方的分支下拉（只有代码页的代码编辑区有状态栏）。
    if app.branch_menu_open && app.dev_tab == DevTab::Workbench {
        root = root
            .child(
                div()
                    .id("branch-menu-backdrop")
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .occlude()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.branch_menu_open = false;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .absolute()
                    .left(px(sidebar_w + 10.))
                    .bottom(px(34.))
                    .child(branch_menu(app, cx)),
            );
    }

    root.into_any_element()
}

/// 右侧停靠面板：预览 / 终端 / 文件浏览 / Git 四个页签共用一列。
///
/// The panel is a column inside the shell, not a separate window: it keeps the
/// width the user dragged it to (`.fixed()`, saved in `prefs.browser_width`) and
/// stays glued to the window's right edge when the window is resized. The
/// content column on its left shrinks to leave the room. 最右那条 52px 的 dock
/// 栏一直在：面板收起时它带着内置四页与应用图标，展开时它也不收，当前那一格亮
/// 着（`app.right_dock == None` 时面板本身原样返回内容区）。
///
/// 代码页和 AI 页共用这一列：终端面板只有一份（同一份 `ws.term_sessions`），
/// 运行输出在 AI 页也是它。
pub(crate) fn dock_right_panel(
    app: &mut App,
    window: &mut Window,
    content: AnyElement,
    cx: &mut Context<App>,
) -> AnyElement {
    let Some(tab) = app.right_dock.clone() else {
        // 收起时内容区照旧，右边留一条 52px 的 dock 栏：内置四个页签与应用图标都在
        // 那条上，有界面的应用因此总有一个入口。
        return h_flex()
            .size_full()
            .min_h_0()
            .child(div().flex_1().min_w_0().h_full().child(content))
            .child(dock_strip(app, cx, None))
            .into_any_element();
    };
    let tab = resolve_dock_tab(app, tab);
    let dock_w = ui::split::panel_width(
        &app.browser_split,
        1,
        app.prefs
            .browser_width
            .clamp(BROWSER_MIN_W, BROWSER_MAX_W),
        cx,
    );
    if !ui::split::is_resizing(&app.browser_split, cx)
        && (dock_w - app.prefs.browser_width).abs() > 0.5
    {
        app.prefs.browser_width = dock_w;
        let _ = crate::core::prefs::save_prefs(&app.prefs);
    }

    let column = right_dock_column(app, window, cx, tab.clone());

    // dock 栏常驻在最右（微信电脑端那种「图标一直在」）：面板展开时也不收，当前
    // 页签那一格亮着，点别的格子就是切页签。
    h_flex()
        .size_full()
        .min_h_0()
        .child(
            div().flex_1().min_w_0().h_full().child(
                h_resizable("workbench-right-dock")
                    .with_state(&app.browser_split)
                    .child(resizable_panel().child(content))
                    .child(
                        resizable_panel()
                            .size(px(dock_w))
                            .size_range(px(BROWSER_MIN_W)..px(BROWSER_MAX_W))
                            // Keeps the dragged width when the window resizes, so the dock
                            // never drifts away from the right edge.
                            .fixed()
                            .child(column),
                    ),
            ),
        )
        .child(dock_strip(app, cx, Some(&tab)))
        .into_any_element()
}

/// 面板要画的页签：点开的那一页可能已经没有东西可画 ——「预览」的浏览器面板被关
/// 掉或搬去了独立窗口、应用界面已经释放 —— 这时退回「终端」，不把面板留成一片空白。
fn resolve_dock_tab(app: &App, tab: RightDockTab) -> RightDockTab {
    match tab {
        RightDockTab::Preview if app.browser.is_none() => RightDockTab::Terminal,
        RightDockTab::App(ref id)
            if app.app_view.as_ref().map(|view| view.id.as_str()) != Some(id.as_str()) =>
        {
            RightDockTab::Terminal
        }
        other => other,
    }
}

/// 右侧面板的一列：顶部标题条 + 当前页签的内容。
fn right_dock_column(
    app: &mut App,
    window: &mut Window,
    cx: &mut Context<App>,
    tab: RightDockTab,
) -> AnyElement {
    let body: AnyElement = match &tab {
        RightDockTab::Preview => match app.browser.clone() {
            Some(panel) => panel.into_any_element(),
            // 上面的兜底已经排除了这种情形。
            None => div().into_any_element(),
        },
        RightDockTab::Terminal => crate::views::workbench::terminal_panel(app, window, cx),
        RightDockTab::Files => v_flex()
            .size_full()
            .child(crate::views::workbench::explorer_folder_row(app))
            // 右侧「文件」页签：点文件名开进「预览」页签（不切页面、也不进编辑器）。
            .child(crate::views::workbench::tree_body(app, window, cx, false))
            .child(crate::views::workbench::explorer_note(app))
            .into_any_element(),
        RightDockTab::Git => crate::views::git_panel::side_panel(app, window, cx),
        // 应用页签：它自己的 WebView 铺满内容区（没有浏览器的标签条与地址栏）。
        RightDockTab::App(_) => match app.app_view.as_ref() {
            Some(view) => v_flex()
                .size_full()
                .min_w_0()
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .overflow_hidden()
                        .child(view.webview.clone()),
                )
                .into_any_element(),
            // 上面的兜底已经排除了这种情形。
            None => div().into_any_element(),
        },
    };

    v_flex()
        .size_full()
        .min_w_0()
        .bg(c(theme::SURFACE))
        .border_l_1()
        .border_color(c(theme::LINE))
        .child(right_dock_header(app, &tab, cx))
        // 内容区占满页签条剩下的高度。这里得是横向容器：四个页签的内容根都是
        // `size_full()`，父容器要是纵向的，它们会按整列高度把自己的子块顶出去。
        .child(
            div()
                .flex()
                .flex_row()
                .items_stretch()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(body),
        )
        .into_any_element()
}

/// dock 栏上一个入口的字形：内置页签用图标，应用 / 插件用它自己的首字方块。
enum DockGlyph {
    Icon(IconName),
    Mark { letter: String, color: u32 },
}

/// 右键菜单的构造器（页签条与竖条共用同一份菜单）。
type DockMenu = Box<dyn Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static>;

/// 字形本身：图标直接上色，应用是带底色的首字方块（与「我的应用」卡片上的记号
/// 同一个样子）。
fn dock_glyph(glyph: &DockGlyph, size: f32, active: bool) -> AnyElement {
    match glyph {
        DockGlyph::Icon(icon) => ui::icon(
            *icon,
            size,
            if active {
                theme::BRAND_600
            } else {
                theme::INK_3
            },
        )
        .into_any_element(),
        DockGlyph::Mark { letter, color } => div()
            .size(px(size + 5.))
            .rounded(px((size + 5.) * 0.3))
            .bg(c(*color))
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .text_size(px(size * 0.7))
            .line_height(relative(1.))
            .font_weight(ui::ui_semibold())
            .text_color(c(theme::SURFACE))
            .child(letter.clone())
            .into_any_element(),
    }
}

/// 一个应用的记号：首字 + 底色（插件紫、自己做的小应用主色）。
fn app_dock_glyph(entry: &crate::apps::AppEntry) -> DockGlyph {
    DockGlyph::Mark {
        letter: entry.panel_title().chars().take(1).collect(),
        color: match entry.manifest.kind {
            crate::apps::AppKind::Plugin => theme::VIOLET,
            crate::apps::AppKind::App => theme::BRAND,
        },
    }
}

/// 点 dock 栏上的一个入口：内置页签切页签，应用图标打开它自己的界面。
fn open_dock_tab(app: &mut App, target: RightDockTab, window: &mut Window, cx: &mut Context<App>) {
    match target {
        // 「预览」页签：停靠面板还在就只是切回去，没有就先开起来。
        RightDockTab::Preview => {
            if app.browser.is_some() {
                app.set_right_dock(Some(RightDockTab::Preview));
                cx.notify();
            } else {
                app.open_preview(window, cx);
            }
        }
        // 「Git」页签：与对话「更多」里的 Git 同一件事（回更改列表 + 刷一次 Git
        // 状态），别让页签里还停在上次看过的差异上。
        RightDockTab::Git => app.open_right_dock_git(window, cx),
        RightDockTab::App(id) => app.open_app(&id, window, cx),
        other => {
            app.set_right_dock(Some(other));
            cx.notify();
        }
    }
}

/// dock 栏上应用图标的右键菜单：添加到对话 / 复制应用名 / —— / 停用这个图标 /
/// 卸载插件（只有插件才有最后一项）。
fn dock_app_menu(app: Entity<App>, id: String, name: String, plugin: bool) -> DockMenu {
    Box::new(move |menu, _, _| {
        let add_app = app.clone();
        let copy_app = app.clone();
        let hide_app = app.clone();
        let remove_app = app.clone();
        let add_name = name.clone();
        let copy_name = name.clone();
        let copy_id = id.clone();
        let hide_id = id.clone();
        let remove_id = id.clone();
        let menu = menu
            .item(
                PopupMenuItem::new(crate::ui::i18n::tr("添加到对话", "Add to conversation"))
                    .icon(IconName::MessageSquarePlus)
                    .on_click(move |_, window, cx| {
                        let block = format!("应用：{add_name}\n");
                        add_app.update(cx, |this, cx| {
                            crate::views::git_panel::append_composer_snippet(
                                this, &block, window, cx,
                            );
                            this.normal_nav = crate::app::NormalNav::Generate;
                            cx.notify();
                        });
                    }),
            )
            .item(
                PopupMenuItem::new(crate::ui::i18n::tr("复制应用名", "Copy app name"))
                    .icon(IconName::Copy)
                    .on_click(move |_, _, cx| {
                        copy_app.update(cx, |this, cx| {
                            this.copy_with_feedback(
                                format!("dock-app:{copy_id}"),
                                copy_name.clone(),
                                cx,
                            );
                        });
                    }),
            )
            .separator()
            .item(
                PopupMenuItem::new(crate::ui::i18n::tr("停用这个图标", "Hide this dock icon"))
                    .icon(IconName::EyeOff)
                    .on_click(move |_, _, cx| {
                        hide_app.update(cx, |this, cx| this.toggle_app_dock_icon(&hide_id, cx));
                    }),
            );
        if plugin {
            menu.item(
                PopupMenuItem::new(crate::ui::i18n::tr("卸载插件", "Uninstall plugin"))
                    .icon(IconName::Trash)
                    .on_click(move |_, _, cx| {
                        remove_app.update(cx, |this, cx| this.uninstall_app(&remove_id, cx));
                    }),
            )
        } else {
            menu
        }
    })
}

/// 右侧面板顶部的标题条：当前页签的字形 + 名字，最右是关闭「✕」。
///
/// 切页签的图标在常驻的 dock 栏（[`dock_strip`]）上，这里就不再排一排同样的图标。
fn right_dock_header(app: &mut App, current: &RightDockTab, cx: &mut Context<App>) -> AnyElement {
    let (glyph, label) = dock_tab_face(app, current);
    ui::h_flex()
        .h(px(32.))
        .w_full()
        .flex_shrink_0()
        .pl(px(10.))
        .pr(px(6.))
        .gap(px(6.))
        .items_center()
        .bg(c(theme::SURFACE_SOFT))
        .border_b_1()
        .border_color(c(theme::LINE))
        .child(dock_glyph(&glyph, 12., true))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(11.5))
                .line_height(relative(1.))
                .text_color(c(theme::INK))
                .child(label),
        )
        .child(
            ui::icon_btn(
                "right-dock-close",
                IconName::X,
                theme::INK_3,
                theme::SURFACE,
            )
            .size(px(24.))
            .on_click(cx.listener(|this, _, _, cx| this.close_right_dock(cx))),
        )
        .into_any_element()
}

/// 一个页签的字形与名字：内置四页固定，应用页签取它清单里的名字（清单已经不在了
/// 就用 id 顶上，不至于空着）。
fn dock_tab_face(app: &App, tab: &RightDockTab) -> (DockGlyph, String) {
    let (glyph, label) = match tab {
        RightDockTab::Preview => (
            DockGlyph::Icon(IconName::Globe),
            crate::ui::i18n::tr("预览", "Preview").to_string(),
        ),
        RightDockTab::Terminal => (
            DockGlyph::Icon(IconName::SquareTerminal),
            crate::ui::i18n::tr("终端", "Terminal").to_string(),
        ),
        RightDockTab::Files => (
            DockGlyph::Icon(IconName::FolderTree),
            crate::ui::i18n::tr("文件", "Files").to_string(),
        ),
        RightDockTab::Git => (
            DockGlyph::Icon(IconName::GitBranch),
            crate::ui::i18n::tr("Git", "Git").to_string(),
        ),
        RightDockTab::App(id) => match app.apps_list.iter().find(|entry| entry.id() == id) {
            Some(entry) => (app_dock_glyph(entry), entry.panel_title()),
            None => (
                DockGlyph::Mark {
                    letter: id.chars().take(1).collect(),
                    color: theme::BRAND,
                },
                id.clone(),
            ),
        },
    };
    (glyph, label)
}

/// 常驻的 dock 栏：右侧 52px 一条，面板收起与展开都在。上面是内置四页，中间一条
/// 分隔线，下面是注册表里挂在 dock 栏的应用图标 —— 有界面的应用因此总有一个入口，
/// 点开就是它（与微信电脑端打开小程序后多出的那个图标同一个意思）。
///
/// `active` 是面板正开着的那一页（收起时是 `None`）：那一格亮着，其余是常态。
fn dock_strip(app: &mut App, cx: &mut Context<App>, active: Option<&RightDockTab>) -> AnyElement {
    let mut strip = v_flex()
        .id("right-dock-strip")
        .w(px(52.))
        .h_full()
        .flex_shrink_0()
        .items_center()
        .py(px(8.))
        .gap(px(4.))
        .bg(c(theme::SURFACE_SOFT))
        .border_l_1()
        .border_color(c(theme::LINE))
        .child(dock_strip_item(
            SharedString::from("dock-strip-preview"),
            DockGlyph::Icon(IconName::Globe),
            SharedString::from(crate::ui::i18n::tr("预览", "Preview")),
            RightDockTab::Preview,
            active == Some(&RightDockTab::Preview),
            None,
            cx,
        ))
        .child(dock_strip_item(
            SharedString::from("dock-strip-terminal"),
            DockGlyph::Icon(IconName::SquareTerminal),
            SharedString::from(crate::ui::i18n::tr("终端", "Terminal")),
            RightDockTab::Terminal,
            active == Some(&RightDockTab::Terminal),
            None,
            cx,
        ))
        .child(dock_strip_item(
            SharedString::from("dock-strip-files"),
            DockGlyph::Icon(IconName::FolderTree),
            SharedString::from(crate::ui::i18n::tr("文件", "Files")),
            RightDockTab::Files,
            active == Some(&RightDockTab::Files),
            None,
            cx,
        ))
        .child(dock_strip_item(
            SharedString::from("dock-strip-git"),
            DockGlyph::Icon(IconName::GitBranch),
            SharedString::from(crate::ui::i18n::tr("Git", "Git")),
            RightDockTab::Git,
            active == Some(&RightDockTab::Git),
            None,
            cx,
        ));

    let apps = app.dock_app_icons();
    if !apps.is_empty() {
        strip = strip.child(
            div()
                .w(px(22.))
                .h(px(1.))
                .my(px(4.))
                .flex_shrink_0()
                .bg(c(theme::LINE)),
        );
        for entry in apps {
            let id = entry.id().to_string();
            let name = entry.panel_title();
            let plugin = entry.manifest.kind == crate::apps::AppKind::Plugin;
            // 组织内的应用 / 插件：悬浮提示上也带组织 tag（「组织内 · 星辰科技 / 客户同步」）。
            let hint = match entry.org() {
                Some(org) => crate::trf!(
                    "组织内 · {org} / {name}",
                    "Org · {org} / {name}",
                    org = org.trim(),
                    name = name
                ),
                None => name.clone(),
            };
            let menu = dock_app_menu(cx.entity(), id.clone(), name.clone(), plugin);
            strip = strip.child(dock_strip_item(
                SharedString::from(format!("dock-strip-app-{id}")),
                app_dock_glyph(&entry),
                SharedString::from(hint),
                RightDockTab::App(id.clone()),
                active == Some(&RightDockTab::App(id)),
                Some(menu),
                cx,
            ));
        }
    }

    strip.into_any_element()
}

/// 竖条上的一格：只画字形，名字进悬浮提示（条子只有 52px 宽）。
fn dock_strip_item(
    id: SharedString,
    glyph: DockGlyph,
    label: SharedString,
    target: RightDockTab,
    active: bool,
    menu: Option<DockMenu>,
    cx: &mut Context<App>,
) -> AnyElement {
    let hint = label.clone();
    let item = v_flex()
        .id(id)
        .relative()
        .size(px(36.))
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .rounded(px(10.))
        .cursor_pointer()
        .when(active, |s| {
            s.bg(c(theme::BRAND_50)).child(
                div()
                    .absolute()
                    .left(px(-9.))
                    .top(px(10.))
                    .w(px(3.))
                    .h(px(16.))
                    .rounded(px(2.))
                    .bg(c(theme::BRAND)),
            )
        })
        .when(!active, |s| s.hover(|h| h.bg(c(theme::SURFACE))))
        .child(dock_glyph(&glyph, 15., active))
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(hint.clone()).build(window, cx)
        })
        .on_click(cx.listener(move |this, _, window, cx| {
            open_dock_tab(this, target.clone(), window, cx)
        }));
    match menu {
        Some(menu) => item.context_menu(menu).into_any_element(),
        None => item.into_any_element(),
    }
}

// -------------------------------------------------------------------------
// Left sidebar: projects & conversations
// -------------------------------------------------------------------------

#[derive(Clone)]
struct ConvSnapshot {
    id: String,
    title: String,
    updated_at: u64,
    pending: bool,
    /// A model turn is running for this conversation (spinning icon).
    responding: bool,
    /// A reply finished while the conversation was not on screen (green dot).
    unread: bool,
    /// 置顶: sorts ahead of the rest of the group (pin icon).
    pinned: bool,
    /// 待办标记：标题后的「待办」文字标签（右键菜单手动标 / 取消，或在对话里创建
    /// 了需求 / 待办时自动点亮）。
    todo: bool,
    /// 对话类型：普通对话 / 员工单聊 / 员工群聊（决定头像）。列表只有标题一行，
    /// 不再挂「协作 / 单聊 / N 人」这些标记。
    kind: chat::TeamChatKind,
    /// 这条对话有一个临时工作区（用户挑的文件夹没有项目记录，只给它自己用）：
    /// 行上标一枚「临时」。
    temp_workspace: bool,
}

struct ProjectSnapshot {
    path: String,
    name: String,
    remote: bool,
    /// 侧栏里这个项目的名称颜色（`0xRRGGBB`）：用户自定义的，或按项目 key 自动
    /// 配出来的（见 `chat::auto_project_color`）。
    color: u32,
    /// 这个项目设了自己的颜色（`false` = 用自动配色，「自动」可以点回来）。
    custom_color: bool,
    /// The group shows every conversation instead of the default preview.
    expanded: bool,
    /// 这个分组在侧栏里折叠着（`chat_collapsed`）。
    collapsed: bool,
    /// 这个项目的 ⋮ 菜单正展开着。
    menu_open: bool,
    /// 它是当前项目（侧栏表头亮起、对话页显示它）。
    active: bool,
    /// 挂在总项目下的子项目：缩进列在总项目分组的对话下面。顶层项目的它才有内容。
    subs: Vec<ProjectSnapshot>,
    /// 总项目工作区里还没挂上来的仓库数量：大于 0 才显示「打开子项目」入口。
    unopened_repos: usize,
    /// 主列表里的对话（未归档，置顶优先、其余按最近更新倒序）。
    conversations: Vec<ConvSnapshot>,
    /// 已归档的对话，最近更新的在前：只在项目名称菜单的「已归档」区里列出。
    archived: Vec<ConvSnapshot>,
    /// 项目名称菜单里的「已归档」区展开着（默认收起）。
    menu_archived_expanded: bool,
    /// 这个项目的员工名单（单聊头像、群成员名都用它）。
    roster: Vec<chat::TeamMember>,
}

/// 拍侧栏快照要用的界面状态：当前项目、展开的菜单、折叠 / 展开的分组、在跑的对话。
struct SidebarState<'a> {
    active_project: &'a str,
    menu_open: Option<&'a str>,
    collapsed: &'a HashSet<String>,
    expanded_groups: &'a HashSet<String>,
    /// 项目名称菜单里展开了「已归档」区的项目 key。
    menu_archived_groups: &'a HashSet<String>,
    responding_ids: &'a [String],
}

/// 把一个项目拍成侧栏用的快照。`subs` / `unopened_repos` 只有顶层项目会传。
fn project_snapshot(
    project: &chat::Project,
    state: &SidebarState,
    subs: Vec<ProjectSnapshot>,
    unopened_repos: usize,
) -> ProjectSnapshot {
    let responding_ids = state.responding_ids;
    ProjectSnapshot {
        path: project.path.clone(),
        name: project.name.clone(),
        remote: project.remote.is_some(),
        color: project.color_hex(),
        custom_color: project.color.is_some(),
        expanded: state.expanded_groups.contains(&project.path),
        collapsed: state.collapsed.contains(&project.path),
        menu_open: state.menu_open == Some(project.path.as_str()),
        active: project.path == state.active_project,
        subs,
        unopened_repos,
        conversations: project
            .sorted_conversations()
            .into_iter()
            .map(|conv| conv_snapshot(conv, responding_ids))
            .collect(),
        archived: project
            .archived_conversations()
            .into_iter()
            .map(|conv| conv_snapshot(conv, responding_ids))
            .collect(),
        menu_archived_expanded: state.menu_archived_groups.contains(&project.path),
        roster: project.team.members.clone(),
    }
}

/// 把一条对话拍成对话行的快照（侧栏主列表与项目菜单的「已归档」区都用它）。
fn conv_snapshot(conv: &chat::Conversation, responding_ids: &[String]) -> ConvSnapshot {
    ConvSnapshot {
        id: conv.id.clone(),
        title: conv.title.clone(),
        updated_at: conv.updated_at,
        pending: conv.pending_confirmation_index().is_some(),
        responding: responding_ids.iter().any(|id| id == &conv.id),
        unread: conv.unread,
        pinned: conv.pinned,
        todo: conv.todo,
        kind: conv.kind.clone(),
        temp_workspace: conv
            .temp_workspace
            .as_deref()
            .is_some_and(|dir| !dir.trim().is_empty()),
    }
}

/// Left-hand avatar of a chat row. 员工单聊用员工头像（首字 + 角色配色），员工群聊
/// 用群组图标，普通对话仍是对话气泡。The conversation status lives next to the
/// title instead, see `conv_status_indicator`.
fn conv_avatar(
    is_active: bool,
    kind: &chat::TeamChatKind,
    roster: &[chat::TeamMember],
) -> AnyElement {
    if let chat::TeamChatKind::Direct { member } = kind {
        if let Some(member) = chat::member_of(roster, member) {
            return ui::avatar(
                member.initial(),
                20.,
                member.hue,
                theme::SURFACE,
            )
            .into_any_element();
        }
    }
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
    let glyph = if kind.is_group() {
        IconName::Users
    } else {
        IconName::MessageSquare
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
                .child(ui::icon(glyph, 11., icon_hex)),
        )
        .into_any_element()
}

/// Status icon drawn to the right of the chat title: a spinning loader while a
/// turn is running, or a green dot once a reply finished and the conversation
/// has not been opened since.
fn conv_status_indicator(
    responding: bool,
    unread: bool,
    cx: &mut Context<App>,
) -> impl IntoElement {
    // 转圈图标自带重绘（见 `ui::Spinner`），只在真的要画它时才建这个实体。
    let spinner = responding.then(|| {
        ui::spinning_icon(cx, IconName::LoaderCircle, 12., theme::BRAND_600)
    });
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .when_some(spinner, |s, spinner| s.child(spinner))
        .when(!responding && unread, |s| {
            s.child(
                div()
                    .size(px(7.))
                    .rounded(px(999.))
                    .bg(c(theme::GREEN)),
            )
        })
}

/// 置顶 marker of a chat row, drawn right after the title: a pin marks a chat
/// kept at the top of its project group. The 待办 marker is a text tag instead,
/// see `conversation_row`.
fn conv_flag_icon(icon: IconName, hex: u32) -> impl IntoElement {
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .child(ui::icon(icon, 11., hex))
}

/// 一条会话行：头像 + 标题（右侧是时间或「待确认」）。列表只有标题这一行，不再
/// 显示最后一条消息的摘要，行高省下来能多看几条；行尾仍是删除按钮，右键菜单是
/// 置顶 / 待办 / 归档。已归档的对话不在这个列表里，见
/// `project_menu_archived_row`。
fn conversation_row(
    conv: &ConvSnapshot,
    roster: &[chat::TeamMember],
    is_active: bool,
    nested: bool,
    row_index: usize,
    now: u64,
    cx: &mut Context<App>,
) -> AnyElement {
    let conv_id = conv.id.clone();
    let delete_conv_id = conv.id.clone();
    let menu_conv_id = conv.id.clone();
    let time = chat::format_relative(conv.updated_at, now);
    let title_color = if is_active {
        theme::BRAND_600
    } else {
        theme::INK
    };

    ui::h_flex()
        .id(("conv-row", row_index))
        .flex_shrink_0()
        .mx(px(6.))
        // 子项目里的对话比总项目的对话再往里缩一级，视觉上挂在子项目下面。
        .when(nested, |s| s.ml(px(26.)))
        .px(px(8.))
        .py(px(7.))
        .gap(px(8.))
        .items_center()
        .rounded(px(8.))
        .cursor_pointer()
        .when(is_active, |s| s.bg(c(theme::BRAND_50)))
        .when(!is_active, |s| s.hover(|h| h.bg(c(theme::SURFACE))))
        .child(conv_avatar(is_active, &conv.kind, roster))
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
                        .whitespace_nowrap()
                        .child(ui::tb(
                            conv.title.clone(),
                            CONV_TITLE_FONT,
                            title_color,
                            if is_active {
                                ui::ui_semibold()
                            } else {
                                ui::ui_medium()
                            },
                        )),
                )
                // 临时工作区：这条对话的工作目录是一个没有项目记录的文件夹。
                .when(conv.temp_workspace, |s| {
                    s.child(ui::pill(
                        crate::ui::i18n::tr("临时", "Temp"),
                        theme::AMBER_50,
                        theme::AMBER_INK,
                    ))
                })
                // 置顶 / 待办 markers, right after the title and ahead
                // of the status icon.
                .when(conv.pinned, |s| {
                    s.child(conv_flag_icon(IconName::Pin, theme::INK_3))
                })
                // 待办是一枚琥珀色文字标签（不是图标）：手动标记过、或者在对话里
                // 创建了需求 / 待办时自动点亮。
                .when(conv.todo, |s| {
                    s.child(ui::pill(
                        crate::ui::i18n::tr("待办", "To-do"),
                        theme::AMBER_50,
                        theme::AMBER_INK,
                    ))
                })
                .when(conv.responding || conv.unread, |s| {
                    s.child(conv_status_indicator(conv.responding, conv.unread, cx))
                })
                .child(div().flex_1())
                .when(conv.pending, |s| {
                    s.child(ui::pill(
                        crate::ui::i18n::tr("待确认", "Pending"),
                        theme::AMBER_50,
                        theme::AMBER_INK,
                    ))
                })
                .when(!conv.pending, |s| s.child(ui::t(time, 10., theme::INK_4))),
        )
        // Delete this conversation (always visible, dimmed until the pointer is
        // over the button or the row is hovered).
        .child(
            div()
                .id(("conv-delete", row_index))
                // 只挡点击不挡滚轮：`occlude()` 用的是 BlockMouse，会让它后面的滚动
                // 容器收不到滚轮事件（鼠标停在这一行时列表就滑不动了）。
                .block_mouse_except_scroll()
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
            this.select_conversation(&conv_id, window, cx);
        }))
        // Right-click: 置顶 / 标记为待办 / 归档.
        .context_menu(conversation_context_menu(
            cx.entity(),
            menu_conv_id,
            conv.pinned,
            conv.todo,
            false,
        ))
        .into_any_element()
}

/// Right-click menu of a chat row: 置顶 (pin to the top of its project group),
/// 标记为待办 (a marker shown next to the title) and 归档 (hide it from the list,
/// keeping the record; it lives on in the project menu's 「已归档」 section).
/// 已归档的行（项目菜单里那些）只有「取消归档」一项。
fn conversation_context_menu(
    app: Entity<App>,
    conversation_id: String,
    pinned: bool,
    todo: bool,
    archived: bool,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    move |menu, _, _| {
        if archived {
            let app_for_restore = app.clone();
            let id_for_restore = conversation_id.clone();
            return menu.item(
                PopupMenuItem::new(crate::ui::i18n::tr("取消归档", "Unarchive"))
                    .icon(IconName::ArchiveRestore)
                    .on_click(move |_, _, cx| {
                        app_for_restore.update(cx, |this, cx| {
                            this.set_conversation_archived(&id_for_restore, false, cx);
                        });
                    }),
            );
        }
        let app_for_pin = app.clone();
        let app_for_todo = app.clone();
        let app_for_archive = app.clone();
        let id_for_pin = conversation_id.clone();
        let id_for_todo = conversation_id.clone();
        let id_for_archive = conversation_id.clone();

        let pin_label = if pinned {
            crate::ui::i18n::tr("取消置顶", "Unpin")
        } else {
            crate::ui::i18n::tr("置顶", "Pin to top")
        };
        let todo_label = if todo {
            crate::ui::i18n::tr("取消待办", "Clear to-do mark")
        } else {
            crate::ui::i18n::tr("标记为待办", "Mark as to-do")
        };

        menu.item(
            PopupMenuItem::new(pin_label)
                .icon(if pinned { IconName::PinOff } else { IconName::Pin })
                .on_click(move |_, _, cx| {
                    app_for_pin.update(cx, |this, cx| {
                        this.toggle_conversation_pinned(&id_for_pin, cx);
                    });
                }),
        )
        .item(
            PopupMenuItem::new(todo_label)
                .icon(IconName::ListTodo)
                .on_click(move |_, _, cx| {
                    app_for_todo.update(cx, |this, cx| {
                        this.toggle_conversation_todo(&id_for_todo, cx);
                    });
                }),
        )
        .item(
            PopupMenuItem::new(crate::ui::i18n::tr("归档", "Archive"))
                .icon(IconName::Archive)
                .on_click(move |_, _, cx| {
                    app_for_archive.update(cx, |this, cx| {
                        this.set_conversation_archived(&id_for_archive, true, cx);
                    });
                }),
        )
    }
}

// -------------------------------------------------------------------------
// 文档 / 产物图标
// -------------------------------------------------------------------------

/// Icon of a previewable document, chosen from its extension. 浏览器面板的文档 /
/// 产物列表与对话页状态面板的「产物」标签共用同一套图标。
pub(crate) fn doc_icon(name: &str) -> IconName {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "xlsx" | "xls" | "xlsb" | "xlsm" | "ods" | "csv" => IconName::FileSpreadsheet,
        "pdf" | "docx" | "doc" | "pptx" | "ppt" | "md" | "txt" | "rtf" => IconName::FileText,
        _ => IconName::File,
    }
}

/// 代码页侧栏：工作区文件树 / AI 已修改 / 设置。
fn ide_sidebar(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let folder = crate::views::workbench::explorer_folder_row(app);
    let tree = crate::views::workbench::tree_body(app, window, cx, true);
    let note = crate::views::workbench::explorer_note(app);
    let settings = sidebar_settings_row(app, cx);
    v_flex()
        .size_full()
        .min_w_0()
        .bg(c(theme::SURFACE_SOFT))
        .child(folder)
        .child(tree)
        .child(note)
        .child(settings)
        .into_any_element()
}

/// 代码页工作台：中间代码编辑区（底部贴状态栏）+ 右侧对话区（可隐藏）。
///
/// 右侧对话区是「对话列表 | 当前对话」两栏并排：`prefs.ai_panel_width` 记的是
/// 对话那一栏的宽度，`prefs.ide_chat_list_width` 记列表栏的宽度，分栏里这块面板
/// 实际占的宽度是两栏之和。
fn ide_workbench(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let center = crate::views::workbench::ide_center(app, window, cx);
    if !app.ide_chat_col_open {
        return center;
    }
    // 列表栏的宽度：拖动结果优先，其次偏好。列表收起时这一栏不渲染，但面板里仍然
    // 留着它的宽度，多出来的宽度给对话栏。
    let list_w = ui::split::panel_width(
        &app.ide_chat_split,
        0,
        app.prefs
            .ide_chat_list_width
            .clamp(CHAT_LIST_MIN_W, CHAT_LIST_MAX_W),
        cx,
    );
    if !ui::split::is_resizing(&app.ide_chat_split, cx)
        && (list_w - app.prefs.ide_chat_list_width).abs() > 0.5
    {
        app.prefs.ide_chat_list_width = list_w;
        let _ = crate::core::prefs::save_prefs(&app.prefs);
    }
    let min_w = CHAT_COL_MIN_W + list_w;
    let max_w = CHAT_COL_MAX_W + list_w;
    // 列表面板占的宽度：不管列表收没收起，这一块面板都留着列表栏的宽度，收起时
    // 多出来的宽度给对话栏，这样来回开关列表不会把面板宽度越撑越大。
    let total_w = ui::split::panel_width(
        &app.workbench_split,
        1,
        app.prefs
            .ai_panel_width
            .clamp(CHAT_COL_MIN_W, CHAT_COL_MAX_W)
            + list_w,
        cx,
    );
    // 面板总宽减去列表栏才是对话栏：写回 prefs 的也只记对话栏。
    let chat_w = total_w - list_w;
    if !ui::split::is_resizing(&app.workbench_split, cx)
        && (chat_w - app.prefs.ai_panel_width).abs() > 0.5
    {
        app.prefs.ai_panel_width = chat_w.clamp(CHAT_COL_MIN_W, CHAT_COL_MAX_W);
        let _ = crate::core::prefs::save_prefs(&app.prefs);
    }
    // 列表栏最多拖到给对话栏留下最小宽度的位置。
    let list_max = chat_list_max_width(total_w);
    let chat = ide_chat_column(app, window, list_w, list_max, cx);
    h_resizable("ide-workbench")
        .with_state(&app.workbench_split)
        .child(resizable_panel().child(center))
        .child(
            resizable_panel()
                .size(px(total_w))
                .size_range(px(min_w)..px(max_w))
                .fixed()
                .child(chat),
        )
        .into_any_element()
}

/// 右侧对话区里列表栏最宽能拖到哪：给对话栏留下 `CHAT_COL_MIN_W`，再夹到列表栏
/// 自己的范围内。面板被拖窄时上限跟着收，列表拖不宽也挤不到对话栏。
fn chat_list_max_width(total_w: f32) -> f32 {
    (total_w - CHAT_COL_MIN_W).clamp(CHAT_LIST_MIN_W, CHAT_LIST_MAX_W)
}

/// 右侧的对话区：对话列表与当前对话是并排的两栏 —— 左边列表栏（可收起、可拖动
/// 调宽），右边对话栏（标题条上「对话列表」开关 / 整列隐藏）。列表栏与 AI 页的
/// 对话列表是同一份渲染（`project_sidebar_body`）。
fn ide_chat_column(
    app: &mut App,
    window: &mut Window,
    list_w: f32,
    list_max: f32,
    cx: &mut Context<App>,
) -> AnyElement {
    let list_open = app.ide_chat_list_open;
    let header = ui::h_flex()
        .h(px(40.))
        .w_full()
        .flex_shrink_0()
        .pl(px(12.))
        .pr(px(8.))
        .gap(px(7.))
        .items_center()
        .border_b_1()
        .border_color(c(theme::LINE))
        .child(ui::icon(IconName::MessageSquare, 12., theme::BRAND_600))
        .child(ui::tb(
            crate::ui::i18n::tr("对话", "Chat"),
            12.5,
            theme::INK,
            ui::ui_semibold(),
        ))
        .child(div().flex_1())
        .child(
            ui::icon_btn(
                "ide-chat-list-toggle",
                IconName::List,
                if list_open {
                    theme::BRAND_600
                } else {
                    theme::INK_3
                },
                if list_open {
                    theme::BRAND_50
                } else {
                    theme::SURFACE_SOFT
                },
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.ide_chat_list_open = !this.ide_chat_list_open;
                cx.notify();
            })),
        )
        .child(
            ui::icon_btn(
                "ide-chat-close",
                IconName::X,
                theme::INK_3,
                theme::SURFACE_SOFT,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.ide_chat_col_open = false;
                cx.notify();
            })),
        );

    let chat = v_flex()
        .flex_1()
        .min_w_0()
        .h_full()
        .bg(c(theme::SURFACE))
        .child(header)
        .child(
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .child(chat_page(app, window, cx, false)),
        );

    let column = v_flex()
        .size_full()
        .min_w_0()
        .border_l_1()
        .border_color(c(theme::LINE));
    // 列表收起时对话栏占满整块，不再建分栏。
    if !list_open {
        return column.child(chat).into_any_element();
    }
    column
        .child(
            h_resizable("ide-chat-split")
                .with_state(&app.ide_chat_split)
                .child(
                    resizable_panel()
                        .size(px(list_w))
                        .size_range(px(CHAT_LIST_MIN_W)..px(list_max))
                        .fixed()
                        .child(
                            v_flex()
                                .size_full()
                                .min_w_0()
                                .overflow_hidden()
                                .bg(c(theme::SURFACE_SOFT))
                                .child(project_sidebar_body(app, window, cx)),
                        ),
                )
                .child(resizable_panel().child(chat)),
        )
        .into_any_element()
}

/// 跳转按钮（右上角）：代码页是「AI↗」，AI 页是「CODE↗」，两边同一套样式。
pub(crate) fn jump_button(
    id: &'static str,
    icon: IconName,
    label: &'static str,
    cx: &mut Context<App>,
    action: Box<dyn Fn(&mut App, &mut Window, &mut Context<App>)>,
) -> AnyElement {
    ui::h_flex()
        .id(id)
        .h(px(26.))
        .px(px(10.))
        .gap(px(4.))
        .items_center()
        .flex_shrink_0()
        .rounded(px(8.))
        .cursor_pointer()
        .bg(c(theme::BRAND_50))
        .border_1()
        .border_color(c(theme::BRAND_50))
        .text_size(px(12.))
        .font_weight(ui::ui_semibold())
        .text_color(c(theme::BRAND_600))
        .hover(|h| h.bg(c(theme::BRAND_600)).text_color(c(theme::SURFACE)))
        .child(ui::icon(icon, 12., theme::BRAND_600))
        .child(label)
        .child(div().text_size(px(13.)).line_height(relative(1.)).child("↗"))
        .on_click(cx.listener(move |this, _, window, cx| action(this, window, cx)))
        .into_any_element()
}

/// 代码页右上角的「AI↗」：回 AI 页。
fn ai_jump_button(cx: &mut Context<App>) -> AnyElement {
    jump_button(
        "jump-ai",
        IconName::Sparkles,
        "AI",
        cx,
        Box::new(|this, window, cx| this.go_ai_page(window, cx)),
    )
}

/// 状态栏上方的分支下拉菜单：列本地分支（当前分支打勾），点一条切过去。
fn branch_menu(app: &App, cx: &mut Context<App>) -> AnyElement {
    let current = app
        .git
        .status
        .branch
        .clone()
        .unwrap_or_else(|| app.prefs.default_branch.clone());
    let mut menu = v_flex()
        .id("branch-menu")
        .w(px(232.))
        .p(px(6.))
        .rounded(px(11.))
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .shadow_md()
        .gap(px(2.))
        .occlude()
        .child(
            div().px(px(8.)).py(px(4.)).child(ui::t(
                crate::ui::i18n::tr("切换分支", "Switch branch"),
                11.,
                theme::INK_4,
            )),
        );
    if app.git_branches.is_empty() {
        menu = menu.child(
            div().px(px(8.)).py(px(6.)).child(ui::t(
                crate::ui::i18n::tr("没有可切换的本地分支", "No local branches"),
                11.5,
                theme::INK_4,
            )),
        );
    }
    for (index, name) in app.git_branches.clone().into_iter().enumerate() {
        let active = name == current;
        menu = menu.child(
            ui::h_flex()
                .id(("branch-row", index))
                .h(px(30.))
                .px(px(8.))
                .gap(px(7.))
                .items_center()
                .flex_shrink_0()
                .rounded(px(7.))
                .cursor_pointer()
                .when(active, |s| s.bg(c(theme::BRAND_50)))
                .when(!active, |s| s.hover(|h| h.bg(c(theme::SURFACE_SOFT))))
                .child(div().w(px(12.)).flex_shrink_0().when(active, |s| {
                    s.child(ui::icon(IconName::Check, 11., theme::BRAND_600))
                }))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(12.))
                        .font_weight(if active {
                            ui::ui_semibold()
                        } else {
                            ui::ui_regular()
                        })
                        .text_color(c(if active {
                            theme::BRAND_600
                        } else {
                            theme::INK_2
                        }))
                        .child(name.clone()),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.git_switch_branch(&name, window, cx);
                })),
        );
    }
    menu.into_any_element()
}

/// Middle section of the sidebar: the conversation list (grouped by project).
pub(crate) fn project_sidebar_body(
    app: &mut App,
    window: &mut Window,
    cx: &mut Context<App>,
) -> AnyElement {
    let mut body = v_flex().flex_1().min_h_0().w_full();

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
    // 顶层项目按侧栏顺序（按项目里最新对话时间倒序，见 `sidebar_projects`）；
    // 子项目挂在各自的总项目下面，同样按最新对话时间倒序，关掉的子项目由
    // `sub_projects` 过滤掉，不会出现在列表里。
    let active_conv_id = app.chat.active_conversation.clone();
    let collapsed = app.chat_collapsed.clone();
    let expanded_groups = app.chat_expanded.clone();
    let menu_archived_groups = app.project_menu_archived.clone();
    let menu_open = app.project_menu.clone();
    let top_keys: Vec<String> = app
        .chat
        .sidebar_projects()
        .iter()
        .map(|project| project.path.clone())
        .collect();
    let mut projects: Vec<ProjectSnapshot> = Vec::with_capacity(top_keys.len());
    {
        let state = SidebarState {
            active_project: &app.active_project,
            menu_open: menu_open.as_deref(),
            collapsed: &collapsed,
            expanded_groups: &expanded_groups,
            menu_archived_groups: &menu_archived_groups,
            responding_ids: &responding_ids,
        };
        for key in &top_keys {
            let Some(project) = app.chat.projects.iter().find(|p| &p.path == key) else {
                continue;
            };
            let sub_keys: Vec<String> = app
                .chat
                .sub_projects(key)
                .iter()
                .map(|sub| sub.path.clone())
                .collect();
            let subs: Vec<ProjectSnapshot> = sub_keys
                .iter()
                .filter_map(|sub_key| app.chat.projects.iter().find(|p| &p.path == sub_key))
                .map(|sub| project_snapshot(sub, &state, Vec::new(), 0))
                .collect();
            let unopened = app.unopened_repo_count(key);
            projects.push(project_snapshot(project, &state, subs, unopened));
        }
    }

    // 侧栏顶部「新对话」：开一条不绑定项目的对话（见 `App::new_unbound_conversation`）。
    body = body.child(new_chat_button(cx));
    body = body.child(chat_search_box(app, cx));

    // While a search query is present the sidebar lists the matching messages
    // instead of the project tree.
    if !app.chat_search_query.trim().is_empty() {
        body = body.child(chat_search_scope_row(app, cx));
        return body.child(chat_search_results(app, cx)).into_any_element();
    }

    let mut list = v_flex()
        .id("chat-projects-scroll")
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scroll()
        .py(px(6.));

    // 列表顶部原来有个「通知」区（待确认 / 新回复 / 待办），现已撤掉：这三样在
    // 会话行里都有（待确认胶囊、未读绿点、待办图标），再顶一遍是重复。这个位置
    // 只留给系统级内容 —— 系统提醒、告警、模型认为有必要警告的事，目前还没有
    // 这类来源，所以先整块不显示。其下按项目分组列对话，每个项目只有一份连续
    // 列表，员工单聊、员工群聊与普通对话混排，不再分区。

    let mut project_counter = 0usize;
    let mut row_counter = 0usize;

    // 还没有工作区的对话直接列在最上面：它们不属于任何项目，只在上面给一行小标题
    // （「新对话」开出来的对话，见 `App::new_unbound_conversation`）。
    let unbound: Vec<ConvSnapshot> = app
        .chat
        .unbound_conversations()
        .into_iter()
        .map(|conv| conv_snapshot(conv, &responding_ids))
        .collect();
    if !unbound.is_empty() {
        // 这些对话还没有工作区（或者只有一个临时工作区）：给一行小标题把它们和下面的
        // 项目分组分开。
        list = list.child(
            div()
                .flex_shrink_0()
                .px(px(14.))
                .pt(px(2.))
                .pb(px(4.))
                .child(ui::t(
                    crate::ui::i18n::tr("未选工作区", "No workspace"),
                    10.,
                    theme::INK_4,
                )),
        );
        let unbound_active = app.active_project == chat::UNBOUND_PROJECT_KEY;
        for conv in &unbound {
            let is_active = unbound_active && active_conv_id.as_deref() == Some(conv.id.as_str());
            let row_index = row_counter;
            row_counter += 1;
            list = list.child(conversation_row(
                conv,
                &[],
                is_active,
                false,
                row_index,
                now,
                cx,
            ));
        }
        list = list.child(
            div()
                .flex_shrink_0()
                .mx(px(10.))
                .my(px(4.))
                .child(ui::hline(theme::LINE_SOFT)),
        );
    }

    for project in projects {
        // 总项目表头
        list = list.child(project_group_header(app, &project, false, project_counter, cx));
        project_counter += 1;

        if !project.collapsed {
            for row in project_conversation_rows(
                &project,
                false,
                active_conv_id.as_deref(),
                now,
                &mut row_counter,
                cx,
            ) {
                list = list.child(row);
            }
            // 子项目缩进列在总项目分组的对话下面：折叠总项目时一起收起。
            for sub in &project.subs {
                list = list.child(project_group_header(app, sub, true, project_counter, cx));
                project_counter += 1;
                if !sub.collapsed {
                    for row in project_conversation_rows(
                        sub,
                        true,
                        active_conv_id.as_deref(),
                        now,
                        &mut row_counter,
                        cx,
                    ) {
                        list = list.child(row);
                    }
                }
            }
            // 工作区里还有没打开的仓库：分组末尾给一个「打开子项目」入口。
            if project.unopened_repos > 0 {
                list = list.child(open_subproject_row(&project.path, cx));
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
            crate::ui::i18n::tr(
                "打开的工作目录会自动创建为项目；不同目录对应不同项目，对话记录按项目分组保存。",
                "Opened directories become projects automatically; each directory is a separate project and chats are grouped by project.",
            ),
            10.5,
            theme::INK_4,
        )),
    );

    body.child(list)
        .child(team_roster_section(app, window, cx))
        .into_any_element()
}

/// 对话列表底部的「团队 · N 位员工」：当前项目员工名单一人一行，点一下就是和这位
/// 员工的单聊（没有建过就新建一条，见 `App::open_direct_chat`）。名单是项目级的
/// 数据，所以只有打开了项目才有这一节；没员工时整节不画，省下高度。
///
/// 钉在列表下面（不随对话记录滚动）：员工单聊入口要在任何滚动位置都看得见。
fn team_roster_section(
    app: &mut App,
    window: &mut Window,
    cx: &mut Context<App>,
) -> AnyElement {
    let roster: Vec<chat::TeamMember> = app.active_roster().to_vec();
    if roster.is_empty() {
        return div().into_any_element();
    }
    let path = app.active_project.clone();
    let active_conv = app.chat.active_conversation.clone();
    let active_member: Option<String> = active_conv
        .as_deref()
        .and_then(|id| app.chat.conversation(id))
        .and_then(|conv| match &conv.kind {
            chat::TeamChatKind::Direct { member } => Some(member.clone()),
            _ => None,
        });

    let mut section = v_flex()
        .w_full()
        .flex_shrink_0()
        .border_t_1()
        .border_color(c(theme::LINE_SOFT))
        .pb(px(6.))
        .child(
            ui::h_flex()
                .w_full()
                .px(px(14.))
                .pt(px(8.))
                .pb(px(4.))
                .gap(px(5.))
                .items_center()
                .child(ui::icon(IconName::Users, 11., theme::INK_4))
                .child(div().min_w_0().overflow_hidden().whitespace_nowrap().child(
                    ui::t(
                        crate::trf!(
                            "团队 · {} 位员工",
                            "Team · {} members",
                            roster.len()
                        ),
                        10.,
                        theme::INK_4,
                    ),
                )),
        );

    for (index, member) in roster.iter().enumerate() {
        let member_id = member.id.clone();
        let path_for_click = path.clone();
        let active = active_member.as_deref() == Some(member.id.as_str());
        section = section.child(
            ui::h_flex()
                .id(("sidebar-team-member", index))
                .flex_shrink_0()
                .mx(px(6.))
                .px(px(8.))
                .py(px(6.))
                .gap(px(8.))
                .items_center()
                .rounded(px(8.))
                .cursor_pointer()
                .when(active, |s| s.bg(c(theme::BRAND_50)))
                .when(!active, |s| s.hover(|h| h.bg(c(theme::SURFACE))))
                .child(ui::avatar(
                    member.initial(),
                    20.,
                    member.hue,
                    theme::SURFACE,
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(ui::tb(
                            member.name(),
                            12.,
                            if active {
                                theme::BRAND_600
                            } else {
                                theme::INK
                            },
                            if active {
                                ui::ui_semibold()
                            } else {
                                ui::ui_medium()
                            },
                        )),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .max_w(px(84.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(ui::t(member.role(), 10., theme::INK_4)),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_direct_chat(&path_for_click, &member_id, window, cx);
                })),
        );
    }

    section.into_any_element()
}

/// 侧栏里一个项目分组的表头：顶层项目（`nested == false`）或缩进挂在总项目
/// 下的子项目（`nested == true`），连同它的 ⋮ 下拉菜单。
fn project_group_header(
    app: &App,
    project: &ProjectSnapshot,
    nested: bool,
    index: usize,
    cx: &mut Context<App>,
) -> AnyElement {
    let path_for_collapse = project.path.clone();
    let path_for_toggle = project.path.clone();
    let path_for_new = project.path.clone();
    let path_for_group = project.path.clone();
    let path_for_name = project.path.clone();
    let path_for_menu = project.path.clone();
    let project_name = project.name.clone();
    let project_color = project.color;
    let conv_count = project.conversations.len();
    let is_remote = project.remote;
    let menu_open = project.menu_open;
    let is_collapsed = project.collapsed;
    let is_active_project = project.active;

    let mut header = ui::h_flex()
        .id(("project-header", index))
        .w_full()
        .flex_shrink_0()
        .px(px(10.))
        .pt(px(8.))
        .pb(px(6.))
        .gap(px(if nested { 5. } else { 6. }))
        .items_center()
        .cursor_pointer()
        // 子项目比总项目往里缩一级，挂在总项目的对话列表下面。
        .when(nested, |s| s.ml(px(20.)).pr(px(6.)))
        .hover(|s| s.bg(c(theme::SURFACE)))
        .child(
            div()
                .id(("project-collapse", index))
                // 只挡点击不挡滚轮：`occlude()` 会让后面的滚动容器收不到滚轮。
                .block_mouse_except_scroll()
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
            } else if nested {
                // 子项目就是一个仓库，用分支图标和总项目（文件夹）区分开。
                IconName::GitBranch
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
                .id(("project-name", index))
                // 只挡点击不挡滚轮，否则鼠标停在项目名上时整个列表滑不动。
                .block_mouse_except_scroll()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .cursor_pointer()
                .child(
                    div()
                        .text_size(px(12.))
                        .line_height(relative(1.35))
                        // 项目名称按项目配色上色（用户自定义或按项目自动配），
                        // 侧栏里几组对话一眼就能分清是哪个项目的。
                        .text_color(theme::project_ink(project_color))
                        .font_weight(ui::ui_medium())
                        .child(project_name),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_project_group(&path_for_name, cx);
                })),
        );

    // 团队版：项目名后面挂一枚团队 tag（组织名）。个人版 / 未登录时不显示。
    if let Some(tag) = app.team_login.team_tag() {
        header = header.child(ui::pill(tag, theme::BRAND_50, theme::BRAND_600));
    }

    // 子项目跟在名字后面的小标记：总项目下的子项目一眼能认出来。
    if nested {
        header = header.child(ui::pill(
            crate::ui::i18n::tr("子项目", "Sub-project"),
            theme::LINE_SOFT,
            theme::INK_3,
        ));
    }

    // Multi-level menu: project details / browse files / terminal /
    // artifacts / delete (子项目是「关闭子项目」).
    header = header
        .child(
            div()
                .id(("project-more", index))
                .block_mouse_except_scroll()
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
                    this.chat_more_menu_open = false;
                    this.toggle_project_menu(&path_for_menu, cx);
                })),
        )
        .when(is_active_project, |s| s.child(ui::dot(theme::BRAND_600)))
        .when(is_remote && !nested, |s| {
            s.child(ui::pill(
                crate::ui::i18n::tr("远程", "Remote"),
                theme::BRAND_50,
                theme::BRAND_600,
            ))
        })
        .child(ui::pill(format!("{conv_count}"), theme::LINE_SOFT, theme::INK_3))
        .child(
            div()
                .id(("project-new-conv", index))
                .block_mouse_except_scroll()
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
        );

    // 拉群协作：总项目才在表头放这个按钮；子项目在 ⋮ 菜单里也能拉到群聊。
    if !nested {
        header = header.child(
            div()
                .id(("project-new-group", index))
                .block_mouse_except_scroll()
                .size(px(20.))
                .rounded(px(5.))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .cursor_pointer()
                .hover(|s| s.bg(c(theme::LINE_SOFT)))
                .child(ui::icon(IconName::Users, 12., theme::INK_3))
                .on_click(cx.listener(move |this, _, _window, cx| {
                    cx.stop_propagation();
                    let path = path_for_group.clone();
                    let enabled: Vec<String> = this
                        .chat
                        .project_index(&path)
                        .and_then(|index| this.chat.projects.get(index))
                        .map(|project| {
                            project
                                .team
                                .active_members()
                                .into_iter()
                                .map(|member| member.id.to_string())
                                .collect()
                        })
                        .unwrap_or_default();
                    this.open_group_modal(&path, &enabled, cx);
                })),
        );
    }

    let header = header.on_click(cx.listener(move |this, _, _, cx| {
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
        .child(header);
    if menu_open {
        group = group.child(deferred(project_menu_card(
            app,
            project,
            nested,
            cx,
        )));
    }
    group.into_any_element()
}

/// 一个项目分组里的对话行：空态「暂无对话」、预览上限内的对话、「更多 N 条 /
/// 收起」。已归档的对话不在这里（它们只在项目名称菜单的「已归档」里看，见
/// `project_menu_archived_section`）。子项目（`nested`）整体比总项目往里缩一级。
fn project_conversation_rows(
    project: &ProjectSnapshot,
    nested: bool,
    active_conv_id: Option<&str>,
    now: u64,
    row_counter: &mut usize,
    cx: &mut Context<App>,
) -> Vec<AnyElement> {
    let mut rows: Vec<AnyElement> = Vec::new();
    let conv_count = project.conversations.len();
    let indent = if nested { 56. } else { 36. };
    // 一个项目就是一份连续列表：员工单聊、员工群聊与普通对话混排在一起
    // （顺序取自 `sorted_conversations`：置顶优先，其余按最近更新倒序）。
    let roster = project.roster.clone();
    if conv_count == 0 {
        rows.push(
            div()
                .flex_shrink_0()
                .pl(px(indent))
                .pr(px(8.))
                .py(px(6.))
                .child(ui::t(
                    crate::ui::i18n::tr("暂无对话", "No conversations"),
                    11.,
                    theme::INK_4,
                ))
                .into_any_element(),
        );
    } else {
        // A group shows at most CONVERSATION_PREVIEW_LIMIT chats until the user
        // expands it with the "更多" row below the list.
        let visible = chat::visible_conversation_count(conv_count, project.expanded);
        for conv in project.conversations.iter().take(visible) {
            let is_active = active_conv_id == Some(conv.id.as_str()) && project.active;
            let row_index = *row_counter;
            *row_counter += 1;
            rows.push(conversation_row(
                conv,
                &roster,
                is_active,
                nested,
                row_index,
                now,
                cx,
            ));
        }
        // Groups longer than the preview limit get a "更多 / 收起" row under their
        // list: expand to see every chat, collapse back to the newest few.
        if conv_count > chat::CONVERSATION_PREVIEW_LIMIT {
            let hidden = conv_count - chat::CONVERSATION_PREVIEW_LIMIT;
            let path_for_expand = project.path.clone();
            let is_expanded = project.expanded;
            let label = if is_expanded {
                crate::trf!("收起", "Show less")
            } else {
                crate::trf!("更多 {hidden} 条", "{hidden} more", hidden = hidden)
            };
            rows.push(conv_fold_row(
                format!("conv-more-{}", project.path),
                nested,
                is_expanded,
                label,
                cx,
                move |this, cx| {
                    this.set_conversation_group_expanded(&path_for_expand, !is_expanded, cx);
                },
            ));
        }
    }

    rows
}

/// 对话列表里的折叠行（「更多 N 条 / 收起」）：与对话行同样的缩进，左边一枚
/// chevron，右边一行文字。点一下走 `on_click`。
fn conv_fold_row(
    id: String,
    nested: bool,
    expanded: bool,
    label: String,
    cx: &mut Context<App>,
    on_click: impl Fn(&mut App, &mut Context<App>) + 'static,
) -> AnyElement {
    ui::h_flex()
        .id(SharedString::from(id))
        .flex_shrink_0()
        .mx(px(6.))
        .when(nested, |s| s.ml(px(26.)))
        .pl(px(if nested { 56. } else { 36. }))
        .pr(px(8.))
        .py(px(5.))
        .gap(px(5.))
        .items_center()
        .rounded(px(8.))
        .cursor_pointer()
        .hover(|h| h.bg(c(theme::SURFACE)))
        .child(ui::icon(
            if expanded {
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
            on_click(this, cx);
        }))
        .into_any_element()
}

/// 总项目分组末尾的「打开子项目」入口：工作区里还有没打开的仓库时才出现，
/// 点一下打开「打开子项目」弹窗。
fn open_subproject_row(parent: &str, cx: &mut Context<App>) -> AnyElement {
    let path = parent.to_string();
    ui::h_flex()
        .id(SharedString::from(format!("open-subproject-{parent}")))
        .flex_shrink_0()
        .ml(px(20.))
        .mr(px(6.))
        .pl(px(36.))
        .pr(px(8.))
        .py(px(5.))
        .gap(px(5.))
        .items_center()
        .rounded(px(8.))
        .cursor_pointer()
        .hover(|h| h.bg(c(theme::SURFACE)))
        .child(ui::icon(IconName::FolderPlus, 11., theme::INK_4))
        .child(ui::tb(
            crate::ui::i18n::tr("打开子项目", "Open a sub-project"),
            11.,
            theme::INK_3,
            ui::ui_medium(),
        ))
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            this.open_subproject_dialog(&path, cx);
        }))
        .into_any_element()
}

// -------------------------------------------------------------------------
// Sidebar search: conversation content
// -------------------------------------------------------------------------

/// Search box at the top of the sidebar. Typing searches the message content
/// of every conversation (or of the active project, see the scope chips).
/// 侧栏顶部的「新对话」按钮：开一条不绑定项目的对话，不用先选项目。
fn new_chat_button(cx: &mut Context<App>) -> AnyElement {
    div()
        .w_full()
        .flex_shrink_0()
        .px(px(10.))
        .pt(px(8.))
        .child(
            ui::h_flex()
                .id("sidebar-new-chat")
                .h(px(32.))
                .w_full()
                .rounded(px(8.))
                .bg(c(theme::BRAND))
                .justify_center()
                .items_center()
                .gap(px(6.))
                .cursor_pointer()
                .hover(|s| s.bg(c(theme::BRAND_600)))
                .child(ui::icon(IconName::Plus, 13., theme::SURFACE))
                .child(ui::tb(
                    crate::ui::i18n::tr("新对话", "New chat"),
                    12.5,
                    theme::SURFACE,
                    ui::ui_semibold(),
                ))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.new_unbound_conversation(window, cx);
                })),
        )
        .into_any_element()
}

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
            crate::ui::i18n::tr("当前项目", "This project"),
            project_only,
            true,
            cx,
        ))
        .child(search_scope_chip(
            "chat-search-scope-all",
            crate::ui::i18n::tr("全部项目", "All projects"),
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
        // 子项目里的命中带上总项目，和侧栏的分组一致（「总项目 › 子项目」）。
        let project_label = match app.chat.parent_name_of(&hit.project_path) {
            Some(parent) => format!("{parent} › {}", hit.project_name),
            None => hit.project_name.clone(),
        };
        let meta = if hit.count > 1 {
            crate::trf!(
                "{project} · {count} 处",
                "{project} · {count} matches",
                project = project_label,
                count = hit.count
            )
        } else {
            project_label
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
                        ui::h_flex()
                            .w_full()
                            .min_w_0()
                            .gap(px(5.))
                            .items_center()
                            .child(
                                div().min_w_0().overflow_hidden().child(ui::tb(
                                    hit.conversation_title.clone(),
                                    12.,
                                    theme::INK,
                                    ui::ui_medium(),
                                )),
                            )
                            // 已归档的对话不在主列表里，但搜索仍能找到它：标题后面带
                            // 一枚灰色胶囊，免得用户以为它的记录被删了。
                            .when(hit.archived, |s| {
                                s.child(ui::pill(
                                    crate::ui::i18n::tr("已归档", "Archived"),
                                    theme::LINE_SOFT,
                                    theme::INK_3,
                                ))
                            }),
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

pub(crate) fn chat_page(
    app: &mut App,
    window: &mut Window,
    cx: &mut Context<App>,
    ai_page: bool,
) -> AnyElement {
    // 只有 AI 页的对话页头带那一排按钮（运行 / 预览 / 外观 / CODE↗）：AI 页没有顶栏。
    // 代码页的对话在右侧对话列里，运行 / 预览 / 对话 / AI↗ 都在顶栏，不重复。
    // 消息下方的「产物引用」chip 要读产物清单；清单还没扫过（首次进对话页、或刚
    // 换过项目）就先扫一次。
    if !app.browser_lists_loaded {
        app.refresh_browser_lists(cx);
    }
    // 可运行目标：首次进入这个项目的对话时在后台扫一次（同一项目只扫一次）。
    app.ensure_run_targets_auto(cx);
    // AI 页没有顶栏，原来在顶栏里的「运行」入口（运行中胶囊 + 运行按钮）改放在
    // 对话页右上角；代码页的顶栏自带这两个，右侧对话列不重复。
    let run_chip = if ai_page {
        crate::views::run_panel::running_chip(app, cx)
    } else {
        None
    };
    // Only the title is needed here; cloning the whole conversation on every
    // frame copied the entire transcript for one string.
    let active_title = app.active_conversation().map(|conv| conv.title.clone());
    match active_title {
        Some(title) => {
            // 未绑定项目的对话（侧栏顶部「新对话」开出来、还没选工作区）：页头不显示
            // 项目名；临时选过文件夹的写那个文件夹的名字与路径，没选的写这条对话自己
            // 的临时目录（文件与命令都落在那里）。
            let unbound = chat::is_unbound_key(&app.active_project);
            let temp_workspace: Option<String> = app
                .chat
                .active_conversation
                .as_deref()
                .and_then(|id| app.chat.conversation_temp_workspace(id))
                .map(str::to_string);
            let temp_workspace_name = temp_workspace
                .as_deref()
                .map(|dir| {
                    std::path::Path::new(dir)
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| dir.to_string())
                })
                .unwrap_or_default();
            let project_name = app
                .chat
                .projects
                .iter()
                .find(|p| p.path == app.active_project)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| app.ws.folder_name.clone());
            let project_path = app.active_project.clone();
            // 子项目：页头副标题与标记里带上总项目，写成「总项目 › 子项目」。
            let parent_name = app.chat.parent_name_of(&app.active_project).map(str::to_string);
            let is_sub_project = parent_name.is_some();
            let project_label = match &parent_name {
                Some(parent) => format!("{parent} › {project_name}"),
                None => project_name.clone(),
            };
            let find_open = app.chat_find_open;
            let info_open = app.chat_info_open;
            // 飞书 / 企微式页头：对端头像 + 名称 + 一行副标题（员工的角色 / 群里
            // 都有谁 / 项目名），右侧是「角色详情 / 群信息」与搜索、代码工作台。
            let conversation = app.active_conversation();
            let kind = conversation
                .map(|conv| conv.kind.clone())
                .unwrap_or(chat::TeamChatKind::Agent);
            // 群聊形态：员工群聊，或者点名的「拉群协作」（主 agent + 点名的员工）。
            let group_like = conversation.is_some_and(|conv| conv.is_group_like());
            let picked: Vec<String> = conversation
                .map(|conv| conv.team_pick())
                .unwrap_or_default();
            let roster: Vec<chat::TeamMember> = app
                .chat
                .active_conversation
                .clone()
                .map(|id| app.roster_of_conversation(&id).to_vec())
                .unwrap_or_default();
            // 群聊的人数（页头上「群聊 · N 人」标记）。
            let group_count = conversation
                .map(|conv| conv.group_member_count())
                .unwrap_or(0);
            // 群里都有谁（页头副标题与「群信息」面板都用它）。
            let member_ids: Vec<String> = match &kind {
                chat::TeamChatKind::Group { members } => members.clone(),
                _ => picked.clone(),
            };
            let names: Vec<String> = member_ids
                .iter()
                .filter_map(|id| chat::resolve_member(&roster, id))
                .map(|member| member.name().to_string())
                .collect();
            let group_avatar = || {
                div()
                    .size(px(28.))
                    .rounded(px(8.))
                    .bg(c(theme::VIOLET_50))
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .child(ui::icon(IconName::Users, 14., theme::VIOLET))
                    .into_any_element()
            };
            let (avatar, name, subtitle) = match &kind {
                chat::TeamChatKind::Direct { member } => {
                    match chat::resolve_member(&roster, member) {
                        Some(member) => (
                            ui::avatar(member.initial(), 28., member.hue, theme::SURFACE)
                                .into_any_element(),
                            member.name().to_string(),
                            format!("{} · {project_label}", member.role()),
                        ),
                        None => (
                            ui::avatar("a", 28., theme::BRAND, theme::SURFACE).into_any_element(),
                            title.clone(),
                            project_label.clone(),
                        ),
                    }
                }
                chat::TeamChatKind::Group { .. } => (
                    group_avatar(),
                    // 群聊的标题就是生成出来的聊天名（模型起的名字），人数看
                    // 标题旁边的「协作」「N 人」两个标记。
                    title.clone(),
                    format!("{} · {project_label}", names.join("、")),
                ),
                // 拉群协作：主 agent + 点名的员工一起干活，页头按群聊展示（群聊
                // 标记 + 人数），标题仍是模型生成的聊天名。
                chat::TeamChatKind::Agent if group_like => (
                    group_avatar(),
                    title.clone(),
                    format!("{} · {project_label}", names.join("、")),
                ),
                chat::TeamChatKind::Agent => (
                    div()
                        .size(px(28.))
                        .rounded(px(8.))
                        .bg(c(theme::BRAND_50))
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .child(ui::icon(IconName::Sparkles, 14., theme::BRAND_600))
                        .into_any_element(),
                    title.clone(),
                    if unbound {
                        match &temp_workspace {
                            Some(dir) => format!("{temp_workspace_name} · {dir}"),
                            None => {
                                // 没选工作区的对话：工作目录是它自己的临时目录。
                                let scratch = app
                                    .chat
                                    .active_conversation
                                    .as_deref()
                                    .map(crate::core::prefs::conversation_scratch_dir)
                                    .map(|dir| dir.display().to_string())
                                    .unwrap_or_default();
                                format!(
                                    "{} · {scratch}",
                                    crate::ui::i18n::tr("临时目录", "Scratch")
                                )
                            }
                        }
                    } else {
                        format!("{project_label} · {project_path}")
                    },
                ),
            };
            let info_label = if group_like {
                crate::ui::i18n::tr("协作信息", "Collaboration info")
            } else if kind.is_direct() {
                crate::ui::i18n::tr("角色详情", "Role details")
            } else {
                crate::ui::i18n::tr("助手信息", "Assistant")
            };
            // 页头的头像就是「助手信息 / 角色详情 / 群信息」面板的入口（点一下展开 /
            // 收起）；页头右上角原来的「助手信息」「代码工作台」两个按钮合并成了一个
            // 「更多」下拉。
            let avatar_hint: SharedString = format!(
                "{} · {}",
                info_label,
                crate::ui::i18n::tr("点击展开", "click to open")
            )
            .into();
            let avatar_toggle = div()
                .id("chat-info-avatar")
                .size(px(28.))
                .rounded(px(8.))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .cursor_pointer()
                .when(info_open, |s| s.border_1().border_color(c(theme::BRAND_600)))
                .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
                .tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(avatar_hint.clone())
                        .build(window, cx)
                })
                .child(avatar)
                .on_click(cx.listener(|this, _, _, cx| this.toggle_chat_info_panel(cx)));
            let more_open = app.chat_more_menu_open;
            let header = ui::h_flex()
                .relative()
                .h(px(46.))
                .w_full()
                .flex_shrink_0()
                .px(px(20.))
                .gap(px(10.))
                .items_center()
                .border_b_1()
                .border_color(c(theme::LINE))
                .child(avatar_toggle)
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(1.))
                        .child(
                            ui::h_flex()
                                .w_full()
                                .min_w_0()
                                .gap(px(5.))
                                .items_center()
                                .child(
                                    div()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .child(ui::tb(
                                            name,
                                            13.,
                                            theme::INK,
                                            ui::ui_semibold(),
                                        )),
                                )
                                // 这条对话跑在总项目下的某个子项目里：标题旁标一下。
                                .when(is_sub_project, |s| {
                                    s.child(ui::pill(
                                        crate::ui::i18n::tr("子项目", "Sub-project"),
                                        theme::LINE_SOFT,
                                        theme::INK_3,
                                    ))
                                })
                                .when(group_count > 0, |s| {
                                    s.child(ui::pill(
                                        crate::ui::i18n::tr("协作", "Collab"),
                                        theme::VIOLET_50,
                                        theme::VIOLET,
                                    ))
                                })
                                .when(group_count > 0, |s| {
                                    s.child(ui::pill(
                                        crate::trf!("{} 人", "{} people", group_count),
                                        theme::LINE_SOFT,
                                        theme::INK_3,
                                    ))
                                })
                                // 临时工作区：用户挑的文件夹没有项目记录，只给这条对话用。
                                .when(temp_workspace.is_some(), |s| {
                                    s.child(ui::pill(
                                        crate::ui::i18n::tr("临时工作区", "Temporary workspace"),
                                        theme::AMBER_50,
                                        theme::AMBER_INK,
                                    ))
                                }),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(ui::t(subtitle, 10.5, theme::INK_4)),
                        ),
                )
                // 调试模式的「选择元素」：AI 页页头的右上角（代码页的对话列不重复，
                // 那个按钮在代码页顶栏里）。
                .when(ai_page, |s| {
                    s.children(select_element_slot(app, window, cx))
                })
                // 「搜索」文字按钮：排在「运行」左边（展开对话内查找栏时高亮）。
                .child(
                    ui::btn_outline(
                        "chat-find-toggle",
                        crate::ui::i18n::tr("搜索", "Search"),
                    )
                    .h(px(28.))
                    .px(px(9.))
                    .when(find_open, |s| {
                        s.bg(c(theme::BRAND_50))
                            .border_color(c(theme::BRAND_600))
                            .text_color(c(theme::BRAND_600))
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_chat_find(window, cx)
                    })),
                )
                // AI 页的「运行」入口：运行中胶囊 + 运行按钮。
                .when_some(run_chip, |s, chip| s.child(chip))
                .when(ai_page, |s| {
                    s.child(crate::views::run_panel::top_button(app.run_menu_open, cx))
                })
                // AI 页没有顶栏：功能面板的显示 / 收起按钮也留在页头右上角，与运行
                // 按钮并排；终端 / 文件 / Git / 产物在「更多」菜单里。
                .when(ai_page, |s| s.child(dock_top_button(app, cx)))
                .child(
                    ui::btn_outline(
                        "chat-more-actions",
                        crate::ui::i18n::tr("更多", "More"),
                    )
                    .h(px(28.))
                    .px(px(9.))
                    .when(more_open, |s| {
                        s.bg(c(theme::SURFACE_SOFT))
                            .border_color(c(theme::BRAND_600))
                    })
                    .child(ui::icon(IconName::ChevronDown, 10., theme::INK_3))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.chat_more_menu_open = !this.chat_more_menu_open;
                        this.chat_bind_menu_open = false;
                        this.more_menu_open = false;
                        this.project_menu = None;
                        this.theme_menu_open = false;
                        cx.notify();
                    })),
                )
                // AI 页没有顶栏，外观按钮与「CODE↗」一起放在页头右上角（代码页的
                // 顶栏已经有外观按钮与「AI↗」，右侧对话列里不再重复）。
                .when(ai_page, |s| {
                    s.child(crate::views::theme_menu::top_button(app, cx))
                })
                // AI 页页头右上角是「CODE↗」进代码页。
                .when(ai_page, |s| {
                    s.child(crate::views::dev::jump_button(
                        "jump-code",
                        IconName::Code,
                        "CODE",
                        cx,
                        Box::new(|this, window, cx| this.open_code_page(window, cx)),
                    ))
                });

            // 下拉菜单挂在页头内部（贴着页头右上角定位），并用 `deferred` 延后绘制：
            // 否则排在后面的消息列表会盖在菜单上。「Git」项上的数字就是这个工作区
            // 还没提交的更改数（不是仓库就不标）。
            let header = if more_open {
                let git_changed = if app.git.status.is_repo {
                    app.git.status.changed_count()
                } else {
                    0
                };
                header.child(deferred(chat_actions_menu(git_changed, cx)))
            } else {
                header
            };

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
                                .child(ui::t(note.clone(), 11.5, theme::INK_2)),
                        )
                        .child(crate::chat::live::feedback_copy_chip(
                            "dev-notice-copy",
                            note,
                            cx,
                        ))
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
            let column = column
                .child(crate::views::chat::render_messages(app, false, cx))
                .child(crate::views::chat::render_pinned_confirmation(
                    app, false, cx,
                ))
                .child(crate::views::chat::render_bottom(
                    app, window, cx, false,
                ))
                .into_any_element();
            // 右侧一列：变更列表里点开的「文件预览」优先（点了文件就是想看它），
            // 否则是「聊天信息」面板（角色详情 / 群信息）。两者共用同一列，不并排
            // ——聊天区本来就窄，再挤两列就只剩半屏了。
            let preview_open =
                crate::views::git_panel::diff_preview_open() && app.git.selected.is_some();
            if preview_open {
                // 预览面板 + 中间的拖动把手：宽度由用户拖（`prefs.preview_panel_width`）。
                let panel = crate::views::git_panel::diff_preview_panel(app, cx);
                crate::views::git_panel::dock_file_preview(app, column, panel, cx)
            } else if info_open {
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .h_full()
                    .items_start()
                    .child(column)
                    .child(crate::views::chat::render_peer_panel(app, cx))
                    .into_any_element()
            } else {
                column
            }
        }
        None => v_flex()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(c(theme::SURFACE))
            .items_center()
            .justify_center()
            .gap(px(10.))
            // 没有对话时页头整块不画，运行入口与外观按钮仍然留在右上角（与页头同一位置）。
            .when(ai_page, |s| {
                s.child(
                    ui::h_flex()
                        .absolute()
                        .top(px(10.))
                        .right(px(16.))
                        .gap(px(6.))
                        .items_center()
                        .when_some(run_chip, |s, chip| s.child(chip))
                        .child(crate::views::run_panel::top_button(app.run_menu_open, cx))
                        .child(dock_top_button(app, cx))
                        .child(crate::views::theme_menu::top_button(app, cx))
                        .when(ai_page, |s| {
                            s.child(crate::views::dev::jump_button(
                                "jump-code",
                                IconName::Code,
                                "CODE",
                                cx,
                                Box::new(|this, window, cx| this.open_code_page(window, cx)),
                            ))
                        }),
                )
            })
            .child(ui::icon(IconName::MessagesSquare, 32., theme::INK_4))
            .child(ui::tb(
                crate::ui::i18n::tr("还没有对话", "No conversations yet"),
                14.,
                theme::INK,
                ui::ui_medium(),
            ))
            .child(ui::t(
                crate::ui::i18n::tr(
                    "在左侧选择对话记录，或新建一个对话开始描述需求。",
                    "Select a conversation on the left, or create a new one to describe your request.",
                ),
                12.,
                theme::INK_3,
            ))
            .child(
                ui::btn_primary("chat-empty-new", crate::ui::i18n::tr("新建对话", "New chat")).on_click(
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
        crate::ui::i18n::tr("无结果", "No matches").to_string()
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
    // 每个仓库当前的更改数 / 领先数（Git 面板刷新时一起算好），胶囊上带一个数，
    // 不用点进去就知道哪个仓库有改动。
    let counts: Vec<(String, usize, usize)> = app
        .git
        .repos
        .iter()
        .map(|repo| (repo.rel.clone(), repo.status.changed_count(), repo.status.ahead))
        .collect();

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
            crate::ui::i18n::tr("仓库", "Repositories"),
            11.5,
            theme::INK_2,
            ui::ui_medium(),
        ));
    if repos.is_empty() {
        let discover_error = target.discover_repos_error();
        let (message, color) = match discover_error {
            Some(err) => (err, theme::RED_INK),
            None => (
                crate::ui::i18n::tr(
                    "当前工作目录下没有找到 Git 仓库（每个子文件夹可以是一个仓库）",
                    "No Git repository found under this workspace (each sub folder may be its own repository)",
                )
                .to_string(),
                theme::INK_4,
            ),
        };
        bar = bar.child(
            h_flex()
                .flex_1()
                .min_w_0()
                .gap(px(4.))
                .items_start()
                .child(div().min_w_0().child(ui::t(message.clone(), 11., color)))
                .child(crate::chat::live::feedback_copy_chip(
                    "git-discover-error-copy",
                    message,
                    cx,
                )),
        );
    }
    for (index, repo) in repos.into_iter().enumerate() {
        let is_active = repo.path == active;
        let label = if repo.rel.is_empty() {
            repo.name.clone()
        } else {
            repo.rel.clone()
        };
        let repo_path = repo.path.to_string_lossy().to_string();
        let (changed, ahead) = counts
            .iter()
            .find(|(rel, _, _)| rel == &repo.rel)
            .map(|(_, changed, ahead)| (*changed, *ahead))
            .unwrap_or((0, 0));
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
            .when(changed > 0, |s| {
                s.child(
                    div()
                        .text_size(px(10.5))
                        .line_height(relative(1.))
                        .font_weight(ui::ui_semibold())
                        .text_color(c(if is_active {
                            theme::SURFACE
                        } else {
                            theme::GREEN_INK
                        }))
                        .child(changed.to_string()),
                )
            })
            .when(ahead > 0, |s| {
                s.child(
                    div()
                        .text_size(px(10.5))
                        .line_height(relative(1.))
                        .font_weight(ui::ui_semibold())
                        .text_color(c(if is_active {
                            theme::SURFACE
                        } else {
                            theme::AMBER_INK
                        }))
                        .child(format!("↑{ahead}")),
                )
            })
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
                .child(crate::views::git_panel::diff_area(app, window, cx)),
        )
        .into_any_element()
}

// -------------------------------------------------------------------------
// Sidebar chrome: settings row
// -------------------------------------------------------------------------

/// Settings entry sitting directly under the conversation list (no separate
/// footer bar).
fn sidebar_settings_row(app: &App, cx: &mut Context<App>) -> AnyElement {
    let active = app.dev_tab == DevTab::Settings;
    let fg = if active {
        theme::BRAND_600
    } else {
        theme::INK_3
    };
    div()
        .w_full()
        .flex_shrink_0()
        .px(px(8.))
        .pb(px(8.))
        .child(
            ui::h_flex()
                .id("nav-settings")
                .h(px(38.))
                .px(px(9.))
                .gap(px(8.))
                .items_center()
                .rounded(px(8.))
                .cursor_pointer()
                .when(active, |s| s.bg(c(theme::BRAND_50)))
                .when(!active, |s| s.hover(|h| h.bg(c(theme::SURFACE))))
                .child(ui::icon(IconName::Settings, 15., fg))
                .child(
                    div()
                        .text_size(px(12.5))
                        .line_height(relative(1.))
                        .font_weight(ui::ui_medium())
                        .text_color(c(fg))
                        .child(crate::ui::i18n::tr("设置", "Settings")),
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.dev_tab = DevTab::Settings;
                    this.more_menu_open = false;
                    cx.notify();
                })),
        )
        .into_any_element()
}

// -------------------------------------------------------------------------
// Top bar
// -------------------------------------------------------------------------

/// 工具图标按钮：26×26 圆角方块，只有图标 + 悬停提示。「预览」与右侧面板的几个工具
/// （终端 / 文件 / Git / 产物）共用这一套，顶栏和 AI 页对话页头都用它。
///
/// `active` = 这个工具正开着（品牌淡底 + 品牌描边），与「运行」按钮的展开态同一套配色。
fn tool_icon_button(
    id: &'static str,
    icon: IconName,
    label: &'static str,
    active: bool,
    cx: &mut Context<App>,
    action: Box<dyn Fn(&mut App, &mut Window, &mut Context<App>)>,
) -> AnyElement {
    let hint: SharedString = label.into();
    div()
        .id(id)
        .size(px(26.))
        .rounded(px(7.))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .cursor_pointer()
        .bg(c(if active { 0xDBEAFE } else { theme::BRAND_50 }))
        .when(active, |s| s.border_1().border_color(c(theme::BRAND_600)))
        .hover(|s| s.bg(c(0xDBEAFE)))
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(hint.clone()).build(window, cx)
        })
        .child(ui::icon(icon, 13., theme::BRAND_600))
        .on_click(cx.listener(move |this, _, window, cx| action(this, window, cx)))
        .into_any_element()
}

/// 顶栏 / AI 页页头的「功能面板」图标按钮：一个按钮统一显示 / 收起右侧停靠面板
/// （预览 / 终端 / 文件 / Git 共用那一列）。面板开着就收起，收着就回到上次那个
/// 页签；面板开着时按钮高亮，图标也跟着换成「收起面板」那一枚。
fn dock_top_button(app: &App, cx: &mut Context<App>) -> AnyElement {
    let open = app.right_dock.is_some();
    let (icon, hint) = if open {
        (
            IconName::PanelRightClose,
            crate::ui::i18n::tr("收起功能面板", "Hide the side panel"),
        )
    } else {
        (
            IconName::PanelRightOpen,
            crate::ui::i18n::tr(
                "显示功能面板（终端 / 文件 / Git / 预览）",
                "Show the side panel (terminal / files / Git / preview)",
            ),
        )
    };
    tool_icon_button(
        "top-right-dock",
        icon,
        hint,
        open,
        cx,
        Box::new(|this, window, cx| this.toggle_right_dock(window, cx)),
    )
}

/// 「选择元素」在页头 / 顶栏右上角的位置（见 [`select_element_button`]）：只在设置
/// 里开了「调试模式」时出现，否则这一格留空。
pub(crate) fn select_element_slot(
    app: &App,
    window: &Window,
    cx: &mut Context<App>,
) -> Option<AnyElement> {
    if !app.prefs.debug_mode {
        return None;
    }
    let picking = app.app_element_picking(window, cx);
    Some(select_element_button(picking, cx))
}

/// 「选择元素」文字按钮：只在设置里开了「调试模式」时出现，摆在页头 / 顶栏的右上角
/// 按钮组里（AI 页页头、AI 新对话首页顶栏、代码页顶栏各一处）。
///
/// 点了之后进入拾取模式（界面上鼠标扫过的控件会高亮），再点一下控件就把它的位置与
/// 代码行发给对话；拾取期间按钮保持高亮。
pub(crate) fn select_element_button(picking: bool, cx: &mut Context<App>) -> AnyElement {
    let hint: SharedString = crate::ui::i18n::tr(
        "选择元素：点界面上任意控件，把它发给对话",
        "Select element: click any control to send it to the chat",
    )
    .into();
    ui::h_flex()
        .id("top-select-element")
        .h(px(26.))
        .px(px(9.))
        .gap(px(5.))
        .items_center()
        .flex_shrink_0()
        .rounded(px(7.))
        .cursor_pointer()
        .border_1()
        .border_color(c(if picking {
            theme::BRAND_600
        } else {
            theme::LINE
        }))
        .bg(c(if picking {
            theme::BRAND_50
        } else {
            theme::SURFACE
        }))
        .text_size(px(12.))
        .font_weight(ui::ui_medium())
        .text_color(c(if picking {
            theme::BRAND_600
        } else {
            theme::INK_3
        }))
        .hover(|h| h.bg(c(theme::SURFACE_SOFT)))
        .child(ui::icon(
            IconName::SquareDashedMousePointer,
            12.,
            if picking {
                theme::BRAND_600
            } else {
                theme::INK_3
            },
        ))
        .child(crate::ui::i18n::tr("选择元素", "Select element"))
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(hint.clone()).build(window, cx)
        })
        .on_click(cx.listener(|this, _, window, cx| {
            this.toggle_app_element_picking(window, cx)
        }))
        .into_any_element()
}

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

    // The mode switcher sits in the sidebar header (top-left of the window), so
    // the top bar starts with the workspace title / branch.

    match app.dev_tab {
        DevTab::Workbench => {
            // 分支只在代码编辑区底部的状态栏里显示（那是切换分支的入口）。
            bar = bar
                .child(ui::tb(
                    app.ws.title.clone(),
                    13.,
                    theme::INK,
                    ui::ui_semibold(),
                ))
                .child(div().flex_1());
            // 右上角的「启动预览」统一成「运行」：点开列出自动检测出的运行目标
            // （Rust / Node / Java / 应用预览），跑起来的显示运行中胶囊。
            if let Some(chip) = crate::views::run_panel::running_chip(app, cx) {
                bar = bar.child(chip);
            }
            bar = bar.child(crate::views::run_panel::top_button(
                app.run_menu_open,
                cx,
            ));
            // 调试模式的「选择元素」：摆在右上角这一组里（原来在输入框右下角）。
            if let Some(slot) = select_element_slot(app, window, cx) {
                bar = bar.child(slot);
            }
            bar = bar
                // 运行旁边的「功能面板」按钮：一个按钮统一显示 / 收起右侧面板
                // （预览 / 终端 / 文件 / Git 共用那一列）。
                .child(dock_top_button(app, cx));
            // 顶栏「对话」按钮：开关右侧的对话列（隐藏后编辑区占满整窗宽）。
            let chat_col_open = app.ide_chat_col_open;
            bar = bar
                .child(
                    ui::h_flex()
                        .id("top-chat-col")
                        .h(px(26.))
                        .px(px(9.))
                        .gap(px(5.))
                        .items_center()
                        .rounded(px(7.))
                        .cursor_pointer()
                        .border_1()
                        .border_color(c(if chat_col_open {
                            theme::BRAND_600
                        } else {
                            theme::LINE
                        }))
                        .bg(c(if chat_col_open {
                            theme::BRAND_50
                        } else {
                            theme::SURFACE
                        }))
                        .text_size(px(12.))
                        .font_weight(ui::ui_medium())
                        .text_color(c(if chat_col_open {
                            theme::BRAND_600
                        } else {
                            theme::INK_3
                        }))
                        .hover(|h| h.bg(c(theme::SURFACE_SOFT)))
                        .child(ui::icon(
                            IconName::MessageSquare,
                            12.,
                            if chat_col_open {
                                theme::BRAND_600
                            } else {
                                theme::INK_3
                            },
                        ))
                        .child(crate::ui::i18n::tr("对话", "Chat"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.ide_chat_col_open = !this.ide_chat_col_open;
                            cx.notify();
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
                        this.chat_more_menu_open = false;
                        this.project_menu = None;
                        this.branch_menu_open = false;
                        this.theme_menu_open = false;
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
                    crate::ui::i18n::tr("源代码管理", "Source Control"),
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
                .child(div().flex_1());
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
                                    .child(crate::ui::i18n::tr("SSH 已连接", "SSH connected")),
                            ),
                    )
                    .child(ui::tb(name, 13., theme::INK, ui::ui_semibold()))
                    .child(ui::t(summary, 11.5, theme::INK_3))
                    .child(div().flex_1())
                    .child(
                        ui::btn_outline(
                            "remote-disconnect-top",
                            crate::ui::i18n::tr("断开", "Disconnect"),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.remote_disconnect(cx))),
                    );
            } else {
                bar = bar
                    .child(ui::tb(
                        crate::ui::i18n::tr("SSH 主机与远程工作区", "SSH hosts & remote workspaces"),
                        13.,
                        theme::INK,
                        ui::ui_semibold(),
                    ))
                    .child(ui::pill(
                        crate::ui::i18n::tr("SSH 已就绪", "SSH ready"),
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
                    crate::ui::i18n::tr("项目详情", "Project details"),
                    13.,
                    theme::INK,
                    ui::ui_semibold(),
                ))
                .child(ui::pill(
                    crate::ui::i18n::tr("AI 团队 / 记忆 / 文件 / 产物", "AI team / memory / files / artifacts"),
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
                    crate::ui::i18n::tr("设置", "Settings"),
                    13.,
                    theme::INK,
                    ui::ui_semibold(),
                ))
                .child(div().flex_1())
                .child(
                    ui::btn_outline(
                        "settings-back-normal",
                        crate::ui::i18n::tr("返回对话", "Back to chat"),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dev_tab = DevTab::Workbench;
                        cx.notify();
                    })),
                );
        }
    }

    // 右上角固定一个「AI↗」：任何代码页子页都能一步回 AI 页。
    let _ = window;
    // 外观切换按钮放在「AI↗」左边：任何代码页子页都能直接切主题。
    bar.child(crate::views::theme_menu::top_button(app, cx))
        .child(ai_jump_button(cx))
        .into_any_element()
}

// -------------------------------------------------------------------------
// Status bar
// -------------------------------------------------------------------------

/// 状态栏（只有代码页的代码编辑区底部有）：dev 分支（点开可切换分支）+ 语言服务。
pub(crate) fn status_bar(app: &mut App, cx: &mut Context<App>) -> AnyElement {
    // 工作区外的文件（菜单 / 拖放 / 最近打开）：标签上只有文件名，完整路径放状态栏。
    let external_tab = app
        .ws
        .tabs
        .get(app.ws.active_tab)
        .filter(|tab| tab.external)
        .map(|tab| tab.rel.clone());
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
            // 有目标在跑时优先显示运行状态（它是更重要的信息），否则沿用预览状态。
            let live_run = app.live_run_summaries();
            let preview = if let Some(chip) = live_run.first() {
                crate::trf!("运行中 · {}", "Running · {}", chip.label)
            } else if app.preview_detached_open() {
                crate::ui::i18n::tr("预览 · 独立窗口", "Preview · detached window").to_string()
            } else if app.preview_open() {
                crate::ui::i18n::tr("预览 · 已停靠", "Preview · docked").to_string()
            } else {
                crate::ui::i18n::tr("预览 · 未启动", "Preview · not started").to_string()
            };
            let branch_open = app.branch_menu_open;
            bar = bar
                .child(
                    ui::h_flex()
                        .id("status-branch")
                        .h(px(21.))
                        .px(px(8.))
                        .gap(px(5.))
                        .items_center()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .when(branch_open, |s| {
                            s.bg(c(theme::BRAND_50))
                                .border_1()
                                .border_color(c(theme::BRAND_600))
                        })
                        .when(!branch_open, |s| {
                            s.border_1()
                                .border_color(c(theme::LINE))
                                .bg(c(theme::SURFACE_SOFT))
                                .hover(|h| h.bg(c(theme::SURFACE)))
                        })
                        .text_color(c(if branch_open {
                            theme::BRAND_600
                        } else {
                            theme::INK_2
                        }))
                        .font_weight(ui::ui_medium())
                        .child(ui::icon(
                            IconName::GitBranch,
                            11.,
                            if branch_open {
                                theme::BRAND_600
                            } else {
                                theme::INK_3
                            },
                        ))
                        .child(branch.clone())
                        .child(ui::icon(
                            if branch_open {
                                IconName::ChevronUp
                            } else {
                                IconName::ChevronDown
                            },
                            10.,
                            if branch_open {
                                theme::BRAND_600
                            } else {
                                theme::INK_3
                            },
                        ))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_branch_menu(cx))),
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
                            crate::ui::i18n::tr("无错误", "No errors"),
                            11.,
                            theme::GREEN_INK,
                        )),
                )
                .child(ui::t(crate::ui::i18n::tr("本地", "Local"), 11., theme::INK_3))
                .when_some(external_tab, |this, path| {
                    this.child(
                        div()
                            .w(px(1.))
                            .h(px(12.))
                            .bg(c(theme::LINE))
                            .flex_shrink_0(),
                    )
                    .child(ui::pill(
                        crate::ui::i18n::tr("外部文件", "External file"),
                        theme::AMBER_50,
                        theme::AMBER_INK,
                    ))
                    .child(ui::t(path, 11., theme::INK_3))
                })
                .child(
                    div()
                        .w(px(1.))
                        .h(px(12.))
                        .bg(c(theme::LINE))
                        .flex_shrink_0(),
                )
                // 语言服务：「语言服务」四个字 + 运行状态图标；详情面板贴着它正上方展开
                // （面板由 `language_service_segment` 自己挂，见 `views/workbench.rs`）。
                .child(crate::views::workbench::language_service_segment(app, cx))
                .child(div().flex_1())
                .child(ui::t(preview, 11., theme::INK_3))
                .child(ui::t("UTF-8", 11., theme::INK_3))
                .child(ui::t(
                    crate::ui::i18n::tr("空格: 2", "Spaces: 2"),
                    11.,
                    theme::INK_3,
                ));
        }
        DevTab::Git => {
            let remote = app.git.remote.clone().unwrap_or_else(|| {
                crate::ui::i18n::tr("未配置远程仓库", "Remote not configured").to_string()
            });
            let secrets = if app.prefs.check_secrets {
                crate::ui::i18n::tr("未发现敏感信息", "No sensitive data found")
            } else {
                crate::ui::i18n::tr("提交前检查已关闭", "Pre-commit check disabled")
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
                            crate::ui::i18n::tr("检查通过", "Checks passed"),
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
                .unwrap_or_else(|| crate::ui::i18n::tr("未连接", "Not connected").to_string());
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
                        crate::ui::i18n::tr("远程 · 未连接", "Remote · disconnected"),
                        11.,
                        theme::INK_3,
                    ))
                })
                .child(ui::t("LF · UTF-8", 11., theme::INK_3))
                .child(div().flex_1())
                .child(ui::t("SSH config: ~/.ssh/config", 11., theme::INK_3))
                .child(ui::t(
                    crate::ui::i18n::tr("远程：Linux", "Remote: Linux"),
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
                ProjectTab::Team => crate::ui::i18n::tr("AI 团队", "AI team"),
                ProjectTab::Memory => crate::ui::i18n::tr("项目记忆", "Memory"),
                ProjectTab::Items => crate::ui::i18n::tr("需求与待办", "Requirements & to-dos"),
                ProjectTab::Capabilities => crate::ui::i18n::tr("能力", "Capabilities"),
                ProjectTab::Files => crate::ui::i18n::tr("文件配置", "Files"),
                ProjectTab::Artifacts => crate::ui::i18n::tr("产物", "Artifacts"),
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
                    crate::ui::i18n::tr("v1.1.0 · 桌面端", "v1.1.0 · Desktop"),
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
    menu_item_with_badge(id, icon, label, None, cx, action)
}

/// 与 [`menu_item`] 同一行样式，右边多一个数字标记（Git 项用它显示更改数）。
fn menu_item_with_badge(
    id: &'static str,
    icon: IconName,
    label: &'static str,
    badge: Option<usize>,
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
        .when_some(badge, |s, count| {
            s.child(div().flex_1())
                .child(ui::pill(count.to_string(), theme::AMBER_50, theme::AMBER_INK))
        })
        .on_click(cx.listener(move |this, _, window, cx| {
            this.more_menu_open = false;
            this.chat_more_menu_open = false;
            action(this, window, cx);
            cx.notify();
        }))
}

/// 「选择工作区」下拉里的一行项目：文件夹图标 + 项目名 + 路径 + 对话数，点一下把这
/// 条对话归入那个项目（见 `App::bind_conversation_to_project`）。`current` 是这条对话
/// 现在就归着的那个项目，行尾打勾标出来。行按 SURFACE 底的菜单设计（悬停
/// SURFACE_SOFT），与 `bind_project_menu` 同一底色。
fn bind_project_row(
    index: usize,
    key: &str,
    name: &str,
    count: usize,
    current: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    let path_for_click = key.to_string();
    ui::h_flex()
        .id(("chat-bind-project-row", index))
        .h(px(34.))
        .px(px(8.))
        .gap(px(8.))
        .items_center()
        .flex_shrink_0()
        .rounded(px(7.))
        .cursor_pointer()
        .hover(|h| h.bg(c(theme::SURFACE_SOFT)))
        .child(ui::icon(
            IconName::Folder,
            13.,
            if current {
                theme::BRAND_600
            } else {
                theme::INK_3
            },
        ))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(1.))
                .child(ui::tb(name.to_string(), 12., theme::INK, ui::ui_medium()))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(ui::t(key.to_string(), 10., theme::INK_4)),
                ),
        )
        .when(current, |s| {
            s.child(ui::icon(IconName::Check, 12., theme::BRAND_600))
        })
        .child(ui::t(
            crate::trf!("{count} 条对话", "{count} chats", count = count),
            10.,
            theme::INK_4,
        ))
        .on_click(cx.listener(move |this, _, window, cx| {
            this.chat_bind_menu_open = false;
            this.chat_tray = None;
            this.bind_conversation_to_project(&path_for_click, window, cx);
        }))
        .into_any_element()
}

/// 输入框左下角「选择工作区」的下拉（入口见 `views::chat::workspace_chip`；菜单本身由
/// `render_bottom` 排在输入框上方、左对齐）：列出已有项目（按侧栏顺序，当前这条对话
/// 所属的项目打勾），末尾「选择文件夹…」与「远程开发（SSH）…」。选已有项目直接归入；
/// 选文件夹时按它自己的情况落地 —— 有项目记录就归入那个项目，没有记录就当这条对话的
/// 临时工作区（见 `App::choose_conversation_workspace_folder`）。已经有临时工作区的对话
/// 在最上面多一个「保存为项目」，把那个文件夹记成项目条目。
///
/// 已经归入项目的对话也能开这个下拉（换工作区就是换项目）：那种对话的工作目录由项目
/// 决定，所以不出现「选择文件夹…」「远程开发（SSH）…」两行。
pub(crate) fn bind_project_menu(app: &App, cx: &mut Context<App>) -> AnyElement {
    let mut menu = v_flex()
        .id("chat-bind-menu")
        .w(px(286.))
        .max_h(px(340.))
        .overflow_y_scroll()
        .p(px(6.))
        .rounded(px(10.))
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .shadow_md()
        .gap(px(2.))
        .occlude()
        .child(div().px(px(8.)).py(px(4.)).child(ui::t(
            crate::ui::i18n::tr(
                "这条对话在哪个工作区里干活？",
                "Which workspace does this chat work in?",
            ),
            11.,
            theme::INK_4,
        )));
    let active_id = app.chat.active_conversation.as_deref();
    // 这条对话还是没归入项目的（未绑定桶里）：只有这种对话才给「选择文件夹…」与
    // 「远程开发（SSH）…」—— 归入项目之后工作目录由项目决定。
    let active_unbound = active_id.is_some_and(|id| app.chat.conversation_is_unbound(id));
    // 这条对话已经归入的项目（未归入项目时是未绑定桶的 key，不在下面的项目列表里）：
    // 在下拉里打勾标出当前工作区。
    let current_key: Option<String> = active_id.and_then(|id| app.chat.find_conversation_project(id));
    // 这条对话有临时工作区（挑了一个没有项目记录的文件夹）：给一个「保存为项目」，
    // 把那个文件夹记成项目条目、对话归入其中（见
    // `App::save_conversation_workspace_as_project`）。
    let temp_workspace: Option<String> = app
        .chat
        .active_conversation
        .as_deref()
        .and_then(|id| app.chat.conversation_temp_workspace(id))
        .map(str::to_string);
    if let Some(dir) = temp_workspace {
        menu = menu
            .child(
                ui::h_flex()
                    .id("chat-bind-save-project")
                    .h(px(36.))
                    .px(px(8.))
                    .gap(px(8.))
                    .items_center()
                    .flex_shrink_0()
                    .rounded(px(7.))
                    .cursor_pointer()
                    .hover(|h| h.bg(c(theme::SURFACE_SOFT)))
                    .child(ui::icon(IconName::FolderCheck, 13., theme::INK_3))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(ui::tb(
                                crate::ui::i18n::tr("保存为项目", "Save as project"),
                                12.,
                                theme::INK,
                                ui::ui_medium(),
                            ))
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .child(ui::t(
                                        crate::ui::i18n::tr(
                                            "把当前工作区记成项目，对话跟着归入",
                                            "Keep this workspace as a project and move the chat into it",
                                        ),
                                        10.,
                                        theme::INK_4,
                                    )),
                            ),
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.chat_bind_menu_open = false;
                        this.save_conversation_workspace_as_project(window, cx);
                    })),
            )
            .child(ui::hline(theme::LINE_SOFT));
    }
    let projects: Vec<(String, String, usize)> = app
        .chat
        .sidebar_projects()
        .into_iter()
        .map(|project| {
            (
                project.path.clone(),
                project.name.clone(),
                project.conversations.len(),
            )
        })
        .collect();
    if projects.is_empty() {
        menu = menu.child(div().px(px(8.)).py(px(6.)).child(ui::t(
            crate::ui::i18n::tr(
                "还没有项目记录：打开过的工作目录才会成为项目。",
                "No projects yet: only directories you have opened become projects.",
            ),
            11.,
            theme::INK_4,
        )));
    }
    for (index, (key, name, count)) in projects.into_iter().enumerate() {
        let current = current_key.as_deref() == Some(key.as_str());
        menu = menu.child(bind_project_row(index, &key, &name, count, current, cx));
    }
    let menu = menu.child(ui::hline(theme::LINE_SOFT));
    // 「选择文件夹…」与「远程开发（SSH）…」只给还没归入项目的对话：已经归入项目的
    // 对话，工作目录由项目决定（换工作区就是换项目，从上面那列项目里挑）。
    let menu = if active_unbound {
        menu.child(
            ui::h_flex()
                .id("chat-bind-open-folder")
                .h(px(36.))
                .px(px(8.))
                .gap(px(8.))
                .items_center()
                .flex_shrink_0()
                .rounded(px(7.))
                .cursor_pointer()
                .hover(|h| h.bg(c(theme::SURFACE_SOFT)))
                .child(ui::icon(IconName::FolderPlus, 13., theme::INK_3))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(1.))
                        .child(ui::tb(
                            crate::ui::i18n::tr("选择文件夹…", "Choose folder…"),
                            12.,
                            theme::INK,
                            ui::ui_medium(),
                        ))
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(ui::t(
                                    crate::ui::i18n::tr(
                                        "已有项目直接归入，新文件夹只当这条对话的工作区",
                                        "An existing project is joined; a new folder only becomes this chat's workspace",
                                    ),
                                    10.,
                                    theme::INK_4,
                                )),
                        ),
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.chat_bind_menu_open = false;
                    this.choose_conversation_workspace_dialog(window, cx);
                })),
        )
        .child(
            ui::h_flex()
                .id("chat-bind-open-remote")
                .h(px(36.))
                .px(px(8.))
                .gap(px(8.))
                .items_center()
                .flex_shrink_0()
                .rounded(px(7.))
                .cursor_pointer()
                .hover(|h| h.bg(c(theme::SURFACE_SOFT)))
                .child(ui::icon(IconName::Server, 13., theme::INK_3))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(1.))
                        .child(ui::tb(
                            crate::ui::i18n::tr("远程开发（SSH）…", "Remote development (SSH)…"),
                            12.,
                            theme::INK,
                            ui::ui_medium(),
                        ))
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(ui::t(
                                    crate::ui::i18n::tr(
                                        "挑一台已保存的主机与远端目录",
                                        "Pick a saved host and a remote directory",
                                    ),
                                    10.,
                                    theme::INK_4,
                                )),
                        ),
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.choose_conversation_workspace_remote_dialog(window, cx);
                })),
        )
    } else {
        menu
    };
    // 整行的容器：让菜单贴在输入框左边（在 v_flex 里固定宽度会横向拉伸居中）。
    ui::h_flex()
        .w_full()
        .flex_shrink_0()
        .child(menu)
        .into_any_element()
}

/// 对话页头右上角的下拉菜单：终端 / 文件浏览 / Git / 产物。前三项都停靠到右侧面板，
/// 不离开对话页；`git_changed` 是「Git」项右边那个更改数标记（0 不显示）。
///
/// 挂在页头里（`relative` + 绝对定位），锚在页头右上角正下方；`deferred` 由调用方
/// 处理，这样菜单浮在消息列表之上。
fn chat_actions_menu(git_changed: usize, cx: &mut Context<App>) -> AnyElement {
    v_flex()
        .id("chat-actions-menu")
        .absolute()
        .top(px(40.))
        .right(px(14.))
        .w(px(198.))
        .p(px(6.))
        .rounded(px(10.))
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .shadow_md()
        .gap(px(2.))
        .occlude()
        // 「预览」排在最前：页头那个单独的预览按钮已经并进「功能面板」开关，这里
        // 留一个直达「预览」页签的入口。
        .child(menu_item(
            "chat-more-preview",
            IconName::MonitorPlay,
            crate::ui::i18n::tr("预览", "Preview"),
            cx,
            Box::new(|this, window, cx| {
                this.open_right_dock_preview(window, cx);
            }),
        ))
        .child(menu_item(
            "chat-more-terminal",
            IconName::SquareTerminal,
            crate::ui::i18n::tr("终端", "Terminal"),
            cx,
            Box::new(|this, window, cx| {
                this.open_right_dock_terminal(window, cx);
            }),
        ))
        .child(menu_item(
            "chat-more-files",
            IconName::FolderTree,
            crate::ui::i18n::tr("文件浏览", "Browse files"),
            cx,
            Box::new(|this, _window, cx| {
                this.open_right_dock_files(cx);
            }),
        ))
        .child(menu_item_with_badge(
            "chat-more-git",
            IconName::GitBranch,
            crate::ui::i18n::tr("Git", "Git"),
            (git_changed > 0).then_some(git_changed),
            cx,
            Box::new(|this, window, cx| {
                this.open_right_dock_git(window, cx);
            }),
        ))
        .child(menu_item(
            "chat-more-artifacts",
            IconName::Package,
            crate::ui::i18n::tr("产物", "Artifacts"),
            cx,
            Box::new(|this, window, cx| {
                let path = this.active_project.clone();
                if !path.is_empty() {
                    this.open_project_artifacts(&path, window, cx);
                }
            }),
        ))
        .into_any_element()
}

// -------------------------------------------------------------------------
// Project menu (sidebar "⋮")
// -------------------------------------------------------------------------

/// Dropdown of one project, anchored below its sidebar row. 总项目（`nested ==
/// false`）在它下面多一项「打开子项目…」，子项目则把「删除项目」换成「关闭子项目」。
fn project_menu_card(
    app: &App,
    project: &ProjectSnapshot,
    nested: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    let path = project.path.as_str();
    let unopened_repos = project.unopened_repos;
    let path_detail = path.to_string();
    let path_group = path.to_string();
    let path_browse = path.to_string();
    let path_term = path.to_string();
    let path_artifacts = path.to_string();
    let path_delete = path.to_string();
    let path_subproject = path.to_string();
    let path_close = path.to_string();

    let mut menu = v_flex()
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
            crate::ui::i18n::tr("项目详情", "Project details"),
            theme::INK_2,
            None,
            cx,
            Box::new(move |this, window, cx| {
                this.open_project_detail(&path_detail, ProjectTab::Team, window, cx);
            }),
        ))
        // 拉群协作：把几位 AI 员工拉进一个群聊，直接在这个项目里开聊。
        .child(project_menu_row(
            SharedString::from(format!("project-menu-group-{path}")),
            IconName::Users,
            crate::ui::i18n::tr("发起协作", "Start collaboration"),
            theme::INK_2,
            None,
            cx,
            Box::new(move |this, _window, cx| {
                let enabled: Vec<String> = this
                    .chat
                    .project_index(&path_group)
                    .and_then(|index| this.chat.projects.get(index))
                    .map(|project| {
                        project
                            .team
                            .active_members()
                            .into_iter()
                            .map(|member| member.id.to_string())
                            .collect()
                    })
                    .unwrap_or_default();
                this.open_group_modal(&path_group, &enabled, cx);
            }),
        ));

    // 多仓库工作区：工作区里还有没挂上来的仓库时，给一个「打开子项目…」入口。
    // 已经全打开了（或者这个工作区只有一个仓库）就不占位置。
    if !nested && unopened_repos > 0 {
        menu = menu.child(project_menu_row(
            SharedString::from(format!("project-menu-subproject-{path}")),
            IconName::FolderPlus,
            crate::ui::i18n::tr("打开子项目…", "Open a sub-project…"),
            theme::INK_2,
            Some(unopened_repos.to_string()),
            cx,
            Box::new(move |this, _window, cx| {
                this.open_subproject_dialog(&path_subproject, cx);
            }),
        ));
    }

    menu = menu
        .child(div().my(px(3.)).child(ui::hline(theme::LINE_SOFT)))
        .child(project_menu_row(
            SharedString::from(format!("project-menu-browse-{path}")),
            IconName::FolderTree,
            crate::ui::i18n::tr("浏览文件", "Browse files"),
            theme::INK_2,
            None,
            cx,
            Box::new(move |this, window, cx| {
                this.browse_project_files(&path_browse, window, cx);
            }),
        ))
        .child(project_menu_row(
            SharedString::from(format!("project-menu-term-{path}")),
            IconName::SquareTerminal,
            crate::ui::i18n::tr("打开终端", "Open terminal"),
            theme::INK_2,
            None,
            cx,
            Box::new(move |this, window, cx| {
                this.open_project_terminal(&path_term, window, cx);
            }),
        ))
        .child(project_menu_row(
            SharedString::from(format!("project-menu-artifacts-{path}")),
            IconName::Package,
            crate::ui::i18n::tr("查看产物", "View artifacts"),
            theme::INK_2,
            None,
            cx,
            Box::new(move |this, window, cx| {
                this.open_project_artifacts(&path_artifacts, window, cx);
            }),
        ))
        .child(div().my(px(3.)).child(ui::hline(theme::LINE_SOFT)))
        // 项目名称颜色：一排色点 + 「自定义颜色…」，直接在菜单里改（见下）。
        .child(project_color_section(app, project, cx))
        .child(div().my(px(3.)).child(ui::hline(theme::LINE_SOFT)));

    // 已归档：侧栏的对话列表里不再给已归档的对话留位置，入口收在这里 —— 点一下
    // 就在菜单里列出这个项目已归档的对话。
    if !project.archived.is_empty() {
        menu = menu
            .child(project_menu_archived_section(project, cx))
            .child(div().my(px(3.)).child(ui::hline(theme::LINE_SOFT)));
    }

    if nested {
        // 子项目：只收起侧栏入口，对话留在总项目下，不删任何东西。
        menu = menu.child(project_menu_row(
            SharedString::from(format!("project-menu-close-{path}")),
            IconName::FolderX,
            crate::ui::i18n::tr("关闭子项目", "Close sub-project"),
            theme::INK_2,
            None,
            cx,
            Box::new(move |this, window, cx| {
                this.close_sub_project(&path_close, window, cx);
            }),
        ));
    } else {
        menu = menu.child(project_menu_row(
            SharedString::from(format!("project-menu-delete-{path}")),
            IconName::Trash,
            crate::ui::i18n::tr("删除项目", "Delete project"),
            theme::RED_INK,
            None,
            cx,
            Box::new(move |this, _window, cx| {
                this.request_delete_project(&path_delete, cx);
            }),
        ));
    }

    menu.into_any_element()
}

/// 下拉菜单里的「项目名称颜色」：标题 + 恢复自动配色的小字、一排色点，以及
/// 展开后的自定义输入框（`#RRGGBB` 回车应用）。改完菜单不收起，好接着试色。
fn project_color_section(
    app: &App,
    project: &ProjectSnapshot,
    cx: &mut Context<App>,
) -> AnyElement {
    let path = project.path.clone();
    let current = project.color;
    let custom = project.custom_color;
    let editing = app.project_color_editing.as_deref() == Some(project.path.as_str());
    let error = if editing {
        app.project_color_error.clone()
    } else {
        None
    };

    let mut block = v_flex().w_full().gap(px(4.)).px(px(8.)).py(px(4.));

    // 标题行：左边「项目名称颜色」，右边「自动」（自定义过颜色时点一下恢复）。
    let path_auto = path.clone();
    let auto_label_color = if custom {
        theme::BRAND_600
    } else {
        theme::INK_4
    };
    let mut head = ui::h_flex().w_full().items_center().gap(px(6.)).child(ui::t(
        crate::ui::i18n::tr("项目名称颜色", "Name color"),
        10.5,
        theme::INK_4,
    ));
    let auto_chip = div()
        .id(SharedString::from(format!("project-color-auto-{path}")))
        .block_mouse_except_scroll()
        .ml_auto()
        .text_size(px(10.5))
        .line_height(relative(1.))
        .text_color(c(auto_label_color))
        .when(custom, |s| {
            s.cursor_pointer()
                .hover(|h| h.text_color(c(theme::BRAND_600)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.set_project_color(&path_auto, None, cx);
                }))
        })
        .child(crate::ui::i18n::tr("自动", "Auto"));
    head = head.child(auto_chip);
    block = block.child(head);

    // 一排色点：当前用的那个套一圈描边。就算没自定义过，也把自动配出来的
    // 那个色点标出来，用户知道现在是哪个颜色。
    let mut swatches = ui::h_flex().w_full().gap(px(6.)).items_center();
    for (index, hex) in chat::PROJECT_COLORS.iter().enumerate() {
        let hex = *hex;
        let selected = current == hex;
        let path_swatch = path.clone();
        swatches = swatches.child(
            div()
                .id(SharedString::from(format!("project-color-{path}-{index}")))
                .block_mouse_except_scroll()
                .size(px(16.))
                .rounded(px(999.))
                .flex_shrink_0()
                .cursor_pointer()
                // 深色下提亮一档，色点在深色菜单里也认得出是什么颜色。
                .bg(theme::project_ink(hex))
                .when(selected, |s| {
                    s.border_2().border_color(c(theme::INK))
                })
                .when(!selected, |s| {
                    s.border_1().border_color(c(theme::LINE)).hover(|h| {
                        h.border_color(c(theme::INK_3))
                    })
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.set_project_color(&path_swatch, Some(hex), cx);
                })),
        );
    }
    block = block.child(swatches);

    // 自定义颜色：收起时是一行「自定义颜色…」，展开后是输入框 + 应用。
    if editing {
        let input = div()
            .flex_1()
            .min_w_0()
            .h(px(26.))
            .px(px(6.))
            .rounded(px(6.))
            .bg(c(theme::SURFACE_SOFT))
            .border_1()
            .border_color(c(theme::LINE))
            .flex()
            .items_center()
            .child(
                Input::new(&app.project_color_input)
                    .id("project-color-input")
                    .appearance(false)
                    .bordered(false)
                    .h(px(24.))
                    .w_full()
                    .px(px(2.))
                    .text_size(px(11.5))
                    .text_color(c(theme::INK)),
            );
        block = block.child(
            ui::h_flex().w_full().gap(px(6.)).items_center().child(input).child(
                ui::btn_outline(
                    "project-color-apply",
                    crate::ui::i18n::tr("应用", "Apply"),
                )
                .h(px(26.))
                .px(px(8.))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.apply_project_color_input(window, cx);
                })),
            ),
        );
        if let Some(error) = error {
            block = block.child(ui::t(error, 10.5, theme::RED_INK));
        }
    } else {
        let path_edit = path.clone();
        block = block.child(
            ui::h_flex()
                .id(SharedString::from(format!("project-color-custom-{path}")))
                .block_mouse_except_scroll()
                .w_full()
                .h(px(26.))
                .px(px(4.))
                .rounded(px(6.))
                .gap(px(6.))
                .items_center()
                .cursor_pointer()
                .hover(|h| h.bg(c(theme::SURFACE_SOFT)))
                .child(ui::icon(IconName::Palette, 12., theme::INK_3))
                .child(ui::t(
                    crate::ui::i18n::tr("自定义颜色…", "Custom color…"),
                    11.5,
                    theme::INK_2,
                ))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.open_project_color_editor(&path_edit, window, cx);
                })),
        );
    }

    block.into_any_element()
}

/// 下拉菜单里的一行。`hint` 是跟在右边的小字（比如还能打开几个子项目）。
fn project_menu_row(
    id: SharedString,
    icon: IconName,
    label: &'static str,
    color: u32,
    hint: Option<String>,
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
        .when_some(hint, |s, hint| {
            s.child(div().flex_1()).child(ui::t(hint, 10.5, theme::INK_4))
        })
        .on_click(cx.listener(move |this, _, window, cx| {
            this.project_menu = None;
            action(this, window, cx);
            cx.notify();
        }))
}

/// 项目名称菜单里的「已归档 N 条」入口：侧栏的对话列表不再显示已归档的对话，
/// 要看它们得在菜单里点开这一区。展开 / 收起只动这一区，菜单本身保持展开。
fn project_menu_archived_section(project: &ProjectSnapshot, cx: &mut Context<App>) -> AnyElement {
    let path_for_toggle = project.path.clone();
    let list_id = SharedString::from(format!("project-menu-archived-list-{}", project.path));
    let expanded = project.menu_archived_expanded;
    let label = crate::trf!(
        "已归档 {count} 条",
        "{count} archived",
        count = project.archived.len()
    );
    let mut section = v_flex().w_full().gap(px(2.)).child(
        ui::h_flex()
            .id(SharedString::from(format!(
                "project-menu-archived-{}",
                project.path
            )))
            .h(px(30.))
            .px(px(8.))
            .rounded(px(7.))
            .gap(px(8.))
            .items_center()
            .cursor_pointer()
            .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
            .child(ui::icon(IconName::Archive, 13., theme::INK_2))
            .child(ui::t(label, 12., theme::INK_2))
            .child(div().flex_1())
            .child(ui::icon(
                if expanded {
                    IconName::ChevronUp
                } else {
                    IconName::ChevronDown
                },
                12.,
                theme::INK_4,
            ))
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.set_menu_archived_expanded(&path_for_toggle, !expanded, cx);
            })),
    );
    if expanded {
        let now = chat::now_ms();
        let mut rows = v_flex().w_full().gap(px(2.));
        for conv in &project.archived {
            rows = rows.child(project_menu_archived_row(conv, now, cx));
        }
        // 归档的条数可能不少：列表封顶后自己滚，免得把菜单顶出侧栏。
        section = section.child(
            div()
                .id(list_id)
                .w_full()
                .max_h(px(196.))
                .overflow_y_scroll()
                .child(rows),
        );
    }
    section.into_any_element()
}

/// 菜单里的一条已归档对话：点开它（菜单收起），右键只有「取消归档」。整区都是
/// 已归档的对话，所以这里不再挂头像与「已归档」胶囊。
fn project_menu_archived_row(conv: &ConvSnapshot, now: u64, cx: &mut Context<App>) -> AnyElement {
    let conv_id = conv.id.clone();
    let time = chat::format_relative(conv.updated_at, now);
    ui::h_flex()
        .id(SharedString::from(format!(
            "project-menu-conv-{}",
            conv.id
        )))
        .block_mouse_except_scroll()
        .flex_shrink_0()
        .h(px(28.))
        .pl(px(22.))
        .pr(px(8.))
        .rounded(px(7.))
        .gap(px(6.))
        .items_center()
        .cursor_pointer()
        .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_size(px(11.5))
                .line_height(relative(1.))
                .text_color(c(theme::INK_2))
                .child(conv.title.clone()),
        )
        .when(conv.responding || conv.unread, |s| {
            s.child(conv_status_indicator(conv.responding, conv.unread, cx))
        })
        .child(ui::t(time, 10., theme::INK_4))
        .on_click(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.project_menu = None;
            this.dev_tab = DevTab::Workbench;
            this.select_conversation(&conv_id, window, cx);
        }))
        .context_menu(conversation_context_menu(
            cx.entity(),
            conv.id.clone(),
            conv.pinned,
            conv.todo,
            true,
        ))
        .into_any_element()
}

/// Confirmation dialog of "删除对话": only this conversation record is
/// dropped; the project and the files on disk stay.
fn conversation_delete_dialog(
    conversation_id: &str,
    title: &str,
    archived: bool,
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
            crate::ui::i18n::tr(
                "只删除这条对话记录，项目和工作目录里的文件都不会被删除。",
                "Only this chat record is removed; the project and the files in the working directory are kept.",
            ),
            12.,
            theme::INK_3,
        ))
        // 已归档的对话本来就不在主列表里，删掉之后没有别的地方能找回来。
        .when(archived, |s| {
            s.child(ui::t(
                crate::ui::i18n::tr(
                    "已归档的对话删除后不可恢复。",
                    "An archived chat cannot be restored once deleted.",
                ),
                12.,
                theme::INK_3,
            ))
        })
        .child(
            ui::h_flex()
                .w_full()
                .gap(px(8.))
                .justify_end()
                .child(
                    ui::btn_outline(
                        "conversation-delete-cancel",
                        crate::ui::i18n::tr("取消", "Cancel"),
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
                        .child(crate::ui::i18n::tr("删除", "Delete"))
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
                    cx,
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
            crate::ui::i18n::tr(
                "还有对话正在执行，确定关闭客户端？",
                "A conversation is still running. Close the app anyway?",
            ),
            15.,
            theme::INK,
            ui::ui_semibold(),
        ))
        .child(ui::t(
            crate::ui::i18n::tr(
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
                    ui::btn_outline("quit-confirm-cancel", crate::ui::i18n::tr("取消", "Cancel"))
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
                        .child(crate::ui::i18n::tr("关闭客户端", "Close app"))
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
/// 「打开子项目」弹窗：列出总项目工作区里找到的仓库，点「打开」把它作为子项目
/// 挂到总项目下并切过去开聊；已打开的标「已打开」。
/// 远程总项目（`remote_host` 有值）的仓库要连 SSH 才扫得到：扫描中 / 扫描失败
/// 都在列表区域里说明，不出「没有可打开的仓库」的假空态。
fn subproject_dialog(
    parent_name: &str,
    remote_host: Option<&str>,
    loading: bool,
    error: Option<&str>,
    candidates: &[crate::app::SubprojectCandidate],
    cx: &mut Context<App>,
) -> AnyElement {
    let mut list = v_flex()
        .w_full()
        .rounded(px(10.))
        .bg(c(theme::SURFACE_SOFT))
        .border_1()
        .border_color(c(theme::LINE))
        .overflow_hidden();

    if loading {
        list = list.child(
            div().px(px(12.)).py(px(12.)).child(ui::t(
                crate::trf!(
                    "正在扫描远程主机 {} 上的仓库…",
                    "Scanning repositories on {}…",
                    remote_host.unwrap_or_default()
                ),
                11.5,
                theme::INK_3,
            )),
        );
    } else if let Some(error) = error {
        list = list.child(
            div().px(px(12.)).py(px(12.)).child(ui::t(error.to_string(), 11.5, theme::RED_INK)),
        );
    } else if candidates.is_empty() {
        list = list.child(
            div().px(px(12.)).py(px(12.)).child(ui::t(
                crate::ui::i18n::tr(
                    "这个工作区里没有找到可打开的仓库（每个子文件夹可以是一个仓库）。",
                    "No repository to open was found in this workspace (each sub folder may be its own repository).",
                ),
                11.5,
                theme::INK_4,
            )),
        );
    }

    for (index, candidate) in candidates.iter().enumerate() {
        let path = candidate.path.clone();
        let last = index + 1 == candidates.len();
        // 分支名 + 已有对话数：重开已关闭的子项目时能看到记录都还在。
        let mut facts: Vec<String> = Vec::new();
        if !candidate.branch.is_empty() {
            facts.push(candidate.branch.clone());
        }
        facts.push(if candidate.conversations == 0 {
            crate::ui::i18n::tr("暂无对话", "No chats").to_string()
        } else {
            crate::trf!("{} 条对话", "{} chats", candidate.conversations)
        });
        let facts = facts.join(" · ");

        let mut row = ui::h_flex()
            .id(("subproject-row", index))
            .w_full()
            .px(px(10.))
            .py(px(9.))
            .gap(px(9.))
            .items_center()
            .when(!last, |s| {
                s.border_b_1().border_color(c(theme::LINE_SOFT))
            })
            .when(!candidate.opened, |s| s.hover(|h| h.bg(c(theme::SURFACE))))
            .child(
                div()
                    .size(px(26.))
                    .rounded(px(7.))
                    .bg(c(if candidate.opened {
                        theme::BRAND_50
                    } else {
                        theme::SURFACE
                    }))
                    .border_1()
                    .border_color(c(if candidate.opened {
                        theme::BRAND_50
                    } else {
                        theme::LINE
                    }))
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .child(ui::icon(
                        IconName::GitBranch,
                        12.,
                        if candidate.opened {
                            theme::BRAND_600
                        } else {
                            theme::INK_3
                        },
                    )),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(ui::tb(
                                candidate.rel.clone(),
                                12.5,
                                theme::INK,
                                ui::ui_medium(),
                            )),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(ui::t(facts, 10.5, theme::INK_3)),
                    ),
            );

        row = if candidate.opened {
            row.child(ui::pill(
                crate::ui::i18n::tr("已打开", "Open"),
                theme::BRAND_50,
                theme::BRAND_600,
            ))
        } else {
            row.child(
                ui::btn_primary("subproject-open", crate::ui::i18n::tr("打开", "Open"))
                    .h(px(26.))
                    .px(px(10.))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_subproject(&path, window, cx);
                    })),
            )
        };
        list = list.child(row);
    }

    let dialog = v_flex()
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
                    crate::ui::i18n::tr("打开子项目", "Open a sub-project"),
                    16.,
                    theme::INK,
                    ui::ui_semibold(),
                ))
                .child(ui::t(
                    match remote_host {
                        Some(host) => crate::trf!(
                            "{parent_name} 是远程主机 {host} 上的多仓库工作区。下面的每个仓库都可以作为子项目单独开聊，它的对话记在 {parent_name} 下面。",
                            "{parent_name} is a multi-repository workspace on the remote host {host}. Each repository below can be opened as a sub-project of its own; its chats are kept under {parent_name}.",
                            parent_name = parent_name,
                            host = host
                        ),
                        None => crate::trf!(
                            "{parent_name} 是多仓库工作区。下面的每个仓库都可以作为子项目单独开聊，它的对话记在 {parent_name} 下面。",
                            "{parent_name} is a multi-repository workspace. Each repository below can be opened as a sub-project of its own; its chats are kept under {parent_name}.",
                            parent_name = parent_name
                        ),
                    },
                    12.,
                    theme::INK_3,
                )),
        )
        .child(list)
        .child(
            ui::h_flex()
                .w_full()
                .gap(px(5.))
                .items_center()
                .child(ui::icon(IconName::Info, 11., theme::INK_4))
                .child(
                    div().flex_1().min_w_0().child(ui::t(
                        crate::ui::i18n::tr(
                            "打开后可在子项目的 ⋮ 菜单里「关闭子项目」，对话会留在总项目下。",
                            "A sub-project can later be closed from its own ⋮ menu; its chats stay under the parent project.",
                        ),
                        10.5,
                        theme::INK_4,
                    )),
                ),
        )
        .child(
            ui::h_flex()
                .w_full()
                .gap(px(8.))
                .items_center()
                .child(
                    ui::h_flex()
                        .id("subproject-other-dir")
                        .gap(px(5.))
                        .items_center()
                        .cursor_pointer()
                        .child(ui::icon(IconName::FolderOpen, 12., theme::INK_3))
                        .child(ui::t(
                            crate::ui::i18n::tr("打开其他目录…", "Open another directory…"),
                            11.5,
                            theme::INK_3,
                        ))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.close_subproject_dialog(cx);
                            this.open_dir_modal(window, cx);
                        })),
                )
                .child(div().flex_1())
                .child(
                    ui::btn_outline(
                        "subproject-cancel",
                        crate::ui::i18n::tr("取消", "Cancel"),
                    )
                    .h(px(32.))
                    .px(px(14.))
                    .on_click(cx.listener(|this, _, _, cx| this.close_subproject_dialog(cx))),
                ),
        );

    div()
        .id("subproject-overlay")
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
            crate::ui::i18n::tr(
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
                        crate::ui::i18n::tr("取消", "Cancel"),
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
                        .child(crate::ui::i18n::tr("删除", "Delete"))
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

fn more_menu(app: &mut App, _window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let _ = app;
    v_flex()
        .id("more-menu")
        .absolute()
        .right(px(12.))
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
            crate::ui::i18n::tr("打开工作目录", "Open working directory"),
            cx,
            Box::new(|this, window, cx| {
                this.open_dir_modal(window, cx);
            }),
        ))
        // 「产物」：与对话页头「更多」里的同一项，进项目详情页的产物清单。
        .child(menu_item(
            "dev-more-artifacts",
            IconName::Package,
            crate::ui::i18n::tr("产物", "Artifacts"),
            cx,
            Box::new(|this, window, cx| {
                let path = this.active_project.clone();
                if !path.is_empty() {
                    this.open_project_artifacts(&path, window, cx);
                }
            }),
        ))
        .child(menu_item(
            "dev-more-settings",
            IconName::Settings,
            crate::ui::i18n::tr("开发者设置", "Developer settings"),
            cx,
            Box::new(|this, _window, cx| {
                this.dev_tab = DevTab::Settings;
                cx.notify();
            }),
        ))
        .child(menu_item(
            "dev-more-normal",
            IconName::LayoutDashboard,
            crate::ui::i18n::tr("返回 AI 页", "Back to AI page"),
            cx,
            Box::new(|this, window, cx| {
                this.go_ai_page(window, cx);
            }),
        ))
        .child(menu_item(
            "dev-more-logs",
            IconName::FolderOpen,
            crate::ui::i18n::tr("打开日志文件夹", "Open logs folder"),
            cx,
            Box::new(|this, _window, cx| {
                this.open_logs_folder(cx);
            }),
        ))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{chat_list_max_width, CHAT_LIST_MAX_W, CHAT_LIST_MIN_W};

    #[test]
    fn chat_list_max_leaves_the_chat_column_its_minimum() {
        // 面板最窄时（对话栏正好在下限 260）列表保得住自己的默认宽度 216，但撑不宽。
        assert_eq!(chat_list_max_width(216. + 260.), 216.);
        // 面板够宽时上限就是列表栏自己的上限。
        assert_eq!(chat_list_max_width(1000.), CHAT_LIST_MAX_W);
        // 中间地带：列表栏拖到顶，对话栏刚好剩下最小宽度。
        let total = 560.;
        assert_eq!(chat_list_max_width(total) + 260., total);
        // 面板比两栏下限还窄时，上限不塌到列表栏自己的下限以下。
        assert_eq!(chat_list_max_width(300.), CHAT_LIST_MIN_W);
    }
}
