<p align="center">
  <a href="https://gerbzz.github.io/NoteStrike/"><strong>NoteStrike website</strong></a>
  &nbsp; · &nbsp; <a href="https://github.com/Gerbzz/NoteStrike/releases/latest">Windows download</a>
  &nbsp; · &nbsp; <a href="https://gerbzz.github.io/NoteStrike/#ch-timeline">Gallery</a>
</p>

<p align="center">
  <img src="assets/branding/NoteStrike.png" alt="Approved NoteStrike PWDS Strike v2 logo" width="128" height="128" />
</p>

<h1 align="center">NoteStrike</h1>

<p align="center">
  <strong>A fast, byte-honest plain-text and Markdown desktop editor written in Rust.</strong><br />
  Strike Dark-Studio workspace, resizable document sidebar, synchronized line-number gutter, honest encodings, atomic saves, and automatic crash recovery.
</p>

<p align="center">
  Native Rust &amp; egui &nbsp; · &nbsp; Windows x64 &nbsp; · &nbsp; <a href="SOURCE_SCOPE.md">Source scope</a> &nbsp; · &nbsp; <a href="https://github.com/Gerbzz/NoteStrike/actions/workflows/release-windows.yml">Windows builds</a> &nbsp; · &nbsp; <a href="PROJECT.md">Architecture guide</a>
</p>

<p align="center">
  <a href="https://gerbzz.github.io/NoteStrike/"><img src="assets/screenshots/notestrike-damaged-utf8-dark.png" width="100%" alt="NoteStrike dark theme flagging an undecodable UTF-8 byte at offset 87 and mixed CRLF/LF line endings, with one-click reopen buttons" /></a>
</p>

<p align="center">
  <em>Real Windows capture produced via <code>notestrike --capture</code> (see <a href="docs/screenshots.md">docs/screenshots.md</a> and <code>scripts/ci_capture.py</code> for regenerating frames of the 2026 Strike Dark-Studio workspace).</em>
</p>

## Quick start

<p align="center">
  <img src="docs/assets/notestrike-overview.svg" alt="Byte-Honest encodings, Atomic Save with SHA-256 checks, and Crash Recovery." width="100%" />
</p>

1. Download [`NoteStrike-windows-x64.zip`](https://github.com/Gerbzz/NoteStrike/releases/latest), extract it, and open `notestrike.exe` (or open files directly from the command line: `notestrike a.txt b.log`).
2. Press <kbd>Ctrl+Shift+P</kbd> (or <kbd>F1</kbd>) for the searchable **Command Palette**, <kbd>Ctrl+B</kbd> to toggle the **Workspace Sidebar**, <kbd>Ctrl+Shift+L</kbd> for the **Line-Number Gutter**, and <kbd>Ctrl+Shift+M</kbd> for **Live Markdown Split Preview**.
3. Run `notestrike-cli.exe inspect FILE` to check a file's detected encoding, BOM, line-ending counts, invalid byte offsets, and SHA-256 hash without opening a window.
4. Set `NOTESTRIKE_DATA_DIR` to redirect both `settings.json` and the `recovery/` journal for portable runs or isolated testing.

> NoteStrike has zero telemetry, zero network calls, and zero background daemons. Every save writes to a temp file in the same folder, `fsync`s to disk, verifies the `DiskSnapshot` SHA-256 against external edits, and atomically replaces the target.

## Workspace & safety gallery

<table>
  <tr>
    <td width="50%" valign="top">
      <a href="assets/screenshots/notestrike-damaged-utf8-dark.png"><img src="assets/screenshots/notestrike-damaged-utf8-dark.png" width="100%" alt="NoteStrike dark theme flagging a damaged UTF-8 byte and mixed line endings" /></a>
      <br /><strong>Dark theme &amp; byte-honest diagnostics</strong><br />
      Undecodable UTF-8/UTF-16 byte sequences are counted with the first byte offset and one-click buttons to reopen in Windows-1252 or UTF-16 LE.
    </td>
    <td width="50%" valign="top">
      <a href="assets/screenshots/notestrike-editor-light.png"><img src="assets/screenshots/notestrike-editor-light.png" width="100%" alt="NoteStrike editing a release checklist in Light theme with two tabs and status bar telemetry" /></a>
      <br /><strong>WCAG AA Light theme &amp; multi-tab editing</strong><br />
      Clean tabbed editing with line/column cursor coordinates, character counts, zoom (`50%–400%`), line ending, and encoding status bar controls.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <a href="assets/screenshots/notestrike-crash-recovery.png"><img src="assets/screenshots/notestrike-crash-recovery.png" width="100%" alt="NoteStrike crash recovery dialog offering Restore, Discard, or Later for unsaved work" /></a>
      <br /><strong>Automatic crash recovery</strong><br />
      Unsaved tabs are journaled ~1 second after typing pauses (`%LOCALAPPDATA%\PWDS\NoteStrike\recovery`) and offered back after an abnormal exit.
    </td>
    <td width="50%" valign="top">
      <a href="assets/screenshots/notestrike-compact.png"><img src="assets/screenshots/notestrike-compact.png" width="100%" alt="NoteStrike in a narrow 420x600 side-by-side window with soft word wrap" /></a>
      <br /><strong>Compact side-by-side layout</strong><br />
      Automatically tucks the sidebar away below 680 px while keeping tabs, word wrap (<kbd>Alt+Z</kbd>), cursor position, EOL, and encoding accessible.
    </td>
  </tr>
</table>

## Why NoteStrike

NoteStrike replaces Notepad for everyday text files — configs, logs, release notes, checklists, and READMEs — without project indexing, plugin runtimes, or wiki databases:

- **Strike Studio workspace & Markdown tools:** Deep obsidian Dark theme (`#0F1218` canvas / `#161A22` panels), WCAG AA-verified Warm Paper Light theme (`#FDFBF7` canvas / `#EFEAE0` panels), and OS-following System theme. Resizable 3-tab **Workspace Sidebar** (<kbd>Ctrl+B</kbd>) with **Files** (Folder Workspace browser, Open Documents, Recent Files), **Outline** (ATX Markdown Heading Outline, `[[WikiLink]]` Backlinks `MAX_FOLDER_NOTES = 400`, Outgoing Links), and **Info** (live Document Inspector), plus resizable **Live Markdown Split Preview** (<kbd>Ctrl+Shift+M</kbd>), synchronized **Line-Number Gutter** (<kbd>Ctrl+Shift+L</kbd>), and inline **Find & Replace** (<kbd>Ctrl+F</kbd> / <kbd>Ctrl+H</kbd>).
- **Honest encodings & line endings:** Detects UTF-8, UTF-8 with BOM, UTF-16 LE/BE (with or without BOM, sniffed from NUL patterns), and Windows-1252. Preserves `CRLF`, `LF`, and `CR` on save, reports mixed endings clearly, asks before `U+FFFD` replacements become permanent, and refuses silent `?` loss when saving in Windows-1252.
- **Not losing work:** Atomic temp-file + `fsync` + rename saves (with Windows sharing-violation retry and Unix permission preservation), 2-second external-change polling with SHA-256 `DiskSnapshot` conflict checks, read-only detection, clean-exit `session.json` restore, and automatic crash-recovery journaling (`%APPDATA%\PWDS\NoteStrike\settings.json` + `%LOCALAPPDATA%\PWDS\NoteStrike\recovery`).
- **Coming from NoteStrike 0.1:** NoteStrike 0.2 never deletes, moves, or rewrites 0.1 Markdown notebooks (`DIR/notes/*.md`). Use `File > Import NoteStrike 0.1 notebook…` or `notestrike-cli import-notebook NOTEBOOK_DIR DEST_DIR` to copy notes cleanly as plain `.md` files.

## Development & reference

<details>
<summary><strong>Workspace guide</strong> · Core Rust modules and binaries</summary>

NoteStrike keeps all document, encoding, search, Markdown, and recovery logic in a GUI-free Rust library so every editing flow is verifiable headlessly (`cargo build --no-default-features` builds the core library and `notestrike-cli` with zero GUI dependencies):

| Module / Target | Responsibility |
| --- | --- |
| [`src/encoding.rs`](src/encoding.rs) | Detects, decodes, and encodes UTF-8 (± BOM), UTF-16 LE/BE (± BOM, NUL sniffing), and Windows-1252; counts undecodable byte sequences and refuses silent lossy overwrites. |
| [`src/eol.rs`](src/eol.rs) | Detects, normalizes, and restores `CRLF`, `LF`, and `CR` line endings while reporting mixed-ending counts. |
| [`src/document.rs`](src/document.rs) | Soft (`8 MiB`) and hard (`64 MiB`) size-guarded loads, SHA-256 `DiskSnapshot` conflict detection, Unix permission preservation, and atomic `fsync` + temp-file saves. |
| [`src/search.rs`](src/search.rs) | Case-insensitive, whole-word, and wrap-around Find & Replace, inline match highlight ranges, word counts, and 1-based cursor telemetry. |
| [`src/markdown.rs`](src/markdown.rs) | Zero-dependency ATX heading outline, `[[WikiLink]]` backlink indexing across local folders (`MAX_FOLDER_NOTES = 400`), and live Markdown split preview blocks. |
| [`src/paths.rs`](src/paths.rs) | Cross-platform user storage (`%APPDATA%\PWDS\NoteStrike` + `%LOCALAPPDATA%\PWDS\NoteStrike\recovery`, XDG, macOS Application Support, and `NOTESTRIKE_DATA_DIR` override). |
| [`src/recovery.rs`](src/recovery.rs) | Per-session OS-locked crash-recovery journal (`notestrike-recovery-1` JSON) preserving unsaved tabs and decoder-loss warnings. |
| [`src/workspace.rs`](src/workspace.rs) | GUI-independent multi-tab state machine, dirty tracking, clean-exit `session.json` restore, and prompt flows. |
| [`src/legacy.rs`](src/legacy.rs) | Read-only scanner and non-destructive plain-`.md` exporter for legacy NoteStrike 0.1 notebooks. |
| [`src/native_ui.rs`](src/native_ui.rs) & [`src/main.rs`](src/main.rs) | Desktop `eframe`/`egui` (`0.36.2`) Strike Studio UI, `rfd` native file pickers, AccessKit labels, and `--capture` screenshot mode. |
| [`src/bin/notestrike-cli.rs`](src/bin/notestrike-cli.rs) | Headless companion binary (`notestrike-cli`) supporting `inspect`, `list-notebook`, and `import-notebook`. |

</details>

<details>
<summary><strong>Keyboard shortcuts</strong> · Windows / Linux and macOS</summary>

| Action | Windows / Linux | macOS |
| --- | --- | --- |
| Command palette | `Ctrl+Shift+P` or `F1` | `Cmd+Shift+P` or `F1` |
| New tab / Open / Save / Save as | `Ctrl+N` (`Ctrl+T`) / `Ctrl+O` / `Ctrl+S` / `Ctrl+Shift+S` | `Cmd+N` (`Cmd+T`) / `Cmd+O` / `Cmd+S` / `Cmd+Shift+S` |
| Close tab / Next / previous tab | `Ctrl+W` / `Ctrl+Tab` / `Ctrl+Shift+Tab` | `Cmd+W` / `Cmd+Tab` / `Cmd+Shift+Tab` |
| Toggle workspace sidebar | `Ctrl+B` | `Cmd+B` |
| Toggle live Markdown split preview | `Ctrl+Shift+M` | `Cmd+Shift+M` |
| Toggle line numbers / word wrap | `Ctrl+Shift+L` / `Alt+Z` | `Cmd+Shift+L` / `Alt+Z` |
| Undo / Redo | `Ctrl+Z` / `Ctrl+Y` | `Cmd+Z` / `Cmd+Shift+Z` |
| Find / Find next / Find previous | `Ctrl+F` / `F3` / `Shift+F3` | `Cmd+F` / `F3` (`Cmd+G`) / `Shift+F3` (`Cmd+Shift+G`) |
| Find and replace | `Ctrl+H` | `Cmd+Option+F` |
| Go to line | `Ctrl+G` | `Cmd+L` |
| Zoom in / out / reset | `Ctrl+Plus` / `Ctrl+Minus` / `Ctrl+0` | `Cmd+Plus` / `Cmd+Minus` / `Cmd+0` |
| Dismiss palette, find bar, or dialog | `Esc` | `Esc` |

</details>

<details>
<summary><strong>Build and verify on Windows</strong></summary>

Requires stable Rust (`1.95+`, Rust 2024 edition, tested with `1.96.1`).

```powershell
cargo fmt --all -- --check
cargo clippy --locked --all-features --all-targets -- -D warnings
cargo clippy --locked --no-default-features --all-targets -- -D warnings
cargo test --locked --all-features
$env:STRIKE_REQUIRE_ICON = "1"
cargo build --locked --release --all-features --bin notestrike --bin notestrike-cli
```

Verify a downloaded release archive against `NoteStrike-windows-x64.zip.sha256` or `SHA256SUMS.txt`:

```powershell
Get-FileHash .\NoteStrike-windows-x64.zip -Algorithm SHA256
```

</details>

## Credits and source scope

- Built with [egui / eframe](https://github.com/emilk/egui) (MIT OR Apache-2.0), [rfd](https://github.com/PolyMeilex/rfd) (MIT), [image](https://github.com/image-rs/image) (MIT OR Apache-2.0), [sha2](https://github.com/RustCrypto/hashes) (MIT OR Apache-2.0), [uuid](https://github.com/uuid-rs/uuid) (MIT OR Apache-2.0), [serde_json](https://github.com/serde-rs/json) (MIT OR Apache-2.0), and [same-file](https://github.com/BurntSushi/same-file) (MIT OR Unlicense).
- Uses system-installed fonts at runtime (`Segoe UI` and `Cascadia Mono` / `Consolas` on Windows; `DejaVu Sans` / `DejaVu Sans Mono` on Linux) and never redistributes font files.
- The geometric folded-note mark (`assets/branding/NoteStrike-geometric.*`) and approved v2 NoteStrike mark ([provenance](assets/branding/provenance.json)) are original PWDS Strike artwork. The [PWDS logo](assets/branding/PWDS-logo.png) appears only in `Help > About`.

NoteStrike is a [ProWebDevSolutions](https://prowebdevsolutions.com) project. This checkout makes no first-party license grant. See [SOURCE_SCOPE.md](SOURCE_SCOPE.md).
