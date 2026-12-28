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

use crate::app::{Activity, App, DevTab};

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
        self.activity = Activity::Chat;
        cx.notify();
    }
}

mod live {
    use std::sync::Mutex;

    use crate::app::RootApp;
    use crate::ui::theme;
    use crate::ui::{self, c, h_flex, v_flex};

    use super::*;

    /// 上一次看过的元素：`(签名, 元素)`。渲染器每帧都会被叫到，签名没变就不必重读
    /// 源码文件、也不必再往对话里塞一次。
    static SEEN: Mutex<Option<(String, AppElement)>> = Mutex::new(None);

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

        let element = match active {
            Some(id) => {
                let (element, fresh) = cached_element(&signature(&id), &id);
                if fresh && !picking {
                    send_to_chat(element.clone(), window, cx);
                }
                Some(element)
            }
            None => {
                // 面板刚打开 / 关过再开：下一次选中同一个元素也要能再发一次。
                *SEEN.lock().unwrap() = None;
                None
            }
        };

        panel(element.as_ref()).into_any_element()
    }

    /// 这次渲染要不要重新读一遍源码：签名 = `位置 + 祖先链`。
    fn cached_element(signature: &str, id: &InspectorElementId) -> (AppElement, bool) {
        let cached = {
            let seen = SEEN.lock().unwrap();
            seen.as_ref()
                .filter(|(sig, _)| sig == signature)
                .map(|(_, element)| element.clone())
        };
        if let Some(element) = cached {
            return (element, false);
        }
        let element = element_from(id);
        *SEEN.lock().unwrap() = Some((signature.to_string(), element.clone()));
        (element, true)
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
    use super::live::shown_file;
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
}
