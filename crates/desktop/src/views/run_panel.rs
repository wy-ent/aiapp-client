//! 快捷运行的界面：顶栏「运行」按钮、运行中胶囊与运行目标下拉面板。
//!
//! 开发者模式（对话页 / 代码工作台 / 顶栏）与普通模式（「对话生成」页顶栏）共用这
//! 一套组件与同一份状态（`app.run_menu_open` / `app.run_targets` / `app.runs`）；
//! 下拉面板只在 `app::shell::render` 里画一份，浮在整个外壳之上。

use gpui_kit::assets::IconName;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::{App, RunRowInfo, Screen};
use crate::core::prefs::CargoProfile;
use crate::run::{RunStatus, RunTarget, RunTargetKind};
use crate::ui::theme;
use crate::ui::{self, c};

/// 面板宽度（固定：目标行里的命令、路径与「安装 / 运行」两个按钮都要放得下）。
const PANEL_W: f32 = 460.;
/// 列表最高多少（超过就在面板里滚动，不把面板撑满整屏）。
const LIST_MAX_H: f32 = 380.;

fn tr(zh: &'static str, en: &'static str) -> &'static str {
    crate::ui::i18n::tr(zh, en)
}

// -------------------------------------------------------------------------
// 顶栏入口
// -------------------------------------------------------------------------

/// 顶栏主按钮：`[ ▶ 运行 ▾ ]`。点一下展开 / 收起运行目标列表（首次展开时后台检测）。
pub fn top_button(open: bool, cx: &mut Context<App>) -> AnyElement {
    div()
        .id("top-run")
        .h(px(26.))
        .px(px(9.))
        .rounded(px(7.))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(5.))
        .flex_shrink_0()
        .cursor_pointer()
        .text_size(px(12.))
        .line_height(relative(1.))
        .font_weight(ui::ui_medium())
        .bg(c(if open { 0xDBEAFE } else { theme::BRAND_50 }))
        .text_color(c(theme::BRAND_600))
        .when(open, |s| s.border_1().border_color(c(theme::BRAND_600)))
        .hover(|s| s.bg(c(0xDBEAFE)))
        .child(ui::icon(IconName::Play, 11., theme::BRAND_600))
        .child(tr("运行", "Run"))
        .child(ui::icon(IconName::ChevronDown, 10., theme::INK_3))
        .on_click(cx.listener(|this, _, _, cx| this.run_menu_toggle(cx)))
        .into_any_element()
}

/// 运行中胶囊：绿点 + `[目标] 命令`（多个时 `+N`）+ 一个 ■ 直接停止。
/// 没有活着的会话时返回 `None`（胶囊不出现）。
pub fn running_chip(app: &App, cx: &mut Context<App>) -> Option<AnyElement> {
    let live = app.live_run_summaries();
    let first = live.first()?.clone();
    let extra = live.len().saturating_sub(1);
    let text = if first.command.is_empty() {
        format!("[{}]", first.label)
    } else {
        format!("[{}] {}", first.label, first.command)
    };
    let text = crate::chat::truncate_chars(&text, 30);
    let stop_id = first.id.clone();
    Some(
        h_flex()
            .id("top-run-chip")
            .gap(px(5.))
            .items_center()
            .h(px(24.))
            .px(px(9.))
            .rounded(px(999.))
            .bg(c(theme::GREEN_50))
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| this.run_menu_toggle(cx)))
            .child(ui::dot(theme::GREEN))
            .child(ui::tb(text, 11., theme::GREEN_INK, ui::ui_medium()))
            .when(extra > 0, |s| {
                s.child(ui::t(format!("+{extra}"), 11., theme::GREEN_INK))
            })
            .child(
                div()
                    .id("top-run-chip-stop")
                    .size(px(20.))
                    .rounded(px(999.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .occlude()
                    .hover(|s| s.bg(c(theme::SURFACE)))
                    .child(ui::icon(IconName::Square, 9., theme::GREEN_INK))
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.run_target_stop(&stop_id, cx)),
                    ),
            )
            .into_any_element(),
    )
}

// -------------------------------------------------------------------------
// 下拉面板
// -------------------------------------------------------------------------

/// 全窗 backdrop + 面板卡片（由 `app::shell::render` 画在外壳之上）。
pub fn overlay(
    app: &mut App,
    window: &mut Window,
    cx: &mut Context<App>,
) -> (AnyElement, AnyElement) {
    let backdrop = div()
        .id("run-menu-backdrop")
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .occlude()
        .on_click(cx.listener(|this, _, _, cx| this.close_run_menu(cx)))
        .into_any_element();

    // 锚在顶栏下方、贴右：开发者模式顶栏 46px、普通模式 52px。
    let (top, right) = match app.screen {
        Screen::Normal => (56., 16.),
        _ => (50., 14.),
    };
    let body = panel_body(app, window, cx);
    let mut panel = v_flex()
        .id("run-panel")
        .absolute()
        .top(px(top))
        .right(px(right))
        .w(px(PANEL_W))
        .p(px(6.))
        .rounded(px(12.))
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .shadow_md()
        .gap(px(2.))
        .occlude()
        .child(panel_head(app, cx))
        .child(body)
        .child(ui::hline(theme::LINE_SOFT))
        .child(panel_foot(app, window, cx));
    // Cargo 配置下拉卡：绝对定位在面板左上角按钮下面，浮在目标列表之上（放在最后一个
    // 子元素，绘制顺序在最上，不会被列表盖住）。
    if app.run_profile_menu_open && has_rust_targets(app) {
        panel = panel.child(profile_menu(app, cx));
    }
    let panel = panel.into_any_element();
    (backdrop, panel)
}

/// 工作区里有 Rust 目标吗（Cargo 配置下拉只对它们有意义）。
fn has_rust_targets(app: &App) -> bool {
    app.run_targets
        .targets()
        .iter()
        .any(|target| target.kind == RunTargetKind::Rust)
}

/// 面板左上角的 Cargo 配置下拉按钮：`dev ▾` / `release ▾`。
fn profile_button(app: &App, cx: &mut Context<App>) -> AnyElement {
    let open = app.run_profile_menu_open;
    h_flex()
        .id("run-profile")
        .h(px(22.))
        .px(px(7.))
        .gap(px(4.))
        .items_center()
        .flex_shrink_0()
        .rounded(px(6.))
        .border_1()
        .border_color(c(if open { theme::BRAND } else { theme::LINE }))
        .bg(c(if open { theme::BRAND_50 } else { theme::SURFACE }))
        .cursor_pointer()
        .text_size(px(11.))
        .line_height(relative(1.))
        .font_weight(ui::ui_medium())
        .text_color(c(if open { theme::BRAND_600 } else { theme::INK_2 }))
        .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
        .child(ui::icon(
            IconName::Package,
            11.,
            if open { theme::BRAND_600 } else { theme::INK_3 },
        ))
        .child(app.prefs.run_cargo_profile.label())
        .child(ui::icon(IconName::ChevronDown, 9., theme::INK_3))
        .on_click(cx.listener(|this, _, _, cx| this.run_profile_menu_toggle(cx)))
        .into_any_element()
}

/// Cargo 配置下拉卡：dev（`cargo run`）/ release（`cargo run --release`），选中哪一项
/// 后面点「运行」就用哪一条命令（列表里的命令行随之显示）。
fn profile_menu(app: &App, cx: &mut Context<App>) -> AnyElement {
    let current = app.prefs.run_cargo_profile;
    let mut card = v_flex()
        .id("run-profile-menu")
        .absolute()
        .top(px(34.))
        .left(px(14.))
        .w(px(140.))
        .p(px(4.))
        .gap(px(2.))
        .rounded(px(9.))
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .shadow_md()
        .occlude();
    for profile in CargoProfile::ALL {
        let active = profile == current;
        card = card.child(
            h_flex()
                .id(SharedString::from(format!(
                    "run-profile-opt-{}",
                    profile.label()
                )))
                .w_full()
                .h(px(26.))
                .px(px(7.))
                .gap(px(6.))
                .items_center()
                .rounded(px(6.))
                .cursor_pointer()
                .when(active, |s| s.bg(c(theme::BRAND_50)))
                .when(!active, |s| s.hover(|h| h.bg(c(theme::SURFACE_SOFT))))
                .child(ui::t(
                    profile.label(),
                    11.5,
                    if active { theme::BRAND_600 } else { theme::INK_2 },
                ))
                .child(div().flex_1())
                .when(active, |s| {
                    s.child(ui::icon(IconName::Check, 11., theme::BRAND_600))
                })
                .on_click(
                    cx.listener(move |this, _, _, cx| this.set_run_cargo_profile(profile, cx)),
                ),
        );
    }
    card.into_any_element()
}

fn panel_head(app: &mut App, cx: &mut Context<App>) -> AnyElement {
    let subtitle = if app.run_targets.is_scanning() {
        tr("检测中…", "Scanning…").to_string()
    } else {
        crate::trf!(
            "{} 个 · {}",
            "{} · {}",
            app.run_targets.targets().len(),
            app.ws.folder_name
        )
    };
    let mut head = h_flex()
        .w_full()
        .px(px(8.))
        .pt(px(4.))
        .pb(px(4.))
        .gap(px(8.))
        .items_center();
    // 左边的 Cargo 配置下拉（dev / release）：工作区里没有 Rust 目标就不显示。
    if has_rust_targets(app) {
        head = head.child(profile_button(app, cx));
    }
    head.child(ui::tb(
        tr("运行目标", "Run targets"),
        12.,
        theme::INK,
        ui::ui_semibold(),
    ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .child(ui::t(subtitle, 11., theme::INK_4)),
        )
        .child(
            div()
                .id("run-rescan")
                .size(px(26.))
                .rounded(px(7.))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .cursor_pointer()
                .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
                .child(ui::icon(IconName::RefreshCw, 13., theme::INK_3))
                // 重扫：不动已经跑着的进程，只刷新目标列表。
                .on_click(cx.listener(|this, _, _, cx| this.rescan_run_targets(cx))),
        )
        .into_any_element()
}

fn panel_body(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    if let Some(error) = app.run_scan_error.clone() {
        return v_flex()
            .w_full()
            .gap(px(8.))
            .px(px(8.))
            .py(px(10.))
            .child(
                h_flex()
                    .gap(px(7.))
                    .items_start()
                    .child(ui::icon(IconName::CircleAlert, 14., theme::RED_INK))
                    .child(
                        div().flex_1().min_w_0().child(ui::t(
                            crate::trf!(
                                "检测远程工作区失败：{}",
                                "Failed to scan the remote workspace: {}",
                                error
                            ),
                            11.5,
                            theme::RED_INK,
                        )),
                    ),
            )
            .child(
                ui::btn_outline("run-remote-rescan", tr("重新检测", "Rescan"))
                    .h(px(28.))
                    .px(px(10.))
                    .child(ui::icon(IconName::RefreshCw, 12., theme::INK_3))
                    .on_click(cx.listener(|this, _, _, cx| this.rescan_run_targets(cx))),
            )
            .into_any_element();
    }
    if app.run_targets.is_scanning() {
        return v_flex()
            .w_full()
            .gap(px(6.))
            .px(px(2.))
            .py(px(4.))
            .child(
                h_flex()
                    .gap(px(7.))
                    .items_center()
                    .px(px(6.))
                    .child(ui::spinning_icon(cx, IconName::LoaderCircle, 13., theme::INK_3))
                    .child(ui::t(
                        if app.ws.remote.is_some() {
                            tr(
                                "正在检测远程可运行目标…",
                                "Scanning the remote workspace…",
                            )
                        } else {
                            tr(
                                "正在检测可运行目标…",
                                "Scanning for runnable targets…",
                            )
                        },
                        12.,
                        theme::INK_3,
                    )),
            )
            .children((0..3).map(|_| {
                div()
                    .w_full()
                    .h(px(44.))
                    .rounded(px(9.))
                    .bg(c(theme::SURFACE_SOFT))
            }))
            .into_any_element();
    }
    // 目标最多 32 条，复制一份小的来遍历（渲染里不持任何锁的迭代器）。
    let targets: Vec<RunTarget> = app.run_targets.targets().to_vec();
    if targets.is_empty() {
        return empty_state(cx);
    }
    let total = app.run_targets.total();
    let truncated = total > targets.len();
    let mut list = v_flex()
        .id("run-target-list")
        .w_full()
        .gap(px(2.))
        .max_h(px(LIST_MAX_H))
        .overflow_y_scroll();
    for target in &targets {
        list = list.child(target_row(app, target, window, cx));
    }
    let mut body = v_flex().w_full().gap(px(2.)).child(list);
    if truncated {
        body = body.child(
            div().px(px(8.)).py(px(4.)).child(ui::t(
                crate::trf!(
                    "仅显示前 {} 个，共 {} 个",
                    "Showing the first {} of {}",
                    targets.len(),
                    total
                ),
                11.,
                theme::INK_4,
            )),
        );
    }
    body.into_any_element()
}

fn panel_foot(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    // 运行输出里认出地址后不再自动打开预览（会打断人），预览一律由用户自己点：
    // 运行面板上那个地址就是入口。底部只留远程工作区的端口转发。
    let mut foot = v_flex().w_full().gap(px(2.));
    // 远程工作区：端口转发（自动识别到的 + 手动添加的）。
    if app.ws.remote.is_some() {
        foot = foot.child(port_forward_section(app, window, cx));
    }
    foot.into_any_element()
}

/// 远程工作区的端口转发区：手动输入远端端口 + 已转发的列表（点一下在浏览器打开，
/// 右边的 ✕ 停掉这条转发）。
fn port_forward_section(
    app: &mut App,
    window: &mut Window,
    cx: &mut Context<App>,
) -> AnyElement {
    let forwards: Vec<(u16, u16)> = app
        .run_forwards
        .iter()
        .map(|forward| (forward.local_port, forward.remote_port))
        .collect();
    let note = app.run_forward_note.clone();
    let pending: Vec<u16> = {
        let mut ports: Vec<u16> = app.run_forward_pending.iter().copied().collect();
        ports.sort();
        ports
    };
    let has_any = !forwards.is_empty() || !pending.is_empty();

    let mut section = v_flex().w_full().gap(px(4.)).px(px(8.)).pt(px(6.)).pb(px(2.)).child(
        h_flex()
            .w_full()
            .gap(px(8.))
            .items_center()
            .child(
                div().flex_1().min_w_0().child(ui::t(
                    tr("端口转发", "Port forwarding"),
                    11.,
                    theme::INK_3,
                )),
            )
            .child(ui::mono("远端 → 本机", 10.5, theme::INK_4)),
    );

    section = section.child(
        h_flex()
            .w_full()
            .gap(px(6.))
            .items_center()
            .child(
                div().flex_1().min_w_0().child(ui::field(
                    &app.run_forward_input,
                    "run-forward-input",
                    28.,
                    theme::SURFACE_SOFT,
                    theme::LINE,
                    theme::INK,
                )),
            )
            .child(
                ui::btn_outline("run-forward-add", tr("转发", "Forward"))
                    .h(px(28.))
                    .px(px(10.))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.run_forward_manual_submit(window, cx);
                    })),
            ),
    );

    for (local, remote) in forwards {

        let open_url = format!("http://localhost:{local}/");
        section = section.child(
            h_flex()
                .w_full()
                .gap(px(6.))
                .items_center()
                .child(
                    div()
                        .id(SharedString::from(format!("run-forward-open-{remote}")))
                        .flex_1()
                        .min_w_0()
                        .cursor_pointer()
                        .rounded(px(6.))
                        .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
                        .child(
                            ui::mono(
                                format!("127.0.0.1:{local} → 远端 {remote}"),
                                11.,
                                theme::INK_2,
                            )
                            .into_any_element(),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_browser_spec(
                                crate::preview::TabSpec::web(&open_url),
                                window,
                                cx,
                            );
                        })),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("run-forward-stop-{remote}")))
                        .size(px(22.))
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .cursor_pointer()
                        .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
                        .child(ui::icon(IconName::X, 11., theme::INK_3))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.run_forward_stop(remote, cx);
                        })),
                ),
        );
    }
    for port in pending {
        section = section.child(
            h_flex()
                .gap(px(5.))
                .items_center()
                .child(ui::spinning_icon(cx, IconName::LoaderCircle, 11., theme::INK_3))
                .child(ui::t(
                    crate::trf!("正在转发远端 {}…", "Forwarding remote {}…", port),
                    11.,
                    theme::INK_3,
                )),
        );
    }
    if !has_any {
        section = section.child(ui::t(
            tr(
                "尚未转发端口：运行远程服务时自动登记，或在上面的输入框手动填远端端口",
                "No forwarded ports yet: remote services are registered automatically, or type a remote port above",
            ),
            11.,
            theme::INK_4,
        ));
    }
    if let Some(note) = note {
        section = section.child(ui::t(note, 11., theme::INK_3));
    }
    section.into_any_element()
}

fn empty_state(cx: &mut Context<App>) -> AnyElement {
    v_flex()
        .w_full()
        .pt(px(24.))
        .pb(px(20.))
        .gap(px(8.))
        .items_center()
        .child(ui::icon(IconName::CirclePlay, 26., theme::INK_4))
        .child(ui::tb(
            tr("没有检测到可运行目标", "No runnable targets found"),
            13.,
            theme::INK_2,
            ui::ui_semibold(),
        ))
        .child(
            div().max_w(px(320.)).child(ui::t(
                tr(
                    "工作区里需要有 Cargo.toml、package.json、pom.xml / build.gradle(.kts)，或根目录 index.html",
                    "The workspace needs a Cargo.toml, package.json, pom.xml / build.gradle(.kts), or a root index.html",
                ),
                11.5,
                theme::INK_4,
            )),
        )
        .child(
            ui::btn_outline("run-empty-rescan", tr("重新检测", "Rescan"))
                .h(px(28.))
                .px(px(10.))
                .child(ui::icon(IconName::RefreshCw, 12., theme::INK_3))
                .on_click(cx.listener(|this, _, _, cx| this.rescan_run_targets(cx))),
        )
        .into_any_element()
}

/// 一行运行目标：徽标 + 名字 / 命令 + 路径 / 状态，右侧是运行 / 停止按钮；展开时下面
/// 跟一块深色日志。
fn target_row(
    app: &App,
    target: &RunTarget,
    window: &mut Window,
    cx: &mut Context<App>,
) -> AnyElement {
    let is_mini = target.kind == RunTargetKind::MiniApp;
    let expanded = app.run_expanded_log.as_deref() == Some(target.id.as_str());
    let info = app.run_row_info(&target.id, expanded);
    let install = app.run_install_info(&target.id, expanded);
    let install_state = install_state(install.as_ref());
    // 缺依赖的行在「运行」左边给一个「安装」；装好了就不再出现。
    let show_install = target.needs_install() && install_state != InstallState::Done;
    // 应用预览目标不是进程：开着预览面板就算「运行中」。
    let mini_running = is_mini && app.preview_open();
    let running = mini_running || info.as_ref().is_some_and(|info| info.status.is_live());
    let exited_already = matches!(
        info.as_ref().map(|info| &info.status),
        Some(RunStatus::Exited { .. }) | Some(RunStatus::Failed(_))
    );

    let command_text = if is_mini {
        tr("内置预览 · /__preview/app", "Built-in preview · /__preview/app").to_string()
    } else {
        // 跑着的会话显示它实际的命令（release 会话跑的是 `cargo run --release`）；
        // 没跑就显示「现在点运行会跑什么」——Cargo 目标按面板左上角的配置拼。
        let live_command = info
            .as_ref()
            .filter(|info| info.status.is_live())
            .map(|info| info.command.clone());
        let command = live_command.unwrap_or_else(|| app.run_effective_command(target));
        crate::chat::truncate_chars(&command, 46)
    };
    let sub = if target.rel_dir.is_empty() {
        target.kind.label().to_string()
    } else {
        format!("{} · {}", target.rel_dir, target.kind.label())
    };
    let sub = crate::chat::truncate_chars(&sub, 48);

    let mut meta = h_flex()
        .gap(px(7.))
        .items_center()
        .min_w_0()
        .child(ui::t(sub, 11., theme::INK_4));
    // 缺依赖且还没装过：提示一句；安装中 / 装失败就在按钮旁边有状态，这里不再重复。
    if target.needs_install() && matches!(install_state, InstallState::Idle) {
        meta = meta.child(ui::t(tr("需先安装依赖", "needs install"), 10.5, theme::AMBER_INK));
    }
    if let InstallState::Failed(code) = install_state {
        let text = match code {
            Some(code) => crate::trf!("安装失败 · 退出码 {}", "Install failed · exit code {}", code),
            None => tr("安装失败", "Install failed").to_string(),
        };
        meta = meta.child(ui::t(text, 11., theme::RED_INK));
    }
    // 应用预览目标不是进程：浏览器面板开着就算「运行中」。
    if mini_running {
        meta = meta.child(
            h_flex()
                .gap(px(4.))
                .items_center()
                .flex_shrink_0()
                .child(ui::dot(theme::GREEN))
                .child(ui::t(tr("运行中", "Running"), 11., theme::GREEN_INK)),
        );
    }
    if let Some(info) = &info {
        let (spinning, text, hex) = status_badge(&info.status, info.elapsed_secs);
        meta = meta.child(
            h_flex()
                .gap(px(4.))
                .items_center()
                .flex_shrink_0()
                .when(spinning, |s| {
                    s.child(ui::spinning_icon(cx, IconName::LoaderCircle, 11., theme::INK_3))
                })
                .when(!spinning, |s| s.child(ui::dot(hex)))
                .child(ui::t(text, 11., hex)),
        );
        // 输出里认出的本地地址：点一下在右侧浏览器打开。
        if let Some(url) = info.url.clone() {
            let title = crate::chat::truncate_chars(url.split("://").nth(1).unwrap_or(&url), 30);
            meta = meta.child(
                div()
                    .id(SharedString::from(format!("run-url-{}", target.id)))
                    .flex()
                    .items_center()
                    .gap(px(3.))
                    .flex_shrink_0()
                    .cursor_pointer()
                    .hover(|s| s.bg(c(theme::BRAND_50)))
                    .child(ui::t(title, 11., theme::BRAND_600))
                    .child(ui::icon(IconName::ExternalLink, 10., theme::BRAND_600))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_run_url(&url, window, cx);
                    })),
            );
        }
    }
    // 安装依赖的会话：安装中 / 安装完成的状态（失败那一条在上面已经提示过了）。
    match install_state {
        InstallState::Running => {
            meta = meta.child(
                h_flex()
                    .gap(px(4.))
                    .items_center()
                    .flex_shrink_0()
                    .child(ui::spinning_icon(cx, IconName::LoaderCircle, 11., theme::INK_3))
                    .child(ui::t(tr("安装中", "Installing"), 11., theme::INK_3)),
            );
        }
        InstallState::Done => {
            meta = meta.child(
                h_flex()
                    .gap(px(4.))
                    .items_center()
                    .flex_shrink_0()
                    .child(ui::icon(IconName::PackageCheck, 11., theme::GREEN_INK))
                    .child(ui::t(tr("依赖已安装", "Dependencies installed"), 11., theme::GREEN_INK)),
            );
        }
        InstallState::Idle | InstallState::Failed(_) => {}
    }
    // 「终端」入口：运行一开始就已经把输出调到终端面板了，面板被关掉之后从这里
    // 再打开（把这一目标的输出标签切到前面）。
    if info.is_some() {
        let open_id = target.id.clone();
        meta = meta.child(
            div()
                .id(SharedString::from(format!("run-log-terminal-{}", target.id)))
                .flex_shrink_0()
                .cursor_pointer()
                .hover(|s| s.text_color(c(theme::INK_2)))
                .child(ui::t(tr("终端", "Terminal"), 11., theme::INK_3))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_run_terminal(&open_id, window, cx);
                })),
        );
    }
    // 行内日志开关：运行会话与安装会话共用一个开关（谁有输出就显示谁的）。
    if let Some(log_info) = info.as_ref().or(install.as_ref()) {
        let label = if expanded {
            crate::trf!("输出 {} 行 ▴", "Output · {} lines ▴", log_info.log_len)
        } else {
            crate::trf!("输出 {} 行 ▾", "Output · {} lines ▾", log_info.log_len)
        };
        let toggle_id = target.id.clone();
        meta = meta.child(
            div()
                .id(SharedString::from(format!("run-log-toggle-{}", target.id)))
                .flex_shrink_0()
                .cursor_pointer()
                .hover(|s| s.text_color(c(theme::INK_2)))
                .child(ui::t(label, 11., theme::INK_3))
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_run_log(&toggle_id, cx))),
        );
    }

    let row = h_flex()
        .id(SharedString::from(format!("run-row-{}", target.id)))
        .w_full()
        .px(px(8.))
        .py(px(7.))
        .gap(px(9.))
        .items_center()
        .rounded(px(9.))
        .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
        .child(kind_badge(target.kind))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    h_flex()
                        .gap(px(7.))
                        .min_w_0()
                        .items_baseline()
                        .child(ui::tb(
                            format!("[{}]", target.label),
                            12.5,
                            theme::INK,
                            ui::ui_semibold(),
                        ))
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(ui::mono(command_text, 11.5, theme::INK_2)),
                        ),
                )
                .child(meta),
        )
        // 行尾：缺依赖且还没装好时，「安装」放在「运行」左边。
        .child(
            h_flex()
                .gap(px(5.))
                .items_center()
                .flex_shrink_0()
                .when(show_install, |s| {
                    s.child(install_action(target, install_state, cx))
                })
                .child(row_action(target, running, exited_already, cx)),
        );

    let mut stack = v_flex()
        .w_full()
        .gap(px(6.))
        .child(row);
    if expanded {
        // 运行会话与安装会话共用一个日志块（谁有会话显示谁）。
        if let Some(log_info) = info.as_ref().or(install.as_ref()) {
            stack = stack.child(log_block(log_info, &target.id));
        }
    }
    stack.into_any_element()
}

/// 行内「安装」按钮：缺依赖时显示，装好了（成功退出）就不再出现。
fn install_action(target: &RunTarget, state: InstallState, cx: &mut Context<App>) -> AnyElement {
    let id = SharedString::from(format!("run-install-btn-{}", target.id));
    if state == InstallState::Running {
        let stop_id = target.id.clone();
        return div()
            .id(id)
            .h(px(26.))
            .px(px(8.))
            .rounded(px(7.))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(5.))
            .flex_shrink_0()
            .cursor_pointer()
            .text_size(px(11.5))
            .line_height(relative(1.))
            .font_weight(ui::ui_medium())
            .bg(c(theme::RED_50))
            .text_color(c(theme::RED_INK))
            .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
            .child(ui::icon(IconName::Square, 9., theme::RED_INK))
            .child(tr("停止安装", "Stop install"))
            .on_click(cx.listener(move |this, _, _, cx| this.run_install_stop(&stop_id, cx)))
            .into_any_element();
    }
    let again = matches!(state, InstallState::Failed(_));
    let start_id = target.id.clone();
    div()
        .id(id)
        .h(px(26.))
        .px(px(8.))
        .rounded(px(7.))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(5.))
        .flex_shrink_0()
        .cursor_pointer()
        .text_size(px(11.5))
        .line_height(relative(1.))
        .font_weight(ui::ui_medium())
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(if again { theme::AMBER_INK } else { theme::LINE }))
        .text_color(c(if again { theme::AMBER_INK } else { theme::INK_2 }))
        .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
        .child(ui::icon(
            IconName::PackagePlus,
            11.,
            if again {
                theme::AMBER_INK
            } else {
                theme::INK_3
            },
        ))
        .child(if again {
            tr("重新安装", "Install again")
        } else {
            tr("安装", "Install")
        })
        .on_click(cx.listener(move |this, _, _, cx| this.run_install_start(&start_id, cx)))
        .into_any_element()
}

/// 安装会话的呈现状态（行尾按钮与 meta 都看它）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum InstallState {
    /// 还没装过（或者没会话）。
    Idle,
    /// 正在装（含停止中）。
    Running,
    /// 装好了（成功退出）：按钮消失，meta 显示「依赖已安装」。
    Done,
    /// 装失败 / 用户中途停掉：`code` 是退出码（可能没有）。
    Failed(Option<i32>),
}

fn install_state(info: Option<&RunRowInfo>) -> InstallState {
    match info.map(|info| &info.status) {
        None => InstallState::Idle,
        Some(RunStatus::Starting) | Some(RunStatus::Running) | Some(RunStatus::Stopping) => {
            InstallState::Running
        }
        Some(RunStatus::Exited { code: Some(0), stopped }) if !*stopped => InstallState::Done,
        Some(RunStatus::Exited { code, .. }) => InstallState::Failed(*code),
        Some(RunStatus::Failed(_)) => InstallState::Failed(None),
    }
}

/// 行尾的操作按钮：未运行「▶ 运行」/ 已退出「▶ 重新运行」→ 运行中「■ 停止」。
fn row_action(
    target: &RunTarget,
    running: bool,
    again: bool,
    cx: &mut Context<App>,
) -> AnyElement {
    let id = SharedString::from(format!("run-row-btn-{}", target.id));
    if running {
        let stop_id = target.id.clone();
        return div()
            .id(id)
            .h(px(26.))
            .px(px(8.))
            .rounded(px(7.))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(5.))
            .flex_shrink_0()
            .cursor_pointer()
            .text_size(px(11.5))
            .line_height(relative(1.))
            .font_weight(ui::ui_medium())
            .bg(c(theme::RED_50))
            .text_color(c(theme::RED_INK))
            .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
            .child(ui::icon(IconName::Square, 9., theme::RED_INK))
            .child(tr("停止", "Stop"))
            .on_click(cx.listener(move |this, _, _, cx| this.run_target_stop(&stop_id, cx)))
            .into_any_element();
    }
    let start_id = target.id.clone();
    div()
        .id(id)
        .h(px(26.))
        .px(px(8.))
        .rounded(px(7.))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(5.))
        .flex_shrink_0()
        .cursor_pointer()
        .text_size(px(11.5))
        .line_height(relative(1.))
        .font_weight(ui::ui_medium())
        .when(!again, |s| {
            s.bg(c(theme::BRAND_50))
                .text_color(c(theme::BRAND_600))
                .hover(|s| s.bg(c(0xDBEAFE)))
        })
        .when(again, |s| {
            s.bg(c(theme::SURFACE))
                .border_1()
                .border_color(c(theme::LINE))
                .text_color(c(theme::INK_2))
                .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
        })
        .child(ui::icon(
            IconName::Play,
            9.,
            if again {
                theme::INK_2
            } else {
                theme::BRAND_600
            },
        ))
        .child(if again {
            tr("重新运行", "Run again")
        } else {
            tr("运行", "Run")
        })
        .on_click(cx.listener(move |this, _, window, cx| {
            this.run_target_start(&start_id, window, cx);
        }))
        .into_any_element()
}

/// 类型徽标（26×26，圆角 8）。
fn kind_badge(kind: RunTargetKind) -> Div {
    let (bg, fg) = match kind {
        RunTargetKind::Rust => (theme::AMBER_50, theme::AMBER_INK),
        RunTargetKind::Node => (theme::GREEN_50, theme::GREEN_INK),
        RunTargetKind::Java => (theme::RED_50, theme::RED_INK),
        RunTargetKind::MiniApp => (theme::BRAND_50, theme::BRAND_600),
    };
    let mut badge = div()
        .size(px(26.))
        .rounded(px(8.))
        .bg(c(bg))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0();
    badge = match kind {
        RunTargetKind::Rust => badge.child(ui::mono("RS", 10., fg)),
        RunTargetKind::Node => badge.child(ui::mono("JS", 10., fg)),
        RunTargetKind::Java => badge.child(ui::mono("JV", 10., fg)),
        RunTargetKind::MiniApp => badge.child(ui::icon(IconName::Play, 12., fg)),
    };
    badge
}

/// 状态文字：`(要不要转圈, 文案)`。深色终端底部的状态条用它（颜色由那边按
/// 终端调色板给）。
pub(crate) fn status_text(status: &RunStatus, elapsed_secs: u64) -> (bool, String) {
    match status {
        RunStatus::Starting => (true, tr("启动中", "Starting").to_string()),
        RunStatus::Running => (
            false,
            crate::trf!("运行中 · {}", "Running · {}", format_elapsed(elapsed_secs)),
        ),
        RunStatus::Stopping => (true, tr("停止中", "Stopping").to_string()),
        RunStatus::Exited { code, stopped } => {
            if *stopped {
                (false, tr("已停止", "Stopped").to_string())
            } else {
                match code {
                    Some(0) => (false, tr("已退出 · 0", "Exited · 0").to_string()),
                    Some(code) => (
                        false,
                        crate::trf!("失败 · 退出码 {}", "Failed · exit code {}", code),
                    ),
                    None => (false, tr("已退出", "Exited").to_string()),
                }
            }
        }
        RunStatus::Failed(_) => (false, tr("启动失败", "Failed to start").to_string()),
    }
}

/// 状态文字在浅色底上的颜色（运行面板的行内状态用它）。
fn status_color(status: &RunStatus) -> u32 {
    match status {
        RunStatus::Running => theme::GREEN_INK,
        RunStatus::Failed(_) => theme::RED_INK,
        // 用户自己停的、或者退出码是 0 的，都按「已停止 / 已退出」用中性色。
        RunStatus::Exited { code, stopped }
            if !stopped && matches!(code, Some(code) if *code != 0) =>
        {
            theme::RED_INK
        }
        _ => theme::INK_3,
    }
}

/// 状态文字 + 颜色：`(要不要转圈, 文案, 颜色)`。
fn status_badge(status: &RunStatus, elapsed_secs: u64) -> (bool, String, u32) {
    let (spinning, text) = status_text(status, elapsed_secs);
    (spinning, text, status_color(status))
}

/// 行内日志：深色终端块，显示最后 8 行（更高时块内滚动）。
fn log_block(info: &RunRowInfo, target_id: &str) -> AnyElement {
    let mut block = v_flex()
        .id(SharedString::from(format!("run-log-{target_id}")))
        .w_full()
        .rounded(px(8.))
        .bg(c(theme::TERM_BG))
        .px(px(10.))
        .py(px(8.))
        .gap(px(1.))
        .max_h(px(150.))
        .overflow_y_scroll();
    if let RunStatus::Failed(message) = &info.status {
        block = block.child(ui::mono(message.clone(), 10.5, theme::TERM_ERR));
    }
    if info.log.is_empty() {
        block = block.child(ui::mono(
            tr("（暂无输出）", "(no output yet)"),
            10.5,
            theme::TERM_DIM,
        ));
    }
    for line in &info.log {
        block = block.child(ui::mono(line.clone(), 10.5, theme::TERM_TEXT));
    }
    block.into_any_element()
}

/// `0:12` 这样的已运行时长。
fn format_elapsed(secs: u64) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}
