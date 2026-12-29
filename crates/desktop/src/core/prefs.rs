//! Local UI preferences and launch options.
//!
//! Mode is only a local UI preference: apps, conversations, storage and model
//! configuration are shared between the two modes and switching never copies or
//! resets data. Preferences live in `~/.config/aiapp/prefs.json`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

use crate::ui::i18n::tr;

/// When set, nothing is written to the config directory. The offscreen
/// snapshot harness starts from `Prefs::default()`, so without this guard a
/// headless run would overwrite the user's `prefs.json` (saved hosts, model
/// list) and `chat_store.json` with defaults.
static EPHEMERAL: AtomicBool = AtomicBool::new(false);

pub fn set_ephemeral(ephemeral: bool) {
    EPHEMERAL.store(ephemeral, Ordering::Relaxed);
}

pub fn is_ephemeral() -> bool {
    EPHEMERAL.load(Ordering::Relaxed)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UiMode {
    #[default]
    Normal,
    Developer,
    /// AI 团队模式：普通模式的外壳（对话为主），但每条请求都会先交给项目的
    /// AI 团队成员并行分析，再由主 agent 汇总落地。
    Team,
}

impl UiMode {
    pub fn label(self) -> &'static str {
        match self {
            UiMode::Normal => "AI",
            UiMode::Developer => "CODE",
            UiMode::Team => tr("AI 团队模式", "AI team mode"),
        }
    }

    /// One-line description under the mode name (mode menu / chooser).
    pub fn tagline(self) -> &'static str {
        match self {
            UiMode::Normal => tr("我的应用 · AI 团队 · 应用市场", "My apps · AI team · Marketplace"),
            UiMode::Developer => tr("文件树 · 代码编辑 · 对话", "File tree · editor · chat"),
            UiMode::Team => tr("团队成员并行分析 · 主 agent 汇总", "Team analyses in parallel, lead executes"),
        }
    }

    /// `true` when this interface mode forces team collaboration on: every
    /// conversation in the mode runs the AI team before the lead agent, so the
    /// per-chat 团队协作 switch cannot be turned off.
    pub fn forces_team_collab(self) -> bool {
        matches!(self, UiMode::Team)
    }
}

// 代码页（原开发者模式）不再分 SOLO / IDE 两种视图：文件树 · 代码编辑 · 右侧对话列
// 那一套就是代码页本身，左上角的两段开关与 `prefs.code_view` 一并去掉了。老的
// prefs.json 里还留着 `code_view` 键，`Prefs` 没有 `deny_unknown_fields`，读的时候
// 直接忽略，下次落盘就不会再写回去。

/// UI display language.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    #[default]
    Zh,
    En,
}

impl Language {
    pub const ALL: [Language; 2] = [Language::Zh, Language::En];

    /// Endonym shown in the language picker.
    pub fn native_name(self) -> &'static str {
        match self {
            Language::Zh => "简体中文",
            Language::En => "English",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Language::Zh => tr("简体中文", "Simplified Chinese"),
            Language::En => tr("English", "English"),
        }
    }
}

/// 配色主题：浅色、深色（中性灰）、深蓝色（原先的深色样式）、护眼绿、跟随系统。
///
/// `prefs.json` 里的 `"dark"` 仍是 [`ThemeMode::Dark`]，所以升级后老配置会直接落到
/// 新的灰色深色上，无需迁移；[`ThemeMode::DeepBlue`] 是新增值 `"deep_blue"`；
/// [`ThemeMode::Green`] 是新增值 `"green"`；[`ThemeMode::System`] 是新增值
/// `"system"`。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    #[default]
    Light,
    /// 深色：中性灰，画布比系统深色窗口边框再压深一档。
    Dark,
    /// 深蓝色：原来的深色样式（海蓝底）。
    DeepBlue,
    /// 护眼绿：浅色系的绿纸底（低饱和淡绿画布 + 深绿灰文字），长时间看字不刺眼。
    Green,
    /// 跟随系统：系统浅色用浅色，系统深色用「深色」（中性灰）。
    System,
}

impl ThemeMode {
    pub const ALL: [ThemeMode; 5] = [
        ThemeMode::Light,
        ThemeMode::Dark,
        ThemeMode::DeepBlue,
        ThemeMode::Green,
        ThemeMode::System,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ThemeMode::Light => tr("浅色", "Light"),
            ThemeMode::Dark => tr("深色", "Dark"),
            ThemeMode::DeepBlue => tr("深蓝色", "Deep blue"),
            ThemeMode::Green => tr("护眼绿", "Eye-care green"),
            ThemeMode::System => tr("跟随系统", "Follow system"),
        }
    }

    /// 这个主题本身固定的明暗（两种深色都算暗色，护眼绿是浅色系）。「跟随系统」没有固定明暗，
    /// 这里返回 `false`；要判断实际生效的明暗用 `ui::theme::is_dark()`，它已经
    /// 按系统当前的浅色 / 深色解析过。
    pub fn is_dark(self) -> bool {
        matches!(self, ThemeMode::Dark | ThemeMode::DeepBlue)
    }

    /// 用户选的是不是「跟随系统」。
    pub fn follows_system(self) -> bool {
        matches!(self, ThemeMode::System)
    }
}

/// 团队版下「对话列表 / 应用列表」的显示范围。
///
/// 只在团队版（已登录且当前空间是组织）时有意义：个人版下列表里本来就只有自己的东西。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TeamScope {
    /// 仅当前账号：只列自己发起的对话 / 自己发布的应用。
    #[default]
    Mine,
    /// 指定账号：自己 + `accounts` 里列出的成员账号。
    Picked,
    /// 所有：团队里所有人的内容。
    All,
}

impl TeamScope {
    /// 设置页里两段选项的顺序（三段）。
    pub const ALL: [TeamScope; 3] = [TeamScope::Mine, TeamScope::Picked, TeamScope::All];

    /// 选项上的名字。
    pub fn label(self) -> &'static str {
        match self {
            TeamScope::Mine => crate::ui::i18n::tr("仅当前账号", "This account"),
            TeamScope::Picked => crate::ui::i18n::tr("指定账号", "Selected accounts"),
            TeamScope::All => crate::ui::i18n::tr("所有", "All"),
        }
    }

    /// 这一档要不要展示「指定账号」那一行账号列表。
    pub fn picks_accounts(self) -> bool {
        matches!(self, TeamScope::Picked)
    }
}

/// 快捷运行：Node / Vue 项目用哪个包管理器。检测时只产出这一种命令（不按 lockfile 猜，
/// 一个目标只显示一条），用户在设置「终端与代码编辑」里切换。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum NodePackageManager {
    /// 默认：`npm` 随 Node 一起装，任何机器上都能跑。
    #[default]
    Npm,
    Pnpm,
}

impl NodePackageManager {
    /// 面板里的切换顺序。
    pub const ALL: [NodePackageManager; 2] = [NodePackageManager::Npm, NodePackageManager::Pnpm];

    pub fn label(self) -> &'static str {
        match self {
            NodePackageManager::Npm => "npm",
            NodePackageManager::Pnpm => "pnpm",
        }
    }

    /// 跑 `package.json` 里的脚本：`npm run dev` / `pnpm dev`。
    pub fn run_command(self, script: &str) -> String {
        match self {
            NodePackageManager::Npm => format!("npm run {script}"),
            NodePackageManager::Pnpm => format!("pnpm {script}"),
        }
    }

    /// 装依赖的命令：`npm install` / `pnpm install`（缺 `node_modules` 时行内的「安装」）。
    pub fn install_command(self) -> &'static str {
        match self {
            NodePackageManager::Npm => "npm install",
            NodePackageManager::Pnpm => "pnpm install",
        }
    }
}

/// 快捷运行：Rust 目标用哪个构建配置。列表里 Cargo 目标只出一条（`cargo run`），
/// 面板左上角的下拉选这里，点运行时才按它拼成 `cargo run` / `cargo run --release`。
/// 所以切换它不用重扫目标（目标 id 里不含 release）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CargoProfile {
    /// 默认：debug 构建，编译快。
    #[default]
    Dev,
    Release,
}

impl CargoProfile {
    /// 下拉里的选项顺序。
    pub const ALL: [CargoProfile; 2] = [CargoProfile::Dev, CargoProfile::Release];

    pub fn label(self) -> &'static str {
        match self {
            CargoProfile::Dev => "dev",
            CargoProfile::Release => "release",
        }
    }

    /// 跑 Cargo 目标的命令：`cargo run` / `cargo run --release`。
    pub fn cargo_run_command(self) -> &'static str {
        match self {
            CargoProfile::Dev => "cargo run",
            CargoProfile::Release => "cargo run --release",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AuthMethod {
    #[default]
    Key,
    Password,
    Agent,
}

impl AuthMethod {
    pub fn label(self) -> &'static str {
        match self {
            AuthMethod::Key => tr("SSH 密钥", "SSH key"),
            AuthMethod::Password => tr("密码", "Password"),
            AuthMethod::Agent => tr("ssh-agent", "ssh-agent"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HostConfig {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub remote_dir: String,
    pub auth: AuthMethod,
    pub key_path: String,
    /// Detected system description from the last successful connection test.
    pub last_system: Option<String>,
}

impl Default for HostConfig {
    fn default() -> Self {
        Self {
            name: String::new(),
            host: String::new(),
            port: 22,
            user: String::new(),
            remote_dir: String::new(),
            auth: AuthMethod::Key,
            key_path: "~/.ssh/id_ed25519".to_string(),
            last_system: None,
        }
    }
}

impl HostConfig {
    pub fn endpoint(&self) -> String {
        if self.user.is_empty() {
            self.host.clone()
        } else {
            format!("{}@{}", self.user, self.host)
        }
    }

    pub fn summary(&self) -> String {
        let target = if self.port == 22 {
            format!("{}@{}", self.user, self.host)
        } else {
            format!("{}@{}:{}", self.user, self.host, self.port)
        };
        match &self.last_system {
            Some(sys) if !sys.is_empty() => format!("{target} · {sys}"),
            _ => target,
        }
    }

    /// Split what was typed in the address field into the bare address.
    ///
    /// The connection form has one way to describe a host: an address field
    /// plus a port field. This only keeps pasted forms (`ssh://user@host:2222`,
    /// `host:2222`) from leaking into the `ssh` hostname argument; the port it
    /// reports is `None` when the text carried no port of its own.
    pub fn split_address(raw: &str) -> (String, Option<u16>) {
        let mut text = raw.trim();
        for prefix in ["ssh://", "sftp://", "scp://", "git+ssh://"] {
            if let Some(rest) = text.strip_prefix(prefix) {
                text = rest;
                break;
            }
        }
        // Drop a trailing path or query (`ssh://host:2222/`).
        if let Some((head, _)) = text.split_once('/') {
            text = head;
        }
        if let Some((_, rest)) = text.rsplit_once('@') {
            text = rest;
        }
        if let Some(rest) = text.strip_prefix('[') {
            // Bracketed IPv6 literal: `[::1]` or `[::1]:2222`.
            if let Some((addr, tail)) = rest.split_once(']') {
                let port = tail
                    .strip_prefix(':')
                    .and_then(|p| Self::parse_port(p));
                return (format!("[{addr}]"), port);
            }
            return (text.to_string(), None);
        }
        match text.rsplit_once(':') {
            Some((host, port)) if !host.is_empty() && !host.contains(':') => {
                match Self::parse_port(port) {
                    Some(port) => (host.trim().to_string(), Some(port)),
                    None => (text.trim().to_string(), None),
                }
            }
            _ => (text.trim().to_string(), None),
        }
    }

    /// Parse the dedicated port field; empty or out-of-range input is `None`.
    pub fn parse_port(raw: &str) -> Option<u16> {
        raw.trim().parse::<u16>().ok().filter(|port| *port > 0)
    }
}

/// Reasoning effort preset for a model configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningEffort {
    Off,
    Low,
    #[default]
    Medium,
    High,
}

impl ReasoningEffort {
    pub const ALL: [ReasoningEffort; 4] = [
        ReasoningEffort::Off,
        ReasoningEffort::Low,
        ReasoningEffort::Medium,
        ReasoningEffort::High,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ReasoningEffort::Off => tr("关闭", "Off"),
            ReasoningEffort::Low => tr("低", "Low"),
            ReasoningEffort::Medium => tr("中", "Medium"),
            ReasoningEffort::High => tr("高", "High"),
        }
    }

    pub fn desc(self) -> &'static str {
        match self {
            ReasoningEffort::Off => tr("直接输出，不启用额外思考", "Answer directly without extra reasoning"),
            ReasoningEffort::Low => tr("快速思考，适合简单改动", "Fast reasoning for small changes"),
            ReasoningEffort::Medium => tr("平衡速度与质量", "Balanced speed and quality"),
            ReasoningEffort::High => tr("深度思考，适合复杂任务", "Deep reasoning for complex tasks"),
        }
    }
}

/// Common context window sizes offered in the model editor.
pub const CONTEXT_PRESETS: [u64; 5] = [64_000, 128_000, 200_000, 512_000, 1_000_000];

/// A locally stored OpenAI-compatible model provider configuration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelConfig {
    pub id: String,
    pub name: String,
    pub provider: String,
    pub base_url: String,
    /// Runtime-only: hydrated from the system keychain / credentials store on
    /// startup. Never serialized back into `prefs.json`.
    #[serde(default, skip_serializing)]
    pub api_key: String,
    pub model: String,
    /// 同一个配置（同一个地址 + API Key）下额外开启的模型：设置里「获取模型列表」
    /// 之后可以勾多个，对话的模型下拉会把它们逐个列出来。`model` 是这个配置的
    /// 主模型（默认模型），永远可选，所以不进这里；老配置没有这个字段时按空处理，
    /// 可选的模型就只有 `model` 本身。
    #[serde(default)]
    pub enabled_models: Vec<String>,
    /// Context window size in tokens.
    pub context_size: u64,
    pub reasoning_effort: ReasoningEffort,
    /// Whether the model accepts image inputs.
    pub vision: bool,
}

impl Default for ModelConfig {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: tr("新模型", "New model").to_string(),
            provider: tr("OpenAI 兼容", "OpenAI compatible").to_string(),
            base_url: "https://api.deepseek.com/v1".to_string(),
            api_key: String::new(),
            model: String::new(),
            enabled_models: Vec::new(),
            context_size: 128_000,
            reasoning_effort: ReasoningEffort::Medium,
            vision: false,
        }
    }
}

impl ModelConfig {
    pub fn has_key(&self) -> bool {
        !self.api_key.trim().is_empty()
    }

    pub fn masked_key(&self) -> String {
        let key = self.api_key.trim();
        if key.is_empty() {
            tr("未配置", "Not configured").to_string()
        } else if key.chars().count() <= 8 {
            tr("已配置", "Configured").to_string()
        } else {
            let head: String = key.chars().take(4).collect();
            let tail: String = key
                .chars()
                .rev()
                .take(4)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            format!("{head}…{tail}")
        }
    }

    /// 这个配置下可以选择的模型（去重、去空白）：主模型 `model` 排第一，后面跟上
    /// 同一个地址下额外开启的模型。没有主模型名的配置只列出开启的那些。
    pub fn selectable_models(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for name in std::iter::once(self.model.as_str())
            .chain(self.enabled_models.iter().map(String::as_str))
        {
            let name = name.trim();
            if name.is_empty() || out.iter().any(|existing| existing == name) {
                continue;
            }
            out.push(name.to_string());
        }
        out
    }

    /// 这个模型在这个配置下是否可选（主模型永远算开启）。
    pub fn model_enabled(&self, name: &str) -> bool {
        let name = name.trim();
        if name.is_empty() {
            return false;
        }
        self.model.trim() == name
            || self.enabled_models.iter().any(|model| model.trim() == name)
    }

    /// 勾 / 取消勾一个模型（同一个地址下可以开多个）。主模型不能这样取消——它是这个
    /// 配置的默认模型，要换默认就先改「模型」那个输入框。返回是否有变化。
    pub fn set_model_enabled(&mut self, name: &str, on: bool) -> bool {
        let name = name.trim();
        if name.is_empty() || self.model.trim() == name {
            return false;
        }
        let listed = self.enabled_models.iter().any(|model| model.trim() == name);
        if on {
            if listed {
                return false;
            }
            self.enabled_models.push(name.to_string());
            true
        } else {
            if !listed {
                return false;
            }
            self.enabled_models.retain(|model| model.trim() != name);
            true
        }
    }
}

fn default_models() -> Vec<ModelConfig> {
    vec![ModelConfig {
        id: "deepseek".to_string(),
        name: "DeepSeek".to_string(),
        provider: "DeepSeek".to_string(),
        base_url: "https://api.deepseek.com/v1".to_string(),
        api_key: String::new(),
        model: "deepseek-chat".to_string(),
        enabled_models: Vec::new(),
        context_size: 128_000,
        reasoning_effort: ReasoningEffort::Medium,
        vision: false,
    }]
}

fn default_active_model() -> Option<String> {
    Some("deepseek".to_string())
}

/// 初始引导的完成标记：老数据里缺这个字段时按「已经走完」处理——已经在用的
/// 用户不会再被引导拦一次，只有新装（`Prefs::default()`）才是 `false`。
fn default_onboarding_done() -> bool {
    true
}

/// 布尔开关的老数据默认值：缺字段按「开着」处理（版本更新的自动检查用）。
fn default_true() -> bool {
    true
}

/// 对话输入框最小行数（拖输入框上边缘的把手的可调区间）。
pub const COMPOSER_ROWS_MIN: usize = 1;
pub const COMPOSER_ROWS_MAX: usize = 30;

pub fn default_composer_rows() -> f32 {
    COMPOSER_ROWS_MIN as f32
}

/// 对话字号（px）：默认值与设置界面里的可调区间。默认 12 就是对话正文一直用的
/// 字号，改它只缩放对话正文（markdown 块、用户气泡、思考面板、输入框），界面上的
/// 标签 / 按钮 / 状态栏保持原样。
pub const CHAT_FONT_SIZE_DEFAULT: f32 = 12.0;
pub const CHAT_FONT_SIZE_MIN: f32 = 10.0;
pub const CHAT_FONT_SIZE_MAX: f32 = 20.0;

/// 把任意字号钳回可选区间；非数字（NaN / Infinity）落回默认值——渲染时拿它算尺寸，
/// 不能让一个坏值算出 NaN 的字体大小。`Prefs::chat_font_size_clamped` 与
/// [`crate::ui::set_chat_font_size`] 共用这一份规则。
pub fn clamp_chat_font_size(size: f32) -> f32 {
    if !size.is_finite() {
        return CHAT_FONT_SIZE_DEFAULT;
    }
    size.clamp(CHAT_FONT_SIZE_MIN, CHAT_FONT_SIZE_MAX)
}

/// 聊天列表每个项目最多保留的对话条数：默认值与设置界面里的可调区间。
/// 超过这个条数时更早的对话会被丢弃（项目和工作目录里的文件不受影响）。
pub const CHAT_HISTORY_LIMIT_DEFAULT: usize = 50;
pub const CHAT_HISTORY_LIMIT_MIN: usize = 5;
pub const CHAT_HISTORY_LIMIT_MAX: usize = 500;

/// 一个已连接的外部服务（连接器）连到了哪：连接器 id + 目标（地址 / 群 / 实例）。
///
/// 凭据（Webhook / Token / App Secret）不进 `prefs.json`，走 `core::credentials`
/// 按 [`crate::core::credentials::connector_account`] 存。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ConnectorLink {
    pub id: String,
    pub target: String,
}

/// 智能体标识色的可选色板（「设置 → 智能体」里的标识色圆点）。
pub const AGENT_HUES: [u32; 6] = [
    0x2563EB, 0x10B981, 0x7C3AED, 0xF59E0B, 0xEF4444, 0x64748B,
];

/// 一个常用外部 CLI 智能体的预设：设置 → 智能体 页顶部「常用外部智能体」那一排。
///
/// 预设不进 `prefs.json`，只是「添加」时用的模板：选一个就把参数填好的 CLI 档案写进
/// `prefs.agents`，之后它就是一份普通的档案，名字、参数、工作目录都可以继续改。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AgentPreset {
    /// 预设的稳定标识。
    pub id: &'static str,
    /// 档案的默认名字（产品名，不翻译）。
    pub name: &'static str,
    /// 档案的默认标识色（[`AGENT_HUES`] 里的色值）。
    pub hue: u32,
    /// 简介（中文 / 英文）。
    desc: (&'static str, &'static str),
    /// 可执行文件名：在 PATH 里找的就是它。
    pub program: &'static str,
    /// 参数行；写 `{prompt}` 时替换成这条消息（见 [`crate::agent::cli`]）。
    pub args: &'static str,
    /// 本机没找到可执行文件时给的安装命令提示（中文 / 英文）。
    install: (&'static str, &'static str),
}

/// 内置的常用外部 CLI 预设（顺序就是设置页里的展示顺序）。
pub const AGENT_PRESETS: [AgentPreset; 6] = [
    AgentPreset {
        id: "codex",
        name: "Codex",
        hue: 0x2563EB,
        desc: (
            "OpenAI 官方编码智能体，擅长重构、修 bug 与补测试",
            "OpenAI's coding agent: refactors, bug fixes and tests",
        ),
        program: "codex",
        // codex 0.1xx 之后删掉了 `--full-auto`（新版直接以退出码 2 报
        // 「unexpected argument '--full-auto'」），换成等价的沙箱开关；
        // `exec` 还要求工作区在 git 仓库里（否则退出码 1 报
        // 「Not inside a trusted directory」），补上 `--skip-git-repo-check`。
        args: "exec --skip-git-repo-check -s workspace-write {prompt}",
        install: (
            "npm i -g @openai/codex",
            "npm i -g @openai/codex",
        ),
    },
    AgentPreset {
        id: "claude-code",
        name: "Claude Code",
        hue: 0xF59E0B,
        desc: (
            "Anthropic 的命令行编码智能体，能读改整个仓库",
            "Anthropic's command-line coding agent for whole repos",
        ),
        program: "claude",
        args: "-p {prompt}",
        install: (
            "npm i -g @anthropic-ai/claude-code",
            "npm i -g @anthropic-ai/claude-code",
        ),
    },
    AgentPreset {
        id: "gemini-cli",
        name: "Gemini CLI",
        hue: 0x7C3AED,
        desc: (
            "Google 的命令行智能体，自带大上下文与联网检索",
            "Google's command-line agent with a large context window",
        ),
        program: "gemini",
        args: "-p {prompt}",
        install: (
            "npm i -g @google/gemini-cli",
            "npm i -g @google/gemini-cli",
        ),
    },
    AgentPreset {
        id: "cursor-cli",
        name: "Cursor CLI",
        hue: 0x64748B,
        desc: (
            "Cursor 的命令行智能体，终端里直接用它的编辑能力",
            "Cursor's command-line agent, its editing in the terminal",
        ),
        program: "cursor-agent",
        args: "-p {prompt} --force",
        install: (
            "curl https://cursor.com/install -fsS | bash",
            "curl https://cursor.com/install -fsS | bash",
        ),
    },
    AgentPreset {
        id: "aider",
        name: "Aider",
        hue: 0x10B981,
        desc: (
            "开源终端编码助手，擅长按文件改代码并提交",
            "Open-source terminal coding assistant that edits files and commits",
        ),
        program: "aider",
        args: "--message {prompt} --yes",
        install: (
            "python3 -m pip install aider-chat",
            "python3 -m pip install aider-chat",
        ),
    },
    AgentPreset {
        id: "qwen-code",
        name: "Qwen Code",
        hue: 0xEF4444,
        desc: (
            "通义千问的命令行编码智能体",
            "Qwen's command-line coding agent",
        ),
        program: "qwen",
        args: "-p {prompt}",
        install: (
            "npm i -g @qwen-code/qwen-code",
            "npm i -g @qwen-code/qwen-code",
        ),
    },
];

impl AgentPreset {
    pub fn desc(self) -> &'static str {
        crate::ui::i18n::tr(self.desc.0, self.desc.1)
    }

    /// 本机找不到可执行文件时显示的安装命令提示。
    pub fn install_hint(self) -> &'static str {
        crate::ui::i18n::tr(self.install.0, self.install.1)
    }

    /// 按这个预设拼出一份新的外部 CLI 档案（`id` 由调用方用
    /// [`Prefs::fresh_agent_id`] 起）。
    pub fn profile(self, id: String) -> AgentProfile {
        AgentProfile {
            id,
            name: self.name.to_string(),
            hue: self.hue,
            desc: self.desc().to_string(),
            kind: AgentKind::Cli,
            cli: CliConfig {
                program: self.program.to_string(),
                args: self.args.to_string(),
                ..CliConfig::default()
            },
            ..AgentProfile::default()
        }
    }

    /// 这份档案是不是就是这个预设加进来的：按运行方式与可执行文件对上
    /// （用户改了可执行文件就不算，可以再按预设添加一份）。
    pub fn matches(self, agent: &AgentProfile) -> bool {
        agent.kind == AgentKind::Cli && agent.program() == self.program
    }
}

/// 智能体怎么跑：内置的模型循环，或本机的一个外部 CLI（Codex、Claude Code…）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AgentKind {
    #[default]
    Model,
    Cli,
}

impl AgentKind {
    pub fn label(self) -> &'static str {
        crate::ui::i18n::tr("内置模型", "Built-in model")
    }
}

/// 外部 CLI 智能体的运行参数。客户端只负责把消息递进去、把输出显示出来，命令行
/// 自己管自己的工具与权限。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CliConfig {
    /// 可执行文件名或绝对路径（如 `codex` / `/opt/homebrew/bin/claude`）。
    pub program: String,
    /// 一整行参数文本（按 shell 规则拆分成参数）；写 `{prompt}` 时替换成这条消息，
    /// 不写就把消息正文从 stdin 传进去。
    pub args: String,
    /// 工作目录：留空 = 当前项目根目录；否则 `~` 会展开。
    pub workdir: String,
    /// 额外环境变量，每项 `KEY=VALUE`。
    pub env: Vec<String>,
    /// 单条消息的超时（秒），超时后结束子进程。
    pub timeout_secs: u64,
    /// 多轮续跑：把这条对话最近几轮的记录一起发给它，CLI 不用重开会话也能接上上下文。
    #[serde(alias = "resume_session")]
    pub remember_session: bool,
}

impl Default for CliConfig {
    fn default() -> Self {
        Self {
            program: String::new(),
            args: String::new(),
            workdir: String::new(),
            env: Vec::new(),
            timeout_secs: 600,
            remember_session: true,
        }
    }
}

/// 一个智能体档案：对话里可选的「谁在干活」。
///
/// * `AgentKind::Model`：内置模型循环，可自定义系统提示、可用工具、默认模型、默认
///   权限、技能（不填 = 跟随内置的通用助手）。
/// * `AgentKind::Cli`：本机外部 CLI，每条消息交给命令行进程执行（见 [`CliConfig`]）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentProfile {
    pub id: String,
    pub name: String,
    /// 标识色（[`AGENT_HUES`] 里的色值）。
    pub hue: u32,
    pub desc: String,
    pub kind: AgentKind,
    /// 追加在内置系统提示之后的说明（模型型智能体的「系统提示」；CLI 型是「附加说明」）。
    pub prompt: String,
    /// 工具白名单：`tools_explicit` 为 `true` 时只用 `tools` 里列出来的工具；
    /// 为 `false`（或 `tools` 为空）＝跟随默认工具集。
    pub tools_explicit: bool,
    pub tools: Vec<String>,
    /// 默认模型配置 id（`Prefs::models` 里的 id）；`None` = 不指定。
    pub model_id: Option<String>,
    /// 默认模型名（那份配置下的某个模型）；空 = 用主模型。
    pub model_name: Option<String>,
    /// 默认权限；`None` = 不指定（对话自己选）。
    pub permission: Option<crate::chat::PermissionMode>,
    /// 挂上的技能 id；`skills_explicit` 为 `true` 时按它来。
    pub skills: Vec<String>,
    pub skills_explicit: bool,
    pub cli: CliConfig,
}

impl Default for AgentProfile {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: tr("新智能体", "New agent").to_string(),
            hue: AGENT_HUES[0],
            desc: String::new(),
            kind: AgentKind::Model,
            prompt: String::new(),
            tools_explicit: false,
            tools: Vec::new(),
            model_id: None,
            model_name: None,
            permission: None,
            skills: Vec::new(),
            skills_explicit: false,
            cli: CliConfig::default(),
        }
    }
}

impl AgentProfile {
    /// 可执行文件（去掉首尾空白）——CLI 型智能体的检测 / 运行都按它来。
    pub fn program(&self) -> &str {
        self.cli.program.trim()
    }

    /// 对话里显示的名字：档案没填名字（或只有空白）时退回内置通用助手的叫法，
    /// 对话里的消息抬头与协作下拉都按它署智能体的名。
    pub fn display_name(&self) -> String {
        let name = self.name.trim();
        if name.is_empty() {
            tr("通用助手", "Assistant").to_string()
        } else {
            name.to_string()
        }
    }

    /// 头像首字：名称里第一个非空白字符（设置页的智能体列表、对话的协作下拉与
    /// 消息头像同一套）。
    pub fn initial(&self) -> String {
        self.display_name()
            .chars()
            .find(|ch| !ch.is_whitespace())
            .map(|ch| ch.to_string())
            .unwrap_or_else(|| "?".to_string())
    }

    /// 这个智能体能不能真的跑起来：模型型＝选了模型（或跟随全局当前模型）；CLI 型＝
    /// 填了可执行文件。
    pub fn runnable(&self, prefs: &Prefs) -> bool {
        match self.kind {
            AgentKind::Cli => !self.program().is_empty(),
            AgentKind::Model => match self.model_id.as_deref() {
                Some(id) => prefs
                    .models
                    .iter()
                    .find(|m| m.id == id)
                    .is_some_and(|config| !config.model.trim().is_empty()),
                None => true,
            },
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub mode: UiMode,
    pub language: Language,
    pub theme: ThemeMode,
    pub git_author_name: String,
    pub git_author_email: String,
    pub default_branch: String,
    pub check_secrets: bool,
    pub pull_rebase: bool,
    /// 本应用自己改过的文件（AI 写文件、编辑器保存）自动加入暂存区（`git add`），
    /// 本地与远程工作区都生效：Git 面板里直接就能提交，不用先点「暂存」。
    pub auto_stage_ai: bool,
    pub auto_save: bool,
    pub code_font_size: f32,
    /// 对话界面的字号（px）：正文（markdown 块、用户气泡、思考面板、输入框）都按它
    /// 排。老数据缺字段 = [`CHAT_FONT_SIZE_DEFAULT`]。
    pub chat_font_size: f32,
    pub terminal_line_height: f32,
    /// 开发者模式左侧栏（聊天列表 / 文件树）宽度，可拖动调整。
    pub dev_sidebar_width: f32,
    /// 普通模式左侧导航栏宽度，可拖动调整。
    pub normal_sidebar_width: f32,
    /// 工作台右侧 AI 对话面板宽度，可拖动调整（只记「当前对话」那一栏）。
    pub ai_panel_width: f32,
    /// 代码页右侧对话区里「对话列表」那一栏的宽度，可拖动调整。
    pub ide_chat_list_width: f32,
    /// 内容区右侧的浏览器（预览）面板宽度，可拖动调整。
    pub browser_width: f32,
    /// 对话页右侧「文件预览」面板宽度，可拖动调整。
    pub preview_panel_width: f32,
    /// 预览面板的摆放形态：`false` = 附着（主窗右侧停靠栏），`true` = 独立窗口。
    /// 在面板的 tab strip 上切换时立刻写回，下次打开预览按它来。
    pub preview_detached: bool,
    /// 独立预览窗口的宽 / 高（首次 `980×720`，关闭时写回）。位置不记：每次按主窗
    /// 居中弹，避免拔掉外接屏后窗口跑到屏幕外。
    pub preview_window_w: f32,
    pub preview_window_h: f32,
    /// 主窗口宽 / 高：拖窗口改大小后写回，重启按这个尺寸开窗（首次 1320×860，
    /// 下限是窗口最小尺寸 1040×680）。
    pub window_w: f32,
    pub window_h: f32,
    /// 主窗口左上角：拖窗口改位置后写回，重启按这个位置开窗。`None` = 还没记过，
    /// 开窗用默认的 (70, 50)。坐标相对窗口所在的那块屏幕（x 向右、y 向下），与
    /// `Window::bounds().origin` 一致。
    pub window_x: Option<f32>,
    pub window_y: Option<f32>,
    /// 主窗口所在屏幕的标识（显示器 uuid）：重启时那块屏还在就开回它上面，
    /// 拔掉了就落回主屏。
    pub window_display: Option<String>,
    /// 退出时主窗口是不是最大化 / 占满整屏：是的话重启按最大化打开，`window_x/y/w/h`
    /// 留的是取消最大化后还原回来的位置与尺寸（最大化时窗口占满屏幕，那不是它自己的
    /// 位置，不能当成普通位置记）。
    pub window_maximized: bool,
    pub shell: String,
    pub show_indent: bool,
    /// 语言服务（LSP）：在详情面板里被关掉的 server（按 id）。默认全开——进代码页
    /// 时只拉起没被关掉的那几门，回 AI 页全部停掉。
    pub lsp_disabled: Vec<String>,
    /// 语言服务（LSP）：进入代码页时自动启动开着的那几门，回 AI 页全部停止。
    /// 默认开；关掉后进代码页不自动起，得在详情面板里点开关 / 「全部重启」手动起。
    pub lsp_auto_start: bool,
    /// 轻量模式：不启动任何语言服务，并暂停 Git / 文件树的后台自动刷新与可运行目标
    /// 的自动扫描（都改成手动刷新）。默认关。
    pub light_mode: bool,
    /// 调试模式：开启后预览面板工具栏与界面顶栏都显示「选择元素」按钮（点一下把
    /// 元素发给对话）。与构建类型无关——正式版里打开它按钮也会出现。默认关。
    pub debug_mode: bool,
    pub last_workspace: Option<String>,
    pub hosts: Vec<HostConfig>,
    #[serde(default = "default_models")]
    pub models: Vec<ModelConfig>,
    #[serde(default = "default_active_model")]
    pub active_model: Option<String>,
    /// 模型请求闸门：同时在飞（在途）的请求上限。
    pub rate_limit_max_concurrency: usize,
    /// 模型请求闸门：两次请求发起之间的最小间隔（毫秒）。
    pub rate_limit_min_gap_ms: u64,
    /// 模型请求闸门：收到 429 且服务端没给 `Retry-After` 时的默认冷却（秒）。
    pub rate_limit_cooldown_secs: u64,
    /// 聊天列表每个项目保留的对话条数：超过后更早的对话会被丢弃。
    pub chat_history_limit: usize,
    /// 任务（一个对话回合）结束时播放提示音。
    pub task_done_sound: bool,
    /// 任务（一个对话回合）结束时发系统通知。
    pub task_done_notification: bool,
    /// 快捷运行：Node / Vue 项目用 npm 还是 pnpm（只显示这一种命令）。面板底部的切换写这里。
    pub run_node_package_manager: NodePackageManager,
    /// 快捷运行：Rust 目标用 dev 还是 release 构建。面板左上角的下拉写这里。
    pub run_cargo_profile: CargoProfile,
    /// 对话输入框的最小行数：拖输入框上边缘的把手改它（[`COMPOSER_ROWS_MIN`]..=
    /// [`COMPOSER_ROWS_MAX`]），内容变多时输入框仍会自动长高。写回 prefs.json，重启后
    /// 还是这个高度。
    pub chat_composer_rows: f32,
    /// 已连接的外部服务（连接器）：连接器 id + 连到的目标。老数据缺字段 = 一个都没连。
    pub connector_links: Vec<ConnectorLink>,
    /// 自定义智能体档案（设置 → 智能体）：内置的通用助手不在这个列表里（由
    /// [`crate::app::builtin_agent`] 给），老数据缺字段 = 一个自定义档案都没有。
    #[serde(default)]
    pub agents: Vec<AgentProfile>,
    /// 最近打开的文件（完整路径，新的在前，最多 [`MAX_RECENT_FILES`] 条）。菜单「最近打开」
    /// 读的就是这份列表；老数据缺字段 = 一条都没有。
    #[serde(default)]
    pub recent_files: Vec<String>,
    /// 「始终拒绝高危命令」：权限确认卡片上选过「拒绝 · 始终」后置上，之后所有对话里
    /// 自动编辑模式下本该弹卡片的高危命令直接拒绝、不再询问。把某个对话的权限切到
    /// 「完全访问」或重新选「始终允许 · 始终」时清掉。老数据缺字段按 `false` 处理。
    #[serde(default)]
    pub deny_high_risk_commands: bool,
    /// 团队登录模式的组织服务地址（团队版服务端，如 `https://team.example.com`）。
    ///
    /// 配了它、并且启动时检测到服务连通，客户端才显示登录入口；没配 / 留空 / 连不上
    /// 都按个人版启动（见 [`Prefs::team_org_url_effective`] 与 `crate::app::team_login`）。
    /// 老数据缺字段 = 没配 = 个人版。
    #[serde(default)]
    pub team_org_url: Option<String>,
    /// 团队版 › 显示范围：对话列表看谁的对话。老数据缺字段 = 仅当前账号。
    #[serde(default)]
    pub team_chat_scope: TeamScope,
    /// `TeamScope::Picked` 时列出的账号（`/api/market` 的应用 owner id）。
    #[serde(default)]
    pub team_chat_accounts: Vec<String>,
    /// 团队版 › 显示范围：应用列表看谁的应用。老数据缺字段 = 仅当前账号。
    #[serde(default)]
    pub team_app_scope: TeamScope,
    /// `TeamScope::Picked` 时列出的账号（`/api/market` 的应用 owner id）。
    #[serde(default)]
    pub team_app_accounts: Vec<String>,
    /// 应用 › 市场的「来源」选择：`auto`（默认）/ `org` / `cnb` / `github`。
    /// 认不出来的值按 `auto` 处理（[`crate::core::market::MarketSource::parse`]）。
    #[serde(default)]
    pub market_source: String,
    /// 初始引导（第一次打开客户端的两步问卷）是否已经走完 / 跳过。老数据缺字段
    /// 按 `true` 处理，见 [`default_onboarding_done`]。
    #[serde(default = "default_onboarding_done")]
    pub onboarding_done: bool,
    /// 初始引导第一步选的职业（用户群分布）。`None` = 没选就跳过了。
    #[serde(default)]
    pub profession: Option<crate::core::onboarding::Profession>,
    /// 初始引导第二步勾的快捷内容 key（`skill:…` / `tpl:…` / `tool:…`，见
    /// [`crate::core::onboarding`]）。首页「从模板开始」按它把勾过的模板排前面。
    #[serde(default)]
    pub onboarding_picks: Vec<String>,
    /// 版本更新从哪个源下安装包：自动（国内 CNB / 国外 GitHub）/ GitHub / CNB。
    /// 老数据缺字段 = 自动。
    #[serde(default)]
    pub update_source: crate::core::update::UpdateSource,
    /// 版本更新看哪个通道：稳定版只认正式标签，预发布连 -alpha/-beta/-rc/-dev 一起看。
    #[serde(default)]
    pub update_channel: crate::core::update::UpdateChannel,
    /// 启动后自动检查一次更新（之后每 6 小时一次）。默认开。
    #[serde(default = "default_true")]
    pub update_auto_check: bool,
}

/// 「最近打开」最多记几条：菜单里再多就翻不动了。
pub const MAX_RECENT_FILES: usize = 8;

/// 团队版「显示范围」的统一判定：`viewer` 自己永远算在里面。
///
/// `owner` 为空（数据没带账号）时只按 `TeamScope::All` 放行——「仅当前账号」「指定账号」
/// 都不知道是谁的东西，不显示。
pub(crate) fn team_scope_allows(
    scope: TeamScope,
    accounts: &[String],
    viewer: &str,
    owner: &str,
) -> bool {
    let viewer = viewer.trim();
    let owner = owner.trim();
    if !viewer.is_empty() && owner == viewer {
        return true;
    }
    match scope {
        TeamScope::Mine => false,
        TeamScope::Picked => {
            !owner.is_empty() && accounts.iter().any(|account| account.trim() == owner)
        }
        TeamScope::All => true,
    }
}

/// 记一条最近打开的文件：新的排最前、同一路径去重、超过上限从末尾裁掉。
/// 返回 `true` 表示列表真的变了（调用方据此决定要不要落盘）。
pub fn note_recent_file(recent: &mut Vec<String>, path: &str) -> bool {
    let path = path.trim();
    if path.is_empty() {
        return false;
    }
    let before = recent.clone();
    recent.retain(|item| item != path);
    recent.insert(0, path.to_string());
    recent.truncate(MAX_RECENT_FILES);
    *recent != before
}

impl Default for Prefs {
    fn default() -> Self {
        let user = std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .unwrap_or_else(|_| "developer".to_string());
        Self {
            mode: UiMode::Normal,
            language: Language::default(),
            theme: ThemeMode::default(),
            git_author_name: user.clone(),
            git_author_email: format!("{user}@localhost"),
            default_branch: "main".to_string(),
            check_secrets: true,
            pull_rebase: true,
            auto_stage_ai: true,
            auto_save: true,
            code_font_size: 13.0,
            chat_font_size: CHAT_FONT_SIZE_DEFAULT,
            terminal_line_height: 1.5,
            dev_sidebar_width: 288.0,
            normal_sidebar_width: 236.0,
            ai_panel_width: 292.0,
            ide_chat_list_width: 216.0,
            browser_width: 380.0,
            preview_panel_width: 420.0,
            preview_detached: false,
            preview_window_w: 980.0,
            preview_window_h: 720.0,
            window_w: 1320.0,
            window_h: 860.0,
            window_x: None,
            window_y: None,
            window_display: None,
            window_maximized: false,
            shell: "跟随系统".to_string(),
            show_indent: true,
            lsp_disabled: Vec::new(),
            lsp_auto_start: true,
            light_mode: false,
            debug_mode: false,
            last_workspace: None,
            hosts: Vec::new(),
            models: default_models(),
            active_model: default_active_model(),
            rate_limit_max_concurrency: crate::model::rate_limit::DEFAULT_MAX_CONCURRENCY,
            rate_limit_min_gap_ms: crate::model::rate_limit::DEFAULT_MIN_GAP_MS,
            rate_limit_cooldown_secs: crate::model::rate_limit::DEFAULT_COOLDOWN_SECS,
            chat_history_limit: CHAT_HISTORY_LIMIT_DEFAULT,
            task_done_sound: true,
            task_done_notification: true,
            run_node_package_manager: NodePackageManager::default(),
            run_cargo_profile: CargoProfile::default(),
            chat_composer_rows: default_composer_rows(),
            connector_links: Vec::new(),
            agents: Vec::new(),
            recent_files: Vec::new(),
            deny_high_risk_commands: false,
            team_org_url: None,
            team_chat_scope: TeamScope::default(),
            team_chat_accounts: Vec::new(),
            team_app_scope: TeamScope::default(),
            team_app_accounts: Vec::new(),
            market_source: String::new(),
            onboarding_done: false,
            profession: None,
            onboarding_picks: Vec::new(),
            update_source: crate::core::update::UpdateSource::default(),
            update_channel: crate::core::update::UpdateChannel::default(),
            update_auto_check: true,
        }
    }
}

impl Prefs {
    /// 生效的组织服务地址：去掉首尾空白与末尾的斜杠，空串按「没配」处理（`None`）。
    ///
    /// 这个函数只做清洗，不校验合法性：地址写错（少了 `https://`、指到了别的服务……）
    /// 由启动时的连通检测报出来，界面显示「组织服务未连通」而不是悄悄当个人版。
    pub fn team_org_url_effective(&self) -> Option<String> {
        let raw = self.team_org_url.as_deref()?.trim();
        let cleaned = raw.trim_end_matches('/');
        (!cleaned.is_empty()).then(|| cleaned.to_string())
    }

    /// 应用列表的显示范围里，`owner` 发布的应用要不要显示（`viewer` = 当前登录账号）。
    pub fn team_app_scope_allows(&self, viewer: &str, owner: &str) -> bool {
        team_scope_allows(self.team_app_scope, &self.team_app_accounts, viewer, owner)
    }

    /// 对话列表的显示范围里，`owner` 发起的对话要不要显示。
    pub fn team_chat_scope_allows(&self, viewer: &str, owner: &str) -> bool {
        team_scope_allows(self.team_chat_scope, &self.team_chat_accounts, viewer, owner)
    }

    /// 这个连接器连到了哪（没连上是 `None`）。
    pub fn connector_link(&self, id: &str) -> Option<&ConnectorLink> {
        self.connector_links.iter().find(|link| link.id == id)
    }

    /// 这个连接器是不是已经在本机连上了。
    pub fn connector_connected(&self, id: &str) -> bool {
        self.connector_link(id).is_some()
    }

    /// 连上一个外部服务：目标与凭据都要填，凭据写进凭据库，目标写进 `prefs.json`。
    ///
    /// 已经连着的再连一次 = 换目标 / 换凭据；凭据写失败时什么都不改。
    pub fn connect_connector(&mut self, id: &str, target: &str, secret: &str) -> Result<(), String> {
        let target = target.trim();
        let secret = secret.trim();
        if crate::chat::connector(id).is_none() {
            return Err(tr("未知的连接器", "Unknown connector").to_string());
        }
        if target.is_empty() {
            return Err(tr("请填写要连到哪", "Fill in what to connect to").to_string());
        }
        if secret.is_empty()
            && crate::core::credentials::read_connector_secret(id)?.is_none()
        {
            return Err(tr("请填写凭据", "Fill in the credential").to_string());
        }
        if !secret.is_empty() {
            crate::core::credentials::write_secret(
                &crate::core::credentials::connector_account(id),
                secret,
            )?;
        }
        match self.connector_links.iter_mut().find(|link| link.id == id) {
            Some(link) => link.target = target.to_string(),
            None => self.connector_links.push(ConnectorLink {
                id: id.to_string(),
                target: target.to_string(),
            }),
        }
        Ok(())
    }

    /// 断开一个外部服务：删掉凭据与本机记录的连接信息。
    pub fn disconnect_connector(&mut self, id: &str) -> Result<(), String> {
        let removed = crate::core::credentials::delete_secret(
            &crate::core::credentials::connector_account(id),
        );
        self.connector_links.retain(|link| link.id != id);
        removed
    }

    /// 把老版本写进配置的 CLI 参数改成现在还能跑的样子（读配置时调用，幂等）。
    ///
    /// 都是 codex 参数行上的补丁（见 [`normalize_codex_args`]）：旧预设写进
    /// `prefs.json` 的 `--full-auto` 新版已经不认、`exec` 还要求工作区在
    /// git 仓库里。用户自己改过的其它参数（比如 `--json`、`{prompt}`）原样留着。
    fn migrate_legacy_cli_args(&mut self) {
        for agent in &mut self.agents {
            if agent.kind != AgentKind::Cli || !is_codex_program(agent.program()) {
                continue;
            }
            agent.cli.args = normalize_codex_args(&agent.cli.args);
        }
    }

    /// 一个智能体档案（按 id 查）；内置的通用助手不在 `agents` 里，查不到就是 `None`。
    pub fn agent(&self, id: &str) -> Option<&AgentProfile> {
        let id = id.trim();
        if id.is_empty() {
            return None;
        }
        self.agents.iter().find(|agent| agent.id == id)
    }

    pub fn upsert_agent(&mut self, agent: AgentProfile) {
        if let Some(existing) = self.agents.iter_mut().find(|a| a.id == agent.id) {
            *existing = agent;
        } else {
            self.agents.push(agent);
        }
    }

    /// 删掉一个智能体档案；返回它是不是真的存在过。
    pub fn remove_agent(&mut self, id: &str) -> bool {
        let before = self.agents.len();
        self.agents.retain(|agent| agent.id != id);
        self.agents.len() != before
    }

    /// 给新档案起一个没被占用的 id（`agent-<ms>`，撞了就补序号）。
    pub fn fresh_agent_id(&self) -> String {
        let base = format!("agent-{}", crate::chat::now_ms());
        if self.agent(&base).is_none() {
            return base;
        }
        let mut index = 2usize;
        loop {
            let id = format!("{base}-{index}");
            if self.agent(&id).is_none() {
                return id;
            }
            index += 1;
        }
    }

    pub fn upsert_host(&mut self, host: HostConfig) {
        if let Some(existing) = self.hosts.iter_mut().find(|h| h.name == host.name) {
            *existing = host;
        } else {
            self.hosts.push(host);
        }
    }

    /// 保存一台**已保存主机**的编辑：按 `original`（编辑前的主机名）找到那一条，
    /// 原位置换成 `host`——连接名称改了也只是改名，不会多出一条。
    ///
    /// 新名字已经属于另一台主机时什么都不动，返回 `false`（调用方提示重名）；
    /// 原来那条已经不在了（编辑期间被删掉）时退回 [`Prefs::upsert_host`]。
    pub fn replace_host(&mut self, original: &str, host: HostConfig) -> bool {
        let Some(index) = self.hosts.iter().position(|h| h.name == original) else {
            self.upsert_host(host);
            return true;
        };
        if host.name != original && self.hosts.iter().any(|h| h.name == host.name) {
            return false;
        }
        self.hosts[index] = host;
        true
    }

    /// 删掉一台保存的主机；返回它是不是真的存在过。
    pub fn remove_host(&mut self, name: &str) -> bool {
        let before = self.hosts.len();
        self.hosts.retain(|host| host.name != name);
        self.hosts.len() != before
    }

    pub fn upsert_model(&mut self, model: ModelConfig) {
        if let Some(existing) = self.models.iter_mut().find(|m| m.id == model.id) {
            *existing = model;
        } else {
            self.models.push(model);
        }
    }

    pub fn remove_model(&mut self, id: &str) {
        self.models.retain(|m| m.id != id);
        if self.active_model.as_deref() == Some(id) {
            self.active_model = self.models.first().map(|m| m.id.clone());
        }
    }

    /// Configuration currently selected for conversations. Falls back to the
    /// first configured model when the active id is missing.
    pub fn active_model_config(&self) -> Option<&ModelConfig> {
        if let Some(id) = self.active_model.as_deref() {
            if let Some(model) = self.models.iter().find(|m| m.id == id) {
                return Some(model);
            }
        }
        self.models.first()
    }

    pub fn active_model_context_size(&self) -> u64 {
        self.active_model_config()
            .map(|m| m.context_size)
            .filter(|size| *size > 0)
            .unwrap_or(128_000)
    }

    /// 设置界面里的限流参数，已钳回可选区间（`prefs.json` 被手改过也不会越界）。
    pub fn rate_limit_config(&self) -> crate::model::rate_limit::Config {
        crate::model::rate_limit::Config::from_values(
            self.rate_limit_max_concurrency,
            self.rate_limit_min_gap_ms,
            self.rate_limit_cooldown_secs,
        )
    }

    /// 生效的聊天列表保留条数，已钳回可选区间（`prefs.json` 被手改过也不会越界）。
    pub fn chat_history_limit_clamped(&self) -> usize {
        self.chat_history_limit
            .clamp(CHAT_HISTORY_LIMIT_MIN, CHAT_HISTORY_LIMIT_MAX)
    }

    /// 生效的输入框最小行数，同样钳回可选区间（`prefs.json` 被手改过也不会越界）。
    pub fn chat_composer_rows_clamped(&self) -> usize {
        if !self.chat_composer_rows.is_finite() {
            return COMPOSER_ROWS_MIN;
        }
        self.chat_composer_rows
            .round()
            .clamp(COMPOSER_ROWS_MIN as f32, COMPOSER_ROWS_MAX as f32) as usize
    }

    /// 生效的对话字号，钳回可选区间（`prefs.json` 被手改过也不会越界；非数字按默认值）。
    pub fn chat_font_size_clamped(&self) -> f32 {
        clamp_chat_font_size(self.chat_font_size)
    }
}

/// Command line switches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchOptions {
    /// `--choose-mode` or `--developer-edition`: show the V0 mode chooser.
    pub show_mode_select: bool,
    /// `--mode=developer` / `--mode=normal` one-run override.
    pub forced_mode: Option<UiMode>,
    /// `--workspace=<path>` explicit workspace folder.
    pub workspace: Option<PathBuf>,
    /// Load persisted API keys from the credential store on startup. Snapshot
    /// rendering disables this to stay deterministic with default prefs.
    pub load_credentials: bool,
    /// 其余位置参数：**要打开的文件 / 文件夹**。命令行直接给路径、把文件拖到
    /// `aiapp-desktop.exe`（或其快捷方式）上、系统的「打开方式」都是把路径塞进 argv，
    /// 所以这一条同时就是 Windows 那边的「拖到图标上打开」。
    pub open_paths: Vec<PathBuf>,
}

impl Default for LaunchOptions {
    fn default() -> Self {
        Self {
            show_mode_select: false,
            forced_mode: None,
            workspace: None,
            load_credentials: true,
            open_paths: Vec::new(),
        }
    }
}

impl LaunchOptions {
    pub fn parse<I, S>(args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut options = Self::default();
        let args: Vec<String> = args
            .into_iter()
            .map(|a| a.as_ref().to_string())
            .collect();
        // `args[0]` 是程序自己（`aiapp-desktop`）：从第一个参数开始看，别把它当成
        // 「要打开的文件」。
        let mut index = 1;
        while index < args.len() {
            let arg = &args[index];
            match arg.as_str() {
                "--choose-mode" | "--developer-edition" => {
                    options.show_mode_select = true;
                }
                "--mode" => {
                    if let Some(value) = args.get(index + 1) {
                        if let Some(mode) = parse_mode(value) {
                            options.forced_mode = Some(mode);
                            index += 1;
                        }
                    }
                }
                "--workspace" => {
                    if let Some(value) = args.get(index + 1) {
                        options.workspace = Some(PathBuf::from(value));
                        index += 1;
                    }
                }
                other => {
                    if let Some(value) = other.strip_prefix("--mode=") {
                        if let Some(mode) = parse_mode(value) {
                            options.forced_mode = Some(mode);
                        }
                    } else if let Some(value) = other.strip_prefix("--workspace=") {
                        options.workspace = Some(PathBuf::from(value));
                    } else if !other.starts_with('-') {
                        // 位置参数 = 要打开的文件 / 文件夹（拖动到图标上、系统的
                        // 「打开方式」都是这样把路径交给进程的）。开关在前、路径在后，
                        // 不认识 `-` 开头的参数就忽略，别把开关当路径。
                        options.open_paths.push(PathBuf::from(other));
                    }
                }
            }
            index += 1;
        }
        options
    }

    /// Effective mode for this run: explicit `--mode` overrides the saved
    /// preference (without overwriting it); first launch defaults to normal.
    pub fn effective_mode(&self, prefs: &Prefs) -> UiMode {
        self.forced_mode.unwrap_or(prefs.mode)
    }
}

/// Display label for the persisted shell preference value (`跟随系统` is stored
/// verbatim for backwards compatibility).
pub fn shell_display(shell: &str) -> String {
    if shell == "跟随系统" {
        tr("跟随系统", "Follow system").to_string()
    } else {
        shell.to_string()
    }
}

pub fn parse_mode(value: &str) -> Option<UiMode> {
    match value.trim().to_ascii_lowercase().as_str() {
        "developer" | "dev" => Some(UiMode::Developer),
        "normal" | "user" => Some(UiMode::Normal),
        "team" | "ai-team" | "ai_team" | "ai team" | "team-mode" => Some(UiMode::Team),
        _ => None,
    }
}

pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("AIAPP_CONFIG_DIR") {
        return PathBuf::from(dir);
    }
    home_dir().join(".config").join("aiapp")
}

/// 测试里串行化「临时改 `AIAPP_CONFIG_DIR`」与「读 `config_dir()`」的两拨测试。
///
/// `config_dir()` 读的是进程级环境变量，而测试是并行跑的：`prefs` 的测试临时把它
/// 指到一个跑完就删掉的临时目录，同一时刻别的测试（检查点、影分支）往那个目录里
/// 写，写完目录就没了 —— 测试于是随机失败。改环境变量的一方和依赖它的一方都先拿
/// 这把锁。
#[cfg(test)]
pub(crate) fn lock_config_dir() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Root directory of per-project artifacts. Follows the same `~/.<app>/…`
/// convention WorkBuddy uses for its artifacts (`~/.workbuddy/artifacts`), so
/// artifacts are easy to find outside the app.
pub fn artifacts_root() -> PathBuf {
    home_dir().join(".aiapp").join("artifacts")
}

/// Isolated artifacts directory of one project, keyed by its project key
/// (local canonical path or `ssh://<host>/<dir>`). Every project gets its own
/// folder so artifacts never mix between projects.
pub fn project_artifacts_dir(project_key: &str) -> PathBuf {
    artifacts_root().join(project_slug(project_key))
}

/// Root of the per-conversation scratch directories: `~/.aiapp/scratch`.
///
/// 一条没绑定项目、也没临时选文件夹的对话（侧栏顶部「新对话」开出来的）也有一块能
/// 干活的地方：跑命令、读写文件、联网都落在这里，不碰任何项目的文件。
pub fn scratch_root() -> PathBuf {
    home_dir().join(".aiapp").join("scratch")
}

/// One conversation's own scratch directory: `~/.aiapp/scratch/<conversation slug>`.
///
/// 同一个对话 id 每次算出同一个目录，重启后文件还在；不同对话互不干扰（slug 带 key
/// 的哈希，见 [`project_slug`]）。目录由 `App::conversation_scratch_dir` 用到时创建。
pub fn conversation_scratch_dir(conversation_id: &str) -> PathBuf {
    scratch_root().join(project_slug(conversation_id))
}

/// Filesystem-safe, collision-free folder name for a project key.
pub fn project_slug(project_key: &str) -> String {
    let trimmed = project_key.trim_end_matches(['/', '\\']);
    let base = trimmed
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("project");
    let cleaned: String = base
        .chars()
        .map(|ch| {
            if ch.is_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
                ch
            } else {
                '-'
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches(['.', '-']);
    let name = if cleaned.is_empty() {
        "project".to_string()
    } else {
        cleaned.to_string()
    };
    // Short hash of the whole key so two projects sharing a folder name
    // (`~/a/app`, `~/b/app`) stay isolated.
    let mut hash: u32 = 2166136261;
    for byte in project_key.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(16777619);
    }
    format!("{name}-{:08x}", hash)
}

pub fn prefs_path() -> PathBuf {
    config_dir().join("prefs.json")
}

/// 这个可执行文件是不是 codex：按文件名认，`codex`、`/opt/homebrew/bin/codex`、
/// Windows 下的 `codex.exe` 都算。
fn is_codex_program(program: &str) -> bool {
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let name = name.strip_suffix(".exe").unwrap_or(name);
    name.eq_ignore_ascii_case("codex")
}

/// 把 codex 参数行补成当前版本还能跑的样子（幂等），两类补丁：
///
/// * 带 `--full-auto` 时换成等价的 `-s workspace-write`（新版 codex 删掉了这个
///   开关，传进去会以退出码 2 报 `unexpected argument '--full-auto'`）；
/// * 参数行以 `exec` 开头且没有 `--skip-git-repo-check` 时补上它（工作区不在 git
///   仓库里时 `exec` 会以退出码 1 报 `Not inside a trusted directory and
///   --skip-git-repo-check was not specified`）。
///
/// 其余参数原样保留；参数行本来就不用改时逐字返回原文，免得动用户手写的引号。
fn normalize_codex_args(args: &str) -> String {
    let original = crate::agent::cli::split_args(args);
    let mut tokens: Vec<String> = original
        .iter()
        .flat_map(|token| match token.as_str() {
            "--full-auto" => vec!["-s".to_string(), "workspace-write".to_string()],
            _ => vec![token.clone()],
        })
        .collect();
    // `--skip-git-repo-check` 是 `exec` 子命令的开关（`exec resume` 也认），
    // 紧跟在 `exec` 后面，不插到 `{prompt}` 之后。
    if tokens.first().map(String::as_str) == Some("exec")
        && !tokens.iter().any(|token| token == "--skip-git-repo-check")
    {
        tokens.insert(1, "--skip-git-repo-check".to_string());
    }
    if tokens == original {
        return args.to_string();
    }
    tokens
        .iter()
        .map(|token| quote_arg(token))
        .collect::<Vec<String>>()
        .join(" ")
}

/// 拆开的单个参数拼回参数行：含空白或引号的用双引号括起来。
fn quote_arg(token: &str) -> String {
    if token.is_empty() || token.chars().any(|ch| ch.is_whitespace() || ch == '"') {
        format!("\"{}\"", token.replace('"', "\\\""))
    } else {
        token.to_string()
    }
}

pub fn load_prefs_from(path: &Path) -> Prefs {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(_) => return Prefs::default(),
    };
    match serde_json::from_str::<Prefs>(&text) {
        Ok(mut prefs) => {
            prefs.migrate_legacy_cli_args();
            prefs
        }
        Err(err) => {
            // Never drop a user's configuration silently: an unreadable file is
            // copied aside before the caller can overwrite it with defaults.
            let backup = path.with_file_name("prefs.json.corrupt.bak");
            let _ = fs::write(&backup, &text);
            eprintln!(
                "aiapp: {} {} ({err}); {} {}",
                path.display(),
                tr("无法解析", "could not be parsed"),
                tr("已备份到", "backed up to"),
                backup.display()
            );
            Prefs::default()
        }
    }
}

pub fn load_prefs() -> Prefs {
    load_prefs_from(&prefs_path())
}

/// Write `text` to `path` through a sibling temp file, so an interrupted or
/// concurrent write can never leave a truncated file behind.
pub(crate) fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    write_atomic_with(path, |tmp| fs::write(tmp, text))
}

/// Same as [`write_atomic`] but the caller writes the temp file itself, which
/// lets a large document be streamed straight to disk instead of being built
/// up as one big `String` first.
///
/// The temp file name is unique per write (pid + sequence + nanos), so two
/// concurrent writers never share a scratch file, and the rename swaps the
/// whole file in one step.
pub(crate) fn write_atomic_with(
    path: &Path,
    write: impl FnOnce(&Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    crate::workspace::fs_guard::atomic_write_with(path, write)
}

pub fn save_prefs_to(path: &Path, prefs: &Prefs) -> std::io::Result<()> {
    let text = serde_json::to_string_pretty(prefs)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
    write_atomic(path, &text)
}

pub fn save_prefs(prefs: &Prefs) -> std::io::Result<()> {
    if is_ephemeral() {
        return Ok(());
    }
    save_prefs_to(&prefs_path(), prefs)
}

pub fn expand_tilde(input: &str) -> PathBuf {
    let trimmed = input.trim();
    if trimmed == "~" {
        return home_dir();
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        return home_dir().join(rest);
    }
    PathBuf::from(trimmed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_launch_defaults_to_normal_mode() {
        let prefs = Prefs::default();
        assert_eq!(prefs.mode, UiMode::Normal);
        let options = LaunchOptions::parse(["aiapp-desktop"]);
        assert!(!options.show_mode_select);
        assert_eq!(options.effective_mode(&prefs), UiMode::Normal);
    }

    #[test]
    fn parses_launch_switches() {
        let options = LaunchOptions::parse([
            "aiapp-desktop",
            "--mode=developer",
            "--workspace",
            "/tmp/demo",
        ]);
        assert_eq!(options.forced_mode, Some(UiMode::Developer));
        assert_eq!(options.workspace, Some(PathBuf::from("/tmp/demo")));
        assert!(!options.show_mode_select);

        let options = LaunchOptions::parse(["aiapp-desktop", "--choose-mode", "--mode", "normal"]);
        assert!(options.show_mode_select);
        assert_eq!(options.forced_mode, Some(UiMode::Normal));

        let options = LaunchOptions::parse(["aiapp-desktop", "--mode=dev"]);
        assert_eq!(options.forced_mode, Some(UiMode::Developer));
        let prefs = Prefs::default();
        assert_eq!(options.effective_mode(&prefs), UiMode::Developer);
        // Forced mode is a one-run override and never overwrites the saved preference.
        assert_eq!(prefs.mode, UiMode::Normal);
    }

    #[test]
    fn positional_args_are_files_to_open() {
        // 拖动到图标上 / 系统的「打开方式」都是把路径塞进 argv；开关仍照旧解析，
        // `-` 开头的不认识开关不会被当成路径。
        let options = LaunchOptions::parse([
            "aiapp-desktop",
            "/tmp/报价单.md",
            "--mode=developer",
            "--weird-flag",
            "/tmp/notes",
        ]);
        assert_eq!(
            options.open_paths,
            vec![PathBuf::from("/tmp/报价单.md"), PathBuf::from("/tmp/notes")]
        );
        assert_eq!(options.forced_mode, Some(UiMode::Developer));
        assert!(options.open_paths.iter().all(|p| p.is_absolute()));
        // 只有开关时没有要打开的文件。
        assert!(LaunchOptions::parse(["aiapp-desktop", "--mode=dev"]).open_paths.is_empty());
    }

    #[test]
    fn recent_files_are_deduped_capped_and_newest_first() {
        let mut recent = Vec::new();
        assert!(note_recent_file(&mut recent, "/tmp/a.md"));
        assert!(!note_recent_file(&mut recent, "/tmp/a.md"));
        assert!(note_recent_file(&mut recent, "/tmp/b.md"));
        assert_eq!(recent, vec!["/tmp/b.md".to_string(), "/tmp/a.md".to_string()]);

        // 再次打开老条目：提到最前，不留重复。
        assert!(note_recent_file(&mut recent, "/tmp/a.md"));
        assert_eq!(recent, vec!["/tmp/a.md".to_string(), "/tmp/b.md".to_string()]);

        // 超过上限从末尾裁掉。
        for i in 0..12 {
            note_recent_file(&mut recent, &format!("/tmp/{i}.md"));
        }
        assert_eq!(recent.len(), MAX_RECENT_FILES);
        assert_eq!(recent[0], "/tmp/11.md");
        // 空路径不记账。
        assert!(!note_recent_file(&mut recent, "   "));
    }

    #[test]
    fn recent_files_default_to_empty_for_old_prefs() {
        // 老 prefs.json 没有 recent_files 字段：缺字段 = 一条都没有，不是解析失败。
        let prefs: Prefs = serde_json::from_str("{}").unwrap();
        assert!(prefs.recent_files.is_empty());
    }

    #[test]
    fn team_org_url_defaults_to_unconfigured_for_old_prefs() {
        // 老 prefs.json 没有 team_org_url：没配 = 个人版。
        let prefs: Prefs = serde_json::from_str("{}").unwrap();
        assert!(prefs.team_org_url.is_none());
        assert!(prefs.team_org_url_effective().is_none());
    }

    #[test]
    fn team_org_url_is_trimmed_and_drops_trailing_slashes() {
        // 配置里怎么写都能用：首尾空白与末尾斜杠清洗掉，空串按没配处理。
        let prefs: Prefs =
            serde_json::from_str(r#"{"team_org_url":"  https://team.acme-ai.cn///  "}"#).unwrap();
        assert_eq!(
            prefs.team_org_url_effective().as_deref(),
            Some("https://team.acme-ai.cn")
        );

        let blank: Prefs = serde_json::from_str(r#"{"team_org_url":"   "}"#).unwrap();
        assert!(blank.team_org_url_effective().is_none());
    }

    #[test]
    fn team_scope_defaults_to_this_account_for_old_prefs() {
        // 老 prefs.json 没有显示范围字段：缺字段 = 仅当前账号，指定账号是空的。
        let prefs: Prefs = serde_json::from_str("{}").unwrap();
        assert_eq!(prefs.team_chat_scope, TeamScope::Mine);
        assert_eq!(prefs.team_app_scope, TeamScope::Mine);
        assert!(prefs.team_chat_accounts.is_empty());
        assert!(prefs.team_app_accounts.is_empty());
    }

    #[test]
    fn team_scope_shows_own_content_in_every_scope() {
        // 自己发布的东西三档都看得见。
        for scope in TeamScope::ALL {
            assert!(team_scope_allows(scope, &[], "u_7", "u_7"));
        }
    }

    #[test]
    fn team_scope_picks_only_listed_accounts_and_all_shows_everyone() {
        let picked = vec!["u_3".to_string()];
        assert!(!team_scope_allows(TeamScope::Mine, &picked, "u_7", "u_3"));
        assert!(team_scope_allows(TeamScope::Picked, &picked, "u_7", "u_3"));
        assert!(!team_scope_allows(TeamScope::Picked, &picked, "u_7", "u_9"));
        assert!(team_scope_allows(TeamScope::All, &picked, "u_7", "u_9"));
        // 没有账号归属的数据只在「所有」里出现。
        assert!(!team_scope_allows(TeamScope::Picked, &picked, "u_7", ""));
        assert!(team_scope_allows(TeamScope::All, &picked, "u_7", ""));
    }

    #[test]
    fn ai_team_mode_is_a_third_interface_mode() {
        // Third mode sits beside Normal / Developer and is selectable from the
        // command line with any of the spellings below.
        assert_eq!(parse_mode("team"), Some(UiMode::Team));
        assert_eq!(parse_mode("AI-TEAM"), Some(UiMode::Team));
        assert_eq!(parse_mode(" ai_team "), Some(UiMode::Team));
        assert_eq!(parse_mode("team-mode"), Some(UiMode::Team));
        assert_eq!(parse_mode("normal"), Some(UiMode::Normal));
        assert_eq!(parse_mode("developer"), Some(UiMode::Developer));
        assert_eq!(parse_mode("nope"), None);

        let options = LaunchOptions::parse(["aiapp-desktop", "--mode=team"]);
        let prefs = Prefs::default();
        assert_eq!(options.forced_mode, Some(UiMode::Team));
        assert_eq!(options.effective_mode(&prefs), UiMode::Team);
        // The override never rewrites the saved preference.
        assert_eq!(prefs.mode, UiMode::Normal);

        // Only AI team mode forces team collaboration on; the other two keep
        // the per-chat switch under user control.
        assert!(UiMode::Team.forces_team_collab());
        assert!(!UiMode::Normal.forces_team_collab());
        assert!(!UiMode::Developer.forces_team_collab());

        assert!(!UiMode::Team.label().is_empty());
        assert!(!UiMode::Team.tagline().is_empty());
    }

    #[test]
    fn host_address_and_port_are_split_into_separate_fields() {
        // Plain address: no port carried by the address itself.
        assert_eq!(
            HostConfig::split_address("  git.3fahudong.cn "),
            ("git.3fahudong.cn".to_string(), None)
        );
        // A pasted port or user never ends up inside the ssh hostname argument.
        assert_eq!(
            HostConfig::split_address("git.3fahudong.cn:8822"),
            ("git.3fahudong.cn".to_string(), Some(8822))
        );
        assert_eq!(
            HostConfig::split_address("git@git.3fahudong.cn:8822"),
            ("git.3fahudong.cn".to_string(), Some(8822))
        );
        assert_eq!(
            HostConfig::split_address("ssh://git@git.3fahudong.cn:8822/"),
            ("git.3fahudong.cn".to_string(), Some(8822))
        );
        // IPv6 stays intact and keeps its own port.
        assert_eq!(
            HostConfig::split_address("[::1]:2222"),
            ("[::1]".to_string(), Some(2222))
        );
        assert_eq!(
            HostConfig::split_address("[::1]"),
            ("[::1]".to_string(), None)
        );
        // Junk port text is not treated as a port.
        assert_eq!(
            HostConfig::split_address("host:abc"),
            ("host:abc".to_string(), None)
        );
        assert_eq!(HostConfig::parse_port(" 8822 "), Some(8822));
        assert_eq!(HostConfig::parse_port(""), None);
        assert_eq!(HostConfig::parse_port("0"), None);
        assert_eq!(HostConfig::parse_port("70000"), None);
    }

    #[test]
    fn replace_host_renames_in_place_and_never_adds_a_row() {
        let mut prefs = Prefs::default();
        let host = |name: &str, addr: &str| HostConfig {
            name: name.into(),
            host: addr.into(),
            ..Default::default()
        };
        prefs.upsert_host(host("dev-box", "10.12.0.8"));
        prefs.upsert_host(host("other-box", "10.12.0.9"));

        // 编辑已保存的主机：改地址也只是改这一条。
        assert!(prefs.replace_host("dev-box", host("dev-box", "10.12.0.10")));
        assert_eq!(prefs.hosts.len(), 2);
        assert_eq!(prefs.hosts[0].host, "10.12.0.10");

        // 改连接名称：就地改名，不多出一条。
        assert!(prefs.replace_host("dev-box", host("prod-box", "10.12.0.10")));
        assert_eq!(prefs.hosts.len(), 2);
        assert_eq!(prefs.hosts[0].name, "prod-box");
        assert!(prefs.hosts.iter().all(|h| h.name != "dev-box"));

        // 新名字已经被另一台主机占用：拒绝，什么都不动。
        assert!(!prefs.replace_host("prod-box", host("other-box", "10.12.0.10")));
        assert_eq!(prefs.hosts.len(), 2);
        assert_eq!(prefs.hosts[0].name, "prod-box");

        // 原来那条已经不在了（编辑期间被删掉）：按新增落地，不丢用户输入。
        assert!(prefs.replace_host("gone-box", host("fresh-box", "10.12.0.11")));
        assert_eq!(prefs.hosts.len(), 3);
        assert!(prefs.hosts.iter().any(|h| h.name == "fresh-box"));

        assert!(prefs.remove_host("fresh-box"));
        assert_eq!(prefs.hosts.len(), 2);
        assert!(!prefs.remove_host("fresh-box"));
    }

    #[test]
    fn prefs_roundtrip_keeps_hosts_and_flags() {
        let dir = std::env::temp_dir().join(format!(
            "aiapp-prefs-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("prefs.json");
        let mut prefs = Prefs::default();
        prefs.mode = UiMode::Developer;
        prefs.code_font_size = 15.0;
        prefs.upsert_host(HostConfig {
            name: "dev-box".into(),
            host: "10.12.0.8".into(),
            user: "dev".into(),
            remote_dir: "~/projects".into(),
            ..Default::default()
        });
        save_prefs_to(&path, &prefs).unwrap();
        let loaded = load_prefs_from(&path);
        assert_eq!(loaded.mode, UiMode::Developer);
        assert_eq!(loaded.code_font_size, 15.0);
        assert_eq!(loaded.hosts.len(), 1);
        assert_eq!(loaded.hosts[0].endpoint(), "dev@10.12.0.8");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn model_configs_roundtrip_and_keep_defaults() {
        let dir = std::env::temp_dir().join(format!(
            "aiapp-prefs-model-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("prefs.json");
        let mut prefs = Prefs::default();
        assert_eq!(prefs.models.len(), 1);
        assert_eq!(prefs.active_model_config().unwrap().model, "deepseek-chat");

        prefs.upsert_model(ModelConfig {
            id: "vision-pro".into(),
            name: "视觉模型".into(),
            provider: "OpenAI 兼容".into(),
            base_url: "https://example.test/v1".into(),
            api_key: "sk-1234567890".into(),
            model: "gpt-4.1".into(),
            enabled_models: Vec::new(),
            context_size: 1_000_000,
            reasoning_effort: ReasoningEffort::High,
            vision: true,
        });
        prefs.active_model = Some("vision-pro".into());
        assert_eq!(prefs.active_model_config().unwrap().masked_key(), "sk-1…7890");
        save_prefs_to(&path, &prefs).unwrap();
        // Secrets must never be written to prefs.json.
        let raw = fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("sk-1234567890"));
        assert!(!raw.contains("\"api_key\""));
        let loaded = load_prefs_from(&path);
        assert_eq!(loaded.models.len(), 2);
        let active = loaded.active_model_config().unwrap();
        assert_eq!(active.model, "gpt-4.1");
        assert_eq!(active.context_size, 1_000_000);
        assert_eq!(active.reasoning_effort, ReasoningEffort::High);
        assert!(active.vision);
        assert!(!active.has_key());

        let mut loaded = loaded;
        loaded.remove_model("vision-pro");
        assert_eq!(loaded.active_model.as_deref(), Some("deepseek"));
        assert_eq!(loaded.active_model_context_size(), 128_000);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn one_model_config_can_enable_several_models() {
        let mut config = ModelConfig::default();
        config.model = "gpt-4o".into();
        // 老配置没有 `enabled_models`：只有主模型可选。
        assert_eq!(config.selectable_models(), vec!["gpt-4o".to_string()]);
        assert!(config.model_enabled("gpt-4o"));
        // 主模型是这份配置的默认模型，不能这样取消。
        assert!(!config.set_model_enabled("gpt-4o", false));
        // 同一个地址（同一个配置）下再开两个模型。
        assert!(config.set_model_enabled("gpt-4o-mini", true));
        assert!(config.set_model_enabled("gpt-4.1", true));
        // 重复勾 / 取消没勾上的都算没变化。
        assert!(!config.set_model_enabled("gpt-4.1", true));
        assert!(!config.set_model_enabled("never-enabled", false));
        assert_eq!(
            config.selectable_models(),
            vec![
                "gpt-4o".to_string(),
                "gpt-4o-mini".to_string(),
                "gpt-4.1".to_string()
            ]
        );
        assert!(config.model_enabled("gpt-4.1"));
        // 取消其中一个：其余还在。
        assert!(config.set_model_enabled("gpt-4o-mini", false));
        assert!(!config.model_enabled("gpt-4o-mini"));
        assert_eq!(
            config.selectable_models(),
            vec!["gpt-4o".to_string(), "gpt-4.1".to_string()]
        );
        // 换主模型以后，同一个名字不会被列两遍。
        config.model = "gpt-4.1".into();
        assert_eq!(config.selectable_models(), vec!["gpt-4.1".to_string()]);
    }

    #[test]
    fn model_config_enabled_models_survive_and_old_json_still_loads() {
        let mut prefs = Prefs::default();
        prefs.upsert_model(ModelConfig {
            id: "relay".into(),
            name: "中转站".into(),
            provider: "OpenAI 兼容".into(),
            base_url: "https://relay.test/v1".into(),
            api_key: String::new(),
            model: "gpt-4o".into(),
            enabled_models: vec!["gpt-4.1-mini".into()],
            context_size: 200_000,
            reasoning_effort: ReasoningEffort::Medium,
            vision: false,
        });
        let json = serde_json::to_string(&prefs).unwrap();
        let loaded: Prefs = serde_json::from_str(&json).unwrap();
        let relay = loaded.models.iter().find(|m| m.id == "relay").unwrap();
        assert_eq!(
            relay.selectable_models(),
            vec!["gpt-4o".to_string(), "gpt-4.1-mini".to_string()]
        );

        // 老 prefs.json 里没有 `enabled_models`：按空列表处理，可选的只有主模型。
        let legacy = r#"{"models":[{"id":"old","name":"旧配置","provider":"OpenAI 兼容",
            "base_url":"https://old.test/v1","model":"deepseek-chat",
            "context_size":128000,"reasoning_effort":"medium","vision":false}],
            "active_model":"old"}"#;
        let old: Prefs = serde_json::from_str(legacy).unwrap();
        let old_model = old.models.iter().find(|m| m.id == "old").unwrap();
        assert!(old_model.enabled_models.is_empty());
        assert_eq!(
            old_model.selectable_models(),
            vec!["deepseek-chat".to_string()]
        );
    }

    #[test]
    fn agent_profiles_round_trip_through_prefs() {
        let mut prefs = Prefs::default();
        prefs.upsert_agent(AgentProfile {
            id: "review".into(),
            name: "代码审查员".into(),
            hue: AGENT_HUES[2],
            desc: "只读代码审查".into(),
            kind: AgentKind::Model,
            prompt: "只指出真实缺陷".into(),
            tools_explicit: true,
            tools: vec!["list_files".into(), "read_file".into()],
            model_id: Some("deepseek".into()),
            model_name: Some("deepseek-chat".into()),
            permission: Some(crate::chat::PermissionMode::ReadOnly),
            skills: vec!["code-rules".into()],
            skills_explicit: true,
            cli: CliConfig::default(),
        });
        prefs.upsert_agent(AgentProfile {
            id: "codex".into(),
            name: "Codex".into(),
            kind: AgentKind::Cli,
            cli: CliConfig {
                program: "codex".into(),
                args: "exec --json -s workspace-write".into(),
                env: vec!["OPENAI_API_KEY=sk-test".into()],
                timeout_secs: 600,
                remember_session: true,
                ..CliConfig::default()
            },
            ..AgentProfile::default()
        });
        let json = serde_json::to_string(&prefs).unwrap();
        let loaded: Prefs = serde_json::from_str(&json).unwrap();
        let review = loaded.agent("review").unwrap();
        assert_eq!(review.name, "代码审查员");
        assert!(review.tools_explicit);
        assert_eq!(review.tools, vec!["list_files".to_string(), "read_file".to_string()]);
        assert_eq!(review.permission, Some(crate::chat::PermissionMode::ReadOnly));
        let codex = loaded.agent("codex").unwrap();
        assert_eq!(codex.kind, AgentKind::Cli);
        assert_eq!(codex.program(), "codex");
        assert!(codex.cli.remember_session);
        // 删掉之后查不到；不存在的 id 再删也不算删过。
        let mut loaded = loaded;
        assert!(loaded.remove_agent("codex"));
        assert!(!loaded.remove_agent("codex"));
        assert!(loaded.agent("codex").is_none());
        // 新 id 不会撞上已有档案。
        let fresh = loaded.fresh_agent_id();
        assert!(loaded.agent(&fresh).is_none());
    }

    #[test]
    fn agent_presets_build_cli_profiles() {
        let mut prefs = Prefs::default();
        let codex = AGENT_PRESETS[0];
        assert_eq!(codex.id, "codex");
        let profile = codex.profile(prefs.fresh_agent_id());
        assert_eq!(profile.kind, AgentKind::Cli);
        assert_eq!(profile.name, "Codex");
        assert_eq!(profile.program(), "codex");
        assert_eq!(
            profile.cli.args,
            "exec --skip-git-repo-check -s workspace-write {prompt}"
        );
        assert!(profile.cli.remember_session);
        // 加进去之后能被同一个预设认出来，不会被再添加一份。
        assert!(codex.matches(&profile));
        assert!(!AGENT_PRESETS[1].matches(&profile));
        // 换了可执行文件的档案不再算这个预设的。
        let mut edited = profile.clone();
        edited.cli.program = "/opt/homebrew/bin/codex".into();
        assert!(!codex.matches(&edited));
        prefs.upsert_agent(profile);
        assert_eq!(prefs.agents.len(), 1);
    }

    #[test]
    fn agent_display_name_and_initial() {
        // 有名字的档案：名字与首字都取自档案名。
        let named = AgentProfile {
            name: "  代码审查员".into(),
            ..AgentProfile::default()
        };
        assert_eq!(named.display_name(), "代码审查员");
        assert_eq!(named.initial(), "代");
        // 外部 CLI 档案（英文名）首字是它的第一个字母。
        let cli = AgentProfile {
            name: "Codex".into(),
            kind: AgentKind::Cli,
            ..AgentProfile::default()
        };
        assert_eq!(cli.display_name(), "Codex");
        assert_eq!(cli.initial(), "C");
        // 名字被清空（或只有空白）的档案退回通用助手的叫法，不会出现空名字 /
        // 空头像。
        for blank in ["", "   ", "\t\n"] {
            let anon = AgentProfile {
                name: blank.into(),
                ..AgentProfile::default()
            };
            assert_eq!(anon.display_name(), tr("通用助手", "Assistant"));
            assert_eq!(anon.initial(), anon.display_name().chars().next().unwrap().to_string());
        }
    }

    #[test]
    fn migrates_legacy_codex_args() {
        // 旧预设写进 prefs.json 的 `--full-auto`（新版 codex 已经不认了）：读配置时
        // 换成等价的 `-s workspace-write`；`exec` 还要求工作区在 git 仓库里，补上
        // `--skip-git-repo-check`。其余参数原样留着。
        let legacy = r#"{"agents":[
            {"id":"codex","kind":"cli","cli":{"program":"codex","args":"exec --full-auto {prompt}"}},
            {"id":"codex-path","kind":"cli","cli":{"program":"/opt/homebrew/bin/codex","args":"exec --json --full-auto -c \"model=o3 mini\""}},
            {"id":"codex-no-exec","kind":"cli","cli":{"program":"codex","args":"-s workspace-write {prompt}"}},
            {"id":"claude","kind":"cli","cli":{"program":"claude","args":"-p {prompt} --full-auto"}}
        ]}"#;
        let dir = std::env::temp_dir().join(format!(
            "aiapp-prefs-codex-migrate-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("prefs.json");
        fs::write(&path, legacy).unwrap();
        let mut prefs = load_prefs_from(&path);
        assert_eq!(
            prefs.agent("codex").unwrap().cli.args,
            "exec --skip-git-repo-check -s workspace-write {prompt}"
        );
        assert_eq!(
            prefs.agent("codex-path").unwrap().cli.args,
            "exec --skip-git-repo-check --json -s workspace-write -c \"model=o3 mini\""
        );
        // 参数行不是以 `exec` 开头的 codex 档案不补 `exec` 专用开关。
        assert_eq!(
            prefs.agent("codex-no-exec").unwrap().cli.args,
            "-s workspace-write {prompt}"
        );
        // 不是 codex 的档案不动。
        assert_eq!(
            prefs.agent("claude").unwrap().cli.args,
            "-p {prompt} --full-auto"
        );
        // 再迁一次不变（幂等，不重复插开关、不打乱顺序）。
        prefs.migrate_legacy_cli_args();
        assert_eq!(
            prefs.agent("codex").unwrap().cli.args,
            "exec --skip-git-repo-check -s workspace-write {prompt}"
        );
        assert_eq!(
            prefs.agent("codex-path").unwrap().cli.args,
            "exec --skip-git-repo-check --json -s workspace-write -c \"model=o3 mini\""
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn normalize_codex_args_keeps_untouched_lines() {
        // 已经能跑的参数行逐字返回，用户手写的引号风格不动。
        for args in [
            "exec --skip-git-repo-check -s workspace-write {prompt}",
            "exec --json --skip-git-repo-check -c 'model=o3 mini' {prompt}",
            "-s workspace-write {prompt}",
        ] {
            assert_eq!(normalize_codex_args(args), args);
        }
        // `exec resume` 也是 exec 子命令，开关跟在 `exec` 后面（resume 也认）。
        assert_eq!(
            normalize_codex_args("exec resume --last {prompt}"),
            "exec --skip-git-repo-check resume --last {prompt}"
        );
    }

    #[test]
    fn old_prefs_without_agents_loads_with_no_profiles() {
        let legacy = r#"{"models":[],"active_model":null}"#;
        let old: Prefs = serde_json::from_str(legacy).unwrap();
        assert!(old.agents.is_empty());
        assert!(old.agent("").is_none());
    }

    #[test]
    fn panel_widths_roundtrip_and_default_when_missing() {
        let defaults = Prefs::default();
        assert_eq!(defaults.dev_sidebar_width, 288.0);
        assert_eq!(defaults.normal_sidebar_width, 236.0);
        assert_eq!(defaults.ai_panel_width, 292.0);
        assert_eq!(defaults.ide_chat_list_width, 216.0);
        assert_eq!(defaults.browser_width, 380.0);
        assert_eq!(defaults.preview_panel_width, 420.0);

        // A prefs file written before the widths existed keeps the defaults.
        let older: Prefs = serde_json::from_str(r#"{"mode":"developer"}"#).unwrap();
        assert_eq!(older.dev_sidebar_width, 288.0);
        assert_eq!(older.ai_panel_width, 292.0);
        assert_eq!(older.ide_chat_list_width, 216.0);
        assert_eq!(older.browser_width, 380.0);
        assert_eq!(older.preview_panel_width, 420.0);

        let dir = std::env::temp_dir().join(format!(
            "aiapp-prefs-width-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("prefs.json");
        let mut prefs = Prefs::default();
        prefs.dev_sidebar_width = 360.0;
        prefs.normal_sidebar_width = 200.0;
        prefs.ai_panel_width = 420.0;
        prefs.ide_chat_list_width = 280.0;
        prefs.browser_width = 500.0;
        prefs.preview_panel_width = 560.0;
        save_prefs_to(&path, &prefs).unwrap();
        let loaded = load_prefs_from(&path);
        assert_eq!(loaded.dev_sidebar_width, 360.0);
        assert_eq!(loaded.normal_sidebar_width, 200.0);
        assert_eq!(loaded.ai_panel_width, 420.0);
        assert_eq!(loaded.ide_chat_list_width, 280.0);
        assert_eq!(loaded.browser_width, 500.0);
        assert_eq!(loaded.preview_panel_width, 560.0);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn preview_placement_defaults_to_docked_and_roundtrips() {
        let defaults = Prefs::default();
        assert!(!defaults.preview_detached);
        assert_eq!(defaults.preview_window_w, 980.0);
        assert_eq!(defaults.preview_window_h, 720.0);

        // A prefs file written before the placement existed keeps the defaults.
        let older: Prefs = serde_json::from_str(r#"{"mode":"developer"}"#).unwrap();
        assert!(!older.preview_detached);
        assert_eq!(older.preview_window_w, 980.0);
        assert_eq!(older.preview_window_h, 720.0);

        let dir = std::env::temp_dir().join(format!(
            "aiapp-prefs-preview-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("prefs.json");
        let mut prefs = Prefs::default();
        prefs.preview_detached = true;
        prefs.preview_window_w = 1200.0;
        prefs.preview_window_h = 820.0;
        save_prefs_to(&path, &prefs).unwrap();
        let loaded = load_prefs_from(&path);
        assert!(loaded.preview_detached);
        assert_eq!(loaded.preview_window_w, 1200.0);
        assert_eq!(loaded.preview_window_h, 820.0);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn window_position_defaults_to_unset_and_roundtrips() {
        let defaults = Prefs::default();
        assert_eq!(defaults.window_x, None);
        assert_eq!(defaults.window_y, None);
        assert_eq!(defaults.window_display, None);
        assert!(!defaults.window_maximized);

        // 只记过尺寸的老 prefs 文件：位置还是没记过，开窗回落到默认位置。
        let older: Prefs =
            serde_json::from_str(r#"{"window_w":1200.0,"window_h":800.0}"#).unwrap();
        assert_eq!(older.window_w, 1200.0);
        assert_eq!(older.window_x, None);
        assert_eq!(older.window_y, None);
        assert_eq!(older.window_display, None);
        assert!(!older.window_maximized);

        let dir = std::env::temp_dir().join(format!(
            "aiapp-prefs-window-position-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("prefs.json");
        let mut prefs = Prefs::default();
        prefs.window_x = Some(220.5);
        prefs.window_y = Some(96.0);
        prefs.window_display = Some("0c4f1a2e-1b6d-3f0a-9a4d-2f7c8b1e5d33".to_string());
        prefs.window_maximized = true;
        save_prefs_to(&path, &prefs).unwrap();
        let loaded = load_prefs_from(&path);
        assert_eq!(loaded.window_x, Some(220.5));
        assert_eq!(loaded.window_y, Some(96.0));
        assert_eq!(
            loaded.window_display.as_deref(),
            Some("0c4f1a2e-1b6d-3f0a-9a4d-2f7c8b1e5d33")
        );
        assert!(loaded.window_maximized);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn rate_limit_settings_default_and_roundtrip() {
        let defaults = Prefs::default();
        assert_eq!(defaults.rate_limit_max_concurrency, 3);
        assert_eq!(defaults.rate_limit_min_gap_ms, 150);
        assert_eq!(defaults.rate_limit_cooldown_secs, 30);
        let cfg = defaults.rate_limit_config();
        assert_eq!(cfg.max_concurrency, 3);
        assert_eq!(cfg.min_gap_ms(), 150);
        assert_eq!(cfg.default_cooldown_secs(), 30);

        // A prefs file written before these fields existed keeps the defaults.
        let older: Prefs = serde_json::from_str(r#"{"mode":"developer"}"#).unwrap();
        assert_eq!(older.rate_limit_max_concurrency, 3);
        assert_eq!(older.rate_limit_min_gap_ms, 150);
        assert_eq!(older.rate_limit_cooldown_secs, 30);

        // Hand-edited out-of-range values are clamped to the stepper ranges.
        let mut prefs: Prefs = serde_json::from_str(
            r#"{"rate_limit_max_concurrency":99,"rate_limit_min_gap_ms":999999,"rate_limit_cooldown_secs":1}"#,
        )
        .unwrap();
        let clamped = prefs.rate_limit_config();
        assert_eq!(clamped.max_concurrency, 8);
        assert_eq!(clamped.min_gap_ms(), 2_000);
        assert_eq!(clamped.default_cooldown_secs(), 5);

        let dir = std::env::temp_dir().join(format!(
            "aiapp-prefs-ratelimit-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("prefs.json");
        prefs.rate_limit_max_concurrency = 5;
        prefs.rate_limit_min_gap_ms = 300;
        prefs.rate_limit_cooldown_secs = 45;
        save_prefs_to(&path, &prefs).unwrap();
        let loaded = load_prefs_from(&path);
        assert_eq!(loaded.rate_limit_max_concurrency, 5);
        assert_eq!(loaded.rate_limit_min_gap_ms, 300);
        assert_eq!(loaded.rate_limit_cooldown_secs, 45);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn chat_history_limit_defaults_to_fifty_and_is_clamped() {
        let defaults = Prefs::default();
        assert_eq!(defaults.chat_history_limit, 50);
        assert_eq!(CHAT_HISTORY_LIMIT_DEFAULT, 50);
        assert_eq!(defaults.chat_history_limit_clamped(), 50);

        // A prefs file written before this setting existed keeps the default.
        let older: Prefs = serde_json::from_str(r#"{"mode":"developer"}"#).unwrap();
        assert_eq!(older.chat_history_limit, 50);

        // Hand-edited out-of-range values are clamped to the stepper range.
        let low: Prefs = serde_json::from_str(r#"{"chat_history_limit":0}"#).unwrap();
        assert_eq!(low.chat_history_limit_clamped(), CHAT_HISTORY_LIMIT_MIN);
        let high: Prefs =
            serde_json::from_str(r#"{"chat_history_limit":99999}"#).unwrap();
        assert_eq!(high.chat_history_limit_clamped(), CHAT_HISTORY_LIMIT_MAX);

        // The chosen value round-trips through prefs.json.
        let dir = std::env::temp_dir().join(format!(
            "aiapp-prefs-chatlimit-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("prefs.json");
        let mut prefs = Prefs::default();
        prefs.chat_history_limit = 20;
        save_prefs_to(&path, &prefs).unwrap();
        let loaded = load_prefs_from(&path);
        assert_eq!(loaded.chat_history_limit, 20);
        assert_eq!(loaded.chat_history_limit_clamped(), 20);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn language_and_theme_roundtrip() {
        let dir = std::env::temp_dir().join(format!(
            "aiapp-prefs-lang-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("prefs.json");
        let mut prefs = Prefs::default();
        assert_eq!(prefs.language, Language::Zh);
        assert_eq!(prefs.theme, ThemeMode::Light);
        prefs.language = Language::En;
        prefs.theme = ThemeMode::Dark;
        save_prefs_to(&path, &prefs).unwrap();
        let loaded = load_prefs_from(&path);
        assert_eq!(loaded.language, Language::En);
        assert_eq!(loaded.theme, ThemeMode::Dark);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn deep_blue_theme_roundtrips_and_old_dark_stays_gray() {
        // 新增的「深蓝色」要能落盘再读回；老的 `"dark"` 仍读作灰色深色（不迁移）。
        let dir = std::env::temp_dir().join(format!(
            "aiapp-prefs-deepblue-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("prefs.json");
        let mut prefs = Prefs::default();
        prefs.theme = ThemeMode::DeepBlue;
        save_prefs_to(&path, &prefs).unwrap();
        assert_eq!(load_prefs_from(&path).theme, ThemeMode::DeepBlue);
        assert_eq!(
            serde_json::to_value(Prefs::default()).unwrap()["theme"],
            "light"
        );
        let old: Prefs = serde_json::from_str(r#"{"theme":"dark"}"#).unwrap();
        assert_eq!(old.theme, ThemeMode::Dark);
        assert!(ThemeMode::Dark.is_dark() && ThemeMode::DeepBlue.is_dark());
        assert!(!ThemeMode::Light.is_dark());
        assert_eq!(ThemeMode::ALL.len(), 5);
        // 「护眼绿」是浅色系：能落盘再读回，不算暗色，也不是「跟随系统」。
        let green: Prefs = serde_json::from_str(r#"{"theme":"green"}"#).unwrap();
        assert_eq!(green.theme, ThemeMode::Green);
        assert_eq!(
            serde_json::to_value(green).unwrap()["theme"],
            serde_json::json!("green")
        );
        assert!(!ThemeMode::Green.is_dark());
        assert!(!ThemeMode::Green.follows_system());
        // 「跟随系统」也要能落盘再读回，并且它自己没有固定明暗。
        let system: Prefs = serde_json::from_str(r#"{"theme":"system"}"#).unwrap();
        assert_eq!(system.theme, ThemeMode::System);
        assert!(ThemeMode::System.follows_system());
        assert!(!ThemeMode::System.is_dark());
        assert!(!ThemeMode::Dark.follows_system());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn old_prefs_without_lsp_disabled_default_to_all_on() {
        // 老的 prefs.json 没有 `lsp_disabled`（那时候只有一个总开关 `lsp_enabled`）：
        // 容器上的 `#[serde(default)]` 用 `Prefs::default()` 补缺字段，缺省是空表 = 全开。
        let prefs: Prefs =
            serde_json::from_str(r#"{"chat_history_limit": 12, "lsp_enabled": false}"#).unwrap();
        assert!(prefs.lsp_disabled.is_empty());
        assert_eq!(prefs.chat_history_limit, 12);
    }

    #[test]
    fn old_prefs_without_lsp_auto_start_and_light_mode_use_defaults() {
        // 老的 prefs.json 没有这两个字段：自动启动默认开、轻量模式默认关。
        let old: Prefs = serde_json::from_str(r#"{"chat_history_limit": 12}"#).unwrap();
        assert!(old.lsp_auto_start);
        assert!(!old.light_mode);
        assert_eq!(old.chat_history_limit, 12);
        // 两个开关都要能落盘再读回。
        let saved = serde_json::to_string(&Prefs {
            lsp_auto_start: false,
            light_mode: true,
            ..Prefs::default()
        })
        .unwrap();
        let loaded: Prefs = serde_json::from_str(&saved).unwrap();
        assert!(!loaded.lsp_auto_start);
        assert!(loaded.light_mode);
    }

    #[test]
    fn old_prefs_without_debug_mode_defaults_to_off() {
        // 老的 prefs.json 没有这个字段：调试模式默认关（「选择元素」按钮不出现）。
        let old: Prefs = serde_json::from_str(r#"{"chat_history_limit": 12}"#).unwrap();
        assert!(!old.debug_mode);
        // 打开之后要能落盘再读回。
        let saved = serde_json::to_string(&Prefs {
            debug_mode: true,
            ..Prefs::default()
        })
        .unwrap();
        let loaded: Prefs = serde_json::from_str(&saved).unwrap();
        assert!(loaded.debug_mode);
    }

    #[test]
    fn node_package_manager_roundtrips_and_defaults_to_npm() {
        // 老的 prefs.json 没有这个字段：默认 npm。
        let old: Prefs = serde_json::from_str(r#"{"chat_history_limit": 12}"#).unwrap();
        assert_eq!(old.run_node_package_manager, NodePackageManager::Npm);
        // 写出去的 JSON 是小写字符串，读回来还是同一个变体。
        let saved = serde_json::to_string(&Prefs {
            run_node_package_manager: NodePackageManager::Pnpm,
            ..Prefs::default()
        })
        .unwrap();
        assert!(saved.contains("\"run_node_package_manager\":\"pnpm\""), "{saved}");
        let loaded: Prefs = serde_json::from_str(&saved).unwrap();
        assert_eq!(loaded.run_node_package_manager, NodePackageManager::Pnpm);
        // 两种包管理器的命令形态。
        assert_eq!(NodePackageManager::Npm.run_command("dev"), "npm run dev");
        assert_eq!(NodePackageManager::Pnpm.run_command("dev"), "pnpm dev");
        assert_eq!(NodePackageManager::Npm.install_command(), "npm install");
        assert_eq!(NodePackageManager::Pnpm.install_command(), "pnpm install");
    }

    #[test]
    fn cargo_profile_roundtrips_and_defaults_to_dev() {
        // 老的 prefs.json 没有这个字段：默认 dev。
        let old: Prefs = serde_json::from_str(r#"{"chat_history_limit": 12}"#).unwrap();
        assert_eq!(old.run_cargo_profile, CargoProfile::Dev);
        // 写出去的 JSON 是小写字符串，读回来还是同一个变体。
        let saved = serde_json::to_string(&Prefs {
            run_cargo_profile: CargoProfile::Release,
            ..Prefs::default()
        })
        .unwrap();
        assert!(saved.contains("\"run_cargo_profile\":\"release\""), "{saved}");
        let loaded: Prefs = serde_json::from_str(&saved).unwrap();
        assert_eq!(loaded.run_cargo_profile, CargoProfile::Release);
        // 两种配置各自拼出的命令（列表里统一显示 `cargo run`，运行时按它补 release）。
        assert_eq!(CargoProfile::Dev.cargo_run_command(), "cargo run");
        assert_eq!(CargoProfile::Release.cargo_run_command(), "cargo run --release");
        assert_eq!(CargoProfile::Dev.label(), "dev");
        assert_eq!(CargoProfile::Release.label(), "release");
    }

    #[test]
    fn old_code_view_key_is_ignored_on_load() {
        // 去掉 SOLO / IDE 开关之前写下的 prefs.json 里还有 `code_view`：读的时候忽略
        // 它，别的偏好照常读出来；再落盘时不会把这个键写回去。
        let old: Prefs =
            serde_json::from_str(r#"{"code_view":"solo","chat_history_limit": 12}"#).unwrap();
        assert_eq!(old.language, Language::default());
        let text = serde_json::to_string(&old).unwrap();
        assert!(!text.contains("code_view"), "code_view 还会被写回：{text}");
    }

    #[test]
    fn composer_rows_defaults_to_one_line_and_clamps() {
        // 老的 prefs.json 没有这个字段：默认 1 行。
        let old: Prefs = serde_json::from_str(r#"{"chat_history_limit": 12}"#).unwrap();
        assert_eq!(old.chat_composer_rows_clamped(), 1);
        // 写出去读回来仍是同一个行数（重启后高度不丢）。
        let saved = serde_json::to_string(&Prefs {
            chat_composer_rows: 7.0,
            ..Prefs::default()
        })
        .unwrap();
        let loaded: Prefs = serde_json::from_str(&saved).unwrap();
        assert_eq!(loaded.chat_composer_rows_clamped(), 7);
        // 手改过界的值钳回可选区间。
        let low: Prefs = serde_json::from_str(r#"{"chat_composer_rows": 0}"#).unwrap();
        assert_eq!(low.chat_composer_rows_clamped(), COMPOSER_ROWS_MIN);
        let high: Prefs =
            serde_json::from_str(r#"{"chat_composer_rows": 999}"#).unwrap();
        assert_eq!(high.chat_composer_rows_clamped(), COMPOSER_ROWS_MAX);
    }

    #[test]
    fn chat_font_size_defaults_to_body_size_and_clamps() {
        // 老的 prefs.json 没有这个字段：默认 12px（对话正文一直用的字号）。
        let old: Prefs = serde_json::from_str(r#"{"chat_history_limit": 12}"#).unwrap();
        assert_eq!(old.chat_font_size_clamped(), CHAT_FONT_SIZE_DEFAULT);
        // 写出去读回来仍是同一个字号（重启后不丢）。
        let saved = serde_json::to_string(&Prefs {
            chat_font_size: 16.0,
            ..Prefs::default()
        })
        .unwrap();
        let loaded: Prefs = serde_json::from_str(&saved).unwrap();
        assert_eq!(loaded.chat_font_size_clamped(), 16.0);
        // 手改过界的值钳回可选区间。
        let low: Prefs = serde_json::from_str(r#"{"chat_font_size": 2.0}"#).unwrap();
        assert_eq!(low.chat_font_size_clamped(), CHAT_FONT_SIZE_MIN);
        let high: Prefs = serde_json::from_str(r#"{"chat_font_size": 999.0}"#).unwrap();
        assert_eq!(high.chat_font_size_clamped(), CHAT_FONT_SIZE_MAX);
        // 非数字（NaN / Infinity）按默认值，不能让字号算出 NaN 尺寸。
        let nan = Prefs {
            chat_font_size: f32::NAN,
            ..Prefs::default()
        };
        assert_eq!(nan.chat_font_size_clamped(), CHAT_FONT_SIZE_DEFAULT);
        let inf = Prefs {
            chat_font_size: f32::INFINITY,
            ..Prefs::default()
        };
        assert_eq!(inf.chat_font_size_clamped(), CHAT_FONT_SIZE_DEFAULT);
    }

    #[test]
    fn artifacts_dir_is_isolated_per_project() {
        // Same folder name in different places must not share artifacts.
        let a = project_slug("/home/me/a/app");
        let b = project_slug("/home/me/b/app");
        assert_ne!(a, b);
        assert!(a.starts_with("app-"), "slug: {a}");
        // A remote project key resolves to its own folder too.
        let remote = project_slug("ssh://dev-box/home/dev/app");
        assert_ne!(remote, a);
        assert!(remote.starts_with("app-"), "slug: {remote}");
        // Path separators and spaces never leak into the folder name.
        let spaced = project_slug("/home/me/my app/x");
        assert!(!spaced.contains('/') && !spaced.contains(' '), "slug: {spaced}");
        // The directory itself lives under ~/.aiapp/artifacts/<slug>.
        let dir = project_artifacts_dir("/home/me/a/app");
        assert!(dir.ends_with(&a));
        assert_eq!(
            dir.parent().map(|p| p.to_path_buf()),
            Some(artifacts_root())
        );
    }

    #[test]
    fn unreadable_prefs_file_is_backed_up_instead_of_lost() {
        let dir = std::env::temp_dir().join(format!(
            "aiapp-prefs-corrupt-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("prefs.json");
        // A file that carries the user's hosts but cannot be deserialized.
        let raw = r#"{"hosts": [{"name": "dev-box", "port": "22"}], "models": []}"#;
        fs::write(&path, raw).unwrap();

        let loaded = load_prefs_from(&path);
        assert!(loaded.hosts.is_empty());
        // The original text survives next to the file so it can be recovered.
        let backup = dir.join("prefs.json.corrupt.bak");
        assert_eq!(fs::read_to_string(&backup).unwrap(), raw);
        // ...and the next save no longer loses it.
        save_prefs_to(&path, &loaded).unwrap();
        assert_eq!(fs::read_to_string(&backup).unwrap(), raw);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn ephemeral_runs_never_write_the_config_dir() {
        // 下面会改进程级环境变量 `AIAPP_CONFIG_DIR`：别的测试也可能在读写
        // `config_dir()`，先拿锁串起来。
        let _guard = lock_config_dir();
        let dir = std::env::temp_dir().join(format!(
            "aiapp-prefs-ephemeral-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("prefs.json");
        let mut prefs = Prefs::default();
        prefs.upsert_host(HostConfig {
            name: "dev-box".into(),
            host: "10.12.0.8".into(),
            ..Default::default()
        });
        save_prefs_to(&path, &prefs).unwrap();
        let before = fs::read_to_string(&path).unwrap();

        // Point the process at the temp dir and start an ephemeral run.
        let previous_dir = std::env::var_os("AIAPP_CONFIG_DIR");
        std::env::set_var("AIAPP_CONFIG_DIR", &dir);
        set_ephemeral(true);
        let _ = save_prefs(&Prefs::default());
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
        set_ephemeral(false);

        // A normal run still saves.
        let _ = save_prefs(&Prefs::default());
        assert_eq!(load_prefs_from(&path).hosts.len(), 0);
        match previous_dir {
            Some(dir) => std::env::set_var("AIAPP_CONFIG_DIR", dir),
            None => std::env::remove_var("AIAPP_CONFIG_DIR"),
        }
        let _ = fs::remove_dir_all(dir);
    }
}
