//! Local workspace filesystem helpers: file tree, text read/write and the
//! starter demo project.
//!
//! 目录结构：
//! * 本文件：本地文件树、文本读写与入门示例工程
//! * [`target`]：本地 / 远程统一的工作区目标（文件、树、git、终端都经由它）
//! * [`git`]：Git CLI 集成（状态、diff、暂存、提交、推送、日志、提交前密钥扫描）
//! * [`fs_guard`]：多个对话同时改同一个文件时的并发保护（原子写 + 路径锁）
//! * [`project_gate`]：同一项目里多对话的协调（验证命令互斥、失败归因、编辑租约）
//! * [`checkpoint`]：每轮写前保存文件前镜像，随时回到某一轮之前
//! * [`conv_branch`]：对话级影子分支：本次对话的改动独立成一条分支，可导出补丁 / 接受 / 丢弃
//! * [`app_edits`]：本应用自己改过哪些文件（内存登记，自动暂存用，本地 / 远程都记）
//! * [`text_diff`]：纯文本统一差异（「文件预览 → 更改」只显示这条对话动过的部分）

pub mod app_edits;
pub mod checkpoint;
pub mod conv_branch;
pub mod fs_guard;
pub mod git;
pub mod project_gate;
pub mod target;
pub mod text_diff;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::core::prefs::home_dir;

/// 文件树一次最多列出多少行（只算看得见的行：没展开的目录不占名额）。
///
/// 600 那会儿一个中等仓库（本仓库 800+ 条目）展开第一个目录就把名额吃光，后面的
/// 同级目录、文件整片消失且界面上毫无提示 —— 现在放宽到 2000，真截断时由
/// [`TreeScan::truncated`] 告诉界面在树底给一句说明。
pub const TREE_ENTRY_LIMIT: usize = 2000;
/// 文件树最多递归到第几层（根的孩子算第 0 层）。远程列举按同一口径取深度，
/// 免得本地看得到、远程看不到。
pub const MAX_DEPTH: usize = 7;
const MAX_TEXT_BYTES: u64 = 1024 * 1024;
/// `@` 提及候选 / 首个可打开文件里不列出的目录名（隐藏项另由 [`hidden_or_ignored`]
/// 判掉）。
///
/// **文件树不看这份名单**：侧边栏的文件树要显示工作区里的全部条目 —— 隐藏文件
/// （`.env`、`.gitignore`、`.github/`）、`.git`、`node_modules` 都得看得见，否则用户
/// 只会遇到「有的文件不显示」。
pub const IGNORED_DIRS: &[&str] = &[".git", "node_modules", "target", ".DS_Store", "dist", "_build"];

/// `@` 提及候选 / 首个可打开文件里不列的条目：隐藏项（`.` 开头）或常见构建产物目录。
///
/// 只服务「给模型挑候选文件」这类要过滤噪音的场景（[`list_files`]、
/// [`mention_entries`]、[`dir_entries`]、[`first_openable_file`]）。文件树
/// （[`scan_tree`] 与远程树）不走这个判定，隐藏项照常显示。
pub fn hidden_or_ignored(name: &str) -> bool {
    name.starts_with('.') || IGNORED_DIRS.contains(&name)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeNode {
    /// Workspace-relative path using `/` separators.
    pub rel: String,
    pub name: String,
    pub is_dir: bool,
    pub depth: usize,
    /// Git status letter shown on the right of the row (M / A / D).
    pub status: Option<char>,
}

/// 一次文件树扫描的结果：拍平好的行，外加「有没有因为条目上限 / 深度上限被砍掉」。
///
/// 截断必须能被界面看见：以前行数悄悄停在 600 上，用户只会看到「有的文件不显示」，
/// 界面上没有任何解释。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TreeScan {
    pub nodes: Vec<TreeNode>,
    /// 有条目因为 [`TREE_ENTRY_LIMIT`] / [`MAX_DEPTH`] 没被列出来。
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileText {
    pub rel: String,
    pub content: String,
    pub truncated: bool,
}

/// Default workspace used on first launch: a small starter app with a real git
/// repository so file / editor / terminal / git panels are usable immediately.
pub fn default_workspace_dir() -> PathBuf {
    home_dir().join("aiapp-workspaces").join("crm-app")
}

/// Reject absolute paths and `..` components so file access never escapes the
/// workspace root.
pub fn safe_join(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let rel = rel.replace('\\', "/");
    let candidate = Path::new(&rel);
    if candidate.is_absolute() {
        return Err(crate::ui::i18n::tr("拒绝访问工作区之外的绝对路径", "Access denied: absolute path outside the workspace").into());
    }
    for component in candidate.components() {
        match component {
            Component::Normal(_) | Component::CurDir => {}
            _ => return Err(crate::ui::i18n::tr("拒绝访问工作区之外的路径", "Access denied: path outside the workspace").into()),
        }
    }
    Ok(root.join(candidate))
}

fn relative_string(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Flattened tree for rendering: directories are listed first, sorted by name.
/// `expanded` controls which directories have their children included.
///
/// 工作区里的条目一个都不筛：隐藏文件、`.git`、`node_modules` 都在树里（只有真展开
/// 时才读它们的子项，所以根层多这几行不花什么代价）。
pub fn scan_tree(
    root: &Path,
    expanded: &HashSet<String>,
    statuses: &HashMap<String, char>,
) -> TreeScan {
    let mut out = Vec::new();
    let mut truncated = false;
    scan_dir(root, root, 0, expanded, statuses, &mut out, &mut truncated);
    TreeScan {
        nodes: out,
        truncated,
    }
}

fn scan_dir(
    root: &Path,
    dir: &Path,
    depth: usize,
    expanded: &HashSet<String>,
    statuses: &HashMap<String, char>,
    out: &mut Vec<TreeNode>,
    truncated: &mut bool,
) {
    if depth > MAX_DEPTH {
        *truncated = true;
        return;
    }
    if out.len() >= TREE_ENTRY_LIMIT {
        *truncated = true;
        return;
    }
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = read_dir.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| {
        let path = e.path();
        let is_dir = path.is_dir();
        let name = e.file_name().to_string_lossy().to_string();
        (!is_dir, name.to_lowercase())
    });

    for entry in entries {
        if out.len() >= TREE_ENTRY_LIMIT {
            *truncated = true;
            return;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        let path = entry.path();
        let is_dir = path.is_dir();
        let rel = relative_string(root, &path);
        if rel.is_empty() {
            continue;
        }
        let status = if is_dir {
            None
        } else {
            statuses.get(&rel).copied()
        };
        out.push(TreeNode {
            rel: rel.clone(),
            name,
            is_dir,
            depth,
            status,
        });
        if is_dir && expanded.contains(&rel) {
            scan_dir(root, &path, depth + 1, expanded, statuses, out, truncated);
        }
    }
}

/// List workspace-relative file paths (directories are skipped), skipping
/// hidden folders and common build outputs.
pub fn list_files(root: &Path, max_files: usize) -> Vec<String> {
    let mut out = Vec::new();
    collect_files(root, root, 0, max_files, &mut out);
    out
}

/// 一个目录下一层的条目（相对工作区根的路径，文件夹带尾部 `/`）：文件夹在前、
/// 文件在后，各自按名字排序。输入框 `@` 的文件浏览按层用它，每进一级只读一层，
/// 不再一次把整个工作区拍平。
///
/// `rel` 是相对根的目录（空 = 根）；读不到就当空目录，不报错。
pub fn dir_entries(root: &Path, rel: &str, max_entries: usize) -> Vec<String> {
    let dir = if rel.trim().is_empty() {
        root.to_path_buf()
    } else {
        root.join(rel)
    };
    let Ok(read_dir) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut items: Vec<(bool, String)> = Vec::new();
    for entry in read_dir.filter_map(|e| e.ok()) {
        let name = entry.file_name().to_string_lossy().to_string();
        if hidden_or_ignored(&name) {
            continue;
        }
        let is_dir = entry.path().is_dir();
        items.push((is_dir, name));
    }
    items.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase())));
    items.truncate(max_entries);
    let prefix = rel.trim().trim_matches('/');
    items
        .into_iter()
        .map(|(is_dir, name)| {
            let path = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            if is_dir { format!("{path}/") } else { path }
        })
        .collect()
}

/// 工作区里的文件与文件夹（相对路径，文件夹带尾部 `/`），供输入框 `@` 提及的
/// 候选列表使用。和 [`list_files`] 一样跳过隐藏目录与常见构建产物，只是把文件夹
/// 也列出来、并递归到 [`MAX_DEPTH`] 层（不依赖文件树是否展开）。
pub fn mention_entries(root: &Path, max_entries: usize) -> Vec<String> {
    let mut out = Vec::new();
    collect_mention_entries(root, root, 0, max_entries, &mut out);
    out
}

fn collect_mention_entries(
    root: &Path,
    dir: &Path,
    depth: usize,
    max_entries: usize,
    out: &mut Vec<String>,
) {
    if depth > MAX_DEPTH || out.len() >= max_entries {
        return;
    }
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = read_dir.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| {
        let path = e.path();
        let is_dir = path.is_dir();
        let name = e.file_name().to_string_lossy().to_lowercase();
        (!is_dir, name)
    });
    for entry in entries {
        if out.len() >= max_entries {
            return;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if hidden_or_ignored(&name) {
            continue;
        }
        let path = entry.path();
        let rel = relative_string(root, &path);
        if rel.is_empty() {
            continue;
        }
        if path.is_dir() {
            out.push(format!("{rel}/"));
            collect_mention_entries(root, &path, depth + 1, max_entries, out);
        } else {
            out.push(rel);
        }
    }
}

fn collect_files(root: &Path, dir: &Path, depth: usize, max_files: usize, out: &mut Vec<String>) {
    if depth > MAX_DEPTH || out.len() >= max_files {
        return;
    }
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = read_dir.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        if out.len() >= max_files {
            return;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if hidden_or_ignored(&name) {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            collect_files(root, &path, depth + 1, max_files, out);
        } else {
            out.push(relative_string(root, &path));
        }
    }
}

pub fn read_text_file(root: &Path, rel: &str) -> Result<FileText, String> {
    let path = safe_join(root, rel)?;
    read_text_at(&path, rel)
}

/// 读一个**工作区之外**的文件（菜单打开 / 拖进窗口 / 最近打开）：只有用户显式给出的
/// 绝对路径能走这里，大小与二进制两条检查与工作区内文件完全一致。
///
/// 不走 [`safe_join`]：那条守卫是挡「工作区里的相对路径往外逃」的（工具、文件树都靠它），
/// 外部文件本来就是用户点名的绝对路径，这里只认绝对路径。
pub fn read_external_file(path: &str) -> Result<FileText, String> {
    let path = absolute_path(path)?;
    read_text_at(&path, &path.to_string_lossy())
}

fn read_text_at(path: &Path, rel: &str) -> Result<FileText, String> {
    let meta = fs::metadata(path).map_err(|e| crate::trf!("无法读取 {rel}：{e}", "Unable to read {rel}: {e}"))?;
    if meta.is_dir() {
        return Err(crate::trf!("{rel} 是目录", "{rel} is a directory"));
    }
    if meta.len() > MAX_TEXT_BYTES {
        return Err(crate::trf!("{rel} 超过 1 MB，暂不支持在编辑器中打开", "{rel} exceeds 1 MB and cannot be opened in the editor yet"));
    }
    let bytes = fs::read(path).map_err(|e| crate::trf!("无法读取 {rel}：{e}", "Unable to read {rel}: {e}"))?;
    if bytes.iter().take(4096).any(|b| *b == 0) {
        return Err(crate::trf!("{rel} 看起来是二进制文件", "{rel} looks like a binary file"));
    }
    let content = String::from_utf8_lossy(&bytes).to_string();
    Ok(FileText {
        rel: rel.to_string(),
        content,
        truncated: false,
    })
}

pub fn write_text_file(root: &Path, rel: &str, content: &str) -> Result<(), String> {
    let path = safe_join(root, rel)?;
    write_text_at(&path, rel, content)
}

/// 把编辑器里改过的内容写回一个工作区之外的文件（原路径覆盖）。
pub fn write_external_file(path: &str, content: &str) -> Result<(), String> {
    let path = absolute_path(path)?;
    write_text_at(&path, &path.to_string_lossy(), content)
}

fn write_text_at(path: &Path, rel: &str, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| crate::trf!("无法创建目录：{e}", "Unable to create directory: {e}"))?;
    }
    // Atomic write (unique temp file + rename): a concurrent conversation
    // reading the file never sees a half-written state, and two writers cannot
    // interleave inside the same file.
    crate::workspace::fs_guard::atomic_write(path, content.as_bytes())
        .map_err(|e| crate::trf!("无法保存 {rel}：{e}", "Unable to save {rel}: {e}"))
}

/// 外部文件只接受绝对路径：相对路径的含义取决于进程当前目录，不可信。
fn absolute_path(path: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(path);
    if !path.is_absolute() {
        return Err(crate::ui::i18n::tr("只能打开绝对路径的文件", "Only absolute file paths can be opened").into());
    }
    Ok(path)
}

/// Display name for a workspace: `app.json` name if present, otherwise folder name.
pub fn workspace_title(root: &Path) -> String {
    if let Ok(text) = fs::read_to_string(root.join("app.json")) {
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
    root.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "workspace".to_string())
}

/// First file to open when a workspace is loaded.
pub fn first_openable_file(root: &Path) -> Option<String> {
    for candidate in ["index.html", "README.md", "src/app.js", "app.json"] {
        if root.join(candidate).is_file() {
            return Some(candidate.to_string());
        }
    }
    let tree = scan_tree(root, &HashSet::new(), &HashMap::new());
    tree.nodes.into_iter().find(|n| !n.is_dir).map(|n| n.rel)
}

/// Create the starter workspace with sample files and a git repository.
/// Idempotent: existing files are never overwritten.
pub fn ensure_demo_workspace(root: &Path) -> Result<(), String> {
    fs::create_dir_all(root.join("src")).map_err(|e| crate::trf!("无法创建工作区目录：{e}", "Unable to create workspace directory: {e}"))?;

    let files: [(&str, &str); 4] = [
        (
            "app.json",
            r#"{
  "name": "客户跟进系统",
  "version": "1.0.0",
  "entry": "index.html"
}
"#,
        ),
        (
            "index.html",
            r#"<!DOCTYPE html>
<html lang="zh-CN">
<head>
  <meta charset="UTF-8" />
  <title>客户跟进</title>
  <link rel="stylesheet" href="./src/styles.css" />
</head>
<body>
  <header class="bar">
    <h1>客户跟进</h1>
    <button id="sort">按金额排序 ↑</button>
  </header>
  <section class="stats">
    <div class="stat"><span>本月成交</span><b id="total">¥0</b></div>
    <div class="stat"><span>跟进中</span><b id="following">0</b></div>
    <div class="stat"><span>本周新增</span><b id="weekly">0</b></div>
  </section>
  <table id="clients"></table>
  <script type="module" src="./src/app.js"></script>
</body>
</html>
"#,
        ),
        (
            "src/app.js",
            r#"const clients = [
  { name: '华东制造 · 王总', stage: '已成交', amount: 46800 },
  { name: '新源科技 · 李经理', stage: '跟进中', amount: 32000 },
  { name: '蓝海贸易 · 周女士', stage: '待联系', amount: 28600 },
  { name: '恒信物流 · 赵工', stage: '已成交', amount: 21000 },
  { name: '启明教育 · 陈老师', stage: '跟进中', amount: 0 },
];

const state = { sort: 'amount', clients };
const el = (sel) => document.querySelector(sel);
const formatMoney = (n) => '¥' + n.toLocaleString('zh-CN');

function renderClients(list) {
  const rows = state.sort === 'amount'
    ? [...list].sort((a, b) => b.amount - a.amount)
    : list;
  const total = rows.reduce((sum, c) => sum + c.amount, 0);
  el('#total').textContent = formatMoney(total);
  el('#following').textContent = rows.filter((c) => c.stage === '跟进中').length;
  el('#weekly').textContent = 9;
  el('#clients').innerHTML = rows.map((c) => `
    <tr class="row">
      <td>${c.name}</td>
      <td><span class="tag">${c.stage}</span></td>
      <td class="amt">${c.amount ? formatMoney(c.amount) : '—'}</td>
    </tr>
  `).join('');
}

el('#sort').addEventListener('click', () => {
  state.sort = state.sort === 'amount' ? 'date' : 'amount';
  renderClients(state.clients);
});

renderClients(state.clients);
"#,
        ),
        (
            "src/styles.css",
            r#":root {
  --brand: #2563eb;
  --ink: #0f172a;
  --ink-3: #64748b;
  --line: #e2e8f0;
  --canvas: #f5f7fb;
}
* { box-sizing: border-box; }
body {
  margin: 0;
  padding: 28px;
  font-family: -apple-system, "PingFang SC", "Microsoft YaHei", sans-serif;
  background: var(--canvas);
  color: var(--ink);
}
.bar { display: flex; align-items: center; gap: 12px; }
.bar h1 { font-size: 22px; margin: 0; flex: 1; }
.bar button {
  height: 32px; padding: 0 14px; border: 1px solid var(--line);
  border-radius: 8px; background: #fff; color: var(--ink); cursor: pointer;
}
.stats { display: grid; grid-template-columns: repeat(3, 1fr); gap: 12px; margin: 18px 0; }
.stat { background: #fff; border: 1px solid var(--line); border-radius: 12px; padding: 12px 14px; }
.stat span { font-size: 12px; color: var(--ink-3); display: block; }
.stat b { font-size: 20px; }
table { width: 100%; border-collapse: collapse; background: #fff; border-radius: 12px; overflow: hidden; }
td { padding: 12px 14px; border-bottom: 1px solid var(--line); font-size: 13px; }
.amt { text-align: right; font-weight: 600; }
.tag {
  display: inline-block; padding: 2px 8px; border-radius: 999px;
  font-size: 11px; background: #eff6ff; color: var(--brand);
}
"#,
        ),
    ];

    for (rel, content) in files {
        let path = root.join(rel);
        if !path.exists() {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|e| crate::trf!("无法创建目录：{e}", "Unable to create directory: {e}"))?;
            }
            fs::write(&path, content).map_err(|e| crate::trf!("无法写入 {rel}：{e}", "Unable to write {rel}: {e}"))?;
        }
    }

    // Initialize a real git repository so the Git panel works out of the box.
    if !root.join(".git").exists() {
        let _ = crate::workspace::git::run_git_raw(root, &["init", "-q"]);
        let _ = crate::workspace::git::run_git_raw(root, &["checkout", "-q", "-B", "main"]);
        let _ = crate::workspace::git::run_git_raw(root, &["add", "-A"]);
        let _ = crate::workspace::git::run_git_raw(
            root,
            &[
                "-c",
                "user.name=aiapp",
                "-c",
                "user.email=aiapp@localhost",
                "commit",
                "-q",
                "-m",
                crate::ui::i18n::tr("chore: 初始化客户跟进系统", "chore: initialize customer follow-up app"),
            ],
        );
    }
    Ok(())
}

/// Apply the sample AI change (export CSV + date sort) on top of the starter
/// workspace so the developer workbench starts with real uncommitted changes.
/// Does nothing unless the workspace is the untouched demo with a clean tree.
pub fn apply_demo_ai_change(root: &Path) -> Result<bool, String> {
    if workspace_title(root) != "客户跟进系统" || !root.join(".git").exists() {
        return Ok(false);
    }
    let status = crate::workspace::git::status(root);
    if !status.is_repo || !status.staged.is_empty() || !status.unstaged.is_empty() {
        return Ok(false);
    }
    let index = r#"<!DOCTYPE html>
<html lang="zh-CN">
<head>
  <meta charset="UTF-8" />
  <title>客户跟进</title>
  <link rel="stylesheet" href="./src/styles.css" />
</head>
<body>
  <header class="bar">
    <h1>客户跟进</h1>
    <div class="actions">
      <button id="export">导出 CSV</button>
      <button id="sort">按金额排序 ↑</button>
    </div>
  </header>
  <section class="stats">
    <div class="stat"><span>本月成交</span><b id="total">¥0</b></div>
    <div class="stat"><span>跟进中</span><b id="following">0</b></div>
    <div class="stat"><span>本周新增</span><b id="weekly">0</b></div>
  </section>
  <table id="clients"></table>
  <script type="module" src="./src/app.js"></script>
</body>
</html>
"#;
    let app_js = r#"const clients = [
  { name: '华东制造 · 王总', stage: '已成交', amount: 46800, date: '2026-03-18' },
  { name: '新源科技 · 李经理', stage: '跟进中', amount: 32000, date: '2026-03-20' },
  { name: '蓝海贸易 · 周女士', stage: '待联系', amount: 28600, date: '2026-03-12' },
  { name: '恒信物流 · 赵工', stage: '已成交', amount: 21000, date: '2026-03-09' },
  { name: '启明教育 · 陈老师', stage: '跟进中', amount: 0, date: '2026-03-21' },
];

const state = { sort: 'amount', clients };
const el = (sel) => document.querySelector(sel);
const formatMoney = (n) => '¥' + n.toLocaleString('zh-CN');

function sorted(list) {
  return state.sort === 'amount'
    ? [...list].sort((a, b) => b.amount - a.amount)
    : [...list].sort((a, b) => a.date.localeCompare(b.date));
}

function renderClients(list) {
  const rows = sorted(list);
  const total = rows.reduce((sum, c) => sum + c.amount, 0);
  el('#total').textContent = formatMoney(total);
  el('#following').textContent = rows.filter((c) => c.stage === '跟进中').length;
  el('#weekly').textContent = 9;
  el('#clients').innerHTML = rows.map((c) => `
    <tr class="row">
      <td>${c.name}</td>
      <td><span class="tag">${c.stage}</span></td>
      <td class="amt">${c.amount ? formatMoney(c.amount) : '—'}</td>
    </tr>
  `).join('');
}

function exportCsv() {
  const header = '客户,阶段,金额,日期';
  const lines = sorted(state.clients).map((c) =>
    [c.name, c.stage, c.amount, c.date].join(','));
  const blob = new Blob([[header, ...lines].join('\n')], { type: 'text/csv' });
  const url = URL.createObjectURL(blob);
  const link = document.createElement('a');
  link.href = url;
  link.download = 'clients.csv';
  link.click();
  URL.revokeObjectURL(url);
}

el('#sort').addEventListener('click', () => {
  state.sort = state.sort === 'amount' ? 'date' : 'amount';
  el('#sort').textContent = state.sort === 'amount' ? '按金额排序 ↑' : '按日期排序 ↑';
  renderClients(state.clients);
});

el('#export').addEventListener('click', exportCsv);

renderClients(state.clients);
"#;
    let styles = r#":root {
  --brand: #2563eb;
  --ink: #0f172a;
  --ink-3: #64748b;
  --line: #e2e8f0;
  --canvas: #f5f7fb;
}
* { box-sizing: border-box; }
body {
  margin: 0;
  padding: 28px;
  font-family: -apple-system, "PingFang SC", "Microsoft YaHei", sans-serif;
  background: var(--canvas);
  color: var(--ink);
}
.bar { display: flex; align-items: center; gap: 12px; }
.bar h1 { font-size: 22px; margin: 0; flex: 1; }
.actions { display: flex; gap: 8px; }
.bar button {
  height: 32px; padding: 0 14px; border: 1px solid var(--line);
  border-radius: 8px; background: #fff; color: var(--ink); cursor: pointer;
}
.bar button:hover { border-color: var(--brand); color: var(--brand); }
.stats { display: grid; grid-template-columns: repeat(3, 1fr); gap: 12px; margin: 18px 0; }
.stat { background: #fff; border: 1px solid var(--line); border-radius: 12px; padding: 12px 14px; }
.stat span { font-size: 12px; color: var(--ink-3); display: block; }
.stat b { font-size: 20px; }
table { width: 100%; border-collapse: collapse; background: #fff; border-radius: 12px; overflow: hidden; }
td { padding: 12px 14px; border-bottom: 1px solid var(--line); font-size: 13px; }
tr:last-child td { border-bottom: none; }
.amt { text-align: right; font-weight: 600; }
.tag {
  display: inline-block; padding: 2px 8px; border-radius: 999px;
  font-size: 11px; background: #eff6ff; color: var(--brand);
}
"#;
    write_text_file(root, "index.html", index)?;
    write_text_file(root, "src/app.js", app_js)?;
    write_text_file(root, "src/styles.css", styles)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aiapp-ws-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn dir_entries_lists_one_level_folders_first() {
        let root = temp_dir("dir-entries");
        fs::create_dir_all(root.join("src/app")).unwrap();
        fs::write(root.join("README.md"), "hi").unwrap();
        fs::write(root.join("src/main.rs"), "fn main() {}").unwrap();
        fs::write(root.join(".hidden"), "x").unwrap();

        // 根目录这一层：文件夹在前、文件在后，隐藏文件不列。
        assert_eq!(
            dir_entries(&root, "", 50),
            vec!["src/".to_string(), "README.md".to_string()]
        );
        // 进下一级：相对路径带着前缀，文件夹带尾部 `/`。
        assert_eq!(
            dir_entries(&root, "src", 50),
            vec!["src/app/".to_string(), "src/main.rs".to_string()]
        );
        // 读不到的目录 = 空目录，不报错。
        assert!(dir_entries(&root, "nope/deeper", 50).is_empty());
    }

    #[test]
    fn external_files_are_read_and_written_by_absolute_path() {
        let dir = temp_dir("external");
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("报价单.md");
        fs::write(&file, "# 报价单").unwrap();

        let abs = file.to_string_lossy().to_string();
        let read = read_external_file(&abs).unwrap();
        assert_eq!(read.content, "# 报价单");
        assert_eq!(read.rel, abs);

        write_external_file(&abs, "# 报价单 v2").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "# 报价单 v2");

        // 工作区守卫照旧挡绝对路径；外部读只认绝对路径。
        assert!(safe_join(Path::new("/tmp/root"), &abs).is_err());
        assert!(read_external_file("relative.md").is_err());
        assert!(read_external_file(&dir.to_string_lossy()).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn safe_join_rejects_escape() {
        let root = Path::new("/tmp/root");
        assert!(safe_join(root, "../etc/passwd").is_err());
        assert!(safe_join(root, "/etc/passwd").is_err());
        assert_eq!(safe_join(root, "src/app.js").unwrap(), root.join("src/app.js"));
    }

    #[test]
    fn scan_tree_respects_expanded_and_statuses() {
        let root = temp_dir("tree");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("index.html"), "hi").unwrap();
        fs::write(root.join("src/app.js"), "js").unwrap();
        fs::write(root.join(".hidden"), "x").unwrap();

        let mut statuses = HashMap::new();
        statuses.insert("index.html".to_string(), 'M');
        let collapsed = scan_tree(&root, &HashSet::new(), &statuses);
        assert!(collapsed
            .nodes
            .iter()
            .any(|n| n.rel == "index.html" && n.status == Some('M')));
        // 隐藏文件照常显示：文件树一个条目都不筛。
        assert!(collapsed.nodes.iter().any(|n| n.name == ".hidden"));
        assert!(!collapsed.nodes.iter().any(|n| n.rel == "src/app.js"));
        assert!(!collapsed.truncated);

        let mut expanded = HashSet::new();
        expanded.insert("src".to_string());
        let open = scan_tree(&root, &expanded, &statuses);
        assert!(open
            .nodes
            .iter()
            .any(|n| n.rel == "src/app.js" && n.depth == 1));
        // 子项紧跟父目录，不能被挪到列表最底下（后面的兄弟项得留在子项后面）。
        let src_index = open.nodes.iter().position(|n| n.rel == "src").unwrap();
        assert_eq!(open.nodes[src_index + 1].rel, "src/app.js");
        assert_eq!(open.nodes.last().unwrap().rel, "index.html");
        assert!(!open.truncated);
        let _ = fs::remove_dir_all(root);
    }

    /// 隐藏文件与 `.git` / `node_modules` 这类目录都在文件树里（用户要求「一直显示，
    /// 不管什么都要显示」）；只有 `@` 提及候选那类名单才过滤噪音。
    #[test]
    fn scan_tree_shows_hidden_and_ignored_entries() {
        let root = temp_dir("show-all");
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join(".git/HEAD"), "x").unwrap();
        fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
        fs::write(root.join(".env"), "KEY=1").unwrap();
        fs::write(root.join(".gitignore"), "target").unwrap();

        let tree = scan_tree(&root, &HashSet::new(), &HashMap::new());
        let rels: Vec<&str> = tree.nodes.iter().map(|n| n.rel.as_str()).collect();
        assert_eq!(rels, vec![".git", "node_modules", ".env", ".gitignore"]);

        // 展开 .git 之后它的子项也要列出来（未展开的 node_modules 不带子项）。
        let mut expanded = HashSet::new();
        expanded.insert(".git".to_string());
        let open = scan_tree(&root, &expanded, &HashMap::new());
        let rels: Vec<&str> = open.nodes.iter().map(|n| n.rel.as_str()).collect();
        assert_eq!(
            rels,
            vec![".git", ".git/HEAD", "node_modules", ".env", ".gitignore"]
        );

        // `@` 提及候选仍按老规矩跳过隐藏项与忽略目录（这里一个都不剩）。
        assert!(dir_entries(&root, "", 50).is_empty());
        let _ = fs::remove_dir_all(root);
    }

    /// 展开一个目录把一个同级目录顶掉（旧上限 600 的毛病）不该再发生：截断时行数
    /// 停在上限上，并且 `truncated` 为真，界面才有话可说。
    #[test]
    fn scan_tree_reports_truncation() {
        let root = temp_dir("big-tree");
        let dir = root.join("many");
        fs::create_dir_all(&dir).unwrap();
        for index in 0..(TREE_ENTRY_LIMIT + 10) {
            fs::write(dir.join(format!("f{index:05}.txt")), "x").unwrap();
        }

        let collapsed = scan_tree(&root, &HashSet::new(), &HashMap::new());
        assert_eq!(collapsed.nodes.len(), 1);
        assert!(!collapsed.truncated);

        let mut expanded = HashSet::new();
        expanded.insert("many".to_string());
        let open = scan_tree(&root, &expanded, &HashMap::new());
        assert_eq!(open.nodes.len(), TREE_ENTRY_LIMIT);
        assert!(open.truncated);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn read_write_and_reject_binary() {
        let root = temp_dir("rw");
        write_text_file(&root, "src/a.txt", "hello").unwrap();
        assert_eq!(read_text_file(&root, "src/a.txt").unwrap().content, "hello");
        fs::write(root.join("bin.dat"), [0u8, 1, 2, 0]).unwrap();
        assert!(read_text_file(&root, "bin.dat").is_err());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn demo_workspace_creates_files_and_title() {
        let root = temp_dir("demo");
        ensure_demo_workspace(&root).unwrap();
        assert_eq!(workspace_title(&root), "客户跟进系统");
        assert_eq!(first_openable_file(&root).as_deref(), Some("index.html"));
        let tree = scan_tree(&root, &HashSet::new(), &HashMap::new());
        assert!(tree.nodes.iter().any(|n| n.name == "src" && n.is_dir));
        assert!(tree.nodes.iter().any(|n| n.name == "index.html"));
        let _ = fs::remove_dir_all(root);
    }
}
