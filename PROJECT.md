# NoteStrike — Project Architecture & Release Guide

**NoteStrike** (`Gerbzz/NoteStrike`) is a fast, byte-honest plain-text and Markdown desktop editor in the **PWDS Strike** suite (Bucket B, first-party Rust + `egui`/`eframe`). Designed as a clean daily-driver replacement for Notepad, it pairs instant single-file startup, atomic saves, lossless encoding round trips, and crash recovery with a cohesive 2026 PWDS Strike Dark-Studio desktop workspace.

---

## Architecture

NoteStrike separates all document, encoding, search, and crash-recovery rules into a GUI-free Rust library crate so every editing flow is verifiable headlessly without opening an OS window:

| Module / Target | Responsibility |
| --- | --- |
| `src/encoding.rs` | Detects, decodes, and encodes UTF-8 (± BOM), UTF-16 LE/BE (± BOM, including NUL-pattern sniffing), and Windows-1252. Counts undecodable byte sequences and refuses silent lossy overwrites. |
| `src/eol.rs` | Detects, normalizes, and restores `CRLF`, `LF`, and `CR` line endings while surfacing mixed-ending notices. |
| `src/document.rs` | Soft (`8 MiB`) and hard (`64 MiB`) size-guarded loads, SHA-256 `DiskSnapshot` external-change detection, Unix permission preservation, and `fsync` + temp-file atomic saves with Windows sharing-violation retry. |
| `src/search.rs` | Case-insensitive / whole-word / wrap-around Find & Replace, bounded inline match highlighting ranges, word counts, and 1-based line/column cursor telemetry. |
| `src/markdown.rs` | Zero-dependency ATX heading outline extraction, `[[WikiLink]]` backlink indexing across local folders (`MAX_FOLDER_NOTES = 400`), and live Markdown preview block parsing. |
| `src/paths.rs` | Cross-platform user storage resolution (`%APPDATA%\PWDS\NoteStrike` + `%LOCALAPPDATA%\PWDS\NoteStrike\recovery` on Windows; XDG on Linux; `Application Support` on macOS; `NOTESTRIKE_DATA_DIR` portable override) with non-destructive legacy migration. |
| `src/recovery.rs` | Per-session OS-locked crash recovery journal (`notestrike-recovery-1` JSON) preserving unsaved tabs and decoder-loss warnings across abnormal termination. |
| `src/workspace.rs` | GUI-independent multi-tab state machine, dirty tracking, clean-exit `session.json` restore, scripted `FileDialogs` trait, and modal prompt flows. |
| `src/legacy.rs` | Read-only inspection and non-destructive plain-`.md` import for legacy NoteStrike 0.1 Markdown notebooks. |
| `src/native_ui.rs` & `src/main.rs` | Desktop `eframe`/`egui` (`0.36.2`, Glow renderer, `rfd` native file pickers, AccessKit accessibility labels, and `--capture` real-window screenshot mode). |
| `src/bin/notestrike-cli.rs` | Headless companion binary (`notestrike-cli.exe`) supporting `inspect`, `list-notebook`, and `import-notebook` (builds with `--no-default-features`). |
| `build.rs` & `build_support/windows_icon.rs` | Dependency-free Windows resource compiler integration embedding the 7-size geometric icon (`assets/branding/NoteStrike-geometric.ico`) into `notestrike.exe`. |

---

## 2026 PWDS Strike Dark-Studio UI Modernization

NoteStrike implements the `pwds-dark-studio` desktop theme and layout conventions shared across the PWDS Strike suite:

- **Cohesive Studio Palette & WCAG AA Contrast:**
  - Deep obsidian editor canvas (`#111318`), subtle gutter surface (`#14171E`), active cursor row band (`#181C25`), structured studio chrome (`#181B22`), elevated cards/modals (`#1F242E`), and Strike orange accents (`#F97316` / `#FB923C`).
  - Includes a WCAG AA-verified **Light** theme and an OS-following **System** theme, with automated contrast assertions (`both_themes_meet_wcag_aa_contrast`) verifying every text, gutter, inline match highlight, code span, status badge, and accent pair.
- **Resizable Workspace Sidebar (`Ctrl+B`):**
  - **Open Documents:** Quick tab switching, Strike orange active indicator bar, and unsaved/synced status dots.
  - **Document Inspector:** Live cursor coordinates, line/word/character/byte counts, disk sync state, and one-click encoding / line-ending selectors.
  - **Outline & Backlinks:** Clickable Markdown heading tree and incoming `[[WikiLink]]` backlinks when working inside a folder workspace.
  - **Folder Workspace & Recent Files:** Local note filter (`Ctrl+Alt+O`) and persisted recent-file history. Automatically collapses on narrow viewports (`< 680 px`).
- **Synchronized Line-Number Gutter (`Ctrl+Shift+L`) & Inline Find Highlighting:**
  - Wrapped-line-aware monospace gutter painted in the same scroll frame as `TextEdit` for zero scroll lag or desync, scaled safely across `50%–400%` text zoom.
  - Searchable **Command Palette** (`Ctrl+Shift+P` / `F1`) and resizable **Live Markdown Split Preview** (`Ctrl+Shift+M`).

---

## User Data & Isolation

NoteStrike has zero telemetry, zero network calls, and zero background daemons. It writes only user-saved documents plus:

- **Settings & Clean-Exit Session:** `%APPDATA%\PWDS\NoteStrike\settings.json` and `%APPDATA%\PWDS\NoteStrike\session.json` on Windows (`~/.config/notestrike/` on Linux, `~/Library/Application Support/NoteStrike/` on macOS).
- **Crash Recovery Journal:** `%LOCALAPPDATA%\PWDS\NoteStrike\recovery\` on Windows (`~/.local/share/notestrike/recovery/` on Linux).
- **Portable Override:** Setting `NOTESTRIKE_DATA_DIR` redirects both `settings.json` and `recovery/` into the specified directory.

---

## Local Development & Verification

Requires **Rust 1.95+** (Rust 2024 edition) and **Python 3.10+** (standard library only, for branding/icon and capture verification scripts).

```powershell
# 1. Formatting & strict Clippy lints (GUI + headless CLI configurations)
cargo fmt --all -- --check
cargo clippy --locked --all-features --all-targets -- -D warnings
cargo clippy --locked --no-default-features --all-targets -- -D warnings

# 2. Full unit, integration, crash-recovery, and WCAG AA theme contrast suite
cargo test --locked --all-features

# 3. Release binaries (desktop editor + CLI helper)
$env:STRIKE_REQUIRE_ICON = "1"
cargo build --locked --release --all-features --bin notestrike --bin notestrike-cli

# 4. Geometric branding & embedded 7-size Windows PE icon verification
python scripts/verify_geometric_identity.py `
  --svg assets/branding/NoteStrike-geometric.svg `
  --png assets/branding/NoteStrike-geometric.png `
  --ico assets/branding/NoteStrike-geometric.ico `
  --original assets/branding/NoteStrike.png `
  --original-sha256 5080e6f31e7319b14985d1dd0e6193d0241b4fc8702cf8641966f4e2a6c8b818 `
  --exe target/release/notestrike.exe
python scripts/test_icon_resource_verifier.py
```

---

## Windows Release Workflow & Launcher Packaging

Automated Windows x64 release builds are defined in [`.github/workflows/release-windows.yml`](.github/workflows/release-windows.yml) and discovered by **PWDS Strike Launcher** via [`strike-app.json`](strike-app.json):

- **Triggers:** Manual `workflow_dispatch` and version tags matching `v*` on `windows-latest`.
- **Quality Gates:** Enforces `rustfmt`, `clippy -D warnings` (both `--all-features` and `--no-default-features`), `cargo test --locked --all-features`, `STRIKE_REQUIRE_ICON=1` 7-size PE icon embedding verification, x86_64 PE subsystem checks (`WINDOWS_GUI` for `notestrike.exe`, `WINDOWS_CUI` for `notestrike-cli.exe`), and a `notestrike-cli.exe inspect` smoke test.
- **Artifacts Produced:**
  - `NoteStrike-windows-x64.zip` — Portable archive with POSIX forward-slash entry paths containing `notestrike.exe`, `notestrike-cli.exe`, `build-manifest.json`, `strike-app.json`, `PROJECT.md`, `README.md`, `SOURCE_SCOPE.md`, and approved branding assets.
  - `build-manifest.json` — Release metadata with version, commit SHA, `binary_name`, `cli_binary_name`, and SHA-256 checksums for every packaged file and the archive.
  - `NoteStrike-windows-x64.zip.sha256` & `SHA256SUMS.txt` — Detached SHA-256 checksum files uploaded as workflow artifacts and published automatically to GitHub Releases on `v*` tags.
