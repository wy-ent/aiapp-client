//! 纯文本统一差异（unified diff）。
//!
//! 「文件预览」的「更改」视图要显示的是**这条对话对这个文件动过的部分**：对话动手
//! 之前的内容（[`super::checkpoint`] 存的前镜像）对现在的内容。git 只能给出整份
//! 文件相对 HEAD 的差异，别的对话 / 用户手改的改动也会混在里面，所以差异得自己
//! 算。
//!
//! 输出格式与 `git diff -U3` 对齐（`@@ -a,b +c,d @@` 的 hunk 头 + 前缀为空格 / `-`
//! / `+` 的行），`views/git_panel.rs::parse_diff` 直接把这份文本渲染成差异行。

/// 变化行前后各保留多少行上下文（与 `git diff` 默认的 `-U3` 一致）。
const CONTEXT: usize = 3;

/// 建 LCS 表的单元格上限：超过就不做行级对齐，退化成「整块删 + 整块加」。
/// 常见情形（改了几行的大文件）会被首尾公共行裁掉，落不到这个上限。
const MAX_CELLS: usize = 2_000_000;

/// `old` → `new` 的统一差异文本；两边一模一样时返回空串。
pub fn unified(old: &str, new: &str) -> String {
    if old == new {
        return String::new();
    }
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    let ops = edit_script(&old_lines, &new_lines);
    if !ops.iter().any(|op| !matches!(op, Op::Equal(..))) {
        // 内容不同但行完全相同（只有结尾换行之类的差别）：没有可显示的行差异。
        return String::new();
    }
    render(&ops)
}

/// 一条编辑动作：两边的第几行、是什么。
enum Op<'a> {
    /// 两边都有这一行。
    Equal(usize, usize, &'a str),
    /// 只有旧文件有（删掉的行）。
    Delete(usize, &'a str),
    /// 只有新文件有（新增的行）。
    Insert(usize, &'a str),
}

/// 两个行序列的编辑脚本：先裁掉首尾公共行，再对中间部分做 LCS。
///
/// 首尾裁剪让常见情形（几千行的文件里改了几行）只需要很小的 LCS 表；裁剪之后
/// 仍然太大的（整份重写）退化成「旧的全删、新的全加」，至少不会卡住界面。
fn edit_script<'a>(old: &[&'a str], new: &[&'a str]) -> Vec<Op<'a>> {
    let mut prefix = 0usize;
    while prefix < old.len() && prefix < new.len() && old[prefix] == new[prefix] {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < old.len() - prefix
        && suffix < new.len() - prefix
        && old[old.len() - 1 - suffix] == new[new.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let mut ops: Vec<Op<'a>> = Vec::new();
    for index in 0..prefix {
        ops.push(Op::Equal(index, index, old[index]));
    }
    let old_mid = &old[prefix..old.len() - suffix];
    let new_mid = &new[prefix..new.len() - suffix];
    let mut oi = prefix;
    let mut ni = prefix;
    match lcs_table(old_mid, new_mid) {
        Some(table) => {
            let cols = new_mid.len() + 1;
            let (mut i, mut j) = (0usize, 0usize);
            while i < old_mid.len() && j < new_mid.len() {
                if old_mid[i] == new_mid[j] {
                    ops.push(Op::Equal(oi, ni, old_mid[i]));
                    i += 1;
                    j += 1;
                    oi += 1;
                    ni += 1;
                } else if table[(i + 1) * cols + j] >= table[i * cols + j + 1] {
                    ops.push(Op::Delete(oi, old_mid[i]));
                    i += 1;
                    oi += 1;
                } else {
                    ops.push(Op::Insert(ni, new_mid[j]));
                    j += 1;
                    ni += 1;
                }
            }
            for line in &old_mid[i..] {
                ops.push(Op::Delete(oi, line));
                oi += 1;
            }
            for line in &new_mid[j..] {
                ops.push(Op::Insert(ni, line));
                ni += 1;
            }
        }
        None => {
            for line in old_mid {
                ops.push(Op::Delete(oi, line));
                oi += 1;
            }
            for line in new_mid {
                ops.push(Op::Insert(ni, line));
                ni += 1;
            }
        }
    }
    for index in 0..suffix {
        let old_at = old.len() - suffix + index;
        let new_at = new.len() - suffix + index;
        ops.push(Op::Equal(old_at, new_at, old[old_at]));
    }
    ops
}

/// 两张行序列的 LCS 长度表；单元格数超过 [`MAX_CELLS`] 时返回 `None`。
fn lcs_table(old: &[&str], new: &[&str]) -> Option<Vec<u32>> {
    if old.is_empty() || new.is_empty() {
        // 空序列的 LCS 恒为 0：给一张 `(len+1) × (len+1)` 的空表，走同一套回溯。
        let cols = new.len() + 1;
        return Some(vec![0u32; (old.len() + 1) * cols]);
    }
    if old.len().saturating_mul(new.len()) > MAX_CELLS {
        return None;
    }
    let cols = new.len() + 1;
    let mut table = vec![0u32; (old.len() + 1) * cols];
    for i in (0..old.len()).rev() {
        for j in (0..new.len()).rev() {
            table[i * cols + j] = if old[i] == new[j] {
                table[(i + 1) * cols + j + 1] + 1
            } else {
                table[(i + 1) * cols + j].max(table[i * cols + j + 1])
            };
        }
    }
    Some(table)
}

/// 把编辑脚本切成带上下文的 hunk 并拼成差异文本。
///
/// 两处改动之间隔着的公共行不超过 `2 * CONTEXT` 时合成一个 hunk（与 git 一致，
/// 免得一个文件里冒出一串只有一两行的 hunk）。
fn render(ops: &[Op]) -> String {
    let changed: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter(|(_, op)| !matches!(op, Op::Equal(..)))
        .map(|(index, _)| index)
        .collect();
    let mut out = String::new();
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for &index in &changed {
        let start = index.saturating_sub(CONTEXT);
        let end = (index + CONTEXT + 1).min(ops.len());
        match ranges.last_mut() {
            Some((_, last_end)) if start <= *last_end => *last_end = end,
            _ => ranges.push((start, end)),
        }
    }
    for (start, end) in ranges {
        let slice = &ops[start..end];
        let old_start = line_no_at(slice, true);
        let new_start = line_no_at(slice, false);
        out.push_str(&format!(
            "@@ -{},{} +{},{} @@\n",
            header_start(old_start, slice, true),
            header_count(slice, true),
            header_start(new_start, slice, false),
            header_count(slice, false),
        ));
        for op in slice {
            match op {
                Op::Equal(_, _, text) => {
                    out.push(' ');
                    out.push_str(text);
                    out.push('\n');
                }
                Op::Delete(_, text) => {
                    out.push('-');
                    out.push_str(text);
                    out.push('\n');
                }
                Op::Insert(_, text) => {
                    out.push('+');
                    out.push_str(text);
                    out.push('\n');
                }
            }
        }
    }
    out
}

/// 片段里第一条「属于旧文件 / 新文件」的行的 1 基行号。
fn line_no_at(slice: &[Op], old_side: bool) -> usize {
    for op in slice {
        match (op, old_side) {
            (Op::Equal(old, new, _), true) => return old + 1,
            (Op::Equal(old, new, _), false) => return new + 1,
            (Op::Delete(old, _), true) => return old + 1,
            (Op::Insert(new, _), false) => return new + 1,
            // 另一侧的行在这边不存在（删掉 / 新增），继续往后找。
            _ => {}
        }
    }
    1
}

/// 这个片段在某一侧的行数。
fn header_count(slice: &[Op], old_side: bool) -> usize {
    slice
        .iter()
        .filter(|op| match (op, old_side) {
            (Op::Equal(..), _) => true,
            (Op::Delete(..), true) => true,
            (Op::Insert(..), false) => true,
            _ => false,
        })
        .count()
}

/// hunk 头里 `-a,b` 的 `a`：只有新增行（旧侧 0 行）时 git 写的是「起始行的前一行」。
fn header_start(line_no: usize, slice: &[Op], old_side: bool) -> usize {
    if header_count(slice, old_side) == 0 {
        line_no.saturating_sub(1)
    } else {
        line_no
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_text_has_no_diff() {
        assert!(unified("a\nb\n", "a\nb\n").is_empty());
    }

    #[test]
    fn a_changed_line_shows_one_hunk_with_context() {
        let old = "1\n2\n3\n4\n5\n6\n7\n8\n";
        let new = "1\n2\n3\n4\nfive\n6\n7\n8\n";
        let diff = unified(old, new);
        assert_eq!(
            diff,
            "@@ -2,7 +2,7 @@\n 2\n 3\n 4\n-5\n+five\n 6\n 7\n 8\n"
        );
    }

    #[test]
    fn far_apart_edits_become_two_hunks() {
        let old: String = (1..=30).map(|n| format!("line {n}\n")).collect();
        let new = old
            .replace("line 2\n", "line two\n")
            .replace("line 28\n", "line twenty-eight\n");
        let diff = unified(&old, &new);
        assert_eq!(diff.matches("@@ -").count(), 2);
        assert!(diff.contains("-line 2\n+line two\n"));
        assert!(diff.contains("-line 28\n+line twenty-eight\n"));
        // 两处改动中间那段（第 6 … 24 行）不该出现在差异里。
        assert!(!diff.contains("line 15"));
    }

    #[test]
    fn nearby_edits_share_one_hunk() {
        let old: String = (1..=30).map(|n| format!("line {n}\n")).collect();
        let new = old
            .replace("line 10\n", "line ten\n")
            .replace("line 14\n", "line fourteen\n");
        let diff = unified(&old, &new);
        assert_eq!(diff.matches("@@ -").count(), 1);
    }

    #[test]
    fn a_new_file_has_every_line_added() {
        let diff = unified("", "a\nb\n");
        assert_eq!(diff, "@@ -0,0 +1,2 @@\n+a\n+b\n");
    }

    #[test]
    fn a_deleted_file_has_every_line_removed() {
        let diff = unified("a\nb\n", "");
        assert_eq!(diff, "@@ -1,2 +0,0 @@\n-a\n-b\n");
    }

    #[test]
    fn an_untouched_file_middle_is_not_in_the_diff() {
        let old: String = (1..=200).map(|n| format!("line {n}\n")).collect();
        let new = old.replace("line 100\n", "line one hundred\n");
        let diff = unified(&old, &new);
        assert_eq!(diff.lines().filter(|l| l.starts_with("@@")).count(), 1);
        // 一个 hunk 头 + 7 行正文：3 行上下文 + 改动 + 3 行上下文，中间那些行不出现。
        assert_eq!(diff.lines().count(), 9);
    }
}
