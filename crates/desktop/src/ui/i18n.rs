//! Runtime UI language switching (Simplified Chinese / English).
//!
//! Views call `tr(zh, en)` for static labels and the `trf!` macro for
//! formatted strings. Language is persisted in `prefs.json`.

use std::sync::atomic::{AtomicU8, Ordering};

use crate::core::prefs::Language;

static CURRENT: AtomicU8 = AtomicU8::new(0);

pub fn language() -> Language {
    match CURRENT.load(Ordering::Relaxed) {
        1 => Language::En,
        _ => Language::Zh,
    }
}

pub fn set_language(language: Language) {
    CURRENT.store(
        match language {
            Language::Zh => 0,
            Language::En => 1,
        },
        Ordering::Relaxed,
    );
}

pub fn is_en() -> bool {
    CURRENT.load(Ordering::Relaxed) == 1
}

/// Pick the string for the active UI language.
pub fn tr(zh: &'static str, en: &'static str) -> &'static str {
    if is_en() {
        en
    } else {
        zh
    }
}

/// Pick the string for an explicit language (useful in tests).
pub fn text_for(language: Language, zh: &'static str, en: &'static str) -> &'static str {
    match language {
        Language::Zh => zh,
        Language::En => en,
    }
}

/// Pick an already-built `String` for the active UI language.
pub fn tr_owned(zh: String, en: String) -> String {
    if is_en() {
        en
    } else {
        zh
    }
}

/// `trf!("中文 {x}", "English {x}", x)` formats the string in the active
/// language while sharing the same format arguments.
#[macro_export]
macro_rules! trf {
    ($zh:literal, $en:literal $(, $($arg:tt)*)?) => {
        if $crate::ui::i18n::is_en() {
            format!($en $(, $($arg)*)?)
        } else {
            format!($zh $(, $($arg)*)?)
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_strings_for_explicit_language() {
        assert_eq!(text_for(Language::Zh, "设置", "Settings"), "设置");
        assert_eq!(text_for(Language::En, "设置", "Settings"), "Settings");
        assert_eq!(Language::default(), Language::Zh);
    }
}
