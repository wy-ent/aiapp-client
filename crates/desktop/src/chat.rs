//! Project-grouped developer conversations.
//!
//! Every opened working directory becomes a project keyed by its canonical
//! path; different directories are different projects. Conversations, their
//! messages, permission preset, chat mode and requirement confirmations are
//! persisted in `~/.config/aiapp/chat_store.json`.

use std::fs;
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
    /// Apply file edits automatically; run project-scoped, low-risk commands
    /// without asking and confirm only high-risk ones.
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
                "自动应用文件修改并执行项目内常规命令，高危命令才确认",
                "Apply edits and run routine project commands automatically; confirm risky ones",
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
                "按需求修改代码并给出变更摘要",
                "Modify code as requested and summarise the changes",
            ),
            ChatMode::Plan => tr(
                "先拆解方案与步骤，不直接修改",
                "Break down the plan and steps first; no direct edits",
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
        }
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
            ToolKind::List | ToolKind::Confirm | ToolKind::Other => short_text(raw, 32),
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
}

/// Wire format for reading chat stores written before per-round timelines
/// existed (flat `thinking` / `tool_trace` / `confirmation` fields).
#[derive(Deserialize)]
struct AiMessageWire {
    role: Role,
    text: String,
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
            rounds,
            patches: wire.patches,
            commit_prompt: wire.commit_prompt,
            applied: wire.applied,
        })
    }
}

impl AiMessage {
    pub fn user(text: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            text: text.into(),
            rounds: Vec::new(),
            patches: Vec::new(),
            commit_prompt: false,
            applied: false,
        }
    }

    pub fn ai(text: impl Into<String>) -> Self {
        Self {
            role: Role::Ai,
            text: text.into(),
            rounds: Vec::new(),
            patches: Vec::new(),
            commit_prompt: false,
            applied: false,
        }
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
        }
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
                "\n当前权限为「自动编辑」，文件修改会自动应用，项目内的常规命令（cd、cat、构建测试等）会直接执行，高危命令仍会确认。",
                "\nCurrent permission is \"Auto edit\": file edits apply automatically and routine project commands (cd, cat, builds and tests) run right away; risky commands still ask first.",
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
            "已确认（{picked}）。\n规划模式不会直接改代码，建议步骤：\n1. 查看项目结构与相关文件\n2. 按确认方向拆分改动点与风险\n3. 经你确认后切到「编辑」模式实现",
            "Confirmed ({picked}).\nPlan mode does not edit code directly. Suggested steps:\n1. Inspect the project structure and relevant files\n2. Break down change points and risks per the confirmed direction\n3. Switch to \"Edit\" mode to implement after you confirm",
            picked = picked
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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Project {
    /// Canonical working directory path; unique per project.
    pub path: String,
    pub name: String,
    #[serde(default)]
    pub last_opened_at: u64,
    #[serde(default)]
    pub conversations: Vec<Conversation>,
    #[serde(default)]
    pub active_conversation: Option<String>,
}

impl Project {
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
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ChatStore {
    #[serde(default)]
    pub projects: Vec<Project>,
    #[serde(default)]
    pub active_conversation: Option<String>,
}

impl ChatStore {
    pub fn project_index(&self, path: &str) -> Option<usize> {
        self.projects.iter().position(|p| p.path == path)
    }

    /// Open (or create) the project for a normalized working directory.
    pub fn ensure_project(&mut self, path: &str, name: &str, now: u64) -> usize {
        if let Some(index) = self.project_index(path) {
            let project = &mut self.projects[index];
            if !name.trim().is_empty() {
                project.name = name.trim().to_string();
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
            conversations: Vec::new(),
            active_conversation: None,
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

    pub fn find_conversation_project(&self, conversation_id: &str) -> Option<String> {
        self.projects
            .iter()
            .find(|p| p.conversations.iter().any(|c| c.id == conversation_id))
            .map(|p| p.path.clone())
    }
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
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(store)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::Other, err))?;
    fs::write(path, text)
}

pub fn save_store(store: &ChatStore) -> std::io::Result<()> {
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
}
