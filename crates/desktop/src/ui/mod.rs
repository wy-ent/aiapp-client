//! Shared visual primitives. The whole shell (normal mode, developer mode and
//! the preview window chrome) is painted natively with these helpers.
//!
//! 目录结构：
//! * 本文件：共享绘制原语（行 / 列容器、文本、按钮、图标等）
//! * [`theme`]：设计令牌（品牌色、明暗主题、组件主题）
//! * [`md`]：助手输出的轻量 markdown 渲染
//! * [`i18n`]：运行期中英文切换（`tr` 与 `trf!`）
//! * [`highlight`]：文件后缀 → 编辑器高亮语言
//! * [`split`]：可拖动分栏的宽度读取与保存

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
pub fn t(text: impl Into<SharedString>, size: f32, hex: u32) -> Div {
    div()
        .text_size(px(size))
        .line_height(relative(1.35))
        .text_color(c(hex))
        .child(text.into())
}

pub fn tb(
    text: impl Into<SharedString>,
    size: f32,
    hex: u32,
    weight: FontWeight,
) -> Div {
    t(text, size, hex).font_weight(weight)
}

/// Monospace text for code, paths and hashes.
pub fn mono(text: impl Into<SharedString>, size: f32, hex: u32) -> Div {
    div()
        .font_family(theme::mono_font())
        .text_size(px(size))
        .line_height(relative(1.45))
        .text_color(c(hex))
        .child(text.into())
}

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

/// An icon that turns clockwise, one full turn per [`SPIN_PERIOD_MS`].
///
/// The angle is read from the wall clock, so the icon advances every time the
/// window repaints, and `App::ensure_spin_ticker` keeps repaints coming while a
/// spinner is on screen. A `with_animation` element was tried first: it asks
/// for an animation frame, but the icon stayed frozen in the running app.
pub fn spinning_icon(name: IconName, size: f32, hex: u32) -> impl IntoElement {
    let turns = spin_turns(crate::chat::now_ms());
    icon(name, size, hex).transform(Transformation::rotate(percentage(turns)))
}

/// Rounded status pill.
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

pub fn pill_icon(name: IconName, icon_size: f32, hex: u32) -> Icon {
    icon(name, icon_size, hex)
}

pub fn dot(hex: u32) -> Div {
    div().size(px(6.)).rounded(px(999.)).bg(c(hex)).flex_shrink_0()
}

/// 1px horizontal divider.
pub fn hline(hex: u32) -> Div {
    div().h(px(1.)).w_full().bg(c(hex)).flex_shrink_0()
}

/// 1px vertical divider.
pub fn vline(hex: u32) -> Div {
    div().w(px(1.)).h_full().bg(c(hex)).flex_shrink_0()
}

/// The `a` brand mark.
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

pub fn btn_primary(id: &'static str, label: impl Into<SharedString>) -> Stateful<Div> {
    btn_base(id)
        .bg(c(theme::BRAND))
        .text_color(c(theme::SURFACE))
        .hover(|s| s.bg(c(theme::BRAND_600)))
        .child(label.into())
}

pub fn btn_dark(id: &'static str, label: impl Into<SharedString>) -> Stateful<Div> {
    btn_base(id)
        .bg(c(theme::INK))
        .text_color(c(theme::SURFACE))
        .hover(|s| s.bg(c(theme::INK_2)))
        .child(label.into())
}

pub fn btn_outline(id: &'static str, label: impl Into<SharedString>) -> Stateful<Div> {
    btn_base(id)
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .text_color(c(theme::INK_2))
        .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
        .child(label.into())
}

pub fn btn_ghost(id: &'static str, label: impl Into<SharedString>) -> Stateful<Div> {
    btn_base(id)
        .text_color(c(theme::INK_3))
        .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
        .child(label.into())
}

pub fn btn_soft(id: &'static str, label: impl Into<SharedString>) -> Stateful<Div> {
    btn_base(id)
        .bg(c(theme::BRAND_50))
        .text_color(c(theme::BRAND_600))
        .hover(|s| s.bg(c(0xDBEAFE)))
        .child(label.into())
}

/// Small square icon button (28×28 minimum hit target).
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
pub fn card() -> Div {
    div()
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .rounded(px(12.))
}

/// Small label above a section.
pub fn eyebrow(text: impl Into<SharedString>, hex: u32) -> Div {
    div()
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .line_height(relative(1.2))
        .text_color(c(hex))
        .child(text.into())
}

/// Wrapper for a single-line Input field.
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

#[cfg(test)]
mod tests {
    // No `use super::*` here: the parent glob-imports `gpui_kit::*`, whose
    // `test` macro would shadow the built-in `#[test]` attribute.
    use super::{SPIN_PERIOD_MS, spin_turns};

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
