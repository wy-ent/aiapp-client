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
//!   扫描缓存失效），随后 `/` 候选的「本项目」分组里就能看到它；
//! * `rule` / `memory`：条目本身由 App 侧写进 `Project::capabilities`（agent 线程拿不到
//!   chat store），这里只负责产出带 `AutoApplied` 状态的提示条。

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{json, Value};

use crate::chat::{self, CapabilityKind, CaptureNotice, CaptureStatus};
use crate::ui::i18n::tr;

/// 沉淀工具名：模型通过它把一条项目能力交上来。
pub const CAPTURE_TOOL: &str = "remember_project_capability";

/// 规则 / 记忆单条正文的字数上限（超出降级成建议条并截断）。
pub const RULE_CHAR_LIMIT: usize = 200;
/// 技能正文的字数上限。
pub const SKILL_CHAR_LIMIT: usize = 1200;

/// 一轮开始时这个项目的快照：agent 线程读不到 `App`，所以由 App 把判定需要的东西
/// 抄一份交过来。`existing` / `existing_skills` 还会在落盘后追加，好让同一轮里重复
/// 的沉淀也被判为 `duplicate`。
#[derive(Clone, Debug, Default)]
pub struct CaptureContext {
    /// 对话所属项目的 key（本地是规范路径，远程是 `ssh://<host>/<dir>`）；
    /// `None` = 这条对话还没归到任何项目（不沉淀）。
    pub project_key: Option<String>,
    /// 项目的本地根目录（远程项目为 `None`）。
    pub root: Option<std::path::PathBuf>,
    /// 远程项目：写不了 `<项目根>/.aiapp/skills/`，技能只能走建议条。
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
    if kind == CapabilityKind::Skill && ctx.remote {
        downgrade = Some(
            tr(
                "远程项目不能写技能文件，可以改存为规则或记忆",
                "A remote project cannot hold skill files; save it as a rule or memory instead",
            )
            .to_string(),
        );
    } else if kind == CapabilityKind::Skill && ctx.root.is_none() {
        downgrade = Some(
            tr(
                "找不到这个项目的本地目录，技能文件写不了",
                "The local directory of this project is unknown, so the skill file cannot be written",
            )
            .to_string(),
        );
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
                let root = ctx.root.clone().unwrap_or_default();
                match write_skill(&root, &notice.title, &notice.text) {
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
pub fn apply_skill(root: &Path, title: &str, text: &str) -> Result<String, String> {
    write_skill(root, title, text)
}

fn write_skill(root: &Path, title: &str, text: &str) -> Result<String, String> {
    let id = write_skill_id(root, title, text);
    crate::skill::write_project_skill(root, &id, title, &skill_desc(text), text)?;
    Ok(id)
}

/// 给一个新技能包挑一个不撞车的 id：标题 slug（小写 ASCII 与数字）→ 非 ASCII 退化成
/// `cap-<n>`；已有同名包就加 `-2`、`-3`…（最多试到 50）。
fn write_skill_id(root: &Path, title: &str, _text: &str) -> String {
    let base = skill_slug(title);
    let existing: Vec<String> = crate::skill::project_skills(root)
        .skills
        .into_iter()
        .map(|skill| skill.id)
        .collect();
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
fn secret_pattern(text: &str) -> Option<&'static str> {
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
            root: Some(std::env::temp_dir().join("aiapp-capture-unit")),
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
    fn no_project_or_remote_skill_cannot_be_written() {
        // 没有项目的对话：直接拒收。
        let (content, notice) = remember(
            &mut CaptureContext::off(),
            &args("rule", "r", "不要提交 node_modules", "high"),
        );
        assert!(notice.is_none());
        assert!(content.contains("rejected"));

        // 远程项目：技能文件写不了，只能出建议条（用户可以改存规则）。
        let mut ctx = sample_ctx();
        ctx.remote = true;
        ctx.root = None;
        let (content, notice) = remember(&mut ctx, &args("skill", "请求封装", "统一走 utils/request", "high"));
        let notice = notice.expect("offered as a suggestion");
        assert_eq!(notice.status, CaptureStatus::Suggested);
        assert_eq!(notice.kind, CapabilityKind::Skill);
        assert!(content.contains("suggested"));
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
        ctx.root = Some(root.clone());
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
