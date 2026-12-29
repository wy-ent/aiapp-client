//! V1: developer workbench — tabbed code editor, resizable dark terminal and the
//! draggable "aiapp AI" chat panel.

use gpui_kit::assets::IconName;
use gpui_kit::base::SelectableText;
use gpui_kit::component::input::{Editor, GutterStyle, Input};
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::resizable::{h_resizable, resizable_panel, v_resizable};
use gpui_kit::component::{h_flex, v_flex, Sizable};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::{App, LineKind, Role, TermKind, TermTab};
use crate::run::RunStatus;
use crate::ui::theme;
use crate::ui::{self, c};

/// How narrow / wide the chat panel may be dragged. The current width lives in
/// `prefs.ai_panel_width`; the default is 292 (`core::prefs::Prefs::default`).
const AI_W_RANGE: std::ops::Range<f32> = 240.0..560.0;
const TERM_H: f32 = 190.;

pub fn render(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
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

// 文件的图标与颜色统一走 `ui::file_icon`：目录是固定的琥珀色，文件按类型上色
// （见那个模块的表），两者在树里一眼分得开。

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
        .child(ui::icon(
            IconName::FolderOpen,
            14.,
            crate::ui::file_icon::FOLDER,
        ))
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

/// 预览面板此刻显示的工作区文件（它的 `doc://<rel>` 地址）：右侧「文件」页签的
/// 树据此高亮那一行。
fn previewed_workspace_file(app: &App, cx: &Context<App>) -> Option<String> {
    let panel = app.browser.as_ref()?;
    let address = panel.read(cx).active_address();
    address.strip_prefix("doc://").map(str::to_string)
}

/// Scrollable file tree. `open_in_editor` picks what a clicked file does:
/// `true` opens it as a code-editor tab (the code page's sidebar), `false`
/// shows it in the preview panel (the right dock's 「文件」 tab, which both the
/// AI page and the code page share — the click must not leave the page).
pub fn tree_body(
    app: &mut App,
    window: &mut Window,
    cx: &mut Context<App>,
    open_in_editor: bool,
) -> AnyElement {
    let is_remote = app.ws.remote.is_some();
    let tree_error = app.ws.tree_error.clone();
    // 树被条目 / 深度上限砍过：树底补一句说明，不然「有的文件不显示」全无交代。
    let tree_truncated = app.ws.tree_truncated;
    // 高亮哪一行：侧栏树跟着编辑器当前标签走，右侧「文件」页签的树跟着预览面板
    // 现在显示的那个文件走（在那里点文件名是开进「预览」，与编辑器标签无关）。
    let active_rel = if open_in_editor {
        app.ws.tabs.get(app.ws.active_tab).map(|t| t.rel.clone())
    } else {
        previewed_workspace_file(app, cx)
    };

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
        tree = tree.child(
            div()
                .flex_shrink_0()
                .px(px(12.))
                .py(px(6.))
                .child(crate::chat::live::copyable_text(
                    "workbench-tree-error-copy",
                    err.clone(),
                    11.,
                    theme::RED_INK,
                    cx,
                )),
        );
    } else if rows.is_empty() {
        tree = tree.child(
            div().flex_shrink_0().px(px(12.)).py(px(6.)).child(ui::t(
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
        // 目录：固定的琥珀色（展开 / 收起只换图标，不换颜色）；文件：按类型上色的
        // 图标与颜色，都来自 `ui::file_icon`（与 Git 更改列表、远程目录同一张表）。
        let file_style = crate::ui::file_icon::style(&name);
        let (icon, icon_color) = if is_dir {
            let icon = if expanded {
                IconName::FolderOpen
            } else {
                IconName::Folder
            };
            (icon, crate::ui::file_icon::FOLDER)
        } else if active {
            (file_style.icon, theme::BRAND_600)
        } else {
            (file_style.icon, file_style.color)
        };
        // 目录名比文件名深一档、加粗一档：文件夹与文件一眼分得开。
        let name_color = if active {
            theme::BRAND_600
        } else if is_dir {
            theme::INK
        } else {
            theme::INK_2
        };

        let mut row = ui::h_flex()
            .id(("tree-row", index))
            .h(px(26.))
            // 滚动容器里的行必须 flex_shrink_0：GPUI 默认 flex_shrink = 1，
            // 一旦行数超过面板高度，行会被压扁成几像素（展开目录后「文件都看不见」
            // 就是这个），而不是让容器滚起来。gpui 自己的滚动例子也是这么写的。
            .flex_shrink_0()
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
                    .child(if is_dir {
                        ui::tb(name, 12., name_color, ui::ui_medium())
                    } else {
                        ui::t(name, 12., name_color)
                    }),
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

        if let Some(hint) = crate::views::git_panel::copied_hint(&rel) {
            row = row.child(hint);
        }

        let row = if is_dir {
            row.on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_dir(&rel, cx);
            }))
            .into_any_element()
        } else {
            let doc = crate::preview::is_binary_document(&rel);
            // 复制、添加到对话一律走右键菜单，不单独放图标。
            let menu_path = rel.clone();
            row.on_click(cx.listener(move |this, _, window, cx| {
                if !open_in_editor {
                    // 右侧「文件」页签：点文件名在「预览」页签里打开它，当前页面不动。
                    this.open_file_preview(&rel, window, cx);
                } else if doc {
                    // PDF / Excel / Word: the editor cannot open these binaries,
                    // the preview window renders them as a document tab.
                    this.open_browser_doc(&rel, window, cx);
                } else {
                    this.open_file_in_editor(&rel, window, cx);
                }
            }))
            .context_menu(crate::views::git_panel::tree_file_context_menu(
                cx.entity(),
                menu_path,
            ))
            .into_any_element()
        };
        tree = tree.child(row);
    }

    if tree_truncated && tree_error.is_none() {
        tree = tree.child(
            div()
                .flex_shrink_0()
                .px(px(12.))
                .py(px(6.))
                .child(ui::t(
                    crate::trf!(
                        "已达上限，只列出前 {} 项 —— 收起一些文件夹再看",
                        "Reached the limit: only the first {} entries are listed — collapse some folders",
                        crate::workspace::TREE_ENTRY_LIMIT
                    ),
                    10.5,
                    theme::AMBER_INK,
                )),
        );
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

/// 代码页的代码编辑区：页签 + 编辑器 + 终端，底部贴一条状态栏（dev 分支 /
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
    // 标签上显示的名字：工作区内的文件是相对路径，工作区外的文件（菜单 / 拖放打开）只有
    // 文件名 + 一个「外部」小标，完整路径在状态栏里给。
    let tabs: Vec<(String, bool, bool)> = app
        .ws
        .tabs
        .iter()
        .map(|t| (t.label(), t.dirty(), t.external))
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

    for (index, (label, dirty, external)) in tabs.into_iter().enumerate() {
        let is_active = index == active;
        let name = label.rsplit('/').next().unwrap_or(&label).to_string();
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
                label,
                12.,
                if is_active {
                    theme::BRAND_600
                } else {
                    theme::INK_3
                },
            ))
            .when(external, |s| {
                s.child(ui::pill(
                    crate::ui::i18n::tr("外部", "External"),
                    theme::AMBER_50,
                    theme::AMBER_INK,
                ))
            })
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

/// 详情面板 / 安装卡片上的小按钮：跟状态栏一样矮（22px），不抢编辑器的视觉重量。
fn lsp_card_btn(id: &'static str, label: &'static str) -> Stateful<Div> {
    ui::btn_outline(id, label)
        .h(px(22.))
        .px(px(9.))
        .text_size(px(11.))
}

/// 详情面板某一行里的小按钮（重启 / 日志）：20px 高，和「安装」并排，样式跟
/// `lsp_card_btn` 一路，只是更窄；id 按行带下标，四门服务各是各的。
fn lsp_row_btn(id: (&'static str, usize), label: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(20.))
        .px(px(7.))
        .rounded(px(5.))
        .flex()
        .items_center()
        .flex_shrink_0()
        .cursor_pointer()
        .bg(c(theme::SURFACE))
        .border_1()
        .border_color(c(theme::LINE))
        .text_size(px(10.5))
        .line_height(relative(1.))
        .text_color(c(theme::INK_2))
        .hover(|style| style.bg(c(theme::SURFACE_SOFT)))
        .child(label)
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

/// 一门服务负责哪些语言：详情面板每行服务名下面那一行。
fn server_languages_label(spec: &crate::lsp::ServerSpec) -> String {
    match spec.id {
        "typescript-language-server" => "TypeScript / JavaScript".to_string(),
        "rust-analyzer" => "Rust".to_string(),
        "pyright-langserver" => "Python".to_string(),
        "gopls" => "Go".to_string(),
        other => language_label(other),
    }
}

/// 状态栏上的语言服务入口：「语言服务」四个字 + 一个运行状态图标。
///
/// 两个都在这一个可点的块里——点一下在它正上方展开详情面板。图标只有三种颜色：
/// 绿=就绪，黄=启动中 / 未安装，红=不可用；灰是没有在跑的服务（不在代码页、没开
/// 工作区，或者被「全部停止」按下了）。
pub(crate) fn language_service_segment(app: &mut App, cx: &mut Context<App>) -> AnyElement {
    use crate::app::LspStatus;

    let color = match app.lsp_status() {
        LspStatus::Ready => theme::GREEN,
        LspStatus::Busy => theme::AMBER,
        LspStatus::Bad => theme::RED,
        LspStatus::Idle => theme::INK_4,
    };
    let open = app.lsp_panel_open;
    let installing = app.lsp.installing().is_some();

    let entry = h_flex()
        .id("lsp-entry")
        .relative()
        .h(px(22.))
        .px(px(4.))
        .gap(px(5.))
        .items_center()
        .rounded(px(5.))
        .cursor_pointer()
        .when(open, |row| row.bg(c(theme::LINE_SOFT)))
        .child(ui::t(
            crate::ui::i18n::tr("语言服务", "Language service"),
            11.,
            if open { theme::INK_2 } else { theme::INK_3 },
        ))
        .child(ui::icon(IconName::Zap, 11., color))
        .on_click(cx.listener(|this, _, _, cx| this.toggle_lsp_panel(cx)));

    // 详情面板贴着这个入口的正上方展开；一键安装卡片和它互斥（安装时先看进度）。
    let overlay: Option<AnyElement> = if installing && app.lsp_install_open {
        Some(language_service_install_card(app, cx))
    } else if open {
        Some(language_service_panel(app, cx))
    } else {
        None
    };
    match overlay {
        Some(overlay) => entry.child(overlay).into_any_element(),
        None => entry.into_any_element(),
    }
}

/// 详情面板里的一行快照：先抄出来再画，省得一边借着 `app.lsp` 一边改它。
struct LspRow {
    id: &'static str,
    language: String,
    enabled: bool,
    phase: crate::lsp::service::LspPhase,
    mem: Option<u64>,
    installing: Option<u8>,
    needs_install: bool,
}

/// 语言服务详情面板：贴着状态栏入口的正上方展开。
///
/// 列出每一门服务（圆点、服务名、负责的语言、状态、内存，接着是「重启 / 日志」
/// 两个小按钮，最右一个开关；二进制得靠一键安装补上时「重启」换成「安装」），
/// 底部是「全部重启 / 全部停止 / 查看日志」。
fn language_service_panel(app: &mut App, cx: &mut Context<App>) -> AnyElement {
    use crate::lsp::service::LspPhase;

    let rows: Vec<LspRow> = app
        .lsp
        .servers
        .iter()
        .map(|runtime| LspRow {
            id: runtime.spec.id,
            language: server_languages_label(runtime.spec),
            enabled: !matches!(runtime.phase, LspPhase::Disabled),
            phase: runtime.phase.clone(),
            mem: runtime.mem_mb,
            installing: runtime.install.as_ref().map(|run| run.percent()),
            needs_install: runtime.needs_install,
        })
        .collect();
    let ready = rows
        .iter()
        .filter(|row| row.phase == LspPhase::Ready)
        .count();
    let total = rows.iter().filter(|row| row.enabled).count();
    // 没打开项目时服务没地方跑：这一行说「未绑定工作区」，别让人以为是被人按停的。
    let bound = app.lsp.root.is_some();
    // 轻量模式下语言服务整个停用：开关 / 安装 / 重启 / 全部重启 / 全部停止都点不动，
    // 只有「日志」还能看。
    let light = app.prefs.light_mode;
    let auto_start = app.prefs.lsp_auto_start;

    let mut body = v_flex().py(px(4.));
    if light {
        body = body.child(
            div()
                .px(px(12.))
                .py(px(7.))
                .border_b_1()
                .border_color(c(theme::LINE_SOFT))
                .child(ui::t(
                    crate::ui::i18n::tr(
                        "轻量模式已开启：语言服务已停用",
                        "Light mode is on: language services are disabled",
                    ),
                    10.5,
                    theme::INK_3,
                )),
        );
    } else if !auto_start {
        body = body.child(
            div()
                .px(px(12.))
                .py(px(7.))
                .border_b_1()
                .border_color(c(theme::LINE_SOFT))
                .child(ui::t(
                    crate::ui::i18n::tr(
                        "进入代码页时不会自动启动：点开关或「全部重启」手动启动",
                        "Auto start is off: use a switch or \"Restart all\" to start manually",
                    ),
                    10.5,
                    theme::INK_3,
                )),
        );
    }
    for (index, row) in rows.into_iter().enumerate() {
        // 圆点与状态文字：绿=就绪，琥珀=启动中 / 未安装，红=失败，灰=已关闭 / 已停止
        let (dot, state_text, state_color) = match &row.phase {
            LspPhase::Ready => (
                theme::GREEN,
                crate::ui::i18n::tr("就绪", "Ready").to_string(),
                theme::GREEN_INK,
            ),
            LspPhase::Starting => (
                theme::AMBER,
                crate::ui::i18n::tr("启动中…", "Starting…").to_string(),
                theme::AMBER_INK,
            ),
            LspPhase::NotInstalled => match row.installing {
                Some(percent) => (
                    theme::AMBER,
                    crate::trf!("安装中 {percent}%", "Installing {percent}%"),
                    theme::AMBER_INK,
                ),
                None => (
                    theme::AMBER,
                    crate::ui::i18n::tr("未安装", "Not installed").to_string(),
                    theme::AMBER_INK,
                ),
            },
            LspPhase::Failed(_) => (
                theme::RED,
                crate::ui::i18n::tr("不可用", "Unavailable").to_string(),
                theme::RED_INK,
            ),
            LspPhase::Disabled => (
                theme::INK_4,
                crate::ui::i18n::tr("已关闭", "Off").to_string(),
                theme::INK_3,
            ),
            LspPhase::Stopped => (
                theme::INK_4,
                if light {
                    crate::ui::i18n::tr("轻量模式已停用", "Off in light mode").to_string()
                } else if bound {
                    crate::ui::i18n::tr("已停止", "Stopped").to_string()
                } else {
                    crate::ui::i18n::tr("未绑定工作区", "No workspace").to_string()
                },
                theme::INK_3,
            ),
        };
        let id = row.id;
        let name_color = if row.enabled { theme::INK_2 } else { theme::INK_4 };

        let mut line = h_flex()
            .h(px(42.))
            .px(px(12.))
            .gap(px(9.))
            .items_center()
            .child(ui::dot(dot))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    .child(
                        div()
                            .font_family(theme::mono_font())
                            .text_size(px(11.5))
                            .line_height(relative(1.4))
                            .text_color(c(name_color))
                            .child(id),
                    )
                    .child(
                        h_flex()
                            .gap(px(5.))
                            .items_center()
                            .child(ui::t(row.language, 10.5, theme::INK_3))
                            .child(ui::t("·", 10.5, theme::INK_4))
                            .child(ui::t(state_text, 10.5, state_color))
                            .when_some(row.mem, |line, mem| {
                                line.child(
                                    div()
                                        .font_family(theme::mono_font())
                                        .text_size(px(10.))
                                        .text_color(c(theme::INK_4))
                                        .child(format!("{mem} MB")),
                                )
                            }),
                    ),
            );

        // 没装（或者二进制找得到却跑不起来）：这一行里就能装，不用跑到别处找入口。
        // 二进制在、只是起不来的（初始化失败 / 进程退出）给「重启」，不再挂个「安装」。
        // 轻量模式下没有服务要跑，也就没有这两个入口。
        let actionable = !light && row.enabled && row.installing.is_none();
        if actionable && row.needs_install {
            line = line.child(
                div()
                    .id(("lsp-row-install", index))
                    .h(px(20.))
                    .px(px(8.))
                    .rounded(px(5.))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .flex_shrink_0()
                    .cursor_pointer()
                    .bg(c(theme::BRAND))
                    .text_size(px(10.5))
                    .line_height(relative(1.))
                    .font_weight(ui::ui_medium())
                    .hover(|style| style.bg(c(theme::BRAND_600)))
                    .child(ui::icon(IconName::Download, 10., 0xFFFFFF).text_color(white()))
                    .child(ui::t(
                        crate::ui::i18n::tr("安装", "Install"),
                        10.5,
                        theme::SURFACE,
                    )
                    .text_color(white()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.lsp_install_now(id, cx);
                    })),
            );
        }
        if actionable && !row.needs_install {
            line = line.child(
                lsp_row_btn(
                    ("lsp-row-restart", index),
                    crate::ui::i18n::tr("重启", "Restart"),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.lsp_restart_server(id, cx);
                })),
            );
        }
        // 日志按语言服务分开看：这一行的「日志」只看这一门服务的输出。
        line = line.child(
            lsp_row_btn(("lsp-row-log", index), crate::ui::i18n::tr("日志", "Log")).on_click(
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.lsp_show_server_log(id, cx);
                }),
            ),
        );

        let on = row.enabled;
        let switch = div()
            .id(("lsp-row-switch", index))
            .flex_shrink_0()
            .child(crate::views::settings::switch_knob(on));
        // 轻量模式下开关点不动（灰色不可点）。
        let switch = if light {
            switch
        } else {
            switch.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.toggle_lsp_server(id, cx);
            }))
        };
        line = line.child(switch);

        body = body.child(line);
    }

    v_flex()
        .id("lsp-panel")
        .absolute()
        .left(px(0.))
        .bottom(px(31.))
        .w(px(384.))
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
                    crate::ui::i18n::tr("语言服务", "Language service"),
                    12.,
                    theme::INK,
                    ui::ui_semibold(),
                ))
                .child(ui::t(
                    crate::trf!("{ready} / {total} 就绪", "{ready} / {total} ready"),
                    11.,
                    theme::INK_4,
                ))
                .child(div().flex_1())
                .child(
                    div()
                        .id("lsp-panel-close")
                        .size(px(18.))
                        .rounded(px(4.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|style| style.bg(c(theme::LINE_SOFT)))
                        .child(ui::icon(IconName::X, 11., theme::INK_4))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_lsp_panel(cx))),
                ),
        )
        .child(body)
        .child(
            h_flex()
                .px(px(12.))
                .py(px(9.))
                .gap(px(6.))
                .items_center()
                .border_t_1()
                .border_color(c(theme::LINE_SOFT))
                .bg(c(theme::SURFACE_SOFT))
                .child(
                    lsp_card_btn("lsp-restart-all", crate::ui::i18n::tr("全部重启", "Restart all"))
                        .when(!light, |btn| {
                            btn.on_click(cx.listener(|this, _, _, cx| this.lsp_restart_all(cx)))
                        }),
                )
                .child(
                    lsp_card_btn("lsp-stop-all", crate::ui::i18n::tr("全部停止", "Stop all"))
                        .when(!light, |btn| {
                            btn.on_click(cx.listener(|this, _, _, cx| this.lsp_stop_all_now(cx)))
                        }),
                )
                .child(div().flex_1())
                .child(
                    lsp_card_btn("lsp-log", crate::ui::i18n::tr("查看日志", "Log"))
                        .on_click(cx.listener(|this, _, _, cx| this.lsp_show_log(cx))),
                ),
        )
        .into_any_element()
}

/// 一键安装卡片：三步进度 + 安装日志；和详情面板一样贴在状态栏入口的正上方。
pub(crate) fn language_service_install_card(app: &mut App, cx: &mut Context<App>) -> AnyElement {
    use crate::lsp::install::InstallStage;

    let Some(runtime) = app.lsp.installing() else {
        return div().into_any_element();
    };
    let Some(run) = runtime.install.as_ref() else {
        return div().into_any_element();
    };
    let stage = run.shared.stage();
    let percent = run.percent();
    let env_label = run.shared.env().unwrap_or_default();
    let log_lines = run.shared.log_lines(6);
    let server_id = run.spec.id;
    let note = run.spec.install.note;
    let language = server_languages_label(run.spec);
    let done = matches!(stage, Some(InstallStage::Done));
    let failed = matches!(stage, Some(InstallStage::Failed(_)));
    let checking = matches!(stage, None | Some(InstallStage::Checking));
    let installing = matches!(stage, Some(InstallStage::Installing));
    let done = matches!(stage, Some(InstallStage::Done));
    let failed = matches!(stage, Some(InstallStage::Failed(_)));

    let step = |cx: &mut Context<App>, state: u8, label: String, tail: String| -> AnyElement {
        // state: 0 = 待做，1 = 进行中，2 = 完成
        let mark: AnyElement = match state {
            2 => ui::icon(IconName::Check, 11., theme::GREEN_INK).into_any_element(),
            1 => ui::spinning_icon(cx, IconName::Loader, 11., theme::BRAND_600).into_any_element(),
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
                .on_click(cx.listener(move |this, _, _, cx| this.lsp_install_now(server_id, cx))),
        );
    } else {
        footer = footer.child(
            lsp_card_btn("lsp-install-cancel", crate::ui::i18n::tr("收起", "Hide"))
                .on_click(cx.listener(|this, _, _, cx| {
                    // 只把卡片收起来：后台安装接着跑，跑完照样会把服务起起来。
                    // 这里要是把 `lsp.install` 丢掉，安装结束就没人收得到了。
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
        .left(px(0.))
        .bottom(px(31.))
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
                    cx,
                    step_one_state,
                    crate::ui::i18n::tr("检测运行环境", "Check runtime").to_string(),
                    env_label,
                ))
                .child(step(
                    cx,
                    step_two_state,
                    crate::trf!("安装 {server_id}", "Install {server_id}"),
                    if installing {
                        format!("{percent}%")
                    } else {
                        String::new()
                    },
                ))
                .child(step(
                    cx,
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

/// 一屏文本和每行的颜色：正文整块交给一个 `SelectableText`，这样在「输出 /
/// 终端 / 问题」上能像聊天里那样跨行拖选、⌘C 复制整段；每行一个 div 的话，
/// 选中的永远只有一行，报错根本复制不出来。
fn pane_block<'a>(
    lines: impl Iterator<Item = (&'a str, LineKind)>,
) -> (SharedString, Vec<(std::ops::Range<usize>, HighlightStyle)>) {
    let mut text = String::new();
    let mut highlights = Vec::new();
    for (index, (line, kind)) in lines.enumerate() {
        if index > 0 {
            text.push('\n');
        }
        let start = text.len();
        text.push_str(line);
        if text.len() > start {
            highlights.push((
                start..text.len(),
                HighlightStyle {
                    color: Some(c(term_color(kind))),
                    ..Default::default()
                },
            ));
        }
    }
    (SharedString::from(text), highlights)
}

/// 一个终端标签：标签名 + （多于一个终端时）关闭按钮。
///
/// `label` 由调用方给：普通终端是「终端 N」（按普通终端的序号数，不跟着下标跑），
/// 运行输出标签是目标名（`[web]` 这样）。
fn term_session_tab(
    index: usize,
    label: String,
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
        .child(label);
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
    // 当前标签的来源（普通终端 / 某个运行目标的输出）：正文、底部那条、滚动都看它。
    let term_kind = app.ws.term_kind();
    let lh = app.prefs.terminal_line_height;
    let shell = app.prefs.shell.clone();
    let workspace_dir = app.ws.target().display_root();

    // Everything the current tab shows, joined: one click copies the whole
    // pane (terminal scrollback / build output / problems list) so an error
    // line can be pasted elsewhere without retyping it. The same text is what
    // the body renders as one selectable block (with per-line colours), so
    // dragging across lines works too.
    let (pane, pane_marks) = match current {
        // 终端页有两种标签：普通终端看它自己的回滚内容，运行输出标签看那次会话的
        // 实时日志（会话被名额回收 / 换了工作区就只剩一句提示）。
        TermTab::Terminal => match &term_kind {
            TermKind::Shell => pane_block(
                app.ws
                    .term_lines()
                    .iter()
                    .map(|line| (line.text.as_str(), line.kind)),
            ),
            TermKind::Run { target_id } => match app.run_terminal_lines(target_id) {
                Some(lines) => {
                    pane_block(lines.iter().map(|line| (line.text.as_str(), line.kind)))
                }
                None => pane_block([(run_session_gone(), LineKind::Dim)].into_iter()),
            },
        },
        TermTab::Output => pane_block(
            app.ws
                .output_lines
                .iter()
                .map(|line| (line.text.as_str(), line.kind)),
        ),
        TermTab::Problems => {
            let dim = crate::ui::i18n::tr("未发现", "No issues");
            let ok = crate::ui::i18n::tr("通过", "passed");
            pane_block(app.ws.problems.iter().map(|problem| {
                let kind = if problem.contains(dim) || problem.contains(ok) {
                    LineKind::Ok
                } else {
                    LineKind::Warn
                };
                (problem.as_str(), kind)
            }))
        }
    };
    let pane_text = pane.to_string();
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
    // 标签名：普通终端按它自己的序号叫「终端 N」（运行输出标签不占号），运行输出
    // 标签是目标名 `[web]`。
    let mut shell_ordinal = 0usize;
    for (index, session) in app.ws.term_sessions.iter().enumerate() {
        let label = match &session.kind {
            TermKind::Shell => {
                shell_ordinal += 1;
                crate::trf!("终端 {}", "Terminal {}", shell_ordinal)
            }
            TermKind::Run { target_id } => {
                format!("[{}]", app.run_terminal_label(target_id))
            }
        };
        bar = bar.child(term_session_tab(
            index,
            label,
            index == active_term,
            sessions > 1,
            cx,
        ));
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

    // 正文的滚动句柄：按标签缓存（运行输出按目标、普通终端按下标），跨帧稳定。
    let scroll_key = match (&current, &term_kind) {
        (TermTab::Terminal, TermKind::Run { target_id }) => {
            crate::app::run_term_scroll_key(target_id)
        }
        (TermTab::Terminal, TermKind::Shell) => {
            format!("term-body-shell-{}", app.ws.term_active)
        }
        (TermTab::Output, _) => "term-body-output".to_string(),
        (TermTab::Problems, _) => "term-body-problems".to_string(),
    };
    let body_scroll = crate::chat::live::keyed_scroll_handle(&scroll_key);
    if current == TermTab::Terminal && term_kind.is_run() {
        // 运行输出一直在追加，正文贴着底部看最新一行。`revision` 固定 0：追加日志
        // 不算「用户动作」，用户自己往上翻之后不再把位置抢回底部。
        crate::chat::live::sync_auto_scroll(&scroll_key, &body_scroll, 0);
    }

    let mut body = v_flex()
        .id("term-body")
        .track_scroll(&body_scroll)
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

    if pane.is_empty() {
        // 「输出」页空着时给一句提示，另外两页空着就空着（和原来一样）
        if current == TermTab::Output {
            body = body.child(line_div(
                crate::ui::i18n::tr("暂无构建输出", "No build output yet").to_string(),
                LineKind::Dim,
            ));
        }
    } else {
        // 整屏是一段可拖选的文本：行与行之间的颜色差异交给 highlights，
        // 选中、⌘C 复制由 `TextSelectionLayer` 统一处理。
        body = body.child(
            div()
                .w_full()
                .font_family(theme::mono_font())
                .text_size(px(12.))
                .line_height(relative(lh))
                .text_color(c(term_color(LineKind::Normal)))
                .child(
                    SelectableText::new("term-body-text", pane).highlights(pane_marks),
                ),
        );
    }

    // 底部一条跟着当前标签走：普通终端是输入框（切终端就换成那个终端的输入框），
    // 运行输出标签是状态条 —— 它不接收命令（命令由运行面板管）。
    let input_row: AnyElement = match &term_kind {
        TermKind::Shell => {
            let term_input = app.ws.term_input();
            h_flex()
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
                )
                .into_any_element()
        }
        TermKind::Run { target_id } => run_status_row(app, target_id, cx),
    };

    let _ = window;
    v_flex()
        .size_full()
        .bg(c(theme::TERM_BG))
        .child(bar)
        .child(body)
        .child(input_row)
        .into_any_element()
}

/// 运行会话已经不在了（被名额回收 / 换了工作区）时，正文与状态条上给的那句提示。
fn run_session_gone() -> &'static str {
    crate::ui::i18n::tr("（会话已结束，输出已释放）", "(session ended, output released)")
}

/// 运行输出标签底部那条状态条：状态点 / 转圈 + 状态文字，右边是这次跑的命令，
/// 还活着时给一个「停止」。会话不在了（被名额回收）只留一句提示。
fn run_status_row(app: &App, target_id: &str, cx: &mut Context<App>) -> AnyElement {
    let mut row = h_flex()
        .h(px(34.))
        .w_full()
        .flex_shrink_0()
        .px(px(12.))
        .gap(px(7.))
        .items_center()
        .bg(c(theme::TERM_BG))
        .border_t_1()
        .border_color(c(theme::TERM_SELECTED));
    let Some(info) = app.run_row_info(target_id, false) else {
        return row
            .child(
                div()
                    .font_family(theme::mono_font())
                    .text_size(px(11.5))
                    .text_color(c(theme::TERM_DIM))
                    .child(run_session_gone()),
            )
            .into_any_element();
    };
    let (spinning, text) = crate::views::run_panel::status_text(&info.status, info.elapsed_secs);
    let hex = run_status_color(&info.status);
    row = row
        .when(spinning, |s| {
            s.child(ui::spinning_icon(cx, IconName::LoaderCircle, 11., hex))
        })
        .when(!spinning, |s| s.child(ui::dot(hex)))
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(11.5))
                .line_height(relative(1.))
                .text_color(c(hex))
                .child(text),
        )
        .child(div().flex_1())
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .font_family(theme::mono_font())
                .text_size(px(11.))
                .text_color(c(theme::TERM_DIM))
                .child(crate::chat::truncate_chars(&info.command, 40)),
        );
    if info.status.is_live() {
        let stop_id = target_id.to_string();
        row = row.child(
            div()
                .id("term-run-stop")
                .h(px(22.))
                .px(px(8.))
                .rounded(px(5.))
                .flex()
                .items_center()
                .gap(px(4.))
                .flex_shrink_0()
                .cursor_pointer()
                .bg(c(theme::TERM_SELECTED))
                .text_size(px(11.))
                .line_height(relative(1.))
                .text_color(c(theme::TERM_TEXT))
                .hover(|s| s.bg(c(theme::TERM_BAR)))
                .child(ui::icon(IconName::Square, 8., theme::TERM_ERR))
                .child(crate::ui::i18n::tr("停止", "Stop"))
                .on_click(
                    cx.listener(move |this, _, _, cx| this.run_target_stop(&stop_id, cx)),
                ),
        );
    }
    row.into_any_element()
}

/// 运行状态在深色终端底上的颜色（浅色底用 `views::run_panel` 那套）。
fn run_status_color(status: &RunStatus) -> u32 {
    match status {
        RunStatus::Running => theme::TERM_OK,
        RunStatus::Failed(_) => theme::TERM_ERR,
        RunStatus::Exited { code, stopped }
            if !stopped && matches!(code, Some(code) if *code != 0) =>
        {
            theme::TERM_ERR
        }
        _ => theme::TERM_DIM,
    }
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
