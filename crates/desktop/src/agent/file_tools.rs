//! File tools for the coding agent.
//!
//! Root fix for the old "read truncated + whole-file overwrite wipes the tail"
//! failure mode:
//! - `read_file` pages large files by line (`start_line` / `end_line`) within a
//!   per-call character budget and reports total lines/chars plus the exact
//!   arguments for the next page.
//! - `edit_file` applies exact `old_text` -> `new_text` replacements, so large
//!   files can be modified without rewriting the whole file.
//! - `write_file` refuses to overwrite a large existing file with shorter
//!   content unless that file has been read completely in this run.
//!
//! Concurrency: several conversations can edit the same project at once. Every
//! write goes through [`crate::workspace::fs_guard`] (per-path lock + atomic rename) and
//! is checked against the content fingerprint the model last saw, so a
//! concurrent edit is rejected instead of silently overwriting the other
//! conversation's change.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use serde_json::{json, Value};

use crate::chat::{ChatMode, PermissionMode};
use crate::workspace::fs_guard::{self, FileStamp};
use crate::workspace::target::WorkspaceTarget;
use crate::workspace;

pub const MAX_READ_CHARS: usize = 32_000;

pub fn can_write(permission: PermissionMode, mode: ChatMode) -> bool {
    !matches!(permission, PermissionMode::ReadOnly) && !matches!(mode, ChatMode::Ask)
}

pub fn tool_definitions(permission: PermissionMode, mode: ChatMode) -> Vec<Value> {
    let mut tools = vec![
        json!({
            "type": "function",
            "function": {
                "name": "list_files",
                "description": "List files in the current workspace (relative paths).",
                "parameters": {
                    "type": "object",
                    "properties": {},
                    "additionalProperties": false
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Read a UTF-8 text file from the workspace by relative path. Large files are returned in line chunks; use start_line/end_line (1-based, inclusive) to page through the rest. Prefer edit_file over write_file when modifying large files.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "Workspace-relative file path"},
                        "start_line": {"type": "integer", "description": "Optional 1-based first line to read (default 1)"},
                        "end_line": {"type": "integer", "description": "Optional 1-based last line to read (inclusive)"}
                    },
                    "required": ["path"],
                    "additionalProperties": false
                }
            }
        }),
    ];
    if can_write(permission, mode) {
        tools.push(json!({
            "type": "function",
            "function": {
                "name": "write_file",
                "description": "Create or fully overwrite a UTF-8 text file in the workspace. For an existing large file prefer edit_file: overwriting with shorter content is rejected unless the file was read completely first.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "Workspace-relative file path"},
                        "content": {"type": "string", "description": "Complete new file content"}
                    },
                    "required": ["path", "content"],
                    "additionalProperties": false
                }
            }
        }));
        tools.push(json!({
            "type": "function",
            "function": {
                "name": "edit_file",
                "description": "Edit an existing UTF-8 text file by replacing an exact snippet old_text with new_text. Prefer this over write_file for large files. old_text must match exactly (including whitespace, indentation and newlines) and be unique unless replace_all is true.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": {"type": "string", "description": "Workspace-relative file path"},
                        "old_text": {"type": "string", "description": "Exact existing text to replace"},
                        "new_text": {"type": "string", "description": "Replacement text (may be empty to delete)"},
                        "replace_all": {"type": "boolean", "description": "Replace every occurrence instead of requiring a unique match (default false)"}
                    },
                    "required": ["path", "old_text", "new_text"],
                    "additionalProperties": false
                }
            }
        }));
    }
    tools
}

fn normalize_path(path: &str) -> String {
    path.trim().replace('\\', "/")
}

/// Per-turn read tracking used by the `write_file` truncation guard, plus the
/// conversation scope that keys the cross-turn "what the model saw" registry.
#[derive(Clone, Debug)]
pub struct ToolState {
    read_ranges: HashMap<String, Vec<(usize, usize)>>,
    fully_read: HashSet<String>,
    /// Conversation id shared by every turn of the same chat. An unscoped
    /// state (tests, one-off calls) gets a fresh id so it cannot collide with
    /// another turn's fingerprints.
    scope: String,
}

impl Default for ToolState {
    fn default() -> Self {
        Self {
            read_ranges: HashMap::new(),
            fully_read: HashSet::new(),
            scope: fresh_scope(),
        }
    }
}

impl ToolState {
    /// Build a state whose read fingerprints survive across turns of the same
    /// conversation (`scope` = conversation id). An empty scope falls back to a
    /// fresh per-state id so unscoped calls never share fingerprints.
    pub fn with_scope(scope: &str) -> Self {
        let scope = if scope.is_empty() {
            fresh_scope()
        } else {
            scope.to_string()
        };
        Self {
            read_ranges: HashMap::new(),
            fully_read: HashSet::new(),
            scope,
        }
    }

    pub fn is_fully_read(&self, path: &str) -> bool {
        self.fully_read.contains(&normalize_path(path))
    }

    /// The conversation scope this state belongs to (the conversation id for a
    /// scoped state, a fresh per-state id otherwise). Used by the command tool
    /// to attribute concurrent edits as well.
    pub fn scope(&self) -> &str {
        &self.scope
    }

    /// The file content changed on disk (edit); old line coverage is stale.
    pub fn invalidate(&mut self, path: &str) {
        let key = normalize_path(path);
        self.read_ranges.remove(&key);
        self.fully_read.remove(&key);
    }

    /// The model supplied complete new content via `write_file`.
    pub fn mark_written(&mut self, path: &str) {
        let key = normalize_path(path);
        self.read_ranges.remove(&key);
        self.fully_read.insert(key);
    }

    fn mark_read(&mut self, path: &str, start: usize, end: usize, total_lines: usize) {
        let key = normalize_path(path);
        if total_lines == 0 {
            self.fully_read.insert(key);
            return;
        }
        if start == 0 || end < start {
            return;
        }
        let entry = self.read_ranges.entry(key.clone()).or_default();
        entry.push((start, end.min(total_lines)));
        entry.sort_unstable();
        let mut merged: Vec<(usize, usize)> = Vec::with_capacity(entry.len());
        for (range_start, range_end) in entry.iter().copied() {
            if let Some(last) = merged.last_mut() {
                if range_start <= last.1.saturating_add(1) {
                    if range_end > last.1 {
                        last.1 = range_end;
                    }
                    continue;
                }
            }
            merged.push((range_start, range_end));
        }
        let covers_all = merged.len() == 1 && merged[0].0 == 1 && merged[0].1 >= total_lines;
        *entry = merged;
        if covers_all {
            self.fully_read.insert(key);
        }
    }
}

// ---------------------------------------------------------------------------
// Cross-turn "what the model saw" registry (optimistic concurrency)
// ---------------------------------------------------------------------------

/// A fresh scope id for an unscoped [`ToolState`].
fn fresh_scope() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    format!(
        "turn-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    )
}

/// (scope, absolute path) -> content fingerprint the model last saw there.
///
/// Kept process-wide so the read in one turn and the edit in a later turn (or
/// in a confirmation continuation) see the same record. Different conversations
/// use different scopes, so one chat's read can never vouch for another chat's
/// stale edit.
static SEEN_STAMPS: OnceLock<Mutex<HashMap<(String, String), FileStamp>>> = OnceLock::new();

fn seen_registry() -> &'static Mutex<HashMap<(String, String), FileStamp>> {
    SEEN_STAMPS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Registry key for a workspace-relative path. `None` for remote targets: their
/// content lives over SSH and cannot be fingerprinted locally.
fn seen_key(scope: &str, target: &WorkspaceTarget, path: &str) -> Option<(String, String)> {
    let root = target.local_path()?;
    let abs = root.join(normalize_path(path));
    Some((scope.to_string(), abs.to_string_lossy().to_string()))
}

/// Remember the content the model just saw (after a read, or after its own
/// successful write).
fn record_seen(state: &ToolState, target: &WorkspaceTarget, path: &str, content: &str) {
    let Some(key) = seen_key(&state.scope, target, path) else {
        return;
    };
    if let Ok(mut registry) = seen_registry().lock() {
        if registry.len() > 4096 {
            registry.clear();
        }
        registry.insert(key, FileStamp::of(content));
    }
}

/// Compare the file's current content with the fingerprint the model last read.
/// Returns a user-facing error when they differ — i.e. another conversation (or
/// an external tool) changed the file in between, so applying this edit would
/// silently drop that change.
fn stale_reason(
    state: &ToolState,
    target: &WorkspaceTarget,
    path: &str,
    current: &str,
) -> Option<String> {
    let key = seen_key(&state.scope, target, path)?;
    let seen = *seen_registry().lock().ok()?.get(&key)?;
    let now = FileStamp::of(current);
    if seen == now {
        return None;
    }
    Some(crate::trf!(
        "{path} 已被其他对话或外部工具修改（你上次看到 {seen_len} 字符，现在磁盘上是 {now_len} 字符）。为避免覆盖别人的改动，本次修改已拒绝；请先 read_file 重新查看最新内容后再改。",
        "{path} was changed by another conversation or an external tool (you last saw {seen_len} chars, the file now has {now_len}). Refusing this write so the other change is not clobbered; read the file again with read_file and retry.",
        path = path,
        seen_len = seen.len,
        now_len = now.len
    ))
}

/// Drop the recorded fingerprint for a path in this scope (used when a write is
/// rejected so the model has to re-read before trying again).
fn forget_seen(state: &ToolState, target: &WorkspaceTarget, path: &str) {
    let Some(key) = seen_key(&state.scope, target, path) else {
        return;
    };
    if let Ok(mut registry) = seen_registry().lock() {
        registry.remove(&key);
    }
}

/// Lock the workspace path for the duration of a read-modify-write. `None` for
/// remote targets (no local inode to lock).
fn lock_target(target: &WorkspaceTarget, path: &str) -> Option<fs_guard::PathLock> {
    let root = target.local_path()?;
    Some(fs_guard::lock_path(&root.join(normalize_path(path))))
}

/// Record that this conversation just wrote `path`, renewing its edit lease
/// (see [`crate::workspace::project_gate`]). This is what lets another
/// conversation tell that a failing build ran while *this* one was mid-edit,
/// instead of blaming its own change.
///
/// 顺带把这个文件登记到本对话的影分支上（[`crate::workspace::conv_branch`]），
/// 于是对话结束时可以说清楚「这条对话一共改了哪几个文件」。
///
/// 另外不论本地还是远程都记一份在内存里（[`crate::workspace::app_edits`]）：回合
/// 收尾的自动暂存要按这份名单 `git add`，远程工作区没有本地磁盘可写，只能靠它。
fn record_edit_in(target: &WorkspaceTarget, state: &ToolState, path: &str) {
    crate::workspace::app_edits::note(&target.project_key(), &state.scope, path);
    let Some(root) = target.local_path() else {
        return;
    };
    crate::workspace::project_gate::record_edit(root, path, &state.scope);
    crate::workspace::conv_branch::register_write(root, &state.scope, path);
}

/// **写之前**调用：把 `path` 现在的内容存成「这一轮之前」的前镜像，供
/// [`crate::workspace::checkpoint`] 的一键回滚使用。
///
/// 同一轮里重复写同一个文件只会抓第一次（那才是这一轮开始前的状态），所以
/// 在这里多调几次是免费的。远程工作区没有本地路径，跳过。
fn note_checkpoint_before_write(target: &WorkspaceTarget, state: &ToolState, path: &str) {
    let Some(root) = target.local_path() else {
        return;
    };
    crate::workspace::checkpoint::note_write(root, &state.scope, path);
}

/// Refuse to touch a file another conversation is actively working on: it wrote
/// that file within the last [`crate::workspace::project_gate::EDIT_LEASE`]
/// seconds *and* is still running a turn.
///
/// Without this two conversations ping-pong the same file — each write
/// invalidates the other's read fingerprint, so every bounce costs a model round
/// just to be told "read it again". The lease self-heals: once the other
/// conversation finishes its turn (or its lease expires) the write goes through.
fn other_writer_reason(
    target: &WorkspaceTarget,
    state: &ToolState,
    path: &str,
) -> Option<String> {
    let root = target.local_path()?;
    let (other, secs) = crate::workspace::project_gate::other_active_writer(
        root,
        path,
        &state.scope,
        crate::workspace::project_gate::EDIT_LEASE,
    )?;
    let tail: String = other
        .chars()
        .skip(other.chars().count().saturating_sub(8))
        .collect();
    Some(crate::trf!(
        "{path} 正由另一对话（…{tail}）修改（{secs} 秒前刚写入）。本次修改已拒绝，避免两边互相覆盖；请先做与该文件无关的部分，或等它这一轮结束后再改。",
        "{path} is being edited by another conversation (…{tail}, wrote it {secs}s ago). Refusing this write so the two do not overwrite each other; work on something else meanwhile and retry once that turn has finished.",
        path = path,
        tail = tail,
        secs = secs
    ))
}

fn parse_json_object(arguments: &str) -> Result<Value, String> {
    let value: Value = serde_json::from_str(arguments).map_err(|err| {
        crate::trf!(
            "工具参数不是有效 JSON：{err}",
            "Tool arguments are not valid JSON: {err}"
        )
    })?;
    if !value.is_object() {
        return Err(crate::ui::i18n::tr(
            "工具参数必须是 JSON 对象",
            "Tool arguments must be a JSON object",
        )
        .to_string());
    }
    Ok(value)
}

fn required_path(value: &Value) -> Result<String, String> {
    value
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(str::to_string)
        .ok_or_else(|| crate::ui::i18n::tr("缺少 path 参数", "Missing path argument").to_string())
}

fn parse_line_number(value: Option<&Value>, key: &str) -> Result<Option<usize>, String> {
    let parsed = match value {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Number(number)) => number.as_u64().map(|n| n as usize),
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            trimmed.parse::<usize>().ok()
        }
        _ => None,
    };
    match parsed {
        Some(0) => Err(crate::trf!(
            "{key} 必须是从 1 开始的行号（1-based）",
            "{key} must be a 1-based line number (starting at 1)"
        )),
        Some(number) => Ok(Some(number)),
        None => Err(crate::trf!(
            "{key} 必须是正整数",
            "{key} must be a positive integer"
        )),
    }
}

#[derive(Debug)]
struct ReadArgs {
    path: String,
    start_line: Option<usize>,
    end_line: Option<usize>,
}

fn parse_read_args(arguments: &str) -> Result<ReadArgs, String> {
    let value = parse_json_object(arguments)?;
    let path = required_path(&value)?;
    let start_line = parse_line_number(value.get("start_line"), "start_line")?;
    let end_line = parse_line_number(value.get("end_line"), "end_line")?;
    if let (Some(start), Some(end)) = (start_line, end_line) {
        if end < start {
            return Err(crate::ui::i18n::tr(
                "end_line 必须大于等于 start_line",
                "end_line must be greater than or equal to start_line",
            )
            .to_string());
        }
    }
    Ok(ReadArgs {
        path,
        start_line,
        end_line,
    })
}

/// Outcome of a `read_file` call: the text sent back to the model plus the
/// line range it covers (drives the compact `L55-124` summary line).
#[derive(Clone, Debug)]
pub struct ReadOutcome {
    pub path: String,
    pub text: String,
    pub start_line: usize,
    pub end_line: usize,
    pub total_lines: usize,
}

/// Read a file (or a line range of it). Returns at most ~`MAX_READ_CHARS`
/// characters of content; chunked reads carry a header with range/totals and a
/// footer telling the caller how to fetch the next chunk.
pub fn read_file(target: &WorkspaceTarget, arguments: &str, state: &mut ToolState) -> String {
    match read_file_detailed(target, arguments, state) {
        Ok(outcome) => outcome.text,
        Err(err) => format!("Error: {err}"),
    }
}

/// Like [`read_file`] but reports the covered line range and keeps errors
/// separate from the text.
pub fn read_file_detailed(
    target: &WorkspaceTarget,
    arguments: &str,
    state: &mut ToolState,
) -> Result<ReadOutcome, String> {
    let args = parse_read_args(arguments)?;
    let file = target.read_text_file(&args.path)?;
    let content = file.content;
    let path = args.path.as_str();
    // Remember the version the model is about to see; a later write/edit in
    // this conversation is only allowed while the file still matches it.
    record_seen(state, target, path, &content);
    let total_chars = content.chars().count();
    if content.is_empty() {
        state.mark_read(path, 1, 1, 0);
        return Ok(ReadOutcome {
            path: path.to_string(),
            text: crate::ui::i18n::tr("（空文件）", "(empty file)").to_string(),
            start_line: 1,
            end_line: 1,
            total_lines: 0,
        });
    }
    let lines: Vec<&str> = content.split_inclusive('\n').collect();
    let total_lines = lines.len();
    let start = args.start_line.unwrap_or(1);
    if start > total_lines {
        return Err(crate::trf!(
            "start_line {start} 超出范围（{path} 共 {total_lines} 行）",
            "start_line {start} is out of range ({path} has {total_lines} lines)",
            start = start,
            path = path,
            total_lines = total_lines
        ));
    }
    let want_end = args.end_line.unwrap_or(total_lines).min(total_lines);
    if want_end < start {
        return Err(crate::ui::i18n::tr(
            "end_line 必须大于等于 start_line",
            "end_line must be greater than or equal to start_line",
        )
        .to_string());
    }

    let mut last = start;
    let mut used = 0usize;
    let mut mid_line_truncated = false;
    for line_no in start..=want_end {
        let line_chars = lines[line_no - 1].chars().count();
        if line_no == start {
            if line_chars > MAX_READ_CHARS {
                mid_line_truncated = true;
                used = MAX_READ_CHARS;
                last = line_no;
                break;
            }
            used = line_chars;
            last = line_no;
            continue;
        }
        if used + line_chars > MAX_READ_CHARS {
            break;
        }
        used += line_chars;
        last = line_no;
    }
    let chunk: String = if mid_line_truncated {
        lines[start - 1].chars().take(MAX_READ_CHARS).collect()
    } else {
        lines[start - 1..last].concat()
    };

    if !mid_line_truncated {
        state.mark_read(path, start, last, total_lines);
    }
    if !mid_line_truncated && start == 1 && last == total_lines {
        return Ok(ReadOutcome {
            path: path.to_string(),
            text: chunk,
            start_line: start,
            end_line: last,
            total_lines,
        });
    }

    let mut out = String::new();
    out.push_str(&crate::trf!(
        "[read_file] {path}：第 {start}-{last} 行 / 共 {total_lines} 行（全文件 {total_chars} 字符）",
        "[read_file] {path}: lines {start}-{last} of {total_lines} ({total_chars} chars total)",
        path = path,
        start = start,
        last = last,
        total_lines = total_lines,
        total_chars = total_chars
    ));
    out.push_str("\n----- BEGIN CONTENT -----\n");
    out.push_str(&chunk);
    if !chunk.ends_with('\n') {
        out.push('\n');
    }
    out.push_str("----- END CONTENT -----\n");
    if mid_line_truncated {
        out.push_str(&crate::trf!(
            "第 {last} 行单行超过 {max} 字符，仅返回前 {max} 字符。请用 edit_file 对该文件做局部替换。",
            "Line {last} exceeds {max} chars; only the first {max} chars are shown. Use edit_file for targeted changes to this file.",
            last = last,
            max = MAX_READ_CHARS
        ));
        out.push('\n');
    } else if last < total_lines {
        let next = last + 1;
        let remaining = total_lines - last;
        out.push_str(&crate::trf!(
            "… 还有 {remaining} 行未显示。继续读取请调用 read_file，参数：{{\"path\":\"{path}\",\"start_line\":{next}}}（可选 end_line）。",
            "… {remaining} more lines not shown. Continue with read_file arguments {{\"path\":\"{path}\",\"start_line\":{next}}} (optional end_line).",
            remaining = remaining,
            path = path,
            next = next
        ));
        out.push('\n');
    }
    out.push_str(&crate::ui::i18n::tr(
        "提示：大文件请用 edit_file 局部替换，不要用 write_file 整文件覆盖。",
        "Tip: for large files use edit_file for targeted replacements instead of overwriting with write_file.",
    ));
    Ok(ReadOutcome {
        path: path.to_string(),
        text: out,
        start_line: start,
        end_line: last,
        total_lines,
    })
}

/// `(added, removed)` line counts of an `edit_file` call without touching disk
/// (used for the pending-confirmation summary line).
pub fn edit_diff_stats(arguments: &str) -> (usize, usize) {
    match parse_edit_args(arguments) {
        Ok(args) => line_diff_stats(&args.old_text, &args.new_text),
        Err(_) => (0, 0),
    }
}

/// Line-level `(added, removed)` counts between two snippets. Large blocks
/// fall back to a cheap line-count comparison instead of an LCS table.
pub fn line_diff_stats(old: &str, new: &str) -> (usize, usize) {
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    if old_lines.is_empty() {
        return (new_lines.len(), 0);
    }
    if new_lines.is_empty() {
        return (0, old_lines.len());
    }
    match lcs_table(&old_lines, &new_lines) {
        Some(table) => {
            let common = table[0] as usize;
            (new_lines.len() - common, old_lines.len() - common)
        }
        None => (new_lines.len(), old_lines.len()),
    }
}

/// LCS length table of two line sequences, or `None` when the table would be
/// too large to build (callers then fall back to a coarse comparison).
fn lcs_table(old_lines: &[&str], new_lines: &[&str]) -> Option<Vec<u32>> {
    const MAX_CELLS: usize = 400_000;
    if old_lines.len().saturating_mul(new_lines.len()) > MAX_CELLS {
        return None;
    }
    let cols = new_lines.len() + 1;
    let mut table = vec![0u32; (old_lines.len() + 1) * cols];
    for i in (0..old_lines.len()).rev() {
        for j in (0..new_lines.len()).rev() {
            table[i * cols + j] = if old_lines[i] == new_lines[j] {
                table[(i + 1) * cols + j + 1] + 1
            } else {
                table[(i + 1) * cols + j].max(table[i * cols + j + 1])
            };
        }
    }
    Some(table)
}

/// Unchanged lines kept before / after a change in a diff preview.
const DIFF_CONTEXT_LINES: usize = 2;
/// Maximum lines shown in the diff preview of one edit.
pub const DIFF_PREVIEW_MAX_LINES: usize = 80;
/// Maximum characters kept per line of a diff preview (minified files would
/// otherwise blow up the panel).
const DIFF_PREVIEW_MAX_COLS: usize = 200;

/// Unified-diff style preview of replacing `old` with `new`, so the chat shows
/// what actually changed instead of a character-count summary: unchanged lines
/// are prefixed with a space, removed lines with `-`, added lines with `+`.
/// Long unchanged runs collapse into an omission marker and the whole preview
/// is capped at `max_lines`.
pub fn diff_preview(old: &str, new: &str, max_lines: usize) -> String {
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    let mut ops: Vec<(char, &str)> = Vec::new();
    match lcs_table(&old_lines, &new_lines) {
        Some(table) => {
            let cols = new_lines.len() + 1;
            let (mut i, mut j) = (0usize, 0usize);
            while i < old_lines.len() && j < new_lines.len() {
                if old_lines[i] == new_lines[j] {
                    ops.push((' ', old_lines[i]));
                    i += 1;
                    j += 1;
                } else if table[(i + 1) * cols + j] >= table[i * cols + j + 1] {
                    ops.push(('-', old_lines[i]));
                    i += 1;
                } else {
                    ops.push(('+', new_lines[j]));
                    j += 1;
                }
            }
            for line in &old_lines[i..] {
                ops.push(('-', line));
            }
            for line in &new_lines[j..] {
                ops.push(('+', line));
            }
        }
        None => {
            // Too large for a line-level table: show the removal, then the
            // addition, and let the line cap trim the result.
            for line in &old_lines {
                ops.push(('-', line));
            }
            for line in &new_lines {
                ops.push(('+', line));
            }
        }
    }

    // Nothing changed (a no-op edit): no preview to show.
    if !ops.iter().any(|(kind, _)| *kind != ' ') {
        return String::new();
    }

    // Only keep unchanged lines close to a change.
    let mut keep = vec![false; ops.len()];
    for (index, (kind, _)) in ops.iter().enumerate() {
        if *kind == ' ' {
            continue;
        }
        let start = index.saturating_sub(DIFF_CONTEXT_LINES);
        let end = (index + DIFF_CONTEXT_LINES + 1).min(ops.len());
        for flag in &mut keep[start..end] {
            *flag = true;
        }
    }

    let mut lines: Vec<String> = Vec::new();
    let mut skipped = 0usize;
    let mut truncated = 0usize;
    for (index, (kind, text)) in ops.iter().enumerate() {
        if !keep[index] {
            skipped += 1;
            continue;
        }
        if skipped > 0 {
            push_diff_line(
                &mut lines,
                &crate::trf!(
                    "… 省略 {skipped} 行未变内容",
                    "… {skipped} unchanged lines",
                    skipped = skipped
                ),
                max_lines,
                &mut truncated,
            );
            skipped = 0;
        }
        push_diff_line(
            &mut lines,
            &format!("{kind}{}", clip_diff_line(text)),
            max_lines,
            &mut truncated,
        );
    }
    if skipped > 0 {
        push_diff_line(
            &mut lines,
            &crate::trf!(
                "… 省略 {skipped} 行未变内容",
                "… {skipped} unchanged lines",
                skipped = skipped
            ),
            max_lines,
            &mut truncated,
        );
    }
    if truncated > 0 {
        lines.push(crate::trf!(
            "… 还有 {truncated} 行未显示",
            "… {truncated} more lines",
            truncated = truncated
        ));
    }
    lines.join("\n")
}

/// Append one diff preview line, counting the ones dropped by the cap.
fn push_diff_line(lines: &mut Vec<String>, line: &str, max_lines: usize, truncated: &mut usize) {
    if lines.len() < max_lines {
        lines.push(line.to_string());
    } else {
        *truncated += 1;
    }
}

/// Clip one diff line to `DIFF_PREVIEW_MAX_COLS` characters.
fn clip_diff_line(line: &str) -> String {
    let mut out = String::new();
    for (index, ch) in line.chars().enumerate() {
        if index >= DIFF_PREVIEW_MAX_COLS {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

pub fn parse_write_args(arguments: &str) -> Result<(String, String), String> {
    let value = parse_json_object(arguments)?;
    let path = required_path(&value)?;
    let content = value
        .get("content")
        .and_then(Value::as_str)
        .ok_or_else(|| crate::ui::i18n::tr("缺少 content 参数", "Missing content argument").to_string())?
        .to_string();
    Ok((path, content))
}

/// Reject a short `write_file` over a large existing file that has not been
/// read completely; this is what used to wipe the unread tail of big files.
pub fn write_block_reason(
    target: &WorkspaceTarget,
    path: &str,
    content: &str,
    state: &ToolState,
) -> Option<String> {
    let existing = target.read_text_file(path).ok()?;
    let existing_chars = existing.content.chars().count();
    if existing_chars <= MAX_READ_CHARS {
        return None;
    }
    let new_chars = content.chars().count();
    if new_chars >= existing_chars || state.is_fully_read(path) {
        return None;
    }
    Some(crate::trf!(
        "Error: {path} 现有 {existing_chars} 字符（超过单次读取上限 {max} 字符），本次 write_file 只有 {new_chars} 字符，且该文件尚未被完整读取；为避免截断清空后半段，已拒绝覆盖。请先用 read_file 的 start_line/end_line 分段读完全文，或改用 edit_file 做局部替换。",
        "Error: {path} currently has {existing_chars} chars (above the {max}-char read limit) but this write_file has only {new_chars} chars and the file has not been read in full. Refusing to overwrite to avoid truncating the rest of the file. Read all lines with read_file (start_line/end_line) first, or use edit_file for targeted replacements.",
        path = path,
        existing_chars = existing_chars,
        max = MAX_READ_CHARS,
        new_chars = new_chars
    ))
}

#[derive(Debug)]
struct EditArgs {
    path: String,
    old_text: String,
    new_text: String,
    replace_all: bool,
}

fn parse_edit_args(arguments: &str) -> Result<EditArgs, String> {
    let value = parse_json_object(arguments)?;
    let path = required_path(&value)?;
    let old_text = value
        .get("old_text")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            crate::ui::i18n::tr(
                "缺少 old_text 参数（字符串）",
                "Missing old_text argument (string)",
            )
            .to_string()
        })?
        .to_string();
    if old_text.is_empty() {
        return Err(crate::ui::i18n::tr("old_text 不能为空", "old_text cannot be empty").to_string());
    }
    let new_text = value
        .get("new_text")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            crate::ui::i18n::tr(
                "缺少 new_text 参数（字符串，可为空）",
                "Missing new_text argument (string, may be empty)",
            )
            .to_string()
        })?
        .to_string();
    let replace_all = match value.get("replace_all") {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::String(text)) => text.eq_ignore_ascii_case("true"),
        _ => false,
    };
    Ok(EditArgs {
        path,
        old_text,
        new_text,
        replace_all,
    })
}

struct ComputedEdit {
    path: String,
    replacements: usize,
    added: usize,
    removed: usize,
    new_content: String,
    /// The file content the replacement was computed against (for the
    /// concurrency check under the lock).
    base_content: String,
    /// Unified-diff style preview of the replaced snippet.
    diff: String,
}

/// Outcome of an `edit_file` call: the note sent back to the model plus the
/// changed line counts (drives the compact `+14 −1` summary line) and the diff
/// preview shown in the transcript.
#[derive(Clone, Debug)]
pub struct EditOutcome {
    pub path: String,
    pub note: String,
    pub added: usize,
    pub removed: usize,
    /// Unified-diff style preview of what changed (`-` removed, `+` added).
    pub diff: String,
}

fn compute_edit(target: &WorkspaceTarget, arguments: &str) -> Result<ComputedEdit, String> {
    let args = parse_edit_args(arguments)?;
    compute_edit_with_args(target, &args)
}

/// Compute the edit from already-parsed arguments, so the caller can take the
/// path lock before the file is read (read → check → write must be one step).
fn compute_edit_with_args(target: &WorkspaceTarget, args: &EditArgs) -> Result<ComputedEdit, String> {
    let file = target.read_text_file(&args.path)?;
    let content = file.content;
    let occurrences = content.match_indices(&args.old_text).count();
    if occurrences == 0 {
        return Err(crate::trf!(
            "在 {path} 中没有找到 old_text（需与文件内容逐字符一致，包括空白、缩进和换行）。请先 read_file 查看确切内容后再试。",
            "old_text was not found in {path} (it must match the file exactly, including whitespace, indentation and newlines). Read the file again with read_file and retry.",
            path = args.path
        ));
    }
    if occurrences > 1 && !args.replace_all {
        return Err(crate::trf!(
            "old_text 在 {path} 中匹配到 {occurrences} 处，无法确定替换哪一处。请提供更长的上下文使匹配唯一，或设置 \"replace_all\": true 替换全部。",
            "old_text matches {occurrences} places in {path}; include more surrounding context to make it unique, or set \"replace_all\": true to replace all.",
            path = args.path,
            occurrences = occurrences
        ));
    }
    let new_content = if args.replace_all {
        content.replace(&args.old_text, &args.new_text)
    } else {
        content.replacen(&args.old_text, &args.new_text, 1)
    };
    let (added, removed) = line_diff_stats(&args.old_text, &args.new_text);
    let diff = diff_preview(&args.old_text, &args.new_text, DIFF_PREVIEW_MAX_LINES);
    Ok(ComputedEdit {
        path: args.path.clone(),
        replacements: if args.replace_all { occurrences } else { 1 },
        added,
        removed,
        new_content,
        base_content: content,
        diff,
    })
}

/// Validate an `edit_file` call without touching disk (used for Ask-mode
/// confirmation); returns `(path, preview description)`.
pub fn check_edit_file(target: &WorkspaceTarget, arguments: &str) -> Result<(String, String), String> {
    let computed = compute_edit(target, arguments)?;
    let mut preview = crate::trf!(
        "等待确认编辑 {path}（替换 {replacements} 处，+{added} −{removed}）",
        "Waiting for approval to edit {path} ({replacements} replacement(s), +{added} −{removed})",
        path = computed.path,
        replacements = computed.replacements,
        added = computed.added,
        removed = computed.removed
    );
    if !computed.diff.is_empty() {
        preview.push('\n');
        preview.push_str(&computed.diff);
    }
    Ok((computed.path, preview))
}

/// Apply an exact replacement edit; returns `(path, result note)`.
pub fn edit_file(target: &WorkspaceTarget, arguments: &str) -> Result<(String, String), String> {
    let outcome = edit_file_detailed(target, arguments)?;
    Ok((outcome.path, outcome.note))
}

/// Like [`edit_file`] but also reports the changed line counts and the diff
/// preview of the replacement.
pub fn edit_file_detailed(target: &WorkspaceTarget, arguments: &str) -> Result<EditOutcome, String> {
    let mut state = ToolState::default();
    edit_file_detailed_in(target, arguments, &mut state)
}

/// Like [`edit_file_detailed`], but serialised against other conversations:
/// read → concurrency check → write run under the per-path lock, and the write
/// is refused when the file changed since this conversation last read it.
pub fn edit_file_detailed_in(
    target: &WorkspaceTarget,
    arguments: &str,
    state: &mut ToolState,
) -> Result<EditOutcome, String> {
    let args = parse_edit_args(arguments)?;
    let _lock = lock_target(target, &args.path);
    if let Some(reason) = other_writer_reason(target, state, &args.path) {
        return Err(reason);
    }
    let computed = compute_edit_with_args(target, &args)?;
    if let Some(reason) = stale_reason(state, target, &computed.path, &computed.base_content) {
        // The model has to re-read before retrying: drop the stale fingerprint.
        forget_seen(state, target, &computed.path);
        return Err(reason);
    }
    note_checkpoint_before_write(target, state, &computed.path);
    target.write_text_file(&computed.path, &computed.new_content)?;
    state.invalidate(&computed.path);
    record_seen(state, target, &computed.path, &computed.new_content);
    record_edit_in(target, state, &computed.path);
    let note = crate::trf!(
        "已编辑 {path}：替换 {replacements} 处（+{added} −{removed}）",
        "Edited {path}: {replacements} replacement(s) (+{added} −{removed})",
        path = computed.path,
        replacements = computed.replacements,
        added = computed.added,
        removed = computed.removed
    );
    Ok(EditOutcome {
        path: computed.path,
        note,
        added: computed.added,
        removed: computed.removed,
        diff: computed.diff,
    })
}

/// Outcome of a `write_file` tool call.
#[derive(Clone, Debug)]
pub struct WriteOutcome {
    pub path: String,
    pub note: String,
    pub added: usize,
    pub removed: usize,
    pub chars: usize,
    /// The content that was written (drives the transcript preview).
    pub content: String,
}

/// Apply a whole-file `write_file` under the same concurrency rules as
/// [`edit_file_detailed_in`]: the truncation guard runs first, then the
/// per-path lock, then the "did someone else change it" check, then an atomic
/// write.
pub fn write_file_tool(
    target: &WorkspaceTarget,
    arguments: &str,
    state: &mut ToolState,
) -> Result<WriteOutcome, String> {
    let (path, content) = parse_write_args(arguments)?;
    if let Some(reason) = write_block_reason(target, &path, &content, state) {
        return Err(strip_error_prefix(reason));
    }
    let _lock = lock_target(target, &path);
    if let Some(reason) = other_writer_reason(target, state, &path) {
        return Err(reason);
    }
    let existing = target
        .read_text_file(&path)
        .map(|file| file.content)
        .unwrap_or_default();
    if let Some(reason) = stale_reason(state, target, &path, &existing) {
        forget_seen(state, target, &path);
        return Err(reason);
    }
    let (added, removed) = line_diff_stats(&existing, &content);
    note_checkpoint_before_write(target, state, &path);
    target.write_text_file(&path, &content)?;
    state.mark_written(&path);
    record_seen(state, target, &path, &content);
    record_edit_in(target, state, &path);
    let chars = content.chars().count();
    let note = crate::trf!(
        "已写入 {path}（{} 字符）",
        "Wrote {path} ({} chars)",
        chars
    );
    Ok(WriteOutcome {
        path,
        note,
        added,
        removed,
        chars,
        content,
    })
}

/// `write_block_reason` already carries the `Error: ` prefix used in tool
/// results; callers that wrap errors themselves would double it.
fn strip_error_prefix(reason: String) -> String {
    reason
        .strip_prefix("Error: ")
        .map(str::to_string)
        .unwrap_or(reason)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aiapp-tools-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn tool_names(tools: &[Value]) -> Vec<String> {
        tools
            .iter()
            .filter_map(|tool| {
                tool.get("function")
                    .and_then(|function| function.get("name"))
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .collect()
    }

    #[test]
    fn tool_definitions_gate_write_tools_and_expose_paging() {
        let read_only = tool_definitions(PermissionMode::ReadOnly, ChatMode::Edit);
        let names = tool_names(&read_only);
        assert!(names.contains(&"read_file".to_string()));
        assert!(!names.contains(&"write_file".to_string()));
        assert!(!names.contains(&"edit_file".to_string()));

        let writable = tool_definitions(PermissionMode::AutoEdit, ChatMode::Edit);
        let names = tool_names(&writable);
        assert!(names.contains(&"edit_file".to_string()));
        assert!(names.contains(&"write_file".to_string()));
        let read_tool = writable
            .iter()
            .find(|tool| tool["function"]["name"] == "read_file")
            .unwrap();
        let properties = &read_tool["function"]["parameters"]["properties"];
        assert!(properties.get("start_line").is_some());
        assert!(properties.get("end_line").is_some());

        let plan = tool_definitions(PermissionMode::FullAccess, ChatMode::Plan);
        assert!(tool_names(&plan).contains(&"edit_file".to_string()));
        assert!(tool_names(&plan).contains(&"write_file".to_string()));

        // 问答 stays read-only whatever permission is stored.
        let ask = tool_definitions(PermissionMode::FullAccess, ChatMode::Ask);
        assert!(!tool_names(&ask).contains(&"edit_file".to_string()));
        assert!(!tool_names(&ask).contains(&"write_file".to_string()));
    }

    #[test]
    fn read_file_pages_large_file_and_guards_short_overwrite() {
        let root = temp_dir("page");
        let total_lines = 2200usize;
        let mut content = String::new();
        for i in 1..=total_lines {
            content.push_str(&format!("line-{i:04}-0123456789abcdefghij\n"));
        }
        assert!(content.chars().count() > MAX_READ_CHARS * 2);
        workspace::write_text_file(&root, "big.rs", &content).unwrap();
        let target = WorkspaceTarget::local(root.clone());

        let mut state = ToolState::default();
        let first = read_file(&target, r#"{"path":"big.rs"}"#, &mut state);
        assert!(first.contains("[read_file]"));
        assert!(first.contains("start_line"));
        assert!(!state.is_fully_read("big.rs"));
        assert!(write_block_reason(&target, "big.rs", "short", &state).is_some());

        let begin = "----- BEGIN CONTENT -----\n";
        let end = "----- END CONTENT -----\n";
        let mut collected = String::new();
        let mut start = 1usize;
        let mut pages = 0usize;
        loop {
            let args = format!(r#"{{"path":"big.rs","start_line":{start}}}"#);
            let out = read_file(&target, &args, &mut state);
            let content_start = out.find(begin).unwrap() + begin.len();
            let content_end = out.find(end).unwrap();
            collected.push_str(&out[content_start..content_end]);
            pages += 1;
            let header = out.lines().next().unwrap();
            let last: usize = header
                .split('-')
                .nth(1)
                .unwrap()
                .split(' ')
                .next()
                .unwrap()
                .parse()
                .unwrap();
            if last >= total_lines {
                break;
            }
            start = last + 1;
            assert!(pages < 10);
        }
        assert_eq!(collected, content);
        assert!(pages >= 2);
        assert!(state.is_fully_read("big.rs"));
        assert!(write_block_reason(&target, "big.rs", "short", &state).is_none());
        assert!(write_block_reason(&target, "big.rs", &content, &state).is_none());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn read_file_line_range_and_small_file_passthrough() {
        let root = temp_dir("range");
        workspace::write_text_file(&root, "small.txt", "a\nb\nc\nd\n").unwrap();
        let target = WorkspaceTarget::local(root.clone());
        let mut state = ToolState::default();
        assert_eq!(
            read_file(&target, r#"{"path":"small.txt"}"#, &mut state),
            "a\nb\nc\nd\n"
        );
        assert!(state.is_fully_read("small.txt"));

        let mut partial = ToolState::default();
        let out = read_file(
            &target,
            r#"{"path":"small.txt","start_line":2,"end_line":3}"#,
            &mut partial,
        );
        assert!(out.contains("第 2-3 行") || out.contains("lines 2-3 of 4"));
        assert!(out.contains("b\nc\n"));
        assert!(!partial.is_fully_read("small.txt"));
        assert!(write_block_reason(&target, "small.txt", "x", &partial).is_none());

        let bad = read_file(&target, r#"{"path":"small.txt","start_line":9}"#, &mut partial);
        assert!(bad.starts_with("Error:"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn edit_file_requires_unique_match_and_preserves_exact_text() {
        let root = temp_dir("edit");
        workspace::write_text_file(&root, "src/a.rs", "alpha\nbeta\nalpha\n").unwrap();
        let target = WorkspaceTarget::local(root.clone());
        let ambiguous = edit_file(
            &target,
            r#"{"path":"src/a.rs","old_text":"alpha","new_text":"x"}"#,
        )
        .unwrap_err();
        assert!(ambiguous.contains('2'));
        assert_eq!(
            fs::read_to_string(root.join("src/a.rs")).unwrap(),
            "alpha\nbeta\nalpha\n"
        );

        let (path, note) = edit_file(
            &target,
            r#"{"path":"src/a.rs","old_text":"alpha","new_text":"x","replace_all":true}"#,
        )
        .unwrap();
        assert_eq!(path, "src/a.rs");
        assert!(note.contains('2'));
        assert_eq!(
            fs::read_to_string(root.join("src/a.rs")).unwrap(),
            "x\nbeta\nx\n"
        );

        let missing = edit_file(
            &target,
            r#"{"path":"src/a.rs","old_text":"nope","new_text":"y"}"#,
        )
        .unwrap_err();
        assert!(missing.contains("old_text"));

        let empty = edit_file(
            &target,
            r#"{"path":"src/a.rs","old_text":"","new_text":"y"}"#,
        )
        .unwrap_err();
        assert!(!empty.is_empty());

        let (_, preview) = check_edit_file(
            &target,
            r#"{"path":"src/a.rs","old_text":"x\nbeta\nx\n","new_text":"merged\n"}"#,
        )
        .unwrap();
        assert!(preview.contains("src/a.rs"));
        edit_file(
            &target,
            r#"{"path":"src/a.rs","old_text":"x\nbeta\nx\n","new_text":"merged\n"}"#,
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(root.join("src/a.rs")).unwrap(),
            "merged\n"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn mid_line_truncation_is_reported() {
        let root = temp_dir("longline");
        let content = "x".repeat(MAX_READ_CHARS + 100);
        workspace::write_text_file(&root, "min.js", &content).unwrap();
        let target = WorkspaceTarget::local(root.clone());
        let mut state = ToolState::default();
        let out = read_file(&target, r#"{"path":"min.js"}"#, &mut state);
        assert!(out.contains("BEGIN CONTENT"));
        assert!(out.contains("edit_file"));
        assert!(!state.is_fully_read("min.js"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn line_diff_stats_counts_added_and_removed_lines() {
        assert_eq!(line_diff_stats("", "a\nb\n"), (2, 0));
        assert_eq!(line_diff_stats("a\nb\n", "a\nb\n"), (0, 0));
        assert_eq!(line_diff_stats("a\nb\nc\n", "a\nB\nc\nd\n"), (2, 1));
        assert_eq!(line_diff_stats("one\ntwo\n", "one\ntwo\nthree\nfour\n"), (2, 0));
    }

    #[test]
    fn read_file_detailed_reports_the_covered_range() {
        let root = temp_dir("range-detail");
        workspace::write_text_file(&root, "src/a.rs", "l1\nl2\nl3\nl4\nl5\n").unwrap();
        let target = WorkspaceTarget::local(root.clone());
        let mut state = ToolState::default();

        let full = read_file_detailed(&target, r#"{"path":"src/a.rs"}"#, &mut state).unwrap();
        assert_eq!(full.path, "src/a.rs");
        assert_eq!(
            (full.start_line, full.end_line, full.total_lines),
            (1, 5, 5)
        );

        let part = read_file_detailed(
            &target,
            r#"{"path":"src/a.rs","start_line":2,"end_line":4}"#,
            &mut state,
        )
        .unwrap();
        assert_eq!((part.start_line, part.end_line), (2, 4));
        assert!(part.text.contains("l2"));

        let err =
            read_file_detailed(&target, r#"{"path":"src/a.rs","start_line":99}"#, &mut state)
                .unwrap_err();
        assert!(err.contains("99"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn edit_file_detailed_and_diff_stats_report_changed_lines() {
        let root = temp_dir("edit-detail");
        workspace::write_text_file(&root, "src/a.rs", "alpha\nbeta\ngamma\n").unwrap();
        let target = WorkspaceTarget::local(root.clone());
        let arguments = r#"{"path":"src/a.rs","old_text":"beta\ngamma\n","new_text":"beta\nGAMMA\ndelta\n"}"#;

        assert_eq!(edit_diff_stats(arguments), (2, 1));

        let outcome = edit_file_detailed(&target, arguments).unwrap();
        assert_eq!(outcome.path, "src/a.rs");
        assert_eq!((outcome.added, outcome.removed), (2, 1));
        assert!(outcome.note.contains("src/a.rs"));
        assert_eq!(
            outcome.diff.lines().collect::<Vec<_>>(),
            vec![" beta", "-gamma", "+GAMMA", "+delta"]
        );
        assert_eq!(
            fs::read_to_string(root.join("src/a.rs")).unwrap(),
            "alpha\nbeta\nGAMMA\ndelta\n"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn edit_from_a_second_conversation_is_rejected_when_the_file_changed() {
        let root = temp_dir("cas-edit");
        workspace::write_text_file(&root, "a.txt", "alpha\nbeta\n").unwrap();
        let target = WorkspaceTarget::local(root.clone());

        // Two conversations both read the same version.
        let mut a = ToolState::with_scope("conv-a");
        let mut b = ToolState::with_scope("conv-b");
        read_file(&target, r#"{"path":"a.txt"}"#, &mut a);
        read_file(&target, r#"{"path":"a.txt"}"#, &mut b);

        // B edits one line and succeeds.
        let ok = edit_file_detailed_in(
            &target,
            r#"{"path":"a.txt","old_text":"beta","new_text":"BETA"}"#,
            &mut b,
        )
        .unwrap();
        assert_eq!(ok.path, "a.txt");

        // A's edit still matches `alpha`, but the file is no longer the version
        // A read — it is refused instead of silently building on B's change.
        let err = edit_file_detailed_in(
            &target,
            r#"{"path":"a.txt","old_text":"alpha","new_text":"ALPHA"}"#,
            &mut a,
        )
        .unwrap_err();
        assert!(err.contains("a.txt"), "unexpected error: {err}");
        assert_eq!(
            fs::read_to_string(root.join("a.txt")).unwrap(),
            "alpha\nBETA\n"
        );

        // After re-reading, the same edit goes through.
        read_file(&target, r#"{"path":"a.txt"}"#, &mut a);
        edit_file_detailed_in(
            &target,
            r#"{"path":"a.txt","old_text":"alpha","new_text":"ALPHA"}"#,
            &mut a,
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(root.join("a.txt")).unwrap(),
            "ALPHA\nBETA\n"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn write_file_tool_refuses_a_stale_overwrite_from_another_conversation() {
        let root = temp_dir("cas-write");
        workspace::write_text_file(&root, "a.txt", "v1").unwrap();
        let target = WorkspaceTarget::local(root.clone());

        let mut a = ToolState::with_scope("conv-a");
        let mut b = ToolState::with_scope("conv-b");
        read_file(&target, r#"{"path":"a.txt"}"#, &mut a);
        read_file(&target, r#"{"path":"a.txt"}"#, &mut b);

        // B overwrites with v2.
        let ok = write_file_tool(
            &target,
            r#"{"path":"a.txt","content":"v2"}"#,
            &mut b,
        )
        .unwrap();
        assert_eq!(ok.path, "a.txt");
        assert_eq!(ok.chars, 2);

        // A's whole-file overwrite was based on v1: refused, v2 survives.
        let err = write_file_tool(
            &target,
            r#"{"path":"a.txt","content":"v3-from-a"}"#,
            &mut a,
        )
        .unwrap_err();
        assert!(err.contains("a.txt"), "unexpected error: {err}");
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "v2");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn write_file_tool_then_edit_in_the_same_conversation_keeps_working() {
        let root = temp_dir("cas-own");
        let target = WorkspaceTarget::local(root.clone());
        let mut state = ToolState::with_scope("conv-solo");

        // A brand-new file: no fingerprint yet, the write is allowed and
        // records the new version.
        write_file_tool(&target, r#"{"path":"new.txt","content":"one\n"}"#, &mut state).unwrap();
        // A second write from the same conversation sees its own version.
        write_file_tool(&target, r#"{"path":"new.txt","content":"one\ntwo\n"}"#, &mut state)
            .unwrap();
        // And an edit right after works against that version.
        let outcome = edit_file_detailed_in(
            &target,
            r#"{"path":"new.txt","old_text":"two","new_text":"TWO"}"#,
            &mut state,
        )
        .unwrap();
        assert_eq!(outcome.path, "new.txt");
        assert_eq!(
            fs::read_to_string(root.join("new.txt")).unwrap(),
            "one\nTWO\n"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn edit_is_refused_while_another_active_conversation_owns_the_file() {
        let _serial = crate::workspace::project_gate::ACTIVE_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let root = temp_dir("lease-edit");
        workspace::write_text_file(&root, "a.txt", "alpha\n").unwrap();
        let target = WorkspaceTarget::local(root.clone());

        // Another conversation is mid-turn and has just written the file.
        crate::workspace::project_gate::set_active_scopes(["conv-busy-1".to_string()]);
        crate::workspace::project_gate::record_edit(&root, "a.txt", "conv-busy-1");

        let mut mine = ToolState::with_scope("conv-mine");
        read_file(&target, r#"{"path":"a.txt"}"#, &mut mine);
        let err = edit_file_detailed_in(
            &target,
            r#"{"path":"a.txt","old_text":"alpha","new_text":"ALPHA"}"#,
            &mut mine,
        )
        .unwrap_err();
        assert!(err.contains("a.txt"), "unexpected error: {err}");
        assert!(
            err.contains("另一对话") || err.contains("another conversation"),
            "the reason must name the other conversation: {err}"
        );
        // Nothing was written.
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "alpha\n");

        // The other conversation finished its turn: the edit goes through.
        crate::workspace::project_gate::set_active_scopes(Vec::<String>::new());
        edit_file_detailed_in(
            &target,
            r#"{"path":"a.txt","old_text":"alpha","new_text":"ALPHA"}"#,
            &mut mine,
        )
        .unwrap();
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "ALPHA\n");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn diff_preview_shows_changed_lines_with_context() {
        let old = "alpha\nbeta\ngamma\ndelta\nepsilon\n";
        let new = "alpha\nbeta\nGAMMA\ndelta\nepsilon\n";
        let diff = diff_preview(old, new, DIFF_PREVIEW_MAX_LINES);
        assert_eq!(
            diff.lines().collect::<Vec<_>>(),
            vec![
                " alpha",
                " beta",
                "-gamma",
                "+GAMMA",
                " delta",
                " epsilon"
            ]
        );
        // Nothing changed: nothing to show.
        assert!(diff_preview(old, old, DIFF_PREVIEW_MAX_LINES).is_empty());
        // Pure insertion.
        let inserted = diff_preview("a\nb\n", "a\nnew\nb\n", DIFF_PREVIEW_MAX_LINES);
        assert_eq!(
            inserted.lines().collect::<Vec<_>>(),
            vec![" a", "+new", " b"]
        );
    }

    #[test]
    fn diff_preview_collapses_long_context_and_caps_lines() {
        let old: String = (1..=40).map(|i| format!("line-{i}\n")).collect();
        let new = old.replace("line-20\n", "line-20-changed\n");
        let diff = diff_preview(&old, &new, DIFF_PREVIEW_MAX_LINES);
        let lines: Vec<&str> = diff.lines().collect();
        assert!(lines.contains(&"-line-20"));
        assert!(lines.contains(&"+line-20-changed"));
        assert!(!lines.contains(&" line-1"));
        assert!(lines.iter().any(|line| line.starts_with('…')));

        let huge_old: String = (1..=400).map(|i| format!("old-{i}\n")).collect();
        let huge_new: String = (1..=400).map(|i| format!("new-{i}\n")).collect();
        let capped = diff_preview(&huge_old, &huge_new, 10);
        let lines: Vec<&str> = capped.lines().collect();
        assert_eq!(lines.len(), 11);
        assert!(lines.last().unwrap().starts_with('…'));
    }

    /// 写工具 → 检查点 → 回滚 的端到端链路：写入前抓到的前镜像，就是「这一轮
    /// 之前」的内容；回滚能把文件（以及本轮新建的文件）恢复成那个样子。
    #[test]
    fn a_tool_write_is_captured_as_a_turn_checkpoint_and_can_be_rolled_back() {
        // 检查点落在 `config_dir()` 下：与临时改这个环境变量的测试串起来。
        let _guard = crate::core::prefs::lock_config_dir();
        let root = temp_dir("checkpoint");
        workspace::write_text_file(&root, "a.txt", "v0").unwrap();
        let target = WorkspaceTarget::local(root.clone());
        let mut state = ToolState::with_scope("conv-ckpt-e2e");
        crate::workspace::checkpoint::begin_turn(&root, "conv-ckpt-e2e", 7, "改 a.txt");

        read_file(&target, r#"{"path":"a.txt"}"#, &mut state);
        write_file_tool(&target, r#"{"path":"a.txt","content":"v1"}"#, &mut state).unwrap();
        write_file_tool(&target, r#"{"path":"b.txt","content":"new"}"#, &mut state).unwrap();
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "v1");

        let checkpoint = crate::workspace::checkpoint::end_turn(&root, "conv-ckpt-e2e", 7)
            .expect("写过文件的轮次应当留下检查点");
        assert_eq!(checkpoint.files.len(), 2);

        crate::workspace::checkpoint::rollback(&root, &checkpoint.id).unwrap();
        assert_eq!(
            fs::read_to_string(root.join("a.txt")).unwrap(),
            "v0",
            "回滚应当把文件恢复成这一轮动手之前的内容"
        );
        assert!(!root.join("b.txt").exists(), "本轮新建的文件应当被删除");
        let _ = fs::remove_dir_all(root);
    }
}
