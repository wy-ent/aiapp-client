//! Git CLI integration: status / diff / stage / commit / push / log, plus the
//! pre-commit secret scan.
//!
//! Multi-repo support: a workspace root usually holds several project folders
//! and each folder is its own repository. `discover_repos` lists them, the
//! selected one is remembered in `ACTIVE_REPO`, and every git command resolves
//! its real `-C` directory through `resolve_repo`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use crate::prefs::Prefs;

/// Folders that never contain a project repository we care about.
const SKIP_DIRS: [&str; 8] = [
    "node_modules",
    "target",
    "dist",
    "build",
    "vendor",
    "out",
    ".git",
    "venv",
];

/// Currently selected repository (absolute path). `None` = auto.
static ACTIVE_REPO: Mutex<Option<PathBuf>> = Mutex::new(None);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoEntry {
    /// Folder name of the repository.
    pub name: String,
    /// Path relative to the workspace root ("" when the root itself is a repo).
    pub rel: String,
    /// Absolute repository path (the `-C` directory for git).
    pub path: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitFile {
    pub path: String,
    pub status: char,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitStatus {
    pub is_repo: bool,
    pub branch: Option<String>,
    pub upstream: Option<String>,
    pub ahead: usize,
    pub behind: usize,
    pub staged: Vec<GitFile>,
    pub unstaged: Vec<GitFile>,
    pub error: Option<String>,
}

impl GitStatus {
    pub fn changed_count(&self) -> usize {
        let mut set = std::collections::HashSet::new();
        for f in self.staged.iter().chain(self.unstaged.iter()) {
            set.insert(f.path.as_str());
        }
        set.len()
    }

    /// Path -> status letter, used by the explorer tree and diff tabs.
    pub fn status_map(&self) -> HashMap<String, char> {
        let mut map = HashMap::new();
        for f in &self.unstaged {
            map.insert(f.path.clone(), f.status);
        }
        for f in &self.staged {
            map.insert(f.path.clone(), f.status);
        }
        map
    }

    pub fn unstaged_count_for(&self, path: &str) -> usize {
        self.unstaged.iter().filter(|f| f.path == path).count()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitCommit {
    pub hash: String,
    pub author: String,
    pub time: String,
    pub subject: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DiffStats {
    pub added: usize,
    pub removed: usize,
}

// -------------------------------------------------------------------------
// Multi-repository discovery
// -------------------------------------------------------------------------

pub fn is_repo_dir(path: &Path) -> bool {
    path.join(".git").exists()
}

fn repo_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string())
}

/// List the repositories under a workspace root.
///
/// The root itself is a repository → that is the only entry. Otherwise the
/// sub folders (up to two levels, skipping hidden / build folders) are scanned
/// and every folder holding a `.git` directory is a repository.
pub fn discover_repos(root: &Path) -> Vec<RepoEntry> {
    let mut repos = Vec::new();
    if is_repo_dir(root) {
        repos.push(RepoEntry {
            name: repo_name(root),
            rel: String::new(),
            path: root.to_path_buf(),
        });
        return repos;
    }
    let mut frontier: Vec<PathBuf> = vec![root.to_path_buf()];
    for _depth in 0..2 {
        let mut next: Vec<PathBuf> = Vec::new();
        for dir in frontier {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut children: Vec<PathBuf> = entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.is_dir())
                .collect();
            children.sort();
            for child in children {
                let name = repo_name(&child);
                if name.starts_with('.') || SKIP_DIRS.contains(&name.as_str()) {
                    continue;
                }
                if is_repo_dir(&child) {
                    let rel = child
                        .strip_prefix(root)
                        .map(|p| p.to_string_lossy().to_string())
                        .unwrap_or_else(|_| name.clone());
                    repos.push(RepoEntry {
                        name,
                        rel,
                        path: child,
                    });
                    // Do not descend into a repository: its folders belong to it.
                } else {
                    next.push(child);
                }
            }
        }
        frontier = next;
        if frontier.is_empty() {
            break;
        }
    }
    repos
}

/// Remember the repository the Git panel works on. `None` restores auto mode.
pub fn set_active_repo(path: Option<&Path>) {
    if let Ok(mut guard) = ACTIVE_REPO.lock() {
        *guard = path.map(|p| p.to_path_buf());
    }
}

pub fn active_repo() -> Option<PathBuf> {
    ACTIVE_REPO.lock().ok().and_then(|guard| guard.clone())
}

/// The repository directory git commands actually run against for `root`.
pub fn resolve_repo(root: &Path) -> PathBuf {
    if let Some(selected) = active_repo() {
        if selected.starts_with(root) && is_repo_dir(&selected) {
            return selected;
        }
    }
    if is_repo_dir(root) {
        return root.to_path_buf();
    }
    discover_repos(root)
        .into_iter()
        .next()
        .map(|entry| entry.path)
        .unwrap_or_else(|| root.to_path_buf())
}

pub fn run_git_raw(root: &Path, args: &[&str]) -> Result<String, String> {
    let repo = resolve_repo(root);
    let output = Command::new("git")
        .arg("-C")
        .arg(&repo)
        // Without this, `core.quotepath` (default true) prints every non-ASCII
        // path as C-style octal escapes wrapped in quotes, e.g.
        // `"src/\351\241\265\351\235\242.vue"`, which then shows up verbatim in
        // the file list and breaks staging / diffing of those files.
        .args(["-c", "core.quotepath=false"])
        .args(args)
        .env("GIT_PAGER", "cat")
        .env("PAGER", "cat")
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

pub fn run_git(root: &Path, args: &[&str]) -> Result<String, String> {
    run_git_raw(root, args)
}

/// Decode a path the way git prints it in status/diff output.
///
/// Git wraps paths that contain non-ASCII or special bytes in double quotes
/// and escapes them C-style (`\345\241\265`), so a UTF-8 path such as
/// `src/页面/三方支付/(中金-扣费列表).vue` arrives as
/// `"src/\351\241\265\351\235\242/..."`. Quoted paths are unescaped back to
/// raw bytes and then decoded as UTF-8.
pub fn decode_git_path(raw: &str) -> String {
    let raw = raw.trim();
    if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
        let inner = &raw[1..raw.len() - 1];
        return String::from_utf8_lossy(&unescape_git_bytes(inner)).to_string();
    }
    // Defensive: some git builds/tools emit escapes without wrapping quotes.
    if looks_c_escaped(raw) {
        return String::from_utf8_lossy(&unescape_git_bytes(raw)).to_string();
    }
    raw.to_string()
}

fn looks_c_escaped(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.iter().enumerate().any(|(i, b)| {
        *b == b'\\'
            && bytes
                .get(i + 1)
                .is_some_and(|next| matches!(next, b'0'..=b'7' | b'a' | b'b' | b'f' | b'n' | b'r' | b't' | b'v'))
    })
}

/// C-style unescape used by git's `quote_c_style`: `\NNN` octal byte escapes
/// plus the usual `\n`, `\t`, `\\`, `\"` … sequences.
fn unescape_git_bytes(inner: &str) -> Vec<u8> {
    let bytes = inner.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'\\' {
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        i += 1;
        let Some(&escape) = bytes.get(i) else {
            out.push(b'\\');
            break;
        };
        match escape {
            b'0'..=b'7' => {
                let mut value = 0u32;
                let mut taken = 0;
                while taken < 3 && i < bytes.len() && (b'0'..=b'7').contains(&bytes[i]) {
                    value = value * 8 + (bytes[i] - b'0') as u32;
                    i += 1;
                    taken += 1;
                }
                out.push((value & 0xFF) as u8);
            }
            b'a' => {
                out.push(0x07);
                i += 1;
            }
            b'b' => {
                out.push(0x08);
                i += 1;
            }
            b'f' => {
                out.push(0x0C);
                i += 1;
            }
            b'n' => {
                out.push(b'\n');
                i += 1;
            }
            b'r' => {
                out.push(b'\r');
                i += 1;
            }
            b't' => {
                out.push(b'\t');
                i += 1;
            }
            b'v' => {
                out.push(0x0B);
                i += 1;
            }
            other => {
                // `\\`, `\"` and any unknown escape keep the literal byte.
                out.push(other);
                i += 1;
            }
        }
    }
    out
}

/// Split a porcelain path field that may contain a rename `old -> new`. The
/// separator is matched outside quotes so a quoted `"a -> b"` name stays whole.
fn split_rename_path(raw: &str) -> (&str, Option<&str>) {
    let bytes = raw.as_bytes();
    let mut in_quotes = false;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if in_quotes => {
                i += 2;
                continue;
            }
            b'"' => in_quotes = !in_quotes,
            b' ' if !in_quotes && raw[i..].starts_with(" -> ") => {
                return (&raw[..i], Some(&raw[i + 4..]));
            }
            _ => {}
        }
        i += 1;
    }
    (raw, None)
}

/// Parse `git status --porcelain=v1 -b` output.
pub fn parse_status_output(text: &str) -> GitStatus {
    let mut status = GitStatus {
        is_repo: true,
        ..Default::default()
    };
    for line in text.lines() {
        if let Some(header) = line.strip_prefix("## ") {
            parse_branch_header(header, &mut status);
            continue;
        }
        let bytes = line.as_bytes();
        if bytes.len() < 3 {
            continue;
        }
        let x = bytes[0] as char;
        let y = bytes[1] as char;
        let (old_path, new_path) = split_rename_path(&line[3..]);
        let path = decode_git_path(new_path.unwrap_or(old_path));
        if path.is_empty() {
            continue;
        }
        if x == '?' && y == '?' {
            status.unstaged.push(GitFile { path, status: 'A' });
            continue;
        }
        if x != ' ' && x != '?' {
            let letter = match x {
                'A' => 'A',
                'M' => 'M',
                'D' => 'D',
                'R' => 'R',
                'C' => 'C',
                'U' => 'U',
                other => other,
            };
            status.staged.push(GitFile {
                path: path.clone(),
                status: letter,
            });
        }
        if y != ' ' && y != '?' {
            let letter = match y {
                'M' => 'M',
                'D' => 'D',
                'A' => 'A',
                'U' => 'U',
                other => other,
            };
            status.unstaged.push(GitFile {
                path,
                status: letter,
            });
        }
    }
    status.staged.sort_by(|a, b| a.path.cmp(&b.path));
    status.unstaged.sort_by(|a, b| a.path.cmp(&b.path));
    status
}

fn parse_branch_header(header: &str, status: &mut GitStatus) {
    let header = header.trim();
    if header.starts_with("No commits yet on ") {
        let branch = header.trim_start_matches("No commits yet on ").trim();
        if !branch.is_empty() {
            status.branch = Some(branch.to_string());
        }
        return;
    }
    if header.starts_with("Initial commit on ") {
        let branch = header.trim_start_matches("Initial commit on ").trim();
        if !branch.is_empty() {
            status.branch = Some(branch.to_string());
        }
        return;
    }
    if header.starts_with("HEAD (no branch)") {
        status.branch = Some("HEAD".to_string());
        return;
    }
    let (branch_part, rest) = match header.split_once("...") {
        Some((b, r)) => (b, Some(r)),
        None => (header, None),
    };
    status.branch = Some(branch_part.trim().to_string());
    if let Some(rest) = rest {
        let upstream = rest.split([' ', '[']).next().unwrap_or("").trim();
        if !upstream.is_empty() {
            status.upstream = Some(upstream.to_string());
        }
        if let Some(start) = rest.find('[') {
            if let Some(end) = rest[start..].find(']') {
                let inside = &rest[start + 1..start + end];
                for part in inside.split(',') {
                    let part = part.trim();
                    if let Some(n) = part.strip_prefix("ahead ") {
                        status.ahead = n.trim().parse().unwrap_or(0);
                    } else if let Some(n) = part.strip_prefix("behind ") {
                        status.behind = n.trim().parse().unwrap_or(0);
                    }
                }
            }
        }
    }
}

pub fn status(root: &Path) -> GitStatus {
    let repos = discover_repos(root);
    if repos.is_empty() && !is_repo_dir(root) {
        return GitStatus {
            error: Some(
                crate::i18n::tr(
                    "当前工作区没有找到 Git 仓库（每个子文件夹可以是一个仓库）",
                    "No Git repository found in this workspace (each sub folder may be its own repository)",
                )
                .to_string(),
            ),
            ..Default::default()
        };
    }
    match run_git(root, &["status", "--porcelain=v1", "-b"]) {
        Ok(text) => parse_status_output(&text),
        Err(err) => GitStatus {
            error: Some(err),
            ..Default::default()
        },
    }
}

fn count_untracked_lines(root: &Path, rel: &str) -> Option<String> {
    let path = resolve_repo(root).join(rel);
    let text = std::fs::read_to_string(path).ok()?;
    let mut out = String::new();
    let lines: Vec<&str> = text.lines().collect();
    out.push_str(&format!("@@ -0,0 +1,{} @@\n", lines.len().max(1)));
    for line in lines {
        out.push('+');
        out.push_str(line);
        out.push('\n');
    }
    Some(out)
}

/// Unified diff for one file, staged or unstaged. Untracked files are rendered
/// as an all-added synthetic hunk because `git diff` has no output for them.
pub fn diff(root: &Path, rel: &str, staged: bool) -> Result<String, String> {
    let mut args = vec!["diff", "--no-color", "--no-ext-diff"];
    if staged {
        args.push("--cached");
    }
    args.push("--");
    args.push(rel);
    let text = run_git(root, &args)?;
    if text.trim().is_empty() && !staged {
        if let Some(synthetic) = count_untracked_lines(root, rel) {
            return Ok(synthetic);
        }
    }
    Ok(text)
}

/// Staged diff (`git diff --cached`): the content a commit would record, and
/// therefore the input of the pre-commit secret scan.
pub fn staged_diff_all(root: &Path) -> String {
    run_git(root, &["diff", "--cached", "--no-color", "--no-ext-diff"]).unwrap_or_default()
}

pub fn diff_stats(text: &str) -> DiffStats {
    let mut stats = DiffStats::default();
    for line in text.lines() {
        if line.starts_with("+++") || line.starts_with("---") || line.starts_with("@@") {
            continue;
        }
        if line.starts_with('+') {
            stats.added += 1;
        } else if line.starts_with('-') {
            stats.removed += 1;
        }
    }
    stats
}

pub fn log(root: &Path, limit: usize) -> Vec<GitCommit> {
    let limit_arg = format!("-n{limit}");
    let args = [
        "log",
        &limit_arg,
        "--pretty=format:%h%x1f%an%x1f%ar%x1f%s",
    ];
    let Ok(text) = run_git(root, &args) else {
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

pub fn has_head(root: &Path) -> bool {
    run_git(root, &["rev-parse", "--verify", "HEAD"]).is_ok()
}

pub fn stage(root: &Path, paths: &[String]) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }
    let mut args: Vec<&str> = vec!["add", "--"];
    args.extend(paths.iter().map(|s| s.as_str()));
    run_git(root, &args).map(|_| ())
}

pub fn unstage(root: &Path, paths: &[String]) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }
    if has_head(root) {
        let mut args: Vec<&str> = vec!["reset", "-q", "HEAD", "--"];
        args.extend(paths.iter().map(|s| s.as_str()));
        run_git(root, &args).map(|_| ())
    } else {
        let mut args: Vec<&str> = vec!["rm", "-q", "--cached", "--ignore-unmatch", "--"];
        args.extend(paths.iter().map(|s| s.as_str()));
        run_git(root, &args).map(|_| ())
    }
}

pub fn stage_all(root: &Path) -> Result<(), String> {
    run_git(root, &["add", "-A"]).map(|_| ())
}

pub fn unstage_all(root: &Path) -> Result<(), String> {
    if has_head(root) {
        run_git(root, &["reset", "-q", "HEAD"]).map(|_| ())
    } else {
        run_git(root, &["rm", "-q", "-r", "--cached", "--ignore-unmatch", "."]).map(|_| ())
    }
}

/// Commit with the configured author. Returns the new HEAD short hash.
pub fn commit(root: &Path, message: &str, prefs: &Prefs) -> Result<String, String> {
    commit_checked(root, message, prefs, true)
}

/// `check_secrets == false` skips the pre-commit scan; the Git panel offers
/// that as "commit anyway" after a blocked attempt.
pub fn commit_checked(
    root: &Path,
    message: &str,
    prefs: &Prefs,
    check_secrets: bool,
) -> Result<String, String> {
    let message = message.trim();
    if message.is_empty() {
        return Err(crate::i18n::tr("请填写提交信息", "Please enter a commit message").into());
    }
    if check_secrets && prefs.check_secrets {
        let findings = secret_findings(&staged_diff_all(root));
        if !findings.is_empty() {
            return Err(secret_block_message(&findings));
        }
    }
    let name_arg = format!("user.name={}", prefs.git_author_name);
    let email_arg = format!("user.email={}", prefs.git_author_email);
    let out = run_git(
        root,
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
    let hash = run_git(root, &["rev-parse", "--short", "HEAD"]).unwrap_or_default();
    Ok(if hash.trim().is_empty() {
        out.trim().to_string()
    } else {
        hash.trim().to_string()
    })
}

pub fn push(root: &Path) -> Result<String, String> {
    run_git(root, &["push"])
}

pub fn pull_rebase(root: &Path) -> Result<String, String> {
    run_git(root, &["pull", "--rebase"])
}

/// Commit and optionally pull --rebase then push.
pub fn commit_and_push(
    root: &Path,
    message: &str,
    prefs: &Prefs,
    also_push: bool,
    check_secrets: bool,
) -> Result<String, String> {
    let hash = commit_checked(root, message, prefs, check_secrets)?;
    if !also_push {
        return Ok(crate::trf!("已提交 {hash}", "Committed {hash}"));
    }
    if prefs.pull_rebase {
        pull_rebase(root).map_err(|e| crate::trf!("已提交 {hash}，但拉取变基失败：{e}", "Committed {hash}, but pull --rebase failed: {e}"))?;
    }
    push(root).map_err(|e| crate::trf!("已提交 {hash}，但推送失败：{e}", "Committed {hash}, but push failed: {e}"))?;
    Ok(crate::trf!("已提交 {hash} 并推送到远端", "Committed {hash} and pushed to remote"))
}

/// First remote as `name · host/path` (credentials stripped).
pub fn remote_summary(root: &Path) -> Option<String> {
    let text = run_git(root, &["remote", "-v"]).ok()?;
    let line = text.lines().next()?;
    let mut parts = line.split_whitespace();
    let name = parts.next()?;
    let url = parts.next()?;
    Some(format!("{name} · {}", pretty_url(url)))
}

pub fn pretty_url(url: &str) -> String {
    let trimmed = url.trim();
    if let Some(rest) = trimmed.strip_prefix("git@") {
        return rest.replacen(':', "/", 1);
    }
    for prefix in ["https://", "http://", "ssh://git@", "ssh://"] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return rest.trim_end_matches(".git").to_string();
        }
    }
    trimmed.to_string()
}

pub fn version() -> String {
    Command::new("git")
        .arg("--version")
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .map(|s| s.replace("git version ", "Git "))
        .unwrap_or_else(|| crate::i18n::tr("Git 不可用", "Git unavailable").to_string())
}

/// One suspicious added line found by the pre-commit secret scan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecretFinding {
    /// Localised kind of secret that matched (e.g. `密码`).
    pub label: String,
    /// Repository-relative path of the file the line belongs to.
    pub path: String,
    /// 1-based line number in the new file; 0 when the diff carries none.
    pub line: u32,
}

/// Keyword/value pairs that only count as a secret when the assigned value
/// looks like a literal credential: `(needle, zh label, en label)`.
const SECRET_KEYS: &[(&str, &str, &str)] = &[
    ("aws_secret_access_key", "密钥", "secret key"),
    ("client_secret", "密钥", "secret key"),
    ("private_key", "密钥", "secret key"),
    ("app_secret", "密钥", "secret key"),
    ("secret_key", "密钥", "secret key"),
    ("secretkey", "密钥", "secret key"),
    ("password", "密码", "password"),
    ("passwd", "密码", "password"),
    ("api_key", "API Key / Token", "API Key / Token"),
    ("apikey", "API Key / Token", "API Key / Token"),
    ("api_token", "API Key / Token", "API Key / Token"),
    ("access_token", "API Key / Token", "API Key / Token"),
    ("auth_token", "API Key / Token", "API Key / Token"),
    ("refresh_token", "API Key / Token", "API Key / Token"),
    ("id_token", "API Key / Token", "API Key / Token"),
    ("secret", "密钥", "secret key"),
];

/// Values that are type names, keywords or placeholders, never a credential.
const SAFE_VALUES: &[&str] = &[
    "string", "str", "text", "number", "boolean", "bool", "object", "array", "option", "some",
    "none", "null", "nil", "true", "false", "empty", "unset", "unknown", "undefined", "default",
    "value", "required", "optional", "hidden", "masked", "plaintext", "todo", "tbd", "test",
    "example", "sample", "dummy", "mock", "fake", "placeholder", "changeme", "password", "passwd",
    "secret", "token", "apikey", "api_key", "access_token", "username", "user", "email", "self",
    "env", "vec", "map", "hashmap", "bytes", "u8", "i32", "u32", "usize", "new",
];

/// Heuristic pre-commit scan over a unified diff: one finding per suspicious
/// added line, with file and line so the user can jump straight to it.
pub fn secret_findings(diff_text: &str) -> Vec<SecretFinding> {
    let mut findings = Vec::new();
    let mut path = String::new();
    let mut line_no: u32 = 0;
    for raw in diff_text.lines() {
        if let Some(rest) = raw.strip_prefix("+++ ") {
            let rest = rest.trim();
            // Paths may arrive C-quoted if `core.quotepath` was on for the
            // git that produced this diff.
            let decoded = decode_git_path(rest);
            path = if decoded == "/dev/null" {
                String::new()
            } else {
                decoded
                    .strip_prefix("b/")
                    .unwrap_or(decoded.as_str())
                    .to_string()
            };
            continue;
        }
        if raw.starts_with("--- ") {
            continue;
        }
        if let Some(rest) = raw.strip_prefix("@@") {
            line_no = hunk_new_start(rest).unwrap_or(0);
            continue;
        }
        if let Some(added) = raw.strip_prefix('+') {
            for label in line_findings(added) {
                findings.push(SecretFinding {
                    label: label.to_string(),
                    path: path.clone(),
                    line: line_no,
                });
            }
            line_no = line_no.saturating_add(1);
            continue;
        }
        // `-` lines are gone from the new file, `\ No newline…` is not a line.
        if raw.starts_with('-') || raw.starts_with('\\') {
            continue;
        }
        line_no = line_no.saturating_add(1);
    }
    findings
}

/// Kinds of secrets found in a diff, deduplicated, in order of appearance.
pub fn scan_secrets(diff_text: &str) -> Vec<String> {
    let mut labels: Vec<String> = Vec::new();
    for f in secret_findings(diff_text) {
        if !labels.contains(&f.label) {
            labels.push(f.label);
        }
    }
    labels
}

/// Error text for a blocked commit: names the kinds of secrets and up to three
/// `file:line` places so the user knows what to remove.
pub fn secret_block_message(findings: &[SecretFinding]) -> String {
    let sep = if crate::i18n::is_en() { ", " } else { "、" };
    let mut labels: Vec<&str> = Vec::new();
    for f in findings {
        if !labels.contains(&f.label.as_str()) {
            labels.push(f.label.as_str());
        }
    }
    let kinds = labels.join(sep);
    let mut places: Vec<String> = Vec::new();
    let mut truncated = false;
    for f in findings {
        if f.path.is_empty() {
            continue;
        }
        let place = if f.line > 0 {
            format!("{}:{}", f.path, f.line)
        } else {
            f.path.clone()
        };
        if places.contains(&place) {
            continue;
        }
        if places.len() == 3 {
            truncated = true;
            break;
        }
        places.push(place);
    }
    if places.is_empty() {
        return crate::trf!(
            "已阻止提交：检测到可能的敏感信息（{kinds}），请移除后再提交，或在设置中关闭提交前检查。",
            "Commit blocked: possible sensitive data detected ({kinds}). Remove it before committing, or disable the pre-commit check in settings."
        );
    }
    let mut where_at = places.join(sep);
    if truncated {
        where_at.push('…');
    }
    crate::trf!(
        "已阻止提交：检测到可能的敏感信息（{kinds}），位置：{where_at}。请移除后再提交，或在设置中关闭提交前检查。",
        "Commit blocked: possible sensitive data detected ({kinds}) at {where_at}. Remove it before committing, or disable the pre-commit check in settings."
    )
}

/// True when `err` is the blocked-commit message produced by this scanner (in
/// either interface language). The Git panel uses it to offer an override.
pub fn is_secret_block(err: &str) -> bool {
    err.starts_with("已阻止提交") || err.starts_with("Commit blocked")
}

/// `+` side start line of a hunk header (`@@ -1,2 +3,4 @@`).
fn hunk_new_start(rest: &str) -> Option<u32> {
    let plus = rest.split_whitespace().find(|t| t.starts_with('+'))?;
    let digits: String = plus[1..].chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// Escape hatch for lines that intentionally mention a fake credential (test
/// fixtures, docs): `// secret-scan-ignore`.
const IGNORE_MARKER: &str = "secret-scan-ignore";
/// PEM header that starts a private key block.
const BEGIN_MARK: &str = "-----BEGIN";
/// Follow-up word of a PEM private key header.
const PRIVATE_KEY_WORD: &str = "private key";

/// Secret labels for one added line of source text.
fn line_findings(line: &str) -> Vec<&'static str> {
    let mut found: Vec<&'static str> = Vec::new();
    let lower = line.to_ascii_lowercase();
    if lower.contains(IGNORE_MARKER) || lower.contains("gitleaks:allow") {
        return found;
    }

    if line.contains(BEGIN_MARK) && lower.contains(PRIVATE_KEY_WORD) {
        add(&mut found, crate::i18n::tr("私钥", "private key"));
    }
    if has_known_token(line) {
        add(&mut found, "API Key / Token");
    }
    if bearer_token_len(line) >= 20 {
        add(&mut found, "API Key / Token");
    }
    for (needle, zh, en) in SECRET_KEYS {
        let mut from = 0;
        while let Some(at) = find_bounded(&lower, needle, from) {
            from = at + needle.len();
            let Some(literal) = assignment_value(line, from) else {
                continue;
            };
            if looks_like_secret(&literal) {
                add(&mut found, crate::i18n::tr(zh, en));
                break;
            }
        }
    }
    if has_local_path(line) {
        add(&mut found, crate::i18n::tr("本地路径", "local path"));
    }
    found
}

fn add(found: &mut Vec<&'static str>, label: &'static str) {
    if !found.contains(&label) {
        found.push(label);
    }
}

/// First occurrence of `needle` at or after `from` that is not glued to an
/// ASCII alphanumeric, so `password` does not match inside `mypassword`.
fn find_bounded(haystack: &str, needle: &str, from: usize) -> Option<usize> {
    let mut start = from;
    while start <= haystack.len() {
        let rest = haystack.get(start..)?;
        let Some(rel) = rest.find(needle) else { break };
        let idx = start + rel;
        let bounded = haystack[..idx]
            .chars()
            .next_back()
            .map_or(true, |c| !c.is_ascii_alphanumeric());
        if bounded {
            return Some(idx);
        }
        start = idx + needle.len();
    }
    None
}

fn count_while(s: &str, pred: impl Fn(char) -> bool) -> usize {
    s.chars().take_while(|c| pred(*c)).count()
}

/// Well-known token shapes that are almost never a false positive.
fn has_known_token(line: &str) -> bool {
    // AWS access key id: `AKIA` + 16 uppercase alphanumerics.
    if let Some(at) = find_bounded(line, "AKIA", 0) {
        let tail = &line[at + 4..];
        if count_while(tail, |c| c.is_ascii_uppercase() || c.is_ascii_digit()) >= 16 {
            return true;
        }
    }
    const PREFIXES: &[(&str, usize)] = &[
        ("github_pat_", 20),
        ("ghp_", 20),
        ("gho_", 20),
        ("ghu_", 20),
        ("ghs_", 20),
        ("ghr_", 20),
        ("xoxb-", 10),
        ("xoxp-", 10),
        ("xoxa-", 10),
        ("sk-", 20),
    ];
    for (prefix, min) in PREFIXES {
        if let Some(at) = find_bounded(line, prefix, 0) {
            let tail = &line[at + prefix.len()..];
            let len = count_while(tail, |c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
            if len >= *min {
                return true;
            }
        }
    }
    false
}

/// Length of the token after `Bearer `, used to spot authorization headers.
fn bearer_token_len(line: &str) -> usize {
    let lower = line.to_ascii_lowercase();
    let Some(at) = find_bounded(&lower, "bearer ", 0) else {
        return 0;
    };
    let tail = &line[at + 7..];
    count_while(tail, |c| {
        c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '~' | '+' | '/' | '=')
    })
}

/// A value assigned to a key on a line: `key = "value"`, `key: value`.
struct Literal<'a> {
    text: &'a str,
    quoted: bool,
}

/// Reads the value assigned to the key that ends at byte offset `from`.
fn assignment_value(line: &str, from: usize) -> Option<Literal<'_>> {
    let bytes = line.as_bytes();
    let mut i = from;
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'"' | b'\'' | b'`' | b']') {
        i += 1;
    }
    if i >= bytes.len() || !matches!(bytes[i], b'=' | b':') {
        return None;
    }
    // `::`, `==` and `=>` are not assignments.
    if matches!(bytes.get(i + 1), Some(b':' | b'=' | b'>')) {
        return None;
    }
    i += 1;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    let rest = line.get(i..)?;
    let first = *rest.as_bytes().first()?;
    if matches!(first, b'"' | b'\'' | b'`') {
        let quote = first as char;
        let inner = rest.get(1..)?;
        let end = inner.find(quote)?;
        Some(Literal {
            text: &inner[..end],
            quoted: true,
        })
    } else {
        let end = rest
            .find(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | ')' | ']' | '}'))
            .unwrap_or(rest.len());
        Some(Literal {
            text: &rest[..end],
            quoted: false,
        })
    }
}

/// True when a value looks like an actual credential literal rather than a
/// type name, a variable reference or a placeholder.
fn looks_like_secret(literal: &Literal) -> bool {
    let text = literal.text.trim();
    let len = text.chars().count();
    if len < 6 {
        return false;
    }
    let lower = text.to_ascii_lowercase();
    if text.starts_with(['$', '{', '<', '%', '~']) {
        return false;
    }
    if lower.contains("xxx")
        || lower.contains("***")
        || lower.contains("...")
        || lower.contains("your")
        || lower.contains("placeholder")
        || lower.contains("changeme")
        || lower.contains('<')
    {
        return false;
    }
    // A credential is one opaque token: code punctuation means this is an
    // expression (`String::new()`, `self.password.clone()`) or a sentence.
    if text.chars().any(|c| {
        matches!(
            c,
            '(' | ')' | '{' | '}' | '<' | '>' | '[' | ']' | ';' | '\\' | '&' | '|' | '!' | '?'
                | ',' | ' ' | '\t'
        )
    }) {
        return false;
    }
    if text.contains("::") || text.contains("->") || text.contains("=>") {
        return false;
    }
    if SAFE_VALUES.contains(&lower.as_str()) {
        return false;
    }
    if !literal.quoted {
        // Bare values must be a token, not a path or a member access.
        if text.chars().any(|c| matches!(c, '.' | '/' | ':' | '@')) {
            return false;
        }
        if len < 8 {
            return false;
        }
    }
    // Require a little entropy: digits, mixed case, or something long.
    let has_digit = text.chars().any(|c| c.is_ascii_digit());
    let has_upper = text.chars().any(|c| c.is_ascii_uppercase());
    let has_lower = text.chars().any(|c| c.is_ascii_lowercase());
    has_digit || (has_upper && has_lower) || len >= 16
}

/// Home-directory paths that leak the machine layout of whoever wrote the line.
fn has_local_path(line: &str) -> bool {
    for (needle, sep) in [("/Users/", '/'), ("C:\\Users\\", '\\'), ("c:\\Users\\", '\\')] {
        let mut from = 0;
        while let Some(at) = find_bounded(line, needle, from) {
            from = at + needle.len();
            let tail = &line[at + needle.len()..];
            let name: String = tail
                .chars()
                .take_while(|c| {
                    *c != sep && !c.is_whitespace() && !matches!(c, '"' | '\'' | ')' | ',' | ';')
                })
                .collect();
            if name.is_empty() || is_placeholder_user(&name) {
                continue;
            }
            // Require another path segment after the user name.
            if tail[name.len()..].starts_with(sep) {
                return true;
            }
        }
    }
    false
}

fn is_placeholder_user(name: &str) -> bool {
    if name.starts_with(['<', '%', '$', '{']) {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "user" | "username" | "yourname" | "your-name" | "your_name" | "name" | "example"
            | "foo" | "bar" | "xxx" | "you" | "someone" | "test" | "demo" | "me"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aiapp-git-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn discovers_repos_in_subfolders() {
        let root = temp_dir("repos");
        std::fs::create_dir_all(root.join("alpha").join(".git")).unwrap();
        std::fs::create_dir_all(root.join("beta").join(".git")).unwrap();
        std::fs::create_dir_all(root.join("plain")).unwrap();
        std::fs::create_dir_all(root.join("node_modules").join("x").join(".git")).unwrap();
        std::fs::create_dir_all(root.join("group").join("gamma").join(".git")).unwrap();

        let repos = discover_repos(&root);
        let rels: Vec<&str> = repos.iter().map(|r| r.rel.as_str()).collect();
        assert_eq!(rels, vec!["alpha", "beta", "group/gamma"]);
        assert_eq!(repos[0].name, "alpha");
        assert_eq!(repos[0].path, root.join("alpha"));

        let beta = root.join("beta");
        set_active_repo(Some(beta.as_path()));
        assert_eq!(resolve_repo(&root), beta);
        // Auto mode falls back to the first discovered repository.
        set_active_repo(None);
        assert_eq!(resolve_repo(&root), root.join("alpha"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn repo_root_itself_is_a_single_repository() {
        let root = temp_dir("self-repo");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::create_dir_all(root.join("sub").join(".git")).unwrap();
        let repos = discover_repos(&root);
        assert_eq!(repos.len(), 1);
        assert_eq!(repos[0].rel, "");
        assert_eq!(resolve_repo(&root), root);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn parses_porcelain_status_with_ahead_and_untracked() {
        let text = "## main...origin/main [ahead 2, behind 1]\n M src/app.js\nM  index.html\nA  src/export.js\n?? notes.txt\nMM src/both.js\n";
        let status = parse_status_output(text);
        assert!(status.is_repo);
        assert_eq!(status.branch.as_deref(), Some("main"));
        assert_eq!(status.upstream.as_deref(), Some("origin/main"));
        assert_eq!(status.ahead, 2);
        assert_eq!(status.behind, 1);
        assert_eq!(
            status.staged,
            vec![
                GitFile { path: "index.html".into(), status: 'M' },
                GitFile { path: "src/both.js".into(), status: 'M' },
                GitFile { path: "src/export.js".into(), status: 'A' },
            ]
        );
        assert_eq!(
            status.unstaged,
            vec![
                GitFile { path: "notes.txt".into(), status: 'A' },
                GitFile { path: "src/app.js".into(), status: 'M' },
                GitFile { path: "src/both.js".into(), status: 'M' },
            ]
        );
        assert_eq!(status.changed_count(), 5);
    }

    #[test]
    fn decodes_git_octal_escaped_paths() {
        // `core.quotepath` default: non-ASCII paths come back C-quoted.
        let quoted = "\"src/\\351\\241\\265\\351\\235\\242/\\344\\270\\211\\346\\226\\271\\346\\224\\257\\344\\273\\230/(\\344\\270\\255\\351\\207\\221-\\346\\211\\243\\350\\264\\271\\345\\210\\227\\350\\241\\250.vue\"";
        assert_eq!(
            decode_git_path(quoted),
            "src/页面/三方支付/(中金-扣费列表.vue"
        );
        // Plain ASCII paths and already-decoded text pass through untouched.
        assert_eq!(decode_git_path("src/app.js"), "src/app.js");
        assert_eq!(decode_git_path("src/页面/a.vue"), "src/页面/a.vue");
        // Other C escapes git emits for odd names.
        assert_eq!(decode_git_path("\"a\\tb\""), "a\tb");
        assert_eq!(decode_git_path("\"a\\\\b\""), "a\\b");
        assert_eq!(decode_git_path("\"a\\\"b\""), "a\"b");
        // Escapes without surrounding quotes are still recovered.
        assert_eq!(decode_git_path("src/\\351\\241\\265.vue"), "src/页.vue");
    }

    #[test]
    fn parses_quoted_non_ascii_paths_in_status() {
        let text = concat!(
            "## main\n",
            " M \"src/\\351\\241\\265\\351\\235\\242/a.vue\"\n",
            "M  \"src/\\351\\241\\265\\351\\235\\242/b.vue\"\n",
            "?? \"src/\\351\\241\\265\\351\\235\\242/c.vue\"\n",
            "R  \"src/old\\351\\241\\265.vue\" -> \"src/new\\351\\241\\265.vue\"\n",
            "R  plain.txt -> \"src/\\351\\241\\265\\351\\235\\242/d.vue\"\n",
        );
        let status = parse_status_output(text);
        let staged: Vec<&str> = status.staged.iter().map(|f| f.path.as_str()).collect();
        let unstaged: Vec<&str> = status.unstaged.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(staged, vec!["src/new页.vue", "src/页面/b.vue", "src/页面/d.vue"]);
        assert_eq!(unstaged, vec!["src/页面/a.vue", "src/页面/c.vue"]);
    }

    #[test]
    fn rename_split_ignores_arrows_inside_quoted_names() {
        assert_eq!(
            split_rename_path("\"a -> b.txt\" -> \"c.txt\""),
            ("\"a -> b.txt\"", Some("\"c.txt\""))
        );
        assert_eq!(split_rename_path("a.txt -> b.txt"), ("a.txt", Some("b.txt")));
        assert_eq!(split_rename_path("\"a -> b\""), ("\"a -> b\"", None));
    }

    #[test]
    fn status_reports_real_names_for_non_ascii_files() {
        // End-to-end guard: git itself must not hand back quoted paths.
        let root = temp_dir("non-ascii");
        let run = |args: &[&str]| {
            std::process::Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(args)
                .output()
        };
        if run(&["init", "-q"]).is_err() {
            let _ = std::fs::remove_dir_all(&root);
            return;
        }
        run(&["config", "user.email", "t@example.com"]);
        run(&["config", "user.name", "t"]);
        let rel = "src/页面/三方支付/(中金-扣费列表.vue";
        let file = root.join(rel);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "<template/>\n").unwrap();
        run(&["add", "-A"]);
        set_active_repo(None);
        let first = status(&root);
        let staged: Vec<&str> = first.staged.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(staged, vec![rel], "raw status: {:?}", first.error);
        // The decoded path must round-trip into git for diff / unstage.
        let patch = diff(&root, rel, true).unwrap();
        assert!(patch.contains("中金") || patch.contains("@@"), "{patch}");
        unstage(&root, &[rel.to_string()]).unwrap();
        let second = status(&root);
        for entry in second.staged.iter().chain(second.unstaged.iter()) {
            assert!(
                !entry.path.contains('\\') && !entry.path.starts_with('"'),
                "escaped path leaked: {}",
                entry.path
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn parses_initial_branch_header() {
        let status = parse_status_output("## No commits yet on main\n");
        assert_eq!(status.branch.as_deref(), Some("main"));
        assert_eq!(status.ahead, 0);
    }

    #[test]
    fn diff_stats_ignore_headers() {
        let diff = "--- a/a\n+++ b/a\n@@ -1,2 +1,3 @@\n-old\n+new\n+more\n ctx\n";
        let stats = diff_stats(diff);
        assert_eq!(stats.added, 2);
        assert_eq!(stats.removed, 1);
    }

    #[test]
    fn secret_scan_flags_passwords_and_local_paths() {
        let diff = "+const password = \"hunter2\";\n+const path = \"/Users/alice/dev\";\n+const ok = 1;\n"; // secret-scan-ignore
        let found = scan_secrets(diff);
        assert!(found.contains(&"密码".to_string()));
        assert!(found.contains(&"本地路径".to_string()));
        assert!(scan_secrets("+const password = \"\";\n").is_empty());
    }

    #[test]
    fn secret_scan_ignores_code_that_only_mentions_a_secret_name() {
        // Field declarations, type names, member access and env lookups are
        // ordinary code, not credentials.
        let diff = concat!(
            "+pub api_key: String,\n",
            "+    api_key: String::new(),\n",
            "+    api_key: env::var(\"AIAPP_OPENAI_API_KEY\").unwrap_or_default(),\n",
            "+    password: Option<&str>,\n",
            "+let password = self.password.clone();\n",
            "+password: 'Password',\n",
            "+password: loginForm.password,\n",
            "+  access_token: string;\n",
            "+  \"api_key\": \"YOUR_API_KEY\",\n",
            "+// the password is read from the keychain\n",
            "+const path = \"/Users/<name>/project\";\n",
            "+const other = \"/home/user/dev\";\n",
            "+let task_manager_service = 1;\n",
        );
        let found = scan_secrets(diff);
        assert!(found.is_empty(), "unexpected findings: {found:?}");
    }

    #[test]
    fn secret_scan_flags_real_credentials_with_location() {
        let diff = concat!(
            "--- a/src/config.rs\n",
            "+++ b/src/config.rs\n",
            "@@ -1,2 +1,4 @@\n",
            " pub struct Config {\n",
            "-    old\n",
            "+    api_key: \"sk-9f8e7d6c5b4a39281706f5e4d3c2b1a0\",\n", // secret-scan-ignore
            "+    password: \"hunter2\",\n", // secret-scan-ignore
            " }\n",
        );
        let findings = secret_findings(diff);
        assert_eq!(findings.len(), 2, "{findings:?}");
        assert_eq!(findings[0].path, "src/config.rs");
        assert_eq!(findings[0].line, 2);
        assert_eq!(findings[1].line, 3);
        assert!(findings[0].label.contains("API Key") || findings[0].label.contains("Token"));

        // Known token shapes are caught even without a telling key name.
        assert!(!scan_secrets("+const k = \"AKIAIOSFODNN7EXAMPLE\";\n").is_empty()); // secret-scan-ignore
        assert!(!scan_secrets("+Authorization: Bearer 8f7e6d5c4b3a29180716253443526170\n").is_empty()); // secret-scan-ignore
        assert!(!scan_secrets("+-----BEGIN RSA PRIVATE KEY-----\n").is_empty()); // secret-scan-ignore
    }

    #[test]
    fn secret_block_message_names_kinds_and_places() {
        let findings = secret_findings(
            "+++ b/src/a.rs\n@@ -1 +1 @@\n+password = \"hunter2\"\n", // secret-scan-ignore
        );
        let msg = secret_block_message(&findings);
        assert!(msg.contains("src/a.rs:1"), "{msg}");
        assert!(is_secret_block(&msg));
        assert!(!is_secret_block("请填写提交信息"));
    }

    #[test]
    fn secret_scan_honours_the_ignore_marker() {
        // A fixture can opt out of the scan on the line itself.
        assert!(scan_secrets("+const password = \"hunter2\"; // secret-scan-ignore\n").is_empty());
        assert!(!scan_secrets("+const password = \"hunter2\";\n").is_empty()); // secret-scan-ignore
    }

    #[test]
    fn auto_stages_whole_worktree_before_committing() {
        // The panel used to answer "没有暂存的文件" when nothing was staged.
        // Editing a file and committing must work in one step: the panel stages
        // the whole worktree, then commits.
        let root = temp_dir("autostage");
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .arg("-C")
                .arg(&root)
                .args(args)
                .output()
        };
        if git(&["init", "-q"]).is_err() {
            let _ = std::fs::remove_dir_all(&root);
            return;
        }
        git(&["config", "user.email", "t@example.com"]);
        git(&["config", "user.name", "t"]);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/a.txt"), "one\n").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "init"]);
        set_active_repo(None);

        // Edit a tracked file and add an untracked one, stage nothing.
        std::fs::write(root.join("src/a.txt"), "two\n").unwrap();
        std::fs::write(root.join("src/b.txt"), "new\n").unwrap();
        let before = status(&root);
        assert!(before.staged.is_empty(), "staged: {:?}", before.staged);
        assert_eq!(before.changed_count(), 2, "{:?}", before.error);

        // Exactly what `App::git_commit_with` now does when nothing is staged.
        stage_all(&root).unwrap();
        let after = status(&root);
        let staged: Vec<&str> = after.staged.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(staged, vec!["src/a.txt", "src/b.txt"], "{:?}", after.error);

        let hash = commit_checked(&root, "auto staged", &Prefs::default(), true).unwrap();
        assert!(!hash.trim().is_empty());
        let clean = status(&root);
        assert_eq!(clean.changed_count(), 0, "{:?}", clean.error);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pretty_url_strips_schemes() {
        assert_eq!(
            pretty_url("git@github.com:acme/crm-app.git"),
            "github.com/acme/crm-app.git"
        );
        assert_eq!(
            pretty_url("https://github.com/acme/crm-app.git"),
            "github.com/acme/crm-app"
        );
    }
}
