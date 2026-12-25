//! V1: developer workbench — tabbed code editor, resizable dark terminal and the
//! draggable "aiapp AI" chat panel.

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Editor, GutterStyle, Input};
use gpui_kit::component::resizable::{h_resizable, resizable_panel, v_resizable};
use gpui_kit::component::{h_flex, v_flex, Sizable};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::{App, LineKind, Role, TermTab};
use crate::ui::theme;
use crate::ui::{self, c};

/// How narrow / wide the chat panel may be dragged. The current width lives in
/// `prefs.ai_panel_width`; the default is 292 (`core::prefs::Prefs::default`).
const AI_W_RANGE: std::ops::Range<f32> = 240.0..560.0;
const TERM_H: f32 = 190.;

pub fn render(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    // 语言服务：让服务跟上当前编辑的文件；启动中 / 就绪 / 安装在跑时保持 ticker。
    app.lsp_refresh_target(cx);
    app.ensure_lsp_ticker(cx);
    // The file browser lives in the sidebar's "文件" tab now, so the workbench
    // is just the editor/terminal column plus the AI panel.
    let center = center_area(app, window, cx);
    let ai = ai_panel(app, window, cx);

    // Width of the chat panel: whatever the drag left in the split, else the
    // saved preference. Written back to `prefs` once the drag has ended.
    let ai_w = ui::split::panel_width(
        &app.workbench_split,
        1,
        app.prefs.ai_panel_width.clamp(AI_W_RANGE.start, AI_W_RANGE.end),
        cx,
    );
    if !ui::split::is_resizing(&app.workbench_split, cx)
        && (ai_w - app.prefs.ai_panel_width).abs() > 0.5
    {
        app.prefs.ai_panel_width = ai_w;
        let _ = crate::core::prefs::save_prefs(&app.prefs);
    }

    h_resizable("workbench-main")
        .with_state(&app.workbench_split)
        .child(resizable_panel().child(center))
        .child(
            resizable_panel()
                .size(px(ai_w))
                .size_range(px(AI_W_RANGE.start)..px(AI_W_RANGE.end))
                // Keeps the width the user dragged when the window resizes.
                .fixed()
                .child(ai),
        )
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

/// Folder name + local/remote pill, shared by the workbench explorer and the
/// sidebar file tab.
pub fn explorer_folder_row(app: &App) -> AnyElement {
    let folder_name = app.ws.folder_name.clone();
    let is_remote = app.ws.remote.is_some();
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
                crate::ui::i18n::tr("远程", "Remote")
            } else {
                crate::ui::i18n::tr("本地", "Local")
            },
            theme::SURFACE_SOFT,
            theme::INK_3,
        ))
        .into_any_element()
}

/// Scrollable file tree. `open_in_code` makes a clicked file switch to the code
/// activity first — the sidebar tab is also visible from the chat page.
pub fn tree_body(
    app: &mut App,
    window: &mut Window,
    cx: &mut Context<App>,
    open_in_code: bool,
) -> AnyElement {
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

    let mut tree = v_flex()
        .id("explorer-tree")
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scroll()
        .py(px(2.));

    if let Some(err) = &tree_error {
        // A failed listing (e.g. SSH error) must not look like an empty folder.
        tree = tree.child(div().px(px(12.)).py(px(6.)).child(
            crate::chat::live::copyable_text(
                "workbench-tree-error-copy",
                err.clone(),
                11.,
                theme::RED_INK,
                cx,
            ),
        ));
    } else if rows.is_empty() {
        tree = tree.child(
            div().px(px(12.)).py(px(6.)).child(ui::t(
                if is_remote {
                    crate::ui::i18n::tr(
                        "远程目录为空（.git / node_modules / target 等已隐藏）",
                        "The remote directory is empty (.git / node_modules / target are hidden)",
                    )
                } else {
                    crate::ui::i18n::tr("目录为空", "This directory is empty")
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
            let doc = crate::preview::is_binary_document(&rel);
            row.on_click(cx.listener(move |this, _, window, cx| {
                if doc {
                    // PDF / Excel / Word: the editor cannot open these binaries,
                    // the preview window renders them as a document tab.
                    this.open_browser_doc(&rel, window, cx);
                } else if open_in_code {
                    this.open_file_in_editor(&rel, window, cx);
                } else {
                    this.open_file(&rel, window, cx);
                }
            }))
        };
        tree = tree.child(row);
    }
    tree.into_any_element()
}

/// "AI 已修改" / "工作区干净" note pinned at the bottom of the file browser.
pub fn explorer_note(app: &App) -> AnyElement {
    let changed = app.git.status.changed_count();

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
                    .child(ui::tb(crate::ui::i18n::tr("AI 已修改", "AI changes"), 11.5, theme::INK, ui::ui_medium())),
            )
            .child(
                h_flex()
                    .gap(px(3.))
                    .items_center()
                    .child(ui::t(crate::trf!("{changed} 个文件 ·", "{changed} files ·"), 11., theme::INK_3))
                    .child(ui::t(crate::ui::i18n::tr("未提交", "Uncommitted"), 11., theme::AMBER_INK).font_weight(ui::ui_medium())),
            )
            .child(ui::t(crate::ui::i18n::tr("最近生成：1 分钟前", "Last generated: 1 minute ago"), 11., theme::INK_4))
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
                    .child(ui::tb(crate::ui::i18n::tr("工作区干净", "Working tree clean"), 11.5, theme::INK, ui::ui_medium())),
            )
            .child(ui::t(crate::ui::i18n::tr("没有未提交的修改", "No uncommitted changes"), 11., theme::INK_4))
    };
    note.into_any_element()
}

// -------------------------------------------------------------------------
// Center: tabs + editor + terminal
// -------------------------------------------------------------------------

/// IDE 视图的代码编辑区：页签 + 编辑器 + 终端，底部贴一条状态栏（dev 分支 /
/// 语言服务只在代码编辑区底部，见 `views/dev.rs::status_bar`）。
pub(crate) fn ide_center(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let center = center_area(app, window, cx);
    let status = crate::views::dev::status_bar(app, cx);
    v_flex()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .h_full()
        .child(div().flex_1().min_h_0().w_full().child(center))
        .child(status)
        .into_any_element()
}

fn center_area(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let tabs = tabs_bar(app, window, cx);
    let editor = editor_area(app, window, cx);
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
            h_flex()
                .max_w(px(220.))
                .items_start()
                .gap(px(4.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .child(ui::t(note.clone(), 11., theme::INK_3)),
                )
                .child(crate::chat::live::feedback_copy_chip(
                    "workbench-notice-copy",
                    note,
                    cx,
                )),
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

fn editor_area(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let active_rel = app
        .ws
        .tabs
        .get(app.ws.active_tab)
        .map(|tab| tab.rel.clone());
    let Some(rel) = active_rel else {
        return v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .bg(c(theme::SURFACE))
            .child(ui::t(crate::ui::i18n::tr("在左侧资源管理器中选择文件开始编辑", "Select a file in the Explorer on the left to start editing"), 12., theme::INK_4))
            .into_any_element();
    };

    // Syntax highlighting: name the language of the active file. Only when it
    // actually changes — `set_highlighter` drops the parsed highlights, so
    // calling it every repaint would reparse the whole file each frame.
    // 行号：`EditorState` 是 CodeEditor 模式，默认就带行号；换文件时顺手再确认
    // 一次（`set_line_number` 在已经是 true 时什么都不做），保证任何文件都带行号槽。
    let language = crate::ui::highlight::language_for_path(&rel);
    if app.ws.editor_language != language {
        app.ws.editor_language = language.to_string();
        app.ws.editor.update(cx, |editor, cx| {
            editor.set_highlighter(language, cx);
            editor.set_line_number(true, window, cx);
        });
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
        .aria_label(crate::ui::i18n::tr("代码编辑器", "Code editor"))
        .font_family(theme::mono_font())
        .text_size(px(font_size))
        .line_height(relative(1.6))
        .text_color(c(theme::INK))
        .gutter_style(gutter)
        .bg(c(theme::SURFACE));

    // 语言服务那一段在窗口最底部的状态栏里（见 `views/dev.rs::status_bar`），
    // 编辑器里只留代码：不再为它留一行。
    div()
        .size_full()
        .bg(c(theme::SURFACE))
        .child(editor)
        .into_any_element()
}

/// 信息卡片上的小按钮：跟底部条一样矮（22px），不抢编辑器的视觉重量。
fn lsp_card_btn(id: &'static str, label: &'static str) -> Stateful<Div> {
    ui::btn_outline(id, label)
        .h(px(22.))
        .px(px(9.))
        .text_size(px(11.))
}

/// 编辑器语言名 → 界面上那个好看的名字（`javascript` → `JavaScript`）。
fn language_label(language: &str) -> String {
    match language {
        "javascript" => "JavaScript".to_string(),
        "typescript" => "TypeScript".to_string(),
        "tsx" => "TypeScript React".to_string(),
        "rust" => "Rust".to_string(),
        "python" => "Python".to_string(),
        "go" => "Go".to_string(),
        "" => "—".to_string(),
        other => other.to_string(),
    }
}

/// 窗口最底部状态栏里的「语言服务」那一段：语言、状态、服务名、内存、开关；
/// 没装时多一个「一键安装」，失败时多一个「重试」。点它开合信息卡片。
///
/// 由 `views/dev.rs::status_bar` 放进最底部的工具区（原来它在编辑器底部单独占一行）。
pub(crate) fn language_service_segment(app: &mut App, cx: &mut Context<App>) -> AnyElement {
    use crate::lsp::service::LspPhase;

    let phase = app.lsp.phase.clone();
    let server_id = app.lsp.server.map(|spec| spec.id);
    let enabled = app.prefs.lsp_enabled;
    let language = language_label(&app.lsp.language);
    let installing = app.lsp.install.as_ref().map(|run| run.percent());
    let mem = app.lsp.mem_mb;
    let card_open = app.lsp_card_open;

    // 圆点与状态文字：绿=就绪，琥珀=未安装 / 安装中，红=失败，灰=关闭 / 无服务
    let (dot, state_text, state_color) = match &phase {
        LspPhase::Disabled => (theme::INK_4, crate::ui::i18n::tr("已关闭", "Off").to_string(), theme::INK_3),
        LspPhase::Unsupported => (
            theme::INK_4,
            crate::ui::i18n::tr("无语言服务", "No language service").to_string(),
            theme::INK_3,
        ),
        LspPhase::NotInstalled => {
            if let Some(percent) = installing {
                (
                    theme::BRAND,
                    crate::trf!("安装中 {percent}%", "Installing {percent}%"),
                    theme::INK_2,
                )
            } else {
                (
                    theme::AMBER,
                    crate::ui::i18n::tr("未安装", "Not installed").to_string(),
                    theme::AMBER_INK,
                )
            }
        }
        LspPhase::Starting => (
            theme::BRAND,
            crate::ui::i18n::tr("正在启动…", "Starting…").to_string(),
            theme::INK_2,
        ),
        LspPhase::Ready => (theme::GREEN, crate::ui::i18n::tr("就绪", "Ready").to_string(), theme::GREEN_INK),
        LspPhase::Failed(_) => (
            theme::RED,
            crate::ui::i18n::tr("不可用", "Unavailable").to_string(),
            theme::RED_INK,
        ),
    };

    let busy = matches!(phase, LspPhase::Starting) || installing.is_some();

    // 状态栏里的一段：不再自带底色 / 边框 / 26px 高度，跟着状态栏那一行排。
    let mut bar = h_flex()
        .id("lsp-segment")
        .h(px(22.))
        .gap(px(6.))
        .items_center();

    // 左侧：点开 / 收起信息卡片
    let mut status = h_flex()
        .id("lsp-status")
        .h(px(22.))
        .px(px(4.))
        .rounded(px(5.))
        .gap(px(6.))
        .items_center()
        .cursor_pointer()
        .when(card_open, |row| row.bg(c(theme::LINE_SOFT)))
        .child(ui::icon(IconName::Zap, 11., theme::INK_4))
        .child(ui::t(
            crate::ui::i18n::tr("语言服务", "Language service"),
            11.,
            theme::INK_3,
        ))
        .child(ui::vline(theme::LINE))
        .child(
            ui::t(language.clone(), 11., theme::INK_2).font_weight(ui::ui_medium()),
        )
        .child(if busy {
            ui::spinning_icon(IconName::Loader, 11., theme::BRAND_600).into_any_element()
        } else {
            ui::dot(dot).into_any_element()
        })
        .child(ui::t(state_text, 11., state_color));

    if let Some(server_id) = server_id {
        if !matches!(phase, LspPhase::Disabled | LspPhase::Unsupported) {
            status = status.child(
                div()
                    .font_family(theme::mono_font())
                    .text_size(px(10.5))
                    .line_height(relative(1.35))
                    .text_color(c(theme::INK_4))
                    .child(server_id),
            );
        }
    }
    if let LspPhase::Failed(reason) = &phase {
        status = status.child(
            div()
                .max_w(px(240.))
                .overflow_hidden()
                .text_size(px(10.5))
                .line_height(relative(1.35))
                .text_color(c(theme::RED_INK))
                .child(reason.clone()),
        );
    }
    status = status.on_click(cx.listener(|this, _, _, cx| this.toggle_lsp_card(cx)));
    bar = bar.child(status);

    if let Some(percent) = installing {
        bar = bar.child(
            div()
                .w(px(54.))
                .h(px(4.))
                .rounded(px(999.))
                .bg(c(theme::LINE))
                .child(
                    div()
                        .h_full()
                        .w(px(54. * percent as f32 / 100.))
                        .rounded(px(999.))
                        .bg(c(theme::BRAND)),
                ),
        );
    }

    if !enabled {
        // 关闭状态下不再显示任何服务信息，只留开关
    } else if let LspPhase::NotInstalled = phase {
        if installing.is_none() {
            bar = bar.child(
                div()
                    .id("lsp-install")
                    .h(px(18.))
                    .px(px(8.))
                    .rounded(px(5.))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .cursor_pointer()
                    .bg(c(theme::BRAND))
                    .text_size(px(11.))
                    .line_height(relative(1.))
                    .font_weight(ui::ui_medium())
                    .text_color(white())
                    .hover(|style| style.bg(c(theme::BRAND_600)))
                    .child(ui::icon(IconName::Download, 10., 0xFFFFFF).text_color(white()))
                    .child(ui::t(
                        crate::ui::i18n::tr("一键安装", "Install"),
                        11.,
                        theme::SURFACE,
                    ).text_color(white()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.lsp_install_now(cx);
                    })),
            );
        }
    } else if let LspPhase::Failed(_) = phase {
        if let Some(server) = app.lsp.server {
            let server = server.id;
            bar = bar.child(
                div()
                    .id("lsp-retry")
                    .h(px(18.))
                    .px(px(8.))
                    .rounded(px(5.))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .cursor_pointer()
                    .bg(c(theme::BRAND))
                    .text_size(px(11.))
                    .line_height(relative(1.))
                    .font_weight(ui::ui_medium())
                    .text_color(white())
                    .hover(|style| style.bg(c(theme::BRAND_600)))
                    .child(ui::icon(IconName::RotateCw, 10., 0xFFFFFF).text_color(white()))
                    .child(ui::t(crate::ui::i18n::tr("重试", "Retry"), 11., theme::SURFACE).text_color(white()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        // 失败多半是没装：直接走一键安装，装完自己起来
                        if this.lsp.server.map(|spec| spec.id) == Some(server) {
                            this.lsp_install_now(cx);
                        }
                    })),
            );
        }
    }

    if let Some(mem) = mem {
        bar = bar.child(
            div()
                .font_family(theme::mono_font())
                .text_size(px(10.5))
                .line_height(relative(1.35))
                .text_color(c(theme::INK_4))
                .child(format!("{mem} MB")),
        );
    }

    bar.child(lsp_switch(enabled, cx)).into_any_element()
}

/// 底部条右侧的开关：一个 30×16 的圆角滑轨。
fn lsp_switch(on: bool, cx: &mut Context<App>) -> impl IntoElement {
    div()
        .id("lsp-switch")
        .relative()
        .w(px(30.))
        .h(px(16.))
        .flex_shrink_0()
        .rounded(px(999.))
        .cursor_pointer()
        .bg(c(if on { theme::BRAND } else { theme::LINE }))
        .child(
            div()
                .absolute()
                .top(px(2.))
                .left(px(if on { 16. } else { 2. }))
                .size(px(12.))
                .rounded(px(999.))
                .bg(if on { white() } else { c(theme::INK_4) }),
        )
        .on_click(cx.listener(|this, _, _, cx| {
            cx.stop_propagation();
            this.toggle_language_service(cx);
        }))
}

/// 语言服务信息卡片：贴着窗口最底部状态栏的上方、靠右弹出（由 `views/dev.rs`
/// 挂到根节点上，和 `status_bar` 里那一段的语言服务对齐）。
pub(crate) fn language_service_card(app: &mut App, cx: &mut Context<App>) -> AnyElement {
    use crate::lsp::service::LspPhase;

    let phase = app.lsp.phase.clone();
    let language = language_label(&app.lsp.language);
    let server_id = app.lsp.server.map(|spec| spec.id).unwrap_or("—");
    let location = app
        .lsp
        .root
        .as_ref()
        .map(|root| root.display())
        .unwrap_or_else(|| crate::ui::i18n::tr("未绑定工作区", "No workspace").to_string());
    let enabled = app.prefs.lsp_enabled;
    let rel = app.lsp.active_rel.clone().unwrap_or_default();
    let diag_count = app
        .lsp
        .active_rel
        .as_ref()
        .and_then(|rel| app.lsp.diagnostics.get(rel))
        .map(|items| items.len())
        .unwrap_or(0);
    let uptime = app
        .lsp
        .started_at
        .map(|started| started.elapsed().as_secs())
        .unwrap_or(0);
    let mem = app.lsp.mem_mb;

    let state_line = match &phase {
        LspPhase::Ready => crate::trf!("已就绪 · 运行 {uptime} 秒", "Ready · running for {uptime}s"),
        LspPhase::Starting => crate::ui::i18n::tr("正在启动…", "Starting…").to_string(),
        LspPhase::NotInstalled => crate::ui::i18n::tr("未安装：点右侧「一键安装」", "Not installed: use Install").to_string(),
        LspPhase::Disabled => crate::ui::i18n::tr("已关闭", "Off").to_string(),
        LspPhase::Unsupported => {
            crate::ui::i18n::tr("这个语言没有可用的语言服务", "No language service for this language").to_string()
        }
        LspPhase::Failed(reason) => reason.clone(),
    };

    let kv = |label: (&'static str, &'static str), value: String, mono: bool| {
        h_flex().items_start().gap(px(10.)).child(
            div()
                .w(px(52.))
                .flex_shrink_0()
                .text_size(px(11.5))
                .line_height(relative(1.35))
                .text_color(c(theme::INK_3))
                .child(crate::ui::i18n::tr(label.0, label.1)),
        )
        .child(if mono {
            div()
                .flex_1()
                .min_w_0()
                .font_family(theme::mono_font())
                .text_size(px(11.))
                .line_height(relative(1.45))
                .text_color(c(theme::INK_2))
                .child(value)
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(11.5))
                .line_height(relative(1.35))
                .text_color(c(theme::INK_2))
                .child(value)
                .into_any_element()
        })
    };

    let mut body = v_flex().px(px(12.)).py(px(9.)).gap(px(6.));
    body = body
        .child(kv(("服务", "Server"), server_id.to_string(), true))
        .child(kv(("位置", "Location"), location, false))
        .child(kv(("文档", "Document"), if rel.is_empty() { "—".to_string() } else { rel }, true))
        .child(kv(
            ("状态", "State"),
            state_line,
            false,
        ))
        .child(kv(
            ("诊断", "Diagnostics"),
            crate::trf!("{diag_count} 条", "{diag_count}"),
            false,
        ));
    if let Some(mem) = mem {
        body = body.child(kv(("内存", "Memory"), format!("{mem} MB"), true));
    }

    let mut footer = h_flex()
        .px(px(12.))
        .py(px(9.))
        .gap(px(6.))
        .items_center()
        .border_t_1()
        .border_color(c(theme::LINE_SOFT))
        .bg(c(theme::SURFACE_SOFT));

    if enabled && matches!(phase, LspPhase::Ready | LspPhase::Starting | LspPhase::Failed(_)) {
        footer = footer.child(
            lsp_card_btn("lsp-restart", crate::ui::i18n::tr("重启", "Restart"))
                .on_click(cx.listener(|this, _, _, cx| this.lsp_restart(cx))),
        );
    }
    footer = footer
        .child(
            lsp_card_btn("lsp-log", crate::ui::i18n::tr("查看日志", "Log"))
                .on_click(cx.listener(|this, _, _, cx| this.lsp_show_log(cx))),
        )
        .child(div().flex_1());
    if enabled {
        footer = footer.child(
            lsp_card_btn("lsp-stop", crate::ui::i18n::tr("停止", "Stop"))
                .on_click(cx.listener(|this, _, _, cx| this.lsp_stop(cx))),
        );
    }

    let sub = match &phase {
        LspPhase::Ready => crate::ui::i18n::tr("已就绪", "Ready"),
        LspPhase::Starting => crate::ui::i18n::tr("启动中", "Starting"),
        LspPhase::NotInstalled => crate::ui::i18n::tr("未安装", "Not installed"),
        LspPhase::Disabled => crate::ui::i18n::tr("已关闭", "Off"),
        LspPhase::Unsupported => crate::ui::i18n::tr("无服务", "None"),
        LspPhase::Failed(_) => crate::ui::i18n::tr("不可用", "Unavailable"),
    };

    v_flex()
        .id("lsp-card")
        .absolute()
        .right(px(14.))
        .bottom(px(32.))
        .w(px(336.))
        .rounded(px(10.))
        .overflow_hidden()
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .shadow(vec![gpui_kit::BoxShadow {
            color: gpui_kit::hsla(0., 0., 0., 0.18),
            offset: gpui_kit::point(px(0.), px(14.)),
            blur_radius: px(34.),
            spread_radius: px(0.),
            inset: false,
        }])
        .child(
            h_flex()
                .px(px(12.))
                .py(px(9.))
                .gap(px(6.))
                .items_center()
                .border_b_1()
                .border_color(c(theme::LINE_SOFT))
                .child(ui::icon(IconName::Zap, 12., theme::BRAND_600))
                .child(ui::tb(
                    format!(
                        "{} · {language}",
                        crate::ui::i18n::tr("语言服务", "Language service")
                    ),
                    12.,
                    theme::INK,
                    ui::ui_semibold(),
                ))
                .child(ui::t(sub, 11., theme::INK_4))
                .child(div().flex_1())
                .child(
                    div()
                        .id("lsp-card-close")
                        .size(px(18.))
                        .rounded(px(4.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|style| style.bg(c(theme::LINE_SOFT)))
                        .child(ui::icon(IconName::X, 11., theme::INK_4))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_lsp_card(cx))),
                ),
        )
        .child(body)
        .child(footer)
        .into_any_element()
}

/// 一键安装卡片：三步进度 + 安装日志；同样贴着最底部状态栏上方、靠右弹出。
pub(crate) fn language_service_install_card(app: &mut App, cx: &mut Context<App>) -> AnyElement {
    use crate::lsp::install::InstallStage;

    let Some(run) = app.lsp.install.as_ref() else {
        return div().into_any_element();
    };
    let stage = run.shared.stage();
    let percent = run.percent();
    let env = run.shared.env();
    let log_lines = run.shared.log_lines(6);
    let server_id = run.spec.id;
    let note = run.spec.install.note;
    let language = language_label(&app.lsp.language);

    let checking = matches!(stage, None | Some(InstallStage::Checking));
    let installing = matches!(stage, Some(InstallStage::Installing));
    let done = matches!(stage, Some(InstallStage::Done));
    let failed = matches!(stage, Some(InstallStage::Failed(_)));

    let step = |state: u8, label: String, tail: String| -> AnyElement {
        // state: 0 = 待做，1 = 进行中，2 = 完成
        let mark: AnyElement = match state {
            2 => ui::icon(IconName::Check, 11., theme::GREEN_INK).into_any_element(),
            1 => ui::spinning_icon(IconName::Loader, 11., theme::BRAND_600).into_any_element(),
            _ => ui::dot(theme::INK_4).into_any_element(),
        };
        h_flex()
            .w_full()
            .gap(px(7.))
            .items_center()
            .child(mark)
            .child(
                ui::t(
                    label,
                    11.5,
                    if state == 0 { theme::INK_4 } else { theme::INK_2 },
                )
                .flex_1(),
            )
            .when(!tail.is_empty(), |row| {
                row.child(
                    div()
                        .font_family(theme::mono_font())
                        .text_size(px(10.5))
                        .line_height(relative(1.35))
                        .text_color(c(theme::INK_4))
                        .child(tail),
                )
            })
            .into_any_element()
    };

    let env_label = env.unwrap_or_default();
    let step_one_state = if checking { 1 } else { 2 };
    let step_two_state = if done {
        2
    } else if installing {
        1
    } else {
        0
    };
    let step_three_state = if done { 1 } else { 0 };

    let mut log_block = v_flex()
        .mx(px(12.))
        .my(px(8.))
        .px(px(10.))
        .py(px(8.))
        .rounded(px(7.))
        .gap(px(1.))
        .bg(c(theme::TERM_BG));
    if log_lines.is_empty() {
        log_block = log_block.child(
            div()
                .font_family(theme::mono_font())
                .text_size(px(10.5))
                .line_height(relative(1.6))
                .text_color(c(theme::TERM_DIM))
                .child(crate::ui::i18n::tr("等待安装输出…", "Waiting for install output…")),
        );
    }
    for line in log_lines {
        log_block = log_block.child(
            div()
                .font_family(theme::mono_font())
                .text_size(px(10.5))
                .line_height(relative(1.6))
                .text_color(c(theme::TERM_TEXT))
                .child(line),
        );
    }

    let mut footer = h_flex()
        .px(px(12.))
        .py(px(9.))
        .gap(px(6.))
        .items_center()
        .border_t_1()
        .border_color(c(theme::LINE_SOFT))
        .bg(c(theme::SURFACE_SOFT));
    if failed {
        footer = footer.child(
            lsp_card_btn("lsp-install-retry", crate::ui::i18n::tr("重试", "Retry"))
                .on_click(cx.listener(|this, _, _, cx| this.lsp_install_now(cx))),
        );
    } else {
        footer = footer.child(
            lsp_card_btn("lsp-install-cancel", crate::ui::i18n::tr("收起", "Hide"))
                .on_click(cx.listener(|this, _, _, cx| {
                    // 只是收起卡片：后台安装会接着跑完
                    this.lsp.install = None;
                    this.lsp_install_open = false;
                    cx.notify();
                })),
        );
    }
    footer = footer.child(div().flex_1()).child(ui::t(
        note,
        10.5,
        theme::INK_4,
    ));

    v_flex()
        .id("lsp-install-card")
        .absolute()
        .right(px(14.))
        .bottom(px(32.))
        .w(px(336.))
        .rounded(px(10.))
        .overflow_hidden()
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .shadow(vec![gpui_kit::BoxShadow {
            color: gpui_kit::hsla(0., 0., 0., 0.18),
            offset: gpui_kit::point(px(0.), px(14.)),
            blur_radius: px(34.),
            spread_radius: px(0.),
            inset: false,
        }])
        .child(
            h_flex()
                .px(px(12.))
                .py(px(9.))
                .gap(px(6.))
                .items_center()
                .child(ui::icon(IconName::Download, 12., theme::BRAND_600))
                .child(ui::tb(
                    crate::ui::i18n::tr("一键安装 · 语言服务", "Install · Language service"),
                    12.,
                    theme::INK,
                    ui::ui_semibold(),
                ))
                .child(ui::t(
                    format!(
                        "{language} · {}%",
                        if done { 100 } else { percent }
                    ),
                    11.,
                    theme::INK_4,
                )),
        )
        .child(
            v_flex()
                .px(px(12.))
                .pt(px(10.))
                .gap(px(7.))
                .child(step(
                    step_one_state,
                    crate::ui::i18n::tr("检测运行环境", "Check runtime").to_string(),
                    env_label,
                ))
                .child(step(
                    step_two_state,
                    crate::trf!("安装 {server_id}", "Install {server_id}"),
                    if installing {
                        format!("{percent}%")
                    } else {
                        String::new()
                    },
                ))
                .child(step(
                    step_three_state,
                    crate::ui::i18n::tr("启动服务", "Start service").to_string(),
                    String::new(),
                )),
        )
        .child(log_block)
        .child(footer)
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

/// 一个终端标签：终端名 + （多于一个终端时）关闭按钮。
fn term_session_tab(
    index: usize,
    active: bool,
    closable: bool,
    cx: &mut Context<App>,
) -> Stateful<Div> {
    let mut tab = div()
        .id(("term-session", index))
        .h(px(24.))
        .pl(px(10.))
        .pr(px(if closable { 6. } else { 10. }))
        .rounded(px(5.))
        .flex()
        .items_center()
        .gap(px(5.))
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
        .child(crate::trf!("终端 {}", "Terminal {}", index + 1));
    if closable {
        tab = tab.child(
            div()
                .id(("term-session-close", index))
                .occlude()
                .size(px(14.))
                .rounded(px(3.))
                .flex()
                .items_center()
                .justify_center()
                .hover(|h| h.bg(c(theme::TERM_SELECTED)))
                .child(ui::icon(IconName::X, 10., theme::TERM_DIM))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.close_terminal(index, window, cx);
                })),
        );
    }
    tab.on_click(cx.listener(move |this, _, window, cx| {
        this.activate_terminal(index, window, cx);
    }))
}

pub(crate) fn terminal_panel(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let current = app.ws.term_tab;
    let lh = app.prefs.terminal_line_height;
    let shell = app.prefs.shell.clone();
    let workspace_dir = app.ws.target().display_root();

    // Everything the current tab shows, joined: one click copies the whole
    // pane (terminal scrollback / build output / problems list) so an error
    // line can be pasted elsewhere without retyping it.
    let pane_text = match current {
        TermTab::Terminal => app
            .ws
            .term_lines()
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        TermTab::Output => app
            .ws
            .output_lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        TermTab::Problems => app.ws.problems.join("\n"),
    };
    // Copy chip styled for the dark terminal bar (the shared `copy_chip` uses
    // the light-surface palette and would vanish on TERM_BAR).
    let pane_copied = crate::chat::live::chip_copied("term-copy-pane");
    let pane_copy_chip = div()
        .id("term-copy-pane")
        .px(px(6.))
        .py(px(2.))
        .rounded(px(4.))
        .cursor_pointer()
        .text_size(px(10.5))
        .line_height(relative(1.))
        .text_color(c(if pane_copied {
            theme::TERM_OK
        } else {
            theme::TERM_DIM
        }))
        .hover(|s| s.text_color(c(theme::TERM_TEXT)))
        .child(if pane_copied {
            crate::ui::i18n::tr("已复制", "Copied")
        } else {
            crate::ui::i18n::tr("复制", "Copy")
        })
        .on_click(cx.listener(move |this, _, _, cx| {
            this.copy_with_feedback("term-copy-pane", pane_text.clone(), cx);
        }));

    // 终端标签：每个终端一个（多于一个时才画「×」），后面是「＋」新建终端；
    // 「输出 / 问题」两个页签跟在竖线后面，右侧仍是复制与 `shell · 目录`。
    let sessions = app.ws.term_sessions.len();
    let active_term = app.ws.term_active;
    let can_new = sessions < crate::app::MAX_TERM_SESSIONS;
    let mut bar = h_flex()
        .h(px(30.))
        .w_full()
        .flex_shrink_0()
        .px(px(6.))
        .gap(px(2.))
        .items_center()
        .bg(c(theme::TERM_BAR))
        .border_b_1()
        .border_color(c(theme::TERM_SELECTED));
    for index in 0..sessions {
        bar = bar.child(term_session_tab(index, index == active_term, sessions > 1, cx));
    }
    bar = bar.child(
        div()
            .id("term-session-new")
            .size(px(24.))
            .rounded(px(5.))
            .flex()
            .items_center()
            .justify_center()
            .when(can_new, |s| {
                s.cursor_pointer().hover(|h| h.bg(c(theme::TERM_SELECTED)))
            })
            .child(ui::icon(
                IconName::Plus,
                12.,
                if can_new {
                    theme::TERM_DIM
                } else {
                    theme::TERM_SELECTED
                },
            ))
            .on_click(cx.listener(|this, _, window, cx| {
                cx.stop_propagation();
                this.new_terminal(window, cx);
            })),
    );
    bar = bar
        .child(
            div()
                .w(px(1.))
                .h(px(16.))
                .mx(px(6.))
                .bg(c(theme::TERM_SELECTED))
                .flex_shrink_0(),
        )
        .child(term_tab_button(
            "term-tab-output",
            crate::ui::i18n::tr("输出", "Output"),
            current == TermTab::Output,
            TermTab::Output,
            cx,
        ))
        .child(term_tab_button(
            "term-tab-problems",
            crate::ui::i18n::tr("问题", "Problems"),
            current == TermTab::Problems,
            TermTab::Problems,
            cx,
        ))
        .child(div().flex_1())
        .child(pane_copy_chip)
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
            for line in app.ws.term_lines() {
                body = body.child(line_div(line.text.clone(), line.kind));
            }
        }
        TermTab::Output => {
            if app.ws.output_lines.is_empty() {
                body = body.child(line_div(crate::ui::i18n::tr("暂无构建输出", "No build output yet").to_string(), LineKind::Dim));
            } else {
                for line in &app.ws.output_lines {
                    body = body.child(line_div(line.text.clone(), line.kind));
                }
            }
        }
        TermTab::Problems => {
            for problem in &app.ws.problems {
                let kind = if problem.contains(crate::ui::i18n::tr("未发现", "No issues")) || problem.contains(crate::ui::i18n::tr("通过", "passed")) {
                    LineKind::Ok
                } else {
                    LineKind::Warn
                };
                body = body.child(line_div(problem.clone(), kind));
            }
        }
    }

    // 输入框跟着当前终端走：切终端就换成那个终端的输入框。
    let term_input = app.ws.term_input();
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
                    Input::new(&term_input)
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
    // 消息下方的「产物引用」chip 要读产物清单；清单还没扫过就先扫一次，和侧栏
    // 「浏览器」页同款兜底（见 `views/dev.rs::browser_panel`）。
    if !app.browser_lists_loaded {
        app.refresh_browser_lists(cx);
    }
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
            s.child(ui::pill(crate::ui::i18n::tr("待确认", "Pending"), theme::AMBER_50, theme::AMBER_INK))
        })
        .when(!pending && applied_now, |s| {
            s.child(ui::pill(crate::ui::i18n::tr("已应用", "Applied"), theme::GREEN_50, theme::GREEN_INK))
        })
        .when(!pending && !applied_now, |s| {
            s.child(ui::pill(crate::ui::i18n::tr("就绪", "Ready"), theme::SURFACE_SOFT, theme::INK_3))
        });

    // Width comes from the surrounding resizable panel, not from the panel
    // itself, so a dragged split is what sizes it.
    v_flex()
        .size_full()
        .min_w_0()
        .bg(c(theme::SURFACE))
        .child(header)
        .child(crate::views::chat::render_messages(app, true, cx))
        .child(crate::views::chat::render_pinned_confirmation(app, true, cx))
        .child(crate::views::chat::render_bottom(
            app, window, cx, true,
        ))
        .into_any_element()
}
