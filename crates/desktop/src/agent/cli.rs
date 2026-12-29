//! 外部 CLI 智能体：把这条消息交给本机的一个命令行智能体（Codex、Claude Code…）
//! 执行，把它的输出流式显示在对话里。
//!
//! 客户端只做三件事：把消息递进去（参数里的 `{prompt}` 或 stdin）、把输出搬进对话、
//! 以及能随时停掉子进程。工具权限由命令行自己管，客户端不再拦。
//!
//! 目录结构：
//! * 本文件：`locate`（在 PATH 里找可执行文件）/ `detect`（找 + 取版本）/
//!   `split_args`（拆参数行）/ `run`（跑一条消息）/ `models`（取 CLI 自己的模型清单，
//!   目前只有 Codex 报得出来）/ `with_model_arg`（把选中的模型写进参数行）/
//!   `with_json_arg` + `parse_event_line`（codex 的 `exec --json` 事件流：思考、工具项、
//!   正文与 `turn.completed` 的用量）
//!
//! 过程显示：报事件流的 CLI（codex）每一步都按内置模型那一套进度报给 UI（[`Timeline`]：
//! 思考进思考面板、命令 / 改文件进工具卡片、回复进正文）；只有一段原始输出的 CLI 仍旧
//! 流式写进一张「外部 CLI」卡片里。

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use crate::agent::{AgentResult, Progress, ProgressSink};
use crate::core::prefs::AgentProfile;
use crate::model::api;

/// 检测到的一个外部 CLI：可执行文件在哪 + 版本（`--version` 的第一行）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliDetect {
    pub path: PathBuf,
    pub version: String,
}

/// 一条外部 CLI 消息的默认超时（秒）。
pub const DEFAULT_TIMEOUT_SECS: u64 = 600;
/// 超时检查的间隔（毫秒）。
const POLL_MS: u64 = 100;
/// 失败时附带的 stderr 尾巴（字符数）。
const STDERR_TAIL_CHARS: usize = 2000;
/// 检测版本时最多等多久（秒）。
const DETECT_TIMEOUT_SECS: u64 = 3;

/// 这个路径是不是可执行文件（Unix 看执行位；其它系统只看文件存在）。
fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .map(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// 展开开头的 `~`（`~/x` / 单个 `~`），其余原样返回。
fn expand_home(raw: &str) -> PathBuf {
    let raw = raw.trim();
    if raw == "~" {
        return crate::core::prefs::home_dir();
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        return crate::core::prefs::home_dir().join(rest);
    }
    PathBuf::from(raw)
}

/// 在 PATH 里找一个可执行文件；带 `/` 的按路径直接看。
pub fn locate(program: &str) -> Option<PathBuf> {
    let program = program.trim();
    if program.is_empty() {
        return None;
    }
    if program.contains('/') {
        let path = expand_home(program);
        return is_executable(&path).then_some(path);
    }
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        let candidate = dir.join(program);
        if is_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// 跑一个短命令取输出（`--version` 这类），超时就杀掉返回 `None`。
fn capture_output(path: &Path, args: &[&str], timeout: Duration) -> Option<String> {
    let mut child = crate::core::process::command(path)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if started.elapsed() > timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => return None,
        }
    }
    let output = child.wait_with_output().ok()?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if !stdout.is_empty() {
        return Some(stdout);
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    (!stderr.is_empty()).then_some(stderr)
}

/// 检测一个外部 CLI：在 PATH 里找不到就是 `None`；找到就顺手取版本。
pub fn detect(program: &str) -> Option<CliDetect> {
    let path = locate(program)?;
    let version = capture_output(
        &path,
        &["--version"],
        Duration::from_secs(DETECT_TIMEOUT_SECS),
    )
    .map(|text| {
        let line = text.lines().next().unwrap_or_default().trim().to_string();
        line.chars().take(60).collect::<String>()
    })
    .filter(|line| !line.is_empty())
    .unwrap_or_default();
    Some(CliDetect { path, version })
}

/// 一个外部 CLI 模型（清单里的一项）：`slug` 是传给 CLI 的名字（`-m <slug>`），
/// `name` 是给人看的显示名（拿不到显示名时就是 `slug`），`context_window` 是
/// 这个模型的上下文窗口（已按 `effective_context_window_percent` 折算成有效窗口；
/// 清单里没写就是 0 = 不知道）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliModel {
    pub slug: String,
    pub name: String,
    pub context_window: u64,
}

/// 取模型清单最多的等待时间（秒）。`codex debug models` 本机实测 0.1 秒左右，
/// 留宽一点给慢机器，但别让界面等太久。
const MODELS_TIMEOUT_SECS: u64 = 10;

/// 进程级的模型清单缓存：按可执行文件路径存。取一次就够了（清单跟着 CLI 的安装
/// 走，不会每轮对话都变），第二次打开下拉直接读缓存。
fn models_cache() -> &'static Mutex<HashMap<String, Vec<CliModel>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Vec<CliModel>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 这个可执行文件对应的 CLI 种类：按文件名认（`codex`、`/opt/homebrew/bin/codex`、
/// Windows 下的 `codex.exe` 都算 codex）。
fn program_name(program: &str) -> String {
    let raw = program.trim();
    let file = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    file.strip_suffix(".exe").unwrap_or(file).to_ascii_lowercase()
}

/// 把 `codex debug models` 输出的模型目录解析成清单：取 `slug` 与 `display_name`，
/// 只要 `visibility` 是 `list`（或没写）的模型；缺 `slug` 的项跳过。不是 JSON、
/// 或者没有 `models` 数组时返回 `None`（让调用方给出「取不到清单」的说法）。
pub fn parse_model_catalog(output: &str) -> Option<Vec<CliModel>> {
    let start = output.find('{')?;
    let value: serde_json::Value = serde_json::from_str(&output[start..]).ok()?;
    let items = value.get("models")?.as_array()?;
    let mut out: Vec<CliModel> = Vec::new();
    for item in items {
        let Some(slug) = item.get("slug").and_then(|v| v.as_str()) else {
            continue;
        };
        let slug = slug.trim();
        if slug.is_empty() {
            continue;
        }
        let visibility = item
            .get("visibility")
            .and_then(|v| v.as_str())
            .unwrap_or("list");
        if visibility != "list" {
            continue;
        }
        let display = item
            .get("display_name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(slug);
        if out.iter().any(|model| model.slug == slug) {
            continue;
        }
        out.push(CliModel {
            slug: slug.to_string(),
            name: display.to_string(),
            context_window: catalog_context_window(item),
        });
    }
    Some(out)
}

/// 模型目录里一项的上下文窗口：`context_window` 按 `effective_context_window_percent`
/// 折算（codex 的 272000 × 95% = 258400，也就是它自己拿来算「还剩多少」的数）。
/// 没写窗口就是 0。
fn catalog_context_window(item: &serde_json::Value) -> u64 {
    let window = item
        .get("context_window")
        .and_then(|value| value.as_u64())
        .unwrap_or(0);
    if window == 0 {
        return 0;
    }
    let percent = item
        .get("effective_context_window_percent")
        .and_then(|value| value.as_u64())
        .filter(|percent| *percent > 0 && *percent <= 100)
        .unwrap_or(100);
    window.saturating_mul(percent) / 100
}

/// 取一个外部 CLI 自己报出来的模型清单（带缓存）。目前只有 Codex 有这个命令
/// （`codex debug models`）；别的 CLI 没有统一的清单入口，返回的错误文案里说清楚。
pub fn models(program: &str) -> Result<Vec<CliModel>, String> {
    let program = program.trim();
    if program.is_empty() {
        return Err(crate::ui::i18n::tr(
            "这个外部 CLI 智能体还没填可执行文件",
            "This external CLI agent has no executable configured",
        )
        .to_string());
    }
    let located = locate(program).ok_or_else(|| {
        crate::trf!(
            "找不到外部 CLI：{program}",
            "External CLI not found: {program}"
        )
    })?;
    let key = located.to_string_lossy().to_string();
    if let Ok(cache) = models_cache().lock() {
        if let Some(cached) = cache.get(&key) {
            return Ok(cached.clone());
        }
    }
    if program_name(program) != "codex" {
        return Err(crate::ui::i18n::tr(
            "这个外部 CLI 不提供模型清单，模型由它自己决定",
            "This external CLI does not list its models; it decides on its own",
        )
        .to_string());
    }
    let output = capture_output(
        &located,
        &["debug", "models"],
        Duration::from_secs(MODELS_TIMEOUT_SECS),
    )
    .ok_or_else(|| {
        crate::ui::i18n::tr(
            "没取到模型清单：codex debug models 没有输出",
            "No model list: codex debug models printed nothing",
        )
        .to_string()
    })?;
    let parsed = parse_model_catalog(&output).ok_or_else(|| {
        crate::ui::i18n::tr(
            "没取到模型清单：codex debug models 的输出不是模型目录",
            "No model list: the output of codex debug models is not a model catalog",
        )
        .to_string()
    })?;
    if parsed.is_empty() {
        return Err(crate::ui::i18n::tr(
            "模型清单是空的：codex 的模型目录里没有可选的模型",
            "The model list is empty: the codex catalog has no selectable models",
        )
        .to_string());
    }
    if let Ok(mut cache) = models_cache().lock() {
        cache.insert(key, parsed.clone());
    }
    Ok(parsed)
}

/// 只读缓存：这个可执行文件已经取过的模型清单（没取过是 `None`，渲染时不去
/// 启动子进程）。
pub fn cached_models(program: &str) -> Option<Vec<CliModel>> {
    let located = locate(program)?;
    let key = located.to_string_lossy().to_string();
    models_cache().lock().ok()?.get(&key).cloned()
}

/// codex 自己配的默认模型：`$CODEX_HOME/config.toml`（没设就是 `~/.codex/config.toml`）
/// 里的 `model = "..."`。对话里没在模型下拉选模型时用它去模型清单里查上下文窗口
/// （窗口大小只有模型清单知道）。读不到 / 没写就是 `None`。只认第一个 `model =`
/// 那一行（后面的 `[profiles.xxx]` 里同名的键不算）。
pub fn default_codex_model() -> Option<String> {
    static CACHE: OnceLock<Option<String>> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            let dir = match std::env::var_os("CODEX_HOME") {
                Some(home) if !home.is_empty() => PathBuf::from(home),
                _ => crate::core::prefs::home_dir().join(".codex"),
            };
            let text = std::fs::read_to_string(dir.join("config.toml")).ok()?;
            parse_default_model(&text)
        })
        .clone()
}

/// 从一份 `config.toml` 里取出默认模型名（第一个 `model = "..."`）。纯函数，便于测试。
fn parse_default_model(toml: &str) -> Option<String> {
    for line in toml.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        let Some(rest) = line.strip_prefix("model") else {
            continue;
        };
        // `model = "x"` 才算：`model_xxx = 1` 这种别的键不算。
        let Some(rest) = rest.trim_start().strip_prefix('=') else {
            continue;
        };
        let value = rest.trim();
        let value = match value.find('#') {
            Some(at) => value[..at].trim(),
            None => value,
        };
        let value = value.trim_matches(|ch| ch == '"' || ch == '\'').trim();
        if !value.is_empty() {
            return Some(value.to_string());
        }
    }
    None
}

/// 这个 CLI 的 stdout 是不是 codex 的 JSONL 事件流（`exec --json`）。只有 codex
/// 认 `--json` 这个开关（挂在 `exec` 子命令上），别的 CLI 不碰。
pub fn supports_json_events(program: &str) -> bool {
    program_name(program) == "codex"
}

/// 给参数行补上 `--json`（纯函数）：codex 的 `exec` 子命令才认这个开关，所以只有
/// 参数行里有 `exec` 且没写 `--json` 时才插在 `exec` 后面；别的写法原样返回
/// （宁可拿不到用量，也不要把参数行改坏）。
pub fn with_json_arg(mut args: Vec<String>) -> Vec<String> {
    if args.iter().any(|arg| arg == "--json") {
        return args;
    }
    let Some(exec) = args.iter().position(|arg| arg == "exec") else {
        return args;
    };
    args.insert(exec + 1, "--json".to_string());
    args
}

/// 指定的模型参数怎么写给这个 CLI：`None` = 这个 CLI 不认（也就不会去注入）。
pub fn model_flag(program: &str) -> Option<&'static str> {
    match program_name(program).as_str() {
        "codex" | "gemini" | "qwen" => Some("-m"),
        "claude" | "cursor-agent" | "aider" => Some("--model"),
        _ => None,
    }
}

/// 把选中的模型写进参数行（纯函数）：
/// * `model` 为 `None` / 空 → 原样返回；
/// * 参数里已经有 `-m` / `--model`（或 `--model=x`）→ 把它的值换掉（同一个开关写两遍
///   codex 会直接报「cannot be used multiple times」）；
/// * 没有 → 插在 `{prompt}` 之前（没有 `{prompt}` 就追加到末尾）。
pub fn with_model_arg(mut args: Vec<String>, flag: &str, model: Option<&str>) -> Vec<String> {
    let Some(model) = model.map(str::trim).filter(|text| !text.is_empty()) else {
        return args;
    };
    let prefix = format!("{flag}=");
    for index in 0..args.len() {
        if args[index] == flag {
            if index + 1 < args.len() && !args[index + 1].contains("{prompt}") {
                args[index + 1] = model.to_string();
            } else {
                args.insert(index + 1, model.to_string());
            }
            return args;
        }
        if args[index].starts_with(&prefix) {
            args[index] = format!("{flag}={model}");
            return args;
        }
    }
    let at = args
        .iter()
        .position(|arg| arg.contains("{prompt}"))
        .unwrap_or(args.len());
    args.insert(at, model.to_string());
    args.insert(at, flag.to_string());
    args
}

/// 拆参数行：按空白拆，支持单 / 双引号（引号里的空白不拆）与反斜杠转义。
/// 没闭合的引号按到行尾处理（不报错——用户写到一半也得能跑）。
pub fn split_args(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut started = false;
    let mut quote: Option<char> = None;
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                } else if ch == '\\' && q == '"' {
                    if let Some(next) = chars.next() {
                        current.push(next);
                    }
                } else {
                    current.push(ch);
                }
            }
            None => match ch {
                '"' | '\'' => {
                    quote = Some(ch);
                    started = true;
                }
                '\\' => {
                    if let Some(next) = chars.next() {
                        current.push(next);
                        started = true;
                    }
                }
                c if c.is_whitespace() => {
                    if started {
                        out.push(std::mem::take(&mut current));
                        started = false;
                    }
                }
                c => {
                    current.push(c);
                    started = true;
                }
            },
        }
    }
    if started {
        out.push(current);
    }
    out
}

/// 解析一条 `KEY=VALUE` 环境变量；没有 `=` 或 key 为空时返回 `None`。
fn parse_env_entry(raw: &str) -> Option<(String, String)> {
    let raw = raw.trim();
    let (key, value) = raw.split_once('=')?;
    let key = key.trim();
    if key.is_empty() {
        return None;
    }
    Some((key.to_string(), value.to_string()))
}

/// 这条消息的工作目录：档案里填了就用它（展开 `~`），否则用工作区根目录。
fn working_dir(profile: &AgentProfile, root: Option<&Path>) -> Result<PathBuf, String> {
    let raw = profile.cli.workdir.trim();
    if !raw.is_empty() {
        let path = expand_home(raw);
        if !path.is_dir() {
            return Err(crate::trf!(
                "工作目录不存在：{}",
                "Working directory does not exist: {}",
                path.display()
            ));
        }
        return Ok(path);
    }
    match root {
        Some(root) if root.is_dir() => Ok(root.to_path_buf()),
        _ => Err(crate::ui::i18n::tr(
            "外部 CLI 智能体只支持本地工作区（远程工作区没有本地目录）",
            "External CLI agents only support local workspaces (a remote workspace has no local directory)",
        )
        .to_string()),
    }
}

/// 取一段尾巴（字符数上限），用于失败时附带的 stderr。
fn tail_chars(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    text.chars().skip(count - max).collect()
}

/// codex `exec --json` 的一行事件（JSONL）。不认识的字段一概不较真：这个格式跟着
/// codex 的版本走，多一个少一个键不该让客户端出问题。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CliEvent {
    /// 助手说的话（`agent_message` 项）：这条回复的正文。
    Message(String),
    /// 思考（`reasoning` 项）。
    Reasoning(String),
    /// 命令刚开始跑（`item.started` 的 `command_execution`）：命令已经知道、输出还没有。
    CommandStarted { command: String },
    /// 跑完了一条命令（`item.completed` 的 `command_execution`）。
    Command {
        command: String,
        output: String,
        exit_code: Option<i64>,
    },
    /// 改了一批文件（`file_change` 项）。
    FileChanges { paths: Vec<String> },
    /// 其他工具项（`web_search` / `mcp_tool_call` / `todo_list` …）：`name` 是 codex 的项
    /// 类型名，`detail` 是它带的那句说明（关键词 / 消息）；也用来数这一轮做了几次模型
    /// 调用。
    ToolItem { name: String, detail: String },
    /// `turn.completed`：这一轮的**累计**用量（一轮里几次模型调用的输入 / 输出之和）。
    Usage {
        input_tokens: u64,
        cached_tokens: u64,
        output_tokens: u64,
        reasoning_tokens: u64,
    },
    /// `turn.failed` / `error`：这一轮失败了。
    Failed(String),
    /// 其余事件（`thread.started` / `turn.started` / 别的项的 `item.started` /
    /// `item.updated`…）：不产生可见输出。
    Ignored,
}

fn json_u64(value: &serde_json::Value, key: &str) -> u64 {
    value.get(key).and_then(|value| value.as_u64()).unwrap_or(0)
}

fn json_text(item: &serde_json::Value) -> String {
    item.get("text")
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .to_string()
}

/// codex 项的类型名（`agent_message` / `reasoning` / `command_execution` …；老版本叫
/// `item_type`，两个都认）。
fn item_type(item: &serde_json::Value) -> &str {
    item.get("type")
        .or_else(|| item.get("item_type"))
        .and_then(|value| value.as_str())
        .unwrap_or("")
}

/// 不认识的工具项里能拿出来给人看的那句话：`query`（web_search）/ `message`（error）
/// / `text`，都没有就是空串。
fn tool_item_detail(item: &serde_json::Value) -> String {
    for key in ["query", "message", "text"] {
        if let Some(text) = item.get(key).and_then(|value| value.as_str()) {
            let text = text.trim();
            if !text.is_empty() {
                return text.to_string();
            }
        }
    }
    String::new()
}

/// `item.started` 里的那一项：只有命令值得先亮出来（对话里马上就能看到在跑哪条命令）；
/// 别的项等 `item.completed` 再画，一条命令不至于出现两张卡片。
fn item_started_event(item: &serde_json::Value) -> CliEvent {
    match item_type(item) {
        "command_execution" => CliEvent::CommandStarted {
            command: item
                .get("command")
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .to_string(),
        },
        _ => CliEvent::Ignored,
    }
}

/// `item.completed` 里的那一项：按 `type` 分类。
fn item_event(item: &serde_json::Value) -> CliEvent {
    match item_type(item) {
        "agent_message" => CliEvent::Message(json_text(item)),
        "reasoning" => CliEvent::Reasoning(json_text(item)),
        "command_execution" => CliEvent::Command {
            command: item
                .get("command")
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .trim()
                .to_string(),
            output: item
                .get("aggregated_output")
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .to_string(),
            exit_code: item.get("exit_code").and_then(|value| value.as_i64()),
        },
        "file_change" => {
            let paths = item
                .get("changes")
                .and_then(|value| value.as_array())
                .map(|changes| {
                    changes
                        .iter()
                        .filter_map(|change| change.get("path").and_then(|v| v.as_str()))
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            CliEvent::FileChanges { paths }
        }
        "" => CliEvent::Ignored,
        _ => CliEvent::ToolItem {
            name: item_type(item).to_string(),
            detail: tool_item_detail(item),
        },
    }
}

/// 失败事件里的那句话：`{"message":…}` 或 `{"error":{"message":…}}`，都认。
fn failure_text(value: &serde_json::Value) -> String {
    value
        .get("message")
        .and_then(|v| v.as_str())
        .or_else(|| {
            value
                .get("error")
                .and_then(|error| error.get("message"))
                .and_then(|v| v.as_str())
        })
        .unwrap_or("")
        .to_string()
}

/// 解析 codex `exec --json` 的一行 stdout。不是 JSON 事件（根本不是 JSON、或者没有
/// `type` 字符串）时返回 `None`：那行照普通文本显示（老版本 / 别的 CLI 的输出）。
pub fn parse_event_line(line: &str) -> Option<CliEvent> {
    let trimmed = line.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    let kind = value.get("type")?.as_str()?;
    Some(match kind {
        "item.started" => match value.get("item") {
            Some(item) => item_started_event(item),
            None => CliEvent::Ignored,
        },
        "item.completed" => match value.get("item") {
            Some(item) => item_event(item),
            None => CliEvent::Ignored,
        },
        "turn.completed" => {
            let usage = value.get("usage").cloned().unwrap_or(serde_json::Value::Null);
            CliEvent::Usage {
                input_tokens: json_u64(&usage, "input_tokens"),
                cached_tokens: json_u64(&usage, "cached_input_tokens"),
                output_tokens: json_u64(&usage, "output_tokens"),
                reasoning_tokens: json_u64(&usage, "reasoning_output_tokens"),
            }
        }
        "turn.failed" | "error" => CliEvent::Failed(failure_text(&value)),
        _ => CliEvent::Ignored,
    })
}

/// 一轮 codex JSONL 事件流攒下来的东西：正文、思考、失败信息与用量。时间线上画什么
/// 不归它管（那是 [`Timeline`] 的事），它只管这一轮最后要落进对话记录的东西。
#[derive(Default)]
struct EventStream {
    /// `agent_message` 项：这一轮里助手说过的话（最后一条是正文）。
    messages: Vec<String>,
    /// `reasoning` 项：思考内容。
    reasoning: Vec<String>,
    /// `turn.failed` / `error` 里的话。
    errors: Vec<String>,
    /// 工具项（命令 / 改文件 / 其他工具）数 + 回复数：拿来估这一轮的模型调用次数。
    tool_items: u64,
    replies: u64,
    /// `turn.completed` 报回来的累计用量。
    total: api::Usage,
    /// 收到过 `turn.completed` 的 usage（用来区分「用了 0 token」和「没报」）。
    reported: bool,
}

impl EventStream {
    /// 收一条事件，攒进这一轮的结果里。
    fn absorb(&mut self, event: &CliEvent) {
        match event {
            CliEvent::Message(text) => {
                self.replies += 1;
                if !text.trim().is_empty() {
                    self.messages.push(text.clone());
                }
            }
            CliEvent::Reasoning(text) => {
                if !text.trim().is_empty() {
                    self.reasoning.push(text.clone());
                }
            }
            CliEvent::Command { .. } | CliEvent::FileChanges { .. } | CliEvent::ToolItem { .. } => {
                self.tool_items += 1;
            }
            // 命令刚开始跑：还没跑完，不算一次模型调用（跑完的 `Command` 才算）。
            CliEvent::CommandStarted { .. } | CliEvent::Ignored => {}
            CliEvent::Usage {
                input_tokens,
                cached_tokens,
                output_tokens,
                reasoning_tokens,
            } => {
                self.reported = true;
                self.total.add(&api::Usage {
                    prompt_tokens: *input_tokens,
                    completion_tokens: *output_tokens,
                    total_tokens: input_tokens.saturating_add(*output_tokens),
                    cached_tokens: *cached_tokens,
                    reasoning_tokens: *reasoning_tokens,
                });
            }
            CliEvent::Failed(message) => {
                if !message.trim().is_empty() {
                    self.errors.push(message.clone());
                }
            }
        }
    }

    /// 这条回复的正文：最后一条 `agent_message`（前面那些已经作为时间线里各轮的
    /// 正文显示过了，不重复写进正文）；`turn.failed` / `error` 里的那句话并进来，
    /// 让用户看到为什么停了。
    fn body(&self) -> String {
        let mut body = self.messages.last().cloned().unwrap_or_default();
        if !self.errors.is_empty() {
            let errors = self.errors.join("\n");
            body = if body.is_empty() {
                errors
            } else {
                format!("{body}\n\n{errors}")
            };
        }
        body
    }

    /// 这一轮做了几次模型调用（估算）：每完成一个工具项算一次，最后那条回复算一次。
    /// 至少 1（codex 最后总会交一句话，哪怕没跑工具）。
    fn model_calls(&self) -> u64 {
        (self.tool_items + self.replies).max(1)
    }

    /// 把这一轮的累计用量摊成「一次请求」的用量。codex `exec` 只报累计值（一轮里的
    /// 几次模型调用的输入 / 输出都加在一起），而上下文占用看的是单次请求的大小，
    /// 所以按这一轮的模型调用次数平摊。
    fn request_usage(&self) -> api::Usage {
        let calls = self.model_calls();
        api::Usage {
            prompt_tokens: self.total.prompt_tokens / calls,
            completion_tokens: self.total.completion_tokens / calls,
            total_tokens: self.total.total_tokens / calls,
            cached_tokens: self.total.cached_tokens / calls,
            reasoning_tokens: self.total.reasoning_tokens / calls,
        }
    }
}

/// 收一行 stdout：codex 的事件交给 `stream`（这一轮的结果）和 `timeline`（对话里的
/// 时间线），别的照原样进 `stdout_text`。返回要流进「外部 CLI」卡片的文本——只有不报
/// 事件流的 CLI 才有那张卡片，codex 的每一步都各自成卡片。
fn stdout_line(
    line: &str,
    json_events: bool,
    stdout_text: &mut String,
    stream: &mut EventStream,
    saw_event: &mut bool,
    timeline: &mut Timeline,
) -> Option<String> {
    if json_events {
        match parse_event_line(line) {
            Some(event) => {
                *saw_event = true;
                stream.absorb(&event);
                timeline.emit(&event);
            }
            // 不是事件行（codex 的告警之类）：先攒着，一行事件都没有的话它就是正文。
            None => {
                stdout_text.push_str(line);
                stdout_text.push('\n');
            }
        }
        return None;
    }
    let chunk = format!("{line}\n");
    stdout_text.push_str(&chunk);
    Some(chunk)
}

/// codex 的事件流 → 对话里的时间线。
///
/// codex 每做完一步就报一个项（思考 / 命令 / 改文件 / 回复），客户端按内置模型那一套
/// 进度报给 UI：思考进思考面板、命令与改文件进工具卡片、回复进正文，而不是统统收进
/// 一张「外部 CLI」卡片里。一个项算一轮（codex 做一个项就是一次模型调用），所以碰到
/// 新的一项时先报 `CallingModel`，把上一轮收尾。
struct Timeline<'a> {
    progress: &'a ProgressSink,
    /// 状态行里的模型名（`正在调用模型（第 2 轮 · gpt-5.4）…`）；不知道就是空串。
    model: String,
    /// 已经开到第几轮（0 = 还没开）。
    round: usize,
    /// 这一轮已经报过东西：下一项得先把这一轮收尾，再开新的一轮。
    dirty: bool,
}

impl<'a> Timeline<'a> {
    fn new(progress: &'a ProgressSink, model: Option<&str>) -> Self {
        Self {
            progress,
            model: model.unwrap_or_default().trim().to_string(),
            round: 0,
            dirty: false,
        }
    }

    /// 开一轮（`round` 从 1 起），状态行换成「正在调用模型（第 N 轮…）」。这一轮还什么都
    /// 没报过（刚启动那一次）时不用再开。
    fn begin(&mut self) {
        if self.round > 0 && !self.dirty {
            return;
        }
        self.round += 1;
        self.dirty = false;
        (self.progress)(Progress::CallingModel {
            round: self.round,
            model: self.model.clone(),
        });
    }

    /// 把一项 codex 事件报成时间线上的一步。
    fn emit(&mut self, event: &CliEvent) {
        match event {
            CliEvent::Reasoning(text) if !text.trim().is_empty() => {
                self.begin();
                self.dirty = true;
                (self.progress)(Progress::ReasoningDelta { text: text.clone() });
            }
            CliEvent::Message(text) if !text.trim().is_empty() => {
                self.begin();
                self.dirty = true;
                (self.progress)(Progress::ContentDelta { text: text.clone() });
            }
            CliEvent::CommandStarted { command } => {
                self.begin();
                self.dirty = true;
                let (name, detail, category) = command_step(command);
                (self.progress)(Progress::RunningTool {
                    name,
                    detail,
                    category,
                });
            }
            // 命令跑完了：换掉刚亮出来的那张占位卡片（不另开一轮 —— 它就是这一轮的东西）。
            CliEvent::Command {
                command,
                output,
                exit_code,
            } => {
                self.dirty = true;
                (self.progress)(Progress::ToolDone {
                    trace: command_trace(command, output, *exit_code),
                });
            }
            CliEvent::FileChanges { paths } if !paths.is_empty() => {
                self.begin();
                self.dirty = true;
                for path in paths {
                    (self.progress)(Progress::ToolDone {
                        trace: file_change_trace(path),
                    });
                }
            }
            CliEvent::ToolItem { name, detail } => {
                self.begin();
                self.dirty = true;
                (self.progress)(Progress::ToolDone {
                    trace: tool_item_trace(name, detail),
                });
            }
            CliEvent::Reasoning(_)
            | CliEvent::Message(_)
            | CliEvent::FileChanges { .. }
            | CliEvent::Usage { .. }
            | CliEvent::Failed(_)
            | CliEvent::Ignored => {}
        }
    }
}

/// 去掉 codex 给命令套的那层 shell：`/bin/zsh -lc 'ls -la'` → `ls -la`。认得的是常见
/// shell 的 `-c` / `-lc`（短开关里带 `c`）+ 整段被引号包起来的脚本；不像这个形状就
/// 原样返回。
fn unwrap_shell_command(command: &str) -> String {
    let trimmed = command.trim();
    let mut parts = trimmed.splitn(3, char::is_whitespace);
    let (Some(shell), Some(flag), Some(script)) = (parts.next(), parts.next(), parts.next())
    else {
        return trimmed.to_string();
    };
    if !matches!(
        program_name(shell).as_str(),
        "sh" | "zsh" | "bash" | "dash" | "ksh" | "fish"
    ) {
        return trimmed.to_string();
    }
    if !flag.starts_with('-') || !flag.contains('c') {
        return trimmed.to_string();
    }
    unwrap_quotes(script.trim()).unwrap_or_else(|| trimmed.to_string())
}

/// 整段被一对引号包起来的脚本：`'ls -la'` → `ls -la`，`"ls -la"` → `ls -la`。引号里
/// 还夹着同种引号（`'a' ; 'b'`）就不算整段被包起来，返回 `None`。
fn unwrap_quotes(script: &str) -> Option<String> {
    let quote = script.chars().next()?;
    if quote != '\'' && quote != '"' {
        return None;
    }
    let inner = script[quote.len_utf8()..].strip_suffix(quote)?;
    if inner.contains(quote) {
        return None;
    }
    Some(inner.trim().to_string())
}

/// `run_command` 这一步：名字、状态行 / 卡片上的细节、以及验证命令的分类（编译 / 测试
/// / 类型检查 / lint）—— 和内置模型的 `run_command` 同一套口径。
fn command_step(command: &str) -> (String, String, Option<String>) {
    let raw = unwrap_shell_command(command);
    if let Some(label) = crate::agent::command_tools::verification_label(&raw) {
        let category = crate::agent::command_tools::verification_category();
        return ("run_command".to_string(), label, Some(category));
    }
    (
        "run_command".to_string(),
        crate::agent::short_command(&raw, crate::agent::MAX_COMMAND_DETAIL_CHARS),
        None,
    )
}

/// 一条命令跑完后的工具卡片：输出、非 0 退出码。`detail` 与 `RunningTool`
/// （[`command_step`]）同一套算法，UI 才认得出该把哪张占位卡片换成这一张。
fn command_trace(command: &str, output: &str, exit_code: Option<i64>) -> crate::chat::ToolTrace {
    let raw = unwrap_shell_command(command);
    let detail = command_step(command).1;
    let mut preview = output.trim_end().to_string();
    if let Some(code) = exit_code.filter(|code| *code != 0) {
        if !preview.is_empty() {
            preview.push('\n');
        }
        preview.push_str(&crate::trf!(
            "（退出码 {code}）",
            "(exit code {code})",
            code = code
        ));
    }
    crate::chat::ToolTrace::new("run_command", detail)
        .with_kind(crate::chat::ToolKind::Command)
        .with_target(raw)
        .with_preview(crate::agent::make_preview(&preview))
        .with_failed(exit_code.is_some_and(|code| code != 0))
}

/// codex 改过的一个文件：内置模型改文件时卡片里是 diff，codex 的事件流不报 diff，所以
/// 只标出改了哪个文件。
fn file_change_trace(path: &str) -> crate::chat::ToolTrace {
    crate::chat::ToolTrace::new("edit_file", path)
        .with_kind(crate::chat::ToolKind::Edit)
        .with_target(path)
        .with_preview(crate::trf!(
            "{path} 由外部 CLI 修改（命令行不提供 diff）",
            "{path} was changed by the external CLI (the CLI reports no diff)",
            path = path
        ))
}

/// 其他工具项（`web_search` / `mcp_tool_call` …）：卡片上写它的项类型和那句说明。
fn tool_item_trace(name: &str, detail: &str) -> crate::chat::ToolTrace {
    crate::chat::ToolTrace::new(name, detail)
        .with_kind(crate::chat::ToolKind::Other)
        .with_target(detail)
        .with_preview(detail)
}

/// 跑一条消息：启动外部 CLI、把它的输出流式报给 UI、等它结束。
///
/// * `root` 是工作区根目录（`None` 表示远程工作区：只有档案里显式填了工作目录才能跑）。
/// * `model` 是这条对话在模型下拉里选的模型（`None` = 由 CLI 自己决定），按这个 CLI
///   认的开关（见 [`model_flag`]）写进参数行；CLI 不认模型开关时忽略它。
/// * 取消时杀掉子进程并返回 [`api::REQUEST_CANCELLED`]（和模型请求同一个约定）。
/// * 退出码非 0 时把 stderr 的尾巴附在正文后面，让用户看到为什么失败。
pub fn run(
    profile: &AgentProfile,
    root: Option<&Path>,
    model: Option<&str>,
    prompt: &str,
    cancel: &AtomicBool,
    progress: &ProgressSink,
) -> Result<AgentResult, String> {
    let program = profile.program().to_string();
    if program.is_empty() {
        return Err(crate::ui::i18n::tr(
            "这个外部 CLI 智能体还没填可执行文件（设置 → 智能体）",
            "This external CLI agent has no executable configured (Settings → Agents)",
        )
        .to_string());
    }
    let located = locate(&program).ok_or_else(|| {
        crate::trf!(
            "找不到外部 CLI：{program}（设置 → 智能体 里检查可执行文件）",
            "External CLI not found: {program} (check the executable in Settings → Agents)"
        )
    })?;
    let cwd = working_dir(profile, root)?;
    let mut command = crate::core::process::command(&located);
    let mut prompt_in_args = false;
    let args = match model_flag(&program) {
        Some(flag) => with_model_arg(split_args(&profile.cli.args), flag, model),
        None => split_args(&profile.cli.args),
    };
    // codex 的 `exec` 认 `--json`：加上它这次运行才报得回用量（turn.completed）
    // 和结构化的输出，客户端据此统计上下文用量，正文也还是那句回复本身。
    let json_events = supports_json_events(&program);
    let args = if json_events {
        with_json_arg(args)
    } else {
        args
    };
    for arg in args {
        if arg.contains("{prompt}") {
            prompt_in_args = true;
            command.arg(arg.replace("{prompt}", prompt));
        } else {
            command.arg(arg);
        }
    }
    command.current_dir(&cwd);
    for entry in &profile.cli.env {
        if let Some((key, value)) = parse_env_entry(entry) {
            command.env(key, value);
        }
    }
    command
        .stdin(if prompt_in_args {
            Stdio::null()
        } else {
            Stdio::piped()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    // 报事件流的 CLI（codex）：每一步各自成卡片，一开始就把状态行换成「正在调用模型…」；
    // 别的 CLI 只有一段原始输出，仍旧流进一张「外部 CLI」卡片里。
    let timeline_model = if json_events {
        model.map(str::to_string).or_else(default_codex_model)
    } else {
        None
    };
    let mut timeline = Timeline::new(progress, timeline_model.as_deref());
    if json_events {
        timeline.begin();
    } else {
        progress(Progress::RunningTool {
            name: crate::ui::i18n::tr("外部 CLI", "External CLI").to_string(),
            detail: program.clone(),
            category: None,
        });
    }

    let mut child = command.spawn().map_err(|err| {
        crate::trf!(
            "启动外部 CLI 失败（{program}）：{err}",
            "Failed to start external CLI ({program}): {err}"
        )
    })?;
    if !prompt_in_args {
        if let Some(mut stdin) = child.stdin.take() {
            let text = prompt.to_string();
            // 子进程可能不读 stdin 就退出（例如参数写错）：忽略写入错误，
            // 真正的失败原因在退出码与 stderr 里。
            std::thread::spawn(move || {
                let _ = stdin.write_all(text.as_bytes());
                let _ = stdin.flush();
            });
        }
    }

    // 两路输出各自一条读线程，按行送回来；两路都关掉时通道自动断开。
    let (sender, receiver) = mpsc::channel::<(bool, String)>();
    if let Some(stdout) = child.stdout.take() {
        let sender = sender.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if sender.send((false, line)).is_err() {
                    break;
                }
            }
        });
    }
    if let Some(stderr) = child.stderr.take() {
        let sender = sender.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines() {
                let Ok(line) = line else { break };
                if sender.send((true, line)).is_err() {
                    break;
                }
            }
        });
    }
    drop(sender);

    let timeout_secs = profile.cli.timeout_secs.max(1);
    let timeout = Duration::from_secs(timeout_secs);
    let started = Instant::now();
    let mut stdout_text = String::new();
    let mut stderr_text = String::new();
    let mut stream = EventStream::default();
    let mut saw_event = false;
    let mut timed_out = false;
    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(api::REQUEST_CANCELLED.to_string());
        }
        if started.elapsed() > timeout {
            timed_out = true;
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        match receiver.recv_timeout(Duration::from_millis(POLL_MS)) {
            Ok((is_err, line)) => {
                if is_err {
                    stderr_text.push_str(&line);
                    stderr_text.push('\n');
                } else if let Some(chunk) = stdout_line(
                    &line,
                    json_events,
                    &mut stdout_text,
                    &mut stream,
                    &mut saw_event,
                    &mut timeline,
                ) {
                    progress(Progress::ToolOutput { text: chunk });
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    // 管道关掉后再把没读到的行收一遍（子进程退出顺序不确定）。
    while let Ok((is_err, line)) = receiver.try_recv() {
        if is_err {
            stderr_text.push_str(&line);
            stderr_text.push('\n');
        } else if let Some(chunk) = stdout_line(
            &line,
            json_events,
            &mut stdout_text,
            &mut stream,
            &mut saw_event,
            &mut timeline,
        ) {
            progress(Progress::ToolOutput { text: chunk });
        }
    }
    let status = if timed_out {
        None
    } else {
        child.wait().ok()
    };

    // 正文：codex 的 JSON 事件流里是最后一个 agent_message（见 [`EventStream::body`]）；
    // 不是事件流的输出（别的 CLI、或者参数行没走 json 模式）就是 stdout 原文。
    let mut text = if saw_event {
        stream.body()
    } else {
        stdout_text.trim().to_string()
    };
    // 「外部 CLI」那张总卡片只有不报事件流的 CLI 才有：codex 的每一步已经在时间线上
    // 各自成卡片了，再挂一张总卡片只会把过程又收起来一遍。
    let mut trace = crate::chat::ToolTrace::new(
        crate::ui::i18n::tr("外部 CLI", "External CLI"),
        program.clone(),
    );
    if timed_out {
        let note = crate::trf!(
            "外部 CLI「{}」超过 {timeout_secs} 秒没有结束，已停止。",
            "External CLI \"{}\" did not finish within {timeout_secs}s and was stopped.",
            profile.name
        );
        text = if text.is_empty() {
            note
        } else {
            format!("{text}\n\n{note}")
        };
        trace.failed = true;
    } else if let Some(status) = status {
        if !status.success() {
            let code = status
                .code()
                .map(|code| code.to_string())
                .unwrap_or_else(|| crate::ui::i18n::tr("被信号结束", "terminated by a signal").to_string());
            let tail = tail_chars(stderr_text.trim(), STDERR_TAIL_CHARS);
            let note = if tail.is_empty() {
                crate::trf!(
                    "外部 CLI「{}」退出码 {code}。",
                    "External CLI \"{}\" exited with code {code}.",
                    profile.name
                )
            } else {
                crate::trf!(
                    "外部 CLI「{}」退出码 {code}：\n{tail}",
                    "External CLI \"{}\" exited with code {code}:\n{tail}",
                    profile.name
                )
            };
            text = if text.is_empty() {
                note
            } else {
                format!("{text}\n\n{note}")
            };
            trace.failed = true;
        }
    }
    if text.is_empty() {
        text = crate::ui::i18n::tr(
            "外部 CLI 没有输出任何内容。",
            "The external CLI produced no output.",
        )
        .to_string();
    }
    if !saw_event {
        // 这张卡片就是别的 CLI 的全部输出：预览写 stdout 原文。
        trace.preview = crate::agent::make_preview(&stdout_text);
        trace.target = program.clone();
        progress(Progress::ToolDone { trace: trace.clone() });
    }

    // 用量：累计值进累计统计，摊出来的一次请求用量当这条对话占了多少上下文
    // （见 [`EventStream::request_usage`]）。
    if stream.reported {
        progress(Progress::CliUsage {
            total: stream.total.clone(),
            last: stream.request_usage(),
            calls: stream.model_calls(),
        });
    }

    Ok(AgentResult {
        text,
        reasoning: stream.reasoning.join("\n\n"),
        messages: Vec::new(),
        pending_write: None,
        pending_question: None,
        wrote_files: false,
        model_calls: if stream.reported {
            stream.model_calls()
        } else {
            0
        },
        usage: stream.total.clone(),
        speaker: None,
        group_messages: Vec::new(),
        captures: Vec::new(),
        item_notices: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_args_with_quotes_and_braces() {
        assert_eq!(
            split_args("exec --json -s workspace-write {prompt}"),
            vec![
                "exec".to_string(),
                "--json".to_string(),
                "-s".to_string(),
                "workspace-write".to_string(),
                "{prompt}".to_string()
            ]
        );
        // 引号里的空白不拆；{prompt} 原样保留（替换在外面做）。
        assert_eq!(
            split_args(r#"-p "{prompt}" --cwd '/tmp/a b'"#),
            vec!["-p".to_string(), "{prompt}".to_string(), "--cwd".to_string(), "/tmp/a b".to_string()]
        );
        // 没闭合的引号按到行尾处理。
        assert_eq!(split_args(r#"--x "abc"#), vec!["--x".to_string(), "abc".to_string()]);
        assert!(split_args("   ").is_empty());
    }

    #[test]
    fn parses_env_entries() {
        assert_eq!(
            parse_env_entry("OPENAI_API_KEY=sk-1"),
            Some(("OPENAI_API_KEY".to_string(), "sk-1".to_string()))
        );
        assert_eq!(
            parse_env_entry("A=b=c"),
            Some(("A".to_string(), "b=c".to_string()))
        );
        assert_eq!(parse_env_entry("NO_EQUALS"), None);
        assert_eq!(parse_env_entry("=value"), None);
    }

    #[test]
    fn locates_executables_on_path() {
        // `sh` 在类 Unix 系统上总在 PATH 里；空名字找不到。
        if cfg!(unix) {
            assert!(locate("sh").is_some());
        }
        assert!(locate("").is_none());
        assert!(locate("definitely-not-a-real-binary-xyz").is_none());
    }

    #[test]
    fn adds_json_only_to_codex_exec() {
        // codex 的 exec 认 --json：插在 exec 后面。
        assert_eq!(
            with_json_arg(split_args("exec --skip-git-repo-check -s workspace-write {prompt}")),
            split_args("exec --json --skip-git-repo-check -s workspace-write {prompt}")
        );
        // 已经写了就不动。
        assert_eq!(
            with_json_arg(split_args("exec --json -s workspace-write {prompt}")),
            split_args("exec --json -s workspace-write {prompt}")
        );
        // 没有 exec（不是 exec 子命令）：原样返回，别把参数行改坏。
        assert_eq!(
            with_json_arg(split_args("-s workspace-write {prompt}")),
            split_args("-s workspace-write {prompt}")
        );
        // 只有 codex 走事件流。
        assert!(supports_json_events("codex"));
        assert!(supports_json_events("/opt/homebrew/bin/codex"));
        assert!(!supports_json_events("claude"));
    }

    #[test]
    fn parses_codex_jsonl_events() {
        // 真实的事件行（codex-cli 0.173 的 `exec --json` 输出）。
        assert_eq!(
            parse_event_line(r#"{"type":"thread.started","thread_id":"01a2bb5d"}"#),
            Some(CliEvent::Ignored)
        );
        assert_eq!(parse_event_line(r#"{"type":"turn.started"}"#), Some(CliEvent::Ignored));
        assert_eq!(
            parse_event_line(r#"{"type":"item.completed","item":{"id":"item_0","type":"reasoning","text":"先看一眼"}}"#),
            Some(CliEvent::Reasoning("先看一眼".to_string()))
        );
        assert_eq!(
            parse_event_line(r#"{"type":"item.completed","item":{"id":"item_1","type":"agent_message","text":"好的"}}"#),
            Some(CliEvent::Message("好的".to_string()))
        );
        assert_eq!(
            parse_event_line(r#"{"type":"item.completed","item":{"id":"item_1","type":"command_execution","command":"/bin/zsh -lc ls","aggregated_output":"a\nb\n","exit_code":0}}"#),
            Some(CliEvent::Command {
                command: "/bin/zsh -lc ls".to_string(),
                output: "a\nb\n".to_string(),
                exit_code: Some(0),
            })
        );
        assert_eq!(
            parse_event_line(r#"{"type":"item.started","item":{"id":"item_1","type":"command_execution","command":"/bin/zsh -lc ls","aggregated_output":"","exit_code":null,"status":"in_progress"}}"#),
            Some(CliEvent::CommandStarted {
                command: "/bin/zsh -lc ls".to_string(),
            })
        );
        // 别的项的 item.started 不画卡片（等 completed 再画，一条命令不至于两张卡片）。
        assert_eq!(
            parse_event_line(r#"{"type":"item.started","item":{"id":"item_0","type":"reasoning","text":""}}"#),
            Some(CliEvent::Ignored)
        );
        assert_eq!(
            parse_event_line(r#"{"type":"item.completed","item":{"id":"item_2","type":"web_search","query":"x"}}"#),
            Some(CliEvent::ToolItem {
                name: "web_search".to_string(),
                detail: "x".to_string(),
            })
        );
        assert_eq!(
            parse_event_line(r#"{"type":"item.completed","item":{"id":"item_3","type":"file_change","changes":[{"path":"src/a.rs"},{"path":"src/b.rs"}]}}"#),
            Some(CliEvent::FileChanges {
                paths: vec!["src/a.rs".to_string(), "src/b.rs".to_string()],
            })
        );
        assert_eq!(
            parse_event_line(r#"{"type":"turn.completed","usage":{"input_tokens":33714,"cached_input_tokens":33280,"cache_write_input_tokens":0,"output_tokens":226,"reasoning_output_tokens":145}}"#),
            Some(CliEvent::Usage {
                input_tokens: 33_714,
                cached_tokens: 33_280,
                output_tokens: 226,
                reasoning_tokens: 145,
            })
        );
        assert_eq!(
            parse_event_line(r#"{"type":"turn.failed","error":{"message":"rate limited"}}"#),
            Some(CliEvent::Failed("rate limited".to_string()))
        );
        assert_eq!(
            parse_event_line(r#"{"type":"error","message":"broke"}"#),
            Some(CliEvent::Failed("broke".to_string()))
        );
        // 不是 JSON（别的 CLI 的输出、或者 codex 报错时的普通文本）→ None，按原文显示。
        assert_eq!(parse_event_line("hello there"), None);
        assert_eq!(parse_event_line("[1,2]"), None);
        assert_eq!(parse_event_line(r#"{"no_type":1}"#), None);
    }

    #[test]
    fn event_stream_splits_turn_usage_across_model_calls() {
        // 一轮里有两次模型调用（一条命令 + 最后那句回复）：turn.completed 的 usage 是
        // 两次的累计值（实测 16716 + 16998 = 33714），摊下来才是「一次请求」的大小。
        let mut stream = EventStream::default();
        stream.absorb(&CliEvent::Reasoning("先看一眼".to_string()));
        // 命令刚开始跑：还没跑完，不算一次模型调用。
        stream.absorb(&CliEvent::CommandStarted {
            command: "/bin/zsh -lc ls".to_string(),
        });
        assert_eq!(stream.model_calls(), 1);
        stream.absorb(&CliEvent::Command {
            command: "/bin/zsh -lc ls".to_string(),
            output: "aiapp-client\n".to_string(),
            exit_code: Some(0),
        });
        stream.absorb(&CliEvent::Message("先看一眼目录".to_string()));
        stream.absorb(&CliEvent::Message("第一个文件是 aiapp-client".to_string()));
        stream.absorb(&CliEvent::Usage {
            input_tokens: 33_714,
            cached_tokens: 33_280,
            output_tokens: 226,
            reasoning_tokens: 145,
        });
        // 一次命令 + 两条回复 = 3 次模型调用。
        assert_eq!(stream.model_calls(), 3);
        let request = stream.request_usage();
        assert_eq!(request.prompt_tokens, 33_714 / 3);
        assert_eq!(request.cached_tokens, 33_280 / 3);
        assert_eq!(request.completion_tokens, 226 / 3);
        assert_eq!(request.reasoning_tokens, 145 / 3);
        // 累计值原样留着（累计统计用它）。
        assert_eq!(stream.total.prompt_tokens, 33_714);
        assert_eq!(stream.reasoning, vec!["先看一眼".to_string()]);
        // 正文只取最后一条 agent_message：前面那条已经作为时间线里一轮的正文显示过了。
        assert_eq!(stream.body(), "第一个文件是 aiapp-client");

        // 一次模型调用的一轮：累计就是那一次，不用摊。
        let mut single = EventStream::default();
        single.absorb(&CliEvent::Message("好的".to_string()));
        single.absorb(&CliEvent::Usage {
            input_tokens: 16_716,
            cached_tokens: 16_512,
            output_tokens: 19,
            reasoning_tokens: 17,
        });
        assert_eq!(single.model_calls(), 1);
        assert_eq!(single.request_usage().prompt_tokens, 16_716);
        assert_eq!(single.body(), "好的");

        // 失败的那句话并进正文，用户看得到为什么停了。
        let mut failed = EventStream::default();
        failed.absorb(&CliEvent::Failed("rate limited".to_string()));
        assert_eq!(failed.body(), "rate limited");
    }

    #[test]
    fn timeline_reports_codex_items_like_a_model_loop() {
        // 真实的事件序列（codex-cli 0.173 的 `exec --json`）：思考 → 跑命令 → 回复。
        let lines = [
            r#"{"type":"thread.started","thread_id":"01a2"}"#,
            r#"{"type":"turn.started"}"#,
            r#"{"type":"item.completed","item":{"id":"item_0","type":"reasoning","text":"先看一眼"}}"#,
            r#"{"type":"item.started","item":{"id":"item_1","type":"command_execution","command":"/bin/zsh -lc 'ls -1 src'","aggregated_output":"","exit_code":null,"status":"in_progress"}}"#,
            r#"{"type":"item.completed","item":{"id":"item_1","type":"command_execution","command":"/bin/zsh -lc 'ls -1 src'","aggregated_output":"a.rs\n","exit_code":0,"status":"completed"}}"#,
            r#"{"type":"item.completed","item":{"id":"item_2","type":"agent_message","text":"第一个文件是 a.rs"}}"#,
        ];
        let seen: std::sync::Arc<Mutex<Vec<Progress>>> = std::sync::Arc::new(Mutex::new(Vec::new()));
        let sink = {
            let seen = seen.clone();
            move |event: Progress| {
                if let Ok(mut guard) = seen.lock() {
                    guard.push(event);
                }
            }
        };
        let mut timeline = Timeline::new(&sink, Some("gpt-5.4"));
        timeline.begin();
        let mut stream = EventStream::default();
        let mut stdout_text = String::new();
        let mut saw_event = false;
        for line in lines {
            // 事件行不进「外部 CLI」卡片：每一步各自成卡片。
            assert!(stdout_line(
                line,
                true,
                &mut stdout_text,
                &mut stream,
                &mut saw_event,
                &mut timeline
            )
            .is_none());
        }
        assert!(saw_event);
        let events = match seen.lock() {
            Ok(guard) => guard.clone(),
            Err(_) => Vec::new(),
        };
        assert_eq!(events.len(), 7);
        // 第 1 轮：状态行先报「正在调用模型」，思考进思考面板。
        assert_eq!(
            events[0],
            Progress::CallingModel {
                round: 1,
                model: "gpt-5.4".to_string(),
            }
        );
        assert_eq!(
            events[1],
            Progress::ReasoningDelta {
                text: "先看一眼".to_string(),
            }
        );
        // 第 2 轮：命令先亮出占位卡片，跑完换成带输出的那张（detail 同一套算法，UI 才能
        // 认得出该替换哪张占位卡片）。
        assert_eq!(
            events[2],
            Progress::CallingModel {
                round: 2,
                model: "gpt-5.4".to_string(),
            }
        );
        match (&events[3], &events[4]) {
            (
                Progress::RunningTool {
                    name,
                    detail,
                    category,
                },
                Progress::ToolDone { trace },
            ) => {
                assert_eq!(name, "run_command");
                // codex 的 shell 外壳去掉了：状态行和卡片上都是真正在跑的命令。
                assert_eq!(detail, "ls -1 src");
                assert!(category.is_none());
                assert_eq!(trace.detail, "ls -1 src");
                assert_eq!(trace.kind, crate::chat::ToolKind::Command);
                assert_eq!(trace.target, "ls -1 src");
                assert!(trace.preview.contains("a.rs"));
                assert!(!trace.failed);
            }
            other => panic!("unexpected events: {other:?}"),
        }
        // 第 3 轮：回复正文流式进对话，和内置模型的正文一样。
        assert_eq!(
            events[5],
            Progress::CallingModel {
                round: 3,
                model: "gpt-5.4".to_string(),
            }
        );
        assert_eq!(
            events[6],
            Progress::ContentDelta {
                text: "第一个文件是 a.rs".to_string(),
            }
        );

        // 别的 CLI 的输出不走事件流：照样进「外部 CLI」卡片的流式预览。
        let mut plain = String::new();
        let mut plain_stream = EventStream::default();
        let mut plain_event = false;
        let mut plain_timeline = Timeline::new(&sink, None);
        assert_eq!(
            stdout_line(
                "hello",
                false,
                &mut plain,
                &mut plain_stream,
                &mut plain_event,
                &mut plain_timeline
            ),
            Some("hello\n".to_string())
        );
        assert!(!plain_event);
        assert_eq!(plain, "hello\n");
    }

    #[test]
    fn codex_commands_unwrap_the_shell_and_keep_the_verification_category() {
        assert_eq!(
            unwrap_shell_command("/bin/zsh -lc 'cargo build --offline'"),
            "cargo build --offline"
        );
        assert_eq!(unwrap_shell_command("/bin/bash -c \"ls -la\""), "ls -la");
        // 不套 shell 的命令原样返回；没带 `c` 的开关不是执行脚本。
        assert_eq!(
            unwrap_shell_command("cargo test --offline"),
            "cargo test --offline"
        );
        assert_eq!(unwrap_shell_command("/bin/zsh -l ls"), "/bin/zsh -l ls");
        // 整段没被一对引号包起来（里面还有引号）时不硬拆。
        assert_eq!(
            unwrap_shell_command("/bin/zsh -lc 'ls' 'src'"),
            "/bin/zsh -lc 'ls' 'src'"
        );
        // 验证命令：和内置模型的 run_command 一样标成「编译验证」。
        let (name, detail, category) =
            command_step("/bin/zsh -lc 'cargo build --offline && echo done'");
        assert_eq!(name, "run_command");
        assert_eq!(detail, "cargo build --offline");
        assert_eq!(
            category,
            Some(crate::agent::command_tools::verification_category())
        );
        // 普通命令：没有分类，细节就是命令本身。
        let (_, detail, category) = command_step("/bin/zsh -lc 'ls -1 src | head -3'");
        assert_eq!(detail, "ls -1 src | head -3");
        assert_eq!(category, None);
        // 非 0 退出码：卡片标红，输出后面写上退出码。
        let trace = command_trace("/bin/zsh -lc 'ls nope'", "ls: nope: No such file\n", Some(2));
        assert!(trace.failed);
        assert!(trace.preview.contains("退出码 2"));
    }

    #[test]
    fn model_catalog_carries_the_effective_context_window() {
        let catalog = r#"{"models":[
            {"slug":"gpt-5.4","display_name":"GPT-5.4","visibility":"list","context_window":272000,"effective_context_window_percent":95},
            {"slug":"no-window","display_name":"No Window","visibility":"list"},
            {"slug":"hidden","display_name":"Hidden","visibility":"hide","context_window":1000}
        ]}"#;
        let models = parse_model_catalog(catalog).expect("catalog parses");
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].slug, "gpt-5.4");
        assert_eq!(models[0].name, "GPT-5.4");
        // 272000 × 95% = 258400：codex 自己拿来算「还剩多少」的就是这个数。
        assert_eq!(models[0].context_window, 258_400);
        // 没写窗口就是 0（不知道），界面据此不画占比圆圈。
        assert_eq!(models[1].context_window, 0);
    }

    #[test]
    fn reads_the_default_model_from_codex_config() {
        assert_eq!(
            parse_default_model("model = \"gpt-5.4\"\napproval_policy = \"never\"\n"),
            Some("gpt-5.4".to_string())
        );
        // 行尾注释、单引号、别的键都不算数。
        assert_eq!(
            parse_default_model("# model = \"nope\"\nmodel_reasoning_effort = \"high\"\nmodel = 'gpt-5.6-sol' # 主力\n"),
            Some("gpt-5.6-sol".to_string())
        );
        assert_eq!(parse_default_model("approval_policy = \"never\"\n"), None);
        assert_eq!(parse_default_model("model = \"\"\n"), None);
    }
}
