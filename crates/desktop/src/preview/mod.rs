//! On-demand preview / browser: a tiny local static HTTP server for the
//! workspace plus the GPUI panel that hosts the WebView.
//!
//! The panel is docked inside the main window by default (the right-hand column
//! of the developer shell): the WebView is an ordinary element of the shell's
//! layout, so it follows the window when it is resized. The same panel can also
//! live in a window of its own (`window::PreviewWindow`), toggled from the tab
//! strip; the two placements are mutually exclusive. It is created on demand
//! and closing it drops the panel, which releases the WebView and its native
//! resources.
//!
//! The panel doubles as a small tabbed browser:
//! * `[小程序]` – the workspace `index.html`
//! * `[产物]`   – files from the per-project artifacts folder
//! * `[文档]`   – documents inside the workspace (PDF, Excel, CSV…)
//! * `[网页]`   – any external URL typed in the address bar

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::base::{InteractiveElementExt as _, ScrollableMask};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::v_flex;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::ui::theme;
use crate::ui::{self, c};

/// 项目产物目录里的设计稿预览页（`*.html`）快照与「设计稿固定规则」的判断。
pub mod drafts;

/// 消息内「产物引用」的识别（纯函数）：正文里出现的产物文件名 → 清单条目。
pub mod links;

/// 预览页「选择元素」的拾取器：注入脚本与它回传的数据。
pub mod picker;

pub use picker::PickedElement;

/// 独立预览窗口：把同一个 `BrowserPanel` 放进自己的窗口。
pub mod window;

pub use window::{DetachedPreview, PreviewWindow, PreviewWindowEvent};

// -------------------------------------------------------------------------
// Static server
// -------------------------------------------------------------------------

/// Background static file server bound to 127.0.0.1 with an ephemeral port.
///
/// Routes:
/// * `/__preview/app`      – workspace `index.html` (the mini app)
/// * `/__preview/file`     – `?path=<rel>` inside the workspace
/// * `/__preview/artifact` – `?path=<rel>` inside the artifacts folder
/// * anything else         – served relative to the workspace root
pub struct StaticServer {
    pub port: u16,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl StaticServer {
    pub fn start(root: PathBuf, artifacts: PathBuf) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let handle = std::thread::spawn(move || {
            while !stop_thread.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(400)));
                        let _ = stream.set_write_timeout(Some(Duration::from_millis(800)));
                        handle_connection(&mut stream, &root, &artifacts);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(12));
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Self {
            port,
            stop,
            handle: Some(handle),
        })
    }

    /// Base URL, e.g. `http://127.0.0.1:54321`.
    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn url(&self) -> String {
        format!("{}/__preview/app", self.base_url())
    }
}

impl Drop for StaticServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn handle_connection(stream: &mut TcpStream, root: &Path, artifacts: &Path) {
    let mut buf = [0u8; 4096];
    let Ok(n) = stream.read(&mut buf) else {
        return;
    };
    if n == 0 {
        return;
    }
    let request = String::from_utf8_lossy(&buf[..n]);
    let Some(first_line) = request.lines().next() else {
        return;
    };
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("/");
    if method != "GET" && method != "HEAD" {
        let _ = write_response(stream, 405, "text/plain; charset=utf-8", b"Method Not Allowed");
        return;
    }
    let (path_part, query) = match target.split_once('?') {
        Some((p, q)) => (p, q),
        None => (target, ""),
    };
    let decoded = percent_decode(path_part);
    let (base_dir, rel) = match decoded.as_str() {
        "/__preview/app" => (root.to_path_buf(), "index.html".to_string()),
        "/__preview/file" => match query_param(query, "path") {
            Some(p) if !p.trim().is_empty() => (root.to_path_buf(), p),
            _ => {
                let _ = write_response(stream, 400, "text/plain; charset=utf-8", b"Missing path");
                return;
            }
        },
        "/__preview/artifact" => match query_param(query, "path") {
            Some(p) if !p.trim().is_empty() => (artifacts.to_path_buf(), p),
            _ => {
                let _ = write_response(stream, 400, "text/plain; charset=utf-8", b"Missing path");
                return;
            }
        },
        _ => {
            let rel = decoded.trim_start_matches('/').to_string();
            let rel = if rel.is_empty() {
                "index.html".to_string()
            } else {
                rel
            };
            (root.to_path_buf(), rel)
        }
    };

    let candidate = match crate::workspace::safe_join(&base_dir, &rel) {
        Ok(path) => path,
        Err(_) => {
            let _ = write_response(stream, 403, "text/plain; charset=utf-8", b"Forbidden");
            return;
        }
    };
    let path = if candidate.is_dir() {
        candidate.join("index.html")
    } else {
        candidate
    };

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    // Spreadsheets and CSV become a styled HTML table the WebView can paint.
    if matches!(ext.as_str(), "xlsx" | "xls" | "xlsb" | "xlsm" | "ods") {
        match spreadsheet_to_html(&path) {
            Ok(html) => {
                let _ = write_body(stream, method, 200, "text/html; charset=utf-8", html.as_bytes());
            }
            Err(err) => {
                let page = error_page(&path, &err);
                let _ = write_body(stream, method, 200, "text/html; charset=utf-8", page.as_bytes());
            }
        }
        let _ = stream.flush();
        return;
    }
    if ext == "csv" {
        match fs::read_to_string(&path) {
            Ok(text) => {
                let html = csv_to_html(&file_label(&path), &text);
                let _ = write_body(stream, method, 200, "text/html; charset=utf-8", html.as_bytes());
            }
            Err(err) => {
                let page = error_page(&path, &err.to_string());
                let _ = write_body(stream, method, 200, "text/html; charset=utf-8", page.as_bytes());
            }
        }
        let _ = stream.flush();
        return;
    }

    match fs::read(&path) {
        Ok(bytes) => {
            // 未知扩展名（`Makefile` / `LICENSE` / `.env`…）本来是 octet-stream，WebView
            // 只会弹下载或显示一片空白；内容其实是文本的按纯文本给，预览页签才有东西看。
            let mime = match content_type(&path) {
                "application/octet-stream" if looks_like_text(&bytes) => {
                    "text/plain; charset=utf-8"
                }
                other => other,
            };
            let _ = write_body(stream, method, 200, mime, &bytes);
        }
        Err(_) => {
            // 缺文件（删了 / 改名了 / 项目里本来就没有这个页面）：给一张说人话的说明页，
            // 而不是一行裸的 `404 Not Found: <路径>`。
            let page = missing_page(&path);
            let _ = write_response(stream, 404, "text/html; charset=utf-8", page.as_bytes());
        }
    }
    let _ = stream.flush();
}

fn write_body(
    stream: &mut TcpStream,
    method: &str,
    status: u16,
    mime: &str,
    body: &[u8],
) -> std::io::Result<()> {
    if method == "HEAD" {
        let header = format!(
            "HTTP/1.1 {status} OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(header.as_bytes())
    } else {
        write_response(stream, status, mime, body)
    }
}

fn write_response(stream: &mut TcpStream, status: u16, mime: &str, body: &[u8]) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "OK",
    };
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(body)
}

fn content_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "xml" => "application/xml; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "pdf" => "application/pdf",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "zip" => "application/zip",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "doc" => "application/msword",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "ppt" => "application/vnd.ms-powerpoint",
        "txt" | "md" | "markdown" => "text/plain; charset=utf-8",
        "toml" | "yaml" | "yml" | "ini" | "log" => "text/plain; charset=utf-8",
        "rs" | "ts" | "tsx" | "jsx" | "py" | "go" | "java" | "c" | "h" | "cpp" | "sh" => {
            "text/plain; charset=utf-8"
        }
        _ => "application/octet-stream",
    }
}

/// 内容看起来是不是一段可读文本：合法 UTF-8 且不含 NUL 字节（二进制文件几乎一定带
/// NUL，或者根本不是 UTF-8）。只看内容，不看扩展名。
fn looks_like_text(bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return true;
    }
    !bytes.contains(&0) && std::str::from_utf8(bytes).is_ok()
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn percent_encode(input: &str) -> String {
    let mut out = String::new();
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if k == key {
            return Some(percent_decode(&v.replace('+', " ")));
        }
    }
    None
}

fn file_label(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string())
}

fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Minimal document shell shared by the converted previews.
fn html_document(title: &str, body: &str) -> String {
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{title}</title><style>\
         :root{{color-scheme:light dark}}\
         body{{margin:0;padding:20px 24px;font:13px/1.5 -apple-system,BlinkMacSystemFont,'Segoe UI','PingFang SC','Microsoft YaHei',sans-serif;background:#fff;color:#0f172a}}\
         h1{{font-size:16px;font-weight:600;margin:0 0 14px}}\
         h2{{font-size:13px;font-weight:600;margin:20px 0 8px;color:#334155}}\
         table{{border-collapse:collapse;width:100%;font-size:12px}}\
         th,td{{border:1px solid #dbe2ea;padding:5px 9px;text-align:left;vertical-align:top;white-space:pre-wrap;word-break:break-word}}\
         th{{background:#f1f5f9;font-weight:600;position:sticky;top:0}}\
         tr:nth-child(even) td{{background:#f8fafc}}\
         .empty{{color:#64748b}}\
         </style></head><body><h1>{title}</h1>{body}</body></html>",
        title = escape_html(title),
    )
}

fn error_page(path: &Path, err: &str) -> String {
    html_document(
        &file_label(path),
        &format!(
            "<p class=\"empty\">无法预览该文件：{}</p>",
            escape_html(err)
        ),
    )
}

/// 预览服务找不到文件时的说明页：点名的文件 / 目录 + 一句「可能的原因与下一步」。
fn missing_page(path: &Path) -> String {
    let shown = path.display();
    let missing = crate::trf!(
        "预览服务在这个位置没找到文件：{shown}",
        "The preview server found no file at: {shown}"
    );
    let hint = crate::ui::i18n::tr(
        "它可能已经被删除或改名，也可能是这个项目里本来就没有这个页面。在地址栏输入别的路径或网址可以继续浏览。",
        "It may have been deleted or renamed, or the project has no such page. Enter another path or URL in the address bar to keep browsing.",
    );
    html_document(
        crate::ui::i18n::tr("找不到这个文件", "File not found"),
        &format!(
            "<p class=\"empty\">{}</p><p class=\"empty\">{}</p>",
            escape_html(&missing),
            escape_html(hint)
        ),
    )
}

/// Convert an Excel workbook to an HTML table (first sheet per heading).
fn spreadsheet_to_html(path: &Path) -> Result<String, String> {
    use calamine::{open_workbook_auto, Reader};
    let mut workbook = open_workbook_auto(path).map_err(|err| err.to_string())?;
    let sheets = workbook.sheet_names().to_vec();
    let mut body = String::new();
    for name in sheets {
        let range = match workbook.worksheet_range(&name) {
            Ok(range) => range,
            Err(_) => continue,
        };
        body.push_str(&format!("<h2>{}</h2><table>", escape_html(&name)));
        for (row_index, row) in range.rows().enumerate() {
            if row_index >= 2000 {
                body.push_str("<tr><td colspan=\"8\" class=\"empty\">…</td></tr>");
                break;
            }
            body.push_str("<tr>");
            for (col_index, cell) in row.iter().enumerate() {
                if col_index >= 200 {
                    break;
                }
                let text = cell.to_string();
                body.push_str(&format!("<td>{}</td>", escape_html(&text)));
            }
            body.push_str("</tr>");
        }
        body.push_str("</table>");
    }
    if body.is_empty() {
        body.push_str("<p class=\"empty\">工作簿里没有可显示的表格。</p>");
    }
    Ok(html_document(&file_label(path), &body))
}

fn parse_csv_line(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                if in_quotes && chars.peek() == Some(&'"') {
                    cur.push('"');
                    chars.next();
                } else {
                    in_quotes = !in_quotes;
                }
            }
            ',' if !in_quotes => out.push(std::mem::take(&mut cur)),
            _ => cur.push(ch),
        }
    }
    out.push(cur);
    out
}

fn csv_to_html(title: &str, text: &str) -> String {
    let mut body = String::from("<table>");
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        if index >= 2000 {
            body.push_str("<tr><td class=\"empty\">…</td></tr>");
            break;
        }
        body.push_str("<tr>");
        for cell in parse_csv_line(line) {
            body.push_str(&format!("<td>{}</td>", escape_html(&cell)));
        }
        body.push_str("</tr>");
    }
    body.push_str("</table>");
    html_document(title, &body)
}

/// Scan the workspace for previewable documents (PDF / Excel / CSV / docs…).
/// Depth-limited, skips hidden folders and dependency/build trees.
pub fn scan_documents(root: &Path) -> Vec<String> {
    const DOC_EXT: &[&str] = &[
        "pdf", "xlsx", "xls", "xlsb", "xlsm", "ods", "csv", "docx", "doc", "pptx", "ppt", "md",
        "txt", "rtf",
    ];
    fn walk(dir: &Path, root: &Path, depth: usize, out: &mut Vec<String>) {
        if depth > 4 || out.len() >= 200 {
            return;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        let mut items: Vec<_> = entries.flatten().collect();
        items.sort_by_key(|entry| entry.file_name());
        for entry in items {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            if matches!(
                name.as_str(),
                "node_modules" | "target" | "dist" | "build" | "vendor"
            ) {
                continue;
            }
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                walk(&path, root, depth + 1, out);
            } else if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
                if DOC_EXT.contains(&ext.to_ascii_lowercase().as_str()) {
                    if let Ok(rel) = path.strip_prefix(root) {
                        out.push(rel.to_string_lossy().replace('\\', "/"));
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, 0, &mut out);
    out
}

// -------------------------------------------------------------------------
// Browser tabs
// -------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TabKind {
    MiniApp,
    Artifact,
    Doc,
    Web,
}

impl TabKind {
    fn icon(self) -> IconName {
        match self {
            TabKind::MiniApp => IconName::AppWindow,
            TabKind::Artifact => IconName::Package,
            TabKind::Doc => IconName::FileText,
            TabKind::Web => IconName::Globe,
        }
    }
}

/// What a new tab should open.
#[derive(Clone, Debug)]
pub struct TabSpec {
    pub kind: TabKind,
    pub title: String,
    pub url: String,
    pub address: String,
}

impl TabSpec {
    pub fn mini_app(base: &str) -> Self {
        Self {
            kind: TabKind::MiniApp,
            title: crate::ui::i18n::tr("小程序", "Mini app").to_string(),
            url: format!("{base}/__preview/app"),
            address: "mini-app://app".to_string(),
        }
    }

    pub fn doc(base: &str, rel: &str) -> Self {
        let rel = rel.trim_start_matches('/');
        Self {
            kind: TabKind::Doc,
            title: rel.rsplit('/').next().unwrap_or(rel).to_string(),
            url: format!("{base}/__preview/file?path={}", percent_encode(rel)),
            address: format!("doc://{rel}"),
        }
    }

    pub fn artifact(base: &str, name: &str) -> Self {
        let name = name.trim_start_matches('/');
        Self {
            kind: TabKind::Artifact,
            title: name.rsplit('/').next().unwrap_or(name).to_string(),
            url: format!("{base}/__preview/artifact?path={}", percent_encode(name)),
            address: format!("artifact://{name}"),
        }
    }

    pub fn web(url: &str) -> Self {
        Self {
            kind: TabKind::Web,
            title: web_title(url),
            url: url.to_string(),
            address: url.to_string(),
        }
    }

    pub fn blank() -> Self {
        Self {
            kind: TabKind::Web,
            title: crate::ui::i18n::tr("新标签页", "New tab").to_string(),
            url: "about:blank".to_string(),
            address: String::new(),
        }
    }
}

fn web_title(url: &str) -> String {
    let no_scheme = url.split("://").nth(1).unwrap_or(url);
    let host = no_scheme.split('/').next().unwrap_or(no_scheme);
    if host.is_empty() {
        url.to_string()
    } else {
        host.to_string()
    }
}

fn has_doc_extension(text: &str) -> bool {
    let ext = text
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "pdf" | "xlsx"
            | "xls"
            | "xlsb"
            | "xlsm"
            | "ods"
            | "csv"
            | "docx"
            | "doc"
            | "pptx"
            | "ppt"
            | "md"
            | "txt"
            | "rtf"
    )
}

/// Documents the code editor must refuse (binary) but the preview window can
/// show: Excel workbooks, PDF, Word / PowerPoint and RTF. Text documents (md,
/// txt, csv) are not included — the editor opens those.
pub fn is_binary_document(name: &str) -> bool {
    let ext = name
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "pdf" | "xlsx" | "xls" | "xlsb" | "xlsm" | "ods" | "docx" | "doc" | "pptx" | "ppt" | "rtf"
    )
}

/// Resolve whatever the user typed in the address bar into a tab.
pub fn resolve_address(base: &str, input: &str) -> TabSpec {
    let text = input.trim();
    if text.is_empty() {
        return TabSpec::blank();
    }
    if text.starts_with("mini-app://") || text == "app" {
        return TabSpec::mini_app(base);
    }
    if let Some(rel) = text.strip_prefix("doc://") {
        return TabSpec::doc(base, rel);
    }
    if let Some(name) = text.strip_prefix("artifact://") {
        return TabSpec::artifact(base, name);
    }
    if text.starts_with("http://")
        || text.starts_with("https://")
        || text.starts_with("about:")
        || text.starts_with("file://")
    {
        return TabSpec::web(text);
    }
    if text.starts_with('/') {
        let url = format!("{base}{text}");
        return TabSpec {
            kind: TabKind::Web,
            title: web_title(&url),
            address: url.clone(),
            url,
        };
    }
    if has_doc_extension(text) || text.starts_with("./") || text.starts_with("../") {
        return TabSpec::doc(base, text.trim_start_matches("./"));
    }
    let first_seg = text.split('/').next().unwrap_or("");
    if !text.contains(' ') && first_seg.contains('.') {
        return TabSpec::web(&format!("https://{text}"));
    }
    TabSpec::doc(base, text)
}

/// Friendly address text for a URL that came from our own history.
///
/// A free function (rather than a method on `BrowserPanel`) so callers that
/// already hold a mutable borrow of one of its tabs can still resolve it.
fn friendly_address(base: &str, url: &str) -> String {
    let app_prefix = format!("{base}/__preview/app");
    let file_prefix = format!("{base}/__preview/file?path=");
    let artifact_prefix = format!("{base}/__preview/artifact?path=");
    if url == app_prefix {
        "mini-app://app".to_string()
    } else if let Some(rest) = url.strip_prefix(&file_prefix) {
        format!("doc://{}", percent_decode(rest))
    } else if let Some(rest) = url.strip_prefix(&artifact_prefix) {
        format!("artifact://{}", percent_decode(rest))
    } else {
        url.to_string()
    }
}

struct BrowserTab {
    #[allow(dead_code)]
    id: u64,
    kind: TabKind,
    title: String,
    url: String,
    address: String,
    history: Vec<String>,
    cursor: usize,
}

/// 标签条里能复用的那一项：地址完全相同就复用它，不另开一个一样的标签。
///
/// 空白页（`TabSpec::blank()`，地址是空串）不参与复用 —— 「+」要的就是一张新的
/// 空白页。
fn reusable_tab_index(tabs: &[BrowserTab], address: &str) -> Option<usize> {
    if address.is_empty() {
        return None;
    }
    tabs.iter().position(|tab| tab.address == address)
}

/// What the panel currently shows, with just enough detail to rebuild it in
/// the other host (docked column ↔ its own window): the tabs in order plus the
/// active index. Navigation history and scroll position are deliberately not
/// part of it — see `BrowserPanelEvent::ToggleDockRequested`.
#[derive(Clone, Debug)]
pub struct PanelSnapshot {
    pub tabs: Vec<TabSpec>,
    pub active: usize,
}

/// The tabbed browser panel that hosts one reused `gpui-webview` WebView.
///
/// It is a plain GPUI view: the developer shell renders it as the docked
/// right-hand column, so the native WebView is placed by the same layout that
/// places the rest of the shell and stays attached when the window is resized.
/// Inside a `PreviewWindow` the very same panel is the detached placement.
/// One WebView serves every tab — switching tabs navigates it instead of
/// keeping one native view per tab.
pub struct BrowserPanel {
    base: String,
    tabs: Vec<BrowserTab>,
    active: usize,
    next_id: u64,
    /// `true` when the panel lives in its own window: the strip's dock toggle
    /// then offers "dock back" instead of "open in its own window".
    is_detached: bool,
    webview: Entity<gpui_webview::WebView>,
    address_input: Entity<InputState>,
    /// 标签条横向滚动的句柄：`scroll_to_item` 的下标数的是滚动容器
    /// （`preview-tab-row`）的直接子元素，所以那里只能放标签块本身。
    tab_scroll: ScrollHandle,
    /// 「选择元素」拾取模式的开关状态。工具栏按钮靠它保持高亮；不进
    /// `PanelSnapshot`——换宿主（停靠 ↔ 独立窗）时拾取模式跟着退出，
    /// 免得重建出来的面板以为自己还在拾取。
    picking: bool,
    /// 设置里「调试模式」的当前值：只有开着，工具栏才出现「选择元素」按钮
    /// （[`Self::set_debug_mode`] 随设置开关同步）。
    debug_mode: bool,
    /// 页面回传的消息（选中的元素、Esc 退出、页面加载完）。`wry` 的回调跑在
    /// WebView 自己的线程上，改不了 GPUI 状态，只能先丢进这里，由
    /// [`Self::pick_tick`] 在主线程上取。
    pick_inbox: Receiver<PickerInbox>,
    /// 拾取轮询是否已经在跑（克隆出来的面板会有好几个 `BrowserPanel`，各自的
    /// 收件箱互不相干，所以标志跟着面板走）。
    pick_tick_active: bool,
    _subscriptions: Vec<Subscription>,
}

/// 收件箱里的东西：来自页面的 IPC 消息，或者「这一页加载完了」。
///
/// 后者是必要的：注入脚本每次导航都会重跑一遍，页面里的 `armed` 状态跟着重置，
/// 所以加载完得按面板当前的开关再下发一次。
enum PickerInbox {
    FromPage(String),
    PageLoaded,
}

/// 拾取轮询的间隔。人点一下按钮到高亮消失之间有一段响应时间，这个粒度足够，
/// 又不至于让收件箱空转太久。
const PICK_TICK_MS: u64 = 80;

/// 给 WebView 挂上拾取器：初始化脚本 + IPC 回传 + 页面加载回调。
///
/// `with_initialization_script` 是构建期挂的（运行时改不了），所以脚本跟着
/// builder 一起走：每个导航都会自动重跑一遍，页面里的 `armed` 由面板按开关下发。
fn picker_builder(
    builder: wry::WebViewBuilder,
    inbox: std::sync::mpsc::Sender<PickerInbox>,
) -> wry::WebViewBuilder {
    let ipc_inbox = inbox.clone();
    builder
        .with_initialization_script(picker::SCRIPT)
        .with_ipc_handler(move |request| {
            let _ = ipc_inbox.send(PickerInbox::FromPage(request.body().clone()));
        })
        .with_on_page_load_handler(move |event, _url| {
            if matches!(event, wry::PageLoadEvent::Finished) {
                let _ = inbox.send(PickerInbox::PageLoaded);
            }
        })
}

/// What the panel asks its host (the main window, or the detached window) to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrowserPanelEvent {
    /// The user closed the last tab, or the strip's close button: the host
    /// drops the panel, which releases the WebView.
    CloseRequested,
    /// The user pressed the dock toggle on the strip: the preview should move
    /// to the other placement. The WebView is bound to the window it was built
    /// in and cannot be moved, so the host rebuilds the panel from
    /// `BrowserPanel::snapshot` instead of migrating it.
    ToggleDockRequested,
    /// 独立窗口条纹上的「返回对话」：关掉独立预览窗，主窗口回到对话页。
    BackToChat,
    /// 「选择元素」选中了页面上的一个元素：宿主把它写成一行描述放进对话。
    /// 拾取模式在选中那一刻已经退出，宿主不需要再回头关掉什么。
    ElementPicked(Box<PickedElement>),
}

impl EventEmitter<BrowserPanelEvent> for BrowserPanel {}

impl BrowserPanel {
    pub fn new(
        base: String,
        initial: Vec<TabSpec>,
        debug_mode: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_with(base, initial, None, false, debug_mode, window, cx)
    }

    /// Build a panel, optionally restoring the active tab of a snapshot taken
    /// from the other placement (`detached` = living in its own window).
    pub fn new_with(
        base: String,
        initial: Vec<TabSpec>,
        active: Option<usize>,
        detached: bool,
        debug_mode: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // 拾取器的消息从这里进面板：`wry` 的回调在 WebView 自己的线程上跑，
        // 改不了 GPUI 状态，只能先丢进通道，等 [`Self::pick_tick`] 来取。
        let (pick_tx, pick_rx) = std::sync::mpsc::channel();
        let webview = cx.new(|cx| {
            gpui_webview::WebView::build(picker_builder(wry::WebViewBuilder::new(), pick_tx), window, cx)
                .expect("failed to create WebView")
        });
        let address_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::ui::i18n::tr(
                "输入网址或文档路径，回车打开",
                "Enter a URL or document path and press Enter",
            ))
        });
        let mut this = Self {
            base,
            tabs: Vec::new(),
            active: 0,
            next_id: 1,
            is_detached: detached,
            webview,
            address_input,
            tab_scroll: ScrollHandle::new(),
            picking: false,
            debug_mode,
            pick_inbox: pick_rx,
            pick_tick_active: false,
            _subscriptions: Vec::new(),
        };
        for spec in initial {
            this.push_tab(spec);
        }
        if this.tabs.is_empty() {
            // 没有指定标签就开一张空白页：默认去加载工作区 `index.html` 会在没有这个
            // 文件的项目里直接开出一张 404。
            this.push_tab(TabSpec::blank());
        }
        this.active = active
            .filter(|index| *index < this.tabs.len())
            .unwrap_or_else(|| this.tabs.len() - 1);
        let sub = cx.subscribe_in(
            &this.address_input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    let text = state.read(cx).value().to_string();
                    this.navigate_input(&text, window, cx);
                }
            },
        );
        this._subscriptions.push(sub);
        this.load_active(cx);
        this.sync_address(window, cx);
        this.reveal_active_tab();
        // 空白页没什么可看的：光标直接落在地址栏，省得用户再点一下。
        if this
            .tabs
            .get(this.active)
            .is_some_and(|tab| tab.url == "about:blank")
        {
            this.address_input
                .update(cx, |state, cx| state.focus(window, cx));
        }
        this
    }

    fn push_tab(&mut self, spec: TabSpec) -> usize {
        let id = self.next_id;
        self.next_id += 1;
        self.tabs.push(BrowserTab {
            id,
            kind: spec.kind,
            title: spec.title,
            url: spec.url.clone(),
            address: spec.address,
            history: vec![spec.url],
            cursor: 0,
        });
        self.tabs.len() - 1
    }

    /// 把当前标签滚进标签条的可视范围：`scroll_to_item` 只滚「刚好露全」
    /// 所需的距离，不会把整条拉回开头。下标与 `tabs` 一一对应——见
    /// `tab_scroll` 字段上的说明。
    fn reveal_active_tab(&self) {
        self.tab_scroll.scroll_to_item(self.active);
    }

    fn load_active(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active) else {
            return;
        };
        let url = tab.url.clone();
        self.webview.update(cx, |view, _| view.load_url(&url));
    }

    fn sync_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let address = self
            .tabs
            .get(self.active)
            .map(|tab| tab.address.clone())
            .unwrap_or_default();
        self.address_input
            .update(cx, |state, cx| state.set_value(address, window, cx));
    }

    /// Open a new tab and make it active.
    pub fn open_tab(&mut self, spec: TabSpec, window: &mut Window, cx: &mut Context<Self>) {
        let index = self.push_tab(spec);
        self.active = index;
        self.load_active(cx);
        self.sync_address(window, cx);
        self.reveal_active_tab();
        cx.notify();
    }

    /// 打开一个标签；同一地址已经在标签条里就只把它激活，不另开一个一样的标签。
    ///
    /// 消息里的产物 chip、输入框下方的产物列表都会反复点同一张稿子 —— 每次点都
    /// 压一个新标签进去，标签条很快就满是一排同名页。
    pub fn open_or_focus_tab(
        &mut self,
        spec: TabSpec,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match reusable_tab_index(&self.tabs, &spec.address) {
            Some(index) => {
                self.switch_tab(index, window, cx);
                // 已经停在这一页时 `switch_tab` 直接返回：仍然要重绘，宿主（独立窗）
                // 靠这次请求把窗口带到前台。
                cx.notify();
            }
            None => self.open_tab(spec, window, cx),
        }
    }

    fn navigate_input(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let spec = resolve_address(&self.base, text);
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.kind = spec.kind;
            tab.title = spec.title;
            tab.url = spec.url.clone();
            tab.address = spec.address.clone();
            tab.history.truncate(tab.cursor + 1);
            if tab.history.last() != Some(&spec.url) {
                tab.history.push(spec.url.clone());
            }
            tab.cursor = tab.history.len().saturating_sub(1);
            let url = tab.url.clone();
            self.webview.update(cx, |view, _| view.load_url(&url));
            self.address_input
                .update(cx, |state, cx| state.set_value(spec.address, window, cx));
        }
        cx.notify();
    }

    fn switch_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.tabs.len() || index == self.active {
            return;
        }
        self.active = index;
        self.load_active(cx);
        self.sync_address(window, cx);
        self.reveal_active_tab();
        cx.notify();
    }

    fn new_blank_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let index = self.push_tab(TabSpec::blank());
        self.active = index;
        self.load_active(cx);
        self.address_input.update(cx, |state, cx| {
            state.set_value(String::new(), window, cx);
            state.focus(window, cx);
        });
        self.reveal_active_tab();
        cx.notify();
    }

    fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        self.tabs.remove(index);
        if self.tabs.is_empty() {
            // Nothing left to show: the host closes the panel (and with it the
            // WebView) instead of leaving an empty dock behind.
            cx.emit(BrowserPanelEvent::CloseRequested);
            return;
        }
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len() - 1;
        } else if index < self.active {
            self.active -= 1;
        }
        self.load_active(cx);
        self.sync_address(window, cx);
        self.reveal_active_tab();
        cx.notify();
    }

    fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut changed = false;
        let base = self.base.clone();
        if let Some(tab) = self.tabs.get_mut(self.active) {
            if tab.cursor > 0 {
                tab.cursor -= 1;
                let url = tab.history[tab.cursor].clone();
                tab.url = url.clone();
                tab.address = friendly_address(&base, &url);
                changed = true;
            }
        }
        if changed {
            self.load_active(cx);
            self.sync_address(window, cx);
            cx.notify();
        }
    }

    fn go_forward(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut changed = false;
        let base = self.base.clone();
        if let Some(tab) = self.tabs.get_mut(self.active) {
            if tab.cursor + 1 < tab.history.len() {
                tab.cursor += 1;
                let url = tab.history[tab.cursor].clone();
                tab.url = url.clone();
                tab.address = friendly_address(&base, &url);
                changed = true;
            }
        }
        if changed {
            self.load_active(cx);
            self.sync_address(window, cx);
            cx.notify();
        }
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.load_active(cx);
    }

    /// 「选择元素」：切换拾取模式，按钮保持高亮表示模式还在。
    ///
    /// 开关状态在 Rust 这边，页面里的 `armed` 由 `evaluate_script` 下发：注入脚本
    /// 每次导航都会重跑一遍、`armed` 跟着回到 `false`，所以页面加载完还得按当前
    /// 开关再下发一次（见 [`Self::pick_tick`] 的 `PageLoaded`）。
    fn toggle_picking(&mut self, cx: &mut Context<Self>) {
        self.picking = !self.picking;
        if self.picking {
            // 拾取模式关着的这段时间里积下的消息（导航发的 `PageLoaded`）不该被当成
            // 这一轮的新鲜事，尤其是别拿去重新下发开关。
            while self.pick_inbox.try_recv().is_ok() {}
            self.evaluate_page_script(picker::ARM_JS, cx);
            self.ensure_pick_ticker(cx);
        } else {
            self.evaluate_page_script(picker::DISARM_JS, cx);
        }
        cx.notify();
    }

    /// 同步设置里的「调试模式」：关掉时顺带退出拾取模式——按钮会跟着消失，页面里
    /// 那层高亮也得一起收掉，否则用户找不到退出的入口。
    pub fn set_debug_mode(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.debug_mode == on {
            return;
        }
        self.debug_mode = on;
        if !on && self.picking {
            self.toggle_picking(cx);
        }
        cx.notify();
    }

    /// 在页面里跑一段脚本。页面还没加载完、或者脚本被 CSP 拦下时，脚本自己会短路
    /// （见 `picker::ARM_JS` 的 `&&`），失败不往上报。
    fn evaluate_page_script(&mut self, script: &str, cx: &mut Context<Self>) {
        self.webview.update(cx, |view, _| {
            let _ = view.evaluate_script(script);
        });
    }

    /// 拾取轮询：只在拾取模式开着时才跑，退出后自己停掉（和 `ensure_lsp_ticker`
    /// 同一个写法）。
    fn ensure_pick_ticker(&mut self, cx: &mut Context<Self>) {
        if self.pick_tick_active || !self.picking {
            return;
        }
        self.pick_tick_active = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(PICK_TICK_MS))
                    .await;
                let keep_going = this
                    .update(cx, |this, cx| {
                        this.pick_tick(cx);
                        if this.picking {
                            true
                        } else {
                            this.pick_tick_active = false;
                            false
                        }
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    /// 收这一轮页面回传的消息：选中的元素交给宿主、页面里按 Esc 退出、页面加载完
    /// 把开关重新下发。
    fn pick_tick(&mut self, cx: &mut Context<Self>) {
        let mut picked = None;
        let mut cancelled = false;
        let mut page_loaded = false;
        while let Ok(message) = self.pick_inbox.try_recv() {
            match message {
                PickerInbox::FromPage(body) => match picker::parse(&body) {
                    Some(picker::PageMessage::Pick(element)) => picked = Some(element),
                    Some(picker::PageMessage::Cancel) => cancelled = true,
                    None => {}
                },
                PickerInbox::PageLoaded => page_loaded = true,
            }
        }
        if page_loaded && self.picking {
            self.evaluate_page_script(picker::ARM_JS, cx);
        }
        if let Some(element) = picked {
            // 页面那头选中时已经自己 disarm 了：这里跟着退出，按钮不再高亮，再点
            // 一次就是重新开始拾取。
            self.picking = false;
            cx.emit(BrowserPanelEvent::ElementPicked(Box::new(element)));
            cx.notify();
        } else if cancelled && self.picking {
            self.picking = false;
            cx.notify();
        }
    }

    /// What to carry over when the preview moves to the other placement: the
    /// tabs in strip order plus the active index. History / scroll / the
    /// half-typed address are not carried (the panel is rebuilt, not moved).
    pub fn snapshot(&self) -> PanelSnapshot {
        PanelSnapshot {
            tabs: self
                .tabs
                .iter()
                .map(|tab| TabSpec {
                    kind: tab.kind,
                    title: tab.title.clone(),
                    url: tab.url.clone(),
                    address: tab.address.clone(),
                })
                .collect(),
            active: self.active.min(self.tabs.len().saturating_sub(1)),
        }
    }

    /// Title of the tab on screen — the detached window's title uses it.
    pub fn active_title(&self) -> String {
        self.tabs
            .get(self.active)
            .map(|tab| tab.title.clone())
            .unwrap_or_default()
    }

    /// 当前标签的地址（产物是 `artifact://<相对路径>`）：软件据此判断某张稿子是不是
    /// 已经开在用户眼前，不再重复打开。
    pub fn active_address(&self) -> String {
        self.tabs
            .get(self.active)
            .map(|tab| tab.address.clone())
            .unwrap_or_default()
    }
}

impl Render for BrowserPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // --- tab strip -----------------------------------------------------
        let tabs: Vec<(usize, TabKind, String, bool)> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| (index, tab.kind, tab.title.clone(), index == self.active))
            .collect();
        // The tabs scroll sideways in their own viewport: the dock is narrow
        // and a second row of tabs would eat the page. The 「+」and the window
        // buttons stay pinned outside the viewport, so they never scroll away.
        let mut tab_row = ui::h_flex()
            .id("preview-tab-row")
            .flex_1()
            .min_w_0()
            .h_full()
            .gap(px(4.))
            .items_center()
            .overflow_x_scroll()
            .lock_scroll_axis()
            .track_scroll(&self.tab_scroll);
        for (index, kind, title, active) in tabs {
            let tab_chip = ui::h_flex()
                .id(("preview-tab", index))
                .h(px(24.))
                .px(px(7.))
                .gap(px(5.))
                .items_center()
                .rounded(px(6.))
                .cursor_pointer()
                // Fixed width: tabs keep their own width and scroll instead of
                // shrinking until the title wraps onto a second line.
                .flex_shrink_0()
                .min_w(px(72.))
                .max_w(px(150.))
                .when(active, |s| {
                    s.bg(c(theme::SURFACE))
                        .border_1()
                        .border_color(c(theme::LINE))
                })
                .when(!active, |s| s.hover(|h| h.bg(c(theme::SURFACE))))
                .child(ui::icon(
                    kind.icon(),
                    11.,
                    if active {
                        theme::BRAND_600
                    } else {
                        theme::INK_4
                    },
                ))
                .child(
                    ui::t(
                        title,
                        11.5,
                        if active { theme::INK } else { theme::INK_3 },
                    )
                    .flex_1()
                    .min_w_0()
                    .truncate(),
                )
                .child(
                    div()
                        .id(("preview-tab-close", index))
                        .occlude()
                        .size(px(14.))
                        .rounded(px(4.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .hover(|h| h.bg(c(theme::LINE_SOFT)))
                        .child(ui::icon(IconName::X, 10., theme::INK_4))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.close_tab(index, window, cx);
                        })),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.switch_tab(index, window, cx);
                }));
            tab_row = tab_row.child(tab_chip);
        }

        let strip = ui::h_flex()
            .h(px(32.))
            .px(px(6.))
            .gap(px(4.))
            .items_center()
            .flex_shrink_0()
            .min_w_0()
            .bg(c(theme::SURFACE_SOFT))
            .border_b_1()
            .border_color(c(theme::LINE))
            .child(
                ui::h_flex()
                    .id("preview-tab-viewport")
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(tab_row)
                    // A plain wheel only has the vertical axis and the scroller
                    // locks to the gesture's axis, so the mask turns wheel steps
                    // into sideways scrolling of the same strip.
                    .child(ScrollableMask::vertical_wheel(&self.tab_scroll)),
            )
            .child(
                div()
                    .id("preview-tab-new")
                    .flex_shrink_0()
                    .size(px(24.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|h| h.bg(c(theme::SURFACE)))
                    .child(ui::icon(IconName::Plus, 12., theme::INK_3))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.new_blank_tab(window, cx);
                    })),
            )
            .when(self.is_detached, |s| {
                // 只有独立预览窗里才有「返回对话」：它的条纹就是窗口顶栏，
                // 全屏（系统标题栏隐掉）时也留得住这个回主窗对话的入口。
                s.child(
                    ui::h_flex()
                        .id("preview-back-to-chat")
                        .h(px(22.))
                        .px(px(7.))
                        .gap(px(4.))
                        .items_center()
                        .flex_shrink_0()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .bg(c(theme::SURFACE))
                        .border_1()
                        .border_color(c(theme::LINE))
                        .hover(|h| h.bg(c(theme::BRAND_50)))
                        .child(ui::icon(IconName::MessageSquare, 11., theme::INK_3))
                        .child(ui::t(
                            crate::ui::i18n::tr("返回对话", "Back to chat"),
                            11.5,
                            theme::INK_2,
                        ))
                        .tooltip({
                            let hint: SharedString = crate::ui::i18n::tr(
                                "关闭预览，回到主窗口的对话",
                                "Close the preview and go back to the chat",
                            )
                            .into();
                            move |window, cx| {
                                gpui_kit::component::tooltip::Tooltip::new(hint.clone())
                                    .build(window, cx)
                            }
                        })
                        .on_click(cx.listener(|_this, _, _window, cx| {
                            cx.emit(BrowserPanelEvent::BackToChat);
                        })),
                )
            })
            .child(
                div()
                    .id("preview-dock-toggle")
                    .flex_shrink_0()
                    .size(px(24.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|h| h.bg(c(theme::SURFACE)))
                    .tooltip({
                        let hint: SharedString = if self.is_detached {
                            crate::ui::i18n::tr(
                                "附着回主窗",
                                "Dock back into the window",
                            )
                            .into()
                        } else {
                            crate::ui::i18n::tr("在独立窗口打开", "Open in its own window")
                                .into()
                        };
                        move |window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(hint.clone())
                                .build(window, cx)
                        }
                    })
                    .child(ui::icon(
                        if self.is_detached {
                            IconName::PanelRight
                        } else {
                            IconName::AppWindow
                        },
                        12.,
                        theme::INK_3,
                    ))
                    .on_click(cx.listener(|_this, _, _window, cx| {
                        cx.emit(BrowserPanelEvent::ToggleDockRequested);
                    })),
            )
            .child(
                div()
                    .id("preview-close")
                    .flex_shrink_0()
                    .size(px(24.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|h| h.bg(c(theme::SURFACE)))
                    .child(ui::icon(IconName::X, 12., theme::INK_3))
                    .on_click(cx.listener(|_this, _, _window, cx| {
                        cx.emit(BrowserPanelEvent::CloseRequested);
                    })),
            );

        // --- address bar ---------------------------------------------------
        let address_box = ui::h_flex()
            .flex_1()
            .min_w_0()
            .h(px(28.))
            .px(px(8.))
            .gap(px(5.))
            .items_center()
            .rounded(px(7.))
            .bg(c(theme::SURFACE_SOFT))
            .border_1()
            .border_color(c(theme::LINE))
            .child(ui::icon(IconName::Globe, 12., theme::INK_4))
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&self.address_input)
                        .id("preview-address")
                        .appearance(false)
                        .bordered(false)
                        .h(px(26.))
                        .w_full()
                        .px(px(2.))
                        .text_size(px(12.))
                        .text_color(c(theme::INK)),
                ),
            );

        let toolbar = ui::h_flex()
            .h(px(38.))
            .px(px(8.))
            .gap(px(4.))
            .items_center()
            .flex_shrink_0()
            .bg(c(theme::SURFACE))
            .border_b_1()
            .border_color(c(theme::LINE))
            .child(
                ui::icon_btn("preview-back", IconName::ArrowLeft, theme::INK_3, theme::SURFACE_SOFT)
                    .size(px(26.))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.go_back(window, cx);
                    })),
            )
            .child(
                ui::icon_btn("preview-forward", IconName::ArrowRight, theme::INK_3, theme::SURFACE_SOFT)
                    .size(px(26.))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.go_forward(window, cx);
                    })),
            )
            .child(
                ui::icon_btn("preview-reload", IconName::RotateCw, theme::INK_3, theme::SURFACE_SOFT)
                    .size(px(26.))
                    .on_click(cx.listener(|this, _, _window, cx| {
                        this.reload(cx);
                        cx.notify();
                    })),
            )
            .child(address_box);

        // 「选择元素」：脚本由 [`picker_builder`] 随 WebView 一起挂上，但按钮只在
        // 设置里开着「调试模式」时出现（`set_debug_mode` 随开关同步）。
        let toolbar = toolbar.when(self.debug_mode, |bar| {
            bar.child(
                ui::icon_btn(
                    "preview-select-element",
                    IconName::SquareDashedMousePointer,
                    if self.picking {
                        theme::BRAND_600
                    } else {
                        theme::INK_3
                    },
                    theme::SURFACE_SOFT,
                )
                .size(px(26.))
                .when(self.picking, |s| {
                    s.bg(c(theme::BRAND_50))
                        .border_1()
                        .border_color(c(theme::BRAND_600))
                })
                .tooltip({
                    let hint: SharedString = if self.picking {
                        crate::ui::i18n::tr(
                            "退出选择元素",
                            "Stop selecting elements",
                        )
                        .into()
                    } else {
                        crate::ui::i18n::tr(
                            "选择元素：点页面上的元素发给对话",
                            "Select an element on the page to send to the chat",
                        )
                        .into()
                    };
                    move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(hint.clone())
                            .build(window, cx)
                    }
                })
                .on_click(cx.listener(|this, _, _window, cx| {
                    this.toggle_picking(cx);
                })),
            )
        });

        let footer = ui::h_flex()
            .h(px(30.))
            .px(px(10.))
            .gap(px(6.))
            .items_center()
            .flex_shrink_0()
            .bg(c(theme::SURFACE_SOFT))
            .border_t_1()
            .border_color(c(theme::LINE))
            .child(ui::dot(theme::GREEN))
            .child(ui::t(
                crate::ui::i18n::tr("本地预览 · 自动刷新 · 关闭即释放", "Local preview · auto refresh · freed on close"),
                11.,
                theme::INK_3,
            ))
            .child(div().flex_1());

        v_flex()
            .size_full()
            .min_w_0()
            .bg(c(theme::SURFACE))
            .font_family(theme::ui_font())
            .text_color(c(theme::INK))
            .child(strip)
            .child(toolbar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(self.webview.clone()),
            )
            .child(footer)
    }
}

#[cfg(test)]
mod tests {
    // No `use super::*` here: the parent glob-imports `gpui_kit::*`, whose
    // `test` macro would shadow the built-in `#[test]` attribute.
    use super::{
        csv_to_html, friendly_address, missing_page, percent_decode, percent_encode,
        resolve_address, reusable_tab_index, scan_documents, BrowserTab, TabKind,
    };
    use std::path::Path;

    const BASE: &str = "http://127.0.0.1:4444";

    #[test]
    fn address_bar_aliases_resolve_to_their_tab_kind() {
        let app = resolve_address(BASE, "mini-app://app");
        assert_eq!(app.kind, TabKind::MiniApp);
        assert_eq!(app.url, format!("{BASE}/__preview/app"));

        let doc = resolve_address(BASE, "doc://docs/需求.xlsx");
        assert_eq!(doc.kind, TabKind::Doc);
        assert!(doc.url.contains("/__preview/file?path="));
        assert_eq!(doc.title, "需求.xlsx");

        let artifact = resolve_address(BASE, "artifact://report.pdf");
        assert_eq!(artifact.kind, TabKind::Artifact);
        assert!(artifact.url.contains("/__preview/artifact?path="));
        assert_eq!(artifact.title, "report.pdf");
    }

    #[test]
    fn address_bar_guesses_between_urls_and_documents() {
        assert_eq!(
            resolve_address(BASE, "example.com").url,
            "https://example.com"
        );
        assert_eq!(
            resolve_address(BASE, "https://example.com/a").kind,
            TabKind::Web
        );
        assert_eq!(resolve_address(BASE, "docs/notes.pdf").kind, TabKind::Doc);
        assert_eq!(resolve_address(BASE, "./notes.csv").kind, TabKind::Doc);
        // An empty address opens a blank tab instead of a broken URL.
        assert_eq!(resolve_address(BASE, "   ").url, "about:blank");
    }

    #[test]
    fn reopening_the_same_address_reuses_its_tab() {
        // 消息里的产物 chip 与输入框下方的产物列表都会反复点同一张稿：地址相同就
        // 复用它，别每点一次压一个新标签；空白页的地址是空串，不参与复用。
        let tab = |address: &str| BrowserTab {
            id: 1,
            kind: TabKind::Artifact,
            title: String::new(),
            url: String::new(),
            address: address.to_string(),
            history: Vec::new(),
            cursor: 0,
        };
        let tabs = vec![tab("artifact://甲.html"), tab(""), tab("artifact://乙.html")];
        assert_eq!(reusable_tab_index(&tabs, "artifact://乙.html"), Some(2));
        assert_eq!(reusable_tab_index(&tabs, "artifact://丙.html"), None);
        assert_eq!(reusable_tab_index(&tabs, ""), None);
        assert_eq!(reusable_tab_index(&[], "artifact://甲.html"), None);
    }

    #[test]
    fn binary_documents_route_to_the_browser_not_the_editor() {
        assert!(super::is_binary_document("报告.xlsx"));
        assert!(super::is_binary_document("a.PDF"));
        assert!(!super::is_binary_document("notes.md"));
        assert!(!super::is_binary_document("main.rs"));
    }

    #[test]
    fn unknown_text_files_are_previewed_as_plain_text() {
        // 扩展名不认识（`Makefile` / `.env` …）但内容是可读文本：按纯文本给预览。
        assert!(super::looks_like_text(b"all:\n\tcargo build\n"));
        assert!(super::looks_like_text(b""));
        // 真的二进制：带 NUL 或不是合法 UTF-8 的不当文本。
        assert!(!super::looks_like_text(b"\x7fELF\x02\x01\x01\x00"));
        assert!(!super::looks_like_text(&[0xff, 0xfe, 0x00, 0x41]));
        // 扩展名认识的照旧按扩展名定的类型走。
        assert_eq!(super::content_type(Path::new("a/b.rs")), "text/plain; charset=utf-8");
        assert_eq!(
            super::content_type(Path::new("Makefile")),
            "application/octet-stream"
        );
    }

    #[test]
    fn percent_encoding_round_trips_non_ascii_names() {
        let rel = "报告/2024 年度.xlsx";
        let encoded = percent_encode(rel);
        assert!(!encoded.contains('/'));
        assert_eq!(percent_decode(&encoded), rel);
    }

    #[test]
    fn csv_becomes_an_escaped_table() {
        let html = csv_to_html("a.csv", "name,note\n<b>x</b>,\"a,b\"\n");
        assert!(html.contains("<td>&lt;b&gt;x&lt;/b&gt;</td>"));
        assert!(html.contains("<td>a,b</td>"));
    }

    #[test]
    fn server_urls_map_back_to_friendly_addresses() {
        let doc = format!("{BASE}/__preview/file?path={}", percent_encode("报告.xlsx"));
        assert_eq!(friendly_address(BASE, &doc), "doc://报告.xlsx");
        assert_eq!(
            friendly_address(BASE, &format!("{BASE}/__preview/app")),
            "mini-app://app"
        );
        assert_eq!(
            friendly_address(BASE, "https://example.com"),
            "https://example.com"
        );
    }

    #[test]
    fn a_missing_file_gets_a_readable_page_instead_of_a_bare_404() {
        let page = missing_page(std::path::Path::new("/w/app/<index>.html"));
        assert!(page.starts_with("<!doctype html>"));
        // 路径原样点名（作为说明的一部分），但尖括号要转义：那是一张网页。
        assert!(page.contains("/w/app/&lt;index&gt;.html"));
        assert!(page.contains("<p class=\"empty\">"));
    }

    #[test]
    fn document_scan_skips_hidden_and_dependency_folders() {
        let dir = std::env::temp_dir().join(format!(
            "aiapp-preview-scan-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(dir.join("docs")).unwrap();
        std::fs::create_dir_all(dir.join("node_modules/pkg")).unwrap();
        std::fs::create_dir_all(dir.join(".hidden")).unwrap();
        std::fs::write(dir.join("docs/需求.xlsx"), b"x").unwrap();
        std::fs::write(dir.join("README.md"), b"# hi").unwrap();
        std::fs::write(dir.join("node_modules/pkg/readme.md"), b"# no").unwrap();
        std::fs::write(dir.join(".hidden/secret.pdf"), b"%PDF").unwrap();
        let found = scan_documents(&dir);
        assert!(found.contains(&"docs/需求.xlsx".to_string()));
        assert!(found.contains(&"README.md".to_string()));
        assert!(!found.iter().any(|rel| rel.contains("node_modules")));
        assert!(!found.iter().any(|rel| rel.contains(".hidden")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
