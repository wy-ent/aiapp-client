//! 对话级影子分支（B）：把**一个对话**的改动单独记成一条 git 分支，最后你决定
//! 导出补丁、接受提交，还是丢弃。
//!
//! 与 worktree 方案的区别：**不切换工作区**。所有对话仍然改同一份文件，这条分支
//! 只是把「这个对话碰过的那些文件」的当前内容，叠在对话开始时的基线（base）上，
//! 单独记一份。于是：
//!
//! * 成本只有一次 `add` 这几个文件，不需要为每个对话复制整个工作区 / `target/`
//! * 不需要合并冲突：补丁是「这个对话的文件列表」相对基线的差异，接受就是把这
//!   几个文件提交到当前分支，丢弃就是把它们 checkout 回基线
//! * 放弃「物理隔离」——两个对话同时改**同一个文件**时仍然会互相覆盖。那部分由
//!   [`super::fs_guard`] 和 [`super::project_gate`] 的路径锁 / 租约负责；本条分支
//!   负责的是「这一整个对话的成果能不能单独取出来」
//!
//! 只在本地 git 仓库生效（项目根目录本身带 `.git`）。远程工作区、非 git 项目
//! 一律跳过，返回值是 `Ok(None)` —— 对话照常进行。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use super::checkpoint::root_key;
use crate::core::prefs::config_dir;

/// 分支名前缀：`aiapp/conv-<对话 id 后 8 位>`。
pub const BRANCH_PREFIX: &str = "aiapp/conv-";

/// 一条对话分支的对外信息。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchInfo {
    /// 对话 id。
    pub conv: String,
    /// 完整的分支名（`refs/heads/aiapp/conv-xxxx`）。
    pub branch: String,
    /// 基线提交：对话开始时 `HEAD` 指向的那个提交。
    pub base: String,
    /// 这个对话改过的文件（工作区相对路径）。
    pub files: Vec<String>,
    /// 分支当前指向的提交（还没记过就是空）。
    pub tip: String,
}

impl BranchInfo {
    /// 界面上显示的一行说明。
    pub fn summary(&self) -> String {
        crate::trf!(
            "{branch} · {files} 个文件（相对基线 {base}）",
            "{branch} · {files} file(s) (base {base})",
            branch = self.branch,
            files = self.files.len(),
            base = &self.base[..self.base.len().min(7)]
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Record {
    branch: String,
    base: String,
    #[serde(default)]
    files: Vec<String>,
    #[serde(default)]
    tip: String,
    #[serde(default)]
    updated_at: u64,
}

#[derive(Serialize, Deserialize, Default)]
struct Store {
    #[serde(default)]
    convs: HashMap<String, Record>,
}

// ---------------------------------------------------------------------------
// 对外接口
// ---------------------------------------------------------------------------

/// 纯函数：会话 id → 分支短名（`aiapp/conv-<后 8 位>`）。
fn branch_name_of(conv: &str) -> String {
    branch_name(conv)
}

/// 对话第一次在某个项目里干活时调用：把此刻的 `HEAD` 记成这条对话的**基线**。
///
/// 基线必须趁早记 —— 一旦对话跑完几轮、中间又有人提交，事后就再也说不清
/// 「这条对话是从哪里开始的」。
pub fn ensure(root: &Path, conv: &str) {
    if conv.trim().is_empty() || !is_git_root(root) {
        return;
    }
    let path = store_path(root);
    let mut store = read_store(&path);
    if store.convs.contains_key(conv) {
        return;
    }
    let Some(base) = head_sha(root) else {
        return; // 空仓库：等它有了第一个提交再说
    };
    store.convs.insert(
        conv.to_string(),
        Record {
            branch: branch_name_of(conv),
            base,
            files: Vec::new(),
            tip: String::new(),
            updated_at: crate::chat::now_ms(),
        },
    );
    let _ = write_store(&path, &store);
}

/// 登记之前 [`ensure`] 留下来的对话，以及它这一轮写过的文件。
///
/// 一次写盘登记整批文件（逐个登记会让每个文件都触发一次 git 调用与一次写盘）。
pub fn note_files(root: &Path, conv: &str, rels: &[String]) {
    if rels.is_empty() || conv.trim().is_empty() || !is_git_root(root) {
        return;
    }
    ensure(root, conv);
    let path = store_path(root);
    let mut store = read_store(&path);
    let Some(record) = store.convs.get_mut(conv) else {
        return;
    };
    for rel in rels {
        let rel = normalize_rel(rel);
        if !rel.is_empty() && !record.files.iter().any(|f| f == &rel) {
            record.files.push(rel);
        }
    }
    record.updated_at = crate::chat::now_ms();
    let _ = write_store(&path, &store);
}

/// 登记单个文件（[`note_files`] 的单文件版本）。
pub fn register_write(root: &Path, conv: &str, rel: &str) {
    note_files(root, conv, &[rel.to_string()]);
}

/// 这条对话改过的文件（工作区相对路径，去重）：对话影分支记下的 ∪ 这条对话每轮
/// 检查点记下的。非 git 项目只有检查点那一半；远程工作区、还没写过文件的对话
/// 是空的。
///
/// 用来把对话里的「文件变更列表」收窄到这条对话自己的改动 —— 只照 git 仓库的
/// 变更列表会把别的对话、用户手改的文件也算进去。
pub fn changed_files(root: &Path, conv: &str) -> Vec<String> {
    if conv.trim().is_empty() {
        return Vec::new();
    }
    let branch_files = info(root, conv).map(|info| info.files).unwrap_or_default();
    let checkpoint_files: Vec<String> = super::checkpoint::list(root)
        .into_iter()
        .filter(|turn| turn.conv == conv)
        .flat_map(|turn| turn.files.into_iter().map(|file| file.rel))
        .collect();
    merge_paths(&branch_files, &checkpoint_files)
}

/// 两份记录合起来：规范化路径、去重、保持先来后到（分支记录在前）。
fn merge_paths(branch_files: &[String], checkpoint_files: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for rel in branch_files.iter().chain(checkpoint_files.iter()) {
        let rel = normalize_rel(rel);
        if !rel.is_empty() && !out.iter().any(|seen| seen == &rel) {
            out.push(rel);
        }
    }
    out
}

/// 把 `conv` 的改动写成一条分支提交（每个回合结束后调用一次）。
///
/// 返回 [`BranchInfo`]；非 git 项目 / 空仓库 / 这个对话没改过文件时返回 `Ok(None)`。
pub fn record(root: &Path, conv: &str) -> Result<Option<BranchInfo>, String> {
    record_in(&store_path(root), root, conv)
}

/// 这个对话的分支信息（没登记过就是 `None`）。
pub fn info(root: &Path, conv: &str) -> Option<BranchInfo> {
    let store = read_store(&store_path(root));
    let record = store.convs.get(conv)?;
    Some(to_info(conv, record))
}

/// 对话基线提交里这个文件的内容：这个对话**动手之前**的原样。
///
/// 只在[`super::checkpoint::conversation_pre_image`]（对话自己那份前镜像）拿不到
/// 时当替补用：检查点会被清理掉，而基线提交一直都在。
///
/// `rel` 是工作区相对路径；只有工作区根就是 git 仓库时（[`ensure`] 记基线的同一
/// 条件）才有基线可查。返回 `None` 表示这个对话没有分支记录、或基线提交里没有这个
/// 文件以外的原因查不到。
pub fn base_pre_image(
    root: &Path,
    conv: &str,
    rel: &str,
) -> Option<super::checkpoint::PreImage> {
    if conv.trim().is_empty() || !is_git_root(root) {
        return None;
    }
    let store = read_store(&store_path(root));
    let record = store.convs.get(conv)?;
    if record.base.is_empty() {
        return None;
    }
    let rel = normalize_rel(rel);
    if rel.is_empty() {
        return None;
    }
    if !in_base(root, &record.base, &rel) {
        // 基线里没有这个文件：是这条对话新建的。
        return Some(super::checkpoint::PreImage::Absent);
    }
    let text = git(root, &["show", &format!("{}:{rel}", record.base)]).ok()?;
    Some(super::checkpoint::PreImage::Text(text))
}

/// 这个对话相对基线的补丁文本（`git diff base..tip`）。
pub fn patch_text(root: &Path, conv: &str) -> Result<String, String> {
    let store = read_store(&store_path(root));
    let record = store
        .convs
        .get(conv)
        .ok_or_else(|| crate::trf!("这个对话还没有改动记录", "This conversation has no recorded changes"))?;
    if record.tip.is_empty() {
        return Ok(String::new());
    }
    git(root, &["diff", "--no-color", &record.base, &record.tip])
}

/// 导出补丁文件，返回文件路径。
pub fn export_patch(root: &Path, conv: &str) -> Result<PathBuf, String> {
    let text = patch_text(root, conv)?;
    if text.trim().is_empty() {
        return Err(crate::trf!("这个对话还没有可以导出的改动", "This conversation has no changes to export"));
    }
    let dir = config_dir().join("patches");
    std::fs::create_dir_all(&dir)
        .map_err(|e| crate::trf!("无法创建补丁目录：{e}", "Unable to create patch directory: {e}"))?;
    let path = dir.join(format!("{}-{}.patch", safe_name(conv), crate::chat::now_ms()));
    std::fs::write(&path, text)
        .map_err(|e| crate::trf!("无法写入补丁：{e}", "Unable to write the patch: {e}"))?;
    Ok(path)
}

/// 接受：把这个对话改过的文件提交到当前分支，然后删掉影子分支。
pub fn accept(root: &Path, conv: &str, message: &str) -> Result<String, String> {
    let path = store_path(root);
    let mut store = read_store(&path);
    let Some(record) = store.convs.get(conv).cloned() else {
        return Err(crate::trf!("这个对话还没有改动记录", "This conversation has no recorded changes"));
    };
    if record.files.is_empty() {
        return Err(crate::trf!("这个对话没有改过文件", "This conversation did not change any file"));
    }
    let mut add: Vec<&str> = vec!["add", "-A", "--"];
    add.extend(record.files.iter().map(|s| s.as_str()));
    git(root, &add)?;
    let mut commit: Vec<&str> = vec![
        "-c",
        "user.name=aiapp",
        "-c",
        "user.email=aiapp@localhost",
        "commit",
        "-q",
        "-m",
        message,
        "--",
    ];
    commit.extend(record.files.iter().map(|s| s.as_str()));
    let out = git(root, &commit)?;
    drop_branch(root, &record.branch);
    store.convs.remove(conv);
    let _ = write_store(&path, &store);
    Ok(out.trim().to_string())
}

/// 丢弃：把这些文件恢复到基线状态（基线里没有的直接删除），然后删掉影子分支。
pub fn discard(root: &Path, conv: &str) -> Result<usize, String> {
    let path = store_path(root);
    let mut store = read_store(&path);
    let Some(record) = store.convs.get(conv).cloned() else {
        return Err(crate::trf!("这个对话还没有改动记录", "This conversation has no recorded changes"));
    };
    let mut restored = 0usize;
    for rel in &record.files {
        if in_base(root, &record.base, rel) {
            git(root, &["checkout", &record.base, "--", rel])?;
        } else {
            let _ = git(root, &["rm", "-q", "--cached", "--ignore-unmatch", "--", rel]);
            let full = root.join(rel);
            if full.is_file() {
                let _ = std::fs::remove_file(&full);
            }
        }
        restored += 1;
    }
    drop_branch(root, &record.branch);
    store.convs.remove(conv);
    let _ = write_store(&path, &store);
    Ok(restored)
}

/// 把 `rel`（**工作区相对**路径）还原成这条对话第一次动手之前的样子。
///
/// 与 [`discard`] 的整份丢弃不同：只动这一个文件，这个对话改过的别的文件、别的
/// 对话的改动都不碰 —— 文件变更列表里逐行的「撤销」走这里。
///
/// 来源与「文件预览 → 更改」一致：先试检查点的前镜像
/// （[`super::checkpoint::restore_conversation_file`]），前镜像被清理掉了就退到
/// 对话基线提交里的原样（[`base_pre_image`]）。返回 `Ok(false)` 表示两条路都没有
/// 这个文件的记录（不是这条对话改的，或者既没有检查点也没有基线），调用方该退到
/// 别的还原途径。
pub fn restore_file(root: &Path, conv: &str, rel: &str) -> Result<bool, String> {
    let rel = normalize_rel(rel);
    if conv.trim().is_empty() || rel.is_empty() {
        return Ok(false);
    }
    if super::checkpoint::restore_conversation_file(root, conv, &rel)? {
        return Ok(true);
    }
    let Some(pre) = base_pre_image(root, conv, &rel) else {
        return Ok(false);
    };
    let path = super::safe_join(root, &rel)?;
    match pre {
        super::checkpoint::PreImage::Absent => {
            if path.is_file() {
                let _lock = super::fs_guard::lock_path(&path);
                std::fs::remove_file(&path).map_err(|e| {
                    crate::trf!("无法删除 {}：{e}", "Unable to delete {}: {e}", rel)
                })?;
            }
        }
        super::checkpoint::PreImage::Text(text) => {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| {
                    crate::trf!("无法创建目录：{e}", "Unable to create directory: {e}")
                })?;
            }
            let _lock = super::fs_guard::lock_path(&path);
            super::fs_guard::atomic_write(&path, text.as_bytes()).map_err(|e| {
                crate::trf!("无法恢复 {}：{e}", "Unable to restore {}: {e}", rel)
            })?;
        }
    }
    Ok(true)
}

// ---------------------------------------------------------------------------
// 内部：分支提交
// ---------------------------------------------------------------------------

fn record_in(store_path: &Path, root: &Path, conv: &str) -> Result<Option<BranchInfo>, String> {
    if !is_git_root(root) {
        return Ok(None);
    }
    let mut store = read_store(store_path);
    let Some(record) = store.convs.get(conv).cloned() else {
        return Ok(None);
    };
    if record.files.is_empty() {
        return Ok(None);
    }
    let tree = write_tree_for(root, &record.base, &record.files)?;
    let parent = if record.tip.is_empty() {
        record.base.as_str()
    } else {
        record.tip.as_str()
    };
    let message = crate::trf!(
        "aiapp 对话改动：{} 个文件",
        "aiapp conversation changes: {} file(s)",
        record.files.len()
    );
    let commit = git(
        root,
        &[
            "-c",
            "user.name=aiapp",
            "-c",
            "user.email=aiapp@localhost",
            "commit-tree",
            &tree,
            "-p",
            parent,
            "-m",
            &message,
        ],
    )?
    .trim()
    .to_string();
    if commit.is_empty() {
        return Ok(None);
    }
    let reference = format!("refs/heads/{}", record.branch);
    git(root, &["update-ref", &reference, &commit])?;
    let mut updated = record;
    updated.tip = commit;
    updated.updated_at = crate::chat::now_ms();
    let info = to_info(conv, &updated);
    store.convs.insert(conv.to_string(), updated);
    write_store(store_path, &store)?;
    Ok(Some(info))
}

/// 用一份**临时索引**把「基线 + 这几个文件的当前工作区内容」写成一棵树 ——
/// 不碰真正的索引，也不影响别的对话正在暂存的东西。
fn write_tree_for(root: &Path, base: &str, files: &[String]) -> Result<String, String> {
    let index = temp_index_path();
    let _ = std::fs::remove_file(&index);
    let index_env = index.to_string_lossy().to_string();
    let result = (|| -> Result<String, String> {
        git_with_index(root, &index_env, &["read-tree", base])?;
        let mut add: Vec<&str> = vec!["add", "-A", "--"];
        add.extend(files.iter().map(|s| s.as_str()));
        git_with_index(root, &index_env, &add)?;
        let tree = git_with_index(root, &index_env, &["write-tree"])?;
        Ok(tree.trim().to_string())
    })();
    let _ = std::fs::remove_file(&index);
    result
}

fn temp_index_path() -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    std::env::temp_dir().join(format!(
        "aiapp-git-index-{}-{}.tmp",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ))
}

fn drop_branch(root: &Path, branch: &str) {
    let reference = format!("refs/heads/{branch}");
    let _ = git(root, &["update-ref", "-d", &reference]);
}

fn in_base(root: &Path, base: &str, rel: &str) -> bool {
    git(root, &["cat-file", "-e", &format!("{base}:{rel}")]).is_ok()
}

fn head_sha(root: &Path) -> Option<String> {
    let out = git(root, &["rev-parse", "--verify", "HEAD"]).ok()?;
    let sha = out.trim().to_string();
    (!sha.is_empty()).then_some(sha)
}

/// 项目根目录本身是不是一个 git 仓库（而不是它的某个子目录）。
fn is_git_root(root: &Path) -> bool {
    root.join(".git").exists()
}

fn branch_name(conv: &str) -> String {
    let tail: String = conv
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .rev()
        .take(8)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    let tail = if tail.is_empty() {
        "chat".to_string()
    } else {
        tail
    };
    format!("{BRANCH_PREFIX}{tail}")
}

fn to_info(conv: &str, record: &Record) -> BranchInfo {
    BranchInfo {
        conv: conv.to_string(),
        branch: record.branch.clone(),
        base: record.base.clone(),
        files: record.files.clone(),
        tip: record.tip.clone(),
    }
}

// ---------------------------------------------------------------------------
// 内部：git 与落盘
// ---------------------------------------------------------------------------

fn git(root: &Path, args: &[&str]) -> Result<String, String> {
    run(root, args, None)
}

fn git_with_index(root: &Path, index: &str, args: &[&str]) -> Result<String, String> {
    run(root, args, Some(index))
}

fn run(root: &Path, args: &[&str], index: Option<&str>) -> Result<String, String> {
    let mut command = crate::core::process::command("git");
    command.arg("-C").arg(root).args(["-c", "core.quotepath=false"]);
    command.args(args);
    command.env("GIT_PAGER", "cat").env("PAGER", "cat");
    if let Some(index) = index {
        command.env("GIT_INDEX_FILE", index);
    }
    let output = command
        .output()
        .map_err(|e| crate::trf!("无法执行 git：{e}", "Unable to run git: {e}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        Err(if stderr.is_empty() { stdout } else { stderr })
    }
}

fn store_path(root: &Path) -> PathBuf {
    config_dir()
        .join("conv-branches")
        .join(format!("{}.json", root_key(root)))
}

fn read_store(path: &Path) -> Store {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Store>(&text).ok())
        .unwrap_or_default()
}

fn write_store(path: &Path, store: &Store) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| crate::trf!("无法创建目录：{e}", "Unable to create directory: {e}"))?;
    }
    let text = serde_json::to_string_pretty(store)
        .map_err(|e| crate::trf!("无法编码分支记录：{e}", "Unable to encode branch record: {e}"))?;
    super::fs_guard::atomic_write(path, text.as_bytes())
        .map_err(|e| crate::trf!("无法保存分支记录：{e}", "Unable to save branch record: {e}"))
}

fn safe_name(id: &str) -> String {
    id.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect()
}

fn normalize_rel(rel: &str) -> String {
    rel.trim().replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aiapp-branch-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 一个有一次提交的临时仓库，返回 (root, store path)。
    fn repo(tag: &str) -> (PathBuf, PathBuf) {
        let root = temp_dir(tag);
        let store = temp_dir(&format!("{tag}-store")).join("branches.json");
        fs::write(root.join("a.txt"), "v0").unwrap();
        git(&root, &["init", "-q"]).unwrap();
        git(&root, &["checkout", "-q", "-B", "main"]).unwrap();
        git(&root, &["add", "-A"]).unwrap();
        git(
            &root,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@localhost",
                "commit",
                "-q",
                "-m",
                "init",
            ],
        )
        .unwrap();
        (root, store)
    }

    #[test]
    fn a_conversation_branch_holds_only_its_own_files() {
        let (root, store) = repo("own");
        // 对话改 a.txt，另一个对话改 b.txt。
        fs::write(root.join("b.txt"), "other conv").unwrap();
        record_in(&store, &root, "conv-own-1").unwrap();
        register_write_in(&store, &root, "conv-own-1", "a.txt").unwrap();
        fs::write(root.join("a.txt"), "v1").unwrap();

        let info = record_in(&store, &root, "conv-own-1").unwrap().expect("应当记下分支");
        assert!(info.branch.starts_with(BRANCH_PREFIX));
        assert_eq!(info.files, vec!["a.txt".to_string()]);

        // 分支上的补丁只含 a.txt，不含别人的 b.txt。
        let patch = patch_text_in(&store, &root, "conv-own-1").unwrap();
        assert!(patch.contains("a.txt"), "补丁应当包含 a.txt：{patch}");
        assert!(!patch.contains("b.txt"), "补丁不该包含别的对话的文件：{patch}");
        let _ = fs::remove_dir_all(root);
        let _ = fs::remove_dir_all(store.parent().unwrap());
    }

    #[test]
    fn discard_restores_the_baseline_and_accept_commits() {
        let (root, store) = repo("discard");
        register_write_in(&store, &root, "conv-d-1", "a.txt").unwrap();
        fs::write(root.join("a.txt"), "v1").unwrap();
        record_in(&store, &root, "conv-d-1").unwrap().unwrap();

        discard_in(&store, &root, "conv-d-1").unwrap();
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "v0");
        assert!(info_in(&store, "conv-d-1").is_none(), "丢弃后记录应当消失");

        // 再来一次，这次接受。
        register_write_in(&store, &root, "conv-d-2", "a.txt").unwrap();
        fs::write(root.join("a.txt"), "v2").unwrap();
        record_in(&store, &root, "conv-d-2").unwrap().unwrap();
        accept_in(&store, &root, "conv-d-2", "feat: v2").unwrap();
        let log = git(&root, &["log", "--oneline", "-1"]).unwrap();
        assert!(log.contains("feat: v2"), "接受后应当落到当前分支：{log}");
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "v2");
        let _ = fs::remove_dir_all(root);
        let _ = fs::remove_dir_all(store.parent().unwrap());
    }

    #[test]
    fn a_file_created_by_the_conversation_is_deleted_on_discard() {
        let (root, store) = repo("created");
        register_write_in(&store, &root, "conv-c-1", "new.txt").unwrap();
        fs::write(root.join("new.txt"), "hello").unwrap();
        record_in(&store, &root, "conv-c-1").unwrap().unwrap();
        discard_in(&store, &root, "conv-c-1").unwrap();
        assert!(!root.join("new.txt").exists(), "基线里没有的文件应当被删掉");
        let _ = fs::remove_dir_all(root);
        let _ = fs::remove_dir_all(store.parent().unwrap());
    }

    #[test]
    fn non_git_projects_are_skipped() {
        let root = temp_dir("nogit");
        let store = temp_dir("nogit-store").join("branches.json");
        register_write_in(&store, &root, "conv-n-1", "a.txt").unwrap();
        assert!(record_in(&store, &root, "conv-n-1").unwrap().is_none());
        assert!(info_in(&store, "conv-n-1").is_none());
        let _ = fs::remove_dir_all(root);
        let _ = fs::remove_dir_all(store.parent().unwrap());
    }

    // 测试直接操作 store 路径，避免动到真实的配置目录。
    fn register_write_in(store: &Path, root: &Path, conv: &str, rel: &str) -> Result<(), String> {
        // 与 `note_files` 保持一致：不是 git 仓库根、或者还没有第一个提交，就直接跳过。
        if !is_git_root(root) {
            return Ok(());
        }
        let mut data = read_store(store);
        let Some(base) = head_sha(root) else {
            return Ok(());
        };
        let record = data.convs.entry(conv.to_string()).or_insert_with(|| Record {
            branch: branch_name(conv),
            base,
            files: Vec::new(),
            tip: String::new(),
            updated_at: 0,
        });
        if !record.files.iter().any(|f| f == rel) {
            record.files.push(rel.to_string());
        }
        write_store(store, &data)
    }

    fn info_in(store: &Path, conv: &str) -> Option<Record> {
        read_store(store).convs.get(conv).cloned()
    }

    fn accept_in(store: &Path, root: &Path, conv: &str, message: &str) -> Result<String, String> {
        let record = read_store(store).convs.get(conv).cloned().ok_or("no record")?;
        let mut add: Vec<&str> = vec!["add", "-A", "--"];
        add.extend(record.files.iter().map(|s| s.as_str()));
        git(root, &add)?;
        let mut commit: Vec<&str> = vec![
            "-c",
            "user.name=aiapp",
            "-c",
            "user.email=aiapp@localhost",
            "commit",
            "-q",
            "-m",
            message,
            "--",
        ];
        commit.extend(record.files.iter().map(|s| s.as_str()));
        git(root, &commit)
    }

    fn discard_in(store: &Path, root: &Path, conv: &str) -> Result<usize, String> {
        let mut data = read_store(store);
        let record = data.convs.get(conv).cloned().ok_or("no record")?;
        for rel in &record.files {
            if in_base(root, &record.base, rel) {
                git(root, &["checkout", &record.base, "--", rel])?;
            } else {
                let _ = git(root, &["rm", "-q", "--cached", "--ignore-unmatch", "--", rel]);
                let full = root.join(rel);
                if full.is_file() {
                    let _ = fs::remove_file(&full);
                }
            }
        }
        drop_branch(root, &record.branch);
        data.convs.remove(conv);
        write_store(store, &data)?;
        Ok(record.files.len())
    }

    fn patch_text_in(store: &Path, root: &Path, conv: &str) -> Result<String, String> {
        let record = read_store(store).convs.get(conv).cloned().ok_or("no record")?;
        if record.tip.is_empty() {
            return Ok(String::new());
        }
        git(root, &["diff", "--no-color", &record.base, &record.tip])
    }

    #[test]
    fn changed_files_merges_branch_and_checkpoint_records_without_duplicates() {
        // 分支记录与检查点可能记着同一个文件（git 项目两处都会记），只算一次；
        // 顺序保持「分支记录在前」。
        let merged = merge_paths(
            &["src/a.rs".to_string(), "src/b.rs".to_string()],
            &[
                "src\\b.rs".to_string(),
                "src/c.rs".to_string(),
                "  ".to_string(),
            ],
        );
        assert_eq!(
            merged,
            vec![
                "src/a.rs".to_string(),
                "src/b.rs".to_string(),
                "src/c.rs".to_string()
            ]
        );
        // 两边都没有记录：空（调用方按「不过滤」处理）。
        assert!(merge_paths(&[], &[]).is_empty());
    }

    #[test]
    fn changed_files_of_an_unknown_conversation_is_empty() {
        let root = temp_dir("changed-files");
        assert!(changed_files(&root, "conv-nobody").is_empty());
        // 空对话 id 不去读盘。
        assert!(changed_files(&root, "  ").is_empty());
        let _ = fs::remove_dir_all(root);
    }
}
