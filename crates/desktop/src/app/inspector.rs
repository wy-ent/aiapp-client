//! 拾取 aiapp 自己的界面元素：走 gpui-fast 自带的 `Inspector`。
//!
//! `gpui_component::init` 已经把 ⌘⌥I 绑好、默认渲染器也装上了；这里只把渲染器换成
//! 精简版的「界面元素」面板：编译期记下的 `文件:行`、那一行代码、祖先 id 链。悬停
//! 即高亮（gpui 自己画的），点一下就把这几样写成两行塞进对话输入框。
//!
//! 入口有两个：⌘⌥I（gpui_component 绑的），以及设置里开了「调试模式」之后界面顶栏
//! 上的「选择元素」按钮（[`App::toggle_app_element_picking`]）。`Inspector` 相关类型
//! 在 gpui-fast 里原本只在 `debug_assertions` 下编译，靠 `gpui-kit` 的 `inspector`
//! feature（见 `Cargo.toml`）正式版也能用——所以这个能力不看构建类型，只看设置。

use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::{App, DevTab};

/// 选中的那个界面元素。位置是编译期记下的 `Location::caller()`，所以一定指得到
/// 调用处那一行——`ui::` 里的共享原语都标了 `#[track_caller]`，不会被记成原语内部。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AppElement {
    /// `src/views/chat.rs:1284`（只留 `src/` 之后那一段）。
    pub location: String,
    /// 那一行的源码（读不到文件时为 `None`）。
    pub code: Option<String>,
    /// 祖先元素 id 链，从根往下（`app-root.normal-shell.chat-composer`）。
    pub ancestors: String,
}

impl AppElement {
    /// 追加进对话输入框的两行：位置 + 那一行代码。祖先链不进正文——它已经在
    /// 面板里露过面，写进正文只会让输入框变吵。
    pub fn note(&self) -> String {
        let mut note = format!("[界面元素] {}", self.location);
        if !self.ancestors.is_empty() {
            note.push_str(&format!("  ← {}", self.ancestors));
        }
        if let Some(code) = &self.code {
            note.push('\n');
            note.push_str(code);
        }
        note
    }
}

/// 装上面板渲染器。必须在 `gpui_kit::init` 之后调：那里面 `gpui_component::init`
/// 已装过一份默认渲染器，这里覆盖掉。
pub(crate) fn install_inspector(cx: &mut gpui_kit::App) {
    cx.set_inspector_renderer(Box::new(render));
}

impl App {
    /// 界面顶栏的「选择元素」按钮：开 / 关拾取 aiapp 自己的界面元素。
    ///
    /// `window.toggle_inspector` 开的时候直接进拾取模式（`pick_depth = Some(0.0)`），
    /// 选中一个元素后面板会自己收起来（`live::send_to_chat`），所以这里只是一个
    /// 开关。设置里关掉「调试模式」时按钮已经不见了，这里再兜一道。
    pub(crate) fn toggle_app_element_picking(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.prefs.debug_mode {
            return;
        }
        window.toggle_inspector(cx);
        cx.notify();
    }

    /// 界面拾取是否正在等着点元素（顶栏按钮保持高亮）。
    pub(crate) fn app_element_picking(&self, window: &Window, cx: &Context<Self>) -> bool {
        window.is_inspector_picking(cx)
    }

    /// 面板里选中了一个元素：先记下，等主窗渲染（`flush_picked_app_element`）来写
    /// 输入框——渲染器里拿不到主窗的 `Window`，而写输入框需要它。
    pub(crate) fn queue_picked_app_element(
        &mut self,
        element: AppElement,
        cx: &mut Context<Self>,
    ) {
        self.app_element_pending = Some(element);
        cx.notify();
    }

    /// 消费上一步记下的元素：追加进对话输入框（和预览「选择元素」是同一段逻辑），
    /// 并把主窗停在对话页。
    pub(crate) fn flush_picked_app_element(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(element) = self.app_element_pending.take() else {
            return;
        };
        crate::views::git_panel::append_composer_snippet(self, &element.note(), window, cx);
        self.dev_tab = DevTab::Workbench;
        cx.notify();
    }
}

mod live {
    use std::sync::Mutex;

    use crate::app::RootApp;
    use crate::ui::theme;
    use crate::ui::{self, c, h_flex, v_flex};

    use super::*;

    /// 一次拾取（鼠标扫过 → 点下）的判定状态。渲染器每帧都会被叫到，签名没变就不必
    /// 重读源码文件，也不必再往对话里塞一次。
    static STATE: Mutex<PickState> = Mutex::new(PickState::new());

    /// 面板渲染器：`gpui-fast` 每帧调它一次。
    ///
    /// 拾取中（`is_picking()`）时 `active_element_id()` 是鼠标下的元素——面板跟着
    /// 显示它；点一下之后 `pick_depth` 归零（不再拾取），这时 `active` 就是刚选中的
    /// 那一个：把它发给对话，并把面板收起来（布局还给界面）。
    pub(super) fn render(
        inspector: &mut Inspector,
        window: &mut Window,
        cx: &mut Context<Inspector>,
    ) -> AnyElement {
        let picking = inspector.is_picking();
        let active = inspector.active_element_id().cloned();

        let mut state = STATE.lock().unwrap();
        let element = match active.as_ref() {
            Some(id) => {
                let signature = signature(id);
                Some(state.show(&signature, || element_from(id)))
            }
            None => {
                state.clear();
                None
            }
        };
        let send = state.take_sent(picking);
        drop(state);

        if let Some(element) = send {
            send_to_chat(element, window, cx);
        }

        panel(element.as_ref()).into_any_element()
    }

    /// 一眼拾取的状态机：面板显示谁、什么时候发。
    ///
    /// 悬停时元素就先被缓存下来了（那一帧还在拾取，不发）；点下去那一帧 `picking`
    /// 才变 false。所以「发」不能看元素是不是刚换的，要看「拾取刚结束、这个元素还
    /// 没发过」——否则鼠标扫过时缓存过一次，点下去就永远发不出去了。
    pub(super) struct PickState {
        seen: Option<Seen>,
    }

    struct Seen {
        /// `位置 | 祖先链`：签名不变就沿用缓存，不重读源码文件。
        signature: String,
        element: AppElement,
        /// 已经交给对话了 —— 一次拾取只交一次。
        sent: bool,
    }

    impl PickState {
        pub(super) const fn new() -> Self {
            Self { seen: None }
        }

        /// 面板上显示的这个元素：换了元素才调 `make` 去读源码，同一个沿用缓存。
        pub(super) fn show(
            &mut self,
            signature: &str,
            make: impl FnOnce() -> AppElement,
        ) -> AppElement {
            if self
                .seen
                .as_ref()
                .is_none_or(|seen| seen.signature != signature)
            {
                self.seen = Some(Seen {
                    signature: signature.to_string(),
                    element: make(),
                    sent: false,
                });
            }
            self.seen
                .as_ref()
                .expect("上面刚把元素填进去")
                .element
                .clone()
        }

        /// 拾取结束（点下去了）：把这个元素交出去一次，之后同一元素再调返回 `None`。
        pub(super) fn take_sent(&mut self, picking: bool) -> Option<AppElement> {
            let seen = self.seen.as_mut()?;
            if picking || seen.sent {
                return None;
            }
            seen.sent = true;
            Some(seen.element.clone())
        }

        /// 面板上没有元素了（刚打开 / 关过再开）：清掉，下一次选中同一个元素也能再发。
        pub(super) fn clear(&mut self) {
            self.seen = None;
        }
    }

    fn signature(id: &InspectorElementId) -> String {
        format!("{}|{}", id.path.source_location, id.path.global_id)
    }

    fn element_from(id: &InspectorElementId) -> AppElement {
        let location = id.path.source_location;
        AppElement {
            location: short_location(location),
            code: source_line(location),
            ancestors: ancestors_of(&id.path.global_id),
        }
    }

    /// 选中了就把元素交给 `App`（写进输入框），然后把面板收起来。
    ///
    /// 收起走 `window.defer`：此刻正在画这个面板，同一帧里把它换掉会出事。
    fn send_to_chat(element: AppElement, window: &mut Window, cx: &mut Context<Inspector>) {
        let Some(root) = cx.try_global::<RootApp>().map(|root| root.0.clone()) else {
            return;
        };
        let _ = root.update(cx, |app, cx| app.queue_picked_app_element(element, cx));
        window.defer(cx, |window, cx| window.toggle_inspector(cx));
    }

    /// `Location` 里是编译期的绝对路径：只留 `src/` 之后那一段，跟界面稿一致。
    fn short_location(location: &'static std::panic::Location<'static>) -> String {
        format!("{}:{}", shown_file(location.file()), location.line())
    }

    pub(super) fn shown_file(file: &str) -> &str {
        for needle in ["/src/", "\\src\\"] {
            if let Some(index) = file.rfind(needle) {
                return &file[index + 1..];
            }
        }
        file
    }

    /// 那一行的源码。读不到（文件被挪走 / 构建时的路径对不上）就返回 `None`，
    /// 面板与输入框就只显示位置。
    fn source_line(location: &'static std::panic::Location<'static>) -> Option<String> {
        let text = std::fs::read_to_string(location.file()).ok()?;
        let line = usize::try_from(location.line()).ok()?.checked_sub(1)?;
        text.lines()
            .nth(line)
            .map(|line| line.trim().to_string())
            .filter(|line| !line.is_empty())
    }

    /// 祖先 id 链：`GlobalElementId` 显示出来是点分的路径，只留最近三层——再往上
    /// 是根视图与滚动容器，对定位没帮助，反而把面板撑爆。
    fn ancestors_of(global_id: &GlobalElementId) -> String {
        let full = global_id.to_string();
        let parts: Vec<&str> = full.split('.').filter(|p| !p.is_empty()).collect();
        let tail = if parts.len() > 3 {
            parts[parts.len() - 3..].join(".")
        } else {
            parts.join(".")
        };
        crate::chat::truncate_chars(&tail, 96)
    }

    /// 右侧那列「界面元素」面板：位置 / 代码 / 祖先三行，底下两个动作提示。
    fn panel(element: Option<&AppElement>) -> AnyElement {
        let body: AnyElement = match element {
            Some(element) => v_flex()
                .gap(px(7.))
                .p(px(9.))
                .rounded(px(9.))
                .border_1()
                .border_color(c(theme::LINE))
                .bg(c(theme::SURFACE_SOFT))
                .child(field(
                    "位置",
                    ui::mono(element.location.clone(), 10.5, theme::BRAND_600)
                        .font_weight(ui::ui_semibold())
                        .into_any_element(),
                ))
                .when_some(element.code.clone(), |this, code| {
                    this.child(field(
                        "代码",
                        ui::mono(code, 10.5, theme::INK_2).into_any_element(),
                    ))
                })
                .when(!element.ancestors.is_empty(), |this| {
                    this.child(field(
                        "祖先",
                        ui::mono(element.ancestors.clone(), 10.5, theme::INK_2)
                            .into_any_element(),
                    ))
                })
                .into_any_element(),
            None => ui::t(
                "把鼠标移到界面上的元素，点一下发给对话。",
                11.5,
                theme::INK_3,
            )
            .into_any_element(),
        };

        v_flex()
            .size_full()
            .bg(c(theme::SURFACE))
            .border_l_1()
            .border_color(c(theme::LINE))
            .font_family(theme::ui_font())
            .text_color(c(theme::INK))
            .child(
                h_flex()
                    .h(px(30.))
                    .px(px(10.))
                    .gap(px(7.))
                    .items_center()
                    .border_b_1()
                    .border_color(c(theme::LINE_SOFT))
                    .child(
                        ui::t("界面元素", 11.5, theme::INK).font_weight(ui::ui_semibold()),
                    )
                    .child(div().flex_1())
                    .child(ui::t("⌘⌥I", 10., theme::INK_4)),
            )
            .child(v_flex().flex_1().min_h_0().p(px(10.)).child(body))
            .child(
                h_flex()
                    .px(px(10.))
                    .py(px(7.))
                    .gap(px(8.))
                    .items_center()
                    .border_t_1()
                    .border_color(c(theme::LINE_SOFT))
                    .child(ui::t("滚轮换层级", 10., theme::INK_4))
                    .child(ui::t("点击发给对话", 10., theme::INK_4)),
            )
            .into_any_element()
    }

    /// 卡片里的一行：小标题 + 内容。
    fn field(label: &'static str, value: AnyElement) -> AnyElement {
        v_flex()
            .gap(px(2.))
            .child(ui::t(label, 10., theme::INK_4))
            .child(value)
            .into_any_element()
    }
}

use live::render;

#[cfg(test)]
mod tests {
    use super::live::{shown_file, PickState};
    use super::AppElement;

    #[test]
    fn the_note_keeps_the_location_the_source_line_and_the_ancestors() {
        let element = AppElement {
            location: "src/views/chat.rs:1284".to_string(),
            code: Some(".child(ui::icon_btn(\"chat-send\", IconName::ArrowUp))".to_string()),
            ancestors: "app-root.normal-shell.chat-composer".to_string(),
        };
        let note = element.note();
        assert!(note.starts_with("[界面元素] src/views/chat.rs:1284"), "{note}");
        assert!(note.contains("← app-root.normal-shell.chat-composer"), "{note}");
        assert!(note.contains("ui::icon_btn(\"chat-send\""), "{note}");
    }

    #[test]
    fn a_note_without_a_code_line_stays_one_line() {
        let element = AppElement {
            location: "src/ui/mod.rs:50".to_string(),
            code: None,
            ancestors: String::new(),
        };
        assert_eq!(element.note(), "[界面元素] src/ui/mod.rs:50");
    }

    #[test]
    fn a_build_path_is_shortened_to_the_source_tree() {
        assert_eq!(shown_file("/Users/peng/aiapp/src/views/chat.rs"), "src/views/chat.rs");
        assert_eq!(shown_file("C:\\work\\aiapp\\src\\views\\chat.rs"), "src\\views\\chat.rs");
        // 没有 `src/` 那一段就原样返回，不要凭空切掉文件名。
        assert_eq!(shown_file("examples/demo.rs"), "examples/demo.rs");
    }

    fn element(location: &str) -> AppElement {
        AppElement {
            location: location.to_string(),
            code: Some(".child(ui::icon_btn(\"chat-send\"))".to_string()),
            ancestors: "app-root.normal-shell.chat-composer".to_string(),
        }
    }

    #[test]
    fn hovering_then_clicking_sends_the_element_exactly_once() {
        let mut state = PickState::new();
        let pick = || element("src/views/chat.rs:1284");

        // 悬停：面板先显示出来，那一帧还在拾取，不能发。
        assert_eq!(state.show("sig", pick).location, "src/views/chat.rs:1284");
        assert!(state.take_sent(true).is_none());

        // 点下去：拾取结束，这一个发一次。
        let sent = state.take_sent(false).expect("点下去要发给对话");
        assert_eq!(sent.location, "src/views/chat.rs:1284");

        // 面板收起前的下一帧：同一个元素不再发第二遍。
        assert!(state.take_sent(false).is_none());
    }

    #[test]
    fn the_same_element_reuses_the_cached_source_line() {
        let mut state = PickState::new();
        let reads = std::cell::Cell::new(0);
        let pick = || {
            reads.set(reads.get() + 1);
            element("src/views/chat.rs:1284")
        };

        state.show("sig", pick);
        state.show("sig", pick);
        assert_eq!(reads.get(), 1, "同一元素不该重读源码");

        state.show("other", pick);
        assert_eq!(reads.get(), 2, "换了元素要重新读");
    }

    #[test]
    fn picking_the_same_element_again_sends_again() {
        let mut state = PickState::new();
        let pick = || element("src/views/chat.rs:1284");

        state.show("sig", pick);
        assert!(state.take_sent(false).is_some());

        // 面板关掉再开（这一帧没有元素）：同一个元素要能再发一次。
        state.clear();
        assert!(state.take_sent(false).is_none(), "没有元素时不能发");
        state.show("sig", pick);
        assert!(state.take_sent(false).is_some());
    }
}
