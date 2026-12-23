//! Design tokens shared by the normal mode and the developer mode (v1.1 / v1.2).
//!
//! Colors are resolved at paint time through [`color`], so switching between
//! light and dark mode only requires updating the runtime flag via
//! [`set_dark`] and re-rendering the window.

use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::*;

/// Brand blue.
pub const BRAND: u32 = 0x2563EB;
pub const BRAND_600: u32 = 0x1D4ED8;
pub const BRAND_50: u32 = 0xEFF6FF;

/// Normal mode surfaces.
pub const CANVAS: u32 = 0xF5F7FB;
pub const SURFACE: u32 = 0xFFFFFF;
pub const SURFACE_SOFT: u32 = 0xF8FAFC;
pub const LINE: u32 = 0xE2E8F0;
pub const LINE_SOFT: u32 = 0xEEF2F7;

/// Ink.
pub const INK: u32 = 0x0F172A;
pub const INK_2: u32 = 0x334155;
pub const INK_3: u32 = 0x64748B;
pub const INK_4: u32 = 0x94A3B8;

/// Semantic.
pub const GREEN: u32 = 0x10B981;
pub const GREEN_INK: u32 = 0x047857;
pub const GREEN_50: u32 = 0xECFDF5;
pub const AMBER: u32 = 0xF59E0B;
pub const AMBER_INK: u32 = 0xB45309;
pub const AMBER_50: u32 = 0xFFF7E6;
pub const RED: u32 = 0xEF4444;
pub const RED_INK: u32 = 0xB91C1C;
pub const RED_50: u32 = 0xFEF2F2;
pub const VIOLET: u32 = 0x7C3AED;

/// Developer mode dark surfaces. These stay dark in both themes, so they use
/// private token ids instead of raw hex values that could collide with light
/// tokens (e.g. `INK` and `RAIL` share the same light hex).
pub const RAIL: u32 = 0x1000_0001;
pub const RAIL_HOVER: u32 = 0x1000_0002;
pub const RAIL_ACTIVE: u32 = 0x1000_0003;
pub const TERM_BG: u32 = 0x1000_0004;
pub const TERM_BAR: u32 = 0x1000_0005;
pub const TERM_SELECTED: u32 = 0x1000_0006;
pub const TERM_TEXT: u32 = 0x1000_0007;
pub const TERM_DIM: u32 = 0x1000_0008;
pub const TERM_PROMPT: u32 = 0x1000_0009;
pub const TERM_OK: u32 = 0x1000_000A;
pub const TERM_WARN: u32 = 0x1000_000B;
pub const TERM_ERR: u32 = 0x1000_000C;

/// Diff.
pub const DIFF_ADD_BG: u32 = 0xECFDF5;
pub const DIFF_DEL_BG: u32 = 0xFEF2F2;
pub const DIFF_HUNK_BG: u32 = 0xF1F5F9;
pub const DIFF_CURRENT: u32 = 0xF5F9FF;

/// Port bar / dock base.
pub const DOCK_BG: u32 = 0xE7EDF6;

static DARK_MODE: AtomicBool = AtomicBool::new(false);

pub fn set_dark(dark: bool) {
    DARK_MODE.store(dark, Ordering::Relaxed);
}

pub fn is_dark() -> bool {
    DARK_MODE.load(Ordering::Relaxed)
}

/// Push the desktop theme into gpui-component's global `Theme`.
///
/// Components that read `cx.theme()` — the code editor's gutter background,
/// selection, caret, scrollbars and context menus — otherwise keep the light
/// palette forever, which is why the line-number gutter stayed white in dark
/// mode. Call this after `gpui_kit::init` and on every theme switch.
pub fn apply_component_theme(cx: &mut gpui_kit::App) {
    use gpui_kit::component::theme::{Theme, ThemeMode as ComponentThemeMode};
    let mode = if is_dark() {
        ComponentThemeMode::Dark
    } else {
        ComponentThemeMode::Light
    };
    Theme::change(mode, None, cx);
}

/// Dark palette equivalent for each light token hex value.
fn dark_equivalent(hex: u32) -> u32 {
    match hex {
        BRAND => 0x3B82F6,
        BRAND_600 => 0x60A5FA,
        BRAND_50 => 0x172554,
        CANVAS => 0x0B1220,
        SURFACE => 0x111827,
        SURFACE_SOFT => 0x172033,
        LINE => 0x263244,
        LINE_SOFT => 0x1C2638,
        INK => 0xF1F5F9,
        INK_2 => 0xCBD5E1,
        INK_3 => 0x94A3B8,
        INK_4 => 0x64748B,
        GREEN => 0x34D399,
        GREEN_INK => 0x6EE7B7,
        GREEN_50 => 0x0E3B2E,
        AMBER => 0xFBBF24,
        AMBER_INK => 0xFCD34D,
        AMBER_50 => 0x3A2A08,
        RED => 0xF87171,
        RED_INK => 0xFCA5A5,
        RED_50 => 0x3B1414,
        VIOLET => 0xA78BFA,
        DIFF_ADD_BG => 0x0E2E24,
        DIFF_DEL_BG => 0x331518,
        DIFF_HUNK_BG => 0x1B2536,
        DIFF_CURRENT => 0x15243A,
        DOCK_BG => 0x0B1220,
        // Literal accents used directly in views.
        0xFFFFFF => 0x111827,
        0xDBEAFE => 0x1E3A8A,
        0x93C5FD => 0x1D4ED8,
        0xA7F3D0 => 0x6EE7B7,
        other => other,
    }
}

/// Fixed colors for the always-dark developer chrome (rail / terminal).
fn fixed_dark_token(token: u32) -> Option<u32> {
    Some(match token {
        RAIL => 0x0F172A,
        RAIL_HOVER => 0x1E293B,
        RAIL_ACTIVE => 0x1D4ED8,
        TERM_BG => 0x0B1220,
        TERM_BAR => 0x0F172A,
        TERM_SELECTED => 0x1E293B,
        TERM_TEXT => 0xCBD5E1,
        TERM_DIM => 0x64748B,
        TERM_PROMPT => 0x60A5FA,
        TERM_OK => 0x34D399,
        TERM_WARN => 0xFBBF24,
        TERM_ERR => 0xF87171,
        _ => return None,
    })
}

pub fn color(hex: u32) -> Hsla {
    if let Some(fixed) = fixed_dark_token(hex) {
        return rgb(fixed).into();
    }
    let resolved = if is_dark() {
        dark_equivalent(hex)
    } else {
        hex
    };
    rgb(resolved).into()
}

pub fn ui_font() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "PingFang SC"
    }
    #[cfg(target_os = "windows")]
    {
        "Microsoft YaHei"
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        "Noto Sans CJK SC"
    }
}

pub fn mono_font() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "Menlo"
    }
    #[cfg(target_os = "windows")]
    {
        "Consolas"
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        "DejaVu Sans Mono"
    }
}

/// Unified diff colors.
pub fn git_status_color(status: char) -> Hsla {
    match status {
        'M' => color(AMBER_INK),
        'A' | '?' | 'C' | 'R' => color(GREEN_INK),
        'D' | 'U' => color(RED_INK),
        _ => color(INK_3),
    }
}
