# NoteStrike source scope

## Direction

As of 0.2, NoteStrike is a fast, lightweight plain-text desktop editor (a modern Notepad replacement in the PWDS Strike Studio suite). This direction supersedes the 0.1 Markdown notebook with stable-ID backlinks. Out of scope on purpose: heavy IDE features (project indexing, compiler servers, plugin runtimes, integrated terminals) and wiki/notebook databases.

## Contents

- `src/` is the first-party Rust source:
  - the GUI-free core: `encoding`, `eol`, `document`, `search`, `paths`, `recovery`, `workspace`, `legacy`
  - the egui/eframe Strike Studio front end: `native_ui.rs`, `main.rs`
  - the CLI helper: `src/bin/notestrike-cli.rs`
- `tests/` holds integration tests (`cli`, `document_io`, `encoding_eol`, `legacy_import`, `paths`, `recovery`, `workspace_flows`). All create disposable files under the system temp folder only.
- `assets/branding/` contains the approved NoteStrike geometric folded-note mark (`NoteStrike-geometric.svg`, `.png`, `.ico`), the preserved historical artwork (`NoteStrike.png` + `provenance.json`), and the official PWDS publisher mark (`PWDS-logo.png`, `PWDS-logo-orange.svg`), used only in `Help > About`.
- `assets/screenshots/` and `scripts/ci_capture.py` support real frames rendered by `notestrike --capture`.

## User data

NoteStrike writes only:
- the files the user explicitly saves;
- `settings.json` (`%APPDATA%\PWDS\NoteStrike\settings.json` on Windows, `~/Library/Application Support/NoteStrike/settings.json` on macOS, `$XDG_CONFIG_HOME/notestrike/settings.json` on Linux) — storing theme, word wrap, zoom, sidebar/gutter/status-bar visibility, and recent file paths;
- the crash recovery journal (`%LOCALAPPDATA%\PWDS\NoteStrike\recovery` on Windows, `~/Library/Application Support/NoteStrike/recovery` on macOS, `$XDG_DATA_HOME/notestrike/recovery` on Linux), or `NOTESTRIKE_DATA_DIR` when overridden.

Earlier builds stored `settings.json` under `%LOCALAPPDATA%\PWDS\NoteStrike`; `paths::AppDirs::migrate` copies existing settings once without deleting or modifying legacy files.

## Dependencies and license status

All dependencies are permissive crates from crates.io pinned by `Cargo.lock`: `eframe`/`egui`, `rfd`, `image`, `sha2`, `uuid`, `serde_json`, and `same-file` (MIT, Apache-2.0, or Unlicense). System fonts are loaded from the user's OS installation at runtime and are never bundled.

The source and tests are first-party NoteStrike work by ProWebDevSolutions. This checkout makes no first-party license grant.
