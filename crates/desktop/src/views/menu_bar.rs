//! 非 macOS 平台的窗口内菜单栏（Windows / Linux）。
//!
//! macOS 有系统顶部菜单栏（`app::menu::build_menus` + `cx.set_menus`）；Windows / Linux
//! 没有，所以这里在窗口顶部画一条 26px 的菜单行：左侧「文件」「视图」「帮助」，点一下
//! 在按钮下方弹出系统原生菜单（`NativeMenu`：Windows 是 Win32 菜单，Linux 走 GPUI
//! 兜底绘制）。菜单内容与 macOS 完全同一份（[`MenuKind::build`]）。
#![cfg(not(target_os = "macos"))]

use gpui_kit::component::native_menu::NativeMenu;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::{App, MenuKind, MenuSnapshot};
use crate::ui::theme;
use crate::ui::{self, c};

/// 菜单行高度（比代码页顶栏 46 矮一档，像一条系统菜单条）。
const BAR_H: f32 = 26.;

/// 窗口顶部那条菜单行。
pub fn bar(_app: &App, cx: &mut Context<App>) -> AnyElement {
    let mut row = ui::h_flex()
        .id("app-menu-bar")
        .h(px(BAR_H))
        .w_full()
        .flex_shrink_0()
        .gap(px(2.))
        .px(px(6.))
        .items_center()
        .bg(c(theme::SURFACE_SOFT))
        .border_b_1()
        .border_color(c(theme::LINE));
    for kind in [MenuKind::File, MenuKind::View, MenuKind::Help] {
        row = row.child(menu_entry(kind, cx));
    }
    row.into_any_element()
}

/// 菜单行上的一个按钮：点下去在鼠标位置弹出这一列的原生菜单。
fn menu_entry(kind: MenuKind, cx: &mut Context<App>) -> AnyElement {
    div()
        .id(("app-menu-entry", kind as usize))
        .h(px(20.))
        .px(px(8.))
        .flex()
        .items_center()
        .rounded(px(5.))
        .cursor_pointer()
        .text_size(px(12.))
        .text_color(c(theme::INK_2))
        .hover(|s| s.bg(c(theme::SURFACE)))
        .child(kind.label())
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                // 菜单内容照当前状态现建一份（最近打开 / 外观打勾都是最新的）。
                let menu = kind.build(&MenuSnapshot::of(this));
                NativeMenu::from(menu).show(event.position, window, cx);
            }),
        )
        .into_any_element()
}
