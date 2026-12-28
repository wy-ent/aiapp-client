//! 顶栏右上角的「外观」按钮与下拉菜单（浅色 / 深色 / 深蓝色 / 护眼绿 / 跟随系统）。
//!
//! 普通模式与代码页共用这一套组件与同一份状态（`app.theme_menu_open`），按钮放在
//! 两个顶栏的右上角，任何页面都能直接切；菜单只在 `app::shell::render` 里画一份，
//! 浮在整个外壳之上（同运行面板）。
//!
//! 菜单里鼠标停在哪一行，界面就先按那个样式显示（`App::preview_theme`，不写盘）；
//! 鼠标移开或收起菜单就回退到已保存的外观，只有点下去才保存。

use gpui_kit::assets::IconName;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::{App, Screen};
use crate::core::prefs::ThemeMode;
use crate::ui::theme;
use crate::ui::{self, c};

/// 菜单宽度（设计稿 214px：色板 + 四字标签 + 勾都在一行里）。
const MENU_W: f32 = 214.;
/// 色板小方块的尺寸（26×18：三条横纹）。
const SWATCH_W: f32 = 26.;
const SWATCH_H: f32 = 18.;

fn tr(zh: &'static str, en: &'static str) -> &'static str {
    crate::ui::i18n::tr(zh, en)
}

// -------------------------------------------------------------------------
// 顶栏入口
// -------------------------------------------------------------------------

/// 外观按钮的图标：按用户选定的外观换一个（浅色太阳 / 深色月亮 / 深蓝色星月 /
/// 护眼绿叶子 / 跟随系统日月）。
fn mode_icon(mode: ThemeMode) -> IconName {
    match mode {
        ThemeMode::Light => IconName::Sun,
        ThemeMode::Dark => IconName::Moon,
        ThemeMode::DeepBlue => IconName::MoonStar,
        ThemeMode::Green => IconName::Leaf,
        ThemeMode::System => IconName::SunMoon,
    }
}

/// 顶栏右上角的外观按钮：只放一个图标（按正在显示的外观换：太阳 / 月亮 / 星月 /
/// 叶子 / 日月），不写字，省出来的宽度留给顶栏其它控件。
pub fn top_button(app: &App, cx: &mut Context<App>) -> AnyElement {
    let open = app.theme_menu_open;
    // 菜单开着时鼠标停的那一行就是正在显示的外观，图标跟着它变。
    let mode = app.shown_theme();
    let glyph = if open { theme::BRAND_600 } else { theme::INK_3 };
    h_flex()
        .id("top-theme")
        .size(px(26.))
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .rounded(px(7.))
        .cursor_pointer()
        .border_1()
        .border_color(c(if open { theme::BRAND_600 } else { theme::LINE }))
        .bg(c(if open {
            theme::BRAND_50
        } else {
            theme::SURFACE_SOFT
        }))
        .when(!open, |s| s.hover(|h| h.bg(c(theme::SURFACE))))
        .child(ui::icon(mode_icon(mode), 14., glyph))
        .on_click(cx.listener(|this, _, window, cx| this.theme_menu_toggle(window, cx)))
        .into_any_element()
}

// -------------------------------------------------------------------------
// 下拉菜单
// -------------------------------------------------------------------------

/// 菜单 + 点外部关闭的遮罩，两件都由 `app::shell::render` 挂到外壳上。
pub fn overlay(
    app: &App,
    _window: &mut Window,
    cx: &mut Context<App>,
) -> (AnyElement, AnyElement) {
    let backdrop = div()
        .id("theme-menu-backdrop")
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .occlude()
        .on_click(cx.listener(|this, _, window, cx| this.close_theme_menu(window, cx)))
        .into_any_element();

    // 锚在顶栏下方、贴右：普通模式顶栏 52px、代码页顶栏 46px（与设计稿一致）。
    let (top, right) = match app.screen {
        Screen::Normal => (58., 18.),
        _ => (52., 12.),
    };
    let current = app.shown_theme();
    let mut panel = v_flex()
        .id("theme-menu")
        .absolute()
        .top(px(top))
        .right(px(right))
        .w(px(MENU_W))
        .p(px(6.))
        .rounded(px(12.))
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .shadow_md()
        .gap(px(2.))
        .occlude()
        .child(
            div().px(px(8.)).pt(px(4.)).pb(px(6.)).child(ui::t(
                tr("外观", "Appearance"),
                11.,
                theme::INK_4,
            )),
        );
    for (index, mode) in ThemeMode::ALL.into_iter().enumerate() {
        panel = panel.child(row(("theme-menu-row", index), mode, current == mode, cx));
    }
    (backdrop, panel.into_any_element())
}

/// 一行外观选项：色板 + 名字（正在显示的那一项打勾、铺品牌淡底）。
///
/// 鼠标停上来就即时预览那个样式（不写盘），移开就回退；点下去才保存。
fn row(
    id: (&'static str, usize),
    mode: ThemeMode,
    active: bool,
    cx: &mut Context<App>,
) -> Stateful<Div> {
    h_flex()
        .id(id)
        .h(px(34.))
        .px(px(8.))
        .gap(px(9.))
        .items_center()
        .flex_shrink_0()
        .rounded(px(8.))
        .cursor_pointer()
        .text_size(px(12.5))
        .line_height(relative(1.))
        .text_color(c(if active {
            theme::BRAND_600
        } else {
            theme::INK_2
        }))
        .when(active, |s| {
            s.bg(c(theme::BRAND_50)).font_weight(ui::ui_medium())
        })
        .when(!active, |s| s.hover(|h| h.bg(c(theme::SURFACE_SOFT))))
        .child(swatch(mode))
        .child(div().flex_1().min_w_0().child(mode.label()))
        .when(active, |s| {
            s.child(ui::icon(IconName::Check, 12., theme::BRAND_600))
        })
        .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
            if *hovered {
                this.preview_theme(mode, window, cx);
            } else if this.theme_preview == Some(mode) {
                // 只有「还停在这一行的预览上」才回退：从 A 行挪到 B 行时两行的
                // 进出事件顺序不定，先到的 B 行预览不该被 A 行的离开撤掉。
                this.revert_theme_preview(window, cx);
            }
        }))
        .on_click(cx.listener(move |this, _, window, cx| {
            // 选完就收起菜单（点下去才保存，收菜单本身不再回退）。
            this.theme_menu_open = false;
            this.set_theme(mode, window, cx);
            cx.notify();
        }))
}

/// 外观的色板预览：画布 / 卡片 / 品牌色三条横纹（护眼绿的品牌色是绿）；「跟随系统」
/// 画成左浅右深两半。
fn swatch(mode: ThemeMode) -> AnyElement {
    let frame = div()
        .w(px(SWATCH_W))
        .h(px(SWATCH_H))
        .flex_shrink_0()
        .rounded(px(5.))
        .overflow_hidden()
        .border_1()
        .border_color(c(theme::LINE));

    if mode.follows_system() {
        // 左半浅色、右半深色，各带一个品牌点。
        let half = |canvas: u32, brand: u32| {
            div()
                .flex_1()
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgb(canvas))
                .child(div().size(px(6.)).rounded(px(999.)).bg(rgb(brand)))
        };
        let [light_canvas, _, light_brand] = theme::preview_colors(ThemeMode::Light);
        let [dark_canvas, _, dark_brand] = theme::preview_colors(ThemeMode::Dark);
        return frame
            .flex()
            .child(half(light_canvas, light_brand))
            .child(half(dark_canvas, dark_brand))
            .into_any_element();
    }

    // 三色直接用那套配色的原始色值（不走 `color()`，否则会按当前主题再解析一次）。
    let [canvas, surface, brand] = theme::preview_colors(mode);
    let mut stripes = v_flex().w_full().h_full();
    for hex in [canvas, surface, brand] {
        stripes = stripes.child(div().flex_1().w_full().bg(rgb(hex)));
    }
    frame.child(stripes).into_any_element()
}
