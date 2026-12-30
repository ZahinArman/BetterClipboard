# BetterClipboard version 1

Status: ready-for-agent

## Problem Statement

The clipboard history built into Windows loses everything except pinned items on restart, keeps only 25 items, skips anything over 4 MB, and fills up with repeats. The user cannot rely on finding something they copied earlier.

## Solution

A tiny native app for Windows 11 takes over Win+V. It keeps a **History** that survives restarts, never shows a **Duplicate** twice, and finds any **Clip** as fast as the user can type. It looks as minimal as the Windows panel and uses almost no memory, CPU or disk.

It is for the user and one cousin, both on Windows 11. A public release may come later.

## User Stories

### Remembering

1. As a user, I want my **History** to survive restarts, so that I never lose what I copied.
2. As a user, I want text kept until I delete it, so that I can find something from months ago.
3. As a user, I want formatted text to keep its formatting, so that it pastes the way I copied it.
4. As a user, I want images and screenshots remembered, so that I can paste them again.
5. As a user, I want copied files remembered as **File references**, so that I can paste them again without using extra disk space.
6. As a user, I want each **Clip** saved to disk right away, so that a crash loses at most the copy being saved.
7. As a user, I want a **Duplicate** to move the existing **Clip** to the top, so that I never see the same thing twice.
8. As a user, I want the same text with different formatting treated as a **Duplicate**, so that I don't see two rows that look identical.
9. As a user, I want **Private copies** skipped, including incognito copies, so that marked passwords are not kept.
10. As a user, I want to pause and resume recording, so that I can copy something without it being remembered.

### Finding and pasting

11. As a user, I want Win+V to open the panel next to where I'm typing, so that I don't have to look for it.
12. As a user, I want to type right away to search, so that I don't have to click first.
13. As a user, I want results to update on every key press with no visible delay, so that searching feels instant.
14. As a user, I want the best match first, so that I rarely need to scroll.
15. As a user, I want small typos and skipped letters forgiven, so that "gthb" finds "github".
16. As a user, I want to type `/image` to see only images, and plain "image" to see images first and then matching text, so that I can find a screenshot.
17. As a user, I want to use the arrow keys and Enter, or click, to paste into the app I was using.
18. As a user, I want Shift+Enter or Shift+click to paste without formatting. Shift+Enter also keeps the panel open, so that I can paste several **Clips** in a row.
19. As a user, I want Esc to close the panel without changing anything.
20. As a user, I want a **Clip** I paste to move to the top, so that it is handy next time.
21. As a user, I want the **Clip** placed on the clipboard when the app can't paste for me, so that I can press Ctrl+V myself.
    - I also want to open and close a preview next to the list with one key or click, so that I can read a long **Clip** before pasting it.

### Managing

22. As a user, I want to pin a **Clip**, so that it stays at the top and is never deleted automatically.
23. As a user, I want to delete one **Clip** instantly.
24. As a user, I want to clear everything except **Pinned clips**, with a question first, so that I don't do it by accident.
25. As a user, I want the oldest images removed past a limit, so that screenshots don't fill my disk.

### Setting up

26. As a new user, I want one small file that sets itself up on first launch, so that I don't have to run scripts.
27. As a new user, I want to choose the folder that holds my **History**, so that I control where it lives.
28. As a new user, I want to choose whether the app takes over Win+V and starts with Windows.
29. As a user, I want to be told if my **History** folder is missing, so that I don't mistake it for lost data.
30. As a user, I want to move the **History** to another folder later.
31. As a user, I want uninstalling to restore my Windows settings and ask whether to keep my **History**.

## Limits

These are targets to test against, not measurements.

| Thing | Limit |
|---|---|
| App size | under 1 MB, one file |
| Memory while idle | under 10 MB |
| CPU while idle | 0%, woken only by a copy or the shortcut |
| Opening the panel | under 50 ms |
| Search per key press | under 10 ms with 100,000 text **Clips** |
| Images on disk | 1 GB in total, oldest removed first |
| One copy | 64 MB, larger ones are skipped |

If memory and search speed conflict, speed wins while the panel is open and memory wins while it is closed.

## Implementation Decisions

### Shape

- Rust directly on Win32, with no UI framework. See ADR 0001.
- The **History** is one module that owns storage, **Duplicates**, search, pins, limits and deletion. It knows nothing about the Windows clipboard or the panel.
- The app reacts to clipboard change notifications from Windows. It never polls.

### Recording

- Text made only of spaces or line breaks is skipped.
- If a copy has text, it is a text **Clip**, even when it also carries a picture (Excel cells, for example).
- A copy is private if it carries the marker that excludes it from clipboard monitors, or the marker that sets "can include in clipboard history" to zero. The marker that only blocks cloud upload does not make it private.
- No exception is made for browsers. Chrome writes the same markers for incognito copies and for passwords copied from its password page, so they cannot be told apart.
- **Duplicates** are found with one fingerprint lookup, then confirmed by comparing the content. This happens after the copy finishes, so it never slows the copy.
- The 64 MB limit applies to the size as saved, not the raw size. An uncompressed screenshot of two 4K monitors is already about 66 MB.
- The 1 GB image limit counts unpinned images only. Otherwise a large set of pinned images would cause every new image to be removed at once.

### Search

- Capitals are ignored. Results are grouped in this order, newest first within each group:
  1. The exact phrase, starting at the beginning of a word
  2. The exact phrase anywhere else, such as inside a word
  3. All the words, in any order
  4. Skipped letters or small typos
- Group 4 matches within single words only, and appears only when the first three groups don't fill the panel.
- The panel opens with the newest unpinned **Clip** selected, so Enter never pastes an old pin by accident.
- A tag at the start shows one kind only: `/image`, `/file`, `/text` or `/pinned`. A search can follow it, such as `/pinned git`. The start of a tag and its plural also work.
- Typing "image" or "images" lists all images first, then text that contains the word.
- Without a search, **Pinned clips** come first. During a search, rank alone decides the order.

### Shortcut and pasting

- Tab, or the button beside the search box, opens and closes the preview. The app remembers the choice.
- If Win+V can't be freed, or the user leaves that box unticked, Win+Alt+V opens the panel.
- Inside the panel, Ctrl+P pins or unpins and Ctrl+D deletes the selected **Clip**.
- The app frees Win+V through a per-user Windows setting and turns off the built-in history. It makes the change itself, without PowerShell or admin rights. The taskbar may restart once.
- This also turns off the Windows Win+Shift+V shortcut.
- Reports on whether this setting works are mixed. Test it on the user's PC before building on it.
- The app runs without admin rights. In admin windows, Win+V may not open the panel and automatic pasting may not work.

### History folder

- Setup copies the app to `Programs\BetterClipboard` in the user's local app data and lists it in the Windows installed apps.
- The first-launch screen lets the user choose the folder.
- The default is a BetterClipboard folder inside the user's private Windows app data folder.
- If the chosen folder already holds a **History**, the app uses it. This covers reinstalling Windows or the app.
- If the folder is missing at startup, the app says so and stops recording until the folder is back or another is chosen. It never starts an empty **History** silently.
- A tray menu entry moves the **History** to another folder. The old copy is deleted only after the new one is checked.
- The app warns when the chosen folder is synced to the cloud, on a network, on a removable drive, or readable by other users of the PC.
- The **History** is not encrypted. Anyone who can read the folder can read it.

### Look

- A small floating panel that follows the Windows light or dark mode, with a search box on top and slim rows below. No emoji or GIF tabs.
- A tray icon with pause, clear, move history, uninstall and quit. It shows when recording is paused, and pause lasts until the user turns it off.
- Three clickable mockups come first, at real size, in light and dark. They cover text, images, **File references**, **Pinned clips**, search, no results, an empty **History**, a missing folder, and the first-launch screen. They are in the `mockups` folder next to this spec. The user chose List and Preview combined, with an easy switch between them, and asked for the real app to be built from that.
- The panel draws itself, so screen readers can use the search box but not the list. That has to be solved before a public release.

## Testing Decisions

- Tests check what the user would notice, not how the code works inside.
- Main seam: the **History** module, used through its public interface against a temporary folder. It covers restarts, interrupted saves, **Duplicates**, ranking, pins, limits, deletion, and moving or losing the folder.
- Ranking gets a fixed set of realistic **Clips** with searches and the result expected first.
- Speed, memory and app size are measured on the release build against the limits above.
- The Win+V takeover, pasting into other apps, and uninstalling are checked by hand on a real PC.
- There are no existing tests in this repo to follow.

## Out of Scope

- Syncing between PCs
- Reading text inside screenshots
- Editing **Clips**, folders and tags
- Emoji and GIFs
- Automatic updates
- A large settings page
- Encryption
- Importing the existing Windows clipboard history
- Windows 10
- Public release, including an installer and code signing. Windows may show an "unknown publisher" warning.

## Further Notes

First two jobs, which can be done in either order:

1. Test the Win+V takeover on the user's PC.
2. Make the three mockups, using the `impeccable` and `frontend-design` skills.
