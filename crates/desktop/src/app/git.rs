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

/// 把一条回复上的改动列表收回 `allowed`（仓库相对路径）里的文件；返回是否真的少
/// 了行（用来判断要不要重存一次对话）。
pub(crate) fn retain_recorded_patches(patches: &mut Vec<PatchItem>, allowed: &[String]) -> bool {
    let before = patches.len();
    patches.retain(|patch| allowed.iter().any(|rel| rel == &patch.rel));
    patches.len() != before
}

/// [`patches_from_status`]，但只统计这条对话（`conversation`）自己改过的文件。
///
/// 本地工作区的对话改动记录（[`crate::workspace::conv_branch::changed_files`]）是
/// 权威的：没有记录就是这条对话一个文件都没写过（纯问答），列表就是空的 —— 不能
/// 退回整份仓库改动，否则别的对话、用户手改的文件都会算到这条对话头上，纯问答的
/// 对话也会显示「文件变更 65」。
///
/// 只有拿不到记录的场合才退回整份列表：远程工作区（记录在本地磁盘上查不到）与没有
/// 对话 id（列表本来就不按对话过滤）。
pub(crate) fn patches_from_status_for(
    target: &WorkspaceTarget,
    status: &GitStatus,
    conversation: Option<&str>,
) -> Vec<PatchItem> {
    let Some(conv) = conversation.filter(|conv| !conv.trim().is_empty()) else {
        return patches_from_status(target, status);
    };
    let Some(root) = target.local_path() else {
        return patches_from_status(target, status);
    };
    // 记录里存的是工作区相对路径（`aiapp-client/crates/...`），改动列表里的是
    // 仓库相对路径（`crates/...`）：先换算到同一个路径空间再比对，否则工作区根
    // 不是仓库时（子目录仓库）两边永远对不上，一个文件都留不下来。
    let recorded = crate::workspace::conv_branch::changed_files(root, conv);
    if recorded.is_empty() {
        return Vec::new();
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

/// 一次 Git 面板动作（提交 / 同步 / 拉取 / 推送…）在后台线程上跑完的结果：面板要
/// 写回的提示，以及要跟着改的那几样状态。
pub(crate) struct GitOutcome {
    /// 面板顶部那条结果提示（成功文案 / 失败原因）。
    pub result: Result<String, String>,
    /// 提交被敏感信息检查拦下时记下那次尝试的 push 标记（`None` = 清掉标记）。
    pub secret_blocked: Option<bool>,
    /// 这次真的提交成功了，值是提交用的那条提交信息：回来只在提交框里还是这条时
    /// 才清空它（提交在路上时用户新打的字不能被抹掉），并把「提交时自动暂存」恢复
    /// 成下一轮的默认。
    pub submitted: Option<String>,
    /// 仓库状态变了（暂存 / 提交 / 拉取 / 推送…），回来重新取一次 Git 快照。
    pub refresh: bool,
}

impl GitOutcome {
    /// 只带一条结果提示、什么都不改（失败且仓库状态没变时用）。
    fn note(result: Result<String, String>) -> Self {
        Self {
            result,
            secret_blocked: None,
            submitted: None,
            refresh: false,
        }
    }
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

/// 只有一个文件改动时自动填进提交框的信息：`update <文件名>`。
///
/// 改动是零个或不止一个时返回 `None` —— 那几种情况要说清改了什么，得用户自己写
/// （面板里也就不用替他填任何东西）。
pub(crate) fn auto_commit_message(status: &GitStatus) -> Option<String> {
    let mut paths: Vec<&str> = Vec::new();
    for file in status.staged.iter().chain(status.unstaged.iter()) {
        let path = file.path.as_str();
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    if paths.len() != 1 {
        return None;
    }
    // 文件可能藏在子目录里：提交信息里只写文件名，路径留给差异和文件列表。
    let name = paths[0].rsplit('/').next().unwrap_or(paths[0]);
    Some(format!("update {name}"))
}

/// 「AI 生成」提交信息时送给模型的差异文本总量上限（字符）。
pub(crate) const COMMIT_DIFF_BUDGET: usize = 4000;

/// 送给模型看的改动摘要：「AI 生成」提交信息时用（[`crate::agent::generate_commit_message`]）。
///
/// 内容 = 当前分支 + 改动文件列表（已暂存 / 未暂存分开标）+ 每个文件的差异文本，总
/// 量截断在 [`COMMIT_DIFF_BUDGET`] 个字符以内 —— 大改动全塞给模型只会白花钱。每个
/// 差异都要起一次 `git diff`，所以这个函数必须在后台线程调用（`regenerate_commit_message`
/// 就是这么做的）。
pub(crate) fn commit_message_context(target: &WorkspaceTarget, status: &GitStatus) -> String {
    let mut out = String::new();
    if let Some(branch) = &status.branch {
        out.push_str(&crate::trf!("当前分支：{branch}\n", "Branch: {branch}\n"));
    }
    out.push_str(&crate::ui::i18n::tr("改动文件：\n", "Changed files:\n"));
    let mut files: Vec<(&str, bool)> = Vec::new();
    for file in &status.staged {
        let path = file.path.as_str();
        out.push_str(&crate::trf!("  {path}（已暂存）\n", "  {path} (staged)\n"));
        files.push((path, true));
    }
    for file in &status.unstaged {
        let path = file.path.as_str();
        out.push_str(&crate::trf!("  {path}（未暂存）\n", "  {path} (unstaged)\n"));
        files.push((path, false));
    }
    let mut budget = COMMIT_DIFF_BUDGET;
    for (path, staged) in files {
        if budget == 0 {
            break;
        }
        let Ok(diff) = target.git_diff(path, staged) else {
            continue;
        };
        let excerpt: String = diff.chars().take(budget).collect();
        budget = budget.saturating_sub(excerpt.chars().count());
        out.push_str(&excerpt);
        if !excerpt.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

/// 合并提交信息送给模型的摘要：这次合并带进来的提交标题 + 改动文件与差异。
///
/// `from` 是合并前的 HEAD，`to` 是合并之后那条合并提交。差异总量截断在
/// [`COMMIT_DIFF_BUDGET`] 个字符以内（与「AI 生成」同一个预算）。每个差异和提交
/// 列表都要起 git 进程，所以得在后台线程调用。
pub(crate) fn merge_message_context(target: &WorkspaceTarget, from: &str, to: &str) -> String {
    let mut out = String::new();
    if let Some(branch) = target.git_status().branch {
        out.push_str(&crate::trf!("当前分支：{branch}\n", "Branch: {branch}\n"));
    }
    let subjects = target.git_subjects_between(from, to);
    if !subjects.is_empty() {
        out.push_str(&crate::ui::i18n::tr(
            "这次合并带进来的提交：\n",
            "Commits brought in by this merge:\n",
        ));
        for subject in &subjects {
            out.push_str(&crate::trf!("  {subject}\n", "  {subject}\n"));
        }
    }
    let stats = target.git_numstat_between(from, to);
    if !stats.is_empty() {
        out.push_str(&crate::ui::i18n::tr(
            "带进来的改动文件：\n",
            "Files changed by this merge:\n",
        ));
        let mut files: Vec<(&String, &DiffStats)> = stats.iter().collect();
        files.sort_by(|a, b| a.0.cmp(b.0));
        for (path, stat) in files {
            out.push_str(&crate::trf!(
                "  {path}（+{} -{}）\n",
                "  {path} (+{} -{})\n",
                stat.added,
                stat.removed
            ));
        }
    }
    if let Ok(diff) = target.git_diff_between(from, to) {
        let excerpt: String = diff.chars().take(COMMIT_DIFF_BUDGET).collect();
        out.push_str(&excerpt);
        if !excerpt.is_empty() && !excerpt.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

/// 推送成功的结果提示：`git push` 没有输出时用固定的一句。
fn push_result_text(out: &str) -> String {
    if out.trim().is_empty() {
        crate::ui::i18n::tr("已推送到远端", "Pushed to remote").to_string()
    } else {
        out.trim().to_string()
    }
}

/// 拉取成功的提示：快进 / 已是最新时 `git pull` 没有输出，用固定的一句。
fn pulled_result_text(out: &str) -> String {
    if out.trim().is_empty() {
        crate::ui::i18n::tr("已是最新", "Up to date").to_string()
    } else {
        crate::trf!("已拉取：{}", "Pulled: {}", out.trim())
    }
}

/// 「提交」整套动作的后台实现：先把该带上的改动暂存进索引，再提交（可选的推送）。
///
/// Editing code and clicking commit is the common path: while the user hasn't
/// ticked anything by hand, take the whole worktree instead of bouncing them
/// back with "stage first". Once a checkbox was touched the hand-picked
/// selection (even an empty one) is what gets committed.
///
/// 「自动暂存」把 AI / 编辑器改过的文件先放进了暂存区，所以这里不能只在暂存区为空
/// 时才兜底：只要用户没手动勾选过，提交就把剩下的未暂存改动一起带上 ——
/// 「点提交 = 提交当前全部改动」。
pub(crate) fn commit_outcome(
    target: &WorkspaceTarget,
    message: &str,
    prefs: &crate::core::prefs::Prefs,
    push: bool,
    check_secrets: bool,
    auto_stage: bool,
) -> GitOutcome {
    let mut status = target.git_status();
    if auto_stage && !status.unstaged.is_empty() {
        if let Err(err) = target.git_stage_all() {
            return GitOutcome::note(Err(crate::trf!(
                "暂存更改失败：{err}",
                "Failed to stage the changes: {err}"
            )));
        }
        status = target.git_status();
    }
    if status.staged.is_empty() {
        let message = if status.unstaged.is_empty() {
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
        return GitOutcome::note(Err(message));
    }
    match target.git_commit_and_push(message, prefs, push, check_secrets) {
        Ok(text) => GitOutcome {
            result: Ok(text),
            secret_blocked: None,
            submitted: Some(message.to_string()),
            refresh: true,
        },
        Err(err) => GitOutcome {
            secret_blocked: if crate::workspace::git::is_secret_block(&err) {
                Some(push)
            } else {
                None
            },
            result: Err(err),
            submitted: None,
            // The worktree was just auto-staged: reflect that in the
            // explorer / panel even when the commit itself was refused.
            refresh: true,
        },
    }
}

/// 「同步」的变基模式：先 `git pull --rebase` 再推送，拉取失败就不推送。
fn rebase_sync_outcome(target: &WorkspaceTarget) -> GitOutcome {
    if let Err(err) = target.git_pull_rebase() {
        return GitOutcome::note(Err(crate::trf!("同步失败：{err}", "Sync failed: {err}")));
    }
    match target.git_push() {
        Ok(out) => GitOutcome {
            result: Ok(push_result_text(&out)),
            secret_blocked: None,
            submitted: None,
            refresh: true,
        },
        Err(err) => GitOutcome::note(Err(crate::trf!(
            "推送失败：{err}",
            "Push failed: {err}"
        ))),
    }
}

/// 「拉取（合并）」与「同步」的合并模式：`git pull --no-rebase`，真产生了合并提交
/// 就用 AI 给它写上「标题 + 正文」（[`crate::agent::generate_merge_commit_message`]）。
///
/// `push` 为真（「同步」）时改完再推送 —— 先改后推：推上去之后提交就在远端了，
/// 再改就得强推。AI 那一步失败也照常推送（用户点的是「同步」），把失败原因和推送
/// 结果一起提示出来。`syncing` 只决定失败时那句提示说的是「同步」还是「拉取」。
fn pull_merge_outcome(
    target: &WorkspaceTarget,
    model: Option<&crate::core::prefs::ModelConfig>,
    push: bool,
    syncing: bool,
) -> GitOutcome {
    let before = target.git_head_commit();
    let out = match target.git_pull_merge() {
        Ok(out) => out,
        Err(err) => {
            return GitOutcome::note(Err(if syncing {
                crate::trf!("同步失败：{err}", "Sync failed: {err}")
            } else {
                crate::trf!("拉取失败：{err}", "Pull failed: {err}")
            }))
        }
    };
    let mut parts: Vec<String> = Vec::new();
    // 这次拉取有没有新产生一条合并提交：HEAD 动了、而且新的那条有两个父提交。
    let merge = match (before, target.git_head_commit()) {
        (Some(from), Some(to)) if from != to && target.git_is_merge_commit(&to) => Some((from, to)),
        _ => None,
    };
    let mut written = false;
    if let (Some((from, to)), Some(model)) = (merge.as_ref(), model) {
        let context = merge_message_context(target, from, to);
        match crate::agent::generate_merge_commit_message(model, &context) {
            Ok(message) => match target.git_amend_message(to, &message) {
                Ok(true) => {
                    let subject = message.lines().next().unwrap_or("").to_string();
                    parts.push(crate::trf!(
                        "已合并，并用 AI 写好了合并提交信息：{subject}",
                        "Merged; AI wrote the merge commit message: {subject}"
                    ));
                    written = true;
                }
                Ok(false) => {
                    parts.push(
                        crate::ui::i18n::tr(
                            "已合并；合并提交之后又有变动，保留它原来的提交信息",
                            "Merged; the merge commit moved on, so its original message was kept",
                        )
                        .to_string(),
                    );
                    written = true;
                }
                Err(err) => parts.push(crate::trf!(
                    "已合并，但改写合并提交信息失败：{err}",
                    "Merged, but rewriting the merge commit message failed: {err}"
                )),
            },
            Err(err) => parts.push(crate::trf!(
                "已合并，但 AI 写合并提交信息失败：{err}",
                "Merged, but writing the merge commit message with AI failed: {err}"
            )),
        }
    }
    if !written {
        // 快进到远端提交 / 已是最新，或者合并提交的信息没写成：把 git 自己的
        // 拉取结果也说一声。
        parts.push(pulled_result_text(&out));
    }
    if push {
        match target.git_push() {
            Ok(out) => parts.push(push_result_text(&out)),
            Err(err) => {
                parts.push(crate::trf!("推送失败：{err}", "Push failed: {err}"));
                return GitOutcome {
                    result: Err(parts.join("；")),
                    secret_blocked: None,
                    submitted: None,
                    refresh: true,
                };
            }
        }
    }
    GitOutcome {
        result: Ok(parts.join("；")),
        secret_blocked: None,
        submitted: None,
        refresh: true,
    }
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
    /// Git 面板里当前仓库的 key：仓库相对工作区根的前缀（根目录就是仓库时是空串）。
    pub(crate) fn git_repo_key(&self) -> String {
        self.ws.target().repo_prefix()
    }

    /// 当前仓库（提交框动作作用的那一个）的提交框状态。
    pub(crate) fn active_ui(&self) -> Option<&crate::app::state::RepoUi> {
        let key = self.git_repo_key();
        self.git.repo_ui.get(&key)
    }

    pub(crate) fn active_ui_mut(&mut self) -> Option<&mut crate::app::state::RepoUi> {
        let key = self.git_repo_key();
        self.git.repo_ui.get_mut(&key)
    }

    /// 当前仓库正有一个 Git 动作在后台跑（提交 / 同步 / 拉取 / 推送…）：面板上的
    /// 按钮转圈、挡住重复点击，暂存这类同步动作也先停手（见 [`App::spawn_git_action`]）。
    pub(crate) fn git_busy(&self) -> bool {
        self.active_ui().is_some_and(|ui| ui.busy)
    }

    /// 当前仓库提交信息框里的文字（`cx` 用来读输入框实体）。
    pub(crate) fn repo_message_text(&self, cx: &gpui_kit::App) -> String {
        let key = self.git_repo_key();
        self.git
            .repo_ui
            .get(&key)
            .map(|ui| ui.message.read(cx).value().to_string())
            .unwrap_or_default()
    }

    /// 把某个仓库的提交信息写进它的输入框，并记下是不是 AI 生成的建议。
    ///
    /// 写进来的是别人（模型 / 提交后清空）给的内容，不再算自动填的那一条，所以
    /// 顺手清掉 `message_auto`。
    pub(crate) fn set_repo_message(
        &mut self,
        rel: &str,
        text: String,
        ai: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ui = self.ensure_repo_ui(rel, window, cx);
        ui.message_ai = ai;
        ui.message_auto = None;
        ui.message
            .update(cx, |state, cx| state.set_value(text, window, cx));
    }

    /// 把只有单个文件改动时自动填的那条信息写进提交框。
    ///
    /// 与 [`App::set_repo_message`] 的区别是记下写的是哪一条（`message_auto`），
    /// 下次刷新才知道框里的字还能不能改写 / 收回。
    fn set_auto_commit_message(
        &mut self,
        rel: &str,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ui = self.ensure_repo_ui(rel, window, cx);
        ui.message_ai = false;
        ui.message_auto = Some(text.clone());
        ui.message
            .update(cx, |state, cx| state.set_value(text, window, cx));
    }

    /// 取（必要时创建）某个仓库的提交框状态。新建的提交框是空的：提交信息只在
    /// 用户主动点「AI 生成」时填（`regenerate_commit_message`），或者改动只有
    /// 一个文件时自动填一条 `update <文件名>`（`sync_auto_commit_message`）。
    pub(crate) fn ensure_repo_ui(
        &mut self,
        rel: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> &mut crate::app::state::RepoUi {
        if !self.git.repo_ui.contains_key(rel) {
            let message = cx.new(|cx| gpui_kit::component::input::TextareaState::new(window, cx));
            self.git.repo_ui.insert(
                rel.to_string(),
                crate::app::state::RepoUi {
                    message,
                    message_ai: false,
                    message_auto: None,
                    message_pending: false,
                    busy: false,
                    auto_stage: true,
                    collapsed: None,
                    result: None,
                    secret_blocked: None,
                },
            );
        }
        self.git.repo_ui.get_mut(rel).expect("just inserted")
    }

    /// 刷新之后同步每个仓库的提交框状态：新出现的仓库补一份空的提交框，已经有的
    /// 不动（正在打的字、已生成的信息、折叠与结果都留着），再按改动文件数维护
    /// 那条自动填的 `update <文件名>`。
    pub(crate) fn sync_repo_ui(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rels: Vec<String> = self.git.repos.iter().map(|repo| repo.rel.clone()).collect();
        for rel in rels {
            self.ensure_repo_ui(&rel, window, cx);
        }
        self.sync_auto_commit_message(window, cx);
    }

    /// 按每个仓库的改动文件数维护自动填写的提交信息。
    ///
    /// 只有一个文件改动 → 填 `update <文件名>`；多个文件（或没有改动）→ 不留自动
    /// 填的内容（多文件要说清改了什么，得用户自己写）。只改写还停在自动填那条上的
    /// 输入框：用户自己打过的字、AI 生成的信息都不动。
    fn sync_auto_commit_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 收集要对每个仓库做的事：空（清空）、Some（填入）、不动（None 且不清）。
        enum Action {
            Fill(String),
            Clear,
        }
        let mut actions: Vec<(String, Action)> = Vec::new();
        for repo in &self.git.repos {
            let Some(ui) = self.git.repo_ui.get(&repo.rel) else {
                continue;
            };
            // 正在向模型要提交信息或正有一个 Git 动作在跑：框里的字马上会被那条
            // 换掉 / 正在用它提交，别掺和。
            if ui.message_pending || ui.busy {
                continue;
            }
            let auto = auto_commit_message(&repo.status);
            let current = ui.message.read(&*cx).value().to_string();
            // 框里还是那条自动填的（用户没动过）：空框，或者与记下的那条一模一样。
            let untouched = match &ui.message_auto {
                Some(prev) => current == *prev,
                None => current.trim().is_empty(),
            };
            if !untouched {
                continue;
            }
            match auto {
                Some(text) if current != text => actions.push((repo.rel.clone(), Action::Fill(text))),
                Some(_) => {}
                None if !current.is_empty() => {
                    actions.push((repo.rel.clone(), Action::Clear))
                }
                None => {}
            }
        }
        for (rel, action) in actions {
            match action {
                Action::Fill(text) => self.set_auto_commit_message(&rel, text, window, cx),
                Action::Clear => {
                    if let Some(ui) = self.git.repo_ui.get_mut(&rel) {
                        ui.message_auto = None;
                        ui.message.update(cx, |state, cx| {
                            state.set_value(String::new(), window, cx);
                        });
                    }
                }
            }
        }
        // 用户已经改写过输入框的仓库：清掉自动标记，之后不再去动那条信息。
        for ui in self.git.repo_ui.values_mut() {
            if let Some(prev) = &ui.message_auto {
                let current = ui.message.read(&*cx).value().to_string();
                if current != *prev {
                    ui.message_auto = None;
                }
            }
        }
    }

    /// 把当前仓库切成 `rel` 对应的仓库：之后的提交 / 暂存 / 差异都作用在它上面。
    ///
    /// 仓库列表里每一块都有自己的操作界面，点击其中的动作前先切过来，动作本身
    /// 就不用知道自己在哪个仓库里。
    pub(crate) fn git_focus_repo(&mut self, rel: &str) {
        if self.git_repo_key() == rel {
            return;
        }
        let target = self.ws.target();
        let Some(entry) = target.discover_repos().into_iter().find(|entry| entry.rel == rel) else {
            return;
        };
        target.set_active_repo(Some(entry.path.as_path()));
    }

    /// 记下当前仓库最近一次动作的结果（成功 / 失败）。
    pub(crate) fn set_git_result(&mut self, result: Option<Result<String, String>>) {
        if let Some(ui) = self.active_ui_mut() {
            ui.result = result;
        }
    }

    /// 记下当前仓库那次被敏感信息检查拦下的提交（`push` 是当时的推送标记）。
    pub(crate) fn set_git_secret_blocked(&mut self, push: Option<bool>) {
        let key = self.git_repo_key();
        self.set_repo_secret_blocked(&key, push);
    }

    /// 按仓库记下那次被敏感信息检查拦下的提交（`rel` 决定写到哪个仓库那一块上）。
    pub(crate) fn set_repo_secret_blocked(&mut self, rel: &str, push: Option<bool>) {
        if let Some(ui) = self.git.repo_ui.get_mut(rel) {
            ui.secret_blocked = push;
        }
    }

    /// 清空当前仓库的提交信息输入框。
    pub(crate) fn clear_repo_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key = self.git_repo_key();
        self.set_repo_message(&key, String::new(), false, window, cx);
    }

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

    pub(crate) fn update_ai_patches(&mut self, cx: &mut Context<Self>) {
        let conversation = self.chat.active_conversation.clone();
        let patches =
            patches_from_status_for(&self.ws.target(), &self.git.status, conversation.as_deref());
        // 老版本在查不到对话改动记录时会退回整份仓库的改动列表，那条错误列表跟着对话
        // 存了盘（纯问答的对话也显示「文件变更 65」）：顺手按记录收回这条对话自己的
        // 文件上，改动了就存一次对话。
        if self.prune_unrecorded_patches(conversation.as_deref()) {
            self.mark_chat_dirty(cx);
        }
        if patches.is_empty() {
            return;
        }
        self.refresh_ai_patches(patches);
    }

    /// 把已经存进对话记录的改动列表收回这条对话自己改过的文件上。
    ///
    /// 判据只有一条：[`crate::workspace::conv_branch::changed_files`]（对话影分支与
    /// 检查点的记录）。不在记录里的文件不属于这条对话 —— 它们来自仓库里别的对话或
    /// 者用户手改，只是被退回整份列表的老逻辑错算了进来。一条都不剩的消息连
    /// `applied` / `commit_prompt` 一起清掉：这一轮并没有把改动落到工作区。
    ///
    /// 远程工作区查不到本地记录、没有对话 id 时无从判断，原样留着并返回 `false`。
    pub(crate) fn prune_unrecorded_patches(&mut self, conversation: Option<&str>) -> bool {
        let Some(conv_id) = conversation.filter(|conv| !conv.trim().is_empty()) else {
            return false;
        };
        let target = self.ws.target();
        let Some(root) = target.local_path() else {
            return false;
        };
        // 记录里是工作区相对路径，改动列表里是仓库相对路径：换算到同一个路径空间。
        let allowed: Vec<String> = crate::workspace::conv_branch::changed_files(root, conv_id)
            .iter()
            .filter_map(|rel| target.repo_rel(rel))
            .collect();
        let Some(conv) = self.chat.conversation_mut(conv_id) else {
            return false;
        };
        let mut changed = false;
        for msg in conv.messages.iter_mut() {
            if !retain_recorded_patches(&mut msg.patches, &allowed) {
                continue;
            }
            changed = true;
            if msg.patches.is_empty() {
                msg.applied = false;
                msg.commit_prompt = false;
            }
        }
        changed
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
                            // 这些文件可能已经被自动暂存（prefs.auto_stage_ai）：回滚只改
                            // 磁盘内容，索引里还是 AI 写的那一份，不跟着同步的话面板会一直
                            // 把它们显示成「已暂存」。按恢复后的内容重新暂存一次，索引就
                            // 与工作区一致了（内容回到 HEAD 的文件也会从改动列表里消失）。
                            let restored: Vec<String> = checkpoint
                                .files
                                .iter()
                                .map(|file| file.rel.clone())
                                .collect();
                            crate::workspace::git::stage_workspace_files(root, &restored);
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

    /// 撤销这条对话对一个文件的改动：`rel` 是文件变更列表里那一行（**仓库相对**路径）。
    ///
    /// 与整轮撤销（[`Self::revert_ai_changes`]）的区别：只还原这一个文件 —— 同一轮
    /// 改过的别的文件、别的对话的改动一律不碰。还原途径与「文件预览 → 更改」一致：
    /// 检查点的前镜像 → 对话基线提交 → 最后退回 `git checkout -- <file>`（远程工作区
    /// 没有本地检查点，直接走这一条）。
    pub(crate) fn revert_ai_file(
        &mut self,
        rel: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let conversation_id = self.chat.active_conversation.clone();
        let rel = rel.to_string();
        let target = self.ws.target();
        let ws_rel = target.workspace_rel(&rel);
        let restored = match target.local_path() {
            Some(root) => match conversation_id.as_deref() {
                Some(conv) => {
                    match crate::workspace::conv_branch::restore_file(root, conv, &ws_rel) {
                        Ok(restored) => restored,
                        Err(err) => {
                            self.push_revert_notice(
                                conversation_id.as_deref(),
                                crate::trf!("撤销 {rel} 失败：{err}", "Reverting {rel} failed: {err}"),
                                cx,
                            );
                            return;
                        }
                    }
                }
                None => false,
            },
            None => false,
        };
        if restored {
            if let Some(root) = target.local_path() {
                // 这些文件可能已经被自动暂存（prefs.auto_stage_ai）：还原只改磁盘内容，
                // 索引里还是 AI 写的那一份 —— 按恢复后的内容重新暂存一次，索引就与工作区
                // 一致了（内容回到 HEAD 的文件也会从改动列表里消失）。
                crate::workspace::git::stage_workspace_files(root, std::slice::from_ref(&ws_rel));
            }
        } else if let Err(err) = target.git_checkout_file(&rel) {
            // 没有这条对话的记录（远程工作区、或者这个文件不是它改的）：退回 git checkout。
            self.push_revert_notice(
                conversation_id.as_deref(),
                crate::trf!("撤销 {rel} 失败：{err}", "Reverting {rel} failed: {err}"),
                cx,
            );
            return;
        }
        // 这一行不再是这条对话的改动了：先从列表里摘掉，面板立刻反映，不用等刷新回来。
        if let Some(conv) = conversation_id.as_deref() {
            self.drop_patch_row(conv, &rel);
        }
        self.push_revert_notice(
            conversation_id.as_deref(),
            crate::trf!(
                "已撤销 {rel}：文件恢复到这条对话动手之前的样子（别的文件没有动）。",
                "Reverted {rel}: the file is back to how it was before this conversation (other files were left alone)."
            ),
            cx,
        );
        self.refresh_workspace(window, cx);
    }

    /// 把 `rel` 这一行从这条对话的改动列表里摘掉（逐行撤销之后）。
    ///
    /// 与 [`Self::prune_unrecorded_patches`] 同理：一条都不剩的消息连 `applied` /
    /// `commit_prompt` 一起清掉 —— 这一轮已经没有改动留在工作区了。
    fn drop_patch_row(&mut self, conversation_id: &str, rel: &str) {
        let Some(conv) = self.chat.conversation_mut(conversation_id) else {
            return;
        };
        for msg in conv.messages.iter_mut() {
            let before = msg.patches.len();
            msg.patches.retain(|patch| patch.rel != rel);
            if msg.patches.len() != before && msg.patches.is_empty() {
                msg.applied = false;
                msg.commit_prompt = false;
            }
        }
    }

    /// 把撤销的结果写进对话（没有对话 id 时退回面板提示条，别把结果吞掉）。
    fn push_revert_notice(
        &mut self,
        conversation_id: Option<&str>,
        text: String,
        cx: &mut Context<Self>,
    ) {
        match conversation_id {
            Some(conv) => self.push_ai_notice(conv, text, cx),
            None => {
                self.dev_notice = Some(text);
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
                self.set_git_secret_blocked(None);
                if let Some(conv) = self.active_conversation_mut() {
                    conv.messages.push(AiMessage::ai(format!("✓ {text}")));
                }
                self.set_git_result(Some(Ok(text)));
                self.clear_repo_message(window, cx);
                self.mark_chat_dirty(cx);
                self.refresh_workspace(window, cx);
            }
            Err(err) => {
                if let Some(conv) = self.active_conversation_mut() {
                    conv.messages.push(AiMessage::ai(crate::trf!("提交失败：{err}", "Commit failed: {err}")));
                }
                self.mark_chat_dirty(cx);
                self.dev_notice = Some(err.clone());
                self.set_git_secret_blocked(if crate::workspace::git::is_secret_block(&err) {
                    Some(push)
                } else {
                    None
                });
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
        self.git_menu_open = None;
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
        // 提交 / 同步在后台跑的时候不要动索引：那套动作自己会暂存并提交，这里再
        // 插一脚只会把两边的暂存结果搅在一起。
        if self.git_busy() {
            return;
        }
        if let Some(ui) = self.active_ui_mut() {
            ui.auto_stage = false;
        }
        if staged {
            self.git_unstage(path, window, cx);
        } else {
            self.git_stage(path, window, cx);
        }
    }

    pub(crate) fn git_stage(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.ws.target();
        // 提交 / 同步在后台跑的时候不要动索引（见 [`App::git_toggle_file`]）。
        if self.git_busy() {
            return;
        }
        if let Some(ui) = self.active_ui_mut() {
            ui.auto_stage = false;
        }
        match target.git_stage(&[path.to_string()]) {
            Ok(()) => {
                self.git.selected = Some((path.to_string(), true));
                self.set_git_result(None);
                self.set_git_secret_blocked(None);
                self.refresh_git(window, cx);
            }
            Err(err) => {
                self.set_git_result(Some(Err(err)));
                cx.notify();
            }
        }
    }

    pub(crate) fn git_unstage(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.ws.target();
        if self.git_busy() {
            return;
        }
        if let Some(ui) = self.active_ui_mut() {
            ui.auto_stage = false;
        }
        match target.git_unstage(&[path.to_string()]) {
            Ok(()) => {
                self.git.selected = Some((path.to_string(), false));
                self.set_git_result(None);
                self.set_git_secret_blocked(None);
                self.refresh_git(window, cx);
            }
            Err(err) => {
                self.set_git_result(Some(Err(err)));
                cx.notify();
            }
        }
    }

    pub(crate) fn git_stage_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.ws.target();
        if self.git_busy() {
            return;
        }
        if let Some(ui) = self.active_ui_mut() {
            ui.auto_stage = false;
        }
        match target.git_stage_all() {
            Ok(()) => {
                self.set_git_result(None);
                self.set_git_secret_blocked(None);
                self.refresh_git(window, cx);
            }
            Err(err) => {
                self.set_git_result(Some(Err(err)));
                cx.notify();
            }
        }
    }

    pub(crate) fn git_unstage_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.ws.target();
        if self.git_busy() {
            return;
        }
        if let Some(ui) = self.active_ui_mut() {
            ui.auto_stage = false;
        }
        match target.git_unstage_all() {
            Ok(()) => {
                self.set_git_result(None);
                self.set_git_secret_blocked(None);
                self.refresh_git(window, cx);
            }
            Err(err) => {
                self.set_git_result(Some(Err(err)));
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
        if self.git_busy() {
            return;
        }
        match target.git_ignore(path) {
            Ok(outcome) => {
                self.set_git_secret_blocked(None);
                self.set_git_result(Some(Ok(ignore_result_message(path, &outcome))));
                self.refresh_git(window, cx);
            }
            Err(err) => {
                self.set_git_result(Some(Err(err)));
                cx.notify();
            }
        }
    }

    /// 在后台线程上跑一次 Git 面板动作（提交 / 同步 / 拉取 / 推送…）。
    ///
    /// 动作期间该仓库的 [`RepoUi::busy`] 为真：面板把按钮换成转圈图标并挡住重复
    /// 点击，[`App::spinner_running`] 也跟着保持窗口重绘 —— 转圈图标的角度取自时钟，
    /// 不重绘就转不起来。动作本身（推送 / 拉取要走网络，提交要扫一遍敏感信息，合并
    /// 提交还要调模型）放在后台线程，UI 线程只把结果写回面板：同步跑会把窗口整个
    /// 卡住，图标也就没机会画出来。
    ///
    /// 这个仓库已经在跑动作时不重复发起，返回 `false`。期间换了工作区：结果属于旧
    /// 工作区，不写到当前面板上（切工作区时提交框状态整份清掉了）。
    fn spawn_git_action<W>(
        &mut self,
        rel: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
        work: W,
    ) -> bool
    where
        W: FnOnce(WorkspaceTarget) -> GitOutcome + Send + 'static,
    {
        {
            let ui = self.ensure_repo_ui(rel, window, cx);
            if ui.busy {
                return false;
            }
            ui.busy = true;
        }
        // 上一条结果提示说的是旧状态，动作还没回来之前先收掉。
        self.set_repo_result(rel, None);
        cx.notify();
        let target = self.ws.target();
        let target_for_apply = target.clone();
        let rel_for_apply = rel.to_string();
        cx.spawn_in(window, async move |this, cx| {
            let outcome = cx.background_spawn(async move { work(target) }).await;
            let _ = this.update_in(cx, move |this, window, cx| {
                if this.ws.target() != target_for_apply {
                    return;
                }
                this.apply_git_outcome(&rel_for_apply, outcome, window, cx);
            });
        })
        .detach();
        true
    }

    /// 后台动作跑完后的收尾：清掉忙碌、把结果写回该仓库那一块并（必要时）重新取
    /// 一次 Git 快照。
    fn apply_git_outcome(
        &mut self,
        rel: &str,
        outcome: GitOutcome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ui) = self.git.repo_ui.get_mut(rel) {
            ui.busy = false;
        }
        self.set_repo_secret_blocked(rel, outcome.secret_blocked);
        self.set_repo_result(rel, Some(outcome.result));
        if let Some(sent) = outcome.submitted {
            // 提交完了：下一轮又能走「改代码 → 点提交」那条路。
            if let Some(ui) = self.git.repo_ui.get_mut(rel) {
                ui.auto_stage = true;
            }
            // 提交框只在还停在那条提交信息上时才清空：提交在路上（推送可能好几秒）
            // 时用户已经在打下一个提交的信息了，不能把人打的字抹掉。
            let current = self
                .git
                .repo_ui
                .get(rel)
                .map(|ui| ui.message.read(&*cx).value().to_string())
                .unwrap_or_default();
            if current == sent {
                self.set_repo_message(rel, String::new(), false, window, cx);
            }
        }
        if outcome.refresh {
            self.refresh_git(window, cx);
        }
        cx.notify();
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
        let rel = self.git_repo_key();
        let message = self.repo_message_text(cx);
        let auto_stage = self.active_ui().map(|ui| ui.auto_stage).unwrap_or(true);
        // 提交结果（成功 / 失败 / 被敏感信息检查拦下）那一条就是更改列表顶部那段，
        // 右侧面板的「Git」页签停在差异视图时先退回列表，否则结果看不见。
        self.git.dock_diff = false;
        let prefs = self.prefs.clone();
        self.spawn_git_action(&rel, window, cx, move |target| {
            commit_outcome(&target, &message, &prefs, push, check_secrets, auto_stage)
        });
    }

    /// 「拉取（变基）」：`git pull --rebase`，在后台跑（走网络，可能好几秒）。
    pub(crate) fn git_pull(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rel = self.git_repo_key();
        self.spawn_git_action(&rel, window, cx, |target| match target.git_pull_rebase() {
            Ok(out) => GitOutcome {
                result: Ok(pulled_result_text(&out)),
                secret_blocked: None,
                submitted: None,
                refresh: true,
            },
            Err(err) => GitOutcome::note(Err(crate::trf!(
                "拉取失败：{err}",
                "Pull failed: {err}"
            ))),
        });
    }

    /// 「拉取（合并）」：`git pull --no-rebase`，与 [`App::git_pull`]（变基）相对。
    /// 真的产生了合并提交时，用 AI 给它写上「标题 + 正文」（[`pull_merge_outcome`]）。
    pub(crate) fn git_pull_merge(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rel = self.git_repo_key();
        let model = self.commit_message_model();
        self.spawn_git_action(&rel, window, cx, move |target| {
            pull_merge_outcome(&target, model.as_ref(), false, false)
        });
    }

    /// 「同步」：先按设置拉取（「推送前变基」开 = 变基，关 = 合并），再推送。
    /// 拉取失败就不再推送，把 git 的错误原样提示出来。
    ///
    /// 合并模式产生了合并提交时，提交信息由 AI 写好才推送
    /// （[`pull_merge_outcome`]）：推上去之后提交就在远端了，再改就得强推。
    pub(crate) fn git_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rel = self.git_repo_key();
        if self.prefs.pull_rebase {
            self.spawn_git_action(&rel, window, cx, |target| rebase_sync_outcome(&target));
            return;
        }
        let model = self.commit_message_model();
        self.spawn_git_action(&rel, window, cx, move |target| {
            pull_merge_outcome(&target, model.as_ref(), true, true)
        });
    }

    /// 「推送」：在后台跑（走网络）。
    pub(crate) fn git_push(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rel = self.git_repo_key();
        self.spawn_git_action(&rel, window, cx, |target| match target.git_push() {
            Ok(out) => GitOutcome {
                result: Ok(push_result_text(&out)),
                secret_blocked: None,
                submitted: None,
                refresh: true,
            },
            Err(err) => GitOutcome::note(Err(crate::trf!(
                "推送失败：{err}",
                "Push failed: {err}"
            ))),
        });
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
        self.git_menu_open = None;
        cx.notify();
    }

    /// 某个仓库那一块提交框右侧的「▼」下拉（拉取 / 推送 / 常用 / 三个开关）：
    /// 开 / 关，展开时收起其它下拉菜单（同一时间只开一个仓库的菜单）。
    pub(crate) fn toggle_git_menu(&mut self, rel: &str, cx: &mut Context<Self>) {
        // 这个仓库正有动作在跑：菜单里的每一项都是 Git 动作，开了也只能点不动，
        // 干脆不让展开（按钮那时是转圈图标）。
        if self.git.repo_ui.get(rel).is_some_and(|ui| ui.busy) {
            return;
        }
        self.git_menu_open = if self.git_menu_open.as_deref() == Some(rel) {
            None
        } else {
            Some(rel.to_string())
        };
        self.more_menu_open = false;
        self.chat_more_menu_open = false;
        self.project_menu = None;
        self.branch_menu_open = false;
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

    /// 「AI 生成」提交信息用的模型：当前对话选的模型 → 项目模型 → 全局当前模型，
    /// 三者都调不通（缺 key / 没填模型名）时返回 `None`。
    pub(crate) fn commit_message_model(&self) -> Option<crate::core::prefs::ModelConfig> {
        let from_chat = self
            .chat
            .active_conversation
            .as_deref()
            .and_then(|conv| self.model_config_for_conversation(conv));
        from_chat.or_else(|| {
            let config = self.prefs.active_model_config()?.clone();
            super::models::model_ready(&config).then_some(config)
        })
    }

    /// 记下某个仓库最近一次动作的结果（成功 / 失败）—— 按仓库写，不用先切当前仓库。
    pub(crate) fn set_repo_result(&mut self, rel: &str, result: Option<Result<String, String>>) {
        if let Some(ui) = self.git.repo_ui.get_mut(rel) {
            ui.result = result;
        }
    }

    /// 给当前仓库生成一条提交信息（「AI 生成」/「重新生成」按钮）：走真实模型调用，
    /// 是面板里唯一会向模型要提交信息的地方（自动填的那条 `update <文件名>` 见
    /// [`auto_commit_message`]，不联网）。
    ///
    /// 请求在后台线程跑（组装改动摘要要逐个文件 `git diff`，模型调用本身也是几秒），
    /// 期间该仓库的 `message_pending` 为真，面板把按钮显示成「生成中…」并挡住重复
    /// 点击；回来时只在用户还没自己改过输入框（或正在等这条建议）时才写进去。
    pub(crate) fn regenerate_commit_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rel = self.git_repo_key();
        if self
            .git
            .repo_ui
            .get(&rel)
            .is_some_and(|ui| ui.message_pending || ui.busy)
        {
            return;
        }
        let status = self
            .git
            .repos
            .iter()
            .find(|repo| repo.rel == rel)
            .map(|repo| repo.status.clone())
            .unwrap_or_else(|| self.git.status.clone());
        if status.changed_count() == 0 {
            return;
        }
        let Some(config) = self.commit_message_model() else {
            self.set_repo_result(
                &rel,
                Some(Err(crate::ui::i18n::tr(
                    "没有可用的模型：请先在「模型」里配置并启用一个模型",
                    "No model available — configure and enable one in Models first",
                )
                .to_string())),
            );
            cx.notify();
            return;
        };
        let target = self.ws.target();
        {
            let ui = self.ensure_repo_ui(&rel, window, cx);
            ui.message_pending = true;
        }
        self.set_repo_result(&rel, None);
        cx.notify();
        let rel_for_apply = rel.clone();
        let target_for_apply = target.clone();
        cx.spawn_in(window, async move |this, cx| {
            let generated = cx
                .background_spawn(async move {
                    let context = commit_message_context(&target, &status);
                    crate::agent::generate_commit_message(&config, &context)
                })
                .await;
            let _ = this.update_in(cx, move |this, window, cx| {
                // 请求在路上时换了工作区：这条建议属于旧工作区，丢掉（新工作区的
                // 提交框可能是同一个 key，不能写进去）。
                if this.ws.target() != target_for_apply {
                    return;
                }
                if let Some(ui) = this.git.repo_ui.get_mut(&rel_for_apply) {
                    ui.message_pending = false;
                }
                match generated {
                    Ok(message) => {
                        this.set_repo_message(&rel_for_apply, message, true, window, cx);
                    }
                    Err(err) => {
                        this.set_repo_result(
                            &rel_for_apply,
                            Some(Err(crate::trf!(
                                "生成提交信息失败：{err}",
                                "Generating the commit message failed: {err}"
                            ))),
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}
