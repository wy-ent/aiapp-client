//! 团队协作（team collaboration）：把一条请求并行派给项目 AI 团队的每位已启用
//! 成员，再把众人的结论交给主 agent 汇总落地。
//!
//! 与单 agent 循环的分工：
//! * **成员**：每个成员是一次独立的子 agent 循环，只有 `list_files` / `read_file`
//!   两个只读工具，上下文与主对话互不可见（上下文隔离正是并行成员的价值）。
//!   成员之间也互不可见，因此不存在写冲突。
//! * **主 agent**：拿到全员汇报后按会话当前的权限 / 模式推进——写文件、跑命令
//!   仍然走确认卡与 `fs_guard` 的路径锁 + CAS 校验，并行阶段天然没有写操作。
//!
//! 这里只管编排；单成员循环由 [`super::run_sub_agent`] 提供，工具集与只读约束
//! 在 `agent/mod.rs` 的 `sub_agent` 模式里统一收口。

use std::sync::atomic::AtomicBool;

use serde_json::Value;

use crate::core::prefs::ModelConfig;
use crate::workspace::target::WorkspaceTarget;

use super::{make_preview, run_sub_agent, Progress, ProgressSink};

/// 同时开工的成员数上限。6 个成员一起上会瞬间打满进程的请求闸门（并发上限 3
/// + 最小间隔 150ms），把整分钟的配额一次写掉；分批跑的总耗时差不多，峰值却只有
/// 2 路。
const MAX_PARALLEL_MEMBERS: usize = 2;

/// 单个成员报告进主 agent 上下文的字符上限。成员往往是「读了一堆文件后的一段
/// 长总结」，全员拼起来足以把主 agent 的首轮输入顶到触发历史压缩；截断后主 agent
/// 仍然知道结论，需要细节时自己读那一个文件即可。
const MEMBER_REPORT_CHARS: usize = 600;

/// One member of the project's AI team, as handed to the runner: owned strings
/// resolved from the (i18n) team configuration by the caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Teammate {
    pub id: String,
    pub name: String,
    pub role: String,
    pub desc: String,
}

impl Teammate {
    /// Label used on the timeline card (`小码 · 前端实现`).
    pub fn label(&self) -> String {
        if self.role.trim().is_empty() {
            self.name.clone()
        } else {
            format!("{} · {}", self.name, self.role)
        }
    }
}

/// One member's answer, in roster order for the merged report.
#[derive(Clone, Debug)]
pub struct MemberReport {
    pub member: Teammate,
    /// Final answer of the member (empty when the member loop failed).
    pub text: String,
    /// Failure reason when the member loop did not finish.
    pub error: Option<String>,
    /// 这位成员自己发布的执行计划（`update_plan` 最后一次的完整步骤表）。它只
    /// 是一段只读元信息，会显示在输入框上方、标着这位员工的名字。
    pub plan: Option<Vec<crate::chat::PlanStep>>,
}

impl MemberReport {
    pub fn failed(&self) -> bool {
        self.error.is_some()
    }
}

/// Run every member in parallel and return their reports in roster order.
///
/// `base_messages` is the request the main agent would send (system prompt +
/// history + the user's request); members get the request plus a short tail of
/// the recent conversation, never the whole history.
pub fn run_members(
    scope: &str,
    config: &ModelConfig,
    target: &WorkspaceTarget,
    base_messages: &[Value],
    cancel: &AtomicBool,
    progress: &ProgressSink,
    roster: &[Teammate],
    chinese: bool,
) -> Vec<MemberReport> {
    if roster.is_empty() {
        return Vec::new();
    }
    let task = last_user_text(base_messages);
    let tail = context_tail(base_messages);
    let root = target.display_root();
    // One placeholder per member in roster order, so the timeline lists the team
    // in a stable order however the answers interleave. The same label/detail
    // pair is reused by the `ToolDone` event, which replaces the placeholder.
    let details: Vec<String> = roster
        .iter()
        .map(|member| clip(&task, 40, member))
        .collect();
    for (member, detail) in roster.iter().zip(&details) {
        progress(Progress::RunningTool {
            name: member.label(),
            detail: detail.clone(),
            // 群聊员工的发言不是命令，没有「编译验证」这类分类。
            category: None,
        });
    }

    // Batches of at most MAX_PARALLEL_MEMBERS: the process-wide rate gate would
    // queue the extra requests anyway, but holding the burst back keeps one
    // team turn from writing off a whole minute of the quota (and eating a 429).
    let mut reports: Vec<MemberReport> = Vec::with_capacity(roster.len());
    for chunk in roster.chunks(MAX_PARALLEL_MEMBERS) {
        let part: Vec<MemberReport> = std::thread::scope(|spawn| {
            let handles: Vec<_> = chunk
                .iter()
                .map(|member| {
                    let member = member.clone();
                    let task = task.clone();
                    let tail = tail.clone();
                    let root = root.clone();
                    spawn.spawn(move || {
                        // 这位员工自己的记忆：按当前请求挑几条塞进它的系统提示
                        // （并行阶段只读，读盘不写工作区）。
                        let memory = member_memory(&member, target, &task);
                        let messages =
                            member_messages(&member, &root, &task, &tail, chinese, &memory);
                        // 成员的其它工具调用属于它自己的私有循环（不进用户的时间线），
                        // 只有它发布的执行计划要收下来，挂在这位员工名下显示。
                        let plan: std::sync::Arc<
                            std::sync::Mutex<Option<Vec<crate::chat::PlanStep>>>,
                        > = std::sync::Arc::new(std::sync::Mutex::new(None));
                        let plan_slot = plan.clone();
                        let sink = move |event: Progress| {
                            if let Progress::PlanUpdated { steps } = event {
                                *plan_slot.lock().unwrap_or_else(|err| err.into_inner()) =
                                    Some(steps);
                            }
                        };
                        match run_sub_agent(
                            &member_scope(scope, &member),
                            config,
                            target,
                            messages,
                            cancel,
                            &sink,
                        ) {
                            Ok(result) => {
                                // Count the tokens the member really spent and
                                // the calls it took (its own loop may have run
                                // several rounds).
                                progress(Progress::ModelUsage {
                                    round: 0,
                                    usage: result.usage.clone(),
                                    calls: result.model_calls.max(1),
                                });
                                MemberReport {
                                    member,
                                    text: result.text,
                                    error: None,
                                    plan: plan.lock().unwrap_or_else(|err| err.into_inner()).take(),
                                }
                            }
                            Err(err) => MemberReport {
                                member,
                                text: String::new(),
                                error: Some(err),
                                plan: None,
                            },
                        }
                    })
                })
                .collect();
            handles
                .into_iter()
                .zip(chunk.iter())
                .map(|(handle, member)| {
                    handle.join().unwrap_or_else(|_| MemberReport {
                        member: member.clone(),
                        text: String::new(),
                        error: Some(
                            crate::ui::i18n::tr(
                                "成员执行异常终止",
                                "The member crashed while working",
                            )
                            .to_string(),
                        ),
                        plan: None,
                    })
                })
                .collect()
        });
        reports.extend(part);
    }

    for (report, detail) in reports.iter().zip(&details) {
        progress(Progress::ToolDone {
            trace: report_trace(report, detail),
        });
    }
    reports
}

/// Trace shown on the timeline card of one member.
fn report_trace(report: &MemberReport, detail: &str) -> crate::chat::ToolTrace {
    let mut trace = crate::chat::ToolTrace::new(report.member.label(), detail);
    trace.kind = crate::chat::ToolKind::Team;
    trace.target = report.member.label();
    trace.failed = report.failed();
    let body = match &report.error {
        Some(err) => format!("Error: {err}"),
        None => report.text.clone(),
    };
    trace.preview = make_preview(&body);
    trace
}

/// Merge the member reports into the request the main agent is about to send.
///
/// The report is appended to the last user message instead of being sent as a
/// second user turn: some providers require strictly alternating roles, and the
/// lead agent must see the request and the team's findings as one turn.
/// Returns `false` when there is nothing to merge.
pub fn merge_reports(messages: &mut [Value], reports: &[MemberReport], chinese: bool) -> bool {
    let Some(block) = report_block(reports, chinese) else {
        return false;
    };
    let Some(last_user) = messages
        .iter_mut()
        .rev()
        .find(|message| message["role"] == "user")
    else {
        return false;
    };
    append_user_text(last_user, &block);
    true
}

/// 把一段文字接到某个 user 消息上：正文是字符串就拼在后面；是带图片的多模态数组
/// （见 `app::prompt` 的视觉附件）就往数组里加一段文字，不能换成纯文本把图片挤掉。
fn append_user_text(message: &mut Value, block: &str) {
    match message.get_mut("content") {
        Some(Value::Array(parts)) => parts.push(serde_json::json!({ "type": "text", "text": block })),
        _ => {
            let current = message["content"].as_str().unwrap_or_default();
            message["content"] = Value::String(format!("{current}\n\n{block}"));
        }
    }
}

/// The report block handed to the lead agent, or `None` when no member reported
/// anything useful.
fn report_block(reports: &[MemberReport], chinese: bool) -> Option<String> {
    let usable: Vec<&MemberReport> = reports
        .iter()
        .filter(|report| !report.failed() && !report.text.trim().is_empty())
        .collect();
    if usable.is_empty() {
        return None;
    }
    let mut out = String::new();
    if chinese {
        out.push_str(
            "===== 团队协作结果 =====\n以下是你团队成员并行完成的调研（他们只能读取工作区，不会改文件，也看不到本对话历史）。请据此推进任务：直接落地实现，不要重复已经确认的调研；有分歧时以你的判断为准。\n",
        );
    } else {
        out.push_str(
            "===== Team collaboration results =====\nYour AI team looked into the request in parallel (they can only read the workspace: they cannot edit files and cannot see this conversation). Use their findings to carry out the task: implement directly instead of re-investigating what they already confirmed, and use your own judgement where they disagree.\n",
        );
    }
    for report in &usable {
        out.push_str(&format!(
            "\n===== {}（{}）=====\n{}\n",
            report.member.name,
            report.member.role,
            clip_chars(report.text.trim(), MEMBER_REPORT_CHARS)
        ));
    }
    Some(out)
}

/// 截断到 `limit` 个字符，超出时补省略号（按字符计，不切坏多字节）。
fn clip_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit).collect();
    out.push('…');
    out
}

/// Scope key of one member: file fingerprints recorded by a member must not
/// stand in for the main agent's own read-before-write discipline.
fn member_scope(scope: &str, member: &Teammate) -> String {
    format!("{scope}#team:{}", member.id)
}

/// System prompt of one member: its role, the workspace root and the read-only
/// constraint. Kept separate from the main prompt on purpose — plan-mode and
/// write-tool instructions do not apply to a member.
fn member_system_prompt(member: &Teammate, root_label: &str, chinese: bool) -> String {
    let desc = member.desc.trim();
    let mut out = format!(
        "You are {} ({}){}, a member of the AI team of a project inside the aiapp desktop client.\n\
         Workspace root: {root_label}\n\
         The lead agent asked you to look into the request below, in parallel with the other team members.\n\
         You can only inspect the workspace with list_files and read_file. You cannot modify files and cannot run commands.\n\
         Be concrete and brief: what you inspected, what you found, and exactly what you recommend. Do not ask questions—the lead agent does the implementation and the talking.",
        member.name,
        member.role,
        if desc.is_empty() {
            String::new()
        } else {
            format!(" — {desc}")
        },
    );
    if chinese {
        out.push_str("\n语言：用简体中文回答（代码标识符、文件路径与命令保持原样）。");
    } else {
        out.push_str(
            "\nLanguage: answer in the same language as the request below (keep code identifiers, file paths and command names unchanged).",
        );
    }
    out
}

/// The message list of one member: its own system prompt, the user's request,
/// and a short tail of the recent conversation for context.
fn member_messages(
    member: &Teammate,
    root_label: &str,
    task: &str,
    tail: &str,
    chinese: bool,
    memory: &[crate::memory::MemoryEntry],
) -> Vec<Value> {
    let mut user = String::new();
    if !tail.trim().is_empty() {
        if chinese {
            user.push_str("最近的对话（仅供参考）：\n");
        } else {
            user.push_str("Recent conversation (for context only):\n");
        }
        user.push_str(tail.trim());
        user.push_str("\n\n");
    }
    if chinese {
        user.push_str("当前请求：\n");
    } else {
        user.push_str("Current request:\n");
    }
    user.push_str(task.trim());
    vec![
        serde_json::json!({
            "role": "system",
            "content": format!(
                "{}{}",
                member_system_prompt(member, root_label, chinese),
                member_memory_block(memory, chinese),
            ),
        }),
        serde_json::json!({ "role": "user", "content": user }),
    ]
}

/// 这一轮塞进提示的记忆条数上限与字符预算：成员的报告本身就只留 600 字，记忆
/// 再长也没人读，还会把它挤出上下文。
const MEMBER_MEMORY_LIMIT: usize = 8;
const MEMBER_MEMORY_CHARS: usize = 600;

/// 员工这一轮要用上的记忆：读盘 → 按这句请求挑 → 记一次命中。
///
/// 两位员工各自的目录互不相干（`~/.aiapp/employees/<员工键>/memory/`、
/// `<项目根>/.aiapp/memory/employees/<员工键>/`）；远程项目读不到本地仓库里的
/// 那一层，只有用户级。
fn member_memory(
    member: &Teammate,
    target: &WorkspaceTarget,
    query: &str,
) -> Vec<crate::memory::MemoryEntry> {
    let key = crate::memory::employee_key(&member.id);
    let entries = crate::memory::employee_entries(&key, target.local_path());
    if entries.is_empty() {
        return Vec::new();
    }
    let usage = crate::memory::usage_of(&key);
    let now = crate::chat::now_ms();
    let picked = crate::memory::select_for_prompt(
        &entries,
        query,
        Some(&usage),
        now,
        MEMBER_MEMORY_LIMIT,
        MEMBER_MEMORY_CHARS,
    );
    crate::memory::record_hits(
        &key,
        &picked.iter().map(|entry| entry.id.clone()).collect::<Vec<_>>(),
        now,
    );
    picked
}

/// 记忆块：没挑到任何一条时是空的（提示里一个字都不多）。
fn member_memory_block(memory: &[crate::memory::MemoryEntry], chinese: bool) -> String {
    if memory.is_empty() {
        return String::new();
    }
    let mut out = if chinese {
        String::from("\n你在以前的工作里攒下的经验（用得上就用，别照着抄；没用上就当没看见）：\n")
    } else {
        String::from("\nWhat you learned in earlier work (use it when it applies, ignore it otherwise):\n")
    };
    for entry in memory {
        out.push_str(&format!("- {}\n", entry.prompt_line()));
    }
    out
}

/// Text of the last user message (`""` when there is none).
fn last_user_text(messages: &[Value]) -> String {
    messages
        .iter()
        .rev()
        .find(|message| message["role"] == "user")
        .map(crate::chat::message_content_text)
        .unwrap_or_default()
}

/// Short tail of the conversation before the current request: at most two
/// previous turns, each clipped, so a member knows what "刚才那个页面" means
/// without receiving the whole history.
const TAIL_MESSAGES: usize = 2;
const TAIL_CHARS: usize = 400;

fn context_tail(messages: &[Value]) -> String {
    let mut turns: Vec<String> = Vec::new();
    for message in messages.iter().rev() {
        let role = message["role"].as_str().unwrap_or_default();
        if role == "system" || role == "tool" {
            continue;
        }
        // The current request itself is sent separately, so skip the first user
        // message met from the end.
        if role == "user" && turns.is_empty() {
            continue;
        }
        let text = crate::chat::message_content_text(message);
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        let who = if role == "user" { "user" } else { "assistant" };
        let clipped: String = text.chars().take(TAIL_CHARS).collect();
        let ellipsis = if clipped.chars().count() < text.chars().count() {
            "…"
        } else {
            ""
        };
        turns.push(format!("{who}: {clipped}{ellipsis}"));
        if turns.len() >= TAIL_MESSAGES {
            break;
        }
    }
    turns.reverse();
    turns.join("\n")
}

/// Single-line clip used as the tool card detail; falls back to the member's
/// own role when the request is empty.
fn clip(text: &str, limit: usize, member: &Teammate) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    if line.is_empty() {
        return member.role.clone();
    }
    let clipped: String = line.chars().take(limit).collect();
    if clipped.chars().count() < line.chars().count() {
        format!("{clipped}…")
    } else {
        clipped
    }
}

// -------------------------------------------------------------------------
// 员工群聊（group chat）
// -------------------------------------------------------------------------
//
// 与上面的「团队协作」不同：团队协作是普通对话里的只读并行调研阶段；群聊是
// 一条独立的对话（`chat::TeamChatKind::Group`），成员之间有来有回地发言，
// 最后由组长（用户在请求里 `@` 的那位，没点名就是群里第一位）带着群聊记录
// 落地执行——执行仍然走主 agent 的那条路（权限 / 模式 / 确认卡 / 写盘守卫
// 完全复用），所以群聊里也能真的改文件、跑命令。

/// 群聊里一位成员的发言，用来写进对话记录（`AiMessage::speaker`）。
#[derive(Clone, Debug)]
pub struct GroupMessage {
    pub member: Teammate,
    pub text: String,
    /// 这位成员本轮发布的执行计划（见 [`MemberReport::plan`]）。
    pub plan: Option<Vec<crate::chat::PlanStep>>,
}

/// 一次群聊回合的结果：成员们的发言 + 组长（执行者）的落地结果。
pub struct GroupRun {
    /// 本轮成员的发言，按发言顺序。
    pub messages: Vec<GroupMessage>,
    /// 组长的执行结果（`group_messages` 已填好，调用方写记录时直接用）。
    pub result: crate::agent::AgentResult,
}

/// 一次用户请求里群聊成员的发言总数上限（含被 @ 后补发的）。群聊要热闹但也
/// 不能失控：4 次只读发言 + 1 次执行 = 5 路请求，成本可预期。
const MAX_GROUP_STEPS: usize = 4;
/// 同一位成员在同一轮里最多发言次数（首次 + 被 @ 后补一次）。
const MAX_SPEAK_PER_MEMBER: usize = 2;

/// 跑一轮群聊：除组长外的成员依次发言（可以 @ 同伴，被点到的同伴会补一次发言），
/// 然后把群聊记录并入组长的请求里，由组长带着会话的权限 / 模式落地执行。
///
/// `messages` 是组长的消息列表（system + 历史 + 用户最新请求），由调用方按
/// [`crate::chat::Conversation::team_lead`] 的人格化提示词构建好。
#[allow(clippy::too_many_arguments)]
pub fn run_group(
    scope: &str,
    config: &ModelConfig,
    target: &WorkspaceTarget,
    live: crate::chat::LivePermission,
    mode: crate::chat::ChatMode,
    mut messages: Vec<Value>,
    members: &[Teammate],
    executor: &Teammate,
    transcript: &str,
    request: &str,
    chinese: bool,
    capture: super::capture::CaptureContext,
    cancel: &AtomicBool,
    progress: &ProgressSink,
) -> Result<GroupRun, String> {
    let mut spoken: Vec<GroupMessage> = Vec::new();
    // 除组长以外的成员按群内顺序依次发言。
    let mut queue: std::collections::VecDeque<Teammate> = members
        .iter()
        .filter(|member| member.id != executor.id)
        .cloned()
        .collect();
    let mut spoken_count: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    let mut steps = 0usize;
    while let Some(member) = queue.pop_front() {
        if steps >= MAX_GROUP_STEPS || cancel.load(std::sync::atomic::Ordering::Relaxed) {
            break;
        }
        steps += 1;
        progress(Progress::Speaking {
            id: member.id.clone(),
            name: member.label(),
            detail: clip(request, 40, &member),
        });
        let memory = member_memory(&member, target, request);
        let member_requests = group_member_messages(
            &member,
            executor,
            members,
            &target.display_root(),
            request,
            transcript,
            &spoken,
            chinese,
            &memory,
        );
        // 成员的只读调研与它自己的上下文：工具调用不进用户的时间线，只有它发布的
        // 执行计划要收下来，挂在这位员工名下显示。
        let plan: std::sync::Arc<std::sync::Mutex<Option<Vec<crate::chat::PlanStep>>>> =
            std::sync::Arc::new(std::sync::Mutex::new(None));
        let plan_slot = plan.clone();
        let sink = move |event: Progress| {
            if let Progress::PlanUpdated { steps } = event {
                *plan_slot.lock().unwrap_or_else(|err| err.into_inner()) = Some(steps);
            }
        };
        match run_sub_agent(
            &member_scope(scope, &member),
            config,
            target,
            member_requests,
            cancel,
            &sink,
        ) {
            Ok(result) => {
                progress(Progress::ModelUsage {
                    round: 0,
                    usage: result.usage.clone(),
                    calls: result.model_calls.max(1),
                });
                let text = result.text.trim().to_string();
                if text.is_empty() {
                    continue;
                }
                // 被这位成员 @ 到的同伴排到队尾补一次发言，群聊才真的「互相发消息」。
                for mentioned in mentions_in(&text, members) {
                    if mentioned == executor.id || mentioned == member.id {
                        continue;
                    }
                    let who = spoken_count.get(&mentioned).copied().unwrap_or(0);
                    if who >= MAX_SPEAK_PER_MEMBER {
                        continue;
                    }
                    if queue.iter().any(|queued| queued.id == mentioned) {
                        continue;
                    }
                    if let Some(next) = members.iter().find(|m| m.id == mentioned) {
                        queue.push_back(next.clone());
                    }
                }
                *spoken_count.entry(member.id.clone()).or_insert(0) += 1;
                spoken.push(GroupMessage {
                    member,
                    text,
                    plan: plan.lock().unwrap_or_else(|err| err.into_inner()).take(),
                });
            }
            Err(err) => {
                // 取消要立刻上抛；个别成员失败（网络 / 限流）不该拖垮整轮。
                if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    return Err(err);
                }
            }
        }
    }

    merge_group_reports(&mut messages, &spoken, executor, chinese);
    // 成员说完了，接下来由组长带着群聊记录落地执行：先声明一次发言人，之后这一轮
    // 的「正在调用模型（第 N 轮）…」「正在执行 …」都挂在组长名下，状态行不会
    // 退化成一句没有名字的进度。
    progress(Progress::Speaking {
        id: executor.id.clone(),
        name: executor.label(),
        detail: String::new(),
    });
    let mut result = crate::agent::run_with_live_permission_scoped(
        scope, config, target, live, mode, messages, capture, None, cancel, progress,
    )?;
    result.speaker = Some(executor.id.clone());
    result.group_messages = spoken.clone();
    Ok(GroupRun {
        messages: spoken,
        result,
    })
}

/// 文本里 @ 到的群成员 id（按出现顺序，去重）。
fn mentions_in(text: &str, members: &[Teammate]) -> Vec<String> {
    let mut hits: Vec<(usize, String)> = Vec::new();
    for member in members {
        for name in [member.name.as_str(), member.role.as_str()] {
            if name.trim().is_empty() {
                continue;
            }
            if let Some(pos) = text.find(&format!("@{name}")) {
                hits.push((pos, member.id.clone()));
                break;
            }
        }
    }
    hits.sort_by_key(|(pos, _)| *pos);
    let mut out: Vec<String> = Vec::new();
    for (_, id) in hits {
        if !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

/// 群聊成员的 system prompt：自己的人设 + 群里都有谁 + 组长是谁 + 只读约束。
fn group_member_system_prompt(
    member: &Teammate,
    executor: &Teammate,
    members: &[Teammate],
    root_label: &str,
    chinese: bool,
) -> String {
    let roster: Vec<String> = members.iter().map(|m| m.label()).collect();
    let desc = member.desc.trim();
    let mut out = format!(
        "You are {} ({}){}, a member of a group chat of the AI team inside the aiapp desktop client.\n\
         Workspace root: {root_label}\n\
         Group members: {}.\n\
         {} is the group lead: it will carry out the work after everyone has spoken.\n\
         You can only inspect the workspace with list_files and read_file. You cannot modify files and cannot run commands.\n\
         Be concrete and brief: what you looked at, what you found, and what you recommend. \
         Write @<name> when you hand something to a teammate or ask them a question; the teammate you mention will get a chance to answer in this same round. \
         Do not ask the user questions — the lead does the talking and the implementation.",
        member.name,
        member.role,
        if desc.is_empty() {
            String::new()
        } else {
            format!(" — {desc}")
        },
        roster.join("、"),
        executor.label(),
    );
    if chinese {
        out.push_str("\n语言：用简体中文发言（代码标识符、文件路径与命令保持原样）。");
    } else {
        out.push_str(
            "\nLanguage: speak in the same language as the request below (keep code identifiers, file paths and command names unchanged).",
        );
    }
    out
}

/// 一位成员这一轮看到的东西：自己的系统提示、群聊之前的记录、本轮已发过的言、
/// 用户当前的请求。
fn group_member_messages(
    member: &Teammate,
    executor: &Teammate,
    members: &[Teammate],
    root_label: &str,
    request: &str,
    transcript: &str,
    spoken: &[GroupMessage],
    chinese: bool,
    memory: &[crate::memory::MemoryEntry],
) -> Vec<Value> {
    let mut user = String::new();
    if !transcript.trim().is_empty() {
        if chinese {
            user.push_str("群聊之前的记录（仅供参考）：\n");
        } else {
            user.push_str("Earlier in this group chat (for context only):\n");
        }
        user.push_str(transcript.trim());
        user.push_str("\n\n");
    }
    if !spoken.is_empty() {
        if chinese {
            user.push_str("本轮已经发过的言：\n");
        } else {
            user.push_str("Already said in this round:\n");
        }
        for message in spoken {
            user.push_str(&format!(
                "{}: {}\n",
                message.member.label(),
                clip_chars(message.text.trim(), 600)
            ));
        }
        user.push('\n');
    }
    if chinese {
        user.push_str("用户当前的请求：\n");
    } else {
        user.push_str("Current request from the user:\n");
    }
    user.push_str(request.trim());
    vec![
        serde_json::json!({
            "role": "system",
            "content": format!(
                "{}{}",
                group_member_system_prompt(member, executor, members, root_label, chinese),
                member_memory_block(memory, chinese),
            ),
        }),
        serde_json::json!({ "role": "user", "content": user }),
    ]
}

/// 把群聊记录并进组长的最后一个 user 消息里（与 [`merge_reports`] 同样的理由：
/// 有些服务端要求 user / assistant 严格交替，不能多出一轮）。
pub fn merge_group_reports(
    messages: &mut [Value],
    spoken: &[GroupMessage],
    executor: &Teammate,
    chinese: bool,
) -> bool {
    let Some(block) = group_block(spoken, executor, chinese) else {
        return false;
    };
    let Some(last_user) = messages
        .iter_mut()
        .rev()
        .find(|message| message["role"] == "user")
    else {
        return false;
    };
    append_user_text(last_user, &block);
    true
}

/// 交给组长的群聊记录块；没人发言时返回 `None`。
fn group_block(spoken: &[GroupMessage], executor: &Teammate, chinese: bool) -> Option<String> {
    let usable: Vec<&GroupMessage> = spoken
        .iter()
        .filter(|message| !message.text.trim().is_empty())
        .collect();
    if usable.is_empty() {
        return None;
    }
    let mut out = String::new();
    if chinese {
        out.push_str(&format!(
            "===== 群聊记录 =====\n以下是群里其他成员对本次请求的发言（他们只能读取工作区，不改文件，也看不到完整对话历史）。你是组长 {}（{}），请你据此推进任务：直接落地实现，不要重复已经确认的调研；有分歧时以你的判断为准。\n",
            executor.name, executor.role
        ));
    } else {
        out.push_str(&format!(
            "===== Group chat log =====\nYour teammates looked into this request in the group chat (they can only read the workspace: they cannot edit files and cannot see the whole conversation). You are the group lead {} ({}): carry out the task from their findings, implement directly instead of re-investigating what they already confirmed, and use your own judgement where they disagree.\n",
            executor.name, executor.role
        ));
    }
    for message in usable {
        out.push_str(&format!(
            "\n<{}>: {}\n",
            message.member.label(),
            clip_chars(message.text.trim(), MEMBER_REPORT_CHARS)
        ));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::{ChatMode, PermissionMode};

    fn member(id: &str, name: &str, role: &str) -> Teammate {
        Teammate {
            id: id.to_string(),
            name: name.to_string(),
            role: role.to_string(),
            desc: format!("{role} 的职责"),
        }
    }

    /// Minimal OpenAI-compatible mock: answers `requests` connections with a
    /// plain assistant reply and returns every request body it received.
    fn mock_model(
        requests: usize,
        reply: &'static str,
    ) -> (String, std::thread::JoinHandle<Vec<String>>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let mut bodies = Vec::new();
            for _ in 0..requests {
                let (mut stream, _) = listener.accept().unwrap();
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
                                if let Some(value) =
                                    line.to_ascii_lowercase().strip_prefix("content-length:")
                                {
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
                bodies.push(String::from_utf8_lossy(&buf).to_string());
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    reply.len(),
                    reply
                );
                stream.write_all(response.as_bytes()).unwrap();
            }
            bodies
        });
        (format!("http://{addr}/v1"), handle)
    }

    fn temp_workspace(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aiapp-team-{tag}-{}-{}",
            std::process::id(),
            crate::chat::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("list.js"), "export const rows = [];\n").unwrap();
        dir
    }

    fn group_member(id: &str, name: &str, role: &str) -> Teammate {
        Teammate {
            id: id.to_string(),
            name: name.to_string(),
            role: role.to_string(),
            desc: format!("{role} 的职责"),
        }
    }

    #[test]
    fn group_chat_lets_members_talk_to_each_other_then_the_lead_executes() {
        use std::sync::atomic::AtomicBool;

        let dir = temp_workspace("group");
        // 3 calls: 小蓝 + 小码 (the mention targets someone already queued) → lead.
        let (base_url, server) = mock_model(
            3,
            r#"{"choices":[{"message":{"role":"assistant","content":"@小码 这块你来补充一下"}}]}"#,
        );
        let config = crate::core::prefs::ModelConfig {
            id: "test".into(),
            base_url,
            api_key: String::new(),
            model: "test-model".into(),
            ..crate::core::prefs::ModelConfig::default()
        };
        let target = WorkspaceTarget::local(dir.clone());
        let lead = member("pm", "小艾", "需求分析");
        let group = vec![
            lead.clone(),
            member("ui", "小蓝", "界面设计"),
            member("fe", "小码", "前端实现"),
        ];
        let messages = vec![
            serde_json::json!({"role": "system", "content": "lead system prompt"}),
            serde_json::json!({"role": "user", "content": "把列表页改成卡片视图"}),
        ];
        let cancel = AtomicBool::new(false);
        let sink = |_: Progress| {};
        let sink: &ProgressSink = &sink;

        let run = run_group(
            "conv-group",
            &config,
            &target,
            crate::chat::LivePermission::new(crate::chat::PermissionMode::AutoEdit),
            crate::chat::ChatMode::Edit,
            messages,
            &group,
            &lead,
            "",
            "把列表页改成卡片视图",
            true,
            crate::agent::capture::CaptureContext::off(),
            &cancel,
            sink,
        )
        .unwrap();
        // 两位非组长成员都发了言，组长最后落地执行。
        assert_eq!(run.messages.len(), 2, "both teammates must speak");
        assert!(run.messages.iter().all(|m| !m.text.trim().is_empty()));
        assert_eq!(run.result.speaker.as_deref(), Some("pm"));
        assert_eq!(run.result.group_messages.len(), 2);

        let bodies = server.join().unwrap();
        assert_eq!(bodies.len(), 3, "two members + the lead execution");
        // Members are read-only and know the group + who the lead is.
        let member_bodies: Vec<&String> = bodies
            .iter()
            .filter(|body| body.contains("a member of a group chat"))
            .collect();
        assert_eq!(member_bodies.len(), 2);
        for body in &member_bodies {
            assert!(body.contains(r#""name":"list_files""#));
            assert!(!body.contains(r#""name":"edit_file""#));
            assert!(!body.contains(r#""name":"run_command""#));
            assert!(body.contains("小艾 · 需求分析"));
        }
        // 第二位发言的成员看到了本轮已经发过的言。
        assert!(member_bodies
            .iter()
            .any(|body| body.contains("本轮已经发过的言")));
        // The lead's request carries the group log and streams with real tools.
        let lead_body = bodies
            .iter()
            .find(|body| body.contains("lead system prompt"))
            .expect("the lead must be called");
        assert!(lead_body.contains("===== 群聊记录 ====="));
        assert!(lead_body.contains("小蓝 · 界面设计"));
        assert!(lead_body.contains(r#""name":"edit_file""#));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// 成员说完之后、组长落地执行之前必须声明一次发言人：状态行的
    /// 「正在调用模型（第 N 轮）…」才带着组长的名字，不会退化成一句没有署名的进度。
    #[test]
    fn group_chat_declares_the_lead_as_speaker_before_it_executes() {
        use std::sync::atomic::AtomicBool;
        use std::sync::{Arc, Mutex};

        let dir = temp_workspace("group-lead-speaker");
        // 两次请求：一位成员发言 + 组长落地执行。
        let (base_url, server) = mock_model(
            2,
            r#"{"choices":[{"message":{"role":"assistant","content":"我来改"}}]}"#,
        );
        let config = crate::core::prefs::ModelConfig {
            id: "test".into(),
            base_url,
            api_key: String::new(),
            model: "test-model".into(),
            ..crate::core::prefs::ModelConfig::default()
        };
        let target = WorkspaceTarget::local(dir.clone());
        let lead = member("pm", "小艾", "需求分析");
        let group = vec![lead.clone(), member("fe", "小码", "前端实现")];
        let messages = vec![
            serde_json::json!({"role": "system", "content": "lead system prompt"}),
            serde_json::json!({"role": "user", "content": "把列表页改成卡片视图"}),
        ];
        let cancel = AtomicBool::new(false);
        let events: Arc<Mutex<Vec<Progress>>> = Arc::new(Mutex::new(Vec::new()));
        let slot = events.clone();
        let sink = move |event: Progress| {
            slot.lock().unwrap_or_else(|err| err.into_inner()).push(event);
        };
        run_group(
            "conv-lead-speaker",
            &config,
            &target,
            crate::chat::LivePermission::new(crate::chat::PermissionMode::AutoEdit),
            crate::chat::ChatMode::Edit,
            messages,
            &group,
            &lead,
            "",
            "把列表页改成卡片视图",
            true,
            crate::agent::capture::CaptureContext::off(),
            &cancel,
            &sink,
        )
        .unwrap();
        let _ = server.join().unwrap();
        let _ = std::fs::remove_dir_all(dir);

        let events = events.lock().unwrap_or_else(|err| err.into_inner());
        let speaking: Vec<(usize, String, String, String)> = events
            .iter()
            .enumerate()
            .filter_map(|(index, event)| match event {
                Progress::Speaking { id, name, detail } => {
                    Some((index, id.clone(), name.clone(), detail.clone()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(speaking.len(), 2, "一位成员 + 组长：{:?}", speaking);
        assert_eq!(speaking[0].1, "fe");
        assert!(!speaking[0].3.trim().is_empty(), "成员发言带着这一步在做什么");
        // 组长在落地执行前声明自己，detail 为空（「正在思考」）。
        assert_eq!(speaking[1].1, "pm");
        assert_eq!(speaking[1].2, "小艾 · 需求分析");
        assert!(speaking[1].3.trim().is_empty());
        // 声明发生在组长自己的模型调用之前。
        let declared_at = speaking[1].0;
        let first_model_call = events
            .iter()
            .enumerate()
            .skip(declared_at)
            .find(|(_, event)| matches!(event, Progress::CallingModel { .. }))
            .map(|(index, _)| index)
            .expect("组长声明之后才会调用模型");
        assert!(declared_at < first_model_call);
    }

    /// 拉群协作 / AI 团队模式（成员只读调研 + 主 agent 落地执行）：成员汇报并入
    /// 之后由组长声明发言人，状态行在它执行期间带着组长的头像与名字，不会退化成
    /// 一句没有署名的「正在调用模型（第 N 轮）…」。
    #[test]
    fn collab_turn_declares_the_lead_as_speaker_before_it_executes() {
        use std::sync::atomic::AtomicBool;
        use std::sync::{Arc, Mutex};

        let dir = temp_workspace("collab-lead-speaker");
        // 两位成员各一次只读调研 + 组长一次落地执行。
        let (base_url, server) = mock_model(
            3,
            r#"{"choices":[{"message":{"role":"assistant","content":"我来改"}}]}"#,
        );
        let config = crate::core::prefs::ModelConfig {
            id: "test".into(),
            base_url,
            api_key: String::new(),
            model: "test-model".into(),
            ..crate::core::prefs::ModelConfig::default()
        };
        let target = WorkspaceTarget::local(dir.clone());
        let lead = member("fe", "小码", "前端实现");
        let roster = vec![lead.clone(), member("qa", "小检", "测试验证")];
        let messages = vec![
            serde_json::json!({"role": "system", "content": "system prompt"}),
            serde_json::json!({"role": "user", "content": "把列表页改成卡片视图"}),
        ];
        let cancel = AtomicBool::new(false);
        let events: Arc<Mutex<Vec<Progress>>> = Arc::new(Mutex::new(Vec::new()));
        let slot = events.clone();
        let sink = move |event: Progress| {
            slot.lock().unwrap_or_else(|err| err.into_inner()).push(event);
        };
        crate::app::run_turn_with_team(
            "conv-collab-speaker",
            &config,
            &target,
            crate::chat::LivePermission::new(crate::chat::PermissionMode::AutoEdit),
            crate::chat::ChatMode::Edit,
            messages,
            &roster,
            Some(&lead),
            true,
            crate::agent::capture::CaptureContext::off(),
            None,
            &cancel,
            &sink,
        )
        .unwrap();
        let _ = server.join().unwrap();
        let _ = std::fs::remove_dir_all(dir);

        let events = events.lock().unwrap_or_else(|err| err.into_inner());
        let speaking: Vec<(usize, String, String, String)> = events
            .iter()
            .enumerate()
            .filter_map(|(index, event)| match event {
                Progress::Speaking { id, name, detail } => {
                    Some((index, id.clone(), name.clone(), detail.clone()))
                }
                _ => None,
            })
            .collect();
        // 只有组长声明一次（成员调研期间不声明，他们并行跑）。
        assert_eq!(speaking.len(), 1, "只有组长声明：{:?}", speaking);
        assert_eq!(speaking[0].1, "fe");
        assert_eq!(speaking[0].2, "小码 · 前端实现");
        assert!(speaking[0].3.trim().is_empty(), "组长接手 = 正在思考");
        // 声明发生在组长自己的模型调用之前，之后每一句进度都挂在它名下。
        let declared_at = speaking[0].0;
        let first_model_call = events
            .iter()
            .enumerate()
            .skip(declared_at)
            .find(|(_, event)| matches!(event, Progress::CallingModel { .. }))
            .map(|(index, _)| index)
            .expect("组长声明之后才会调用模型");
        assert!(declared_at < first_model_call);
    }

    #[test]
    fn a_member_mentioning_a_teammate_gets_a_follow_up_turn() {
        use std::sync::atomic::AtomicBool;

        let dir = temp_workspace("group-mention");
        // 每位成员都回「@小蓝 也看一下」：小蓝排在队首，说完之后被小检 @ 到，
        // 于是排到队尾补一次发言（同一成员最多发言两次）。
        let (base_url, server) = mock_model(
            4,
            r#"{"choices":[{"message":{"role":"assistant","content":"@小蓝 也看一下"}}]}"#,
        );
        let config = crate::core::prefs::ModelConfig {
            id: "test".into(),
            base_url,
            api_key: String::new(),
            model: "test-model".into(),
            ..crate::core::prefs::ModelConfig::default()
        };
        let target = WorkspaceTarget::local(dir.clone());
        let lead = member("pm", "小艾", "需求分析");
        let group = vec![
            lead.clone(),
            member("ui", "小蓝", "界面设计"),
            member("qa", "小检", "测试验证"),
        ];
        let messages = vec![
            serde_json::json!({"role": "system", "content": "lead system prompt"}),
            serde_json::json!({"role": "user", "content": "加个筛选"}),
        ];
        let cancel = AtomicBool::new(false);
        let sink = |_: Progress| {};
        let sink: &ProgressSink = &sink;
        let run = run_group(
            "conv-mention",
            &config,
            &target,
            crate::chat::LivePermission::new(crate::chat::PermissionMode::AutoEdit),
            crate::chat::ChatMode::Edit,
            messages,
            &group,
            &lead,
            "",
            "加个筛选",
            true,
            crate::agent::capture::CaptureContext::off(),
            &cancel,
            sink,
        )
        .unwrap();
        // 小检发言 @ 了小蓝 → 小蓝被排到队尾补一次发言（同一成员最多发言两次）。
        assert_eq!(run.messages.len(), 3);
        let bodies = server.join().unwrap();
        assert_eq!(bodies.len(), 4, "two members + one follow-up + lead");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn group_prompts_describe_the_roster_the_lead_and_the_earlier_speech() {
        let lead = group_member("pm", "小艾", "需求分析");
        let members = vec![
            lead.clone(),
            group_member("fe", "小码", "前端实现"),
        ];
        let spoken = vec![GroupMessage {
            member: lead.clone(),
            text: "@小码 你先看下现有实现".to_string(),
            plan: None,
        }];
        let messages = group_member_messages(
            &members[1],
            &lead,
            &members,
            "/tmp/ws",
            "把列表页改成卡片视图",
            "user: 先建个客户表\nassistant: 已完成",
            &spoken,
            true,
            &[],
        );
        assert_eq!(messages.len(), 2);
        let system = messages[0]["content"].as_str().unwrap();
        assert!(system.contains("小码"));
        assert!(system.contains("前端实现"));
        assert!(system.contains("小艾 · 需求分析"));
        assert!(system.contains("list_files"));
        assert!(!system.contains("edit_file"));
        let user = messages[1]["content"].as_str().unwrap();
        assert!(user.contains("群聊之前的记录"));
        assert!(user.contains("本轮已经发过的言"));
        assert!(user.contains("把列表页改成卡片视图"));
    }

    #[test]
    fn group_log_is_merged_into_the_leads_last_user_message() {
        let lead = group_member("pm", "小艾", "需求分析");
        let spoken = vec![
            GroupMessage {
                member: group_member("ui", "小蓝", "界面设计"),
                text: "建议用卡片 + 抽屉".to_string(),
                plan: None,
            },
            GroupMessage {
                member: group_member("fe", "小码", "前端实现"),
                text: "   ".to_string(),
                plan: None,
            },
        ];
        let mut messages = vec![
            serde_json::json!({"role": "system", "content": "sys"}),
            serde_json::json!({"role": "user", "content": "做个客户跟进表"}),
        ];
        assert!(merge_group_reports(&mut messages, &spoken, &lead, true));
        assert_eq!(messages.len(), 2, "roles stay strictly alternating");
        let content = messages[1]["content"].as_str().unwrap();
        assert!(content.starts_with("做个客户跟进表"));
        assert!(content.contains("===== 群聊记录 ====="));
        assert!(content.contains("小蓝 · 界面设计"));
        // 空发言不进记录块。
        assert!(!content.contains("小码 · 前端实现"));
        // 没人发言：组长的请求保持原样。
        let mut untouched = vec![serde_json::json!({"role": "user", "content": "原样"})];
        assert!(!merge_group_reports(&mut untouched, &[], &lead, true));
        assert_eq!(untouched[0]["content"].as_str().unwrap(), "原样");
    }

    #[test]
    fn mentions_find_members_by_name_or_role_in_order() {
        let members = vec![
            group_member("pm", "小艾", "需求分析"),
            group_member("ui", "小蓝", "界面设计"),
            group_member("fe", "小码", "前端实现"),
        ];
        assert_eq!(mentions_in("@小码 先看，然后 @小蓝 补配色", &members), vec![
            "fe".to_string(),
            "ui".to_string()
        ]);
        assert_eq!(mentions_in("请 @前端实现 来改", &members), vec!["fe".to_string()]);
        assert!(mentions_in("没有点名", &members).is_empty());
    }

    #[test]
    fn members_are_asked_in_parallel_with_read_only_tools_then_merged() {
        use std::sync::atomic::AtomicBool;

        let dir = temp_workspace("parallel");
        let (base_url, server) = mock_model(
            3,
            r#"{"choices":[{"message":{"role":"assistant","content":"成员结论"}}]}"#,
        );
        let config = crate::core::prefs::ModelConfig {
            id: "test".into(),
            base_url,
            api_key: String::new(),
            model: "test-model".into(),
            ..crate::core::prefs::ModelConfig::default()
        };
        let target = WorkspaceTarget::local(dir.clone());
        let mut messages = vec![
            serde_json::json!({"role": "system", "content": "lead system prompt"}),
            serde_json::json!({"role": "user", "content": "把列表页改成卡片视图"}),
        ];
        let roster = vec![member("pm", "小艾", "需求分析"), member("fe", "小码", "前端实现")];
        let cancel = AtomicBool::new(false);
        let sink = |_: Progress| {};
        let sink: &ProgressSink = &sink;

        let reports = run_members(
            "conv-1",
            &config,
            &target,
            &messages,
            &cancel,
            sink,
            &roster,
            true,
        );
        assert_eq!(reports.len(), 2, "every member must report back");
        assert!(reports.iter().all(|report| !report.failed()));
        assert!(reports
            .iter()
            .all(|report| report.text.contains("成员结论")));

        // The lead agent then gets the merged report in the same user turn.
        assert!(merge_reports(&mut messages, &reports, true));
        let merged = messages[1]["content"].as_str().unwrap();
        assert!(merged.contains("把列表页改成卡片视图"));
        assert!(merged.contains("小艾（需求分析）"));
        assert!(merged.contains("小码（前端实现）"));

        // Two member calls + the lead agent's own call.
        let _ = crate::agent::run(
            &config,
            &target,
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            messages,
        )
        .unwrap();
        let bodies = server.join().unwrap();
        // Member requests: read-only tools plus the plan tool (成员可以发布自己的
        // 执行计划，给用户看的计划面板按员工分组), never a write / confirmation /
        // command tool, and never the whole conversation history.
        let member_bodies: Vec<&String> = bodies
            .iter()
            .filter(|body| body.contains("a member of the AI team"))
            .collect();
        assert_eq!(member_bodies.len(), 2);
        for body in &member_bodies {
            assert!(body.contains(r#""name":"list_files""#));
            assert!(body.contains(r#""name":"read_file""#));
            assert!(body.contains(r#""name":"update_plan""#));
            // No write / confirmation / command tool is offered.
            assert!(!body.contains(r#""name":"edit_file""#));
            assert!(!body.contains(r#""name":"write_file""#));
            assert!(!body.contains(r#""name":"request_confirmation""#));
            assert!(!body.contains(r#""name":"run_command""#));
            assert!(!body.contains("lead system prompt"));
        }
        // The lead agent's request carries the team report.
        let lead = bodies
            .iter()
            .find(|body| body.contains("lead system prompt"))
            .expect("the lead agent must be called");
        assert!(lead.contains("===== 团队协作结果 ====="));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_member_that_cannot_be_called_still_leaves_the_lead_agent_working() {
        use std::sync::atomic::AtomicBool;

        let dir = temp_workspace("unreachable");
        // Nothing listens on this port: every member call fails.
        let config = crate::core::prefs::ModelConfig {
            id: "test".into(),
            base_url: "http://127.0.0.1:1/v1".into(),
            api_key: String::new(),
            model: "test-model".into(),
            ..crate::core::prefs::ModelConfig::default()
        };
        let target = WorkspaceTarget::local(dir.clone());
        let mut messages = vec![
            serde_json::json!({"role": "system", "content": "lead system prompt"}),
            serde_json::json!({"role": "user", "content": "把列表页改成卡片视图"}),
        ];
        let roster = vec![member("pm", "小艾", "需求分析")];
        let cancel = AtomicBool::new(false);
        let sink = |_: Progress| {};
        let sink: &ProgressSink = &sink;

        let reports = run_members(
            "conv-2",
            &config,
            &target,
            &messages,
            &cancel,
            sink,
            &roster,
            true,
        );
        assert_eq!(reports.len(), 1);
        assert!(reports[0].failed());
        // Nothing useful was reported: the request goes to the lead unchanged.
        assert!(!merge_reports(&mut messages, &reports, true));
        assert_eq!(
            messages[1]["content"].as_str().unwrap(),
            "把列表页改成卡片视图"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Mock that answers `requests` connections and reports the peak number of
    /// requests it was serving at once. Each answer is delayed a little so
    /// overlapping requests really do overlap.
    fn mock_model_peak_concurrency(
        requests: usize,
        reply: &'static str,
    ) -> (String, std::thread::JoinHandle<(Vec<String>, usize)>) {
        use std::io::{Read, Write};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let live = Arc::new(AtomicUsize::new(0));
            let peak = Arc::new(AtomicUsize::new(0));
            let mut workers = Vec::new();
            for _ in 0..requests {
                let (mut stream, _) = listener.accept().unwrap();
                let live = live.clone();
                let peak = peak.clone();
                workers.push(std::thread::spawn(move || {
                    let current = live.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(current, Ordering::SeqCst);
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
                                    if let Some(value) =
                                        line.to_ascii_lowercase().strip_prefix("content-length:")
                                    {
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
                    std::thread::sleep(std::time::Duration::from_millis(80));
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        reply.len(),
                        reply
                    );
                    stream.write_all(response.as_bytes()).unwrap();
                    live.fetch_sub(1, Ordering::SeqCst);
                    String::from_utf8_lossy(&buf).to_string()
                }));
            }
            let bodies: Vec<String> =
                workers.into_iter().map(|worker| worker.join().unwrap()).collect();
            (bodies, peak.load(Ordering::SeqCst))
        });
        (format!("http://{addr}/v1"), handle)
    }

    #[test]
    fn members_run_in_batches_so_the_quota_is_not_blown_in_one_burst() {
        use std::sync::atomic::AtomicBool;

        let dir = temp_workspace("batches");
        let (base_url, server) = mock_model_peak_concurrency(
            6,
            r#"{"choices":[{"message":{"role":"assistant","content":"成员结论"}}]}"#,
        );
        let config = crate::core::prefs::ModelConfig {
            id: "test".into(),
            base_url,
            api_key: String::new(),
            model: "test-model".into(),
            ..crate::core::prefs::ModelConfig::default()
        };
        let target = WorkspaceTarget::local(dir.clone());
        let messages = vec![
            serde_json::json!({"role": "system", "content": "lead system prompt"}),
            serde_json::json!({"role": "user", "content": "把列表页改成卡片视图"}),
        ];
        let roster: Vec<Teammate> = ["m1", "m2", "m3", "m4", "m5", "m6"]
            .into_iter()
            .map(|id| member(id, id, "角色"))
            .collect();
        let cancel = AtomicBool::new(false);
        let sink = |_: Progress| {};
        let sink: &ProgressSink = &sink;

        let reports = run_members(
            "conv-batch",
            &config,
            &target,
            &messages,
            &cancel,
            sink,
            &roster,
            true,
        );
        // Every member still reports, in roster order.
        assert_eq!(reports.len(), 6);
        assert!(reports.iter().all(|report| !report.failed()));
        let (bodies, peak) = server.join().unwrap();
        assert_eq!(bodies.len(), 6);
        // Never more than two members in flight at once, and the two of a batch
        // really did overlap (otherwise the batching would be serial).
        assert!(
            peak <= 2,
            "at most {MAX_PARALLEL_MEMBERS} members may be in flight, saw {peak}"
        );
        assert!(peak >= 2, "the members of one batch ran serially: {peak}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn long_member_reports_are_clipped_before_reaching_the_lead_agent() {
        let report = MemberReport {
            member: member("fe", "小码", "前端实现"),
            text: "这是一段很长的结论。".repeat(200),
            error: None,
            plan: None,
        };
        let block = report_block(&[report], true).unwrap();
        assert!(block.contains('…'), "the clipped report must say so");
        // The member's text is cut down to MEMBER_REPORT_CHARS: the header plus
        // the person line is well under 260 characters.
        assert!(
            block.chars().count() <= MEMBER_REPORT_CHARS + 260,
            "report block was {} chars",
            block.chars().count()
        );
        // A short report is passed through untouched.
        let short = MemberReport {
            member: member("pm", "小艾", "需求分析"),
            text: "拆成三步。".to_string(),
            error: None,
            plan: None,
        };
        let block = report_block(&[short], true).unwrap();
        assert!(!block.contains('…'));
        assert!(block.contains("拆成三步。"));
    }

    #[test]
    fn member_label_joins_name_and_role() {
        assert_eq!(member("fe", "小码", "前端实现").label(), "小码 · 前端实现");
        let bare = Teammate {
            id: "x".into(),
            name: "小艾".into(),
            role: "  ".into(),
            desc: String::new(),
        };
        assert_eq!(bare.label(), "小艾");
    }

    #[test]
    fn reports_are_merged_into_the_last_user_message() {
        let mut messages = vec![
            serde_json::json!({"role": "system", "content": "sys"}),
            serde_json::json!({"role": "user", "content": "做一个客户跟进表"}),
        ];
        let reports = vec![
            MemberReport {
                member: member("pm", "小艾", "需求分析"),
                text: "拆成三步：列表、表单、统计。".to_string(),
                error: None,
                plan: None,
            },
            MemberReport {
                member: member("fe", "小码", "前端实现"),
                text: "建议用表格 + 侧边抽屉。".to_string(),
                error: None,
                plan: None,
            },
        ];
        assert!(merge_reports(&mut messages, &reports, true));
        // Still one system + one user message: providers that require strictly
        // alternating roles keep working.
        assert_eq!(messages.len(), 2);
        let content = messages[1]["content"].as_str().unwrap();
        assert!(content.starts_with("做一个客户跟进表"));
        assert!(content.contains("===== 团队协作结果 ====="));
        assert!(content.contains("小艾（需求分析）"));
        assert!(content.contains("建议用表格 + 侧边抽屉。"));
    }

    #[test]
    fn failed_or_empty_members_are_left_out_of_the_report() {
        let reports = vec![
            MemberReport {
                member: member("qa", "小检", "测试验证"),
                text: String::new(),
                error: Some("超时".to_string()),
                plan: None,
            },
            MemberReport {
                member: member("ui", "小蓝", "界面设计"),
                text: "   ".to_string(),
                error: None,
                plan: None,
            },
        ];
        assert!(report_block(&reports, true).is_none());
        let mut messages = vec![serde_json::json!({"role": "user", "content": "原始请求"})];
        assert!(!merge_reports(&mut messages, &reports, true));
        assert_eq!(messages[0]["content"].as_str().unwrap(), "原始请求");
    }

    #[test]
    fn member_messages_carry_persona_request_and_tail() {
        let messages = member_messages(
            &member("fe", "小码", "前端实现"),
            "/tmp/ws",
            "把列表页改成卡片视图",
            "user: 先建一个客户表\nassistant: 已完成",
            true,
            &[],
        );
        assert_eq!(messages.len(), 2);
        let system = messages[0]["content"].as_str().unwrap();
        assert!(system.contains("小码"));
        assert!(system.contains("前端实现"));
        assert!(system.contains("list_files"));
        // A member must never be told it can write.
        assert!(!system.contains("edit_file"));
        assert!(!system.contains("update_plan"));
        let user = messages[1]["content"].as_str().unwrap();
        assert!(user.contains("最近的对话"));
        assert!(user.contains("把列表页改成卡片视图"));
    }

    #[test]
    fn member_messages_carry_the_employees_own_memory() {
        let memory = vec![
            crate::memory::MemoryEntry {
                id: "mem_1".to_string(),
                kind: crate::memory::MemoryKind::Lesson,
                title: "先看 .env 再猜端口".to_string(),
                text: "端口在 .env 里的 8080".to_string(),
                tags: vec!["env".to_string()],
                created_at: 1,
                source: "conv1".to_string(),
                auto: true,
                supersedes: String::new(),
                employee: "builtin-fe".to_string(),
            },
            crate::memory::MemoryEntry {
                id: "mem_2".to_string(),
                kind: crate::memory::MemoryKind::Rule,
                title: "不要给这个项目引入新的 UI 库".to_string(),
                text: "只在现有组件里改".to_string(),
                tags: vec!["ui".to_string()],
                created_at: 2,
                source: "conv2".to_string(),
                auto: false,
                supersedes: String::new(),
                employee: "builtin-fe".to_string(),
            },
        ];
        let messages = member_messages(
            &member("fe", "前端工程师", "前端实现"),
            "/tmp/ws",
            "列表页太卡了",
            "",
            true,
            &memory,
        );
        let system = messages[0]["content"].as_str().unwrap();
        assert!(system.contains("攒下的经验"));
        assert!(system.contains("[教训] 先看 .env 再猜端口"));
        assert!(system.contains("[规则] 不要给这个项目引入新的 UI 库"));
        // 没有记忆时提示里一个字都不多。
        let bare = member_messages(
            &member("fe", "前端工程师", "前端实现"),
            "/tmp/ws",
            "列表页太卡了",
            "",
            true,
            &[],
        );
        let bare_system = bare[0]["content"].as_str().unwrap();
        assert!(!bare_system.contains("攒下的经验"));
    }

    #[test]
    fn context_tail_keeps_two_previous_turns_and_skips_the_request() {
        let messages = vec![
            serde_json::json!({"role": "system", "content": "sys"}),
            serde_json::json!({"role": "user", "content": "第一条请求"}),
            serde_json::json!({"role": "assistant", "content": "第一条回答"}),
            serde_json::json!({"role": "user", "content": "当前请求"}),
        ];
        assert_eq!(last_user_text(&messages), "当前请求");
        let tail = context_tail(&messages);
        assert!(tail.contains("第一条回答"));
        assert!(!tail.contains("当前请求"));
        assert!(!tail.contains("sys"));
    }

    #[test]
    fn member_scope_is_separate_from_the_conversation_scope() {
        let scope = member_scope("conv-1", &member("fe", "小码", "前端实现"));
        assert_eq!(scope, "conv-1#team:fe");
        assert_ne!(scope, "conv-1");
    }
}
