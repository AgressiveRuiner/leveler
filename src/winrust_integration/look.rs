//! Оформление WinRust: читаем его стиль, чтобы выглядеть частью оболочки.
//! Палитры и формулы цветов повторяют `common/src/style` проекта WinRust
//! (MIT OR Apache-2.0, https://github.com/HuhDept/WinRust).

use std::path::PathBuf;

use windows::Win32::Foundation::RECT;
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetWindowRect, IsWindowVisible};
use windows::core::w;

use crate::ui::theme::Theme;

/// Имя стиля, светлый ли он, белый ли текст на акценте, фон, акцент, текст, приглушённый текст.
type Preset = (&'static str, bool, bool, [u32; 4]);

const PRESETS: [Preset; 14] = [
    ("normal", false, false, [0x161618, 0x0A84FF, 0xF5F5F7, 0x8E8E93]),
    ("terminal", false, false, [0x080B09, 0x4ADE80, 0xCCE8D4, 0x62846C]),
    ("dock", false, false, [0x111219, 0x7C86FF, 0xF0F1F6, 0x8A8EA0]),
    ("tiling", false, false, [0x101114, 0xF5B652, 0xE0E2E7, 0x787D8A]),
    ("road", true, true, [0xF7F5F0, 0xB08634, 0x1C1A16, 0x7C7568]),
    ("ruby", false, true, [0x1A070D, 0xE83454, 0xFCEEF1, 0xB27E8B]),
    ("win98", true, true, [0xC0C0C0, 0x000080, 0x000000, 0x404040]),
    ("win7", false, false, [0x263E5C, 0x70C8FF, 0xFFFFFF, 0xB8C9DE]),
    ("win7-dark", false, false, [0x12141A, 0x589CFF, 0xF3F5F9, 0x969EAE]),
    ("win11-light", true, true, [0xF3F3F3, 0x0067C0, 0x1A1A1A, 0x616161]),
    ("win11-dark", false, false, [0x202020, 0x60CDFF, 0xFFFFFF, 0x9D9D9D]),
    ("oxid", false, true, [0x1E1E20, 0x0A84FF, 0xF2F2F7, 0x98989E]),
    ("sakura", true, true, [0xFDF0F5, 0xD63379, 0x3A1828, 0x8E5C70]),
    ("lagoon", false, false, [0x061E22, 0x2DD4BF, 0xE2FAF7, 0x80B0B2]),
];

fn build(style: &str, colors: &str) -> Theme {
    let style = style.trim().to_ascii_lowercase();
    let (name, light, white_ink, [mut bg, mut accent, mut text, mut dim]) =
        *PRESETS.iter().find(|p| p.0 == style).unwrap_or(&PRESETS[0]);
    let custom = |key: &str| {
        colors.split(['\n', ';']).filter_map(|l| l.split_once('=')).find(|(k, _)| k.trim() == key).and_then(|(_, v)| {
            u32::from_str_radix(v.trim(), 16).ok().filter(|v| *v <= 0xFF_FFFF)
        })
    };
    let own = (custom("bg"), custom("text"));
    bg = own.0.unwrap_or(bg);
    text = own.1.unwrap_or(text);
    accent = custom("accent").unwrap_or(accent);
    if own != (None, None) {
        dim = crate::ui::theme::mix(bg, text, 0.55);
    }
    dim = custom("dim").unwrap_or(dim);
    Theme::new(bg, accent, text, dim, light, white_ink, matches!(name, "terminal" | "win98"))
}

/// Тема WinRust или `None`, если его нет.
pub fn theme() -> Option<Theme> {
    super::WinRust::find()?;
    let dir = PathBuf::from(std::env::var_os("ProgramData")?).join("WinRust");
    let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap_or_default();
    Some(build(&read("style.txt"), &read("colors.txt")))
}

/// Панель задач WinRust, если она на экране. Системная рабочая область о ней не знает.
pub fn bar_rect() -> Option<RECT> {
    let mut r = RECT::default();
    unsafe {
        let bar = FindWindowW(w!("topbar"), None).ok()?;
        (IsWindowVisible(bar).as_bool() && GetWindowRect(bar, &mut r).is_ok()).then_some(r)
    }
}

/// Стиль Oxid рисует быстрые настройки иначе: свободной ячейки в сетке 3×N там нет.
pub fn has_tile_grid() -> bool {
    let style = std::env::var_os("ProgramData")
        .and_then(|d| std::fs::read_to_string(PathBuf::from(d).join(r"WinRust\style.txt")).ok())
        .unwrap_or_default();
    !matches!(style.trim(), "oxid" | "macos")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dock_style_and_custom_colours() {
        let t = build("dock\n", "");
        assert_eq!((t.bg, t.accent), (0x111219, 0x7C86FF));
        assert_eq!(t.on_accent, t.bg);
        let t = build("dock", "accent=FF0000;bg=zzz");
        assert_eq!((t.bg, t.accent), (0x111219, 0xFF0000));
        assert_eq!(build("???", "").bg, 0x161618);
    }
}
