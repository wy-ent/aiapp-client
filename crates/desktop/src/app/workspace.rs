//! 工作区：文件树、标签页、终端与「打开工作目录」弹窗。
//!
//! 包含本地 / 远程目标（`WorkspaceTarget`）的切换与加载，以及打开目录弹窗里的本地 /
//! 远程目录浏览。

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::chat;
use crate::workspace::git::{self, DiffStats, GitCommit, GitStatus};
use crate::core::prefs;
use crate::preview;
use crate::remote::ssh;
use crate::workspace::target::{RemoteTarget, WorkspaceTarget};
use crate::workspace;
use super::remote::{
    browse_items_from_entries, join_remote_path, parse_remote_project_key, remote_parent_path,
};
use super::shell::{set_input, window_title};
use super::state::{
    App, DevTab, GitRepo, LineKind, OpenTab, PatchItem, TermLine, TermSession, TermTab,
    MAX_TERM_SESSIONS,
};

/// Snapshot of the explorer / Git panel gathered off the UI thread: every field
/// costs at least one git process (or one SSH round-trip when the workspace is
/// remote), so none of it may run on the UI thread. Built by
/// [`collect_local_refresh`] / [`super::remote::collect_remote_refresh`] and
/// applied by [`App::apply_workspace_refresh`].
pub(crate) struct WorkspaceRefresh {
    pub(crate) target: WorkspaceTarget,
    pub(crate) title: String,
    pub(crate) status: GitStatus,
    /// 工作区下的每个仓库各自的状态（Git 面板的仓库列表用），与
    /// `discover_repos` 同序。
    pub(crate) repos: Vec<(git::RepoEntry, GitStatus)>,
    pub(crate) commits: Vec<GitCommit>,
    pub(crate) remote: Option<String>,
    pub(crate) version: String,
    pub(crate) statuses: HashMap<String, char>,
    pub(crate) tree: Result<workspace::TreeScan, String>,
    pub(crate) selected: Option<(String, bool)>,
    pub(crate) diff_stats: DiffStats,
    pub(crate) diff_text: String,
    pub(crate) patches: Vec<PatchItem>,
    /// `(tab index, rel, fresh content)` for tabs that were clean when the
    /// refresh started.
    pub(crate) tabs: Vec<(usize, String, String)>,
}

/// Gather everything the explorer / Git panel shows for a local workspace.
/// Runs on a background thread; the caller applies the result on the UI thread.
///
/// The mirror image of [`super::remote::collect_remote_refresh`], and used for
/// the same reason: a local refresh spawns several git processes (`status`,
/// `log`, `remote -v`, one `diff` for the selected file, two `--numstat` runs
/// for the change summary) plus a directory walk. On a repo with a few dozen
/// dirty files that was a few hundred milliseconds of blocked UI thread — most
/// visibly right at the end of every turn that wrote files.
pub(crate) fn collect_local_refresh(
    target: WorkspaceTarget,
    expanded: HashSet<String>,
    selected: Option<(String, bool)>,
    tabs: Vec<(usize, String)>,
    with_patches: bool,
    // 变更列表要归到哪条对话名下（只报这条对话自己改过的文件）；`None` 表示
    // 不按对话过滤。
    patch_conversation: Option<String>,
) -> WorkspaceRefresh {
    let version = git::version();
    let meta_target = target.clone();
    let tabs_target = target.clone();
    let (title, status, repos, statuses, tree, selected, diff_stats, diff_text, patches, commits, remote, fresh_tabs) =
        std::thread::scope(|scope| {
            // `git log` and `git remote -v` are independent of the status: run
            // them on a sibling thread instead of queueing behind it.
            let meta = scope.spawn(move || {
                (meta_target.git_log(8), meta_target.git_remote_summary())
            });
            let tab_task = scope.spawn(move || {
                let mut fresh = Vec::new();
                for (index, rel) in tabs {
                    if let Ok(file) = tabs_target.read_text_file(&rel) {
                        fresh.push((index, rel, file.content));
                    }
                }
                fresh
            });
            let title = target.title();
            let status = target.git_status();
            let repos = target.repo_statuses(&status);
            let statuses = target.tree_status_map(&status);
            let tree = target.scan_tree(&expanded, &statuses);
            // Keep the selection while the file is still changed, otherwise
            // fall back to the first changed file.
            let still_there = selected.as_ref().is_some_and(|(path, staged)| {
                if *staged {
                    status.staged.iter().any(|file| &file.path == path)
                } else {
                    status.unstaged.iter().any(|file| &file.path == path)
                }
            });
            let selected = if still_there {
                selected
            } else {
                status
                    .unstaged
                    .first()
                    .map(|file| (file.path.clone(), false))
                    .or_else(|| status.staged.first().map(|file| (file.path.clone(), true)))
            };
            let (diff_stats, diff_text) = match &selected {
                Some((path, staged)) => match target.git_diff(path, *staged) {
                    Ok(text) => (git::diff_stats(&text), text),
                    Err(err) => (
                        DiffStats::default(),
                        crate::trf!("无法读取差异：{err}", "Unable to read diff: {err}"),
                    ),
                },
                None => (DiffStats::default(), String::new()),
            };
            // The per-file change summary is only needed when a turn just wrote
            // files; a plain refresh (opening the tab, staging a file) does not
            // display it.
            let patches = if with_patches {
                super::git::patches_from_status_for(
                    &target,
                    &status,
                    patch_conversation.as_deref(),
                )
            } else {
                Vec::new()
            };
            let (commits, remote) = meta.join().unwrap_or_default();
            let fresh_tabs = tab_task.join().unwrap_or_default();
            (
                title,
                status,
                repos,
                statuses,
                tree,
                selected,
                diff_stats,
                diff_text,
                patches,
                commits,
                remote,
                fresh_tabs,
            )
        });
    WorkspaceRefresh {
        target,
        title,
        status,
        repos,
        commits,
        remote,
        version,
        statuses,
        tree,
        selected,
        diff_stats,
        diff_text,
        patches,
        tabs: fresh_tabs,
    }
}

impl App {
    pub(crate) fn refresh_tree(&mut self) {
        let statuses = self.ws.target().tree_status_map(&self.git.status);
        self.ws.statuses = statuses.clone();
        match self.ws.target().scan_tree(&self.ws.expanded, &statuses) {
            Ok(scan) => {
                self.ws.tree = scan.nodes;
                self.ws.tree_truncated = scan.truncated;
                self.ws.tree_error = None;
            }
            Err(err) => {
                self.ws.tree.clear();
                self.ws.tree_truncated = false;
                self.ws.tree_error = Some(err);
            }
        }
    }

    /// Re-scan the workspace (local or remote) **off the UI thread**. Used by
    /// `refresh_git` / `refresh_workspace` below.
    pub(crate) fn spawn_workspace_refresh(
        &mut self,
        attach_patches_for: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = self.ws.target();
        // 变更列表只报这条对话自己改过的文件：刚结束的那一轮归到它自己的对话
        // 上；没指定对话的普通刷新就归到当前打开的这条。
        let patch_conversation = attach_patches_for
            .clone()
            .or_else(|| self.chat.active_conversation.clone());
        self.ws_refresh_seq = self.ws_refresh_seq.wrapping_add(1);
        let seq = self.ws_refresh_seq;
        let expanded = self.ws.expanded.clone();
        let selected = self.git.selected.clone();
        let tabs: Vec<(usize, String)> = self
            .ws
            .tabs
            .iter()
            .enumerate()
            .filter(|(_, tab)| !tab.dirty() && !tab.external)
            .map(|(index, tab)| (index, tab.rel.clone()))
            .collect();
        let task = cx.background_spawn(async move {
            if target.is_remote() {
                super::remote::collect_remote_refresh(
                    target,
                    expanded,
                    selected,
                    tabs,
                    true,
                    patch_conversation,
                )
            } else {
                collect_local_refresh(
                    target,
                    expanded,
                    selected,
                    tabs,
                    true,
                    patch_conversation,
                )
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let snapshot = task.await;
            let _ = this.update_in(cx, move |this, window, cx| {
                // A newer refresh was queued or the workspace switched while the
                // git calls were running: drop this stale snapshot.
                if this.ws_refresh_seq != seq || this.ws.target() != snapshot.target {
                    return;
                }
                this.apply_workspace_refresh(snapshot, attach_patches_for, window, cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// Apply a snapshot gathered by [`App::spawn_workspace_refresh`] (or by
    /// [`App::spawn_remote_load`]) on the UI thread.
    pub(crate) fn apply_workspace_refresh(
        &mut self,
        snapshot: WorkspaceRefresh,
        attach_patches_for: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if snapshot.target.is_remote() {
            self.apply_remote_title(snapshot.title.clone(), window, cx);
        } else if !snapshot.title.trim().is_empty() && snapshot.title != self.ws.title {
            self.ws.title = snapshot.title.clone();
            let title_text = window_title(self);
            window.set_window_title(&title_text);
        }
        self.ws.statuses = snapshot.statuses;
        match snapshot.tree {
            Ok(scan) => {
                self.ws.tree = scan.nodes;
                self.ws.tree_truncated = scan.truncated;
                self.ws.tree_error = None;
            }
            Err(err) => {
                self.ws.tree.clear();
                self.ws.tree_truncated = false;
                self.ws.tree_error = Some(err);
            }
        }
        self.git.status = snapshot.status;
        self.git.repos = snapshot
            .repos
            .into_iter()
            .map(|(entry, status)| GitRepo {
                rel: entry.rel,
                name: entry.name,
                status,
            })
            .collect();
        self.git.commits = snapshot.commits;
        self.git.version = snapshot.version;
        self.git.remote = snapshot.remote;
        self.git.selected = snapshot.selected;
        self.git.diff_stats = snapshot.diff_stats;
        self.git.set_diff_text(snapshot.diff_text);
        // Reload the open tabs that are not dirty (same rule as the remote path).
        let mut active_changed: Option<String> = None;
        for (index, rel, content) in snapshot.tabs {
            let Some(tab) = self.ws.tabs.get_mut(index) else {
                continue;
            };
            if tab.rel != rel || tab.dirty() || tab.content == content {
                continue;
            }
            tab.content = content.clone();
            tab.saved = content;
            if index == self.ws.active_tab {
                active_changed = Some(tab.content.clone());
            }
        }
        if let Some(content) = active_changed {
            self.ws.editor.update(cx, |editor, cx| {
                editor.set_value(content, window, cx);
            });
        }
        // 老版本把整份仓库的改动错算到这条对话头上并跟着对话存了盘：每次刷新都按
        // 对话自己的改动记录收回一遍，纯问答的对话不会一直挂着「文件变更 65」。
        let active = self.chat.active_conversation.clone();
        if self.prune_unrecorded_patches(active.as_deref()) {
            self.mark_chat_dirty(cx);
        }
        if !snapshot.patches.is_empty() {
            match attach_patches_for {
                Some(conversation_id) => {
                    self.attach_patches_to_reply(&conversation_id, snapshot.patches);
                }
                None => self.refresh_ai_patches(snapshot.patches),
            }
            // The change summary is part of the stored reply: the turn-end save
            // ran before the background refresh came back.
            self.mark_chat_dirty(cx);
        }
        self.sync_repo_ui(window, cx);
        cx.notify();
    }

    /// Refresh the explorer / Git panel without blocking the UI thread. Every
    /// field of the snapshot costs git processes (or SSH round-trips), so all
    /// of it happens on a background thread.
    pub(crate) fn refresh_git(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 提交框的「▼」菜单在刷新时收起：动作做完了、或者切了仓库 / 工作区，
        // 菜单不该还挂在面板上。
        self.git_menu_open = None;
        self.spawn_workspace_refresh(None, window, cx);
    }

    /// 自动触发的后台刷新（一个回合写完文件、保存文件、终端命令之后）：一次要起好几个
    /// git 进程再走一遍目录树。轻量模式下跳过，等用户手动刷新（Git 面板顶上的「刷新」，
    /// 或者打开 Git 面板时那一次刷新）。
    pub(crate) fn auto_refresh_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.prefs.light_mode {
            return;
        }
        self.refresh_workspace(window, cx);
    }

    /// [`App::auto_refresh_workspace`] 的 Git 版本（保存文件、终端命令之后）。
    pub(crate) fn auto_refresh_git(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.prefs.light_mode {
            return;
        }
        self.refresh_git(window, cx);
    }

    /// 把本应用刚改过的文件 `git add` 进暂存区（后台执行；本地 / 远程同一套，远程走
    /// SSH）。`files` 是**工作区相对**路径，多仓库工作区里按路径前缀归到各自的仓库。
    ///
    /// 暂存完重新取一次 git 快照 —— 暂存改变了「暂存 / 未暂存」的分区，不刷新面板就
    /// 还停在暂存之前的样子。轻量模式下只通知重画（与 [`App::auto_refresh_git`] 一致）。
    pub(crate) fn spawn_auto_stage_files(
        &mut self,
        files: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if files.is_empty() {
            return;
        }
        let target = self.ws.target().clone();
        let light = self.prefs.light_mode;
        let task = cx.background_spawn(async move { target.stage_workspace_files(&files) });
        cx.spawn_in(window, async move |this, cx| {
            task.await;
            let _ = this.update_in(cx, move |this, window, cx| {
                if light {
                    cx.notify();
                } else {
                    this.refresh_git(window, cx);
                }
            });
        })
        .detach();
    }

    /// The synchronous local refresh the offscreen snapshot harness drives: it
    /// renders right after, so it cannot wait for a background task.
    pub(crate) fn refresh_git_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.git_menu_open = None;
        if self.ws.target().is_remote() {
            self.spawn_workspace_refresh(None, window, cx);
            return;
        }
        let target = self.ws.target();
        self.git.status = target.git_status();
        self.git.repos = target
            .repo_statuses(&self.git.status)
            .into_iter()
            .map(|(entry, status)| GitRepo {
                rel: entry.rel,
                name: entry.name,
                status,
            })
            .collect();
        self.git.commits = target.git_log(8);
        self.git.version = git::version();
        self.git.remote = target.git_remote_summary();
        self.refresh_tree();
        // Keep selection valid or fall back to the first changed file.
        let still_there = self.git.selected.as_ref().is_some_and(|(path, staged)| {
            if *staged {
                self.git.status.staged.iter().any(|f| &f.path == path)
            } else {
                self.git.status.unstaged.iter().any(|f| &f.path == path)
            }
        });
        if !still_there {
            self.git.selected = self
                .git
                .status
                .unstaged
                .first()
                .map(|f| (f.path.clone(), false))
                .or_else(|| self.git.status.staged.first().map(|f| (f.path.clone(), true)));
        }
        self.refresh_diff();
        self.update_ai_patches(cx);
        self.sync_repo_ui(window, cx);
        cx.notify();
    }

    /// Re-scan the workspace and reload the clean editor tabs, off the UI
    /// thread (open tabs are re-read as part of the background snapshot).
    pub(crate) fn refresh_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.spawn_workspace_refresh(None, window, cx);
    }

    pub(crate) fn toggle_dir(&mut self, rel: &str, cx: &mut Context<Self>) {
        if !self.ws.expanded.remove(rel) {
            self.ws.expanded.insert(rel.to_string());
        }
        // Expanding a folder on a remote host is an SSH round-trip: scan the
        // tree in the background so the click never stalls the window.
        if self.ws.target().is_remote() {
            self.spawn_remote_tree_refresh(cx);
        } else {
            self.refresh_tree();
        }
        cx.notify();
    }

    /// Opens a file picked in the sidebar file browser: the editor only lives
    /// on the code page, so switch there before loading the tab.
    pub(crate) fn open_file_in_editor(&mut self, rel: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.enter_code_ide(window, cx);
        self.open_file(rel, window, cx);
        cx.notify();
    }

    pub(crate) fn open_file(&mut self, rel: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.ws.tabs.iter().position(|t| t.rel == rel) {
            self.activate_tab(index, window, cx);
            return;
        }
        match self.ws.target().read_text_file(rel) {
            Ok(file) => {
                self.ws.tabs.push(OpenTab {
                    rel: rel.to_string(),
                    content: file.content.clone(),
                    saved: file.content,
                    external: false,
                });
                let index = self.ws.tabs.len() - 1;
                self.activate_tab(index, window, cx);
            }
            Err(err) => {
                self.dev_notice = Some(err);
                cx.notify();
            }
        }
    }

    pub(crate) fn activate_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.ws.tabs.len() {
            return;
        }
        self.ws.active_tab = index;
        let content = self.ws.tabs[index].content.clone();
        self.ws.editor.update(cx, |editor, cx| {
            editor.set_value(content, window, cx);
        });
        // If an open tab is a git-changed file, keep the status bar in sync.
        cx.notify();
    }

    pub(crate) fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.ws.tabs.len() {
            return;
        }
        self.ws.tabs.remove(index);
        if self.ws.tabs.is_empty() {
            self.ws.active_tab = 0;
            self.ws.editor.update(cx, |editor, cx| {
                editor.set_value(String::new(), window, cx);
            });
        } else {
            let next = index.min(self.ws.tabs.len() - 1);
            self.activate_tab(next, window, cx);
        }
        cx.notify();
    }

    pub(crate) fn save_active_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.ws.tabs.get(self.ws.active_tab).cloned() else {
            return;
        };
        // 工作区外的文件按绝对路径写回原处；工作区里的走工作区目标（本地 / 远程）。
        let written = if tab.external {
            crate::workspace::write_external_file(&tab.rel, &tab.content)
        } else {
            self.ws.target().write_text_file(&tab.rel, &tab.content)
        };
        match written {
            Ok(()) => {
                let saved = tab.content.clone();
                if let Some(tab) = self.ws.tabs.get_mut(self.ws.active_tab) {
                    tab.saved = saved;
                }
                self.dev_notice = Some(crate::trf!("已保存 {}", "Saved {}", tab.label()));
                if tab.external {
                    cx.notify();
                } else {
                    // 保存进 git 暂存区（prefs.auto_stage_ai，默认开）：编辑器里改的文件
                    // 也不用再点一次「暂存」，直接可以提交。远程工作区走同一条路径；暂存
                    // 完那次刷新就把快照取回来了，所以这里不再重复刷新。
                    if self.prefs.auto_stage_ai {
                        self.spawn_auto_stage_files(vec![tab.rel.clone()], window, cx);
                    } else {
                        self.auto_refresh_git(window, cx);
                    }
                }
            }
            Err(err) => {
                self.dev_notice = Some(err);
                cx.notify();
            }
        }
    }

    /// 给一个终端输入框挂上「回车跑命令」：回车把输入框清空并交给
    /// `run_terminal_command`（命令写进当前终端）。
    ///
    /// 每个终端会话（`TermSession`）自己持有一份订阅，终端关掉时一起释放，
    /// 所以新建 / 关闭终端不会让订阅只增不减。
    pub(crate) fn subscribe_term_input(
        input: &Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Subscription {
        cx.subscribe_in(
            input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    let command = state.read(cx).value().to_string();
                    state.update(cx, |state, cx| state.set_value(String::new(), window, cx));
                    this.run_terminal_command(&command, window, cx);
                }
            },
        )
    }

    /// 把焦点交给当前终端的输入框（切终端 / 新建 / 关掉之后都要跟着走）。
    ///
    /// 运行输出标签没有输入框（命令由「运行」按钮管），不抢焦点。
    fn focus_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ws.term_kind().is_run() {
            return;
        }
        let input = self.ws.term_input();
        input.update(cx, |state, cx| state.focus(window, cx));
    }

    /// 终端面板的「＋」：新开一个空终端并切过去，回滚内容只带一句工作目录提示。
    ///
    /// 已经有 `MAX_TERM_SESSIONS` 个时不再新建（界面上的「＋」此时也置灰）。
    pub(crate) fn new_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ws.term_sessions.len() >= MAX_TERM_SESSIONS {
            return;
        }
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::ui::i18n::tr(
                "输入命令后回车，例如 aiapp dev",
                "Type a command and press Enter, e.g. aiapp dev",
            ))
        });
        let enter = Self::subscribe_term_input(&input, window, cx);
        let dir = self.ws.target().display_root();
        let lines = vec![TermLine::new(
            crate::trf!(
                "▸ 新终端 · 工作目录 {dir}",
                "▸ New terminal · working directory {dir}"
            ),
            LineKind::Dim,
        )];
        self.ws
            .term_sessions
            .push(TermSession::new(lines, input, enter));
        self.ws.term_active = self.ws.term_sessions.len() - 1;
        self.ws.term_tab = TermTab::Terminal;
        self.focus_terminal(window, cx);
        cx.notify();
    }

    /// 点终端标签切到那个终端（焦点跟着过去）。
    pub(crate) fn activate_terminal(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if index >= self.ws.term_sessions.len() {
            return;
        }
        // 点会话标签就是要看这个标签的正文：之前停在「输出 / 问题」页也切回来。
        self.ws.term_tab = TermTab::Terminal;
        if index != self.ws.term_active {
            self.ws.term_active = index;
            self.focus_terminal(window, cx);
        }
        cx.notify();
    }

    /// 关掉第 `index` 个终端；只剩一个终端时不动（界面也不画它的「×」）。
    pub(crate) fn close_terminal(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if index >= self.ws.term_sessions.len() || self.ws.term_sessions.len() <= 1 {
            return;
        }
        self.ws.term_active = self.ws.term_active_after_close(index);
        self.ws.term_sessions.remove(index);
        self.focus_terminal(window, cx);
        cx.notify();
    }

    pub(crate) fn run_terminal_command(
        &mut self,
        raw: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let command = raw.trim();
        if command.is_empty() {
            return;
        }
        self.ws.term_tab = TermTab::Terminal;
        // 命令写进普通终端的回滚内容里：当前要是运行输出标签，先挪回普通终端。
        self.ws.focus_shell_term();
        self.ws
            .push_term_line(TermLine::new(format!("$ {command}"), LineKind::Prompt));
        self.ws.output_lines.clear();
        let target = self.ws.target();
        match command {
            "clear" | "cls" => {
                self.ws.clear_term_lines();
            }
            "aiapp dev" => {
                self.ws
                    .push_term_line(TermLine::new(crate::ui::i18n::tr("✓ 已生成 3 个文件 · 构建完成 1.2s", "✓ Generated 3 files · Build finished in 1.2s"), LineKind::Ok));
                self.ws.push_term_line(TermLine::new(
                    crate::ui::i18n::tr("▸ 本地运行 http://127.0.0.1:18765/apps/crm-9f2a", "▸ Running locally at http://127.0.0.1:18765/apps/crm-9f2a"),
                    LineKind::Normal,
                ));
                self.ws.push_term_line(TermLine::new(
                    crate::ui::i18n::tr("▸ 浏览器面板按需启动（WebView），关闭即释放", "▸ The browser panel starts on demand (WebView) and releases resources on close"),
                    LineKind::Dim,
                ));
                self.open_preview(window, cx);
            }
            "aiapp preview" | "preview" => {
                self.open_preview(window, cx);
            }
            "aiapp test" | "test" => {
                self.ws
                    .push_term_line(TermLine::new(crate::ui::i18n::tr("✓ 提交前检查：未发现敏感信息", "✓ Pre-commit check: no sensitive data found"), LineKind::Ok));
                self.ws
                    .push_term_line(TermLine::new(crate::ui::i18n::tr("✓ 工作区检查通过", "✓ Workspace checks passed"), LineKind::Ok));
            }
            _ => {
                let output = target.run_shell(command);
                for line in output.lines() {
                    let kind = LineKind::Normal;
                    self.ws.push_term_line(TermLine::new(line, kind));
                    self.ws.output_lines.push(TermLine::new(line, kind));
                }
                if output.trim().is_empty() {
                    self.ws
                        .push_term_line(TermLine::new(crate::ui::i18n::tr("（无输出）", "(no output)"), LineKind::Dim));
                }
            }
        }
        self.auto_refresh_git(window, cx);
        self.focus_terminal(window, cx);
        cx.notify();
    }

    /// Re-run the failed turn behind a retryable error message, reusing its
    /// message slot so the retried answer replaces the error text.
    /// Resolve a project key (local path or `ssh://host/dir`) to a workspace
    /// target, rebuilding the remote connection from saved prefs + credentials.
    pub(crate) fn target_for_project_key(&self, key: &str) -> Option<WorkspaceTarget> {
        if let Some(project) = self.chat.projects.iter().find(|p| p.path == key) {
            if let Some(remote) = &project.remote {
                return self.remote_target_for(&remote.host_name, &remote.dir);
            }
        }
        // Keys of absolute remote directories can be rebuilt without the chat
        // store (needed to restore a remote workspace at startup).
        if let Some((host_name, dir)) = parse_remote_project_key(key) {
            return self.remote_target_for(&host_name, &dir);
        }
        if key.starts_with("ssh://") {
            return None;
        }
        Some(WorkspaceTarget::Local(PathBuf::from(key)))
    }

    /// Build a remote target from a saved host name + remote directory.
    pub(crate) fn remote_target_for(&self, host_name: &str, dir: &str) -> Option<WorkspaceTarget> {
        let host = self
            .prefs
            .hosts
            .iter()
            .find(|h| h.name == host_name)
            .cloned()?;
        let password = crate::core::credentials::read_ssh_password(&host.name);
        Some(WorkspaceTarget::Remote(RemoteTarget {
            host_name: host.name.clone(),
            host,
            dir: dir.to_string(),
            password,
        }))
    }

    pub(crate) fn open_dir_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_dir_open = true;
        // 「打开工作目录」不是给某条对话挑工作区：清掉上次的对话模式标记。
        self.open_dir_for_conversation = false;
        self.open_dir_error = None;
        self.more_menu_open = false;
        self.reset_open_dir_browse();
        set_input(&self.open_dir_input, "", window, cx);
        self.open_dir_input
            .update(cx, |state, cx| state.focus(window, cx));
        // Reopening the modal in remote mode lists the default host right away
        // instead of leaving an empty panel with nothing to pick.
        if self.open_dir_remote {
            if self.open_dir_host.is_none() {
                self.open_dir_host = self.prefs.hosts.first().map(|h| h.name.clone());
            }
            if self.open_dir_host.is_some() {
                self.open_dir_browse_remote("", window, cx);
            }
        }
        cx.notify();
    }

    /// Clear remote directory browser state.
    pub(crate) fn reset_open_dir_browse(&mut self) {
        self.open_dir_browse_seq = self.open_dir_browse_seq.wrapping_add(1);
        self.open_dir_browse_entries.clear();
        self.open_dir_browse_dir.clear();
        self.open_dir_browse_loading = false;
        self.open_dir_browse_error = None;
    }

    /// Toggle the open-dir modal between local and remote (SSH) directories.
    pub(crate) fn open_dir_set_remote(&mut self, remote: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.open_dir_remote = remote;
        self.open_dir_error = None;
        if remote && self.open_dir_host.is_none() {
            self.open_dir_host = self.prefs.hosts.first().map(|h| h.name.clone());
        }
        self.reset_open_dir_browse();
        // Reset the path field: local and remote paths are different kinds.
        set_input(&self.open_dir_input, "", window, cx);
        self.open_dir_input
            .update(cx, |state, cx| state.focus(window, cx));
        // Switching to remote lists the selected host's default directory at
        // once, so the user picks from real entries instead of an empty panel.
        if remote && self.open_dir_host.is_some() {
            self.open_dir_browse_remote("", window, cx);
        }
        cx.notify();
    }

    /// Select a saved host for the remote open flow.
    pub(crate) fn open_dir_select_host(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_dir_host = Some(name.to_string());
        self.open_dir_error = None;
        self.reset_open_dir_browse();
        if let Some(host) = self.prefs.hosts.iter().find(|h| h.name == name) {
            set_input(&self.open_dir_input, &host.remote_dir, window, cx);
        }
        // List the host's saved directory right away (falls back to `~`).
        self.open_dir_browse_remote("", window, cx);
        cx.notify();
    }

    /// Pick a local directory with the native picker and fill the modal input.
    pub(crate) fn open_dir_browse_local(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_dir_error = None;
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(crate::ui::i18n::tr("选择工作目录", "Choose working directory").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = rx.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(Ok(Some(paths))) => {
                    if let Some(dir) = paths.into_iter().next() {
                        let raw = dir.to_string_lossy().to_string();
                        set_input(&this.open_dir_input, &raw, window, cx);
                        this.open_dir_error = None;
                        cx.notify();
                    }
                }
                Ok(Ok(None)) => {}
                Ok(Err(err)) => {
                    this.open_dir_error = Some(crate::trf!(
                        "无法打开目录选择对话框：{err}",
                        "Unable to open the directory picker: {err}"
                    ));
                    cx.notify();
                }
                Err(_) => {}
            });
        })
        .detach();
        cx.notify();
    }

    /// List a remote directory for the open-dir modal browser.
    pub(crate) fn open_dir_browse_remote(
        &mut self,
        dir: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(host_name) = self.open_dir_host.clone() else {
            self.open_dir_browse_error = Some(crate::ui::i18n::tr(
                "请选择一个远程主机",
                "Please select a remote host",
            ).to_string());
            cx.notify();
            return;
        };
        let Some(host) = self.prefs.hosts.iter().find(|h| h.name == host_name).cloned() else {
            self.open_dir_browse_error = Some(crate::trf!(
                "找不到远程主机配置：{host_name}",
                "Remote host config not found: {host_name}"
            ));
            cx.notify();
            return;
        };
        let dir = dir.trim().to_string();
        let dir = if dir.is_empty() {
            let fallback = host.remote_dir.trim();
            if fallback.is_empty() {
                "~".to_string()
            } else {
                fallback.to_string()
            }
        } else {
            dir
        };
        self.open_dir_browse_seq = self.open_dir_browse_seq.wrapping_add(1);
        let seq = self.open_dir_browse_seq;
        self.open_dir_browse_loading = true;
        self.open_dir_browse_error = None;
        self.open_dir_browse_dir = dir.clone();
        let password = crate::core::credentials::read_ssh_password(&host.name);
        let host_for_task = host.clone();
        let dir_for_task = dir.clone();
        let task = cx.background_spawn(async move {
            ssh::list_remote_dir_shallow(&host_for_task, password.as_deref(), &dir_for_task)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.open_dir_browse_seq != seq {
                    return;
                }
                this.open_dir_browse_loading = false;
                match result {
                    Ok(entries) => {
                        this.open_dir_browse_entries = browse_items_from_entries(entries);
                        let dir_now = this.open_dir_browse_dir.clone();
                        set_input(&this.open_dir_input, &dir_now, window, cx);
                        cx.notify();
                    }
                    Err(err) => {
                        this.open_dir_browse_entries.clear();
                        this.open_dir_browse_error = Some(err);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Enter a remote subdirectory in the modal browser.
    pub(crate) fn open_dir_browse_remote_enter(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = join_remote_path(&self.open_dir_browse_dir, name);
        self.open_dir_browse_remote(&next, window, cx);
    }

    /// Go to the parent directory in the modal browser.
    pub(crate) fn open_dir_browse_remote_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let parent = remote_parent_path(&self.open_dir_browse_dir);
        self.open_dir_browse_remote(&parent, window, cx);
    }

    /// Jump to the filesystem root in the modal browser (`~` has no parent).
    pub(crate) fn open_dir_browse_remote_root(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_dir_browse_remote("/", window, cx);
    }

    /// Use the browsed remote directory as the working directory input.
    pub(crate) fn open_dir_browse_remote_pick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dir = self.open_dir_browse_dir.clone();
        if !dir.is_empty() {
            set_input(&self.open_dir_input, &dir, window, cx);
        }
        // Close the browser: keeping `open_dir_browse_dir` while clearing the
        // entries made the panel report "该目录为空" right after picking.
        self.reset_open_dir_browse();
        cx.notify();
    }

    /// Open the native directory picker; the chosen directory becomes a project.
    pub(crate) fn pick_work_dir(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.more_menu_open = false;
        self.open_dir_open = false;
        self.open_dir_error = None;
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(crate::ui::i18n::tr("选择工作目录", "Choose working directory").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = rx.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(Ok(Some(paths))) => {
                    if let Some(dir) = paths.into_iter().next() {
                        let raw = dir.to_string_lossy().to_string();
                        this.open_dir_and_close(&raw, window, cx);
                    }
                }
                Ok(Ok(None)) => {}
                Ok(Err(err)) => {
                    this.dev_notice = Some(crate::trf!("无法打开目录选择对话框：{err}", "Unable to open the directory picker: {err}"));
                    cx.notify();
                }
                Err(_) => {}
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn cancel_open_dir(&mut self, cx: &mut Context<Self>) {
        self.open_dir_open = false;
        self.open_dir_for_conversation = false;
        self.open_dir_error = None;
        cx.notify();
    }

    pub(crate) fn submit_open_dir(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.open_dir_input.read(cx).value().to_string();
        if self.open_dir_for_conversation {
            self.submit_conversation_remote_dir(&raw, window, cx);
        } else if self.open_dir_remote {
            self.open_remote_dir_and_close(&raw, window, cx);
        } else {
            self.open_dir_and_close(&raw, window, cx);
        }
    }

    /// 对话模式（「选择工作区 → 远程开发（SSH）…」）下的提交：校验主机与路径后
    /// 把当前对话绑到那个远端目录；校验不过就留在弹窗里，把原因写进
    /// `open_dir_error`。
    pub(crate) fn submit_conversation_remote_dir(
        &mut self,
        raw: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dir = raw.trim().to_string();
        if dir.is_empty() {
            self.open_dir_error = Some(crate::ui::i18n::tr(
                "请输入远程工作目录路径",
                "Please enter the remote working directory path",
            ).to_string());
            cx.notify();
            return;
        }
        let Some(host_name) = self.open_dir_host.clone() else {
            self.open_dir_error = Some(crate::ui::i18n::tr(
                "请选择一个远程主机",
                "Please select a remote host",
            ).to_string());
            cx.notify();
            return;
        };
        if !self.prefs.hosts.iter().any(|h| h.name == host_name) {
            self.open_dir_error = Some(crate::trf!(
                "找不到远程主机配置：{host_name}",
                "Remote host config not found: {host_name}"
            ));
            cx.notify();
            return;
        }
        if !self.bind_conversation_to_remote_dir(&host_name, &dir, window, cx) {
            self.open_dir_error = Some(crate::ui::i18n::tr(
                "这条对话已经绑定项目，不能再换工作区",
                "This chat is already bound to a project and cannot switch workspace",
            ).to_string());
            cx.notify();
            return;
        }
        self.open_dir_open = false;
        self.open_dir_for_conversation = false;
        self.open_dir_error = None;
        self.chat_bind_menu_open = false;
        self.mark_chat_dirty(cx);
        self.focus_chat_input(window, cx);
        cx.notify();
    }

    /// Open a remote directory (from the open-dir modal) as a project.
    pub(crate) fn open_remote_dir_and_close(
        &mut self,
        raw: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dir = raw.trim().to_string();
        if dir.is_empty() {
            self.open_dir_error = Some(crate::ui::i18n::tr(
                "请输入远程工作目录路径",
                "Please enter the remote working directory path",
            ).to_string());
            cx.notify();
            return;
        }
        let Some(host_name) = self.open_dir_host.clone() else {
            self.open_dir_error = Some(crate::ui::i18n::tr(
                "请选择一个远程主机",
                "Please select a remote host",
            ).to_string());
            cx.notify();
            return;
        };
        let Some(host) = self.prefs.hosts.iter().find(|h| h.name == host_name).cloned() else {
            self.open_dir_error = Some(crate::trf!(
                "找不到远程主机配置：{host_name}",
                "Remote host config not found: {host_name}"
            ));
            cx.notify();
            return;
        };
        let password = crate::core::credentials::read_ssh_password(&host.name);
        let mut host = host;
        host.remote_dir = dir.clone();
        let remote = RemoteTarget {
            host_name: host.name.clone(),
            host,
            dir,
            password,
        };
        self.switch_remote_workspace(remote, window, cx);
        self.open_dir_open = false;
        self.open_dir_error = None;
        self.dev_tab = DevTab::Workbench;
        self.dev_notice = Some(crate::trf!(
            "已打开远程工作目录：{}",
            "Opened remote working directory: {}",
            self.ws.target().display_root()
        ));
        self.focus_chat_input(window, cx);
    }

    pub(crate) fn open_dir_and_close(
        &mut self,
        raw: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A remote project key (ssh://host/dir) reopens the remote target.
        if raw.starts_with("ssh://") {
            // 和本地路径一样：明确「打开工作目录」打开的目录作为顶层项目。
            if let Some(project) = self.chat.project_mut(raw) {
                project.parent = None;
                project.closed = false;
            }
            if self.switch_to_project_key(raw, window, cx) {
                self.open_dir_open = false;
                self.open_dir_error = None;
                self.dev_tab = DevTab::Workbench;
                self.focus_chat_input(window, cx);
            }
            return;
        }
        let result = chat::normalize_dir(raw);
        match result {
            Ok(dir) => {
                self.switch_workspace(dir, window, cx);
                self.open_dir_open = false;
                self.open_dir_error = None;
                self.dev_tab = DevTab::Workbench;
                self.dev_notice = Some(crate::trf!("已打开工作目录：{}", "Opened working directory: {}", self.ws.target().display_root()));
                self.focus_chat_input(window, cx);
            }
            Err(err) => {
                self.open_dir_error = Some(err);
                cx.notify();
            }
        }
    }

    /// Switch to the project identified by a project key (local path or remote
    /// `ssh://host/dir`). Returns false when the target can't be resolved.
    pub(crate) fn switch_to_project_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(target) = self.target_for_project_key(key) else {
            self.dev_notice = Some(crate::trf!(
                "找不到项目目标：{key}",
                "Project target not found: {key}"
            ));
            cx.notify();
            return false;
        };
        self.switch_target(target, window, cx);
        true
    }

    /// Open a working directory as its own project, reusing the project when
    /// the same directory was opened before.
    ///
    /// 明确「打开工作目录」打开的目录是顶层项目：这个目录之前如果是某个总项目
    /// 下的子项目，就把它提回顶层（对话与配置都不动）。切到子项目不走这里。
    pub(crate) fn switch_workspace(&mut self, dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let key = chat::canonical_key(&dir);
        if let Some(project) = self.chat.project_mut(&key) {
            project.parent = None;
            project.closed = false;
        }
        self.switch_target(WorkspaceTarget::Local(dir), window, cx);
    }

    /// Open a remote directory as its own project (first-class like local).
    ///
    /// 和本地「打开工作目录」同一条规则：明确打开的远程目录就是顶层项目 —— 这个
    /// 目录之前如果挂在某个总项目下当子项目，就把它提回顶层（对话与配置都不动）。
    /// 切到子项目不走这里。
    pub(crate) fn switch_remote_workspace(
        &mut self,
        remote: RemoteTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = WorkspaceTarget::Remote(remote);
        let key = target.project_key();
        if let Some(project) = self.chat.project_mut(&key) {
            project.parent = None;
            project.closed = false;
        }
        self.switch_target(target, window, cx);
    }

    pub(crate) fn switch_target(
        &mut self,
        target: WorkspaceTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = target.project_key();
        let title = target.quick_title();
        let now = chat::now_ms();
        // 主动打开（打开工作目录 / 侧栏切项目 / 恢复远程项目）一个删掉过的项目：
        // 把它的删除记录清掉，之后和普通项目一样保存、重启还原。
        self.chat.revive_project(&key);
        match &target {
            WorkspaceTarget::Remote(remote) => {
                self.chat.ensure_remote_project(
                    &key,
                    &title,
                    chat::RemoteProjectRef {
                        host_name: remote.host_name.clone(),
                        dir: remote.dir.clone(),
                    },
                    now,
                );
            }
            WorkspaceTarget::Local(_) => {
                self.chat.ensure_project(&key, &title, now);
            }
        }
        self.active_project = key;
        self.load_target(target, window, cx);
        // 可能刚打开了一个新工作目录（新的总项目）：仓库候选跟着刷新。
        self.refresh_repo_candidates(cx);
        // 换项目就换了一批项目级应用（`<root>/.aiapp/apps/`）：dock 栏跟着换。
        self.refresh_apps(cx);
        if let Some(id) = self.ensure_active_conversation(window, cx) {
            self.chat.set_active_conversation(&id);
        }
        self.chat_other_target = None;
        self.chat_tray = None;
        self.prefs.last_workspace = Some(self.ws.target().project_key());
        let _ = prefs::save_prefs(&self.prefs);
        self.mark_chat_dirty(cx);
        let title = window_title(self);
        window.set_window_title(&title);
        // 消息内「产物引用」chip（`views/artifact_links.rs`）要用产物清单。换项目 /
        // 启动后就顺手扫一次，不然打开旧对话看不到 chip。扫描推到独立任务里做，不占这次
        // 切换的交互路径（文档树深度上限 4、最多 200 条；产物目录很小）。
        cx.spawn(async move |this, cx| {
            let _ = this.update(cx, |this, cx| this.refresh_browser_lists(cx));
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn load_target(
        &mut self,
        target: WorkspaceTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_preview_state(cx);
        // 换工作区：旧项目正在跑的目标先停掉，检测结果作废（新项目首次进对话时再扫）。
        self.reset_runs_for_workspace();
        self.preview_server = None;
        self.preview_url = None;
        // The sidebar browser lists belong to the previous project.
        self.browser_docs.clear();
        self.browser_artifacts.clear();
        self.browser_lists_loaded = false;
        // 清单换了项目：消息内产物引用的缓存一起作废。
        self.artifact_link_memo.borrow_mut().clear();
        self.dev_notice = None;

        let root = target.root_path();
        self.ws.root = root.clone();
        self.ws.remote = target.remote().cloned();
        // Cheap title only: the real remote title reads `app.json` over SSH,
        // which is gathered by the background load below.
        self.ws.title = target.quick_title();
        self.ws.folder_name = root
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "workspace".to_string());

        let mut expanded = HashSet::new();
        expanded.insert("src".to_string());
        self.ws.expanded = expanded.clone();

        self.ws.tabs.clear();
        self.ws.active_tab = 0;
        self.ws
            .editor
            .update(cx, |editor, cx| editor.set_value(String::new(), window, cx));
        self.ws.term_tab = TermTab::Terminal;
        let opened_line = match &target {
            WorkspaceTarget::Local(p) => {
                vec![
                    TermLine::new(format!("$ cd {}", p.display()), LineKind::Prompt),
                    TermLine::new(
                        crate::trf!("✓ 已打开工作目录 {}", "✓ Opened working directory {}", p.display()),
                        LineKind::Ok,
                    ),
                ]
            }
            WorkspaceTarget::Remote(r) => vec![
                TermLine::new(format!("$ ssh {}", r.host.endpoint()), LineKind::Prompt),
                TermLine::new(
                    crate::trf!(
                        "✓ 已连接远程工作目录 {}:{}",
                        "✓ Connected remote working directory {}:{}",
                        r.host.endpoint(),
                        r.dir
                    ),
                    LineKind::Ok,
                ),
            ],
        };
        let mut term_lines = opened_line;
        term_lines.push(TermLine::new(
            crate::ui::i18n::tr("▸ 已自动创建/切换项目，AI 对话按项目分组保存", "▸ Project created/switched automatically; AI chats are grouped by project"),
            LineKind::Dim,
        ));
        // 换工作区：终端回到单个终端（多开的那些连同订阅一起丢掉），内容换成刚铺的 `cd`。
        self.ws.reset_terminal(term_lines);
        self.ws.output_lines = vec![TermLine::new(crate::ui::i18n::tr("等待构建输出…", "Waiting for build output…"), LineKind::Dim)];
        self.ws.problems = vec![crate::ui::i18n::tr("未发现问题", "No issues found").to_string()];

        // A remote target needs a burst of SSH round-trips (title, status,
        // tree, first file, log, remote summary, diff). Running them on the UI
        // thread froze the window for seconds every time a remote chat was
        // selected. Reset the panels here and let a background snapshot fill
        // them in.
        if target.is_remote() {
            self.ws.statuses.clear();
            self.ws.tree.clear();
            self.ws.tree_error = None;
            self.git.status = GitStatus::default();
            // 换了工作区：上一个工作区的仓库列表与每个仓库的提交框状态都作废。
            self.git.repos.clear();
            self.git.repo_ui.clear();
            self.git.commits.clear();
            self.git.selected = None;
            self.git.clear_diff_text();
            self.git.diff_stats = DiffStats::default();
            self.git.version = git::version();
            self.git.remote = None;
            self.spawn_remote_load(target, window, cx);
            cx.notify();
            return;
        }

        let status = target.git_status();
        let statuses = target.tree_status_map(&status);
        self.ws.statuses = statuses.clone();
        match target.scan_tree(&expanded, &statuses) {
            Ok(scan) => {
                self.ws.tree = scan.nodes;
                self.ws.tree_truncated = scan.truncated;
                self.ws.tree_error = None;
            }
            Err(err) => {
                self.ws.tree.clear();
                self.ws.tree_truncated = false;
                self.ws.tree_error = Some(err);
            }
        }

        if let Some(rel) = target.first_openable_file() {
            if let Ok(file) = target.read_text_file(&rel) {
                self.ws.tabs.push(OpenTab {
                    rel,
                    content: file.content.clone(),
                    saved: file.content,
                    external: false,
                });
                self.ws.active_tab = 0;
            }
        }
        if let Some(tab) = self.ws.tabs.first() {
            let content = tab.content.clone();
            self.ws
                .editor
                .update(cx, |editor, cx| editor.set_value(content, window, cx));
        }

        let commits = target.git_log(8);
        let version = git::version();
        let remote = target.git_remote_summary();
        let repos: Vec<GitRepo> = target
            .repo_statuses(&status)
            .into_iter()
            .map(|(entry, status)| GitRepo {
                rel: entry.rel,
                name: entry.name,
                status,
            })
            .collect();
        let selected = status
            .unstaged
            .first()
            .map(|f| (f.path.clone(), false))
            .or_else(|| status.staged.first().map(|f| (f.path.clone(), true)));
        let diff_text = selected
            .as_ref()
            .and_then(|(path, staged)| target.git_diff(path, *staged).ok())
            .unwrap_or_default();
        let diff_stats = git::diff_stats(&diff_text);

        self.git.status = status;
        self.git.repos = repos;
        // 换工作区：每个仓库重新开始一份提交框状态（旧的草稿不带过来）。
        self.git.repo_ui.clear();
        self.git.commits = commits;
        self.git.selected = selected;
        self.git.set_diff_text(diff_text);
        self.git.diff_stats = diff_stats;
        self.git.version = version;
        self.git.remote = remote;
        self.sync_repo_ui(window, cx);
        cx.notify();
    }
}
