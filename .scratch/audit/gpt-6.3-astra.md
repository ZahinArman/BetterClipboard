# BetterClipboard — read-only audit

**The biggest risks are in History recovery, moving History, and asynchronous clipboard capture.** The normal append path is reasonably well designed. Several failure paths can nevertheless leave History inaccessible, silently discard Clips, or delete files that BetterClipboard does not own.

The measured performance is already excellent for a native clipboard manager. I would prioritize reliability over shaving another few milliseconds off normal operation.

I reviewed the supplied source, specification, glossary, manifest and build configuration entirely from your message. I used no tools, commands or external sources. `src/shots.rs` and `src/history_tests.rs` were mentioned but their contents were absent, so I could not review those two files or confirm existing test coverage.

**Certain** means the defect or behavior follows directly from the supplied code. **Suspected** means the consequences depend on Windows behavior, timing, or measurements that cannot be established from the listing alone.

## Ranked findings

### 1. Moving History can delete the original before saving its new location

**High · Certain** — `src/history.rs:310–324`, `src/main.rs:432–443`, `src/system.rs:87–89`

`move_to()` replaces the active History and destroys the old one. Only afterward does `move_history()` write the new folder to the registry.

Worse, the registry operation produces a nested result. `Some(Ok(Err(...)))` matches `Some(Ok(_))`, so a registry failure produces a **“History moved”** confirmation.

A crash between these operations, or a failed registry write, leaves the next launch pointing at a deleted folder.

**Smallest fix:** Separate moving into three steps.

1. Copy and verify the destination while retaining the source.
2. Persist the new folder and check that operation's result.
3. Switch the active History and remove the old copy.

Retain enough information to recover an interrupted move on startup. Never report success before the location has been committed.

### 2. Failed moves and uninstall can delete unrelated files

**High · Certain** — `src/history.rs:116`, `310–343`, `519–533`, `src/system.rs:252–264`

`erase()` assumes that every numeric `.png` and `.thumb` inside `images` belongs to BetterClipboard. It also removes `history.bin` and `history.new` without establishing ownership.

Suppose the destination already contains `images\1.png` and `images\2.png`, but no `history.bin`. A move can overwrite the first file, fail because the disk fills, then delete both files during cleanup.

Opening a folder also unconditionally removes an existing `history.new`.

**Smallest fix:** Create a unique, app-owned staging directory for moves. Require an empty destination or a positively identified BetterClipboard History. On failure, remove only files created by that operation. Give app-owned folders an ownership marker.

### 3. Compaction can leave the running History permanently broken

**High · Certain** — `src/history.rs:473–498`, `537–540`

`rewrite()` disconnects the live log by replacing `self.log` with a handle to `NUL`, then renames the replacement and reopens the log.

If reopening fails, `self.log` remains `NUL`. If replacement succeeded, the in-memory offsets may also describe the old file.

A removable drive disconnecting at precisely this point leaves the app running with an unusable History. Subsequent operations still see `Some(history)`.

`clear()` worsens this by restoring the old in-memory Clips on any rewrite error, even when the replacement has already succeeded.

**Smallest fix:** Make replacement and recovery explicit states. Keep the old file usable until replacement is committed where Windows sharing semantics permit it. Otherwise retain a recoverable backup and reopen with an existing-file-only operation. If recovery fails, transition immediately to the missing-History state.

Never continue using a placeholder handle.

### 4. A corrupt record can silently resurrect deleted Clips or remove pin protection

**High · Certain** — `src/history.rs:360–395`, `398–438`, `501–509`

Replay skips damaged records and continues applying later events without reporting the damage.

Examples:

- A damaged `DELETE` makes previously deleted text visible again.
- A damaged `PIN` leaves a previously pinned image eligible for automatic removal.
- A damaged replacement `ADD` can restore obsolete formatting.
- A damaged final record is permanently truncated, even when it represents corruption of a previously completed write.

The checksum detects damage, but recovery assumes that every damaged event is safe to discard.

**Smallest fix:** Distinguish an incomplete final write from unexpected corruption. Preserve the original damaged file, notify the user once, and prevent automatic destructive operations on a degraded History until recovery is resolved.

### 5. A disappearing drive does not reliably stop recording or recover afterward

**High · Certain** — `src/main.rs:229–243`, `275–300`, `556–560`, `src/history.rs:460–469`

History is retried only when `app.history.is_none()`.

After the drive disappears during operation, the existing `History` remains present. Failed writes produce transient notifications, while subsequent clipboard events continue using the stale handle. Reconnecting the drive does not necessarily repair that handle.

A user can continue copying for hours under the impression that recording resumed.

**Smallest fix:** On device removal, invalid-handle errors or failed storage recovery, drop the unusable History and enter a visible suspended state. Retry opening the existing History on the next clipboard event, panel opening or relevant device notification.

Keep disk-full errors distinguishable from a missing drive.

### 6. Images can be saved after the user clears History, and in the wrong order

**High · Certain** — `src/main.rs:304–312`, `347–357`, `982–1003`, `src/history.rs:224–258`

Each image is independently encoded on a detached thread. Completion order determines its position in History.

For example:

1. Copy a large screenshot.
2. Copy a small piece of text.
3. The text is saved immediately.
4. The screenshot finishes later and becomes the newest Clip.

More seriously, clearing History while that screenshot is being encoded allows the screenshot to reappear after the clear.

Changing folders while a worker is active can also deliver an image into a different History.

**Smallest fix:** Assign every capture a monotonically increasing sequence number and a History generation. Invalidate outstanding work on clear, folder replacement and uninstall. Commit completed captures in capture order, or insert by their original sequence.

### 7. Quitting can lose several recently copied images

**High · Certain** — `src/main.rs:176–187`, `304–312`, `415–418`

The app never joins image workers or drains their completed results before exiting.

Copying several large screenshots and immediately choosing Quit can lose every screenshot still being processed. Normal Windows shutdown has no explicit handling for outstanding saves either.

This exceeds the specification's allowance of losing at most the copy currently being saved.

**Smallest fix:** Track pending captures through a bounded worker queue. Stop accepting new work during normal shutdown, finish outstanding saves, then exit. Handle Windows session shutdown separately with a bounded completion strategy.

For stronger crash protection, stage captured image data durably before expensive conversion.

### 8. The image worker messages contain an unsafe ownership boundary

**High · Certain** — `src/main.rs:327–335`, `347–354`, `814–829`

Workers transfer heap pointers through `LPARAM`. Both window procedures reconstruct a `Box` from the received integer without validating that the pointer belongs to an outstanding allocation.

A message carrying an invalid or already-consumed pointer makes `Box::from_raw` undefined behavior.

There is also a lifetime problem when a preview message is successfully queued and its panel is destroyed before delivery. The sender has relinquished ownership, and the intended receiver may never recover it.

**Smallest fix:** Store completed results in an owned, synchronized queue. Post a pointer-free notification to the long-lived main window. Drain the queue there, validating panel and History generations before applying results.

This removes both unsafe reconstruction sites and makes abandoned work straightforward to discard.

### 9. An ordinary Unicode search can abort the entire application

**High · Certain** — `src/search.rs:341–347`, `353–388`, `src/draw.rs:352–354`, `Cargo.toml:58`

Fuzzy matching operates on bytes. Its typo matcher can return a range ending inside a multibyte UTF-8 character. Drawing subsequently uses that range to slice a Rust `str`.

A concrete example is searching for `cafe` against `café`.

The candidate's first four bytes end halfway through `é`. `one_slip()` can accept that four-byte prefix as a substitution. The resulting `0..4` highlight is invalid for the original string.

Rust panics, and the release configuration aborts the process.

**Smallest fix:** Require valid UTF-8 boundaries for every generated highlight. Initially restrict typo matching to ASCII candidate words as well as ASCII queries. Add a regression test for `cafe` against `café`.

### 10. Private copies can be saved when the privacy marker cannot be read

**High · Certain** — `src/clipboard.rs:68–83`, `88–93`, `96–115`

The `CanIncludeInClipboardHistory` marker is honored only when its data can be successfully retrieved and the first four bytes are zero.

If the marker is advertised but delayed rendering fails, `GlobalLock` fails, or the value is malformed, the code treats the copy as public.

A password manager experiencing a temporary rendering failure could therefore have its copy recorded.

**Smallest fix:** Fail closed for an advertised privacy marker. Save the copy only when the marker is successfully read and explicitly permits recording.

Continue ignoring the cloud-upload-only marker, as required by the specification.

### 11. Deleted text can remain in the active History indefinitely

**High · Certain** — `src/history.rs:95–96`, `114–119`, `280–287`, `304–307`, `433–436`, `src/main.rs:581–587`

Deleting a Clip appends a deletion event. The actual text is removed during `tidy()`, normally when the panel closes.

If the application crashes, Windows terminates it, or compaction fails, replay removes the Clip from the visible list but never restores `self.deleted = true`.

The startup compaction threshold may never be reached. A single deleted password can consequently remain readable in `history.bin` for months.

**Smallest fix:** Restore the pending-cleanup flag when replay encounters a deletion of stored text. Retry cleanup on startup or at the next safe opportunity. Keep the flag set until a rewrite succeeds.

This addresses retention in live files. It cannot guarantee forensic erasure from SSDs, backups or filesystem snapshots.

### 12. Moving History does not establish durable destination data before deleting the source

**High · Certain** — `src/history.rs:328–350`

`copy_to()` uses `fs::copy`, reads the files back, and compares the reconstructed History. It never explicitly flushes the copied log or image files before destroying the original.

Readback can succeed from the operating system's cache. A sudden power loss or removal of the destination drive can therefore occur after verification but before all copied data reaches durable storage.

**Smallest fix:** Explicitly flush the destination log and every copied full image before committing the move. Preserve a recoverable source until the new location is committed. Treat the rename and location update as recovery points.

### 13. A move can silently omit an image that still exists

**High · Certain** — `src/history.rs:331–346`

`Path::exists()` returns false for some filesystem errors as well as missing files. The code interprets either outcome as an image the user intentionally removed.

A temporary permissions problem or inaccessible network image can result in a successful move with a missing screenshot. The verification checks the log's metadata, which still contains the image's original hash. It does not require that every destination image exists.

**Smallest fix:** Use `try_exists()` and propagate access errors. Verify every expected image. If files are genuinely missing, disclose the count and obtain an explicit decision before removing the source.

### 14. Compaction can turn corrupted text into valid-looking saved data

**High · Certain** — `src/history.rs:480–488`, `553–573`

`rewrite()` reads each Clip's body directly from disk and constructs a fresh checksummed record without validating the original record again.

If the disk contents change after startup, a corrupted body can be copied into the new log with a valid checksum. The stored fingerprint can still describe the original text.

Future replay accepts the damaged data.

**Smallest fix:** Validate source frames against their stored checksums during compaction. At minimum verify the text fingerprint and UTF-8 validity. Abort replacement and preserve the original on disagreement.

### 15. Clipboard bursts can lose copies and process the same copy repeatedly

**High · Certain** — `src/main.rs:287–324`, `339–346`, `src/clipboard.rs:96–129`

Clipboard change notifications describe a change, but each read retrieves whatever currently occupies the clipboard.

If three applications copy while BetterClipboard is blocked on a slow save, several queued notifications can all read the last copy. Earlier contents have already disappeared. A pending retry timer can also read a newer copy after its regular notification was already handled.

The synchronous text save makes this window larger.

**Smallest fix:**

- Track `GetClipboardSequenceNumber()`.
- Associate retries with the sequence being attempted.
- Cancel obsolete retries when a new copy arrives.
- Snapshot supported clipboard data promptly, then release the clipboard.
- Move durable disk writes off the message thread while preserving order.

Windows cannot recover clipboard contents that were overwritten before the application could retrieve them. The goal is to minimize that interval and detect missed changes honestly.

### 16. Slow clipboard owners can freeze the entire application

**High · Certain** — `src/clipboard.rs:68–83`, `96–139`, `src/main.rs:287–312`

`GetClipboardData()` may require another application to render delayed clipboard data. That work happens synchronously on BetterClipboard's only UI thread.

A slow browser, Excel, remote clipboard provider or unresponsive application can delay:

- Win+V.
- New clipboard processing.
- Tray interaction.
- Panel painting.

The existing retry logic handles failure to open the clipboard. It does not protect against a long-running retrieval after opening it.

**Smallest fix:** Move capture into a dedicated clipboard thread with its own appropriate Windows/COM initialization and notification handling. Serialize reads there and send owned results to the main application. Keep the clipboard open only for retrieval and copying.

### 17. The selected Clip can change underneath the user

**High · Certain** — `src/panel.rs:145–155`, `217–219`, `src/main.rs:268–278`

Search hits store indices into the History vector. `refresh()` attempts to preserve the selection by looking up its ID **after** History has already changed.

Suppose the underlying order is `[A, B, C]`, and the selected Clip is B at index 1. Copying A again changes the order to `[B, C, A]`. Index 1 now identifies C.

C can become the selected Clip, and Enter pastes the wrong content.

**Smallest fix:** Store the selected Clip's stable ID independently of its vector index. Capture that ID before mutation and resolve it against the updated results.

### 18. Automatic paste has an avoidable wrong-window and wrong-content interval

**High · Certain** — `src/main.rs:654–700`, `573–587`, `703–721`

After setting clipboard contents, `paste()` performs a synchronous durable `touch()`, restores the foreground window, and calls `close_panel()`. Closing can synchronously rewrite the entire History and trim the working set before `SendInput()`.

The foreground comparison is a useful safeguard, but during this interval:

- Another application can replace the clipboard.
- The destination can change its focused control.
- A previously captured window handle can become stale.
- The user can switch away while BetterClipboard still attempts to restore the old target.

**Smallest fix:** Record the clipboard sequence immediately after writing. Hide the panel, restore and validate the intended destination, check the sequence again, and inject immediately. Move cleanup and compaction out of that critical path.

If any validation fails, leave the Clip available for manual paste and tell the user.

### 19. Image processing can exhaust memory or abort the app

**High · Certain** — `src/main.rs:304–312`, `813–820`, `src/image.rs:40–56`, `70–93`, `138–143`

There is no limit on concurrent image preparation or preview threads.

A single two-monitor 4K bitmap can occupy approximately 66 MB before encoding. Several rapid screenshots can consume hundreds of megabytes. Encoding, scaling, clipboard copying and DIB conversion add further allocations.

The 64 MB saved-size limit is applied after much of this work.

`std::thread::spawn()` can also panic if thread creation fails.

**Smallest fix:** Use one bounded image-processing worker and one replaceable preview request. Check dimensions and allocation arithmetic before expensive operations. Report rejected captures instead of silently dropping them.

Keep the saved-size rule so legitimate large screenshots remain supported.

---

## Setup, Win+V takeover and uninstall

### 20. Explorer is deliberately being subjected to a forced-shutdown timeout

**High · Certain** — `src/system.rs:195–225`, `src/main.rs:976–979`, `1016–1026`

The decisive line is:

```rust
done = RmShutdown(session, RmForceShutdown.0 as u32, None).ok();
```

`RmForceShutdown` permits Restart Manager to terminate an application that fails to shut down cooperatively. It does not request immediate termination.

The observed approximately 30-second delay and the sequence of “could not be shut down” followed by forced termination are consistent with Restart Manager waiting for its application shutdown timeout.

Explorer is also more than the taskbar. Restarting its process can interrupt folder windows, shell extensions and ongoing shell operations.

**Smallest fix:** Remove forced Explorer shutdown from the default setup and uninstall paths.

The fastest safe approach is to avoid restarting Explorer.

1. Apply the settings.
2. Attempt to register Win+V immediately.
3. Register the fallback if needed.
4. Explain that signing out and back in will finish the takeover.
5. Retry registration when `TaskbarCreated` arrives.

The existing application already implements most of this fallback.

**Expected gain:** Eliminate the observed 30-second setup delay entirely when restart is deferred. High confidence.

### 21. Blocking the UI thread may contribute to Explorer's failure to exit

**High · Suspected** — `src/system.rs:211–221`, `src/main.rs:176–181`, `976–979`, `1001–1003`

The setup and uninstall handlers call Restart Manager synchronously. BetterClipboard's normal message loop cannot dispatch messages until those calls return.

Explorer and its shell components can communicate synchronously with other desktop windows during shutdown. BetterClipboard itself owns windows and a tray icon. A dependency on a response from its blocked thread could contribute to Explorer waiting.

The listing alone cannot establish that this caused the particular 30-second failure. Explorer or one of its extensions could independently be responsible.

**Smallest fix:** If you retain an optional immediate restart, run the entire Restart Manager operation on a worker while the UI continues pumping normally. Disable conflicting setup actions, hide the tray icon, release shortcut registrations, and request a cooperative shutdown without forcing it.

On failure, return to the sign-out fallback.

Do not replace this with a process kill, undocumented taskbar exit message or a busy nested message loop.

### 22. Setup and uninstall can permanently lose the user's previous Windows settings

**High · Certain** — `src/system.rs:79–95`, `162–193`, `229–237`

Several registry operations discard errors. The application also converts an absent `EnableClipboardHistory` value into a saved numeric zero.

Possible outcomes include:

- `AddedV` fails to persist, but `V` is successfully added.
- `TookWinV` fails to persist, leaving uninstall unable to identify its changes.
- Restoring Windows history fails, but the backup registry key is deleted anyway.
- A user changes the Windows setting later, and uninstall overwrites that newer choice.

**Smallest fix:** Persist the original value's existence, type and contents before changing anything. Check every required write. Restore only settings the app actually changed and that still have the expected app-written state.

Keep recovery information until restoration succeeds.

### 23. A partially failed setup can bypass setup permanently

**High · Certain** — `src/main.rs:162–173`, `1016–1027`, `src/system.rs:132–153`

`finish_setup()` installs the executable and writes the History folder before completing Win+V takeover or successfully launching the installed copy.

If a later operation fails, the folder registry value remains. The next launch interprets that value as completed setup and skips the setup page.

The user can be left with a partially installed application and partially modified Windows settings.

**Smallest fix:** Use a setup-complete flag written only after all required operations succeed. Make intermediate operations retryable and retain rollback information until completion.

### 24. Uninstall can claim to delete History without deleting it

**High · Certain** — `src/main.rs:995–1003`, `src/history.rs:354–358`, `520–533`, `src/system.rs:229–249`

If History is unavailable, selecting **Delete history too** performs no History deletion.

Even when History is available, every filesystem deletion error is ignored. Uninstall then removes the registry information identifying the History's location.

A disconnected drive or locked image can leave private content behind without telling the user.

**Smallest fix:** Make `destroy()` return a checked result with any remaining paths. Preserve the folder setting until deletion succeeds or the user knowingly chooses to leave the remaining files.

### 25. Neither shortcut may actually be available

**Medium · Certain** — `src/main.rs:245–254`, `168–170`, `src/dialog.rs:117–121`

Failure to register Win+Alt+V is ignored. The setup UI nevertheless promises that the fallback will work.

If another Windows feature or application owns the fallback, neither shortcut opens BetterClipboard.

**Smallest fix:** Track registration as `WinV`, `Fallback` or `Unavailable`. Report the actual working shortcut. If both fail, keep the tray functional and offer another available combination.

The setup explanation should also mention the Win+Shift+V side effect documented in the specification.

### 26. The uninstall helper can leave the installed executable behind

**Medium · Certain** — `src/system.rs:239–249`

The hidden command waits for roughly two seconds using `ping`, attempts deletion once, and discards the outcome.

A slow shutdown, unavailable command, locked executable or filesystem delay can leave the program installed after its Installed Apps entry has disappeared.

**Smallest fix:** Use a temporary copy of the existing executable in a narrowly scoped cleanup mode. Wait for the original process handle to signal exit, then delete the known installed files with bounded retries and checked errors.

This also removes the dependency on command-shell quoting and `ping`.

---

## Additional storage and privacy findings

### 27. Image IDs can be reused after compaction or damaged replay

**Medium · Certain** — `src/history.rs:109`, `239–255`, `442–450`, `473–498`

`next_id` is reconstructed from surviving `ADD` records. Compaction removes deleted IDs from the file.

For example, if ID 500 is deleted and the remaining maximum ID is 499, restarting after compaction allows ID 500 to be allocated again.

Reuse alone is harmless when all related files have disappeared. Here, failed image deletions, orphaned files and outstanding workers make that assumption unreliable.

At `u32::MAX`, the increment also wraps in release builds.

**Smallest fix:** Persist an allocation high-water mark during compaction, use checked ID increments, and never overwrite an existing image file without positively identifying it as disposable.

### 28. Image deletion and image-limit enforcement are incomplete

**Medium · Certain** — `src/history.rs:253–258`, `271–287`, `501–516`

The image limit is checked only after adding a new image.

Unpinning several large images can exceed 1 GB indefinitely. A failed file deletion leaves the actual disk usage above the calculated usage. Thumbnails and abandoned files are never included in the calculation.

Additionally, `add_image()` can successfully commit a new image and then return an error because trimming failed. The UI reports that saving failed even though the image was saved.

**Smallest fix:** Enforce the limit after unpinning and during recovery. Separate successful insertion from cleanup failures. Reconcile app-owned image files with live IDs and regenerate missing thumbnails.

### 29. A failed append can leave an ambiguous log tail

**Medium · Certain** — `src/history.rs:460–469`

If writing or flushing fails, the code tries to truncate the log to the previous end and ignores whether truncation succeeded.

A storage interruption can therefore leave a complete or partial record on disk that the running History considers unsaved. A subsequent append may overwrite only part of that tail. Replay can then observe unexpected events.

**Smallest fix:** Check rollback and flush its result. When rollback cannot be confirmed, suspend further writes and recover from a newly opened, validated log.

### 30. Bad records are accepted too permissively

**Medium · Certain** — `src/history.rs:398–438`, `577–589`

The record parser clamps unknown `Kind` and `Format` values into recognized values, allows oversized event payloads, and accepts invalid UTF-8 text as a Clip.

The body-length check also uses unchecked additions of stored lengths, which matters on 32-bit builds.

A logically malformed but checksummed record can become a bogus File reference, invalid image or truncated text Clip.

**Smallest fix:** Validate exact event lengths, enum values, ID validity, UTF-8, image dimensions, allowed format combinations and checked size arithmetic before applying any event.

Reject unsupported records explicitly.

### 31. Formatting and PNG data can retain bytes beyond the intended content

**Medium · Certain** — `src/clipboard.rs:68–83`, `120–123`, `132–143`

`GlobalSize()` describes the allocation size. It does not establish the application's logical content length.

Formatted text is trimmed using the last nonzero byte, while PNG data is stored using the entire returned allocation. Nonzero padding or unused bytes following the intended payload can therefore be preserved.

This can also make identical screenshots count as different images.

**Smallest fix:** Respect the logical boundaries of the format. Validate HTML offsets, terminate RTF appropriately, and retain PNG data only through its valid image end. Reject malformed lengths.

### 32. The alternative folder picker bypasses the privacy warning

**Medium · Certain** — `src/main.rs:635–648`, `402–407`, `src/system.rs:268–287`

The missing-History **Choose folder** action opens the selected folder directly without calling `folder_risk()`.

A user recovering from a disconnected drive can accidentally start recording into a cloud-synced or shared folder without the warning shown during setup and normal moves.

The risk detector also uses profile location as a proxy for directory permissions. A shared folder underneath the user's profile can escape detection.

**Smallest fix:** Route all folder selection through the same risk-confirmation path. For the shared-access warning, inspect the destination's effective permissions or the nearest existing parent.

Check the registry write before switching the active History.

### 33. Pause can silently fail to persist

**Medium · Certain** — `src/main.rs:420–429`, `src/system.rs:90–95`

`set_flag()` ignores registry errors.

If saving the pause setting fails, the current process displays the paused state correctly, but recording resumes after restart without warning.

**Smallest fix:** Return the registry result from `set_flag()`. Honor pause in memory immediately and warn if it cannot be persisted.

Use a capture generation or explicit pending-work policy so delayed retries cannot unexpectedly record copies made during a pause.

---

## Win32, COM and UI correctness

### 34. `GlobalLock` failure causes undefined behavior during paste

**High · Certain** — `src/clipboard.rs:209–221`

The allocation is checked, but the pointer returned by `GlobalLock()` is not.

If locking fails, `copy_nonoverlapping()` receives a null destination.

**Smallest fix:** Check for a null pointer, free the allocation, and return an error before copying. Use a small ownership guard that releases the allocation unless `SetClipboardData()` succeeds.

### 35. Clipboard replacement can destroy the existing clipboard and still fail

**Medium · Certain** — `src/clipboard.rs:161–206`

`EmptyClipboard()` happens before several potentially expensive allocations and conversions. Failure midway leaves an empty or partially populated clipboard.

The privacy marker excluding the restored Clip from Windows history is written last, so a failure before that point can also omit it.

**Smallest fix:** Allocate and populate the intended clipboard handles before calling `EmptyClipboard()`. Publish the privacy marker early, then the essential data, followed by optional formats. Distinguish partial success from complete failure.

### 36. The bitmap COM interface crosses apartments through an unchecked `Send` implementation

**Medium · Suspected** — `src/image.rs:16–22`, `35–47`, `src/main.rs:107`, `306–311`, `814–819`

An `IWICBitmap` created on the UI STA is moved directly to an MTA worker using a blanket `unsafe impl Send for Raw`.

This requires a valid cross-apartment guarantee for the actual object being transferred. The code does not establish that guarantee itself. The Microsoft WIC implementation may support this usage, so I would not claim a demonstrated runtime failure.

The worker threads also ignore COM initialization failures and never balance successful initialization with `CoUninitialize()`.

**Smallest fix:** Prefer transferring owned bitmap pixels or a properly marshalled interface. Otherwise document and enforce the necessary threading guarantee for the exact bitmap implementation. Add a COM apartment guard to worker threads.

### 37. Preview requests can create multiple workers for the same image

**Medium · Certain** — `src/main.rs:258–265`, `804–830`, `src/panel.rs:221–237`

`wanted_picture()` only checks whether a sharp result has arrived. It does not track a request already in progress.

While a large image is decoding, mouse movement and other panel changes can schedule additional timers and start further decodes of the same file.

An outdated result also identifies its destination using only an image ID and window handle.

**Smallest fix:** Track the in-flight image ID, panel generation and requested dimensions. Allow a single decoder to replace obsolete pending requests. Discard results belonging to an earlier panel or History.

### 38. Reentrant Windows callbacks can silently drop application work

**Medium · Certain** — `src/main.rs:97–101`, `347–354`, `622–633`, `654–685`, `727–734`

`with()` deliberately returns `None` during a nested mutable borrow. Several callers hold that borrow across Win32, clipboard, shell and rendering operations that may invoke callbacks.

A reentrant completion can reconstruct its owned result, fail to borrow `APP`, then drop the result without saving it. A reentrant paint can validate its update region without drawing.

**Smallest fix:** Extract necessary values under a short borrow, release it before potentially reentrant calls, then apply results afterward. Queue important deferred events instead of discarding them when the application is busy.

### 39. Cancelling the tray menu can open the panel

**Medium · Certain** — `src/tray.rs:17–27`, `145–161`

`Pick::Open` has the default discriminant zero.

`TrackPopupMenu()` with `TPM_RETURNCMD` also returns zero on cancellation or failure. The lookup therefore interprets a dismissed menu as Open.

**Smallest fix:** Assign nonzero command IDs, starting with `Open = 1`, and explicitly return `Pick::Nothing` for zero.

This is a particularly cheap, visible fix.

### 40. Opening through the tray can lose the intended paste destination

**Medium · Certain** — `src/tray.rs:153–156`, `src/main.rs:385–389`, `524–526`

The tray menu makes the hidden main window foreground. Choosing Open subsequently calls `GetForegroundWindow()` to identify the application that should receive the paste.

Depending on shell focus restoration, that window can be BetterClipboard itself or another shell window.

**Smallest fix:** Capture the previous usable external foreground window before activating the menu. Pass that target explicitly when opening the panel. Reject BetterClipboard's own windows as automatic paste targets.

### 41. Failed input injection is invisible to the user

**Medium · Certain** — `src/main.rs:690–720`

The return value of `SendInput()` is ignored. Modifier keys are synthesized as released without restoring their prior state.

An elevated application, desktop transition or partial input injection can prevent a paste or leave shortcut behavior inconsistent. The user receives no indication that manual paste is needed.

**Smallest fix:** Verify the number of injected events, handle held modifiers consistently, and show a brief **“Copied. Press Ctrl+V to paste.”** notification when automatic paste cannot be completed.

### 42. The panel can intercept IME composition keys

**Medium · Suspected** — `src/main.rs:176–181`, `590–609`, `src/panel.rs:239–263`

The message loop intercepts Enter, Escape, arrows and other keys before the standard edit control receives them.

While an IME composition or candidate window is active, those keys may be intended to select or commit composed text. Enter could instead paste a History Clip.

**Smallest fix:** Track composition state and leave composition-related keys to the edit control while the IME is active.

### 43. The preview can show a stale search result

**Medium · Certain** — `src/panel.rs:133–143`, `195–198`, `423–455`

The preview layout is cached by Clip ID alone.

Changing the search query while retaining the same selected Clip reuses the previous query's highlights and text window. Searching different terms in a long document can leave the preview showing an unrelated section.

**Smallest fix:** Invalidate `shown` when the query or selected match offset changes. Reuse the image bitmap separately where appropriate.

### 44. Display changes and remote sessions can leave the UI incorrectly sized or blank

**Medium · Certain** — `src/main.rs:478–496`, `723–838`, `1030–1080`, `src/draw.rs:237–249`

The manifest correctly enables PerMonitorV2 awareness, but the window procedures do not handle `WM_DPICHANGED` or display geometry changes.

The size and placement calculations also assume the panel fits the work area. A 700-DIP panel at 200% scaling requires 1,400 physical pixels of width.

Moving the setup dialog between differently scaled screens, reconnecting through RDP, or reducing the work area can produce off-screen controls or outdated scaling.

Direct2D resize and paint failures are also ignored, with no render-target recreation path.

**Smallest fix:** Handle DPI and display changes, recompute layout and font sizes, constrain windows to the available work area, and recreate device-dependent drawing resources after a recoverable target failure.

Automatically collapse preview when the full layout cannot fit.

### 45. High contrast is ignored, and session locking has no explicit privacy handling

**Medium · Certain** — `src/system.rs:97–117`, `src/draw.rs:63–103`, `src/main.rs:374–378`, `831–835`

Theme selection reads normal light/dark and accent settings. It does not inspect Windows high-contrast mode or use the corresponding system colors.

`WM_SETTINGCHANGE` refreshes the tray icon, leaving an already-open panel unchanged.

There is also no explicit session-lock or remote-disconnect handler. The app depends on ordinary deactivation to dismiss the panel.

**Smallest fix:** Detect high contrast and use system text, background, selection and highlight colors. Rebuild the visible theme on relevant settings changes. Dismiss the panel and cancel pending automatic paste on session lock or disconnect.

I cannot establish from the supplied code that clipboard content becomes visible on the secure lock screen itself.

### 46. Failed panel creation leaks native resources

**Medium · Certain** — `src/main.rs:534–550`, `905–907`

If `Canvas::for_window()` fails after window creation, the newly created window is left alive.

If creating the EDIT control fails, the panel window, font and brush can also be left allocated.

These paths would not appear in a normal successful 6,000-cycle test.

**Smallest fix:** Use temporary RAII guards for each native resource until ownership has been transferred into the completed `PanelWindow` or dialog.

---

## Search and performance

The following gains are estimates derived from the code and your measurements. I have separated predictable reductions in work or allocation from timing estimates that need benchmarking.

### 47. Every History mutation can force a complete synchronous search reload

**Medium · Certain** — `src/panel.rs:145–166`, `266–290`

`refresh()` discards both the loaded corpus and its background loading handle.

If a search is active when a new Clip arrives or the user pins a Clip, `find()` can synchronously reload the entire corpus.

Your measured corpus load is already 13–17 ms, exceeding the 10 ms search budget before actual searching begins.

A pin change does not alter any search text.

**Smallest fix:** Preserve the corpus for pin changes. For other mutations, update or reorder the affected corpus references, or prepare the replacement asynchronously while retaining the previous consistent snapshot.

**Expected gain:** Approximately **13–17 ms saved per unnecessary reload** at the measured History size. High confidence for avoiding that work.

### 48. Background search loading temporarily duplicates much of History in memory

**Medium · Certain** — `src/panel.rs:116–120`, `src/search.rs:141–169`

At 100,000 Clips and approximately 24 MB of text, a typical search load can simultaneously hold:

| Allocation | Approximate size |
|---|---:|
| Cloned Clip metadata | 4 MB |
| Complete log read | 29 MB or more |
| Lowercase search buffer | 25 MB |
| Search offsets | 0.8 MB |

That is roughly **59 MB of additional peak allocation**, before rendering resources.

Dropping the loading `JoinHandle` does not cancel the worker. Repeated opening and closing can temporarily overlap these allocations.

**Smallest fix:** Pass compact text descriptors to the loader and read the log in large reusable chunks directly into the folded corpus. Add cancellation checks between chunks.

**Expected gain:** Approximately **25–32 MB lower peak memory** on the supplied 100,000-Clip dataset, with another roughly 2 MB available from smaller descriptors. High confidence on memory, uncertain effect on load time.

### 49. The sparse search loader can use stale bytes after a short read

**Medium · Certain** — `src/search.rs:155–164`

The fallback loader calls `seek_read()` once and ignores the returned byte count.

A short successful read leaves the remainder of the buffer containing previous data or zeroes. That can produce incorrect matches, missing matches or text associated with the wrong Clip.

The History module already implements a complete positional read loop.

**Smallest fix:** Reuse the complete-read implementation and propagate unexpected EOF. Display a storage error instead of presenting an empty result set when corpus loading fails.

### 50. Compacted Histories can reopen much more slowly than the current benchmark

**Medium · Certain** — `src/history.rs:398–421`, `442–450`, `480–486`

`place()` performs a reverse linear ID lookup whenever an incoming ID is below `next_id`.

A freshly appended History with ascending IDs takes the fast path. A compacted History is written in recency order, which can differ substantially from ID order after many Duplicate copies and pastes.

Replaying 100,000 substantially reordered Clips can require billions of ID comparisons even though the compacted file contains one `ADD` per live Clip.

**Smallest fix:** Identify compacted snapshots explicitly so their initial records can be loaded directly. Alternatively, build a temporary ID index during replay and discard it afterward.

**Expected gain:** Remove a potential quadratic startup cost. A heavily reordered History could improve by orders of magnitude. Little benefit is expected for the already-measured ascending-ID case. High confidence in the complexity improvement.

### 51. Search creates up to 16 OS threads per keystroke

**Medium · Certain** — `src/search.rs:183–203`, `207–225`

The exact scan creates up to eight scoped threads. If loose matching is needed, another set of up to eight is created.

At ten keystrokes per second, a difficult query can create and destroy up to 160 threads per second while the panel is open.

**Smallest fix:** Create a small reusable worker group owned by the open panel. Have the calling thread process one range itself. Shut down workers on panel close.

**Expected gain:** Eliminate almost all per-keystroke thread creation and associated stack setup. A plausible saving is **0.2–1 ms per search** on the measured machine, with lower scheduling variability. Medium confidence in timing.

Benchmark before adopting this if the additional code meaningfully increases executable size.

### 52. Tag-only searches unnecessarily wait for the entire text corpus

**Medium · Certain** — `src/panel.rs:157–166`, `src/search.rs:73–83`, `179–182`, `320–326`

`Query::is_empty()` returns false for `/image`, `/file`, `/text` and `/pinned`.

The panel consequently joins or loads the full corpus. `Corpus::search()` then sees that the phrase is empty and immediately calls the metadata-only `browse()` function.

**Smallest fix:** Add a query predicate indicating whether text matching is required. Call `browse()` directly for tag-only searches.

**Expected gain:** Avoid up to the measured **13–17 ms corpus wait** when a tag is entered before background loading completes. A tag-only session can also avoid the corpus allocation entirely if loading is deferred or cancelled. High confidence.

### 53. Deleting an image can unnecessarily rewrite the complete text History

**Medium · Certain** — `src/history.rs:280–287`, `304–307`, `501–509`, `src/main.rs:581–587`

Every deletion sets `self.deleted = true`, including automatic removal of old images.

Image bodies are stored separately. Rewriting the entire log is unnecessary for removing their image data.

At the measured History size, deleting one screenshot can trigger roughly 29 MB of log writing and comparable reading when the panel closes. This is particularly unfortunate because the same cleanup path runs during paste.

**Smallest fix:** Set the urgent privacy-cleanup flag only when deleting a Clip with stored text or formatting. Let ordinary waste-based compaction handle image metadata.

**Expected gain:** Avoid approximately **29 MB of writes per unnecessary compaction** on the measured dataset, plus corresponding reads and a flush. High confidence.

### 54. Large text saves allocate two complete record buffers

**Medium · Certain** — `src/history.rs:453–462`, `553–573`

`add_record()` allocates and copies the complete payload. `frame()` allocates another buffer and copies that payload again.

For a maximum-sized 64 MB Clip, the second buffer alone adds approximately 64 MB of temporary memory. This is in addition to the captured text and formatting.

**Smallest fix:** Allocate a single record buffer containing reserved header space followed by the payload. Fill the header after calculating the checksum over the payload slice.

**Expected gain:** Up to **64 MB lower peak allocation** and one fewer 64 MB memory copy per maximum-sized Clip. High confidence. Ordinary short-copy timing is unlikely to change appreciably.

### 55. The History vector can double its committed capacity after one new Clip

**Low · Certain** — `src/history.rs:393`, `442–450`

Replay finishes with `shrink_to_fit()`. The first new unique Clip then requires growth if the vector has no spare capacity.

With 100,000 40-byte Clips, a typical doubling allocation grows the vector from roughly 4 MB to 8 MB.

The extra capacity remains committed while idle.

**Smallest fix:** Reserve a modest amount of additional capacity explicitly after replay, and grow in controlled blocks for large Histories.

**Expected gain:** Up to roughly **3.5–4 MB lower idle allocation** immediately after growth at 100,000 Clips, depending on allocator behavior. Medium-to-high confidence.

### 56. The measured save time should be removed from the UI thread before optimizing the checksum

**Medium · Suspected** — `src/history.rs:188–201`, `460–469`, `src/main.rs:296–302`

The durable flush is the strongest candidate for most of the measured 4.6 ms save time. The linear fingerprint scan also reads approximately 4 MB of metadata for a unique Clip at 100,000 entries.

A permanent hash table would accelerate lookup but increase idle memory considerably.

**Smallest fix:** First move the ordered save operation onto a storage worker. Retain one durable flush per accepted Clip. If profiling later identifies the scan as significant, consider a compact fingerprint filter or side index.

**Expected gain:** Potentially remove most of the **4.6 ms UI-thread blockage per copy**. This would improve responsiveness and capture reliability without reducing actual durability latency. Medium confidence in the breakdown.

I would retain `sync_data()`.

### 57. The reported 0.1 MB working set is not the application's idle memory cost

**Low · Certain** — `src/main.rs:223–226`, `355–357`, `587`, `937`

`SetProcessWorkingSetSize(-1, -1)` asks Windows to evict resident pages. It does not release live allocations or eliminate committed memory.

Calling it after ordinary closes can also cause page faults during the next open.

The meaningful idle figures are the measured 1.6 MB before opening and 4–14 MB committed afterward. The upper end exceeds the specification's 10 MB target.

**Smallest fix:** Benchmark repeated opens with trimming disabled, and separately measure private committed bytes, private working set and page faults. Retain trimming only where it provides a demonstrated benefit after genuinely large allocations.

**Expected gain:** No guaranteed commit reduction. Potentially fewer page faults and lower warm-open latency. Low confidence in a specific timing improvement.

### 58. First opening can be delayed by synchronous caret discovery

**Medium · Suspected** — `src/main.rs:450–475`, `524–537`

`AccessibleObjectFromWindow()` and `accLocation()` communicate with an external application before BetterClipboard creates its panel.

`IsHungAppWindow()` is helpful, but a responsive application can still have a slow accessibility provider. This can make the long tail of opening latency much worse than the measured 34 ms.

**Smallest fix:** Keep the fast `GetGUIThreadInfo()` path. Give accessibility-based caret discovery a bounded asynchronous opportunity and fall back to the mouse when it exceeds that budget.

**Expected gain:** Little on already-fast applications. Potentially tens or hundreds of milliseconds on slow providers. High confidence in removing the unbounded dependency, low confidence in average savings.

### 59. Several search behaviors do not match the specified ranking

**Low · Certain** — `src/search.rs:190–203`, `279–315`, `320–326`, `353–365`

Three differences stand out.

- Loose results are sorted by typo cost before recency. The specification says newest first within each group.
- Fuzzy search ignores content after the first 4,096 bytes without that limitation appearing in the specification.
- A typo in the first letter cannot match because candidates must begin with the query's first byte.

For example, `jithub` cannot find `github` through the substitution matcher.

**Smallest fix:** Decide whether the current cost-based ranking is intentional. If the written specification wins, preserve recency and remove the sort. Extend first-letter handling selectively and explicitly document the fuzzy-search reach if retained.

Removing the sort also avoids an unnecessary allocation and sorting pass for loose matches.

### 60. Long search queries are silently truncated

**Low · Certain** — `src/main.rs:842–845`, `852–862`

The EDIT control can contain more text than the fixed 512-unit buffer used by `window_text()`.

Pasting a long search produces a visible query that differs from the actual search. Ctrl+Backspace can also calculate its deletion boundary using incomplete content.

**Smallest fix:** Read the actual edit length and allocate accordingly, or explicitly set a matching edit-control limit.

---

## Small user-facing improvements with negligible weight

### 61. Prevent accidental repeated Clip deletion

**Medium · Certain** — `src/main.rs:591–605`, `src/panel.rs:258–260`, `278–290`

Holding Ctrl+D produces repeated `WM_KEYDOWN` events. Each deletion selects another row, allowing one held shortcut to delete many Clips, including pins.

**Smallest fix:** Ignore repeated keydown events for Ctrl+D and Ctrl+P using the previous-key-state bit in `lParam`. Keep repeat behavior for navigation.

### 62. Make missing images recoverable and accurately described

**Low · Certain** — `src/panel.rs:405–432`, `640–643`, `src/main.rs:814–819`

A missing thumbnail can initially produce **“This picture's file is gone”** even when the full image exists. A failed full-image load sends no completion, so the panel never learns why loading failed.

**Smallest fix:** Distinguish loading, missing and failed states. Regenerate a missing thumbnail from a successfully decoded full image.

### 63. Show recording failure persistently

**Medium · Certain** — `src/main.rs:229–243`, `275–280`, `src/tray.rs:45–50`, `src/panel.rs:475–482`

Save errors currently rely heavily on temporary tray notifications. Those can be suppressed or missed.

A full disk or missing drive deserves the same persistent visibility as Pause.

**Smallest fix:** Add a recording-error state to the existing tray icon and reuse the panel's paused-status strip for **“Saving stopped — disk full”** or **“History drive unavailable.”**

This requires no polling, additional window or background timer.

### 64. Do not make plain-text paste depend on reading formatting

**Low · Certain** — `src/main.rs:663–673`

Shift+Enter still reads the stored formatting before deciding to paste plain text.

A Clip whose text is intact but whose formatting cannot be read will fail even when the user explicitly requests plain text.

**Smallest fix:** Skip `history.formatting()` entirely for plain-text paste.

**Expected gain:** Avoid reading and allocating up to nearly **64 MB** of unnecessary formatting for exceptional Clips. High confidence.

---

## What I would leave alone

Five things I specifically checked that are sound in the supplied implementation.

1. **Normal text append ordering** — `src/history.rs:453–469`  
   The in-memory list is updated only after the record write and durable flush succeed. This is the right basic ordering.

2. **Duplicate confirmation** — `src/history.rs:188–205`, `228–235`  
   Fingerprints narrow the candidate search, and actual content is compared before treating Clips as Duplicates. Formatting replacement also preserves the existing ID and pin.

3. **Normal clipboard ownership and handle transfer** — `src/clipboard.rs:33–45`, `209–221`  
   Clipboard closing is guarded by `Drop`, and successfully published global memory is transferred to Windows. The missing lock-failure check is the specific exception identified above.

4. **Exact search across the contiguous corpus** — `src/search.rs:12–15`, `166–175`, `228–276`  
   The invalid UTF-8 separator prevents ordinary text searches from matching across Clip boundaries. Searching contiguous text is a good fit for the measured workload.

5. **Release configuration and lazy loading** — `Cargo.toml:54–64`, `build.rs:11–15`, `src/draw.rs:152–176`  
   Fat LTO, one code-generation unit, stripping, delayed DLL loading and the software rendering target are appropriate choices. At 0.54 MB, I would not introduce a packer or sacrifice search performance for speculative executable-size savings.

## The three changes I would make first

| Priority | Change | Main benefit |
|---|---|---|
| **1** | Make History moves, replacement and recovery transactional. Protect unrelated files and preserve the source until the new location is committed. | Prevent permanent History loss and unintended file deletion. |
| **2** | Replace detached capture and preview threads with bounded, ordered workers and owned result queues. Add capture generations and clipboard sequence tracking. | Prevent missed copies, late screenshots, unsafe message ownership and memory spikes. |
| **3** | Fix the Unicode search crash, privacy-marker failure behavior and deletion recovery, then remove forced Explorer restart from the default setup path. | Eliminate a reproducible crash, close privacy gaps and remove the observed 30-second setup delay. |

The existing architecture is worth keeping. The measured idle CPU, executable size, normal opening speed and search performance are already strong. The greatest improvement now would be making the failure paths as dependable as the normal path.