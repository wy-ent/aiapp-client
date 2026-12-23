//! Local UI preferences and launch options.
//!
//! Mode is only a local UI preference: apps, conversations, storage and model
//! configuration are shared between the two modes and switching never copies or
//! resets data. Preferences live in `~/.config/aiapp/prefs.json`.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::i18n::tr;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UiMode {
    #[default]
    Normal,
    Developer,
}

impl UiMode {
    pub fn label(self) -> &'static str {
        match self {
            UiMode::Normal => tr("普通模式", "Normal mode"),
            UiMode::Developer => tr("开发者模式", "Developer mode"),
        }
    }
}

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

/// Light / dark color theme.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    #[default]
    Light,
    Dark,
}

impl ThemeMode {
    pub const ALL: [ThemeMode; 2] = [ThemeMode::Light, ThemeMode::Dark];

    pub fn label(self) -> &'static str {
        match self {
            ThemeMode::Light => tr("浅色", "Light"),
            ThemeMode::Dark => tr("深色", "Dark"),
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
}

fn default_models() -> Vec<ModelConfig> {
    vec![ModelConfig {
        id: "deepseek".to_string(),
        name: "DeepSeek".to_string(),
        provider: "DeepSeek".to_string(),
        base_url: "https://api.deepseek.com/v1".to_string(),
        api_key: String::new(),
        model: "deepseek-chat".to_string(),
        context_size: 128_000,
        reasoning_effort: ReasoningEffort::Medium,
        vision: false,
    }]
}

fn default_active_model() -> Option<String> {
    Some("deepseek".to_string())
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
    pub auto_save: bool,
    pub code_font_size: f32,
    pub terminal_line_height: f32,
    pub shell: String,
    pub show_indent: bool,
    pub last_workspace: Option<String>,
    pub hosts: Vec<HostConfig>,
    #[serde(default = "default_models")]
    pub models: Vec<ModelConfig>,
    #[serde(default = "default_active_model")]
    pub active_model: Option<String>,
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
            auto_save: true,
            code_font_size: 13.0,
            terminal_line_height: 1.5,
            shell: "跟随系统".to_string(),
            show_indent: true,
            last_workspace: None,
            hosts: Vec::new(),
            models: default_models(),
            active_model: default_active_model(),
        }
    }
}

impl Prefs {
    pub fn upsert_host(&mut self, host: HostConfig) {
        if let Some(existing) = self.hosts.iter_mut().find(|h| h.name == host.name) {
            *existing = host;
        } else {
            self.hosts.push(host);
        }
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
}

impl Default for LaunchOptions {
    fn default() -> Self {
        Self {
            show_mode_select: false,
            forced_mode: None,
            workspace: None,
            load_credentials: true,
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
        let mut index = 0;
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

pub fn prefs_path() -> PathBuf {
    config_dir().join("prefs.json")
}

pub fn load_prefs_from(path: &Path) -> Prefs {
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Prefs>(&text).ok())
        .unwrap_or_default()
}

pub fn load_prefs() -> Prefs {
    load_prefs_from(&prefs_path())
}

pub fn save_prefs_to(path: &Path, prefs: &Prefs) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(prefs)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
    fs::write(path, text)
}

pub fn save_prefs(prefs: &Prefs) -> std::io::Result<()> {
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
}
