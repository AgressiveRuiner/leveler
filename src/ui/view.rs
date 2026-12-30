//! Содержимое окна: те же плитки, карточки и ползунки, что в быстрых настройках WinRust.

use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::Graphics::Gdi::{DT_CENTER, DT_LEFT, DT_RIGHT};

use super::canvas::{Canvas, Font, TILE_GAP, TILE_H, TILE_W, Tile, glyph, rect};
use super::theme::{Hue, mix};
use crate::app::{State, Status};
use crate::config::{Mode, Profile};
use crate::i18n::tr;
use crate::trf;

pub const WIDTH: i32 = 360;
pub const HEIGHT: i32 = 602;
const PAD: i32 = 16;
/// За эту полосу окно можно перетащить.
pub const HEADER: i32 = 48;
const TILES_TOP: i32 = 52;
const METERS_TOP: i32 = TILES_TOP + TILE_H + TILE_GAP;
const METERS_H: i32 = 84;
const SLIDERS_TOP: i32 = METERS_TOP + METERS_H + TILE_GAP;
const SLIDER_H: i32 = 42;
const SLIDERS_H: i32 = 5 * SLIDER_H + 10;
const SWITCHES_TOP: i32 = SLIDERS_TOP + SLIDERS_H + TILE_GAP;
const DEVICE_TOP: i32 = SWITCHES_TOP + TILE_H + TILE_GAP;
/// Поля внутри карточек.
const INNER: i32 = PAD + 14;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Param {
    Target,
    Gate,
    Attack,
    Release,
    Ceiling,
}

impl Param {
    pub const ALL: [Self; 5] = [Self::Target, Self::Gate, Self::Attack, Self::Release, Self::Ceiling];

    fn title(self) -> &'static str {
        match self {
            Self::Target => tr("Целевая громкость", "Target loudness", "Volum țintă"),
            Self::Gate => tr("Порог шума", "Noise gate", "Prag de zgomot"),
            Self::Attack => tr("Атака", "Attack", "Atac"),
            Self::Release => tr("Восстановление", "Release", "Revenire"),
            Self::Ceiling => tr("Потолок пиков", "Peak ceiling", "Plafon de vârf"),
        }
    }

    /// Минимум, максимум и логарифмическая ли шкала.
    fn range(self) -> (f64, f64, bool) {
        match self {
            Self::Target => (-40.0, -10.0, false),
            Self::Gate => (-80.0, -30.0, false),
            Self::Attack => (5.0, 1_000.0, true),
            Self::Release => (100.0, 15_000.0, true),
            Self::Ceiling => (-24.0, 0.0, false),
        }
    }

    fn value(self, p: &Profile) -> f64 {
        match self {
            Self::Target => p.target_lufs,
            Self::Gate => p.gate_lufs,
            Self::Attack => p.attack_ms,
            Self::Release => p.release_ms,
            Self::Ceiling => p.ceiling_db,
        }
    }

    pub fn position(self, p: &Profile) -> f64 {
        let (lo, hi, log) = self.range();
        let v = self.value(p).clamp(lo, hi);
        if log { (v / lo).ln() / (hi / lo).ln() } else { (v - lo) / (hi - lo) }
    }

    pub fn set_position(self, p: &mut Profile, position: f64) {
        let (lo, hi, log) = self.range();
        let t = position.clamp(0.0, 1.0);
        let v = if log { lo * (hi / lo).powf(t) } else { lo + (hi - lo) * t };
        let step = match (log, v) {
            (false, _) => 0.5,
            (true, v) if v < 100.0 => 1.0,
            (true, v) if v < 1000.0 => 10.0,
            _ => 100.0,
        };
        let v = ((v / step).round() * step).clamp(lo, hi);
        match self {
            Self::Target => {
                p.target_lufs = v;
                p.gate_lufs = p.gate_lufs.min(v - 3.0);
            }
            Self::Gate => p.gate_lufs = v.min(p.target_lufs - 3.0),
            Self::Attack => p.attack_ms = v,
            Self::Release => p.release_ms = v,
            Self::Ceiling => p.ceiling_db = v,
        }
    }

    fn format(self, p: &Profile) -> String {
        let v = self.value(p);
        match self {
            Self::Target | Self::Gate => format!("{v:.1} LUFS"),
            Self::Ceiling => trf!("{v:.1} дБ", "{v:.1} dB", "{v:.1} dB"),
            _ if v >= 1000.0 => trf!("{:.1} с", "{:.1} s", "{:.1} s", v / 1000.0),
            _ => trf!("{v:.0} мс", "{v:.0} ms", "{v:.0} ms"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    OpenConfig,
    Close,
    Enabled,
    Profile,
    Mode,
    Slider(Param),
    Autostart,
    Tile,
    Widget,
}

fn tile_at(top: i32, column: i32) -> RECT {
    let left = PAD + (TILE_W + TILE_GAP) * column;
    rect(left, top, left + TILE_W, top + TILE_H)
}

/// Элементы в порядке обхода клавишей Tab, координаты при 96 DPI.
pub fn controls(winrust: bool) -> Vec<(Control, RECT)> {
    let right = WIDTH - PAD;
    let mut list = vec![
        (Control::Enabled, tile_at(TILES_TOP, 0)),
        (Control::Profile, tile_at(TILES_TOP, 1)),
        (Control::Mode, tile_at(TILES_TOP, 2)),
    ];
    for (i, param) in Param::ALL.into_iter().enumerate() {
        let top = SLIDERS_TOP + 6 + i as i32 * SLIDER_H;
        list.push((Control::Slider(param), rect(PAD + 6, top, right - 6, top + SLIDER_H - 2)));
    }
    list.push((Control::Autostart, tile_at(SWITCHES_TOP, 0)));
    if winrust {
        list.push((Control::Tile, tile_at(SWITCHES_TOP, 1)));
        list.push((Control::Widget, tile_at(SWITCHES_TOP, 2)));
    }
    list.push((Control::OpenConfig, rect(right - 68, 10, right - 38, 40)));
    list.push((Control::Close, rect(right - 30, 10, right, 40)));
    list
}

pub fn contains(r: &RECT, p: POINT) -> bool {
    p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom
}

/// Доля ползунка под координатой `x`.
pub fn slider_position(x: i32) -> f64 {
    f64::from(x - INNER - 8) / f64::from(WIDTH - 2 * INNER - 16)
}

pub struct Scene<'a> {
    pub status: &'a Status,
    pub profile: &'a Profile,
    pub autostart: bool,
    pub tile: bool,
    /// `None`, если WinRust не найден.
    pub widget: Option<bool>,
    pub focus: Option<Control>,
    pub hover: Option<Control>,
}

pub fn on_off(on: bool) -> &'static str {
    if on { tr("Вкл.", "On", "Pornit") } else { tr("Выкл.", "Off", "Oprit") }
}

pub fn draw(c: &Canvas, s: &Scene) {
    let t = c.theme;
    let right = WIDTH - PAD;
    // Кромка окна, как у панелей WinRust.
    c.panel(rect(0, 0, WIDTH, HEIGHT), t.bg, mix(t.bg, if t.light { t.dim } else { t.text }, if t.light { 0.4 } else { 0.22 }), 16);
    c.text(rect(PAD + 4, 10, 200, 40), "Leveler", Font::Title, t.text, DT_LEFT);

    c.panel(rect(PAD, METERS_TOP, right, METERS_TOP + METERS_H), t.card, t.edge, 24);
    c.panel(rect(PAD, SLIDERS_TOP, right, SLIDERS_TOP + SLIDERS_H), t.card, t.edge, 24);
    meters(c, s);

    for (control, r) in controls(s.widget.is_some()) {
        let hover = s.hover == Some(control);
        let hue = match control {
            Control::Profile => Hue::Sand,
            Control::Mode => Hue::Sky,
            Control::Autostart => Hue::Sage,
            Control::Tile => Hue::Plum,
            _ => Hue::Teal,
        };
        let tile = |glyph, label, state, on, arrow| {
            c.tile(r.left, r.top, &Tile { glyph, label, state, on, hover, arrow, arrow_hover: false, hue: Some(hue) });
        };
        match control {
            Control::Enabled => tile(glyph::EQUALIZER, tr("Ровный звук", "Leveling", "Egalizare"), on_off(s.status.enabled), s.status.enabled, false),
            Control::Profile => tile(glyph::PROFILE, tr("Профиль", "Profile", "Profil"), &s.status.profile_title, false, true),
            Control::Mode => {
                let (glyph, state) = match s.status.mode {
                    Mode::Device => (glyph::DEVICE, tr("Устройство", "Device", "Dispozitiv")),
                    Mode::Apps => (glyph::APPS, tr("Приложения", "Apps", "Aplicații")),
                };
                tile(glyph, tr("Режим", "Mode", "Mod"), state, false, true);
            }
            Control::Autostart => tile(glyph::POWER, tr("Автозапуск", "Autostart", "Autopornire"), on_off(s.autostart), s.autostart, false),
            Control::Tile => tile(glyph::TILE, tr("Плитка", "Tile", "Dală"), on_off(s.tile), s.tile, false),
            Control::Widget => {
                let on = s.widget == Some(true);
                tile(glyph::WIDGET, tr("На панели", "On the bar", "Pe bară"), on_off(on), on, false);
            }
            Control::OpenConfig | Control::Close => {
                if hover {
                    c.fill(r, mix(t.bg, t.text, 0.12), 30);
                }
                let mark = if control == Control::Close { glyph::CLOSE } else { glyph::SETTINGS };
                c.text(r, mark, Font::SmallIcon, if hover { t.text } else { t.dim }, DT_CENTER);
            }
            Control::Slider(param) => slider(c, r, param, s.profile),
        }
        if s.focus == Some(control) {
            focus_ring(c, r);
        }
    }

    let (line, color) = match (&s.status.error, s.status.state) {
        (_, State::NoDevice) => (tr("Нет устройства вывода", "No output device", "Niciun dispozitiv de ieșire").to_owned(), t.warn),
        (Some(e), _) => (trf!("Аудио недоступно: {e}", "Audio unavailable: {e}", "Audio indisponibil: {e}"), t.warn),
        _ => (s.status.device.clone(), t.dim),
    };
    c.text(rect(PAD + 4, DEVICE_TOP, right - 4, HEIGHT - 10), &line, Font::Tiny, color, DT_LEFT);
}

fn focus_ring(c: &Canvas, r: RECT) {
    let color = c.theme.accent;
    for side in [
        rect(r.left, r.top, r.right, r.top + 2),
        rect(r.left, r.bottom - 2, r.right, r.bottom),
        rect(r.left, r.top, r.left + 2, r.bottom),
        rect(r.right - 2, r.top, r.right, r.bottom),
    ] {
        c.fill(side, color, 0);
    }
}

fn slider(c: &Canvas, r: RECT, param: Param, profile: &Profile) {
    let t = c.theme;
    let row = rect(INNER, r.top, WIDTH - INNER, r.top + 20);
    c.text(row, param.title(), Font::Text, t.text, DT_LEFT);
    c.text(row, &param.format(profile), Font::Semi, t.text, DT_RIGHT);
    let y = r.top + 29;
    let x = INNER + 8 + (f64::from(WIDTH - 2 * INNER - 16) * param.position(profile)) as i32;
    c.fill(rect(INNER, y - 2, WIDTH - INNER, y + 2), t.track, 4);
    c.fill(rect(INNER, y - 2, x, y + 2), t.accent, 4);
    c.fill(rect(x - 8, y - 8, x + 8, y + 9), mix(t.card, 0, 0.22), 17);
    c.fill(rect(x - 8, y - 8, x + 8, y + 8), t.knob, 16);
}

fn meters(c: &Canvas, s: &Scene) {
    let (t, st) = (c.theme, s.status);
    let (left, right) = (INNER, WIDTH - INNER);
    let width = f64::from(right - left);
    let row = |top: i32| rect(left, METERS_TOP + top, right, METERS_TOP + top + 20);
    let bar = |top: i32| rect(left, METERS_TOP + top, right, METERS_TOP + top + 5);

    // Уровень: −60…0 LUFS, риска показывает цель.
    let at = |lufs: f64| left + (width * ((lufs + 60.0) / 60.0).clamp(0.0, 1.0)) as i32;
    let level = st.loudness_lufs.map_or(tr("тишина", "silence", "liniște").to_owned(), |v| format!("{v:.1} LUFS"));
    c.text(row(6), tr("Уровень", "Level", "Nivel"), Font::Text, t.text, DT_LEFT);
    c.text(row(6), &level, Font::Semi, t.text, DT_RIGHT);
    c.fill(bar(29), t.track, 5);
    if let Some(v) = st.loudness_lufs.filter(|v| *v > -59.0) {
        c.fill(RECT { right: at(v).max(left + 5), ..bar(29) }, t.hue(Hue::Sage), 5);
    }
    let target = at(st.target_lufs);
    c.fill(rect(target - 1, METERS_TOP + 26, target + 1, METERS_TOP + 37), t.text, 0);

    // Поправка: ноль посередине, ±30 дБ.
    let limiting = if st.limiting { tr("потолок · ", "ceiling · ", "plafon · ") } else { "" };
    let color = if st.limiting { t.warn } else { t.text };
    c.text(row(42), tr("Поправка", "Correction", "Corecție"), Font::Text, t.text, DT_LEFT);
    c.text(row(42), &trf!("{limiting}{:+.1} дБ", "{limiting}{:+.1} dB", "{limiting}{:+.1} dB", st.gain_db), Font::Semi, color, DT_RIGHT);
    c.fill(bar(65), t.track, 5);
    let zero = WIDTH / 2;
    let x = zero + (width / 2.0 * (st.gain_db / 30.0).clamp(-1.0, 1.0)) as i32;
    if x != zero {
        let color = if st.limiting { t.warn } else { t.hue(Hue::Sand) };
        c.fill(RECT { left: x.min(zero), right: x.max(zero), ..bar(65) }, color, 0);
    }
    c.fill(rect(zero - 1, METERS_TOP + 62, zero + 1, METERS_TOP + 73), t.text, 0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slider_positions_round_trip() {
        for param in Param::ALL {
            let mut p = Profile::default();
            for i in 0..=20 {
                let t = f64::from(i) / 20.0;
                param.set_position(&mut p, t);
                if param != Param::Gate {
                    assert!((param.position(&p) - t).abs() < 0.03, "{param:?} {t}");
                }
                assert!(p.gate_lufs <= p.target_lufs - 3.0);
            }
        }
    }

    #[test]
    fn controls_fit_and_do_not_overlap() {
        let list = controls(true);
        for (i, (a, r)) in list.iter().enumerate() {
            assert!(r.left >= 0 && r.right <= WIDTH && r.bottom <= DEVICE_TOP);
            for (b, q) in &list[i + 1..] {
                let apart = r.right <= q.left || q.right <= r.left || r.bottom <= q.top || q.bottom <= r.top;
                assert!(apart, "{a:?} {b:?}");
            }
        }
    }
}
