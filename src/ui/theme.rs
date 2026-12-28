//! Цвета окна: стиль WinRust, если он есть, иначе тема Windows.

use windows::Win32::Foundation::COLORREF;
use windows::Win32::Graphics::Dwm::DwmGetColorizationColor;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::core::{BOOL, w};

pub fn rgb(value: u32) -> COLORREF {
    COLORREF(((value & 0xFF) << 16) | (value & 0xFF00) | ((value >> 16) & 0xFF))
}

/// `a`, сдвинутый к `b` на долю `t`.
pub fn mix(a: u32, b: u32, t: f64) -> u32 {
    let channel = |shift: u32| {
        let part = |c: u32| f64::from((c >> shift) & 0xFF);
        ((part(a) + (part(b) - part(a)) * t).round() as u32) << shift
    };
    channel(16) | channel(8) | channel(0)
}

fn luma(color: u32) -> f64 {
    let part = |shift: u32| f64::from((color >> shift) & 0xFF);
    0.299 * part(16) + 0.587 * part(8) + 0.114 * part(0)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Theme {
    pub bg: u32,
    pub accent: u32,
    pub text: u32,
    pub dim: u32,
    /// Текст и значки поверх акцента.
    pub on_accent: u32,
    /// Поверхность карточки и её кромка.
    pub card: u32,
    pub edge: u32,
    /// То же для включённой плитки.
    pub lit: u32,
    pub lit_edge: u32,
    pub track: u32,
    pub knob: u32,
    pub warn: u32,
    pub light: bool,
    pub square: bool,
}

impl Theme {
    pub fn new(bg: u32, accent: u32, text: u32, dim: u32, light: bool, white_ink: bool, square: bool) -> Self {
        let card = if light { 0xFF_FFFF } else { mix(bg, text, 0.06) };
        let lit = mix(card, accent, 0.2);
        Self {
            bg,
            accent,
            text,
            dim,
            on_accent: if white_ink || luma(accent) < 90.0 { 0xFF_FFFF } else { bg },
            card,
            edge: if light { mix(bg, dim, 0.3) } else { mix(card, text, 0.07) },
            lit,
            lit_edge: mix(lit, accent, 0.6),
            track: mix(card, text, 0.12),
            knob: if light { 0xFF_FFFF } else { mix(text, card, 0.04) },
            warn: if light { 0xB35A00 } else { 0xF0A030 },
            light,
            square,
        }
    }

    pub fn current() -> Self {
        #[cfg(feature = "winrust")]
        if let Some(theme) = crate::winrust_integration::look::theme() {
            return theme;
        }
        Self::system()
    }

    fn system() -> Self {
        let mut light = 1u32;
        let mut size = 4u32;
        let (mut accent, mut opaque) = (0u32, BOOL(0));
        unsafe {
            let _ = RegGetValueW(
                HKEY_CURRENT_USER,
                w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
                w!("AppsUseLightTheme"),
                RRF_RT_REG_DWORD,
                None,
                Some((&raw mut light).cast()),
                Some(&mut size),
            );
            if DwmGetColorizationColor(&mut accent, &mut opaque).is_err() {
                accent = 0x0078D4;
            }
        }
        let accent = readable(accent & 0xFF_FFFF, light == 0);
        if light == 0 {
            Self::new(0x1C1C1F, accent, 0xF2F2F2, 0xA0A0A6, false, false, false)
        } else {
            Self::new(0xF3F3F3, accent, 0x1A1A1A, 0x5F5F5F, true, true, false)
        }
    }
}

/// Осветляет или затемняет акцент, чтобы он читался на фоне.
fn readable(color: u32, dark: bool) -> u32 {
    let luma = luma(color);
    match dark {
        true if luma < 130.0 => mix(color, 0xFF_FFFF, (130.0 - luma) / (255.0 - luma)),
        false if luma > 120.0 => mix(color, 0, (luma - 120.0) / luma),
        _ => color,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_mix_and_stay_readable() {
        assert_eq!(rgb(0x112233).0, 0x332211);
        assert_eq!(mix(0x000000, 0xFFFFFF, 0.5), 0x808080);
        assert_eq!(readable(0x000000, true), 0x828282);
        assert!(luma(readable(0xFFFFFF, false)) < 125.0);
    }

    #[test]
    fn matches_the_winrust_dock_card() {
        // Значения со снимка панели: карточка и включённая плитка стиля «Плавающий док».
        let t = Theme::new(0x111219, 0x7C86FF, 0xF0F1F6, 0x8A8EA0, false, false, false);
        assert_eq!(t.card, 0x1E1F26);
        assert_eq!(t.lit, 0x313451);
    }
}
