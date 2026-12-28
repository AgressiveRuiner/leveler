//! Всплывающее меню в стиле окна вместо белого системного.

use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    DT_CENTER, DT_LEFT, GetMonitorInfoW, InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
    UpdateWindow,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_DOWN, VK_ESCAPE, VK_RETURN, VK_SPACE, VK_UP};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

use super::Command;
use super::canvas::{self, Canvas, Font, glyph, rect, scale};
use super::theme::{Theme, mix};

const ROW: i32 = 32;
const LINE: i32 = 9;
const PAD: i32 = 6;
/// Щелчок по кнопке открытого меню закрывает его и не должен тут же открыть снова.
const REOPEN: Duration = Duration::from_millis(250);

pub enum Item {
    Action { command: Command, label: String, checked: bool },
    /// Серая подпись, выбрать нельзя.
    Caption(String),
    Line,
}

impl Item {
    pub fn action(command: Command, label: impl Into<String>, checked: bool) -> Self {
        Self::Action { command, label: label.into(), checked }
    }

    fn height(&self) -> i32 {
        if matches!(self, Self::Line) { LINE } else { ROW }
    }
}

struct Menu {
    hwnd: HWND,
    owner: HWND,
    items: Vec<Item>,
    width: i32,
    dpi: u32,
    theme: Theme,
    current: Option<usize>,
}

thread_local! {
    static MENU: RefCell<Option<Menu>> = const { RefCell::new(None) };
    static CLOSED: Cell<Option<(Instant, i32)>> = const { Cell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Menu) -> R) -> Option<R> {
    MENU.with(|m| m.try_borrow_mut().ok()?.as_mut().map(f))
}

fn height(items: &[Item]) -> i32 {
    2 * PAD + items.iter().map(Item::height).sum::<i32>()
}

fn row_at(items: &[Item], y: i32) -> Option<usize> {
    let mut top = PAD;
    items.iter().position(|item| {
        let inside = y >= top && y < top + item.height();
        top += item.height();
        inside && matches!(item, Item::Action { .. })
    })
}

/// Следующий доступный пункт по кругу.
fn step(items: &[Item], from: Option<usize>, down: bool) -> Option<usize> {
    let n = items.len();
    let start = from.unwrap_or(if down { n.wrapping_sub(1) } else { 0 });
    (1..=n)
        .map(|i| if down { (start + i) % n } else { (start + n - i) % n })
        .find(|&i| matches!(items[i], Item::Action { .. }))
}

/// Помещает меню в рабочую область: вниз от точки, а если не влезает, то вверх от `above`.
fn place(at: POINT, above: i32, size: (i32, i32), work: RECT) -> (i32, i32) {
    let x = at.x.min(work.right - size.0).max(work.left);
    let y = if at.y + size.1 <= work.bottom { at.y } else { above - size.1 };
    (x, y.min(work.bottom - size.1).max(work.top))
}

/// `at`: левый верхний угол на экране; `above`: нижняя граница, если меню откроется вверх.
pub fn open(owner: HWND, items: Vec<Item>, width: i32, at: POINT, above: i32, dpi: u32, theme: Theme) {
    let just_closed = CLOSED.take().is_some_and(|(when, x)| when.elapsed() < REOPEN && x == at.x);
    if just_closed || items.is_empty() {
        return;
    }
    close(false);
    unsafe {
        let class = w!("LevelerMenu");
        let Ok(instance) = GetModuleHandleW(None) else { return };
        // Повторная регистрация вернёт ошибку, она безвредна.
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(menu_proc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class,
            ..Default::default()
        });
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST), &mut info);
        let size = (scale(width, dpi as i32), scale(height(&items), dpi as i32));
        let (x, y) = place(at, above, size, info.rcWork);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW, class, w!("Leveler"), WS_POPUP, x, y, size.0, size.1,
            None, None, Some(instance.into()), None,
        ) else {
            return;
        };
        let round = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, (&raw const round).cast(), 4);
        MENU.set(Some(Menu { hwnd, owner, items, width, dpi, theme, current: None }));
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = UpdateWindow(hwnd);
    }
}

/// Закрывает меню; `back`: вернуть фокус окну, из которого его открыли.
fn close(back: bool) {
    // Забираем состояние до DestroyWindow: оно пришлёт WM_ACTIVATE.
    let Some(menu) = MENU.with(|m| m.try_borrow_mut().ok().and_then(|mut m| m.take())) else { return };
    unsafe {
        if back && IsWindowVisible(menu.owner).as_bool() {
            let _ = SetForegroundWindow(menu.owner);
        }
        let _ = DestroyWindow(menu.hwnd);
    }
}

fn choose(index: Option<usize>) {
    let command = with(|m| match index.and_then(|i| m.items.get(i)) {
        Some(Item::Action { command, .. }) => Some(*command),
        _ => None,
    });
    if let Some(command) = command.flatten() {
        close(true);
        super::execute(command);
    }
}

impl Menu {
    fn select(&mut self, index: Option<usize>) {
        if self.current != index {
            self.current = index;
            let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
        }
    }

    fn draw(&self, c: &Canvas) {
        let t = c.theme;
        let (toward, amount) = if t.light { (t.dim, 0.3) } else { (t.text, 0.12) };
        c.panel(rect(0, 0, self.width, height(&self.items)), t.card, mix(t.card, toward, amount), 16);
        let mut top = PAD;
        for (i, item) in self.items.iter().enumerate() {
            let row = rect(PAD, top, self.width - PAD, top + item.height());
            let label = rect(row.left + 32, row.top, row.right - 8, row.bottom);
            match item {
                Item::Line => {
                    let y = top + LINE / 2;
                    c.fill(rect(PAD + 8, y, self.width - PAD - 8, y + 1), mix(t.card, t.text, 0.12), 0);
                }
                Item::Caption(text) => {
                    c.text(rect(row.left + 10, row.top, row.right - 8, row.bottom), text, Font::Tiny, t.dim, DT_LEFT);
                }
                Item::Action { label: text, checked, .. } => {
                    if self.current == Some(i) {
                        c.fill(row, mix(t.card, t.text, 0.08), 12);
                    }
                    if *checked {
                        c.text(rect(row.left + 6, row.top, row.left + 28, row.bottom), glyph::CHECK, Font::SmallIcon, t.accent, DT_CENTER);
                    }
                    c.text(label, text, if *checked { Font::Semi } else { Font::Text }, t.text, DT_LEFT);
                }
            }
            top += item.height();
        }
    }
}

unsafe extern "system" fn menu_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let row = |m: &Menu| row_at(&m.items, i32::from((lparam.0 >> 16) as u16 as i16) * 96 / m.dpi as i32);
    match msg {
        WM_PAINT if with(|m| canvas::paint(m.hwnd, m.dpi, &m.theme, |c| m.draw(c))).is_some() => return LRESULT(0),
        WM_ERASEBKGND => return LRESULT(1),
        WM_MOUSEMOVE => {
            with(|m| {
                let index = row(m);
                m.select(index);
            });
            return LRESULT(0);
        }
        WM_LBUTTONUP | WM_RBUTTONUP => {
            choose(with(|m| row(m)).flatten());
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            match VIRTUAL_KEY(wparam.0 as u16) {
                VK_ESCAPE => close(true),
                key @ (VK_UP | VK_DOWN) => {
                    with(|m| {
                        let next = step(&m.items, m.current, key == VK_DOWN);
                        m.select(next);
                    });
                }
                VK_RETURN | VK_SPACE => choose(with(|m| m.current).flatten()),
                _ => {}
            }
            return LRESULT(0);
        }
        // Щелчок мимо: фокус ушёл к другому окну, меню больше не нужно.
        WM_ACTIVATE if wparam.0 & 0xFFFF == 0 && with(|m| m.hwnd == hwnd) == Some(true) => {
            let mut r = RECT::default();
            let _ = unsafe { GetWindowRect(hwnd, &mut r) };
            CLOSED.set(Some((Instant::now(), r.left)));
            close(false);
            return LRESULT(0);
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items() -> Vec<Item> {
        vec![
            Item::Caption("Профиль".into()),
            Item::action(Command::Toggle, "a", true),
            Item::Line,
            Item::action(Command::Quit, "b", false),
        ]
    }

    #[test]
    fn only_actions_can_be_chosen() {
        let items = items();
        let rows: Vec<_> = [PAD + 5, PAD + ROW + 5, PAD + 2 * ROW + 2, PAD + 2 * ROW + LINE + 5, 500]
            .map(|y| row_at(&items, y))
            .into();
        assert_eq!(rows, [None, Some(1), None, Some(3), None]);
        assert_eq!(step(&items, None, true), Some(1));
        assert_eq!(step(&items, Some(1), true), Some(3));
        assert_eq!(step(&items, Some(3), true), Some(1));
        assert_eq!(step(&items, None, false), Some(3));
        assert_eq!(step(&[Item::Line], None, true), None);
    }

    #[test]
    fn stays_on_screen() {
        let work = RECT { left: 0, top: 0, right: 1920, bottom: 1200 };
        assert_eq!(place(POINT { x: 100, y: 100 }, 90, (200, 300), work), (100, 100));
        assert_eq!(place(POINT { x: 1900, y: 1150 }, 1150, (200, 300), work), (1720, 850));
    }
}
