# Screenshot notes

Every image in `docs/screenshots/`, `assets/screenshots/`, and `docs/assets/` is a live frame captured directly from the native Windows x64 `notestrike.exe` binary via `scripts/ci_capture.py --gallery`. Each run launches the real desktop window in `--capture OUT.png WIDTH HEIGHT ...` mode against an isolated `NOTESTRIKE_DATA_DIR`, waits for painted frames to settle, captures the live viewport via `eframe`, writes the PNG, and exits cleanly. No mockups or post-processing edits were applied.

## Fresh captures (`feat/impeccable-95-polish`)

All fixtures live under a clean sample directory (`NoteStrike-samples\workspace`) with throwaway `settings.json` and `recovery/` journals.

| File | Viewport & Mode | SHA-256 |
|---|---|---|
| `docs/screenshots/notestrike-editor-dark.png` | `1120x720` Strike Obsidian Studio Dark · Folder workspace + multi-tab + header parent-folder breadcrumb | `91a23434b7843ea6a1c7b1e426db75f2494c1d9342315d3f6c30d5e493af1e7c` |
| `docs/screenshots/notestrike-editor-light.png` (`assets/screenshots/`, `docs/assets/`) | `1120x720` Warm Paper-Ink Daylight Studio Light · WCAG AA contrast + active line numeral | `d7d4a5c5be500eb368f1dbd671ce440aa1fcc15ddbc0ba45a414deeef44c441f` |
| `docs/screenshots/notestrike-md-preview-dark.png` | `1120x720` Live Markdown Split Preview + Outline/Backlinks tab · Real Bold/Italic, vector tasks, `[[WikiLink]]` pills, copyable code block | `8916053fc23f6cc091ee053cb1af8e6ee044b0f77d783a48221efadd6ab9b561` |
| `docs/screenshots/notestrike-find-replace-dark.png` | `1120x720` Find & Replace bar · High-contrast WCAG 1.4.11 checkboxes, vector chevrons, inline match tinting | `dcf00193bbef7763b48c88f53875e7b25af6fb7ed63d05b193cb67410522a2f9` |
| `docs/screenshots/notestrike-command-palette-dark.png` | `1120x720` Command Palette (`Ctrl+Shift+P`) · Fixed-width category column + keyboard scroll-into-view | `26d477ca030030d5db9335274451921210668e024b5d675b76591bee44d9fd6f` |
| `docs/screenshots/notestrike-damaged-utf8-dark.png` (`assets/screenshots/`, `docs/assets/`) | `1120x720` Damaged UTF-8 & mixed EOL diagnostic banner + Document Inspector (`Info` tab) | `2365e77fac414772b40e588439df86f03e7b2fe9e542dba8094f45811aca583b` |
| `docs/screenshots/notestrike-about-dark.png` | `1120x720` About NoteStrike modal · Strike-orange alpha-tinted PWDS mark on dark studio surface | `dd4b85086416d9e04a9b594c83aaeef4b3308fd59d052f28d99cc5cd1e907a64` |
| `docs/screenshots/notestrike-empty-dark.png` | `1120x720` Pristine empty tab · Interactive quick-start action card & honest untitled draft indicator | `a53ae5b9bd9f32634ccdf08a650239162a8ec04ccdfa3b1aa76367be1f4395ae` |
| `docs/screenshots/notestrike-crash-recovery.png` (`assets/screenshots/`, `docs/assets/`) | `960x640` Crash recovery prompt (`Recover unsaved work`) from an orphaned `notestrike-recovery-1` journal | `85d28b0de52fe20543f089a2b4899ab0dc5d81ae1a407abad7f4a5d2656be4ad` |
| `docs/screenshots/notestrike-compact.png` (`assets/screenshots/`, `docs/assets/`) | `420x600` Compact side-by-side layout with auto-hidden sidebar and soft word wrap | `04ca26141e6c773f9ea0cdfd117c77c5900446cf40c4a088acfd356ca0ea3f3e` |
| `docs/screenshots/notestrike-compact-recovery.png` | `420x600` Compact Recovery modal verifying viewport clamping with zero left/right clipping | `b9255db82c2415f22ec08baa70e73b5a1a1a6791f690b38cd9b902e9c2d91129` |

## Verification coverage

- **Automated headless GUI E2E suite (`tests/e2e_smoke.rs`)**: Covers typing + recovery journal + atomic `Ctrl+S` save + external conflict + clean-exit `session.json` restore, Find & Replace (`Enter`/`Shift+Enter` in Replace box + multi-step `Ctrl+Z` undo), Command Palette keyboard scrolling past item 8 + full 35-command sweep, Markdown split preview + folder workspace + outline + backlinks + `[[WikiLink]]` resolution/drafting, OS drag-and-drop + proportional UI zoom + Alt-key menu mnemonics + AccessKit accessibility tree label checks, and `420x600` / `360x300` compact modal bounds assertions.
- **Automated live window capture smoke gate (`scripts/ci_capture.py`)**: Runs on Windows, Linux (Xvfb), and macOS in `.github/workflows/native-editor.yml`, verifying real desktop window rendering and non-blank PNG integrity across all core states.
- **Remaining OS-shell boundaries**: Native OS common file picker UI (`rfd`) and live host screen-reader narration depend on the desktop shell and are verified through scripted `FileDialogs` + AccessKit tree updates in CI.
