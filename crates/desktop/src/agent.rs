//! Minimal coding agent loop on top of the configured OpenAI-compatible chat
//! API. The model can list files, read files and (when allowed by permission
//! mode / chat mode) rewrite workspace files through tool calls.
//!
//! Model replies are streamed: visible text and reasoning fragments are pushed
//! to the UI through [`Progress`] so the chat can render them while the turn is
//! still running.

use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{json, Value};

use crate::chat::{ChatMode, LivePermission, PermissionMode};
use crate::command_tools;
use crate::file_tools;
pub use crate::file_tools::can_write;
use crate::model_api::{self, StreamDelta, ToolCall};
use crate::prefs::ModelConfig;
use crate::workspace;

const MAX_UNKNOWN_TOOL_CALLS: usize = 4;
const MAX_PREVIEW_LINES: usize = 6;
const MAX_PREVIEW_CHARS: usize = 320;

/// Progress events emitted by the agent loop so the UI can show what the
/// assistant is currently doing instead of a generic "thinking" placeholder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Progress {
    CallingModel { round: usize },
    /// Streamed fragment of the visible assistant answer.
    ContentDelta { text: String },
    /// Streamed fragment of the model's thinking / reasoning.
    ReasoningDelta { text: String },
    RunningTool { name: String, detail: String },
    /// A tool call finished; the trace carries the structured metadata used by
    /// the compact summary line (`已读取 file.rs L55-124`).
    ToolDone { trace: crate::chat::ToolTrace },
}

/// Build a compact preview snippet for a tool result (at most
/// `MAX_PREVIEW_LINES` lines / `MAX_PREVIEW_CHARS` chars).
fn make_preview(text: &str) -> String {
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
        crate::i18n::tr("（空）", "(empty)").to_string()
    } else {
        out
    }
}

pub type ProgressSink = dyn Fn(Progress) + Send + Sync;

fn is_cancelled(cancel: &AtomicBool) -> bool {
    cancel.load(Ordering::Relaxed)
}

fn cancelled_err() -> String {
    model_api::REQUEST_CANCELLED.to_string()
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

fn tool_detail(call: &ToolCall) -> String {
    let parsed = serde_json::from_str::<Value>(&call.arguments).ok();
    if let Some(path) = parsed
        .as_ref()
        .and_then(|value| value.get("path"))
        .and_then(Value::as_str)
    {
        return path.to_string();
    }
    String::new()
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
        crate::i18n::tr("未知工具", "unknown tool").to_string()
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
}

fn tool_message(call: &ToolCall, content: String) -> Value {
    json!({
        "role": "tool",
        "tool_call_id": call.id,
        "content": content,
    })
}

pub const CONFIRMATION_TOOL: &str = "request_confirmation";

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
            crate::i18n::tr(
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
        return Err(crate::i18n::tr(
            "需求确认至少需要 2 个选项",
            "A requirement confirmation needs at least 2 options",
        )
        .to_string());
    }
    if options.len() > 5 {
        return Err(crate::i18n::tr(
            "需求确认最多支持 5 个选项",
            "A requirement confirmation supports at most 5 options",
        )
        .to_string());
    }
    Ok((question, options))
}

fn agent_tool_definitions(permission: PermissionMode, mode: ChatMode) -> Vec<Value> {
    let mut tools = file_tools::tool_definitions(permission, mode);
    tools.push(confirmation_tool_definition());
    if command_tools::can_run_commands(permission, mode) {
        tools.push(command_tools::tool_definition());
    }
    tools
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
}

/// Ask the model for the next turn. Streaming is preferred; providers that
/// reject `"stream": true` (or a broken SSE stream) fall back to a single
/// non-streaming request.
fn request_reply(
    config: &ModelConfig,
    messages: &[Value],
    tools: Option<&[Value]>,
    cancel: &AtomicBool,
    progress: &ProgressSink,
) -> Result<model_api::ChatReply, String> {
    let sink = |delta: StreamDelta| match delta {
        StreamDelta::Content(text) => progress(Progress::ContentDelta { text }),
        StreamDelta::Reasoning(text) => progress(Progress::ReasoningDelta { text }),
    };
    match model_api::chat_completion_stream(config, messages, tools, Some(cancel), &sink) {
        Ok(reply) => Ok(reply),
        Err(err) if err == model_api::REQUEST_CANCELLED => Err(err),
        Err(_) => model_api::chat_completion_cancellable(config, messages, tools, Some(cancel)),
    }
}

fn run_loop(
    config: &ModelConfig,
    root: &Path,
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
    let mut round = 0usize;
    loop {
        round += 1;
        if is_cancelled(cancel) {
            return Err(cancelled_err());
        }
        // The permission mode may have been switched in the UI while this turn
        // is still running: rebuild the tool list so the change applies to the
        // very next model call.
        state.tools = agent_tool_definitions(state.permission.get(), state.mode);
        progress(Progress::CallingModel { round });
        let tools = if state.tools.is_empty() {
            None
        } else {
            Some(state.tools.as_slice())
        };
        let reply = request_reply(config, &state.messages, tools, cancel, progress)?;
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
                crate::i18n::tr("模型未返回文本内容", "The model returned no text").to_string()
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
                    crate::i18n::tr(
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
            });
            let mut preview = String::new();
            let mut is_unknown = false;
            // Structured trace driving the compact summary line in the UI
            // (`已读取 file_tools.rs L55-124`, `编辑 agent.rs +14 −1`).
            let mut trace = crate::chat::ToolTrace::new(call.name.clone(), detail.clone());
            match call.name.as_str() {
                "list_files" => {
                    let files = workspace::list_files(root, 400);
                    let body = if files.is_empty() {
                        crate::i18n::tr("（工作区没有文件）", "(no files in workspace)").to_string()
                    } else {
                        files.join("\n")
                    };
                    preview = make_preview(&body);
                    trace.kind = crate::chat::ToolKind::List;
                    trace.target = crate::trf!("{} 个文件", "{} files", files.len());
                    state.messages.push(tool_message(call, body));
                }
                "read_file" => {
                    trace.kind = crate::chat::ToolKind::Read;
                    match file_tools::read_file_detailed(root, &call.arguments, &mut state.tool_state)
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
                        let result = crate::i18n::tr(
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
                                    root,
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
                                    let existing = workspace::read_text_file(root, &path)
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
                        let result = match file_tools::parse_write_args(&call.arguments) {
                            Ok((path, content)) => {
                                if let Some(reason) = file_tools::write_block_reason(
                                    root,
                                    &path,
                                    &content,
                                    &state.tool_state,
                                ) {
                                    preview = make_preview(&reason);
                                    trace.failed = true;
                                    reason
                                } else {
                                    let existing = workspace::read_text_file(root, &path)
                                        .map(|file| file.content)
                                        .unwrap_or_default();
                                    let (added, removed) =
                                        file_tools::line_diff_stats(&existing, &content);
                                    match workspace::write_text_file(root, &path, &content) {
                                        Ok(()) => {
                                            state.wrote_files = true;
                                            state.tool_state.mark_written(&path);
                                            let note = crate::trf!(
                                                "已写入 {path}（{} 字符）",
                                                "Wrote {path} ({} chars)",
                                                content.chars().count()
                                            );
                                            preview = make_preview(&format!("{note}\n{content}"));
                                            trace.target = path.clone();
                                            trace.added = added;
                                            trace.removed = removed;
                                            note
                                        }
                                        Err(err) => {
                                            let result = format!("Error: {err}");
                                            preview = make_preview(&result);
                                            trace.failed = true;
                                            result
                                        }
                                    }
                                }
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
                        let result = crate::i18n::tr(
                            "Error: 当前权限或模式不允许修改文件",
                            "Error: current permission or mode does not allow modifying files",
                        )
                        .to_string();
                        preview = make_preview(&result);
                        trace.failed = true;
                        state.messages.push(tool_message(call, result));
                    } else if permission == PermissionMode::Ask {
                        match file_tools::check_edit_file(root, &call.arguments) {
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
                        match file_tools::edit_file_detailed(root, &call.arguments) {
                            Ok(outcome) => {
                                state.wrote_files = true;
                                state.tool_state.invalidate(&outcome.path);
                                preview = make_preview(&outcome.note);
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
                        let result = crate::i18n::tr(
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
                                    Some(root),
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
                                match command_tools::run_command(root, &call.arguments, cancel) {
                                    Ok(result) => {
                                        state.wrote_files = true;
                                        preview = make_preview(&result);
                                        state.messages.push(tool_message(call, result));
                                    }
                                    Err(err) if err == model_api::REQUEST_CANCELLED => {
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
                "request_confirmation" => {
                    trace.kind = crate::chat::ToolKind::Confirm;
                    if reply.tool_calls.len() > 1 {
                        let result = crate::i18n::tr(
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
                                    }),
                                    wrote_files: state.wrote_files,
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
                other => {
                    is_unknown = true;
                    unknown_tool_calls += 1;
                    unknown_names.push(other.to_string());
                    let mut available = String::from("list_files, read_file, request_confirmation");
                    if can_write(permission, state.mode) {
                        available.push_str(", edit_file, write_file");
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
                }),
                pending_question: None,
                wrote_files: state.wrote_files,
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
                });
            }
        } else {
            stuck_rounds = 0;
        }
    }
}

/// Ask the model for a short conversation title derived from the first user
/// request, so the chat list shows a real topic instead of the raw first line.
/// Returns `Err` when the model is unavailable or answers nothing usable.
pub fn generate_title(config: &ModelConfig, user_text: &str) -> Result<String, String> {
    let excerpt: String = user_text.trim().chars().take(1200).collect();
    if excerpt.is_empty() {
        return Err(
            crate::i18n::tr("没有可用的需求内容", "No request text to summarize").to_string(),
        );
    }
    let messages = vec![
        json!({
            "role": "system",
            "content": crate::i18n::tr(
                "你负责为编程对话生成标题。根据用户的第一条需求，用不超过 12 个字概括主题（动宾短语，不要引号、书名号、句号或任何解释），只输出标题本身。",
                "You name coding conversations. Summarize the user's first request as a short title (at most 6 words, no quotes, punctuation or explanation); output the title only."
            ),
        }),
        json!({ "role": "user", "content": excerpt }),
    ];
    let reply = model_api::chat_completion(config, &messages, None)?;
    let title = crate::chat::sanitize_generated_title(&reply.content);
    if title.is_empty() {
        Err(crate::i18n::tr(
            "模型没有返回可用的标题",
            "The model returned no usable title",
        )
        .to_string())
    } else {
        Ok(title)
    }
}

pub fn run(
    config: &ModelConfig,
    root: &Path,
    permission: PermissionMode,
    mode: ChatMode,
    messages: Vec<Value>,
) -> Result<AgentResult, String> {
    let cancel = AtomicBool::new(false);
    let progress = |_: Progress| {};
    run_with_progress(
        config,
        root,
        permission,
        mode,
        messages,
        &cancel,
        &progress,
    )
}

pub fn run_with_progress(
    config: &ModelConfig,
    root: &Path,
    permission: PermissionMode,
    mode: ChatMode,
    messages: Vec<Value>,
    cancel: &AtomicBool,
    progress: &ProgressSink,
) -> Result<AgentResult, String> {
    run_with_live_permission(
        config,
        root,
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
    root: &Path,
    permission: LivePermission,
    mode: ChatMode,
    messages: Vec<Value>,
    cancel: &AtomicBool,
    progress: &ProgressSink,
) -> Result<AgentResult, String> {
    let tools = agent_tool_definitions(permission.get(), mode);
    let mut state = LoopState {
        messages,
        wrote_files: false,
        tools,
        permission,
        mode,
        tool_state: file_tools::ToolState::default(),
    };
    run_loop(config, root, &mut state, cancel, progress)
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

fn pending_action(call: &ToolCall, permission: PermissionMode, root: &Path) -> PendingAction {
    let is_command = call.name == "run_command";
    match permission {
        PermissionMode::FullAccess => PendingAction::Execute,
        PermissionMode::AutoEdit => {
            if is_command
                && command_tools::command_arguments_need_confirmation_in(
                    PermissionMode::AutoEdit,
                    &call.arguments,
                    Some(root),
                )
            {
                PendingAction::KeepPending
            } else {
                PendingAction::Execute
            }
        }
        PermissionMode::Ask => PendingAction::KeepPending,
        PermissionMode::ReadOnly => PendingAction::Forbid(if is_command {
            crate::i18n::tr(
                "Error: 当前权限或模式不允许执行命令",
                "Error: current permission or mode does not allow running commands",
            )
            .to_string()
        } else {
            crate::i18n::tr(
                "Error: 当前权限或模式不允许修改文件",
                "Error: current permission or mode does not allow modifying files",
            )
            .to_string()
        }),
    }
}

/// Execute one tool call that was previously queued for confirmation.
fn run_pending_call(
    root: &Path,
    call: &ToolCall,
    cancel: &AtomicBool,
    wrote_files: &mut bool,
) -> Result<String, String> {
    if call.name == "edit_file" {
        return Ok(match file_tools::edit_file(root, &call.arguments) {
            Ok((_path, edit_note)) => {
                *wrote_files = true;
                edit_note
            }
            Err(err) => format!("Error: {err}"),
        });
    }
    if call.name == "run_command" {
        return match command_tools::run_command(root, &call.arguments, cancel) {
            Ok(command_result) => {
                *wrote_files = true;
                Ok(command_result)
            }
            Err(err) if err == model_api::REQUEST_CANCELLED => Err(cancelled_err()),
            Err(err) => Ok(format!("Error: {err}")),
        };
    }
    Ok(match file_tools::parse_write_args(&call.arguments) {
        Ok((path, content)) => match workspace::write_text_file(root, &path, &content) {
            Ok(()) => {
                *wrote_files = true;
                crate::trf!(
                    "已写入 {path}（{} 字符）",
                    "Wrote {path} ({} chars)",
                    content.chars().count()
                )
            }
            Err(err) => format!("Error: {err}"),
        },
        Err(err) => format!("Error: {err}"),
    })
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
        crate::i18n::tr(
            "用户拒绝执行该命令",
            "The user denied running this command",
        )
        .to_string()
    } else {
        crate::i18n::tr(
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
    root: &Path,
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
        root,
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
    root: &Path,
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
        root,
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
    root: &Path,
    permission: LivePermission,
    mode: ChatMode,
    pending: PendingWrite,
    decision: PendingDecision,
    cancel: &AtomicBool,
    progress: &ProgressSink,
) -> Result<AgentResult, String> {
    if is_cancelled(cancel) {
        return Err(cancelled_err());
    }
    let mut messages = pending.messages;
    let mut wrote_files = false;
    let mut still_pending: Vec<ToolCall> = Vec::new();
    for call in &pending.calls {
        let result = match &decision {
            PendingDecision::Allow => run_pending_call(root, call, cancel, &mut wrote_files)?,
            PendingDecision::Deny(note) => denial_message(&call.name, note.as_deref()),
            PendingDecision::Recheck => match pending_action(call, permission.get(), root) {
                PendingAction::Execute => run_pending_call(root, call, cancel, &mut wrote_files)?,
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
            }),
            pending_question: None,
            wrote_files,
        });
    }
    let tools = agent_tool_definitions(permission.get(), mode);
    let mut state = LoopState {
        messages,
        wrote_files,
        tools,
        permission,
        mode,
        tool_state: file_tools::ToolState::default(),
    };
    run_loop(config, root, &mut state, cancel, progress)
}

/// Continue a turn after the user answered a model-requested requirement
/// confirmation: append the answer as the tool result of `request_confirmation`
/// and let the model carry on with the task.
#[allow(clippy::too_many_arguments)]
pub fn continue_after_question_with_live_permission(
    config: &ModelConfig,
    root: &Path,
    permission: LivePermission,
    mode: ChatMode,
    pending: PendingQuestion,
    answer: &str,
    cancel: &AtomicBool,
    progress: &ProgressSink,
) -> Result<AgentResult, String> {
    if is_cancelled(cancel) {
        return Err(cancelled_err());
    }
    let mut messages = pending.messages;
    let content = crate::trf!(
        "用户对需求确认的回答：{answer}",
        "User's answer to the requirement confirmation: {answer}",
        answer = answer.trim()
    );
    messages.push(tool_message(&pending.call, content));
    let tools = agent_tool_definitions(permission.get(), mode);
    let mut state = LoopState {
        messages,
        wrote_files: false,
        tools,
        permission,
        mode,
        tool_state: file_tools::ToolState::default(),
    };
    run_loop(config, root, &mut state, cancel, progress)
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
        let first = run(&config, &dir, PermissionMode::Ask, ChatMode::Edit, messages).unwrap();
        let pending = first.pending_write.expect("write should wait for confirmation");
        assert_eq!(pending.calls.len(), 1);
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "old");

        let done = continue_after_write(
            &config,
            &dir,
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
        let first = run(&config, &dir, PermissionMode::AutoEdit, ChatMode::Edit, messages).unwrap();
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
            &dir,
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
            &dir,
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
            &dir,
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
            &dir,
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
            run_with_progress(
                &config,
                &dir_for_thread,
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
            Err(err) => assert_eq!(err, crate::model_api::REQUEST_CANCELLED),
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
        let first = run(&config, &dir, PermissionMode::Ask, ChatMode::Edit, messages).unwrap();
        let pending = first.pending_write.expect("edit should wait for confirmation");
        assert_eq!(pending.calls.len(), 1);
        assert_eq!(pending.calls[0].name, "edit_file");
        assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "old value");

        let done = continue_after_write(
            &config,
            &dir,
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
            &dir,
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
            &dir,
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
            &dir,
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
            &dir,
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
            &dir,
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
            &dir,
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
            &dir,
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
            &dir,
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
            &dir,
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
            &dir,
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
            &dir,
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

}
