//! 团队版：设置里的「团队版」一页（组织服务连通状态、登录 / 退出、账号与授权详情）、
//! 登录弹窗与退出登录确认框，以及 AI 页顶栏右上角的登录入口。
//!
//! 状态都在 `crate::app::team_login`（`App::team_login`）；这里只画界面。

use gpui_kit::assets::IconName;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::{App, TeamLoginState, TeamReach};
use crate::core::prefs::{self, TeamScope};
use crate::ui::i18n::tr;
use crate::ui::theme;
use crate::ui::{self, c};

// -------------------------------------------------------------------------
// Shared pieces
// -------------------------------------------------------------------------

/// 卡片标题 + 一行小提示（与代码页设置里的卡片同一个写法）。
fn card_head(title: &'static str, hint: &'static str) -> AnyElement {
    v_flex()
        .w_full()
        .gap(px(3.))
        .child(ui::tb(title, 13., theme::INK, ui::ui_bold()))
        .child(ui::t(hint, 10.5, theme::INK_4))
        .into_any_element()
}

/// 「左边一行小字、右边一个值」的键值行，行间一条浅分隔线。
fn kv_row(label: &'static str, value: AnyElement) -> AnyElement {
    h_flex()
        .w_full()
        .min_h(px(30.))
        .items_center()
        .justify_between()
        .gap(px(10.))
        .border_b_1()
        .border_color(c(theme::LINE_SOFT))
        .pb(px(5.))
        .pt(px(4.))
        .child(div().flex_shrink_0().child(ui::t(label, 11.5, theme::INK_3)))
        .child(value)
        .into_any_element()
}

fn value_text(text: impl Into<SharedString>) -> AnyElement {
    div()
        .min_w_0()
        .overflow_hidden()
        .text_size(px(11.))
        .line_height(relative(1.35))
        .font_weight(ui::ui_medium())
        .text_color(c(theme::INK))
        .child(text.into())
        .into_any_element()
}

fn value_muted(text: impl Into<SharedString>) -> AnyElement {
    div()
        .min_w_0()
        .overflow_hidden()
        .text_size(px(11.))
        .line_height(relative(1.35))
        .font_weight(ui::ui_medium())
        .text_color(c(theme::INK_4))
        .child(text.into())
        .into_any_element()
}

fn value_mono(text: impl Into<SharedString>) -> AnyElement {
    h_flex()
        .min_w_0()
        .overflow_hidden()
        .child(ui::mono(text, 11., theme::INK))
        .into_any_element()
}

fn value_pill(text: impl Into<SharedString>, bg: u32, fg: u32) -> AnyElement {
    h_flex()
        .justify_end()
        .child(ui::pill(text, bg, fg))
        .into_any_element()
}

fn pill_with_icon(icon: IconName, text: &'static str, bg: u32, fg: u32) -> Div {
    h_flex()
        .h(px(20.))
        .px(px(8.))
        .rounded(px(999.))
        .gap(px(4.))
        .items_center()
        .flex_shrink_0()
        .bg(c(bg))
        .text_size(px(11.))
        .line_height(relative(1.))
        .font_weight(ui::ui_medium())
        .text_color(c(fg))
        .child(ui::icon(icon, 11., fg))
        .child(text)
}

/// 浅底提示框（个人版的配置说明、连不上时的原因、一次性提示）。
fn note_box(child: AnyElement) -> AnyElement {
    v_flex()
        .w_full()
        .gap(px(5.))
        .p(px(10.))
        .rounded(px(10.))
        .bg(c(theme::SURFACE_SOFT))
        .border_1()
        .border_color(c(theme::LINE))
        .child(child)
        .into_any_element()
}

fn note_line(text: impl Into<SharedString>) -> AnyElement {
    div()
        .text_size(px(11.))
        .line_height(relative(1.45))
        .text_color(c(theme::INK_3))
        .child(text.into())
        .into_any_element()
}

fn icon_box(icon: IconName, bg: u32, fg: u32) -> Div {
    div()
        .size(px(38.))
        .rounded(px(10.))
        .bg(c(bg))
        .flex()
        .items_center()
        .justify_center()
        .child(ui::icon(icon, 18., fg))
}

/// 主按钮（带图标）。
fn primary_button(id: &'static str, icon: IconName, label: impl Into<SharedString>) -> Stateful<Div> {
    h_flex()
        .id(id)
        .h(px(30.))
        .px(px(12.))
        .rounded(px(7.))
        .gap(px(6.))
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .cursor_pointer()
        .bg(c(theme::BRAND))
        .text_color(c(theme::SURFACE))
        .text_size(px(12.))
        .line_height(relative(1.))
        .font_weight(ui::ui_medium())
        .hover(|h| h.bg(c(theme::BRAND_600)))
        .child(ui::icon(icon, 12., theme::SURFACE))
        .child(label.into())
}

/// 危险按钮（退出登录确认框里的那一枚）。
fn danger_button(id: &'static str, label: impl Into<SharedString>) -> Stateful<Div> {
    h_flex()
        .id(id)
        .h(px(32.))
        .px(px(14.))
        .rounded(px(7.))
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .cursor_pointer()
        .bg(c(theme::RED))
        .text_color(c(theme::SURFACE))
        .text_size(px(12.))
        .line_height(relative(1.))
        .font_weight(ui::ui_medium())
        .child(label.into())
}

/// 红字描边的「退出登录」（账号卡片右上角）。
fn logout_button(id: &'static str, cx: &mut Context<App>) -> Stateful<Div> {
    h_flex()
        .id(id)
        .h(px(30.))
        .px(px(12.))
        .rounded(px(7.))
        .gap(px(6.))
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .cursor_pointer()
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::RED))
        .text_color(c(theme::RED_INK))
        .text_size(px(12.))
        .line_height(relative(1.))
        .font_weight(ui::ui_medium())
        .hover(|h| h.bg(c(theme::RED_50)))
        .child(ui::icon(IconName::LogOut, 12., theme::RED_INK))
        .child(tr("退出登录", "Sign out"))
        .on_click(cx.listener(|this, _, _, cx| this.open_team_logout_confirm(cx)))
}

/// 「重新检测」：重新探一次组织服务连通性。
fn retry_button(cx: &mut Context<App>) -> Stateful<Div> {
    h_flex()
        .id("team-retry")
        .h(px(26.))
        .px(px(9.))
        .rounded(px(7.))
        .gap(px(5.))
        .items_center()
        .flex_shrink_0()
        .cursor_pointer()
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .text_size(px(11.))
        .line_height(relative(1.))
        .font_weight(ui::ui_medium())
        .text_color(c(theme::INK_2))
        .hover(|h| h.bg(c(theme::SURFACE_SOFT)))
        .child(ui::icon(IconName::RefreshCw, 11., theme::INK_3))
        .child(tr("重新检测", "Check again"))
        .on_click(cx.listener(|this, _, _, cx| this.probe_team_org(cx)))
}

/// 组织地址 + 连通状态：圆点 + 地址 + 状态药丸 +（可选）重新检测按钮。
fn status_row(
    org: &str,
    dot: u32,
    pill: AnyElement,
    with_retry: Option<Stateful<Div>>,
) -> AnyElement {
    h_flex()
        .w_full()
        .px(px(10.))
        .py(px(8.))
        .rounded(px(9.))
        .gap(px(8.))
        .items_center()
        .bg(c(theme::SURFACE_SOFT))
        .border_1()
        .border_color(c(theme::LINE))
        .child(ui::dot(dot))
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .child(ui::mono(org.to_string(), 11.5, theme::INK_2)),
        )
        .child(pill)
        .child(div().flex_1())
        .children(with_retry)
        .into_any_element()
}

// -------------------------------------------------------------------------
// Settings page: 团队版
// -------------------------------------------------------------------------

/// 设置里的「团队版」一页：整个页面是一列卡片（AI 页与代码页的设置页共用）。
pub fn team_card(app: &mut App, cx: &mut Context<App>) -> AnyElement {
    let org = app.prefs.team_org_url_effective().unwrap_or_default();
    let state = app.team_login.clone();

    let mut col = v_flex().w_full().gap(px(14.));
    match &state.reach {
        TeamReach::Unconfigured => col = col.child(render_personal_card()),
        other => {
            col = col.child(render_org_card(&org, &state, other, cx));
            if state.signed_in() {
                col = col
                    .child(render_edition_card(app, cx))
                    .child(render_account_card(&state, cx))
                    .child(license_card(&state))
                    .child(render_scope_card(app, cx));
            }
            col = col.child(render_features_card(&state, cx));
        }
    }
    col.into_any_element()
}

/// 没配组织地址：当前就是个人版。
fn render_personal_card() -> AnyElement {
    ui::card()
        .p(px(15.))
        .child(
            v_flex()
                .w_full()
                .gap(px(10.))
                .child(card_head(
                    tr("团队版", "Team edition"),
                    tr("当前为个人版", "Personal edition"),
                ))
                .child(kv_row(
                    tr("当前版本", "Edition"),
                    value_text(tr("个人版", "Personal edition")),
                ))
                .child(kv_row(
                    tr("组织地址", "Organization URL"),
                    value_muted(tr("未配置", "Not configured")),
                ))
                .child(note_box(
                    v_flex()
                        .gap(px(5.))
                        .child(note_line(tr(
                            "登录地址写在设置配置文件里，重启客户端后生效：",
                            "The sign-in address lives in the settings file and takes effect after a restart:",
                        )))
                        .child(div().min_w_0().child(ui::mono(
                            prefs::prefs_path().display().to_string(),
                            11.,
                            theme::INK,
                        )))
                        .child(div().min_w_0().child(ui::mono(
                            "\"team_org_url\": \"https://team.example.com\"",
                            11.,
                            theme::INK,
                        )))
                        .into_any_element(),
                )),
        )
        .into_any_element()
}

/// 配了组织地址：连通状态 + 授权摘要（登录前后都在这一张卡上）。
fn render_org_card(
    org: &str,
    state: &TeamLoginState,
    reach: &TeamReach,
    cx: &mut Context<App>,
) -> AnyElement {
    let head = match reach {
        TeamReach::Probing => card_head(
            tr("团队版", "Team edition"),
            tr("正在检测组织服务…", "Checking the organization service…"),
        ),
        TeamReach::Reachable => card_head(
            tr("团队版", "Team edition"),
            tr("组织服务已连通", "The organization service is reachable"),
        ),
        TeamReach::Unreachable(_) => card_head(
            tr("团队版", "Team edition"),
            tr("组织服务未连通", "The organization service is unreachable"),
        ),
        TeamReach::Unconfigured => card_head(
            tr("团队版", "Team edition"),
            tr("当前为个人版", "Personal edition"),
        ),
    };

    let status = match reach {
        TeamReach::Probing => status_row(
            org,
            theme::AMBER,
            h_flex().child(ui::pill(tr("检测中", "Checking"), theme::AMBER_50, theme::AMBER_INK)).into_any_element(),
            None,
        ),
        TeamReach::Reachable => status_row(
            org,
            theme::GREEN,
            h_flex().child(ui::pill(tr("已连通", "Reachable"), theme::GREEN_50, theme::GREEN_INK)).into_any_element(),
            Some(retry_button(cx)),
        ),
        _ => status_row(
            org,
            theme::AMBER,
            h_flex().child(ui::pill(tr("连接失败", "Unreachable"), theme::AMBER_50, theme::AMBER_INK)).into_any_element(),
            Some(retry_button(cx)),
        ),
    };

    let mut card = v_flex()
        .w_full()
        .gap(px(10.))
        .child(head)
        .child(status)
        .child(kv_row(
            tr("组织地址", "Organization URL"),
            value_mono(org.to_string()),
        ));

    // 授权信息是公开接口：还没登录也能看到团队版授权是否有效。登录之后授权详情
    // 单独一张卡（`license_card`），这里不再重复。
    if !state.signed_in() {
        if let Some(license) = state.license.as_ref() {
            let (bg, fg) = if license.valid {
                (theme::GREEN_50, theme::GREEN_INK)
            } else {
                (theme::RED_50, theme::RED_INK)
            };
            card = card
                .child(kv_row(
                    tr("授权状态", "License"),
                    value_pill(license.state_label(), bg, fg),
                ))
                .child(kv_row(
                    tr("到期时间", "Expires"),
                    value_text(license.expiry_label()),
                ));
            if license.seats > 0 {
                card = card.child(kv_row(
                    tr("席位", "Seats"),
                    value_text(license.seats.to_string()),
                ));
            }
        } else if state.reach == TeamReach::Reachable {
            card = card.child(kv_row(tr("授权状态", "License"), value_muted("—")));
        }
    }

    match reach {
        TeamReach::Unreachable(reason) => {
            card = card
                .child(kv_row(
                    tr("当前版本", "Edition"),
                    value_text(tr("个人版", "Personal edition")),
                ))
                .child(note_box(note_line(format!(
                    "{}{} {}",
                    tr(
                        "连不上组织服务，本次以个人版启动；地址或网络恢复后点「重新检测」。",
                        "Cannot reach the organization service, so this run is the personal edition; fix the address or network and check again."
                    ),
                    tr("原因：", "Reason: "),
                    reason
                ))));
        }
        TeamReach::Probing => {
            card = card.child(note_box(note_line(tr(
                "正在检测组织服务，连上后这里会出现登录入口。",
                "Checking the organization service; the sign-in entry appears once it is reachable.",
            ))));
        }
        TeamReach::Reachable if !state.signed_in() => {
            card = card.child(
                h_flex()
                    .w_full()
                    .justify_end()
                    .child(
                        primary_button(
                            "team-login-open",
                            IconName::LogIn,
                            tr("登录团队版", "Sign in to the team edition"),
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_team_login_modal(window, cx)
                        })),
                    ),
            );
        }
        _ => {}
    }

    if let Some(notice) = state.notice.clone() {
        card = card.child(note_box(note_line(notice)));
    }

    ui::card().p(px(15.)).child(card).into_any_element()
}

/// 已登录的账号：头像、姓名、角色、团队版标识与退出登录。
fn render_account_card(state: &TeamLoginState, cx: &mut Context<App>) -> AnyElement {
    let Some(user) = state.user.as_ref() else {
        return div().into_any_element();
    };
    let name = user.display_name();
    let mut card = v_flex()
        .w_full()
        .gap(px(10.))
        .child(v_flex().w_full().gap(px(3.)).child(ui::tb(
            tr("账号", "Account"),
            13.,
            theme::INK,
            ui::ui_bold(),
        )))
        .child(
            h_flex()
                .w_full()
                .items_center()
                .gap(px(10.))
                .child(ui::avatar(
                    user.initial(),
                    36.,
                    theme::BRAND_50,
                    theme::BRAND_600,
                ))
                .child(
                    v_flex()
                        .min_w_0()
                        .gap(px(2.))
                        .child(ui::tb(name.clone(), 13., theme::INK, ui::ui_semibold()))
                        .child(ui::t(user.space_label(), 10.5, theme::INK_3)),
                )
                .child(ui::pill(user.role_label(), theme::VIOLET_50, theme::VIOLET))
                .child(pill_with_icon(
                    IconName::ShieldCheck,
                    tr("团队版", "Team"),
                    theme::BRAND_50,
                    theme::BRAND_600,
                ))
                .child(div().flex_1())
                .child(logout_button("team-logout-open", cx)),
        )
        .child(kv_row(
            tr("账号名称", "Account"),
            value_text(name),
        ))
        .child(kv_row(
            tr("组织空间", "Workspace"),
            value_text(user.space_label()),
        ))
        .child(kv_row(
            tr("账号角色", "Role"),
            value_text(user.role_label()),
        ))
        .child(kv_row(
            tr("会话", "Session"),
            value_text(tr(
                "已登录 · 凭据保存在本机",
                "Signed in · stored on this device",
            )),
        ));

    // 授权到期 / 只读：账号卡片下面挂一句提醒，登录本身不受影响。
    if let Some(license) = state.license.as_ref() {
        if !license.valid || license.read_only {
            card = card.child(
                h_flex()
                    .w_full()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(9.))
                    .gap(px(8.))
                    .items_center()
                    .bg(c(theme::RED_50))
                    .child(ui::icon(IconName::CircleAlert, 12., theme::RED_INK))
                    .child(ui::t(
                        tr(
                            "团队版已到期，当前为只读模式。请联系管理员续费。",
                            "The team edition has expired and is read-only. Please ask your admin to renew it.",
                        ),
                        11.5,
                        theme::RED_INK,
                    )),
            );
        }
    }

    ui::card().p(px(15.)).child(card).into_any_element()
}

/// 授权详情（已登录时的第二张卡）。
fn license_card(state: &TeamLoginState) -> AnyElement {
    let Some(license) = state.license.as_ref() else {
        return div().into_any_element();
    };
    let (bg, fg) = if license.valid {
        (theme::GREEN_50, theme::GREEN_INK)
    } else {
        (theme::RED_50, theme::RED_INK)
    };
    let mut card = v_flex()
        .w_full()
        .gap(px(10.))
        .child(card_head(
            tr("团队版授权", "Team license"),
            tr("随组织服务同步", "Synced from the organization service"),
        ))
        .child(kv_row(
            tr("授权状态", "License"),
            value_pill(license.state_label(), bg, fg),
        ))
        .child(kv_row(
            tr("到期时间", "Expires"),
            value_text(license.expiry_label()),
        ))
        .child(kv_row(
            tr("席位", "Seats"),
            value_text(license.seats.to_string()),
        ));
    if !license.company.is_empty() {
        card = card.child(kv_row(tr("授权单位", "Company"), value_text(license.company.clone())));
    }
    if !license.sku.is_empty() {
        card = card.child(kv_row(
            tr("版本", "SKU"),
            value_text(format!("{} · {}", tr("团队版", "Team edition"), license.sku)),
        ));
    }
    card = card.child(kv_row(
        tr("已启用功能", "Features"),
        value_text(license.features_label()),
    ));
    ui::card().p(px(15.)).child(card).into_any_element()
}

/// 团队功能入口：未登录时锁着，登录后点一下提示「后续接入」。
fn render_features_card(state: &TeamLoginState, cx: &mut Context<App>) -> AnyElement {
    let signed_in = state.signed_in();
    // 团队功能只在团队版（当前空间是组织）里可用；个人版下是锁着的。
    let active = signed_in && state.in_team_space();
    let hint = if active {
        tr("随组织服务提供", "Provided by the organization service")
    } else if signed_in {
        tr("切到团队版后可用", "Available in the team edition")
    } else {
        tr("登录后可用", "Available after signing in")
    };
    let rows: [(&'static str, &'static str, IconName); 4] = [
        (
            tr("团队应用市场", "Team marketplace"),
            tr("团队内共享的应用", "Apps shared inside the team"),
            IconName::Store,
        ),
        (
            tr("团队成员", "Team members"),
            tr("成员与角色", "Members and roles"),
            IconName::Users,
        ),
        (
            tr("团队共享", "Team sharing"),
            tr("共享数据与文件", "Shared data and files"),
            IconName::HardDrive,
        ),
        (
            tr("用量与额度", "Usage and quota"),
            tr("本月生成与额度", "Generations and quota this month"),
            IconName::Sparkles,
        ),
    ];

    let mut card = v_flex()
        .w_full()
        .gap(px(10.))
        .child(card_head(tr("团队功能", "Team features"), hint));
    for (index, (name, desc, icon)) in rows.into_iter().enumerate() {
        // 第一个是「团队应用市场」：点进去就是应用页的团队市场标签页。
        card = card.child(feature_row(name, desc, icon, active, index == 0, cx));
    }
    ui::card().p(px(15.)).child(card).into_any_element()
}

/// 一行团队功能入口。`active` = 团队版下可用（可点）；`opens_market` = 这一行进团队市场。
fn feature_row(
    name: &'static str,
    desc: &'static str,
    icon: IconName,
    active: bool,
    opens_market: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    let (icon_bg, icon_fg) = if active {
        (theme::BRAND_50, theme::BRAND_600)
    } else {
        (theme::SURFACE_SOFT, theme::INK_4)
    };
    let mut row = h_flex()
        .id(name)
        .w_full()
        .py(px(7.))
        .gap(px(9.))
        .items_center()
        .border_t_1()
        .border_color(c(theme::LINE_SOFT))
        .child(
            div()
                .size(px(26.))
                .rounded(px(8.))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .bg(c(icon_bg))
                .child(ui::icon(icon, 14., icon_fg)),
        )
        .child(
            v_flex()
                .min_w_0()
                .gap(px(1.))
                .child(ui::t(name, 12., if active { theme::INK } else { theme::INK_3 }))
                .child(ui::t(desc, 10.5, theme::INK_4)),
        )
        .child(div().flex_1());
    row = if active {
        row.cursor_pointer()
            .child(ui::icon(IconName::ChevronRight, 13., theme::INK_4))
            .on_click(cx.listener(move |this, _, _, cx| {
                if opens_market {
                    this.normal_nav = crate::app::NormalNav::Apps;
                    this.normal_apps_tab = crate::app::AppsTab::Plugins;
                } else {
                    this.team_login.notice = Some(
                        tr(
                            "团队功能入口已预留，接入后从这里进入。",
                            "The team feature entry is reserved and will open here once wired up.",
                        )
                        .to_string(),
                    );
                }
                cx.notify();
            }))
    } else {
        row.child(ui::icon(IconName::Lock, 13., theme::INK_4))
    };
    row.into_any_element()
}

// -------------------------------------------------------------------------
// AI 页顶栏：登录入口
// -------------------------------------------------------------------------

/// AI 页顶栏右上角的团队版入口：
///
/// * 已登录 → 版本切换器（团队版 ▾ / 个人版 ▾），点开是切版本、团队版设置与退出登录；
/// * 正在切版本 → 「切换中…」（不能重复点）；
/// * 组织服务连上了、还没登录 → 「登录」按钮；
/// * 个人版（没配组织地址 / 连不上）→ `None`，顶栏保持原样。
pub fn topbar_entry(app: &App, cx: &mut Context<App>) -> Option<AnyElement> {
    let state = &app.team_login;
    if state.signed_in() {
        let mut wrap = v_flex().relative().flex_shrink_0();
        wrap = wrap.child(switcher_pill(app, cx));
        if app.team_menu_open {
            wrap = wrap.child(team_menu(app, cx));
        }
        return Some(wrap.into_any_element());
    }
    if state.can_login() && !state.busy {
        return Some(
            primary_button("topbar-team-login", IconName::LogIn, tr("登录", "Sign in"))
                .h(px(28.))
                .px(px(10.))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_team_login_modal(window, cx)
                }))
                .into_any_element(),
        );
    }
    None
}

/// 顶栏上的版本切换器：团队版 / 个人版 / 切换中…（点一下展开菜单）。
fn switcher_pill(app: &App, cx: &mut Context<App>) -> AnyElement {
    let state = &app.team_login;
    let id = "topbar-team-switcher";
    if state.switching {
        return h_flex()
            .id(id)
            .h(px(26.))
            .px(px(9.))
            .gap(px(5.))
            .items_center()
            .flex_shrink_0()
            .rounded(px(999.))
            .bg(c(theme::SURFACE_SOFT))
            .border_1()
            .border_color(c(theme::LINE))
            .child(ui::icon(IconName::LoaderCircle, 12., theme::INK_3))
            .child(ui::t(tr("切换中…", "Switching…"), 11., theme::INK_3))
            .into_any_element();
    }
    let team = state.in_team_space();
    let (bg, fg, label, icon) = if team {
        (
            theme::BRAND_50,
            theme::BRAND_600,
            tr("团队版", "Team"),
            IconName::ShieldCheck,
        )
    } else {
        (
            theme::SURFACE_SOFT,
            theme::INK_2,
            tr("个人版", "Personal"),
            IconName::User,
        )
    };
    h_flex()
        .id(id)
        .h(px(26.))
        .px(px(9.))
        .gap(px(5.))
        .items_center()
        .flex_shrink_0()
        .rounded(px(999.))
        .bg(c(bg))
        .when(!team, |s| s.border_1().border_color(c(theme::LINE)))
        .cursor_pointer()
        .hover(|s| s.opacity(0.85))
        .child(ui::icon(icon, 12., fg))
        .child(ui::t(label, 11., fg))
        .child(ui::icon(IconName::ChevronDown, 12., fg))
        .on_click(cx.listener(|this, _, _, cx| {
            this.team_menu_open = !this.team_menu_open;
            cx.notify();
        }))
        .into_any_element()
}

/// 版本切换菜单：当前账号、团队版 · 组织名、个人版、团队版设置、退出登录。
fn team_menu(app: &App, cx: &mut Context<App>) -> AnyElement {
    let state = &app.team_login;
    let Some(user) = state.user.as_ref() else {
        return div().into_any_element();
    };
    let active_space = user.ctx.clone();
    let mut menu = v_flex()
        .id("topbar-team-menu")
        .absolute()
        .top(px(32.))
        .right(px(0.))
        .w(px(272.))
        .p(px(8.))
        .rounded(px(12.))
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .shadow_md()
        .gap(px(2.))
        .occlude()
        .child(
            h_flex()
                .w_full()
                .px(px(8.))
                .pt(px(5.))
                .pb(px(9.))
                .gap(px(9.))
                .items_center()
                .child(ui::avatar(
                    user.initial(),
                    30.,
                    theme::BRAND_50,
                    theme::BRAND_600,
                ))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(1.))
                        .child(ui::tb(user.display_name(), 12.5, theme::INK, ui::ui_semibold()))
                        .child(ui::t(user.role_label(), 10.5, theme::INK_3)),
                ),
        );

    // 团队版：每个加入过的组织一条（通常就一个），当前所在的标出来。
    let orgs: Vec<crate::core::team::TeamOrg> = match state.context.as_ref() {
        Some(context) if !context.orgs.is_empty() => context.orgs.clone(),
        _ => {
            let ctx = active_space.trim();
            if ctx.is_empty() {
                Vec::new()
            } else {
                vec![crate::core::team::TeamOrg {
                    id: ctx.to_string(),
                    name: ctx.to_string(),
                    role: String::new(),
                }]
            }
        }
    };
    for org in orgs {
        let is_active = active_space.trim() == org.id;
        let target = org.id.clone();
        menu = menu.child(team_menu_row(
            SharedString::from(format!("team-menu-org-{}", org.id)),
            IconName::ShieldCheck,
            crate::trf!("团队版 · {}", "Team · {}", org.display_name()),
            Some(tr(
                "团队市场、团队共享，数据落在组织空间",
                "Team market and sharing, data lives in the org space",
            )),
            is_active,
            false,
            cx,
            Box::new(move |this, cx| {
                this.team_menu_open = false;
                this.switch_team_space(&target, cx);
            }),
        ));
    }

    // 个人版：切回个人空间（账号保持登录）。
    menu = menu.child(team_menu_row(
        SharedString::from("team-menu-personal"),
        IconName::User,
        tr("个人版", "Personal"),
        Some(tr(
            "个人应用与公开模板，账号保持登录",
            "Personal apps and public templates; you stay signed in",
        )),
        active_space.trim().is_empty(),
        false,
        cx,
        Box::new(|this, cx| {
            this.team_menu_open = false;
            this.switch_team_space("", cx);
        }),
    ));

    menu = menu
        .child(
            div()
                .h(px(1.))
                .my(px(5.))
                .mx(px(4.))
                .bg(c(theme::LINE_SOFT)),
        )
        .child(team_menu_row(
            SharedString::from("team-menu-settings"),
            IconName::Settings,
            tr("团队版设置", "Team settings"),
            None,
            false,
            false,
            cx,
            Box::new(|this, cx| {
                this.team_menu_open = false;
                this.team_login.notice = None;
                this.normal_settings_tab = crate::app::NormalSettingsTab::Team;
                this.normal_nav = crate::app::NormalNav::Settings;
                cx.notify();
            }),
        ))
        .child(team_menu_row(
            SharedString::from("team-menu-logout"),
            IconName::LogOut,
            tr("退出登录", "Sign out"),
            None,
            false,
            true,
            cx,
            Box::new(|this, cx| {
                this.team_menu_open = false;
                this.open_team_logout_confirm(cx);
            }),
        ));
    menu.into_any_element()
}

/// 版本切换菜单里的一行。
fn team_menu_row(
    id: SharedString,
    icon: IconName,
    label: impl Into<SharedString>,
    desc: Option<&'static str>,
    active: bool,
    danger: bool,
    cx: &mut Context<App>,
    action: Box<dyn Fn(&mut App, &mut Context<App>)>,
) -> Stateful<Div> {
    let (icon_bg, icon_fg) = if danger {
        (theme::RED_50, theme::RED_INK)
    } else if active {
        (theme::SURFACE, theme::BRAND_600)
    } else {
        (theme::SURFACE_SOFT, theme::INK_3)
    };
    let text_color = if danger { theme::RED_INK } else { theme::INK };
    let label = label.into();
    let mut row = h_flex()
        .id(id)
        .w_full()
        .px(px(8.))
        .py(px(7.))
        .gap(px(9.))
        .items_start()
        .rounded(px(8.))
        .cursor_pointer()
        .bg(c(if active {
            theme::BRAND_50
        } else {
            theme::SURFACE
        }))
        .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
        .child(
            div()
                .size(px(22.))
                .mt(px(1.))
                .rounded(px(6.))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .bg(c(icon_bg))
                .child(ui::icon(icon, 12., icon_fg)),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(1.))
                .child(ui::t(
                    label,
                    12.,
                    if active { theme::BRAND_600 } else { text_color },
                ))
                .when_some(desc, |s, desc| s.child(ui::t(desc, 10.5, theme::INK_4))),
        );
    if active {
        row = row.child(
            div()
                .pt(px(3.))
                .child(ui::icon(IconName::Check, 12., theme::BRAND_600)),
        );
    }
    row.on_click(cx.listener(move |this, _, _, cx| action(this, cx)))
}


// -------------------------------------------------------------------------
// 设置 › 团队版：当前版本（个人版 / 团队版切换）与显示范围
// -------------------------------------------------------------------------

/// 显示范围的两行分别管哪个列表。
#[derive(Clone, Copy, PartialEq, Eq)]
enum ScopeTarget {
    Chat,
    App,
}

/// 「当前版本」：个人版 / 团队版两段开关。切到个人版不会退出登录。
fn render_edition_card(app: &mut App, cx: &mut Context<App>) -> AnyElement {
    let state = app.team_login.clone();
    let team = state.in_team_space();
    let mut seg = h_flex().gap(px(8.));
    for (index, (is_team, icon, label)) in [
        (false, IconName::User, tr("个人版", "Personal")),
        (true, IconName::ShieldCheck, tr("团队版", "Team")),
    ]
    .into_iter()
    .enumerate()
    {
        let active = team == is_team;
        let target = if is_team {
            state.team_space().unwrap_or("").to_string()
        } else {
            String::new()
        };
        seg = seg.child(
            h_flex()
                .id(("team-edition-option", index))
                .h(px(28.))
                .px(px(12.))
                .gap(px(5.))
                .items_center()
                .flex_shrink_0()
                .rounded(px(8.))
                .border_1()
                .border_color(c(if active { theme::BRAND } else { theme::LINE }))
                .bg(c(if active { theme::BRAND_50 } else { theme::SURFACE }))
                .cursor_pointer()
                .child(ui::icon(
                    icon,
                    12.,
                    if active { theme::BRAND_600 } else { theme::INK_3 },
                ))
                .child(ui::t(
                    label,
                    12.,
                    if active { theme::BRAND_600 } else { theme::INK_2 },
                ))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.team_login.switching {
                        return;
                    }
                    this.switch_team_space(&target, cx);
                })),
        );
    }

    let hint = if team {
        tr(
            "团队版：显示团队市场与团队功能，应用与数据落在组织空间。",
            "Team: the team market and team features are available; apps and data live in the organization space.",
        )
    } else {
        tr(
            "个人版：只显示个人应用与公开模板，团队市场与团队功能暂不显示。",
            "Personal: only your own apps and public templates; the team market and team features are hidden.",
        )
    };

    let mut card = v_flex()
        .w_full()
        .gap(px(10.))
        .child(card_head(
            tr("当前版本", "Current edition"),
            tr(
                "切到个人版不会退出登录，随时可以切回团队版",
                "Switching to Personal keeps you signed in; switch back any time",
            ),
        ))
        .child(seg);
    if state.switching {
        card = card.child(note_box(note_line(tr(
            "正在切换版本…",
            "Switching editions…",
        ))));
    }
    if let Some(error) = state.switch_error.clone() {
        card = card.child(
            h_flex()
                .w_full()
                .gap(px(8.))
                .items_center()
                .px(px(10.))
                .py(px(8.))
                .rounded(px(10.))
                .bg(c(theme::RED_50))
                .child(ui::icon(IconName::CircleAlert, 12., theme::RED_INK))
                .child(ui::t(error, 11.5, theme::RED_INK)),
        );
    }
    card = card.child(note_line(hint));
    ui::card().p(px(15.)).child(card).into_any_element()
}

/// 「显示范围」：对话列表 / 应用列表各三档（仅当前账号 / 指定账号 / 所有）。
///
/// 「指定账号」那一档要选账号：候选账号来自团队市场里出现过的发布者（`owner`）——
/// 组织服务的成员接口还没接，先从能看到的应用 owner 里挑。
fn render_scope_card(app: &mut App, cx: &mut Context<App>) -> AnyElement {
    let mut card = v_flex()
        .w_full()
        .gap(px(10.))
        .child(card_head(
            tr("显示范围", "Visibility"),
            tr(
                "团队版下决定对话列表与应用列表里能看到谁的内容",
                "Controls whose content shows up in the chat list and the app list in the team edition",
            ),
        ));

    for (index, target) in [ScopeTarget::Chat, ScopeTarget::App].into_iter().enumerate() {
        let (label, hint) = match target {
            ScopeTarget::Chat => (
                tr("对话列表", "Chat list"),
                match app.prefs.team_chat_scope {
                    TeamScope::Mine => tr(
                        "只列出你自己发起的对话，项目名后面显示团队 tag。",
                        "Only your own conversations; the project name carries the team tag.",
                    ),
                    TeamScope::Picked => {
                        tr("列出你自己和所选账号的对话。", "Your conversations plus the selected accounts'.")
                    }
                    TeamScope::All => tr("列出团队里所有人的对话。", "Every conversation in the team."),
                },
            ),
            ScopeTarget::App => (
                tr("应用列表", "App list"),
                match app.prefs.team_app_scope {
                    TeamScope::Mine => tr("只显示你自己发布的应用。", "Only the apps you published."),
                    TeamScope::Picked => tr(
                        "显示你自己和所选账号发布的应用。",
                        "Your apps plus the apps published by the selected accounts.",
                    ),
                    TeamScope::All => tr(
                        "显示团队里所有人发布的应用。",
                        "Every app published in the team.",
                    ),
                },
            ),
        };
        let scope = match target {
            ScopeTarget::Chat => app.prefs.team_chat_scope,
            ScopeTarget::App => app.prefs.team_app_scope,
        };
        let mut options = h_flex().gap(px(8.));
        for (option_index, option) in TeamScope::ALL.into_iter().enumerate() {
            let active = scope == option;
            options = options.child(
                h_flex()
                    .id(("team-scope-option", index * 8 + option_index))
                    .h(px(28.))
                    .px(px(12.))
                    .items_center()
                    .flex_shrink_0()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(c(if active { theme::BRAND } else { theme::LINE }))
                    .bg(c(if active { theme::BRAND_50 } else { theme::SURFACE }))
                    .cursor_pointer()
                    .child(ui::t(
                        option.label(),
                        12.,
                        if active { theme::BRAND_600 } else { theme::INK_2 },
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        match target {
                            ScopeTarget::Chat => this.prefs.team_chat_scope = option,
                            ScopeTarget::App => this.prefs.team_app_scope = option,
                        }
                        let _ = crate::core::prefs::save_prefs(&this.prefs);
                        cx.notify();
                    })),
            );
        }

        let mut row = v_flex().w_full().gap(px(8.)).child(ui::t(label, 11.5, theme::INK));
        row = row.child(options).child(note_line(hint));
        if scope.picks_accounts() {
            row = row.child(picked_accounts(app, target, cx));
        }
        card = card.child(
            div()
                .w_full()
                .pt(px(10.))
                .border_t_1()
                .border_color(c(theme::LINE_SOFT))
                .when(index == 0, |s| s.border_t_0().pt(px(0.)))
                .child(row),
        );
    }

    ui::card().p(px(15.)).child(card).into_any_element()
}

/// 「指定账号」：已选的账号（可点掉）+ 可选的候选账号（点一下加进来）。
fn picked_accounts(app: &mut App, target: ScopeTarget, cx: &mut Context<App>) -> AnyElement {
    let viewer = app.team_login.viewer_id().to_string();
    let picked: Vec<String> = match target {
        ScopeTarget::Chat => app.prefs.team_chat_accounts.clone(),
        ScopeTarget::App => app.prefs.team_app_accounts.clone(),
    };
    // 候选账号：团队市场里出现过的发布者（去掉自己和「official」）。
    let mut candidates: Vec<String> = Vec::new();
    for item in &app.team_login.market.apps {
        let owner = item.owner.trim();
        if owner.is_empty() || owner == viewer || owner == "official" {
            continue;
        }
        if !candidates.iter().any(|known| known == owner) {
            candidates.push(owner.to_string());
        }
    }

    let mut row = h_flex().w_full().gap(px(6.)).items_center().flex_wrap();
    if picked.is_empty() && candidates.is_empty() {
        return note_line(tr(
            "团队市场同步一次之后，这里可以选账号。",
            "Sync the team market once and the accounts show up here.",
        ));
    }
    for account in &candidates {
        let account = account.clone();
        let selected = picked.iter().any(|known| known == &account);
        let value = account.clone();
        row = row.child(
            h_flex()
                .id(SharedString::from(format!("team-scope-account-{account}")))
                .h(px(26.))
                .px(px(10.))
                .gap(px(5.))
                .items_center()
                .flex_shrink_0()
                .rounded(px(999.))
                .border_1()
                .border_color(c(if selected { theme::BRAND } else { theme::LINE }))
                .bg(c(if selected {
                    theme::BRAND_50
                } else {
                    theme::SURFACE_SOFT
                }))
                .cursor_pointer()
                .child(ui::t(
                    account.clone(),
                    11.5,
                    if selected { theme::BRAND_600 } else { theme::INK_2 },
                ))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let list = match target {
                        ScopeTarget::Chat => &mut this.prefs.team_chat_accounts,
                        ScopeTarget::App => &mut this.prefs.team_app_accounts,
                    };
                    if let Some(at) = list.iter().position(|known| known == &value) {
                        list.remove(at);
                    } else {
                        list.push(value.clone());
                    }
                    let _ = crate::core::prefs::save_prefs(&this.prefs);
                    cx.notify();
                })),
        );
    }
    row.into_any_element()
}

// -------------------------------------------------------------------------
// Modals
// -------------------------------------------------------------------------

/// 弹窗的输入框：小标题 + 输入框（账号 / 密码）。
fn modal_field(
    label: &'static str,
    input: &Entity<gpui_kit::component::input::InputState>,
    id: &'static str,
) -> AnyElement {
    v_flex()
        .w_full()
        .gap(px(4.))
        .child(ui::eyebrow(label, theme::INK_3))
        .child(ui::field(
            input,
            id,
            34.,
            theme::SURFACE_SOFT,
            theme::LINE,
            theme::INK,
        ))
        .into_any_element()
}

/// 团队版登录弹窗（账号 / 密码）。
pub fn render_login_modal(
    app: &mut App,
    _window: &mut Window,
    cx: &mut Context<App>,
) -> AnyElement {
    let org = app.prefs.team_org_url_effective().unwrap_or_default();
    let busy = app.team_login.busy;
    let error = app.team_login.login_error.clone();
    let focus = app.dialog_focus.clone();

    let mut dialog = v_flex()
        .w(px(420.))
        .p(px(22.))
        .rounded(px(16.))
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .shadow_lg()
        .gap(px(10.))
        .child(icon_box(IconName::ShieldCheck, theme::BRAND_50, theme::BRAND_600))
        .child(
            v_flex()
                .gap(px(4.))
                .child(ui::tb(
                    tr("登录团队版", "Sign in to the team edition"),
                    16.,
                    theme::INK,
                    ui::ui_semibold(),
                ))
                .child(ui::t(
                    tr(
                        "用组织账号登录，登录后显示团队版功能。",
                        "Sign in with your organization account to unlock the team edition.",
                    ),
                    12.,
                    theme::INK_3,
                )),
        )
        .child(
            h_flex()
                .w_full()
                .h(px(30.))
                .px(px(9.))
                .rounded(px(8.))
                .gap(px(7.))
                .items_center()
                .bg(c(theme::SURFACE_SOFT))
                .border_1()
                .border_color(c(theme::LINE))
                .child(ui::icon(IconName::Globe, 12., theme::INK_4))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .child(ui::mono(org, 11.5, theme::INK_2)),
                ),
        )
        .child(modal_field(
            tr("账号", "Account"),
            &app.team_login_user,
            "team-login-account",
        ))
        .child(modal_field(
            tr("密码", "Password"),
            &app.team_login_password,
            "team-login-password",
        ));

    if let Some(text) = error {
        dialog = dialog.child(
            h_flex()
                .w_full()
                .px(px(10.))
                .py(px(8.))
                .rounded(px(8.))
                .gap(px(7.))
                .items_center()
                .bg(c(theme::RED_50))
                .child(ui::icon(IconName::CircleAlert, 12., theme::RED_INK))
                .child(ui::t(text, 11.5, theme::RED_INK)),
        );
    }

    // 登录中：两个按钮都不可点，主按钮显示「登录中…」。
    let submit = if busy {
        h_flex()
            .id("team-login-submit")
            .h(px(32.))
            .px(px(14.))
            .rounded(px(7.))
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .bg(c(theme::BRAND))
            .text_size(px(12.))
            .line_height(relative(1.))
            .font_weight(ui::ui_medium())
            .text_color(c(theme::SURFACE))
            .opacity(0.7)
            .child(tr("登录中…", "Signing in…"))
    } else {
        h_flex()
            .id("team-login-submit")
            .h(px(32.))
            .px(px(14.))
            .rounded(px(7.))
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .cursor_pointer()
            .bg(c(theme::BRAND))
            .hover(|h| h.bg(c(theme::BRAND_600)))
            .text_size(px(12.))
            .line_height(relative(1.))
            .font_weight(ui::ui_medium())
            .text_color(c(theme::SURFACE))
            .child(tr("登录", "Sign in"))
            .on_click(cx.listener(|this, _, _, cx| this.submit_team_login(cx)))
    };

    let mut cancel = ui::btn_outline("team-login-cancel", tr("取消", "Cancel"))
        .h(px(32.))
        .px(px(14.));
    if !busy {
        cancel = cancel.on_click(cx.listener(|this, _, _, cx| this.cancel_team_login(cx)));
    }

    dialog = dialog.child(
        h_flex()
            .w_full()
            .gap(px(8.))
            .items_center()
            .justify_end()
            .pt(px(4.))
            .child(cancel)
            .child(submit),
    );

    div()
        .id("team-login-overlay")
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .bg(hsla(0.6, 0.3, 0.12, 0.38))
        .flex()
        .items_center()
        .justify_center()
        .track_focus(&focus)
        .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _window, cx| {
            if ev.keystroke.key.as_str() == "escape" {
                this.cancel_team_login(cx);
            }
        }))
        .occlude()
        .child(dialog)
        .into_any_element()
}

/// 退出登录确认框。
pub fn render_logout_modal(
    app: &mut App,
    _window: &mut Window,
    cx: &mut Context<App>,
) -> AnyElement {
    let busy = app.team_login.busy;
    let focus = app.dialog_focus.clone();

    let confirm = if busy {
        danger_button("team-logout-confirm", tr("退出中…", "Signing out…")).opacity(0.7)
    } else {
        danger_button("team-logout-confirm", tr("退出登录", "Sign out"))
            .on_click(cx.listener(|this, _, _, cx| this.confirm_team_logout(cx)))
    };

    let mut cancel = ui::btn_outline("team-logout-cancel", tr("取消", "Cancel"))
        .h(px(32.))
        .px(px(14.));
    if !busy {
        cancel = cancel.on_click(cx.listener(|this, _, _, cx| this.cancel_team_logout(cx)));
    }

    let dialog = v_flex()
        .w(px(420.))
        .p(px(22.))
        .rounded(px(16.))
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .shadow_lg()
        .gap(px(10.))
        .child(icon_box(IconName::LogOut, theme::RED_50, theme::RED_INK))
        .child(ui::tb(
            tr("退出登录？", "Sign out?"),
            16.,
            theme::INK,
            ui::ui_semibold(),
        ))
        .child(ui::t(
            tr(
                "退出后回到个人版，团队版功能与授权信息不再显示；本机的对话与应用不受影响。",
                "After signing out the app is back to the personal edition; team features and license info are hidden, while local chats and apps stay untouched.",
            ),
            12.,
            theme::INK_3,
        ))
        .child(
            h_flex()
                .w_full()
                .gap(px(8.))
                .items_center()
                .justify_end()
                .pt(px(4.))
                .child(cancel)
                .child(confirm),
        );

    div()
        .id("team-logout-overlay")
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .bg(hsla(0.6, 0.3, 0.12, 0.38))
        .flex()
        .items_center()
        .justify_center()
        .track_focus(&focus)
        .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _window, cx| {
            if ev.keystroke.key.as_str() == "escape" {
                this.cancel_team_logout(cx);
            }
        }))
        .occlude()
        .child(dialog)
        .into_any_element()
}
