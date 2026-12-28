//! 打开文件：菜单 / 拖放 / 命令行 / 最近打开。
//!
//! 外部把文件或文件夹交进来的几条路都在这里汇到 [`App::open_path`]：
//! * 菜单栏「文件 → 打开文件… / 打开文件夹…」（macOS 系统菜单栏，Windows / Linux 的
//!   窗口内菜单行，见 `app::menu` 与 `views::menu_bar`）；
//! * 把文件拖到 Dock 图标（macOS `application:openURLs:` 事件）/ 拖到 Windows 的
//!   exe 或快捷方式上（argv，见 [`crate::core::prefs::LaunchOptions::open_paths`]）；
//! * 直接把文件拖进窗口（跨平台的窗口级 `on_drop`，见 `app::shell`）；
//! * 菜单「最近打开」（`prefs.recent_files`）。

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use gpui_kit::prelude::*;
use gpui_kit::*;

use super::state::{Activity, App, DevTab, OpenTab, Screen};
use crate::core::prefs::{self, CodeView, UiMode};
use crate::ui::i18n::tr;
use crate::workspace;

/// 一次拖进来最多连续开几个：多选几十个文件逐个开没有意义，剩下的（没开的）不进
/// 最近列表，免得把列表撑满。
const MAX_DROP_OPEN: usize = 6;

/// 外面塞进来、还没消费的打开请求。只有主窗渲染时才拿得到 `&mut Window`，所以
/// 事件回调里先入队、渲染里消费（[`App::flush_pending_open`]），与
/// `flush_pending_run_url` 同一个套路。
static PENDING_OPEN: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// 外部交进来一个要打开的路径（Dock 图标事件、命令行参数都走这里）。
pub(crate) fn queue_open_path(path: PathBuf) {
    PENDING_OPEN.lock().unwrap().push(path);
}

/// macOS `application:openURLs:` 给的是一串 URL：只认 `file://`，其它（网页地址）
/// 直接丢掉。
pub(crate) fn queue_open_urls(urls: Vec<String>) {
    for url in urls {
        if let Some(path) = file_url_to_path(&url) {
            queue_open_path(path);
        }
    }
}

/// `file:///Users/peng/%E6%8A%A5%E4%BB%B7%E5%8D%95.md` → 路径；其它 scheme 返回 `None`。
///
/// Windows 的 `file:///C:/Users/…` 会解出 `/C:/Users/…`，这里把盘符前多的那条斜杠去掉。
pub(crate) fn file_url_to_path(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file://")?;
    // `file://localhost/…`：主机名部分（非空且不是以 `/` 开头的路径）去掉。
    let path = rest.strip_prefix("localhost").unwrap_or(rest);
    let decoded = percent_decode(path)?;
    let trimmed = decoded.strip_prefix('/').filter(|rest| {
        let bytes = rest.as_bytes();
        bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
    });
    let path = trimmed.unwrap_or(&decoded);
    if path.is_empty() {
        return None;
    }
    Some(PathBuf::from(path))
}

/// 百分号解码（URL 里的中文是 `%E6%8A%A5…` 这种）；解出来不是合法 UTF-8 就放弃。
fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok()?;
            let byte = u8::from_str_radix(hex, 16).ok()?;
            out.push(byte);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// 文件在工作区里的相对路径（工作区外返回 `None`）。
///
/// 先按原样比；不行再两边都规范化一次 —— 拖进来的路径是系统给的真实路径，而工作区根可能
/// 是符号链接（`/tmp` ↔ `/private/tmp`），不规范化会把工作区里的文件误当成外部文件。
fn workspace_rel(root: &Path, path: &Path) -> Option<String> {
    let strip = |root: &Path, path: &Path| {
        path.strip_prefix(root)
            .ok()
            .map(|rel| rel.to_string_lossy().replace('\\', "/"))
    };
    strip(root, path).or_else(|| {
        let root = root.canonicalize().ok()?;
        let path = path.canonicalize().ok()?;
        strip(&root, &path)
    })
}

impl App {
    /// 消费排队中的打开请求（主窗渲染里调一次）。
    pub(crate) fn flush_pending_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let queued: Vec<PathBuf> = {
            let mut pending = PENDING_OPEN.lock().unwrap();
            if pending.is_empty() {
                return;
            }
            std::mem::take(&mut *pending)
        };
        for path in queued {
            self.open_path(&path, window, cx);
        }
    }

    /// 打开一个路径：文件夹 → 切成当前工作区；文件 → 代码页 IDE 的编辑器标签。
    ///
    /// 工作区**里面**的文件按相对路径开（文件树与 Git 状态才对得上）；工作区**外面**的
    /// 按绝对路径开成带「外部」标记的标签，不改当前项目。
    pub(crate) fn open_path(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        if path.is_dir() {
            self.switch_workspace(path.to_path_buf(), window, cx);
            self.enter_code_ide(window, cx);
            self.dev_notice = Some(crate::trf!(
                "已打开文件夹：{}",
                "Opened folder: {}",
                path.display()
            ));
            cx.notify();
            return;
        }
        if !path.is_file() {
            self.notice_open_error(crate::trf!(
                "打不开 {}：文件不存在",
                "Cannot open {}: no such file",
                path.display()
            ));
            cx.notify();
            return;
        }
        let rel = self
            .ws
            .target()
            .local_path()
            .and_then(|root| workspace_rel(root, path));
        if let Some(rel) = rel {
            self.enter_code_ide(window, cx);
            self.open_file(&rel, window, cx);
            // 只有真的开成了标签才记进「最近打开」（`open_file` 失败时自己写了提示）。
            if self.ws.tabs.iter().any(|tab| tab.rel == rel) {
                self.note_recent_file(path, cx);
            }
            return;
        }
        self.open_external_file(path, window, cx);
    }

    /// 工作区之外的文件：开成带「外部」标记的标签（`rel` 存绝对路径）。已经在标签栏里
    /// 就激活它。返回是否成功打开。
    pub(crate) fn open_external_file(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.ws.remote.is_some() {
            self.notice_open_error(
                tr(
                    "远程项目里不能打开工作区外的本地文件",
                    "A remote project cannot open local files outside the workspace",
                )
                .to_string(),
            );
            cx.notify();
            return false;
        }
        let abs = path.to_string_lossy().to_string();
        self.enter_code_ide(window, cx);
        if let Some(index) = self.ws.tabs.iter().position(|tab| tab.rel == abs) {
            self.activate_tab(index, window, cx);
            self.note_recent_file(path, cx);
            return true;
        }
        match workspace::read_external_file(&abs) {
            Ok(file) => {
                self.ws.tabs.push(OpenTab {
                    rel: abs,
                    content: file.content.clone(),
                    saved: file.content,
                    external: true,
                });
                let index = self.ws.tabs.len() - 1;
                self.activate_tab(index, window, cx);
                self.note_recent_file(path, cx);
                true
            }
            Err(err) => {
                self.notice_open_error(err);
                cx.notify();
                false
            }
        }
    }

    /// 「文件 → 打开文件…」：系统文件面板，选中的文件走 [`App::open_path`]。
    pub(crate) fn open_file_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(tr("打开文件", "Open file").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = rx.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(Ok(Some(paths))) => {
                    for path in paths {
                        this.open_path(&path, window, cx);
                    }
                }
                Ok(Ok(None)) => {}
                Ok(Err(err)) => {
                    this.notice_open_error(crate::trf!(
                        "无法打开文件面板：{err}",
                        "Unable to open the file picker: {err}"
                    ));
                    cx.notify();
                }
                Err(_) => {}
            });
        })
        .detach();
        cx.notify();
    }

    /// 「文件 → 打开文件夹…」：选一个目录，把它切成当前工作区（同「打开工作目录」）。
    pub(crate) fn open_folder_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(tr("打开文件夹", "Open folder").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = rx.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(Ok(Some(paths))) => {
                    if let Some(dir) = paths.into_iter().next() {
                        this.open_path(&dir, window, cx);
                    }
                }
                Ok(Ok(None)) => {}
                Ok(Err(err)) => {
                    this.notice_open_error(crate::trf!(
                        "无法打开文件夹面板：{err}",
                        "Unable to open the folder picker: {err}"
                    ));
                    cx.notify();
                }
                Err(_) => {}
            });
        })
        .detach();
        cx.notify();
    }

    /// 菜单「最近打开」里的一条（文件已经不在了就给一句提示，不切界面）。
    pub(crate) fn open_recent_file(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_path(Path::new(path), window, cx);
    }

    /// 清空「最近打开」（菜单里的一项）。
    pub(crate) fn clear_recent_files(&mut self, cx: &mut Context<Self>) {
        if self.prefs.recent_files.is_empty() {
            return;
        }
        self.prefs.recent_files.clear();
        let _ = prefs::save_prefs(&self.prefs);
        self.menus_dirty = true;
        cx.notify();
    }

    /// 拖进窗口的文件 / 文件夹（跨平台 `on_drop`）。
    pub(crate) fn drop_paths(
        &mut self,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for path in paths.iter().take(MAX_DROP_OPEN) {
            self.open_path(path, window, cx);
        }
    }

    /// 记一条「最近打开」：列表真的变了才落盘，并让菜单下次渲染重推一次。
    pub(crate) fn note_recent_file(&mut self, path: &Path, cx: &mut Context<Self>) {
        let text = path.to_string_lossy().to_string();
        if prefs::note_recent_file(&mut self.prefs.recent_files, &text) {
            let _ = prefs::save_prefs(&self.prefs);
            self.menus_dirty = true;
            cx.notify();
        }
    }

    /// 打开文件出错时的提示：AI 页看 `normal_notice`、代码页看 `dev_notice`，两处都写，
    /// 用户在哪个页面都看得见（打开失败时可能还没切页面）。
    fn notice_open_error(&mut self, message: String) {
        self.dev_notice = Some(message.clone());
        self.normal_notice = Some(message);
    }

    /// 把界面切到代码页的 IDE 视图：打开文件后落在这里（AI 页与 SOLO 都换过来）。
    ///
    /// 从 AI 页 / AI 团队页过来时走 [`App::set_mode`]，和用户自己点「CODE↗」是同一条路
    /// （模式偏好一起写回）；已经在代码页就只把视图与页签拨到 IDE 工作台。
    fn enter_code_ide(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.screen != Screen::Developer {
            self.set_mode(UiMode::Developer, window, cx);
        }
        self.dev_tab = DevTab::Workbench;
        self.activity = Activity::Code;
        self.more_menu_open = false;
        if self.prefs.code_view != CodeView::Ide {
            self.prefs.code_view = CodeView::Ide;
            let _ = prefs::save_prefs(&self.prefs);
            self.menus_dirty = true;
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    // 只取要测的那两个名字：`use super::*` 会把 `gpui_kit::*` 里的 `test` 模块带进来，
    // 盖住 `#[test]` 属性。
    use super::file_url_to_path;
    use std::path::{Path, PathBuf};

    #[test]
    fn workspace_rel_keeps_inside_files_relative_and_outside_files_external() {
        let root = std::env::temp_dir().join(format!("aiapp-open-{}", std::process::id()));
        std::fs::create_dir_all(root.join("src")).unwrap();
        let inside = root.join("src").join("main.rs");
        std::fs::write(&inside, "fn main() {}").unwrap();

        assert_eq!(
            super::workspace_rel(&root, &inside).as_deref(),
            Some("src/main.rs")
        );
        assert_eq!(super::workspace_rel(&root, Path::new("/etc/hosts")), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn file_urls_decode_to_absolute_paths() {
        // macOS 的 Dock 图标 / 打开方式事件给的是 percent-encoded 的 file:// URL。
        assert_eq!(
            file_url_to_path("file:///Users/peng/Downloads/%E6%8A%A5%E4%BB%B7%E5%8D%95.md"),
            Some(PathBuf::from("/Users/peng/Downloads/报价单.md"))
        );
        assert_eq!(
            file_url_to_path("file://localhost/tmp/a.md"),
            Some(PathBuf::from("/tmp/a.md"))
        );
        // Windows 盘符：`file:///C:/Users/x/a.md` → `C:/Users/x/a.md`。
        assert_eq!(
            file_url_to_path("file:///C:/Users/x/a.md"),
            Some(PathBuf::from("C:/Users/x/a.md"))
        );
        // 别的 scheme / 空路径不属于「打开文件」。
        assert_eq!(file_url_to_path("https://example.com/a.md"), None);
        assert_eq!(file_url_to_path("file://"), None);
    }
}
