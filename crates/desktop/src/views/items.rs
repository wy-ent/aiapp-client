//! 消息下方的「已记入项目需求 / 待办」提示条（`views/chat.rs` 的助手回复里调用）。
//!
//! AI 在对话里用 `project_items` 工具记下的条目由 App 落进项目（见 `app/items.rs`），
//! 这里按提示条的三种状态画出来：
//! * 已记入（绿=待办，蓝=需求）：`已记入项目待办 · 标题` + `撤销`；
//! * 已撤销（灰）：`已撤销记入`；
//! * 失败（灰）：`没能记入：<原因>`。
//!
//! 渲染只读消息自带的小结构（最多 `chat::MAX_ITEM_NOTICES` 条），不做 IO。

use gpui_kit::assets::IconName;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::App;
use crate::chat::{ItemKind, ItemNotice, ItemNoticeStatus};
use crate::ui::theme;
use crate::ui::{self, c};

/// 一条回复下方的记入提示条（没有提示条就返回 `None`，调用处什么都不加）。
pub(crate) fn render_item_strips(
    app: &App,
    notices: &[ItemNotice],
    message_index: usize,
    compact: bool,
    cx: &mut Context<App>,
) -> Option<AnyElement> {
    if notices.is_empty() {
        return None;
    }
    let _ = app;
    let mut col = v_flex().w_full().min_w_0().gap(px(6.));
    for (index, notice) in notices.iter().enumerate() {
        col = col.child(render_strip(notice, index, message_index, compact, cx));
    }
    Some(col.into_any_element())
}

fn render_strip(
    notice: &ItemNotice,
    index: usize,
    message_index: usize,
    compact: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    let mut row = h_flex()
        .w_full()
        .min_w_0()
        .items_center()
        .gap(px(8.))
        .px(px(10.))
        .py(px(7.))
        .rounded(px(10.));
    let title = notice.title.clone();
    match notice.status {
        ItemNoticeStatus::Saved => {
            let (bg, border, fg, icon) = match notice.kind {
                ItemKind::Todo => (
                    theme::GREEN_50,
                    theme::GREEN,
                    theme::GREEN_INK,
                    IconName::ListTodo,
                ),
                ItemKind::Requirement => (
                    theme::BRAND_50,
                    theme::BRAND,
                    theme::BRAND_600,
                    IconName::ClipboardList,
                ),
            };
            let notice_id = notice.id.clone();
            row = row
                .bg(c(bg))
                .border_1()
                .border_color(c(border))
                .child(ui::icon(icon, 15., fg))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(1.))
                        .child(ui::t(
                            crate::trf!(
                                "已记入项目{kind} · {title}",
                                "Added to project {kind} · {title}",
                                kind = notice.kind.label(),
                                title = title
                            ),
                            if compact { 11. } else { 11.5 },
                            theme::INK,
                        ))
                        .when(!notice.detail.trim().is_empty(), |s| {
                            s.child(ui::t(
                                notice.detail.clone(),
                                if compact { 10. } else { 10.5 },
                                theme::INK_3,
                            ))
                        }),
                )
                .child(
                    div()
                        .id(("item-notice-undo", index))
                        .h(px(24.))
                        .px(px(8.))
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .flex_shrink_0()
                        .cursor_pointer()
                        .hover(|s| s.bg(c(theme::SURFACE)))
                        .child(ui::t(
                            crate::ui::i18n::tr("撤销", "Undo"),
                            if compact { 10.5 } else { 11. },
                            theme::RED_INK,
                        ))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            let conversation_id =
                                this.chat.active_conversation.clone().unwrap_or_default();
                            this.undo_item_notice(
                                &conversation_id,
                                message_index,
                                &notice_id,
                                cx,
                            );
                        })),
                );
        }
        ItemNoticeStatus::Undone => {
            row = row
                .bg(c(theme::SURFACE_SOFT))
                .border_1()
                .border_color(c(theme::LINE_SOFT))
                .child(ui::icon(IconName::ListTodo, 15., theme::INK_4))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(ui::t(
                            crate::trf!(
                                "已撤销记入：{title}",
                                "Undone: {title}",
                                title = title
                            ),
                            if compact { 11. } else { 11.5 },
                            theme::INK_3,
                        )),
                );
        }
        ItemNoticeStatus::Failed => {
            row = row
                .bg(c(theme::SURFACE_SOFT))
                .border_1()
                .border_color(c(theme::LINE_SOFT))
                .child(ui::icon(IconName::ListTodo, 15., theme::INK_4))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(ui::t(
                            crate::trf!(
                                "没能记入：{reason}",
                                "Could not store it: {reason}",
                                reason = notice.reason.clone()
                            ),
                            if compact { 11. } else { 11.5 },
                            theme::INK_3,
                        )),
                );
        }
    }
    row.into_any_element()
}
