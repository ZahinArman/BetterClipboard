//! BetterClipboard: a clipboard history for Windows that survives restarts.
//!
//! One hidden window waits for messages from Windows: something was copied, the shortcut was pressed,
//! the tray icon was clicked. Between those the app does nothing at all. There are no timers and no polling.
#![windows_subsystem = "windows"]

mod clipboard;
mod dialog;
mod draw;
mod history;
mod image;
mod panel;
mod search;
#[cfg(debug_assertions)]
mod shots;
mod system;
mod time;
mod tray;

use clipboard::{Copied, Put};
use dialog::{Dialog, Page, Press};
use draw::{Canvas, Pixels, over, wide};
use history::{Format, History, Kind};
use panel::{Do, Panel};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::System::DataExchange::{AddClipboardFormatListener, GetClipboardOwner, GetClipboardSequenceNumber};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{HeapOptimizeResources, HeapSetInformation};
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcess, SetProcessWorkingSetSize};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{AccessibleObjectFromWindow, IAccessible};
use windows::Win32::UI::Controls::{EM_GETSEL, EM_REPLACESEL, EM_SETLIMITTEXT, EM_SETMARGINS, EM_SETSEL, WM_MOUSELEAVE};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Interface, PCWSTR, w};

const MAIN: PCWSTR = w!("BetterClipboardMain");
const PANEL: PCWSTR = w!("BetterClipboardPanel");
const DIALOG: PCWSTR = w!("BetterClipboardDialog");

const WM_TRAY: u32 = WM_APP + 1;
const WM_OPEN: u32 = WM_APP + 2;
const WM_UNINSTALL: u32 = WM_APP + 3;
const WM_CLOSE_PANEL: u32 = WM_APP + 4;
/// Something is waiting in DONE.
const WM_DONE: u32 = WM_APP + 5;

const RETRY: usize = 1;
const LOAD_PICTURE: usize = 2;
const COME_BACK: usize = 3;
const HOTKEY: i32 = 1;

/// Work that other threads finished. The main window picks it up.
static DONE: Mutex<Vec<Done>> = Mutex::new(Vec::new());

enum Done {
    /// A copied picture is ready to be saved, or could not be read. `clears` is how often the History had
    /// been cleared when it was copied.
    Image { saved: Option<image::Saved>, time: i64, clears: u32 },
    /// The full picture for the preview of this window.
    Picture { panel: isize, id: u32, pixels: Pixels },
}

struct PanelWindow {
    hwnd: HWND,
    edit: HWND,
    font: HFONT,
    scale: f32,
    /// Where the user was typing, on screen.
    anchor: RECT,
    work: RECT,
    /// The window to paste into.
    back: HWND,
    /// The picture being loaded for the preview.
    loading: Option<u32>,
    /// A paste is on its way and the panel takes the keyboard back after it, so losing it must not close the panel.
    staying: bool,
    /// Clips pasted while the panel stayed open. They move to the top once it closes, so the rows don't jump around.
    pasted: Vec<u32>,
    panel: Panel,
}

struct App {
    hwnd: HWND,
    history: Option<History>,
    /// Why there is no History, if there isn't.
    trouble: String,
    paused: bool,
    panel: Option<PanelWindow>,
    panel_closed: u64,
    dialog: Option<(HWND, f32, Dialog)>,
    tray: tray::Tray,
    win_v: bool,
    tries: u32,
    /// The last copy that was looked at. Windows often reports the same one more than once.
    copy: u32,
    /// Pictures that still have to be saved.
    pending: u32,
    clears: u32,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    /// Colours for the search box: text, placeholder, background.
    static EDIT: Cell<(COLORREF, COLORREF, COLORREF, HBRUSH)> =
        const { Cell::new((COLORREF(0), COLORREF(0), COLORREF(0), HBRUSH(std::ptr::null_mut()))) };
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
}

/// Runs `work` on the app. Windows can call back into us in the middle of something; those calls get None.
/// Anything that shows a window or waits must therefore happen outside of this.
fn with<R>(work: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|app| app.try_borrow_mut().ok()?.as_mut().map(work))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |name: &str| args.iter().any(|a| a == name);
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        #[cfg(debug_assertions)]
        if has("--shots") {
            return shots::take(&args[1]);
        }
        #[cfg(debug_assertions)]
        if has("--sample") {
            return drop(shots::sample(args[1].as_ref()));
        }
        // After the setup, the copy that ran it gets up to 20 seconds to close.
        let mut waits = if has("--after-setup") { 200 } else { 0 };
        let first = loop {
            let Ok(only_one) = CreateMutexW(None, true, &wide(&format!("BetterClipboard{}", test_suffix()))) else { return };
            if GetLastError() != ERROR_ALREADY_EXISTS {
                break true;
            }
            if waits == 0 {
                break false;
            }
            waits -= 1;
            let _ = CloseHandle(only_one);
            std::thread::sleep(std::time::Duration::from_millis(100));
        };
        if !first {
            if let Ok(other) = FindWindowW(MAIN, None) {
                let message = if has("--uninstall") { WM_UNINSTALL } else { WM_OPEN };
                let _ = AllowSetForegroundWindow(ASFW_ANY);
                let _ = PostMessageW(Some(other), message, WPARAM(0), LPARAM(0));
            }
            return;
        }
        tray::allow_dark_menus();
        register(MAIN, main_proc);
        register(PANEL, panel_proc);
        register(DIALOG, dialog_proc);
        TASKBAR_CREATED.set(RegisterWindowMessageW(w!("TaskbarCreated")));
        let Ok(hwnd) = window(MAIN, w!("BetterClipboard"), WS_POPUP, WINDOW_EX_STYLE(0), RECT::default()) else { return };
        let mut app = App {
            hwnd,
            history: None,
            trouble: String::new(),
            paused: system::flag("Paused"),
            panel: None,
            panel_closed: 0,
            dialog: None,
            tray: tray::Tray::new(hwnd, WM_TRAY),
            win_v: false,
            tries: 0,
            copy: 0,
            pending: 0,
            clears: 0,
        };
        app.load_history();
        app.tray.show(app.paused);
        app.register_hotkey();
        APP.set(Some(app));
        let _ = AddClipboardFormatListener(hwnd);

        if has("--uninstall") {
            show_dialog(Page::Uninstall);
        } else if system::folder().is_none() {
            show_setup();
        } else if has("--after-setup") {
            open_panel();
            if with(|app| system::flag("TookWinV") && !app.win_v) == Some(true) {
                note("Almost done", "Windows is still holding on to Win+V. Sign out and back in once to finish. Until then, Win+Alt+V opens your history.");
            }
        } else if !has("--quiet") {
            open_panel();
        }
        trim();

        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            if !panel_key(&message) {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        // Let go of everything here. Left to the end of the process, Direct2D crashes while cleaning up.
        with(|app| app.tray.hide());
        finish_saving();
        close_dialog();
        drop(APP.take());
    }
}

fn test_suffix() -> String {
    #[cfg(debug_assertions)]
    if let Ok(key) = std::env::var("BC_TEST_KEY") {
        return key;
    }
    String::new()
}

fn register(name: PCWSTR, proc: WNDPROC_FN) {
    unsafe {
        let class = WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: GetModuleHandleW(None).unwrap_or_default().into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: name,
            ..Default::default()
        };
        RegisterClassW(&class);
    }
}

#[allow(non_camel_case_types)]
type WNDPROC_FN = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

fn window(class: PCWSTR, title: PCWSTR, style: WINDOW_STYLE, ex: WINDOW_EX_STYLE, r: RECT) -> windows::core::Result<HWND> {
    unsafe {
        let module = GetModuleHandleW(None)?;
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        CreateWindowExW(ex, class, title, style, r.left, r.top, w, h, None, None, Some(module.into()), None)
    }
}

/// Hands memory that isn't needed right now back to Windows.
fn trim() {
    // First the spare room that Windows keeps in case it is needed again soon.
    let version_and_flags = [1u32, 0];
    let _ = unsafe { HeapSetInformation(None, HeapOptimizeResources, Some(version_and_flags.as_ptr().cast()), 8) };
    let _ = unsafe { SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX) };
}

impl App {
    fn load_history(&mut self) {
        let Some(folder) = system::folder() else { return };
        // Never start an empty History where there should be an old one.
        if !History::exists(&folder) {
            self.trouble = format!("{} isn't there.", folder.display());
            return;
        }
        match History::open(&folder) {
            Ok(history) => {
                self.history = Some(history);
                self.trouble.clear();
            }
            Err(e) => self.trouble = system::explain(&e),
        }
    }

    fn load_history_if_needed(&mut self) {
        if self.history.is_none() {
            self.load_history();
        }
    }

    fn register_hotkey(&mut self) {
        unsafe {
            let _ = UnregisterHotKey(Some(self.hwnd), HOTKEY);
            let v = VK_V.0 as u32;
            let win = MOD_WIN | MOD_NOREPEAT;
            self.win_v = system::flag("TookWinV") && RegisterHotKey(Some(self.hwnd), HOTKEY, win, v).is_ok();
            if !self.win_v {
                if RegisterHotKey(Some(self.hwnd), HOTKEY, win | MOD_ALT, v).is_err() {
                    self.tray.tell("No shortcut is free", "Another app uses Win+Alt+V. Click this icon to open your history.");
                }
            }
        }
    }

    /// The panel's content changed: draw it, and fetch the full picture if the preview needs one.
    fn panel_changed(&mut self) {
        let Some(p) = &self.panel else { return };
        unsafe {
            let _ = InvalidateRect(Some(p.hwnd), None, false);
            if p.panel.wanted_picture(self.history.as_ref()).is_some() {
                SetTimer(Some(p.hwnd), LOAD_PICTURE, 40, None);
            }
        }
    }

    fn save(&mut self, add: impl Fn(&mut History) -> std::io::Result<Option<u32>>) {
        let selected = self.panel.as_ref().and_then(|p| p.panel.selected_id(self.history.as_ref()));
        let Some(history) = &mut self.history else { return };
        let mut result = add(history);
        if result.is_err() {
            // The drive may have been unplugged and be back by now. Start fresh and try once more.
            self.reopen();
            if let Some(history) = &mut self.history {
                result = add(history);
            }
        }
        match result {
            Ok(Some(_)) => {}
            Ok(None) => return self.too_big(),
            Err(e) => self.tray.tell("That copy wasn't saved", &system::explain(&e)),
        }
        if let Some(p) = &mut self.panel {
            p.panel.refresh(self.history.as_ref(), selected);
        }
        self.panel_changed();
    }

    fn too_big(&self) {
        self.tray.tell("That copy wasn't saved", "It's larger than 64 MB.");
    }

    /// After a disk error nothing in memory can be relied on, so read the History again. If that fails,
    /// the panel says why, and every copy tries again.
    fn reopen(&mut self) {
        self.history = None;
        self.load_history();
    }
}

// ---- saving copies

/// Something was copied.
fn capture() {
    let ready = with(|app| {
        if !app.paused {
            app.load_history_if_needed();
        }
        let ours = unsafe { GetClipboardOwner() }.is_ok_and(|owner| owner == app.hwnd);
        let copy = unsafe { GetClipboardSequenceNumber() };
        let seen = copy != 0 && copy == app.copy;
        (!ours && !seen && !app.paused && app.history.is_some()).then_some((app.hwnd, copy))
    });
    let Some(Some((hwnd, copy))) = ready else { return };
    let read = clipboard::read(hwnd);
    if read.is_ok() {
        with(|app| app.copy = copy);
    }
    match read {
        Ok(Copied::Text { kind, text, format, formatting }) => {
            with(|app| app.save(|h| h.add_text(kind, &text, format, &formatting, time::now())));
        }
        Ok(Copied::Image(raw)) => {
            let (main, time) = (hwnd.0 as isize, time::now());
            let clears = with(|app| {
                app.pending += 1;
                app.clears
            });
            std::thread::spawn(move || {
                let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                done(main, Done::Image { saved: image::prepare(raw).ok(), time, clears: clears.unwrap_or(0) });
            });
        }
        Ok(Copied::TooBig) => drop(with(|app| app.too_big())),
        Ok(Copied::Nothing) => {}
        Err(_) => {
            // Another app is still busy with the clipboard. Look again shortly, up to half a second.
            with(|app| {
                app.tries += 1;
                if app.tries <= 10 {
                    unsafe { SetTimer(Some(app.hwnd), RETRY, 50, None) };
                }
            });
        }
    }
}

/// Hands finished work to the main window, from any thread.
fn done(main: isize, what: Done) {
    DONE.lock().unwrap().push(what);
    let _ = unsafe { PostMessageW(Some(HWND(main as _)), WM_DONE, WPARAM(0), LPARAM(0)) };
}

fn pick_up() {
    with(|app| {
        let all = std::mem::take(&mut *DONE.lock().unwrap());
        for what in all {
            match what {
                Done::Image { saved, time, clears } => {
                    app.pending -= 1;
                    match saved {
                        // The user cleared the History in the meantime, and this copy with it.
                        _ if clears != app.clears => {}
                        Some(s) => app.save(|h| h.add_image(&s.png, &s.thumb, s.size, time)),
                        None => app.tray.tell("That copy wasn't saved", "Windows couldn't read the picture."),
                    }
                }
                Done::Picture { panel, id, pixels } => {
                    if let Some(p) = app.panel.as_mut().filter(|p| p.hwnd.0 as isize == panel) {
                        p.loading = None;
                        p.panel.picture_ready(id, &pixels);
                        app.panel_changed();
                    }
                }
            }
        }
    });
    if with(|app| app.panel.is_none()) == Some(true) {
        trim();
    }
}

/// Before the app or Windows stops: save pictures that are still being worked on, and wipe deleted text.
fn finish_saving() {
    for _ in 0..300 {
        pick_up();
        if with(|app| app.pending > 0) != Some(true) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    close_panel();
}

unsafe extern "system" fn main_proc(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match message {
        WM_CLIPBOARDUPDATE => {
            let _ = unsafe { KillTimer(Some(hwnd), RETRY) };
            with(|app| app.tries = 0);
            capture();
        }
        WM_TIMER if wp.0 == RETRY => {
            let _ = unsafe { KillTimer(Some(hwnd), RETRY) };
            capture();
        }
        WM_DONE => pick_up(),
        WM_ENDSESSION if wp.0 != 0 => finish_saving(),
        WM_HOTKEY | WM_OPEN => {
            if with(|app| app.dialog.is_some()) == Some(true) {
                with(|app| app.dialog.as_ref().map(|d| d.0)).flatten().map(|d| unsafe { SetForegroundWindow(d) });
            } else {
                open_panel();
            }
        }
        WM_CLOSE_PANEL if with(|app| app.panel.as_ref().is_some_and(|p| p.staying)) == Some(true) => {}
        WM_CLOSE_PANEL => close_panel(),
        WM_UNINSTALL => show_dialog(Page::Uninstall),
        WM_TRAY => match lp.0 as u32 & 0xFFFF {
            WM_CONTEXTMENU => tray_menu((wp.0 & 0xFFFF) as i16 as i32, (wp.0 >> 16 & 0xFFFF) as i16 as i32),
            // Clicking the icon while the panel is open has just closed it.
            0x400 | 0x401 if with(|app| unsafe { GetTickCount64() } - app.panel_closed > 300) == Some(true) => open_panel(),
            _ => {}
        },
        // Windows also sends this for many things that have nothing to do with colours.
        WM_SETTINGCHANGE if is_colour_change(lp) => drop(with(|app| app.tray.show(app.paused))),
        m if m == TASKBAR_CREATED.get() && m != 0 => drop(with(|app| {
            app.tray.show(app.paused);
            app.register_hotkey();
        })),
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ => return unsafe { DefWindowProcW(hwnd, message, wp, lp) },
    }
    LRESULT(0)
}

fn is_colour_change(lp: LPARAM) -> bool {
    lp.0 != 0 && unsafe { PCWSTR(lp.0 as *const u16).to_string() }.is_ok_and(|s| s == "ImmersiveColorSet")
}

fn tray_menu(x: i32, y: i32) {
    let Some((hwnd, paused, usable)) = with(|app| (app.hwnd, app.paused, app.history.is_some())) else { return };
    match tray::menu(hwnd, x, y, paused, usable) {
        tray::Pick::Open => open_panel(),
        tray::Pick::Pause => pause(!paused),
        tray::Pick::Clear => {
            let count = with(|app| {
                let clips = app.history.as_ref()?.clips();
                let pins = clips.iter().filter(|c| c.pinned).count();
                Some((clips.len() - pins, pins))
            });
            match count.flatten() {
                Some((0, _)) => note("Nothing to clear", "Your history has no clips besides pinned ones."),
                Some((clips, pins)) => show_dialog(Page::Clear { clips, pins }),
                None => {}
            }
        }
        tray::Pick::Move => {
            let Some(folder) = system::pick_folder(hwnd) else { return };
            match system::folder_risk(&folder) {
                Some(risk) => show_dialog(Page::Risky { folder, risk }),
                None => move_history(folder),
            }
        }
        tray::Pick::Uninstall => show_dialog(Page::Uninstall),
        tray::Pick::Quit => quit(),
        tray::Pick::Nothing => {}
    }
}

fn quit() {
    with(|app| app.tray.hide());
    unsafe { PostQuitMessage(0) };
}

fn pause(on: bool) {
    system::set_flag("Paused", on);
    with(|app| {
        app.paused = on;
        app.tray.show(on);
        if let Some(p) = &mut app.panel {
            p.panel.paused = on;
        }
        app.panel_changed();
    });
}

fn move_history(folder: PathBuf) {
    let result = with(|app| {
        let history = app.history.as_mut()?;
        if history.folder() == folder {
            return None;
        }
        let result = history.move_to(&folder, || Ok(system::set_folder(&folder)?));
        if result.is_err() {
            app.reopen();
        }
        Some(result)
    });
    match result.flatten() {
        Some(Ok(_)) => note("History moved", &format!("It's now in {}.", folder.display())),
        Some(Err(e)) => note("Your history wasn't moved", &format!("{} Everything is still where it was.", system::explain(&e))),
        None => {}
    }
}

// ---- the panel

/// The window to paste into. After a click on the tray icon that isn't the one in front, but the one below.
fn paste_target() -> HWND {
    let skip = |hwnd: HWND| unsafe {
        let mut name = [0; 64];
        let len = GetClassNameW(hwnd, &mut name) as usize;
        let name = String::from_utf16_lossy(&name[..len]);
        name == "BetterClipboardMain" || name.contains("TrayWnd") || name.contains("Overflow")
    };
    unsafe {
        let front = GetForegroundWindow();
        if !skip(front) {
            return front;
        }
        let mut next = front;
        while let Ok(hwnd) = GetWindow(next, GW_HWNDNEXT) {
            let mut hidden = 0u32;
            let _ = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&mut hidden as *mut u32).cast(), 4);
            let style = WINDOW_EX_STYLE(GetWindowLongW(hwnd, GWL_EXSTYLE) as u32);
            let real = IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() && hidden == 0;
            if real && !style.contains(WS_EX_TOOLWINDOW) && !style.contains(WS_EX_NOACTIVATE) && !skip(hwnd) {
                return hwnd;
            }
            next = hwnd;
        }
        front
    }
}

/// Where the user is typing. Falls back to the mouse when the app won't say.
fn typing_spot(front: HWND) -> RECT {
    unsafe {
        let mut info = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        let thread = GetWindowThreadProcessId(front, None);
        if GetGUIThreadInfo(thread, &mut info).is_ok() && !IsHungAppWindow(front).as_bool() {
            let r = info.rcCaret;
            if !info.hwndCaret.is_invalid() && r.bottom > r.top {
                let mut corners = [POINT { x: r.left, y: r.top }, POINT { x: r.right, y: r.bottom }];
                MapWindowPoints(Some(info.hwndCaret), None, &mut corners);
                return RECT { left: corners[0].x, top: corners[0].y, right: corners[1].x, bottom: corners[1].y };
            }
            // Browsers and many newer apps only tell accessibility tools.
            let mut raw = std::ptr::null_mut();
            let focus = if info.hwndFocus.is_invalid() { front } else { info.hwndFocus };
            if AccessibleObjectFromWindow(focus, OBJID_CARET.0 as u32, &IAccessible::IID, &mut raw).is_ok() && !raw.is_null() {
                let caret = IAccessible::from_raw(raw);
                let (mut x, mut y, mut w, mut h) = (0, 0, 0, 0);
                if caret.accLocation(&mut x, &mut y, &mut w, &mut h, &VARIANT::from(0)).is_ok() && h > 0 && (x, y) != (0, 0) {
                    return RECT { left: x, top: y, right: x + w, bottom: y + h };
                }
            }
        }
        let mut mouse = POINT::default();
        let _ = GetCursorPos(&mut mouse);
        RECT { left: mouse.x, top: mouse.y, right: mouse.x, bottom: mouse.y }
    }
}

/// Below the text cursor if there is room, else above it, and always fully on screen.
fn place(anchor: RECT, work: RECT, w: i32, h: i32, scale: f32) -> RECT {
    let gap = (6.0 * scale) as i32;
    let left = (anchor.left - gap * 2).min(work.right - w - gap).max(work.left + gap);
    let below = anchor.bottom + gap;
    let top = if below + h + gap <= work.bottom { below } else { anchor.top - gap - h };
    let top = top.min(work.bottom - h - gap).max(work.top + gap);
    RECT { left, top, right: left + w, bottom: top + h }
}

fn work_area(near: POINT) -> (RECT, f32) {
    unsafe {
        let monitor = MonitorFromPoint(near, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(monitor, &mut info);
        let (mut dpi, mut same) = (96, 96);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut same);
        (info.rcWork, dpi as f32 / 96.0)
    }
}

/// Rounded corners, and hidden until the first picture is drawn so nothing flashes.
fn dress(hwnd: HWND, dark: bool) {
    unsafe {
        let set = |what, value: i32| {
            let _ = DwmSetWindowAttribute(hwnd, what, (&value as *const i32).cast(), 4);
        };
        set(DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND.0);
        set(DWMWA_USE_IMMERSIVE_DARK_MODE, dark as i32);
        set(DWMWA_CLOAK, 1);
    }
}

fn reveal(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = RedrawWindow(Some(hwnd), None, None, RDW_INVALIDATE | RDW_UPDATENOW);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_CLOAK, (&0i32 as *const i32).cast(), 4);
    }
}

fn open_panel() {
    if with(|app| app.panel.is_some()) != Some(false) {
        return close_panel();
    }
    let made = (|| unsafe {
        let back = paste_target();
        let anchor = typing_spot(back);
        let (work, scale) = work_area(POINT { x: anchor.left, y: anchor.top });
        let theme = system::theme();
        let preview = system::flag("Preview");
        let px = |v: f32| (v * scale).round() as i32;
        let wide_enough = if preview { Panel::FULL_WIDTH } else { panel::LIST_W };
        let r = place(anchor, work, px(wide_enough), px(panel::HEIGHT), scale);
        let style = WS_POPUP | WS_CLIPCHILDREN;
        let hwnd = window(PANEL, w!("BetterClipboard"), style, WS_EX_TOOLWINDOW | WS_EX_TOPMOST, r)?;
        dress(hwnd, theme.dark);

        let canvas = Canvas::for_window(hwnd, (px(wide_enough) as u32, px(panel::HEIGHT) as u32), scale, theme)?;
        let base = over(theme.fill, theme.panel);
        let gdi = |c: u32| COLORREF(over(c, base).swap_bytes() & 0xFFFFFF);
        EDIT.set((gdi(theme.text), gdi(theme.faint), gdi(base), CreateSolidBrush(gdi(base))));
        let font = CreateFontW(
            -px(14.0), 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY, 0, w!("Segoe UI Variable Text"),
        );
        let e = draw::rect(panel::SEARCH.x + 32.0, panel::SEARCH.y + 6.0, panel::SEARCH.w - 64.0, 20.0).pixels(scale);
        let style = WS_CHILD | WS_VISIBLE | WINDOW_STYLE(ES_AUTOHSCROLL as u32);
        let edit = CreateWindowExW(
            WINDOW_EX_STYLE(0), w!("EDIT"), None, style, e.left, e.top, e.right - e.left, e.bottom - e.top,
            Some(hwnd), None, None, None,
        )?;
        SendMessageW(edit, WM_SETFONT, Some(WPARAM(font.0 as usize)), None);
        // The font brings its own margins, which would put the cursor inside the grey "Search".
        SendMessageW(edit, EM_SETMARGINS, Some(WPARAM((EC_LEFTMARGIN | EC_RIGHTMARGIN) as usize)), Some(LPARAM(0)));
        // As much as `window_text` reads.
        SendMessageW(edit, EM_SETLIMITTEXT, Some(WPARAM(500)), None);
        let _ = SetWindowSubclass(edit, Some(edit_proc), 1, 0);

        with(|app| {
            app.load_history_if_needed();
            let panel = Panel::new(canvas, app.history.as_ref(), preview, app.paused);
            app.panel = Some(PanelWindow { hwnd, edit, font, scale, anchor, work, back, loading: None, staying: false, pasted: Vec::new(), panel });
            app.panel_changed();
        });
        reveal(hwnd);
        let _ = SetFocus(Some(edit));
        windows::core::Result::Ok(())
    })();
    if let Err(e) = made {
        with(|app| app.tray.tell("The panel couldn't open", &e.message()));
    }
}

fn close_panel() {
    let Some(Some(p)) = with(|app| app.panel.take()) else { return };
    unsafe {
        let _ = DestroyWindow(p.hwnd);
        let _ = DeleteObject(p.font.into());
        let _ = DeleteObject(EDIT.get().3.into());
    }
    let pasted = p.pasted;
    drop(p.panel);
    with(|app| {
        if let Some(history) = &mut app.history {
            for id in pasted {
                if history.position(id).is_some() {
                    let _ = history.touch(id, time::now());
                }
            }
        }
        app.panel_closed = unsafe { GetTickCount64() };
        if let Some(Err(e)) = app.history.as_mut().map(|h| h.tidy()) {
            app.tray.tell("Deleted text is still on the disk", &system::explain(&e));
            app.reopen();
        }
    });
    trim();
}

/// Keys for the list, taken before the search box sees them.
fn panel_key(message: &MSG) -> bool {
    if message.message != WM_KEYDOWN {
        return false;
    }
    let down = |key: VIRTUAL_KEY| unsafe { GetKeyState(key.0 as i32) } < 0;
    let held = message.lParam.0 & 1 << 30 != 0;
    let handled = with(|app| {
        let p = app.panel.as_mut().filter(|p| p.edit == message.hwnd || p.hwnd == message.hwnd)?;
        // Holding Ctrl+D must not delete one Clip after another, nor Shift+Enter paste over and over.
        let once = match VIRTUAL_KEY(message.wParam.0 as u16) {
            VK_D | VK_P => down(VK_CONTROL),
            VK_RETURN => down(VK_SHIFT),
            _ => false,
        };
        if held && once {
            return Some(None);
        }
        let handled = p.panel.key(&mut app.history, VIRTUAL_KEY(message.wParam.0 as u16), down(VK_CONTROL), down(VK_SHIFT));
        app.panel_changed();
        handled
    });
    match handled.flatten() {
        Some(next) => {
            next.map(act);
            true
        }
        None => false,
    }
}

fn act(next: Do) {
    match next {
        Do::Close => close_panel(),
        Do::Paste { id, plain, stay } => paste(id, plain, stay),
        Do::Resume => pause(false),
        Do::Wipe => drop(with(|app| app.panel.as_ref().map(|p| p.edit)).flatten().map(|edit| unsafe {
            let _ = SetWindowTextW(edit, w!(""));
            let _ = SetFocus(Some(edit));
        })),
        Do::Problem => drop(with(|app| {
            app.tray.tell("That didn't work", "Your history couldn't be changed. The disk may be full or gone.");
            app.reopen();
            if let Some(p) = &mut app.panel {
                p.panel.refresh(app.history.as_ref(), None);
            }
            app.panel_changed();
        })),
        Do::Resize => {
            with(|app| {
                let Some(p) = &app.panel else { return };
                system::set_flag("Preview", p.panel.preview);
                let px = |v: f32| (v * p.scale).round() as i32;
                let (w, h) = (px(p.panel.width()), px(panel::HEIGHT));
                let r = place(p.anchor, p.work, w, h, p.scale);
                unsafe {
                    let _ = SetWindowPos(p.hwnd, None, r.left, r.top, w, h, SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOCOPYBITS);
                }
                p.panel.canvas.resize((w as u32, h as u32));
                app.panel_changed();
            });
        }
        Do::ChooseFolder => {
            let Some(hwnd) = with(|app| app.hwnd) else { return };
            close_panel();
            let Some(folder) = system::pick_folder(hwnd) else { return };
            match History::open(&folder) {
                Ok(history) => {
                    let _ = system::set_folder(&folder);
                    with(|app| {
                        app.history = Some(history);
                        app.trouble.clear();
                    });
                    match system::folder_risk(&folder) {
                        Some(risk) => note("Your history is kept there now", risk),
                        None => open_panel(),
                    }
                }
                Err(e) => note("That folder can't be used", &system::explain(&e)),
            }
        }
    }
}

fn paste(id: u32, plain: bool, stay: bool) {
    let put = with(|app| {
        let history = app.history.as_mut()?;
        let clip = history.clips()[history.position(id)?].clone();
        let result = match clip.kind {
            Kind::Image => match std::fs::read(history.image_path(id)) {
                Ok(png) => clipboard::write(app.hwnd, Put::Image { png: &png }).map_err(|e| e.message()),
                Err(_) => Err("This picture's file is gone.".into()),
            },
            _ => match (history.full_text(&clip), if plain { Ok(Vec::new()) } else { history.formatting(&clip) }) {
                (Ok(text), Ok(formatting)) => {
                    let format = if plain { Format::Plain } else { clip.format };
                    let what = match clip.kind {
                        Kind::Files if !plain => Put::Files { paths: &text },
                        _ => Put::Text { text: &text, format, formatting: &formatting },
                    };
                    clipboard::write(app.hwnd, what).map_err(|e| e.message())
                }
                (Err(e), _) | (_, Err(e)) => Err(system::explain(&e)),
            },
        };
        match result {
            Ok(()) => Some(true),
            Err(e) => {
                app.tray.tell("That clip couldn't be pasted", &e);
                Some(false)
            }
        }
    });
    let back = with(|app| app.panel.as_ref().map(|p| p.back)).flatten();
    if put.flatten() == Some(true)
        && let Some(back) = back
    {
        with(|app| app.panel.as_mut().map(|p| p.staying = stay));
        unsafe {
            // Only while the panel is still in front may we choose which window comes next.
            let _ = SetForegroundWindow(back);
            if GetForegroundWindow() == back {
                press_ctrl_v(stay);
                if stay {
                    with(|app| {
                        let Some(p) = &mut app.panel else { return };
                        p.pasted.push(id);
                        // The other app needs a moment to receive the keys before they would come here instead.
                        SetTimer(Some(p.hwnd), COME_BACK, 120, None);
                    });
                    return;
                }
            }
        }
        // Everything that has to wait for the disk comes after the paste.
        with(|app| app.history.as_mut().map(|h| h.touch(id, time::now())));
        close_panel();
    } else {
        close_panel();
    }
}

/// Gives the panel the keyboard again after a paste that keeps it open.
fn come_back() {
    let Some(Some((hwnd, edit, back))) = with(|app| {
        let p = app.panel.as_mut()?;
        Some((p.hwnd, p.edit, p.back))
    }) else {
        return;
    };
    let returned = unsafe {
        // If the user went to another window in the meantime, leave them there.
        GetForegroundWindow() == back && {
            // Windows only lets the app that made the last input come to the front. This one does nothing else.
            SendInput(&[INPUT { r#type: INPUT_MOUSE, ..Default::default() }], size_of::<INPUT>() as i32);
            let _ = SetForegroundWindow(hwnd);
            GetForegroundWindow() == hwnd
        }
    };
    if !returned {
        return close_panel();
    }
    let _ = unsafe { SetFocus(Some(edit)) };
    with(|app| app.panel.as_mut().map(|p| p.staying = false));
}

/// `keep_shift` leaves Shift as the user holds it, so that the next Enter still counts as Shift+Enter.
fn press_ctrl_v(keep_shift: bool) {
    let key = |key: VIRTUAL_KEY, up: bool| {
        let mut flags = if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) };
        if matches!(key, VK_RMENU | VK_LWIN | VK_RWIN) {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        let scan = unsafe { MapVirtualKeyW(key.0 as u32, MAPVK_VK_TO_VSC) } as u16;
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: key, wScan: scan, dwFlags: flags, ..Default::default() } },
        }
    };
    // Shift is still down after Shift+Enter, and would turn this into another shortcut.
    let held = [VK_LSHIFT, VK_RSHIFT, VK_LMENU, VK_RMENU, VK_LWIN, VK_RWIN];
    let held: Vec<_> = held.into_iter().filter(|k| unsafe { GetAsyncKeyState(k.0 as i32) } < 0).collect();
    let mut keys: Vec<INPUT> = held.iter().map(|k| key(*k, true)).collect();
    keys.extend([key(VK_CONTROL, false), key(VK_V, false), key(VK_V, true), key(VK_CONTROL, true)]);
    if keep_shift {
        keys.extend(held.iter().filter(|k| matches!(**k, VK_LSHIFT | VK_RSHIFT)).map(|k| key(*k, false)));
    }
    unsafe { SendInput(&keys, size_of::<INPUT>() as i32) };
}

unsafe extern "system" fn panel_proc(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let point = || ((lp.0 & 0xFFFF) as i16 as f32, (lp.0 >> 16 & 0xFFFF) as i16 as f32);
    unsafe {
        match message {
            WM_PAINT => {
                with(|app| {
                    if let Some(p) = &mut app.panel {
                        p.panel.paint(app.history.as_ref(), &app.trouble);
                    }
                });
                let _ = ValidateRect(Some(hwnd), None);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_CTLCOLOREDIT => {
                let (text, _, back, brush) = EDIT.get();
                let dc = HDC(wp.0 as _);
                SetTextColor(dc, text);
                SetBkColor(dc, back);
                return LRESULT(brush.0 as isize);
            }
            WM_COMMAND if (wp.0 >> 16) as u32 == EN_CHANGE => {
                let typed = window_text(HWND(lp.0 as _));
                with(|app| {
                    if let Some(p) = &mut app.panel {
                        p.panel.search(app.history.as_ref(), typed);
                    }
                    app.panel_changed();
                });
            }
            WM_MOUSEMOVE => {
                let mut track = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut track);
                with(|app| {
                    let Some(p) = &mut app.panel else { return };
                    let (x, y) = point();
                    if p.panel.mouse_move(x / p.scale, y / p.scale) {
                        app.panel_changed();
                    }
                });
            }
            WM_MOUSELEAVE => drop(with(|app| {
                if let Some(p) = &mut app.panel {
                    p.panel.mouse_leave();
                }
                app.panel_changed();
            })),
            WM_LBUTTONDOWN => {
                let (x, y) = point();
                let drag = with(|app| app.panel.as_mut().is_some_and(|p| p.panel.mouse_down(x / p.scale, y / p.scale)));
                if drag == Some(true) {
                    SetCapture(hwnd);
                    with(App::panel_changed);
                }
            }
            WM_LBUTTONUP => {
                let _ = ReleaseCapture();
                let (x, y) = point();
                let next = with(|app| {
                    let p = app.panel.as_mut()?;
                    let next = p.panel.mouse_up(&mut app.history, x / p.scale, y / p.scale, wp.0 & 4 != 0);
                    app.panel_changed();
                    next
                });
                next.flatten().map(act);
            }
            WM_MOUSEWHEEL => {
                let mut at = [POINT { x: point().0 as i32, y: point().1 as i32 }];
                MapWindowPoints(None, Some(hwnd), &mut at);
                let steps = (wp.0 >> 16) as i16 as f32 / WHEEL_DELTA as f32;
                with(|app| {
                    if let Some(p) = &mut app.panel {
                        p.panel.wheel(at[0].x as f32 / p.scale, steps);
                    }
                    app.panel_changed();
                });
            }
            WM_TIMER if wp.0 == LOAD_PICTURE => {
                let _ = KillTimer(Some(hwnd), LOAD_PICTURE);
                let wanted = with(|app| {
                    let main = app.hwnd.0 as isize;
                    let p = app.panel.as_mut()?;
                    let id = p.panel.wanted_picture(app.history.as_ref())?;
                    if p.loading.replace(id) == Some(id) {
                        return None;
                    }
                    let (w, h) = Panel::picture_space();
                    let fit = ((w * p.scale) as u32, (h * p.scale) as u32);
                    Some((id, app.history.as_ref()?.image_path(id), fit, main))
                });
                if let Some(Some((id, path, fit, main))) = wanted {
                    let panel = hwnd.0 as isize;
                    std::thread::spawn(move || {
                        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                        if let Ok(pixels) = image::load(&path, fit) {
                            done(main, Done::Picture { panel, id, pixels });
                        }
                    });
                }
            }
            WM_TIMER if wp.0 == COME_BACK => {
                let _ = KillTimer(Some(hwnd), COME_BACK);
                come_back();
            }
            WM_ACTIVATE if wp.0 & 0xFFFF == 0 => {
                if let Ok(main) = FindWindowW(MAIN, None) {
                    let _ = PostMessageW(Some(main), WM_CLOSE_PANEL, WPARAM(0), LPARAM(0));
                }
            }
            _ => return DefWindowProcW(hwnd, message, wp, lp),
        }
    }
    LRESULT(0)
}

fn window_text(hwnd: HWND) -> String {
    let mut text = [0; 512];
    let len = unsafe { GetWindowTextW(hwnd, &mut text) };
    String::from_utf16_lossy(&text[..len as usize])
}

/// The search box is a standard Windows one, so typing in any language works. This adds the
/// grey "Search" when it's empty, and Ctrl+Backspace, which Windows leaves out.
unsafe extern "system" fn edit_proc(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    unsafe {
        // Ctrl+A
        if message == WM_CHAR && wp.0 == 1 {
            return SendMessageW(hwnd, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
        }
        if message == WM_CHAR && wp.0 == 0x7F {
            let (mut start, mut end) = (0u32, 0u32);
            SendMessageW(hwnd, EM_GETSEL, Some(WPARAM(&mut start as *mut u32 as usize)), Some(LPARAM(&mut end as *mut u32 as isize)));
            if start == end {
                let text: Vec<u16> = window_text(hwnd).encode_utf16().take(end as usize).collect();
                let space = |u: &u16| *u == b' ' as u16;
                let word = text.iter().rposition(|u| !space(u)).map_or(0, |i| i + 1);
                start = text[..word].iter().rposition(space).map_or(0, |i| i + 1) as u32;
                SendMessageW(hwnd, EM_SETSEL, Some(WPARAM(start as usize)), Some(LPARAM(end as isize)));
            }
            SendMessageW(hwnd, EM_REPLACESEL, Some(WPARAM(1)), Some(LPARAM(w!("").0 as isize)));
            return LRESULT(0);
        }
        let result = DefSubclassProc(hwnd, message, wp, lp);
        if message == WM_PAINT && GetWindowTextLengthW(hwnd) == 0 {
            let dc = GetDC(Some(hwnd));
            let old = SelectObject(dc, HGDIOBJ(SendMessageW(hwnd, WM_GETFONT, None, None).0 as _));
            SetTextColor(dc, EDIT.get().1);
            SetBkMode(dc, TRANSPARENT);
            let _ = TextOutW(dc, 0, 0, &"Search".encode_utf16().collect::<Vec<_>>());
            SelectObject(dc, old);
            ReleaseDC(Some(hwnd), dc);
        }
        result
    }
}

// ---- first launch and questions

fn note(title: &str, body: &str) {
    show_dialog(Page::Note { title: title.into(), body: body.into() });
}

fn show_setup() {
    show_dialog(Page::Setup {
        win_v: true,
        startup: true,
        folder: system::default_folder(),
        risk: None,
        problem: String::new(),
        busy: false,
    });
}

fn show_dialog(page: Page) {
    close_panel();
    close_dialog();
    let mut mouse = POINT::default();
    let _ = unsafe { GetCursorPos(&mut mouse) };
    let (work, scale) = work_area(mouse);
    let theme = system::theme();
    let start = RECT { left: work.left, top: work.top, right: work.left + 100, bottom: work.top + 100 };
    let title = wide(&page.title());
    let Ok(hwnd) = window(DIALOG, PCWSTR(title.as_ptr()), WS_POPUP | WS_SYSMENU, WS_EX_APPWINDOW, start) else { return };
    dress(hwnd, theme.dark);
    let Ok(canvas) = Canvas::for_window(hwnd, (100, 100), scale, theme) else { return };
    with(|app| {
        app.dialog = Some((hwnd, scale, Dialog::new(canvas, page)));
    });
    fit_dialog(Some(work));
    reveal(hwnd);
}

/// Makes the window as tall as its content. `center` places it in the middle of that area.
fn fit_dialog(center: Option<RECT>) {
    with(|app| {
        let Some((hwnd, scale, dialog)) = &mut app.dialog else { return };
        let px = |v: f32| (v * *scale).round() as i32;
        let (w, h) = (px(dialog.page.width()), px(dialog.paint()));
        dialog.canvas.resize((w as u32, h as u32));
        unsafe {
            let (x, y, keep) = match center {
                Some(a) => ((a.left + a.right - w) / 2, (a.top + a.bottom - h) / 2, SET_WINDOW_POS_FLAGS(0)),
                None => (0, 0, SWP_NOMOVE),
            };
            let _ = SetWindowPos(*hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE | keep);
            let _ = InvalidateRect(Some(*hwnd), None, false);
        }
    });
}

fn close_dialog() {
    if let Some(Some((hwnd, _, dialog))) = with(|app| app.dialog.take()) {
        let _ = unsafe { DestroyWindow(hwnd) };
        drop(dialog);
        trim();
    }
}

fn press(what: Press) {
    let Some(Some((hwnd, page))) = with(|app| app.dialog.as_ref().map(|d| (d.0, d.2.page.clone()))) else { return };
    match what {
        Press::WinV | Press::Startup => {
            with(|app| {
                if let Some((_, _, Dialog { page: Page::Setup { win_v, startup, .. }, .. })) = &mut app.dialog {
                    let which = if what == Press::WinV { win_v } else { startup };
                    *which = !*which;
                }
            });
            fit_dialog(None);
        }
        Press::Folder => {
            let Some(picked) = system::pick_folder(hwnd) else { return };
            with(|app| {
                if let Some((_, _, Dialog { page: Page::Setup { folder, risk, problem, .. }, .. })) = &mut app.dialog {
                    *risk = system::folder_risk(&picked);
                    *folder = picked;
                    problem.clear();
                }
            });
            fit_dialog(None);
        }
        Press::Finish => {
            let Page::Setup { win_v, startup, folder, busy: false, .. } = page else { return };
            let say = |text: String, working: bool| {
                with(|app| {
                    if let Some((_, _, Dialog { page: Page::Setup { problem, busy, .. }, .. })) = &mut app.dialog {
                        *problem = text;
                        *busy = working;
                    }
                });
                fit_dialog(None);
                let _ = unsafe { RedrawWindow(Some(hwnd), None, None, RDW_INVALIDATE | RDW_UPDATENOW) };
            };
            say(String::new(), true);
            match finish_setup(win_v, startup, folder) {
                Ok(()) => quit(),
                Err(e) => say(system::explain(&e), false),
            }
        }
        Press::Clear => {
            close_dialog();
            let result = with(|app| {
                app.clears += 1;
                let result = app.history.as_mut().map(|h| h.clear());
                if matches!(result, Some(Err(_))) {
                    app.reopen();
                }
                result
            });
            if let Some(Some(Err(e))) = result {
                note("Your history wasn't cleared", &system::explain(&e));
            }
        }
        Press::Move => {
            close_dialog();
            if let Page::Risky { folder, .. } = page {
                move_history(folder);
            }
        }
        Press::UninstallKeep | Press::UninstallAll => {
            close_dialog();
            let gone = with(|app| {
                app.load_history_if_needed();
                (system::folder().is_some() && app.history.is_none()).then(|| app.trouble.clone())
            });
            if let (Press::UninstallAll, Some(Some(why))) = (what, gone) {
                let body = format!("{why} So it can't be deleted. Nothing was uninstalled.");
                return note("Your history can't be opened", &body);
            }
            let history = with(|app| app.history.take()).flatten();
            if let (Press::UninstallAll, Some(history)) = (what, history) {
                history.destroy();
            }
            with(|app| app.tray.hide());
            system::uninstall();
            quit();
        }
        Press::Close => {
            if matches!(page, Page::Setup { busy: true, .. }) {
                return;
            }
            close_dialog();
            // Closing the first-launch window means not now. There is nothing to run without a folder.
            if system::folder().is_none() {
                quit();
            }
        }
    }
}

/// Sets everything up, then hands over to the copy of the app in its permanent place.
fn finish_setup(win_v: bool, startup: bool, folder: PathBuf) -> std::io::Result<()> {
    drop(History::open(&folder)?);
    let exe = system::install(startup)?;
    if win_v {
        system::take_win_v()?;
    }
    // From here on the app counts as set up.
    system::set_folder(&folder)?;
    if win_v && !system::win_v_is_free() {
        // If this fails, signing out does the same. The app says so when it opens.
        system::restart_taskbar();
    }
    // The new copy waits for this one to close.
    Command::new(exe).arg("--after-setup").spawn()?;
    Ok(())
}

unsafe extern "system" fn dialog_proc(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let spot = |scale: f32| {
        let v = lp.0;
        ((v & 0xFFFF) as i16 as f32 / scale, (v >> 16 & 0xFFFF) as i16 as f32 / scale)
    };
    unsafe {
        match message {
            WM_PAINT => {
                with(|app| app.dialog.as_mut().map(|(_, _, d)| d.paint()));
                let _ = ValidateRect(Some(hwnd), None);
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_MOUSEMOVE => {
                let changed = with(|app| {
                    app.dialog.as_mut().is_some_and(|(_, scale, d)| {
                        let (x, y) = spot(*scale);
                        d.mouse_move(x, y)
                    })
                });
                if changed == Some(true) {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            WM_LBUTTONDOWN => drop(with(|app| {
                let (_, scale, d) = app.dialog.as_mut()?;
                let (x, y) = spot(*scale);
                d.held = d.press_at(x, y);
                Some(())
            })),
            WM_LBUTTONUP => {
                let pressed = with(|app| {
                    let (_, scale, d) = app.dialog.as_mut()?;
                    let (x, y) = spot(*scale);
                    let held = d.held.take();
                    d.press_at(x, y).filter(|p| Some(*p) == held)
                });
                pressed.flatten().map(press);
            }
            WM_KEYDOWN => {
                let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
                let pressed = with(|app| app.dialog.as_mut()?.2.key(VIRTUAL_KEY(wp.0 as u16), shift));
                let _ = InvalidateRect(Some(hwnd), None, false);
                pressed.flatten().map(press);
            }
            WM_NCHITTEST => {
                // The window has no title bar, so any empty part of it can be dragged.
                let mut at = [POINT { x: (lp.0 & 0xFFFF) as i16 as i32, y: (lp.0 >> 16 & 0xFFFF) as i16 as i32 }];
                MapWindowPoints(None, Some(hwnd), &mut at);
                let on = with(|app| {
                    let (_, scale, d) = app.dialog.as_ref()?;
                    d.press_at(at[0].x as f32 / scale, at[0].y as f32 / scale)
                });
                return LRESULT(if on.flatten().is_some() { HTCLIENT } else { HTCAPTION } as isize);
            }
            WM_CLOSE => press(Press::Close),
            _ => return DefWindowProcW(hwnd, message, wp, lp),
        }
    }
    LRESULT(0)
}
