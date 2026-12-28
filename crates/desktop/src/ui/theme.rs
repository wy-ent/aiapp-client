//! Design tokens shared by the normal mode and the developer mode (v1.1 / v1.2).
//!
//! Colors are resolved at paint time through [`color`], so switching theme only
//! requires updating the runtime mode via [`set_theme`] and re-rendering the
//! window. Four palettes are supported: light, dark (neutral gray, whose canvas
//! matches the native dark window chrome), deep blue (the original navy dark) and
//! green (护眼绿：浅色系的淡绿纸底 + 深绿灰文字); 「跟随系统」只是在浅色与「深色」
//! 之间按系统当前的明暗选一个（见 [`resolve`]）。

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use gpui_kit::*;

use crate::core::prefs::ThemeMode;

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
pub const VIOLET_50: u32 = 0xF5F3FF;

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

static THEME: AtomicU8 = AtomicU8::new(0);
static SYSTEM_DARK: AtomicBool = AtomicBool::new(false);

/// 用户选定的外观（可能是「跟随系统」）。`color()` 每帧都会被调用很多次，所以只存
/// 一个原子字节。
pub fn set_theme(mode: ThemeMode) {
    THEME.store(
        match mode {
            ThemeMode::Light => 0,
            ThemeMode::DeepBlue => 1,
            ThemeMode::Dark => 2,
            ThemeMode::System => 3,
            ThemeMode::Green => 4,
        },
        Ordering::Relaxed,
    );
}

/// 用户选定的外观，含「跟随系统」。
pub fn choice() -> ThemeMode {
    match THEME.load(Ordering::Relaxed) {
        0 => ThemeMode::Light,
        1 => ThemeMode::DeepBlue,
        2 => ThemeMode::Dark,
        3 => ThemeMode::System,
        4 => ThemeMode::Green,
        // 只会由 `set_theme` 写入上面五个值；真读到别的值按浅色处理，不 panic。
        _ => ThemeMode::Light,
    }
}

/// 实际生效的配色：把「跟随系统」按系统当前的明暗解析成浅色 / 深色，不会返回
/// [`ThemeMode::System`]。
pub fn theme() -> ThemeMode {
    resolve(choice(), system_dark())
}

/// 系统当前是不是深色；[`apply_component_theme`] 每次刷新。
fn system_dark() -> bool {
    SYSTEM_DARK.load(Ordering::Relaxed)
}

/// 选定外观 + 系统明暗 → 实际配色。纯函数，方便单测。
fn resolve(choice: ThemeMode, system_dark: bool) -> ThemeMode {
    match (choice, system_dark) {
        (ThemeMode::System, true) => ThemeMode::Dark,
        (ThemeMode::System, false) => ThemeMode::Light,
        (other, _) => other,
    }
}

/// 当前主题是不是暗色（深色与深蓝色都算）。
pub fn is_dark() -> bool {
    theme().is_dark()
}

/// Push the desktop theme into gpui-component's global `Theme`, and tell the
/// platform which appearance the app is in. Returns whether the appearance in
/// effect (light / dark) changed, so callers can skip a repaint when it did not.
///
/// Components that read `cx.theme()` — the code editor's gutter background,
/// selection, caret, scrollbars and context menus — otherwise keep the light
/// palette forever, which is why the line-number gutter stayed white in dark
/// mode. Call this after `gpui_kit::init` and on every theme switch.
///
/// The platform appearance is what colors the native window chrome (on macOS
/// the titlebar the traffic lights sit in): without overriding it the chrome
/// keeps following the system light / dark setting, so a dark app on a light
/// system gets a white titlebar glued onto a dark body. 「跟随系统」时正好相反：
/// 不覆盖，让标题栏继续跟系统走（这时配色本身也跟系统，两边自然同色）。
pub fn apply_component_theme(cx: &mut gpui_kit::App) -> bool {
    use gpui_kit::component::theme::{Theme, ThemeMode as ComponentThemeMode};
    let before = is_dark();
    // 先把外观覆盖清掉再读：macOS 上被钉过的 `NSApplication.appearance` 会让
    // `window_appearance()` 报回钉进去的值，只有清掉才拿得到系统真实的明暗。
    cx.set_window_appearance(None);
    SYSTEM_DARK.store(
        matches!(
            cx.window_appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        ),
        Ordering::Relaxed,
    );
    // 明确选了浅色 / 深色 / 深蓝色 / 护眼绿时把窗口外观钉成主题的明暗，标题栏才会
    // 和内容区同色；跟随系统时不钉。
    cx.set_window_appearance(match choice() {
        ThemeMode::Light | ThemeMode::Green => Some(WindowAppearance::Light),
        ThemeMode::Dark | ThemeMode::DeepBlue => Some(WindowAppearance::Dark),
        ThemeMode::System => None,
    });
    let dark = is_dark();
    let mode = if dark {
        ComponentThemeMode::Dark
    } else {
        ComponentThemeMode::Light
    };
    Theme::change(mode, None, cx);
    before != dark
}

/// 「深蓝色」主题：每个浅色 token 对应的海蓝底深色值（原来的深色配色）。
fn deep_blue_equivalent(hex: u32) -> u32 {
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
        VIOLET_50 => 0x2A1E4A,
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

/// 「深色」主题：中性灰。画布 `#262628` 比 macOS 深色窗口边框（红绿灯标题栏，
/// 实测 `#3B383B`）压得更深一档，窗口外观已被钉成深色，边框随系统深色同步，
/// 所以内容区可以取更耐看的深灰；其余层级照同一灰度台阶往上抬。
fn gray_equivalent(hex: u32) -> u32 {
    match hex {
        BRAND => 0x60A5FA,
        BRAND_600 => 0x93C5FD,
        BRAND_50 => 0x25364A,
        CANVAS => 0x262628,
        SURFACE => 0x2E2E31,
        SURFACE_SOFT => 0x353539,
        LINE => 0x45454A,
        LINE_SOFT => 0x35353A,
        INK => 0xF2F2F5,
        INK_2 => 0xDDDDE3,
        INK_3 => 0xB9B9C1,
        INK_4 => 0x8F8F97,
        GREEN => 0x34D399,
        GREEN_INK => 0x6EE7B7,
        GREEN_50 => 0x2A3F33,
        AMBER => 0xFBBF24,
        AMBER_INK => 0xFCD34D,
        AMBER_50 => 0x3E3524,
        RED => 0xF87171,
        RED_INK => 0xFCA5A5,
        RED_50 => 0x442D31,
        VIOLET => 0xA78BFA,
        VIOLET_50 => 0x37304A,
        DIFF_ADD_BG => 0x24402F,
        DIFF_DEL_BG => 0x452F32,
        DIFF_HUNK_BG => 0x333338,
        DIFF_CURRENT => 0x2C3745,
        DOCK_BG => 0x262628,
        // Literal accents used directly in views.
        0xFFFFFF => 0x2E2E31,
        0xDBEAFE => 0x2A3644,
        0x93C5FD => 0x35547C,
        0xA7F3D0 => 0x6EE7B7,
        other => other,
    }
}

/// 「护眼绿」主题：浅色系，低饱和的淡绿纸底 + 深绿灰文字。画布 `#E4EEDF` 是常见的
/// 护眼绿纸色，卡片比画布再亮一档，文字改成带绿味的深灰（不用纯黑，减少对比疲劳）。
fn green_equivalent(hex: u32) -> u32 {
    match hex {
        BRAND => 0x2E8B57,
        BRAND_600 => 0x1E6B41,
        BRAND_50 => 0xD8EBD9,
        CANVAS => 0xE4EEDF,
        SURFACE => 0xF3F8EF,
        SURFACE_SOFT => 0xEAF2E4,
        LINE => 0xC3D5BB,
        LINE_SOFT => 0xD3E2CB,
        INK => 0x1B2A20,
        INK_2 => 0x34493A,
        INK_3 => 0x5A7162,
        INK_4 => 0x86998A,
        GREEN => 0x12A06B,
        GREEN_INK => 0x0B6B47,
        GREEN_50 => 0xD8F0E2,
        AMBER => 0xE39A16,
        AMBER_INK => 0x9A5B0B,
        AMBER_50 => 0xFAF0D5,
        RED => 0xDC4C4C,
        RED_INK => 0xA82C24,
        RED_50 => 0xFAE5E2,
        VIOLET => 0x7A5BD0,
        VIOLET_50 => 0xE7E3F6,
        DIFF_ADD_BG => 0xD7EFE0,
        DIFF_DEL_BG => 0xFAE3E1,
        DIFF_HUNK_BG => 0xDCE7D4,
        DIFF_CURRENT => 0xD9E9DE,
        DOCK_BG => 0xD5E3CD,
        // Literal accents used directly in views.
        0xFFFFFF => 0xF3F8EF,
        0xDBEAFE => 0xD4E7D8,
        0x93C5FD => 0x8FC3A4,
        0xA7F3D0 => 0x7FD8A8,
        other => other,
    }
}

/// Fixed colors for the always-dark developer chrome (rail / terminal).
///
/// The chrome stays dark in every theme, but its hue follows the theme: the
/// gray dark theme gets a grayscale chrome, the eye-care green theme a deep
/// green one, light / deep blue keep the navy one.
fn fixed_dark_token(theme: ThemeMode, token: u32) -> Option<u32> {
    // 灰色深色主题用灰阶，护眼绿用墨绿，浅色 / 深蓝色沿用海蓝底。
    let pick = |gray_hex: u32, green_hex: u32, navy_hex: u32| match theme {
        ThemeMode::Dark => gray_hex,
        ThemeMode::Green => green_hex,
        _ => navy_hex,
    };
    Some(match token {
        RAIL => pick(0x202023, 0x14231A, 0x0F172A),
        RAIL_HOVER => pick(0x2C2C30, 0x1E3327, 0x1E293B),
        RAIL_ACTIVE => pick(0x1D4ED8, 0x2E8B57, 0x1D4ED8),
        TERM_BG => pick(0x1B1B1D, 0x101A13, 0x0B1220),
        TERM_BAR => pick(0x202023, 0x14231A, 0x0F172A),
        TERM_SELECTED => pick(0x2F2F33, 0x1F3327, 0x1E293B),
        TERM_TEXT => pick(0xD8D8DD, 0xCFE0D4, 0xCBD5E1),
        TERM_DIM => pick(0x8A8A90, 0x7E9587, 0x64748B),
        TERM_PROMPT => pick(0x60A5FA, 0x6FD79B, 0x60A5FA),
        TERM_OK => 0x34D399,
        TERM_WARN => 0xFBBF24,
        TERM_ERR => 0xF87171,
        _ => return None,
    })
}

pub fn color(hex: u32) -> Hsla {
    let theme = theme();
    if let Some(fixed) = fixed_dark_token(theme, hex) {
        return rgb(fixed).into();
    }
    let resolved = match theme {
        ThemeMode::Light => hex,
        ThemeMode::Dark => gray_equivalent(hex),
        ThemeMode::DeepBlue => deep_blue_equivalent(hex),
        ThemeMode::Green => green_equivalent(hex),
        // `theme()` 已经把「跟随系统」解析成浅色 / 深色，这里不会拿到它；真拿到就按
        // 浅色画，不 panic。
        ThemeMode::System => hex,
    };
    rgb(resolved).into()
}

/// 某套外观的「画布 / 卡片 / 品牌色」三色（外观菜单里的色板预览用），返回的已经是
/// 那套配色的最终色值，不随当前主题变化。走的是和 [`color`] 同一张映射表，视图里
/// 不用再抄一份色值。
pub fn preview_colors(mode: ThemeMode) -> [u32; 3] {
    let resolve = |token: u32| match mode {
        ThemeMode::Light => token,
        ThemeMode::Dark => gray_equivalent(token),
        ThemeMode::DeepBlue => deep_blue_equivalent(token),
        ThemeMode::Green => green_equivalent(token),
        // 色板给浅色 / 深色 / 深蓝色 / 护眼绿各画一条；「跟随系统」由调用方拼左右两半。
        ThemeMode::System => token,
    };
    [resolve(CANVAS), resolve(SURFACE), resolve(BRAND)]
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

/// 侧栏项目名称的强调色（项目自动配色或用户自定义的 `0xRRGGBB`）。不走
/// [`color`] 的 token 表：项目的颜色是数据不是 token，深色主题下只按亮度提亮
/// 一档（自定义颜色可能是用户随手挑的深蓝，原样画在深色背景上看不清）。
pub fn project_ink(hex: u32) -> Hsla {
    let hex = hex & 0x00FF_FFFF;
    let (r, g, b) = channels(hex);
    if !is_dark() {
        return rgb(hex).into();
    }
    // sRGB 近似亮度（0..255）：深色背景上低于这个亮度的名字提亮到刚好看得清。
    // 灰色深色的画布（`#262628`）压深后已和深蓝色（`#0B1220`）接近，两种深色共用
    // 同一个阈值，项目名在两套深色里的亮度保持一致。
    let min_luma: f32 = 150.;
    let luma = 0.299 * r + 0.587 * g + 0.114 * b;
    if luma >= min_luma {
        return rgb(hex).into();
    }
    let t = (min_luma - luma) / (255. - luma);
    let lift = |channel: f32| (channel + (255. - channel) * t).round().clamp(0., 255.) as u32;
    rgb((lift(r) << 16) | (lift(g) << 8) | lift(b)).into()
}

fn channels(hex: u32) -> (f32, f32, f32) {
    (
        ((hex >> 16) & 0xFF) as f32,
        ((hex >> 8) & 0xFF) as f32,
        (hex & 0xFF) as f32,
    )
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

#[cfg(test)]
mod tests {
    // 不要 `use super::*`：父模块 glob 导入了 `gpui_kit::*`，它里面的 `test` 宏会盖掉
    // 内置的 `#[test]` 属性。
    use super::green_equivalent;
    use super::preview_colors;
    use super::resolve;
    use super::{BRAND, CANVAS, SURFACE};
    use crate::core::prefs::ThemeMode;

    #[test]
    fn preview_colors_describe_each_palette() {
        // 色板取的是那套配色的画布 / 卡片 / 品牌蓝，不随当前主题变化。
        assert_eq!(preview_colors(ThemeMode::Light), [CANVAS, SURFACE, BRAND]);
        assert_eq!(
            preview_colors(ThemeMode::Dark),
            [0x262628, 0x2E2E31, 0x60A5FA]
        );
        assert_eq!(
            preview_colors(ThemeMode::DeepBlue),
            [0x0B1220, 0x111827, 0x3B82F6]
        );
        assert_eq!(
            preview_colors(ThemeMode::Green),
            [0xE4EEDF, 0xF3F8EF, 0x2E8B57]
        );
    }

    #[test]
    fn green_palette_is_light_and_maps_its_tokens() {
        // 护眼绿是浅色系：不算暗色，也不跟系统走。
        assert!(!ThemeMode::Green.is_dark());
        assert!(!ThemeMode::Green.follows_system());
        // 映射表把画布 / 卡片 / 文字都换成绿纸底上的那一套。
        assert_eq!(preview_colors(ThemeMode::Green)[0], green_equivalent(CANVAS));
        // 不在表里的色值原样返回，不 panic。
        assert_eq!(green_equivalent(0x123456), 0x123456);
    }

    #[test]
    fn following_system_resolves_to_light_or_gray_dark() {
        // 「跟随系统」：系统浅色 → 浅色，系统深色 → 「深色」（中性灰）。
        assert_eq!(resolve(ThemeMode::System, false), ThemeMode::Light);
        assert_eq!(resolve(ThemeMode::System, true), ThemeMode::Dark);
        // 明确选定的主题不受系统明暗影响。
        assert_eq!(resolve(ThemeMode::Light, true), ThemeMode::Light);
        assert_eq!(resolve(ThemeMode::Dark, false), ThemeMode::Dark);
        assert_eq!(resolve(ThemeMode::DeepBlue, false), ThemeMode::DeepBlue);
        // 护眼绿是明确选定的浅色系，系统深色时也不跟着变深。
        assert_eq!(resolve(ThemeMode::Green, true), ThemeMode::Green);
    }
}
