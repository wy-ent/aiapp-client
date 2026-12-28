//! 设置 → 连接器：外部服务的连接与断开。
//!
//! 连接器只放外部服务（企业微信、飞书、钉钉、GitLab、GitHub、Jira）。每个连接器一行：
//! 已连接的写「已连接」+ 连到哪，行尾是「断开」；没连上的行尾是「连接」，点开在行下面
//! 填「目标」与「凭据」两项，连上之后对话里的连接器面板那一行才出现开关。

use gpui_kit::assets::IconName;
use gpui_kit::component::input::InputState;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::App;
use crate::chat;
use crate::ui::{self, c};
use crate::ui::theme;

/// 连接器自己的图标（沿用既有图标集）。
pub(crate) fn icon(connector: &chat::Connector) -> IconName {
    match connector.id {
        "wecom" => IconName::MessagesSquare,
        "feishu" => IconName::Send,
        "dingtalk" => IconName::MessageSquare,
        "gitlab" => IconName::GitMerge,
        "github" => IconName::GitBranch,
        "jira" => IconName::ListTodo,
        _ => IconName::Plug,
    }
}

/// 连接表单里的一行：小标题 + 输入框。
fn field_row(
    label: &'static str,
    state: &Entity<InputState>,
    id: &'static str,
) -> AnyElement {
    v_flex()
        .w_full()
        .gap(px(4.))
        .child(ui::eyebrow(label, theme::INK_3))
        .child(ui::field(
            state,
            id,
            32.,
            theme::SURFACE_SOFT,
            theme::LINE,
            theme::INK,
        ))
        .into_any_element()
}

/// 一个连接器的连接表单（目标 + 凭据 + 连接 / 取消）。
fn connector_form(app: &App, connector: &chat::Connector, cx: &mut Context<App>) -> AnyElement {
    let id = connector.id.to_string();
    let mut form = v_flex()
        .w_full()
        .pl(px(24.))
        .pr(px(4.))
        .pb(px(4.))
        .gap(px(8.))
        .child(field_row(
            connector.target_label(),
            &app.settings_connector_target,
            "connector-target-input",
        ))
        .child(field_row(
            connector.secret_label(),
            &app.settings_connector_secret,
            "connector-secret-input",
        ));
    if let Some(error) = app.settings_connector_error.clone() {
        form = form.child(ui::t(error, 10.5, theme::RED_INK));
    }
    form.child(
        h_flex()
            .w_full()
            .gap(px(6.))
            .items_center()
            .child(
                ui::btn_primary(
                    "connector-connect",
                    crate::ui::i18n::tr("连接", "Connect"),
                )
                .on_click(cx.listener(|this, _, _, cx| this.submit_connector_draft(cx))),
            )
            .child(
                ui::btn_ghost(
                    "connector-cancel",
                    crate::ui::i18n::tr("取消", "Cancel"),
                )
                .on_click(cx.listener(|this, _, _, cx| this.cancel_connector_draft(cx))),
            )
            .child(ui::t(
                crate::ui::i18n::tr(
                    "凭据只存在本机，不上传服务器",
                    "The credential stays on this machine and is never uploaded",
                ),
                10.5,
                theme::INK_4,
            )),
    )
    .into_any_element()
}

/// 设置页的「连接器」卡片：所有内置外部服务逐行列出。
pub fn connectors_card(app: &App, cx: &mut Context<App>) -> AnyElement {
    use crate::ui::i18n::tr;

    let connected_count = chat::CONNECTORS
        .iter()
        .filter(|connector| app.prefs.connector_connected(connector.id))
        .count();
    let mut list = v_flex().w_full().gap(px(2.));
    for (index, connector) in chat::CONNECTORS.iter().enumerate() {
        let link = app.prefs.connector_link(connector.id).cloned();
        let connected = link.is_some();
        let drafting = app.settings_connector_draft.as_deref() == Some(connector.id);
        let connector_id = connector.id.to_string();

        let mut detail = connector.desc().to_string();
        if let Some(link) = link.as_ref() {
            detail = format!("{} · {}", link.target, connector.desc());
        }

        let trailing: AnyElement = if drafting {
            div().into_any_element()
        } else if connected {
            let id = connector_id.clone();
            ui::btn_outline("connector-disconnect", tr("断开", "Disconnect"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.disconnect_connector(&id, cx);
                }))
                .into_any_element()
        } else {
            let id = connector_id.clone();
            ui::btn_primary("connector-start", tr("连接", "Connect"))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.start_connector_draft(&id, window, cx);
                }))
                .into_any_element()
        };

        let mut row = v_flex()
            .id(("connector-row", index))
            .w_full()
            .gap(px(8.))
            .px(px(8.))
            .py(px(9.))
            .rounded(px(9.))
            .child(
                h_flex()
                    .w_full()
                    .gap(px(10.))
                    .items_center()
                    .child(ui::icon(icon(connector), 15., connector.hue))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child({
                                let name_row = h_flex()
                                    .gap(px(6.))
                                    .items_center()
                                    .child(ui::tb(
                                        connector.name(),
                                        12.,
                                        theme::INK,
                                        ui::ui_semibold(),
                                    ));
                                if connected {
                                    name_row.child(ui::pill(
                                        tr("已连接", "Connected"),
                                        theme::GREEN_50,
                                        theme::GREEN_INK,
                                    ))
                                } else {
                                    name_row.child(ui::t(
                                        tr("未连接", "Not connected"),
                                        10.,
                                        theme::INK_4,
                                    ))
                                }
                            })
                            .child(ui::t(detail, 11., theme::INK_3)),
                    )
                    .child(trailing),
            );
        if drafting {
            row = row.child(connector_form(app, connector, cx));
        }
        list = list.child(row);
    }

    ui::card()
        .p(px(15.))
        .child(
            v_flex()
                .w_full()
                .gap(px(8.))
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(px(7.))
                        .child(ui::icon(IconName::Plug, 15., theme::INK_2))
                        .child(ui::tb(
                            tr("连接器", "Connectors"),
                            12.5,
                            theme::INK,
                            ui::ui_semibold(),
                        ))
                        .child(div().flex_1())
                        .child(ui::t(
                            crate::trf!(
                                "已连接 {} / {} 个",
                                "{} of {} connected",
                                connected_count,
                                chat::CONNECTORS.len()
                            ),
                            10.5,
                            theme::INK_4,
                        )),
                )
                .child(ui::t(
                    tr(
                        "把外部服务接到这条客户端上；连上之后在对话里开关，挂上才写进提示。",
                        "Connect external services to this client; once connected they can be toggled in a chat and only then go into the prompt.",
                    ),
                    11.,
                    theme::INK_3,
                ))
                .child(ui::hline(theme::LINE_SOFT))
                .child(list),
        )
        .into_any_element()
}
