//! Minimal coding agent loop on top of the configured OpenAI-compatible chat
//! API. The model can list files, read files and (when allowed by permission
//! mode / chat mode) rewrite workspace files through tool calls.
//!
//! Model replies are streamed: visible text and reasoning fragments are pushed
//! to the UI through [`Progress`] so the chat can render them while the turn is
//! still running.
//!
//! 目录结构：
//! * 本文件：对话循环（模型请求 → 工具调用 → 结果回填）
//! * [`file_tools`]：`list_files` / `read_file` / `edit_file` / `write_file`
//! * [`command_tools`]：`run_command`（工作区根目录执行 shell，带权限门控）
//! * [`capture`]：`remember_project_capability`（项目能力沉淀的校验与落盘）
//! * [`items`]：`project_items`（AI 把一条需求 / 待办记进项目）

pub mod capture;
pub mod cli;
pub mod items;
pub mod command_tools;
pub mod file_tools;
pub mod team;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{json, Value};

use crate::chat::{ChatMode, LivePermission, PermissionMode};
use crate::core::prefs::ModelConfig;
use crate::model::api::{self, StreamDelta, ToolCall};
use crate::workspace::target::WorkspaceTarget;

pub use self::file_tools::can_write;

const MAX_UNKNOWN_TOOL_CALLS: usize = 4;
const MAX_PREVIEW_LINES: usize = 6;
const MAX_PREVIEW_CHARS: usize = 320;
/// How much of a `run_command` command text the status line and the live tool
/// card carry (`正在执行 run_command：…`).
const MAX_COMMAND_DETAIL_CHARS: usize = 120;

/// Progress events emitted by the agent loop so the UI can show what the
/// assistant is currently doing instead of a generic "thinking" placeholder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Progress {
    /// 这一轮准备发请求：第 `round` 轮，用的模型是 `model`（这次请求实际发出去
    /// 的模型名，状态行据此显示「正在调用模型（第 18 轮 · deepseek-chat）…」，
    /// 用户一眼看得出当前是哪个模型在答）。模型名未知时为空串。
    CallingModel { round: usize, model: String },
    /// Streamed fragment of the visible assistant answer.
    ContentDelta { text: String },
    /// Streamed fragment of the model's thinking / reasoning.
    ReasoningDelta { text: String },
    RunningTool {
        name: String,
        detail: String,
        /// 这条命令的分类（写死在 [`command_tools::verification_category`]）：
        /// `run_command` 跑的是编译 / 测试 / 类型检查 / lint 时是 `Some("编译验证")`，
        /// 状态行据此显示「正在执行-编译验证：cargo build --offline…」而不是
        /// 「正在执行 run_command：整条流水线…」。其他工具是 `None`。
        category: Option<String>,
    },
    /// Streamed chunk of a running command's output, so the chat can show the
    /// output while the command is still executing.
    ToolOutput { text: String },
    /// Liveness tick of a running command (`run_command`): how long it has been
    /// running and how long since it printed anything, so the status line can
    /// show a silent command is still alive instead of looking frozen.
    /// `waiting` means the command is not running at all: it is waiting for
    /// another conversation to release the build lock.
    ToolHeartbeat {
        elapsed_secs: u64,
        silent_secs: u64,
        waiting: bool,
    },
    /// A tool call finished; the trace carries the structured metadata used by
    /// the compact summary line (`已读取 file.rs L55-124`).
    ToolDone { trace: crate::chat::ToolTrace },
    /// 当前这一轮是谁在说话：`name` 是「姓名 · 角色」，`id` 是员工 id（状态行
    /// 的头像据此换成这位员工）。`detail` 是这一步在做什么，为空表示「正在思考」。
    ///
    /// 声明之后就一直是这位员工在说，直到下一条 `Speaking` 换人：群聊里成员依次
    /// 发言后组长落地执行前会再声明一次自己，于是「正在调用模型（第 N 轮）…」这类
    /// 状态行也带着发言人的名字。只更新状态行，不往时间线里插卡片。
    Speaking {
        id: String,
        name: String,
        detail: String,
    },
    /// The model published or updated the execution plan (plan mode).
    PlanUpdated { steps: Vec<crate::chat::PlanStep> },
    /// The client switched the conversation mode mid-turn (e.g. the model
    /// published a plan in edit mode, so the turn continues in plan mode).
    ModeChanged { mode: ChatMode },
    /// One model call finished: token usage reported by the provider (zero
    /// when it sent none). `calls` is how many requests the usage covers (1
    /// for one request; a 团队协作 member reports its whole loop at once).
    /// `round` is 1-based for a request of the main loop; 0 marks auxiliary
    /// calls (the compaction summary call, a member's own loop) whose prompt
    /// tokens are not the size of this conversation's context.
    ModelUsage {
        round: usize,
        usage: api::Usage,
        calls: u64,
    },
    /// 外部 CLI 报回来的一轮用量（codex `exec --json` 的 `turn.completed`）：
    /// `total` 是这一轮的累计值（进累计统计），`last` 是摊到「一次请求」上的用量
    /// （描述这条消息占了多少上下文 / 缓存命中率），`calls` 是这一轮的模型调用
    /// 次数。CLI 只报累计值，所以 `last` 由 `agent::cli` 按次数摊出来。
    CliUsage {
        total: api::Usage,
        last: api::Usage,
        calls: u64,
    },
    /// Estimated token split of the request about to be sent (system prompt,
    /// tool definitions, history, tool results and framing overhead).
    ///
    /// `full_total` / `full_breakdown` describe the complete request it was
    /// cut down from — every message plus this turn's tool results, before
    /// compaction and pruning: what the conversation really occupies.
    ContextEstimate {
        total: u64,
        breakdown: crate::chat::ContextBreakdown,
        full_total: u64,
        full_breakdown: crate::chat::ContextBreakdown,
    },
    /// Earlier history was compacted to fit the model window: `summarized`
    /// messages were replaced by a model summary, `dropped` were dropped
    /// without a summary (the summary call failed). `removed_tokens` is the
    /// estimated size of what the request no longer carries.
    ContextCompacted {
        summarized: usize,
        dropped: usize,
        removed_tokens: u64,
    },
    /// 这一轮在项目产物目录写出了新的（或更新过）HTML 预览页。立刻报给 UI，
    /// 让设计稿在模型下一轮弹出确认弹窗之前就已经打开给用户看。
    DraftPublished { name: String },
}

/// Build a compact preview snippet for a tool result (at most
/// `MAX_PREVIEW_LINES` lines / `MAX_PREVIEW_CHARS` chars).
pub(crate) fn make_preview(text: &str) -> String {
    let mut out = String::new();
    let mut chars = 0usize;
    for (index, line) in text.lines().enumerate() {
        if index >= MAX_PREVIEW_LINES {
            out.push_str("\n…");
            return out;
        }
        if index > 0 {
            out.push('\n');
        }
        for ch in line.chars() {
            if chars >= MAX_PREVIEW_CHARS {
                out.push('…');
                return out;
            }
            out.push(ch);
            chars += 1;
        }
    }
    if out.trim().is_empty() {
        crate::ui::i18n::tr("（空）", "(empty)").to_string()
    } else {
        out
    }
}

pub type ProgressSink = dyn Fn(Progress) + Send + Sync;

fn is_cancelled(cancel: &AtomicBool) -> bool {
    cancel.load(Ordering::Relaxed)
}

fn cancelled_err() -> String {
    api::REQUEST_CANCELLED.to_string()
}

/// Normalize arguments for duplicate-call detection (ignore whitespace/key
/// ordering differences where possible).
fn normalized_arguments(arguments: &str) -> String {
    match serde_json::from_str::<Value>(arguments) {
        Ok(value) => value.to_string(),
        Err(_) => arguments.trim().to_string(),
    }
}

fn tool_signature(calls: &[ToolCall]) -> String {
    calls
        .iter()
        .map(|call| {
            format!(
                "{}:{}",
                call.name,
                normalized_arguments(&call.arguments)
            )
        })
        .collect::<Vec<_>>()
        .join("|")
}

/// `run_command` 的原始命令文本（其他工具返回 `None`）。
fn command_text(call: &ToolCall) -> Option<String> {
    if call.name != "run_command" {
        return None;
    }
    serde_json::from_str::<Value>(&call.arguments)
        .ok()?
        .get("command")
        .and_then(Value::as_str)
        .map(str::to_string)
}

fn tool_detail(call: &ToolCall) -> String {
    let parsed = serde_json::from_str::<Value>(&call.arguments).ok();
    if let Some(path) = parsed
        .as_ref()
        .and_then(|value| value.get("path"))
        .and_then(Value::as_str)
    {
        return path.to_string();
    }
    // `run_command` has no `path`: show the command itself, so the status line
    // and the live tool card say what is actually running instead of a bare
    // tool name (`正在执行 run_command：cargo build --offline…`).
    if call.name == "run_command" {
        if let Some(command) = command_text(call) {
            // 验证命令（编译 / 测试 / 类型检查 / lint）：只留真正做验证的那一段
            // （`cargo build --offline`）。`cd … && sleep 90 && cargo build … |
            // grep …` 整条流水线贴到状态行上既长又看不出这是在编译，状态行会另外
            // 带上分类「编译验证」。
            if let Some(label) = command_tools::verification_label(&command) {
                return label;
            }
            return short_command(&command, MAX_COMMAND_DETAIL_CHARS);
        }
    }
    String::new()
}

/// 状态行上的分类标签：只有验证命令（编译 / 测试 / 类型检查 / lint）才有。
fn tool_category(call: &ToolCall) -> Option<String> {
    let command = command_text(call)?;
    command_tools::verification_label(&command)?;
    Some(command_tools::verification_category())
}

/// Map a live command event onto the progress event the UI understands.
fn command_event_progress(event: command_tools::CommandEvent) -> Progress {
    match event {
        command_tools::CommandEvent::Output(text) => Progress::ToolOutput { text },
        command_tools::CommandEvent::Heartbeat {
            elapsed_secs,
            silent_secs,
            waiting,
        } => Progress::ToolHeartbeat {
            elapsed_secs,
            silent_secs,
            waiting,
        },
    }
}

/// One-line, length-bounded rendering of a shell command for the status line
/// and the live tool card: whitespace runs (newlines included) collapse to a
/// single space and anything past `max_chars` is dropped. No ellipsis is
/// appended — the status line (`正在执行 run_command：…`) and the card header
/// add their own.
fn short_command(command: &str, max_chars: usize) -> String {
    let collapsed = command.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max_chars {
        collapsed
    } else {
        collapsed.chars().take(max_chars).collect()
    }
}

fn summarize_calls(calls: &[ToolCall]) -> String {
    let parts: Vec<String> = calls
        .iter()
        .map(|call| {
            let detail = tool_detail(call);
            if detail.is_empty() {
                call.name.clone()
            } else {
                format!("{}：{detail}", call.name)
            }
        })
        .collect();
    if parts.is_empty() {
        crate::ui::i18n::tr("未知工具", "unknown tool").to_string()
    } else {
        parts.join("、")
    }
}

/// State captured when a write needs the user's confirmation (Ask mode).
#[derive(Clone, Debug)]
pub struct PendingWrite {
    pub calls: Vec<ToolCall>,
    /// Conversation messages up to the assistant tool-call message, including
    /// tool results already produced for read-only calls.
    pub messages: Vec<Value>,
    /// Model calls made so far for this request (kept across the continuation
    /// so the round counter does not reset after a confirmation).
    pub model_calls: u64,
    /// Token usage accumulated so far for this request.
    pub usage: api::Usage,
}

/// A requirement confirmation requested by the model itself through the
/// `request_confirmation` tool. The turn pauses until the user answers.
#[derive(Clone, Debug)]
pub struct PendingQuestion {
    pub call: ToolCall,
    pub question: String,
    pub options: Vec<String>,
    /// Conversation messages up to the assistant tool-call message.
    pub messages: Vec<Value>,
    /// Model calls made so far for this request.
    pub model_calls: u64,
    /// Token usage accumulated so far for this request.
    pub usage: api::Usage,
}

pub struct AgentResult {
    pub text: String,
    /// Thinking / reasoning text produced during this turn (may be empty).
    pub reasoning: String,
    /// Messages state (used only for pending write / question continuation).
    pub messages: Vec<Value>,
    pub pending_write: Option<PendingWrite>,
    /// Requirement confirmation requested by the model (optional).
    pub pending_question: Option<PendingQuestion>,
    pub wrote_files: bool,
    /// Model calls made for this request so far (cumulative across
    /// confirmation continuations).
    pub model_calls: u64,
    /// Token usage of this request so far.
    pub usage: api::Usage,
    /// 这条回复是哪位 AI 员工说的（员工 id）。单聊 / 群聊才有；普通对话为 `None`。
    pub speaker: Option<String>,
    /// 群聊里其他成员在本轮的发言（按发言顺序）：调用方在落这条回复之前先把它们
    /// 依次写进对话记录，群聊才真的能看到每个人说了什么。
    pub group_messages: Vec<team::GroupMessage>,
    /// 本轮沉淀下来的项目能力（技能 / 规则 / 记忆）与提示条，最多
    /// [`crate::chat::MAX_CAPTURE_NOTICES`] 条：调用方把它们挂到这条回复上，并把
    /// `AutoApplied` 的规则 / 记忆条目写进 chat store。
    pub captures: Vec<crate::chat::CaptureNotice>,
    /// 本轮由 AI 记入项目的需求 / 待办提示条，最多 [`crate::chat::MAX_ITEM_NOTICES`] 条：
    /// 调用方把它们挂到这条回复上，并把条目写进 chat store（`app/items.rs`）。
    pub item_notices: Vec<crate::chat::ItemNotice>,
}

fn tool_message(call: &ToolCall, content: String) -> Value {
    json!({
        "role": "tool",
        "tool_call_id": call.id,
        "content": content,
    })
}

pub const CONFIRMATION_TOOL: &str = "request_confirmation";
pub const PLAN_TOOL: &str = "update_plan";

/// Tool the model uses in plan mode to publish the step list and keep its
/// progress up to date; the UI renders it above the composer.
fn plan_tool_definition() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": PLAN_TOOL,
            "description": "Publish or update the execution plan shown above the composer. Call it once with the full step list (statuses \"pending\") before starting the work, then call it again as each step starts (\"in_progress\") and finishes (\"done\"). Always send the complete list of steps, in order. Write every step title in the same language as the user's latest message — Simplified Chinese when the user writes Chinese. Calling it outside plan mode switches the conversation to plan mode.",
            "parameters": {
                "type": "object",
                "properties": {
                    "steps": {
                        "type": "array",
                        "description": "Complete ordered list of plan steps",
                        "items": {
                            "type": "object",
                            "properties": {
                                "title": {"type": "string", "description": "Short description of the step, in the user's language (Simplified Chinese for a Chinese user)"},
                                "status": {
                                    "type": "string",
                                    "enum": ["pending", "in_progress", "done"],
                                    "description": "Step status (default \"pending\")"
                                }
                            },
                            "required": ["title"],
                            "additionalProperties": false
                        }
                    }
                },
                "required": ["steps"],
                "additionalProperties": false
            }
        }
    })
}

fn parse_plan_status(raw: &str) -> crate::chat::PlanStepStatus {
    use crate::chat::PlanStepStatus;
    match raw.trim().to_ascii_lowercase().replace('-', "_").as_str() {
        "in_progress" | "inprogress" | "running" | "doing" | "active" => PlanStepStatus::InProgress,
        "done" | "completed" | "complete" | "finished" => PlanStepStatus::Done,
        _ => PlanStepStatus::Pending,
    }
}

/// Parse the `update_plan` arguments: `{"steps": [{"title", "status"}]}`.
/// Plain strings inside `steps` are accepted as pending steps too.
fn parse_plan_args(arguments: &str) -> Result<Vec<crate::chat::PlanStep>, String> {
    use crate::chat::{PlanStep, PlanStepStatus};
    let value: Value = serde_json::from_str(arguments).map_err(|err| {
        crate::trf!(
            "工具参数不是有效 JSON：{err}",
            "Tool arguments are not valid JSON: {err}"
        )
    })?;
    let items = value
        .get("steps")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            crate::ui::i18n::tr("缺少 steps 参数", "Missing steps parameter").to_string()
        })?;
    let mut steps: Vec<PlanStep> = Vec::new();
    for item in items {
        let (title, status) = match item {
            Value::String(text) => (text.trim().to_string(), PlanStepStatus::Pending),
            Value::Object(map) => {
                let title = map
                    .get("title")
                    .or_else(|| map.get("step"))
                    .or_else(|| map.get("content"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let status = map
                    .get("status")
                    .and_then(Value::as_str)
                    .map(parse_plan_status)
                    .unwrap_or(PlanStepStatus::Pending);
                (title, status)
            }
            _ => continue,
        };
        if title.is_empty() {
            continue;
        }
        steps.push(PlanStep::new(title, status));
    }
    if steps.is_empty() {
        return Err(crate::ui::i18n::tr(
            "计划至少需要 1 个步骤",
            "A plan needs at least 1 step",
        )
        .to_string());
    }
    if steps.len() > 20 {
        steps.truncate(20);
    }
    Ok(steps)
}

fn confirmation_tool_definition() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": CONFIRMATION_TOOL,
            "description": "Ask the user to confirm requirements when the request is ambiguous or has several reasonable interpretations. Call this only when user input is genuinely needed; for clear requests proceed directly. Provide a short question and 2-5 concise options.",
            "parameters": {
                "type": "object",
                "properties": {
                    "question": {"type": "string", "description": "Concise question explaining what needs confirming"},
                    "options": {
                        "type": "array",
                        "items": {"type": "string"},
                        "minItems": 2,
                        "maxItems": 5,
                        "description": "2-5 concise options the user can pick from"
                    }
                },
                "required": ["question", "options"],
                "additionalProperties": false
            }
        }
    })
}

fn parse_confirmation_args(arguments: &str) -> Result<(String, Vec<String>), String> {
    let value: Value = serde_json::from_str(arguments).map_err(|err| {
        crate::trf!(
            "工具参数不是有效 JSON：{err}",
            "Tool arguments are not valid JSON: {err}"
        )
    })?;
    let question = value
        .get("question")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| {
            crate::ui::i18n::tr(
                "缺少 question 参数",
                "Missing question parameter",
            )
            .to_string()
        })?
        .to_string();
    let options: Vec<String> = value
        .get("options")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if options.len() < 2 {
        return Err(crate::ui::i18n::tr(
            "需求确认至少需要 2 个选项",
            "A requirement confirmation needs at least 2 options",
        )
        .to_string());
    }
    if options.len() > 5 {
        return Err(crate::ui::i18n::tr(
            "需求确认最多支持 5 个选项",
            "A requirement confirmation supports at most 5 options",
        )
        .to_string());
    }
    Ok((question, options))
}

/// Whether `update_plan` is offered to the model. Plan mode always plans;
/// edit / debug mode may also decide to lay out a plan first — publishing it
/// switches the conversation to plan mode.
pub fn plan_tool_available(mode: ChatMode) -> bool {
    !matches!(mode, ChatMode::Ask)
}

pub fn agent_tool_definitions(permission: PermissionMode, mode: ChatMode) -> Vec<Value> {
    let mut tools = file_tools::tool_definitions(permission, mode);
    tools.push(confirmation_tool_definition());
    // 项目能力沉淀：任何模式都可用（它只往项目自己的 store / `.aiapp/skills/` 写，
    // 不动工作区代码，所以不受权限模式限制；只读模式也照着「高置信度自动落盘」走）。
    tools.push(capture::tool_definition());
    // 员工记忆：记在某位员工名下的经验 / 教训（同样是项目自己的 store，不动工作区）。
    tools.push(capture::employee_tool_definition());
    // 项目需求与待办：同样只往项目自己的 store 里记条目（不动工作区代码），任何
    // 权限模式都可用。
    tools.push(items::tool_definition());
    if plan_tool_available(mode) {
        tools.push(plan_tool_definition());
    }
    if command_tools::can_run_commands(permission, mode) {
        tools.push(command_tools::tool_definition());
    }
    tools
}

/// 按工具白名单过滤后的 [`agent_tool_definitions`]（自定义智能体档案的「可用工具」）。
/// `allowed` 为 `None` 或空时就是默认工具集。
pub fn agent_tool_definitions_filtered(
    permission: PermissionMode,
    mode: ChatMode,
    allowed: Option<&[String]>,
) -> Vec<Value> {
    filter_tools(agent_tool_definitions(permission, mode), allowed)
}

/// Tools of a 团队协作 member: read-only, plus its own plan.
///
/// A member is a sub-agent of the lead agent (see [`team`]): it only inspects
/// the workspace and reports back. It never gets write tools, command
/// execution or the requirement-confirmation tool, so the parallel phase cannot
/// touch a file (and therefore cannot race with anything). `update_plan` is
/// offered because a plan is read-only metadata — it only tells the UI what
/// this member intends to do, and it is shown above the composer under that
/// member's name.
pub fn sub_agent_tool_definitions() -> Vec<Value> {
    let mut tools = file_tools::tool_definitions(PermissionMode::ReadOnly, ChatMode::Ask);
    tools.push(plan_tool_definition());
    tools
}

/// 本轮新写出的设计稿预览页：本轮开始前项目产物目录里 HTML 预览页的快照，以及
/// 本轮已经报给 UI 的那张稿子（`-vN.html`）。
///
/// 这里只做「发现并报给 UI」：产物目录里多出一张新的（或更新过的）预览页，就立刻
/// 通知 App 打开预览，让用户在模型弹出确认弹窗之前先看到稿子。「先出界面稿、等用户
/// 说『开始实现』再改实现代码」这条固定规则写在系统提示里（见
/// `app::prompt::design_draft_rule`），代码层面不再拦写工具的调用。
struct DraftWatch {
    /// 项目产物目录（远程工作区、只读的团队成员为 `None`：不参与这条规则）。
    dir: Option<PathBuf>,
    /// 本轮开始前已有的 HTML 预览页快照。
    slots: Vec<crate::preview::drafts::PreviewSlot>,
    /// 本轮新写出（或更新过）的设计稿预览页（相对产物目录的路径）。
    published: Option<String>,
}

impl DraftWatch {
    /// 主 agent 的一轮：记下项目产物目录与开始前的预览页快照。
    fn start(target: &WorkspaceTarget) -> Self {
        let dir = crate::preview::drafts::draft_dir(target);
        let slots = dir
            .as_deref()
            .map(crate::preview::drafts::preview_slots)
            .unwrap_or_default();
        Self {
            dir,
            slots,
            published: None,
        }
    }

    /// 不参与这条规则（只读的团队成员）。
    fn off() -> Self {
        Self {
            dir: None,
            slots: Vec::new(),
            published: None,
        }
    }

    /// 跑完 `run_command` 后看一眼产物目录：这一轮新写出（或更新过）HTML 预览页，
    /// 就算「这一轮出完设计稿」。（写工具进不了产物目录：它只认工作区相对路径。）
    ///
    /// 返回刚发布的那张预览页的相对路径（这一轮第一次判定出稿时），调用方据此
    /// 立刻通知 UI 打开预览，而不是等到整轮结束。
    fn note_command(&mut self) -> Option<String> {
        let dir = self.dir.as_deref()?;
        let after = crate::preview::drafts::preview_slots(dir);
        let name = crate::preview::drafts::fresh_preview(&self.slots, &after)?;
        // 同一张稿子只报一次（之后的 `run_command` 不再重复通知 UI）；又出了新
        // 的一版（v2）才再报一次。
        if self.published.as_deref() == Some(name.as_str()) {
            return None;
        }
        self.published = Some(name.clone());
        Some(name)
    }
}

struct LoopState {
    messages: Vec<Value>,
    wrote_files: bool,
    tools: Vec<Value>,
    /// Live permission: read before every tool call so a mode switch in the UI
    /// takes effect in the running turn.
    permission: LivePermission,
    mode: ChatMode,
    tool_state: file_tools::ToolState,
    /// Model calls made so far for this request (seeded from a pending
    /// confirmation so the round counter keeps going instead of resetting).
    model_calls: u64,
    /// Token usage accumulated so far for this request.
    usage: api::Usage,
    /// True for a 团队协作 member: the loop then uses the read-only tool set
    /// and never pauses for a requirement confirmation.
    sub_agent: bool,
    /// 本轮新写出的设计稿预览页：产物目录快照 + 已经报给 UI 的稿子名。
    drafts: DraftWatch,
    /// 项目能力沉淀：这一轮可用的项目快照（项目根、自动开关、已有条目）。落盘后
    /// 新条目会追加进去，让同一轮里重复的沉淀也判为 `duplicate`。
    capture: capture::CaptureContext,
    /// 本轮已经产出的沉淀提示条（最多 [`crate::chat::MAX_CAPTURE_NOTICES`] 条）。
    captures: Vec<crate::chat::CaptureNotice>,
    /// 本轮由 AI 记入项目的需求 / 待办提示条（最多 [`crate::chat::MAX_ITEM_NOTICES`] 条）。
    item_notices: Vec<crate::chat::ItemNotice>,
    /// 工具白名单：`Some(list)` 时只把 list 里列出的工具交给模型（自定义智能体档案的
    /// 「可用工具」）；`None` = 默认工具集（按权限 / 模式生成）。
    allowed_tools: Option<Vec<String>>,
}

/// 按白名单过滤工具定义：只留名字在 `allowed` 里的工具。`None` / 空 = 不过滤。
fn filter_tools(tools: Vec<Value>, allowed: Option<&[String]>) -> Vec<Value> {
    let Some(allowed) = allowed.filter(|list| !list.is_empty()) else {
        return tools;
    };
    tools
        .into_iter()
        .filter(|tool| {
            tool.get("function")
                .and_then(|function| function.get("name"))
                .and_then(Value::as_str)
                .is_some_and(|name| allowed.iter().any(|item| item == name))
        })
        .collect()
}

/// Ask the model for the next turn.
///
/// Streaming is preferred. The fallback to a plain non-streaming request lives
/// inside [`api::chat_completion_stream`] and only fires when the server
/// rejects `stream` outright or answers with an unusable stream — never for
/// 429 / 5xx / network failures: re-sending those would turn one rate-limited
/// request into two and burn the quota twice.
fn request_reply(
    config: &ModelConfig,
    messages: &[Value],
    tools: Option<&[Value]>,
    cancel: &AtomicBool,
    progress: &ProgressSink,
) -> Result<api::ChatReply, String> {
    let sink = |delta: StreamDelta| match delta {
        StreamDelta::Content(text) => progress(Progress::ContentDelta { text }),
        StreamDelta::Reasoning(text) => progress(Progress::ReasoningDelta { text }),
    };
    api::chat_completion_stream(config, messages, tools, Some(cancel), &sink)
}

/// 状态行上显示的模型名：这次请求实际用的模型（`ModelConfig::model`）。模型名
/// 没填的配置退回配置名，两样都空就是空串（状态行照旧只报轮次）。
fn status_model_name(config: &ModelConfig) -> String {
    let model = config.model.trim();
    if model.is_empty() {
        config.name.trim().to_string()
    } else {
        model.to_string()
    }
}

fn run_loop(
    config: &ModelConfig,
    target: &WorkspaceTarget,
    state: &mut LoopState,
    cancel: &AtomicBool,
    progress: &ProgressSink,
) -> Result<AgentResult, String> {
    let mut last_signature: Option<String> = None;
    let mut last_tool_summary = String::new();
    let mut executed: HashSet<String> = HashSet::new();
    let mut stuck_rounds = 0usize;
    let mut unknown_tool_calls = 0usize;
    let mut reasoning = String::new();
    loop {
        state.model_calls += 1;
        let round = state.model_calls as usize;
        if is_cancelled(cancel) {
            return Err(cancelled_err());
        }
        // The permission mode may have been switched in the UI while this turn
        // is still running: rebuild the tool list so the change applies to the
        // very next model call. A 团队协作 member keeps its fixed read-only set.
        state.tools = if state.sub_agent {
            sub_agent_tool_definitions()
        } else {
            let tools = agent_tool_definitions(state.permission.get(), state.mode);
            filter_tools(tools, state.allowed_tools.as_deref())
        };
        // Keep the single-turn context inside the model window: truncate old
        // tool results before the next request, then report the split. The
        // complete request (with this turn's tool results) is measured first:
        // the difference is what the request had to leave out, and only the
        // complete size says how big the conversation really is.
        let full = chat_context_estimate(&state.messages, &state.tools);
        let pruned = prune_tool_results(&mut state.messages, &state.tools, config.context_size);
        let estimate = if pruned {
            chat_context_estimate(&state.messages, &state.tools)
        } else {
            full
        };
        progress(Progress::ContextEstimate {
            total: estimate.total,
            breakdown: estimate.breakdown,
            full_total: full.total,
            full_breakdown: full.breakdown,
        });
        progress(Progress::CallingModel {
            round,
            model: status_model_name(config),
        });
        let tools = if state.tools.is_empty() {
            None
        } else {
            Some(state.tools.as_slice())
        };
        let reply = request_reply(config, &state.messages, tools, cancel, progress)?;
        state.usage.add(&reply.usage);
        progress(Progress::ModelUsage {
            round,
            usage: reply.usage.clone(),
            calls: 1,
        });
        if is_cancelled(cancel) {
            return Err(cancelled_err());
        }
        if !reply.reasoning.trim().is_empty() {
            if !reasoning.is_empty() {
                reasoning.push('\n');
            }
            reasoning.push_str(reply.reasoning.trim());
        }
        let mut assistant = json!({
            "role": "assistant",
            "content": reply.content,
        });
        if !reply.tool_calls.is_empty() {
            assistant["tool_calls"] = Value::Array(
                reply
                    .tool_calls
                    .iter()
                    .map(|call| {
                        json!({
                            "id": call.id,
                            "type": "function",
                            "function": {
                                "name": call.name,
                                "arguments": call.arguments,
                            }
                        })
                    })
                    .collect(),
            );
        }
        state.messages.push(assistant);

        if reply.tool_calls.is_empty() {
            let text = if reply.content.trim().is_empty() {
                crate::ui::i18n::tr("模型未返回文本内容", "The model returned no text").to_string()
            } else {
                reply.content
            };
            return Ok(AgentResult {
                text,
                reasoning,
                messages: state.messages.clone(),
                pending_write: None,
                pending_question: None,
                wrote_files: state.wrote_files,
                model_calls: state.model_calls,
                usage: state.usage.clone(),
                speaker: None,
                group_messages: Vec::new(),
                captures: state.captures.clone(),
                item_notices: state.item_notices.clone(),
            });
        }

        // If the model asks for the exact same tool calls again in a row it is
        // stuck (e.g. unsupported tools or bad arguments); stop immediately.
        let signature = tool_signature(&reply.tool_calls);
        let round_summary = summarize_calls(&reply.tool_calls);
        last_tool_summary = round_summary;
        if last_signature.as_deref() == Some(signature.as_str()) {
            let text = if !reply.content.trim().is_empty() {
                reply.content
            } else {
                let summary = last_tool_summary.clone();
                crate::trf!(
                    "模型重复请求相同的操作（{summary}），已自动停止。请调整需求描述，或在设置中更换支持工具调用的模型。",
                    "The model repeated the same operation ({summary}); stopped automatically. Try rephrasing your request or switch to a model that supports tool calls."
                )
            };
            return Ok(AgentResult {
                text,
                reasoning,
                messages: state.messages.clone(),
                pending_write: None,
                pending_question: None,
                wrote_files: state.wrote_files,
                model_calls: state.model_calls,
                usage: state.usage.clone(),
                speaker: None,
                group_messages: Vec::new(),
                captures: state.captures.clone(),
                item_notices: state.item_notices.clone(),
            });
        }
        last_signature = Some(signature);

        let mut pending_calls = Vec::new();
        let mut seen_in_round: HashSet<String> = HashSet::new();
        let mut round_repeats = 0usize;
        let mut round_work = 0usize;
        let mut unknown_names: Vec<String> = Vec::new();
        for call in &reply.tool_calls {
            if is_cancelled(cancel) {
                return Err(cancelled_err());
            }
            // Read the live permission for every call: the user may switch it
            // while the model is still streaming tool calls.
            let permission = state.permission.get();
            let detail = tool_detail(call);
            let call_sig = format!(
                "{}:{}",
                call.name,
                normalized_arguments(&call.arguments)
            );
            if call.name != CONFIRMATION_TOOL
                && (executed.contains(&call_sig) || seen_in_round.contains(&call_sig))
            {
                round_repeats += 1;
                state.messages.push(tool_message(
                    call,
                    crate::ui::i18n::tr(
                        "Error: 该操作已经执行过，结果在上方，请勿重复调用；请基于已有结果继续或直接给出最终回复。",
                        "Error: this operation was already executed and its result is above; do not repeat it—continue based on the existing result or give a final answer.",
                    )
                    .to_string(),
                ));
                continue;
            }
            seen_in_round.insert(call_sig.clone());
            progress(Progress::RunningTool {
                name: call.name.clone(),
                detail: detail.clone(),
                category: tool_category(call),
            });
            let mut preview = String::new();
            let mut is_unknown = false;
            // Structured trace driving the compact summary line in the UI
            // (`已读取 file_tools.rs L55-124`, `编辑 agent.rs +14 −1`).
            let mut trace = crate::chat::ToolTrace::new(call.name.clone(), detail.clone());
            match call.name.as_str() {
                "list_files" => {
                    trace.kind = crate::chat::ToolKind::List;
                    match target.list_files(400) {
                        Ok(files) => {
                            let body = if files.is_empty() {
                                crate::ui::i18n::tr("（工作区没有文件）", "(no files in workspace)").to_string()
                            } else {
                                files.join("\n")
                            };
                            preview = make_preview(&body);
                            trace.target = crate::trf!("{} 个文件", "{} files", files.len());
                            state.messages.push(tool_message(call, body));
                        }
                        Err(err) => {
                            // Never tell the model the workspace is empty when
                            // the listing itself failed (e.g. SSH error).
                            let result = format!("Error: {err}");
                            preview = make_preview(&result);
                            trace.failed = true;
                            state.messages.push(tool_message(call, result));
                        }
                    }
                }
                "read_file" => {
                    trace.kind = crate::chat::ToolKind::Read;
                    match file_tools::read_file_detailed(target, &call.arguments, &mut state.tool_state)
                    {
                        Ok(outcome) => {
                            preview = make_preview(&outcome.text);
                            trace.target = outcome.path.clone();
                            trace.lines = Some((outcome.start_line, outcome.end_line));
                            state.messages.push(tool_message(call, outcome.text));
                        }
                        Err(err) => {
                            let result = format!("Error: {err}");
                            preview = make_preview(&result);
                            trace.failed = true;
                            state.messages.push(tool_message(call, result));
                        }
                    }
                }
                "write_file" => {
                    trace.kind = crate::chat::ToolKind::Write;
                    if !can_write(permission, state.mode) {
                        let result = crate::ui::i18n::tr(
                            "Error: 当前权限或模式不允许修改文件",
                            "Error: current permission or mode does not allow modifying files",
                        )
                        .to_string();
                        preview = make_preview(&result);
                        trace.failed = true;
                        state.messages.push(tool_message(call, result));
                    } else if permission == PermissionMode::Ask {
                        match file_tools::parse_write_args(&call.arguments) {
                            Ok((path, content)) => {
                                if let Some(reason) = file_tools::write_block_reason(
                                    target,
                                    &path,
                                    &content,
                                    &state.tool_state,
                                ) {
                                    preview = make_preview(&reason);
                                    trace.failed = true;
                                    state.messages.push(tool_message(call, reason));
                                } else {
                                    preview = crate::trf!(
                                        "等待确认写入 {path}（{} 字符）",
                                        "Waiting for approval to write {path} ({} chars)",
                                        content.chars().count()
                                    );
                                    trace.target = path.clone();
                                    let existing = target.read_text_file(&path)
                                        .map(|file| file.content)
                                        .unwrap_or_default();
                                    let (added, removed) =
                                        file_tools::line_diff_stats(&existing, &content);
                                    trace.added = added;
                                    trace.removed = removed;
                                    pending_calls.push(call.clone());
                                }
                            }
                            Err(err) => {
                                let result = format!("Error: {err}");
                                preview = make_preview(&result);
                                trace.failed = true;
                                state.messages.push(tool_message(call, result));
                            }
                        }
                    } else {
                        let result = match file_tools::write_file_tool(
                            target,
                            &call.arguments,
                            &mut state.tool_state,
                        ) {
                            Ok(outcome) => {
                                state.wrote_files = true;
                                preview = make_preview(&format!(
                                    "{}\n{}",
                                    outcome.note, outcome.content
                                ));
                                trace.target = outcome.path.clone();
                                trace.added = outcome.added;
                                trace.removed = outcome.removed;
                                outcome.note
                            }
                            Err(err) => {
                                let result = format!("Error: {err}");
                                preview = make_preview(&result);
                                trace.failed = true;
                                result
                            }
                        };
                        state.messages.push(tool_message(call, result));
                    }
                }
                "edit_file" => {
                    trace.kind = crate::chat::ToolKind::Edit;
                    if !can_write(permission, state.mode) {
                        let result = crate::ui::i18n::tr(
                            "Error: 当前权限或模式不允许修改文件",
                            "Error: current permission or mode does not allow modifying files",
                        )
                        .to_string();
                        preview = make_preview(&result);
                        trace.failed = true;
                        state.messages.push(tool_message(call, result));
                    } else if permission == PermissionMode::Ask {
                        match file_tools::check_edit_file(target, &call.arguments) {
                            Ok((path, description)) => {
                                preview = description;
                                trace.target = path.clone();
                                let (added, removed) =
                                    file_tools::edit_diff_stats(&call.arguments);
                                trace.added = added;
                                trace.removed = removed;
                                pending_calls.push(call.clone());
                            }
                            Err(err) => {
                                let result = format!("Error: {err}");
                                preview = make_preview(&result);
                                trace.failed = true;
                                state.messages.push(tool_message(call, result));
                            }
                        }
                    } else {
                        match file_tools::edit_file_detailed_in(
                            target,
                            &call.arguments,
                            &mut state.tool_state,
                        ) {
                            Ok(outcome) => {
                                state.wrote_files = true;
                                // Show the actual change (unified-diff style)
                                // rather than a character-count summary.
                                preview = if outcome.diff.is_empty() {
                                    outcome.note.clone()
                                } else {
                                    outcome.diff.clone()
                                };
                                trace.target = outcome.path.clone();
                                trace.added = outcome.added;
                                trace.removed = outcome.removed;
                                state.messages.push(tool_message(call, outcome.note));
                            }
                            Err(err) => {
                                let result = format!("Error: {err}");
                                preview = make_preview(&result);
                                trace.failed = true;
                                state.messages.push(tool_message(call, result));
                            }
                        }
                    }
                }
                "run_command" => {
                    trace.kind = crate::chat::ToolKind::Command;
                    if let Ok(args) = command_tools::parse_command_args(&call.arguments) {
                        trace.target = args.command.clone();
                    }
                    if !command_tools::can_run_commands(permission, state.mode) {
                        let result = crate::ui::i18n::tr(
                            "Error: 当前权限或模式不允许执行命令",
                            "Error: current permission or mode does not allow running commands",
                        )
                        .to_string();
                        preview = make_preview(&result);
                        trace.failed = true;
                        state.messages.push(tool_message(call, result));
                    } else {
                        match command_tools::parse_command_args(&call.arguments) {
                            Ok(args)
                                if command_tools::command_needs_confirmation_in(
                                    permission,
                                    &args.command,
                                    target.local_path(),
                                ) =>
                            {
                                preview = crate::trf!(
                                    "等待确认执行命令：{command}",
                                    "Waiting for approval to run: {command}",
                                    command = args.command
                                );
                                pending_calls.push(call.clone());
                            }
                            Err(err) => {
                                let result = format!("Error: {err}");
                                preview = make_preview(&result);
                                trace.failed = true;
                                state.messages.push(tool_message(call, result));
                            }
                            Ok(_) => {
                                let mut stream = |event: command_tools::CommandEvent| {
                                    progress(command_event_progress(event));
                                };
                                match command_tools::run_command_streaming(
                                    target,
                                    &call.arguments,
                                    cancel,
                                    Some(&mut stream),
                                    state.tool_state.scope(),
                                ) {
                                    Ok(result) => {
                                        state.wrote_files = true;
                                        // 设计稿：命令跑完看一眼产物目录，这一轮写出
                                        // 设计稿预览页的话就记下来，并立刻告诉 UI ——
                                        // 用户要在模型弹出确认弹窗之前就看到这张稿子。
                                        if let Some(name) = state.drafts.note_command() {
                                            progress(Progress::DraftPublished { name });
                                        }
                                        preview = make_preview(&result);
                                        state.messages.push(tool_message(call, result));
                                    }
                                    Err(err) if err == api::REQUEST_CANCELLED => {
                                        return Err(cancelled_err());
                                    }
                                    Err(err) => {
                                        let result = format!("Error: {err}");
                                        preview = make_preview(&result);
                                        trace.failed = true;
                                        state.messages.push(tool_message(call, result));
                                    }
                                }
                            }
                        }
                    }
                }
                PLAN_TOOL => {
                    trace.kind = crate::chat::ToolKind::Plan;
                    // Publishing a plan is what defines plan mode: when the
                    // model decides to plan in edit / debug mode, the turn
                    // continues in plan mode (and the UI shows it). A team
                    // member (sub-agent) stays in its read-only mode: its plan
                    // is just recorded under its own name.
                    let switched = !state.sub_agent && !matches!(state.mode, ChatMode::Plan);
                    if switched {
                        state.mode = ChatMode::Plan;
                        progress(Progress::ModeChanged {
                            mode: ChatMode::Plan,
                        });
                    }
                    match parse_plan_args(&call.arguments) {
                        Ok(steps) => {
                            let done = steps
                                .iter()
                                .filter(|step| {
                                    step.status == crate::chat::PlanStepStatus::Done
                                })
                                .count();
                            let total = steps.len();
                            let body: String = steps
                                .iter()
                                .enumerate()
                                .map(|(index, step)| {
                                    let mark = match step.status {
                                        crate::chat::PlanStepStatus::Done => "x",
                                        crate::chat::PlanStepStatus::InProgress => "~",
                                        crate::chat::PlanStepStatus::Pending => " ",
                                    };
                                    format!("{}. [{mark}] {}", index + 1, step.title)
                                })
                                .collect::<Vec<_>>()
                                .join("\n");
                            preview = make_preview(&body);
                            trace.target = crate::trf!(
                                "{done}/{total} 步",
                                "{done}/{total} steps"
                            );
                            let result = if state.sub_agent {
                                crate::trf!(
                                    "计划已记录（{done}/{total} 已完成），会显示在输入框上方、标着你的名字；有新进展就再调用 update_plan 更新。\n{body}",
                                    "Plan recorded ({done}/{total} done) and shown above the composer under your name; call update_plan again as the work progresses.\n{body}"
                                )
                            } else if switched {
                                crate::trf!(
                                    "已切换到规划模式。计划已更新（{done}/{total} 已完成），已显示在输入框上方。请按计划继续执行，并在每步开始/结束时再次调用 update_plan 更新状态。\n{body}",
                                    "Switched to Plan mode. Plan updated ({done}/{total} done) and shown above the composer. Continue with the plan and call update_plan again as each step starts and finishes.\n{body}"
                                )
                            } else {
                                crate::trf!(
                                    "计划已更新（{done}/{total} 已完成），已显示在输入框上方。请按计划继续执行，并在每步开始/结束时再次调用 update_plan 更新状态。\n{body}",
                                    "Plan updated ({done}/{total} done) and shown above the composer. Continue with the plan and call update_plan again as each step starts and finishes.\n{body}"
                                )
                            };
                            progress(Progress::PlanUpdated { steps });
                            state.messages.push(tool_message(call, result));
                        }
                        Err(err) => {
                            let result = format!("Error: {err}");
                            preview = make_preview(&result);
                            trace.failed = true;
                            state.messages.push(tool_message(call, result));
                        }
                    }
                }
                "request_confirmation" => {
                    trace.kind = crate::chat::ToolKind::Confirm;
                    // A 团队协作 member has no confirmation tool and nobody to
                    // ask: tell it to just report what it found.
                    if state.sub_agent {
                        let result = crate::ui::i18n::tr(
                            "Error: 你是团队成员，不能向用户提问；请直接给出结论与建议。",
                            "Error: you are a team member and cannot ask the user; report your findings and recommendations directly.",
                        )
                        .to_string();
                        preview = make_preview(&result);
                        trace.failed = true;
                        state.messages.push(tool_message(call, result));
                        trace.preview = preview;
                        executed.insert(call_sig);
                        round_work += 1;
                        progress(Progress::ToolDone { trace });
                        continue;
                    }
                    if reply.tool_calls.len() > 1 {
                        let result = crate::ui::i18n::tr(
                            "Error: request_confirmation 必须单独调用，不能和其它工具放在同一轮；请先确认需求，收到答复后再调用其它工具",
                            "Error: request_confirmation must be called alone, not in the same round as other tools; confirm requirements first and call other tools after the answer",
                        )
                        .to_string();
                        preview = make_preview(&result);
                        trace.failed = true;
                        state.messages.push(tool_message(call, result));
                    } else {
                        match parse_confirmation_args(&call.arguments) {
                            Ok((question, options)) => {
                                preview = make_preview(&question);
                                trace.preview = preview.clone();
                                progress(Progress::ToolDone { trace });
                                return Ok(AgentResult {
                                    text: reply.content,
                                    reasoning,
                                    messages: state.messages.clone(),
                                    pending_write: None,
                                    pending_question: Some(PendingQuestion {
                                        call: call.clone(),
                                        question,
                                        options,
                                        messages: state.messages.clone(),
                                        model_calls: state.model_calls,
                                        usage: state.usage.clone(),
                                    }),
                                    wrote_files: state.wrote_files,
                                    model_calls: state.model_calls,
                                    usage: state.usage.clone(),
                                    speaker: None,
                                    group_messages: Vec::new(),
                                    captures: state.captures.clone(),
                                    item_notices: state.item_notices.clone(),
                                });
                            }
                            Err(err) => {
                                let result = format!("Error: {err}");
                                preview = make_preview(&result);
                                trace.failed = true;
                                state.messages.push(tool_message(call, result));
                            }
                        }
                    }
                }
                capture::CAPTURE_TOOL => {
                    trace.kind = crate::chat::ToolKind::Capture;
                    // 只读的团队成员没有沉淀工具，也不该给项目留东西。
                    if state.sub_agent {
                        let result = crate::ui::i18n::tr(
                            "Error: 你是团队成员，不能沉淀项目能力；请把结论汇报给组长。",
                            "Error: you are a team member and cannot capture project capabilities; report your findings to the lead.",
                        )
                        .to_string();
                        preview = make_preview(&result);
                        trace.failed = true;
                        state.messages.push(tool_message(call, result));
                    } else {
                        let (content, notice) =
                            capture::remember(&mut state.capture, &call.arguments);
                        if let Some(notice) = notice {
                            trace.target = notice.title.clone();
                            if notice.status == crate::chat::CaptureStatus::Failed {
                                trace.failed = true;
                            }
                            // 一条回复最多挂 MAX_CAPTURE_NOTICES 条：多出来的提示条
                            // 丢掉（工具结果照常回给模型，它知道已经存下了）。
                            if state.captures.len() < crate::chat::MAX_CAPTURE_NOTICES {
                                state.captures.push(notice);
                            }
                        } else if content.contains("\"rejected\"") {
                            trace.failed = true;
                        }
                        preview = make_preview(&content);
                        state.messages.push(tool_message(call, content));
                    }
                }
                capture::EMPLOYEE_MEMORY_TOOL => {
                    trace.kind = crate::chat::ToolKind::Capture;
                    // 只读的团队成员不能给自己 / 同事写记忆：记忆由主 agent 在
                    // 汇总之后写（不然每个成员都会顺手写几条，档案就脏了）。
                    if state.sub_agent {
                        let result = crate::ui::i18n::tr(
                            "Error: 你是团队成员，不能写员工记忆；请把经验汇报给组长，由它记下来。",
                            "Error: you are a team member and cannot write member memories; report what you learned to the lead, and it will record it.",
                        )
                        .to_string();
                        preview = make_preview(&result);
                        trace.failed = true;
                        state.messages.push(tool_message(call, result));
                    } else {
                        let content =
                            capture::remember_for_employee(&state.capture, &call.arguments);
                        if content.contains("\"rejected\"") {
                            trace.failed = true;
                        } else if let Some(employee) = serde_json::from_str::<serde_json::Value>(&content)
                            .ok()
                            .and_then(|value| value.get("employee").and_then(|name| name.as_str()).map(str::to_string))
                        {
                            trace.target = employee;
                        }
                        preview = make_preview(&content);
                        state.messages.push(tool_message(call, content));
                    }
                }
                items::ITEMS_TOOL => {
                    trace.kind = crate::chat::ToolKind::ProjectItem;
                    // 只读的团队成员没有这个工具，也不该给项目里记东西。
                    if state.sub_agent {
                        let result = crate::ui::i18n::tr(
                            "Error: 你是团队成员，不能往项目里记需求 / 待办；请把结论汇报给组长。",
                            "Error: you are a team member and cannot add requirements / to-dos to the project; report your findings to the lead.",
                        )
                        .to_string();
                        preview = make_preview(&result);
                        trace.failed = true;
                        state.messages.push(tool_message(call, result));
                    } else {
                        let (content, notice) = items::handle(&call.arguments);
                        if let Some(notice) = notice {
                            trace.target = notice.title.clone();
                            // 一条回复最多挂 MAX_ITEM_NOTICES 条（多出来的提示条丢掉，
                            // 工具结果照常回给模型，它知道已经要求记下了）。
                            if state.item_notices.len() < crate::chat::MAX_ITEM_NOTICES {
                                state.item_notices.push(notice);
                            }
                        } else if content.contains("\"rejected\"") {
                            trace.failed = true;
                        }
                        preview = make_preview(&content);
                        state.messages.push(tool_message(call, content));
                    }
                }
                other => {
                    is_unknown = true;
                    unknown_tool_calls += 1;
                    unknown_names.push(other.to_string());
                    let mut available = if state.sub_agent {
                        String::from("list_files, read_file, update_plan")
                    } else {
                        String::from("list_files, read_file, request_confirmation")
                    };
                    if can_write(permission, state.mode) {
                        available.push_str(", edit_file, write_file");
                    }
                    if plan_tool_available(state.mode) && !state.sub_agent {
                        available.push_str(", update_plan");
                    }
                    if !state.sub_agent {
                        available.push_str(", remember_project_capability");
                    }
                    if command_tools::can_run_commands(permission, state.mode) {
                        available.push_str(", run_command");
                    }
                    let result = format!("Error: unknown tool {other}. Available tools: {available}");
                    preview = make_preview(&result);
                    trace.failed = true;
                    state.messages.push(tool_message(call, result));
                }
            }
            trace.preview = preview;
            executed.insert(call_sig);
            if is_unknown {
                if unknown_tool_calls >= MAX_UNKNOWN_TOOL_CALLS {
                    // Stop after the current tool batch below.
                    progress(Progress::ToolDone { trace });
                    break;
                }
            } else {
                round_work += 1;
            }
            progress(Progress::ToolDone { trace });
        }
        if unknown_tool_calls >= MAX_UNKNOWN_TOOL_CALLS {
            let names = unknown_names.join("、");
            let text = crate::trf!(
                "模型多次调用了不支持的工具（{names}），已自动停止。当前模型可能不支持工具调用，请在设置中更换支持工具调用的模型。",
                "The model repeatedly called unsupported tools ({names}); stopped automatically. The current model may not support tool calling—try switching to a model that does."
            );
            return Ok(AgentResult {
                text,
                reasoning,
                messages: state.messages.clone(),
                pending_write: None,
                pending_question: None,
                wrote_files: state.wrote_files,
                model_calls: state.model_calls,
                usage: state.usage.clone(),
                speaker: None,
                group_messages: Vec::new(),
                captures: state.captures.clone(),
                item_notices: state.item_notices.clone(),
            });
        }
        if !pending_calls.is_empty() {
            return Ok(AgentResult {
                text: reply.content,
                reasoning,
                messages: state.messages.clone(),
                pending_write: Some(PendingWrite {
                    calls: pending_calls,
                    messages: state.messages.clone(),
                    model_calls: state.model_calls,
                    usage: state.usage.clone(),
                }),
                pending_question: None,
                wrote_files: state.wrote_files,
                model_calls: state.model_calls,
                usage: state.usage.clone(),
                speaker: None,
                group_messages: Vec::new(),
                captures: state.captures.clone(),
                item_notices: state.item_notices.clone(),
            });
        }
        if round_work == 0 && round_repeats > 0 {
            stuck_rounds += 1;
            if stuck_rounds >= 2 {
                let summary = last_tool_summary.clone();
                let text = crate::trf!(
                    "模型反复请求已经执行过的操作（{summary}），已自动停止。请调整需求描述，或在设置中更换支持工具调用的模型。",
                    "The model kept requesting operations that were already executed ({summary}); stopped automatically. Try rephrasing your request or switch to a model that supports tool calls."
                );
                return Ok(AgentResult {
                    text,
                    reasoning,
                    messages: state.messages.clone(),
                    pending_write: None,
                    pending_question: None,
                    wrote_files: state.wrote_files,
                    model_calls: state.model_calls,
                    usage: state.usage.clone(),
                    speaker: None,
                    group_messages: Vec::new(),
                    captures: state.captures.clone(),
                    item_notices: state.item_notices.clone(),
                });
            }
        } else {
            stuck_rounds = 0;
        }
    }
}

/// Estimate the token split of the current request (messages + tools).
fn chat_context_estimate(messages: &[Value], tools: &[Value]) -> crate::chat::ContextEstimate {
    let breakdown = crate::chat::estimate_messages_tokens(messages, tools);
    crate::chat::ContextEstimate {
        total: breakdown.total(),
        breakdown,
    }
}

/// Keep the head and tail of `text`, dropping the middle so a huge tool result
/// still shows its beginning and end while using far fewer tokens.
fn truncate_middle(text: &str, limit: usize) -> String {
    let total = text.chars().count();
    if total <= limit {
        return text.to_string();
    }
    let head_len = (limit * 3 / 4).max(1);
    let tail_len = limit.saturating_sub(head_len);
    let head: String = text.chars().take(head_len).collect();
    let tail: String = if tail_len > 0 {
        text.chars().skip(total - tail_len).collect()
    } else {
        String::new()
    };
    let omitted = total - head_len - tail_len;
    let marker = crate::trf!(
        "\n…（已省略 {omitted} 字符以节省上下文，如需更多内容请缩小读取范围）\n",
        "\n… ({omitted} chars omitted to save context; narrow the read range if you need more)\n"
    );
    format!("{head}{marker}{tail}")
}

/// Truncate older `role=tool` results when a tool-call turn grows past the
/// model window. The newest tool round is kept intact; older results shrink in
/// steps until the request fits. Returns true when anything was shortened.
pub fn prune_tool_results(messages: &mut [Value], tools: &[Value], context_size: u64) -> bool {
    let budget = (context_size.saturating_mul(70) / 100).max(4_000);
    let mut estimate = crate::chat::estimate_messages_tokens(messages, tools).total();
    if estimate <= budget {
        return false;
    }
    const LIMITS: [usize; 3] = [6_000, 2_000, 600];
    let mut changed = false;
    for limit in LIMITS {
        if estimate <= budget {
            break;
        }
        // Keep the newest tool round (the last two messages) intact.
        let keep_from = messages.len().saturating_sub(2);
        for index in 0..keep_from {
            if estimate <= budget {
                break;
            }
            if messages[index].get("role").and_then(Value::as_str) != Some("tool") {
                continue;
            }
            let content = messages[index]
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if content.chars().count() <= limit {
                continue;
            }
            let trimmed = truncate_middle(&content, limit);
            let before = crate::chat::estimate_tokens(&content);
            let after = crate::chat::estimate_tokens(&trimmed);
            messages[index]["content"] = Value::String(trimmed);
            estimate = estimate.saturating_sub(before).saturating_add(after);
            changed = true;
        }
    }
    changed
}

fn message_token_estimate(message: &Value) -> u64 {
    crate::chat::estimate_messages_tokens(std::slice::from_ref(message), &[]).total()
}

/// Summarize earlier history when a request would use too much of the model
/// window. The summary replaces the older messages (keeping the task context
/// instead of silently dropping it); when the summary call fails the older
/// messages are simply dropped so the request still fits. The system prompt
/// and the most recent messages are always kept.
pub fn compact_messages_if_needed(
    config: &ModelConfig,
    messages: Vec<Value>,
    tools: &[Value],
    cancel: &AtomicBool,
    progress: &ProgressSink,
) -> Vec<Value> {
    let budget = (config.context_size.saturating_mul(80) / 100).max(4_000);
    let total = crate::chat::estimate_messages_tokens(&messages, tools).total();
    if total <= budget {
        return messages;
    }
    let mut system_messages: Vec<Value> = Vec::new();
    let mut rest: Vec<Value> = Vec::new();
    for message in messages {
        if message.get("role").and_then(Value::as_str) == Some("system") {
            system_messages.push(message);
        } else {
            rest.push(message);
        }
    }
    // Keep the newest messages that fit in ~45% of the budget; everything
    // older is summarized (or dropped when summarization is unavailable).
    let keep_budget = (budget * 45 / 100).max(2_000);
    let mut kept: Vec<Value> = Vec::new();
    let mut kept_tokens = 0u64;
    let mut split = rest.len();
    for (index, message) in rest.iter().enumerate().rev() {
        let tokens = message_token_estimate(message);
        if !kept.is_empty() && kept_tokens + tokens > keep_budget {
            break;
        }
        kept_tokens += tokens;
        split = index;
        kept.push(message.clone());
    }
    kept.reverse();
    if split == 0 {
        let mut out = system_messages;
        out.extend(kept);
        return out;
    }
    let older = &rest[..split];
    let transcript = older
        .iter()
        .map(|message| {
            let role = message.get("role").and_then(Value::as_str).unwrap_or("user");
            let content = crate::chat::message_content_text(message);
            let content = truncate_middle(&content, 2_000);
            format!("{role}: {content}")
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    let summary_messages = vec![
        json!({
            "role": "system",
            "content": "Summarize the earlier conversation so the assistant can continue the task. Keep the user's goal, decisions, files changed, important findings and open questions. Be concise (bullet points, same language as the conversation). Output the summary only.",
        }),
        json!({ "role": "user", "content": transcript }),
    ];
    let mut summary = String::new();
    if let Ok(reply) = api::chat_completion_cancellable(
        config,
        &summary_messages,
        None,
        Some(cancel),
    ) {
        if !reply.usage.is_zero() {
            progress(Progress::ModelUsage {
                round: 0,
                usage: reply.usage.clone(),
                calls: 1,
            });
        }
        summary = reply.content.trim().to_string();
    }
    let mut out = system_messages;
    if !summary.is_empty() {
        out.push(json!({
            "role": "system",
            "content": format!(
                "Earlier conversation summary (compacted to save context):\n{summary}"
            ),
        }));
    }
    out.extend(kept);
    // How much of the request the compaction took out: the conversation is
    // still that big, the request sent just no longer carries it.
    let removed_tokens = total.saturating_sub(crate::chat::estimate_messages_tokens(&out, tools).total());
    if !summary.is_empty() {
        progress(Progress::ContextCompacted {
            summarized: older.len(),
            dropped: 0,
            removed_tokens,
        });
    } else {
        // The summary call failed: the older messages are dropped so the
        // request still fits. Report it so the UI can tell the user that
        // earlier context was left out instead of silently forgetting it.
        progress(Progress::ContextCompacted {
            summarized: 0,
            dropped: older.len(),
            removed_tokens,
        });
    }
    out
}

/// Ask the model for a short conversation title derived from the first user
/// request, so the chat list shows a real topic instead of the raw first line.
/// Returns `Err` when the model is unavailable or answers nothing usable.
pub fn generate_title(config: &ModelConfig, user_text: &str) -> Result<String, String> {
    let excerpt: String = user_text.trim().chars().take(1200).collect();
    if excerpt.is_empty() {
        return Err(
            crate::ui::i18n::tr("没有可用的需求内容", "No request text to summarize").to_string(),
        );
    }
    let messages = vec![
        json!({
            "role": "system",
            "content": crate::ui::i18n::tr(
                "你负责为编程对话生成标题。根据用户的第一条需求，用不超过 12 个字概括主题（动宾短语，不要引号、书名号、句号或任何解释），只输出标题本身。",
                "You name coding conversations. Summarize the user's first request as a short title (at most 6 words, no quotes, punctuation or explanation); output the title only."
            ),
        }),
        json!({ "role": "user", "content": excerpt }),
    ];
    let reply = api::chat_completion(config, &messages, None)?;
    let title = crate::chat::sanitize_generated_title(&reply.content);
    if title.is_empty() {
        Err(crate::ui::i18n::tr(
            "模型没有返回可用的标题",
            "The model returned no usable title",
        )
        .to_string())
    } else {
        Ok(title)
    }
}

/// 把模型回复收成一条提交信息（单行主题）。
///
/// 模型常常会加上代码块围栏、引号、列表符号或者多写一行解释：这里只留第一行真正
/// 的提交信息，去掉这些包装，并截到 72 个字符以内（面板上的字数统计按 72 算）。
pub(crate) fn sanitize_commit_subject(raw: &str) -> String {
    fn is_mark(ch: char) -> bool {
        ch.is_whitespace()
            || matches!(
                ch,
                '"' | '\'' | '`' | '“' | '”' | '‘' | '’' | '「' | '」' | '《' | '》' | '*' | '#'
            )
    }
    let first = raw
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("```"))
        .unwrap_or("");
    let mut clean = first;
    for prefix in ["- ", "* ", "提交信息：", "提交信息:", "commit:", "Commit:"] {
        if let Some(rest) = clean.strip_prefix(prefix) {
            clean = rest.trim();
        }
    }
    // 形如「1. 」的编号也去掉。
    let digits: String = clean.chars().take_while(|ch| ch.is_ascii_digit()).collect();
    if !digits.is_empty() {
        if let Some(rest) = clean
            .strip_prefix(&digits)
            .and_then(|rest| rest.strip_prefix(". "))
        {
            clean = rest.trim();
        }
    }
    let clean = clean.trim_matches(is_mark).trim_end_matches(['。', '.']).trim();
    clean.chars().take(72).collect::<String>().trim().to_string()
}

/// 用模型为这批改动写一条提交信息。
///
/// `context` 是改动摘要（改动文件列表 + 差异文本，见
/// [`crate::app::git::commit_message_context`]）。模型不可用 / 没有可用改动 / 回
/// 答里没有可用的信息时返回 `Err`，调用方把错误原样提示出来。
pub fn generate_commit_message(config: &ModelConfig, context: &str) -> Result<String, String> {
    let excerpt: String = context.trim().chars().take(6000).collect();
    if excerpt.is_empty() {
        return Err(crate::ui::i18n::tr(
            "没有可用的改动内容",
            "No changes to summarize",
        )
        .to_string());
    }
    let messages = vec![
        json!({
            "role": "system",
            "content": crate::ui::i18n::tr(
                "你负责为 git 改动写提交信息。根据给出的改动文件与差异，用一行概括这次改动（conventional commit 风格，例如 feat: … / fix: … / chore: …，不超过 60 个字符），与改动内容同语言。只输出提交信息本身，不要引号、代码块、编号或任何解释。",
                "You write git commit messages. Summarize the given changes in one line (conventional commit style, e.g. feat: … / fix: … / chore: …, at most 60 characters, same language as the changes). Output the commit message only — no quotes, code fences, numbering or explanation."
            ),
        }),
        json!({ "role": "user", "content": excerpt }),
    ];
    let reply = api::chat_completion(config, &messages, None)?;
    let subject = sanitize_commit_subject(&reply.content);
    if subject.is_empty() {
        Err(crate::ui::i18n::tr(
            "模型没有返回可用的提交信息",
            "The model returned no usable commit message",
        )
        .to_string())
    } else {
        Ok(subject)
    }
}

/// 用模型为一次合并写「标题 + 正文」的提交信息。
///
/// `context` 是这次合并带进来的改动摘要（[`crate::app::git::merge_message_context`]）。
/// 返回的文本是多行的：第一行标题，空一行后是正文（模型只给了标题时就是那一行）。
/// 没有可用改动 / 模型不可用 / 回答里没有可用的信息时返回 `Err`。
pub fn generate_merge_commit_message(config: &ModelConfig, context: &str) -> Result<String, String> {
    let excerpt: String = context.trim().chars().take(6000).collect();
    if excerpt.is_empty() {
        return Err(crate::ui::i18n::tr(
            "没有可用的改动内容",
            "No changes to summarize",
        )
        .to_string());
    }
    let messages = vec![
        json!({
            "role": "system",
            "content": crate::ui::i18n::tr(
                "你负责为一次 git 合并写提交信息。根据给出的这次合并带进来的提交与改动，写两段：第一段是一行标题（conventional commit 风格，例如 feat: … / fix: … / chore: …，不超过 60 个字符）；空一行后是正文，用 2-4 条短句说明这次合并带进来了哪些改动。与改动内容同语言。只输出提交信息本身，不要引号、代码块、编号或任何解释。",
                "You write git merge commit messages. From the commits and diffs this merge brought in, write two parts: a one-line subject (conventional commit style, e.g. feat: … / fix: … / chore: …, at most 60 characters), then a blank line, then a body of 2-4 short sentences saying what the merge brought in. Same language as the changes. Output the commit message only — no quotes, code fences, numbering or explanation."
            ),
        }),
        json!({ "role": "user", "content": excerpt }),
    ];
    let reply = api::chat_completion(config, &messages, None)?;
    let message = sanitize_merge_message(&reply.content);
    if message.is_empty() {
        Err(crate::ui::i18n::tr(
            "模型没有返回可用的提交信息",
            "The model returned no usable commit message",
        )
        .to_string())
    } else {
        Ok(message)
    }
}

/// 合并提交信息的清洗：第一行是标题（走 [`sanitize_commit_subject`]，限长 72），
/// 空行之后是正文（去掉代码块围栏，最多 10 行）。只有标题时正文为空。
pub(crate) fn sanitize_merge_message(raw: &str) -> String {
    let subject = sanitize_commit_subject(raw);
    if subject.is_empty() {
        return String::new();
    }
    // 标题那一行（第一条非空、非代码块围栏的行）之后都算正文。
    let mut lines = raw
        .lines()
        .skip_while(|line| line.trim().is_empty() || line.trim_start().starts_with("```"))
        .skip(1)
        .map(str::trim_end)
        .filter(|line| !line.trim_start().starts_with("```"))
        .collect::<Vec<_>>();
    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }
    while lines.first().is_some_and(|line| line.trim().is_empty()) {
        lines.remove(0);
    }
    let body = lines.join("\n");
    let body = body.trim();
    // 模型偶尔会多写：正文只要前 10 行。
    let body: String = body.lines().take(10).collect::<Vec<_>>().join("\n");
    let body = body.trim();
    if body.is_empty() {
        subject
    } else {
        format!("{subject}\n\n{body}")
    }
}

pub fn run(
    config: &ModelConfig,
    target: &WorkspaceTarget,
    permission: PermissionMode,
    mode: ChatMode,
    messages: Vec<Value>,
) -> Result<AgentResult, String> {
    let cancel = AtomicBool::new(false);
    let progress = |_: Progress| {};
    run_with_progress(
        config,
        target,
        permission,
        mode,
        messages,
        &cancel,
        &progress,
    )
}

pub fn run_with_progress(
    config: &ModelConfig,
    target: &WorkspaceTarget,
    permission: PermissionMode,
    mode: ChatMode,
    messages: Vec<Value>,
    cancel: &AtomicBool,
    progress: &ProgressSink,
) -> Result<AgentResult, String> {
    run_with_live_permission(
        config,
        target,
        LivePermission::new(permission),
        mode,
        messages,
        cancel,
        progress,
    )
}

/// Like [`run_with_progress`], but the permission mode comes from a live
/// handle the UI can update while the turn is running.
#[allow(clippy::too_many_arguments)]
pub fn run_with_live_permission(
    config: &ModelConfig,
    target: &WorkspaceTarget,
    permission: LivePermission,
    mode: ChatMode,
    messages: Vec<Value>,
    cancel: &AtomicBool,
    progress: &ProgressSink,
) -> Result<AgentResult, String> {
    run_with_live_permission_scoped(
        "",
        config,
        target,
        permission,
        mode,
        messages,
        capture::CaptureContext::off(),
        None,
        cancel,
        progress,
    )
}

/// Like [`run_with_live_permission`], but keyed by a `scope` (the conversation
/// id) so file fingerprints recorded by earlier turns of the same conversation
/// still apply: an edit is refused when another conversation changed the file.
///
/// `allowed_tools` 是这条对话选的智能体档案的工具白名单（`None` / 空 = 默认工具集）：
/// 每一轮重建工具定义后按它过滤，模型看不到白名单以外的工具。
#[allow(clippy::too_many_arguments)]
pub fn run_with_live_permission_scoped(
    scope: &str,
    config: &ModelConfig,
    target: &WorkspaceTarget,
    permission: LivePermission,
    mode: ChatMode,
    messages: Vec<Value>,
    capture: capture::CaptureContext,
    allowed_tools: Option<Vec<String>>,
    cancel: &AtomicBool,
    progress: &ProgressSink,
) -> Result<AgentResult, String> {
    let tools = filter_tools(
        agent_tool_definitions(permission.get(), mode),
        allowed_tools.as_deref(),
    );
    let mut state = LoopState {
        messages,
        wrote_files: false,
        tools,
        permission,
        mode,
        tool_state: file_tools::ToolState::with_scope(scope),
        model_calls: 0,
        usage: api::Usage::default(),
        sub_agent: false,
        drafts: DraftWatch::start(target),
        capture,
        captures: Vec::new(),
        item_notices: Vec::new(),
        allowed_tools,
    };
    run_loop(config, target, &mut state, cancel, progress)
}

/// Run one 团队协作 member: a read-only sub-agent loop of its own, keyed by its
/// own scope so its reads never stand in for the lead agent's read-before-write
/// discipline. Used by [`team::run_members`], which calls it on a thread per
/// member.
pub(crate) fn run_sub_agent(
    scope: &str,
    config: &ModelConfig,
    target: &WorkspaceTarget,
    messages: Vec<Value>,
    cancel: &AtomicBool,
    progress: &ProgressSink,
) -> Result<AgentResult, String> {
    let tools = sub_agent_tool_definitions();
    let mut state = LoopState {
        messages,
        wrote_files: false,
        tools,
        // ReadOnly + Ask: even if the model asks for a write tool it is refused
        // by the loop, and no write tool is offered in the first place.
        permission: LivePermission::new(PermissionMode::ReadOnly),
        mode: ChatMode::Ask,
        tool_state: file_tools::ToolState::with_scope(scope),
        model_calls: 0,
        usage: api::Usage::default(),
        sub_agent: true,
        // 只读成员不参与设计稿规则（也写不了东西）。
        drafts: DraftWatch::off(),
        // 只读成员也不沉淀项目能力（它没有沉淀工具）。
        capture: capture::CaptureContext::off(),
        captures: Vec::new(),
        item_notices: Vec::new(),
        allowed_tools: None,
    };
    run_loop(config, target, &mut state, cancel, progress)
}

/// What to do with a batch of tool calls that were waiting for confirmation.
#[derive(Clone, Debug)]
pub enum PendingDecision {
    /// The user approved: run every pending call.
    Allow,
    /// The user denied, optionally with feedback: report it to the model.
    Deny(Option<String>),
    /// Re-evaluate against the current permission mode: run the calls that no
    /// longer need confirmation and keep the rest pending.
    Recheck,
}

/// What to do with one pending call under the current permission mode.
enum PendingAction {
    /// Execute it now: the mode no longer requires confirmation.
    Execute,
    /// Still needs the user's answer.
    KeepPending,
    /// The mode forbids it, so tell the model instead of asking again.
    Forbid(String),
}

fn pending_action(call: &ToolCall, permission: PermissionMode, target: &WorkspaceTarget) -> PendingAction {
    let is_command = call.name == "run_command";
    match permission {
        PermissionMode::FullAccess => PendingAction::Execute,
        PermissionMode::AutoEdit => {
            if is_command
                && command_tools::command_arguments_need_confirmation_in(
                    PermissionMode::AutoEdit,
                    &call.arguments,
                    target.local_path(),
                )
            {
                PendingAction::KeepPending
            } else {
                PendingAction::Execute
            }
        }
        PermissionMode::Ask => PendingAction::KeepPending,
        PermissionMode::ReadOnly => PendingAction::Forbid(if is_command {
            crate::ui::i18n::tr(
                "Error: 当前权限或模式不允许执行命令",
                "Error: current permission or mode does not allow running commands",
            )
            .to_string()
        } else {
            crate::ui::i18n::tr(
                "Error: 当前权限或模式不允许修改文件",
                "Error: current permission or mode does not allow modifying files",
            )
            .to_string()
        }),
    }
}

/// Execute one tool call that was previously queued for confirmation.
fn run_pending_call(
    target: &WorkspaceTarget,
    call: &ToolCall,
    cancel: &AtomicBool,
    wrote_files: &mut bool,
    progress: &ProgressSink,
    scope: &str,
) -> Result<String, String> {
    // A queued call runs the same way as a direct one, so it also shows up in
    // the live timeline (with streamed output for `run_command`).
    let detail = tool_detail(call);
    progress(Progress::RunningTool {
        name: call.name.clone(),
        detail: detail.clone(),
        category: tool_category(call),
    });
    let mut trace = crate::chat::ToolTrace::new(call.name.clone(), detail)
        .with_kind(crate::chat::ToolTrace::kind_for_tool(&call.name));
    let mut preview_override: Option<String> = None;
    // Same conversation scope as the turn that queued the call, so the
    // fingerprints recorded before the confirmation still apply.
    let mut tool_state = file_tools::ToolState::with_scope(scope);
    let outcome = if call.name == "edit_file" {
        match file_tools::edit_file_detailed_in(target, &call.arguments, &mut tool_state) {
            Ok(edit) => {
                *wrote_files = true;
                trace.target = edit.path.clone();
                trace.added = edit.added;
                trace.removed = edit.removed;
                // Show the actual change (unified-diff style) in the panel.
                if !edit.diff.is_empty() {
                    preview_override = Some(edit.diff);
                }
                Ok(edit.note)
            }
            Err(err) => {
                trace.failed = true;
                Ok(format!("Error: {err}"))
            }
        }
    } else if call.name == "run_command" {
        if let Ok(args) = command_tools::parse_command_args(&call.arguments) {
            trace.target = args.command;
        }
        let mut stream = |event: command_tools::CommandEvent| {
            progress(command_event_progress(event));
        };
        match command_tools::run_command_streaming(
            target,
            &call.arguments,
            cancel,
            Some(&mut stream),
            scope,
        ) {
            Ok(command_result) => {
                *wrote_files = true;
                Ok(command_result)
            }
            Err(err) if err == api::REQUEST_CANCELLED => return Err(cancelled_err()),
            Err(err) => {
                trace.failed = true;
                Ok(format!("Error: {err}"))
            }
        }
    } else {
        Ok(match file_tools::write_file_tool(target, &call.arguments, &mut tool_state) {
            Ok(write) => {
                *wrote_files = true;
                trace.target = write.path.clone();
                trace.added = write.added;
                trace.removed = write.removed;
                write.note
            }
            Err(err) => {
                trace.failed = true;
                format!("Error: {err}")
            }
        })
    };
    if let Ok(result) = &outcome {
        trace.preview = preview_override.unwrap_or_else(|| make_preview(result));
    }
    progress(Progress::ToolDone { trace });
    outcome
}

fn denial_message(name: &str, note: Option<&str>) -> String {
    if let Some(note) = note.map(str::trim).filter(|n| !n.is_empty()) {
        if name == "run_command" {
            crate::trf!(
                "用户拒绝执行该命令，并补充要求：{note}",
                "The user denied running this command with feedback: {note}"
            )
        } else {
            crate::trf!(
                "用户拒绝了本次文件修改，并补充要求：{note}",
                "The user denied this file modification with feedback: {note}"
            )
        }
    } else if name == "run_command" {
        crate::ui::i18n::tr(
            "用户拒绝执行该命令",
            "The user denied running this command",
        )
        .to_string()
    } else {
        crate::ui::i18n::tr(
            "用户拒绝了本次文件修改",
            "The user denied this file modification",
        )
        .to_string()
    }
}

/// Continue after the user answered a pending write confirmation. When
/// `allow` is true the queued files are written; otherwise the model is told
/// the write was denied (optionally with the user's custom feedback).
pub fn continue_after_write(
    config: &ModelConfig,
    target: &WorkspaceTarget,
    permission: PermissionMode,
    mode: ChatMode,
    pending: PendingWrite,
    allow: bool,
    note: Option<&str>,
) -> Result<AgentResult, String> {
    let cancel = AtomicBool::new(false);
    let progress = |_: Progress| {};
    let decision = if allow {
        PendingDecision::Allow
    } else {
        PendingDecision::Deny(note.map(str::to_string))
    };
    continue_after_write_with_live_permission(
        config,
        target,
        LivePermission::new(permission),
        mode,
        pending,
        decision,
        &cancel,
        &progress,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn continue_after_write_with_progress(
    config: &ModelConfig,
    target: &WorkspaceTarget,
    permission: PermissionMode,
    mode: ChatMode,
    pending: PendingWrite,
    allow: bool,
    note: Option<&str>,
    cancel: &AtomicBool,
    progress: &ProgressSink,
) -> Result<AgentResult, String> {
    let decision = if allow {
        PendingDecision::Allow
    } else {
        PendingDecision::Deny(note.map(str::to_string))
    };
    continue_after_write_with_live_permission(
        config,
        target,
        LivePermission::new(permission),
        mode,
        pending,
        decision,
        cancel,
        progress,
    )
}

/// Continue after a confirmation with a live permission handle. Under
/// [`PendingDecision::Recheck`] the queued calls are re-evaluated against the
/// current mode: the ones that no longer need confirmation run right away and
/// the rest stay pending, so switching to "auto edit" while a card is showing
/// takes effect immediately.
#[allow(clippy::too_many_arguments)]
pub fn continue_after_write_with_live_permission(
    config: &ModelConfig,
    target: &WorkspaceTarget,
    permission: LivePermission,
    mode: ChatMode,
    pending: PendingWrite,
    decision: PendingDecision,
    cancel: &AtomicBool,
    progress: &ProgressSink,
) -> Result<AgentResult, String> {
    continue_after_write_with_live_permission_scoped(
        "",
        config,
        target,
        permission,
        mode,
        pending,
        decision,
        capture::CaptureContext::off(),
        None,
        cancel,
        progress,
    )
}

/// Like [`continue_after_write_with_live_permission`], keyed by the
/// conversation `scope` so the fingerprints recorded before the confirmation
/// still guard the writes applied now.
#[allow(clippy::too_many_arguments)]
pub fn continue_after_write_with_live_permission_scoped(
    scope: &str,
    config: &ModelConfig,
    target: &WorkspaceTarget,
    permission: LivePermission,
    mode: ChatMode,
    pending: PendingWrite,
    decision: PendingDecision,
    capture: capture::CaptureContext,
    allowed_tools: Option<Vec<String>>,
    cancel: &AtomicBool,
    progress: &ProgressSink,
) -> Result<AgentResult, String> {
    if is_cancelled(cancel) {
        return Err(cancelled_err());
    }
    let PendingWrite {
        calls,
        messages: pending_messages,
        model_calls,
        usage,
    } = pending;
    let mut messages = pending_messages;
    let mut wrote_files = false;
    let mut still_pending: Vec<ToolCall> = Vec::new();
    for call in &calls {
        let result = match &decision {
            PendingDecision::Allow => {
                run_pending_call(target, call, cancel, &mut wrote_files, progress, scope)?
            }
            PendingDecision::Deny(note) => denial_message(&call.name, note.as_deref()),
            PendingDecision::Recheck => match pending_action(call, permission.get(), target) {
                PendingAction::Execute => {
                    run_pending_call(target, call, cancel, &mut wrote_files, progress, scope)?
                }
                PendingAction::Forbid(reason) => reason,
                PendingAction::KeepPending => {
                    still_pending.push(call.clone());
                    continue;
                }
            },
        };
        messages.push(tool_message(call, result));
    }
    if !still_pending.is_empty() {
        return Ok(AgentResult {
            text: String::new(),
            reasoning: String::new(),
            messages: messages.clone(),
            pending_write: Some(PendingWrite {
                calls: still_pending,
                messages,
                model_calls,
                usage: usage.clone(),
            }),
            pending_question: None,
            wrote_files,
            model_calls,
            usage,
            speaker: None,
            group_messages: Vec::new(),
            captures: Vec::new(),
            item_notices: Vec::new(),
        });
    }
    let tools = filter_tools(
        agent_tool_definitions(permission.get(), mode),
        allowed_tools.as_deref(),
    );
    let mut state = LoopState {
        messages,
        wrote_files,
        tools,
        permission,
        mode,
        tool_state: file_tools::ToolState::with_scope(scope),
        model_calls,
        usage,
        sub_agent: false,
        drafts: DraftWatch::start(target),
        capture,
        captures: Vec::new(),
        item_notices: Vec::new(),
        allowed_tools,
    };
    run_loop(config, target, &mut state, cancel, progress)
}

/// Continue a turn after the user answered a model-requested requirement
/// confirmation: append the answer as the tool result of `request_confirmation`
/// and let the model carry on with the task.
#[allow(clippy::too_many_arguments)]
pub fn continue_after_question_with_live_permission(
    config: &ModelConfig,
    target: &WorkspaceTarget,
    permission: LivePermission,
    mode: ChatMode,
    pending: PendingQuestion,
    answer: &str,
    cancel: &AtomicBool,
    progress: &ProgressSink,
) -> Result<AgentResult, String> {
    continue_after_question_with_live_permission_scoped(
        "",
        config,
        target,
        permission,
        mode,
        pending,
        answer,
        capture::CaptureContext::off(),
        None,
        cancel,
        progress,
    )
}

/// Like [`continue_after_question_with_live_permission`], keyed by the
/// conversation `scope` so file fingerprints survive the confirmation pause.
#[allow(clippy::too_many_arguments)]
pub fn continue_after_question_with_live_permission_scoped(
    scope: &str,
    config: &ModelConfig,
    target: &WorkspaceTarget,
    permission: LivePermission,
    mode: ChatMode,
    pending: PendingQuestion,
    answer: &str,
    capture: capture::CaptureContext,
    allowed_tools: Option<Vec<String>>,
    cancel: &AtomicBool,
    progress: &ProgressSink,
) -> Result<AgentResult, String> {
    if is_cancelled(cancel) {
        return Err(cancelled_err());
    }
    let PendingQuestion {
        call,
        messages: pending_messages,
        model_calls,
        usage,
        ..
    } = pending;
    let mut messages = pending_messages;
    let content = crate::trf!(
        "用户对需求确认的回答：{answer}",
        "User's answer to the requirement confirmation: {answer}",
        answer = answer.trim()
    );
    messages.push(tool_message(&call, content));
    let tools = filter_tools(
        agent_tool_definitions(permission.get(), mode),
        allowed_tools.as_deref(),
    );
    let mut state = LoopState {
        messages,
        wrote_files: false,
        tools,
        permission,
        mode,
        tool_state: file_tools::ToolState::with_scope(scope),
        model_calls,
        usage,
        sub_agent: false,
        drafts: DraftWatch::start(target),
        capture,
        captures: Vec::new(),
        item_notices: Vec::new(),
        allowed_tools,
    };
    run_loop(config, target, &mut state, cancel, progress)
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    use super::*;

    fn read_request(stream: &mut std::net::TcpStream) -> String {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let mut header_end = None;
        let mut content_length = 0usize;
        loop {
            let n = stream.read(&mut chunk).unwrap_or(0);
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            if header_end.is_none() {
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    header_end = Some(pos + 4);
                    let headers = String::from_utf8_lossy(&buf[..pos]);
                    for line in headers.lines() {
                        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                            content_length = value.trim().parse().unwrap_or(0);
                        }
                    }
                }
            }
            if let Some(end) = header_end {
                if buf.len() >= end + content_length {
                    break;
                }
            }
        }
        String::from_utf8_lossy(&buf).to_string()
    }

    #[test]
    fn asks_before_writing_then_continues_with_tool_results() {
        let dir = std::env::temp_dir().join(format!(
            "aiapp-agent-test-{}-{}",
            std::process::id(),
            crate::chat::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "old").unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let replies = [
                r#"{"choices":[{"message":{"role":"assistant","content":"","tool_calls":[{"id":"c1","type":"function","function":{"name":"read_file","arguments":"{\"path\":\"a.txt\"}"}},{"id":"c2","type":"function","function":{"name":"write_file","arguments":"{\"path\":\"a.txt\",\"content\":\"new\"}"}}]}}]}"#,
                r#"{"choices":[{"message":{"role":"assistant","content":"done"}}]}"#,
            ];
            let mut bodies = Vec::new();
            for reply in replies {
                let (mut stream, _) = listener.accept().unwrap();
                let request = read_request(&mut stream);
                bodies.push(request);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    reply.len(),
                    reply
                );
                stream.write_all(response.as_bytes()).unwrap();
            }
            bodies
        });

        let config = ModelConfig {
            id: "test".into(),
            base_url: format!("http://{addr}/v1"),
            api_key: String::new(),
            model: "test-model".into(),
            ..ModelConfig::default()
        };
        let messages = vec![
            json!({"role": "system", "content": "test"}),
            json!({"role": "user", "content": "modify a.txt"}),
        ];
        let first = run(&config, &WorkspaceTarget::local(dir.clone()), PermissionMode::Ask, ChatMode::Edit, messages).unwrap();
        let pending = first.pending_write.expect("write should wait for confirmation");
        assert_eq!(pending.calls.len(), 1);
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "old");

        let done = continue_after_write(
            &config,
            &WorkspaceTarget::local(dir.clone()),
            PermissionMode::Ask,
            ChatMode::Edit,
            pending,
            true,
            None,
        )
        .unwrap();
        assert!(done.pending_write.is_none());
        assert!(done.wrote_files);
        assert_eq!(done.text, "done");
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "new");

        let bodies = server.join().unwrap();
        assert!(bodies[0].contains("tools"));
        assert!(bodies[1].contains("a.txt"));
        assert!(bodies[1].contains("role"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn asks_requirement_confirmation_and_continues_with_the_answer() {
        let dir = std::env::temp_dir().join(format!(
            "aiapp-agent-confirm-test-{}-{}",
            std::process::id(),
            crate::chat::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let replies = [
                r#"{"choices":[{"message":{"role":"assistant","content":"","tool_calls":[{"id":"c1","type":"function","function":{"name":"request_confirmation","arguments":"{\"question\":\"要改哪个页面？\",\"options\":[\"列表页\",\"详情页\"]}"}}]}}]}"#,
                r#"{"choices":[{"message":{"role":"assistant","content":"done"}}]}"#,
            ];
            let mut bodies = Vec::new();
            for reply in replies {
                let (mut stream, _) = listener.accept().unwrap();
                let request = read_request(&mut stream);
                bodies.push(request);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    reply.len(),
                    reply
                );
                stream.write_all(response.as_bytes()).unwrap();
            }
            bodies
        });

        let config = ModelConfig {
            id: "test".into(),
            base_url: format!("http://{addr}/v1"),
            api_key: String::new(),
            model: "test-model".into(),
            ..ModelConfig::default()
        };
        let messages = vec![
            json!({"role": "system", "content": "test"}),
            json!({"role": "user", "content": "改一下页面"}),
        ];
        let first = run(&config, &WorkspaceTarget::local(dir.clone()), PermissionMode::AutoEdit, ChatMode::Edit, messages).unwrap();
        assert!(first.pending_write.is_none());
        let pending = first
            .pending_question
            .expect("model-requested confirmation should be pending");
        assert_eq!(pending.question, "要改哪个页面？");
        assert_eq!(pending.options, vec!["列表页", "详情页"]);

        let cancel = AtomicBool::new(false);
        let progress = |_: Progress| {};
        let done = continue_after_question_with_live_permission(
            &config,
            &WorkspaceTarget::local(dir.clone()),
            LivePermission::new(PermissionMode::AutoEdit),
            ChatMode::Edit,
            pending,
            "列表页",
            &cancel,
            &progress,
        )
        .unwrap();
        assert!(done.pending_question.is_none());
        assert!(done.pending_write.is_none());
        assert_eq!(done.text, "done");

        let bodies = server.join().unwrap();
        assert!(bodies[0].contains("request_confirmation"));
        assert!(bodies[1].contains("列表页"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn stops_when_model_repeats_the_same_tool_call() {
        let dir = std::env::temp_dir().join(format!(
            "aiapp-agent-repeat-test-{}-{}",
            std::process::id(),
            crate::chat::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "hello").unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let reply = r#"{"choices":[{"message":{"role":"assistant","content":"","tool_calls":[{"id":"c1","type":"function","function":{"name":"read_file","arguments":"{\"path\":\"a.txt\"}"}}]}}]}"#;
            let mut count = 0usize;
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let _ = read_request(&mut stream);
                count += 1;
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    reply.len(),
                    reply
                );
                stream.write_all(response.as_bytes()).unwrap();
            }
            count
        });

        let config = ModelConfig {
            id: "test".into(),
            base_url: format!("http://{addr}/v1"),
            api_key: String::new(),
            model: "test-model".into(),
            ..ModelConfig::default()
        };
        let messages = vec![
            json!({"role": "system", "content": "test"}),
            json!({"role": "user", "content": "read a.txt"}),
        ];
        let cancel = AtomicBool::new(false);
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen_for_progress = seen.clone();
        let progress = move |event: Progress| {
            seen_for_progress
                .lock()
                .unwrap()
                .push(format!("{event:?}"));
        };
        let first = run_with_progress(
            &config,
            &WorkspaceTarget::local(dir.clone()),
            PermissionMode::ReadOnly,
            ChatMode::Ask,
            messages,
            &cancel,
            &progress,
        )
        .unwrap();
        assert!(first.pending_write.is_none());
        assert!(first.text.contains("a.txt") || first.text.contains("重复"));
        let seen = seen.lock().unwrap();
        assert!(seen.iter().any(|event| event.contains("CallingModel")));
        assert!(seen.iter().any(|event| event.contains("RunningTool")));
        assert_eq!(server.join().unwrap(), 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn handles_more_than_eight_tool_rounds() {
        let dir = std::env::temp_dir().join(format!(
            "aiapp-agent-many-rounds-test-{}-{}",
            std::process::id(),
            crate::chat::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..10 {
            std::fs::write(dir.join(format!("f{i}.txt")), format!("content {i}")).unwrap();
        }

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for i in 0..10 {
                let reply = format!(
                    r#"{{"choices":[{{"message":{{"role":"assistant","content":"","tool_calls":[{{"id":"c{i}","type":"function","function":{{"name":"read_file","arguments":"{{\"path\":\"f{i}.txt\"}}"}}}}]}}}}]}}"#
                );
                let (mut stream, _) = listener.accept().unwrap();
                let _ = read_request(&mut stream);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    reply.len(),
                    reply
                );
                stream.write_all(response.as_bytes()).unwrap();
            }
            let final_reply = r#"{"choices":[{"message":{"role":"assistant","content":"all read"}}]}"#;
            let (mut stream, _) = listener.accept().unwrap();
            let _ = read_request(&mut stream);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                final_reply.len(),
                final_reply
            );
            stream.write_all(response.as_bytes()).unwrap();
        });

        let config = ModelConfig {
            id: "test".into(),
            base_url: format!("http://{addr}/v1"),
            api_key: String::new(),
            model: "test-model".into(),
            ..ModelConfig::default()
        };
        let messages = vec![
            json!({"role": "system", "content": "test"}),
            json!({"role": "user", "content": "read all files"}),
        ];
        let cancel = AtomicBool::new(false);
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen_for_progress = seen.clone();
        let progress = move |event: Progress| {
            seen_for_progress
                .lock()
                .unwrap()
                .push(format!("{event:?}"));
        };
        let result = run_with_progress(
            &config,
            &WorkspaceTarget::local(dir.clone()),
            PermissionMode::ReadOnly,
            ChatMode::Ask,
            messages,
            &cancel,
            &progress,
        )
        .unwrap();
        assert_eq!(result.text, "all read");
        let seen = seen.lock().unwrap();
        assert!(seen
            .iter()
            .any(|event| event.contains("CallingModel { round: 10")));
        assert!(seen
            .iter()
            .any(|event| event.contains("ToolDone") && event.contains("content 0")));
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn streams_sse_content_and_reasoning_deltas() {
        let dir = std::env::temp_dir().join(format!(
            "aiapp-agent-stream-test-{}-{}",
            std::process::id(),
            crate::chat::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let request = read_request(&mut stream);
            let chunks = [
                "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"先想\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"一下\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"你好\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"世界\"}}]}\n\n",
                "data: [DONE]\n\n",
            ];
            let mut body = String::new();
            for chunk in chunks {
                body.push_str(chunk);
            }
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{}",
                body
            );
            stream.write_all(response.as_bytes()).unwrap();
            request
        });

        let config = ModelConfig {
            id: "test".into(),
            base_url: format!("http://{addr}/v1"),
            api_key: String::new(),
            model: "test-model".into(),
            ..ModelConfig::default()
        };
        let messages = vec![json!({"role": "user", "content": "hi"})];
        let cancel = AtomicBool::new(false);
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen_for_progress = seen.clone();
        let progress = move |event: Progress| {
            seen_for_progress
                .lock()
                .unwrap()
                .push(format!("{event:?}"));
        };
        let result = run_with_progress(
            &config,
            &WorkspaceTarget::local(dir.clone()),
            PermissionMode::ReadOnly,
            ChatMode::Ask,
            messages,
            &cancel,
            &progress,
        )
        .unwrap();
        assert_eq!(result.text, "你好世界");
        assert_eq!(result.reasoning, "先想一下");
        let seen = seen.lock().unwrap();
        assert!(seen.iter().any(|event| event.contains("ContentDelta")));
        assert!(seen.iter().any(|event| event.contains("ReasoningDelta")));
        let request = server.join().unwrap();
        assert!(request.contains("\"stream\":true"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn cancellation_stops_inflight_model_request() {
        let dir = std::env::temp_dir().join(format!(
            "aiapp-agent-cancel-test-{}-{}",
            std::process::id(),
            crate::chat::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = read_request(&mut stream);
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(200)));
            let mut buf = [0u8; 64];
            for _ in 0..30 {
                match stream.read(&mut buf) {
                    Ok(0) => break,
                    Ok(_) => continue,
                    Err(_) => continue,
                }
            }
        });

        let config = ModelConfig {
            id: "test".into(),
            base_url: format!("http://{addr}/v1"),
            api_key: String::new(),
            model: "test-model".into(),
            ..ModelConfig::default()
        };
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let cancel_for_thread = cancel.clone();
        let dir_for_thread = dir.clone();
        let handle = std::thread::spawn(move || {
            let messages = vec![json!({"role": "user", "content": "hi"})];
            let progress = |_: Progress| {};
            let target = WorkspaceTarget::local(dir_for_thread);
            run_with_progress(
                &config,
                &target,
                PermissionMode::ReadOnly,
                ChatMode::Ask,
                messages,
                &cancel_for_thread,
                &progress,
            )
        });
        std::thread::sleep(std::time::Duration::from_millis(150));
        let started = std::time::Instant::now();
        cancel.store(true, Ordering::SeqCst);
        let result = handle.join().unwrap();
        match result {
            Err(err) => assert_eq!(err, crate::model::api::REQUEST_CANCELLED),
            Ok(_) => panic!("request should have been cancelled"),
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        let _ = server.join();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn edits_file_with_edit_tool_after_confirmation() {
        let dir = std::env::temp_dir().join(format!(
            "aiapp-agent-edit-test-{}-{}",
            std::process::id(),
            crate::chat::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "old value").unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let replies = [
                r#"{"choices":[{"message":{"role":"assistant","content":"","tool_calls":[{"id":"e1","type":"function","function":{"name":"edit_file","arguments":"{\"path\":\"a.txt\",\"old_text\":\"old\",\"new_text\":\"new\"}"}}]}}]}"#,
                r#"{"choices":[{"message":{"role":"assistant","content":"edited"}}]}"#,
            ];
            let mut bodies = Vec::new();
            for reply in replies {
                let (mut stream, _) = listener.accept().unwrap();
                let request = read_request(&mut stream);
                bodies.push(request);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    reply.len(),
                    reply
                );
                stream.write_all(response.as_bytes()).unwrap();
            }
            bodies
        });

        let config = ModelConfig {
            id: "test".into(),
            base_url: format!("http://{addr}/v1"),
            api_key: String::new(),
            model: "test-model".into(),
            ..ModelConfig::default()
        };
        let messages = vec![
            json!({"role": "system", "content": "test"}),
            json!({"role": "user", "content": "edit a.txt"}),
        ];
        let first = run(&config, &WorkspaceTarget::local(dir.clone()), PermissionMode::Ask, ChatMode::Edit, messages).unwrap();
        let pending = first.pending_write.expect("edit should wait for confirmation");
        assert_eq!(pending.calls.len(), 1);
        assert_eq!(pending.calls[0].name, "edit_file");
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "old value");

        let done = continue_after_write(
            &config,
            &WorkspaceTarget::local(dir.clone()),
            PermissionMode::Ask,
            ChatMode::Edit,
            pending,
            true,
            None,
        )
        .unwrap();
        assert_eq!(done.text, "edited");
        assert!(done.wrote_files);
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "new value");

        let bodies = server.join().unwrap();
        assert!(bodies[0].contains("edit_file"));
        assert!(bodies[1].contains("a.txt"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn rejects_short_write_to_large_unread_file() {
        let dir = std::env::temp_dir().join(format!(
            "aiapp-agent-guard-test-{}-{}",
            std::process::id(),
            crate::chat::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut original = String::new();
        for i in 0..2000 {
            original.push_str(&format!("line {i:04} 0123456789abcdefghij\n"));
        }
        assert!(original.chars().count() > file_tools::MAX_READ_CHARS);
        std::fs::write(dir.join("big.txt"), &original).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let replies = [
                r#"{"choices":[{"message":{"role":"assistant","content":"","tool_calls":[{"id":"w1","type":"function","function":{"name":"write_file","arguments":"{\"path\":\"big.txt\",\"content\":\"short\"}"}}]}}]}"#,
                r#"{"choices":[{"message":{"role":"assistant","content":"blocked"}}]}"#,
            ];
            let mut bodies = Vec::new();
            for reply in replies {
                let (mut stream, _) = listener.accept().unwrap();
                let request = read_request(&mut stream);
                bodies.push(request);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    reply.len(),
                    reply
                );
                stream.write_all(response.as_bytes()).unwrap();
            }
            bodies
        });

        let config = ModelConfig {
            id: "test".into(),
            base_url: format!("http://{addr}/v1"),
            api_key: String::new(),
            model: "test-model".into(),
            ..ModelConfig::default()
        };
        let messages = vec![
            json!({"role": "system", "content": "test"}),
            json!({"role": "user", "content": "overwrite big.txt"}),
        ];
        let result = run(
            &config,
            &WorkspaceTarget::local(dir.clone()),
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            messages,
        )
        .unwrap();
        assert_eq!(result.text, "blocked");
        assert!(!result.wrote_files);
        assert_eq!(std::fs::read_to_string(dir.join("big.txt")).unwrap(), original);
        let bodies = server.join().unwrap();
        assert!(bodies[1].contains("write_file"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn runs_command_automatically_in_full_access() {
        let dir = std::env::temp_dir().join(format!(
            "aiapp-agent-cmd-auto-test-{}-{}",
            std::process::id(),
            crate::chat::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let replies = [
                r#"{"choices":[{"message":{"role":"assistant","content":"","tool_calls":[{"id":"r1","type":"function","function":{"name":"run_command","arguments":"{\"command\":\"echo agent-cmd-ok\"}"}}]}}]}"#,
                r#"{"choices":[{"message":{"role":"assistant","content":"done"}}]}"#,
            ];
            let mut bodies = Vec::new();
            for reply in replies {
                let (mut stream, _) = listener.accept().unwrap();
                let request = read_request(&mut stream);
                bodies.push(request);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    reply.len(),
                    reply
                );
                stream.write_all(response.as_bytes()).unwrap();
            }
            bodies
        });

        let config = ModelConfig {
            id: "test".into(),
            base_url: format!("http://{addr}/v1"),
            api_key: String::new(),
            model: "test-model".into(),
            ..ModelConfig::default()
        };
        let messages = vec![
            json!({"role": "system", "content": "test"}),
            json!({"role": "user", "content": "run check"}),
        ];
        let result = run(
            &config,
            &WorkspaceTarget::local(dir.clone()),
            PermissionMode::FullAccess,
            ChatMode::Edit,
            messages,
        )
        .unwrap();
        assert_eq!(result.text, "done");
        assert!(result.wrote_files);
        let bodies = server.join().unwrap();
        assert!(bodies[0].contains("run_command"));
        assert!(bodies[1].contains("agent-cmd-ok"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn auto_edit_runs_ls_without_confirmation() {
        let dir = std::env::temp_dir().join(format!(
            "aiapp-agent-cmd-safe-test-{}-{}",
            std::process::id(),
            crate::chat::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("marker.txt"), "hi").unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let replies = [
                r#"{"choices":[{"message":{"role":"assistant","content":"","tool_calls":[{"id":"r1","type":"function","function":{"name":"run_command","arguments":"{\"command\":\"ls\"}"}}]}}]}"#,
                r#"{"choices":[{"message":{"role":"assistant","content":"listed"}}]}"#,
            ];
            let mut bodies = Vec::new();
            for reply in replies {
                let (mut stream, _) = listener.accept().unwrap();
                let request = read_request(&mut stream);
                bodies.push(request);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    reply.len(),
                    reply
                );
                stream.write_all(response.as_bytes()).unwrap();
            }
            bodies
        });

        let config = ModelConfig {
            id: "test".into(),
            base_url: format!("http://{addr}/v1"),
            api_key: String::new(),
            model: "test-model".into(),
            ..ModelConfig::default()
        };
        let messages = vec![
            json!({"role": "system", "content": "test"}),
            json!({"role": "user", "content": "list files"}),
        ];
        let result = run(
            &config,
            &WorkspaceTarget::local(dir.clone()),
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            messages,
        )
        .unwrap();
        assert!(
            result.pending_write.is_none(),
            "`ls` must run without confirmation under AutoEdit"
        );
        assert_eq!(result.text, "listed");
        let bodies = server.join().unwrap();
        assert!(bodies[0].contains("run_command"));
        assert!(bodies[1].contains("marker.txt"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn auto_edit_confirms_risky_command_before_running() {
        let dir = std::env::temp_dir().join(format!(
            "aiapp-agent-cmd-confirm-test-{}-{}",
            std::process::id(),
            crate::chat::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let replies = [
                r#"{"choices":[{"message":{"role":"assistant","content":"","tool_calls":[{"id":"r1","type":"function","function":{"name":"run_command","arguments":"{\"command\":\"rm -f marker.txt && printf ran > marker.txt\"}"}}]}}]}"#,
                r#"{"choices":[{"message":{"role":"assistant","content":"ran"}}]}"#,
            ];
            let mut bodies = Vec::new();
            for reply in replies {
                let (mut stream, _) = listener.accept().unwrap();
                let request = read_request(&mut stream);
                bodies.push(request);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    reply.len(),
                    reply
                );
                stream.write_all(response.as_bytes()).unwrap();
            }
            bodies
        });

        let config = ModelConfig {
            id: "test".into(),
            base_url: format!("http://{addr}/v1"),
            api_key: String::new(),
            model: "test-model".into(),
            ..ModelConfig::default()
        };
        let messages = vec![
            json!({"role": "system", "content": "test"}),
            json!({"role": "user", "content": "write marker"}),
        ];
        let first = run(
            &config,
            &WorkspaceTarget::local(dir.clone()),
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            messages,
        )
        .unwrap();
        let pending = first.pending_write.expect("command should wait for confirmation");
        assert_eq!(pending.calls.len(), 1);
        assert_eq!(pending.calls[0].name, "run_command");
        assert!(!dir.join("marker.txt").exists());

        let done = continue_after_write(
            &config,
            &WorkspaceTarget::local(dir.clone()),
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            pending,
            true,
            None,
        )
        .unwrap();
        assert_eq!(done.text, "ran");
        assert!(done.wrote_files);
        assert_eq!(std::fs::read_to_string(dir.join("marker.txt")).unwrap(), "ran");
        let bodies = server.join().unwrap();
        assert!(bodies[0].contains("run_command"));
        assert!(bodies[1].contains("marker.txt") || bodies[1].contains("exit 0"));
        let _ = std::fs::remove_dir_all(dir);
    }
    /// Serve a fixed list of JSON replies over HTTP, returning the request
    /// bodies that were received. `on_request` runs after a request was read
    /// and before its reply is sent, which is how a mid-turn UI action is
    /// simulated.
    fn serve_replies(
        listener: TcpListener,
        replies: Vec<String>,
        on_request: impl Fn(usize) + Send + 'static,
    ) -> std::thread::JoinHandle<Vec<String>> {
        std::thread::spawn(move || {
            let mut bodies = Vec::new();
            for (index, reply) in replies.into_iter().enumerate() {
                let (mut stream, _) = listener.accept().unwrap();
                let request = read_request(&mut stream);
                bodies.push(request);
                on_request(index);
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    reply.len(),
                    reply
                );
                stream.write_all(response.as_bytes()).unwrap();
            }
            bodies
        })
    }

    fn test_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aiapp-agent-{tag}-{}-{}",
            std::process::id(),
            crate::chat::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn test_config(addr: std::net::SocketAddr) -> ModelConfig {
        ModelConfig {
            id: "test".into(),
            base_url: format!("http://{addr}/v1"),
            api_key: String::new(),
            model: "test-model".into(),
            ..ModelConfig::default()
        }
    }

    const WRITE_REPLY: &str = r#"{"choices":[{"message":{"role":"assistant","content":"","tool_calls":[{"id":"c1","type":"function","function":{"name":"write_file","arguments":"{\"path\":\"a.txt\",\"content\":\"new\"}"}}]}}]}"#;
    const DONE_REPLY: &str = r#"{"choices":[{"message":{"role":"assistant","content":"done"}}]}"#;

    #[test]
    fn permission_switch_applies_to_the_running_turn() {
        let dir = test_dir("live-permission");
        std::fs::write(dir.join("a.txt"), "old").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let live = LivePermission::new(PermissionMode::Ask);
        // The user switches to "auto edit" while the model is still answering.
        let live_for_server = live.clone();
        let server = serve_replies(
            listener,
            vec![WRITE_REPLY.to_string(), DONE_REPLY.to_string()],
            move |index| {
                if index == 0 {
                    live_for_server.set(PermissionMode::AutoEdit);
                }
            },
        );

        let config = test_config(addr);
        let messages = vec![
            json!({"role": "system", "content": "test"}),
            json!({"role": "user", "content": "modify a.txt"}),
        ];
        let cancel = AtomicBool::new(false);
        let progress = |_: Progress| {};
        let result = run_with_live_permission(
            &config,
            &WorkspaceTarget::local(dir.clone()),
            live,
            ChatMode::Edit,
            messages,
            &cancel,
            &progress,
        )
        .unwrap();

        assert!(
            result.pending_write.is_none(),
            "auto edit must not ask for confirmation once switched"
        );
        assert!(result.wrote_files);
        assert_eq!(result.text, "done");
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "new");
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn recheck_runs_pending_writes_after_switching_to_auto_edit() {
        let dir = test_dir("recheck-write");
        std::fs::write(dir.join("a.txt"), "old").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = serve_replies(
            listener,
            vec![WRITE_REPLY.to_string(), DONE_REPLY.to_string()],
            |_| {},
        );

        let config = test_config(addr);
        let live = LivePermission::new(PermissionMode::Ask);
        let messages = vec![
            json!({"role": "system", "content": "test"}),
            json!({"role": "user", "content": "modify a.txt"}),
        ];
        let cancel = AtomicBool::new(false);
        let progress = |_: Progress| {};
        let first = run_with_live_permission(
            &config,
            &WorkspaceTarget::local(dir.clone()),
            live.clone(),
            ChatMode::Edit,
            messages,
            &cancel,
            &progress,
        )
        .unwrap();
        let pending = first.pending_write.expect("write should wait for confirmation");
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "old");

        // Switching the mode while the confirmation card is showing applies the
        // queued write right away instead of asking again.
        live.set(PermissionMode::AutoEdit);
        let done = continue_after_write_with_live_permission(
            &config,
            &WorkspaceTarget::local(dir.clone()),
            live,
            ChatMode::Edit,
            pending,
            PendingDecision::Recheck,
            &cancel,
            &progress,
        )
        .unwrap();

        assert!(done.pending_write.is_none());
        assert!(done.wrote_files);
        assert_eq!(done.text, "done");
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "new");
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn auto_edit_runs_safe_command_without_confirmation() {
        let dir = test_dir("auto-edit-safe-command");
        std::fs::write(dir.join("note.txt"), "hello\n").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = serve_replies(
            listener,
            vec![
                r#"{"choices":[{"message":{"role":"assistant","content":"","tool_calls":[{"id":"r1","type":"function","function":{"name":"run_command","arguments":"{\"command\":\"cat note.txt\"}"}}]}}]}"#.to_string(),
                DONE_REPLY.to_string(),
            ],
            |_| {},
        );

        let config = test_config(addr);
        let messages = vec![
            json!({"role": "system", "content": "test"}),
            json!({"role": "user", "content": "read note.txt"}),
        ];
        let result = run(
            &config,
            &WorkspaceTarget::local(dir.clone()),
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            messages,
        )
        .unwrap();

        assert!(
            result.pending_write.is_none(),
            "safe commands must run without confirmation under auto edit"
        );
        assert!(result.wrote_files);
        assert_eq!(result.text, "done");
        let bodies = server.join().unwrap();
        assert!(bodies[1].contains("hello"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn recheck_keeps_risky_commands_pending_under_auto_edit() {
        let dir = test_dir("recheck-command");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        // Only one reply: the turn must not call the model again while the
        // command still waits for confirmation.
        let server = serve_replies(
            listener,
            vec![
                r#"{"choices":[{"message":{"role":"assistant","content":"","tool_calls":[{"id":"c1","type":"function","function":{"name":"run_command","arguments":"{\"command\":\"rm -f target\"}"}}]}}]}"#.to_string(),
            ],
            |_| {},
        );

        let config = test_config(addr);
        let live = LivePermission::new(PermissionMode::Ask);
        let messages = vec![
            json!({"role": "system", "content": "test"}),
            json!({"role": "user", "content": "run something"}),
        ];
        let cancel = AtomicBool::new(false);
        let progress = |_: Progress| {};
        let first = run_with_live_permission(
            &config,
            &WorkspaceTarget::local(dir.clone()),
            live.clone(),
            ChatMode::Edit,
            messages,
            &cancel,
            &progress,
        )
        .unwrap();
        let pending = first.pending_write.expect("command should wait for confirmation");

        live.set(PermissionMode::AutoEdit);
        let again = continue_after_write_with_live_permission(
            &config,
            &WorkspaceTarget::local(dir.clone()),
            live,
            ChatMode::Edit,
            pending,
            PendingDecision::Recheck,
            &cancel,
            &progress,
        )
        .unwrap();

        let still = again
            .pending_write
            .expect("commands still need confirmation under auto edit");
        assert_eq!(still.calls.len(), 1);
        assert_eq!(still.calls[0].name, "run_command");
        assert!(!again.wrote_files);
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn plan_tool_is_offered_in_plan_mode_and_parses_steps() {
        use crate::chat::PlanStepStatus;

        let names = |tools: Vec<Value>| -> Vec<String> {
            tools
                .iter()
                .filter_map(|tool| tool["function"]["name"].as_str().map(str::to_string))
                .collect()
        };
        let plan_tools = names(agent_tool_definitions(
            PermissionMode::AutoEdit,
            ChatMode::Plan,
        ));
        assert!(plan_tools.contains(&"update_plan".to_string()));
        // The tool description tells the model to write step titles in the
        // user's language, so a Chinese chat shows a Chinese plan.
        let plan_tool = agent_tool_definitions(PermissionMode::AutoEdit, ChatMode::Plan)
            .into_iter()
            .find(|tool| tool["function"]["name"] == "update_plan")
            .expect("update_plan tool definition");
        let description = plan_tool["function"]["description"].as_str().unwrap();
        assert!(description.contains("same language as the user's latest message"));
        assert!(description.contains("Simplified Chinese"));
        // Plan mode can edit files and run commands now.
        assert!(plan_tools.contains(&"edit_file".to_string()));
        assert!(plan_tools.contains(&"write_file".to_string()));
        assert!(plan_tools.contains(&"run_command".to_string()));

        let edit_tools = names(agent_tool_definitions(
            PermissionMode::AutoEdit,
            ChatMode::Edit,
        ));
        // Edit mode also offers update_plan: calling it switches to plan mode.
        assert!(edit_tools.contains(&"update_plan".to_string()));
        assert!(names(agent_tool_definitions(
            PermissionMode::AutoEdit,
            ChatMode::Debug,
        ))
        .contains(&"update_plan".to_string()));
        // Ask mode only explains, so no plan tool.
        assert!(!names(agent_tool_definitions(
            PermissionMode::FullAccess,
            ChatMode::Ask,
        ))
        .contains(&"update_plan".to_string()));

        let steps = parse_plan_args(
            r#"{"steps":[{"title":"查看结构","status":"done"},{"title":"改代码","status":"in_progress"},{"title":"跑测试"}]}"#,
        )
        .unwrap();
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[0].status, PlanStepStatus::Done);
        assert_eq!(steps[1].status, PlanStepStatus::InProgress);
        assert_eq!(steps[2].status, PlanStepStatus::Pending);
        assert_eq!(steps[2].title, "跑测试");

        // Plain strings are accepted as pending steps.
        let plain = parse_plan_args(r#"{"steps":["one","two"]}"#).unwrap();
        assert_eq!(plain.len(), 2);
        assert!(plain.iter().all(|s| s.status == PlanStepStatus::Pending));

        assert!(parse_plan_args(r#"{"steps":[]}"#).is_err());
        assert!(parse_plan_args("not json").is_err());
    }

    #[test]
    fn edit_mode_switches_to_plan_mode_when_the_model_publishes_a_plan() {
        let dir = test_dir("auto-plan");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let plan_reply = r#"{"choices":[{"message":{"role":"assistant","content":"","tool_calls":[{"id":"p1","type":"function","function":{"name":"update_plan","arguments":"{\"steps\":[{\"title\":\"改代码\"},{\"title\":\"跑测试\"}]}"}}]}}]}"#;
        let server = serve_replies(
            listener,
            vec![plan_reply.to_string(), DONE_REPLY.to_string()],
            |_| {},
        );

        let config = test_config(addr);
        let messages = vec![
            json!({"role": "system", "content": "test"}),
            json!({"role": "user", "content": "refactor the renderer"}),
        ];
        let cancel = AtomicBool::new(false);
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = events.clone();
        let progress = move |event: Progress| {
            sink.lock().unwrap().push(event);
        };
        let result = run_with_progress(
            &config,
            &WorkspaceTarget::local(dir.clone()),
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            messages,
            &cancel,
            &progress,
        )
        .unwrap();
        assert_eq!(result.text, "done");

        let events = std::mem::take(&mut *events.lock().unwrap());
        // Edit mode offers update_plan and switches the turn to plan mode.
        assert!(events
            .iter()
            .any(|event| matches!(event, Progress::ModeChanged { mode } if *mode == ChatMode::Plan)));
        let plan = events
            .iter()
            .find_map(|event| match event {
                Progress::PlanUpdated { steps } => Some(steps.clone()),
                _ => None,
            })
            .expect("plan published");
        assert_eq!(plan.len(), 2);
        assert_eq!(plan[0].title, "改代码");

        // The second model call already sees plan mode in the tool result.
        let bodies = server.join().unwrap();
        assert!(bodies[0].contains("update_plan"));
        assert!(
            bodies[1].contains("plan mode"),
            "tool result must tell the model it switched to plan mode: {}",
            bodies[1]
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn round_counter_and_usage_survive_confirmation_continuation() {
        let dir = test_dir("round-continuity");
        std::fs::write(dir.join("a.txt"), "old").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let read_reply = r#"{"choices":[{"message":{"role":"assistant","content":"","tool_calls":[{"id":"c1","type":"function","function":{"name":"read_file","arguments":"{\"path\":\"a.txt\"}"}}]}}],"usage":{"prompt_tokens":100,"completion_tokens":10,"total_tokens":110,"prompt_tokens_details":{"cached_tokens":60}}}"#;
        let write_reply = r#"{"choices":[{"message":{"role":"assistant","content":"","tool_calls":[{"id":"c2","type":"function","function":{"name":"write_file","arguments":"{\"path\":\"a.txt\",\"content\":\"new\"}"}}]}}],"usage":{"prompt_tokens":120,"completion_tokens":12,"total_tokens":132,"prompt_cache_hit_tokens":80}}"#;
        let done_reply = r#"{"choices":[{"message":{"role":"assistant","content":"done"}}],"usage":{"prompt_tokens":150,"completion_tokens":5,"total_tokens":155,"prompt_tokens_details":{"cached_tokens":120}}}"#;
        let server = serve_replies(
            listener,
            vec![
                read_reply.to_string(),
                write_reply.to_string(),
                done_reply.to_string(),
            ],
            |_| {},
        );
        let config = test_config(addr);
        let target = WorkspaceTarget::local(dir.clone());
        let cancel = AtomicBool::new(false);

        let first_events = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Progress>::new()));
        let first_events_sink = first_events.clone();
        let first_sink = move |event: Progress| {
            first_events_sink.lock().unwrap().push(event);
        };
        let messages = vec![
            json!({"role": "system", "content": "test"}),
            json!({"role": "user", "content": "modify a.txt"}),
        ];
        let first = run_with_progress(
            &config,
            &target,
            PermissionMode::Ask,
            ChatMode::Edit,
            messages,
            &cancel,
            &first_sink,
        )
        .unwrap();
        // Two model calls happened before the confirmation paused the turn.
        assert_eq!(first.model_calls, 2);
        assert_eq!(first.usage.prompt_tokens, 220);
        assert_eq!(first.usage.cached_tokens, 140);
        let rounds: Vec<usize> = first_events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|event| match event {
                Progress::CallingModel { round, .. } => Some(*round),
                _ => None,
            })
            .collect();
        assert_eq!(rounds, vec![1, 2]);
        // A context estimate is reported before every model call.
        let estimates = first_events
            .lock()
            .unwrap()
            .iter()
            .filter(|event| matches!(event, Progress::ContextEstimate { .. }))
            .count();
        assert_eq!(estimates, 2);

        let pending = first.pending_write.expect("write should wait for confirmation");
        assert_eq!(pending.model_calls, 2);
        assert_eq!(pending.usage.prompt_tokens, 220);

        let second_events = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Progress>::new()));
        let second_events_sink = second_events.clone();
        let second_sink = move |event: Progress| {
            second_events_sink.lock().unwrap().push(event);
        };
        let done = continue_after_write_with_progress(
            &config,
            &target,
            PermissionMode::Ask,
            ChatMode::Edit,
            pending,
            true,
            None,
            &cancel,
            &second_sink,
        )
        .unwrap();
        assert_eq!(done.text, "done");
        // The round counter continues from the paused turn instead of resetting.
        let rounds: Vec<usize> = second_events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|event| match event {
                Progress::CallingModel { round, .. } => Some(*round),
                _ => None,
            })
            .collect();
        assert_eq!(rounds, vec![3]);
        assert_eq!(done.model_calls, 3);
        assert_eq!(done.usage.prompt_tokens, 370);
        assert_eq!(done.usage.cached_tokens, 260);
        let _ = server.join().unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn prune_tool_results_truncates_old_outputs_and_keeps_newest() {
        let big = "x".repeat(20_000);
        let mut messages = vec![
            json!({"role": "system", "content": "sys"}),
            json!({"role": "user", "content": "read"}),
            json!({"role": "assistant", "content": "", "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "read_file", "arguments": "{}"}}]}),
            json!({"role": "tool", "tool_call_id": "c1", "content": big.clone()}),
            json!({"role": "assistant", "content": "", "tool_calls": [{"id": "c2", "type": "function", "function": {"name": "read_file", "arguments": "{}"}}]}),
            json!({"role": "tool", "tool_call_id": "c2", "content": "small newest"}),
        ];
        // 20k ASCII chars ≈ 5000 tokens, over the 4000-token budget floor.
        assert!(prune_tool_results(&mut messages, &[], 4_000));
        let trimmed = messages[3]["content"].as_str().unwrap();
        assert!(trimmed.chars().count() < big.chars().count());
        assert!(trimmed.contains("omitted") || trimmed.contains("已省略"));
        // The newest tool result is kept in full.
        assert_eq!(messages[5]["content"].as_str().unwrap(), "small newest");
        // Once it fits, pruning is a no-op.
        assert!(!prune_tool_results(&mut messages, &[], 4_000));
    }

    #[test]
    fn compaction_reports_older_messages_when_the_summary_call_fails() {
        // Nothing listens on port 1, so the summary request fails and the older
        // messages are dropped to keep the request inside the window. The loop
        // must report that: the UI warns the user instead of silently
        // forgetting the earlier conversation.
        let config = ModelConfig {
            base_url: "http://127.0.0.1:1/v1".into(),
            model: "test-model".into(),
            context_size: 4_000,
            ..ModelConfig::default()
        };
        let big = "x".repeat(40_000);
        let messages = vec![
            json!({"role": "system", "content": "sys"}),
            json!({"role": "user", "content": big.clone()}),
            json!({"role": "assistant", "content": big}),
            json!({"role": "user", "content": "latest request"}),
        ];
        let cancel = AtomicBool::new(false);
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Progress>::new()));
        let sink_events = events.clone();
        let sink = move |event: Progress| {
            sink_events.lock().unwrap().push(event);
        };
        let out = compact_messages_if_needed(&config, messages, &[], &cancel, &sink);
        // System prompt and the newest request survive.
        assert_eq!(out[0]["role"], "system");
        assert_eq!(out.last().unwrap()["content"], "latest request");
        assert!(out.len() < 4);
        let dropped_events: Vec<(usize, usize, u64)> = events
            .lock()
            .unwrap()
            .iter()
            .filter_map(|event| match event {
                Progress::ContextCompacted {
                    summarized,
                    dropped,
                    removed_tokens,
                } => {
                    assert_eq!(*summarized, 0);
                    Some((*summarized, *dropped, *removed_tokens))
                }
                _ => None,
            })
            .collect();
        assert_eq!(dropped_events.len(), 1);
        assert_eq!(dropped_events[0].1, 2);
        // Two 40k-char messages were left out of the request: the compaction
        // reports how big the part the request no longer carries is
        // (2 * (40_000 / 4 + 4) tokens of history).
        assert_eq!(dropped_events[0].2, 2 * (10_000 + 4));
    }

    #[test]
    fn compact_messages_keeps_short_conversations_untouched() {
        let config = ModelConfig {
            context_size: 128_000,
            ..ModelConfig::default()
        };
        let messages = vec![
            json!({"role": "system", "content": "sys"}),
            json!({"role": "user", "content": "hi"}),
        ];
        let cancel = AtomicBool::new(false);
        let sink = |_: Progress| {};
        let out = compact_messages_if_needed(&config, messages.clone(), &[], &cancel, &sink);
        assert_eq!(out, messages);
    }

    /// `run_command` carries no `path`, so the status line and the live tool
    /// card used to show a bare `正在执行 run_command…`; they now name the
    /// command itself.
    #[test]
    fn command_detail_is_the_command_on_one_line() {
        let call = ToolCall {
            id: "call_1".into(),
            name: "run_command".into(),
            arguments: json!({"command": "cargo build --offline"}).to_string(),
        };
        assert_eq!(tool_detail(&call), "cargo build --offline");

        // Newlines and runs of spaces collapse, so the status line stays one line.
        let multi = ToolCall {
            id: "call_2".into(),
            name: "run_command".into(),
            arguments: json!({"command": "cd /tmp\n  && ls   -la"}).to_string(),
        };
        assert_eq!(tool_detail(&multi), "cd /tmp && ls -la");

        // 验证命令只留真正做验证的那一段：整条流水线（`cd … && sleep 90 &&
        // cargo build … | grep …`）贴到状态行上又长又看不出是在编译。
        let verify = ToolCall {
            id: "call_5".into(),
            name: "run_command".into(),
            arguments: json!({
                "command": "cd /tmp && sleep 90 && cargo test   --offline\n  && echo done"
            })
            .to_string(),
        };
        assert_eq!(tool_detail(&verify), "cargo test --offline");
        // 并且带上分类，状态行据此写死成「正在执行-编译验证」。
        assert_eq!(
            tool_category(&verify),
            Some(command_tools::verification_category())
        );
        assert_eq!(tool_category(&call), Some(command_tools::verification_category()));
        // 普通命令没有分类，状态行照旧写「正在执行 run_command：…」。
        assert_eq!(tool_category(&multi), None);

        // A very long command is cut, so it cannot crowd out the status line.
        let long = ToolCall {
            id: "call_3".into(),
            name: "run_command".into(),
            arguments: json!({"command": "x".repeat(400)}).to_string(),
        };
        let detail = tool_detail(&long);
        assert_eq!(detail.chars().count(), MAX_COMMAND_DETAIL_CHARS);

        // File tools keep reporting their path.
        let read = ToolCall {
            id: "call_4".into(),
            name: "read_file".into(),
            arguments: json!({"path": "src/app.rs", "command": "ignored"}).to_string(),
        };
        assert_eq!(tool_detail(&read), "src/app.rs");

        // Unparseable / other tools stay empty instead of panicking.
        let broken = ToolCall {
            id: "call_5".into(),
            name: "run_command".into(),
            arguments: "not json".into(),
        };
        assert!(tool_detail(&broken).is_empty());
    }

    /// 设计稿：这一轮写出设计稿预览页之后，第一次扫到就报出稿名（UI 靠它立刻打开
    /// 预览）；同一张稿子不重复报，出了新的一版（v2）才再报一次。
    #[test]
    fn a_published_design_draft_is_reported_once_to_the_ui() {
        let dir = std::env::temp_dir().join(format!(
            "aiapp-draft-watch-{}-{}",
            std::process::id(),
            crate::chat::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut watch = DraftWatch {
            dir: Some(dir.clone()),
            slots: crate::preview::drafts::preview_slots(&dir),
            published: None,
        };

        // Nothing published yet: nothing to report.
        assert_eq!(watch.note_command(), None);

        // The model publishes the draft preview into the artifacts folder.
        std::fs::write(dir.join("export-panel-v1.html"), "<html>draft</html>").unwrap();
        // 写出来的那一刻就报出稿名：UI 靠它立刻打开预览（不等整轮结束）。
        assert_eq!(
            watch.note_command().as_deref(),
            Some("export-panel-v1.html")
        );
        assert_eq!(watch.published.as_deref(), Some("export-panel-v1.html"));
        // 同一张稿子再跑命令不会重复报。
        assert_eq!(watch.note_command(), None);

        // 再出一版就是新的稿子，再报一次。
        std::thread::sleep(std::time::Duration::from_millis(10));
        std::fs::write(dir.join("export-panel-v2.html"), "<html>draft v2</html>").unwrap();
        assert_eq!(
            watch.note_command().as_deref(),
            Some("export-panel-v2.html")
        );

        // A read-only member never takes part in this.
        let mut off = DraftWatch::off();
        assert_eq!(off.note_command(), None);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod commit_subject_tests {
    use super::sanitize_commit_subject;

    #[test]
    fn keeps_only_the_first_plain_line() {
        assert_eq!(
            sanitize_commit_subject("feat: 支持多仓库提交\n\n正文说明"),
            "feat: 支持多仓库提交"
        );
        assert_eq!(
            sanitize_commit_subject("```text\nfix: 修复暂存区丢失\n```"),
            "fix: 修复暂存区丢失"
        );
        assert_eq!(sanitize_commit_subject("「chore: 整理依赖。」"), "chore: 整理依赖");
        assert_eq!(sanitize_commit_subject("- 1. feat: 自动暂存"), "feat: 自动暂存");
        assert_eq!(sanitize_commit_subject("   \n"), "");
        assert!(sanitize_commit_subject(&"长".repeat(100)).chars().count() <= 72);
    }

    #[test]
    fn merge_message_keeps_the_subject_and_the_body() {
        use super::sanitize_merge_message;

        // 标题一行，空行之后是正文。
        assert_eq!(
            sanitize_merge_message("chore: 合并 dev 分支\n\n带进来 2 个提交\n调整了登录页"),
            "chore: 合并 dev 分支\n\n带进来 2 个提交\n调整了登录页"
        );
        // 代码块围栏去掉；只给了标题时不留空行。
        assert_eq!(
            sanitize_merge_message("```\nfix: 合并修复\n```"),
            "fix: 合并修复"
        );
        // 正文最多 10 行。
        let long = format!(
            "feat: 合并\n\n{}",
            (1..=20).map(|n| format!("第 {n} 行\n")).collect::<String>()
        );
        assert_eq!(sanitize_merge_message(&long).lines().count(), 12);
        // 什么都没有：空串（调用方当失败处理）。
        assert_eq!(sanitize_merge_message("   \n"), "");
    }
}

#[cfg(test)]
mod agent_filter_tests {
    use super::*;

    #[test]
    fn filter_tools_keeps_only_the_whitelisted_tools() {
        let all = agent_tool_definitions(PermissionMode::AutoEdit, ChatMode::Edit);
        let names = |tools: &[Value]| -> Vec<String> {
            tools
                .iter()
                .filter_map(|tool| {
                    tool.pointer("/function/name")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .collect()
        };
        let allowed = vec!["list_files".to_string(), "read_file".to_string()];
        let filtered = agent_tool_definitions_filtered(
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            Some(&allowed),
        );
        assert_eq!(names(&filtered), allowed);
        assert!(names(&all).len() > filtered.len());
        // 不传白名单（或空名单）= 默认工具集，一个都不少。
        assert_eq!(
            names(&agent_tool_definitions_filtered(
                PermissionMode::AutoEdit,
                ChatMode::Edit,
                None
            ))
            .len(),
            all.len()
        );
        assert_eq!(
            names(&agent_tool_definitions_filtered(
                PermissionMode::AutoEdit,
                ChatMode::Edit,
                Some(&[])
            ))
            .len(),
            all.len()
        );
    }
}
