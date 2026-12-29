//! 项目详情页与项目级动作。
//!
//! 详情页的标签页切换、产物扫描、配置文件探测、删除项目，以及项目级记忆 / 模型 / 权限
//! 设置。

use std::path::Path;

use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::chat;
use crate::core::prefs;
use crate::remote::ssh;
use crate::workspace;
use super::state::{
    App, ChatMode, DevTab, LineKind, PermissionMode, ProjectDetail, ProjectTab,
    RightDockTab, SubprojectCandidate, TeamMemberDraft, TermLine, TermTab,
};

/// Scan a project's artifacts directory, recursively (a few levels deep) so
/// drafts filed under a repository sub-folder stay reachable. Entries are
/// `(relative path, is_dir)` with `/` separators, listed in tree order
/// (folders first, then names). A missing directory is not an error: the
/// project simply has no artifacts yet.
pub(crate) fn scan_artifacts_dir(dir: &Path) -> (Vec<(String, bool)>, Option<String>) {
    pub(crate) const MAX_DEPTH: usize = 3;
    let mut list: Vec<(String, bool)> = Vec::new();
    let mut error: Option<String> = None;
    scan_artifacts_into(dir, "", 0, MAX_DEPTH, &mut list, &mut error);
    (list, error)
}

pub(crate) fn scan_artifacts_into(
    dir: &Path,
    prefix: &str,
    depth: usize,
    max_depth: usize,
    out: &mut Vec<(String, bool)>,
    error: &mut Option<String>,
) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return,
        Err(err) => {
            if error.is_none() {
                *error = Some(err.to_string());
            }
            return;
        }
    };
    let mut children: Vec<(String, bool)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                return None;
            }
            let is_dir = entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false);
            Some((name, is_dir))
        })
        .collect();
    // Folders first, then names.
    children.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    for (name, is_dir) in children {
        let rel = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        out.push((rel.clone(), is_dir));
        if is_dir && depth + 1 < max_depth {
            scan_artifacts_into(&dir.join(&name), &rel, depth + 1, max_depth, out, error);
        }
    }
}

/// Config files worth surfacing on the project detail page:
/// `(relative path, present, size in bytes)`. Remote projects are skipped —
/// their root is not a local path.
pub(crate) fn project_config_files(project_key: &str) -> Vec<(String, bool, u64)> {
    pub(crate) const CANDIDATES: &[&str] = &[
        "aiapp.json",
        "AGENTS.md",
        "README.md",
        "package.json",
        "Cargo.toml",
        ".gitignore",
    ];
    if project_key.starts_with("ssh://") {
        return Vec::new();
    }
    let root = Path::new(project_key);
    CANDIDATES
        .iter()
        .map(|rel| match std::fs::metadata(root.join(rel)) {
            Ok(meta) if meta.is_file() => (rel.to_string(), true, meta.len()),
            _ => (rel.to_string(), false, 0),
        })
        .collect()
}

/// 远程总项目下某个仓库的项目 key：`ssh://<host>/<总目录>/<rel>`（`rel` 是仓库
/// 相对总项目工作目录的路径，如 `aiapp-client`）。写法与
/// [`crate::workspace::target::RemoteTarget::project_key`] 一致，切到这个 key 时
/// 能还原出主机与远端目录。
pub(crate) fn remote_subproject_key(host_name: &str, parent_dir: &str, rel: &str) -> String {
    let dir = crate::workspace::target::join_remote_dir(parent_dir, rel);
    format!("ssh://{}/{}", host_name, dir.trim_start_matches('/'))
}

impl App {
    /// Open the project detail page (AI team / memory / files / artifacts).
    pub(crate) fn open_project_detail(
        &mut self,
        path: &str,
        tab: ProjectTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.project_menu = None;
        let memory = self
            .chat
            .projects
            .iter()
            .find(|p| p.path == path)
            .map(|p| p.memory.clone())
            .unwrap_or_default();
        self.project_memory_input
            .update(cx, |state, cx| state.set_value(memory, window, cx));
        self.project_detail = Some(ProjectDetail {
            path: path.to_string(),
            tab,
            artifacts: Vec::new(),
            artifacts_error: None,
            artifacts_loaded: false,
            config_files: Vec::new(),
        });
        self.dev_tab = DevTab::Project;
        self.refresh_project_detail(cx);
        self.spawn_remote_skill_scan(path, cx);
        cx.notify();
    }

    /// 远程项目的技能包（`<远端目录>/.aiapp/skills/`）是 SSH 扫进缓存的：还没扫过就在
    /// 后台扫一次，扫完刷新项目详情页（「能力」tab 读的就是这份缓存）。
    fn spawn_remote_skill_scan(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(crate::agent::capture::SkillStore::Remote(target)) = self.skill_store_for_project(path)
        else {
            return;
        };
        if crate::skill::remote_project_skills_loaded(&target.project_key()) {
            return;
        }
        let key = path.to_string();
        cx.spawn(async move |this, cx| {
            let scan = cx.background_spawn(async move {
                crate::skill::scan_remote_project_skills(&target)
            });
            let _ = scan.await;
            let _ = this.update(cx, |this, cx| {
                if this.project_detail.as_ref().is_some_and(|detail| detail.path == key) {
                    this.refresh_project_detail(cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Re-scan the artifacts directory and the config files of the open
    /// project. Cheap enough to call on every tab switch.
    ///
    /// 远程项目的产物目录在远端工作区里面（`.aiapp/artifacts/`，见
    /// [`crate::remote::artifacts`]）：本机盘上没有这份目录，清单要后台走 SSH 列
    /// （[`Self::spawn_remote_project_artifacts`]），配置文件照旧不扫。
    pub(crate) fn refresh_project_detail(&mut self, cx: &mut Context<Self>) {
        let Some(detail) = self.project_detail.as_ref() else {
            return;
        };
        let path = detail.path.clone();
        let config_files = project_config_files(&path);
        if crate::skill::is_remote_project_key(&path) {
            if let Some(state) = self.project_detail.as_mut() {
                state.config_files = config_files;
            }
            self.spawn_remote_project_artifacts(&path, cx);
            return;
        }
        let artifacts_dir = prefs::project_artifacts_dir(&path);
        let (artifacts, artifacts_error) = scan_artifacts_dir(&artifacts_dir);
        if let Some(state) = self.project_detail.as_mut() {
            state.artifacts = artifacts;
            state.artifacts_error = artifacts_error;
            state.artifacts_loaded = true;
            state.config_files = config_files;
        }
    }

    /// 远程项目的产物清单：产物在远端工作区里的 `.aiapp/artifacts/` 下，后台 SSH 列
    /// 一次，落地后填回项目详情页（列的过程中详情页已经换了项目就丢掉结果）。
    fn spawn_remote_project_artifacts(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(target) = self.remote_project_target(path) else {
            return;
        };
        let key = path.to_string();
        let task = cx.background_spawn(async move { crate::remote::artifacts::list(&target) });
        cx.spawn(async move |this, cx| {
            let landed = task.await;
            let _ = this.update(cx, |this, cx| {
                let Some(state) = this.project_detail.as_mut().filter(|detail| detail.path == key)
                else {
                    return;
                };
                state.artifacts_loaded = true;
                match landed {
                    Ok(files) => {
                        state.artifacts = files.into_iter().map(|rel| (rel, false)).collect();
                        state.artifacts_error = None;
                    }
                    Err(err) => state.artifacts_error = Some(err),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 项目 key（`ssh://<host>/<dir>`）对应的远程目标；本地项目与找不到主机的 key 是
    /// `None`。
    fn remote_project_target(
        &self,
        project_key: &str,
    ) -> Option<crate::workspace::target::RemoteTarget> {
        let (host_name, dir) = super::remote::split_remote_project_key(project_key)?;
        self.remote_target_for(&host_name, &dir)
            .and_then(|target| target.remote().cloned())
    }

    pub(crate) fn set_project_tab(&mut self, tab: ProjectTab, cx: &mut Context<Self>) {
        if let Some(detail) = self.project_detail.as_mut() {
            detail.tab = tab;
        }
        self.refresh_project_detail(cx);
        cx.notify();
    }

    /// Leave the project detail page (back to the chat / workbench).
    pub(crate) fn close_project_detail(&mut self, cx: &mut Context<Self>) {
        self.project_detail = None;
        if self.dev_tab == DevTab::Project {
            self.dev_tab = DevTab::Workbench;
        }
        cx.notify();
    }

    /// Sidebar "浏览文件": open the project in the code workbench explorer.
    pub(crate) fn browse_project_files(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.project_menu = None;
        let current_key = self.ws.target().project_key();
        if path != current_key && !self.switch_to_project_key(path, window, cx) {
            return;
        }
        self.dev_tab = DevTab::Workbench;
        cx.notify();
    }

    /// Sidebar "打开终端": switch to the project and land in a terminal that is
    /// already sitting in the project's working directory.
    pub(crate) fn open_project_terminal(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.project_menu = None;
        let current_key = self.ws.target().project_key();
        if path != current_key && !self.switch_to_project_key(path, window, cx) {
            return;
        }
        self.dev_tab = DevTab::Workbench;
        self.ws.term_tab = TermTab::Terminal;
        // 落到普通终端上（当前可能是某个运行目标的输出标签，它没有回滚内容）。
        self.ws.focus_shell_term();
        // Every command runs with the workspace root as its working directory,
        // so show the automatic `cd` instead of leaving the terminal blank.
        let dir = self.ws.target().display_root();
        self.ws
            .push_term_line(TermLine::new(format!("$ cd {dir}"), LineKind::Prompt));
        let input = self.ws.term_input();
        input.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    /// 把右侧停靠面板切到某个页签（`None` = 收起）。
    ///
    /// 离开「应用页签」就把那份界面释放掉（与预览面板一样「关闭即释放」：WebView
    /// 留着不画会留在最上层，再点是重新加载一次）。
    ///
    /// 换页签顺手记下 [`App::right_dock_last`]，所以收起之后还能回到刚才那一页；
    /// 收起本身不清它。
    pub(crate) fn set_right_dock(&mut self, tab: Option<RightDockTab>) {
        if !matches!(tab, Some(RightDockTab::App(_))) {
            self.app_view = None;
        }
        if let Some(tab) = &tab {
            self.right_dock_last = tab.clone();
        }
        self.right_dock = tab;
    }

    /// 「功能面板」按钮：一个按钮统一显示 / 收起右侧停靠面板（预览 / 终端 / 文件 /
    /// Git / 应用共用那一列）。
    ///
    /// 面板开着就收起（与面板页签条上的 ✕ 同一件事：停靠着的预览随面板一起收掉，
    /// WebView 释放）；收着就回到 [`App::right_dock_last`] 那个页签。上次是「预览」
    /// 而预览面板已经不在了（收面板时释放了，或搬去了独立窗），按预览的打开方式重开
    /// 一次 —— 开不到停靠面板（独立窗、预览服务起不来）就保持收起，不留空页签。
    pub(crate) fn toggle_right_dock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.right_dock.is_some() {
            self.close_right_dock(cx);
            return;
        }
        match self.right_dock_last.clone() {
            RightDockTab::Preview => self.open_right_dock_preview(window, cx),
            RightDockTab::Terminal => self.open_right_dock_terminal(window, cx),
            RightDockTab::Files => self.open_right_dock_files(cx),
            RightDockTab::Git => self.open_right_dock_git(window, cx),
            RightDockTab::App(id) => self.open_app(&id, window, cx),
        }
    }

    /// 对话页头「更多」里的「预览」：不离开对话页，把预览停靠到右侧面板。
    ///
    /// 预览偏好是独立窗口时开在独立窗里（`open_preview` 自己处理）；那样右侧面板
    /// 保持原样，不留一个空页签。
    pub(crate) fn open_right_dock_preview(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.project_menu = None;
        let previous = self.right_dock.clone();
        self.set_right_dock(Some(RightDockTab::Preview));
        self.open_preview(window, cx);
        // 没开成停靠面板（开到了独立窗，或本地预览服务起不来）：退回原来的页签。
        if self.browser.is_none() {
            self.set_right_dock(previous);
        }
        cx.notify();
    }

    /// 对话页头「更多」里的「终端」：不离开对话页，把终端停靠到右侧面板。
    ///
    /// 终端本身与代码工作台底部那只是同一个（同一份 `ws.term_sessions`），这里
    /// 只换它显示的位置，并把输入框聚焦好，点开就能敲命令。
    pub(crate) fn open_right_dock_terminal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.project_menu = None;
        self.set_right_dock(Some(RightDockTab::Terminal));
        self.ws.term_tab = TermTab::Terminal;
        let input = self.ws.term_input();
        input.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    /// 对话页头「更多」里的「文件浏览」：把工作区文件树停靠到右侧面板。
    pub(crate) fn open_right_dock_files(&mut self, cx: &mut Context<Self>) {
        self.project_menu = None;
        self.set_right_dock(Some(RightDockTab::Files));
        cx.notify();
    }

    /// 对话页头「更多」里的「Git」：把源代码管理停靠到右侧面板。
    ///
    /// 打开时把侧板退回更改列表（免得上次看过的差异还占着面板），并在后台刷一次
    /// Git 状态：面板可能是在改了代码、跑了命令之后才点开的，不刷就是旧数据。
    pub(crate) fn open_right_dock_git(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.project_menu = None;
        self.set_right_dock(Some(RightDockTab::Git));
        self.git.dock_diff = false;
        self.refresh_git(window, cx);
        cx.notify();
    }

    /// Open one file of a project in the code workbench editor (used by the
    /// file configuration list on the project detail page).
    pub(crate) fn open_project_file(
        &mut self,
        path: &str,
        rel: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current_key = self.ws.target().project_key();
        if path != current_key && !self.switch_to_project_key(path, window, cx) {
            return;
        }
        self.dev_tab = DevTab::Workbench;
        self.open_file(rel, window, cx);
        cx.notify();
    }

    /// Sidebar "查看产物": project detail page on the artifacts tab.
    pub(crate) fn open_project_artifacts(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_project_detail(path, ProjectTab::Artifacts, window, cx);
    }

    /// Sidebar "删除项目": ask for confirmation before dropping the history.
    pub(crate) fn request_delete_project(&mut self, path: &str, cx: &mut Context<Self>) {
        self.project_menu = None;
        self.project_delete_confirm = Some(path.to_string());
        cx.notify();
    }

    pub(crate) fn cancel_delete_project(&mut self, cx: &mut Context<Self>) {
        self.project_delete_confirm = None;
        cx.notify();
    }

    /// Delete a project: its conversation history and related caches are
    /// dropped, while the files on disk are left untouched.
    pub(crate) fn delete_project(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.project_delete_confirm = None;
        self.project_menu = None;
        // 删总项目会连带它下面的子项目一起删：清缓存、找新的当前项目时都要算上。
        let mut doomed: Vec<String> = vec![path.to_string()];
        doomed.extend(
            self.chat
                .projects
                .iter()
                .filter(|project| project.parent.as_deref() == Some(path))
                .map(|project| project.path.clone()),
        );
        let removed = self.chat.remove_project(path);
        for id in &removed {
            self.chat_live.remove(id);
            self.chat_status.remove(id);
            self.chat_responding.remove(id);
            self.chat_retry.remove(id);
            self.chat_cancel.remove(id);
            self.chat_permission.remove(id);
            self.chat_turn.remove(id);
            self.chat_turn_message.remove(id);
            self.chat_turn_agent.remove(id);
            // Unsent drafts of the dropped chats are dropped with them.
            self.chat_drafts.remove(id);
            self.mark_drafts_dirty(cx);
            // 输入框里还没发出去的附件同样跟着对话走。
            self.discard_chat_attachments(id);
            if self.chat_draft_owner.as_deref() == Some(id.as_str()) {
                // The composer belonged to a chat that no longer exists: its
                // text must not follow us into another conversation.
                self.chat_draft_owner = None;
                self.ws
                    .ai_input
                    .update(cx, |state, cx| state.set_value(String::new(), window, cx));
            }
        }
        self.publish_active_chats();
        self.refresh_repo_candidates(cx);
        // 删掉的正开着「打开子项目」弹窗：弹窗跟着关掉（里面的候选已经没意义了）。
        if self
            .open_subproject_for
            .as_deref()
            .is_some_and(|parent| doomed.iter().any(|key| key == parent))
        {
            self.close_subproject_dialog(cx);
        }
        for key in &doomed {
            self.chat_collapsed.remove(key);
            self.chat_expanded.remove(key);
            self.project_menu_archived.remove(key);
        }
        if self
            .project_detail
            .as_ref()
            .is_some_and(|detail| doomed.iter().any(|key| key == &detail.path))
        {
            self.project_detail = None;
            if self.dev_tab == DevTab::Project {
                self.dev_tab = DevTab::Workbench;
            }
        }
        // 删掉的是当前工作目录的项目：换到最近还在的项目。工作台不能还停在已经
        // 删掉的项目上 —— 否则「上次工作目录」还指着它（重启又回到这里），下一次
        // 新建对话也会把它当主动打开重新加回来，删了等于没删。
        let current_key = self.ws.target().project_key();
        if doomed.iter().any(|key| key == &current_key) {
            let next = self
                .chat
                .sidebar_projects()
                .first()
                .map(|project| project.path.clone());
            match next {
                Some(key) => {
                    self.switch_to_project_key(&key, window, cx);
                }
                None => {
                    // 一个项目都不剩：对话页回到「还没有对话」的空态，工作目录先留在
                    // 原地（项目条目不会被建回来）。
                    self.active_project.clear();
                }
            }
        } else if doomed.iter().any(|key| key == &self.active_project) {
            self.active_project = self
                .chat
                .projects
                .iter()
                .max_by_key(|p| p.last_opened_at)
                .map(|p| p.path.clone())
                .unwrap_or_default();
        }
        // Dropping the active chat moves the selection elsewhere; the composer
        // shows the draft of whichever conversation ends up active.
        self.sync_chat_draft(window, cx);
        self.mark_chat_dirty(cx);
        self.refresh_chat_search();
        self.dev_notice = Some(crate::trf!(
            "已删除项目「{path}」的对话记录（文件未被删除）",
            "Deleted the chat history of \"{path}\" (files were kept)"
        ));
        cx.notify();
    }

    /// Persist the project memory text edited on the detail page.
    pub(crate) fn save_project_memory(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = self.project_memory_input.read(cx).value().to_string();
        if let Some(project) = self.chat.project_mut(path) {
            project.memory = text;
        }
        self.mark_chat_dirty(cx);
        self.dev_notice = Some(
            crate::ui::i18n::tr("已保存项目记忆", "Project memory saved").to_string(),
        );
        let _ = window;
        cx.notify();
    }

    /// Persist the global memory text edited in the settings page. It applies
    /// to every project, so nothing project-specific is touched here.
    pub(crate) fn save_global_memory(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.global_memory_input.read(cx).value().to_string();
        self.chat.global_memory = text;
        self.mark_chat_dirty(cx);
        self.dev_notice = Some(
            crate::ui::i18n::tr("已保存全局记忆", "Global memory saved").to_string(),
        );
        let _ = window;
        cx.notify();
    }

    /// Model chosen for a project (`""` = follow the global active model).
    pub(crate) fn set_project_model(&mut self, path: &str, model_id: &str, cx: &mut Context<Self>) {
        if let Some(project) = self.chat.project_mut(path) {
            project.team.model_id = model_id.to_string();
        }
        self.mark_chat_dirty(cx);
        cx.notify();
    }

    pub(crate) fn set_project_permission(
        &mut self,
        path: &str,
        permission: Option<PermissionMode>,
        cx: &mut Context<Self>,
    ) {
        if let Some(project) = self.chat.project_mut(path) {
            project.team.permission = permission;
        }
        self.mark_chat_dirty(cx);
        cx.notify();
    }

    pub(crate) fn set_project_chat_mode(
        &mut self,
        path: &str,
        mode: Option<ChatMode>,
        cx: &mut Context<Self>,
    ) {
        if let Some(project) = self.chat.project_mut(path) {
            project.team.mode = mode;
        }
        self.mark_chat_dirty(cx);
        cx.notify();
    }

    /// ⋮ 菜单展开 / 收起：点同一个项目的 ⋮ 收起，点别的项目换过去。收起或换
    /// 项目时把「自定义颜色」那段与「已归档」区一并收起，免得下次打开还留着
    /// 上次的输入 / 展开着的老对话。
    pub(crate) fn toggle_project_menu(&mut self, path: &str, cx: &mut Context<Self>) {
        let next = if self.project_menu.as_deref() == Some(path) {
            None
        } else {
            Some(path.to_string())
        };
        if self.project_menu != next {
            self.project_color_editing = None;
            self.project_color_error = None;
            if let Some(previous) = &self.project_menu {
                self.project_menu_archived.remove(previous);
            }
            self.project_menu_archived.remove(path);
        }
        self.project_menu = next;
        self.theme_menu_open = false;
        cx.notify();
    }

    /// 给侧栏里的项目名称设一个自定义颜色（颜色板上的色点 / 自定义输入都走这里）。
    /// `None` = 恢复自动配色。⋮ 菜单保持展开，好让用户连着试几个颜色。
    pub(crate) fn set_project_color(&mut self, path: &str, color: Option<u32>, cx: &mut Context<Self>) {
        if !self.chat.set_project_color(path, color) {
            return;
        }
        self.project_color_error = None;
        self.mark_chat_dirty(cx);
        cx.notify();
    }

    /// 展开 ⋮ 菜单里的「自定义颜色」输入框，并把当前用的颜色填进去当起点。
    pub(crate) fn open_project_color_editor(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self
            .chat
            .projects
            .iter()
            .find(|project| project.path == path)
            .map(|project| chat::format_hex_color(project.color_hex()))
            .unwrap_or_else(|| chat::format_hex_color(chat::PROJECT_COLORS[0]));
        self.project_color_editing = Some(path.to_string());
        self.project_color_error = None;
        self.project_color_input
            .update(cx, |state, cx| state.set_value(current, window, cx));
        self.project_color_input
            .update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    /// 收起自定义颜色输入框（不改颜色）。
    pub(crate) fn close_project_color_editor(&mut self, cx: &mut Context<Self>) {
        self.project_color_editing = None;
        self.project_color_error = None;
        cx.notify();
    }

    /// 输入框回车：`#RRGGBB` / `RRGGBB` 应用，别的写法只在菜单里提示，不改颜色。
    pub(crate) fn apply_project_color_input(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.project_color_editing.clone() else {
            return;
        };
        let text = self.project_color_input.read(cx).value().to_string();
        match chat::parse_hex_color(&text) {
            Some(hex) => {
                self.set_project_color(&path, Some(hex), cx);
                self.project_color_editing = None;
            }
            None => {
                self.project_color_error = Some(
                    crate::ui::i18n::tr(
                        "请输入 6 位十六进制颜色，例如 #2563EB",
                        "Enter a 6-digit hex color, e.g. #2563EB",
                    )
                    .to_string(),
                );
            }
        }
        cx.notify();
    }

    /// 打开「添加员工 / 编辑员工」弹窗。`member_id` 为 `None` 就是新增一位，
    /// 为 `Some` 时把这位员工现在的资料填进输入框里。
    pub(crate) fn open_member_modal(
        &mut self,
        path: &str,
        member_id: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let existing = member_id.and_then(|id| {
            self.roster_of_project(path)
                .iter()
                .find(|member| member.id == id)
                .cloned()
        });
        if member_id.is_some() && existing.is_none() {
            return;
        }
        let (name, role, desc) = existing
            .as_ref()
            .map(|member| {
                (
                    member.name.clone(),
                    member.role.clone(),
                    member.desc.clone(),
                )
            })
            .unwrap_or_default();
        self.team_member_name
            .update(cx, |state, cx| state.set_value(name, window, cx));
        self.team_member_role
            .update(cx, |state, cx| state.set_value(role, window, cx));
        self.team_member_desc
            .update(cx, |state, cx| state.set_value(desc, window, cx));
        self.team_member_modal = Some(TeamMemberDraft {
            project_path: path.to_string(),
            member_id: member_id.map(str::to_string),
        });
        cx.notify();
    }

    /// 关掉「添加 / 编辑员工」弹窗。
    pub(crate) fn close_member_modal(&mut self, cx: &mut Context<Self>) {
        self.team_member_modal = None;
        cx.notify();
    }

    /// 确认弹窗：新增一位员工，或者改已有那位员工的资料。
    pub(crate) fn confirm_member_modal(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.team_member_modal.clone() else {
            return;
        };
        let name = self.team_member_name.read(cx).value().to_string();
        let role = self.team_member_role.read(cx).value().to_string();
        let desc = self.team_member_desc.read(cx).value().to_string();
        if name.trim().is_empty() {
            self.dev_notice = Some(
                crate::ui::i18n::tr("先给这位员工起个名字。", "Give this employee a name first.")
                    .to_string(),
            );
            self.normal_notice = self.dev_notice.clone();
            cx.notify();
            return;
        }
        let mut notice: Option<String> = None;
        match draft.member_id.as_deref() {
            Some(id) => {
                if let Some(project) = self.chat.project_mut(&draft.project_path) {
                    project.team.edit_member(id, &name, &role, &desc);
                }
                notice = Some(crate::trf!(
                    "已更新「{}」的资料。",
                    "Updated {}.",
                    name.trim()
                ));
            }
            None => {
                let mut added = None;
                if let Some(project) = self.chat.project_mut(&draft.project_path) {
                    added = project.team.add_member(&name, &role);
                    if added.is_none() {
                        notice = Some(crate::trf!(
                            "这个项目最多 {} 位员工：先删掉一位再新增。",
                            "A project keeps at most {} employees: remove one before adding another.",
                            chat::MAX_ROSTER_MEMBERS
                        ));
                    }
                }
                if added.is_some() {
                    notice = Some(crate::trf!(
                        "已把「{}」加进这个项目的员工名单。",
                        "Added {} to this project's employees.",
                        name.trim()
                    ));
                }
            }
        }
        self.team_member_modal = None;
        if let Some(notice) = notice {
            self.dev_notice = Some(notice.clone());
            self.normal_notice = Some(notice);
        }
        self.mark_chat_dirty(cx);
        cx.notify();
    }

    /// 从这个项目的员工名单里删掉一位（群里至少留 1 位，所以最后一位不让删）。
    pub(crate) fn remove_project_member(
        &mut self,
        path: &str,
        member_id: &str,
        cx: &mut Context<Self>,
    ) {
        let removed = self
            .chat
            .project_mut(path)
            .map(|project| project.team.remove_member(member_id))
            .unwrap_or(false);
        let notice = if removed {
            crate::ui::i18n::tr("已删除这位员工。", "Employee removed.").to_string()
        } else {
            crate::ui::i18n::tr(
                "至少要留一位员工；要清空请改名单（恢复默认会重新带上默认员工）。",
                "At least one employee must stay; use Reset to go back to the built-in roster.",
            )
            .to_string()
        };
        self.dev_notice = Some(notice.clone());
        self.normal_notice = Some(notice);
        self.mark_chat_dirty(cx);
        cx.notify();
    }

    /// 把这个项目的员工名单恢复成自带的默认员工（产品经理 / 设计师 / 前端工程师 /
    /// 后端工程师 / 测试工程师）。
    pub(crate) fn reset_project_members(&mut self, path: &str, cx: &mut Context<Self>) {
        if let Some(project) = self.chat.project_mut(path) {
            project.team.reset_roster();
        }
        let notice = crate::ui::i18n::tr(
            "已恢复默认员工名单。",
            "Restored the built-in employee roster.",
        )
        .to_string();
        self.dev_notice = Some(notice.clone());
        self.normal_notice = Some(notice);
        self.mark_chat_dirty(cx);
        cx.notify();
    }

    // ---------------------------------------------------------------------
    // 子项目：多仓库工作区里把某个仓库挂在总项目下单独开聊
    // ---------------------------------------------------------------------

    /// 重新扫一遍各顶层项目的仓库候选（多仓库工作区里的子项目来源）。
    /// 本地项目现扫（很快）；远程项目只能走 SSH，推后台线程扫，扫完再回填缓存。
    /// 只在切项目 / 开关子项目 / 删项目时调用 —— 侧栏每帧都要画「打开子项目」
    /// 入口，不能每帧都去读盘或连 SSH。
    pub(crate) fn refresh_repo_candidates(&mut self, cx: &mut Context<Self>) {
        let mut map = std::collections::HashMap::new();
        // 要后台连 SSH 的远程顶层项目：循环里只收集，循环结束后再启动任务。
        let mut pending: Vec<(String, crate::workspace::target::RemoteTarget)> = Vec::new();
        for project in &self.chat.projects {
            // 子项目自己就是一个仓库，它的子文件夹属于它，不再往下找仓库。
            if project.is_sub_project() {
                continue;
            }
            if let Some(remote) = &project.remote {
                match self.repo_candidates.get(&project.path) {
                    // 扫过了（包括「里面没有仓库」）就沿用缓存：切项目不再重连 SSH。
                    Some(repos) => {
                        map.insert(project.path.clone(), repos.clone());
                    }
                    None if !self.repo_candidates_scanning.contains(&project.path) => {
                        if let Some(target) = self
                            .remote_target_for(&remote.host_name, &remote.dir)
                            .and_then(|target| target.remote().cloned())
                        {
                            pending.push((project.path.clone(), target));
                        }
                    }
                    None => {}
                }
                continue;
            }
            let repos: Vec<crate::workspace::git::RepoEntry> =
                crate::workspace::git::discover_repos(Path::new(&project.path))
                    .into_iter()
                    .filter(|repo| !repo.rel.is_empty())
                    // 路径在这里规范化一次，侧栏按帧比对时只做字符串比较（不再读盘）。
                    .map(|repo| crate::workspace::git::RepoEntry {
                        path: std::path::PathBuf::from(chat::canonical_key(&repo.path)),
                        ..repo
                    })
                    .collect();
            if !repos.is_empty() {
                map.insert(project.path.clone(), repos);
            }
        }
        self.repo_candidates = map;
        for (key, target) in pending {
            self.spawn_remote_repo_scan(key, target, cx);
        }
    }

    /// 远程顶层项目的仓库候选：后台一次 SSH，扫完填进 `repo_candidates`
    /// （连不上就当一个仓库都没有 —— 侧栏不出「打开子项目」入口，别的都不受影响）。
    fn spawn_remote_repo_scan(
        &mut self,
        key: String,
        target: crate::workspace::target::RemoteTarget,
        cx: &mut Context<Self>,
    ) {
        self.repo_candidates_scanning.insert(key.clone());
        cx.spawn(async move |this, cx| {
            let host_name = target.host_name.clone();
            let dir = target.dir.clone();
            let scan = cx.background_spawn(async move {
                ssh::list_remote_repos(&target.host, target.password.as_deref(), &target.dir)
            });
            let result = scan.await;
            let _ = this.update(cx, |this, cx| {
                this.repo_candidates_scanning.remove(&key);
                // 扫的过程中项目被删了 / 被提回子项目：结果作废。
                let still_top_level = this.chat.projects.iter().any(|project| {
                    project.path == key && project.remote.is_some() && !project.is_sub_project()
                });
                if !still_top_level {
                    return;
                }
                let repos: Vec<crate::workspace::git::RepoEntry> = result
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|rel| !rel.is_empty())
                    .map(|rel| crate::workspace::git::RepoEntry {
                        name: rel.rsplit('/').next().unwrap_or(&rel).to_string(),
                        path: std::path::PathBuf::from(remote_subproject_key(&host_name, &dir, &rel)),
                        rel,
                    })
                    .collect();
                this.repo_candidates.insert(key, repos);
                cx.notify();
            });
        })
        .detach();
    }

    /// 这个项目还能打开的仓库数量（总项目工作区里还没挂上去的仓库）。
    /// 侧栏「打开子项目」入口与 ⋮ 菜单里的计数用它。
    pub(crate) fn unopened_repo_count(&self, parent: &str) -> usize {
        let Some(repos) = self.repo_candidates.get(parent) else {
            return 0;
        };
        repos
            .iter()
            .filter(|repo| {
                let key = repo.path.to_string_lossy();
                !self.chat.projects.iter().any(|project| {
                    project.path == key
                        && project.parent.as_deref() == Some(parent)
                        && !project.closed
                })
            })
            .count()
    }

    /// 打开「打开子项目」弹窗：现扫一遍总项目工作区，列出能找到的仓库。
    /// 远程总项目只能走 SSH：弹窗先标「扫描中」，扫完再填列表（失败显示原因）。
    pub(crate) fn open_subproject_dialog(&mut self, parent: &str, cx: &mut Context<Self>) {
        self.project_menu = None;
        self.open_subproject_for = Some(parent.to_string());
        self.subproject_error = None;
        self.subproject_loading = false;
        // 上一次还没回来的扫描结果作废。
        self.subproject_scan_seq = self.subproject_scan_seq.wrapping_add(1);
        let seq = self.subproject_scan_seq;
        let remote = self
            .chat
            .project(parent)
            .and_then(|project| project.remote.clone());
        let Some(remote) = remote else {
            self.subproject_candidates = self.scan_subproject_candidates(parent);
            cx.notify();
            return;
        };
        self.subproject_candidates.clear();
        let Some(target) = self
            .remote_target_for(&remote.host_name, &remote.dir)
            .and_then(|target| target.remote().cloned())
        else {
            self.subproject_error = Some(crate::trf!(
                "找不到远程主机「{}」的配置，列不出仓库",
                "No saved host \"{}\" to list repositories from",
                remote.host_name
            ));
            cx.notify();
            return;
        };
        self.subproject_loading = true;
        let parent_key = parent.to_string();
        cx.spawn(async move |this, cx| {
            let host_name = target.host_name.clone();
            let dir = target.dir.clone();
            let scan = cx.background_spawn(async move {
                ssh::list_remote_repos_with_branches(
                    &target.host,
                    target.password.as_deref(),
                    &target.dir,
                )
            });
            let result = scan.await;
            let _ = this.update(cx, |this, cx| {
                // 弹窗关了 / 换了总项目 / 又开了一次：这次结果作废。
                if this.subproject_scan_seq != seq
                    || this.open_subproject_for.as_deref() != Some(parent_key.as_str())
                {
                    return;
                }
                this.subproject_loading = false;
                match result {
                    Ok(repos) => {
                        let candidates: Vec<SubprojectCandidate> = repos
                            .into_iter()
                            .filter(|(rel, _)| !rel.is_empty())
                            .map(|(rel, branch)| {
                                let path = remote_subproject_key(&host_name, &dir, &rel);
                                this.subproject_candidate(&parent_key, rel, path, branch)
                            })
                            .collect();
                        this.subproject_candidates = candidates;
                    }
                    Err(err) => {
                        this.subproject_candidates.clear();
                        this.subproject_error = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// 扫出本地总项目工作区里的仓库候选（弹窗直接列它）。
    fn scan_subproject_candidates(&self, parent: &str) -> Vec<SubprojectCandidate> {
        crate::workspace::git::discover_repos(Path::new(parent))
            .into_iter()
            .filter(|repo| !repo.rel.is_empty())
            .map(|repo| {
                let path = chat::canonical_key(&repo.path);
                let branch = crate::workspace::git::branch_name(&repo.path);
                self.subproject_candidate(parent, repo.rel, path, branch)
            })
            .collect()
    }

    /// 一条仓库候选：已有对话数与「已打开」状态从 chat store 里取（本地与远程
    /// 共用，`path` 是本地规范路径或远程 `ssh://` key）。
    fn subproject_candidate(
        &self,
        parent: &str,
        rel: String,
        path: String,
        branch: String,
    ) -> SubprojectCandidate {
        let existing = self
            .chat
            .projects
            .iter()
            .find(|project| project.path == path);
        let opened = existing.is_some_and(|project| {
            project.parent.as_deref() == Some(parent) && !project.closed
        });
        SubprojectCandidate {
            rel,
            branch,
            conversations: existing.map(|project| project.conversations.len()).unwrap_or(0),
            path,
            opened,
        }
    }

    /// 关掉「打开子项目」弹窗（还在路上的远程扫描结果一并作废）。
    pub(crate) fn close_subproject_dialog(&mut self, cx: &mut Context<Self>) {
        self.open_subproject_for = None;
        self.subproject_candidates.clear();
        self.subproject_loading = false;
        self.subproject_error = None;
        self.subproject_scan_seq = self.subproject_scan_seq.wrapping_add(1);
        cx.notify();
    }

    /// 把仓库作为子项目挂到总项目下并切过去开聊（重开已关闭的子项目也走这里，
    /// 原来的对话都还在）。
    pub(crate) fn open_subproject(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(parent) = self.open_subproject_for.clone() else {
            return;
        };
        if path == parent {
            return;
        }
        let now = chat::now_ms();
        let name = Path::new(path)
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| path.to_string());
        // 项目条目先落地（可能第一次打开这个仓库），再挂到总项目下。远程总项目下
        // 的仓库在同一台远程主机上：条目的 key 就是 `ssh://<host>/<总目录>/<rel>`，
        // 顺带把远程信息（主机名 + 远端子目录）记上，切换时能还原出连接。
        let parent_remote = self
            .chat
            .project(&parent)
            .and_then(|project| project.remote.clone());
        if let Some(remote) = parent_remote {
            let Some((host_name, dir)) = super::remote::split_remote_project_key(path) else {
                return;
            };
            if host_name != remote.host_name {
                return;
            }
            self.chat.ensure_remote_project(
                path,
                &name,
                chat::RemoteProjectRef { host_name, dir },
                now,
            );
        } else {
            self.chat.ensure_project(path, &name, now);
        }
        if !self.chat.attach_sub_project(&parent, path) {
            return;
        }
        self.chat_collapsed.remove(&parent);
        self.open_subproject_for = None;
        self.subproject_candidates.clear();
        self.subproject_loading = false;
        self.subproject_error = None;
        self.subproject_scan_seq = self.subproject_scan_seq.wrapping_add(1);
        self.dev_tab = DevTab::Workbench;
        self.mark_chat_dirty(cx);
        if self.switch_to_project_key(path, window, cx) {
            // `switch_target` 会清掉上一条提示，所以消息放在切完之后。
            self.dev_notice = Some(crate::trf!(
                "已在总项目下打开子项目「{name}」",
                "Opened the sub-project \"{name}\" under its parent project"
            ));
        }
        cx.notify();
    }

    /// 关闭子项目：侧栏收起它的入口，对话与配置都留在总项目下 —— 之后在
    /// 「打开子项目」里再打开，记录都还在。
    pub(crate) fn close_sub_project(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.project_menu = None;
        let Some(parent) = self
            .chat
            .projects
            .iter()
            .find(|project| project.path == path)
            .and_then(|project| project.parent.clone())
        else {
            return;
        };
        if !self.chat.close_sub_project(path) {
            return;
        }
        let name = self
            .chat
            .projects
            .iter()
            .find(|project| project.path == path)
            .map(|project| project.name.clone())
            .unwrap_or_else(|| path.to_string());
        self.chat_collapsed.remove(path);
        self.chat_expanded.remove(path);
        self.project_menu_archived.remove(path);
        if self.project_detail.as_ref().is_some_and(|d| d.path == path) {
            self.project_detail = None;
            if self.dev_tab == DevTab::Project {
                self.dev_tab = DevTab::Workbench;
            }
        }
        self.mark_chat_dirty(cx);
        self.refresh_chat_search();
        // 关掉的正是当前项目时切回总项目。
        if self.active_project == path {
            self.switch_to_project_key(&parent, window, cx);
        }
        self.dev_notice = Some(crate::trf!(
            "已关闭子项目「{name}」，对话保留在总项目下",
            "Closed the sub-project \"{name}\"; its chats stay under the parent project"
        ));
        cx.notify();
    }
}
