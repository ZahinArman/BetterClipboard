# BetterClipboard

A tiny native clipboard history for Windows 11 written in Rust directly on Win32, Direct2D, DirectWrite, and WIC.

## Features

- Replaces the built-in Windows clipboard history (`Win+V`), with `Win+Alt+V` fallback
- Floating panel following Windows light/dark mode with an optional side-by-side preview (`Tab`)
- Instant search with phrase, word, and typo/subsequence matching, plus `/image`, `/file`, `/text`, and `/pinned` filters
- Supports text, images, and file references, with pinning (`Ctrl+P`), deleting (`Ctrl+D`), and plain-text pasting (`Shift+Enter` keeps the panel open, `Shift+Click` closes it)
- Skips private clipboard entries (such as password managers and incognito copies)
- System tray menu to pause recording, clear history, move the history folder, uninstall, or quit

## Build

Requires Windows and a Rust toolchain supporting the 2024 edition.

```sh
cargo build --release
```

The built executable is written to `target/release/BetterClipboard.exe`.

## License

Licensed under the [MIT License](LICENSE).
