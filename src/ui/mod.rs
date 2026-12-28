//! Окно настроек и трей на чистом Win32: без GPU-контекста и сторонних рантаймов.

pub mod canvas;
mod menu;
pub mod theme;
#[cfg(feature = "winrust")]
mod tile;
mod tray;
mod view;

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::Ordering::SeqCst;

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, ScreenToClient,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VIRTUAL_KEY, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SHIFT,
    VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, Result, w};

use crate::app::{Shared, State, Status};
use crate::autostart;
use crate::config::{Mode, Profile};
use crate::i18n::{self, Language, tr};
use crate::trf;
use crate::ipc::UiRequest;
use menu::Item;
use theme::Theme;
use tray::Tray;
use view::{Control, Param};

const REQUEST: u32 = WM_APP + 2;
const TIMER: usize = 1;
const FAST_MS: u32 = 50;
const SLOW_MS: u32 = 1000;
const STYLE: WINDOW_STYLE = WS_POPUP;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Command {
    Toggle,
    Show,
    Autostart,
    Tile,
    Widget,
    OpenConfig,
    Quit,
    Mode(Mode),
    Profile(usize),
    Language(Language),
}

struct Ui {
    hwnd: HWND,
    shared: Arc<Shared>,
    on_exit: Box<dyn Fn()>,
    theme: Theme,
    tray: Tray,
    taskbar_created: u32,
    dpi: u32,
    autostart: bool,
    widget: Option<bool>,
    focus: Control,
    keyboard: bool,
    hover: Option<Control>,
    drag: Option<Param>,
}

thread_local!(static UI: RefCell<Option<Ui>> = const { RefCell::new(None) });

/// Короткий доступ к состоянию. `None`, если оно уже занято: меню и диалоги
/// крутят свой цикл сообщений и могут вызвать оконную процедуру повторно.
fn with<R>(f: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    UI.with(|ui| ui.try_borrow_mut().ok()?.as_mut().map(f))
}

/// Просьба к окну из другого потока.
pub fn request(shared: &Shared, what: UiRequest) {
    let hwnd = HWND(shared.hwnd.load(SeqCst) as *mut _);
    if !hwnd.is_invalid() {
        let _ = unsafe { PostMessageW(Some(hwnd), REQUEST, WPARAM(usize::from(what == UiRequest::Quit)), LPARAM(0)) };
    }
}

/// Цикл сообщений до выхода. `on_exit` вызывается и при завершении сеанса Windows.
pub fn run(shared: Arc<Shared>, minimized: bool, on_exit: Box<dyn Fn()>) -> Result<()> {
    unsafe {
        #[cfg(feature = "winrust")]
        let tile_shared = shared.clone();
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = w!("LevelerWindow");
        RegisterClassExW(&WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: class,
            ..Default::default()
        });
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW, class, w!("Leveler"), STYLE, 0, 0, 100, 100,
            None, None, Some(instance), None,
        )?;
        let taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));
        // Иначе программа, запущенная от администратора, не узнает о перезапуске панели.
        let _ = ChangeWindowMessageFilterEx(hwnd, taskbar_created, MSGFLT_ALLOW, None);
        shared.hwnd.store(hwnd.0 as isize, SeqCst);
        UI.set(Some(Ui {
            hwnd,
            shared,
            on_exit,
            theme: Theme::current(),
            tray: Tray::new(hwnd),
            taskbar_created,
            dpi: GetDpiForWindow(hwnd).max(96),
            autostart: false,
            widget: None,
            hover: None,
            focus: Control::Enabled,
            keyboard: false,
            drag: None,
        }));
        with(Ui::apply_theme);
        with(Ui::refresh_tray);
        #[cfg(feature = "winrust")]
        if let Err(e) = tile::start(tile_shared, instance) {
            crate::log_warn!("{}", trf!("плитка WinRust недоступна: {e}", "WinRust tile unavailable: {e}", "dala WinRust este indisponibilă: {e}"));
        }
        SetTimer(Some(hwnd), TIMER, SLOW_MS, None);
        if !minimized {
            show();
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        #[cfg(feature = "winrust")]
        tile::stop();
        if let Some(ui) = UI.take() {
            ui.shared.hwnd.store(0, SeqCst);
            (ui.on_exit)();
        }
    }
    Ok(())
}

#[cfg(feature = "winrust")]
fn winrust_state() -> Option<bool> {
    crate::winrust_integration::WinRust::find().map(|w| w.installed())
}

#[cfg(not(feature = "winrust"))]
fn winrust_state() -> Option<bool> {
    None
}

#[cfg(feature = "winrust")]
fn toggle_winrust(shared: &Shared) -> std::result::Result<(), String> {
    let Some(w) = crate::winrust_integration::WinRust::find() else { return Err(tr("WinRust не найден", "WinRust not found", "WinRust nu a fost găsit").into()) };
    if w.installed() {
        w.uninstall()
    } else {
        std::env::current_exe().and_then(|exe| w.install(&shared.config(), &exe))
    }
    .map_err(|e| e.to_string())
}

#[cfg(not(feature = "winrust"))]
fn toggle_winrust(_: &Shared) -> std::result::Result<(), String> {
    Err(tr("собрано без поддержки WinRust", "built without WinRust support", "compilat fără suport WinRust").into())
}

fn tooltip(s: &Status) -> String {
    match s.state {
        State::Disabled => tr("Leveler: выключен", "Leveler: off", "Leveler: oprit").into(),
        State::NoDevice => tr("Leveler: нет устройства вывода", "Leveler: no output device", "Leveler: niciun dispozitiv de ieșire").into(),
        State::Error => tr("Leveler: аудио недоступно", "Leveler: audio unavailable", "Leveler: audio indisponibil").into(),
        State::Idle => trf!("Leveler · {}\nтишина, {:+.0} дБ", "Leveler · {}\nsilence, {:+.0} dB", "Leveler · {}\nliniște, {:+.0} dB", s.profile_title, s.gain_db + 0.0),
        State::Active => trf!(
            "Leveler · {}\n{:.0} LUFS, {:+.0} дБ",
            "Leveler · {}\n{:.0} LUFS, {:+.0} dB",
            "Leveler · {}\n{:.0} LUFS, {:+.0} dB",
            s.profile_title,
            s.loudness_lufs.unwrap_or_default(),
            s.gain_db
        ),
    }
}

impl Ui {
    fn apply_theme(&mut self) {
        self.theme = Theme::current();
        let round = DWMWCP_ROUND;
        unsafe {
            // В Windows 10 углы останутся прямыми: там такого атрибута нет.
            let _ = DwmSetWindowAttribute(self.hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, (&raw const round).cast(), 4);
        }
        self.invalidate();
    }

    fn invalidate(&self) {
        let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
    }

    fn refresh_tray(&mut self) {
        let status = self.shared.status();
        let color = match status.state {
            State::Disabled => 0x8A8A8A,
            State::NoDevice | State::Error => self.theme.warn,
            _ => self.theme.accent,
        };
        let size = unsafe { GetSystemMetricsForDpi(SM_CXSMICON, self.dpi) };
        self.tray.update(size, color, &tooltip(&status));
    }

    fn refresh_switches(&mut self) {
        self.autostart = autostart::status().is_some();
        self.widget = winrust_state();
    }

    fn logical(&self, lparam: LPARAM) -> POINT {
        let part = |v: isize| i32::from(v as u16 as i16) * 96 / self.dpi as i32;
        POINT { x: part(lparam.0), y: part(lparam.0 >> 16) }
    }

    fn hit(&self, p: POINT) -> Option<Control> {
        view::controls(self.widget.is_some()).into_iter().find(|(_, r)| view::contains(r, p)).map(|(c, _)| c)
    }

    fn drag_to(&mut self, param: Param, x: i32) {
        let position = view::slider_position(x);
        self.shared.update(|c| param.set_position(c.active_mut(), position));
        self.invalidate();
    }

    fn nudge(&mut self, param: Param, direction: f64) {
        self.shared.update(|c| {
            let p = c.active_mut();
            let before = param.position(p);
            // Округление может съесть мелкий шаг, поэтому увеличиваем его, пока не сдвинемся.
            for n in 1..=8 {
                param.set_position(p, before + direction * 0.02 * f64::from(n));
                if (param.position(p) - before).abs() > 1e-6 {
                    break;
                }
            }
        });
        self.invalidate();
    }

    fn move_focus(&mut self, back: bool) {
        let list = view::controls(self.widget.is_some());
        let at = list.iter().position(|(c, _)| *c == self.focus).unwrap_or(0);
        let step = if back { list.len() - 1 } else { 1 };
        if self.keyboard {
            self.focus = list[(at + step) % list.len()].0;
        }
        self.keyboard = true;
        self.invalidate();
    }

    fn paint(&mut self) {
        let status = self.shared.status();
        let config = self.shared.config();
        let profile = config.active();
        let scene = view::Scene {
            status: &status,
            profile: &profile,
            autostart: self.autostart,
            tile: config.winrust.tile,
            widget: self.widget,
            focus: self.keyboard.then_some(self.focus),
            hover: self.hover,
        };
        canvas::paint(self.hwnd, self.dpi, &self.theme, |c| view::draw(c, &scene));
    }
}

/// Размер окна: рамки у него нет.
fn window_size(dpi: u32) -> (i32, i32) {
    (canvas::scale(view::WIDTH, dpi as i32), canvas::scale(view::HEIGHT, dpi as i32))
}

/// Показывает окно в углу рабочей области экрана с курсором, рядом с треем.
fn show() {
    let Some((hwnd, dpi)) = with(|ui| {
        ui.refresh_switches();
        ui.apply_theme();
        (ui.hwnd, ui.dpi)
    }) else {
        return;
    };
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);
            let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
            let _ = GetMonitorInfoW(MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST), &mut info);
            #[allow(unused_mut)]
            let mut work = info.rcWork;
            #[cfg(feature = "winrust")]
            if let Some(bar) = crate::winrust_integration::look::bar_rect() {
                let across = bar.left < work.right && bar.right > work.left && bar.right - bar.left > bar.bottom - bar.top;
                let middle = (work.top + work.bottom) / 2;
                if across && bar.top > middle && bar.top < work.bottom {
                    work.bottom = bar.top;
                } else if across && bar.bottom < middle && bar.bottom > work.top {
                    work.top = bar.bottom;
                }
            }
            let place = |dpi: u32| {
                let (w, h) = window_size(dpi);
                let x = (work.right - w - 12).max(work.left);
                let y = (work.bottom - h - 12).max(work.top);
                let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
            };
            place(dpi);
            // Переезд на другой экран мог сменить DPI.
            let actual = GetDpiForWindow(hwnd).max(96);
            if actual != dpi {
                with(|ui| ui.dpi = actual);
                place(actual);
            }
        }
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(hwnd);
        SetTimer(Some(hwnd), TIMER, FAST_MS, None);
        with(|ui| ui.invalidate());
    }
}

fn hide(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_HIDE);
        SetTimer(Some(hwnd), TIMER, SLOW_MS, None);
    }
}

fn execute(command: Command) {
    let Some((hwnd, shared)) = with(|ui| (ui.hwnd, ui.shared.clone())) else { return };
    let result = match command {
        Command::Toggle => {
            shared.update(|c| c.enabled = !c.enabled);
            Ok(())
        }
        Command::Show => {
            show();
            Ok(())
        }
        Command::Mode(mode) => {
            shared.update(|c| c.mode = mode);
            Ok(())
        }
        Command::Language(language) => {
            shared.update(|c| c.language = language);
            i18n::set(language);
            with(Ui::refresh_tray);
            Ok(())
        }
        Command::Profile(i) => {
            shared.update(|c| {
                if let Some(id) = c.profiles.keys().nth(i).cloned() {
                    c.profile = id;
                }
            });
            Ok(())
        }
        Command::Autostart => match autostart::status() {
            Some(_) => autostart::uninstall(),
            None => autostart::install().map(drop),
        },
        Command::Widget => toggle_winrust(&shared),
        Command::Tile => {
            shared.update(|c| c.winrust.tile = !c.winrust.tile);
            Ok(())
        }
        Command::OpenConfig => {
            // Файл появится, даже если настройки ещё не менялись.
            shared.update(|_| ());
            shared.save_now();
            let path = HSTRING::from(shared.config_path().as_os_str());
            unsafe { ShellExecuteW(Some(hwnd), w!("open"), w!("notepad.exe"), &path, None, SW_SHOWNORMAL) };
            Ok(())
        }
        Command::Quit => {
            let _ = unsafe { DestroyWindow(hwnd) };
            return;
        }
    };
    with(|ui| {
        if matches!(command, Command::Autostart | Command::Widget) {
            ui.refresh_switches();
        }
        ui.invalidate();
    });
    if let Err(text) = result {
        unsafe { MessageBoxW(Some(hwnd), &HSTRING::from(text), w!("Leveler"), MB_OK | MB_ICONWARNING) };
    }
}

fn profile_items(shared: &Shared) -> Vec<Item> {
    let config = shared.config();
    let item = |(i, (id, p)): (usize, (&String, &Profile))| {
        Item::action(Command::Profile(i), i18n::profile_title(&p.title), *id == config.profile)
    };
    config.profiles.iter().enumerate().map(item).collect()
}

/// Названия языков не переводим: свой язык узнают и в чужом меню.
fn language_items(shared: &Shared) -> Vec<Item> {
    let current = shared.config().language;
    [
        (Language::Auto, tr("Как в Windows", "Same as Windows", "Ca în Windows")),
        (Language::Ru, "Русский"),
        (Language::En, "English"),
        (Language::Ro, "Română"),
    ]
    .map(|(language, name)| Item::action(Command::Language(language), name, language == current))
    .into()
}

fn tray_menu() {
    let Some((shared, hwnd, dpi, theme, autostart, winrust)) = with(|ui| {
        ui.apply_theme();
        ui.refresh_switches();
        (ui.shared.clone(), ui.hwnd, ui.dpi, ui.theme, ui.autostart, ui.widget)
    }) else {
        return;
    };
    let status = shared.status();
    let mut items = vec![
        Item::Caption(tooltip(&status).replace('\n', ": ")),
        Item::action(Command::Toggle, tr("Ровный звук", "Leveling", "Egalizare"), status.enabled),
        Item::action(Command::Autostart, tr("Автозапуск", "Autostart", "Autopornire"), autostart),
    ];
    if let Some(on) = winrust {
        let tile = tr("Плитка в быстрых настройках", "Quick settings tile", "Dală în setările rapide");
        items.push(Item::action(Command::Tile, tile, shared.config().winrust.tile));
        let widget = tr("Виджет на панели WinRust", "Widget on the WinRust bar", "Widget pe bara WinRust");
        items.push(Item::action(Command::Widget, widget, on));
    }
    items.extend([Item::Line, Item::Caption(tr("Профиль", "Profile", "Profil").into())]);
    items.extend(profile_items(&shared));
    items.extend([Item::Line, Item::Caption(tr("Язык", "Language", "Limbă").into())]);
    items.extend(language_items(&shared));
    items.extend([
        Item::Line,
        Item::action(Command::Show, tr("Настройки", "Settings", "Setări"), false),
        Item::action(Command::Quit, tr("Выход", "Quit", "Ieșire"), false),
    ]);
    let mut at = POINT::default();
    let _ = unsafe { GetCursorPos(&mut at) };
    menu::open(hwnd, items, 264, at, at.y, dpi, theme);
}

/// Меню под плиткой окна.
fn tile_menu(control: Control, items: Vec<Item>) {
    let Some((hwnd, dpi, theme)) = with(|ui| (ui.hwnd, ui.dpi, ui.theme)) else { return };
    let Some((_, r)) = view::controls(true).into_iter().find(|(c, _)| *c == control) else { return };
    let to_screen = |x: i32, y: i32| {
        let mut p = POINT { x: canvas::scale(x, dpi as i32), y: canvas::scale(y, dpi as i32) };
        let _ = unsafe { ClientToScreen(hwnd, &mut p) };
        p
    };
    const WIDTH: i32 = 216;
    // Правый край меню не выходит за карточки окна.
    let left = r.left.min(view::WIDTH - 16 - WIDTH);
    menu::open(hwnd, items, WIDTH, to_screen(left, r.bottom + 4), to_screen(0, r.top - 4).y, dpi, theme);
}

fn activate(control: Control) {
    let command = match control {
        Control::Enabled => Command::Toggle,
        Control::Autostart => Command::Autostart,
        Control::Widget => Command::Widget,
        Control::Tile => Command::Tile,
        Control::Close => {
            if let Some(hwnd) = with(|ui| ui.hwnd) {
                hide(hwnd);
            }
            return;
        }
        Control::OpenConfig => Command::OpenConfig,
        Control::Slider(_) => return,
        Control::Profile => {
            if let Some(shared) = with(|ui| ui.shared.clone()) {
                tile_menu(control, profile_items(&shared));
            }
            return;
        }
        Control::Mode => {
            if let Some(mode) = with(|ui| ui.shared.config().mode) {
                let item = |m, label| Item::action(Command::Mode(m), label, mode == m);
                let device = tr("Устройство (LUFS)", "Device (LUFS)", "Dispozitiv (LUFS)");
                let apps = tr("Приложения (по пикам)", "Apps (by peaks)", "Aplicații (după vârfuri)");
                tile_menu(control, vec![item(Mode::Device, device), item(Mode::Apps, apps)]);
            }
            return;
        }
    };
    execute(command);
}

fn key_down(hwnd: HWND, key: VIRTUAL_KEY) {
    let focus = with(|ui| ui.focus);
    match key {
        VK_ESCAPE => hide(hwnd),
        VK_TAB => {
            let back = unsafe { GetKeyState(VK_SHIFT.0.into()) } < 0;
            with(|ui| ui.move_focus(back));
        }
        VK_LEFT | VK_DOWN | VK_RIGHT | VK_UP => {
            if let Some(Control::Slider(param)) = focus {
                let direction = if key == VK_LEFT || key == VK_DOWN { -1.0 } else { 1.0 };
                with(|ui| ui.nudge(param, direction));
            }
        }
        VK_SPACE | VK_RETURN => {
            if let Some(control) = focus {
                activate(control);
            }
        }
        _ => {}
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT if with(Ui::paint).is_some() => return LRESULT(0),
        WM_ERASEBKGND => return LRESULT(1),
        WM_TIMER => {
            #[cfg(feature = "winrust")]
            tile::poll();
            with(|ui| {
                ui.refresh_tray();
                if unsafe { IsWindowVisible(hwnd) }.as_bool() {
                    ui.invalidate();
                }
            });
        }
        WM_LBUTTONDOWN => {
            let hit = with(|ui| {
                let p = ui.logical(lparam);
                let hit = ui.hit(p);
                ui.keyboard = false;
                if let Some(control) = hit {
                    ui.focus = control;
                }
                if let Some(Control::Slider(param)) = hit {
                    ui.drag = Some(param);
                    ui.drag_to(param, p.x);
                    unsafe { SetCapture(hwnd) };
                }
                hit
            });
            if let Some(control) = hit.flatten() {
                activate(control);
            }
        }
        WM_MOUSEMOVE => {
            with(|ui| {
                let p = ui.logical(lparam);
                if let Some(param) = ui.drag {
                    ui.drag_to(param, p.x);
                }
                let hover = ui.hit(p);
                if ui.hover != hover {
                    ui.hover = hover;
                    ui.invalidate();
                }
                let mut leave = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = unsafe { TrackMouseEvent(&mut leave) };
            });
        }
        WM_LBUTTONUP | WM_CAPTURECHANGED => {
            if with(|ui| ui.drag.take()).flatten().is_some() && msg == WM_LBUTTONUP {
                let _ = unsafe { ReleaseCapture() };
            }
        }
        WM_MOUSELEAVE => {
            with(|ui| {
                ui.hover = None;
                ui.invalidate();
            });
        }
        WM_NCHITTEST => {
            // Заголовка у окна нет: перетаскиваем за верхнюю полосу.
            let over_header = with(|ui| {
                let mut p = POINT { x: i32::from(lparam.0 as u16 as i16), y: i32::from((lparam.0 >> 16) as u16 as i16) };
                let _ = unsafe { ScreenToClient(hwnd, &mut p) };
                let p = POINT { x: p.x * 96 / ui.dpi as i32, y: p.y * 96 / ui.dpi as i32 };
                p.y < view::HEADER && ui.hit(p).is_none()
            });
            if over_header == Some(true) {
                return LRESULT(HTCAPTION as isize);
            }
        }
        WM_KEYDOWN => key_down(hwnd, VIRTUAL_KEY(wparam.0 as u16)),
        WM_DPICHANGED => {
            with(|ui| ui.dpi = (wparam.0 as u32 & 0xFFFF).max(96));
            let r = unsafe { &*(lparam.0 as *const RECT) };
            let flags = SWP_NOZORDER | SWP_NOACTIVATE;
            let _ = unsafe { SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, flags) };
        }
        WM_SETTINGCHANGE | WM_DWMCOLORIZATIONCOLORCHANGED => {
            with(Ui::apply_theme);
        }
        WM_CLOSE => {
            hide(hwnd);
            return LRESULT(0);
        }
        WM_ENDSESSION if wparam.0 != 0 => {
            // Процесс убьют сразу после возврата: громкость возвращаем здесь.
            with(|ui| (ui.on_exit)());
            return LRESULT(0);
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            return LRESULT(0);
        }
        tray::CALLBACK => {
            match lparam.0 as u32 {
                WM_LBUTTONUP => show(),
                WM_RBUTTONUP | WM_CONTEXTMENU => tray_menu(),
                _ => {}
            }
            return LRESULT(0);
        }
        REQUEST => {
            execute(if wparam.0 == 1 { Command::Quit } else { Command::Show });
            return LRESULT(0);
        }
        _ => {
            if with(|ui| ui.taskbar_created == msg).unwrap_or(false) {
                with(|ui| {
                    ui.tray.lost();
                    ui.refresh_tray();
                });
                return LRESULT(0);
            }
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}
