//! V3 / V4: remote Linux over SSH — host list and connection form (V3), and
//! the connected remote workspace with remote explorer, remote terminal,
//! port forwarding and session sidebar (V4).

use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::component::{h_flex, v_flex, Sizable};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::{App, LineKind, RemoteMainTab, RemoteScreen};
use crate::remote::ssh::TestReport;
use crate::core::prefs::{AuthMethod, HostConfig};
use crate::ui::theme;
use crate::ui::{self, c};

pub fn render(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    match app.remote.view {
        RemoteScreen::New => render_new(app, window, cx),
        RemoteScreen::Connected => render_connected(app, window, cx),
    }
}

fn term_color(kind: LineKind) -> u32 {
    match kind {
        LineKind::Normal => theme::TERM_TEXT,
        LineKind::Dim => theme::TERM_DIM,
        LineKind::Prompt => theme::TERM_PROMPT,
        LineKind::Ok => theme::TERM_OK,
        LineKind::Warn => theme::TERM_WARN,
        LineKind::Err => theme::TERM_ERR,
    }
}

fn file_icon(name: &str) -> IconName {
    if name.ends_with(".js") || name.ends_with(".html") || name.ends_with(".css") {
        IconName::FileCode
    } else {
        IconName::File
    }
}

fn active_pill(label: &str) -> AnyElement {
    h_flex()
        .h(px(20.))
        .px(px(8.))
        .rounded(px(999.))
        .bg(c(theme::GREEN_50))
        .gap(px(4.))
        .items_center()
        .flex_shrink_0()
        .child(ui::dot(theme::GREEN))
        .child(
            div()
                .text_size(px(11.))
                .line_height(relative(1.))
                .font_weight(ui::ui_medium())
                .text_color(c(theme::GREEN_INK))
                .child(label.to_string()),
        )
        .into_any_element()
}

// =========================================================================
// V3: host list + new SSH connection
// =========================================================================

fn render_new(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let left = new_host_list(app, window, cx);
    let center = new_form(app, window, cx);
    let right = new_info_aside();

    h_flex()
        .size_full()
        .items_stretch()
        .bg(c(theme::SURFACE))
        .child(left)
        .child(ui::vline(theme::LINE))
        .child(center)
        .child(ui::vline(theme::LINE))
        .child(right)
        .into_any_element()
}

fn new_host_list(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let filter = app.remote.filter.trim().to_lowercase();
    let selected = app.remote.selected_host.clone();
    let hosts: Vec<HostConfig> = app
        .prefs
        .hosts
        .iter()
        .filter(|h| {
            filter.is_empty()
                || h.name.to_lowercase().contains(&filter)
                || h.host.to_lowercase().contains(&filter)
                || h.user.to_lowercase().contains(&filter)
                || h.remote_dir.to_lowercase().contains(&filter)
        })
        .cloned()
        .collect();

    let header = h_flex()
        .h(px(34.))
        .w_full()
        .px(px(12.))
        .flex_shrink_0()
        .items_center()
        .border_b_1()
        .border_color(c(theme::LINE))
        .child(ui::tb(crate::ui::i18n::tr("主机", "Hosts"), 11.5, theme::INK_3, ui::ui_medium()))
        .child(div().flex_1())
        .child(
            div()
                .id("remote-add-host")
                .h(px(22.))
                .px(px(6.))
                .rounded(px(5.))
                .flex()
                .items_center()
                .cursor_pointer()
                .text_size(px(11.))
                .font_weight(ui::ui_medium())
                .text_color(c(theme::BRAND_600))
                .hover(|s| s.bg(c(theme::BRAND_50)))
                .child(crate::ui::i18n::tr("+ 添加", "+ Add"))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.remote_select_host(None, window, cx);
                })),
        );

    let search = div()
        .w_full()
        .px(px(10.))
        .pt(px(8.))
        .pb(px(4.))
        .child(
            h_flex()
                .h(px(30.))
                .w_full()
                .gap(px(6.))
                .px(px(8.))
                .rounded(px(7.))
                .bg(c(theme::SURFACE_SOFT))
                .border_1()
                .border_color(c(theme::LINE))
                .items_center()
                .child(ui::icon(IconName::Search, 12., theme::INK_4))
                .child(
                    div().flex_1().min_w_0().child(
                        Input::new(&app.remote.filter_input)
                            .id("remote-filter")
                            .appearance(false)
                            .bordered(false)
                            .h(px(28.))
                            .w_full()
                            .px(px(2.))
                            .text_size(px(12.))
                            .text_color(c(theme::INK)),
                    ),
                ),
        );

    let mut list = v_flex()
        .id("host-list")
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scroll()
        .py(px(4.))
        .gap(px(2.));

    if hosts.is_empty() {
        list = list.child(
            div().px(px(14.)).py(px(8.)).child(ui::t(
                if filter.is_empty() {
                    crate::ui::i18n::tr("还没有保存的主机", "No saved hosts yet")
                } else {
                    crate::ui::i18n::tr("没有匹配的主机", "No matching hosts")
                },
                11.,
                theme::INK_4,
            )),
        );
    }

    for (index, host) in hosts.into_iter().enumerate() {
        let is_selected = selected.as_deref() == Some(host.name.as_str());
        let name = host.name.clone();
        let available = host.last_system.as_deref().is_some_and(|s| !s.is_empty());
        let row = h_flex()
            .id(("host-item", index))
            .mx(px(6.))
            .px(px(8.))
            .py(px(7.))
            .rounded(px(8.))
            .gap(px(8.))
            .items_center()
            .cursor_pointer()
            .when(is_selected, |s| s.bg(c(theme::BRAND_50)))
            .when(!is_selected, |s| s.hover(|h| h.bg(c(theme::SURFACE_SOFT))))
            .child(
                div()
                    .size(px(28.))
                    .rounded(px(7.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .bg(c(if is_selected {
                        theme::BRAND_50
                    } else {
                        theme::SURFACE_SOFT
                    }))
                    .child(ui::icon(
                        IconName::Server,
                        14.,
                        if is_selected {
                            theme::BRAND_600
                        } else {
                            theme::INK_3
                        },
                    )),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    .child(
                        div()
                            .w_full()
                            .overflow_hidden()
                            .child(ui::tb(host.name.clone(), 12.5, theme::INK, ui::ui_medium())),
                    )
                    .child(
                        div()
                            .w_full()
                            .overflow_hidden()
                            .child(ui::t(host.summary(), 10.5, theme::INK_4)),
                    ),
            )
            .when(available, |s| {
                s.child(ui::pill(crate::ui::i18n::tr("可用", "Available"), theme::GREEN_50, theme::GREEN_INK))
            })
            .when(!available, |s| {
                s.child(ui::pill(crate::ui::i18n::tr("空闲", "Idle"), theme::SURFACE_SOFT, theme::INK_3))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.remote_select_host(Some(name.clone()), window, cx);
            }));
        list = list.child(row);
    }

    // "新建连接" row is always present at the end of the host list.
    let new_selected = selected.is_none();
    list = list.child(
        h_flex()
            .id("remote-new-connection")
            .mx(px(6.))
            .px(px(8.))
            .py(px(7.))
            .rounded(px(8.))
            .gap(px(8.))
            .items_center()
            .cursor_pointer()
            .when(new_selected, |s| s.bg(c(theme::BRAND_50)))
            .when(!new_selected, |s| s.hover(|h| h.bg(c(theme::SURFACE_SOFT))))
            .child(
                div()
                    .size(px(28.))
                    .rounded(px(7.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .bg(c(if new_selected {
                        theme::BRAND_50
                    } else {
                        theme::SURFACE_SOFT
                    }))
                    .child(ui::icon(
                        IconName::Plus,
                        14.,
                        if new_selected {
                            theme::BRAND_600
                        } else {
                            theme::INK_3
                        },
                    )),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    .child(ui::tb(crate::ui::i18n::tr("新建连接", "New connection"), 12.5, theme::INK, ui::ui_medium()))
                    .child(ui::t(crate::ui::i18n::tr("SSH · 密钥或密码", "SSH · key or password"), 10.5, theme::INK_4)),
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.remote_select_host(None, window, cx);
            })),
    );

    let note = v_flex()
        .mx(px(10.))
        .mb(px(10.))
        .p(px(10.))
        .rounded(px(8.))
        .bg(c(theme::SURFACE_SOFT))
        .border_1()
        .border_color(c(theme::LINE_SOFT))
        .gap(px(3.))
        .flex_shrink_0()
        .child(
            h_flex()
                .gap(px(5.))
                .items_center()
                .child(ui::icon(IconName::KeyRound, 12., theme::BRAND_600))
                .child(ui::tb(crate::ui::i18n::tr("SSH 密钥", "SSH key"), 11.5, theme::INK, ui::ui_medium())),
        )
        .child(ui::mono("~/.ssh/id_ed25519", 10., theme::INK_3))
        .child(ui::t(crate::ui::i18n::tr("已加载 ssh-agent", "ssh-agent loaded"), 10.5, theme::INK_4));

    let _ = window;
    v_flex()
        .w(px(264.))
        .h_full()
        .flex_shrink_0()
        .bg(c(theme::SURFACE))
        .child(header)
        .child(search)
        .child(list)
        .child(note)
        .into_any_element()
}

fn labeled_field(label: &str, hint: Option<&str>, control: Div) -> AnyElement {
    let mut head = h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .child(ui::tb(
            label.to_string(),
            11.5,
            theme::INK_2,
            ui::ui_medium(),
        ));
    if let Some(hint) = hint {
        head = head.child(ui::t(hint.to_string(), 10.5, theme::INK_4));
    }
    v_flex()
        .flex_1()
        .min_w_0()
        .gap(px(5.))
        .child(head)
        .child(control)
        .into_any_element()
}

fn auth_tab(
    id: &'static str,
    method: AuthMethod,
    current: AuthMethod,
    cx: &mut Context<App>,
) -> Stateful<Div> {
    let active = method == current;
    div()
        .id(id)
        .h(px(28.))
        .px(px(12.))
        .rounded(px(6.))
        .flex()
        .items_center()
        .cursor_pointer()
        .text_size(px(11.5))
        .line_height(relative(1.))
        .font_weight(ui::ui_medium())
        .when(active, |s| {
            s.bg(c(theme::SURFACE))
                .text_color(c(theme::BRAND_600))
                .border_1()
                .border_color(c(theme::LINE))
        })
        .when(!active, |s| {
            s.text_color(c(theme::INK_3))
                .hover(|h| h.text_color(c(theme::INK)))
        })
        .child(method.label())
        .on_click(cx.listener(move |this, _, _, cx| {
            this.remote.auth = method;
            this.remote.test_report = None;
            this.remote.test_error = None;
            cx.notify();
        }))
}

fn new_form(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let auth = app.remote.auth;
    let testing = app.remote.testing;
    let report: Option<TestReport> = app.remote.test_report.clone();
    let error = app.remote.test_error.clone();
    let last_result = app.remote.last_result.clone();
    let dir_value = app.remote.dir.read(cx).value().to_string();
    // 左侧列表选中的那台主机就是正在编辑的那台；`None` = 新建连接。
    let editing = app.remote.selected_host.clone();

    let mut form = v_flex()
        .w_full()
        .max_w(px(640.))
        .p(px(20.))
        .gap(px(12.))
        .child(
            v_flex()
                .gap(px(3.))
                .child(ui::tb(
                    if editing.is_some() {
                        crate::ui::i18n::tr("编辑 SSH 连接", "Edit SSH connection")
                    } else {
                        crate::ui::i18n::tr("新建 SSH 连接", "New SSH connection")
                    },
                    17.,
                    theme::INK,
                    ui::ui_semibold(),
                ))
                .child(ui::t(
                    if editing.is_some() {
                        crate::ui::i18n::tr("保存会覆盖这台主机，不会新增；改了连接名称会同步迁移已保存的远程项目。", "Saving overwrites this host instead of adding a new one; renaming also migrates the saved remote projects.")
                    } else {
                        crate::ui::i18n::tr("连接到远程 Linux，把项目目录、终端与 Git 工作区放到远端运行。", "Connect to a remote Linux host and run project files, terminal and Git workspace remotely.")
                    },
                    12.,
                    theme::INK_3,
                )),
        )
        .child(
            h_flex()
                .w_full()
                .gap(px(12.))
                .items_start()
                .child(labeled_field(
                    crate::ui::i18n::tr("连接名称", "Connection name"),
                    None,
                    ui::field(
                        &app.remote.name,
                        "remote-name",
                        32.,
                        theme::SURFACE_SOFT,
                        theme::LINE,
                        theme::INK,
                    ),
                ))
                .child(labeled_field(
                    crate::ui::i18n::tr("主机地址", "Host address"),
                    Some(crate::ui::i18n::tr("IP 或域名", "IP or domain")),
                    ui::field(
                        &app.remote.host,
                        "remote-host",
                        32.,
                        theme::SURFACE_SOFT,
                        theme::LINE,
                        theme::INK,
                    ),
                ))
                .child(
                    div().w(px(92.)).child(labeled_field(
                        crate::ui::i18n::tr("端口", "Port"),
                        None,
                        ui::field(
                            &app.remote.port,
                            "remote-port",
                            32.,
                            theme::SURFACE_SOFT,
                            theme::LINE,
                            theme::INK,
                        ),
                    )),
                ),
        )
        .child(
            h_flex()
                .w_full()
                .gap(px(12.))
                .items_start()
                .child(labeled_field(
                    crate::ui::i18n::tr("用户名", "Username"),
                    None,
                    ui::field(
                        &app.remote.user,
                        "remote-user",
                        32.,
                        theme::SURFACE_SOFT,
                        theme::LINE,
                        theme::INK,
                    ),
                ))
                .child(labeled_field(
                    crate::ui::i18n::tr("远程工作目录", "Remote working directory"),
                    None,
                    ui::field(
                        &app.remote.dir,
                        "remote-dir",
                        32.,
                        theme::SURFACE_SOFT,
                        theme::LINE,
                        theme::INK,
                    ),
                )),
        );

    // Authentication method segmented control.
    form = form.child(
        v_flex()
            .w_full()
            .gap(px(5.))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(ui::tb(
                        crate::ui::i18n::tr("认证方式", "Authentication"),
                        11.5,
                        theme::INK_2,
                        ui::ui_medium(),
                    ))
                    .child(ui::t(
                        crate::ui::i18n::tr("密钥优先；密码只保存在本机凭据库", "Key preferred; passwords are stored only in the local credential store"),
                        10.5,
                        theme::INK_4,
                    )),
            )
            .child(
                h_flex()
                    .gap(px(2.))
                    .p(px(3.))
                    .rounded(px(8.))
                    .bg(c(theme::SURFACE_SOFT))
                    .border_1()
                    .border_color(c(theme::LINE))
                    .items_center()
                    .child(auth_tab(
                        "remote-auth-key",
                        AuthMethod::Key,
                        auth,
                        cx,
                    ))
                    .child(auth_tab(
                        "remote-auth-password",
                        AuthMethod::Password,
                        auth,
                        cx,
                    ))
                    .child(auth_tab(
                        "remote-auth-agent",
                        AuthMethod::Agent,
                        auth,
                        cx,
                    )),
            ),
    );

    match auth {
        AuthMethod::Key => {
            form = form.child(
                h_flex()
                    .w_full()
                    .gap(px(8.))
                    .items_end()
                    .child(labeled_field(
                        crate::ui::i18n::tr("私钥路径", "Private key path"),
                        Some(crate::ui::i18n::tr("不随项目代码提交", "Not committed with project code")),
                        ui::field(
                            &app.remote.key_path,
                            "remote-key-path",
                            32.,
                            theme::SURFACE_SOFT,
                            theme::LINE,
                            theme::INK,
                        ),
                    ))
                    .child(
                        div()
                            .id("remote-choose-key")
                            .h(px(32.))
                            .px(px(10.))
                            .rounded(px(7.))
                            .bg(c(theme::SURFACE))
                            .border_1()
                            .border_color(c(theme::LINE))
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .flex_shrink_0()
                            .cursor_pointer()
                            .text_size(px(12.))
                            .text_color(c(theme::INK_2))
                            .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
                            .child(ui::icon(IconName::KeyRound, 12., theme::INK_3))
                            .child(crate::ui::i18n::tr("选择文件", "Choose file")),
                    ),
            );
        }
        AuthMethod::Password => {
            form = form.child(
                h_flex()
                    .w_full()
                    .gap(px(12.))
                    .items_start()
                    .child(labeled_field(
                        crate::ui::i18n::tr("密码", "password"),
                        Some(crate::ui::i18n::tr("仅保存在本机凭据库", "Stored only in the local credential store")),
                        ui::field(
                            &app.remote.password,
                            "remote-password",
                            32.,
                            theme::SURFACE_SOFT,
                            theme::LINE,
                            theme::INK,
                        ),
                    )),
            );
        }
        AuthMethod::Agent => {
            form = form.child(
                div()
                    .w_full()
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(c(theme::SURFACE_SOFT))
                    .border_1()
                    .border_color(c(theme::LINE))
                    .child(ui::t(
                        crate::ui::i18n::tr("ssh-agent：请先在本机执行 ssh-add ~/.ssh/id_ed25519，连接时会复用已加载的密钥。", "ssh-agent: run ssh-add ~/.ssh/id_ed25519 locally first; the loaded key will be reused on connect."),
                        11.5,
                        theme::INK_3,
                    )),
            );
        }
    }

    // Connection test card.
    let mut test_card = v_flex()
        .w_full()
        .p(px(12.))
        .rounded(px(10.))
        .bg(c(theme::SURFACE_SOFT))
        .border_1()
        .border_color(c(theme::LINE))
        .gap(px(8.));

    if testing {
        test_card = test_card.child(
            h_flex()
                .gap(px(6.))
                .items_center()
                .child(ui::spinning_icon(
                    IconName::LoaderCircle,
                    13.,
                    theme::BRAND_600,
                ))
                .child(ui::tb(
                    crate::ui::i18n::tr("正在测试连接…", "Testing connection…"),
                    12.,
                    theme::INK_2,
                    ui::ui_medium(),
                )),
        );
    } else if let Some(report) = &report {
        let auth_label = match auth {
            AuthMethod::Key => crate::ui::i18n::tr("密钥认证", "Key authentication"),
            AuthMethod::Password => crate::ui::i18n::tr("密码认证", "Password authentication"),
            AuthMethod::Agent => crate::ui::i18n::tr("ssh-agent 认证", "ssh-agent authentication"),
        };
        let mut chips = h_flex().w_full().gap(px(6.)).items_center().flex_wrap();
        for chip in &report.chips {
            chips = chips.child(
                div()
                    .h(px(22.))
                    .px(px(8.))
                    .rounded(px(6.))
                    .bg(c(theme::SURFACE))
                    .border_1()
                    .border_color(c(theme::LINE))
                    .flex()
                    .items_center()
                    .text_size(px(10.5))
                    .line_height(relative(1.))
                    .text_color(c(theme::INK_2))
                    .child(chip.clone()),
            );
        }
        test_card = test_card
            .child(
                h_flex()
                    .gap(px(6.))
                    .items_center()
                    .child(ui::icon(IconName::CircleCheck, 13., theme::GREEN_INK))
                    .child(ui::tb(
                        crate::trf!("连接测试通过 · {} ms", "Connection test passed · {} ms", report.latency_ms),
                        12.,
                        theme::GREEN_INK,
                        ui::ui_medium(),
                    )),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap(px(12.))
                    .items_center()
                    .child(test_step(crate::ui::i18n::tr("SSH 握手", "SSH handshake")))
                    .child(test_step(auth_label))
                    .child(test_step(crate::ui::i18n::tr("环境检测", "Environment check"))),
            )
            .child(chips);
    } else if let Some(err) = &error {
        test_card = test_card.child(
            h_flex()
                .w_full()
                .gap(px(6.))
                .items_start()
                .child(ui::icon(IconName::CircleAlert, 13., theme::RED_INK))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.5))
                        .line_height(relative(1.45))
                        .text_color(c(theme::RED_INK))
                        .child(err.clone()),
                )
                .child(crate::chat::live::feedback_copy_chip(
                    "remote-test-error-copy",
                    err.clone(),
                    cx,
                )),
        );
    } else {
        test_card = test_card.child(
            h_flex()
                .gap(px(6.))
                .items_center()
                .child(ui::icon(IconName::Info, 13., theme::INK_4))
                .child(ui::t(
                    crate::ui::i18n::tr("填写主机信息后点击「测试连接」，通过后才能保存并连接。", "Fill in the host details and click Test connection; you can save and connect after it passes."),
                    11.5,
                    theme::INK_4,
                )),
        );
    }
    form = form.child(test_card);

    if let Some(result) = &last_result {
        let (bg, fg, msg) = match result {
            Ok(m) => (theme::GREEN_50, theme::GREEN_INK, m.clone()),
            Err(m) => (theme::RED_50, theme::RED_INK, m.clone()),
        };
        form = form.child(
            h_flex()
                .w_full()
                .items_start()
                .gap(px(6.))
                .p(px(9.))
                .rounded(px(8.))
                .bg(c(bg))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.5))
                        .line_height(relative(1.45))
                        .text_color(c(fg))
                        .child(msg.clone()),
                )
                .child(crate::chat::live::feedback_copy_chip(
                    "remote-new-result-copy",
                    msg,
                    cx,
                )),
        );
    }

    // Actions.
    let can_connect = report.is_some();
    let test_label = if testing {
        crate::ui::i18n::tr("测试中…", "Testing…")
    } else if report.is_some() {
        crate::ui::i18n::tr("重新测试", "Retest")
    } else {
        crate::ui::i18n::tr("测试连接", "Test connection")
    };
    let mut connect = div()
        .id("remote-connect")
        .h(px(32.))
        .px(px(14.))
        .rounded(px(7.))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .flex_shrink_0()
        .text_size(px(12.5))
        .line_height(relative(1.))
        .font_weight(ui::ui_medium())
        .child(crate::ui::i18n::tr("保存并连接", "Save & connect"));
    if can_connect {
        connect = connect
            .bg(c(theme::BRAND))
            .text_color(c(theme::SURFACE))
            .cursor_pointer()
            .hover(|s| s.bg(c(theme::BRAND_600)))
            .on_click(cx.listener(|this, _, window, cx| {
                this.remote_connect(window, cx);
            }));
    } else {
        connect = connect
            .bg(c(theme::LINE_SOFT))
            .text_color(c(theme::INK_4));
    }

    let mut actions = h_flex()
        .w_full()
        .gap(px(8.))
        .items_center()
        .pt(px(2.))
        .child(
            ui::btn_outline("remote-test", test_label)
                .h(px(32.))
                .px(px(14.))
                .on_click(cx.listener(|this, _, window, cx| {
                    if !this.remote.testing {
                        this.remote_test(window, cx);
                    }
                })),
        )
        .child(connect);
    // 删除只在编辑已保存的主机时出现：新建态没有可删的东西。
    if editing.is_some() {
        actions = actions.child(
            div()
                .id("remote-delete-host")
                .h(px(32.))
                .px(px(12.))
                .rounded(px(7.))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .cursor_pointer()
                .text_size(px(12.5))
                .line_height(relative(1.))
                .font_weight(ui::ui_medium())
                .text_color(c(theme::RED_INK))
                .hover(|s| s.bg(c(theme::RED_50)))
                .child(crate::ui::i18n::tr("删除主机", "Delete host"))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.remote_delete_host(window, cx);
                })),
        );
    }
    form = form.child(actions.child(div().flex_1()).child(
        div()
            .max_w(px(160.))
            .overflow_hidden()
            .child(ui::t(
                crate::trf!("目录：{dir_value}", "Directory: {dir_value}"),
                10.5,
                theme::INK_4,
            )),
    ));

    let _ = window;
    div()
        .id("remote-form-scroll")
        .flex_1()
        .min_w_0()
        .h_full()
        .overflow_y_scroll()
        .child(form)
        .into_any_element()
}

fn test_step(label: &str) -> AnyElement {
    h_flex()
        .gap(px(4.))
        .items_center()
        .child(ui::icon(IconName::Check, 11., theme::GREEN_INK))
        .child(ui::t(label.to_string(), 11., theme::INK_2))
        .into_any_element()
}

fn new_info_aside() -> AnyElement {
    let cards: [(&str, IconName, &str); 4] = [
        (
            crate::ui::i18n::tr("读写远程目录", "Read/write remote files"),
            IconName::FolderOpen,
            crate::ui::i18n::tr("文件树直接浏览远端工作目录，保存即写回远端。", "Browse the remote working directory in the file tree; saving writes back to remote."),
        ),
        (
            crate::ui::i18n::tr("远程终端", "Remote terminal"),
            IconName::Terminal,
            crate::ui::i18n::tr("在主窗口底部打开远端 Shell，断开连接自动结束会话。", "Opens a remote shell at the bottom of the main window; disconnecting ends the session."),
        ),
        (
            crate::ui::i18n::tr("远端 Git", "Remote Git"),
            IconName::GitBranch,
            crate::ui::i18n::tr("暂存、提交与推送都在远程 Linux 上执行，不需要本地克隆。", "Stage, commit and push run on the remote Linux host; no local clone needed."),
        ),
        (
            crate::ui::i18n::tr("端口转发与按需预览", "Port forwarding & on-demand preview"),
            IconName::Monitor,
            crate::ui::i18n::tr("远程服务端口转发到本机；预览窗口只在打开时启动 WebView，关闭即释放内存。", "Forward remote service ports locally; preview windows start WebView only while open and free memory on close."),
        ),
    ];

    let mut body = v_flex()
        .id("remote-info-scroll")
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scroll()
        .p(px(12.))
        .gap(px(10.));
    for (title, icon, desc) in cards {
        body = body.child(
            h_flex()
                .w_full()
                .gap(px(9.))
                .items_start()
                .child(
                    div()
                        .size(px(28.))
                        .rounded(px(7.))
                        .bg(c(theme::BRAND_50))
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .child(ui::icon(icon, 14., theme::BRAND_600)),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(ui::tb(title, 12., theme::INK, ui::ui_medium()))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .line_height(relative(1.45))
                                .text_color(c(theme::INK_3))
                                .child(desc),
                        ),
                ),
        );
    }

    body = body
        .child(
            h_flex()
                .w_full()
                .gap(px(6.))
                .items_start()
                .p(px(9.))
                .rounded(px(8.))
                .bg(c(theme::GREEN_50))
                .child(ui::icon(IconName::Lock, 12., theme::GREEN_INK))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.))
                        .line_height(relative(1.45))
                        .text_color(c(theme::GREEN_INK))
                        .child(crate::ui::i18n::tr("私钥与密码仅保存在本机，不会上传到 aiapp 服务器。", "Keys and passwords stay local and are never uploaded to aiapp servers.")),
                ),
        )
        .child(ui::t(
            crate::ui::i18n::tr("连接信息可同步写入 ~/.ssh/config（可选）；工作区元数据保存在本机 ~/.config/aiapp。", "Connection info can optionally be written to ~/.ssh/config; workspace metadata is stored locally in ~/.config/aiapp."),
            10.5,
            theme::INK_4,
        ));

    v_flex()
        .w(px(340.))
        .h_full()
        .flex_shrink_0()
        .bg(c(theme::SURFACE))
        .child(
            h_flex()
                .h(px(40.))
                .w_full()
                .px(px(14.))
                .gap(px(7.))
                .flex_shrink_0()
                .items_center()
                .border_b_1()
                .border_color(c(theme::LINE))
                .child(ui::icon(IconName::Globe, 14., theme::BRAND_600))
                .child(ui::tb(
                    crate::ui::i18n::tr("远程工作区将自动完成", "Remote workspace will be ready automatically"),
                    12.5,
                    theme::INK,
                    ui::ui_semibold(),
                )),
        )
        .child(body)
        .into_any_element()
}

// =========================================================================
// V4: connected remote workspace
// =========================================================================

fn render_connected(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let left = remote_explorer(app, window, cx);
    let center = remote_main(app, window, cx);
    let right = remote_session_aside(app, window, cx);

    h_flex()
        .size_full()
        .items_stretch()
        .bg(c(theme::SURFACE))
        .child(left)
        .child(ui::vline(theme::LINE))
        .child(center)
        .child(ui::vline(theme::LINE))
        .child(right)
        .into_any_element()
}

fn remote_explorer(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let host = app.remote.session_host.clone();
    let entries = app.remote.entries.clone();
    let entries_error = app.remote.entries_error.clone();
    let selected_file = app.remote.selected_file.clone();
    let remote_dir = host
        .as_ref()
        .map(|h| h.remote_dir.clone())
        .unwrap_or_else(|| "~".to_string());
    let folder = remote_dir
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("workspace")
        .to_string();

    let mut panel = v_flex()
        .w(px(256.))
        .h_full()
        .flex_shrink_0()
        .bg(c(theme::SURFACE))
        .child(
            h_flex()
                .h(px(34.))
                .w_full()
                .px(px(12.))
                .flex_shrink_0()
                .border_b_1()
                .border_color(c(theme::LINE))
                .child(ui::tb(
                    crate::ui::i18n::tr("远程资源管理器", "Remote explorer"),
                    11.5,
                    theme::INK_3,
                    ui::ui_medium(),
                )),
        );

    if let Some(host) = &host {
        panel = panel.child(
            h_flex()
                .mx(px(10.))
                .my(px(8.))
                .p(px(8.))
                .rounded(px(8.))
                .bg(c(theme::SURFACE_SOFT))
                .border_1()
                .border_color(c(theme::LINE))
                .gap(px(8.))
                .items_center()
                .flex_shrink_0()
                .child(
                    div()
                        .size(px(28.))
                        .rounded(px(7.))
                        .bg(c(theme::BRAND_50))
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .child(ui::icon(IconName::Server, 14., theme::BRAND_600)),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(1.))
                        .child(
                            div()
                                .w_full()
                                .overflow_hidden()
                                .child(ui::tb(
                                    host.name.clone(),
                                    12.5,
                                    theme::INK,
                                    ui::ui_medium(),
                                )),
                        )
                        .child(
                            div()
                                .w_full()
                                .overflow_hidden()
                                .child(ui::t(
                                    crate::trf!("{} · 已连接", "{} · connected", host.endpoint()),
                                    10.5,
                                    theme::INK_4,
                                )),
                        ),
                )
                .child(ui::dot(theme::GREEN)),
        );
    }

    panel = panel.child(
        h_flex()
            .w_full()
            .px(px(10.))
            .py(px(7.))
            .gap(px(6.))
            .items_center()
            .flex_shrink_0()
            .child(ui::icon(IconName::FolderOpen, 14., theme::BRAND_600))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(ui::tb(folder, 12.5, theme::INK, ui::ui_medium())),
            )
            .child(ui::pill(crate::ui::i18n::tr("远程", "Remote"), theme::SURFACE_SOFT, theme::INK_3)),
    );

    let mut tree = v_flex()
        .id("remote-tree")
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scroll()
        .py(px(2.));

    if let Some(err) = &entries_error {
        tree = tree.child(div().px(px(12.)).py(px(6.)).child(
            crate::chat::live::copyable_text(
                "remote-entries-error-copy",
                err.clone(),
                11.,
                theme::RED_INK,
                cx,
            ),
        ));
    }
    if entries.is_empty() && entries_error.is_none() {
        tree = tree.child(
            div().px(px(12.)).py(px(6.)).child(ui::t(crate::ui::i18n::tr("目录为空或尚未加载", "Directory is empty or not loaded yet"), 11., theme::INK_4)),
        );
    }

    for (index, entry) in entries.into_iter().enumerate() {
        let is_selected = !entry.is_dir
            && selected_file.as_deref() == Some(entry.path.as_str());
        let icon = if entry.is_dir {
            IconName::Folder
        } else {
            file_icon(&entry.name)
        };
        let path = entry.path.clone();
        let row = h_flex()
            .id(("remote-entry", index))
            .h(px(26.))
            .w_full()
            .pl(px(10. + 14. * entry.depth as f32))
            .pr(px(8.))
            .gap(px(6.))
            .items_center()
            .when(!entry.is_dir, |s| s.cursor_pointer())
            .when(is_selected, |s| s.bg(c(theme::BRAND_50)))
            .when(!is_selected, |s| s.hover(|h| h.bg(c(theme::SURFACE_SOFT))))
            .child(ui::icon(
                icon,
                13.,
                if is_selected {
                    theme::BRAND_600
                } else {
                    theme::INK_4
                },
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(ui::t(
                        entry.name.clone(),
                        12.,
                        if is_selected {
                            theme::BRAND_600
                        } else {
                            theme::INK_2
                        },
                    )),
            );
        let row = if entry.is_dir {
            row
        } else {
            row.on_click(cx.listener(move |this, _, _, cx| {
                this.remote_open_file(&path, cx);
            }))
        };
        tree = tree.child(row);
    }
    panel = panel.child(tree);

    panel = panel.child(
        v_flex()
            .mx(px(10.))
            .mb(px(10.))
            .p(px(10.))
            .rounded(px(8.))
            .bg(c(theme::SURFACE_SOFT))
            .border_1()
            .border_color(c(theme::LINE_SOFT))
            .gap(px(3.))
            .flex_shrink_0()
            .child(
                h_flex()
                    .gap(px(5.))
                    .items_center()
                    .child(ui::icon(IconName::Globe, 12., theme::BRAND_600))
                    .child(ui::tb(crate::ui::i18n::tr("工作区路径", "Workspace path"), 11.5, theme::INK, ui::ui_medium())),
            )
            .child(
                div()
                    .w_full()
                    .overflow_hidden()
                    .child(ui::mono(remote_dir, 10., theme::INK_3)),
            ),
    );

    let _ = window;
    panel.into_any_element()
}

fn remote_main(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let current_tab = app.remote.remote_tab;
    let selected_file = app.remote.selected_file.clone();
    let file_content = app.remote.file_content.clone();
    let host = app.remote.session_host.clone();
    let forwards: Vec<(u16, u16)> = app
        .remote
        .forwards
        .iter()
        .map(|f| (f.local_port, f.remote_port))
        .collect();
    let forward_note = app.remote.forward_note.clone();
    let term_lines = app.remote.term_lines.clone();
    let last_result = app.remote.last_result.clone();

    // Tabs bar.
    let mut tabs = h_flex()
        .h(px(34.))
        .w_full()
        .flex_shrink_0()
        .bg(c(theme::SURFACE_SOFT))
        .border_b_1()
        .border_color(c(theme::LINE))
        .items_center()
        .gap(px(1.));
    let term_active = current_tab == RemoteMainTab::Terminal;
    tabs = tabs.child(
        h_flex()
            .id("remote-tab-terminal")
            .relative()
            .h(px(34.))
            .px(px(10.))
            .gap(px(6.))
            .items_center()
            .cursor_pointer()
            .when(term_active, |s| s.bg(c(theme::SURFACE)))
            .when(!term_active, |s| s.hover(|h| h.bg(c(theme::SURFACE))))
            .child(ui::icon(
                IconName::Terminal,
                12.,
                if term_active {
                    theme::BRAND_600
                } else {
                    theme::INK_4
                },
            ))
            .child(ui::t(
                crate::ui::i18n::tr("终端", "Terminal"),
                12.,
                if term_active {
                    theme::BRAND_600
                } else {
                    theme::INK_3
                },
            ))
            .when(term_active, |s| {
                s.child(
                    div()
                        .absolute()
                        .left_0()
                        .bottom(px(0.))
                        .h(px(2.))
                        .w_full()
                        .bg(c(theme::BRAND)),
                )
            })
            .on_click(cx.listener(|this, _, _, cx| {
                this.remote.remote_tab = RemoteMainTab::Terminal;
                cx.notify();
            })),
    );
    if let Some(path) = &selected_file {
        let file_active = current_tab == RemoteMainTab::File;
        tabs = tabs.child(
            h_flex()
                .id("remote-tab-file")
                .relative()
                .h(px(34.))
                .px(px(10.))
                .gap(px(6.))
                .items_center()
                .cursor_pointer()
                .when(file_active, |s| s.bg(c(theme::SURFACE)))
                .when(!file_active, |s| s.hover(|h| h.bg(c(theme::SURFACE))))
                .child(ui::icon(
                    IconName::FileCode,
                    12.,
                    if file_active {
                        theme::BRAND_600
                    } else {
                        theme::INK_4
                    },
                ))
                .child(ui::t(
                    path.clone(),
                    12.,
                    if file_active {
                        theme::BRAND_600
                    } else {
                        theme::INK_3
                    },
                ))
                .when(file_active, |s| {
                    s.child(
                        div()
                            .absolute()
                            .left_0()
                            .bottom(px(0.))
                            .h(px(2.))
                            .w_full()
                            .bg(c(theme::BRAND)),
                    )
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.remote.remote_tab = RemoteMainTab::File;
                    cx.notify();
                })),
        );
    }

    // Port forwarding bar.
    let mut portbar = h_flex()
        .h(px(34.))
        .w_full()
        .flex_shrink_0()
        .px(px(12.))
        .gap(px(8.))
        .items_center()
        .border_b_1()
        .border_color(c(theme::LINE))
        .child(ui::icon(IconName::Globe, 12., theme::INK_4))
        .child(ui::tb(crate::ui::i18n::tr("端口转发", "Port forwarding"), 11.5, theme::INK_3, ui::ui_medium()));
    if forwards.is_empty() {
        let note_text = forward_note.clone().unwrap_or_else(|| crate::ui::i18n::tr("尚未转发端口 · 远端服务打印 localhost 端口时自动登记", "No forwarded ports yet · localhost ports printed by remote services are registered automatically").to_string());
        portbar = portbar.child(
            h_flex()
                .flex_1()
                .min_w_0()
                .gap(px(4.))
                .items_start()
                .child(div().min_w_0().child(ui::t(note_text.clone(), 11., theme::INK_4)))
                .child(crate::chat::live::feedback_copy_chip(
                    "remote-forward-note-copy",
                    note_text,
                    cx,
                )),
        );
    } else {
        let joined = forwards
            .iter()
            .map(|(local, remote)| format!("127.0.0.1:{local} → localhost:{remote}"))
            .collect::<Vec<_>>()
            .join("  ·  ");
        portbar = portbar
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(ui::mono(joined, 11., theme::INK_2)),
            )
            .child(active_pill(crate::ui::i18n::tr("活跃", "Active")));
    }
    if forwards.is_empty() {
        portbar = portbar.child(div().flex_1());
    }

    // Optional last_result banner.
    let mut banner: Option<AnyElement> = None;
    if let Some(result) = &last_result {
        let (bg, fg, msg, icon) = match result {
            Ok(m) => (
                theme::GREEN_50,
                theme::GREEN_INK,
                m.clone(),
                IconName::CircleCheck,
            ),
            Err(m) => (
                theme::RED_50,
                theme::RED_INK,
                m.clone(),
                IconName::CircleAlert,
            ),
        };
        banner = Some(
            h_flex()
                .w_full()
                .flex_shrink_0()
                .gap(px(6.))
                .items_start()
                .px(px(12.))
                .py(px(7.))
                .bg(c(bg))
                .child(ui::icon(icon, 13., fg))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.5))
                        .line_height(relative(1.4))
                        .text_color(c(fg))
                        .child(msg.clone()),
                )
                .child(crate::chat::live::feedback_copy_chip(
                    "remote-session-result-copy",
                    msg,
                    cx,
                ))
                .into_any_element(),
        );
    }

    // Main content.
    let content: AnyElement = match current_tab {
        RemoteMainTab::Terminal => {
            let user = host.as_ref().map(|h| h.user.clone()).unwrap_or_default();
            let host_name = host.as_ref().map(|h| h.host.clone()).unwrap_or_default();
            let dir = host
                .as_ref()
                .map(|h| h.remote_dir.clone())
                .unwrap_or_default();

            let mut body = v_flex()
                .id("remote-term-body")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scroll()
                .px(px(14.))
                .py(px(10.))
                .gap(px(1.));
            for line in &term_lines {
                body = body.child(
                    div()
                        .w_full()
                        .font_family(theme::mono_font())
                        .text_size(px(12.))
                        .line_height(relative(1.7))
                        .text_color(c(term_color(line.kind)))
                        .child(line.text.clone()),
                );
            }

            let bar = h_flex()
                .h(px(30.))
                .w_full()
                .flex_shrink_0()
                .px(px(6.))
                .gap(px(2.))
                .items_center()
                .bg(c(theme::TERM_BAR))
                .border_b_1()
                .border_color(c(theme::TERM_SELECTED))
                .child(
                    div()
                        .h(px(24.))
                        .px(px(10.))
                        .rounded(px(5.))
                        .flex()
                        .items_center()
                        .bg(c(theme::TERM_SELECTED))
                        .text_size(px(11.5))
                        .line_height(relative(1.))
                        .font_weight(ui::ui_medium())
                        .text_color(c(theme::TERM_TEXT))
                        .child(crate::ui::i18n::tr("远程终端", "Remote terminal")),
                )
                .child(
                    div()
                        .h(px(24.))
                        .px(px(10.))
                        .flex()
                        .items_center()
                        .text_size(px(11.5))
                        .text_color(c(theme::TERM_DIM))
                        .child(crate::ui::i18n::tr("输出", "Output")),
                )
                .child(
                    div()
                        .h(px(24.))
                        .px(px(10.))
                        .flex()
                        .items_center()
                        .text_size(px(11.5))
                        .text_color(c(theme::TERM_DIM))
                        .child(crate::ui::i18n::tr("问题", "Problems")),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .pr(px(6.))
                        .font_family(theme::mono_font())
                        .text_size(px(10.5))
                        .text_color(c(theme::TERM_DIM))
                        .child(format!("{user}@{host_name}")),
                );

            let input_row = h_flex()
                .h(px(36.))
                .w_full()
                .flex_shrink_0()
                .px(px(12.))
                .gap(px(6.))
                .items_center()
                .bg(c(theme::TERM_BG))
                .border_t_1()
                .border_color(c(theme::TERM_SELECTED))
                .child(
                    div()
                        .flex_shrink_0()
                        .font_family(theme::mono_font())
                        .text_size(px(11.5))
                        .text_color(c(theme::TERM_PROMPT))
                        .child(format!("{user}@{host_name}:{dir}$")),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(px(26.))
                        .flex()
                        .items_center()
                        .rounded(px(5.))
                        .bg(c(theme::TERM_BAR))
                        .px(px(6.))
                        .child(
                            Input::new(&app.remote.term_input)
                                .id("remote-term-input")
                                .appearance(false)
                                .bordered(false)
                                .h(px(26.))
                                .w_full()
                                .px(px(4.))
                                .text_size(px(12.))
                                .text_color(c(theme::TERM_TEXT)),
                        ),
                );

            v_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .bg(c(theme::TERM_BG))
                .child(bar)
                .child(body)
                .child(input_row)
                .into_any_element()
        }
        RemoteMainTab::File => {
            let path = selected_file.unwrap_or_default();
            let mut file_body = v_flex()
                .id("remote-file-scroll")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scroll()
                .p(px(12.));
            match &file_content {
                Some(text) => {
                    for line in text.lines() {
                        file_body = file_body.child(
                            div()
                                .w_full()
                                .font_family(theme::mono_font())
                                .text_size(px(11.5))
                                .line_height(relative(1.55))
                                .text_color(c(theme::INK_2))
                                .whitespace_nowrap()
                                .child(line.to_string()),
                        );
                    }
                }
                None => {
                    file_body = file_body
                        .child(ui::t(crate::ui::i18n::tr("尚未读取远程文件", "No remote file loaded yet"), 12., theme::INK_4));
                }
            }
            let copy_text = file_content.clone().unwrap_or_default();
            v_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .bg(c(theme::SURFACE))
                .child(
                    h_flex()
                        .h(px(32.))
                        .w_full()
                        .flex_shrink_0()
                        .px(px(12.))
                        .gap(px(8.))
                        .items_center()
                        .border_b_1()
                        .border_color(c(theme::LINE))
                        .child(ui::icon(IconName::FileCode, 12., theme::INK_4))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .child(ui::mono(path, 11.5, theme::INK_2)),
                        )
                        .when(!copy_text.is_empty(), |s| {
                            s.child(crate::chat::live::feedback_copy_chip(
                                "remote-file-content-copy",
                                copy_text,
                                cx,
                            ))
                        })
                        .child(ui::t(crate::ui::i18n::tr("只读 · 来自远程", "Read-only · from remote"), 10.5, theme::INK_4)),
                )
                .child(file_body)
                .into_any_element()
        }
    };

    let _ = window;
    let mut main = v_flex()
        .flex_1()
        .min_w_0()
        .h_full()
        .child(tabs)
        .child(portbar);
    if let Some(banner) = banner {
        main = main.child(banner);
    }
    main.child(content).into_any_element()
}

fn sess_row(label: &'static str, value: String, mono: bool) -> AnyElement {
    let mut v = div().max_w(px(190.)).overflow_hidden();
    if mono {
        v = v.child(ui::mono(value, 11., theme::INK));
    } else {
        v = v
            .text_size(px(11.5))
            .text_color(c(theme::INK))
            .font_weight(ui::ui_medium())
            .child(value);
    }
    h_flex()
        .w_full()
        .h(px(26.))
        .items_center()
        .justify_between()
        .gap(px(8.))
        .child(ui::t(label, 11.5, theme::INK_3))
        .child(v)
        .into_any_element()
}

fn section_title(label: &'static str) -> AnyElement {
    div()
        .w_full()
        .pb(px(4.))
        .child(ui::eyebrow(label, theme::INK_4))
        .into_any_element()
}

fn remote_session_aside(
    app: &mut App,
    window: &mut Window,
    cx: &mut Context<App>,
) -> AnyElement {
    let host = app.remote.session_host.clone();
    let report = app.remote.session_report.clone();
    let forward_note = app.remote.forward_note.clone();
    let forwards: Vec<(u16, u16)> = app
        .remote
        .forwards
        .iter()
        .map(|f| (f.local_port, f.remote_port))
        .collect();
    let branch = app
        .git
        .status
        .branch
        .clone()
        .unwrap_or_else(|| app.prefs.default_branch.clone());
    let ahead = app.git.status.ahead;
    let has_git = app.git.status.is_repo;

    let endpoint = host
        .as_ref()
        .map(|h| h.endpoint())
        .unwrap_or_else(|| "—".to_string());
    let system = report
        .as_ref()
        .map(|r| r.system.clone())
        .unwrap_or_else(|| "Linux".to_string());
    let arch = report
        .as_ref()
        .map(|r| if r.arch.is_empty() { "—".to_string() } else { r.arch.clone() })
        .unwrap_or_else(|| "—".to_string());
    let latency = report
        .as_ref()
        .map(|r| format!("{} ms", r.latency_ms))
        .unwrap_or_else(|| "—".to_string());

    let mut body = v_flex()
        .id("remote-session-body")
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scroll()
        .p(px(12.))
        .gap(px(14.));

    // Connection info.
    body = body
        .child(section_title(crate::ui::i18n::tr("连接信息", "Connection info")))
        .child(sess_row(crate::ui::i18n::tr("主机", "Hosts"), endpoint, true))
        .child(sess_row(crate::ui::i18n::tr("系统", "System"), system, false))
        .child(sess_row(crate::ui::i18n::tr("延迟", "Latency"), latency, false))
        .child(sess_row(crate::ui::i18n::tr("架构", "Architecture"), arch, false))
        .child(sess_row(crate::ui::i18n::tr("内存", "Memory"), "—".to_string(), false))
        .child(
            h_flex()
                .id("remote-open-project")
                .w_full()
                .h(px(32.))
                .rounded(px(7.))
                .bg(c(theme::BRAND_600))
                .hover(|s| s.bg(c(0x1D4ED8)))
                .cursor_pointer()
                .gap(px(6.))
                .items_center()
                .justify_center()
                .text_size(px(12.))
                .line_height(relative(1.))
                .font_weight(ui::ui_medium())
                .text_color(c(theme::SURFACE))
                .child(ui::icon(IconName::FolderPlus, 12., theme::SURFACE))
                .child(crate::ui::i18n::tr("打开为项目", "Open as project"))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.remote_open_as_project(window, cx);
                })),
        );

    // Port forwarding.
    let mut pf = v_flex().w_full().gap(px(6.));
    if forwards.is_empty() {
        let note_text = forward_note
            .clone()
            .unwrap_or_else(|| crate::ui::i18n::tr("暂无端口转发", "No port forwarding yet").to_string());
        pf = pf.child(
            h_flex()
                .w_full()
                .gap(px(4.))
                .items_start()
                .child(div().flex_1().min_w_0().child(ui::t(note_text.clone(), 11.5, theme::INK_4)))
                .child(crate::chat::live::feedback_copy_chip(
                    "remote-aside-forward-note-copy",
                    note_text,
                    cx,
                )),
        );
    } else {
        for (local, remote) in &forwards {
            pf = pf.child(
                h_flex()
                    .w_full()
                    .gap(px(6.))
                    .items_center()
                    .justify_between()
                    .child(ui::mono(
                        format!("{local} → localhost:{remote}"),
                        11.,
                        theme::INK_2,
                    ))
                    .child(active_pill(crate::ui::i18n::tr("活跃", "Active"))),
            );
        }
    }
    pf = pf
        .child(
            div()
                .pt(px(2.))
                .text_size(px(11.))
                .line_height(relative(1.45))
                .text_color(c(theme::INK_4))
                .child(crate::ui::i18n::tr("预览停靠在内容区右侧：打开时才启动 WebView，关闭即释放内存。", "The preview docks on the right of the content area: the WebView starts on open and memory is freed on close.")),
        )
        .child(
            h_flex()
                .id("remote-open-preview")
                .w_full()
                .h(px(30.))
                .rounded(px(7.))
                .bg(c(theme::BRAND_50))
                .hover(|s| s.bg(c(0xDBEAFE)))
                .cursor_pointer()
                .gap(px(6.))
                .items_center()
                .justify_center()
                .text_size(px(12.))
                .line_height(relative(1.))
                .font_weight(ui::ui_medium())
                .text_color(c(theme::BRAND_600))
                .child(ui::icon(IconName::ExternalLink, 12., theme::BRAND_600))
                .child(crate::ui::i18n::tr("在右侧预览", "Preview docked right"))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_preview(window, cx);
                })),
        );
    body = body
        .child(section_title(crate::ui::i18n::tr("端口转发", "Port forwarding")))
        .child(pf);

    // Git section.
    let sync_text = if !has_git {
        crate::ui::i18n::tr("未检测到仓库", "No repository detected").to_string()
    } else if ahead > 0 {
        crate::trf!("↑{ahead} 待推送", "↑{ahead} to push")
    } else {
        crate::ui::i18n::tr("已与远端同步", "In sync with remote").to_string()
    };
    let sync_color = if !has_git {
        theme::INK_4
    } else if ahead > 0 {
        theme::AMBER_INK
    } else {
        theme::GREEN_INK
    };
    body = body
        .child(section_title("Git"))
        .child(sess_row(crate::ui::i18n::tr("分支", "Branch"), branch, true))
        .child(
            h_flex()
                .w_full()
                .h(px(26.))
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(ui::t(crate::ui::i18n::tr("同步", "Sync"), 11.5, theme::INK_3))
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(ui::ui_medium())
                        .text_color(c(sync_color))
                        .child(sync_text),
                ),
        )
        .child(
            h_flex()
                .id("remote-open-git")
                .gap(px(6.))
                .items_center()
                .cursor_pointer()
                .text_size(px(12.))
                .text_color(c(theme::INK_2))
                .hover(|s| s.text_color(c(theme::BRAND_600)))
                .child(ui::icon(IconName::GitBranch, 12., theme::INK_3))
                .child(crate::ui::i18n::tr("打开 Git 面板", "Open Git panel"))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.dev_tab = crate::app::DevTab::Git;
                    this.activity = crate::app::Activity::Git;
                    this.refresh_git(window, cx);
                })),
        );

    let _ = window;
    v_flex()
        .w(px(300.))
        .h_full()
        .flex_shrink_0()
        .bg(c(theme::SURFACE_SOFT))
        .child(
            h_flex()
                .h(px(40.))
                .w_full()
                .px(px(12.))
                .gap(px(7.))
                .flex_shrink_0()
                .items_center()
                .border_b_1()
                .border_color(c(theme::LINE))
                .child(ui::icon(IconName::Cpu, 14., theme::BRAND_600))
                .child(ui::tb(crate::ui::i18n::tr("远程会话", "Remote session"), 12.5, theme::INK, ui::ui_semibold()))
                .child(active_pill(crate::ui::i18n::tr("正常", "Normal"))),
        )
        .child(body)
        .into_any_element()
}
