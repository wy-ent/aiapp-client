//! 语言服务在 `App` 上的协调：什么时候起、什么时候停、文档同步、诊断上屏、
//! 一键安装，以及底部那条「语言服务」条能点的几个动作。
//!
//! 状态机本身很窄：`NotInstalled → Starting → Ready`（或者 `Failed`），换语言 /
//! 换工作区 / 关开关时整体回退重建。每 160ms 一次的 ticker 做四件事：收安装与
//! 起进程的结果、收 `initialize` 回执、收 `publishDiagnostics` 通知、把编辑器里
//! 改过的文档合并发给 server。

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
    diagnostics_key, file_uri, LspPhase, ServiceRoot, StartOutcome,
};
use crate::lsp::ServerSpec;

use super::state::App;

/// ticker 多久醒一次。
pub(crate) const LSP_TICK_MS: u64 = 160;

/// 根视图的弱句柄。编辑器只把 `&mut gpui::App` 交给 `show_document` 回调，要回到
/// 我们自己的 `App`（开文件、定位光标）得靠这个全局。
pub(crate) struct RootApp(pub WeakEntity<App>);

impl Global for RootApp {}

impl App {
    /// 语言服务现在所在的工作区：本地目录，或者远端主机上的目录。
    fn lsp_root(&self) -> ServiceRoot {
        match &self.ws.remote {
            Some(remote) => ServiceRoot {
                dir: std::path::PathBuf::from(&remote.dir),
                remote_host: Some(remote.host_name.clone()),
            },
            None => ServiceRoot {
                dir: self.ws.root.clone(),
                remote_host: None,
            },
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

    // ---------------------------------------------------------------------
    // 目标对齐：让语言服务跟上当前编辑的文件
    // ---------------------------------------------------------------------

    /// 渲染、切页、换工作区、点开关都会调。目标没变时什么都不做（不重起进程、
    /// 不重设 provider），所以每帧调用也很便宜。
    pub(crate) fn lsp_refresh_target(&mut self, cx: &mut Context<Self>) {
        // 开关关掉：停进程、卸 provider、清诊断，状态栏回到「已关闭」。
        if !self.prefs.lsp_enabled {
            if self.lsp.phase != LspPhase::Disabled {
                self.lsp.stop();
                self.lsp_clear_providers(cx);
                self.lsp_clear_diagnostics(cx);
                self.lsp.phase = LspPhase::Disabled;
                self.lsp.tried = false;
                cx.notify();
            }
            return;
        }

        let rel = self
            .ws
            .tabs
            .get(self.ws.active_tab)
            .map(|tab| tab.rel.clone());
        let language = rel
            .as_deref()
            .map(crate::ui::highlight::language_for_path)
            .unwrap_or("")
            .to_string();
        let server = crate::lsp::server_for_language(&language);
        let root = self.lsp_root();

        // 换了语言 / 换了工作区：旧进程一律停掉，状态按新目标重来。
        let same_target = self.lsp.root.as_ref() == Some(&root) && self.lsp.language == language;
        if !same_target {
            self.lsp.stop();
            self.lsp_clear_providers(cx);
            self.lsp_clear_diagnostics(cx);
            self.lsp.root = Some(root.clone());
            self.lsp.language = language.clone();
            self.lsp.server = server;
            self.lsp.active_rel = None;
            self.lsp.tried = false;
            self.lsp.phase = if server.is_some() {
                LspPhase::NotInstalled
            } else {
                LspPhase::Unsupported
            };
        }

        let Some(server) = server else {
            // 这语言没有语言服务（纯文本、Markdown…）：界面写明「无语言服务」
            self.lsp_clear_providers(cx);
            self.lsp_clear_diagnostics(cx);
            self.lsp.phase = LspPhase::Unsupported;
            return;
        };

        let Some(rel) = rel else {
            // 没有打开的文件：留着进程（切回来还能用），只是没有文档可挂
            self.lsp_clear_providers(cx);
            self.lsp.active_rel = None;
            return;
        };

        // 切换了激活文档：关掉上一份、开这一份，provider 的 URI 跟着换。
        if self.lsp.active_rel.as_deref() != Some(rel.as_str()) {
            let previous = self.lsp.active_rel.replace(rel.clone());
            self.lsp.applied_diagnostics = None;
            if self.lsp.is_ready() {
                if let (Some(client), Some(root)) = (self.lsp.client().cloned(), self.lsp.root.clone())
                {
                    if let Some(previous) = previous {
                        self.lsp.close_doc(&client, &root, &previous);
                    }
                }
                self.lsp_open_active_doc(cx);
                self.lsp_clear_providers(cx);
                self.lsp_install_providers(cx);
                self.lsp_apply_diagnostics(cx);
            }
        }

        // 该起服务了：有语言服务、有文档，现在既没有进程也没有在起 / 在装，
        // 而且这个目标还没试过（试过还不行就停在「未安装 / 失败」，不每帧重试）。
        let idle = !matches!(self.lsp.phase, LspPhase::Starting | LspPhase::Ready)
            && self.lsp.client().is_none()
            && self.lsp.install.is_none();
        if idle && !self.lsp.tried {
            self.lsp.tried = true;
            self.lsp_start(server, &root, cx);
        }
    }

    /// 起服务（后台线程探测二进制 + 拉起进程 + 发 `initialize`）。
    fn lsp_start(&mut self, server: &'static ServerSpec, root: &ServiceRoot, cx: &mut Context<Self>) {
        let (tx, rx) = mpsc::channel();
        self.lsp.set_start_receiver(rx);
        self.lsp.phase = LspPhase::Starting;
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
        self.lsp_poll_install(cx);
        self.lsp_poll_start(cx);
        self.lsp_poll_init(cx);
        self.lsp_poll_notifications(cx);
        self.lsp_poll_sync(cx);
        self.lsp_poll_liveness(cx);
    }

    /// 一键安装的进度：装完就接着起服务，装失败就把原因挂在状态上。
    fn lsp_poll_install(&mut self, cx: &mut Context<Self>) {
        let Some(run) = self.lsp.install.as_ref() else {
            return;
        };
        match run.shared.stage() {
            Some(InstallStage::Done) => {
                let spec = run.spec;
                self.lsp.install = None;
                self.lsp.push_log(crate::trf!("{} 安装完成", "{} installed", spec.id));
                self.lsp.tried = false;
                self.lsp.phase = LspPhase::NotInstalled;
                cx.notify();
            }
            Some(InstallStage::Failed(err)) => {
                self.lsp.install = None;
                self.lsp.phase = LspPhase::Failed(err);
                cx.notify();
            }
            _ => {}
        }
    }

    /// 起进程的结果（后台线程送回来的）。
    fn lsp_poll_start(&mut self, cx: &mut Context<Self>) {
        let Some(outcome) = self.lsp.take_start_outcome() else {
            return;
        };
        match outcome {
            StartOutcome::Started { client, init } => {
                let name = client.spec().id;
                self.lsp.adopt(client, init);
                self.lsp.phase = LspPhase::Starting;
                self.lsp
                    .push_log(crate::trf!("正在启动 {name}", "Starting {name}"));
            }
            StartOutcome::NotInstalled => {
                self.lsp.phase = LspPhase::NotInstalled;
            }
            StartOutcome::Failed(err) => {
                self.lsp.push_log(err.clone());
                self.lsp.phase = LspPhase::Failed(err);
            }
        }
        cx.notify();
    }

    /// `initialize` 的回执：收到就把文档打开、provider 装上，状态变「就绪」。
    fn lsp_poll_init(&mut self, cx: &mut Context<Self>) {
        if self.lsp.phase != LspPhase::Starting {
            return;
        }
        let Some(reply) = self.lsp.take_init_reply() else {
            return;
        };
        match reply {
            Ok(_) => {
                if self.lsp.handshake_done().is_none() {
                    return;
                }
                self.lsp.phase = LspPhase::Ready;
                if let Some(name) = self.lsp.server.map(|spec| spec.id) {
                    self.lsp.push_log(crate::trf!("{name} 就绪", "{name} is ready"));
                }
                self.lsp_open_active_doc(cx);
                self.lsp_install_providers(cx);
                cx.notify();
            }
            Err(err) => {
                self.lsp.push_log(err.clone());
                self.lsp.phase = LspPhase::Failed(err);
                cx.notify();
            }
        }
    }

    /// 服务端主动推的通知：只认 `textDocument/publishDiagnostics`。
    fn lsp_poll_notifications(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.lsp.client().cloned() else {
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
                self.lsp.diagnostics.remove(&rel);
            } else {
                self.lsp.diagnostics.insert(rel, items);
            }
            changed = true;
        }
        if changed {
            self.lsp_apply_diagnostics(cx);
            cx.notify();
        }
    }

    /// 编辑器里改过文档：合并成一次 `didChange`（首次则 `didOpen`）。
    fn lsp_poll_sync(&mut self, cx: &mut Context<Self>) {
        if !self.lsp.pending_sync || !self.lsp.is_ready() {
            return;
        }
        let (Some(client), Some(root), Some(rel)) = (
            self.lsp.client().cloned(),
            self.lsp.root.clone(),
            self.lsp.active_rel.clone(),
        ) else {
            return;
        };
        self.lsp.pending_sync = false;
        let text = self.ws.editor.read(cx).value().to_string();
        if self.lsp.has_doc(&rel) {
            self.lsp.did_change(&client, &root, &rel, text);
        } else {
            let language_id = crate::lsp::language_id(&self.lsp.language).to_string();
            self.lsp.did_open(&client, &root, &rel, &language_id, text);
        }
    }

    /// 进程还活着吗：退出了就把状态标成失败，别让界面一直显示「就绪」。
    fn lsp_poll_liveness(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.lsp.phase, LspPhase::Starting | LspPhase::Ready) {
            return;
        }
        let alive = self
            .lsp
            .client()
            .map(|client| client.is_alive())
            .unwrap_or(false);
        if !alive {
            self.lsp.stop();
            self.lsp_clear_providers(cx);
            self.lsp_clear_diagnostics(cx);
            self.lsp.phase = LspPhase::Failed(crate::ui::i18n::tr(
                "语言服务已退出",
                "The language service exited",
            ).to_string());
            cx.notify();
            return;
        }
        self.lsp.refresh_mem();
    }

    // ---------------------------------------------------------------------
    // 文档、provider、诊断
    // ---------------------------------------------------------------------

    fn lsp_open_active_doc(&mut self, cx: &mut Context<Self>) {
        let (Some(client), Some(root), Some(rel)) = (
            self.lsp.client().cloned(),
            self.lsp.root.clone(),
            self.lsp.active_rel.clone(),
        ) else {
            return;
        };
        if self.lsp.has_doc(&rel) {
            return;
        }
        let text = self.ws.editor.read(cx).value().to_string();
        let language_id = crate::lsp::language_id(&self.lsp.language).to_string();
        self.lsp.did_open(&client, &root, &rel, &language_id, text);
    }

    /// 给编辑器装上 / 换掉补全、跳转、悬停三个 provider。只在文档 URI 变了
    /// 才写一次——`lsp_mut()` 里的东西要 `refresh` 一次才在下一帧生效。
    fn lsp_install_providers(&mut self, cx: &mut Context<Self>) {
        let (Some(client), Some(root), Some(rel)) = (
            self.lsp.client().cloned(),
            self.lsp.root.clone(),
            self.lsp.active_rel.clone(),
        ) else {
            return;
        };
        if !self.lsp.is_ready() {
            return;
        }
        let uri = root.uri_for(&rel);
        if self.lsp.providers.as_deref() == Some(uri.as_str()) {
            return;
        }
        self.lsp.providers = Some(uri.clone());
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

    /// 卸掉编辑器上的 provider（关开关 / 进程退出 / 换语言时）。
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

    /// 把当前文档最近的诊断画到编辑器上（内容没变就不重画）。
    fn lsp_apply_diagnostics(&mut self, cx: &mut Context<Self>) {
        let Some(rel) = self.lsp.active_rel.clone() else {
            return;
        };
        let items = self.lsp.diagnostics.get(&rel).cloned().unwrap_or_default();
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

    /// 清掉编辑器上的诊断（关开关 / 换语言时）。
    fn lsp_clear_diagnostics(&mut self, cx: &mut Context<Self>) {
        self.lsp.applied_diagnostics = None;
        self.ws.editor.update(cx, |editor, cx| {
            let text = editor.text().clone();
            if let Some(set) = editor.diagnostics_mut() {
                set.reset(&text);
            }
            cx.notify();
        });
    }

    // ---------------------------------------------------------------------
    // 底部条上的动作
    // ---------------------------------------------------------------------

    /// 编辑器里敲了字：等服务就绪后把改动合并发过去。
    pub(crate) fn lsp_document_changed(&mut self, cx: &mut Context<Self>) {
        if !self.lsp.is_ready() {
            return;
        }
        self.lsp.pending_sync = true;
        self.ensure_lsp_ticker(cx);
    }

    /// 底部条上的开关。
    pub(crate) fn toggle_language_service(&mut self, cx: &mut Context<Self>) {
        self.prefs.lsp_enabled = !self.prefs.lsp_enabled;
        let _ = prefs::save_prefs(&self.prefs);
        self.lsp_refresh_target(cx);
        cx.notify();
    }

    /// 展开 / 收起语言服务信息卡片。
    pub(crate) fn toggle_lsp_card(&mut self, cx: &mut Context<Self>) {
        self.lsp_card_open = !self.lsp_card_open;
        cx.notify();
    }

    /// 一键安装：检测环境 → 跑安装命令 → 装完自动起服务。
    pub(crate) fn lsp_install_now(&mut self, cx: &mut Context<Self>) {
        let Some(server) = self.lsp.server else {
            return;
        };
        if self.lsp.install.is_some() {
            return;
        }
        let runner = self.lsp_runner();
        self.lsp.install = Some(install::start(server, runner));
        self.lsp.phase = LspPhase::NotInstalled;
        self.ensure_lsp_ticker(cx);
        cx.notify();
    }

    /// 信息卡片上的「重启」。
    pub(crate) fn lsp_restart(&mut self, cx: &mut Context<Self>) {
        self.lsp.stop();
        self.lsp_clear_providers(cx);
        self.lsp_clear_diagnostics(cx);
        self.lsp.tried = false;
        self.lsp.phase = LspPhase::NotInstalled;
        self.lsp_refresh_target(cx);
        self.ensure_lsp_ticker(cx);
        cx.notify();
    }

    /// 信息卡片上的「停止」：等同把开关关掉（状态与开关保持一致，不会自己又起来）。
    pub(crate) fn lsp_stop(&mut self, cx: &mut Context<Self>) {
        if self.prefs.lsp_enabled {
            self.toggle_language_service(cx);
        }
    }

    /// 信息卡片上的「查看日志」：把最近的日志倒进终端面板的「输出」页。
    pub(crate) fn lsp_show_log(&mut self, cx: &mut Context<Self>) {
        use super::state::{LineKind, TermLine, TermTab};
        let mut lines: Vec<String> = self.lsp.log.iter().cloned().collect();
        if let Some(client) = self.lsp.client() {
            lines.extend(client.log_tail(40));
        }
        if lines.is_empty() {
            lines.push(crate::ui::i18n::tr("暂无语言服务日志", "No language service log yet").to_string());
        }
        self.ws.output_lines = lines
            .into_iter()
            .map(|line| TermLine::new(line, LineKind::Dim))
            .collect();
        self.ws.term_tab = TermTab::Output;
        self.lsp_card_open = false;
        cx.notify();
    }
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
    match binary_available(spec.id, runner) {
        Ok(true) => {}
        Ok(false) => return StartOutcome::NotInstalled,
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

/// server 的二进制在不在（本地走登录 shell，远端走 ssh）：不在就是「未安装」。
fn binary_available(binary: &str, runner: &InstallRunner) -> Result<bool, String> {
    let script = format!("command -v {}", crate::remote::ssh::shell_quote(binary));
    let mut command = install::command_for(runner, &script)?;
    command.stdout(Stdio::null()).stderr(Stdio::null());
    let status = command
        .status()
        .map_err(|err| crate::trf!("无法探测语言服务：{err}", "Unable to probe the language service: {err}"))?;
    Ok(status.success())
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
            let mut command = Command::new(spec.id);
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
