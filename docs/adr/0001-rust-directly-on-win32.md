# Rust directly on Win32, with no UI framework

The app must be one file under 1 MB, idle under 10 MB of memory at 0% CPU, open in under 50 ms, and search 100,000 text clips in under 10 ms per key press. We write it in Rust against the Windows API and draw the window ourselves, because a web-based UI cannot meet those limits and a UI framework spends much of them before we start.

## Consequences

Visual changes cost more than they would in a framework, so the look is chosen and signed off in a throwaway prototype before the real window is written.
