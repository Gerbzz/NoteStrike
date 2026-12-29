//! End-to-end GUI smoke tests exercising the real [`NoteStrikeApp`] through
//! headless `eframe::_new_kittest` frames, synthetic keyboard/pointer/drop
//! events, real files/folders, crash recovery, session restore, AccessKit
//! labels, and minimum-viewport layout bounds.

#![cfg(feature = "native-ui")]

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use common::{Script, TempDir};
use eframe::egui::{self, Key, KeyboardShortcut, Modifiers, Pos2, Rect, ViewportCommand};
use notestrike::encoding::TextEncoding;
use notestrike::eol::LineEnding;
use notestrike::markdown;
use notestrike::native_ui::{self, NoteStrikeApp, SidebarTab, keys};
use notestrike::recovery::{JournalEntry, OrphanEntry, RecoveryStore};
use notestrike::workspace::{ExternalState, Prompt, Settings, Workspace};

#[derive(Debug)]
struct TestDroppedFile(PathBuf);

impl egui::DroppedFile for TestDroppedFile {
    fn path(&self) -> &Path {
        &self.0
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        fs::read(&self.0).map_err(|e| e.to_string())
    }
}

fn run_frame(
    app: &mut NoteStrikeApp,
    ctx: &egui::Context,
    size: [f32; 2],
    events: Vec<egui::Event>,
    dropped: Vec<PathBuf>,
    close: bool,
) -> egui::FullOutput {
    let mut input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(
            Pos2::ZERO,
            egui::vec2(size[0], size[1]),
        )),
        events,
        dropped_files: dropped
            .into_iter()
            .map(|path| Arc::new(TestDroppedFile(path)) as egui::DroppedFileHandle)
            .collect(),
        ..Default::default()
    };
    if close {
        input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .events
            .push(egui::ViewportEvent::Close);
    }
    let mut frame = eframe::Frame::_new_kittest();
    let mut output = ctx.run_ui(input, |ui| eframe::App::ui(app, ui, &mut frame));
    output.textures_delta.clear();
    output
}

fn key_shortcut(shortcut: KeyboardShortcut) -> egui::Event {
    egui::Event::Key {
        key: shortcut.logical_key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: shortcut.modifiers,
    }
}

fn key_press(key: Key, modifiers: Modifiers) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

fn new_ctx() -> egui::Context {
    let ctx = egui::Context::default();
    native_ui::configure_fonts(&ctx);
    ctx
}

#[test]
fn e2e_editor_round_trip_recovery_external_conflict_and_session_restore() {
    let data = TempDir::new("e2e-roundtrip-data");
    let docs = TempDir::new("e2e-roundtrip-docs");
    let settings_path = data.join("settings.json");
    let session_path = data.join("session.json");
    let target = docs.join("notes.txt");

    let store = RecoveryStore::open(&data.join("recovery")).unwrap();
    let mut dialogs = Script::default();
    dialogs.save.push_back(Some(target.clone()));

    let mut app = NoteStrikeApp::new(
        Workspace::new(Some(store), Settings::default()),
        Box::new(dialogs),
        Some(settings_path.clone()),
    );
    let ctx = new_ctx();

    // Boot clean and type text
    run_frame(&mut app, &ctx, [1120.0, 720.0], vec![], vec![], false);
    run_frame(
        &mut app,
        &ctx,
        [1120.0, 720.0],
        vec![egui::Event::Text("First line of real work".into())],
        vec![],
        false,
    );
    assert!(app.ws.active_tab().unwrap().is_dirty());
    assert_eq!(app.ws.active_tab().unwrap().text, "First line of real work");

    // Journal flush verifies crash recovery writes before explicit save
    app.ws.flush_journal();
    let journal_files: Vec<_> = fs::read_dir(data.join("recovery"))
        .unwrap()
        .flatten()
        .collect();
    assert!(!journal_files.is_empty(), "recovery journal should exist");

    // Ctrl+S saves atomically via Save As
    run_frame(
        &mut app,
        &ctx,
        [1120.0, 720.0],
        vec![key_shortcut(keys::SAVE)],
        vec![],
        false,
    );
    assert!(!app.ws.active_tab().unwrap().is_dirty());
    assert_eq!(
        fs::read_to_string(&target).unwrap(),
        "First line of real work"
    );

    // External modification triggers ChangedOnDisk notice banner cleanly
    fs::write(&target, "Updated by external build tool").unwrap();
    app.ws.check_disk();
    assert_eq!(
        app.ws.active_tab().unwrap().external,
        ExternalState::ChangedOnDisk
    );
    run_frame(&mut app, &ctx, [1120.0, 720.0], vec![], vec![], false);

    // Reload picks up disk content cleanly
    let tab_id = app.ws.active_tab().unwrap().id;
    app.ws.request_reload(tab_id, None);
    assert_eq!(
        app.ws.active_tab().unwrap().text,
        "Updated by external build tool"
    );
    assert_eq!(app.ws.active_tab().unwrap().external, ExternalState::InSync);

    // Clean exit writes session.json
    let out = run_frame(&mut app, &ctx, [1120.0, 720.0], vec![], vec![], true);
    assert!(app.ws.quit_approved());
    assert!(
        out.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&ViewportCommand::Close)
    );
    assert!(
        session_path.is_file(),
        "clean exit should write session.json"
    );

    // Fresh workspace restores the clean session automatically
    let mut restored = Workspace::new(None, Settings::default());
    restored.restore_clean_session(&session_path);
    assert_eq!(restored.tabs.len(), 1);
    assert_eq!(
        restored.active_tab().unwrap().path.as_deref(),
        Some(target.as_path())
    );
    assert_eq!(
        restored.active_tab().unwrap().text,
        "Updated by external build tool"
    );
}

#[test]
fn e2e_find_replace_enter_in_replace_and_undo_redo() {
    let mut app = NoteStrikeApp::new(
        Workspace::new(None, Settings::default()),
        Box::new(Script::default()),
        None,
    );
    let ctx = new_ctx();
    app.ws.active_tab_mut().unwrap().text = "alpha Alpha alpha alpha_extra".into();
    run_frame(&mut app, &ctx, [1120.0, 720.0], vec![], vec![], false);

    // Open Find & Replace via Ctrl+H
    run_frame(
        &mut app,
        &ctx,
        [1120.0, 720.0],
        vec![key_shortcut(keys::REPLACE)],
        vec![],
        false,
    );
    assert!(app.ws.find.visible);
    assert!(app.ws.find.replace_visible);

    app.ws.find.needle = "alpha".into();
    app.ws.find.replacement = "beta".into();
    app.ws.find.options.match_case = true;
    app.ws.find.options.whole_word = true;

    // Step to first exact whole-word match ("alpha" at 0..5)
    assert!(app.ws.find_step(true));
    assert_eq!(app.ws.selection, (0, 5));
    run_frame(&mut app, &ctx, [1120.0, 720.0], vec![], vec![], false);

    // Focus Replace field and press Enter -> replaces current match & moves next
    let replace_id = egui::Id::new("notestrike-replace-input");
    ctx.memory_mut(|m| m.request_focus(replace_id));
    run_frame(&mut app, &ctx, [1120.0, 720.0], vec![], vec![], false);
    run_frame(
        &mut app,
        &ctx,
        [1120.0, 720.0],
        vec![key_press(Key::Enter, Modifiers::NONE)],
        vec![],
        false,
    );
    assert_eq!(
        app.ws.active_tab().unwrap().text,
        "beta Alpha alpha alpha_extra",
        "Enter inside Replace input should execute single replace"
    );

    // Shift+Enter inside Replace field -> replaces all remaining exact whole-word matches
    ctx.memory_mut(|m| m.request_focus(replace_id));
    run_frame(&mut app, &ctx, [1120.0, 720.0], vec![], vec![], false);
    run_frame(
        &mut app,
        &ctx,
        [1120.0, 720.0],
        vec![key_press(Key::Enter, Modifiers::SHIFT)],
        vec![],
        false,
    );
    assert_eq!(
        app.ws.active_tab().unwrap().text,
        "beta Alpha beta alpha_extra",
        "Shift+Enter inside Replace input should execute Replace All"
    );

    // Close find bar with Escape and verify Ctrl+Z undoes Replace All cleanly
    run_frame(
        &mut app,
        &ctx,
        [1120.0, 720.0],
        vec![key_press(Key::Escape, Modifiers::NONE)],
        vec![],
        false,
    );
    assert!(!app.ws.find.visible);

    let editor_id = NoteStrikeApp::editor_id(app.ws.active_tab().unwrap().id);
    ctx.memory_mut(|m| m.request_focus(editor_id));
    run_frame(&mut app, &ctx, [1120.0, 720.0], vec![], vec![], false);
    run_frame(
        &mut app,
        &ctx,
        [1120.0, 720.0],
        vec![key_shortcut(keys::UNDO)],
        vec![],
        false,
    );
    assert_eq!(
        app.ws.active_tab().unwrap().text,
        "beta Alpha alpha alpha_extra",
        "Ctrl+Z must undo Replace All"
    );
    run_frame(
        &mut app,
        &ctx,
        [1120.0, 720.0],
        vec![key_shortcut(keys::UNDO)],
        vec![],
        false,
    );
    assert_eq!(
        app.ws.active_tab().unwrap().text,
        "alpha Alpha alpha alpha_extra",
        "Second Ctrl+Z must undo single Replace"
    );
}

#[test]
fn e2e_command_palette_keyboard_scroll_and_complete_command_sweep() {
    let dir = TempDir::new("e2e-palette");
    fs::write(dir.join("note.md"), "# Note\nBody").unwrap();

    let mut app = NoteStrikeApp::new(
        Workspace::new(None, Settings::default()),
        Box::new(Script::default()),
        None,
    );
    app.ws.set_workspace_folder(Some(dir.path().to_path_buf()));
    let ctx = new_ctx();
    run_frame(&mut app, &ctx, [1120.0, 720.0], vec![], vec![], false);

    // Open Command Palette via Ctrl+Shift+P
    run_frame(
        &mut app,
        &ctx,
        [1120.0, 720.0],
        vec![key_shortcut(keys::COMMAND_PALETTE)],
        vec![],
        false,
    );
    assert!(app.is_palette_open());
    assert!(
        app.palette_command_count() >= 35,
        "All StudioCommands including CloseFolder, CR, and UTF-16 BE must be in palette"
    );

    // Navigate down 14 items (well past the ~8 visible rows) and verify selection advances
    for _ in 0..14 {
        run_frame(
            &mut app,
            &ctx,
            [1120.0, 720.0],
            vec![key_press(Key::ArrowDown, Modifiers::NONE)],
            vec![],
            false,
        );
    }
    assert_eq!(app.palette_selected_index(), 14);
    run_frame(&mut app, &ctx, [1120.0, 720.0], vec![], vec![], false);

    // Type query for UTF-16 BE and execute via Enter
    run_frame(
        &mut app,
        &ctx,
        [1120.0, 720.0],
        vec![egui::Event::Text("utf-16 be".into())],
        vec![],
        false,
    );
    run_frame(
        &mut app,
        &ctx,
        [1120.0, 720.0],
        vec![key_press(Key::Enter, Modifiers::NONE)],
        vec![],
        false,
    );
    assert!(!app.is_palette_open());
    assert_eq!(app.ws.active_tab().unwrap().encoding, TextEncoding::Utf16Be);

    // Reopen palette, filter for Classic Mac (CR), execute via Enter
    app.open_command_palette();
    run_frame(&mut app, &ctx, [1120.0, 720.0], vec![], vec![], false);
    run_frame(
        &mut app,
        &ctx,
        [1120.0, 720.0],
        vec![egui::Event::Text("classic mac".into())],
        vec![],
        false,
    );
    run_frame(
        &mut app,
        &ctx,
        [1120.0, 720.0],
        vec![key_press(Key::Enter, Modifiers::NONE)],
        vec![],
        false,
    );
    assert_eq!(app.ws.active_tab().unwrap().eol, LineEnding::Cr);

    // Reopen palette, filter for Close folder workspace, execute via Enter
    app.open_command_palette();
    run_frame(&mut app, &ctx, [1120.0, 720.0], vec![], vec![], false);
    run_frame(
        &mut app,
        &ctx,
        [1120.0, 720.0],
        vec![egui::Event::Text("close folder".into())],
        vec![],
        false,
    );
    run_frame(
        &mut app,
        &ctx,
        [1120.0, 720.0],
        vec![key_press(Key::Enter, Modifiers::NONE)],
        vec![],
        false,
    );
    assert!(app.ws.settings.workspace_folder.is_none());

    // Dead-control sweep: execute every non-dialog palette command and render cleanly
    let mut sweep_dialogs = Script::default();
    for _ in 0..8 {
        sweep_dialogs.open.push_back(None);
        sweep_dialogs.save.push_back(None);
        sweep_dialogs.folder.push_back(None);
    }
    let mut sweep_app = NoteStrikeApp::new(
        Workspace::new(None, Settings::default()),
        Box::new(sweep_dialogs),
        None,
    );
    let total = sweep_app.palette_command_count();
    for idx in 0..total {
        sweep_app.ws.prompts.clear();
        assert!(sweep_app.execute_palette_index(idx));
        run_frame(&mut sweep_app, &ctx, [1120.0, 720.0], vec![], vec![], false);
    }
}

#[test]
fn e2e_markdown_split_preview_folder_workspace_outline_and_wikilinks() {
    let dir = TempDir::new("e2e-markdown");
    let arch = dir.join("Architecture.md");
    let release = dir.join("Release Notes.md");
    fs::write(
        &arch,
        "# Architecture\n\n**NoteStrike** uses *atomic* `fsync` saves.\n\n> Byte-honest by default.\n\n## Checklist\n- [x] Atomic save\n- [ ] Live preview\n\n```rust\nlet safe = true;\n```\n\nSee [[Release Notes]] and [[Future Roadmap]].\n",
    )
    .unwrap();
    fs::write(
        &release,
        "# Release Notes\n\nLinked back to [[Architecture]].\n",
    )
    .unwrap();

    let mut app = NoteStrikeApp::new(
        Workspace::new(None, Settings::default()),
        Box::new(Script::default()),
        None,
    );
    app.ws.set_workspace_folder(Some(dir.path().to_path_buf()));
    app.ws.open_paths(std::slice::from_ref(&arch));
    let ctx = new_ctx();

    // Toggle Markdown split preview via Ctrl+Shift+M
    run_frame(
        &mut app,
        &ctx,
        [1180.0, 740.0],
        vec![key_shortcut(keys::TOGGLE_PREVIEW)],
        vec![],
        false,
    );
    assert!(app.ws.settings.markdown_preview);

    // Cycle through all 3 sidebar tabs in both Dark and Light themes
    for theme in [
        notestrike::workspace::ThemeChoice::Dark,
        notestrike::workspace::ThemeChoice::Light,
    ] {
        app.ws.settings.theme = theme;
        for tab in [SidebarTab::Files, SidebarTab::Outline, SidebarTab::Info] {
            app.set_sidebar_tab(tab);
            run_frame(&mut app, &ctx, [1180.0, 740.0], vec![], vec![], false);
        }
    }

    // Backlinks to Architecture include Release Notes.md
    let backlinks = markdown::backlinks_to(&app.ws.folder_notes, "Architecture");
    assert_eq!(backlinks.len(), 1);
    assert_eq!(backlinks[0].file_name, "Release Notes.md");

    // Heading outline jump
    app.ws.go_to_line(7).unwrap();
    run_frame(&mut app, &ctx, [1180.0, 740.0], vec![], vec![], false);

    // Following [[Release Notes]] opens the existing file
    app.ws.open_wikilink("Release Notes");
    assert_eq!(
        app.ws.active_tab().unwrap().path.as_deref(),
        Some(release.as_path())
    );

    // Following [[Future Roadmap]] creates a new unsaved draft without touching disk
    app.ws.open_wikilink("Future Roadmap");
    assert!(app.ws.active_tab().unwrap().path.is_none());
    assert!(
        app.ws
            .active_tab()
            .unwrap()
            .text
            .starts_with("# Future Roadmap")
    );
    assert!(!dir.join("Future Roadmap.md").exists());
}

#[test]
fn e2e_drag_drop_zoom_alt_mnemonics_and_accesskit_labels() {
    let dir = TempDir::new("e2e-accesskit");
    let dropped_file = dir.join("dropped.md");
    fs::write(&dropped_file, "# Dropped\n\nContent").unwrap();

    let mut app = NoteStrikeApp::new(
        Workspace::new(None, Settings::default()),
        Box::new(Script::default()),
        None,
    );
    let ctx = new_ctx();
    ctx.enable_accesskit();

    // Drag-and-drop opens the file directly
    run_frame(
        &mut app,
        &ctx,
        [1120.0, 720.0],
        vec![],
        vec![dropped_file.clone()],
        false,
    );
    assert_eq!(
        app.ws.active_tab().unwrap().path.as_deref(),
        Some(dropped_file.as_path())
    );

    // Zoom scales full UI proportionally via ctx.zoom_factor()
    run_frame(
        &mut app,
        &ctx,
        [1120.0, 720.0],
        vec![key_shortcut(keys::ZOOM_IN)],
        vec![],
        false,
    );
    run_frame(
        &mut app,
        &ctx,
        [1120.0, 720.0],
        vec![key_shortcut(keys::ZOOM_IN)],
        vec![],
        false,
    );
    run_frame(&mut app, &ctx, [1120.0, 720.0], vec![], vec![], false);
    assert_eq!(app.ws.settings.zoom_percent, 120);
    assert!((ctx.zoom_factor() - 1.2).abs() < 0.01);

    // Reset zoom
    run_frame(
        &mut app,
        &ctx,
        [1120.0, 720.0],
        vec![key_shortcut(keys::ZOOM_RESET)],
        vec![],
        false,
    );
    run_frame(&mut app, &ctx, [1120.0, 720.0], vec![], vec![], false);
    assert!((ctx.zoom_factor() - 1.0).abs() < 0.01);

    // Open Find bar and Markdown preview, verify AccessKit tree names every icon control
    app.ws.show_find(true);
    app.ws.settings.markdown_preview = true;
    let output = run_frame(&mut app, &ctx, [1200.0, 720.0], vec![], vec![], false);
    let update = output
        .platform_output
        .accesskit_update
        .expect("AccessKit tree update should be emitted");
    let labels: Vec<String> = update
        .nodes
        .iter()
        .filter_map(|(_, node)| node.label().map(str::to_owned))
        .collect();
    for expected in [
        "Text editor: dropped.md",
        "New tab",
        "Close dropped.md",
        "Find previous",
        "Find next",
        "Close find bar",
        "Close Markdown preview",
        "Open command palette",
        "Sidebar view: Files",
    ] {
        assert!(
            labels.iter().any(|l| l.contains(expected)),
            "Missing AccessKit accessible label containing {expected:?}; got {labels:?}"
        );
    }

    // Alt+F mnemonic on Windows/Linux does not panic and opens File menu popup
    if !keys::IS_MAC {
        run_frame(
            &mut app,
            &ctx,
            [1120.0, 720.0],
            vec![key_press(Key::F, Modifiers::ALT)],
            vec![],
            false,
        );
        run_frame(&mut app, &ctx, [1120.0, 720.0], vec![], vec![], false);
    }
    // Verify Preview chip dead-band fix (630px < 640px): Preview chip is hidden
    // and toggling via Ctrl+Shift+M emits an honest widen-window status message.
    app.ws.settings.markdown_preview = false;
    let narrow_out = run_frame(&mut app, &ctx, [630.0, 600.0], vec![], vec![], false);
    let narrow_labels: Vec<String> = narrow_out
        .platform_output
        .accesskit_update
        .expect("AccessKit tree should be emitted at 630px")
        .nodes
        .iter()
        .filter_map(|(_, node)| node.label().map(str::to_owned))
        .collect();
    assert!(
        !narrow_labels.iter().any(|l| l == "Preview"),
        "Preview toggle chip must stay hidden below 640px; got {narrow_labels:?}"
    );
    run_frame(
        &mut app,
        &ctx,
        [630.0, 600.0],
        vec![key_shortcut(keys::TOGGLE_PREVIEW)],
        vec![],
        false,
    );
    assert!(app.ws.settings.markdown_preview);
    assert!(
        app.ws.status.contains("640 px"),
        "Expected honest widen-window status when toggling Preview below 640px, got {:?}",
        app.ws.status
    );
}

#[test]
fn e2e_compact_and_min_viewport_modals_never_clip() {
    let ctx = new_ctx();
    let long_orphan = OrphanEntry {
        file: PathBuf::from("orphan-1.json"),
        entry: JournalEntry {
            tab_id: 1,
            position: 0,
            title: "release-notes-2026-final.md".into(),
            path: Some(PathBuf::from(
                "C:\\Users\\Developer\\Documents\\LongWorkspaceName\\SubFolder\\release-notes-2026-final.md",
            )),
            text: Some("Unsaved edits ready to recover.".into()),
            encoding: TextEncoding::Utf8,
            utf16_bom: false,
            eol: LineEnding::CrLf,
            invalid_sequences: 0,
            first_invalid_offset: None,
            base_hash: None,
            base_len: None,
            saved_unix: 1_760_000_000,
        },
    };

    for size in [[420.0_f32, 600.0], [360.0_f32, 300.0]] {
        let mut app = NoteStrikeApp::new(
            Workspace::new(None, Settings::default()),
            Box::new(Script::default()),
            None,
        );
        // Create 8 dirty tabs to verify UnsavedOnQuit ScrollArea stays inside 360x300
        let mut dirty_ids = Vec::new();
        for idx in 0..8 {
            if idx > 0 {
                app.ws.new_tab();
            }
            let tab = app.ws.active_tab_mut().unwrap();
            tab.text = format!("Unsaved draft #{idx}");
            tab.revision += 1;
            dirty_ids.push(tab.id);
        }

        for (label, prompt) in [
            (
                "Recovery",
                Prompt::Recovery {
                    orphans: vec![long_orphan.clone()],
                },
            ),
            (
                "UnsavedOnQuit(8)",
                Prompt::UnsavedOnQuit { tabs: dirty_ids },
            ),
            ("About", Prompt::About),
            ("GoToLine", Prompt::GoToLine),
            (
                "KeyboardShortcuts",
                Prompt::Message {
                    title: "Keyboard shortcuts".into(),
                    body: keys::help_text(),
                },
            ),
        ] {
            app.ws.prompts.clear();
            app.ws.prompts.push_back(prompt);
            // Run two frames so egui settles auto-sized modal area rect
            run_frame(&mut app, &ctx, size, vec![], vec![], false);
            run_frame(&mut app, &ctx, size, vec![], vec![], false);

            let modal_rect = ctx.memory(|m| m.area_rect(egui::Id::new("notestrike-prompt")));
            let rect = modal_rect.expect("prompt modal rect should be registered");
            assert!(
                rect.left() >= -0.5 && rect.right() <= size[0] + 0.5,
                "Modal {label} clipped horizontally at {}x{}: rect={rect:?}",
                size[0],
                size[1]
            );
            assert!(
                rect.top() >= -0.5 && rect.bottom() <= size[1] + 0.5,
                "Modal {label} clipped vertically at {}x{}: rect={rect:?}",
                size[0],
                size[1]
            );
        }

        // Also check Command Palette at compact/min sizes
        app.ws.prompts.clear();
        app.open_command_palette();
        run_frame(&mut app, &ctx, size, vec![], vec![], false);
        run_frame(&mut app, &ctx, size, vec![], vec![], false);
        let pal_rect = ctx
            .memory(|m| m.area_rect(egui::Id::new("notestrike-command-palette")))
            .expect("palette modal rect should be registered");
        assert!(
            pal_rect.left() >= -0.5 && pal_rect.right() <= size[0] + 0.5,
            "Command palette clipped horizontally at {}x{}: rect={pal_rect:?}",
            size[0],
            size[1]
        );
        assert!(
            pal_rect.top() >= -0.5 && pal_rect.bottom() <= size[1] + 0.5,
            "Command palette clipped vertically at {}x{}: rect={pal_rect:?}",
            size[0],
            size[1]
        );
    }
}
