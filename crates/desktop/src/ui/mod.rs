//! Shared visual primitives. The whole shell (normal mode, developer mode and
//! the preview window chrome) is painted natively with these helpers.
//!
//! 目录结构：
//! * 本文件：共享绘制原语（行 / 列容器、文本、按钮、图标等）
//! * [`theme`]：设计令牌（品牌色、明暗主题、组件主题）
//! * [`md`]：助手输出的轻量 markdown 渲染
//! * [`i18n`]：运行期中英文切换（`tr` 与 `trf!`）
//! * [`highlight`]：文件后缀 → 编辑器高亮语言
//! * [`file_icon`]：文件名 → 文件树里的图标与类型色
//! * [`split`]：可拖动分栏的宽度读取与保存

pub mod app_icon;
pub mod file_icon;
pub mod highlight;
pub mod i18n;
pub mod md;
pub mod split;
pub mod theme;

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, Textarea};
use gpui_kit::component::Icon;
use gpui_kit::component::Sizable;
use gpui_kit::prelude::*;
use gpui_kit::*;

pub use gpui_kit::component::{h_flex, v_flex};

use self::theme::color;

pub fn c(hex: u32) -> Hsla {
    color(hex)
}

/// 对话字号（px）：对话正文（markdown 块、用户气泡、思考面板、输入框）按它排。
/// 与主题、界面语言一样是进程级状态，启动时和设置里改动时从
/// `prefs.chat_font_size` 写入，渲染时直接读——不必沿调用链层层传参。
static CHAT_FONT_SIZE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(
    f32::to_bits(crate::core::prefs::CHAT_FONT_SIZE_DEFAULT),
);

/// 写入对话字号（钳回可选区间，非数字落回默认值，见
/// [`crate::core::prefs::clamp_chat_font_size`]）。
pub fn set_chat_font_size(size: f32) {
    CHAT_FONT_SIZE.store(
        f32::to_bits(crate::core::prefs::clamp_chat_font_size(size)),
        std::sync::atomic::Ordering::Relaxed,
    );
}

/// 当前生效的对话字号（px）。
pub fn chat_font_size() -> f32 {
    f32::from_bits(CHAT_FONT_SIZE.load(std::sync::atomic::Ordering::Relaxed))
}

/// 对话正文里一档写死的字号（以默认的 12px 为基准，例如标题 16、思考正文 11）
/// 按当前对话字号缩放后的值：改字号时正文各档字号一起比例变化，层级关系不变。
pub fn chat_text_size(size: f32) -> f32 {
    size / crate::core::prefs::CHAT_FONT_SIZE_DEFAULT * chat_font_size()
}

pub fn ui_regular() -> FontWeight {
    FontWeight::NORMAL
}

pub fn ui_medium() -> FontWeight {
    FontWeight::MEDIUM
}

pub fn ui_semibold() -> FontWeight {
    FontWeight::SEMIBOLD
}

pub fn ui_bold() -> FontWeight {
    FontWeight::BOLD
}

/// Plain text with explicit size and ink.
#[track_caller]
pub fn t(text: impl Into<SharedString>, size: f32, hex: u32) -> Div {
    div()
        .text_size(px(size))
        .line_height(relative(1.35))
        .text_color(c(hex))
        .child(text.into())
}

#[track_caller]
pub fn tb(
    text: impl Into<SharedString>,
    size: f32,
    hex: u32,
    weight: FontWeight,
) -> Div {
    t(text, size, hex).font_weight(weight)
}

/// Monospace text for code, paths and hashes.
#[track_caller]
pub fn mono(text: impl Into<SharedString>, size: f32, hex: u32) -> Div {
    div()
        .font_family(theme::mono_font())
        .text_size(px(size))
        .line_height(relative(1.45))
        .text_color(c(hex))
        .child(text.into())
}

#[track_caller]
pub fn icon(name: IconName, size: f32, hex: u32) -> Icon {
    Icon::new(name)
        .with_size(px(size))
        .text_color(c(hex))
}

/// How long one full turn of a spinner takes.
pub const SPIN_PERIOD_MS: u64 = 1000;

/// Where a spinner is in its turn at `now_ms`, as a fraction of one full turn.
pub fn spin_turns(now_ms: u64) -> f32 {
    (now_ms % SPIN_PERIOD_MS) as f32 / SPIN_PERIOD_MS as f32
}

/// 转圈图标两帧之间的间隔：约 60fps。一圈 [`SPIN_PERIOD_MS`]，一帧转 6°。
pub const SPIN_FRAME_MS: u64 = 16;

/// 一个自己会转的转圈图标。
///
/// 它自成一个视图实体，只在「自己」这一小块上重绘换角度：整棵界面（对话列表、
/// 长对话、卡片）不跟着重画。之前是 App 每 100ms `cx.notify()` 一次整窗口重绘，
/// 一圈只有 10 帧，再叠上重绘本身的耗时变成十几帧跳一下，看着就是卡顿。
///
/// 重绘循环跟着实体走：图标不再画在界面上、实体被丢掉之后 `this.update` 会失败，
/// 循环自然退出，没有常驻定时器。
pub struct Spinner {
    name: IconName,
    size: f32,
    hex: u32,
    ticking: bool,
}

impl Spinner {
    /// 起重绘循环（只起一次）。
    fn ensure_tick(&mut self, cx: &mut Context<Self>) {
        if self.ticking {
            return;
        }
        self.ticking = true;
        cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(SPIN_FRAME_MS))
                .await;
            // 角度取自时钟，掉帧时也是按真实时间追上去，不会越转越慢。
            let alive = this.update(cx, |_, cx| cx.notify()).is_ok();
            if !alive {
                break;
            }
        })
        .detach();
    }
}

impl Render for Spinner {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_tick(cx);
        let turns = spin_turns(crate::chat::now_ms());
        icon(self.name, self.size, self.hex)
            .transform(Transformation::rotate(percentage(turns)))
    }
}

/// 转圈图标：顺时针转，一圈 [`SPIN_PERIOD_MS`]。调用方只需传进渲染用的 `cx`，
/// 怎么转由图标自己管（见 [`Spinner`]）。
#[track_caller]
pub fn spinning_icon<T: 'static>(
    cx: &mut Context<T>,
    name: IconName,
    size: f32,
    hex: u32,
) -> Entity<Spinner> {
    cx.new(|_| Spinner {
        name,
        size,
        hex,
        ticking: false,
    })
}

/// Rounded status pill.
#[track_caller]
pub fn pill(text: impl Into<SharedString>, bg: u32, fg: u32) -> Div {
    div()
        .h(px(20.))
        .px(px(8.))
        .rounded(px(999.))
        .bg(c(bg))
        .flex()
        .items_center()
        .gap(px(4.))
        .flex_shrink_0()
        .text_size(px(11.))
        .line_height(relative(1.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(c(fg))
        .child(text.into())
}

#[track_caller]
pub fn pill_icon(name: IconName, icon_size: f32, hex: u32) -> Icon {
    icon(name, icon_size, hex)
}

#[track_caller]
pub fn dot(hex: u32) -> Div {
    div().size(px(6.)).rounded(px(999.)).bg(c(hex)).flex_shrink_0()
}

/// 1px horizontal divider.
#[track_caller]
pub fn hline(hex: u32) -> Div {
    div().h(px(1.)).w_full().bg(c(hex)).flex_shrink_0()
}

/// 1px vertical divider.
#[track_caller]
pub fn vline(hex: u32) -> Div {
    div().w(px(1.)).h_full().bg(c(hex)).flex_shrink_0()
}

/// The `a` brand mark.
#[track_caller]
pub fn brand_mark(size: f32, bg: u32, fg: u32) -> Div {
    div()
        .size(px(size))
        .rounded(px(size * 0.28))
        .bg(c(bg))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .text_size(px(size * 0.62))
        .font_weight(FontWeight::BOLD)
        .line_height(relative(1.))
        .text_color(c(fg))
        .child("a")
}

/// Initial avatar circle (`陈`).
#[track_caller]
pub fn avatar(name: impl Into<SharedString>, size: f32, bg: u32, fg: u32) -> Div {
    div()
        .size(px(size))
        .rounded(px(999.))
        .bg(c(bg))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .text_size(px(size * 0.44))
        .font_weight(FontWeight::MEDIUM)
        .line_height(relative(1.))
        .text_color(c(fg))
        .child(name.into())
}

#[track_caller]
fn btn_base(id: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(30.))
        .px(px(12.))
        .rounded(px(7.))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .flex_shrink_0()
        .cursor_pointer()
        .text_size(px(12.))
        .line_height(relative(1.))
        .font_weight(FontWeight::MEDIUM)
}

#[track_caller]
pub fn btn_primary(id: &'static str, label: impl Into<SharedString>) -> Stateful<Div> {
    btn_base(id)
        .bg(c(theme::BRAND))
        .text_color(c(theme::SURFACE))
        .hover(|s| s.bg(c(theme::BRAND_600)))
        .child(label.into())
}

#[track_caller]
pub fn btn_dark(id: &'static str, label: impl Into<SharedString>) -> Stateful<Div> {
    btn_base(id)
        .bg(c(theme::INK))
        .text_color(c(theme::SURFACE))
        .hover(|s| s.bg(c(theme::INK_2)))
        .child(label.into())
}

#[track_caller]
pub fn btn_outline(id: &'static str, label: impl Into<SharedString>) -> Stateful<Div> {
    btn_base(id)
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .text_color(c(theme::INK_2))
        .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
        .child(label.into())
}

#[track_caller]
pub fn btn_ghost(id: &'static str, label: impl Into<SharedString>) -> Stateful<Div> {
    btn_base(id)
        .text_color(c(theme::INK_3))
        .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
        .child(label.into())
}

#[track_caller]
pub fn btn_soft(id: &'static str, label: impl Into<SharedString>) -> Stateful<Div> {
    btn_base(id)
        .bg(c(theme::BRAND_50))
        .text_color(c(theme::BRAND_600))
        .hover(|s| s.bg(c(0xDBEAFE)))
        .child(label.into())
}

/// Small square icon button (28×28 minimum hit target).
#[track_caller]
pub fn icon_btn(
    id: &'static str,
    name: IconName,
    hex: u32,
    hover_bg: u32,
) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(28.))
        .rounded(px(7.))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .cursor_pointer()
        .hover(|s| s.bg(c(hover_bg)))
        .child(icon(name, 14., hex))
}

/// Card container.
#[track_caller]
pub fn card() -> Div {
    div()
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .rounded(px(12.))
}

/// Small label above a section.
#[track_caller]
pub fn eyebrow(text: impl Into<SharedString>, hex: u32) -> Div {
    div()
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .line_height(relative(1.2))
        .text_color(c(hex))
        .child(text.into())
}

/// Wrapper for a single-line Input field.
#[track_caller]
pub fn field(
    state: &Entity<gpui_kit::component::input::InputState>,
    id: &'static str,
    height: f32,
    bg: u32,
    border: u32,
    fg: u32,
) -> Div {
    div()
        .h(px(height))
        .w_full()
        .rounded(px(7.))
        .bg(c(bg))
        .border_1()
        .border_color(c(border))
        .flex()
        .items_center()
        .overflow_hidden()
        .child(
            Input::new(state)
                .id(id)
                .appearance(false)
                .bordered(false)
                .h(px(height))
                .w_full()
                .px(px(9.))
                .text_size(px(12.))
                .text_color(c(fg)),
        )
}

/// Wrapper for a multi-line Textarea.
#[track_caller]
pub fn textarea_box(
    state: &Entity<gpui_kit::component::input::TextareaState>,
    _id: &'static str,
    height: f32,
    bg: u32,
    border: u32,
    fg: u32,
) -> Div {
    div()
        .h(px(height))
        .w_full()
        .rounded(px(8.))
        .bg(c(bg))
        .border_1()
        .border_color(c(border))
        .overflow_hidden()
        .child(
            Textarea::new(state)
                .appearance(false)
                .bordered(false)
                .h(px(height))
                .w_full()
                .p(px(9.))
                .text_size(px(12.))
                .text_color(c(fg)),
        )
}

/// 一个小开关（28×16）：开 = 主色底 + 靠右的圆点，关 = 线条色底 + 靠左的圆点。
///
/// 只画外观，点按由调用方自己挂在外面；设置里的「调试模式」与对话输入框上方的
/// 连接器开关共用这一枚。
#[track_caller]
pub fn switch(on: bool) -> Div {
    h_flex()
        .w(px(28.))
        .h(px(16.))
        .flex_shrink_0()
        .rounded(px(999.))
        .bg(c(if on { theme::BRAND } else { theme::LINE }))
        .items_center()
        .when(on, |s| s.justify_end())
        .when(!on, |s| s.justify_start())
        .child(
            div()
                .size(px(12.))
                .mx(px(2.))
                .rounded(px(999.))
                .bg(c(theme::SURFACE)),
        )
}

#[cfg(test)]
mod tests {
    // No `use super::*` here: the parent glob-imports `gpui_kit::*`, whose
    // `test` macro would shadow the built-in `#[test]` attribute.
    use super::{
        SPIN_FRAME_MS, SPIN_PERIOD_MS, chat_font_size, chat_text_size, set_chat_font_size,
        spin_turns,
    };
    use crate::core::prefs::{CHAT_FONT_SIZE_DEFAULT, CHAT_FONT_SIZE_MAX, CHAT_FONT_SIZE_MIN};

    #[test]
    fn chat_text_size_scales_the_body_sizes_with_the_setting() {
        // 默认字号下每一档字号就是原来写死的那个数（段落 12、标题 16、思考正文 11）。
        set_chat_font_size(CHAT_FONT_SIZE_DEFAULT);
        assert_eq!(chat_text_size(12.), 12.);
        assert_eq!(chat_text_size(16.), 16.);
        assert_eq!(chat_text_size(11.), 11.);
        // 调到 18px：各档字号按 18/12 一起放大，层级关系不变。
        set_chat_font_size(18.);
        assert_eq!(chat_font_size(), 18.);
        assert_eq!(chat_text_size(12.), 18.);
        assert_eq!(chat_text_size(16.), 24.);
        assert_eq!(chat_text_size(11.), 16.5);
        // 坏值不会算出 NaN 字号：越界钳回区间、NaN 落回默认值。
        set_chat_font_size(999.);
        assert_eq!(chat_font_size(), CHAT_FONT_SIZE_MAX);
        set_chat_font_size(1.);
        assert_eq!(chat_font_size(), CHAT_FONT_SIZE_MIN);
        set_chat_font_size(f32::NAN);
        assert_eq!(chat_font_size(), CHAT_FONT_SIZE_DEFAULT);
        // 用例之间共享同一份进程级状态，用完放回默认值。
        set_chat_font_size(CHAT_FONT_SIZE_DEFAULT);
    }

    #[test]
    fn a_turn_takes_enough_frames_to_look_smooth() {
        // 一圈至少 50 帧（20ms 一帧以内）：帧数太少时一圈只有几格角度，看着就是卡顿。
        assert!(SPIN_PERIOD_MS / SPIN_FRAME_MS >= 50);
    }

    #[test]
    fn spin_turns_advances_with_the_clock_within_one_turn() {
        assert_eq!(spin_turns(0), 0.0);
        assert!((spin_turns(SPIN_PERIOD_MS / 2) - 0.5).abs() < 1e-6);
        assert!((spin_turns(SPIN_PERIOD_MS / 4) - 0.25).abs() < 1e-6);
        // A full period later the turn starts over, so it never stops.
        assert_eq!(spin_turns(SPIN_PERIOD_MS), 0.0);
        assert!((spin_turns(SPIN_PERIOD_MS * 3 + SPIN_PERIOD_MS / 2) - 0.5).abs() < 1e-6);
        // Every value stays below one turn: `percentage` rejects 1.0.
        let turns: Vec<f32> = (0..SPIN_PERIOD_MS).map(spin_turns).collect();
        assert!(turns.iter().all(|t| (0.0..1.0).contains(t)));
        // Consecutive milliseconds give different angles: the arc really moves.
        assert!(turns.windows(2).all(|pair| pair[1] > pair[0]));
    }
}
