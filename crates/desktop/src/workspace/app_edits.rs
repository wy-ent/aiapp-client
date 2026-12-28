//! 本应用自己改过哪些文件（内存登记）。
//!
//! 自动暂存（`prefs.auto_stage_ai`，默认开）要知道「这一轮 / 这条对话改了什么」才
//! 好把它们 `git add` 进暂存区。本地工作区那份记录已经落在磁盘上（
//! [`super::checkpoint`] 每轮的前镜像 + [`super::conv_branch`] 的影分支文件表），
//! 但远程工作区没有本地磁盘可写 —— 于是两边都再记一份在内存里，收尾时直接拿来用。
//!
//! 只记「工作区相对」路径（`app/src/main.rs`），怎样换算成仓库相对路径、归到哪个
//! 仓库由 `WorkspaceTarget::stage_workspace_files` 负责。进程退出就丢：它只服务于
//! 「刚落地的改动进暂存区」，不是可恢复的状态。

use std::collections::HashMap;
use std::sync::Mutex;

/// `(工作区标识, 对话 id)` → 改过的文件（工作区相对路径，去重、按先后顺序）。
static EDITS: Mutex<Option<HashMap<String, Vec<String>>>> = Mutex::new(None);

/// 登记表的 key：工作区标识 + 对话 id。对话 id 在项目之间已经唯一，再带上工作区
/// 标识（`project_key`）是为了让「同一个对话换了工作区」不会把旧路径算进新仓库。
fn key(workspace: &str, conv: &str) -> String {
    format!("{workspace}\u{1f}{conv}")
}

/// 登记本应用刚写过的文件（AI 写文件、编辑器保存都调这里）。
///
/// `workspace` 是 [`crate::workspace::target::WorkspaceTarget::project_key`]；
/// `rel` 是工作区相对路径。空路径 / 空对话 id 直接忽略。
pub fn note(workspace: &str, conv: &str, rel: &str) {
    let rel = rel.trim().trim_start_matches("./");
    if rel.is_empty() || conv.trim().is_empty() {
        return;
    }
    let Ok(mut guard) = EDITS.lock() else {
        return;
    };
    let map = guard.get_or_insert_with(HashMap::new);
    let files = map.entry(key(workspace, conv)).or_default();
    if !files.iter().any(|seen| seen == rel) {
        files.push(rel.to_string());
    }
}

/// 这个工作区里这条对话改过的文件（工作区相对路径，去重）。
pub fn files(workspace: &str, conv: &str) -> Vec<String> {
    if conv.trim().is_empty() {
        return Vec::new();
    }
    let Ok(guard) = EDITS.lock() else {
        return Vec::new();
    };
    guard
        .as_ref()
        .and_then(|map| map.get(&key(workspace, conv)))
        .cloned()
        .unwrap_or_default()
}

/// 丢掉这个对话的记录（丢弃改动、删掉对话时用，免得下一轮把旧文件又暂存回来）。
pub fn clear(workspace: &str, conv: &str) {
    if let Ok(mut guard) = EDITS.lock() {
        if let Some(map) = guard.as_mut() {
            map.remove(&key(workspace, conv));
        }
    }
}

/// 取出并清空这条对话的记录：回合收尾时调用一次，于是「登记表」里剩下的永远是
/// 「上一轮结束后又改过的文件」——用户手动取消暂存的旧文件不会被下一轮重新暂存。
pub fn take(workspace: &str, conv: &str) -> Vec<String> {
    if conv.trim().is_empty() {
        return Vec::new();
    }
    let Ok(mut guard) = EDITS.lock() else {
        return Vec::new();
    };
    guard
        .as_mut()
        .and_then(|map| map.remove(&key(workspace, conv)))
        .unwrap_or_default()
}

/// 清空整个登记表（测试用）。
#[cfg(test)]
fn clear_all() {
    if let Ok(mut guard) = EDITS.lock() {
        *guard = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_are_deduped_and_scoped_to_workspace_and_conversation() {
        clear_all();
        note("ws-a", "conv-1", "src/a.rs");
        note("ws-a", "conv-1", "./src/a.rs");
        note("ws-a", "conv-1", "src/b.rs");
        note("ws-b", "conv-1", "docs/c.md");
        note("ws-a", "conv-2", "src/z.rs");
        // 空路径 / 空对话 id 不记。
        note("ws-a", "conv-1", "  ");
        note("ws-a", "", "src/e.rs");

        assert_eq!(files("ws-a", "conv-1"), vec!["src/a.rs", "src/b.rs"]);
        assert_eq!(files("ws-b", "conv-1"), vec!["docs/c.md"]);
        assert_eq!(files("ws-a", "conv-2"), vec!["src/z.rs"]);
        assert!(files("ws-a", "conv-404").is_empty());

        clear("ws-a", "conv-1");
        assert!(files("ws-a", "conv-1").is_empty());
        assert_eq!(files("ws-b", "conv-1"), vec!["docs/c.md"]);

        // `take` 取出后清空：下一轮只会暂存「之后又改过的」文件。
        note("ws-a", "conv-2", "src/y.rs");
        assert_eq!(take("ws-a", "conv-2"), vec!["src/z.rs", "src/y.rs"]);
        assert!(take("ws-a", "conv-2").is_empty());
        clear_all();
    }
}
