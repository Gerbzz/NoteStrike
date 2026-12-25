<p align="center">
  <img src="assets/branding/NoteStrike-geometric.svg" alt="NoteStrike: three text strips turn into a folded note" width="128" height="128">
</p>

<h1 align="center">NoteStrike</h1>

<p align="center"><strong>A fast, byte-honest plain-text desktop editor written in Rust.</strong><br>
Strike Dark-Studio workspace, resizable document sidebar, synchronized line-number gutter, atomic saves, honest encodings, and automatic crash recovery.</p>

<p align="center">
  Status: <strong>alpha</strong> · Part of the PWDS Strike suite
</p>

![NoteStrike editing a sample checklist in the light theme, with two tabs and the status bar showing line, column, line endings and encoding](assets/screenshots/notestrike-editor-light.png)

*Historical 0.2 baseline frame captured via `notestrike --capture` (see [docs/screenshots.md](docs/screenshots.md) and `scripts/ci_capture.py` for regenerating captures of the modernized 2026 Strike Dark-Studio workspace).*

## Why NoteStrike

NoteStrike replaces Notepad for everyday text files: configs, logs, release notes, checklists, and READMEs. It stays fast, lightweight, and focused on plain text — no project indexing, no plugin runtime, no wiki databases — while bringing a clean 2026 PWDS Strike Dark-Studio desktop experience:

- **Cohesive Strike Studio workspace.** Deep obsidian canvas (`#111318`), structured studio panels (`#181B22` / `#1F242E`), and `#F97316` Strike orange accents (plus a WCAG AA-verified Light theme and OS-following System theme).
- **Resizable workspace sidebar (`Ctrl+B`).** Switch open documents, reopen recent files in one click, and inspect live document structure (lines, words, characters, byte volume, encoding, line endings, and disk sync state). Automatically tucks away in narrow side-by-side windows.
- **Synchronized line-number gutter (`Ctrl+Shift+L`).** Wrapped-line-aware monospace gutter and active cursor line band, plus searchable **Command Palette (`Ctrl+Shift+P` / `F1`)**.
- **Safe atomic saves.** Writes to a temporary file in the same folder, `fsync`s to disk, preserves Unix file permissions, and atomically replaces the target. An interrupted save leaves the original untouched.
- **Honest encodings & line endings.** Detects UTF-8 (± BOM), UTF-16 LE/BE (± BOM), and Windows-1252, and preserves CRLF/LF/CR on save. Undecodable bytes are counted and flagged before saving can overwrite them.
- **Crash recovery.** Unsaved text is journaled in the background and offered back after a crash or forced shutdown.

## Features

### Studio workspace & editing
- Plain-text editing in tabs (`New`, `Open`, `Open recent`, `Open folder`, `Save`, `Save as`, `Save all`, `Close tab`).
- Resizable, collapsible **Workspace Sidebar** (`Ctrl+B`) with Open Documents, live Document Inspector, Markdown Heading Outline & `[[WikiLink]]` Backlinks, Folder Workspace browser, and Recent Files history.
- Resizable **Live Markdown Split Preview** (`Ctrl+Shift+M`) rendering headings, quotes, code fences, task checklists, and clickable `[[WikiLinks]]` without altering raw text bytes.
- **Normal-exit session restore** (`session.json`, toggleable in `View > Restore previous session on startup`) alongside automatic crash-recovery journaling.
- **Synchronized Line-Number Gutter** (`Ctrl+Shift+L`) and subtle active-line highlight band.
- **Searchable Command Palette** (`Ctrl+Shift+P` or `F1`) for keyboard-first access to every editor, encoding, line-ending, view, and theme command.
- **Find and Replace** (`Ctrl+F` / `Ctrl+H`): match case, whole word, wrap around, live match counter, and inline match highlighting in the editor canvas.
- Go to line (`Ctrl+G`), undo/redo, cut/copy/paste, select all, word wrap (`Alt+Z`), text zoom (`50%–400%`), and persisted Strike Dark / Light / System themes.
- Open files from the command line (`notestrike a.txt b.log`) or drag and drop them onto the window.

### Encodings and line endings
- Detects UTF-8, UTF-8 with BOM, UTF-16 LE/BE (with or without BOM, sniffed from NUL patterns), and falls back to Windows-1252 for legacy single-byte files.
- Damaged UTF-8 or UTF-16 is decoded as far as possible. A diagnostic banner shows how many byte sequences could not be decoded and where the first one is, with one-click buttons to reopen in Windows-1252 or UTF-16 LE. Saving asks first before U+FFFD replacements become permanent.
- Saving in Windows-1252 refuses unrepresentable characters and offers UTF-8 instead (never silently writes `?`).
- Detects CRLF, LF, and CR line endings and preserves them on save; mixed line endings are reported clearly.

### Not losing work
- **Atomic saves:** temp file in the same folder, `fsync`, permission preservation, and atomic rename with Windows sharing-violation retry.
- **External changes:** open files are polled every 2 seconds and SHA-256 verified at save time. External edits or deletions prompt Reload, Keep my version, Overwrite, or Save As.
- **Read-only files** are detected on Windows and Unix and offered Save As.
- **Unsaved-change prompts** on tab close, window close (`Alt+F4` / `Cmd+Q`), and `File > Exit`.
- **Crash/session recovery:** unsaved tabs are journaled ~1 second after typing pauses (`%LOCALAPPDATA%\PWDS\NoteStrike\recovery` on Windows, `~/Library/Application Support/NoteStrike/recovery` on macOS, `$XDG_DATA_HOME/notestrike/recovery` on Linux). Settings roam cleanly in `%APPDATA%\PWDS\NoteStrike\settings.json` (with automatic non-destructive migration from earlier builds).

## Keyboard shortcuts

| Action | Windows / Linux | macOS |
|---|---|---|
| Command palette | `Ctrl+Shift+P` or `F1` | `Cmd+Shift+P` or `F1` |
| New tab / Open / Save / Save as | `Ctrl+N` (`Ctrl+T`) / `Ctrl+O` / `Ctrl+S` / `Ctrl+Shift+S` | `Cmd+N` (`Cmd+T`) / `Cmd+O` / `Cmd+S` / `Cmd+Shift+S` |
| Close tab / Next / previous tab | `Ctrl+W` / `Ctrl+Tab` / `Ctrl+Shift+Tab` | `Cmd+W` / `Ctrl+Tab` / `Ctrl+Shift+Tab` |
| Toggle workspace sidebar | `Ctrl+B` | `Cmd+B` |
| Toggle line numbers / word wrap | `Ctrl+Shift+L` / `Alt+Z` | `Cmd+Shift+L` / `Alt+Z` |
| Undo / Redo | `Ctrl+Z` / `Ctrl+Y` | `Cmd+Z` / `Cmd+Shift+Z` |
| Find / Find next / Find previous | `Ctrl+F` / `F3` / `Shift+F3` | `Cmd+F` / `F3` (`Cmd+G`) / `Shift+F3` (`Cmd+Shift+G`) |
| Find and replace | `Ctrl+H` | `Cmd+Option+F` |
| Go to line | `Ctrl+G` | `Cmd+L` |
| Zoom in / out / reset | `Ctrl+Plus` / `Ctrl+Minus` / `Ctrl+0` | `Cmd+Plus` / `Cmd+Minus` / `Cmd+0` |
| Dismiss palette, find bar, or dialog | `Esc` | `Esc` |

## Coming from NoteStrike 0.1 (Markdown notebook)

NoteStrike 0.1 stored notes in a user-chosen folder (`DIR/notes/*.md`) with front matter. **NoteStrike 0.2 never deletes, moves, or rewrites those notes:**
- **Import as plain files:** `File > Import NoteStrike 0.1 notebook…` (or `notestrike-cli import-notebook NOTEBOOK_DIR DEST_DIR`) copies each note body to `DEST_DIR/<title>.md` without touching the original folder.
- **Open directly:** any 0.1 `.md` file opens directly through `File > Open`.

## Build and verification

Requires stable Rust (`1.95+`, tested with `1.96.1`).

```powershell
cargo fmt --all -- --check
cargo clippy --locked --all-features --all-targets -- -D warnings
cargo test --locked --all-features
cargo build --release --locked
```

`cargo build --no-default-features` builds only the GUI-free core library and `notestrike-cli`. Set `NOTESTRIKE_DATA_DIR` to override both `settings.json` and the `recovery/` folder for portable runs or isolated tests.

## Credits and licenses

- Built with [egui / eframe](https://github.com/emilk/egui) (MIT OR Apache-2.0), [rfd](https://github.com/PolyMeilex/rfd) (MIT), [image](https://github.com/image-rs/image) (MIT OR Apache-2.0), [sha2](https://github.com/RustCrypto/hashes) (MIT OR Apache-2.0), [uuid](https://github.com/uuid-rs/uuid) (MIT OR Apache-2.0), [serde_json](https://github.com/serde-rs/json) (MIT OR Apache-2.0), and [same-file](https://github.com/BurntSushi/same-file) (MIT OR Unlicense).
- Uses system-installed fonts at runtime (`Segoe UI` and `Cascadia Mono` / `Consolas` on Windows; `DejaVu Sans` / `DejaVu Sans Mono` on Linux) and never redistributes font files.
- The geometric folded-note mark (`assets/branding/NoteStrike-geometric.*`) and historical NoteStrike mark ([provenance](assets/branding/provenance.json)) are original PWDS Strike artwork. The [PWDS logo](assets/branding/PWDS-logo.png) appears only in `Help > About`.

NoteStrike is a [ProWebDevSolutions](https://prowebdevsolutions.com) project. This checkout makes no first-party license grant. See [SOURCE_SCOPE.md](SOURCE_SCOPE.md).
