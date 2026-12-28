//! 远程 Linux（SSH）：主机配置、连接、远端终端与端口转发。
//!
//! 远端目录浏览与远端工作区快照（文件树 + Git 状态一次取回）也在这里。

use std::collections::{HashMap, HashSet};

use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::chat;
use crate::workspace::git::{self, DiffStats, GitCommit, GitStatus};
use crate::core::prefs::{self, AuthMethod, HostConfig};
use crate::remote::ssh;
use crate::workspace::target::{RemoteTarget, WorkspaceTarget};
use crate::workspace;
use super::git::patches_from_status_for;
use super::shell::{set_input, window_title};
use super::state::{
    Activity, App, DevTab, LineKind, OpenTab, PatchItem, RemoteMainTab, RemoteScreen, TermLine,
};
use super::workspace::WorkspaceRefresh;

/// Split a remote project key (`ssh://<host_name>/<dir>`) back into the host
/// name and the absolute remote directory. Keys of `~/…` directories are
/// ambiguous and return `None`; those need the chat store entry instead.
pub(crate) fn parse_remote_project_key(key: &str) -> Option<(String, String)> {
    let (host_name, dir) = split_remote_project_key(key)?;
    if dir.starts_with('~') {
        return None;
    }
    Some((host_name, dir))
}

/// [`parse_remote_project_key`] 的宽松版：`~/…` 目录也按原样给出（`parse_` 只认
/// 绝对路径，`~` 目录要退回 chat store 里的项目条目）。远程子项目的 key 要靠它
/// 拆回主机名与远端目录（如 `ssh://dev-box/~/app/client` → `("dev-box", "~/app/client")`）。
pub(crate) fn split_remote_project_key(key: &str) -> Option<(String, String)> {
    let rest = key.strip_prefix("ssh://")?;
    let (host_name, dir) = rest.split_once('/')?;
    if host_name.is_empty() || dir.is_empty() {
        return None;
    }
    let dir = if dir.starts_with('~') {
        dir.to_string()
    } else {
        format!("/{dir}")
    };
    Some((host_name.to_string(), dir))
}

/// Rows for the open-dir modal's remote browser: direct children only, dirs
/// first then alphabetically. Dotfiles are kept — a home directory such as
/// `/root` may contain nothing else, and dropping them made the browser claim
/// the directory was empty while it was not.
pub(crate) fn browse_items_from_entries(entries: Vec<ssh::RemoteEntry>) -> Vec<(String, bool)> {
    let mut items: Vec<(String, bool)> = entries
        .into_iter()
        .filter(|entry| entry.depth == 0)
        .map(|entry| (entry.name, entry.is_dir))
        .collect();
    items.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    items
}

/// Join a remote directory path with a child name, keeping POSIX separators.
pub(crate) fn join_remote_path(base: &str, name: &str) -> String {
    let base = base.trim_end_matches('/');
    if base.is_empty() {
        format!("/{name}")
    } else {
        format!("{base}/{name}")
    }
}

/// Parent of a remote POSIX path; `~` and `/` stay put.
pub(crate) fn remote_parent_path(path: &str) -> String {
    let current = path.trim_end_matches('/');
    if current.is_empty() {
        return "/".to_string();
    }
    match current.rfind('/') {
        Some(0) => "/".to_string(),
        Some(idx) => current[..idx].to_string(),
        None => current.to_string(),
    }
}

/// Snapshot for a fresh remote workspace load: the regular refresh plus the
/// first openable file to show in the editor.
pub(crate) struct RemoteLoad {
    refresh: WorkspaceRefresh,
    /// `(rel, content)` of the file that should be opened when the editor is
    /// still empty.
    first_file: Option<(String, String)>,
}

/// Gather a fresh remote workspace off the UI thread. The first-file probe
/// runs alongside the regular snapshot instead of after it.
pub(crate) fn collect_remote_load(target: WorkspaceTarget, expanded: HashSet<String>) -> RemoteLoad {
    let probe_target = target.clone();
    let (first_file, refresh) = std::thread::scope(|scope| {
        let probe = scope.spawn(move || {
            let rel = probe_target.first_openable_file()?;
            let file = probe_target.read_text_file(&rel).ok()?;
            Some((rel, file.content))
        });
        let refresh = collect_remote_refresh(target, expanded, None, Vec::new(), false, None);
        let first_file = probe.join().ok().flatten();
        (first_file, refresh)
    });
    RemoteLoad {
        refresh,
        first_file,
    }
}

/// Gather everything the explorer / Git panel shows for a remote workspace.
/// Runs on a background thread; the caller applies the result on the UI thread.
pub(crate) fn collect_remote_refresh(
    target: WorkspaceTarget,
    expanded: HashSet<String>,
    selected: Option<(String, bool)>,
    tabs: Vec<(usize, String)>,
    with_patches: bool,
    // 变更列表要归到哪条对话名下（远程工作区没有改动记录，过滤会退回整份
    // 列表，与过滤前一致）。
    patch_conversation: Option<String>,
) -> WorkspaceRefresh {
    target.refresh_remote_repos();
    let version = git::version();
    // Each call is an independent SSH round-trip: the panel metadata and the
    // open-tab reloads run on sibling threads while status / tree / diff are
    // gathered here, so a refresh costs one chain instead of three.
    let meta_target = target.clone();
    let tabs_target = target.clone();
    // 远端项目自己的技能包（`<dir>/.aiapp/skills/`）：顺带扫一次填进技能缓存
    // （`/` 候选、项目详情「能力」tab 都读它）。扫不到不影响工作区刷新。
    let skills_target = target.remote().cloned();
    let (title, commits, remote, fresh_tabs, status, repos, statuses, tree, selected, diff_stats, diff_text, patches) =
        std::thread::scope(|scope| {
            let meta = scope.spawn(move || {
                (
                    meta_target.title(),
                    meta_target.git_log(8),
                    meta_target.git_remote_summary(),
                )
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
            let skills_task = scope.spawn(move || {
                if let Some(remote) = skills_target {
                    let _ = crate::skill::scan_remote_project_skills(&remote);
                }
            });
            let status = target.git_status();
            let repos = target.repo_statuses(&status);
            let statuses = target.tree_status_map(&status);
            let tree = target.scan_tree(&expanded, &statuses);
            // Same selection fallback as the local path: keep the selection
            // while the file is still changed, otherwise fall back to the first
            // changed file.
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
            // A fresh workspace load doesn't need the per-file patch summary:
            // it costs one SSH round-trip per changed file and nothing displays
            // it until a turn actually writes files.
            let patches = if with_patches {
                patches_from_status_for(&target, &status, patch_conversation.as_deref())
            } else {
                Vec::new()
            };
            let (title, commits, remote) = meta.join().unwrap_or_default();
            let fresh_tabs = tab_task.join().unwrap_or_default();
            let _ = skills_task.join();
            (
                title, commits, remote, fresh_tabs, status, repos, statuses, tree, selected,
                diff_stats, diff_text, patches,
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
    /// Re-scan the remote explorer tree off the UI thread.
    pub(crate) fn spawn_remote_tree_refresh(&mut self, cx: &mut Context<Self>) {
        let target = self.ws.target();
        if !target.is_remote() {
            return;
        }
        self.ws_refresh_seq = self.ws_refresh_seq.wrapping_add(1);
        let seq = self.ws_refresh_seq;
        let expanded = self.ws.expanded.clone();
        let status = self.git.status.clone();
        cx.spawn(async move |this, cx| {
            let task = cx.background_spawn(async move {
                let statuses = target.tree_status_map(&status);
                let tree = target.scan_tree(&expanded, &statuses);
                (target, statuses, tree)
            });
            let (target, statuses, tree) = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.ws_refresh_seq != seq || this.ws.target() != target {
                    return;
                }
                this.ws.statuses = statuses;
                match tree {
                    Ok(scan) => {
                        this.ws.tree = scan.nodes;
                        this.ws.tree_truncated = scan.truncated;
                        this.ws.tree_error = None;
                    }
                    Err(err) => {
                        this.ws.tree.clear();
                        this.ws.tree_truncated = false;
                        this.ws.tree_error = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Load a remote workspace off the UI thread: the explorer tree, Git
    /// panel, first openable file and the resolved title all come back in one
    /// background snapshot and are applied in [`App::apply_remote_load`].
    pub(crate) fn spawn_remote_load(
        &mut self,
        target: WorkspaceTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !target.is_remote() {
            return;
        }
        self.ws_refresh_seq = self.ws_refresh_seq.wrapping_add(1);
        let seq = self.ws_refresh_seq;
        let expanded = self.ws.expanded.clone();
        let task = cx.background_spawn(async move {
            collect_remote_load(target, expanded)
        });
        cx.spawn_in(window, async move |this, cx| {
            let load = task.await;
            let _ = this.update_in(cx, move |this, window, cx| {
                // A newer refresh was queued or the workspace switched while the
                // SSH calls were running: drop this stale snapshot.
                if this.ws_refresh_seq != seq || this.ws.target() != load.refresh.target {
                    return;
                }
                this.apply_remote_load(load, window, cx);
            });
        })
        .detach();
    }

    /// Apply a title resolved off the UI thread (remote `app.json`): update the
    /// window title and the sidebar project name when it actually changed.
    pub(crate) fn apply_remote_title(&mut self, title: String, window: &mut Window, cx: &mut Context<Self>) {
        if title.trim().is_empty() || title == self.ws.title {
            return;
        }
        self.ws.title = title.clone();
        let key = self.ws.target().project_key();
        if let Some(index) = self.chat.project_index(&key) {
            if self.chat.projects[index].name != title {
                self.chat.projects[index].name = title;
                self.mark_chat_dirty(cx);
            }
        }
        let title_text = window_title(self);
        window.set_window_title(&title_text);
    }

    pub(crate) fn apply_remote_load(
        &mut self,
        load: RemoteLoad,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let snapshot = load.refresh;
        self.apply_remote_title(snapshot.title.clone(), window, cx);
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
        // First openable file, same rule as the local path: show it in the
        // editor when the user hasn't opened anything yet.
        if let Some((rel, content)) = load.first_file {
            if self.ws.tabs.is_empty() {
                self.ws.tabs.push(OpenTab {
                    rel,
                    content: content.clone(),
                    saved: content.clone(),
                    external: false,
                });
                self.ws.active_tab = 0;
                self.ws.editor.update(cx, |editor, cx| {
                    editor.set_value(content, window, cx);
                });
            }
        }
        self.git.status = snapshot.status;
        self.git.repos = snapshot
            .repos
            .into_iter()
            .map(|(entry, status)| super::state::GitRepo {
                rel: entry.rel,
                name: entry.name,
                status,
            })
            .collect();
        self.git.repo_ui.clear();
        self.git.commits = snapshot.commits;
        self.git.version = snapshot.version;
        self.git.remote = snapshot.remote;
        self.git.selected = snapshot.selected;
        self.git.diff_stats = snapshot.diff_stats;
        self.git.set_diff_text(snapshot.diff_text);
        self.sync_repo_ui(window, cx);
        if !snapshot.patches.is_empty() {
            self.refresh_ai_patches(snapshot.patches);
        }
        cx.notify();
    }

    pub(crate) fn remote_select_host(&mut self, name: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.remote.view = RemoteScreen::New;
        self.remote.selected_host = name.clone();
        self.remote.test_report = None;
        self.remote.test_error = None;
        self.remote.last_result = None;
        if let Some(name) = name {
            if let Some(host) = self.prefs.hosts.iter().find(|h| h.name == name).cloned() {
                self.remote.auth = host.auth;
                set_input(&self.remote.name, &host.name, window, cx);
                set_input(&self.remote.host, &host.host, window, cx);
                set_input(&self.remote.port, &host.port.to_string(), window, cx);
                set_input(&self.remote.user, &host.user, window, cx);
                set_input(&self.remote.dir, &host.remote_dir, window, cx);
                set_input(&self.remote.key_path, &host.key_path, window, cx);
                set_input(&self.remote.password, "", window, cx);
            }
        } else {
            self.remote.auth = AuthMethod::Key;
            set_input(&self.remote.name, "", window, cx);
            set_input(&self.remote.host, "", window, cx);
            set_input(&self.remote.port, "22", window, cx);
            set_input(&self.remote.user, "", window, cx);
            set_input(&self.remote.dir, "", window, cx);
            set_input(&self.remote.key_path, "~/.ssh/id_ed25519", window, cx);
            set_input(&self.remote.password, "", window, cx);
        }
        cx.notify();
    }

    pub(crate) fn remote_form_host(&self, cx: &gpui_kit::App) -> HostConfig {
        let name = self.remote.name.read(cx).value().to_string();
        let host_input = self.remote.host.read(cx).value().to_string();
        let port_input = self.remote.port.read(cx).value().to_string();
        let user = self.remote.user.read(cx).value().to_string();
        let dir = self.remote.dir.read(cx).value().to_string();
        let key_path = self.remote.key_path.read(cx).value().to_string();
        // One way to describe a host: address field + port field. Pasted
        // `ssh://user@host:port` text is still reduced to the bare address so
        // it cannot reach the ssh hostname argument; the port field wins when
        // it holds a number of its own.
        let (host, embedded_port) = HostConfig::split_address(&host_input);
        let port = HostConfig::parse_port(&port_input)
            .or(embedded_port)
            .unwrap_or(22);
        HostConfig {
            name: if name.trim().is_empty() {
                host.clone()
            } else {
                name.trim().to_string()
            },
            host,
            port,
            user: user.trim().to_string(),
            remote_dir: if dir.trim().is_empty() {
                "~".to_string()
            } else {
                dir.trim().to_string()
            },
            auth: self.remote.auth,
            key_path: if key_path.trim().is_empty() {
                "~/.ssh/id_ed25519".to_string()
            } else {
                key_path.trim().to_string()
            },
            last_system: None,
        }
    }

    pub(crate) fn remote_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let host = self.remote_form_host(cx);
        if host.host.is_empty() {
            self.remote.test_error = Some(crate::ui::i18n::tr("请填写主机地址", "Please enter the host address").to_string());
            self.remote.test_report = None;
            cx.notify();
            return;
        }
        let password = self.remote.password.read(cx).value().to_string();
        self.remote.testing = true;
        self.remote.test_error = None;
        self.remote.test_report = None;
        cx.notify();
        let result = ssh::test_connection(&host, Some(password.as_str()));
        self.remote.testing = false;
        let _ = window;
        match result {
            Ok(report) => {
                self.remote.test_report = Some(report);
                self.remote.test_error = None;
            }
            Err(err) => {
                self.remote.test_report = None;
                self.remote.test_error = Some(err);
            }
        }
        cx.notify();
    }

    pub(crate) fn remote_connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(report) = self.remote.test_report.clone() else {
            self.remote.test_error = Some(crate::ui::i18n::tr("请先测试连接，通过后才能保存并连接", "Test the connection first; you can save and connect after it passes").to_string());
            cx.notify();
            return;
        };
        let mut host = self.remote_form_host(cx);
        host.last_system = Some(report.system.clone());
        // 正在编辑哪一台：左侧列表选中的那台主机（`None` = 新建连接）。按它就地
        // 替换，改了连接名称也只是改名——按名字 upsert 会让改名变成多出一条。
        let editing = self.remote.selected_host.clone();
        let saved = match editing.as_deref() {
            Some(original) => self.prefs.replace_host(original, host.clone()),
            None => {
                self.prefs.upsert_host(host.clone());
                true
            }
        };
        if !saved {
            self.remote.test_report = None;
            self.remote.test_error = Some(crate::trf!(
                "已有一台叫「{}」的主机，换个连接名称再保存",
                "A host named \"{}\" already exists; pick another name to save",
                host.name
            ));
            cx.notify();
            return;
        }
        if let Some(original) = editing.as_deref() {
            if original != host.name {
                self.migrate_renamed_host(original, &host, cx);
            }
        }
        let _ = prefs::save_prefs(&self.prefs);
        self.remote.selected_host = Some(host.name.clone());
        self.remote.entries = Vec::new();
        self.remote.entries_error = None;
        self.remote.forwards.clear();
        self.remote.forward_note = None;
        self.remote.remote_tab = RemoteMainTab::Terminal;
        self.remote.selected_file = None;
        self.remote.file_content = None;
        self.remote.session_host = Some(host.clone());
        self.remote.session_report = Some(report.clone());
        self.remote.view = RemoteScreen::Connected;
        self.remote.term_lines = vec![
            TermLine::new(format!("$ ssh {}", host.endpoint()), LineKind::Prompt),
            TermLine::new(
                format!("Welcome to {} (GNU/Linux {})", report.system, report.arch),
                LineKind::Normal,
            ),
            TermLine::new(
                crate::trf!("Last login: 刚刚 · 延迟 {} ms", "Last login: just now · latency {} ms", report.latency_ms),
                LineKind::Dim,
            ),
        ];
        let password = self.remote.password.read(cx).value().to_string();
        // Persist the password so the remote project can be reopened later.
        if host.auth == AuthMethod::Password && !password.is_empty() {
            let _ = crate::core::credentials::write_ssh_password(&host.name, &password);
        }
        match ssh::list_remote_dir(&host, Some(password.as_str()), &host.remote_dir) {
            Ok(entries) => {
                self.remote.entries = entries;
            }
            Err(err) => {
                self.remote.entries_error = Some(err);
            }
        }
        // Keep the host config passed to the UI in sync with the tested system.
        if let Some(session) = self.remote.session_host.as_mut() {
            session.last_system = Some(report.system);
        }
        let _ = window;
        cx.notify();
    }

    /// 主机改名后的收尾：远程项目 key（`ssh://<旧名>/<目录>`）、按 key 命名的
    /// 产物目录、SSH 密码、打开着的远程工作区与记住的项目 key 一起搬到新名字。
    /// 项目 key 里的主机名是它们的标识，不跟着改就全成了「找不到主机」的孤儿。
    fn migrate_renamed_host(&mut self, old_name: &str, host: &HostConfig, cx: &mut Context<Self>) {
        let new_name = host.name.as_str();
        let rekeyed = self.chat.rename_remote_host(old_name, new_name);
        let prefix = format!("ssh://{old_name}/");
        let rekey = |key: &str| -> String {
            match key.strip_prefix(&prefix) {
                Some(rest) => format!("ssh://{new_name}/{rest}"),
                None => key.to_string(),
            }
        };
        for (old_key, new_key) in rekeyed {
            let old_dir = prefs::project_artifacts_dir(&old_key);
            let new_dir = prefs::project_artifacts_dir(&new_key);
            if old_dir.is_dir() && !new_dir.exists() {
                let _ = std::fs::rename(&old_dir, &new_dir);
            }
        }
        self.active_project = rekey(&self.active_project);
        if let Some(last) = self.prefs.last_workspace.clone() {
            let moved = rekey(&last);
            if moved != last {
                self.prefs.last_workspace = Some(moved);
            }
        }
        if let Some(remote) = self.ws.remote.as_mut() {
            if remote.host_name == old_name {
                remote.host_name = host.name.clone();
                remote.host = host.clone();
            }
        }
        // 密码存在旧名字下面：搬到新名字，旧的那条清掉。
        if let Some(password) = crate::core::credentials::read_ssh_password(old_name) {
            let _ = crate::core::credentials::write_ssh_password(new_name, &password);
        }
        let _ = crate::core::credentials::delete_ssh_password(old_name);
        self.mark_chat_dirty(cx);
    }

    /// 删掉左侧选中的那台主机（编辑态里的「删除主机」）：保存的主机与它名下的
    /// SSH 密码一起清掉，表单回到「新建连接」。
    pub(crate) fn remote_delete_host(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.remote.selected_host.clone() else {
            return;
        };
        if self.prefs.remove_host(&name) {
            let _ = prefs::save_prefs(&self.prefs);
        }
        let _ = crate::core::credentials::delete_ssh_password(&name);
        self.remote_select_host(None, window, cx);
    }

    /// Open the currently connected remote directory as a first-class project
    /// in the project/workspace model (managed like a local project).
    pub(crate) fn remote_open_as_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(host) = self.remote.session_host.clone() else {
            return;
        };
        let password = self.remote.password.read(cx).value().to_string();
        let password = if password.is_empty() {
            crate::core::credentials::read_ssh_password(&host.name)
        } else {
            if host.auth == AuthMethod::Password {
                let _ = crate::core::credentials::write_ssh_password(&host.name, &password);
            }
            Some(password)
        };
        let remote = RemoteTarget {
            host_name: host.name.clone(),
            dir: host.remote_dir.clone(),
            host,
            password,
        };
        self.switch_remote_workspace(remote, window, cx);
        self.dev_tab = DevTab::Workbench;
        self.activity = Activity::Chat;
        self.focus_chat_input(window, cx);
    }

    pub(crate) fn remote_disconnect(&mut self, cx: &mut Context<Self>) {
        self.remote.forwards.clear();
        self.remote.session_host = None;
        self.remote.session_report = None;
        self.remote.entries.clear();
        self.remote.entries_error = None;
        self.remote.selected_file = None;
        self.remote.file_content = None;
        self.remote.view = RemoteScreen::New;
        self.remote.test_report = None;
        self.remote.test_error = None;
        self.remote.last_result = None;
        cx.notify();
    }

    pub(crate) fn remote_open_file(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(host) = self.remote.session_host.clone() else {
            return;
        };
        let password = self.remote.password.read(cx).value().to_string();
        let dir = host.remote_dir.clone();
        match ssh::read_remote_file(&host, Some(password.as_str()), &dir, path) {
            Ok(text) => {
                self.remote.selected_file = Some(path.to_string());
                self.remote.file_content = Some(text);
                self.remote.remote_tab = RemoteMainTab::File;
                self.remote.last_result = None;
            }
            Err(err) => {
                self.remote.last_result = Some(Err(err));
            }
        }
        cx.notify();
    }

    pub(crate) fn run_remote_command(&mut self, raw: &str, cx: &mut Context<Self>) {
        let command = raw.trim().to_string();
        if command.is_empty() {
            return;
        }
        let Some(host) = self.remote.session_host.clone() else {
            return;
        };
        let password = self.remote.password.read(cx).value().to_string();
        let dir = host.remote_dir.clone();
        self.remote.remote_tab = RemoteMainTab::Terminal;
        if command == "clear" {
            self.remote.term_lines.clear();
            cx.notify();
            return;
        }
        self.remote
            .term_lines
            .push(TermLine::new(format!("{}@{}$ {command}", host.user, host.host), LineKind::Prompt));
        let out = ssh::exec(&host, Some(password.as_str()), &dir, &command);
        for line in out.output.lines() {
            self.remote.term_lines.push(TermLine::new(
                line,
                if out.success { LineKind::Normal } else { LineKind::Err },
            ));
        }
        if !out.success && out.output.trim().is_empty() {
            self.remote
                .term_lines
                .push(TermLine::new(crate::ui::i18n::tr("命令执行失败", "Command failed"), LineKind::Err));
        }
        // Auto-forward localhost ports printed by remote dev servers.
        let ports = ssh::detect_forward_ports(&out.output);
        for port in ports {
            self.remote_add_forward(port, Some(password.as_str()), cx);
        }
        if self.remote.term_lines.len() > 400 {
            let overflow = self.remote.term_lines.len() - 400;
            self.remote.term_lines.drain(0..overflow);
        }
        cx.notify();
    }

    pub(crate) fn remote_add_forward(&mut self, port: u16, password: Option<&str>, cx: &mut Context<Self>) {
        let Some(host) = self.remote.session_host.clone() else {
            return;
        };
        if self.remote.forwards.iter().any(|f| f.remote_port == port) {
            return;
        }
        let password = match password {
            Some(p) if !p.is_empty() => p.to_string(),
            _ => self.remote.password.read(cx).value().to_string(),
        };
        match ssh::spawn_port_forward(&host, Some(password.as_str()), port, port) {
            Ok(forward) => {
                self.remote.forward_note = Some(crate::trf!("已转发 127.0.0.1:{port} → 远程 {port}", "Forwarded 127.0.0.1:{port} → remote {port}"));
                self.remote.forwards.push(forward);
            }
            Err(err) => {
                self.remote.forward_note = Some(crate::trf!("端口转发失败：{err}", "Port forwarding failed: {err}"));
            }
        }
        cx.notify();
    }
}
