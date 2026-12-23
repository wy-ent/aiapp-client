//! Project-grouped developer conversations.
//!
//! Every opened working directory becomes a project keyed by its canonical
//! path; different directories are different projects. Conversations, their
//! messages, permission preset, chat mode and requirement confirmations are
//! persisted in `~/.config/aiapp/chat_store.json`.

use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

static ID_COUNTER: AtomicU64 = AtomicU64::new(0);

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn next_id(prefix: &str) -> String {
    let counter = ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{}-{counter}", now_ms())
}

/// Basic permission presets for AI conversation actions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    /// Derived, read-only state: what 问答 (`ChatMode::Ask`) always runs as.
    /// Kept in the enum so stored conversations stay readable and the UI can
    /// show the effective permission; it is not offered in the selector.
    ReadOnly,
    /// Ask before applying file changes or running commands.
    Ask,
    /// Apply file edits automatically; run commands without asking unless they
    /// hit the high-risk blacklist (see `command_tools::is_high_risk_command`).
    #[default]
    AutoEdit,
    /// Apply edits and run commands without asking.
    FullAccess,
}

impl PermissionMode {
    /// Permission presets offered in the selector. `ReadOnly` is derived from
    /// the chat mode (问答 = read-only), so it is not a choice of its own.
    pub const ALL: [PermissionMode; 3] = [
        PermissionMode::Ask,
        PermissionMode::AutoEdit,
        PermissionMode::FullAccess,
    ];

    /// The permission that actually applies for a chat mode: 问答 only reads,
    /// so it always behaves as [`PermissionMode::ReadOnly`] whatever preset is
    /// stored on the conversation.
    pub fn effective(self, mode: ChatMode) -> PermissionMode {
        if matches!(mode, ChatMode::Ask) {
            PermissionMode::ReadOnly
        } else {
            self
        }
    }

    pub fn label(self) -> &'static str {
        use crate::i18n::tr;
        match self {
            PermissionMode::ReadOnly => tr("只读", "Read only"),
            PermissionMode::Ask => tr("每次询问", "Ask every time"),
            PermissionMode::AutoEdit => tr("自动编辑", "Auto edit"),
            PermissionMode::FullAccess => tr("完全访问", "Full access"),
        }
    }

    pub fn desc(self) -> &'static str {
        use crate::i18n::tr;
        match self {
            PermissionMode::ReadOnly => tr(
                "仅分析和回答问题，不修改文件",
                "Analyse and answer questions only; never modify files",
            ),
            PermissionMode::Ask => tr(
                "修改文件或执行命令前先请求确认",
                "Ask before modifying files or running commands",
            ),
            PermissionMode::AutoEdit => tr(
                "自动应用文件修改，命令默认直接执行，仅高危命令需确认",
                "Apply edits and run commands automatically; only high-risk commands ask",
            ),
            PermissionMode::FullAccess => tr(
                "自动修改文件并执行命令，仅用于可信项目",
                "Modify files and run commands without asking; trusted projects only",
            ),
        }
    }

    /// Stable discriminant used by [`LivePermission`].
    pub fn as_u8(self) -> u8 {
        match self {
            PermissionMode::ReadOnly => 0,
            PermissionMode::Ask => 1,
            PermissionMode::AutoEdit => 2,
            PermissionMode::FullAccess => 3,
        }
    }

    pub fn from_u8(value: u8) -> Self {
        match value {
            0 => PermissionMode::ReadOnly,
            2 => PermissionMode::AutoEdit,
            3 => PermissionMode::FullAccess,
            _ => PermissionMode::Ask,
        }
    }
}

/// A live, shared permission mode.
///
/// The UI updates it whenever the user switches the mode, and a running agent
/// loop reads it before every tool call, so a switch takes effect immediately
/// instead of only on the next turn.
#[derive(Clone, Debug)]
pub struct LivePermission(Arc<AtomicU8>);

impl LivePermission {
    pub fn new(mode: PermissionMode) -> Self {
        Self(Arc::new(AtomicU8::new(mode.as_u8())))
    }

    pub fn get(&self) -> PermissionMode {
        PermissionMode::from_u8(self.0.load(Ordering::Relaxed))
    }

    pub fn set(&self, mode: PermissionMode) {
        self.0.store(mode.as_u8(), Ordering::Relaxed);
    }
}

impl From<PermissionMode> for LivePermission {
    fn from(mode: PermissionMode) -> Self {
        LivePermission::new(mode)
    }
}

/// Common conversation modes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ChatMode {
    /// Questions and explanations only.
    Ask,
    /// Modify code according to the request.
    #[default]
    Edit,
    /// Plan first, without changing files.
    Plan,
    /// Diagnose issues and suggest/apply fixes.
    Debug,
}

impl ChatMode {
    pub const ALL: [ChatMode; 4] = [
        ChatMode::Ask,
        ChatMode::Edit,
        ChatMode::Plan,
        ChatMode::Debug,
    ];

    pub fn label(self) -> &'static str {
        use crate::i18n::tr;
        match self {
            ChatMode::Ask => tr("问答", "Ask"),
            ChatMode::Edit => tr("编辑", "Edit"),
            ChatMode::Plan => tr("规划", "Plan"),
            ChatMode::Debug => tr("调试", "Debug"),
        }
    }

    pub fn desc(self) -> &'static str {
        use crate::i18n::tr;
        match self {
            ChatMode::Ask => tr(
                "解释代码、回答问题，不修改文件",
                "Explain code and answer questions without modifying files",
            ),
            ChatMode::Edit => tr(
                "按需求修改代码并给出变更摘要（复杂任务会自动先列计划）",
                "Modify code as requested and summarise the changes (complex tasks switch to a plan first)",
            ),
            ChatMode::Plan => tr(
                "先列出执行计划，再按计划修改代码",
                "Lay out the plan first, then implement it step by step",
            ),
            ChatMode::Debug => tr(
                "定位问题原因并给出修复建议",
                "Diagnose issues and suggest or apply fixes",
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Ai,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PatchItem {
    pub rel: String,
    #[serde(default)]
    pub added: usize,
    #[serde(default)]
    pub removed: usize,
}

/// What a confirmation card is asking for: a product requirement choice, or
/// permission to act on the workspace (modify files / run a command).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfirmationKind {
    /// The model asked the user to pick between requirement options.
    #[default]
    Requirement,
    /// The model asked for permission to modify files or run a command.
    Permission,
}

impl ConfirmationKind {
    /// Card header label for this kind of confirmation.
    pub fn label(self) -> &'static str {
        match self {
            Self::Requirement => crate::i18n::tr("需求确认", "Confirm requirements"),
            Self::Permission => crate::i18n::tr("权限确认", "Permission request"),
        }
    }
}

/// Confirmation card attached to an AI message. The user can pick
/// one of the offered options or type a custom answer through "其他".
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequirementConfirmation {
    pub question: String,
    pub options: Vec<String>,
    /// Requirement question vs workspace permission request.
    #[serde(default)]
    pub kind: ConfirmationKind,
    #[serde(default)]
    pub resolved: Option<String>,
    #[serde(default)]
    pub resolved_custom: bool,
    /// Byte ranges of `question` the approval card paints red: the high-risk
    /// keyword(s) that made the request wait for confirmation.
    #[serde(default)]
    pub highlights: Vec<RiskSpan>,
}

/// A byte range of [`RequirementConfirmation::question`] to highlight.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RiskSpan {
    pub start: usize,
    pub end: usize,
}

impl RequirementConfirmation {
    pub fn pending(&self) -> bool {
        self.resolved.is_none()
    }

    /// A product-requirement question with options to pick from.
    pub fn requirement(question: impl Into<String>, options: Vec<String>) -> Self {
        Self {
            question: question.into(),
            options,
            kind: ConfirmationKind::Requirement,
            resolved: None,
            resolved_custom: false,
            highlights: Vec::new(),
        }
    }

    /// A permission request for workspace actions (file writes / commands).
    pub fn permission(question: impl Into<String>, options: Vec<String>) -> Self {
        Self {
            question: question.into(),
            options,
            kind: ConfirmationKind::Permission,
            resolved: None,
            resolved_custom: false,
            highlights: Vec::new(),
        }
    }

    /// Highlight the high-risk keywords inside `question`.
    pub fn with_highlights(mut self, highlights: Vec<RiskSpan>) -> Self {
        self.highlights = highlights;
        self
    }
}

/// Which kind of tool a [`ToolTrace`] recorded, used to pick the compact
/// one-line summary (`已读取 file.rs L55-124`, `编辑 agent.rs +14 −1`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    #[default]
    Other,
    Read,
    Edit,
    Write,
    List,
    Command,
    Confirm,
    Plan,
}

/// A single tool invocation recorded for an assistant message, with a short
/// preview of the result so users can glance at what the model read/wrote.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolTrace {
    pub name: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub preview: String,
    /// Structured metadata driving the compact summary line.
    #[serde(default)]
    pub kind: ToolKind,
    /// Display target of the summary line (file name / command).
    #[serde(default)]
    pub target: String,
    /// 1-based inclusive line range touched by `read_file`.
    #[serde(default)]
    pub lines: Option<(usize, usize)>,
    /// Changed line counts for `edit_file` / `write_file`.
    #[serde(default)]
    pub added: usize,
    #[serde(default)]
    pub removed: usize,
    /// Whether the call failed; the summary then reports the failure.
    #[serde(default)]
    pub failed: bool,
}

impl ToolTrace {
    pub fn new(name: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            detail: detail.into(),
            ..Self::default()
        }
    }

    pub fn with_kind(mut self, kind: ToolKind) -> Self {
        self.kind = kind;
        self
    }

    /// Tool kind implied by a tool name, so a trace created *before* the tool
    /// ran (the live placeholder) already shows the right icon and verb.
    pub fn kind_for_tool(name: &str) -> ToolKind {
        match name {
            "read_file" => ToolKind::Read,
            "edit_file" => ToolKind::Edit,
            "write_file" => ToolKind::Write,
            "list_files" => ToolKind::List,
            "run_command" => ToolKind::Command,
            "request_confirmation" => ToolKind::Confirm,
            "update_plan" => ToolKind::Plan,
            _ => ToolKind::Other,
        }
    }

    pub fn with_target(mut self, target: impl Into<String>) -> Self {
        self.target = target.into();
        self
    }

    pub fn with_lines(mut self, start: usize, end: usize) -> Self {
        self.lines = Some((start, end));
        self
    }

    pub fn with_diff(mut self, added: usize, removed: usize) -> Self {
        self.added = added;
        self.removed = removed;
        self
    }

    pub fn with_preview(mut self, preview: impl Into<String>) -> Self {
        self.preview = preview.into();
        self
    }

    pub fn with_failed(mut self, failed: bool) -> Self {
        self.failed = failed;
        self
    }

    /// Verb shown at the head of the summary line (`已读取`, `编辑`, `运行`…).
    pub fn verb(&self) -> String {
        use crate::i18n::tr;
        if self.kind == ToolKind::Other {
            return self.name.clone();
        }
        match self.kind {
            ToolKind::Read => {
                if self.failed {
                    tr("读取失败", "Read failed")
                } else {
                    tr("已读取", "Read")
                }
            }
            ToolKind::Edit => {
                if self.failed {
                    tr("编辑失败", "Edit failed")
                } else {
                    tr("编辑", "Edit")
                }
            }
            ToolKind::Write => {
                if self.failed {
                    tr("写入失败", "Write failed")
                } else {
                    tr("写入", "Write")
                }
            }
            ToolKind::List => tr("已列出", "Listed"),
            ToolKind::Command => {
                if self.failed {
                    tr("命令失败", "Command failed")
                } else {
                    tr("运行", "Ran")
                }
            }
            ToolKind::Confirm => tr("需求确认", "Confirm"),
            ToolKind::Plan => {
                if self.failed {
                    tr("计划更新失败", "Plan update failed")
                } else {
                    tr("更新计划", "Plan")
                }
            }
            ToolKind::Other => self.name.as_str(),
        }
        .to_string()
    }

    /// Target of the summary line: the file name (no directory) for file
    /// tools, the command for `run_command`.
    pub fn target_label(&self) -> String {
        let raw = if self.target.trim().is_empty() {
            self.detail.trim()
        } else {
            self.target.trim()
        };
        match self.kind {
            ToolKind::Command => short_text(raw, 32),
            ToolKind::Read | ToolKind::Edit | ToolKind::Write => {
                file_display_name(raw)
            }
            ToolKind::List | ToolKind::Confirm | ToolKind::Other | ToolKind::Plan => {
                short_text(raw, 32)
            }
        }
    }

    /// Range / diff suffix: `L55-124` for reads, `+14 −1` for edits/writes.
    pub fn suffix(&self) -> String {
        match self.kind {
            ToolKind::Read => match self.lines {
                Some((start, end)) if start == end => format!("L{start}"),
                Some((start, end)) => format!("L{start}-{end}"),
                None => String::new(),
            },
            ToolKind::Edit | ToolKind::Write => {
                if self.added == 0 && self.removed == 0 {
                    String::new()
                } else {
                    format!("+{} −{}", self.added, self.removed)
                }
            }
            _ => String::new(),
        }
    }

    /// Single-line fallback description (`已读取 file_tools.rs L55-124`).
    pub fn summary(&self) -> String {
        let verb = self.verb();
        let target = self.target_label();
        let suffix = self.suffix();
        let mut out = verb;
        if !target.is_empty() {
            out.push(' ');
            out.push_str(&target);
        }
        if !suffix.is_empty() {
            out.push(' ');
            out.push_str(&suffix);
        }
        out
    }
}

/// Last path segment of a workspace-relative path (`src/a/agent.rs` → `agent.rs`).
pub fn file_display_name(path: &str) -> String {
    let clean = path.trim().replace('\\', "/");
    let clean = clean.trim_end_matches('/');
    match clean.rsplit('/').next() {
        Some(name) if !name.is_empty() => name.to_string(),
        _ => clean.to_string(),
    }
}

/// One model round inside an assistant turn: the reasoning streamed during
/// that round, the tool calls it made, and an optional requirement
/// confirmation card that paused the turn at this point in the timeline.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRound {
    #[serde(default)]
    pub reasoning: String,
    /// Assistant text streamed in this round before the tool calls it made.
    /// The final round's text is the message body itself, so only rounds that
    /// were followed by another model call carry it here.
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub tools: Vec<ToolTrace>,
    #[serde(default)]
    pub confirmation: Option<RequirementConfirmation>,
}

#[derive(Clone, Debug, Serialize)]
pub struct AiMessage {
    pub role: Role,
    pub text: String,
    /// How many times this user request has been sent to the model. The first
    /// send is 1; editing a sent message and sending it again increments it.
    /// 0 for messages that were never dispatched (welcome notes, demo seeds).
    #[serde(default)]
    pub attempts: u32,
    /// Chronological rounds of this reply: thinking + tool calls per round,
    /// with any confirmation card rendered right where it was requested.
    #[serde(default)]
    pub rounds: Vec<AgentRound>,
    #[serde(default)]
    pub patches: Vec<PatchItem>,
    #[serde(default)]
    pub commit_prompt: bool,
    #[serde(default)]
    pub applied: bool,
    /// True when the turn producing this reply was cut short by the user (the
    /// stop button or a new request interrupting it). The message stays in the
    /// transcript, but it is not a real answer: the request before it is still
    /// pending, so the next turn dispatches that request again together with
    /// whatever the user sends next.
    #[serde(default)]
    pub interrupted: bool,
}

/// Wire format for reading chat stores written before per-round timelines
/// existed (flat `thinking` / `tool_trace` / `confirmation` fields).
#[derive(Deserialize)]
struct AiMessageWire {
    role: Role,
    text: String,
    #[serde(default)]
    attempts: u32,
    #[serde(default)]
    rounds: Vec<AgentRound>,
    #[serde(default)]
    thinking: String,
    #[serde(default)]
    patches: Vec<PatchItem>,
    #[serde(default)]
    commit_prompt: bool,
    #[serde(default)]
    applied: bool,
    #[serde(default)]
    interrupted: bool,
    #[serde(default)]
    confirmation: Option<RequirementConfirmation>,
    #[serde(default)]
    tool_trace: Vec<ToolTrace>,
}

impl<'de> Deserialize<'de> for AiMessage {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let wire = AiMessageWire::deserialize(deserializer)?;
        let mut rounds = wire.rounds;
        if rounds.is_empty()
            && (!wire.thinking.trim().is_empty()
                || !wire.tool_trace.is_empty()
                || wire.confirmation.is_some())
        {
            rounds.push(AgentRound {
                reasoning: wire.thinking,
                content: String::new(),
                tools: wire.tool_trace,
                confirmation: wire.confirmation,
            });
        }
        Ok(AiMessage {
            role: wire.role,
            text: wire.text,
            attempts: wire.attempts,
            rounds,
            patches: wire.patches,
            commit_prompt: wire.commit_prompt,
            applied: wire.applied,
            interrupted: wire.interrupted,
        })
    }
}

impl AiMessage {
    pub fn user(text: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            text: text.into(),
            attempts: 0,
            rounds: Vec::new(),
            patches: Vec::new(),
            commit_prompt: false,
            applied: false,
            interrupted: false,
        }
    }

    pub fn ai(text: impl Into<String>) -> Self {
        Self {
            role: Role::Ai,
            text: text.into(),
            attempts: 0,
            rounds: Vec::new(),
            patches: Vec::new(),
            commit_prompt: false,
            applied: false,
            interrupted: false,
        }
    }

    /// An assistant message whose turn was cut short by the user (the stop
    /// button, or a new request interrupting the running turn). It is shown in
    /// the transcript but does not count as an answer: the request before it
    /// stays pending and is dispatched again with the next user message.
    pub fn ai_interrupted(text: impl Into<String>) -> Self {
        let mut message = Self::ai(text);
        message.interrupted = true;
        message
    }

    /// A user request that is about to be sent to the model for the first time.
    pub fn user_request(text: impl Into<String>) -> Self {
        let mut message = Self::user(text);
        message.attempts = 1;
        message
    }

    /// Record another dispatch of this request (an edited message sent again).
    pub fn bump_attempts(&mut self) {
        self.attempts = self.attempts.max(1) + 1;
    }

    /// AI message carrying the model's thinking text for a collapsible panel.
    pub fn ai_with_thinking(text: impl Into<String>, thinking: impl Into<String>) -> Self {
        let mut message = Self::ai(text);
        message.push_round(AgentRound {
            reasoning: thinking.into(),
            ..Default::default()
        });
        message
    }

    pub fn push_round(&mut self, round: AgentRound) {
        self.rounds.push(round);
    }

    pub fn with_confirmation(mut self, question: String, options: Vec<String>) -> Self {
        self.set_pending_confirmation(RequirementConfirmation::requirement(question, options));
        self
    }

    /// Attach a pending confirmation to the last round (the round that asked
    /// for it), or start a confirmation-only round when there is none.
    pub fn set_pending_confirmation(&mut self, conf: RequirementConfirmation) {
        match self.rounds.last_mut() {
            Some(round) if round.confirmation.is_none() => round.confirmation = Some(conf),
            _ => self.rounds.push(AgentRound {
                confirmation: Some(conf),
                ..Default::default()
            }),
        }
    }

    pub fn latest_confirmation(&self) -> Option<&RequirementConfirmation> {
        self.rounds
            .iter()
            .rev()
            .find_map(|round| round.confirmation.as_ref())
    }

    pub fn has_pending_confirmation(&self) -> bool {
        self.rounds
            .iter()
            .any(|round| round.confirmation.as_ref().is_some_and(|c| c.pending()))
    }

    /// The pending confirmation of this message, if any.
    pub fn pending_confirmation_mut(&mut self) -> Option<&mut RequirementConfirmation> {
        for round in self.rounds.iter_mut().rev() {
            if let Some(conf) = round.confirmation.as_mut() {
                if conf.pending() {
                    return Some(conf);
                }
            }
        }
        None
    }
}

/// Status of one step of the execution plan the assistant laid out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PlanStepStatus {
    #[default]
    Pending,
    InProgress,
    Done,
}

/// One step of the plan shown above the composer (plan mode).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanStep {
    pub title: String,
    #[serde(default)]
    pub status: PlanStepStatus,
}

impl PlanStep {
    pub fn new(title: impl Into<String>, status: PlanStepStatus) -> Self {
        Self {
            title: title.into(),
            status,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Conversation {
    pub id: String,
    pub title: String,
    /// True once the title was generated automatically (by the model), so the
    /// first user message no longer doubles as the chat title.
    #[serde(default)]
    pub title_auto: bool,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default)]
    pub permission: PermissionMode,
    #[serde(default)]
    pub mode: ChatMode,
    #[serde(default)]
    pub messages: Vec<AiMessage>,
    /// Execution plan of this conversation (plan mode). Shown above the
    /// composer with its progress; empty when no plan was laid out yet.
    #[serde(default)]
    pub plan: Vec<PlanStep>,
    /// True when a reply finished while the user was not looking at this
    /// conversation: the chat list shows a green dot until it is opened.
    #[serde(default)]
    pub unread: bool,
    /// Cumulative model usage and the context split of the latest request.
    #[serde(default)]
    pub stats: ConversationStats,
}

impl Conversation {
    pub fn new(
        id: impl Into<String>,
        title: impl Into<String>,
        permission: PermissionMode,
        mode: ChatMode,
        messages: Vec<AiMessage>,
        now: u64,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            title_auto: false,
            created_at: now,
            updated_at: now,
            permission,
            mode,
            messages,
            plan: Vec::new(),
            unread: false,
            stats: ConversationStats::default(),
        }
    }

    /// `(done, total)` progress of the execution plan.
    pub fn plan_progress(&self) -> (usize, usize) {
        let done = self
            .plan
            .iter()
            .filter(|step| step.status == PlanStepStatus::Done)
            .count();
        (done, self.plan.len())
    }

    /// Flag a finished reply the user has not seen yet (chat list green dot).
    /// Returns true when the flag changed.
    pub fn mark_unread(&mut self) -> bool {
        let changed = !self.unread;
        self.unread = true;
        changed
    }

    /// Clear the green dot because the conversation was opened. Returns true
    /// when the flag changed.
    pub fn mark_read(&mut self) -> bool {
        let changed = self.unread;
        self.unread = false;
        changed
    }

    /// Whether the title is still the empty / "新对话" placeholder and may be
    /// replaced by an automatically generated one.
    pub fn title_is_placeholder(&self) -> bool {
        let title = self.title.trim();
        title.is_empty()
            || title == "新对话"
            || title == crate::i18n::tr("新对话", "New Chat")
            || title == title_pending()
    }

    /// Whether an automatic title may be written for this conversation: it is
    /// still a placeholder, or it only carries the provisional first-message
    /// title (never a model-generated one).
    pub fn accepts_auto_title(&self, provisional: &str) -> bool {
        self.title_is_placeholder()
            || (!self.title_auto && self.title.trim() == provisional.trim())
    }

    pub fn pending_confirmation_index(&self) -> Option<usize> {
        self.messages
            .iter()
            .rposition(|m| m.has_pending_confirmation())
    }

    /// Mark every pending confirmation in this conversation as resolved with
    /// `reason`. Returns true when anything changed.
    pub fn resolve_pending_confirmations(&mut self, reason: &str) -> bool {
        let mut changed = false;
        for msg in self.messages.iter_mut() {
            for round in msg.rounds.iter_mut() {
                if let Some(conf) = round.confirmation.as_mut() {
                    if conf.pending() {
                        conf.resolved = Some(reason.to_string());
                        conf.resolved_custom = false;
                        changed = true;
                    }
                }
            }
        }
        changed
    }

    /// Indexes of the user requests that still await a real answer, oldest
    /// first. A reply that was cut short by the user (stopped or interrupted)
    /// does not count as an answer, so the request before it stays pending and
    /// is dispatched again with the next user message. The walk stops at the
    /// first completed reply, so finished history is never re-sent.
    pub fn pending_user_requests(&self) -> Vec<usize> {
        let mut pending = Vec::new();
        for (index, msg) in self.messages.iter().enumerate().rev() {
            match msg.role {
                Role::User => pending.push(index),
                Role::Ai if !msg.interrupted => break,
                Role::Ai => {}
            }
        }
        pending.reverse();
        pending
    }

    /// Rewrite a user message in place and drop everything that followed it,
    /// then count another dispatch of that request. Used by the inline "edit
    /// and send again" flow: the reply to the old text is stale, so the turn is
    /// rebuilt from the edited message.
    ///
    /// Returns false when the index is not a user message or the text is
    /// empty, leaving the conversation untouched.
    pub fn edit_user_message(&mut self, index: usize, text: &str, now: u64) -> bool {
        let text = text.trim();
        if text.is_empty() {
            return false;
        }
        // Only the latest request may be edited: re-sending an earlier one
        // would drop every message that came after it.
        let latest_user = self
            .messages
            .iter()
            .rposition(|msg| msg.role == Role::User);
        if latest_user != Some(index) {
            return false;
        }
        let msg = &mut self.messages[index];
        msg.text = text.to_string();
        msg.bump_attempts();
        // A reply that already followed the edited request (a stopped
        // placeholder or a partial stream) belongs to the old text: drop it.
        self.messages.truncate(index + 1);
        self.updated_at = now;
        true
    }

    /// Append a user request and an AI reply carrying a requirement
    /// confirmation (offered options + custom "其他" input).
    pub fn push_user_request(&mut self, text: &str, now: u64) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        // A brand new request supersedes any earlier unanswered confirmation.
        self.resolve_pending_confirmations(crate::i18n::tr(
            "已跳过（继续输入新需求）",
            "Skipped (sent a new request)",
        ));
        if self.title_is_placeholder() {
            self.title = title_from_text(text);
        }
        self.updated_at = now;
        self.messages.push(AiMessage::user(text));
        self.messages.push(build_requirement_reply(
            text,
            self.permission,
            self.mode,
        ));
    }

    /// Resolve a pending requirement confirmation with an option or custom
    /// text, then append the user's answer and an AI follow-up.
    pub fn resolve_confirmation(
        &mut self,
        message_index: usize,
        answer: &str,
        custom: bool,
        now: u64,
    ) -> Result<(), String> {
        let answer = answer.trim();
        if answer.is_empty() {
            return Err(crate::i18n::tr(
                "请输入确认内容",
                "Please enter a confirmation answer",
            )
            .to_string());
        }
        let permission = self.permission;
        let mode = self.mode;
        let Some(msg) = self.messages.get_mut(message_index) else {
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

        self.updated_at = now;
        let (prefix, sep) = if custom {
            (crate::i18n::tr("其他", "Other"), crate::i18n::tr("：", ": "))
        } else {
            (crate::i18n::tr("选择", "Choice"), crate::i18n::tr("：", ": "))
        };
        self.messages
            .push(AiMessage::user(format!("{prefix}{sep}{answer}")));
        self.messages.push(AiMessage::ai(build_confirmation_follow_up(
            answer, custom, permission, mode,
        )));
        Ok(())
    }
}

fn short_text(text: &str, max_chars: usize) -> String {
    let clean = text.replace(['\n', '\r'], " ");
    let clean = clean.trim();
    if clean.chars().count() <= max_chars {
        clean.to_string()
    } else {
        let mut out: String = clean.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

/// Placeholder shown while the model is asked for a conversation title.
pub fn title_pending() -> String {
    crate::i18n::tr("生成标题中…", "Naming chat…").to_string()
}

pub fn title_from_text(text: &str) -> String {
    let first_line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let clean = first_line.trim();
    if clean.is_empty() {
        crate::i18n::tr("新对话", "New Chat").to_string()
    } else {
        short_text(clean, 18)
    }
}

/// Clean up a model-generated chat title: keep the first non-empty line, drop
/// quotes / markdown marks / a "标题：" prefix and trailing punctuation, and
/// cap the length. Returns an empty string when nothing usable is left.
pub fn sanitize_generated_title(raw: &str) -> String {
    fn is_mark(ch: char) -> bool {
        ch.is_whitespace()
            || matches!(
                ch,
                '"' | '\'' | '`' | '“' | '”' | '‘' | '’' | '「' | '」' | '《' | '》' | '#' | '*'
            )
    }
    fn is_punct(ch: char) -> bool {
        ch.is_whitespace() || "。.,，、；;：:!！?？~～".contains(ch)
    }
    let first = raw
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    let mut clean = first;
    loop {
        let before = clean;
        clean = clean.trim_matches(is_mark);
        clean = clean.trim_end_matches(is_punct);
        for prefix in ["标题：", "标题:", "title:", "Title:", "标题 "] {
            if let Some(rest) = clean.strip_prefix(prefix) {
                clean = rest.trim();
            }
        }
        if clean == before {
            break;
        }
    }
    if clean.is_empty() {
        return String::new();
    }
    short_text(clean, 18)
}

fn confirmation_options(mode: ChatMode) -> Vec<String> {
    use crate::i18n::tr;
    let options: Vec<&'static str> = match mode {
        ChatMode::Ask => vec![
            tr("只解释原理，不改代码", "Explain the principle only, do not change code"),
            tr("给出示例代码片段", "Provide an example code snippet"),
            tr("按需求实现改动", "Implement the change as requested"),
        ],
        ChatMode::Edit => vec![
            tr("按默认方案直接实现", "Implement directly with the default plan"),
            tr("先看方案再决定", "Show the plan first, then decide"),
            tr("只改样式，不动逻辑", "Change styles only, keep logic untouched"),
        ],
        ChatMode::Plan => vec![
            tr("先输出方案与步骤", "Output the plan and steps first"),
            tr("给出分阶段实施计划", "Provide a phased implementation plan"),
            tr("只分析风险与依赖", "Analyse risks and dependencies only"),
        ],
        ChatMode::Debug => vec![
            tr("定位原因并给出修复", "Locate the cause and provide a fix"),
            tr("直接修复并说明改动", "Fix directly and explain the change"),
            tr("只输出排查步骤", "Output troubleshooting steps only"),
        ],
    };
    options.iter().map(|s| s.to_string()).collect()
}

fn build_requirement_reply(text: &str, permission: PermissionMode, mode: ChatMode) -> AiMessage {
    use crate::i18n::tr;
    use crate::trf;
    let short = short_text(text, 22);
    let question = trf!(
        "需求确认：关于「{short}」，希望怎么推进？",
        "Requirement check: how would you like to proceed with \"{short}\"?",
        short = short
    );
    let mut intro = trf!(
        "我理解的需求是：「{text}」。\n请先确认下面的方向，或选择「其他」输入你的具体要求。",
        "My understanding of the request: \"{text}\".\nPlease confirm the direction below, or pick \"Other\" to type your own requirement.",
        text = text
    );
    let suffix = if matches!(mode, ChatMode::Ask) {
        tr(
            "\n当前为「问答」模式（只读）：我只解释和回答，不会修改文件，也不会执行命令。",
            "\nCurrent mode is \"Ask\" (read only): I only explain and answer, without modifying files or running commands.",
        )
    } else {
        match permission {
            PermissionMode::ReadOnly => tr(
                "\n当前权限为「只读」，我只分析并给出建议，不会修改文件。",
                "\nCurrent permission is \"Read only\": I will only analyse and advise without modifying files.",
            ),
            PermissionMode::Ask => tr(
                "\n当前权限为「每次询问」，任何修改都会先与你确认。",
                "\nCurrent permission is \"Ask every time\": any modification will be confirmed with you first.",
            ),
            PermissionMode::AutoEdit => tr(
                "\n当前权限为「自动编辑」，文件修改会自动应用；命令默认直接执行，只有命中高危黑名单（sudo、rm、dd、chmod 777、curl … | sh、写 /etc 或 ~/.ssh 等）时才先确认。",
                "\nCurrent permission is \"Auto edit\": file edits apply automatically; commands run right away and only ask when they hit the high-risk blacklist (sudo, rm, dd, chmod 777, curl … | sh, writes to /etc or ~/.ssh, ...).",
            ),
            PermissionMode::FullAccess => tr(
                "\n当前权限为「完全访问」，将自动修改文件并执行命令，请确认项目可信。",
                "\nCurrent permission is \"Full access\": files will be modified and commands run automatically; only use on trusted projects.",
            ),
        }
    };
    intro.push_str(suffix);
    AiMessage::ai(intro).with_confirmation(question, confirmation_options(mode))
}

fn build_confirmation_follow_up(
    answer: &str,
    custom: bool,
    permission: PermissionMode,
    mode: ChatMode,
) -> String {
    use crate::i18n::tr;
    use crate::trf;
    let picked = if custom {
        trf!("其他输入：{answer}", "Other input: {answer}", answer = answer)
    } else {
        answer.to_string()
    };
    match (mode, permission.effective(mode)) {
        // 问答 is always read-only, so it wins over whatever preset is stored.
        (ChatMode::Ask, _) => trf!(
            "已确认（{picked}）。\n问答模式只解释与回答，不会自动修改文件；可以继续追问具体实现细节。",
            "Confirmed ({picked}).\nAsk mode only explains and answers without modifying files; feel free to ask for implementation details.",
            picked = picked
        ),
        (_, PermissionMode::ReadOnly) => trf!(
            "已记录你的确认（{picked}）。\n当前权限为「只读」，我不会修改文件；如需实际改动，请把权限切换到「每次询问」或「自动编辑」。",
            "Your confirmation ({picked}) has been recorded.\nCurrent permission is \"Read only\", so I will not modify files; switch permission to \"Ask every time\" or \"Auto edit\" for actual changes.",
            picked = picked
        ),
        (ChatMode::Plan, _) => trf!(
            "已确认（{picked}）。\n将按规划模式推进（权限：{permission}）：先把执行计划列在输入框上方，再按步骤修改代码并更新进度。",
            "Confirmed ({picked}).\nProceeding in Plan mode (permission: {permission}): the plan is listed above the composer first, then the code is changed step by step with progress updates.",
            picked = picked,
            permission = permission.label()
        ),
        (ChatMode::Debug, _) => trf!(
            "已确认（{picked}）。\n将按调试模式推进（权限：{permission}）：先定位相关代码与报错，再给出或实施修复；具体动作遵守当前权限设置。",
            "Confirmed ({picked}).\nProceeding in Debug mode (permission: {permission}): locate the relevant code and errors first, then propose or apply a fix; actions follow the current permission setting.",
            picked = picked,
            permission = permission.label()
        ),
        (ChatMode::Edit, _) => trf!(
            "已确认（{picked}）。\n将按编辑模式推进（权限：{permission}）。当前为本地演示工作区，你可以在代码标签页修改并保存，再到「源代码管理」查看差异与提交。",
            "Confirmed ({picked}).\nProceeding in Edit mode (permission: {permission}). This is a local demo workspace; edit and save in the Code tab, then review diffs and commit under Source Control.",
            picked = picked,
            permission = permission.label()
        ),
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteProjectRef {
    /// Saved host name (unique key into `prefs.hosts`).
    pub host_name: String,
    /// Working directory on the remote host.
    pub dir: String,
}

/// A member of the project's AI team. The team is a configuration the user
/// turns on per project; enabled members are described to the model in the
/// system prompt so it knows which roles to act in.
pub struct TeamMember {
    pub id: &'static str,
    /// (中文, English) labels resolved at render time.
    pub name: (&'static str, &'static str),
    pub role: (&'static str, &'static str),
    pub desc: (&'static str, &'static str),
    pub hue: u32,
}

impl TeamMember {
    pub fn name(&self) -> &'static str {
        crate::i18n::tr(self.name.0, self.name.1)
    }

    pub fn role(&self) -> &'static str {
        crate::i18n::tr(self.role.0, self.role.1)
    }

    pub fn desc(&self) -> &'static str {
        crate::i18n::tr(self.desc.0, self.desc.1)
    }
}

/// The built-in AI team, mirroring the "AI 团队" page of normal mode.
pub const TEAM_MEMBERS: &[TeamMember] = &[
    TeamMember {
        id: "pm",
        name: ("小艾", "Ai"),
        role: ("需求分析", "Requirements"),
        desc: ("把一句话拆成可执行的任务", "Turn a sentence into actionable tasks"),
        hue: crate::theme::BRAND,
    },
    TeamMember {
        id: "ux",
        name: ("小绘", "Hui"),
        role: ("交互设计", "Interaction design"),
        desc: ("梳理页面流程与操作路径", "Map page flows and user paths"),
        hue: crate::theme::VIOLET,
    },
    TeamMember {
        id: "ui",
        name: ("小蓝", "Lan"),
        role: ("界面设计", "UI design"),
        desc: ("生成页面布局与配色", "Generate layout and colors"),
        hue: crate::theme::GREEN,
    },
    TeamMember {
        id: "fe",
        name: ("小码", "Ma"),
        role: ("前端实现", "Frontend"),
        desc: ("编写界面与交互逻辑", "Write UI and interaction logic"),
        hue: crate::theme::AMBER,
    },
    TeamMember {
        id: "data",
        name: ("小析", "Xi"),
        role: ("数据整理", "Data"),
        desc: ("设计数据表与示例数据", "Design data tables and sample data"),
        hue: crate::theme::BRAND,
    },
    TeamMember {
        id: "qa",
        name: ("小检", "Jian"),
        role: ("测试验证", "QA"),
        desc: ("检查页面能否正常使用", "Verify pages work properly"),
        hue: crate::theme::RED,
    },
];

/// Per-project AI team configuration (edited on the project detail page).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectTeam {
    /// Model configuration id used by this project; empty means "follow the
    /// globally active model".
    #[serde(default)]
    pub model_id: String,
    /// Default permission mode for new chats in this project.
    #[serde(default)]
    pub permission: Option<PermissionMode>,
    /// Default chat mode for new chats in this project.
    #[serde(default)]
    pub mode: Option<ChatMode>,
    /// Enabled team member ids; empty means "all members enabled".
    #[serde(default)]
    pub members: Vec<String>,
}

impl ProjectTeam {
    /// Whether a member takes part in this project's team. A new project
    /// starts with no team configured, so the prompt stays small until the
    /// user picks the members they want.
    pub fn member_enabled(&self, id: &str) -> bool {
        self.members.iter().any(|member| member == id)
    }

    /// Team members that take part in this project, in display order.
    pub fn active_members(&self) -> Vec<&'static TeamMember> {
        TEAM_MEMBERS
            .iter()
            .filter(|member| self.member_enabled(member.id))
            .collect()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Project {
    /// Canonical working directory path; unique per project. Remote projects
    /// use the synthetic `ssh://<host_name>/<dir>` key.
    pub path: String,
    pub name: String,
    #[serde(default)]
    pub last_opened_at: u64,
    /// Present when this project lives on a remote host over SSH.
    #[serde(default)]
    pub remote: Option<RemoteProjectRef>,
    #[serde(default)]
    pub conversations: Vec<Conversation>,
    #[serde(default)]
    pub active_conversation: Option<String>,
    /// Project memory: free-form notes the user keeps per project. Injected
    /// into the system prompt so the model remembers conventions.
    #[serde(default)]
    pub memory: String,
    /// AI team configuration for this project.
    #[serde(default)]
    pub team: ProjectTeam,
}

impl Project {
    /// Prompt fragment describing the project's memory and AI team, appended to
    /// the system prompt. Empty when neither is configured.
    pub fn prompt_context(&self) -> String {
        let mut out = String::new();
        let memory = self.memory.trim();
        if !memory.is_empty() {
            out.push_str("\nProject memory (notes the user keeps for this project):\n");
            out.push_str(memory);
            out.push('\n');
        }
        let members = self.team.active_members();
        if !members.is_empty() {
            out.push_str("\nAI team for this project: ");
            let list: Vec<String> = members
                .iter()
                .map(|member| {
                    format!(
                        "{} ({}) - {}",
                        member.name(),
                        member.role(),
                        member.desc()
                    )
                })
                .collect();
            out.push_str(&list.join("; "));
            out.push_str(". Take these roles into account when planning the work.\n");
        }
        out
    }

    pub fn latest_conversation_id(&self) -> Option<String> {
        if let Some(id) = &self.active_conversation {
            if self.conversations.iter().any(|c| &c.id == id) {
                return Some(id.clone());
            }
        }
        self.conversations
            .iter()
            .max_by_key(|c| c.updated_at)
            .map(|c| c.id.clone())
    }

    /// Conversations ordered by most recently updated first.
    pub fn sorted_conversations(&self) -> Vec<&Conversation> {
        let mut list: Vec<&Conversation> = self.conversations.iter().collect();
        list.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        list
    }

    /// Position of a conversation in the sidebar order (most recent first),
    /// i.e. the row index it would occupy when the group is fully expanded.
    pub fn conversation_rank(&self, conversation_id: &str) -> Option<usize> {
        self.sorted_conversations()
            .iter()
            .position(|c| c.id == conversation_id)
    }
}

/// Conversations rendered per project group before the user expands it.
/// Groups with more chats than this get a "更多" row under the list.
pub const CONVERSATION_PREVIEW_LIMIT: usize = 10;

/// How many conversations of a project group to render: at most
/// [`CONVERSATION_PREVIEW_LIMIT`] unless the group is expanded.
pub fn visible_conversation_count(total: usize, expanded: bool) -> usize {
    if expanded {
        total
    } else {
        total.min(CONVERSATION_PREVIEW_LIMIT)
    }
}

/// True when the conversation at `rank` (sidebar order) is hidden by the
/// default preview, so selecting it has to expand its group first.
pub fn rank_is_hidden_by_preview(rank: usize) -> bool {
    rank >= CONVERSATION_PREVIEW_LIMIT
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ChatStore {
    #[serde(default)]
    pub projects: Vec<Project>,
    #[serde(default)]
    pub active_conversation: Option<String>,
}

impl ChatStore {
    /// Projects in sidebar order: the order in which they were first added to
    /// the store. Deliberately *not* sorted by recency, so switching between
    /// projects (e.g. a remote chat and then a local one) never shuffles the
    /// list under the user's cursor.
    pub fn sidebar_projects(&self) -> &[Project] {
        &self.projects
    }

    pub fn project_index(&self, path: &str) -> Option<usize> {
        self.projects.iter().position(|p| p.path == path)
    }

    /// Remove a project and its conversation history. Returns the ids of the
    /// removed conversations so the caller can drop per-conversation caches.
    /// Nothing on disk outside the chat store is touched.
    pub fn remove_project(&mut self, path: &str) -> Vec<String> {
        let Some(index) = self.project_index(path) else {
            return Vec::new();
        };
        let project = self.projects.remove(index);
        let ids: Vec<String> = project.conversations.iter().map(|c| c.id.clone()).collect();
        if let Some(active) = self.active_conversation.clone() {
            if ids.iter().any(|id| *id == active) {
                self.active_conversation = self
                    .projects
                    .iter()
                    .find_map(|p| p.latest_conversation_id());
            }
        }
        ids
    }

    /// Mutable access to the project with the given key.
    pub fn project_mut(&mut self, path: &str) -> Option<&mut Project> {
        self.projects.iter_mut().find(|p| p.path == path)
    }

    /// Open (or create) the project for a normalized working directory.
    pub fn ensure_project(&mut self, path: &str, name: &str, now: u64) -> usize {
        self.ensure_project_inner(path, name, None, now)
    }

    /// Open (or create) a remote project keyed by `ssh://<host_name>/<dir>`.
    pub fn ensure_remote_project(
        &mut self,
        path: &str,
        name: &str,
        remote: RemoteProjectRef,
        now: u64,
    ) -> usize {
        self.ensure_project_inner(path, name, Some(remote), now)
    }

    fn ensure_project_inner(
        &mut self,
        path: &str,
        name: &str,
        remote: Option<RemoteProjectRef>,
        now: u64,
    ) -> usize {
        if let Some(index) = self.project_index(path) {
            let project = &mut self.projects[index];
            if !name.trim().is_empty() {
                project.name = name.trim().to_string();
            }
            if remote.is_some() {
                project.remote = remote;
            }
            project.last_opened_at = now;
            return index;
        }
        let name = if name.trim().is_empty() {
            Path::new(path)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| crate::i18n::tr("项目", "Project").to_string())
        } else {
            name.trim().to_string()
        };
        self.projects.push(Project {
            path: path.to_string(),
            name,
            last_opened_at: now,
            remote,
            conversations: Vec::new(),
            active_conversation: None,
            memory: String::new(),
            team: ProjectTeam::default(),
        });
        self.projects.len() - 1
    }

    pub fn create_conversation(
        &mut self,
        project_index: usize,
        title: &str,
        permission: PermissionMode,
        mode: ChatMode,
        messages: Vec<AiMessage>,
        now: u64,
    ) -> String {
        let id = next_id("conv");
        if let Some(project) = self.projects.get_mut(project_index) {
            project.conversations.push(Conversation::new(
                id.clone(),
                title,
                permission,
                mode,
                messages,
                now,
            ));
            project.active_conversation = Some(id.clone());
        }
        self.active_conversation = Some(id.clone());
        id
    }

    pub fn set_active_conversation(&mut self, conversation_id: &str) -> bool {
        let mut found = false;
        for project in &mut self.projects {
            if project
                .conversations
                .iter()
                .any(|c| c.id == conversation_id)
            {
                project.active_conversation = Some(conversation_id.to_string());
                found = true;
                break;
            }
        }
        if found {
            self.active_conversation = Some(conversation_id.to_string());
        }
        found
    }

    pub fn conversation(&self, id: &str) -> Option<&Conversation> {
        self.projects
            .iter()
            .flat_map(|p| p.conversations.iter())
            .find(|c| c.id == id)
    }

    pub fn conversation_mut(&mut self, id: &str) -> Option<&mut Conversation> {
        self.projects
            .iter_mut()
            .flat_map(|p| p.conversations.iter_mut())
            .find(|c| c.id == id)
    }

    /// Clear the "finished reply" dot of one conversation (it was opened).
    /// Returns true when anything changed, so the caller knows to persist.
    pub fn mark_conversation_read(&mut self, conversation_id: &str) -> bool {
        self.conversation_mut(conversation_id)
            .is_some_and(Conversation::mark_read)
    }

    /// Flag a conversation as having an unseen finished reply (chat list green
    /// dot). Returns true when anything changed.
    pub fn mark_conversation_unread(&mut self, conversation_id: &str) -> bool {
        self.conversation_mut(conversation_id)
            .is_some_and(Conversation::mark_unread)
    }

    pub fn find_conversation_project(&self, conversation_id: &str) -> Option<String> {
        self.projects
            .iter()
            .find(|p| p.conversations.iter().any(|c| c.id == conversation_id))
            .map(|p| p.path.clone())
    }

    /// Delete one conversation. Returns the project key that owned it so the
    /// caller can drop the per-conversation caches. The active conversation
    /// falls back to the newest remaining chat of the same project (and stays
    /// empty when the project has none left); other projects are untouched.
    pub fn remove_conversation(&mut self, conversation_id: &str) -> Option<String> {
        let mut removed_project: Option<String> = None;
        for project in &mut self.projects {
            let Some(index) = project
                .conversations
                .iter()
                .position(|c| c.id == conversation_id)
            else {
                continue;
            };
            project.conversations.remove(index);
            if project.active_conversation.as_deref() == Some(conversation_id) {
                project.active_conversation = None;
                project.active_conversation = project.latest_conversation_id();
            }
            removed_project = Some(project.path.clone());
            break;
        }
        let path = removed_project?;
        if self.active_conversation.as_deref() == Some(conversation_id) {
            self.active_conversation = self
                .projects
                .iter()
                .find(|p| p.path == path)
                .and_then(|p| p.latest_conversation_id());
        }
        Some(path)
    }
}

// -------------------------------------------------------------------------
// Conversation content search
// -------------------------------------------------------------------------

/// Byte ranges of every case-insensitive occurrence of `query` inside `text`,
/// in order and without overlap. Ranges always fall on UTF-8 boundaries, so
/// they can be handed to `SelectableText::highlights`.
pub fn find_match_ranges(text: &str, query: &str) -> Vec<Range<usize>> {
    let needle: Vec<char> = query.trim().chars().flat_map(char::to_lowercase).collect();
    if needle.is_empty() || text.is_empty() {
        return Vec::new();
    }
    // Lowercase the haystack while remembering where each lowered char came
    // from, so a match maps back to the original bytes even when lowercasing
    // changes the character length (e.g. `İ`).
    let mut lowered: Vec<char> = Vec::new();
    let mut origin: Vec<(usize, usize)> = Vec::new();
    for (index, ch) in text.char_indices() {
        for low in ch.to_lowercase() {
            lowered.push(low);
            origin.push((index, ch.len_utf8()));
        }
    }
    let mut ranges = Vec::new();
    let mut i = 0usize;
    while i + needle.len() <= lowered.len() {
        if lowered[i..i + needle.len()] == needle[..] {
            let start = origin[i].0;
            let (last_start, last_len) = origin[i + needle.len() - 1];
            ranges.push(start..last_start + last_len);
            i += needle.len();
        } else {
            i += 1;
        }
    }
    ranges
}

/// Single-line excerpt of `text` around the match `start..end` (byte offsets),
/// padded with `before` / `after` characters and ellipses where it was cut.
/// Also returns the byte range of the match inside that excerpt.
pub fn match_snippet(
    text: &str,
    start: usize,
    end: usize,
    before: usize,
    after: usize,
) -> (String, Range<usize>) {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    if chars.is_empty() {
        return (String::new(), 0..0);
    }
    // Offsets are byte offsets; convert them to char indices once.
    let char_index = |byte: usize| {
        chars
            .iter()
            .position(|(index, _)| *index >= byte)
            .unwrap_or(chars.len())
    };
    let match_start = char_index(start).min(chars.len());
    let match_end = char_index(end).min(chars.len()).max(match_start);
    let from = match_start.saturating_sub(before);
    let to = (match_end + after).min(chars.len());
    // A snippet stays on one line, so whitespace runs become spaces.
    let clean = |ch: char| {
        if ch == '\n' || ch == '\r' || ch == '\t' {
            ' '
        } else {
            ch
        }
    };
    let mut out = String::new();
    if from > 0 {
        out.push('…');
    }
    out.extend(chars[from..match_start].iter().map(|(_, ch)| clean(*ch)));
    let match_from = out.len();
    out.extend(chars[match_start..match_end].iter().map(|(_, ch)| clean(*ch)));
    let match_to = out.len();
    out.extend(chars[match_end..to].iter().map(|(_, ch)| clean(*ch)));
    if to < chars.len() {
        out.push('…');
    }
    (out, match_from..match_to)
}

/// One matching message of the conversation-content search.
#[derive(Clone, Debug)]
pub struct ChatSearchHit {
    pub conversation_id: String,
    pub conversation_title: String,
    pub project_path: String,
    pub project_name: String,
    pub message_index: usize,
    pub role: Role,
    /// Number of matches inside this message.
    pub count: usize,
    /// The matched text inside `snippet`, as a byte range.
    pub snippet: String,
    pub snippet_range: Range<usize>,
}

/// Texts of a message that take part in the content search, in render order.
fn message_search_texts(msg: &AiMessage) -> Vec<&str> {
    let mut texts: Vec<&str> = Vec::new();
    if msg.role == Role::Ai {
        for round in &msg.rounds {
            if !round.content.trim().is_empty() {
                texts.push(round.content.as_str());
            }
        }
    }
    if !msg.text.trim().is_empty() {
        texts.push(msg.text.as_str());
    }
    texts
}

/// Case-insensitive search of message content. One hit per matching message,
/// newest conversations first. `only_project` limits the search to one
/// project key (`None` searches every project) and `limit` caps the hits.
pub fn search_conversations(
    projects: &[Project],
    query: &str,
    only_project: Option<&str>,
    limit: usize,
) -> Vec<ChatSearchHit> {
    let mut hits = Vec::new();
    if query.trim().is_empty() || limit == 0 {
        return hits;
    }
    for project in projects {
        if let Some(key) = only_project {
            if project.path != key {
                continue;
            }
        }
        let mut conversations: Vec<&Conversation> = project.conversations.iter().collect();
        conversations.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        for conv in conversations {
            for (message_index, msg) in conv.messages.iter().enumerate() {
                let mut count = 0usize;
                let mut first: Option<(String, Range<usize>)> = None;
                for text in message_search_texts(msg) {
                    let ranges = find_match_ranges(text, query);
                    if ranges.is_empty() {
                        continue;
                    }
                    count += ranges.len();
                    if first.is_none() {
                        let range = ranges[0].clone();
                        first = Some(match_snippet(text, range.start, range.end, 18, 42));
                    }
                }
                let Some((snippet, snippet_range)) = first else {
                    continue;
                };
                hits.push(ChatSearchHit {
                    conversation_id: conv.id.clone(),
                    conversation_title: conv.title.clone(),
                    project_path: project.path.clone(),
                    project_name: project.name.clone(),
                    message_index,
                    role: msg.role,
                    count,
                    snippet,
                    snippet_range,
                });
                if hits.len() >= limit {
                    return hits;
                }
            }
        }
    }
    hits
}

/// Where a match of the in-chat find bar lives inside a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FindTarget {
    /// The final answer text (`AiMessage::text`).
    Text,
    /// The streamed content of one agent round.
    Round(usize),
}

/// One match of the in-chat find bar, in the order the transcript renders it.
#[derive(Clone, Debug)]
pub struct FindMatch {
    pub message_index: usize,
    pub target: FindTarget,
    pub range: Range<usize>,
}

/// Every match of `query` inside a conversation, ordered like the transcript:
/// per message, the round contents first and the final text last.
pub fn conversation_find_matches(messages: &[AiMessage], query: &str) -> Vec<FindMatch> {
    let mut matches = Vec::new();
    if query.trim().is_empty() {
        return matches;
    }
    for (message_index, msg) in messages.iter().enumerate() {
        if msg.role == Role::Ai {
            for (round_index, round) in msg.rounds.iter().enumerate() {
                for range in find_match_ranges(&round.content, query) {
                    matches.push(FindMatch {
                        message_index,
                        target: FindTarget::Round(round_index),
                        range,
                    });
                }
            }
        }
        for range in find_match_ranges(&msg.text, query) {
            matches.push(FindMatch {
                message_index,
                target: FindTarget::Text,
                range,
            });
        }
    }
    matches
}

/// Resolve a worked directory from user input. The directory must already
/// exist; tilde is expanded and the canonical path is returned.
pub fn normalize_dir(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(crate::i18n::tr(
            "请输入工作目录路径",
            "Please enter a working directory path",
        )
        .to_string());
    }
    let expanded = crate::prefs::expand_tilde(trimmed);
    let meta = fs::metadata(&expanded).map_err(|err| {
        crate::trf!(
            "无法打开工作目录 {trimmed}：{err}",
            "Cannot open working directory {trimmed}: {err}",
            trimmed = trimmed,
            err = err
        )
    })?;
    if !meta.is_dir() {
        return Err(crate::trf!(
            "{trimmed} 不是文件夹",
            "{trimmed} is not a directory",
            trimmed = trimmed
        ));
    }
    fs::canonicalize(&expanded).map_err(|err| {
        crate::trf!(
            "无法解析工作目录 {trimmed}：{err}",
            "Cannot resolve working directory {trimmed}: {err}",
            trimmed = trimmed,
            err = err
        )
    })
}

/// Canonical project key for a workspace root.
pub fn canonical_key(path: &Path) -> String {
    fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .to_string()
}

pub fn store_path() -> PathBuf {
    crate::prefs::config_dir().join("chat_store.json")
}

pub fn load_store_from(path: &Path) -> ChatStore {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<ChatStore>(&text).ok())
        .unwrap_or_default()
}

pub fn load_store() -> ChatStore {
    load_store_from(&store_path())
}

pub fn save_store_to(path: &Path, store: &ChatStore) -> std::io::Result<()> {
    // Streamed straight to the temp file as compact JSON: a conversation store
    // can be >10MB, and building it up as one pretty `String` first allocated
    // a copy of the whole store on the heap every time (and pretty printing
    // made the file ~60% larger). `to_writer` into a buffered file keeps the
    // peak allocation to a small buffer.
    crate::prefs::write_atomic_with(path, |tmp| {
        let file = fs::File::create(tmp)?;
        let mut writer = std::io::BufWriter::new(file);
        serde_json::to_writer(&mut writer, store)
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::Other, err))?;
        std::io::Write::flush(&mut writer)
    })
}

pub fn save_store(store: &ChatStore) -> std::io::Result<()> {
    // Ephemeral runs (the offscreen snapshot harness) must never replace the
    // user's real conversation history.
    if crate::prefs::is_ephemeral() {
        return Ok(());
    }
    save_store_to(&store_path(), store)
}

/// Rough token estimate for mixed CJK / ASCII text. CJK characters are
/// counted as roughly one token each, ASCII runs as one token per 4 chars.
pub fn estimate_tokens(text: &str) -> u64 {
    let mut ascii = 0u64;
    let mut wide = 0u64;
    for ch in text.chars() {
        if ch.is_ascii() {
            ascii += 1;
        } else {
            wide += 1;
        }
    }
    ascii.div_ceil(4) + wide
}

/// Token split of one model request by what the tokens belong to: the system
/// prompt, tool definitions, conversation history, tool results and message
/// framing overhead.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextBreakdown {
    #[serde(default)]
    pub system: u64,
    #[serde(default)]
    pub tools: u64,
    #[serde(default)]
    pub history: u64,
    #[serde(default)]
    pub tool_results: u64,
    #[serde(default)]
    pub other: u64,
}

impl ContextBreakdown {
    pub fn total(&self) -> u64 {
        self.system + self.tools + self.history + self.tool_results + self.other
    }

    pub fn add(&mut self, other: &ContextBreakdown) {
        self.system += other.system;
        self.tools += other.tools;
        self.history += other.history;
        self.tool_results += other.tool_results;
        self.other += other.other;
    }

    pub fn is_zero(&self) -> bool {
        self.total() == 0
    }
}

/// Estimated token usage of the request that would be sent next.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ContextEstimate {
    pub total: u64,
    pub breakdown: ContextBreakdown,
}

/// Cumulative usage and latest context split of one conversation. Persisted
/// with the conversation so the stats panel survives a restart.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationStats {
    /// Model calls made for this conversation (cumulative across confirmation
    /// continuations and retries).
    #[serde(default)]
    pub model_calls: u64,
    #[serde(default)]
    pub prompt_tokens: u64,
    #[serde(default)]
    pub completion_tokens: u64,
    #[serde(default)]
    pub cached_tokens: u64,
    #[serde(default)]
    pub total_tokens: u64,
    /// Prompt tokens of the latest request (the real context occupancy).
    #[serde(default)]
    pub last_prompt_tokens: u64,
    /// Cached tokens of the latest request.
    #[serde(default)]
    pub last_cached_tokens: u64,
    /// Context split of the latest request, when the provider/agent reported it.
    #[serde(default)]
    pub last_breakdown: ContextBreakdown,
    /// Message count when `last_breakdown` / `last_prompt_tokens` were recorded,
    /// so the UI knows whether they still describe the current conversation.
    #[serde(default)]
    pub last_message_count: usize,
    /// Messages of the earlier history that were summarized away for the last
    /// request because the conversation no longer fitted the model window.
    #[serde(default)]
    pub last_summarized: usize,
    /// Messages of the earlier history that were left out of the last request
    /// (the summary call failed, so they were dropped instead).
    #[serde(default)]
    pub last_dropped: usize,
    /// True once at least one provider `usage` object was recorded.
    #[serde(default)]
    pub has_usage: bool,
}

impl ConversationStats {
    /// Add one turn's model calls and cumulative token usage. `usage` is the
    /// sum over every model call of the turn; use [`Self::record_last_request`]
    /// for the occupancy of a single request.
    pub fn record_usage(&mut self, calls: u64, usage: &crate::model_api::Usage) {
        self.model_calls = self.model_calls.saturating_add(calls);
        if usage.is_zero() {
            return;
        }
        self.has_usage = true;
        self.prompt_tokens = self.prompt_tokens.saturating_add(usage.prompt_tokens);
        self.completion_tokens = self.completion_tokens.saturating_add(usage.completion_tokens);
        self.cached_tokens = self.cached_tokens.saturating_add(usage.cached_tokens);
        self.total_tokens = self.total_tokens.saturating_add(usage.total_tokens);
    }

    /// Record the usage of the latest single request. It drives the context
    /// occupancy and the cache hit rate: a turn can make several model calls,
    /// and the sum of their prompt tokens is not the size of one request.
    pub fn record_last_request(&mut self, usage: &crate::model_api::Usage) {
        if usage.prompt_tokens == 0 {
            return;
        }
        self.has_usage = true;
        self.last_prompt_tokens = usage.prompt_tokens;
        self.last_cached_tokens = usage.cached_tokens;
    }

    /// Cache hit rate: prefers the latest request (what the next request will
    /// mostly reuse), falling back to the cumulative ratio.
    pub fn cache_hit_rate(&self) -> Option<f32> {
        let (cached, prompt) = if self.last_prompt_tokens > 0 {
            (self.last_cached_tokens, self.last_prompt_tokens)
        } else {
            (self.cached_tokens, self.prompt_tokens)
        };
        if prompt == 0 {
            None
        } else {
            Some((cached as f32 / prompt as f32).clamp(0.0, 1.0))
        }
    }

    /// True when the stored context split still matches the conversation.
    pub fn breakdown_matches(&self, message_count: usize) -> bool {
        !self.last_breakdown.is_zero() && self.last_message_count == message_count
    }
}

/// Estimate the token split of a prepared request (`messages` + tool
/// definitions). Mirrors the same rough rules as [`estimate_tokens`], but
/// attributes every token to the part of the request it came from.
pub fn estimate_messages_tokens(
    messages: &[serde_json::Value],
    tools: &[serde_json::Value],
) -> ContextBreakdown {
    let mut breakdown = ContextBreakdown::default();
    for tool in tools {
        breakdown.tools += estimate_tokens(&tool.to_string()) + 4;
    }
    for message in messages {
        let role = message
            .get("role")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let content = message
            .get("content")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let content_tokens = estimate_tokens(content) + 4;
        match role {
            "system" => breakdown.system += content_tokens,
            "tool" => breakdown.tool_results += content_tokens,
            "assistant" => {
                breakdown.history += content_tokens;
                if let Some(calls) = message
                    .get("tool_calls")
                    .and_then(serde_json::Value::as_array)
                {
                    for call in calls {
                        breakdown.history += estimate_tokens(&call.to_string());
                    }
                }
            }
            _ => breakdown.history += content_tokens,
        }
    }
    breakdown
}

/// `0.64` → `"64%"`.
pub fn format_percent(fraction: f32) -> String {
    format!("{:.0}%", (fraction.clamp(0.0, 1.0) * 100.0).round())
}

/// Rough token usage of a persisted conversation (message text, thinking,
/// patches and requirement confirmations).
pub fn conversation_tokens(conv: &Conversation) -> u64 {
    let mut total = 0u64;
    for msg in &conv.messages {
        total += 4;
        total += estimate_tokens(&msg.text);
        for round in &msg.rounds {
            total += estimate_tokens(&round.reasoning);
            if let Some(conf) = &round.confirmation {
                total += estimate_tokens(&conf.question);
                for option in &conf.options {
                    total += estimate_tokens(option);
                }
                if let Some(resolved) = &conf.resolved {
                    total += estimate_tokens(resolved);
                }
            }
        }
        for patch in &msg.patches {
            total += estimate_tokens(&patch.rel);
        }
    }
    total
}

/// Compact token count label: `512`, `12.3K`, `128K`, `1M`, `1.2M`.
pub fn format_token_count(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        let value = tokens as f64 / 1_000_000.0;
        if (value - value.round()).abs() < 0.05 {
            format!("{}M", value.round() as u64)
        } else {
            format!("{value:.1}M")
        }
    } else if tokens >= 1_000 {
        let value = tokens as f64 / 1_000.0;
        if (value - value.round()).abs() < 0.05 || value >= 100.0 {
            format!("{}K", value.round() as u64)
        } else {
            format!("{value:.1}K")
        }
    } else {
        tokens.to_string()
    }
}

/// Human friendly relative time for conversation records.
pub fn format_relative(timestamp_ms: u64, now_ms: u64) -> String {
    if timestamp_ms == 0 {
        return String::new();
    }
    let secs = now_ms.saturating_sub(timestamp_ms) / 1000;
    match secs {
        0..=59 => crate::i18n::tr("刚刚", "Just now").to_string(),
        60..=3599 => crate::trf!("{} 分钟前", "{} min ago", secs / 60),
        3600..=86399 => crate::trf!("{} 小时前", "{} h ago", secs / 3600),
        _ => crate::trf!("{} 天前", "{} d ago", secs / 86400),
    }
}

pub fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_permission_is_auto_edit_and_ask_mode_reads_only() {
        assert_eq!(PermissionMode::default(), PermissionMode::AutoEdit);
        assert_eq!(ChatMode::default(), ChatMode::Edit);
        // 只读 is derived from 问答, so it is not offered as a preset.
        assert!(!PermissionMode::ALL.contains(&PermissionMode::ReadOnly));
        assert_eq!(PermissionMode::ALL.len(), 3);
        assert_eq!(
            PermissionMode::FullAccess.effective(ChatMode::Ask),
            PermissionMode::ReadOnly
        );
        assert_eq!(
            PermissionMode::AutoEdit.effective(ChatMode::Edit),
            PermissionMode::AutoEdit
        );
        assert_eq!(
            PermissionMode::AutoEdit.effective(ChatMode::Plan),
            PermissionMode::AutoEdit
        );
    }

    #[test]
    fn conversation_plan_progress_counts_done_steps() {
        let mut conv = Conversation::new(
            "c1",
            "t",
            PermissionMode::default(),
            ChatMode::Plan,
            vec![],
            1,
        );
        assert_eq!(conv.plan_progress(), (0, 0));
        conv.plan = vec![
            PlanStep::new("a", PlanStepStatus::Done),
            PlanStep::new("b", PlanStepStatus::InProgress),
            PlanStep::new("c", PlanStepStatus::Pending),
        ];
        assert_eq!(conv.plan_progress(), (1, 3));
        // Plan steps round-trip through the store format.
        let json = serde_json::to_string(&conv).unwrap();
        let loaded: Conversation = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded.plan, conv.plan);
    }

    #[test]
    #[ignore]
    fn bench_clone_real_store() {
        let path = std::path::PathBuf::from(
            std::env::var("BENCH_STORE").expect("BENCH_STORE env var"),
        );
        let store = load_store_from(&path);
        let json_len = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let convs: usize = store.projects.iter().map(|p| p.conversations.len()).sum();
        let msgs: usize = store
            .projects
            .iter()
            .flat_map(|p| p.conversations.iter())
            .map(|c| c.messages.len())
            .sum();
        let rounds: usize = store
            .projects
            .iter()
            .flat_map(|p| p.conversations.iter())
            .flat_map(|c| c.messages.iter())
            .map(|m| m.rounds.len())
            .sum();
        println!(
            "json={json_len}B projects={} convs={convs} msgs={msgs} rounds={rounds}",
            store.projects.len()
        );
        for i in 0..7 {
            let t = std::time::Instant::now();
            let cloned = store.clone();
            let dt = t.elapsed();
            println!("clone #{i}: {:?}", dt);
            std::hint::black_box(&cloned);
            drop(cloned);
        }
        let t = std::time::Instant::now();
        let dir = temp_dir("bench-save");
        let out = dir.join("chat_store.json");
        save_store_to(&out, &store).unwrap();
        println!("save_store_to (compact): {:?}", t.elapsed());
        let _ = fs::remove_dir_all(dir);
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aiapp-chat-{tag}-{}-{}",
            std::process::id(),
            now_ms()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn projects_are_grouped_by_canonical_working_directory() {
        let a = temp_dir("proj-a");
        let b = temp_dir("proj-b");
        let key_a = canonical_key(&a);
        let key_b = canonical_key(&b);
        assert_ne!(key_a, key_b);

        let mut store = ChatStore::default();
        let idx_a = store.ensure_project(&key_a, "项目 A", 100);
        let idx_b = store.ensure_project(&key_b, "项目 B", 200);
        assert_ne!(idx_a, idx_b);
        assert_eq!(store.ensure_project(&key_a, "项目 A", 300), idx_a);
        assert_eq!(store.projects.len(), 2);

        // `a` and `a/.` resolve to the same canonical key and reuse the project.
        let dotted = format!("{}/.", a.display());
        let same = normalize_dir(&dotted).unwrap();
        assert_eq!(canonical_key(&same), key_a);
        assert_eq!(store.ensure_project(&key_a, "项目 A", 400), idx_a);

        store.create_conversation(idx_a, "A 的对话", PermissionMode::default(), ChatMode::default(), vec![], 500);
        store.create_conversation(idx_b, "B 的对话", PermissionMode::default(), ChatMode::default(), vec![], 600);
        assert_eq!(store.projects[idx_a].conversations.len(), 1);
        assert_eq!(store.projects[idx_b].conversations.len(), 1);
        assert_eq!(store.projects[idx_a].conversations[0].title, "A 的对话");
        assert_eq!(store.projects[idx_b].conversations[0].title, "B 的对话");

        let _ = fs::remove_dir_all(a);
        let _ = fs::remove_dir_all(b);
    }

    #[test]
    fn remote_projects_are_keyed_and_persist_their_remote_ref() {
        let mut store = ChatStore::default();
        let key = "ssh://dev-box/home/dev/app";
        let remote = RemoteProjectRef {
            host_name: "dev-box".to_string(),
            dir: "/home/dev/app".to_string(),
        };
        let idx = store.ensure_remote_project(key, "远程应用", remote.clone(), 100);
        assert_eq!(store.projects[idx].path, key);
        assert_eq!(store.projects[idx].name, "远程应用");
        assert_eq!(store.projects[idx].remote.as_ref(), Some(&remote));

        // Re-opening the same remote key reuses the project and keeps the ref.
        let again = store.ensure_remote_project(
            key,
            "远程应用2",
            RemoteProjectRef {
                host_name: "dev-box".to_string(),
                dir: "/home/dev/app".to_string(),
            },
            200,
        );
        assert_eq!(again, idx);
        assert_eq!(store.projects.len(), 1);
        assert_eq!(store.projects[idx].name, "远程应用2");

        // Survives a JSON round-trip.
        let json = serde_json::to_string(&store).unwrap();
        let loaded: ChatStore = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded.projects[0].path, key);
        assert_eq!(loaded.projects[0].remote.as_ref().unwrap().host_name, "dev-box");

        // Local project keys stay distinct from remote keys.
        let local_idx = store.ensure_project("/tmp/local", "本地", 300);
        assert_ne!(local_idx, idx);
        assert!(store.projects[local_idx].remote.is_none());
    }

    #[test]
    fn normalize_dir_requires_existing_folder() {
        let dir = temp_dir("norm");
        let file = dir.join("a.txt");
        fs::write(&file, "x").unwrap();
        assert!(normalize_dir("").is_err());
        assert!(normalize_dir(&file.display().to_string()).is_err());
        assert!(normalize_dir(&dir.join("missing").display().to_string()).is_err());
        assert!(normalize_dir(&dir.display().to_string()).is_ok());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn store_roundtrip_keeps_permissions_modes_and_confirmations() {
        let dir = temp_dir("store");
        let path = dir.join("chat_store.json");
        let mut store = ChatStore::default();
        let idx = store.ensure_project("/tmp/project", "示例项目", 10);
        let conv_id = store.create_conversation(
            idx,
            "对话一",
            PermissionMode::AutoEdit,
            ChatMode::Plan,
            vec![AiMessage::ai("欢迎")],
            10,
        );
        store.set_active_conversation(&conv_id);
        let conv = store.conversation_mut(&conv_id).unwrap();
        conv.push_user_request("给客户列表加一个搜索框", 20);
        let confirm_index = conv.pending_confirmation_index().unwrap();
        conv.resolve_confirmation(confirm_index, "先输出方案与步骤", false, 30)
            .unwrap();

        save_store_to(&path, &store).unwrap();
        let loaded = load_store_from(&path);
        assert_eq!(loaded.projects.len(), 1);
        let loaded_conv = loaded.conversation(&conv_id).unwrap();
        assert_eq!(loaded_conv.permission, PermissionMode::AutoEdit);
        assert_eq!(loaded_conv.mode, ChatMode::Plan);
        assert_eq!(loaded.active_conversation.as_deref(), Some(conv_id.as_str()));
        let card = loaded_conv.messages[2].latest_confirmation().unwrap();
        assert_eq!(card.resolved.as_deref(), Some("先输出方案与步骤"));
        assert!(!card.resolved_custom);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn requirement_confirmation_offers_options_and_other_input() {
        let mut conv = Conversation::new(
            "c1",
            "新对话",
            PermissionMode::Ask,
            ChatMode::Edit,
            vec![],
            1,
        );
        conv.push_user_request("给客户列表加一个导出按钮", 100);
        assert_eq!(conv.title, "给客户列表加一个导出按钮");
        assert_eq!(conv.messages.len(), 2);
        let reply = &conv.messages[1];
        let card = reply.latest_confirmation().unwrap();
        assert!(card.pending());
        assert!(card.options.len() >= 3);
        assert!(card.options.iter().any(|o| o.contains("直接实现")));

        let index = conv.pending_confirmation_index().unwrap();
        conv.resolve_confirmation(index, "按默认方案直接实现", false, 200)
            .unwrap();
        assert_eq!(conv.messages.len(), 4);
        assert!(conv.messages[index]
            .latest_confirmation()
            .unwrap()
            .resolved
            .is_some());
        assert!(conv.pending_confirmation_index().is_none());
        assert!(conv
            .resolve_confirmation(index, "重复提交", false, 300)
            .is_err());

        // "其他" custom input is stored as a custom answer.
        conv.push_user_request("调整页面配色", 400);
        let index = conv.pending_confirmation_index().unwrap();
        conv.resolve_confirmation(index, "只改顶部导航栏", true, 500)
            .unwrap();
        let card = conv.messages[index].latest_confirmation().unwrap();
        assert_eq!(card.resolved.as_deref(), Some("只改顶部导航栏"));
        assert!(card.resolved_custom);
        assert!(conv
            .messages
            .iter()
            .any(|m| m.role == Role::User && m.text == "其他：只改顶部导航栏"));

        // An unanswered confirmation is skipped when a new request arrives.
        conv.push_user_request("再加一个搜索框", 600);
        conv.push_user_request("顺便支持按名称排序", 700);
        let old = conv
            .messages
            .iter()
            .find(|m| {
                m.latest_confirmation()
                    .is_some_and(|c| c.resolved.as_deref() == Some("已跳过（继续输入新需求）"))
            });
        assert!(old.is_some());
        assert_eq!(conv.pending_confirmation_index(), Some(conv.messages.len() - 1));
    }

    #[test]
    fn read_only_and_mode_change_follow_up_wording() {
        let mut conv = Conversation::new(
            "c2",
            "新对话",
            PermissionMode::ReadOnly,
            ChatMode::Plan,
            vec![],
            1,
        );
        conv.push_user_request("重构首页", 100);
        assert!(conv.messages[1]
            .latest_confirmation()
            .unwrap()
            .options
            .iter()
            .any(|o| o.contains("方案")));
        let index = conv.pending_confirmation_index().unwrap();
        conv.resolve_confirmation(index, "先输出方案与步骤", false, 200)
            .unwrap();
        let follow_up = &conv.messages.last().unwrap().text;
        assert!(follow_up.contains("只读"));
        assert!(conv.messages[index]
            .latest_confirmation()
            .unwrap()
            .pending()
            == false);
    }

    #[test]
    fn empty_custom_answer_is_rejected() {
        let mut conv = Conversation::new(
            "c3",
            "新对话",
            PermissionMode::default(),
            ChatMode::default(),
            vec![],
            1,
        );
        conv.push_user_request("修改样式", 10);
        let index = conv.pending_confirmation_index().unwrap();
        assert!(conv.resolve_confirmation(index, "   ", true, 20).is_err());
        assert!(conv.messages[index]
            .latest_confirmation()
            .unwrap()
            .pending());
    }

    #[test]
    fn estimates_request_context_breakdown_by_role() {
        let messages = vec![
            serde_json::json!({"role": "system", "content": "hello world"}),
            serde_json::json!({"role": "user", "content": "你好"}),
            serde_json::json!({"role": "assistant", "content": "ok", "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "read_file", "arguments": "{}"}}]}),
            serde_json::json!({"role": "tool", "tool_call_id": "c1", "content": "file body"}),
        ];
        let tools = vec![serde_json::json!({"type": "function", "function": {"name": "read_file"}})];
        let breakdown = estimate_messages_tokens(&messages, &tools);
        assert_eq!(breakdown.system, estimate_tokens("hello world") + 4);
        assert_eq!(breakdown.history, estimate_tokens("你好") + 4 + estimate_tokens("ok") + 4 + estimate_tokens(&messages[2]["tool_calls"].to_string()));
        assert_eq!(breakdown.tool_results, estimate_tokens("file body") + 4);
        assert!(breakdown.tools > 0);
        assert_eq!(breakdown.total(), breakdown.system + breakdown.tools + breakdown.history + breakdown.tool_results + breakdown.other);
    }

    #[test]
    fn conversation_stats_record_usage_and_cache_rate() {
        let mut stats = ConversationStats::default();
        assert!(stats.cache_hit_rate().is_none());
        let usage = crate::model_api::Usage {
            prompt_tokens: 1000,
            completion_tokens: 200,
            total_tokens: 1200,
            cached_tokens: 600,
        };
        stats.record_usage(2, &usage);
        stats.record_last_request(&usage);
        assert_eq!(stats.model_calls, 2);
        assert_eq!(stats.prompt_tokens, 1000);
        assert_eq!(stats.total_tokens, 1200);
        assert!(stats.has_usage);
        assert_eq!(stats.last_prompt_tokens, 1000);
        assert!((stats.cache_hit_rate().unwrap() - 0.6).abs() < 0.001);
        // A second turn accumulates and the latest request drives the rate.
        let usage2 = crate::model_api::Usage {
            prompt_tokens: 1500,
            completion_tokens: 100,
            total_tokens: 1600,
            cached_tokens: 1200,
        };
        stats.record_usage(1, &usage2);
        stats.record_last_request(&usage2);
        assert_eq!(stats.model_calls, 3);
        assert_eq!(stats.prompt_tokens, 2500);
        assert_eq!(stats.cached_tokens, 1800);
        assert_eq!(stats.last_prompt_tokens, 1500);
        assert!((stats.cache_hit_rate().unwrap() - 0.8).abs() < 0.001);
        // A turn with several model calls must not add their prompt tokens up
        // into the occupancy: only the last request describes one context.
        let summed = crate::model_api::Usage {
            prompt_tokens: 5000,
            completion_tokens: 300,
            total_tokens: 5300,
            cached_tokens: 1000,
        };
        stats.record_usage(3, &summed);
        stats.record_last_request(&usage2);
        assert_eq!(stats.model_calls, 6);
        assert_eq!(stats.last_prompt_tokens, 1500);
        assert!((stats.cache_hit_rate().unwrap() - 0.8).abs() < 0.001);
        // Zero usage still counts the call but records nothing else.
        let before = stats.clone();
        stats.record_usage(1, &crate::model_api::Usage::default());
        stats.record_last_request(&crate::model_api::Usage::default());
        assert_eq!(stats.model_calls, before.model_calls + 1);
        assert_eq!(stats.total_tokens, before.total_tokens);
        assert_eq!(stats.last_prompt_tokens, before.last_prompt_tokens);
    }

    #[test]
    fn stats_survive_an_old_store_and_keep_compaction_info() {
        // An older chat_store.json has no compaction fields: they must default.
        let old = r#"{"model_calls":4,"prompt_tokens":900,"has_usage":true}"#;
        let mut stats: ConversationStats = serde_json::from_str(old).unwrap();
        assert_eq!(stats.model_calls, 4);
        assert_eq!(stats.last_summarized, 0);
        assert_eq!(stats.last_dropped, 0);
        stats.last_summarized = 3;
        stats.last_dropped = 1;
        let text = serde_json::to_string(&stats).unwrap();
        let back: ConversationStats = serde_json::from_str(&text).unwrap();
        assert_eq!(back.last_summarized, 3);
        assert_eq!(back.last_dropped, 1);
    }

    #[test]
    fn estimates_conversation_tokens_and_formats_counts() {
        assert_eq!(estimate_tokens("hello world"), 3);
        assert_eq!(estimate_tokens("你好世界"), 4);
        assert_eq!(format_token_count(512), "512");
        assert_eq!(format_token_count(12_340), "12.3K");
        assert_eq!(format_token_count(128_000), "128K");
        assert_eq!(format_token_count(512_000), "512K");
        assert_eq!(format_token_count(1_000_000), "1M");
        assert_eq!(format_token_count(1_250_000), "1.2M");

        let mut conv = Conversation::new(
            "c4",
            "统计",
            PermissionMode::default(),
            ChatMode::default(),
            vec![],
            1,
        );
        assert_eq!(conversation_tokens(&conv), 0);
        conv.push_user_request("你好世界", 10);
        let tokens = conversation_tokens(&conv);
        assert!(tokens > 0);
        let after = tokens + 4 + estimate_tokens("测试");
        conv.messages.push(AiMessage::user("测试"));
        assert_eq!(conversation_tokens(&conv), after);
    }

    #[test]
    fn relative_time_and_title_helpers() {
        assert_eq!(format_relative(1000, 1000 + 5_000), "刚刚");
        assert_eq!(format_relative(1000, 1000 + 120_000), "2 分钟前");
        assert_eq!(title_from_text("  给客户列表\n加一个导出按钮"), "给客户列表");
        assert!(title_from_text("第一行\n第二行").chars().count() <= 19);
    }

    #[test]
    fn generated_titles_are_sanitized_and_marked_auto() {
        assert_eq!(
            sanitize_generated_title("「客户导出与排序」"),
            "客户导出与排序"
        );
        assert_eq!(sanitize_generated_title("标题：修复滚动条\n说明"), "修复滚动条");
        assert_eq!(sanitize_generated_title("   \n  "), "");
        assert_eq!(sanitize_generated_title("**客户导出**。"), "客户导出");
        assert!(sanitize_generated_title(&"长".repeat(60)).chars().count() <= 19);

        let mut conv = Conversation::new(
            "c5",
            "新对话",
            PermissionMode::default(),
            ChatMode::default(),
            vec![],
            1,
        );
        assert!(conv.title_is_placeholder());
        let provisional = title_from_text("给客户列表加一个导出按钮");
        assert!(conv.accepts_auto_title(&provisional));
        // The "生成标题中…" placeholder is replaceable as well.
        conv.title = title_pending();
        assert!(conv.title_is_placeholder());
        assert!(conv.accepts_auto_title(&provisional));
        // The provisional first-line title is still replaceable…
        conv.title = provisional.clone();
        assert!(conv.accepts_auto_title(&provisional));
        // …but a generated (or user) title is never overwritten again.
        conv.title = "客户列表导出".to_string();
        conv.title_auto = true;
        assert!(!conv.accepts_auto_title(&provisional));
        assert!(!conv.accepts_auto_title("客户列表导出"));
    }

    #[test]
    fn tool_trace_summaries_are_compact() {
        let read = ToolTrace::new("read_file", "crates/desktop/src/file_tools.rs")
            .with_kind(ToolKind::Read)
            .with_lines(55, 124);
        assert_eq!(read.summary(), "已读取 file_tools.rs L55-124");

        let single = ToolTrace::new("read_file", "src/app.rs")
            .with_kind(ToolKind::Read)
            .with_lines(7, 7);
        assert_eq!(single.summary(), "已读取 app.rs L7");

        let edit = ToolTrace::new("edit_file", "src/agent.rs")
            .with_kind(ToolKind::Edit)
            .with_diff(14, 1);
        assert_eq!(edit.summary(), "编辑 agent.rs +14 −1");

        let write = ToolTrace::new("write_file", "src/new.rs")
            .with_kind(ToolKind::Write)
            .with_diff(78, 0);
        assert_eq!(write.summary(), "写入 new.rs +78 −0");

        let failed = ToolTrace::new("read_file", "missing.rs")
            .with_kind(ToolKind::Read)
            .with_failed(true);
        assert_eq!(failed.summary(), "读取失败 missing.rs");

        let command = ToolTrace::new("run_command", "")
            .with_kind(ToolKind::Command)
            .with_target("cargo test");
        assert_eq!(command.summary(), "运行 cargo test");

        let listed = ToolTrace::new("list_files", "")
            .with_kind(ToolKind::List)
            .with_target("12 个文件");
        assert_eq!(listed.summary(), "已列出 12 个文件");
    }

    #[test]
    fn legacy_flat_message_fields_migrate_into_a_round() {
        let raw = r#"{
            "role": "ai",
            "text": "answer",
            "thinking": "reasoning",
            "tool_trace": [],
            "confirmation": {
                "question": "which one?",
                "options": ["a", "b"]
            }
        }"#;
        let msg: AiMessage = serde_json::from_str(raw).unwrap();
        assert_eq!(msg.rounds.len(), 1);
        assert_eq!(msg.rounds[0].reasoning, "reasoning");
        assert_eq!(msg.latest_confirmation().unwrap().question, "which one?");
        assert!(msg.has_pending_confirmation());
    }

    #[test]
    fn confirmations_stay_in_their_round_and_resolve_clears_pending() {
        let mut msg = AiMessage::ai("done");
        msg.push_round(AgentRound {
            reasoning: "first".into(),
            tools: vec![ToolTrace::new("read_file", "a.rs")],
            ..Default::default()
        });
        msg.push_round(AgentRound {
            reasoning: "second".into(),
            tools: vec![ToolTrace::new("edit_file", "a.rs")],
            ..Default::default()
        });
        msg.set_pending_confirmation(RequirementConfirmation::requirement(
            "apply?",
            vec!["yes".into(), "no".into()],
        ));
        assert_eq!(msg.rounds.len(), 2);
        assert!(msg.rounds[0].confirmation.is_none());
        assert!(msg.rounds[1].confirmation.is_some());
        assert!(msg.has_pending_confirmation());

        let mut conv = Conversation::new(
            "c6",
            "title",
            PermissionMode::default(),
            ChatMode::default(),
            vec![AiMessage::user("hi"), msg],
            1,
        );
        assert_eq!(conv.pending_confirmation_index(), Some(1));
        assert!(conv.resolve_pending_confirmations("完全访问"));
        assert_eq!(conv.pending_confirmation_index(), None);
        assert!(!conv.messages[1].has_pending_confirmation());
        assert_eq!(
            conv.messages[1]
                .latest_confirmation()
                .unwrap()
                .resolved
                .as_deref(),
            Some("完全访问")
        );
    }

    #[test]
    fn confirmation_kind_distinguishes_permission_from_requirement() {
        let requirement = RequirementConfirmation::requirement("要改哪个页面？", vec!["列表页".into()]);
        assert_eq!(requirement.kind, ConfirmationKind::Requirement);
        assert_eq!(requirement.kind.label(), "需求确认");

        let permission = RequirementConfirmation::permission(
            "AI 请求修改以下文件：a.rs。是否允许？",
            vec!["允许修改".into(), "拒绝修改".into()],
        );
        assert_eq!(permission.kind, ConfirmationKind::Permission);
        assert_eq!(permission.kind.label(), "权限确认");

        // Older stores without a `kind` field fall back to a requirement card.
        let legacy: RequirementConfirmation =
            serde_json::from_str(r#"{"question":"q","options":["a","b"]}"#).unwrap();
        assert_eq!(legacy.kind, ConfirmationKind::Requirement);
    }

    #[test]
    fn project_memory_and_team_feed_the_prompt() {
        let mut project = Project {
            path: "/tmp/demo".to_string(),
            name: "demo".to_string(),
            last_opened_at: 0,
            remote: None,
            conversations: Vec::new(),
            active_conversation: None,
            memory: String::new(),
            team: ProjectTeam::default(),
        };
        // Nothing configured: no prompt fragment at all.
        assert!(project.prompt_context().is_empty());

        project.memory = "使用 2 空格缩进；提交信息用中文".to_string();
        let context = project.prompt_context();
        assert!(context.contains("Project memory"));
        assert!(context.contains("2 空格缩进"));

        // A new project has no AI team configured yet.
        assert!(!project.team.member_enabled("pm"));
        assert!(project.team.active_members().is_empty());
        assert!(!context.contains("AI team for this project"));

        // Enabling members puts them into the prompt, in display order.
        project.team.members = vec!["qa".to_string(), "pm".to_string()];
        assert!(project.team.member_enabled("pm"));
        assert!(project.team.member_enabled("qa"));
        assert!(!project.team.member_enabled("ui"));
        let context = project.prompt_context();
        assert!(context.contains("AI team for this project"));
        assert!(context.contains("小艾") || context.contains("Ai"));
        let active = project.team.active_members();
        assert_eq!(active.len(), 2);
        // Display order follows `TEAM_MEMBERS`, not the stored order.
        assert_eq!(active[0].id, "pm");
        assert_eq!(active[1].id, "qa");
    }

    #[test]
    fn removing_a_project_drops_only_its_history() {
        let mut store = ChatStore::default();
        let now = 1_000;
        let first = store.ensure_project("/tmp/one", "one", now);
        let second = store.ensure_project("/tmp/two", "two", now + 1);
        let conv_one = store.create_conversation(
            first,
            "c1",
            PermissionMode::default(),
            ChatMode::default(),
            Vec::new(),
            now,
        );
        let conv_two = store.create_conversation(
            second,
            "c2",
            PermissionMode::default(),
            ChatMode::default(),
            Vec::new(),
            now + 1,
        );
        store.set_active_conversation(&conv_one);

        let removed = store.remove_project("/tmp/one");
        assert_eq!(removed, vec![conv_one.clone()]);
        // The project and its conversations are gone…
        assert!(store.project_index("/tmp/one").is_none());
        assert!(store.conversation(&conv_one).is_none());
        // …while the other project is untouched.
        assert!(store.project_index("/tmp/two").is_some());
        assert!(store.conversation(&conv_two).is_some());
        // The active conversation falls back to what is left.
        assert_eq!(store.active_conversation.as_deref(), Some(conv_two.as_str()));
    }

    #[test]
    fn removing_a_conversation_keeps_the_other_chats() {
        let mut store = ChatStore::default();
        let now = 1_000;
        let index = store.ensure_project("/tmp/one", "one", now);
        let older = store.create_conversation(
            index,
            "older",
            PermissionMode::default(),
            ChatMode::default(),
            Vec::new(),
            now,
        );
        let newer = store.create_conversation(
            index,
            "newer",
            PermissionMode::default(),
            ChatMode::default(),
            Vec::new(),
            now + 5,
        );
        store.set_active_conversation(&newer);

        // Deleting the active chat falls back to the newest one left.
        let path = store.remove_conversation(&newer);
        assert_eq!(path.as_deref(), Some("/tmp/one"));
        assert!(store.conversation(&newer).is_none());
        assert!(store.conversation(&older).is_some());
        assert_eq!(store.active_conversation.as_deref(), Some(older.as_str()));
        assert_eq!(store.projects.len(), 1);

        // Deleting the last chat empties the active slot but keeps the project.
        let path = store.remove_conversation(&older);
        assert_eq!(path.as_deref(), Some("/tmp/one"));
        assert!(store.conversation(&older).is_none());
        assert_eq!(store.active_conversation, None);
        assert!(store.project_index("/tmp/one").is_some());

        // Unknown ids are a no-op.
        assert_eq!(store.remove_conversation("missing"), None);
    }

    #[test]
    fn finished_replies_flag_unread_until_the_conversation_is_opened() {
        let now = 1_000;
        let mut store = ChatStore::default();
        let idx = store.ensure_project("/tmp/unread", "unread", now);
        let id = store.create_conversation(
            idx,
            "新对话",
            PermissionMode::default(),
            ChatMode::default(),
            vec![],
            now,
        );
        assert!(!store.conversation(&id).unwrap().unread);
        // A finished reply flags the dot once.
        assert!(store.mark_conversation_unread(&id));
        assert!(store.conversation(&id).unwrap().unread);
        assert!(!store.mark_conversation_unread(&id));
        // Opening the conversation clears it once.
        assert!(store.mark_conversation_read(&id));
        assert!(!store.conversation(&id).unwrap().unread);
        assert!(!store.mark_conversation_read(&id));
        // Unknown ids are ignored.
        assert!(!store.mark_conversation_read("missing"));
        assert!(!store.mark_conversation_unread("missing"));
    }

    #[test]
    fn unread_flag_survives_a_round_trip_and_defaults_off() {
        // Stores written before the flag existed load as read.
        let legacy = r#"{"id":"c1","title":"旧对话","messages":[]}"#;
        let mut conv: Conversation = serde_json::from_str(legacy).unwrap();
        assert!(!conv.unread);
        conv.mark_unread();
        let json = serde_json::to_string(&conv).unwrap();
        let restored: Conversation = serde_json::from_str(&json).unwrap();
        assert!(restored.unread);
    }

    #[test]
    fn find_match_ranges_is_case_insensitive_and_boundary_safe() {
        assert_eq!(find_match_ranges("Hello world hello", "HELLO"), vec![0..5, 12..17]);
        // Overlapping candidates do not produce overlapping ranges.
        assert_eq!(find_match_ranges("aaaa", "aa"), vec![0..2, 2..4]);
        // CJK text keeps UTF-8 boundaries.
        let ranges = find_match_ranges("把客户列表加一个导出按钮", "导出");
        assert_eq!(ranges.len(), 1);
        assert_eq!(&"把客户列表加一个导出按钮"[ranges[0].clone()], "导出");
        // An empty query matches nothing.
        assert!(find_match_ranges("anything", "   ").is_empty());
    }

    #[test]
    fn conversation_find_matches_follows_the_transcript_order() {
        let mut reply = AiMessage::ai("最终回答：导出 CSV");
        reply.push_round(AgentRound {
            content: "先做导出按钮".into(),
            ..Default::default()
        });
        let messages = vec![
            AiMessage::user("帮我加一个导出按钮"),
            reply,
            AiMessage::user("导出时倒序"),
        ];
        let matches = conversation_find_matches(&messages, "导出");
        assert_eq!(matches.len(), 4);
        // Round content of the AI message renders before its final text.
        assert_eq!(matches[0].message_index, 0);
        assert_eq!(matches[1].message_index, 1);
        assert_eq!(matches[1].target, FindTarget::Round(0));
        assert_eq!(matches[2].message_index, 1);
        assert_eq!(matches[2].target, FindTarget::Text);
        assert_eq!(matches[3].message_index, 2);
        assert!(conversation_find_matches(&messages, "").is_empty());
    }

    #[test]
    fn search_conversations_scopes_by_project_and_builds_snippets() {
        let now = 1_000;
        let mut store = ChatStore::default();
        let one = store.ensure_project("/tmp/one", "one", now);
        let two = store.ensure_project("/tmp/two", "two", now + 1);
        store.create_conversation(
            one,
            "导出按钮",
            PermissionMode::default(),
            ChatMode::default(),
            vec![
                AiMessage::user("给客户列表加一个导出按钮"),
                AiMessage::ai("已添加导出按钮，并按成交金额排序"),
            ],
            now,
        );
        store.create_conversation(
            two,
            "其他项目",
            PermissionMode::default(),
            ChatMode::default(),
            vec![AiMessage::user("导出 Excel")],
            now + 2,
        );

        // Whole store: both projects, one hit per matching message.
        let hits = search_conversations(&store.projects, "导出", None, 50);
        assert_eq!(hits.len(), 3);
        assert_eq!(hits.iter().filter(|h| h.project_path == "/tmp/one").count(), 2);
        assert_eq!(hits.iter().filter(|h| h.project_path == "/tmp/two").count(), 1);

        // Scoped to one project only.
        let hits = search_conversations(&store.projects, "导出", Some("/tmp/two"), 50);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].project_name, "two");
        assert_eq!(hits[0].conversation_title, "其他项目");
        assert_eq!(hits[0].snippet, "导出 Excel");
        assert_eq!(&hits[0].snippet[hits[0].snippet_range.clone()], "导出");

        // The snippet keeps the match and points at it.
        let hits = search_conversations(&store.projects, "成交金额", Some("/tmp/one"), 50);
        assert_eq!(hits.len(), 1);
        let hit = &hits[0];
        assert_eq!(&hit.snippet[hit.snippet_range.clone()], "成交金额");
        assert_eq!(hit.message_index, 1);
        assert_eq!(hit.role, Role::Ai);

        // The limit caps the hit count and a blank query finds nothing.
        assert_eq!(search_conversations(&store.projects, "导出", None, 1).len(), 1);
        assert!(search_conversations(&store.projects, "  ", None, 50).is_empty());
    }

    #[test]
    fn editing_a_sent_user_message_counts_attempts_and_drops_stale_replies() {
        let mut conv = Conversation::new(
            "c1",
            "标题",
            PermissionMode::default(),
            ChatMode::default(),
            vec![
                AiMessage::user_request("第一条需求"),
                AiMessage::ai("第一条回复"),
                AiMessage::user_request("第二条需求"),
                AiMessage::ai("已停止生成。"),
            ],
            1,
        );
        assert_eq!(conv.messages[0].attempts, 1);
        assert_eq!(conv.messages[2].attempts, 1);

        // An earlier request cannot be edited at all, so nothing is dropped.
        assert!(!conv.edit_user_message(0, "第一条需求（改）", 4));
        assert_eq!(conv.messages.len(), 4);
        assert_eq!(conv.messages[0].text, "第一条需求");
        assert_eq!(conv.messages[0].attempts, 1);

        // Editing the latest request rewrites it, counts the resend and drops
        // the stale reply that followed it.
        assert!(conv.edit_user_message(2, "  第二条需求（改）  ", 5));
        assert_eq!(conv.messages.len(), 3);
        assert_eq!(conv.messages[0].text, "第一条需求");
        assert_eq!(conv.messages[2].text, "第二条需求（改）");
        assert_eq!(conv.messages[2].attempts, 2);
        assert_eq!(conv.updated_at, 5);

        // A blank edit or a non-user index is rejected without changes.
        assert!(!conv.edit_user_message(2, "   ", 6));
        assert_eq!(conv.messages[2].text, "第二条需求（改）");
        assert!(!conv.edit_user_message(1, "x", 7));
        assert!(!conv.edit_user_message(9, "x", 7));
        assert_eq!(conv.messages[2].attempts, 2);
    }

    #[test]
    fn attempts_survive_a_store_round_trip() {
        let mut conv = Conversation::new(
            "c1",
            "标题",
            PermissionMode::default(),
            ChatMode::default(),
            vec![AiMessage::user_request("需求"), AiMessage::ai("回复")],
            1,
        );
        assert!(conv.edit_user_message(0, "需求 v2", 2));
        let json = serde_json::to_string(&conv).unwrap();
        let back: Conversation = serde_json::from_str(&json).unwrap();
        assert_eq!(back.messages.len(), 1);
        assert_eq!(back.messages[0].text, "需求 v2");
        assert_eq!(back.messages[0].attempts, 2);
        // Older stores without the field read back as 0 (never dispatched).
        let legacy: AiMessage =
            serde_json::from_str(r#"{"role":"user","text":"旧消息"}"#).unwrap();
        assert_eq!(legacy.attempts, 0);
    }

    #[test]
    fn interrupted_replies_leave_their_request_pending() {
        let mut conv = Conversation::new(
            "c1",
            "标题",
            PermissionMode::default(),
            ChatMode::default(),
            vec![
                AiMessage::user_request("第一条需求"),
                AiMessage::ai("第一条回复"),
                AiMessage::user_request("第二条需求"),
                AiMessage::ai_interrupted("已停止生成。"),
                AiMessage::user_request("第三条需求"),
                AiMessage::ai_interrupted("只写了一半"),
            ],
            1,
        );
        // The completed reply closes the first request; the two stopped ones
        // stay pending, oldest first.
        assert_eq!(conv.pending_user_requests(), vec![2, 4]);

        // Once a real reply lands, nothing is pending any more.
        conv.messages.push(AiMessage::ai("第三条和第二条的回复"));
        assert!(conv.pending_user_requests().is_empty());

        // The flag survives the store round trip so a restart keeps the
        // request pending, and older stores read back as a real reply.
        let json = serde_json::to_string(&conv).unwrap();
        let back: Conversation = serde_json::from_str(&json).unwrap();
        assert!(back.messages[3].interrupted);
        assert!(!back.messages[1].interrupted);
        assert!(back.messages[5].interrupted);
        assert!(!back.messages[6].interrupted);
        let legacy: AiMessage =
            serde_json::from_str(r#"{"role":"ai","text":"旧回复"}"#).unwrap();
        assert!(!legacy.interrupted);
        assert!(AiMessage::ai_interrupted("停止").interrupted);
    }

    #[test]
    fn preview_limit_truncates_a_group_until_it_is_expanded() {
        let mut store = ChatStore::default();
        let idx = store.ensure_project("proj", "项目", 1);
        for i in 0..12u64 {
            store.create_conversation(
                idx,
                &format!("对话 {i}"),
                PermissionMode::default(),
                ChatMode::default(),
                vec![],
                100 + i,
            );
        }
        let project = &store.projects[idx];
        let sorted = project.sorted_conversations();
        assert_eq!(sorted.len(), 12);

        // Collapsed groups stop at the preview limit, expanded ones show all.
        assert_eq!(
            visible_conversation_count(12, false),
            CONVERSATION_PREVIEW_LIMIT
        );
        assert_eq!(visible_conversation_count(12, true), 12);
        // Groups that fit inside the limit are never truncated.
        assert_eq!(visible_conversation_count(3, false), 3);
        assert_eq!(
            visible_conversation_count(CONVERSATION_PREVIEW_LIMIT, false),
            CONVERSATION_PREVIEW_LIMIT
        );

        // Rank follows the sidebar order: newest first, oldest last.
        let newest = sorted[0].id.clone();
        let oldest = sorted[11].id.clone();
        assert_eq!(project.conversation_rank(&newest), Some(0));
        assert_eq!(project.conversation_rank(&oldest), Some(11));
        assert_eq!(project.conversation_rank("missing"), None);

        // Only chats past the limit are hidden by the preview.
        assert!(!rank_is_hidden_by_preview(0));
        assert!(!rank_is_hidden_by_preview(CONVERSATION_PREVIEW_LIMIT - 1));
        assert!(rank_is_hidden_by_preview(CONVERSATION_PREVIEW_LIMIT));
        assert!(rank_is_hidden_by_preview(11));
    }

    #[test]
    fn sidebar_project_order_is_stable_when_projects_are_reopened() {
        let mut store = ChatStore::default();
        store.ensure_project("/local/a", "a", 10);
        store.ensure_remote_project(
            "ssh://box/work",
            "work",
            RemoteProjectRef {
                host_name: "box".to_string(),
                dir: "/work".to_string(),
            },
            20,
        );
        store.ensure_project("/local/b", "b", 30);

        let order = |store: &ChatStore| -> Vec<String> {
            store
                .sidebar_projects()
                .iter()
                .map(|p| p.path.clone())
                .collect()
        };
        let original = order(&store);
        assert_eq!(original, vec!["/local/a", "ssh://box/work", "/local/b"]);

        // Re-opening a project refreshes `last_opened_at` but must not move it.
        store.ensure_project("/local/a", "a", 100);
        store.ensure_remote_project(
            "ssh://box/work",
            "work",
            RemoteProjectRef {
                host_name: "box".to_string(),
                dir: "/work".to_string(),
            },
            200,
        );
        assert_eq!(order(&store), original);

        // A brand-new project lands at the end, leaving the rest untouched.
        store.ensure_project("/local/c", "c", 300);
        assert_eq!(
            order(&store),
            vec!["/local/a", "ssh://box/work", "/local/b", "/local/c"]
        );

        // Order survives a save/load round trip.
        let json = serde_json::to_string(&store).unwrap();
        let loaded: ChatStore = serde_json::from_str(&json).unwrap();
        assert_eq!(order(&loaded), order(&store));
    }
}
