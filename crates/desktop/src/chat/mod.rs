//! Project-grouped developer conversations.
//!
//! Every opened working directory becomes a project keyed by its canonical
//! path; different directories are different projects. Conversations, their
//! messages, permission preset, chat mode and requirement confirmations are
//! persisted in `~/.config/aiapp/chat_store.json`.
//!
//! 可落盘的会话数据都在本文件；只活在内存里的流式渲染状态（思考 / 工具面板
//! 展开与否、每个对话的滚动句柄、打字机揭示进度）见 [`live`]。

pub mod attachments;
pub mod live;

pub use attachments::{Attachment, AttachmentKind};

use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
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
        use crate::ui::i18n::tr;
        match self {
            PermissionMode::ReadOnly => tr("只读", "Read only"),
            PermissionMode::Ask => tr("每次询问", "Ask every time"),
            PermissionMode::AutoEdit => tr("自动编辑", "Auto edit"),
            PermissionMode::FullAccess => tr("完全访问", "Full access"),
        }
    }

    /// 两个字的短名：输入框里那一格 chip 只放得下 3 个字（完整名字与说明在下拉里）。
    pub fn short_label(self) -> &'static str {
        use crate::ui::i18n::tr;
        match self {
            PermissionMode::ReadOnly => tr("只读", "Read"),
            PermissionMode::Ask => tr("询问", "Ask"),
            PermissionMode::AutoEdit => tr("自动", "Auto"),
            PermissionMode::FullAccess => tr("完全", "Full"),
        }
    }

    pub fn desc(self) -> &'static str {
        use crate::ui::i18n::tr;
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
        use crate::ui::i18n::tr;
        match self {
            ChatMode::Ask => tr("问答", "Ask"),
            ChatMode::Edit => tr("编辑", "Edit"),
            ChatMode::Plan => tr("规划", "Plan"),
            ChatMode::Debug => tr("调试", "Debug"),
        }
    }

    pub fn desc(self) -> &'static str {
        use crate::ui::i18n::tr;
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

/// 会话级能力：开新对话时选一次，决定这条对话进哪个工作面、自动捆绑哪些技能与连接器。
///
/// 与 [`UiMode`](crate::core::prefs::UiMode)（界面模式）和 [`ChatMode`]（权限 / 权限粒度
/// 的执行方式）是两回事：能力只作用于一条对话，随会话保存（`chat_store.json`），老数据
/// 缺字段时按 [`Capability::Plain`] 处理。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    /// 创意设计：这条对话只出设计稿（单文件 html 界面稿，示例数据写死），并把效果
    /// 打开给用户看，不写实现代码。
    Design,
    /// 代码编辑：读写工作区代码、跑构建与测试，交付可运行的改动。
    Code,
    /// 普通：日常问答与应用生成，不预设工作面。
    #[default]
    Plain,
}

impl Capability {
    /// 新对话空态里的三张能力卡，按这个顺序出现。
    pub const ALL: [Capability; 3] = [Capability::Design, Capability::Code, Capability::Plain];

    pub fn id(self) -> &'static str {
        match self {
            Capability::Design => "design",
            Capability::Code => "code",
            Capability::Plain => "plain",
        }
    }

    /// 按 id 找回能力（读写存储 / 技能 id 时用），未知 id 返回 `None`。
    pub fn from_id(id: &str) -> Option<Capability> {
        Capability::ALL.into_iter().find(|cap| cap.id() == id)
    }

    pub fn label(self) -> &'static str {
        use crate::ui::i18n::tr;
        match self {
            Capability::Design => tr("创意设计", "Creative design"),
            Capability::Code => tr("代码编辑", "Code editing"),
            Capability::Plain => tr("普通", "Plain"),
        }
    }

    pub fn desc(self) -> &'static str {
        use crate::ui::i18n::tr;
        match self {
            Capability::Design => tr(
                "只出设计稿，并打开效果预览给用户看",
                "Produces design drafts only and opens the rendered preview",
            ),
            Capability::Code => tr(
                "读写代码、跑构建与测试，交付可运行的改动",
                "Reads and writes code, runs builds and tests, ships working changes",
            ),
            Capability::Plain => tr(
                "日常问答与应用生成，不预设工作面",
                "Everyday questions and app generation, no preset surface",
            ),
        }
    }

    /// 能力卡上的三条要点。
    pub fn bullets(self) -> [&'static str; 3] {
        use crate::ui::i18n::tr;
        match self {
            Capability::Design => [
                tr("生成设计稿与 html 预览页", "Design drafts and html preview pages"),
                tr("自动打开设计效果给用户看", "Opens the rendered effect automatically"),
                tr("不写实现代码，确认后再转代码编辑", "No implementation code; switch to code once approved"),
            ],
            Capability::Code => [
                tr("读写工作区文件、跑命令", "Read and write workspace files, run commands"),
                tr("改完直接跑构建与测试", "Runs builds and tests after the change"),
                tr("变更摘要与 Git 提交", "Change summary and Git commits"),
            ],
            Capability::Plain => [
                tr("直接聊，不预设工作面", "Just chat, no preset surface"),
                tr("说一句话生成应用", "Say a sentence, generate an app"),
                tr("技能可在对话里增减", "Skills can be adjusted in the chat"),
            ],
        }
    }

    /// 这条能力自动捆绑的技能 id（见 [`crate::skill`]）。
    pub fn skill_ids(self) -> &'static [&'static str] {
        match self {
            Capability::Design => &["design-draft", "design-preview", "layout", "palette"],
            Capability::Code => &["code-rules", "logic-opt", "self-review"],
            Capability::Plain => &["code-rules", "naming"],
        }
    }

    /// 写进系统提示的能力说明（`None` 表示普通能力不加约束）。
    pub fn prompt(self) -> Option<&'static str> {
        use crate::ui::i18n::tr;
        match self {
            Capability::Design => Some(tr(
                "Capability: 创意设计 (creative design). This conversation ONLY produces design drafts: write the design draft as a single-file html UI mock (sample data hardcoded, light and dark variants) into the project artifacts directory, let the client open the preview for the user, then call request_confirmation (alone) with the options 「开始实现」「确认需求」「不实现」 so the user picks what to do next. A markdown requirements note is optional, your own call. Do NOT modify implementation code in this conversation; if the user picks 开始实现, tell them to start a 代码编辑 (code editing) chat.",
                "Capability: creative design. This conversation ONLY produces design drafts: write the design draft as a single-file html UI mock (sample data hardcoded, light and dark variants) into the project artifacts directory, let the client open the preview for the user, then call request_confirmation (alone) with the options 「开始实现」「确认需求」「不实现」 so the user picks what to do next. A markdown requirements note is optional, your own call. Do NOT modify implementation code in this conversation; if the user picks 开始实现, tell them to start a code editing chat.",
            )),
            Capability::Code => Some(tr(
                "Capability: 代码编辑 (code editing). This conversation delivers working code: read and write workspace files, run builds / tests, and summarise the changes.",
                "Capability: code editing. This conversation delivers working code: read and write workspace files, run builds / tests, and summarise the changes.",
            )),
            Capability::Plain => None,
        }
    }

    /// 内置技能表里的技能（未知 id 跳过）。
    pub fn skills(self) -> Vec<Skill> {
        self.skill_ids()
            .iter()
            .filter_map(|id| crate::skill::builtin(id))
            .collect()
    }

}

/// 技能：见 [`crate::skill`]（内置规则技能 / 本机技能目录 / 项目分配的技能）。
///
/// 这里只做再导出：技能表是运行时的（本机技能目录要扫盘、项目分配要看配置），
/// 不再是 `&'static` 常量表；能力捆绑的默认技能仍按 id 指向内置表。
pub use crate::skill::{Skill, SkillSource};

/// 一个连接器：一条对话可以挂上的**外部服务**（企业微信、飞书、GitLab…）。
///
/// 工作区读写、设计产物、预览、源码管理、终端这些是客户端自己的工作面，不是连接器，
/// 不在这张表里。连接器要先在本机连上（设置 → 连接器，见 `core::prefs::ConnectorLink`），
/// 连上之后才在对话里出现开关，挂上了才会写进系统提示。
pub struct Connector {
    pub id: &'static str,
    pub name: (&'static str, &'static str),
    pub desc: (&'static str, &'static str),
    /// 写进系统提示的说明：挂上它意味着模型可以怎么用这个外部服务。
    pub prompt: (&'static str, &'static str),
    pub hue: u32,
    /// 设置 → 连接器里要填的两项：连到哪（地址 / 群 / 实例）与凭据。
    pub target_label: (&'static str, &'static str),
    pub target_hint: (&'static str, &'static str),
    pub secret_label: (&'static str, &'static str),
    pub secret_hint: (&'static str, &'static str),
}

impl Connector {
    pub fn name(&self) -> &'static str {
        crate::ui::i18n::tr(self.name.0, self.name.1)
    }

    pub fn desc(&self) -> &'static str {
        crate::ui::i18n::tr(self.desc.0, self.desc.1)
    }

    pub fn prompt(&self) -> &'static str {
        crate::ui::i18n::tr(self.prompt.0, self.prompt.1)
    }

    pub fn target_label(&self) -> &'static str {
        crate::ui::i18n::tr(self.target_label.0, self.target_label.1)
    }

    pub fn target_hint(&self) -> &'static str {
        crate::ui::i18n::tr(self.target_hint.0, self.target_hint.1)
    }

    pub fn secret_label(&self) -> &'static str {
        crate::ui::i18n::tr(self.secret_label.0, self.secret_label.1)
    }

    pub fn secret_hint(&self) -> &'static str {
        crate::ui::i18n::tr(self.secret_hint.0, self.secret_hint.1)
    }
}

/// 内置连接器表：外部服务才算连接器。
pub const CONNECTORS: &[Connector] = &[
    Connector {
        id: "wecom",
        name: ("企业微信", "WeCom"),
        desc: ("发企微群消息、读审批与日程", "Send WeCom group messages, read approvals and schedules"),
        prompt: (
            "企业微信：这条对话可以往企业微信发消息、读审批与日程；真正发出去之前先跟用户确认群与内容。",
            "WeCom: this chat may send WeCom messages and read approvals and schedules; confirm the target group and the content with the user before sending.",
        ),
        hue: crate::ui::theme::GREEN,
        target_label: ("群名", "Group"),
        target_hint: ("例如 产品研发群", "e.g. Product team"),
        secret_label: ("群机器人 Webhook", "Group bot webhook"),
        secret_hint: ("https://qyapi.weixin.qq.com/…", "https://qyapi.weixin.qq.com/…"),
    },
    Connector {
        id: "feishu",
        name: ("飞书", "Feishu"),
        desc: ("读写飞书文档、群消息与日历", "Read and write Feishu docs, group messages and calendar"),
        prompt: (
            "飞书：这条对话可以读写飞书文档、群消息与日历；写文档 / 发消息前先确认目标与内容。",
            "Feishu: this chat may read and write Feishu docs, group messages and the calendar; confirm the target and the content before writing or sending.",
        ),
        hue: crate::ui::theme::BRAND,
        target_label: ("应用 / 群", "App / group"),
        target_hint: ("例如 小码助手", "e.g. Assistant"),
        secret_label: ("App Secret", "App Secret"),
        secret_hint: ("cli_… 的 App Secret", "the App Secret of cli_…"),
    },
    Connector {
        id: "dingtalk",
        name: ("钉钉", "DingTalk"),
        desc: ("发钉钉群消息、查考勤与审批", "Send DingTalk group messages, check attendance and approvals"),
        prompt: (
            "钉钉：这条对话可以往钉钉群发消息、查考勤与审批；发出去之前先跟用户确认群与内容。",
            "DingTalk: this chat may send DingTalk group messages and check attendance and approvals; confirm the group and the content with the user before sending.",
        ),
        hue: crate::ui::theme::BRAND_600,
        target_label: ("群名", "Group"),
        target_hint: ("例如 值班群", "e.g. On-call"),
        secret_label: ("群机器人 Webhook", "Group bot webhook"),
        secret_hint: ("https://oapi.dingtalk.com/…", "https://oapi.dingtalk.com/…"),
    },
    Connector {
        id: "gitlab",
        name: ("GitLab", "GitLab"),
        desc: ("看合并请求、流水线与仓库 Issue", "Merges requests, pipelines and repository issues"),
        prompt: (
            "GitLab：这条对话可以看合并请求、流水线与仓库 Issue，并按用户要求评论或建合并请求。",
            "GitLab: this chat may inspect merge requests, pipelines and repository issues, and comment or open a merge request when the user asks.",
        ),
        hue: crate::ui::theme::AMBER,
        target_label: ("服务器地址", "Server URL"),
        target_hint: ("https://gitlab.company.com", "https://gitlab.company.com"),
        secret_label: ("Private Token", "Private token"),
        secret_hint: ("glpat-…", "glpat-…"),
    },
    Connector {
        id: "github",
        name: ("GitHub", "GitHub"),
        desc: ("看仓库 Issue、PR 与 Actions", "Repository issues, PRs and Actions"),
        prompt: (
            "GitHub：这条对话可以看仓库 Issue、PR 与 Actions，并按用户要求评论或开 PR。",
            "GitHub: this chat may inspect repository issues, PRs and Actions, and comment or open a PR when the user asks.",
        ),
        hue: crate::ui::theme::INK_2,
        target_label: ("账号 / 组织", "Account / org"),
        target_hint: ("例如 peng", "e.g. peng"),
        secret_label: ("Personal access token", "Personal access token"),
        secret_hint: ("ghp_…", "ghp_…"),
    },
    Connector {
        id: "jira",
        name: ("Jira", "Jira"),
        desc: ("查与建工单、更新项目看板", "Search and file tickets, update the board"),
        prompt: (
            "Jira：这条对话可以查与建工单、更新项目看板；新建或改动工单前先跟用户确认字段。",
            "Jira: this chat may search and file tickets and update the board; confirm the fields with the user before creating or changing a ticket.",
        ),
        hue: crate::ui::theme::VIOLET,
        target_label: ("站点地址", "Site URL"),
        target_hint: ("https://company.atlassian.net", "https://company.atlassian.net"),
        secret_label: ("API Token", "API token"),
        secret_hint: ("ATATT…", "ATATT…"),
    },
];

/// 按 id 找一个连接器。
pub fn connector(id: &str) -> Option<&'static Connector> {
    CONNECTORS.iter().find(|connector| connector.id == id)
}

/// `@` 之后能算进路径的字符：非空白，且不是中文标点（写到句子里的 `@a/b.rs，`）。
fn mention_path_char(ch: char) -> bool {
    !ch.is_whitespace()
        && !matches!(
            ch,
            '，' | '。' | '！' | '？' | '；' | '：' | '、' | '（' | '）' | '【' | '】' | '「' | '」'
                | '“' | '”' | '‘' | '’' | '"' | '\''
        )
}

/// `@` 前面紧贴 ASCII 单词字符（字母 / 数字 / `_` / `.` / `-` / `+`）时算邮箱或账号
/// （`me@example.com`、`x@a/b.rs`）；其余位置都算提及 —— 行首、空白 / 括号 / 标点
/// 之后，以及中文等非 ASCII 字符之后（`帮我把@src/main.rs 改一下` 里的那个 `@`）。
///
/// 中文句子不加空格就会写到 `@` 前面，所以不能只认「空白后面」的 `@`。
fn mention_starts_at(chars: &[char], index: usize) -> bool {
    if index == 0 {
        return true;
    }
    let prev = chars[index - 1];
    !(prev.is_ascii_alphanumeric() || matches!(prev, '_' | '.' | '-' | '+'))
}

/// 像文件 / 文件夹路径的提及：带 `/`，或者带扩展名（`a.rs`、`design.md`）。
/// `@小码` 这类员工点名不算路径。
pub fn looks_like_path(candidate: &str) -> bool {
    if candidate.is_empty() {
        return false;
    }
    if candidate.contains('/') {
        return true;
    }
    match candidate.rsplit_once('.') {
        Some((stem, ext)) => {
            !stem.is_empty()
                && !ext.is_empty()
                && ext.chars().all(|ch| ch.is_ascii_alphanumeric())
                && ext.chars().any(|ch| ch.is_ascii_alphabetic())
        }
        None => false,
    }
}

/// `@` 提及候选弹层（搜索模式）最多列出的条数。
pub const MAX_MENTION_CANDIDATES: usize = 8;

/// `/` 技能候选弹层最多列出的条数（超出在弹层里滚动）。
pub const MAX_SKILL_CANDIDATES: usize = 12;

/// 从一条消息里解析出 `@` 提到的文件 / 文件夹路径（去重、按出现顺序）。
///
/// 只认像路径的提及（见 [`looks_like_path`]），员工群里 `@小码` 这样的点名不会
/// 被当成文件；是否真的存在于工作区由调用方（`App::resolve_mentions`）判断。
pub fn extract_mentions(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out: Vec<String> = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        if chars[index] != '@' || !mention_starts_at(&chars, index) {
            index += 1;
            continue;
        }
        let mut end = index + 1;
        while end < chars.len() && mention_path_char(chars[end]) {
            end += 1;
        }
        let candidate: String = chars[index + 1..end].iter().collect();
        // 句末的 `@a/b.rs.` 这类尾巴上的点 / 逗号不算路径。
        let candidate = candidate.trim_end_matches(['.', ',', ';']).to_string();
        if looks_like_path(&candidate) && !out.contains(&candidate) {
            out.push(candidate);
        }
        index = end.max(index + 1);
    }
    out
}

/// 光标停在 `caret`（字符下标）时正在敲的那个 `@`：`@` 到光标之间没有空白就算正在
/// 输入候选，返回 `@` 的字符下标与查询串；否则 `None`。
///
/// 光标可以在文本的任意位置 —— 句首、句中（`先看 @src 再改`）都算，不要求 `@` 出现
/// 在第一个字符，也不要求光标在文本末尾。
pub fn mention_query_at(text: &str, caret: usize) -> Option<(usize, String)> {
    let chars: Vec<char> = text.chars().collect();
    let caret = caret.min(chars.len());
    let mut index = caret;
    while index > 0 {
        let ch = chars[index - 1];
        if ch == '@' {
            let start = index - 1;
            if !mention_starts_at(&chars, start) {
                return None;
            }
            let query: String = chars[start + 1..caret].iter().collect();
            // 查询串里不能有空白（敲了空格就不再是候选输入）。
            if query.chars().any(char::is_whitespace) {
                return None;
            }
            return Some((start, query));
        }
        if ch.is_whitespace() {
            return None;
        }
        index -= 1;
    }
    None
}

/// 输入框里正在敲的那个 `@`（光标在文本末尾）：见 [`mention_query_at`]。
pub fn mention_query(text: &str) -> Option<(usize, String)> {
    mention_query_at(text, text.chars().count())
}

/// `@` 候选里按查询串挑出来的员工：姓名前缀命中 → 姓名包含 → 角色 / 职责 / id 包含，
/// 同一档位保持名单顺序。查询串为空时整份名单都算命中（顺序不变）。
pub fn mention_member_candidates<'a>(
    members: &'a [TeamMember],
    query: &str,
) -> Vec<&'a TeamMember> {
    let needle = query.trim().to_lowercase();
    let mut hits: Vec<(u8, &TeamMember)> = members
        .iter()
        .filter_map(|member| mention_member_rank(member, &needle).map(|rank| (rank, member)))
        .collect();
    // 稳定排序：同一档位里保持名单顺序。
    hits.sort_by_key(|(rank, _)| *rank);
    hits.into_iter().map(|(_, member)| member).collect()
}

/// 一位员工与 `@` 查询串的匹配档位（越小越靠前）；`None` 表示不匹配。
fn mention_member_rank(member: &TeamMember, needle: &str) -> Option<u8> {
    if needle.is_empty() {
        return Some(0);
    }
    let name = member.name.to_lowercase();
    if name.starts_with(needle) {
        Some(0)
    } else if name.contains(needle) {
        Some(1)
    } else if member.role.to_lowercase().contains(needle)
        || member.desc.to_lowercase().contains(needle)
        || member.id.to_lowercase().contains(needle)
    {
        Some(2)
    } else {
        None
    }
}

// -------------------------------------------------------------------------
// 项目能力沉淀（内置规则「项目能力沉淀」的落盘对象）
// -------------------------------------------------------------------------

/// 沉淀到项目的三类能力：技能（怎么做）/ 规则（必须、不要）/ 记忆（事实、偏好）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityKind {
    /// 「怎么做」：步骤、代码片段、可复用的调用 / 生成 / 获取做法，落成本项目自己的
    /// 技能包 `{项目根}/.aiapp/skills/<id>/SKILL.md`。
    #[default]
    Skill,
    /// 「必须 / 不要」：硬约束，注入系统提示的 Project rules 段。
    Rule,
    /// 「是什么 / 偏好」：事实与环境信息，与项目记忆一起注入。
    Memory,
}

impl CapabilityKind {
    pub const ALL: [CapabilityKind; 3] = [
        CapabilityKind::Skill,
        CapabilityKind::Rule,
        CapabilityKind::Memory,
    ];

    /// 存储 / 工具参数里的 id（`skill` / `rule` / `memory`）。
    pub fn id(self) -> &'static str {
        match self {
            CapabilityKind::Skill => "skill",
            CapabilityKind::Rule => "rule",
            CapabilityKind::Memory => "memory",
        }
    }

    pub fn from_id(raw: &str) -> Option<CapabilityKind> {
        let raw = raw.trim().to_ascii_lowercase();
        CapabilityKind::ALL.into_iter().find(|kind| kind.id() == raw)
    }

    pub fn label(self) -> &'static str {
        use crate::ui::i18n::tr;
        match self {
            CapabilityKind::Skill => tr("技能", "Skill"),
            CapabilityKind::Rule => tr("规则", "Rule"),
            CapabilityKind::Memory => tr("记忆", "Memory"),
        }
    }

    /// 「存为技能 / 存为规则 / 存为记忆」这类动词短语。
    pub fn save_label(self) -> &'static str {
        use crate::ui::i18n::tr;
        match self {
            CapabilityKind::Skill => tr("存为技能", "Save as skill"),
            CapabilityKind::Rule => tr("存为规则", "Save as rule"),
            CapabilityKind::Memory => tr("存为记忆", "Save as memory"),
        }
    }
}

/// 项目级沉淀条目（规则 / 记忆）。技能不在这里：技能是带格式的文件包，落在
/// `{项目根}/.aiapp/skills/<id>/SKILL.md`（与 `~/.aiapp/skills/` 同格式）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityEntry {
    /// `cap_<seq>`（项目内单调递增，见 [`ProjectCapabilities::next_seq`]）。
    pub id: String,
    /// 一条一句话（规则 / 事实）。
    pub text: String,
    #[serde(default)]
    pub created_at: u64,
    /// 来源对话 id + 标题快照（对话删了还能说清是哪来的）。
    #[serde(default)]
    pub conversation_id: String,
    #[serde(default)]
    pub conversation_title: String,
    /// true = 模型高置信自动落盘；false = 用户点建议条确认。
    #[serde(default)]
    pub auto: bool,
}

/// 一个项目的沉淀：规则 + 记忆条目，以及项目级「自动沉淀」开关。
///
/// 上限 [`MAX_PROJECT_CAPABILITIES`] 条（规则 + 记忆合计），超了丢最旧的一条：
/// 这些条目会随 `chat_store.json` 常驻内存并每轮拼进系统提示，必须有硬上限。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectCapabilities {
    #[serde(default)]
    pub rules: Vec<CapabilityEntry>,
    #[serde(default)]
    pub notes: Vec<CapabilityEntry>,
    /// 项目级「自动沉淀」开关，缺省（老数据）为开。
    #[serde(default = "capability_auto_default")]
    pub auto: bool,
    /// 生成 `cap_<seq>` 用的下一个序号，单调递增（删了条目不回退，避免 id 撞车）。
    #[serde(default)]
    pub next_seq: u32,
}

fn capability_auto_default() -> bool {
    true
}

impl Default for ProjectCapabilities {
    fn default() -> Self {
        Self {
            rules: Vec::new(),
            notes: Vec::new(),
            auto: true,
            next_seq: 0,
        }
    }
}

/// 规则 + 记忆合计的条目上限。
pub const MAX_PROJECT_CAPABILITIES: usize = 200;

impl ProjectCapabilities {
    /// 某一类的条目（规则 / 记忆；技能不在这里，返回空切片）。
    pub fn entries(&self, kind: CapabilityKind) -> &[CapabilityEntry] {
        match kind {
            CapabilityKind::Rule => &self.rules,
            CapabilityKind::Memory => &self.notes,
            CapabilityKind::Skill => &[],
        }
    }

    pub fn count(&self, kind: CapabilityKind) -> usize {
        self.entries(kind).len()
    }

    /// 同一类里是否已经有同文条目（trim + 压空白 + 小写后比较，见
    /// [`normalize_capture_text`]）。
    pub fn contains(&self, kind: CapabilityKind, text: &str) -> bool {
        let needle = normalize_capture_text(text);
        if needle.is_empty() {
            return false;
        }
        self.entries(kind)
            .iter()
            .any(|entry| normalize_capture_text(&entry.text) == needle)
    }

    /// 追加一条规则 / 记忆，返回新条目的 id；超过上限时丢掉最旧的一条。
    /// `kind == Skill` 不落在这里，返回空串。
    pub fn push(
        &mut self,
        kind: CapabilityKind,
        text: &str,
        conversation_id: &str,
        conversation_title: &str,
        auto: bool,
        now: u64,
    ) -> String {
        let list = match kind {
            CapabilityKind::Rule => &mut self.rules,
            CapabilityKind::Memory => &mut self.notes,
            CapabilityKind::Skill => return String::new(),
        };
        self.next_seq = self.next_seq.saturating_add(1);
        let id = format!("cap_{}", self.next_seq);
        list.push(CapabilityEntry {
            id: id.clone(),
            text: text.trim().to_string(),
            created_at: now,
            conversation_id: conversation_id.to_string(),
            conversation_title: conversation_title.to_string(),
            auto,
        });
        // 合计上限：超了丢最旧的那一条（列表按落盘顺序排列，最旧的在最前）。
        let mut total = self.rules.len() + self.notes.len();
        while total > MAX_PROJECT_CAPABILITIES {
            if self.rules.len() >= self.notes.len() {
                self.rules.remove(0);
            } else {
                self.notes.remove(0);
            }
            total -= 1;
        }
        id
    }

    /// 按 id 删掉一条规则 / 记忆（撤销、或项目详情页「删除」）。
    pub fn remove(&mut self, kind: CapabilityKind, id: &str) -> Option<CapabilityEntry> {
        let list = match kind {
            CapabilityKind::Rule => &mut self.rules,
            CapabilityKind::Memory => &mut self.notes,
            CapabilityKind::Skill => return None,
        };
        let index = list.iter().position(|entry| entry.id == id)?;
        Some(list.remove(index))
    }

    /// 按 id 找一条规则 / 记忆。
    pub fn find(&self, kind: CapabilityKind, id: &str) -> Option<&CapabilityEntry> {
        self.entries(kind).iter().find(|entry| entry.id == id)
    }
}

/// 去重与比较用的规范化文本：trim、连续空白压成一个空格、转小写。
pub fn normalize_capture_text(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// 一条沉淀提示条的状态（渲染形态见 `views/chat.rs`）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureStatus {
    /// 已自动落盘，可撤销。
    AutoApplied,
    /// 待用户确认（建议条）。
    #[default]
    Suggested,
    /// 建议被采纳，已落盘。
    Applied,
    /// 已撤销（条上只留一行灰字）。
    Undone,
    /// 用户点了「忽略」。
    Dismissed,
    /// 落盘失败（条上显示原因 + 重试）。
    Failed,
}

/// 一条挂在助手回复上的沉淀提示条：随消息一起落在 `chat_store.json`。
///
/// 一个助手的回复最多带 [`MAX_CAPTURE_NOTICES`] 条；正文在生成时就按上限截断 /
/// 降级（见 `agent::capture`），这里不再重复检查。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureNotice {
    /// `capn_<seq>`（消息内唯一）。
    pub id: String,
    #[serde(default)]
    pub kind: CapabilityKind,
    /// 技能名 / 规则标题（技能落盘时当 name）。
    #[serde(default)]
    pub title: String,
    /// 正文（技能落盘时是 SKILL.md 正文）。
    #[serde(default)]
    pub text: String,
    #[serde(default = "capture_status_default")]
    pub status: CaptureStatus,
    /// 落盘后的目标 id：`cap_<seq>`（规则 / 记忆）或技能 id。
    #[serde(default)]
    pub target_id: String,
    /// Failed / 低置信的原因，一句话。
    #[serde(default)]
    pub reason: String,
}

fn capture_status_default() -> CaptureStatus {
    CaptureStatus::Suggested
}

/// 一条助手回复最多带几条沉淀提示条（超出直接丢弃）。
pub const MAX_CAPTURE_NOTICES: usize = 3;

impl CaptureNotice {
    /// 这条提示条是否还压着项目能力（待确认 / 已落盘 / 失败可重试）。
    pub fn is_pending(&self) -> bool {
        matches!(self.status, CaptureStatus::Suggested)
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
            Self::Requirement => crate::ui::i18n::tr("需求确认", "Confirm requirements"),
            Self::Permission => crate::ui::i18n::tr("权限确认", "Permission request"),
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
    /// 设计稿固定规则：这次确认针对的是哪张设计稿界面稿（相对产物目录的路径）。
    /// 有值时确认卡片上会多一个「查看设计稿」入口，用户点一下就能回到那张稿子。
    #[serde(default)]
    pub draft: Option<String>,
    /// 自动编辑模式下的高危确认：卡片长成「允许一次 / 始终允许 ▾（本对话 · 始终）
    /// / 拒绝 ▾（本次 · 本对话 · 始终）」那条操作栏，`options` 为空。老数据缺字段按
    /// `false` 处理（走普通的选项列表）。
    #[serde(default)]
    pub scoped_choices: bool,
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
            draft: None,
            scoped_choices: false,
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
            draft: None,
            scoped_choices: false,
        }
    }

    /// 把这次确认指向的设计稿界面稿挂上（相对产物目录的路径），卡片上会多一个
    /// 「查看设计稿」入口。
    pub fn with_draft(mut self, draft: impl Into<String>) -> Self {
        self.draft = Some(draft.into());
        self
    }

    /// Highlight the high-risk keywords inside `question`.
    pub fn with_highlights(mut self, highlights: Vec<RiskSpan>) -> Self {
        self.highlights = highlights;
        self
    }

    /// 换成「允许一次 / 始终允许（本对话 · 始终）/ 拒绝（本次 · 本对话 · 始终）」
    /// 那条带范围的操作栏（自动编辑模式下的高危确认用）。
    pub fn with_scoped_choices(mut self) -> Self {
        self.scoped_choices = true;
        self
    }

    /// 卡片一出现就已经有答案（例如之前选过「拒绝 · 本对话 / 始终」，这次不再问）。
    pub fn resolved_with(mut self, answer: impl Into<String>) -> Self {
        self.resolved = Some(answer.into());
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
    /// One member of the project's AI team answering in a 团队协作 turn.
    Team,
    /// `remember_project_capability`：把一条项目能力沉淀下来。
    Capture,
    /// `project_items`：把一条需求 / 待办记进项目（项目详情 → 需求与待办）。
    ProjectItem,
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
            "remember_project_capability" => ToolKind::Capture,
            "project_items" => ToolKind::ProjectItem,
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
        use crate::ui::i18n::tr;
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
            ToolKind::Team => {
                if self.failed {
                    tr("成员失败", "Member failed")
                } else {
                    tr("团队成员", "Teammate")
                }
            }
            ToolKind::Capture => {
                if self.failed {
                    tr("沉淀失败", "Capture failed")
                } else {
                    tr("沉淀项目能力", "Captured")
                }
            }
            ToolKind::ProjectItem => {
                if self.failed {
                    tr("记入失败", "Store failed")
                } else {
                    tr("记入项目", "Stored")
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
            ToolKind::List
            | ToolKind::Confirm
            | ToolKind::Other
            | ToolKind::Plan
            | ToolKind::Team
            | ToolKind::ProjectItem
            | ToolKind::Capture => {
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

/// 一条回复署名的智能体快照：这一轮作答时这条对话在用的智能体（内置通用助手 /
/// 自定义档案 / 外部 CLI）的名称、头像首字与标识色。
///
/// 对话里可以中途换智能体（切换只影响下一条消息），档案也可能被改名或删掉，所以
/// 署名跟着消息一起落盘：渲染时不查这条对话「现在」用哪个，老消息才不会挂上后来
/// 那位智能体的名字。员工发言不走这里（见 [`AiMessage::speaker`]）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentStamp {
    /// 档案 id（内置通用助手是空串）：只用于比对与排查，不参与渲染。
    #[serde(default)]
    pub id: String,
    /// 展示名（[`crate::core::prefs::AgentProfile::display_name`] 的结果，不会是空串）。
    pub name: String,
    /// 头像首字（同 `AgentProfile::initial`）。
    pub initial: String,
    /// 标识色（档案的 `hue`）。
    #[serde(default)]
    pub hue: u32,
}

impl AgentStamp {
    /// 从一份智能体档案取快照（名称已按「空名退回通用助手」处理过）。
    pub fn of(agent: &crate::core::prefs::AgentProfile) -> Self {
        Self {
            id: agent.id.clone(),
            name: agent.display_name(),
            initial: agent.initial(),
            hue: agent.hue,
        }
    }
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
    /// 团队会话里的发言员工 id（见 [`TEAM_MEMBERS`]）。与员工单聊、员工群聊里
    /// 由某位员工说出的消息带这个字段，用户自己说的与普通对话里的主 agent
    /// 回复为 `None`。渲染时据此显示员工头像与「姓名 · 角色」。
    #[serde(default)]
    pub speaker: Option<String>,
    /// 这条回复由哪个智能体作答（内置通用助手 / 自定义档案 / 外部 CLI 的快照）。
    /// 随消息落盘，对话中途换智能体也不会改写前面已收尾的回复；老消息没有这个
    /// 字段，渲染时退回这条对话现在在用的智能体。员工发言（`speaker`）优先。
    #[serde(default)]
    pub agent: Option<AgentStamp>,
    /// 用户在消息里用 `@` 提到的文件 / 文件夹（工作区相对路径，见
    /// [`extract_mentions`]）。随消息一起落盘，请求时作为「用户点名的路径」交给模型。
    #[serde(default)]
    pub mentions: Vec<String>,
    /// 用户用 `/技能名` 引用的技能 id（见 [`crate::skill::extract_skill_refs`]）。
    /// 随消息一起落盘，请求时作为「这条消息引用的做法」附在用户消息末尾。
    #[serde(default)]
    pub skills: Vec<String>,
    /// 这条回复沉到项目里的能力（技能 / 规则 / 记忆）与提示条，最多
    /// [`MAX_CAPTURE_NOTICES`] 条。随消息一起落盘，老消息缺字段按空处理。
    #[serde(default)]
    pub captures: Vec<CaptureNotice>,
    /// 用户在输入框上方勾选、随这条消息带给模型的需求 / 待办（发送那一刻的快照）。
    #[serde(default)]
    pub items: Vec<PickedItem>,
    /// 这条消息带的图片 / 文件（输入框里拖进来或「+」选进来的，见
    /// [`attachments`]）。发送那一刻从输入框快照到消息上，之后跟着消息落盘。
    #[serde(default)]
    pub attachments: Vec<Attachment>,
    /// 这条回复由 AI 记入项目的需求 / 待办与提示条，最多 [`MAX_ITEM_NOTICES`] 条。
    #[serde(default)]
    pub item_notices: Vec<ItemNotice>,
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
    speaker: Option<String>,
    #[serde(default)]
    agent: Option<AgentStamp>,
    #[serde(default)]
    mentions: Vec<String>,
    #[serde(default)]
    skills: Vec<String>,
    #[serde(default)]
    captures: Vec<CaptureNotice>,
    #[serde(default)]
    items: Vec<PickedItem>,
    #[serde(default)]
    item_notices: Vec<ItemNotice>,
    #[serde(default)]
    attachments: Vec<Attachment>,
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
            speaker: wire.speaker,
            agent: wire.agent,
            mentions: wire.mentions,
            skills: wire.skills,
            captures: wire.captures,
            items: wire.items,
            attachments: wire.attachments,
            item_notices: wire.item_notices,
        })
    }
}

impl AiMessage {
    pub fn user(text: impl Into<String>) -> Self {
        let text = text.into();
        // 用户消息里 `@` 点名的文件 / 文件夹、`/` 引用的技能随消息一起记下来。
        let mentions = extract_mentions(&text);
        let catalog = crate::skill::catalog(None);
        let skills = crate::skill::extract_skill_refs(&text, &catalog.skills);
        Self {
            role: Role::User,
            text,
            attempts: 0,
            rounds: Vec::new(),
            patches: Vec::new(),
            commit_prompt: false,
            applied: false,
            interrupted: false,
            speaker: None,
            agent: None,
            mentions,
            skills,
            captures: Vec::new(),
            items: Vec::new(),
            attachments: Vec::new(),
            item_notices: Vec::new(),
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
            speaker: None,
            agent: None,
            mentions: Vec::new(),
            skills: Vec::new(),
            captures: Vec::new(),
            items: Vec::new(),
            attachments: Vec::new(),
            item_notices: Vec::new(),
        }
    }

    /// 给消息打上作答的智能体（`None` 表示没记过，渲染时退回对话在用的智能体）。
    pub fn with_agent(mut self, agent: Option<AgentStamp>) -> Self {
        self.agent = agent;
        self
    }

    /// 由某位 AI 员工说出的消息（与员工单聊 / 员工群聊里的一条发言）。
    pub fn ai_from(speaker: impl Into<String>, text: impl Into<String>) -> Self {
        let mut message = Self::ai(text);
        message.speaker = Some(speaker.into());
        message
    }

    /// 给消息打上发言员工（`None` 表示不是员工发言，保持原样）。
    pub fn with_speaker(mut self, speaker: Option<String>) -> Self {
        if speaker.is_some() {
            self.speaker = speaker;
        }
        self
    }

    /// 发言员工的展示名（`前端工程师 · 前端实现`）；`None` 表示不是员工发言。
    /// `roster` 是这条对话所属项目的员工名单（员工是项目级的数据）。
    pub fn speaker_label(&self, roster: &[TeamMember]) -> Option<String> {
        let id = self.speaker.as_deref()?;
        member_of(roster, id).map(|member| member.label())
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

/// 一位员工的执行计划（输入框上方的计划面板按员工分组显示）。
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemberPlan {
    /// 谁的计划：员工 id；`None` = 主 agent（普通对话里没点员工的那种）。
    #[serde(default)]
    pub speaker: Option<String>,
    #[serde(default)]
    pub steps: Vec<PlanStep>,
    /// 发布这份计划的回复在 `Conversation::messages` 里的下标。
    #[serde(default)]
    pub message: Option<usize>,
}

impl MemberPlan {
    /// `(done, total)` of this plan.
    pub fn progress(&self) -> (usize, usize) {
        let done = self
            .steps
            .iter()
            .filter(|step| step.status == PlanStepStatus::Done)
            .count();
        (done, self.steps.len())
    }

    /// 正在进行的步骤下标（没有就是 `None`）。
    pub fn active_step(&self) -> Option<usize> {
        self.steps
            .iter()
            .position(|step| step.status == PlanStepStatus::InProgress)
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
    /// 执行计划：一位员工一份（见 [`MemberPlan`]），输入框上方按员工分组显示，
    /// 几位员工同时有就一起列出来。空 = 还没人排过计划。
    #[serde(default)]
    pub plans: Vec<MemberPlan>,
    /// 老数据里的单份计划（只有主 agent 一份）。只读兼容：读进来之后由
    /// [`Conversation::plan_slots`] 当成一份「主 agent 的计划」，不再写回磁盘。
    #[serde(default, skip_serializing)]
    pub plan: Vec<PlanStep>,
    /// 老数据里那份计划的回复下标（同上，只读兼容）。
    #[serde(default, skip_serializing)]
    pub plan_message: Option<usize>,
    /// 团队协作: AI team members picked for this conversation. Only used
    /// outside AI 团队模式 — there the whole enabled roster runs on every turn.
    /// Here the user names one or two members (see [`MAX_CHAT_TEAM_MEMBERS`])
    /// so a turn costs a couple of extra requests instead of one per member;
    /// empty means the lead agent works alone.
    #[serde(default)]
    pub team_members: Vec<String>,
    /// 团队会话类型：普通对话 / 和某位员工单聊 / 员工群聊。见 [`TeamChatKind`]。
    #[serde(default)]
    pub kind: TeamChatKind,
    /// True when a reply finished while the user was not looking at this
    /// conversation: the chat list shows a green dot until it is opened.
    #[serde(default)]
    pub unread: bool,
    /// 置顶：pinned chats sort ahead of the rest of their project group and are
    /// never dropped by the retention limit. Toggled from the chat list's
    /// right-click menu.
    #[serde(default)]
    pub pinned: bool,
    /// 待办标记：标题后那枚「待办」文字标签。右键菜单可以手动标 / 取消；这条对话
    /// 里创建了需求或待办（`project_items` 工具落账成功）时也会自动点亮。它不改变
    /// 排序（排序是 `pinned` 的事）。
    #[serde(default)]
    pub todo: bool,
    /// 已归档：超出聊天列表保留条数的老对话不再删除，只在这里打个标记 —— 主列表
    /// 里看不到它，记录、消息与统计都留在磁盘上，可以在项目名称菜单的「已归档」
    /// 里查看、取消归档或删除。老数据缺字段按 `false` 处理。
    #[serde(default)]
    pub archived: bool,
    /// Cumulative model usage and the context split of the latest request.
    #[serde(default)]
    pub stats: ConversationStats,
    /// 会话能力：开新对话时选一次，决定这条对话进哪个工作面。老数据缺字段时按
    /// [`Capability::Plain`] 处理。
    #[serde(default)]
    pub capability: Capability,
    /// 这条对话捆绑的技能 id（空且未显式设定 = 用能力的默认捆绑，见
    /// [`Conversation::effective_skills`]）。
    #[serde(default)]
    pub skills: Vec<String>,
    /// 技能列表是否已经被用户显式设定过（技能下拉里勾 / 取消过）：`true` 时
    /// `skills` 为空就是「一项都不挂」，不再回落能力的默认捆绑。老数据缺字段
    /// 按 `false` 处理。
    #[serde(default)]
    pub skills_explicit: bool,
    /// 这条对话挂上的连接器 id（空 = 用能力的默认连接器）。
    #[serde(default)]
    pub connectors: Vec<String>,
    /// 输入框上方勾选的需求 / 待办（`req:<id>` / `todo:<id>`，见
    /// [`picked_item_key`]）：发送时随这条消息带给模型并清空。老数据缺字段按空处理。
    #[serde(default)]
    pub picked_items: Vec<String>,
    /// 这条对话选的大模型配置 id（`Prefs::models` 里的 id）。`None` = 跟全局当前模型
    /// 走。按对话存在 chat_store.json 里，重启后还在；对话过程中切换只影响下一条消息
    /// （正在跑的那一轮用出发时捕获的配置）。
    #[serde(default)]
    pub model_id: Option<String>,
    /// 这条对话选的模型名（`model_id` 那份配置下开启的某个模型）。`None` / 空 = 用
    /// 那份配置的主模型。和 `model_id` 一起存在 chat_store.json 里，重启后还在。
    #[serde(default)]
    pub model_name: Option<String>,
    /// 这条对话给外部 CLI 智能体选的模型（CLI 自己报出来的 `slug`，如 `gpt-5.4`）。
    /// `None` / 空 = 由 CLI 自己决定（不传模型参数）。和 `model_name` 是两回事：
    /// `model_name` 管的是客户端自己的模型循环。老数据缺字段按 `None` 处理。
    #[serde(default)]
    pub cli_model: Option<String>,
    /// 这条对话选的智能体档案 id（`Prefs::agents` 里的 id）。`None` / 空 = 内置的
    /// 通用助手。按对话存在 chat_store.json 里，重启后还在；切换对下一条消息生效。
    #[serde(default)]
    pub agent_id: Option<String>,
    /// 「本对话拒绝高危操作」：权限确认卡片上选过「拒绝 · 本对话」后置上，之后这条
    /// 对话里自动编辑模式下本该弹卡片的高危命令直接拒绝、不再询问。切换权限模式时
    /// 清掉。老数据缺字段按 `false` 处理。
    #[serde(default)]
    pub deny_high_risk: bool,
    /// 这条对话**临时**选的工作区目录（绝对路径）：用户挑了一个还没有项目记录的
    /// 文件夹，只给这条对话当工作目录 —— 不建项目、不进侧栏项目列表。有项目记录的
    /// 文件夹不走这里：那种对话会被挪进那个项目（见
    /// [`ChatStore::bind_conversation_to_project`]），由项目决定工作目录。
    /// 老数据缺字段按 `None` 处理。
    #[serde(default)]
    pub temp_workspace: Option<String>,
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
            plans: Vec::new(),
            plan: Vec::new(),
            plan_message: None,
            team_members: Vec::new(),
            kind: TeamChatKind::Agent,
            unread: false,
            pinned: false,
            todo: false,
            archived: false,
            stats: ConversationStats::default(),
            capability: Capability::Plain,
            skills: Vec::new(),
            skills_explicit: false,
            connectors: Vec::new(),
            picked_items: Vec::new(),
            model_id: None,
            model_name: None,
            cli_model: None,
            agent_id: None,
            deny_high_risk: false,
            temp_workspace: None,
        }
    }

    /// 这条对话生效的技能：勾过的按勾的来，没勾过的用能力的默认捆绑。
    ///
    /// 按 id 全局解析（内置规则 → 全局技能库 `~/.aiapp/skills/`），所以技能下拉里
    /// 勾上的全局技能（`uniapp`、`vue`、`salvo`…）都会写进提示词。用户用 `/` 引用
    /// 的技能随那条消息落在 [`AiMessage::skills`]，不在这里。
    pub fn effective_skills(&self) -> Vec<Skill> {
        self.effective_skills_in(None)
    }

    /// 带项目上下文的 [`Conversation::effective_skills`]：`project_key` 是这个项目的
    /// key（本地根目录或远程 `ssh://host/dir`）时，项目自建的技能包
    /// （`<项目根>/.aiapp/skills/`）也能按 id 解析出来。
    pub fn effective_skills_in(&self, project_key: Option<&str>) -> Vec<Skill> {
        let ids: Vec<&str> = if self.skills.is_empty() && !self.skills_explicit {
            self.capability.skill_ids().to_vec()
        } else {
            self.skills.iter().map(String::as_str).collect()
        };
        ids.into_iter()
            .filter_map(|id| crate::skill::lookup_in(project_key, id))
            .collect()
    }

    /// 这条对话生效的连接器：能力不捆绑连接器，只有用户在对话里手动挂上的才算。
    ///
    /// 老数据里可能还留着 `files` / `git` / `shell` 这些已经不算连接器的 id，按 id 查不到
    /// 就直接跳过。
    pub fn effective_connectors(&self) -> Vec<&'static Connector> {
        self.connectors
            .iter()
            .filter_map(|id| connector(id))
            .collect()
    }

    /// 切换这条对话的能力：同时把技能重新捆绑成新能力的默认值。
    ///
    /// 连接器不跟着能力走（能力只捆技能）：挂上 / 摘掉连接器是用户自己的事。
    pub fn set_capability(&mut self, capability: Capability) {
        self.capability = capability;
        self.skills = capability
            .skill_ids()
            .iter()
            .map(|id| id.to_string())
            .collect();
        self.skills_explicit = false;
    }

    /// 切换一项技能（勾上 / 取消），返回切换后是否处于勾选状态。
    pub fn toggle_skill(&mut self, id: &str) -> bool {
        // 还没动过技能列表时列表为空：先把能力的默认捆绑落下来再改，
        // 否则第一次取消会变成「只剩这一项」；取消光了就记成显式空列表，
        // 不再回落默认捆绑。
        if self.skills.is_empty() && !self.skills_explicit {
            self.skills = self
                .capability
                .skill_ids()
                .iter()
                .map(|id| id.to_string())
                .collect();
        }
        self.skills_explicit = true;
        if let Some(index) = self.skills.iter().position(|skill| skill == id) {
            self.skills.remove(index);
            false
        } else {
            self.skills.push(id.to_string());
            true
        }
    }

    /// 切换一个连接器（挂上 / 摘掉），返回切换后是否挂上。
    ///
    /// 未知 id（包括老数据里那些不算连接器的工作区项）直接忽略，返回 `false`。
    pub fn toggle_connector(&mut self, id: &str) -> bool {
        if connector(id).is_none() {
            return false;
        }
        if let Some(index) = self.connectors.iter().position(|connector| connector == id) {
            self.connectors.remove(index);
            false
        } else {
            self.connectors.push(id.to_string());
            true
        }
    }

    /// 这条对话是否还没有用户消息（新对话空态：显示三张能力卡）。
    pub fn is_fresh(&self) -> bool {
        !self.messages.iter().any(|message| message.role == Role::User)
    }

    /// 这条对话是不是一条**还没动过的新对话**：没有用户消息，也不是员工会话
    /// （单聊 / 群聊 / 拉了团队成员协作）或已归档的对话。再点「新对话」时切回
    /// 这一条就好，不必另开一条空的（见 [`ChatStore::untouched_unbound_conversation`]）。
    pub fn is_untouched_new_chat(&self) -> bool {
        self.is_fresh() && self.kind.is_agent() && self.team_pick().is_empty() && !self.archived
    }

    /// 这条对话的团队类型。
    pub fn kind(&self) -> &TeamChatKind {
        &self.kind
    }

    /// 是否是团队会话（单聊或群聊）。这类对话由员工负责，不再跑「团队协作」的
    /// 只读并行调研阶段，也不由模型自动起标题（标题就是参与员工的名字）。
    pub fn is_team_chat(&self) -> bool {
        !self.kind.is_agent()
    }

    /// 这条对话是不是**群聊形态**：员工群聊，或者在普通 / 开发者模式里点名了员工
    /// 的「拉群协作」（主 agent + 点名的员工一起干活，见 [`Conversation::team_pick`]）。
    /// 这类对话在聊天区按群聊展示（头像用群组图标，参与者在右侧「聊天信息」里），
    /// 标题仍是模型生成的聊天名；会话列表只有标题一行，不再挂标记。
    pub fn is_group_like(&self) -> bool {
        self.kind.is_group() || !self.team_pick().is_empty()
    }

    /// 群聊里的员工数：员工群聊是群成员数，拉群协作是点名的员工数；其他对话为 0。
    pub fn group_member_count(&self) -> usize {
        match &self.kind {
            TeamChatKind::Group { members } => unique_members(members).len(),
            _ => self.team_pick().len(),
        }
    }

    /// 聊天区的发言是否按聊天气泡（飞书 / 企微式）展示，而不是正文直排。
    ///
    /// * 员工单聊 / 员工群聊：一条发言就是一颗气泡，头像用这位员工的；
    /// * 点名了团队成员协作的对话（普通 / 开发者模式里点「拉群协作」点进 1–2 位
    ///   员工，见 [`Conversation::team_pick`]）：同上，谁说了什么一眼分得清；
    /// * AI 团队模式（全员参与）与没点名的普通编程对话：正文直排。
    ///
    /// 只决定样式：思考与工具调用（过程时间线）在这些对话里同样保留，只是收在
    /// 气泡顶部那条「思考与执行过程」后面，点一下展开（见 `views::chat::render_messages`）。
    pub fn uses_chat_bubble(&self) -> bool {
        self.is_team_chat() || !self.team_pick().is_empty()
    }

    /// 员工 id 列表（单聊一个、群聊多个、普通对话为空）。
    pub fn team_member_ids(&self) -> Vec<String> {
        self.kind.member_ids()
    }

    /// 这条对话的「负责人」员工：单聊就是那位员工；群聊是组长（在群聊执行阶段
    /// 落地任务的那位，见 [`Conversation::group_executor_id`]）；普通对话为 `None`。
    /// `roster` 是这条对话所属项目的员工名单。
    pub fn team_lead<'a>(&self, roster: &'a [TeamMember]) -> Option<&'a TeamMember> {
        match &self.kind {
            TeamChatKind::Agent => None,
            TeamChatKind::Direct { member } => member_of(roster, member),
            TeamChatKind::Group { .. } => self
                .group_executor_id(roster)
                .as_deref()
                .and_then(|id| member_of(roster, id)),
        }
    }

    /// 群聊里负责执行的组长 id：用户在最新一条请求里 `@` 了谁就由谁来执行，
    /// 没有点名时由群里排第一位的成员（组长）执行。单聊返回那位员工，普通对话
    /// 返回 `None`。`roster` 是这条对话所属项目的员工名单。
    pub fn group_executor_id(&self, roster: &[TeamMember]) -> Option<String> {
        match &self.kind {
            TeamChatKind::Agent => None,
            TeamChatKind::Direct { member } => {
                (!member.trim().is_empty()).then(|| member.clone())
            }
            TeamChatKind::Group { members } => {
                let members = unique_members(members);
                if members.is_empty() {
                    return None;
                }
                let request = self
                    .messages
                    .iter()
                    .rev()
                    .find(|message| message.role == Role::User)
                    .map(|message| message.text.as_str())
                    .unwrap_or_default();
                Some(pick_group_executor(&members, request, roster))
            }
        }
    }

    /// 群成员（群聊按群内顺序、单聊就一位），按项目员工名单解析。
    pub fn team_members_of_kind<'a>(&self, roster: &'a [TeamMember]) -> Vec<&'a TeamMember> {
        self.team_member_ids()
            .iter()
            .filter_map(|id| member_of(roster, id))
            .collect()
    }

    /// 把一位员工拉进群聊 / 移出群聊。普通对话与单聊不受影响（返回 `false`）。
    /// 群里至少有 1 个成员：最后一个成员不允许被移出（要结束这条群聊请删除对话）。
    pub fn toggle_group_member(&mut self, member_id: &str, roster: &[TeamMember]) -> bool {
        if member_of(roster, member_id).is_none() {
            return false;
        }
        let TeamChatKind::Group { members } = &mut self.kind else {
            return false;
        };
        if let Some(index) = members.iter().position(|id| id == member_id) {
            if members.len() <= 1 {
                return false;
            }
            members.remove(index);
        } else {
            members.push(member_id.to_string());
        }
        *members = unique_members(members);
        true
    }

    /// 在当前对话的团队成员点名列表里 toggle 一名成员（只在非 AI 团队模式下
    /// 生效）。超过 [`MAX_CHAT_TEAM_MEMBERS`] 时拒绝新增并返回
    /// [`TeamPickOutcome::Full`]，调用方据此给出「先取消一个」的提示。
    pub fn toggle_team_member(&mut self, member_id: &str) -> TeamPickOutcome {
        if let Some(index) = self.team_members.iter().position(|id| id == member_id) {
            self.team_members.remove(index);
            return TeamPickOutcome::Unpicked;
        }
        if self.team_members.len() >= MAX_CHAT_TEAM_MEMBERS {
            return TeamPickOutcome::Full;
        }
        self.team_members.push(member_id.to_string());
        TeamPickOutcome::Picked
    }

    /// 当前对话点名的成员（保持点名顺序，去掉重复项）。
    pub fn team_pick(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for id in &self.team_members {
            if !out.contains(id) {
                out.push(id.clone());
            }
        }
        out
    }

    /// 老数据迁移：已被合并掉的员工 id（`ui` → `ux`，见
    /// [`canonical_member_id`]）在会话里出现的每一处 —— 点名的成员、单聊对象、
    /// 群成员、消息与计划的 `speaker` —— 换成现在的 id，成员列表顺带去重。
    /// 返回是否有改动。
    pub fn migrate_legacy_member_ids(&mut self) -> bool {
        let mut changed = false;
        for id in &mut self.team_members {
            canonicalize_member_id(id, &mut changed);
        }
        for slot in &mut self.plans {
            if let Some(speaker) = &mut slot.speaker {
                canonicalize_member_id(speaker, &mut changed);
            }
        }
        for message in &mut self.messages {
            if let Some(speaker) = &mut message.speaker {
                canonicalize_member_id(speaker, &mut changed);
            }
        }
        match &mut self.kind {
            TeamChatKind::Agent => {}
            TeamChatKind::Direct { member } => canonicalize_member_id(member, &mut changed),
            TeamChatKind::Group { members } => {
                for id in members.iter_mut() {
                    canonicalize_member_id(id, &mut changed);
                }
                let deduped = unique_members(members);
                if &deduped != members {
                    *members = deduped;
                    changed = true;
                }
            }
        }
        let deduped = unique_members(&self.team_members);
        if deduped != self.team_members {
            self.team_members = deduped;
            changed = true;
        }
        changed
    }

    /// `(done, total)` progress of the execution plan.
    /// 这条对话当前有的计划（一位员工一份）：新数据读 `plans`，老数据把那份
    /// 单计划当成「主 agent 的计划」。
    pub fn plan_slots(&self) -> Vec<MemberPlan> {
        if !self.plans.is_empty() {
            return self
                .plans
                .iter()
                .filter(|slot| !slot.steps.is_empty())
                .cloned()
                .collect();
        }
        if self.plan.is_empty() {
            return Vec::new();
        }
        vec![MemberPlan {
            speaker: None,
            steps: self.plan.clone(),
            message: self.plan_message,
        }]
    }

    /// 有没有任何一份计划。
    pub fn has_plan(&self) -> bool {
        !self.plans.is_empty() || !self.plan.is_empty()
    }

    /// 记下一位员工（`speaker`，`None` = 主 agent）的计划；同一位员工再次发布
    /// 就覆盖他自己的那一份，其他员工的计划不动。
    pub fn set_plan(&mut self, speaker: Option<String>, steps: Vec<PlanStep>, message: Option<usize>) {
        // 老数据的那一份先落到 `plans` 里，免得被新计划顶掉。
        if self.plans.is_empty() && !self.plan.is_empty() {
            self.plans.push(MemberPlan {
                speaker: None,
                steps: std::mem::take(&mut self.plan),
                message: self.plan_message.take(),
            });
        }
        if let Some(slot) = self
            .plans
            .iter_mut()
            .find(|slot| slot.speaker == speaker)
        {
            slot.steps = steps;
            if message.is_some() {
                slot.message = message;
            }
            return;
        }
        self.plans.push(MemberPlan {
            speaker,
            steps,
            message,
        });
    }

    /// 全部计划合计的 `(done, total)` 进度。
    pub fn plan_progress(&self) -> (usize, usize) {
        let slots = self.plan_slots();
        let done = slots
            .iter()
            .flat_map(|slot| slot.steps.iter())
            .filter(|step| step.status == PlanStepStatus::Done)
            .count();
        let total = slots.iter().map(|slot| slot.steps.len()).sum();
        (done, total)
    }

    /// 某一份计划对应的回复下标（面板上的「消息 #N」跳到它）。`message` 记的
    /// 下标要能和 `messages` 对上；对不上（消息被删 / 改过，或那一轮还没落盘）
    /// 时回落到最后一条跑过 `update_plan` 的回复。
    pub fn plan_message_index_for(&self, slot: &MemberPlan) -> Option<usize> {
        if let Some(index) = slot.message {
            if self
                .messages
                .get(index)
                .is_some_and(|msg| msg.role == Role::Ai)
            {
                return Some(index);
            }
        }
        self.messages
            .iter()
            .enumerate()
            .rev()
            .find(|(_, msg)| {
                msg.role == Role::Ai
                    && slot
                        .speaker
                        .as_deref()
                        .is_none_or(|id| msg.speaker.as_deref() == Some(id))
                    && msg
                        .rounds
                        .iter()
                        .any(|round| round.tools.iter().any(|tool| tool.kind == ToolKind::Plan))
            })
            .map(|(index, _)| index)
    }

    /// 第一份计划对应的回复下标（老调用方 / 测试用）。
    pub fn plan_message_index(&self) -> Option<usize> {
        let slots = self.plan_slots();
        slots.first().and_then(|slot| self.plan_message_index_for(slot))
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

    /// Flip the 置顶 flag (chat list right-click menu). Returns the new value.
    pub fn toggle_pinned(&mut self) -> bool {
        self.pinned = !self.pinned;
        self.pinned
    }

    /// Flip the 待办 flag (chat list right-click menu). Returns the new value.
    pub fn toggle_todo(&mut self) -> bool {
        self.todo = !self.todo;
        self.todo
    }

    /// Light up the 待办 flag because this chat just stored a requirement / to-do
    /// of its project. Already flagged chats stay untouched. Returns whether
    /// the flag changed.
    pub fn mark_todo(&mut self) -> bool {
        let changed = !self.todo;
        self.todo = true;
        changed
    }

    /// 归档这条对话：超出保留条数时自动调用，也可以从聊天列表的右键菜单手动归档。
    /// 置顶一并清掉 —— 置顶是「留在列表最上面」，跟归档互斥。
    pub fn archive(&mut self) {
        self.archived = true;
        self.pinned = false;
    }

    /// 取消归档，让这条对话回到聊天列表里。Returns whether anything changed.
    pub fn unarchive(&mut self) -> bool {
        let changed = self.archived;
        self.archived = false;
        changed
    }

    /// Whether the title is still the empty / "新对话" placeholder and may be
    /// replaced by an automatically generated one.
    pub fn title_is_placeholder(&self) -> bool {
        let title = self.title.trim();
        title.is_empty()
            || title == "新对话"
            || title == crate::ui::i18n::tr("新对话", "New Chat")
            || title == title_pending()
    }

    /// Whether an automatic title may be written for this conversation: it is
    /// still a placeholder, or it only carries the provisional first-message
    /// title (never a model-generated one).
    ///
    /// 员工群聊（以及点名员工协作的「拉群协作」）的标题也是**模型生成的聊天名**：
    /// 建群时先用成员名当临时标题，用户发出第一句话之后由模型换成正经的聊天名；
    /// 名字生成过一次（`title_auto`）就不再改写。员工单聊的标题固定是那位员工的名字。
    pub fn accepts_auto_title(&self, provisional: &str) -> bool {
        if self.kind.is_direct() {
            // 员工单聊的标题就是那位员工的名字，不需要模型起标题。
            return false;
        }
        if self.kind.is_group() && !self.title_auto {
            // 建群时的临时标题是成员名列表，和第一条消息推出来的 provisional 不一样，
            // 不能拿它来比；起过一次名字之后就交给 `title_auto` 守住。
            return true;
        }
        // 占位名、或者上一轮没推成（只剩临时标题，`title_auto` 为假）：都允许再推一次。
        // 首条消息只有一句「hi」时模型给不出标题，标题会退回临时名 —— 那时的临时名
        // 跟后面几轮算出来的 provisional 不一样，只比字符串会永远错过重推的机会，
        // 这条对话就再没有名字了。模型推成功一次之后（`title_auto`）就不再改写，
        // 用户手动改过的标题同样不动。
        self.title_is_placeholder() || !self.title_auto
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
        msg.mentions = extract_mentions(text);
        let catalog = crate::skill::catalog(None);
        msg.skills = crate::skill::extract_skill_refs(text, &catalog.skills);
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
        self.resolve_pending_confirmations(crate::ui::i18n::tr(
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
            return Err(crate::ui::i18n::tr(
                "请输入确认内容",
                "Please enter a confirmation answer",
            )
            .to_string());
        }
        let permission = self.permission;
        let mode = self.mode;
        let Some(msg) = self.messages.get_mut(message_index) else {
            return Err(crate::ui::i18n::tr(
                "找不到对应的需求确认",
                "Matching requirement confirmation not found",
            )
            .to_string());
        };
        let has_confirmation = msg.latest_confirmation().is_some();
        let Some(conf) = msg.pending_confirmation_mut() else {
            return Err(if has_confirmation {
                crate::ui::i18n::tr(
                    "该需求确认已经处理过了",
                    "This requirement confirmation was already resolved",
                )
                .to_string()
            } else {
                crate::ui::i18n::tr(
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
            (crate::ui::i18n::tr("其他", "Other"), crate::ui::i18n::tr("：", ": "))
        } else {
            (crate::ui::i18n::tr("选择", "Choice"), crate::ui::i18n::tr("：", ": "))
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
    crate::ui::i18n::tr("生成标题中…", "Naming chat…").to_string()
}

/// 推不出话题的那几句话：`hi`、`你好`、`在吗`…… 首条消息只是寒暄时不能拿它去
/// 让模型起标题，否则名字会定死在一句招呼上。
fn is_small_talk(text: &str) -> bool {
    let cleaned: String = text
        .chars()
        .filter(|ch| !ch.is_whitespace() && !"，。,.!?！？~～…、；;：:".contains(*ch))
        .collect();
    if cleaned.is_empty() {
        return true;
    }
    let lower = cleaned.to_lowercase();
    matches!(
        lower.as_str(),
        "hi" | "hello" | "hey" | "hai" | "yo" | "ok" | "okay" | "test" | "测试" | "你好" | "您好"
            | "在吗" | "在么" | "在" | "嗨" | "哈喽" | "哈罗" | "喂" | "嗯" | "早上好" | "早"
            | "早安" | "中午好" | "下午好" | "晚上好" | "晚安" | "谢谢" | "好的"
    )
}

/// 给标题生成用的原文：这条对话里用户说过的、有话题的那几句话（跳过寒暄），最多
/// 三段、1200 字。
///
/// 首条消息常常只是一句「hi」——那时推不出标题，先留着占位名；等用户说到正题，
/// 这里会把后面的话带上，模型就能补出一个真正的标题（见
/// [`Conversation::accepts_auto_title`] 的「临时标题可以再推一次」）。
pub fn title_source(conv: &Conversation) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    let mut chars = 0usize;
    for msg in conv.messages.iter().filter(|msg| msg.role == Role::User) {
        let text = msg.text.trim();
        if text.is_empty() {
            // 只有附件的一条（图片 / 文件）：拿文件名当话题线索。
            if msg.attachments.is_empty() {
                continue;
            }
            let names: Vec<String> = msg
                .attachments
                .iter()
                .map(|attachment| attachment.name.clone())
                .collect();
            let take: String = names.join("、").chars().take(400).collect();
            chars += take.chars().count();
            parts.push(take);
            if parts.len() >= 3 || chars >= 1200 {
                break;
            }
            continue;
        }
        if is_small_talk(text) {
            continue;
        }
        let take: String = text.chars().take(400).collect();
        chars += take.chars().count();
        parts.push(take);
        if parts.len() >= 3 || chars >= 1200 {
            break;
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n"))
    }
}

pub fn title_from_text(text: &str) -> String {
    let first_line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let clean = first_line.trim();
    if clean.is_empty() {
        crate::ui::i18n::tr("新对话", "New Chat").to_string()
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
    use crate::ui::i18n::tr;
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
    use crate::ui::i18n::tr;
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
    use crate::ui::i18n::tr;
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

/// 一位 AI 员工（一个角色就是一个员工）。
///
/// 员工是**项目级**的数据（见 [`ProjectTeam::members`]）：每个项目有自己的员工
/// 名单，可以新增、删除、改姓名 / 角色 / 职责 / 技能 / 能力；[`default_roster`]
/// 是自带的那几位默认员工，只叫角色名（产品经理 / 设计师 / 前端工程师 /
/// 后端工程师 / 测试工程师），不带昵称。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TeamMember {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub desc: String,
    /// 技能：这位员工会做的事，角色详情里以标签列出。
    #[serde(default)]
    pub skills: Vec<String>,
    /// 能力：这位员工能独立做到什么程度（含它可用的工具 / 权限边界）。
    #[serde(default)]
    pub ability: String,
    #[serde(default)]
    pub hue: u32,
}

impl TeamMember {
    /// 姓名。字段是同名的 `name`，这里保留读取方法，渲染处沿用 `member.name()`
    /// 的写法。
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn role(&self) -> &str {
        &self.role
    }

    pub fn desc(&self) -> &str {
        &self.desc
    }

    /// 能力说明（见 [`TeamMember::ability`]）。
    pub fn ability(&self) -> &str {
        &self.ability
    }

    /// 技能标签（见 [`TeamMember::skills`]）。
    pub fn skills(&self) -> Vec<&str> {
        self.skills.iter().map(String::as_str).collect()
    }

    /// 头像首字（姓名的第一个字），和聊天列表 / 消息气泡里的头像一致。
    pub fn initial(&self) -> String {
        self.name.chars().next().unwrap_or('a').to_string()
    }

    /// 「姓名 · 角色」，气泡与列表里到处用的展示名。没有角色时只有姓名。
    pub fn label(&self) -> String {
        if self.role.trim().is_empty() {
            self.name.clone()
        } else {
            format!("{} · {}", self.name, self.role)
        }
    }
}

/// 默认员工表的种子：`(中文, English)` 在 [`default_roster`] 里按当前语言解析，
/// 所以默认员工随语言切换而变。
struct MemberSeed {
    id: &'static str,
    name: (&'static str, &'static str),
    role: (&'static str, &'static str),
    desc: (&'static str, &'static str),
    skills: &'static [(&'static str, &'static str)],
    ability: (&'static str, &'static str),
    hue: u32,
}

/// 自带员工：只叫角色名，不带昵称，也不带「小艾 / 小码」这类代号。
const BUILTIN_MEMBERS: &[MemberSeed] = &[
    MemberSeed {
        id: "pm",
        name: ("产品经理", "Product manager"),
        role: ("需求分析", "Requirements"),
        desc: ("把一句话拆成可执行的任务", "Turn a sentence into actionable tasks"),
        skills: &[
            ("需求拆解", "Break down needs"),
            ("任务排期", "Task ordering"),
            ("验收标准", "Acceptance criteria"),
        ],
        ability: (
            "把一句话拆成可执行的任务清单并排出先后，协作里负责先定做什么、谁来做。",
            "Turns a sentence into an ordered, actionable task list and decides what to do first.",
        ),
        hue: crate::ui::theme::BRAND,
    },
    MemberSeed {
        id: "ux",
        name: ("设计师", "Designer"),
        role: ("界面与交互设计", "UI & interaction design"),
        desc: ("梳理交互流程，给出页面布局与配色", "Map flows and propose layout and colors"),
        skills: &[
            ("流程梳理", "Flow mapping"),
            ("布局设计", "Layout"),
            ("配色方案", "Color system"),
        ],
        ability: (
            "梳理页面流程与操作路径，并给出页面布局、间距与配色，落到具体的组件与样式建议上。",
            "Maps page flows and user paths, then proposes layout, spacing and colors down to concrete components and styles.",
        ),
        hue: crate::ui::theme::VIOLET,
    },
    MemberSeed {
        id: "fe",
        name: ("前端工程师", "Frontend engineer"),
        role: ("前端实现", "Frontend"),
        desc: ("编写界面与交互逻辑", "Write UI and interaction logic"),
        skills: &[
            ("界面编码", "UI coding"),
            ("交互逻辑", "Interaction logic"),
            ("联调修复", "Fixes & wiring"),
        ],
        ability: (
            "可读写工作区文件、执行命令，把方案直接写成代码并验证。",
            "Reads and writes workspace files and runs commands: turns the plan into working code.",
        ),
        hue: crate::ui::theme::AMBER,
    },
    MemberSeed {
        id: "data",
        name: ("后端工程师", "Backend engineer"),
        role: ("后端与数据", "Backend & data"),
        desc: ("实现接口、数据表与示例数据", "Build APIs, tables and sample data"),
        skills: &[
            ("接口实现", "API work"),
            ("数据建模", "Data modelling"),
            ("脚本命令", "Scripts & commands"),
        ],
        ability: (
            "设计数据表结构与接口，写服务端代码并跑命令验证，协作里负责落地后端逻辑。",
            "Designs tables and APIs and writes server-side code, verifying it by running commands.",
        ),
        hue: crate::ui::theme::BRAND_600,
    },
    MemberSeed {
        id: "qa",
        name: ("测试工程师", "QA engineer"),
        role: ("测试验证", "Testing"),
        desc: ("检查页面能否正常使用", "Verify pages work properly"),
        skills: &[
            ("用例设计", "Test cases"),
            ("回归检查", "Regression"),
            ("问题定位", "Bug triage"),
        ],
        ability: (
            "按用例逐条验证功能，复现问题并给出定位与修复建议。",
            "Walks the test cases, reproduces problems and points at the cause and the fix.",
        ),
        hue: crate::ui::theme::RED,
    },
];

/// 老数据里自带员工用过的旧姓名（id → 那些姓名，中英文各一份）：老版本里内置
/// 角色带昵称（小艾 / 小码 …），后来改成只叫角色名；设计一度拆成「交互设计师」
/// （`ux`）与「界面设计师」（`ui`）两位，现在合成了「设计师」。读盘时姓名还是
/// 这些旧名字的那几位由 [`ProjectTeam::rename_legacy_builtins`] 整份换成现在的
/// 默认资料（姓名 / 角色 / 职责 / 技能 / 能力），用户自己改过的名字不动。
const LEGACY_BUILTIN_NAMES: &[(&str, &[&str])] = &[
    ("pm", &["小艾", "Ai"]),
    (
        "ux",
        &[
            "小绘",
            "Hui",
            "交互设计师",
            "Interaction designer",
            "小蓝",
            "Lan",
            "界面设计师",
            "UI designer",
        ],
    ),
    ("fe", &["小码", "Ma"]),
    ("data", &["小析", "Xi"]),
    ("qa", &["小检", "Jian"]),
];

/// 已被合并掉的员工 id → 现在的 id。老数据（项目名单没迁移过的、会话里点名的
/// 成员、消息与计划的 `speaker`）里出现 `ui` 时一律当成 `ux`（设计师）。
pub fn canonical_member_id(id: &str) -> &str {
    match id {
        "ui" => "ux",
        other => other,
    }
}

/// 把一处存的员工 id 归位成现在的 id，顺手记下有没有改动。
fn canonicalize_member_id(slot: &mut String, changed: &mut bool) {
    let id = canonical_member_id(slot).to_string();
    if *slot != id {
        *slot = id;
        *changed = true;
    }
}

/// 这个姓名是不是自带员工 `id` 用过的旧名字（昵称、或者合并前的岗位名）。
/// 名单迁移时用它区分「还是自带资料」和「用户自己改过」。
fn is_legacy_builtin_name(id: &str, name: &str) -> bool {
    let name = name.trim();
    LEGACY_BUILTIN_NAMES
        .iter()
        .find(|(known, _)| *known == id)
        .is_some_and(|(_, names)| names.iter().any(|old| *old == name))
}

/// 项目自带员工名单（新建项目 / 恢复默认时用这份）。
pub fn default_roster() -> Vec<TeamMember> {
    BUILTIN_MEMBERS
        .iter()
        .map(|seed| TeamMember {
            id: seed.id.to_string(),
            name: crate::ui::i18n::tr(seed.name.0, seed.name.1).to_string(),
            role: crate::ui::i18n::tr(seed.role.0, seed.role.1).to_string(),
            desc: crate::ui::i18n::tr(seed.desc.0, seed.desc.1).to_string(),
            skills: seed
                .skills
                .iter()
                .map(|(zh, en)| crate::ui::i18n::tr(zh, en).to_string())
                .collect(),
            ability: crate::ui::i18n::tr(seed.ability.0, seed.ability.1).to_string(),
            hue: seed.hue,
        })
        .collect()
}

/// 自定义员工的头像配色调色板：新员工按名单序号轮取一个，改过的用自己存的。
pub const EMPLOYEE_HUES: &[u32] = &[
    crate::ui::theme::BRAND,
    crate::ui::theme::VIOLET,
    crate::ui::theme::GREEN,
    crate::ui::theme::AMBER,
    crate::ui::theme::RED,
    crate::ui::theme::BRAND_600,
];

/// 一个项目最多有多少位员工。名单是跟着项目走的，太多了 AI 团队模式一次要跑
/// 全员，成本按人数线性上升，所以封顶。
pub const MAX_ROSTER_MEMBERS: usize = 8;

/// 在项目员工名单里按 id 找一位员工。
pub fn member_of<'a>(roster: &'a [TeamMember], id: &str) -> Option<&'a TeamMember> {
    roster.iter().find(|member| member.id == id)
}

/// 解析一位员工，渲染用：先在项目名单里找（命中时借用，不分配），找不到就用
/// **内置员工**兜底 —— 员工被改名 / 删掉、老数据、远程项目（还没读到名单）时，
/// 消息上的 `speaker` 与计划上的 `speaker` 仍然能显示出头像与「姓名 · 角色」，
/// 而不是悄悄退化成普通助手气泡。已被合并掉的旧 id（`ui` → `ux`）先按
/// [`canonical_member_id`] 归位。内置名单里也没有就把 id 当姓名。
pub fn resolve_member<'a>(roster: &'a [TeamMember], id: &str) -> Option<Cow<'a, TeamMember>> {
    let id = id.trim();
    if id.is_empty() {
        return None;
    }
    let id = canonical_member_id(id);
    if let Some(member) = member_of(roster, id) {
        return Some(Cow::Borrowed(member));
    }
    if let Some(member) = default_roster().into_iter().find(|member| member.id == id) {
        return Some(Cow::Owned(member));
    }
    Some(Cow::Owned(TeamMember {
        id: id.to_string(),
        name: id.to_string(),
        role: String::new(),
        desc: String::new(),
        skills: Vec::new(),
        ability: String::new(),
        hue: crate::ui::theme::BRAND,
    }))
}

/// 普通 / 开发者模式下一个对话最多点名的团队成员数。
///
/// AI 团队模式会把项目里启用的成员全部跑一遍，那是用户明确要的「全员协作」；
/// 其他模式是「顺手带两个人干活」，每多一个成员就多一路并行请求（token 成本与
/// 限流风险都线性上升），所以这里封顶 2 个。
pub const MAX_CHAT_TEAM_MEMBERS: usize = 2;

/// 点名一个团队成员的结果，用于给出对应的提示文案。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TeamPickOutcome {
    /// 选中了这名成员。
    Picked,
    /// 取消了这名成员的选中。
    Unpicked,
    /// 已经点满 [`MAX_CHAT_TEAM_MEMBERS`] 个，先取消一个再选。
    Full,
}

/// 员工群聊里最多能有几位成员（就是整个员工名单上限）。
pub const MAX_GROUP_MEMBERS: usize = MAX_ROSTER_MEMBERS;

/// 团队会话的类型。
///
/// * [`TeamChatKind::Agent`]：普通对话，主 agent 干活（团队协作只是它的附加阶段）；
/// * [`TeamChatKind::Direct`]：和某一位员工单聊，这位员工就是这条对话的执行者；
/// * [`TeamChatKind::Group`]：把几位员工拉进一个群，用户说一句话，成员依次发言、
///   互相 @ 交办，最后组长把它们汇总并落地执行。
///
/// 存成内部标签的枚举（`{"kind":"group","members":["pm","fe"]}`），老数据里缺这个
/// 字段时按 `Agent` 处理，向后兼容。
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TeamChatKind {
    #[default]
    Agent,
    Direct {
        #[serde(default)]
        member: String,
    },
    Group {
        #[serde(default)]
        members: Vec<String>,
    },
}

impl TeamChatKind {
    pub fn is_agent(&self) -> bool {
        matches!(self, TeamChatKind::Agent)
    }

    pub fn is_direct(&self) -> bool {
        matches!(self, TeamChatKind::Direct { .. })
    }

    /// 群聊（成员数 ≥ 2）。成员被删到只剩一个人时仍算群聊：它是那条群对话本身，
    /// 只是暂时只有一个成员。
    pub fn is_group(&self) -> bool {
        matches!(self, TeamChatKind::Group { .. })
    }

    /// 参与这条对话的员工 id（单聊一个、群聊多个、普通对话为空）。
    pub fn member_ids(&self) -> Vec<String> {
        match self {
            TeamChatKind::Agent => Vec::new(),
            TeamChatKind::Direct { member } => {
                if member.trim().is_empty() {
                    Vec::new()
                } else {
                    vec![member.clone()]
                }
            }
            TeamChatKind::Group { members } => unique_members(members),
        }
    }

}

/// 去掉重复的员工 id，保持传入顺序。
fn unique_members(ids: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in ids {
        if !out.iter().any(|known| known == id) {
            out.push(id.clone());
        }
    }
    out
}

/// 群聊里负责落地执行的组长：请求里 `@` 了谁就由谁执行，没有点名时由群里排
/// 第一位的成员（组长）执行。`members` 是群成员 id（按群内顺序，非空），
/// `roster` 是这条对话所属项目的员工名单。
///
/// 点名同时认员工姓名与角色名（`@前端工程师` / `@Frontend engineer` /
/// `@前端实现`），写成整句也能命中。
pub fn pick_group_executor(members: &[String], request: &str, roster: &[TeamMember]) -> String {
    let cleaned = unique_members(members);
    let Some(first) = cleaned.first() else {
        return String::new();
    };
    // 按请求里出现的先后顺序找被 @ 到的成员：谁先被点到谁执行。
    let mut best: Option<(usize, &String)> = None;
    for id in &cleaned {
        let Some(member) = member_of(roster, id) else {
            continue;
        };
        for name in [member.name(), member.role()] {
            if name.trim().is_empty() {
                continue;
            }
            let needle = format!("@{name}");
            if let Some(pos) = request.find(&needle) {
                if best.is_none_or(|(at, _)| pos < at) {
                    best = Some((pos, id));
                }
            }
        }
    }
    best.map(|(_, id)| id.clone()).unwrap_or_else(|| first.clone())
}

/// 项目的 AI 团队配置（项目详情页 → AI 团队里改）。
///
/// 员工名单是**项目级**的（`members`）：每个项目可以有自己的员工，新建项目自带
/// [`default_roster`] 那几位默认员工，也能新增 / 删除 / 改资料 / 恢复默认。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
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
    /// 这个项目的员工名单（就是这条项目 AI 团队的成员，按显示顺序）。
    #[serde(default, deserialize_with = "deserialize_roster")]
    pub members: Vec<TeamMember>,
    /// 名单是否已经初始化过。老数据里没有这个字段（`false`）：读盘后由
    /// [`ProjectTeam::ensure_roster`] 灌一次默认员工；灌过一次之后用户把员工删光
    /// 也不会再自动补回来。
    #[serde(default)]
    pub seeded: bool,
}

impl Default for ProjectTeam {
    fn default() -> Self {
        Self {
            model_id: String::new(),
            permission: None,
            mode: None,
            members: default_roster(),
            seeded: true,
        }
    }
}

/// 读员工名单：老数据里 `members` 是一串员工 id（内置角色表的子集），读出来换成
/// 对应的默认员工；新数据是完整的员工对象。
fn deserialize_roster<'de, D>(deserializer: D) -> Result<Vec<TeamMember>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum RosterWire {
        Ids(Vec<String>),
        Members(Vec<TeamMember>),
    }
    Ok(match Option::<RosterWire>::deserialize(deserializer)? {
        Some(RosterWire::Members(members)) => members,
        Some(RosterWire::Ids(ids)) => default_roster()
            .into_iter()
            .filter(|member| ids.iter().any(|id| id == &member.id))
            .collect(),
        None => Vec::new(),
    })
}

impl ProjectTeam {
    /// 这个项目的员工名单。
    pub fn roster(&self) -> &[TeamMember] {
        &self.members
    }

    /// 名单里有没有这位员工。
    pub fn member_enabled(&self, id: &str) -> bool {
        self.members.iter().any(|member| member.id == id)
    }

    /// 名单里的一位员工。
    pub fn member(&self, id: &str) -> Option<&TeamMember> {
        self.members.iter().find(|member| member.id == id)
    }

    /// 项目的员工（名单里的全部，按显示顺序）。
    pub fn active_members(&self) -> Vec<&TeamMember> {
        self.members.iter().collect()
    }

    /// Members a conversation picked (`picked`), intersected with the project's
    /// roster, in roster order and capped at [`MAX_CHAT_TEAM_MEMBERS`]. A pick
    /// left behind after the user removed that employee simply drops out.
    pub fn picked_members(&self, picked: &[String]) -> Vec<&TeamMember> {
        self.members
            .iter()
            .filter(|member| picked.iter().any(|id| id == &member.id))
            .take(MAX_CHAT_TEAM_MEMBERS)
            .collect()
    }

    /// 老数据 / 空名单：名单还没初始化过就灌入默认员工（只灌一次，之后用户删光
    /// 员工也不会再补回来）。
    pub fn ensure_roster(&mut self) {
        if !self.seeded {
            if self.members.is_empty() {
                self.members = default_roster();
            }
            self.seeded = true;
        }
    }

    /// 老数据里自带员工存的是旧名字（昵称 小艾 / 小码 …，或者合并前的岗位名
    /// 交互设计师 / 界面设计师）：整份换成现在的默认资料（产品经理 / 设计师 /
    /// 前端工程师 …，含角色 / 职责 / 技能 / 能力）。用户自己改过的姓名不是这些
    /// 旧名字，原样保留。返回是否有改动。
    pub fn rename_legacy_builtins(&mut self) -> bool {
        let defaults = default_roster();
        let mut changed = false;
        for member in &mut self.members {
            let Some(default) = defaults.iter().find(|known| known.id == member.id) else {
                continue;
            };
            // 已经是现在的名字（角色 / 职责 / 技能可能是用户自己改的）：不动。
            if member.name.trim() == default.name {
                continue;
            }
            if !is_legacy_builtin_name(&member.id, &member.name) {
                continue;
            }
            *member = default.clone();
            changed = true;
        }
        changed
    }

    /// 老版本把设计拆成「交互设计师」（`ux`）与「界面设计师」（`ui`）两位，现在
    /// 合成一位「设计师」，id 沿用 `ux`。名单里还有 `ui` 那位就并进来：`ui` 只在
    /// 用户改过资料、而 `ux` 那位还是自带资料时才顶替它，否则直接去掉。返回是否
    /// 有改动。
    pub fn merge_split_designer(&mut self) -> bool {
        let Some(ui_index) = self.members.iter().position(|member| member.id == "ui") else {
            return false;
        };
        let ui_member = self.members.remove(ui_index);
        let designer_name = default_roster()
            .into_iter()
            .find(|member| member.id == "ux")
            .map(|member| member.name)
            .unwrap_or_default();
        let ui_untouched =
            ui_member.name.trim() == designer_name || is_legacy_builtin_name("ux", &ui_member.name);
        match self.members.iter().position(|member| member.id == "ux") {
            // 名单里只有 ui 那位：换个 id 留着，资料不动。
            None => {
                let mut member = ui_member;
                member.id = "ux".to_string();
                self.members.insert(ui_index.min(self.members.len()), member);
            }
            Some(ux_index) => {
                let ux_untouched = self.members[ux_index].name.trim() == designer_name
                    || is_legacy_builtin_name("ux", &self.members[ux_index].name);
                // ux 那位还是自带资料、ui 那位被用户改过：保住用户改的那份。
                if ux_untouched && !ui_untouched {
                    let mut member = ui_member;
                    member.id = "ux".to_string();
                    self.members[ux_index] = member;
                }
            }
        }
        true
    }

    /// 恢复默认员工（把名单换回 [`default_roster`]）。
    pub fn reset_roster(&mut self) {
        self.members = default_roster();
        self.seeded = true;
    }

    /// 新增一位员工（`name` 起头，`role` 是岗位）。名单已满
    /// （[`MAX_ROSTER_MEMBERS`]）或姓名为空时返回 `None`，否则返回新员工的 id。
    pub fn add_member(&mut self, name: &str, role: &str) -> Option<String> {
        let name = name.trim();
        if name.is_empty() || self.members.len() >= MAX_ROSTER_MEMBERS {
            return None;
        }
        let mut n = 1usize;
        let id = loop {
            let candidate = format!("emp{n}");
            if !self.members.iter().any(|member| member.id == candidate) {
                break candidate;
            }
            n += 1;
        };
        let index = self.members.len();
        self.members.push(TeamMember {
            id: id.clone(),
            name: name.to_string(),
            role: role.trim().to_string(),
            desc: String::new(),
            skills: Vec::new(),
            ability: String::new(),
            hue: EMPLOYEE_HUES[index % EMPLOYEE_HUES.len()],
        });
        Some(id)
    }

    /// 改一位员工的资料（姓名 / 角色 / 职责 / 技能 / 能力）。姓名不能改空。
    pub fn edit_member(&mut self, id: &str, name: &str, role: &str, desc: &str) -> bool {
        let name = name.trim();
        if name.is_empty() {
            return false;
        }
        let Some(member) = self.members.iter_mut().find(|member| member.id == id) else {
            return false;
        };
        member.name = name.to_string();
        member.role = role.trim().to_string();
        member.desc = desc.trim().to_string();
        true
    }

    /// 去掉一位员工。名单里最后一位员工不允许删（要在项目页把项目删掉才行）。
    pub fn remove_member(&mut self, id: &str) -> bool {
        if self.members.len() <= 1 {
            return false;
        }
        let Some(index) = self.members.iter().position(|member| member.id == id) else {
            return false;
        };
        self.members.remove(index);
        true
    }
}

// -------------------------------------------------------------------------
// 项目需求与待办（项目详情 → 需求与待办）
// -------------------------------------------------------------------------

/// 项目的需求 / 待办合计上限：超了丢最旧的那一条，常驻状态有上限。
pub const MAX_PROJECT_REQUIREMENTS: usize = 200;
pub const MAX_PROJECT_TODOS: usize = 300;
/// 需求标题与描述、待办正文的字数上限（项目详情页输入与 AI 工具共用）。
pub const ITEM_TITLE_CHAR_LIMIT: usize = 120;
pub const ITEM_DETAIL_CHAR_LIMIT: usize = 600;
/// 注入 system prompt 时最多列多少条（未完成的待办 / 未完成的需求）。
pub const PROMPT_ITEMS_LIMIT: usize = 30;

/// 需求的状态。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequirementStatus {
    #[default]
    Open,
    InProgress,
    Done,
}

impl RequirementStatus {
    pub const ALL: [RequirementStatus; 3] = [
        RequirementStatus::Open,
        RequirementStatus::InProgress,
        RequirementStatus::Done,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Open => crate::ui::i18n::tr("待确认", "Open"),
            Self::InProgress => crate::ui::i18n::tr("进行中", "In progress"),
            Self::Done => crate::ui::i18n::tr("已实现", "Done"),
        }
    }

    /// 点一下状态标签切到下一个状态（待确认 → 进行中 → 已实现 → 待确认）。
    pub fn next(self) -> Self {
        match self {
            Self::Open => Self::InProgress,
            Self::InProgress => Self::Done,
            Self::Done => Self::Open,
        }
    }

    pub fn as_id(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::InProgress => "in_progress",
            Self::Done => "done",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim() {
            "open" | "待确认" => Some(Self::Open),
            "in_progress" | "进行中" => Some(Self::InProgress),
            "done" | "已实现" | "已完成" => Some(Self::Done),
            _ => None,
        }
    }
}

/// 需求的优先级（AI 工具与新建弹窗共用）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemPriority {
    High,
    #[default]
    Medium,
    Low,
}

impl ItemPriority {
    pub const ALL: [ItemPriority; 3] = [
        ItemPriority::High,
        ItemPriority::Medium,
        ItemPriority::Low,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::High => crate::ui::i18n::tr("高", "High"),
            Self::Medium => crate::ui::i18n::tr("中", "Medium"),
            Self::Low => crate::ui::i18n::tr("低", "Low"),
        }
    }

    pub fn as_id(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Medium => "medium",
            Self::Low => "low",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim().to_lowercase().as_str() {
            "high" | "高" => Some(Self::High),
            "medium" | "mid" | "中" => Some(Self::Medium),
            "low" | "低" => Some(Self::Low),
            _ => None,
        }
    }
}

/// 一条项目需求：标题 + 描述 + 状态 + 优先级。AI 与用户都能建。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRequirement {
    /// `req_<seq>`。
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub status: RequirementStatus,
    #[serde(default)]
    pub priority: ItemPriority,
    /// 谁建的：`None` = 用户；`Some(员工 id)` = 这位 AI 员工（`"ai"` 是主助手）。
    #[serde(default)]
    pub created_by: Option<String>,
    /// 这条需求是哪条对话记下来的（对话 id）。`None` = 直接在项目详情里建的，
    /// 属项目级的条目：对话下拉的「本对话」里不列它，「本项目」里照常列出。
    /// 老数据缺字段按项目级处理。
    #[serde(default)]
    pub conversation_id: Option<String>,
    #[serde(default)]
    pub created_at: u64,
}

/// 一条项目待办：可勾选完成，可挂在某条需求下。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectTodo {
    /// `todo_<seq>`。
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub done: bool,
    /// 挂在哪条需求下（[`ProjectRequirement::id`]）。
    #[serde(default)]
    pub requirement_id: Option<String>,
    #[serde(default)]
    pub created_by: Option<String>,
    /// 这条待办是哪条对话记下来的（对话 id）。`None` = 项目级（项目详情里建的）。
    #[serde(default)]
    pub conversation_id: Option<String>,
    #[serde(default)]
    pub created_at: u64,
}

/// 对话里勾选、随这条消息带给模型的一条需求 / 待办（发送那一刻的快照，之后改动
/// 项目里的条目不影响已发出的消息）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PickedItem {
    pub kind: PickedItemKind,
    /// 项目里的条目 id（`req_<seq>` / `todo_<seq>`）。
    pub id: String,
    /// 标题 / 待办正文。
    pub label: String,
    /// 需求描述，或待办的状态说明。
    #[serde(default)]
    pub detail: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PickedItemKind {
    Requirement,
    Todo,
}

impl PickedItemKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Requirement => crate::ui::i18n::tr("需求", "Requirement"),
            Self::Todo => crate::ui::i18n::tr("待办", "To-do"),
        }
    }
}

/// 「需求与待办」条目的类别（AI 工具与提示条共用）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    #[default]
    Requirement,
    Todo,
}

impl ItemKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Requirement => crate::ui::i18n::tr("需求", "Requirement"),
            Self::Todo => crate::ui::i18n::tr("待办", "To-do"),
        }
    }
}

/// AI 在对话里记入项目的一条需求 / 待办（挂在助手回复上，随消息落盘，可撤销）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemNotice {
    /// `itn_<seq>`（消息内唯一）。
    pub id: String,
    #[serde(default)]
    pub kind: ItemKind,
    /// 标题 / 待办正文（已按上限截断）。
    #[serde(default)]
    pub title: String,
    /// 需求描述（待办为空）。
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub priority: ItemPriority,
    /// 待办挂在哪条需求下（需求标题）。
    #[serde(default)]
    pub requirement: Option<String>,
    #[serde(default)]
    pub status: ItemNoticeStatus,
    /// 落盘后的条目 id（`Saved` 时填，撤销按它删）。
    #[serde(default)]
    pub target_id: String,
    /// 没能记下的原因，一句话。
    #[serde(default)]
    pub reason: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemNoticeStatus {
    #[default]
    Saved,
    Undone,
    Failed,
}

/// 一条助手回复最多挂几条「记入项目」提示条（超出直接丢弃）。
pub const MAX_ITEM_NOTICES: usize = 3;

/// 截断到 `limit` 个字符（按字符数，不按字节）。
pub fn truncate_item_text(text: &str, limit: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// 「需求与待办」弹窗里一行描述预览：换行 / 连续空白压成单个空格，再按字符数
/// 截断加省略号。描述为空（或只有空白）返回 `None`，调用处就不画这一行。
pub fn item_detail_preview(detail: &str, limit: usize) -> Option<String> {
    let mut collapsed = String::new();
    let mut gap = false;
    for ch in detail.trim().chars() {
        if ch.is_whitespace() {
            gap = !collapsed.is_empty();
            continue;
        }
        if gap {
            collapsed.push(' ');
            gap = false;
        }
        collapsed.push(ch);
    }
    if collapsed.is_empty() || limit == 0 {
        return None;
    }
    Some(truncate_item_text(&collapsed, limit))
}

fn item_created_by_label(created_by: &Option<String>) -> Option<String> {
    let by = created_by.as_deref()?;
    if by == "ai" {
        return Some(crate::ui::i18n::tr("AI", "AI").to_string());
    }
    Some(format!("AI · {by}"))
}

impl Project {
    /// 这个项目里 `req_<seq>` / `todo_<seq>` 的下一个序号（老数据的 id 可能带任意
    /// 数字，取现有最大号 + 1，删了条目也不会撞号）。
    fn next_item_seq(&self, prefix: &str) -> u64 {
        let mut seq = 0u64;
        for item in self.requirements.iter().map(|r| r.id.as_str()) {
            if let Some(rest) = item.strip_prefix(prefix) {
                if let Ok(n) = rest.parse::<u64>() {
                    seq = seq.max(n);
                }
            }
        }
        for item in self.todos.iter().map(|t| t.id.as_str()) {
            if let Some(rest) = item.strip_prefix(prefix) {
                if let Ok(n) = rest.parse::<u64>() {
                    seq = seq.max(n);
                }
            }
        }
        seq + 1
    }

    /// 新建一条需求。返回新条目的 id；标题为空（截断后）时返回 `None`。
    /// `conversation_id` 是记下这条需求的那条对话（`None` = 项目级，在项目详情里建的）。
    pub fn add_requirement(
        &mut self,
        title: &str,
        detail: &str,
        priority: ItemPriority,
        created_by: Option<&str>,
        conversation_id: Option<&str>,
        now: u64,
    ) -> Option<String> {
        let title = truncate_item_text(title, ITEM_TITLE_CHAR_LIMIT);
        if title.is_empty() {
            return None;
        }
        let detail = truncate_item_text(detail, ITEM_DETAIL_CHAR_LIMIT);
        let seq = self.next_item_seq("req_");
        let id = format!("req_{seq}");
        self.requirements.push(ProjectRequirement {
            id: id.clone(),
            title,
            detail,
            status: RequirementStatus::Open,
            priority,
            created_by: created_by.map(str::to_string),
            conversation_id: conversation_id.map(str::to_string),
            created_at: now,
        });
        while self.requirements.len() > MAX_PROJECT_REQUIREMENTS {
            self.requirements.remove(0);
        }
        Some(id)
    }

    /// 新建一条待办。`requirement_id` 指向不存在的需求时忽略这层关联。
    /// `conversation_id` 是记下这条待办的那条对话（`None` = 项目级）。
    pub fn add_todo(
        &mut self,
        text: &str,
        requirement_id: Option<&str>,
        created_by: Option<&str>,
        conversation_id: Option<&str>,
        now: u64,
    ) -> Option<String> {
        let text = truncate_item_text(text, ITEM_TITLE_CHAR_LIMIT);
        if text.is_empty() {
            return None;
        }
        let requirement_id = requirement_id
            .filter(|id| self.requirements.iter().any(|req| req.id == *id))
            .map(str::to_string);
        let seq = self.next_item_seq("todo_");
        let id = format!("todo_{seq}");
        self.todos.push(ProjectTodo {
            id: id.clone(),
            text,
            done: false,
            requirement_id,
            created_by: created_by.map(str::to_string),
            conversation_id: conversation_id.map(str::to_string),
            created_at: now,
        });
        while self.todos.len() > MAX_PROJECT_TODOS {
            self.todos.remove(0);
        }
        Some(id)
    }

    pub fn requirement(&self, id: &str) -> Option<&ProjectRequirement> {
        self.requirements.iter().find(|req| req.id == id)
    }

    fn requirement_mut(&mut self, id: &str) -> Option<&mut ProjectRequirement> {
        self.requirements.iter_mut().find(|req| req.id == id)
    }

    pub fn todo(&self, id: &str) -> Option<&ProjectTodo> {
        self.todos.iter().find(|todo| todo.id == id)
    }

    pub fn toggle_todo(&mut self, id: &str) -> bool {
        match self.todos.iter_mut().find(|todo| todo.id == id) {
            Some(todo) => {
                todo.done = !todo.done;
                true
            }
            None => false,
        }
    }

    pub fn remove_todo(&mut self, id: &str) -> bool {
        let before = self.todos.len();
        self.todos.retain(|todo| todo.id != id);
        self.todos.len() != before
    }

    /// 需求的状态切到下一个（待确认 → 进行中 → 已实现）。
    pub fn cycle_requirement_status(&mut self, id: &str) -> bool {
        match self.requirement_mut(id) {
            Some(req) => {
                req.status = req.status.next();
                true
            }
            None => false,
        }
    }

    /// 改需求的优先级。
    pub fn set_requirement_priority(&mut self, id: &str, priority: ItemPriority) -> bool {
        match self.requirement_mut(id) {
            Some(req) => {
                req.priority = priority;
                true
            }
            None => false,
        }
    }

    /// 行内改一条需求的标题 / 描述 / 优先级。标题截断后为空就什么都不改（返回
    /// `false`，调用处留着编辑表单让用户补上）。
    pub fn update_requirement(
        &mut self,
        id: &str,
        title: &str,
        detail: &str,
        priority: ItemPriority,
    ) -> bool {
        let title = truncate_item_text(title, ITEM_TITLE_CHAR_LIMIT);
        if title.is_empty() {
            return false;
        }
        let detail = truncate_item_text(detail, ITEM_DETAIL_CHAR_LIMIT);
        match self.requirement_mut(id) {
            Some(req) => {
                req.title = title;
                req.detail = detail;
                req.priority = priority;
                true
            }
            None => false,
        }
    }

    /// 行内改一条待办的文本。截断后为空就什么都不改（返回 `false`）。
    pub fn update_todo_text(&mut self, id: &str, text: &str) -> bool {
        let text = truncate_item_text(text, ITEM_TITLE_CHAR_LIMIT);
        if text.is_empty() {
            return false;
        }
        match self.todos.iter_mut().find(|todo| todo.id == id) {
            Some(todo) => {
                todo.text = text;
                true
            }
            None => false,
        }
    }

    /// 删一条需求：挂在它下面的待办保留，只把关联清掉。
    pub fn remove_requirement(&mut self, id: &str) -> bool {
        let before = self.requirements.len();
        self.requirements.retain(|req| req.id != id);
        let removed = self.requirements.len() != before;
        if removed {
            for todo in &mut self.todos {
                if todo.requirement_id.as_deref() == Some(id) {
                    todo.requirement_id = None;
                }
            }
        }
        removed
    }

    /// 建者标签：`None` = 用户，`Some("AI")` / `Some("AI · 产品经理")`。
    pub fn item_creator_label(created_by: &Option<String>) -> Option<String> {
        item_created_by_label(created_by)
    }

    /// 需求与待办注入 system prompt 的那一段：只列还没做完的（进行中 / 待确认的
    /// 需求、未勾选的待办），各自最多 [`PROMPT_ITEMS_LIMIT`] 条。这样模型能读到
    /// 项目里记着的事，不用把每一条都抄进记忆文档。
    pub fn items_prompt_context(&self) -> String {
        let open: Vec<&ProjectRequirement> = self
            .requirements
            .iter()
            .filter(|req| req.status != RequirementStatus::Done)
            .take(PROMPT_ITEMS_LIMIT)
            .collect();
        let pending: Vec<&ProjectTodo> = self
            .todos
            .iter()
            .filter(|todo| !todo.done)
            .take(PROMPT_ITEMS_LIMIT)
            .collect();
        if open.is_empty() && pending.is_empty() {
            return String::new();
        }
        let mut out = String::from(
            "\nProject requirements and to-dos (kept in the project detail page — read them here instead of looking for them in the memory notes; the user can also pick some to attach to a message):\n",
        );
        if !open.is_empty() {
            out.push_str("Requirements still open:\n");
            for req in open {
                out.push_str(&format!(
                    "- [{}][{}] {}",
                    req.status.as_id(),
                    req.priority.as_id(),
                    req.title
                ));
                if !req.detail.trim().is_empty() {
                    out.push_str(&format!(" — {}", req.detail.trim()));
                }
                out.push('\n');
            }
        }
        if !pending.is_empty() {
            out.push_str("To-dos not done yet:\n");
            for todo in pending {
                out.push_str(&format!("- {}", todo.text));
                if let Some(req) = todo
                    .requirement_id
                    .as_deref()
                    .and_then(|id| self.requirement(id))
                {
                    out.push_str(&format!(" (under requirement: {})", req.title));
                }
                out.push('\n');
            }
        }
        out.push_str("Use the project_items tool to add a requirement / to-do here when the user asks for something to be tracked, or when a chat produces follow-up work worth tracking.\n");
        out
    }

    /// 这个项目里属于某条对话、还没做完的条目数（对话下拉「本对话」与角标用）。
    pub fn open_item_count_in_conversation(&self, conversation_id: &str) -> usize {
        self.requirements
            .iter()
            .filter(|req| {
                req.status != RequirementStatus::Done
                    && req.conversation_id.as_deref() == Some(conversation_id)
            })
            .count()
            + self
                .todos
                .iter()
                .filter(|todo| {
                    !todo.done && todo.conversation_id.as_deref() == Some(conversation_id)
                })
                .count()
    }

    /// 项目里还没做完的条目数（项目详情 tab 的计数与对话下拉的计数用）。
    pub fn open_item_count(&self) -> usize {
        self.requirements
            .iter()
            .filter(|req| req.status != RequirementStatus::Done)
            .count()
            + self.todos.iter().filter(|todo| !todo.done).count()
    }

    /// 把勾选的条目（`req:<id>` / `todo:<id>`）快照成随消息带给模型的内容。已经
    /// 删掉的条目跳过。
    pub fn picked_item_snapshots(&self, picked: &[String]) -> Vec<PickedItem> {
        let mut out = Vec::with_capacity(picked.len());
        for key in picked {
            if let Some(id) = key.strip_prefix("req:") {
                if let Some(req) = self.requirement(id) {
                    let mut detail = req.detail.trim().to_string();
                    let status = format!("{} · {} {}", req.status.label(), crate::ui::i18n::tr("优先级", "priority"), req.priority.label());
                    if detail.is_empty() {
                        detail = status;
                    } else {
                        detail = format!("{detail} ({status})");
                    }
                    out.push(PickedItem {
                        kind: PickedItemKind::Requirement,
                        id: req.id.clone(),
                        label: req.title.clone(),
                        detail,
                    });
                }
            } else if let Some(id) = key.strip_prefix("todo:") {
                if let Some(todo) = self.todo(id) {
                    let detail = if todo.done {
                        crate::ui::i18n::tr("已完成", "Done").to_string()
                    } else {
                        crate::ui::i18n::tr("未完成", "Not done").to_string()
                    };
                    out.push(PickedItem {
                        kind: PickedItemKind::Todo,
                        id: todo.id.clone(),
                        label: todo.text.clone(),
                        detail,
                    });
                }
            }
        }
        out
    }
}

/// 项目里一条需求 / 待办的勾选键（存进 `Conversation::picked_items`）。
pub fn picked_item_key(kind: PickedItemKind, id: &str) -> String {
    match kind {
        PickedItemKind::Requirement => format!("req:{id}"),
        PickedItemKind::Todo => format!("todo:{id}"),
    }
}


/// 侧栏项目名称可选的配色（`0xRRGGBB`）：色相彼此拉开，浅色与深色背景上都看
/// 得清（深色下由 `theme::project_ink` 再提亮一档）。自动配色从这里挑。
pub const PROJECT_COLORS: &[u32] = &[
    0x2563EB, // 蓝
    0x7C3AED, // 紫
    0xDB2777, // 粉
    0xDC2626, // 红
    0xD97706, // 琥珀
    0x65A30D, // 黄绿
    0x059669, // 绿
    0x0891B2, // 青
];

/// 按项目 key（工作目录路径 / `ssh://…`）挑一个自动配色：FNV-1a 散列出调色板
/// 下标，所以看起来是随机的，但同一个项目每次启动都是同一个颜色（不会一重启
/// 就换个色）。用户没设颜色时用它。
pub fn auto_project_color(key: &str) -> u32 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in key.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    PROJECT_COLORS[(hash % PROJECT_COLORS.len() as u64) as usize]
}

/// 解析用户填的颜色：`#RRGGBB` 或 `RRGGBB`（`#` 可省，两侧空白忽略）。别的写法
/// 一律当无效（`None`），弹窗据此提示格式不对。
pub fn parse_hex_color(text: &str) -> Option<u32> {
    let digits = text.trim().trim_start_matches('#');
    if digits.len() != 6 || !digits.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(digits, 16).ok()
}

/// 颜色在输入框里回填的写法（`#RRGGBB`）。
pub fn format_hex_color(hex: u32) -> String {
    format!("#{:06X}", hex & 0x00FF_FFFF)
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
    /// 沉淀到这个项目的规则 / 记忆（技能是文件，落在 `{项目根}/.aiapp/skills/`）。
    /// 老数据缺字段按空处理，`auto` 缺省为开。
    #[serde(default)]
    pub capabilities: ProjectCapabilities,
    /// 子项目归属：这个仓库挂在哪个总项目下（值是总项目的 `path`）。`None` 表示
    /// 顶层项目。多仓库工作区里打开的某个仓库就是总项目下的一个子项目，它的对话
    /// 仍记在自己名下，只是侧栏按总项目分组展示。老数据缺字段按顶层项目处理。
    #[serde(default)]
    pub parent: Option<String>,
    /// 关掉的子项目：对话与配置都还留着（重新打开即恢复），只是侧栏与搜索都
    /// 不再列出它。
    #[serde(default)]
    pub closed: bool,
    /// 侧栏里这个项目的名称颜色（`0xRRGGBB`）。`None` = 按项目 key 自动配色
    /// （[`auto_project_color`]）：同一个项目每次启动都是同一个颜色。老数据缺
    /// 字段按自动配色处理。
    #[serde(default)]
    pub color: Option<u32>,
    /// 项目需求（项目详情 → 需求与待办），AI 与用户都能建；老数据缺字段按空处理。
    #[serde(default)]
    pub requirements: Vec<ProjectRequirement>,
    /// 项目待办（同上），可勾选完成、可挂在某条需求下。
    #[serde(default)]
    pub todos: Vec<ProjectTodo>,
}

impl Project {
    /// 挂在总项目下的子项目（`parent` 指向一个总项目）。
    pub fn is_sub_project(&self) -> bool {
        self.parent.is_some()
    }

    /// 未绑定项目的保留桶（见 [`UNBOUND_PROJECT_KEY`]）：不是真正的项目，侧栏不把它
    /// 当项目分组列，也不参与项目级配置。
    pub fn is_unbound(&self) -> bool {
        is_unbound_key(&self.path)
    }

    /// 侧栏项目名称用的颜色：用户设了就用它，没设就按项目 key 自动配色。
    pub fn color_hex(&self) -> u32 {
        self.color.unwrap_or_else(|| auto_project_color(&self.path))
    }

    /// 已关闭的子项目：侧栏不显示、搜索也不命中，等用户再把它打开。
    pub fn is_closed_sub_project(&self) -> bool {
        self.parent.is_some() && self.closed
    }

    /// Prompt fragment describing the project's rules, memory and AI team,
    /// appended to the system prompt. Empty when none of them is configured.
    pub fn prompt_context(&self) -> String {
        let mut out = String::new();
        // 沉淀下来的规则（「必须 / 不要」）：硬约束，排在最前，模型最不容易忽略。
        if !self.capabilities.rules.is_empty() {
            out.push_str(
                "\nProject rules (hard constraints established in this project — follow them, do not argue):\n",
            );
            for entry in &self.capabilities.rules {
                out.push_str(&format!("- {}\n", entry.text.trim()));
            }
        }
        let memory = self.memory.trim();
        let notes = &self.capabilities.notes;
        if !memory.is_empty() || !notes.is_empty() {
            out.push_str("\nProject memory (notes the user keeps for this project):\n");
            if !memory.is_empty() {
                out.push_str(memory);
                out.push('\n');
            }
            // 沉淀下来的记忆条目（事实 / 偏好）：与手写的项目记忆同一段注入。
            for entry in notes {
                out.push_str(&format!("- {} (auto-captured)\n", entry.text.trim()));
            }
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
        out.push_str(&self.items_prompt_context());
        out
    }

    /// 这个项目最近一次对话活动的时间：`Conversation::updated_at` 的最大值。
    /// 侧栏按它倒序排项目，所以最新的对话能把项目顶到前面，旧项目自然排到后面。
    ///
    /// 一条对话都没有、或者老数据里 `updated_at` 全是 0（字段缺省）时退回
    /// `last_opened_at`：刚打开、还没开聊的项目不会因为「没有对话」沉到最下面。
    pub fn latest_activity_at(&self) -> u64 {
        let newest = self
            .conversations
            .iter()
            .map(|conv| conv.updated_at)
            .max()
            .unwrap_or(0);
        if newest > 0 {
            newest
        } else {
            self.last_opened_at
        }
    }

    pub fn latest_conversation_id(&self) -> Option<String> {
        if let Some(id) = &self.active_conversation {
            if self.conversations.iter().any(|c| &c.id == id) {
                return Some(id.clone());
            }
        }
        self.conversations
            .iter()
            .filter(|c| !c.archived)
            .max_by_key(|c| c.updated_at)
            .map(|c| c.id.clone())
    }

    /// Conversations in sidebar order: 置顶 (pinned) chats first, then most
    /// recently updated first. The sort is stable, so chats with the same
    /// `updated_at` keep their list order. 已归档的对话不在主列表里（它们收在
    /// [`Project::archived_conversations`] 里）。
    pub fn sorted_conversations(&self) -> Vec<&Conversation> {
        let mut list: Vec<&Conversation> = self
            .conversations
            .iter()
            .filter(|conv| !conv.archived)
            .collect();
        list.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
        });
        list
    }

    /// 已归档的对话，最近更新的在前：侧栏列表里没有它们，只在项目名称菜单的
    /// 「已归档」区里列出，不进主列表、不占保留条数。这里不截断，展开就全量列出。
    pub fn archived_conversations(&self) -> Vec<&Conversation> {
        let mut list: Vec<&Conversation> = self
            .conversations
            .iter()
            .filter(|conv| conv.archived)
            .collect();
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

    /// Keep only the newest `limit` conversations of this project in the chat
    /// list, 归档 (archiving) the older ones instead of deleting them. 置顶
    /// (pinned) conversations and conversations matched by `protected` (a turn
    /// still running for them) are never archived and do not count towards the
    /// limit; already archived conversations take no slot either. Nothing is
    /// removed: an archived chat keeps its record, messages and stats on disk
    /// and shows up under 「已归档」. Returns the ids archived by this call, in
    /// the order they fall out of the limit (newest first — the oldest chats
    /// are the last ones listed).
    pub fn archive_conversations(
        &mut self,
        limit: usize,
        protected: impl Fn(&str) -> bool,
    ) -> Vec<String> {
        // Rank the indices by `updated_at` descending; the sort is stable so
        // ties keep the list order.
        let mut order: Vec<usize> = (0..self.conversations.len()).collect();
        order.sort_by(|&a, &b| {
            self.conversations[b]
                .updated_at
                .cmp(&self.conversations[a].updated_at)
        });
        let mut slots = 0usize;
        let mut archived = Vec::new();
        for &index in &order {
            let conv = &self.conversations[index];
            // 已归档的不占条数，置顶与还在跑的（`protected`）既不归档也不占条数。
            if conv.archived || conv.pinned || protected(&conv.id) {
                continue;
            }
            if slots < limit {
                slots += 1;
            } else {
                archived.push(conv.id.clone());
            }
        }
        for id in &archived {
            if let Some(conv) = self.conversations.iter_mut().find(|c| &c.id == id) {
                conv.archive();
            }
        }
        archived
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

/// 未绑定项目对话的保留 key。
///
/// 侧栏顶部「新对话」开出来的对话不绑定任何项目，先挂在这个桶里：它不是一个项目 ——
/// [`ChatStore::sidebar_projects`] 不列它，侧栏也不给它分组表头，桶里的对话直接列在
/// 列表最上面。用户选了一个**有项目记录**的文件夹之后，对话会被挪进那个项目
/// （见 [`ChatStore::bind_conversation_to_project`]）；没有项目记录的文件夹不建项目，
/// 对话留在桶里。
pub const UNBOUND_PROJECT_KEY: &str = "chat://unbound";

/// 一条对话是不是还没有绑定项目（挂在未绑定桶里）。
pub fn is_unbound_key(key: &str) -> bool {
    key == UNBOUND_PROJECT_KEY
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ChatStore {
    #[serde(default)]
    pub projects: Vec<Project>,
    #[serde(default)]
    pub active_conversation: Option<String>,
    /// Global memory: free-form notes the user keeps across every project.
    /// Injected into the system prompt of every chat, before the project's own
    /// memory.
    #[serde(default)]
    pub global_memory: String,
    /// 用户「删除项目」删掉的项目 key（本地路径或 `ssh://host/dir`）。删除要持久：
    /// 重启后不能因为「上次打开的工作目录」还在，或者当前工作区还开着，就自动把项目
    /// 加回来；只有用户主动再打开这个目录（打开工作目录 / 命令行指定 / 在这里新建
    /// 对话）才把这个 key 从名单里去掉。
    #[serde(default)]
    pub deleted_projects: Vec<String>,
}

/// Prompt fragment of the global memory (shared by all projects). Empty when
/// the user has not written anything yet, so requests stay byte-identical.
pub fn global_memory_context(memory: &str) -> String {
    let memory = memory.trim();
    if memory.is_empty() {
        return String::new();
    }
    format!("\nGlobal memory (notes the user keeps for all projects):\n{memory}\n")
}

/// Everything the model should remember for one chat: the global memory first
/// (stable, shared by every project), then the project's own memory and AI
/// team. Empty string when neither is configured.
pub fn memory_context(global_memory: &str, project_context: &str) -> String {
    let mut out = global_memory_context(global_memory);
    out.push_str(project_context);
    out
}

impl ChatStore {
    /// Projects in sidebar order: 按项目里最新一条对话的时间倒序（最新的排最前，
    /// 老项目自然排到后面）。时间相同则保持加入顺序（`sort_by` 是稳定排序）；
    /// 没有对话的项目按 `last_opened_at` 参与排序，见 [`Project::latest_activity_at`]。
    /// 一个总项目的时间取它自己和挂在它下面的子项目里最新的那一条（子项目就
    /// 显示在这个分组里，新对话不该把这个分组留在后面）。
    ///
    /// 顶层项目：没有归属的总项目，加上父项目已经不在了的项目（删掉总项目后
    /// 遗留的引用一律按顶层显示，不能让它从侧栏消失）。
    pub fn sidebar_projects(&self) -> Vec<&Project> {
        let mut tops: Vec<&Project> = self
            .projects
            .iter()
            // 未绑定项目的桶不是一个项目：它没有分组表头，对话直接列在侧栏最上面
            // （见 [`ChatStore::unbound_conversations`]）。
            .filter(|project| !project.is_unbound() && !self.is_nested_sub_project(project))
            .collect();
        tops.sort_by(|a, b| self.group_activity_at(b).cmp(&self.group_activity_at(a)));
        tops
    }

    /// 未绑定项目的对话：侧栏顶部「新对话」开出来、还没绑定项目的对话，排在最上面
    /// （置顶优先，其余按最近更新倒序，与项目分组内同一个排序）。
    pub fn unbound_conversations(&self) -> Vec<&Conversation> {
        match self.projects.iter().find(|project| project.is_unbound()) {
            Some(bucket) => bucket.sorted_conversations(),
            None => Vec::new(),
        }
    }

    /// 未绑定桶里那条还没动过的新对话（多条时取最近更新的那条）：侧栏「新对话」
    /// 按钮看到它就切回去，不重复开空对话。
    pub fn untouched_unbound_conversation(&self) -> Option<&Conversation> {
        let bucket = self.projects.iter().find(|project| project.is_unbound())?;
        bucket
            .sorted_conversations()
            .into_iter()
            .find(|conv| conv.is_untouched_new_chat())
    }

    /// `project_index` 指向的项目里还没动过的新对话（多条时取最近更新的那条）。
    pub fn untouched_conversation_in(&self, project_index: usize) -> Option<&Conversation> {
        let project = self.projects.get(project_index)?;
        project
            .sorted_conversations()
            .into_iter()
            .find(|conv| conv.is_untouched_new_chat())
    }

    /// 一条对话是不是还没有绑定项目。
    pub fn conversation_is_unbound(&self, conversation_id: &str) -> bool {
        self.projects.iter().any(|project| {
            project.is_unbound() && project.conversations.iter().any(|c| c.id == conversation_id)
        })
    }

    /// 一条对话临时选的工作区目录（绝对路径）：只有挂在未绑定桶里、并且用户给它
    /// 挑过一个没有项目记录的文件夹的对话才有。
    pub fn conversation_temp_workspace(&self, conversation_id: &str) -> Option<&str> {
        let bucket = self.projects.iter().find(|project| project.is_unbound())?;
        bucket
            .conversations
            .iter()
            .find(|c| c.id == conversation_id)
            .and_then(|conv| conv.temp_workspace.as_deref())
            .map(str::trim)
            .filter(|dir| !dir.is_empty())
    }

    /// 记下 / 清掉一条未绑定对话的临时工作区。对话不在未绑定桶里就返回 `false`：
    /// 那种对话的工作目录由它所属的项目决定，不该再挂一个临时目录。
    pub fn set_conversation_temp_workspace(
        &mut self,
        conversation_id: &str,
        dir: Option<&str>,
    ) -> bool {
        let Some(bucket) = self.projects.iter_mut().find(|project| project.is_unbound()) else {
            return false;
        };
        let Some(conv) = bucket
            .conversations
            .iter_mut()
            .find(|c| c.id == conversation_id)
        else {
            return false;
        };
        conv.temp_workspace = dir
            .map(str::trim)
            .filter(|dir| !dir.is_empty())
            .map(str::to_string);
        true
    }

    /// 把一条未绑定对话的临时工作区保存为项目：按那个目录建（或复用）项目条目，
    /// 对话归入其中，临时工作区字段随之作废。返回落地的项目 key；对话没有临时
    /// 工作区、或归入失败返回 `None`（对话留在未绑定桶里不动）。
    pub fn save_temp_workspace_as_project(
        &mut self,
        conversation_id: &str,
        now: u64,
    ) -> Option<String> {
        let dir = self.conversation_temp_workspace(conversation_id)?.to_string();
        // 删掉过的目录重新存成项目：清掉删除记录，之后和普通项目一样保存、重启还原。
        self.revive_project(&dir);
        // 名字留空：由目录名兜底，和「打开工作目录」建出来的项目同名。
        let index = self.ensure_project(&dir, "", now);
        if !self.bind_conversation_to_project(conversation_id, index) {
            return None;
        }
        Some(dir)
    }

    /// 未绑定桶的下标；没有就建一个（桶是懒创建的，普通路径不会碰到它）。
    fn unbound_bucket_index(&mut self, now: u64) -> usize {
        if let Some(index) = self
            .projects
            .iter()
            .position(|project| project.is_unbound())
        {
            return index;
        }
        self.projects.push(Project {
            path: UNBOUND_PROJECT_KEY.to_string(),
            name: crate::ui::i18n::tr("未绑定项目", "No project").to_string(),
            last_opened_at: now,
            remote: None,
            conversations: Vec::new(),
            active_conversation: None,
            memory: String::new(),
            team: ProjectTeam::default(),
            capabilities: ProjectCapabilities::default(),
            parent: None,
            closed: false,
            color: None,
            requirements: Vec::new(),
            todos: Vec::new(),
        });
        self.projects.len() - 1
    }

    /// 在未绑定桶里开一条新对话（侧栏顶部「新对话」）：不建项目、不绑任何工作目录。
    pub fn create_unbound_conversation(
        &mut self,
        title: &str,
        permission: PermissionMode,
        mode: ChatMode,
        messages: Vec<AiMessage>,
        now: u64,
    ) -> String {
        let index = self.unbound_bucket_index(now);
        self.create_conversation(index, title, permission, mode, messages, now)
    }

    /// 把一条未绑定对话挪进 `project_index` 指向的已有项目：用户在「绑定项目」里
    /// 选了已有项目，或者选中的文件夹本来就有项目记录（调用方先确认过记录存在 ——
    /// 没有记录的文件夹不建项目）。返回是否真的挪了。
    pub fn bind_conversation_to_project(
        &mut self,
        conversation_id: &str,
        project_index: usize,
    ) -> bool {
        if self.projects.get(project_index).is_none_or(Project::is_unbound) {
            return false;
        }
        let Some(bucket_index) = self
            .projects
            .iter()
            .position(|project| project.is_unbound())
        else {
            return false;
        };
        if bucket_index == project_index {
            return false;
        }
        let Some(pos) = self.projects[bucket_index]
            .conversations
            .iter()
            .position(|c| c.id == conversation_id)
        else {
            return false;
        };
        let mut conv = self.projects[bucket_index].conversations.remove(pos);
        // 进了项目之后工作目录由项目决定：临时工作区跟着作废，别留着一条会让人
        // 误以为还在用那个文件夹的字段。
        conv.temp_workspace = None;
        if self.projects[bucket_index].active_conversation.as_deref() == Some(conversation_id) {
            self.projects[bucket_index].active_conversation = None;
            self.projects[bucket_index].active_conversation =
                self.projects[bucket_index].latest_conversation_id();
        }
        self.projects[project_index].conversations.push(conv);
        self.projects[project_index].active_conversation = Some(conversation_id.to_string());
        self.active_conversation = Some(conversation_id.to_string());
        true
    }

    /// 一个顶层项目分组最近的活动时间：它自己与名下（未关闭的）子项目的最新
    /// 对话时间里取最大值。
    fn group_activity_at(&self, top: &Project) -> u64 {
        self.sub_projects(&top.path)
            .iter()
            .map(|sub| sub.latest_activity_at())
            .fold(top.latest_activity_at(), u64::max)
    }

    /// `project` 是不是挂在某个还在的总项目下（即真正按子项目展示）。
    fn is_nested_sub_project(&self, project: &Project) -> bool {
        match project.parent.as_deref() {
            Some(parent) if parent != project.path => self.project_index(parent).is_some(),
            _ => false,
        }
    }

    /// 挂在 `parent` 下的子项目（按最新对话时间倒序，与顶层项目同一个规则），
    /// 跳过已关闭的。
    pub fn sub_projects(&self, parent: &str) -> Vec<&Project> {
        let mut subs: Vec<&Project> = self
            .projects
            .iter()
            .filter(|project| {
                !project.closed && project.parent.as_deref() == Some(parent) && project.path != parent
            })
            .collect();
        subs.sort_by(|a, b| b.latest_activity_at().cmp(&a.latest_activity_at()));
        subs
    }

    /// 把 `child` 作为 `parent` 的子项目挂上去（重开已关闭的子项目也走这里）。
    /// 两边都得存在、`child` 不能是 `parent` 自己，也不能把 `parent` 挂到自己
    /// 的子项目下面（避免引用环）。返回是否改动。
    pub fn attach_sub_project(&mut self, parent: &str, child: &str) -> bool {
        if parent == child
            || self.project_index(parent).is_none()
            || self.project_index(child).is_none()
        {
            return false;
        }
        // 子项目必须是「同一个工作区里的仓库」：本地目录的仓库挂在本地总项目下，
        // 远程仓库挂在同一台主机上的总项目下（跨主机 / 本地与远程混挂都不行）。
        if remote_host_of(parent) != remote_host_of(child) {
            return false;
        }
        // `parent` 自己挂在 `child` 下面的话，挂过去就成环了。
        if self
            .projects
            .iter()
            .find(|project| project.path == parent)
            .and_then(|project| project.parent.as_deref())
            == Some(child)
        {
            return false;
        }
        let Some(project) = self.project_mut(child) else {
            return false;
        };
        let changed = project.parent.as_deref() != Some(parent) || project.closed;
        project.parent = Some(parent.to_string());
        project.closed = false;
        changed
    }

    /// 关闭子项目：只收起侧栏入口，对话与配置都留在总项目下，重新打开即恢复。
    pub fn close_sub_project(&mut self, child: &str) -> bool {
        let Some(project) = self.project_mut(child) else {
            return false;
        };
        if project.parent.is_none() || project.closed {
            return false;
        }
        project.closed = true;
        true
    }

    /// 子项目所属总项目的名字（对话页页头面包屑用）。顶层项目返回 `None`。
    pub fn parent_name_of(&self, path: &str) -> Option<&str> {
        let project = self.projects.iter().find(|project| project.path == path)?;
        let parent = project.parent.as_deref()?;
        if parent == path {
            return None;
        }
        self.projects
            .iter()
            .find(|project| project.path == parent)
            .map(|project| project.name.as_str())
    }

    /// 老数据迁移：员工名册是项目级的数据，还没有名册的项目（`seeded == false`）
    /// 灌一次默认员工；名册里还留着合并前的「界面设计师」（`ui`）就并进
    /// 「设计师」（`ux`）；还是旧名字的自带员工换成现在的默认资料；会话里被合并
    /// 掉的员工 id 一并归位（见 [`Conversation::migrate_legacy_member_ids`]）。
    /// 读盘后调一次，之后用户删光员工也不会再补回来。
    pub fn migrate_rosters(&mut self) {
        for project in &mut self.projects {
            project.team.ensure_roster();
            project.team.merge_split_designer();
            project.team.rename_legacy_builtins();
            for conversation in &mut project.conversations {
                conversation.migrate_legacy_member_ids();
            }
        }
    }

    pub fn project_index(&self, path: &str) -> Option<usize> {
        self.projects.iter().position(|p| p.path == path)
    }

    /// Remove a project and its conversation history. Returns the ids of the
    /// removed conversations so the caller can drop per-conversation caches.
    /// Nothing on disk outside the chat store is touched.
    ///
    /// 删总项目会连带它下面的子项目一起删：子项目只存在于总项目的分组下，
    /// 单独留下就成了看不见的孤儿。删掉的 key 记进 [`ChatStore::deleted_projects`]，
    /// 这样重启后不会被启动流程又加回来（见 [`ChatStore::project_is_deleted`]）。
    pub fn remove_project(&mut self, path: &str) -> Vec<String> {
        // 未绑定桶不是用户删得掉的项目：它里面的对话一条条删（删对话或归档）就空了。
        if is_unbound_key(path) {
            return Vec::new();
        }
        if self.project_index(path).is_none() {
            return Vec::new();
        }
        let doomed: Vec<String> = self
            .projects
            .iter()
            .filter(|project| project.path == path || project.parent.as_deref() == Some(path))
            .map(|project| project.path.clone())
            .collect();
        for key in &doomed {
            if !self.project_is_deleted(key) {
                self.deleted_projects.push(key.clone());
            }
        }
        let mut ids: Vec<String> = Vec::new();
        self.projects.retain(|project| {
            if doomed.iter().any(|key| *key == project.path) {
                ids.extend(project.conversations.iter().map(|c| c.id.clone()));
                false
            } else {
                true
            }
        });
        if let Some(active) = self.active_conversation.clone() {
            if ids.iter().any(|id| *id == active) {
                self.active_conversation = self
                    .projects
                    .iter()
                    .filter(|project| !project.is_closed_sub_project())
                    .find_map(|p| p.latest_conversation_id());
            }
        }
        ids
    }

    /// `path` 是不是被用户「删除项目」删掉过的项目（删除记录见
    /// [`ChatStore::deleted_projects`]）。
    pub fn project_is_deleted(&self, path: &str) -> bool {
        self.deleted_projects.iter().any(|key| key == path)
    }

    /// 远程主机改名：引用这台主机的项目跟着搬过去——项目 key
    /// （`ssh://<old>/<dir>` → `ssh://<new>/<dir>`）、`remote.host_name`、
    /// 子项目的 `parent` 引用，以及 [`ChatStore::deleted_projects`] 里的删除记录
    /// （不改的话改名后删掉的项目又会被自动加回侧栏）。
    ///
    /// 返回 key 真的变了的 `(旧 key, 新 key)`：调用方据此把按 key 命名的产物目录
    /// 一起搬走。同名 / 空名字直接返回空列表。
    pub fn rename_remote_host(&mut self, old_name: &str, new_name: &str) -> Vec<(String, String)> {
        if old_name.is_empty() || new_name.is_empty() || old_name == new_name {
            return Vec::new();
        }
        let old_prefix = format!("ssh://{old_name}/");
        let new_prefix = format!("ssh://{new_name}/");
        let rekey = |key: &str| -> String {
            match key.strip_prefix(&old_prefix) {
                Some(rest) => format!("{new_prefix}{rest}"),
                None => key.to_string(),
            }
        };
        let mut rekeyed: Vec<(String, String)> = Vec::new();
        for project in &mut self.projects {
            let before = project.path.clone();
            let after = rekey(&before);
            if after != before {
                project.path = after.clone();
                rekeyed.push((before, after));
            }
            project.parent = project.parent.as_deref().map(rekey);
            if let Some(remote) = project.remote.as_mut() {
                if remote.host_name == old_name {
                    remote.host_name = new_name.to_string();
                }
            }
        }
        self.deleted_projects = self.deleted_projects.iter().map(|key| rekey(key)).collect();
        rekeyed
    }

    /// 用户主动再打开一个删掉过的项目（打开工作目录 / 命令行指定 / 在这里新建对话）：
    /// 把它的删除记录去掉，之后它就跟普通项目一样会被保存、被启动流程还原。
    /// 返回是否真的清掉了一条记录。
    pub fn revive_project(&mut self, path: &str) -> bool {
        let before = self.deleted_projects.len();
        self.deleted_projects.retain(|key| key != path);
        self.deleted_projects.len() != before
    }

    /// Shared access to the project with the given key.
    pub fn project(&self, path: &str) -> Option<&Project> {
        self.projects.iter().find(|p| p.path == path)
    }

    /// Mutable access to the project with the given key.
    pub fn project_mut(&mut self, path: &str) -> Option<&mut Project> {
        self.projects.iter_mut().find(|p| p.path == path)
    }

    /// 设置（`Some`）或恢复自动配色（`None`）侧栏里的项目名称颜色。项目不存在
    /// 返回 `false`，调用方据此不提示「已保存」。
    pub fn set_project_color(&mut self, path: &str, color: Option<u32>) -> bool {
        let Some(project) = self.project_mut(path) else {
            return false;
        };
        project.color = color;
        true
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
                .unwrap_or_else(|| crate::ui::i18n::tr("项目", "Project").to_string())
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
            capabilities: ProjectCapabilities::default(),
            parent: None,
            closed: false,
            color: None,
            requirements: Vec::new(),
            todos: Vec::new(),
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

    /// 把一个连接器从所有对话里摘掉（设置里断开一个外部服务时用）：断开之后它就不该
    /// 还挂在对话上。返回是否真的改到了东西，调用方据此决定要不要落盘。
    pub fn drop_connector(&mut self, id: &str) -> bool {
        let mut changed = false;
        for project in self.projects.iter_mut() {
            for conv in project.conversations.iter_mut() {
                let before = conv.connectors.len();
                conv.connectors.retain(|connector| connector != id);
                changed |= conv.connectors.len() != before;
            }
        }
        changed
    }

    /// 把所有选了某个智能体档案的对话回落到内置的通用助手（`agent_id = None`）：
    /// 设置里删掉一个档案时用。返回是否真的改到了东西，调用方据此决定要不要落盘。
    pub fn drop_agent(&mut self, id: &str) -> bool {
        let mut changed = false;
        for project in self.projects.iter_mut() {
            for conv in project.conversations.iter_mut() {
                if conv.agent_id.as_deref() == Some(id) {
                    conv.agent_id = None;
                    changed = true;
                }
            }
        }
        changed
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

    /// Flip the 置顶 flag of one conversation (chat list right-click menu).
    /// Returns the new value, or `None` when the id is unknown.
    pub fn toggle_conversation_pinned(&mut self, conversation_id: &str) -> Option<bool> {
        self.conversation_mut(conversation_id)
            .map(Conversation::toggle_pinned)
    }

    /// Flip the 待办 flag of one conversation (chat list right-click menu).
    /// Returns the new value, or `None` when the id is unknown.
    pub fn toggle_conversation_todo(&mut self, conversation_id: &str) -> Option<bool> {
        self.conversation_mut(conversation_id)
            .map(Conversation::toggle_todo)
    }

    /// Flag one conversation as 待办 without flipping it: called once a chat
    /// stored a requirement / to-do of its project. Returns whether the flag
    /// changed; an unknown id is a no-op.
    pub fn mark_conversation_todo(&mut self, conversation_id: &str) -> bool {
        self.conversation_mut(conversation_id)
            .is_some_and(Conversation::mark_todo)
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

    /// Apply the chat-list retention limit to every project, archiving the
    /// older conversations beyond it. `protected` ids (a turn still running for
    /// them) are never archived, and nothing is deleted: the records stay on
    /// disk and show up under 「已归档」. Returns the ids archived by this call,
    /// per project, in the order they fall out of the limit (newest first).
    pub fn archive_conversations(
        &mut self,
        limit: usize,
        protected: impl Fn(&str) -> bool,
    ) -> Vec<String> {
        let mut archived = Vec::new();
        for project in &mut self.projects {
            // 未绑定桶不按保留条数归档：那些对话是用户主动开的，没有「挂在某个项目
            // 下面的老对话」这一说。
            if project.is_unbound() {
                continue;
            }
            archived.extend(project.archive_conversations(limit, &protected));
        }
        archived
    }

    /// 归档 / 取消归档一条对话（聊天列表右键菜单与项目名称菜单的「已归档」区）。归档时置顶
    /// 一并清掉（见 [`Conversation::archive`]）。Returns the new archived state,
    /// or `None` when the id is unknown.
    pub fn set_conversation_archived(
        &mut self,
        conversation_id: &str,
        archived: bool,
    ) -> Option<bool> {
        let conv = self.conversation_mut(conversation_id)?;
        if archived {
            conv.archive();
        } else {
            conv.unarchive();
        }
        Some(conv.archived)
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
    /// 命中的这条对话已归档（搜索结果里它不在主列表，标题后面带「已归档」胶囊）。
    pub archived: bool,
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
        // 已关闭的子项目侧栏里看不到，搜索结果也不能把人带过去。
        if project.is_closed_sub_project() {
            continue;
        }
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
                    archived: conv.archived,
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
        return Err(crate::ui::i18n::tr(
            "请输入工作目录路径",
            "Please enter a working directory path",
        )
        .to_string());
    }
    let expanded = crate::core::prefs::expand_tilde(trimmed);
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

/// 远程项目 key（`ssh://<host_name>/<dir>`）里的主机名；本地项目 key 返回 `None`。
/// 子项目归属要靠它确认「同一个工作区里的仓库」在同一台机器上。
pub fn remote_host_of(key: &str) -> Option<&str> {
    let rest = key.strip_prefix("ssh://")?;
    rest.split_once('/')
        .map(|(host, _)| host)
        .filter(|host| !host.is_empty())
}

pub fn store_path() -> PathBuf {
    crate::core::prefs::config_dir().join("chat_store.json")
}

pub fn load_store_from(path: &Path) -> ChatStore {
    // The store is >10MB of JSON, so reading it through a heap `String` first
    // doubled the data on the heap (a 17MB buffer next to the parsed store) —
    // and on macOS that buffer's pages then stayed resident in the allocator as
    // a 17MB empty region for the rest of the session. Mapping the file lets
    // serde parse straight out of the page cache instead: no copy, no spike,
    // and the same speed as `from_str`.
    #[cfg(unix)]
    if let Some(mut store) = load_store_mapped(path) {
        store.migrate_rosters();
        return store;
    }
    let mut store = fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<ChatStore>(&text).ok())
        .unwrap_or_default();
    store.migrate_rosters();
    store
}

/// Parse the store out of a read-only mapping of `path`. `None` when the file
/// cannot be mapped (missing / empty / `mmap` refused) or its JSON is
/// malformed — the caller then falls back to `read_to_string`, which returns a
/// default store for the same cases.
#[cfg(unix)]
fn load_store_mapped(path: &Path) -> Option<ChatStore> {
    use std::os::unix::io::AsRawFd;

    let file = fs::File::open(path).ok()?;
    let len = usize::try_from(file.metadata().ok()?.len()).ok()?;
    if len == 0 {
        return None;
    }
    // SAFETY: `file` stays open for the whole mapping, `len` is its exact size,
    // and the mapping is read-only and private. The store is only ever written
    // by rename (`prefs::write_atomic_with`), so the inode we mapped cannot be
    // truncated under us — which is the one thing that would make a file
    // mapping fault. The mapping is dropped before returning.
    unsafe {
        let addr = libc::mmap(
            std::ptr::null_mut(),
            len,
            libc::PROT_READ,
            libc::MAP_PRIVATE,
            file.as_raw_fd(),
            0,
        );
        if addr == libc::MAP_FAILED {
            return None;
        }
        let bytes = std::slice::from_raw_parts(addr.cast::<u8>(), len);
        let parsed = serde_json::from_slice::<ChatStore>(bytes).ok();
        libc::munmap(addr, len);
        parsed
    }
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
    crate::core::prefs::write_atomic_with(path, |tmp| {
        let file = fs::File::create(tmp)?;
        let mut writer = std::io::BufWriter::new(file);
        serde_json::to_writer(&mut writer, store)
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::Other, err))?;
        std::io::Write::flush(&mut writer)
    })
}

/// Serialise the store as compact JSON into `buf` (which is cleared first).
///
/// The debounced background save uses this instead of cloning the store first:
/// a deep clone of a 17MB store is ~25MB of small string allocations on every
/// save, and the allocator kept the freed pages/fragments for the rest of the
/// session. Serialising in place needs no second copy of the data at all — the
/// caller keeps one reusable buffer and hands it to the background writer.
pub fn encode_store_into(
    buf: &mut Vec<u8>,
    store: &ChatStore,
) -> Result<(), serde_json::Error> {
    buf.clear();
    serde_json::to_writer(&mut *buf, store)
}

/// Write an already-serialised store to `path` atomically (temp file + rename).
pub fn write_encoded_store(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    crate::core::prefs::write_atomic_with(path, |tmp| fs::write(tmp, bytes))
}

pub fn save_store(store: &ChatStore) -> std::io::Result<()> {
    // Ephemeral runs (the offscreen snapshot harness) must never replace the
    // user's real conversation history.
    if crate::core::prefs::is_ephemeral() {
        return Ok(());
    }
    save_store_to(&store_path(), store)
}

/// 未发送的输入框草稿：`drafts.json`（与 `prefs.json` / `chat_store.json` 同目录），
/// 内容是「对话 id → 输入框里的文字」。重启后按对话 id 把草稿放回输入框。
pub fn drafts_path() -> PathBuf {
    crate::core::prefs::config_dir().join("drafts.json")
}

/// 读回上次退出时留下的草稿。文件缺失 / 读不动时是空表（不影响启动）。
///
/// 只保留有文字（去掉首尾空白后非空）的条目：空白草稿没有恢复的意义，也不该
/// 长期留在内存里。
pub fn load_drafts_from(path: &Path) -> HashMap<String, String> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(_) => return HashMap::new(),
    };
    serde_json::from_str::<HashMap<String, String>>(&text)
        .map(|drafts| {
            drafts
                .into_iter()
                .filter(|(_, text)| !text.trim().is_empty())
                .collect()
        })
        .unwrap_or_default()
}

pub fn load_drafts() -> HashMap<String, String> {
    load_drafts_from(&drafts_path())
}

pub fn save_drafts_to(path: &Path, drafts: &HashMap<String, String>) -> std::io::Result<()> {
    let mut kept: HashMap<&str, &str> = HashMap::new();
    for (id, text) in drafts {
        if !text.trim().is_empty() {
            kept.insert(id.as_str(), text.as_str());
        }
    }
    let text = serde_json::to_string(&kept)
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::Other, err))?;
    crate::core::prefs::write_atomic(path, &text)
}

pub fn save_drafts(drafts: &HashMap<String, String>) -> std::io::Result<()> {
    // 离屏快照harness（ephemeral）不碰用户真实的草稿文件。
    if crate::core::prefs::is_ephemeral() {
        return Ok(());
    }
    save_drafts_to(&drafts_path(), drafts)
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

/// What the agent reported about one request: the request it really sent and
/// the complete request that was cut down from it (all history plus this
/// turn's tool results), which is how big the conversation really is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ContextFootprint {
    pub sent: ContextEstimate,
    pub full: ContextEstimate,
    /// Tokens of earlier history that compaction left out of `sent`.
    pub compacted: u64,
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
    /// Completion tokens of the latest request (CLI 对话的「本轮输出」用它；内置
    /// 模型看的是累计值，这里同样记着不亏).
    #[serde(default)]
    pub last_completion_tokens: u64,
    /// Thinking tokens inside the latest request's completion (CLI 报回的
    /// `reasoning_output_tokens`，已含在 `last_completion_tokens` 里).
    #[serde(default)]
    pub last_reasoning_tokens: u64,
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
    /// 本地估算的「最近一次请求」大小，和 `last_prompt_tokens` 配对记下来：本轮
    /// 正在跑时，用这一轮的估算和它的差算出涨了多少（本地按字折 token，中文会高
    /// 估几倍，所以只有差值能用）。
    #[serde(default)]
    pub last_prompt_estimate: u64,
    /// Context split of the complete request (tool results included) of the
    /// last finished turn.
    #[serde(default)]
    pub last_full_breakdown: ContextBreakdown,
    /// True once at least one provider `usage` object was recorded.
    #[serde(default)]
    pub has_usage: bool,
}

impl ConversationStats {
    /// Add one turn's model calls and cumulative token usage. `usage` is the
    /// sum over every model call of the turn; use [`Self::record_last_request`]
    /// for the occupancy of a single request.
    pub fn record_usage(&mut self, calls: u64, usage: &crate::model::api::Usage) {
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
    ///
    /// `sent_estimate` is our own estimate of that same request; it is stored
    /// next to the provider's count so later growth of the request can be
    /// measured from it (see [`Self::context_occupancy`]).
    pub fn record_last_request(&mut self, usage: &crate::model::api::Usage, sent_estimate: u64) {
        if usage.prompt_tokens == 0 {
            return;
        }
        self.has_usage = true;
        self.last_prompt_tokens = usage.prompt_tokens;
        self.last_prompt_estimate = sent_estimate;
        self.last_cached_tokens = usage.cached_tokens;
        self.last_completion_tokens = usage.completion_tokens;
        self.last_reasoning_tokens = usage.reasoning_tokens;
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

    /// 上下文占用：装进模型窗口的体积，就取提供方为最近一次请求数出来的输入
    /// token（`last_prompt_tokens`）—— 那是模型真正收到的那份请求。
    ///
    /// `local_live` 是本轮正在跑时 agent 报的「即将发出的这次请求」的本地估算，
    /// 它和 `last_prompt_estimate`（上一轮被提供方数过的请求的本地估算）是同一
    /// 把尺子，差值就是这一轮涨出来的体积，加在提供方的数字上。差值只会往上加，
    /// 本地估算偏高不会把占用推高。
    ///
    /// 一次 usage 都没收到过（`last_prompt_tokens == 0`）才退回本地估算
    /// `local_estimate`。
    pub fn context_occupancy(&self, local_live: Option<u64>, local_estimate: u64) -> u64 {
        if self.last_prompt_tokens == 0 {
            return local_estimate;
        }
        let growth = local_live
            .filter(|_| self.last_prompt_estimate > 0)
            .map(|live| live.saturating_sub(self.last_prompt_estimate))
            .unwrap_or(0);
        self.last_prompt_tokens.saturating_add(growth)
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
        // `content` 可能是字符串，也可能是带图片的多模态数组（见
        // `app::prompt`）：数组只算文字段，图片本身不按字符折 token。
        let content_tokens = match message.get("content") {
            Some(serde_json::Value::String(text)) => estimate_tokens(text) + 4,
            Some(serde_json::Value::Array(parts)) => {
                parts
                    .iter()
                    .filter_map(|part| part.get("text").and_then(serde_json::Value::as_str))
                    .map(estimate_tokens)
                    .sum::<u64>()
                    + 4
            }
            _ => 4,
        };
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

/// 一条请求消息的正文：`content` 是字符串就用它，是多模态数组（文字段 + 图片段）就
/// 把文字段拼起来。历史压缩与摘要都按这一份文字走。
pub fn message_content_text(message: &serde_json::Value) -> String {
    match message.get("content") {
        Some(serde_json::Value::String(text)) => text.clone(),
        Some(serde_json::Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(serde_json::Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// `0.64` → `"64%"`.
pub fn format_percent(fraction: f32) -> String {
    format!("{:.0}%", (fraction.clamp(0.0, 1.0) * 100.0).round())
}

/// `0.997` → `"99.7%"`：缓存命中率这种「99.x 和 100 混在一起就看不出来」的比值用
/// 一位小数，避免 99.7% 被四舍五入成「100%」。
pub fn format_percent_tenth(fraction: f32) -> String {
    format!("{:.1}%", fraction.clamp(0.0, 1.0) * 100.0)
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

/// 输出速度的滑动窗口（秒）：只看最近这么长时间里流出的 token。
pub const SPEED_WINDOW_SECS: f64 = 2.0;
/// 至少要观察这么久才给数字：刚开头的半秒里窗口太短，算出来的速度会乱跳。
const SPEED_MIN_SPAN_SECS: f64 = 0.5;
/// 样本上限（33ms 一帧时，2 秒窗口只有 60 个样本；放宽只是防异常调用把内存撑大）。
const MAX_SPEED_SAMPLES: usize = 512;

/// 模型输出速度（token/s）：滑动窗口内的平均，供输入框下方的「输出 200 token/s」。
///
/// 观测由界面按帧喂进来（`now` 秒 + 这一轮已经流出的 token 总数）：窗口外的样本
/// 滑掉，但留一个落在窗口左边缘之前的样本当基准，所以数字覆盖的是整段窗口，而不是
/// 最后一帧的抖动。
#[derive(Debug, Default)]
pub struct OutputSpeed {
    samples: VecDeque<(f64, u64)>,
}

impl OutputSpeed {
    /// 喂一次观测：`now` 是这一刻（秒，同一轮内单调递增），`tokens` 是这一轮已经
    /// 流出的 token 总数。
    pub fn record(&mut self, now: f64, tokens: u64) {
        // 同一时刻 / 时间回退的样本直接盖掉：算速度要时间差。
        while self.samples.back().is_some_and(|&(t, _)| t >= now) {
            self.samples.pop_back();
        }
        self.samples.push_back((now, tokens));
        self.trim(now);
    }

    /// 当前速度（token/s）。窗口里没有新流出的 token（模型在思考、在跑工具）就是
    /// `None` —— 界面据此把数字收起来，不留一个过期的速度挂在那儿。
    pub fn speed(&mut self, now: f64) -> Option<f32> {
        self.trim(now);
        let &(start, tokens_at_start) = self.samples.front()?;
        let &(last, tokens) = self.samples.back()?;
        // 最后一次观测已经过了窗口：这段时间什么都没流出来。
        if now - last > SPEED_WINDOW_SECS {
            return None;
        }
        let span = now - start;
        if span < SPEED_MIN_SPAN_SECS || tokens <= tokens_at_start {
            return None;
        }
        let rate = (tokens - tokens_at_start) as f32 / span as f32;
        (rate >= 0.5).then_some(rate)
    }

    /// 丢掉窗口外的样本，保留窗口左边缘之前的第一个样本当基准。
    fn trim(&mut self, now: f64) {
        while self.samples.len() > 2 && now - self.samples[1].0 > SPEED_WINDOW_SECS {
            self.samples.pop_front();
        }
        while self.samples.len() > MAX_SPEED_SAMPLES {
            self.samples.pop_front();
        }
    }
}

/// 界面上的速度刷新间隔（秒）：这个数字每秒才变一次。
///
/// 界面是 33ms 一帧地刷的，逐帧换数字只会抖得看不清；中间的帧沿用上一次算出来的
/// 速度，等满一秒再换。
pub const SPEED_REFRESH_SECS: f64 = 1.0;

/// 速度刷新的节拍：`due(now)` 说这一刻该不该重新算速度，并排下一次的刷新时刻。
///
/// 第一次调用立刻触发（刚出字就干等一秒不合适），之后每隔 [`SPEED_REFRESH_SECS`]
/// 触发一次。
#[derive(Debug, Default)]
pub struct SpeedTicker {
    next_at: f64,
}

impl SpeedTicker {
    /// 这一刻要不要刷新速度显示。
    pub fn due(&mut self, now: f64) -> bool {
        if now < self.next_at {
            return false;
        }
        self.next_at = now + SPEED_REFRESH_SECS;
        true
    }
}

/// 输出速度的显示文本：`200 token/s`、`6.5 token/s`。
pub fn format_token_speed(tps: f32) -> String {
    if tps >= 10.0 {
        format!("{} token/s", tps.round() as u64)
    } else {
        format!("{tps:.1} token/s")
    }
}

/// Human friendly relative time for conversation records.
pub fn format_relative(timestamp_ms: u64, now_ms: u64) -> String {
    if timestamp_ms == 0 {
        return String::new();
    }
    let secs = now_ms.saturating_sub(timestamp_ms) / 1000;
    match secs {
        0..=59 => crate::ui::i18n::tr("刚刚", "Just now").to_string(),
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

    /// 测试里用的默认员工名单（内置那几位，只叫角色名）。
    fn roster() -> Vec<TeamMember> {
        default_roster()
    }

    /// 按 id 取一位内置员工（找不到就 panic，测试里写错 id 要立刻炸出来）。
    fn member(id: &str) -> TeamMember {
        member_of(&default_roster(), id)
            .cloned()
            .unwrap_or_else(|| panic!("unknown member {id}"))
    }

    /// `["pm", "fe"]` 这样的字面量列表。
    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|id| id.to_string()).collect()
    }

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
        // 老数据：只有那份单计划（`plan`），照样算得出进度。
        conv.plan = vec![
            PlanStep::new("a", PlanStepStatus::Done),
            PlanStep::new("b", PlanStepStatus::InProgress),
            PlanStep::new("c", PlanStepStatus::Pending),
        ];
        assert_eq!(conv.plan_progress(), (1, 3));

        // 新数据：一位员工一份，几份同时在就是合计进度。
        conv.set_plan(Some("fe".to_string()), vec![
            PlanStep::new("加按钮", PlanStepStatus::Done),
            PlanStep::new("排序", PlanStepStatus::Pending),
        ], None);
        conv.set_plan(Some("qa".to_string()), vec![
            PlanStep::new("验导出", PlanStepStatus::Pending),
            PlanStep::new("验排序", PlanStepStatus::Pending),
            PlanStep::new("验空数据", PlanStepStatus::Pending),
        ], Some(9));
        assert_eq!(conv.plan_slots().len(), 3);
        assert_eq!(conv.plan_progress(), (2, 8));

        // 同一位员工再发布：只覆盖自己那份。
        conv.set_plan(Some("fe".to_string()), vec![
            PlanStep::new("加按钮", PlanStepStatus::Done),
            PlanStep::new("排序", PlanStepStatus::Done),
        ], None);
        assert_eq!(conv.plan_slots().len(), 3);
        assert_eq!(conv.plan_progress(), (3, 8));

        // Plan steps round-trip through the store format.
        let json = serde_json::to_string(&conv).unwrap();
        let loaded: Conversation = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded.plans.len(), 3);
        assert_eq!(loaded.plan_progress(), (3, 8));
        // 读回来的每一份都还挂在自己的员工名下。
        let speakers: Vec<Option<String>> = loaded
            .plan_slots()
            .iter()
            .map(|slot| slot.speaker.clone())
            .collect();
        assert_eq!(speakers, vec![
            None,
            Some("fe".to_string()),
            Some("qa".to_string())
        ]);
    }

    /// 对话里选的大模型按对话保存（chat_store.json）：老数据缺字段按「跟全局当前
    /// 模型」处理；选过之后读回来还是同一个配置 id 与模型名（重启后不丢）。
    #[test]
    fn conversation_model_choice_roundtrips_and_defaults_to_none() {
        let legacy = r#"{"id":"c1","title":"旧对话"}"#;
        let old: Conversation = serde_json::from_str(legacy).unwrap();
        assert_eq!(old.model_id, None);
        assert_eq!(old.model_name, None);

        let mut conv = Conversation::new(
            "c2",
            "选模型",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            Vec::new(),
            0,
        );
        assert_eq!(conv.model_id, None);
        assert_eq!(conv.model_name, None);
        conv.model_id = Some("tencent".to_string());
        conv.model_name = Some("hunyuan-turbo".to_string());
        let json = serde_json::to_string(&conv).unwrap();
        assert!(json.contains("\"model_id\":\"tencent\""), "{json}");
        assert!(json.contains("\"model_name\":\"hunyuan-turbo\""), "{json}");
        let back: Conversation = serde_json::from_str(&json).unwrap();
        assert_eq!(back.model_id.as_deref(), Some("tencent"));
        assert_eq!(back.model_name.as_deref(), Some("hunyuan-turbo"));
    }

    #[test]
    fn plan_message_index_points_at_the_reply_that_published_the_plan() {
        let mut conv = Conversation::new(
            "c1",
            "t",
            PermissionMode::default(),
            ChatMode::Plan,
            vec![],
            1,
        );
        // No plan, nothing to point at.
        assert_eq!(conv.plan_message_index(), None);

        conv.messages.push(AiMessage::user("给客户列表加个导出按钮"));
        conv.messages.push(AiMessage::ai("计划如下：先看渲染位置，再加按钮。"));
        let steps = vec![PlanStep::new("看渲染位置", PlanStepStatus::Pending)];
        conv.set_plan(None, steps.clone(), None);
        // Nothing recorded yet and no update_plan trace in the transcript.
        assert_eq!(conv.plan_message_index(), None);
        // Written during the turn: the reply the plan came from.
        conv.set_plan(None, steps.clone(), Some(1));
        assert_eq!(conv.plan_message_index(), Some(1));

        // A stale index never points at a user message: it falls back to the
        // reply carrying the update_plan trace.
        conv.set_plan(None, steps.clone(), Some(0));
        assert_eq!(conv.plan_message_index(), None);
        conv.messages[1].rounds.push(AgentRound {
            tools: vec![ToolTrace::new("update_plan", "").with_kind(ToolKind::Plan)],
            ..AgentRound::default()
        });
        assert_eq!(conv.plan_message_index(), Some(1));

        // Out of range (the reply has not landed yet, or was removed).
        conv.set_plan(None, steps.clone(), Some(9));
        assert_eq!(conv.plan_message_index(), Some(1));

        // Round-trips through the store format.
        conv.set_plan(None, steps, Some(1));
        let json = serde_json::to_string(&conv).unwrap();
        let loaded: Conversation = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded.plans.len(), 1);
        assert_eq!(loaded.plans[0].message, Some(1));
        assert_eq!(loaded.plan_message_index(), Some(1));

        // An empty plan never claims a record.
        conv.set_plan(None, Vec::new(), Some(1));
        assert!(conv.plan_slots().is_empty());
        assert_eq!(conv.plan_message_index(), None);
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
        let usage = crate::model::api::Usage {
            prompt_tokens: 1000,
            completion_tokens: 200,
            total_tokens: 1200,
            cached_tokens: 600,
            reasoning_tokens: 0,
        };
        stats.record_usage(2, &usage);
        stats.record_last_request(&usage, 800);
        assert_eq!(stats.model_calls, 2);
        assert_eq!(stats.prompt_tokens, 1000);
        assert_eq!(stats.total_tokens, 1200);
        assert!(stats.has_usage);
        assert_eq!(stats.last_prompt_tokens, 1000);
        assert!((stats.cache_hit_rate().unwrap() - 0.6).abs() < 0.001);
        // A second turn accumulates and the latest request drives the rate.
        let usage2 = crate::model::api::Usage {
            prompt_tokens: 1500,
            completion_tokens: 100,
            total_tokens: 1600,
            cached_tokens: 1200,
            reasoning_tokens: 30,
        };
        stats.record_usage(1, &usage2);
        stats.record_last_request(&usage2, 1200);
        assert_eq!(stats.model_calls, 3);
        assert_eq!(stats.prompt_tokens, 2500);
        assert_eq!(stats.cached_tokens, 1800);
        assert_eq!(stats.last_prompt_tokens, 1500);
        // 最近一次请求的输出 / 思考也记着：CLI 对话的统计面板靠它显示「本轮输出」。
        assert_eq!(stats.last_completion_tokens, 100);
        assert_eq!(stats.last_reasoning_tokens, 30);
        assert!((stats.cache_hit_rate().unwrap() - 0.8).abs() < 0.001);
        // A turn with several model calls must not add their prompt tokens up
        // into the occupancy: only the last request describes one context.
        let summed = crate::model::api::Usage {
            prompt_tokens: 5000,
            completion_tokens: 300,
            total_tokens: 5300,
            cached_tokens: 1000,
            reasoning_tokens: 0,
        };
        stats.record_usage(3, &summed);
        stats.record_last_request(&usage2, 1200);
        assert_eq!(stats.model_calls, 6);
        assert_eq!(stats.last_prompt_tokens, 1500);
        assert!((stats.cache_hit_rate().unwrap() - 0.8).abs() < 0.001);
        // Zero usage still counts the call but records nothing else.
        let before = stats.clone();
        stats.record_usage(1, &crate::model::api::Usage::default());
        stats.record_last_request(&crate::model::api::Usage::default(), 0);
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
    fn context_occupancy_is_the_provider_count_plus_the_live_growth() {
        let mut stats = ConversationStats::default();
        // 一次 usage 都没收到过：只有本地估算。
        assert_eq!(stats.context_occupancy(None, 30_000), 30_000);
        assert_eq!(stats.context_occupancy(Some(12_000), 30_000), 30_000);
        // 提供方为这份请求数出 15_500，我们的估算当时是 42_000（中文按字折 token
        // 会高估）：占用就是提供方的 15_500，不是估算的 42_000。
        let usage = crate::model::api::Usage {
            prompt_tokens: 15_500,
            ..Default::default()
        };
        stats.record_last_request(&usage, 42_000);
        assert_eq!(stats.context_occupancy(None, 42_000), 15_500);
        // 本轮正在跑：即将发出的请求估算是 45_000，比配对那份多了 3_000 ——
        // 涨出来的 3_000 加在提供方的数字上（本地估算偏高只会让差值偏大，不会
        // 把提供方的数字换掉）。
        assert_eq!(stats.context_occupancy(Some(45_000), 42_000), 18_500);
        // 没有增长（估算比配对那份还小）就只报提供方的数字。
        assert_eq!(stats.context_occupancy(Some(40_000), 42_000), 15_500);
        // 没记到配对的估算（老数据 / 没有上下文报告的一轮）：差值无意义，不加。
        let mut stale = ConversationStats::default();
        stale.record_last_request(&usage, 0);
        assert_eq!(stale.context_occupancy(Some(45_000), 42_000), 15_500);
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
        // 缓存命中率保留一位小数：99.6% 不该被说成「100%」。
        assert_eq!(format_percent_tenth(0.996), "99.6%");
        assert_eq!(format_percent_tenth(0.64), "64.0%");
        assert_eq!(format_percent_tenth(1.4), "100.0%");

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
    fn output_speed_averages_a_sliding_window() {
        let mut speed = OutputSpeed::default();
        // 没有观测，或者观测时间还不够长：不给数字。
        assert_eq!(speed.speed(0.0), None);
        speed.record(0.0, 0);
        assert_eq!(speed.speed(0.2), None);
        // 稳定 100 token/s：0.5 秒里流出 50 token。
        for step in 1..=6u64 {
            speed.record(step as f64 * 0.1, step * 10);
        }
        let rate = speed.speed(0.6).unwrap();
        assert!((rate - 100.0).abs() < 0.5, "rate = {rate}");
        // 提到 300 token/s：窗口滑过低速的那段，数字跟上新速度。
        let mut t = 0.6;
        let mut tokens = 60u64;
        for _ in 0..40 {
            t += 0.1;
            tokens += 30;
            speed.record(t, tokens);
        }
        let rate = speed.speed(t).unwrap();
        assert!((rate - 300.0).abs() < 5.0, "rate = {rate}");
        // 停止输出：先变小，满一个窗口之后不再报数字。
        let fading = speed.speed(t + 1.0).unwrap();
        assert!(fading < rate, "fading = {fading}");
        assert_eq!(speed.speed(t + SPEED_WINDOW_SECS + 0.1), None);
    }

    #[test]
    fn output_speed_stays_quiet_when_nothing_streams() {
        let mut speed = OutputSpeed::default();
        // 时间在走、token 没变多（模型在思考 / 在跑工具）：不给速度。
        speed.record(0.0, 0);
        speed.record(0.6, 0);
        assert_eq!(speed.speed(0.6), None);
        // 再流出 60 token：速度按实际观测时长算，之后随窗口淡出。
        speed.record(1.2, 60);
        let rate = speed.speed(1.2).unwrap();
        assert!((rate - 50.0).abs() < 0.5, "rate = {rate}");
        assert!(speed.speed(2.5).unwrap() < rate);
        assert_eq!(speed.speed(3.3), None);
        // 显示文本：两位以上取整，一位小数留给很慢的输出。
        assert_eq!(format_token_speed(200.4), "200 token/s");
        assert_eq!(format_token_speed(1000.0), "1000 token/s");
        assert_eq!(format_token_speed(6.54), "6.5 token/s");
    }

    #[test]
    fn speed_ticker_refreshes_once_a_second() {
        let mut ticker = SpeedTicker::default();
        // 第一帧就给出一个数字（此时窗口还不够长，速度为 None，界面不显示）。
        assert!(ticker.due(0.0));
        // 中间那些 33ms 的帧不刷新。
        assert!(!ticker.due(0.033));
        assert!(!ticker.due(0.5));
        assert!(!ticker.due(0.999));
        // 满一秒才换下一个数字。
        assert!(ticker.due(1.0));
        assert!(!ticker.due(1.033));
        assert!(!ticker.due(1.9));
        assert!(ticker.due(2.0));
        // 卡了一帧（两次调用间隔超过一秒）也不会漏拍：立刻刷新并重新排期。
        assert!(ticker.due(3.5));
        assert!(!ticker.due(3.6));
        assert!(ticker.due(4.5));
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
    fn a_greeting_first_message_does_not_lock_the_title() {
        // 首条消息只有一句「hi」：推不出话题，不给模型送（原文为空）。
        let mut conv = Conversation::new(
            "c9",
            "新对话",
            PermissionMode::default(),
            ChatMode::default(),
            Vec::new(),
            1,
        );
        conv.push_user_request("hi", 10);
        assert_eq!(title_source(&conv), None);
        // 用户说到正题之后：原文带上这句话，临时标题（上一轮退回的占位名）可以再推一次。
        conv.push_user_request("把客户列表加一个导出按钮", 20);
        let source = title_source(&conv).expect("有话题的原文");
        assert!(source.contains("导出按钮"));
        let provisional = title_from_text(&source);
        assert!(conv.accepts_auto_title(&provisional));
        // 模型起的名字（title_auto）不再被改写。
        conv.title = "客户导出".to_string();
        conv.title_auto = true;
        assert!(!conv.accepts_auto_title(&provisional));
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

        // 团队协作 member card: the member's label is the target.
        let teammate = ToolTrace::new("小码 · 前端实现", "把列表页改成卡片视图")
            .with_kind(ToolKind::Team)
            .with_target("小码 · 前端实现");
        assert_eq!(teammate.summary(), "团队成员 小码 · 前端实现");
        let failed_member = ToolTrace::new("小检 · 测试验证", "回读列表页")
            .with_kind(ToolKind::Team)
            .with_target("小检 · 测试验证")
            .with_failed(true);
        assert_eq!(failed_member.summary(), "成员失败 小检 · 测试验证");
    }

    #[test]
    fn picked_team_members_survive_a_round_trip_and_old_files_default_to_none() {
        let mut conv = Conversation::new(
            "c1",
            "客户跟进表",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            Vec::new(),
            1,
        );
        assert!(conv.team_members.is_empty());
        assert_eq!(conv.toggle_team_member("fe"), TeamPickOutcome::Picked);
        let raw = serde_json::to_string(&conv).unwrap();
        let back: Conversation = serde_json::from_str(&raw).unwrap();
        assert_eq!(back.team_members, vec!["fe".to_string()]);
        // A conversation saved before the field existed keeps working, and the
        // old boolean flag some files still carry is ignored.
        let legacy = r#"{"id":"c2","title":"旧对话","messages":[],"team_collab":true}"#;
        let old: Conversation = serde_json::from_str(legacy).unwrap();
        assert!(old.team_members.is_empty());
    }

    #[test]
    fn a_chat_names_at_most_two_team_members() {
        let mut conv = Conversation::new(
            "c1",
            "客户跟进表",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            Vec::new(),
            1,
        );
        assert_eq!(conv.toggle_team_member("fe"), TeamPickOutcome::Picked);
        assert_eq!(conv.toggle_team_member("qa"), TeamPickOutcome::Picked);
        // The third member is refused: two extra requests per turn is the cap.
        assert_eq!(conv.toggle_team_member("ux"), TeamPickOutcome::Full);
        assert_eq!(conv.team_pick(), vec!["fe".to_string(), "qa".to_string()]);
        // Freeing a slot lets the next pick in.
        assert_eq!(conv.toggle_team_member("fe"), TeamPickOutcome::Unpicked);
        assert_eq!(conv.toggle_team_member("ux"), TeamPickOutcome::Picked);
        assert_eq!(conv.team_pick(), vec!["qa".to_string(), "ux".to_string()]);
        // Duplicates are collapsed when reading the pick back.
        conv.team_members.push("qa".to_string());
        assert_eq!(conv.team_pick(), vec!["qa".to_string(), "ux".to_string()]);
    }

    #[test]
    fn chat_bubble_covers_team_chats_and_named_collaborators() {
        // 普通编程对话：正文直排，不是聊天气泡。
        let mut conv = Conversation::new(
            "c1",
            "客户跟进表",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            Vec::new(),
            1,
        );
        assert!(!conv.uses_chat_bubble());

        // 普通 / 开发者模式点名了团队成员（「拉群协作」）：按聊天气泡展示。
        assert_eq!(conv.toggle_team_member("fe"), TeamPickOutcome::Picked);
        assert!(conv.uses_chat_bubble());
        assert_eq!(conv.toggle_team_member("fe"), TeamPickOutcome::Unpicked);
        assert!(!conv.uses_chat_bubble());

        // 员工单聊 / 员工群聊：本身就是聊天气泡。
        let mut direct = Conversation::new(
            "c2",
            "小码",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            Vec::new(),
            1,
        );
        direct.kind = TeamChatKind::Direct {
            member: "fe".to_string(),
        };
        assert!(direct.uses_chat_bubble());

        let mut group = Conversation::new(
            "c3",
            "小艾、小码",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            Vec::new(),
            1,
        );
        group.kind = TeamChatKind::Group {
            members: vec!["pm".to_string(), "fe".to_string()],
        };
        assert!(group.uses_chat_bubble());
    }

    #[test]
    fn team_chat_kind_roundtrips_and_stays_backward_compatible() {
        // 老数据里没有 `kind` 字段：按普通对话处理。
        let legacy = serde_json::json!({ "id": "c1", "title": "旧对话" });
        let conv: Conversation = serde_json::from_value(legacy).unwrap();
        assert_eq!(conv.kind, TeamChatKind::Agent);
        assert!(!conv.is_team_chat());
        assert!(conv.team_member_ids().is_empty());

        let mut conv = Conversation::new(
            "c2",
            "小码",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            Vec::new(),
            1,
        );
        conv.kind = TeamChatKind::Direct {
            member: "fe".to_string(),
        };
        assert!(conv.kind.is_direct());
        assert_eq!(conv.team_member_ids(), vec!["fe".to_string()]);
        assert_eq!(conv.team_lead(&roster()).map(|m| m.id.clone()), Some("fe".to_string()));
        // 单聊的标题就是员工名，不让模型改写。
        assert!(!conv.accepts_auto_title("小码"));

        let json = serde_json::to_value(&conv).unwrap();
        assert_eq!(json["kind"]["kind"], "direct");
        assert_eq!(json["kind"]["member"], "fe");
        let back: Conversation = serde_json::from_value(json).unwrap();
        assert_eq!(back.kind, conv.kind);
    }

    #[test]
    fn group_chat_title_is_generated_by_the_model_not_the_member_names() {
        // 建群时的临时标题是成员名列表；发出第一句话之后由模型换成聊天名。
        let mut conv = Conversation::new(
            "c1",
            "产品经理、前端工程师",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            Vec::new(),
            1,
        );
        conv.kind = TeamChatKind::Group {
            members: ids(&["pm", "fe"]),
        };
        let provisional = title_from_text("把客户列表加一个导出按钮");
        assert!(conv.accepts_auto_title(&provisional));
        // 起过一次名字（title_auto）就不再改写，用户自己改的标题也不会被动。
        conv.title = "客户列表导出".to_string();
        conv.title_auto = true;
        assert!(!conv.accepts_auto_title(&provisional));
        assert!(!conv.accepts_auto_title("客户列表导出"));
    }

    #[test]
    fn group_chat_members_toggle_and_executor_is_the_mentioned_one() {
        let mut conv = Conversation::new(
            "c3",
            "团队群聊",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            Vec::new(),
            1,
        );
        conv.kind = TeamChatKind::Group {
            members: vec!["pm".to_string(), "fe".to_string()],
        };
        assert!(conv.is_team_chat());
        assert_eq!(conv.team_member_ids(), vec!["pm".to_string(), "fe".to_string()]);
        // 没点名时由群里第一位（组长）执行。
        assert_eq!(conv.group_executor_id(&roster()), Some("pm".to_string()));

        // 用户在请求里 @ 了前端工程师：由这位员工落地执行。
        conv.messages
            .push(AiMessage::user_request("请 @前端工程师 把这个页面改成卡片视图"));
        assert_eq!(conv.group_executor_id(&roster()), Some("fe".to_string()));
        assert_eq!(conv.team_lead(&roster()).map(|m| m.id.clone()), Some("fe".to_string()));

        // 拉人 / 踢人；未知 id 与空群被挡住。
        assert!(conv.toggle_group_member("qa", &roster()));
        assert_eq!(
            conv.team_member_ids(),
            vec!["pm".to_string(), "fe".to_string(), "qa".to_string()]
        );
        assert!(!conv.toggle_group_member("nope", &roster()));
        assert!(conv.toggle_group_member("qa", &roster()));
        assert!(conv.toggle_group_member("fe", &roster()));
        // 只剩一位成员时不允许再移出（结束群聊请删除对话）。
        assert!(!conv.toggle_group_member("pm", &roster()));
        assert_eq!(conv.team_member_ids(), vec!["pm".to_string()]);

        // 单聊 / 普通对话不参与群成员开关。
        let mut direct = Conversation::new(
            "c4",
            "小码",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            Vec::new(),
            1,
        );
        direct.kind = TeamChatKind::Direct {
            member: "fe".to_string(),
        };
        assert!(!direct.toggle_group_member("qa", &roster()));
        assert_eq!(direct.group_executor_id(&roster()), Some("fe".to_string()));
    }

    #[test]
    fn group_executor_pick_prefers_the_first_mention_and_falls_back_to_the_lead() {
        let members = vec![
            "pm".to_string(),
            "ux".to_string(),
            "fe".to_string(),
        ];
        let roster = roster();
        assert_eq!(pick_group_executor(&members, "把这个页面改一下", &roster), "pm");
        assert_eq!(pick_group_executor(&members, "@设计师 出个配色", &roster), "ux");
        // 两个人同时被点到：谁先出现谁执行。
        assert_eq!(
            pick_group_executor(&members, "@前端工程师 先看下，然后 @设计师 补配色", &roster),
            "fe"
        );
        // 角色名也能点名。
        assert_eq!(pick_group_executor(&members, "请 @前端实现 来改", &roster), "fe");
        assert_eq!(pick_group_executor(&[], "@前端工程师 来改", &roster), "");
    }

    #[test]
    fn picked_members_are_intersected_with_the_project_team_and_capped() {
        let mut team = ProjectTeam::default();
        // 名单里没有这位：点名的人不参与，剩不下谁。
        team.members.retain(|member| member.id != "qa");
        assert!(team.picked_members(&ids(&["qa"])).is_empty());

        // Only the picked ones run, in roster order, not the pick order.
        let picked = team.picked_members(&ids(&["qa", "fe", "pm", "ux"]));
        let picked_ids: Vec<&str> = picked.iter().map(|member| member.id.as_str()).collect();
        assert_eq!(picked_ids, vec!["pm", "ux"]);
        // 点满全部成员也只跑 MAX_CHAT_TEAM_MEMBERS 位。
        let many = ids(&["pm", "ux", "fe", "data", "qa"]);
        assert_eq!(team.picked_members(&many).len(), MAX_CHAT_TEAM_MEMBERS);
        // A member removed from the project roster drops out of the pick.
        team.members.retain(|member| member.id != "pm");
        let picked = team.picked_members(&ids(&["pm", "fe"]));
        let picked_ids: Vec<&str> = picked.iter().map(|member| member.id.as_str()).collect();
        assert_eq!(picked_ids, vec!["fe"]);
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
        // 老记录里没有 `draft`：确认卡片照样渲染，只是没有「查看设计稿」入口。
        assert_eq!(legacy.draft, None);
    }

    #[test]
    fn a_confirmation_can_point_at_the_design_draft_it_confirms() {
        let card = RequirementConfirmation::requirement("看下《导出面板-v1.html》", vec!["开始实现".into()])
            .with_draft("aiapp-client/导出面板-v1.html");
        assert_eq!(card.draft.as_deref(), Some("aiapp-client/导出面板-v1.html"));
        // 存盘再读回来，入口还指得回同一张稿子。
        let json = serde_json::to_string(&card).unwrap();
        let back: RequirementConfirmation = serde_json::from_str(&json).unwrap();
        assert_eq!(back.draft, card.draft);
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
            capabilities: ProjectCapabilities::default(),
            parent: None,
            closed: false,
            color: None,
            requirements: Vec::new(),
            todos: Vec::new(),
        };
        // 没有记忆、也没有员工：提示词里一个片段都不加。
        project.team.members.clear();
        assert!(project.prompt_context().is_empty());
        // 自带员工是项目级的默认名单（新建项目自带这几位）。
        project.team = ProjectTeam::default();

        project.memory = "使用 2 空格缩进；提交信息用中文".to_string();
        let context = project.prompt_context();
        assert!(context.contains("Project memory"));
        assert!(context.contains("2 空格缩进"));

        // A new project starts with the built-in roster (role names, no nicknames).
        assert!(project.team.member_enabled("pm"));
        assert_eq!(project.team.active_members().len(), default_roster().len());
        assert!(context.contains("AI team for this project"));

        // 名单是项目级的数据：删掉几位之后剩下的才进提示词，按名单顺序。
        project.team.members.retain(|member| member.id == "pm" || member.id == "qa");
        assert!(project.team.member_enabled("pm"));
        assert!(project.team.member_enabled("qa"));
        assert!(!project.team.member_enabled("data"));
        let context = project.prompt_context();
        assert!(context.contains("AI team for this project"));
        let active = project.team.active_members();
        assert_eq!(active.len(), 2);
        // Display order follows the roster, not the stored order.
        assert_eq!(active[0].id, "pm");
        assert_eq!(active[1].id, "qa");
        // 自带员工只叫角色名（产品经理 / 测试工程师…），不带「小艾」这类昵称。
        assert_eq!(active[0].name, "产品经理");
        assert_eq!(active[1].name, "测试工程师");
    }

    #[test]
    fn global_memory_feeds_every_prompt_before_the_project_memory() {
        // Blank memory contributes nothing, so requests stay unchanged.
        assert!(global_memory_context("").is_empty());
        assert!(global_memory_context("   \n\t ").is_empty());

        let global = global_memory_context("回答用中文；改完先跑 cargo check");
        assert!(global.contains("Global memory"));
        assert!(global.contains("cargo check"));

        // Global memory comes first, the project's own notes after it.
        let combined = memory_context("全局约定", "Project memory:\n项目约定");
        let global_at = combined.find("Global memory").unwrap();
        let project_at = combined.find("Project memory:").unwrap();
        assert!(global_at < project_at);
        assert!(combined.contains("全局约定"));
        assert!(combined.contains("项目约定"));

        // No global memory: only the project fragment (no empty header).
        let only_project = memory_context("  ", "Project memory:\n项目约定");
        assert!(!only_project.contains("Global memory"));
        assert!(only_project.contains("项目约定"));
        assert!(memory_context("", "").is_empty());
    }

    #[test]
    fn project_capabilities_push_dedup_and_cap() {
        let mut caps = ProjectCapabilities::default();
        // 老数据缺字段时「自动沉淀」为开。
        assert!(caps.auto);
        assert!(caps.rules.is_empty() && caps.notes.is_empty());

        let id = caps.push(CapabilityKind::Rule, "不要在页面里直接 uni.request", "c1", "对话一", true, 10);
        assert_eq!(id, "cap_1");
        assert_eq!(caps.count(CapabilityKind::Rule), 1);
        assert!(caps.contains(CapabilityKind::Rule, "  不要在页面里直接   UNI.REQUEST "));
        assert!(!caps.contains(CapabilityKind::Memory, "不要在页面里直接 uni.request"));
        // 技能不落在 store 里（它是文件）。
        assert_eq!(caps.push(CapabilityKind::Skill, "做法", "c1", "对话一", true, 10), "");
        assert_eq!(caps.count(CapabilityKind::Skill), 0);

        // 删掉之后 id 不回退（避免撞车）。
        let removed = caps.remove(CapabilityKind::Rule, &id).expect("entry removed");
        assert_eq!(removed.text, "不要在页面里直接 uni.request");
        let next = caps.push(CapabilityKind::Memory, "包管理器用 pnpm", "c2", "对话二", false, 20);
        assert_eq!(next, "cap_2");
        assert!(caps.remove(CapabilityKind::Rule, &id).is_none());

        // 合计上限 200 条：超了丢最旧的那一条。
        let mut caps = ProjectCapabilities::default();
        for index in 0..MAX_PROJECT_CAPABILITIES {
            caps.push(
                CapabilityKind::Rule,
                &format!("规则 {index}"),
                "c1",
                "对话一",
                true,
                index as u64,
            );
        }
        assert_eq!(caps.rules.len(), MAX_PROJECT_CAPABILITIES);
        caps.push(CapabilityKind::Memory, "一条记忆", "c1", "对话一", true, 999);
        assert_eq!(caps.rules.len() + caps.notes.len(), MAX_PROJECT_CAPABILITIES);
        assert!(!caps.contains(CapabilityKind::Rule, "规则 0"));
        assert!(caps.contains(CapabilityKind::Memory, "一条记忆"));
    }

    #[test]
    fn project_rules_and_notes_are_injected_into_the_prompt() {
        let mut project = Project {
            path: "/tmp/demo".to_string(),
            name: "demo".to_string(),
            last_opened_at: 0,
            remote: None,
            conversations: Vec::new(),
            active_conversation: None,
            memory: "手写的项目记忆".to_string(),
            team: ProjectTeam::default(),
            capabilities: ProjectCapabilities::default(),
            parent: None,
            closed: false,
            color: None,
            requirements: Vec::new(),
            todos: Vec::new(),
        };
        project.team.members.clear();
        project.capabilities.push(
            CapabilityKind::Rule,
            "不要在页面里直接 uni.request",
            "c1",
            "对话一",
            true,
            10,
        );
        project
            .capabilities
            .push(CapabilityKind::Memory, "包管理器用 pnpm", "c1", "对话一", true, 20);
        let context = project.prompt_context();
        // 规则排在项目记忆之前，硬约束先被模型看到。
        let rules_at = context.find("Project rules").expect("rules section");
        let memory_at = context.find("Project memory").expect("memory section");
        assert!(rules_at < memory_at);
        assert!(context.contains("- 不要在页面里直接 uni.request"));
        assert!(context.contains("手写的项目记忆"));
        assert!(context.contains("- 包管理器用 pnpm (auto-captured)"));

        // 只有沉淀的记忆、没有手写记忆：照样有 Project memory 段。
        let mut project = project;
        project.memory = String::new();
        let context = project.prompt_context();
        assert!(context.contains("Project memory"));
        assert!(!context.contains("手写的项目记忆"));
        assert!(context.contains("包管理器用 pnpm"));
    }

    #[test]
    fn capture_notices_survive_an_old_store() {
        // 老消息没有 `captures` 字段：读出来是空，照常渲染。
        let old = r#"{"role":"ai","text":"旧的回复"}"#;
        let msg: AiMessage = serde_json::from_str(old).unwrap();
        assert!(msg.captures.is_empty());

        let mut msg = AiMessage::ai("已沉淀到本项目：规则");
        msg.captures.push(CaptureNotice {
            id: "capn_1".to_string(),
            kind: CapabilityKind::Rule,
            title: "不要直接 uni.request".to_string(),
            text: "不要在页面里直接 uni.request".to_string(),
            status: CaptureStatus::AutoApplied,
            target_id: "cap_3".to_string(),
            reason: String::new(),
        });
        let raw = serde_json::to_string(&msg).unwrap();
        let back: AiMessage = serde_json::from_str(&raw).unwrap();
        assert_eq!(back.captures.len(), 1);
        assert_eq!(back.captures[0].status, CaptureStatus::AutoApplied);
        assert_eq!(back.captures[0].kind, CapabilityKind::Rule);
        assert_eq!(back.captures[0].target_id, "cap_3");

        // 老项目没有 `capabilities` 字段：空，且自动沉淀默认开着。
        let old_project = r#"{"path":"/tmp/demo","name":"demo"}"#;
        let project: Project = serde_json::from_str(old_project).unwrap();
        assert!(project.capabilities.auto);
        assert!(project.capabilities.rules.is_empty());
    }

    #[test]
    fn global_memory_survives_an_old_store() {
        // An older chat_store.json has no `global_memory` field.
        let old = r#"{"projects":[],"active_conversation":null}"#;
        let mut store: ChatStore = serde_json::from_str(old).unwrap();
        assert!(store.global_memory.is_empty());

        store.global_memory = "回答用中文".to_string();
        let text = serde_json::to_string(&store).unwrap();
        let back: ChatStore = serde_json::from_str(&text).unwrap();
        assert_eq!(back.global_memory, "回答用中文");

        // Removing a project never touches the global memory.
        let index = store.ensure_project("/tmp/one", "one", 1);
        let _ = store.create_conversation(
            index,
            "c1",
            PermissionMode::default(),
            ChatMode::default(),
            Vec::new(),
            1,
        );
        store.remove_project("/tmp/one");
        assert_eq!(store.global_memory, "回答用中文");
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
    fn deleting_a_project_is_remembered_across_a_restart() {
        let mut store = ChatStore::default();
        let index = store.ensure_project("/tmp/demo", "demo", 10);
        store.create_conversation(
            index,
            "c1",
            PermissionMode::default(),
            ChatMode::default(),
            Vec::new(),
            10,
        );
        store.remove_project("/tmp/demo");

        // 删除记录跟着 store 一起落盘：重启后读回来照样是「删掉过」，
        // 启动流程据此不再把项目条目建回来。
        let text = serde_json::to_string(&store).unwrap();
        let mut back: ChatStore = serde_json::from_str(&text).unwrap();
        assert!(back.project_index("/tmp/demo").is_none());
        assert!(back.project_is_deleted("/tmp/demo"));

        // 老 store 没有 `deleted_projects` 字段：空名单，照常读出来。
        let old = r#"{"projects":[],"active_conversation":null}"#;
        let old_store: ChatStore = serde_json::from_str(old).unwrap();
        assert!(old_store.deleted_projects.is_empty());

        // 用户主动再打开这个目录：删除记录清掉，之后和普通项目一样。
        assert!(back.revive_project("/tmp/demo"));
        assert!(!back.project_is_deleted("/tmp/demo"));
        assert!(!back.revive_project("/tmp/demo"));
        let index = back.ensure_project("/tmp/demo", "demo", 20);
        assert_eq!(back.projects[index].path, "/tmp/demo");
    }

    #[test]
    fn deleting_a_parent_project_also_remembers_its_sub_projects() {
        let mut store = ChatStore::default();
        store.ensure_project("/ws", "moon", 10);
        store.ensure_project("/ws/client", "client", 20);
        store.attach_sub_project("/ws", "/ws/client");

        store.remove_project("/ws");
        assert!(store.project_is_deleted("/ws"));
        assert!(store.project_is_deleted("/ws/client"));

        // 重新打开总项目只清掉它自己的记录：子项目要等它自己被打开才算回来。
        assert!(store.revive_project("/ws"));
        assert!(!store.project_is_deleted("/ws"));
        assert!(store.project_is_deleted("/ws/client"));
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
    fn pinned_and_todo_flags_default_off_and_survive_a_round_trip() {
        // Stores written before the flags existed load with both off.
        let legacy = r#"{"id":"c1","title":"旧对话","messages":[]}"#;
        let conv: Conversation = serde_json::from_str(legacy).unwrap();
        assert!(!conv.pinned);
        assert!(!conv.todo);

        let mut store = ChatStore::default();
        let idx = store.ensure_project("proj", "项目", 1);
        let id = store.create_conversation(
            idx,
            "对话",
            PermissionMode::default(),
            ChatMode::default(),
            vec![],
            10,
        );
        // Unknown ids are a no-op rather than an error.
        assert_eq!(store.toggle_conversation_pinned("missing"), None);
        assert_eq!(store.toggle_conversation_todo("missing"), None);

        assert_eq!(store.toggle_conversation_pinned(&id), Some(true));
        assert_eq!(store.toggle_conversation_todo(&id), Some(true));
        let json = serde_json::to_string(&store).unwrap();
        let mut back: ChatStore = serde_json::from_str(&json).unwrap();
        let saved = back.conversation(&id).expect("the chat is saved");
        assert!(saved.pinned);
        assert!(saved.todo);
        // A second click flips the flag back off.
        assert_eq!(back.toggle_conversation_todo(&id), Some(false));
        assert!(!back.conversation(&id).unwrap().todo);
        assert!(back.conversation(&id).unwrap().pinned);
    }

    #[test]
    fn storing_a_project_item_lights_up_the_chat_todo_flag() {
        let mut store = ChatStore::default();
        let idx = store.ensure_project("proj", "项目", 1);
        let id = store.create_conversation(
            idx,
            "对话",
            PermissionMode::default(),
            ChatMode::default(),
            vec![],
            10,
        );
        assert!(!store.conversation(&id).unwrap().todo);

        // The first stored requirement / to-do flags the chat once.
        assert!(store.mark_conversation_todo(&id));
        assert!(store.conversation(&id).unwrap().todo);
        // A second one changes nothing (and never flips the flag off).
        assert!(!store.mark_conversation_todo(&id));
        assert!(store.conversation(&id).unwrap().todo);
        // The flag is saved with the chat.
        let json = serde_json::to_string(&store).unwrap();
        let back: ChatStore = serde_json::from_str(&json).unwrap();
        assert!(back.conversation(&id).unwrap().todo);
        // Unknown ids are ignored.
        assert!(!store.mark_conversation_todo("missing"));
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
    fn archive_keeps_only_the_newest_conversations_per_project() {
        let mut store = ChatStore::default();
        let idx = store.ensure_project("proj", "项目", 1);
        let mut ids = Vec::new();
        for i in 0..8u64 {
            ids.push(store.create_conversation(
                idx,
                &format!("对话 {i}"),
                PermissionMode::default(),
                ChatMode::default(),
                vec![],
                100 + i,
            ));
        }
        // A second project is trimmed on its own: its newest chat is kept.
        let other = store.ensure_project("other", "别的项目", 1);
        let other_id = store.create_conversation(
            other,
            "别的",
            PermissionMode::default(),
            ChatMode::default(),
            vec![],
            500,
        );

        let archived = store.archive_conversations(3, |_| false);
        // The oldest five of the first project are the ones archived (listed in
        // the order they fell out of the limit, newest first); the second
        // project is under the limit and stays untouched.
        assert_eq!(
            archived,
            vec![
                ids[4].clone(),
                ids[3].clone(),
                ids[2].clone(),
                ids[1].clone(),
                ids[0].clone(),
            ]
        );
        // 归档不删记录：八条对话都还在磁盘里，只是其中五条打了 archived 标记。
        assert_eq!(store.projects[idx].conversations.len(), 8);
        assert_eq!(store.projects[other].conversations.len(), 1);
        assert!(store.projects[other]
            .conversations
            .iter()
            .any(|c| c.id == other_id));
        // 主列表只剩最新三条，旧的按最近更新排在「已归档」里。
        let kept: Vec<String> = store.projects[idx]
            .sorted_conversations()
            .iter()
            .map(|c| c.id.clone())
            .collect();
        assert_eq!(
            kept,
            vec![ids[7].clone(), ids[6].clone(), ids[5].clone()]
        );
        let archived_list: Vec<String> = store.projects[idx]
            .archived_conversations()
            .iter()
            .map(|c| c.id.clone())
            .collect();
        assert_eq!(
            archived_list,
            vec![
                ids[4].clone(),
                ids[3].clone(),
                ids[2].clone(),
                ids[1].clone(),
                ids[0].clone(),
            ]
        );
        // The first project's active chat (its newest one) is still there, and
        // the globally selected chat (the one just created in the other
        // project) is never a candidate for archiving.
        assert_eq!(
            store.projects[idx].active_conversation.as_deref(),
            Some(ids[7].as_str())
        );
        assert_eq!(store.active_conversation.as_deref(), Some(other_id.as_str()));

        // Running it again changes nothing: 已归档的不占条数，也不会被重复归档。
        assert!(store.archive_conversations(3, |_| false).is_empty());
    }

    #[test]
    fn archive_never_archives_a_running_conversation() {
        let mut store = ChatStore::default();
        let idx = store.ensure_project("proj", "项目", 1);
        let mut ids = Vec::new();
        for i in 0..5u64 {
            ids.push(store.create_conversation(
                idx,
                &format!("对话 {i}"),
                PermissionMode::default(),
                ChatMode::default(),
                vec![],
                100 + i,
            ));
        }
        // The oldest chat is still executing: it stays in the list.
        let running = ids[0].clone();
        let archived = store.archive_conversations(2, |id| id == running);
        assert_eq!(archived, vec![ids[2].clone(), ids[1].clone()]);
        let kept: Vec<String> = store.projects[idx]
            .sorted_conversations()
            .iter()
            .map(|c| c.id.clone())
            .collect();
        assert_eq!(
            kept,
            vec![ids[4].clone(), ids[3].clone(), ids[0].clone()]
        );
    }

    #[test]
    fn pinned_conversations_sort_first_within_their_project() {
        let mut store = ChatStore::default();
        let idx = store.ensure_project("proj", "项目", 1);
        let mut ids = Vec::new();
        for i in 0..4u64 {
            ids.push(store.create_conversation(
                idx,
                &format!("对话 {i}"),
                PermissionMode::default(),
                ChatMode::default(),
                vec![],
                100 + i,
            ));
        }
        let ordered = |store: &ChatStore| -> Vec<String> {
            store.projects[idx]
                .sorted_conversations()
                .iter()
                .map(|c| c.title.clone())
                .collect()
        };
        // Without pins the sidebar is newest first.
        assert_eq!(ordered(&store), vec!["对话 3", "对话 2", "对话 1", "对话 0"]);

        // Pinning the oldest chat lifts it above the rest, which keep order.
        store.toggle_conversation_pinned(&ids[0]);
        assert_eq!(ordered(&store), vec!["对话 0", "对话 3", "对话 2", "对话 1"]);

        // Pinned chats rank among themselves by recency, newest first.
        store.toggle_conversation_pinned(&ids[2]);
        assert_eq!(ordered(&store), vec!["对话 2", "对话 0", "对话 3", "对话 1"]);
        // Rank follows the same order, so the preview limit sees the pins.
        assert_eq!(store.projects[idx].conversation_rank(&ids[2]), Some(0));

        // Unpinning goes back to the plain recency order.
        store.toggle_conversation_pinned(&ids[0]);
        store.toggle_conversation_pinned(&ids[2]);
        assert_eq!(ordered(&store), vec!["对话 3", "对话 2", "对话 1", "对话 0"]);
    }

    #[test]
    fn archiving_keeps_pinned_conversations_beyond_the_limit() {
        let mut store = ChatStore::default();
        let idx = store.ensure_project("proj", "项目", 1);
        let mut ids = Vec::new();
        for i in 0..8u64 {
            ids.push(store.create_conversation(
                idx,
                &format!("对话 {i}"),
                PermissionMode::default(),
                ChatMode::default(),
                vec![],
                100 + i,
            ));
        }
        // The oldest chat is pinned, then only 3 chats are kept: the pin
        // survives without taking one of the slots, so the 3 newest stay too.
        store.toggle_conversation_pinned(&ids[0]);
        let archived = store.archive_conversations(3, |_| false);
        assert_eq!(
            archived,
            vec![ids[4].clone(), ids[3].clone(), ids[2].clone(), ids[1].clone()]
        );
        let kept: Vec<String> = store.projects[idx]
            .sorted_conversations()
            .iter()
            .map(|c| c.title.clone())
            .collect();
        assert_eq!(kept, vec!["对话 0", "对话 7", "对话 6", "对话 5"]);

        // A second run changes nothing.
        assert!(store.archive_conversations(3, |_| false).is_empty());
    }

    #[test]
    fn archiving_the_active_conversation_keeps_it_selected() {
        let mut store = ChatStore::default();
        let idx = store.ensure_project("proj", "项目", 1);
        let mut ids = Vec::new();
        for i in 0..4u64 {
            ids.push(store.create_conversation(
                idx,
                &format!("对话 {i}"),
                PermissionMode::default(),
                ChatMode::default(),
                vec![],
                100 + i,
            ));
        }
        // Select the oldest chat, then archive past it.
        assert!(store.set_active_conversation(&ids[0]));
        let archived = store.archive_conversations(2, |_| false);
        assert_eq!(archived, vec![ids[1].clone(), ids[0].clone()]);
        // 归档不删记录：正在看的那条仍选中（既不切走也不会找不到）。
        assert_eq!(
            store.projects[idx].active_conversation.as_deref(),
            Some(ids[0].as_str())
        );
        assert_eq!(store.active_conversation.as_deref(), Some(ids[0].as_str()));
        assert!(store.conversation(&ids[0]).unwrap().archived);
        // 但它不再参与 latest_conversation_id 的挑选：没有显式选中的对话时，
        // 「项目里最新的一条」是未归档里的最新那条。
        store.projects[idx].active_conversation = None;
        assert_eq!(
            store.projects[idx].latest_conversation_id().as_deref(),
            Some(ids[3].as_str())
        );
    }

    #[test]
    fn archived_flag_is_manual_and_takes_no_slot() {
        let mut store = ChatStore::default();
        let idx = store.ensure_project("proj", "项目", 1);
        let mut ids = Vec::new();
        for i in 0..4u64 {
            ids.push(store.create_conversation(
                idx,
                &format!("对话 {i}"),
                PermissionMode::default(),
                ChatMode::default(),
                vec![],
                100 + i,
            ));
        }
        // 手动归档不看保留条数：只有一条被归档，另外三条仍在主列表。
        assert_eq!(store.set_conversation_archived(&ids[0], true), Some(true));
        assert_eq!(store.set_conversation_archived("missing", true), None);
        let kept: Vec<String> = store.projects[idx]
            .sorted_conversations()
            .iter()
            .map(|c| c.id.clone())
            .collect();
        assert_eq!(
            kept,
            vec![ids[3].clone(), ids[2].clone(), ids[1].clone()]
        );
        // 已归档的不占条数：limit 3 对剩下的三条刚好够，谁都不再被归档。
        assert!(store.archive_conversations(3, |_| false).is_empty());
        // 取消归档放回主列表，回到「全部 4 条」的状态。
        assert_eq!(store.set_conversation_archived(&ids[0], false), Some(false));
        assert!(!store.conversation(&ids[0]).unwrap().archived);
        assert_eq!(store.projects[idx].sorted_conversations().len(), 4);
        assert!(store.projects[idx].archived_conversations().is_empty());
    }

    #[test]
    fn archiving_clears_the_pin_and_survives_a_round_trip() {
        let mut conv = Conversation::new(
            "c1",
            "老对话",
            PermissionMode::default(),
            ChatMode::default(),
            vec![],
            1,
        );
        conv.toggle_pinned();
        assert!(conv.pinned);
        conv.archive();
        assert!(conv.archived);
        // 置顶是「留在列表最上面」，跟归档互斥，归档时一并清掉。
        assert!(!conv.pinned);
        // 老数据没有 archived 字段：按未归档处理。
        let old: Conversation =
            serde_json::from_str(r#"{"id":"c2","title":"老数据","created_at":1,"updated_at":2}"#)
                .unwrap();
        assert!(!old.archived);

        let mut store = ChatStore::default();
        let idx = store.ensure_project("proj", "项目", 1);
        let id = store.create_conversation(
            idx,
            "对话",
            PermissionMode::default(),
            ChatMode::default(),
            vec![],
            10,
        );
        store.set_conversation_archived(&id, true);
        let saved = serde_json::to_string(&store).unwrap();
        let back: ChatStore = serde_json::from_str(&saved).unwrap();
        assert!(back.conversation(&id).unwrap().archived);
        assert_eq!(back.projects[idx].sorted_conversations().len(), 0);
        assert_eq!(back.projects[idx].archived_conversations().len(), 1);
    }

    #[test]
    fn search_finds_archived_conversations_and_flags_them() {
        let mut store = ChatStore::default();
        let idx = store.ensure_project("proj", "项目", 1);
        let id = store.create_conversation(
            idx,
            "老对话",
            PermissionMode::default(),
            ChatMode::default(),
            vec![AiMessage::user("侧栏分组方案")],
            10,
        );
        store.set_conversation_archived(&id, true);
        // 已归档的对话仍能被搜索到（不在主列表，但记录还在），命中带 archived 标记。
        let hits = search_conversations(&store.projects, "侧栏分组", None, 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].conversation_id, id);
        assert!(hits[0].archived);
        // 取消归档后同一个命中的标记跟着变回来。
        store.set_conversation_archived(&id, false);
        let hits = search_conversations(&store.projects, "侧栏分组", None, 10);
        assert!(!hits[0].archived);
    }

    #[test]
    fn sidebar_projects_sort_by_latest_conversation_time() {
        let mut store = ChatStore::default();
        let a = store.ensure_project("/local/a", "a", 10);
        store.ensure_remote_project(
            "ssh://box/work",
            "work",
            RemoteProjectRef {
                host_name: "box".to_string(),
                dir: "/work".to_string(),
            },
            20,
        );
        let b = store.ensure_project("/local/b", "b", 30);

        let order = |store: &ChatStore| -> Vec<String> {
            store
                .sidebar_projects()
                .iter()
                .map(|p| p.path.clone())
                .collect()
        };
        // 还没有对话：退回 `last_opened_at`，最近打开的排最前。
        assert_eq!(order(&store), vec!["/local/b", "ssh://box/work", "/local/a"]);

        // 最旧的项目里开了一条对话 → 这个项目顶到最前。
        store.create_conversation(
            a,
            "对话",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            Vec::new(),
            100,
        );
        assert_eq!(order(&store), vec!["/local/a", "/local/b", "ssh://box/work"]);

        // 别的项目里来了更新的对话 → 它排第一，一直没动静的项目落到最后。
        store.create_conversation(
            b,
            "对话",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            Vec::new(),
            200,
        );
        assert_eq!(order(&store), vec!["/local/b", "/local/a", "ssh://box/work"]);

        // 老项目里那条对话有了新动静（回复回来）→ 又回到最前。
        store.project_mut("/local/a").unwrap().conversations[0].updated_at = 300;
        assert_eq!(order(&store), vec!["/local/a", "/local/b", "ssh://box/work"]);

        // 重开项目本身不挪位置：排序看的是对话时间，不是打开时间。
        store.ensure_project("/local/b", "b", 900);
        assert_eq!(order(&store), vec!["/local/a", "/local/b", "ssh://box/work"]);

        // 排序是每次算出来的，存盘再读回来不变。
        let json = serde_json::to_string(&store).unwrap();
        let loaded: ChatStore = serde_json::from_str(&json).unwrap();
        assert_eq!(order(&loaded), order(&store));
    }

    #[test]
    fn unbound_conversations_list_first_and_bind_to_an_existing_project() {
        let mut store = ChatStore::default();
        store.ensure_project("/local/a", "a", 10);
        let unbound_a = store.create_unbound_conversation(
            "新对话",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            Vec::new(),
            100,
        );
        let unbound_b = store.create_unbound_conversation(
            "再开一条",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            Vec::new(),
            200,
        );
        // 未绑定桶不是一个项目：侧栏的项目分组里没有它。
        assert_eq!(
            store
                .sidebar_projects()
                .iter()
                .map(|p| p.path.clone())
                .collect::<Vec<_>>(),
            vec!["/local/a"]
        );
        assert!(store.conversation_is_unbound(&unbound_a));
        // 侧栏最上面那份「未绑定对话」列表按最近更新倒序。
        assert_eq!(
            store
                .unbound_conversations()
                .iter()
                .map(|c| c.id.clone())
                .collect::<Vec<_>>(),
            vec![unbound_b.clone(), unbound_a.clone()]
        );

        // 绑定到已有项目：对话从桶里挪进那个项目，桶空了就不再出现在未绑定列表里。
        let project = store.project_index("/local/a").unwrap();
        assert!(store.bind_conversation_to_project(&unbound_a, project));
        assert!(!store.conversation_is_unbound(&unbound_a));
        assert!(store.project("/local/a").unwrap().conversations.iter().any(|c| c.id == unbound_a));
        assert_eq!(
            store
                .unbound_conversations()
                .iter()
                .map(|c| c.id.clone())
                .collect::<Vec<_>>(),
            vec![unbound_b.clone()]
        );
        // 未绑定桶自己不能被当成绑定目标。
        let bucket = store.project_index(UNBOUND_PROJECT_KEY).unwrap();
        assert!(!store.bind_conversation_to_project(&unbound_b, bucket));
        // 未绑定桶也不能被「删除项目」删掉。
        assert!(store.remove_project(UNBOUND_PROJECT_KEY).is_empty());
        assert!(store.project(UNBOUND_PROJECT_KEY).is_some());
    }

    #[test]
    fn an_untouched_new_chat_is_reused_instead_of_opening_more() {
        let mut store = ChatStore::default();
        store.ensure_project("/local/a", "a", 10);
        let welcome = vec![AiMessage::ai("新对话已创建。")];
        let unbound = store.create_unbound_conversation(
            "新对话",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            welcome.clone(),
            100,
        );
        // 刚开出来、还没聊过：就是那条「还没动过的新对话」。
        assert_eq!(
            store.untouched_unbound_conversation().map(|c| c.id.clone()),
            Some(unbound.clone())
        );
        // 聊过一句之后不再是新对话：再点「新对话」得开新的。
        store
            .conversation_mut(&unbound)
            .unwrap()
            .messages
            .push(AiMessage::user("写个登录页"));
        assert!(store.untouched_unbound_conversation().is_none());

        // 项目里同理：只有没聊过、又不是员工单聊 / 群聊的那条才复用。
        let project = store.project_index("/local/a").unwrap();
        let chat = store.create_conversation(
            project,
            "新对话",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            welcome.clone(),
            200,
        );
        assert_eq!(
            store.untouched_conversation_in(project).map(|c| c.id.clone()),
            Some(chat.clone())
        );
        // 员工单聊的开场白在，但它不是普通新对话。
        let direct = store.create_conversation(
            project,
            "小艾",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            welcome,
            300,
        );
        store.conversation_mut(&direct).unwrap().kind = TeamChatKind::Direct {
            member: "m1".to_string(),
        };
        assert_eq!(
            store.untouched_conversation_in(project).map(|c| c.id.clone()),
            Some(chat)
        );
    }

    #[test]
    fn a_temp_workspace_sticks_to_one_unbound_chat_until_it_joins_a_project() {
        let mut store = ChatStore::default();
        store.ensure_project("/local/a", "a", 10);
        let unbound = store.create_unbound_conversation(
            "新对话",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            Vec::new(),
            100,
        );
        let other = store.create_unbound_conversation(
            "再开一条",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            Vec::new(),
            200,
        );
        // 还没挑文件夹：没有临时工作区。
        assert_eq!(store.conversation_temp_workspace(&unbound), None);

        // 挑了一个没有项目记录的文件夹：只有这条对话拿到它，另开的一条不受影响。
        assert!(store.set_conversation_temp_workspace(&unbound, Some("/tmp/landing")));
        assert_eq!(
            store.conversation_temp_workspace(&unbound),
            Some("/tmp/landing")
        );
        assert_eq!(store.conversation_temp_workspace(&other), None);
        // 空串 / 全空白等于没设，不能留一个空目录当工作区。
        assert!(store.set_conversation_temp_workspace(&other, Some("   ")));
        assert_eq!(store.conversation_temp_workspace(&other), None);
        // 它仍然挂在未绑定桶里：临时工作区不建项目，也不进侧栏项目列表。
        assert!(store.conversation_is_unbound(&unbound));
        assert_eq!(
            store
                .sidebar_projects()
                .iter()
                .map(|p| p.path.clone())
                .collect::<Vec<_>>(),
            vec!["/local/a"]
        );

        // 存盘再读回来还在。
        let json = serde_json::to_string(&store).unwrap();
        let loaded: ChatStore = serde_json::from_str(&json).unwrap();
        assert_eq!(
            loaded.conversation_temp_workspace(&unbound),
            Some("/tmp/landing")
        );

        // 对话进了项目：工作目录由项目决定，临时工作区跟着清掉。
        let project = store.project_index("/local/a").unwrap();
        assert!(store.bind_conversation_to_project(&unbound, project));
        assert_eq!(store.conversation_temp_workspace(&unbound), None);
        // 已经在项目里的对话不能再挂临时工作区。
        assert!(!store.set_conversation_temp_workspace(&unbound, Some("/tmp/x")));
    }

    #[test]
    fn saving_a_temp_workspace_as_project_creates_the_project_and_moves_the_chat() {
        let mut store = ChatStore::default();
        store.ensure_project("/local/a", "a", 10);
        let unbound = store.create_unbound_conversation(
            "新对话",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            Vec::new(),
            100,
        );
        // 没有临时工作区：没什么可保存的。
        assert_eq!(store.save_temp_workspace_as_project(&unbound, 200), None);
        assert!(store.conversation_is_unbound(&unbound));

        assert!(store.set_conversation_temp_workspace(&unbound, Some("/tmp/landing")));
        assert_eq!(
            store.save_temp_workspace_as_project(&unbound, 200),
            Some("/tmp/landing".to_string())
        );
        // 这个文件夹成了项目，名字取目录名；对话归入其中，临时工作区作废。
        assert!(!store.conversation_is_unbound(&unbound));
        assert_eq!(store.conversation_temp_workspace(&unbound), None);
        let project = store.project("/tmp/landing").expect("项目已建");
        assert_eq!(project.name, "landing");
        assert!(project.conversations.iter().any(|c| c.id == unbound));
        assert_eq!(store.active_conversation.as_deref(), Some(unbound.as_str()));
        // 新项目进侧栏列表，原来那个还在。
        let mut keys: Vec<String> = store
            .sidebar_projects()
            .iter()
            .map(|p| p.path.clone())
            .collect();
        keys.sort();
        assert_eq!(keys, vec!["/local/a".to_string(), "/tmp/landing".to_string()]);
        // 再保存一次：对话已经在项目里，没得可存。
        assert_eq!(store.save_temp_workspace_as_project(&unbound, 300), None);

        // 删掉过的目录重新存成项目：删除记录清掉，重启后照样还原。
        let deleted = store.create_unbound_conversation(
            "又一条",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            Vec::new(),
            400,
        );
        assert!(store.set_conversation_temp_workspace(&deleted, Some("/tmp/gone")));
        store.deleted_projects.push("/tmp/gone".to_string());
        assert_eq!(
            store.save_temp_workspace_as_project(&deleted, 500),
            Some("/tmp/gone".to_string())
        );
        assert!(!store.project_is_deleted("/tmp/gone"));
    }

    #[test]
    fn a_new_chat_that_picked_a_workspace_reports_that_project() {
        let mut store = ChatStore::default();
        store.ensure_project("/local/a", "a", 10);
        let unbound = store.create_unbound_conversation(
            "新对话",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            Vec::new(),
            100,
        );
        // 还没选工作区：输入框左下角写「选择工作区」，读到的「项目」是未绑定桶。
        assert!(store.conversation_is_unbound(&unbound));
        assert_eq!(
            store.find_conversation_project(&unbound).as_deref(),
            Some(UNBOUND_PROJECT_KEY)
        );

        // 在新对话首页挑了已有项目（还没聊过一句）：入口读到的就是那个项目，
        // 写项目名与它的路径 —— 选过的工作区要看得见，不能选完就消失。
        let project = store.project_index("/local/a").unwrap();
        assert!(store.bind_conversation_to_project(&unbound, project));
        assert!(!store.conversation_is_unbound(&unbound));
        assert_eq!(
            store.find_conversation_project(&unbound).as_deref(),
            Some("/local/a")
        );
        let bound = store.project("/local/a").unwrap();
        assert_eq!(bound.name, "a");
        assert_eq!(store.active_conversation.as_deref(), Some(unbound.as_str()));
    }

    #[test]
    fn sidebar_projects_rank_a_group_by_its_sub_projects_latest_chat() {
        let mut store = ChatStore::default();
        store.ensure_project("/ws", "moon", 10);
        store.ensure_project("/ws/aiapp-client", "aiapp-client", 20);
        store.ensure_project("/ws/aiapp-lib", "aiapp-lib", 30);
        store.ensure_project("/other", "other", 40);
        store.attach_sub_project("/ws", "/ws/aiapp-client");
        store.attach_sub_project("/ws", "/ws/aiapp-lib");

        let subs = |store: &ChatStore| -> Vec<String> {
            store
                .sub_projects("/ws")
                .iter()
                .map(|p| p.path.clone())
                .collect()
        };
        // 都没有对话：子项目之间按打开时间，aiapp-client 的 20 早于 aiapp-lib 的 30。
        assert_eq!(subs(&store), vec!["/ws/aiapp-lib", "/ws/aiapp-client"]);

        // 子项目里开了新对话：它自己排到子项目最前，所在的总项目分组也跟着顶到最前。
        let client = store.project_index("/ws/aiapp-client").unwrap();
        store.create_conversation(
            client,
            "对话",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            Vec::new(),
            100,
        );
        assert_eq!(subs(&store), vec!["/ws/aiapp-client", "/ws/aiapp-lib"]);
        let top = |store: &ChatStore| -> Vec<String> {
            store
                .sidebar_projects()
                .iter()
                .map(|p| p.path.clone())
                .collect()
        };
        assert_eq!(top(&store), vec!["/ws", "/other"]);

        // 另一个子项目里来了更新的对话 → 它排到子项目最前，前一个退到后面。
        let lib = store.project_index("/ws/aiapp-lib").unwrap();
        store.create_conversation(
            lib,
            "对话",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            Vec::new(),
            200,
        );
        assert_eq!(subs(&store), vec!["/ws/aiapp-lib", "/ws/aiapp-client"]);
        // 分组时间取自己和子项目的最大值（200），仍然压过 /other（没有对话，按 40）。
        assert_eq!(top(&store), vec!["/ws", "/other"]);

        // 前一个子项目的对话有了新动静 → 它又回到子项目最前。
        store.project_mut("/ws/aiapp-client").unwrap().conversations[0].updated_at = 300;
        assert_eq!(subs(&store), vec!["/ws/aiapp-client", "/ws/aiapp-lib"]);

        // 别的项目来了一条比整个分组都新的对话 → 分组退到它后面。
        let other = store.project_index("/other").unwrap();
        store.create_conversation(
            other,
            "对话",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            Vec::new(),
            400,
        );
        assert_eq!(top(&store), vec!["/other", "/ws"]);
    }

    #[test]
    fn encoded_store_writes_back_the_same_data_and_reuses_its_buffer() {
        let dir = std::env::temp_dir().join(format!("aiapp-encode-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let mut store = ChatStore::default();
        let idx = store.ensure_project("/local/repo", "repo", 10);
        let conv_id = store.create_conversation(
            idx,
            "对话",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            vec![AiMessage::user("你好"), AiMessage::ai("在的")],
            20,
        );
        store.set_active_conversation(&conv_id);

        // Encoding into an already-used buffer must replace its contents (not
        // append) and leave a valid store behind, so the debounced save can
        // keep handing the same buffer back and forth.
        let mut buf = b"stale bytes that must be cleared".to_vec();
        encode_store_into(&mut buf, &store).unwrap();
        let path = dir.join("store.json");
        write_encoded_store(&path, &buf).unwrap();
        let loaded = load_store_from(&path);
        assert_eq!(loaded.projects.len(), 1);
        assert_eq!(loaded.active_conversation.as_deref(), Some(conv_id.as_str()));

        let capacity = buf.capacity();
        encode_store_into(&mut buf, &store).unwrap();
        assert!(capacity > 0);
        assert!(buf.starts_with(b"{\"projects\""));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn loading_tolerates_missing_empty_and_broken_files() {
        // The mapped fast path must not turn the cases `read_to_string` coped
        // with into a panic, and must agree with it on returning a default
        // store.
        let dir = std::env::temp_dir().join(format!(
            "aiapp-load-fallback-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let missing = dir.join("missing.json");
        assert!(load_store_from(&missing).projects.is_empty());

        let empty = dir.join("empty.json");
        fs::write(&empty, b"").unwrap();
        assert!(load_store_from(&empty).projects.is_empty());

        let broken = dir.join("broken.json");
        fs::write(&broken, b"{\"projects\": [").unwrap();
        assert!(load_store_from(&broken).projects.is_empty());

        // A non-empty valid store still loads through the mapping.
        let good = dir.join("good.json");
        fs::write(&good, b"{\"projects\": [], \"global_memory\": \"memo\"}").unwrap();
        assert_eq!(load_store_from(&good).global_memory, "memo");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn team_members_carry_role_skills_and_ability() {
        // 角色详情要展示的「角色 / 技能 / 能力」：每位自带员工都得有，且不能是空串。
        let roster = roster();
        assert!(roster.len() >= 4);
        for member in &roster {
            assert!(!member.role().trim().is_empty(), "{} missing role", member.id);
            assert!(!member.ability().trim().is_empty(), "{} missing ability", member.id);
            assert!(!member.desc().trim().is_empty(), "{} missing desc", member.id);
            let skills = member.skills();
            assert!(skills.len() >= 2, "{} needs skills", member.id);
            assert!(
                skills.iter().all(|skill| !skill.trim().is_empty()),
                "{} has a blank skill",
                member.id
            );
            // 头像首字与「姓名 · 角色」展示名。
            assert_eq!(member.initial(), member.name().chars().next().unwrap().to_string());
            assert!(member.label().contains(member.role()));
            // 自带员工只叫角色名，不带「小艾」这类昵称。
            assert!(
                !member.name().starts_with('小'),
                "{} keeps a nickname: {}",
                member.id,
                member.name()
            );
        }
        // id 唯一，按 id 能找回来。
        for member in &roster {
            assert_eq!(member_of(&roster, &member.id).map(|m| m.id.clone()), Some(member.id.clone()));
        }
    }

    #[test]
    fn chat_group_shapes_mark_direct_group_and_named_collaboration() {
        let mut conv = Conversation::new(
            "c1",
            "小码 · 前端实现",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            Vec::new(),
            1,
        );
        assert!(!conv.is_group_like());
        conv.kind = TeamChatKind::Direct {
            member: "fe".to_string(),
        };
        assert!(!conv.is_group_like());
        conv.kind = TeamChatKind::Group {
            members: vec!["pm".to_string(), "fe".to_string()],
        };
        assert!(conv.is_group_like());
        assert_eq!(conv.group_member_count(), 2);
        // 拉群协作（普通对话点名的员工）同样是群聊形态。
        conv.kind = TeamChatKind::Agent;
        conv.toggle_team_member("pm");
        conv.toggle_team_member("fe");
        assert!(conv.is_group_like());
        assert_eq!(conv.group_member_count(), 2);
    }

    #[test]
    fn legacy_rosters_migrate_to_role_names_without_touching_custom_ones() {
        // 更早的老数据：`members` 是一串员工 id，读出来换成自带的角色名单。
        let old_ids: ProjectTeam =
            serde_json::from_str(r#"{"members":["qa","pm"]}"#).unwrap();
        let names: Vec<&str> = old_ids.members.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, vec!["产品经理", "测试工程师"]);
        // 上面的名单本来就是完整的员工对象，不需要再灌默认员工。
        let mut team = old_ids.clone();
        team.ensure_roster();
        assert_eq!(team.members.len(), 2);

        // 还没有名单的老项目：灌一次自带名单（只灌一次）。
        let mut fresh: ProjectTeam = serde_json::from_str(r#"{"members":[]}"#).unwrap();
        fresh.ensure_roster();
        assert_eq!(fresh.members.len(), default_roster().len());
        assert!(fresh.members.iter().all(|m| !m.name.starts_with('小')));
        // 用户把员工删光之后不会再被自动补回来。
        fresh.members.clear();
        fresh.ensure_roster();
        assert!(fresh.members.is_empty());

        // 中间版本存下来的昵称：换成角色名；用户自己改的名字与自定义员工不动。
        let mut nicknamed: ProjectTeam = serde_json::from_str(
            r#"{"seeded":true,"members":[
                {"id":"fe","name":"小码","role":"前端实现"},
                {"id":"qa","name":"老检","role":"测试验证"},
                {"id":"emp1","name":"小码","role":"自定义"}
            ]}"#,
        )
        .unwrap();
        assert!(nicknamed.rename_legacy_builtins());
        assert_eq!(nicknamed.members[0].name, "前端工程师");
        assert_eq!(nicknamed.members[1].name, "老检");
        assert_eq!(nicknamed.members[2].name, "小码");
        // 已经改过的名单再跑一遍不会有任何改动。
        assert!(!nicknamed.rename_legacy_builtins());
    }

    #[test]
    fn the_split_designer_roles_merge_into_one_builtin() {
        // 自带名单里只有一位设计师（id 沿用 ux），职责 / 技能 / 能力覆盖交互与界面。
        let defaults = default_roster();
        let designers: Vec<&TeamMember> = defaults
            .iter()
            .filter(|member| member.id == "ux" || member.id == "ui")
            .collect();
        assert_eq!(designers.len(), 1);
        assert_eq!(designers[0].id, "ux");
        assert_eq!(designers[0].name, "设计师");
        assert!(!designers[0].role.is_empty());
        let skills = designers[0].skills();
        assert!(skills.contains(&"流程梳理"));
        assert!(skills.contains(&"布局设计"));
        assert!(skills.contains(&"配色方案"));
        assert!(defaults.iter().all(|member| member.id != "ui"));
        // 产品经理之后的第一个就是设计师，顺序没被打乱。
        assert_eq!(defaults[1].id, "ux");
    }

    #[test]
    fn split_designer_rosters_merge_into_one_member() {
        // 老名单里两位设计都在：并成一位，位置留在 ux 那一位上（产品经理之后）。
        let mut team: ProjectTeam = serde_json::from_str(
            r#"{"seeded":true,"members":[
                {"id":"pm","name":"产品经理","role":"需求分析"},
                {"id":"ux","name":"交互设计师","role":"交互设计"},
                {"id":"ui","name":"界面设计师","role":"界面设计"},
                {"id":"qa","name":"测试工程师","role":"测试验证"}
            ]}"#,
        )
        .unwrap();
        assert!(team.merge_split_designer());
        let ids: Vec<&str> = team.members.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["pm", "ux", "qa"]);
        // 还是自带资料的那位换成现在的「设计师」（职责 / 技能 / 能力一起换）。
        assert!(team.rename_legacy_builtins());
        let designer = team.member("ux").unwrap();
        assert_eq!(designer.name, "设计师");
        assert!(!designer.skills().is_empty());
        assert!(!designer.ability().is_empty());
        // 再跑一遍没有任何改动。
        assert!(!team.merge_split_designer());
        assert!(!team.rename_legacy_builtins());

        // 用户改过 ui 那位、ux 那位还是自带的：保住用户改的那份。
        let mut custom: ProjectTeam = serde_json::from_str(
            r#"{"seeded":true,"members":[
                {"id":"ux","name":"交互设计师","role":"交互设计"},
                {"id":"ui","name":"老蓝","role":"视觉"}
            ]}"#,
        )
        .unwrap();
        assert!(custom.merge_split_designer());
        assert_eq!(custom.members.len(), 1);
        assert_eq!(custom.members[0].id, "ux");
        assert_eq!(custom.members[0].name, "老蓝");
        assert!(!custom.rename_legacy_builtins());

        // 名单里只剩 ui 那位：换个 id 留着，资料照样换成现在的默认。
        let mut only_ui: ProjectTeam = serde_json::from_str(
            r#"{"seeded":true,"members":[{"id":"ui","name":"界面设计师","role":"界面设计"}]}"#,
        )
        .unwrap();
        assert!(only_ui.merge_split_designer());
        assert_eq!(only_ui.members[0].id, "ux");
        assert!(only_ui.rename_legacy_builtins());
        assert_eq!(only_ui.members[0].name, "设计师");
    }

    #[test]
    fn conversations_migrate_legacy_designer_ids() {
        // 老会话里点名的 ui、群成员里的 ui、消息与计划的 speaker 都归到 ux。
        let mut conv = Conversation::new(
            "c1",
            "客户跟进表",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            Vec::new(),
            1,
        );
        conv.team_members = vec!["ui".to_string(), "fe".to_string()];
        conv.kind = TeamChatKind::Group {
            members: vec!["ux".to_string(), "ui".to_string(), "fe".to_string()],
        };
        conv.messages.push(AiMessage::ai_from("ui", "配色在这里"));
        conv.set_plan(
            Some("ui".to_string()),
            vec![PlanStep::new("换配色", PlanStepStatus::Done)],
            None,
        );
        assert!(conv.migrate_legacy_member_ids());
        assert_eq!(conv.team_pick(), vec!["ux".to_string(), "fe".to_string()]);
        assert_eq!(
            conv.team_member_ids(),
            vec!["ux".to_string(), "fe".to_string()]
        );
        assert_eq!(conv.messages[0].speaker.as_deref(), Some("ux"));
        assert_eq!(
            conv.plan_slots()[0].speaker.as_deref(),
            Some("ux")
        );
        // 已经归位过的会话再跑一遍不会有改动。
        assert!(!conv.migrate_legacy_member_ids());

        // 单聊对象也一样。
        let mut direct = Conversation::new(
            "c2",
            "配色",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            Vec::new(),
            1,
        );
        direct.kind = TeamChatKind::Direct {
            member: "ui".to_string(),
        };
        assert!(direct.migrate_legacy_member_ids());
        assert_eq!(
            direct.kind,
            TeamChatKind::Direct {
                member: "ux".to_string()
            }
        );
    }

    #[test]
    fn resolve_member_falls_back_to_builtin_and_then_to_the_id() {
        // 名单里有就借用名单里的那位（项目里改过的姓名 / 配色优先）。
        let mut custom = roster();
        custom[0].name = "老张".to_string();
        let first_id = custom[0].id.clone();
        let resolved = resolve_member(&custom, &first_id).unwrap();
        assert_eq!(resolved.name(), "老张");
        // 名单里没有（员工被删掉 / 远程项目还没读到名单）：用内置员工兜底，
        // 消息上的头像与姓名不至于消失。
        let empty: Vec<TeamMember> = Vec::new();
        let fallback = resolve_member(&empty, "fe").unwrap();
        assert_eq!(fallback.name(), "前端工程师");
        assert!(!fallback.role().is_empty());
        // 内置名单里也没有：把 id 当姓名，至少还认得出是谁。
        let unknown = resolve_member(&empty, "emp9").unwrap();
        assert_eq!(unknown.name(), "emp9");
        // 被合并掉的旧 id（界面设计师 ui）归到设计师那位，老消息照样有头像与姓名。
        let merged = resolve_member(&empty, "ui").unwrap();
        assert_eq!(merged.name(), "设计师");
        assert_eq!(resolve_member(&empty, "   "), None);
    }

    #[test]
    fn every_capability_bundles_real_skills() {
        // 三种能力都要有默认捆绑的技能，且捆绑里的 id 必须真的存在（拼错就静默丢技能）。
        for capability in Capability::ALL {
            assert!(!capability.label().trim().is_empty());
            assert!(!capability.desc().trim().is_empty());
            assert_eq!(capability.bullets().len(), 3);
            let skills = capability.skills();
            assert_eq!(
                skills.len(),
                capability.skill_ids().len(),
                "{} bundles an unknown skill id",
                capability.id()
            );
            assert!(!skills.is_empty(), "{} bundles no skill", capability.id());
            // 能力 id 可以反查回来。
            assert_eq!(Capability::from_id(capability.id()), Some(capability));
        }
        assert_eq!(Capability::from_id("nope"), None);
        assert!(Capability::default() == Capability::Plain);
    }

    #[test]
    fn connectors_are_external_services_only() {
        // 连接器只放外部服务：工作区读写 / 设计产物 / 预览 / 源码管理 / 终端这些
        // 客户端自己的工作面不算连接器。
        for retired in ["files", "design-artifacts", "preview", "git", "shell"] {
            assert!(connector(retired).is_none(), "{retired} is not a connector");
        }
        for connector in CONNECTORS {
            assert!(!connector.name().trim().is_empty());
            assert!(!connector.desc().trim().is_empty());
            assert!(!connector.prompt().trim().is_empty());
            assert!(!connector.target_label().trim().is_empty());
            assert!(!connector.secret_label().trim().is_empty());
        }
        // 新对话默认一个连接器都不挂，换能力也不动连接器。
        let mut conv = Conversation::new(
            "conv-connectors",
            "飞书同步",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            vec![AiMessage::user("把变更发到飞书群")],
            0,
        );
        conv.set_capability(Capability::Design);
        assert!(conv.effective_connectors().is_empty());
        conv.set_capability(Capability::Code);
        assert!(conv.effective_connectors().is_empty());
        assert!(conv.toggle_connector("feishu"));
        assert_eq!(conv.effective_connectors().len(), 1);
        conv.set_capability(Capability::Plain);
        assert_eq!(conv.effective_connectors().len(), 1);
        // 老数据里残留的工作区项：不算连接器，也挂不上。
        assert!(!conv.toggle_connector("files"));
        assert_eq!(conv.effective_connectors().len(), 1);
    }

    #[test]
    fn design_capability_only_produces_design_drafts() {
        // 设计模式只负责生成设计稿 / 显示设计效果：提示里必须写明不写实现代码。
        let prompt = Capability::Design.prompt().expect("design needs a prompt");
        assert!(prompt.contains("design draft"));
        assert!(prompt.contains("Do NOT modify implementation code"));
        assert!(Capability::Plain.prompt().is_none());
    }

    #[test]
    fn an_old_conversation_defaults_to_plain_capability() {
        // 老数据缺 capability 字段：按普通处理，不炸反序列化。
        let raw = r#"{"id":"c1","title":"旧对话","messages":[]}"#;
        let conv: Conversation = serde_json::from_str(raw).expect("old store reads back");
        assert_eq!(conv.capability, Capability::Plain);
        assert!(conv.skills.is_empty());
        assert!(conv.connectors.is_empty());
        // 技能空列表 = 用能力的默认捆绑；连接器空列表 = 一个都没挂。
        assert_eq!(
            conv.effective_skills().len(),
            Capability::Plain.skill_ids().len()
        );
        assert!(conv.effective_connectors().is_empty());
    }

    #[test]
    fn switching_capability_rebundles_skills_only() {
        let mut conv = conversation_with_no_messages();
        conv.set_capability(Capability::Design);
        assert_eq!(conv.capability, Capability::Design);
        let ids: Vec<String> = conv.effective_skills().iter().map(|s| s.id.clone()).collect();
        let expected: Vec<String> = Capability::Design
            .skill_ids()
            .iter()
            .map(|id| id.to_string())
            .collect();
        assert_eq!(ids, expected);
        // 能力只捆技能：不捆连接器，新对话一个外部服务都不挂。
        assert!(conv.effective_connectors().is_empty());

        // 勾掉一项技能只动那一项。
        assert!(!conv.toggle_skill("palette"));
        assert!(!conv.effective_skills().iter().any(|s| s.id == "palette"));
        assert!(conv.effective_skills().iter().any(|s| s.id == "layout"));
        // 勾上一项本来没有的技能（设计能力默认不带代码规则）。
        assert!(conv.toggle_skill("code-rules"));
        assert!(conv.effective_skills().iter().any(|s| s.id == "code-rules"));
        // 外部服务是用户自己挂的：挂上飞书、摘掉飞书。
        assert!(conv.toggle_connector("feishu"));
        assert!(conv.effective_connectors().iter().any(|c| c.id == "feishu"));
        assert!(!conv.toggle_connector("feishu"));
        assert!(conv.effective_connectors().is_empty());

        // 换能力 → 技能重新捆绑成新能力的默认值，连接器不动。
        conv.toggle_connector("gitlab");
        conv.set_capability(Capability::Code);
        let ids: Vec<String> = conv.effective_skills().iter().map(|s| s.id.clone()).collect();
        let expected: Vec<String> = Capability::Code
            .skill_ids()
            .iter()
            .map(|id| id.to_string())
            .collect();
        assert_eq!(ids, expected);
        assert!(conv.effective_connectors().iter().any(|c| c.id == "gitlab"));
    }

    #[test]
    fn a_global_library_skill_is_switchable_and_all_off_stays_off() {
        // 全局技能库（`~/.aiapp/skills/`）里的技能要能勾上、也要能写进提示词。
        let dir = std::env::temp_dir().join(format!(
            "aiapp-chat-skills-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let package = dir.join("uniapp");
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(
            package.join("SKILL.md"),
            "---\nname: uniapp\ndescription: uni-app 写法\n---\n页面按 uni-app 的规范写。\n",
        )
        .unwrap();
        let previous = std::env::var_os("AIAPP_SKILLS_DIR");
        std::env::set_var("AIAPP_SKILLS_DIR", &dir);

        let mut conv = conversation_with_no_messages();
        conv.set_capability(Capability::Code);
        assert!(conv.toggle_skill("uniapp"));
        let ids: Vec<String> = conv
            .effective_skills()
            .into_iter()
            .map(|skill| skill.id)
            .collect();
        assert!(ids.contains(&"uniapp".to_string()), "{ids:?}");

        // 全部取消：就是一项都不挂，不再回落能力的默认捆绑。
        for id in ids {
            conv.toggle_skill(&id);
        }
        assert!(conv.effective_skills().is_empty());
        assert!(conv.skills.is_empty() && conv.skills_explicit);
        // 再勾回来还能用。
        assert!(conv.toggle_skill("uniapp"));
        assert_eq!(conv.effective_skills().len(), 1);

        match previous {
            Some(value) => std::env::set_var("AIAPP_SKILLS_DIR", value),
            None => std::env::remove_var("AIAPP_SKILLS_DIR"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_conversation_without_user_messages_is_fresh() {
        let mut conv = conversation_with_no_messages();
        assert!(conv.is_fresh());
        conv.messages.push(AiMessage::user("做点什么"));
        assert!(!conv.is_fresh());
    }

    #[test]
    fn mentions_extract_paths_but_not_team_names_or_emails() {
        assert_eq!(
            extract_mentions("@src/main.rs 看一下这个文件的报错"),
            vec!["src/main.rs".to_string()]
        );
        // 文件夹（带斜杠）与句末标点。
        assert_eq!(
            extract_mentions("看看 @src/app/ 下面，还有 @design.md。"),
            vec!["src/app/".to_string(), "design.md".to_string()]
        );
        // 同一个路径只记一次。
        assert_eq!(
            extract_mentions("@a/b.rs 和 @a/b.rs"),
            vec!["a/b.rs".to_string()]
        );
        // 员工点名 / 邮箱 / 没有扩展名的词不算文件提及。
        assert!(extract_mentions("请 @小码 看一下").is_empty());
        assert!(extract_mentions("发到 me@example.com").is_empty());
        assert!(extract_mentions("没有提及").is_empty());
        // `@` 前面不是空白 / 括号时不算提及。
        assert!(extract_mentions("x@a/b.rs").is_empty());
    }

    #[test]
    fn mention_query_reads_the_partial_at_the_end_of_the_composer() {
        assert_eq!(mention_query("@sr"), Some((0, "sr".to_string())));
        assert_eq!(
            mention_query("看看 @src/ap"),
            Some((3, "src/ap".to_string()))
        );
        assert_eq!(mention_query("@"), Some((0, String::new())));
        // 敲了空格就不再是候选输入。
        assert_eq!(mention_query("@src "), None);
        assert_eq!(mention_query("普通文本"), None);
        // 邮箱里的 @ 不触发候选。
        assert_eq!(mention_query("me@example"), None);
        // `@` 之前的文本里带空白也能定位：`@` 是独立出现的。
        assert_eq!(
            mention_query("先读 @a/b.rs 再改 @c"),
            Some((14, "c".to_string()))
        );
    }

    #[test]
    fn mention_triggers_anywhere_in_the_line_but_not_in_emails() {
        // 中文后面紧接着 `@`（不敲空格）也弹候选：`@` 不必是第一个字符。
        assert_eq!(
            mention_query("帮我把@src/main.rs"),
            Some((3, "src/main.rs".to_string()))
        );
        assert_eq!(mention_query("小码@前端"), Some((2, "前端".to_string())));
        // 邮箱 / 账号里的 `@` 仍然不触发候选，也不会被当成文件提及。
        assert_eq!(mention_query("发到 me@example"), None);
        assert!(extract_mentions("发到 me@example.com").is_empty());
        // 句中提到的路径照样被记下来。
        assert_eq!(
            extract_mentions("帮我把@src/main.rs 改一下，再对一下@design.md"),
            vec!["src/main.rs".to_string(), "design.md".to_string()]
        );
    }

    #[test]
    fn mention_query_reads_the_mention_at_the_caret() {
        // 光标停在句中：只看到光标为止那一段，不要求光标在文本末尾。
        assert_eq!(
            mention_query_at("先看 @src 然后改 @design.md", 7),
            Some((3, "src".to_string()))
        );
        assert_eq!(
            mention_query_at("帮我把@src 改一下", 7),
            Some((3, "src".to_string()))
        );
        // 光标落在 `@` 之后的空白处：候选已经结束。
        assert_eq!(mention_query_at("帮我把@src 改一下", 8), None);
        // 光标在 `@` 前面（`@` 还没敲出来）：没有候选。
        assert_eq!(mention_query_at("帮我把@src", 2), None);
        // 邮箱里的 `@` 在光标处也不触发。
        assert_eq!(mention_query_at("me@exa", 6), None);
        // 光标越界按文本末尾算。
        assert_eq!(
            mention_query_at("@sr", 99),
            Some((0, "sr".to_string()))
        );
    }

    #[test]
    fn mention_member_candidates_match_name_then_role_keeping_roster_order() {
        let roster = roster();
        // 查询串为空：整份名单按原顺序返回（弹层里员工那一节）。
        let all = mention_member_candidates(&roster, "");
        assert_eq!(all.len(), roster.len());
        assert_eq!(all[0].id, roster[0].id);
        // 姓名前缀命中排第一：`@前端` 先给前端工程师。
        let hits: Vec<&str> = mention_member_candidates(&roster, "前端")
            .into_iter()
            .map(|member| member.id.as_str())
            .collect();
        assert_eq!(hits.first().copied(), Some("fe"));
        // 按角色 / 职责也能搜到：`@测试验证` 命中测试工程师。
        assert!(mention_member_candidates(&roster, "测试验证")
            .iter()
            .any(|member| member.id == "qa"));
        // id 命中不分大小写。
        assert!(mention_member_candidates(&roster, "FE")
            .iter()
            .any(|member| member.id == "fe"));
        // 一条都没命中就是空的（弹层随之收起）。
        assert!(mention_member_candidates(&roster, "zzz").is_empty());
    }

    #[test]
    fn a_user_message_keeps_the_paths_it_mentions() {
        let message = AiMessage::user("把 @src/app/ 的样式问题修掉");
        assert_eq!(message.mentions, vec!["src/app/".to_string()]);
        // 落盘再读回来还是同一份提及。
        let raw = serde_json::to_string(&message).unwrap();
        let back: AiMessage = serde_json::from_str(&raw).unwrap();
        assert_eq!(back.mentions, message.mentions);
    }

    #[test]
    fn a_user_message_keeps_the_skills_it_references() {
        let message = AiMessage::user("按 /代码规则 把这段逻辑理一下");
        assert_eq!(message.skills, vec!["code-rules".to_string()]);
        // 落盘再读回来还是同一份引用。
        let raw = serde_json::to_string(&message).unwrap();
        let back: AiMessage = serde_json::from_str(&raw).unwrap();
        assert_eq!(back.skills, message.skills);
        // 老数据缺字段：空列表，不炸反序列化。
        let old: AiMessage =
            serde_json::from_str(r#"{"role":"user","text":"没有引用"}"#).unwrap();
        assert!(old.skills.is_empty());
        assert!(AiMessage::user("没有引用技能").skills.is_empty());
    }

    #[test]
    fn a_sub_project_nests_under_its_parent_project() {
        let mut store = ChatStore::default();
        store.ensure_project("/ws", "moon", 10);
        store.ensure_project("/ws/aiapp-client", "aiapp-client", 20);
        store.ensure_project("/ws/aiapp-lib", "aiapp-lib", 30);
        store.ensure_project("/other", "other", 40);

        assert!(store.attach_sub_project("/ws", "/ws/aiapp-client"));
        // 挂不上自己，也不给不存在的项目挂。
        assert!(!store.attach_sub_project("/ws", "/ws"));
        assert!(!store.attach_sub_project("/ws", "/ws/missing"));

        let top: Vec<&str> = store
            .sidebar_projects()
            .iter()
            .map(|p| p.path.as_str())
            .collect();
        // 没有对话时按打开时间倒序：/other 40 > /ws/aiapp-lib 30 > /ws（自己的 10
        // 与挂在它下面的 aiapp-client 的 20 取大）。
        assert_eq!(top, vec!["/other", "/ws/aiapp-lib", "/ws"]);
        let subs: Vec<&str> = store
            .sub_projects("/ws")
            .iter()
            .map(|p| p.path.as_str())
            .collect();
        assert_eq!(subs, vec!["/ws/aiapp-client"]);
        assert_eq!(store.parent_name_of("/ws/aiapp-client"), Some("moon"));
        assert_eq!(store.parent_name_of("/ws"), None);

        // 关闭子项目：侧栏收起，但数据还在（子项目列表里不再出现）。
        assert!(store.close_sub_project("/ws/aiapp-client"));
        assert!(store.sub_projects("/ws").is_empty());
        let project = store
            .projects
            .iter()
            .find(|p| p.path == "/ws/aiapp-client")
            .unwrap();
        assert!(project.is_closed_sub_project());
        // 再打开同一个仓库：重新挂回总项目下。
        assert!(store.attach_sub_project("/ws", "/ws/aiapp-client"));
        assert_eq!(store.sub_projects("/ws").len(), 1);
    }

    #[test]
    fn removing_a_parent_project_takes_its_sub_projects_along() {
        let mut store = ChatStore::default();
        let parent = store.ensure_project("/ws", "moon", 10);
        let child = store.ensure_project("/ws/aiapp-client", "aiapp-client", 20);
        store.ensure_project("/other", "other", 30);
        store.attach_sub_project("/ws", "/ws/aiapp-client");
        let conv = store.create_conversation(
            child,
            "子项目里的对话",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            Vec::new(),
            40,
        );
        store.ensure_project("/ws", "moon", 50);
        let _ = parent;

        let removed = store.remove_project("/ws");
        assert_eq!(removed, vec![conv]);
        let left: Vec<&str> = store.projects.iter().map(|p| p.path.as_str()).collect();
        assert_eq!(left, vec!["/other"]);
    }

    #[test]
    fn a_remote_sub_project_nests_only_under_a_project_on_the_same_host() {
        let mut store = ChatStore::default();
        let remote_ref = |host: &str, dir: &str| RemoteProjectRef {
            host_name: host.to_string(),
            dir: dir.to_string(),
        };
        let parent = "ssh://dev-box/home/dev/ws";
        let child = "ssh://dev-box/home/dev/ws/client";
        store.ensure_remote_project(parent, "ws", remote_ref("dev-box", "/home/dev/ws"), 10);
        store.ensure_remote_project(child, "client", remote_ref("dev-box", "/home/dev/ws/client"), 20);
        store.ensure_remote_project(
            "ssh://other-box/home/dev/ws/lib",
            "lib",
            remote_ref("other-box", "/home/dev/ws/lib"),
            30,
        );
        store.ensure_project("/local/ws", "ws-local", 40);

        assert!(store.attach_sub_project(parent, child));
        // 子项目得是同一个工作区里的仓库：跨主机、本地与远程混挂都不行。
        assert!(!store.attach_sub_project(parent, "ssh://other-box/home/dev/ws/lib"));
        assert!(!store.attach_sub_project("/local/ws", child));
        assert!(!store.attach_sub_project(parent, "/local/ws"));

        let subs: Vec<&str> = store
            .sub_projects(parent)
            .iter()
            .map(|p| p.path.as_str())
            .collect();
        assert_eq!(subs, vec![child]);
        assert_eq!(store.parent_name_of(child), Some("ws"));
        // 侧栏按总项目分组：远程子项目不出现在顶层列表里。
        let top: Vec<&str> = store
            .sidebar_projects()
            .iter()
            .map(|p| p.path.as_str())
            .collect();
        assert!(top.contains(&parent), "{top:?}");
        assert!(!top.contains(&child), "{top:?}");
        // 关闭再打开，和本地子项目同一个流程。
        assert!(store.close_sub_project(child));
        assert!(store.sub_projects(parent).is_empty());
        assert!(store.attach_sub_project(parent, child));
        assert_eq!(store.sub_projects(parent).len(), 1);
        assert_eq!(remote_host_of(parent), Some("dev-box"));
        assert_eq!(remote_host_of("/local/ws"), None);
    }

    #[test]
    fn renaming_a_remote_host_moves_its_projects_over() {
        let mut store = ChatStore::default();
        let remote_ref = |host: &str, dir: &str| RemoteProjectRef {
            host_name: host.to_string(),
            dir: dir.to_string(),
        };
        let parent = "ssh://dev-box/home/dev/ws";
        let child = "ssh://dev-box/home/dev/ws/client";
        store.ensure_remote_project(parent, "ws", remote_ref("dev-box", "/home/dev/ws"), 10);
        store.ensure_remote_project(child, "client", remote_ref("dev-box", "/home/dev/ws/client"), 20);
        store.attach_sub_project(parent, child);
        store.ensure_remote_project(
            "ssh://other-box/home/dev/ws",
            "ws",
            remote_ref("other-box", "/home/dev/ws"),
            30,
        );
        store.deleted_projects.push("ssh://dev-box/home/dev/gone".to_string());

        let moved = store.rename_remote_host("dev-box", "prod-box");
        assert_eq!(
            moved,
            vec![
                (parent.to_string(), "ssh://prod-box/home/dev/ws".to_string()),
                (child.to_string(), "ssh://prod-box/home/dev/ws/client".to_string()),
            ]
        );
        assert!(store.project(parent).is_none());
        // 项目跟着新名字走：主机名、子项目归属、删除记录都在。
        let moved_parent = store.project("ssh://prod-box/home/dev/ws").unwrap();
        assert_eq!(moved_parent.remote.as_ref().unwrap().host_name, "prod-box");
        assert_eq!(store.parent_name_of("ssh://prod-box/home/dev/ws/client"), Some("ws"));
        assert!(store.project_is_deleted("ssh://prod-box/home/dev/gone"));
        // 别的主机上的项目一个都不动。
        assert!(store.project("ssh://other-box/home/dev/ws").is_some());
    }

    #[test]
    fn a_sub_project_without_its_parent_shows_up_as_a_top_level_project() {
        let mut store = ChatStore::default();
        store.ensure_project("/ws/aiapp-client", "aiapp-client", 10);
        store
            .project_mut("/ws/aiapp-client")
            .unwrap()
            .parent = Some("/ws/gone".to_string());
        let top: Vec<&str> = store
            .sidebar_projects()
            .iter()
            .map(|p| p.path.as_str())
            .collect();
        assert_eq!(top, vec!["/ws/aiapp-client"]);
    }

    #[test]
    fn search_skips_closed_sub_projects() {
        let mut store = ChatStore::default();
        store.ensure_project("/ws", "moon", 10);
        let child = store.ensure_project("/ws/aiapp-client", "aiapp-client", 20);
        store.attach_sub_project("/ws", "/ws/aiapp-client");
        store.create_conversation(
            child,
            "子项目里的对话",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            vec![AiMessage::user("把子项目里的滚动卡顿修一下")],
            30,
        );
        assert_eq!(
            search_conversations(&store.projects, "滚动卡顿", None, 10).len(),
            1
        );
        store.close_sub_project("/ws/aiapp-client");
        assert!(search_conversations(&store.projects, "滚动卡顿", None, 10).is_empty());
    }

    #[test]
    fn a_project_without_a_color_falls_back_to_a_stable_auto_color() {
        let mut store = ChatStore::default();
        store.ensure_project("/ws", "moon", 10);
        let project = &store.projects[0];
        // 没设颜色：自动配色，且在调色板里、两次取到的是同一个颜色。
        assert!(project.color.is_none());
        assert!(PROJECT_COLORS.contains(&project.color_hex()));
        assert_eq!(project.color_hex(), auto_project_color("/ws"));
        // 同一个 key 每次都是同一个颜色（散列不是随机数，重启不换色）。
        assert_eq!(auto_project_color("/ws"), auto_project_color("/ws"));
        // 不同项目按 key 散开：8 个仓库里不会全撞到同一个颜色上。
        let distinct: std::collections::HashSet<u32> = (0..8)
            .map(|index| auto_project_color(&format!("/ws/repo-{index}")))
            .collect();
        assert!(distinct.len() > 1, "auto colors should differ between projects");
    }

    #[test]
    fn a_custom_project_color_wins_over_the_auto_one() {
        let mut store = ChatStore::default();
        store.ensure_project("/ws", "moon", 10);
        assert!(store.set_project_color("/ws", Some(0xDB2777)));
        assert_eq!(store.projects[0].color, Some(0xDB2777));
        assert_eq!(store.projects[0].color_hex(), 0xDB2777);
        // 恢复自动配色：清掉自定义色，又回到按 key 散列出来的那个颜色。
        assert!(store.set_project_color("/ws", None));
        assert_eq!(store.projects[0].color_hex(), auto_project_color("/ws"));
        // 项目不存在：什么都不改，调用方不会误报「已保存」。
        assert!(!store.set_project_color("/ws/gone", Some(0xDC2626)));
    }

    #[test]
    fn project_colors_round_trip_through_json_and_parse_from_user_text() {
        let project = Project {
            path: "/tmp/demo".to_string(),
            name: "demo".to_string(),
            last_opened_at: 0,
            remote: None,
            conversations: Vec::new(),
            active_conversation: None,
            memory: String::new(),
            team: ProjectTeam::default(),
            capabilities: ProjectCapabilities::default(),
            parent: None,
            closed: false,
            color: Some(0x059669),
            requirements: Vec::new(),
            todos: Vec::new(),
        };
        let json = serde_json::to_string(&project).unwrap();
        let back: Project = serde_json::from_str(&json).unwrap();
        assert_eq!(back.color, Some(0x059669));
        // 老数据没有 `color` 字段：读出来是 None（自动配色）。
        let mut raw: serde_json::Value = serde_json::from_str(&json).unwrap();
        raw.as_object_mut().unwrap().remove("color");
        let legacy: Project = serde_json::from_value(raw).unwrap();
        assert_eq!(legacy.color, None);
        assert_eq!(legacy.color_hex(), auto_project_color("/tmp/demo"));

        // 用户输入的写法：`#RRGGBB` / `RRGGBB` 都认，其余算无效。
        assert_eq!(parse_hex_color("#2563eb"), Some(0x2563EB));
        assert_eq!(parse_hex_color("  DB2777 "), Some(0xDB2777));
        assert_eq!(parse_hex_color("#DB277"), None);
        assert_eq!(parse_hex_color("#GGGGGG"), None);
        assert_eq!(parse_hex_color(""), None);
        assert_eq!(format_hex_color(0x0891B2), "#0891B2");
    }

    /// 一条还没有任何用户消息的新对话（聊天界面看到的就是这个状态）。
    fn conversation_with_no_messages() -> Conversation {
        Conversation::new(
            "conv-capability",
            "新对话",
            PermissionMode::AutoEdit,
            ChatMode::Edit,
            vec![AiMessage::ai("新对话已创建。")],
            0,
        )
    }

    #[test]
    fn project_requirements_and_todos_round_trip() {
        let mut project = Project {
            path: "/tmp/demo".to_string(),
            name: "demo".to_string(),
            last_opened_at: 0,
            remote: None,
            conversations: Vec::new(),
            active_conversation: None,
            memory: String::new(),
            team: ProjectTeam::default(),
            capabilities: ProjectCapabilities::default(),
            parent: None,
            closed: false,
            color: None,
            requirements: Vec::new(),
            todos: Vec::new(),
        };
        project.team.members.clear();

        // 用户建一条需求、AI 建一条待办并挂在需求下。
        let req = project
            .add_requirement(
                "订单列表支持导出 Excel",
                "按当前筛选导出 xlsx",
                ItemPriority::High,
                None,
                None,
                100,
            )
            .expect("a non-empty title creates a requirement");
        assert_eq!(req, "req_1");
        let todo = project
            .add_todo("补导出单测", Some(&req), Some("pm"), None, 200)
            .expect("a non-empty text creates a to-do");
        assert_eq!(todo, "todo_1");
        assert_eq!(
            project.todo(&todo).and_then(|t| t.requirement_id.clone()),
            Some(req.clone())
        );
        // 空标题 / 空待办一律不建。
        assert!(project.add_requirement("   ", "", ItemPriority::Low, None, None, 300).is_none());
        assert!(project.add_todo("", None, None, None, 300).is_none());
        // 关联不存在的需求时只记待办本身。
        let orphan = project.add_todo("清理旧封装", Some("req_404"), None, None, 300).unwrap();
        assert!(project.todo(&orphan).unwrap().requirement_id.is_none());

        // 对话记下的条目：记着来源对话，按对话计未完成的条目数；项目详情里建的
        // （`conversation_id == None`）只算在项目里，不算进任何一条对话。
        let scoped_req = project
            .add_requirement("对话里的需求", "", ItemPriority::Medium, Some("ai"), Some("conv_1"), 400)
            .unwrap();
        let scoped_todo = project
            .add_todo("对话里的待办", None, Some("ai"), Some("conv_1"), 400)
            .unwrap();
        assert_eq!(
            project.requirement(&scoped_req).unwrap().conversation_id.as_deref(),
            Some("conv_1")
        );
        assert_eq!(
            project.todo(&scoped_todo).unwrap().conversation_id.as_deref(),
            Some("conv_1")
        );
        assert_eq!(project.open_item_count_in_conversation("conv_1"), 2);
        assert_eq!(project.open_item_count_in_conversation("conv_2"), 0);
        // 项目级条目不计进任何对话，但项目级的计数照样算上它。
        assert_eq!(project.open_item_count(), 5);
        // 做完一条：对话里的计数跟着减。
        assert!(project.toggle_todo(&scoped_todo));
        assert_eq!(project.open_item_count_in_conversation("conv_1"), 1);
        assert!(project.remove_requirement(&scoped_req));
        assert_eq!(project.open_item_count_in_conversation("conv_1"), 0);

        // 提示词里读到还没做完的条目，不列已实现的。
        let context = project.items_prompt_context();
        assert!(context.contains("订单列表支持导出 Excel"));
        assert!(context.contains("补导出单测"));
        assert!(context.contains("under requirement: 订单列表支持导出 Excel"));
        assert!(context.contains("project_items"));
        project.cycle_requirement_status(&req); // 待确认 → 进行中
        assert_eq!(
            project.requirement(&req).unwrap().status,
            RequirementStatus::InProgress
        );
        project.cycle_requirement_status(&req); // 进行中 → 已实现
        // 已实现的需求不再列进「还没做完的需求」（挂在它下面的待办仍在，但只留
        // 那句「under requirement」提示）。
        let done_context = project.items_prompt_context();
        assert!(!done_context.contains("Requirements still open"));
        assert!(done_context.contains("To-dos not done yet"));
        assert!(done_context.contains("补导出单测"));

        // 勾选快照：需求给标题 / 描述，待办给正文 / 状态；删掉的条目跳过。
        let picked = vec![
            format!("req:{req}"),
            format!("todo:{todo}"),
            "todo:todo_404".to_string(),
        ];
        let snapshots = project.picked_item_snapshots(&picked);
        assert_eq!(snapshots.len(), 2);
        assert_eq!(snapshots[0].kind, PickedItemKind::Requirement);
        assert!(snapshots[0].detail.contains("已实现"));
        assert_eq!(snapshots[1].kind, PickedItemKind::Todo);
        assert_eq!(snapshots[1].detail, crate::ui::i18n::tr("未完成", "Not done"));

        // 勾选键与类别对得上。
        assert_eq!(
            picked_item_key(PickedItemKind::Requirement, &req),
            format!("req:{req}")
        );
        assert_eq!(picked_item_key(PickedItemKind::Todo, &todo), format!("todo:{todo}"));

        // 删除需求只清关联，待办留着。
        assert!(project.remove_requirement(&req));
        assert!(project.requirement(&req).is_none());
        assert!(project.todo(&todo).unwrap().requirement_id.is_none());
        assert!(project.toggle_todo(&todo));
        assert!(project.todo(&todo).unwrap().done);
        assert!(project.remove_todo(&todo));
        assert!(project.todo(&todo).is_none());
    }

    #[test]
    fn requirements_and_todos_can_be_edited_from_the_chat_tray() {
        let mut project = Project {
            path: "/tmp/demo".to_string(),
            name: "demo".to_string(),
            last_opened_at: 0,
            remote: None,
            conversations: Vec::new(),
            active_conversation: None,
            memory: String::new(),
            team: ProjectTeam::default(),
            capabilities: ProjectCapabilities::default(),
            parent: None,
            closed: false,
            color: None,
            requirements: Vec::new(),
            todos: Vec::new(),
        };
        project.team.members.clear();

        let req = project
            .add_requirement("旧标题", "旧描述", ItemPriority::Low, None, None, 100)
            .expect("a non-empty title creates a requirement");
        let todo = project
            .add_todo("旧待办", None, None, None, 100)
            .expect("a non-empty text creates a to-do");

        // 弹窗里改一条需求：标题 / 描述 / 优先级一起写回，标题去掉首尾空白。
        assert!(project.update_requirement(&req, "  新标题  ", "新描述", ItemPriority::High));
        let edited = project.requirement(&req).unwrap();
        assert_eq!(edited.title, "新标题");
        assert_eq!(edited.detail, "新描述");
        assert_eq!(edited.priority, ItemPriority::High);
        // 空标题不改：表单留着让用户补上，原有内容一个字都不动。
        assert!(!project.update_requirement(&req, "   ", "别的描述", ItemPriority::Low));
        assert_eq!(project.requirement(&req).unwrap().title, "新标题");
        assert_eq!(project.requirement(&req).unwrap().detail, "新描述");
        assert_eq!(project.requirement(&req).unwrap().priority, ItemPriority::High);
        // 条目已经不在项目里了：返回 false。
        assert!(!project.update_requirement("req_404", "x", "", ItemPriority::Low));

        // 待办只改文本，空文本不改。
        assert!(project.update_todo_text(&todo, "  新待办  "));
        assert_eq!(project.todo(&todo).unwrap().text, "新待办");
        assert!(!project.update_todo_text(&todo, "   "));
        assert_eq!(project.todo(&todo).unwrap().text, "新待办");
        assert!(!project.update_todo_text("todo_404", "x"));

        // 超长文本按上限截断（标题 120 字，描述 600 字），跟新建时一致。
        let long_title = "标".repeat(ITEM_TITLE_CHAR_LIMIT + 20);
        let long_detail = "细".repeat(ITEM_DETAIL_CHAR_LIMIT + 20);
        assert!(project.update_requirement(
            &req,
            &long_title,
            &long_detail,
            ItemPriority::Medium
        ));
        let edited = project.requirement(&req).unwrap();
        assert_eq!(edited.title.chars().count(), ITEM_TITLE_CHAR_LIMIT);
        assert_eq!(edited.detail.chars().count(), ITEM_DETAIL_CHAR_LIMIT);
    }

    #[test]
    fn detail_preview_collapses_whitespace_and_truncates() {
        // 没描述（或只有空白）就没有预览这一行。
        assert_eq!(item_detail_preview("", 20), None);
        assert_eq!(item_detail_preview("   ", 20), None);
        assert_eq!(item_detail_preview("

", 20), None);
        // 换行与连续空白压成单个空格，首尾不留空白。
        assert_eq!(
            item_detail_preview(" 第一行
第二行	 第三行 ", 60).as_deref(),
            Some("第一行 第二行 第三行")
        );
        // 超出上限按字符数（不是字节数）截断并加省略号。
        let long = "一二三四五六七八九十".repeat(3);
        let preview = item_detail_preview(&long, 10).unwrap();
        assert_eq!(preview.chars().count(), 10);
        assert!(preview.ends_with('…'));
        // 上限为 0 时不给预览。
        assert_eq!(item_detail_preview("有描述", 0), None);
    }

    #[test]
    fn legacy_project_json_without_items_deserializes() {
        let old = r#"{"path":"/tmp/demo","name":"demo"}"#;
        let project: Project = serde_json::from_str(old).unwrap();
        assert!(project.requirements.is_empty());
        assert!(project.todos.is_empty());
        assert!(project.items_prompt_context().is_empty());
    }

    #[test]
    fn picked_items_survive_a_message_round_trip() {
        let mut message = AiMessage::user("照着做");
        message.items.push(PickedItem {
            kind: PickedItemKind::Todo,
            id: "todo_1".to_string(),
            label: "补导出单测".to_string(),
            detail: "未完成".to_string(),
        });
        let json = serde_json::to_string(&message).unwrap();
        let back: AiMessage = serde_json::from_str(&json).unwrap();
        assert_eq!(back.items.len(), 1);
        assert_eq!(back.items[0].label, "补导出单测");
    }

    #[test]
    fn drafts_round_trip_and_blank_entries_are_dropped() {
        let dir = std::env::temp_dir().join(format!("aiapp-drafts-{}", now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("drafts.json");
        let mut drafts = HashMap::new();
        drafts.insert("conv-1".to_string(), "还没发出去的一段话".to_string());
        drafts.insert("conv-blank".to_string(), "   \n".to_string());
        save_drafts_to(&path, &drafts).unwrap();

        let loaded = load_drafts_from(&path);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded["conv-1"], "还没发出去的一段话");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_or_broken_drafts_file_reads_as_empty() {
        let dir = std::env::temp_dir().join(format!("aiapp-drafts-missing-{}", now_ms()));
        assert!(load_drafts_from(&dir.join("drafts.json")).is_empty());
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("drafts.json");
        std::fs::write(&path, "not json").unwrap();
        assert!(load_drafts_from(&path).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn agent_stamp_round_trips_with_the_message() {
        // 一条回复的署名跟着它一起落盘：对话中途换了智能体，这条回复仍然挂着
        // 当时作答的那位（名称、头像首字、标识色）。
        let stamp = AgentStamp {
            id: "codex".to_string(),
            name: "Codex".to_string(),
            initial: "C".to_string(),
            hue: 0x2f6fed,
        };
        let message = AiMessage::ai("改好了").with_agent(Some(stamp.clone()));
        let json = serde_json::to_string(&message).unwrap();
        let back: AiMessage = serde_json::from_str(&json).unwrap();
        assert_eq!(back.agent, Some(stamp));
        assert_eq!(back.text, "改好了");
    }

    #[test]
    fn legacy_message_without_agent_stamp_reads_as_none() {
        // 老数据里没有 `agent` 字段：解析成 `None`，渲染时退回这条对话现在在用的
        // 智能体，不会整条消息读不出来。
        let back: AiMessage =
            serde_json::from_str(r#"{"role":"ai","text":"旧回复"}"#).unwrap();
        assert!(back.agent.is_none());
        assert_eq!(back.text, "旧回复");
    }

    #[test]
    fn agent_stamp_uses_the_display_name_and_initial_of_the_profile() {
        let mut profile = crate::core::prefs::AgentProfile::default();
        profile.name = "  ".to_string();
        let stamp = AgentStamp::of(&profile);
        // 名称空白的档案：名称退回通用助手，头像首字也不是空白。
        assert_eq!(stamp.name, profile.display_name());
        assert!(!stamp.name.trim().is_empty());
        assert_eq!(stamp.initial, profile.initial());
        assert!(!stamp.initial.trim().is_empty());

        profile.id = "qa".to_string();
        profile.name = " 测试助手 ".to_string();
        profile.hue = 0x112233;
        let stamp = AgentStamp::of(&profile);
        assert_eq!(stamp.id, "qa");
        assert_eq!(stamp.name, "测试助手");
        assert_eq!(stamp.initial, "测");
        assert_eq!(stamp.hue, 0x112233);
    }
}
