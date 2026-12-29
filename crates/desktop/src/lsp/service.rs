//! 语言服务的状态：每门 server 一份运行状态，加上整个工作区的注册表。
//!
//! 这里不碰 GPUI：拉起进程在后台线程里做（[`StartOutcome`] 送回 UI 线程），
//! 什么时候该起、该停、什么时候把诊断画到编辑器上，都是 `app::lsp` 的事。
//!
//! 一个工作区里可以同时跑多个 server（Rust 的 rust-analyzer、TS 的
//! typescript-language-server……），所以状态按 server 分开存（[`ServerRuntime`]），
//! 注册表（[`LanguageService`]）只管：当前工作区、列表里哪几门被关掉了、日志、
//! 以及编辑器上装载的 provider / 诊断（这两样只有一份，跟着当前文件走）。

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Instant;

use serde_json::{json, Value};

use super::client::{LspClient, Reply};
use super::install::InstallRun;
use super::servers::{ServerSpec, SERVERS};

/// 时间线上留多少行日志：四门服务共用一条时间线，按服务单独看时别被别的门挤没了。
const MAX_LOG_LINES: usize = 400;

/// 一门语言服务现在是什么状态：界面上的圆点颜色与文案都按它来。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LspPhase {
    /// 没在跑，也不打算起：不在 IDE 模式、没绑定工作区，或者被「全部停止」按下了。
    Stopped,
    /// 用户在列表里把这门服务关掉了。
    Disabled,
    /// 有服务，但本机（或远端）没装它的二进制。
    NotInstalled,
    /// 正在起进程、等 `initialize` 回来。
    Starting,
    /// 初始化完成：跳转 / 补全 / 悬停可用。
    Ready,
    /// 起不来，或者中途退出了，里面是一句话原因。
    Failed(String),
}

impl LspPhase {
    /// 这门服务在跑（有进程，或者马上就有）。
    pub(crate) fn is_live(&self) -> bool {
        matches!(self, LspPhase::Starting | LspPhase::Ready)
    }
}

/// 这一门服务现在该不该跑：设置里的开关开着，并且「开了自动启动」或者「用户这次
/// 手动要求过它跑」。轻量模式不看这里——`lsp_refresh` 直接把工作区目标清掉。
pub(crate) fn server_wanted(enabled: bool, auto_start: bool, manual: bool) -> bool {
    enabled && (auto_start || manual)
}

/// 语言服务所在的工作区：本地目录，或远端主机上的目录。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ServiceRoot {
    pub dir: PathBuf,
    /// 远端主机名；`None` = 本地工作区。
    pub remote_host: Option<String>,
}

impl ServiceRoot {
    /// 详情面板上「位置」那一行。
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

/// 一条语言服务日志：哪门服务写的、写了什么。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LspLogLine {
    /// 写这条日志的服务名（`ServerSpec::id`）。
    pub server: &'static str,
    pub text: String,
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
    /// 二进制找得到但跑不起来（rustup 代理缺组件这类）：界面给「安装」，不是「重启」。
    Broken(String),
    Failed(String),
}

/// 一门 server 的运行状态（一个 server 一份，互不干扰）。
pub(crate) struct ServerRuntime {
    pub spec: &'static ServerSpec,
    pub phase: LspPhase,
    /// 这门 server 正在跟的文档（它负责的语言的当前文件）：文档同步与诊断都按它。
    pub active_rel: Option<String>,
    /// 每个文档最近一次 `publishDiagnostics` 的结果：rel → 诊断。
    pub diagnostics: HashMap<String, Vec<lsp_types::Diagnostic>>,
    /// 正在跑的一键安装。
    pub install: Option<InstallRun>,
    /// server 进程的常驻内存（MB），每 2 秒刷一次。
    pub mem_mb: Option<u64>,
    pub started_at: Option<Instant>,
    /// 文档有改动，等 ticker 合并后发 `didChange`。
    pub pending_sync: bool,
    /// 代数：停止 / 换目标后加一，旧的后台结果按它丢弃。
    pub generation: u64,
    /// 这个目标已经试过起服务：试过还不行就停在「未安装 / 失败」，不每帧重试。
    /// 换工作区、开关重开、装上服务、手动重启时清掉。
    pub tried: bool,
    /// 这次 IDE 会话里用户手动要求它跑（关掉「进入 IDE 时自动启动语言服务」后点
    /// 开关 / 「全部重启」/ 点「安装」时置上）。退出 IDE、换工作区、开关重开、
    /// 「全部停止」时清掉。
    pub manual: bool,
    /// 第一次发现进程没了是什么时候。用来给 stderr 读线程留一点时间，把
    /// 那句真正的报错（`Unknown binary …` 这类）读出来再定性。
    pub exit_seen_at: Option<Instant>,
    client: Option<Arc<LspClient>>,
    init: Option<mpsc::Receiver<Reply>>,
    /// 已 `didOpen` 的文档版本号：rel → version。
    docs: HashMap<String, i32>,
    /// 这门服务的二进制得靠一键安装补上（没装，或者找得到但跑不起来）。详情面板
    /// 据此给「安装」；二进制在、只是起不来的给「重启」，不再挂个「安装」。
    pub needs_install: bool,
    /// 正在后台探测 / 起进程（`StartOutcome` 从这条通道回来）。
    start_rx: Option<mpsc::Receiver<StartOutcome>>,
    /// server 进程的内存占用，由监控线程写、ticker 读。
    mem: Arc<Mutex<Option<u64>>>,
}

impl ServerRuntime {
    fn new(spec: &'static ServerSpec) -> Self {
        Self {
            spec,
            phase: LspPhase::Stopped,
            active_rel: None,
            diagnostics: HashMap::new(),
            install: None,
            mem_mb: None,
            started_at: None,
            pending_sync: false,
            generation: 0,
            tried: false,
            manual: false,
            exit_seen_at: None,
            needs_install: false,
            client: None,
            init: None,
            docs: HashMap::new(),
            start_rx: None,
            mem: Arc::new(Mutex::new(None)),
        }
    }

    pub(crate) fn is_ready(&self) -> bool {
        self.phase == LspPhase::Ready
    }

    pub(crate) fn client(&self) -> Option<&Arc<LspClient>> {
        self.client.as_ref()
    }

    /// 有进程在（启动中或已就绪）。
    pub(crate) fn has_process(&self) -> bool {
        self.client.is_some() || self.start_rx.is_some() || self.install.is_some()
    }

    /// 有没有后台状态需要 ticker 每 160ms 看一眼：启动中、就绪（收通知 + 同步文档），
    /// 或者有安装 / 起进程在跑。
    pub(crate) fn needs_tick(&self) -> bool {
        self.phase.is_live() || self.install.is_some() || self.start_rx.is_some()
    }

    /// 停掉这门服务：杀进程、清文档与诊断，状态由调用方重设。
    pub(crate) fn stop(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        if let Some(client) = self.client.take() {
            client.shutdown();
        }
        self.init = None;
        self.start_rx = None;
        self.docs.clear();
        self.diagnostics.clear();
        self.active_rel = None;
        self.pending_sync = false;
        self.mem_mb = None;
        self.started_at = None;
        self.exit_seen_at = None;
        *self.mem.lock().unwrap_or_else(|err| err.into_inner()) = None;
    }

    /// 换工作区 / 退出 IDE：停掉，并把「试过了」也清掉（下次进 IDE 还会再起）。
    pub(crate) fn reset(&mut self) {
        self.stop();
        self.tried = false;
        self.manual = false;
    }

    /// 装好之后接上 service：`initialize` 回执留到 ticker 里取。
    pub(crate) fn adopt(&mut self, client: Arc<LspClient>, init: mpsc::Receiver<Reply>) {
        self.init = Some(init);
        self.started_at = Some(Instant::now());
        self.exit_seen_at = None;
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

/// 工作区级的语言服务注册表：当前工作区、每门 server 的运行状态、日志，以及
/// 编辑器上那一份 provider / 诊断。
pub(crate) struct LanguageService {
    /// 服务所在的工作区；`None` = 不在 IDE 模式 / 还没绑定工作区（不跑任何服务）。
    pub root: Option<ServiceRoot>,
    /// 每门 server 的运行状态，顺序与 [`SERVERS`] 一致（详情面板就按这个顺序列）。
    pub servers: Vec<ServerRuntime>,
    /// 日志（所有 server 共用一条时间线，每条记着自己出自哪门服务）。
    pub log: VecDeque<LspLogLine>,
    /// 编辑器上已装载的 provider 身份：`(server id, 文档 URI)`。`None` = 没装载。
    pub providers: Option<(String, String)>,
    /// 编辑器上一次画上去的诊断（按 rel 记）：没变就不必重画。
    pub applied_diagnostics: Option<String>,
}

impl LanguageService {
    pub(crate) fn new() -> Self {
        Self {
            root: None,
            servers: SERVERS.iter().map(ServerRuntime::new).collect(),
            log: VecDeque::new(),
            providers: None,
            applied_diagnostics: None,
        }
    }

    pub(crate) fn push_log(&mut self, server: &'static str, line: impl Into<String>) {
        if self.log.len() >= MAX_LOG_LINES {
            self.log.pop_front();
        }
        self.log.push_back(LspLogLine {
            server,
            text: line.into(),
        });
    }

    /// 按 server id 找它的运行状态。
    pub(crate) fn server(&self, id: &str) -> Option<&ServerRuntime> {
        self.servers.iter().find(|runtime| runtime.spec.id == id)
    }

    pub(crate) fn server_mut(&mut self, id: &str) -> Option<&mut ServerRuntime> {
        self.servers
            .iter_mut()
            .find(|runtime| runtime.spec.id == id)
    }

    /// 有任意一门在跑（或者马上就有 / 正在装）。
    pub(crate) fn needs_tick(&self) -> bool {
        self.servers.iter().any(ServerRuntime::needs_tick)
    }

    /// 正在跑的一键安装（同一时刻只摆一张安装卡片：取第一门在装的）。
    pub(crate) fn installing(&self) -> Option<&ServerRuntime> {
        self.servers
            .iter()
            .find(|runtime| runtime.install.is_some())
    }

    /// 停掉全部服务：杀进程、清文档与诊断，状态回到「已停止」（开关不动）。
    ///
    /// 编辑器上那份 provider / 诊断不在这儿卸：先卸还是先停，由 `app::lsp` 决定
    /// （卸的时候要先看到 `providers` / `applied_diagnostics` 是不是 `Some`）。
    pub(crate) fn stop_all(&mut self) {
        for runtime in &mut self.servers {
            runtime.stop();
            if !matches!(runtime.phase, LspPhase::Disabled) {
                runtime.phase = LspPhase::Stopped;
            }
        }
    }
}

/// `ps -o rss= -p <pid>`：进程常驻内存（KB）。拿不到就返回 `None`。
#[cfg(unix)]
fn process_rss_kb(pid: u32) -> Option<u64> {
    let output = crate::core::process::command("ps")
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
    fn server_wanted_follows_switch_auto_start_and_manual() {
        // 默认：开关开着 + 自动启动开着 → 自动起（不用手动要求）。
        assert!(server_wanted(true, true, false));
        // 关掉「进入 IDE 时自动启动」：没手动要求就不起，手动要求过才起。
        assert!(!server_wanted(true, false, false));
        assert!(server_wanted(true, false, true));
        // 设置里的开关关掉：自动启动开着也不起（手动要求也不管）。
        assert!(!server_wanted(false, true, true));
    }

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
    fn registry_lists_every_server_and_starts_stopped() {
        let service = LanguageService::new();
        assert_eq!(service.servers.len(), SERVERS.len());
        assert!(service.servers.iter().all(|runtime| runtime.phase == LspPhase::Stopped));
        // 详情面板按 id 找得到每一门
        for spec in SERVERS {
            assert!(service.server(spec.id).is_some(), "{}", spec.id);
        }
        assert!(!service.needs_tick());
    }

    #[test]
    fn stop_clears_documents_and_diagnostics() {
        let mut service = LanguageService::new();
        let runtime = service.server_mut("rust-analyzer").expect("rust server");
        runtime.diagnostics.insert("a.rs".into(), Vec::new());
        runtime.active_rel = Some("a.rs".into());
        runtime.phase = LspPhase::Ready;
        let before = runtime.generation;
        service.stop_all();
        let runtime = service.server("rust-analyzer").expect("rust server");
        assert!(runtime.diagnostics.is_empty());
        assert!(runtime.active_rel.is_none());
        assert_eq!(runtime.phase, LspPhase::Stopped);
        assert_eq!(runtime.generation, before + 1);
    }

    #[test]
    fn stop_keeps_a_disabled_server_disabled() {
        let mut service = LanguageService::new();
        let runtime = service.server_mut("gopls").expect("go server");
        runtime.phase = LspPhase::Disabled;
        service.stop_all();
        assert_eq!(service.server("gopls").expect("go server").phase, LspPhase::Disabled);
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
