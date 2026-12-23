//! Root application state and actions for the normal mode and the developer
//! workbench. One view owns the whole native shell; WebView preview windows are
//! opened on demand as separate GPUI windows.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui_kit::component::input::{EditorState, InputEvent, InputState, Position, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::chat::{self, ChatStore, Conversation};
pub use crate::chat::{
    AiMessage, ChatMode, PatchItem, PermissionMode, RequirementConfirmation, RiskSpan, Role,
    ToolKind, ToolTrace,
};
use crate::git::{self, DiffStats, GitCommit, GitStatus};
use crate::prefs::{
    self, AuthMethod, HostConfig, Language, LaunchOptions, ModelConfig, Prefs, ReasoningEffort,
    ThemeMode, UiMode,
};
use crate::preview::{self, PreviewWindow};
use crate::ssh::{self, ForwardProcess, RemoteEntry, TestReport};
use crate::target::{RemoteTarget, WorkspaceTarget};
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
    /// Project detail page (AI team / memory / files / artifacts), opened from
    /// the sidebar project menu ("项目详情" / "查看产物").
    Project,
}

/// Sections of the project detail page.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ProjectTab {
    Team,
    Memory,
    Files,
    Artifacts,
}

/// State of the project detail page.
#[derive(Clone, Debug)]
pub struct ProjectDetail {
    /// Project key (local canonical path or `ssh://<host>/<dir>`).
    pub path: String,
    pub tab: ProjectTab,
    /// Entries of this project's artifacts directory: `(name, is_dir)`.
    pub artifacts: Vec<(String, bool)>,
    pub artifacts_error: Option<String>,
    /// Whether the artifacts directory was already scanned.
    pub artifacts_loaded: bool,
    /// Config files found in the project root: `(rel, present, size)`.
    pub config_files: Vec<(String, bool, u64)>,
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

/// Latest user message opened for inline editing in the transcript. Sending the
/// edit rewrites the message, counts another attempt and restarts the turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatEditTarget {
    pub conversation_id: String,
    pub message_index: usize,
}

/// A write request from the model waiting for the user's approval (Ask mode).
#[derive(Clone, Debug)]
pub struct PendingWrites {
    pub conversation_id: String,
    pub message_index: usize,
    pub config: ModelConfig,
    pub target: WorkspaceTarget,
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
    pub target: WorkspaceTarget,
    pub permission: PermissionMode,
    pub mode: ChatMode,
    pub pending: crate::agent::PendingQuestion,
}

/// Delay before automatically retrying a failed model call.
pub const AUTO_RETRY_DELAY_SECS: u32 = 5;
/// Maximum automatic retries per failed turn; after that only the manual
/// retry button stays available.
pub const AUTO_RETRY_MAX: u32 = 2;

/// How long a copy chip keeps its "已复制" label after being clicked.
pub const COPIED_FLASH_MS: u64 = 1400;

/// Interval between the repaints that turn a spinner while one is on screen.
/// A spinner turns once per second (`ui::SPIN_PERIOD_MS`), so this is 10
/// frames per turn: smooth enough and far cheaper than a 60 fps tick.
const SPIN_TICK_MS: u64 = 100;

/// Debounce window for writing `chat_store.json`: a burst of edits (a turn
/// finishing several tool rounds, a plan update, a title change) collapses into
/// a single write instead of rewriting the whole store each time.
const CHAT_SAVE_DEBOUNCE_MS: u64 = 500;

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
    /// Rounds that already finished in this turn. Behind an `Arc` so the
    /// copy-on-write clone in `apply_live_progress` (which happens on every
    /// streamed delta while the UI holds a snapshot) only shares the finished
    /// rounds instead of copying all of them; a new round pushes through
    /// `Arc::make_mut`.
    pub rounds: Arc<Vec<chat::AgentRound>>,
    /// Reasoning streamed so far in the current round.
    pub current_reasoning: String,
    /// Tool traces of the current round.
    pub current_traces: Vec<ToolTrace>,
    /// Visible assistant text streamed so far in the current round.
    pub current_content: String,
}

impl LiveOutput {
    /// Whether nothing has streamed yet. Cheap on purpose: comparing against
    /// `LiveOutput::default()` walked every round and tool trace, which is the
    /// cost this whole struct tries to avoid.
    pub fn is_empty(&self) -> bool {
        self.rounds.is_empty()
            && self.current_traces.is_empty()
            && self.current_content.is_empty()
            && self.current_reasoning.is_empty()
    }

    /// Completed rounds plus the in-flight current round.
    ///
    /// The trailing round's streamed text is the message body itself (the
    /// caller writes it into `AiMessage::text`), so it is kept out of the
    /// round list to avoid showing the answer twice.
    pub fn into_rounds(self) -> Vec<chat::AgentRound> {
        let mut rounds = Arc::try_unwrap(self.rounds).unwrap_or_else(|arc| (*arc).clone());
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

/// Live view of a running model turn as the chat page renders it: the shared
/// timeline plus the typewriter reveal offsets.
///
/// `output` is an `Arc` into the agent task's own buffer, so a streaming tick
/// hands the UI a refcount bump instead of a copy of every finished round and
/// tool preview.
#[derive(Clone, Default)]
pub struct LiveView {
    pub output: Arc<LiveOutput>,
    /// Byte length of the visible prefix of `output.current_content` (the
    /// typewriter reveal).
    pub content_shown: usize,
    /// Same for `output.current_reasoning`.
    pub reasoning_shown: usize,
}

/// Take ownership of the live output behind a shared snapshot, cloning only
/// when something still holds a reference to it.
fn unwrap_live(output: Arc<LiveOutput>) -> LiveOutput {
    Arc::try_unwrap(output).unwrap_or_else(|arc| (*arc).clone())
}

/// Everything one UI tick needs from a [`LiveTurn`]: the timeline is shared
/// (`Arc` clone), the rest are a small string and a few scalars.
struct LiveSnapshot {
    status: String,
    output: Arc<LiveOutput>,
    plan: Option<Vec<chat::PlanStep>>,
    mode: Option<ChatMode>,
    context: Option<chat::ContextEstimate>,
}

fn snapshot_live(turn: &LiveTurn) -> LiveSnapshot {
    LiveSnapshot {
        status: turn.status.clone(),
        output: turn.output.clone(),
        plan: turn.plan.clone(),
        mode: turn.mode,
        context: turn.context,
    }
}

/// Live progress of a running model turn (status line + timeline).
#[derive(Clone, Default)]
struct LiveTurn {
    /// Bumped on every progress event so the 16ms UI tick can tell "nothing
    /// new" apart from "there is something to show" without cloning the whole
    /// live output first.
    revision: u64,
    status: String,
    /// Shared with the UI: the tick clones the `Arc` (a refcount bump) instead
    /// of the whole timeline, and `apply_live_progress` clones on write only
    /// when the UI is still holding the previous snapshot.
    output: Arc<LiveOutput>,
    /// Latest plan published by the model in this turn (plan mode).
    plan: Option<Vec<chat::PlanStep>>,
    /// Mode the agent switched to mid-turn (e.g. edit -> plan once the model
    /// published a plan); applied to the conversation by the UI.
    mode: Option<ChatMode>,
    /// Token usage accumulated in this turn (provider-reported).
    usage: crate::model_api::Usage,
    /// Usage of the latest model call of this turn: the only one that
    /// describes the size of a single request (context occupancy / cache hit).
    last_usage: crate::model_api::Usage,
    /// Model calls made in this turn.
    model_calls: u64,
    /// Latest context estimate reported by the agent loop.
    context: Option<chat::ContextEstimate>,
    /// Messages of the earlier history that were summarized away in this turn
    /// because the conversation no longer fitted the model window.
    summarized: usize,
    /// Messages that were dropped without a summary (the summary call failed).
    dropped: usize,
}

/// Provider usage and context info of one finished turn, handed to
/// [`App::finish_agent_turn`].
#[derive(Clone, Default)]
struct TurnStats {
    usage: crate::model_api::Usage,
    last_usage: crate::model_api::Usage,
    model_calls: u64,
    context: Option<chat::ContextEstimate>,
    summarized: usize,
    dropped: usize,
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
    /// Present when the active workspace lives on a remote host over SSH.
    pub remote: Option<RemoteTarget>,
    pub title: String,
    pub folder_name: String,
    pub expanded: HashSet<String>,
    pub tree: Vec<TreeNode>,
    /// Last explorer listing error (remote hosts): shown instead of pretending
    /// the directory is empty.
    pub tree_error: Option<String>,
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

impl WorkspaceState {
    /// Unified workspace target: local directory or remote host+dir.
    pub fn target(&self) -> WorkspaceTarget {
        match &self.remote {
            Some(remote) => WorkspaceTarget::Remote(remote.clone()),
            None => WorkspaceTarget::Local(self.root.clone()),
        }
    }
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
    /// Set when the last commit was blocked by the pre-commit secret scan; the
    /// payload is the "push" flag of that attempt, so the panel can offer
    /// "commit anyway" with the same action.
    pub secret_blocked: Option<bool>,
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
    /// SSH port, kept in its own field next to the address.
    pub port: Entity<InputState>,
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
    /// Focus handle of the close-confirmation dialog ("还有对话正在执行").
    pub quit_confirm_focus: FocusHandle,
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
    /// Project detail page state; `Some` while the detail page is shown
    /// (`dev_tab == DevTab::Project`).
    pub project_detail: Option<ProjectDetail>,
    /// Project whose sidebar "more" menu is expanded.
    pub project_menu: Option<String>,
    /// Project waiting for the delete confirmation dialog.
    pub project_delete_confirm: Option<String>,
    /// Editor of the project memory text (project detail page).
    pub project_memory_input: Entity<TextareaState>,
    /// Projects whose conversation group is collapsed in the chat list.
    pub chat_collapsed: HashSet<String>,
    /// Projects whose conversation group shows every chat. Groups without this
    /// flag stop at [`chat::CONVERSATION_PREVIEW_LIMIT`] and get a "更多" row.
    pub chat_expanded: HashSet<String>,
    /// Expanded selector tray in the composer (permission / chat mode).
    pub chat_tray: Option<ChatTray>,
    /// Inline "其他" input for requirement confirmations cards.
    pub chat_other_input: Entity<InputState>,
    pub chat_other_target: Option<OtherTarget>,
    /// User message currently being edited inline in the transcript.
    pub chat_edit: Option<ChatEditTarget>,
    /// Textarea of the inline message editor.
    pub chat_edit_input: Entity<TextareaState>,
    /// Unsent composer text per conversation. Switching chats swaps the
    /// composer to the draft of the chat being opened, so a half-written
    /// message never shows up in another conversation. In-memory only.
    pub chat_drafts: HashMap<String, String>,
    /// Conversation the composer text currently belongs to.
    pub chat_draft_owner: Option<String>,
    /// Sidebar search box: searches message content across conversations.
    pub chat_search_input: Entity<InputState>,
    /// Current sidebar search query (mirrors the input value).
    pub chat_search_query: String,
    /// Limit the sidebar search to the active project only.
    pub chat_search_project_only: bool,
    /// Cached hits of the sidebar search for the current query and scope.
    pub chat_search_hits: Vec<chat::ChatSearchHit>,
    /// In-chat find bar of the developer chat page.
    pub chat_find_open: bool,
    pub chat_find_input: Entity<InputState>,
    pub chat_find_query: String,
    /// Index of the focused match of the in-chat find bar.
    pub chat_find_index: usize,
    /// Ordinal of the quick-jump rail entry under the pointer, whose user
    /// message is shown as a hover label next to the rail.
    pub chat_jump_hover: Option<usize>,
    /// Conversation waiting for the delete confirmation dialog.
    pub conversation_delete_confirm: Option<String>,
    /// A window close was requested while a chat turn was still executing, so
    /// the "还有对话正在执行" confirmation dialog is on screen.
    pub quit_confirm: bool,
    /// Conversations currently waiting for a model reply.
    pub chat_responding: HashSet<String>,
    /// Current human-readable progress status per responding conversation.
    pub chat_status: HashMap<String, String>,
    /// Live per-round timeline (thinking + tool calls + streamed text).
    pub chat_live: HashMap<String, LiveView>,
    /// Latest context estimate reported by the running agent turn.
    pub chat_context_live: HashMap<String, chat::ContextEstimate>,
    /// Whether the stats panel of the active conversation is open.
    pub chat_stats_open: bool,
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
    /// Whether the spinner repaint ticker is running (see
    /// [`App::ensure_spin_ticker`]).
    spin_ticking: bool,
    /// Whether the conversation store has changes that are not on disk yet
    /// (see [`App::mark_chat_dirty`]).
    chat_save_dirty: bool,
    /// Whether a debounce timer is already waiting to flush the store.
    chat_save_timer_active: bool,
    /// Pending model write request waiting for approval.
    pub pending_writes: Option<PendingWrites>,
    /// Pending model-requested requirement confirmation waiting for an answer.
    pub pending_question: Option<PendingQuestion>,
    /// Generation counter for background workspace refreshes (remote targets
    /// gather everything over SSH off the UI thread; only the newest snapshot
    /// is applied).
    ws_refresh_seq: u64,

    /// "Open working directory" modal state.
    pub open_dir_open: bool,
    pub open_dir_input: Entity<InputState>,
    pub open_dir_error: Option<String>,
    /// When true the modal opens a remote directory (SSH) instead of local.
    pub open_dir_remote: bool,
    /// Selected saved host name for the remote open flow.
    pub open_dir_host: Option<String>,
    /// Remote directory browser state inside the open-dir modal.
    pub open_dir_browse_entries: Vec<(String, bool)>,
    pub open_dir_browse_dir: String,
    pub open_dir_browse_loading: bool,
    pub open_dir_browse_error: Option<String>,
    open_dir_browse_seq: u64,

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
        // A remote project (`ssh://host/dir`) cannot be scanned locally: the
        // local workspace below is only a placeholder until the SSH target is
        // restored at the end of the constructor.
        let startup_key = launch
            .workspace
            .as_ref()
            .map(|path| path.to_string_lossy().to_string())
            .or_else(|| prefs.last_workspace.clone());
        let remote_startup = startup_key
            .as_deref()
            .filter(|key| key.starts_with("ssh://"))
            .map(|key| key.to_string());
        let root = if remote_startup.is_some() {
            workspace::default_workspace_dir()
        } else {
            launch
                .workspace
                .clone()
                .or_else(|| {
                    prefs
                        .last_workspace
                        .as_ref()
                        .map(PathBuf::from)
                        .filter(|p| p.exists())
                })
                .unwrap_or_else(workspace::default_workspace_dir)
        };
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
        // Multi-line composer, but Enter sends: `submit_on_enter` makes a plain
        // Enter submit (emitting `PressEnter` without inserting a newline) and
        // Shift+Enter insert a newline. ⌘/Ctrl+Enter inserts a newline too (see
        // the `PressEnter` subscription below).
        // `auto_grow(1, 10)`: the box is one row tall when empty and grows with
        // the text, capping at 10 rows (beyond that it scrolls).
        let ai_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 10)
                .submit_on_enter(true)
                .placeholder(crate::i18n::tr("描述需求或修改内容…", "Describe your request or changes…"))
        });
        let chat_other_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(crate::i18n::tr("输入其他要求或补充说明…", "Enter other requirements or notes…")));
        // Inline editor of a sent user message: multi-line like the composer,
        // Enter sends the edited message again, Shift+Enter adds a newline.
        let chat_edit_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 8)
                .submit_on_enter(true)
                .placeholder(crate::i18n::tr("编辑这条消息…", "Edit this message…"))
        });
        let chat_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::i18n::tr("搜索对话内容", "Search chat content"))
        });
        let chat_find_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::i18n::tr("在当前对话中查找", "Find in this chat"))
        });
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
            port: cx.new(|cx| InputState::new(window, cx).placeholder("22")),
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
        let project_key = chat::canonical_key(&root);
        let mut chat_store = chat::load_store();
        let project_index = chat_store.ensure_project(&project_key, &title, now);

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
        let patches = patches_from_status(&WorkspaceTarget::local(root.clone()), &status);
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

        // The composer starts empty, bound to the conversation opened at launch.
        let initial_chat_conversation = chat_store.active_conversation.clone();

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
            // Land on the most recent chat conversation instead of the code
            // editor: `chat.active_conversation` is already the latest record.
            activity: Activity::Chat,
            avatar_menu_open: false,
            more_menu_open: false,
            mode_menu_open: false,
            dev_notice: None,
            chat: chat_store,
            active_project: project_key,
            project_detail: None,
            project_menu: None,
            project_delete_confirm: None,
            project_memory_input: cx.new(|cx| {
                TextareaState::new(window, cx).placeholder(crate::i18n::tr(
                    "记录这个项目的约定、术语或偏好，会随对话一起提供给模型…",
                    "Notes, conventions and preferences for this project, sent to the model with every chat…",
                ))
            }),
            chat_collapsed: HashSet::new(),
            chat_expanded: HashSet::new(),
            chat_tray: None,
            chat_other_input,
            chat_other_target: None,
            chat_edit: None,
            chat_edit_input,
            chat_drafts: HashMap::new(),
            chat_draft_owner: initial_chat_conversation,
            chat_search_input,
            chat_search_query: String::new(),
            chat_search_project_only: false,
            chat_search_hits: Vec::new(),
            chat_find_open: false,
            chat_find_input,
            chat_find_query: String::new(),
            chat_find_index: 0,
            chat_jump_hover: None,
            conversation_delete_confirm: None,
            quit_confirm: false,
            chat_responding: HashSet::new(),
            chat_status: HashMap::new(),
            chat_live: HashMap::new(),
            chat_context_live: HashMap::new(),
            chat_stats_open: false,
            chat_cancel: HashMap::new(),
            chat_turn: HashMap::new(),
            chat_turn_seq: 0,
            chat_permission: HashMap::new(),
            chat_turn_message: HashMap::new(),
            chat_retry: HashMap::new(),
            retry_timer_seq: 0,
            spin_ticking: false,
            chat_save_dirty: false,
            chat_save_timer_active: false,
            pending_writes: None,
            pending_question: None,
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
                secret_blocked: None,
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
        // Reopen the remote project that was active when the app last ran.
        if let Some(key) = remote_startup {
            if let Some(target) = app.target_for_project_key(&key) {
                app.switch_target(target, window, cx);
            } else {
                app.dev_notice = Some(crate::trf!(
                    "找不到远程项目「{key}」对应的主机配置，已打开本地工作区",
                    "No saved host for the remote project {key}; opened the local workspace instead"
                ));
            }
        }
        if app.launch.load_credentials {
            app.load_model_credentials(window, cx);
        }
        let _ = prefs::save_prefs(&app.prefs);
        app.mark_chat_dirty(cx);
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

        // AI input: the composer is multi-line with `submit_on_enter`, so a plain
        // Enter sends the message. Shift+Enter inserts a newline inside the
        // textarea state; ⌘/Ctrl+Enter never inserts one there, so it is inserted
        // here. The send / newline shortcuts are the swapped pair.
        let sub = cx.subscribe_in(
            &app.ws.ai_input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { secondary, shift } = event {
                    // Shift+Enter already inserted a newline in the textarea.
                    if *shift {
                        return;
                    }
                    if *secondary {
                        state.update(cx, |state, cx| state.insert("\n", window, cx));
                        return;
                    }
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

    // ---------------------------------------------------------------------
    // Appearance & language
    // ---------------------------------------------------------------------

    pub fn set_language(&mut self, language: Language, window: &mut Window, cx: &mut Context<Self>) {
        if self.prefs.language == language {
            return;
        }
        self.prefs.language = language;
        crate::i18n::set_language(language);
        // Placeholders are baked into the input states when they are created,
        // so a language switch has to push the new strings in explicitly.
        self.refresh_placeholders(window, cx);
        let _ = prefs::save_prefs(&self.prefs);
        let title = window_title(self);
        window.set_window_title(&title);
        cx.notify();
    }

    /// Re-apply every placeholder that depends on the UI language.
    fn refresh_placeholders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        macro_rules! placeholder {
            ($entity:expr, $zh:literal, $en:literal) => {
                $entity.update(cx, |state, cx| {
                    state.set_placeholder(crate::i18n::tr($zh, $en), window, cx)
                });
            };
        }
        placeholder!(
            self.ws.term_input,
            "输入命令后回车，例如 aiapp dev",
            "Type a command and press Enter, e.g. aiapp dev"
        );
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
                // Entering developer mode lands on the latest chat conversation.
                self.activity = Activity::Chat;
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
        let statuses = self.ws.target().tree_status_map(&self.git.status);
        self.ws.statuses = statuses.clone();
        match self.ws.target().scan_tree(&self.ws.expanded, &statuses) {
            Ok(tree) => {
                self.ws.tree = tree;
                self.ws.tree_error = None;
            }
            Err(err) => {
                self.ws.tree.clear();
                self.ws.tree_error = Some(err);
            }
        }
    }

    pub fn refresh_git(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A remote workspace needs a burst of SSH round-trips (status, log,
        // remote, tree, diff, patches). Running them here froze the window for
        // seconds — most visibly right after approving a permission
        // confirmation. Collect the snapshot in the background instead.
        if self.ws.target().is_remote() {
            self.spawn_remote_refresh(None, window, cx);
            return;
        }
        let target = self.ws.target();
        self.git.status = target.git_status();
        self.git.commits = target.git_log(8);
        self.git.version = git::version();
        self.git.remote = target.git_remote_summary();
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
        let target = self.ws.target();
        if let Some((path, staged)) = self.git.selected.clone() {
            match target.git_diff(&path, staged) {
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
        if self.ws.target().is_remote() {
            self.spawn_remote_refresh(None, window, cx);
            return;
        }
        let target = self.ws.target();
        // Re-scan the remote workspace for repositories (a `git init` in the
        // terminal must show up without reopening the project).
        target.refresh_remote_repos();
        self.ws.title = target.title();
        self.refresh_git(window, cx);
        // Reload open tabs from disk (unless dirty).
        for tab in self.ws.tabs.iter_mut() {
            if !tab.dirty() {
                if let Ok(file) = target.read_text_file(&tab.rel) {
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

    /// Refresh the explorer / Git panel for a remote workspace without blocking
    /// the UI thread. Every field of the snapshot costs one or more SSH
    /// round-trips, so all of it happens on a background thread and the result
    /// is applied in [`App::apply_remote_refresh`]. `attach_patches_for` names
    /// the conversation whose last reply should receive the change summary
    /// (used right after a turn wrote files).
    fn spawn_remote_refresh(
        &mut self,
        attach_patches_for: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = self.ws.target();
        if !target.is_remote() {
            return;
        }
        self.ws_refresh_seq = self.ws_refresh_seq.wrapping_add(1);
        let seq = self.ws_refresh_seq;
        let expanded = self.ws.expanded.clone();
        let selected = self.git.selected.clone();
        let tabs: Vec<(usize, String)> = self
            .ws
            .tabs
            .iter()
            .enumerate()
            .filter(|(_, tab)| !tab.dirty())
            .map(|(index, tab)| (index, tab.rel.clone()))
            .collect();
        let task = cx.background_spawn(async move {
            collect_remote_refresh(target, expanded, selected, tabs, true)
        });
        cx.spawn_in(window, async move |this, cx| {
            let snapshot = task.await;
            let _ = this.update_in(cx, move |this, window, cx| {
                // A newer refresh was queued or the workspace switched while the
                // SSH calls were running: drop this stale snapshot.
                if this.ws_refresh_seq != seq || this.ws.target() != snapshot.target {
                    return;
                }
                this.apply_remote_refresh(snapshot, attach_patches_for, window, cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn apply_remote_refresh(
        &mut self,
        snapshot: RemoteRefresh,
        attach_patches_for: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_remote_title(snapshot.title.clone(), window, cx);
        self.ws.statuses = snapshot.statuses;
        match snapshot.tree {
            Ok(tree) => {
                self.ws.tree = tree;
                self.ws.tree_error = None;
            }
            Err(err) => {
                self.ws.tree.clear();
                self.ws.tree_error = Some(err);
            }
        }
        self.git.status = snapshot.status;
        self.git.commits = snapshot.commits;
        self.git.version = snapshot.version;
        self.git.remote = snapshot.remote;
        self.git.selected = snapshot.selected;
        self.git.diff_stats = snapshot.diff_stats;
        self.git.diff_text = snapshot.diff_text;
        // Reload the open tabs that are not dirty (same rule as the local path).
        let mut active_changed: Option<String> = None;
        for (index, rel, content) in snapshot.tabs {
            let Some(tab) = self.ws.tabs.get_mut(index) else {
                continue;
            };
            if tab.rel != rel || tab.dirty() || tab.content == content {
                continue;
            }
            tab.content = content.clone();
            tab.saved = content;
            if index == self.ws.active_tab {
                active_changed = Some(tab.content.clone());
            }
        }
        if let Some(content) = active_changed {
            self.ws.editor.update(cx, |editor, cx| {
                editor.set_value(content, window, cx);
            });
        }
        if !snapshot.patches.is_empty() {
            match attach_patches_for {
                Some(conversation_id) => {
                    self.attach_patches_to_reply(&conversation_id, snapshot.patches);
                }
                None => self.refresh_ai_patches(snapshot.patches),
            }
        }
        if self.git.message_text.trim().is_empty() {
            self.regenerate_commit_message(window, cx);
        }
        cx.notify();
    }

    pub fn toggle_dir(&mut self, rel: &str, cx: &mut Context<Self>) {
        if !self.ws.expanded.remove(rel) {
            self.ws.expanded.insert(rel.to_string());
        }
        // Expanding a folder on a remote host is an SSH round-trip: scan the
        // tree in the background so the click never stalls the window.
        if self.ws.target().is_remote() {
            self.spawn_remote_tree_refresh(cx);
        } else {
            self.refresh_tree();
        }
        cx.notify();
    }

    /// Re-scan the remote explorer tree off the UI thread.
    fn spawn_remote_tree_refresh(&mut self, cx: &mut Context<Self>) {
        let target = self.ws.target();
        if !target.is_remote() {
            return;
        }
        self.ws_refresh_seq = self.ws_refresh_seq.wrapping_add(1);
        let seq = self.ws_refresh_seq;
        let expanded = self.ws.expanded.clone();
        let status = self.git.status.clone();
        cx.spawn(async move |this, cx| {
            let task = cx.background_spawn(async move {
                let statuses = target.tree_status_map(&status);
                let tree = target.scan_tree(&expanded, &statuses);
                (target, statuses, tree)
            });
            let (target, statuses, tree) = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.ws_refresh_seq != seq || this.ws.target() != target {
                    return;
                }
                this.ws.statuses = statuses;
                match tree {
                    Ok(tree) => {
                        this.ws.tree = tree;
                        this.ws.tree_error = None;
                    }
                    Err(err) => {
                        this.ws.tree.clear();
                        this.ws.tree_error = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn open_file(&mut self, rel: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.ws.tabs.iter().position(|t| t.rel == rel) {
            self.activate_tab(index, window, cx);
            return;
        }
        match self.ws.target().read_text_file(rel) {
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
        match self.ws.target().write_text_file(&tab.rel, &tab.content) {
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
        let target = self.ws.target();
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
                let output = target.run_shell(command);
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

    /// Toggle the per-conversation stats panel.
    pub fn toggle_chat_stats(&mut self, cx: &mut Context<Self>) {
        self.chat_stats_open = !self.chat_stats_open;
        cx.notify();
    }

    /// Estimate the request context split (system prompt + tool definitions +
    /// history) of a conversation.
    ///
    /// Memoized: the estimate rebuilds the whole request (system prompt,
    /// history JSON, tool definitions) and counts its tokens, so it costs
    /// O(conversation). The chat view asks for it on every frame — every
    /// keystroke, every scroll tick, every streaming frame — so recomputing it
    /// each time made a long conversation crawl.
    pub fn estimate_conversation_context(
        &self,
        conversation_id: &str,
    ) -> Option<chat::ContextEstimate> {
        let conv = self.chat.conversation(conversation_id)?;
        let target = self
            .chat
            .find_conversation_project(conversation_id)
            .and_then(|key| self.target_for_project_key(&key))
            .unwrap_or_else(|| self.ws.target());
        let project_context = self.project_prompt_context(conversation_id);
        let root_label = target.display_root();
        let key = context_estimate_key(conv, &root_label, &project_context);
        if let Some(hit) = CONTEXT_ESTIMATE_CACHE.with(|cache| {
            cache
                .borrow()
                .as_ref()
                .filter(|(cached, _)| *cached == key)
                .map(|(_, estimate)| *estimate)
        }) {
            return Some(hit);
        }
        let permission = conv.permission.effective(conv.mode);
        let tools = crate::agent::agent_tool_definitions(permission, conv.mode);
        let messages = build_agent_messages_excluding(conv, &root_label, None, &project_context);
        let breakdown = chat::estimate_messages_tokens(&messages, &tools);
        let estimate = chat::ContextEstimate {
            total: breakdown.total(),
            breakdown,
        };
        CONTEXT_ESTIMATE_CACHE.with(|cache| {
            *cache.borrow_mut() = Some((key, estimate));
        });
        Some(estimate)
    }

    /// Ensure the active workspace has a project and an active conversation.
    pub fn ensure_active_conversation(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        let target = self.ws.target();
        let key = target.project_key();
        let title = self.ws.title.clone();
        let now = chat::now_ms();
        let project_index = match &self.ws.remote {
            Some(remote) => self.chat.ensure_remote_project(
                &key,
                &title,
                chat::RemoteProjectRef {
                    host_name: remote.host_name.clone(),
                    dir: remote.dir.clone(),
                },
                now,
            ),
            None => self.chat.ensure_project(&key, &title, now),
        };
        self.active_project = key;
        if let Some(project) = self.chat.projects.get(project_index) {
            if let Some(id) = project.latest_conversation_id() {
                self.chat.set_active_conversation(&id);
                self.sync_chat_draft(window, cx);
                return Some(id);
            }
        }
        let (name, path) = match self.chat.projects.get(project_index) {
            Some(project) => (project.name.clone(), project.path.clone()),
            None => return None,
        };
        let welcome = vec![AiMessage::ai(crate::trf!("项目「{name}」已创建。\n工作目录：{path}\n描述需求即可开始；需求不明确时我会先向你确认。", "Project {name} created.\nWorking directory: {path}\nDescribe your request to start; if anything is ambiguous I will confirm with you first."))];
        let (permission, mode) = self.project_chat_defaults(project_index);
        let id = self.chat.create_conversation(
            project_index,
            crate::i18n::tr("新对话", "New Chat"),
            permission,
            mode,
            welcome,
            now,
        );
        self.chat.set_active_conversation(&id);
        self.sync_chat_draft(window, cx);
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
        // The text left the composer for good: it is no longer a draft of this
        // chat, so switching away and back must not bring it up again.
        self.chat_drafts.remove(&conversation_id);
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
        // Sending while the model is still streaming interrupts the running
        // turn instead of making the user wait for it to finish.
        if self.chat_responding.contains(&conversation_id) {
            self.interrupt_conversation(&conversation_id, None);
        }
        // An open inline editor is abandoned by a brand new request.
        self.chat_edit = None;
        // A new request supersedes any pending automatic retry in this chat.
        self.chat_retry.remove(&conversation_id);
        if let Some(conv) = self.chat.conversation_mut(&conversation_id) {
            conv.messages.push(AiMessage::user_request(&text));
            conv.updated_at = now;
        }
        self.chat_other_target = None;
        self.chat_tray = None;
        self.dev_notice = None;
        self.dispatch_turn(conversation_id, window, cx);
    }

    /// Send the conversation's last user request to the model: build the
    /// history, launch the background turn and (while the chat still carries a
    /// placeholder title) ask the model for one. Used both by a brand new
    /// message and by an edited message that is sent again.
    fn dispatch_turn(
        &mut self,
        conversation_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = chat::now_ms();
        let config = self.model_config_for_conversation(&conversation_id);
        let Some(config) = config else {
            self.chat_retry.remove(&conversation_id);
            if let Some(conv) = self.chat.conversation_mut(&conversation_id) {
                // No model available to name the chat: keep the first-line
                // fallback title so the conversation is still identifiable.
                if conv.title_is_placeholder() {
                    if let Some(text) = last_user_text(conv) {
                        conv.title = chat::title_from_text(&text);
                    }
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
            self.mark_chat_dirty(cx);
            cx.notify();
            return;
        };
        let target = self.ws.target();
        // The first message no longer names the conversation: the title is
        // generated by the model, with the first line only as a fallback.
        let first_text = self
            .chat
            .conversation(&conversation_id)
            .and_then(last_user_text)
            .unwrap_or_default();
        let provisional_title = chat::title_from_text(&first_text);
        // Project memory + AI team of the owning project go into the prompt.
        let project_context = self.project_prompt_context(&conversation_id);
        let (permission, mode, messages, needs_auto_title) = {
            let Some(conv) = self.chat.conversation_mut(&conversation_id) else {
                return;
            };
            // Requests whose earlier turn was stopped are dispatched again
            // together with the new message, so they count another attempt.
            // The brand new request is the last message and was already
            // counted when it was created.
            let pending: Vec<usize> = conv.pending_user_requests();
            let last = conv.messages.len().saturating_sub(1);
            for index in pending {
                if index < last {
                    conv.messages[index].bump_attempts();
                }
            }
            let needs_auto_title = conv.accepts_auto_title(&provisional_title);
            if needs_auto_title {
                // Shown until the model returns a real title.
                conv.title = chat::title_pending();
            }
            conv.updated_at = now;
            let permission = conv.permission;
            let mode = conv.mode;
            let messages = build_agent_messages(conv, &target.display_root(), &project_context);
            (permission, mode, messages, needs_auto_title)
        };
        self.chat_other_target = None;
        self.chat_tray = None;
        self.dev_notice = None;
        self.mark_chat_dirty(cx);
        let title_config = config.clone();
        self.start_agent_turn(
            conversation_id.clone(),
            config,
            target,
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
                first_text,
                provisional_title,
                window,
                cx,
            );
        }
    }

    /// Rewrite the latest sent user message and send it to the model again.
    /// The message keeps its position in the transcript, the attempt counter
    /// goes up and any reply that already followed it is dropped.
    pub fn submit_edit_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.chat_edit.clone() else {
            return;
        };
        let text = self.chat_edit_input.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        let now = chat::now_ms();
        let Some(conv) = self.chat.conversation_mut(&target.conversation_id) else {
            self.chat_edit = None;
            cx.notify();
            return;
        };
        if !conv.edit_user_message(target.message_index, &text, now) {
            return;
        }
        let conversation_id = target.conversation_id;
        self.chat_edit = None;
        self.chat_edit_input
            .update(cx, |state, cx| state.set_value(String::new(), window, cx));
        // Hand the caret back to the composer once the edit is on its way.
        self.ws
            .ai_input
            .update(cx, |state, cx| state.focus(window, cx));
        // The edited request supersedes a running turn and any pending retry.
        if self.chat_responding.contains(&conversation_id) {
            self.interrupt_conversation(&conversation_id, None);
        }
        self.chat_retry.remove(&conversation_id);
        self.chat_other_target = None;
        self.chat_tray = None;
        self.dev_notice = None;
        self.dispatch_turn(conversation_id, window, cx);
    }

    /// Open the inline editor on a user message, prefilled with its text. Only
    /// the latest request is editable: re-sending an earlier one would discard
    /// every message that followed it.
    pub fn begin_edit_message(
        &mut self,
        message_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(conversation_id) = self.chat.active_conversation.clone() else {
            return;
        };
        if self.chat_responding.contains(&conversation_id) {
            return;
        }
        let Some(conv) = self.chat.conversation(&conversation_id) else {
            return;
        };
        let latest_user = conv
            .messages
            .iter()
            .rposition(|msg| msg.role == Role::User);
        if latest_user != Some(message_index) {
            return;
        }
        let Some(msg) = conv.messages.get(message_index).cloned() else {
            return;
        };
        self.chat_edit = Some(ChatEditTarget {
            conversation_id,
            message_index,
        });
        self.chat_edit_input.update(cx, |state, cx| {
            state.set_value(msg.text.clone(), window, cx);
            state.focus(window, cx);
        });
        cx.notify();
    }

    /// Close the inline editor without sending anything.
    pub fn cancel_edit_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.chat_edit.take().is_none() {
            return;
        }
        self.chat_edit_input
            .update(cx, |state, cx| state.set_value(String::new(), window, cx));
        self.ws
            .ai_input
            .update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    /// Copy `text` to the clipboard and flash the "已复制" label on the copy
    /// chip `key` for a moment. Clicking a copy chip used to be completely
    /// silent, which made it feel like the click did nothing.
    pub fn copy_with_feedback(
        &mut self,
        key: impl Into<String>,
        text: String,
        cx: &mut Context<Self>,
    ) {
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
        let seq = crate::chat_live::mark_chip_copied(&key.into());
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(COPIED_FLASH_MS))
                .await;
            // A newer click owns the label now; leave its state alone.
            if crate::chat_live::clear_chip_copied(seq) {
                let _ = this.update(cx, |_, cx| cx.notify());
            }
        })
        .detach();
        cx.notify();
    }

    /// Mark the conversation store as changed and arm a debounced save.
    ///
    /// `chat_store.json` can be well over 10MB, so serialising and writing it
    /// on every edit — 60+ call sites, some inside the streaming loop — blocked
    /// the UI thread for tens of milliseconds at a time. Instead the flag is
    /// set here, at most one debounce timer is in flight, and the actual write
    /// happens once on a background thread after the edits stop.
    pub fn mark_chat_dirty(&mut self, cx: &mut Context<Self>) {
        self.chat_save_dirty = true;
        if self.chat_save_timer_active {
            return;
        }
        self.chat_save_timer_active = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(CHAT_SAVE_DEBOUNCE_MS))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.chat_save_timer_active = false;
                this.flush_chat_save(cx);
            });
        })
        .detach();
    }

    /// Write the conversation store to disk (on a background thread) if it has
    /// unsaved changes. A failed write leaves the store dirty so the next
    /// change retries it.
    pub fn flush_chat_save(&mut self, cx: &mut Context<Self>) {
        if !self.chat_save_dirty {
            return;
        }
        self.chat_save_dirty = false;
        // Ephemeral runs (the offscreen snapshot harness) must never replace
        // the user's real conversation history.
        if crate::prefs::is_ephemeral() {
            return;
        }
        // Snapshot for the background thread: the UI keeps mutating the live
        // store, so the serialisation needs an owned copy of its own.
        let snapshot = self.chat.clone();
        let path = chat::store_path();
        let task = cx.background_spawn(async move { chat::save_store_to(&path, &snapshot) });
        cx.spawn(async move |this, cx| match task.await {
            Ok(()) => {}
            Err(err) => {
                eprintln!(
                    "{}",
                    crate::trf!(
                        "aiapp: 保存对话记录失败：{err}",
                        "aiapp: failed to save the conversation store: {err}",
                        err = err
                    )
                );
                // Keep the store dirty so the next change retries the write
                // instead of losing the edits silently.
                let _ = this.update(cx, |this, _| this.chat_save_dirty = true);
            }
        })
        .detach();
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
                this.mark_chat_dirty(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn start_agent_turn(
        &mut self,
        conversation_id: String,
        config: ModelConfig,
        target: WorkspaceTarget,
        permission: PermissionMode,
        mode: ChatMode,
        messages: Vec<serde_json::Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let config_for_task = config.clone();
        let target_for_task = target.clone();
        // A fresh turn starts from the mode the user currently has selected;
        // from then on the handle is live so mid-turn switches apply at once.
        let live = self.live_permission(&conversation_id, permission);
        live.set(permission);
        self.launch_agent_turn(
            conversation_id,
            config,
            target,
            permission,
            mode,
            None,
            move |cancel, progress| {
                let tools = crate::agent::agent_tool_definitions(live.get(), mode);
                let messages = crate::agent::compact_messages_if_needed(
                    &config_for_task,
                    messages,
                    &tools,
                    cancel,
                    progress,
                );
                crate::agent::run_with_live_permission(
                    &config_for_task,
                    &target_for_task,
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
        target: WorkspaceTarget,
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
                apply_live_progress(&mut guard, &event);
            }
        });
        let task_slot = live_slot.clone();
        let task = cx.background_spawn(async move {
            let result = run(cancel_for_task.as_ref(), progress_for_task.as_ref());
            let (output, stats) = task_slot
                .lock()
                .map(|guard| {
                    (
                        guard.output.clone(),
                        TurnStats {
                            usage: guard.usage.clone(),
                            last_usage: guard.last_usage.clone(),
                            model_calls: guard.model_calls,
                            context: guard.context,
                            summarized: guard.summarized,
                            dropped: guard.dropped,
                        },
                    )
                })
                .unwrap_or_default();
            done_for_task.store(true, Ordering::SeqCst);
            (result, output, stats)
        });
        cx.spawn_in(window, async move |this, cx| {
            // Streaming text is revealed character by character (typewriter)
            // instead of jumping in whatever chunks the network delivers.
            let mut reveal = crate::chat_live::LiveReveal::default();
            // Frames we keep ticking after the turn finished so a trailing
            // burst finishes revealing instead of landing all at once. Bounded
            // so leftover text can never hold the finished message back.
            const MAX_FLUSH_FRAMES: usize = 45;
            let mut flush_frames = 0usize;
            // Revision of the shared live state already on screen, plus whether
            // the typewriter is still catching up. A tick with nothing new to
            // show (the model thinking, a tool still running) clones nothing
            // and repaints nothing.
            let mut last_revision = u64::MAX;
            let mut pending = false;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(crate::chat_live::REVEAL_TICK_MS))
                    .await;
                let is_done = done_flag.load(Ordering::SeqCst);
                // Snapshot the live state: `Arc::clone` for the timeline, so a
                // tick costs a refcount bump instead of a copy of every round
                // and tool preview the turn has produced so far.
                let fresh = match live_slot.lock() {
                    Ok(guard) if guard.revision != last_revision || is_done => {
                        last_revision = guard.revision;
                        Some(snapshot_live(&guard))
                    }
                    _ => None,
                };
                let live = match fresh {
                    Some(live) => live,
                    None => {
                        if pending {
                            // Still revealing text that already arrived: re-read
                            // it (bounded by MAX_FLUSH_FRAMES once the turn ends).
                            match live_slot.lock() {
                                Ok(guard) => snapshot_live(&guard),
                                Err(_) => break,
                            }
                        } else if is_done {
                            break;
                        } else {
                            continue;
                        }
                    }
                };
                // Typewriter: only the visible prefix lengths are computed here,
                // the streamed buffers themselves are never copied or trimmed.
                let (content_shown, reasoning_shown, still_pending) =
                    reveal.frame(&live.output);
                pending = still_pending;
                let context = live.context;
                if !live.status.is_empty()
                    || !live.output.is_empty()
                    || live.plan.is_some()
                    || live.mode.is_some()
                    || context.is_some()
                {
                    let cid = conversation_id.clone();
                    let status = live.status;
                    let plan = live.plan;
                    let switched_mode = live.mode;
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
                        // The agent switched mode mid-turn (edit -> plan once
                        // the model published a plan): reflect it on the
                        // conversation so the mode selector matches.
                        if let Some(mode) = switched_mode {
                            if let Some(conv) = this.chat.conversation_mut(&cid) {
                                if conv.mode != mode {
                                    conv.mode = mode;
                                    changed = true;
                                }
                            }
                        }
                        // Plan updates from the model are stored on the
                        // conversation so the plan list above the composer
                        // keeps showing the progress (and survives a restart).
                        if let Some(steps) = plan {
                            if let Some(conv) = this.chat.conversation_mut(&cid) {
                                if conv.plan != steps {
                                    conv.plan = steps;
                                    changed = true;
                                }
                            }
                        }
                        // Cheap change check: same shared timeline and same
                        // reveal offsets means nothing to repaint. Comparing
                        // the whole `LiveOutput` (as before) walked every
                        // round, trace and preview on every frame.
                        let view = LiveView {
                            output,
                            content_shown,
                            reasoning_shown,
                        };
                        let live_changed = match this.chat_live.get(&cid) {
                            Some(prev) => {
                                !Arc::ptr_eq(&prev.output, &view.output)
                                    || prev.content_shown != view.content_shown
                                    || prev.reasoning_shown != view.reasoning_shown
                            }
                            None => true,
                        };
                        if live_changed {
                            this.chat_live.insert(cid.clone(), view);
                            changed = true;
                        }
                        if let Some(estimate) = context {
                            if this.chat_context_live.get(&cid) != Some(&estimate) {
                                this.chat_context_live.insert(cid.clone(), estimate);
                                changed = true;
                            }
                        }
                        if changed {
                            cx.notify();
                        }
                    });
                }
                if is_done {
                    flush_frames += 1;
                    if !pending || flush_frames >= MAX_FLUSH_FRAMES {
                        break;
                    }
                }
            }
            let (result, live_output, turn_stats) = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.finish_agent_turn(
                    conversation_id,
                    turn,
                    config,
                    target,
                    permission,
                    mode,
                    live_output,
                    turn_stats,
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
            target,
            permission,
            mode,
            pending,
        } = pending_writes;
        let config_for_task = config.clone();
        let target_for_task = target.clone();
        // Reuse the live handle: it may already hold a newer mode than the one
        // captured when the confirmation card was created.
        let live = self.live_permission(&conversation_id, permission);
        let current = live.get();
        let target_message = self.continuation_target(&conversation_id, message_index);
        self.launch_agent_turn(
            conversation_id,
            config,
            target,
            current,
            mode,
            target_message,
            move |cancel, progress| {
                crate::agent::continue_after_write_with_live_permission(
                    &config_for_task,
                    &target_for_task,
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
            target,
            permission,
            mode,
            pending,
        } = pending_question;
        let config_for_task = config.clone();
        let target_for_task = target.clone();
        let live = self.live_permission(&conversation_id, permission);
        let current = live.get();
        let answer = answer.trim().to_string();
        let target_message = self.continuation_target(&conversation_id, message_index);
        self.launch_agent_turn(
            conversation_id,
            config,
            target,
            current,
            mode,
            target_message,
            move |cancel, progress| {
                crate::agent::continue_after_question_with_live_permission(
                    &config_for_task,
                    &target_for_task,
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

    /// Cancel the in-flight model turn of `conversation_id` and keep whatever
    /// already streamed as an assistant message. `placeholder` is used when
    /// nothing visible arrived yet; `None` then adds no message at all (used
    /// when a new request interrupts the turn). The background curl process is
    /// killed by the cancellation flag and the stale background result is
    /// ignored via the turn generation check.
    ///
    /// The kept message is flagged `interrupted`: it is not an answer, so the
    /// request it belongs to stays pending and the next turn dispatches it
    /// again together with whatever the user sends next.
    ///
    /// Returns true when a turn was actually interrupted.
    fn interrupt_conversation(
        &mut self,
        conversation_id: &str,
        placeholder: Option<&str>,
    ) -> bool {
        if !self.chat_responding.contains(conversation_id) {
            return false;
        }
        if let Some(flag) = self.chat_cancel.get(conversation_id) {
            flag.store(true, Ordering::SeqCst);
        }
        self.chat_responding.remove(conversation_id);
        self.chat_cancel.remove(conversation_id);
        self.chat_status.remove(conversation_id);
        let output = self
            .chat_live
            .remove(conversation_id)
            .map(|view| unwrap_live(view.output))
            .unwrap_or_default();
        self.chat_context_live.remove(conversation_id);
        self.chat_turn.remove(conversation_id);
        self.chat_turn_message.remove(conversation_id);
        self.chat_retry.remove(conversation_id);
        // Keep whatever the model already streamed; only fall back to the
        // placeholder when nothing visible had arrived yet.
        let partial = output.current_text();
        if !partial.is_empty() || placeholder.is_some() {
            if let Some(conv) = self.chat.conversation_mut(conversation_id) {
                let text = if partial.is_empty() {
                    placeholder.unwrap_or_default().to_string()
                } else {
                    partial
                };
                let mut msg = AiMessage::ai_interrupted(text);
                msg.rounds = output.into_rounds();
                conv.messages.push(msg);
                conv.updated_at = chat::now_ms();
            }
        }
        true
    }

    /// Stop button of the composer: cancel the running turn and leave the
    /// stopped request editable in place. The request stays pending, so the
    /// next message sent continues it instead of superseding it.
    pub fn stop_ai_message(&mut self, cx: &mut Context<Self>) {
        let Some(conversation_id) = self.chat.active_conversation.clone() else {
            return;
        };
        if !self.interrupt_conversation(
            &conversation_id,
            Some(crate::i18n::tr(
                "已停止生成。继续发送消息时会接着处理这条需求。",
                "Generation stopped. The next message will continue this request.",
            )),
        ) {
            return;
        }
        self.mark_chat_dirty(cx);
        self.dev_notice = None;
        cx.notify();
    }

    /// Whether the chat page of `conversation_id` is on screen right now, i.e.
    /// the developer shell shows the workbench chat with that conversation.
    fn conversation_on_screen(&self, conversation_id: &str) -> bool {
        self.activity == Activity::Chat
            && self.dev_tab == DevTab::Workbench
            && self.chat.active_conversation.as_deref() == Some(conversation_id)
    }

    /// Flag a conversation whose reply just finished, so the chat list shows a
    /// green dot. Nothing is flagged while the user is looking at that chat.
    fn flag_finished_conversation(&mut self, conversation_id: &str) {
        if self.conversation_on_screen(conversation_id) {
            return;
        }
        self.chat.mark_conversation_unread(conversation_id);
    }

    /// Clear the green dot of the active conversation: it is being viewed.
    /// Called while rendering the chat page so returning from another tab (or
    /// clicking back into the conversation) removes the dot right away.
    pub fn clear_active_conversation_unread(&mut self, cx: &mut Context<Self>) {
        let Some(conversation_id) = self.chat.active_conversation.clone() else {
            return;
        };
        if self.chat.mark_conversation_read(&conversation_id) {
            self.mark_chat_dirty(cx);
        }
    }

    /// Whether any conversation is executing right now (a spinner is shown for
    /// it in the chat list).
    fn has_running_chat_turn(&self) -> bool {
        !self.chat_responding.is_empty()
            || self.chat_retry.values().any(retry_counting_down)
    }

    /// Titles of the executing conversations, in the order the chat list shows
    /// them (project order, then conversation order inside the project).
    pub fn running_conversation_titles(&self) -> Vec<String> {
        let ids = executing_chat_ids(&self.chat_responding, &self.chat_retry);
        titles_in_chat_list_order(&self.chat, &ids)
    }

    /// A window close was requested. While a conversation is still executing,
    /// keep the window open and raise the confirmation dialog instead: closing
    /// would kill the turn (and its in-flight edits) mid-way.
    ///
    /// Returns whether the close was held back.
    fn request_close_confirm(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.has_running_chat_turn() {
            return false;
        }
        if !self.quit_confirm {
            self.quit_confirm = true;
            // The dialog owns the keyboard while it is up (Esc = cancel).
            window.focus(&self.quit_confirm_focus, cx);
            cx.notify();
        }
        true
    }

    /// Whether the close-confirmation dialog should be on screen. The warning
    /// only makes sense while something is still executing, so it dismisses
    /// itself once the last running conversation finishes.
    pub fn quit_confirm_visible(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.quit_confirm && !self.has_running_chat_turn() {
            self.quit_confirm = false;
            // The dialog held the keyboard: hand it back to the composer.
            if self.screen == Screen::Developer {
                self.focus_chat_input(window, cx);
            }
        }
        self.quit_confirm
    }

    /// "关闭客户端" of the close confirmation: really quit the app.
    pub fn confirm_quit(&mut self, cx: &mut Context<Self>) {
        self.quit_confirm = false;
        cx.quit();
    }

    /// "取消" of the close confirmation: stay in the app, the executing turns
    /// keep running.
    pub fn cancel_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.quit_confirm = false;
        // Hand the keyboard back to the composer: the dialog took the focus.
        if self.screen == Screen::Developer {
            self.focus_chat_input(window, cx);
        } else {
            cx.notify();
        }
    }

    /// Whether a spinner is on screen: a chat turn in flight, a failed turn
    /// waiting for its automatic retry, or a remote connection being tested.
    fn spinner_running(&self) -> bool {
        self.has_running_chat_turn() || self.remote.testing
    }

    /// Keep the window repainting while a spinner is on screen.
    ///
    /// [`crate::ui::spinning_icon`] takes its angle from the wall clock, so the
    /// icon only turns when the window repaints. gpui's own `with_animation`
    /// was tried first: it asks for an animation frame, yet the icon stayed
    /// still in the running app, so the repaints are driven here instead.
    /// Called while rendering the developer shell, which draws every spinner;
    /// the ticker stops as soon as nothing is spinning and the next render
    /// starts it again.
    pub fn ensure_spin_ticker(&mut self, cx: &mut Context<Self>) {
        if self.spin_ticking || !self.spinner_running() {
            return;
        }
        self.spin_ticking = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(SPIN_TICK_MS))
                    .await;
                let keep_going = this
                    .update(cx, |this, cx| {
                        if this.spinner_running() {
                            cx.notify();
                            true
                        } else {
                            this.spin_ticking = false;
                            false
                        }
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_agent_turn(
        &mut self,
        conversation_id: String,
        turn: u64,
        config: ModelConfig,
        ws_target: WorkspaceTarget,
        permission: PermissionMode,
        mode: ChatMode,
        live_output: Arc<LiveOutput>,
        turn_stats: TurnStats,
        result: Result<crate::agent::AgentResult, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Record token usage and model calls even when the turn was superseded:
        // the tokens were really spent.
        if turn_stats.model_calls > 0 || !turn_stats.usage.is_zero() {
            if let Some(conv) = self.chat.conversation_mut(&conversation_id) {
                conv.stats
                    .record_usage(turn_stats.model_calls, &turn_stats.usage);
                conv.stats.record_last_request(&turn_stats.last_usage);
            }
        }
        if self.chat_turn.get(&conversation_id).copied() != Some(turn) {
            self.mark_chat_dirty(cx);
            return;
        }
        // The model may have switched the mode mid-turn (edit -> plan once it
        // published a plan); continue with what the conversation says now.
        let mode = self
            .chat
            .conversation(&conversation_id)
            .map(|conv| conv.mode)
            .unwrap_or(mode);
        self.chat_turn.remove(&conversation_id);
        self.chat_cancel.remove(&conversation_id);
        self.chat_status.remove(&conversation_id);
        self.chat_responding.remove(&conversation_id);
        self.chat_live.remove(&conversation_id);
        self.chat_context_live.remove(&conversation_id);
        let rounds = unwrap_live(live_output).into_rounds();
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
                            conversation_id: conversation_id.clone(),
                            message_index,
                            config,
                            target: ws_target.clone(),
                            permission,
                            mode,
                            pending: question,
                        });
                    }
                    if outcome.wrote_files && self.ws.target() == ws_target {
                        self.refresh_workspace(window, cx);
                    }
                    self.record_turn_context(&conversation_id, &turn_stats);
                    self.mark_chat_dirty(cx);
                    cx.notify();
                    return;
                }
                if let Some(pending) = outcome.pending_write {
                    let only_commands = pending
                        .calls
                        .iter()
                        .all(|call| call.name == "run_command");
                    let mut items: Vec<String> = Vec::new();
                    // Raw command texts of this request, used to mark the
                    // high-risk keywords inside the approval card.
                    let mut commands: Vec<String> = Vec::new();
                    for call in &pending.calls {
                        let parsed = serde_json::from_str::<serde_json::Value>(&call.arguments).ok();
                        if call.name == "run_command" {
                            if let Some(command) = parsed
                                .as_ref()
                                .and_then(|value| value.get("command"))
                                .and_then(serde_json::Value::as_str)
                            {
                                commands.push(command.to_string());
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
                    let highlights = confirmation_highlights(&question, &commands);
                    let confirmation =
                        RequirementConfirmation::permission(question, options)
                            .with_highlights(highlights);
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
                                msg.set_pending_confirmation(confirmation.clone());
                                msg.commit_prompt = false;
                                conv.updated_at = chat::now_ms();
                            }
                            _ => {
                                let mut msg = AiMessage::ai(outcome.text);
                                append_rounds(&mut msg, rounds, &outcome.reasoning);
                                msg.set_pending_confirmation(confirmation.clone());
                                conv.messages.push(msg);
                                conv.updated_at = chat::now_ms();
                                message_index = Some(conv.messages.len() - 1);
                            }
                        }
                    }
                    if let Some(message_index) = message_index {
                        self.pending_writes = Some(PendingWrites {
                            conversation_id: conversation_id.clone(),
                            message_index,
                            config,
                            target: ws_target.clone(),
                            permission,
                            mode,
                            pending,
                        });
                    }
                    if outcome.wrote_files && self.ws.target() == ws_target {
                        self.refresh_workspace(window, cx);
                    }
                    self.record_turn_context(&conversation_id, &turn_stats);
                    self.mark_chat_dirty(cx);
                    cx.notify();
                    return;
                }

                let wrote_files = outcome.wrote_files;
                // Remote targets compute the change summary with the background
                // refresh below: doing it here would run one SSH `git diff` per
                // changed file on the UI thread.
                let patches = if wrote_files && !ws_target.is_remote() {
                    let status = ws_target.git_status();
                    patches_from_status(&ws_target, &status)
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
                // The reply is complete: flag a green dot unless the user is
                // watching this conversation right now.
                self.flag_finished_conversation(&conversation_id);
                self.record_turn_context(&conversation_id, &turn_stats);
                self.mark_chat_dirty(cx);
                if wrote_files && self.ws.target() == ws_target {
                    if ws_target.is_remote() {
                        // Refresh off the UI thread and hand the change summary
                        // to the reply that just wrote files.
                        self.spawn_remote_refresh(Some(conversation_id.clone()), window, cx);
                    } else {
                        self.refresh_workspace(window, cx);
                    }
                }
                cx.notify();
            }
            Err(err) => {
                let cancelled = err == crate::model_api::REQUEST_CANCELLED;
                let text = if cancelled {
                    crate::i18n::tr(
                        "已停止生成。继续发送消息时会接着处理这条需求。",
                        "Generation stopped. The next message will continue this request.",
                    )
                    .to_string()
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
                            // A cancelled turn is not an answer either: the
                            // request stays pending for the next message.
                            msg.interrupted = cancelled;
                            conv.updated_at = chat::now_ms();
                            error_index = Some(index);
                        }
                        _ => {
                            let mut msg = if cancelled {
                                AiMessage::ai_interrupted(text)
                            } else {
                                AiMessage::ai(text)
                            };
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
                self.record_turn_context(&conversation_id, &turn_stats);
                self.mark_chat_dirty(cx);
                cx.notify();
            }
        }
    }

    /// Store the context split reported by the turn that just finished, keyed
    /// to the conversation's current message count, plus how many earlier
    /// messages the turn had to summarize away or drop to fit the model window
    /// (so the composer can warn that the context was insufficient).
    fn record_turn_context(&mut self, conversation_id: &str, stats: &TurnStats) {
        let Some(conv) = self.chat.conversation_mut(conversation_id) else {
            return;
        };
        if let Some(estimate) = stats.context {
            conv.stats.last_breakdown = estimate.breakdown;
            conv.stats.last_message_count = conv.messages.len();
        }
        conv.stats.last_summarized = stats.summarized;
        conv.stats.last_dropped = stats.dropped;
    }

    /// Retry the failed model call of the active conversation right away.
    pub fn retry_failed_ai_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(conversation_id) = self.chat.active_conversation.clone() else {
            return;
        };
        if !self.chat_retry.contains_key(&conversation_id) {
            // The retry state lives in memory only. After a restart (or any
            // reload from disk) the failed reply is still there but its state
            // is gone, so rebuild one from the error text and keep the button
            // working.
            let failed_index = self
                .chat
                .conversation(&conversation_id)
                .and_then(|conv| {
                    let last = conv.messages.last()?;
                    (last.role == Role::Ai && is_model_error_text(&last.text))
                        .then(|| conv.messages.len() - 1)
                });
            let Some(message_index) = failed_index else {
                return;
            };
            self.chat_retry.insert(
                conversation_id.clone(),
                RetryState {
                    message_index,
                    // Automatic retries are already spent; the manual button
                    // stays available from here on.
                    auto_attempts: AUTO_RETRY_MAX,
                    seconds_left: None,
                    timer_id: 0,
                },
            );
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
    /// Resolve a project key (local path or `ssh://host/dir`) to a workspace
    /// target, rebuilding the remote connection from saved prefs + credentials.
    pub fn target_for_project_key(&self, key: &str) -> Option<WorkspaceTarget> {
        if let Some(project) = self.chat.projects.iter().find(|p| p.path == key) {
            if let Some(remote) = &project.remote {
                return self.remote_target_for(&remote.host_name, &remote.dir);
            }
        }
        // Keys of absolute remote directories can be rebuilt without the chat
        // store (needed to restore a remote workspace at startup).
        if let Some((host_name, dir)) = parse_remote_project_key(key) {
            return self.remote_target_for(&host_name, &dir);
        }
        if key.starts_with("ssh://") {
            return None;
        }
        Some(WorkspaceTarget::Local(PathBuf::from(key)))
    }

    /// Build a remote target from a saved host name + remote directory.
    fn remote_target_for(&self, host_name: &str, dir: &str) -> Option<WorkspaceTarget> {
        let host = self
            .prefs
            .hosts
            .iter()
            .find(|h| h.name == host_name)
            .cloned()?;
        let password = crate::credentials::read_ssh_password(&host.name);
        Some(WorkspaceTarget::Remote(RemoteTarget {
            host_name: host.name.clone(),
            host,
            dir: dir.to_string(),
            password,
        }))
    }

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
        let config = self.model_config_for_conversation(&conversation_id);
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
        let target = self
            .chat
            .find_conversation_project(conversation_id)
            .and_then(|key| self.target_for_project_key(&key))
            .unwrap_or_else(|| self.ws.target());
        let project_context = self.project_prompt_context(conversation_id);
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
            let messages =
                build_agent_messages_excluding(
                    conv,
                    &target.display_root(),
                    Some(message_index),
                    &project_context,
                );
            (permission, mode, messages)
        };
        if let Some(state) = self.chat_retry.get_mut(conversation_id) {
            state.auto_attempts = state.auto_attempts.saturating_add(1);
            state.seconds_left = None;
            state.timer_id = 0;
        }
        self.mark_chat_dirty(cx);
        self.chat_other_target = None;
        self.chat_tray = None;
        self.dev_notice = None;
        let config_for_task = config.clone();
        let target_for_task = target.clone();
        let live = self.live_permission(conversation_id, permission);
        live.set(permission);
        self.launch_agent_turn(
            conversation_id.to_string(),
            config,
            target,
            permission,
            mode,
            Some(message_index),
            move |cancel, progress| {
                let tools = crate::agent::agent_tool_definitions(live.get(), mode);
                let messages = crate::agent::compact_messages_if_needed(
                    &config_for_task,
                    messages,
                    &tools,
                    cancel,
                    progress,
                );
                crate::agent::run_with_live_permission(
                    &config_for_task,
                    &target_for_task,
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
        self.mark_chat_dirty(cx);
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

    /// Point the composer at the draft of the conversation that is now active,
    /// stashing the text typed for the conversation being left. Every path that
    /// changes `chat.active_conversation` calls this, so a half-written message
    /// stays with its own chat instead of leaking into the next one. Unsent
    /// drafts live in memory only; nothing is written to the chat store.
    pub fn sync_chat_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let active = self.chat.active_conversation.clone();
        if self.chat_draft_owner == active {
            return;
        }
        let typed = self.ws.ai_input.read(cx).value().to_string();
        let draft = swap_composer_draft(
            &mut self.chat_drafts,
            &mut self.chat_draft_owner,
            active,
            &typed,
        );
        let caret = draft_caret_position(&draft);
        self.ws.ai_input.update(cx, |state, cx| {
            state.set_value(draft, window, cx);
            if let Some(caret) = caret {
                state.set_cursor_position(caret, window, cx);
            }
        });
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
        self.mark_chat_dirty(cx);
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
                    self.mark_chat_dirty(cx);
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
                    cx,
                );
                self.continue_question_turn(pending, &answer, window, cx);
                resumed = true;
            }
            // Clear any stale pending card so the "pending" marker never
            // lingers after switching away from "ask every time".
            if !resumed && mode != PermissionMode::Ask && !has_pending_question {
                if let Some(conv) = self.chat.conversation_mut(&conversation_id) {
                    if conv.resolve_pending_confirmations(mode.label()) {
                        self.mark_chat_dirty(cx);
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
            self.mark_chat_dirty(cx);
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
                cx,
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
                self.mark_chat_dirty(cx);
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
            self.record_confirmation_answer(&conversation_id, message_index, &answer, false, cx);
            self.continue_question_turn(pending, &answer, window, cx);
            cx.notify();
            return;
        }
        match self.resolve_legacy_confirmation(&conversation_id, message_index, &answer, false) {
            Ok(()) => {
                self.chat_other_target = None;
                self.mark_chat_dirty(cx);
                self.start_model_turn_for_conversation(conversation_id, window, cx);
            }
            Err(err) => {
                self.dev_notice = Some(err);
            }
        }
        cx.notify();
    }

    /// Message a confirmation continuation merges into: the reply that holds
    /// the confirmation card, but only while it is still the last message of
    /// the conversation. A custom "其他" answer appends a user message after
    /// that reply, so the continuation has to start a new reply after it —
    /// otherwise the answer would end up below the whole continuation once the
    /// turn finishes.
    fn continuation_target(&self, conversation_id: &str, message_index: usize) -> Option<usize> {
        self.chat
            .conversation(conversation_id)
            .and_then(|conv| continuation_target_index(&conv.messages, message_index))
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
        cx: &mut Context<Self>,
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
        self.mark_chat_dirty(cx);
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
        let config = self.model_config_for_conversation(&conversation_id);
        let Some(config) = config else {
            if let Some(conv) = self.chat.conversation_mut(&conversation_id) {
                conv.messages.push(AiMessage::ai(crate::i18n::tr(
                    "尚未配置可用的大模型 API（设置 → 大模型 API），无法继续执行。请先配置 API Key。",
                    "No usable model API is configured (Settings → Model API), so the task cannot continue. Configure an API key first.",
                )));
                conv.updated_at = chat::now_ms();
            }
            self.mark_chat_dirty(cx);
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
        let target = self.ws.target();
        self.chat_retry.remove(&conversation_id);
        let project_context = self.project_prompt_context(&conversation_id);
        let (permission, mode, messages) = {
            let Some(conv) = self.chat.conversation_mut(&conversation_id) else {
                return;
            };
            conv.updated_at = chat::now_ms();
            let permission = conv.permission;
            let mode = conv.mode;
            let messages = build_agent_messages(conv, &target.display_root(), &project_context);
            (permission, mode, messages)
        };
        self.chat_other_target = None;
        self.chat_tray = None;
        self.dev_notice = None;
        self.mark_chat_dirty(cx);
        self.start_agent_turn(
            conversation_id,
            config,
            target,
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
        let (permission, mode) = self.project_chat_defaults(project_index);
        let id = self.chat.create_conversation(
            project_index,
            crate::i18n::tr("新对话", "New Chat"),
            permission,
            mode,
            welcome,
            now,
        );
        self.chat.set_active_conversation(&id);
        // A brand-new chat starts with an empty composer; whatever was typed
        // for the previous chat stays with that chat.
        self.sync_chat_draft(window, cx);
        self.chat_other_target = None;
        self.chat_tray = None;
        self.mark_chat_dirty(cx);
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
        let current_key = self.ws.target().project_key();
        if path != current_key && !self.switch_to_project_key(path, window, cx) {
            return;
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
        let current_key = self.ws.target().project_key();
        if project_path != current_key && !self.switch_to_project_key(&project_path, window, cx) {
            return;
        }
        // A chat picked from search can sit past the preview limit: expand its
        // group so the selected row is actually on screen.
        let hidden_by_preview = self
            .chat
            .projects
            .iter()
            .find(|p| p.path == project_path)
            .and_then(|p| p.conversation_rank(conversation_id))
            .is_some_and(chat::rank_is_hidden_by_preview);
        if self.chat.set_active_conversation(conversation_id) {
            if hidden_by_preview {
                self.chat_expanded.insert(project_path.clone());
            }
            self.active_project = project_path;
            self.chat_other_target = None;
            // The inline editor belongs to the conversation it was opened in.
            self.chat_edit = None;
            self.chat_tray = None;
            self.chat_find_index = 0;
            // Opening the conversation clears its "finished reply" dot.
            self.chat.mark_conversation_read(conversation_id);
            if self.chat_search_project_only {
                self.refresh_chat_search();
            }
            self.mark_chat_dirty(cx);
            self.dev_tab = DevTab::Workbench;
            self.activity = Activity::Chat;
        }
        // The composer follows the conversation: its own draft (or an empty box)
        // replaces whatever was typed for the chat we just left.
        self.sync_chat_draft(window, cx);
        self.focus_chat_input(window, cx);
    }

    pub fn toggle_project_group(&mut self, path: &str, cx: &mut Context<Self>) {
        self.project_menu = None;
        if !self.chat_collapsed.remove(path) {
            self.chat_collapsed.insert(path.to_string());
            // Collapsing the whole group resets it to the default preview:
            // re-opening the project shows the newest chats again.
            self.chat_expanded.remove(path);
        }
        cx.notify();
    }

    /// Show every conversation of a project group ("更多") or go back to the
    /// default preview of [`chat::CONVERSATION_PREVIEW_LIMIT`] chats ("收起").
    pub fn set_conversation_group_expanded(
        &mut self,
        path: &str,
        expanded: bool,
        cx: &mut Context<Self>,
    ) {
        self.project_menu = None;
        let changed = if expanded {
            self.chat_expanded.insert(path.to_string())
        } else {
            self.chat_expanded.remove(path)
        };
        if changed {
            cx.notify();
        }
    }

    // ---------------------------------------------------------------------
    // Conversation content search (sidebar) + in-chat find bar
    // ---------------------------------------------------------------------

    /// Recompute the sidebar search hits for the current query and scope.
    pub fn refresh_chat_search(&mut self) {
        if self.chat_search_query.trim().is_empty() {
            self.chat_search_hits.clear();
            return;
        }
        let scope = if self.chat_search_project_only {
            Some(self.active_project.as_str())
        } else {
            None
        };
        self.chat_search_hits =
            chat::search_conversations(&self.chat.projects, &self.chat_search_query, scope, 60);
    }

    pub fn set_chat_search_query(&mut self, query: String, cx: &mut Context<Self>) {
        self.chat_search_query = query;
        self.refresh_chat_search();
        cx.notify();
    }

    /// Switch the sidebar search between "this project" and "all projects".
    pub fn toggle_chat_search_scope(&mut self, cx: &mut Context<Self>) {
        self.chat_search_project_only = !self.chat_search_project_only;
        self.refresh_chat_search();
        cx.notify();
    }

    pub fn clear_chat_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.chat_search_query.clear();
        self.chat_search_hits.clear();
        set_input(&self.chat_search_input, "", window, cx);
        cx.notify();
    }

    /// Open a sidebar search hit: select its conversation and highlight the
    /// same term inside it with the find bar.
    pub fn open_chat_search_hit(
        &mut self,
        conversation_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_conversation(conversation_id, window, cx);
        let query = self.chat_search_query.clone();
        if query.trim().is_empty() {
            return;
        }
        self.chat_find_open = true;
        self.chat_find_query = query.clone();
        self.chat_find_index = 0;
        set_input(&self.chat_find_input, &query, window, cx);
        self.release_chat_scroll();
        cx.notify();
    }

    /// Jumping to a match must not be pulled back to the bottom by the
    /// streaming auto-scroll pin of the message list.
    fn release_chat_scroll(&self) {
        if let Some(conv_id) = self.chat.active_conversation.clone() {
            crate::chat_live::release_scroll(&format!("{conv_id}:page"));
        }
    }

    pub fn toggle_chat_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.chat_find_open = !self.chat_find_open;
        if self.chat_find_open {
            self.chat_find_input
                .update(cx, |state, cx| state.focus(window, cx));
        } else {
            self.chat_find_query.clear();
            self.chat_find_index = 0;
            set_input(&self.chat_find_input, "", window, cx);
        }
        cx.notify();
    }

    pub fn set_chat_find_query(&mut self, query: String, cx: &mut Context<Self>) {
        self.chat_find_query = query;
        self.chat_find_index = 0;
        if !self.chat_find_query.trim().is_empty() {
            self.release_chat_scroll();
        }
        cx.notify();
    }

    /// Number of matches of the in-chat find bar in the active conversation.
    pub fn chat_find_total(&self) -> usize {
        if self.chat_find_query.trim().is_empty() {
            return 0;
        }
        self.active_conversation()
            .map(|conv| {
                chat::conversation_find_matches(&conv.messages, &self.chat_find_query).len()
            })
            .unwrap_or(0)
    }

    /// Move the in-chat find bar to the next / previous match (wraps around).
    pub fn step_chat_find(&mut self, forward: bool, cx: &mut Context<Self>) {
        let total = self.chat_find_total();
        if total == 0 {
            self.chat_find_index = 0;
        } else {
            // The stored index can be stale after the query or the conversation
            // changed, so clamp it to the current match list first.
            let current = self.chat_find_index.min(total - 1);
            self.chat_find_index = if forward {
                (current + 1) % total
            } else {
                (current + total - 1) % total
            };
        }
        self.release_chat_scroll();
        cx.notify();
    }

    // ---------------------------------------------------------------------
    // Conversation deletion
    // ---------------------------------------------------------------------

    /// Sidebar "删除对话": ask for confirmation before dropping the record.
    pub fn request_delete_conversation(
        &mut self,
        conversation_id: &str,
        cx: &mut Context<Self>,
    ) {
        self.conversation_delete_confirm = Some(conversation_id.to_string());
        cx.notify();
    }

    pub fn cancel_delete_conversation(&mut self, cx: &mut Context<Self>) {
        self.conversation_delete_confirm = None;
        cx.notify();
    }

    /// Delete one conversation: its messages and the related caches are
    /// dropped, while the project and the files on disk stay untouched. The
    /// active conversation falls back to the newest chat of the same project.
    pub fn delete_conversation(
        &mut self,
        conversation_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.conversation_delete_confirm = None;
        let title = self
            .chat
            .conversation(conversation_id)
            .map(|conv| conv.title.clone())
            .unwrap_or_default();
        // Stop a reply that is still streaming for the deleted chat.
        if let Some(cancel) = self.chat_cancel.remove(conversation_id) {
            cancel.store(true, Ordering::SeqCst);
        }
        if self.chat.remove_conversation(conversation_id).is_none() {
            return;
        }
        self.chat_live.remove(conversation_id);
        self.chat_status.remove(conversation_id);
        self.chat_responding.remove(conversation_id);
        self.chat_retry.remove(conversation_id);
        self.chat_permission.remove(conversation_id);
        self.chat_turn.remove(conversation_id);
        self.chat_turn_message.remove(conversation_id);
        // The deleted chat's unsent draft goes with it.
        self.chat_drafts.remove(conversation_id);
        if self.chat_draft_owner.as_deref() == Some(conversation_id) {
            // Deleting the chat the composer belongs to drops its text too,
            // instead of carrying it over into the chat that becomes active.
            self.chat_draft_owner = None;
            self.ws
                .ai_input
                .update(cx, |state, cx| state.set_value(String::new(), window, cx));
        }
        if self
            .chat_other_target
            .as_ref()
            .is_some_and(|target| target.conversation_id == conversation_id)
        {
            self.chat_other_target = None;
        }
        if self
            .chat_edit
            .as_ref()
            .is_some_and(|target| target.conversation_id == conversation_id)
        {
            self.chat_edit = None;
        }
        self.chat_find_index = 0;
        self.refresh_chat_search();
        // The active conversation falls back to the newest chat of the project;
        // the composer follows it.
        self.sync_chat_draft(window, cx);
        self.mark_chat_dirty(cx);
        self.dev_notice = Some(crate::trf!(
            "已删除对话「{title}」",
            "Deleted chat \"{title}\""
        ));
        cx.notify();
    }

    // ---------------------------------------------------------------------
    // Project detail page + project menu actions
    // ---------------------------------------------------------------------

    /// Default permission / chat mode for a new conversation in a project,
    /// taken from the project's AI team configuration when it is set.
    fn project_chat_defaults(&self, project_index: usize) -> (PermissionMode, ChatMode) {
        self.chat
            .projects
            .get(project_index)
            .map(|project| {
                (
                    project.team.permission.unwrap_or_default(),
                    project.team.mode.unwrap_or_default(),
                )
            })
            .unwrap_or_default()
    }

    /// Prompt fragment of the project that owns a conversation (its memory and
    /// AI team). Empty when the conversation has no project or nothing is set.
    fn project_prompt_context(&self, conversation_id: &str) -> String {
        self.chat
            .find_conversation_project(conversation_id)
            .and_then(|key| self.chat.projects.iter().find(|p| p.path == key))
            .map(|project| project.prompt_context())
            .unwrap_or_default()
    }

    /// Model configuration used for a conversation: the project's own model
    /// choice when it has one, otherwise the globally active model. `None`
    /// when the chosen model cannot actually be called.
    fn model_config_for_conversation(&self, conversation_id: &str) -> Option<ModelConfig> {
        if let Some(key) = self.chat.find_conversation_project(conversation_id) {
            if let Some(project) = self.chat.projects.iter().find(|p| p.path == key) {
                let id = project.team.model_id.trim();
                if !id.is_empty() {
                    if let Some(model) = self.prefs.models.iter().find(|m| m.id == id) {
                        return Some(model.clone()).filter(model_ready);
                    }
                }
            }
        }
        self.prefs
            .active_model_config()
            .cloned()
            .filter(model_ready)
    }

    /// Open the project detail page (AI team / memory / files / artifacts).
    pub fn open_project_detail(
        &mut self,
        path: &str,
        tab: ProjectTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.project_menu = None;
        let memory = self
            .chat
            .projects
            .iter()
            .find(|p| p.path == path)
            .map(|p| p.memory.clone())
            .unwrap_or_default();
        self.project_memory_input
            .update(cx, |state, cx| state.set_value(memory, window, cx));
        self.project_detail = Some(ProjectDetail {
            path: path.to_string(),
            tab,
            artifacts: Vec::new(),
            artifacts_error: None,
            artifacts_loaded: false,
            config_files: Vec::new(),
        });
        self.dev_tab = DevTab::Project;
        self.refresh_project_detail();
        cx.notify();
    }

    /// Re-scan the artifacts directory and the config files of the open
    /// project. Cheap enough to call on every tab switch.
    pub fn refresh_project_detail(&mut self) {
        let Some(detail) = self.project_detail.as_ref() else {
            return;
        };
        let path = detail.path.clone();
        let artifacts_dir = prefs::project_artifacts_dir(&path);
        let (artifacts, artifacts_error) = scan_artifacts_dir(&artifacts_dir);
        let config_files = project_config_files(&path);
        if let Some(state) = self.project_detail.as_mut() {
            state.artifacts = artifacts;
            state.artifacts_error = artifacts_error;
            state.artifacts_loaded = true;
            state.config_files = config_files;
        }
    }

    pub fn set_project_tab(&mut self, tab: ProjectTab, cx: &mut Context<Self>) {
        if let Some(detail) = self.project_detail.as_mut() {
            detail.tab = tab;
        }
        self.refresh_project_detail();
        cx.notify();
    }

    /// Leave the project detail page (back to the chat / workbench).
    pub fn close_project_detail(&mut self, cx: &mut Context<Self>) {
        self.project_detail = None;
        if self.dev_tab == DevTab::Project {
            self.dev_tab = DevTab::Workbench;
        }
        cx.notify();
    }

    /// Sidebar "浏览文件": open the project in the code workbench explorer.
    pub fn browse_project_files(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.project_menu = None;
        let current_key = self.ws.target().project_key();
        if path != current_key && !self.switch_to_project_key(path, window, cx) {
            return;
        }
        self.dev_tab = DevTab::Workbench;
        self.activity = Activity::Code;
        cx.notify();
    }

    /// Sidebar "打开终端": switch to the project and land in a terminal that is
    /// already sitting in the project's working directory.
    pub fn open_project_terminal(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.project_menu = None;
        let current_key = self.ws.target().project_key();
        if path != current_key && !self.switch_to_project_key(path, window, cx) {
            return;
        }
        self.dev_tab = DevTab::Workbench;
        self.activity = Activity::Code;
        self.ws.term_tab = TermTab::Terminal;
        // Every command runs with the workspace root as its working directory,
        // so show the automatic `cd` instead of leaving the terminal blank.
        let dir = self.ws.target().display_root();
        self.ws
            .term_lines
            .push(TermLine::new(format!("$ cd {dir}"), LineKind::Prompt));
        self.ws
            .term_input
            .update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    /// Open one file of a project in the code workbench editor (used by the
    /// file configuration list on the project detail page).
    pub fn open_project_file(
        &mut self,
        path: &str,
        rel: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current_key = self.ws.target().project_key();
        if path != current_key && !self.switch_to_project_key(path, window, cx) {
            return;
        }
        self.dev_tab = DevTab::Workbench;
        self.activity = Activity::Code;
        self.open_file(rel, window, cx);
        cx.notify();
    }

    /// Sidebar "查看产物": project detail page on the artifacts tab.
    pub fn open_project_artifacts(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_project_detail(path, ProjectTab::Artifacts, window, cx);
    }

    /// Sidebar "删除项目": ask for confirmation before dropping the history.
    pub fn request_delete_project(&mut self, path: &str, cx: &mut Context<Self>) {
        self.project_menu = None;
        self.project_delete_confirm = Some(path.to_string());
        cx.notify();
    }

    pub fn cancel_delete_project(&mut self, cx: &mut Context<Self>) {
        self.project_delete_confirm = None;
        cx.notify();
    }

    /// Delete a project: its conversation history and related caches are
    /// dropped, while the files on disk are left untouched.
    pub fn delete_project(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.project_delete_confirm = None;
        self.project_menu = None;
        let removed = self.chat.remove_project(path);
        for id in &removed {
            self.chat_live.remove(id);
            self.chat_status.remove(id);
            self.chat_responding.remove(id);
            self.chat_retry.remove(id);
            self.chat_cancel.remove(id);
            self.chat_permission.remove(id);
            self.chat_turn.remove(id);
            self.chat_turn_message.remove(id);
            // Unsent drafts of the dropped chats are dropped with them.
            self.chat_drafts.remove(id);
            if self.chat_draft_owner.as_deref() == Some(id.as_str()) {
                // The composer belonged to a chat that no longer exists: its
                // text must not follow us into another conversation.
                self.chat_draft_owner = None;
                self.ws
                    .ai_input
                    .update(cx, |state, cx| state.set_value(String::new(), window, cx));
            }
        }
        self.chat_collapsed.remove(path);
        self.chat_expanded.remove(path);
        if self.project_detail.as_ref().is_some_and(|d| d.path == path) {
            self.project_detail = None;
            if self.dev_tab == DevTab::Project {
                self.dev_tab = DevTab::Workbench;
            }
        }
        if self.active_project == path {
            self.active_project = self
                .chat
                .projects
                .iter()
                .max_by_key(|p| p.last_opened_at)
                .map(|p| p.path.clone())
                .unwrap_or_default();
        }
        // Dropping the active chat moves the selection elsewhere; the composer
        // shows the draft of whichever conversation ends up active.
        self.sync_chat_draft(window, cx);
        self.mark_chat_dirty(cx);
        self.refresh_chat_search();
        self.dev_notice = Some(crate::trf!(
            "已删除项目「{path}」的对话记录（文件未被删除）",
            "Deleted the chat history of \"{path}\" (files were kept)"
        ));
        cx.notify();
    }

    /// Persist the project memory text edited on the detail page.
    pub fn save_project_memory(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = self.project_memory_input.read(cx).value().to_string();
        if let Some(project) = self.chat.project_mut(path) {
            project.memory = text;
        }
        self.mark_chat_dirty(cx);
        self.dev_notice = Some(
            crate::i18n::tr("已保存项目记忆", "Project memory saved").to_string(),
        );
        let _ = window;
        cx.notify();
    }

    /// Model chosen for a project (`""` = follow the global active model).
    pub fn set_project_model(&mut self, path: &str, model_id: &str, cx: &mut Context<Self>) {
        if let Some(project) = self.chat.project_mut(path) {
            project.team.model_id = model_id.to_string();
        }
        self.mark_chat_dirty(cx);
        cx.notify();
    }

    pub fn set_project_permission(
        &mut self,
        path: &str,
        permission: Option<PermissionMode>,
        cx: &mut Context<Self>,
    ) {
        if let Some(project) = self.chat.project_mut(path) {
            project.team.permission = permission;
        }
        self.mark_chat_dirty(cx);
        cx.notify();
    }

    pub fn set_project_chat_mode(
        &mut self,
        path: &str,
        mode: Option<ChatMode>,
        cx: &mut Context<Self>,
    ) {
        if let Some(project) = self.chat.project_mut(path) {
            project.team.mode = mode;
        }
        self.mark_chat_dirty(cx);
        cx.notify();
    }

    /// Turn one AI team member on or off for a project.
    pub fn toggle_project_member(
        &mut self,
        path: &str,
        member_id: &str,
        cx: &mut Context<Self>,
    ) {
        if let Some(project) = self.chat.project_mut(path) {
            match project.team.members.iter().position(|m| m == member_id) {
                Some(index) => {
                    project.team.members.remove(index);
                }
                None => project.team.members.push(member_id.to_string()),
            }
        }
        self.mark_chat_dirty(cx);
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
        self.reset_open_dir_browse();
        set_input(&self.open_dir_input, "", window, cx);
        self.open_dir_input
            .update(cx, |state, cx| state.focus(window, cx));
        // Reopening the modal in remote mode lists the default host right away
        // instead of leaving an empty panel with nothing to pick.
        if self.open_dir_remote {
            if self.open_dir_host.is_none() {
                self.open_dir_host = self.prefs.hosts.first().map(|h| h.name.clone());
            }
            if self.open_dir_host.is_some() {
                self.open_dir_browse_remote("", window, cx);
            }
        }
        cx.notify();
    }

    /// Clear remote directory browser state.
    fn reset_open_dir_browse(&mut self) {
        self.open_dir_browse_seq = self.open_dir_browse_seq.wrapping_add(1);
        self.open_dir_browse_entries.clear();
        self.open_dir_browse_dir.clear();
        self.open_dir_browse_loading = false;
        self.open_dir_browse_error = None;
    }

    /// Toggle the open-dir modal between local and remote (SSH) directories.
    pub fn open_dir_set_remote(&mut self, remote: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.open_dir_remote = remote;
        self.open_dir_error = None;
        if remote && self.open_dir_host.is_none() {
            self.open_dir_host = self.prefs.hosts.first().map(|h| h.name.clone());
        }
        self.reset_open_dir_browse();
        // Reset the path field: local and remote paths are different kinds.
        set_input(&self.open_dir_input, "", window, cx);
        self.open_dir_input
            .update(cx, |state, cx| state.focus(window, cx));
        // Switching to remote lists the selected host's default directory at
        // once, so the user picks from real entries instead of an empty panel.
        if remote && self.open_dir_host.is_some() {
            self.open_dir_browse_remote("", window, cx);
        }
        cx.notify();
    }

    /// Select a saved host for the remote open flow.
    pub fn open_dir_select_host(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_dir_host = Some(name.to_string());
        self.open_dir_error = None;
        self.reset_open_dir_browse();
        if let Some(host) = self.prefs.hosts.iter().find(|h| h.name == name) {
            set_input(&self.open_dir_input, &host.remote_dir, window, cx);
        }
        // List the host's saved directory right away (falls back to `~`).
        self.open_dir_browse_remote("", window, cx);
        cx.notify();
    }

    /// Pick a local directory with the native picker and fill the modal input.
    pub fn open_dir_browse_local(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
                        set_input(&this.open_dir_input, &raw, window, cx);
                        this.open_dir_error = None;
                        cx.notify();
                    }
                }
                Ok(Ok(None)) => {}
                Ok(Err(err)) => {
                    this.open_dir_error = Some(crate::trf!(
                        "无法打开目录选择对话框：{err}",
                        "Unable to open the directory picker: {err}"
                    ));
                    cx.notify();
                }
                Err(_) => {}
            });
        })
        .detach();
        cx.notify();
    }

    /// List a remote directory for the open-dir modal browser.
    pub fn open_dir_browse_remote(
        &mut self,
        dir: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(host_name) = self.open_dir_host.clone() else {
            self.open_dir_browse_error = Some(crate::i18n::tr(
                "请选择一个远程主机",
                "Please select a remote host",
            ).to_string());
            cx.notify();
            return;
        };
        let Some(host) = self.prefs.hosts.iter().find(|h| h.name == host_name).cloned() else {
            self.open_dir_browse_error = Some(crate::trf!(
                "找不到远程主机配置：{host_name}",
                "Remote host config not found: {host_name}"
            ));
            cx.notify();
            return;
        };
        let dir = dir.trim().to_string();
        let dir = if dir.is_empty() {
            let fallback = host.remote_dir.trim();
            if fallback.is_empty() {
                "~".to_string()
            } else {
                fallback.to_string()
            }
        } else {
            dir
        };
        self.open_dir_browse_seq = self.open_dir_browse_seq.wrapping_add(1);
        let seq = self.open_dir_browse_seq;
        self.open_dir_browse_loading = true;
        self.open_dir_browse_error = None;
        self.open_dir_browse_dir = dir.clone();
        let password = crate::credentials::read_ssh_password(&host.name);
        let host_for_task = host.clone();
        let dir_for_task = dir.clone();
        let task = cx.background_spawn(async move {
            ssh::list_remote_dir_shallow(&host_for_task, password.as_deref(), &dir_for_task)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.open_dir_browse_seq != seq {
                    return;
                }
                this.open_dir_browse_loading = false;
                match result {
                    Ok(entries) => {
                        this.open_dir_browse_entries = browse_items_from_entries(entries);
                        let dir_now = this.open_dir_browse_dir.clone();
                        set_input(&this.open_dir_input, &dir_now, window, cx);
                        cx.notify();
                    }
                    Err(err) => {
                        this.open_dir_browse_entries.clear();
                        this.open_dir_browse_error = Some(err);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Enter a remote subdirectory in the modal browser.
    pub fn open_dir_browse_remote_enter(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = join_remote_path(&self.open_dir_browse_dir, name);
        self.open_dir_browse_remote(&next, window, cx);
    }

    /// Go to the parent directory in the modal browser.
    pub fn open_dir_browse_remote_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let parent = remote_parent_path(&self.open_dir_browse_dir);
        self.open_dir_browse_remote(&parent, window, cx);
    }

    /// Jump to the filesystem root in the modal browser (`~` has no parent).
    pub fn open_dir_browse_remote_root(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_dir_browse_remote("/", window, cx);
    }

    /// Use the browsed remote directory as the working directory input.
    pub fn open_dir_browse_remote_pick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dir = self.open_dir_browse_dir.clone();
        if !dir.is_empty() {
            set_input(&self.open_dir_input, &dir, window, cx);
        }
        // Close the browser: keeping `open_dir_browse_dir` while clearing the
        // entries made the panel report "该目录为空" right after picking.
        self.reset_open_dir_browse();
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
        if self.open_dir_remote {
            self.open_remote_dir_and_close(&raw, window, cx);
        } else {
            self.open_dir_and_close(&raw, window, cx);
        }
    }

    /// Open a remote directory (from the open-dir modal) as a project.
    pub fn open_remote_dir_and_close(
        &mut self,
        raw: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dir = raw.trim().to_string();
        if dir.is_empty() {
            self.open_dir_error = Some(crate::i18n::tr(
                "请输入远程工作目录路径",
                "Please enter the remote working directory path",
            ).to_string());
            cx.notify();
            return;
        }
        let Some(host_name) = self.open_dir_host.clone() else {
            self.open_dir_error = Some(crate::i18n::tr(
                "请选择一个远程主机",
                "Please select a remote host",
            ).to_string());
            cx.notify();
            return;
        };
        let Some(host) = self.prefs.hosts.iter().find(|h| h.name == host_name).cloned() else {
            self.open_dir_error = Some(crate::trf!(
                "找不到远程主机配置：{host_name}",
                "Remote host config not found: {host_name}"
            ));
            cx.notify();
            return;
        };
        let password = crate::credentials::read_ssh_password(&host.name);
        let mut host = host;
        host.remote_dir = dir.clone();
        let remote = RemoteTarget {
            host_name: host.name.clone(),
            host,
            dir,
            password,
        };
        self.switch_remote_workspace(remote, window, cx);
        self.open_dir_open = false;
        self.open_dir_error = None;
        self.dev_tab = DevTab::Workbench;
        self.activity = Activity::Chat;
        self.dev_notice = Some(crate::trf!(
            "已打开远程工作目录：{}",
            "Opened remote working directory: {}",
            self.ws.target().display_root()
        ));
        self.focus_chat_input(window, cx);
    }

    pub fn open_dir_and_close(
        &mut self,
        raw: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A remote project key (ssh://host/dir) reopens the remote target.
        if raw.starts_with("ssh://") {
            if self.switch_to_project_key(raw, window, cx) {
                self.open_dir_open = false;
                self.open_dir_error = None;
                self.dev_tab = DevTab::Workbench;
                self.activity = Activity::Chat;
                self.focus_chat_input(window, cx);
            }
            return;
        }
        let result = chat::normalize_dir(raw);
        match result {
            Ok(dir) => {
                self.switch_workspace(dir, window, cx);
                self.open_dir_open = false;
                self.open_dir_error = None;
                self.dev_tab = DevTab::Workbench;
                self.activity = Activity::Chat;
                self.dev_notice = Some(crate::trf!("已打开工作目录：{}", "Opened working directory: {}", self.ws.target().display_root()));
                self.focus_chat_input(window, cx);
            }
            Err(err) => {
                self.open_dir_error = Some(err);
                cx.notify();
            }
        }
    }

    /// Switch to the project identified by a project key (local path or remote
    /// `ssh://host/dir`). Returns false when the target can't be resolved.
    pub fn switch_to_project_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(target) = self.target_for_project_key(key) else {
            self.dev_notice = Some(crate::trf!(
                "找不到项目目标：{key}",
                "Project target not found: {key}"
            ));
            cx.notify();
            return false;
        };
        self.switch_target(target, window, cx);
        true
    }

    /// Open a working directory as its own project, reusing the project when
    /// the same directory was opened before.
    pub fn switch_workspace(&mut self, dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.switch_target(WorkspaceTarget::Local(dir), window, cx);
    }

    /// Open a remote directory as its own project (first-class like local).
    pub fn switch_remote_workspace(
        &mut self,
        remote: RemoteTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.switch_target(WorkspaceTarget::Remote(remote), window, cx);
    }

    fn switch_target(
        &mut self,
        target: WorkspaceTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = target.project_key();
        let title = target.quick_title();
        let now = chat::now_ms();
        match &target {
            WorkspaceTarget::Remote(remote) => {
                self.chat.ensure_remote_project(
                    &key,
                    &title,
                    chat::RemoteProjectRef {
                        host_name: remote.host_name.clone(),
                        dir: remote.dir.clone(),
                    },
                    now,
                );
            }
            WorkspaceTarget::Local(_) => {
                self.chat.ensure_project(&key, &title, now);
            }
        }
        self.active_project = key;
        self.load_target(target, window, cx);
        if let Some(id) = self.ensure_active_conversation(window, cx) {
            self.chat.set_active_conversation(&id);
        }
        self.chat_other_target = None;
        self.chat_tray = None;
        self.prefs.last_workspace = Some(self.ws.target().project_key());
        let _ = prefs::save_prefs(&self.prefs);
        self.mark_chat_dirty(cx);
        let title = window_title(self);
        window.set_window_title(&title);
        cx.notify();
    }

    fn load_target(
        &mut self,
        target: WorkspaceTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_preview_state(cx);
        self.preview_server = None;
        self.preview_url = None;
        self.preview_attached_open = false;
        self.dev_notice = None;

        let root = target.root_path();
        self.ws.root = root.clone();
        self.ws.remote = target.remote().cloned();
        // Cheap title only: the real remote title reads `app.json` over SSH,
        // which is gathered by the background load below.
        self.ws.title = target.quick_title();
        self.ws.folder_name = root
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "workspace".to_string());

        let mut expanded = HashSet::new();
        expanded.insert("src".to_string());
        self.ws.expanded = expanded.clone();

        self.ws.tabs.clear();
        self.ws.active_tab = 0;
        self.ws
            .editor
            .update(cx, |editor, cx| editor.set_value(String::new(), window, cx));
        self.ws.term_tab = TermTab::Terminal;
        let opened_line = match &target {
            WorkspaceTarget::Local(p) => {
                vec![
                    TermLine::new(format!("$ cd {}", p.display()), LineKind::Prompt),
                    TermLine::new(
                        crate::trf!("✓ 已打开工作目录 {}", "✓ Opened working directory {}", p.display()),
                        LineKind::Ok,
                    ),
                ]
            }
            WorkspaceTarget::Remote(r) => vec![
                TermLine::new(format!("$ ssh {}", r.host.endpoint()), LineKind::Prompt),
                TermLine::new(
                    crate::trf!(
                        "✓ 已连接远程工作目录 {}:{}",
                        "✓ Connected remote working directory {}:{}",
                        r.host.endpoint(),
                        r.dir
                    ),
                    LineKind::Ok,
                ),
            ],
        };
        let mut term_lines = opened_line;
        term_lines.push(TermLine::new(
            crate::i18n::tr("▸ 已自动创建/切换项目，AI 对话按项目分组保存", "▸ Project created/switched automatically; AI chats are grouped by project"),
            LineKind::Dim,
        ));
        self.ws.term_lines = term_lines;
        self.ws.output_lines = vec![TermLine::new(crate::i18n::tr("等待构建输出…", "Waiting for build output…"), LineKind::Dim)];
        self.ws.problems = vec![crate::i18n::tr("未发现问题", "No issues found").to_string()];

        // A remote target needs a burst of SSH round-trips (title, status,
        // tree, first file, log, remote summary, diff). Running them on the UI
        // thread froze the window for seconds every time a remote chat was
        // selected. Reset the panels here and let a background snapshot fill
        // them in.
        if target.is_remote() {
            self.ws.statuses.clear();
            self.ws.tree.clear();
            self.ws.tree_error = None;
            self.git.status = GitStatus::default();
            self.git.commits.clear();
            self.git.selected = None;
            self.git.diff_text.clear();
            self.git.diff_stats = DiffStats::default();
            self.git.version = git::version();
            self.git.remote = None;
            self.git.last_result = None;
            self.git.message_text.clear();
            self.git.message_ai = true;
            self.git
                .message
                .update(cx, |state, cx| state.set_value(String::new(), window, cx));
            self.spawn_remote_load(target, window, cx);
            cx.notify();
            return;
        }

        let status = target.git_status();
        let statuses = target.tree_status_map(&status);
        self.ws.statuses = statuses.clone();
        match target.scan_tree(&expanded, &statuses) {
            Ok(tree) => {
                self.ws.tree = tree;
                self.ws.tree_error = None;
            }
            Err(err) => {
                self.ws.tree.clear();
                self.ws.tree_error = Some(err);
            }
        }

        if let Some(rel) = target.first_openable_file() {
            if let Ok(file) = target.read_text_file(&rel) {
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

        let commits = target.git_log(8);
        let version = git::version();
        let remote = target.git_remote_summary();
        let suggested = suggest_commit_message(&status);
        let selected = status
            .unstaged
            .first()
            .map(|f| (f.path.clone(), false))
            .or_else(|| status.staged.first().map(|f| (f.path.clone(), true)));
        let diff_text = selected
            .as_ref()
            .and_then(|(path, staged)| target.git_diff(path, *staged).ok())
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

    /// Load a remote workspace off the UI thread: the explorer tree, Git
    /// panel, first openable file and the resolved title all come back in one
    /// background snapshot and are applied in [`App::apply_remote_load`].
    fn spawn_remote_load(
        &mut self,
        target: WorkspaceTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !target.is_remote() {
            return;
        }
        self.ws_refresh_seq = self.ws_refresh_seq.wrapping_add(1);
        let seq = self.ws_refresh_seq;
        let expanded = self.ws.expanded.clone();
        let task = cx.background_spawn(async move {
            collect_remote_load(target, expanded)
        });
        cx.spawn_in(window, async move |this, cx| {
            let load = task.await;
            let _ = this.update_in(cx, move |this, window, cx| {
                // A newer refresh was queued or the workspace switched while the
                // SSH calls were running: drop this stale snapshot.
                if this.ws_refresh_seq != seq || this.ws.target() != load.refresh.target {
                    return;
                }
                this.apply_remote_load(load, window, cx);
            });
        })
        .detach();
    }

    /// Apply a title resolved off the UI thread (remote `app.json`): update the
    /// window title and the sidebar project name when it actually changed.
    fn apply_remote_title(&mut self, title: String, window: &mut Window, cx: &mut Context<Self>) {
        if title.trim().is_empty() || title == self.ws.title {
            return;
        }
        self.ws.title = title.clone();
        let key = self.ws.target().project_key();
        if let Some(index) = self.chat.project_index(&key) {
            if self.chat.projects[index].name != title {
                self.chat.projects[index].name = title;
                self.mark_chat_dirty(cx);
            }
        }
        let title_text = window_title(self);
        window.set_window_title(&title_text);
    }

    fn apply_remote_load(
        &mut self,
        load: RemoteLoad,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let snapshot = load.refresh;
        self.apply_remote_title(snapshot.title.clone(), window, cx);
        self.ws.statuses = snapshot.statuses;
        match snapshot.tree {
            Ok(tree) => {
                self.ws.tree = tree;
                self.ws.tree_error = None;
            }
            Err(err) => {
                self.ws.tree.clear();
                self.ws.tree_error = Some(err);
            }
        }
        // First openable file, same rule as the local path: show it in the
        // editor when the user hasn't opened anything yet.
        if let Some((rel, content)) = load.first_file {
            if self.ws.tabs.is_empty() {
                self.ws.tabs.push(OpenTab {
                    rel,
                    content: content.clone(),
                    saved: content.clone(),
                });
                self.ws.active_tab = 0;
                self.ws.editor.update(cx, |editor, cx| {
                    editor.set_value(content, window, cx);
                });
            }
        }
        self.git.status = snapshot.status;
        self.git.commits = snapshot.commits;
        self.git.version = snapshot.version;
        self.git.remote = snapshot.remote;
        self.git.selected = snapshot.selected;
        self.git.diff_stats = snapshot.diff_stats;
        self.git.diff_text = snapshot.diff_text;
        let suggested = suggest_commit_message(&self.git.status);
        if self.git.message_text.trim().is_empty() && !suggested.trim().is_empty() {
            self.git.message_text = suggested.clone();
            self.git.message_ai = true;
            self.git
                .message
                .update(cx, |state, cx| state.set_value(suggested, window, cx));
        }
        if !snapshot.patches.is_empty() {
            self.refresh_ai_patches(snapshot.patches);
        }
        cx.notify();
    }

    fn update_ai_patches(&mut self) {
        let patches = patches_from_status(&self.ws.target(), &self.git.status);
        if patches.is_empty() {
            return;
        }
        self.refresh_ai_patches(patches);
    }

    /// Replace the change summary of the newest reply that already carries one
    /// (used after a remote refresh computed the patches off the UI thread).
    fn refresh_ai_patches(&mut self, patches: Vec<PatchItem>) {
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

    /// Attach the change summary to the reply that just wrote files (used when
    /// a remote turn finishes: the patches arrive with the background refresh).
    fn attach_patches_to_reply(&mut self, conversation_id: &str, patches: Vec<PatchItem>) {
        if patches.is_empty() {
            return;
        }
        let Some(conv) = self.chat.conversation_mut(conversation_id) else {
            return;
        };
        let index = conv
            .messages
            .iter()
            .rposition(|msg| msg.role == Role::Ai && (msg.applied || !msg.patches.is_empty()))
            .or_else(|| {
                conv.messages
                    .iter()
                    .rposition(|msg| msg.role == Role::Ai)
            });
        if let Some(index) = index {
            let msg = &mut conv.messages[index];
            msg.patches = patches;
            msg.applied = true;
            msg.commit_prompt = true;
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
        let target = self.ws.target();
        let result = target.git_checkout_all();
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
                self.mark_chat_dirty(cx);
                self.refresh_workspace(window, cx);
            }
            Err(err) => {
                if let Some(conv) = self.active_conversation_mut() {
                    conv.messages.push(AiMessage::ai(crate::trf!("撤销失败：{err}", "Revert failed: {err}")));
                }
                self.mark_chat_dirty(cx);
                cx.notify();
            }
        }
    }

    pub fn ai_commit_and_push(&mut self, push: bool, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.ws.target();
        let msg = default_ai_commit_message(&self.git.status);
        if let Some(conv) = self.active_conversation_mut() {
            for m in conv.messages.iter_mut() {
                if m.commit_prompt {
                    m.commit_prompt = false;
                }
            }
        }
        match target.git_commit_and_push(&msg, &self.prefs, push, true) {
            Ok(text) => {
                self.git.secret_blocked = None;
                if let Some(conv) = self.active_conversation_mut() {
                    conv.messages.push(AiMessage::ai(format!("✓ {text}")));
                }
                self.git.last_result = Some(Ok(text));
                self.git.message_text.clear();
                self.git
                    .message
                    .update(cx, |state, cx| state.set_value(String::new(), window, cx));
                self.mark_chat_dirty(cx);
                self.refresh_workspace(window, cx);
            }
            Err(err) => {
                if let Some(conv) = self.active_conversation_mut() {
                    conv.messages.push(AiMessage::ai(crate::trf!("提交失败：{err}", "Commit failed: {err}")));
                }
                self.mark_chat_dirty(cx);
                self.dev_notice = Some(err.clone());
                self.git.secret_blocked = if crate::git::is_secret_block(&err) {
                    Some(push)
                } else {
                    None
                };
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
        self.mark_chat_dirty(cx);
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
        let target = self.ws.target();
        match target.git_stage(&[path.to_string()]) {
            Ok(()) => {
                self.git.selected = Some((path.to_string(), true));
                self.git.last_result = None;
                self.git.secret_blocked = None;
                self.refresh_git(window, cx);
            }
            Err(err) => {
                self.git.last_result = Some(Err(err));
                cx.notify();
            }
        }
    }

    pub fn git_unstage(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.ws.target();
        match target.git_unstage(&[path.to_string()]) {
            Ok(()) => {
                self.git.selected = Some((path.to_string(), false));
                self.git.last_result = None;
                self.git.secret_blocked = None;
                self.refresh_git(window, cx);
            }
            Err(err) => {
                self.git.last_result = Some(Err(err));
                cx.notify();
            }
        }
    }

    pub fn git_stage_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.ws.target();
        match target.git_stage_all() {
            Ok(()) => {
                self.git.last_result = None;
                self.git.secret_blocked = None;
                self.refresh_git(window, cx);
            }
            Err(err) => {
                self.git.last_result = Some(Err(err));
                cx.notify();
            }
        }
    }

    pub fn git_unstage_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.ws.target();
        match target.git_unstage_all() {
            Ok(()) => {
                self.git.last_result = None;
                self.git.secret_blocked = None;
                self.refresh_git(window, cx);
            }
            Err(err) => {
                self.git.last_result = Some(Err(err));
                cx.notify();
            }
        }
    }

    pub fn git_commit(&mut self, push: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.git_commit_with(push, true, window, cx);
    }

    /// `check_secrets == false` is the "commit anyway" override the Git panel
    /// offers after the pre-commit scan blocked a commit.
    pub fn git_commit_with(
        &mut self,
        push: bool,
        check_secrets: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = self.ws.target();
        let message = self.git.message_text.clone();
        // Editing code and clicking commit is the common path: when nothing is
        // staged yet, take the whole worktree instead of bouncing the user back
        // with "stage first". A non-empty staged list keeps the old behaviour
        // so a hand-picked selection is still committed on its own.
        if self.git.status.staged.is_empty() && !self.git.status.unstaged.is_empty() {
            if let Err(err) = target.git_stage_all() {
                self.git.secret_blocked = None;
                self.git.last_result = Some(Err(crate::trf!(
                    "暂存更改失败：{err}",
                    "Failed to stage the changes: {err}"
                )));
                cx.notify();
                return;
            }
            self.git.status = target.git_status();
            // Keep showing the file the user was looking at, now as staged.
            if let Some((path, false)) = self.git.selected.clone() {
                if self.git.status.staged.iter().any(|f| f.path == path) {
                    self.git.selected = Some((path, true));
                }
            }
            self.refresh_diff();
        }
        if self.git.status.staged.is_empty() {
            self.git.secret_blocked = None;
            self.git.last_result = Some(Err(crate::i18n::tr(
                "没有可提交的更改，工作区是干净的。",
                "Nothing to commit — the working tree is clean.",
            )
            .to_string()));
            cx.notify();
            return;
        }
        match target.git_commit_and_push(&message, &self.prefs, push, check_secrets) {
            Ok(text) => {
                self.git.secret_blocked = None;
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
                self.git.secret_blocked = if crate::git::is_secret_block(&err) {
                    Some(push)
                } else {
                    None
                };
                self.git.last_result = Some(Err(err));
                // The worktree was just auto-staged: reflect that in the
                // explorer / panel even when the commit itself was refused.
                self.refresh_git(window, cx);
                cx.notify();
            }
        }
    }

    pub fn git_pull(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.ws.target();
        match target.git_pull_rebase() {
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
        let target = self.ws.target();
        match target.git_push() {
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
            suggest_commit_message(&self.git.status)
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
                set_input(&self.remote.port, &host.port.to_string(), window, cx);
                set_input(&self.remote.user, &host.user, window, cx);
                set_input(&self.remote.dir, &host.remote_dir, window, cx);
                set_input(&self.remote.key_path, &host.key_path, window, cx);
                set_input(&self.remote.password, "", window, cx);
            }
        } else {
            self.remote.auth = AuthMethod::Key;
            set_input(&self.remote.name, "", window, cx);
            set_input(&self.remote.host, "", window, cx);
            set_input(&self.remote.port, "22", window, cx);
            set_input(&self.remote.user, "", window, cx);
            set_input(&self.remote.dir, "", window, cx);
            set_input(&self.remote.key_path, "~/.ssh/id_ed25519", window, cx);
            set_input(&self.remote.password, "", window, cx);
        }
        cx.notify();
    }

    pub fn remote_form_host(&self, cx: &gpui_kit::App) -> HostConfig {
        let name = self.remote.name.read(cx).value().to_string();
        let host_input = self.remote.host.read(cx).value().to_string();
        let port_input = self.remote.port.read(cx).value().to_string();
        let user = self.remote.user.read(cx).value().to_string();
        let dir = self.remote.dir.read(cx).value().to_string();
        let key_path = self.remote.key_path.read(cx).value().to_string();
        // One way to describe a host: address field + port field. Pasted
        // `ssh://user@host:port` text is still reduced to the bare address so
        // it cannot reach the ssh hostname argument; the port field wins when
        // it holds a number of its own.
        let (host, embedded_port) = HostConfig::split_address(&host_input);
        let port = HostConfig::parse_port(&port_input)
            .or(embedded_port)
            .unwrap_or(22);
        HostConfig {
            name: if name.trim().is_empty() {
                host.clone()
            } else {
                name.trim().to_string()
            },
            host,
            port,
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
        // Persist the password so the remote project can be reopened later.
        if host.auth == AuthMethod::Password && !password.is_empty() {
            let _ = crate::credentials::write_ssh_password(&host.name, &password);
        }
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

    /// Open the currently connected remote directory as a first-class project
    /// in the project/workspace model (managed like a local project).
    pub fn remote_open_as_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(host) = self.remote.session_host.clone() else {
            return;
        };
        let password = self.remote.password.read(cx).value().to_string();
        let password = if password.is_empty() {
            crate::credentials::read_ssh_password(&host.name)
        } else {
            if host.auth == AuthMethod::Password {
                let _ = crate::credentials::write_ssh_password(&host.name, &password);
            }
            Some(password)
        };
        let remote = RemoteTarget {
            host_name: host.name.clone(),
            dir: host.remote_dir.clone(),
            host,
            password,
        };
        self.switch_remote_workspace(remote, window, cx);
        self.dev_tab = DevTab::Workbench;
        self.activity = Activity::Chat;
        self.focus_chat_input(window, cx);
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
        if self.ws.remote.is_some() {
            self.dev_notice = Some(crate::i18n::tr(
                "远程工作区暂不支持本地预览服务；可在终端用端口转发后访问。",
                "Local preview is not available for remote workspaces; forward a port in the terminal instead.",
            ).to_string());
            return None;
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

    /// Load persisted API keys at startup.
    ///
    /// The credentials file is cheap to read and happens inline. The system
    /// keychain can show a permission prompt, so it is read on a background
    /// thread after the window is up instead of blocking the first frame.
    fn load_model_credentials(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tasks = crate::credentials::model_secret_tasks(&self.prefs.models);
        if tasks.is_empty() {
            return;
        }
        if crate::credentials::is_file_backend() {
            let results = crate::credentials::load_model_secrets(&tasks);
            let errors =
                crate::credentials::apply_model_secrets(&mut self.prefs.models, results);
            if !errors.is_empty() {
                self.settings_model_key_error = Some(errors.join("；"));
            }
            if let Some(model) = self
                .prefs
                .models
                .iter()
                .find(|m| m.id == self.settings_model_selected)
                .cloned()
            {
                self.sync_model_editor_inputs(&model, window, cx);
            }
            return;
        }
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let results = cx
                .background_spawn(async move { crate::credentials::load_model_secrets(&tasks) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let errors =
                    crate::credentials::apply_model_secrets(&mut this.prefs.models, results);
                if !errors.is_empty() {
                    this.settings_model_key_error = Some(errors.join("；"));
                }
                let selected = this
                    .prefs
                    .models
                    .iter()
                    .find(|m| m.id == this.settings_model_selected)
                    .cloned();
                if let Some(model) = selected {
                    let inputs = [
                        (this.settings_model_name.clone(), model.name.clone()),
                        (this.settings_model_provider.clone(), model.provider.clone()),
                        (this.settings_model_base_url.clone(), model.base_url.clone()),
                        (this.settings_model_api_key.clone(), model.api_key.clone()),
                        (this.settings_model_model.clone(), model.model.clone()),
                    ];
                    let _ = window_handle.update(cx, |_view, window, cx| {
                        for (state, value) in inputs {
                            state.update(cx, |state, cx| {
                                state.set_value(value.clone(), window, cx)
                            });
                        }
                    });
                }
                cx.notify();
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
            .font_family(crate::theme::ui_font())
            .bg(crate::theme::color(crate::theme::CANVAS))
            .text_color(crate::theme::color(crate::theme::INK))
            .child(gpui_kit::base::TextSelectionLayer)
            .child(content);
        if let Some((backdrop, menu)) = mode_menu {
            root = root.child(backdrop).child(menu);
        }
        root.children(modal).children(open_dir).children(quit_confirm)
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

/// Split a remote project key (`ssh://<host_name>/<dir>`) back into the host
/// name and the absolute remote directory. Keys of `~/…` directories are
/// ambiguous and return `None`; those need the chat store entry instead.
pub fn parse_remote_project_key(key: &str) -> Option<(String, String)> {
    let rest = key.strip_prefix("ssh://")?;
    let (host_name, dir) = rest.split_once('/')?;
    if host_name.is_empty() || dir.is_empty() || dir.starts_with('~') {
        return None;
    }
    Some((host_name.to_string(), format!("/{dir}")))
}

/// Rows for the open-dir modal's remote browser: direct children only, dirs
/// first then alphabetically. Dotfiles are kept — a home directory such as
/// `/root` may contain nothing else, and dropping them made the browser claim
/// the directory was empty while it was not.
pub fn browse_items_from_entries(entries: Vec<ssh::RemoteEntry>) -> Vec<(String, bool)> {
    let mut items: Vec<(String, bool)> = entries
        .into_iter()
        .filter(|entry| entry.depth == 0)
        .map(|entry| (entry.name, entry.is_dir))
        .collect();
    items.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    items
}

/// Join a remote directory path with a child name, keeping POSIX separators.
fn join_remote_path(base: &str, name: &str) -> String {
    let base = base.trim_end_matches('/');
    if base.is_empty() {
        format!("/{name}")
    } else {
        format!("{base}/{name}")
    }
}

/// Parent of a remote POSIX path; `~` and `/` stay put.
fn remote_parent_path(path: &str) -> String {
    let current = path.trim_end_matches('/');
    if current.is_empty() {
        return "/".to_string();
    }
    match current.rfind('/') {
        Some(0) => "/".to_string(),
        Some(idx) => current[..idx].to_string(),
        None => current.to_string(),
    }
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

/// Maximum characters kept in the live preview of a running tool call. A
/// long-running command can print far more than fits on screen, and only the
/// tail is useful while it runs.
const LIVE_PREVIEW_CHARS: usize = 4_000;

/// Keep only the tail of a live tool preview so the buffered output stays
/// bounded while the command is still printing.
fn clamp_live_preview(preview: &mut String) {
    let total = preview.chars().count();
    if total <= LIVE_PREVIEW_CHARS {
        return;
    }
    let keep = LIVE_PREVIEW_CHARS.saturating_sub(1);
    let tail: String = preview.chars().skip(total - keep).collect();
    *preview = format!("…{tail}");
}

/// Scan a project's artifacts directory. A missing directory is not an error:
/// the project simply has no artifacts yet.
fn scan_artifacts_dir(dir: &Path) -> (Vec<(String, bool)>, Option<String>) {
    match std::fs::read_dir(dir) {
        Ok(entries) => {
            let mut list: Vec<(String, bool)> = entries
                .flatten()
                .filter_map(|entry| {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if name.starts_with('.') {
                        return None;
                    }
                    let is_dir = entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false);
                    Some((name, is_dir))
                })
                .collect();
            // Folders first, then names.
            list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            (list, None)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => (Vec::new(), None),
        Err(err) => (Vec::new(), Some(err.to_string())),
    }
}

/// Config files worth surfacing on the project detail page:
/// `(relative path, present, size in bytes)`. Remote projects are skipped —
/// their root is not a local path.
fn project_config_files(project_key: &str) -> Vec<(String, bool, u64)> {
    const CANDIDATES: &[&str] = &[
        "aiapp.json",
        "AGENTS.md",
        "README.md",
        "package.json",
        "Cargo.toml",
        ".gitignore",
    ];
    if project_key.starts_with("ssh://") {
        return Vec::new();
    }
    let root = Path::new(project_key);
    CANDIDATES
        .iter()
        .map(|rel| match std::fs::metadata(root.join(rel)) {
            Ok(meta) if meta.is_file() => (rel.to_string(), true, meta.len()),
            _ => (rel.to_string(), false, 0),
        })
        .collect()
}

/// Fold one agent progress event into the live turn so the chat can paint the
/// turn while it is still running.
///
/// The timeline is kept chronological, exactly like a finished message renders
/// its rounds: thinking, then the text streamed so far, then the tool calls.
/// A round's thinking and text are therefore closed off into their own segment
/// as soon as the model asks for a tool, so that text stays *above* the tool
/// card while the tool streams its output (instead of showing the assistant
/// text and the running tool at the same time in one block).
fn apply_live_progress(turn: &mut LiveTurn, event: &crate::agent::Progress) {
    // Copy on write: the UI holds a snapshot of the previous output while it
    // renders, so the clone happens here (on the agent's thread) and only when
    // the snapshot is actually shared. The UI thread never copies the timeline.
    let output = Arc::make_mut(&mut turn.output);
    match event {
        // A new model round starts a fresh timeline entry; the previous
        // round's thinking, text and tool calls are kept so they stay
        // rendered before the new round.
        crate::agent::Progress::CallingModel { .. } => {
            let finished = chat::AgentRound {
                reasoning: std::mem::take(&mut output.current_reasoning),
                content: std::mem::take(&mut output.current_content),
                tools: std::mem::take(&mut output.current_traces),
                confirmation: None,
            };
            if !finished.reasoning.trim().is_empty()
                || !finished.content.trim().is_empty()
                || !finished.tools.is_empty()
            {
                Arc::make_mut(&mut output.rounds).push(finished);
            }
        }
        crate::agent::Progress::ReasoningDelta { text } => {
            output.current_reasoning.push_str(text);
        }
        crate::agent::Progress::ContentDelta { text } => {
            output.current_content.push_str(text);
        }
        crate::agent::Progress::RunningTool { name, detail } => {
            // Whatever the model streamed before asking for this tool belongs
            // above the tool card: close it into its own segment first.
            close_live_text_segment(output);
            // A placeholder trace so the tool card (with the command it is
            // running) shows up immediately, and its output can stream into
            // the preview below.
            output.current_traces.push(
                crate::chat::ToolTrace::new(name.clone(), detail.clone())
                    .with_kind(crate::chat::ToolTrace::kind_for_tool(name)),
            );
        }
        crate::agent::Progress::ToolOutput { text } => {
            if let Some(trace) = output.current_traces.last_mut() {
                trace.preview.push_str(text);
                clamp_live_preview(&mut trace.preview);
            }
        }
        crate::agent::Progress::ToolDone { trace } => {
            // Replace the placeholder the `RunningTool` event created (same
            // tool name + detail) so the card keeps its position in the
            // timeline and only its content changes.
            let placeholder = output
                .current_traces
                .iter()
                .rposition(|t| t.name == trace.name && t.detail == trace.detail);
            match placeholder {
                Some(index) => output.current_traces[index] = trace.clone(),
                None => output.current_traces.push(trace.clone()),
            }
        }
        crate::agent::Progress::PlanUpdated { steps } => {
            turn.plan = Some(steps.clone());
        }
        crate::agent::Progress::ModeChanged { mode } => {
            turn.mode = Some(*mode);
        }
        crate::agent::Progress::ModelUsage { usage, .. } => {
            turn.usage.add(usage);
            turn.last_usage = usage.clone();
            turn.model_calls = turn.model_calls.saturating_add(1);
        }
        crate::agent::Progress::ContextEstimate { total, breakdown } => {
            turn.context = Some(chat::ContextEstimate {
                total: *total,
                breakdown: *breakdown,
            });
        }
        crate::agent::Progress::ContextCompacted { summarized, dropped } => {
            turn.summarized = turn.summarized.saturating_add(*summarized);
            turn.dropped = turn.dropped.saturating_add(*dropped);
        }
    }
    let status = progress_text(event);
    if !status.is_empty() {
        turn.status = status;
    }
    turn.revision = turn.revision.wrapping_add(1);
}

/// Move the thinking and text streamed so far into a finished round segment,
/// leaving the current round's tool calls in place. Used when a tool call
/// starts, so the text the model already produced keeps its place above it.
fn close_live_text_segment(output: &mut LiveOutput) {
    let finished = chat::AgentRound {
        reasoning: std::mem::take(&mut output.current_reasoning),
        content: std::mem::take(&mut output.current_content),
        tools: Vec::new(),
        confirmation: None,
    };
    if !finished.reasoning.trim().is_empty() || !finished.content.trim().is_empty() {
        Arc::make_mut(&mut output.rounds).push(finished);
    }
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
        crate::agent::Progress::ContextCompacted {
            summarized,
            dropped,
        } => {
            if *summarized > 0 {
                crate::trf!(
                    "上下文不足：已摘要压缩早期对话（{summarized} 条消息），继续处理…",
                    "Context is full: summarized earlier conversation ({summarized} messages), continuing…"
                )
            } else {
                crate::trf!(
                    "上下文不足：已省略早期对话（{dropped} 条消息），继续处理…",
                    "Context is full: left out earlier conversation ({dropped} messages), continuing…"
                )
            }
        }
        crate::agent::Progress::ModeChanged { mode } => crate::trf!(
            "已切换到{}模式，正在制定执行计划…",
            "Switched to {} mode, preparing the plan…",
            mode.label()
        ),
        // Streamed fragments are collected by the agent and shown once the
        // turn finishes; keep the last visible status line unchanged.
        crate::agent::Progress::ContentDelta { .. }
        | crate::agent::Progress::ReasoningDelta { .. }
        | crate::agent::Progress::ToolOutput { .. }
        | crate::agent::Progress::PlanUpdated { .. }
        | crate::agent::Progress::ModelUsage { .. }
        | crate::agent::Progress::ContextEstimate { .. } => String::new(),
    }
}

fn model_ready(config: &ModelConfig) -> bool {
    let base = config.base_url.trim();
    let local = base.contains("127.0.0.1")
        || base.contains("localhost")
        || base.contains("0.0.0.0");
    !config.model.trim().is_empty() && (config.has_key() || local)
}

/// True when an assistant reply is a failed model call (the text written by
/// `finish_agent_turn` for an `Err` result). Used to keep a retry button on
/// error replies even when the in-memory retry state is gone, e.g. after the
/// app restarts and reloads the conversation from disk.
pub fn is_model_error_text(text: &str) -> bool {
    text.lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .map(str::trim_start)
        .is_some_and(|line| {
            line.starts_with("调用模型失败：") || line.starts_with("Model request failed:")
        })
}

/// Byte ranges of an approval card text that name a high-risk keyword, so the
/// card can paint them red. `commands` are the raw command texts the request
/// runs; each is located inside `question` and its
/// [`crate::command_tools::high_risk_ranges`] are shifted into place.
pub(crate) fn confirmation_highlights(question: &str, commands: &[String]) -> Vec<RiskSpan> {
    let mut spans: Vec<RiskSpan> = Vec::new();
    let mut cursor = 0usize;
    for command in commands {
        let Some(offset) = question
            .get(cursor..)
            .and_then(|rest| rest.find(command.as_str()))
            .map(|found| cursor + found)
        else {
            continue;
        };
        cursor = offset + command.len();
        for range in crate::command_tools::high_risk_ranges(command) {
            spans.push(RiskSpan {
                start: offset + range.start,
                end: offset + range.end,
            });
        }
    }
    spans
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

/// Text of the most recent user request in the conversation.
fn last_user_text(conv: &Conversation) -> Option<String> {
    conv.messages
        .iter()
        .rev()
        .find(|msg| msg.role == Role::User)
        .map(|msg| msg.text.clone())
}

/// Caret position at the very end of `text`, used when a draft is put back into
/// the composer so typing continues where the user left off. `set_value`
/// resets a multi-line input's selection to `0..0`, hence the explicit move.
/// `None` for an empty draft (nothing to place the caret after).
fn draft_caret_position(text: &str) -> Option<Position> {
    if text.is_empty() {
        return None;
    }
    let line = text.matches('\n').count() as u32;
    let character = text.rsplit('\n').next().unwrap_or_default().chars().count() as u32;
    Some(Position::new(line, character))
}

/// Swap the composer between conversations: `typed` is what the composer holds
/// right now for the conversation `owner` points at. It is stashed as that
/// conversation's draft and the draft of `active` is returned for display, so
/// unsent text never leaks into another chat. Whitespace-only text leaves no
/// draft behind. Switching to the conversation the composer already belongs to
/// changes nothing.
fn swap_composer_draft(
    drafts: &mut HashMap<String, String>,
    owner: &mut Option<String>,
    active: Option<String>,
    typed: &str,
) -> String {
    if *owner == active {
        return typed.to_string();
    }
    if let Some(previous) = std::mem::replace(owner, active.clone()) {
        if typed.trim().is_empty() {
            drafts.remove(&previous);
        } else {
            drafts.insert(previous, typed.to_string());
        }
    }
    active
        .as_deref()
        .and_then(|id| drafts.get(id).cloned())
        .unwrap_or_default()
}

fn build_agent_messages(
    conv: &Conversation,
    root_label: &str,
    project_context: &str,
) -> Vec<serde_json::Value> {
    build_agent_messages_impl(conv, root_label, None, project_context)
}

/// Build the model message list from the conversation, optionally skipping
/// one message index (used to leave a failed error reply out of a retry).
///
/// The full history is returned: the background turn compacts (summarizes)
/// older messages to fit the model window instead of dropping them here, so a
/// long conversation keeps its task context and the context stats show the
/// real occupancy.
thread_local! {
    /// One-slot memo of [`App::estimate_conversation_context`]. See the method
    /// for why the estimate must not be rebuilt on every frame.
    static CONTEXT_ESTIMATE_CACHE: RefCell<Option<(u64, chat::ContextEstimate)>> =
        RefCell::new(None);
}

/// Cache key of [`App::estimate_conversation_context`]: everything the estimate
/// reads (conversation text, mode, permission, plan, workspace root and project
/// memory). Only hashes, no allocation, so it stays cheap enough to compute on
/// every frame while still catching every change that affects the estimate.
fn context_estimate_key(
    conv: &Conversation,
    root_label: &str,
    project_context: &str,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    conv.id.hash(&mut hasher);
    conv.mode.label().hash(&mut hasher);
    conv.permission.label().hash(&mut hasher);
    conv.plan.len().hash(&mut hasher);
    for step in &conv.plan {
        step.title.hash(&mut hasher);
        let status = match step.status {
            chat::PlanStepStatus::Pending => 0u8,
            chat::PlanStepStatus::InProgress => 1u8,
            chat::PlanStepStatus::Done => 2u8,
        };
        status.hash(&mut hasher);
    }
    root_label.hash(&mut hasher);
    project_context.hash(&mut hasher);
    conv.messages.len().hash(&mut hasher);
    for msg in &conv.messages {
        // The request carries the message text only; role decides which side of
        // the split its tokens land on.
        (msg.role == Role::User).hash(&mut hasher);
        msg.text.hash(&mut hasher);
    }
    hasher.finish()
}

fn build_agent_messages_excluding(
    conv: &Conversation,
    root_label: &str,
    skip_index: Option<usize>,
    project_context: &str,
) -> Vec<serde_json::Value> {
    build_agent_messages_impl(conv, root_label, skip_index, project_context)
}

/// Whether `text` contains any CJK ideograph — enough to tell a Chinese
/// message from an English one.
fn text_is_chinese(text: &str) -> bool {
    text.chars().any(|ch| {
        matches!(
            ch as u32,
            0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2A6DF
        )
    })
}

/// Whether user-facing text generated by the model (plan step titles,
/// confirmation questions/options, replies) should be Chinese. It follows the
/// user's latest message, falling back to the UI language when there is no
/// user text yet.
fn reply_language_is_chinese(conv: &Conversation) -> bool {
    let latest_user = conv
        .messages
        .iter()
        .rev()
        .find(|msg| msg.role == Role::User)
        .map(|msg| msg.text.trim())
        .unwrap_or("");
    if latest_user.is_empty() {
        !crate::i18n::is_en()
    } else {
        text_is_chinese(latest_user)
    }
}

fn build_agent_messages_impl(
    conv: &Conversation,
    root_label: &str,
    skip_index: Option<usize>,
    project_context: &str,
) -> Vec<serde_json::Value> {
    let mode = conv.mode;
    // 问答 is always read-only, so tell the model the effective permission.
    let permission = conv.permission.effective(mode);
    // Keep the stable instructions first and the volatile bits (permission,
    // mode, plan progress) at the end: providers cache the request prefix, so
    // switching permission or mode only invalidates the tail.
    let mut system = format!(
        "You are the coding assistant inside the aiapp desktop client.\n\
         Workspace root: {}\n\
         Use the provided tools to inspect and modify files in the workspace when needed (paths are relative to the workspace root). \
         When a run_command tool is available, use it to run builds, tests and lint checks (for example cargo build --offline / cargo test --offline) and read the output before concluding. \
         If the user's request is ambiguous or has several reasonable interpretations, you may call request_confirmation (alone, without other tool calls in the same round) with a concise question and 2-5 options before acting; after the user answers, continue the task. \
         For clear requests, proceed directly without calling request_confirmation. \
         Commands run in the workspace root with stdin closed. \
         Never access paths outside the workspace. Summarise any file changes clearly and answer in the same language as the user's latest message.",
        root_label,
    );
    system.push_str(project_context);
    if matches!(mode, ChatMode::Plan) {
        system.push_str(
            "\nPlan mode: first call update_plan with the complete ordered step list (every step \"pending\") so the user sees the plan above the composer. Then carry out the steps one at a time: call update_plan again with the whole list (marking the current step \"in_progress\") before starting a step and again (\"done\") once it is finished, and apply the code changes with edit_file / write_file as you go. Never leave a step in progress when the turn ends.",
        );
    } else if crate::agent::plan_tool_available(mode) {
        system.push_str(
            "\nIf the request needs several steps or touches several files, call update_plan first with the complete ordered step list (every step \"pending\"): the conversation switches to plan mode and the plan is shown above the composer. Then carry out the steps one at a time, calling update_plan again with the whole list (\"in_progress\" before starting a step, \"done\" once it is finished). For small single-file changes, skip the plan and edit directly.",
        );
    }
    // Plan steps are rendered verbatim above the composer, so their titles must
    // be in the user's language rather than the (English) tool instructions.
    if reply_language_is_chinese(conv) {
        system.push_str(
            "\nLanguage: the user writes in Chinese, so every plan step title passed to update_plan, every question/option of request_confirmation and every reply must be written in Simplified Chinese (keep code identifiers, file paths and command names unchanged).",
        );
    } else {
        system.push_str(
            "\nLanguage: write every plan step title passed to update_plan, every question/option of request_confirmation and every reply in the same language as the user's latest message (keep code identifiers, file paths and command names unchanged).",
        );
    }
    if !conv.plan.is_empty() {
        system.push_str(
            "\nCurrent plan (shared with the user above the composer — the titles are shown verbatim, so rewrite them in the user's language the next time you call update_plan):\n",
        );
        for (index, step) in conv.plan.iter().enumerate() {
            let mark = match step.status {
                chat::PlanStepStatus::Done => "done",
                chat::PlanStepStatus::InProgress => "in_progress",
                chat::PlanStepStatus::Pending => "pending",
            };
            system.push_str(&format!("{}. [{}] {}\n", index + 1, mark, step.title));
        }
    }
    system.push_str(&format!(
        "\nPermission: {} - {}\nChat mode: {} - {}\n",
        permission.label(),
        permission.desc(),
        mode.label(),
        mode.desc()
    ));
    // A reply the user stopped mid-way is not an answer: it is left out so the
    // request before it stays pending. When the user then sends another
    // message, both requests are merged into one user turn, so the model
    // continues the interrupted one and also handles the new one.
    let continue_note = if reply_language_is_chinese(conv) {
        "（上一条请求的执行被停止，请继续完成它，并同时处理下面的新消息）"
    } else {
        "(The previous request was interrupted; continue it and also handle the new message below)"
    };
    let mut history: Vec<serde_json::Value> = Vec::new();
    let mut pending_request = false;
    for (index, msg) in conv.messages.iter().enumerate() {
        if Some(index) == skip_index {
            continue;
        }
        let text = msg.text.trim();
        if text.is_empty() {
            continue;
        }
        match msg.role {
            // Stopped reply: not an answer, so the request before it is still
            // waiting for one.
            Role::Ai if msg.interrupted => {
                pending_request = true;
                continue;
            }
            // The new message of a stopped request: hand both to the model as
            // one turn instead of letting the stop look like a real answer.
            Role::User if pending_request => {
                if let Some(last) = history.last_mut() {
                    if last["role"] == "user" {
                        let previous = last["content"].as_str().unwrap_or_default().to_string();
                        last["content"] = serde_json::Value::String(format!(
                            "{previous}\n\n{continue_note}\n{text}"
                        ));
                        pending_request = false;
                        continue;
                    }
                }
            }
            _ => {}
        }
        pending_request = false;
        let role = match msg.role {
            Role::User => "user",
            Role::Ai => "assistant",
        };
        history.push(serde_json::json!({
            "role": role,
            "content": msg.text,
        }));
    }
    let mut messages = vec![serde_json::json!({
        "role": "system",
        "content": system,
    })];
    messages.extend(history);
    messages
}

/// Snapshot of the explorer / Git panel gathered off the UI thread for a remote
/// workspace: every field costs one or more SSH round-trips, so none of it may
/// run on the UI thread.
struct RemoteRefresh {
    target: WorkspaceTarget,
    title: String,
    status: GitStatus,
    commits: Vec<GitCommit>,
    remote: Option<String>,
    version: String,
    statuses: HashMap<String, char>,
    tree: Result<Vec<TreeNode>, String>,
    selected: Option<(String, bool)>,
    diff_stats: DiffStats,
    diff_text: String,
    patches: Vec<PatchItem>,
    /// `(tab index, rel, fresh content)` for tabs that were clean when the
    /// refresh started.
    tabs: Vec<(usize, String, String)>,
}

/// Snapshot for a fresh remote workspace load: the regular refresh plus the
/// first openable file to show in the editor.
struct RemoteLoad {
    refresh: RemoteRefresh,
    /// `(rel, content)` of the file that should be opened when the editor is
    /// still empty.
    first_file: Option<(String, String)>,
}

/// Gather a fresh remote workspace off the UI thread. The first-file probe
/// runs alongside the regular snapshot instead of after it.
fn collect_remote_load(target: WorkspaceTarget, expanded: HashSet<String>) -> RemoteLoad {
    let probe_target = target.clone();
    let (first_file, refresh) = std::thread::scope(|scope| {
        let probe = scope.spawn(move || {
            let rel = probe_target.first_openable_file()?;
            let file = probe_target.read_text_file(&rel).ok()?;
            Some((rel, file.content))
        });
        let refresh = collect_remote_refresh(target, expanded, None, Vec::new(), false);
        let first_file = probe.join().ok().flatten();
        (first_file, refresh)
    });
    RemoteLoad {
        refresh,
        first_file,
    }
}

/// Gather everything the explorer / Git panel shows for a remote workspace.
/// Runs on a background thread; the caller applies the result on the UI thread.
fn collect_remote_refresh(
    target: WorkspaceTarget,
    expanded: HashSet<String>,
    selected: Option<(String, bool)>,
    tabs: Vec<(usize, String)>,
    with_patches: bool,
) -> RemoteRefresh {
    target.refresh_remote_repos();
    let version = git::version();
    // Each call is an independent SSH round-trip: the panel metadata and the
    // open-tab reloads run on sibling threads while status / tree / diff are
    // gathered here, so a refresh costs one chain instead of three.
    let meta_target = target.clone();
    let tabs_target = target.clone();
    let (title, commits, remote, fresh_tabs, status, statuses, tree, selected, diff_stats, diff_text, patches) =
        std::thread::scope(|scope| {
            let meta = scope.spawn(move || {
                (
                    meta_target.title(),
                    meta_target.git_log(8),
                    meta_target.git_remote_summary(),
                )
            });
            let tab_task = scope.spawn(move || {
                let mut fresh = Vec::new();
                for (index, rel) in tabs {
                    if let Ok(file) = tabs_target.read_text_file(&rel) {
                        fresh.push((index, rel, file.content));
                    }
                }
                fresh
            });
            let status = target.git_status();
            let statuses = target.tree_status_map(&status);
            let tree = target.scan_tree(&expanded, &statuses);
            // Same selection fallback as the local path: keep the selection
            // while the file is still changed, otherwise fall back to the first
            // changed file.
            let still_there = selected.as_ref().is_some_and(|(path, staged)| {
                if *staged {
                    status.staged.iter().any(|file| &file.path == path)
                } else {
                    status.unstaged.iter().any(|file| &file.path == path)
                }
            });
            let selected = if still_there {
                selected
            } else {
                status
                    .unstaged
                    .first()
                    .map(|file| (file.path.clone(), false))
                    .or_else(|| status.staged.first().map(|file| (file.path.clone(), true)))
            };
            let (diff_stats, diff_text) = match &selected {
                Some((path, staged)) => match target.git_diff(path, *staged) {
                    Ok(text) => (git::diff_stats(&text), text),
                    Err(err) => (
                        DiffStats::default(),
                        crate::trf!("无法读取差异：{err}", "Unable to read diff: {err}"),
                    ),
                },
                None => (DiffStats::default(), String::new()),
            };
            // A fresh workspace load doesn't need the per-file patch summary:
            // it costs one SSH round-trip per changed file and nothing displays
            // it until a turn actually writes files.
            let patches = if with_patches {
                patches_from_status(&target, &status)
            } else {
                Vec::new()
            };
            let (title, commits, remote) = meta.join().unwrap_or_default();
            let fresh_tabs = tab_task.join().unwrap_or_default();
            (
                title, commits, remote, fresh_tabs, status, statuses, tree, selected, diff_stats,
                diff_text, patches,
            )
        });
    RemoteRefresh {
        target,
        title,
        status,
        commits,
        remote,
        version,
        statuses,
        tree,
        selected,
        diff_stats,
        diff_text,
        patches,
        tabs: fresh_tabs,
    }
}

fn patches_from_status(target: &WorkspaceTarget, status: &GitStatus) -> Vec<PatchItem> {
    let mut items = Vec::new();
    for file in status.unstaged.iter().chain(status.staged.iter()) {
        if items.iter().any(|p: &PatchItem| p.rel == file.path) {
            continue;
        }
        let diff = match target.git_diff(&file.path, false) {
            Ok(text) if !text.trim().is_empty() => text,
            _ => target.git_diff(&file.path, true).unwrap_or_default(),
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

fn suggest_commit_message(status: &GitStatus) -> String {
    if status.changed_count() == 0 {
        return String::new();
    }
    default_ai_commit_message(status)
}

/// Index of the reply a confirmation continuation should merge into, if any.
///
/// The reply that holds the confirmation card can absorb the continuation only
/// while it is still the last message of the conversation. A free-form "其他"
/// answer appends a user message after it, so the continuation must become a
/// new reply after that message; merging into the earlier one would place the
/// user's answer below the whole continuation once the turn finishes.
fn continuation_target_index(messages: &[AiMessage], message_index: usize) -> Option<usize> {
    (messages.len() == message_index + 1).then_some(message_index)
}

/// A failed turn whose automatic retry is still counting down: it counts as
/// executing (its chat-list row spins). A retry state without a countdown only
/// offers the manual "重试" button — nothing is running, nothing spins.
fn retry_counting_down(state: &RetryState) -> bool {
    state.seconds_left.is_some()
}

/// Conversations that are executing right now, i.e. exactly the rows whose
/// chat-list icon spins: a turn in flight, or a failed turn whose automatic
/// retry is counting down.
fn executing_chat_ids(
    responding: &HashSet<String>,
    retry: &HashMap<String, RetryState>,
) -> Vec<String> {
    let mut ids: Vec<String> = responding.iter().cloned().collect();
    ids.extend(
        retry
            .iter()
            .filter(|(_, state)| retry_counting_down(state))
            .map(|(id, _)| id.clone()),
    );
    ids.sort();
    ids.dedup();
    ids
}

/// Titles of `ids`, in the order the sidebar chat list shows them: project
/// order, then conversation order inside each project.
fn titles_in_chat_list_order(store: &chat::ChatStore, ids: &[String]) -> Vec<String> {
    store
        .projects
        .iter()
        .flat_map(|project| project.conversations.iter())
        .filter(|conv| ids.iter().any(|id| id == &conv.id))
        .map(|conv| conv.title.clone())
        .collect()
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

/// Flush a pending conversation-store write when the app goes away, so quitting
/// inside the debounce window never loses the last edits.
impl Drop for App {
    fn drop(&mut self) {
        if self.chat_save_dirty {
            self.chat_save_dirty = false;
            let _ = chat::save_store(&self.chat);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::LiveOutput;
    use crate::chat::{AgentRound, ToolKind, ToolTrace};

    #[test]
    fn into_rounds_keeps_earlier_text_and_hands_trailing_text_to_the_message() {
        let live = LiveOutput {
            rounds: std::sync::Arc::new(vec![AgentRound {
                reasoning: "先读文件".into(),
                content: "我先看看渲染逻辑。".into(),
                tools: vec![ToolTrace::new("read_file", "src/app.js")
                    .with_kind(ToolKind::Read)
                    .with_target("src/app.js")],
                confirmation: None,
            }]),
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

    #[test]
    fn live_timeline_records_mid_turn_mode_switch_and_plan() {
        use super::{apply_live_progress, LiveTurn};
        use crate::agent::Progress;
        use crate::chat::{ChatMode, PlanStep, PlanStepStatus};

        let mut turn = LiveTurn::default();
        assert!(turn.mode.is_none());
        apply_live_progress(
            &mut turn,
            &Progress::ModeChanged {
                mode: ChatMode::Plan,
            },
        );
        assert_eq!(turn.mode, Some(ChatMode::Plan));
        assert!(turn.status.contains("规划") || turn.status.contains("Plan"));

        let steps = vec![PlanStep {
            title: "改代码".into(),
            status: PlanStepStatus::Pending,
        }];
        apply_live_progress(
            &mut turn,
            &Progress::PlanUpdated {
                steps: steps.clone(),
            },
        );
        assert_eq!(turn.plan.as_deref(), Some(steps.as_slice()));
    }

    #[test]
    fn live_timeline_keeps_pre_tool_text_above_the_running_tool() {
        use super::{apply_live_progress, LiveTurn};
        use crate::agent::Progress;

        let mut turn = LiveTurn::default();
        apply_live_progress(&mut turn, &Progress::CallingModel { round: 1 });
        apply_live_progress(
            &mut turn,
            &Progress::ReasoningDelta {
                text: "先读一下渲染代码".into(),
            },
        );
        apply_live_progress(
            &mut turn,
            &Progress::ContentDelta {
                text: "我先看看渲染逻辑。".into(),
            },
        );
        apply_live_progress(
            &mut turn,
            &Progress::RunningTool {
                name: "read_file".into(),
                detail: "src/app.js".into(),
            },
        );
        // Text streamed before the tool call is closed into its own segment so
        // it renders above the tool card, never under a running tool.
        assert_eq!(turn.output.rounds.len(), 1);
        assert_eq!(turn.output.rounds[0].content, "我先看看渲染逻辑。");
        assert_eq!(turn.output.rounds[0].reasoning, "先读一下渲染代码");
        assert!(turn.output.rounds[0].tools.is_empty());
        assert!(turn.output.current_content.is_empty());
        assert!(turn.output.current_reasoning.is_empty());
        assert_eq!(turn.output.current_traces.len(), 1);

        // Streamed command output fills the running tool only.
        apply_live_progress(
            &mut turn,
            &Progress::ToolOutput {
                text: "fn render() {}\n".into(),
            },
        );
        assert!(turn.output.current_content.is_empty());
        assert_eq!(turn.output.rounds.len(), 1);
        assert!(turn.output.current_traces[0].preview.contains("fn render"));

        // A second tool of the same round adds no empty segment.
        apply_live_progress(
            &mut turn,
            &Progress::RunningTool {
                name: "read_file".into(),
                detail: "src/chat.rs".into(),
            },
        );
        assert_eq!(turn.output.rounds.len(), 1);
        assert_eq!(turn.output.current_traces.len(), 2);

        // The next model round streams its answer below the tools.
        apply_live_progress(&mut turn, &Progress::CallingModel { round: 2 });
        apply_live_progress(
            &mut turn,
            &Progress::ContentDelta {
                text: "已经改好。".into(),
            },
        );
        assert_eq!(turn.output.rounds.len(), 2);
        assert!(turn.output.rounds[1].content.is_empty());
        assert_eq!(turn.output.rounds[1].tools.len(), 2);
        let rounds = super::unwrap_live(turn.output).into_rounds();
        assert_eq!(rounds.len(), 2);
        assert_eq!(rounds[0].content, "我先看看渲染逻辑。");
        assert_eq!(rounds[1].tools.len(), 2);
    }

    #[test]
    fn model_error_text_is_recognised_for_the_retry_button() {
        assert!(super::is_model_error_text(
            "调用模型失败：HTTP 401：Authentication Fails, Your api key: ****750e is invalid"
        ));
        assert!(super::is_model_error_text(
            "Model request failed: HTTP 401: invalid api key"
        ));
        // A reply that failed mid-continuation keeps the error as its last line.
        assert!(super::is_model_error_text(
            "已经改好文件。\n\n调用模型失败：HTTP 500：upstream error"
        ));
        // Normal replies and the "no model configured" notice stay untouched.
        assert!(!super::is_model_error_text("已经完成修改。"));
        assert!(!super::is_model_error_text(
            "尚未配置可用的大模型 API（设置 → 大模型 API）。"
        ));
        assert!(!super::is_model_error_text(""));
    }

    #[test]
    fn joins_and_walks_remote_browse_paths() {
        assert_eq!(super::join_remote_path("/home/dev", "src"), "/home/dev/src");
        assert_eq!(super::join_remote_path("/home/dev/", "src"), "/home/dev/src");
        assert_eq!(super::join_remote_path("~", "proj"), "~/proj");
        assert_eq!(super::remote_parent_path("/home/dev/src"), "/home/dev");
        assert_eq!(super::remote_parent_path("/home"), "/");
        assert_eq!(super::remote_parent_path("/"), "/");
        assert_eq!(super::remote_parent_path("~"), "~");
    }

    #[test]
    fn parses_remote_project_keys_back_into_host_and_dir() {
        // Absolute remote directories survive the `ssh://host/dir` round trip.
        assert_eq!(
            super::parse_remote_project_key("ssh://dev-box/home/dev/app"),
            Some(("dev-box".to_string(), "/home/dev/app".to_string()))
        );
        assert_eq!(
            super::parse_remote_project_key("ssh://dev-box/srv"),
            Some(("dev-box".to_string(), "/srv".to_string()))
        );
        // Home-relative directories are ambiguous in a key and need the store.
        assert_eq!(super::parse_remote_project_key("ssh://dev-box/~/app"), None);
        // Not a remote key at all.
        assert_eq!(super::parse_remote_project_key("/home/dev/app"), None);
        assert_eq!(super::parse_remote_project_key("ssh://"), None);
    }

    #[test]
    fn remote_browser_rows_keep_dotfiles_and_drop_nested_entries() {
        let entry = |name: &str, is_dir: bool, depth: usize| crate::ssh::RemoteEntry {
            path: name.to_string(),
            name: name.to_string(),
            is_dir,
            depth,
        };
        let rows = super::browse_items_from_entries(vec![
            entry("README.md", false, 0),
            entry("src", true, 0),
            entry("main.rs", false, 1),
            entry(".bashrc", false, 0),
            entry(".ssh", true, 0),
        ]);
        let names: Vec<&str> = rows.iter().map(|(name, _)| name.as_str()).collect();
        // Directories come first, and dotfiles are listed instead of being
        // silently dropped (which made a dotfile-only home dir look empty).
        assert_eq!(names, vec![".ssh", "src", ".bashrc", "README.md"]);
    }

    #[test]
    fn composer_draft_stays_with_its_own_conversation() {
        use super::swap_composer_draft;
        use std::collections::HashMap;

        let mut drafts: HashMap<String, String> = HashMap::new();
        let mut owner = Some("conv-a".to_string());

        // Typing in chat A, then opening chat B: B starts empty, A keeps its text.
        let shown = swap_composer_draft(
            &mut drafts,
            &mut owner,
            Some("conv-b".to_string()),
            "给表格加导出按钮",
        );
        assert_eq!(shown, "");
        assert_eq!(owner.as_deref(), Some("conv-b"));
        assert_eq!(
            drafts.get("conv-a").map(String::as_str),
            Some("给表格加导出按钮")
        );

        // Typing in B, then going back to A: A's draft comes back, B's is kept.
        let shown = swap_composer_draft(
            &mut drafts,
            &mut owner,
            Some("conv-a".to_string()),
            "另一条需求",
        );
        assert_eq!(shown, "给表格加导出按钮");
        assert_eq!(drafts.get("conv-b").map(String::as_str), Some("另一条需求"));

        // A chat that was never typed in opens with an empty composer.
        let shown = swap_composer_draft(
            &mut drafts,
            &mut owner,
            Some("conv-c".to_string()),
            "给表格加导出按钮",
        );
        assert_eq!(shown, "");
        assert!(!drafts.contains_key("conv-c"));

        // Whitespace-only text leaves no draft behind.
        let shown = swap_composer_draft(
            &mut drafts,
            &mut owner,
            Some("conv-a".to_string()),
            "  \n ",
        );
        assert_eq!(shown, "给表格加导出按钮");
        assert!(!drafts.contains_key("conv-c"));

        // Staying in the same chat changes nothing.
        let shown = swap_composer_draft(
            &mut drafts,
            &mut owner,
            Some("conv-a".to_string()),
            "改到一半",
        );
        assert_eq!(shown, "改到一半");
        assert_eq!(drafts.get("conv-a").map(String::as_str), Some("给表格加导出按钮"));
    }

    #[test]
    fn restored_draft_puts_the_caret_at_the_end() {
        use super::draft_caret_position;
        use gpui_kit::component::input::Position;

        // Nothing to place a caret after in an empty draft.
        assert_eq!(draft_caret_position(""), None);
        // Single line: caret after the last character.
        assert_eq!(draft_caret_position("加导出按钮"), Some(Position::new(0, 5)));
        // Multi-line: last line, column counted in characters (not bytes), so
        // CJK and multi-byte text land at the real end of the text.
        assert_eq!(
            draft_caret_position("第一行\n第二行 ok"),
            Some(Position::new(1, 6))
        );
        // A trailing newline means an empty last line.
        assert_eq!(draft_caret_position("abc\n"), Some(Position::new(1, 0)));
    }

    #[test]
    fn confirmation_continuation_merges_only_into_the_last_message() {
        use super::continuation_target_index;
        use crate::chat::{AiMessage, Role};

        // Picking an offered option records the answer on the card itself and
        // keeps the turn inside the same reply.
        let messages = vec![AiMessage::user("改一下首页"), AiMessage::ai("要改哪个页面？")];
        assert_eq!(continuation_target_index(&messages, 1), Some(1));

        // A custom "其他" answer appends a user message after the card, so the
        // continuation must become a new reply below that answer instead of
        // merging into the earlier reply (which would leave the answer at the
        // very bottom of the timeline).
        let messages = vec![
            AiMessage::user("改一下首页"),
            AiMessage::ai("要改哪个页面？"),
            AiMessage::user("其他：只改顶部导航栏"),
        ];
        assert_eq!(continuation_target_index(&messages, 1), None);
        assert_eq!(messages[2].role, Role::User);
        assert_eq!(continuation_target_index(&messages, 2), Some(2));
    }

    #[test]
    fn executing_chats_are_the_responding_ones_plus_auto_retries() {
        use super::{executing_chat_ids, retry_counting_down, RetryState};
        use std::collections::{HashMap, HashSet};

        let retry_state = |seconds_left: Option<u32>| RetryState {
            message_index: 0,
            auto_attempts: 0,
            seconds_left,
            timer_id: 0,
        };
        let responding: HashSet<String> = ["conv-live".to_string()].into_iter().collect();
        let retry: HashMap<String, RetryState> = [
            // Automatic retry still counting down: the chat keeps spinning.
            ("conv-retrying".to_string(), retry_state(Some(3))),
            // Automatic retries exhausted: only the manual "重试" button is
            // offered, nothing is running and nothing spins.
            ("conv-failed".to_string(), retry_state(None)),
        ]
        .into_iter()
        .collect();

        assert_eq!(
            executing_chat_ids(&responding, &retry),
            vec!["conv-live".to_string(), "conv-retrying".to_string()]
        );
        assert!(retry_counting_down(&retry_state(Some(1))));
        assert!(!retry_counting_down(&retry_state(None)));
    }

    #[test]
    fn running_titles_follow_the_order_of_the_chat_list() {
        use super::titles_in_chat_list_order;
        use crate::chat::{ChatMode, ChatStore, PermissionMode};

        let mut store = ChatStore::default();
        let first = store.ensure_project("/tmp/one", "one", 1);
        let second = store.ensure_project("/tmp/two", "two", 2);
        let new_chat = |store: &mut ChatStore, project, title: &str, now: u64| {
            store.create_conversation(
                project,
                title,
                PermissionMode::Ask,
                ChatMode::Edit,
                Vec::new(),
                now,
            )
        };
        let a = new_chat(&mut store, first, "第一个对话", 10);
        let b = new_chat(&mut store, second, "第二个对话", 20);
        let c = new_chat(&mut store, first, "第三个对话", 30);

        // Ids arrive scrambled (a HashSet has no order); the dialog lists them
        // in project order, then conversation order inside each project.
        let ids = vec![b.clone(), a.clone(), c.clone()];
        assert_eq!(
            titles_in_chat_list_order(&store, &ids),
            vec!["第一个对话", "第三个对话", "第二个对话"]
        );

        // An id whose conversation was just deleted is simply skipped.
        assert!(titles_in_chat_list_order(&store, &["conv-gone".to_string()]).is_empty());
    }

    #[test]
    fn long_conversations_keep_their_full_history_in_the_request() {
        use super::build_agent_messages;
        use crate::chat::{AiMessage, ChatMode, Conversation, PermissionMode};

        // A conversation far beyond the model window must still produce every
        // message: the request builder no longer drops history (that was the
        // bug that wiped the context — and collapsed the context stats to ~0 —
        // the moment a conversation first went over the budget). Compaction
        // with a summary handles the window instead.
        let mut conv = Conversation::new(
            "conv-long",
            "长对话",
            PermissionMode::Ask,
            ChatMode::Edit,
            Vec::new(),
            0,
        );
        for index in 0..40 {
            conv.messages.push(AiMessage::user_request(&format!(
                "第 {index} 条需求：{}",
                "很长的描述".repeat(400)
            )));
            conv.messages.push(AiMessage::ai("收到，我来处理。".repeat(200)));
        }
        let messages = build_agent_messages(&conv, "/tmp/ws", "");
        assert_eq!(messages.len(), conv.messages.len() + 1);
        assert_eq!(messages[0]["role"], "system");
        assert_eq!(messages[1]["role"], "user");
    }

    #[test]
    fn context_estimate_key_tracks_every_input_of_the_estimate() {
        use super::context_estimate_key;
        use crate::chat::{
            AiMessage, ChatMode, Conversation, PermissionMode, PlanStep, PlanStepStatus,
        };

        let conv = Conversation::new(
            "conv-key",
            "标题",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            vec![AiMessage::user("你好"), AiMessage::ai("你好，需要我做什么？")],
            1,
        );
        let base = context_estimate_key(&conv, "/tmp/ws", "");

        // Same inputs: the memo hits.
        assert_eq!(base, context_estimate_key(&conv, "/tmp/ws", ""));

        // New message.
        let mut more = conv.clone();
        more.messages.push(AiMessage::ai("补充一句"));
        assert_ne!(base, context_estimate_key(&more, "/tmp/ws", ""));

        // Edited message text (same length, so only hashing the text catches it).
        let mut edited = conv.clone();
        edited.messages[0].text = "您好".into();
        assert_ne!(base, context_estimate_key(&edited, "/tmp/ws", ""));

        // Mode / permission change the tool definitions and the system prompt.
        let mut plan_mode = conv.clone();
        plan_mode.mode = ChatMode::Plan;
        assert_ne!(base, context_estimate_key(&plan_mode, "/tmp/ws", ""));
        let mut read_only = conv.clone();
        read_only.permission = PermissionMode::ReadOnly;
        assert_ne!(base, context_estimate_key(&read_only, "/tmp/ws", ""));

        // Plan progress is part of the system prompt.
        let mut planned = conv.clone();
        planned.plan.push(PlanStep {
            title: "第一步".into(),
            status: PlanStepStatus::Pending,
        });
        assert_ne!(base, context_estimate_key(&planned, "/tmp/ws", ""));

        // Workspace root and project memory.
        assert_ne!(base, context_estimate_key(&conv, "/tmp/other", ""));
        assert_ne!(base, context_estimate_key(&conv, "/tmp/ws", "\n记忆"));
    }

    #[test]
    fn plan_step_titles_follow_the_user_language() {
        use super::{build_agent_messages, text_is_chinese};
        use crate::chat::{AiMessage, ChatMode, Conversation, PermissionMode};

        assert!(text_is_chinese("把客户列表加一个导出按钮"));
        assert!(!text_is_chinese("add an export button"));
        assert!(!text_is_chinese("src/app.rs"));

        let conversation = |text: &str| {
            let mut conv = Conversation::new(
                "conv-lang",
                "语言",
                PermissionMode::AutoEdit,
                ChatMode::Plan,
                Vec::new(),
                0,
            );
            conv.messages.push(AiMessage::user(text));
            conv
        };
        let system_of = |conv: &Conversation| -> String {
            build_agent_messages(conv, "/tmp/ws", "")[0]["content"]
                .as_str()
                .unwrap()
                .to_string()
        };

        // A Chinese user gets an explicit Simplified Chinese instruction, so
        // the plan rendered above the composer is not in English.
        let zh = system_of(&conversation("给客户列表加导出按钮"));
        assert!(zh.contains("the user writes in Chinese"));
        assert!(zh.contains("plan step title"));
        assert!(zh.contains("Simplified Chinese"));

        // An English user keeps the neutral "same language as the user" rule.
        let en = system_of(&conversation("add an export button to the customer list"));
        assert!(en.contains("plan step title"));
        assert!(en.contains("in the same language as the user's latest message"));
        assert!(!en.contains("the user writes in Chinese"));
    }

    #[test]
    fn a_stopped_request_is_continued_with_the_next_message() {
        use super::build_agent_messages;
        use crate::chat::{AiMessage, ChatMode, Conversation, PermissionMode};

        let conversation = |first: &str, stopped: &str, next: &str| {
            Conversation::new(
                "conv-stop",
                "标题",
                PermissionMode::AutoEdit,
                ChatMode::Edit,
                vec![
                    AiMessage::user_request(first),
                    AiMessage::ai_interrupted(stopped),
                    AiMessage::user_request(next),
                ],
                0,
            )
        };
        let user_turn = |conv: &Conversation| -> String {
            let messages = build_agent_messages(conv, "/tmp/ws", "");
            // system + a single user turn: the stopped reply is not an answer,
            // so both requests reach the model together.
            assert_eq!(messages.len(), 2);
            assert_eq!(messages[1]["role"], "user");
            messages[1]["content"].as_str().unwrap().to_string()
        };

        // Stopped before anything streamed: the placeholder does not count as
        // a reply and the next message carries both requests.
        let mut conv = conversation(
            "把客户列表加上导出按钮",
            "已停止生成。",
            "顺便把单元测试跑一遍",
        );
        let content = user_turn(&conv);
        assert!(content.contains("把客户列表加上导出按钮"));
        assert!(content.contains("顺便把单元测试跑一遍"));
        assert!(content.contains("上一条请求的执行被停止"));
        assert!(!content.contains("已停止生成。"));
        assert!(content.find("导出按钮").unwrap() < content.find("单元测试").unwrap());

        // The same holds for a reply that was cut off mid-sentence.
        let partial = conversation("重构导出逻辑", "我已经改了 a.rs，接下来", "测试也要跑");
        let content = user_turn(&partial);
        assert!(content.contains("重构导出逻辑"));
        assert!(content.contains("测试也要跑"));
        assert!(!content.contains("我已经改了 a.rs"));

        // English users get the English note.
        let english = conversation("add an export button", "Generation stopped.", "and run the tests");
        assert!(user_turn(&english).contains("previous request was interrupted"));

        // Once a real reply lands, the turns stay apart and nothing is merged.
        conv.messages.push(AiMessage::ai("两件事都做完了。"));
        conv.messages.push(AiMessage::user_request("再补一个空态提示"));
        let messages = build_agent_messages(&conv, "/tmp/ws", "");
        assert_eq!(messages.len(), 4);
        assert_eq!(messages[2]["role"], "assistant");
        assert_eq!(messages[3]["role"], "user");
        assert_eq!(messages[3]["content"], "再补一个空态提示");
        // The stopped request is answered now; only the fresh request that was
        // just appended is still pending.
        assert_eq!(
            conv.pending_user_requests(),
            vec![conv.messages.len() - 1]
        );
    }
}
