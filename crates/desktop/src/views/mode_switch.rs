//! 切换模式（AI 页 ↔ 代码页）时的过渡动画。
//!
//! 一次切换分两段走（分界是 [`SWAP_AT`]，总时长
//! [`crate::app::App::VIEW_TRANSITION_MS`]）：
//!
//! 1. 旧页面退场：内容淡出、略微上移（[`content_style`]），中间那张模式徽标卡从
//!    下方带过冲弹上来；
//! 2. 走到 `SWAP_AT` 时落定切换（换屏幕由 [`crate::app::App::flush_view_transition`]
//!    做），之后新页面淡入、上浮归位，光带扫过去把两段接起来，徽标卡淡出。
//!
//! 它浮在整个外壳之上，由 `app/shell.rs` 的根节点挂上去。
//!
//! 代码页以前的 SOLO / IDE 两段开关已经去掉：代码页固定是文件树 + 代码编辑 + 右侧
//! 对话列，只剩 AI 页与代码页两个模式。

use gpui_kit::assets::IconName;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::ui::theme;
use crate::ui::{self, c};

/// 旧页面退场占总时长的比例：走到这里就落定切换，剩下的时间是新页面进场。
pub const SWAP_AT: f32 = 0.45;

/// 内容层的动画样式：`(透明度, 竖直位移)`。
///
/// `swapped == false` 是旧页面在退场（前 `SWAP_AT` 段）：按缓入走，让人看清了它才
/// 消失；`true` 是新页面在进场（剩下的时间）：前 60% 亮齐，位移用缓出落位。
pub fn content_style(progress: f32, swapped: bool) -> (f32, f32) {
    let p = progress.clamp(0., 1.);
    if !swapped {
        let e = (p / SWAP_AT).clamp(0., 1.).powi(2);
        (1. - e, -10. * e)
    } else {
        let u = ((p - SWAP_AT) / (1. - SWAP_AT)).clamp(0., 1.);
        let fade = ease_out_cubic((u / 0.6).min(1.));
        (fade, 14. * (1. - ease_out_cubic(u)))
    }
}

/// 缓出（cubic）：起步快、落位稳。
fn ease_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    1. - (1. - t).powi(3)
}

/// 缓出 + 轻微过冲：进场时「弹」一下再落位。
fn ease_out_back(t: f32) -> f32 {
    let t = t.clamp(0., 1.);
    const C1: f32 = 1.70158;
    const C3: f32 = C1 + 1.;
    1. + C3 * (t - 1.).powi(3) + C1 * (t - 1.).powi(2)
}

/// 切换模式时的过渡层：一整组由进度 `progress`（0..=1）驱动的分层动画。
///
/// - 薄纱（`veil`）：在落定切换那一刻最厚，把新旧两页的互换藏起来，随后淡掉；
/// - 光带（`band`）：一条柔边主色光带横扫过去，`reverse` 时反向（切回 AI 页）；
/// - 顶部泛光（`glow`）：换页那一刻在顶部亮一下；
/// - 徽标卡：退场时从下方 26px 带过冲弹上来，图标块同时从 40 撑到 52，进场时淡出。
///
/// `width` 是窗口宽度：光带的位置按它算，才能从左边缘外扫到右边缘外。
pub fn transition_overlay(
    icon: IconName,
    title: String,
    detail: String,
    progress: f32,
    reverse: bool,
    width: f32,
) -> AnyElement {
    let p = progress.clamp(0., 1.);

    // 薄纱：落定切换那一刻（`SWAP_AT`）最厚，前后各 30% 的进度里淡入 / 淡完。
    let veil = 0.82 * (1. - ((p - SWAP_AT).abs() / 0.30).min(1.));

    // 光带：18% 起步、92% 走完；两端淡、中间最亮。
    let sweep_t = ease_out_cubic(((p - 0.18) / 0.74).clamp(0., 1.));
    let band_w = (width * 0.34).max(260.);
    let travel = width + band_w * 1.4;
    let band_x = if reverse {
        width + band_w * 0.4 - travel * sweep_t
    } else {
        -band_w * 0.4 + travel * sweep_t
    };
    let band_alpha = 0.16 * (1. - (2. * sweep_t - 1.).abs()).max(0.);

    // 顶部泛光：换页那一刻亮一下再退掉。
    let glow = 0.12 * (1. - ((p - SWAP_AT).abs() / 0.40).min(1.));

    // 徽标卡：退场时 10% 起弹上来（带过冲），进场后 68% 起淡出。
    let pop = ease_out_back(((p - 0.10) / 0.32).clamp(0., 1.));
    let card_alpha = (p / 0.12).min(1.) * (1. - ((p - 0.68) / 0.30).clamp(0., 1.));
    let dy = 26. * (1. - pop);
    let chip = 40. + 12. * pop;
    let bar_w = (150. * (0.06 + 0.94 * ease_out_cubic(p))).min(150.);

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
        // 薄纱：铺满整窗，把落定那一刻的界面互换盖住。
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .bg(c(theme::CANVAS))
                .opacity(veil),
        )
        // 顶部泛光：一条浅主色，越往下越淡（叠两条，上面那条更亮）。
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .w_full()
                .h(px(150.))
                .bg(c(theme::BRAND))
                .opacity(glow * 0.55),
        )
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .w_full()
                .h(px(56.))
                .bg(c(theme::BRAND))
                .opacity(glow),
        )
        // 光带：三层叠出软边（外宽内亮）。
        .child(
            div()
                .absolute()
                .top_0()
                .left(px(band_x))
                .w(px(band_w))
                .h_full()
                .bg(c(theme::BRAND))
                .opacity(band_alpha * 0.45),
        )
        .child(
            div()
                .absolute()
                .top_0()
                .left(px(band_x + band_w * 0.2))
                .w(px(band_w * 0.6))
                .h_full()
                .bg(c(theme::BRAND))
                .opacity(band_alpha * 0.7),
        )
        .child(
            div()
                .absolute()
                .top_0()
                .left(px(band_x + band_w * 0.42))
                .w(px(band_w * 0.16))
                .h_full()
                .bg(c(theme::BRAND))
                .opacity(band_alpha),
        )
        // 徽标卡：滑上来 + 图标块撑大，底部一条进度条。
        .child(
            ui::h_flex()
                .relative()
                .mt(px(dy))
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
                .shadow_lg()
                .opacity(card_alpha)
                .child(
                    div()
                        .size(px(chip))
                        .rounded(px(chip * 0.27))
                        .bg(c(theme::BRAND))
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .child(ui::icon(icon, chip * 0.44, theme::SURFACE)),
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

#[cfg(test)]
mod tests {
    use super::{content_style, SWAP_AT};

    #[test]
    fn content_fades_out_before_the_swap_and_in_after_it() {
        // 退场：一开始完全不透明，走到落定点时刚好淡到看不见（那次界面互换就藏在
        // 这一瞬）；位移是往上收。
        let (opacity, dy) = content_style(0., false);
        assert!((opacity - 1.).abs() < 1e-6);
        assert_eq!(dy, 0.);
        let (opacity, dy) = content_style(SWAP_AT, false);
        assert!(opacity.abs() < 1e-6, "落定点旧页面还看得见：{opacity}");
        assert!(dy < 0.);

        // 进场：落定点上还是不透明 0，随后淡入、位移落回 0。
        let (opacity, dy) = content_style(SWAP_AT, true);
        assert!(opacity.abs() < 1e-6);
        assert!(dy > 0.);
        let (opacity, dy) = content_style(1., true);
        assert!((opacity - 1.).abs() < 1e-6);
        assert!(dy.abs() < 1e-6);
    }
}
