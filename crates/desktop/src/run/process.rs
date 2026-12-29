//! 运行会话：把一条命令作为独立进程组拉起，收集输出尾部并识别本地地址。
//!
//! 会话状态放在 `Arc<Mutex<RunSession>>` 里：后台读线程（stdout / stderr）、等待线程
//! 与 UI 共享它，临界区都很短。UI 侧只在有会话活着时轮询（`app::run::ensure_run_ticker`），
//! 平时不占主线程。

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub(crate) use crate::agent::command_tools::isolate_process_group;

/// 每个会话的环形日志上限：400 行 × 每行 400 字符（约 160KB）。
pub(crate) const MAX_LOG_LINES: usize = 400;
/// 单行日志最多留这么多个字符（一行几 MB 的输出不留在内存里）。
const MAX_LOG_CHARS: usize = 400;
/// 停止时先发 SIGTERM，等这么久还没退出再补 SIGKILL。
const STOP_GRACE_MS: u64 = 1500;

/// 运行状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RunStatus {
    /// 进程已起、还没读到第一行输出。
    Starting,
    Running,
    /// 已发停止信号，等进程退出。
    Stopping,
    /// 进程已退出：`stopped` = 用户点的停止（不算失败）；`code` = 退出码。
    Exited { code: Option<i32>, stopped: bool },
    /// 起不来（cwd 不存在 / sh 找不到 / spawn 失败）。
    Failed(String),
}

impl RunStatus {
    /// 还活着（含「正在启动」「正在停止」）。
    pub(crate) fn is_live(&self) -> bool {
        matches!(
            self,
            RunStatus::Starting | RunStatus::Running | RunStatus::Stopping
        )
    }

    /// 给 UI 轮询算摘要用：状态一变摘要就变。
    pub(crate) fn digest(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        let tag: u8 = match self {
            RunStatus::Starting => 0,
            RunStatus::Running => 1,
            RunStatus::Stopping => 2,
            RunStatus::Exited { .. } => 3,
            RunStatus::Failed(_) => 4,
        };
        tag.hash(&mut hasher);
        if let RunStatus::Exited { code, stopped } = self {
            code.hash(&mut hasher);
            stopped.hash(&mut hasher);
        }
        if let RunStatus::Failed(message) = self {
            message.hash(&mut hasher);
        }
        hasher.finish()
    }
}

/// 一个目标的一次运行会话（同一目标同一时刻只有一个）。
pub(crate) struct RunSession {
    pub target_id: String,
    pub label: String,
    pub command: String,
    pub status: RunStatus,
    pub pid: Option<u32>,
    pub started_at: Instant,
    /// 输出里识别到的第一个本地地址（只记一次）。
    pub url: Option<String>,
    /// 待 UI 自动打开的地址：由 `App::flush_pending_run_url` 取走。
    pub pending_url: Option<String>,
    /// 输出尾部（环形缓冲，最多 [`MAX_LOG_LINES`] 行）。
    pub log: VecDeque<String>,
    /// 每追加一行 / 状态变化 +1，UI 靠它判断要不要重绘。
    pub log_rev: u64,
    /// 折叠状态下显示的最后一行。
    pub last_line: String,
    /// 用户点了停止：进程退出时按「已停止」而不是「失败」记。
    stop_requested: bool,
}

impl RunSession {
    fn new(target_id: String, label: String, command: String) -> Self {
        Self {
            target_id,
            label,
            command,
            status: RunStatus::Starting,
            pid: None,
            started_at: Instant::now(),
            url: None,
            pending_url: None,
            log: VecDeque::new(),
            log_rev: 0,
            last_line: String::new(),
            stop_requested: false,
        }
    }

    /// 追加一行输出：去 ANSI、进环形缓冲、顺手认一下本地地址。
    pub(crate) fn push_line(&mut self, line: String) {
        if matches!(self.status, RunStatus::Starting) {
            self.status = RunStatus::Running;
        }
        if self.url.is_none() {
            if let Some(url) = find_local_url(&line) {
                self.url = Some(url.clone());
                self.pending_url = Some(url);
            }
        }
        self.last_line = clip(&line, 200);
        if self.log.len() >= MAX_LOG_LINES {
            self.log.pop_front();
        }
        self.log.push_back(clip(&line, MAX_LOG_CHARS));
        self.log_rev += 1;
    }

    /// 最后 `max` 行（按时间正序）。
    pub(crate) fn tail(&self, max: usize) -> Vec<String> {
        let skip = self.log.len().saturating_sub(max);
        self.log.iter().skip(skip).cloned().collect()
    }

    pub(crate) fn elapsed_secs(&self) -> u64 {
        self.started_at.elapsed().as_secs()
    }
}

/// 在 `dir` 里起一条命令（`会话键` 由调用方给：运行用目标 id，安装用 `目标 id::install`）。
/// 命令文本也由调用方给：列表里的命令是 `cargo run`，点运行时按当前 Cargo 配置补上
/// `--release`。返回的句柄里已经带着状态：spawn 失败是 `Failed`，不会返回 Err。
pub(crate) fn spawn_command(
    target_id: String,
    label: String,
    command_text: String,
    dir: &std::path::Path,
) -> Arc<Mutex<RunSession>> {
    let mut command = shell_command(&command_text);
    command.current_dir(dir);
    spawn_prepared(target_id, label, command_text, command)
}

/// 远程工作区：同一条命令通过 `ssh <host> "cd <远端目录> && exec <命令>"` 在远端跑。
/// 本地进程是 ssh 客户端（同样独立进程组，停止时整组杀）；ssh 通道断开时远端的会话
/// 进程组会收到 SIGHUP，`pnpm dev` 派生的子进程一并结束。
///
/// `remote_dir` 是远端绝对路径（检测时自动识别出来的那个目录，不是工作区根）。
pub(crate) fn spawn_remote_command(
    target_id: String,
    label: String,
    command_text: String,
    host: &crate::core::prefs::HostConfig,
    password: Option<&str>,
    remote_dir: &str,
) -> Arc<Mutex<RunSession>> {
    let script = format!("{}exec {command_text}", crate::remote::ssh::remote_cd(remote_dir));
    match crate::remote::ssh::build_ssh_command(host, password, &[], Some(&script)) {
        Ok(command) => spawn_prepared(target_id, label, command_text, command),
        Err(err) => failed_session(target_id, label, command_text, err),
    }
}

/// spawn 一份已经装好的 `Command`（本地 `sh -c` 与远程 ssh 共用）：独立进程组、
/// 读线程收输出、等待线程记退出码。
fn spawn_prepared(
    target_id: String,
    label: String,
    command_text: String,
    mut command: Command,
) -> Arc<Mutex<RunSession>> {
    let handle = Arc::new(Mutex::new(RunSession::new(
        target_id,
        label,
        command_text,
    )));
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // 独立进程组：停止时整组杀，`pnpm dev` 派生的 vite、`cargo run` 派生的 rustc 都不留。
    isolate_process_group(&mut command);
    match command.spawn() {
        Ok(mut child) => {
            let pid = child.id();
            if let Ok(mut session) = handle.lock() {
                session.pid = Some(pid);
            }
            if let Some(stdout) = child.stdout.take() {
                pump(stdout, Arc::clone(&handle));
            }
            if let Some(stderr) = child.stderr.take() {
                pump(stderr, Arc::clone(&handle));
            }
            // 等待线程独占 `Child`：停止走 `signal_group`（按进程组发信号），不需要它。
            let waiter = Arc::clone(&handle);
            std::thread::spawn(move || {
                let code = child.wait().ok().and_then(|status| status.code());
                if let Ok(mut session) = waiter.lock() {
                    let stopped = session.stop_requested;
                    session.status = RunStatus::Exited { code, stopped };
                    session.log_rev += 1;
                }
            });
        }
        Err(err) => {
            if let Ok(mut session) = handle.lock() {
                session.status = RunStatus::Failed(crate::trf!(
                    "启动失败：{err}",
                    "Failed to start: {err}"
                ));
                session.log_rev += 1;
            }
        }
    }
    handle
}

/// 连命令都拼不出来（比如密码认证没填密码）：直接给一个失败的会话。
fn failed_session(
    target_id: String,
    label: String,
    command_text: String,
    err: String,
) -> Arc<Mutex<RunSession>> {
    let handle = Arc::new(Mutex::new(RunSession::new(
        target_id,
        label,
        command_text,
    )));
    if let Ok(mut session) = handle.lock() {
        session.status = RunStatus::Failed(err);
        session.log_rev += 1;
    }
    handle
}

/// 停止一个会话：先 SIGTERM（Windows：taskkill /T），1.5 秒还没退再 SIGKILL（/F）。
pub(crate) fn stop_session(handle: &Arc<Mutex<RunSession>>) {
    let pid = {
        let Ok(mut session) = handle.lock() else {
            return;
        };
        if !session.status.is_live() {
            return;
        }
        session.stop_requested = true;
        session.status = RunStatus::Stopping;
        session.log_rev += 1;
        session.pid
    };
    let Some(pid) = pid else {
        return;
    };
    signal_group(pid, false);
    let handle = Arc::clone(handle);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(STOP_GRACE_MS));
        let still_live = handle
            .lock()
            .map(|session| session.status.is_live())
            .unwrap_or(false);
        if still_live {
            signal_group(pid, true);
        }
    });
}

/// 把输出管道里的一行行读出来塞进会话（一个管道一个线程）。
fn pump(source: impl Read + Send + 'static, handle: Arc<Mutex<RunSession>>) {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(source);
        let mut raw = String::new();
        loop {
            raw.clear();
            match reader.read_line(&mut raw) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let line = strip_ansi(raw.trim_end_matches(['\n', '\r']));
            match handle.lock() {
                Ok(mut session) => session.push_line(line),
                Err(_) => break,
            }
        }
    });
}

/// 命令交给系统 shell 执行（`sh -c` / `cmd /C`）：`pnpm dev`、`./mvnw ...` 这些命令
/// 的解析交给 shell 最省事，命令本身来自固定规则（manifest），不含用户输入。
fn shell_command(command: &str) -> Command {
    #[cfg(windows)]
    {
        let mut cmd = crate::core::process::command("cmd");
        cmd.args(["/C", command]);
        cmd
    }
    #[cfg(not(windows))]
    {
        let mut cmd = crate::core::process::command("sh");
        cmd.args(["-c", command]);
        cmd
    }
}

/// 给整个进程组发信号。`force = false` 是优雅停止（SIGTERM / `taskkill /T`），
/// `true` 是强杀（SIGKILL / `taskkill /F /T`）。
fn signal_group(pid: u32, force: bool) {
    #[cfg(unix)]
    {
        let Ok(pid) = i32::try_from(pid) else {
            return;
        };
        let signal = if force { libc::SIGKILL } else { libc::SIGTERM };
        // SAFETY: `kill` 是纯系统调用；负数 pid 指向 `isolate_process_group` 建的进程组。
        unsafe {
            libc::kill(-pid, signal);
        }
    }
    #[cfg(windows)]
    {
        let mut cmd = crate::core::process::command("taskkill");
        if force {
            cmd.arg("/F");
        }
        let _ = cmd
            .args(["/T", "/PID", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (pid, force);
    }
}

/// 去掉一行里的 ANSI 转义序列（`cargo` / `vite` 都带颜色输出）。
pub(crate) fn strip_ansi(line: &str) -> String {
    if !line.contains('\u{1b}') {
        return line.to_string();
    }
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\u{1b}' {
            out.push(ch);
            continue;
        }
        // CSI 序列：ESC `[` 参数（0x30–0x3F）中间（0x20–0x2F）终止字节（0x40–0x7E）。
        if chars.peek() == Some(&'[') {
            chars.next();
            for next in chars.by_ref() {
                if ('@'..='~').contains(&next) {
                    break;
                }
            }
        }
    }
    out
}

/// 从一行输出里认出本地地址（`http://localhost:<port>…`）；`0.0.0.0` / `[::1]` 统一成
/// `localhost`，浏览器里能直接打开。
pub(crate) fn find_local_url(line: &str) -> Option<String> {
    let mut offset = 0usize;
    while offset < line.len() {
        let Some(pos) = line[offset..].find("http://") else {
            break;
        };
        let start = offset + pos;
        let candidate = &line[start..];
        let end = candidate
            .find(|ch: char| {
                ch.is_whitespace()
                    || ch == '\u{1b}'
                    || matches!(ch, '"' | '\'' | '(' | ')' | '<' | '>' | ',' | ';')
            })
            .unwrap_or(candidate.len());
        let url = &candidate[..end];
        let after = &url["http://".len()..];
        let host_port = after.split('/').next().unwrap_or(after);
        if let Some((host, port)) = host_port.rsplit_once(':') {
            let local = matches!(host, "localhost" | "127.0.0.1" | "0.0.0.0" | "[::1]" | "::1");
            if local && port.parse::<u16>().is_ok() {
                // `after` 从主机名开始：把主机换成 localhost，端口与路径原样保留。
                let tail = &after[host.len()..];
                return Some(format!("http://localhost{tail}"));
            }
        }
        offset = start + "http://".len();
    }
    None
}

fn clip(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run::{RunTarget, RunTargetKind};

    #[test]
    fn local_urls_are_recognized_and_normalized() {
        assert_eq!(
            find_local_url("\u{1b}[32m➜  Local:\u{1b}[0m   http://localhost:5173/").as_deref(),
            Some("http://localhost:5173/")
        );
        assert_eq!(
            find_local_url("listening on http://0.0.0.0:8080").as_deref(),
            Some("http://localhost:8080")
        );
        assert_eq!(
            find_local_url("  http://127.0.0.1:3000/api/health").as_deref(),
            Some("http://localhost:3000/api/health")
        );
        // 非本地地址、没有端口、普通文本都不算。
        assert_eq!(find_local_url("see https://example.com/docs"), None);
        assert_eq!(find_local_url("http://localhost/"), None);
        assert_eq!(find_local_url("cargo build finished"), None);
    }

    #[test]
    fn ansi_escapes_are_stripped() {
        assert_eq!(strip_ansi("\u{1b}[1;32mready\u{1b}[0m in 312 ms"), "ready in 312 ms");
        assert_eq!(strip_ansi("plain"), "plain");
    }

    #[test]
    fn log_ring_keeps_only_the_tail() {
        let target = RunTarget {
            id: "cargo||cargo run".to_string(),
            label: "demo".to_string(),
            kind: RunTargetKind::Rust,
            command: "cargo run".to_string(),
            dir: std::env::temp_dir(),
            rel_dir: String::new(),
            install_command: None,
        };
        let mut session = RunSession::new(
            target.id.clone(),
            target.label.clone(),
            target.command.clone(),
        );
        for index in 0..(MAX_LOG_LINES + 25) {
            session.push_line(format!("line {index}"));
        }
        assert_eq!(session.log.len(), MAX_LOG_LINES);
        assert_eq!(session.last_line, format!("line {}", MAX_LOG_LINES + 24));
        let tail = session.tail(2);
        assert_eq!(
            tail,
            vec![
                format!("line {}", MAX_LOG_LINES + 23),
                format!("line {}", MAX_LOG_LINES + 24)
            ]
        );
        // 读到第一行输出就从「启动中」变「运行中」。
        assert_eq!(session.status, RunStatus::Running);
    }

    #[cfg(unix)]
    #[test]
    fn session_collects_output_and_stops_the_whole_process_group() {
        let target = RunTarget {
            id: "test|sh|echo".to_string(),
            label: "test".to_string(),
            kind: RunTargetKind::Rust,
            command: "echo hello; echo 'Local: http://localhost:5173/'; sleep 30".to_string(),
            dir: std::env::temp_dir(),
            rel_dir: String::new(),
            install_command: None,
        };
        let handle = spawn_command(
            target.id.clone(),
            target.label.clone(),
            target.command.clone(),
            &target.dir,
        );
        let pid = handle.lock().unwrap().pid.expect("pid");

        // 等输出到齐（最多 3 秒）。
        let mut logged = false;
        for _ in 0..60 {
            {
                let session = handle.lock().unwrap();
                if session.log.iter().any(|line| line.contains("hello")) {
                    logged = true;
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(logged, "输出没有进日志缓冲");
        {
            let session = handle.lock().unwrap();
            assert_eq!(session.status, RunStatus::Running);
            assert_eq!(session.url.as_deref(), Some("http://localhost:5173/"));
            assert!(session.pending_url.is_some());
        }

        stop_session(&handle);
        // 等进程真的退出（SIGTERM 就能结束 sleep；最迟 1.5 秒后补 SIGKILL）。
        let mut exited = false;
        for _ in 0..80 {
            if let RunStatus::Exited { stopped, .. } = handle.lock().unwrap().status {
                assert!(stopped, "用户停止应标记为已停止");
                exited = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(exited, "停止后会话没有变成已退出");

        // 整个进程组都没了：进程组里再发 0 号信号会失败（ESRCH）。
        let group_alive = unsafe { libc::kill(-(pid as i32), 0) } == 0;
        assert!(!group_alive, "停止后进程组里还有存活进程");
    }
}
