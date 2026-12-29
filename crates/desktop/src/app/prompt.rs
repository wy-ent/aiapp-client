//! 模型请求上下文：系统提示、历史消息与团队发言的拼装。
//!
//! `build_agent_messages*` 把一个会话折成发给模型的 `AiMessage` 列表，并负责语言、项目
//! 记忆与团队人设的注入；`CONTEXT_ESTIMATE_CACHE` 是上下文估算的单槽缓存。

use std::cell::RefCell;

use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::chat::{self, Conversation};
use crate::workspace;
use super::state::{App, ChatMode, Role};

/// 群聊之前几轮的记录（发言者 + 摘要），给本轮发言的成员当上下文。只取最近两条
/// 非本次请求的消息，各自截断，避免把整条对话灌进每个成员的输入。
pub(crate) fn group_transcript(conv: &Conversation, roster: &[chat::TeamMember]) -> String {
    pub(crate) const TAIL: usize = 2;
    pub(crate) const CHARS: usize = 400;
    let mut turns: Vec<String> = Vec::new();
    let mut newest_user_skipped = false;
    for msg in conv.messages.iter().rev() {
        let text = msg.text.trim();
        if text.is_empty() {
            continue;
        }
        if msg.role == Role::User && !newest_user_skipped {
            // 最新一条用户请求单独送给成员，不进「之前的记录」。
            newest_user_skipped = true;
            continue;
        }
        let who = match msg.role {
            Role::User => crate::ui::i18n::tr("用户", "user").to_string(),
            Role::Ai => msg
                .speaker
                .as_deref()
                .and_then(|id| chat::member_of(roster, id))
                .map(|member| member.label())
                .unwrap_or_else(|| crate::ui::i18n::tr("助手", "assistant").to_string()),
        };
        let clipped: String = text.chars().take(CHARS).collect();
        let ellipsis = if clipped.chars().count() < text.chars().count() {
            "…"
        } else {
            ""
        };
        turns.push(format!("{who}: {clipped}{ellipsis}"));
        if turns.len() >= TAIL {
            break;
        }
    }
    turns.reverse();
    turns.join("\n")
}

pub(crate) fn build_agent_messages(
    conv: &Conversation,
    roster: &[chat::TeamMember],
    root_label: &str,
    project_context: &str,
    artifacts_dir: Option<&str>,
    project_key: Option<&str>,
) -> Vec<serde_json::Value> {
    build_agent_messages_impl(
        conv,
        roster,
        root_label,
        None,
        project_context,
        artifacts_dir,
        project_key,
        None,
        false,
    )
}

/// 带「这条对话选的智能体档案」的 [`build_agent_messages`]：档案的说明（系统提示）
/// 追加进系统提示，工具白名单另见 `agent::run_with_live_permission_scoped_agent`。
pub(crate) fn build_agent_messages_with_agent(
    conv: &Conversation,
    roster: &[chat::TeamMember],
    root_label: &str,
    project_context: &str,
    artifacts_dir: Option<&str>,
    project_key: Option<&str>,
    agent: Option<&crate::core::prefs::AgentProfile>,
) -> Vec<serde_json::Value> {
    build_agent_messages_impl(
        conv,
        roster,
        root_label,
        None,
        project_context,
        artifacts_dir,
        project_key,
        agent,
        false,
    )
}

/// 带「这条对话的模型支不支持看图」的 [`build_agent_messages_with_agent`]：支持视觉
/// 的模型会把用户消息里的图片附件按 data URL 一起发过去（多模态 content 数组），
/// 不支持的只留附件清单（文件名 + 大小 + 落盘路径）。
pub(crate) fn build_agent_messages_with_agent_vision(
    conv: &Conversation,
    roster: &[chat::TeamMember],
    root_label: &str,
    project_context: &str,
    artifacts_dir: Option<&str>,
    project_key: Option<&str>,
    agent: Option<&crate::core::prefs::AgentProfile>,
    vision: bool,
) -> Vec<serde_json::Value> {
    build_agent_messages_impl(
        conv,
        roster,
        root_label,
        None,
        project_context,
        artifacts_dir,
        project_key,
        agent,
        vision,
    )
}

thread_local! {
    /// One-slot memo of [`App::estimate_conversation_context`]. See the method
    /// for why the estimate must not be rebuilt on every frame.
    pub(crate) static CONTEXT_ESTIMATE_CACHE: RefCell<Option<(u64, chat::ContextEstimate)>> =
        RefCell::new(None);
}

/// Cache key of [`App::estimate_conversation_context`]: everything the estimate
/// reads (conversation text, mode, permission, plan, workspace root and the
/// memory fragment, i.e. global memory + project memory + AI team). Only
/// hashes, no allocation, so it stays cheap enough to compute on every frame
/// while still catching every change that affects the estimate.
pub(crate) fn context_estimate_key(
    conv: &Conversation,
    root_label: &str,
    project_context: &str,
    project_key: Option<&str>,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    conv.id.hash(&mut hasher);
    conv.mode.label().hash(&mut hasher);
    conv.permission.label().hash(&mut hasher);
    // 能力 / 技能 / 连接器都会写进系统提示，改了它们上下文估算也要跟着变。
    conv.capability.label().hash(&mut hasher);
    // 换智能体档案会换掉系统提示与工具白名单，估算也要重算。
    conv.agent_id.hash(&mut hasher);
    project_key.hash(&mut hasher);
    for skill in conv.effective_skills_in(project_key) {
        skill.id.hash(&mut hasher);
        // 项目自建的技能包正文改了（重新沉淀）也要重算；内置 / 全局技能是常量，
        // 不必每帧哈希它们的长正文。
        if skill.source == crate::skill::SkillSource::Project {
            skill.instruction.hash(&mut hasher);
        }
    }
    for connector in conv.effective_connectors() {
        connector.id.hash(&mut hasher);
    }
    let slots = conv.plan_slots();
    slots.len().hash(&mut hasher);
    for slot in &slots {
        slot.speaker.hash(&mut hasher);
        for step in &slot.steps {
            step.title.hash(&mut hasher);
            let status = match step.status {
                chat::PlanStepStatus::Pending => 0u8,
                chat::PlanStepStatus::InProgress => 1u8,
                chat::PlanStepStatus::Done => 2u8,
            };
            status.hash(&mut hasher);
        }
    }
    root_label.hash(&mut hasher);
    project_context.hash(&mut hasher);
    conv.messages.len().hash(&mut hasher);
    for msg in &conv.messages {
        // The request carries the message text only; role decides which side of
        // the split its tokens land on.
        (msg.role == Role::User).hash(&mut hasher);
        msg.text.hash(&mut hasher);
        for mention in &msg.mentions {
            mention.hash(&mut hasher);
        }
        for skill in &msg.skills {
            skill.hash(&mut hasher);
        }
    }
    hasher.finish()
}

/// Build the model message list from the conversation, optionally skipping
/// one message index (used to leave a failed error reply out of a retry).
///
/// The full history is returned: the background turn compacts (summarizes)
/// older messages to fit the model window instead of dropping them here, so a
/// long conversation keeps its task context and the context stats show the
/// real occupancy.
pub(crate) fn build_agent_messages_excluding(
    conv: &Conversation,
    roster: &[chat::TeamMember],
    root_label: &str,
    skip_index: Option<usize>,
    project_context: &str,
    artifacts_dir: Option<&str>,
    project_key: Option<&str>,
) -> Vec<serde_json::Value> {
    build_agent_messages_impl(
        conv,
        roster,
        root_label,
        skip_index,
        project_context,
        artifacts_dir,
        project_key,
        None,
        false,
    )
}

/// 带智能体档案的 [`build_agent_messages_excluding`]（重试 / 继续一轮时用）。
pub(crate) fn build_agent_messages_excluding_with_agent(
    conv: &Conversation,
    roster: &[chat::TeamMember],
    root_label: &str,
    skip_index: Option<usize>,
    project_context: &str,
    artifacts_dir: Option<&str>,
    project_key: Option<&str>,
    agent: Option<&crate::core::prefs::AgentProfile>,
) -> Vec<serde_json::Value> {
    build_agent_messages_impl(
        conv,
        roster,
        root_label,
        skip_index,
        project_context,
        artifacts_dir,
        project_key,
        agent,
        false,
    )
}

/// 带视觉开关的 [`build_agent_messages_excluding_with_agent`]（重试一轮时用）。
pub(crate) fn build_agent_messages_excluding_with_agent_vision(
    conv: &Conversation,
    roster: &[chat::TeamMember],
    root_label: &str,
    skip_index: Option<usize>,
    project_context: &str,
    artifacts_dir: Option<&str>,
    project_key: Option<&str>,
    agent: Option<&crate::core::prefs::AgentProfile>,
    vision: bool,
) -> Vec<serde_json::Value> {
    build_agent_messages_impl(
        conv,
        roster,
        root_label,
        skip_index,
        project_context,
        artifacts_dir,
        project_key,
        agent,
        vision,
    )
}

/// Whether `text` contains any CJK ideograph — enough to tell a Chinese
/// message from an English one.
pub(crate) fn text_is_chinese(text: &str) -> bool {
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
pub(crate) fn reply_language_is_chinese(conv: &Conversation) -> bool {
    let latest_user = conv
        .messages
        .iter()
        .rev()
        .find(|msg| msg.role == Role::User)
        .map(|msg| msg.text.trim())
        .unwrap_or("");
    if latest_user.is_empty() {
        !crate::ui::i18n::is_en()
    } else {
        text_is_chinese(latest_user)
    }
}

/// 开头的自我介绍段：普通对话是通用助手，员工单聊是该员工，员工群聊是组长。
pub(crate) fn team_persona_intro(
    conv: &Conversation,
    roster: &[chat::TeamMember],
    root_label: &str,
) -> String {
    let workspace = format!("Workspace root: {root_label}\n");
    match &conv.kind {
        chat::TeamChatKind::Agent => format!(
            "You are the coding assistant inside the aiapp desktop client.\n{workspace}"
        ),
        chat::TeamChatKind::Direct { .. } => {
            let Some(member) = conv.team_lead(roster) else {
                return format!(
                    "You are the coding assistant inside the aiapp desktop client.\n{workspace}"
                );
            };
            let desc = member.desc();
            format!(
                "You are {} ({}), an AI team member (employee) of the aiapp desktop client — your job: {}.\n\
                 {workspace}\
                 The user is your teammate and is talking to you directly in a one-to-one chat: do the work yourself in this workspace, in your role's voice.\n",
                member.name(),
                member.role(),
                desc,
            )
        }
        chat::TeamChatKind::Group { .. } => {
            let Some(lead) = conv.team_lead(roster) else {
                return format!(
                    "You are the coding assistant inside the aiapp desktop client.\n{workspace}"
                );
            };
            let members: Vec<String> = conv
                .team_members_of_kind(roster)
                .into_iter()
                .map(|member| format!("{} ({})", member.name(), member.role()))
                .collect();
            format!(
                "You are {} ({}), an AI team member (employee) of the aiapp desktop client — your job: {}.\n\
                 {workspace}\
                 You are the lead of a group chat with your teammates: {}.\n\
                 In every user request the other members speak first and their messages are handed to you as the group chat log; your reply IS the group's answer and you carry out the work yourself in this workspace.\n",
                lead.name(),
                lead.role(),
                lead.desc(),
                members.join("、"),
            )
        }
    }
}

/// 内置固定规则：设计稿先行（不是用户可改的记忆，是软件自带的规则）。
///
/// 触发新界面 / 新组件 / 新模块的设计稿时：先把**界面稿**写进项目产物目录
/// （`<功能>-vN.html` 单文件静态 UI 预览页，示例数据写死在 HTML 里，明暗两套），
/// 软件会自动把预览页打开给用户看，然后模型调用 `request_confirmation` 弹出确认弹窗
/// （选项固定为「开始实现」「确认需求」「不实现」），用户选了「开始实现」才动实现代码 ——
/// 不是一出稿就开工。
///
/// 稿子只出 HTML 界面稿，不强制写 `.md` 需求稿：要不要另出一份 Markdown 需求稿
/// （数据规则、迁移兼容、提示词改动这类说不清的东西）由模型自己判断；需求文字
/// 不得写进 HTML 界面稿里。
///
/// 文件名写死成**用户的语言**：`<功能>` 那段不许自选英文 slug —— 中文用户出中文
/// 文件名（`导出面板-v1.html`），只有 `-vN` 版号与 `.html` 扩展名保持 ASCII（产物
/// 清单、预览服务、消息里的产物 chip 都按同一个名字工作，中文名已由 percent-encode
/// 覆盖）。
///
/// `artifacts_dir` 是当前项目的产物目录：本地项目是本机绝对路径，远程工作区是**工作区
/// 里面**的相对路径（`.aiapp/artifacts`，要改的那个仓库下；见
/// [`crate::remote::artifacts::ARTIFACTS_REL`]），`chinese` 是这条对话的用户语言
/// （见 [`reply_language_is_chinese`]）。
pub(crate) fn design_draft_rule(artifacts_dir: Option<&str>, chinese: bool) -> String {
    let mut rule = String::from(
        "\nDesign drafts (fixed rule): when the request needs a new screen / panel / dialog, a reusable component, or a new module or subsystem, publish a design draft first instead of implementing. A design draft here means a **UI mock**, not a requirements doc: write one single-file `<feature>-vN.html` — a static UI preview page whose sample data is hardcoded in the markup (fake names, titles, times, counts — whatever the real screen shows), with layout and styling hand-written to match the real screens (sizes, colors, font sizes, spacing, states), light and dark variants both, no external assets or network resources (no CDN, no external images / fonts, no `@import`, no fetch). It must read as a picture of the finished screen: only the UI's own labels, values and states, no requirement prose, spec sections, token tables or edge-case lists inside the page. Bump the version (`-v2`, `-v3`…) on later revisions, into this project's artifacts folder",
    );
    match artifacts_dir {
        // 远程工作区：产物在工作区里面（要改的那个仓库下 `.aiapp/artifacts/`），路径相对
        // 工作区根写 —— 命令就在工作区根里跑。稿子留在工作区里，文件树直接看得见、
        // 预览服务按请求走 SSH 就能渲染，不用再往本机拉一份镜像。
        Some(dir) if dir == crate::remote::artifacts::ARTIFACTS_REL => rule.push_str(&format!(
            " — on the remote host the draft goes inside the workspace: write it to `{dir}/<feature>-v1.html`, and in a multi-repository workspace into the repository you are changing — `<repo>/{dir}/<feature>-v1.html` (paths are relative to the workspace root; use run_command, e.g. `mkdir -p '{dir}' && cat > '{dir}/<feature>-v1.html' <<'EOF' … EOF`). It stays inside the workspace, so it shows up in the file tree and the user can preview it there"
        )),
        Some(dir) => rule.push_str(&format!(
            " — the exact path for this project is `{dir}` (it is the one place outside the workspace you may write to: use run_command, e.g. `mkdir -p '{dir}' && cat > '{dir}/<feature>-v1.html' <<'EOF' … EOF`)"
        )),
        None => rule.push_str(" (`~/.aiapp/artifacts/<project-slug>/`)"),
    }
    rule.push_str(&draft_file_name_rule(chinese));
    rule.push_str(
        ". Do not also write a `<feature>-vN.md` requirements doc by default — whether a Markdown requirements note is needed (complex data rules, storage / migration and backward compatibility, prompt changes) is your own call, and it is never a substitute for the html mock. The preview is not pushed open: the draft shows up as a link in the chat (「查看设计稿」 on the confirmation card, and inline where you mention the file), and the user opens it when they want to; so, in your next round, call request_confirmation (alone, without any other tool call in the same round) so a confirmation dialog appears for the user: the question names the draft file and what this version solves, and the options are exactly 「开始实现」「确认需求」「不实现」. Then stop: do not write or edit any implementation code in the same turn as the draft — wait for the user's answer before writing implementation code. Act on the answer: 开始实现 means implement the draft now; 确认需求 means keep discussing the requirements with the user and publish a revised `-vN.html` first; 不实现 means change nothing and just acknowledge. Small changes to existing screens (a button, a menu item, a label or icon, a switch, a style tweak, a bug fix) need no design draft: just make them. Only skip the draft-and-wait step when the user explicitly says so (e.g. 「不用出稿，直接做」).",
    );
    rule
}

/// 设计稿文件名的写死规则：`<功能>` 那段用用户的语言，`-vN` 与 `.html` 保持 ASCII。
///
/// 写成半句（开头一个空格、结尾不带句号），接在「稿子放进哪个产物目录」那句后面、
/// 「. Do not also write …」前面 —— 这样整段读下来仍是一句话，不会多出句号。
fn draft_file_name_rule(chinese: bool) -> &'static str {
    if chinese {
        " The draft file name must be in the user's language: the user writes Simplified Chinese, so the `<feature>` part is Chinese (e.g. `导出面板-v1.html`), never an English slug — only the `-vN` suffix and the `.html` extension stay ASCII"
    } else {
        " The draft file name must be in the user's language: for this user that is English (e.g. `export-panel-v1.html`), keeping the `-vN` suffix and the `.html` extension ASCII"
    }
}

/// 内置固定规则：项目能力沉淀（不是用户可改的记忆，是软件自带的规则）。
///
/// 一轮对话里出现「通用能力的生成 / 调用 / 获取」的做法、项目级的「必须 / 不要」
/// 约束、或者用户贴进来的规则 / 技能文本时，模型先判断这是不是一条该留给这个
/// 项目的能力、该进技能 / 规则 / 记忆里的哪一类，再调用 `remember_project_capability`
/// 落盘：高置信度自动落盘（消息下方给一条可撤销的提示条），拿不准的只出建议条等
/// 用户点。客户端会把模型给的一切再校验一遍（长度、敏感信息、去重、项目归属）。
pub(crate) fn project_capture_rule() -> String {
    String::from(
        "\nProject capability capture (fixed rule): when a conversation in a project produces a reusable capability — how to **generate**, **call** or **obtain** something (an API wrapper, SDK usage, request / login / payment / upload flow, a CLI command, a build or release step, an integration recipe) — or a project-level constraint the user states (\"never do X\", \"always do Y\", 「遇到这种不要…」), or a rule / suggestion / skill text the user pasted in, persist it for this project by calling remember_project_capability before replying.\n\
         Choose exactly one target: `skill` — a reusable how-to (steps, snippet, recipe) with a title and a body; `rule` — a hard must / must-not constraint, one sentence; `memory` — a fact, environment detail or preference, one sentence.\n\
         Set `confidence: \"high\"` only when the item is short, unambiguous, self-contained and clearly reusable in later chats of this project; otherwise `\"low\"` (long pasted text, several mixed items, a one-off question, anything containing secrets — secrets are never captured, say so instead).\n\
         Do not capture small talk, one-off questions, or anything that only matters for the current task.\n\
         After a successful call, mention it in one short line (e.g. 「已沉淀到本项目：规则」); when the tool comes back with `suggested`, do not repeat the suggestion in prose — the app shows a confirm bar under your reply. High-confidence items are saved immediately with an undo button in the chat; low-confidence items wait for the user to confirm in that bar. Never claim something was saved when the tool returned `suggested` or an error.",
    )
}

/// 会话能力一段：能力说明 + 这条对话捆绑的技能 + 挂上的连接器。
///
/// 三项都随会话保存（不随每一轮变），所以和人设一起放在提示前部，权限 / 模式 /
/// 计划进度这些易变的仍留在尾部，不破坏提供方的前缀缓存。
pub(crate) fn capability_prompt_context(conv: &Conversation, project_key: Option<&str>) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "\nCapability: {} - {}\n",
        conv.capability.label(),
        conv.capability.desc()
    ));
    if let Some(prompt) = conv.capability.prompt() {
        out.push('\n');
        out.push_str(prompt);
        out.push('\n');
    }
    let skills = conv.effective_skills_in(project_key);
    if !skills.is_empty() {
        out.push_str("\nSkills enabled on this chat (listed in the Skills dropdown above the composer):\n");
        for skill in skills {
            out.push_str(&format!("- {}: {}\n", skill.name(), skill.instruction()));
        }
    }
    let connectors = conv.effective_connectors();
    if !connectors.is_empty() {
        out.push_str("\nConnectors attached to this chat:\n");
        for connector in connectors {
            out.push_str(&format!("- {}: {}\n", connector.name(), connector.prompt()));
        }
    }
    out
}

/// 这条对话选的智能体档案（设置 → 智能体）写进系统提示的一段：角色说明 + 自定义
/// 系统提示 + 工具白名单提示。`None`（内置通用助手）/ CLI 型档案（不走模型循环）
/// 返回空串，系统提示一个字不变。
pub(crate) fn agent_prompt_context(
    agent: Option<&crate::core::prefs::AgentProfile>,
) -> String {
    let Some(agent) = agent else {
        return String::new();
    };
    if agent.kind != crate::core::prefs::AgentKind::Model {
        return String::new();
    }
    let mut out = String::new();
    let name = agent.name.trim();
    let desc = agent.desc.trim();
    if !name.is_empty() {
        out.push_str(&format!("\nActive agent for this chat: {name}"));
        if !desc.is_empty() {
            out.push_str(&format!(" — {desc}"));
        }
        out.push('\n');
    }
    let prompt = agent.prompt.trim();
    if !prompt.is_empty() {
        out.push('\n');
        out.push_str(prompt);
        out.push('\n');
    }
    if agent.tools_explicit && !agent.tools.is_empty() {
        out.push_str(&format!(
            "\nOnly these tools are available to you in this chat: {} — anything else does not exist; do not call it.\n",
            agent.tools.join(", ")
        ));
    }
    out
}

/// 用户用 `@` 点名的路径：写进这条用户消息的末尾，模型才知道要读哪些文件 / 文件夹。
pub(crate) fn mentions_note(mentions: &[String]) -> String {
    if mentions.is_empty() {
        return String::new();
    }
    format!(
        "\n\n(Paths the user mentioned with @: {} — read them first.)",
        mentions.join("、")
    )
}

/// 用户用 `/技能名` 引用的技能：和 `@` 提及一样附在那条用户消息的末尾（不进系统
/// 提示，不同轮互不影响，也不破坏前缀缓存）。已删除 / 解析不到的技能直接跳过。
/// `project_key` 是这个项目的 key（本地根目录或远程 `ssh://host/dir`）：项目自建的
/// 技能包（`.aiapp/skills/`）靠它解析。
pub(crate) fn skill_refs_note(skills: &[String], project_key: Option<&str>) -> String {
    let mut lines: Vec<String> = Vec::new();
    for id in skills {
        if let Some(skill) = crate::skill::lookup_in(project_key, id) {
            lines.push(format!("- {}: {}", skill.name(), skill.instruction()));
        }
    }
    if lines.is_empty() {
        return String::new();
    }
    format!(
        "\n\n(Skills the user referenced with / in this message — follow them:\n{})",
        lines.join("\n")
    )
}

/// 用户在输入框上方勾选的需求 / 待办：和 `@` 提及一样附在那条用户消息的末尾。
pub(crate) fn items_note(items: &[chat::PickedItem]) -> String {
    if items.is_empty() {
        return String::new();
    }
    let mut lines: Vec<String> = Vec::with_capacity(items.len());
    for item in items {
        let label = item.kind.label();
        if item.detail.trim().is_empty() {
            lines.push(format!("- [{label}] {}", item.label));
        } else {
            lines.push(format!("- [{label}] {} — {}", item.label, item.detail.trim()));
        }
    }
    format!(
        "\n\n(Requirements / to-dos of this project the user picked for this message — work on these:\n{})",
        lines.join("\n")
    )
}

pub(crate) fn build_agent_messages_impl(
    conv: &Conversation,
    roster: &[chat::TeamMember],
    root_label: &str,
    skip_index: Option<usize>,
    project_context: &str,
    artifacts_dir: Option<&str>,
    project_key: Option<&str>,
    agent: Option<&crate::core::prefs::AgentProfile>,
    vision: bool,
) -> Vec<serde_json::Value> {
    let mode = conv.mode;
    // 问答 is always read-only, so tell the model the effective permission.
    let permission = conv.permission.effective(mode);
    // Keep the stable instructions first and the volatile bits (permission,
    // mode, plan progress) at the end: providers cache the request prefix, so
    // switching permission or mode only invalidates the tail.
    //
    // 员工单聊 / 员工群聊里干活的是某一位员工（群聊里是组长），它的角色写进第一段：
    // 这样它开口就是「小码」而不是通用助手，也清楚自己是团队的一员。
    let persona = team_persona_intro(conv, roster, root_label);
    let mut system = format!(
        "{persona}\
         Use the provided tools to inspect and modify files in the workspace when needed (paths are relative to the workspace root). \
         When a run_command tool is available, use it to run builds, tests and lint checks (for example cargo build --offline / cargo test --offline) and read the output before concluding. \
         If the user's request is ambiguous or has several reasonable interpretations, you may call request_confirmation (alone, without other tool calls in the same round) with a concise question and 2-5 options before acting; after the user answers, continue the task. \
         For clear requests, proceed directly without calling request_confirmation. \
         Commands run in the workspace root with stdin closed. \
         Never access paths outside the workspace. Summarise any file changes clearly and answer in the same language as the user's latest message."
    );
    // 内置固定规则：设计稿先行（先出稿 → 稿子在对话里点开才显示 → 停下来等用户说「实现」）。
    system.push_str(&design_draft_rule(artifacts_dir, reply_language_is_chinese(conv)));
    // 内置固定规则：项目能力沉淀（识别到可复用的做法 / 约束就留给这个项目）。
    system.push_str(&project_capture_rule());
    system.push_str(project_context);
    // 会话能力：能力说明、捆绑的技能与连接器。
    system.push_str(&capability_prompt_context(conv, project_key));
    // 这条对话选的智能体档案（设置 → 智能体）：角色说明 + 自定义系统提示，以及
    // 工具白名单提示（工具定义本身也在 agent 循环里按白名单筛过）。
    system.push_str(&agent_prompt_context(agent));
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
    // 当前计划：一位员工一份（面板上按员工分组显示），多份就都告诉模型。
    for slot in conv.plan_slots() {
        let who = slot
            .speaker
            .as_deref()
            .and_then(|id| chat::member_of(roster, id))
            .map(|member| member.label());
        match who {
            Some(name) => system.push_str(&format!(
                "\nCurrent plan of {name} (shown to the user above the composer — the titles are shown verbatim, so rewrite them in the user's language the next time you call update_plan):\n"
            )),
            None => system.push_str(
                "\nCurrent plan (shared with the user above the composer — the titles are shown verbatim, so rewrite them in the user's language the next time you call update_plan):\n",
            ),
        }
        for (index, step) in slot.steps.iter().enumerate() {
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
        // 只有附件、「正文空着」的一条也算一条消息（纯截图很常见）。
        if text.is_empty() && msg.attachments.is_empty() {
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
                    // 已经带了图片的多模态消息（content 是数组）不并进来：并进来的
                    // 只有文本，会把图片挤掉。
                    if last["role"] == "user" && last["content"].is_string() {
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
        // 群聊 / 单聊里的发言是某位员工说的：给历史加上发言者前缀，模型才知道
        // 哪句话是谁说的（普通对话保持原样，一个字都不多）。
        let content = match msg.speaker.as_deref().and_then(|id| chat::member_of(roster, id)) {
            Some(member) if msg.role == Role::Ai => {
                format!("[{}] {}", member.label(), msg.text)
            }
            _ => msg.text.clone(),
        };
        // 用户用 `@` 点名的文件 / 文件夹：附在这条消息末尾，模型才知道要读哪些。
        let content = if msg.role == Role::User && !msg.mentions.is_empty() {
            format!("{content}{}", mentions_note(&msg.mentions))
        } else {
            content
        };
        // 用户用 `/` 引用的技能：同款附在这条消息末尾（提及段在前，技能段在后）。
        let content = if msg.role == Role::User && !msg.skills.is_empty() {
            format!("{content}{}", skill_refs_note(&msg.skills, project_key))
        } else {
            content
        };
        // 用户勾选的需求 / 待办（输入框上方那几枚 chip）：发送那一刻的快照，同样附在
        // 这条消息末尾，不进系统提示（不同轮互不影响）。
        let content = if msg.role == Role::User && !msg.items.is_empty() {
            format!("{content}{}", items_note(&msg.items))
        } else {
            content
        };
        // 这条消息带的图片 / 文件（拖进输入框或「+」选进来的）：清单 + 小文本文件
        // 的开头附在末尾；模型支持视觉时图片再按 data URL 随这条消息一起发过去。
        let content = if msg.role == Role::User && !msg.attachments.is_empty() {
            format!("{content}{}", chat::attachments::prompt_note(&msg.attachments))
        } else {
            content
        };
        let images = if vision && msg.role == Role::User {
            chat::attachments::image_parts(&msg.attachments)
        } else {
            Vec::new()
        };
        if images.is_empty() {
            history.push(serde_json::json!({
                "role": role,
                "content": content,
            }));
        } else {
            // 多模态写法：一段文字 + 每张图一段 image_url。
            let mut parts = vec![serde_json::json!({
                "type": "text",
                "text": content,
            })];
            parts.extend(images);
            history.push(serde_json::json!({
                "role": role,
                "content": parts,
            }));
        }
    }
    let mut messages = vec![serde_json::json!({
        "role": "system",
        "content": system,
    })];
    messages.extend(history);
    messages
}

impl App {
    /// Prompt fragment describing what the model should remember for a chat:
    /// the global memory (shared by every project), then the owning project's
    /// own memory and AI team. Empty when none of them is configured.
    pub(crate) fn memory_prompt_context(&self, conversation_id: &str) -> String {
        let project_context = self
            .chat
            .find_conversation_project(conversation_id)
            .and_then(|key| self.chat.projects.iter().find(|p| p.path == key))
            .map(|project| project.prompt_context())
            .unwrap_or_default();
        chat::memory_context(&self.chat.global_memory, &project_context)
    }
}
