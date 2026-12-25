//! Git 与 AI 补丁：状态刷新、暂存、提交与推送。
//!
//! 除普通 Git 动作外，还有一轮 AI 回合结束后把改动聚成补丁、查看 / 回滚 / 直接提交推送
//! 的流程。

use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::workspace::git::{self, DiffStats, GitStatus};
use crate::workspace::target::WorkspaceTarget;
use crate::workspace;
use super::state::{AiMessage, App, DevTab, PatchItem, Role};

/// 把仓库的改动列表收窄到 `allowed` 里的文件（空 `allowed` = 不过滤，原样返回）。
///
/// 对话里的「文件变更列表」只该报这条对话自己改过的文件：仓库里别的对话留下的
/// 改动、用户手改的文件都不属于它。
pub(crate) fn narrow_status(status: &GitStatus, allowed: &[String]) -> GitStatus {
    if allowed.is_empty() {
        return status.clone();
    }
    let keep = |files: &[git::GitFile]| -> Vec<git::GitFile> {
        files
            .iter()
            .filter(|file| allowed.iter().any(|rel| rel == &file.path))
            .cloned()
            .collect()
    };
    let mut narrowed = status.clone();
    narrowed.staged = keep(&status.staged);
    narrowed.unstaged = keep(&status.unstaged);
    narrowed
}

/// [`patches_from_status`]，但只统计这条对话（`conversation`）自己改过的文件。
///
/// 拿不到这条对话的改动记录时（远程工作区、还没写过文件、没有对话 id）退回整份
/// 仓库的改动列表 —— 与过滤前的老行为一致，宁可多报也不把列表变成空的。
pub(crate) fn patches_from_status_for(
    target: &WorkspaceTarget,
    status: &GitStatus,
    conversation: Option<&str>,
) -> Vec<PatchItem> {
    // 记录里存的是工作区相对路径（`aiapp-client/crates/...`），改动列表里的是
    // 仓库相对路径（`crates/...`）：先换算到同一个路径空间再比对，否则工作区根
    // 不是仓库时（子目录仓库）两边永远对不上，一个文件都留不下来。
    let recorded: Vec<String> = match (conversation, target.local_path()) {
        (Some(conv), Some(root)) => crate::workspace::conv_branch::changed_files(root, conv),
        _ => Vec::new(),
    };
    if recorded.is_empty() {
        return patches_from_status(target, status);
    }
    let allowed: Vec<String> = recorded
        .iter()
        .filter_map(|rel| target.repo_rel(rel))
        .collect();
    if allowed.is_empty() {
        // 这条对话改的文件都不在当前仓库里：这个仓库这会儿没有它的改动。
        return Vec::new();
    }
    patches_from_status(target, &narrow_status(status, &allowed))
}

/// 「文件预览 → 更改」要显示的差异：只有**这条对话**对这个文件动过的部分。
pub(crate) enum ChangesDiff {
    /// 算出来了：对话第一次动手之前的内容 → 现在磁盘上的内容。空串表示这条对话
    /// 没有改动它（或者改动已经被还原）。
    Scoped(String),
    /// 拿不到这条对话的记录（远程工作区、没有检查点、文件读不出来）：只能退回整份
    /// 文件相对 git 的差异，面板上要说明这不是对话自己的改动。
    Fallback,
}

/// 算「这条对话对这个文件的改动」：早于对话的内容对现在的内容。
///
/// 早于对话的内容取 [`crate::workspace::checkpoint::conversation_pre_image`]（这个
/// 对话最早那一轮写它之前的前镜像），没有检查点时退到对话基线提交里的原样
/// （[`crate::workspace::conv_branch::base_pre_image`]）。
///
/// `repo_rel` 是变更列表里的仓库相对路径（`crates/desktop/...`），检查点记的是
/// 工作区相对路径：读检查点前先换算，否则子目录仓库里两边对不上。
pub(crate) fn conversation_changes_diff(
    target: &WorkspaceTarget,
    conversation: &str,
    repo_rel: &str,
) -> ChangesDiff {
    let Some(root) = target.local_path() else {
        // 远程工作区没有本地检查点，读文件也得走 SSH。
        return ChangesDiff::Fallback;
    };
    if conversation.trim().is_empty() {
        return ChangesDiff::Fallback;
    }
    let ws_rel = target.workspace_rel(repo_rel);
    let Some(before) =
        crate::workspace::checkpoint::conversation_pre_image(root, conversation, &ws_rel)
            .or_else(|| crate::workspace::conv_branch::base_pre_image(root, conversation, &ws_rel))
    else {
        return ChangesDiff::Fallback;
    };
    // 现在的样子：删掉的文件按空内容算（整份内容都是这条对话删掉的），其余读不
    // 出来的（超过 1 MB、二进制）没有可比的内容，只好退回整份差异。
    let now = match target.read_text_file(&ws_rel) {
        Ok(file) => file.content,
        Err(_) if !root.join(&ws_rel).is_file() => String::new(),
        Err(_) => return ChangesDiff::Fallback,
    };
    let old = match before {
        crate::workspace::checkpoint::PreImage::Absent => String::new(),
        crate::workspace::checkpoint::PreImage::Text(text) => text,
    };
    ChangesDiff::Scoped(crate::workspace::text_diff::unified(&old, &now))
}

pub(crate) fn patches_from_status(target: &WorkspaceTarget, status: &GitStatus) -> Vec<PatchItem> {
    // Local workspaces read every file's counts from two `--numstat` processes
    // instead of one `git diff` per changed file (see [`git::numstat`]); a
    // remote workspace has no cheap way to ask for all of them at once, and its
    // per-file diffs already run on a background thread.
    if let Some(root) = target.local_path() {
        return local_patches_from_status(root, status);
    }
    let mut items = Vec::new();
    for file in status.unstaged.iter().chain(status.staged.iter()) {
        if items.iter().any(|p: &PatchItem| p.rel == file.path) {
            continue;
        }
        let diff = match target.git_diff(&file.path, false) {
            Ok(text) if !text.trim().is_empty() => text,
            _ => target.git_diff(&file.path, true).unwrap_or_default(),
        };
        let stats = git::diff_stats(&diff);
        if stats.added > 0 || stats.removed > 0 {
            items.push(PatchItem {
                rel: file.path.clone(),
                added: stats.added,
                removed: stats.removed,
            });
        }
    }
    sort_patches(items)
}

/// The local half of [`patches_from_status`]: added / removed counts for every
/// changed path, from two `git diff --numstat` runs (worktree, then index)
/// plus one streamed line count per untracked file.
pub(crate) fn local_patches_from_status(
    root: &std::path::Path,
    status: &GitStatus,
) -> Vec<PatchItem> {
    if status.unstaged.is_empty() && status.staged.is_empty() {
        return Vec::new();
    }
    let unstaged = git::numstat(root, false);
    let staged = if status.staged.is_empty() {
        Default::default()
    } else {
        git::numstat(root, true)
    };
    let mut items = Vec::new();
    for file in status.unstaged.iter().chain(status.staged.iter()) {
        if items.iter().any(|p: &PatchItem| p.rel == file.path) {
            continue;
        }
        // Same preference as the per-file path: the worktree change first, the
        // staged one when the worktree is clean. Untracked files (`??`, which
        // the status parser records as `A` in the unstaged list) are in neither
        // numstat output — count their lines the way `git::diff` used to.
        let stats = unstaged
            .get(&file.path)
            .copied()
            .or_else(|| staged.get(&file.path).copied())
            .or_else(|| {
                (file.status == 'A')
                    .then(|| git::untracked_stats(root, &file.path))
                    .flatten()
            });
        if let Some(stats) = stats {
            if stats.added > 0 || stats.removed > 0 {
                items.push(PatchItem {
                    rel: file.path.clone(),
                    added: stats.added,
                    removed: stats.removed,
                });
            }
        }
    }
    sort_patches(items)
}

fn sort_patches(mut items: Vec<PatchItem>) -> Vec<PatchItem> {
    items.sort_by_key(|p| if p.rel == "src/app.js" { 0 } else { 1 });
    items
}

/// Deterministic commit message suggestion from the changed files.
pub(crate) fn default_ai_commit_message(status: &GitStatus) -> String {
    let paths: Vec<&str> = status
        .staged
        .iter()
        .chain(status.unstaged.iter())
        .map(|f| f.path.as_str())
        .collect();
    let has = |needle: &str| paths.iter().any(|p| p.contains(needle));
    if has("app.js") && has("styles.css") {
        crate::ui::i18n::tr("feat: 添加客户导出 CSV 与按金额排序", "feat: add customer CSV export and amount sorting").to_string()
    } else if has("app.js") {
        crate::ui::i18n::tr("feat: 更新客户跟进页面逻辑", "feat: update customer follow-up page logic").to_string()
    } else if has("styles.css") || has("index.html") {
        crate::ui::i18n::tr("style: 调整页面布局与样式", "style: adjust page layout and styling").to_string()
    } else if paths.is_empty() {
        crate::ui::i18n::tr("chore: 更新项目文件", "chore: update project files").to_string()
    } else {
        crate::trf!("chore: 更新 {} 个文件", "chore: update {} files", paths.len())
    }
}

pub(crate) fn suggest_commit_message(status: &GitStatus) -> String {
    if status.changed_count() == 0 {
        return String::new();
    }
    default_ai_commit_message(status)
}

/// Result banner text of "add to .gitignore", spelling out what git actually
/// did: a new ignore entry, an untracked file (already in the index) or a file
/// that leaves the repository on the next commit.
pub(crate) fn ignore_result_message(path: &str, outcome: &git::IgnoreOutcome) -> String {
    if outcome.removed_from_repo {
        crate::trf!(
            "已忽略 {path}：写入 .gitignore 并取消跟踪，下次提交会把该文件从仓库中移除（本地文件保留）",
            "Ignored {path}: added to .gitignore and untracked; the next commit removes it from the repository (the file stays on disk)"
        )
    } else if outcome.untracked {
        crate::trf!(
            "已忽略 {path}：写入 .gitignore 并取消暂存，不再出现在待提交列表",
            "Ignored {path}: added to .gitignore and unstaged, no longer offered for commit"
        )
    } else if outcome.added_entry {
        crate::trf!(
            "已忽略 {path}：写入 .gitignore，不再出现在待提交列表",
            "Ignored {path}: added to .gitignore, no longer offered for commit"
        )
    } else {
        crate::trf!(
            "已忽略 {path}：.gitignore 中已有该条目",
            "Ignored {path}: .gitignore already listed it"
        )
    }
}

impl App {
    pub(crate) fn refresh_diff(&mut self) {
        // 差异重算了：预览「更改」视图缓存的对话差异跟着作废，下次渲染时重算
        // —— 这条对话可能刚又写了这个文件（别的对话 / 手改则不会进「更改」）。
        self.preview.changes_for = None;
        let target = self.ws.target();
        if let Some((path, staged)) = self.git.selected.clone() {
            match target.git_diff(&path, staged) {
                Ok(text) => {
                    self.git.diff_stats = git::diff_stats(&text);
                    self.git.set_diff_text(text);
                }
                Err(err) => {
                    self.git.diff_stats = DiffStats::default();
                    self.git.set_diff_text(crate::trf!(
                        "无法读取差异：{err}",
                        "Unable to read diff: {err}"
                    ));
                }
            }
        } else {
            self.git.diff_stats = DiffStats::default();
            self.git.clear_diff_text();
        }
    }

    pub(crate) fn update_ai_patches(&mut self) {
        let conversation = self.chat.active_conversation.clone();
        let patches =
            patches_from_status_for(&self.ws.target(), &self.git.status, conversation.as_deref());
        if patches.is_empty() {
            return;
        }
        self.refresh_ai_patches(patches);
    }


    /// Replace the change summary of the newest reply that already carries one
    /// (used after a remote refresh computed the patches off the UI thread).
    pub(crate) fn refresh_ai_patches(&mut self, patches: Vec<PatchItem>) {
        if patches.is_empty() {
            return;
        }
        if let Some(conv) = self.active_conversation_mut() {
            for msg in conv.messages.iter_mut().rev() {
                if msg.role == Role::Ai && (msg.applied || !msg.patches.is_empty()) {
                    msg.patches = patches;
                    msg.applied = true;
                    break;
                }
            }
        }
    }

    /// Attach the change summary to the reply that just wrote files (used when
    /// a remote turn finishes: the patches arrive with the background refresh).
    pub(crate) fn attach_patches_to_reply(&mut self, conversation_id: &str, patches: Vec<PatchItem>) {
        if patches.is_empty() {
            return;
        }
        let Some(conv) = self.chat.conversation_mut(conversation_id) else {
            return;
        };
        let index = conv
            .messages
            .iter()
            .rposition(|msg| msg.role == Role::Ai && (msg.applied || !msg.patches.is_empty()))
            .or_else(|| {
                conv.messages
                    .iter()
                    .rposition(|msg| msg.role == Role::Ai)
            });
        if let Some(index) = index {
            let msg = &mut conv.messages[index];
            msg.patches = patches;
            msg.applied = true;
            msg.commit_prompt = true;
        }
    }

    /// Compute the per-file change summary for a workspace that is no longer on
    /// screen (the user switched project while a turn was running) and attach
    /// it to that turn's reply. Runs off the UI thread; the explorer / Git
    /// panels are deliberately left alone because they show another workspace.
    pub(crate) fn spawn_offline_patch_summary(
        &mut self,
        target: WorkspaceTarget,
        conversation_id: String,
        cx: &mut Context<Self>,
    ) {
        let conversation_id_for_patches = conversation_id.clone();
        let task = cx.background_spawn(async move {
            let status = target.git_status();
            // 只统计这条对话自己改过的文件（远程工作区没有本地记录，会退回整份列表）。
            let conv = conversation_id_for_patches.clone();
            patches_from_status_for(&target, &status, Some(conv.as_str()))
        });
        cx.spawn(async move |this, cx| {
            let patches = task.await;
            if patches.is_empty() {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                this.attach_patches_to_reply(&conversation_id, patches);
                this.mark_chat_dirty(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn view_ai_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dev_tab = DevTab::Git;
        let target = self
            .git
            .status
            .unstaged
            .iter()
            .find(|f| f.path == "src/app.js")
            .map(|f| (f.path.clone(), false))
            .or_else(|| self.git.selected.clone());
        self.git.selected = target;
        self.refresh_diff();
        let _ = window;
        cx.notify();
    }

    /// 撤销这一轮的改动。
    ///
    /// 先试「回到这一轮之前」（[`crate::workspace::checkpoint`]）：它只回滚这条
    /// 对话这一轮写过的文件，别的对话、别的轮次的改动一律不碰。这正是多对话并行
    /// 时需要的语义 —— 原来的 `git checkout -- .` 会把整个工作区恢复到上次提交，
    /// 连同别处还没提交的改动一起抹掉。
    ///
    /// 没有检查点（非 git 项目第一次动手前就失败、或者这一轮没写过文件）时，
    /// 才退回 `git checkout -- .` 的老路径。
    pub(crate) fn revert_ai_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(conversation_id) = self.chat.active_conversation.clone() {
            if let Some(root) = self.ws.target().local_path() {
                if let Some(checkpoint) = crate::workspace::checkpoint::latest_for(root, &conversation_id) {
                    match crate::workspace::checkpoint::rollback(root, &checkpoint.id) {
                        Ok(count) => {
                            if let Some(conv) = self.chat.conversation_mut(&conversation_id) {
                                for msg in conv.messages.iter_mut().rev() {
                                    if msg.role == Role::Ai && msg.applied {
                                        msg.applied = false;
                                        msg.patches.clear();
                                        msg.commit_prompt = false;
                                        break;
                                    }
                                }
                                conv.messages.push(AiMessage::ai(crate::trf!(
                                    "已回到这一轮之前：{count} 个文件恢复到它原来的内容（其他对话的改动没有动）。",
                                    "Rolled back to before this turn: {count} file(s) restored (other conversations were left alone)."
                                )));
                            }
                            self.mark_chat_dirty(cx);
                            self.refresh_workspace(window, cx);
                            return;
                        }
                        Err(err) => {
                            if let Some(conv) = self.chat.conversation_mut(&conversation_id) {
                                conv.messages.push(AiMessage::ai(crate::trf!(
                                    "回滚失败：{err}",
                                    "Rollback failed: {err}"
                                )));
                            }
                            self.mark_chat_dirty(cx);
                            cx.notify();
                            return;
                        }
                    }
                }
            }
        }
        let target = self.ws.target();
        let result = target.git_checkout_all();
        match result {
            Ok(_) => {
                if let Some(conv) = self.active_conversation_mut() {
                    for msg in conv.messages.iter_mut().rev() {
                        if msg.role == Role::Ai && msg.applied {
                            msg.applied = false;
                            msg.patches.clear();
                            msg.commit_prompt = false;
                            break;
                        }
                    }
                    conv.messages.push(AiMessage::ai(
                        crate::ui::i18n::tr("已撤销本次修改，文件恢复到上一次提交的状态。", "Changes reverted; files restored to the last commit."),
                    ));
                }
                self.mark_chat_dirty(cx);
                self.refresh_workspace(window, cx);
            }
            Err(err) => {
                if let Some(conv) = self.active_conversation_mut() {
                    conv.messages.push(AiMessage::ai(crate::trf!("撤销失败：{err}", "Revert failed: {err}")));
                }
                self.mark_chat_dirty(cx);
                cx.notify();
            }
        }
    }

    /// 对话影分支（[`crate::workspace::conv_branch`]）的当前信息：当前对话 + 当前
    /// 项目的分支名、基线、改过的文件。
    pub(crate) fn conv_branch_info(&self) -> Option<crate::workspace::conv_branch::BranchInfo> {
        let conversation_id = self.chat.active_conversation.clone()?;
        let target = self.ws.target();
        let root = target.local_path()?;
        crate::workspace::conv_branch::info(root, &conversation_id)
    }

    /// 把当前对话的改动导出成一个补丁文件。
    pub(crate) fn conv_branch_export_patch(&mut self, cx: &mut Context<Self>) {
        let Some(conversation_id) = self.chat.active_conversation.clone() else {
            return;
        };
        let Some(root) = self.ws.target().local_path().map(|p| p.to_path_buf()) else {
            return;
        };
        let message = match crate::workspace::conv_branch::export_patch(&root, &conversation_id) {
            Ok(path) => crate::trf!(
                "已导出补丁：{}（可以 review 之后再应用到别的地方）",
                "Patch exported to {} (review it before applying it elsewhere)",
                path.display()
            ),
            Err(err) => crate::trf!("导出补丁失败：{err}", "Exporting the patch failed: {err}"),
        };
        self.push_ai_notice(&conversation_id, message, cx);
    }

    /// 接受当前对话的改动：把它们提交到当前分支，并删掉影分支。
    pub(crate) fn conv_branch_accept(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(conversation_id) = self.chat.active_conversation.clone() else {
            return;
        };
        let Some(root) = self.ws.target().local_path().map(|p| p.to_path_buf()) else {
            return;
        };
        let message = crate::ui::i18n::tr(
            "feat: 接受 AI 对话的改动",
            "feat: accept the AI conversation's changes",
        )
        .to_string();
        let notice = match crate::workspace::conv_branch::accept(&root, &conversation_id, &message) {
            Ok(_) => crate::ui::i18n::tr(
                "已接受这条对话的改动并提交到当前分支。",
                "Accepted this conversation's changes and committed them to the current branch.",
            )
            .to_string(),
            Err(err) => crate::trf!("接受失败：{err}", "Accept failed: {err}"),
        };
        self.push_ai_notice(&conversation_id, notice, cx);
        self.refresh_workspace(window, cx);
    }

    /// 丢弃当前对话的改动：把这些文件恢复到对话开始时的样子。
    pub(crate) fn conv_branch_discard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(conversation_id) = self.chat.active_conversation.clone() else {
            return;
        };
        let Some(root) = self.ws.target().local_path().map(|p| p.to_path_buf()) else {
            return;
        };
        let notice = match crate::workspace::conv_branch::discard(&root, &conversation_id) {
            Ok(count) => crate::trf!(
                "已丢弃这条对话的改动：{count} 个文件恢复到对话开始时的样子。",
                "Discarded this conversation's changes: {count} file(s) restored to how they were before the conversation."
            ),
            Err(err) => crate::trf!("丢弃失败：{err}", "Discard failed: {err}"),
        };
        self.push_ai_notice(&conversation_id, notice, cx);
        self.refresh_workspace(window, cx);
    }

    /// 往某个对话里追加一条系统提示性质的 AI 消息（动作结果反馈）。
    pub(crate) fn push_ai_notice(
        &mut self,
        conversation_id: &str,
        text: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(conv) = self.chat.conversation_mut(conversation_id) {
            conv.messages.push(AiMessage::ai(text));
        }
        self.mark_chat_dirty(cx);
        cx.notify();
    }

    pub(crate) fn ai_commit_and_push(&mut self, push: bool, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.ws.target();
        let msg = default_ai_commit_message(&self.git.status);
        if let Some(conv) = self.active_conversation_mut() {
            for m in conv.messages.iter_mut() {
                if m.commit_prompt {
                    m.commit_prompt = false;
                }
            }
        }
        match target.git_commit_and_push(&msg, &self.prefs, push, true) {
            Ok(text) => {
                self.git.secret_blocked = None;
                if let Some(conv) = self.active_conversation_mut() {
                    conv.messages.push(AiMessage::ai(format!("✓ {text}")));
                }
                self.git.last_result = Some(Ok(text));
                self.git.message_text.clear();
                self.git
                    .message
                    .update(cx, |state, cx| state.set_value(String::new(), window, cx));
                self.mark_chat_dirty(cx);
                self.refresh_workspace(window, cx);
            }
            Err(err) => {
                if let Some(conv) = self.active_conversation_mut() {
                    conv.messages.push(AiMessage::ai(crate::trf!("提交失败：{err}", "Commit failed: {err}")));
                }
                self.mark_chat_dirty(cx);
                self.dev_notice = Some(err.clone());
                self.git.secret_blocked = if crate::workspace::git::is_secret_block(&err) {
                    Some(push)
                } else {
                    None
                };
                self.refresh_git(window, cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn ai_skip_commit(&mut self, cx: &mut Context<Self>) {
        if let Some(conv) = self.active_conversation_mut() {
            for m in conv.messages.iter_mut() {
                if m.commit_prompt {
                    m.commit_prompt = false;
                }
            }
            conv.messages
                .push(AiMessage::ai(crate::ui::i18n::tr("好的，修改已保留在工作区，稍后可以在「源代码管理」中提交。", "OK, changes are kept in the workspace. You can commit them later in Source Control.")));
        }
        self.mark_chat_dirty(cx);
        cx.notify();
    }

    pub(crate) fn git_select(&mut self, path: &str, staged: bool, cx: &mut Context<Self>) {
        self.git.selected = Some((path.to_string(), staged));
        self.refresh_diff();
        cx.notify();
    }

    /// 右侧面板「Git」页签里点一条更改：选中它，并把侧板从更改列表切成这个文件的
    /// 差异视图（「更改」按钮再切回列表）。
    pub(crate) fn git_dock_open_diff(&mut self, path: &str, staged: bool, cx: &mut Context<Self>) {
        self.git.dock_diff = true;
        self.git_select(path, staged, cx);
    }

    /// Tick / untick a file in the change list. The checkbox state *is* the
    /// git index: ticking stages the file, unticking unstages it. Any manual
    /// choice switches off the "stage everything on commit" shortcut so the
    /// selection the user built by hand is what gets committed.
    pub(crate) fn git_toggle_file(
        &mut self,
        path: &str,
        staged: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.git.auto_stage = false;
        if staged {
            self.git_unstage(path, window, cx);
        } else {
            self.git_stage(path, window, cx);
        }
    }

    pub(crate) fn git_stage(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.ws.target();
        self.git.auto_stage = false;
        match target.git_stage(&[path.to_string()]) {
            Ok(()) => {
                self.git.selected = Some((path.to_string(), true));
                self.git.last_result = None;
                self.git.secret_blocked = None;
                self.refresh_git(window, cx);
            }
            Err(err) => {
                self.git.last_result = Some(Err(err));
                cx.notify();
            }
        }
    }

    pub(crate) fn git_unstage(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.ws.target();
        self.git.auto_stage = false;
        match target.git_unstage(&[path.to_string()]) {
            Ok(()) => {
                self.git.selected = Some((path.to_string(), false));
                self.git.last_result = None;
                self.git.secret_blocked = None;
                self.refresh_git(window, cx);
            }
            Err(err) => {
                self.git.last_result = Some(Err(err));
                cx.notify();
            }
        }
    }

    pub(crate) fn git_stage_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.ws.target();
        self.git.auto_stage = false;
        match target.git_stage_all() {
            Ok(()) => {
                self.git.last_result = None;
                self.git.secret_blocked = None;
                self.refresh_git(window, cx);
            }
            Err(err) => {
                self.git.last_result = Some(Err(err));
                cx.notify();
            }
        }
    }

    pub(crate) fn git_unstage_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.ws.target();
        self.git.auto_stage = false;
        match target.git_unstage_all() {
            Ok(()) => {
                self.git.last_result = None;
                self.git.secret_blocked = None;
                self.refresh_git(window, cx);
            }
            Err(err) => {
                self.git.last_result = Some(Err(err));
                cx.notify();
            }
        }
    }

    /// Add a changed file to the repository's `.gitignore` from its right-click
    /// menu, so it stops being offered for commit. A file that git already
    /// tracks is dropped from the index too, because an ignore entry alone
    /// never hides a tracked file.
    pub(crate) fn git_ignore(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.ws.target();
        match target.git_ignore(path) {
            Ok(outcome) => {
                self.git.secret_blocked = None;
                self.git.last_result = Some(Ok(ignore_result_message(path, &outcome)));
                self.refresh_git(window, cx);
            }
            Err(err) => {
                self.git.last_result = Some(Err(err));
                cx.notify();
            }
        }
    }

    pub(crate) fn git_commit(&mut self, push: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.git_commit_with(push, true, window, cx);
    }

    /// `check_secrets == false` is the "commit anyway" override the Git panel
    /// offers after the pre-commit scan blocked a commit.
    pub(crate) fn git_commit_with(
        &mut self,
        push: bool,
        check_secrets: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = self.ws.target();
        let message = self.git.message_text.clone();
        // 提交结果（成功 / 失败 / 被敏感信息检查拦下）那一条就是更改列表顶部那段，
        // 右侧面板的「Git」页签停在差异视图时先退回列表，否则结果看不见。
        self.git.dock_diff = false;
        // Editing code and clicking commit is the common path: while the user
        // hasn't ticked anything by hand, take the whole worktree instead of
        // bouncing them back with "stage first". Once a checkbox was touched
        // the hand-picked selection (even an empty one) is what gets committed.
        if self.git.auto_stage
            && self.git.status.staged.is_empty()
            && !self.git.status.unstaged.is_empty()
        {
            if let Err(err) = target.git_stage_all() {
                self.git.secret_blocked = None;
                self.git.last_result = Some(Err(crate::trf!(
                    "暂存更改失败：{err}",
                    "Failed to stage the changes: {err}"
                )));
                cx.notify();
                return;
            }
            self.git.status = target.git_status();
            // Keep showing the file the user was looking at, now as staged.
            if let Some((path, false)) = self.git.selected.clone() {
                if self.git.status.staged.iter().any(|f| f.path == path) {
                    self.git.selected = Some((path, true));
                }
            }
            self.refresh_diff();
        }
        if self.git.status.staged.is_empty() {
            self.git.secret_blocked = None;
            let message = if self.git.status.unstaged.is_empty() {
                crate::ui::i18n::tr(
                    "没有可提交的更改，工作区是干净的。",
                    "Nothing to commit — the working tree is clean.",
                )
                .to_string()
            } else {
                crate::ui::i18n::tr(
                    "还没有勾选任何文件：请在左侧勾选要提交的文件。",
                    "No files selected — tick the files to commit on the left.",
                )
                .to_string()
            };
            self.git.last_result = Some(Err(message));
            cx.notify();
            return;
        }
        match target.git_commit_and_push(&message, &self.prefs, push, check_secrets) {
            Ok(text) => {
                self.git.secret_blocked = None;
                // The commit is done: the next one starts from the shortcut
                // again, so "edit code → click commit" keeps working.
                self.git.auto_stage = true;
                self.git.last_result = Some(Ok(text.clone()));
                self.git.message_text.clear();
                self.git.message_ai = false;
                self.git
                    .message
                    .update(cx, |state, cx| state.set_value(String::new(), window, cx));
                // The refresh runs on a background thread now; it regenerates
                // the suggested message from the *fresh* status (the message
                // box was just cleared), so it must not be filled in here from
                // the status as it was before the commit.
                self.refresh_git(window, cx);
                cx.notify();
            }
            Err(err) => {
                self.git.secret_blocked = if crate::workspace::git::is_secret_block(&err) {
                    Some(push)
                } else {
                    None
                };
                self.git.last_result = Some(Err(err));
                // The worktree was just auto-staged: reflect that in the
                // explorer / panel even when the commit itself was refused.
                self.refresh_git(window, cx);
                cx.notify();
            }
        }
    }

    pub(crate) fn git_pull(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.ws.target();
        match target.git_pull_rebase() {
            Ok(out) => {
                self.git.last_result = Some(Ok(if out.trim().is_empty() {
                    crate::ui::i18n::tr("已是最新", "Up to date").to_string()
                } else {
                    crate::trf!("已拉取：{}", "Pulled: {}", out.trim())
                }));
                self.refresh_git(window, cx);
            }
            Err(err) => {
                self.git.last_result = Some(Err(crate::trf!("拉取失败：{err}", "Pull failed: {err}")));
                cx.notify();
            }
        }
    }

    pub(crate) fn git_push(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.ws.target();
        match target.git_push() {
            Ok(out) => {
                self.git.last_result = Some(Ok(if out.trim().is_empty() {
                    crate::ui::i18n::tr("已推送到远端", "Pushed to remote").to_string()
                } else {
                    out.trim().to_string()
                }));
                self.refresh_git(window, cx);
            }
            Err(err) => {
                self.git.last_result = Some(Err(crate::trf!("推送失败：{err}", "Push failed: {err}")));
                cx.notify();
            }
        }
    }

    /// 状态栏的分支按钮：展开 / 收起「切换分支」下拉菜单。展开时读一次本地分支
    /// 列表（`git branch`，本地仓库是一次快调用）。
    pub(crate) fn toggle_branch_menu(&mut self, cx: &mut Context<Self>) {
        self.branch_menu_open = !self.branch_menu_open;
        if self.branch_menu_open {
            let target = self.ws.target();
            self.git_branches = target.git_branches();
        }
        self.more_menu_open = false;
        self.chat_more_menu_open = false;
        self.project_menu = None;
        self.theme_menu_open = false;
        cx.notify();
    }

    /// 切到 `name` 分支：成功就刷新 Git 状态（文件树的改状态跟着变），失败把 git 的
    /// 错误原样提示出来，分支不动。
    pub(crate) fn git_switch_branch(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.ws.target();
        match target.git_switch_branch(name) {
            Ok(_) => {
                self.dev_notice = Some(crate::trf!("已切换到分支 {name}", "Switched to branch {name}"));
                self.branch_menu_open = false;
                self.refresh_git_sync(window, cx);
            }
            Err(err) => {
                self.dev_notice = Some(crate::trf!("切换分支失败：{err}", "Switching branch failed: {err}"));
                self.branch_menu_open = false;
                cx.notify();
            }
        }
    }

    pub(crate) fn regenerate_commit_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let suggested = if self.git.status.staged.is_empty() {
            suggest_commit_message(&self.git.status)
        } else {
            default_ai_commit_message(&self.git.status)
        };
        self.git.message_text = suggested.clone();
        self.git.message_ai = true;
        self.git
            .message
            .update(cx, |state, cx| state.set_value(suggested, window, cx));
        cx.notify();
    }
}
