//! Язык интерфейса: русский, английский или румынский.

use std::sync::atomic::{AtomicU8, Ordering::Relaxed};

use serde::{Deserialize, Serialize};
use windows::Win32::Globalization::GetUserDefaultUILanguage;

/// Значение `language` в настройках.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Language {
    /// Язык Windows; если это не русский и не румынский, английский.
    #[default]
    Auto,
    Ru,
    En,
    Ro,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Lang {
    En,
    Ru,
    Ro,
}

static CURRENT: AtomicU8 = AtomicU8::new(Lang::En as u8);

impl Language {
    pub fn resolve(self) -> Lang {
        match self {
            Self::Auto => from_windows(unsafe { GetUserDefaultUILanguage() }),
            Self::Ru => Lang::Ru,
            Self::En => Lang::En,
            Self::Ro => Lang::Ro,
        }
    }
}

fn from_windows(id: u16) -> Lang {
    // Младшие 10 бит: основной язык без страны.
    match id & 0x3FF {
        0x19 => Lang::Ru,
        0x18 => Lang::Ro,
        _ => Lang::En,
    }
}

pub fn set(language: Language) {
    CURRENT.store(language.resolve() as u8, Relaxed);
}

pub fn lang() -> Lang {
    match CURRENT.load(Relaxed) {
        1 => Lang::Ru,
        2 => Lang::Ro,
        _ => Lang::En,
    }
}

/// Строка на текущем языке.
pub fn tr<T>(ru: T, en: T, ro: T) -> T {
    match lang() {
        Lang::Ru => ru,
        Lang::En => en,
        Lang::Ro => ro,
    }
}

/// Как [`tr`], но с подстановками: `trf!("нет {x}", "no {x}", "fără {x}")`.
#[macro_export]
macro_rules! trf {
    ($ru:literal, $en:literal, $ro:literal $(, $arg:expr)* $(,)?) => {
        match $crate::i18n::lang() {
            $crate::i18n::Lang::Ru => format!($ru $(, $arg)*),
            $crate::i18n::Lang::En => format!($en $(, $arg)*),
            $crate::i18n::Lang::Ro => format!($ro $(, $arg)*),
        }
    };
}

/// Название встроенного профиля; своё название пользователя не меняется.
pub fn profile_title(title: &str) -> &str {
    match title {
        "Voice/Streams" => tr("Голос/стримы", "Voice/Streams", "Voce/streamuri"),
        "Movies" => tr("Фильмы", "Movies", "Filme"),
        "Late Night" => tr("Ночь", "Late Night", "Noapte"),
        "Low Latency" => tr("Быстрый отклик", "Low Latency", "Reacție rapidă"),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_language_is_recognized() {
        for (id, lang) in [(0x0419, Lang::Ru), (0x0819, Lang::Ru), (0x0418, Lang::Ro), (0x0818, Lang::Ro)] {
            assert_eq!(from_windows(id), lang, "{id:#x}");
        }
        for id in [0x0409, 0x0809, 0x0407, 0x0422] {
            assert_eq!(from_windows(id), Lang::En, "{id:#x}");
        }
    }

    #[test]
    fn explicit_choice_wins() {
        assert_eq!(Language::Ru.resolve(), Lang::Ru);
        assert_eq!(Language::En.resolve(), Lang::En);
        assert_eq!(Language::Ro.resolve(), Lang::Ro);
    }

    #[test]
    fn custom_profile_title_is_kept() {
        assert_eq!(profile_title("Podcast"), "Podcast");
    }
}
