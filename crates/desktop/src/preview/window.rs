//! 独立预览窗口：把 `BrowserPanel` 放进一个自己的窗口。
//!
//! 面板只有一套渲染代码：附着时它是主窗右侧的一列（`views/dev.rs::dock_browser`），
//! 独立时它是一个独立窗口的根视图（这里的 `PreviewWindow`）。`gpui-webview` 的
//! WebView 在创建时就绑定到所在窗口的原生视图树，跨窗口搬不过去，所以「附着 ↔ 独立」
//! 是**重建**面板而不是迁移 WebView：只把 `BrowserPanel::snapshot` 带过来的标签页顺序
//! 与激活页交给新宿主，前进后退历史、滚动位置和地址栏里没提交的半截输入都会丢。
//!
//! 独立窗里没有主窗的侧栏 / 对话 / 顶栏，只有面板本身（strip + 工具栏 + WebView +
//! footer）。窗口里发生的两件事（面板要求关窗、要求搬回停靠栏）通过
//! `PreviewWindowEvent` 转达给宿主（`App`）。

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::prelude::*;
use gpui_kit::*;

use super::{BrowserPanel, BrowserPanelEvent, PickedElement, TabSpec};

/// 独立窗里发生、需要宿主（主窗的 `App`）处理的事。
#[derive(Clone, Debug)]
pub enum PreviewWindowEvent {
    /// 面板要求关闭（最后一个标签关掉 / strip 上的 ✕）：宿主释放窗口与面板。
    CloseRequested,
    /// 面板要求附着回主窗停靠栏：带上当前的标签快照与激活页。
    DockBack {
        tabs: Vec<TabSpec>,
        active: usize,
    },
    /// 面板要求回到对话：宿主关掉这个独立窗，把主窗口带回前台并停在对话页。
    BackToChat,
    /// 「选择元素」选中了页面上的一个元素：宿主把它写成一行描述放进对话。
    ElementPicked(Box<PickedElement>),
}

impl EventEmitter<PreviewWindowEvent> for PreviewWindow {}

/// 已经打开的独立预览窗口：根视图实体、窗口句柄与事件订阅。
///
/// 句柄用来关窗（`cx.update_window(handle, ..)` 里调 `window.remove_window()`），
/// 实体用来在窗口还开着时往面板里开新标签；订阅随结构体一起释放。
pub struct DetachedPreview {
    pub view: Entity<PreviewWindow>,
    pub window: AnyWindowHandle,
    _subscription: Subscription,
}

impl DetachedPreview {
    pub fn new(
        view: Entity<PreviewWindow>,
        window: AnyWindowHandle,
        subscription: Subscription,
    ) -> Self {
        Self {
            view,
            window,
            _subscription: subscription,
        }
    }
}

/// 独立预览窗口的根视图：只有一个面板。
pub struct PreviewWindow {
    panel: Entity<BrowserPanel>,
    _subscriptions: Vec<Subscription>,
}

impl PreviewWindow {
    /// 用一份标签页快照建独立窗口。`size_sink` 是用户的最近一次尺寸：用户关窗
    /// 那一刻窗口还在，把它写进去，宿主随后写回 `prefs`（下次再开按这个尺寸弹）。
    pub fn new(
        base: String,
        tabs: Vec<TabSpec>,
        active: usize,
        debug_mode: bool,
        size_sink: Rc<Cell<(f32, f32)>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // 同一个面板，`detached = true`：strip 上的切换按钮换成「附着回主窗」。
        let panel = cx.new(|cx| {
            BrowserPanel::new_with(base, tabs, Some(active), true, debug_mode, window, cx)
        });
        let sub = cx.subscribe(&panel, |_this, panel, event: &BrowserPanelEvent, cx| {
            match event {
                BrowserPanelEvent::CloseRequested => {
                    cx.emit(PreviewWindowEvent::CloseRequested);
                }
                BrowserPanelEvent::ToggleDockRequested => {
                    let snapshot = panel.read(cx).snapshot();
                    cx.emit(PreviewWindowEvent::DockBack {
                        tabs: snapshot.tabs,
                        active: snapshot.active,
                    });
                }
                BrowserPanelEvent::BackToChat => {
                    cx.emit(PreviewWindowEvent::BackToChat);
                }
                BrowserPanelEvent::ElementPicked(element) => {
                    cx.emit(PreviewWindowEvent::ElementPicked(element.clone()));
                }
            }
        });
        // 系统标题栏的 ✕ / ⌘W 关窗时，这是最后一处还能读到窗口大小的地方。
        window.on_window_should_close(cx, move |window, _cx| {
            let size = window.bounds().size;
            size_sink.set((f32::from(size.width), f32::from(size.height)));
            true
        });
        Self {
            panel,
            _subscriptions: vec![sub],
        }
    }

    /// 往面板里开一个标签（宿主复用已开的独立窗时走这里）：同一地址已经在标签条里
    /// 就只激活它，不另开一个一样的。
    pub fn open_or_focus_tab(
        &mut self,
        spec: TabSpec,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = self.panel.clone();
        panel.update(cx, |panel, cx| {
            panel.open_or_focus_tab(spec, window, cx)
        });
    }

    /// 独立窗里当前标签的地址（见 [`BrowserPanel::active_address`]）。
    pub fn active_address(&self, cx: &App) -> String {
        self.panel.read(cx).active_address()
    }

    /// 设置里的「调试模式」改了：转给里面的面板（工具栏按钮跟着显示 / 收起）。
    pub fn set_debug_mode(&mut self, on: bool, cx: &mut Context<Self>) {
        let panel = self.panel.clone();
        panel.update(cx, |panel, cx| panel.set_debug_mode(on, cx));
    }
}

impl Render for PreviewWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 窗口标题跟着当前标签走：「预览 — <标签标题>」。
        let title = format!(
            "{} — {}",
            crate::ui::i18n::tr("预览", "Preview"),
            self.panel.read(cx).active_title()
        );
        window.set_window_title(&title);
        div()
            .size_full()
            .bg(crate::ui::theme::color(crate::ui::theme::SURFACE))
            .font_family(crate::ui::theme::ui_font())
            .text_color(crate::ui::theme::color(crate::ui::theme::INK))
            .child(self.panel.clone())
    }
}
