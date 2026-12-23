//! Top-left mode switcher: a titled dropdown (current mode + functional
//! description) shared by both modes. Normal and developer mode live inside the
//! same client window; switching only swaps the shell, workspace and data stay
//! in place.

use gpui_kit::assets::IconName;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::{App, Screen};
use crate::prefs::UiMode;
use crate::theme;
use crate::ui::{self, c};

fn toggle_menu(this: &mut App, cx: &mut Context<App>) {
    this.mode_menu_open = !this.mode_menu_open;
    this.avatar_menu_open = false;
    this.more_menu_open = false;
    cx.notify();
}

/// Light sidebar trigger for normal mode (top-left, with functional title).
pub fn normal_trigger(open: bool, cx: &mut Context<App>) -> Stateful<Div> {
    ui::h_flex()
        .id("mode-switcher")
        .w_full()
        .h(px(48.))
        .px(px(8.))
        .gap(px(9.))
        .items_center()
        .rounded(px(10.))
        .border_1()
        .border_color(c(if open { theme::BRAND } else { theme::LINE }))
        .bg(c(if open { theme::BRAND_50 } else { theme::SURFACE }))
        .cursor_pointer()
        .hover(move |s| {
            s.bg(c(if open { theme::BRAND_50 } else { theme::SURFACE_SOFT }))
        })
        .child(ui::brand_mark(30., theme::BRAND, theme::SURFACE))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(1.))
                .child(
                    ui::h_flex()
                        .gap(px(4.))
                        .items_center()
                        .child(ui::tb(crate::i18n::tr("普通模式", "Normal mode"), 13., theme::INK, ui::ui_semibold()))
                        .child(ui::icon(IconName::ChevronDown, 12., theme::INK_3)),
                )
                .child(ui::t(crate::i18n::tr("说一句话，做个应用", "Say a sentence, build an app"), 11., theme::INK_4)),
        )
        .on_click(cx.listener(|this, _, _, cx| toggle_menu(this, cx)))
}

/// Compact dark-rail trigger for developer mode (logo at the top-left corner).
pub fn rail_trigger(open: bool, cx: &mut Context<App>) -> Stateful<Div> {
    v_flex()
        .id("rail-mode-switcher")
        .w(px(52.))
        .py(px(6.))
        .rounded(px(9.))
        .gap(px(3.))
        .items_center()
        .justify_center()
        .cursor_pointer()
        .when(open, |s| s.bg(c(theme::RAIL_HOVER)))
        .when(!open, |s| s.hover(|h| h.bg(c(theme::RAIL_HOVER))))
        .child(ui::brand_mark(26., theme::BRAND_600, theme::SURFACE))
        .child(
            div()
                .text_size(px(9.5))
                .line_height(relative(1.1))
                .font_weight(ui::ui_medium())
                .text_color(c(theme::TERM_TEXT))
                .child(crate::i18n::tr("模式", "Mode")),
        )
        .on_click(cx.listener(|this, _, _, cx| toggle_menu(this, cx)))
}

/// Titled trigger in the developer top bar (leftmost element, with function
/// description).
pub fn dev_trigger(open: bool, cx: &mut Context<App>) -> Stateful<Div> {
    ui::h_flex()
        .id("mode-switcher")
        .h(px(36.))
        .px(px(8.))
        .gap(px(7.))
        .items_center()
        .flex_shrink_0()
        .rounded(px(9.))
        .border_1()
        .border_color(c(if open { theme::BRAND_600 } else { theme::LINE }))
        .bg(c(if open { theme::BRAND_50 } else { theme::SURFACE_SOFT }))
        .cursor_pointer()
        .hover(move |s| {
            s.bg(c(if open { theme::BRAND_50 } else { 0xEFF6FF }))
        })
        .child(ui::icon(IconName::Code, 14., theme::BRAND_600))
        .child(
            v_flex()
                .gap(px(1.))
                .child(
                    ui::h_flex()
                        .gap(px(4.))
                        .items_center()
                        .child(ui::tb(crate::i18n::tr("开发者模式", "Developer mode"), 12.5, theme::INK, ui::ui_semibold()))
                        .child(ui::icon(IconName::ChevronDown, 11., theme::INK_3)),
                )
                .child(ui::t(crate::i18n::tr("代码 · Git · 远程 Linux", "Code · Git · Remote Linux"), 10.5, theme::INK_3)),
        )
        .on_click(cx.listener(|this, _, _, cx| toggle_menu(this, cx)))
}

/// Full-screen backdrop + mode menu card, rendered at the app root so it floats
/// above either shell.
pub fn overlay(app: &App, cx: &mut Context<App>) -> (AnyElement, AnyElement) {
    let (left, top, width) = match app.screen {
        Screen::Developer => (72., 50., 280.),
        _ => (12., 66., 228.),
    };
    let normal_active = app.screen == Screen::Normal;
    let dev_active = app.screen == Screen::Developer;

    let backdrop = div()
        .id("mode-menu-backdrop")
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .occlude()
        .on_click(cx.listener(|this, _, _, cx| {
            this.mode_menu_open = false;
            cx.notify();
        }))
        .into_any_element();

    let option = |id: &'static str,
                  icon: IconName,
                  icon_bg: u32,
                  icon_fg: u32,
                  title: &'static str,
                  desc: &'static str,
                  active: bool,
                  cx: &mut Context<App>,
                  action: Box<dyn Fn(&mut App, &mut Window, &mut Context<App>)>| {
        ui::h_flex()
            .id(id)
            .w_full()
            .h(px(52.))
            .px(px(8.))
            .gap(px(9.))
            .items_center()
            .rounded(px(9.))
            .cursor_pointer()
            .when(active, |s| s.bg(c(theme::BRAND_50)))
            .when(!active, |s| s.hover(|h| h.bg(c(theme::SURFACE_SOFT))))
            .child(
                div()
                    .size(px(30.))
                    .rounded(px(8.))
                    .bg(c(icon_bg))
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .child(ui::icon(icon, 15., icon_fg)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    .child(ui::tb(
                        title,
                        12.5,
                        if active { theme::BRAND_600 } else { theme::INK },
                        ui::ui_semibold(),
                    ))
                    .child(ui::t(desc, 11., theme::INK_3)),
            )
            .when(active, |s| {
                s.child(ui::icon(IconName::Check, 14., theme::BRAND_600))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.mode_menu_open = false;
                action(this, window, cx);
                cx.notify();
            }))
    };

    let menu = v_flex()
        .id("mode-menu")
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(width))
        .p(px(6.))
        .rounded(px(12.))
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .shadow_md()
        .gap(px(2.))
        .occlude()
        .child(
            v_flex()
                .px(px(8.))
                .pt(px(4.))
                .pb(px(6.))
                .gap(px(1.))
                .child(ui::eyebrow(crate::i18n::tr("切换模式", "Switch mode"), theme::INK_4))
                .child(ui::t(crate::i18n::tr("同一个客户端 · 本地数据共享", "One client · shared local data"), 11., theme::INK_4)),
        )
        .child(ui::hline(theme::LINE_SOFT))
        .child(option(
            "mode-menu-normal",
            IconName::LayoutDashboard,
            theme::BRAND_50,
            theme::BRAND_600,
            crate::i18n::tr("普通模式", "Normal mode"),
            crate::i18n::tr("说一句话，做个应用", "Say a sentence, build an app"),
            normal_active,
            cx,
            Box::new(|this, window, cx| {
                this.set_mode(UiMode::Normal, window, cx);
            }),
        ))
        .child(option(
            "mode-menu-developer",
            IconName::Code,
            theme::RAIL,
            theme::SURFACE,
            crate::i18n::tr("开发者模式", "Developer mode"),
            crate::i18n::tr("代码 · Git · 远程 Linux", "Code · Git · Remote Linux"),
            dev_active,
            cx,
            Box::new(|this, window, cx| {
                this.set_mode(UiMode::Developer, window, cx);
            }),
        ))
        .into_any_element();

    (backdrop, menu)
}
