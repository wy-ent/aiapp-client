//! 一键安装语言服务：检测运行环境 → 跑安装命令 → 把输出记进日志。
//!
//! 安装跑在一条独立线程里（子进程可能跑几十秒），结果放在 [`InstallShared`]
//! 里由 UI 的 ticker 轮询；线程自己不做任何 GPUI 的事。

use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::core::prefs::HostConfig;
use crate::remote::ssh;

use super::servers::ServerSpec;

/// 安装日志留多少行。
const MAX_LOG_LINES: usize = 200;

/// 安装跑在哪：本地工作区还是远端工作区（远端走 `ssh -T`）。
#[derive(Clone)]
pub(crate) enum InstallRunner {
    Local,
    Remote {
        host: HostConfig,
        password: Option<String>,
        dir: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum InstallStage {
    /// 检测 node / npm 这类运行环境。
    Checking,
    /// 正在跑安装命令。
    Installing,
    /// 装好了（调用方据此启动服务）。
    Done,
    /// 装不了 / 装失败，里面是给用户看的原因。
    Failed(String),
}

#[derive(Default)]
pub(crate) struct InstallShared {
    pub stage: Mutex<Option<InstallStage>>,
    pub log: Mutex<VecDeque<String>>,
    /// 检测到的运行环境，例如 `node v20.11.1 · npm 10.2.4`。
    pub env: Mutex<Option<String>>,
}

impl InstallShared {
    pub(crate) fn stage(&self) -> Option<InstallStage> {
        self.stage.lock().unwrap_or_else(|err| err.into_inner()).clone()
    }

    fn set_stage(&self, stage: InstallStage) {
        *self.stage.lock().unwrap_or_else(|err| err.into_inner()) = Some(stage);
    }

    pub(crate) fn log_lines(&self, max: usize) -> Vec<String> {
        let log = self.log.lock().unwrap_or_else(|err| err.into_inner());
        let skip = log.len().saturating_sub(max);
        log.iter().skip(skip).cloned().collect()
    }

    fn push_log(&self, line: String) {
        let mut log = self.log.lock().unwrap_or_else(|err| err.into_inner());
        if log.len() >= MAX_LOG_LINES {
            log.pop_front();
        }
        log.push_back(line);
    }

    pub(crate) fn env(&self) -> Option<String> {
        self.env.lock().unwrap_or_else(|err| err.into_inner()).clone()
    }
}

/// 一次安装：进度看 [`Self::shared`]，已耗时用来算进度条。
pub(crate) struct InstallRun {
    pub shared: Arc<InstallShared>,
    pub started: Instant,
    pub spec: &'static ServerSpec,
}

impl InstallRun {
    /// 安装进度（0–100）。安装命令没有稳定的进度输出，按已耗时估：前 6% 是
    /// 检测环境，之后随时间涨，到 92% 封顶，真正装完才给 100%。
    pub(crate) fn percent(&self) -> u8 {
        match self.shared.stage() {
            Some(InstallStage::Done) => 100,
            Some(InstallStage::Failed(_)) => 0,
            Some(InstallStage::Checking) | None => 6,
            Some(InstallStage::Installing) => {
                let secs = self.started.elapsed().as_secs_f32();
                (6.0 + secs * 18.0).min(92.0) as u8
            }
        }
    }
}

/// 起一次安装（在后台线程里跑），立刻返回进度句柄。
pub(crate) fn start(spec: &'static ServerSpec, runner: InstallRunner) -> InstallRun {
    let shared = Arc::new(InstallShared::default());
    let worker = shared.clone();
    std::thread::spawn(move || {
        run(spec, runner, worker);
    });
    InstallRun {
        shared,
        started: Instant::now(),
        spec,
    }
}

fn run(spec: &'static ServerSpec, runner: InstallRunner, shared: Arc<InstallShared>) {
    shared.set_stage(InstallStage::Checking);
    match check_env(spec, &runner) {
        Ok(env) => {
            if !env.is_empty() {
                shared.push_log(env.clone());
                *shared.env.lock().unwrap_or_else(|err| err.into_inner()) = Some(env);
            }
        }
        Err(err) => {
            shared.push_log(err.clone());
            shared.set_stage(InstallStage::Failed(err));
            return;
        }
    }

    shared.set_stage(InstallStage::Installing);
    let install_script = format!(
        "{} {}",
        spec.install.program,
        spec.install
            .args
            .iter()
            .map(|arg| ssh::shell_quote(arg))
            .collect::<Vec<_>>()
            .join(" ")
    );
    shared.push_log(install_script.clone());

    let mut command = match command_for(&runner, &install_script) {
        Ok(command) => command,
        Err(err) => {
            shared.push_log(err.clone());
            shared.set_stage(InstallStage::Failed(err));
            return;
        }
    };
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) => {
            let message = crate::trf!("无法执行安装命令：{err}", "Unable to run the install command: {err}");
            shared.push_log(message.clone());
            shared.set_stage(InstallStage::Failed(message));
            return;
        }
    };

    // stderr 也得读：安装工具的大多数报错写在 stderr 上。
    let stderr_reader = child.stderr.take().map(|stderr| {
        let shared = shared.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                shared.push_log(line);
            }
        })
    });
    if let Some(stdout) = child.stdout.take() {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            shared.push_log(line);
        }
    }
    if let Some(reader) = stderr_reader {
        let _ = reader.join();
    }

    match child.wait() {
        Ok(status) if status.success() => shared.set_stage(InstallStage::Done),
        Ok(status) => {
            let reason = match status.code() {
                Some(code) => crate::trf!("安装失败（退出码 {code}）", "Install failed (exit code {code})"),
                None => crate::ui::i18n::tr("安装失败（被中断）", "Install failed (interrupted)").to_string(),
            };
            shared.push_log(reason.clone());
            shared.set_stage(InstallStage::Failed(reason));
        }
        Err(err) => {
            let message = crate::trf!("安装失败：{err}", "Install failed: {err}");
            shared.set_stage(InstallStage::Failed(message));
        }
    }
}

/// 安装前的运行环境检测：缺什么就说缺什么，全有就把版本号收集起来给 UI 看。
fn check_env(spec: &'static ServerSpec, runner: &InstallRunner) -> Result<String, String> {
    let requires = spec.install.requires;
    if requires.is_empty() {
        return Ok(String::new());
    }
    let mut script = String::from("miss=''; ");
    script.push_str("for c in ");
    script.push_str(&requires.join(" "));
    script.push_str("; do command -v \"$c\" >/dev/null 2>&1 || miss=\"$miss $c\"; done; ");
    script.push_str("if [ -n \"$miss\" ]; then echo \"AIAPP_MISSING$miss\"; else ");
    for name in requires {
        // 带上命令名：UI 里那一行要读得懂（`node v20.11.1 · npm 10.2.4`）
        script.push_str(&format!(
            "printf '{name} %s\\n' \"$({name} --version 2>/dev/null | head -n 1)\"; "
        ));
    }
    script.push_str("fi");

    let mut command = command_for(runner, &script)?;
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let output = command
        .output()
        .map_err(|err| crate::trf!("无法检测运行环境：{err}", "Unable to check the runtime environment: {err}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    for line in stdout.lines() {
        let line = line.trim();
        if let Some(missing) = line.strip_prefix("AIAPP_MISSING") {
            let names = missing.split_whitespace().collect::<Vec<_>>().join(" / ");
            return Err(crate::trf!(
                "未找到 {names}：请先安装并确保在 PATH 里",
                "{names} not found: install it and make sure it is on PATH"
            ));
        }
    }
    let env = stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    Ok(env)
}

/// 把一段 sh 脚本变成本地 / 远端的命令。本地用登录 shell（能读到用户的 PATH，
/// 否则从访达启动的应用常常找不到 npm），远端用 `ssh -T`（不要 PTY：tty 会改写
/// 字节、破坏输出）。语言服务的探测与安装都走这里，两边路径只在命令上不同。
pub(crate) fn command_for(runner: &InstallRunner, script: &str) -> Result<Command, String> {
    match runner {
        InstallRunner::Local => {
            let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string());
            let mut command = crate::core::process::command(shell);
            command.arg("-lc").arg(script);
            Ok(command)
        }
        InstallRunner::Remote {
            host,
            password,
            dir,
        } => {
            let remote = format!(
                "{}{}",
                ssh::remote_cd(dir),
                format!("sh -lc {}", ssh::shell_quote(script))
            );
            ssh::build_ssh_command(host, password.as_deref(), &["-T"], Some(&remote))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::servers::server_for_language;

    fn spec() -> &'static ServerSpec {
        server_for_language("javascript").expect("javascript server")
    }

    #[test]
    fn percent_starts_small_and_caps() {
        let shared = Arc::new(InstallShared::default());
        shared.set_stage(InstallStage::Checking);
        let run = InstallRun {
            shared: shared.clone(),
            started: Instant::now(),
            spec: spec(),
        };
        assert_eq!(run.percent(), 6);

        shared.set_stage(InstallStage::Installing);
        assert!(run.percent() < 20);

        shared.set_stage(InstallStage::Failed("x".into()));
        assert_eq!(run.percent(), 0);

        shared.set_stage(InstallStage::Done);
        assert_eq!(run.percent(), 100);
    }

    /// 环境检测本身可以跑（它只 `command -v`，不装东西）：要么报出缺的命令名，
    /// 要么给出检测到的版本号。
    #[cfg(unix)]
    #[test]
    fn env_check_either_reports_missing_or_prints_versions() {
        match check_env(spec(), &InstallRunner::Local) {
            Ok(env) => assert!(
                env.is_empty() || env.contains("node") || env.contains("npm"),
                "unexpected env string: {env:?}"
            ),
            Err(reason) => assert!(reason.contains("未找到"), "{reason}"),
        }
    }
}
