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
        let mut path = line[3..].to_string();
        if let Some((_, new_path)) = path.split_once(" -> ") {
            path = new_path.to_string();
        }
        let path = path.trim_matches('"').to_string();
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

/// Combined staged + unstaged diff for the secret scan.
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
    let message = message.trim();
    if message.is_empty() {
        return Err(crate::i18n::tr("请填写提交信息", "Please enter a commit message").into());
    }
    if prefs.check_secrets {
        let found = scan_secrets(&staged_diff_all(root));
        if !found.is_empty() {
            return Err(crate::trf!("已阻止提交：检测到可能的敏感信息（{}），请移除后再提交，或在设置中关闭提交前检查。", "Commit blocked: possible sensitive data detected ({}). Remove it before committing, or disable the pre-commit check in settings.", found.join("、")));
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
) -> Result<String, String> {
    let hash = commit(root, message, prefs)?;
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

/// Very small heuristic scanner for common secrets in an added diff.
pub fn scan_secrets(diff_text: &str) -> Vec<String> {
    let mut findings = Vec::new();
    let mut push = |label: &str| {
        if !findings.iter().any(|f| f == label) {
            findings.push(label.to_string());
        }
    };
    for line in diff_text.lines() {
        if !line.starts_with('+') || line.starts_with("+++") {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if line.contains("-----BEGIN") && lower.contains("PRIVATE KEY") {
            push(crate::i18n::tr("私钥", "private key"));
        }
        if lower.contains("aws_secret_access_key") || lower.contains("secret_key") && has_value(line)
        {
            push(crate::i18n::tr("密钥", "secret key"));
        }
        if lower.contains("api_key") || lower.contains("apikey") || lower.contains("access_token")
        {
            if has_value(line) {
                push("API Key / Token");
            }
        }
        if lower.contains("password") && has_value(line) {
            push(crate::i18n::tr("密码", "password"));
        }
        if line.contains("/Users/") || line.contains("C:\\Users\\") {
            push(crate::i18n::tr("本地路径", "local path"));
        }
    }
    findings
}

fn has_value(line: &str) -> bool {
    let Some((_, value)) = line.split_once(['=', ':']) else {
        return false;
    };
    let value = value.trim().trim_matches(['\'', '"', ',', ';']);
    value.len() >= 4 && value.chars().any(|c| c.is_ascii_alphanumeric())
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
        let diff = "+const password = \"hunter2\";\n+const path = \"/Users/alice/dev\";\n+const ok = 1;\n";
        let found = scan_secrets(diff);
        assert!(found.contains(&"密码".to_string()));
        assert!(found.contains(&"本地路径".to_string()));
        assert!(scan_secrets("+const password = \"\";\n").is_empty());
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
