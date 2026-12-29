//! Unified workspace target: a local directory or a remote Linux directory
//! reached over SSH.
//!
//! Remote working directories are first-class projects in the workspace model:
//! every file / tree / git / terminal operation goes through [`WorkspaceTarget`]
//! so a remote directory is opened and managed like a local project.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::workspace::git::{self, DiffStats, GitCommit, GitStatus};
use crate::core::prefs::{HostConfig, Prefs};
use crate::remote::ssh;
use crate::workspace::{self, hidden_or_ignored, FileText, TreeScan, TreeNode};

const MAX_TEXT_BYTES: usize = 1024 * 1024;

/// Remote repository selected in the Git panel. Keyed by host + workspace dir so
/// switching projects never carries a stale choice over.
static REMOTE_ACTIVE_REPO: Mutex<Option<RemoteRepoSelection>> = Mutex::new(None);

/// Cached repository discovery for the remote workspace. The Git panel asks for
/// the list on every frame, so SSH is only hit when the cache is cold.
static REMOTE_REPO_CACHE: Mutex<Option<RemoteRepoCache>> = Mutex::new(None);

struct RemoteRepoSelection {
    host_name: String,
    dir: String,
    /// Repository path relative to the workspace dir (`""` = the dir itself).
    rel: String,
}

struct RemoteRepoCache {
    host_name: String,
    dir: String,
    rels: Vec<String>,
    error: Option<String>,
}

/// A remote working directory: a host connection plus a directory on that host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteTarget {
    /// Saved host name (unique key into `prefs.hosts`).
    pub host_name: String,
    /// Resolved connection config (host / port / user / auth / key path).
    pub host: HostConfig,
    /// Working directory on the remote host.
    pub dir: String,
    /// Password for password auth. Kept in memory only, never persisted.
    pub password: Option<String>,
}

impl RemoteTarget {
    /// 远程项目的项目 key：`ssh://<host_name>/<dir>`（`dir` 的前导 `/` 只留一个，
    /// `~/…` 目录原样保留）。
    pub fn project_key(&self) -> String {
        format!("ssh://{}/{}", self.host_name, self.dir.trim_start_matches('/'))
    }

    fn pw(&self) -> Option<&str> {
        self.password.as_deref()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum WorkspaceTarget {
    Local(PathBuf),
    Remote(RemoteTarget),
}

impl WorkspaceTarget {
    pub fn local(path: impl Into<PathBuf>) -> Self {
        WorkspaceTarget::Local(path.into())
    }

    pub fn is_remote(&self) -> bool {
        matches!(self, WorkspaceTarget::Remote(_))
    }

    pub fn remote(&self) -> Option<&RemoteTarget> {
        match self {
            WorkspaceTarget::Remote(r) => Some(r),
            WorkspaceTarget::Local(_) => None,
        }
    }

    /// Local path when this target is local; `None` for remote targets.
    pub fn local_path(&self) -> Option<&Path> {
        match self {
            WorkspaceTarget::Local(p) => Some(p),
            WorkspaceTarget::Remote(_) => None,
        }
    }

    /// Local path for a local target; the remote dir as a path for display.
    pub fn root_path(&self) -> PathBuf {
        match self {
            WorkspaceTarget::Local(p) => p.clone(),
            WorkspaceTarget::Remote(r) => PathBuf::from(&r.dir),
        }
    }

    /// Human-readable root used in system prompts / notices.
    pub fn display_root(&self) -> String {
        match self {
            WorkspaceTarget::Local(p) => p.display().to_string(),
            WorkspaceTarget::Remote(r) => format!("{}:{}", r.host.endpoint(), r.dir),
        }
    }

    /// Stable project key. Local projects use the canonical path; remote
    /// projects use `ssh://<host_name>/<dir>`.
    pub fn project_key(&self) -> String {
        match self {
            WorkspaceTarget::Local(p) => crate::chat::canonical_key(p),
            WorkspaceTarget::Remote(r) => r.project_key(),
        }
    }

    // ---- filesystem -----------------------------------------------------

    pub fn scan_tree(
        &self,
        expanded: &HashSet<String>,
        statuses: &HashMap<String, char>,
    ) -> Result<TreeScan, String> {
        match self {
            WorkspaceTarget::Local(root) => Ok(workspace::scan_tree(root, expanded, statuses)),
            WorkspaceTarget::Remote(r) => remote_scan_tree(r, expanded, statuses),
        }
    }

    pub fn read_text_file(&self, rel: &str) -> Result<FileText, String> {
        match self {
            WorkspaceTarget::Local(root) => workspace::read_text_file(root, rel),
            WorkspaceTarget::Remote(r) => remote_read_text_file(r, rel),
        }
    }

    pub fn write_text_file(&self, rel: &str, content: &str) -> Result<(), String> {
        match self {
            WorkspaceTarget::Local(root) => workspace::write_text_file(root, rel, content),
            WorkspaceTarget::Remote(r) => {
                ssh::write_remote_file(&r.host, r.pw(), &r.dir, rel, content)
            }
        }
    }

    pub fn list_files(&self, max: usize) -> Result<Vec<String>, String> {
        match self {
            WorkspaceTarget::Local(root) => Ok(workspace::list_files(root, max)),
            WorkspaceTarget::Remote(r) => {
                let mut out = Vec::new();
                for entry in remote_entries(r)? {
                    if out.len() >= max {
                        break;
                    }
                    if !entry.is_dir && !hidden_or_ignored(&entry.name) {
                        out.push(entry.path);
                    }
                }
                Ok(out)
            }
        }
    }

    pub fn title(&self) -> String {
        match self {
            WorkspaceTarget::Local(root) => workspace::workspace_title(root),
            WorkspaceTarget::Remote(r) => remote_title(r),
        }
    }

    /// Title that costs no SSH round-trip. The real remote title reads
    /// `app.json` over SSH; that call belongs on a background thread, so the UI
    /// thread uses the directory name until the snapshot arrives.
    pub fn quick_title(&self) -> String {
        match self {
            WorkspaceTarget::Local(root) => workspace::workspace_title(root),
            WorkspaceTarget::Remote(r) => remote_dir_title(r),
        }
    }

    pub fn first_openable_file(&self) -> Option<String> {
        match self {
            WorkspaceTarget::Local(root) => workspace::first_openable_file(root),
            WorkspaceTarget::Remote(r) => remote_first_openable_file(r),
        }
    }

    /// Run a shell command in the workspace root (terminal panel).
    pub fn run_shell(&self, command: &str) -> String {
        match self {
            WorkspaceTarget::Local(root) => run_local_shell(root, command),
            WorkspaceTarget::Remote(r) => {
                ssh::exec(&r.host, r.pw(), &r.dir, command).output
            }
        }
    }

    // ---- git ------------------------------------------------------------

    pub fn git_status(&self) -> GitStatus {
        match self {
            WorkspaceTarget::Local(root) => git::status(root),
            WorkspaceTarget::Remote(r) => remote_git_status(r),
        }
    }

    /// Status of one explicit repository ([`git::RepoEntry`]) — the Git panel's
    /// repository list shows every repository with its own changes, so each one
    /// is asked directly instead of going through the remembered selection.
    pub fn repo_status(&self, entry: &git::RepoEntry) -> GitStatus {
        match self {
            WorkspaceTarget::Local(_) => git::status_at(&entry.path),
            WorkspaceTarget::Remote(r) => remote_git_status_at(r, &entry.rel),
        }
    }

    /// Every repository under the workspace root with its own status, in
    /// discovery order. A single-repository workspace reuses `status` so no
    /// extra git process is spawned for it.
    pub fn repo_statuses(&self, status: &GitStatus) -> Vec<(git::RepoEntry, GitStatus)> {
        let repos = self.discover_repos();
        if repos.len() <= 1 {
            return repos.into_iter().map(|entry| (entry, status.clone())).collect();
        }
        repos
            .into_iter()
            .map(|entry| {
                let status = self.repo_status(&entry);
                (entry, status)
            })
            .collect()
    }

    pub fn git_log(&self, limit: usize) -> Vec<GitCommit> {
        match self {
            WorkspaceTarget::Local(root) => git::log(root, limit),
            WorkspaceTarget::Remote(r) => remote_git_log(r, limit),
        }
    }

    pub fn git_diff(&self, rel: &str, staged: bool) -> Result<String, String> {
        match self {
            WorkspaceTarget::Local(root) => git::diff(root, rel, staged),
            WorkspaceTarget::Remote(r) => remote_git_diff(r, rel, staged),
        }
    }

    pub fn git_remote_summary(&self) -> Option<String> {
        match self {
            WorkspaceTarget::Local(root) => git::remote_summary(root),
            WorkspaceTarget::Remote(r) => remote_git_remote_summary(r),
        }
    }

    pub fn git_stage(&self, paths: &[String]) -> Result<(), String> {
        match self {
            WorkspaceTarget::Local(root) => git::stage(root, paths),
            WorkspaceTarget::Remote(r) => remote_git_stage(r, paths),
        }
    }

    pub fn git_unstage(&self, paths: &[String]) -> Result<(), String> {
        match self {
            WorkspaceTarget::Local(root) => git::unstage(root, paths),
            WorkspaceTarget::Remote(r) => remote_git_unstage(r, paths),
        }
    }

    /// 把 `files`（**工作区相对**路径）`git add` 进各自仓库的暂存区，返回真的暂存了
    /// 几个文件。本地 / 远程同一套语义：多仓库工作区按路径前缀分组，仓库外的路径跳过
    /// （见 [`git::stage_workspace_files`]、[`git::repo_rel_files`]）。
    ///
    /// 本应用自己改过的文件（AI 写文件、编辑器保存）就是走这里自动进暂存区的 ——
    /// 于是 Git 面板里它们落在「暂存的更改」里，点提交就行。
    pub fn stage_workspace_files(&self, files: &[String]) -> usize {
        if files.is_empty() {
            return 0;
        }
        match self {
            WorkspaceTarget::Local(root) => git::stage_workspace_files(root, files),
            WorkspaceTarget::Remote(r) => remote_stage_workspace_files(r, files),
        }
    }

    pub fn git_stage_all(&self) -> Result<(), String> {
        match self {
            WorkspaceTarget::Local(root) => git::stage_all(root),
            WorkspaceTarget::Remote(r) => remote_git_run(r, &["add", "-A"]).map(|_| ()),
        }
    }

    pub fn git_unstage_all(&self) -> Result<(), String> {
        match self {
            WorkspaceTarget::Local(root) => git::unstage_all(root),
            WorkspaceTarget::Remote(r) => {
                if remote_git_has_head(r) {
                    remote_git_run(r, &["reset", "-q", "HEAD"]).map(|_| ())
                } else {
                    remote_git_run(r, &["rm", "-q", "-r", "--cached", "--ignore-unmatch", "."])
                        .map(|_| ())
                }
            }
        }
    }

    /// Append a path to the repository's `.gitignore` (and untrack it when it
    /// was already in the index) so it stops being committed.
    pub fn git_ignore(&self, rel: &str) -> Result<git::IgnoreOutcome, String> {
        match self {
            WorkspaceTarget::Local(root) => git::ignore(root, rel),
            WorkspaceTarget::Remote(r) => remote_git_ignore(r, rel),
        }
    }

    pub fn git_commit_and_push(
        &self,
        message: &str,
        prefs: &Prefs,
        also_push: bool,
        check_secrets: bool,
    ) -> Result<String, String> {
        match self {
            WorkspaceTarget::Local(root) => {
                git::commit_and_push(root, message, prefs, also_push, check_secrets)
            }
            WorkspaceTarget::Remote(r) => {
                remote_git_commit_and_push(r, message, prefs, also_push, check_secrets)
            }
        }
    }

    pub fn git_push(&self) -> Result<String, String> {
        match self {
            WorkspaceTarget::Local(root) => git::push(root),
            WorkspaceTarget::Remote(r) => remote_git_run_fallback(r, &["push"], true),
        }
    }

    pub fn git_pull_rebase(&self) -> Result<String, String> {
        match self {
            WorkspaceTarget::Local(root) => git::pull_rebase(root),
            WorkspaceTarget::Remote(r) => remote_git_run_fallback(r, &["pull", "--rebase"], false),
        }
    }

    /// `git pull --no-rebase`：关掉「推送前变基」时「同步」/「拉取（合并）」用它。
    pub fn git_pull_merge(&self) -> Result<String, String> {
        match self {
            WorkspaceTarget::Local(root) => git::pull_merge(root),
            WorkspaceTarget::Remote(r) => {
                remote_git_run_fallback(r, &["pull", "--no-rebase"], false)
            }
        }
    }

    /// 当前 HEAD 的完整哈希；还没有提交时返回 `None`。
    ///
    /// 拉取前记下、拉取后比对，就知道这次拉取有没有新产生一条合并提交
    /// （[`WorkspaceTarget::git_is_merge_commit`]）。
    pub fn git_head_commit(&self) -> Option<String> {
        match self {
            WorkspaceTarget::Local(root) => git::head_commit(root),
            WorkspaceTarget::Remote(r) => remote_git_run(r, &["rev-parse", "--verify", "HEAD"])
                .ok()
                .map(|out| out.trim().to_string())
                .filter(|hash| !hash.is_empty()),
        }
    }

    /// `rev` 这条提交是不是合并提交（父提交不止一个）。
    pub fn git_is_merge_commit(&self, rev: &str) -> bool {
        match self {
            WorkspaceTarget::Local(root) => git::is_merge_commit(root, rev),
            WorkspaceTarget::Remote(r) => {
                remote_git_run(r, &["rev-list", "--parents", "-n", "1", rev])
                    .map(|out| out.split_whitespace().count() > 2)
                    .unwrap_or(false)
            }
        }
    }

    /// `from..to` 之间带进来的提交标题（合并提交信息送给模型的素材）。
    pub fn git_subjects_between(&self, from: &str, to: &str) -> Vec<String> {
        match self {
            WorkspaceTarget::Local(root) => git::subjects_between(root, from, to),
            WorkspaceTarget::Remote(r) => {
                let range = format!("{from}..{to}");
                remote_git_run(r, &["log", "--no-merges", "--format=%s", &range])
                    .map(|out| {
                        out.lines()
                            .map(str::trim)
                            .filter(|line| !line.is_empty())
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default()
            }
        }
    }

    /// `from` 到 `to` 的逐文件增删行数（合并带进来的改动文件）。
    pub fn git_numstat_between(&self, from: &str, to: &str) -> HashMap<String, DiffStats> {
        match self {
            WorkspaceTarget::Local(root) => git::numstat_between(root, from, to),
            WorkspaceTarget::Remote(r) => remote_git_run(r, &["diff", "--numstat", from, to])
                .map(|text| git::parse_numstat(&text))
                .unwrap_or_default(),
        }
    }

    /// `from` 到 `to` 的差异文本（合并时 `from` = 合并前的 HEAD）。
    pub fn git_diff_between(&self, from: &str, to: &str) -> Result<String, String> {
        match self {
            WorkspaceTarget::Local(root) => git::diff_between(root, from, to),
            WorkspaceTarget::Remote(r) => remote_git_run(r, &["diff", from, to]),
        }
    }

    /// 改写 `rev` 这条提交的提交信息（合并提交用 AI 写好的「标题 + 正文」）。
    /// `rev` 已不是当前 HEAD 时返回 `Ok(false)`：只改刚生成的那条合并提交。
    pub fn git_amend_message(&self, rev: &str, message: &str) -> Result<bool, String> {
        match self {
            WorkspaceTarget::Local(root) => git::amend_message(root, rev, message),
            WorkspaceTarget::Remote(r) => {
                let message = message.trim();
                if message.is_empty() {
                    return Err(crate::ui::i18n::tr(
                        "请填写提交信息",
                        "Please enter a commit message",
                    )
                    .into());
                }
                if self.git_head_commit().as_deref() != Some(rev) {
                    return Ok(false);
                }
                remote_git_run(r, &["commit", "--amend", "-m", message])?;
                Ok(true)
            }
        }
    }

    /// 本地分支名（当前分支排最前），给状态栏的分支下拉菜单列出来。读不到就是空
    /// 列表 —— 菜单里只有「新建分支」提示条。
    pub fn git_branches(&self) -> Vec<String> {
        match self {
            WorkspaceTarget::Local(root) => git::list_branches(root),
            WorkspaceTarget::Remote(r) => remote_git_run(r, &["branch", "--format=%(refname:short)"])
                .map(|out| {
                    out.lines()
                        .map(|line| line.trim().to_string())
                        .filter(|name| !name.is_empty())
                        .collect()
                })
                .unwrap_or_default(),
        }
    }

    /// 切换分支（`git checkout <name>`）：工作区有冲突时 git 会拒绝，错误原样返回。
    pub fn git_switch_branch(&self, name: &str) -> Result<String, String> {
        match self {
            WorkspaceTarget::Local(root) => git::switch_branch(root, name),
            WorkspaceTarget::Remote(r) => remote_git_run(r, &["checkout", name]),
        }
    }

    pub fn git_checkout_all(&self) -> Result<String, String> {
        match self {
            WorkspaceTarget::Local(root) => git::checkout_all(root),
            WorkspaceTarget::Remote(r) => remote_git_run(r, &["checkout", "--", "."]),
        }
    }

    /// 撤销单个文件的改动（`rel` 是**仓库相对**路径，就是改动列表里那一行）：
    /// 工作区与索引里的这个文件一起回到 `HEAD`。空仓库退回 `git checkout -- <path>`。
    pub fn git_checkout_file(&self, rel: &str) -> Result<String, String> {
        match self {
            WorkspaceTarget::Local(root) => git::checkout_file(root, rel),
            WorkspaceTarget::Remote(r) => {
                if remote_git_has_head(r) {
                    remote_git_run(r, &["checkout", "HEAD", "--", rel])
                } else {
                    remote_git_run(r, &["checkout", "--", rel])
                }
            }
        }
    }

    /// 当前仓库相对工作区根的前缀（`aiapp-client` 这样的子目录名）：工作区根本身
    /// 就是仓库时是空串。
    ///
    /// Git 面板 / 状态 / 差异里的路径都是**仓库相对**的，而工作区的树、打开过的
    /// 文件、检查点记的都是**工作区相对**的，两边靠这段前缀换算。
    pub fn repo_prefix(&self) -> String {
        match self {
            WorkspaceTarget::Local(root) => git::resolve_repo(root)
                .strip_prefix(root)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default(),
            WorkspaceTarget::Remote(r) => resolve_remote_repo_rel(r),
        }
    }

    /// 仓库相对路径 → 工作区相对路径（读文件、开编辑器、比对检查点用）。
    pub fn workspace_rel(&self, repo_rel: &str) -> String {
        join_rel(&self.repo_prefix(), repo_rel)
    }

    /// 工作区相对路径 → 当前仓库里的仓库相对路径（查 Git 状态 / 差异用）。不在
    /// 这个仓库下的路径返回 `None`：它不会出现在当前仓库的改动列表里。
    pub fn repo_rel(&self, workspace_rel: &str) -> Option<String> {
        strip_rel(&self.repo_prefix(), workspace_rel)
    }

    /// Git status keyed by workspace-relative paths, so the explorer tree also
    /// highlights files that live in a sub-folder repository (the Git panel and
    /// its commands keep using repository-relative paths).
    pub fn tree_status_map(&self, status: &GitStatus) -> HashMap<String, char> {
        let base = status.status_map();
        let prefix = self.repo_prefix();
        if prefix.is_empty() {
            return base;
        }
        base.into_iter()
            .map(|(path, letter)| (join_rel(&prefix, &path), letter))
            .collect()
    }

    /// Repositories under the workspace root (used by the Git panel selector).
    pub fn discover_repos(&self) -> Vec<git::RepoEntry> {
        match self {
            WorkspaceTarget::Local(root) => git::discover_repos(root),
            WorkspaceTarget::Remote(r) => remote_repo_entries(r),
        }
    }

    /// Error from the last remote repository discovery (`None` when it worked or
    /// the target is local).
    pub fn discover_repos_error(&self) -> Option<String> {
        match self {
            WorkspaceTarget::Local(_) => None,
            WorkspaceTarget::Remote(r) => cached_remote_repos(r).and_then(|(_, error)| error),
        }
    }

    /// Drop the cached remote repository list and scan the host again.
    pub fn refresh_remote_repos(&self) {
        if let WorkspaceTarget::Remote(r) = self {
            let _ = refresh_remote_repos(r);
        }
    }

    /// Remember the repository the Git panel works on (`None` = auto).
    pub fn set_active_repo(&self, repo: Option<&Path>) {
        match self {
            WorkspaceTarget::Local(_) => git::set_active_repo(repo),
            WorkspaceTarget::Remote(r) => {
                let root = r.dir.trim_end_matches('/');
                let rel = repo.map(|repo| {
                    let repo = repo.to_string_lossy();
                    let repo = repo.trim_end_matches('/');
                    if repo == root {
                        String::new()
                    } else {
                        repo.strip_prefix(&format!("{root}/"))
                            .unwrap_or("")
                            .to_string()
                    }
                });
                if let Some(rel) = &rel {
                    // Only remember repositories that really exist, otherwise
                    // fall back to auto selection.
                    if let Some((rels, None)) = cached_remote_repos(r) {
                        if !rels.iter().any(|known| known == rel) {
                            return;
                        }
                    }
                }
                if let Ok(mut guard) = REMOTE_ACTIVE_REPO.lock() {
                    *guard = rel.map(|rel| RemoteRepoSelection {
                        host_name: r.host_name.clone(),
                        dir: r.dir.clone(),
                        rel,
                    });
                }
            }
        }
    }

    /// Directory git commands resolve to for the Git panel label.
    pub fn resolve_repo(&self) -> PathBuf {
        match self {
            WorkspaceTarget::Local(root) => git::resolve_repo(root),
            WorkspaceTarget::Remote(r) => {
                PathBuf::from(join_remote_dir(&r.dir, &resolve_remote_repo_rel(r)))
            }
        }
    }
}

// -------------------------------------------------------------------------
// Remote filesystem helpers
// -------------------------------------------------------------------------

fn remote_entries(r: &RemoteTarget) -> Result<Vec<ssh::RemoteEntry>, String> {
    ssh::list_remote_dir(&r.host, r.pw(), &r.dir)
}

// ---- remote repositories ------------------------------------------------

fn remote_dir_name(dir: &str) -> String {
    dir.trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("workspace")
        .to_string()
}

/// Join a remote directory and a relative path (empty rel = the dir itself).
pub(crate) fn join_remote_dir(dir: &str, rel: &str) -> String {
    if rel.is_empty() {
        return dir.to_string();
    }
    let base = dir.trim_end_matches('/');
    if base.is_empty() {
        rel.to_string()
    } else {
        format!("{base}/{rel}")
    }
}

/// 把仓库前缀和相对路径接起来（`/` 分隔）：空前缀、空路径都不多打一个斜杠。
fn join_rel(prefix: &str, rel: &str) -> String {
    let rel = rel.trim_start_matches("./");
    if prefix.is_empty() {
        rel.to_string()
    } else if rel.is_empty() {
        prefix.to_string()
    } else {
        format!("{prefix}/{rel}")
    }
}

/// [`join_rel`] 的反向：剥掉仓库前缀得到仓库相对路径。前缀为空时原样返回；
/// 路径不在这个仓库下（`other/src/a.rs`）或是仓库目录本身时返回 `None`，免得
/// 把别的仓库的路径当成当前仓库的文件。
fn strip_rel(prefix: &str, rel: &str) -> Option<String> {
    let rel = rel.trim_start_matches("./");
    if prefix.is_empty() {
        return Some(rel.to_string());
    }
    let rest = rel.strip_prefix(prefix)?.strip_prefix('/')?;
    (!rest.is_empty()).then(|| rest.to_string())
}

fn cached_remote_repos(r: &RemoteTarget) -> Option<(Vec<String>, Option<String>)> {
    let guard = REMOTE_REPO_CACHE.lock().ok()?;
    let cache = guard.as_ref()?;
    if cache.host_name == r.host_name && cache.dir == r.dir {
        Some((cache.rels.clone(), cache.error.clone()))
    } else {
        None
    }
}

/// Repositories of a remote workspace as paths relative to the workspace dir
/// (`""` = the dir itself), discovered once per target and then cached.
fn remote_repo_rels(r: &RemoteTarget) -> Result<Vec<String>, String> {
    if let Some((rels, error)) = cached_remote_repos(r) {
        return match error {
            Some(err) => Err(err),
            None => Ok(rels),
        };
    }
    refresh_remote_repos(r)
}

fn refresh_remote_repos(r: &RemoteTarget) -> Result<Vec<String>, String> {
    let result = ssh::list_remote_repos(&r.host, r.pw(), &r.dir);
    let (rels, error) = match &result {
        Ok(rels) => (rels.clone(), None),
        Err(err) => (Vec::new(), Some(err.clone())),
    };
    if let Ok(mut guard) = REMOTE_REPO_CACHE.lock() {
        *guard = Some(RemoteRepoCache {
            host_name: r.host_name.clone(),
            dir: r.dir.clone(),
            rels,
            error,
        });
    }
    result
}

fn remote_active_rel(r: &RemoteTarget) -> Option<String> {
    let guard = REMOTE_ACTIVE_REPO.lock().ok()?;
    let selection = guard.as_ref()?;
    if selection.host_name == r.host_name && selection.dir == r.dir {
        Some(selection.rel.clone())
    } else {
        None
    }
}

/// Repository (relative to the workspace dir) remote git commands run against.
fn resolve_remote_repo_rel(r: &RemoteTarget) -> String {
    if let Some(rel) = remote_active_rel(r) {
        return rel;
    }
    match remote_repo_rels(r) {
        // Discovery reports a root repository as "" and lists shallow repos
        // first, so the first entry matches what local `git::resolve_repo` picks.
        Ok(rels) => rels.into_iter().next().unwrap_or_default(),
        Err(_) => String::new(),
    }
}

fn remote_repo_entries(r: &RemoteTarget) -> Vec<git::RepoEntry> {
    let rels = remote_repo_rels(r).unwrap_or_default();
    rels.into_iter()
        .map(|rel| {
            let path = join_remote_dir(&r.dir, &rel);
            let name = if rel.is_empty() {
                remote_dir_name(&r.dir)
            } else {
                rel.rsplit('/').next().unwrap_or(&rel).to_string()
            };
            git::RepoEntry {
                name,
                rel,
                path: PathBuf::from(path),
            }
        })
        .collect()
}

fn remote_scan_tree(
    r: &RemoteTarget,
    expanded: &HashSet<String>,
    statuses: &HashMap<String, char>,
) -> Result<TreeScan, String> {
    let subdirs = visible_expanded_dirs(expanded);
    let listing = ssh::list_remote_tree_dirs(&r.host, r.pw(), &r.dir, &subdirs)?;
    Ok(build_remote_tree(
        &listing.entries,
        expanded,
        statuses,
        listing.truncated,
    ))
}

/// 这次要请远端列哪些目录：`expanded` 里祖先都展开着的目录（工作区相对路径）。
///
/// 祖先没展开的目录在树里看不见，不必白跑一趟 `find`；根目录由命令自己带上。
fn visible_expanded_dirs(expanded: &HashSet<String>) -> Vec<String> {
    let mut dirs: Vec<String> = expanded
        .iter()
        .map(|rel| rel.trim_matches('/'))
        .filter(|rel| {
            !rel.is_empty()
                && !rel.split('/').any(|seg| seg.is_empty() || seg == "." || seg == "..")
                && ancestors_expanded(rel, expanded)
        })
        .map(str::to_string)
        .collect();
    dirs.sort();
    dirs
}

/// `rel` 的每一级父目录都在 `expanded` 里（`rel` 自己有 `/` 才算有父目录）。
fn ancestors_expanded(rel: &str, expanded: &HashSet<String>) -> bool {
    let mut end = 0;
    while let Some(offset) = rel[end..].find('/') {
        end += offset;
        if !expanded.contains(&rel[..end]) {
            return false;
        }
        end += 1;
    }
    true
}

/// 把远端列回来的条目排成树行。
///
/// 条目是「根目录 + 各展开目录各一层」的平铺结果，直接铺开会让所有展开目录的子项
/// 都堆到树底。这里照本地 `scan_dir` 的口径重排：同一层目录在前、各自按名字（忽略
/// 大小写）排，再把展开目录的子项接在它后面。
///
/// 条目一律照收：隐藏项、`.git`、`node_modules` 都要显示，与本地文件树同一份口径。
fn build_remote_tree(
    entries: &[ssh::RemoteEntry],
    expanded: &HashSet<String>,
    statuses: &HashMap<String, char>,
    listing_truncated: bool,
) -> TreeScan {
    let mut children: HashMap<&str, Vec<&ssh::RemoteEntry>> = HashMap::new();
    for entry in entries {
        let parent = entry.path.rsplit_once('/').map_or("", |(parent, _)| parent);
        children.entry(parent).or_default().push(entry);
    }
    for siblings in children.values_mut() {
        siblings.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
    }
    let mut out = Vec::new();
    let mut truncated = listing_truncated;
    emit_remote_children(
        "",
        0,
        &children,
        expanded,
        statuses,
        &mut out,
        &mut truncated,
    );
    TreeScan {
        nodes: out,
        truncated,
    }
}

/// 深度优先铺开 `parent` 下的子项；只有展开的目录才会带上它的子项。行数到
/// [`workspace::TREE_ENTRY_LIMIT`] 就停下并把 `truncated` 标上。
fn emit_remote_children(
    parent: &str,
    depth: usize,
    children: &HashMap<&str, Vec<&ssh::RemoteEntry>>,
    expanded: &HashSet<String>,
    statuses: &HashMap<String, char>,
    out: &mut Vec<TreeNode>,
    truncated: &mut bool,
) {
    let Some(siblings) = children.get(parent) else {
        return;
    };
    for entry in siblings {
        if out.len() >= workspace::TREE_ENTRY_LIMIT {
            *truncated = true;
            return;
        }
        let status = if entry.is_dir {
            None
        } else {
            statuses.get(&entry.path).copied()
        };
        out.push(TreeNode {
            rel: entry.path.clone(),
            name: entry.name.clone(),
            is_dir: entry.is_dir,
            depth,
            status,
        });
        if entry.is_dir && expanded.contains(&entry.path) {
            emit_remote_children(
                &entry.path,
                depth + 1,
                children,
                expanded,
                statuses,
                out,
                truncated,
            );
        }
    }
}

fn remote_read_text_file(r: &RemoteTarget, rel: &str) -> Result<FileText, String> {
    if rel.split('/').any(|p| p == "..") {
        return Err(crate::ui::i18n::tr(
            "拒绝访问工作区之外的路径",
            "Access denied: path outside the workspace",
        )
        .into());
    }
    let content = ssh::read_remote_file(&r.host, r.pw(), &r.dir, rel)?;
    if content.len() > MAX_TEXT_BYTES {
        return Err(crate::trf!(
            "{rel} 超过 1 MB，暂不支持在编辑器中打开",
            "{rel} exceeds 1 MB and cannot be opened in the editor yet"
        ));
    }
    if content.as_bytes().iter().take(4096).any(|b| *b == 0) {
        return Err(crate::trf!(
            "{rel} 看起来是二进制文件",
            "{rel} looks like a binary file"
        ));
    }
    Ok(FileText {
        rel: rel.to_string(),
        content,
        truncated: false,
    })
}

fn remote_title(r: &RemoteTarget) -> String {
    if let Ok(text) = ssh::read_remote_file(&r.host, r.pw(), &r.dir, "app.json") {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
            if let Some(name) = value.get("name").and_then(|v| v.as_str()) {
                if !name.trim().is_empty() {
                    return name.trim().to_string();
                }
            }
            if let Some(name) = value
                .get("displayName")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
            {
                return name.trim().to_string();
            }
        }
    }
    r.dir.trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("workspace")
        .to_string()
}

/// Directory-name fallback for a remote target (no SSH call).
fn remote_dir_title(r: &RemoteTarget) -> String {
    r.dir.trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("workspace")
        .to_string()
}

fn remote_first_openable_file(r: &RemoteTarget) -> Option<String> {
    let probe = "for f in index.html README.md src/app.js app.json; do [ -f \"$f\" ] && echo \"$f\" && break; done";
    if let Ok(out) = ssh::exec_stdout(&r.host, r.pw(), &r.dir, probe) {
        let line = out.lines().next().unwrap_or("").trim();
        if !line.is_empty() {
            return Some(line.to_string());
        }
    }
    remote_entries(r)
        .unwrap_or_default()
        .into_iter()
        .find(|e| !e.is_dir && !hidden_or_ignored(&e.name))
        .map(|e| e.path)
}

fn run_local_shell(root: &Path, command: &str) -> String {
    #[cfg(target_os = "windows")]
    let output = crate::core::process::command("cmd")
        .arg("/C")
        .arg(command)
        .current_dir(root)
        .output();
    #[cfg(not(target_os = "windows"))]
    let output = crate::core::process::command("sh")
        .arg("-c")
        .arg(command)
        .current_dir(root)
        .output();
    match output {
        Ok(output) => {
            let mut text = String::from_utf8_lossy(&output.stdout).to_string();
            let stderr = String::from_utf8_lossy(&output.stderr);
            if !stderr.trim().is_empty() {
                if !text.is_empty() && !text.ends_with('\n') {
                    text.push('\n');
                }
                text.push_str(stderr.trim_end());
            }
            text
        }
        Err(err) => crate::trf!("无法执行命令：{err}", "Unable to run command: {err}"),
    }
}

// -------------------------------------------------------------------------
// Remote git helpers (run `git` over SSH, reusing the local parsers)
// -------------------------------------------------------------------------

fn remote_git_run(r: &RemoteTarget, args: &[&str]) -> Result<String, String> {
    remote_git_run_at(r, &resolve_remote_repo_rel(r), args)
}

/// [`remote_git_run`] 加上「没有上游」的兜底，规则与本地 [`git::run_with_upstream_fallback`] 一致。
fn remote_git_run_fallback(
    r: &RemoteTarget,
    args: &[&str],
    set_upstream: bool,
) -> Result<String, String> {
    let mut exec = |args: &[&str]| remote_git_run(r, args);
    git::run_with_upstream_fallback(&mut exec, args, set_upstream)
}

/// [`remote_git_run`] inside one explicit repository (`rel` relative to the
/// workspace dir; "" = the dir itself), used by the repository list.
fn remote_git_run_at(r: &RemoteTarget, rel: &str, args: &[&str]) -> Result<String, String> {
    let mut parts: Vec<String> = vec![
        "git".to_string(),
        // Keep non-ASCII paths verbatim (see the local `run_git_raw`).
        "-c".to_string(),
        "core.quotepath=false".to_string(),
    ];
    if !rel.is_empty() {
        // Run inside the selected repository of the workspace dir.
        parts.push("-C".to_string());
        parts.push(ssh::shell_quote(rel));
    }
    parts.extend(args.iter().map(|a| ssh::shell_quote(a)));
    ssh::exec_stdout(&r.host, r.pw(), &r.dir, &parts.join(" "))
}

fn remote_git_has_head(r: &RemoteTarget) -> bool {
    remote_git_run(r, &["rev-parse", "--verify", "HEAD"]).is_ok()
}

fn remote_git_status(r: &RemoteTarget) -> GitStatus {
    // Same rule as the local workspace: no repository under the folder means a
    // clear message, not git's raw "not a git repository" error.
    if let Ok(rels) = remote_repo_rels(r) {
        if rels.is_empty() {
            return GitStatus {
                error: Some(
                    crate::ui::i18n::tr(
                        "当前工作区没有找到 Git 仓库（每个子文件夹可以是一个仓库）",
                        "No Git repository found in this workspace (each sub folder may be its own repository)",
                    )
                    .to_string(),
                ),
                ..Default::default()
            };
        }
    }
    remote_git_status_at(r, &resolve_remote_repo_rel(r))
}

/// Status of one explicit remote repository (mirror of the local [`git::status_at`]).
fn remote_git_status_at(r: &RemoteTarget, rel: &str) -> GitStatus {
    match remote_git_run_at(r, rel, &["status", "--porcelain=v1", "-b"]) {
        Ok(text) => git::parse_status_output(&text),
        Err(err) => GitStatus {
            error: Some(err),
            ..Default::default()
        },
    }
}

fn remote_git_log(r: &RemoteTarget, limit: usize) -> Vec<GitCommit> {
    let limit_arg = format!("-n{limit}");
    let args = [
        "log",
        &limit_arg,
        "--pretty=format:%h%x1f%an%x1f%ar%x1f%s",
    ];
    let Ok(text) = remote_git_run(r, &args) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| {
            let mut parts = line.split('\x1f');
            let hash = parts.next()?.to_string();
            let author = parts.next()?.to_string();
            let time = parts.next()?.to_string();
            let subject = parts.next().unwrap_or("").to_string();
            Some(GitCommit {
                hash,
                author,
                time,
                subject,
            })
        })
        .collect()
}

fn remote_git_diff(r: &RemoteTarget, rel: &str, staged: bool) -> Result<String, String> {
    let mut args: Vec<&str> = vec!["diff", "--no-color", "--no-ext-diff"];
    if staged {
        args.push("--cached");
    }
    args.push("--");
    args.push(rel);
    let text = remote_git_run(r, &args)?;
    if text.trim().is_empty() && !staged {
        // Untracked file: git diff has no output, synthesize an all-added hunk.
        // `rel` is relative to the repository, not to the workspace dir.
        let path = join_remote_dir(&resolve_remote_repo_rel(r), rel);
        if let Ok(content) = ssh::read_remote_file(&r.host, r.pw(), &r.dir, &path) {
            let lines: Vec<&str> = content.lines().collect();
            let mut out = format!("@@ -0,0 +1,{} @@\n", lines.len().max(1));
            for line in lines {
                out.push('+');
                out.push_str(line);
                out.push('\n');
            }
            return Ok(out);
        }
    }
    Ok(text)
}

fn remote_git_remote_summary(r: &RemoteTarget) -> Option<String> {
    let text = remote_git_run(r, &["remote", "-v"]).ok()?;
    let line = text.lines().next()?;
    let mut parts = line.split_whitespace();
    let name = parts.next()?;
    let url = parts.next()?;
    Some(format!("{name} · {}", git::pretty_url(url)))
}

fn remote_git_stage(r: &RemoteTarget, paths: &[String]) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }
    let mut args: Vec<&str> = vec!["add", "--"];
    args.extend(paths.iter().map(|s| s.as_str()));
    remote_git_run(r, &args).map(|_| ())
}

/// [`WorkspaceTarget::stage_workspace_files`] 的远程一半：按仓库分组（分组规则与
/// 本地共用 [`git::repo_rel_files`]），每个仓库一次 `git -C <rel> add -- <文件…>`。
/// 整批被拒绝时（多半是其中某个文件在 `.gitignore` 里）退回逐个暂存。
fn remote_stage_workspace_files(r: &RemoteTarget, files: &[String]) -> usize {
    let mut staged = 0;
    for entry in remote_repo_entries(r) {
        let rels = git::repo_rel_files(&entry.rel, files);
        if rels.is_empty() {
            continue;
        }
        let mut args: Vec<&str> = vec!["add", "--"];
        args.extend(rels.iter().map(|s| s.as_str()));
        match remote_git_run_at(r, &entry.rel, &args) {
            Ok(_) => staged += rels.len(),
            Err(_) => {
                for rel in &rels {
                    if remote_git_run_at(r, &entry.rel, &["add", "--", rel]).is_ok() {
                        staged += 1;
                    }
                }
            }
        }
    }
    staged
}

fn remote_git_unstage(r: &RemoteTarget, paths: &[String]) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }
    if remote_git_has_head(r) {
        let mut args: Vec<&str> = vec!["reset", "-q", "HEAD", "--"];
        args.extend(paths.iter().map(|s| s.as_str()));
        remote_git_run(r, &args).map(|_| ())
    } else {
        let mut args: Vec<&str> = vec!["rm", "-q", "--cached", "--ignore-unmatch", "--"];
        args.extend(paths.iter().map(|s| s.as_str()));
        remote_git_run(r, &args).map(|_| ())
    }
}

fn remote_git_ignore(r: &RemoteTarget, rel: &str) -> Result<git::IgnoreOutcome, String> {
    let rel = rel.trim().trim_start_matches("./").trim_start_matches('/');
    if rel.is_empty() {
        return Err(crate::ui::i18n::tr(
            "无法忽略空路径",
            "Cannot ignore an empty path",
        )
        .into());
    }
    let repo_rel = resolve_remote_repo_rel(r);
    let repo_dir = join_remote_dir(&r.dir, &repo_rel);
    let gitignore_rel = if repo_rel.is_empty() {
        ".gitignore".to_string()
    } else {
        format!("{repo_rel}/.gitignore")
    };
    let entry = git::gitignore_pattern(rel);
    // Missing `.gitignore` is the normal case for a fresh repository; the
    // `if` keeps the exit status at 0 so only real SSH failures lose content.
    let existing = ssh::exec_stdout(
        &r.host,
        r.pw(),
        &repo_dir,
        "if [ -f .gitignore ]; then cat .gitignore; fi",
    )
    .unwrap_or_default();
    let added_entry = match git::append_gitignore_entry(&existing, &entry) {
        Some(next) => {
            ssh::write_remote_file(&r.host, r.pw(), &r.dir, &gitignore_rel, &next)?;
            true
        }
        None => false,
    };
    let mut untracked = false;
    let mut removed_from_repo = false;
    if remote_git_run(r, &["ls-files", "--", rel]).is_ok_and(|text| !text.trim().is_empty()) {
        remote_git_run(
            r,
            &["rm", "-q", "--cached", "-r", "-f", "--ignore-unmatch", "--", rel],
        )?;
        untracked = true;
        removed_from_repo = remote_git_run(
            r,
            &["ls-tree", "-r", "--name-only", "HEAD", "--", rel],
        )
        .is_ok_and(|text| !text.trim().is_empty());
    }
    Ok(git::IgnoreOutcome {
        entry,
        added_entry,
        untracked,
        removed_from_repo,
    })
}

fn remote_git_commit_and_push(
    r: &RemoteTarget,
    message: &str,
    prefs: &Prefs,
    also_push: bool,
    check_secrets: bool,
) -> Result<String, String> {
    let message = message.trim();
    if message.is_empty() {
        return Err(crate::ui::i18n::tr("请填写提交信息", "Please enter a commit message").into());
    }
    if check_secrets && prefs.check_secrets {
        let staged = remote_git_run(r, &["diff", "--cached", "--no-color", "--no-ext-diff"])
            .unwrap_or_default();
        let findings = git::secret_findings(&staged);
        if !findings.is_empty() {
            return Err(git::secret_block_message(&findings));
        }
    }
    let name_arg = format!("user.name={}", prefs.git_author_name);
    let email_arg = format!("user.email={}", prefs.git_author_email);
    remote_git_run(
        r,
        &[
            "-c",
            &name_arg,
            "-c",
            &email_arg,
            "commit",
            "-m",
            message,
        ],
    )?;
    let hash = remote_git_run(r, &["rev-parse", "--short", "HEAD"]).unwrap_or_default();
    if !also_push {
        return Ok(crate::trf!("已提交 {hash}", "Committed {hash}"));
    }
    if prefs.pull_rebase {
        remote_git_run_fallback(r, &["pull", "--rebase"], false).map_err(|e| {
            crate::trf!(
                "已提交 {hash}，但拉取变基失败：{e}",
                "Committed {hash}, but pull --rebase failed: {e}"
            )
        })?;
    }
    remote_git_run_fallback(r, &["push"], true).map_err(|e| {
        crate::trf!(
            "已提交 {hash}，但推送失败：{e}",
            "Committed {hash}, but push failed: {e}"
        )
    })?;
    Ok(crate::trf!(
        "已提交 {hash} 并推送到远端",
        "Committed {hash} and pushed to remote"
    ))
}

/// Diff stats helper re-exported for callers that parse a diff text.
pub fn diff_stats(text: &str) -> DiffStats {
    git::diff_stats(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::prefs::HostConfig;

    fn host(name: &str) -> HostConfig {
        HostConfig {
            name: name.to_string(),
            host: "10.0.0.2".to_string(),
            port: 22,
            user: "dev".to_string(),
            remote_dir: "~/projects/app".to_string(),
            ..HostConfig::default()
        }
    }

    #[test]
    fn local_and_remote_targets_have_distinct_project_keys() {
        let local = WorkspaceTarget::local("/tmp/demo");
        assert!(!local.is_remote());
        assert!(local.local_path().is_some());
        assert!(local.remote().is_none());
        assert!(local.project_key().starts_with('/'));

        let remote = WorkspaceTarget::Remote(RemoteTarget {
            host_name: "dev-box".to_string(),
            host: host("dev-box"),
            dir: "/home/dev/app".to_string(),
            password: None,
        });
        assert!(remote.is_remote());
        assert!(remote.local_path().is_none());
        assert!(remote.remote().is_some());
        assert_eq!(remote.project_key(), "ssh://dev-box/home/dev/app");
        assert_eq!(remote.display_root(), "dev@10.0.0.2:/home/dev/app");
    }

    #[test]
    fn remote_project_key_trims_leading_slash_in_dir() {
        let remote = WorkspaceTarget::Remote(RemoteTarget {
            host_name: "box".to_string(),
            host: host("box"),
            dir: "~/app".to_string(),
            password: None,
        });
        assert_eq!(remote.project_key(), "ssh://box/~/app");
    }

    #[test]
    fn remote_workspace_discovers_and_selects_multiple_repositories() {
        let remote = RemoteTarget {
            host_name: "box".to_string(),
            host: host("box"),
            dir: "/srv/app".to_string(),
            password: None,
        };
        // Seed the cache so the test never opens an SSH connection.
        *REMOTE_REPO_CACHE.lock().unwrap() = Some(RemoteRepoCache {
            host_name: "box".to_string(),
            dir: "/srv/app".to_string(),
            rels: vec!["alpha".to_string(), "beta/gamma".to_string()],
            error: None,
        });
        *REMOTE_ACTIVE_REPO.lock().unwrap() = Some(RemoteRepoSelection {
            host_name: "box".to_string(),
            dir: "/srv/app".to_string(),
            rel: "beta/gamma".to_string(),
        });
        let target = WorkspaceTarget::Remote(remote);

        let repos = target.discover_repos();
        assert_eq!(
            repos.iter().map(|r| r.rel.as_str()).collect::<Vec<_>>(),
            vec!["alpha", "beta/gamma"]
        );
        assert_eq!(repos[1].name, "gamma");
        assert_eq!(repos[1].path, PathBuf::from("/srv/app/beta/gamma"));
        assert_eq!(target.resolve_repo(), PathBuf::from("/srv/app/beta/gamma"));

        // Explorer tree paths are workspace-relative, so the repo prefix shows up.
        let mut status = GitStatus::default();
        status.unstaged.push(crate::workspace::git::GitFile {
            path: "src/main.rs".to_string(),
            status: 'M',
        });
        let map = target.tree_status_map(&status);
        assert_eq!(map.get("beta/gamma/src/main.rs"), Some(&'M'));

        // Picking another chip retargets every remote git command.
        target.set_active_repo(Some(Path::new("/srv/app/alpha")));
        assert_eq!(target.resolve_repo(), PathBuf::from("/srv/app/alpha"));
        // Unknown folders are ignored instead of breaking the panel.
        target.set_active_repo(Some(Path::new("/srv/app/nope")));
        assert_eq!(target.resolve_repo(), PathBuf::from("/srv/app/alpha"));

        target.set_active_repo(None);
        *REMOTE_REPO_CACHE.lock().unwrap() = None;
    }

    #[test]
    fn tree_status_map_prefixes_local_sub_repository_paths() {
        let base = std::env::temp_dir().join(format!("aiapp-tree-status-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("alpha/.git")).unwrap();
        std::fs::create_dir_all(base.join("beta/.git")).unwrap();
        let target = WorkspaceTarget::local(&base);
        let mut status = GitStatus::default();
        status.staged.push(crate::workspace::git::GitFile {
            path: "src/main.rs".to_string(),
            status: 'A',
        });
        // Auto selection picks the first repository ("alpha").
        let map = target.tree_status_map(&status);
        assert_eq!(map.get("alpha/src/main.rs"), Some(&'A'));
        assert!(!map.contains_key("src/main.rs"));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn repo_prefix_converts_between_repo_and_workspace_paths() {
        let base = std::env::temp_dir().join(format!("aiapp-repo-prefix-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join("alpha/.git")).unwrap();
        std::fs::create_dir_all(base.join("beta/.git")).unwrap();
        let target = WorkspaceTarget::local(&base);
        assert_eq!(target.repo_prefix(), "alpha");

        // 变更列表里的仓库相对路径 → 读文件用的工作区相对路径。
        assert_eq!(target.workspace_rel("src/main.rs"), "alpha/src/main.rs");
        // 反过来：对话 / 检查点记的工作区相对路径 → 仓库相对路径。
        assert_eq!(
            target.repo_rel("alpha/src/main.rs").as_deref(),
            Some("src/main.rs")
        );
        // 记录里带 `./` 前缀也认。
        assert_eq!(
            target.repo_rel("./alpha/src/main.rs").as_deref(),
            Some("src/main.rs")
        );
        // 别的仓库、以及仓库目录本身都不是这个仓库里的文件。
        assert_eq!(target.repo_rel("beta/src/main.rs"), None);
        assert_eq!(target.repo_rel("alpha"), None);

        // 工作区根就是仓库：前缀为空，两边路径一样。
        let single = WorkspaceTarget::local(&base.join("alpha"));
        assert_eq!(single.repo_prefix(), "");
        assert_eq!(single.workspace_rel("src/main.rs"), "src/main.rs");
        assert_eq!(
            single.repo_rel("src/main.rs").as_deref(),
            Some("src/main.rs")
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn repo_statuses_lists_each_repository_with_its_own_changes() {
        let base = std::env::temp_dir().join(format!("aiapp-repo-statuses-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let alpha = base.join("alpha");
        let beta = base.join("beta");
        std::fs::create_dir_all(&alpha).unwrap();
        std::fs::create_dir_all(&beta).unwrap();
        let init = |repo: &std::path::Path, file: &str, dirty: bool| -> bool {
            let run = |args: &[&str]| {
                std::process::Command::new("git")
                    .arg("-C")
                    .arg(repo)
                    .args(args)
                    .output()
            };
            if run(&["init", "-q"]).is_err() {
                return false;
            }
            let _ = run(&["config", "user.email", "t@example.com"]);
            let _ = run(&["config", "user.name", "t"]);
            std::fs::write(repo.join(file), "v1\n").unwrap();
            let _ = run(&["add", "-A"]);
            let _ = run(&["commit", "-q", "-m", "init"]);
            if dirty {
                std::fs::write(repo.join(file), "v2\n").unwrap();
            }
            true
        };
        if !init(&alpha, "a.txt", true) || !init(&beta, "b.txt", false) {
            // 没有 git 的环境：不把测试判失败。
            let _ = std::fs::remove_dir_all(&base);
            return;
        }
        crate::workspace::git::set_active_repo(None);

        // 仓库列表里的每个仓库带着自己的状态：alpha 有 1 个改动，beta 干净。
        let target = WorkspaceTarget::local(&base);
        let status = target.git_status();
        let repos = target.repo_statuses(&status);
        let rels: Vec<&str> = repos.iter().map(|(entry, _)| entry.rel.as_str()).collect();
        assert_eq!(rels, vec!["alpha", "beta"]);
        assert_eq!(repos[0].1.changed_count(), 1);
        assert_eq!(repos[1].1.changed_count(), 0);

        crate::workspace::git::set_active_repo(None);
        let _ = std::fs::remove_dir_all(&base);
    }

    fn remote_entry(path: &str, is_dir: bool) -> ssh::RemoteEntry {
        ssh::RemoteEntry {
            name: path.rsplit('/').next().unwrap_or(path).to_string(),
            path: path.to_string(),
            is_dir,
            depth: path.matches('/').count(),
        }
    }

    #[test]
    fn remote_tree_keeps_expanded_children_under_their_parent() {
        // 远端 `find` 回来的是「浅的在前」的平铺列表：所有第 0 层在前，然后第 1 层。
        // 铺开成树时子项必须紧跟在父目录后面，不能全堆到树底。
        let entries = vec![
            remote_entry("docs", true),
            remote_entry("src", true),
            remote_entry("README.md", false),
            remote_entry("docs/guide.md", false),
            remote_entry("src/app.js", false),
            remote_entry("src/lib", true),
            remote_entry("src/lib/util.js", false),
        ];
        let expanded: HashSet<String> = ["docs", "src", "src/lib"]
            .into_iter()
            .map(str::to_string)
            .collect();
        let tree = build_remote_tree(&entries, &expanded, &HashMap::new(), false);
        let rels: Vec<&str> = tree.nodes.iter().map(|n| n.rel.as_str()).collect();
        assert_eq!(
            rels,
            vec![
                "docs",
                "docs/guide.md",
                "src",
                "src/lib",
                "src/lib/util.js",
                "src/app.js",
                "README.md",
            ]
        );
        // 行深度跟着树层级走，而不是远端给的斜杠数。
        let depths: Vec<usize> = tree.nodes.iter().map(|n| n.depth).collect();
        assert_eq!(depths, vec![0, 1, 0, 1, 2, 1, 0]);
        assert!(!tree.truncated);
    }

    #[test]
    fn remote_tree_shows_hidden_and_ignored_entries_like_the_local_tree() {
        let entries = vec![
            remote_entry(".env", false),
            remote_entry(".git", true),
            remote_entry(".git/HEAD", false),
            remote_entry("build", true),
            remote_entry("node_modules", true),
            remote_entry("node_modules/index.js", false),
            remote_entry("src", true),
            remote_entry("src/app.js", false),
        ];
        // 一个都不筛：隐藏项、.git、node_modules 都显示，跟本地文件树同一份口径。
        let collapsed = build_remote_tree(&entries, &HashSet::new(), &HashMap::new(), false);
        let rels: Vec<&str> = collapsed.nodes.iter().map(|n| n.rel.as_str()).collect();
        // 未展开的目录不带子项（远端也不会去列它们的子项）。
        assert_eq!(
            rels,
            vec![".git", "build", "node_modules", "src", ".env"]
        );

        let expanded: HashSet<String> = ["src", "node_modules", ".git"]
            .into_iter()
            .map(str::to_string)
            .collect();
        let open = build_remote_tree(&entries, &expanded, &HashMap::new(), true);
        let rels: Vec<&str> = open.nodes.iter().map(|n| n.rel.as_str()).collect();
        assert_eq!(
            rels,
            vec![
                ".git",
                ".git/HEAD",
                "build",
                "node_modules",
                "node_modules/index.js",
                "src",
                "src/app.js",
                ".env",
            ]
        );
        // 远端列举自己截断过：标记要透传给界面。
        assert!(open.truncated);
    }

    #[test]
    fn visible_expanded_dirs_keeps_only_reachable_directories() {
        let expanded: HashSet<String> = ["src", "src/lib", "docs/deep/nested", "nope/../x", ""]
            .into_iter()
            .map(str::to_string)
            .collect();
        // src/lib 的父目录 src 展开着 → 要列；docs/deep/nested 的上级没展开、看不见
        // → 不白跑；空串 / 带 `..` 的脏数据直接丢掉。
        assert_eq!(
            visible_expanded_dirs(&expanded),
            vec!["src".to_string(), "src/lib".to_string()]
        );
        assert!(visible_expanded_dirs(&HashSet::new()).is_empty());
    }
}
