//! 远程工作区的产物目录：**工作区里面**的 `.aiapp/artifacts/`。
//!
//! 远程工作区里模型是在远端主机上干活的，产物就写在它改的那个仓库里（`.aiapp/artifacts/`，
//! 单仓库工作区就是工作区根；见 [`crate::preview::drafts::draft_dir_label`]）—— 文件树
//! 里直接看得见，预览服务按请求走 SSH 就能把它渲染出来，不再往本机
//! `~/.aiapp/artifacts/<slug>/` 拉一份镜像回来。
//!
//! 客户端这边只剩一件事：把这些文件**列回来**（一次 SSH 往返），产物清单、消息里的
//! 产物 chip 才认得出它们（见 [`list`]）。清单条目是**工作区相对**路径，打开时按工作区
//! 文件走预览服务的 SSH 路由，与文件树里点开同一个落点。
//!
//! SSH 出错或输出被截断时回错、不更新清单：半个清单会让产物列表少掉一部分。

use super::ssh;
use crate::workspace::target::RemoteTarget;

/// 产物目录在工作区里的相对位置。远程工作区的稿件写在工作区里面，所以系统提示里给的
/// 是这条相对路径（命令本来就在工作区根里跑），见
/// [`crate::preview::drafts::draft_dir_label`]。
pub const ARTIFACTS_REL: &str = ".aiapp/artifacts";

/// 往工作区里找产物目录的层数上限：工作区根本身（单仓库）与它下面的仓库目录
/// （多仓库工作区里的子仓库，`aiapp-client/.aiapp/artifacts`）。
const REPO_DEPTH: usize = 4;
/// 产物目录内部再往下找几层文件，与本地 `scan_artifacts_dir` 的口径一致（3 层）。
const FILE_DEPTH: usize = 3;

/// 清单输出的标记：开始 / 结束 / 单个文件 / 远端没有 `find`。
const LIST_BEGIN: &str = "AIAPP_ART_BEGIN";
const LIST_END: &str = "AIAPP_ART_END";
const LIST_FILE: &str = "AIAPP_ART_FILE";
const LIST_NO_FIND: &str = "AIAPP_ART_NO_FIND";

/// 列产物清单的 POSIX sh 脚本（裸脚本，`sh -c` 外壳由调用方包，见 [`ssh::posix_sh`]）。
///
/// 跑在工作区根里（[`ssh::exec_stdout`] 会先 `cd`）：找 `*/.aiapp/artifacts` 这样的
/// 目录（工作区根与各级子目录，跳过 `.git` / `node_modules`），再列每个目录里的文件
/// —— 文件按**工作区相对**路径打回来。产物目录里的隐藏项与 `.git` / `node_modules`
/// 照本地产物扫描一样跳过；产物目录自己带 `.aiapp` 这个隐藏名，所以不能一刀切地把
/// 隐藏目录 `-prune` 掉。
fn list_script() -> String {
    let pattern = format!("*/.aiapp/{}", ARTIFACTS_REL.rsplit('/').next().unwrap_or("artifacts"));
    format!(
        "echo {LIST_BEGIN}; \
         if ! command -v find >/dev/null 2>&1; then echo {LIST_NO_FIND}; \
         else \
           find . -maxdepth {REPO_DEPTH} \\( -name .git -o -name node_modules \\) -prune \
             -o -type d -path '{pattern}' -print \
             | LC_ALL=C sort \
             | while IFS= read -r d; do \
                 [ -n \"$d\" ] || continue; \
                 find \"$d\" -maxdepth {FILE_DEPTH} \\( -name .git -o -name node_modules -o -name '.?*' \\) -prune \
                   -o -type f -print; \
               done \
             | LC_ALL=C sort \
             | while IFS= read -r f; do printf '{LIST_FILE} %s\\n' \"${{f#./}}\"; done; \
         fi; \
         echo {LIST_END}"
    )
}

/// 解析清单输出：产物文件的工作区相对路径（排序去重）。
///
/// 块外的杂行（登录横幅之类）丢掉；缺 [`LIST_BEGIN`] / [`LIST_END`] 一律回错
/// （脚本没跑起来、输出被砍断），调用方据此放弃这次刷新。路径越界的条目整条跳过。
fn parse_list(text: &str) -> Result<Vec<String>, String> {
    let mut files: Vec<String> = Vec::new();
    let mut in_block = false;
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed == LIST_BEGIN {
            in_block = true;
            continue;
        }
        if !in_block {
            continue;
        }
        if trimmed == LIST_END {
            files.sort();
            files.dedup();
            return Ok(files);
        }
        if trimmed == LIST_NO_FIND {
            return Err(crate::ui::i18n::tr(
                "远端主机没有 find 命令，读不到远端产物清单",
                "The remote host has no find command; the remote artifacts list cannot be read",
            )
            .into());
        }
        if let Some(rel) = trimmed.strip_prefix(LIST_FILE).map(str::trim) {
            if is_safe_rel(rel) {
                files.push(rel.to_string());
            }
        }
    }
    Err(crate::ui::i18n::tr(
        "远端产物清单的输出不完整，本次不刷新",
        "The remote artifacts listing came back incomplete; nothing was refreshed this time",
    )
    .into())
}

/// 工作区相对路径能不能当清单条目：不许绝对路径、不许 `..`、不许空段与反斜杠。
fn is_safe_rel(rel: &str) -> bool {
    !rel.is_empty()
        && !rel.starts_with('/')
        && !rel.contains('\\')
        && rel
            .split('/')
            .all(|segment| !segment.is_empty() && segment != "." && segment != "..")
}

/// 列远端工作区里的产物文件（工作区相对路径，一次 SSH 往返）。
///
/// 工作区里还没有 `.aiapp/artifacts/`（= 还没出过稿）时回空表：清单跟着清空。
/// SSH 出错 / 输出不完整时如实回错，调用方保留上一次的清单。
pub fn list(remote: &RemoteTarget) -> Result<Vec<String>, String> {
    let command = ssh::posix_sh(&list_script());
    let text = ssh::exec_stdout(&remote.host, remote.password.as_deref(), &remote.dir, &command)?;
    parse_list(&text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aiapp-remote-artifacts-{tag}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    /// 真在本地 `sh` 里把脚本跑一遍（工作区就是临时目录）：`find` 的过滤、隐藏名与
    /// 子仓库里那一份都得被系统 sh 吃下去，解析回来是工作区相对路径。
    #[test]
    fn list_script_finds_artifacts_at_the_root_and_in_a_repository() {
        let ws = temp_dir("script");
        // 单仓库布局：工作区根本身就是仓库。
        std::fs::create_dir_all(ws.join(".aiapp/artifacts")).unwrap();
        std::fs::write(ws.join(".aiapp/artifacts/导出面板-v1.html"), "<html>稿子</html>").unwrap();
        std::fs::write(ws.join(".aiapp/artifacts/.hidden.html"), "x").unwrap();
        // 多仓库布局：仓库目录下面那一份。
        let repo = ws.join("aiapp-client");
        std::fs::create_dir_all(repo.join(".aiapp/artifacts/shots")).unwrap();
        std::fs::write(repo.join(".aiapp/artifacts/界面.png"), [0x89u8, b'P', b'N', b'G']).unwrap();
        std::fs::write(repo.join(".aiapp/artifacts/shots/附件.png"), "png").unwrap();
        // 别的仓库、node_modules 里的同名目录都不算。
        std::fs::create_dir_all(ws.join("node_modules/.aiapp/artifacts")).unwrap();
        std::fs::write(ws.join("node_modules/.aiapp/artifacts/别收.html"), "x").unwrap();
        // 与产物无关的文件不列。
        std::fs::write(repo.join("README.md"), "readme").unwrap();

        let script = list_script();
        let output = std::process::Command::new("sh")
            .arg("-c")
            .arg(&script)
            .current_dir(&ws)
            .output()
            .expect("run sh");
        assert!(output.status.success(), "{output:?}");
        let files = parse_list(&String::from_utf8_lossy(&output.stdout)).expect("parse");
        assert_eq!(
            files,
            vec![
                ".aiapp/artifacts/导出面板-v1.html".to_string(),
                "aiapp-client/.aiapp/artifacts/shots/附件.png".to_string(),
                "aiapp-client/.aiapp/artifacts/界面.png".to_string(),
            ]
        );
        let _ = std::fs::remove_dir_all(&ws);
    }

    /// 工作区里还没有产物目录：脚本照样打出开始 / 结束标记，解析成空表。
    #[test]
    fn list_script_returns_nothing_before_the_first_draft() {
        let ws = temp_dir("empty");
        std::fs::create_dir_all(ws.join("aiapp-client")).unwrap();
        let output = std::process::Command::new("sh")
            .arg("-c")
            .arg(list_script())
            .current_dir(&ws)
            .output()
            .expect("run sh");
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            parse_list(&String::from_utf8_lossy(&output.stdout)).expect("parse"),
            Vec::<String>::new()
        );
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn parse_list_ignores_banners_and_skips_paths_that_escape_the_workspace() {
        let text = format!(
            "Welcome to Ubuntu\n{LIST_BEGIN}\n{LIST_FILE} aiapp-client/.aiapp/artifacts/稿子.html\n{LIST_FILE} ../别处.html\n{LIST_FILE} /etc/passwd\n{LIST_FILE} b.html\n{LIST_END}\n"
        );
        assert_eq!(
            parse_list(&text).expect("parse"),
            vec![
                "aiapp-client/.aiapp/artifacts/稿子.html".to_string(),
                "b.html".to_string()
            ]
        );
    }

    #[test]
    fn parse_list_refuses_truncated_output_and_a_host_without_find() {
        // 输出被砍断（没有结束标记）：保留上一次的清单，不拿半个清单去覆盖。
        let text = format!("{LIST_BEGIN}\n{LIST_FILE} a.html\n");
        assert!(parse_list(&text).is_err());
        // 脚本根本没跑起来（没有开始标记）。
        assert!(parse_list("ssh: command not found\n").is_err());
        // 远端是精简镜像、没有 `find`。
        let text = format!("{LIST_BEGIN}\n{LIST_NO_FIND}\n{LIST_END}\n");
        assert!(parse_list(&text).is_err());
    }
}
