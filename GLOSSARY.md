# BetterClipboard

A clipboard history for Windows that remembers what the user copied across restarts and finds it again quickly.

## Language

**Clip**:
One remembered thing the user copied: text (with its formatting, if it had any), an image, or a **File reference**.
_Avoid_: Item, entry, record, snippet

**History**:
Every **Clip** currently remembered, most recently copied first.
_Avoid_: Clipboard (that is the single thing Windows will paste right now), log, database

**Duplicate**:
A copy with exactly the same text, image or files as an existing **Clip**; a difference in formatting alone does not count. It never becomes a second **Clip**; the existing one takes the newest formatting and moves to the top of the **History**.
_Avoid_: Similar clip, near match

**Pinned clip**:
A **Clip** the user chose to keep at the top. Only the user can delete it, one at a time; it survives clearing the **History** and the image limit.
_Avoid_: Favourite, starred clip

**File reference**:
A **Clip** that remembers where copied files are, not what is in them. It stops working if the files are moved or deleted.
_Avoid_: File clip, copied file

**Private copy**:
A copy that the app it came from marked as not to be remembered. It never becomes a **Clip**.
_Avoid_: Password, sensitive clip
