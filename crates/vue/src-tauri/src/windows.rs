//! Per-app windows.
//!
//! Every mini app runs in its own native window (one WebView per app, one label per app),
//! so apps are isolated from each other and from the shell UI. Windows are identified by
//! `app-<id>`: launching the same app twice only focuses the existing window.
//!
//! The window URL is the shell's `index.html`; the app id / backend / language are handed
//! over through an initialization script (`window.__AIAPP_BOOT__`) because it works
//! identically in dev (Vite dev server) and in a packaged build (custom protocol).

use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};

/// Window label prefix shared with the frontend (`src/shared/desktop.ts`).
pub const APP_WINDOW_PREFIX: &str = "app-";

/// Turn an app id into a legal Tauri window label (`[A-Za-z0-9_-]`, bounded length).
pub fn app_window_label(app_id: &str) -> String {
    let mut safe: String = app_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    safe.truncate(48);
    format!("{APP_WINDOW_PREFIX}{safe}")
}

/// Open (or focus) the window that runs one app.
pub fn open_app_window(
    app: &AppHandle,
    app_id: &str,
    title: Option<String>,
    backend: Option<String>,
    lang: Option<String>,
) -> Result<(), String> {
    let app_id = app_id.trim();
    if app_id.is_empty() {
        return Err("app id is required".into());
    }
    let label = app_window_label(app_id);

    // Already open: bring it to the front instead of creating a second window.
    if let Some(window) = app.get_webview_window(&label) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        return Ok(());
    }

    let boot = serde_json::json!({
        "app": app_id,
        "backend": backend,
        "lang": lang,
    });
    let script = format!(
        "window.__AIAPP_BOOT__ = {};",
        serde_json::to_string(&boot).map_err(|e| e.to_string())?
    );

    WebviewWindowBuilder::new(app, &label, WebviewUrl::App("index.html".into()))
        .title(
            title
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| format!("aiapp · {app_id}")),
        )
        .inner_size(1024.0, 760.0)
        .min_inner_size(420.0, 320.0)
        .center()
        .initialization_script(&script)
        .build()
        .map_err(|e| format!("failed to open the app window: {e}"))?;

    Ok(())
}

/// Close every mini-app window (switching personal/org context must not leave the previous
/// identity's app window open).
pub fn close_app_windows(app: &AppHandle) {
    for (label, window) in app.webview_windows() {
        if label.starts_with(APP_WINDOW_PREFIX) {
            let _ = window.close();
        }
    }
}

/// One `aiapp://open` hand-off parsed from a URL.
#[derive(Debug, PartialEq, Eq)]
pub struct DeepLinkRequest {
    pub app_id: String,
    pub backend: Option<String>,
    pub lang: Option<String>,
}

/// Parse `aiapp://open?app=<id>&backend=<url>&lang=<zh|en>`.
///
/// `aiapp:///open?app=<id>` (empty host) is accepted as well; any other action is ignored.
pub fn parse_deep_link(url: &str) -> Option<DeepLinkRequest> {
    let parsed = url::Url::parse(url).ok()?;
    let host = parsed.host_str().unwrap_or_default();
    let action = if host.is_empty() {
        parsed.path().trim_matches('/').to_string()
    } else {
        host.to_string()
    };
    if action != "open" {
        return None;
    }

    let mut app_id = None;
    let mut backend = None;
    let mut lang = None;
    for (key, value) in parsed.query_pairs() {
        match key.as_ref() {
            "app" | "id" => app_id = Some(value.into_owned()),
            "backend" => backend = Some(value.into_owned()),
            "lang" => lang = Some(value.into_owned()),
            _ => {}
        }
    }

    Some(DeepLinkRequest {
        app_id: app_id?,
        backend,
        lang,
    })
}

/// Handle an `aiapp://` URL by opening the window of the app it names.
pub fn open_from_url(app: &AppHandle, url: &str) {
    let Some(request) = parse_deep_link(url) else {
        return;
    };
    if let Err(e) = open_app_window(app, &request.app_id, None, request.backend, request.lang) {
        eprintln!("[aiapp] deep link failed: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_labels_are_window_safe() {
        assert_eq!(app_window_label("a1b2-c3"), "app-a1b2-c3");
        assert_eq!(app_window_label("a/b c"), "app-a-b-c");
        assert!(app_window_label(&"x".repeat(200)).len() <= APP_WINDOW_PREFIX.len() + 48);
    }

    #[test]
    fn parses_open_links() {
        assert_eq!(
            parse_deep_link("aiapp://open?app=abc&backend=http%3A%2F%2F127.0.0.1%3A8081&lang=zh"),
            Some(DeepLinkRequest {
                app_id: "abc".into(),
                backend: Some("http://127.0.0.1:8081".into()),
                lang: Some("zh".into()),
            })
        );
        assert_eq!(
            parse_deep_link("aiapp:///open?app=abc").map(|r| r.app_id),
            Some("abc".into())
        );
        assert_eq!(parse_deep_link("aiapp://other?app=abc"), None);
        assert_eq!(parse_deep_link("aiapp://open?x=1"), None);
        assert_eq!(parse_deep_link("https://example.com/open?app=abc"), None);
    }
}
