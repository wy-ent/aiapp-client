//! 项目能力沉淀：内置固定规则「项目能力沉淀」的落盘通道。
//!
//! 模型在对话里识别到可复用的做法（技能的生成 / 调用 / 获取）、项目级的「必须 /
//! 不要」约束、或者用户贴进来的规则 / 技能文本时，调用
//! [`CAPTURE_TOOL`]（`remember_project_capability`）把它留给这个项目。模型说了不算：
//! 这里把参数再过一遍（必填、敏感信息、长度、项目归属、去重），才决定是**自动落盘**
//! （高置信度 + 项目开着自动沉淀）还是只在回复下方出一条**建议条**等用户点。
//!
//! 落盘分两处：
//!
//! * `skill`：写 `<项目根>/.aiapp/skills/<id>/SKILL.md`（后台线程写盘，写完让技能
//!   扫描缓存失效），随后 `/` 候选的「本项目」分组里就能看到它；远程项目
//!   （`ssh://host/dir`）写在远端主机的同一个路径下，走 SSH（见 [`SkillStore`]）；
//! * `rule` / `memory`：条目本身由 App 侧写进 `Project::capabilities`（agent 线程拿不到
//!   chat store），这里只负责产出带 `AutoApplied` 状态的提示条。

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{json, Value};

use crate::chat::{self, CapabilityKind, CaptureNotice, CaptureStatus};
use crate::ui::i18n::tr;
use crate::workspace::target::RemoteTarget;

/// 沉淀工具名：模型通过它把一条项目能力交上来。
pub const CAPTURE_TOOL: &str = "remember_project_capability";

/// 规则 / 记忆单条正文的字数上限（超出降级成建议条并截断）。
pub const RULE_CHAR_LIMIT: usize = 200;
/// 技能正文的字数上限。
pub const SKILL_CHAR_LIMIT: usize = 1200;

/// 项目技能包写到哪里：本地项目的 `.aiapp/skills/` 目录，或远程项目（SSH）在远端主机上的
/// 同一个路径。远程项目的技能包同样是一等公民（能被 `/` 引用、能在项目详情里删）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkillStore {
    /// 本地项目根：`<root>/.aiapp/skills/`。
    Local(PathBuf),
    /// 远程项目：`<远端目录>/.aiapp/skills/`，走 SSH 写 / 删。
    Remote(RemoteTarget),
}

impl SkillStore {
    /// 已经有了的技能包 id（挑一个不撞车的 id 用）。远程项目读 SSH 扫描缓存，
    /// 没扫过就当场扫一次。
    fn existing_skill_ids(&self) -> Vec<String> {
        match self {
            SkillStore::Local(root) => crate::skill::project_skills(root)
                .skills
                .into_iter()
                .map(|skill| skill.id)
                .collect(),
            SkillStore::Remote(target) => crate::skill::ensure_remote_project_skills(target)
                .skills
                .into_iter()
                .map(|skill| skill.id)
                .collect(),
        }
    }
}

/// 一轮开始时这个项目的快照：agent 线程读不到 `App`，所以由 App 把判定需要的东西
/// 抄一份交过来。`existing` / `existing_skills` 还会在落盘后追加，好让同一轮里重复
/// 的沉淀也被判为 `duplicate`。
#[derive(Clone, Debug, Default)]
pub struct CaptureContext {
    /// 对话所属项目的 key（本地是规范路径，远程是 `ssh://<host>/<dir>`）；
    /// `None` = 这条对话还没归到任何项目（不沉淀）。
    pub project_key: Option<String>,
    /// 技能包写到哪里；`None` = 写不了（技能只能走建议条）。
    pub skill_store: Option<SkillStore>,
    /// 项目在远程主机上：写不了本地文件，写不了时的提示语要说清楚。
    pub remote: bool,
    /// 项目级「自动沉淀」开关。
    pub auto: bool,
    /// 来源对话（写进条目的来源快照）。
    pub conversation_id: String,
    pub conversation_title: String,
    /// 已经有同文的（类别, 规范化正文）：规则 / 记忆条目 + 手写项目记忆的每一行。
    pub existing: Vec<(CapabilityKind, String)>,
    /// 已有的项目技能包：(id, 规范化正文)。
    pub existing_skills: Vec<(String, String)>,
    /// 这个项目的员工名单：(id, 姓名)。员工记忆工具按 id 或姓名认人，空名单时
    /// 该工具一律拒收（临时工作区 / 没拉团队的项目）。
    pub employees: Vec<(String, String)>,
}

impl CaptureContext {
    /// 没有项目（或只读的团队成员）：不沉淀任何东西。
    pub fn off() -> Self {
        Self::default()
    }

    pub fn has_project(&self) -> bool {
        self.project_key.is_some()
    }
}

/// `remember_project_capability` 的工具定义。
pub fn tool_definition() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": CAPTURE_TOOL,
            "description": "Persist one reusable capability for this project (fixed rule: project capability capture). Use it when a reply produces a reusable how-to for generating / calling / obtaining something, a project-level must / must-not constraint, or when the user pasted a rule / suggestion / skill text that should apply to later chats of this project. Pick exactly one kind: \"skill\" (reusable how-to: title + body), \"rule\" (hard must / must-not constraint, one sentence) or \"memory\" (a fact, environment detail or preference, one sentence). Set confidence \"high\" only when it is short, unambiguous, self-contained and clearly reusable in later chats; otherwise \"low\" (long pasted text, several mixed items, one-off question, anything with secrets — never capture secrets). One call per item; do not repeat the same item.",
            "parameters": {
                "type": "object",
                "properties": {
                    "kind": {
                        "type": "string",
                        "enum": ["skill", "rule", "memory"],
                        "description": "Where this capability belongs: skill = reusable how-to, rule = must / must-not constraint, memory = fact or preference"
                    },
                    "title": {
                        "type": "string",
                        "description": "Short name of the item (the skill name for kind=skill), in the user's language"
                    },
                    "text": {
                        "type": "string",
                        "description": "One sentence for rule / memory; the full how-to (steps, snippet, recipe) for skill"
                    },
                    "confidence": {
                        "type": "string",
                        "enum": ["high", "low"],
                        "description": "high = short, unambiguous and clearly reusable (saved immediately, undoable in the chat); low = ask the user first"
                    }
                },
                "required": ["kind", "title", "text", "confidence"],
                "additionalProperties": false
            }
        }
    })
}

/// 处理一次 `remember_project_capability` 调用：返回工具结果（给模型看）+ 要挂到
/// 这条回复上的提示条。
pub fn remember(ctx: &mut CaptureContext, arguments: &str) -> (String, Option<CaptureNotice>) {
    let args = match parse_args(arguments) {
        Ok(args) => args,
        Err(err) => return (rejected_content(&err), None),
    };
    let CaptureArgs {
        kind,
        title,
        text,
        high_confidence,
    } = args;
    // 敏感信息一律不收（口令、私钥、常见云厂商凭证）。
    if let Some(needle) = secret_pattern(&text).or_else(|| secret_pattern(&title)) {
        let reason = crate::trf!(
            "看起来含有敏感信息（{needle}），不会沉淀；请先去掉口令 / 密钥再存",
            "This looks like a secret ({needle}) and is never captured; strip the password / key and try again"
        );
        return (rejected_content(&reason), None);
    }
    // 没有归属项目：没处可存，直接拒收（不出提示条，避免给一个点了没用的按钮）。
    if !ctx.has_project() {
        let reason = tr(
            "这条对话还不属于任何项目，没法沉淀项目能力",
            "This chat does not belong to a project yet, so there is nothing to capture into",
        )
        .to_string();
        return (rejected_content(&reason), None);
    }

    let mut notice = CaptureNotice {
        id: next_notice_id(),
        kind,
        title: title.clone(),
        text: text.clone(),
        status: CaptureStatus::Suggested,
        target_id: String::new(),
        reason: String::new(),
    };

    // 客户端再校验一遍：模型给的置信度只是参考，长度与归属这里说了算。
    let limit = char_limit(kind);
    let mut downgrade: Option<String> = None;
    if notice.text.chars().count() > limit {
        notice.text = truncate_chars(&notice.text, limit);
        downgrade = Some(crate::trf!(
            "正文超过 {limit} 字，已截断；确认后再存",
            "Over {limit} characters, truncated; confirm before saving"
        ));
    }
    // 技能包写不了（远程主机配置没了 / 找不到项目目录）时只能出建议条，让用户改存规则。
    if kind == CapabilityKind::Skill && ctx.skill_store.is_none() {
        downgrade = Some(if ctx.remote {
            tr(
                "找不到这个远程主机的配置，技能文件写不了，可以改存为规则或记忆",
                "No saved host for this remote project, so the skill file cannot be written; save it as a rule or memory instead",
            )
        } else {
            tr(
                "找不到这个项目的本地目录，技能文件写不了",
                "The local directory of this project is unknown, so the skill file cannot be written",
            )
        }
        .to_string());
    }

    // 远程项目的技能包列表是 SSH 缓存来的：写 / 去重之前先确保拿到最新的一份
    // （缓存里没有就扫一次），否则同一条技能会被写两遍。
    if kind == CapabilityKind::Skill {
        if let Some(SkillStore::Remote(target)) = &ctx.skill_store {
            let scan = crate::skill::ensure_remote_project_skills(target);
            ctx.existing_skills = scan
                .skills
                .into_iter()
                .map(|skill| (skill.id, chat::normalize_capture_text(&skill.instruction)))
                .collect();
        }
    }

    // 去重：同类里已经有同文（规则 / 记忆 / 手写记忆行 / 技能正文）就不再落一次。
    if is_duplicate(ctx, kind, &notice.text) {
        return (
            json!({
                "status": "duplicate",
                "kind": kind.id(),
                "reason": tr(
                    "这个项目已经有同一条了，不要再存一次",
                    "This project already holds the same item; do not save it again",
                ),
            })
            .to_string(),
            None,
        );
    }

    let auto = high_confidence && ctx.auto && downgrade.is_none();
    if auto {
        match kind {
            CapabilityKind::Skill => {
                // `downgrade.is_none()` 已经保证了技能有地方可写。
                match &ctx.skill_store {
                    Some(store) => match write_skill(store, &notice.title, &notice.text) {
                        Ok(id) => {
                            notice.status = CaptureStatus::AutoApplied;
                            notice.target_id = id;
                        }
                        Err(err) => {
                            notice.status = CaptureStatus::Failed;
                            notice.reason = crate::trf!(
                                "写入 SKILL.md 失败：{err}",
                                "Could not write SKILL.md: {err}"
                            );
                        }
                    },
                    None => {
                        notice.status = CaptureStatus::Failed;
                        notice.reason = tr(
                            "找不到项目技能的落盘去处，SKILL.md 没写",
                            "No place to write the project skill, so SKILL.md was not written",
                        )
                        .to_string();
                    }
                }
            }
            // 规则 / 记忆的条目由 App 侧写进 chat store（agent 线程拿不到它）。
            CapabilityKind::Rule | CapabilityKind::Memory => {
                notice.status = CaptureStatus::AutoApplied;
            }
        }
    } else {
        notice.reason = downgrade.unwrap_or_default();
    }

    // 同一轮里再提到同一条时算重复。
    match kind {
        CapabilityKind::Skill => {
            if notice.status != CaptureStatus::Failed {
                let id = notice.target_id.clone();
                ctx.existing_skills
                    .push((id, chat::normalize_capture_text(&notice.text)));
            }
        }
        _ => ctx
            .existing
            .push((kind, chat::normalize_capture_text(&notice.text))),
    }

    let content = json!({
        "status": status_key(notice.status),
        "kind": kind.id(),
        "id": notice.target_id,
        "reason": notice.reason,
        "next": match notice.status {
            CaptureStatus::AutoApplied => tr(
                "已存下，用户可在回复下方撤销；回复里用一句话说一下即可",
                "Saved, the user can undo it under your reply; a single line in the reply is enough",
            ),
            CaptureStatus::Suggested => tr(
                "已列成建议条等用户确认，回复里不要再重复这条建议",
                "Shown as a confirm bar for the user; do not repeat the suggestion in your reply",
            ),
            CaptureStatus::Failed => tr(
                "落盘失败，回复里如实说没存上",
                "Saving failed; tell the user honestly that it was not saved",
            ),
            _ => "",
        },
    })
    .to_string();
    (content, Some(notice))
}

/// 用户点建议条「存为技能」/ 重试时，App 侧照着落盘（与自动落盘走同一个写盘函数）。
pub fn apply_skill(store: &SkillStore, title: &str, text: &str) -> Result<String, String> {
    write_skill(store, title, text)
}

/// 写一个项目技能包（本地目录 / 远端主机），挑一个不撞车的 id 后返回它。
fn write_skill(store: &SkillStore, title: &str, text: &str) -> Result<String, String> {
    let id = pick_skill_id(&store.existing_skill_ids(), title);
    let desc = skill_desc(text);
    match store {
        SkillStore::Local(root) => {
            crate::skill::write_project_skill(root, &id, title, &desc, text)?;
        }
        SkillStore::Remote(target) => {
            crate::skill::write_remote_project_skill(target, &id, title, &desc, text)?;
        }
    }
    Ok(id)
}

/// 给一个新技能包挑一个不撞车的 id：标题 slug（小写 ASCII 与数字）→ 非 ASCII 退化成
/// `cap-<n>`；已有同名包就加 `-2`、`-3`…（最多试到 50）。
fn pick_skill_id(existing: &[String], title: &str) -> String {
    let base = skill_slug(title);
    let mut candidate = base.clone();
    let mut suffix = 1usize;
    while existing.iter().any(|id| id == &candidate) && suffix < 50 {
        suffix += 1;
        candidate = format!("{base}-{suffix}");
    }
    candidate
}

/// 标题 → 技能包目录名：只留小写 ASCII 字母、数字与 `-`；没有可用的字符就用 `cap`。
fn skill_slug(title: &str) -> String {
    let mut out = String::new();
    let mut last_dash = true;
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && out.chars().count() < 40 {
            out.push('-');
            last_dash = true;
        }
        if out.chars().count() >= 40 {
            break;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "cap".to_string()
    } else {
        trimmed
    }
}

/// SKILL.md 的 `description`：正文第一行，最多 60 字。
fn skill_desc(text: &str) -> String {
    let line = text.lines().find(|line| !line.trim().is_empty()).unwrap_or("").trim();
    truncate_chars(line, 60)
}

// ---------------------------------------------------------------- 员工记忆

/// 员工记忆的工具名：模型通过它把一位员工攒下的经验 / 教训记到那位员工名下。
///
/// 与 `remember_project_capability` 的分工：那个记**这个项目**的规则与记忆，
/// 这个记**这位员工**的经验。员工自己（只读的团队成员）没有这个工具 —— 记忆
/// 由主 agent 在汇总之后写，和人类团队里「员工做复盘、主管决定记进档案」一样。
pub const EMPLOYEE_MEMORY_TOOL: &str = "remember_employee_memory";

/// `remember_employee_memory` 的工具定义。
pub fn employee_tool_definition() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": EMPLOYEE_MEMORY_TOOL,
            "description": "Record one thing an AI team member learned while working (a pitfall it hit, a correction it received, or a working rule for this codebase). This is the member's own memory: it follows that member into later chats and projects. Write it from the lead agent after a teammate was involved — never on behalf of a member that did not take part. One call per item; skip duplicates. Never put secrets (tokens, passwords, connection strings with credentials) in the text: memories are stored in plain text on disk.",
            "parameters": {
                "type": "object",
                "properties": {
                    "employee": {
                        "type": "string",
                        "description": "Which team member learned it: its id or its name as shown in the team roster"
                    },
                    "kind": {
                        "type": "string",
                        "enum": ["rule", "memory", "lesson"],
                        "description": "rule = a must / must-not for this member, memory = a fact or preference, lesson = a pitfall it hit or a correction it received"
                    },
                    "title": {
                        "type": "string",
                        "description": "Short name of the memory, in the user's language"
                    },
                    "text": {
                        "type": "string",
                        "description": "One sentence of what the member should do differently next time"
                    },
                    "tags": {
                        "type": "string",
                        "description": "Comma-separated trigger words (the words a later request would contain when this memory applies)"
                    }
                },
                "required": ["employee", "kind", "title", "text"],
                "additionalProperties": false
            }
        }
    })
}

/// 处理一次 `remember_employee_memory` 调用：返回工具结果（给模型看）。
///
/// 落盘去处是那位员工的**用户级**目录（`~/.aiapp/employees/<员工键>/memory/`）：
/// 自动沉淀永远不往仓库里写，免得把会话里的内部信息提交进公开仓库；项目级的
/// 那份（`<项目根>/.aiapp/memory/employees/<员工键>/`）用户可以自己放文件进去，
/// 提示里照样会读到。
pub fn remember_for_employee(ctx: &CaptureContext, arguments: &str) -> String {
    let args = match parse_employee_args(arguments) {
        Ok(args) => args,
        Err(err) => return rejected_content(&err),
    };
    // 自动沉淀关着：记不了，让模型如实说。
    if !ctx.auto {
        return rejected_content(tr(
            "这个项目的自动沉淀是关着的，员工记忆没记下",
            "Automatic capture is off for this project, so the member's memory was not recorded",
        ));
    }
    let Some(member) = resolve_employee(&ctx.employees, &args.employee) else {
        let reason = crate::trf!(
            "团队里没有「{}」这位员工；员工记忆只能记给项目 AI 团队里的成员",
            "No team member named \"{}\"; a member memory can only be recorded for someone in this project's AI team",
            args.employee
        );
        return rejected_content(&reason);
    };
    let key = crate::memory::employee_key(&member);
    let tags: Vec<String> = args
        .tags
        .split([',', '，', ';'])
        .map(|tag| tag.trim().to_string())
        .filter(|tag| !tag.is_empty())
        .collect();
    let dir = crate::memory::user_memory_dir(&key);
    match crate::memory::remember_employee(
        &key,
        &dir,
        args.kind,
        &args.title,
        &args.text,
        &tags,
        &ctx.conversation_id,
        true,
        crate::chat::now_ms(),
    ) {
        Ok(crate::memory::RememberOutcome::Created(entry)) => json!({
            "status": "applied",
            "employee": member,
            "kind": entry.kind.id(),
            "id": entry.id,
            "next": tr(
                "已记在这位员工名下，下次它参与时会带上；回复里一句话说清记了什么即可",
                "Recorded under that member and it will be loaded next time it takes part; one line in your reply is enough",
            ),
        })
        .to_string(),
        Ok(crate::memory::RememberOutcome::Duplicate(id)) => json!({
            "status": "duplicate",
            "employee": member,
            "id": id,
            "reason": tr(
                "这位员工已经有同一条记忆了，不要再存一次",
                "That member already holds the same memory; do not record it again",
            ),
        })
        .to_string(),
        Err(reason) => rejected_content(&reason),
    }
}

/// 员工记忆的参数：`tags` 是一串逗号分隔的触发词（缺省为空）。
struct EmployeeMemoryArgs {
    employee: String,
    kind: crate::memory::MemoryKind,
    title: String,
    text: String,
    tags: String,
}

fn parse_employee_args(arguments: &str) -> Result<EmployeeMemoryArgs, String> {
    let value: Value = serde_json::from_str(arguments).map_err(|err| {
        crate::trf!(
            "工具参数不是有效 JSON：{err}",
            "Tool arguments are not valid JSON: {err}"
        )
    })?;
    let field = |key: &str| -> String {
        value
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string()
    };
    let employee = field("employee");
    if employee.is_empty() {
        return Err(tr("缺少 employee 参数", "Missing employee parameter").to_string());
    }
    let raw_kind = field("kind");
    let kind = crate::memory::MemoryKind::from_id(&raw_kind).ok_or_else(|| {
        crate::trf!(
            "kind 只能是 rule / memory / lesson，收到的是「{raw_kind}」",
            "kind must be rule / memory / lesson, got \"{raw_kind}\""
        )
    })?;
    let title = field("title");
    if title.is_empty() {
        return Err(tr("缺少 title 参数", "Missing title parameter").to_string());
    }
    let text = field("text");
    if text.is_empty() {
        return Err(tr("缺少 text 参数", "Missing text parameter").to_string());
    }
    Ok(EmployeeMemoryArgs {
        employee,
        kind,
        title: title.chars().take(80).collect(),
        text,
        tags: field("tags"),
    })
}

/// 按 id 或姓名在员工名单里认人：先比 id（忽略大小写），再比姓名（完全相同优先，
/// 其次是姓名里含有它，方便模型只写「前端工程师」）。
fn resolve_employee(employees: &[(String, String)], query: &str) -> Option<String> {
    let needle = query.trim();
    if needle.is_empty() {
        return None;
    }
    let lower = needle.to_lowercase();
    employees
        .iter()
        .find(|(id, _)| id.to_lowercase() == lower)
        .or_else(|| {
            employees
                .iter()
                .find(|(_, name)| name.trim() == needle)
        })
        .or_else(|| {
            employees.iter().find(|(id, name)| {
                id.to_lowercase().contains(&lower) || name.contains(needle)
            })
        })
        .map(|(id, _)| id.clone())
}

fn is_duplicate(ctx: &CaptureContext, kind: CapabilityKind, text: &str) -> bool {
    let needle = chat::normalize_capture_text(text);
    if needle.is_empty() {
        return false;
    }
    match kind {
        CapabilityKind::Skill => ctx
            .existing_skills
            .iter()
            .any(|(_, existing)| *existing == needle),
        _ => ctx
            .existing
            .iter()
            .any(|(existing_kind, existing)| *existing_kind == kind && *existing == needle),
    }
}

fn char_limit(kind: CapabilityKind) -> usize {
    match kind {
        CapabilityKind::Skill => SKILL_CHAR_LIMIT,
        CapabilityKind::Rule | CapabilityKind::Memory => RULE_CHAR_LIMIT,
    }
}

fn truncate_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.trim().to_string();
    }
    let mut out: String = text.trim().chars().take(limit.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// 一眼就能认出来的敏感信息：命中就整条拒收（不写盘、不出提示条）。
///
/// 员工记忆（[`crate::memory`]）用的是同一份判定：两处都是明文落盘，标准必须一致。
pub(crate) fn secret_pattern(text: &str) -> Option<&'static str> {
    const PATTERNS: &[(&str, &str)] = &[
        ("sk-", "sk-…"),
        ("password=", "password="),
        ("passwd=", "passwd="),
        ("AKIA", "AKIA…"),
        ("BEGIN RSA PRIVATE KEY", "PRIVATE KEY"),
        ("BEGIN OPENSSH PRIVATE KEY", "PRIVATE KEY"),
        ("BEGIN PRIVATE KEY", "PRIVATE KEY"),
        ("ghp_", "ghp_…"),
        ("xoxb-", "xoxb-…"),
    ];
    let lower = text.to_lowercase();
    PATTERNS.iter().find_map(|(needle, label)| {
        if lower.contains(&needle.to_lowercase()) {
            Some(*label)
        } else {
            None
        }
    })
}

fn status_key(status: CaptureStatus) -> &'static str {
    match status {
        CaptureStatus::AutoApplied | CaptureStatus::Applied => "applied",
        CaptureStatus::Suggested => "suggested",
        CaptureStatus::Failed => "failed",
        CaptureStatus::Undone | CaptureStatus::Dismissed => "discarded",
    }
}

fn rejected_content(reason: &str) -> String {
    json!({
        "status": "rejected",
        "reason": reason,
        "next": tr(
            "没有存下；回复里如实说明，不要声称已经沉淀",
            "Nothing was saved; say so in your reply and do not claim it was captured",
        ),
    })
    .to_string()
}

struct CaptureArgs {
    kind: CapabilityKind,
    title: String,
    text: String,
    /// 模型自己报的置信度：`confidence == "high"`。
    high_confidence: bool,
}

fn parse_args(arguments: &str) -> Result<CaptureArgs, String> {
    let value: Value = serde_json::from_str(arguments).map_err(|err| {
        crate::trf!(
            "工具参数不是有效 JSON：{err}",
            "Tool arguments are not valid JSON: {err}"
        )
    })?;
    let raw_kind = value
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let kind = CapabilityKind::from_id(raw_kind).ok_or_else(|| {
        crate::trf!(
            "kind 只能是 skill / rule / memory，收到的是「{raw_kind}」",
            "kind must be skill / rule / memory, got \"{raw_kind}\""
        )
    })?;
    let title = value
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| tr("缺少 title 参数", "Missing title parameter").to_string())?
        .chars()
        .take(80)
        .collect::<String>();
    let text = value
        .get("text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| tr("缺少 text 参数", "Missing text parameter").to_string())?
        .to_string();
    let high_confidence = value
        .get("confidence")
        .and_then(Value::as_str)
        .map(|raw| raw.trim().eq_ignore_ascii_case("high"))
        .unwrap_or(false);
    Ok(CaptureArgs {
        kind,
        title,
        text,
        high_confidence,
    })
}

/// 提示条 id：`capn_<毫秒时间戳>_<n>`。带上时间戳是为了重启之后新提示条不会跟
/// 老消息里存着的 id 撞车（撤销 / 展开都按 id 找条）。
fn next_notice_id() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    format!(
        "capn_{}_{}",
        crate::chat::now_ms(),
        SEQ.fetch_add(1, Ordering::Relaxed) + 1
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_ctx() -> CaptureContext {
        CaptureContext {
            project_key: Some("/tmp/demo".to_string()),
            skill_store: Some(SkillStore::Local(
                std::env::temp_dir().join("aiapp-capture-unit"),
            )),
            remote: false,
            auto: true,
            conversation_id: "conv1".to_string(),
            conversation_title: "demo 对话".to_string(),
            ..CaptureContext::default()
        }
    }

    fn args(kind: &str, title: &str, text: &str, confidence: &str) -> String {
        json!({"kind": kind, "title": title, "text": text, "confidence": confidence}).to_string()
    }

    fn employee_ctx() -> CaptureContext {
        let mut ctx = sample_ctx();
        ctx.employees = vec![
            ("pm".to_string(), "产品经理".to_string()),
            ("fe".to_string(), "前端工程师".to_string()),
        ];
        ctx
    }

    #[test]
    fn resolve_employee_matches_id_then_name() {
        let employees = employee_ctx().employees;
        assert_eq!(resolve_employee(&employees, "fe").as_deref(), Some("fe"));
        assert_eq!(resolve_employee(&employees, "FE").as_deref(), Some("fe"));
        assert_eq!(resolve_employee(&employees, "前端工程师").as_deref(), Some("fe"));
        // 只写名字的一半也认得出（模型常常只记得角色名）。
        assert_eq!(resolve_employee(&employees, "前端").as_deref(), Some("fe"));
        assert_eq!(resolve_employee(&employees, "财务"), None);
        assert_eq!(resolve_employee(&employees, ""), None);
    }

    #[test]
    fn employee_memory_tool_rejects_strangers_switched_off_capture_and_secrets() {
        let mut ctx = employee_ctx();
        // 团队里没有这位员工：拒收，且不落盘。
        let content = remember_for_employee(
            &ctx,
            &json!({"employee": "财务", "kind": "lesson", "title": "t", "text": "x"}).to_string(),
        );
        assert!(content.contains("rejected"));
        // 自动沉淀关着：拒收。
        ctx.auto = false;
        let content = remember_for_employee(
            &ctx,
            &json!({"employee": "前端工程师", "kind": "lesson", "title": "t", "text": "x"}).to_string(),
        );
        assert!(content.contains("rejected"));
        // 口令一类的敏感信息：拒收。
        let mut ctx = employee_ctx();
        let content = remember_for_employee(
            &ctx,
            &json!({"employee": "fe", "kind": "memory", "title": "数据库", "text": "password=hunter2"})
                .to_string(),
        );
        assert!(content.contains("rejected"));
        // 参数不全。
        let content = remember_for_employee(&ctx, "not json");
        assert!(content.contains("rejected"));
        let content =
            remember_for_employee(&ctx, &json!({"employee": "fe", "kind": "nope", "title": "t", "text": "x"}).to_string());
        assert!(content.contains("rejected"));
    }

    #[test]
    fn high_confidence_rule_is_applied_automatically() {
        let mut ctx = sample_ctx();
        let (content, notice) = remember(
            &mut ctx,
            &args("rule", "不要直接 uni.request", "不要在页面里直接 uni.request，统一走 utils/request", "high"),
        );
        let notice = notice.expect("auto-applied items carry a notice");
        assert_eq!(notice.status, CaptureStatus::AutoApplied);
        assert_eq!(notice.kind, CapabilityKind::Rule);
        assert!(content.contains("\"status\":\"applied\""));
        assert!(content.contains("\"kind\":\"rule\""));
    }

    #[test]
    fn low_confidence_or_auto_off_only_suggests() {
        let mut ctx = sample_ctx();
        let (content, notice) = remember(&mut ctx, &args("memory", "包管理器", "包管理器用 pnpm", "low"));
        let notice = notice.expect("suggested items carry a notice");
        assert_eq!(notice.status, CaptureStatus::Suggested);
        assert!(content.contains("\"status\":\"suggested\""));

        let mut ctx = sample_ctx();
        ctx.auto = false;
        let (_, notice) = remember(&mut ctx, &args("rule", "t", "必须写单元测试", "high"));
        assert_eq!(notice.unwrap().status, CaptureStatus::Suggested);
    }

    #[test]
    fn secrets_and_missing_fields_are_rejected_without_a_notice() {
        let mut ctx = sample_ctx();
        let (content, notice) = remember(
            &mut ctx,
            &args("memory", "数据库口令", "DATABASE_URL=postgres://u:password=123@host/db", "high"),
        );
        assert!(notice.is_none());
        assert!(content.contains("\"status\":\"rejected\""));

        let (content, notice) = remember(&mut ctx, &args("rule", "", "必须写测试", "high"));
        assert!(notice.is_none());
        assert!(content.contains("\"status\":\"rejected\""));

        let (content, notice) = remember(&mut ctx, "not json");
        assert!(notice.is_none());
        assert!(content.contains("rejected"));
    }

    #[test]
    fn long_text_is_truncated_and_downgraded_to_a_suggestion() {
        let mut ctx = sample_ctx();
        let long = "甲".repeat(RULE_CHAR_LIMIT + 50);
        let (content, notice) = remember(&mut ctx, &args("rule", "长规则", &long, "high"));
        let notice = notice.expect("still offered as a suggestion");
        assert_eq!(notice.status, CaptureStatus::Suggested);
        assert!(notice.text.chars().count() <= RULE_CHAR_LIMIT);
        assert!(!notice.reason.is_empty(), "explains why it was not auto-saved");
        assert!(content.contains("suggested"));
    }

    #[test]
    fn duplicates_do_not_produce_a_second_notice() {
        let mut ctx = sample_ctx();
        let item = args("rule", "r", "不要在页面里直接 uni.request", "high");
        let (_, first) = remember(&mut ctx, &item);
        assert!(first.is_some());
        let (content, second) = remember(&mut ctx, &item);
        assert!(second.is_none());
        assert!(content.contains("\"status\":\"duplicate\""));
        // 大小写与空白不同也算同一条。
        let (content, third) = remember(&mut ctx, &args("rule", "r", "  不要在页面里直接   UNI.REQUEST ", "high"));
        assert!(third.is_none());
        assert!(content.contains("duplicate"));
    }

    #[test]
    fn existing_entries_and_project_memory_lines_are_deduplicated() {
        let mut ctx = sample_ctx();
        ctx.existing
            .push((CapabilityKind::Memory, chat::normalize_capture_text("包管理器用 pnpm")));
        let (content, notice) = remember(&mut ctx, &args("memory", "m", "包管理器用 pnpm", "high"));
        assert!(notice.is_none());
        assert!(content.contains("duplicate"));
    }

    #[test]
    fn no_project_or_unwritable_skill_falls_back_to_a_suggestion() {
        // 没有项目的对话：直接拒收。
        let (content, notice) = remember(
            &mut CaptureContext::off(),
            &args("rule", "r", "不要提交 node_modules", "high"),
        );
        assert!(notice.is_none());
        assert!(content.contains("rejected"));

        // 远程项目但找不到主机配置（技能没处可写）：只能出建议条，用户可以改存规则。
        let mut ctx = sample_ctx();
        ctx.remote = true;
        ctx.skill_store = None;
        let (content, notice) = remember(&mut ctx, &args("skill", "请求封装", "统一走 utils/request", "high"));
        let notice = notice.expect("offered as a suggestion");
        assert_eq!(notice.status, CaptureStatus::Suggested);
        assert_eq!(notice.kind, CapabilityKind::Skill);
        assert!(content.contains("suggested"));
    }

    #[test]
    fn remote_skill_store_picks_a_free_id_against_cached_skills() {
        // 远端扫描缓存的技能包：已有一个同名 id 时新技能包要换一个 `-2`。
        let target = crate::workspace::target::RemoteTarget {
            host_name: "dev-box".to_string(),
            host: crate::core::prefs::HostConfig {
                name: "dev-box".to_string(),
                host: "127.0.0.1".to_string(),
                user: "dev".to_string(),
                ..Default::default()
            },
            dir: "/home/dev/app".to_string(),
            password: None,
        };
        let key = target.project_key();
        let store = SkillStore::Remote(target);
        crate::skill::cache_remote_project_skills(
            &key,
            crate::skill::LocalScan {
                skills: vec![crate::skill::Skill {
                    id: "req".to_string(),
                    name: "请求封装".to_string(),
                    desc: "统一走 utils/request".to_string(),
                    instruction: "统一走 utils/request".to_string(),
                    source: crate::skill::SkillSource::Project,
                    hue: crate::ui::theme::VIOLET,
                }],
                problems: Vec::new(),
            },
        );
        assert_eq!(store.existing_skill_ids(), vec!["req".to_string()]);
        assert_eq!(pick_skill_id(&store.existing_skill_ids(), "Req"), "req-2");
    }

    #[test]
    fn skill_slugs_fall_back_to_cap_for_non_ascii_titles() {
        assert_eq!(skill_slug("Uniapp Request Wrapper"), "uniapp-request-wrapper");
        assert_eq!(skill_slug("  请求封装  "), "cap");
        assert_eq!(skill_slug("a--b__c"), "a-b-c");
        assert!(skill_slug(&"x".repeat(80)).chars().count() <= 40);
    }

    #[test]
    fn applied_skill_is_written_into_the_project_folder() {
        let root = std::env::temp_dir().join(format!(
            "aiapp-capture-skill-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&root).unwrap();
        let mut ctx = sample_ctx();
        ctx.skill_store = Some(SkillStore::Local(root.clone()));
        let (content, notice) = remember(
            &mut ctx,
            &args("skill", "Uniapp Request Wrapper", "统一走 utils/request，不要在页面里直接 uni.request", "high"),
        );
        let notice = notice.unwrap();
        assert_eq!(notice.status, CaptureStatus::AutoApplied);
        assert_eq!(notice.target_id, "uniapp-request-wrapper");
        assert!(content.contains("applied"));
        let path = root.join(".aiapp/skills/uniapp-request-wrapper/SKILL.md");
        let raw = std::fs::read_to_string(&path).expect("SKILL.md was written");
        assert!(raw.contains("name: Uniapp Request Wrapper"));
        assert!(raw.contains("utils/request"));
        // 目录里已经能看到它，并且归本项目。
        let scan = crate::skill::project_skills(&root);
        assert_eq!(scan.skills.len(), 1);
        assert_eq!(scan.skills[0].id, "uniapp-request-wrapper");
        assert_eq!(scan.skills[0].source, crate::skill::SkillSource::Project);
        // 同标题再沉一次：同文算重复，不同文换一个 id。
        let (content, again) = remember(
            &mut ctx,
            &args("skill", "Uniapp Request Wrapper", "统一走 utils/request，不要在页面里直接 uni.request", "high"),
        );
        assert!(again.is_none());
        assert!(content.contains("duplicate"));
        let (_, second) = remember(&mut ctx, &args("skill", "Uniapp Request Wrapper", "另一个做法", "high"));
        assert_eq!(second.unwrap().target_id, "uniapp-request-wrapper-2");
        let _ = std::fs::remove_dir_all(&root);
    }
}
