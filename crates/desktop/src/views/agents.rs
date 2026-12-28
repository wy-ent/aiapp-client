//! 设置 → 智能体：常用外部智能体预设、智能体档案的列表与编辑器。
//!
//! 顶部是「常用外部智能体」预设区（Codex、Claude Code…，一键添加，见
//! [`preset_panel`]）；下面左边是全部智能体（内置的通用助手 + 自定义档案 / 外部 CLI
//! 档案），右边是选中的那一份的字段：运行方式（内置模型 / 外部 CLI）、名称与标识色、
//! 模型型档案的模型 / 系统提示 / 可用工具 / 默认权限 / 技能，或外部 CLI 的可执行文件 /
//! 参数 / 工作目录 / 环境变量 / 超时 / 多轮会话 / 附加说明。
//!
//! 这里只读状态、把动作交回 `app/agents.rs`：输入框的值在「保存」时才读。

use gpui_kit::assets::IconName;
use gpui_kit::component::input::InputState;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::{App, AGENT_TOOLS};
use crate::chat::PermissionMode;
use crate::core::prefs::{self, AgentKind};
use crate::ui::theme;
use crate::ui::{self, c};

/// 一行：左边标签，右边控件（编辑器里的字段行）。
fn field_row(label: &'static str, control: AnyElement) -> AnyElement {
    h_flex()
        .w_full()
        .items_start()
        .gap(px(10.))
        .child(
            div()
                .w(px(92.))
                .flex_shrink_0()
                .pt(px(7.))
                .child(ui::t(label, 11.5, theme::INK_3)),
        )
        .child(div().flex_1().min_w_0().child(control))
        .into_any_element()
}

/// 小标题（一段的开头）。
fn section(title: &'static str) -> Div {
    div()
        .w_full()
        .pt(px(12.))
        .pb(px(8.))
        .child(ui::eyebrow(title, theme::INK_4))
}

/// 一段下面的小字提示。
fn hint(text: impl Into<SharedString>) -> Div {
    div()
        .pt(px(5.))
        .child(ui::t(text, 10.5, theme::INK_4))
}

/// 一个可选的小胶囊（模型 / 权限 / 技能 / 工具）。
fn pick_chip(
    id: (&'static str, usize),
    label: impl Into<SharedString>,
    on: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(24.))
        .px(px(8.))
        .rounded(px(999.))
        .border_1()
        .border_color(c(if on { theme::BRAND } else { theme::LINE }))
        .bg(c(if on { theme::BRAND_50 } else { theme::SURFACE }))
        .flex()
        .items_center()
        .gap(px(5.))
        .cursor_pointer()
        .text_size(px(11.5))
        .line_height(relative(1.))
        .text_color(c(if on { theme::BRAND_600 } else { theme::INK_2 }))
        .hover(|s| s.border_color(c(theme::BRAND)))
        .child(label.into())
}

/// 设置页的「智能体」整页：标题 + 左边的列表 + 右边的编辑器。
pub fn agents_page(app: &mut App, cx: &mut Context<App>) -> AnyElement {
    let header = h_flex()
        .w_full()
        .items_start()
        .gap(px(12.))
        .pb(px(14.))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(4.))
                .child(ui::tb(
                    crate::ui::i18n::tr("智能体", "Agents"),
                    16.,
                    theme::INK,
                    ui::ui_bold(),
                ))
                .child(ui::t(
                    crate::ui::i18n::tr(
                        "给对话挑一个干活的智能体：内置模型、自定义档案，或本机外部 CLI（Codex、Claude Code…）。",
                        "Pick who does the work in a chat: the built-in model, a custom profile, or a local external CLI (Codex, Claude Code…).",
                    ),
                    11.5,
                    theme::INK_3,
                )),
        )
        .child(
            ui::btn_primary(
                "agent-new",
                crate::ui::i18n::tr("＋ 新建智能体", "＋ New agent"),
            )
            .on_click(cx.listener(|this, _, window, cx| this.new_agent_draft(window, cx))),
        )
        .into_any_element();

    h_flex()
        .w_full()
        .items_start()
        .gap(px(14.))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(header)
                .child(preset_panel(app, cx))
                .child(
                    h_flex()
                        .w_full()
                        .items_start()
                        .gap(px(14.))
                        .child(agent_list(app, cx))
                        .child(agent_editor(app, cx)),
                ),
        )
        .into_any_element()
}

/// 预设卡片上的「添加」按钮：每个预设一个 id，所以不用 `ui::btn_outline`。
fn preset_add_button(index: usize, label: &'static str) -> Stateful<Div> {
    div()
        .id(("agent-preset-add", index))
        .h(px(26.))
        .px(px(10.))
        .flex()
        .items_center()
        .flex_shrink_0()
        .rounded(px(8.))
        .border_1()
        .border_color(c(theme::BRAND_50))
        .bg(c(theme::BRAND_50))
        .cursor_pointer()
        .text_size(px(11.5))
        .line_height(relative(1.))
        .text_color(c(theme::BRAND_600))
        .hover(|s| s.border_color(c(theme::BRAND)))
        .child(label)
}

/// 「常用外部智能体」预设区：一键把 Codex、Claude Code 这类外部 CLI 加进列表。
///
/// 每张卡显示可执行文件在不在本机（找不到时给出安装命令），点「添加」由
/// `App::add_agent_from_preset` 写一份填好参数的档案并选中它。
fn preset_panel(app: &App, cx: &mut Context<App>) -> AnyElement {
    let mut grid = h_flex()
        .w_full()
        .flex_wrap()
        .items_start()
        .gap(px(8.))
        .pt(px(11.));
    for (index, preset) in prefs::AGENT_PRESETS.iter().enumerate() {
        let preset = *preset;
        let added = app
            .prefs
            .agents
            .iter()
            .any(|agent| preset.matches(agent));
        let located = crate::agent::cli::locate(preset.program);
        let name_row = h_flex()
            .gap(px(6.))
            .items_center()
            .child(ui::tb(preset.name, 12., theme::INK, ui::ui_semibold()))
            .child(if located.is_some() {
                ui::pill(
                    crate::ui::i18n::tr("已安装", "Installed"),
                    theme::GREEN_50,
                    theme::GREEN_INK,
                )
            } else {
                ui::pill(
                    crate::ui::i18n::tr("未检测到", "Not found"),
                    theme::AMBER_50,
                    theme::AMBER_INK,
                )
            });
        let foot = match &located {
            Some(path) => path.display().to_string(),
            None => format!(
                "{} {}",
                crate::ui::i18n::tr("安装：", "Install:"),
                preset.install_hint()
            ),
        };
        let action = if added {
            h_flex()
                .flex_shrink_0()
                .pt(px(4.))
                .child(ui::t(
                    crate::ui::i18n::tr("✓ 已添加", "✓ Added"),
                    10.5,
                    theme::BRAND_600,
                ))
                .into_any_element()
        } else {
            preset_add_button(index, crate::ui::i18n::tr("添加", "Add"))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.add_agent_from_preset(preset, window, cx)
                }))
                .into_any_element()
        };
        let glyph: String = preset
            .name
            .chars()
            .find(|ch| !ch.is_whitespace())
            .map(|ch| ch.to_string())
            .unwrap_or_else(|| "?".to_string());
        grid = grid.child(
            h_flex()
                .w(px(248.))
                .items_start()
                .gap(px(9.))
                .p(px(9.))
                .rounded(px(10.))
                .border_1()
                .border_color(c(if added { theme::BRAND } else { theme::LINE }))
                .bg(c(if added { theme::BRAND_50 } else { theme::SURFACE_SOFT }))
                .child(ui::avatar(
                    SharedString::from(glyph),
                    30.,
                    preset.hue,
                    theme::SURFACE,
                ))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(4.))
                        .child(name_row)
                        .child(ui::mono(
                            format!("{} {}", preset.program, preset.args),
                            10.5,
                            theme::INK_2,
                        ))
                        .child(ui::t(foot, 10., theme::INK_4)),
                )
                .child(action),
        );
    }
    ui::card()
        .w_full()
        .p(px(12.))
        .mb(px(14.))
        .child(
            h_flex()
                .w_full()
                .gap(px(8.))
                .items_center()
                .child(ui::tb(
                    crate::ui::i18n::tr("常用外部智能体", "Common external agents"),
                    12.,
                    theme::INK,
                    ui::ui_semibold(),
                ))
                .child(ui::t(
                    crate::ui::i18n::tr(
                        "点「添加」把预填好参数的智能体加进列表，之后可按需微调",
                        "Click Add to put a pre-filled agent into the list; tweak it afterwards",
                    ),
                    10.5,
                    theme::INK_4,
                )),
        )
        .child(grid)
        .into_any_element()
}

/// 左边的智能体列表：内置的通用助手 + `prefs.agents` 里的档案。
fn agent_list(app: &App, cx: &mut Context<App>) -> AnyElement {
    let selected = app.settings_agent_selected.clone();
    let mut list = v_flex().w_full().gap(px(1.));
    let mut last_kind: Option<Option<AgentKind>> = None;
    for (index, choice) in app.agent_choices().into_iter().enumerate() {
        // 分组：内置 / 自定义（内置模型）/ 外部 CLI。
        let group = match (&choice.id, choice.kind) {
            (None, _) => None,
            (Some(_), AgentKind::Model) => Some(AgentKind::Model),
            (Some(_), AgentKind::Cli) => Some(AgentKind::Cli),
        };
        if last_kind != Some(group) {
            last_kind = Some(group);
            let label = match group {
                None => crate::ui::i18n::tr("内置", "Built in"),
                Some(AgentKind::Model) => crate::ui::i18n::tr("自定义", "Custom"),
                Some(AgentKind::Cli) => crate::ui::i18n::tr("外部 CLI", "External CLI"),
            };
            list = list.child(div().px(px(8.)).pt(px(10.)).pb(px(5.)).child(ui::eyebrow(
                label,
                theme::INK_4,
            )));
        }
        let is_selected = selected == choice.id;
        let glyph: String = choice
            .name
            .chars()
            .find(|ch| !ch.is_whitespace())
            .map(|ch| ch.to_string())
            .unwrap_or_else(|| "?".to_string());
        let badge = match (&choice.id, choice.kind) {
            (None, _) => Some((
                crate::ui::i18n::tr("默认", "Default"),
                theme::BRAND_50,
                theme::BRAND_600,
            )),
            (Some(_), AgentKind::Cli) => {
                Some((crate::ui::i18n::tr("外部 CLI", "External CLI"), theme::VIOLET_50, theme::VIOLET))
            }
            (Some(_), AgentKind::Model) => {
                Some((crate::ui::i18n::tr("自定义", "Custom"), theme::LINE_SOFT, theme::INK_3))
            }
        };
        let mut name_row = h_flex().gap(px(6.)).items_center().child(ui::tb(
            choice.name.clone(),
            12.,
            theme::INK,
            ui::ui_semibold(),
        ));
        if let Some((text, bg, fg)) = badge {
            name_row = name_row.child(ui::pill(text, bg, fg));
        }
        let mut sub_row = h_flex().gap(px(5.)).items_center().child(ui::t(
            choice.subtitle.clone(),
            10.5,
            theme::INK_3,
        ));
        if let Some(installed) = choice.installed {
            sub_row = sub_row.child(ui::t(
                if installed {
                    crate::ui::i18n::tr("· 已安装", "· installed")
                } else {
                    crate::ui::i18n::tr("· 未检测到", "· not found")
                },
                10.5,
                if installed { theme::GREEN_INK } else { theme::AMBER_INK },
            ));
        }
        let mut row = h_flex()
            .id(("agent-row", index))
            .w_full()
            .gap(px(9.))
            .items_center()
            .px(px(8.))
            .py(px(7.))
            .rounded(px(9.))
            .cursor_pointer()
            .when(is_selected, |s| s.bg(c(theme::BRAND_50)))
            .when(!is_selected, |s| s.hover(|h| h.bg(c(theme::SURFACE_SOFT))))
            .child(ui::avatar(SharedString::from(glyph), 30., choice.hue, theme::SURFACE))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(3.))
                    .child(name_row)
                    .child(sub_row),
            );
        if is_selected {
            row = row.child(ui::icon(IconName::Check, 13., theme::BRAND_600));
        }
        let id = choice.id.clone();
        list = list.child(row.on_click(cx.listener(move |this, _, window, cx| {
            this.select_agent_for_edit(id.as_deref(), window, cx);
        })));
    }

    // 还没有任何外部 CLI 档案时给一句引导（分组标题也在这儿补上，因为上面那一轮
    // 循环里没有 CLI 档案就不会渲染这个分组）。
    if !app
        .prefs
        .agents
        .iter()
        .any(|agent| agent.kind == AgentKind::Cli)
    {
        list = list
            .child(div().px(px(8.)).pt(px(10.)).pb(px(5.)).child(ui::eyebrow(
                crate::ui::i18n::tr("外部 CLI", "External CLI"),
                theme::INK_4,
            )))
            .child(div().px(px(8.)).pb(px(10.)).child(ui::t(
                crate::ui::i18n::tr(
                    "还没有外部 CLI 智能体。从上面的预设点「添加」，或「＋ 新建智能体」自己填。",
                    "No external CLI agent yet. Add one from the presets above, or fill in your own with ＋ New agent.",
                ),
                10.5,
                theme::INK_4,
            )));
    }

    div()
        .w(px(280.))
        .flex_shrink_0()
        .p(px(8.))
        .child(ui::card().w_full().p(px(4.)).child(list))
        .into_any_element()
}

/// 右边的编辑器：内置的通用助手只显示说明，自定义档案显示可改的字段。
fn agent_editor(app: &mut App, cx: &mut Context<App>) -> AnyElement {
    if app.settings_agent_selected.is_none() {
        return ui::card()
            .flex_1()
            .min_w_0()
            .p(px(16.))
            .child(
                v_flex()
                    .w_full()
                    .gap(px(8.))
                    .child(
                        h_flex()
                            .gap(px(10.))
                            .items_center()
                            .child(ui::avatar(
                                crate::ui::i18n::tr("通", "A"),
                                32.,
                                prefs::AGENT_HUES[0],
                                theme::SURFACE,
                            ))
                            .child(ui::tb(
                                crate::ui::i18n::tr("通用助手", "Assistant"),
                                13.,
                                theme::INK,
                                ui::ui_semibold(),
                            ))
                            .child(ui::pill(
                                crate::ui::i18n::tr("内置", "Built in"),
                                theme::BRAND_50,
                                theme::BRAND_600,
                            )),
                    )
                    .child(ui::t(
                        crate::ui::i18n::tr(
                            "内置的通用助手用对话里选的模型、权限与技能，工具集跟随对话设置。要自定义提示词、工具、模型或接入外部 CLI，就新建一个档案。",
                            "The built-in assistant uses the chat's model, permission and skills and follows the chat settings for tools. Create a profile to customise the prompt, tools or model, or to attach an external CLI.",
                        ),
                        11.5,
                        theme::INK_3,
                    ))
                    .child(
                        h_flex()
                            .gap(px(6.))
                            .pt(px(4.))
                            .child(
                                ui::btn_primary(
                                    "agent-new-from-builtin",
                                    crate::ui::i18n::tr("＋ 新建智能体", "＋ New agent"),
                                )
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.new_agent_draft(window, cx)
                                })),
                            ),
                    ),
            )
            .into_any_element();
    }

    let draft = app.settings_agent_draft.clone();
    let name_live = app.settings_agent_name.read(cx).value().to_string();
    let program_live = app.settings_agent_program.read(cx).value().to_string();
    let display_name = if name_live.trim().is_empty() {
        crate::ui::i18n::tr("新智能体", "New agent").to_string()
    } else {
        name_live.trim().to_string()
    };
    let glyph: String = display_name
        .chars()
        .find(|ch| !ch.is_whitespace())
        .map(|ch| ch.to_string())
        .unwrap_or_else(|| "?".to_string());
    let installed = matches!(draft.kind, AgentKind::Cli)
        && crate::agent::cli::locate(&program_live).is_some();

    let kind_badge = if matches!(draft.kind, AgentKind::Cli) {
        ui::pill(
            crate::ui::i18n::tr("外部 CLI", "External CLI"),
            theme::VIOLET_50,
            theme::VIOLET,
        )
    } else if app.settings_agent_new {
        ui::pill(
            crate::ui::i18n::tr("自定义", "Custom"),
            theme::LINE_SOFT,
            theme::INK_3,
        )
    } else {
        ui::pill(
            crate::ui::i18n::tr("自定义", "Custom"),
            theme::LINE_SOFT,
            theme::INK_3,
        )
    };

    let mut head = h_flex()
        .w_full()
        .gap(px(11.))
        .items_center()
        .px(px(16.))
        .py(px(13.))
        .child(ui::avatar(
            SharedString::from(glyph),
            36.,
            draft.hue,
            theme::SURFACE,
        ))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(3.))
                .child(
                    h_flex()
                        .gap(px(6.))
                        .items_center()
                        .child(ui::tb(
                            display_name,
                            13.,
                            theme::INK,
                            ui::ui_semibold(),
                        ))
                        .child(kind_badge)
                        .when(installed, |s| {
                            s.child(ui::pill(
                                crate::ui::i18n::tr("本机已安装", "Installed"),
                                theme::GREEN_50,
                                theme::GREEN_INK,
                            ))
                        }),
                )
                .child(ui::t(
                    if matches!(draft.kind, AgentKind::Cli) {
                        crate::ui::i18n::tr(
                            "命令行智能体 · 每条消息交给本机进程执行，界面照常显示输出",
                            "Command-line agent · each message runs a local process; output still shows in the chat",
                        )
                    } else {
                        crate::ui::i18n::tr(
                            "自定义档案 · 内置模型循环，换一份系统提示、工具与默认设置",
                            "Custom profile · the built-in model loop with your prompt, tools and defaults",
                        )
                    },
                    10.5,
                    theme::INK_3,
                )),
        )
        .child(
            h_flex()
                .gap(px(6.))
                .items_center()
                .child(
                    ui::btn_outline(
                        "agent-duplicate",
                        crate::ui::i18n::tr("复制一份", "Duplicate"),
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.duplicate_agent_draft(window, cx)
                    })),
                )
                .when(!app.settings_agent_new, |s| {
                    s.child(
                        ui::btn_ghost("agent-delete", crate::ui::i18n::tr("删除", "Delete"))
                            .text_color(c(theme::RED_INK))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(id) = this.settings_agent_selected.clone() {
                                    this.delete_agent(&id, cx);
                                }
                            })),
                    )
                }),
        );

    let mut body = v_flex().w_full().px(px(16.)).pb(px(12.));
    if let Some(notice) = app.settings_agent_notice.clone() {
        body = body.child(
            h_flex()
                .w_full()
                .gap(px(8.))
                .items_center()
                .mt(px(10.))
                .px(px(10.))
                .py(px(8.))
                .rounded(px(8.))
                .bg(c(theme::BRAND_50))
                .child(ui::t(notice, 11.5, theme::BRAND_600)),
        );
    }

    // ---- 基础 ----
    body = body.child(ui::hline(theme::LINE_SOFT)).child(section(
        crate::ui::i18n::tr("基础", "Basics"),
    ));
    body = body
        .child(field_row(
            crate::ui::i18n::tr("名称", "Name"),
            ui::field(
                &app.settings_agent_name,
                "agent-name",
                32.,
                theme::SURFACE,
                theme::LINE,
                theme::INK,
            )
            .into_any_element(),
        ))
        .child(field_row(
            crate::ui::i18n::tr("标识色", "Colour"),
            h_flex()
                .gap(px(7.))
                .items_center()
                .pt(px(6.))
                .children(prefs::AGENT_HUES.iter().enumerate().map(|(index, hue)| {
                    let hue = *hue;
                    let on = draft.hue == hue;
                    div()
                        .id(("agent-hue", index))
                        .size(px(18.))
                        .rounded(px(999.))
                        .bg(c(hue))
                        .border_2()
                        .border_color(c(if on { theme::BRAND } else { hue }))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| this.set_agent_hue(hue, cx)))
                }))
                .into_any_element(),
        ))
        .child(field_row(
            crate::ui::i18n::tr("简介", "Description"),
            ui::field(
                &app.settings_agent_desc,
                "agent-desc",
                32.,
                theme::SURFACE,
                theme::LINE,
                theme::INK,
            )
            .into_any_element(),
        ));

    // ---- 运行方式 ----
    body = body.child(section(crate::ui::i18n::tr("运行方式", "How it runs")));
    let kind_chip = |id: &'static str, kind: AgentKind, label: &'static str| -> Stateful<Div> {
        let on = draft.kind == kind;
        div()
            .id(id)
            .h(px(28.))
            .px(px(12.))
            .rounded(px(8.))
            .border_1()
            .border_color(c(if on { theme::BRAND } else { theme::LINE }))
            .bg(c(if on { theme::BRAND_50 } else { theme::SURFACE }))
            .flex()
            .items_center()
            .cursor_pointer()
            .text_size(px(11.5))
            .line_height(relative(1.))
            .text_color(c(if on { theme::BRAND_600 } else { theme::INK_2 }))
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| this.set_agent_kind(kind, cx)))
    };
    body = body.child(field_row(
        crate::ui::i18n::tr("类型", "Type"),
        v_flex()
            .w_full()
            .gap(px(2.))
            .child(
                h_flex()
                    .gap(px(6.))
                    .items_center()
                    .child(kind_chip(
                        "agent-kind-model",
                        AgentKind::Model,
                        crate::ui::i18n::tr("内置模型", "Built-in model"),
                    ))
                    .child(kind_chip(
                        "agent-kind-cli",
                        AgentKind::Cli,
                        crate::ui::i18n::tr("外部 CLI", "External CLI"),
                    )),
            )
            .child(hint(if matches!(draft.kind, AgentKind::Cli) {
                crate::ui::i18n::tr(
                    "选「外部 CLI」后，这条对话的每条消息都交给本机命令行智能体执行；权限由它自己把控。",
                    "With an external CLI, every message of the chat runs the local command-line agent; it manages its own permissions.",
                )
            } else {
                crate::ui::i18n::tr(
                    "选「内置模型」时，这条对话仍走客户端自己的模型循环，下面几段决定它看到什么、能做什么。",
                    "With the built-in model the chat still runs the client's own model loop; the sections below decide what it sees and can do.",
                )
            }))
            .into_any_element(),
    ));

    if matches!(draft.kind, AgentKind::Model) {
        body = body.child(model_sections(app, &draft, cx));
    } else {
        body = body.child(cli_sections(app, &draft, cx));
    }

    let foot = h_flex()
        .w_full()
        .gap(px(8.))
        .items_center()
        .px(px(16.))
        .py(px(11.))
        .bg(c(theme::SURFACE_SOFT))
        .child(ui::t(
            crate::ui::i18n::tr("保存后对下一条消息生效", "Takes effect on the next message after saving"),
            10.5,
            theme::INK_4,
        ))
        .child(div().flex_1())
        .child(
            ui::btn_outline("agent-cancel", crate::ui::i18n::tr("取消", "Cancel")).on_click(
                cx.listener(|this, _, window, cx| {
                    let selected = this.settings_agent_selected.clone();
                    // 新档案没存过：取消 = 回到内置的通用助手。
                    if this.settings_agent_new {
                        this.select_agent_for_edit(None, window, cx);
                    } else {
                        this.select_agent_for_edit(selected.as_deref(), window, cx);
                    }
                }),
            ),
        )
        .child(
            ui::btn_primary("agent-save", crate::ui::i18n::tr("保存", "Save"))
                .on_click(cx.listener(|this, _, window, cx| this.save_agent_draft(window, cx))),
        );

    ui::card()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .child(head)
        .child(ui::hline(theme::LINE))
        .child(body)
        .child(foot)
        .into_any_element()
}

/// 模型型档案的几段：模型 / 系统提示 / 可用工具 / 默认权限 / 技能。
fn model_sections(
    app: &App,
    draft: &prefs::AgentProfile,
    cx: &mut Context<App>,
) -> AnyElement {
    let mut body = v_flex().w_full();

    // ---- 模型 ----
    body = body.child(section(crate::ui::i18n::tr("模型", "Model")));
    let mut model_chips = h_flex().gap(px(5.)).flex_wrap().items_center();
    let follows = draft.model_id.is_none();
    model_chips = model_chips.child(
        pick_chip(
            ("agent-model", 0),
            crate::ui::i18n::tr("跟随对话里选的模型", "Follow the chat model"),
            follows,
        )
        .on_click(cx.listener(|this, _, _, cx| this.set_agent_model(None, None, cx))),
    );
    for (index, config) in app.prefs.models.iter().enumerate() {
        let label = format!("{} · {}", config.name, config.model);
        let on = draft.model_id.as_deref() == Some(config.id.as_str());
        let id = config.id.clone();
        model_chips = model_chips.child(
            pick_chip(("agent-model", index + 1), label, on).on_click(cx.listener(
                move |this, _, _, cx| this.set_agent_model(Some(&id), None, cx),
            )),
        );
    }
    body = body.child(field_row(
        crate::ui::i18n::tr("默认模型", "Default model"),
        v_flex()
            .w_full()
            .child(model_chips)
            .child(hint(crate::ui::i18n::tr(
                "点一项设为这个智能体的默认模型，再点一次取消指定。",
                "Click one to make it this agent's default model; click again to clear it.",
            )))
            .into_any_element(),
    ));

    // ---- 系统提示 ----
    body = body.child(section(crate::ui::i18n::tr("系统提示", "System prompt")));
    body = body.child(field_row(
        crate::ui::i18n::tr("附加说明", "Instructions"),
        v_flex()
            .w_full()
            .child(ui::textarea_box(
                &app.settings_agent_prompt,
                "agent-prompt",
                140.,
                theme::SURFACE,
                theme::LINE,
                theme::INK,
            ))
            .child(hint(crate::ui::i18n::tr(
                "追加在内置系统提示之后；项目规则、技能与连接器照常生效。",
                "Appended after the built-in system prompt; project rules, skills and connectors still apply.",
            )))
            .into_any_element(),
    ));

    // ---- 可用工具 ----
    body = body.child(section(crate::ui::i18n::tr("可用工具", "Tools")));
    let mut tools = h_flex().gap(px(6.)).flex_wrap().items_center();
    for (index, (name, desc)) in AGENT_TOOLS.iter().enumerate() {
        let on = !draft.tools_explicit
            || draft.tools.iter().any(|tool| tool == name);
        let name_owned = name.to_string();
        tools = tools.child(
            div()
                .id(("agent-tool", index))
                .h(px(26.))
                .px(px(9.))
                .rounded(px(8.))
                .border_1()
                .border_color(c(if on { theme::BRAND } else { theme::LINE }))
                .bg(c(if on { theme::BRAND_50 } else { theme::SURFACE }))
                .flex()
                .items_center()
                .gap(px(6.))
                .cursor_pointer()
                .when(on, |s| {
                    s.child(ui::icon(IconName::Check, 11., theme::BRAND_600))
                })
                .child(ui::mono(
                    *name,
                    11.,
                    if on { theme::BRAND_600 } else { theme::INK_2 },
                ))
                .child(ui::t(*desc, 10.5, theme::INK_4))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.toggle_agent_tool(&name_owned, cx)
                })),
        );
    }
    let mut tool_hint = h_flex().gap(px(8.)).items_center().pt(px(6.)).child(ui::t(
        if draft.tools_explicit {
            crate::ui::i18n::tr(
                "不勾选的工具，这个智能体看不到也不会尝试调用。",
                "Tools left unchecked are hidden from this agent and will not be called.",
            )
        } else {
            crate::ui::i18n::tr(
                "现在跟随默认工具集；点一下某项就按勾选的来。",
                "Currently following the default tool set; click an item to switch to a custom list.",
            )
        },
        10.5,
        theme::INK_4,
    ));
    if draft.tools_explicit {
        tool_hint = tool_hint.child(
            ui::btn_ghost(
                "agent-tools-reset",
                crate::ui::i18n::tr("恢复默认工具", "Reset to defaults"),
            )
            .h(px(24.))
            .px(px(8.))
            .on_click(cx.listener(|this, _, _, cx| this.reset_agent_tools(cx))),
        );
    }
    body = body.child(field_row(
        crate::ui::i18n::tr("工具", "Tools"),
        v_flex().w_full().child(tools).child(tool_hint).into_any_element(),
    ));

    // ---- 默认权限 ----
    body = body.child(section(crate::ui::i18n::tr("默认权限", "Default permission")));
    let permissions: [(Option<PermissionMode>, &'static str); 5] = [
        (None, crate::ui::i18n::tr("跟随对话", "Follow the chat")),
        (
            Some(PermissionMode::ReadOnly),
            crate::ui::i18n::tr("只读", "Read only"),
        ),
        (
            Some(PermissionMode::Ask),
            crate::ui::i18n::tr("每次询问", "Ask every time"),
        ),
        (
            Some(PermissionMode::AutoEdit),
            crate::ui::i18n::tr("自动编辑", "Auto edit"),
        ),
        (
            Some(PermissionMode::FullAccess),
            crate::ui::i18n::tr("完全访问", "Full access"),
        ),
    ];
    let mut perm_chips = h_flex().gap(px(5.)).flex_wrap().items_center();
    for (index, (permission, label)) in permissions.into_iter().enumerate() {
        let on = draft.permission == permission;
        perm_chips = perm_chips.child(
            pick_chip(("agent-perm", index), label, on).on_click(cx.listener(
                move |this, _, _, cx| this.set_agent_permission(permission, cx),
            )),
        );
    }
    body = body.child(field_row(
        crate::ui::i18n::tr("权限", "Permission"),
        v_flex()
            .w_full()
            .child(perm_chips)
            .child(hint(crate::ui::i18n::tr(
                "选中一个智能体时，这个默认权限会应用到那条对话上（对话里仍可临时改）。",
                "Picking this agent on a chat applies this permission to it (still switchable in the chat).",
            )))
            .into_any_element(),
    ));

    // ---- 技能 ----
    body = body.child(section(crate::ui::i18n::tr("技能", "Skills")));
    let catalog = crate::skill::catalog(app.skill_project_key().as_deref());
    let mut skill_chips = h_flex().gap(px(5.)).flex_wrap().items_center();
    if catalog.skills.is_empty() {
        skill_chips = skill_chips.child(ui::t(
            crate::ui::i18n::tr("还没有可选的技能", "No skills available yet"),
            10.5,
            theme::INK_4,
        ));
    }
    for (index, skill) in catalog.skills.iter().enumerate() {
        let on = draft.skills_explicit && draft.skills.iter().any(|id| id == &skill.id);
        let id = skill.id.clone();
        skill_chips = skill_chips.child(
            pick_chip(("agent-skill", index), skill.name.clone(), on)
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_agent_skill(&id, cx))),
        );
    }
    body = body.child(field_row(
        crate::ui::i18n::tr("技能", "Skills"),
        v_flex()
            .w_full()
            .child(skill_chips)
            .child(hint(if draft.skills_explicit {
                crate::ui::i18n::tr(
                    "选中一个智能体时，它挂的技能会替换那条对话里勾的技能。",
                    "Picking this agent replaces the chat's skills with the ones picked here.",
                )
            } else {
                crate::ui::i18n::tr(
                    "现在跟随对话里勾的技能；点一个技能就按这里的来。",
                    "Currently following the chat's skills; click a skill to use this list instead.",
                )
            }))
            .into_any_element(),
    ));

    body.into_any_element()
}

/// 外部 CLI 档案的几段：可执行文件 / 检测与测试 / 参数 / 工作目录 / 环境变量 /
/// 超时 / 多轮会话 / 附加说明。
fn cli_sections(
    app: &App,
    draft: &prefs::AgentProfile,
    cx: &mut Context<App>,
) -> AnyElement {
    let mut body = v_flex().w_full();

    // ---- 可执行文件 ----
    body = body.child(section(crate::ui::i18n::tr("外部 CLI", "External CLI")));
    let testing = app.settings_agent_testing;
    let mut program_row = h_flex().w_full().gap(px(6.)).items_center().child(
        div().flex_1().min_w_0().child(ui::field(
            &app.settings_agent_program,
            "agent-program",
            32.,
            theme::SURFACE,
            theme::LINE,
            theme::INK,
        )),
    );
    program_row = program_row.child(
        ui::btn_outline(
            "agent-cli-detect",
            if testing {
                crate::ui::i18n::tr("检测中…", "Checking…")
            } else {
                crate::ui::i18n::tr("重新检测", "Detect again")
            },
        )
        .h(px(32.))
        .on_click(cx.listener(|this, _, _, cx| this.check_agent_cli(false, cx))),
    );
    let mut program_col = v_flex().w_full().child(program_row);
    if let Some((ok, text)) = &app.settings_agent_status {
        program_col = program_col.child(
            h_flex()
                .w_full()
                .gap(px(8.))
                .items_center()
                .mt(px(8.))
                .px(px(10.))
                .py(px(8.))
                .rounded(px(8.))
                .bg(c(if *ok { theme::GREEN_50 } else { theme::AMBER_50 }))
                .child(ui::t(
                    text.clone(),
                    11.5,
                    if *ok { theme::GREEN_INK } else { theme::AMBER_INK },
                ))
                .child(div().flex_1())
                .child(
                    ui::btn_outline(
                        "agent-cli-test",
                        crate::ui::i18n::tr("测试连接", "Test"),
                    )
                    .h(px(26.))
                    .on_click(cx.listener(|this, _, _, cx| this.check_agent_cli(true, cx))),
                ),
        );
    } else {
        program_col = program_col.child(
            h_flex().w_full().pt(px(6.)).items_center().gap(px(8.)).child(ui::t(
                crate::ui::i18n::tr(
                    "在 PATH 里找这个可执行文件；找不到时填绝对路径",
                    "Looks this executable up on PATH; use an absolute path if it is not there",
                ),
                10.5,
                theme::INK_4,
            )),
        );
    }
    body = body.child(field_row(
        crate::ui::i18n::tr("可执行文件", "Executable"),
        program_col.into_any_element(),
    ));

    // ---- 参数 ----
    body = body.child(field_row(
        crate::ui::i18n::tr("参数", "Arguments"),
        v_flex()
            .w_full()
            .child(ui::field(
                &app.settings_agent_args,
                "agent-args",
                32.,
                theme::SURFACE,
                theme::LINE,
                theme::INK,
            ))
            .child(hint(crate::ui::i18n::tr(
                "写 {prompt} 时替换为这条消息；不写则把提示词从 stdin 传进去。",
                "Write {prompt} to substitute the message; otherwise the prompt goes to stdin.",
            )))
            .into_any_element(),
    ));

    // ---- 工作目录 ----
    body = body.child(field_row(
        crate::ui::i18n::tr("工作目录", "Working directory"),
        ui::field(
            &app.settings_agent_workdir,
            "agent-workdir",
            32.,
            theme::SURFACE,
            theme::LINE,
            theme::INK,
        )
        .into_any_element(),
    ));

    // ---- 环境变量 ----
    body = body.child(field_row(
        crate::ui::i18n::tr("环境变量", "Environment"),
        v_flex()
            .w_full()
            .child(ui::textarea_box(
                &app.settings_agent_env,
                "agent-env",
                64.,
                theme::SURFACE,
                theme::LINE,
                theme::INK,
            ))
            .child(hint(crate::ui::i18n::tr(
                "每行一个 KEY=VALUE，只传给这个外部 CLI",
                "One KEY=VALUE per line, passed only to this external CLI",
            )))
            .into_any_element(),
    ));

    // ---- 超时 ----
    body = body.child(field_row(
        crate::ui::i18n::tr("超时", "Timeout"),
        h_flex()
            .gap(px(6.))
            .items_center()
            .child(
                div().w(px(110.)).child(ui::field(
                    &app.settings_agent_timeout,
                    "agent-timeout",
                    32.,
                    theme::SURFACE,
                    theme::LINE,
                    theme::INK,
                )),
            )
            .child(ui::t(crate::ui::i18n::tr("秒", "seconds"), 11.5, theme::INK_3))
            .into_any_element(),
    ));

    // ---- 多轮会话 ----
    let remember = draft.cli.remember_session;
    body = body.child(field_row(
        crate::ui::i18n::tr("多轮会话", "Multi-turn"),
        v_flex()
            .w_full()
            .child(
                h_flex()
                    .gap(px(8.))
                    .items_center()
                    .child(
                        div()
                            .id("agent-remember")
                            .size(px(34.))
                            .h(px(19.))
                            .rounded(px(10.))
                            .bg(c(if remember { theme::BRAND } else { theme::LINE }))
                            .relative()
                            .cursor_pointer()
                            .child(
                                div()
                                    .absolute()
                                    .top(px(2.))
                                    .left(px(if remember { 17. } else { 2. }))
                                    .size(px(15.))
                                    .rounded(px(999.))
                                    .bg(c(theme::SURFACE)),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_agent_remember_session(cx)
                            })),
                    )
                    .child(ui::t(
                        crate::ui::i18n::tr("记住会话续跑", "Remember the session"),
                        12.,
                        theme::INK_2,
                    )),
            )
            .child(hint(crate::ui::i18n::tr(
                "把这条对话最近几轮的记录一起发给它，CLI 不用重开会话也能接上上下文。",
                "Sends the recent turns of this chat along with the message so the CLI can pick up the context.",
            )))
            .into_any_element(),
    ));

    // ---- 附加说明 ----
    body = body.child(field_row(
        crate::ui::i18n::tr("附加说明", "Extra instructions"),
        v_flex()
            .w_full()
            .child(ui::textarea_box(
                &app.settings_agent_prompt,
                "agent-cli-prompt",
                64.,
                theme::SURFACE,
                theme::LINE,
                theme::INK,
            ))
            .child(hint(crate::ui::i18n::tr(
                "随每条消息一起发过去（写在消息前面）",
                "Sent along with every message (prepended to it)",
            )))
            .into_any_element(),
    ));

    body.into_any_element()
}
