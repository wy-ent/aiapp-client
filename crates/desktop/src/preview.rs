//! On-demand preview: a tiny local static HTTP server for the workspace plus the
//! GPUI window that hosts the WebView. The main window never creates a WebView;
//! closing a preview window drops its WebView (and releases native resources).

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::v_flex;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::theme;
use crate::ui::{self, c};

/// Background static file server bound to 127.0.0.1 with an ephemeral port.
pub struct StaticServer {
    pub port: u16,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl StaticServer {
    pub fn start(root: PathBuf) -> std::io::Result<Self> {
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
                        handle_connection(&mut stream, &root);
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

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/index.html", self.port)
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

fn handle_connection(stream: &mut TcpStream, root: &Path) {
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
    let path_only = target.split(['?', '#']).next().unwrap_or("/");
    let decoded = percent_decode(path_only);
    let rel = decoded.trim_start_matches('/');
    let rel = if rel.is_empty() { "index.html" } else { rel };
    let candidate = match crate::workspace::safe_join(root, rel) {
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
    match fs::read(&path) {
        Ok(bytes) => {
            let mime = content_type(&path);
            if method == "HEAD" {
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
                    bytes.len()
                );
                let _ = stream.write_all(header.as_bytes());
            } else {
                let _ = write_response(stream, 200, mime, &bytes);
            }
        }
        Err(_) => {
            let body = format!("404 Not Found: {}", path.display());
            let _ = write_response(stream, 404, "text/plain; charset=utf-8", body.as_bytes());
        }
    }
    let _ = stream.flush();
}

fn write_response(stream: &mut TcpStream, status: u16, mime: &str, body: &[u8]) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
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
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "txt" | "md" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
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

/// A preview window hosting a `gpui-webview` WebView. Created on demand.
pub struct PreviewWindow {
    title: String,
    url: String,
    attached: bool,
    webview: Entity<gpui_webview::WebView>,
}

impl PreviewWindow {
    pub fn new(
        title: String,
        url: String,
        attached: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let webview = cx.new(|cx| {
            gpui_webview::WebView::build(wry::WebViewBuilder::new(), window, cx)
                .expect("failed to create WebView")
        });
        let load_url = url.clone();
        webview.update(cx, |view, _| view.load_url(&load_url));
        Self {
            title,
            url,
            attached,
            webview,
        }
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let url = self.url.clone();
        self.webview.update(cx, |view, _| view.load_url(&url));
    }

    fn open_detached(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.title.clone();
        let url = self.url.clone();
        let bounds = window.bounds();
        let origin = point(bounds.origin.x + px(120.), bounds.origin.y + px(80.));
        let options = crate::app::preview_window_options(title.clone(), origin, px(520.), px(680.));
        cx.spawn(async move |_this, cx| {
            let opened = cx
                .open_window(options, move |window, cx| {
                    cx.new(|cx| PreviewWindow::new(title, url, false, window, cx))
                })
                .await;
            if let Err(err) = opened {
                eprintln!("{}", crate::trf!("aiapp: 打开独立预览窗口失败：{err}", "aiapp: failed to open detached preview window: {err}", err = err));
            }
        })
        .detach();
    }
}

impl Render for PreviewWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let header = ui::h_flex()
            .h(px(38.))
            .px(px(10.))
            .gap(px(8.))
            .items_center()
            .flex_shrink_0()
            .bg(c(theme::SURFACE))
            .border_b_1()
            .border_color(c(theme::LINE))
            .child(ui::icon(IconName::Globe, 13., theme::INK_3))
            .child(ui::tb(self.title.clone(), 12., theme::INK, ui::ui_semibold()))
            .child(ui::pill("WebView", theme::BRAND_50, theme::BRAND_600))
            .child(div().flex_1())
            .child(
                ui::icon_btn("preview-reload", IconName::RotateCw, theme::INK_3, theme::SURFACE_SOFT)
                    .on_click(cx.listener(|this, _, _window, cx| {
                        this.reload(cx);
                        cx.notify();
                    })),
            )
            .child(
                ui::icon_btn("preview-close", IconName::X, theme::INK_3, theme::SURFACE_SOFT)
                    .on_click(cx.listener(|_this, _, window, _cx| {
                        window.remove_window();
                    })),
            );

        let footer = ui::h_flex()
            .h(px(32.))
            .px(px(10.))
            .gap(px(6.))
            .items_center()
            .flex_shrink_0()
            .bg(c(theme::SURFACE_SOFT))
            .border_t_1()
            .border_color(c(theme::LINE))
            .child(ui::dot(theme::GREEN))
            .child(if self.attached {
                ui::t(crate::i18n::tr("本地预览 · 自动刷新", "Local preview · auto refresh"), 11., theme::INK_3)
            } else {
                ui::t(crate::i18n::tr("独立预览窗口 · 关闭即释放", "Detached preview window · freed on close"), 11., theme::INK_3)
            })
            .child(div().flex_1())
            .child(
                div()
                    .id("preview-open-window")
                    .h(px(24.))
                    .px(px(9.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .text_size(px(11.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c(theme::BRAND_600))
                    .bg(c(theme::BRAND_50))
                    .hover(|s| s.bg(c(0xDBEAFE)))
                    .child(if self.attached { crate::i18n::tr("在窗口打开", "Open in window") } else { crate::i18n::tr("再开一个窗口", "Open another window") })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_detached(window, cx);
                        cx.notify();
                    })),
            );

        v_flex()
            .size_full()
            .bg(c(theme::SURFACE))
            .font_family(theme::ui_font())
            .text_color(c(theme::INK))
            .child(header)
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
