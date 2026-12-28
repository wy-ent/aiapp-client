//! 项目产物目录里的设计稿预览页（`*.html`）快照。
//!
//! 一轮对话开始前 / 结束后各扫一次项目产物目录里的 HTML 预览页，就能知道 agent
//! 这一轮新写出（或更新过）哪一张：软件把它在浏览器面板里自动打开给用户看
//! （见 `app::turn::finish_agent_turn` 里那段「自动打开设计稿预览」）。`agent` 的
//! 对话循环也靠同一份快照发现这一轮新出的设计稿，好让 UI 立刻打开预览（见
//! `agent::mod::DraftWatch`）。至于「先出稿、等用户说『开始实现』再改实现代码」，
//! 只写在系统提示的固定规则里，代码层面不拦写工具。

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::core::prefs;
use crate::workspace::target::WorkspaceTarget;

/// 扫描的最大目录层数，与 `app::project::scan_artifacts_dir` 一致：多仓库工作区
/// 里稿子放在要改的那个仓库的子目录下，仍然扫得到。
const MAX_DEPTH: usize = 3;
/// 快照的条目上限：产物目录里 HTML 预览页通常只有几张，这里只防异常膨胀（常驻
/// 状态的规模上限）。
const MAX_SLOTS: usize = 256;

/// 产物目录里一张 HTML 预览页的快照。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewSlot {
    /// 相对产物目录的路径（`/` 分隔），与浏览器面板里产物列表的条目一致。
    pub name: String,
    /// 修改时间（纳秒时间戳）。
    pub mtime_ns: u128,
    /// 字节长度：与修改时间一起判断这张预览页是否被重写过。
    pub len: u64,
}

/// 项目产物目录（设计稿界面稿 `-vN.html` 放这里，要不要另出 `.md` 需求稿由模型判断）。
/// 远程工作区没有本地预览服务，返回 `None`：远程项目不出设计稿预览。
pub fn draft_dir(target: &WorkspaceTarget) -> Option<PathBuf> {
    target.local_path()?;
    Some(prefs::project_artifacts_dir(&target.project_key()))
}

/// 产物目录的展示路径，写进系统提示里告诉模型稿子该放哪儿。
pub fn draft_dir_label(target: &WorkspaceTarget) -> Option<String> {
    draft_dir(target).map(|dir| dir.display().to_string())
}

/// 产物目录里现有 HTML 预览页的快照，按相对路径排序（结果确定，便于比对）。
pub fn preview_slots(dir: &Path) -> Vec<PreviewSlot> {
    let mut out = Vec::new();
    collect_slots(dir, "", 0, &mut out);
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn collect_slots(dir: &Path, prefix: &str, depth: usize, out: &mut Vec<PreviewSlot>) {
    if out.len() >= MAX_SLOTS {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        // 目录不存在只是「还没有产物」，不算错误。
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= MAX_SLOTS {
            return;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let rel = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            if depth + 1 < MAX_DEPTH {
                collect_slots(&entry.path(), &rel, depth + 1, out);
            }
            continue;
        }
        if !rel.to_ascii_lowercase().ends_with(".html") {
            continue;
        }
        let mtime_ns = meta
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        out.push(PreviewSlot {
            name: rel,
            mtime_ns,
            len: meta.len(),
        });
    }
}

/// `after` 里相对 `before` 新增或更新过的最新一张预览页：按修改时间取最新，同一
/// 时刻取路径最小的那张，保证结果确定。
pub fn fresh_preview(before: &[PreviewSlot], after: &[PreviewSlot]) -> Option<String> {
    after
        .iter()
        .filter(|slot| {
            !before.iter().any(|old| {
                old.name == slot.name && old.mtime_ns == slot.mtime_ns && old.len == slot.len
            })
        })
        .max_by(|a, b| {
            a.mtime_ns
                .cmp(&b.mtime_ns)
                .then_with(|| b.name.cmp(&a.name))
        })
        .map(|slot| slot.name.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{Duration, SystemTime};

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aiapp-drafts-{tag}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn fresh_preview_reports_the_page_a_turn_wrote() {
        let dir = temp_dir("fresh");
        // A draft that was already there before the turn.
        fs::write(dir.join("old-v1.html"), "<html>old</html>").unwrap();
        let before = preview_slots(&dir);
        assert_eq!(before.len(), 1);
        assert_eq!(before[0].name, "old-v1.html");
        // Nothing changed: no fresh preview.
        assert_eq!(fresh_preview(&before, &preview_slots(&dir)), None);

        // A new draft page (in a repository sub-folder, the multi-repo layout).
        let sub = dir.join("aiapp-client");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("export-v1.html"), "<html>new</html>").unwrap();
        // Non-html artifacts are not preview pages.
        fs::write(sub.join("export-v1.md"), "# draft").unwrap();
        // Hidden files are skipped, like the artifacts list does.
        fs::write(dir.join(".hidden.html"), "x").unwrap();
        let after = preview_slots(&dir);
        assert!(after.iter().all(|slot| slot.name != ".hidden.html"));
        assert_eq!(
            fresh_preview(&before, &after).as_deref(),
            Some("aiapp-client/export-v1.html")
        );

        // Rewriting the same page counts again (newer mtime).
        std::thread::sleep(Duration::from_millis(10));
        fs::write(sub.join("export-v1.html"), "<html>newer content</html>").unwrap();
        assert_eq!(
            fresh_preview(&after, &preview_slots(&dir)).as_deref(),
            Some("aiapp-client/export-v1.html")
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_artifacts_folder_is_empty_not_an_error() {
        let dir = temp_dir("missing");
        let gone = dir.join("nope");
        assert!(preview_slots(&gone).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
