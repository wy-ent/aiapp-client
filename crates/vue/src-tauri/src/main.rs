//! aiapp container — desktop/mobile shell for AI-generated apps.
//!
//! Tauri 2 shell with WebView-based rendering. See `lib.rs` for the implementation.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    aiapp_container_lib::run();
}