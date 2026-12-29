//! 无头快照场景（`AIAPP_SNAPSHOT_SCENARIO=<name> cargo run --features snapshot -- --snapshot`）。
//!
//! 仅用于离线渲染某个界面状态存图（开发调试 / 视觉回归），不参与正常运行路径：
//! 它构造一个隐藏的主窗口，把 [`App`] 切到目标场景后截图保存为 PNG。
//! 场景列表见下方 `match scenario.as_str()`。

use std::cell::RefCell;
use std::future::Future as _;
use std::pin::pin;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::*;
use gpui_kit::{AppContext as _, HeadlessAppContext, Task};

use crate::app::{
    AiMessage, App, AppsTab, ChatTray, DevTab, LiveOutput, MarketSync, Modal, NormalNav,
    NormalSettingsTab, OnboardingStep, RightDockTab, TeamReach, ToolTrace,
};
use crate::chat::{
    AgentRound, AgentStamp, CapabilityKind, CaptureNotice, CaptureStatus, ToolKind,
};
use crate::core::prefs::{AgentProfile, LaunchOptions, Prefs, ThemeMode, UiMode};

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
    crate::core::prefs::set_ephemeral(true);
    let scenario = std::env::var("AIAPP_SNAPSHOT_SCENARIO").unwrap_or_else(|_| "normal".into());
    let out_dir = std::env::var("AIAPP_SNAPSHOT_DIR").unwrap_or_else(|_| "/tmp/aiapp-snapshots".into());
    let _ = std::fs::create_dir_all(&out_dir);

    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(gpui_kit::assets::AllAssets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(gpui_kit::init);

    let mode = if scenario.starts_with("team") {
        UiMode::Team
    } else if scenario.starts_with("normal")
        || matches!(scenario.as_str(), "modal" | "mode-select" | "switch-dev")
    {
        UiMode::Normal
    } else {
        UiMode::Developer
    };
    let mut prefs = Prefs::default();
    // 截图场景默认按「初始引导已经走完」：现有场景都不该被引导盖住，引导本身
    // 由下面的 `normal-onboarding-1` / `normal-onboarding-2` 单独截。
    prefs.onboarding_done = true;
    prefs.mode = mode;
    // `AIAPP_SNAPSHOT_THEME` 指定截图用的主题：light（默认）/ dark / deepblue /
    // green / system。README 里的截图统一用 dark。
    prefs.theme = match std::env::var("AIAPP_SNAPSHOT_THEME")
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "dark" => ThemeMode::Dark,
        "deepblue" | "deep-blue" | "deep_blue" => ThemeMode::DeepBlue,
        "green" => ThemeMode::Green,
        "system" => ThemeMode::System,
        _ => ThemeMode::Light,
    };
    let launch = LaunchOptions {
        show_mode_select: scenario == "mode-select",
        forced_mode: Some(mode),
        // `AIAPP_SNAPSHOT_WORKSPACE` 可以指定截图用的工作目录（例如一个多仓库的临时
        // 目录），不指定就用默认的示例工作区。
        workspace: std::env::var_os("AIAPP_SNAPSHOT_WORKSPACE").map(std::path::PathBuf::from),
        load_credentials: false,
        open_paths: Vec::new(),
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
                "switch-dev" => state.set_mode(UiMode::Developer, window, cx),
                "switch-normal" => state.set_mode(UiMode::Normal, window, cx),
                "switch-team" => state.set_mode(UiMode::Team, window, cx),
                "normal-settings" => {
                    state.normal_nav = NormalNav::Settings;
                    state.normal_settings_tab = NormalSettingsTab::About;
                    cx.notify();
                }
                "git" => {
                    state.dev_tab = DevTab::Git;
                    state.refresh_git_sync(window, cx);
                }
                "sidebar-files" => {
                    state.dev_tab = DevTab::Workbench;
                    cx.notify();
                }
                "sidebar-git" => {
                    state.dev_tab = DevTab::Workbench;
                    state.refresh_git_sync(window, cx);
                }
                "sidebar-browser" => {
                    state.dev_tab = DevTab::Workbench;
                    state.refresh_browser_lists(cx);
                }
                "remote" => {
                    state.dev_tab = DevTab::Remote;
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
                    cx.notify();
                }
                // 同一条对话里中途换过智能体：每条回复署名作答当时的那位（内置通用助手 /
                // 自定义档案 / 外部 CLI），头像首字、标识色与名称各按消息自己的署名显示，
                // 不会一律挂到这条对话现在在用的智能体名下。
                "chat-agents" => {
                    state.dev_tab = DevTab::Workbench;
                    state.ensure_active_conversation(window, cx);
                    let general = crate::app::builtin_agent();
                    let interface = AgentProfile {
                        id: "interface".to_string(),
                        name: "界面助手".to_string(),
                        hue: crate::core::prefs::AGENT_HUES[1],
                        ..AgentProfile::default()
                    };
                    let codex = AgentProfile {
                        id: "codex".to_string(),
                        name: "Codex".to_string(),
                        hue: crate::core::prefs::AGENT_HUES[5],
                        ..AgentProfile::default()
                    };
                    state.prefs.agents.push(interface.clone());
                    state.prefs.agents.push(codex.clone());
                    if let Some(conv_id) = state.chat.active_conversation.clone() {
                        if let Some(conv) = state.chat.conversation_mut(&conv_id) {
                            conv.title = "客户列表导出改造".to_string();
                            conv.title_auto = true;
                            conv.messages.push(AiMessage::user(
                                "客户列表加个导出按钮，按成交金额排序",
                            ));
                            conv.messages.push(
                                AiMessage::ai("导出按钮放列表右上角，按金额倒序。")
                                    .with_agent(Some(AgentStamp::of(&general))),
                            );
                            conv.messages.push(AiMessage::user("样式交给界面助手来调"));
                            conv.messages.push(
                                AiMessage::ai("按钮改主色描边，高 32px。")
                                    .with_agent(Some(AgentStamp::of(&interface))),
                            );
                            conv.messages.push(AiMessage::user("再用 Codex 兜一遍"));
                            conv.messages.push(
                                AiMessage::ai("复查过，金额排序前已统一单位。")
                                    .with_agent(Some(AgentStamp::of(&codex))),
                            );
                        }
                    }
                    cx.notify();
                }
                // 对话页头「更多」展开：「Git」项就夹在文件浏览与产物之间。
                "chat-more-menu" => {
                    state.dev_tab = DevTab::Workbench;
                    state.chat_more_menu_open = true;
                    state.refresh_git_sync(window, cx);
                    cx.notify();
                }
                // 右侧面板「Git」页签：更改列表（没有工作区时是「不是 Git 仓库」那一句）。
                "chat-git-dock" => {
                    state.dev_tab = DevTab::Workbench;
                    state.set_right_dock(Some(RightDockTab::Git));
                    state.refresh_git_sync(window, cx);
                    cx.notify();
                }
                // 右侧面板「Git」页签：提交框右侧的「▼」下拉展开（拉取 / 推送 / 常用）。
                "chat-git-dock-menu" => {
                    state.dev_tab = DevTab::Workbench;
                    state.set_right_dock(Some(RightDockTab::Git));
                    state.refresh_git_sync(window, cx);
                    state.git_menu_open = Some(state.git_repo_key());
                    cx.notify();
                }
                // 右侧面板「Git」页签停在某个文件的差异视图上（「更改」回列表）。
                "chat-git-dock-diff" => {
                    state.dev_tab = DevTab::Workbench;
                    state.set_right_dock(Some(RightDockTab::Git));
                    state.refresh_git_sync(window, cx);
                    state.git.selected = Some(("src/app.js".to_string(), false));
                    state.git.dock_diff = true;
                    state.refresh_diff();
                    cx.notify();
                }
                "chat-confirm" => {
                    state.dev_tab = DevTab::Workbench;
                    state.send_ai_message(crate::ui::i18n::tr("给客户列表加一个导出按钮，并按成交金额排序", "Add an export button to the customer list and sort by deal amount"), window, cx);
                    cx.notify();
                }
                "chat-mode-tray" => {
                    state.dev_tab = DevTab::Workbench;
                    state.chat_tray = Some(ChatTray::Mode);
                    cx.notify();
                }
                // AI 页的「新对话」首页：开一条还没聊过的新对话（首页才显示）。
                "normal-home" => {
                    state.new_unbound_conversation(window, cx);
                    cx.notify();
                }
                "normal-team-pick" => {
                    // 普通模式: the user names one or two members for this chat
                    // (省 token / 防限流) — nobody runs unless named.
                    state.dev_tab = DevTab::Workbench;
                    state.ensure_active_conversation(window, cx);
                    if let Some(conversation_id) = state.chat.active_conversation.clone() {
                        state.toggle_team_member(&conversation_id, "fe", cx);
                        state.toggle_team_member(&conversation_id, "qa", cx);
                    }
                    state.chat_tray = Some(ChatTray::Team);
                    cx.notify();
                }
                "team-group" => {
                    // 员工群聊（飞书 / 企微式）：成员发言带头像与「姓名 · 角色」，
                    // 几位员工各自的执行计划同时列在输入框上方，左侧列表里这条群聊
                    // 带「协作」与「N 人」标记，右侧是群信息面板。
                    state.dev_tab = DevTab::Workbench;
                    state.ensure_active_conversation(window, cx);
                    let path = state.active_project.clone();
                    let roster: Vec<String> = state
                        .roster_of_project(&path)
                        .iter()
                        .map(|member| member.id.clone())
                        .collect();
                    if roster.len() >= 3 {
                        let members: Vec<String> = roster.iter().take(3).cloned().collect();
                        let (lead, fe, qa) =
                            (members[0].clone(), members[1].clone(), members[2].clone());
                        if let Some(conv_id) = state.chat.active_conversation.clone() {
                            if let Some(conv) = state.chat.conversation_mut(&conv_id) {
                                conv.kind = crate::chat::TeamChatKind::Group { members };
                                conv.title = "客户列表导出改造".to_string();
                                conv.title_auto = true;
                                conv.messages.push(AiMessage::user(
                                    "给客户列表加一个导出按钮，并按成交金额排序",
                                ));
                                conv.messages.push(AiMessage::ai_from(
                                    lead.clone(),
                                    "先定范围：导出 CSV 还是 Excel？按成交金额倒序排，先做 CSV 吧。",
                                ));
                                conv.messages.push(AiMessage::ai_from(
                                    fe.clone(),
                                    "@测试工程师 导出按钮和排序我这边落，你等下按用例验一下。",
                                ));
                                conv.messages.push(AiMessage::ai_from(
                                    qa.clone(),
                                    "收到：验导出内容、排序与空数据三种情况。",
                                ));
                                conv.set_plan(
                                    Some(fe.clone()),
                                    vec![
                                        crate::chat::PlanStep::new(
                                            "在工具栏添加导出按钮",
                                            crate::chat::PlanStepStatus::Done,
                                        ),
                                        crate::chat::PlanStep::new(
                                            "按成交金额倒序排序导出内容",
                                            crate::chat::PlanStepStatus::InProgress,
                                        ),
                                    ],
                                    Some(2),
                                );
                                conv.set_plan(
                                    Some(qa),
                                    vec![
                                        crate::chat::PlanStep::new(
                                            "验证导出内容与排序",
                                            crate::chat::PlanStepStatus::Pending,
                                        ),
                                    ],
                                    Some(3),
                                );
                            }
                        }
                    }
                    state.chat_info_open = true;
                    cx.notify();
                }
                "team-pick" => {
                    // 开发者模式里的「拉群协作」：普通对话点名了两位员工。标题仍是
                    // 模型生成的聊天名，左侧带「协作」+「N 人」标记；聊天区只显示
                    // 最终输出，成员发言带头像与姓名，两位员工的计划同时列出来。
                    state.dev_tab = DevTab::Workbench;
                    state.ensure_active_conversation(window, cx);
                    if let Some(conv_id) = state.chat.active_conversation.clone() {
                        state.toggle_team_member(&conv_id, "fe", cx);
                        state.toggle_team_member(&conv_id, "qa", cx);
                        if let Some(conv) = state.chat.conversation_mut(&conv_id) {
                            conv.title = "客户列表导出改造".to_string();
                            conv.title_auto = true;
                            conv.messages.push(AiMessage::user(
                                "给客户列表加一个导出按钮，并按成交金额排序",
                            ));
                            conv.messages.push(AiMessage::ai_from(
                                "fe",
                                "导出按钮放在工具栏右侧，按成交金额倒序，实现在列表页组件里。",
                            ));
                            conv.messages.push(AiMessage::ai_from(
                                "qa",
                                "建议补三条用例：导出内容、排序、空数据。",
                            ));
                            conv.messages.push(AiMessage::ai(
                                "已按计划改完：新增导出按钮并按成交金额倒序排序。",
                            ));
                        }
                    }
                    state.chat_info_open = true;
                    cx.notify();
                }
                "chat-permission" => {
                    // A pending command approval: it is pinned above the
                    // composer (never scrolled away with the transcript)
                    // and the high-risk keyword inside it is painted red.
                    state.dev_tab = DevTab::Workbench;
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
                            // 自动编辑模式的高危确认：带范围的操作栏
                            // （允许一次 / 始终允许 ▾ / 拒绝 ▾）。
                            reply.set_pending_confirmation(
                                crate::chat::RequirementConfirmation::permission(
                                    question,
                                    Vec::new(),
                                )
                                .with_highlights(highlights)
                                .with_scoped_choices(),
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
                            .insert(conv_id.clone(), "正在调用模型（第 2 轮 · deepseek-chat）…".to_string());
                        state.chat_live.insert(
                            conv_id.clone(),
                            crate::app::LiveView {
                                output: Arc::new(LiveOutput {
                                    rounds: Arc::new(vec![AgentRound {
                                        reasoning:
                                            "先确认排序字段与筛选结果的数据来源。".to_string(),
                                        tools: vec![ToolTrace::new("read_file", "src/app.js")
                                            .with_kind(ToolKind::Read)
                                            .with_target("src/app.js")
                                            .with_lines(55, 124)
                                            .with_preview(
                                                "export function renderCustomers(rows) { … }",
                                            )],
                                        ..Default::default()
                                    }]),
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
                                }),
                                // Snapshot shows the whole thing: no reveal in progress.
                                content_shown: usize::MAX,
                                reasoning_shown: usize::MAX,
                                speaker_id: None,
                                // 正在吐字：输入框下方显示「输出 200 token/s」。
                                speed_tps: Some(200.0),
                            },
                        );
                    }
                    cx.notify();
                }
                "chat-plan" => {
                    // Plan mode: the execution plan list sits above the
                    // composer with its per-step progress.
                    state.dev_tab = DevTab::Workbench;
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
                            // The plan above the composer points at the reply
                            // that published it (clickable jump chip).
                            conv.plan_message = Some(conv.messages.len() - 1);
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
                "chat-capture" => {
                    // 回复下方的沉淀提示条：待确认卡片要把「要存的内容」先摊开给人看，
                    // 第 2 条已展开全文（点「查看」后的形态），第 3 条是已落盘可撤销的条。
                    state.dev_tab = DevTab::Workbench;
                    state.ensure_active_conversation(window, cx);
                    if let Some(conv_id) = state.chat.active_conversation.clone() {
                        if let Some(conv) = state.chat.conversation_mut(&conv_id) {
                            conv.messages
                                .push(AiMessage::user("把发布步骤和发布前的规矩记下来"));
                            let mut reply =
                                AiMessage::ai("已整理好发布步骤，确认一下要不要存进这个项目。");
                            reply.captures.push(CaptureNotice {
                                id: "capn_1".into(),
                                kind: CapabilityKind::Skill,
                                title: "发布 release".into(),
                                text: "1. cargo build --release --offline 先跑一遍编译检查\n2. 打 tag 并推送到远端\n3. 上传产物到发布页，写完变更说明再点发布".into(),
                                status: CaptureStatus::Suggested,
                                target_id: String::new(),
                                reason: String::new(),
                            });
                            reply.captures.push(CaptureNotice {
                                id: "capn_2".into(),
                                kind: CapabilityKind::Rule,
                                title: "发版前先跑单元测试".into(),
                                text: "发版前必须先跑一遍 cargo test --offline，测试不过不许打 tag。".into(),
                                status: CaptureStatus::Suggested,
                                target_id: String::new(),
                                reason: String::new(),
                            });
                            reply.captures.push(CaptureNotice {
                                id: "capn_3".into(),
                                kind: CapabilityKind::Rule,
                                title: "提交信息用中文".into(),
                                text: "本项目的提交信息一律用中文，首行不超过 50 字。".into(),
                                status: CaptureStatus::Applied,
                                target_id: "cap_7".into(),
                                reason: String::new(),
                            });
                            conv.messages.push(reply);
                        }
                    }
                    state.capture_expanded = Some("capn_2".into());
                    cx.notify();
                }
                "open-dir" => {
                    state.dev_tab = DevTab::Workbench;
                    state.open_dir_modal(window, cx);
                }
                "project-menu" => {
                    // Sidebar project dropdown (project details / browse files / terminal /
                    // artifacts / delete).
                    state.dev_tab = DevTab::Workbench;
                    state.project_menu = Some(state.active_project.clone());
                    cx.notify();
                }
                "project-menu-archived" => {
                    // 项目名称菜单里的「已归档」区展开着：侧栏的对话列表不再
                    // 显示已归档的对话，它们只在菜单这一区里列出。
                    state.dev_tab = DevTab::Workbench;
                    let path = state.active_project.clone();
                    let previous = state.chat.active_conversation.clone();
                    if let Some(index) = state.chat.project_index(&path) {
                        let now = crate::chat::now_ms();
                        let mut created = Vec::new();
                        for (offset, title) in
                            ["发布脚本排查", "客户列表导出改造", "接口超时定位"]
                                .into_iter()
                                .enumerate()
                        {
                            created.push(state.chat.create_conversation(
                                index,
                                title,
                                crate::chat::PermissionMode::default(),
                                crate::chat::ChatMode::default(),
                                vec![AiMessage::user("把这件事再确认一下。")],
                                now - (offset as u64 + 1) * 3_600_000,
                            ));
                        }
                        for id in created {
                            state.set_conversation_archived(&id, true, cx);
                        }
                    }
                    // 造出来的对话会把当前对话挪走，放回原来那条。
                    if let Some(previous) = previous {
                        state.chat.set_active_conversation(&previous);
                    }
                    state.project_menu = Some(path.clone());
                    state.project_menu_archived.insert(path);
                    cx.notify();
                }
                // 多项目 + 子项目：侧栏按项目分组列对话；多仓库工作区里的仓库挂在
                // 总项目下当子项目（缩进一级、分支图标），当前停在子项目上（页头写成
                // 「总项目 › 子项目」），工作区里还没打开的仓库给一个入口。
                // 场景名以 normal 开头才会落在 AI 页（UiMode::Normal）：只有 AI 页的
                // 左栏才是「项目分组 + 对话列表」，代码页左栏是文件树。
                "normal-multi-project" => {
                    state.dev_tab = DevTab::Workbench;
                    seed_multi_project(state, window, cx);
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
                    state.project_delete_confirm = Some(state.active_project.clone());
                    cx.notify();
                }
                // 初始引导：第一步选职业、第二步按职业挑快捷内容。
                scenario if scenario.starts_with("normal-onboarding-") => {
                    state.prefs.onboarding_done = false;
                    state.normal_nav = NormalNav::Generate;
                    match scenario {
                        "normal-onboarding-1" => {
                            state.onboarding.step = OnboardingStep::Profession;
                        }
                        _ => {
                            let prof = crate::core::onboarding::Profession::Creator;
                            state.onboarding.step = OnboardingStep::Picks;
                            state.onboarding.profession = Some(prof);
                            state.onboarding.picks = crate::core::onboarding::default_picks(prof);
                        }
                    }
                    cx.notify();
                }
                // 团队登录模式：设置 › 团队版 的几种状态，以及顶栏的登录入口 / 登录弹窗。
                scenario if scenario.starts_with("normal-team-") => {
                    state.normal_nav = NormalNav::Settings;
                    state.normal_settings_tab = NormalSettingsTab::Team;
                    match scenario {
                        "normal-team-personal" => {}
                        "normal-team-unreachable" => {
                            state.team_login.reach = TeamReach::Unreachable("连接超时".into());
                        }
                        "normal-team-login" => {
                            state.team_login.reach = TeamReach::Reachable;
                            state.team_login.license = Some(snapshot_license());
                        }
                        "normal-team-signed-in" => {
                            state.team_login.reach = TeamReach::Reachable;
                            state.team_login.license = Some(snapshot_license());
                            state.team_login.user = Some(snapshot_user());
                        }
                        "normal-team-modal" => {
                            state.normal_nav = NormalNav::Generate;
                            state.team_login.reach = TeamReach::Reachable;
                            state.team_login.license = Some(snapshot_license());
                            state.team_login.login_error =
                                Some("账号或密码错误，请重试。".into());
                            state.modal = Modal::TeamLogin;
                        }
                        "normal-team-topbar" => {
                            state.normal_nav = NormalNav::Generate;
                            state.team_login.reach = TeamReach::Reachable;
                            state.team_login.license = Some(snapshot_license());
                        }
                        // 应用与市场合并页：团队版（我的应用 / 团队市场）与个人版（应用市场）。
                        "normal-team-apps" => {
                            state.signed_in_team();
                            state.normal_nav = NormalNav::Apps;
                            state.normal_apps_tab = AppsTab::Mine;
                        }
                        "normal-team-apps-menu" => {
                            state.signed_in_team();
                            state.normal_nav = NormalNav::Apps;
                            state.normal_apps_tab = AppsTab::Mine;
                            state.apps_menu = Some("客户跟进系统".to_string());
                        }
                        "normal-team-market" => {
                            state.signed_in_team();
                            state.normal_nav = NormalNav::Apps;
                            state.normal_apps_tab = AppsTab::Plugins;
                            state.team_login.market.sync = MarketSync::Ready;
                            state.team_login.market.apps = snapshot_market();
                            state.team_login.market.synced_at = Some(crate::chat::now_ms());
                        }
                        "normal-team-market-empty" => {
                            state.signed_in_team();
                            state.normal_nav = NormalNav::Apps;
                            state.normal_apps_tab = AppsTab::Plugins;
                            state.team_login.market.sync = MarketSync::Ready;
                        }
                        "normal-team-market-failed" => {
                            state.signed_in_team();
                            state.normal_nav = NormalNav::Apps;
                            state.normal_apps_tab = AppsTab::Plugins;
                            state.team_login.market.sync =
                                MarketSync::Failed("连接超时".to_string());
                            state.team_login.market.apps = snapshot_market();
                            state.team_login.market.synced_at = Some(crate::chat::now_ms());
                        }
                        // 个人版（切回个人空间）：第二个标签页是「应用市场」。
                        "normal-team-personal-market" => {
                            state.signed_in_team();
                            if let Some(user) = state.team_login.user.as_mut() {
                                user.ctx = String::new();
                            }
                            state.normal_nav = NormalNav::Apps;
                            state.normal_apps_tab = AppsTab::Plugins;
                        }
                        // 顶栏版本切换菜单。
                        "normal-team-switcher" => {
                            state.signed_in_team();
                            state.normal_nav = NormalNav::Apps;
                            state.normal_apps_tab = AppsTab::Mine;
                            state.team_menu_open = true;
                        }
                        // 显示范围：指定账号（带可选的账号）。
                        "normal-team-scope-picked" => {
                            state.signed_in_team();
                            state.team_login.market.sync = MarketSync::Ready;
                            state.team_login.market.apps = snapshot_market();
                            state.prefs.team_chat_scope =
                                crate::core::prefs::TeamScope::Picked;
                            state.prefs.team_chat_accounts =
                                vec!["u_3".to_string(), "u_9".to_string()];
                            state.prefs.team_app_scope = crate::core::prefs::TeamScope::Picked;
                            state.prefs.team_app_accounts = vec!["u_3".to_string()];
                        }
                        // 对话列表：项目名后面的团队 tag（团队版有，个人版没有）。
                        "normal-team-chat" => {
                            state.signed_in_team();
                            state.normal_nav = NormalNav::Generate;
                        }
                        "normal-team-chat-personal" => {
                            state.signed_in_team();
                            if let Some(user) = state.team_login.user.as_mut() {
                                user.ctx = String::new();
                            }
                            state.normal_nav = NormalNav::Generate;
                        }
                        _ => {}
                    }
                    cx.notify();
                }
                _ => {}
            }
            // 切模式的过渡（旧页面退场 → 落定 → 新页面进场）：快照不等动画播完，
            // 直接把待落定的那次切换兑现，截的就是目标页面。
            state.finish_view_transition(window, cx);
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

impl App {
    /// 快照用：已登录 + 当前空间是组织（团队版）。
    fn signed_in_team(&mut self) {
        self.team_login.reach = TeamReach::Reachable;
        self.team_login.license = Some(snapshot_license());
        self.team_login.user = Some(snapshot_user());
        self.team_login.context = Some(snapshot_context());
    }
}

/// 快照场景 `normal-multi-project`：在临时目录里摆一个多仓库工作区，按真实结构出
/// 「多个顶层项目 + 一个总项目下的两个子项目 + 一个还没打开的仓库」。
///
/// 目录是真的（仓库扫描只认 `.git` 存不存在，见 `workspace::git::is_repo_dir`），
/// 所以侧栏的「打开子项目」计数、子项目缩进、页头的「总项目 › 子项目」都是界面
/// 自己算出来的，不是硬写的样子。
fn seed_multi_project(state: &mut App, window: &mut Window, cx: &mut Context<App>) {
    let now = crate::chat::now_ms();
    let minute = 60_000u64;
    let base = std::env::temp_dir().join("aiapp-snapshot-workspace");
    // 上一次快照留下的目录要清掉：仓库扫描只认 `.git`，残一个旧的总项目 `.git`
    // 会让它把总项目自己当成仓库，子项目就一个都扫不出来。
    let _ = std::fs::remove_dir_all(&base);

    let repo = |rel: &str| {
        let dir = base.join(rel);
        let _ = std::fs::create_dir_all(dir.join(".git"));
        crate::chat::canonical_key(&dir)
    };

    let crm = {
        // 总项目自己不是仓库：它是「多个仓库放在一个工作区里」的那个工作区，
        // 仓库扫描才会往下找出 crm-web / crm-api / mobile-app。
        let dir = base.join("crm-app");
        let _ = std::fs::create_dir_all(&dir);
        crate::chat::canonical_key(&dir)
    };
    let crm_web = repo("crm-app/crm-web");
    let crm_api = repo("crm-app/crm-api");
    // 这个仓库故意不打开：侧栏会给一个「打开子项目」入口，后面跟着还剩几个。
    let _mobile = repo("crm-app/mobile-app");
    let site = repo("company-site");
    let expense = repo("expense-report");

    // 启动时按默认示例工作目录建的那个项目不参与这张图（侧栏只留多项目工作区）。
    let demo_key = crate::chat::canonical_key(&crate::workspace::default_workspace_dir());
    state.chat.remove_project(&demo_key);
    state.dev_notice = None;

    let crm_index = state.chat.ensure_project(&crm, "crm-app", now - 40 * minute);
    let web_index = state.chat.ensure_project(&crm_web, "crm-web", now - 30 * minute);
    let api_index = state.chat.ensure_project(&crm_api, "crm-api", now - 25 * minute);
    let site_index = state.chat.ensure_project(&site, "company-site", now - 20 * minute);
    let expense_index = state.chat.ensure_project(&expense, "expense-report", now - 18 * minute);
    state.chat.attach_sub_project(&crm, &crm_web);
    state.chat.attach_sub_project(&crm, &crm_api);

    seed_conversation(
        &mut state.chat,
        crm_index,
        "报价单模板调整",
        "报价单里加一栏含税总价，按税率自动算",
        "已加「含税总价」一栏：按每行税率算出税额，合计跟着一起变。",
        now - 5 * minute,
    );
    let web_conv = seed_conversation(
        &mut state.chat,
        web_index,
        "客户列表加导出按钮",
        "给客户列表加一个导出按钮，按成交金额倒序导出当前筛选结果",
        "已加导出按钮：导出 CSV，按成交金额倒序，只导出当前筛选结果。",
        now - 2 * minute,
    );
    seed_conversation(
        &mut state.chat,
        web_index,
        "移动端表格横向滚动",
        "手机上客户列表挤成一团，表格能不能横向滚动",
        "表格外层加了横向滚动，窄屏下各列不再折行。",
        now - 26 * minute,
    );
    seed_conversation(
        &mut state.chat,
        api_index,
        "导出接口支持排序",
        "导出接口加个排序参数，按成交金额倒序",
        "接口加了 sort 参数：`?sort=amount:desc`，默认仍是创建时间倒序。",
        now - 8 * minute,
    );
    seed_conversation(
        &mut state.chat,
        site_index,
        "官网首页改版",
        "首页首屏换成产品截图，联系方式放到底部",
        "首屏换成产品截图，联系方式挪到页脚，顺带压缩了图片体积。",
        now - 35 * minute,
    );
    seed_conversation(
        &mut state.chat,
        expense_index,
        "报销单加附件上传",
        "报销单支持上传发票照片，最多 5 张",
        "报销单加了附件上传，最多 5 张，超出的会提示删掉几张。",
        now - 50 * minute,
    );

    // 停在子项目的一条对话上：页头写成「crm-app › crm-web」，侧栏高亮挂在子项目里。
    state.switch_to_project_key(&crm_web, window, cx);
    state.chat.set_active_conversation(&web_conv);
    state.refresh_repo_candidates(cx);
    cx.notify();
}

/// 快照用：给某个项目塞一条一问一答的对话（时间戳自己给，用来排侧栏顺序）。
fn seed_conversation(
    chat: &mut crate::chat::ChatStore,
    project_index: usize,
    title: &str,
    prompt: &str,
    reply: &str,
    at: u64,
) -> String {
    chat.create_conversation(
        project_index,
        title,
        crate::chat::PermissionMode::default(),
        crate::chat::ChatMode::default(),
        vec![AiMessage::user(prompt), AiMessage::ai(reply)],
        at,
    )
}

/// 快照里的示例空间列表（`GET /api/context` 的结构）。
fn snapshot_context() -> crate::core::team::TeamContext {
    crate::core::team::TeamContext {
        active: "acme-ai".into(),
        orgs: vec![
            crate::core::team::TeamOrg {
                id: "acme-ai".into(),
                name: "acme-ai".into(),
                role: "owner".into(),
            },
            crate::core::team::TeamOrg {
                id: "org_lab".into(),
                name: "acme-lab".into(),
                role: "member".into(),
            },
        ],
    }
}

/// 快照里的示例团队市场（`GET /api/market` 的结构）。
fn snapshot_market() -> Vec<crate::core::team::TeamMarketApp> {
    [
        ("app_1", "客户跟进表", "销售线索与回访记录，支持导入导出。", "1.4.0", "u_7", "org", 132),
        ("app_2", "周报汇总", "按人汇总本周进展，一键生成汇报。", "1.2.0", "u_3", "org", 87),
        ("app_3", "报销单", "差旅与日常报销填报，自动算总额。", "2.0.0", "u_7", "org", 54),
        ("app_4", "设备巡检", "巡检路线与打卡记录，异常自动上报。", "1.0.3", "u_9", "org", 41),
        ("app_5", "客户回访看板", "回访完成率与满意度趋势。", "1.0.0", "official", "public", 320),
    ]
    .into_iter()
    .map(|(id, name, desc, version, owner, share, launches)| {
        crate::core::team::TeamMarketApp {
            id: id.into(),
            name: name.into(),
            description: desc.into(),
            version: version.into(),
            owner: owner.into(),
            share: share.into(),
            status: "published".into(),
            launches,
            org: "acme-ai".into(),
        }
    })
    .collect()
}

/// 快照里的示例授权（`GET /api/license` 的结构）。
fn snapshot_license() -> crate::core::team::TeamLicense {
    crate::core::team::TeamLicense {
        valid: true,
        state: "active".into(),
        days_left: 128,
        expire_at: 1_798_675_200,
        seats: 5,
        company: "Acme".into(),
        sku: "team".into(),
        read_only: false,
        features: vec![
            "团队市场".into(),
            "云端应用".into(),
            "共享数据".into(),
        ],
    }
}

/// 快照里的示例账号（`GET /api/auth/me` 的结构）。
fn snapshot_user() -> crate::core::team::TeamUser {
    crate::core::team::TeamUser {
        id: "u_7".into(),
        name: "陈晓".into(),
        role: "admin".into(),
        ctx: "acme-ai".into(),
    }
}
