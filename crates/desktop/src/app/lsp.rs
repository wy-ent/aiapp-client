//! 语言服务在 `App` 上的协调：什么时候起、什么时候停、文档同步、诊断上屏、
//! 一键安装，以及状态栏那个状态图标与详情面板能点的几个动作。
//!
//! 状态按 server 分开（见 [`crate::lsp::service::ServerRuntime`]）：一个工作区里
//! 可以同时跑多门服务。什么时候起停由三条规则决定：
//!
//! * 进代码页自动拉起列表里开着的服务；回 AI 页全部停掉。这行为由设置里的「进入
//!   代码页时自动启动语言服务」（`prefs.lsp_auto_start`，默认开）控制——关掉后
//!   进代码页不起，要在详情面板里点开关 / 「全部重启」手动起；
//! * 详情面板里每门服务各有一个开关（存 `prefs.lsp_disabled`），关掉的那门不起；
//! * 轻量模式（`prefs.light_mode`）下语言服务整个停用：进代码页也不起，已经在跑的停掉。
//!
//! 每 160ms 一次的 ticker 收安装 / 起进程 / `initialize` / `publishDiagnostics`
//! 的结果，并把编辑器里改过的文档合并发给负责它的那门 server。

use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

use gpui_kit::base::input::{
    CompletionProvider, DefinitionProvider, Diagnostic, DiagnosticSet, HoverProvider, RopeExt,
    ShowDocumentHandler,
};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde_json::json;

use crate::core::prefs;
use crate::lsp::client::LspClient;
use crate::lsp::install::{self, InstallRunner, InstallStage};
use crate::lsp::providers::LspProviders;
use crate::lsp::service::{
    diagnostics_key, file_uri, server_wanted, LspPhase, ServerRuntime, ServiceRoot, StartOutcome,
};
use crate::lsp::ServerSpec;

use super::state::{App, Screen};

/// ticker 多久醒一次。
pub(crate) const LSP_TICK_MS: u64 = 160;

/// 进程退出后，等它把 stderr 最后一句写完的宽限时间（stderr 读线程晚一拍）。
const LSP_EXIT_GRACE: Duration = Duration::from_millis(500);

/// 状态栏那个图标显示什么颜色：绿=就绪，黄=启动中 / 未安装，红=不可用，灰=没有在跑的服务。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LspStatus {
    Ready,
    Busy,
    Bad,
    Idle,
}

/// 进程退出时它最后说的那句话：stderr 里最后一条非空日志，没有就是 `None`。
fn lsp_exit_detail(runtime: &ServerRuntime) -> Option<String> {
    runtime
        .client()?
        .log_tail(20)
        .into_iter()
        .rev()
        .find(|line| !line.trim().is_empty())
}

/// 根视图的弱句柄。编辑器只把 `&mut gpui::App` 交给 `show_document` 回调，要回到
/// 我们自己的 `App`（开文件、定位光标）得靠这个全局。
pub(crate) struct RootApp(pub WeakEntity<App>);

impl Global for RootApp {}

impl App {
    /// 语言服务现在所在的工作区：本地目录，或者远端主机上的目录。
    /// 还没打开项目（本地根目录是空路径）返回 `None`——那就不起服务。
    fn lsp_root(&self) -> Option<ServiceRoot> {
        match &self.ws.remote {
            Some(remote) => Some(ServiceRoot {
                dir: std::path::PathBuf::from(&remote.dir),
                remote_host: Some(remote.host_name.clone()),
            }),
            None if self.ws.root.as_os_str().is_empty() => None,
            None => Some(ServiceRoot {
                dir: self.ws.root.clone(),
                remote_host: None,
            }),
        }
    }

    /// 起服务 / 装服务走本地还是走 ssh。
    fn lsp_runner(&self) -> InstallRunner {
        match &self.ws.remote {
            Some(remote) => InstallRunner::Remote {
                host: remote.host.clone(),
                password: remote.password.clone(),
                dir: remote.dir.clone(),
            },
            None => InstallRunner::Local,
        }
    }

    /// 现在是不是在代码页：只有代码页才跑语言服务。
    fn lsp_in_code_page(&self) -> bool {
        self.screen == Screen::Developer
    }

    /// 这门服务是不是开着（详情面板里的开关，默认全开）。
    pub(crate) fn lsp_server_enabled(&self, id: &str) -> bool {
        !self.prefs.lsp_disabled.iter().any(|off| off == id)
    }

    /// 当前文件能不能落到某门 server 上：能就返回它的 id。
    ///
    /// 一个工作区里虽然有多门服务在跑，但文档同步、诊断、补全 / 跳转 / 悬停这些
    /// 只有一份，跟着「当前文件的语言对应的那门 server」走。
    fn lsp_owner(&self) -> Option<&'static ServerSpec> {
        let rel = self.ws.tabs.get(self.ws.active_tab)?.rel.clone();
        let language = crate::ui::highlight::language_for_path(&rel);
        crate::lsp::server_for_language(language)
    }

    /// 状态栏那个图标的状态：红 > 黄 > 绿，都没有就是灰（没有在跑的服务）。
    ///
    /// 「未安装」只算当前文件那门服务的：工作区里四门服务都开着，本机只装了
    /// rust-analyzer 时另外几门永远是「未安装」，把它们都算成黄的话，正在写 Rust
    /// 也会一直亮黄灯。失败同理——当前文件那门起不来是红灯，别的门失败在面板里看。
    pub(crate) fn lsp_status(&self) -> LspStatus {
        let owner = self.lsp_owner().map(|spec| spec.id);
        let mut busy = false;
        let mut ready = false;
        let mut failed = false;
        let mut owner_failed = false;
        let mut owner_missing = false;
        for runtime in &self.lsp.servers {
            if matches!(runtime.phase, LspPhase::Disabled) {
                continue;
            }
            let mine = owner == Some(runtime.spec.id);
            match &runtime.phase {
                LspPhase::Failed(_) => {
                    failed = true;
                    owner_failed = owner_failed || mine;
                }
                LspPhase::Starting => busy = true,
                LspPhase::Ready => ready = true,
                LspPhase::NotInstalled => owner_missing = owner_missing || mine,
                LspPhase::Stopped | LspPhase::Disabled => {}
            }
            if runtime.install.is_some() {
                busy = true;
            }
        }
        if owner_failed {
            return LspStatus::Bad;
        }
        if busy || owner_missing {
            return LspStatus::Busy;
        }
        if ready {
            return LspStatus::Ready;
        }
        if failed {
            return LspStatus::Bad;
        }
        LspStatus::Idle
    }

    // ---------------------------------------------------------------------
    // 目标对齐：进代码页起服务，回 AI 页停服务
    // ---------------------------------------------------------------------

    /// 渲染每帧调一次：对齐工作区、按开关推进每一门服务、把当前文件交给它的
    /// server。目标没变时什么都不做（不重起进程、不重设 provider），所以每帧调用
    /// 也很便宜。
    pub(crate) fn lsp_refresh(&mut self, cx: &mut Context<Self>) {
        // 轻量模式不跑任何语言服务：当成「不在代码页」处理——进代码页也不起，已经在跑的
        // 全部停掉（工作区目标清空，走下面那段重置）。
        let light = self.prefs.light_mode;
        let auto_start = self.prefs.lsp_auto_start;
        let root = if self.lsp_in_code_page() && !light {
            self.lsp_root()
        } else {
            None
        };
        let enabled: Vec<bool> = self
            .lsp
            .servers
            .iter()
            .map(|runtime| self.lsp_server_enabled(runtime.spec.id))
            .collect();

        // 回 AI 页 / 换了工作区：所有服务停掉、诊断与 provider 卸掉，状态回到
        // 「已停止」，等下次进代码页再起。
        if self.lsp.root != root {
            self.lsp_stop_all(cx);
            self.lsp.root = root.clone();
            for (runtime, enabled) in self.lsp.servers.iter_mut().zip(enabled.iter().copied()) {
                runtime.reset();
                runtime.phase = if enabled {
                    LspPhase::Stopped
                } else {
                    LspPhase::Disabled
                };
            }
        }

        let Some(root) = root else {
            return;
        };

        // 每一门：按开关 / 状态推进。该起的先记下来，循环外再起（`lsp_start` 要
        // `&mut Context`，不能在借着 `self.lsp` 的时候调）。
        let mut to_start: Vec<&'static ServerSpec> = Vec::new();
        for (runtime, enabled) in self.lsp.servers.iter_mut().zip(enabled.iter().copied()) {
            let spec = runtime.spec;
            if !enabled {
                // 列表里关掉了：停进程，状态「已关闭」
                if runtime.phase != LspPhase::Disabled || runtime.has_process() {
                    runtime.stop();
                    runtime.tried = false;
                    runtime.phase = LspPhase::Disabled;
                }
                continue;
            }
            // 开关重新打开：清掉「已关闭」和「试过了」，下面就会把它起起来
            if runtime.phase == LspPhase::Disabled {
                runtime.phase = LspPhase::Stopped;
                runtime.tried = false;
            }
            // 关掉了「进入代码页时自动启动语言服务」、这次也没手动要求过它跑：停掉、状态
            // 「已停止」，等用户在详情面板里点开关 / 「全部重启」。
            if !server_wanted(true, auto_start, runtime.manual) {
                if runtime.has_process() || runtime.phase.is_live() {
                    runtime.stop();
                }
                runtime.tried = false;
                runtime.phase = LspPhase::Stopped;
                continue;
            }
            // 该起了：没有进程、没在起 / 在装，而且这个目标还没试过
            // （试过还不行就停在「未安装 / 失败」，不每帧重试）。
            if !runtime.has_process() && !runtime.tried {
                runtime.tried = true;
                to_start.push(spec);
            }
        }
        for spec in to_start {
            self.lsp_start(spec, &root, cx);
        }

        self.lsp_sync_documents(cx);
    }

    /// 停掉全部服务，并把编辑器上的 provider / 诊断一起卸掉（回 AI 页、换工作区时）。
    fn lsp_stop_all(&mut self, cx: &mut Context<Self>) {
        // 顺序要紧：`lsp_clear_*` 是按「有没有装着」早退的，得在 `stop_all` 之前调。
        self.lsp_clear_providers(cx);
        self.lsp_clear_diagnostics(cx);
        self.lsp.stop_all();
    }

    /// 把当前文件交给它那门 server，其余 server 手上的文档关掉。
    fn lsp_sync_documents(&mut self, cx: &mut Context<Self>) {
        let owner = self.lsp_owner().map(|spec| spec.id);
        let rel = self.ws.tabs.get(self.ws.active_tab).map(|tab| tab.rel.clone());
        let language = rel
            .as_deref()
            .map(crate::ui::highlight::language_for_path)
            .unwrap_or("")
            .to_string();

        // 不负责当前文件的 server：把之前绑的文档关掉
        let root = self.lsp.root.clone();
        let mut closed_any = false;
        for runtime in &mut self.lsp.servers {
            if owner == Some(runtime.spec.id) && rel.is_some() {
                continue;
            }
            let Some(previous) = runtime.active_rel.take() else {
                continue;
            };
            let client = runtime.client().cloned();
            let ready = runtime.is_ready();
            if let (Some(client), Some(root), true) = (client, root.clone(), ready) {
                runtime.close_doc(&client, &root, &previous);
            }
            runtime.diagnostics.clear();
            runtime.pending_sync = false;
            closed_any = true;
        }
        if closed_any {
            self.lsp.applied_diagnostics = None;
        }

        let (Some(owner), Some(rel)) = (owner, rel) else {
            // 当前文件没有对应的语言服务（纯文本 / Markdown / 没有文档）
            self.lsp_clear_providers(cx);
            self.lsp_clear_diagnostics(cx);
            return;
        };

        let Some(root) = self.lsp.root.clone() else {
            return;
        };

        // 换文档：记下新文档，并把上一份关掉
        let switched = self
            .lsp
            .server(owner)
            .map(|runtime| runtime.active_rel.as_deref() != Some(rel.as_str()))
            .unwrap_or(true);
        if switched {
            let previous = self
                .lsp
                .server_mut(owner)
                .and_then(|runtime| runtime.active_rel.replace(rel.clone()));
            self.lsp.applied_diagnostics = None;
            if let Some(runtime) = self.lsp.server_mut(owner) {
                if runtime.is_ready() {
                    if let (Some(client), Some(previous)) = (runtime.client().cloned(), previous) {
                        runtime.close_doc(&client, &root, &previous);
                    }
                }
            }
        }

        let ready = self
            .lsp
            .server(owner)
            .map(|runtime| runtime.is_ready())
            .unwrap_or(false);
        if !ready {
            self.lsp_clear_providers(cx);
            self.lsp_clear_diagnostics(cx);
            return;
        }

        // 文档还没 `didOpen` 就补上（服务刚就绪、或者刚切过来就是这条路径）
        let opened = self
            .lsp
            .server(owner)
            .map(|runtime| runtime.has_doc(&rel))
            .unwrap_or(true);
        if !opened {
            let text = self.ws.editor.read(cx).value().to_string();
            let language_id = crate::lsp::language_id(&language).to_string();
            if let Some(runtime) = self.lsp.server_mut(owner) {
                if let Some(client) = runtime.client().cloned() {
                    runtime.did_open(&client, &root, &rel, &language_id, text);
                }
            }
        }

        self.lsp_install_providers(owner, &rel, cx);
        self.lsp_apply_diagnostics_for(owner, &rel, cx);
    }

    /// 起一门服务（后台线程探测二进制 + 拉起进程 + 发 `initialize`）。
    fn lsp_start(&mut self, server: &'static ServerSpec, root: &ServiceRoot, cx: &mut Context<Self>) {
        let (tx, rx) = mpsc::channel();
        if let Some(runtime) = self.lsp.server_mut(server.id) {
            runtime.set_start_receiver(rx);
            runtime.phase = LspPhase::Starting;
        }
        let root = root.clone();
        let runner = self.lsp_runner();
        std::thread::spawn(move || {
            let outcome = probe_and_start(server, &root, &runner);
            let _ = tx.send(outcome);
        });
        self.ensure_lsp_ticker(cx);
        cx.notify();
    }

    /// ticker：有启动中 / 就绪 / 安装在跑时才起，结束后自己停掉（和
    /// `ensure_run_ticker` 同一个写法）。
    pub(crate) fn ensure_lsp_ticker(&mut self, cx: &mut Context<Self>) {
        if self.lsp_tick_active || !self.lsp.needs_tick() {
            return;
        }
        self.lsp_tick_active = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(LSP_TICK_MS))
                    .await;
                let keep_going = this
                    .update(cx, |this, cx| {
                        this.lsp_tick(cx);
                        if this.lsp.needs_tick() {
                            true
                        } else {
                            this.lsp_tick_active = false;
                            false
                        }
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    fn lsp_tick(&mut self, cx: &mut Context<Self>) {
        // 逐门收结果：安装 / 起进程 / `initialize` / 通知 / 文档同步 / 进程活着吗。
        let ids: Vec<&'static str> = self.lsp.servers.iter().map(|runtime| runtime.spec.id).collect();
        for id in ids {
            self.lsp_poll_install(id, cx);
            self.lsp_poll_start(id, cx);
            self.lsp_poll_init(id, cx);
            self.lsp_poll_notifications(id, cx);
            self.lsp_poll_sync(id, cx);
            self.lsp_poll_liveness(id, cx);
        }
        // 收完这一轮结果再对齐一次目标：装完了状态回到「未安装」、`tried` 也清了，
        // 在这里直接就把服务起起来。只靠编辑器那一帧的 `lsp_refresh` 的话，
        // 安装跑完时用户要是不在代码页，服务就一直不会起来。
        self.lsp_refresh(cx);
    }

    /// 一键安装的进度：装完就接着起服务，装失败就把原因挂在状态上。
    fn lsp_poll_install(&mut self, id: &'static str, cx: &mut Context<Self>) {
        let Some(stage) = self
            .lsp
            .server(id)
            .and_then(|runtime| runtime.install.as_ref())
            .map(|run| run.shared.stage())
        else {
            return;
        };
        match stage {
            Some(InstallStage::Done) => {
                if let Some(runtime) = self.lsp.server_mut(id) {
                    runtime.install = None;
                    // 装完了，重新给这门服务一次机会（下一拍 `lsp_refresh` 会把它起起来）
                    if !runtime.phase.is_live() {
                        runtime.tried = false;
                        runtime.phase = LspPhase::NotInstalled;
                    }
                }
                self.lsp
                    .push_log(id, crate::trf!("{} 安装完成", "{} installed", id));
                cx.notify();
            }
            Some(InstallStage::Failed(err)) => {
                if let Some(runtime) = self.lsp.server_mut(id) {
                    runtime.install = None;
                    runtime.phase = LspPhase::Failed(err.clone());
                }
                self.lsp.push_log(id, err);
                cx.notify();
            }
            _ => {}
        }
    }

    /// 起进程的结果（后台线程送回来的）。
    fn lsp_poll_start(&mut self, id: &'static str, cx: &mut Context<Self>) {
        let Some(outcome) = self
            .lsp
            .server_mut(id)
            .and_then(|runtime| runtime.take_start_outcome())
        else {
            return;
        };
        match outcome {
            StartOutcome::Started { client, init } => {
                if let Some(runtime) = self.lsp.server_mut(id) {
                    runtime.adopt(client, init);
                    runtime.needs_install = false;
                    runtime.phase = LspPhase::Starting;
                }
                self.lsp
                    .push_log(id, crate::trf!("正在启动 {id}", "Starting {id}"));
            }
            StartOutcome::NotInstalled => {
                if let Some(runtime) = self.lsp.server_mut(id) {
                    runtime.needs_install = true;
                    runtime.phase = LspPhase::NotInstalled;
                }
            }
            // 二进制找得到但跑不起来：一键安装能把它补上，所以还是给「安装」。
            StartOutcome::Broken(err) => {
                self.lsp.push_log(id, err.clone());
                if let Some(runtime) = self.lsp.server_mut(id) {
                    runtime.needs_install = true;
                    runtime.phase = LspPhase::Failed(err);
                }
            }
            // 二进制在、只是起不来（初始化失败 / 进程退出）：界面给「重启」，原因看日志。
            StartOutcome::Failed(err) => {
                self.lsp.push_log(id, err.clone());
                if let Some(runtime) = self.lsp.server_mut(id) {
                    runtime.needs_install = false;
                    runtime.phase = LspPhase::Failed(err);
                }
            }
        }
        cx.notify();
    }

    /// `initialize` 的回执：收到就把状态变「就绪」，文档 / provider / 诊断由随后的
    /// `lsp_refresh` 补上。
    fn lsp_poll_init(&mut self, id: &'static str, cx: &mut Context<Self>) {
        let starting = self
            .lsp
            .server(id)
            .map(|runtime| runtime.phase == LspPhase::Starting)
            .unwrap_or(false);
        if !starting {
            return;
        }
        let Some(reply) = self.lsp.server_mut(id).and_then(|runtime| runtime.take_init_reply()) else {
            return;
        };
        match reply {
            Ok(_) => {
                if self
                    .lsp
                    .server_mut(id)
                    .and_then(|runtime| runtime.handshake_done())
                    .is_none()
                {
                    return;
                }
                if let Some(runtime) = self.lsp.server_mut(id) {
                    runtime.phase = LspPhase::Ready;
                }
                self.lsp.push_log(id, crate::trf!("{id} 就绪", "{id} is ready"));
                cx.notify();
            }
            Err(err) => {
                self.lsp.push_log(id, err.clone());
                // 进程已经走了的话别在这儿定性：交给 `lsp_poll_liveness`，
                // 那边能等 stderr 读线程把最后一句报错读出来，原因才说得清。
                let alive = self
                    .lsp
                    .server(id)
                    .and_then(|runtime| runtime.client().map(|client| client.is_alive()))
                    .unwrap_or(false);
                if alive {
                    if let Some(runtime) = self.lsp.server_mut(id) {
                        runtime.phase = LspPhase::Failed(err);
                    }
                }
                cx.notify();
            }
        }
    }

    /// 服务端主动推的通知：只认 `textDocument/publishDiagnostics`。
    fn lsp_poll_notifications(&mut self, id: &'static str, cx: &mut Context<Self>) {
        let Some(client) = self.lsp.server(id).and_then(|runtime| runtime.client().cloned()) else {
            return;
        };
        let inbox = client.take_inbox();
        if inbox.is_empty() {
            return;
        }
        let Some(root) = self.lsp.root.clone() else {
            return;
        };
        let mut changed = false;
        let mut bound_rel = None;
        let Some(runtime) = self.lsp.server_mut(id) else {
            return;
        };
        for value in inbox {
            let method = value.get("method").and_then(|method| method.as_str()).unwrap_or("");
            if method != "textDocument/publishDiagnostics" {
                continue;
            }
            let Some(uri) = value.pointer("/params/uri").and_then(|uri| uri.as_str()) else {
                continue;
            };
            let Some(rel) = root.rel_from_uri(uri) else {
                continue;
            };
            let items: Vec<lsp_types::Diagnostic> = value
                .pointer("/params/diagnostics")
                .cloned()
                .and_then(|value| serde_json::from_value(value).ok())
                .unwrap_or_default();
            if items.is_empty() {
                runtime.diagnostics.remove(&rel);
            } else {
                runtime.diagnostics.insert(rel, items);
            }
            changed = true;
        }
        bound_rel = runtime.active_rel.clone();
        if changed {
            // 只有负责当前文件的 server 才把诊断画到编辑器上
            if let Some(rel) = bound_rel {
                self.lsp_apply_diagnostics_for(id, &rel, cx);
            }
            cx.notify();
        }
    }

    /// 编辑器里改过文档：合并成一次 `didChange`（首次则 `didOpen`）。
    fn lsp_poll_sync(&mut self, id: &'static str, cx: &mut Context<Self>) {
        let pending = self
            .lsp
            .server(id)
            .map(|runtime| runtime.pending_sync && runtime.is_ready())
            .unwrap_or(false);
        if !pending {
            return;
        }
        let (Some(root), Some(rel)) = (
            self.lsp.root.clone(),
            self.lsp.server(id).and_then(|runtime| runtime.active_rel.clone()),
        ) else {
            return;
        };
        if let Some(runtime) = self.lsp.server_mut(id) {
            runtime.pending_sync = false;
        }
        let text = self.ws.editor.read(cx).value().to_string();
        let language = crate::ui::highlight::language_for_path(&rel).to_string();
        let Some(runtime) = self.lsp.server_mut(id) else {
            return;
        };
        let Some(client) = runtime.client().cloned() else {
            return;
        };
        if runtime.has_doc(&rel) {
            runtime.did_change(&client, &root, &rel, text);
        } else {
            let language_id = crate::lsp::language_id(&language).to_string();
            runtime.did_open(&client, &root, &rel, &language_id, text);
        }
    }

    /// 进程还活着吗：退出了就把这门服务标成失败，别让界面一直显示「就绪」。
    /// 退出时把 stderr 的最后一句带上——`error: Unknown binary 'rust-analyzer'
    /// in official toolchain …` 这种话，比一句「语言服务已退出」有用得多。
    fn lsp_poll_liveness(&mut self, id: &'static str, cx: &mut Context<Self>) {
        let live = self
            .lsp
            .server(id)
            .map(|runtime| runtime.phase.is_live())
            .unwrap_or(false);
        if !live {
            return;
        }
        let alive = self
            .lsp
            .server(id)
            .and_then(|runtime| runtime.client().map(|client| client.is_alive()))
            .unwrap_or(false);
        if alive {
            if let Some(runtime) = self.lsp.server_mut(id) {
                runtime.exit_seen_at = None;
                runtime.refresh_mem();
            }
            return;
        }
        // stderr 读线程常比 stdout 晚一拍（stdout 一关，进程的报错才刚写完），
        // 所以先等一小会儿再定性：拿到报错就走，等不到就按超时收尾。
        let detail = self.lsp.server(id).and_then(lsp_exit_detail);
        let since = self
            .lsp
            .server_mut(id)
            .map(|runtime| *runtime.exit_seen_at.get_or_insert_with(std::time::Instant::now))
            .unwrap_or_else(std::time::Instant::now);
        if detail.is_none() && since.elapsed() < LSP_EXIT_GRACE {
            return;
        }
        let base = crate::ui::i18n::tr("语言服务已退出", "The language service exited");
        let reason = match &detail {
            Some(detail) => crate::trf!("{base}：{detail}", "{base}: {detail}"),
            None => base.to_string(),
        };
        if let Some(detail) = detail {
            self.lsp.push_log(id, detail);
        }
        if let Some(runtime) = self.lsp.server_mut(id) {
            runtime.stop();
            runtime.phase = LspPhase::Failed(reason);
        }
        self.lsp_clear_providers(cx);
        self.lsp_clear_diagnostics(cx);
        cx.notify();
    }

    // ---------------------------------------------------------------------
    // provider、诊断（编辑器上只有一份，跟着当前文件走）
    // ---------------------------------------------------------------------

    /// 给编辑器装上 / 换掉补全、跳转、悬停三个 provider。只在文档 URI 变了
    /// 才写一次——`lsp_mut()` 里的东西要 `refresh` 一次才在下一帧生效。
    fn lsp_install_providers(&mut self, id: &'static str, rel: &str, cx: &mut Context<Self>) {
        let Some(root) = self.lsp.root.clone() else {
            return;
        };
        let Some(runtime) = self.lsp.server(id) else {
            return;
        };
        if !runtime.is_ready() {
            return;
        }
        let Some(client) = runtime.client().cloned() else {
            return;
        };
        let uri = root.uri_for(rel);
        if self.lsp.providers.as_ref() == Some(&(id.to_string(), uri.clone())) {
            return;
        }
        self.lsp.providers = Some((id.to_string(), uri.clone()));
        let providers = Rc::new(LspProviders::new(client, uri));
        let completion: Rc<dyn CompletionProvider> = providers.clone();
        let definition: Rc<dyn DefinitionProvider> = providers.clone();
        let hover: Rc<dyn HoverProvider> = providers;
        let show_document: ShowDocumentHandler = Rc::new(show_definition_in_app);
        self.ws.editor.update(cx, |editor, cx| {
            let lsp = editor.lsp_mut();
            lsp.completion_provider = Some(completion);
            lsp.definition_provider = Some(definition);
            lsp.hover_provider = Some(hover);
            lsp.show_document = Some(show_document);
            editor.refresh(cx);
        });
    }

    /// 卸掉编辑器上的 provider（关掉服务 / 进程退出 / 换语言 / 没有服务时）。
    fn lsp_clear_providers(&mut self, cx: &mut Context<Self>) {
        if self.lsp.providers.is_none() {
            return;
        }
        self.lsp.providers = None;
        self.ws.editor.update(cx, |editor, cx| {
            let lsp = editor.lsp_mut();
            lsp.completion_provider = None;
            lsp.definition_provider = None;
            lsp.hover_provider = None;
            lsp.show_document = None;
            editor.refresh(cx);
        });
    }

    /// 把 `rel` 最近的诊断画到编辑器上（内容没变就不重画）。
    fn lsp_apply_diagnostics_for(&mut self, id: &'static str, rel: &str, cx: &mut Context<Self>) {
        let items = self
            .lsp
            .server(id)
            .and_then(|runtime| runtime.diagnostics.get(rel))
            .cloned()
            .unwrap_or_default();
        let key = diagnostics_key(&items);
        if self.lsp.applied_diagnostics.as_deref() == Some(key.as_str()) {
            return;
        }
        self.lsp.applied_diagnostics = Some(key);
        self.ws.editor.update(cx, |editor, cx| {
            let text = editor.text().clone();
            let mut set = DiagnosticSet::new(&text);
            for item in &items {
                set.push(Diagnostic::from(item.clone()));
            }
            if let Some(target) = editor.diagnostics_mut() {
                *target = set;
            }
            cx.notify();
        });
    }

    /// 清掉编辑器上的诊断。`applied_diagnostics` 记着上一次画上去的是什么，
    /// 已经是 `None` 就说明编辑器上没有（不必每帧重画把编辑器一直标脏）。
    fn lsp_clear_diagnostics(&mut self, cx: &mut Context<Self>) {
        if self.lsp.applied_diagnostics.take().is_none() {
            return;
        }
        self.ws.editor.update(cx, |editor, cx| {
            let text = editor.text().clone();
            if let Some(set) = editor.diagnostics_mut() {
                set.reset(&text);
            }
            cx.notify();
        });
    }

    // ---------------------------------------------------------------------
    // 状态栏图标与详情面板上的动作
    // ---------------------------------------------------------------------

    /// 编辑器里敲了字：等服务就绪后把改动合并发过去。
    pub(crate) fn lsp_document_changed(&mut self, cx: &mut Context<Self>) {
        let Some(owner) = self.lsp_owner().map(|spec| spec.id) else {
            return;
        };
        let Some(runtime) = self.lsp.server_mut(owner) else {
            return;
        };
        if !runtime.is_ready() {
            return;
        }
        runtime.pending_sync = true;
        self.ensure_lsp_ticker(cx);
    }

    /// 展开 / 收起语言服务详情面板（状态栏上的「语言服务」和那个图标都能点）。
    pub(crate) fn toggle_lsp_panel(&mut self, cx: &mut Context<Self>) {
        self.lsp_panel_open = !self.lsp_panel_open;
        cx.notify();
    }

    /// 详情面板里每一门服务的开关。
    pub(crate) fn toggle_lsp_server(&mut self, id: &'static str, cx: &mut Context<Self>) {
        if self.lsp_server_enabled(id) {
            if !self.prefs.lsp_disabled.iter().any(|off| off == id) {
                self.prefs.lsp_disabled.push(id.to_string());
            }
        } else {
            self.prefs.lsp_disabled.retain(|off| off != id);
        }
        let _ = prefs::save_prefs(&self.prefs);

        let disabled = !self.lsp_server_enabled(id);
        if let Some(runtime) = self.lsp.server_mut(id) {
            runtime.reset();
            // 开关重新打开算「手动要求它跑」：关掉自动启动时也能这样一门一门起。
            runtime.manual = !disabled;
            runtime.phase = if disabled {
                LspPhase::Disabled
            } else {
                LspPhase::Stopped
            };
        }
        self.lsp_clear_providers(cx);
        self.lsp_clear_diagnostics(cx);
        self.lsp_refresh(cx);
        self.ensure_lsp_ticker(cx);
        cx.notify();
    }

    /// 详情面板底部的「全部重启」：开着的服务一律重起。
    ///
    /// 轻量模式下语言服务是停用的，这里什么都不做；关掉「进入代码页时自动启动」时它
    /// 就是手动启动的入口（把每一门都记成「这次手动要求过」）。
    pub(crate) fn lsp_restart_all(&mut self, cx: &mut Context<Self>) {
        if self.prefs.light_mode {
            return;
        }
        let enabled: Vec<bool> = self
            .lsp
            .servers
            .iter()
            .map(|runtime| self.lsp_server_enabled(runtime.spec.id))
            .collect();
        for (runtime, enabled) in self.lsp.servers.iter_mut().zip(enabled.into_iter()) {
            runtime.reset();
            runtime.manual = enabled;
            runtime.phase = if enabled {
                LspPhase::Stopped
            } else {
                LspPhase::Disabled
            };
        }
        self.lsp_clear_providers(cx);
        self.lsp_clear_diagnostics(cx);
        self.lsp_refresh(cx);
        self.ensure_lsp_ticker(cx);
        cx.notify();
    }

    /// 详情面板里某一门服务的「重启」：只重起这一门，别的服务不动。
    ///
    /// 轻量模式下语言服务是停用的，这里什么都不做；关掉「进入代码页时自动启动」
    /// 时，这里也是单独把某一门手动起来的地方。
    pub(crate) fn lsp_restart_server(&mut self, id: &'static str, cx: &mut Context<Self>) {
        if self.prefs.light_mode {
            return;
        }
        let Some(runtime) = self.lsp.server_mut(id) else {
            return;
        };
        runtime.reset();
        // 用户手动点的「重启」：算这次手动要求过它跑。
        runtime.manual = true;
        runtime.phase = LspPhase::Stopped;
        // 只卸全局那一份 provider / 诊断：`lsp_refresh` 会按「服务就绪」把当前文件
        // 那门服务的重新装上，别的门的进程不受影响。
        self.lsp_clear_providers(cx);
        self.lsp_clear_diagnostics(cx);
        self.lsp_refresh(cx);
        self.ensure_lsp_ticker(cx);
        cx.notify();
    }

    /// 详情面板底部的「全部停止」：把所有进程停掉，开关不动。
    ///
    /// 停下来的服务不会自己再起来（`tried` 记着这次是被人按停的），要恢复可以
    /// 点「全部重启」，或者把某一门的开关关了再打开。
    pub(crate) fn lsp_stop_all_now(&mut self, cx: &mut Context<Self>) {
        for runtime in &mut self.lsp.servers {
            runtime.stop();
            runtime.tried = true;
            runtime.manual = false;
            if !matches!(runtime.phase, LspPhase::Disabled) {
                runtime.phase = LspPhase::Stopped;
            }
        }
        self.lsp_clear_providers(cx);
        self.lsp_clear_diagnostics(cx);
        cx.notify();
    }

    /// 一键安装某一门服务：检测环境 → 跑安装命令 → 装完自动起服务。
    pub(crate) fn lsp_install_now(&mut self, id: &'static str, cx: &mut Context<Self>) {
        // 轻量模式下语言服务是停用的：面板上的「安装」也点不到，这里兜住别装出一个
        // 起不来的服务。
        if self.prefs.light_mode {
            return;
        }
        let runner = self.lsp_runner();
        let Some(runtime) = self.lsp.server_mut(id) else {
            return;
        };
        if runtime.install.is_some() {
            return;
        }
        runtime.install = Some(install::start(runtime.spec, runner));
        runtime.phase = LspPhase::NotInstalled;
        runtime.tried = true;
        // 用户主动点的「安装」：装完要起起来（关掉自动启动时也算手动要求过）。
        runtime.manual = true;
        // 安装卡片重新摆出来（之前可能被「收起」藏起来了）。
        self.lsp_install_open = true;
        self.ensure_lsp_ticker(cx);
        cx.notify();
    }

    /// 详情面板 / 安装卡片上的「查看日志」：把全部服务的日志倒进终端面板的「输出」页。
    pub(crate) fn lsp_show_log(&mut self, cx: &mut Context<Self>) {
        self.lsp_open_log(None, cx);
    }

    /// 详情面板每行的「日志」：只看这一门服务的日志。
    pub(crate) fn lsp_show_server_log(&mut self, id: &'static str, cx: &mut Context<Self>) {
        self.lsp_open_log(Some(id), cx);
    }

    /// 把语言服务日志倒进「输出」页。`only` 为 `None` 是全部服务（时间线上的行带
    /// 服务名，方便认出处）；指定服务时按时间线顺序只出这一门的。
    fn lsp_open_log(&mut self, only: Option<&'static str>, cx: &mut Context<Self>) {
        use super::state::{LineKind, TermLine, TermTab};
        let mut lines: Vec<String> = Vec::new();
        match only {
            Some(id) => {
                for entry in self.lsp.log.iter().filter(|entry| entry.server == id) {
                    lines.push(entry.text.clone());
                }
                if let Some(runtime) = self.lsp.server(id) {
                    lines.extend(runtime_log_tail(runtime));
                }
            }
            None => {
                for entry in &self.lsp.log {
                    lines.push(format!("{} · {}", entry.server, entry.text));
                }
                for runtime in &self.lsp.servers {
                    let id = runtime.spec.id;
                    lines.extend(
                        runtime_log_tail(runtime)
                            .into_iter()
                            .map(|line| format!("{id} · {line}")),
                    );
                }
            }
        }
        if lines.is_empty() {
            lines.push(match only {
                Some(id) => crate::trf!("{} 暂无日志", "No log for {} yet", id),
                None => crate::ui::i18n::tr(
                    "暂无语言服务日志",
                    "No language service log yet",
                )
                .to_string(),
            });
        }
        self.ws.output_lines = lines
            .into_iter()
            .map(|line| TermLine::new(line, LineKind::Dim))
            .collect();
        self.ws.term_tab = TermTab::Output;
        self.lsp_panel_open = false;
        cx.notify();
    }
}

/// 一门服务自己留的日志尾部：一键安装的输出（在跑 / 刚失败）+ server 进程的
/// stderr 与协议消息（客户端留最近 40 行）。时间线那部分由调用方按服务筛。
fn runtime_log_tail(runtime: &ServerRuntime) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(run) = runtime.install.as_ref() {
        lines.extend(run.shared.log_lines(20));
    }
    if let Some(client) = runtime.client() {
        lines.extend(client.log_tail(40));
    }
    lines
}

/// 编辑器里点了「跳到定义」：目标在别的文件时在这里开文件、把光标挪过去。
/// 返回 `true` 表示已经处理（编辑器就不会再按同文档跳转处理一遍）。
fn show_definition_in_app(
    params: &lsp_types::ShowDocumentParams,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) -> bool {
    let Some(weak) = cx.try_global::<RootApp>().map(|root| root.0.clone()) else {
        return false;
    };
    let uri = params.uri.as_str().to_string();
    let selection = params.selection;
    let handled = weak
        .update(cx, |app, cx| {
            let Some(root) = app.lsp.root.clone() else {
                return false;
            };
            let Some(rel) = root.rel_from_uri(&uri) else {
                return false;
            };
            app.open_file_in_editor(&rel, window, cx);
            if let Some(selection) = selection {
                app.ws.editor.update(cx, |editor, cx| {
                    let offset = editor.text().position_to_offset(&selection.start);
                    let position = editor.text().offset_to_position(offset);
                    editor.set_cursor_position(position, window, cx);
                });
            }
            true
        })
        .unwrap_or(false);
    handled
}

/// 后台线程里跑的「探测 → 起进程 → 发 initialize」。
fn probe_and_start(
    spec: &'static ServerSpec,
    root: &ServiceRoot,
    runner: &InstallRunner,
) -> StartOutcome {
    match probe_binary(spec, runner) {
        Ok(Probe::Ready) => {}
        Ok(Probe::Missing) => return StartOutcome::NotInstalled,
        // 二进制在、却跑不起来（rustup 代理缺组件这类）：按失败说清原因，
        // 界面上还能一键安装把它补上。
        Ok(Probe::Broken(detail)) => return StartOutcome::Broken(probe_failure(spec, &detail)),
        Err(err) => return StartOutcome::Failed(err),
    }
    let command = match server_command(spec, root, runner) {
        Ok(command) => command,
        Err(err) => return StartOutcome::Failed(err),
    };
    let client = match LspClient::from_command(spec, &root.dir, command) {
        Ok(client) => client,
        Err(err) => {
            return if err.starts_with("未找到") {
                StartOutcome::NotInstalled
            } else {
                StartOutcome::Failed(err)
            };
        }
    };
    let root_uri = file_uri(&root.dir);
    let name = root
        .dir
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "workspace".to_string());
    let params = json!({
        "processId": std::process::id(),
        "clientInfo": { "name": "aiapp-desktop", "version": env!("CARGO_PKG_VERSION") },
        "rootUri": root_uri,
        "rootPath": root.dir.to_string_lossy(),
        "workspaceFolders": [{ "uri": root_uri, "name": name }],
        "capabilities": {
            "textDocument": {
                "synchronization": { "dynamicRegistration": false, "didSave": false, "willSave": false },
                "completion": {
                    "dynamicRegistration": false,
                    "completionItem": {
                        "snippetSupport": false,
                        "documentationFormat": ["markdown", "plaintext"],
                    },
                },
                "hover": { "dynamicRegistration": false, "contentFormat": ["markdown", "plaintext"] },
                "definition": { "dynamicRegistration": false, "linkSupport": true },
                "publishDiagnostics": { "relatedInformation": true },
            },
            "workspace": { "configuration": true, "workspaceFolders": true },
        },
    });
    match client.request("initialize", params) {
        Ok(init) => StartOutcome::Started { client, init },
        Err(err) => StartOutcome::Failed(err),
    }
}

/// server 的二进制探测结果。
#[derive(Debug, PartialEq, Eq)]
enum Probe {
    /// 二进制在，而且跑得起来。
    Ready,
    /// `command -v` 就没结果：没装。
    Missing,
    /// 二进制找得到但跑不起来，里面是它自己吐的报错（例如 rustup 代理说
    /// 工具链里没有这个组件）。
    Broken(String),
}

/// 探测一个 server 的二进制能不能用（本地走登录 shell，远端走 ssh）。
///
/// 先 `command -v`，再用 `spec.probe` 让二进制报个版本：rustup 装在
/// `~/.cargo/bin` 的 `rust-analyzer` 是个代理，工具链里没装组件时照样能
/// 找到它，一跑才报错——只看 `command -v` 会把它当成已安装，然后界面停在
/// 「语言服务已退出」，用户根本不知道缺什么。
fn probe_binary(spec: &'static ServerSpec, runner: &InstallRunner) -> Result<Probe, String> {
    let script = probe_script(spec);
    let mut command = install::command_for(runner, &script)?;
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let output = command.output().map_err(|err| {
        crate::trf!(
            "无法探测语言服务：{err}",
            "Unable to probe the language service: {err}"
        )
    })?;
    parse_probe(spec, &String::from_utf8_lossy(&output.stdout))
}

/// 探测脚本：`command -v` 没结果报 missing，`spec.probe` 跑不通报 broken 并把
/// 二进制自己的报错带回来（最多三行），都过了报 ready。
fn probe_script(spec: &ServerSpec) -> String {
    let quoted = crate::remote::ssh::shell_quote(spec.id);
    if spec.probe.is_empty() {
        return format!(
            "command -v {quoted} >/dev/null 2>&1 && echo AIAPP_PROBE:ready || echo AIAPP_PROBE:missing"
        );
    }
    let probe = spec.probe.join(" ");
    format!(
        "if ! command -v {quoted} >/dev/null 2>&1; then echo AIAPP_PROBE:missing; exit 0; fi; \
         out=$({quoted} {probe} 2>&1) || {{ echo AIAPP_PROBE:broken; printf '%s\\n' \"$out\" | head -n 3; exit 0; }}; \
         echo AIAPP_PROBE:ready"
    )
}

/// 解析探测脚本的 stdout：第一行是 `AIAPP_PROBE:*` 标记，剩下的行是二进制的报错。
fn parse_probe(spec: &ServerSpec, stdout: &str) -> Result<Probe, String> {
    let mut lines = stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let marker = lines.next().unwrap_or_default();
    match marker {
        "AIAPP_PROBE:ready" => Ok(Probe::Ready),
        "AIAPP_PROBE:missing" => Ok(Probe::Missing),
        "AIAPP_PROBE:broken" => Ok(Probe::Broken(
            lines.take(3).collect::<Vec<_>>().join(" "),
        )),
        other => Err(crate::trf!(
            "无法探测 {}：{other}",
            "Unable to probe {}: {other}",
            spec.id
        )),
    }
}

/// 「找得到但跑不起来」给用户看的一句话；二进制没吐出东西就只说它起不来。
fn probe_failure(spec: &'static ServerSpec, detail: &str) -> String {
    let detail = detail.trim();
    if detail.is_empty() {
        crate::trf!("{} 无法运行", "{} cannot run", spec.id)
    } else {
        crate::trf!("{} 无法运行：{detail}", "{} cannot run: {detail}", spec.id)
    }
}

/// 起 server 的命令：本地直接起，远端 `ssh -T host 'cd <dir> && <server>'`。
/// `-T` 很关键：给了 PTY 的话，tty 会改写字节、破坏 `Content-Length` 分帧。
fn server_command(
    spec: &'static ServerSpec,
    root: &ServiceRoot,
    runner: &InstallRunner,
) -> Result<Command, String> {
    match runner {
        InstallRunner::Local => {
            let mut command = crate::core::process::command(spec.id);
            command.args(spec.args).current_dir(&root.dir);
            Ok(command)
        }
        InstallRunner::Remote {
            host,
            password,
            dir,
        } => {
            let mut line = spec.id.to_string();
            for arg in spec.args {
                line.push(' ');
                line.push_str(&crate::remote::ssh::shell_quote(arg));
            }
            let remote = format!("{}{}", crate::remote::ssh::remote_cd(dir), line);
            crate::remote::ssh::build_ssh_command(host, password.as_deref(), &["-T"], Some(&remote))
        }
    }
}

#[cfg(test)]
mod tests {
    // 不写 `use super::*`：那会把 `gpui_kit::prelude` 里的 `test` 模块带进来，
    // 盖住 `#[test]` 属性（见 `app::files` 的同一条注释）。
    use super::{parse_probe, probe_failure, probe_script, Probe};
    use crate::lsp::{server_for_language, ServerSpec};

    #[cfg(unix)]
    use std::process::Command;

    fn rust_analyzer() -> &'static ServerSpec {
        server_for_language("rust").expect("rust has a server")
    }

    #[test]
    fn probe_marker_lines_map_to_the_three_outcomes() {
        let spec = rust_analyzer();
        assert_eq!(
            parse_probe(spec, "AIAPP_PROBE:ready\n").unwrap(),
            Probe::Ready
        );
        assert_eq!(
            parse_probe(spec, "AIAPP_PROBE:missing\n").unwrap(),
            Probe::Missing
        );
        // rustup 代理的报错要留下来：用户得知道缺的是什么
        let stdout = concat!(
            "AIAPP_PROBE:broken\n",
            "error: Unknown binary 'rust-analyzer' in official toolchain '1.100.1'.\n"
        );
        match parse_probe(spec, stdout).unwrap() {
            Probe::Broken(detail) => assert!(detail.contains("Unknown binary"), "{detail}"),
            other => panic!("expected broken, got {other:?}"),
        }
    }

    #[test]
    fn probe_without_a_marker_is_reported_as_a_probe_error() {
        let spec = rust_analyzer();
        let err = parse_probe(spec, "sh: command not found\n").unwrap_err();
        assert!(err.contains("rust-analyzer"), "{err}");
    }

    #[test]
    fn probe_failure_names_the_server_and_keeps_the_reason() {
        let message = probe_failure(rust_analyzer(), "  error: Unknown binary 'rust-analyzer'  ");
        assert!(message.contains("rust-analyzer"), "{message}");
        assert!(message.contains("Unknown binary"), "{message}");
        // 二进制什么都没说时也别留个空冒号
        let bare = probe_failure(rust_analyzer(), "   ");
        assert!(!bare.contains('：'), "{bare}");
    }

    /// 在真 `sh` 里跑一遍探测脚本，返回解析后的结果。`id` 是脚本要探测的二进制，
    /// 测试里是自己造的代理，不依赖本机装没装 rust-analyzer。
    #[cfg(unix)]
    fn run_probe_script(id: &str) -> Probe {
        let spec = Box::leak(Box::new(ServerSpec {
            id: Box::leak(id.to_string().into_boxed_str()),
            languages: &["rust"],
            args: &[],
            probe: &["--version"],
            install: crate::lsp::servers::InstallSpec {
                program: "true",
                args: &["true"],
                requires: &[],
                note: "",
            },
        })) as &'static ServerSpec;
        let output = Command::new("sh")
            .arg("-c")
            .arg(probe_script(spec))
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        parse_probe(spec, &stdout).unwrap()
    }

    /// 探测脚本在真 shell 上跑得通：自己造的「坏掉的代理」要报「找得到但跑不起来」，
    /// 并带上它吐的报错——rustup 代理缺组件就是这个形状。
    #[cfg(unix)]
    #[test]
    fn probe_script_reports_a_shim_that_cannot_run() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!(
            "aiapp-lsp-probe-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let shim = dir.join("fake-language-server");
        std::fs::write(
            &shim,
            "#!/bin/sh\necho \"error: Unknown binary 'fake' in official toolchain\" >&2\nexit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();

        match run_probe_script(&shim.to_string_lossy()) {
            Probe::Broken(detail) => assert!(detail.contains("Unknown binary"), "{detail}"),
            other => panic!("expected broken, got {other:?}"),
        }
        // 连二进制都找不到时报 missing
        let missing = dir.join("nope");
        assert_eq!(run_probe_script(&missing.to_string_lossy()), Probe::Missing);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
