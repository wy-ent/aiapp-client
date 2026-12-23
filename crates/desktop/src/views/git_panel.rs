//! V2: source control — staged/unstaged changes and history on the left,
//! unified diff in the middle, commit message and commit/push actions on the
//! right.

use gpui_kit::assets::IconName;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::App;
use crate::theme;
use crate::ui::{self, c};

const LEFT_W: f32 = 264.;
const RIGHT_W: f32 = 320.;

pub fn render(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
    let left = changes_panel(app, window, cx);
    let center = diff_area(app, window, cx);
    let right = commit_panel(app, window, cx);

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

fn changes_panel(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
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
    let status_error = app.git.status.error.clone();

    let header = h_flex()
        .h(px(34.))
        .w_full()
        .px(px(12.))
        .flex_shrink_0()
        .border_b_1()
        .border_color(c(theme::LINE))
        .child(ui::tb(crate::i18n::tr("更改", "Changes"), 11.5, theme::INK_3, ui::ui_medium()));

    let mut body = v_flex()
        .id("git-changes")
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scroll()
        .py(px(2.));

    if !is_repo {
        body = body.child(
            div().px(px(12.)).py(px(10.)).child(ui::t(
                status_error.unwrap_or_else(|| crate::i18n::tr("当前工作区不是 Git 仓库", "Current workspace is not a Git repository").to_string()),
                11.5,
                theme::INK_4,
            )),
        );
    } else {
        // Staged changes.
        body = body.child(section_row(
            crate::i18n::tr("暂存的更改", "Staged changes"),
            staged.len(),
            Some(("git-unstage-all", crate::i18n::tr("取消暂存", "Unstage"), !staged.is_empty())),
            cx,
            2,
        ));
        if staged.is_empty() {
            // Nothing staged is not a dead end any more: committing takes the
            // whole worktree, so say so instead of showing a bare empty list.
            let unstaged_len = unstaged.len();
            let hint = if unstaged_len == 0 {
                crate::i18n::tr("还没有暂存的文件", "No staged files yet").to_string()
            } else {
                crate::trf!(
                    "还没有暂存的文件，提交时会自动暂存全部 {unstaged_len} 个更改",
                    "No staged files yet — all {unstaged_len} changes are staged automatically on commit"
                )
            };
            body = body.child(
                div().px(px(14.)).pb(px(6.)).child(ui::t(hint, 11., theme::INK_4)),
            );
        }
        for (index, (path, status)) in staged.iter().cloned().enumerate() {
            let is_selected = selected.as_ref() == Some(&(path.clone(), true));
            let name = path.rsplit('/').next().unwrap_or(&path).to_string();
            let path_for_btn = path.clone();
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
                .child(
                    div()
                        .id(("git-unstage-row", index))
                        .occlude()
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
                    this.git_select(&path, true, cx);
                }));
            body = body.child(row);
        }

        // Unstaged changes.
        body = body.child(section_row(
            crate::i18n::tr("更改", "Changes"),
            unstaged.len(),
            Some(("git-stage-all", crate::i18n::tr("全部暂存", "Stage all"), !unstaged.is_empty())),
            cx,
            1,
        ));
        if unstaged.is_empty() {
            body = body.child(
                div().px(px(14.)).pb(px(6.)).child(ui::t(
                    crate::i18n::tr("工作区没有未提交的更改", "No uncommitted changes in the workspace"),
                    11.,
                    theme::INK_4,
                )),
            );
        }
        for (index, (path, status)) in unstaged.iter().cloned().enumerate() {
            let is_selected = selected.as_ref() == Some(&(path.clone(), false));
            let name = path.rsplit('/').next().unwrap_or(&path).to_string();
            let path_for_btn = path.clone();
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
                .child(
                    div()
                        .id(("git-stage-row", index))
                        .occlude()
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
                    this.git_select(&path, false, cx);
                }));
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
            .child(ui::tb(crate::i18n::tr("最近提交", "Recent commits"), 11.5, theme::INK_2, ui::ui_medium()))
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
                    .child(crate::i18n::tr("历史", "History")),
            ),
    );
    if commits.is_empty() {
        body = body.child(
            div().px(px(12.)).py(px(4.)).child(ui::t(crate::i18n::tr("暂无提交历史", "No commit history yet"), 11., theme::INK_4)),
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
    v_flex()
        .w(px(LEFT_W))
        .h_full()
        .flex_shrink_0()
        .bg(c(theme::SURFACE))
        .child(header)
        .child(body)
        .into_any_element()
}

// -------------------------------------------------------------------------
// Center: diff tabs + unified diff
// -------------------------------------------------------------------------

fn diff_area(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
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
                .child(ui::t(crate::i18n::tr("没有更改的文件", "No changed files"), 11.5, theme::INK_4)),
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
    let diff_text = app.git.diff_text.clone();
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
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(ui::mono(path, 12., theme::INK)),
            )
            .child(ui::t(
                if staged {
                    crate::i18n::tr("统一视图 · 已暂存", "Unified view · staged")
                } else {
                    crate::i18n::tr("统一视图 · 未暂存", "Unified view · unstaged")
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
            .child(ui::t(crate::i18n::tr("选择一个文件查看差异", "Select a file to view the diff"), 11.5, theme::INK_4))
            .into_any_element()
    };

    let parsed = parse_diff(&diff_text);
    let mut body = v_flex()
        .id("diff-scroll")
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scroll()
        .py(px(4.));
    if selected.is_none() {
        body = body.child(
            v_flex()
                .w_full()
                .pt(px(40.))
                .items_center()
                .child(ui::t(crate::i18n::tr("从左侧选择一个文件查看差异", "Select a file on the left to view the diff"), 12., theme::INK_4)),
        );
    } else if parsed.is_empty() {
        let text = if diff_text.trim().is_empty() {
            crate::i18n::tr("没有可显示的差异（文件内容与暂存区一致）", "No diff to show (file matches the index)").to_string()
        } else {
            diff_text.trim().to_string()
        };
        body = body.child(
            div()
                .px(px(14.))
                .py(px(8.))
                .child(ui::t(text, 12., theme::INK_3)),
        );
    } else {
        for line in parsed {
            body = body.child(diff_row(line));
        }
    }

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

fn diff_row(line: DiffLine) -> AnyElement {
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
    h_flex()
        .h(px(22.))
        .w_full()
        .flex_shrink_0()
        .items_center()
        .bg(c(bg))
        .child(
            div()
                .w(px(38.))
                .pr(px(6.))
                .flex_shrink_0()
                .text_align(TextAlign::Right)
                .font_family(theme::mono_font())
                .text_size(px(10.5))
                .text_color(c(theme::INK_4))
                .child(line.old),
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
                .child(line.new),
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
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .pr(px(10.))
                .whitespace_nowrap()
                .font_family(theme::mono_font())
                .text_size(px(11.5))
                .text_color(c(code_color))
                .child(line.code),
        )
        .into_any_element()
}

// -------------------------------------------------------------------------
// Right: commit panel
// -------------------------------------------------------------------------

fn check_row(
    id: &'static str,
    checked: bool,
    label: String,
    cx: &mut Context<App>,
    kind: u8,
) -> Stateful<Div> {
    let mut box_div = div()
        .size(px(16.))
        .rounded(px(4.))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0();
    box_div = if checked {
        box_div
            .bg(c(theme::BRAND))
            .child(ui::icon(IconName::Check, 11., theme::SURFACE))
    } else {
        box_div
            .bg(c(theme::SURFACE))
            .border_1()
            .border_color(c(theme::LINE))
    };
    h_flex()
        .id(id)
        .w_full()
        .gap(px(8.))
        .items_center()
        .cursor_pointer()
        .child(box_div)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(11.5))
                .line_height(relative(1.4))
                .text_color(c(theme::INK_2))
                .child(label),
        )
        .on_click(cx.listener(move |this, _, _, cx| match kind {
            0 => this.toggle_check_secrets(cx),
            _ => this.toggle_pull_rebase(cx),
        }))
}

fn commit_panel(app: &mut App, window: &mut Window, cx: &mut Context<App>) -> AnyElement {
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
    let check_secrets = app.prefs.check_secrets;
    let pull_rebase = app.prefs.pull_rebase;
    let ahead = app.git.status.ahead;
    let last_result = app.git.last_result.clone();
    let secret_blocked = app.git.secret_blocked;

    let header = h_flex()
        .h(px(40.))
        .w_full()
        .px(px(12.))
        .gap(px(8.))
        .flex_shrink_0()
        .items_center()
        .border_b_1()
        .border_color(c(theme::LINE))
        .child(ui::brand_mark(20., theme::BRAND_50, theme::BRAND_600))
        .child(ui::tb(crate::i18n::tr("提交更改", "Commit changes"), 12.5, theme::INK, ui::ui_semibold()))
        .child(ui::pill(
            crate::trf!("{changed_count} 个文件", "{changed_count} files"),
            theme::GREEN_50,
            theme::GREEN_INK,
        ));

    let mut body = v_flex()
        .id("commit-body")
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scroll()
        .p(px(12.))
        .gap(px(12.));

    // Result banner at the top when present.
    if let Some(result) = &last_result {
        let banner = match result {
            Ok(msg) => h_flex()
                .w_full()
                .gap(px(6.))
                .items_start()
                .p(px(9.))
                .rounded(px(8.))
                .bg(c(theme::GREEN_50))
                .child(ui::icon(IconName::CircleCheck, 13., theme::GREEN_INK))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.5))
                        .line_height(relative(1.4))
                        .text_color(c(theme::GREEN_INK))
                        .child(msg.clone()),
                ),
            Err(msg) => {
                let mut text = v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(11.5))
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
                            .text_size(px(11.5))
                            .font_weight(ui::ui_medium())
                            .text_color(c(theme::RED_INK))
                            .hover(|s| s.text_color(c(theme::INK)))
                            .child(crate::i18n::tr(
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
                    .gap(px(6.))
                    .items_start()
                    .p(px(9.))
                    .rounded(px(8.))
                    .bg(c(theme::RED_50))
                    .child(ui::icon(IconName::CircleAlert, 13., theme::RED_INK))
                    .child(text)
            }
        };
        body = body.child(banner);
    }

    // Commit message label + textarea + counter.
    body = body.child(
        v_flex()
            .w_full()
            .gap(px(6.))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(6.))
                    .child(ui::tb(crate::i18n::tr("提交信息", "Commit message"), 11.5, theme::INK_2, ui::ui_medium()))
                    .child(div().flex_1())
                    .when(message_ai, |s| {
                        s.child(ui::t(crate::i18n::tr("AI 已生成建议", "AI suggestion generated"), 10.5, theme::BRAND_600))
                    }),
            )
            .child(ui::textarea_box(
                &app.git.message,
                "commit-message",
                86.,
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
                        crate::trf!("已填写 {message_len}/72 字符 ·", "{message_len}/72 characters filled ·"),
                        10.5,
                        theme::INK_4,
                    ))
                    .child(
                        div()
                            .id("commit-regenerate")
                            .cursor_pointer()
                            .text_size(px(10.5))
                            .text_color(c(theme::BRAND_600))
                            .hover(|s| s.text_color(c(theme::BRAND)))
                            .child(crate::i18n::tr("重新生成", "Regenerate"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.regenerate_commit_message(window, cx);
                            })),
                    ),
            ),
    );

    // Target branch row.
    body = body.child(
        h_flex()
            .w_full()
            .gap(px(5.))
            .items_center()
            .child(ui::icon(IconName::GitBranch, 12., theme::INK_4))
            .child(ui::t(crate::i18n::tr("提交到", "Commit to"), 11.5, theme::INK_3))
            .child(ui::mono(branch.clone(), 11.5, theme::INK))
            .child(ui::t(format!("→ {upstream_target}"), 11.5, theme::INK_4)),
    );

    // Nothing staged but the worktree is dirty: committing stages it all, so
    // spell that out instead of leaving the user to guess.
    if staged_count == 0 && changed_count > 0 {
        body = body.child(
            h_flex()
                .w_full()
                .gap(px(6.))
                .items_start()
                .p(px(9.))
                .rounded(px(8.))
                .bg(c(theme::BRAND_50))
                .child(ui::icon(IconName::CircleAlert, 13., theme::BRAND_600))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.5))
                        .line_height(relative(1.45))
                        .text_color(c(theme::INK_2))
                        .child(crate::trf!(
                            "提交时会自动暂存全部 {changed_count} 个更改（含未跟踪文件）。",
                            "All {changed_count} changes (including untracked files) are staged automatically when you commit."
                        )),
                ),
        );
    }

    // Mixed staged / unstaged warning.
    if staged_count > 0 && unstaged_count > 0 {
        body = body.child(
            h_flex()
                .w_full()
                .gap(px(6.))
                .items_start()
                .p(px(9.))
                .rounded(px(8.))
                .bg(c(theme::AMBER_50))
                .child(ui::icon(IconName::CircleAlert, 13., theme::AMBER_INK))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(3.))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .line_height(relative(1.45))
                                .text_color(c(theme::AMBER_INK))
                                .child(crate::trf!("已暂存 {staged_count} 个文件；另有 {unstaged_count} 个文件未暂存，不会包含在本次提交中。", "{staged_count} files staged; {unstaged_count} more files are unstaged and will not be included in this commit.")),
                        )
                        .child(
                            div()
                                .id("commit-stage-all")
                                .cursor_pointer()
                                .text_size(px(11.5))
                                .font_weight(ui::ui_medium())
                                .text_color(c(theme::AMBER_INK))
                                .hover(|s| s.text_color(c(theme::INK)))
                                .child(crate::i18n::tr("全部暂存", "Stage all"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.git_stage_all(window, cx);
                                })),
                        ),
                ),
        );
    }

    // Pre-commit checks.
    body = body.child(
        v_flex()
            .w_full()
            .gap(px(8.))
            .child(check_row(
                "commit-check-secrets",
                check_secrets,
                crate::i18n::tr("提交前检查：密码 / 密钥 / 本地路径", "Pre-commit check: passwords / keys / local paths").to_string(),
                cx,
                0,
            ))
            .child(check_row(
                "commit-check-rebase",
                pull_rebase,
                crate::trf!("推送前自动拉取并变基到最新 {upstream_target}", "Pull and rebase onto latest before pushing to {upstream_target}"),
                cx,
                1,
            )),
    );

    // Actions.
    let push_label = crate::i18n::tr("提交并推送", "Commit & push");
    let push_ahead = ahead + if changed_count > 0 { 1 } else { 0 };
    body = body.child(
        v_flex()
            .w_full()
            .gap(px(8.))
            .child(
                h_flex()
                    .id("commit-push")
                    .w_full()
                    .h(px(34.))
                    .rounded(px(8.))
                    .bg(c(theme::BRAND))
                    .hover(|s| s.bg(c(theme::BRAND_600)))
                    .cursor_pointer()
                    .items_center()
                    .justify_center()
                    .gap(px(6.))
                    .text_size(px(12.5))
                    .font_weight(ui::ui_semibold())
                    .text_color(c(theme::SURFACE))
                    .child(ui::icon(IconName::GitMerge, 13., theme::SURFACE))
                    .child(push_label)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.git_commit(true, window, cx);
                    })),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap(px(8.))
                    .child(
                        ui::btn_outline("commit-only", crate::i18n::tr("仅提交", "Commit only"))
                            .flex_1()
                            .h(px(30.))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.git_commit(false, window, cx);
                            })),
                    )
                    .child(
                        ui::btn_ghost("commit-stage-all-btn", crate::i18n::tr("暂存全部", "Stage all"))
                            .flex_1()
                            .h(px(30.))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.git_stage_all(window, cx);
                            })),
                    ),
            )
            .child(
                div().w_full().text_align(TextAlign::Center).child(ui::t(
                    crate::trf!("将推送 {push_ahead} 个新提交（含本次）到 {upstream_target}", "Will push {push_ahead} new commits (including this one) to {upstream_target}"),
                    10.5,
                    theme::INK_4,
                )),
            ),
    );

    let _ = window;
    v_flex()
        .w(px(RIGHT_W))
        .h_full()
        .flex_shrink_0()
        .bg(c(theme::SURFACE_SOFT))
        .child(header)
        .child(body)
        .into_any_element()
}
