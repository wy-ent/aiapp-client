//! 一次模型回合的生命周期：启动、流式进度、收尾与自动重试。
//!
//! 包含回合的时间线类型（`LiveTurn` / `LiveOutput` / `LiveView`）、进度事件折叠、结束
//! 时的统计与上下文记账，以及失败后的退避重试。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::chat::{self, Conversation};
use crate::workspace::git;
use crate::core::prefs::ModelConfig;
use crate::preview;
use crate::workspace::target::WorkspaceTarget;
use crate::workspace;
use super::chat::{append_rounds, apply_turn_to_message, last_user_text};
use super::confirm::confirmation_highlights;
use super::models::is_model_error_text;
use super::prompt::{
    build_agent_messages_excluding_with_agent, build_agent_messages_with_agent, group_transcript,
    reply_language_is_chinese,
};
use super::state::{
    AiMessage, App, ChatMode, PendingQuestion, PendingWrites, PermissionMode,
    RequirementConfirmation, Role, ToolTrace,
};
use super::team::{collab_lead, run_turn_with_team, teammate_of};

/// Delay before automatically retrying a failed model call. Doubles on every
/// further attempt (5s → 10s → 20s → 40s) and is capped at
/// [`AUTO_RETRY_DELAY_CAP_SECS`].
pub(crate) const AUTO_RETRY_DELAY_SECS: u32 = 5;

/// Upper bound for one automatic retry delay of a non-rate-limited failure.
pub(crate) const AUTO_RETRY_DELAY_CAP_SECS: u32 = 60;

/// Maximum automatic retries per failed turn; after that only the manual
/// retry button stays available.
pub(crate) const AUTO_RETRY_MAX: u32 = 2;

/// A rate-limited turn (429) gets more attempts: the TPM / RPM window is a whole
/// minute, so two short retries are not enough to get past it.
pub(crate) const AUTO_RETRY_MAX_RATE_LIMIT: u32 = 5;

/// Upper bound for the delay between rate-limited retries.
pub(crate) const AUTO_RETRY_RATE_LIMIT_CAP_SECS: u32 = 120;

/// Seconds to wait before the next automatic retry of a failed model call.
///
/// Exponential backoff ([`AUTO_RETRY_DELAY_SECS`] doubling per attempt, capped at
/// [`AUTO_RETRY_DELAY_CAP_SECS`]) plus 0–2s of jitter, so several conversations
/// that failed at the same moment do not all retry in the same second.
///
/// A rate-limited turn additionally waits out what the provider asked for: the
/// `Retry-After` hint in the error text, or whatever cooldown the process-wide
/// request gate is still serving. TPM / RPM windows are minute-based, so a flat
/// 5s retry just burns the quota a second time.
pub(crate) fn retry_delay_secs(attempt: u32, error: &str) -> u32 {
    let rate_limited = crate::model::api::is_rate_limit_error(error);
    let cap = if rate_limited {
        AUTO_RETRY_RATE_LIMIT_CAP_SECS
    } else {
        AUTO_RETRY_DELAY_CAP_SECS
    };
    let base = AUTO_RETRY_DELAY_SECS.saturating_mul(1u32 << attempt.min(4));
    // 0–2s of jitter derived from the clock; no extra dependency needed.
    let jitter = ((chat::now_ms() / 1000) % 3) as u32;
    let mut delay = base.saturating_add(jitter).clamp(1, cap);
    if rate_limited {
        // 限流窗口是整分钟的：至少等够服务端的 Retry-After / 闸门的全局冷却。
        let hinted = crate::model::api::retry_after_secs(error)
            .or_else(|| crate::model::rate_limit::gate().cooldown_remaining_secs());
        if let Some(secs) = hinted {
            delay = delay.max((secs as u32).clamp(1, cap));
        }
    }
    delay
}

/// Interval between the repaints that turn a spinner while one is on screen.
/// A spinner turns once per second (`ui::SPIN_PERIOD_MS`), so this is 10
/// frames per turn: smooth enough and far cheaper than a 60 fps tick.
pub(crate) const SPIN_TICK_MS: u64 = 100;

/// A failed model turn waiting for an automatic countdown or a manual retry.
#[derive(Clone, Debug)]
pub(crate) struct RetryState {
    /// Index of the failed AI message in the conversation.
    pub message_index: usize,
    /// Retry attempts already launched for this failed turn.
    pub auto_attempts: u32,
    /// Seconds left before the next automatic retry; `None` once automatic
    /// retries are exhausted (or a retry is currently in flight).
    pub seconds_left: Option<u32>,
    /// How many automatic retries this failure allows (rate-limited turns get
    /// more of them, see [`AUTO_RETRY_MAX_RATE_LIMIT`]).
    pub max_attempts: u32,
    /// Identifies the active countdown task so stale timers stop.
    pub(super) timer_id: u64,
}

/// Result of one countdown tick.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RetryTick {
    Wait,
    Fire,
    Stop,
}

/// Live timeline of a running model turn: finished rounds plus the round that
/// is currently streaming. Each round keeps its own thinking + tool calls so
/// the chat can render them in chronological order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LiveOutput {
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
    pub(crate) fn is_empty(&self) -> bool {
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
    pub(crate) fn into_rounds(self) -> Vec<chat::AgentRound> {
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
    pub(crate) fn current_text(&self) -> String {
        self.current_content.trim().to_string()
    }

    /// Every tool trace recorded so far (used when the turn is stopped).
    pub(crate) fn all_traces(&self) -> Vec<ToolTrace> {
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
pub(crate) struct LiveView {
    pub output: Arc<LiveOutput>,
    /// Byte length of the visible prefix of `output.current_content` (the
    /// typewriter reveal).
    pub content_shown: usize,
    /// Same for `output.current_reasoning`.
    pub reasoning_shown: usize,
    /// 现在这一轮是谁在说话（员工 id）：状态行的头像据此换成那位员工。普通对话与
    /// 还没声明发言人的时候是 `None`。
    pub speaker_id: Option<String>,
}

/// Take ownership of the live output behind a shared snapshot, cloning only
/// when something still holds a reference to it.
pub(crate) fn unwrap_live(output: Arc<LiveOutput>) -> LiveOutput {
    Arc::try_unwrap(output).unwrap_or_else(|arc| (*arc).clone())
}

/// Everything one UI tick needs from a [`LiveTurn`]: the timeline is shared
/// (`Arc` clone), the rest are a small string and a few scalars.
pub(crate) struct LiveSnapshot {
    pub(super) status: String,
    pub(super) output: Arc<LiveOutput>,
    pub(super) plan: Option<Vec<chat::PlanStep>>,
    pub(super) mode: Option<ChatMode>,
    pub(super) context: Option<chat::ContextFootprint>,
    /// 当前发言人（员工 id），状态行的头像跟着它。
    pub(super) speaker_id: Option<String>,
    /// 这一轮新出的设计稿预览页（相对产物目录的路径）：有值就自动打开预览。
    pub(super) draft: Option<String>,
}

pub(crate) fn snapshot_live(turn: &LiveTurn) -> LiveSnapshot {
    LiveSnapshot {
        status: turn.status.clone(),
        output: turn.output.clone(),
        plan: turn.plan.clone(),
        mode: turn.mode,
        context: turn.context,
        speaker_id: turn.speaker_id.clone(),
        draft: turn.draft.clone(),
    }
}

/// Live progress of a running model turn (status line + timeline).
#[derive(Clone, Default)]
pub(crate) struct LiveTurn {
    /// Bumped on every progress event so the 16ms UI tick can tell "nothing
    /// new" apart from "there is something to show" without cloning the whole
    /// live output first.
    pub(super) revision: u64,
    pub(super) status: String,
    /// 当前发言人（`姓名 · 角色`），由 `Progress::Speaking` 声明：状态行的每一句
    /// 进度都带这个名字（`前端工程师 · 前端实现 正在调用模型（第 18 轮 · deepseek-chat）…`），
    /// 直到下一位员工接手。普通对话、还没声明时是 `None`。
    pub(super) speaker: Option<String>,
    /// 同上，员工 id：状态行的头像据此换成这位员工。
    pub(super) speaker_id: Option<String>,
    /// Status line of the tool that is currently running (`正在执行 …`), kept so
    /// a heartbeat can append the elapsed / silent time to it. Empty when no
    /// tool is running.
    pub(super) tool_status: String,
    /// 状态行的「等待」版本：这条命令正在等其他对话释放构建锁时换成它
    /// （`待其他对话释放后验证：cargo build --offline…`）。只有验证命令才有，
    /// 空表示这步不会等其他对话。
    pub(super) tool_wait_status: String,
    /// Shared with the UI: the tick clones the `Arc` (a refcount bump) instead
    /// of the whole timeline, and `apply_live_progress` clones on write only
    /// when the UI is still holding the previous snapshot.
    pub(super) output: Arc<LiveOutput>,
    /// Latest plan published by the model in this turn (plan mode).
    pub(super) plan: Option<Vec<chat::PlanStep>>,
    /// Mode the agent switched to mid-turn (e.g. edit -> plan once the model
    /// published a plan); applied to the conversation by the UI.
    pub(super) mode: Option<ChatMode>,
    /// Token usage accumulated in this turn (provider-reported).
    pub(super) usage: crate::model::api::Usage,
    /// Usage of the latest model call of this turn: the only one that
    /// describes the size of a single request (context occupancy / cache hit).
    pub(super) last_usage: crate::model::api::Usage,
    /// Model calls made in this turn.
    pub(super) model_calls: u64,
    /// Latest context report of the agent loop: the request it sent and the
    /// complete request that was cut down from it.
    pub(super) context: Option<chat::ContextFootprint>,
    /// Provider prompt tokens of the last main request, paired with the sent /
    /// complete estimates of that same round — the anchor of the occupancy.
    pub(super) paired_prompt: u64,
    pub(super) paired_sent: u64,
    pub(super) paired_full: u64,
    /// Tokens of earlier history that compaction left out of this turn's
    /// requests.
    pub(super) compacted_tokens: u64,
    /// Messages of the earlier history that were summarized away in this turn
    /// because the conversation no longer fitted the model window.
    pub(super) summarized: usize,
    /// Messages that were dropped without a summary (the summary call failed).
    pub(super) dropped: usize,
    /// 设计稿固定规则：这一轮最新写出（或更新过）的设计稿预览页（相对产物目录的
    /// 路径）。UI 每帧看到它就自动打开预览，于是稿子在需求确认弹窗之前就已经在
    /// 用户眼前了。
    pub(super) draft: Option<String>,
}

/// Provider usage and context info of one finished turn, handed to
/// [`App::finish_agent_turn`].
#[derive(Clone, Default)]
pub(crate) struct TurnStats {
    pub(super) usage: crate::model::api::Usage,
    pub(super) last_usage: crate::model::api::Usage,
    pub(super) model_calls: u64,
    pub(super) context: Option<chat::ContextFootprint>,
    pub(super) paired_prompt: u64,
    pub(super) paired_sent: u64,
    pub(super) paired_full: u64,
    pub(super) summarized: usize,
    pub(super) dropped: usize,
}

/// Maximum characters kept in the live preview of a running tool call. A
/// long-running command can print far more than fits on screen, and only the
/// tail is useful while it runs.
pub(crate) const LIVE_PREVIEW_CHARS: usize = 4_000;

/// Keep only the tail of a live tool preview so the buffered output stays
/// bounded while the command is still printing.
pub(crate) fn clamp_live_preview(preview: &mut String) {
    let total = preview.chars().count();
    if total <= LIVE_PREVIEW_CHARS {
        return;
    }
    let keep = LIVE_PREVIEW_CHARS.saturating_sub(1);
    let tail: String = preview.chars().skip(total - keep).collect();
    *preview = format!("…{tail}");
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
pub(crate) fn apply_live_progress(turn: &mut LiveTurn, event: &crate::agent::Progress) {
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
        crate::agent::Progress::RunningTool {
            name,
            detail,
            category,
        } => {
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
            // 「正在执行-编译验证：cargo build --offline…」之外的备选文案：
            // 等其他对话释放构建锁时状态行换成这一句（发言人前缀与它保持一致）。
            turn.tool_wait_status = with_speaker(
                turn.speaker.as_deref(),
                running_tool_status(name, detail, category.as_deref()).waiting,
            );
        }
        crate::agent::Progress::ToolOutput { text } => {
            if let Some(trace) = output.current_traces.last_mut() {
                trace.preview.push_str(text);
                clamp_live_preview(&mut trace.preview);
            }
        }
        crate::agent::Progress::ToolHeartbeat {
            elapsed_secs,
            silent_secs,
            waiting,
        } => {
            // A long command that prints nothing (a cold `cargo build`, a `grep`
            // over the whole tree) must not look frozen: append how long it has
            // been running — and how long it has been quiet — to its status.
            // 等另一个对话释放构建锁时换成「待其他对话释放后验证（已等待 …）」。
            if !turn.tool_status.is_empty() {
                turn.status = heartbeat_status(
                    &turn.tool_status,
                    &turn.tool_wait_status,
                    *elapsed_secs,
                    *silent_secs,
                    *waiting,
                );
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
        crate::agent::Progress::Speaking { id, name, .. } => {
            // 员工（或群聊里的组长）声明「现在是我在说」：只更新下面那行状态，
            // 不往时间线里插卡片（发言结束后会作为一条独立消息落进对话记录）。
            // 之后这一轮的所有进度都挂在这位员工名下。
            turn.speaker = (!name.trim().is_empty()).then(|| name.clone());
            turn.speaker_id = (!id.trim().is_empty()).then(|| id.clone());
        }
        crate::agent::Progress::PlanUpdated { steps } => {
            turn.plan = Some(steps.clone());
        }
        crate::agent::Progress::ModeChanged { mode } => {
            turn.mode = Some(*mode);
        }
        crate::agent::Progress::ModelUsage {
            round,
            usage,
            calls,
        } => {
            turn.usage.add(usage);
            turn.model_calls = turn.model_calls.saturating_add(*calls);
            // Only a request of the main loop describes this conversation's
            // context: round 0 is the compaction summary call or a 团队协作
            // member's own loop, whose prompt tokens are not this chat's size.
            if *round >= 1 {
                turn.last_usage = usage.clone();
                if usage.prompt_tokens > 0 {
                    if let Some(footprint) = turn.context {
                        turn.paired_prompt = usage.prompt_tokens;
                        turn.paired_sent = footprint.sent.total;
                        turn.paired_full = footprint.full.total;
                    }
                }
            }
        }
        // 外部 CLI 的一轮（codex 的 turn.completed）：累计值进累计统计，摊出来的
        // 单次用量当这条对话的上下文占用（和内置模型的 `ModelUsage` 分开走，因为
        // CLI 报的累计值不能直接当一次请求的大小）。
        crate::agent::Progress::CliUsage {
            total,
            last,
            calls,
        } => {
            turn.usage.add(total);
            turn.model_calls = turn.model_calls.saturating_add(*calls);
            if last.prompt_tokens > 0 {
                turn.last_usage = last.clone();
            }
        }
        crate::agent::Progress::ContextEstimate {
            total,
            breakdown,
            full_total,
            full_breakdown,
        } => {
            // Compaction runs before the loop, so the history it took out of
            // this turn's requests is already known and is added back to the
            // complete request: the conversation still carries it.
            let compacted = turn.compacted_tokens;
            let mut full = *full_breakdown;
            full.history = full.history.saturating_add(compacted);
            turn.context = Some(chat::ContextFootprint {
                sent: chat::ContextEstimate {
                    total: *total,
                    breakdown: *breakdown,
                },
                full: chat::ContextEstimate {
                    total: full_total.saturating_add(compacted),
                    breakdown: full,
                },
                compacted,
            });
        }
        crate::agent::Progress::ContextCompacted {
            summarized,
            dropped,
            removed_tokens,
        } => {
            turn.summarized = turn.summarized.saturating_add(*summarized);
            turn.dropped = turn.dropped.saturating_add(*dropped);
            turn.compacted_tokens = turn.compacted_tokens.max(*removed_tokens);
        }
        crate::agent::Progress::DraftPublished { name } => {
            // 设计稿固定规则：这一轮刚出完设计稿，UI 下一帧就把预览打开给用户看。
            turn.draft = Some(name.clone());
        }
    }
    let status = progress_text(event, turn.speaker.as_deref());
    if !status.is_empty() {
        turn.status = status;
        // "A tool is running" is the only status a heartbeat may extend; every
        // other one means the running tool (if any) is over.
        if matches!(event, crate::agent::Progress::RunningTool { .. }) {
            turn.tool_status = turn.status.clone();
        } else {
            turn.tool_status.clear();
            turn.tool_wait_status.clear();
        }
    }
    turn.revision = turn.revision.wrapping_add(1);
}

/// Move the thinking and text streamed so far into a finished round segment,
/// leaving the current round's tool calls in place. Used when a tool call
/// starts, so the text the model already produced keeps its place above it.
pub(crate) fn close_live_text_segment(output: &mut LiveOutput) {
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

/// 状态行的发言人前缀：`前端工程师 · 前端实现 正在调用模型（第 18 轮 · deepseek-chat）…`。
/// 没有发言人（这一轮没有协作、也没声明过发言人）或文案为空时原样返回；文案里
/// 本来就已经点了这位的名（比如协作成员的卡片状态「正在执行 前端工程师 · 前端
/// 实现：…」）时也不再重复加前缀。
pub(crate) fn with_speaker(speaker: Option<&str>, status: String) -> String {
    match speaker {
        Some(name) if !name.trim().is_empty() && !status.is_empty() => {
            if status.contains(name) {
                status
            } else {
                format!("{name} {status}")
            }
        }
        _ => status,
    }
}

/// 「正在调用模型」的文案：带上这次请求实际用的模型名（`deepseek-chat`），用户
/// 一眼看得出当前是哪个模型在答。模型名未知（空串）时只报轮次。
pub(crate) fn calling_model_text(round: usize, model: &str) -> String {
    let model = model.trim();
    if model.is_empty() {
        crate::trf!(
            "正在调用模型（第 {round} 轮）…",
            "Calling model (round {round})…"
        )
    } else {
        crate::trf!(
            "正在调用模型（第 {round} 轮 · {model}）…",
            "Calling model (round {round} · {model})…"
        )
    }
}

/// 状态行文案。`speaker` 是当前发言人（`姓名 · 角色`，见
/// [`crate::agent::Progress::Speaking`]）：员工单聊 / 群聊里每一句进度都带上
/// 是谁在说，群聊里成员轮换、组长接手时名字跟着换。`Speaking` 自己就是发言人
/// 的声明，不再重复加前缀。
pub(crate) fn progress_text(
    event: &crate::agent::Progress,
    speaker: Option<&str>,
) -> String {
    match event {
        crate::agent::Progress::CallingModel { round, model } => with_speaker(
            speaker,
            calling_model_text(*round, model),
        ),
        crate::agent::Progress::RunningTool {
            name,
            detail,
            category,
        } => with_speaker(
            speaker,
            running_tool_status(name, detail, category.as_deref()).base,
        ),
        crate::agent::Progress::Speaking { name, detail, .. } => {
            if detail.trim().is_empty() {
                crate::trf!("{name} 正在思考…", "{name} is thinking…")
            } else {
                crate::trf!(
                    "{name} 正在发言（{detail}）…",
                    "{name} is speaking ({detail})…"
                )
            }
        }
        crate::agent::Progress::ToolDone { trace } => {
            let summary = trace.summary();
            with_speaker(
                speaker,
                crate::trf!(
                    "已完成 {summary}，正在继续…",
                    "Finished {summary}, continuing…"
                ),
            )
        }
        crate::agent::Progress::ContextCompacted {
            summarized,
            dropped,
            ..
        } => with_speaker(
            speaker,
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
            },
        ),
        crate::agent::Progress::ModeChanged { mode } => with_speaker(
            speaker,
            crate::trf!(
                "已切换到{}模式，正在制定执行计划…",
                "Switched to {} mode, preparing the plan…",
                mode.label()
            ),
        ),
        crate::agent::Progress::DraftPublished { name } => with_speaker(
            speaker,
            crate::trf!(
                "已生成设计稿 {name}，正在为你打开预览…",
                "Design draft {name} published, opening the preview…"
            ),
        ),
        // Streamed fragments are collected by the agent and shown once the
        // turn finishes; keep the last visible status line unchanged.
        crate::agent::Progress::ContentDelta { .. }
        | crate::agent::Progress::ReasoningDelta { .. }
        | crate::agent::Progress::ToolOutput { .. }
        | crate::agent::Progress::ToolHeartbeat { .. }
        | crate::agent::Progress::PlanUpdated { .. }
        | crate::agent::Progress::ModelUsage { .. }
        | crate::agent::Progress::CliUsage { .. }
        | crate::agent::Progress::ContextEstimate { .. } => String::new(),
    }
}

/// 状态行底文：`base` 是「正在执行 …」，`waiting` 是「等其他对话释放后验证 …」
/// （空表示这一步不会等其他对话）。心跳只在这两句之上追加耗时。
pub(crate) struct ToolStatusText {
    pub(crate) base: String,
    pub(crate) waiting: String,
}

/// Status line of the tool that is running (`正在执行 run_command：cargo build…`).
///
/// 验证命令（编译 / 测试 / 类型检查 / lint，`category` 有值）换一种说法：
/// `正在执行-编译验证：cargo build --offline…` —— 名字写死成分类，用户一眼
/// 看出这是「编译测试」而不是「调用工具」；另一个对话正占着构建锁时再换成
/// `待其他对话释放后验证：cargo build --offline…`。
pub(crate) fn running_tool_status(
    name: &str,
    detail: &str,
    category: Option<&str>,
) -> ToolStatusText {
    let tail = if detail.is_empty() {
        String::new()
    } else {
        format!("：{detail}")
    };
    match category {
        Some(category) => ToolStatusText {
            base: crate::trf!(
                "正在执行-{category}{tail}…",
                "Running {category}{tail}…",
                category = category,
                tail = tail
            ),
            waiting: crate::trf!(
                "待其他对话释放后验证{tail}…",
                "Waiting for another chat to release the build lock{tail}…",
                tail = tail
            ),
        },
        None => ToolStatusText {
            base: if detail.is_empty() {
                crate::trf!("正在执行 {name}…", "Running {name}…")
            } else {
                crate::trf!(
                    "正在执行 {name}：{detail}…",
                    "Running {name}: {detail}…",
                    name = name,
                    detail = detail
                )
            },
            waiting: String::new(),
        },
    }
}

/// Compact elapsed time for the heartbeat: `42s`, `1m23s`, `1h02m`.
pub(crate) fn format_elapsed_secs(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m{:02}s", secs / 60, secs % 60)
    } else {
        format!("{}h{:02}m", secs / 3600, (secs % 3600) / 60)
    }
}

/// How long a command must be quiet before the status line says so. Below this
/// the heartbeat only appends the running time.
pub(crate) const SILENT_HINT_SECS: u64 = 3;

/// Running-tool status with the heartbeat appended: how long the tool has been
/// running and — once it has been quiet for a few seconds — how long since it
/// last printed anything, so a slow command never looks frozen.
///
/// `waiting_for_peer` 时这条命令其实没在跑，而是在等另一个对话释放构建锁
/// （项目闸门或 cargo 自己的 `Blocking waiting for file lock …`）：这时换成
/// `wait_base`（`待其他对话释放后验证…`）并只报已经等了多久，「无新输出」那句
/// 提示要藏起来 —— 等待本身就是没有输出，说出来只会让人以为卡死了。
pub(crate) fn heartbeat_status(
    base: &str,
    wait_base: &str,
    elapsed_secs: u64,
    silent_secs: u64,
    waiting_for_peer: bool,
) -> String {
    let elapsed = format_elapsed_secs(elapsed_secs);
    if waiting_for_peer {
        let target = if wait_base.is_empty() { base } else { wait_base };
        return crate::trf!(
            "{target}（已等待 {elapsed}）",
            "{target} (waiting for {elapsed})",
            target = target,
            elapsed = elapsed
        );
    }
    if silent_secs >= SILENT_HINT_SECS {
        let silent = format_elapsed_secs(silent_secs);
        crate::trf!(
            "{base}（已运行 {elapsed}，{silent} 无新输出）",
            "{base} (running for {elapsed}, no output for {silent})",
            base = base,
            elapsed = elapsed,
            silent = silent
        )
    } else {
        crate::trf!(
            "{base}（已运行 {elapsed}）",
            "{base} (running for {elapsed})",
            base = base,
            elapsed = elapsed
        )
    }
}

/// A failed turn whose automatic retry is still counting down: it counts as
/// executing (its chat-list row spins). A retry state without a countdown only
/// offers the manual "重试" button — nothing is running, nothing spins.
pub(crate) fn retry_counting_down(state: &RetryState) -> bool {
    state.seconds_left.is_some()
}

impl App {
    pub(crate) fn start_agent_turn(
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
        // Conversation scope: keys the file fingerprints that guard writes
        // against edits made by other conversations in the same project.
        let scope_for_task = conversation_id.clone();
        // 团队协作: when the conversation has it on, the project's enabled AI
        // team members answer in parallel first and the lead agent merges.
        let roster = self.team_roster_for_turn(&conversation_id);
        let chinese = self
            .chat
            .conversation(&conversation_id)
            .map(reply_language_is_chinese)
            .unwrap_or(false);
        // A fresh turn starts from the mode the user currently has selected;
        // from then on the handle is live so mid-turn switches apply at once.
        let live = self.live_permission(&conversation_id, permission);
        live.set(permission);
        // 员工群聊：先由成员依次发言（可以互相 @），再由组长带着群聊记录落地执行。
        // 单聊不走这里——单聊的那位员工就是执行者，人格化提示词已写进 messages。
        let roster_of_conversation = self.roster_of_conversation(&conversation_id).to_vec();
        let group = self
            .chat
            .conversation(&conversation_id)
            .filter(|conv| conv.kind.is_group())
            .map(|conv| {
                let members: Vec<crate::agent::team::Teammate> = conv
                    .team_members_of_kind(&roster_of_conversation)
                    .into_iter()
                    .map(teammate_of)
                    .collect();
                let executor = conv
                    .team_lead(&roster_of_conversation)
                    .map(teammate_of)
                    .or_else(|| members.first().cloned())
                    .unwrap_or_else(|| crate::agent::team::Teammate {
                        id: String::new(),
                        name: crate::ui::i18n::tr("助手", "Assistant").to_string(),
                        role: String::new(),
                        desc: String::new(),
                    });
                let request = last_user_text(conv).unwrap_or_default();
                let transcript = group_transcript(conv, &roster_of_conversation);
                (members, executor, request, transcript)
            });
        if let Some((members, executor, request, transcript)) = group {
            let capture = self.capture_context_for(&conversation_id);
            self.launch_agent_turn(
                conversation_id,
                config,
                target,
                permission,
                mode,
                None,
                move |cancel, progress| {
                    let run = crate::agent::team::run_group(
                        &scope_for_task,
                        &config_for_task,
                        &target_for_task,
                        live,
                        mode,
                        messages,
                        &members,
                        &executor,
                        &transcript,
                        &request,
                        chinese,
                        capture,
                        cancel,
                        progress,
                    )?;
                    Ok(run.result)
                },
                window,
                cx,
            );
            return;
        }
        let capture = self.capture_context_for(&conversation_id);
        // 这一轮协作的组长（AI 团队模式 / 拉群协作，见 `collab_lead`）：成员汇报
        // 并入之后由它声明发言人，状态行与运行中的头像都归到它名下。没有协作成员
        // 时是 `None`，状态行保持主 agent 的无名进度。
        let lead = self.chat.conversation(&conversation_id).and_then(|conv| {
            collab_lead(conv, self.roster_of_conversation(&conversation_id), &roster)
        });
        // 这条对话选的智能体档案的工具白名单（`None` = 默认工具集）。
        let allowed_tools = self.agent_allowed_tools(&conversation_id);
        self.launch_agent_turn(
            conversation_id,
            config,
            target,
            permission,
            mode,
            None,
            move |cancel, progress| {
                run_turn_with_team(
                    &scope_for_task,
                    &config_for_task,
                    &target_for_task,
                    live,
                    mode,
                    messages,
                    &roster,
                    lead.as_ref(),
                    chinese,
                    capture,
                    allowed_tools,
                    cancel,
                    progress,
                )
            },
            window,
            cx,
        );
    }

    /// 一轮的簿记：在 agent 真正开跑之前记好「之前是什么样」。
    ///
    /// * 每轮检查点（[`crate::workspace::checkpoint`]）：这一轮第一次写某个文件
    ///   之前抓一份前镜像，之后可以一键回到这一轮之前。
    /// * 对话影分支（[`crate::workspace::conv_branch`]）：第一次在这条对话上干活
    ///   时把此刻的 `HEAD` 记成基线；这一轮改过的文件会被记进
    ///   `aiapp/conv-<id>`，最后可以导出补丁 / 接受 / 丢弃。
    ///
    /// 远程工作区没有本地路径，两项都跳过（`local_path()` 返回 `None`）。
    fn begin_turn_bookkeeping(&self, conversation_id: &str, turn: u64, target: &WorkspaceTarget) {
        let Some(root) = target.local_path() else {
            return;
        };
        let label = self
            .chat
            .conversation(conversation_id)
            .and_then(last_user_text)
            .unwrap_or_default();
        crate::workspace::checkpoint::begin_turn(root, conversation_id, turn, &label);
        crate::workspace::conv_branch::ensure(root, conversation_id);
    }

    /// 一轮结束的簿记：把这一轮的前镜像落盘，把本对话的改动记成一次分支提交，并在
    /// `auto_stage`（`prefs.auto_stage_ai`）开着时把这些改动 `git add` 进暂存区。
    ///
    /// 只在真的写过文件时才留下东西（没写的轮次不留空检查点）。任何失败都只是
    /// 少了一个「万一要回滚」的保险，绝不影响对话本身。
    ///
    /// 暂存的名单取本应用这一轮的改动登记（[`crate::workspace::app_edits`]，本地 /
    /// 远程都记）并在取出时清空：撤销暂存过的旧文件不会被下一轮重新放回暂存区。
    ///
    /// 整段放后台线程：检查点写完盘还要跑五次 git（`read-tree` / `add` /
    /// `write-tree` / `commit-tree` / `update-ref`），在本仓库实测一次约 65ms，
    /// 放在 UI 线程上就是「每轮任务结束卡一下」的其中一块。分支信息与检查点列表
    /// 都是渲染时现读磁盘的；暂存真的改了东西时再取一次快照（`refresh_git`），没
    /// 改就只通知重画。远程工作区没有检查点 / 影分支，只做暂存那一段（走 SSH）。
    fn spawn_end_turn_bookkeeping(
        &mut self,
        conversation_id: &str,
        turn: u64,
        target: &WorkspaceTarget,
        auto_stage: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 不管开没开自动暂存都要把登记取空：否则之后打开开关时，会把很久以前的改动
        // 一口气暂存进来。
        let changed = crate::workspace::app_edits::take(&target.project_key(), conversation_id);
        let files = if auto_stage { changed } else { Vec::new() };
        let target = target.clone();
        if target.local_path().is_none() && files.is_empty() {
            // 远程工作区没有检查点 / 影分支要落盘，也没有要暂存的文件：什么都不用做。
            return;
        }
        let conversation_id = conversation_id.to_string();
        let task = cx.background_spawn(async move {
            if let Some(root) = target.local_path() {
                let recorded = crate::workspace::checkpoint::end_turn(root, &conversation_id, turn);
                if recorded.is_none() {
                    if crate::workspace::checkpoint::active_turn(&conversation_id) == Some(turn) {
                        // 这一轮确实开过、但一个文件都没写：把它从进行中的表里清掉，免得下一
                        // 次 `note_write` 把前镜像挂到一轮早就结束的记录上。
                        crate::workspace::checkpoint::abort_turn(&conversation_id);
                    }
                } else {
                    let _ = crate::workspace::conv_branch::record(root, &conversation_id);
                }
            }
            // AI 改完的文件直接进暂存区（prefs.auto_stage_ai，默认开）：Git 面板里它们
            // 落在「暂存的更改」里，点提交就行，不用先手动暂存。只暂存这条对话这一轮
            // 自己改过的文件，别的对话与用户手改的文件保持原样；本地 / 远程同一套。
            if files.is_empty() {
                return 0;
            }
            target.stage_workspace_files(&files)
        });
        cx.spawn_in(window, async move |this, cx| {
            let staged = task.await;
            let _ = this.update_in(cx, move |this, window, cx| {
                // 暂存改了「暂存 / 未暂存」分区：重新取一次快照，否则面板还停在暂存
                // 之前的列表上（回合收尾那次刷新可能比这里的 git add 先跑完）。
                if staged > 0 {
                    this.refresh_git(window, cx);
                } else {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Get (or create) the live permission handle of a conversation.
    pub(crate) fn live_permission(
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
    pub(crate) fn launch_agent_turn<F>(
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
        self.publish_active_chats();
        self.chat_turn_seq += 1;
        let turn = self.chat_turn_seq;
        self.chat_turn.insert(conversation_id.clone(), turn);
        // 每轮检查点（A）：这一轮第一次写某个文件之前，把它的旧内容存下来，于是
        // 任何时候都能「回到这一轮之前」。对话影分支（B）：第一次在这条对话上
        // 动手时把当前 HEAD 记成基线，这一轮改过的文件之后会被记到
        // `aiapp/conv-<id>` 分支上，可导出补丁 / 接受 / 丢弃。
        self.begin_turn_bookkeeping(&conversation_id, turn, &target);
        // 设计稿固定规则：记下这一轮开始前项目产物目录里有哪些 HTML 预览页，收尾时
        // 对比出这一轮新出的设计稿预览页，自动打开给用户看。
        match crate::preview::drafts::draft_dir(&target) {
            Some(dir) => {
                self.chat_preview_slots.insert(
                    conversation_id.clone(),
                    crate::preview::drafts::preview_slots(&dir),
                );
            }
            None => {
                self.chat_preview_slots.remove(&conversation_id);
            }
        }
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
        // 员工单聊 / 员工群聊：这一轮一开始就有发言人（单聊是那位员工，群聊是组长；
        // 群聊里成员随后会各自声明，组长接手落地时再声明一次自己）。把发言人写进
        // 起始状态，状态行从第一句进度起就带着「姓名 · 角色」，不会只剩一句没有
        // 署名的「正在调用模型（第 18 轮 · deepseek-chat）…」。
        let opening_speaker = self.opening_speaker_of(&conversation_id);
        let opening_status = opening_speaker.as_ref().map(|speaker| {
            progress_text(
                &crate::agent::Progress::Speaking {
                    id: speaker.id.clone(),
                    name: speaker.label(),
                    detail: String::new(),
                },
                None,
            )
        });
        self.chat_status.insert(
            conversation_id.clone(),
            opening_status.clone().unwrap_or_else(|| {
                crate::ui::i18n::tr("正在准备请求…", "Preparing request…").to_string()
            }),
        );
        self.chat_live.remove(&conversation_id);

        type ProgressCallback = Arc<dyn Fn(crate::agent::Progress) + Send + Sync>;
        // 起始的 live 状态就带上发言人，之后每条进度都挂在这位员工名下。
        let mut opening_turn = LiveTurn::default();
        if let Some(speaker) = &opening_speaker {
            opening_turn.speaker = Some(speaker.label());
            opening_turn.speaker_id =
                (!speaker.id.trim().is_empty()).then(|| speaker.id.clone());
            opening_turn.status = opening_status.unwrap_or_default();
        }
        let live_slot = Arc::new(Mutex::new(opening_turn));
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
                            paired_prompt: guard.paired_prompt,
                            paired_sent: guard.paired_sent,
                            paired_full: guard.paired_full,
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
            let mut reveal = crate::chat::live::LiveReveal::default();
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
            // 这一轮已经自动打开过的设计稿预览页：同一张只打开一次，换了新的
            // 一版（v2）才再打开。
            let mut draft_opened: Option<String> = None;
            let draft_target = target.clone();
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(crate::chat::live::REVEAL_TICK_MS))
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
                // 设计稿固定规则：这一轮刚写出（或更新过）设计稿预览页，立刻打开给
                // 用户看 —— 不要等到整轮结束，那时模型的需求确认弹窗早就弹出来了。
                let draft = live
                    .draft
                    .filter(|name| draft_opened.as_deref() != Some(name.as_str()));
                if !live.status.is_empty()
                    || !live.output.is_empty()
                    || live.plan.is_some()
                    || live.mode.is_some()
                    || context.is_some()
                    || draft.is_some()
                {
                    let cid = conversation_id.clone();
                    let status = live.status;
                    let plan = live.plan;
                    let switched_mode = live.mode;
                    let output = live.output;
                    let speaker_id = live.speaker_id;
                    let draft_target = draft_target.clone();
                    if let Some(name) = draft.as_ref() {
                        draft_opened = Some(name.clone());
                    }
                    let _ = this.update_in(cx, move |this, window, cx| {
                        if this.chat_turn.get(&cid).copied() != Some(turn) {
                            return;
                        }
                        // 设计稿固定规则：稿子一出来就打开预览，用户先看到稿子，
                        // 之后才轮到模型弹出需求确认弹窗。
                        if let Some(name) = draft.as_deref() {
                            this.open_design_draft(&draft_target, name, window, cx);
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
                            // Record the plan belongs to: the reply this turn
                            // writes into — an existing message when continuing
                            // after a confirmation, otherwise the one about to
                            // be appended at the end of the transcript.
                            let plan_record = this.chat_turn_message.get(&cid).copied().or_else(
                                || {
                                    this.chat
                                        .conversation(&cid)
                                        .map(|conv| conv.messages.len())
                                },
                            );
                            // 这份计划是谁的：员工单聊 / 群聊 / 点名协作里的那位员工，
                            // 普通对话是主 agent（`None`）。
                            let speaker = this.plan_owner_of(&cid);
                            if let Some(conv) = this.chat.conversation_mut(&cid) {
                                let already = conv.plan_slots().iter().any(|slot| {
                                    slot.speaker == speaker
                                        && slot.steps == steps
                                        && plan_record.is_none_or(|record| {
                                            slot.message == Some(record)
                                        })
                                });
                                if !already {
                                    conv.set_plan(speaker, steps, plan_record);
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
                            speaker_id,
                        };
                        let live_changed = match this.chat_live.get(&cid) {
                            Some(prev) => {
                                !Arc::ptr_eq(&prev.output, &view.output)
                                    || prev.content_shown != view.content_shown
                                    || prev.reasoning_shown != view.reasoning_shown
                                    || prev.speaker_id != view.speaker_id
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

    pub(crate) fn continue_agent_turn(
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
        let scope_for_task = conversation_id.clone();
        // Reuse the live handle: it may already hold a newer mode than the one
        // captured when the confirmation card was created.
        let live = self.live_permission(&conversation_id, permission);
        let current = live.get();
        let target_message = self.continuation_target(&conversation_id, message_index);
        // 项目能力沉淀：权限确认之后续跑的这一轮同样可以沉淀（与自动开关一致）。
        let capture = self.capture_context_for(&conversation_id);
        let allowed_tools = self.agent_allowed_tools(&conversation_id);
        self.launch_agent_turn(
            conversation_id,
            config,
            target,
            current,
            mode,
            target_message,
            move |cancel, progress| {
                crate::agent::continue_after_write_with_live_permission_scoped(
                    &scope_for_task,
                    &config_for_task,
                    &target_for_task,
                    live,
                    mode,
                    pending,
                    decision,
                    capture,
                    allowed_tools,
                    cancel,
                    progress,
                )
            },
            window,
            cx,
        );
    }

    pub(crate) fn continue_question_turn(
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
        let scope_for_task = conversation_id.clone();
        let live = self.live_permission(&conversation_id, permission);
        let current = live.get();
        let answer = answer.trim().to_string();
        let target_message = self.continuation_target(&conversation_id, message_index);
        let capture = self.capture_context_for(&conversation_id);
        let allowed_tools = self.agent_allowed_tools(&conversation_id);
        self.launch_agent_turn(
            conversation_id,
            config,
            target,
            current,
            mode,
            target_message,
            move |cancel, progress| {
                crate::agent::continue_after_question_with_live_permission_scoped(
                    &scope_for_task,
                    &config_for_task,
                    &target_for_task,
                    live,
                    mode,
                    pending,
                    &answer,
                    capture,
                    allowed_tools,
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
    pub(crate) fn interrupt_conversation(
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
        self.publish_active_chats();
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
    pub(crate) fn stop_ai_message(&mut self, cx: &mut Context<Self>) {
        let Some(conversation_id) = self.chat.active_conversation.clone() else {
            return;
        };
        if !self.interrupt_conversation(
            &conversation_id,
            Some(crate::ui::i18n::tr(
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

    /// Whether a spinner is on screen: a chat turn in flight, a failed turn
    /// waiting for its automatic retry, a remote connection being tested, or a
    /// Git panel action / AI commit message still on its way.
    pub(crate) fn spinner_running(&self) -> bool {
        self.has_running_chat_turn()
            || self.remote.testing
            || self
                .git
                .repo_ui
                .values()
                .any(|ui| ui.busy || ui.message_pending)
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
    pub(crate) fn ensure_spin_ticker(&mut self, cx: &mut Context<Self>) {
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
    pub(crate) fn finish_agent_turn(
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
        // 一轮结束的簿记（检查点落盘 + 影分支提交）：放在「这一轮是否被顶掉」的
        // 判断之前 —— 被顶掉的那一轮只要写过文件，它的前镜像同样要留住。
        self.spawn_end_turn_bookkeeping(
            &conversation_id,
            turn,
            &ws_target,
            self.prefs.auto_stage_ai,
            window,
            cx,
        );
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
        self.publish_active_chats();
        self.chat_live.remove(&conversation_id);
        self.chat_context_live.remove(&conversation_id);
        // 这一轮开始前产物目录里的 HTML 预览页快照：收尾时对比用，用完就从内存里删掉。
        let preview_before = self
            .chat_preview_slots
            .remove(&conversation_id)
            .unwrap_or_default();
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
                // 项目能力沉淀：这一轮自动落盘的规则 / 记忆在这里记账（agent 线程写不了
                // chat store），返回的提示条挂到这条回复上（建议条、已落盘的、失败的）。
                let notices = self.commit_captures(&conversation_id, &outcome.captures, cx);
                // AI 记入项目的需求 / 待办：同样在这里记账（agent 线程写不了 chat
                // store），返回的提示条挂到这条回复上，用户点「撤销」可删掉条目。
                let item_notices =
                    self.commit_item_notices(&conversation_id, &outcome.item_notices, cx);
                // 这条回复是哪位员工说的：群聊 / 单聊里才有人设，普通对话为 None。
                let speaker: Option<String> = outcome.speaker.clone().or_else(|| {
                    self.chat
                        .conversation(&conversation_id)
                        .and_then(|conv| match &conv.kind {
                            chat::TeamChatKind::Direct { member } => Some(member.clone()),
                            _ => None,
                        })
                });
                // 本轮其他成员（群聊成员 / 团队协作成员）的发言先作为独立消息落进
                // 记录，再写组长的回复：这样聊天区能看到「谁说了什么」（头像 + 姓名），
                // 即使组长因为权限确认而中断续跑，这些发言也不会丢。成员自己发布的
                // 执行计划挂在那条消息上，输入框上方的计划面板按员工分组显示。
                if !outcome.group_messages.is_empty() {
                    if let Some(conv) = self.chat.conversation_mut(&conversation_id) {
                        for message in &outcome.group_messages {
                            conv.messages.push(AiMessage::ai_from(
                                message.member.id.clone(),
                                message.text.clone(),
                            ));
                            if let Some(steps) = message.plan.clone() {
                                let index = conv.messages.len() - 1;
                                conv.set_plan(
                                    Some(message.member.id.clone()),
                                    steps,
                                    Some(index),
                                );
                            }
                        }
                        conv.updated_at = chat::now_ms();
                    }
                }
                if let Some(question) = outcome.pending_question {
                    let question_text = question.question.clone();
                    let options = question.options.clone();
                    // 设计稿固定规则：需求确认弹窗弹出来之前，先把这一轮新出的设计稿
                    // 打开给用户看（轮次进行中已经打开过一次就不再抢焦点），并把这张
                    // 稿子挂到确认卡片上 —— 卡片上有「查看设计稿」的入口，用户不会
                    // 找不到稿子在哪儿。
                    let draft = self.fresh_design_draft(&ws_target, &preview_before);
                    if let Some(name) = draft.as_deref() {
                        self.open_design_draft(&ws_target, name, window, cx);
                    }
                    // 确认卡片跟着两张确认走（已有回复的续问、新起一条回复），所以
                    // 先拼好再分别用，`draft` 的入口不会漏掉任何一边。
                    let confirmation = || {
                        let base =
                            RequirementConfirmation::requirement(question_text.clone(), options.clone());
                        match draft.as_deref() {
                            Some(name) => base.with_draft(name),
                            None => base,
                        }
                    };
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
                                msg.set_pending_confirmation(confirmation());
                                msg.commit_prompt = false;
                                conv.updated_at = chat::now_ms();
                            }
                            _ => {
                                let mut msg = AiMessage::ai(outcome.text).with_speaker(speaker.clone());
                                append_rounds(&mut msg, rounds, &outcome.reasoning);
                                msg.set_pending_confirmation(confirmation());
                                conv.messages.push(msg);
                                conv.updated_at = chat::now_ms();
                                message_index = Some(conv.messages.len() - 1);
                            }
                        }
                    }
                    if let Some(message_index) = message_index {
                        self.attach_captures(&conversation_id, Some(message_index), &notices);
                        self.attach_item_notices(
                            &conversation_id,
                            Some(message_index),
                            &item_notices,
                        );
                        self.pending_question.insert(
                            conversation_id.clone(),
                            PendingQuestion {
                                conversation_id: conversation_id.clone(),
                                message_index,
                                config,
                                target: ws_target.clone(),
                                permission,
                                mode,
                                pending: question,
                            },
                        );
                    }
                    if outcome.wrote_files && self.ws.target() == ws_target {
                        self.auto_refresh_workspace(window, cx);
                    }
                    self.record_turn_context(&conversation_id, &turn_stats);
                    // 停下来等用户回答需求确认：也叫一声，用户可能正走开等着。
                    self.alert_task_finished(
                        &conversation_id,
                        crate::core::notify::TaskAlert::WaitingConfirmation,
                        window,
                    );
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
                        crate::ui::i18n::tr("工作区操作", "workspace actions").to_string()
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
                    let highlights = confirmation_highlights(&question, &commands);
                    // 自动编辑模式下弹出来的只有高危命令：卡片改用带范围的操作栏
                    // （允许一次 / 始终允许（本对话 · 始终）/ 拒绝（本次 · 本对话 ·
                    // 始终））。「每次询问」的卡片照旧是「允许 / 拒绝」两个选项。
                    let current_permission = self
                        .chat_permission
                        .get(&conversation_id)
                        .map(|live| live.get())
                        .unwrap_or(permission);
                    let scoped = current_permission == PermissionMode::AutoEdit;
                    // 之前选过「拒绝 · 本对话 / 始终」：这次不再问，卡片直接记成拒绝。
                    let deny_forever = self.prefs.deny_high_risk_commands;
                    let deny_chat = self
                        .chat
                        .conversation(&conversation_id)
                        .is_some_and(|conv| conv.deny_high_risk);
                    let auto_deny = scoped && (deny_forever || deny_chat);
                    let confirmation = if scoped {
                        RequirementConfirmation::permission(question, Vec::new())
                            .with_highlights(highlights)
                            .with_scoped_choices()
                    } else {
                        let options = if only_commands {
                            vec![
                                crate::ui::i18n::tr("允许执行", "Run").to_string(),
                                crate::ui::i18n::tr("拒绝执行", "Deny").to_string(),
                            ]
                        } else {
                            vec![
                                crate::ui::i18n::tr("允许修改", "Allow changes").to_string(),
                                crate::ui::i18n::tr("拒绝修改", "Deny changes").to_string(),
                            ]
                        };
                        RequirementConfirmation::permission(question, options)
                            .with_highlights(highlights)
                    };
                    let confirmation = if auto_deny {
                        let answer = if deny_forever {
                            crate::app::DENY_FOREVER.label()
                        } else {
                            crate::app::DENY_CHAT.label()
                        };
                        confirmation.resolved_with(answer)
                    } else {
                        confirmation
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
                                msg.set_pending_confirmation(confirmation.clone());
                                msg.commit_prompt = false;
                                conv.updated_at = chat::now_ms();
                            }
                            _ => {
                                let mut msg = AiMessage::ai(outcome.text).with_speaker(speaker.clone());
                                append_rounds(&mut msg, rounds, &outcome.reasoning);
                                msg.set_pending_confirmation(confirmation.clone());
                                conv.messages.push(msg);
                                conv.updated_at = chat::now_ms();
                                message_index = Some(conv.messages.len() - 1);
                            }
                        }
                    }
                    if let Some(message_index) = message_index {
                        self.attach_captures(&conversation_id, Some(message_index), &notices);
                        self.attach_item_notices(
                            &conversation_id,
                            Some(message_index),
                            &item_notices,
                        );
                        let pending_writes = PendingWrites {
                            conversation_id: conversation_id.clone(),
                            message_index,
                            config,
                            target: ws_target.clone(),
                            permission,
                            mode,
                            pending,
                        };
                        if auto_deny {
                            // 已选择「拒绝 · 本对话 / 始终」：不等用户点，卡片已经记成
                            // 已确认，这一轮以拒绝继续（模型可以换个做法）。
                            if outcome.wrote_files && self.ws.target() == ws_target {
                                self.auto_refresh_workspace(window, cx);
                            }
                            self.record_turn_context(&conversation_id, &turn_stats);
                            self.mark_chat_dirty(cx);
                            self.continue_agent_turn(
                                pending_writes,
                                crate::agent::PendingDecision::Deny(None),
                                window,
                                cx,
                            );
                            cx.notify();
                            return;
                        }
                        self.pending_writes.insert(conversation_id.clone(), pending_writes);
                    }
                    if outcome.wrote_files && self.ws.target() == ws_target {
                        self.auto_refresh_workspace(window, cx);
                    }
                    self.record_turn_context(&conversation_id, &turn_stats);
                    // 停下来等权限确认（写文件 / 执行命令）：同样提醒一声。
                    self.alert_task_finished(
                        &conversation_id,
                        crate::core::notify::TaskAlert::WaitingConfirmation,
                        window,
                    );
                    self.mark_chat_dirty(cx);
                    cx.notify();
                    return;
                }

                let wrote_files = outcome.wrote_files;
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
                            conv.updated_at = chat::now_ms();
                        }
                        _ => {
                            let mut msg = AiMessage::ai(outcome.text).with_speaker(speaker.clone());
                            append_rounds(&mut msg, rounds, &outcome.reasoning);
                            conv.messages.push(msg);
                            conv.updated_at = chat::now_ms();
                        }
                    }
                }
                self.attach_captures(&conversation_id, target, &notices);
                self.attach_item_notices(&conversation_id, target, &item_notices);
                // The reply is complete: flag a green dot unless the user is
                // watching this conversation right now.
                self.flag_finished_conversation(&conversation_id);
                // 回复完成：提示音 + 系统通知（用户正看着这条对话时不打扰）。
                self.alert_task_finished(
                    &conversation_id,
                    crate::core::notify::TaskAlert::Reply,
                    window,
                );
                self.record_turn_context(&conversation_id, &turn_stats);
                self.mark_chat_dirty(cx);
                if wrote_files {
                    if self.ws.target() == ws_target {
                        // Refresh the explorer / Git panel **off the UI thread**
                        // and hand the per-file change summary to the reply that
                        // just wrote files. Both run in the background snapshot:
                        // on the UI thread this was `git status` plus one
                        // `git diff` per changed file — up to ~2s on a repo with
                        // a few dozen dirty files, right at the end of every
                        // turn.
                        self.spawn_workspace_refresh(Some(conversation_id.clone()), window, cx);
                    } else {
                        // The user switched project while this turn was running:
                        // the panels must not be touched, but the reply still
                        // gets its change summary.
                        self.spawn_offline_patch_summary(
                            ws_target.clone(),
                            conversation_id.clone(),
                            cx,
                        );
                    }
                }
                // 设计稿固定规则：这一轮在项目产物目录写出了新的（或更新过）HTML
                // 预览页，就在浏览器面板里自动打开给用户看 —— 出完稿就停在这里等
                // 用户说「实现」（agent 那一侧的守卫同时拦住了实现代码的修改）。
                // 轮次进行中已经打开过一次的稿子不会重复打开（不抢用户的焦点）。
                if let Some(name) = self.fresh_design_draft(&ws_target, &preview_before) {
                    self.open_design_draft(&ws_target, &name, window, cx);
                }
                cx.notify();
            }
            Err(err) => {
                let cancelled = err == crate::model::api::REQUEST_CANCELLED;
                let text = if cancelled {
                    crate::ui::i18n::tr(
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
                // A failed reply gets an automatic retry with exponential
                // backoff (or a manual retry button once automatic retries are
                // exhausted). Continuation failures after a confirmation keep
                // their old behaviour.
                let prior_attempts = prior_retry
                    .as_ref()
                    .filter(|state| Some(state.message_index) == error_index)
                    .map(|state| state.auto_attempts);
                let retryable = !cancelled
                    && match prior_attempts {
                        Some(_) => true,
                        None => target.is_none(),
                    };
                // 限流错误多给几次机会：整分钟窗口不会在 5 秒内重新打开。
                let max_attempts = if crate::model::api::is_rate_limit_error(&err) {
                    AUTO_RETRY_MAX_RATE_LIMIT
                } else {
                    AUTO_RETRY_MAX
                };
                // 这一轮失败后还会自动重试吗？会的话就不提醒（等重试的结果）。
                let mut will_retry = false;
                if let Some(message_index) = error_index.filter(|_| retryable) {
                    let attempts = prior_attempts.unwrap_or(0);
                    let seconds_left = if attempts < max_attempts {
                        Some(retry_delay_secs(attempts, &err))
                    } else {
                        None
                    };
                    will_retry = seconds_left.is_some();
                    self.chat_retry.insert(
                        conversation_id.clone(),
                        RetryState {
                            message_index,
                            auto_attempts: attempts,
                            seconds_left,
                            max_attempts,
                            timer_id: 0,
                        },
                    );
                    if will_retry {
                        self.schedule_retry_countdown(conversation_id.clone(), window, cx);
                    }
                }
                if !cancelled && !will_retry {
                    // 失败且自动重试用尽了：同样提醒一声，用户可能正在等结果。
                    self.alert_task_finished(
                        &conversation_id,
                        crate::core::notify::TaskAlert::Failed,
                        window,
                    );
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
    pub(crate) fn record_turn_context(&mut self, conversation_id: &str, stats: &TurnStats) {
        // Size of the conversation text as it stands now: the growth that is
        // added on top of the provider anchor later is measured from here.
        let local_estimate = self
            .estimate_conversation_context(conversation_id)
            .map(|estimate| estimate.total)
            .unwrap_or(0);
        let Some(conv) = self.chat.conversation_mut(conversation_id) else {
            return;
        };
        if let Some(footprint) = stats.context {
            conv.stats.last_breakdown = footprint.sent.breakdown;
            conv.stats.last_full_breakdown = footprint.full.breakdown;
            conv.stats.last_message_count = conv.messages.len();
        }
        conv.stats.last_summarized = stats.summarized;
        conv.stats.last_dropped = stats.dropped;
        conv.stats.record_context_anchor(
            stats.paired_prompt,
            stats.paired_sent,
            stats.paired_full,
            local_estimate,
            conv.messages.len(),
        );
    }

    /// Retry the failed model call of the active conversation right away.
    pub(crate) fn retry_failed_ai_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
                    auto_attempts: u32::MAX,
                    seconds_left: None,
                    max_attempts: AUTO_RETRY_MAX,
                    timer_id: 0,
                },
            );
        }
        self.start_retry(&conversation_id, window, cx);
        cx.notify();
    }

    /// Tick the retry countdown of a failed turn once per second and launch
    /// the retry when it reaches zero.
    pub(crate) fn schedule_retry_countdown(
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

    pub(crate) fn start_retry(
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
                crate::ui::i18n::tr(
                    "尚未配置可用的大模型 API（设置 → 大模型 API）。",
                    "No usable model API is configured (Settings → Model API).",
                )
                .to_string(),
            );
            cx.notify();
            return;
        };
        let target = self.conversation_workspace_target(conversation_id);
        let project_context = self.memory_prompt_context(conversation_id);
        let (root_label, prompt_root) = self.conversation_prompt_root(conversation_id);
        let artifacts_label = self.conversation_artifacts_label(conversation_id);
        let roster_for_prompt = self.roster_of_conversation(conversation_id).to_vec();
        let agent_for_prompt = self.conversation_agent(conversation_id);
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
            let messages = build_agent_messages_excluding_with_agent(
                conv,
                &roster_for_prompt,
                &root_label,
                Some(message_index),
                &project_context,
                artifacts_label.as_deref(),
                prompt_root.as_deref(),
                agent_for_prompt.as_ref(),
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
        let scope_for_task = conversation_id.to_string();
        let roster = self.team_roster_for_turn(conversation_id);
        let chinese = self
            .chat
            .conversation(conversation_id)
            .map(reply_language_is_chinese)
            .unwrap_or(false);
        let live = self.live_permission(conversation_id, permission);
        live.set(permission);
        let capture = self.capture_context_for(conversation_id);
        // 重试同样由这一轮协作的组长声明发言人（与首轮一致）。
        let lead = self.chat.conversation(conversation_id).and_then(|conv| {
            collab_lead(conv, self.roster_of_conversation(conversation_id), &roster)
        });
        let allowed_tools = self.agent_allowed_tools(conversation_id);
        self.launch_agent_turn(
            conversation_id.to_string(),
            config,
            target,
            permission,
            mode,
            Some(message_index),
            move |cancel, progress| {
                run_turn_with_team(
                    &scope_for_task,
                    &config_for_task,
                    &target_for_task,
                    live,
                    mode,
                    messages,
                    &roster,
                    lead.as_ref(),
                    chinese,
                    capture,
                    allowed_tools,
                    cancel,
                    progress,
                )
            },
            window,
            cx,
        );
    }

    /// Start a fresh model turn for the conversation from its current messages.
    pub(crate) fn start_model_turn_for_conversation(
        &mut self,
        conversation_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let config = self.model_config_for_conversation(&conversation_id);
        let Some(config) = config else {
            if let Some(conv) = self.chat.conversation_mut(&conversation_id) {
                conv.messages.push(AiMessage::ai(crate::ui::i18n::tr(
                    "尚未配置可用的大模型 API（设置 → 大模型 API），无法继续执行。请先配置 API Key。",
                    "No usable model API is configured (Settings → Model API), so the task cannot continue. Configure an API key first.",
                )));
                conv.updated_at = chat::now_ms();
            }
            self.mark_chat_dirty(cx);
            self.dev_notice = Some(
                crate::ui::i18n::tr(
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
                crate::ui::i18n::tr(
                    "AI 正在回复，请稍候…",
                    "The AI is still replying, please wait…",
                )
                .to_string(),
            );
            cx.notify();
            return;
        }
        let target = self.conversation_workspace_target(&conversation_id);
        self.chat_retry.remove(&conversation_id);
        let project_context = self.memory_prompt_context(&conversation_id);
        let (root_label, prompt_root) = self.conversation_prompt_root(&conversation_id);
        let artifacts_label = self.conversation_artifacts_label(&conversation_id);
        let roster_for_prompt = self.roster_of_conversation(&conversation_id).to_vec();
        let agent_for_prompt = self.conversation_agent(&conversation_id);
        let (permission, mode, messages) = {
            let Some(conv) = self.chat.conversation_mut(&conversation_id) else {
                return;
            };
            conv.updated_at = chat::now_ms();
            let permission = conv.permission;
            let mode = conv.mode;
            let messages = build_agent_messages_with_agent(
                conv,
                &roster_for_prompt,
                &root_label,
                &project_context,
                artifacts_label.as_deref(),
                prompt_root.as_deref(),
                agent_for_prompt.as_ref(),
            );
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
}
