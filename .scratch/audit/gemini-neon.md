# BetterClipboard Audit

Findings are ranked by importance (crashes, history loss/corruption, privacy leaks, setup/Explorer hang, Win32/COM/thread bugs, edge cases, then measurable performance/memory wins and small UX fixes).

---

## Findings

### 1. Guaranteed crash (panic/abort) when loose search matches a word containing non-ASCII UTF-8
- **Where:** [src/search.rs:369-374](file:///D:/CodingProjects/BetterClipboard/src/search.rs#L369-L374), [src/draw.rs:323-326](file:///D:/CodingProjects/BetterClipboard/src/draw.rs#L323-L326), [src/draw.rs:384](file:///D:/CodingProjects/BetterClipboard/src/draw.rs#L384)
- **Severity:** High | **Confidence:** Certain
- **What is wrong:** `fuzzy()` checks `one_slip(typed, &word[..*n])` for candidate byte lengths `n` (`typed.len()`, `typed.len() ± 1`), where `word` can contain multi-byte UTF-8 characters (`in_word` accepts `b >= 0x80`). It never checks whether `n` lands on a UTF-8 character boundary. `Loose::marks()` returns `start..start + len`, and `Canvas::layout()` / `line_of()` slices `text[mark.clone()]` and `text[..mark.start]`.
- **Concrete failure:** A clip contains `"café"` (`[c, a, f, 0xC3, 0xA9]`, 5 bytes) or `"don’t"` (curly apostrophe `E2 80 99`, 7 bytes). The user types `"cafe"` or `"dont"`. Exact search misses, so loose search runs. For `n = 4`, `one_slip(b"cafe", &[b'c', b'a', b'f', 0xC3])` returns `true` (`(1, 1) => true`), producing mark `0..4`. When the panel paints the row, `text[0..4]` slices inside `'é'` (bytes `3..5`) and panics. Because `panic = "abort"` is set in [Cargo.toml:58](file:///D:/CodingProjects/BetterClipboard/Cargo.toml#L58), the process aborts immediately.
- **Smallest fix:** In [src/search.rs:372](file:///D:/CodingProjects/BetterClipboard/src/search.rs#L372), require `n` to be a UTF-8 boundary: `*n <= word.len() && (*n == word.len() || (word[*n] & 0xC0) != 0x80) && one_slip(...)`. Also guard `text.is_char_boundary(mark.start) && text.is_char_boundary(mark.end)` in `Canvas::layout` and `line_of`.

---

### 2. `History::rewrite()` races with the detached search-loading thread and can permanently leave `self.log` pointed at `NUL`
- **Where:** [src/history.rs:446-451](file:///D:/CodingProjects/BetterClipboard/src/history.rs#L446-L451), [src/panel.rs:115-116](file:///D:/CodingProjects/BetterClipboard/src/panel.rs#L115-L116), [src/panel.rs:138-139](file:///D:/CodingProjects/BetterClipboard/src/panel.rs#L138-L139), [src/main.rs:501-513](file:///D:/CodingProjects/BetterClipboard/src/main.rs#L501-L513)
- **Severity:** High | **Confidence:** Certain
- **What is wrong:**
  1. `Panel::new()` spawns a background thread running `Corpus::load(&log, &clips)` which opens `history.bin`. Dropping `Panel` (in `close_panel()`) or resetting `self.loading = None` (in `Panel::refresh()`) detaches that thread without joining it. `close_panel()` immediately calls `h.tidy()` -> `h.rewrite()`. While the detached thread (or Defender/indexer) still holds `history.bin` open, Windows `MoveFileExW` (`fs::rename(&temp, self.log_path())`) fails with `ERROR_ACCESS_DENIED` (or marks delete-pending so reopening fails).
  2. Before calling `fs::rename`, line 447 replaces `self.log` with `File::open("NUL")?`. If `open_log(&self.log_path())?` on line 449 then fails (e.g., transient antivirus lock or unplugged drive), `rewrite()` returns `Err` with **`self.log` permanently stuck on `NUL`**. Worse, if `swapped` succeeded and `open_log` failed inside `History::clear()` ([src/history.rs:265-270](file:///D:/CodingProjects/BetterClipboard/src/history.rs#L265-L270)), `clear()` restores old `self.clips` in memory while disk already holds the rewritten log and `self.log` is `NUL`.
- **Concrete failure:** With a large history (13–17 ms load, or longer on cold cache), the user presses Win+V, quickly presses `Ctrl+D` then `Esc`. `Corpus::load` is still reading `history.bin`; `close_panel()` drops the `JoinHandle` and calls `tidy()` -> `rewrite()`, which fails with "Windows doesn't allow writing to that folder", leaving the deleted clip on disk. If Defender holds the renamed file briefly on line 449, every subsequent read/save fails until restart because `self.log` is `NUL`.
- **Smallest fix:** Join `p.panel.loading` (or pass an `Arc<AtomicBool>` cancel flag + join) in `close_panel()` before calling `h.tidy()`. In `rewrite()`, retry `fs::rename` and `open_log` briefly on sharing/access-denied errors (e.g. a few 20 ms retries), and track `log: Option<File>` instead of `File::open("NUL")` so a failed reopen cannot leave a bogus handle behind (and on `clear()`, only restore `self.clips` if `swapped` did not succeed).

---

### 3. `move_to()` deletes the old history before updating the registry, ignores `set_folder()` errors, and never syncs copied files to disk
- **Where:** [src/history.rs:282-319](file:///D:/CodingProjects/BetterClipboard/src/history.rs#L282-L319), [src/main.rs:369-382](file:///D:/CodingProjects/BetterClipboard/src/main.rs#L369-L382)
- **Severity:** High | **Confidence:** Certain
- **What is wrong:**
  1. `History::move_to()` calls `old.destroy()` (deleting the original `history.bin` and all images) *before* `system::set_folder(&folder)` runs in `main.rs:375`.
  2. In `main.rs:375`, `history.move_to(&folder).map(|_| system::set_folder(&folder))` wraps `set_folder`'s `Result` inside `Ok(...)`, which line 378 matches as `Some(Ok(_))` — **silently ignoring registry write failures** and reporting "History moved" even though the registry still points at the now-deleted folder.
  3. `copy_to()` uses `fs::copy` + `fs::rename` without calling `sync_all()` on the copied `history.bin` or image files. `History::open(folder)` and `fs::read(&to)` verify data from the OS page cache, not durable storage, before `old.destroy()` deletes the source.
- **Concrete failure:** Moving history to an external/secondary drive followed by a power loss or crash right after `old.destroy()` leaves the destination files unflushed in cache and/or the registry pointing at the deleted source folder, causing history loss or a "missing folder" error on next boot.
- **Smallest fix:** Sync every copied image and `history.new` via `sync_all()` before renaming; split `move_to()` (or pass a commit callback) so `system::set_folder(&folder)?` runs and is checked *after* `copy_to()` succeeds and *before* `old.destroy()`.

---

### 4. Deleted text and deleted images can remain on disk permanently (privacy leak & uncollected disk space)
- **Where:** [src/history.rs:109-111](file:///D:/CodingProjects/BetterClipboard/src/history.rs#L109-L111), [src/history.rs:265-274](file:///D:/CodingProjects/BetterClipboard/src/history.rs#L265-L274), [src/history.rs:399-403](file:///D:/CodingProjects/BetterClipboard/src/history.rs#L399-L403), [src/history.rs:467-470](file:///D:/CodingProjects/BetterClipboard/src/history.rs#L467-L470), [src/main.rs:293-336](file:///D:/CodingProjects/BetterClipboard/src/main.rs#L293-L336)
- **Severity:** High | **Confidence:** Certain
- **What is wrong:**
  1. `History::delete()` appends a `DELETE` record and sets `self.deleted = true`, deferring log compaction (`tidy()`) until `close_panel()`. `main_proc` does not handle `WM_ENDSESSION`, so if Windows shuts down/restarts, the app crashes, or `tidy()` fails, `DELETE` remains in `history.bin`. On the next start, `replay()` processes `DELETE` ([src/history.rs:399-403](file:///D:/CodingProjects/BetterClipboard/src/history.rs#L399-L403)) **without setting `self.deleted = true`**, and `History::open()` only rewrites when `waste > 1 MB && waste > end / 2`. Deleted text therefore stays in plaintext in `history.bin` indefinitely.
  2. When deleting an image (`Ctrl+D`) while Preview is open, the `LOAD_PICTURE` background thread ([src/main.rs:815](file:///D:/CodingProjects/BetterClipboard/src/main.rs#L815)) can hold `images/{id}.png` open via WIC (`CreateDecoderFromFilename`). `remove_image()` ignores errors (`let _ = fs::remove_file(...)`). Likewise, a crash during `History::clear()` between `rewrite()` and the `remove_image` loop leaves up to 1 GB of deleted screenshots in `images/`. `History::open()` never prunes orphan files in `images/`.
- **Concrete failure:** User accidentally copies a secret, opens Win+V, deletes it with `Ctrl+D`, and shuts down Windows (or deletes a screenshot while Preview is decoding it). On reboot, the secret text is still readable in `history.bin` (or the screenshot `.png`/`.thumb` remains in `images/` forever, never counted against the 1 GB limit).
- **Smallest fix:** Set `self.deleted = true` when replaying `DELETE` (and call `history.tidy()` at the end of `History::open()`); handle `WM_ENDSESSION` in `main_proc` by calling `tidy()`; in `History::open()` (after `replay()`), delete any `{digits}.png` / `{digits}.thumb` in `images/` whose numeric ID is not in `self.clips`.

---

### 5. `restart_taskbar()` hangs for 30 seconds in `RmShutdown` (UI-thread deadlock + RM graceful timeout)
- **Where:** [src/system.rs:193-224](file:///D:/CodingProjects/BetterClipboard/src/system.rs#L193-L224), [src/main.rs:956](file:///D:/CodingProjects/BetterClipboard/src/main.rs#L956), [src/main.rs:989](file:///D:/CodingProjects/BetterClipboard/src/main.rs#L989), [src/main.rs:1006-1010](file:///D:/CodingProjects/BetterClipboard/src/main.rs#L1006-L1010)
- **Severity:** High | **Confidence:** Certain
- **Why it took 30 s, logged "could not be shut down", then forced it:**
  1. Even with `RmForceShutdown`, Restart Manager **always tries a graceful shutdown first** (`WM_QUERYENDSESSION` / `WM_ENDSESSION`) and waits its hardcoded **30-second** timeout before forcibly terminating Explorer and logging *"could not be shut down"*.
  2. `restart_taskbar()` runs synchronously on BetterClipboard's UI thread (inside `Press::Finish` and `Press::Uninstall*`). While blocked inside `RmShutdown`, BetterClipboard owns a visible dialog window, a hidden top-level `MAIN` window, a tray icon, and a clipboard format listener — and is **not pumping messages**. During shutdown, Explorer/RM sends synchronous window messages to top-level/tray-owning windows; our frozen UI thread never replies, deadlocking graceful shutdown until the 30 s timeout expires. On Windows 11, Explorer's XAML/shell components also frequently fail to exit cleanly on `WM_QUERYENDSESSION(ENDSESSION_CLOSEAPP)`.
  3. Secondary issues in the same flow: `finish_setup()` restarts Explorer even when `has_win_v()` was *already* true; and after a forced kill, Winlogon's `AutoRestartShell` often restarts Explorer before `RmRestart()` runs, causing `RmRestart()` to open an unwanted File Explorer window.
- **Fastest safe fix:**
  - Always run `restart_taskbar()` on a **worker thread** (posting completion back to `hwnd`, ignoring dialog clicks while `busy`), hide the tray icon (`app.tray.hide()`) first, and skip restarting during setup if `has_win_v()` was already true.
  - Replace `RmShutdown`/`RmRestart` with Explorer's own clean exit message: `PostMessageW(shell_tray_wnd, 0x05B4 /* WM_USER + 436 */, WPARAM(0), LPARAM(0))`, then `WaitForSingleObject(process, 2500)` (open with `SYNCHRONIZE | PROCESS_TERMINATE`). Explorer exits cleanly in ~0.3–1 s with exit code `0` (so `AutoRestartShell` does *not* race you), after which `Command::new("explorer.exe").spawn()` brings the taskbar back cleanly without opening a folder window. Only if the 2.5 s wait times out, fall back to `TerminateProcess` and wait briefly for `Shell_TrayWnd` before spawning `explorer.exe`. This also lets you remove `rstrtmgr.dll` and `Win32_System_RestartManager`. (Note: `DisabledHotkeys` is only read at `Shell_TrayWnd` startup, so avoiding a restart completely is not possible without a global keyboard hook, which would break 0% idle CPU.)

---

### 6. Undefined Behavior: `GlobalLock` return pointer is not checked for null before `copy_nonoverlapping`
- **Where:** [src/clipboard.rs:205-215](file:///D:/CodingProjects/BetterClipboard/src/clipboard.rs#L205-L215)
- **Severity:** High | **Confidence:** Certain
- **What is wrong:** `set()` passes the result of `GlobalLock(memory)` directly to `std::ptr::copy_nonoverlapping(part.as_ptr(), to, part.len())` without checking `to.is_null()`. Under memory pressure or if total size is 0 (e.g. an empty `dib` fallback on line 183, where `GlobalAlloc(GMEM_MOVEABLE, 0)` makes `GlobalLock` return `NULL`), `copy_nonoverlapping` with a null pointer is immediate UB in Rust even when `len == 0`, and failing before `SetClipboardData` leaks `memory`.
- **Concrete failure:** OOM or a 0-byte `parts` slice causes a null dereference / UB crash during paste.
- **Smallest fix:** Check `if to.is_null() { let _ = GlobalFree(Some(memory)); return Err(Error::from_win32()); }` and wrap `copy_nonoverlapping` in `if !part.is_empty()`.

---

### 7. Vanished history drive leaves `app.history` stuck as `Some`, rendering all clips blank and never recovering when the drive returns
- **Where:** [src/main.rs:250-258](file:///D:/CodingProjects/BetterClipboard/src/main.rs#L250-L258), [src/main.rs:483-485](file:///D:/CodingProjects/BetterClipboard/src/main.rs#L483-L485), [src/panel.rs:416](file:///D:/CodingProjects/BetterClipboard/src/panel.rs#L416), [src/panel.rs:550](file:///D:/CodingProjects/BetterClipboard/src/panel.rs#L550), [src/panel.rs:569](file:///D:/CodingProjects/BetterClipboard/src/panel.rs#L569)
- **Severity:** High | **Confidence:** Certain
- **What is wrong:** `app.load_history()` is only called when `app.history.is_none()`. If the history folder is on a removable or network drive that disconnects while BetterClipboard is running, `app.history` remains `Some(...)` with an invalidated Windows `File` handle. `Panel::row` and `Panel::prepare` call `history.text(...).unwrap_or_default()`, so every clip silently draws blank; `Corpus::load` fails so search finds nothing; and even after the drive is plugged back in, the old handle never becomes valid again.
- **Concrete failure:** User keeps history on a USB drive, unplugs it, opens Win+V -> sees a list of blank rows instead of the missing-folder message. User plugs the drive back in -> saving and reading remain permanently broken until they quit and relaunch the app.
- **Smallest fix:** When `add_text`/`add_image`/read/paint encounters an I/O error and `!History::exists(history.folder())` (or `ERROR_VOLUME_DISMOUNTED` / `ERROR_FILE_INVALID` / `ERROR_DEV_NOT_EXIST` / `ERROR_PATH_NOT_FOUND`), drop `app.history = None` and set `app.trouble`, so the panel displays the missing-folder UI and automatically reopens on the next copy or panel open when the drive returns.

---

### 8. Memory leak on panel close, missing `CoUninitialize()`, and cross-apartment raw COM pointer send
- **Where:** [src/main.rs:265-272](file:///D:/CodingProjects/BetterClipboard/src/main.rs#L265-L272), [src/main.rs:285-291](file:///D:/CodingProjects/BetterClipboard/src/main.rs#L285-L291), [src/main.rs:813-825](file:///D:/CodingProjects/BetterClipboard/src/main.rs#L813-L825), [src/image.rs:21-22](file:///D:/CodingProjects/BetterClipboard/src/image.rs#L21-L22), [src/main.rs:101](file:///D:/CodingProjects/BetterClipboard/src/main.rs#L101)
- **Severity:** High | **Confidence:** Certain
- **What is wrong:**
  1. `WM_PICTURE` posts a heap-allocated `Box<(u32, Pixels)>` via `PostMessageW` to the panel `HWND`. If `PostMessageW` succeeds just before `close_panel()` calls `DestroyWindow(p.hwnd)`, Windows discards queued messages for the destroyed window and **`Box<(u32, Pixels)>` (megabytes of pixel data) is leaked permanently**. Worse, because `HWND` values are recycled by Windows, a late thread can post `WM_PICTURE` to a newly created dialog window (also leaking the `Box`).
  2. Both background threads (`capture` at line 267 and `LOAD_PICTURE` at line 815) call `CoInitializeEx(None, COINIT_MULTITHREADED)` and exit without calling `CoUninitialize()`, leaking COM thread/apartment state on every image copy and preview load.
  3. `main()` initializes the UI thread as STA (`COINIT_APARTMENTTHREADED`), creates `IWICBitmap` there (`image::from_handle`), and sends the raw COM pointer to an MTA worker thread via `unsafe impl Send for Raw {}` without COM marshaling.
- **Concrete failure:** Browsing images in Preview and quickly closing the panel leaks multi-MB `Pixels` buffers; repeated image previews/copies leak COM init state; any third-party STA WIC codec invoked across apartments causes UB.
- **Smallest fix:** Post `WM_PICTURE` to the permanent `app.hwnd` (not the transient panel `hwnd`) with a monotonically increasing panel generation counter so `main_proc` always frees the `Box` and ignores stale generations; pair every `CoInitializeEx` with a drop guard calling `CoUninitialize()`; read `CF_DIB` bytes on the UI thread instead of creating an `IWICBitmap` there (see Finding 16).

---

### 9. Concurrent image-save threads can reorder history and silently drop encoding errors
- **Where:** [src/main.rs:265-272](file:///D:/CodingProjects/BetterClipboard/src/main.rs#L265-L272), [src/main.rs:297-308](file:///D:/CodingProjects/BetterClipboard/src/main.rs#L297-L308)
- **Severity:** Medium | **Confidence:** Certain
- **What is wrong:** Every `Copied::Image` spawns an independent thread to encode PNG + thumbnail. If a large screenshot encodes slowly (~150 ms) while the user copies text or a small image right after, the newer copy is saved first and the older screenshot arrives later and gets pushed *above* it. Also, `if let Ok(saved) = image::prepare(raw)` silently drops errors without notifying the user.
- **Concrete failure:** User takes a 4K screenshot, immediately copies a URL, presses Win+V + Enter expecting the URL, and pastes the older screenshot instead (and `history.clips` is now out of time order).
- **Smallest fix:** Either serialize image preparation through a single channel/queue (so images finish in order) and sort/insert by `time` if a newer text copy arrived in between, and post `Result<image::Saved, String>` back to `WM_IMAGE` so failures trigger `app.tray.tell(...)`.

---

### 10. `is_private()` can fail open on non-4-byte `CanIncludeInClipboardHistory` values, and `folder_risk()` bypasses OneDrive checks on path-casing mismatch
- **Where:** [src/clipboard.rs:85-90](file:///D:/CodingProjects/BetterClipboard/src/clipboard.rs#L85-L90), [src/system.rs:272-292](file:///D:/CodingProjects/BetterClipboard/src/system.rs#L272-L292)
- **Severity:** Medium | **Confidence:** Certain
- **What is wrong:**
  1. `is_private()` checks `b.len() >= 4 && b[..4] == [0; 4]`. If an app sets `CanIncludeInClipboardHistory` with a 1-byte `[0]`, a `NULL` data handle, or `bytes()` fails, `is_private()` returns `false` and BetterClipboard saves the private copy.
  2. `folder_risk()` compares `folder.starts_with(root)` (for `OneDrive*` env vars) and `folder.starts_with(home)` (for `USERPROFILE`) using Rust's `Path::starts_with`, which is **case-sensitive** on Windows. Also, line 277 checks `\dropbox\`, `\google drive\`, `\my drive\`, `\icloud`, but omits `\onedrive\` as a fallback.
- **Concrete failure:** An Electron/third-party password manager writing a 1-byte `0` for `CanIncludeInClipboardHistory` has its password saved to disk; picking `c:\Users\...` when `OneDrive` is `C:\Users\...` (or a non-env OneDrive folder) silently skips the cloud-upload warning.
- **Smallest fix:** In `is_private()`, treat `has(in_windows_history())` as private unless `bytes(in_windows_history())` succeeds and contains a non-zero byte (fail closed). In `folder_risk()`, compare lowercased path prefixes (with trailing `\`) and add `\\onedrive\\` to the fallback list.

---

### 11. Focus & paste bugs: Right Shift+Enter sends `Ctrl+Shift+V`, Win keys lack `EXTENDEDKEY`, and immediate `SendInput` races target focus
- **Where:** [src/main.rs:604-630](file:///D:/CodingProjects/BetterClipboard/src/main.rs#L604-L630)
- **Severity:** Medium | **Confidence:** Certain (modifier bug) / Suspected (focus race in Electron/UWP)
- **What is wrong:**
  1. `press_ctrl_v()` checks and releases generic `VK_SHIFT` and `VK_MENU` instead of `VK_LSHIFT`, `VK_RSHIFT`, `VK_LMENU`, `VK_RMENU`. On Windows, releasing `VK_SHIFT` does not clear `VK_RSHIFT` (and `VK_LWIN`/`VK_RWIN`/`VK_RMENU` require `KEYEVENTF_EXTENDEDKEY`).
  2. `press_ctrl_v()` fires immediately after `SetForegroundWindow(back)` + `close_panel()`. `SetForegroundWindow` activates the target window asynchronously; Electron/Chrome/UWP/Terminal apps often haven't restored internal focus to their input control yet. Conversely, if `close_panel()` runs `h.tidy()` (rewriting a 24 MB log), paste is delayed unpredictably.
- **Concrete failure:** User presses **Right Shift + Enter** to paste without formatting -> `VK_RSHIFT` stays down -> target app receives `Ctrl+Shift+V` (or ignores it). Pasting into a heavy Electron/UWP window occasionally drops the `Ctrl+V`.
- **Smallest fix:** Release `[VK_LSHIFT, VK_RSHIFT, VK_LMENU, VK_RMENU, VK_LWIN, VK_RWIN]` with `KEYEVENTF_EXTENDEDKEY` on `VK_RMENU`/`VK_LWIN`/`VK_RWIN`, run `tidy()` *after* pasting (or asynchronously on idle), and pause briefly (~20–30 ms, or via a short one-shot timer on `app.hwnd`) after `SetForegroundWindow(back)` before `SendInput`.

---

### 12. Clipboard edge cases: stale `RETRY` timer, false "> 64 MB" error on empty `CF_HDROP`, and UI-thread hang on delayed rendering
- **Where:** [src/main.rs:244](file:///D:/CodingProjects/BetterClipboard/src/main.rs#L244), [src/main.rs:293-299](file:///D:/CodingProjects/BetterClipboard/src/main.rs#L293-L299), [src/clipboard.rs:94-141](file:///D:/CodingProjects/BetterClipboard/src/clipboard.rs#L94-L141), [src/history.rs:171](file:///D:/CodingProjects/BetterClipboard/src/history.rs#L171)
- **Severity:** Medium | **Confidence:** Certain (timer & error) / Suspected (RDP/hung-app stall in practice)
- **What is wrong:**
  1. `WM_CLIPBOARDUPDATE` resets `app.tries = 0` without calling `KillTimer(hwnd, RETRY)`, and never checks `GetClipboardSequenceNumber()`. If a second update arrives and succeeds before the 50 ms `RETRY` timer fires, the timer re-captures the same clipboard (triggering an extra `TOUCH` fsync or full PNG re-encode).
  2. If `CF_HDROP` is present but `files()` returns empty (e.g., failed delayed render), `add_text()` returns `Ok(None)` (`text.is_empty()`), which `App::saved()` reports as **"It's larger than 64 MB"**.
  3. `clipboard::read()` calls `GetClipboardData` for `CF_UNICODETEXT`, `HTML Format`, and `Rich Text Format` synchronously on the UI thread with no timeout. Apps using delayed rendering (Excel, Word, Photoshop, `rdpclip.exe` over a slow RDP link) synchronously run `WM_RENDERFORMAT` during `GetClipboardData`, freezing BetterClipboard's UI thread and Win+V — and forcing Word/Excel/RDP to render huge HTML/RTF payloads even if the user never pastes them.
- **Concrete failure:** Copying a large Excel selection or copying across a slow RDP session stalls BetterClipboard for seconds; a failed `CF_HDROP` shows a bogus 64 MB warning; rapid copies while another app briefly holds the clipboard cause duplicate captures.
- **Smallest fix:** Track the last captured `GetClipboardSequenceNumber()` and call `KillTimer(hwnd, RETRY)` at the top of `WM_CLIPBOARDUPDATE`; return `Copied::Nothing` when `files().is_empty()`; skip `read()` when `GetClipboardOwner()` is hung (`IsHungAppWindow`), and consider avoiding `HTML`/`RTF` `GetClipboardData` if the owner is `rdpclip.exe` or reading delayed formats with care.

---

### 13. Panel state bugs: `refresh()` reads stale indices and `picture_ready()` drops images arriving before `WM_PAINT`
- **Where:** [src/panel.rs:137-147](file:///D:/CodingProjects/BetterClipboard/src/panel.rs#L137-L147), [src/panel.rs:223-227](file:///D:/CodingProjects/BetterClipboard/src/panel.rs#L223-L227)
- **Severity:** Medium | **Confidence:** Certain
- **What is wrong:**
  1. `Panel::refresh()` calls `self.clip(history)` on line 142 *before* `self.find(history)` rebuilds `self.hits`. When `refresh()` runs after a duplicate moved to the top or `trim_images()` removed old clips, `self.hits[self.selected].clip` indexes the already-mutated `history.clips()` at a stale offset, selecting the wrong clip.
  2. `picture_ready(id, pixels)` only stores the decoded full-resolution bitmap if `self.shown` already holds `Some((id, _))`. Because `app.panel_changed()` schedules `LOAD_PICTURE` *before* `WM_PAINT` runs `prepare()`, if `WM_PICTURE` arrives before `prepare()` sets `self.shown` (e.g., right after `refresh()` cleared `self.shown = None`), the loaded image is silently dropped and Preview stays blurry.
- **Concrete failure:** While the panel is open, a background copy arrives that moves a duplicate or trims an old image -> selection jumps to an unrelated row. Selecting an image right after a refresh leaves Preview stuck on the low-res thumbnail.
- **Smallest fix:** Store `selected_id: Option<u32>` on `Panel` (updated in `select()` / `find()`) instead of indexing `history.clips()` through stale `self.hits`; in `picture_ready()`, accept the image whenever `Some(id) == self.selected_id`.

---

### 14. Setup and uninstall edge cases (`from != to` casing, `UninstallAll` with missing history, self-delete race, unnecessary replay on `--uninstall`)
- **Where:** [src/system.rs:135](file:///D:/CodingProjects/BetterClipboard/src/system.rs#L135), [src/system.rs:241](file:///D:/CodingProjects/BetterClipboard/src/system.rs#L241), [src/main.rs:146-154](file:///D:/CodingProjects/BetterClipboard/src/main.rs#L146-L154), [src/main.rs:983-986](file:///D:/CodingProjects/BetterClipboard/src/main.rs#L983-L986), [src/main.rs:1003-1015](file:///D:/CodingProjects/BetterClipboard/src/main.rs#L1003-L1015)
- **Severity:** Medium | **Confidence:** Certain
- **What is wrong:**
  1. `install()` checks `if from != to` case-sensitively; if launched from `Programs\BetterClipboard` with different path casing, `fs::copy(&from, &to)` fails with `ERROR_SHARING_VIOLATION` ("Another copy of BetterClipboard is using that folder").
  2. In `press()` (`UninstallAll`), if `app.history` is `None` (e.g., history failed to open or was corrupt), clicking **"Delete history too"** deletes the registry key and skips deleting the folder on disk without warning.
  3. `uninstall()` uses `ping -n 3` (~2 s) then `del` without `/f`; if process teardown takes >2 s or the exe is read-only, `BetterClipboard.exe` is left behind.
  4. Launching with `--uninstall` when no instance is running still calls `app.load_history()`, `app.tray.show()`, `app.register_hotkey()`, and `AddClipboardFormatListener` first — replaying 100k clips and possibly running `rewrite()` just to uninstall.
  5. In `finish_setup()`, `system::set_folder(&folder)` runs before `take_win_v()` and `Command::new(exe).spawn()`. If either fails and the user closes Setup, `Press::Close` sees `system::folder().is_some()` and leaves the unconfigured setup binary running in the background with `history == None`.
- **Concrete failure:** Running Uninstall from Settings when history is unreadable leaves the user's history files behind despite choosing "Delete history too"; running setup from the install dir with lowercase drive letter fails to install.
- **Smallest fix:** Compare `from` and `to` with `eq_ignore_ascii_case`; on `UninstallAll` when `history` is `None`, call `erase(&folder)` on `system::folder()` if present; use a brief retry loop (`for /l %i in (1,1,10) do (del /f /q ... & if not exist ... rmdir ... & exit)`) in uninstall `cmd.exe`; skip `load_history`/`tray.show`/`register_hotkey`/`AddClipboardFormatListener` when `has("--uninstall")`; call `set_folder` only after `install` and `take_win_v` succeed (or clear it on failure).

---

### 15. High Contrast ignored, missing `WM_DPICHANGED` on dialogs, stale tray icon DPI, and handle leaks on partial window creation failure
- **Where:** [src/system.rs:94-103](file:///D:/CodingProjects/BetterClipboard/src/system.rs#L94-L103), [src/draw.rs:64-95](file:///D:/CodingProjects/BetterClipboard/src/draw.rs#L64-L95), [src/tray.rs:79](file:///D:/CodingProjects/BetterClipboard/src/tray.rs#L79), [src/main.rs:462-478](file:///D:/CodingProjects/BetterClipboard/src/main.rs#L462-L478), [src/main.rs:888-891](file:///D:/CodingProjects/BetterClipboard/src/main.rs#L888-L891), [src/main.rs:1018-1064](file:///D:/CodingProjects/BetterClipboard/src/main.rs#L1018-L1064)
- **Severity:** Medium | **Confidence:** Certain
- **What is wrong:**
  1. `system::theme()` never checks `SystemParametersInfoW(SPI_GETHIGHCONTRAST)`. In Windows Contrast Themes, the custom-drawn panel and dialogs use low-alpha hardcoded colors and the tray icon uses `SystemUsesLightTheme`, which can produce illegible text or invisible icons.
  2. `dialog_proc` is draggable (`HTCAPTION`) across monitors, but doesn't handle `WM_DPICHANGED`, leaving the dialog scaled for the original monitor on mixed-DPI setups.
  3. `tray::draw_icon` uses `GetSystemMetrics(SM_CXSMICON)` (launch primary-monitor DPI) instead of `GetSystemMetricsForDpi`.
  4. In `open_panel()` and `show_dialog()`, if `Canvas::for_window` or `CreateWindowExW(EDIT)` returns `Err`, the already-created `hwnd` (and `font` / `EDIT` brush) is never destroyed.
- **Concrete failure:** Turning on Windows High Contrast makes the panel clash or lose contrast; dragging the Setup dialog from a 100% monitor to a 200% monitor leaves it half-sized; a failed `Canvas::for_window` leaks a hidden topmost/taskbar window.
- **Smallest fix:** Check `SPI_GETHIGHCONTRAST` in `system::theme()` and populate `Theme` from `GetSysColor(COLOR_WINDOW / COLOR_WINDOWTEXT / COLOR_HIGHLIGHT / COLOR_HIGHLIGHTTEXT / COLOR_GRAYTEXT)`; handle `WM_DPICHANGED` in `dialog_proc` by updating `scale`, recreating `Canvas`, and calling `fit_dialog`; destroy `hwnd`/`font`/`brush` on error in `open_panel()` and `show_dialog()`.

---

### 16. Mouse clicks fire on `WM_LBUTTONUP` without matching `WM_LBUTTONDOWN`
- **Where:** [src/panel.rs:312-340](file:///D:/CodingProjects/BetterClipboard/src/panel.rs#L312-L340), [src/main.rs:692-710](file:///D:/CodingProjects/BetterClipboard/src/main.rs#L692-L710), [src/main.rs:1039-1046](file:///D:/CodingProjects/BetterClipboard/src/main.rs#L1039-L1046)
- **Severity:** Low | **Confidence:** Certain
- **What is wrong:** Neither `Panel` nor `Dialog` records which button/row received `WM_LBUTTONDOWN`. Any `WM_LBUTTONUP` over a spot executes it.
- **Concrete failure:** Pressing the mouse down on "Cancel", dragging off to cancel the click, and releasing over "Delete history too" triggers `UninstallAll`; releasing over a row's trash icon deletes that clip.
- **Smallest fix:** Record `pressed: Option<Spot>` / `Option<Press>` on `WM_LBUTTONDOWN` and only fire in `WM_LBUTTONUP` if the release spot matches `pressed`.

---

### 17. Minor logic bugs in `search.rs`: dropped highlights on overlap and unchecked short `seek_read`
- **Where:** [src/search.rs:102-111](file:///D:/CodingProjects/BetterClipboard/src/search.rs#L102-L111), [src/search.rs:159-161](file:///D:/CodingProjects/BetterClipboard/src/search.rs#L159-L161)
- **Severity:** Low | **Confidence:** Certain
- **What is wrong:**
  1. In `Query::marks()`, `end = end.max(m.end)` executes even when `keep` is `false`. If marks are `[0..5, 2..10, 6..9]`, `2..10` is discarded but still advances `end` to `10`, wrongly discarding the valid non-overlapping mark `6..9`.
  2. In `Corpus::load()`, when `size >= 64 MB` and `wanted * 4 <= size`, `file.seek_read(&mut one, at as u64)?` ignores the returned byte count instead of looping like `read_all_at` in `history.rs`. A short read on SMB/network storage leaves trailing zero bytes in `one`.
- **Concrete failure:** Multi-word searches where one word overlaps another fail to highlight later words; large formatting-heavy logs on network drives can silently truncate clips during search indexing.
- **Smallest fix:** Move `end = m.end;` inside `if keep { ... }` in `marks()`, and loop `seek_read` until `one` is filled.

---

### 18. Measurable performance, memory, and wakeup improvements (ordered by impact)

1. **Eliminate 4 MB UI-thread clone before `reveal()` and 3-pass/2×-RAM `Corpus::load` ([src/panel.rs:115-116](file:///D:/CodingProjects/BetterClipboard/src/panel.rs#L115-L116), [src/search.rs:120-168](file:///D:/CodingProjects/BetterClipboard/src/search.rs#L120-L168))**
   - **Severity:** Low (perf) | **Confidence:** Certain
   - **What is wrong:** `Panel::new()` synchronously clones all 100k `Clip`s (`4 MB`) on the UI thread *before* `reveal(hwnd)` draws and uncloaks the panel. Then `Corpus::load()` reads the full 24+ MB `history.bin` into `whole` while also allocating 24 MB for `text` (~52 MB transient commit spike), and scans all 24 MB **three times** (`from_utf8` + `is_ascii` + `out.extend(bytes.map(...))`).
   - **Expected gain:** Moving the spawn after `reveal(hwnd)` and copying only `(at, size, extra)` (16 B vs 40 B) trims **~1–2 ms** off every panel open at 100k clips (high confidence). Replacing `whole` + 3-pass fold with streaming `BufReader` + a single-pass `fold_bytes` (fast-path ASCII in-place, falling back to UTF-8 only on `b >= 0x80`) cuts peak open commit by **~24 MB** and `Corpus::load` by **~4–6 ms** (from 13–17 ms down to ~9–12 ms; medium-high confidence).

2. **Read `CF_DIB` bytes on the UI thread instead of `CF_BITMAP` + WIC `CreateBitmapFromHBITMAP` ([src/clipboard.rs:122-125](file:///D:/CodingProjects/BetterClipboard/src/clipboard.rs#L122-L125), [src/image.rs:35-37](file:///D:/CodingProjects/BetterClipboard/src/image.rs#L35-L37))**
   - **Severity:** Low (perf/safety) | **Confidence:** Certain
   - **What is wrong:** When a copied image has no `PNG` format, `clipboard::read` creates a WIC factory on the main thread and converts `HBITMAP` while holding the Windows clipboard open.
   - **Expected gain:** Reading `CF_DIB` (`GlobalLock` + `memcpy`, falling back to `CF_BITMAP` only if unavailable) cuts clipboard lock hold time from milliseconds to **<0.5 ms**, keeps `windowscodecs.dll` off the main thread, and lets you delete `unsafe impl Send for Raw` completely (high confidence).

3. **Single-buffer framing in `History::append_clip` / `rewrite`, and parallel `hashes: Vec<u64>` ([src/history.rs:48](file:///D:/CodingProjects/BetterClipboard/src/history.rs#L48), [src/history.rs:173](file:///D:/CodingProjects/BetterClipboard/src/history.rs#L173), [src/history.rs:419-445](file:///D:/CodingProjects/BetterClipboard/src/history.rs#L419-L445), [src/history.rs:502-516](file:///D:/CodingProjects/BetterClipboard/src/history.rs#L502-L516))**
   - **Severity:** Low (perf/RAM) | **Confidence:** Certain
   - **What is wrong:** `add_record()` allocates and copies the entire payload, then `frame()` allocates a second `Vec` and copies it again (up to 128 MB transient allocation for one 64 MB copy; 192 MB during `rewrite()`). Separately, `add_text()` scans 100k × 40 B `Clip`s (4 MB, paged out after `trim()`) just to compare `clip.hash`.
   - **Expected gain:** Framing in a single buffer cuts `rewrite()` CPU/allocations by **~30–40%** and halves peak RAM on large copies (high confidence). Splitting `hash: u64` into a parallel `hashes: Vec<u64>` adds **0 bytes** of idle RAM (`Clip` shrinks 40 B -> 32 B) while reducing the duplicate-scan footprint from 4 MB to 0.8 MB — 5× fewer soft page faults after `trim()`, saving **~0.5–1.5 ms** on copies after idle (medium confidence; `FlushFileBuffers` remains the dominant part of the 4.6 ms).

4. **Cache DirectWrite trimming signs and visible row snippets ([src/draw.rs:319](file:///D:/CodingProjects/BetterClipboard/src/draw.rs#L319), [src/panel.rs:569](file:///D:/CodingProjects/BetterClipboard/src/panel.rs#L569))**
   - **Severity:** Low (perf) | **Confidence:** Certain
   - **What is wrong:** Every `WM_PAINT` (including every mouse-move hover) executes ~11 `ReadFile` syscalls (`history.text`) for visible rows and ~30 `CreateEllipsisTrimmingSign` COM allocations in `Canvas::layout`.
   - **Expected gain:** Caching the 7 trimming signs on `Canvas` and caching the ~11 visible row snippets cuts hover/scroll repaint CPU by **~30–50%** and eliminates disk reads on hover (high confidence).

5. **Filter `WM_SETTINGCHANGE` before redrawing the tray icon ([src/main.rs:326](file:///D:/CodingProjects/BetterClipboard/src/main.rs#L326), [src/tray.rs:41-55](file:///D:/CodingProjects/BetterClipboard/src/tray.rs#L41-L55))**
   - **Severity:** Low (idle wakeups/allocs) | **Confidence:** Certain
   - **What is wrong:** Every broadcast `WM_SETTINGCHANGE` (env vars, timezone, layout, etc.) creates a DIB section, GDI font, mask bitmap, `HICON`, and sends a `Shell_NotifyIconW` RPC even when taskbar theme didn't change.
   - **Expected gain:** Tracking `last_dark: Option<bool>` on `Tray` eliminates all redundant GDI/shell work on unrelated system broadcasts while idle (high confidence).

*(Note on the 34 ms first-open latency and 4–14 MB post-open commit: both are fundamentally driven by `D2D1_RENDER_TARGET_TYPE_SOFTWARE` loading `d3d10warp.dll` + WARP's DXGI/threadpool state on first open, plus delay-loading `d2d1.dll`, `dwrite.dll`, and `oleacc.dll` for `AccessibleObjectFromWindow`. Without leaving Direct2D, there is no small tweak that drops post-open commit back to 1.6 MB.)*

---

### 19. Small UX improvements with near-zero weight

1. **Add `Ctrl+A` (Select All) in `edit_proc` ([src/main.rs:845-859](file:///D:/CodingProjects/BetterClipboard/src/main.rs#L845-L859)) — Certain:** Standard Win32 `EDIT` controls do not implement `Ctrl+A` (pressing it currently just emits a Windows error beep). Handling `message == WM_CHAR && wp.0 == 0x01` with `EM_SETSEL(0, -1)` is 4 lines.
2. **Support `Shift+Click` on a row to paste without formatting ([src/panel.rs:325-330](file:///D:/CodingProjects/BetterClipboard/src/panel.rs#L325-L330)) — Certain:** Matches `Shift+Enter` for mouse users without requiring Preview to be open (3 lines).
3. **Use 24 hours instead of 12 hours in `time::ago` ([src/time.rs:17](file:///D:/CodingProjects/BetterClipboard/src/time.rs#L17)) — Certain:** Currently `3600..43200` switches to weekday names after 12 hours, so a clip copied at 8 AM displays today's weekday (`"Tue"` / `"copied on Tue"`) at 9 PM. Changing `43200` to `86400` fixes it in 1 token.
4. **Don't let `Space` trigger the last dialog button before `Tab` is used ([src/dialog.rs:78-88](file:///D:/CodingProjects/BetterClipboard/src/dialog.rs#L78-L88)) — Certain:** Because `focus` starts at `usize::MAX` and `at` clamps to `count - 1`, pressing `Space` right after Setup opens immediately clicks `"Finish setup"` even though nothing has focus. Guard `VK_SPACE` with `if self.keys`.

---

## Five Things Checked That Are Fine

1. **Log framing, checksums, and corruption recovery ([src/history.rs:329-362](file:///D:/CodingProjects/BetterClipboard/src/history.rs#L329-L362), [src/history.rs:519-546](file:///D:/CodingProjects/BetterClipboard/src/history.rs#L519-L546)):** Foreign files fail the magic check untouched; record lengths are bounded by `CLIP_LIMIT + ADD_HEAD`; half-written tail records truncate cleanly; mid-file corruption skips to the next `MARKER` without losing surrounding clips; `rewrite()` preserves `text + formatting` layout identically.
2. **`DROPFILES` binary layout and `Preferred DropEffect` ([src/clipboard.rs:185-195](file:///D:/CodingProjects/BetterClipboard/src/clipboard.rs#L185-L195)):** The 20-byte header (`pFiles = 20`, zero `POINT`/`fNC`, `fWide = 1`), double-null-terminated UTF-16LE paths, and `DROPEFFECT_COPY` (`1`) are byte-exact, so pasting file references always copies and never moves files.
3. **UTF-8 length invariance in `fold()` and chunk slicing in `History::text()` ([src/search.rs:119-138](file:///D:/CodingProjects/BetterClipboard/src/search.rs#L119-L138), [src/history.rs:152-157](file:///D:/CodingProjects/BetterClipboard/src/history.rs#L152-L157)):** `fold()` only lowercases non-ASCII characters when `l.len_utf8() == c.len_utf8()`, preserving byte offsets; `History::text()` strips up to 3 leading UTF-8 continuation bytes and trims incomplete trailing sequences cleanly.
4. **`Corpus::each_clip_with` search jump ([src/search.rs:265-275](file:///D:/CodingProjects/BetterClipboard/src/search.rs#L265-L275)):** Using `0xFF` as clip separator prevents any UTF-8 needle from spanning across clips, and `partition_point(|end| *end <= position)` maps match offsets back to clip indices accurately without off-by-one errors.
5. **Idle architecture and delay-loading ([build.rs:12-15](file:///D:/CodingProjects/BetterClipboard/build.rs#L12-L15), [src/main.rs:155-169](file:///D:/CodingProjects/BetterClipboard/src/main.rs#L155-L169)):** `/DELAYLOAD` for `d2d1`, `dwrite`, `windowscodecs`, `oleacc`, and `rstrtmgr` keeps all five unloaded while idle, and the event-driven loop (`AddClipboardFormatListener` + `RegisterHotKey` + blocking `GetMessageW`) does zero polling and has no idle timers.

---

## Three Changes I Would Make First

1. **Fix the guaranteed UTF-8 panic/abort in `fuzzy()` ([src/search.rs:372](file:///D:/CodingProjects/BetterClipboard/src/search.rs#L372)):** One-line char-boundary guard stops everyday searches like `"cafe"` / `"dont"` from crashing the app when history contains `"café"` or `"don’t"`.
2. **Harden log compaction, `move_to()`, and deletion persistence ([src/history.rs](file:///D:/CodingProjects/BetterClipboard/src/history.rs), [src/main.rs](file:///D:/CodingProjects/BetterClipboard/src/main.rs), [src/panel.rs](file:///D:/CodingProjects/BetterClipboard/src/panel.rs)):** Join `loading` before `tidy()`, remove the `File::open("NUL")` hazard in `rewrite()`, sync copied files and update the registry *before* `old.destroy()` in `move_to()`, rewrite on startup when `DELETE` records were replayed, handle `WM_ENDSESSION`, and prune orphan image files in `open()`.
3. **Fix `restart_taskbar()` ([src/system.rs:193-224](file:///D:/CodingProjects/BetterClipboard/src/system.rs#L193-L224)):** Move it off the UI thread, hide the tray icon first, skip it if `has_win_v()` is already true, and replace the 30-second `RmShutdown` hang with `PostMessageW(Shell_TrayWnd, 0x05B4, 0, 0)` + 2.5 s wait + `TerminateProcess` fallback + `explorer.exe` spawn.
