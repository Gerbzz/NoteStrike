# Screenshot notes

Every image in `docs/screenshots/`, `assets/screenshots/`, and `docs/assets/` is a live frame captured directly from the native Windows x64 `notestrike.exe` binary via `scripts/ci_capture.py --gallery`. Each run launches the real desktop window in `--capture OUT.png WIDTH HEIGHT ...` mode against an isolated `NOTESTRIKE_DATA_DIR`, waits for painted frames to settle, captures the live viewport via `eframe`, writes the PNG, and exits cleanly. No mockups or post-processing edits were applied.

## Fresh captures (`feat/impeccable-95-polish`)

All fixtures live under a clean sample directory (`NoteStrike-samples\workspace`) with throwaway `settings.json` and `recovery/` journals.

| File | Viewport & Mode | SHA-256 |
|---|---|---|
| `docs/screenshots/notestrike-editor-dark.png` | `1120x720` Strike Obsidian Studio Dark · Optically centered 3-tab sidebar, aligned folder/recent rows, unified folder breadcrumb | `17fa94feddfa3f134386148403b2ed1cbf368e293491748911da7e264abe10bf` |
| `docs/screenshots/notestrike-editor-light.png` (`assets/screenshots/`, `docs/assets/`) | `1120x720` Warm Paper-Ink Daylight Studio Light · WCAG AA contrast + active line numeral | `9ff34343482797681438cbe4c789dfd9bb3ef2d18e94f29ad0cff9584b5433e3` |
| `docs/screenshots/notestrike-md-preview-dark.png` | `1120x720` Live Markdown Split Preview + Outline/Backlinks tab · Real Bold/Italic, thin-space inline code, tight `[[WikiLink]]` pills, copyable code block | `71772529dc2ecbd24d7d651c4ba3e977a46e7a687a740d4459cda5634414c0be` |
| `docs/screenshots/notestrike-find-replace-dark.png` | `1120x720` Find & Replace bar · Crisp square WCAG 1.4.11 checkboxes, grid-aligned Find/Replace inputs, vector chevrons, inline match tinting | `205307bff76bdc28ff0bb46bda310cabd70c45411d7b9119ac8aba4b99433385` |
| `docs/screenshots/notestrike-command-palette-dark.png` | `1120x720` Command Palette (`Ctrl+Shift+P`) · Pixel-aligned 52px category column + keyboard scroll-into-view | `182ce6591c21b3e0657b09bb6f4dcd867d5be6db33647d0eac87171c89c58b00` |
| `docs/screenshots/notestrike-damaged-utf8-dark.png` (`assets/screenshots/`, `docs/assets/`) | `1120x720` Damaged UTF-8 & mixed EOL diagnostic banner + flush-right Document Inspector (`Info` tab) | `24aac2fc87e97cd261001b0d89ce398cc16701a27c9b1a7b5824a3743193f53a` |
| `docs/screenshots/notestrike-about-dark.png` | `1120x720` About NoteStrike modal · Strike-orange alpha-tinted PWDS mark on dark studio surface | `82a4dd4a68846414a15a37d4d6bb1a5ae86590c41e42eba714257944c0c7ce85` |
| `docs/screenshots/notestrike-empty-dark.png` | `1120x720` Pristine empty tab · High-contrast interactive quick-start action card & honest untitled draft indicator | `e532c7cd28fe023d816d7bbe647b25908fa11307d9ae57b34fdb098071d2f409` |
| `docs/screenshots/notestrike-crash-recovery.png` (`assets/screenshots/`, `docs/assets/`) | `960x640` Crash recovery prompt (`Recover unsaved work`) with compact parent directory path from an orphaned journal | `2ecc03d0aec1b265e8e719ef78c502a60b268e84de2c860425bad5b6e643e71c` |
| `docs/screenshots/notestrike-compact.png` (`assets/screenshots/`, `docs/assets/`) | `420x600` Compact side-by-side layout with auto-hidden sidebar and soft word wrap | `04ca26141e6c773f9ea0cdfd117c77c5900446cf40c4a088acfd356ca0ea3f3e` |
| `docs/screenshots/notestrike-compact-recovery.png` | `420x600` Compact Recovery modal verifying horizontal & vertical viewport clamping with zero clipping | `a96b015c9774b7775db82fc8f79d3779e48f8acac065fa4033ac89c4ca450d6d` |

## Verification coverage

- **Automated headless GUI E2E suite (`tests/e2e_smoke.rs`)**: Covers typing + recovery journal + atomic `Ctrl+S` save + external conflict + clean-exit `session.json` restore, Find & Replace (`Enter`/`Shift+Enter` in Replace box + multi-step `Ctrl+Z` undo), Command Palette keyboard scrolling past item 8 + full 35-command sweep, Markdown split preview + folder workspace + outline + backlinks + `[[WikiLink]]` resolution/drafting, OS drag-and-drop + proportional UI zoom + Alt-key menu mnemonics + AccessKit accessibility tree label checks + 630px Preview dead-band check, and `420x600` / `360x300` horizontal & vertical modal bounds assertions (including `UnsavedOnQuit` with 8 dirty tabs).
- **Automated live window capture smoke gate (`scripts/ci_capture.py`)**: Runs on Windows, Linux (Xvfb), and macOS in `.github/workflows/native-editor.yml`, verifying real desktop window rendering and non-blank PNG integrity across all core states.
- **Remaining OS-shell boundaries**: Native OS common file picker UI (`rfd`) and live host screen-reader narration depend on the desktop shell and are verified through scripted `FileDialogs` + AccessKit tree updates in CI.
