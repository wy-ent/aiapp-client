//! 语言服务的状态：当前语言对应的 server、就绪与否、已打开的文档与诊断。
//!
//! 这里不碰 GPUI：拉起进程在后台线程里做（[`StartOutcome`] 送回 UI 线程），
//! 什么时候该起、该停、什么时候把诊断画到编辑器上，都是 `app::lsp` 的事。

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Instant;

use serde_json::{json, Value};

use super::client::{LspClient, Reply};
use super::install::InstallRun;
use super::servers::ServerSpec;

/// 状态栏日志留多少行。
const MAX_LOG_LINES: usize = 120;

/// 语言服务现在是什么状态：界面的圆点颜色与文案都按它来。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LspPhase {
    /// 开关被关掉了。
    Disabled,
    /// 当前文件的语言没有可用的语言服务。
    Unsupported,
    /// 有服务，但本机（或远端）没装它的二进制。
    NotInstalled,
    /// 正在起进程、等 `initialize` 回来。
    Starting,
    /// 初始化完成：跳转 / 补全 / 悬停可用。
    Ready,
    /// 起不来，或者中途退出了，里面是一句话原因。
    Failed(String),
}

/// 语言服务所在的工作区：本地目录，或远端主机上的目录。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ServiceRoot {
    pub dir: PathBuf,
    /// 远端主机名；`None` = 本地工作区。
    pub remote_host: Option<String>,
}

impl ServiceRoot {
    /// 信息卡片上「位置」那一行。
    pub(crate) fn display(&self) -> String {
        match &self.remote_host {
            Some(host) => format!("远程 · {host} · {}", self.dir.display()),
            None => format!("本地工作区 · {}", self.dir.display()),
        }
    }

    /// 工作区相对路径 → `file://` URI（server 靠它认文档）。
    pub(crate) fn uri_for(&self, rel: &str) -> String {
        file_uri(&self.dir.join(rel))
    }

    /// `file://` URI → 工作区相对路径；不是本工作区的文档返回 `None`。
    pub(crate) fn rel_from_uri(&self, uri: &str) -> Option<String> {
        let path = uri_to_path(uri)?;
        let rel = path.strip_prefix(&self.dir).ok()?;
        Some(rel.to_string_lossy().replace('\\', "/"))
    }
}

/// `initialize` / 探测的结果，由后台线程送回 UI 线程。
pub(crate) enum StartOutcome {
    Started {
        client: Arc<LspClient>,
        /// `initialize` 的回执：`Starting` 期间在 ticker 里取。
        init: mpsc::Receiver<Reply>,
    },
    /// 没装这个 server（本地找不到二进制 / 远端 `command -v` 没结果）。
    NotInstalled,
    Failed(String),
}

/// 工作区的语言服务状态。
pub(crate) struct LanguageService {
    pub phase: LspPhase,
    /// 当前激活文件的语言（`ui::highlight::language_for_path` 的返回值）。
    pub language: String,
    /// 这门语言对应的服务规格（没有可用服务时为 `None`）。
    pub server: Option<&'static ServerSpec>,
    /// 服务所在的工作区；`None` = 还没绑定工作区。
    pub root: Option<ServiceRoot>,
    /// 当前激活文件的相对路径（文档同步与诊断都按它）。
    pub active_rel: Option<String>,
    /// 每个文档最近一次 `publishDiagnostics` 的结果：rel → 诊断。
    pub diagnostics: HashMap<String, Vec<lsp_types::Diagnostic>>,
    /// 正在跑的一键安装。
    pub install: Option<InstallRun>,
    /// server 进程的常驻内存（MB），每 2 秒刷一次。
    pub mem_mb: Option<u64>,
    /// 文档有改动，等 ticker 合并后发 `didChange`。
    pub pending_sync: bool,
    /// 代数：停止 / 换目标后加一，旧的后台结果按它丢弃。
    pub generation: u64,
    /// 编辑器上已装载的 provider 身份（文档 URI）。`None` = 没装载。
    pub providers: Option<String>,
    pub started_at: Option<Instant>,
    pub log: VecDeque<String>,
    client: Option<Arc<LspClient>>,
    init: Option<mpsc::Receiver<Reply>>,
    /// 已 `didOpen` 的文档版本号：rel → version。
    docs: HashMap<String, i32>,
    /// 正在后台探测 / 起进程（`StartOutcome` 从这条通道回来）。
    start_rx: Option<mpsc::Receiver<StartOutcome>>,
    /// server 进程的内存占用，由监控线程写、ticker 读。
    mem: Arc<Mutex<Option<u64>>>,
    /// 编辑器上一次画上去的诊断（按 rel 记）：没变就不必重画。
    pub applied_diagnostics: Option<String>,
    /// 这个目标已经试过起服务：试过还不行就停在「未安装 / 失败」，不每帧重试。
    /// 换目标、开关重开、装上服务、手动重试时清掉。
    pub tried: bool,
}

impl LanguageService {
    pub(crate) fn new() -> Self {
        Self {
            phase: LspPhase::Unsupported,
            language: String::new(),
            server: None,
            root: None,
            active_rel: None,
            diagnostics: HashMap::new(),
            install: None,
            mem_mb: None,
            pending_sync: false,
            generation: 0,
            providers: None,
            started_at: None,
            log: VecDeque::new(),
            client: None,
            init: None,
            docs: HashMap::new(),
            start_rx: None,
            mem: Arc::new(Mutex::new(None)),
            applied_diagnostics: None,
            tried: false,
        }
    }

    pub(crate) fn push_log(&mut self, line: impl Into<String>) {
        if self.log.len() >= MAX_LOG_LINES {
            self.log.pop_front();
        }
        self.log.push_back(line.into());
    }

    pub(crate) fn is_ready(&self) -> bool {
        self.phase == LspPhase::Ready
    }

    pub(crate) fn client(&self) -> Option<&Arc<LspClient>> {
        self.client.as_ref()
    }

    /// 有没有后台状态需要 ticker 每 200ms 看一眼：启动中、就绪（收通知 + 同步文档），
    /// 或者有安装 / 起进程在跑。
    pub(crate) fn needs_tick(&self) -> bool {
        matches!(self.phase, LspPhase::Starting | LspPhase::Ready)
            || self.install.is_some()
            || self.start_rx.is_some()
    }

    /// 换目标（换文件语言 / 换工作区 / 关开关）：停掉现有进程，状态由调用方重设。
    pub(crate) fn stop(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        if let Some(client) = self.client.take() {
            client.shutdown();
        }
        self.init = None;
        self.start_rx = None;
        self.docs.clear();
        self.diagnostics.clear();
        self.providers = None;
        self.pending_sync = false;
        self.mem_mb = None;
        self.applied_diagnostics = None;
        self.started_at = None;
        *self.mem.lock().unwrap_or_else(|err| err.into_inner()) = None;
    }

    /// 装好之后接上 service：`initialize` 回执留到 ticker 里取。
    pub(crate) fn adopt(&mut self, client: Arc<LspClient>, init: mpsc::Receiver<Reply>) {
        self.init = Some(init);
        self.started_at = Some(Instant::now());
        self.spawn_mem_monitor(client.clone());
        self.client = Some(client);
    }

    /// 起进程后由一个轻量线程每 2 秒读一次 RSS（`ps`），读不到就不显示。
    fn spawn_mem_monitor(&self, client: Arc<LspClient>) {
        let mem = self.mem.clone();
        let pid = client.pid();
        std::thread::spawn(move || loop {
            if !client.is_alive() {
                break;
            }
            if let Some(kb) = process_rss_kb(pid) {
                *mem.lock().unwrap_or_else(|err| err.into_inner()) = Some(kb / 1024);
            }
            std::thread::sleep(std::time::Duration::from_secs(2));
        });
    }

    /// ticker 里读一次内存占用。
    pub(crate) fn refresh_mem(&mut self) {
        self.mem_mb = *self.mem.lock().unwrap_or_else(|err| err.into_inner());
    }

    /// 后台探测 / 起进程的结果，还没回来就是 `None`。
    pub(crate) fn take_start_outcome(&mut self) -> Option<StartOutcome> {
        let rx = self.start_rx.as_mut()?;
        match rx.try_recv() {
            Ok(outcome) => {
                self.start_rx = None;
                Some(outcome)
            }
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.start_rx = None;
                Some(StartOutcome::Failed(crate::ui::i18n::tr(
                    "语言服务的启动线程意外退出",
                    "The language service launcher exited unexpectedly",
                ).to_string()))
            }
        }
    }

    pub(crate) fn set_start_receiver(&mut self, rx: mpsc::Receiver<StartOutcome>) {
        self.start_rx = Some(rx);
    }

    /// `initialize` 的回执，还没回来就是 `None`。
    pub(crate) fn take_init_reply(&mut self) -> Option<Reply> {
        let rx = self.init.as_mut()?;
        match rx.try_recv() {
            Ok(reply) => {
                self.init = None;
                Some(reply)
            }
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.init = None;
                Some(Err("语言服务已退出".to_string()))
            }
        }
    }

    /// `initialize` 回来了：应答 `initialized`，随后由调用方补 `didOpen`。
    pub(crate) fn handshake_done(&mut self) -> Option<Arc<LspClient>> {
        self.init = None;
        let client = self.client.clone()?;
        client.notify("initialized", json!({}));
        Some(client)
    }

    /// 打开一个文档：记下版本号并发 `textDocument/didOpen`。
    pub(crate) fn did_open(
        &mut self,
        client: &LspClient,
        root: &ServiceRoot,
        rel: &str,
        language_id: &str,
        text: String,
    ) {
        self.docs.insert(rel.to_string(), 1);
        client.notify(
            "textDocument/didOpen",
            json!({
                "textDocument": {
                    "uri": root.uri_for(rel),
                    "languageId": language_id,
                    "version": 1,
                    "text": text,
                }
            }),
        );
    }

    /// 文档改动：全量同步（`TextDocumentSyncKind.Full`），版本号 +1。
    pub(crate) fn did_change(
        &mut self,
        client: &LspClient,
        root: &ServiceRoot,
        rel: &str,
        text: String,
    ) {
        let version = self
            .docs
            .entry(rel.to_string())
            .and_modify(|v| *v += 1)
            .or_insert(1);
        client.notify(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": root.uri_for(rel), "version": *version },
                "contentChanges": [{ "text": text }],
            }),
        );
    }

    pub(crate) fn close_doc(&mut self, client: &LspClient, root: &ServiceRoot, rel: &str) {
        if self.docs.remove(rel).is_some() {
            client.notify(
                "textDocument/didClose",
                json!({ "textDocument": { "uri": root.uri_for(rel) } }),
            );
        }
        self.diagnostics.remove(rel);
    }

    pub(crate) fn has_doc(&self, rel: &str) -> bool {
        self.docs.contains_key(rel)
    }
}

/// `ps -o rss= -p <pid>`：进程常驻内存（KB）。拿不到就返回 `None`。
#[cfg(unix)]
fn process_rss_kb(pid: u32) -> Option<u64> {
    let output = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout).trim().parse().ok()
}

#[cfg(not(unix))]
fn process_rss_kb(_pid: u32) -> Option<u64> {
    None
}

/// 本地路径 → `file://` URI。只转义 URI 里不能裸写的字节。
pub(crate) fn file_uri(path: &Path) -> String {
    let text = path.to_string_lossy();
    let mut out = String::from("file://");
    if !text.starts_with('/') {
        // Windows 盘符：`C:\…` → `/C:/…`
        out.push('/');
    }
    for byte in text.as_bytes() {
        let ch = *byte as char;
        if ch.is_ascii_alphanumeric() || matches!(ch, '/' | '-' | '_' | '.' | '~' | ':') {
            out.push(ch);
        } else if ch == '\\' {
            out.push('/');
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// `file://` URI → 本地路径（反转义 `%XX`）。
pub(crate) fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let mut bytes = Vec::with_capacity(rest.len());
    let mut chars = rest.bytes();
    while let Some(byte) = chars.next() {
        if byte == b'%' {
            let high = chars.next()?;
            let low = chars.next()?;
            let pair = [high, low];
            let hex = std::str::from_utf8(&pair).ok()?;
            bytes.push(u8::from_str_radix(hex, 16).ok()?);
        } else {
            bytes.push(byte);
        }
    }
    let text = String::from_utf8(bytes).ok()?;
    // `/C:/…` → `C:/…`（Windows 盘符）
    let trimmed = text
        .strip_prefix('/')
        .filter(|rest| {
            let mut chars = rest.chars();
            matches!(
                (chars.next(), chars.next()),
                (Some(letter), Some(':')) if letter.is_ascii_alphabetic()
            )
        })
        .map(str::to_string)
        .unwrap_or(text);
    Some(PathBuf::from(trimmed))
}

/// 诊断消息的缓存键：内容和它一样就不必重画。
pub(crate) fn diagnostics_key(diagnostics: &[lsp_types::Diagnostic]) -> String {
    let mut key = String::new();
    for diagnostic in diagnostics {
        key.push_str(&format!(
            "{}:{}:{}-{}:{}:{};",
            diagnostic.range.start.line,
            diagnostic.range.start.character,
            diagnostic.range.end.line,
            diagnostic.range.end.character,
            diagnostic
                .severity
                .map(|severity| format!("{severity:?}"))
                .unwrap_or_default(),
            diagnostic.message
        ));
    }
    key
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_round_trip_keeps_spaces_and_cjk() {
        let path = PathBuf::from("/Users/peng/我的 项目/src/main.js");
        let uri = file_uri(&path);
        assert!(uri.starts_with("file:///Users/peng/"));
        assert!(!uri.contains(' '));
        assert_eq!(uri_to_path(&uri).as_deref(), Some(path.as_path()));
    }

    #[test]
    fn relative_path_maps_both_ways() {
        let root = ServiceRoot {
            dir: PathBuf::from("/Users/peng/moon-web"),
            remote_host: None,
        };
        let uri = root.uri_for("src/utils/format.js");
        assert_eq!(uri, "file:///Users/peng/moon-web/src/utils/format.js");
        assert_eq!(
            root.rel_from_uri(&uri).as_deref(),
            Some("src/utils/format.js")
        );
        // 工作区外的文档不算这个工作区的
        assert!(root.rel_from_uri("file:///tmp/other.js").is_none());
    }

    #[test]
    fn stop_clears_documents_and_diagnostics() {
        let mut service = LanguageService::new();
        service.diagnostics.insert("a.js".into(), Vec::new());
        service.providers = Some("file:///a.js".into());
        let before = service.generation;
        service.stop();
        assert!(service.diagnostics.is_empty());
        assert!(service.providers.is_none());
        assert_eq!(service.generation, before + 1);
    }

    #[test]
    fn remote_root_label_names_the_host() {
        let root = ServiceRoot {
            dir: PathBuf::from("/srv/app"),
            remote_host: Some("moon-dev".into()),
        };
        assert!(root.display().contains("moon-dev"));
        assert_eq!(root.uri_for("main.js"), "file:///srv/app/main.js");
    }
}
