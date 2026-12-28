//! Значок в области уведомлений.

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS, DeleteObject,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, DestroyIcon, HICON, ICONINFO};

pub const CALLBACK: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 1;

/// Три столбика эквалайзера: читаются и в 16 пикселях, и без файла ресурсов.
fn draw_icon(size: i32, color: u32) -> Option<HICON> {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            biHeight: -size,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let n = size as usize;
    let unit = (n / 8).max(1);
    unsafe {
        let mut bits = std::ptr::null_mut();
        let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        let pixels = std::slice::from_raw_parts_mut(bits.cast::<u32>(), n * n);
        for (i, height) in [n * 8 / 16, n * 14 / 16, n * 10 / 16].into_iter().enumerate() {
            let left = n / 2 - unit * 4 + i * unit * 3;
            let top = (n - height) / 2;
            for y in top..top + height {
                for x in left..(left + unit * 2).min(n) {
                    pixels[y * n + x] = 0xFF00_0000 | color;
                }
            }
        }
        // Строки маски выровнены на 16 бит.
        let mask_bits = vec![0u8; n.div_ceil(16) * 2 * n];
        let mask = CreateBitmap(size, size, 1, 1, Some(mask_bits.as_ptr().cast()));
        let icon = CreateIconIndirect(&ICONINFO { fIcon: true.into(), hbmMask: mask, hbmColor: bitmap, ..Default::default() });
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteObject(mask.into());
        icon.ok()
    }
}

pub struct Tray {
    hwnd: HWND,
    added: bool,
    icon: Option<HICON>,
    look: (i32, u32),
    tip: String,
}

impl Tray {
    pub fn new(hwnd: HWND) -> Self {
        Self { hwnd, added: false, icon: None, look: (0, 0), tip: String::new() }
    }


    /// Панель задач перезапущена: значок надо добавить заново.
    pub fn lost(&mut self) {
        self.added = false;
    }

    pub fn update(&mut self, size: i32, color: u32, tip: &str) {
        let old = if self.look == (size, color) && self.icon.is_some() {
            None
        } else {
            self.look = (size, color);
            std::mem::replace(&mut self.icon, draw_icon(size, color))
        };
        if self.added && old.is_none() && self.tip == tip {
            return;
        }
        self.tip = tip.to_owned();
        let data = self.data();
        unsafe {
            // При входе в систему панели может ещё не быть: повторим по таймеру.
            self.added = if self.added {
                Shell_NotifyIconW(NIM_MODIFY, &data).as_bool()
            } else {
                Shell_NotifyIconW(NIM_ADD, &data).as_bool()
            };
            if let Some(old) = old {
                let _ = DestroyIcon(old);
            }
        }
    }

    fn data(&self) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: CALLBACK,
            hIcon: self.icon.unwrap_or_default(),
            ..Default::default()
        };
        for (to, from) in data.szTip[..127].iter_mut().zip(self.tip.encode_utf16()) {
            *to = from;
        }
        data
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.data());
            if let Some(icon) = self.icon.take() {
                let _ = DestroyIcon(icon);
            }
        }
    }
}
