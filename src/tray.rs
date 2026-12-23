//! The icon next to the clock, its menu, and short messages.

use crate::system;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, PCSTR, PCWSTR, w};

pub struct Tray {
    hwnd: HWND,
    message: u32,
    icon: HICON,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Pick {
    Nothing,
    Open,
    Pause,
    Clear,
    Move,
    Uninstall,
    Quit,
}

impl Tray {
    pub fn new(hwnd: HWND, message: u32) -> Tray {
        Tray { hwnd, message, icon: HICON::default() }
    }

    fn data(&self) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: 1,
            ..Default::default()
        };
        data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        data
    }

    /// Adds the icon, or brings it up to date.
    pub fn show(&mut self, paused: bool) {
        let mut data = self.data();
        data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
        data.uCallbackMessage = self.message;
        data.hIcon = draw_icon(paused, system::dark_taskbar());
        copy(&mut data.szTip, if paused { "BetterClipboard (paused)" } else { "BetterClipboard" });
        unsafe {
            if !Shell_NotifyIconW(NIM_MODIFY, &data).as_bool() {
                let _ = Shell_NotifyIconW(NIM_ADD, &data);
                let _ = Shell_NotifyIconW(NIM_SETVERSION, &data);
            }
            let _ = DestroyIcon(std::mem::replace(&mut self.icon, data.hIcon));
        }
    }

    pub fn hide(&mut self) {
        let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &self.data()) };
    }

    /// Shows a notification.
    pub fn tell(&self, title: &str, text: &str) {
        let mut data = self.data();
        data.uFlags = NIF_INFO;
        copy(&mut data.szInfoTitle, title);
        copy(&mut data.szInfo, text);
        let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
    }
}

fn copy(to: &mut [u16], text: &str) {
    let room = to.len() - 1;
    for (to, unit) in to.iter_mut().zip(text.encode_utf16().take(room)) {
        *to = unit;
    }
}

/// Draws the icon from the Windows icon font, so it always matches the size and colour of the taskbar.
fn draw_icon(paused: bool, dark: bool) -> HICON {
    unsafe {
        let size = GetSystemMetrics(SM_CXSMICON).max(16);
        let header = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            biHeight: -size,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        };
        let info = BITMAPINFO { bmiHeader: header, ..Default::default() };
        let mut bits = std::ptr::null_mut();
        let Ok(bitmap) = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0) else { return HICON::default() };
        let dc = CreateCompatibleDC(None);
        let old = SelectObject(dc, bitmap.into());
        let font = CreateFontW(
            -size, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY, 0, w!("Segoe Fluent Icons"),
        );
        let old_font = SelectObject(dc, font.into());
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, COLORREF(0xFFFFFF));
        let mut r = RECT { left: 0, top: 0, right: size, bottom: size };
        DrawTextW(dc, &mut [0xE77F], &mut r, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOCLIP);
        let _ = GdiFlush();
        let pixels = std::slice::from_raw_parts_mut(bits as *mut u32, (size * size) as usize);
        let tint: u32 = if dark { 255 } else { 0 };
        for (i, p) in pixels.iter_mut().enumerate() {
            // The glyph was drawn white on black, so its brightness is how solid each pixel should be.
            let mut solid = *p & 0xFF;
            if paused {
                let (x, y) = (i as i32 % size * 16 / size, i as i32 / size * 16 / size);
                solid = match (x, y) {
                    (10..=11, 9..=14) | (13..=14, 9..=14) => 255,
                    (9.., 8..) => 0,
                    _ => solid * 45 / 100,
                };
            }
            let shade = tint * solid / 255;
            *p = solid << 24 | shade << 16 | shade << 8 | shade;
        }
        SelectObject(dc, old_font);
        SelectObject(dc, old);
        let mask = CreateBitmap(size, size, 1, 1, None);
        let icon = CreateIconIndirect(&ICONINFO { fIcon: true.into(), hbmMask: mask, hbmColor: bitmap, ..Default::default() });
        for object in [HGDIOBJ::from(font), mask.into(), bitmap.into()] {
            let _ = DeleteObject(object);
        }
        let _ = DeleteDC(dc);
        icon.unwrap_or_default()
    }
}

pub fn menu(hwnd: HWND, x: i32, y: i32, paused: bool, usable: bool) -> Pick {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return Pick::Nothing };
        let add = |pick: Pick, label: PCWSTR, on: bool| {
            let _ = AppendMenuW(menu, if on { MF_STRING } else { MF_GRAYED }, pick as usize, label);
        };
        let line = || {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        };
        add(Pick::Open, w!("Open"), true);
        add(Pick::Pause, if paused { w!("Resume saving") } else { w!("Pause saving") }, true);
        line();
        add(Pick::Clear, w!("Clear everything…"), usable);
        add(Pick::Move, w!("Move history folder…"), usable);
        line();
        add(Pick::Uninstall, w!("Uninstall…"), true);
        add(Pick::Quit, w!("Quit"), true);
        // Without this the menu stays open when the user clicks somewhere else.
        let _ = SetForegroundWindow(hwnd);
        let picked = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, x, y, None, hwnd, None).0 as usize;
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        [Pick::Open, Pick::Pause, Pick::Clear, Pick::Move, Pick::Uninstall, Pick::Quit]
            .into_iter()
            .find(|p| *p as usize == picked)
            .unwrap_or(Pick::Nothing)
    }
}

/// Lets the tray menu follow dark mode. Windows has no official way, only these two unnamed functions
/// that its own apps use. If they ever disappear, the menu is simply light.
pub fn allow_dark_menus() {
    unsafe {
        let Ok(library) = LoadLibraryW(&HSTRING::from("uxtheme.dll")) else { return };
        let number = |n: usize| GetProcAddress(library, PCSTR(n as *const u8));
        if let (Some(set_mode), Some(flush)) = (number(135), number(136)) {
            let set_mode: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(set_mode);
            let flush: unsafe extern "system" fn() -> BOOL = std::mem::transmute(flush);
            set_mode(1);
            let _ = flush();
        }
    }
}
