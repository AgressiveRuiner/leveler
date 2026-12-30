//! Плитка Leveler в пустой ячейке быстрых настроек WinRust.
//!
//! WinRust не принимает чужие плитки, поэтому это отдельное окно поверх его панели.
//! Оно не забирает фокус (иначе панель закрылась бы), едет и гаснет вместе с ней
//! и появляется, только когда на экране видна пустая ячейка. Файлы WinRust не меняются.

use std::cell::RefCell;
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use serde::{Deserialize, Serialize};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GetDC, InvalidateRect, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Result, w};

use super::canvas::{self, TILE_GAP, TILE_H, TILE_W, Tile, glyph, more_rect, scale};
use super::theme::Theme;
use crate::app::{Shared, State};
use crate::i18n::tr;
use crate::trf;
use crate::config::write_atomic;
use crate::log_info;

const PANEL_CLASS: &str = "topbar_fly";
const PANEL_W: i32 = 360;
const MARGIN: i32 = 16;
/// Раньше панель ещё полупрозрачна и цвета на экране не те.
const SETTLE: Duration = Duration::from_millis(120);
const CHECK: Duration = Duration::from_millis(120);
/// Пока панель открывается, неудачная проверка ещё ничего не значит: повторяем на каждом шаге.
const OPENING: Duration = Duration::from_millis(350);
const TICK_MS: u32 = 15;
/// Шаг в такт кадрам экрана, пока панель движется.
const FRAME: u32 = WM_APP + 3;
const MEMORY_FILE: &str = "winrust-tile.json";

type Size = (i32, i32, u32);

/// Где плитка стояла в прошлый раз.
#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
struct Memory {
    size: Size,
    slot: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Body,
    Arrow,
}

struct Overlay {
    hwnd: HWND,
    hook: HWINEVENTHOOK,
    shared: Arc<Shared>,
    theme: Theme,
    dpi: u32,
    panel: HWND,
    opened: Instant,
    checked: Instant,
    /// Прозрачность панели на прошлом шаге: замерла, значит, анимация кончилась.
    alpha: u8,
    size: Size,
    slot: Option<usize>,
    /// Ячейка подтверждена по экрану, а не взята из памяти.
    verified: bool,
    memory: Option<Memory>,
    shown: bool,
    hover: Option<Part>,
    face: (bool, String),
}

thread_local!(static OVERLAY: RefCell<Option<Overlay>> = const { RefCell::new(None) });

fn with<R>(f: impl FnOnce(&mut Overlay) -> R) -> Option<R> {
    OVERLAY.with(|o| o.try_borrow_mut().ok()?.as_mut().map(f))
}

/// Левый верхний угол ячейки при 96 DPI.
fn slot(index: usize) -> (i32, i32) {
    let i = index as i32;
    (MARGIN + (TILE_W + TILE_GAP) * (i % 3), MARGIN + (TILE_H + TILE_GAP) * (i / 3))
}

fn similar(a: u32, b: u32) -> bool {
    [0, 8, 16].iter().all(|s| ((a >> s) & 0xFF).abs_diff((b >> s) & 0xFF) <= 5)
}

/// Ищет первую пустую ячейку после плиток. `pixel` берёт координаты при 96 DPI.
/// `ours`: ячейка, где уже стоит наша плитка, её цвет не проверяем.
fn find_slot(pixel: impl Fn(i32, i32) -> u32, bg: u32, ours: Option<usize>) -> Option<usize> {
    let is_bg = |x, y| similar(pixel(x, y), bg);
    for index in 0..15 {
        let (l, t) = slot(index);
        let points = [(5, 26), (52, 5), (99, 60), (52, 79), (27, 27), (30, 55)];
        let empty = ours == Some(index) || points.iter().all(|(x, y)| is_bg(l + x, t + y));
        if empty {
            // Пустой ряд целиком не бывает: под полной сеткой сразу идут ползунки.
            let sliders = MARGIN + (TILE_H + TILE_GAP) * (index as i32 / 3 + 1);
            let below = !is_bg(MARGIN + 6, sliders + 20) && !is_bg(PANEL_W - MARGIN - 6, sliders + 20);
            return (index >= 3 && index % 3 != 0 && below).then_some(index);
        }
        // У настоящей плитки края закрашены, а промежутки вокруг неё пусты.
        let edges = !is_bg(l + 5, t + 26) && !is_bg(l + 52, t + 5) && !is_bg(l + 52, t + 79);
        let gap_right = index % 3 == 2 || is_bg(l + TILE_W + 4, t + 42);
        if !edges || !gap_right || !is_bg(l + 52, t + TILE_H + 4) {
            return None;
        }
    }
    None
}

/// Снимок верхней части панели с экрана.
fn capture(area: RECT) -> Option<(Vec<u32>, i32)> {
    let (width, height) = (area.right - area.left, area.bottom - area.top);
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    unsafe {
        let screen = GetDC(None);
        let memory = CreateCompatibleDC(Some(screen));
        let mut bits = std::ptr::null_mut();
        let pixels = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).ok().and_then(|bitmap| {
            let old = SelectObject(memory, bitmap.into());
            let copied = BitBlt(memory, 0, 0, width, height, Some(screen), area.left, area.top, SRCCOPY).is_ok();
            let data = copied
                .then(|| std::slice::from_raw_parts(bits.cast::<u32>(), (width * height) as usize).to_vec());
            SelectObject(memory, old);
            let _ = DeleteObject(bitmap.into());
            data
        });
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
        pixels.map(|p| (p, width))
    }
}

fn is_panel(hwnd: HWND) -> bool {
    let mut name = [0u16; 32];
    let len = unsafe { GetClassNameW(hwnd, &mut name) } as usize;
    String::from_utf16_lossy(&name[..len]) == PANEL_CLASS
}

pub fn start(shared: Arc<Shared>, instance: HINSTANCE) -> Result<()> {
    unsafe {
        let class = w!("LevelerTile");
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(tile_proc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: class,
            ..Default::default()
        });
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
            class, w!("Leveler"), WS_POPUP, 0, 0, 1, 1, None, None, Some(instance), None,
        )?;
        // Панель всегда берёт фокус при открытии, так что опрашивать систему не нужно.
        let hook = SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, None, Some(on_foreground), 0, 0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
        let now = Instant::now();
        let memory = std::fs::read(shared.dir.join(MEMORY_FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok());
        OVERLAY.set(Some(Overlay {
            hwnd,
            hook,
            shared,
            theme: Theme::current(),
            dpi: 96,
            panel: HWND::default(),
            opened: now,
            checked: now,
            alpha: 0,
            size: Size::default(),
            slot: None,
            verified: false,
            memory,
            shown: false,
            hover: None,
            face: Default::default(),
        }));
        // Панель могла быть открыта ещё до нашего запуска.
        track(GetForegroundWindow());
    }
    Ok(())
}

pub fn stop() {
    if let Some(overlay) = OVERLAY.take() {
        unsafe {
            let _ = UnhookWinEvent(overlay.hook);
            let _ = DestroyWindow(overlay.hwnd);
        }
    }
}

unsafe extern "system" fn on_foreground(_: HWINEVENTHOOK, _: u32, hwnd: HWND, _: i32, _: i32, _: u32, _: u32) {
    track(hwnd);
}

/// Подстраховка на случай, если событие о смене активного окна не пришло.
pub fn poll() {
    let front = unsafe { GetForegroundWindow() };
    if with(|o| o.panel != front) == Some(true) {
        track(front);
    }
}

fn track(panel: HWND) {
    if !is_panel(panel) || !crate::winrust_integration::look::has_tile_grid() {
        return;
    }
    with(|o| {
        if !o.shared.config().winrust.tile {
            return;
        }
        if o.panel != panel {
            o.panel = panel;
            o.hide();
            o.reopen();
            o.theme = Theme::current();
        }
        unsafe { SetTimer(Some(o.hwnd), 1, TICK_MS, None) };
        o.frame();
    });
}

impl Overlay {
    /// Шаг сейчас и, пока панель открывается, ещё один сразу после следующего кадра.
    fn frame(&mut self) {
        self.tick();
        if !self.panel.is_invalid() && self.opened.elapsed() < OPENING {
            let _ = unsafe { PostMessageW(Some(self.hwnd), FRAME, WPARAM(0), LPARAM(0)) };
        }
    }

    fn hide(&mut self) {
        if std::mem::take(&mut self.shown) {
            let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
            self.hover = None;
        }
    }

    fn tick(&mut self) {
        unsafe {
            if !IsWindowVisible(self.panel).as_bool() || !self.shared.config().winrust.tile {
                self.hide();
                self.panel = HWND::default();
                let _ = KillTimer(Some(self.hwnd), 1);
                return;
            }
            let mut r = RECT::default();
            if GetWindowRect(self.panel, &mut r).is_err() {
                return self.hide();
            }
            let dpi = GetDpiForWindow(self.panel).max(96);
            let px = |v: i32| scale(v, dpi as i32);
            let size = (r.right - r.left, r.bottom - r.top, dpi);
            // Тем же окном WinRust показывает «Пуск», календарь и меню: у них другая ширина.
            if (size.0 - px(PANEL_W)).abs() > 1 {
                return self.hide();
            }
            if self.size != size {
                self.size = size;
                self.reopen();
            }

            let mut alpha = 255u8;
            if GetLayeredWindowAttributes(self.panel, None, Some(&mut alpha), None).is_err() {
                alpha = 255;
            }
            let steady = std::mem::replace(&mut self.alpha, alpha) == alpha && alpha > 0;
            let opening = self.opened.elapsed() < OPENING;

            // Пока панель проявляется, верим прошлому разу: иначе плитка опоздает.
            if !self.verified && self.slot.is_none() {
                self.slot = self.memory.filter(|m| m.size == size).map(|m| m.slot);
            }
            // Закрываясь, панель теряет фокус и гаснет: по такой картинке судить нельзя.
            let closing = self.verified && (GetForegroundWindow() != self.panel || !steady);
            let due = if self.verified { !closing && self.checked.elapsed() >= CHECK } else { steady && self.opened.elapsed() >= SETTLE };
            if due {
                self.checked = Instant::now();
                // Первый раз смотрим под свою плитку: там могла появиться чужая, например VPN.
                let behind = self.shown && !self.verified && self.exclude_from_capture(true);
                let ours = self.slot.filter(|_| self.shown && !behind);
                let found = capture(r).and_then(|(pixels, width)| {
                    let pixel = |x, y| pixels.get((px(y) * width + px(x)) as usize).copied().unwrap_or(0) & 0xFF_FFFF;
                    find_slot(pixel, self.theme.bg, ours)
                });
                if behind {
                    self.exclude_from_capture(false);
                }
                let still_open = IsWindowVisible(self.panel).as_bool();
                if still_open && (found.is_some() || !opening || self.verified) {
                    self.settle(found, alpha);
                }
            }
            let Some(index) = self.slot else { return self.hide() };

            // Прозрачность и положение берём у панели: плитка движется с ней как одно целое.
            let _ = SetLayeredWindowAttributes(self.hwnd, COLORREF(0), alpha, LWA_ALPHA);
            let (l, t) = slot(index);
            let place = rect_px(l, t, dpi);
            let mut flags = SWP_NOACTIVATE | SWP_SHOWWINDOW;
            if self.shown && self.is_above_panel() {
                flags |= SWP_NOZORDER;
            }
            let _ = SetWindowPos(
                self.hwnd, Some(HWND_TOPMOST), r.left + place.left, r.top + place.top,
                place.right - place.left, place.bottom - place.top, flags,
            );
            let face = self.face();
            if !self.shown || self.face != face || self.dpi != dpi {
                self.face = face;
                self.dpi = dpi;
                self.repaint();
                // Рисуем сейчас же: сообщение WM_PAINT пришло бы на кадр позже.
                self.paint();
            }
            self.shown = true;
        }
    }

    fn reopen(&mut self) {
        self.opened = Instant::now();
        self.verified = false;
        self.slot = None;
    }

    /// Итог проверки по экрану: в журнал пишем только изменения.
    fn settle(&mut self, found: Option<usize>, alpha: u8) {
        let first = !std::mem::replace(&mut self.verified, true);
        if first || found != self.slot {
            let (w, h, dpi) = self.size;
            match found {
                Some(slot) => log_info!("{}", trf!("плитка WinRust: ячейка {}, панель {w}x{h}, {dpi} DPI", "WinRust tile: cell {}, panel {w}x{h}, {dpi} DPI", "dala WinRust: celula {}, panou {w}x{h}, {dpi} DPI", slot + 1)),
                None => log_info!("{}", trf!("плитка WinRust: пустой ячейки нет, панель {w}x{h}, {dpi} DPI, прозрачность {alpha}", "WinRust tile: no empty cell, panel {w}x{h}, {dpi} DPI, opacity {alpha}", "dala WinRust: nicio celulă liberă, panou {w}x{h}, {dpi} DPI, opacitate {alpha}")),
            }
        }
        self.slot = found;
        let memory = match found {
            Some(slot) => Some(Memory { size: self.size, slot }),
            // Забываем, только если при открытии ошиблись именно с этой панелью.
            None => self.memory.filter(|m| !first || m.size != self.size),
        };
        if self.memory != memory {
            self.memory = memory;
            let path = self.shared.dir.join(MEMORY_FILE);
            let saved = match &memory {
                Some(m) => serde_json::to_vec(m).map_err(Into::into).and_then(|b| write_atomic(&path, &b)),
                None => std::fs::remove_file(&path),
            };
            if let Err(e) = saved {
                log_info!("{}", trf!("место плитки не сохранено: {e}", "tile position not saved: {e}", "poziția dalei nu a fost salvată: {e}"));
            }
        }
    }

    /// Убирает плитку со снимка экрана на один кадр. Глазом она видна всё это время.
    fn exclude_from_capture(&self, on: bool) -> bool {
        let affinity = if on { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE };
        unsafe { SetWindowDisplayAffinity(self.hwnd, affinity).is_ok() && (!on || DwmFlush().is_ok()) }
    }

    fn is_above_panel(&self) -> bool {
        let mut hwnd = self.panel;
        for _ in 0..64 {
            match unsafe { GetWindow(hwnd, GW_HWNDPREV) } {
                Ok(above) if above == self.hwnd => return true,
                Ok(above) if !above.is_invalid() => hwnd = above,
                _ => break,
            }
        }
        false
    }

    fn face(&self) -> (bool, String) {
        let s = self.shared.status();
        let state = match s.state {
            State::Disabled => super::view::on_off(false).to_owned(),
            State::NoDevice | State::Error => tr("Нет звука", "No audio", "Fără sunet").to_owned(),
            _ => s.profile_title,
        };
        (s.enabled, state)
    }

    fn repaint(&self) {
        let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
    }

    fn paint(&mut self) {
        let (on, state) = &self.face;
        let tile = Tile {
            glyph: glyph::EQUALIZER,
            label: "Leveler",
            state,
            on: *on,
            hover: self.hover.is_some(),
            arrow: true,
            arrow_hover: self.hover == Some(Part::Arrow),
            hue: None,
        };
        canvas::paint(self.hwnd, self.dpi, &self.theme, |c| c.tile(0, 0, &tile));
    }

    fn part(&self, lparam: LPARAM) -> Part {
        let at = |v: isize| i32::from(v as u16 as i16) * 96 / self.dpi as i32;
        let p = POINT { x: at(lparam.0), y: at(lparam.0 >> 16) };
        if super::view::contains(&more_rect(0, 0), p) { Part::Arrow } else { Part::Body }
    }
}

/// Прямоугольник ячейки в пикселях; каждый край округляется как у WinRust.
fn rect_px(left: i32, top: i32, dpi: u32) -> RECT {
    let px = |v: i32| scale(v, dpi as i32);
    RECT { left: px(left), top: px(top), right: px(left + TILE_W), bottom: px(top + TILE_H) }
}

unsafe extern "system" fn tile_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        FRAME => {
            let _ = unsafe { DwmFlush() };
            with(Overlay::frame);
            return LRESULT(0);
        }
        WM_TIMER => {
            with(Overlay::tick);
            return LRESULT(0);
        }
        WM_PAINT if with(Overlay::paint).is_some() => return LRESULT(0),
        WM_ERASEBKGND => return LRESULT(1),
        // Фокус остаётся у панели WinRust.
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE => {
            with(|o| {
                let part = Some(o.part(lparam));
                if o.hover != part {
                    o.hover = part;
                    o.repaint();
                }
                let mut leave = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = unsafe { TrackMouseEvent(&mut leave) };
            });
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            with(|o| {
                o.hover = None;
                o.repaint();
            });
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            match with(|o| o.part(lparam)) {
                Some(Part::Arrow) => super::execute(super::Command::Show),
                Some(Part::Body) => super::execute(super::Command::Toggle),
                None => {}
            }
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            super::execute(super::Command::Show);
            return LRESULT(0);
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BG: u32 = 0x111219;
    const CARD: u32 = 0x1E1F26;

    /// Быстрые настройки с `tiles` плитками.
    fn quick(tiles: usize) -> impl Fn(i32, i32) -> u32 {
        move |x, y| {
            let inside = |l: i32, t: i32, w: i32, h: i32| x >= l && x < l + w && y >= t && y < t + h;
            let sliders = MARGIN + (TILE_H + TILE_GAP) * tiles.div_ceil(3) as i32;
            let tile = (0..tiles).any(|i| inside(slot(i).0, slot(i).1, TILE_W, TILE_H));
            if tile || inside(MARGIN, sliders, PANEL_W - 2 * MARGIN, 130) { CARD } else { BG }
        }
    }

    #[test]
    fn finds_the_circled_cell() {
        assert_eq!(find_slot(quick(11), BG, None), Some(11));
        assert_eq!(slot(11), (240, 292));
        assert_eq!(find_slot(quick(10), BG, None), Some(10));
        assert_eq!(find_slot(quick(7), BG, None), Some(7));
    }

    #[test]
    fn real_panel_colours_from_the_screenshot() {
        // Включённые плитки 0, 1, 4, 9 чуть отличаются от расчётного цвета, фон точный.
        let real = |x: i32, y: i32| {
            let lit = [0, 1, 4, 9].iter().any(|&i| {
                let (l, t) = slot(i);
                (l..l + TILE_W).contains(&x) && (t..t + TILE_H).contains(&y)
            });
            if lit { 0x303351 } else { quick(11)(x, y) }
        };
        assert_eq!(find_slot(real, BG, None), Some(11));
    }

    #[test]
    fn full_grid_and_other_panels_get_no_tile() {
        assert_eq!(find_slot(quick(12), BG, None), None);
        assert_eq!(find_slot(quick(9), BG, None), None);
        assert_eq!(find_slot(|_, _| BG, BG, None), None);
        // Список Wi-Fi: карточки во всю ширину.
        assert_eq!(find_slot(|_, y| if y > 60 && y % 60 < 52 { CARD } else { BG }, BG, None), None);
    }

    #[test]
    fn our_own_tile_does_not_confuse_the_check() {
        let shown = |x: i32, y: i32| if (240..344).contains(&x) && (292..376).contains(&y) { 0x313451 } else { quick(11)(x, y) };
        assert_eq!(find_slot(shown, BG, Some(11)), Some(11));
        assert_eq!(find_slot(shown, BG, None), None);
    }
}
