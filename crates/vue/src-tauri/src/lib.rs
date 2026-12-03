//! aiapp container: Tauri 2 shell for the aiapp ecosystem.
//!
//! One shell, one frontend, every target: desktop (macOS/Windows/Linux) and mobile (iOS/Android)
//! are built from this crate via `cargo tauri build` / `cargo tauri android|ios build`.
//!
//! Provides the native bridge (HostApi) and IPC commands for the container frontend.
//! The frontend is a WebView-based HTML/CSS/JS app that manages and runs AI apps.
//!
//! App windows: every mini app runs in its own native window (`src/windows.rs`). The web
//! client starts a desktop app through the `aiapp://open?app=<id>` deep link handled here.

pub mod bridge;
pub mod windows;

use std::sync::Mutex;
use tauri::Manager;
use tauri_plugin_deep_link::DeepLinkExt;
use tauri_plugin_shell::process::CommandChild;
use tauri_plugin_shell::ShellExt;

use aiapp_render::host_api::HostApi;

/// Local backend process bundled as a Tauri sidecar (standalone edition).
struct BackendSidecar(Mutex<Option<CommandChild>>);

/// Tauri IPC commands exposed to the frontend via `invoke()`.
pub mod commands {
    use super::*;

    /// Get an app's stored value.
    #[tauri::command]
    pub fn storage_get(key: String) -> Result<Option<Vec<u8>>, String> {
        let bridge = bridge::get();
        bridge.storage_get(&key).map_err(|e| e.to_string())
    }

    /// Set an app's stored value.
    #[tauri::command]
    pub fn storage_set(key: String, value: Vec<u8>) -> Result<(), String> {
        let bridge = bridge::get();
        bridge.storage_set(&key, &value).map_err(|e| e.to_string())
    }

    /// Delete a stored value.
    #[tauri::command]
    pub fn storage_delete(key: String) -> Result<(), String> {
        let bridge = bridge::get();
        bridge.storage_delete(&key).map_err(|e| e.to_string())
    }

    /// Show a system notification.
    #[tauri::command]
    pub fn show_notification(title: String, body: String) -> Result<(), String> {
        let bridge = bridge::get();
        bridge
            .show_notification(&title, &body)
            .map_err(|e| e.to_string())
    }

    /// Get the platform identifier.
    #[tauri::command]
    pub fn platform() -> String {
        bridge::get().platform().to_string()
    }

    /// Get the renderer mode.
    #[tauri::command]
    pub fn renderer_mode() -> String {
        bridge::get().renderer_mode().to_string()
    }

    /// Log a message.
    #[tauri::command]
    pub fn log(level: String, message: String) {
        bridge::get().log(&level, &message);
    }

    /// Backend the shell should use before the user has saved one (`AIAPP_BACKEND_URL`).
    ///
    /// A packaged shell cannot reuse the page origin (it is the custom protocol), so the
    /// launcher hands the backend in instead of hard-coding a port.
    #[tauri::command]
    pub fn default_backend() -> Option<String> {
        if cfg!(debug_assertions) {
            // `tauri dev` talks to a separately started backend.
            return std::env::var("AIAPP_BACKEND_URL")
                .ok()
                .map(|value| value.trim().trim_end_matches('/').to_string())
                .filter(|value| !value.is_empty());
        }
        std::env::var("AIAPP_BACKEND_URL")
            .ok()
            .map(|value| value.trim().trim_end_matches('/').to_string())
            .filter(|value| !value.is_empty())
            .or_else(|| Some("http://127.0.0.1:18765".to_string()))
    }

    /// Open a local file with the OS default application.
    #[tauri::command]
    pub fn open_path(app: tauri::AppHandle, path: String) -> Result<(), String> {
        app.shell().open(path, None).map_err(|e| e.to_string())
    }

    /// Open (or focus) the native window that runs one app.
    #[tauri::command]
    pub fn open_app_window(
        app: tauri::AppHandle,
        app_id: String,
        title: Option<String>,
        backend: Option<String>,
        lang: Option<String>,
    ) -> Result<(), String> {
        windows::open_app_window(&app, &app_id, title, backend, lang)
    }

    /// Close every mini-app window (switching the active workspace).
    #[tauri::command]
    pub fn close_app_windows(app: tauri::AppHandle) {
        windows::close_app_windows(&app);
    }

    /// Set the macOS Dock icon from PNG bytes; `None` restores the shell's default icon.
    ///
    /// macOS gives each process exactly one Dock icon, so the shell updates it to match the
    /// focused mini app (and resets when the shell window is focused again).
    #[tauri::command]
    pub fn set_dock_icon(app: tauri::AppHandle, data: Option<Vec<u8>>) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        {
            app.run_on_main_thread(move || {
                set_macos_dock_icon(data.as_deref());
            })
            .map_err(|e| e.to_string())?;
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (app, data);
        }
        Ok(())
    }
}

/// Update the macOS Dock icon (`None` resets it to the bundle icon).
#[cfg(target_os = "macos")]
fn set_macos_dock_icon(bytes: Option<&[u8]>) {
    use objc2::{AnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let image = bytes.and_then(|b| {
        let data = NSData::with_bytes(b);
        NSImage::initWithData(NSImage::alloc(), &data)
    });
    let app = NSApplication::sharedApplication(mtm);
    unsafe {
        app.setApplicationIconImage(image.as_deref());
    }
}

/// Start the bundled backend sidecar. Returns `None` when the shell was launched with an
/// external backend or the sidecar is missing (for example in `tauri dev`).
fn start_backend_sidecar(app: &tauri::AppHandle, data_dir: &std::path::Path) -> Option<CommandChild> {
    if std::env::var("AIAPP_BACKEND_URL").is_ok() {
        return None;
    }
    match app.shell().sidecar("aiapp-server") {
        Ok(command) => match command
            .env("AIAPP_SINGLE_USER", "true")
            .env("HOST", "127.0.0.1")
            .env("PORT", "18765")
            .env("DATA_DIR", data_dir.to_string_lossy().to_string())
            .spawn()
        {
            Ok((_rx, child)) => Some(child),
            Err(e) => {
                eprintln!("[aiapp] backend sidecar failed to start: {e}");
                None
            }
        },
        Err(e) => {
            eprintln!("[aiapp] backend sidecar not bundled: {e}");
            None
        }
    }
}

/// Hand an incoming `aiapp://` URL to the window manager.
fn handle_deep_link(app: &tauri::AppHandle, url: &str) {
    windows::open_from_url(app, url);
}

/// Configure and run the Tauri application.
pub fn run() {
    let mut builder = tauri::Builder::default();

    // Must be registered before the other plugins: it routes the second `aiapp://` launch
    // (Windows / Linux) into this instance instead of starting a new process.
    #[cfg(not(target_os = "macos"))]
    {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            for arg in argv.iter().filter(|a| a.starts_with("aiapp://")) {
                handle_deep_link(app, arg);
            }
        }));
    }

    builder
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_shell::init())
        .setup(|app| {
            // Development binaries are not necessarily launched from an .app bundle; force the
            // regular activation policy so the process always owns a Dock icon.
            #[cfg(target_os = "macos")]
            let _ = app.set_activation_policy(tauri::ActivationPolicy::Regular);

            // Persist container state (installed apps / settings) under the platform data dir.
            let data_dir = app
                .path()
                .app_local_data_dir()
                .unwrap_or_else(|_| std::env::temp_dir().join("aiapp"));
            bridge::init(data_dir.clone());

            // Standalone desktop build: start the bundled backend on 127.0.0.1:18765.
            let backend_dir = data_dir.join("backend");
            let _ = std::fs::create_dir_all(&backend_dir);
            let sidecar = if cfg!(debug_assertions) {
                None
            } else {
                start_backend_sidecar(app.handle(), &backend_dir)
            };
            app.manage(BackendSidecar(Mutex::new(sidecar)));

            // Register the `aiapp://` scheme (macOS only works for a bundled app) and listen
            // for links that arrive while the client is already running.
            if let Err(e) = app.deep_link().register_all() {
                eprintln!("[aiapp] deep link registration skipped: {e}");
            }
            let handle = app.handle().clone();
            app.deep_link().on_open_url(move |event| {
                for url in event.urls() {
                    handle_deep_link(&handle, url.as_str());
                }
            });

            // Cold start: the URL may already be known before the listener above is wired
            // (macOS Apple Event, or the link passed as an argument on Windows / Linux).
            match app.deep_link().get_current() {
                Ok(Some(urls)) => {
                    for url in urls {
                        handle_deep_link(app.handle(), url.as_str());
                    }
                }
                Ok(None) => {}
                Err(e) => eprintln!("[aiapp] deep link state unavailable: {e}"),
            }

            // Fallback for launchers that pass the link as a plain argument.
            for arg in std::env::args().skip(1) {
                if arg.starts_with("aiapp://") {
                    handle_deep_link(app.handle(), &arg);
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::storage_get,
            commands::storage_set,
            commands::storage_delete,
            commands::show_notification,
            commands::platform,
            commands::renderer_mode,
            commands::log,
            commands::default_backend,
            commands::open_path,
            commands::open_app_window,
            commands::close_app_windows,
            commands::set_dock_icon,
        ])
        .on_window_event(|window, event| {
            if window.label() == "main" {
                if let tauri::WindowEvent::Destroyed = event {
                    if let Some(state) = window.app_handle().try_state::<BackendSidecar>() {
                        if let Some(child) = state.0.lock().unwrap().take() {
                            let _ = child.kill();
                        }
                    }
                }
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running aiapp container");
}
