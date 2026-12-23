//! Remote Linux workspace support built on the system OpenSSH client.
//!
//! - Connection test: handshake / auth / environment detection in one command.
//! - Remote terminal: one-shot commands over SSH in the remote working directory.
//! - Remote explorer: `find` over SSH.
//! - Port forwarding: `ssh -N -L 127.0.0.1:<local>:127.0.0.1:<remote>` child processes.

use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::prefs::{expand_tilde, AuthMethod, HostConfig};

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

fn remote_cd(dir: &str) -> String {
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
        return Err(crate::i18n::tr("主机地址不能为空", "Host address cannot be empty").into());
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
                return Err(crate::i18n::tr("密码认证需要填写密码", "Password auth requires a password").into());
            };
            ssh_args.push("-o".into());
            ssh_args.push("PreferredAuthentications=password".into());
            ssh_args.push("-o".into());
            ssh_args.push("PubkeyAuthentication=no".into());
            ssh_args.push("-o".into());
            ssh_args.push("NumberOfPasswordPrompts=1".into());
            program = "sshpass".to_string();
            // sshpass -e reads SSHPASS from the environment.
            let mut cmd = Command::new(&program);
            cmd.arg("-e");
            cmd.env("SSHPASS", password);
            return finish_ssh(cmd, &ssh_args, host, options, remote_command);
        }
    }

    let cmd = Command::new(&program);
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
                crate::i18n::tr("未找到 sshpass：密码认证需要本机安装 sshpass，或改用 SSH 密钥 / ssh-agent。", "sshpass not found: password auth requires sshpass installed locally, or use an SSH key / ssh-agent.").into()
            }
            _ => crate::i18n::tr("未找到 ssh 命令：请先安装 OpenSSH 客户端。", "ssh command not found: please install an OpenSSH client first.").into(),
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
            crate::i18n::tr("SSH 握手或认证失败", "SSH handshake or authentication failed").to_string()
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

pub fn list_remote_dir(
    host: &HostConfig,
    password: Option<&str>,
    dir: &str,
) -> Result<Vec<RemoteEntry>, String> {
    let dir = if dir.trim().is_empty() { "." } else { dir.trim() };
    let command = format!(
        "cd {} && find . -maxdepth 4 \\( -name .git -o -name node_modules -o -name target \\) -prune -o -printf '%y\\t%P\\n' 2>/dev/null | sort",
        if dir.starts_with('~') && !dir.contains(char::is_whitespace) {
            dir.to_string()
        } else {
            shell_quote(dir)
        }
    );
    let out = run_remote(host, password, None, &command)?;
    if !out.success {
        return Err(out.output.trim().to_string());
    }
    Ok(parse_remote_entries(&out.output))
}

pub fn parse_remote_entries(text: &str) -> Vec<RemoteEntry> {
    let mut entries: Vec<RemoteEntry> = Vec::new();
    for line in text.lines() {
        let mut parts = line.splitn(2, '\t');
        let kind = parts.next().unwrap_or("");
        let path = parts.next().unwrap_or("").trim().trim_start_matches("./");
        if path.is_empty() {
            continue;
        }
        let is_dir = kind == "d";
        let depth = path.matches('/').count();
        if depth > 3 || entries.len() >= 400 {
            continue;
        }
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
    entries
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
    fn parses_remote_entries() {
        let text = "d\tsrc\nf\tindex.html\nf\tsrc/app.js\nd\tsrc/lib\n";
        let entries = parse_remote_entries(text);
        // Directories come first at the same depth.
        assert_eq!(entries[0].path, "src");
        assert!(entries.iter().any(|e| e.path == "index.html" && !e.is_dir && e.depth == 0));
        assert!(entries.iter().any(|e| e.path == "src/app.js" && !e.is_dir && e.depth == 1));
        assert!(entries.iter().any(|e| e.path == "src/lib" && e.is_dir));
    }
}
