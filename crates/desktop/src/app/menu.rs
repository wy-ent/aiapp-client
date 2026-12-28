//! 菜单栏：菜单模型（`文件 / 编辑 / 视图 / 窗口 / 帮助`）与菜单动作。
//!
//! macOS 有系统菜单栏，直接推给平台（[`build_menus`] + `cx.set_menus`）；Windows /
//! Linux 没有系统菜单栏，由 `views::menu_bar` 在窗口顶部画一条菜单行、点开系统原生弹出
//! 菜单（`NativeMenu`，Linux 走 GPUI 兜底绘制）。两边用的是**同一份菜单模型**：每个入口
//! 都是 [`MenuKind::build`] 建出来的 `Menu`，Windows 那边直接 `NativeMenu::from(menu)`。
//!
//! 菜单里点下去的都是 action，由根视图（`app::shell::render`）上的 `on_action` 处理。

use gpui_kit::prelude::*;
use gpui_kit::*;

use super::state::{App, NormalNav, NormalSettingsTab};
use crate::core::prefs::{ThemeMode, UiMode};
use crate::ui::i18n::tr;

gpui_kit::actions!(
    aiapp_menu,
    [
        /// 文件 → 打开文件…
        OpenFileAction,
        /// 文件 → 打开文件夹…
        OpenFolderAction,
        /// 文件 → 保存
        SaveTabAction,
        /// 文件 → 关闭标签页
        CloseTabAction,
        /// 文件 → 最近打开 → 清除最近打开
        ClearRecentAction,
        /// aiapp → 设置…
        OpenSettingsAction,
        /// aiapp / 帮助 → 关于 aiapp
        AboutAiappAction,
        /// aiapp → 退出 aiapp
        QuitAiappAction,
        /// 窗口 → 最小化
        MinimizeWindowAction,
        /// 窗口 → 缩放
        ZoomWindowAction
    ]
);

/// 「最近打开」里的一条：单元 action 带不了路径，所以自己写一个带 `path` 的。
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct OpenRecentAction {
    pub path: String,
}

/// 「视图 → 外观」里的一项。
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct SetAppearanceAction {
    pub mode: ThemeMode,
}

/// 带字段的两个 action 共用同一份 `Action` 实现（derive 宏生成的代码要求直接依赖
/// `gpui`，这里用不上）。
macro_rules! payload_action {
    ($type:ty, $name:literal) => {
        impl gpui_kit::Action for $type {
            fn boxed_clone(&self) -> Box<dyn gpui_kit::Action> {
                Box::new(self.clone())
            }
            fn partial_eq(&self, other: &dyn gpui_kit::Action) -> bool {
                other
                    .as_any()
                    .downcast_ref::<$type>()
                    .is_some_and(|other| other == self)
            }
            fn name(&self) -> &'static str {
                $name
            }
            fn name_for_type() -> &'static str {
                $name
            }
            fn build(_: serde_json::Value) -> anyhow::Result<Box<dyn gpui_kit::Action>> {
                Err(anyhow::anyhow!("{} cannot be built from JSON", $name))
            }
        }
    };
}

payload_action!(OpenRecentAction, "aiapp_menu::OpenRecent");
payload_action!(SetAppearanceAction, "aiapp_menu::SetAppearance");

/// 菜单栏要用的一份只读快照：菜单只在要重推时建一次，不在渲染里每帧重建。
///
/// 带着最近打开与外观（菜单里要打勾 / 要列条目），语言走全局（`ui::i18n::tr`）。
#[derive(Clone, Debug, Default)]
pub(crate) struct MenuSnapshot {
    pub recent: Vec<String>,
    pub appearance: ThemeMode,
}

impl MenuSnapshot {
    pub(crate) fn of(app: &App) -> Self {
        Self {
            recent: app.prefs.recent_files.clone(),
            appearance: app.prefs.theme,
        }
    }
}

/// 菜单栏里的可展开列（Windows / Linux 的窗口内菜单行按这几项画按钮）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum MenuKind {
    File,
    View,
    Help,
}

impl MenuKind {
    /// Windows / Linux 窗口内菜单行上的按钮文字。
    pub(crate) fn label(self) -> &'static str {
        match self {
            MenuKind::File => tr("文件", "File"),
            MenuKind::View => tr("视图", "View"),
            MenuKind::Help => tr("帮助", "Help"),
        }
    }

    /// 这一列的内容。macOS 进系统菜单栏，Windows / Linux 转成 `NativeMenu` 弹出。
    pub(crate) fn build(self, snapshot: &MenuSnapshot) -> Menu {
        match self {
            MenuKind::File => file_menu(snapshot),
            MenuKind::View => view_menu(snapshot),
            MenuKind::Help => help_menu(),
        }
    }
}

fn file_menu(snapshot: &MenuSnapshot) -> Menu {
    Menu::new(MenuKind::File.label()).items([
        MenuItem::action(tr("打开文件…", "Open File…"), OpenFileAction),
        MenuItem::action(tr("打开文件夹…", "Open Folder…"), OpenFolderAction),
        MenuItem::separator(),
        MenuItem::submenu(recent_menu(snapshot)),
        MenuItem::separator(),
        MenuItem::action(tr("保存", "Save"), SaveTabAction),
        MenuItem::action(tr("关闭标签页", "Close Tab"), CloseTabAction),
    ])
}

/// 「最近打开」子菜单：新的在前；一条都没有时给一行灰掉的提示，仍然能点「清除」。
fn recent_menu(snapshot: &MenuSnapshot) -> Menu {
    let mut items: Vec<MenuItem> = Vec::new();
    if snapshot.recent.is_empty() {
        items.push(
            MenuItem::action(tr("还没有打开过文件", "Nothing opened yet"), NoAction).disabled(true),
        );
    } else {
        for path in &snapshot.recent {
            items.push(MenuItem::action(
                super::state::file_name_of(path),
                OpenRecentAction { path: path.clone() },
            ));
        }
        items.push(MenuItem::separator());
        items.push(MenuItem::action(
            tr("清除最近打开", "Clear recent"),
            ClearRecentAction,
        ));
    }
    Menu::new(tr("最近打开", "Open Recent")).items(items)
}

fn view_menu(snapshot: &MenuSnapshot) -> Menu {
    let appearance: Vec<MenuItem> = ThemeMode::ALL
        .iter()
        .map(|mode| {
            MenuItem::action(mode.label(), SetAppearanceAction { mode: *mode })
                .checked(snapshot.appearance == *mode)
        })
        .collect();
    Menu::new(MenuKind::View.label()).items([MenuItem::submenu(
        Menu::new(tr("外观", "Appearance")).items(appearance),
    )])
}

fn help_menu() -> Menu {
    Menu::new(MenuKind::Help.label()).items([MenuItem::action(
        tr("关于 aiapp", "About aiapp"),
        AboutAiappAction,
    )])
}

/// macOS 的应用菜单（菜单栏最左边那列，跟着应用名）：关于 / 设置 / 退出。
fn app_menu() -> Menu {
    Menu::new("aiapp").items([
        MenuItem::action(tr("关于 aiapp", "About aiapp"), AboutAiappAction),
        MenuItem::separator(),
        MenuItem::action(tr("设置…", "Settings…"), OpenSettingsAction),
        MenuItem::separator(),
        MenuItem::action(tr("退出 aiapp", "Quit aiapp"), QuitAiappAction),
    ])
}

/// 编辑菜单：剪切 / 复制 / 粘贴 / 全选都交给系统编辑动作（`OsAction`），输入框里照常
/// 生效；撤销 / 重做用编辑器自己的 action。
fn edit_menu() -> Menu {
    // 都走系统编辑动作（`OsAction`）：输入框里的剪切 / 复制 / 粘贴 / 全选 / 撤销 / 重做
    // 是 gpui-base 的输入框 action，`OsAction` 让 macOS 用标准选择器把它们送过去。
    use gpui_kit::base::input::{Copy, Cut, Paste, Redo, SelectAll, Undo};
    Menu::new(tr("编辑", "Edit")).items([
        MenuItem::os_action(tr("撤销", "Undo"), Undo, OsAction::Undo),
        MenuItem::os_action(tr("重做", "Redo"), Redo, OsAction::Redo),
        MenuItem::separator(),
        MenuItem::os_action(tr("剪切", "Cut"), Cut, OsAction::Cut),
        MenuItem::os_action(tr("复制", "Copy"), Copy, OsAction::Copy),
        MenuItem::os_action(tr("粘贴", "Paste"), Paste, OsAction::Paste),
        MenuItem::os_action(tr("全选", "Select All"), SelectAll, OsAction::SelectAll),
    ])
}

fn window_menu() -> Menu {
    Menu::new(tr("窗口", "Window")).items([
        MenuItem::action(tr("最小化", "Minimize"), MinimizeWindowAction),
        MenuItem::action(tr("缩放", "Zoom"), ZoomWindowAction),
    ])
}

/// macOS 的系统菜单栏：应用菜单 + 文件 / 编辑 / 视图 / 窗口 / 帮助。
///
/// 顺序是 macOS 的惯例：应用菜单必须是最左边那列（`gpui` 会把第一个菜单当应用菜单）。
pub(crate) fn build_menus(snapshot: &MenuSnapshot) -> Vec<Menu> {
    vec![
        app_menu(),
        MenuKind::File.build(snapshot),
        edit_menu(),
        MenuKind::View.build(snapshot),
        window_menu(),
        MenuKind::Help.build(snapshot),
    ]
}

/// 菜单动作的快捷键：macOS 是 ⌘，Windows / Linux 是 Ctrl。
///
/// 修饰键按平台写死而不是用 `secondary-`：`KeyBinding::new` 走的是不认平台的
/// `Keystroke::parse`，`secondary-` 在那里解析失败会直接 panic。菜单里显示的键位
/// 就是从这里来的（`create_menu_item` 按 action 查键位表）。
pub(crate) fn init_menu_key_bindings(cx: &mut gpui_kit::App) {
    #[cfg(target_os = "macos")]
    cx.bind_keys([
        KeyBinding::new("cmd-o", OpenFileAction, None),
        KeyBinding::new("cmd-shift-o", OpenFolderAction, None),
        KeyBinding::new("cmd-s", SaveTabAction, None),
        KeyBinding::new("cmd-w", CloseTabAction, None),
        KeyBinding::new("cmd-,", OpenSettingsAction, None),
    ]);
    #[cfg(not(target_os = "macos"))]
    cx.bind_keys([
        KeyBinding::new("ctrl-o", OpenFileAction, None),
        KeyBinding::new("ctrl-shift-o", OpenFolderAction, None),
        KeyBinding::new("ctrl-s", SaveTabAction, None),
        KeyBinding::new("ctrl-w", CloseTabAction, None),
        KeyBinding::new("ctrl-,", OpenSettingsAction, None),
    ]);
}

impl App {
    /// 菜单栏要重推一次时（最近打开 / 外观 / 语言变了）在渲染里排一次。
    ///
    /// `set_menus` 要 `&mut gpui::App`，渲染里只有 `&mut Context<App>`：先拍一份快照，
    /// 再把推菜单排到下一轮（那时这次更新已经结束）。
    pub(crate) fn sync_menu_bar(&mut self, cx: &mut Context<Self>) {
        if !self.menus_dirty {
            return;
        }
        self.menus_dirty = false;
        let snapshot = MenuSnapshot::of(self);
        cx.spawn(async move |_this, cx| {
            cx.update(|cx| cx.set_menus(build_menus(&snapshot)));
        })
        .detach();
    }

    /// 「设置…」入口：跳到 AI 页的设置页。
    pub(crate) fn open_settings_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_mode(UiMode::Normal, window, cx);
        self.normal_nav = NormalNav::Settings;
        cx.notify();
    }

    /// 「关于 aiapp」入口：AI 页设置里的「关于」页签。
    pub(crate) fn open_about_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_mode(UiMode::Normal, window, cx);
        self.normal_nav = NormalNav::Settings;
        self.normal_settings_tab = NormalSettingsTab::About;
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    // 显式取名字而不是 `use super::*`：`gpui_kit::*` 里的 `test` 模块会盖住 `#[test]`。
    use super::{build_menus, MenuKind, MenuSnapshot};
    use crate::core::prefs::ThemeMode;
    use gpui_kit::MenuItem;

    #[test]
    fn recent_submenu_lists_files_newest_first_and_checks_appearance() {
        let snapshot = MenuSnapshot {
            recent: vec!["/tmp/报价单-2026.md".into(), "/tmp/发布流程.md".into()],
            appearance: ThemeMode::Dark,
        };
        let file = MenuKind::File.build(&snapshot);
        assert_eq!(file.name.as_ref(), "文件");
        // 打开文件 / 打开文件夹 / 分隔 / 最近打开 / 分隔 / 保存 / 关闭标签页
        assert_eq!(file.items.len(), 7);
        let MenuItem::Submenu(recent) = &file.items[3] else {
            panic!("expected a submenu for 最近打开");
        };
        assert_eq!(recent.items.len(), 4); // 2 条文件 + 分隔 + 清除
        match &recent.items[0] {
            MenuItem::Action { name, .. } => assert_eq!(name.as_ref(), "报价单-2026.md"),
            _ => panic!("expected an action"),
        }

        // 外观子菜单里当前外观打勾，其余不打。
        let view = MenuKind::View.build(&snapshot);
        let MenuItem::Submenu(appearance) = &view.items[0] else {
            panic!("expected the appearance submenu");
        };
        assert_eq!(appearance.items.len(), ThemeMode::ALL.len());
        let checked: Vec<&str> = appearance
            .items
            .iter()
            .filter(|item| item.is_checked())
            .filter_map(|item| match item {
                MenuItem::Action { name, .. } => Some(name.as_ref()),
                _ => None,
            })
            .collect();
        assert_eq!(checked, vec!["深色"]);
    }

    #[test]
    fn empty_recent_list_still_offers_a_disabled_hint() {
        let snapshot = MenuSnapshot::default();
        let file = MenuKind::File.build(&snapshot);
        let MenuItem::Submenu(recent) = &file.items[3] else {
            panic!("expected a submenu for 最近打开");
        };
        assert_eq!(recent.items.len(), 1);
        assert!(recent.items[0].is_disabled());
    }

    #[test]
    fn menu_shortcuts_parse_as_keystrokes() {
        // `KeyBinding::new` 解析失败会 panic，所以把要绑的键位串在这里过一遍。
        let bindings: &[&'static str] = if cfg!(target_os = "macos") {
            &["cmd-o", "cmd-shift-o", "cmd-s", "cmd-w", "cmd-,"]
        } else {
            &["ctrl-o", "ctrl-shift-o", "ctrl-s", "ctrl-w", "ctrl-,"]
        };
        for source in bindings {
            assert!(
                gpui_kit::Keystroke::parse(source).is_ok(),
                "{source} should parse as a keystroke"
            );
        }
    }

    #[test]
    fn system_menu_bar_has_the_standard_six_columns() {
        let menus = build_menus(&MenuSnapshot::default());
        let names: Vec<&str> = menus.iter().map(|menu| menu.name.as_ref()).collect();
        // 应用菜单必须排在第一位（macOS 把第一个菜单当应用菜单）。
        assert_eq!(names, vec!["aiapp", "文件", "编辑", "视图", "窗口", "帮助"]);
    }
}
