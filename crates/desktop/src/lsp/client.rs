//! 语言服务客户端：把编译好的 LSP server 作为子进程拉起，在它的 stdin / stdout
//! 上跑 `Content-Length` 分帧的 JSON-RPC。
//!
//! 这里只管协议与进程，不管「现在该不该起服务」（那是 `service` 与 `app::lsp`
//! 的事）。三条线程各管一件事：
//!
//! * 读线程：解析 stdout 上的帧；响应按 id 交回等待中的请求，通知放进收件箱；
//! * 错误线程：把 stderr 收进环形日志（不排空的话管道写满会把 server 卡死）；
//! * 调用方：`request` / `notify` 写 stdin，写操作由一把锁串起来。
//!
//! server 发来的反向请求（`client/registerCapability`、`workspace/configuration`
//! 这类）在读线程里直接应答，否则有些 server 会一直等着。

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{mpsc, Arc, Mutex};

use serde_json::{json, Value};

use super::servers::ServerSpec;

/// 一次请求的回执：`Ok(result)` 或 `Err(服务端 error / 管道断了)`。
pub(crate) type Reply = Result<Value, String>;

/// stderr 环形日志与收件箱的上限：够看最近的错，不会一直长。
const MAX_LOG_LINES: usize = 200;
const MAX_INBOX: usize = 64;
const MAX_LINE_CHARS: usize = 400;

struct Shared {
    /// server 的 stdin：请求从这里写，读线程应答反向请求时也用它。
    stdin: Mutex<ChildStdin>,
    pending: Mutex<HashMap<i64, mpsc::Sender<Reply>>>,
    inbox: Mutex<VecDeque<Value>>,
    log: Mutex<VecDeque<String>>,
    alive: AtomicBool,
}

impl Shared {
    fn write_message(&self, message: &Value) -> Result<(), String> {
        let body = serde_json::to_vec(message).map_err(|err| err.to_string())?;
        let mut stdin = self.stdin.lock().unwrap_or_else(|err| err.into_inner());
        write!(stdin, "Content-Length: {}\r\n\r\n", body.len()).map_err(|err| err.to_string())?;
        stdin.write_all(&body).map_err(|err| err.to_string())?;
        stdin.flush().map_err(|err| err.to_string())
    }

    fn push_log(&self, line: String) {
        let mut log = self.log.lock().unwrap_or_else(|err| err.into_inner());
        if log.len() >= MAX_LOG_LINES {
            log.pop_front();
        }
        log.push_back(clip(&line, MAX_LINE_CHARS));
    }

    /// 进程走了：等着的请求一股脑失败（丢掉 sender，接收端会看到断开）。
    fn mark_dead(&self) {
        self.alive.store(false, Ordering::SeqCst);
        self.pending
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .clear();
    }
}

fn clip(text: &str, max: usize) -> String {
    let trimmed = text.trim_end_matches(['\r', '\n']);
    if trimmed.chars().count() <= max {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(max).collect();
    out.push('…');
    out
}

/// 语言服务子进程。`Arc` 共享：服务状态机与编辑器上的 provider 各持一份。
pub(crate) struct LspClient {
    shared: Arc<Shared>,
    child: Mutex<Child>,
    next_id: AtomicI64,
    spec: &'static ServerSpec,
    /// 工作区根（本地目录或远端目录）：显示与日志用。
    root: PathBuf,
    pid: u32,
}

impl LspClient {
    /// 在 `root` 里起 server（本地：直接起 `spec.id` 这个可执行文件）。
    pub(crate) fn spawn(spec: &'static ServerSpec, root: &PathBuf) -> Result<Arc<LspClient>, String> {
        let mut command = crate::core::process::command(spec.id);
        command.args(spec.args).current_dir(root);
        Self::from_command(spec, root, command)
    }

    /// 用给定的命令起 server（远程工作区：命令是 `ssh -T host 'cd dir && server'`）。
    pub(crate) fn from_command(
        spec: &'static ServerSpec,
        root: &PathBuf,
        mut command: Command,
    ) -> Result<Arc<LspClient>, String> {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                format!("未找到 {}：{}", spec.id, err)
            } else {
                format!("无法启动 {}：{}", spec.id, err)
            }
        })?;
        let stdin = child.stdin.take().ok_or("语言服务没有 stdin")?;
        let stdout = child.stdout.take().ok_or("语言服务没有 stdout")?;
        let stderr = child.stderr.take().ok_or("语言服务没有 stderr")?;
        let pid = child.id();

        let shared = Arc::new(Shared {
            stdin: Mutex::new(stdin),
            pending: Mutex::new(HashMap::new()),
            inbox: Mutex::new(VecDeque::new()),
            log: Mutex::new(VecDeque::new()),
            alive: AtomicBool::new(true),
        });

        {
            let shared = shared.clone();
            std::thread::spawn(move || read_loop(stdout, shared));
        }
        {
            let shared = shared.clone();
            std::thread::spawn(move || {
                let reader = BufReader::new(stderr);
                for line in reader.lines().map_while(Result::ok) {
                    shared.push_log(line);
                }
            });
        }

        Ok(Arc::new(LspClient {
            shared,
            child: Mutex::new(child),
            next_id: AtomicI64::new(1),
            spec,
            root: root.clone(),
            pid,
        }))
    }

    pub(crate) fn spec(&self) -> &'static ServerSpec {
        self.spec
    }

    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }

    /// 发一条请求，返回回执的接收端。管道已断时直接是 `Err`。
    pub(crate) fn request(&self, method: &str, params: Value) -> Result<mpsc::Receiver<Reply>, String> {
        if !self.is_alive() {
            return Err("语言服务已退出".to_string());
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::channel();
        self.shared
            .pending
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .insert(id, tx);
        let message = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        if let Err(err) = self.shared.write_message(&message) {
            self.shared
                .pending
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .remove(&id);
            return Err(err);
        }
        Ok(rx)
    }

    /// 发一条通知（不等响应）。
    pub(crate) fn notify(&self, method: &str, params: Value) {
        let message = json!({"jsonrpc": "2.0", "method": method, "params": params});
        if let Err(err) = self.shared.write_message(&message) {
            self.shared.push_log(format!("发送 {method} 失败：{err}"));
        }
    }

    /// 取走 server 发来的通知（`publishDiagnostics` 等），收件箱随即清空。
    pub(crate) fn take_inbox(&self) -> Vec<Value> {
        let mut inbox = self.shared.inbox.lock().unwrap_or_else(|err| err.into_inner());
        inbox.drain(..).collect()
    }

    pub(crate) fn is_alive(&self) -> bool {
        self.shared.alive.load(Ordering::SeqCst)
    }

    /// 最近 `max` 行日志（先 stderr，server 自己的 `window/logMessage` 另记）。
    pub(crate) fn log_tail(&self, max: usize) -> Vec<String> {
        let log = self.shared.log.lock().unwrap_or_else(|err| err.into_inner());
        let skip = log.len().saturating_sub(max);
        log.iter().skip(skip).cloned().collect()
    }

    /// 结束子进程。幂等：`stop` 与 `Drop` 都会调。
    pub(crate) fn shutdown(&self) {
        self.shared.mark_dead();
        let mut child = self.child.lock().unwrap_or_else(|err| err.into_inner());
        let _ = child.kill();
        let _ = child.wait();
    }
}

impl Drop for LspClient {
    fn drop(&mut self) {
        self.shared.mark_dead();
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// 读线程：剥 `Content-Length` 头，读完一整帧就分发。
fn read_loop(stdout: impl Read, shared: Arc<Shared>) {
    let mut reader = BufReader::new(stdout);
    let mut content_length: Option<usize> = None;
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            let Some(length) = content_length.take() else {
                continue;
            };
            let mut body = vec![0u8; length];
            if reader.read_exact(&mut body).is_err() {
                break;
            }
            match serde_json::from_slice::<Value>(&body) {
                Ok(value) => dispatch(&shared, value),
                Err(err) => shared.push_log(format!("解析服务端消息失败：{err}")),
            }
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("Content-Length:") {
            content_length = rest.trim().parse::<usize>().ok();
        }
    }
    shared.mark_dead();
}

/// 一条服务端消息：响应交回等待中的请求，通知进收件箱，反向请求就地应答。
fn dispatch(shared: &Shared, value: Value) {
    let id = value.get("id").cloned();
    let method = value
        .get("method")
        .and_then(Value::as_str)
        .map(str::to_string);

    match (id, method) {
        (Some(id), Some(method)) => {
            // server → client 的请求。`workspace/configuration` 要按 items 的条数
            // 回一串空配置，其余回 null：一个都不回的话 server 会一直等。
            let result = if method == "workspace/configuration" {
                let count = value
                    .pointer("/params/items")
                    .and_then(Value::as_array)
                    .map(|items| items.len())
                    .unwrap_or(0);
                Value::Array(vec![Value::Null; count])
            } else {
                Value::Null
            };
            let reply = json!({"jsonrpc": "2.0", "id": id, "result": result});
            if let Err(err) = shared.write_message(&reply) {
                shared.push_log(format!("应答 {method} 失败：{err}"));
            }
        }
        (Some(id), None) => {
            let key = id
                .as_i64()
                .or_else(|| id.as_str().and_then(|text| text.parse::<i64>().ok()));
            let Some(key) = key else { return };
            let sender = shared
                .pending
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .remove(&key);
            let Some(sender) = sender else { return };
            let reply = match value.get("error") {
                Some(error) => Err(error.to_string()),
                None => Ok(value.get("result").cloned().unwrap_or(Value::Null)),
            };
            let _ = sender.send(reply);
        }
        (None, Some(method)) => {
            if method == "window/logMessage" {
                if let Some(message) = value.pointer("/params/message").and_then(Value::as_str) {
                    shared.push_log(message.to_string());
                }
            }
            let mut inbox = shared.inbox.lock().unwrap_or_else(|err| err.into_inner());
            if inbox.len() >= MAX_INBOX {
                inbox.pop_front();
            }
            inbox.push_back(value);
        }
        (None, None) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> &'static ServerSpec {
        super::super::servers::server_for_language("javascript").expect("javascript server")
    }

    /// 用一段 `sh` 充数：按 `Content-Length` 读一帧请求，回一帧结果。
    #[cfg(unix)]
    #[test]
    fn round_trip_over_stdio() {
        let script = r#"
            IFS= read -r header
            len=${header#Content-Length: }
            len=$(printf '%s' "$len" | tr -d '\r')
            IFS= read -r blank
            body=$(head -c "$len")
            reply='{"jsonrpc":"2.0","id":1,"result":{"ok":true}}'
            printf 'Content-Length: %s\r\n\r\n%s' "${#reply}" "$reply"
            sleep 0.2
        "#;
        let mut command = Command::new("sh");
        command.arg("-c").arg(script);
        let root = std::env::temp_dir();
        let client = LspClient::from_command(spec(), &root, command).expect("spawn sh");
        let rx = client.request("initialize", json!({})).expect("request");
        let reply = rx.recv_timeout(std::time::Duration::from_secs(5)).expect("reply");
        let value = reply.expect("no protocol error");
        assert_eq!(value["ok"], json!(true));
        client.shutdown();
    }

    #[test]
    fn clip_shortens_long_lines() {
        let long = "x".repeat(500);
        let out = clip(&long, 400);
        assert_eq!(out.chars().count(), 401);
        assert!(out.ends_with('…'));
        assert_eq!(clip("abc\n", 400), "abc");
    }
}
