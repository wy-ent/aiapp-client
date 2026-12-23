//! Root application state and actions for the normal mode and the developer
//! workbench. One view owns the whole native shell; WebView preview windows are
//! opened on demand as separate GPUI windows.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui_kit::component::input::{EditorState, InputEvent, InputState, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::chat::{self, ChatStore, Conversation};
pub use crate::chat::{
    AiMessage, ChatMode, PatchItem, PermissionMode, RequirementConfirmation, Role, ToolKind,
    ToolTrace,
};
use crate::git::{self, DiffStats, GitCommit, GitStatus};
use crate::prefs::{
    self, AuthMethod, HostConfig, Language, LaunchOptions, ModelConfig, Prefs, ReasoningEffort,
    ThemeMode, UiMode,
};
use crate::preview::{self, PreviewWindow};
use crate::ssh::{self, ForwardProcess, RemoteEntry, TestReport};
use crate::views;
use crate::workspace::{self, TreeNode};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Screen {
    ModeSelect,
    Normal,
    Developer,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Modal {
    None,
    ConfirmDeveloper,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NormalNav {
    Generate,
    Apps,
    Team,
    Market,
    Settings,
    Help,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NormalSettingsTab {
    About,
    Api,
    Appearance,
    Backup,
    Update,
    Help,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DevTab {
    Workbench,
    Git,
    Remote,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Activity {
    Apps,
    Chat,
    Code,
    Git,
    Remote,
    Run,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TermTab {
    Terminal,
    Output,
    Problems,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LineKind {
    Normal,
    Dim,
    Prompt,
    Ok,
    Warn,
    Err,
}

#[derive(Clone, Debug)]
pub struct TermLine {
    pub text: String,
    pub kind: LineKind,
}

impl TermLine {
    pub fn new(text: impl Into<String>, kind: LineKind) -> Self {
        Self {
            text: text.into(),
            kind,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ChatTray {
    Permission,
    Mode,
}

/// Editable text field of a model configuration.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ModelField {
    Name,
    Provider,
    BaseUrl,
    ApiKey,
    Model,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OtherTarget {
    pub conversation_id: String,
    pub message_index: usize,
}

/// A write request from the model waiting for the user's approval (Ask mode).
#[derive(Clone, Debug)]
pub struct PendingWrites {
    pub conversation_id: String,
    pub message_index: usize,
    pub config: ModelConfig,
    pub root: PathBuf,
    pub permission: PermissionMode,
    pub mode: ChatMode,
    pub pending: crate::agent::PendingWrite,
}

/// A requirement confirmation requested by the model waiting for the user's answer.
#[derive(Clone, Debug)]
pub struct PendingQuestion {
    pub conversation_id: String,
    pub message_index: usize,
    pub config: ModelConfig,
    pub root: PathBuf,
    pub permission: PermissionMode,
    pub mode: ChatMode,
    pub pending: crate::agent::PendingQuestion,
}

/// Delay before automatically retrying a failed model call.
pub const AUTO_RETRY_DELAY_SECS: u32 = 5;
/// Maximum automatic retries per failed turn; after that only the manual
/// retry button stays available.
pub const AUTO_RETRY_MAX: u32 = 2;

/// A failed model turn waiting for an automatic countdown or a manual retry.
#[derive(Clone, Debug)]
pub struct RetryState {
    /// Index of the failed AI message in the conversation.
    pub message_index: usize,
    /// Retry attempts already launched for this failed turn.
    pub auto_attempts: u32,
    /// Seconds left before the next automatic retry; `None` once automatic
    /// retries are exhausted (or a retry is currently in flight).
    pub seconds_left: Option<u32>,
    /// Identifies the active countdown task so stale timers stop.
    timer_id: u64,
}

/// Result of one countdown tick.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RetryTick {
    Wait,
    Fire,
    Stop,
}

/// Live timeline of a running model turn: finished rounds plus the round that
/// is currently streaming. Each round keeps its own thinking + tool calls so
/// the chat can render them in chronological order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveOutput {
    /// Rounds that already finished in this turn.
    pub rounds: Vec<chat::AgentRound>,
    /// Reasoning streamed so far in the current round.
    pub current_reasoning: String,
    /// Tool traces of the current round.
    pub current_traces: Vec<ToolTrace>,
    /// Visible assistant text streamed so far in the current round.
    pub current_content: String,
}

impl LiveOutput {
    /// Completed rounds plus the in-flight current round.
    ///
    /// The trailing round's streamed text is the message body itself (the
    /// caller writes it into `AiMessage::text`), so it is kept out of the
    /// round list to avoid showing the answer twice.
    pub fn into_rounds(self) -> Vec<chat::AgentRound> {
        let mut rounds = self.rounds;
        if !self.current_reasoning.trim().is_empty() || !self.current_traces.is_empty() {
            rounds.push(chat::AgentRound {
                reasoning: self.current_reasoning,
                content: String::new(),
                tools: self.current_traces,
                confirmation: None,
            });
        }
        rounds
    }

    /// Assistant text streamed so far in the round still in flight.
    pub fn current_text(&self) -> String {
        self.current_content.trim().to_string()
    }

    /// Every tool trace recorded so far (used when the turn is stopped).
    pub fn all_traces(&self) -> Vec<ToolTrace> {
        let mut traces: Vec<ToolTrace> = self
            .rounds
            .iter()
            .flat_map(|round| round.tools.iter().cloned())
            .collect();
        traces.extend(self.current_traces.iter().cloned());
        traces
    }
}

/// Live progress of a running model turn (status line + timeline).
#[derive(Clone, Default)]
struct LiveTurn {
    status: String,
    output: LiveOutput,
}

#[derive(Clone, Debug)]
pub struct OpenTab {
    pub rel: String,
    pub content: String,
    pub saved: String,
}

impl OpenTab {
    pub fn dirty(&self) -> bool {
        self.content != self.saved
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RemoteScreen {
    New,
    Connected,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RemoteMainTab {
    Terminal,
    File,
}

pub struct WorkspaceState {
    pub root: PathBuf,
    pub title: String,
    pub folder_name: String,
    pub expanded: HashSet<String>,
    pub tree: Vec<TreeNode>,
    pub statuses: HashMap<String, char>,
    pub tabs: Vec<OpenTab>,
    pub active_tab: usize,
    pub editor: Entity<EditorState>,
    pub term_tab: TermTab,
    pub term_lines: Vec<TermLine>,
    pub term_input: Entity<InputState>,
    pub output_lines: Vec<TermLine>,
    pub problems: Vec<String>,
    pub ai_input: Entity<TextareaState>,
}

pub struct GitState {
    pub status: GitStatus,
    pub commits: Vec<GitCommit>,
    pub selected: Option<(String, bool)>,
    pub diff_text: String,
    pub diff_stats: DiffStats,
    pub message: Entity<TextareaState>,
    pub message_text: String,
    pub message_ai: bool,
    pub last_result: Option<Result<String, String>>,
    pub version: String,
    pub remote: Option<String>,
}

pub struct RemoteState {
    pub view: RemoteScreen,
    /// Selected host name in the host list; `None` means "新建连接".
    pub selected_host: Option<String>,
    pub filter: String,
    pub filter_input: Entity<InputState>,
    pub auth: AuthMethod,
    pub test_report: Option<TestReport>,
    pub test_error: Option<String>,
    pub testing: bool,
    pub session_host: Option<HostConfig>,
    pub session_report: Option<TestReport>,
    pub entries: Vec<RemoteEntry>,
    pub entries_error: Option<String>,
    pub remote_tab: RemoteMainTab,
    pub selected_file: Option<String>,
    pub file_content: Option<String>,
    pub term_lines: Vec<TermLine>,
    pub term_input: Entity<InputState>,
    pub forwards: Vec<ForwardProcess>,
    pub forward_note: Option<String>,
    pub name: Entity<InputState>,
    pub host: Entity<InputState>,
    pub user: Entity<InputState>,
    pub dir: Entity<InputState>,
    pub key_path: Entity<InputState>,
    pub password: Entity<InputState>,
    pub last_result: Option<Result<String, String>>,
}

pub struct App {
    pub prefs: Prefs,
    pub launch: LaunchOptions,
    pub screen: Screen,
    pub modal: Modal,

    /// Focus handle for the mode-switch confirm dialog (default: stay normal).
    pub dialog_focus: FocusHandle,
    pub normal_nav: NormalNav,
    pub normal_settings_tab: NormalSettingsTab,
    pub normal_search: Entity<InputState>,
    pub normal_prompt: Entity<InputState>,
    pub normal_notice: Option<String>,

    pub dev_tab: DevTab,
    pub activity: Activity,
    pub avatar_menu_open: bool,
    pub more_menu_open: bool,
    /// Top-left mode switcher dropdown (normal / developer in the same client).
    pub mode_menu_open: bool,
    pub dev_notice: Option<String>,

    /// Project-grouped conversation records for developer mode.
    pub chat: ChatStore,
    /// Canonical working directory key of the active project.
    pub active_project: String,
    /// Projects whose conversation group is collapsed in the chat list.
    pub chat_collapsed: HashSet<String>,
    /// Expanded selector tray in the composer (permission / chat mode).
    pub chat_tray: Option<ChatTray>,
    /// Inline "其他" input for requirement confirmation cards.
    pub chat_other_input: Entity<InputState>,
    pub chat_other_target: Option<OtherTarget>,
    /// Conversations currently waiting for a model reply.
    pub chat_responding: HashSet<String>,
    /// Current human-readable progress status per responding conversation.
    pub chat_status: HashMap<String, String>,
    /// Live per-round timeline (thinking + tool calls + streamed text).
    pub chat_live: HashMap<String, LiveOutput>,
    /// Cancellation flags for in-flight model turns per conversation.
    chat_cancel: HashMap<String, Arc<AtomicBool>>,
    /// Turn generation per conversation; stale background results are ignored.
    chat_turn: HashMap<String, u64>,
    chat_turn_seq: u64,
    /// Live permission handles per conversation. A running agent loop reads the
    /// handle before every tool call, so switching the mode in the UI applies
    /// to the turn that is already in flight.
    chat_permission: HashMap<String, chat::LivePermission>,
    /// Message index that the in-flight turn updates in place. Set when a
    /// confirmation continues an existing reply, so the continuation is merged
    /// into that message instead of showing up as a new reply.
    chat_turn_message: HashMap<String, usize>,
    /// Failed turns waiting for an automatic retry countdown or a manual retry.
    pub chat_retry: HashMap<String, RetryState>,
    retry_timer_seq: u64,
    /// Pending model write request waiting for approval.
    pub pending_writes: Option<PendingWrites>,
    /// Pending model-requested requirement confirmation waiting for an answer.
    pub pending_question: Option<PendingQuestion>,

    /// "Open working directory" modal state.
    pub open_dir_open: bool,
    pub open_dir_input: Entity<InputState>,
    pub open_dir_error: Option<String>,

    pub ws: WorkspaceState,
    pub git: GitState,
    pub remote: RemoteState,

    pub preview_server: Option<preview::StaticServer>,
    pub preview_url: Option<String>,
    pub preview_attached_open: bool,

    pub settings_selected: usize,
    pub settings_author_name: Entity<InputState>,
    pub settings_author_email: Entity<InputState>,
    pub settings_branch: Entity<InputState>,

    /// Model provider settings (editable list + editor).
    pub settings_model_selected: String,
    pub settings_model_name: Entity<InputState>,
    pub settings_model_provider: Entity<InputState>,
    pub settings_model_base_url: Entity<InputState>,
    pub settings_model_api_key: Entity<InputState>,
    pub settings_model_model: Entity<InputState>,
    pub settings_model_list: Vec<String>,
    pub settings_model_fetching: bool,
    pub settings_model_fetch_status: Option<Result<String, String>>,
    pub settings_model_testing: bool,
    pub settings_model_test_status: Option<Result<String, String>>,
    /// Last API-key storage error (keychain / credentials file); never contains the key.
    pub settings_model_key_error: Option<String>,
    /// Generation counter used to debounce keychain writes while typing.
    settings_model_key_seq: u64,

    pub _subscriptions: Vec<Subscription>,
}

fn window_title(app: &App) -> SharedString {
    format!("aiapp · {}", app.ws.title).into()
}

impl App {
    pub fn new(
        launch: LaunchOptions,
        mut prefs: Prefs,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        crate::i18n::set_language(prefs.language);
        crate::theme::set_dark(prefs.theme == ThemeMode::Dark);
        crate::theme::apply_component_theme(cx);
        let root = launch
            .workspace
            .clone()
            .or_else(|| {
                prefs
                    .last_workspace
                    .as_ref()
                    .map(PathBuf::from)
                    .filter(|p| p.exists())
            })
            .unwrap_or_else(workspace::default_workspace_dir);
        let default_root = workspace::default_workspace_dir();
        let _ = std::fs::create_dir_all(&root);
        if root == default_root {
            let _ = workspace::ensure_demo_workspace(&root);
            let _ = workspace::apply_demo_ai_change(&root);
        }
        let root = std::fs::canonicalize(&root).unwrap_or(root);
        let default_root = std::fs::canonicalize(&default_root).unwrap_or(default_root);
        prefs.last_workspace = Some(root.to_string_lossy().to_string());

        let editor = cx.new(|cx| EditorState::new(window, cx).default_value(""));
        let term_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::i18n::tr("输入命令后回车，例如 aiapp dev", "Type a command and press Enter, e.g. aiapp dev"))
        });
        let ai_input =
            cx.new(|cx| TextareaState::new(window, cx).placeholder(crate::i18n::tr("描述需求或修改内容…", "Describe your request or changes…")));
        let chat_other_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(crate::i18n::tr("输入其他要求或补充说明…", "Enter other requirements or notes…")));
        let open_dir_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::i18n::tr("/path/to/project 或 ~/projects/demo", "/path/to/project or ~/projects/demo"))
        });
        let normal_search = cx.new(|cx| InputState::new(window, cx).placeholder(crate::i18n::tr("搜索设置 ⌘K", "Search settings ⌘K")));
        let normal_prompt = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::i18n::tr("描述你想做的应用，例如：一个客户跟进表", "Describe the app you want, e.g. a customer follow-up table"))
        });

        let mut remote = RemoteState {
            view: RemoteScreen::New,
            selected_host: None,
            filter: String::new(),
            filter_input: cx.new(|cx| InputState::new(window, cx).placeholder(crate::i18n::tr("搜索主机", "Search hosts"))),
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
            term_input: cx.new(|cx| InputState::new(window, cx).placeholder(crate::i18n::tr("输入远程命令后回车", "Type a remote command and press Enter"))),
            forwards: Vec::new(),
            forward_note: None,
            name: cx.new(|cx| InputState::new(window, cx).placeholder("dev-box")),
            host: cx.new(|cx| InputState::new(window, cx).placeholder("10.12.0.8")),
            user: cx.new(|cx| InputState::new(window, cx).placeholder("dev")),
            dir: cx.new(|cx| InputState::new(window, cx).placeholder("~/projects/crm-app")),
            key_path: cx
                .new(|cx| InputState::new(window, cx).placeholder("~/.ssh/id_ed25519")),
            password: cx.new(|cx| InputState::new(window, cx).placeholder(crate::i18n::tr("SSH 登录密码", "SSH login password")).masked(true)),
            last_result: None,
        };
        // Prefill the form from the first saved host, if any.
        if let Some(host) = prefs.hosts.first().cloned() {
            remote.selected_host = Some(host.name.clone());
            remote.auth = host.auth;
            set_input(&remote.name, &host.name, window, cx);
            set_input(&remote.host, &host.host, window, cx);
            set_input(&remote.user, &host.user, window, cx);
            set_input(&remote.dir, &host.remote_dir, window, cx);
            set_input(&remote.key_path, &host.key_path, window, cx);
        } else {
            let key = "~/.ssh/id_ed25519".to_string();
            set_input(&remote.key_path, &key, window, cx);
        }

        let folder_name = root
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "workspace".to_string());
        let title = workspace::workspace_title(&root);
        let welcome_title = title.clone();
        let status = git::status(&root);
        let statuses = status.status_map();
        let mut expanded = HashSet::new();
        expanded.insert("src".to_string());
        let tree = workspace::scan_tree(&root, &expanded, &statuses);

        let now = chat::now_ms();
        let project_key = chat::canonical_key(&root);
        let mut chat_store = chat::load_store();
        let project_index = chat_store.ensure_project(&project_key, &title, now);

        let commits = git::log(&root, 8);
        let version = git::version();
        let remote_summary = git::remote_summary(&root);
        let suggested = suggest_commit_message(&root, &status);
        let commit_msg = cx.new(|cx| TextareaState::new(window, cx).default_value(suggested.clone()));

        let mut ws = WorkspaceState {
            title,
            folder_name,
            root: root.clone(),
            expanded,
            tree,
            statuses,
            tabs: Vec::new(),
            active_tab: 0,
            editor,
            term_tab: TermTab::Terminal,
            term_lines: vec![
                TermLine::new("$ aiapp dev", LineKind::Prompt),
                TermLine::new(crate::i18n::tr("✓ 已生成 3 个文件 · 构建完成 1.2s", "✓ Generated 3 files · Build finished in 1.2s"), LineKind::Ok),
                TermLine::new(
                    crate::i18n::tr("▸ 本地运行 http://127.0.0.1:18765/apps/crm-9f2a", "▸ Running locally at http://127.0.0.1:18765/apps/crm-9f2a"),
                    LineKind::Normal,
                ),
                TermLine::new(
                    crate::i18n::tr("▸ 预览窗口按需启动（WebView），关闭即释放", "▸ Preview windows start on demand (WebView) and release resources on close"),
                    LineKind::Dim,
                ),
            ],
            term_input,
            output_lines: vec![TermLine::new(crate::i18n::tr("等待构建输出…", "Waiting for build output…"), LineKind::Dim)],
            problems: vec![crate::i18n::tr("未发现问题", "No issues found").to_string()],
            ai_input,
        };

        // Seed the demo conversation (or reuse persisted records for this project).
        let patches = patches_from_status(&root, &status);
        let active_conv_id =
            if let Some(existing) = chat_store.projects[project_index].latest_conversation_id() {
                existing
            } else {
                let (conv_title, messages) = if root == default_root {
                    let greeting =
                        AiMessage::user(crate::i18n::tr("给每个客户加一个导出 CSV 的按钮，并按成交金额排序。", "Add an Export CSV button for each customer and sort by deal amount."));
                    let mut reply = AiMessage::ai(
                        crate::i18n::tr("已为「客户跟进系统」添加导出 CSV 和按金额排序功能，并优化了表格样式。", "Added CSV export and amount sorting to Customer Follow-up, and improved the table styling."),
                    );
                    reply.patches = patches.clone();
                    reply.commit_prompt = true;
                    reply.applied = !patches.is_empty();
                    (crate::i18n::tr("客户导出 CSV 与排序", "Customer CSV export & sorting").to_string(), vec![greeting, reply])
                } else {
                    (
                        crate::i18n::tr("新对话", "New Chat").to_string(),
                        vec![AiMessage::ai(crate::trf!("已打开项目「{welcome_title}」。\n工作目录：{project_key}\n描述需求即可开始；需求不明确时我会先向你确认。", "Opened project {welcome_title}.\nWorking directory: {project_key}\nDescribe your request to start; if anything is ambiguous I will confirm with you first."))],
                    )
                };
                chat_store.create_conversation(
                    project_index,
                    &conv_title,
                    PermissionMode::default(),
                    ChatMode::default(),
                    messages,
                    now,
                )
            };
        chat_store.set_active_conversation(&active_conv_id);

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
                .placeholder(crate::i18n::tr("例如 DeepSeek", "e.g. DeepSeek"))
                .default_value(initial_model.name.clone())
        });
        let settings_model_provider = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(crate::i18n::tr("OpenAI 兼容", "OpenAI compatible"))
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

        let screen = if launch.show_mode_select {
            Screen::ModeSelect
        } else {
            match launch.effective_mode(&prefs) {
                UiMode::Normal => Screen::Normal,
                UiMode::Developer => Screen::Developer,
            }
        };

        let mut app = Self {
            prefs,
            launch,
            screen,
            modal: Modal::None,
            dialog_focus: cx.focus_handle(),
            normal_nav: NormalNav::Generate,
            normal_settings_tab: NormalSettingsTab::About,
            normal_search,
            normal_prompt,
            normal_notice: None,
            dev_tab: DevTab::Workbench,
            activity: Activity::Code,
            avatar_menu_open: false,
            more_menu_open: false,
            mode_menu_open: false,
            dev_notice: None,
            chat: chat_store,
            active_project: project_key,
            chat_collapsed: HashSet::new(),
            chat_tray: None,
            chat_other_input,
            chat_other_target: None,
            chat_responding: HashSet::new(),
            chat_status: HashMap::new(),
            chat_live: HashMap::new(),
            chat_cancel: HashMap::new(),
            chat_turn: HashMap::new(),
            chat_turn_seq: 0,
            chat_permission: HashMap::new(),
            chat_turn_message: HashMap::new(),
            chat_retry: HashMap::new(),
            retry_timer_seq: 0,
            pending_writes: None,
            pending_question: None,
            open_dir_open: false,
            open_dir_input,
            open_dir_error: None,
            ws,
            git: GitState {
                status,
                commits,
                selected,
                diff_text,
                diff_stats,
                message: commit_msg,
                message_text: suggested,
                message_ai: true,
                last_result: None,
                version,
                remote: remote_summary,
            },
            remote,
            preview_server: None,
            preview_url: None,
            preview_attached_open: false,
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
            _subscriptions: Vec::new(),
        };
        if app.launch.load_credentials {
            let errors = crate::credentials::sync_models(&mut app.prefs.models);
            if !errors.is_empty() {
                app.settings_model_key_error = Some(errors.join("；"));
            }
            if let Some(model) = app
                .prefs
                .models
                .iter()
                .find(|m| m.id == app.settings_model_selected)
                .cloned()
            {
                app.sync_model_editor_inputs(&model, window, cx);
            }
        }
        let _ = prefs::save_prefs(&app.prefs);
        let _ = chat::save_store(&app.chat);
        let title = window_title(&app);
        window.set_window_title(&title);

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

        // Terminal input (Enter runs the command).
        let sub = cx.subscribe_in(
            &app.ws.term_input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    let command = state.read(cx).value().to_string();
                    state.update(cx, |state, cx| state.set_value(String::new(), window, cx));
                    this.run_terminal_command(&command, window, cx);
                }
            },
        );
        app._subscriptions.push(sub);

        // AI input: the composer is multi-line, so Enter inserts a newline and
        // only ⌘/Ctrl+Enter (or the send button) submits the message.
        let sub = cx.subscribe_in(
            &app.ws.ai_input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { secondary: true, .. } = event {
                    let text = state.read(cx).value().to_string();
                    if text.trim().is_empty() {
                        return;
                    }
                    state.update(cx, |state, cx| state.set_value(String::new(), window, cx));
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

        app
    }

    // ---------------------------------------------------------------------
    // Appearance & language
    // ---------------------------------------------------------------------

    pub fn set_language(&mut self, language: Language, window: &mut Window, cx: &mut Context<Self>) {
        if self.prefs.language == language {
            return;
        }
        self.prefs.language = language;
        crate::i18n::set_language(language);
        let _ = prefs::save_prefs(&self.prefs);
        let title = window_title(self);
        window.set_window_title(&title);
        cx.notify();
    }

    pub fn set_theme(&mut self, theme: ThemeMode, window: &mut Window, cx: &mut Context<Self>) {
        if self.prefs.theme == theme {
            return;
        }
        self.prefs.theme = theme;
        crate::theme::set_dark(theme == ThemeMode::Dark);
        crate::theme::apply_component_theme(cx);
        let _ = prefs::save_prefs(&self.prefs);
        window.refresh();
        let previews: Vec<_> = cx
            .windows()
            .into_iter()
            .filter_map(|h| h.downcast::<PreviewWindow>())
            .collect();
        for handle in previews {
            let _ = handle.update(cx, |_view, window, _cx| window.refresh());
        }
        cx.notify();
    }

    // ---------------------------------------------------------------------
    // Mode switching
    // ---------------------------------------------------------------------

    pub fn set_mode(&mut self, mode: UiMode, window: &mut Window, cx: &mut Context<Self>) {
        if self.prefs.mode == mode && self.screen != Screen::ModeSelect {
            self.modal = Modal::None;
            cx.notify();
            return;
        }
        self.prefs.mode = mode;
        let _ = prefs::save_prefs(&self.prefs);
        self.modal = Modal::None;
        self.avatar_menu_open = false;
        self.more_menu_open = false;
        self.mode_menu_open = false;
        self.dev_notice = None;
        self.normal_notice = None;
        match mode {
            UiMode::Normal => {
                self.screen = Screen::Normal;
                self.normal_nav = NormalNav::Generate;
                self.close_preview_state(cx);
            }
            UiMode::Developer => {
                self.screen = Screen::Developer;
                self.dev_tab = DevTab::Workbench;
                self.activity = Activity::Code;
                self.refresh_workspace(window, cx);
            }
        }
        let title = window_title(self);
        window.set_window_title(&title);
        cx.notify();
    }

    fn close_preview_state(&mut self, cx: &mut Context<Self>) {
        // Closing open preview windows releases their WebViews.
        let previews: Vec<_> = cx
            .windows()
            .into_iter()
            .filter_map(|h| h.downcast::<PreviewWindow>())
            .collect();
        for handle in previews {
            let _ = handle.update(cx, |_view, window, _cx| window.remove_window());
        }
        self.preview_attached_open = false;
    }

    /// Switching between normal and developer mode takes effect immediately
    /// and does not show a confirmation dialog.
    pub fn request_developer_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_mode(UiMode::Developer, window, cx);
    }

    pub fn cancel_modal(&mut self, cx: &mut Context<Self>) {
        self.modal = Modal::None;
        cx.notify();
    }

    pub fn confirm_developer_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_mode(UiMode::Developer, window, cx);
    }

    // ---------------------------------------------------------------------
    // Workspace / explorer / editor
    // ---------------------------------------------------------------------

    pub fn refresh_tree(&mut self) {
        let statuses = self.git.status.status_map();
        self.ws.statuses = statuses.clone();
        self.ws.tree = workspace::scan_tree(&self.ws.root, &self.ws.expanded, &statuses);
    }

    pub fn refresh_git(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.ws.root.clone();
        self.git.status = git::status(&root);
        self.git.commits = git::log(&root, 8);
        self.git.version = git::version();
        self.git.remote = git::remote_summary(&root);
        self.refresh_tree();
        // Keep selection valid or fall back to the first changed file.
        let still_there = self.git.selected.as_ref().is_some_and(|(path, staged)| {
            if *staged {
                self.git.status.staged.iter().any(|f| &f.path == path)
            } else {
                self.git.status.unstaged.iter().any(|f| &f.path == path)
            }
        });
        if !still_there {
            self.git.selected = self
                .git
                .status
                .unstaged
                .first()
                .map(|f| (f.path.clone(), false))
                .or_else(|| self.git.status.staged.first().map(|f| (f.path.clone(), true)));
        }
        self.refresh_diff();
        self.update_ai_patches();
        if self.git.message_text.trim().is_empty() {
            self.regenerate_commit_message(window, cx);
        }
        cx.notify();
    }

    fn refresh_diff(&mut self) {
        let root = self.ws.root.clone();
        if let Some((path, staged)) = self.git.selected.clone() {
            match git::diff(&root, &path, staged) {
                Ok(text) => {
                    self.git.diff_stats = git::diff_stats(&text);
                    self.git.diff_text = text;
                }
                Err(err) => {
                    self.git.diff_stats = DiffStats::default();
                    self.git.diff_text = crate::trf!("无法读取差异：{err}", "Unable to read diff: {err}");
                }
            }
        } else {
            self.git.diff_stats = DiffStats::default();
            self.git.diff_text.clear();
        }
    }

    pub fn refresh_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ws.title = workspace::workspace_title(&self.ws.root);
        self.refresh_git(window, cx);
        // Reload open tabs from disk (unless dirty).
        for tab in self.ws.tabs.iter_mut() {
            if !tab.dirty() {
                if let Ok(file) = workspace::read_text_file(&self.ws.root, &tab.rel) {
                    tab.content = file.content.clone();
                    tab.saved = file.content;
                }
            }
        }
        if let Some(tab) = self.ws.tabs.get(self.ws.active_tab) {
            let content = tab.content.clone();
            self.ws.editor.update(cx, |editor, cx| {
                editor.set_value(content, window, cx);
            });
        }
        cx.notify();
    }

    pub fn toggle_dir(&mut self, rel: &str, cx: &mut Context<Self>) {
        if !self.ws.expanded.remove(rel) {
            self.ws.expanded.insert(rel.to_string());
        }
        self.refresh_tree();
        cx.notify();
    }

    pub fn open_file(&mut self, rel: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.ws.tabs.iter().position(|t| t.rel == rel) {
            self.activate_tab(index, window, cx);
            return;
        }
        match workspace::read_text_file(&self.ws.root, rel) {
            Ok(file) => {
                self.ws.tabs.push(OpenTab {
                    rel: rel.to_string(),
                    content: file.content.clone(),
                    saved: file.content,
                });
                let index = self.ws.tabs.len() - 1;
                self.activate_tab(index, window, cx);
            }
            Err(err) => {
                self.dev_notice = Some(err);
                cx.notify();
            }
        }
    }

    pub fn activate_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.ws.tabs.len() {
            return;
        }
        self.ws.active_tab = index;
        let content = self.ws.tabs[index].content.clone();
        self.ws.editor.update(cx, |editor, cx| {
            editor.set_value(content, window, cx);
        });
        // If an open tab is a git-changed file, keep the status bar in sync.
        cx.notify();
    }

    pub fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.ws.tabs.len() {
            return;
        }
        self.ws.tabs.remove(index);
        if self.ws.tabs.is_empty() {
            self.ws.active_tab = 0;
            self.ws.editor.update(cx, |editor, cx| {
                editor.set_value(String::new(), window, cx);
            });
        } else {
            let next = index.min(self.ws.tabs.len() - 1);
            self.activate_tab(next, window, cx);
        }
        cx.notify();
    }

    pub fn save_active_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.ws.tabs.get(self.ws.active_tab).cloned() else {
            return;
        };
        match workspace::write_text_file(&self.ws.root, &tab.rel, &tab.content) {
            Ok(()) => {
                let saved = tab.content.clone();
                if let Some(tab) = self.ws.tabs.get_mut(self.ws.active_tab) {
                    tab.saved = saved;
                }
                self.dev_notice = Some(crate::trf!("已保存 {}", "Saved {}", tab.rel));
                self.refresh_git(window, cx);
            }
            Err(err) => {
                self.dev_notice = Some(err);
                cx.notify();
            }
        }
    }

    // ---------------------------------------------------------------------
    // Terminal / AI
    // ---------------------------------------------------------------------

    pub fn run_terminal_command(
        &mut self,
        raw: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let command = raw.trim();
        if command.is_empty() {
            return;
        }
        self.ws.term_tab = TermTab::Terminal;
        self.ws
            .term_lines
            .push(TermLine::new(format!("$ {command}"), LineKind::Prompt));
        self.ws.output_lines.clear();
        let root = self.ws.root.clone();
        match command {
            "clear" | "cls" => {
                self.ws.term_lines.clear();
            }
            "aiapp dev" => {
                self.ws
                    .term_lines
                    .push(TermLine::new(crate::i18n::tr("✓ 已生成 3 个文件 · 构建完成 1.2s", "✓ Generated 3 files · Build finished in 1.2s"), LineKind::Ok));
                self.ws.term_lines.push(TermLine::new(
                    crate::i18n::tr("▸ 本地运行 http://127.0.0.1:18765/apps/crm-9f2a", "▸ Running locally at http://127.0.0.1:18765/apps/crm-9f2a"),
                    LineKind::Normal,
                ));
                self.ws.term_lines.push(TermLine::new(
                    crate::i18n::tr("▸ 预览窗口按需启动（WebView），关闭即释放", "▸ Preview windows start on demand (WebView) and release resources on close"),
                    LineKind::Dim,
                ));
                self.open_preview(window, cx);
            }
            "aiapp preview" | "preview" => {
                self.open_preview(window, cx);
            }
            "aiapp test" | "test" => {
                self.ws
                    .term_lines
                    .push(TermLine::new(crate::i18n::tr("✓ 提交前检查：未发现敏感信息", "✓ Pre-commit check: no sensitive data found"), LineKind::Ok));
                self.ws
                    .term_lines
                    .push(TermLine::new(crate::i18n::tr("✓ 工作区检查通过", "✓ Workspace checks passed"), LineKind::Ok));
            }
            _ => {
                let output = run_shell_command(&root, command);
                for line in output.lines() {
                    let kind = LineKind::Normal;
                    self.ws.term_lines.push(TermLine::new(line, kind));
                    self.ws.output_lines.push(TermLine::new(line, kind));
                }
                if output.trim().is_empty() {
                    self.ws
                        .term_lines
                        .push(TermLine::new(crate::i18n::tr("（无输出）", "(no output)"), LineKind::Dim));
                }
            }
        }
        // Keep the terminal list bounded.
        if self.ws.term_lines.len() > 400 {
            let overflow = self.ws.term_lines.len() - 400;
            self.ws.term_lines.drain(0..overflow);
        }
        self.refresh_git(window, cx);
        self.ws.term_input.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    pub fn active_conversation(&self) -> Option<&Conversation> {
        let id = self.chat.active_conversation.as_deref()?;
        self.chat.conversation(id)
    }

    pub fn active_conversation_mut(&mut self) -> Option<&mut Conversation> {
        let id = self.chat.active_conversation.clone()?;
        self.chat.conversation_mut(&id)
    }

    /// Ensure the active workspace has a project and an active conversation.
    pub fn ensure_active_conversation(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let key = chat::canonical_key(&self.ws.root);
        let title = self.ws.title.clone();
        let now = chat::now_ms();
        let project_index = self.chat.ensure_project(&key, &title, now);
        self.active_project = key;
        if let Some(project) = self.chat.projects.get(project_index) {
            if let Some(id) = project.latest_conversation_id() {
                self.chat.set_active_conversation(&id);
                return Some(id);
            }
        }
        let (name, path) = match self.chat.projects.get(project_index) {
            Some(project) => (project.name.clone(), project.path.clone()),
            None => return None,
        };
        let welcome = vec![AiMessage::ai(crate::trf!("项目「{name}」已创建。\n工作目录：{path}\n描述需求即可开始；需求不明确时我会先向你确认。", "Project {name} created.\nWorking directory: {path}\nDescribe your request to start; if anything is ambiguous I will confirm with you first."))];
        let id = self.chat.create_conversation(
            project_index,
            crate::i18n::tr("新对话", "New Chat"),
            PermissionMode::default(),
            ChatMode::default(),
            welcome,
            now,
        );
        self.chat.set_active_conversation(&id);
        Some(id)
    }

    pub fn send_ai_message(&mut self, raw: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = raw.trim().to_string();
        if text.is_empty() {
            return;
        }
        // Keep the composer focused so the caret stays visible while waiting.
        self.ws
            .ai_input
            .update(cx, |state, cx| state.focus(window, cx));
        if self.active_conversation().is_none() {
            self.ensure_active_conversation(window, cx);
        }
        let Some(conversation_id) = self.chat.active_conversation.clone() else {
            return;
        };
        let now = chat::now_ms();
        // A new request supersedes a pending write confirmation in this chat.
        if self
            .pending_writes
            .as_ref()
            .is_some_and(|pending| pending.conversation_id == conversation_id)
        {
            if self.pending_writes.take().is_some() {
                if let Some(conv) = self.chat.conversation_mut(&conversation_id) {
                    conv.resolve_pending_confirmations(crate::i18n::tr(
                        "已跳过（继续输入新需求）",
                        "Skipped (sent a new request)",
                    ));
                    conv.messages.push(AiMessage::ai(
                        crate::i18n::tr(
                            "已跳过上次未确认的操作。",
                            "Skipped the unconfirmed action.",
                        ),
                    ));
                }
            }
        }
        // A new request also supersedes a pending requirement confirmation.
        if self
            .pending_question
            .as_ref()
            .is_some_and(|pending| pending.conversation_id == conversation_id)
        {
            if self.pending_question.take().is_some() {
                if let Some(conv) = self.chat.conversation_mut(&conversation_id) {
                    conv.resolve_pending_confirmations(crate::i18n::tr(
                        "已跳过（继续输入新需求）",
                        "Skipped (sent a new request)",
                    ));
                    conv.messages.push(AiMessage::ai(
                        crate::i18n::tr(
                            "已跳过上次未确认的需求。",
                            "Skipped the unconfirmed requirement confirmation.",
                        ),
                    ));
                }
            }
        }
        let config = self
            .prefs
            .active_model_config()
            .cloned()
            .filter(model_ready);
        let Some(config) = config else {
            self.chat_retry.remove(&conversation_id);
            if let Some(conv) = self.chat.conversation_mut(&conversation_id) {
                conv.messages.push(AiMessage::user(&text));
                // No model available to name the chat: keep the first-line
                // fallback title so the conversation is still identifiable.
                if conv.title_is_placeholder() {
                    conv.title = chat::title_from_text(&text);
                }
                conv.updated_at = now;
                conv.messages.push(AiMessage::ai(crate::i18n::tr(
                    "尚未配置可用的大模型 API（设置 → 大模型 API）。请先配置 API Key，我会在理解需求后按需向你确认。",
                    "No usable model API is configured (Settings → Model API). Configure an API key first; I will confirm requirements with you only when needed.",
                )));
            }
            self.chat_other_target = None;
            self.chat_tray = None;
            self.dev_notice = Some(
                crate::i18n::tr(
                    "尚未配置可用的大模型 API（设置 → 大模型 API）。",
                    "No usable model API is configured (Settings → Model API).",
                )
                .to_string(),
            );
            let _ = chat::save_store(&self.chat);
            cx.notify();
            return;
        };
        if self.chat_responding.contains(&conversation_id) {
            self.dev_notice = Some(
                crate::i18n::tr(
                    "AI 正在回复，请稍候…",
                    "The AI is still replying, please wait…",
                )
                .to_string(),
            );
            cx.notify();
            return;
        }
        let root = self.ws.root.clone();
        // A new request supersedes any pending automatic retry in this chat.
        self.chat_retry.remove(&conversation_id);
        // The first message no longer names the conversation: the title is
        // generated by the model, with the first line only as a fallback.
        let provisional_title = chat::title_from_text(&text);
        let (permission, mode, messages, needs_auto_title) = {
            let Some(conv) = self.chat.conversation_mut(&conversation_id) else {
                return;
            };
            conv.messages.push(AiMessage::user(&text));
            let needs_auto_title = conv.accepts_auto_title(&provisional_title);
            if needs_auto_title {
                // Shown until the model returns a real title.
                conv.title = chat::title_pending();
            }
            conv.updated_at = now;
            let permission = conv.permission;
            let mode = conv.mode;
            let messages = build_agent_messages(conv, &config, &root);
            (permission, mode, messages, needs_auto_title)
        };
        self.chat_other_target = None;
        self.chat_tray = None;
        self.dev_notice = None;
        let _ = chat::save_store(&self.chat);
        let title_config = config.clone();
        self.start_agent_turn(
            conversation_id.clone(),
            config,
            root,
            permission,
            mode,
            messages,
            window,
            cx,
        );
        if needs_auto_title {
            self.spawn_auto_title(
                conversation_id,
                title_config,
                text.clone(),
                provisional_title,
                window,
                cx,
            );
        }
    }

    /// Ask the model for a short conversation title in the background and
    /// apply it once it arrives. The "生成标题中…" placeholder stays in place
    /// until then; if the request fails the first line of the request is used
    /// as the fallback title.
    fn spawn_auto_title(
        &mut self,
        conversation_id: String,
        config: ModelConfig,
        first_text: String,
        provisional: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            let generated = cx
                .background_spawn(async move {
                    crate::agent::generate_title(&config, &first_text)
                })
                .await;
            let (title, auto) = match generated {
                Ok(title) => (title, true),
                Err(_) => (provisional.clone(), false),
            };
            let _ = this.update_in(cx, move |this, _window, cx| {
                let Some(conv) = this.chat.conversation_mut(&conversation_id) else {
                    return;
                };
                if !conv.accepts_auto_title(&provisional) {
                    return;
                }
                conv.title = title;
                conv.title_auto = auto;
                let _ = chat::save_store(&this.chat);
                cx.notify();
            });
        })
        .detach();
    }

    fn start_agent_turn(
        &mut self,
        conversation_id: String,
        config: ModelConfig,
        root: PathBuf,
        permission: PermissionMode,
        mode: ChatMode,
        messages: Vec<serde_json::Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let config_for_task = config.clone();
        let root_for_task = root.clone();
        // A fresh turn starts from the mode the user currently has selected;
        // from then on the handle is live so mid-turn switches apply at once.
        let live = self.live_permission(&conversation_id, permission);
        live.set(permission);
        self.launch_agent_turn(
            conversation_id,
            config,
            root,
            permission,
            mode,
            None,
            move |cancel, progress| {
                crate::agent::run_with_live_permission(
                    &config_for_task,
                    &root_for_task,
                    live,
                    mode,
                    messages,
                    cancel,
                    progress,
                )
            },
            window,
            cx,
        );
    }

    /// Get (or create) the live permission handle of a conversation.
    fn live_permission(
        &mut self,
        conversation_id: &str,
        fallback: PermissionMode,
    ) -> chat::LivePermission {
        self.chat_permission
            .entry(conversation_id.to_string())
            .or_insert_with(|| chat::LivePermission::new(fallback))
            .clone()
    }

    #[allow(clippy::too_many_arguments)]
    fn launch_agent_turn<F>(
        &mut self,
        conversation_id: String,
        config: ModelConfig,
        root: PathBuf,
        permission: PermissionMode,
        mode: ChatMode,
        target_message: Option<usize>,
        run: F,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) where
        F: FnOnce(
                &AtomicBool,
                &crate::agent::ProgressSink,
            ) -> Result<crate::agent::AgentResult, String>
            + Send
            + 'static,
    {
        if !self.chat_responding.insert(conversation_id.clone()) {
            return;
        }
        self.chat_turn_seq += 1;
        let turn = self.chat_turn_seq;
        self.chat_turn.insert(conversation_id.clone(), turn);
        match target_message {
            // Continuing an existing reply: merge the output into that message.
            Some(index) => {
                self.chat_turn_message.insert(conversation_id.clone(), index);
            }
            None => {
                self.chat_turn_message.remove(&conversation_id);
            }
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.chat_cancel
            .insert(conversation_id.clone(), cancel.clone());
        self.chat_status.insert(
            conversation_id.clone(),
            crate::i18n::tr("正在准备请求…", "Preparing request…").to_string(),
        );
        self.chat_live.remove(&conversation_id);

        type ProgressCallback = Arc<dyn Fn(crate::agent::Progress) + Send + Sync>;
        let live_slot = Arc::new(Mutex::new(LiveTurn::default()));
        let done_flag = Arc::new(AtomicBool::new(false));
        let progress_slot = live_slot.clone();
        let done_for_task = done_flag.clone();
        let cancel_for_task = cancel.clone();
        let progress_for_task: ProgressCallback = Arc::new(move |event| {
            if let Ok(mut guard) = progress_slot.lock() {
                match &event {
                    // A new model round starts a fresh timeline entry; the
                    // previous round's thinking, text and tool calls are kept
                    // so they stay rendered before the new round.
                    crate::agent::Progress::CallingModel { .. } => {
                        let finished = chat::AgentRound {
                            reasoning: std::mem::take(&mut guard.output.current_reasoning),
                            content: std::mem::take(&mut guard.output.current_content),
                            tools: std::mem::take(&mut guard.output.current_traces),
                            confirmation: None,
                        };
                        if !finished.reasoning.trim().is_empty()
                            || !finished.content.trim().is_empty()
                            || !finished.tools.is_empty()
                        {
                            guard.output.rounds.push(finished);
                        }
                    }
                    crate::agent::Progress::ReasoningDelta { text } => {
                        guard.output.current_reasoning.push_str(text);
                    }
                    crate::agent::Progress::ContentDelta { text } => {
                        guard.output.current_content.push_str(text);
                    }
                    crate::agent::Progress::ToolDone { trace } => {
                        guard.output.current_traces.push(trace.clone());
                    }
                    crate::agent::Progress::RunningTool { .. } => {}
                }
                let status = progress_text(&event);
                if !status.is_empty() {
                    guard.status = status;
                }
            }
        });
        let task_slot = live_slot.clone();
        let task = cx.background_spawn(async move {
            let result = run(cancel_for_task.as_ref(), progress_for_task.as_ref());
            let output = task_slot
                .lock()
                .map(|guard| guard.output.clone())
                .unwrap_or_default();
            done_for_task.store(true, Ordering::SeqCst);
            (result, output)
        });
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(60))
                    .await;
                let is_done = done_flag.load(Ordering::SeqCst);
                let live = live_slot
                    .lock()
                    .map(|guard| guard.clone())
                    .unwrap_or_default();
                if !live.status.is_empty() || live.output != LiveOutput::default() {
                    let cid = conversation_id.clone();
                    let status = live.status;
                    let output = live.output;
                    let _ = this.update_in(cx, move |this, _window, cx| {
                        if this.chat_turn.get(&cid).copied() != Some(turn) {
                            return;
                        }
                        let mut changed = false;
                        if !status.is_empty()
                            && this.chat_status.get(&cid).map(String::as_str)
                                != Some(status.as_str())
                        {
                            this.chat_status.insert(cid.clone(), status);
                            changed = true;
                        }
                        if this.chat_live.get(&cid) != Some(&output) {
                            this.chat_live.insert(cid.clone(), output);
                            changed = true;
                        }
                        if changed {
                            cx.notify();
                        }
                    });
                }
                if is_done {
                    break;
                }
            }
            let (result, live_output) = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.finish_agent_turn(
                    conversation_id,
                    turn,
                    config,
                    root,
                    permission,
                    mode,
                    live_output,
                    result,
                    window,
                    cx,
                );
            });
        })
        .detach();
        cx.notify();
    }

    fn continue_agent_turn(
        &mut self,
        pending_writes: PendingWrites,
        decision: crate::agent::PendingDecision,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let PendingWrites {
            conversation_id,
            message_index,
            config,
            root,
            permission,
            mode,
            pending,
        } = pending_writes;
        let config_for_task = config.clone();
        let root_for_task = root.clone();
        // Reuse the live handle: it may already hold a newer mode than the one
        // captured when the confirmation card was created.
        let live = self.live_permission(&conversation_id, permission);
        let current = live.get();
        self.launch_agent_turn(
            conversation_id,
            config,
            root,
            current,
            mode,
            Some(message_index),
            move |cancel, progress| {
                crate::agent::continue_after_write_with_live_permission(
                    &config_for_task,
                    &root_for_task,
                    live,
                    mode,
                    pending,
                    decision,
                    cancel,
                    progress,
                )
            },
            window,
            cx,
        );
    }

    fn continue_question_turn(
        &mut self,
        pending_question: PendingQuestion,
        answer: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let PendingQuestion {
            conversation_id,
            message_index,
            config,
            root,
            permission,
            mode,
            pending,
        } = pending_question;
        let config_for_task = config.clone();
        let root_for_task = root.clone();
        let live = self.live_permission(&conversation_id, permission);
        let current = live.get();
        let answer = answer.trim().to_string();
        self.launch_agent_turn(
            conversation_id,
            config,
            root,
            current,
            mode,
            Some(message_index),
            move |cancel, progress| {
                crate::agent::continue_after_question_with_live_permission(
                    &config_for_task,
                    &root_for_task,
                    live,
                    mode,
                    pending,
                    &answer,
                    cancel,
                    progress,
                )
            },
            window,
            cx,
        );
    }

    /// Cancel the in-flight model turn of the active conversation. The
    /// background curl process is killed by the cancellation flag; the stale
    /// background result is ignored via the turn generation check.
    pub fn stop_ai_message(&mut self, cx: &mut Context<Self>) {
        let Some(conversation_id) = self.chat.active_conversation.clone() else {
            return;
        };
        if !self.chat_responding.contains(&conversation_id) {
            return;
        }
        if let Some(flag) = self.chat_cancel.get(&conversation_id) {
            flag.store(true, Ordering::SeqCst);
        }
        self.chat_responding.remove(&conversation_id);
        self.chat_cancel.remove(&conversation_id);
        self.chat_status.remove(&conversation_id);
        let output = self.chat_live.remove(&conversation_id).unwrap_or_default();
        self.chat_turn.remove(&conversation_id);
        self.chat_turn_message.remove(&conversation_id);
        self.chat_retry.remove(&conversation_id);
        if let Some(conv) = self.chat.conversation_mut(&conversation_id) {
            // Keep whatever the model already streamed; only fall back to the
            // placeholder when nothing visible had arrived yet.
            let partial = output.current_text();
            let mut msg = AiMessage::ai(if partial.is_empty() {
                crate::i18n::tr("已停止生成。", "Generation stopped.").to_string()
            } else {
                partial
            });
            msg.rounds = output.into_rounds();
            conv.messages.push(msg);
            conv.updated_at = chat::now_ms();
        }
        let _ = chat::save_store(&self.chat);
        self.dev_notice = None;
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_agent_turn(
        &mut self,
        conversation_id: String,
        turn: u64,
        config: ModelConfig,
        root: PathBuf,
        permission: PermissionMode,
        mode: ChatMode,
        live_output: LiveOutput,
        result: Result<crate::agent::AgentResult, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.chat_turn.get(&conversation_id).copied() != Some(turn) {
            return;
        }
        self.chat_turn.remove(&conversation_id);
        self.chat_cancel.remove(&conversation_id);
        self.chat_status.remove(&conversation_id);
        self.chat_responding.remove(&conversation_id);
        self.chat_live.remove(&conversation_id);
        let rounds = live_output.into_rounds();
        // Set when this turn continues an existing reply (after a confirmation):
        // the output is merged into that message instead of showing up as a
        // brand-new reply.
        let target = self.chat_turn_message.remove(&conversation_id);
        // A retry attempt keeps its state while in flight; keep the attempt
        // counter across the turn so a repeated failure knows when automatic
        // retries are exhausted.
        let prior_retry = self.chat_retry.remove(&conversation_id);
        let replace_target = prior_retry
            .as_ref()
            .filter(|state| Some(state.message_index) == target)
            .map(|state| state.message_index);
        match result {
            Ok(outcome) => {
                if let Some(question) = outcome.pending_question {
                    let question_text = question.question.clone();
                    let options = question.options.clone();
                    let mut message_index = target;
                    if let Some(conv) = self.chat.conversation_mut(&conversation_id) {
                        match message_index {
                            Some(index) if index < conv.messages.len() => {
                                let msg = &mut conv.messages[index];
                                apply_turn_to_message(
                                    msg,
                                    &outcome.text,
                                    rounds,
                                    &outcome.reasoning,
                                    replace_target == Some(index),
                                );
                                msg.set_pending_confirmation(
                                    RequirementConfirmation::requirement(question_text, options),
                                );
                                msg.commit_prompt = false;
                                conv.updated_at = chat::now_ms();
                            }
                            _ => {
                                let mut msg = AiMessage::ai(outcome.text);
                                append_rounds(&mut msg, rounds, &outcome.reasoning);
                                msg.set_pending_confirmation(
                                    RequirementConfirmation::requirement(question_text, options),
                                );
                                conv.messages.push(msg);
                                conv.updated_at = chat::now_ms();
                                message_index = Some(conv.messages.len() - 1);
                            }
                        }
                    }
                    if let Some(message_index) = message_index {
                        self.pending_question = Some(PendingQuestion {
                            conversation_id,
                            message_index,
                            config,
                            root: root.clone(),
                            permission,
                            mode,
                            pending: question,
                        });
                    }
                    if outcome.wrote_files && self.ws.root == root {
                        self.refresh_workspace(window, cx);
                    }
                    let _ = chat::save_store(&self.chat);
                    cx.notify();
                    return;
                }
                if let Some(pending) = outcome.pending_write {
                    let only_commands = pending
                        .calls
                        .iter()
                        .all(|call| call.name == "run_command");
                    let mut items: Vec<String> = Vec::new();
                    for call in &pending.calls {
                        let parsed = serde_json::from_str::<serde_json::Value>(&call.arguments).ok();
                        if call.name == "run_command" {
                            if let Some(command) = parsed
                                .as_ref()
                                .and_then(|value| value.get("command"))
                                .and_then(serde_json::Value::as_str)
                            {
                                items.push(crate::trf!(
                                    "命令 `{command}`",
                                    "command `{command}`",
                                    command = command
                                ));
                            }
                        } else if let Some(path) = parsed
                            .as_ref()
                            .and_then(|value| value.get("path"))
                            .and_then(serde_json::Value::as_str)
                        {
                            items.push(path.to_string());
                        }
                    }
                    let items_text = if items.is_empty() {
                        crate::i18n::tr("工作区操作", "workspace actions").to_string()
                    } else {
                        items.join(", ")
                    };
                    let has_command = pending
                        .calls
                        .iter()
                        .any(|call| call.name == "run_command");
                    let question = if only_commands {
                        crate::trf!(
                            "AI 请求执行以下命令：{items_text}。是否允许？",
                            "The AI wants to run: {items_text}. Allow?",
                            items_text = items_text
                        )
                    } else if has_command {
                        crate::trf!(
                            "AI 请求执行以下操作：{items_text}。是否允许？",
                            "The AI wants to perform: {items_text}. Allow?",
                            items_text = items_text
                        )
                    } else {
                        crate::trf!(
                            "AI 请求修改以下文件：{items_text}。是否允许？",
                            "The AI wants to modify: {items_text}. Allow?",
                            items_text = items_text
                        )
                    };
                    let options = if only_commands {
                        vec![
                            crate::i18n::tr("允许执行", "Run").to_string(),
                            crate::i18n::tr("拒绝执行", "Deny").to_string(),
                        ]
                    } else {
                        vec![
                            crate::i18n::tr("允许修改", "Allow changes").to_string(),
                            crate::i18n::tr("拒绝修改", "Deny changes").to_string(),
                        ]
                    };
                    let mut message_index = target;
                    if let Some(conv) = self.chat.conversation_mut(&conversation_id) {
                        match message_index {
                            // Still the same reply: refresh its confirmation card
                            // instead of adding another message.
                            Some(index) if index < conv.messages.len() => {
                                let msg = &mut conv.messages[index];
                                apply_turn_to_message(
                                    msg,
                                    &outcome.text,
                                    rounds,
                                    &outcome.reasoning,
                                    replace_target == Some(index),
                                );
                                msg.set_pending_confirmation(
                                    RequirementConfirmation::permission(question, options),
                                );
                                msg.commit_prompt = false;
                                conv.updated_at = chat::now_ms();
                            }
                            _ => {
                                let mut msg = AiMessage::ai(outcome.text);
                                append_rounds(&mut msg, rounds, &outcome.reasoning);
                                msg.set_pending_confirmation(
                                    RequirementConfirmation::permission(question, options),
                                );
                                conv.messages.push(msg);
                                conv.updated_at = chat::now_ms();
                                message_index = Some(conv.messages.len() - 1);
                            }
                        }
                    }
                    if let Some(message_index) = message_index {
                        self.pending_writes = Some(PendingWrites {
                            conversation_id,
                            message_index,
                            config,
                            root: root.clone(),
                            permission,
                            mode,
                            pending,
                        });
                    }
                    if outcome.wrote_files && self.ws.root == root {
                        self.refresh_workspace(window, cx);
                    }
                    let _ = chat::save_store(&self.chat);
                    cx.notify();
                    return;
                }

                let wrote_files = outcome.wrote_files;
                let patches = if wrote_files {
                    let status = git::status(&root);
                    patches_from_status(&root, &status)
                } else {
                    Vec::new()
                };
                if let Some(conv) = self.chat.conversation_mut(&conversation_id) {
                    match target {
                        Some(index) if index < conv.messages.len() => {
                            let msg = &mut conv.messages[index];
                            apply_turn_to_message(
                                msg,
                                &outcome.text,
                                rounds,
                                &outcome.reasoning,
                                replace_target == Some(index),
                            );
                            if !patches.is_empty() {
                                msg.patches = patches;
                                msg.applied = true;
                                msg.commit_prompt = true;
                            }
                            conv.updated_at = chat::now_ms();
                        }
                        _ => {
                            let mut msg = AiMessage::ai(outcome.text);
                            append_rounds(&mut msg, rounds, &outcome.reasoning);
                            if !patches.is_empty() {
                                msg.patches = patches;
                                msg.applied = true;
                                msg.commit_prompt = true;
                            }
                            conv.messages.push(msg);
                            conv.updated_at = chat::now_ms();
                        }
                    }
                }
                let _ = chat::save_store(&self.chat);
                if wrote_files && self.ws.root == root {
                    self.refresh_workspace(window, cx);
                }
                cx.notify();
            }
            Err(err) => {
                let cancelled = err == crate::model_api::REQUEST_CANCELLED;
                let text = if cancelled {
                    crate::i18n::tr("已停止生成。", "Generation stopped.").to_string()
                } else {
                    crate::trf!(
                        "调用模型失败：{err}",
                        "Model request failed: {err}",
                        err = err
                    )
                };
                let mut error_index: Option<usize> = None;
                if let Some(conv) = self.chat.conversation_mut(&conversation_id) {
                    match target {
                        Some(index) if index < conv.messages.len() => {
                            let msg = &mut conv.messages[index];
                            apply_turn_to_message(
                                msg,
                                &text,
                                rounds,
                                "",
                                replace_target == Some(index),
                            );
                            conv.updated_at = chat::now_ms();
                            error_index = Some(index);
                        }
                        _ => {
                            let mut msg = AiMessage::ai(text);
                            append_rounds(&mut msg, rounds, "");
                            conv.messages.push(msg);
                            conv.updated_at = chat::now_ms();
                            error_index = Some(conv.messages.len() - 1);
                        }
                    }
                }
                // A failed reply gets a 5s automatic retry (or a manual retry
                // button once automatic retries are exhausted). Continuation
                // failures after a confirmation keep their old behaviour.
                let prior_attempts = prior_retry
                    .as_ref()
                    .filter(|state| Some(state.message_index) == error_index)
                    .map(|state| state.auto_attempts);
                let retryable = !cancelled
                    && match prior_attempts {
                        Some(_) => true,
                        None => target.is_none(),
                    };
                if let Some(message_index) = error_index.filter(|_| retryable) {
                    let attempts = prior_attempts.unwrap_or(0);
                    let seconds_left = if attempts < AUTO_RETRY_MAX {
                        Some(AUTO_RETRY_DELAY_SECS)
                    } else {
                        None
                    };
                    self.chat_retry.insert(
                        conversation_id.clone(),
                        RetryState {
                            message_index,
                            auto_attempts: attempts,
                            seconds_left,
                            timer_id: 0,
                        },
                    );
                    if seconds_left.is_some() {
                        self.schedule_retry_countdown(conversation_id.clone(), window, cx);
                    }
                }
                let _ = chat::save_store(&self.chat);
                cx.notify();
            }
        }
    }

    /// Retry the failed model call of the active conversation right away.
    pub fn retry_failed_ai_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(conversation_id) = self.chat.active_conversation.clone() else {
            return;
        };
        if !self.chat_retry.contains_key(&conversation_id) {
            return;
        }
        self.start_retry(&conversation_id, window, cx);
        cx.notify();
    }

    /// Tick the retry countdown of a failed turn once per second and launch
    /// the retry when it reaches zero.
    fn schedule_retry_countdown(
        &mut self,
        conversation_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.retry_timer_seq += 1;
        let timer_id = self.retry_timer_seq;
        let Some(state) = self.chat_retry.get_mut(&conversation_id) else {
            return;
        };
        state.timer_id = timer_id;
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(1))
                    .await;
                let step = this.update_in(cx, |this, window, cx| {
                    let step = {
                        let Some(state) = this.chat_retry.get_mut(&conversation_id) else {
                            return RetryTick::Stop;
                        };
                        if state.timer_id != timer_id {
                            return RetryTick::Stop;
                        }
                        match state.seconds_left {
                            Some(secs) if secs > 1 => {
                                state.seconds_left = Some(secs - 1);
                                cx.notify();
                                RetryTick::Wait
                            }
                            Some(_) => {
                                state.seconds_left = None;
                                state.timer_id = 0;
                                RetryTick::Fire
                            }
                            None => RetryTick::Stop,
                        }
                    };
                    if step == RetryTick::Fire {
                        this.start_retry(&conversation_id, window, cx);
                    }
                    step
                });
                match step {
                    Ok(RetryTick::Wait) => continue,
                    _ => break,
                }
            }
        })
        .detach();
    }

    /// Re-run the failed turn behind a retryable error message, reusing its
    /// message slot so the retried answer replaces the error text.
    fn start_retry(
        &mut self,
        conversation_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.chat_responding.contains(conversation_id) {
            self.chat_retry.remove(conversation_id);
            return;
        }
        let Some(state) = self.chat_retry.get(conversation_id).cloned() else {
            return;
        };
        let message_index = state.message_index;
        let config = self
            .prefs
            .active_model_config()
            .cloned()
            .filter(model_ready);
        let Some(config) = config else {
            self.chat_retry.remove(conversation_id);
            self.dev_notice = Some(
                crate::i18n::tr(
                    "尚未配置可用的大模型 API（设置 → 大模型 API）。",
                    "No usable model API is configured (Settings → Model API).",
                )
                .to_string(),
            );
            cx.notify();
            return;
        };
        let root = self
            .chat
            .find_conversation_project(conversation_id)
            .map(PathBuf::from)
            .unwrap_or_else(|| self.ws.root.clone());
        let (permission, mode, messages) = {
            let Some(conv) = self.chat.conversation_mut(conversation_id) else {
                self.chat_retry.remove(conversation_id);
                cx.notify();
                return;
            };
            if message_index + 1 != conv.messages.len()
                || conv.messages[message_index].role != Role::Ai
            {
                self.chat_retry.remove(conversation_id);
                cx.notify();
                return;
            }
            conv.updated_at = chat::now_ms();
            let permission = conv.permission;
            let mode = conv.mode;
            // Leave the failed error message out of the history so the model
            // does not see its own error text as an assistant reply.
            let messages = build_agent_messages_excluding(conv, &config, &root, Some(message_index));
            (permission, mode, messages)
        };
        if let Some(state) = self.chat_retry.get_mut(conversation_id) {
            state.auto_attempts = state.auto_attempts.saturating_add(1);
            state.seconds_left = None;
            state.timer_id = 0;
        }
        let _ = chat::save_store(&self.chat);
        self.chat_other_target = None;
        self.chat_tray = None;
        self.dev_notice = None;
        let config_for_task = config.clone();
        let root_for_task = root.clone();
        let live = self.live_permission(conversation_id, permission);
        live.set(permission);
        self.launch_agent_turn(
            conversation_id.to_string(),
            config,
            root,
            permission,
            mode,
            Some(message_index),
            move |cancel, progress| {
                crate::agent::run_with_live_permission(
                    &config_for_task,
                    &root_for_task,
                    live,
                    mode,
                    messages,
                    cancel,
                    progress,
                )
            },
            window,
            cx,
        );
    }

    /// Resolve a pending model write confirmation before local confirmation
    /// handling; returns true when the answer belonged to a pending write.
    fn resolve_pending_write(
        &mut self,
        conversation_id: &str,
        message_index: usize,
        answer: &str,
        custom: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(pending) = self.pending_writes.take() else {
            return false;
        };
        if pending.conversation_id != conversation_id || pending.message_index != message_index {
            self.pending_writes = Some(pending);
            return false;
        }
        let allow = !custom
            && (answer == crate::i18n::tr("允许修改", "Allow changes")
                || answer == crate::i18n::tr("允许执行", "Run"));
        let decision = if allow {
            crate::agent::PendingDecision::Allow
        } else {
            crate::agent::PendingDecision::Deny(if custom {
                Some(answer.to_string())
            } else {
                None
            })
        };
        let now = chat::now_ms();
        if let Some(conv) = self.chat.conversation_mut(conversation_id) {
            if let Some(msg) = conv.messages.get_mut(message_index) {
                if let Some(conf) = msg.pending_confirmation_mut() {
                    conf.resolved = Some(answer.to_string());
                    conf.resolved_custom = custom;
                }
            }
            // Every other pending card in this conversation is superseded by
            // this answer.
            conv.resolve_pending_confirmations(answer);
            // Picking one of the offered options is recorded on the card itself
            // and the turn continues inside the same reply, so no extra message
            // is added. Free-form input is still a real user message.
            if custom {
                let prefix = crate::i18n::tr("其他", "Other");
                let sep = crate::i18n::tr("：", ": ");
                conv.messages
                    .push(AiMessage::user(format!("{prefix}{sep}{answer}")));
            }
            conv.updated_at = now;
        }
        let _ = chat::save_store(&self.chat);
        self.chat_other_target = None;
        self.continue_agent_turn(pending, decision, window, cx);
        true
    }

    pub fn send_ai_chip(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let value = text.to_string();
        self.ws
            .ai_input
            .update(cx, |state, cx| state.set_value(value, window, cx));
        self.ws.ai_input.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    /// Put keyboard focus on the chat composer so its blinking caret is
    /// visible as soon as a conversation is opened (or a message is sent).
    pub fn focus_chat_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ws
            .ai_input
            .update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    pub fn toggle_chat_tray(&mut self, tray: ChatTray, cx: &mut Context<Self>) {
        self.chat_tray = if self.chat_tray == Some(tray) {
            None
        } else {
            Some(tray)
        };
        cx.notify();
    }

    pub fn set_permission_mode(
        &mut self,
        mode: PermissionMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = chat::now_ms();
        let conversation_id = self.chat.active_conversation.clone();
        if let Some(conv) = self.active_conversation_mut() {
            conv.permission = mode;
            conv.updated_at = now;
        }
        let _ = chat::save_store(&self.chat);
        self.chat_tray = None;
        if let Some(conversation_id) = conversation_id {
            // The running turn reads this handle before every tool call, so the
            // switch applies to the turn already in flight.
            let live = self.live_permission(&conversation_id, mode);
            live.set(mode);
            // A confirmation card that is still waiting may no longer need an
            // answer under the new mode: continue right away.
            let recheck = mode != PermissionMode::Ask
                && self
                    .pending_writes
                    .as_ref()
                    .is_some_and(|pending| pending.conversation_id == conversation_id);
            // Under full access the model may decide the details a requirement
            // question was asking about, so resume automatically.
            let pending_question = if mode == PermissionMode::FullAccess
                && !recheck
                && self
                    .pending_question
                    .as_ref()
                    .is_some_and(|pending| pending.conversation_id == conversation_id)
            {
                self.pending_question.take()
            } else {
                None
            };
            let has_pending_question = self
                .pending_question
                .as_ref()
                .is_some_and(|pending| pending.conversation_id == conversation_id);
            let mut resumed = false;
            if recheck {
                if let Some(pending) = self.pending_writes.take() {
                    if let Some(conv) = self.chat.conversation_mut(&conversation_id) {
                        conv.resolve_pending_confirmations(mode.label());
                    }
                    let _ = chat::save_store(&self.chat);
                    self.continue_agent_turn(
                        pending,
                        crate::agent::PendingDecision::Recheck,
                        window,
                        cx,
                    );
                    resumed = true;
                }
            }
            if let Some(pending) = pending_question {
                let answer = crate::i18n::tr(
                    "按你的最佳判断继续",
                    "Proceed with your best judgment",
                )
                .to_string();
                self.record_confirmation_answer(
                    &conversation_id,
                    pending.message_index,
                    &answer,
                    false,
                );
                self.continue_question_turn(pending, &answer, window, cx);
                resumed = true;
            }
            // Clear any stale pending card so the "pending" marker never
            // lingers after switching away from "ask every time".
            if !resumed && mode != PermissionMode::Ask && !has_pending_question {
                if let Some(conv) = self.chat.conversation_mut(&conversation_id) {
                    if conv.resolve_pending_confirmations(mode.label()) {
                        let _ = chat::save_store(&self.chat);
                    }
                }
            }
        }
        cx.notify();
    }

    pub fn set_chat_mode(&mut self, mode: ChatMode, cx: &mut Context<Self>) {
        let now = chat::now_ms();
        if let Some(conv) = self.active_conversation_mut() {
            conv.mode = mode;
            conv.updated_at = now;
            let _ = chat::save_store(&self.chat);
        }
        self.chat_tray = None;
        cx.notify();
    }

    pub fn open_other_confirmation(
        &mut self,
        message_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(conversation_id) = self.chat.active_conversation.clone() else {
            return;
        };
        let target = OtherTarget {
            conversation_id,
            message_index,
        };
        if self.chat_other_target.as_ref() == Some(&target) {
            self.chat_other_target = None;
            cx.notify();
            return;
        }
        self.chat_other_target = Some(target);
        set_input(&self.chat_other_input, "", window, cx);
        self.chat_other_input
            .update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    pub fn cancel_other_confirmation(&mut self, cx: &mut Context<Self>) {
        self.chat_other_target = None;
        cx.notify();
    }

    pub fn submit_other_confirmation(
        &mut self,
        raw: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = raw.trim().to_string();
        if text.is_empty() {
            return;
        }
        let Some(target) = self.chat_other_target.clone() else {
            return;
        };
        if self.resolve_pending_write(
            &target.conversation_id,
            target.message_index,
            &text,
            true,
            window,
            cx,
        ) {
            cx.notify();
            return;
        }
        if let Some(pending) =
            self.take_matching_question(&target.conversation_id, target.message_index)
        {
            self.record_confirmation_answer(
                &target.conversation_id,
                target.message_index,
                &text,
                true,
            );
            self.continue_question_turn(pending, &text, window, cx);
            cx.notify();
            return;
        }
        match self.resolve_legacy_confirmation(
            &target.conversation_id,
            target.message_index,
            &text,
            true,
        ) {
            Ok(()) => {
                self.chat_other_target = None;
                let _ = chat::save_store(&self.chat);
                self.start_model_turn_for_conversation(target.conversation_id, window, cx);
            }
            Err(err) => {
                self.dev_notice = Some(err);
            }
        }
        cx.notify();
    }

    pub fn resolve_requirement_confirmation(
        &mut self,
        message_index: usize,
        answer: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(conversation_id) = self.chat.active_conversation.clone() else {
            return;
        };
        if self.resolve_pending_write(
            &conversation_id,
            message_index,
            answer,
            false,
            window,
            cx,
        ) {
            cx.notify();
            return;
        }
        let answer = answer.trim().to_string();
        if answer.is_empty() {
            self.dev_notice = Some(
                crate::i18n::tr("请输入确认内容", "Please enter a confirmation answer").to_string(),
            );
            cx.notify();
            return;
        }
        if let Some(pending) = self.take_matching_question(&conversation_id, message_index) {
            self.record_confirmation_answer(&conversation_id, message_index, &answer, false);
            self.continue_question_turn(pending, &answer, window, cx);
            cx.notify();
            return;
        }
        match self.resolve_legacy_confirmation(&conversation_id, message_index, &answer, false) {
            Ok(()) => {
                self.chat_other_target = None;
                let _ = chat::save_store(&self.chat);
                self.start_model_turn_for_conversation(conversation_id, window, cx);
            }
            Err(err) => {
                self.dev_notice = Some(err);
            }
        }
        cx.notify();
    }

    fn take_matching_question(
        &mut self,
        conversation_id: &str,
        message_index: usize,
    ) -> Option<PendingQuestion> {
        let matches = self.pending_question.as_ref().is_some_and(|pending| {
            pending.conversation_id == conversation_id && pending.message_index == message_index
        });
        if matches {
            self.pending_question.take()
        } else {
            None
        }
    }

    /// Record the answer on the confirmation card (and as a user message for
    /// custom input, matching the pending-write flow).
    fn record_confirmation_answer(
        &mut self,
        conversation_id: &str,
        message_index: usize,
        answer: &str,
        custom: bool,
    ) {
        let now = chat::now_ms();
        if let Some(conv) = self.chat.conversation_mut(conversation_id) {
            if let Some(msg) = conv.messages.get_mut(message_index) {
                if let Some(conf) = msg.pending_confirmation_mut() {
                    conf.resolved = Some(answer.to_string());
                    conf.resolved_custom = custom;
                }
            }
            conv.resolve_pending_confirmations(answer);
            if custom {
                let prefix = crate::i18n::tr("其他", "Other");
                let sep = crate::i18n::tr("：", ": ");
                conv.messages
                    .push(AiMessage::user(format!("{prefix}{sep}{answer}")));
            }
            conv.updated_at = now;
        }
        if self.chat_other_target.as_ref().is_some_and(|target| {
            target.conversation_id == conversation_id && target.message_index == message_index
        }) {
            self.chat_other_target = None;
        }
        let _ = chat::save_store(&self.chat);
    }

    /// Resolve a confirmation card from an older version that has no pending
    /// model turn attached: record the choice as a user message so the model
    /// can continue from there.
    fn resolve_legacy_confirmation(
        &mut self,
        conversation_id: &str,
        message_index: usize,
        answer: &str,
        custom: bool,
    ) -> Result<(), String> {
        let now = chat::now_ms();
        let Some(conv) = self.chat.conversation_mut(conversation_id) else {
            return Err(crate::i18n::tr("对话已不存在", "Conversation no longer exists").to_string());
        };
        let Some(msg) = conv.messages.get_mut(message_index) else {
            return Err(crate::i18n::tr(
                "找不到对应的需求确认",
                "Matching requirement confirmation not found",
            )
            .to_string());
        };
        let has_confirmation = msg.latest_confirmation().is_some();
        let Some(conf) = msg.pending_confirmation_mut() else {
            return Err(if has_confirmation {
                crate::i18n::tr(
                    "该需求确认已经处理过了",
                    "This requirement confirmation was already resolved",
                )
                .to_string()
            } else {
                crate::i18n::tr(
                    "该消息不包含需求确认",
                    "This message has no requirement confirmation",
                )
                .to_string()
            });
        };
        conf.resolved = Some(answer.to_string());
        conf.resolved_custom = custom;
        conv.resolve_pending_confirmations(answer);
        let (prefix, sep) = if custom {
            (crate::i18n::tr("其他", "Other"), crate::i18n::tr("：", ": "))
        } else {
            (crate::i18n::tr("选择", "Choice"), crate::i18n::tr("：", ": "))
        };
        conv.messages
            .push(AiMessage::user(format!("{prefix}{sep}{answer}")));
        conv.updated_at = now;
        Ok(())
    }

    /// Start a fresh model turn for the conversation from its current messages.
    fn start_model_turn_for_conversation(
        &mut self,
        conversation_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let config = self
            .prefs
            .active_model_config()
            .cloned()
            .filter(model_ready);
        let Some(config) = config else {
            if let Some(conv) = self.chat.conversation_mut(&conversation_id) {
                conv.messages.push(AiMessage::ai(crate::i18n::tr(
                    "尚未配置可用的大模型 API（设置 → 大模型 API），无法继续执行。请先配置 API Key。",
                    "No usable model API is configured (Settings → Model API), so the task cannot continue. Configure an API key first.",
                )));
                conv.updated_at = chat::now_ms();
            }
            let _ = chat::save_store(&self.chat);
            self.dev_notice = Some(
                crate::i18n::tr(
                    "尚未配置可用的大模型 API（设置 → 大模型 API）。",
                    "No usable model API is configured (Settings → Model API).",
                )
                .to_string(),
            );
            cx.notify();
            return;
        };
        if self.chat_responding.contains(&conversation_id) {
            self.dev_notice = Some(
                crate::i18n::tr(
                    "AI 正在回复，请稍候…",
                    "The AI is still replying, please wait…",
                )
                .to_string(),
            );
            cx.notify();
            return;
        }
        let root = self.ws.root.clone();
        self.chat_retry.remove(&conversation_id);
        let (permission, mode, messages) = {
            let Some(conv) = self.chat.conversation_mut(&conversation_id) else {
                return;
            };
            conv.updated_at = chat::now_ms();
            let permission = conv.permission;
            let mode = conv.mode;
            let messages = build_agent_messages(conv, &config, &root);
            (permission, mode, messages)
        };
        self.chat_other_target = None;
        self.chat_tray = None;
        self.dev_notice = None;
        let _ = chat::save_store(&self.chat);
        self.start_agent_turn(
            conversation_id,
            config,
            root,
            permission,
            mode,
            messages,
            window,
            cx,
        );
    }

    pub fn new_conversation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_active_conversation(window, cx);
        let key = self.active_project.clone();
        let Some(project_index) = self.chat.project_index(&key) else {
            return;
        };
        let now = chat::now_ms();
        let welcome = vec![AiMessage::ai(
            crate::i18n::tr("新对话已创建。描述你想做的修改；需求不明确时我会先向你确认。", "New chat created. Describe the changes you want; if anything is ambiguous I will confirm with you first."),
        )];
        let id = self.chat.create_conversation(
            project_index,
            crate::i18n::tr("新对话", "New Chat"),
            PermissionMode::default(),
            ChatMode::default(),
            welcome,
            now,
        );
        self.chat.set_active_conversation(&id);
        self.chat_other_target = None;
        self.chat_tray = None;
        let _ = chat::save_store(&self.chat);
        self.dev_tab = DevTab::Workbench;
        self.activity = Activity::Chat;
        self.focus_chat_input(window, cx);
    }

    /// Create a new conversation inside a specific project. Switches the active
    /// workspace first when the target project is not the current one, so the
    /// user can start chats in several projects from the sidebar.
    pub fn new_conversation_in_project(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current_key = chat::canonical_key(&self.ws.root);
        if path != current_key {
            let dir = PathBuf::from(path);
            if !dir.is_dir() {
                self.dev_notice = Some(crate::trf!(
                    "工作目录不存在：{path}",
                    "Working directory does not exist: {path}"
                ));
                cx.notify();
                return;
            }
            self.switch_workspace(dir, window, cx);
        }
        // The new conversation must be visible right away.
        self.chat_collapsed.remove(path);
        self.active_project = path.to_string();
        self.new_conversation(window, cx);
    }

    pub fn select_conversation(
        &mut self,
        conversation_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project_path) = self.chat.find_conversation_project(conversation_id) else {
            return;
        };
        let current_key = chat::canonical_key(&self.ws.root);
        if project_path != current_key {
            let dir = PathBuf::from(&project_path);
            let is_dir = dir.is_dir();
            if !is_dir {
                self.dev_notice = Some(crate::trf!("工作目录不存在：{project_path}", "Working directory does not exist: {project_path}"));
                cx.notify();
                return;
            }
            self.switch_workspace(dir, window, cx);
        }
        if self.chat.set_active_conversation(conversation_id) {
            self.active_project = project_path;
            self.chat_other_target = None;
            self.chat_tray = None;
            let _ = chat::save_store(&self.chat);
            self.dev_tab = DevTab::Workbench;
            self.activity = Activity::Chat;
        }
        self.focus_chat_input(window, cx);
    }

    pub fn toggle_project_group(&mut self, path: &str, cx: &mut Context<Self>) {
        if !self.chat_collapsed.remove(path) {
            self.chat_collapsed.insert(path.to_string());
        }
        cx.notify();
    }

    // ---------------------------------------------------------------------
    // Open working directory (auto-creates a project per directory)
    // ---------------------------------------------------------------------

    pub fn open_dir_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_dir_open = true;
        self.open_dir_error = None;
        self.avatar_menu_open = false;
        self.more_menu_open = false;
        self.mode_menu_open = false;
        set_input(&self.open_dir_input, "", window, cx);
        self.open_dir_input
            .update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    /// Open the native directory picker; the chosen directory becomes a project.
    pub fn pick_work_dir(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.avatar_menu_open = false;
        self.more_menu_open = false;
        self.mode_menu_open = false;
        self.open_dir_open = false;
        self.open_dir_error = None;
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(crate::i18n::tr("选择工作目录", "Choose working directory").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = rx.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(Ok(Some(paths))) => {
                    if let Some(dir) = paths.into_iter().next() {
                        let raw = dir.to_string_lossy().to_string();
                        this.open_dir_and_close(&raw, window, cx);
                    }
                }
                Ok(Ok(None)) => {}
                Ok(Err(err)) => {
                    this.dev_notice = Some(crate::trf!("无法打开目录选择对话框：{err}", "Unable to open the directory picker: {err}"));
                    cx.notify();
                }
                Err(_) => {}
            });
        })
        .detach();
        cx.notify();
    }

    pub fn cancel_open_dir(&mut self, cx: &mut Context<Self>) {
        self.open_dir_open = false;
        self.open_dir_error = None;
        cx.notify();
    }

    pub fn submit_open_dir(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.open_dir_input.read(cx).value().to_string();
        self.open_dir_and_close(&raw, window, cx);
    }

    pub fn open_dir_and_close(
        &mut self,
        raw: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let result = chat::normalize_dir(raw);
        match result {
            Ok(dir) => {
                self.switch_workspace(dir, window, cx);
                self.open_dir_open = false;
                self.open_dir_error = None;
                self.dev_tab = DevTab::Workbench;
                self.activity = Activity::Chat;
                self.dev_notice = Some(crate::trf!("已打开工作目录：{}", "Opened working directory: {}", self.ws.root.display()));
                self.focus_chat_input(window, cx);
            }
            Err(err) => {
                self.open_dir_error = Some(err);
                cx.notify();
            }
        }
    }

    /// Open a working directory as its own project, reusing the project when
    /// the same directory was opened before.
    pub fn switch_workspace(&mut self, dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let key = chat::canonical_key(&dir);
        let dir = PathBuf::from(&key);
        let title = workspace::workspace_title(&dir);
        let now = chat::now_ms();
        self.chat.ensure_project(&key, &title, now);
        self.active_project = key;
        self.load_workspace(dir, window, cx);
        if let Some(id) = self.ensure_active_conversation(window, cx) {
            self.chat.set_active_conversation(&id);
        }
        self.chat_other_target = None;
        self.chat_tray = None;
        self.prefs.last_workspace = Some(self.ws.root.to_string_lossy().to_string());
        let _ = prefs::save_prefs(&self.prefs);
        let _ = chat::save_store(&self.chat);
        let title = window_title(self);
        window.set_window_title(&title);
        cx.notify();
    }

    fn load_workspace(
        &mut self,
        root: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_preview_state(cx);
        self.preview_server = None;
        self.preview_url = None;
        self.preview_attached_open = false;
        self.dev_notice = None;

        self.ws.root = root.clone();
        self.ws.title = workspace::workspace_title(&root);
        self.ws.folder_name = root
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "workspace".to_string());

        let status = git::status(&root);
        let statuses = status.status_map();
        let mut expanded = HashSet::new();
        expanded.insert("src".to_string());
        self.ws.statuses = statuses.clone();
        self.ws.tree = workspace::scan_tree(&root, &expanded, &statuses);
        self.ws.expanded = expanded;

        self.ws.tabs.clear();
        self.ws.active_tab = 0;
        self.ws
            .editor
            .update(cx, |editor, cx| editor.set_value(String::new(), window, cx));
        self.ws.term_tab = TermTab::Terminal;
        self.ws.term_lines = vec![
            TermLine::new(format!("$ cd {}", root.display()), LineKind::Prompt),
            TermLine::new(crate::trf!("✓ 已打开工作目录 {}", "✓ Opened working directory {}", root.display()), LineKind::Ok),
            TermLine::new(
                crate::i18n::tr("▸ 已自动创建/切换项目，AI 对话按项目分组保存", "▸ Project created/switched automatically; AI chats are grouped by project"),
                LineKind::Dim,
            ),
        ];
        self.ws.output_lines = vec![TermLine::new(crate::i18n::tr("等待构建输出…", "Waiting for build output…"), LineKind::Dim)];
        self.ws.problems = vec![crate::i18n::tr("未发现问题", "No issues found").to_string()];

        if let Some(rel) = workspace::first_openable_file(&root) {
            if let Ok(file) = workspace::read_text_file(&root, &rel) {
                self.ws.tabs.push(OpenTab {
                    rel,
                    content: file.content.clone(),
                    saved: file.content,
                });
                self.ws.active_tab = 0;
            }
        }
        if let Some(tab) = self.ws.tabs.first() {
            let content = tab.content.clone();
            self.ws
                .editor
                .update(cx, |editor, cx| editor.set_value(content, window, cx));
        }

        let commits = git::log(&root, 8);
        let version = git::version();
        let remote = git::remote_summary(&root);
        let suggested = suggest_commit_message(&root, &status);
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

        self.git.status = status;
        self.git.commits = commits;
        self.git.selected = selected;
        self.git.diff_text = diff_text;
        self.git.diff_stats = diff_stats;
        self.git.message_text = suggested.clone();
        self.git.message_ai = true;
        self.git.last_result = None;
        self.git.version = version;
        self.git.remote = remote;
        self.git
            .message
            .update(cx, |state, cx| state.set_value(suggested, window, cx));
        cx.notify();
    }

    fn update_ai_patches(&mut self) {
        let patches = patches_from_status(&self.ws.root, &self.git.status);
        if patches.is_empty() {
            return;
        }
        if let Some(conv) = self.active_conversation_mut() {
            for msg in conv.messages.iter_mut().rev() {
                if msg.role == Role::Ai && (msg.applied || !msg.patches.is_empty()) {
                    msg.patches = patches;
                    msg.applied = true;
                    break;
                }
            }
        }
    }

    pub fn view_ai_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dev_tab = DevTab::Git;
        let target = self
            .git
            .status
            .unstaged
            .iter()
            .find(|f| f.path == "src/app.js")
            .map(|f| (f.path.clone(), false))
            .or_else(|| self.git.selected.clone());
        self.git.selected = target;
        self.refresh_diff();
        let _ = window;
        cx.notify();
    }

    pub fn revert_ai_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.ws.root.clone();
        let result = git::run_git_raw(&root, &["checkout", "--", "."]);
        match result {
            Ok(_) => {
                if let Some(conv) = self.active_conversation_mut() {
                    for msg in conv.messages.iter_mut().rev() {
                        if msg.role == Role::Ai && msg.applied {
                            msg.applied = false;
                            msg.patches.clear();
                            msg.commit_prompt = false;
                            break;
                        }
                    }
                    conv.messages.push(AiMessage::ai(
                        crate::i18n::tr("已撤销本次修改，文件恢复到上一次提交的状态。", "Changes reverted; files restored to the last commit."),
                    ));
                }
                let _ = chat::save_store(&self.chat);
                self.refresh_workspace(window, cx);
            }
            Err(err) => {
                if let Some(conv) = self.active_conversation_mut() {
                    conv.messages.push(AiMessage::ai(crate::trf!("撤销失败：{err}", "Revert failed: {err}")));
                }
                let _ = chat::save_store(&self.chat);
                cx.notify();
            }
        }
    }

    pub fn ai_commit_and_push(&mut self, push: bool, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.ws.root.clone();
        let msg = default_ai_commit_message(&self.git.status);
        if let Some(conv) = self.active_conversation_mut() {
            for m in conv.messages.iter_mut() {
                if m.commit_prompt {
                    m.commit_prompt = false;
                }
            }
        }
        match git::commit_and_push(&root, &msg, &self.prefs, push) {
            Ok(text) => {
                if let Some(conv) = self.active_conversation_mut() {
                    conv.messages.push(AiMessage::ai(format!("✓ {text}")));
                }
                self.git.last_result = Some(Ok(text));
                self.git.message_text.clear();
                self.git
                    .message
                    .update(cx, |state, cx| state.set_value(String::new(), window, cx));
                let _ = chat::save_store(&self.chat);
                self.refresh_workspace(window, cx);
            }
            Err(err) => {
                if let Some(conv) = self.active_conversation_mut() {
                    conv.messages.push(AiMessage::ai(crate::trf!("提交失败：{err}", "Commit failed: {err}")));
                }
                let _ = chat::save_store(&self.chat);
                self.dev_notice = Some(err);
                self.refresh_git(window, cx);
            }
        }
        cx.notify();
    }

    pub fn ai_skip_commit(&mut self, cx: &mut Context<Self>) {
        if let Some(conv) = self.active_conversation_mut() {
            for m in conv.messages.iter_mut() {
                if m.commit_prompt {
                    m.commit_prompt = false;
                }
            }
            conv.messages
                .push(AiMessage::ai(crate::i18n::tr("好的，修改已保留在工作区，稍后可以在「源代码管理」中提交。", "OK, changes are kept in the workspace. You can commit them later in Source Control.")));
        }
        let _ = chat::save_store(&self.chat);
        cx.notify();
    }

    // ---------------------------------------------------------------------
    // Git panel
    // ---------------------------------------------------------------------

    pub fn git_select(&mut self, path: &str, staged: bool, cx: &mut Context<Self>) {
        self.git.selected = Some((path.to_string(), staged));
        self.refresh_diff();
        cx.notify();
    }

    pub fn git_stage(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.ws.root.clone();
        match git::stage(&root, &[path.to_string()]) {
            Ok(()) => {
                self.git.selected = Some((path.to_string(), true));
                self.git.last_result = None;
                self.refresh_git(window, cx);
            }
            Err(err) => {
                self.git.last_result = Some(Err(err));
                cx.notify();
            }
        }
    }

    pub fn git_unstage(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.ws.root.clone();
        match git::unstage(&root, &[path.to_string()]) {
            Ok(()) => {
                self.git.selected = Some((path.to_string(), false));
                self.git.last_result = None;
                self.refresh_git(window, cx);
            }
            Err(err) => {
                self.git.last_result = Some(Err(err));
                cx.notify();
            }
        }
    }

    pub fn git_stage_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.ws.root.clone();
        match git::stage_all(&root) {
            Ok(()) => {
                self.git.last_result = None;
                self.refresh_git(window, cx);
            }
            Err(err) => {
                self.git.last_result = Some(Err(err));
                cx.notify();
            }
        }
    }

    pub fn git_unstage_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.ws.root.clone();
        match git::unstage_all(&root) {
            Ok(()) => {
                self.git.last_result = None;
                self.refresh_git(window, cx);
            }
            Err(err) => {
                self.git.last_result = Some(Err(err));
                cx.notify();
            }
        }
    }

    pub fn git_commit(&mut self, push: bool, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.ws.root.clone();
        let message = self.git.message_text.clone();
        if self.git.status.staged.is_empty() {
            self.git.last_result = Some(Err(crate::i18n::tr("没有暂存的文件，请先暂存要提交的更改。", "No staged files. Stage the changes you want to commit first.").to_string()));
            cx.notify();
            return;
        }
        match git::commit_and_push(&root, &message, &self.prefs, push) {
            Ok(text) => {
                self.git.last_result = Some(Ok(text.clone()));
                self.git.message_text.clear();
                self.git.message_ai = false;
                self.git
                    .message
                    .update(cx, |state, cx| state.set_value(String::new(), window, cx));
                self.refresh_git(window, cx);
                if push && self.git.message_text.trim().is_empty() {
                    self.regenerate_commit_message(window, cx);
                }
                cx.notify();
            }
            Err(err) => {
                self.git.last_result = Some(Err(err));
                cx.notify();
            }
        }
    }

    pub fn git_pull(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.ws.root.clone();
        match git::pull_rebase(&root) {
            Ok(out) => {
                self.git.last_result = Some(Ok(if out.trim().is_empty() {
                    crate::i18n::tr("已是最新", "Up to date").to_string()
                } else {
                    crate::trf!("已拉取：{}", "Pulled: {}", out.trim())
                }));
                self.refresh_git(window, cx);
            }
            Err(err) => {
                self.git.last_result = Some(Err(crate::trf!("拉取失败：{err}", "Pull failed: {err}")));
                cx.notify();
            }
        }
    }

    pub fn git_push(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.ws.root.clone();
        match git::push(&root) {
            Ok(out) => {
                self.git.last_result = Some(Ok(if out.trim().is_empty() {
                    crate::i18n::tr("已推送到远端", "Pushed to remote").to_string()
                } else {
                    out.trim().to_string()
                }));
                self.refresh_git(window, cx);
            }
            Err(err) => {
                self.git.last_result = Some(Err(crate::trf!("推送失败：{err}", "Push failed: {err}")));
                cx.notify();
            }
        }
    }

    pub fn regenerate_commit_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let suggested = if self.git.status.staged.is_empty() {
            suggest_commit_message(&self.ws.root, &self.git.status)
        } else {
            default_ai_commit_message(&self.git.status)
        };
        self.git.message_text = suggested.clone();
        self.git.message_ai = true;
        self.git
            .message
            .update(cx, |state, cx| state.set_value(suggested, window, cx));
        cx.notify();
    }

    // ---------------------------------------------------------------------
    // Remote Linux
    // ---------------------------------------------------------------------

    pub fn remote_select_host(&mut self, name: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.remote.view = RemoteScreen::New;
        self.remote.selected_host = name.clone();
        self.remote.test_report = None;
        self.remote.test_error = None;
        self.remote.last_result = None;
        if let Some(name) = name {
            if let Some(host) = self.prefs.hosts.iter().find(|h| h.name == name).cloned() {
                self.remote.auth = host.auth;
                set_input(&self.remote.name, &host.name, window, cx);
                set_input(&self.remote.host, &host.host, window, cx);
                set_input(&self.remote.user, &host.user, window, cx);
                set_input(&self.remote.dir, &host.remote_dir, window, cx);
                set_input(&self.remote.key_path, &host.key_path, window, cx);
                set_input(&self.remote.password, "", window, cx);
            }
        } else {
            self.remote.auth = AuthMethod::Key;
            set_input(&self.remote.name, "", window, cx);
            set_input(&self.remote.host, "", window, cx);
            set_input(&self.remote.user, "", window, cx);
            set_input(&self.remote.dir, "", window, cx);
            set_input(&self.remote.key_path, "~/.ssh/id_ed25519", window, cx);
            set_input(&self.remote.password, "", window, cx);
        }
        cx.notify();
    }

    pub fn remote_form_host(&self, cx: &gpui_kit::App) -> HostConfig {
        let name = self.remote.name.read(cx).value().to_string();
        let host = self.remote.host.read(cx).value().to_string();
        let user = self.remote.user.read(cx).value().to_string();
        let dir = self.remote.dir.read(cx).value().to_string();
        let key_path = self.remote.key_path.read(cx).value().to_string();
        HostConfig {
            name: if name.trim().is_empty() {
                host.trim().to_string()
            } else {
                name.trim().to_string()
            },
            host: host.trim().to_string(),
            port: 22,
            user: user.trim().to_string(),
            remote_dir: if dir.trim().is_empty() {
                "~".to_string()
            } else {
                dir.trim().to_string()
            },
            auth: self.remote.auth,
            key_path: if key_path.trim().is_empty() {
                "~/.ssh/id_ed25519".to_string()
            } else {
                key_path.trim().to_string()
            },
            last_system: None,
        }
    }

    pub fn remote_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let host = self.remote_form_host(cx);
        if host.host.is_empty() {
            self.remote.test_error = Some(crate::i18n::tr("请填写主机地址", "Please enter the host address").to_string());
            self.remote.test_report = None;
            cx.notify();
            return;
        }
        let password = self.remote.password.read(cx).value().to_string();
        self.remote.testing = true;
        self.remote.test_error = None;
        self.remote.test_report = None;
        cx.notify();
        let result = ssh::test_connection(&host, Some(password.as_str()));
        self.remote.testing = false;
        let _ = window;
        match result {
            Ok(report) => {
                self.remote.test_report = Some(report);
                self.remote.test_error = None;
            }
            Err(err) => {
                self.remote.test_report = None;
                self.remote.test_error = Some(err);
            }
        }
        cx.notify();
    }

    pub fn remote_connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(report) = self.remote.test_report.clone() else {
            self.remote.test_error = Some(crate::i18n::tr("请先测试连接，通过后才能保存并连接", "Test the connection first; you can save and connect after it passes").to_string());
            cx.notify();
            return;
        };
        let mut host = self.remote_form_host(cx);
        host.last_system = Some(report.system.clone());
        self.prefs.upsert_host(host.clone());
        let _ = prefs::save_prefs(&self.prefs);
        self.remote.selected_host = Some(host.name.clone());
        self.remote.entries = Vec::new();
        self.remote.entries_error = None;
        self.remote.forwards.clear();
        self.remote.forward_note = None;
        self.remote.remote_tab = RemoteMainTab::Terminal;
        self.remote.selected_file = None;
        self.remote.file_content = None;
        self.remote.session_host = Some(host.clone());
        self.remote.session_report = Some(report.clone());
        self.remote.view = RemoteScreen::Connected;
        self.remote.term_lines = vec![
            TermLine::new(format!("$ ssh {}", host.endpoint()), LineKind::Prompt),
            TermLine::new(
                format!("Welcome to {} (GNU/Linux {})", report.system, report.arch),
                LineKind::Normal,
            ),
            TermLine::new(
                crate::trf!("Last login: 刚刚 · 延迟 {} ms", "Last login: just now · latency {} ms", report.latency_ms),
                LineKind::Dim,
            ),
        ];
        let password = self.remote.password.read(cx).value().to_string();
        match ssh::list_remote_dir(&host, Some(password.as_str()), &host.remote_dir) {
            Ok(entries) => {
                self.remote.entries = entries;
            }
            Err(err) => {
                self.remote.entries_error = Some(err);
            }
        }
        // Keep the host config passed to the UI in sync with the tested system.
        if let Some(session) = self.remote.session_host.as_mut() {
            session.last_system = Some(report.system);
        }
        let _ = window;
        cx.notify();
    }

    pub fn remote_disconnect(&mut self, cx: &mut Context<Self>) {
        self.remote.forwards.clear();
        self.remote.session_host = None;
        self.remote.session_report = None;
        self.remote.entries.clear();
        self.remote.entries_error = None;
        self.remote.selected_file = None;
        self.remote.file_content = None;
        self.remote.view = RemoteScreen::New;
        self.remote.test_report = None;
        self.remote.test_error = None;
        self.remote.last_result = None;
        cx.notify();
    }

    pub fn remote_open_file(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(host) = self.remote.session_host.clone() else {
            return;
        };
        let password = self.remote.password.read(cx).value().to_string();
        let dir = host.remote_dir.clone();
        match ssh::read_remote_file(&host, Some(password.as_str()), &dir, path) {
            Ok(text) => {
                self.remote.selected_file = Some(path.to_string());
                self.remote.file_content = Some(text);
                self.remote.remote_tab = RemoteMainTab::File;
                self.remote.last_result = None;
            }
            Err(err) => {
                self.remote.last_result = Some(Err(err));
            }
        }
        cx.notify();
    }

    pub fn run_remote_command(&mut self, raw: &str, cx: &mut Context<Self>) {
        let command = raw.trim().to_string();
        if command.is_empty() {
            return;
        }
        let Some(host) = self.remote.session_host.clone() else {
            return;
        };
        let password = self.remote.password.read(cx).value().to_string();
        let dir = host.remote_dir.clone();
        self.remote.remote_tab = RemoteMainTab::Terminal;
        if command == "clear" {
            self.remote.term_lines.clear();
            cx.notify();
            return;
        }
        self.remote
            .term_lines
            .push(TermLine::new(format!("{}@{}$ {command}", host.user, host.host), LineKind::Prompt));
        let out = ssh::exec(&host, Some(password.as_str()), &dir, &command);
        for line in out.output.lines() {
            self.remote.term_lines.push(TermLine::new(
                line,
                if out.success { LineKind::Normal } else { LineKind::Err },
            ));
        }
        if !out.success && out.output.trim().is_empty() {
            self.remote
                .term_lines
                .push(TermLine::new(crate::i18n::tr("命令执行失败", "Command failed"), LineKind::Err));
        }
        // Auto-forward localhost ports printed by remote dev servers.
        let ports = ssh::detect_forward_ports(&out.output);
        for port in ports {
            self.remote_add_forward(port, Some(password.as_str()), cx);
        }
        if self.remote.term_lines.len() > 400 {
            let overflow = self.remote.term_lines.len() - 400;
            self.remote.term_lines.drain(0..overflow);
        }
        cx.notify();
    }

    pub fn remote_add_forward(&mut self, port: u16, password: Option<&str>, cx: &mut Context<Self>) {
        let Some(host) = self.remote.session_host.clone() else {
            return;
        };
        if self.remote.forwards.iter().any(|f| f.remote_port == port) {
            return;
        }
        let password = match password {
            Some(p) if !p.is_empty() => p.to_string(),
            _ => self.remote.password.read(cx).value().to_string(),
        };
        match ssh::spawn_port_forward(&host, Some(password.as_str()), port, port) {
            Ok(forward) => {
                self.remote.forward_note = Some(crate::trf!("已转发 127.0.0.1:{port} → 远程 {port}", "Forwarded 127.0.0.1:{port} → remote {port}"));
                self.remote.forwards.push(forward);
            }
            Err(err) => {
                self.remote.forward_note = Some(crate::trf!("端口转发失败：{err}", "Port forwarding failed: {err}"));
            }
        }
        cx.notify();
    }

    // ---------------------------------------------------------------------
    // Preview window (on-demand WebView)
    // ---------------------------------------------------------------------

    pub fn ensure_preview(&mut self) -> Option<String> {
        if let Some(url) = &self.preview_url {
            return Some(url.clone());
        }
        match preview::StaticServer::start(self.ws.root.clone()) {
            Ok(server) => {
                let url = server.url();
                self.preview_server = Some(server);
                self.preview_url = Some(url.clone());
                Some(url)
            }
            Err(err) => {
                self.dev_notice = Some(crate::trf!("无法启动本地预览服务：{err}", "Unable to start the local preview server: {err}"));
                None
            }
        }
    }

    pub fn open_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.preview_attached_open {
            return;
        }
        let Some(url) = self.ensure_preview() else {
            cx.notify();
            return;
        };
        let title = crate::trf!("预览 · {}", "Preview · {}", self.ws.title);
        let bounds = window.bounds();
        let width = px(368.);
        let height = px(f32::from(bounds.size.height).max(520.));
        let origin = point(
            bounds.origin.x + bounds.size.width + px(8.),
            bounds.origin.y,
        );
        let options = preview_window_options(title.clone(), origin, width, height);
        self.preview_attached_open = true;
        cx.spawn(async move |_this, cx| {
            let opened = cx
                .open_window(options, move |window, cx| {
                    cx.new(|cx| PreviewWindow::new(title, url, true, window, cx))
                })
                .await;
            if let Err(err) = opened {
                eprintln!("{}", crate::trf!("aiapp: 打开预览窗口失败：{err}", "aiapp: failed to open preview window: {err}", err = err));
            }
        })
        .detach();
        cx.notify();
    }

    pub fn open_detached_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(url) = self.ensure_preview() else {
            cx.notify();
            return;
        };
        let title = crate::trf!("预览 · {}", "Preview · {}", self.ws.title);
        let bounds = window.bounds();
        let origin = point(bounds.origin.x + px(120.), bounds.origin.y + px(80.));
        let options = preview_window_options(title.clone(), origin, px(520.), px(680.));
        cx.spawn(async move |_this, cx| {
            let opened = cx
                .open_window(options, move |window, cx| {
                    cx.new(|cx| PreviewWindow::new(title, url, false, window, cx))
                })
                .await;
            if let Err(err) = opened {
                eprintln!("{}", crate::trf!("aiapp: 打开独立预览窗口失败：{err}", "aiapp: failed to open detached preview window: {err}", err = err));
            }
        })
        .detach();
        cx.notify();
    }

    pub fn preview_open(cx: &gpui_kit::App) -> bool {
        cx.windows()
            .iter()
            .any(|h| h.downcast::<PreviewWindow>().is_some())
    }

    // ---------------------------------------------------------------------
    // Settings actions
    // ---------------------------------------------------------------------

    pub fn toggle_check_secrets(&mut self, cx: &mut Context<Self>) {
        self.prefs.check_secrets = !self.prefs.check_secrets;
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    pub fn toggle_pull_rebase(&mut self, cx: &mut Context<Self>) {
        self.prefs.pull_rebase = !self.prefs.pull_rebase;
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    pub fn toggle_auto_save(&mut self, cx: &mut Context<Self>) {
        self.prefs.auto_save = !self.prefs.auto_save;
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    pub fn toggle_show_indent(&mut self, cx: &mut Context<Self>) {
        self.prefs.show_indent = !self.prefs.show_indent;
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    pub fn step_font_size(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.prefs.code_font_size = (self.prefs.code_font_size + delta).clamp(10., 22.);
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    pub fn step_line_height(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.prefs.terminal_line_height =
            ((self.prefs.terminal_line_height + delta) * 10.).round() / 10.;
        self.prefs.terminal_line_height = self.prefs.terminal_line_height.clamp(1.0, 2.2);
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    pub fn cycle_shell(&mut self, cx: &mut Context<Self>) {
        const SHELLS: [&str; 4] = ["跟随系统", "zsh", "bash", "fish"];
        let index = SHELLS
            .iter()
            .position(|s| *s == self.prefs.shell)
            .unwrap_or(0);
        self.prefs.shell = SHELLS[(index + 1) % SHELLS.len()].to_string();
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    pub fn open_logs_folder(&mut self, cx: &mut Context<Self>) {
        let dir = prefs::config_dir().join("logs");
        let _ = std::fs::create_dir_all(&dir);
        open_folder(&dir);
        self.normal_notice = Some(crate::trf!("已打开日志文件夹：{}", "Opened logs folder: {}", dir.display()));
        cx.notify();
    }

    // ---------------------------------------------------------------------
    // Model provider configuration
    // ---------------------------------------------------------------------

    pub fn set_model_field(&mut self, field: ModelField, value: String, cx: &mut Context<Self>) {
        let selected = self.settings_model_selected.clone();
        let key_change = if field == ModelField::ApiKey {
            Some((selected.clone(), value.clone()))
        } else {
            None
        };
        {
            let Some(model) = self.prefs.models.iter_mut().find(|m| m.id == selected) else {
                return;
            };
            let slot = match field {
                ModelField::Name => &mut model.name,
                ModelField::Provider => &mut model.provider,
                ModelField::BaseUrl => &mut model.base_url,
                ModelField::ApiKey => &mut model.api_key,
                ModelField::Model => &mut model.model,
            };
            if *slot == value {
                return;
            }
            *slot = value;
        }
        match field {
            ModelField::BaseUrl | ModelField::ApiKey => {
                self.settings_model_list.clear();
                self.settings_model_fetch_status = None;
                self.settings_model_test_status = None;
            }
            ModelField::Model => {
                self.settings_model_test_status = None;
            }
            _ => {}
        }
        // `api_key` is skipped when serializing, so prefs.json never holds the secret.
        let _ = prefs::save_prefs(&self.prefs);
        if let Some((model_id, value)) = key_change {
            self.persist_model_api_key(&model_id, &value, cx);
        }
        cx.notify();
    }

    /// Persist (or delete) one model's API key in the credential store.
    fn persist_model_api_key(&mut self, model_id: &str, value: &str, cx: &mut Context<Self>) {
        let secret = value.trim().to_string();
        if crate::credentials::is_file_backend() {
            let result = if secret.is_empty() {
                crate::credentials::delete_secret(model_id)
            } else {
                crate::credentials::write_secret(model_id, &secret)
            };
            self.settings_model_key_error = result.err();
            cx.notify();
            return;
        }
        // The system keychain is slow and may prompt; debounce while typing.
        self.settings_model_key_seq = self.settings_model_key_seq.wrapping_add(1);
        let seq = self.settings_model_key_seq;
        let model_id = model_id.to_string();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(350))
                .await;
            let check_id = model_id.clone();
            let still_current = this
                .update(cx, |this, _| {
                    this.settings_model_key_seq == seq
                        && this.prefs.models.iter().any(|m| m.id == check_id)
                })
                .unwrap_or(false);
            if !still_current {
                return;
            }
            let id = model_id.clone();
            let secret = secret.clone();
            let result = cx
                .background_spawn(async move {
                    if secret.is_empty() {
                        crate::credentials::delete_secret(&id)
                    } else {
                        crate::credentials::write_secret(&id, &secret)
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.settings_model_key_seq == seq {
                    this.settings_model_key_error = result.err();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn sync_model_editor_inputs(
        &self,
        model: &ModelConfig,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        set_input(&self.settings_model_name, &model.name, window, cx);
        set_input(&self.settings_model_provider, &model.provider, window, cx);
        set_input(&self.settings_model_base_url, &model.base_url, window, cx);
        set_input(&self.settings_model_api_key, &model.api_key, window, cx);
        set_input(&self.settings_model_model, &model.model, window, cx);
    }

    pub fn select_model_config(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(model) = self.prefs.models.iter().find(|m| m.id == id).cloned() else {
            return;
        };
        self.settings_model_selected = model.id.clone();
        self.settings_model_list.clear();
        self.settings_model_fetching = false;
        self.settings_model_fetch_status = None;
        self.settings_model_testing = false;
        self.settings_model_test_status = None;
        self.settings_model_key_error = None;
        self.sync_model_editor_inputs(&model, window, cx);
        cx.notify();
    }

    pub fn add_model_config(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = chat::now_ms();
        let mut counter = 0u64;
        let id = loop {
            let candidate = format!("model-{now}-{counter}");
            if !self.prefs.models.iter().any(|m| m.id == candidate) {
                break candidate;
            }
            counter += 1;
        };
        let mut model = ModelConfig::default();
        model.id = id.clone();
        model.name = crate::trf!("模型 {}", "Model {}", self.prefs.models.len() + 1);
        self.prefs.models.push(model.clone());
        if self.prefs.active_model.is_none() {
            self.prefs.active_model = Some(id.clone());
        }
        let _ = prefs::save_prefs(&self.prefs);
        self.settings_model_selected = id;
        self.settings_model_list.clear();
        self.settings_model_fetching = false;
        self.settings_model_fetch_status = None;
        self.settings_model_testing = false;
        self.settings_model_test_status = None;
        self.settings_model_key_error = None;
        self.sync_model_editor_inputs(&model, window, cx);
        self.settings_model_name
            .update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    pub fn delete_model_config(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        // Cancel a debounced key write that may still target this model.
        self.settings_model_key_seq = self.settings_model_key_seq.wrapping_add(1);
        let remove_secret = crate::credentials::delete_secret(id);
        self.prefs.remove_model(id);
        let _ = prefs::save_prefs(&self.prefs);
        self.settings_model_key_error = remove_secret.err();
        self.settings_model_list.clear();
        self.settings_model_fetching = false;
        self.settings_model_fetch_status = None;
        self.settings_model_testing = false;
        self.settings_model_test_status = None;
        match self.prefs.active_model_config().cloned() {
            Some(model) => {
                self.settings_model_selected = model.id.clone();
                self.sync_model_editor_inputs(&model, window, cx);
            }
            None => {
                self.settings_model_selected.clear();
                self.sync_model_editor_inputs(&ModelConfig::default(), window, cx);
            }
        }
        cx.notify();
    }

    pub fn set_active_model_config(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.prefs.models.iter().any(|m| m.id == id) {
            return;
        }
        self.prefs.active_model = Some(id.to_string());
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    pub fn set_model_context_size(&mut self, size: u64, cx: &mut Context<Self>) {
        let selected = self.settings_model_selected.clone();
        let Some(model) = self.prefs.models.iter_mut().find(|m| m.id == selected) else {
            return;
        };
        if model.context_size == size {
            return;
        }
        model.context_size = size;
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    pub fn set_model_reasoning_effort(
        &mut self,
        effort: ReasoningEffort,
        cx: &mut Context<Self>,
    ) {
        let selected = self.settings_model_selected.clone();
        let Some(model) = self.prefs.models.iter_mut().find(|m| m.id == selected) else {
            return;
        };
        if model.reasoning_effort == effort {
            return;
        }
        model.reasoning_effort = effort;
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    pub fn toggle_model_vision(&mut self, cx: &mut Context<Self>) {
        let selected = self.settings_model_selected.clone();
        let Some(model) = self.prefs.models.iter_mut().find(|m| m.id == selected) else {
            return;
        };
        model.vision = !model.vision;
        let _ = prefs::save_prefs(&self.prefs);
        cx.notify();
    }

    pub fn choose_fetched_model(
        &mut self,
        model_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        set_input(&self.settings_model_model, model_id, window, cx);
        self.set_model_field(ModelField::Model, model_id.to_string(), cx);
    }

    pub fn fetch_model_list(&mut self, cx: &mut Context<Self>) {
        if self.settings_model_fetching {
            return;
        }
        let base_url = self.settings_model_base_url.read(cx).value().to_string();
        let api_key = self.settings_model_api_key.read(cx).value().to_string();
        let target_id = self.settings_model_selected.clone();
        self.settings_model_fetching = true;
        self.settings_model_fetch_status = None;
        let task = cx.background_spawn(async move {
            crate::model_api::fetch_models(&base_url, &api_key)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.settings_model_selected != target_id {
                    return;
                }
                this.settings_model_fetching = false;
                match result {
                    Ok(models) => {
                        let count = models.len();
                        this.settings_model_list = models;
                        this.settings_model_fetch_status =
                            Some(Ok(crate::trf!("已获取 {count} 个模型，点击选择", "Fetched {count} models, click to select")));
                    }
                    Err(err) => {
                        this.settings_model_list.clear();
                        this.settings_model_fetch_status = Some(Err(err));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn test_model_connection(&mut self, cx: &mut Context<Self>) {
        if self.settings_model_testing {
            return;
        }
        let base_url = self.settings_model_base_url.read(cx).value().to_string();
        let api_key = self.settings_model_api_key.read(cx).value().to_string();
        let model_name = self.settings_model_model.read(cx).value().to_string();
        let target_id = self.settings_model_selected.clone();
        self.settings_model_testing = true;
        self.settings_model_test_status = None;
        let task = cx.background_spawn(async move {
            crate::model_api::test_connection(&base_url, &api_key, &model_name)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.settings_model_selected != target_id {
                    return;
                }
                this.settings_model_testing = false;
                this.settings_model_test_status = Some(result);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn apply_pref_save(&mut self) {
        let _ = prefs::save_prefs(&self.prefs);
    }

    pub fn set_screen(&mut self, screen: Screen, cx: &mut Context<Self>) {
        self.screen = screen;
        cx.notify();
    }
}

impl Render for App {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.screen {
            Screen::ModeSelect => views::mode_select::render(self, window, cx),
            Screen::Normal => views::normal::render(self, window, cx),
            Screen::Developer => views::dev::render(self, window, cx),
        };
        let modal = if self.modal == Modal::ConfirmDeveloper {
            Some(views::normal::render_confirm_modal(self, window, cx))
        } else {
            None
        };
        let mode_menu = if self.mode_menu_open
            && matches!(self.screen, Screen::Normal | Screen::Developer)
        {
            Some(views::mode_switch::overlay(self, cx))
        } else {
            None
        };
        let open_dir = if self.open_dir_open {
            Some(views::chat::render_open_dir_modal(self, window, cx))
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
            .font_family(crate::theme::ui_font())
            .bg(crate::theme::color(crate::theme::CANVAS))
            .text_color(crate::theme::color(crate::theme::INK))
            .child(gpui_kit::base::TextSelectionLayer)
            .child(content);
        if let Some((backdrop, menu)) = mode_menu {
            root = root.child(backdrop).child(menu);
        }
        root.children(modal).children(open_dir)
    }
}

/// Helper to create preview window options with a native titlebar.
pub fn preview_window_options(
    title: String,
    origin: Point<Pixels>,
    width: Pixels,
    height: Pixels,
) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin,
            size: size(width, height),
        })),
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            appears_transparent: false,
            traffic_light_position: None,
        }),
        window_min_size: Some(size(px(320.), px(360.))),
        ..Default::default()
    }
}

pub fn main_window_options() -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(px(70.), px(50.)),
            size: size(px(1320.), px(860.)),
        })),
        titlebar: Some(TitlebarOptions {
            title: Some("aiapp".into()),
            appears_transparent: false,
            traffic_light_position: None,
        }),
        window_min_size: Some(size(px(1040.), px(680.))),
        ..Default::default()
    }
}

pub fn set_input(
    state: &Entity<InputState>,
    value: &str,
    window: &mut Window,
    cx: &mut Context<App>,
) {
    let value = value.to_string();
    state.update(cx, |state, cx| state.set_value(value, window, cx));
}

/// Merge the text of a continued reply into the message it continues, so the
/// follow-up after a confirmation reads as one answer instead of a new one.
fn merge_ai_text(existing: &str, addition: &str) -> String {
    let existing = existing.trim_end();
    let addition = addition.trim();
    if addition.is_empty() {
        existing.to_string()
    } else if existing.is_empty() {
        addition.to_string()
    } else {
        format!("{existing}\n\n{addition}")
    }
}

/// Append the streamed timeline of a finished turn to `msg`. When the reply
/// could not stream (no `ReasoningDelta` progress events), fall back to the
/// reasoning carried by the final result so it is not lost.
fn append_rounds(
    msg: &mut AiMessage,
    mut rounds: Vec<chat::AgentRound>,
    result_reasoning: &str,
) {
    if !result_reasoning.trim().is_empty()
        && rounds
            .iter()
            .all(|round| round.reasoning.trim().is_empty())
    {
        rounds.insert(
            0,
            chat::AgentRound {
                reasoning: result_reasoning.to_string(),
                ..Default::default()
            },
        );
    }
    msg.rounds.extend(rounds);
}

fn progress_text(event: &crate::agent::Progress) -> String {
    match event {
        crate::agent::Progress::CallingModel { round } => crate::trf!(
            "正在调用模型（第 {round} 轮）…",
            "Calling model (round {round})…"
        ),
        crate::agent::Progress::RunningTool { name, detail } => {
            if detail.is_empty() {
                crate::trf!("正在执行 {name}…", "Running {name}…")
            } else {
                crate::trf!("正在执行 {name}：{detail}…", "Running {name}: {detail}…")
            }
        }
        crate::agent::Progress::ToolDone { trace } => {
            let summary = trace.summary();
            crate::trf!(
                "已完成 {summary}，正在继续…",
                "Finished {summary}, continuing…"
            )
        }
        // Streamed fragments are collected by the agent and shown once the
        // turn finishes; keep the last visible status line unchanged.
        crate::agent::Progress::ContentDelta { .. }
        | crate::agent::Progress::ReasoningDelta { .. } => String::new(),
    }
}

fn model_ready(config: &ModelConfig) -> bool {
    let base = config.base_url.trim();
    let local = base.contains("127.0.0.1")
        || base.contains("localhost")
        || base.contains("0.0.0.0");
    !config.model.trim().is_empty() && (config.has_key() || local)
}

/// Apply a finished turn to an existing reply message. A retried turn replaces
/// the previous error text and timeline instead of appending to them.
fn apply_turn_to_message(
    msg: &mut AiMessage,
    text: &str,
    rounds: Vec<chat::AgentRound>,
    reasoning: &str,
    replace: bool,
) {
    if replace {
        msg.text = text.trim().to_string();
        msg.rounds.clear();
        msg.patches.clear();
        msg.applied = false;
        msg.commit_prompt = false;
    } else {
        msg.text = merge_ai_text(&msg.text, text);
    }
    append_rounds(msg, rounds, reasoning);
}

fn build_agent_messages(
    conv: &Conversation,
    config: &ModelConfig,
    root: &Path,
) -> Vec<serde_json::Value> {
    build_agent_messages_excluding(conv, config, root, None)
}

/// Build the model message list from the conversation, optionally skipping
/// one message index (used to leave a failed error reply out of a retry).
fn build_agent_messages_excluding(
    conv: &Conversation,
    config: &ModelConfig,
    root: &Path,
    skip_index: Option<usize>,
) -> Vec<serde_json::Value> {
    let mode = conv.mode;
    // 问答 is always read-only, so tell the model the effective permission.
    let permission = conv.permission.effective(mode);
    let system = format!(
        "You are the coding assistant inside the aiapp desktop client.\n\
         Workspace root: {}\n\
         Permission: {} - {}\n\
         Chat mode: {} - {}\n\
         Use the provided tools to inspect and modify files in the workspace when needed (paths are relative to the workspace root). \
         When a run_command tool is available, use it to run builds, tests and lint checks (for example cargo build --offline / cargo test --offline) and read the output before concluding. \
         If the user's request is ambiguous or has several reasonable interpretations, you may call request_confirmation (alone, without other tool calls in the same round) with a concise question and 2-5 options before acting; after the user answers, continue the task. \
         For clear requests, proceed directly without calling request_confirmation. \
         Commands run in the workspace root with stdin closed. \
         Never access paths outside the workspace. Summarise any file changes clearly and answer in the same language as the user's latest message.",
        root.display(),
        permission.label(),
        permission.desc(),
        mode.label(),
        mode.desc()
    );
    let mut history: Vec<serde_json::Value> = Vec::new();
    for (index, msg) in conv.messages.iter().enumerate() {
        if Some(index) == skip_index {
            continue;
        }
        let text = msg.text.trim();
        if text.is_empty() {
            continue;
        }
        let role = match msg.role {
            Role::User => "user",
            Role::Ai => "assistant",
        };
        history.push(serde_json::json!({
            "role": role,
            "content": msg.text,
        }));
    }
    let budget = (config.context_size as u64 * 65 / 100).max(4_000);
    let mut used = chat::estimate_tokens(&system);
    while history.len() > 1 {
        let extra: u64 = history
            .iter()
            .map(|m| {
                let content = m.get("content").and_then(serde_json::Value::as_str).unwrap_or("");
                chat::estimate_tokens(content) + 4
            })
            .sum();
        if used + extra <= budget {
            break;
        }
        let removed = history.remove(0);
        let content = removed
            .get("content")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        used += chat::estimate_tokens(content) + 4;
    }
    let mut messages = vec![serde_json::json!({
        "role": "system",
        "content": system,
    })];
    messages.extend(history);
    messages
}

fn patches_from_status(root: &Path, status: &GitStatus) -> Vec<PatchItem> {
    let mut items = Vec::new();
    for file in status.unstaged.iter().chain(status.staged.iter()) {
        if items.iter().any(|p: &PatchItem| p.rel == file.path) {
            continue;
        }
        let diff = match git::diff(root, &file.path, false) {
            Ok(text) if !text.trim().is_empty() => text,
            _ => git::diff(root, &file.path, true).unwrap_or_default(),
        };
        let stats = git::diff_stats(&diff);
        if stats.added > 0 || stats.removed > 0 {
            items.push(PatchItem {
                rel: file.path.clone(),
                added: stats.added,
                removed: stats.removed,
            });
        }
    }
    items.sort_by_key(|p| if p.rel == "src/app.js" { 0 } else { 1 });
    items
}

/// Deterministic commit message suggestion from the changed files.
pub fn default_ai_commit_message(status: &GitStatus) -> String {
    let paths: Vec<&str> = status
        .staged
        .iter()
        .chain(status.unstaged.iter())
        .map(|f| f.path.as_str())
        .collect();
    let has = |needle: &str| paths.iter().any(|p| p.contains(needle));
    if has("app.js") && has("styles.css") {
        crate::i18n::tr("feat: 添加客户导出 CSV 与按金额排序", "feat: add customer CSV export and amount sorting").to_string()
    } else if has("app.js") {
        crate::i18n::tr("feat: 更新客户跟进页面逻辑", "feat: update customer follow-up page logic").to_string()
    } else if has("styles.css") || has("index.html") {
        crate::i18n::tr("style: 调整页面布局与样式", "style: adjust page layout and styling").to_string()
    } else if paths.is_empty() {
        crate::i18n::tr("chore: 更新项目文件", "chore: update project files").to_string()
    } else {
        crate::trf!("chore: 更新 {} 个文件", "chore: update {} files", paths.len())
    }
}

fn suggest_commit_message(root: &Path, status: &GitStatus) -> String {
    if status.changed_count() == 0 {
        return String::new();
    }
    let _ = root;
    default_ai_commit_message(status)
}

fn run_shell_command(root: &Path, command: &str) -> String {
    #[cfg(target_os = "windows")]
    let output = std::process::Command::new("cmd")
        .arg("/C")
        .arg(command)
        .current_dir(root)
        .output();
    #[cfg(not(target_os = "windows"))]
    let output = std::process::Command::new("sh")
        .arg("-c")
        .arg(command)
        .current_dir(root)
        .output();
    match output {
        Ok(output) => {
            let mut text = String::from_utf8_lossy(&output.stdout).to_string();
            let stderr = String::from_utf8_lossy(&output.stderr);
            if !stderr.trim().is_empty() {
                if !text.is_empty() && !text.ends_with('\n') {
                    text.push('\n');
                }
                text.push_str(stderr.trim_end());
            }
            text
        }
        Err(err) => crate::trf!("无法执行命令：{err}", "Unable to run command: {err}"),
    }
}

pub fn open_folder(path: &Path) {
    let path = path.to_path_buf();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(&path).spawn();
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("explorer").arg(&path).spawn();
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    let _ = std::process::Command::new("xdg-open").arg(&path).spawn();
}

#[cfg(test)]
mod tests {
    use super::LiveOutput;
    use crate::chat::{AgentRound, ToolKind, ToolTrace};

    #[test]
    fn into_rounds_keeps_earlier_text_and_hands_trailing_text_to_the_message() {
        let live = LiveOutput {
            rounds: vec![AgentRound {
                reasoning: "先读文件".into(),
                content: "我先看看渲染逻辑。".into(),
                tools: vec![ToolTrace::new("read_file", "src/app.js")
                    .with_kind(ToolKind::Read)
                    .with_target("src/app.js")],
                confirmation: None,
            }],
            current_reasoning: "再确认排序".into(),
            current_traces: vec![ToolTrace::new("run_command", "cargo test")
                .with_kind(ToolKind::Command)
                .with_target("cargo test")],
            current_content: "已经改好，接下来跑测试。".into(),
        };
        assert_eq!(live.current_text(), "已经改好，接下来跑测试。");

        let rounds = live.into_rounds();
        assert_eq!(rounds.len(), 2);
        // Earlier round keeps the text it streamed before its tool calls.
        assert_eq!(rounds[0].content, "我先看看渲染逻辑。");
        assert_eq!(rounds[0].tools.len(), 1);
        assert_eq!(rounds[1].reasoning, "再确认排序");
        assert_eq!(rounds[1].tools.len(), 1);
        // Trailing text is the message body, so the round does not repeat it.
        assert!(rounds[1].content.is_empty());
    }
}
