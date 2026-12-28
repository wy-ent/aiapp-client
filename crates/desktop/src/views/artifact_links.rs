//! 助手消息下方的「产物引用」行：正文里提到的产物（设计稿预览页 `.html`、设计稿
//! `.md`、其它落在项目产物目录里的文件）渲染成可点的 chip。
//!
//! 点一下按 `prefs.preview_detached` 打开预览（附着 → 右侧停靠栏，独立 → 独立窗口），
//! ⌥ / Alt 点击**反向**打开一次而不改偏好。识别与缓存都在
//! `preview::links` / `App::artifact_links_for` 里：渲染路径不读目录、不 `stat`。
//!
//! 规格见 `docs/plans/artifact-link-preview-dock.md` 3.3。

use gpui_kit::assets::IconName;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::App;
use crate::preview::links;
use crate::ui::i18n::tr;
use crate::ui::{self, c, theme};

/// 一条助手消息正文下方的一行产物引用；正文里没有命中产物时返回 `None`（整行不出现）。
pub(crate) fn render_artifact_links(
    app: &App,
    text: &str,
    compact: bool,
    index: usize,
    cx: &mut Context<App>,
) -> Option<AnyElement> {
    let found = app.artifact_links_for(text);
    if found.is_empty() {
        return None;
    }
    let extra = found.len().saturating_sub(links::MAX_LINKS);
    let detached = app.prefs.preview_detached;
    let mut row = v_flex().w_full().pt(px(4.)).gap(px(4.));
    // 只有 1 个 chip 时不显示「产物」小标题，省一行。
    if found.len() > 1 {
        row = row.child(ui::t(tr("产物", "Artifacts"), 10.5, theme::INK_4));
    }
    let mut chips = h_flex().w_full().flex_wrap().gap(px(6.)).items_center();
    for (slot, rel) in found.iter().take(links::MAX_LINKS).enumerate() {
        chips = chips.child(artifact_chip(rel, compact, index, slot, detached, cx));
    }
    if extra > 0 {
        chips = chips.child(ui::t(format!("+{extra}"), 10., theme::INK_4));
    }
    // 窄面板（compact）里不写操作提示，chip 自带 tooltip 说明。
    if !compact {
        chips = chips.child(ui::t(chip_hint(detached), 10.5, theme::INK_3));
    }
    row = row.child(chips);
    Some(row.into_any_element())
}

fn chip_hint(detached: bool) -> &'static str {
    if detached {
        tr(
            "点一下预览 · ⌥ 点击附着打开",
            "Click to preview · ⌥ click to open docked",
        )
    } else {
        tr(
            "点一下预览 · ⌥ 点击在独立窗口打开",
            "Click to preview · ⌥ click to open in its own window",
        )
    }
}

/// 一个产物 chip：`.html` 预览页是主 chip（蓝色），其它产物（`.md` 设计稿等）是次
/// chip。只显示 basename，完整相对路径与操作提示放 tooltip。
fn artifact_chip(
    rel: &str,
    compact: bool,
    index: usize,
    slot: usize,
    detached: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    let preview_page = links::is_preview_page(rel);
    let (bg, border, fg, icon, icon_hex) = if preview_page {
        (
            theme::BRAND_50,
            theme::BRAND,
            theme::BRAND_600,
            IconName::Eye,
            theme::BRAND_600,
        )
    } else {
        (
            theme::SURFACE_SOFT,
            theme::LINE,
            theme::INK_2,
            IconName::FileText,
            theme::INK_3,
        )
    };
    let hint = format!("{rel} · {}", chip_hint(detached));
    let target = rel.to_string();
    let mut chip = div()
        .id(("artifact-chip", index * 100 + slot))
        .h(px(if compact { 24. } else { 26. }))
        .px(px(8.))
        .gap(px(5.))
        .rounded(px(8.))
        .border_1()
        .border_color(c(border))
        .bg(c(bg))
        .flex()
        .items_center()
        .cursor_pointer()
        .hover(move |s| s.border_color(c(theme::BRAND_600)).bg(c(theme::BRAND_50)))
        .tooltip(move |window, cx| {
            gpui_kit::component::tooltip::Tooltip::new(hint.clone()).build(window, cx)
        })
        .child(ui::icon(icon, 12., icon_hex))
        .child(
            div()
                .max_w(px(240.))
                .overflow_hidden()
                .text_ellipsis()
                .child(ui::t(links::basename(rel).to_string(), 11.5, fg)),
        );
    if let Some(badge) = links::version_badge(rel) {
        chip = chip.child(ui::t(badge, 10., theme::INK_4));
    }
    if preview_page {
        chip = chip.child(ui::icon(IconName::ExternalLink, 11., theme::BRAND_600));
    }
    chip.on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
        // ⌥（macOS）/ Alt（Win / Linux）点击：反向于偏好打开一次，不改偏好。
        let flip = event.modifiers().alt;
        this.open_browser_artifact_with(&target, flip, window, cx);
    }))
    .into_any_element()
}
