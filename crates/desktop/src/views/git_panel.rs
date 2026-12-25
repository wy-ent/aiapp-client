//! Source control — the commit box and the staged/unstaged change list are the
//! content of the right dock's "Git" tab ([`side_panel`]); the unified diff
//! fills the Source Control page's main area and the dock tab once a file is
//! picked there.

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Editor, GutterStyle};
use gpui_kit::component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::App;
use crate::ui::theme;
use crate::ui::{self, c};
use crate::workspace::git::DiffStats;

fn status_letter(letter: char, size: f32) -> Div {
    div()
        .w(px(12.))
        .flex_shrink_0()
        .text_size(px(size))
        .font_weight(ui::ui_semibold())
        .line_height(relative(1.))
        .text_color(theme::git_status_color(letter))
        .child(letter.to_string())
}

fn file_icon(name: &str) -> IconName {
    if name.ends_with(".js") || name.ends_with(".html") || name.ends_with(".css") {
        IconName::FileCode
    } else {
        IconName::File
    }
}

/// 15px checkbox in the change list. Its state mirrors the git index:
/// ticked = staged (will be committed), unticked = still only in the worktree.
fn file_checkbox(checked: bool) -> Div {
    let box_div = div()
        .size(px(15.))
        .rounded(px(4.))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0();
    if checked {
        box_div
            .bg(c(theme::BRAND))
            .child(ui::icon(IconName::Check, 10., theme::SURFACE))
    } else {
        box_div
            .bg(c(theme::SURFACE))
            .border_1()
            .border_color(c(theme::LINE))
    }
}

/// Key the "已复制" flash of a copied path is stored under, shared by the
/// change-list rows and the diff header so either one can confirm a copy.
fn copy_key(path: &str) -> String {
    format!("git-copy:{path}")
}

/// Right-click menu of a changed file: copy its path or just its file name,
/// hand it to the conversation, or ignore it so it stops being committed.
fn file_context_menu(
    app: Entity<App>,
    path: String,
) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
    move |menu, _, _| {
        let name = path.rsplit('/').next().unwrap_or(&path).to_string();

        let path_for_copy = path.clone();
        let app_for_path = app.clone();
        let path_for_name = path.clone();
        let app_for_name = app.clone();
        let path_for_ignore = path.clone();
        let app_for_ignore = app.clone();

        menu.item(
            PopupMenuItem::new(crate::ui::i18n::tr("复制路径", "Copy path"))
                .icon(IconName::Copy)
                .on_click(move |_, _, cx| {
                    let path = path_for_copy.clone();
                    let key = copy_key(&path);
                    app_for_path.update(cx, |this, cx| {
                        this.copy_with_feedback(key, path, cx);
                    });
                }),
        )
        .item(
            PopupMenuItem::new(crate::ui::i18n::tr("复制文件名", "Copy file name"))
                .icon(IconName::File)
                .on_click(move |_, _, cx| {
                    // Flash the row's hint too: it is keyed by the full path.
                    let key = copy_key(&path_for_name);
                    app_for_name.update(cx, |this, cx| {
                        this.copy_with_feedback(key, name.clone(), cx);
                    });
                }),
        )
        .separator()
        // Ignoring writes the path into `.gitignore` and, for a file git
        // already tracks, drops it from the index — otherwise the entry alone
        // would not stop it from being committed.
        .item(
            PopupMenuItem::new(crate::ui::i18n::tr("添加到 .gitignore", "Add to .gitignore"))
                .icon(IconName::EyeOff)
                .on_click(move |_, window, cx| {
                    let path = path_for_ignore.clone();
                    app_for_ignore.update(cx, |this, cx| {
                        this.git_ignore(&path, window, cx);
                    });
                }),
        )
        .separator()
        // Reserved slot: handing the file to the conversation. The path is
        // what the composer would take first; its diff follows once the
        // composer accepts attachments. Drop `.disabled(true)` and call
        // `App::add_file_to_chat(&path, window, cx)` here to switch it on.
        .item(
            PopupMenuItem::new(crate::ui::i18n::tr("添加到对话", "Add to conversation"))
                .icon(IconName::MessageSquarePlus)
                .disabled(true),
        )
    }
}

/// Momentary "已复制" hint in place of the old copy icon, shown after a copy
/// from the right-click menu.
fn copied_hint(path: &str) -> Option<Div> {
    crate::chat::live::chip_copied(&copy_key(path)).then(|| {
        div().flex_shrink_0().child(ui::t(
            crate::ui::i18n::tr("已复制", "Copied"),
            10.5,
            theme::BRAND_600,
        ))
    })
}

// -------------------------------------------------------------------------
// Left: staged / unstaged / recent commits
// -------------------------------------------------------------------------

fn section_row(
    label: &'static str,
    count: usize,
    action: Option<(&'static str, &'static str, bool)>,
    cx: &mut Context<App>,
    action_kind: u8,
) -> AnyElement {
    let mut row = h_flex()
        .w_full()
        .h(px(30.))
        .px(px(12.))
        .gap(px(6.))
        .items_center()
        .flex_shrink_0()
        .child(ui::tb(label, 11.5, theme::INK_2, ui::ui_medium()))
        .child(
            div()
                .text_size(px(10.5))
                .text_color(c(theme::INK_4))
                .child(count.to_string()),
        )
        .child(div().flex_1());
    if let Some((id, text, enabled)) = action {
        let label = if enabled {
            text.to_string()
        } else {
            text.to_string()
        };
        let mut btn = div()
            .id(id)
            .h(px(20.))
            .px(px(6.))
            .rounded(px(5.))
            .flex()
            .items_center()
            .text_size(px(10.5))
            .line_height(relative(1.))
            .font_weight(ui::ui_medium())
            .text_color(c(if enabled { theme::BRAND_600 } else { theme::INK_4 }))
            .child(label);
        if enabled {
            btn = btn
                .cursor_pointer()
                .hover(|s| s.bg(c(theme::BRAND_50)))
                .on_click(cx.listener(move |this, _, window, cx| match action_kind {
                    1 => this.git_stage_all(window, cx),
                    2 => this.git_unstage_all(window, cx),
                    _ => {}
                }));
        }
        row = row.child(btn);
    }
    row.into_any_element()
}

/// Commit box + staged/unstaged change list. Rendered inside the sidebar's
/// "Git" tab, so it fills whatever width the sidebar gives it.
pub fn changes_list(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let staged: Vec<(String, char)> = app
        .git
        .status
        .staged
        .iter()
        .map(|f| (f.path.clone(), f.status))
        .collect();
    let unstaged: Vec<(String, char)> = app
        .git
        .status
        .unstaged
        .iter()
        .map(|f| (f.path.clone(), f.status))
        .collect();
    let selected = app.git.selected.clone();
    let commits = app.git.commits.clone();
    let is_repo = app.git.status.is_repo;
    let auto_stage = app.git.auto_stage;
    let status_error = app.git.status.error.clone();

    // The commit box sits at the top of this column, right above the staged
    // changes — there is no separate right-hand panel any more.
    let commit_area = if is_repo {
        Some(commit_box(app, window, cx))
    } else {
        None
    };

    let mut body = v_flex()
        .id("git-changes")
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scroll()
        .py(px(2.));

    if !is_repo {
        let message = status_error.unwrap_or_else(|| crate::ui::i18n::tr("当前工作区不是 Git 仓库", "Current workspace is not a Git repository").to_string());
        body = body.child(div().px(px(12.)).py(px(10.)).child(
            crate::chat::live::copyable_text(
                "git-status-error-copy",
                message,
                11.5,
                theme::INK_4,
                cx,
            ),
        ));
    } else {
        // Staged changes.
        body = body.child(section_row(
            crate::ui::i18n::tr("暂存的更改", "Staged changes"),
            staged.len(),
            Some(("git-unstage-all", crate::ui::i18n::tr("取消暂存", "Unstage"), !staged.is_empty())),
            cx,
            2,
        ));
        if staged.is_empty() {
            // Nothing staged is not a dead end any more: ticking a checkbox
            // picks files, and with no manual pick a commit takes the whole
            // worktree — say which one is in effect.
            let unstaged_len = unstaged.len();
            let hint = if unstaged_len == 0 {
                crate::ui::i18n::tr("还没有暂存的文件", "No staged files yet").to_string()
            } else if auto_stage {
                crate::trf!(
                    "勾选复选框选择要提交的文件；不勾选则提交时自动暂存全部 {unstaged_len} 个更改",
                    "Tick the checkboxes to pick files; with nothing ticked all {unstaged_len} changes are staged on commit"
                )
            } else {
                crate::ui::i18n::tr(
                    "勾选复选框选择要提交的文件",
                    "Tick the checkboxes to pick the files to commit",
                )
                .to_string()
            };
            body = body.child(
                div().px(px(14.)).pb(px(6.)).child(ui::t(hint, 11., theme::INK_4)),
            );
        }
        for (index, (path, status)) in staged.iter().cloned().enumerate() {
            let is_selected = selected.as_ref() == Some(&(path.clone(), true));
            let name = path.rsplit('/').next().unwrap_or(&path).to_string();
            let path_for_btn = path.clone();
            let path_for_check = path.clone();
            let path_for_menu = path.clone();
            let row = h_flex()
                .id(("git-staged", index))
                .h(px(28.))
                .w_full()
                .px(px(12.))
                .gap(px(7.))
                .items_center()
                .cursor_pointer()
                .when(is_selected, |s| s.bg(c(theme::BRAND_50)))
                .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
                .child(
                    div()
                        .id(("git-staged-check", index))
                        // 只挡点击不挡滚轮：`occlude()` 会让后面的滚动列表收不到滚轮。
                        .block_mouse_except_scroll()
                        .cursor_pointer()
                        .child(file_checkbox(true))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.git_toggle_file(&path_for_check, true, window, cx);
                        })),
                )
                .child(status_letter(status, 11.))
                .child(ui::icon(file_icon(&name), 12., theme::INK_4))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .child(ui::t(
                            path.clone(),
                            12.,
                            if is_selected {
                                theme::BRAND_600
                            } else {
                                theme::INK_2
                            },
                        )),
                )
                .when_some(copied_hint(&path), |s, hint| s.child(hint))
                .child(
                    div()
                        .id(("git-unstage-row", index))
                        .block_mouse_except_scroll()
                        .size(px(20.))
                        .rounded(px(4.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(c(theme::LINE_SOFT)))
                        .child(ui::icon(IconName::Minus, 11., theme::INK_4))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.git_unstage(&path_for_btn, window, cx);
                        })),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.git_dock_open_diff(&path, true, cx);
                }))
                .context_menu(file_context_menu(cx.entity(), path_for_menu));
            body = body.child(row);
        }

        // Unstaged changes.
        body = body.child(section_row(
            crate::ui::i18n::tr("未暂存的更改", "Unstaged changes"),
            unstaged.len(),
            Some(("git-stage-all", crate::ui::i18n::tr("全部暂存", "Stage all"), !unstaged.is_empty())),
            cx,
            1,
        ));
        if unstaged.is_empty() {
            body = body.child(
                div().px(px(14.)).pb(px(6.)).child(ui::t(
                    crate::ui::i18n::tr("工作区没有未提交的更改", "No uncommitted changes in the workspace"),
                    11.,
                    theme::INK_4,
                )),
            );
        }
        for (index, (path, status)) in unstaged.iter().cloned().enumerate() {
            let is_selected = selected.as_ref() == Some(&(path.clone(), false));
            let name = path.rsplit('/').next().unwrap_or(&path).to_string();
            let path_for_btn = path.clone();
            let path_for_check = path.clone();
            let path_for_menu = path.clone();
            let row = h_flex()
                .id(("git-unstaged", index))
                .h(px(28.))
                .w_full()
                .px(px(12.))
                .gap(px(7.))
                .items_center()
                .cursor_pointer()
                .when(is_selected, |s| s.bg(c(theme::BRAND_50)))
                .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
                .child(
                    div()
                        .id(("git-unstaged-check", index))
                        .block_mouse_except_scroll()
                        .cursor_pointer()
                        .child(file_checkbox(false))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.git_toggle_file(&path_for_check, false, window, cx);
                        })),
                )
                .child(status_letter(status, 11.))
                .child(ui::icon(file_icon(&name), 12., theme::INK_4))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .child(ui::t(
                            path.clone(),
                            12.,
                            if is_selected {
                                theme::BRAND_600
                            } else {
                                theme::INK_2
                            },
                        )),
                )
                .when_some(copied_hint(&path), |s, hint| s.child(hint))
                .child(
                    div()
                        .id(("git-stage-row", index))
                        .block_mouse_except_scroll()
                        .size(px(20.))
                        .rounded(px(4.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(|s| s.bg(c(theme::LINE_SOFT)))
                        .child(ui::icon(IconName::Plus, 11., theme::INK_4))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.git_stage(&path_for_btn, window, cx);
                        })),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.git_dock_open_diff(&path, false, cx);
                }))
                .context_menu(file_context_menu(cx.entity(), path_for_menu));
            body = body.child(row);
        }
    }

    // Divider + recent commits.
    body = body.child(div().my(px(6.)).child(ui::hline(theme::LINE_SOFT)));
    body = body.child(
        h_flex()
            .w_full()
            .h(px(26.))
            .px(px(12.))
            .gap(px(6.))
            .items_center()
            .flex_shrink_0()
            .child(ui::tb(crate::ui::i18n::tr("最近提交", "Recent commits"), 11.5, theme::INK_2, ui::ui_medium()))
            .child(div().flex_1())
            .child(
                div()
                    .id("git-history")
                    .h(px(20.))
                    .px(px(6.))
                    .rounded(px(5.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .text_size(px(10.5))
                    .text_color(c(theme::INK_3))
                    .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
                    .child(crate::ui::i18n::tr("历史", "History")),
            ),
    );
    if commits.is_empty() {
        body = body.child(
            div().px(px(12.)).py(px(4.)).child(ui::t(crate::ui::i18n::tr("暂无提交历史", "No commit history yet"), 11., theme::INK_4)),
        );
    }
    for (index, commit) in commits.into_iter().enumerate() {
        body = body.child(
            h_flex()
                .id(("git-commit-row", index))
                .w_full()
                .px(px(12.))
                .py(px(5.))
                .gap(px(8.))
                .items_start()
                .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
                .child(
                    div()
                        .w(px(48.))
                        .flex_shrink_0()
                        .child(ui::mono(commit.hash, 10.5, theme::BRAND_600)),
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
                                    commit.subject,
                                    11.5,
                                    theme::INK,
                                    ui::ui_medium(),
                                )),
                        )
                        .child(ui::t(
                            format!("{} · {}", commit.author, commit.time),
                            10.5,
                            theme::INK_4,
                        )),
                ),
        );
    }

    let _ = window;
    let mut column = v_flex()
        .w_full()
        .h_full()
        .bg(c(theme::SURFACE));
    if let Some(commit_area) = commit_area {
        column = column.child(commit_area);
    }
    column.child(body).into_any_element()
}

// -------------------------------------------------------------------------
// Right dock panel: the "Git" tab
// -------------------------------------------------------------------------

/// 右侧面板「Git」页签的内容：默认是更改列表（提交框 + 暂存 / 未暂存 + 最近提交，
/// 即 [`changes_list`]）；在列表里点一条更改就换成本文件的差异视图（[`side_diff`]）。
pub fn side_panel(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    if app.git.dock_diff && app.git.selected.is_some() {
        side_diff(app, window, cx)
    } else {
        changes_list(app, window, cx)
    }
}

/// 侧板的差异视图：一行头部（「更改」回列表 + 状态字母 + 文件路径 + 复制）下面就是
/// 整份差异，差异行与源代码管理整页共用 [`diff_body`]（同样是按面板宽度折行、
/// 只排可见行）。
fn side_diff(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let Some((path, staged)) = app.git.selected.clone() else {
        // `side_panel` 已经挡掉了这种情况；选中文件没了（提交完 / 换了工作区）
        // 就退回更改列表，不留一片空白。
        return changes_list(app, window, cx);
    };
    let letter = if staged {
        app.git
            .status
            .staged
            .iter()
            .find(|f| f.path == path)
            .map(|f| f.status)
    } else {
        app.git
            .status
            .unstaged
            .iter()
            .find(|f| f.path == path)
            .map(|f| f.status)
    };
    let name = path.rsplit('/').next().unwrap_or(&path).to_string();
    let path_for_copy = path.clone();

    let head = h_flex()
        .h(px(34.))
        .w_full()
        .flex_shrink_0()
        .px(px(8.))
        .gap(px(6.))
        .items_center()
        .bg(c(theme::SURFACE_SOFT))
        .border_b_1()
        .border_color(c(theme::LINE))
        .child(
            h_flex()
                .id("git-dock-changes")
                .h(px(24.))
                .px(px(7.))
                .gap(px(4.))
                .items_center()
                .flex_shrink_0()
                .rounded(px(6.))
                .cursor_pointer()
                .bg(c(theme::SURFACE))
                .border_1()
                .border_color(c(theme::LINE))
                .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
                .text_size(px(11.5))
                .line_height(relative(1.))
                .text_color(c(theme::INK_2))
                .child(ui::icon(IconName::ArrowLeft, 11., theme::INK_3))
                .child(crate::ui::i18n::tr("更改", "Changes"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.git.dock_diff = false;
                    cx.notify();
                })),
        )
        .when_some(letter, |s, letter| s.child(status_letter(letter, 11.)))
        .child(ui::icon(file_icon(&name), 12., theme::INK_4))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .child(ui::mono(path.clone(), 11.5, theme::INK_2)),
        )
        .when_some(copied_hint(&path), |s, hint| s.child(hint))
        .child(
            ui::icon_btn(
                "git-dock-copy",
                IconName::Copy,
                theme::INK_3,
                theme::SURFACE_SOFT,
            )
            .size(px(24.))
            .on_click(cx.listener(move |this, _, _, cx| {
                let path = path_for_copy.clone();
                let key = copy_key(&path);
                this.copy_with_feedback(key, path, cx);
            })),
        );

    // 差异文本变了（`diff_rev`）才重新解析；之后每帧复用解析结果、只排可见行。
    let rev = app.git.diff_rev;
    app.git
        .diff_view
        .sync(DiffSource::Full, rev, &app.git.diff_text);

    let _ = window;
    v_flex()
        .size_full()
        .min_w_0()
        .bg(c(theme::SURFACE))
        .child(head)
        .child(diff_body(
            "git-dock-diff",
            &app.git.diff_view,
            &app.git.diff_text,
            crate::ui::i18n::tr(
                "没有可显示的差异（文件内容与暂存区一致）",
                "No diff to show (file matches the index)",
            ),
        ))
        .into_any_element()
}

// -------------------------------------------------------------------------
// Center: diff tabs + unified diff
// -------------------------------------------------------------------------

pub fn diff_area(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let selected = app.git.selected.clone();

    // Build tab list: staged first, then unstaged (deduplicated by path).
    let mut tabs: Vec<(String, bool, char)> = Vec::new();
    for f in &app.git.status.staged {
        tabs.push((f.path.clone(), true, f.status));
    }
    for f in &app.git.status.unstaged {
        tabs.push((f.path.clone(), false, f.status));
    }
    let active_index = selected.as_ref().and_then(|(path, staged)| {
        tabs.iter()
            .position(|(p, s, _)| p == path && s == staged)
    });

    let mut tab_bar = h_flex()
        .h(px(34.))
        .w_full()
        .flex_shrink_0()
        .bg(c(theme::SURFACE_SOFT))
        .border_b_1()
        .border_color(c(theme::LINE))
        .items_center()
        .gap(px(1.));
    if tabs.is_empty() {
        tab_bar = tab_bar.child(
            div()
                .px(px(12.))
                .child(ui::t(crate::ui::i18n::tr("没有更改的文件", "No changed files"), 11.5, theme::INK_4)),
        );
    }
    for (index, (path, staged, status)) in tabs.into_iter().enumerate() {
        let is_active = active_index == Some(index);
        let name = path.rsplit('/').next().unwrap_or(&path).to_string();
        let tab = h_flex()
            .id(("diff-tab", index))
            .relative()
            .h(px(34.))
            .px(px(10.))
            .gap(px(6.))
            .items_center()
            .cursor_pointer()
            .flex_shrink_0()
            .when(is_active, |s| s.bg(c(theme::SURFACE)))
            .when(!is_active, |s| s.hover(|h| h.bg(c(theme::SURFACE))))
            .child(status_letter(status, 10.))
            .child(ui::icon(file_icon(&name), 12., theme::INK_4))
            .child(ui::t(
                path.clone(),
                12.,
                if is_active {
                    theme::BRAND_600
                } else {
                    theme::INK_3
                },
            ))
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
            .on_click(cx.listener(move |this, _, _, cx| {
                this.git_select(&path, staged, cx);
            }));
        tab_bar = tab_bar.child(tab);
    }

    let stats = app.git.diff_stats.clone();
    let head = if let Some((path, staged)) = selected.clone() {
        ui::h_flex()
            .h(px(34.))
            .w_full()
            .flex_shrink_0()
            .px(px(12.))
            .gap(px(8.))
            .items_center()
            .border_b_1()
            .border_color(c(theme::LINE))
            .child(ui::pill(
                format!("+{}", stats.added),
                theme::GREEN_50,
                theme::GREEN_INK,
            ))
            .child(ui::pill(
                format!("−{}", stats.removed),
                theme::RED_50,
                theme::RED_INK,
            ))
            .child(
                div()
                    .id("git-diff-path")
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(ui::mono(path.clone(), 12., theme::INK))
                    .context_menu(file_context_menu(cx.entity(), path.clone())),
            )
            .when_some(copied_hint(&path), |s, hint| s.child(hint))
            .child(ui::t(
                if staged {
                    crate::ui::i18n::tr("统一视图 · 已暂存", "Unified view · staged")
                } else {
                    crate::ui::i18n::tr("统一视图 · 未暂存", "Unified view · unstaged")
                },
                11.,
                theme::INK_4,
            ))
            .into_any_element()
    } else {
        h_flex()
            .h(px(34.))
            .w_full()
            .flex_shrink_0()
            .px(px(12.))
            .items_center()
            .border_b_1()
            .border_color(c(theme::LINE))
            .child(ui::t(crate::ui::i18n::tr("选择一个文件查看差异", "Select a file to view the diff"), 11.5, theme::INK_4))
            .into_any_element()
    };

    // 没有选中文件时给一句引导；选中了文件就交给共用的差异渲染
    // （对话页右侧的「变更预览」面板用的是同一个函数）。
    let body: AnyElement = if selected.is_none() {
        v_flex()
            .id("diff-scroll")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .py(px(4.))
            .child(
                v_flex()
                    .w_full()
                    .pt(px(40.))
                    .items_center()
                    .child(ui::t(crate::ui::i18n::tr("从左侧选择一个文件查看差异", "Select a file on the left to view the diff"), 12., theme::INK_4)),
            )
            .into_any_element()
    } else {
        // 差异文本变了（`diff_rev`）才重新解析；之后每帧复用解析结果、只排可见行。
        let rev = app.git.diff_rev;
        app.git
            .diff_view
            .sync(DiffSource::Full, rev, &app.git.diff_text);
        diff_body(
            "diff-scroll",
            &app.git.diff_view,
            &app.git.diff_text,
            crate::ui::i18n::tr(
                "没有可显示的差异（文件内容与暂存区一致）",
                "No diff to show (file matches the index)",
            ),
        )
    };

    let _ = window;
    v_flex()
        .flex_1()
        .min_w_0()
        .h_full()
        .child(tab_bar)
        .child(head)
        .child(body)
        .into_any_element()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DiffKind {
    Hunk,
    Add,
    Del,
    Ctx,
    Note,
}

struct DiffLine {
    kind: DiffKind,
    old: String,
    new: String,
    sig: &'static str,
    code: String,
}

fn parse_hunk_header(line: &str) -> Option<(usize, usize)> {
    let rest = line.strip_prefix("@@")?;
    let end = rest.find("@@")?;
    let inner = &rest[..end];
    let mut old = None;
    let mut new = None;
    for part in inner.split_whitespace() {
        if let Some(num) = part.strip_prefix('-') {
            old = num.split(',').next().and_then(|n| n.parse::<usize>().ok());
        } else if let Some(num) = part.strip_prefix('+') {
            new = num.split(',').next().and_then(|n| n.parse::<usize>().ok());
        }
    }
    Some((old?.max(1), new?.max(1)))
}

fn parse_diff(text: &str) -> Vec<DiffLine> {
    let mut out = Vec::new();
    let mut old_no = 1usize;
    let mut new_no = 1usize;
    let mut in_hunk = false;
    for raw in text.lines() {
        if raw.starts_with("@@") {
            if let Some((a, b)) = parse_hunk_header(raw) {
                old_no = a;
                new_no = b;
            }
            out.push(DiffLine {
                kind: DiffKind::Hunk,
                old: String::new(),
                new: String::new(),
                sig: "",
                code: raw.to_string(),
            });
            in_hunk = true;
            continue;
        }
        if !in_hunk {
            // Skip `diff --git`, `index`, `--- a/...`, `+++ b/...` headers.
            continue;
        }
        if let Some(rest) = raw.strip_prefix('+') {
            out.push(DiffLine {
                kind: DiffKind::Add,
                old: String::new(),
                new: new_no.to_string(),
                sig: "+",
                code: rest.to_string(),
            });
            new_no += 1;
        } else if let Some(rest) = raw.strip_prefix('-') {
            out.push(DiffLine {
                kind: DiffKind::Del,
                old: old_no.to_string(),
                new: String::new(),
                sig: "-",
                code: rest.to_string(),
            });
            old_no += 1;
        } else if let Some(rest) = raw.strip_prefix(' ') {
            out.push(DiffLine {
                kind: DiffKind::Ctx,
                old: old_no.to_string(),
                new: new_no.to_string(),
                sig: " ",
                code: rest.to_string(),
            });
            old_no += 1;
            new_no += 1;
        } else if raw.starts_with('\\') {
            out.push(DiffLine {
                kind: DiffKind::Note,
                old: String::new(),
                new: String::new(),
                sig: "",
                code: raw.to_string(),
            });
        } else {
            out.push(DiffLine {
                kind: DiffKind::Ctx,
                old: old_no.to_string(),
                new: new_no.to_string(),
                sig: " ",
                code: raw.to_string(),
            });
            old_no += 1;
            new_no += 1;
        }
    }
    out
}

/// 差异文本从哪儿来：「这条对话对这个文件的更改」还是「文件相对 git 的整份差异」。
/// 解析缓存按它 + 文本版本号区分。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum DiffSource {
    Changes,
    Full,
}

/// 一行差异的基础行高（与 [`diff_row`] 的单行高度一致）：虚拟列表第一帧就按它估
/// 滚动条长度，真正渲染到某一行之后换成那行的实际高度（长行折行后更高）。
const DIFF_ROW_H: f32 = 22.;

/// 一份差异的渲染状态：解析好的行 + 虚拟列表（`list`）的滚动 / 测量状态。
///
/// 差异区每帧都会渲染：一份大文件的差异动辄上万行，逐帧从头 `parse_diff`（每行
/// 四个 `String`）、再把每一行都排成元素、还要整份克隆一次文本，滚轮一动就卡。
/// 这里按 `(来源, 文本版本号)` 缓存解析结果 —— 文本没变就直接复用，顺手数出的增删
/// 行数也一起缓存；渲染交给 `list`，每帧只排可见的那几十行。
pub(crate) struct DiffView {
    /// 上次解析时的来源与文本版本号（`GitState::diff_rev` / `FilePreview::changes_rev`）。
    key: Option<(DiffSource, u64)>,
    rows: Rc<Vec<DiffLine>>,
    /// 解析时顺手数出的增删行数（「更改」视图的头部胶囊用它，不再逐帧重扫文本）。
    stats: DiffStats,
    list: ListState,
}

impl DiffView {
    pub(crate) fn new() -> Self {
        Self {
            key: None,
            rows: Rc::new(Vec::new()),
            stats: DiffStats::default(),
            list: ListState::new(0, ListAlignment::Top, px(0.))
                .with_uniform_item_height(px(DIFF_ROW_H)),
        }
    }

    /// 跟上当前差异文本：来源与版本号都没变就什么都不做；变了才重新解析整份差异
    /// 并重置虚拟列表（行数与各行高度都变了）。
    fn sync(&mut self, source: DiffSource, rev: u64, text: &str) {
        if self.key == Some((source, rev)) {
            return;
        }
        let rows = parse_diff(text);
        let mut stats = DiffStats::default();
        for row in &rows {
            match row.kind {
                DiffKind::Add => stats.added += 1,
                DiffKind::Del => stats.removed += 1,
                _ => {}
            }
        }
        self.list.reset(rows.len());
        self.rows = Rc::new(rows);
        self.stats = stats;
        self.key = Some((source, rev));
    }

    /// 这份差异的增删行数（由 [`DiffView::sync`] 解析时算好）。
    fn stats(&self) -> DiffStats {
        DiffStats {
            added: self.stats.added,
            removed: self.stats.removed,
        }
    }
}

fn diff_row(line: &DiffLine) -> AnyElement {
    let (bg, fg) = match line.kind {
        DiffKind::Hunk => (theme::DIFF_HUNK_BG, theme::INK_3),
        DiffKind::Add => (theme::DIFF_ADD_BG, theme::INK_2),
        DiffKind::Del => (theme::DIFF_DEL_BG, theme::INK_2),
        DiffKind::Ctx => (theme::SURFACE, theme::INK_2),
        DiffKind::Note => (theme::SURFACE, theme::INK_4),
    };
    let sig_color = match line.kind {
        DiffKind::Add => theme::GREEN_INK,
        DiffKind::Del => theme::RED_INK,
        _ => theme::INK_4,
    };
    let code_color = match line.kind {
        DiffKind::Add => theme::GREEN_INK,
        DiffKind::Del => theme::RED_INK,
        _ => fg,
    };
    // 行号 + 增删标记这一列固定在 22px 的小行里，跟着差异行的第一行走：代码
    // 折成多行时行号还是对齐第一行，不会撑开成一列被拉高的空行号。
    let gutter = h_flex()
        .h(px(22.))
        .flex_shrink_0()
        .child(
            div()
                .w(px(38.))
                .pr(px(6.))
                .flex_shrink_0()
                .text_align(TextAlign::Right)
                .font_family(theme::mono_font())
                .text_size(px(10.5))
                .text_color(c(theme::INK_4))
                .child(line.old.clone()),
        )
        .child(
            div()
                .w(px(38.))
                .pr(px(6.))
                .flex_shrink_0()
                .text_align(TextAlign::Right)
                .font_family(theme::mono_font())
                .text_size(px(10.5))
                .text_color(c(theme::INK_4))
                .child(line.new.clone()),
        )
        .child(
            div()
                .w(px(16.))
                .flex_shrink_0()
                .flex()
                .justify_center()
                .font_family(theme::mono_font())
                .text_size(px(11.))
                .font_weight(ui::ui_semibold())
                .text_color(c(sig_color))
                .child(line.sig),
        );
    h_flex()
        .w_full()
        .flex_shrink_0()
        .items_start()
        .bg(c(bg))
        .child(gutter)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .py(px(2.))
                .pr(px(10.))
                // 长行按面板宽度折行，而不是被右边缘裁掉：预览面板最窄只有
                // 320px，一整行代码 / minified js / 长 URL 横着看不到后半截。
                // 一行的上下留白 + 1.55 行高正好凑回原来 22px 的行高。
                .whitespace_normal()
                .font_family(theme::mono_font())
                .text_size(px(11.5))
                .line_height(relative(1.55))
                .text_color(c(code_color))
                .child(line.code.clone()),
        )
        .into_any_element()
}

/// 统一差异的滚动本体：`view` 是解析缓存的 [`DiffView`]（文本没变就不重新解析），
/// 行由虚拟列表 `list` 只渲染可见的那几十行，长行仍按面板宽度折行（见 [`diff_row`]）。
/// 源代码管理页和对话页右侧的「变更预览」面板共用这一份渲染，`empty_hint` 在
/// 没有任何可显示的行时顶上（那时 `text` 会被原样显示出来，例如 git 报的错误信息）。
fn diff_body(
    id: &'static str,
    view: &DiffView,
    text: &str,
    empty_hint: &'static str,
) -> AnyElement {
    if view.rows.is_empty() {
        let message = if text.trim().is_empty() {
            empty_hint.to_string()
        } else {
            text.trim().to_string()
        };
        return v_flex()
            .id(id)
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .py(px(4.))
            .child(
                div()
                    .px(px(14.))
                    .py(px(8.))
                    .child(ui::t(message, 12., theme::INK_3)),
            )
            .into_any_element();
    }
    // 只把 `Rc` 挪进渲染闭包（不是整份差异文本）：可见行按需取，每帧只排看得见的
    // 那几十行。
    let rows = view.rows.clone();
    div()
        .id(id)
        .relative()
        .flex_1()
        .min_h_0()
        .w_full()
        .py(px(4.))
        .child(
            list(view.list.clone(), move |index, _window, _cx| {
                diff_row(&rows[index])
            })
            .w_full()
            .h_full(),
        )
        .child(
            div().absolute().inset_0().child(
                Scrollbar::vertical(&view.list)
                    .id(SharedString::from(format!("diff-scrollbar-{id}")))
                    .mode(ScrollbarMode::Always)
                    .viewport_from_layout()
                    .styles(|styles| {
                        styles
                            .track(|track| track.bg(c(theme::SURFACE_SOFT)).width(px(10.)))
                            .thumb(|thumb| {
                                thumb
                                    .bg(c(theme::LINE))
                                    .width(px(6.))
                                    .radius(px(3.))
                                    .min_length(px(32.))
                            })
                            .thumb_hover(|thumb| {
                                thumb
                                    .bg(c(theme::INK_4))
                                    .width(px(7.))
                                    .radius(px(3.5))
                            })
                            .thumb_active(|thumb| {
                                thumb
                                    .bg(c(theme::BRAND_600))
                                    .width(px(7.))
                                    .radius(px(3.5))
                            })
                    }),
            ),
        )
        .into_any_element()
}

// -------------------------------------------------------------------------
// 对话页右侧：文件预览面板（变更列表里点中的那个文件）
// -------------------------------------------------------------------------

/// 预览面板的开合状态。同一时刻只有一个预览面板，所以是一个固定 key；
/// 面板表本身有容量上限，不会随对话 / 轮次累积。
const DIFF_PREVIEW_KEY: &str = "diff-preview";

/// 预览面板可拖动的宽度区间（默认宽度在 `prefs.preview_panel_width`）。
/// 下限够放下一行 `@@` 差异，上限不把对话区挤没。
const PREVIEW_MIN_W: f32 = 320.;
const PREVIEW_MAX_W: f32 = 900.;

/// 把「文件预览」面板停靠在对话列右边，中间是可拖动的分隔：面板宽度就是用户上次
/// 拖到的宽度（`prefs.preview_panel_width`），改窗口大小时保持不动（`.fixed()`），
/// 左边的对话列让出位置。`content` 是对话列，`panel` 是 [`diff_preview_panel`]。
///
/// 与 `views/dev.rs::dock_browser` 同一套：宽度在拖动过程中只存在分栏实体里，松手
/// 之后才写回偏好。
pub fn dock_file_preview(
    app: &mut App,
    content: AnyElement,
    panel: AnyElement,
    cx: &mut Context<App>,
) -> AnyElement {
    let panel_w = ui::split::panel_width(
        &app.preview_split,
        1,
        app.prefs
            .preview_panel_width
            .clamp(PREVIEW_MIN_W, PREVIEW_MAX_W),
        cx,
    );
    if !ui::split::is_resizing(&app.preview_split, cx)
        && (panel_w - app.prefs.preview_panel_width).abs() > 0.5
    {
        app.prefs.preview_panel_width = panel_w;
        let _ = crate::core::prefs::save_prefs(&app.prefs);
    }

    h_resizable("chat-file-preview")
        .with_state(&app.preview_split)
        .child(resizable_panel().child(content))
        .child(
            resizable_panel()
                .size(px(panel_w))
                .size_range(px(PREVIEW_MIN_W)..px(PREVIEW_MAX_W))
                // 改窗口大小时保持拖到的宽度，面板始终贴着右边缘。
                .fixed()
                .child(panel),
        )
        .into_any_element()
}

/// 右侧「文件预览」面板是否打开：默认收起，点了变更列表里的文件才打开。
pub fn diff_preview_open() -> bool {
    crate::chat::live::panel_open_with_default(DIFF_PREVIEW_KEY, false)
}

/// 变更列表里点一个文件：把它设为当前选中的文件、打开右侧预览面板，并把它的
/// 当前内容装进只读的语法高亮查看器。差异与内容都在这里算一次，渲染时直接读
/// 缓存。面板默认显示「更改」（只有这条对话动过的部分），头部可以切到「文件」
/// （带语法高亮的当前内容）或「差异」（整份文件相对 git 的差异）。
pub fn show_diff_preview(
    app: &mut App,
    rel: &str,
    window: &mut Window,
    cx: &mut Context<App>,
) {
    // 未暂存 / 已暂存两个列表里都有时先看工作区，与 `patches_from_status`
    // 统计增删行数时的口径一致。
    let staged = app.git.status.staged.iter().any(|f| f.path == rel)
        && !app.git.status.unstaged.iter().any(|f| f.path == rel);
    app.git_select(rel, staged, cx);
    if !diff_preview_open() {
        crate::chat::live::toggle_panel_with_default(DIFF_PREVIEW_KEY, false);
    }
    load_preview_file(app, rel, window, cx);
    // 每次点文件都重算一次「更改」的差异：这条对话可能刚又写了这个文件。
    app.preview.changes_for = None;
    refresh_changes_diff(app, rel);
    cx.notify();
}

/// 算（或复用）「更改」视图的差异文本：只有这条对话对这个文件动过的部分。
///
/// 按 (文件, 对话) 缓存 —— 面板每帧都渲染，重算一次要读前镜像 + 整个文件再建一张
/// LCS 表。点了另一个文件（[`show_diff_preview`] 会把键清掉）或换了对话时键对
/// 不上，于是重算。
fn refresh_changes_diff(app: &mut App, rel: &str) {
    let conv = app.chat.active_conversation.clone().unwrap_or_default();
    let key = (rel.to_string(), conv.clone());
    if app.preview.changes_for.as_ref() == Some(&key) {
        return;
    }
    let (text, fallback) = match crate::app::conversation_changes_diff(&app.ws.target(), &conv, rel) {
        crate::app::ChangesDiff::Scoped(text) => (text, false),
        // 拿不到这条对话的记录：只能把整份差异摊出来（渲染时直接读
        // `git.diff_text`，免得这里存一份会过期的副本），并在面板上说明。
        crate::app::ChangesDiff::Fallback => (String::new(), true),
    };
    app.preview.changes_diff = text;
    app.preview.changes_fallback = fallback;
    app.preview.changes_for = Some(key);
    // 文本换了：差异行的解析缓存（`preview.diff_view`）跟着作废。
    app.preview.changes_rev = app.preview.changes_rev.wrapping_add(1);
}

/// 把 `rel` 的当前内容装进预览编辑器（只读 + 语法高亮）。
///
/// 读不出文件（超过 1 MB、二进制、远程工作区、已被删除）时只在面板里给一句
/// 提示，不把上一次的文件内容留在那儿冒充这一个。同一份内容不再灌第二遍：
/// `content_key` 相同的（文件, 内容指纹）直接跳过，省掉一次重新解析高亮，也不
/// 丢用户当前的选区 / 滚动位置。
///
/// `rel` 是变更列表里的**仓库相对**路径（`crates/desktop/...`），而工作区根不
/// 一定就是仓库（一个工作区可以有几个子目录仓库）：读文件前先换算成工作区相对
/// 路径，否则会去工作区根下找一个不存在的 `crates/...`，只报「无法读取」。
fn load_preview_file(
    app: &mut App,
    rel: &str,
    window: &mut Window,
    cx: &mut Context<App>,
) {
    let target = app.ws.target();
    if target.is_remote() {
        // 读一次要走一趟 SSH，点一下变更列表就卡住界面：远程工作区先只给差异。
        app.preview.loaded = None;
        app.preview.notice = Some(
            crate::ui::i18n::tr(
                "远程工作区的文件暂不支持预览，切到「差异」看改动。",
                "File preview is not available for remote workspaces yet — switch to Diff.",
            )
            .to_string(),
        );
        return;
    }
    let ws_rel = target.workspace_rel(rel);
    match target.read_text_file(&ws_rel) {
        Ok(file) => {
            let key = crate::preview::links::content_key(&file.content);
            app.preview.notice = None;
            if app.preview.loaded.as_ref() == Some(&(ws_rel.clone(), key)) {
                return;
            }
            app.preview.loaded = Some((ws_rel, key));
            let language = crate::ui::highlight::language_for_path(rel);
            if app.preview.language != language {
                app.preview.language = language.to_string();
                app.preview
                    .editor
                    .update(cx, |editor, cx| editor.set_highlighter(language, cx));
            }
            app.preview
                .editor
                .update(cx, |editor, cx| editor.set_value(file.content, window, cx));
        }
        Err(err) => {
            app.preview.loaded = None;
            if file_removed(app, rel) && !app.git.diff_text.trim().is_empty() {
                // 这一轮把它删了（或别的对话 / 手动删了）：文件没了但差异还在。
                // 「文件」视图没什么可显示的，切到「更改」（删除的内容就是改动），
                // 不把一句读文件失败糊在面板上。
                if app.preview.mode == crate::app::PreviewMode::File {
                    app.preview.mode = crate::app::PreviewMode::Changes;
                }
                app.preview.notice = None;
            } else {
                // 提示里带上实际去读的那个绝对路径：读不出来时这是唯一能说清
                // 「到底去哪儿找了」的信息。
                app.preview.notice = Some(match target.local_path() {
                    Some(root) => format!("{err}\n{}", root.join(&ws_rel).display()),
                    None => err,
                });
            }
        }
    }
}

/// 这个文件是不是已经不在工作区了（改动列表把它记成 `D`：删除）。
fn file_removed(app: &App, rel: &str) -> bool {
    app.git
        .status
        .unstaged
        .iter()
        .chain(app.git.status.staged.iter())
        .any(|file| file.path == rel && file.status == 'D')
}

/// 预览面板里「文件 / 差异」的视图切换小胶囊（与对话页搜索范围的小胶囊同款）。
fn preview_mode_chip(
    id: &'static str,
    label: &'static str,
    active: bool,
    mode: crate::app::PreviewMode,
    cx: &mut Context<App>,
) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(20.))
        .px(px(7.))
        .rounded(px(999.))
        .flex()
        .items_center()
        .flex_shrink_0()
        .cursor_pointer()
        .text_size(px(10.5))
        .line_height(relative(1.))
        .font_weight(ui::ui_medium())
        .when(active, |s| {
            s.bg(c(theme::BRAND_600)).text_color(c(theme::SURFACE))
        })
        .when(!active, |s| {
            s.bg(c(theme::SURFACE))
                .border_1()
                .border_color(c(theme::LINE))
                .text_color(c(theme::INK_3))
                .hover(|h| h.border_color(c(theme::BRAND_600)))
        })
        .child(label)
        .on_click(cx.listener(move |this, _, _, cx| {
            if this.preview.mode != mode {
                this.preview.mode = mode;
                cx.notify();
            }
        }))
}

/// 右侧「文件预览」面板：头部（标题 / 增删行数 / 关闭）+ 视图与路径行（更改 /
/// 文件 / 差异切换、路径、已暂存还是未暂存）+ 本体（这条对话的改动、只读语法高亮
/// 的文件内容，或整份文件相对 git 的统一差异）。
///
/// 宽度由外层可拖动分栏给（[`dock_file_preview`]），这里只铺满自己那一列。
/// 面板没打开或没有选中文件时返回空元素。
pub fn diff_preview_panel(app: &mut App, cx: &mut Context<App>) -> AnyElement {
    if !diff_preview_open() {
        return div().into_any_element();
    }
    let Some((path, staged)) = app.git.selected.clone() else {
        return div().into_any_element();
    };
    // 换了对话 / 换了文件时这里补算一次「更改」的差异（点文件那条路径已经算过）。
    refresh_changes_diff(app, &path);
    let name = path.rsplit('/').next().unwrap_or(&path).to_string();
    let mode = app.preview.mode;
    let changes_fallback = app.preview.changes_fallback;

    let has_diff = !app.git.diff_text.trim().is_empty();
    // 头部的增删行数胶囊跟着当前视图走：「更改」数这条对话的差异，「差异」数整份
    // 文件相对 git 的差异。两份文本都不克隆：一份大文件的差异是几十万字符，每帧
    // 各克隆一份就够卡了，这里只按字段借用（下面渲染也只把解析结果的 `Rc` 挪进
    // 虚拟列表的闭包）。
    let (has_shown, shown_stats) = match mode {
        crate::app::PreviewMode::Changes => {
            // 「更改」拿不到这条对话的记录时退回的正是整份差异，直接读 `git.diff_text`。
            let text: &str = if changes_fallback {
                &app.git.diff_text
            } else {
                &app.preview.changes_diff
            };
            // 让解析缓存跟上这份文本（没变就是空操作）：胶囊的增删行数也来自这次
            // 解析，不再逐帧重扫整份文本。
            let rev = app.preview.changes_rev;
            app.preview.diff_view.sync(DiffSource::Changes, rev, text);
            (
                !text.trim().is_empty(),
                app.preview.diff_view.stats(),
            )
        }
        _ => (has_diff, app.git.diff_stats.clone()),
    };
    let mode_label = if staged {
        crate::ui::i18n::tr("已暂存", "Staged")
    } else {
        crate::ui::i18n::tr("未暂存", "Unstaged")
    };

    // 与对话页右侧「聊天信息」面板同款头部：46px，贴着对话页 46px 的页头。
    let header = h_flex()
        .h(px(46.))
        .w_full()
        .flex_shrink_0()
        .px(px(12.))
        .gap(px(6.))
        .items_center()
        .bg(c(theme::SURFACE_SOFT))
        .border_b_1()
        .border_color(c(theme::LINE))
        .child(ui::icon(IconName::FilePen, 12., theme::BRAND_600))
        .child(ui::tb(
            crate::ui::i18n::tr("文件预览", "File preview"),
            12.5,
            theme::INK,
            ui::ui_semibold(),
        ))
        .child(div().flex_1())
        .when(has_shown, |s| {
            s.child(ui::pill(
                format!("+{}", shown_stats.added),
                theme::GREEN_50,
                theme::GREEN_INK,
            ))
            .child(ui::pill(
                format!("−{}", shown_stats.removed),
                theme::RED_50,
                theme::RED_INK,
            ))
        })
        .child(
            div()
                .id("diff-preview-close")
                .size(px(20.))
                .rounded(px(5.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.bg(c(theme::LINE_SOFT)))
                .child(ui::icon(IconName::X, 11., theme::INK_3))
                .on_click(cx.listener(|_this, _, _, cx| {
                    // 面板只在打开时渲染，所以这里的 toggle 一定是「关闭」。
                    crate::chat::live::toggle_panel_with_default(DIFF_PREVIEW_KEY, false);
                    cx.notify();
                })),
        );

    // 第二行：左边「更改 / 文件 / 差异」切换，右边路径（面板不宽，路径尽量把整条
    // 放下来）。「更改」排最左、也是默认视图：点开变更列表里的文件，第一眼要看的
    // 是这条对话对它改了什么。
    let mut file_row = h_flex()
        .h(px(34.))
        .w_full()
        .flex_shrink_0()
        .px(px(12.))
        .gap(px(5.))
        .items_center()
        .border_b_1()
        .border_color(c(theme::LINE_SOFT))
        .child(preview_mode_chip(
            "preview-mode-changes",
            crate::ui::i18n::tr("更改", "Changes"),
            mode == crate::app::PreviewMode::Changes,
            crate::app::PreviewMode::Changes,
            cx,
        ))
        .child(preview_mode_chip(
            "preview-mode-file",
            crate::ui::i18n::tr("文件", "File"),
            mode == crate::app::PreviewMode::File,
            crate::app::PreviewMode::File,
            cx,
        ));
    if has_diff {
        file_row = file_row.child(preview_mode_chip(
            "preview-mode-diff",
            crate::ui::i18n::tr("差异", "Diff"),
            mode == crate::app::PreviewMode::Diff,
            crate::app::PreviewMode::Diff,
            cx,
        ));
    }
    let file_row = file_row
        .child(div().flex_1())
        .child(ui::icon(file_icon(&name), 11., theme::INK_4))
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .child(ui::mono(path.clone(), 11.5, theme::INK_2)),
        )
        .when(has_diff, |s| s.child(ui::t(mode_label, 10.5, theme::INK_4)));

    let body: AnyElement = match mode {
        // 「更改」：只有这条对话动过的部分。拿不到这条对话的记录时退回整份差异，
        // 并在上面说明一句，别让人以为那就是对话的改动。
        crate::app::PreviewMode::Changes => {
            let text: &str = if changes_fallback {
                &app.git.diff_text
            } else {
                &app.preview.changes_diff
            };
            let diff = diff_body(
                "diff-preview-changes-scroll",
                &app.preview.diff_view,
                text,
                crate::ui::i18n::tr(
                    "这条对话没有改动这个文件",
                    "This conversation did not change this file",
                ),
            );
            if changes_fallback {
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(changes_fallback_note())
                    .child(diff)
                    .into_any_element()
            } else {
                diff
            }
        }
        crate::app::PreviewMode::Diff if has_diff => {
            // 整份差异与源代码管理页共用一份解析缓存（文本一样，都是 `git.diff_text`）。
            let rev = app.git.diff_rev;
            app.git
                .diff_view
                .sync(DiffSource::Full, rev, &app.git.diff_text);
            diff_body(
                "diff-preview-scroll",
                &app.git.diff_view,
                &app.git.diff_text,
                crate::ui::i18n::tr(
                    "这个文件当前没有可显示的差异",
                    "No diff to show for this file right now",
                ),
            )
        }
        // 「文件」（以及没有差异可看的「差异」）：当前内容，只读 + 语法高亮。
        _ => {
            if let Some(notice) = &app.preview.notice {
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .items_center()
                    .justify_center()
                    .px(px(24.))
                    .child(ui::t(notice.clone(), 11.5, theme::INK_3))
                    .into_any_element()
            } else {
                preview_editor_view(app)
            }
        }
    };

    v_flex()
        .h_full()
        .w_full()
        .min_w_0()
        .bg(c(theme::SURFACE))
        .border_l_1()
        .border_color(c(theme::LINE))
        .child(header)
        .child(file_row)
        .child(body)
        .into_any_element()
}

/// 「更改」退回整份差异时那一行说明：这条对话没有这个文件的改动记录（远程工作区、
/// 没有检查点、或者文件读不出来），所以摊开的是它相对 git 的完整差异。
fn changes_fallback_note() -> AnyElement {
    h_flex()
        .w_full()
        .flex_shrink_0()
        .px(px(12.))
        .py(px(6.))
        .gap(px(6.))
        .items_center()
        .bg(c(theme::LINE_SOFT))
        .border_b_1()
        .border_color(c(theme::LINE_SOFT))
        .child(ui::icon(IconName::Info, 11., theme::INK_3))
        .child(ui::t(
            crate::ui::i18n::tr(
                "这条对话没有这个文件的改动记录，以下是它相对 git 的完整差异",
                "No record of this conversation changing this file — showing its full diff against git",
            )
            .to_string(),
            10.5,
            theme::INK_3,
        ))
        .into_any_element()
}

/// 只读的语法高亮查看器：与代码工作台同一个编辑器组件、同一套字体与行号样式，
/// 只是 `readonly(true)`（能选中、能复制，不能改）。
fn preview_editor_view(app: &App) -> AnyElement {
    let font_size = app.prefs.code_font_size;
    let gutter = GutterStyle::default()
        .with_gap(px(10.))
        .with_line_number_color(c(theme::INK_4))
        .with_active_line_number_color(c(theme::INK_2))
        .with_line_number_font_family(theme::mono_font())
        .with_line_number_font_size(px((font_size - 2.).max(8.)));
    div()
        .flex_1()
        .min_h_0()
        .w_full()
        .bg(c(theme::SURFACE))
        .child(
            Editor::new(&app.preview.editor)
                .readonly(true)
                .h(relative(1.))
                .appearance(false)
                .bordered(false)
                .aria_label(crate::ui::i18n::tr("文件预览", "File preview"))
                .font_family(theme::mono_font())
                .text_size(px(font_size))
                .line_height(relative(1.6))
                .text_color(c(theme::INK))
                .gutter_style(gutter)
                .bg(c(theme::SURFACE)),
        )
        .into_any_element()
}

// -------------------------------------------------------------------------
// Commit box: compact, sits above the staged changes in the left column
// -------------------------------------------------------------------------

/// Small toggle chip for the pre-commit checks; same 24px height as the
/// action row keeps the whole commit box short.
fn check_chip(
    id: &'static str,
    checked: bool,
    label: String,
    cx: &mut Context<App>,
    kind: u8,
) -> Stateful<Div> {
    let box_div = div()
        .size(px(13.))
        .rounded(px(3.5))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0();
    let box_div = if checked {
        box_div
            .bg(c(theme::BRAND))
            .child(ui::icon(IconName::Check, 9., theme::SURFACE))
    } else {
        box_div
            .bg(c(theme::SURFACE))
            .border_1()
            .border_color(c(theme::LINE))
    };
    h_flex()
        .id(id)
        .h(px(24.))
        .px(px(5.))
        .rounded(px(5.))
        .gap(px(5.))
        .items_center()
        .cursor_pointer()
        .hover(|s| s.bg(c(theme::SURFACE_SOFT)))
        .child(box_div)
        .child(
            div()
                .text_size(px(10.5))
                .line_height(relative(1.))
                .text_color(c(if checked {
                    theme::INK_2
                } else {
                    theme::INK_4
                }))
                .child(label),
        )
        .on_click(cx.listener(move |this, _, _, cx| match kind {
            0 => this.toggle_check_secrets(cx),
            _ => this.toggle_pull_rebase(cx),
        }))
}

fn commit_box(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let staged_count = app.git.status.staged.len();
    let unstaged_count = app.git.status.unstaged.len();
    let changed_count = app.git.status.changed_count();
    let branch = app
        .git
        .status
        .branch
        .clone()
        .unwrap_or_else(|| app.prefs.default_branch.clone());
    let upstream_target = app
        .git
        .status
        .upstream
        .clone()
        .unwrap_or_else(|| format!("origin/{branch}"));
    let message_ai = app.git.message_ai;
    let message_len = app.git.message_text.chars().count();
    let auto_stage = app.git.auto_stage;
    let check_secrets = app.prefs.check_secrets;
    let pull_rebase = app.prefs.pull_rebase;
    let ahead = app.git.status.ahead;
    let last_result = app.git.last_result.clone();
    let secret_blocked = app.git.secret_blocked;
    // 当前对话的影分支（一条对话一份改动记录）：没有就是 `None`，整行不画。
    let conv_branch = app.conv_branch_info();

    // Files that would actually end up in the commit: the hand-picked
    // selection, or — while no checkbox was touched — the whole worktree.
    let files_in_commit = if staged_count > 0 {
        staged_count
    } else if auto_stage {
        changed_count
    } else {
        0
    };
    let push_ahead = ahead + if files_in_commit > 0 { 1 } else { 0 };

    let header = h_flex()
        .h(px(30.))
        .w_full()
        .px(px(12.))
        .gap(px(6.))
        .items_center()
        .flex_shrink_0()
        .child(ui::tb(
            crate::ui::i18n::tr("提交", "Commit"),
            11.5,
            theme::INK_2,
            ui::ui_medium(),
        ))
        .child(ui::pill(
            crate::trf!("{changed_count} 个文件", "{changed_count} files"),
            theme::GREEN_50,
            theme::GREEN_INK,
        ))
        .child(div().flex_1())
        .child(ui::mono(
            format!("{branch} → {upstream_target}"),
            10.5,
            theme::INK_4,
        ));

    let mut body = v_flex()
        .w_full()
        .px(px(12.))
        .pb(px(9.))
        .gap(px(7.))
        .child(ui::textarea_box(
            &app.git.message,
            "commit-message",
            64.,
            theme::SURFACE,
            theme::LINE,
            theme::INK,
        ))
        .child(
            h_flex()
                .w_full()
                .gap(px(4.))
                .items_center()
                .child(ui::t(
                    crate::trf!("{message_len}/72 字符", "{message_len}/72 characters"),
                    10.5,
                    theme::INK_4,
                ))
                .when(message_ai, |s| {
                    s.child(ui::t(
                        crate::ui::i18n::tr("· AI 已生成", "· AI drafted"),
                        10.5,
                        theme::BRAND_600,
                    ))
                })
                .child(div().flex_1())
                .child(
                    div()
                        .id("commit-regenerate")
                        .cursor_pointer()
                        .text_size(px(10.5))
                        .text_color(c(theme::BRAND_600))
                        .hover(|s| s.text_color(c(theme::BRAND)))
                        .child(crate::ui::i18n::tr("重新生成", "Regenerate"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.regenerate_commit_message(window, cx);
                        })),
                ),
        )
        .child(
            h_flex()
                .w_full()
                .gap(px(6.))
                .child(
                    h_flex()
                        .id("commit-push")
                        .flex_1()
                        .h(px(30.))
                        .rounded(px(7.))
                        .bg(c(theme::BRAND))
                        .hover(|s| s.bg(c(theme::BRAND_600)))
                        .cursor_pointer()
                        .items_center()
                        .justify_center()
                        .gap(px(5.))
                        .text_size(px(12.))
                        .font_weight(ui::ui_semibold())
                        .text_color(c(theme::SURFACE))
                        .child(ui::icon(IconName::GitMerge, 12., theme::SURFACE))
                        .child(crate::ui::i18n::tr("提交并推送", "Commit & push"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.git_commit(true, window, cx);
                        })),
                )
                .child(
                    ui::btn_outline("commit-only", crate::ui::i18n::tr("仅提交", "Commit only"))
                        .h(px(30.))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.git_commit(false, window, cx);
                        })),
                ),
        )
        .child(
            h_flex()
                .w_full()
                .gap(px(2.))
                .items_center()
                .child(check_chip(
                    "commit-check-secrets",
                    check_secrets,
                    crate::ui::i18n::tr("提交前检查敏感信息", "Check secrets").to_string(),
                    cx,
                    0,
                ))
                .child(check_chip(
                    "commit-check-rebase",
                    pull_rebase,
                    crate::ui::i18n::tr("推送前变基", "Rebase before push").to_string(),
                    cx,
                    1,
                )),
        )
        .child(div().w_full().child(ui::t(
            if files_in_commit > 0 {
                crate::trf!(
                    "本次提交包含 {files_in_commit} 个文件 · 将推送 {push_ahead} 个新提交",
                    "This commit includes {files_in_commit} files · {push_ahead} commits will be pushed"
                )
            } else {
                crate::ui::i18n::tr(
                    "本次提交还没有勾选任何文件",
                    "No files ticked for this commit",
                )
                .to_string()
            },
            10.5,
            theme::INK_4,
        )));

    // Mixed staged / unstaged: one compact amber note — the "全部暂存" action
    // already lives in the unstaged section header right below.
    if staged_count > 0 && unstaged_count > 0 {
        body = body.child(div().w_full().child(ui::t(
            crate::trf!(
                "另有 {unstaged_count} 个未暂存文件不会包含在本次提交中",
                "{unstaged_count} more unstaged files will not be included"
            ),
            10.5,
            theme::AMBER_INK,
        )));
    }

    // Result banner, compact: success note, or the failure with the
    // "commit anyway" escape hatch when the secret scan blocked it.
    if let Some(result) = &last_result {
        let banner = match result {
            Ok(msg) => h_flex()
                .w_full()
                .gap(px(5.))
                .items_start()
                .p(px(7.))
                .rounded(px(7.))
                .bg(c(theme::GREEN_50))
                .child(ui::icon(IconName::CircleCheck, 12., theme::GREEN_INK))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(10.5))
                        .line_height(relative(1.4))
                        .text_color(c(theme::GREEN_INK))
                        .child(msg.clone()),
                )
                .child(crate::chat::live::feedback_copy_chip(
                    "git-result-ok-copy",
                    msg.clone(),
                    cx,
                )),
            Err(msg) => {
                let mut text = v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .line_height(relative(1.4))
                            .text_color(c(theme::RED_INK))
                            .child(msg.clone()),
                    );
                // A blocked commit is recoverable: let the user override the
                // secret scan with the same action (commit / commit & push).
                if let Some(push) = secret_blocked {
                    text = text.child(
                        div()
                            .id("commit-force")
                            .cursor_pointer()
                            .text_size(px(10.5))
                            .font_weight(ui::ui_medium())
                            .text_color(c(theme::RED_INK))
                            .hover(|s| s.text_color(c(theme::INK)))
                            .child(crate::ui::i18n::tr(
                                "仍要提交（跳过敏感信息检查）",
                                "Commit anyway (skip the secret check)",
                            ))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.git_commit_with(push, false, window, cx);
                            })),
                    );
                }
                h_flex()
                    .w_full()
                    .gap(px(5.))
                    .items_start()
                    .p(px(7.))
                    .rounded(px(7.))
                    .bg(c(theme::RED_50))
                    .child(ui::icon(IconName::CircleAlert, 12., theme::RED_INK))
                    .child(text)
                    .child(crate::chat::live::feedback_copy_chip(
                        "git-result-err-copy",
                        msg.clone(),
                        cx,
                    ))
            }
        };
        body = body.child(banner);
    }

    // 对话影分支：这条对话改过哪些文件，可以导出补丁 / 接受 / 丢弃。
    if let Some(info) = conv_branch {
        let summary = info.summary();
        let has_tip = !info.tip.is_empty();
        body = body.child(conv_branch_row(summary, has_tip, cx));
    }

    let _ = window;
    v_flex()
        .w_full()
        .flex_shrink_0()
        .border_b_1()
        .border_color(c(theme::LINE))
        .bg(c(theme::SURFACE))
        .child(header)
        .child(body)
        .into_any_element()
}

/// 提交框底部的一行「对话分支」：分支名 + 三个动作。
///
/// 三个动作对应 [`crate::workspace::conv_branch`] 的三个出口：导出补丁（给别人
/// 看 / 稍后再应用）、接受（提交到当前分支）、丢弃（恢复成对话开始时的样子）。
fn conv_branch_row(summary: String, has_tip: bool, cx: &mut Context<App>) -> AnyElement {
    let action = |id: &'static str, label: &'static str| {
        div()
            .id(id)
            .cursor_pointer()
            .px(px(7.))
            .py(px(3.))
            .rounded(px(6.))
            .border_1()
            .border_color(c(theme::LINE))
            .bg(c(theme::SURFACE))
            .text_size(px(10.5))
            .text_color(c(theme::INK_2))
            .hover(|s| s.border_color(c(theme::VIOLET)))
            .child(label)
    };
    let mut row = h_flex()
        .w_full()
        .px(px(12.))
        .pb(px(9.))
        .gap(px(6.))
        .items_center()
        .child(ui::icon(IconName::GitBranch, 12., theme::VIOLET))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(10.5))
                .text_color(c(theme::INK_3))
                .child(summary),
        );
    if has_tip {
        row = row
            .child(
                action("conv-branch-patch", crate::ui::i18n::tr("导出补丁", "Export patch")).on_click(
                    cx.listener(|this, _, _window, cx| this.conv_branch_export_patch(cx)),
                ),
            )
            .child(
                action("conv-branch-accept", crate::ui::i18n::tr("接受", "Accept")).on_click(
                    cx.listener(|this, _, window, cx| this.conv_branch_accept(window, cx)),
                ),
            )
            .child(
                action("conv-branch-discard", crate::ui::i18n::tr("丢弃", "Discard")).on_click(
                    cx.listener(|this, _, window, cx| this.conv_branch_discard(window, cx)),
                ),
            );
    }
    row.into_any_element()
}
