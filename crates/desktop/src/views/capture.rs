//! 消息下方的「项目能力沉淀」提示条（`views/chat.rs` 的助手回复里调用）。
//!
//! 三种形态（见 [`crate::chat::CaptureStatus`]）：
//! * 已落盘（绿）：`已沉淀到本项目 · 规则：…` + `撤销` / `查看`；
//! * 待确认（琥珀）：`待确认存入 · <类型>` + 标题 + 待存正文预览（点「查看」展开全文）+
//!   `存为技能 / 存为规则 / 存为记忆 / 忽略`，模型推荐的那一类高亮；
//! * 失败（灰）：`没能沉淀：<原因>` + `重试`。
//!
//! 渲染只读消息自带的小结构（最多 3 条），不做 IO；点按钮走 `App` 的
//! `apply_capture` / `undo_capture` / `dismiss_capture` / `retry_capture`。

use gpui_kit::assets::IconName;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::App;
use crate::chat::{CapabilityKind, CaptureNotice, CaptureStatus};
use crate::ui::theme;
use crate::ui::{self, c};

/// 一条回复下方的沉淀提示条（没有提示条就返回 `None`，调用处什么都不加）。
pub(crate) fn render_capture_strips(
    app: &App,
    notices: &[CaptureNotice],
    message_index: usize,
    compact: bool,
    cx: &mut Context<App>,
) -> Option<AnyElement> {
    if notices.is_empty() {
        return None;
    }
    let mut col = v_flex().w_full().min_w_0().gap(px(6.));
    for (index, notice) in notices.iter().enumerate() {
        col = col.child(render_strip(app, notice, index, message_index, compact, cx));
    }
    Some(col.into_any_element())
}

fn render_strip(
    app: &App,
    notice: &CaptureNotice,
    index: usize,
    message_index: usize,
    compact: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    let notice_id = notice.id.clone();
    let kind = notice.kind;
    let expanded = app.capture_expanded.as_deref() == Some(notice.id.as_str());

    let mut row = h_flex().w_full().min_w_0().items_center().gap(px(8.)).px(px(10.)).py(px(7.)).rounded(px(10.));
    // 建议条要放四个按钮：窄窗口里挤不进一行，单独用「标题一行 + 按钮一行」的卡片。
    let mut suggested: Option<Div> = None;

    match notice.status {
        CaptureStatus::AutoApplied | CaptureStatus::Applied => {
            let applied = notice.status == CaptureStatus::Applied;
            row = row
                .bg(c(theme::GREEN_50))
                .border_1()
                .border_color(c(theme::GREEN))
                .child(ui::icon(IconName::Brain, 15., theme::GREEN_INK));
            let title = clip(notice_title(notice), 40);
            let label = if applied {
                crate::trf!(
                    "已存为项目{kind}：{title}",
                    "Saved as project {kind}: {title}",
                    kind = kind.label(),
                    title = title
                )
            } else {
                crate::trf!(
                    "已沉淀到本项目 · {kind}：{title}",
                    "Saved to this project · {kind}: {title}",
                    kind = kind.label(),
                    title = title
                )
            };
            row = row.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(ui::t(label, 12., theme::GREEN_INK)),
            );
            let undo_id = ("capture-undo", strip_slot(message_index, index));
            let notice_for_undo = notice_id.clone();
            row = row.child(
                ghost_btn(undo_id, crate::ui::i18n::tr("撤销", "Undo"))
                    .h(px(24.))
                    .px(px(6.))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let conversation_id = conversation_id_of(this, message_index);
                        this.undo_capture(&conversation_id, message_index, &notice_for_undo, cx);
                    })),
            );
            row = row.child(view_button(("capture-view", strip_slot(message_index, index)), expanded, &notice_id, cx));
        }
        CaptureStatus::Suggested => {
            // 标题：技能 / 规则有自己的一句短名；没给标题时（老数据）不占一行，正文
            // 预览里能看清是什么。
            let title = notice.title.trim().to_string();
            let mut card = v_flex()
                .w_full()
                .min_w_0()
                .gap(px(6.))
                .px(px(10.))
                .py(px(8.))
                .rounded(px(10.))
                .bg(c(theme::AMBER_50))
                .border_1()
                .border_color(c(theme::AMBER))
                .child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .items_center()
                        .gap(px(8.))
                        .child(ui::icon(IconName::Brain, 15., theme::AMBER_INK))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.))
                                // 第一行：这是「待确认」，以及模型建议存成哪一类（技能 /
                                // 规则 / 记忆）——正文预览与按钮都按这一类语言说话。
                                .child(
                                    h_flex()
                                        .w_full()
                                        .min_w_0()
                                        .items_center()
                                        .gap(px(6.))
                                        .child(ui::t(
                                            crate::ui::i18n::tr(
                                                "待确认存入",
                                                "Confirm before saving",
                                            ),
                                            11.,
                                            theme::AMBER_INK,
                                        ))
                                        .child(ui::pill(
                                            kind.label(),
                                            theme::SURFACE,
                                            theme::AMBER_INK,
                                        )),
                                )
                                .when(!title.is_empty(), |s| {
                                    s.child(
                                        div()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .child(ui::tb(
                                                clip(&title, 60),
                                                12.5,
                                                theme::INK,
                                                ui::ui_medium(),
                                            )),
                                    )
                                })
                                .when(!notice.reason.trim().is_empty(), |s| {
                                    s.child(
                                        div()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .child(ui::t(
                                                clip(&notice.reason, 60),
                                                11.,
                                                theme::INK_3,
                                            )),
                                    )
                                }),
                        ),
                )
                // 要存什么先给人看清楚：确认之前把正文摊在卡片里，点「查看」才展开全文。
                .when(!notice.text.trim().is_empty(), |s| {
                    s.child(content_preview(
                        &notice.text,
                        expanded,
                        ("capture-preview", strip_slot(message_index, index)),
                    ))
                });
            let mut buttons = h_flex().gap(px(4.)).items_center().flex_wrap();
            for (choice, id) in [
                (CapabilityKind::Skill, ("capture-skill", strip_slot(message_index, index))),
                (CapabilityKind::Rule, ("capture-rule", strip_slot(message_index, index))),
                (CapabilityKind::Memory, ("capture-memory", strip_slot(message_index, index))),
            ] {
                let recommended = choice == kind;
                let label = choice.save_label();
                let button = if recommended {
                    soft_btn(id, label)
                } else {
                    outline_btn(id, label)
                };
                let notice_id = notice.id.clone();
                buttons = buttons.child(
                    button.h(px(24.)).px(px(7.)).on_click(cx.listener(
                        move |this, _, _, cx| {
                            let conversation_id = conversation_id_of(this, message_index);
                            this.apply_capture(
                                &conversation_id,
                                message_index,
                                &notice_id,
                                choice,
                                cx,
                            );
                        },
                    )),
                );
            }
            let dismiss_id = ("capture-dismiss", strip_slot(message_index, index));
            let notice_for_dismiss = notice.id.clone();
            buttons = buttons.child(
                ghost_btn(dismiss_id, crate::ui::i18n::tr("忽略", "Dismiss"))
                    .h(px(24.))
                    .px(px(6.))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let conversation_id = conversation_id_of(this, message_index);
                        this.dismiss_capture(&conversation_id, message_index, &notice_for_dismiss, cx);
                    })),
            );
            card = card.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(4.))
                    .child(buttons)
                    .child(div().flex_1())
                    .child(view_button(("capture-view", strip_slot(message_index, index)), expanded, &notice_id, cx)),
            );
            suggested = Some(card);
        }
        CaptureStatus::Undone => {
            row = row
                .bg(c(theme::SURFACE_SOFT))
                .border_1()
                .border_color(c(theme::LINE_SOFT))
                .child(ui::icon(IconName::Brain, 15., theme::INK_4))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(ui::t(
                            crate::trf!(
                                "已撤销沉淀 · {kind}：{title}",
                                "Capture undone · {kind}: {title}",
                                kind = kind.label(),
                                title = clip(notice_title(notice), 40)
                            ),
                            11.5,
                            theme::INK_3,
                        )),
                );
            let retry_id = ("capture-retry", strip_slot(message_index, index));
            let notice_id = notice.id.clone();
            row = row.child(
                ghost_btn(retry_id, crate::ui::i18n::tr("重新沉淀", "Capture again"))
                    .h(px(24.))
                    .px(px(6.))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let conversation_id = conversation_id_of(this, message_index);
                        this.retry_capture(&conversation_id, message_index, &notice_id, cx);
                    })),
            );
        }
        CaptureStatus::Dismissed => {
            row = row
                .bg(c(theme::SURFACE_SOFT))
                .border_1()
                .border_color(c(theme::LINE_SOFT))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(ui::t(
                            crate::trf!(
                                "已忽略 · {kind}：{title}",
                                "Dismissed · {kind}: {title}",
                                kind = kind.label(),
                                title = clip(notice_title(notice), 40)
                            ),
                            11.5,
                            theme::INK_4,
                        )),
                );
        }
        CaptureStatus::Failed => {
            row = row
                .bg(c(theme::SURFACE_SOFT))
                .border_1()
                .border_color(c(theme::LINE))
                .child(ui::icon(IconName::TriangleAlert, 15., theme::AMBER_INK));
            let reason = if notice.reason.trim().is_empty() {
                crate::ui::i18n::tr("未知原因", "unknown error").to_string()
            } else {
                clip(&notice.reason, 80)
            };
            row = row.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(ui::t(
                        crate::trf!("没能沉淀：{reason}", "Could not save: {reason}"),
                        12.,
                        theme::INK_2,
                    )),
            );
            let retry_id = ("capture-retry", strip_slot(message_index, index));
            let notice_id = notice.id.clone();
            row = row.child(
                outline_btn(retry_id, crate::ui::i18n::tr("重试", "Retry"))
                    .h(px(24.))
                    .px(px(7.))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let conversation_id = conversation_id_of(this, message_index);
                        this.retry_capture(&conversation_id, message_index, &notice_id, cx);
                    })),
            );
        }
    }

    // 建议条是卡片（标题 + 正文预览 + 按钮），正文（含展开全文）已经在卡片里，
    // 不用再走下面的一行条 + 详情块；其余形态是一行条 + 展开的详情块。
    if let Some(card) = suggested {
        return card.into_any_element();
    }
    let head = row.into_any_element();
    if !expanded {
        return head;
    }
    // 「查看」展开：正文原样显示（技能还多一行落盘位置）。
    let body = notice.text.trim().to_string();
    let target_hint = if kind == CapabilityKind::Skill && !notice.target_id.trim().is_empty() {
        let path = format!(".aiapp/skills/{}/SKILL.md", notice.target_id.trim());
        Some(path)
    } else {
        None
    };
    let mut detail = div()
        .w_full()
        .id(if compact { "capture-detail-compact" } else { "capture-detail" })
        .px(px(10.))
        .py(px(8.))
        .rounded(px(8.))
        .bg(c(theme::SURFACE_SOFT))
        .border_1()
        .border_color(c(theme::LINE_SOFT))
        .max_h(px(160.))
        .overflow_y_scroll()
        .child(
            div()
                .text_size(px(11.5))
                .line_height(relative(1.45))
                .text_color(c(theme::INK_2))
                .child(body),
        );
    if let Some(path) = target_hint {
        detail = detail.child(
            div()
                .pt(px(4.))
                .child(ui::mono(format!("→ {path}"), 11., theme::INK_3)),
        );
    }
    v_flex()
        .w_full()
        .min_w_0()
        .gap(px(4.))
        .child(head)
        .child(detail)
        .into_any_element()
}

fn view_button(
    id: impl Into<ElementId>,
    expanded: bool,
    notice_id: &str,
    cx: &mut Context<App>,
) -> Stateful<Div> {
    let notice_id = notice_id.to_string();
    let label = if expanded {
        crate::ui::i18n::tr("收起", "Hide")
    } else {
        crate::ui::i18n::tr("查看", "View")
    };
    ghost_btn(id, label)
        .h(px(24.))
        .px(px(6.))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.toggle_capture_expanded(&notice_id, cx);
        }))
}

/// 待确认卡片里正文预览的默认字数（超出的部分点「查看」看全文）。
const PREVIEW_CHAR_LIMIT: usize = 140;

/// 待确认卡片里的正文块：先给一段预览，点「查看」后在同一块里展开全文。
///
/// 预览与全文用同一个外观（白底细边），切换时位置不跳；全文最多 160px 高，
/// 长技能正文在块内滚动，不会把整条回复顶长。
fn content_preview(text: &str, expanded: bool, id: impl Into<ElementId>) -> AnyElement {
    let block = div()
        .w_full()
        .min_w_0()
        .px(px(9.))
        .py(px(7.))
        .rounded(px(8.))
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE_SOFT))
        .child(
            div()
                .w_full()
                .min_w_0()
                .text_size(px(11.5))
                .line_height(relative(1.45))
                .text_color(c(theme::INK_2))
                .child(preview_body(text, expanded)),
        );
    if expanded {
        block
            .id(id)
            .max_h(px(160.))
            .overflow_y_scroll()
            .into_any_element()
    } else {
        block.into_any_element()
    }
}

/// 卡片里显示的正文：折叠时压成一行再截一段（补 `…`），展开时给全文（保留换行）。
fn preview_body(text: &str, expanded: bool) -> String {
    let body = text.trim();
    if expanded {
        return body.to_string();
    }
    // 折叠态把换行 / 连续空白压成单个空格：多行的技能正文也只占两三行高。
    let flat = body.split_whitespace().collect::<Vec<_>>().join(" ");
    clip(&flat, PREVIEW_CHAR_LIMIT)
}

/// 提示条的标题（技能用标题，规则 / 记忆没标题就用正文）。
fn notice_title(notice: &CaptureNotice) -> &str {
    let title = notice.title.trim();
    if !title.is_empty() {
        title
    } else {
        notice.text.trim()
    }
}

/// 元件 id 的第二段：把「第几条消息 + 第几条提示条」压成一个数字
/// （`ElementId` 只接受 `(&str, u32/u64)` 这种二元组，不同消息之间才不撞 id）。
fn strip_slot(message_index: usize, index: usize) -> u64 {
    ((message_index as u64) << 8) | (index as u64 & 0xFF)
}

/// 提示条上的三个按钮样式（与 `ui::btn_ghost` / `btn_outline` / `btn_soft` 同一套
/// 视觉，只是 id 用 `(动作, 消息下标, 第几条)` 的组合，不同消息之间不会撞 id）。
fn strip_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .rounded(px(7.))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .flex_shrink_0()
        .cursor_pointer()
        .text_size(px(11.5))
        .line_height(relative(1.))
        .font_weight(ui::ui_medium())
        .child(label.into())
}

fn ghost_btn(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    strip_button(id, label)
        .text_color(c(theme::INK_3))
        .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
}

fn outline_btn(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    strip_button(id, label)
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::AMBER))
        .text_color(c(theme::INK_2))
        .hover(|s| s.border_color(c(theme::BRAND)).text_color(c(theme::BRAND_600)))
}

fn soft_btn(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    strip_button(id, label)
        .bg(c(theme::BRAND_50))
        .text_color(c(theme::BRAND_600))
        .hover(|s| s.bg(c(0xDBEAFE)))
}

/// 当前对话 id（提示条挂在正在显示的那条对话上）。
fn conversation_id_of(app: &App, _message_index: usize) -> String {
    app.chat.active_conversation.clone().unwrap_or_default()
}

/// 单行截断：超过 `limit` 个字符补 `…`。
fn clip(text: &str, limit: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= limit {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(limit).collect();
        out.push('…');
        out
    }
}
