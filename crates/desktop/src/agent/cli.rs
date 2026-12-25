//! 外部 CLI 智能体：把这条消息交给本机的一个命令行智能体（Codex、Claude Code…）
//! 执行，把它的输出流式显示在对话里。
//!
//! 客户端只做三件事：把消息递进去（参数里的 `{prompt}` 或 stdin）、把输出搬进对话、
//! 以及能随时停掉子进程。工具权限由命令行自己管，客户端不再拦。
//!
//! 目录结构：
//! * 本文件：`locate`（在 PATH 里找可执行文件）/ `detect`（找 + 取版本）/
//!   `split_args`（拆参数行）/ `run`（跑一条消息）

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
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
    let mut child = Command::new(path)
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

/// 跑一条消息：启动外部 CLI、把它的输出流式报给 UI、等它结束。
///
/// * `root` 是工作区根目录（`None` 表示远程工作区：只有档案里显式填了工作目录才能跑）。
/// * 取消时杀掉子进程并返回 [`api::REQUEST_CANCELLED`]（和模型请求同一个约定）。
/// * 退出码非 0 时把 stderr 的尾巴附在正文后面，让用户看到为什么失败。
pub fn run(
    profile: &AgentProfile,
    root: Option<&Path>,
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
    let mut command = Command::new(&located);
    let mut prompt_in_args = false;
    for arg in split_args(&profile.cli.args) {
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

    progress(Progress::RunningTool {
        name: crate::ui::i18n::tr("外部 CLI", "External CLI").to_string(),
        detail: program.clone(),
        category: None,
    });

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
                } else {
                    let chunk = format!("{line}\n");
                    stdout_text.push_str(&chunk);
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
        } else {
            let chunk = format!("{line}\n");
            stdout_text.push_str(&chunk);
            progress(Progress::ToolOutput { text: chunk });
        }
    }
    let status = if timed_out {
        None
    } else {
        child.wait().ok()
    };

    let mut text = stdout_text.trim().to_string();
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
    trace.preview = crate::agent::make_preview(&stdout_text);
    trace.target = program;
    progress(Progress::ToolDone { trace: trace.clone() });

    Ok(AgentResult {
        text,
        reasoning: String::new(),
        messages: Vec::new(),
        pending_write: None,
        pending_question: None,
        wrote_files: false,
        model_calls: 0,
        usage: api::Usage::default(),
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
            split_args("exec --json --full-auto"),
            vec!["exec".to_string(), "--json".to_string(), "--full-auto".to_string()]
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
}
