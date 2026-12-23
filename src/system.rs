//! Everything outside the app's own window: settings, starting with Windows, taking over Win+V, uninstalling.

use crate::draw::{Color, Theme, wide};
use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, FILETIME, HWND};
use windows::Win32::Storage::FileSystem::GetDriveTypeW;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use windows::Win32::System::Registry::*;
use windows::Win32::System::RestartManager::*;
use windows::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{MOD_WIN, RegisterHotKey, UnregisterHotKey, VK_V};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, HSTRING, PWSTR, Result, w};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APPS: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\BetterClipboard";
const EXPLORER: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";
const WINDOWS_CLIPBOARD: &str = r"Software\Microsoft\Clipboard";
const NAME: &str = "BetterClipboard";

/// The app's own settings. Debug builds can use another place, so tests never touch the real ones.
fn own() -> String {
    #[cfg(debug_assertions)]
    if let Ok(key) = std::env::var("BC_TEST_KEY") {
        return format!(r"Software\{key}");
    }
    r"Software\BetterClipboard".into()
}

fn read_raw(key: &str, name: &str) -> Option<(REG_VALUE_TYPE, Vec<u8>)> {
    let (key, name) = (wide(key), wide(name));
    let mut kind = REG_VALUE_TYPE::default();
    let mut size = 0;
    unsafe {
        let get = |data: Option<*mut core::ffi::c_void>, kind: &mut REG_VALUE_TYPE, size: &mut u32| {
            RegGetValueW(HKEY_CURRENT_USER, &key, &name, RRF_RT_ANY | RRF_NOEXPAND, Some(kind), data, Some(size))
        };
        if get(None, &mut kind, &mut size) != ERROR_SUCCESS {
            return None;
        }
        let mut data = vec![0; size as usize];
        if get(Some(data.as_mut_ptr().cast()), &mut kind, &mut size) != ERROR_SUCCESS {
            return None;
        }
        data.truncate(size as usize);
        Some((kind, data))
    }
}

fn read_text(key: &str, name: &str) -> Option<String> {
    let (_, data) = read_raw(key, name)?;
    let units: Vec<u16> = data.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
    Some(String::from_utf16_lossy(&units).trim_end_matches('\0').to_string())
}

fn read_number(key: &str, name: &str) -> Option<u32> {
    Some(u32::from_le_bytes(read_raw(key, name)?.1.get(..4)?.try_into().ok()?))
}

fn write_raw(key: &str, name: &str, kind: REG_VALUE_TYPE, data: &[u8]) -> Result<()> {
    unsafe {
        let (start, len) = (Some(data.as_ptr().cast()), data.len() as u32);
        RegSetKeyValueW(HKEY_CURRENT_USER, &wide(key), &wide(name), kind.0, start, len).ok()
    }
}

fn write_text(key: &str, name: &str, value: &str) -> Result<()> {
    let data: Vec<u8> = value.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    write_raw(key, name, REG_SZ, &data)
}

fn write_number(key: &str, name: &str, value: u32) -> Result<()> {
    write_raw(key, name, REG_DWORD, &value.to_le_bytes())
}

fn remove(key: &str, name: &str) {
    let _ = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, &wide(key), &wide(name)) };
}

/// Where the History is. None before the first setup.
pub fn folder() -> Option<PathBuf> {
    read_text(&own(), "Folder").map(PathBuf::from)
}
pub fn set_folder(folder: &Path) -> Result<()> {
    write_text(&own(), "Folder", &folder.to_string_lossy())
}
pub fn flag(name: &str) -> bool {
    read_number(&own(), name) == Some(1)
}
pub fn set_flag(name: &str, on: bool) {
    let _ = write_number(&own(), name, on as u32);
}

pub fn theme() -> Theme {
    let light = read_number(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize", "AppsUseLightTheme");
    Theme::new(light == Some(0), accents())
}

/// The taskbar can be dark while apps are light, so the tray icon asks separately.
pub fn dark_taskbar() -> bool {
    let key = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
    read_number(key, "SystemUsesLightTheme") != Some(1)
}

fn accents() -> (Color, Color) {
    let palette = read_raw(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent", "AccentPalette");
    let palette = palette.map(|(_, data)| data).unwrap_or_default();
    // Eight colours from lightest to darkest. Windows uses the second in dark mode and the fifth in light mode.
    let pick = |i: usize, or: Color| match palette.get(i * 4..i * 4 + 3) {
        Some(c) => u32::from_be_bytes([c[0], c[1], c[2], 0xFF]),
        None => or,
    };
    (pick(1, 0x60CDFFFF), pick(4, 0x005FB8FF))
}

fn local_data() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir)
}

pub fn default_folder() -> PathBuf {
    local_data().join(NAME)
}

fn installed() -> PathBuf {
    local_data().join("Programs").join(NAME).join("BetterClipboard.exe")
}

/// Copies the app to its permanent place and lists it under installed apps.
pub fn install(start_with_windows: bool) -> io::Result<PathBuf> {
    let to = installed();
    let from = std::env::current_exe()?;
    if !from.as_os_str().eq_ignore_ascii_case(&to) {
        std::fs::create_dir_all(to.parent().unwrap_or(&to))?;
        std::fs::copy(&from, &to)?;
    }
    let exe = to.to_string_lossy();
    if start_with_windows {
        write_text(RUN, NAME, &format!("\"{exe}\" --quiet"))?;
    } else {
        remove(RUN, NAME);
    }
    write_text(APPS, "DisplayName", NAME)?;
    write_text(APPS, "DisplayVersion", env!("CARGO_PKG_VERSION"))?;
    write_text(APPS, "DisplayIcon", &exe)?;
    write_text(APPS, "UninstallString", &format!("\"{exe}\" --uninstall"))?;
    write_number(APPS, "EstimatedSize", std::fs::metadata(&to)?.len() as u32 / 1024)?;
    write_number(APPS, "NoModify", 1)?;
    write_number(APPS, "NoRepair", 1)?;
    Ok(to)
}

/// Whether the Windows setting that frees Win+V is in place.
pub fn has_win_v() -> bool {
    read_text(EXPLORER, "DisabledHotkeys").is_some_and(|keys| keys.contains(['v', 'V']))
}

/// Frees Win+V and turns off the built-in history, remembering how both were.
/// It takes effect once the taskbar restarts.
pub fn take_win_v() -> Result<()> {
    if !flag("TookWinV") {
        let before = read_number(WINDOWS_CLIPBOARD, "EnableClipboardHistory").unwrap_or(0);
        write_number(&own(), "WindowsHistoryWas", before)?;
        set_flag("AddedV", !has_win_v());
        set_flag("TookWinV", true);
    }
    if !has_win_v() {
        let keys = read_text(EXPLORER, "DisabledHotkeys").unwrap_or_default();
        write_text(EXPLORER, "DisabledHotkeys", &format!("{keys}V"))?;
    }
    write_number(WINDOWS_CLIPBOARD, "EnableClipboardHistory", 0)
}

/// Undoes `take_win_v`. Returns whether the taskbar needs a restart.
fn give_back_win_v() -> bool {
    if !flag("TookWinV") {
        return false;
    }
    let before = read_number(&own(), "WindowsHistoryWas").unwrap_or(0);
    let _ = write_number(WINDOWS_CLIPBOARD, "EnableClipboardHistory", before);
    let added = flag("AddedV");
    if added {
        // Take out only our own letter. Others may have been added since.
        match read_text(EXPLORER, "DisabledHotkeys").unwrap_or_default().replacen('V', "", 1) {
            keys if keys.is_empty() => remove(EXPLORER, "DisabledHotkeys"),
            keys => drop(write_text(EXPLORER, "DisabledHotkeys", &keys)),
        }
    }
    set_flag("TookWinV", false);
    added
}

/// Whether Win+V can be taken right now.
pub fn win_v_is_free() -> bool {
    unsafe {
        let free = RegisterHotKey(None, 1, MOD_WIN, VK_V.0 as u32).is_ok();
        if free {
            let _ = UnregisterHotKey(None, 1);
        }
        free
    }
}

/// Restarts the taskbar without freezing our own windows. The taskbar talks to them while it closes, and
/// waits up to 30 seconds for an answer.
pub fn restart_taskbar() {
    let work = std::thread::spawn(|| drop(restart_explorer()));
    let mut quit = false;
    while !work.is_finished() {
        unsafe {
            MsgWaitForMultipleObjects(None, false, 50, QS_ALLINPUT);
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                quit |= message.message == WM_QUIT;
                DispatchMessageW(&message);
            }
        }
    }
    if quit {
        unsafe { PostQuitMessage(0) };
    }
}

/// The way Windows updates do it, so open folders come back.
fn restart_explorer() -> Result<()> {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(FindWindowW(w!("Shell_TrayWnd"), None)?, Some(&mut pid));
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)?;
        let mut started = FILETIME::default();
        let mut other = [FILETIME::default(); 3];
        let [a, b, c] = &mut other;
        let times = GetProcessTimes(process, &mut started, a, b, c);
        let _ = CloseHandle(process);
        times?;
        let mut session = 0;
        let mut key = [0u16; CCH_RM_SESSION_KEY as usize + 1];
        RmStartSession(&mut session, None, PWSTR(key.as_mut_ptr())).ok()?;
        let explorer = RM_UNIQUE_PROCESS { dwProcessId: pid, ProcessStartTime: started };
        let mut done = RmRegisterResources(session, None, Some(&[explorer]), None).ok();
        if done.is_ok() {
            done = RmShutdown(session, RmForceShutdown.0 as u32, None).ok();
            // Bring the taskbar back even if closing it reported a problem.
            let back = RmRestart(session, None, None).ok();
            if back.is_err() || FindWindowW(w!("Shell_TrayWnd"), None).is_err() {
                std::thread::sleep(std::time::Duration::from_secs(2));
                if FindWindowW(w!("Shell_TrayWnd"), None).is_err() {
                    let _ = Command::new("explorer.exe").spawn();
                }
            }
        }
        let _ = RmEndSession(session);
        done
    }
}

/// Removes every trace except the History, which the caller handles.
pub fn uninstall() {
    let restart = give_back_win_v();
    remove(RUN, NAME);
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &wide(APPS));
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &wide(&own()));
    }
    if restart {
        restart_taskbar();
    }
    // A running program can't delete itself, so leave a hidden command behind that does it a moment later.
    let exe = installed();
    if exe.exists() && std::env::current_exe().is_ok_and(|e| e == exe) {
        const NO_WINDOW: u32 = 0x0800_0000;
        let folder = exe.parent().unwrap_or(&exe).display().to_string();
        let line = format!("/c ping -n 3 127.0.0.1 >nul & del \"{}\" & rmdir \"{folder}\"", exe.display());
        let _ = Command::new("cmd.exe").raw_arg(line).current_dir(std::env::temp_dir()).creation_flags(NO_WINDOW).spawn();
    } else {
        let _ = std::fs::remove_file(&exe);
        let _ = std::fs::remove_dir(exe.parent().unwrap_or(&exe));
    }
}

/// Asks the user for a folder. The app keeps its files in a folder of its own inside it.
pub fn pick_folder(owner: HWND) -> Option<PathBuf> {
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        dialog.SetOptions(FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
        dialog.SetTitle(w!("Choose where to keep your history")).ok()?;
        dialog.Show(Some(owner)).ok()?;
        let name = dialog.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path = PathBuf::from(name.to_string().ok()?);
        CoTaskMemFree(Some(name.0.cast()));
        let ours = crate::history::History::exists(&path) || path.file_name().is_some_and(|n| n == NAME);
        Some(if ours { path } else { path.join(NAME) })
    }
}

/// Why this folder may be a bad place for everything the user copies.
pub fn folder_risk(folder: &Path) -> Option<&'static str> {
    let path = folder.to_string_lossy().to_lowercase();
    let synced = ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"]
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .any(|root| !root.is_empty() && path.starts_with(&root.to_lowercase()));
    if synced || ["\\onedrive\\", "\\dropbox\\", "\\google drive\\", "\\my drive\\", "\\icloud"].iter().any(|n| path.contains(n)) {
        return Some("This folder syncs to the cloud, so everything you copy would be uploaded. Pick a folder that stays on this PC.");
    }
    let root: PathBuf = folder.components().take(2).collect();
    const REMOVABLE: u32 = 2;
    const REMOTE: u32 = 4;
    match unsafe { GetDriveTypeW(&HSTRING::from(root.as_os_str())) } {
        REMOTE => return Some("This folder is on the network. Others may be able to read it, and saving stops when you're offline."),
        REMOVABLE => return Some("This drive can be unplugged. Nothing is saved while it's gone."),
        _ => {}
    }
    let mine = std::env::var_os("USERPROFILE").is_some_and(|home| path.starts_with(&home.to_string_lossy().to_lowercase()));
    (!mine).then_some("Other people who use this PC may be able to read this folder.")
}

pub fn explain(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::StorageFull => "The disk is full.".into(),
        io::ErrorKind::PermissionDenied => "Windows doesn't allow writing to that folder.".into(),
        io::ErrorKind::AlreadyExists => "That folder already has a history in it.".into(),
        _ if error.raw_os_error() == Some(32) => "Another copy of BetterClipboard is using that folder.".into(),
        _ => match error.raw_os_error() {
            Some(code) => Error::from_hresult(windows::core::HRESULT::from_win32(code as u32)).message(),
            None => error.to_string(),
        },
    }
}
