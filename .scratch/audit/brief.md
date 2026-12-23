# Audit brief: BetterClipboard

Read-only review. Don't change files, don't build, don't run the app, don't run git commands that write.

BetterClipboard is a native Windows 11 clipboard history in Rust on raw Win32 (`windows` crate 0.62), Direct2D software target, DirectWrite and WIC. It replaces Win+V. The owner's rule: as light as possible in size, RAM, CPU and disk; "it should feel like nothing is running at all"; search must feel instant; history must never be lost.

Read every file in `src/`, plus `build.rs`, `Cargo.toml`, `assets/app.manifest`, `.scratch/v1/spec.md` (what it must do) and `GLOSSARY.md`. `src/shots.rs` and `src/history_tests.rs` are test-only. Ignore `target/` and `.scratch/v1/mockups/`.

## Measured now (release build)

- Exe 0.54 MB. No D2D/DWrite/WIC DLLs loaded until the panel first opens.
- Waiting: 0 CPU cycles in 10 s, 0.1 MB private working set after `SetProcessWorkingSetSize(-1,-1)`, 1.6 MB committed before the first open, 4 to 14 MB committed after opens. 6,000 open/close rounds: handles and GDI objects flat, commit settles near 5 MB.
- Shortcut press to panel in front: 34 ms first time, 9 to 14 ms after. Process launch to ready: 15 ms.
- 100,000 clips / 24 MB text: open history 19 to 20 ms, load search text 13 to 17 ms, exact search 1.4 to 3.2 ms, loose search up to 7.5 ms, saving one copy about 4.6 ms.

## Known already, don't report

- Quitting with a window open crashed inside D3D10Warp at process exit. Fixed at the end of `main()`.
- The panel has no screen-reader support, history is not encrypted, app is unsigned. All accepted for version 1.

## Look for

1. Ways to lose or corrupt history: crash or power loss in the middle of a save, compaction, `move_to`, folder on a drive that vanishes, disk full, bad records, id reuse, image files out of step with the log.
2. Real bugs: wrong Win32 or COM use, reentrancy, leaks, use after free, unsound `unsafe`, thread races (image saving, search loading, preview loading), clipboard handling with slow or odd apps, delayed rendering, missed copies when many arrive quickly, focus and paste going to the wrong window, multi-monitor and mixed DPI, high contrast, RDP and lock screen.
3. Privacy: anything private that could still be saved, or deleted text that stays on disk.
4. Setup, Win+V takeover and uninstall in `src/system.rs`. On a real PC `RmShutdown` on Explorer took 30 seconds, first logged "could not be shut down", then forced it. Why, and what is the fastest safe way to restart the taskbar or avoid restarting it? Note that our UI thread doesn't pump messages during that call.
5. Making it measurably lighter or faster: idle commit, first opening (34 ms), saving a copy, search, exe size, disk use, wakeups. Only suggestions with a real, stated gain. Say what you expect each to save and how sure you are.
6. Small things that would make it clearly better for the user without adding weight.

## Answer format

A list ranked by importance. For each finding: `file:line`, severity (high, medium, low), what is wrong, a concrete way it goes wrong, and the smallest fix. Mark each one "certain" (you traced it in the code) or "suspected". Check the code before claiming something: no generic advice, no style remarks. End with up to five things you checked that are fine, and the three changes you would make first.
