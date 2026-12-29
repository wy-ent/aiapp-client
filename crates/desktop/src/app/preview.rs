//! 预览服务与内置浏览器面板。
//!
//! `ensure_preview` 起本地静态服务；浏览器面板的标签页（预览 / 文档 / 产物 / 小应用 /
//! 空白页）都从这里打开。
//!
//! 面板有两种摆放形态，由 `prefs.preview_detached` 记住：附着（主窗右侧停靠栏，
//! `App::browser`）与独立窗口（`App::preview_window`）。两者互斥 —— 切换是「搬走」，
//! 不是「两边各留一份」：`gpui-webview` 的 WebView 绑在创建它的窗口上搬不过去，
//! 所以切换是带着 `PanelSnapshot` 在新宿主里重建面板。

use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::core::prefs;
use crate::preview::{
    self, BrowserPanel, BrowserPanelEvent, DetachedPreview, PanelSnapshot, PreviewWindow,
    PreviewWindowEvent,
};
use crate::workspace;
use super::project::scan_artifacts_dir;
use super::state::{App, DevTab, RightDockTab};

/// 独立预览窗的尺寸边界：再小工具栏会挤，再大记着没意义（下次弹还是夹回来）。
const PREVIEW_WINDOW_MIN_W: f32 = 720.0;
const PREVIEW_WINDOW_MIN_H: f32 = 480.0;
const PREVIEW_WINDOW_MAX_W: f32 = 2400.0;
const PREVIEW_WINDOW_MAX_H: f32 = 1600.0;

impl App {
    pub(crate) fn close_preview_state(&mut self, cx: &mut Context<Self>) {
        // Dropping the panel releases its WebView; the detached window goes too.
        self.close_browser(cx);
        self.preview_dock_pending = None;
        self.close_detached_preview(cx);
    }

    /// Close the docked browser: its WebView is released with the panel.
    pub(crate) fn close_browser(&mut self, cx: &mut Context<Self>) {
        if self.browser.take().is_some() {
            // 预览没了，右侧面板的「预览」页签跟着收起。
            if self.right_dock == Some(RightDockTab::Preview) {
                self.set_right_dock(None);
            }
            cx.notify();
        }
    }

    /// 关闭独立预览窗（如果开着）：窗口移除，面板与它的 WebView 随之释放。
    /// `prefs.preview_detached` **不**在这里改 —— 由调用方按语义决定（用户手动关窗
    /// 保持「独立」，附着回主窗才改成「附着」）。
    pub(crate) fn close_detached_preview(&mut self, cx: &mut Context<Self>) {
        if let Some(detached) = self.preview_window.take() {
            let _ = cx.update_window(detached.window, |_root, window, _app| {
                window.remove_window();
            });
        }
        self.preview_opening = false;
        self.persist_preview_window_size();
        cx.notify();
    }

    /// 把主窗口带到前台（独立预览窗的「返回对话」用）。句柄拿不到时什么都不做 ——
    /// 窗口可能已经关了，那时也没有可返回的对话页。
    fn focus_main_window(&mut self, cx: &mut Context<Self>) {
        let Some(handle) = self.main_window else {
            return;
        };
        let _ = cx.update_window(handle, |_root, window, _cx| {
            window.activate_window();
        });
    }

    /// 用户直接关掉独立窗（系统标题栏的 ✕ / ⌘W）时，把状态清干净：面板与 WebView
    /// 随窗口一起没了，`prefs.preview_detached` 保持 `true`（下次仍按独立窗开）。
    ///
    /// 窗口已经不在，只能靠「还查得到这个窗口吗」判断；在主窗渲染时顺手收尾。
    pub(crate) fn reap_detached_preview(&mut self, cx: &mut Context<Self>) {
        let Some(detached) = &self.preview_window else {
            return;
        };
        let window = detached.window;
        if cx.update_window(window, |_root, _window, _app| ()).is_ok() {
            return;
        }
        self.preview_window = None;
        self.persist_preview_window_size();
        cx.notify();
    }

    /// 「选择元素」选中了页面上的一个元素：写成一行描述放进对话输入框。
    ///
    /// 设置里的「调试模式」改了：把新值同步给已经开着的预览面板（停靠栏与独立窗），
    /// 工具栏的「选择元素」按钮跟着显示 / 收起（收起时顺带退出拾取模式）。
    pub(crate) fn sync_preview_debug_mode(&mut self, cx: &mut Context<Self>) {
        let on = self.prefs.debug_mode;
        if let Some(panel) = self.browser.clone() {
            panel.update(cx, |panel, cx| panel.set_debug_mode(on, cx));
        }
        if let Some(detached) = &self.preview_window {
            let view = detached.view.clone();
            view.update(cx, |view, cx| view.set_debug_mode(on, cx));
        }
    }

    /// 停靠面板和独立窗走同一个入口 —— 两边的回调里都拿不到主窗的 `Window`，而写
    /// 输入框需要它，所以先记下，等主窗渲染（`flush_picked_element`）来消费。
    pub(crate) fn queue_picked_element(
        &mut self,
        element: &preview::PickedElement,
        cx: &mut Context<Self>,
    ) {
        self.picked_element_pending = Some(element.clone());
        cx.notify();
    }

    /// 消费上一步记下的元素：追加进对话输入框（和「添加到对话」是同一段逻辑），
    /// 并把主窗停在对话页 —— 否则用户可能正在代码页三栏里，看不见加进去的那一行。
    pub(crate) fn flush_picked_element(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(element) = self.picked_element_pending.take() else {
            return;
        };
        crate::views::git_panel::append_composer_snippet(self, &element.note(), window, cx);
        self.dev_tab = DevTab::Workbench;
        cx.notify();
    }

    /// 独立窗要求附着回主窗：在主窗渲染里重建停靠面板（那里有 `&mut Window`，
    /// WebView 必须建在主窗上）。
    pub(crate) fn flush_preview_dock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(snapshot) = self.preview_dock_pending.take() else {
            return;
        };
        let Some(base) = self.ensure_preview() else {
            cx.notify();
            return;
        };
        let debug_mode = self.prefs.debug_mode;
        let panel = cx.new(|cx| {
            BrowserPanel::new_with(
                base,
                snapshot.tabs,
                Some(snapshot.active),
                false,
                debug_mode,
                window,
                cx,
            )
        });
        self.install_docked_browser(panel, window, cx);
        cx.notify();
    }


    /// 当前对话的工作区目标：绑定项目的对话就是当前工作区；未绑定项目的对话
    /// （临时工作区，或者连文件夹都没选、用它自己的临时目录）是那条对话的工作区
    /// 目标 —— 文件、命令与产物都落在那里。
    pub(crate) fn active_workspace_target(&self) -> crate::workspace::target::WorkspaceTarget {
        match self.chat.active_conversation.as_deref() {
            Some(id) => self.conversation_workspace_target(id),
            None => self.ws.target(),
        }
    }

    /// 当前对话的产物目录：跟着 [`Self::active_workspace_target`] 走 —— 稿子写在
    /// 那儿，产物清单与预览服务也得去那儿找，否则临时对话里出的稿子一条都看不到
    /// （它们不在当前项目的产物目录里）。
    pub(crate) fn active_artifacts_dir(&self) -> std::path::PathBuf {
        prefs::project_artifacts_dir(&self.active_workspace_target().project_key())
    }

    /// 产物目录可能换过（换对话 / 换工作区）：预览服务按新目录端产物文件。
    fn sync_preview_artifacts(&self) {
        if let Some(server) = &self.preview_server {
            server.set_artifacts(self.active_artifacts_dir());
        }
    }

    /// 起（或复用）本机预览服务。远程工作区同样是本机 127.0.0.1 上的服务：工作区
    /// 里的文件按请求走 SSH 现取（见 `preview::WorkspaceSource`），所以远程项目的
    /// 文件树里点一张设计稿也能在预览面板里打开，而不是退回代码页编辑器看源码。
    pub(crate) fn ensure_preview(&mut self) -> Option<String> {
        if let Some(url) = &self.preview_url {
            // 复用同一个服务（地址不变，已有标签页还开着），只把产物目录换成
            // 当前对话的那一个。
            self.sync_preview_artifacts();
            return Some(url.clone());
        }
        let target = self.ws.target();
        let artifacts = self.active_artifacts_dir();
        let source = match target {
            crate::workspace::target::WorkspaceTarget::Local(root) => {
                preview::WorkspaceSource::Local(root)
            }
            crate::workspace::target::WorkspaceTarget::Remote(remote) => {
                preview::WorkspaceSource::Remote(remote)
            }
        };
        match preview::StaticServer::start(source, artifacts) {
            Ok(server) => {
                // Store the base URL (not `/__preview/app`): the browser window
                // derives every tab kind from it.
                let url = server.base_url();
                self.preview_server = Some(server);
                self.preview_url = Some(url.clone());
                Some(url)
            }
            Err(err) => {
                self.dev_notice = Some(crate::trf!("无法启动本地预览服务：{err}", "Unable to start the local preview server: {err}"));
                None
            }
        }
    }

    /// 顶栏「预览」、右侧面板的「预览」页签、终端 `aiapp preview`：把预览面板开出来。
    ///
    /// 没有指定目标时开一张**空白页**（地址栏留给用户自己输入），不默认加载工作区的
    /// `index.html`：多数项目根本没有这个文件，开出来就是一张 404。要看小应用 / 产物 /
    /// 文档，走各自的入口（运行面板的「预览小应用」、侧栏的产物与文档列表）。
    pub(crate) fn open_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reap_detached_preview(cx);
        if self.browser.is_some() {
            // 停靠面板已经开着：只把右侧面板切回「预览」页签，不再压一张新标签。
            self.set_right_dock(Some(RightDockTab::Preview));
            cx.notify();
            return;
        }
        if self.preview_window.is_some() {
            // 独立窗已经开着：把窗口带到前台即可，它自己带着标签。
            self.focus_preview_window(cx);
            return;
        }
        self.open_browser_blank(window, cx);
    }

    /// 把独立预览窗带到前台（`preview_window` 为 `None` 时什么都不做）。
    fn focus_preview_window(&mut self, cx: &mut Context<Self>) {
        let Some(detached) = &self.preview_window else {
            return;
        };
        let handle = detached.window;
        let _ = cx.update_window(handle, |_root, window, _app| {
            window.activate_window();
        });
        cx.notify();
    }

    /// Whether the browser panel is on screen (docked or in its own window).
    pub(crate) fn preview_open(&self) -> bool {
        self.browser.is_some() || self.preview_window.is_some()
    }

    /// 设计稿固定规则：这一轮新出的设计稿预览页（相对产物目录的路径）。
    ///
    /// `before` 是这一轮开始前产物目录里 HTML 预览页的快照：对比之后最新的那一张
    /// 就是这一轮出的稿子。用户中途切走了项目、或当前工作区没有本地产物目录时是
    /// `None`。
    pub(crate) fn fresh_design_draft(
        &self,
        conversation_id: &str,
        ws_target: &crate::workspace::target::WorkspaceTarget,
        before: &[crate::preview::drafts::PreviewSlot],
    ) -> Option<String> {
        // 这一轮的产物目录还是出发时那个吗？中途切走项目（或给这条对话换了工作区）
        // 之后产物目录已经换了，不去错的那一版里找稿子。
        let dir = crate::preview::drafts::draft_dir(ws_target)?;
        let now = self.conversation_workspace_target(conversation_id);
        if crate::preview::drafts::draft_dir(&now).as_deref() != Some(dir.as_path()) {
            return None;
        }
        crate::preview::drafts::fresh_preview(before, &crate::preview::drafts::preview_slots(&dir))
    }

    /// 关掉右侧面板（页签条右侧的 ✕ 与「功能面板」按钮的收起都走这里）。
    /// 停靠着的浏览器面板随面板一起收掉，它的 WebView 随之释放；独立预览窗不受影响。
    pub(crate) fn close_right_dock(&mut self, cx: &mut Context<Self>) {
        self.set_right_dock(None);
        self.close_browser(cx);
        cx.notify();
    }

    /// Whether the preview currently lives in its own window.
    pub(crate) fn preview_detached_open(&self) -> bool {
        self.preview_window.is_some()
    }

    /// Re-scan the workspace documents and the current chat's artifacts folder
    /// for the sidebar browser panel.
    ///
    /// 本机盘上的文档清单只对本地工作区扫（`ws.root` 是远程主机上的路径，不是本机
    /// 目录）；产物清单跟着 [`Self::refresh_artifacts`] 走 —— 远程工作区的产物在工作区
    /// 里面，清单要后台走 SSH 列回来。
    pub(crate) fn refresh_browser_lists(&mut self, cx: &mut Context<Self>) {
        self.browser_lists_loaded = true;
        // 远程工作区的文档清单扫不了：`ws.root` 是远程主机上的路径，不是本机目录。
        self.browser_docs = if self.ws.remote.is_some() {
            Vec::new()
        } else {
            preview::scan_documents(&self.ws.root)
        };
        self.refresh_artifacts(cx);
    }

    /// 远程工作区：把工作区里的产物文件（`.aiapp/artifacts/`，见
    /// [`crate::remote::artifacts`]）列回来，落地后填进产物清单。
    ///
    /// 远程工作区里模型是在远端主机上干活的，稿子就写在它改的那个仓库里（系统提示给的
    /// 产物目录就是那条相对路径，见 `preview::drafts::draft_dir_label`）—— 文件树里直接
    /// 看得见，预览服务按请求走 SSH 就能渲染。客户端只需要这份清单：产物列表与消息里
    /// 的产物 chip 都按它认条目。切项目、换对话、每轮收尾、点「刷新」时走这里。
    ///
    /// 列的是「当前对话的工作区目标」（[`Self::active_workspace_target`]）。SSH 在后台
    /// 线程上跑，不占这次点击 / 收尾的交互路径；同一个项目已经在列就跳过（闸门是
    /// `remote_artifacts_listing`）。
    pub(crate) fn spawn_remote_artifacts_list(&mut self, cx: &mut Context<Self>) {
        let target = self.active_workspace_target();
        let Some(remote) = target.remote().cloned() else {
            return;
        };
        let key = target.project_key();
        if self.remote_artifacts_listing.as_deref() == Some(key.as_str()) {
            return;
        }
        self.remote_artifacts_listing = Some(key.clone());
        let task = cx.background_spawn(async move { crate::remote::artifacts::list(&remote) });
        cx.spawn(async move |this, cx| {
            let landed = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.remote_artifacts_listing.as_deref() == Some(key.as_str()) {
                    this.remote_artifacts_listing = None;
                }
                // 列的过程中换了项目 / 换了这条对话的工作区：给现在这个目标再排一次。
                if this.active_workspace_target().project_key() != key {
                    this.spawn_remote_artifacts_list(cx);
                    return;
                }
                // SSH 出错 / 输出不完整时保留上一次的清单，不把产物列表清空。
                if let Ok(files) = landed {
                    this.remote_artifacts = Some((key.clone(), files.clone()));
                    // 清单换了内容：消息内产物引用的缓存随之作废（键只是正文内容，
                    // 值依赖清单，所以只能整体清空）。
                    this.artifact_link_memo.borrow_mut().clear();
                    this.browser_artifacts = files;
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 只重扫产物清单。产物目录跟着当前对话的工作区目标走（见
    /// [`Self::active_artifacts_dir`]）：换对话、或给这条对话换了工作区，产物目录
    /// 就变了，工作区文档却未必变。
    ///
    /// 远程工作区的产物在工作区里面（本机盘上没有这个目录）：清单由
    /// [`Self::spawn_remote_artifacts_list`] 后台列回来，这里先用手上那份（同项目的），
    /// 列回来再替换。
    pub(crate) fn refresh_artifacts(&mut self, cx: &mut Context<Self>) {
        self.browser_lists_loaded = true;
        // 产物清单要换一批了：消息内产物引用的缓存随之作废（键只是正文内容，
        // 值依赖清单，所以只能整体清空）。
        self.artifact_link_memo.borrow_mut().clear();
        // 预览服务按同一个目录端产物：否则换对话之后点稿子会 404。
        self.sync_preview_artifacts();
        let target = self.active_workspace_target();
        if target.is_remote() {
            let key = target.project_key();
            self.browser_artifacts = self
                .remote_artifacts
                .as_ref()
                .filter(|(cached, _)| *cached == key)
                .map(|(_, files)| files.clone())
                .unwrap_or_default();
            self.spawn_remote_artifacts_list(cx);
            cx.notify();
            return;
        }
        let dir = self.active_artifacts_dir();
        let (artifacts, _err) = scan_artifacts_dir(&dir);
        // Folders are not previewable: keep the files only, as relative
        // paths so artifacts under a repository sub-folder stay reachable.
        self.browser_artifacts = artifacts
            .into_iter()
            .filter(|(_, is_dir)| !is_dir)
            .map(|(rel, _)| rel)
            .collect();
        cx.notify();
    }

    /// 换对话 / 换了这条对话的工作区之后调一次：产物清单与预览服务的产物目录跟着
    /// 换。扫描推到独立任务里做，不占这次切换的交互路径（远程工作区那条对话顺带在
    /// 后台把远端产物清单列一次）。
    pub(crate) fn rescan_artifacts_deferred(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let _ = this.update(cx, |this, cx| {
                this.refresh_artifacts(cx);
            });
        })
        .detach();
    }

    /// 一条助手正文里提到的产物（`browser_artifacts` 里的相对路径，按正文顺序）。
    ///
    /// 渲染每帧都调用它：先查 `artifact_link_memo`，命中就只复制一小串路径；未命中
    /// 才扫一遍正文（`preview::links::artifact_links` 是纯字符串匹配，不读目录）。
    pub(crate) fn artifact_links_for(&self, text: &str) -> Vec<String> {
        if !self.browser_lists_loaded || self.browser_artifacts.is_empty() || text.is_empty() {
            return Vec::new();
        }
        let key = preview::links::content_key(text);
        if let Some(hit) = self.artifact_link_memo.borrow().get(&key) {
            return hit.clone();
        }
        let links = preview::links::artifact_links(text, &self.browser_artifacts);
        let mut memo = self.artifact_link_memo.borrow_mut();
        if memo.len() >= preview::links::MEMO_CAP {
            memo.clear();
        }
        memo.insert(key, links.clone());
        links
    }

    /// Open `spec` as a preview tab, in whichever placement `prefs.preview_detached`
    /// asks for. An open panel keeps its other tabs and just activates the new
    /// one; a closed one gets a fresh panel with that tab already loaded.
    pub(crate) fn open_browser_spec(
        &mut self,
        spec: preview::TabSpec,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let detached = self.prefs.preview_detached;
        self.open_browser_spec_in(spec, detached, window, cx);
    }

    /// `open_browser_spec` 的显式摆放版本：`detached` 决定这次开在独立窗还是停靠栏。
    /// 消息里的产物 chip 按 ⌥ / Alt 点击时要「反向打开一次而不改偏好」，走的就是
    /// 这个入口。
    fn open_browser_spec_in(
        &mut self,
        spec: preview::TabSpec,
        detached: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if detached {
            self.open_spec_detached(spec, window, cx);
            return;
        }
        if let Some(panel) = self.browser.clone() {
            panel.update(cx, |panel, cx| panel.open_or_focus_tab(spec, window, cx));
            // 面板本来就在停靠栏里：可能正停在「终端 / 文件」页签，切回预览。
            self.set_right_dock(Some(RightDockTab::Preview));
            cx.notify();
            return;
        }
        let Some(base) = self.ensure_preview() else {
            cx.notify();
            return;
        };
        let initial = vec![spec];
        let debug_mode = self.prefs.debug_mode;
        let panel = cx.new(|cx| BrowserPanel::new(base, initial, debug_mode, window, cx));
        self.install_docked_browser(panel, window, cx);
        cx.notify();
    }

    /// 把停靠面板装进主窗：订阅它的两件事 —— 关掉（释放 WebView）与切换姿态
    /// （搬到独立窗口）。`subscribe_in` 而不是 `subscribe`，因为搬走时要主窗的
    /// `Window`（重建面板要读主窗位置来居中独立窗）。
    fn install_docked_browser(
        &mut self,
        panel: Entity<BrowserPanel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sub = cx.subscribe_in(
            &panel,
            window,
            |this, panel, event: &BrowserPanelEvent, window, cx| match event {
                BrowserPanelEvent::CloseRequested => this.close_browser(cx),
                BrowserPanelEvent::ToggleDockRequested => {
                    let snapshot = panel.read(cx).snapshot();
                    this.detach_preview(snapshot, window, cx);
                }
                // 停靠栏里没有「返回对话」按钮（条纹只在独立窗里画那个按钮）。
                BrowserPanelEvent::BackToChat => {}
                BrowserPanelEvent::ElementPicked(element) => {
                    this.queue_picked_element(element, cx);
                }
            },
        );
        self._subscriptions.push(sub);
        self.browser = Some(panel);
        // 面板停靠在右侧栏里，就把右侧面板切到「预览」页签。
        self.set_right_dock(Some(RightDockTab::Preview));
    }

    /// 独立窗偏好下打开一个标签：已开着独立窗就往里加，没有就按偏好再开一个。
    fn open_spec_detached(
        &mut self,
        spec: preview::TabSpec,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reap_detached_preview(cx);
        if self.preview_opening {
            return;
        }
        if let Some(detached) = &self.preview_window {
            let view = detached.view.clone();
            let handle = detached.window;
            let _ = cx.update_window(handle, |_root, window, app| {
                view.update(app, |view, cx| view.open_or_focus_tab(spec, window, cx));
                // 用户是在主窗里点的：独立窗可能压在主窗后面，开完标签要把它带到
                // 前台，否则看起来就是「点了没反应」。
                window.activate_window();
            });
            cx.notify();
            return;
        }
        self.detach_preview(
            PanelSnapshot {
                tabs: vec![spec],
                active: 0,
            },
            window,
            cx,
        );
    }

    /// 附着 → 独立：把预览搬到自己的窗口。
    ///
    /// WebView 绑在创建它的窗口上搬不过去，所以这里是「带着快照重建」：标签类型 /
    /// 标题 / 地址与当前激活页保留，前进后退历史、滚动位置、地址栏里没提交的半截
    /// 输入不保留。停靠面板先丢掉（WebView 随之释放），两个形态互斥。
    pub(crate) fn detach_preview(
        &mut self,
        snapshot: PanelSnapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.preview_window.is_some() || self.preview_opening {
            return;
        }
        let Some(base) = self.ensure_preview() else {
            cx.notify();
            return;
        };
        let PanelSnapshot { tabs, active } = snapshot;
        let w = self
            .prefs
            .preview_window_w
            .clamp(PREVIEW_WINDOW_MIN_W, PREVIEW_WINDOW_MAX_W);
        let h = self
            .prefs
            .preview_window_h
            .clamp(PREVIEW_WINDOW_MIN_H, PREVIEW_WINDOW_MAX_H);
        // 按主窗居中弹：位置不记，拔掉外接屏后也不会跑到屏幕外。
        let area = window.bounds();
        let origin = point(
            area.origin.x + (area.size.width - px(w)) / 2.0,
            area.origin.y + (area.size.height - px(h)) / 2.0,
        );
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin,
                size: size(px(w), px(h)),
            })),
            titlebar: Some(TitlebarOptions {
                title: Some("aiapp".into()),
                appears_transparent: false,
                traffic_light_position: None,
            }),
            window_min_size: Some(size(px(PREVIEW_WINDOW_MIN_W), px(PREVIEW_WINDOW_MIN_H))),
            ..Default::default()
        };
        // 互斥：先把停靠面板丢掉（WebView 随之释放），再让独立窗建自己的面板。
        self.browser = None;
        if self.right_dock == Some(RightDockTab::Preview) {
            self.set_right_dock(None);
        }
        self.prefs.preview_detached = true;
        let _ = prefs::save_prefs(&self.prefs);
        self.preview_opening = true;
        self.preview_window_size.set((w, h));
        let size_sink = self.preview_window_size.clone();
        let debug_mode = self.prefs.debug_mode;
        let opened = gpui_kit::open_window(options, cx, move |window, cx| {
            // 独立预览窗也是应用自己的窗口：Windows 上照样要设图标，否则任务栏上是空白的。
            crate::ui::app_icon::apply_to_window(window);
            cx.new(|cx| PreviewWindow::new(base, tabs, active, debug_mode, size_sink, window, cx))
        });
        cx.spawn(async move |this, cx| {
            let result = opened.await;
            let _ = this.update(cx, |this, cx| {
                this.preview_opening = false;
                match result {
                    Ok((handle, view)) => {
                        // 新窗不一定立刻在前台（主窗刚被点过）：明确带一次。
                        let _ = cx.update_window(handle, |_root, window, _app| {
                            window.activate_window();
                        });
                        let sub = cx.subscribe(
                            &view,
                            |this, _view, event: &PreviewWindowEvent, cx| {
                                this.on_preview_window_event(event, cx);
                            },
                        );
                        this.preview_window =
                            Some(DetachedPreview::new(view, handle, sub));
                    }
                    Err(err) => {
                        this.dev_notice = Some(crate::trf!(
                            "无法打开独立预览窗口：{err}",
                            "Unable to open the detached preview window: {err}"
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// 独立窗里发生的事：关窗，或者要求附着回主窗。
    fn on_preview_window_event(&mut self, event: &PreviewWindowEvent, cx: &mut Context<Self>) {
        match event {
            PreviewWindowEvent::CloseRequested => {
                // 用户关掉了预览：窗口与 WebView 一起释放，偏好保持「独立」——
                // 下次点产物 / 侧栏条目还是按独立窗开。
                self.close_detached_preview(cx);
            }
            PreviewWindowEvent::DockBack { tabs, active } => {
                // 先把独立窗现在的尺寸记下（下次再开按这个尺寸弹），
                // 再把标签快照交给主窗渲染去重建停靠面板。
                self.capture_preview_window_size(cx);
                self.close_detached_preview(cx);
                self.prefs.preview_detached = false;
                let _ = prefs::save_prefs(&self.prefs);
                self.preview_dock_pending = Some(PanelSnapshot {
                    tabs: tabs.clone(),
                    active: *active,
                });
                // 已经不在独立窗里了：主窗带着停靠栏回来（否则只剩一片空屏）。
                self.focus_main_window(cx);
            }
            PreviewWindowEvent::BackToChat => {
                // 「返回对话」：关掉独立预览窗（WebView 随之释放），主窗口带回前台
                // 并停在对话页。`prefs.preview_detached` 不动 —— 下次点产物仍按
                // 独立窗开。
                self.close_detached_preview(cx);
                self.dev_tab = DevTab::Workbench;
                self.focus_main_window(cx);
            }
            PreviewWindowEvent::ElementPicked(element) => {
                // 独立窗里选中的：同样先记下，主窗渲染时写进输入框；顺手把主窗
                // 带到前台，否则那行字加在了后面的窗口里。
                self.queue_picked_element(element, cx);
                self.focus_main_window(cx);
            }
        }
        cx.notify();
    }

    /// 把独立窗当前的宽高收进 `preview_window_size`（窗口还开着时才读得到）。
    fn capture_preview_window_size(&mut self, cx: &mut Context<Self>) {
        let Some(detached) = &self.preview_window else {
            return;
        };
        let window = detached.window;
        if let Ok(bounds_size) = cx.update_window(window, |_root, window, _app| window.bounds().size) {
            self.preview_window_size
                .set((f32::from(bounds_size.width), f32::from(bounds_size.height)));
        }
    }

    /// 把 `preview_window_size` 写回 `prefs` 并落盘（有变化才写，避免无谓的磁盘写）。
    pub(crate) fn persist_preview_window_size(&mut self) {
        let (w, h) = self.preview_window_size.get();
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let w = w.clamp(PREVIEW_WINDOW_MIN_W, PREVIEW_WINDOW_MAX_W);
        let h = h.clamp(PREVIEW_WINDOW_MIN_H, PREVIEW_WINDOW_MAX_H);
        if (w - self.prefs.preview_window_w).abs() < 0.5
            && (h - self.prefs.preview_window_h).abs() < 0.5
        {
            return;
        }
        self.prefs.preview_window_w = w;
        self.prefs.preview_window_h = h;
        let _ = prefs::save_prefs(&self.prefs);
    }

    /// 文件浏览里点一个文件名：把它开进预览面板（停靠时就是右侧「预览」页签），
    /// 当前页面不动 —— 右侧「文件」页签在 AI 页与代码页都在，点了不该把人带走。
    ///
    /// 远程工作区与本地同一个落点：预览服务按请求走 SSH 取工作区文件，所以远程的
    /// 设计稿也是在这里渲染出来，而不是退回编辑器看源码。
    ///
    /// 只有预览服务本身起不来（`ensure_preview` 已经写了提示）时，才退回代码页的
    /// 编辑器：与侧栏文件树点文件同一个落点，不让这次点击没有下文。
    pub(crate) fn open_file_preview(
        &mut self,
        rel: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ensure_preview().is_none() {
            self.open_file_in_editor(rel, window, cx);
            return;
        }
        self.open_browser_doc(rel, window, cx);
    }

    /// Open a workspace document (PDF / Excel / CSV…) in a preview tab.
    pub(crate) fn open_browser_doc(&mut self, rel: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(base) = self.ensure_preview() else {
            cx.notify();
            return;
        };
        let spec = preview::TabSpec::doc(&base, rel);
        self.open_browser_spec(spec, window, cx);
    }

    /// Open a file of the project's artifacts folder in a preview tab.
    pub(crate) fn open_browser_artifact(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_browser_artifact_with(name, false, window, cx);
    }

    /// 打开产物，`flip` 为 `true` 时**反向**于偏好开一次（附着偏好 → 独立窗，
    /// 独立偏好 → 停靠栏）而不改偏好：消息里的产物 chip 被 ⌥ / Alt 点击时就这样。
    ///
    /// 打开前校验一次文件是否还在（渲染不读目录，所以清单可能是上一帧扫的）：
    /// 清单里没有就先**重扫一次再判**（新写出来的产物还没进清单，重扫之后就能打开，
    /// 不然第一次点必然失败、要点两次）；重扫完还是没有才提示「文件已不存在」。
    ///
    /// 远程工作区的产物在工作区里面（清单是后台走 SSH 列的）：重扫顺带再列一次，
    /// 稿子刚写在远端、清单还没跟上时如实说「清单还没刷新到」，而不是一口咬定文件没了。
    /// 打开时按**工作区文件**走预览服务（`/__preview/file`，远程照样按请求 SSH 取回），
    /// 与文件树里点开同一个落点。
    pub(crate) fn open_browser_artifact_with(
        &mut self,
        name: &str,
        flip: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.browser_lists_loaded || !self.browser_artifacts.iter().any(|it| it == name) {
            self.refresh_browser_lists(cx);
        }
        if !self.browser_artifacts.iter().any(|it| it == name) {
            let base = preview::links::basename(name).to_string();
            self.dev_notice = Some(if self.active_workspace_target().is_remote() {
                crate::trf!(
                    "远端产物清单里还没有：{base}（稍等一下，或点「刷新」重试）",
                    "Not in the remote artifacts list yet: {base} (wait a moment, or hit Refresh)"
                )
            } else {
                crate::trf!(
                    "文件已不存在：{base}",
                    "File no longer exists: {base}"
                )
            });
            cx.notify();
            return;
        }
        let Some(base) = self.ensure_preview() else {
            cx.notify();
            return;
        };
        // 远程工作区的产物就在工作区里（`.aiapp/artifacts/…`），清单条目本身就是工作区
        // 相对路径：按工作区文件打开，才有 SSH 那条路可走（本机盘上没有这个目录）。
        let spec = if self.active_workspace_target().is_remote() {
            preview::TabSpec::doc(&base, name)
        } else {
            preview::TabSpec::artifact(&base, name)
        };
        let detached = self.prefs.preview_detached != flip;
        self.open_browser_spec_in(spec, detached, window, cx);
    }

    /// Open the workspace mini app (`index.html`) in a preview tab.
    pub(crate) fn open_browser_mini_app(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(base) = self.ensure_preview() else {
            cx.notify();
            return;
        };
        let spec = preview::TabSpec::mini_app(&base);
        self.open_browser_spec(spec, window, cx);
    }

    /// Open an empty tab: type the address in the preview window's own bar.
    pub(crate) fn open_browser_blank(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // `ensure_preview` still has to run: the window needs the server base.
        if self.ensure_preview().is_none() {
            cx.notify();
            return;
        }
        self.open_browser_spec(preview::TabSpec::blank(), window, cx);
    }
}
