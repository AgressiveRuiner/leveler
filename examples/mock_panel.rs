//! Макет быстрых настроек WinRust для проверки плитки без самого WinRust.
//!   mock_panel <плиток> <секунд>
//! Печатает, закрылась ли панель сама (потеря фокуса) или по времени.

use std::cell::Cell;
use std::time::{Duration, Instant};

use leveler::ui::canvas::{self, Tile, glyph, rect};
use leveler::ui::theme::Theme;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Result, w};

thread_local! {
    static TILES: Cell<i32> = const { Cell::new(11) };
    static OPENED: Cell<Option<Instant>> = const { Cell::new(None) };
    static LOST_FOCUS: Cell<bool> = const { Cell::new(false) };
}

fn rows() -> i32 {
    (TILES.get() + 2) / 3
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_PAINT => {
                let theme = Theme::current();
                canvas::paint(hwnd, GetDpiForWindow(hwnd), &theme, |c| {
                    for i in 0..TILES.get() {
                        let on = i % 4 == 0;
                        let tile = Tile { glyph: glyph::DEVICE, label: "Плитка WinRust", state: "Выкл.", on, ..Default::default() };
                        c.tile(16 + 112 * (i % 3), 16 + 92 * (i / 3), &tile);
                    }
                    let top = 16 + 92 * rows();
                    c.panel(rect(16, top, 344, top + 132), theme.card, theme.edge, 24);
                });
                return LRESULT(0);
            }
            // Проявление за 220 мс, как у WinRust.
            WM_TIMER => {
                let t = OPENED.get().map_or(1.0, |o| (o.elapsed().as_secs_f32() / 0.22).min(1.0));
                let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), (t * 255.0) as u8, LWA_ALPHA);
            }
            WM_ACTIVATE if wp.0 & 0xFFFF == 0 && OPENED.get().is_some() => {
                LOST_FOCUS.set(true);
                let mut name = [0u16; 64];
                let to = HWND(lp.0 as *mut _);
                let n = GetClassNameW(to, &mut name) as usize;
                println!("фокус ушёл через {:?} к {:?} {}", OPENED.get().map(|o| o.elapsed()), to, String::from_utf16_lossy(&name[..n]));
                std::thread::sleep(Duration::from_millis(60));
                let front = GetForegroundWindow();
                let n = GetClassNameW(front, &mut name) as usize;
                println!("теперь впереди {}", String::from_utf16_lossy(&name[..n]));
                PostQuitMessage(0);
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

/// Когда появилась плитка и насколько её прозрачность отстаёт от панели.
fn watch_tile(panel: isize, start: Instant) {
    let panel = HWND(panel as *mut _);
    let alpha = |h: HWND| unsafe {
        let mut a = 0u8;
        GetLayeredWindowAttributes(h, None, Some(&mut a), None).map_or(255, |()| i32::from(a))
    };
    let (mut first, mut behind) = (None, 0);
    while start.elapsed() < Duration::from_millis(900) {
        if let Ok(tile) = unsafe { FindWindowW(w!("LevelerTile"), None) }
            && unsafe { IsWindowVisible(tile) }.as_bool()
        {
            first.get_or_insert(start.elapsed().as_millis());
            behind = behind.max(alpha(panel) - alpha(tile));
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    match first {
        Some(ms) => println!("плитка через {ms} мс, отставание прозрачности до {behind} из 255"),
        None => println!("плитки нет"),
    }
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1).filter_map(|a| a.parse::<i32>().ok());
    TILES.set(args.next().unwrap_or(11));
    let secs = args.next().unwrap_or(5) as u64;
    unsafe {
        let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );
        let class = w!("topbar_fly");
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), lpszClassName: class, ..Default::default() });
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_LAYERED, class, None, WS_POPUP, 60, 60, 100, 100, None, None, None, None,
        )?;
        let dpi = GetDpiForWindow(hwnd) as i32;
        let height = 16 + 92 * rows() + 4 + 88 + 36 + 12 + 60 + 12 + 48;
        SetWindowPos(hwnd, None, 60, 60, 360 * dpi / 96, height * dpi / 96, SWP_NOZORDER | SWP_NOACTIVATE)?;
        SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA)?;
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        println!("в фокусе: {}", GetForegroundWindow() == hwnd);
        OPENED.set(Some(Instant::now()));
        SetTimer(Some(hwnd), 1, 15, None);
        let panel = hwnd.0 as isize;
        let start = Instant::now();
        std::thread::spawn(move || watch_tile(panel, start));
        let end = Instant::now() + Duration::from_secs(secs);
        let mut msg = MSG::default();
        while Instant::now() < end && GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            DispatchMessageW(&msg);
        }
    }
    println!("{}", if LOST_FOCUS.get() { "закрылась: потеряла фокус" } else { "закрылась: по времени" });
    Ok(())
}
