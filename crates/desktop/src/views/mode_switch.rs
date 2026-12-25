//! 代码页左上角的 SOLO / IDE 两段开关，以及切换模式 / 页面时的过渡遮罩。
//!
//! 开关停在哪一段由 `prefs.code_view` 决定（见 `core::prefs::CodeView`）：SOLO 是
//! 聊天列表 + 对话界面，IDE 是文件树 / 代码编辑 / 对话三栏。点另一段立即切过去
//! 并写回 prefs，同时种一次过渡遮罩（[`crate::app::App::set_code_view`]）。
//!
//! 过渡遮罩是一张居中的模式徽标卡（图标 + 模式名 + 副标题 + 进度条），
//! [`crate::app::App::VIEW_TRANSITION_MS`] 毫秒内播完淡出；它浮在整个外壳之上，
//! 由 `app/shell.rs` 的根节点挂上去。

use gpui_kit::assets::IconName;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::App;
use crate::core::prefs::CodeView;
use crate::ui::theme;
use crate::ui::{self, c};

/// 代码页左上角的 SOLO / IDE 两段开关：图标 + 文字，选中段是浮起来的那块。
pub fn code_toggle(view: CodeView, cx: &mut Context<App>) -> AnyElement {
    ui::h_flex()
        .id("code-view-toggle")
        .w_full()
        .h(px(36.))
        .p(px(3.))
        .items_center()
        .rounded(px(12.))
        .bg(c(theme::SURFACE_SOFT))
        .border_1()
        .border_color(c(theme::LINE))
        .child(segment("code-view-solo", IconName::MessageSquare, CodeView::Solo, view, cx))
        .child(segment("code-view-ide", IconName::Code, CodeView::Ide, view, cx))
        .into_any_element()
}

/// 开关的一段：图标放在小方块里（选中是品牌色底），文字加粗；`active` 时整段
/// 是一块浮起的底色块。
fn segment(
    id: &'static str,
    icon: IconName,
    target: CodeView,
    current: CodeView,
    cx: &mut Context<App>,
) -> Stateful<Div> {
    let active = current == target;
    let chip = div()
        .size(px(20.))
        .rounded(px(6.))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .when(active, |s| s.bg(c(theme::BRAND_50)))
        .child(ui::icon(
            icon,
            13.,
            if active {
                theme::BRAND_600
            } else {
                theme::INK_4
            },
        ));
    ui::h_flex()
        .id(id)
        .flex_1()
        .min_w_0()
        .h_full()
        .gap(px(6.))
        .items_center()
        .justify_center()
        .rounded(px(9.))
        .cursor_pointer()
        .when(active, |s| {
            s.bg(c(theme::SURFACE))
                .border_1()
                .border_color(c(theme::LINE))
        })
        .when(!active, |s| s.hover(|h| h.bg(c(theme::SURFACE))))
        .child(chip)
        .child(
            div()
                .text_size(px(12.5))
                .line_height(relative(1.))
                .font_weight(if active {
                    ui::ui_semibold()
                } else {
                    ui::ui_medium()
                })
                .text_color(c(if active { theme::INK } else { theme::INK_3 }))
                .child(target.label()),
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            this.set_code_view(target, window, cx);
        }))
}

/// 切换模式 / 页面时的过渡遮罩：铺满窗口的薄纱 + 居中的模式徽标卡。
/// `progress`（0..=1）来自 [`App::view_transition_progress`]：前 55% 全显，
/// 之后淡出。
pub fn transition_overlay(
    icon: IconName,
    title: String,
    detail: String,
    progress: f32,
) -> AnyElement {
    let fade = if progress < 0.55 {
        1.0
    } else {
        ((1.0 - progress) / 0.45).clamp(0.0, 1.0)
    };
    let bar_w = (140. * progress.max(0.06)).min(140.);

    div()
        .id("view-transition")
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .bg(c(theme::CANVAS))
                .opacity(fade * 0.86),
        )
        .child(
            ui::h_flex()
                .relative()
                .gap(px(14.))
                .items_center()
                .pl(px(18.))
                .pr(px(26.))
                .pt(px(18.))
                .pb(px(22.))
                .rounded(px(18.))
                .bg(c(theme::SURFACE))
                .border_1()
                .border_color(c(theme::LINE))
                .opacity(fade)
                .child(
                    div()
                        .size(px(52.))
                        .rounded(px(14.))
                        .bg(c(theme::BRAND))
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .child(ui::icon(icon, 24., theme::SURFACE)),
                )
                .child(
                    ui::v_flex()
                        .gap(px(3.))
                        .child(ui::tb(title, 17., theme::INK, ui::ui_semibold()))
                        .child(ui::t(detail, 11.5, theme::INK_3)),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(18.))
                        .right(px(18.))
                        .bottom(px(9.))
                        .h(px(2.))
                        .rounded(px(2.))
                        .bg(c(theme::LINE_SOFT))
                        .child(
                            div()
                                .h(px(2.))
                                .w(px(bar_w))
                                .rounded(px(2.))
                                .bg(c(theme::BRAND)),
                        ),
                ),
        )
        .into_any_element()
}
