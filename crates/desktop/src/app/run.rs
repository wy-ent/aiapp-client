//! 快捷运行：运行目标的后台检测、运行 / 停止与自动打开预览。
//!
//! * 检测：首次进入某个项目的对话时 `ensure_run_targets` 在后台线程扫一次（同一项目
//!   只扫一次，手动 ↻ 才重扫）；扫的是工作区里所有仓库，结果是一小份快照。
//! * 运行：每个目标一次会话（`Arc<Mutex<RunSession>>`），进程在独立进程组里；停止走
//!   `run::stop_session`（SIGTERM → SIGKILL 整组），退出应用与切换工作区都会收尾。
//! * 刷新：只在有会话活着时起一个 400ms 的 ticker，而且只有状态 / 日志 / 秒数变了才
//!   `cx.notify()`；没有运行中的会话时不占主线程。

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui_kit::component::input::InputState;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::state::{
    App, DevTab, LineKind, RightDockTab, RunTargetsState, Screen, TermLine, TermSession, TermTab,
    MAX_TERM_SESSIONS,
};
use crate::core::prefs::{self, CodeView, NodePackageManager};
use crate::preview;
use crate::remote::ssh;
use crate::run::{self, RunSession, RunStatus, RunTarget, RunTargetKind};

/// 有会话活着时的刷新间隔（只在有进程活着时才起）。
const RUN_TICK_MS: u64 = 400;

/// 安装依赖会话在 `App::runs` 里的键：`<目标 id>::install`。
/// 一个目标最多两条会话（运行 + 安装），键后缀把它们分开，`runs` 仍是一张表。
pub(crate) fn install_key(target_id: &str) -> String {
    format!("{target_id}::install")
}

/// 顶栏「运行中」胶囊的一行摘要。
#[derive(Clone, Debug)]
pub(crate) struct RunChipItem {
    pub id: String,
    pub label: String,
    pub command: String,
}

/// 列表里一行目标要展示的会话信息（在锁里拷一份小快照出来，渲染不再持锁）。
#[derive(Clone, Debug)]
pub(crate) struct RunRowInfo {
    pub status: RunStatus,
    /// 这次会话实际跑的命令（Rust 目标可能是 `cargo run --release`，与列表里显示的
    /// `cargo run` 不同：跑起来之后按实际命令显示）。
    pub command: String,
    pub elapsed_secs: u64,
    pub url: Option<String>,
    pub log_len: usize,
    pub last_line: String,
    /// 展开了行内日志时才有内容（最后几行）。
    pub log: Vec<String>,
}

impl App {
    /// 顶栏「运行」按钮：开 / 关运行目标下拉（并顺手触发首次检测）。
    pub(crate) fn run_menu_toggle(&mut self, cx: &mut Context<Self>) {
        self.run_menu_open = !self.run_menu_open;
        self.run_profile_menu_open = false;
        self.more_menu_open = false;
        self.chat_more_menu_open = false;
        self.theme_menu_open = false;
        if self.run_menu_open {
            self.ensure_run_targets(cx);
        }
        cx.notify();
    }

    pub(crate) fn close_run_menu(&mut self, cx: &mut Context<Self>) {
        if self.run_menu_open || self.run_profile_menu_open {
            self.run_menu_open = false;
            self.run_profile_menu_open = false;
            cx.notify();
        }
    }

    /// 面板左上角的 Cargo 配置下拉：展开 / 收起 dev 与 release 两个选项。
    pub(crate) fn run_profile_menu_toggle(&mut self, cx: &mut Context<Self>) {
        self.run_profile_menu_open = !self.run_profile_menu_open;
        cx.notify();
    }

    /// 切换 Cargo 配置（dev / release）。只写 prefs，不用重扫目标：命令是点运行时才按
    /// 配置拼的（目标 id 里不含 release），已经跑起来的会话不受影响、继续跑它原来的命令。
    pub(crate) fn set_run_cargo_profile(
        &mut self,
        profile: crate::core::prefs::CargoProfile,
        cx: &mut Context<Self>,
    ) {
        self.run_profile_menu_open = false;
        if self.prefs.run_cargo_profile != profile {
            self.prefs.run_cargo_profile = profile;
            let _ = prefs::save_prefs(&self.prefs);
        }
        cx.notify();
    }

    /// 首次进入这个项目的对话时后台扫一次可运行目标。
    ///
    /// 同一项目只扫一次（`run_targets` 按项目 key 缓存）；换项目时 `load_target` 会把
    /// 它置回 [`RunTargetsState::Idle`]，于是新项目首次进对话时再扫一次。重活全在
    /// `background_spawn` 里做，UI 线程只收发一份很小的结果。远程工作区同样扫，
    /// 只不过 manifest 快照是通过一次 SSH 往返拿回来的。
    pub(crate) fn ensure_run_targets(&mut self, cx: &mut Context<Self>) {
        // 用 `active_project`（当前项目 key）而不是 `ws.target().project_key()`：后者
        // 每次都要 `fs::canonicalize` 一次，而这里是渲染路径每帧会调到的。
        let project = self.active_project.clone();
        if self.run_targets.project() == Some(project.as_str()) {
            return;
        }
        self.rescan_run_targets(cx);
    }

    /// 进入对话页时的自动检测。轻量模式下不自动扫（它要在后台起进程读 manifest，
    /// 远程工作区还有一次 SSH 往返），等用户点顶栏的「运行」时再扫
    /// （`run_menu_toggle` 里那次，或者面板上的 ↻）。
    pub(crate) fn ensure_run_targets_auto(&mut self, cx: &mut Context<Self>) {
        if self.prefs.light_mode {
            return;
        }
        self.ensure_run_targets(cx);
    }

    /// 重新检测（面板上的 ↻）。已经在扫就不重复扫。
    pub(crate) fn rescan_run_targets(&mut self, cx: &mut Context<Self>) {
        let project = self.active_project.clone();
        if matches!(&self.run_targets, RunTargetsState::Scanning { project: at } if *at == project) {
            return;
        }
        let root = self.ws.root.clone();
        // 包管理器设置是检测的输入（Node 目标只产出设置的那一种命令）：切设置要重扫。
        let node_pm = self.prefs.run_node_package_manager;
        let remote = self.ws.remote.clone();
        self.run_scan_seq = self.run_scan_seq.wrapping_add(1);
        let seq = self.run_scan_seq;
        self.run_scan_error = None;
        self.run_targets = RunTargetsState::Scanning {
            project: project.clone(),
        };
        let task = cx.background_spawn(async move {
            match remote {
                // 远程：一次 SSH 往返抓 manifest 快照，规则与本地一样。
                Some(remote) => run::detect_remote_targets(&remote, node_pm),
                None => run::detect_targets(&root, node_pm),
            }
        });
        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |this, cx| {
                // 扫的过程中又重扫了 / 换了工作区：这份结果作废。
                if this.run_scan_seq != seq || this.active_project != project {
                    return;
                }
                this.run_scan_error = outcome.error;
                this.run_targets = RunTargetsState::Ready {
                    project,
                    targets: outcome.targets,
                    total: outcome.total,
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn run_target_for(&self, target_id: &str) -> Option<&RunTarget> {
        self.run_targets
            .targets()
            .iter()
            .find(|target| target.id == target_id)
    }

    /// 目标真正要跑的命令：Cargo 目标按面板左上角的配置补 `--release`（列表里的命令
    /// 统一是 `cargo run`，一条目标不再拆成 dev / release 两行），其它目标就是检测时
    /// 拼好那一条。
    pub(crate) fn run_effective_command(&self, target: &RunTarget) -> String {
        if target.kind == RunTargetKind::Rust {
            return self.prefs.run_cargo_profile.cargo_run_command().to_string();
        }
        target.command.clone()
    }

    /// 一次运行会话还活着吗（按钮在「运行 / 停止」之间切换就看它）。
    pub(crate) fn run_is_live(&self, target_id: &str) -> bool {
        self.runs
            .get(target_id)
            .and_then(|handle| handle.lock().ok().map(|session| session.status.is_live()))
            .unwrap_or(false)
    }

    pub(crate) fn any_live_run(&self) -> bool {
        self.runs
            .values()
            .any(|handle| handle.lock().map(|session| session.status.is_live()).unwrap_or(false))
    }

    /// 运行中胶囊的摘要（按启动时间排，第一个显示名字，其余折算成 `+N`）。
    pub(crate) fn live_run_summaries(&self) -> Vec<RunChipItem> {
        let mut items: Vec<(Instant, RunChipItem)> = Vec::new();
        for handle in self.runs.values() {
            let Ok(session) = handle.lock() else {
                continue;
            };
            if !session.status.is_live() {
                continue;
            }
            items.push((
                session.started_at,
                RunChipItem {
                    id: session.target_id.clone(),
                    label: session.label.clone(),
                    command: session.command.clone(),
                },
            ));
        }
        items.sort_by_key(|(started_at, _)| *started_at);
        items.into_iter().map(|(_, item)| item).collect()
    }

    /// 运行会话的快照；`with_log` 为真时连日志尾部一起拷（只有展开的那一行要）。
    pub(crate) fn run_row_info(&self, target_id: &str, with_log: bool) -> Option<RunRowInfo> {
        self.session_info(target_id, with_log)
    }

    /// 安装依赖的会话快照（行内「安装」按钮的状态看它）。
    pub(crate) fn run_install_info(&self, target_id: &str, with_log: bool) -> Option<RunRowInfo> {
        self.session_info(&install_key(target_id), with_log)
    }

    fn session_info(&self, key: &str, with_log: bool) -> Option<RunRowInfo> {
        let handle = self.runs.get(key)?;
        let session = handle.lock().ok()?;
        Some(RunRowInfo {
            status: session.status.clone(),
            command: session.command.clone(),
            elapsed_secs: session.elapsed_secs(),
            url: session.url.clone(),
            log_len: session.log.len(),
            last_line: session.last_line.clone(),
            log: if with_log { session.tail(8) } else { Vec::new() },
        })
    }

    /// 会话名额：先清掉已经退出的旧会话（它们留着日志但不再占名额），还是满的就提示
    /// 并返回 `false`。运行与安装共用同一张表（[`MAX_RUN_SESSIONS`]）。
    fn reserve_run_slot(&mut self) -> bool {
        if self.runs.len() >= run::MAX_RUN_SESSIONS {
            let mut evicted: Vec<String> = Vec::new();
            self.runs.retain(|id, handle| {
                let live = handle
                    .lock()
                    .map(|session| session.status.is_live())
                    .unwrap_or(false);
                if !live {
                    evicted.push(id.clone());
                }
                live
            });
            // 会话收掉之后它的输出标签就是空的：标签一起收掉。
            for id in evicted {
                self.ws.remove_run_term(&id);
            }
        }
        if self.runs.len() >= run::MAX_RUN_SESSIONS {
            self.dev_notice = Some(crate::trf!(
                "最多同时运行 {} 个目标，先停掉一个再运行。",
                "At most {} targets can run at once; stop one first.",
                run::MAX_RUN_SESSIONS
            ));
            return false;
        }
        true
    }

    /// 运行一个目标。已在运行就忽略（按钮此时是「停止」）；小程序预览目标不是进程，
    /// 走原来的打开预览。
    pub(crate) fn run_target_start(
        &mut self,
        target_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.run_target_for(target_id).cloned() else {
            return;
        };
        self.run_menu_open = false;
        self.run_profile_menu_open = false;
        if target.kind == RunTargetKind::MiniApp {
            // 「预览小应用」是唯一默认加载工作区 `index.html` 的入口（目标本身就是
            // 按这个文件检测出来的），顶栏「预览」走的 [`App::open_preview`] 只开空白页。
            self.open_browser_mini_app(window, cx);
            cx.notify();
            return;
        }
        if self.run_is_live(&target.id) {
            cx.notify();
            return;
        }
        if !self.reserve_run_slot() {
            cx.notify();
            return;
        }
        // 命令按当前 Cargo 配置拼（dev = `cargo run`，release = `cargo run --release`），
        // 运行目录用目标自动识别出来的那个目录（不是工作区根）。
        let command = self.run_effective_command(&target);
        let remote = self.ws.remote.clone();
        let session = match remote {
            // 远程工作区：同一条命令通过 ssh 在远端那个目录里跑（检测给的目录就是远端
            // 包目录，不是 SSH 登录目录）。
            Some(remote) => run::spawn_remote_command(
                target.id.clone(),
                target.label.clone(),
                command,
                &remote.host,
                remote.password.as_deref(),
                &target.dir.to_string_lossy(),
            ),
            None => run::spawn_command(target.id.clone(), target.label.clone(), command, &target.dir),
        };
        self.runs.insert(target.id.clone(), session);
        self.ensure_run_ticker(cx);
        // 跑起来之后把它的输出调到终端面板前面：日志就在那儿实时看着。
        self.open_run_terminal(&target.id, window, cx);
    }

    /// 把某个运行目标的输出标签调到终端面板最前面，并把终端面板露出来。
    ///
    /// 已经有它的标签就切过去（同一个目标重复运行不会多开一个），没有就新开一个；
    /// 终端标签到上限（`MAX_TERM_SESSIONS`）时先顶掉最早的一个运行标签，用户自己
    /// 开的终端不动。终端面板不在页面上时把右侧面板切到「终端」（AI 页与代码页的
    /// SOLO 视图都靠它）；IDE 工作台底部那只终端是常驻的，不再压一列重复的。
    pub(crate) fn open_run_terminal(
        &mut self,
        target_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 从运行面板里点过来的：下拉先收起，别把刚调出来的终端挡在遮罩后面。
        self.run_menu_open = false;
        self.run_profile_menu_open = false;
        match self.ws.run_term_index(target_id) {
            Some(index) => self.ws.term_active = index,
            None => {
                if self.ws.term_sessions.len() >= MAX_TERM_SESSIONS {
                    // 顶掉最早的那个运行标签（它只是那次会话的一个视图，日志还在会话里）。
                    if let Some(index) = self
                        .ws
                        .term_sessions
                        .iter()
                        .position(|session| session.kind.is_run())
                    {
                        self.ws.term_active = self.ws.term_active_after_close(index);
                        self.ws.term_sessions.remove(index);
                    }
                }
                // 全是用户自己开的终端（没有可顶的运行标签）时不再新开：终端面板照样
                // 露出来，运行菜单里的行内输出也还在。
                if self.ws.term_sessions.len() < MAX_TERM_SESSIONS {
                    let input = cx.new(|cx| {
                        InputState::new(window, cx).placeholder(crate::ui::i18n::tr(
                            "运行输出标签不接收命令，命令由运行面板管",
                            "A run output tab takes no input; start it from the Run panel",
                        ))
                    });
                    let enter = Self::subscribe_term_input(&input, window, cx);
                    self.ws.term_sessions.push(TermSession::run(
                        target_id.to_string(),
                        input,
                        enter,
                    ));
                    self.ws.term_active = self.ws.term_sessions.len() - 1;
                }
            }
        }
        self.ws.term_tab = TermTab::Terminal;
        // 正文贴着底部：运行输出一直在追加，调起来就该是最新那几行（之后用户往上
        // 翻，`sync_auto_scroll` 就不会再抢滚动位置）。
        crate::chat::live::pin_scroll(&run_term_scroll_key(target_id));
        // 终端面板当前不在页面上才把右侧面板切到「终端」：IDE 工作台底部的终端
        // 一直看得见，别再压一列重复的。AI 页与代码页共用同一列右侧面板（同一个
        // 终端面板），所以两边都走这里。
        let bottom_terminal_visible = self.screen == Screen::Developer
            && self.prefs.code_view == CodeView::Ide
            && self.dev_tab == DevTab::Workbench;
        if !bottom_terminal_visible {
            self.right_dock = Some(RightDockTab::Terminal);
        }
        cx.notify();
    }

    /// 运行输出标签的正文：一行命令行 + 这次会话的日志（环形缓冲里最多
    /// `MAX_LOG_LINES` 行）。会话已经不在（名额回收 / 换了工作区）返回 `None`：
    /// 标签还在，日志没了。
    ///
    /// 一次锁里拷一份出来，渲染不持锁；状态那一行由终端底部的状态条给。
    pub(crate) fn run_terminal_lines(&self, target_id: &str) -> Option<Vec<TermLine>> {
        let session = self.runs.get(target_id)?.lock().ok()?;
        let mut lines = vec![TermLine::new(
            format!("$ {}", session.command),
            LineKind::Prompt,
        )];
        for line in session.log.iter() {
            lines.push(TermLine::new(line.clone(), LineKind::Normal));
        }
        if let RunStatus::Failed(message) = &session.status {
            lines.push(TermLine::new(message.clone(), LineKind::Err));
        }
        if session.log.is_empty() && session.status.is_live() {
            lines.push(TermLine::new(
                crate::ui::i18n::tr("（等待输出…）", "(waiting for output…)"),
                LineKind::Dim,
            ));
        }
        Some(lines)
    }

    /// 运行输出标签的名字：会话里的目标名；会话不在了就用检测到的目标名，再没有
    /// （换了工作区）就用目标 id。
    pub(crate) fn run_terminal_label(&self, target_id: &str) -> String {
        if let Some(handle) = self.runs.get(target_id) {
            if let Ok(session) = handle.lock() {
                return session.label.clone();
            }
        }
        match self.run_target_for(target_id) {
            Some(target) => target.label.clone(),
            None => target_id.to_string(),
        }
    }

    /// 装依赖（Node 目标缺 `node_modules` 时行内「安装」）：起一条普通会话，命令是
    /// `npm install` / `pnpm install`，输出与停止和运行会话一样。
    pub(crate) fn run_install_start(&mut self, target_id: &str, cx: &mut Context<Self>) {
        let Some(target) = self.run_target_for(target_id).cloned() else {
            return;
        };
        let Some(command) = target.install_command.clone() else {
            return;
        };
        let key = install_key(&target.id);
        let live = self
            .runs
            .get(&key)
            .and_then(|handle| handle.lock().ok().map(|session| session.status.is_live()))
            .unwrap_or(false);
        if live {
            cx.notify();
            return;
        }
        if !self.reserve_run_slot() {
            cx.notify();
            return;
        }
        let remote = self.ws.remote.clone();
        let session = match remote {
            Some(remote) => run::spawn_remote_command(
                key.clone(),
                target.label.clone(),
                command,
                &remote.host,
                remote.password.as_deref(),
                &target.dir.to_string_lossy(),
            ),
            None => run::spawn_command(key.clone(), target.label.clone(), command, &target.dir),
        };
        self.runs.insert(key, session);
        self.ensure_run_ticker(cx);
        cx.notify();
    }

    /// 停止安装会话（安装中再点一次「安装」按钮）。
    pub(crate) fn run_install_stop(&mut self, target_id: &str, cx: &mut Context<Self>) {
        if let Some(handle) = self.runs.get(&install_key(target_id)) {
            run::stop_session(handle);
        }
        cx.notify();
    }

    /// 切换 Node 包管理器（`npm` / `pnpm`）：写 prefs 后重扫目标——命令是检测时按设置
    /// 拼好的，重扫才会换成新命令；已跑起来的 Node 会话用的是旧命令，先停掉。
    pub(crate) fn set_run_node_pm(&mut self, pm: NodePackageManager, cx: &mut Context<Self>) {
        if self.prefs.run_node_package_manager == pm {
            return;
        }
        self.prefs.run_node_package_manager = pm;
        let _ = prefs::save_prefs(&self.prefs);
        let stale: Vec<String> = self
            .run_targets
            .targets()
            .iter()
            .filter(|target| target.kind == RunTargetKind::Node)
            .flat_map(|target| [target.id.clone(), install_key(&target.id)])
            .collect();
        for key in stale {
            if let Some(handle) = self.runs.get(&key) {
                run::stop_session(handle);
            }
            self.runs.remove(&key);
        }
        self.run_expanded_log = None;
        // 置回 Idle 再重扫：`rescan_run_targets` 遇到「正在扫」会直接返回，而在飞的那次
        // 用的是旧设置（seq 会把它判废），不能让新命令等它。
        self.run_targets = RunTargetsState::Idle;
        self.rescan_run_targets(cx);
        cx.notify();
    }

    /// 停止一个目标（整组进程；小程序预览目标 = 关掉预览面板）。
    pub(crate) fn run_target_stop(&mut self, target_id: &str, cx: &mut Context<Self>) {
        if let Some(target) = self.run_target_for(target_id) {
            if target.kind == RunTargetKind::MiniApp {
                self.close_preview_state(cx);
                cx.notify();
                return;
            }
        }
        if let Some(handle) = self.runs.get(target_id) {
            run::stop_session(handle);
        }
        cx.notify();
    }

    /// 停掉全部会话并丢掉它们（换工作区 / 退出应用时收口）。
    pub(crate) fn stop_all_runs(&mut self) {
        for handle in self.runs.values() {
            run::stop_session(handle);
        }
        self.runs.clear();
        self.run_expanded_log = None;
        // 运行输出标签的正文就是这些会话的日志：会话没了，标签也别留成空的。
        let run_terms: Vec<String> = self
            .ws
            .term_sessions
            .iter()
            .filter_map(|session| session.kind.run_target().map(str::to_string))
            .collect();
        for target_id in run_terms {
            self.ws.remove_run_term(&target_id);
        }
    }

    /// 换工作区：旧进程全停，目标缓存作废（新项目首次进对话时再扫）。
    pub(crate) fn reset_runs_for_workspace(&mut self) {
        self.stop_all_runs();
        self.run_menu_open = false;
        self.run_profile_menu_open = false;
        self.run_targets = RunTargetsState::Idle;
        self.run_scan_error = None;
        // 远程工作区的端口转发一并收掉（`ForwardProcess::drop` 杀 ssh -L）。
        self.run_forwards.clear();
        self.run_forward_pending.clear();
        self.run_forward_note = None;
        self.run_pending_open = None;
    }

    /// 行内日志展开 / 收起（同时只展开一个目标）。
    pub(crate) fn toggle_run_log(&mut self, target_id: &str, cx: &mut Context<Self>) {
        if self.run_expanded_log.as_deref() == Some(target_id) {
            self.run_expanded_log = None;
        } else {
            self.run_expanded_log = Some(target_id.to_string());
        }
        cx.notify();
    }

    /// 有会话活着时起一个刷新 ticker：只在状态 / 日志 / 秒数变了才重绘，全部退出后
    /// 自己停掉（和 `ensure_spin_ticker` 同一个写法，不新增常驻定时器）。
    pub(crate) fn ensure_run_ticker(&mut self, cx: &mut Context<Self>) {
        if self.run_tick_active || !self.any_live_run() {
            return;
        }
        self.run_tick_active = true;
        cx.spawn(async move |this, cx| {
            let mut last_digest = 0u64;
            let mut last_secs = 0u64;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(RUN_TICK_MS))
                    .await;
                let keep_going = this
                    .update(cx, |this, cx| {
                        let live = this.any_live_run();
                        let digest = this.run_sessions_digest();
                        let secs = this.run_elapsed_secs();
                        let changed = digest != last_digest || secs != last_secs;
                        if changed || !live {
                            last_digest = digest;
                            last_secs = secs;
                            cx.notify();
                        }
                        if !live {
                            this.run_tick_active = false;
                            return false;
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    /// 会话摘要：状态 / 日志行数 / 地址任一变化都会让摘要变。
    fn run_sessions_digest(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for (id, handle) in &self.runs {
            let Ok(session) = handle.lock() else {
                continue;
            };
            id.hash(&mut hasher);
            session.status.digest().hash(&mut hasher);
            session.log_rev.hash(&mut hasher);
            session.url.hash(&mut hasher);
            session.pending_url.is_some().hash(&mut hasher);
        }
        hasher.finish()
    }

    /// 所有活着的会话已经跑了多少秒（求和）：每秒变一次，用来驱动「运行中 · 0:12」。
    fn run_elapsed_secs(&self) -> u64 {
        self.runs
            .values()
            .filter_map(|handle| handle.lock().ok())
            .filter(|session| session.status.is_live())
            .map(|session| session.elapsed_secs())
            .sum()
    }

    /// 后台读线程认出的本地地址：在主窗渲染里消费。
    ///
    /// 这里**不打开预览**——对话 / 运行跑着的时候自己弹一个预览面板出来会打断人，
    /// 预览一律由用户自己点（运行面板上的地址、工具栏的「预览」）打开。这里只做
    /// 一件幕后的事：远程工作区输出的 `localhost:5173` 是**远端**的端口，先登记一条
    /// `ssh -L` 转发，之后用户在运行面板上点这个地址就能直接打开。
    pub(crate) fn flush_pending_run_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 1) 上一帧登记的远端端口：转发建好了就打开（手动点开的那个地址），
        //    失败 / 没有这条就丢掉。
        if let Some(port) = self.run_pending_open {
            if let Some(local) = self.run_forward_local_port(port) {
                self.run_pending_open = None;
                self.open_browser_spec(
                    preview::TabSpec::web(&format!("http://localhost:{local}/")),
                    window,
                    cx,
                );
                cx.notify();
            } else if !self.run_forward_pending.contains(&port) {
                // 转发没建起来（失败时 `run_forward_note` 里已有原因）：不再等。
                self.run_pending_open = None;
            }
        }
        // 2) 会话里新认出的地址：只登记远端端口转发，不打开预览。
        let mut url = None;
        for handle in self.runs.values() {
            let Ok(mut session) = handle.lock() else {
                continue;
            };
            if let Some(found) = session.pending_url.take() {
                url = Some(found);
                break;
            }
        }
        let Some(url) = url else {
            return;
        };
        if self.ws.remote.is_some() {
            let Some(port) = url_port(&url) else {
                return;
            };
            // 自动识别到远端端口：登记转发，建好后在运行面板上点一下就能打开。
            self.run_add_forward(port, cx);
        }
    }

    /// 打开运行输出里认出的地址：本地直接开；远程先登记端口转发（自动识别），
    /// 转发建好了再按本地端口打开（够快的话这一帧就开，否则排队等下一帧）。
    pub(crate) fn open_run_url(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.ws.remote.is_some() {
            let Some(port) = url_port(url) else {
                return;
            };
            if let Some(local) = self.run_forward_local_port(port) {
                self.open_browser_spec(
                    preview::TabSpec::web(&format!("http://localhost:{local}/")),
                    window,
                    cx,
                );
                cx.notify();
                return;
            }
            self.run_add_forward(port, cx);
            self.run_pending_open = Some(port);
            return;
        }
        self.open_browser_spec(preview::TabSpec::web(url), window, cx);
    }

    /// 这个远端端口已经转发的本地端口（没有转发返回 `None`）。
    pub(crate) fn run_forward_local_port(&self, remote_port: u16) -> Option<u16> {
        self.run_forwards
            .iter()
            .find(|forward| forward.remote_port == remote_port)
            .map(|forward| forward.local_port)
    }

    /// 登记一条端口转发：`127.0.0.1:<local> → 远端 127.0.0.1:<remote>`。
    ///
    /// 自动识别到的远端地址和手动输入的端口都走这里。本地端口优先用远端同名端口，
    /// 被占了就往上找（`ssh::pick_local_port`）。`ssh -L` 进程在后台线程起
    /// （`spawn_port_forward` 会等 350ms 看它活没活），建好后放进 `run_forwards`；
    /// 失败的原因写进 `run_forward_note`。换工作区时整份丢掉（`ForwardProcess::drop`
    /// 会杀掉 ssh）。
    pub(crate) fn run_add_forward(&mut self, remote_port: u16, cx: &mut Context<Self>) {
        if remote_port == 0 {
            return;
        }
        let Some(remote) = self.ws.remote.clone() else {
            self.run_forward_note = Some(
                crate::ui::i18n::tr(
                    "只有远程工作区才需要端口转发",
                    "Port forwarding only applies to remote workspaces",
                )
                .to_string(),
            );
            cx.notify();
            return;
        };
        if self.run_forward_local_port(remote_port).is_some() {
            cx.notify();
            return;
        }
        if !self.run_forward_pending.insert(remote_port) {
            return;
        }
        let local_port = ssh::pick_local_port(remote_port);
        let host = remote.host.clone();
        let password = remote.password.clone();
        let task = cx.background_spawn(async move {
            ssh::spawn_port_forward(&host, password.as_deref(), local_port, remote_port)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.run_forward_pending.remove(&remote_port);
                match result {
                    Ok(forward) => {
                        this.run_forward_note = Some(crate::trf!(
                            "已转发 127.0.0.1:{} → 远端 {}",
                            "Forwarded 127.0.0.1:{} → remote {}",
                            forward.local_port,
                            forward.remote_port
                        ));
                        this.run_forwards.push(forward);
                    }
                    Err(err) => {
                        this.run_forward_note = Some(crate::trf!(
                            "端口转发失败：{err}",
                            "Port forwarding failed: {err}"
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// 手动添加端口转发：输入框里是远端端口（`5173` 或 `5173, 8080`）。
    pub(crate) fn run_forward_manual_submit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let raw = self.run_forward_input.read(cx).value().to_string();
        let ports: Vec<u16> = raw
            .split(|ch: char| ch == ',' || ch == '，' || ch.is_whitespace())
            .filter_map(|part| part.trim().parse::<u16>().ok())
            .filter(|port| *port > 0)
            .collect();
        if ports.is_empty() {
            self.run_forward_note = Some(
                crate::ui::i18n::tr(
                    "端口格式不对，例如 5173 或 5173, 8080",
                    "Enter a port, e.g. 5173 or 5173, 8080",
                )
                .to_string(),
            );
            cx.notify();
            return;
        }
        self.run_forward_input
            .update(cx, |state, cx| state.set_value(String::new(), window, cx));
        for port in ports {
            self.run_add_forward(port, cx);
        }
        cx.notify();
    }

    /// 停掉一条端口转发（把 ssh -L 进程从表里拿掉，`Drop` 会杀它）。
    pub(crate) fn run_forward_stop(&mut self, remote_port: u16, cx: &mut Context<Self>) {
        self.run_forwards
            .retain(|forward| forward.remote_port != remote_port);
        self.run_pending_open = None;
        if self.run_forwards.is_empty() {
            self.run_forward_note = None;
        }
        cx.notify();
    }
}

/// 运行输出标签正文的滚动句柄 key：按目标缓存，跨帧稳定（`views::workbench` 画
/// 正文时用同一个 key 拿句柄，`open_run_terminal` 用它在调起来时钉到底部）。
pub(crate) fn run_term_scroll_key(target_id: &str) -> String {
    format!("term-body-run-{target_id}")
}

/// 从 `http://localhost:5173/...` 里取端口。
pub(crate) fn url_port(url: &str) -> Option<u16> {
    let rest = url.split("://").nth(1)?;
    let host_port = rest.split('/').next().unwrap_or(rest);
    host_port.rsplit_once(':')?.1.parse::<u16>().ok()
}

/// 会话句柄的类型别名（`App::runs` 与视图共用）。
pub(crate) type RunHandle = Arc<Mutex<RunSession>>;

#[cfg(test)]
mod tests {
    use super::url_port;

    #[test]
    fn url_port_reads_the_port_of_a_local_url() {
        assert_eq!(url_port("http://localhost:5173/"), Some(5173));
        assert_eq!(url_port("http://localhost:8080/api/health"), Some(8080));
        assert_eq!(url_port("http://localhost/"), None);
        assert_eq!(url_port("not a url"), None);
    }
}
