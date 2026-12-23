//! aiapp desktop client: a native GPUI shell (gpui-kit) with a normal mode and a
//! developer mode that share the same local data. WebView is only created on
//! demand inside a dedicated preview window.

mod agent;
mod app;
mod chat;
mod chat_live;
mod command_tools;
mod credentials;
mod file_tools;
mod git;
mod i18n;
mod md;
mod model_api;
mod prefs;
mod preview;
mod ssh;
mod target;
mod theme;
mod ui;
mod views;
mod workspace;

use gpui_kit::*;

use crate::prefs::LaunchOptions;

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
    let prefs = prefs::load_prefs();
    i18n::set_language(prefs.language);
    theme::set_dark(prefs.theme == prefs::ThemeMode::Dark);
    if launch.show_mode_select {
        eprintln!("{}", crate::i18n::tr("aiapp: 模式选择页（--choose-mode / --developer-edition）", "aiapp: mode chooser (--choose-mode / --developer-edition)"));
    }
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .with_quit_mode(QuitMode::Explicit)
        .run(move |cx| {
            gpui_kit::init(cx);
            crate::theme::apply_component_theme(cx);
            // Must run after gpui-fast-macos creates its GPUIApplication
            // subclass: calling NSApplication::sharedApplication earlier
            // instantiates a plain NSApplication without the `platform`
            // ivar and makes the platform panic on launch.
            set_dock_icon();
            // Once the main shell window is gone (even if preview windows are
            // still open), quit the process instead of leaving it running in the
            // background. Closing a preview window only releases its WebView.
            cx.on_window_closed(|cx, _closed| {
                let has_shell = cx
                    .windows()
                    .iter()
                    .any(|handle| handle.downcast::<preview::PreviewWindow>().is_none());
                if !has_shell {
                    cx.quit();
                }
            })
            .detach();
            let launch = launch.clone();
            let prefs = prefs.clone();
            gpui_kit::open_window(app::main_window_options(), cx, move |window, cx| {
                cx.new(|cx| app::App::new(launch.clone(), prefs.clone(), window, cx))
            })
            .detach_and_log_err(cx);
        });
}

#[cfg(feature = "snapshot")]
mod snapshot {
    use super::*;
    use std::cell::RefCell;
    use std::future::Future as _;
    use std::pin::pin;
    use std::rc::Rc;
    use std::sync::Arc;

    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AppContext as _, HeadlessAppContext, Task};

    use crate::app::{
        Activity, AiMessage, App, ChatTray, DevTab, LiveOutput, NormalNav, NormalSettingsTab,
        ToolTrace,
    };
    use crate::chat::{AgentRound, ToolKind};
    use crate::prefs::{LaunchOptions, Prefs, UiMode};

    fn ready<T: 'static>(task: Task<T>) -> T {
        let mut task = pin!(task);
        match task
            .as_mut()
            .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
        {
            std::task::Poll::Ready(output) => output,
            std::task::Poll::Pending => panic!("task not ready after run_until_parked"),
        }
    }

    pub fn run() {
        // A headless snapshot run must never touch the user's real config
        // directory. It starts from `Prefs::default()`, and `App::new` saves
        // prefs and the chat store on construction, so without this isolation
        // every snapshot run would wipe the saved hosts, model list and
        // conversations in `~/.config/aiapp`.
        if std::env::var_os("AIAPP_CONFIG_DIR").is_none() {
            std::env::set_var(
                "AIAPP_CONFIG_DIR",
                std::env::temp_dir().join("aiapp-snapshot-config"),
            );
        }
        crate::prefs::set_ephemeral(true);
        let scenario = std::env::var("AIAPP_SNAPSHOT_SCENARIO").unwrap_or_else(|_| "normal".into());
        let out_dir = std::env::var("AIAPP_SNAPSHOT_DIR").unwrap_or_else(|_| "/tmp/aiapp-snapshots".into());
        let _ = std::fs::create_dir_all(&out_dir);

        let mut cx = HeadlessAppContext::with_platform(
            gpui_kit::platform::current_platform(true).text_system(),
            Arc::new(gpui_kit::assets::AllAssets),
            gpui_kit::platform::current_headless_renderer,
        );
        cx.update(gpui_kit::init);

        let mode = if scenario.starts_with("normal")
            || matches!(scenario.as_str(), "modal" | "mode-select" | "mode-menu" | "switch-dev")
        {
            UiMode::Normal
        } else {
            UiMode::Developer
        };
        let mut prefs = Prefs::default();
        prefs.mode = mode;
        let launch = LaunchOptions {
            show_mode_select: scenario == "mode-select",
            forced_mode: Some(mode),
            workspace: None,
            load_credentials: false,
        };

        let slot: Rc<RefCell<Option<Entity<App>>>> = Rc::new(RefCell::new(None));
        let opening = cx.update(|cx| {
            let slot = slot.clone();
            gpui_kit::open_window(
                gpui_kit::WindowOptions {
                    window_bounds: Some(gpui_kit::WindowBounds::Windowed(gpui_kit::Bounds {
                        origin: Default::default(),
                        size: gpui_kit::size(gpui_kit::px(1360.), gpui_kit::px(880.)),
                    })),
                    focus: false,
                    show: false,
                    ..Default::default()
                },
                cx,
                move |window, cx| {
                    let app = cx.new(|cx| App::new(launch.clone(), prefs.clone(), window, cx));
                    *slot.borrow_mut() = Some(app.clone());
                    app
                },
            )
        });
        cx.run_until_parked();
        let (handle, _) = ready(opening).expect("open window");
        let app_entity = slot.borrow().clone().expect("app entity");

        cx.update_window(handle, |_root, window, app| {
            app_entity.update(app, |state, cx| {
                match scenario.as_str() {
                    "modal" => state.request_developer_mode(window, cx),
                    "mode-menu" | "mode-menu-dev" => {
                        state.mode_menu_open = true;
                        cx.notify();
                    }
                    "switch-dev" => state.set_mode(UiMode::Developer, window, cx),
                    "switch-normal" => state.set_mode(UiMode::Normal, window, cx),
                    "normal-settings" => {
                        state.normal_nav = NormalNav::Settings;
                        state.normal_settings_tab = NormalSettingsTab::About;
                        cx.notify();
                    }
                    "git" => {
                        state.dev_tab = DevTab::Git;
                        state.activity = Activity::Git;
                        state.refresh_git(window, cx);
                    }
                    "remote" => {
                        state.dev_tab = DevTab::Remote;
                        state.activity = Activity::Remote;
                        cx.notify();
                    }
                    "settings" => {
                        state.dev_tab = DevTab::Settings;
                        cx.notify();
                    }
                    "settings-git" => {
                        state.dev_tab = DevTab::Settings;
                        state.settings_selected = 3;
                        cx.notify();
                    }
                    "settings-remote" => {
                        state.dev_tab = DevTab::Settings;
                        state.settings_selected = 4;
                        cx.notify();
                    }
                    "settings-editor" => {
                        state.dev_tab = DevTab::Settings;
                        state.settings_selected = 5;
                        cx.notify();
                    }
                    "chat" => {
                        state.dev_tab = DevTab::Workbench;
                        state.activity = Activity::Chat;
                        cx.notify();
                    }
                    "chat-confirm" => {
                        state.dev_tab = DevTab::Workbench;
                        state.activity = Activity::Chat;
                        state.send_ai_message(crate::i18n::tr("给客户列表加一个导出按钮，并按成交金额排序", "Add an export button to the customer list and sort by deal amount"), window, cx);
                        cx.notify();
                    }
                    "chat-mode-tray" => {
                        state.dev_tab = DevTab::Workbench;
                        state.activity = Activity::Chat;
                        state.chat_tray = Some(ChatTray::Mode);
                        cx.notify();
                    }
                    "chat-permission" => {
                        // A pending command approval: it is pinned above the
                        // composer (never scrolled away with the transcript)
                        // and the high-risk keyword inside it is painted red.
                        state.dev_tab = DevTab::Workbench;
                        state.activity = Activity::Chat;
                        state.ensure_active_conversation(window, cx);
                        if let Some(conv_id) = state.chat.active_conversation.clone() {
                            if let Some(conv) = state.chat.conversation_mut(&conv_id) {
                                for index in 0..6 {
                                    conv.messages.push(AiMessage::user(format!(
                                        "第 {index} 轮：检查项目结构"
                                    )));
                                    conv.messages.push(AiMessage::ai(format!(
                                        "已检查第 {index} 轮，工作区结构正常。"
                                    )));
                                }
                                conv.messages.push(AiMessage::user(
                                    "看一下凭据文件里有哪些条目",
                                ));
                                let command = "cat ~/.config/aiapp/development_credentials.json | python3 -c \"import json,sys; d=json.load(sys.stdin); print(d)\"";
                                let question = crate::trf!(
                                    "AI 请求执行以下命令：{items_text}。是否允许？",
                                    "The AI wants to run: {items_text}. Allow?",
                                    items_text = crate::trf!(
                                        "命令 `{command}`",
                                        "command `{command}`",
                                        command = command
                                    )
                                );
                                let highlights = crate::app::confirmation_highlights(
                                    &question,
                                    &[command.to_string()],
                                );
                                let mut reply = AiMessage::ai("");
                                reply.set_pending_confirmation(
                                    crate::chat::RequirementConfirmation::permission(
                                        question,
                                        vec![
                                            crate::i18n::tr("允许执行", "Run").to_string(),
                                            crate::i18n::tr("拒绝执行", "Deny").to_string(),
                                        ],
                                    )
                                    .with_highlights(highlights),
                                );
                                conv.messages.push(reply);
                            }
                        }
                        cx.notify();
                    }
                    "chat-stream" => {
                        // Offline rendering of a streaming turn: collapsible
                        // thinking / tool panels, streamed answer text and the
                        // user-message jump rail, without any network call.
                        state.dev_tab = DevTab::Workbench;
                        state.activity = Activity::Chat;
                        state.ensure_active_conversation(window, cx);
                        if let Some(conv_id) = state.chat.active_conversation.clone() {
                            if let Some(conv) = state.chat.conversation_mut(&conv_id) {
                                conv.messages.push(AiMessage::user(
                                    "把客户列表加一个导出按钮，并按成交金额排序",
                                ));
                                let mut reply = AiMessage::ai("已读取 src/app.js，准备添加导出按钮。");
                                reply.push_round(AgentRound {
                                    reasoning:
                                        "先确认客户列表的渲染位置，再插入导出按钮与排序逻辑。"
                                            .to_string(),
                                    tools: vec![
                                        ToolTrace::new("read_file", "src/app.js")
                                            .with_kind(ToolKind::Read)
                                            .with_target("src/app.js")
                                            .with_lines(55, 124)
                                            .with_preview(
                                                "export function renderCustomers(rows) { … }",
                                            ),
                                        ToolTrace::new("edit_file", "src/app.js")
                                            .with_kind(ToolKind::Edit)
                                            .with_target("src/app.js")
                                            .with_diff(14, 1)
                                            .with_preview(
                                                " export function renderCustomers(rows) {\n-  return rows.map((row) => row);\n+  return rows\n+    .filter((row) => row.amount > 0)\n+    .sort((a, b) => b.amount - a.amount);\n }\n… 省略 12 行未变内容",
                                            ),
                                        ToolTrace::new("edit_file", "src/agent.rs")
                                            .with_kind(ToolKind::Edit)
                                            .with_target("src/agent.rs")
                                            .with_diff(78, 0)
                                            .with_preview(
                                                " pub fn run_turn() {\n+  // 新的工具循环\n+  for round in 0..max_rounds {\n+    run_round(round)?;\n+  }\n }\n… 还有 74 行未显示",
                                            ),
                                    ],
                                    ..Default::default()
                                });
                                conv.messages.push(reply);
                                conv.messages.push(AiMessage::user(
                                    "导出时按成交金额倒序，只导出当前筛选结果",
                                ));
                            }
                            state.chat_responding.insert(conv_id.clone());
                            state
                                .chat_status
                                .insert(conv_id.clone(), "正在调用模型（第 2 轮）…".to_string());
                            state.chat_live.insert(
                                conv_id.clone(),
                                LiveOutput {
                                    rounds: vec![AgentRound {
                                        reasoning:
                                            "先确认排序字段与筛选结果的数据来源。".to_string(),
                                        tools: vec![ToolTrace::new(
                                            "read_file",
                                            "src/app.js",
                                        )
                                        .with_kind(ToolKind::Read)
                                        .with_target("src/app.js")
                                        .with_lines(55, 124)
                                        .with_preview(
                                            "export function renderCustomers(rows) { … }",
                                        )],
                                        ..Default::default()
                                    }],
                                    current_reasoning:
                                        "需要同时处理排序与筛选，先读 src/filters.js…"
                                            .to_string(),
                                    current_traces: vec![ToolTrace::new(
                                        "read_file",
                                        "src/filters.js",
                                    )
                                    .with_kind(ToolKind::Read)
                                    .with_target("src/filters.js")
                                    .with_lines(1, 40)
                                    .with_preview("export const activeFilters = {};")],
                                    current_content: "正在把导出逻辑挂到工具栏按钮上…"
                                        .to_string(),
                                },
                            );
                        }
                        cx.notify();
                    }
                    "chat-plan" => {
                        // Plan mode: the execution plan list sits above the
                        // composer with its per-step progress.
                        state.dev_tab = DevTab::Workbench;
                        state.activity = Activity::Chat;
                        state.ensure_active_conversation(window, cx);
                        if let Some(conv_id) = state.chat.active_conversation.clone() {
                            if let Some(conv) = state.chat.conversation_mut(&conv_id) {
                                conv.mode = crate::chat::ChatMode::Plan;
                                conv.messages.push(AiMessage::user(
                                    "把客户列表加一个导出按钮，并按成交金额排序",
                                ));
                                conv.messages.push(AiMessage::ai(
                                    "计划如下：先确认客户列表的渲染位置，再添加导出按钮与排序逻辑，最后跑一遍测试。",
                                ));
                                conv.plan = vec![
                                    crate::chat::PlanStep::new(
                                        "查看项目结构与客户列表渲染逻辑",
                                        crate::chat::PlanStepStatus::Done,
                                    ),
                                    crate::chat::PlanStep::new(
                                        "在工具栏添加导出按钮",
                                        crate::chat::PlanStepStatus::InProgress,
                                    ),
                                    crate::chat::PlanStep::new(
                                        "按成交金额倒序排序导出内容",
                                        crate::chat::PlanStepStatus::Pending,
                                    ),
                                    crate::chat::PlanStep::new(
                                        "运行测试验证改动",
                                        crate::chat::PlanStepStatus::Pending,
                                    ),
                                ];
                            }
                            state.chat_responding.insert(conv_id.clone());
                            state.chat_status.insert(
                                conv_id.clone(),
                                "正在执行 edit_file：src/app.js…".to_string(),
                            );
                        }
                        cx.notify();
                    }
                    "chat-jump-hover" => {
                        // TEMP: reproduce the quick-jump hover label.
                        state.dev_tab = DevTab::Workbench;
                        state.activity = Activity::Chat;
                        state.ensure_active_conversation(window, cx);
                        if let Some(conv_id) = state.chat.active_conversation.clone() {
                            if let Some(conv) = state.chat.conversation_mut(&conv_id) {
                                for index in 0..8 {
                                    conv.messages
                                        .push(AiMessage::user(format!("第 {index} 轮：检查项目结构")));
                                    conv.messages.push(AiMessage::ai(format!(
                                        "已检查第 {index} 轮，工作区结构正常。{}",
                                        "这是一段较长的回复，用来让消息列表产生滚动。".repeat(4)
                                    )));
                                }
                            }
                        }
                        cx.notify();
                    }
                    "open-dir" => {
                        state.dev_tab = DevTab::Workbench;
                        state.activity = Activity::Chat;
                        state.open_dir_modal(window, cx);
                    }
                    "project-menu" => {
                        // Sidebar project dropdown (project details / browse files / terminal /
                        // artifacts / delete).
                        state.dev_tab = DevTab::Workbench;
                        state.activity = Activity::Chat;
                        state.project_menu = Some(state.active_project.clone());
                        cx.notify();
                    }
                    "project-detail" => {
                        let path = state.active_project.clone();
                        state.open_project_detail(
                            &path,
                            crate::app::ProjectTab::Team,
                            window,
                            cx,
                        );
                    }
                    "project-memory" => {
                        let path = state.active_project.clone();
                        state.open_project_detail(
                            &path,
                            crate::app::ProjectTab::Memory,
                            window,
                            cx,
                        );
                    }
                    "project-artifacts" => {
                        let path = state.active_project.clone();
                        state.open_project_detail(
                            &path,
                            crate::app::ProjectTab::Artifacts,
                            window,
                            cx,
                        );
                    }
                    "project-delete" => {
                        state.dev_tab = DevTab::Workbench;
                        state.activity = Activity::Chat;
                        state.project_delete_confirm = Some(state.active_project.clone());
                        cx.notify();
                    }
                    _ => {}
                }
            });
            window.render_frame(app);
        })
        .unwrap();

        let image = cx.capture_screenshot(handle).expect("capture screenshot");
        let path = format!("{out_dir}/{scenario}.png");
        image.save(&path).expect("save png");
        eprintln!("saved {path} ({}x{})", image.width(), image.height());

        if scenario == "chat-jump-hover" {
            cx.update_window(handle, |_root, window, app| {
                window.render_frame(app);
                let mut hits: Vec<(i32, Option<usize>)> = Vec::new();
                for y in (100..420).step_by(3) {
                    window.simulate_mouse_move(
                        gpui_kit::point(gpui_kit::px(1259.), gpui_kit::px(y as f32)),
                        app,
                    );
                    window.render_frame(app);
                    hits.push((y, app_entity.read(app).chat_jump_hover));
                }
                let hovered_y = hits
                    .iter()
                    .find(|(_, state)| state.is_some())
                    .map(|(y, _)| *y)
                    .unwrap_or(139);
                eprintln!("hits: {:?}", hits);
                eprintln!("final hover at y={hovered_y}");
                window.simulate_mouse_move(
                    gpui_kit::point(gpui_kit::px(1259.), gpui_kit::px(hovered_y as f32)),
                    app,
                );
                for round in 0..4 {
                    window.render_frame(app);
                    eprintln!(
                        "frame {round}: state = {:?}",
                        app_entity.read(app).chat_jump_hover
                    );
                }
            })
            .unwrap();
            let image = cx.capture_screenshot(handle).expect("capture screenshot");
            let path = format!("{out_dir}/{scenario}-hovered.png");
            image.save(&path).expect("save png");
            eprintln!("saved {path} ({}x{})", image.width(), image.height());
        }
    }
}
