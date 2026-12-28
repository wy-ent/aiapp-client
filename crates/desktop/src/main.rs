// 正式版在 Windows 上按 GUI 子系统链接，双击 exe 不再弹一个空的黑色控制台窗口；
// dev 构建（cargo run / 本地调试）照旧带控制台，方便看 println! / eprintln! 输出。
// 其它平台忽略这个属性。
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

//! aiapp desktop client: a native GPUI shell (gpui-kit) with a normal mode and a
//! developer mode that share the same local data. The WebView is created on
//! demand inside the browser panel docked on the right of the dev shell.
//!
//! 目录结构（每个文件夹是一个功能模块，与 `views/` 一致）：
//! * `core/`：本地配置 —— 偏好设置与凭据
//! * `model/`：OpenAI 兼容的模型 API
//! * `agent/`：编码 agent 对话循环与文件 / 命令工具
//! * `chat/`：会话存储与流式渲染状态
//! * `workspace/`：本地 / 远程工作区文件系统、Git 集成与并发写保护
//! * `remote/`：远程 Linux（SSH）
//! * `preview/`：本地预览服务与停靠在右侧的浏览器面板（多标签 WebView）
//! * `run/`：快捷运行 —— 自动检测可运行目标（Rust / Node / Java / 小程序预览）与进程会话
//! * `lsp/`：语言服务（LSP）—— 子进程传输、状态、补全 / 跳转 / 悬停与一键安装
//! * `ui/`：主题、共享绘制原语、markdown 渲染与 i18n
//! * `views/`：各个界面的渲染函数
//! * `app/`：根应用状态与动作（普通模式与开发者工作台共用），按职责再分子模块
//! * `snapshot.rs`：`--features snapshot` 下的无头截图场景

mod agent;
mod app;
mod chat;
mod core;
mod lsp;
mod model;
mod preview;
mod remote;
mod run;
mod skill;
#[cfg(feature = "snapshot")]
mod snapshot;
mod ui;
mod views;
mod workspace;

use gpui_kit::*;

use std::cell::Cell;
use std::rc::Rc;

use crate::core::prefs::LaunchOptions;

const APP_ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");

/// The binary is launched without a `.app` bundle, so macOS shows a generic
/// terminal icon in the Dock unless we set the application icon explicitly.
#[cfg(target_os = "macos")]
fn set_dock_icon() {
    use objc2::AllocAnyThread as _;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    let data = NSData::with_bytes(APP_ICON_PNG);
    if let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) {
        unsafe {
            app.setApplicationIconImage(Some(&image));
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn set_dock_icon() {}

fn main() {
    #[cfg(feature = "snapshot")]
    if std::env::args().any(|a| a == "--snapshot") {
        snapshot::run();
        return;
    }

    let launch = LaunchOptions::parse(std::env::args());
    let prefs = core::prefs::load_prefs();
    ui::i18n::set_language(prefs.language);
    ui::theme::set_theme(prefs.theme);
    ui::set_chat_font_size(prefs.chat_font_size_clamped());
    if launch.show_mode_select {
        eprintln!("{}", crate::ui::i18n::tr("aiapp: 模式选择页（--choose-mode / --developer-edition）", "aiapp: mode chooser (--choose-mode / --developer-edition)"));
    }
    let application = gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .with_quit_mode(QuitMode::Explicit);
    // macOS：把文件拖到 Dock 图标、用「打开方式」启动时，系统发的是
    // `application:openURLs:` 事件，这里把 URL 解成路径排进打开队列（主窗渲染里消费）。
    application.on_open_urls(|urls| app::queue_open_urls(urls));
    application.run(move |cx| {
        gpui_kit::init(cx);
        // dev 构建里把 inspector 的面板换成本项目自己的「界面元素」面板（⌘⌥I 是
        // `gpui_component::init` 绑好的）；release 里这个函数是空壳。
        app::install_inspector(cx);
        // 输入框候选弹层的键位（`@` 文件 / `/` 技能）：只在候选打开时接管按键。
        app::init_picker_key_bindings(cx);
        // 「需求与待办」弹窗的行内编辑：Esc 取消编辑。
        app::init_item_tray_key_bindings(cx);
        // 文件菜单的快捷键：macOS 是 ⌘O / ⇧⌘O / ⌘S / ⌘W / ⌘,，Windows・Linux 是
        // Ctrl 版本（`secondary`）。菜单里显示的键位也是从这份键位表来的。
        app::init_menu_key_bindings(cx);
        // 命令行 / 拖到图标上（Windows 的 exe・快捷方式，macOS 的图标）启动：位置参数
        // 就是要打开的文件，先排进队列，主窗渲染起来后消费。
        for path in &launch.open_paths {
            app::queue_open_path(path.clone());
        }
        crate::ui::theme::apply_component_theme(cx);
        // Must run after gpui-fast-macos creates its GPUIApplication
        // subclass: calling NSApplication::sharedApplication earlier
        // instantiates a plain NSApplication without the `platform`
        // ivar and makes the platform panic on launch.
        set_dock_icon();
        // 主窗是应用的壳：关掉它就退出（后台没有别的窗口值得留着）。独立预览窗
        // 只是主窗的附属窗口，关掉它不该让整个应用退出，所以按窗口 id 区分：
        // 只有主窗关闭才 `quit`。
        let main_window = Rc::new(Cell::new(None));
        let main_window_closed = main_window.clone();
        cx.on_window_closed(move |cx, closed| {
            if main_window_closed.get() == Some(closed) {
                cx.quit();
            }
        })
        .detach();
        let launch = launch.clone();
        let prefs = prefs.clone();
        // 窗口按上次退出时记住的位置与尺寸打开（`prefs.window_x/y/window_w/h`）：记着的
        // 那块屏还在就开回它上面，拔掉了（或换了机器）就落回主屏；上次退出时是最大化 /
        // 全屏的按最大化打开（`prefs.window_maximized`）。
        let display = prefs.window_display.as_deref().and_then(|saved| {
            cx.displays()
                .into_iter()
                .find(|d| d.uuid().is_ok_and(|uuid| uuid.to_string() == saved))
        });
        let display = display.or_else(|| cx.primary_display());
        let window_options = app::main_window_options(&prefs, display.as_deref());
        gpui_kit::open_window(window_options, cx, move |window, cx| {
            main_window.set(Some(window.window_handle().window_id()));
            cx.new(|cx| app::App::new(launch.clone(), prefs.clone(), window, cx))
        })
        .detach_and_log_err(cx);
        });
}
