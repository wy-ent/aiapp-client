//! V1: developer workbench — 200px explorer, tabbed code editor, 190px
//! resizable dark terminal and the 292px "aiapp AI" panel.

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Editor, GutterStyle, Input};
use gpui_kit::component::resizable::{resizable_panel, v_resizable};
use gpui_kit::component::{h_flex, v_flex, Sizable};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::{App, LineKind, Role, TermTab};
use crate::theme;
use crate::ui::{self, c};

const EXPLORER_W: f32 = 200.;
const AI_W: f32 = 292.;
const TERM_H: f32 = 190.;

pub fn render(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let explorer = explorer_panel(app, window, cx);
    let center = center_area(app, window, cx);
    let ai = ai_panel(app, window, cx);

    h_flex()
        .size_full()
        .items_stretch()
        .bg(c(theme::SURFACE))
        .child(explorer)
        .child(ui::vline(theme::LINE))
        .child(center)
        .child(ui::vline(theme::LINE))
        .child(ai)
        .into_any_element()
}

// -------------------------------------------------------------------------
// Explorer
// -------------------------------------------------------------------------

fn file_icon(name: &str) -> IconName {
    if name.ends_with(".js") || name.ends_with(".html") || name.ends_with(".css") {
        IconName::FileCode
    } else {
        IconName::File
    }
}

fn explorer_panel(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let folder_name = app.ws.folder_name.clone();
    let is_remote = app.ws.remote.is_some();
    let tree_error = app.ws.tree_error.clone();
    let active_rel = app
        .ws
        .tabs
        .get(app.ws.active_tab)
        .map(|t| t.rel.clone());

    // Snapshot what each row needs before attaching listeners.
    let rows: Vec<(String, String, bool, usize, Option<char>, bool)> = app
        .ws
        .tree
        .iter()
        .map(|node| {
            let expanded = node.is_dir && app.ws.expanded.contains(&node.rel);
            (
                node.rel.clone(),
                node.name.clone(),
                node.is_dir,
                node.depth,
                node.status,
                expanded,
            )
        })
        .collect();

    let changed = app.git.status.changed_count();

    let mut panel = v_flex()
        .w(px(EXPLORER_W))
        .h_full()
        .flex_shrink_0()
        .bg(c(theme::SURFACE));

    panel = panel
        .child(
            h_flex()
                .h(px(34.))
                .w_full()
                .px(px(12.))
                .flex_shrink_0()
                .border_b_1()
                .border_color(c(theme::LINE))
                .child(ui::tb(crate::i18n::tr("资源管理器", "Explorer"), 11.5, theme::INK_3, ui::ui_medium())),
        )
        .child(
            h_flex()
                .w_full()
                .px(px(10.))
                .py(px(8.))
                .gap(px(6.))
                .items_center()
                .flex_shrink_0()
                .child(ui::icon(IconName::FolderOpen, 14., theme::BRAND_600))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .child(ui::tb(folder_name, 12.5, theme::INK, ui::ui_medium())),
                )
                .child(ui::pill(
                    if is_remote {
                        crate::i18n::tr("远程", "Remote")
                    } else {
                        crate::i18n::tr("本地", "Local")
                    },
                    theme::SURFACE_SOFT,
                    theme::INK_3,
                )),
        );

    let mut tree = v_flex()
        .id("explorer-tree")
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scroll()
        .py(px(2.));

    if let Some(err) = &tree_error {
        // A failed listing (e.g. SSH error) must not look like an empty folder.
        tree = tree.child(
            div().px(px(12.)).py(px(6.)).child(
                div()
                    .text_size(px(11.))
                    .line_height(relative(1.45))
                    .text_color(c(theme::RED_INK))
                    .child(err.clone()),
            ),
        );
    } else if rows.is_empty() {
        tree = tree.child(
            div().px(px(12.)).py(px(6.)).child(ui::t(
                if is_remote {
                    crate::i18n::tr(
                        "远程目录为空（.git / node_modules / target 等已隐藏）",
                        "The remote directory is empty (.git / node_modules / target are hidden)",
                    )
                } else {
                    crate::i18n::tr("目录为空", "This directory is empty")
                },
                11.,
                theme::INK_4,
            )),
        );
    }

    for (index, (rel, name, is_dir, depth, status, expanded)) in rows.into_iter().enumerate() {
        let active = !is_dir && active_rel.as_deref() == Some(rel.as_str());
        let icon = if is_dir {
            if expanded {
                IconName::FolderOpen
            } else {
                IconName::Folder
            }
        } else {
            file_icon(&name)
        };
        let icon_color = if is_dir {
            theme::INK_3
        } else if active {
            theme::BRAND_600
        } else {
            theme::INK_4
        };

        let mut row = ui::h_flex()
            .id(("tree-row", index))
            .h(px(26.))
            .w_full()
            .pl(px(10. + 14. * depth as f32))
            .pr(px(8.))
            .gap(px(6.))
            .items_center()
            .cursor_pointer()
            .when(active, |s| s.bg(c(theme::BRAND_50)))
            .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
            .child(ui::icon(icon, 13., icon_color))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(ui::t(
                        name,
                        12.,
                        if active { theme::BRAND_600 } else { theme::INK_2 },
                    )),
            );

        if let Some(letter) = status {
            row = row.child(
                div()
                    .text_size(px(11.))
                    .font_weight(ui::ui_semibold())
                    .text_color(theme::git_status_color(letter))
                    .child(letter.to_string()),
            );
        }
        if is_dir {
            row = row.child(ui::icon(
                if expanded {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                },
                11.,
                theme::INK_4,
            ));
        }

        let row = if is_dir {
            row.on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_dir(&rel, cx);
            }))
        } else {
            row.on_click(cx.listener(move |this, _, window, cx| {
                this.open_file(&rel, window, cx);
            }))
        };
        tree = tree.child(row);
    }
    panel = panel.child(tree);

    // "AI 已修改" note pinned at the bottom of the explorer.
    let note = if changed > 0 {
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
                    .child(ui::icon(IconName::Sparkles, 12., theme::BRAND_600))
                    .child(ui::tb(crate::i18n::tr("AI 已修改", "AI changes"), 11.5, theme::INK, ui::ui_medium())),
            )
            .child(
                h_flex()
                    .gap(px(3.))
                    .items_center()
                    .child(ui::t(crate::trf!("{changed} 个文件 ·", "{changed} files ·"), 11., theme::INK_3))
                    .child(ui::t(crate::i18n::tr("未提交", "Uncommitted"), 11., theme::AMBER_INK).font_weight(ui::ui_medium())),
            )
            .child(ui::t(crate::i18n::tr("最近生成：1 分钟前", "Last generated: 1 minute ago"), 11., theme::INK_4))
    } else {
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
                    .child(ui::icon(IconName::Check, 12., theme::GREEN_INK))
                    .child(ui::tb(crate::i18n::tr("工作区干净", "Working tree clean"), 11.5, theme::INK, ui::ui_medium())),
            )
            .child(ui::t(crate::i18n::tr("没有未提交的修改", "No uncommitted changes"), 11., theme::INK_4))
    };
    let _ = window;
    panel.child(note).into_any_element()
}

// -------------------------------------------------------------------------
// Center: tabs + editor + terminal
// -------------------------------------------------------------------------

fn center_area(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let tabs = tabs_bar(app, window, cx);
    let editor = editor_area(app);
    let terminal = terminal_panel(app, window, cx);

    let split = v_resizable("workbench-split")
        .child(resizable_panel().child(editor))
        .child(
            resizable_panel()
                .size(px(TERM_H))
                .size_range(px(120.)..px(420.))
                .child(terminal),
        );

    v_flex()
        .flex_1()
        .min_w_0()
        .h_full()
        .child(tabs)
        .child(
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .relative()
                .child(split),
        )
        .into_any_element()
}

fn tabs_bar(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let tabs: Vec<(String, bool)> = app
        .ws
        .tabs
        .iter()
        .map(|t| (t.rel.clone(), t.dirty()))
        .collect();
    let active = app.ws.active_tab;
    let notice = app.dev_notice.clone();

    let mut bar = h_flex()
        .h(px(34.))
        .w_full()
        .flex_shrink_0()
        .bg(c(theme::SURFACE_SOFT))
        .border_b_1()
        .border_color(c(theme::LINE))
        .items_center()
        .gap(px(1.));

    for (index, (rel, dirty)) in tabs.into_iter().enumerate() {
        let is_active = index == active;
        let name = rel.rsplit('/').next().unwrap_or(&rel).to_string();
        let icon = if name.ends_with(".js") || name.ends_with(".html") || name.ends_with(".css") {
            IconName::FileCode
        } else {
            IconName::File
        };
        let tab = h_flex()
            .id(("editor-tab", index))
            .relative()
            .h(px(34.))
            .px(px(10.))
            .gap(px(6.))
            .items_center()
            .cursor_pointer()
            .flex_shrink_0()
            .when(is_active, |s| s.bg(c(theme::SURFACE)))
            .when(!is_active, |s| s.hover(|h| h.bg(c(theme::SURFACE_SOFT))))
            .child(ui::icon(
                icon,
                12.,
                if is_active {
                    theme::BRAND_600
                } else {
                    theme::INK_4
                },
            ))
            .child(ui::t(
                rel,
                12.,
                if is_active {
                    theme::BRAND_600
                } else {
                    theme::INK_3
                },
            ))
            .when(dirty, |s| {
                s.child(div().size(px(6.)).rounded(px(999.)).bg(c(theme::AMBER)))
            })
            .child(
                div()
                    .id(("tab-close", index))
                    .occlude()
                    .size(px(16.))
                    .rounded(px(4.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|h| h.bg(c(theme::LINE_SOFT)))
                    .child(ui::icon(IconName::X, 11., theme::INK_4))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.close_tab(index, window, cx);
                    })),
            )
            .when(is_active, |s| {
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
            .on_click(cx.listener(move |this, _, window, cx| {
                this.activate_tab(index, window, cx);
            }));
        bar = bar.child(tab);
    }

    bar = bar.child(div().flex_1());

    if let Some(note) = notice {
        bar = bar.child(
            div()
                .max_w(px(180.))
                .overflow_hidden()
                .child(ui::t(note, 11., theme::INK_3)),
        );
    }

    bar.child(
        ui::icon_btn(
            "editor-save",
            IconName::Save,
            theme::INK_3,
            theme::SURFACE_SOFT,
        )
        .on_click(cx.listener(|this, _, window, cx| {
            this.save_active_tab(window, cx);
        })),
    )
    .into_any_element()
}

fn editor_area(app: &mut App) -> AnyElement {
    if app.ws.tabs.get(app.ws.active_tab).is_none() {
        return v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .bg(c(theme::SURFACE))
            .child(ui::t(crate::i18n::tr("在左侧资源管理器中选择文件开始编辑", "Select a file in the Explorer on the left to start editing"), 12., theme::INK_4))
            .into_any_element();
    }

    let font_size = app.prefs.code_font_size;
    let gutter = GutterStyle::default()
        .with_gap(px(10.))
        .with_line_number_color(c(theme::INK_4))
        .with_active_line_number_color(c(theme::INK_2))
        .with_line_number_font_family(theme::mono_font())
        .with_line_number_font_size(px((font_size - 2.).max(8.)));

    let editor = Editor::new(&app.ws.editor)
        .h(relative(1.))
        .appearance(false)
        .bordered(false)
        .aria_label(crate::i18n::tr("代码编辑器", "Code editor"))
        .font_family(theme::mono_font())
        .text_size(px(font_size))
        .line_height(relative(1.6))
        .text_color(c(theme::INK))
        .gutter_style(gutter)
        .bg(c(theme::SURFACE));

    div()
        .size_full()
        .bg(c(theme::SURFACE))
        .child(editor)
        .into_any_element()
}

// -------------------------------------------------------------------------
// Terminal
// -------------------------------------------------------------------------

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

fn term_tab_button(
    id: &'static str,
    label: &'static str,
    active: bool,
    target: TermTab,
    cx: &mut Context<App>,
) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(24.))
        .px(px(10.))
        .rounded(px(5.))
        .flex()
        .items_center()
        .cursor_pointer()
        .text_size(px(11.5))
        .line_height(relative(1.))
        .font_weight(ui::ui_medium())
        .when(active, |s| {
            s.bg(c(theme::TERM_SELECTED))
                .text_color(c(theme::TERM_TEXT))
        })
        .when(!active, |s| {
            s.text_color(c(theme::TERM_DIM))
                .hover(|h| h.text_color(c(theme::TERM_TEXT)))
        })
        .child(label)
        .on_click(cx.listener(move |this, _, _, cx| {
            this.ws.term_tab = target;
            cx.notify();
        }))
}

fn terminal_panel(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let current = app.ws.term_tab;
    let lh = app.prefs.terminal_line_height;
    let shell = app.prefs.shell.clone();
    let workspace_dir = app.ws.target().display_root();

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
        .child(term_tab_button(
            "term-tab-terminal",
            crate::i18n::tr("终端", "Terminal"),
            current == TermTab::Terminal,
            TermTab::Terminal,
            cx,
        ))
        .child(term_tab_button(
            "term-tab-output",
            crate::i18n::tr("输出", "Output"),
            current == TermTab::Output,
            TermTab::Output,
            cx,
        ))
        .child(term_tab_button(
            "term-tab-problems",
            crate::i18n::tr("问题", "Problems"),
            current == TermTab::Problems,
            TermTab::Problems,
            cx,
        ))
        .child(div().flex_1())
        .child(
            div()
                .pr(px(6.))
                .text_size(px(10.5))
                .font_family(theme::mono_font())
                .text_color(c(theme::TERM_DIM))
                .child(format!("{shell} · {workspace_dir}")),
        );

    let mut body = v_flex()
        .id("term-body")
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scroll()
        .px(px(12.))
        .py(px(8.))
        .gap(px(1.))
        .bg(c(theme::TERM_BG));

    let line_div = |text: String, kind: LineKind| {
        div()
            .w_full()
            .font_family(theme::mono_font())
            .text_size(px(12.))
            .line_height(relative(lh))
            .text_color(c(term_color(kind)))
            .child(text)
    };

    match current {
        TermTab::Terminal => {
            for line in &app.ws.term_lines {
                body = body.child(line_div(line.text.clone(), line.kind));
            }
        }
        TermTab::Output => {
            if app.ws.output_lines.is_empty() {
                body = body.child(line_div(crate::i18n::tr("暂无构建输出", "No build output yet").to_string(), LineKind::Dim));
            } else {
                for line in &app.ws.output_lines {
                    body = body.child(line_div(line.text.clone(), line.kind));
                }
            }
        }
        TermTab::Problems => {
            for problem in &app.ws.problems {
                let kind = if problem.contains(crate::i18n::tr("未发现", "No issues")) || problem.contains(crate::i18n::tr("通过", "passed")) {
                    LineKind::Ok
                } else {
                    LineKind::Warn
                };
                body = body.child(line_div(problem.clone(), kind));
            }
        }
    }

    let input_row = h_flex()
        .h(px(34.))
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
                .font_family(theme::mono_font())
                .text_size(px(12.))
                .text_color(c(theme::TERM_PROMPT))
                .child("$"),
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
                    Input::new(&app.ws.term_input)
                        .id("term-input")
                        .appearance(false)
                        .bordered(false)
                        .h(px(26.))
                        .w_full()
                        .px(px(4.))
                        .text_size(px(12.))
                        .text_color(c(theme::TERM_TEXT)),
                ),
        );

    let _ = window;
    v_flex()
        .size_full()
        .bg(c(theme::TERM_BG))
        .child(bar)
        .child(body)
        .child(input_row)
        .into_any_element()
}

// -------------------------------------------------------------------------
// AI panel
// -------------------------------------------------------------------------

fn ai_panel(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let conv_title = app
        .active_conversation()
        .map(|conv| conv.title.clone())
        .unwrap_or_else(|| "aiapp AI".to_string());
    let pending = app
        .active_conversation()
        .map(|conv| conv.pending_confirmation_index().is_some())
        .unwrap_or(false);
    let applied_now = app
        .active_conversation()
        .map(|conv| {
            conv.messages
                .iter()
                .rev()
                .any(|m| m.role == Role::Ai && m.applied)
        })
        .unwrap_or(false);

    let header = h_flex()
        .h(px(40.))
        .w_full()
        .flex_shrink_0()
        .px(px(12.))
        .gap(px(8.))
        .items_center()
        .border_b_1()
        .border_color(c(theme::LINE))
        .child(ui::brand_mark(22., theme::BRAND, theme::SURFACE))
        .child(ui::tb("aiapp AI", 12.5, theme::INK, ui::ui_semibold()))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .child(ui::t(conv_title, 11., theme::INK_3)),
        )
        .when(pending, |s| {
            s.child(ui::pill(crate::i18n::tr("待确认", "Pending"), theme::AMBER_50, theme::AMBER_INK))
        })
        .when(!pending && applied_now, |s| {
            s.child(ui::pill(crate::i18n::tr("已应用", "Applied"), theme::GREEN_50, theme::GREEN_INK))
        })
        .when(!pending && !applied_now, |s| {
            s.child(ui::pill(crate::i18n::tr("就绪", "Ready"), theme::SURFACE_SOFT, theme::INK_3))
        });

    v_flex()
        .w(px(AI_W))
        .h_full()
        .flex_shrink_0()
        .bg(c(theme::SURFACE))
        .child(header)
        .child(crate::views::chat::render_messages(app, true, cx))
        .child(crate::views::chat::render_pinned_confirmation(app, true, cx))
        .child(crate::views::chat::render_bottom(
            app, window, cx, true, true,
        ))
        .into_any_element()
}
