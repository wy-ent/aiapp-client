//! 应用外壳：构造、渲染与窗口生命周期。
//!
//! `App::new` 装配整棵视图树与各项后台任务，`Render` / `Drop` 是根视图的渲染与退出时
//! 的落盘，其余是窗口选项与模式切换确认等外壳动作。

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::input::{EditorState, InputEvent, InputState, TextareaState};
use gpui_kit::component::resizable::{ResizablePanelEvent, ResizableState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::chat;
use crate::workspace::git;
use crate::core::prefs::{self, AuthMethod, LaunchOptions, Prefs, ThemeMode, UiMode};
use crate::preview;
use crate::remote::ssh;
use crate::workspace::target::WorkspaceTarget;
use crate::views;
use crate::workspace;
use super::git::{patches_from_status, suggest_commit_message};
use super::state::{
    Activity, AiMessage, App, ChatMode, DevTab, FilePreview, GitState, ItemFilter, LineKind, Modal,
    ModelField, NormalNav, NormalSettingsTab, OpenTab, PermissionMode, PreviewMode, RemoteMainTab,
    RemoteScreen, RemoteState, RunTargetsState, Screen, SplitWidth, TermLine, TermSession,
    TermTab, WorkspaceState,
};

pub(crate) fn window_title(app: &App) -> SharedString {
    format!("aiapp · {}", app.ws.title).into()
}

impl Render for App {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 独立预览窗的两件收尾活要在主窗渲染里做：创建 / 关闭面板都要 `Window`，
        // 而渲染是唯一稳定拿得到它的地方（独立窗的事件回调里没有）。
        self.reap_detached_preview(cx);
        self.flush_preview_dock(window, cx);
        // 运行目标的后台读线程认出的本地地址：开浏览器面板要 `&mut Window`，所以
        // 在这里消费；刷新 ticker 也在这里确保（只有会话活着时才出帧）。
        self.flush_pending_run_url(window, cx);
        self.ensure_run_ticker(cx);
        let content = match self.screen {
            Screen::ModeSelect => views::mode_select::render(self, window, cx),
            Screen::Normal => views::normal::render(self, window, cx),
            Screen::Developer => views::dev::render(self, window, cx),
        };
        // 切换模式 / 页面时的过渡遮罩：进度从 `started` 算，播完自己清掉。
        self.ensure_transition_ticker(cx);
        let transition = self
            .view_transition_progress(cx)
            .and_then(|progress| {
                self.view_transition.as_ref().map(|t| {
                    views::mode_switch::transition_overlay(
                        t.icon,
                        t.title.clone(),
                        t.detail.clone(),
                        progress,
                    )
                })
            });
        let modal = if self.modal == Modal::ConfirmDeveloper {
            Some(views::normal::render_confirm_modal(self, window, cx))
        } else {
            None
        };
        let open_dir = if self.open_dir_open {
            Some(views::chat::render_open_dir_modal(self, window, cx))
        } else {
            None
        };
        let team_group = if self.team_group_modal.is_some() {
            Some(views::chat::render_team_group_modal(self, window, cx))
        } else {
            None
        };
        let team_member = if self.team_member_modal.is_some() {
            Some(views::chat::render_team_member_modal(self, window, cx))
        } else {
            None
        };
        let item_modal = if self.item_modal.is_some() {
            Some(views::project::render_item_modal(self, window, cx))
        } else {
            None
        };
        // The close confirmation only lives while a chat turn is executing, so
        // it dismisses itself as soon as the last running chat finishes.
        let quit_confirm = if self.quit_confirm_visible(window, cx) {
            Some(views::dev::render_quit_confirm_modal(self, cx))
        } else {
            None
        };

        let mut root = div()
            .id("app-root")
            .key_context("Root")
            .on_action(cx.listener(|_this, _: &gpui_kit::base::input::Copy, window, cx| {
                let text = gpui_kit::base::TextSelection::selected_text(window, cx)
                    .trim()
                    .to_string();
                if text.is_empty() {
                    cx.propagate();
                    return;
                }
                cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
            }))
            .size_full()
            .relative()
            .font_family(crate::ui::theme::ui_font())
            .bg(crate::ui::theme::color(crate::ui::theme::CANVAS))
            .text_color(crate::ui::theme::color(crate::ui::theme::INK))
            .child(gpui_kit::base::TextSelectionLayer)
            .child(content)
            .children(transition);
        // 运行目标下拉：两种模式共用同一个面板，浮在整个外壳之上（放在这里而不是
        // 各视图里，是为了让开发者模式 / 普通模式的顶栏按钮打开的是同一份）。
        if self.run_menu_open && matches!(self.screen, Screen::Normal | Screen::Developer) {
            let (backdrop, panel) = views::run_panel::overlay(self, window, cx);
            root = root.child(backdrop).child(panel);
        }
        // 顶栏右上角的「外观」下拉：同样两种模式共用一份，浮在整个外壳之上。
        if self.theme_menu_open && matches!(self.screen, Screen::Normal | Screen::Developer) {
            let (backdrop, panel) = views::theme_menu::overlay(self, window, cx);
            root = root.child(backdrop).child(panel);
        }
        root.children(modal)
            .children(open_dir)
            .children(team_group)
            .children(team_member)
            .children(item_modal)
            .children(quit_confirm)
    }
}

/// 主窗口最小尺寸（也是 `prefs.window_w/h` 的下限）。
pub(crate) const MAIN_WINDOW_MIN_W: f32 = 1040.;
pub(crate) const MAIN_WINDOW_MIN_H: f32 = 680.;
/// 主窗口尺寸的兜底上限：显示器拔掉 / 配置被改坏时不至于开出一个离谱的大窗。
const MAIN_WINDOW_MAX_W: f32 = 4000.;
const MAIN_WINDOW_MAX_H: f32 = 3000.;
/// 窗口尺寸写盘的去抖窗口：拖窗口期间 `observe_window_bounds` 每帧都会回调。
const WINDOW_SIZE_DEBOUNCE_MS: u64 = 500;

/// 主窗口的窗口选项：宽高取上次退出时记住的尺寸（`prefs.window_w/h`），
/// 没记过（或数值不合法）就是默认的 1320×860。
pub(crate) fn main_window_options(prefs: &Prefs) -> WindowOptions {
    let w = prefs.window_w.clamp(MAIN_WINDOW_MIN_W, MAIN_WINDOW_MAX_W);
    let h = prefs.window_h.clamp(MAIN_WINDOW_MIN_H, MAIN_WINDOW_MAX_H);
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(px(70.), px(50.)),
            size: size(px(w), px(h)),
        })),
        titlebar: Some(TitlebarOptions {
            title: Some("aiapp".into()),
            appears_transparent: false,
            traffic_light_position: None,
        }),
        window_min_size: Some(size(px(MAIN_WINDOW_MIN_W), px(MAIN_WINDOW_MIN_H))),
        ..Default::default()
    }
}

pub(crate) fn set_input(
    state: &Entity<InputState>,
    value: &str,
    window: &mut Window,
    cx: &mut Context<App>,
) {
    let value = value.to_string();
    state.update(cx, |state, cx| state.set_value(value, window, cx));
}

/// 多行输入框写值（智能体档案的系统提示 / 环境变量这类）。
pub(crate) fn set_textarea(
    state: &Entity<TextareaState>,
    value: &str,
    window: &mut Window,
    cx: &mut Context<App>,
) {
    let value = value.to_string();
    state.update(cx, |state, cx| state.set_value(value, window, cx));
}

pub(crate) fn open_folder(path: &Path) {
    let path = path.to_path_buf();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(&path).spawn();
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("explorer").arg(&path).spawn();
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    let _ = std::process::Command::new("xdg-open").arg(&path).spawn();
}

/// Flush a pending conversation-store write when the app goes away, so quitting
/// inside the debounce window never loses the last edits.
impl Drop for App {
    fn drop(&mut self) {
        if self.chat_save_dirty {
            self.chat_save_dirty = false;
            let _ = chat::save_store(&self.chat);
        }
        // 去抖窗口里还没落盘的主窗口尺寸与输入框草稿：退出时补写一次。
        self.flush_window_size();
        self.flush_drafts_save();
        // 退出时把还活着的运行目标整组杀掉，别留孤儿进程。
        self.stop_all_runs();
        // 退出时把独立预览窗的最后尺寸落盘（用户关独立窗时已写回，这里只是兜底）。
        self.persist_preview_window_size();
    }
}

impl App {
    pub(crate) fn new(
        launch: LaunchOptions,
        mut prefs: Prefs,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        crate::ui::i18n::set_language(prefs.language);
        crate::ui::theme::set_theme(prefs.theme);
        crate::ui::theme::apply_component_theme(cx);
        // 把设置界面里的限流参数装进进程级请求闸门（之后设置改动会实时同步）。
        crate::model::rate_limit::configure(prefs.rate_limit_config());
        // A remote project (`ssh://host/dir`) cannot be scanned locally: the
        // local workspace below is only a placeholder until the SSH target is
        // restored at the end of the constructor.
        //
        // 对话记录要在挑工作目录之前读出来：用户「删除项目」的选择是持久的
        // （`ChatStore::deleted_projects`），上次停留的项目要是删掉了，重启后
        // 不能再把它建回来。
        let mut chat_store = chat::load_store();
        let default_root = workspace::default_workspace_dir();
        let launch_key = launch
            .workspace
            .as_ref()
            .map(|path| chat::canonical_key(path));
        // 命令行 / 「打开方式」指定的目录算用户主动打开：删掉过的项目重新收回来。
        if let Some(key) = launch_key.as_deref() {
            chat_store.revive_project(key);
        }
        // 上次停留的项目：命令行指定的目录 > 偏好里记的上次工作目录。
        let startup_key = launch_key.or_else(|| prefs.last_workspace.clone());
        // 上次停留的项目已经被删掉：换到最近还在的项目，一个都不剩就交给默认工作
        // 目录占位（`project_deleted` 会挡住它的项目条目）。
        let startup_key = match startup_key {
            Some(key) if chat_store.project_is_deleted(&key) => chat_store
                .sidebar_projects()
                .into_iter()
                .map(|project| project.path.clone())
                .find(|key| !chat_store.project_is_deleted(key)),
            other => other,
        };
        let remote_startup = startup_key
            .as_deref()
            .filter(|key| key.starts_with("ssh://"))
            .map(|key| key.to_string());
        let root = if remote_startup.is_some() {
            default_root.clone()
        } else {
            launch
                .workspace
                .clone()
                .or_else(|| {
                    startup_key
                        .as_deref()
                        .map(PathBuf::from)
                        .filter(|dir| dir.exists())
                })
                .unwrap_or_else(|| default_root.clone())
        };
        let _ = std::fs::create_dir_all(&root);
        let root = std::fs::canonicalize(&root).unwrap_or(root);
        let default_root = std::fs::canonicalize(&default_root).unwrap_or(default_root);
        let project_key = chat::canonical_key(&root);
        // 这个工作目录的项目被删掉了（只剩「一个项目都不剩」这一种情况会走到）：
        // 项目条目不建回来，入门示例文件和示例对话也不再灌一遍。
        let project_deleted = chat_store.project_is_deleted(&project_key);
        if root == default_root && !project_deleted {
            let _ = workspace::ensure_demo_workspace(&root);
            let _ = workspace::apply_demo_ai_change(&root);
        }
        prefs.last_workspace = Some(root.to_string_lossy().to_string());

        let editor = cx.new(|cx| EditorState::new(window, cx).default_value(""));
        // 对话页右侧「文件预览」的只读编辑器：和代码工作台用同一个组件，
        // 语法高亮由 `set_highlighter` 在装载文件时设一次。
        let preview_editor = cx.new(|cx| EditorState::new(window, cx).default_value(""));
        let term_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::ui::i18n::tr("输入命令后回车，例如 aiapp dev", "Type a command and press Enter, e.g. aiapp dev"))
        });
        // 第一个终端的「回车跑命令」订阅：跟着会话走（`TermSession::_enter`），
        // 「＋」新建的终端各挂自己的一份（见 `App::new_terminal`）。
        let term_enter = Self::subscribe_term_input(&term_input, window, cx);
        // Multi-line composer, but Enter sends: `submit_on_enter` makes a plain
        // Enter submit (emitting `PressEnter` without inserting a newline) and
        // Shift+Enter insert a newline. ⌘/Ctrl+Enter inserts a newline too (see
        // the `PressEnter` subscription below).
        // `auto_grow(1, 10)`: the box is one row tall when empty and grows with
        // the text, capping at 10 rows (beyond that it scrolls).
        // 最小行数来自 prefs（拖输入框上边缘的把手改它，重启后仍是那个高度）；
        // 上限至少 10 行，拖得更高时跟着抬高。
        let composer_rows = prefs.chat_composer_rows_clamped();
        let ai_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(composer_rows, composer_rows.max(10))
                .submit_on_enter(true)
                .placeholder(crate::ui::i18n::tr("描述需求或修改内容…", "Describe your request or changes…"))
        });
        let chat_other_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(crate::ui::i18n::tr("输入其他要求或补充说明…", "Enter other requirements or notes…")));
        // Inline editor of a sent user message: multi-line like the composer,
        // Enter sends the edited message again, Shift+Enter adds a newline.
        let chat_edit_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 8)
                .submit_on_enter(true)
                .placeholder(crate::ui::i18n::tr("编辑这条消息…", "Edit this message…"))
        });
        let chat_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::ui::i18n::tr("搜索对话内容", "Search chat content"))
        });
        let chat_find_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::ui::i18n::tr("在当前对话中查找", "Find in this chat"))
        });
        let open_dir_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::ui::i18n::tr("/path/to/project 或 ~/projects/demo", "/path/to/project or ~/projects/demo"))
        });
        let team_member_name = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::ui::i18n::tr("员工名字，例如：前端工程师", "Employee name, e.g. Frontend engineer"))
        });
        let team_member_role = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::ui::i18n::tr("角色 / 岗位，例如：前端实现", "Role, e.g. Frontend"))
        });
        let team_member_desc = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::ui::i18n::tr("一句话职责，例如：编写界面与交互逻辑", "One-line duty, e.g. Write UI and interaction logic"))
        });
        // 项目详情「需求与待办」：新建需求弹窗的标题 / 描述、行内添加待办的输入框。
        let item_title_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(crate::ui::i18n::tr("需求标题", "Requirement title"))
        });
        let item_detail_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(crate::ui::i18n::tr("描述（可选）", "Description (optional)"))
        });
        let item_todo_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(crate::ui::i18n::tr("添加待办，回车保存", "Add a to-do and press Enter"))
        });
        let normal_search = cx.new(|cx| InputState::new(window, cx).placeholder(crate::ui::i18n::tr("搜索设置 ⌘K", "Search settings ⌘K")));
        let normal_prompt = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::ui::i18n::tr("描述你想做的应用，例如：一个客户跟进表", "Describe the app you want, e.g. a customer follow-up table"))
        });
        // 远程工作区：手动添加端口转发（填远端端口，回车提交）。
        let run_forward_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::ui::i18n::tr("远端端口，如 5173", "Remote port, e.g. 5173"))
        });

        let mut remote = RemoteState {
            view: RemoteScreen::New,
            selected_host: None,
            filter: String::new(),
            filter_input: cx.new(|cx| InputState::new(window, cx).placeholder(crate::ui::i18n::tr("搜索主机", "Search hosts"))),
            auth: AuthMethod::Key,
            test_report: None,
            test_error: None,
            testing: false,
            session_host: None,
            session_report: None,
            entries: Vec::new(),
            entries_error: None,
            remote_tab: RemoteMainTab::Terminal,
            selected_file: None,
            file_content: None,
            term_lines: Vec::new(),
            term_input: cx.new(|cx| InputState::new(window, cx).placeholder(crate::ui::i18n::tr("输入远程命令后回车", "Type a remote command and press Enter"))),
            forwards: Vec::new(),
            forward_note: None,
            name: cx.new(|cx| InputState::new(window, cx).placeholder("dev-box")),
            host: cx.new(|cx| InputState::new(window, cx).placeholder("10.12.0.8")),
            port: cx.new(|cx| InputState::new(window, cx).placeholder("22")),
            user: cx.new(|cx| InputState::new(window, cx).placeholder("dev")),
            dir: cx.new(|cx| InputState::new(window, cx).placeholder("~/projects/crm-app")),
            key_path: cx
                .new(|cx| InputState::new(window, cx).placeholder("~/.ssh/id_ed25519")),
            password: cx.new(|cx| InputState::new(window, cx).placeholder(crate::ui::i18n::tr("SSH 登录密码", "SSH login password")).masked(true)),
            last_result: None,
        };
        // Prefill the form from the first saved host, if any.
        if let Some(host) = prefs.hosts.first().cloned() {
            remote.selected_host = Some(host.name.clone());
            remote.auth = host.auth;
            set_input(&remote.name, &host.name, window, cx);
            set_input(&remote.host, &host.host, window, cx);
            set_input(&remote.port, &host.port.to_string(), window, cx);
            set_input(&remote.user, &host.user, window, cx);
            set_input(&remote.dir, &host.remote_dir, window, cx);
            set_input(&remote.key_path, &host.key_path, window, cx);
        } else {
            let key = "~/.ssh/id_ed25519".to_string();
            set_input(&remote.key_path, &key, window, cx);
            set_input(&remote.port, "22", window, cx);
        }

        let folder_name = root
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "workspace".to_string());
        let title = workspace::workspace_title(&root);
        let welcome_title = title.clone();
        let status = git::status(&root);
        let statuses = WorkspaceTarget::local(&root).tree_status_map(&status);
        let mut expanded = HashSet::new();
        expanded.insert("src".to_string());
        let tree = workspace::scan_tree(&root, &expanded, &statuses);

        let now = chat::now_ms();
        // 被删掉的项目不建回来：`None` 表示这个工作目录暂时没有项目条目。
        let project_index = if project_deleted {
            None
        } else {
            Some(chat_store.ensure_project(&project_key, &title, now))
        };

        let commits = git::log(&root, 8);
        let version = git::version();
        let remote_summary = git::remote_summary(&root);
        let suggested = suggest_commit_message(&status);
        let commit_msg = cx.new(|cx| TextareaState::new(window, cx).default_value(suggested.clone()));

        let mut ws = WorkspaceState {
            title,
            folder_name,
            root: root.clone(),
            remote: None,
            expanded,
            tree,
            tree_error: None,
            statuses,
            tabs: Vec::new(),
            active_tab: 0,
            editor,
            editor_language: String::new(),
            term_tab: TermTab::Terminal,
            term_sessions: vec![TermSession::new(
                vec![
                    TermLine::new("$ aiapp dev", LineKind::Prompt),
                    TermLine::new(crate::ui::i18n::tr("✓ 已生成 3 个文件 · 构建完成 1.2s", "✓ Generated 3 files · Build finished in 1.2s"), LineKind::Ok),
                    TermLine::new(
                        crate::ui::i18n::tr("▸ 本地运行 http://127.0.0.1:18765/apps/crm-9f2a", "▸ Running locally at http://127.0.0.1:18765/apps/crm-9f2a"),
                        LineKind::Normal,
                    ),
                    TermLine::new(
                        crate::ui::i18n::tr("▸ 浏览器面板按需启动（WebView），关闭即释放", "▸ The browser panel starts on demand (WebView) and releases resources on close"),
                        LineKind::Dim,
                    ),
                ],
                term_input,
                term_enter,
            )],
            term_active: 0,
            output_lines: vec![TermLine::new(crate::ui::i18n::tr("等待构建输出…", "Waiting for build output…"), LineKind::Dim)],
            problems: vec![crate::ui::i18n::tr("未发现问题", "No issues found").to_string()],
            ai_input,
        };

        // Seed the demo conversation (or reuse persisted records for this project).
        // 项目被删掉过时 `project_index` 是 `None`：不灌示例对话，对话页保持空态。
        let patches = patches_from_status(&WorkspaceTarget::local(root.clone()), &status);
        if let Some(index) = project_index {
            let active_conv_id = if let Some(existing) = chat_store.projects[index].latest_conversation_id() {
                existing
            } else {
                let (conv_title, messages) = if root == default_root {
                    let greeting =
                        AiMessage::user(crate::ui::i18n::tr("给每个客户加一个导出 CSV 的按钮，并按成交金额排序。", "Add an Export CSV button for each customer and sort by deal amount."));
                    let mut reply = AiMessage::ai(
                        crate::ui::i18n::tr("已为「客户跟进系统」添加导出 CSV 和按金额排序功能，并优化了表格样式。", "Added CSV export and amount sorting to Customer Follow-up, and improved the table styling."),
                    );
                    reply.patches = patches.clone();
                    reply.commit_prompt = true;
                    reply.applied = !patches.is_empty();
                    (crate::ui::i18n::tr("客户导出 CSV 与排序", "Customer CSV export & sorting").to_string(), vec![greeting, reply])
                } else {
                    (
                        crate::ui::i18n::tr("新对话", "New Chat").to_string(),
                        vec![AiMessage::ai(crate::trf!("已打开项目「{welcome_title}」。\n工作目录：{project_key}\n描述需求即可开始；需求不明确时我会先向你确认。", "Opened project {welcome_title}.\nWorking directory: {project_key}\nDescribe your request to start; if anything is ambiguous I will confirm with you first."))],
                    )
                };
                chat_store.create_conversation(
                    index,
                    &conv_title,
                    PermissionMode::default(),
                    ChatMode::default(),
                    messages,
                    now,
                )
            };
            chat_store.set_active_conversation(&active_conv_id);
        }

        // Open the entry file (or first file) in a tab.
        if let Some(rel) = workspace::first_openable_file(&root) {
            if let Ok(file) = workspace::read_text_file(&root, &rel) {
                ws.tabs.push(OpenTab {
                    rel: rel.clone(),
                    content: file.content.clone(),
                    saved: file.content.clone(),
                });
                ws.active_tab = 0;
            }
        }
        if let Some(tab) = ws.tabs.first() {
            let content = tab.content.clone();
            ws.editor.update(cx, |editor, cx| {
                editor.set_value(content, window, cx);
            });
        }

        // Initial diff selection for the Git panel.
        let selected = status
            .unstaged
            .first()
            .map(|f| (f.path.clone(), false))
            .or_else(|| status.staged.first().map(|f| (f.path.clone(), true)));
        let diff_text = selected
            .as_ref()
            .and_then(|(path, staged)| git::diff(&root, path, *staged).ok())
            .unwrap_or_default();
        let diff_stats = git::diff_stats(&diff_text);
        git::status(&root);
        let commits = if commits.is_empty() {
            git::log(&root, 8)
        } else {
            commits
        };

        let settings_author_name = cx.new(|cx| {
            InputState::new(window, cx).default_value(prefs.git_author_name.clone())
        });
        let settings_author_email = cx.new(|cx| {
            InputState::new(window, cx).default_value(prefs.git_author_email.clone())
        });
        let settings_branch =
            cx.new(|cx| InputState::new(window, cx).default_value(prefs.default_branch.clone()));

        let initial_model = prefs.active_model_config().cloned().unwrap_or_default();
        let initial_model_id = initial_model.id.clone();
        let settings_model_name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(crate::ui::i18n::tr("例如 DeepSeek", "e.g. DeepSeek"))
                .default_value(initial_model.name.clone())
        });
        let settings_model_provider = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(crate::ui::i18n::tr("OpenAI 兼容", "OpenAI compatible"))
                .default_value(initial_model.provider.clone())
        });
        let settings_model_base_url = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("https://api.deepseek.com/v1")
                .default_value(initial_model.base_url.clone())
        });
        let settings_model_api_key = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("sk-…")
                .masked(true)
                .default_value(initial_model.api_key.clone())
        });
        let settings_model_model = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("deepseek-chat")
                .default_value(initial_model.model.clone())
        });

        let settings_connector_target = cx.new(|cx| InputState::new(window, cx));
        let settings_connector_secret = cx.new(|cx| InputState::new(window, cx).masked(true));

        // 设置 → 智能体：编辑器里的输入框（选中一个档案时由 `load_agent_editor` 填值）。
        let settings_agent_name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(crate::ui::i18n::tr("例如 代码审查员", "e.g. Code reviewer"))
        });
        let settings_agent_desc = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(crate::ui::i18n::tr("一句话说明它会做什么", "One line on what it does"))
        });
        let settings_agent_prompt = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(crate::ui::i18n::tr(
                    "追加在内置系统提示之后的说明（模型型智能体）",
                    "Extra instructions appended to the built-in system prompt (model agents)",
                ))
                .auto_grow(2, 8)
        });
        let settings_agent_program = cx.new(|cx| {
            InputState::new(window, cx).placeholder("codex")
        });
        let settings_agent_args = cx.new(|cx| {
            InputState::new(window, cx).placeholder("exec --json --full-auto")
        });
        let settings_agent_workdir = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::ui::i18n::tr(
                "留空 = 当前项目根目录",
                "Empty = the project root",
            ))
        });
        let settings_agent_env = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(crate::ui::i18n::tr(
                    "每行一个 KEY=VALUE",
                    "One KEY=VALUE per line",
                ))
                .auto_grow(1, 4)
        });
        let settings_agent_timeout = cx.new(|cx| {
            InputState::new(window, cx).placeholder("600")
        });

        let screen = if launch.show_mode_select {
            Screen::ModeSelect
        } else {
            match launch.effective_mode(&prefs) {
                // AI 团队模式复用普通模式的外壳（对话即入口），差别只在每条
                // 请求都会先跑一遍 AI 团队成员。
                UiMode::Normal | UiMode::Team => Screen::Normal,
                UiMode::Developer => Screen::Developer,
            }
        };

        // The composer is bound to the conversation opened at launch, and starts
        // with the draft it had when the app was last closed (nothing typed =
        // empty box).
        let initial_chat_conversation = chat_store.active_conversation.clone();
        let chat_drafts = chat::load_drafts();
        let initial_draft = initial_chat_conversation
            .as_deref()
            .and_then(|id| chat_drafts.get(id))
            .cloned()
            .unwrap_or_default();
        // The settings textarea shows the stored global memory right away.
        let chat_global_memory = chat_store.global_memory.clone();

        // 可拖动分栏的状态：开发者侧栏 / 普通模式导航栏 / 工作台 AI 对话面板。
        // 拖动过程中宽度只存在实体里，松手（`ResizablePanelEvent::Resized`）
        // 时由 `commit_split_width` 写回 `prefs` 落盘。
        let dev_split = cx.new(|_| ResizableState::default());
        let normal_split = cx.new(|_| ResizableState::default());
        let workbench_split = cx.new(|_| ResizableState::default());
        let browser_split = cx.new(|_| ResizableState::default());
        let preview_split = cx.new(|_| ResizableState::default());

        // `prefs` 会被整个搬进 `App`，独立预览窗的初始尺寸先取出来。
        let prefs_preview_w = prefs.preview_window_w;
        let prefs_preview_h = prefs.preview_window_h;

        let mut app = Self {
            prefs,
            launch,
            screen,
            modal: Modal::None,
            dialog_focus: cx.focus_handle(),
            quit_confirm_focus: cx.focus_handle(),
            normal_nav: NormalNav::Generate,
            normal_settings_tab: NormalSettingsTab::About,
            normal_search,
            normal_prompt,
            normal_notice: None,
            dev_tab: DevTab::Workbench,
            browser_docs: Vec::new(),
            browser_artifacts: Vec::new(),
            browser_lists_loaded: false,
            dev_split,
            normal_split,
            workbench_split,
            browser_split,
            preview_split,
            // Land on the most recent chat conversation instead of the code
            // editor: `chat.active_conversation` is already the latest record.
            activity: Activity::Chat,
            more_menu_open: false,
            ide_chat_list_open: true,
            ide_chat_col_open: true,
            branch_menu_open: false,
            git_branches: Vec::new(),
            view_transition: None,
            transition_ticking: false,
            right_dock: None,
            chat_more_menu_open: false,
            dev_notice: None,
            chat: chat_store,
            // 项目被删掉过（只剩默认工作目录占位）：没有当前项目，对话页显示空态。
            active_project: if project_deleted { String::new() } else { project_key },
            project_detail: None,
            project_menu: None,
            project_color_editing: None,
            project_color_input: cx.new(|cx| {
                InputState::new(window, cx).placeholder(crate::ui::i18n::tr("#RRGGBB，回车应用", "#RRGGBB, press Enter"))
            }),
            project_color_error: None,
            project_delete_confirm: None,
            open_subproject_for: None,
            subproject_candidates: Vec::new(),
            subproject_loading: false,
            subproject_error: None,
            subproject_scan_seq: 0,
            repo_candidates: HashMap::new(),
            repo_candidates_scanning: HashSet::new(),
            team_group_modal: None,
            team_member_modal: None,
            item_filter: ItemFilter::default(),
            item_modal: None,
            item_title_input,
            item_detail_input,
            item_todo_input,
            item_notice_seq: 0,
            team_member_name,
            team_member_role,
            team_member_desc,
            project_memory_input: cx.new(|cx| {
                TextareaState::new(window, cx).placeholder(crate::ui::i18n::tr(
                    "记录这个项目的约定、术语或偏好，会随对话一起提供给模型…",
                    "Notes, conventions and preferences for this project, sent to the model with every chat…",
                ))
            }),
            global_memory_input: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .placeholder(crate::ui::i18n::tr(
                        "记录对所有项目都适用的约定、术语或偏好，会随对话一起提供给模型…",
                        "Notes, conventions and preferences for every project, sent to the model with every chat…",
                    ))
                    .default_value(chat_global_memory)
            }),
            chat_collapsed: HashSet::new(),
            chat_expanded: HashSet::new(),
            project_menu_archived: HashSet::new(),
            chat_tray: None,
            chat_picker: None,
            chat_info_open: false,
            chat_other_input,
            chat_other_target: None,
            chat_edit: None,
            chat_edit_input,
            chat_drafts,
            chat_draft_owner: initial_chat_conversation,
            drafts_dirty: false,
            drafts_save_active: false,
            window_size_dirty: false,
            window_size_save_active: false,
            chat_search_input,
            chat_search_query: String::new(),
            chat_search_project_only: false,
            chat_search_hits: Vec::new(),
            chat_find_open: false,
            chat_find_input,
            chat_find_query: String::new(),
            chat_find_index: 0,
            capture_expanded: None,
            chat_jump_hover: None,
            chat_jump_card_hover: false,
            conversation_delete_confirm: None,
            quit_confirm: false,
            chat_responding: HashSet::new(),
            chat_status: HashMap::new(),
            chat_live: HashMap::new(),
            chat_context_live: HashMap::new(),
            chat_stats_open: false,
            composer_drag_y: None,
            chat_cancel: HashMap::new(),
            chat_turn: HashMap::new(),
            chat_turn_seq: 0,
            chat_permission: HashMap::new(),
            chat_turn_message: HashMap::new(),
            chat_preview_slots: HashMap::new(),
            chat_retry: HashMap::new(),
            retry_timer_seq: 0,
            spin_ticking: false,
            chat_save_dirty: false,
            chat_save_timer_active: false,
            chat_save_buf: Vec::new(),
            pending_writes: HashMap::new(),
            pending_question: HashMap::new(),
            open_dir_open: false,
            open_dir_input,
            open_dir_error: None,
            open_dir_remote: false,
            open_dir_host: None,
            open_dir_browse_entries: Vec::new(),
            open_dir_browse_dir: String::new(),
            open_dir_browse_loading: false,
            open_dir_browse_error: None,
            open_dir_browse_seq: 0,
            ws_refresh_seq: 0,
            run_menu_open: false,
            theme_menu_open: false,
            theme_preview: None,
            run_profile_menu_open: false,
            run_targets: RunTargetsState::Idle,
            runs: HashMap::new(),
            run_expanded_log: None,
            run_scan_seq: 0,
            run_tick_active: false,
            run_scan_error: None,
            run_forwards: Vec::new(),
            run_forward_input,
            run_forward_note: None,
            run_forward_pending: HashSet::new(),
            run_pending_open: None,
            ws,
            lsp: crate::lsp::service::LanguageService::new(),
            lsp_tick_active: false,
            lsp_card_open: false,
            lsp_install_open: false,
            git: GitState {
                status,
                commits,
                selected,
                dock_diff: false,
                diff_text,
                diff_rev: 0,
                diff_view: crate::views::git_panel::DiffView::new(),
                diff_stats,
                message: commit_msg,
                message_text: suggested,
                message_ai: true,
                last_result: None,
                secret_blocked: None,
                auto_stage: true,
                version,
                remote: remote_summary,
            },
            preview: FilePreview {
                mode: PreviewMode::default(),
                editor: preview_editor,
                loaded: None,
                language: String::new(),
                notice: None,
                changes_diff: String::new(),
                changes_for: None,
                changes_fallback: false,
                changes_rev: 0,
                diff_view: crate::views::git_panel::DiffView::new(),
            },
            remote,
            preview_server: None,
            preview_url: None,
            browser: None,
            preview_window: None,
            preview_opening: false,
            main_window: Some(window.window_handle().into()),
            preview_dock_pending: None,
            preview_window_size: Rc::new(Cell::new((
                prefs_preview_w,
                prefs_preview_h,
            ))),
            artifact_link_memo: RefCell::new(HashMap::new()),
            settings_selected: 0,
            settings_author_name,
            settings_author_email,
            settings_branch,
            settings_model_selected: initial_model_id,
            settings_model_name,
            settings_model_provider,
            settings_model_base_url,
            settings_model_api_key,
            settings_model_model,
            settings_model_list: Vec::new(),
            settings_model_fetching: false,
            settings_model_fetch_status: None,
            settings_model_testing: false,
            settings_model_test_status: None,
            settings_model_key_error: None,
            settings_model_key_seq: 0,
            settings_connector_draft: None,
            settings_connector_target,
            settings_connector_secret,
            settings_connector_error: None,
            settings_agent_selected: None,
            settings_agent_new: false,
            settings_agent_draft: crate::core::prefs::AgentProfile::default(),
            settings_agent_name,
            settings_agent_desc,
            settings_agent_prompt,
            settings_agent_program,
            settings_agent_args,
            settings_agent_workdir,
            settings_agent_env,
            settings_agent_timeout,
            settings_agent_status: None,
            settings_agent_testing: false,
            _subscriptions: Vec::new(),
        };
        // 编辑器的 `show_document` 回调只拿得到 `&mut gpui::App`：把根视图的弱句柄
        // 存成全局，跳到定义时才能回到这里开文件、挪光标。
        cx.set_global(crate::app::RootApp(cx.entity().downgrade()));
        // 多仓库工作区里「打开子项目」入口要靠仓库候选：启动时先扫一次，
        // 之后切项目 / 删项目时刷新。
        app.refresh_repo_candidates(cx);
        // Reopen the remote project that was active when the app last ran.
        let restored_remote = if let Some(key) = remote_startup {
            if let Some(target) = app.target_for_project_key(&key) {
                app.switch_target(target, window, cx);
                true
            } else {
                app.dev_notice = Some(crate::trf!(
                    "找不到远程项目「{key}」对应的主机配置，已打开本地工作区",
                    "No saved host for the remote project {key}; opened the local workspace instead"
                ));
                false
            }
        } else {
            false
        };
        // 本地工作区启动时不会走 `switch_target`，产物清单没人扫：重启后打开旧对话，
        // 正文下方的「产物引用」chip（`views/artifact_links.rs`）就一个都出不来。
        // 这里和 `switch_target` 一样推一次后台扫描，不占启动路径。
        if !restored_remote {
            cx.spawn(async move |this, cx| {
                let _ = this.update(cx, |this, cx| this.refresh_browser_lists(cx));
            })
            .detach();
        }
        if app.launch.load_credentials {
            app.load_model_credentials(window, cx);
        }
        let _ = prefs::save_prefs(&app.prefs);
        app.mark_chat_dirty(cx);
        let title = window_title(&app);
        window.set_window_title(&title);

        // 系统浅色 / 深色切换：外观选「跟随系统」时重算配色并重绘窗口（其余主题下
        // 窗口外观是被钉住的，回调里会直接忽略）。
        let this = cx.entity();
        let sub = window.observe_window_appearance(move |window, cx| {
            if this.update(cx, |app, cx| app.follow_system_appearance(cx)) {
                window.refresh();
            }
        });
        app._subscriptions.push(sub);

        // 拖动分栏松手后把宽度写回偏好：拖动中每帧都在变，只有结束才算数。
        for (split, which) in [
            (&app.dev_split, SplitWidth::DevSidebar),
            (&app.normal_split, SplitWidth::NormalSidebar),
            (&app.workbench_split, SplitWidth::AiPanel),
            (&app.browser_split, SplitWidth::Browser),
            (&app.preview_split, SplitWidth::Preview),
        ] {
            let sub = cx.subscribe(
                split,
                move |this, _state, _event: &ResizablePanelEvent, cx| {
                    this.commit_split_width(which, cx);
                },
            );
            app._subscriptions.push(sub);
        }

        // Editor changes -> update active tab content/dirty flag.
        let sub = cx.subscribe_in(
            &app.ws.editor,
            window,
            |this, state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    let content = state.read(cx).value().to_string();
                    if let Some(tab) = this.ws.tabs.get_mut(this.ws.active_tab) {
                        tab.content = content;
                    }
                    // 语言服务就绪时把改动合并发过去（ticker 里 debounce）
                    this.lsp_document_changed(cx);
                    cx.notify();
                }
            },
        );
        app._subscriptions.push(sub);

        // Commit message textarea changes.
        let sub = cx.subscribe_in(
            &app.git.message,
            window,
            |this, state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.git.message_text = state.read(cx).value().to_string();
                    cx.notify();
                }
            },
        );
        app._subscriptions.push(sub);

        // Terminal inputs (Enter runs the command) subscribe per session — see
        // `App::subscribe_term_input`; each `TermSession` owns its subscription.

        // 远程端口转发：输入远端端口回车提交（`run_forward_manual_submit` 会清空输入框）。
        let sub = cx.subscribe_in(
            &app.run_forward_input,
            window,
            |this, _state, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.run_forward_manual_submit(window, cx);
                }
            },
        );
        app._subscriptions.push(sub);

        // 侧栏项目色的自定义输入框：回车按当前输入框里的写法应用颜色。
        let sub = cx.subscribe_in(
            &app.project_color_input,
            window,
            |this, _state, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.apply_project_color_input(window, cx);
                }
            },
        );
        app._subscriptions.push(sub);

        // 项目详情「需求与待办」：行内添加待办（回车保存到当前项目）。
        let sub = cx.subscribe_in(
            &app.item_todo_input,
            window,
            |this, _state, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    let Some(path) = this.project_detail.as_ref().map(|detail| detail.path.clone())
                    else {
                        return;
                    };
                    this.submit_item_todo(&path, window, cx);
                }
            },
        );
        app._subscriptions.push(sub);

        // 新建需求弹窗：标题 / 描述里回车提交（标题为空时 `submit_item_modal` 什么都不做）。
        for input in [&app.item_title_input, &app.item_detail_input] {
            let sub = cx.subscribe_in(
                input,
                window,
                |this, _state, event: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = event {
                        this.submit_item_modal(window, cx);
                    }
                },
            );
            app._subscriptions.push(sub);
        }

        // AI input: the composer is multi-line with `submit_on_enter`, so a plain
        // Enter sends the message. Shift+Enter inserts a newline inside the
        // textarea state; ⌘/Ctrl+Enter never inserts one there, so it is inserted
        // here. The send / newline shortcuts are the swapped pair.
        let sub = cx.subscribe_in(
            &app.ws.ai_input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    // 输入变化：刷新候选弹层（`@` 文件 / `/` 技能，敲空格收起）。
                    this.sync_picker(cx);
                    return;
                }
                if let InputEvent::PressEnter { secondary, shift } = event {
                    // Shift+Enter already inserted a newline in the textarea.
                    if *shift {
                        return;
                    }
                    if *secondary {
                        state.update(cx, |state, cx| state.insert("\n", window, cx));
                        return;
                    }
                    // 候选弹层开着时，Enter 先处理高亮候选（进目录 / 插文件 / 插技能），不发送。
                    if this.accept_picker(window, cx) {
                        return;
                    }
                    let text = state.read(cx).value().to_string();
                    if text.trim().is_empty() {
                        return;
                    }
                    state.update(cx, |state, cx| state.set_value(String::new(), window, cx));
                    this.chat_picker = None;
                    this.send_ai_message(&text, window, cx);
                }
            },
        );
        app._subscriptions.push(sub);

        // Requirement confirmation "其他" input (Enter submits the custom answer).
        let sub = cx.subscribe_in(
            &app.chat_other_input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    let text = state.read(cx).value().to_string();
                    state.update(cx, |state, cx| state.set_value(String::new(), window, cx));
                    this.submit_other_confirmation(&text, window, cx);
                }
            },
        );
        app._subscriptions.push(sub);

        // Inline message editor: Enter sends the edited message again,
        // Shift+Enter already inserted a newline inside the textarea.
        let sub = cx.subscribe_in(
            &app.chat_edit_input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { secondary, shift } = event {
                    if *shift {
                        return;
                    }
                    if *secondary {
                        state.update(cx, |state, cx| state.insert("\n", window, cx));
                        return;
                    }
                    this.submit_edit_message(window, cx);
                }
            },
        );
        app._subscriptions.push(sub);

        // Sidebar search: filters conversation content while typing.
        let sub = cx.subscribe_in(
            &app.chat_search_input,
            window,
            |this, state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = state.read(cx).value().to_string();
                    this.set_chat_search_query(value, cx);
                }
            },
        );
        app._subscriptions.push(sub);

        // In-chat find bar: Enter jumps to the next match, Shift+Enter to the
        // previous one.
        let sub = cx.subscribe_in(
            &app.chat_find_input,
            window,
            |this, state, event: &InputEvent, _window, cx| {
                match event {
                    InputEvent::Change => {
                        let value = state.read(cx).value().to_string();
                        this.set_chat_find_query(value, cx);
                    }
                    InputEvent::PressEnter { shift, .. } => {
                        this.step_chat_find(!*shift, cx);
                    }
                    _ => {}
                }
            },
        );
        app._subscriptions.push(sub);

        // Open working directory modal input.
        let sub = cx.subscribe_in(
            &app.open_dir_input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    let _ = state;
                    this.submit_open_dir(window, cx);
                }
            },
        );
        app._subscriptions.push(sub);

        // Remote terminal input.
        let sub = cx.subscribe_in(
            &app.remote.term_input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    let command = state.read(cx).value().to_string();
                    state.update(cx, |state, cx| state.set_value(String::new(), window, cx));
                    this.run_remote_command(&command, cx);
                }
            },
        );
        app._subscriptions.push(sub);

        // Remote host list filter.
        let sub = cx.subscribe_in(
            &app.remote.filter_input,
            window,
            |this, state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.remote.filter = state.read(cx).value().to_string();
                    cx.notify();
                }
            },
        );
        app._subscriptions.push(sub);

        // Settings inputs persist on change.
        let sub = cx.subscribe_in(
            &app.settings_author_name,
            window,
            |this, state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.prefs.git_author_name = state.read(cx).value().to_string();
                    let _ = prefs::save_prefs(&this.prefs);
                }
            },
        );
        app._subscriptions.push(sub);
        let sub = cx.subscribe_in(
            &app.settings_author_email,
            window,
            |this, state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.prefs.git_author_email = state.read(cx).value().to_string();
                    let _ = prefs::save_prefs(&this.prefs);
                }
            },
        );
        app._subscriptions.push(sub);
        let sub = cx.subscribe_in(
            &app.settings_branch,
            window,
            |this, state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = state.read(cx).value().to_string();
                    if !value.trim().is_empty() {
                        this.prefs.default_branch = value.trim().to_string();
                        let _ = prefs::save_prefs(&this.prefs);
                    }
                }
            },
        );
        app._subscriptions.push(sub);

        // Model editor inputs update the selected model configuration.
        let sub = cx.subscribe_in(
            &app.settings_model_name,
            window,
            |this, state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = state.read(cx).value().to_string();
                    this.set_model_field(ModelField::Name, value, cx);
                }
            },
        );
        app._subscriptions.push(sub);
        let sub = cx.subscribe_in(
            &app.settings_model_provider,
            window,
            |this, state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = state.read(cx).value().to_string();
                    this.set_model_field(ModelField::Provider, value, cx);
                }
            },
        );
        app._subscriptions.push(sub);
        let sub = cx.subscribe_in(
            &app.settings_model_base_url,
            window,
            |this, state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = state.read(cx).value().to_string();
                    this.set_model_field(ModelField::BaseUrl, value, cx);
                }
            },
        );
        app._subscriptions.push(sub);
        let sub = cx.subscribe_in(
            &app.settings_model_api_key,
            window,
            |this, state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = state.read(cx).value().to_string();
                    this.set_model_field(ModelField::ApiKey, value, cx);
                }
            },
        );
        app._subscriptions.push(sub);
        let sub = cx.subscribe_in(
            &app.settings_model_model,
            window,
            |this, state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = state.read(cx).value().to_string();
                    this.set_model_field(ModelField::Model, value, cx);
                }
            },
        );
        app._subscriptions.push(sub);

        // Remote host filter.
        let sub = cx.subscribe_in(
            &app.normal_search,
            window,
            |this, state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = state.read(cx).value().to_string();
                    if this.screen == Screen::Normal {
                        // In normal mode the search box is only a settings finder.
                        let _ = value;
                    } else if this.dev_tab == DevTab::Remote {
                        this.remote.filter = value;
                        cx.notify();
                    }
                }
            },
        );
        app._subscriptions.push(sub);

        // 上次退出时留在输入框里、没发出去的草稿：放回输入框（光标落到末尾，
        // 接着写就行）。和切换对话时的草稿恢复走同一条路（`set_value`）。
        if !initial_draft.is_empty() {
            let caret = super::chat::draft_caret_position(&initial_draft);
            app.ws.ai_input.update(cx, |state, cx| {
                state.set_value(initial_draft.clone(), window, cx);
                if let Some(caret) = caret {
                    state.set_cursor_position(caret, window, cx);
                }
            });
        }
        // 输入框每次内容变化（打字 / 发送清空 / 换对话）都把当前对话的草稿记进
        // `chat_drafts` 并去抖写 `drafts.json`，重启后还在。
        let sub = cx.observe(&app.ws.ai_input, |this, _input, cx| {
            this.note_composer_draft(cx);
        });
        app._subscriptions.push(sub);

        // 窗口尺寸：拖窗口时只更新内存里的 prefs，去抖后写回 prefs.json；重启按它开窗。
        let sub = cx.observe_window_bounds(window, |this, window, cx| {
            this.remember_window_size(window, cx);
        });
        app._subscriptions.push(sub);

        // Startup lands on the latest chat conversation, so put keyboard focus on
        // the composer right away: the caret is visible and Enter sends at once.
        if app.screen == Screen::Developer {
            app.focus_chat_input(window, cx);
        }

        // Closing the window while a conversation is still executing must be
        // confirmed first (see `request_close_confirm`): returning `false`
        // from this hook keeps the window open.
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            !weak
                .update(cx, |this, cx| this.request_close_confirm(window, cx))
                .unwrap_or(false)
        });

        app
    }

    /// 窗口尺寸变了（拖窗口 / 缩放）：把宽高记进内存里的 `prefs`，去抖后才写
    /// `prefs.json`。拖窗口时这个回调每帧都来，所以这里不做 IO；尺寸小于窗口最小
    /// 尺寸的（最小化 / 收起过程中的中间态）直接忽略。
    pub(crate) fn remember_window_size(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let bounds = window.bounds();
        let w = f32::from(bounds.size.width);
        let h = f32::from(bounds.size.height);
        if w < MAIN_WINDOW_MIN_W || h < MAIN_WINDOW_MIN_H {
            return;
        }
        if (w - self.prefs.window_w).abs() < 1.0 && (h - self.prefs.window_h).abs() < 1.0 {
            return;
        }
        self.prefs.window_w = w;
        self.prefs.window_h = h;
        self.window_size_dirty = true;
        if self.window_size_save_active {
            return;
        }
        self.window_size_save_active = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(WINDOW_SIZE_DEBOUNCE_MS))
                .await;
            let _ = this.update(cx, |this, _| {
                this.window_size_save_active = false;
                this.flush_window_size();
            });
        })
        .detach();
    }

    /// 把记住的主窗口尺寸写回 `prefs.json`（有改动才写）。写失败保持 dirty，
    /// 下次改动 / 退出时再试。
    pub(crate) fn flush_window_size(&mut self) {
        if !self.window_size_dirty {
            return;
        }
        self.window_size_dirty = false;
        if let Err(err) = prefs::save_prefs(&self.prefs) {
            self.window_size_dirty = true;
            eprintln!(
                "{}",
                crate::trf!(
                    "aiapp: 保存窗口尺寸失败：{err}",
                    "aiapp: failed to save the window size: {err}",
                    err = err
                )
            );
        }
    }

    /// Re-apply every placeholder that depends on the UI language.
    pub(crate) fn refresh_placeholders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        macro_rules! placeholder {
            ($entity:expr, $zh:literal, $en:literal) => {
                $entity.update(cx, |state, cx| {
                    state.set_placeholder(crate::ui::i18n::tr($zh, $en), window, cx)
                });
            };
        }
        // 终端每个会话都有自己的输入框：逐个换占位文案。
        for session in &self.ws.term_sessions {
            placeholder!(
                session.input,
                "输入命令后回车，例如 aiapp dev",
                "Type a command and press Enter, e.g. aiapp dev"
            );
        }
        placeholder!(
            self.ws.ai_input,
            "描述需求或修改内容…",
            "Describe your request or changes…"
        );
        placeholder!(
            self.chat_other_input,
            "输入其他要求或补充说明…",
            "Enter other requirements or notes…"
        );
        placeholder!(self.chat_edit_input, "编辑这条消息…", "Edit this message…");
        placeholder!(self.chat_search_input, "搜索对话内容", "Search chat content");
        placeholder!(
            self.chat_find_input,
            "在当前对话中查找",
            "Find in this chat"
        );
        placeholder!(
            self.project_memory_input,
            "记录这个项目的约定、术语或偏好，会随对话一起提供给模型…",
            "Notes, conventions and preferences for this project, sent to the model with every chat…"
        );
        placeholder!(
            self.global_memory_input,
            "记录对所有项目都适用的约定、术语或偏好，会随对话一起提供给模型…",
            "Notes, conventions and preferences for every project, sent to the model with every chat…"
        );
        placeholder!(
            self.open_dir_input,
            "/path/to/project 或 ~/projects/demo",
            "/path/to/project or ~/projects/demo"
        );
        placeholder!(self.normal_search, "搜索设置 ⌘K", "Search settings ⌘K");
        placeholder!(
            self.normal_prompt,
            "描述你想做的应用，例如：一个客户跟进表",
            "Describe the app you want, e.g. a customer follow-up table"
        );
        placeholder!(self.remote.filter_input, "搜索主机", "Search hosts");
        placeholder!(
            self.project_color_input,
            "#RRGGBB，回车应用",
            "#RRGGBB, press Enter"
        );
        placeholder!(
            self.remote.term_input,
            "输入远程命令后回车",
            "Type a remote command and press Enter"
        );
        placeholder!(self.remote.password, "SSH 登录密码", "SSH login password");
        placeholder!(self.settings_model_name, "例如 DeepSeek", "e.g. DeepSeek");
        placeholder!(
            self.settings_model_provider,
            "OpenAI 兼容",
            "OpenAI compatible"
        );
        placeholder!(
            self.settings_agent_name,
            "例如 代码审查员",
            "e.g. Code reviewer"
        );
        placeholder!(
            self.settings_agent_desc,
            "一句话说明它会做什么",
            "One line on what it does"
        );
        placeholder!(
            self.settings_agent_prompt,
            "追加在内置系统提示之后的说明（模型型智能体）",
            "Extra instructions appended to the built-in system prompt (model agents)"
        );
        placeholder!(
            self.settings_agent_workdir,
            "留空 = 当前项目根目录",
            "Empty = the project root"
        );
        placeholder!(
            self.settings_agent_env,
            "每行一个 KEY=VALUE",
            "One KEY=VALUE per line"
        );
    }

    /// Switching between normal and developer mode takes effect immediately
    /// and does not show a confirmation dialog.
    pub(crate) fn request_developer_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_mode(UiMode::Developer, window, cx);
    }

    pub(crate) fn cancel_modal(&mut self, cx: &mut Context<Self>) {
        self.modal = Modal::None;
        cx.notify();
    }

    pub(crate) fn confirm_developer_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_mode(UiMode::Developer, window, cx);
    }

    pub(crate) fn apply_pref_save(&mut self) {
        let _ = prefs::save_prefs(&self.prefs);
    }

    pub(crate) fn set_screen(&mut self, screen: Screen, cx: &mut Context<Self>) {
        self.screen = screen;
        cx.notify();
    }
}
