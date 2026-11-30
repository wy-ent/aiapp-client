//! Container bridge: implements `aiapp-render`'s `HostApi` using Tauri's native capabilities.
//!
//! This is the native half of the unified bridge contract; the JS half is `frontend/bridge.js`
//! (same method names, same semantics). Only two adapters exist in the whole client:
//!
//! - native (this file): Tauri IPC, used by desktop and Tauri-mobile builds;
//! - web (`frontend/bridge.js`): browser Web APIs, used when the same UI is served statically.
//!
//! Storage is file-based under the app data directory, so installed apps/settings survive restarts
//! on every target.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use aiapp_render::host_api::{HostApi, HostError, HostResult};

/// Global bridge instance (lazy init, seeded by `init` from the Tauri app data dir).
static BRIDGE: OnceLock<ContainerBridge> = OnceLock::new();

/// Seed the bridge with the platform data directory (called from the Tauri `setup` hook).
pub fn init(data_dir: PathBuf) {
    let _ = BRIDGE.set(ContainerBridge::new(data_dir));
}

/// Get the global bridge instance.
pub fn get() -> &'static ContainerBridge {
    BRIDGE.get_or_init(|| ContainerBridge::new(default_data_dir()))
}

/// Fallback location when `init` has not run (e.g. unit tests).
fn default_data_dir() -> PathBuf {
    std::env::temp_dir().join("aiapp-container")
}

/// Container bridge: implements `HostApi` using Tauri native APIs.
pub struct ContainerBridge {
    root: PathBuf,
}

impl ContainerBridge {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        let _ = std::fs::create_dir_all(&root);
        ContainerBridge { root }
    }

    /// Resolve a storage key to a file path, rejecting `..` traversal.
    fn path_for(&self, key: &str) -> HostResult<PathBuf> {
        let mut path = self.root.clone();
        for part in key.split('/') {
            if part.is_empty() || part == "." || part == ".." || part.contains('\\') {
                return Err(HostError::Runtime(format!("invalid storage key: {key}")));
            }
            path.push(part);
        }
        Ok(path)
    }
}

impl HostApi for ContainerBridge {
    fn storage_set(&self, key: &str, value: &[u8]) -> HostResult<()> {
        let path = self.path_for(key)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| HostError::Runtime(e.to_string()))?;
        }
        std::fs::write(&path, value).map_err(|e| HostError::Runtime(e.to_string()))
    }

    fn storage_get(&self, key: &str) -> HostResult<Option<Vec<u8>>> {
        let path = self.path_for(key)?;
        if !Path::new(&path).exists() {
            return Ok(None);
        }
        std::fs::read(&path)
            .map(Some)
            .map_err(|e| HostError::Runtime(e.to_string()))
    }

    fn storage_delete(&self, key: &str) -> HostResult<()> {
        let path = self.path_for(key)?;
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(HostError::Runtime(e.to_string())),
        }
    }

    fn show_notification(&self, title: &str, body: &str) -> HostResult<()> {
        // TODO: route through tauri-plugin-notification when the shell adds it.
        println!("[aiapp:notification] {title}: {body}");
        Ok(())
    }

    fn log(&self, level: &str, message: &str) {
        println!("[aiapp:{level}] {message}");
    }

    fn http_request(
        &self,
        _url: &str,
        _method: &str,
        _headers: &[(String, String)],
        _body: Option<&[u8]>,
    ) -> HostResult<(u16, Vec<u8>)> {
        // The WebView layer performs network calls (see `http_request` in frontend/bridge.js).
        Err(HostError::Unsupported("http_request".into()))
    }

    fn get_location(&self) -> HostResult<(f64, f64)> {
        // The WebView layer performs geolocation (see `get_location` in frontend/bridge.js).
        Err(HostError::Unsupported("get_location".into()))
    }

    fn platform(&self) -> &str {
        if cfg!(target_os = "macos") {
            "macos"
        } else if cfg!(target_os = "windows") {
            "windows"
        } else if cfg!(target_os = "linux") {
            "linux"
        } else if cfg!(target_os = "ios") {
            "ios"
        } else if cfg!(target_os = "android") {
            "android"
        } else {
            "desktop"
        }
    }

    fn renderer_mode(&self) -> &str {
        "webview"
    }
}
