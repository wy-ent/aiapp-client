//! 可拖动分栏（侧栏 / 对话面板）的宽度读取。
//!
//! 分栏的拖动与布局由 gpui-component 的 `ResizablePanelGroup` 负责，宽度存在
//! `ResizableState` 里；这里只把「还没测量过」的占位宽度挡掉，让界面各处读到的
//! 宽度始终是真实值（首次布局前用保存的偏好值）。

use gpui_kit::component::resizable::ResizableState;
use gpui_kit::prelude::*;
use gpui_kit::*;

/// 分栏首次布局前 `ResizableState` 里放的占位宽度（`gpui_base` 的
/// `PANEL_MIN_SIZE`）：面板一旦被测量就会换成真实宽度。
const PLACEHOLDER_W: f32 = 100.;

/// 分栏第 `index` 个面板的宽度；首次布局前返回 `fallback`。
///
/// 注意 `cx` 是 gpui 的全局 `App`（`Context<App>` 会自动解引用过来），
/// 而不是本应用的根视图 `crate::app::App`。
pub fn panel_width(
    state: &Entity<ResizableState>,
    index: usize,
    fallback: f32,
    cx: &gpui_kit::App,
) -> f32 {
    match state.read(cx).sizes().get(index).map(|size| size.as_f32()) {
        Some(width) if width > 0. && (width - PLACEHOLDER_W).abs() > 0.5 => width,
        _ => fallback,
    }
}

/// 分栏是否正在被拖动：拖动过程中每帧宽度都在变，写盘要等到松手之后。
pub fn is_resizing(state: &Entity<ResizableState>, cx: &gpui_kit::App) -> bool {
    state.read(cx).is_resizing()
}

#[cfg(test)]
mod tests {
    use super::PLACEHOLDER_W;

    #[test]
    fn placeholder_width_is_the_platform_minimum() {
        // A real sidebar or chat panel is never exactly the base library's
        // minimum panel width, which is what makes the placeholder detectable.
        assert_eq!(PLACEHOLDER_W, 100.);
    }
}
