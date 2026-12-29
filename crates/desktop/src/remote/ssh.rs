//! Remote Linux workspace support built on the system OpenSSH client.
//!
//! - Connection test: handshake / auth / environment detection in one command.
//! - Remote terminal: one-shot commands over SSH in the remote working directory.
//! - Remote explorer: `find` over SSH.
//! - Port forwarding: `ssh -N -L 127.0.0.1:<local>:127.0.0.1:<remote>` child processes.

use std::collections::HashSet;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::core::prefs::{expand_tilde, AuthMethod, HostConfig};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExecOutput {
    pub output: String,
    pub success: bool,
    pub code: Option<i32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TestReport {
    pub system: String,
    pub arch: String,
    pub home: String,
    pub chips: Vec<String>,
    pub latency_ms: u128,
    pub raw: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteEntry {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub depth: usize,
}

/// 一次远程列举的结果：条目 + 「有没有被条数 / 深度上限砍掉」。
///
/// 截断必须是能被看见的：以前悄悄停在 400 条上，界面上只会表现为「有的文件不显示」。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoteListing {
    pub entries: Vec<RemoteEntry>,
    pub truncated: bool,
}

/// 目录浏览器（[`list_remote_dir`]）一次最多拿多少条、最深几层。文件树按本地树的
/// 上限走，见 [`list_remote_tree_dirs`]。
const LIST_ENTRY_LIMIT: usize = 400;
const LIST_MAX_DEPTH: usize = 3;

pub fn shell_quote(value: &str) -> String {
    let mut out = String::from("'");
    for ch in value.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

pub fn remote_cd(dir: &str) -> String {
    let trimmed = dir.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let quoted = if trimmed.starts_with('~') && !trimmed.contains(char::is_whitespace) {
        trimmed.to_string()
    } else {
        shell_quote(trimmed)
    };
    format!("cd {quoted} && ")
}

/// Build an `ssh` command for the host. `password` is only used for password
/// auth (requires local `sshpass`; password is never written to disk).
pub fn build_ssh_command(
    host: &HostConfig,
    password: Option<&str>,
    options: &[&str],
    remote_command: Option<&str>,
) -> Result<Command, String> {
    if host.host.trim().is_empty() {
        return Err(crate::ui::i18n::tr("主机地址不能为空", "Host address cannot be empty").into());
    }
    let mut ssh_args: Vec<String> = vec![
        "-o".into(),
        "ConnectTimeout=8".into(),
        "-o".into(),
        "StrictHostKeyChecking=accept-new".into(),
        "-p".into(),
        host.port.max(1).to_string(),
    ];
    let mut program = "ssh".to_string();

    match host.auth {
        AuthMethod::Key => {
            ssh_args.push("-o".into());
            ssh_args.push("BatchMode=yes".into());
            let key = expand_tilde(&host.key_path);
            ssh_args.push("-i".into());
            ssh_args.push(key.to_string_lossy().to_string());
        }
        AuthMethod::Agent => {
            ssh_args.push("-o".into());
            ssh_args.push("BatchMode=yes".into());
        }
        AuthMethod::Password => {
            let Some(password) = password.filter(|p| !p.is_empty()) else {
                return Err(crate::ui::i18n::tr("密码认证需要填写密码", "Password auth requires a password").into());
            };
            ssh_args.push("-o".into());
            ssh_args.push("PreferredAuthentications=password".into());
            ssh_args.push("-o".into());
            ssh_args.push("PubkeyAuthentication=no".into());
            ssh_args.push("-o".into());
            ssh_args.push("NumberOfPasswordPrompts=1".into());
            program = "sshpass".to_string();
            // sshpass -e reads SSHPASS from the environment.
            let mut cmd = crate::core::process::command(&program);
            cmd.arg("-e");
            cmd.env("SSHPASS", password);
            return finish_ssh(cmd, &ssh_args, host, options, remote_command);
        }
    }

    let cmd = crate::core::process::command(&program);
    finish_ssh(cmd, &ssh_args, host, options, remote_command)
}

fn finish_ssh(
    mut cmd: Command,
    ssh_args: &[String],
    host: &HostConfig,
    options: &[&str],
    remote_command: Option<&str>,
) -> Result<Command, String> {
    cmd.args(ssh_args);
    cmd.args(options);
    cmd.arg(host.endpoint());
    if let Some(remote) = remote_command {
        cmd.arg(remote);
    }
    cmd.stdin(Stdio::null());
    Ok(cmd)
}

fn spawn_error(err: std::io::Error, host: &HostConfig) -> String {
    if err.kind() == std::io::ErrorKind::NotFound {
        match host.auth {
            AuthMethod::Password => {
                crate::ui::i18n::tr("未找到 sshpass：密码认证需要本机安装 sshpass，或改用 SSH 密钥 / ssh-agent。", "sshpass not found: password auth requires sshpass installed locally, or use an SSH key / ssh-agent.").into()
            }
            _ => crate::ui::i18n::tr("未找到 ssh 命令：请先安装 OpenSSH 客户端。", "ssh command not found: please install an OpenSSH client first.").into(),
        }
    } else {
        crate::trf!("无法启动 ssh：{err}", "Unable to start ssh: {err}")
    }
}

fn run_remote(
    host: &HostConfig,
    password: Option<&str>,
    cwd: Option<&str>,
    command: &str,
) -> Result<ExecOutput, String> {
    let full = match cwd {
        Some(dir) if !dir.trim().is_empty() => format!("{}{}", remote_cd(dir), command),
        _ => command.to_string(),
    };
    let mut cmd = build_ssh_command(host, password, &[], Some(&full))?;
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let output = cmd.output().map_err(|e| spawn_error(e, host))?;
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    let mut combined = stdout;
    if !stderr.trim().is_empty() {
        if !combined.is_empty() && !combined.ends_with('\n') {
            combined.push('\n');
        }
        combined.push_str(stderr.trim_end());
        combined.push('\n');
    }
    Ok(ExecOutput {
        output: combined,
        success: output.status.success(),
        code: output.status.code(),
    })
}

/// Test handshake + auth + environment in one SSH round trip.
pub fn test_connection(host: &HostConfig, password: Option<&str>) -> Result<TestReport, String> {
    let started = Instant::now();
    let probe = "printf 'AIAPP_OK\\n'; uname -srm 2>/dev/null; \
        (lsb_release -ds 2>/dev/null || (grep -E '^PRETTY_NAME=' /etc/os-release 2>/dev/null | cut -d= -f2- | tr -d '\"')); \
        (git --version 2>/dev/null || echo 'git missing'); \
        (node -v 2>/dev/null || echo 'node missing'); \
        (python3 --version 2>/dev/null || echo 'python missing'); \
        echo \"HOME=$HOME\"";
    let result = run_remote(host, password, None, probe)?;
    let latency_ms = started.elapsed().as_millis();
    if !result.success || !result.output.contains("AIAPP_OK") {
        let detail = result.output.trim();
        let detail = if detail.is_empty() {
            crate::ui::i18n::tr("SSH 握手或认证失败", "SSH handshake or authentication failed").to_string()
        } else {
            detail.to_string()
        };
        return Err(detail);
    }
    let mut report = parse_probe_output(&result.output);
    report.latency_ms = latency_ms;
    report.raw = result.output;
    Ok(report)
}

pub fn parse_probe_output(output: &str) -> TestReport {
    let mut report = TestReport::default();
    let mut uname: Option<String> = None;
    let mut distro: Option<String> = None;
    for line in output.lines() {
        let line = line.trim();
        if line.is_empty() || line == "AIAPP_OK" {
            continue;
        }
        if let Some(home) = line.strip_prefix("HOME=") {
            report.home = home.trim().to_string();
            continue;
        }
        if line.starts_with("Linux ") {
            uname = Some(line.to_string());
            continue;
        }
        if line.starts_with("git version ") {
            let ver = line.trim_start_matches("git version ").trim();
            report.chips.push(format!("git {}", short_version(ver)));
            continue;
        }
        if line.starts_with("git missing") {
            continue;
        }
        if let Some(v) = line.strip_prefix("v").filter(|v| v.starts_with(|c: char| c.is_ascii_digit())) {
            // node -v prints v20.11.0
            report.chips.push(format!("Node {}", short_version(v)));
            continue;
        }
        if line.starts_with("Python ") {
            let ver = line.trim_start_matches("Python ").trim();
            report.chips.push(format!("Python {}", short_version(ver)));
            continue;
        }
        if line == "node missing" || line == "python missing" {
            continue;
        }
        if distro.is_none() {
            distro = Some(line.to_string());
        }
    }
    if let Some(uname) = uname {
        let mut parts = uname.split_whitespace();
        let os = parts.next().unwrap_or("");
        let _release = parts.next();
        let arch = parts.next().unwrap_or("").to_string();
        report.arch = arch.clone();
        let sys_os = distro.unwrap_or_else(|| os.to_string());
        report.system = if arch.is_empty() {
            sys_os
        } else {
            format!("{sys_os} {arch}")
        };
        report.chips.insert(0, report.system.clone());
    } else if let Some(distro) = distro {
        report.chips.insert(0, distro.clone());
        report.system = distro;
    }
    report
}

fn short_version(version: &str) -> String {
    let mut parts = version.split('.');
    match (parts.next(), parts.next()) {
        (Some(major), Some(minor)) => format!("{major}.{}", minor.trim_end_matches(|c: char| !c.is_ascii_digit())),
        _ => version.to_string(),
    }
}

pub fn exec(host: &HostConfig, password: Option<&str>, cwd: &str, command: &str) -> ExecOutput {
    match run_remote(host, password, Some(cwd), command) {
        Ok(out) => out,
        Err(err) => ExecOutput {
            output: format!("{err}\n"),
            success: false,
            code: None,
        },
    }
}

const DIR_MARKER: &str = "AIAPP_DIRS";
const FILE_MARKER: &str = "AIAPP_FILES";
const ERR_CD_MARKER: &str = "AIAPP_ERR_CD";
const ERR_FIND_MARKER: &str = "AIAPP_ERR_FIND";

fn has_line(text: &str, needle: &str) -> bool {
    text.lines().any(|line| line.trim() == needle)
}

/// Quote a remote path for POSIX `sh`, keeping a leading `~` expandable so
/// `~/my dir` works instead of being treated as a literal directory name.
pub fn quote_remote_path(dir: &str) -> String {
    let dir = dir.trim();
    if dir.is_empty() || dir == "~" {
        return "~".to_string();
    }
    if let Some(rest) = dir.strip_prefix("~/") {
        if is_shell_safe(rest) {
            return format!("~/{rest}");
        }
        return format!("~/{}", shell_quote(rest));
    }
    if let Some(rest) = dir.strip_prefix('~') {
        if is_shell_safe(rest) {
            return dir.to_string();
        }
    }
    shell_quote(dir)
}

fn is_shell_safe(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | '@' | '+'))
}

/// Run a POSIX `sh` script no matter which login shell the remote account uses.
///
/// `ssh host '<command>'` hands the command to the user's *login* shell, which
/// on some hosts is `fish` / `csh` — those reject `if …; then …; fi`, so the
/// script would never run and the directory would look empty. Wrapping it in
/// `sh -c '…'` keeps the listing working there too.
pub(crate) fn posix_sh(script: &str) -> String {
    format!("sh -c {}", shell_quote(script))
}

/// Build the remote listing command.
///
/// Deliberately POSIX-portable and self-diagnosing:
/// - no GNU-only `find -printf` (absent on busybox / BSD / macOS hosts);
/// - no `2>/dev/null`: a failing `find` must never look like an empty dir;
/// - explicit markers so the caller can tell "empty" from "broken".
pub fn remote_list_command(dir: &str) -> String {
    remote_list_command_depth(dir, 4)
}

/// Same as [`remote_list_command`] but with a configurable recursion depth.
/// `depth = 1` lists only the direct children (used by the directory browser).
pub fn remote_list_command_depth(dir: &str, depth: usize) -> String {
    let target = quote_remote_path(dir);
    let depth = depth.max(1);
    let prune = "\\( -name .git -o -name node_modules -o -name target \\) -prune -o";
    let script = format!(
        "if cd {target}; then \
         echo {DIR_MARKER}; \
         find . -maxdepth {depth} {prune} -type d -print || echo {ERR_FIND_MARKER}; \
         echo {FILE_MARKER}; \
         find . -maxdepth {depth} {prune} \\( -type f -o -type l \\) -print || echo {ERR_FIND_MARKER}; \
         else echo {ERR_CD_MARKER}; fi"
    );
    posix_sh(&script)
}

/// 文件树（[`list_remote_tree_dirs`]）用的列举命令：**一个过滤都不做** —— 隐藏项、
/// `.git`、`node_modules` 都要显示（用户明确要求「一直显示，不管什么都要显示」）。
///
/// 不筛之后不能再整棵树 `find` 下去：`node_modules` / `.git` 动辄几万条，一次 SSH
/// 输出会被撑爆、还会在条目上限处被砍得看不出规律。所以这里只列「根目录 +
/// `subdirs`（已展开的目录）」各自的一层（`-maxdepth 1`），跟本地 `scan_dir` 一样
/// 「没展开的目录不读子项」，深度与展开状态由本地 [`crate::workspace::target`] 决定。
///
/// 每个目录各接一段 `head -n`：单个目录条目再多，输出也有上界，`find` 会因为管道
/// 关闭提前退出；截断本身由 [`parse_remote_listing`] 的 `truncated` 告诉界面。
pub fn remote_tree_command(dir: &str, subdirs: &[String], per_dir_limit: usize) -> String {
    let target = quote_remote_path(dir);
    let limit = per_dir_limit.max(1) + 1;
    let mut dirs_section = String::new();
    let mut files_section = String::new();
    // 根目录用 `.`，展开的子目录用 `./<相对路径>`：`find -print` 回来就带着
    // `./` 前缀，解析时不用再拼前缀（解析器也只认 `./` 开头的行）。
    let paths = std::iter::once(".".to_string())
        .chain(subdirs.iter().map(|rel| format!("./{rel}")));
    for path in paths {
        let quoted = shell_quote(&path);
        dirs_section.push_str(&format!(
            "find {quoted} -maxdepth 1 -type d -print | head -n {limit}; "
        ));
        files_section.push_str(&format!(
            "find {quoted} -maxdepth 1 \\( -type f -o -type l \\) -print | head -n {limit}; "
        ));
    }
    let script = format!(
        "if cd {target}; then \
         if command -v find >/dev/null 2>&1; then \
         echo {DIR_MARKER}; {dirs_section} \
         echo {FILE_MARKER}; {files_section} \
         else echo {ERR_FIND_MARKER}; fi; \
         else echo {ERR_CD_MARKER}; fi"
    );
    posix_sh(&script)
}

/// Keep the remote shell's own error text (minus our markers and `find` paths)
/// so the UI can show the real reason instead of a generic failure.
fn remote_error(text: &str, fallback: &str) -> String {
    let detail: Vec<&str> = text
        .lines()
        .map(|line| line.trim())
        .filter(|line| {
            !line.is_empty()
                && !line.starts_with("./")
                && !matches!(
                    *line,
                    DIR_MARKER | FILE_MARKER | ERR_CD_MARKER | ERR_FIND_MARKER
                )
        })
        .take(3)
        .collect();
    if detail.is_empty() {
        fallback.to_string()
    } else {
        let joined = detail.join(" ");
        let clipped: String = joined.chars().take(300).collect();
        format!("{fallback}（{clipped}）")
    }
}

/// Last-resort listing via `ls -1ap` (depth 0 only). Used when `find` is missing
/// or lacks a flag on the remote host, so the browser still works.
fn list_remote_dir_ls(
    host: &HostConfig,
    password: Option<&str>,
    dir: &str,
) -> Option<Vec<RemoteEntry>> {
    let target = quote_remote_path(dir);
    let command = posix_sh(&format!("cd {target} && ls -1ap"));
    let out = run_remote(host, password, None, &command).ok()?;
    if !out.success {
        return None;
    }
    Some(parse_ls_entries(&out.output))
}

pub fn parse_ls_entries(text: &str) -> Vec<RemoteEntry> {
    let mut entries: Vec<RemoteEntry> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r').trim_end();
        if line.is_empty() || matches!(line, "." | ".." | "./" | "../") {
            continue;
        }
        // `ls -p` marks directories with a trailing slash.
        let (name, is_dir) = match line.strip_suffix('/') {
            Some(name) => (name, true),
            None => (line, false),
        };
        if name.is_empty() || name.contains('/') {
            continue;
        }
        entries.push(RemoteEntry {
            path: name.to_string(),
            name: name.to_string(),
            is_dir,
            depth: 0,
        });
    }
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.cmp(&b.name)));
    entries
}

pub fn list_remote_dir(
    host: &HostConfig,
    password: Option<&str>,
    dir: &str,
) -> Result<Vec<RemoteEntry>, String> {
    let dir = remote_dir_or_dot(dir);
    let command = remote_list_command_depth(dir, 4);
    Ok(list_remote_dir_at(host, password, dir, command, LIST_ENTRY_LIMIT, LIST_MAX_DEPTH)?.entries)
}

/// Direct children only. Used by the "open working directory" browser: the
/// list stays short (no 400-entry truncation on big trees) and one round trip
/// is fast even for huge home directories.
pub fn list_remote_dir_shallow(
    host: &HostConfig,
    password: Option<&str>,
    dir: &str,
) -> Result<Vec<RemoteEntry>, String> {
    let dir = remote_dir_or_dot(dir);
    let command = remote_list_command_depth(dir, 1);
    Ok(list_remote_dir_at(host, password, dir, command, LIST_ENTRY_LIMIT, LIST_MAX_DEPTH)?.entries)
}

/// 文件树列举：列根目录 + `subdirs`（已展开的目录，工作区相对路径）各自的一层。
/// 条数 / 深度上限跟本地文件树一致（[`crate::workspace::TREE_ENTRY_LIMIT`] /
/// [`crate::workspace::MAX_DEPTH`]），并把截断标记带回来给界面。
pub fn list_remote_tree_dirs(
    host: &HostConfig,
    password: Option<&str>,
    dir: &str,
    subdirs: &[String],
) -> Result<RemoteListing, String> {
    let dir = remote_dir_or_dot(dir);
    let command = remote_tree_command(dir, subdirs, crate::workspace::TREE_ENTRY_LIMIT);
    list_remote_dir_at(
        host,
        password,
        dir,
        command,
        crate::workspace::TREE_ENTRY_LIMIT,
        crate::workspace::MAX_DEPTH,
    )
}

/// 空目录字符串按当前目录 `.` 处理。
fn remote_dir_or_dot(dir: &str) -> &str {
    if dir.trim().is_empty() {
        "."
    } else {
        dir.trim()
    }
}

/// 跑一次列举命令，把 `find` 的输出解析成 [`RemoteListing`]。`find` 不可用
/// （或登录 shell 把脚本搅了）时退到 `ls`，此时拿不到子目录，`truncated` 为 false。
fn list_remote_dir_at(
    host: &HostConfig,
    password: Option<&str>,
    dir: &str,
    command: String,
    max_entries: usize,
    max_depth: usize,
) -> Result<RemoteListing, String> {
    let out = run_remote(host, password, None, &command)?;
    let text = out.output.as_str();

    if has_line(text, ERR_CD_MARKER) {
        return Err(remote_error(
            text,
            &crate::trf!("无法进入远程目录：{dir}", "Unable to enter remote directory: {dir}"),
        ));
    }
    let has_markers = has_line(text, DIR_MARKER) && has_line(text, FILE_MARKER);
    if !has_markers || has_line(text, ERR_FIND_MARKER) {
        // `find` missing / unsupported on this host, or the remote login shell
        // mangled the script (fish / csh): degrade to `ls` so the browser still
        // works instead of claiming the directory is empty.
        if let Some(entries) = list_remote_dir_ls(host, password, dir) {
            return Ok(RemoteListing {
                entries,
                truncated: false,
            });
        }
        return Err(remote_error(
            text,
            &crate::trf!("无法读取远程目录：{dir}", "Unable to read remote directory: {dir}"),
        ));
    }

    let listing = parse_remote_listing(text, max_entries, max_depth);
    if listing.entries.is_empty() {
        // `find` may exist yet print nothing on exotic hosts; cross-check with
        // `ls` before telling the user the directory is empty.
        if let Some(entries) = list_remote_dir_ls(host, password, dir) {
            if !entries.is_empty() {
                return Ok(RemoteListing {
                    entries,
                    truncated: false,
                });
            }
        }
    }
    Ok(listing)
}

// -------------------------------------------------------------------------
// Remote repository discovery (multi-repo workspaces)
// -------------------------------------------------------------------------

const REPO_MARKER: &str = "AIAPP_REPOS";

/// 远程仓库 + 分支的输出行前缀（`AIAPP_REPO<TAB><rel><TAB><branch>`）。
const REPO_LINE: &str = "AIAPP_REPO";

/// Folders that never hold a project repository we care about.
const SKIP_REPO_DIRS: [&str; 8] = [
    "node_modules",
    "target",
    "dist",
    "build",
    "vendor",
    "out",
    "venv",
    "_build",
];

/// Build the remote command that snapshots a workspace for run-target detection.
///
/// One SSH round trip returns everything `run::detect` needs: the manifests that
/// decide targets (`Cargo.toml` / `package.json` / `pom.xml` / `build.gradle(.kts)`)
/// with their text, plus the paths whose existence matters (`src/main.rs`,
/// `src/bin/*.rs`, `mvnw`, `gradlew`, root `index.html` / `aiapp.json` / `app.json`)
/// and `node_modules` directories. Output shape (parsed locally by
/// `run::detect::parse_snapshot`):
///
/// ```text
/// AIAPP_SNAP
/// AIAPP_F <rel path>          (manifest with content follows until AIAPP_EOF)
/// …content…
/// AIAPP_EOF
/// AIAPP_P <rel path>          (file that only needs to exist)
/// AIAPP_D <rel path>          (directory that only needs to exist)
/// ```
pub fn remote_scan_script() -> String {
    // 与本地检测同样的剪枝规则：依赖 / 构建 / 工具缓存 / 临时目录都不进。
    let prune = "\\( -name .git -o -name node_modules -o -name target -o -name dist \
         -o -name build -o -name vendor -o -name out -o -name coverage -o -name venv \
         -o -name __pycache__ -o -name .gradle -o -name .idea -o -name .vscode \
         -o -name .next -o -name .nuxt -o -name \"tmp*\" \\) -prune";
    let manifests = "-name Cargo.toml -o -name package.json -o -name pom.xml \
         -o -name build.gradle -o -name build.gradle.kts";
    let markers = "-path \"*/src/main.rs\" -o -path \"*/src/bin/*.rs\" \
         -o -path \"./index.html\" -o -path \"./aiapp.json\" -o -path \"./app.json\" \
         -o -name mvnw -o -name gradlew";
    let script = format!(
        "if ! find . -maxdepth 0 >/dev/null 2>&1; then echo AIAPP_ERR_FIND; exit 0; fi; \
         echo AIAPP_SNAP; \
         find . -maxdepth 6 {prune} -o -type f \\( {manifests} -o {markers} \\) -print | \
         while IFS= read -r f; do \
           case \"$f\" in \
             *Cargo.toml|*package.json|*pom.xml|*build.gradle|*build.gradle.kts) \
               echo \"AIAPP_F ${{f#./}}\"; head -c 524288 \"$f\"; echo; echo AIAPP_EOF ;; \
             *) echo \"AIAPP_P ${{f#./}}\" ;; \
           esac; \
         done; \
         find . -maxdepth 6 -type d -name node_modules -prune -print | \
         while IFS= read -r d; do echo \"AIAPP_D ${{d#./}}\"; done"
    );
    posix_sh(&script)
}

/// Build the remote command that finds git repositories under `dir`.
///
/// Pure POSIX `sh` globbing (no `find` dependency): the directory itself plus
/// folders up to two levels deep, skipping hidden / build folders — the same
/// rule set as the local `git::discover_repos`. One `./<rel>/.git` line per
/// repository is printed (`./.git` when the directory itself is a repository).
pub fn remote_repo_command(dir: &str) -> String {
    let target = quote_remote_path(dir);
    let skip = SKIP_REPO_DIRS.join("|");
    let script = format!(
        "if cd {target}; then \
         echo {REPO_MARKER}; \
         [ -e .git ] && echo ./.git; \
         for a in */; do \
           [ -d \"$a\" ] || continue; \
           case \"${{a%/}}\" in {skip}) continue;; esac; \
           if [ -e \"$a/.git\" ]; then echo \"./$a.git\"; \
           else for b in \"$a\"*/; do \
             [ -d \"$b\" ] || continue; \
             case \"${{b##*/}}\" in {skip}) continue;; esac; \
             [ -e \"$b.git\" ] && echo \"./$b.git\"; \
           done; fi; \
         done; \
         else echo {ERR_CD_MARKER}; fi"
    );
    posix_sh(&script)
}

/// Parse [`remote_repo_command`] output into repository paths relative to the
/// scanned directory (`""` = the directory itself is a repository).
pub fn parse_repo_paths(text: &str) -> Vec<String> {
    let mut rels: Vec<String> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r').trim();
        let Some(rest) = line.strip_prefix("./") else {
            continue;
        };
        let rel = rest
            .strip_suffix("/.git")
            .or_else(|| rest.strip_suffix(".git"))
            .unwrap_or(rest);
        let rel = rel.trim_matches('/');
        if rel.is_empty() {
            rels.push(String::new());
            continue;
        }
        if rel.split('/').any(|part| {
            part.is_empty() || part.starts_with('.') || SKIP_REPO_DIRS.contains(&part)
        }) {
            continue;
        }
        rels.push(rel.to_string());
    }
    order_repo_rels(rels)
}

/// 仓库相对路径统一排序：去重、套在别的仓库里的不再单列、浅的在前（BFS）
/// 再按名字排。根目录自己是仓库（`""`）时只报它一个。
fn order_repo_rels(mut rels: Vec<String>) -> Vec<String> {
    if rels.iter().any(|rel| rel.is_empty()) {
        // The directory itself is a repository: it is the only one reported.
        return vec![String::new()];
    }
    rels.sort();
    rels.dedup();
    let mut out: Vec<String> = Vec::new();
    for rel in rels {
        // A repository nested inside another repository belongs to the outer.
        if out.iter().any(|kept| rel.starts_with(&format!("{kept}/"))) {
            continue;
        }
        out.push(rel);
    }
    // Shallow repositories first (BFS), then alphabetically.
    out.sort_by(|a, b| {
        a.matches('/')
            .count()
            .cmp(&b.matches('/').count())
            .then_with(|| a.cmp(b))
    });
    out
}

/// List the git repositories under a remote directory (the directory itself
/// included). Returns paths relative to `dir`; `""` means `dir` is itself a repo.
pub fn list_remote_repos(
    host: &HostConfig,
    password: Option<&str>,
    dir: &str,
) -> Result<Vec<String>, String> {
    let dir = if dir.trim().is_empty() { "." } else { dir.trim() };
    let out = run_remote(host, password, None, &remote_repo_command(dir))?;
    let text = out.output.as_str();
    if has_line(text, ERR_CD_MARKER) {
        return Err(remote_error(
            text,
            &crate::trf!(
                "无法进入远程目录：{dir}",
                "Unable to enter remote directory: {dir}"
            ),
        ));
    }
    if !has_line(text, REPO_MARKER) {
        // The script never ran (ssh failed or the login shell mangled it):
        // report the real error instead of pretending there is no repository.
        return Err(remote_error(
            text,
            &crate::trf!(
                "无法读取远程目录：{dir}",
                "Unable to read remote directory: {dir}"
            ),
        ));
    }
    Ok(parse_repo_paths(text))
}

/// Build the remote command that lists the workspace repositories *and* their
/// current branch in one round trip（「打开子项目」弹窗每行既写仓库名也写分支，
/// 一个仓库一次 SSH 太慢）。
///
/// 先按 [`remote_repo_command`] 的同一套规则列出仓库相对路径，再对每条路径跑
/// 一次 `git rev-parse`（远端本机调用，不走网络）；detached HEAD 退回短 hash，
/// 读不到分支就是空串。
pub fn remote_repo_branch_command(dir: &str) -> String {
    let target = quote_remote_path(dir);
    let skip = SKIP_REPO_DIRS.join("|");
    let script = format!(
        "if cd {target}; then \
         echo {REPO_MARKER}; \
         {{ if [ -e .git ]; then echo .; fi; \
            for a in */; do \
              [ -d \"$a\" ] || continue; \
              case \"${{a%/}}\" in {skip}) continue;; esac; \
              if [ -e \"$a/.git\" ]; then echo \"${{a%/}}\"; \
              else for b in \"$a\"*/; do \
                [ -d \"$b\" ] || continue; \
                case \"${{b##*/}}\" in {skip}) continue;; esac; \
                [ -e \"$b.git\" ] && echo \"${{b%/}}\"; \
              done; fi; \
            done; }} | while IFS= read -r rel; do \
              br=$(git -C \"$rel\" rev-parse --abbrev-ref HEAD 2>/dev/null); \
              if [ \"$br\" = HEAD ]; then \
                br=$(git -C \"$rel\" rev-parse --short HEAD 2>/dev/null); \
              fi; \
              printf '{REPO_LINE}\\t%s\\t%s\\n' \"$rel\" \"$br\"; \
            done; \
         else echo {ERR_CD_MARKER}; fi"
    );
    posix_sh(&script)
}

/// Parse [`remote_repo_branch_command`] output into `(rel path, branch)` pairs,
/// ordered like [`parse_repo_paths`]（浅的在前、套在别的仓库里的不单列）。
pub fn parse_repo_branches(text: &str) -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        let Some(rest) = line.strip_prefix(REPO_LINE) else {
            continue;
        };
        let Some(rest) = rest.strip_prefix('\t') else {
            continue;
        };
        // 分支名可能是空串（仓库没有提交 / git 不可用），此时只有两个字段。
        let (rel, branch) = rest.split_once('\t').unwrap_or((rest, ""));
        let Some(rel) = normalize_repo_rel(rel) else {
            continue;
        };
        if found.iter().any(|(kept, _)| *kept == rel) {
            continue;
        }
        found.push((rel, branch.trim().to_string()));
    }
    order_repo_rels(found.iter().map(|(rel, _)| rel.clone()).collect())
        .into_iter()
        .map(|rel| {
            let branch = found
                .iter()
                .find(|(known, _)| *known == rel)
                .map(|(_, branch)| branch.clone())
                .unwrap_or_default();
            (rel, branch)
        })
        .collect()
}

/// 远程脚本报上来的仓库路径归一成相对路径：`.`（工作区自己就是仓库）变成
/// `""`，隐藏目录与跳过的构建目录返回 `None`。
fn normalize_repo_rel(rel: &str) -> Option<String> {
    let rel = rel.trim().trim_start_matches("./").trim_matches('/');
    if rel.is_empty() || rel == "." {
        return Some(String::new());
    }
    if rel.split('/').any(|part| {
        part.is_empty() || part.starts_with('.') || SKIP_REPO_DIRS.contains(&part)
    }) {
        return None;
    }
    Some(rel.to_string())
}

/// List the git repositories under a remote directory together with their
/// current branch, in one SSH round trip. `""` means `dir` is itself a repo.
pub fn list_remote_repos_with_branches(
    host: &HostConfig,
    password: Option<&str>,
    dir: &str,
) -> Result<Vec<(String, String)>, String> {
    let dir = if dir.trim().is_empty() { "." } else { dir.trim() };
    let out = run_remote(host, password, None, &remote_repo_branch_command(dir))?;
    let text = out.output.as_str();
    if has_line(text, ERR_CD_MARKER) {
        return Err(remote_error(
            text,
            &crate::trf!(
                "无法进入远程目录：{dir}",
                "Unable to enter remote directory: {dir}"
            ),
        ));
    }
    if !has_line(text, REPO_MARKER) {
        return Err(remote_error(
            text,
            &crate::trf!(
                "无法读取远程目录：{dir}",
                "Unable to read remote directory: {dir}"
            ),
        ));
    }
    Ok(parse_repo_branches(text))
}

pub fn parse_remote_entries(text: &str) -> Vec<RemoteEntry> {
    parse_remote_listing(text, LIST_ENTRY_LIMIT, LIST_MAX_DEPTH).entries
}

/// 按调用方给的条数 / 深度上限解析远程列举输出（文件树用本地树的上限，浏览器用
/// [`LIST_ENTRY_LIMIT`] / [`LIST_MAX_DEPTH`]）。
///
/// 截断先排后排：`find` 回来的顺序跟目录深度无关，边读边砍会把某一层的条目整片
/// 丢掉；先按「浅的在前」排好，再砍掉超出上限的深层条目。
pub fn parse_remote_listing(text: &str, max_entries: usize, max_depth: usize) -> RemoteListing {
    // Two accepted shapes:
    // - marker sections: `AIAPP_DIRS` / `AIAPP_FILES` followed by `find -print` paths
    // - legacy `%y\t%P` lines (kept for compatibility with older captures)
    let marked = text
        .lines()
        .any(|line| matches!(line.trim(), DIR_MARKER | FILE_MARKER));
    let mut entries: Vec<RemoteEntry> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut in_dirs = false;
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        if marked {
            match line.trim() {
                DIR_MARKER => {
                    in_dirs = true;
                    continue;
                }
                FILE_MARKER => {
                    in_dirs = false;
                    continue;
                }
                ERR_CD_MARKER | ERR_FIND_MARKER => continue,
                _ => {}
            }
        }
        let (is_dir, path) = if marked {
            // `find . -print` always emits `./`-prefixed paths; anything else
            // (shell / find errors on stderr) is noise, not an entry.
            let Some(rest) = line.trim().strip_prefix("./") else {
                continue;
            };
            (in_dirs, rest.trim_end_matches('/'))
        } else {
            let mut parts = line.splitn(2, '\t');
            let kind = parts.next().unwrap_or("");
            let path = parts.next().unwrap_or("").trim();
            (kind == "d", path.trim_start_matches("./"))
        };
        if path.is_empty() || path == "." {
            continue;
        }
        // 同一个路径会来两次：根目录那趟 `find` 带出了展开目录本身，展开目录自己那趟
        // 又把它打印一遍。去重后条目数才不会被重复行吃掉。
        if !seen.insert(path.to_string()) {
            continue;
        }
        let depth = path.matches('/').count();
        let name = path.rsplit('/').next().unwrap_or(path).to_string();
        entries.push(RemoteEntry {
            path: path.to_string(),
            name,
            is_dir,
            depth,
        });
    }
    // directories first within each level, then alphabetically
    entries.sort_by(|a, b| {
        a.depth
            .cmp(&b.depth)
            .then_with(|| b.is_dir.cmp(&a.is_dir))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    // 超深 / 超量的条目在这一步砍掉，并且把「砍过」这件事带回去。
    let mut truncated = false;
    let before = entries.len();
    entries.retain(|entry| entry.depth <= max_depth);
    if entries.len() < before {
        truncated = true;
    }
    if entries.len() > max_entries {
        entries.truncate(max_entries);
        truncated = true;
    }
    RemoteListing { entries, truncated }
}

/// Read a remote file as text (used for read-only preview of remote files).
pub fn read_remote_file(
    host: &HostConfig,
    password: Option<&str>,
    cwd: &str,
    rel: &str,
) -> Result<String, String> {
    let out = run_remote(
        host,
        password,
        Some(cwd),
        &format!("cat {}", shell_quote(rel)),
    )?;
    if out.success {
        Ok(out.output)
    } else {
        Err(out.output.trim().to_string())
    }
}

/// 读远程文件的原始字节（预览服务把远程工作区的文件端给 WebView 用：设计稿 HTML、
/// 图片、PDF 都得原样搬回来，不能按文本损失掉）。
///
/// 失败时返回远程 `cat` 的 stderr（「No such file or directory」这种），调用方据此
/// 区分「文件不存在」与「SSH 本身出错」。
pub fn read_remote_file_bytes(
    host: &HostConfig,
    password: Option<&str>,
    cwd: &str,
    rel: &str,
) -> Result<Vec<u8>, String> {
    let full = format!("{}cat {}", remote_cd(cwd), shell_quote(rel));
    let mut cmd = build_ssh_command(host, password, &[], Some(&full))?;
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let output = cmd.output().map_err(|err| spawn_error(err, host))?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    Err(if stderr.is_empty() {
        crate::trf!(
            "读取远程文件失败（退出码 {:?}）",
            "Unable to read the remote file (exit code {:?})",
            output.status.code()
        )
    } else {
        stderr
    })
}

/// Run a command over SSH and return stdout on success (stderr/stdout on failure).
/// Used by remote git operations that parse stdout.
pub fn exec_stdout(
    host: &HostConfig,
    password: Option<&str>,
    cwd: &str,
    command: &str,
) -> Result<String, String> {
    let full = if cwd.trim().is_empty() {
        command.to_string()
    } else {
        format!("{}{}", remote_cd(cwd), command)
    };
    let mut cmd = build_ssh_command(host, password, &[], Some(&full))?;
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let output = cmd.output().map_err(|e| spawn_error(e, host))?;
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    if output.status.success() {
        Ok(stdout)
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(if stderr.is_empty() {
            stdout.trim().to_string()
        } else {
            stderr
        })
    }
}

/// Build an ssh `Command` that runs `command` in the remote working directory.
/// Used by the agent's command tool so the same capture/timeout/cancel loop works.
pub fn build_remote_command(
    host: &HostConfig,
    password: Option<&str>,
    cwd: &str,
    command: &str,
) -> Result<Command, String> {
    let full = if cwd.trim().is_empty() {
        command.to_string()
    } else {
        format!("{}{}", remote_cd(cwd), command)
    };
    build_ssh_command(host, password, &[], Some(&full))
}

/// Write text to a remote file, creating parent directories as needed.
pub fn write_remote_file(
    host: &HostConfig,
    password: Option<&str>,
    cwd: &str,
    rel: &str,
    content: &str,
) -> Result<(), String> {
    let rel = rel.trim_start_matches('/');
    let script = format!(
        "{}mkdir -p \"$(dirname {})\" && cat > {}",
        remote_cd(cwd),
        shell_quote(rel),
        shell_quote(rel)
    );
    let mut cmd = build_ssh_command(host, password, &[], Some(&script))?;
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| spawn_error(e, host))?;
    if let Some(mut stdin) = child.stdin.take() {
        use std::io::Write as _;
        stdin.write_all(content.as_bytes()).map_err(|e| {
            crate::trf!("写入远端文件失败：{e}", "Failed writing remote file: {e}")
        })?;
    }
    let output = child.wait_with_output().map_err(|e| {
        crate::trf!("等待远端写入失败：{e}", "Failed waiting for remote write: {e}")
    })?;
    if output.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(if err.is_empty() {
            crate::ui::i18n::tr("写入远端文件失败", "Failed to write remote file").to_string()
        } else {
            err
        })
    }
}

/// 把一份附件传到远端主机的附件目录（`<远端 $HOME>/.aiapp/attachments/<id>/<name>`）：
/// 字节走 ssh 的 stdin（`cat > 文件`），二进制安全；脚本末尾把 `$HOME` 打回来，远端
/// 路径才拼得成绝对路径 —— 远端开发时模型就是按这个路径读文件的。
///
/// 返回远端那份拷贝的绝对路径（如 `/root/.aiapp/attachments/att-1/需求.pdf`）。
pub fn upload_remote_attachment(
    host: &HostConfig,
    password: Option<&str>,
    id: &str,
    name: &str,
    bytes: &[u8],
) -> Result<String, String> {
    let rel = attachment_rel(id, name);
    let script = upload_attachment_script(&rel);
    let mut cmd = build_ssh_command(host, password, &[], Some(&script))?;
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| spawn_error(e, host))?;
    if let Some(mut stdin) = child.stdin.take() {
        use std::io::Write as _;
        stdin.write_all(bytes).map_err(|e| {
            crate::trf!("上传附件到远端失败：{e}", "Failed uploading the attachment: {e}")
        })?;
    }
    let output = child.wait_with_output().map_err(|e| {
        crate::trf!("等待远端上传失败：{e}", "Failed waiting for the remote upload: {e}")
    })?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if err.is_empty() {
            crate::ui::i18n::tr("上传附件到远端失败", "Failed to upload the attachment to the remote host")
                .to_string()
        } else {
            err
        });
    }
    let home = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if !home.starts_with('/') {
        return Err(crate::ui::i18n::tr(
            "远端没有报告家目录，附件传到哪里说不准",
            "The remote host did not report its home directory, so the attachment path is unknown",
        )
        .to_string());
    }
    Ok(format!("{home}/.aiapp/attachments/{rel}"))
}

/// 远端附件目录里的相对路径：`<id>/<name>`。
fn attachment_rel(id: &str, name: &str) -> String {
    format!("{id}/{name}")
}

/// 上传脚本：`$HOME` 放在双引号里展开（远端家目录只有它知道），相对路径用单引号
/// （文件名里的空格、中文、引号都照原样）；最后把 `$HOME` 打出来当返回值。
/// 整个脚本包在 `sh -c '…'` 里 —— 远端登录 shell 可能是 fish / csh（同 `remote_scan_script`）。
fn upload_attachment_script(rel: &str) -> String {
    format!("sh -c {}", shell_quote(&upload_attachment_command(rel)))
}

/// 上面那个脚本的内层命令（`sh -c` 里跑的那段）。
fn upload_attachment_command(rel: &str) -> String {
    let target = format!("\"$HOME/.aiapp/attachments/\"{}", shell_quote(rel));
    format!("mkdir -p \"$(dirname {target})\" && cat > {target} && printf '%s' \"$HOME\"")
}

// ---------------------------------------------------------------------------
// 远端项目技能包（`<dir>/.aiapp/skills/`）
// ---------------------------------------------------------------------------

const SKILL_MARKER: &str = "AIAPP_SKILLS";
const SKILL_FILE_MARKER: &str = "AIAPP_SKILL_F";
const SKILL_EOF_MARKER: &str = "AIAPP_SKILL_EOF";

/// 一个远端技能包文件：`(技能包 id, 文件名, 内容)`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteSkillFile {
    /// 技能包目录名（`.aiapp/skills/<id>/` 里的 `<id>`）。
    pub id: String,
    /// `SKILL.md` 或 `skill.json`。
    pub file: String,
    pub content: String,
}

/// 一次 SSH 取回远端项目自己的全部技能包文件：`<dir>/.aiapp/skills/<id>/SKILL.md`
/// （以及 `skill.json`）。目录不存在就是「还没有技能」，仍然打出 marker。
pub fn remote_skills_command(dir: &str) -> String {
    let target = quote_remote_path(dir);
    let script = format!(
        "if cd {target}; then \
         echo {SKILL_MARKER}; \
         for f in .aiapp/skills/*/SKILL.md .aiapp/skills/*/skill.json; do \
           [ -f \"$f\" ] || continue; \
           printf '{SKILL_FILE_MARKER} %s\\n' \"${{f#.aiapp/skills/}}\"; \
           cat \"$f\"; echo; \
           echo {SKILL_EOF_MARKER}; \
         done; \
         else echo {ERR_CD_MARKER}; fi"
    );
    posix_sh(&script)
}

/// 解析 [`remote_skills_command`] 的输出。不属于任何文件块的杂行（登录横幅、
/// 报错）直接丢掉，不污染技能内容。
pub fn parse_remote_skill_files(text: &str) -> Vec<RemoteSkillFile> {
    let mut out: Vec<RemoteSkillFile> = Vec::new();
    let mut current: Option<RemoteSkillFile> = None;
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed == SKILL_MARKER || trimmed == ERR_CD_MARKER {
            continue;
        }
        if trimmed == SKILL_EOF_MARKER {
            if let Some(file) = current.take() {
                out.push(file);
            }
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix(SKILL_FILE_MARKER) {
            if let Some(file) = current.take() {
                out.push(file);
            }
            let rel = rest.trim();
            if let Some((id, name)) = rel.split_once('/') {
                let id = id.trim();
                let name = name.trim();
                if !id.is_empty() && !name.is_empty() {
                    current = Some(RemoteSkillFile {
                        id: id.to_string(),
                        file: name.to_string(),
                        content: String::new(),
                    });
                }
            }
            continue;
        }
        if let Some(file) = current.as_mut() {
            file.content.push_str(line);
            file.content.push('\n');
        }
    }
    if let Some(file) = current.take() {
        out.push(file);
    }
    out
}

/// 读远端项目的技能包文件（一次 SSH）。
pub fn read_remote_skill_files(
    host: &HostConfig,
    password: Option<&str>,
    dir: &str,
) -> Result<Vec<RemoteSkillFile>, String> {
    let out = run_remote(host, password, None, &remote_skills_command(dir))?;
    let text = out.output.as_str();
    if has_line(text, ERR_CD_MARKER) {
        return Err(remote_error(
            text,
            &crate::trf!(
                "无法进入远程目录：{dir}",
                "Unable to enter remote directory: {dir}"
            ),
        ));
    }
    if !has_line(text, SKILL_MARKER) {
        // 脚本没跑起来（连不上 / 登录 shell 吞了命令）：如实报错，不要当成「没有技能」。
        return Err(remote_error(
            text,
            &crate::trf!(
                "无法读取远程目录：{dir}",
                "Unable to read remote directory: {dir}"
            ),
        ));
    }
    Ok(parse_remote_skill_files(text))
}

/// 删掉远端一个项目技能包目录（`<dir>/.aiapp/skills/<id>`）。目录不存在也算删成功。
/// `id` 是目录名：带路径分隔符或 `.` 开头的直接拒（不给远端 shell 注入的机会）。
pub fn remove_remote_skill_dir(
    host: &HostConfig,
    password: Option<&str>,
    dir: &str,
    id: &str,
) -> Result<(), String> {
    let id = id.trim();
    if id.is_empty() || id.contains('/') || id.contains('\\') || id.starts_with('.') {
        return Err(crate::trf!("无效的技能包名：{id}", "Invalid skill id: {id}"));
    }
    let rel = format!(".aiapp/skills/{id}");
    // `rm -rf` 删不存在的东西也算成功；真删不掉（没权限）时非零退出，如实回错。
    let command = format!(
        "rm -rf {} && {{ rmdir .aiapp/skills 2>/dev/null || true; }}",
        shell_quote(&rel)
    );
    exec_stdout(host, password, dir, &command).map(|_| ())
}

/// A live `ssh -N -L` port-forward process. Killed on drop.
pub struct ForwardProcess {
    pub local_port: u16,
    pub remote_port: u16,
    child: Child,
}

impl Drop for ForwardProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl ForwardProcess {
    pub fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

/// Pick a local port for a forward: `preferred` (the remote port) when it is free
/// on 127.0.0.1, otherwise the next free one up to +50, otherwise an ephemeral one.
/// Checked by binding, so the answer is only a hint — `ssh -L` still has the last word.
pub fn pick_local_port(preferred: u16) -> u16 {
    for offset in 0..50u16 {
        let Some(candidate) = preferred.checked_add(offset) else {
            break;
        };
        if std::net::TcpListener::bind(("127.0.0.1", candidate)).is_ok() {
            return candidate;
        }
    }
    std::net::TcpListener::bind(("127.0.0.1", 0))
        .ok()
        .and_then(|listener| listener.local_addr().ok())
        .map(|addr| addr.port())
        .unwrap_or(preferred)
}

/// Spawn `ssh -N -L 127.0.0.1:<local>:127.0.0.1:<remote>`.
pub fn spawn_port_forward(
    host: &HostConfig,
    password: Option<&str>,
    local_port: u16,
    remote_port: u16,
) -> Result<ForwardProcess, String> {
    let forward = format!("127.0.0.1:{local_port}:127.0.0.1:{remote_port}");
    let mut cmd = build_ssh_command(host, password, &["-N", "-L", &forward], None)?;
    cmd.stdout(Stdio::null())
        .stderr(Stdio::piped())
        .stdin(Stdio::null());
    let mut child = cmd.spawn().map_err(|e| spawn_error(e, host))?;
    std::thread::sleep(Duration::from_millis(350));
    match child.try_wait() {
        Ok(Some(status)) => {
            let mut msg = String::new();
            if let Some(mut stderr) = child.stderr.take() {
                use std::io::Read;
                let mut buf = Vec::new();
                let _ = stderr.read_to_end(&mut buf);
                msg = String::from_utf8_lossy(&buf).trim().to_string();
            }
            Err(if msg.is_empty() {
                crate::trf!("端口转发进程已退出（{status}）", "Port forwarding process exited ({status})")
            } else {
                msg
            })
        }
        Ok(None) => Ok(ForwardProcess {
            local_port,
            remote_port,
            child,
        }),
        Err(err) => Err(crate::trf!("无法检查端口转发进程：{err}", "Unable to check port forwarding process: {err}")),
    }
}

/// Find localhost ports printed by a remote command (e.g. Vite/Next dev servers)
/// so they can be registered as port forwards automatically.
pub fn detect_forward_ports(output: &str) -> Vec<u16> {
    let mut ports = Vec::new();
    for marker in ["localhost:", "127.0.0.1:"] {
        let mut rest = output;
        while let Some(idx) = rest.find(marker) {
            let after = &rest[idx + marker.len()..];
            let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(port) = digits.parse::<u16>() {
                if port >= 1024 && !ports.contains(&port) {
                    ports.push(port);
                }
            }
            rest = after;
        }
    }
    ports
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_probe_environment() {
        let text = "AIAPP_OK\nLinux 5.15.0-91-generic x86_64\nUbuntu 22.04.3 LTS\ngit version 2.43.0\nv20.11.1\nPython 3.12.3\nHOME=/home/deploy\n";
        let report = parse_probe_output(text);
        assert_eq!(report.system, "Ubuntu 22.04.3 LTS x86_64");
        assert_eq!(report.arch, "x86_64");
        assert_eq!(report.home, "/home/deploy");
        assert!(report.chips.contains(&"git 2.43".to_string()));
        assert!(report.chips.contains(&"Node 20.11".to_string()));
        assert!(report.chips.contains(&"Python 3.12".to_string()));
    }

    #[test]
    fn remote_scan_script_snapshots_manifests_and_markers() {
        let script = remote_scan_script();
        // 一次往返：标记 + 剪枝（依赖 / 构建目录不进）+ 要带内容的 manifest + 存在性标记。
        assert!(script.contains("AIAPP_SNAP"));
        assert!(script.contains("AIAPP_F"));
        assert!(script.contains("AIAPP_EOF"));
        assert!(script.contains("node_modules"));
        assert!(script.contains("Cargo.toml"));
        assert!(script.contains("package.json"));
        assert!(script.contains("src/main.rs"));
        // 整个脚本包在 sh -c '…' 里（远端的登录 shell 可能是 fish / csh）。
        assert!(script.starts_with("sh -c '"));
        assert!(script.ends_with('\''));
    }

    #[test]
    fn attachment_upload_script_quotes_the_path_and_reports_home() {
        let script = upload_attachment_script("att-1/需求 文档.pdf");
        // 远端登录 shell 可能是 fish / csh：脚本包在 sh -c '…' 里。
        assert!(script.starts_with("sh -c '"));
        let command = upload_attachment_command("att-1/需求 文档.pdf");
        // 家目录只有远端知道：`$HOME` 在双引号里展开，文件名用单引号照原样。
        assert!(command.contains("\"$HOME/.aiapp/attachments/\"'att-1/需求 文档.pdf'"));
        assert!(command.contains("mkdir -p"));
        assert!(command.contains("cat >"));
        assert!(command.contains("printf '%s' \"$HOME\""));
        // 文件名里的单引号不会把脚本拆坏。
        let command = upload_attachment_command("att-2/it's.pdf");
        assert!(command.contains("'att-2/it'\\''s.pdf'"));
    }

    #[test]
    fn pick_local_port_prefers_a_free_port() {
        // 先占一个端口，再要它 → 应该换到别的端口（不是同一个）。
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let taken = listener.local_addr().unwrap().port();
        let picked = pick_local_port(taken);
        assert_ne!(picked, taken);
        assert!(picked > 0);
    }

    #[test]
    fn detects_localhost_ports() {
        let out = "VITE ready\nLocal: http://localhost:5173/\nNetwork: http://127.0.0.1:3000/\napi: http://localhost:22\n";
        let ports = detect_forward_ports(out);
        assert_eq!(ports, vec![5173, 3000]);
    }

    #[test]
    fn builds_ssh_command_for_key_and_password() {
        let host = HostConfig {
            name: "dev".into(),
            host: "10.0.0.2".into(),
            port: 2222,
            user: "dev".into(),
            auth: AuthMethod::Key,
            key_path: "/tmp/id_ed25519".into(),
            ..Default::default()
        };
        let cmd = build_ssh_command(&host, None, &[], Some("uname")).unwrap();
        let program = cmd.get_program().to_string_lossy().to_string();
        assert_eq!(program, "ssh");
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().to_string())
            .collect();
        assert!(args.contains(&"BatchMode=yes".to_string()));
        assert!(args.contains(&"2222".to_string()));
        assert!(args.contains(&"dev@10.0.0.2".to_string()));
        assert_eq!(args.last().unwrap(), "uname");

        let host = HostConfig {
            auth: AuthMethod::Password,
            ..host
        };
        assert!(build_ssh_command(&host, None, &[], None).is_err());
        let cmd = build_ssh_command(&host, Some("secret"), &[], None).unwrap();
        assert_eq!(cmd.get_program().to_string_lossy(), "sshpass");
    }

    #[test]
    fn parses_marker_section_output() {
        let text = "AIAPP_DIRS\n.\n./src\n./src/lib\nAIAPP_FILES\n./index.html\n./src/app.js\n";
        let entries = parse_remote_entries(text);
        assert!(entries.iter().any(|e| e.path == "src" && e.is_dir && e.depth == 0));
        assert!(entries.iter().any(|e| e.path == "src/lib" && e.is_dir && e.depth == 1));
        assert!(entries.iter().any(|e| e.path == "index.html" && !e.is_dir && e.depth == 0));
        assert!(entries.iter().any(|e| e.path == "src/app.js" && !e.is_dir && e.depth == 1));
        // The root `.` entry is never emitted.
        assert!(!entries.iter().any(|e| e.path.is_empty() || e.path == "."));
    }

    #[test]
    fn parses_remote_entries() {
        let text = "d\tsrc\nf\tindex.html\nf\tsrc/app.js\nd\tsrc/lib\n";
        let entries = parse_remote_entries(text);
        // Directories come first at the same depth.
        assert_eq!(entries[0].path, "src");
        assert!(entries.iter().any(|e| e.path == "index.html" && !e.is_dir && e.depth == 0));
        assert!(entries.iter().any(|e| e.path == "src/app.js" && !e.is_dir && e.depth == 1));
        assert!(entries.iter().any(|e| e.path == "src/lib" && e.is_dir));
    }

    #[test]
    fn quotes_remote_paths_with_tilde_and_spaces() {
        assert_eq!(quote_remote_path(""), "~");
        assert_eq!(quote_remote_path("~"), "~");
        assert_eq!(quote_remote_path("~/proj"), "~/proj");
        assert_eq!(quote_remote_path("~/my proj"), "~/'my proj'");
        assert_eq!(quote_remote_path("/srv/my proj"), "'/srv/my proj'");
    }

    #[test]
    fn ignores_error_noise_in_marked_output() {
        let text = "AIAPP_DIRS\nfind: warning: unknown primary\n.\n./src\nAIAPP_FILES\n./a.txt\nAIAPP_ERR_FIND\n";
        let entries = parse_remote_entries(text);
        let paths: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, vec!["src", "a.txt"]);
    }

    #[test]
    fn parse_remote_listing_reports_truncation_and_drops_deep_entries() {
        let text = "AIAPP_DIRS\n./src\n./src/a\n./src/a/b\nAIAPP_FILES\n./top.txt\n./src/x.rs\n";
        // 深度上限 1：`src/a/b`（2 个斜杠）超深被砍，`truncated` 要标上。
        let listing = parse_remote_listing(text, 400, 1);
        let paths: Vec<&str> = listing.entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, vec!["src", "top.txt", "src/a", "src/x.rs"]);
        assert!(listing.truncated, "深度上限砍过条目就要标 truncated");

        // 条数上限 2：先按「浅的在前」排好再砍，根层条目不会因为 find 顺序被丢掉。
        let capped = parse_remote_listing(text, 2, 3);
        let paths: Vec<&str> = capped.entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths.len(), 2);
        assert!(paths.contains(&"src"), "{paths:?}");
        assert!(capped.truncated);

        // 都不超限时不报截断。
        let full = parse_remote_listing(text, 400, 3);
        assert!(!full.truncated);
        assert!(full.entries.iter().any(|e| e.path == "src/a/b" && e.is_dir));
    }

    #[test]
    fn remote_tree_command_filters_nothing_and_lists_one_level_per_requested_dir() {
        let subdirs = vec!["src".to_string(), "my dir".to_string()];
        let command = remote_tree_command("/srv/app", &subdirs, 2000);

        // 一个过滤都不做：隐藏项、.git、node_modules 都要显示。
        assert!(!command.contains("-name"), "{command}");
        assert!(!command.contains("-prune"), "{command}");
        // 只列根目录 + 已展开目录各自的一层（目录 / 文件两趟），不再整棵树 find 下去。
        assert_eq!(command.matches("-maxdepth 1").count(), 6, "{command}");
        assert!(!command.contains("-maxdepth 8"), "{command}");
        for path in ["./src", "./my dir"] {
            // 带空格的目录名要引起来，否则远端 shell 会把它拆成两段。
            assert!(command.contains(path), "{path}: {command}");
        }
        // 单个目录的条目数有上界：
        // 目录多到几万条时 find 会因为管道关闭提前退出，输出量不会撑爆一次 SSH。
        assert!(command.contains("| head -n 2001"), "{command}");
        // find 缺失时仍然要报错（以前靠 `|| echo 标记`，现在管道吃掉了退出码，改用
        // command -v 显式判定）。
        assert!(command.contains("command -v find"), "{command}");
        assert!(command.contains(ERR_FIND_MARKER), "{command}");
    }

    #[cfg(unix)]
    #[test]
    fn remote_tree_command_lists_everything_including_hidden_and_ignored_dirs() {
        use std::fs;
        let base = std::env::temp_dir().join(format!("aiapp-ssh-tree-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("src/deep/one/two")).unwrap();
        fs::write(base.join("src/deep/one/two/main.rs"), "x").unwrap();
        fs::write(base.join(".env"), "KEY=1").unwrap();
        fs::create_dir_all(base.join(".hidden")).unwrap();
        fs::write(base.join(".hidden/x.txt"), "x").unwrap();
        fs::create_dir_all(base.join(".git/objects")).unwrap();
        fs::write(base.join(".git/HEAD"), "ref: refs/heads/main").unwrap();
        fs::create_dir_all(base.join("node_modules/pkg")).unwrap();
        fs::write(base.join("node_modules/pkg/i.js"), "x").unwrap();
        fs::create_dir_all(base.join("build")).unwrap();
        fs::write(base.join("build/out.js"), "x").unwrap();

        // 展开 src 一路到最深处，外加 node_modules / .hidden / .git / build：每条路径
        // 的子项都得列回来。
        let subdirs: Vec<String> = [
            "src",
            "src/deep",
            "src/deep/one",
            "src/deep/one/two",
            "node_modules",
            "node_modules/pkg",
            ".hidden",
            ".git",
            "build",
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
        let command = remote_tree_command(
            base.to_string_lossy().as_ref(),
            &subdirs,
            crate::workspace::TREE_ENTRY_LIMIT,
        );
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(&command)
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let listing = parse_remote_listing(
            &text,
            crate::workspace::TREE_ENTRY_LIMIT,
            crate::workspace::MAX_DEPTH,
        );
        let paths: Vec<&str> = listing.entries.iter().map(|e| e.path.as_str()).collect();
        // 深层文件照旧列得到（同一目录一层层展开）。
        assert!(paths.contains(&"src/deep/one/two/main.rs"), "{text}");
        // 隐藏文件、隐藏目录、.git、node_modules、build 一个都不少。
        for path in [".env", ".hidden/x.txt", ".git/HEAD", "node_modules/pkg/i.js", "build/out.js"] {
            assert!(paths.contains(&path), "{path} 没列出来: {text}");
        }
        // 路径没被重复列（根目录那趟和展开目录那趟会打印同一个目录）。
        let mut unique = paths.clone();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), paths.len(), "{text}");
        assert!(!listing.truncated, "{text}");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn parse_remote_listing_dedupes_paths_listed_twice() {
        // 根目录那趟 `find` 带出 `./src`，展开目录 src 那趟又把自己打印一遍。
        let text = "AIAPP_DIRS\n./\n./src\n./src\nAIAPP_FILES\n./a.txt\n./src/min.js\n";
        let listing = parse_remote_listing(text, 400, 3);
        let paths: Vec<&str> = listing.entries.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, vec!["src", "a.txt", "src/min.js"]);
    }

    #[test]
    fn parses_ls_fallback_output() {
        let entries = parse_ls_entries(".\n..\nsrc/\nREADME.md\ndir with space/\n");
        assert!(entries.iter().any(|e| e.name == "src" && e.is_dir));
        assert!(entries.iter().any(|e| e.name == "README.md" && !e.is_dir));
        assert!(entries.iter().any(|e| e.name == "dir with space" && e.is_dir));
        assert!(!entries.iter().any(|e| e.name == "." || e.name == ".."));
    }

    #[cfg(unix)]
    #[test]
    fn remote_list_command_lists_files_and_dirs() {
        use std::fs;
        let base = std::env::temp_dir().join(format!("aiapp-ssh-list-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("src/lib")).unwrap();
        fs::create_dir_all(base.join("node_modules/pkg")).unwrap();
        fs::create_dir_all(base.join("dir with space")).unwrap();
        fs::write(base.join("README.md"), "hi").unwrap();
        fs::write(base.join("src/main.rs"), "fn main() {}").unwrap();
        fs::write(base.join("dir with space/a.txt"), "a").unwrap();

        let command = remote_list_command(base.to_string_lossy().as_ref());
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(&command)
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let entries = parse_remote_entries(&text);
        assert!(entries.iter().any(|e| e.path == "src" && e.is_dir && e.depth == 0), "{text}");
        assert!(entries.iter().any(|e| e.path == "README.md" && !e.is_dir && e.depth == 0), "{text}");
        assert!(entries.iter().any(|e| e.path == "src/main.rs" && !e.is_dir && e.depth == 1), "{text}");
        assert!(entries.iter().any(|e| e.path == "dir with space/a.txt" && e.depth == 1), "{text}");
        // Pruned build dirs never show up.
        assert!(!entries.iter().any(|e| e.path.starts_with("node_modules")), "{text}");
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn shallow_list_command_keeps_dotfiles_and_skips_nested_entries() {
        use std::fs;
        let base = std::env::temp_dir().join(format!("aiapp-ssh-shallow-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        // A home directory that only holds dotfiles must not read as "empty".
        fs::create_dir_all(base.join(".ssh")).unwrap();
        fs::write(base.join(".bashrc"), "x").unwrap();
        fs::create_dir_all(base.join("deep/nested")).unwrap();

        let command = remote_list_command_depth(base.to_string_lossy().as_ref(), 1);
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(&command)
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let entries = parse_remote_entries(&text);
        assert!(entries.iter().any(|e| e.name == ".ssh" && e.is_dir), "{text}");
        assert!(entries.iter().any(|e| e.name == ".bashrc" && !e.is_dir), "{text}");
        assert!(entries.iter().any(|e| e.name == "deep" && e.is_dir), "{text}");
        // Depth 1: nothing below the direct children.
        assert!(entries.iter().all(|e| e.depth == 0), "{text}");
        assert!(!entries.iter().any(|e| e.name == "nested"), "{text}");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn wraps_remote_list_command_in_posix_sh() {
        // The script runs under `sh -c` so non-POSIX login shells (fish/csh)
        // can still list a directory.
        let command = remote_list_command("/srv/my proj");
        assert!(command.starts_with("sh -c '"), "{command}");
        // Single quotes inside the path are escaped for the outer shell.
        let quoted = remote_list_command("/srv/it's here");
        assert!(quoted.contains("'\\''"), "{quoted}");
        // A plain POSIX shell still runs the wrapped command end to end.
        let base = std::env::temp_dir().join(format!("aiapp-posix-sh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("src")).unwrap();
        std::fs::write(base.join("a.txt"), "x").unwrap();
        let command = remote_list_command(base.to_string_lossy().as_ref());
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(&command)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        let entries = parse_remote_entries(&text);
        assert!(entries.iter().any(|e| e.path == "src" && e.is_dir), "{text}");
        assert!(entries.iter().any(|e| e.path == "a.txt" && !e.is_dir), "{text}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn parse_repo_paths_handles_root_nested_and_build_dirs() {
        let text = "AIAPP_REPOS\n./alpha/.git\n./beta/gamma/.git\n./node_modules/x/.git\n./.hidden/y/.git\n./alpha/sub/.git\n";
        assert_eq!(
            parse_repo_paths(text),
            vec!["alpha".to_string(), "beta/gamma".to_string()]
        );
        // The scanned directory itself being a repository wins outright.
        let root = "AIAPP_REPOS\n./.git\n./alpha/.git\n";
        assert_eq!(parse_repo_paths(root), vec![String::new()]);
        // ssh noise never becomes a repository.
        assert!(parse_repo_paths("Permission denied\n").is_empty());
    }

    #[test]
    fn parse_repo_branches_keeps_branches_and_drops_noise() {
        let text = "AIAPP_REPOS\nAIAPP_REPO\talpha\tmain\nAIAPP_REPO\tbeta/gamma\tfeature/x\nAIAPP_REPO\tnode_modules/x\tmain\nAIAPP_REPO\talpha/sub\tdev\nAIAPP_REPO\tempty-repo\t\nssh: connection refused\n";
        // 排序与 `parse_repo_paths` 一致：浅的在前，同深度按名字。
        assert_eq!(
            parse_repo_branches(text),
            vec![
                ("alpha".to_string(), "main".to_string()),
                ("empty-repo".to_string(), String::new()),
                ("beta/gamma".to_string(), "feature/x".to_string()),
            ]
        );
        // 工作区根自己就是仓库时只报它一个。
        let root = "AIAPP_REPOS\nAIAPP_REPO\t.\ttrunk\nAIAPP_REPO\talpha\tmain\n";
        assert_eq!(
            parse_repo_branches(root),
            vec![(String::new(), "trunk".to_string())]
        );
        assert!(parse_repo_branches("Permission denied\n").is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn remote_repo_branch_command_reports_repo_and_branch_in_one_pass() {
        use std::fs;
        let base = std::env::temp_dir().join(format!("aiapp-ssh-branches-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("alpha")).unwrap();
        fs::create_dir_all(base.join("beta/gamma")).unwrap();
        fs::create_dir_all(base.join("alpha/nested")).unwrap();
        fs::create_dir_all(base.join("plain/src")).unwrap();
        let git = |dir: &std::path::Path, args: &[&str]| {
            std::process::Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(args)
                .output()
        };
        let has_git = git(&base, &["--version"]).is_ok();
        if has_git {
            for repo in [base.join("alpha"), base.join("beta/gamma")] {
                if git(&repo, &["init", "-q"]).is_err() {
                    continue;
                }
                git(&repo, &["config", "user.email", "t@example.com"]);
                git(&repo, &["config", "user.name", "t"]);
                git(&repo, &["commit", "-q", "--allow-empty", "-m", "init"]);
            }
        } else {
            // 没有 git 时也照样能扫出仓库（分支是空串）。
            fs::create_dir_all(base.join("alpha/.git")).unwrap();
            fs::create_dir_all(base.join("beta/gamma/.git")).unwrap();
        }

        let command = remote_repo_branch_command(base.to_string_lossy().as_ref());
        assert!(command.starts_with("sh -c '"), "{command}");
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(&command)
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let found = parse_repo_branches(&text);
        let rels: Vec<&str> = found.iter().map(|(rel, _)| rel.as_str()).collect();
        assert_eq!(rels, vec!["alpha", "beta/gamma"], "{text}");
        if has_git {
            // 两个仓库都提交过：分支名读得出来（默认分支可能是 main 或 master）。
            for (rel, branch) in &found {
                assert!(
                    branch == "main" || branch == "master",
                    "{rel} 的分支没读出来：{branch:?}（{text}）"
                );
            }
        }
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn remote_repo_command_discovers_multi_repo_workspace() {
        use std::fs;
        let base = std::env::temp_dir().join(format!("aiapp-ssh-repos-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("alpha/.git")).unwrap();
        fs::create_dir_all(base.join("alpha/nested/.git")).unwrap();
        fs::create_dir_all(base.join("beta/gamma/.git")).unwrap();
        fs::create_dir_all(base.join("node_modules/pkg/.git")).unwrap();
        fs::create_dir_all(base.join("plain/src")).unwrap();

        let command = remote_repo_command(base.to_string_lossy().as_ref());
        assert!(command.starts_with("sh -c '"), "{command}");
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(&command)
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            parse_repo_paths(&text),
            vec!["alpha".to_string(), "beta/gamma".to_string()],
            "{text}"
        );

        // The directory itself is a repository.
        let single = std::env::temp_dir().join(format!("aiapp-ssh-repo-root-{}", std::process::id()));
        let _ = fs::remove_dir_all(&single);
        fs::create_dir_all(single.join(".git")).unwrap();
        fs::create_dir_all(single.join("sub")).unwrap();
        let command = remote_repo_command(single.to_string_lossy().as_ref());
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(&command)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        assert_eq!(parse_repo_paths(&text), vec![String::new()], "{text}");
        let _ = fs::remove_dir_all(&single);

        // A missing directory is reported, never mistaken for "no repository".
        let missing = remote_repo_command("/definitely/not/here-aiapp");
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(&missing)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        assert!(has_line(&text, ERR_CD_MARKER), "{text}");
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn remote_skills_command_dumps_every_project_skill_file() {
        let base = std::env::temp_dir().join(format!("aiapp-ssh-skills-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join(".aiapp/skills/req")).unwrap();
        std::fs::create_dir_all(base.join(".aiapp/skills/old")).unwrap();
        std::fs::write(
            base.join(".aiapp/skills/req/SKILL.md"),
            "---\nname: 请求封装\ndescription: 统一走 utils/request\n---\n统一走 utils/request\n",
        )
        .unwrap();
        std::fs::write(
            base.join(".aiapp/skills/old/skill.json"),
            "{\"name\":\"旧技能\",\"instruction\":\"旧做法\"}",
        )
        .unwrap();
        let command = remote_skills_command(base.to_string_lossy().as_ref());
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(&command)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        assert!(has_line(&text, SKILL_MARKER), "{text}");
        let files = parse_remote_skill_files(&text);
        assert_eq!(files.len(), 2, "{text}");
        let req = files.iter().find(|file| file.id == "req").unwrap();
        assert_eq!(req.file, "SKILL.md");
        assert!(req.content.contains("name: 请求封装"), "{:?}", req.content);
        let old = files.iter().find(|file| file.id == "old").unwrap();
        assert_eq!(old.file, "skill.json");
        assert!(old.content.contains("旧做法"));

        // 没有 `.aiapp/skills/` 的目录：marker 照打，文件为空（不是错误）。
        let empty = std::env::temp_dir().join(format!("aiapp-ssh-skills-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&empty);
        std::fs::create_dir_all(&empty).unwrap();
        let command = remote_skills_command(empty.to_string_lossy().as_ref());
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(&command)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        assert!(has_line(&text, SKILL_MARKER), "{text}");
        assert!(parse_remote_skill_files(&text).is_empty(), "{text}");

        // 目录不存在：报错 marker。
        let missing = remote_skills_command("/definitely/not/here-aiapp");
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(&missing)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        assert!(has_line(&text, ERR_CD_MARKER), "{text}");
        let _ = std::fs::remove_dir_all(&base);
        let _ = std::fs::remove_dir_all(&empty);
    }

    #[test]
    fn remove_remote_skill_dir_rejects_bad_ids_before_touching_ssh() {
        let host = HostConfig::default();
        for id in ["", "..", ".hidden", "a/b", "a\\b"] {
            let err = remove_remote_skill_dir(&host, None, "/tmp", id)
                .expect_err("bad skill ids are rejected");
            assert!(!err.is_empty(), "{id}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn remote_list_command_reports_missing_dir() {
        let command = remote_list_command("/definitely/not/here-aiapp");
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(&command)
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        // Must be reported as an error, never as an empty directory.
        assert!(has_line(&text, ERR_CD_MARKER), "{text}");
        assert!(parse_remote_entries(&text).is_empty(), "{text}");
        let message = remote_error(&text, "fallback");
        assert!(message.contains("fallback"), "{message}");
        assert!(!message.contains(ERR_CD_MARKER), "{message}");
    }
}

