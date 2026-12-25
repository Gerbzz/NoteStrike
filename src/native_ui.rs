//! egui/eframe front end for NoteStrike (2026 PWDS Strike Studio edition).
//!
//! All document, encoding, line-ending, search, and crash-recovery logic lives
//! in [`crate::workspace`] and its sibling modules. This module renders the
//! desktop studio shell:
//!
//! - Top studio command bar (geometric brand mark, menus, path breadcrumb,
//!   quick toggles, and Command Palette trigger)
//! - Resizable, collapsible left workspace sidebar (Open Documents, Recent
//!   Files, and live Document Inspector)
//! - Document tab deck with Strike orange active indicator and modified badges
//! - Structured diagnostic notice banner (encoding damage, external edits,
//!   read-only status, mixed line endings)
//! - Find & Replace bar with live match counts and inline editor match tinting
//! - Central monospace editor with synchronized line-number gutter, active-line
//!   highlight band, and non-intrusive empty-document quick actions
//! - Searchable Command Palette (`Ctrl+Shift+P` / `F1`) and modal prompts
//! - Bottom telemetry status bar

use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Id, Key, KeyboardShortcut, Layout, Margin,
    Pos2, Rect, RichText, Sense, Shape, Stroke, StrokeKind, TextBuffer, Vec2, ViewportCommand,
};
use egui::text::{CCursor, CCursorRange, LayoutJob, TextFormat, TextWrapping};
use egui::text_edit::TextEditState;

use crate::document::human_size;
use crate::encoding::TextEncoding;
use crate::eol::LineEnding;
use crate::markdown::{self, InlineSpan, MdBlock};
use crate::search;
use crate::workspace::{
    Answer, ExternalState, FileDialogs, Prompt, Settings, ThemeChoice, Workspace,
};

pub const APP_NAME: &str = "NoteStrike";
pub const LOGO_PNG: &[u8] = include_bytes!("../assets/branding/NoteStrike-geometric.png");
pub const PWDS_LOGO_PNG: &[u8] = include_bytes!("../assets/branding/PWDS-logo.png");

/// Native file dialogs through `rfd`: Windows common item dialogs, macOS
/// NSOpenPanel/NSSavePanel, and Linux XDG portal / GTK.
pub struct NativeDialogs;

impl FileDialogs for NativeDialogs {
    fn open_files(&mut self) -> Option<Vec<PathBuf>> {
        rfd::FileDialog::new()
            .set_title("Open")
            .add_filter(
                "Text documents",
                &[
                    "txt", "md", "log", "ini", "cfg", "toml", "yaml", "yml", "csv", "json", "xml",
                ],
            )
            .add_filter("All files", &["*"])
            .pick_files()
    }

    fn save_file(&mut self, suggested_name: &str, directory: Option<&Path>) -> Option<PathBuf> {
        let mut dialog = rfd::FileDialog::new()
            .set_title("Save As")
            .set_file_name(suggested_name)
            .add_filter("Text documents", &["txt", "md", "log", "ini", "cfg"])
            .add_filter("All files", &["*"]);
        if let Some(dir) = directory {
            dialog = dialog.set_directory(dir);
        }
        dialog.save_file()
    }

    fn pick_folder(&mut self, title: &str) -> Option<PathBuf> {
        rfd::FileDialog::new().set_title(title).pick_folder()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NoticeAction {
    Reload(Option<TextEncoding>),
    KeepMine,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClipboardOp {
    Cut,
    Copy,
    Paste,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StudioCommand {
    NewTab,
    OpenFile,
    OpenFolder,
    CloseFolder,
    Save,
    SaveAs,
    SaveAll,
    CloseTab,
    ReloadFromDisk,
    Find,
    Replace,
    GoToLine,
    ToggleSidebar,
    ToggleLineNumbers,
    ToggleWordWrap,
    ToggleMarkdownPreview,
    ToggleStatusBar,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    ThemeDark,
    ThemeLight,
    ThemeSystem,
    SetEol(LineEnding),
    SetEncoding(TextEncoding),
    ImportLegacyNotebook,
    ClearRecentFiles,
    KeyboardShortcuts,
    About,
}

struct PaletteItem {
    command: StudioCommand,
    label: &'static str,
    category: &'static str,
    shortcut: String,
}

/// One-shot capture of the rendered window (for documentation screenshots
/// produced by the real app, not mockups).
struct CaptureOnce {
    path: PathBuf,
    outcome: Arc<Mutex<Option<Result<(), String>>>>,
    started: Instant,
    settle_frames: u8,
    requested: bool,
}

pub struct NoteStrikeApp {
    pub ws: Workspace,
    dialogs: Box<dyn FileDialogs>,
    settings_path: Option<PathBuf>,
    saved_settings: Settings,
    applied_theme: Option<ThemeChoice>,
    setup_done: bool,
    logo: Option<egui::TextureHandle>,
    pwds_logo: Option<egui::TextureHandle>,
    goto_input: String,
    folder_filter: String,
    palette_open: bool,
    palette_query: String,
    palette_selected: usize,
    palette_focus_input: bool,
    clipboard_request: Option<ClipboardOp>,
    focus_editor: bool,
    scroll_to_selection: bool,
    prompt_signature: Option<(usize, std::mem::Discriminant<Prompt>)>,
    capture: Option<CaptureOnce>,
    closing: bool,
}

const BASE_FONT_SIZE: f32 = 14.0;
const SIDEBAR_MIN_VIEWPORT_WIDTH: f32 = 680.0;
const MAX_HIGHLIGHTED_MATCHES: usize = 2048;

/// Platform-aware keyboard shortcuts. `Modifiers::COMMAND` maps to `Ctrl` on
/// Windows/Linux and `Cmd` on macOS.
pub mod keys {
    use eframe::egui::{Key, KeyboardShortcut, ModifierNames, Modifiers};

    pub const IS_MAC: bool = cfg!(target_os = "macos");

    const CMD: Modifiers = Modifiers::COMMAND;
    const CMD_SHIFT: Modifiers = Modifiers::COMMAND.plus(Modifiers::SHIFT);

    const fn cmd(key: Key) -> KeyboardShortcut {
        KeyboardShortcut::new(CMD, key)
    }

    const fn pick(mac: KeyboardShortcut, other: KeyboardShortcut) -> KeyboardShortcut {
        if IS_MAC { mac } else { other }
    }

    pub const NEW_TAB: KeyboardShortcut = cmd(Key::N);
    pub const NEW_TAB_ALT: KeyboardShortcut = cmd(Key::T);
    pub const OPEN: KeyboardShortcut = cmd(Key::O);
    pub const SAVE: KeyboardShortcut = cmd(Key::S);
    pub const SAVE_AS: KeyboardShortcut = KeyboardShortcut::new(CMD_SHIFT, Key::S);
    pub const CLOSE_TAB: KeyboardShortcut = cmd(Key::W);
    pub const CLOSE_TAB_ALT: KeyboardShortcut = cmd(Key::F4);
    pub const NEXT_TAB: KeyboardShortcut = KeyboardShortcut::new(Modifiers::CTRL, Key::Tab);
    pub const PREVIOUS_TAB: KeyboardShortcut =
        KeyboardShortcut::new(Modifiers::CTRL.plus(Modifiers::SHIFT), Key::Tab);
    pub const UNDO: KeyboardShortcut = cmd(Key::Z);
    pub const REDO: KeyboardShortcut = pick(KeyboardShortcut::new(CMD_SHIFT, Key::Z), cmd(Key::Y));
    pub const CUT: KeyboardShortcut = cmd(Key::X);
    pub const COPY: KeyboardShortcut = cmd(Key::C);
    pub const PASTE: KeyboardShortcut = cmd(Key::V);
    pub const SELECT_ALL: KeyboardShortcut = cmd(Key::A);
    pub const FIND: KeyboardShortcut = cmd(Key::F);
    pub const FIND_NEXT: KeyboardShortcut = KeyboardShortcut::new(Modifiers::NONE, Key::F3);
    pub const FIND_PREVIOUS: KeyboardShortcut = KeyboardShortcut::new(Modifiers::SHIFT, Key::F3);
    pub const FIND_NEXT_ALT: Option<KeyboardShortcut> =
        if IS_MAC { Some(cmd(Key::G)) } else { None };
    pub const FIND_PREVIOUS_ALT: Option<KeyboardShortcut> = if IS_MAC {
        Some(KeyboardShortcut::new(CMD_SHIFT, Key::G))
    } else {
        None
    };
    pub const REPLACE: KeyboardShortcut = pick(
        KeyboardShortcut::new(Modifiers::COMMAND.plus(Modifiers::ALT), Key::F),
        cmd(Key::H),
    );
    pub const GO_TO_LINE: KeyboardShortcut = pick(cmd(Key::L), cmd(Key::G));
    pub const TOGGLE_SIDEBAR: KeyboardShortcut = cmd(Key::B);
    pub const TOGGLE_LINE_NUMBERS: KeyboardShortcut = KeyboardShortcut::new(CMD_SHIFT, Key::L);
    pub const TOGGLE_PREVIEW: KeyboardShortcut = KeyboardShortcut::new(CMD_SHIFT, Key::M);
    pub const OPEN_FOLDER: KeyboardShortcut =
        KeyboardShortcut::new(CMD.plus(Modifiers::ALT), Key::O);
    pub const TOGGLE_WRAP: KeyboardShortcut = KeyboardShortcut::new(Modifiers::ALT, Key::Z);
    pub const COMMAND_PALETTE: KeyboardShortcut = KeyboardShortcut::new(CMD_SHIFT, Key::P);
    pub const COMMAND_PALETTE_F1: KeyboardShortcut =
        KeyboardShortcut::new(Modifiers::NONE, Key::F1);
    pub const ZOOM_IN: KeyboardShortcut = cmd(Key::Plus);
    pub const ZOOM_IN_ALT: KeyboardShortcut = cmd(Key::Equals);
    pub const ZOOM_OUT: KeyboardShortcut = cmd(Key::Minus);
    pub const ZOOM_RESET: KeyboardShortcut = cmd(Key::Num0);

    pub fn label(shortcut: KeyboardShortcut) -> String {
        shortcut.format(&ModifierNames::NAMES, IS_MAC)
    }

    pub fn quit_label() -> &'static str {
        if IS_MAC { "Cmd+Q" } else { "Alt+F4" }
    }

    pub fn help_text() -> String {
        let l = label;
        let mut rows = vec![
            (l(COMMAND_PALETTE), "Open command palette"),
            (format!("{} / {}", l(NEW_TAB), l(NEW_TAB_ALT)), "New tab"),
            (l(OPEN), "Open file"),
            (l(SAVE), "Save"),
            (l(SAVE_AS), "Save as"),
            (l(CLOSE_TAB), "Close tab"),
            (
                format!("{} / {}", l(NEXT_TAB), l(PREVIOUS_TAB)),
                "Next / previous tab",
            ),
            (format!("{} / {}", l(UNDO), l(REDO)), "Undo / redo"),
            (
                format!("{} / {} / {}", l(CUT), l(COPY), l(PASTE)),
                "Cut / copy / paste",
            ),
            (l(SELECT_ALL), "Select all"),
            (l(FIND), "Find"),
        ];
        let mut next = format!("{} / {}", l(FIND_NEXT), l(FIND_PREVIOUS));
        if let (Some(n), Some(p)) = (FIND_NEXT_ALT, FIND_PREVIOUS_ALT) {
            next = format!("{next} or {} / {}", l(n), l(p));
        }
        rows.push((next, "Find next / previous"));
        rows.push((l(REPLACE), "Find and replace"));
        rows.push((l(GO_TO_LINE), "Go to line"));
        rows.push((l(TOGGLE_SIDEBAR), "Toggle workspace sidebar"));
        rows.push((l(TOGGLE_PREVIEW), "Toggle Markdown split preview"));
        rows.push((l(OPEN_FOLDER), "Open folder workspace"));
        rows.push((l(TOGGLE_LINE_NUMBERS), "Toggle line numbers"));
        rows.push((l(TOGGLE_WRAP), "Toggle word wrap"));
        rows.push((
            format!("{} / {} / {}", l(ZOOM_IN), l(ZOOM_OUT), l(ZOOM_RESET)),
            "Zoom in / out / reset",
        ));
        rows.push(("Esc".into(), "Close find bar, palette, or dialog"));
        rows.push((quit_label().into(), "Exit"));
        rows.iter()
            .map(|(keys, action)| format!("{keys}\t{action}"))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

pub fn theme_preference(choice: ThemeChoice) -> egui::ThemePreference {
    match choice {
        ThemeChoice::System => egui::ThemePreference::System,
        ThemeChoice::Light => egui::ThemePreference::Light,
        ThemeChoice::Dark => egui::ThemePreference::Dark,
    }
}

/// Cohesive PWDS Strike Studio design tokens.
/// Dark Studio uses `#111318` canvas, `#181B22` workspace chrome, `#1F242E`
/// elevated surfaces, and `#F97316` Strike orange accents. Every foreground/
/// background pair is verified against WCAG AA in unit tests.
pub mod palette {
    use eframe::egui::{Color32, Theme};

    pub struct Palette {
        pub canvas: Color32,
        pub gutter_bg: Color32,
        pub active_line_bg: Color32,
        pub panel: Color32,
        pub elevated: Color32,
        pub control: Color32,
        pub control_hover: Color32,
        pub control_active: Color32,
        pub border: Color32,
        pub text: Color32,
        pub editor_text: Color32,
        pub weak_text: Color32,
        pub gutter_text: Color32,
        pub accent: Color32,
        pub accent_text: Color32,
        pub accent_soft: Color32,
        pub match_bg: Color32,
        pub ok_dot: Color32,
        pub warn_text: Color32,
        pub error_text: Color32,
        pub notice_bg: Color32,
        pub notice_border: Color32,
        pub notice_text: Color32,
        pub warn_icon: Color32,
        pub selection_bg: Color32,
    }

    pub const DARK: Palette = Palette {
        canvas: Color32::from_rgb(0x11, 0x13, 0x18),
        gutter_bg: Color32::from_rgb(0x14, 0x17, 0x1E),
        active_line_bg: Color32::from_rgb(0x18, 0x1C, 0x25),
        panel: Color32::from_rgb(0x18, 0x1B, 0x22),
        elevated: Color32::from_rgb(0x1F, 0x24, 0x2E),
        control: Color32::from_rgb(0x23, 0x29, 0x36),
        control_hover: Color32::from_rgb(0x2C, 0x33, 0x44),
        control_active: Color32::from_rgb(0x34, 0x3D, 0x52),
        border: Color32::from_rgb(0x2A, 0x30, 0x3D),
        text: Color32::from_rgb(0xF1, 0xF5, 0xF9),
        editor_text: Color32::from_rgb(0xE8, 0xEE, 0xF6),
        weak_text: Color32::from_rgb(0xA3, 0xAD, 0xBF),
        gutter_text: Color32::from_rgb(0x7B, 0x87, 0x9E),
        accent: Color32::from_rgb(0xF9, 0x73, 0x16),
        accent_text: Color32::from_rgb(0xFB, 0x92, 0x3C),
        accent_soft: Color32::from_rgba_unmultiplied(0xF9, 0x73, 0x16, 36),
        match_bg: Color32::from_rgba_unmultiplied(0xF9, 0x73, 0x16, 68),
        ok_dot: Color32::from_rgb(0x22, 0xC5, 0x5E),
        warn_text: Color32::from_rgb(0xFB, 0xBF, 0x24),
        error_text: Color32::from_rgb(0xF8, 0x71, 0x71),
        notice_bg: Color32::from_rgb(0x24, 0x1B, 0x12),
        notice_border: Color32::from_rgb(0xB4, 0x53, 0x09),
        notice_text: Color32::from_rgb(0xF8, 0xFA, 0xFC),
        warn_icon: Color32::from_rgb(0xFB, 0x92, 0x3C),
        selection_bg: Color32::from_rgba_unmultiplied(0xF9, 0x73, 0x16, 76),
    };

    pub const LIGHT: Palette = Palette {
        canvas: Color32::WHITE,
        gutter_bg: Color32::from_rgb(0xF8, 0xFA, 0xFC),
        active_line_bg: Color32::from_rgb(0xFF, 0xF7, 0xED),
        panel: Color32::from_rgb(0xF3, 0xF4, 0xF6),
        elevated: Color32::WHITE,
        control: Color32::from_rgb(0xE5, 0xE7, 0xEB),
        control_hover: Color32::from_rgb(0xD1, 0xD5, 0xDB),
        control_active: Color32::from_rgb(0xC4, 0xC9, 0xD4),
        border: Color32::from_rgb(0xD1, 0xD5, 0xDB),
        text: Color32::from_rgb(0x11, 0x18, 0x27),
        editor_text: Color32::from_rgb(0x0F, 0x17, 0x2A),
        weak_text: Color32::from_rgb(0x47, 0x55, 0x69),
        gutter_text: Color32::from_rgb(0x64, 0x74, 0x8B),
        accent: Color32::from_rgb(0xEA, 0x58, 0x0C),
        accent_text: Color32::from_rgb(0x9A, 0x34, 0x12),
        accent_soft: Color32::from_rgba_unmultiplied(0xEA, 0x58, 0x0C, 28),
        match_bg: Color32::from_rgba_unmultiplied(0xFB, 0x92, 0x3C, 72),
        ok_dot: Color32::from_rgb(0x14, 0x7A, 0x38),
        warn_text: Color32::from_rgb(0x9A, 0x34, 0x12),
        error_text: Color32::from_rgb(0xB9, 0x1C, 0x1C),
        notice_bg: Color32::from_rgb(0xFF, 0xF7, 0xED),
        notice_border: Color32::from_rgb(0xF9, 0x73, 0x16),
        notice_text: Color32::from_rgb(0x1E, 0x29, 0x3B),
        warn_icon: Color32::from_rgb(0xC2, 0x41, 0x0C),
        selection_bg: Color32::from_rgba_unmultiplied(0xEA, 0x58, 0x0C, 54),
    };

    pub fn for_theme(theme: Theme) -> &'static Palette {
        for_dark(theme == Theme::Dark)
    }

    pub fn for_dark(dark: bool) -> &'static Palette {
        if dark { &DARK } else { &LIGHT }
    }
}

impl NoteStrikeApp {
    pub fn new(
        ws: Workspace,
        dialogs: Box<dyn FileDialogs>,
        settings_path: Option<PathBuf>,
    ) -> Self {
        let saved_settings = ws.settings.clone();
        Self {
            ws,
            dialogs,
            settings_path,
            saved_settings,
            applied_theme: None,
            setup_done: false,
            logo: None,
            pwds_logo: None,
            goto_input: String::new(),
            folder_filter: String::new(),
            palette_open: false,
            palette_query: String::new(),
            palette_selected: 0,
            palette_focus_input: false,
            clipboard_request: None,
            focus_editor: true,
            scroll_to_selection: false,
            prompt_signature: None,
            capture: None,
            closing: false,
        }
    }

    pub fn open_command_palette(&mut self) {
        self.palette_open = true;
        self.palette_query.clear();
        self.palette_selected = 0;
        self.palette_focus_input = true;
    }

    /// Capture one fully painted frame to `path`, then close the window.
    pub fn capture_once(&mut self, path: PathBuf) -> Arc<Mutex<Option<Result<(), String>>>> {
        let outcome = Arc::new(Mutex::new(None));
        self.capture = Some(CaptureOnce {
            path,
            outcome: Arc::clone(&outcome),
            started: Instant::now(),
            settle_frames: 0,
            requested: false,
        });
        outcome
    }

    fn setup(&mut self, ctx: &egui::Context) {
        if self.setup_done {
            return;
        }
        self.setup_done = true;
        install_system_fonts(ctx);
        #[cfg(all(unix, not(target_os = "macos")))]
        if let Some(theme) = desktop_theme::detect() {
            ctx.options_mut(|o| o.fallback_theme = theme);
        }
        ctx.options_mut(|o| o.zoom_with_keyboard = false);

        for theme in [egui::Theme::Light, egui::Theme::Dark] {
            let p = palette::for_theme(theme);
            ctx.style_mut_of(theme, |style| {
                style.spacing.item_spacing = egui::vec2(8.0, 6.0);
                style.spacing.button_padding = egui::vec2(9.0, 4.5);
                style.spacing.menu_margin = Margin::same(8);
                style.spacing.window_margin = Margin::same(16);
                style
                    .text_styles
                    .insert(egui::TextStyle::Body, FontId::proportional(13.5));
                style
                    .text_styles
                    .insert(egui::TextStyle::Button, FontId::proportional(13.0));
                style
                    .text_styles
                    .insert(egui::TextStyle::Small, FontId::proportional(11.5));
                style
                    .text_styles
                    .insert(egui::TextStyle::Heading, FontId::proportional(18.0));
                style
                    .text_styles
                    .insert(egui::TextStyle::Monospace, FontId::monospace(13.0));

                let v = &mut style.visuals;
                v.panel_fill = p.panel;
                v.window_fill = p.elevated;
                v.window_stroke = Stroke::new(1.0, p.border);
                v.window_corner_radius = CornerRadius::same(8);
                v.menu_corner_radius = CornerRadius::same(6);
                v.extreme_bg_color = p.canvas;
                v.faint_bg_color = p.elevated;
                v.code_bg_color = p.control;
                v.override_text_color = None;
                v.weak_text_color = Some(p.weak_text);
                v.hyperlink_color = p.accent_text;
                v.warn_fg_color = p.warn_text;
                v.error_fg_color = p.error_text;
                v.selection.bg_fill = p.selection_bg;
                v.selection.stroke = Stroke::new(1.0, p.accent);
                v.text_cursor.stroke = Stroke::new(2.0, p.accent);

                v.widgets.noninteractive.bg_fill = p.panel;
                v.widgets.noninteractive.weak_bg_fill = p.panel;
                v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
                v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
                v.widgets.noninteractive.corner_radius = CornerRadius::same(5);

                v.widgets.inactive.bg_fill = p.control;
                v.widgets.inactive.weak_bg_fill = p.control;
                v.widgets.inactive.bg_stroke = Stroke::new(1.0, p.border);
                v.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text);
                v.widgets.inactive.corner_radius = CornerRadius::same(5);

                v.widgets.hovered.bg_fill = p.control_hover;
                v.widgets.hovered.weak_bg_fill = p.control_hover;
                v.widgets.hovered.bg_stroke = Stroke::new(1.0, p.accent);
                v.widgets.hovered.fg_stroke = Stroke::new(1.2, p.text);
                v.widgets.hovered.corner_radius = CornerRadius::same(5);

                v.widgets.active.bg_fill = p.control_active;
                v.widgets.active.weak_bg_fill = p.control_active;
                v.widgets.active.bg_stroke = Stroke::new(1.2, p.accent);
                v.widgets.active.fg_stroke = Stroke::new(1.5, p.text);
                v.widgets.active.corner_radius = CornerRadius::same(5);

                v.widgets.open.bg_fill = p.control_hover;
                v.widgets.open.weak_bg_fill = p.control_hover;
                v.widgets.open.bg_stroke = Stroke::new(1.0, p.accent);
                v.widgets.open.fg_stroke = Stroke::new(1.2, p.text);
                v.widgets.open.corner_radius = CornerRadius::same(5);
            });
        }

        self.logo = load_texture(ctx, "notestrike-logo", LOGO_PNG);
        self.pwds_logo = load_texture(ctx, "pwds-logo", PWDS_LOGO_PNG);
    }

    fn apply_theme(&mut self, ctx: &egui::Context) {
        if self.applied_theme == Some(self.ws.settings.theme) {
            return;
        }
        self.applied_theme = Some(self.ws.settings.theme);
        ctx.set_theme(theme_preference(self.ws.settings.theme));
    }

    fn persist_settings(&mut self) {
        if self.ws.settings != self.saved_settings {
            if let Some(path) = &self.settings_path {
                let _ = self.ws.settings.save(path);
            }
            self.saved_settings = self.ws.settings.clone();
        }
    }

    fn zoom(&mut self, delta: i32) {
        let z = &mut self.ws.settings.zoom_percent;
        *z = if delta == 0 {
            100
        } else {
            (*z as i32 + delta).clamp(Settings::ZOOM_MIN as i32, Settings::ZOOM_MAX as i32) as u32
        };
    }

    fn editor_id(tab_id: u64) -> Id {
        Id::new(("notestrike-editor", tab_id))
    }

    fn undo_redo(&mut self, ctx: &egui::Context, redo: bool) {
        let Some(tab) = self.ws.active_tab() else {
            return;
        };
        let (tab_id, id) = (tab.id, Self::editor_id(tab.id));
        let Some(mut state) = TextEditState::load(ctx, id) else {
            return;
        };
        let mut undoer = state.undoer();
        let current = (
            state.cursor.char_range().unwrap_or_default(),
            tab.text.clone(),
        );
        let restored = if redo {
            undoer.redo(&current).cloned()
        } else {
            undoer.undo(&current).cloned()
        };
        if let Some((range, text)) = restored {
            if let Some(tab) = self.ws.active_tab_mut() {
                tab.text = text;
            }
            state.cursor.set_char_range(Some(range));
            self.ws.text_edited(tab_id);
        }
        state.set_undoer(undoer);
        state.store(ctx, id);
        self.focus_editor = true;
    }

    fn run_command(&mut self, cmd: StudioCommand) {
        match cmd {
            StudioCommand::NewTab => {
                self.ws.new_tab();
                self.focus_editor = true;
            }
            StudioCommand::OpenFile => {
                self.ws.open_dialog(self.dialogs.as_mut());
            }
            StudioCommand::OpenFolder => {
                self.ws.open_folder_dialog(self.dialogs.as_mut());
            }
            StudioCommand::CloseFolder => {
                self.ws.set_workspace_folder(None);
                self.folder_filter.clear();
                self.ws.status = "Closed folder workspace.".into();
            }
            StudioCommand::Save => {
                self.ws.save_active(false, self.dialogs.as_mut());
            }
            StudioCommand::SaveAs => {
                self.ws.save_active(true, self.dialogs.as_mut());
            }
            StudioCommand::SaveAll => {
                self.ws.save_all(self.dialogs.as_mut());
            }
            StudioCommand::CloseTab => {
                if let Some(id) = self.ws.active_tab().map(|t| t.id) {
                    self.ws.request_close_tab(id);
                }
            }
            StudioCommand::ReloadFromDisk => {
                if let Some(id) = self.ws.active_tab().map(|t| t.id) {
                    self.ws.request_reload(id, None);
                }
            }
            StudioCommand::Find => {
                self.ws.show_find(false);
            }
            StudioCommand::Replace => {
                self.ws.show_find(true);
            }
            StudioCommand::GoToLine => {
                self.goto_input.clear();
                self.ws.prompts.push_back(Prompt::GoToLine);
            }
            StudioCommand::ToggleSidebar => {
                self.ws.settings.sidebar_open = !self.ws.settings.sidebar_open;
            }
            StudioCommand::ToggleLineNumbers => {
                self.ws.settings.line_numbers = !self.ws.settings.line_numbers;
            }
            StudioCommand::ToggleWordWrap => {
                self.ws.settings.word_wrap = !self.ws.settings.word_wrap;
            }
            StudioCommand::ToggleMarkdownPreview => {
                self.ws.settings.markdown_preview = !self.ws.settings.markdown_preview;
            }
            StudioCommand::ToggleStatusBar => {
                self.ws.settings.status_bar = !self.ws.settings.status_bar;
            }
            StudioCommand::ZoomIn => self.zoom(10),
            StudioCommand::ZoomOut => self.zoom(-10),
            StudioCommand::ZoomReset => self.zoom(0),
            StudioCommand::ThemeDark => self.ws.settings.theme = ThemeChoice::Dark,
            StudioCommand::ThemeLight => self.ws.settings.theme = ThemeChoice::Light,
            StudioCommand::ThemeSystem => self.ws.settings.theme = ThemeChoice::System,
            StudioCommand::SetEol(eol) => {
                if let Some(id) = self.ws.active_tab().map(|t| t.id) {
                    self.ws.set_eol(id, eol);
                }
            }
            StudioCommand::SetEncoding(enc) => {
                if let Some(id) = self.ws.active_tab().map(|t| t.id) {
                    self.ws.set_encoding(id, enc);
                }
            }
            StudioCommand::ImportLegacyNotebook => {
                self.ws.import_notebook(self.dialogs.as_mut());
            }
            StudioCommand::ClearRecentFiles => {
                self.ws.settings.clear_recent();
                self.ws.status = "Cleared recent files list.".into();
            }
            StudioCommand::KeyboardShortcuts => {
                self.ws.prompts.push_back(Prompt::Message {
                    title: "Keyboard shortcuts".into(),
                    body: keys::help_text(),
                });
            }
            StudioCommand::About => {
                self.ws.prompts.push_back(Prompt::About);
            }
        }
    }

    // ----- keyboard ------------------------------------------------------

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if self.ws.current_prompt().is_some() {
            return;
        }
        let pressed = |shortcut: KeyboardShortcut| ctx.input_mut(|i| i.consume_shortcut(&shortcut));
        if pressed(keys::COMMAND_PALETTE) || pressed(keys::COMMAND_PALETTE_F1) {
            if self.palette_open {
                self.palette_open = false;
                self.focus_editor = true;
            } else {
                self.open_command_palette();
            }
            return;
        }
        if self.palette_open {
            return;
        }
        // Specific combinations with Shift/Alt before unshifted chords.
        if pressed(keys::SAVE_AS) {
            self.run_command(StudioCommand::SaveAs);
        } else if pressed(keys::SAVE) {
            self.run_command(StudioCommand::Save);
        }
        if pressed(keys::TOGGLE_LINE_NUMBERS) {
            self.run_command(StudioCommand::ToggleLineNumbers);
        }
        if pressed(keys::TOGGLE_PREVIEW) {
            self.run_command(StudioCommand::ToggleMarkdownPreview);
        }
        if pressed(keys::OPEN_FOLDER) {
            self.run_command(StudioCommand::OpenFolder);
        }
        if pressed(keys::NEW_TAB) || pressed(keys::NEW_TAB_ALT) {
            self.run_command(StudioCommand::NewTab);
        }
        if pressed(keys::OPEN) {
            self.run_command(StudioCommand::OpenFile);
        }
        if pressed(keys::CLOSE_TAB) || pressed(keys::CLOSE_TAB_ALT) {
            self.run_command(StudioCommand::CloseTab);
        }
        if pressed(keys::TOGGLE_SIDEBAR) {
            self.run_command(StudioCommand::ToggleSidebar);
        }
        if pressed(keys::TOGGLE_WRAP) {
            self.run_command(StudioCommand::ToggleWordWrap);
        }
        if pressed(keys::REPLACE) {
            self.run_command(StudioCommand::Replace);
        } else if pressed(keys::FIND) {
            self.run_command(StudioCommand::Find);
        }
        if pressed(keys::FIND_PREVIOUS) || keys::FIND_PREVIOUS_ALT.is_some_and(pressed) {
            self.find_and_show(false);
        } else if pressed(keys::FIND_NEXT) || keys::FIND_NEXT_ALT.is_some_and(pressed) {
            self.find_and_show(true);
        }
        if pressed(keys::GO_TO_LINE) {
            self.run_command(StudioCommand::GoToLine);
        }
        if pressed(keys::PREVIOUS_TAB) {
            self.ws.next_tab(false);
            self.focus_editor = true;
        } else if pressed(keys::NEXT_TAB) {
            self.ws.next_tab(true);
            self.focus_editor = true;
        }
        if pressed(keys::ZOOM_IN) || pressed(keys::ZOOM_IN_ALT) {
            self.zoom(10);
        }
        if pressed(keys::ZOOM_OUT) {
            self.zoom(-10);
        }
        if pressed(keys::ZOOM_RESET) {
            self.zoom(0);
        }
        if self.ws.find.visible && ctx.input(|i| i.key_pressed(Key::Escape)) {
            self.ws.find.visible = false;
            self.focus_editor = true;
        }
    }

    fn find_and_show(&mut self, forward: bool) {
        if self.ws.find_step(forward) {
            self.focus_editor = true;
            self.scroll_to_selection = true;
        }
    }

    // ----- top studio header & menus -------------------------------------

    fn studio_header(&mut self, ui: &mut egui::Ui, can_show_sidebar: bool) {
        let p = palette::for_dark(ui.visuals().dark_mode);
        let width = ui.available_width();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if let Some(logo) = &self.logo {
                ui.add(
                    egui::Image::new(logo)
                        .fit_to_exact_size(egui::vec2(18.0, 18.0))
                        .alt_text("NoteStrike geometric mark"),
                );
            }
            if width > 500.0 {
                ui.label(RichText::new(APP_NAME).strong().color(p.text));
                ui.add_space(2.0);
                ui.separator();
            }

            self.menu_bar(ui);

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;

                let palette_label = if width > 780.0 {
                    format!("Commands  {}", keys::label(keys::COMMAND_PALETTE))
                } else {
                    "Commands".into()
                };
                if ui
                    .add(
                        egui::Button::new(RichText::new(palette_label).size(12.0))
                            .stroke(Stroke::new(1.0, p.border)),
                    )
                    .on_hover_text(format!(
                        "Open command palette ({} / F1)",
                        keys::label(keys::COMMAND_PALETTE)
                    ))
                    .clicked()
                {
                    self.open_command_palette();
                }

                if width > 620.0 {
                    let preview_on = self.ws.settings.markdown_preview;
                    let preview_btn = egui::Button::new(RichText::new("Preview").size(12.0))
                        .fill(if preview_on { p.accent_soft } else { p.control })
                        .stroke(Stroke::new(
                            1.0,
                            if preview_on { p.accent } else { p.border },
                        ));
                    if ui
                        .add(preview_btn)
                        .on_hover_text(format!(
                            "Toggle Markdown split preview ({})",
                            keys::label(keys::TOGGLE_PREVIEW)
                        ))
                        .clicked()
                    {
                        self.ws.settings.markdown_preview = !self.ws.settings.markdown_preview;
                    }

                    let find_active = self.ws.find.visible;
                    let find_btn = egui::Button::new(RichText::new("Find").size(12.0))
                        .fill(if find_active {
                            p.accent_soft
                        } else {
                            p.control
                        })
                        .stroke(Stroke::new(
                            1.0,
                            if find_active { p.accent } else { p.border },
                        ));
                    if ui
                        .add(find_btn)
                        .on_hover_text(format!("Find and replace ({})", keys::label(keys::FIND)))
                        .clicked()
                    {
                        if self.ws.find.visible {
                            self.ws.find.visible = false;
                            self.focus_editor = true;
                        } else {
                            self.ws.show_find(false);
                        }
                    }

                    let wrap_on = self.ws.settings.word_wrap;
                    let wrap_btn = egui::Button::new(RichText::new("Wrap").size(12.0))
                        .fill(if wrap_on { p.accent_soft } else { p.control })
                        .stroke(Stroke::new(1.0, if wrap_on { p.accent } else { p.border }));
                    if ui
                        .add(wrap_btn)
                        .on_hover_text(format!(
                            "Toggle word wrap ({})",
                            keys::label(keys::TOGGLE_WRAP)
                        ))
                        .clicked()
                    {
                        self.ws.settings.word_wrap = !self.ws.settings.word_wrap;
                    }
                }

                if can_show_sidebar {
                    let sidebar_on = self.ws.settings.sidebar_open;
                    let sidebar_btn = egui::Button::new(RichText::new("Workspace").size(12.0))
                        .fill(if sidebar_on { p.accent_soft } else { p.control })
                        .stroke(Stroke::new(
                            1.0,
                            if sidebar_on { p.accent } else { p.border },
                        ));
                    if ui
                        .add(sidebar_btn)
                        .on_hover_text(format!(
                            "Toggle workspace sidebar ({})",
                            keys::label(keys::TOGGLE_SIDEBAR)
                        ))
                        .clicked()
                    {
                        self.ws.settings.sidebar_open = !self.ws.settings.sidebar_open;
                    }
                }

                if width > 920.0
                    && let Some(path) = self.ws.active_tab().and_then(|t| t.path.as_ref())
                    && let Some(parent) = path.parent()
                {
                    ui.add_space(6.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(parent.display().to_string())
                                .size(11.5)
                                .color(p.weak_text),
                        )
                        .truncate(),
                    );
                }
            });
        });
    }

    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                if ui
                    .add(
                        egui::Button::new("New tab")
                            .shortcut_text(keys::label(keys::NEW_TAB)),
                    )
                    .clicked()
                {
                    ui.close();
                    self.run_command(StudioCommand::NewTab);
                }
                if ui
                    .add(egui::Button::new("Open…").shortcut_text(keys::label(keys::OPEN)))
                    .clicked()
                {
                    ui.close();
                    self.run_command(StudioCommand::OpenFile);
                }
                if ui
                    .add(
                        egui::Button::new("Open folder…")
                            .shortcut_text(keys::label(keys::OPEN_FOLDER)),
                    )
                    .clicked()
                {
                    ui.close();
                    self.run_command(StudioCommand::OpenFolder);
                }
                if self.ws.settings.workspace_folder.is_some()
                    && ui.button("Close folder workspace").clicked()
                {
                    ui.close();
                    self.run_command(StudioCommand::CloseFolder);
                }
                if !self.ws.settings.recent_files.is_empty() {
                    let recent_snapshot = self.ws.settings.recent_files.clone();
                    let mut open_recent: Option<PathBuf> = None;
                    let mut clear_recent = false;
                    ui.menu_button("Open recent", |ui| {
                        for path in &recent_snapshot {
                            let label = path
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| path.display().to_string());
                            if ui
                                .button(label)
                                .on_hover_text(path.display().to_string())
                                .clicked()
                            {
                                ui.close();
                                open_recent = Some(path.clone());
                            }
                        }
                        ui.separator();
                        if ui.button("Clear recent files").clicked() {
                            ui.close();
                            clear_recent = true;
                        }
                    });
                    if let Some(path) = open_recent {
                        self.ws.open_paths(&[path]);
                    }
                    if clear_recent {
                        self.run_command(StudioCommand::ClearRecentFiles);
                    }
                }
                ui.separator();
                if ui
                    .add(egui::Button::new("Save").shortcut_text(keys::label(keys::SAVE)))
                    .clicked()
                {
                    ui.close();
                    self.run_command(StudioCommand::Save);
                }
                if ui
                    .add(egui::Button::new("Save as…").shortcut_text(keys::label(keys::SAVE_AS)))
                    .clicked()
                {
                    ui.close();
                    self.run_command(StudioCommand::SaveAs);
                }
                if ui.button("Save all").clicked() {
                    ui.close();
                    self.run_command(StudioCommand::SaveAll);
                }
                ui.separator();
                let has_path = self.ws.active_tab().is_some_and(|t| t.path.is_some());
                ui.add_enabled_ui(has_path, |ui| {
                    if ui.button("Reload from disk").clicked() {
                        ui.close();
                        self.run_command(StudioCommand::ReloadFromDisk);
                    }
                    ui.menu_button("Reopen with encoding", |ui| {
                        for enc in TextEncoding::ALL {
                            if ui.button(enc.label()).clicked() {
                                ui.close();
                                if let Some(id) = self.ws.active_tab().map(|t| t.id) {
                                    self.ws.request_reload(id, Some(enc));
                                }
                            }
                        }
                    });
                });
                ui.separator();
                if ui
                    .button("Import NoteStrike 0.1 notebook…")
                    .on_hover_text(
                        "Copy notes from an old NoteStrike notebook folder into plain .md files. The notebook is not changed.",
                    )
                    .clicked()
                {
                    ui.close();
                    self.run_command(StudioCommand::ImportLegacyNotebook);
                }
                ui.separator();
                if ui
                    .add(egui::Button::new("Close tab").shortcut_text(keys::label(keys::CLOSE_TAB)))
                    .clicked()
                {
                    ui.close();
                    self.run_command(StudioCommand::CloseTab);
                }
                if ui
                    .add(egui::Button::new("Exit").shortcut_text(keys::quit_label()))
                    .clicked()
                {
                    ui.close();
                    self.ws.request_quit();
                }
            });

            ui.menu_button("Edit", |ui| {
                if ui
                    .add(egui::Button::new("Undo").shortcut_text(keys::label(keys::UNDO)))
                    .clicked()
                {
                    ui.close();
                    self.undo_redo(ui.ctx(), false);
                }
                if ui
                    .add(egui::Button::new("Redo").shortcut_text(keys::label(keys::REDO)))
                    .clicked()
                {
                    ui.close();
                    self.undo_redo(ui.ctx(), true);
                }
                ui.separator();
                for (label, shortcut, op) in [
                    ("Cut", keys::CUT, ClipboardOp::Cut),
                    ("Copy", keys::COPY, ClipboardOp::Copy),
                    ("Paste", keys::PASTE, ClipboardOp::Paste),
                ] {
                    if ui
                        .add(egui::Button::new(label).shortcut_text(keys::label(shortcut)))
                        .clicked()
                    {
                        ui.close();
                        self.clipboard_request = Some(op);
                    }
                }
                if ui
                    .add(
                        egui::Button::new("Select all")
                            .shortcut_text(keys::label(keys::SELECT_ALL)),
                    )
                    .clicked()
                {
                    ui.close();
                    if let Some(tab) = self.ws.active_tab() {
                        let end = tab.text.chars().count();
                        self.ws.selection_request = Some((tab.id, 0..end));
                    }
                }
                ui.separator();
                if ui
                    .add(egui::Button::new("Find…").shortcut_text(keys::label(keys::FIND)))
                    .clicked()
                {
                    ui.close();
                    self.ws.show_find(false);
                }
                if ui
                    .add(
                        egui::Button::new("Find next")
                            .shortcut_text(keys::label(keys::FIND_NEXT)),
                    )
                    .clicked()
                {
                    ui.close();
                    self.find_and_show(true);
                }
                if ui
                    .add(
                        egui::Button::new("Find previous")
                            .shortcut_text(keys::label(keys::FIND_PREVIOUS)),
                    )
                    .clicked()
                {
                    ui.close();
                    self.find_and_show(false);
                }
                if ui
                    .add(egui::Button::new("Replace…").shortcut_text(keys::label(keys::REPLACE)))
                    .clicked()
                {
                    ui.close();
                    self.ws.show_find(true);
                }
                if ui
                    .add(
                        egui::Button::new("Go to line…")
                            .shortcut_text(keys::label(keys::GO_TO_LINE)),
                    )
                    .clicked()
                {
                    ui.close();
                    self.run_command(StudioCommand::GoToLine);
                }
            });

            ui.menu_button("Format", |ui| {
                ui.checkbox(&mut self.ws.settings.word_wrap, "Word wrap");
                ui.separator();
                let Some(tab_id) = self.ws.active_tab().map(|t| t.id) else {
                    return;
                };
                let (current_eol, current_enc) = self
                    .ws
                    .active_tab()
                    .map(|t| (t.eol, t.encoding))
                    .unwrap_or((LineEnding::CrLf, TextEncoding::Utf8));
                ui.menu_button("Line endings", |ui| {
                    for eol in LineEnding::ALL {
                        if ui.radio(current_eol == eol, eol.label()).clicked() {
                            ui.close();
                            self.ws.set_eol(tab_id, eol);
                        }
                    }
                });
                ui.menu_button("Save with encoding", |ui| {
                    for enc in TextEncoding::ALL {
                        if ui.radio(current_enc == enc, enc.label()).clicked() {
                            ui.close();
                            self.ws.set_encoding(tab_id, enc);
                        }
                    }
                });
            });

            ui.menu_button("View", |ui| {
                if ui
                    .add(
                        egui::Button::new("Command palette…")
                            .shortcut_text(keys::label(keys::COMMAND_PALETTE)),
                    )
                    .clicked()
                {
                    ui.close();
                    self.open_command_palette();
                }
                ui.separator();
                ui.checkbox(&mut self.ws.settings.sidebar_open, "Workspace sidebar");
                ui.checkbox(
                    &mut self.ws.settings.markdown_preview,
                    "Markdown split preview",
                );
                ui.checkbox(&mut self.ws.settings.line_numbers, "Line numbers");
                ui.checkbox(&mut self.ws.settings.status_bar, "Status bar");
                ui.checkbox(
                    &mut self.ws.settings.restore_session,
                    "Restore previous session on startup",
                );
                ui.separator();
                ui.menu_button("Zoom", |ui| {
                    if ui
                        .add(egui::Button::new("Zoom in").shortcut_text(keys::label(keys::ZOOM_IN)))
                        .clicked()
                    {
                        self.zoom(10);
                    }
                    if ui
                        .add(
                            egui::Button::new("Zoom out")
                                .shortcut_text(keys::label(keys::ZOOM_OUT)),
                        )
                        .clicked()
                    {
                        self.zoom(-10);
                    }
                    if ui
                        .add(
                            egui::Button::new("Restore default zoom")
                                .shortcut_text(keys::label(keys::ZOOM_RESET)),
                        )
                        .clicked()
                    {
                        self.zoom(0);
                    }
                });
                ui.menu_button("Theme", |ui| {
                    for (choice, label) in [
                        (ThemeChoice::Dark, "Strike Dark (Studio)"),
                        (ThemeChoice::Light, "Light"),
                        (ThemeChoice::System, SYSTEM_THEME_LABEL),
                    ] {
                        if ui.radio(self.ws.settings.theme == choice, label).clicked() {
                            ui.close();
                            self.ws.settings.theme = choice;
                        }
                    }
                });
            });

            ui.menu_button("Help", |ui| {
                if ui
                    .add(egui::Button::new("Command palette…").shortcut_text("F1"))
                    .clicked()
                {
                    ui.close();
                    self.open_command_palette();
                }
                if ui.button("Keyboard shortcuts").clicked() {
                    ui.close();
                    self.run_command(StudioCommand::KeyboardShortcuts);
                }
                ui.separator();
                if ui.button("About NoteStrike").clicked() {
                    ui.close();
                    self.run_command(StudioCommand::About);
                }
            });
        });
    }

    // ----- resizable workspace sidebar -----------------------------------

    fn workspace_sidebar(&mut self, ui: &mut egui::Ui) {
        let p = palette::for_dark(ui.visuals().dark_mode);
        let mut activate_tab: Option<u64> = None;
        let mut close_tab: Option<u64> = None;
        let mut add_tab = false;
        let mut open_dialog = false;
        let mut open_recent: Option<PathBuf> = None;
        let mut clear_recent = false;
        let mut change_eol: Option<(u64, LineEnding)> = None;
        let mut change_enc: Option<(u64, TextEncoding)> = None;
        let mut trigger_goto = false;
        let mut jump_to_line: Option<usize> = None;
        let mut open_folder_btn = false;
        let mut close_folder_btn = false;

        egui::ScrollArea::vertical()
            .id_salt("notestrike-sidebar-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;

                // Section 1: Open Documents
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("Open documents ({})", self.ws.tabs.len()))
                            .strong()
                            .size(12.5)
                            .color(p.text),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(egui::Button::new(RichText::new("+ New").size(11.5)))
                            .on_hover_text(format!("New tab ({})", keys::label(keys::NEW_TAB)))
                            .clicked()
                        {
                            add_tab = true;
                        }
                    });
                });

                for (idx, tab) in self.ws.tabs.iter().enumerate() {
                    let selected = idx == self.ws.active;
                    let title = tab.title();
                    let dirty = tab.is_dirty();
                    let row_fill = if selected {
                        p.elevated
                    } else {
                        Color32::TRANSPARENT
                    };
                    let row_stroke = if selected {
                        Stroke::new(1.0, p.border)
                    } else {
                        Stroke::NONE
                    };
                    let frame = egui::Frame::NONE
                        .fill(row_fill)
                        .stroke(row_stroke)
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::symmetric(8, 5));
                    let resp = frame.show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let dot_color = if dirty {
                                p.accent
                            } else if selected {
                                p.ok_dot
                            } else {
                                p.weak_text
                            };
                            let (dot_rect, _) =
                                ui.allocate_exact_size(egui::vec2(7.0, 7.0), Sense::hover());
                            ui.painter()
                                .circle_filled(dot_rect.center(), 3.2, dot_color);

                            let text = if selected {
                                RichText::new(&title).strong().size(12.5).color(p.text)
                            } else {
                                RichText::new(&title).size(12.5).color(p.weak_text)
                            };
                            let label_resp = ui
                                .add(
                                    egui::Button::selectable(selected, text)
                                        .frame_when_inactive(false),
                                )
                                .on_hover_text(match &tab.path {
                                    Some(path) => path.display().to_string(),
                                    None => "Unsaved draft".into(),
                                });
                            if label_resp.clicked() {
                                activate_tab = Some(tab.id);
                            }
                            if label_resp.middle_clicked() {
                                close_tab = Some(tab.id);
                            }

                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new("×").size(13.5).color(p.weak_text),
                                        )
                                        .frame_when_inactive(false)
                                        .small(),
                                    )
                                    .on_hover_text("Close tab")
                                    .clicked()
                                {
                                    close_tab = Some(tab.id);
                                }
                                ui.label(
                                    RichText::new(tab.eol.short()).size(10.5).color(p.weak_text),
                                );
                            });
                        });
                    });
                    if selected {
                        let r = resp.response.rect;
                        ui.painter().rect_filled(
                            Rect::from_min_max(
                                Pos2::new(r.left(), r.top() + 4.0),
                                Pos2::new(r.left() + 2.5, r.bottom() - 4.0),
                            ),
                            1.0,
                            p.accent,
                        );
                    }
                }

                ui.add_space(4.0);
                ui.separator();

                // Section 2: Document Inspector
                ui.label(
                    RichText::new("Document inspector")
                        .strong()
                        .size(12.5)
                        .color(p.text),
                );
                if let Some(tab) = self.ws.active_tab() {
                    let tab_id = tab.id;
                    let eol = tab.eol;
                    let enc = tab.encoding;
                    let lines = search::line_count(&tab.text);
                    let words = search::word_count(&tab.text);
                    let chars = tab.text.chars().count();
                    let approx_bytes = tab.text.len() as u64;
                    let (line, col) = search::line_col(&tab.text, self.ws.selection.1);
                    let sel_span = self.ws.selection.1.saturating_sub(self.ws.selection.0);
                    let (integrity_label, integrity_color) =
                        if tab.external != ExternalState::InSync {
                            ("Changed on disk", p.warn_text)
                        } else if tab.invalid_sequences > 0 {
                            ("Encoding notice", p.warn_text)
                        } else if tab.read_only {
                            ("Read-only file", p.warn_text)
                        } else if tab.is_dirty() {
                            ("Modified · Unsaved", p.accent_text)
                        } else if tab.path.is_some() {
                            ("Saved · In sync", p.ok_dot)
                        } else {
                            ("Untitled draft", p.weak_text)
                        };

                    egui::Frame::NONE
                        .fill(p.elevated)
                        .stroke(Stroke::new(1.0, p.border))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::symmetric(10, 8))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.spacing_mut().item_spacing.y = 5.0;

                            inspector_row(ui, p, "State", integrity_label, integrity_color);
                            let pos_text = if sel_span > 0 {
                                format!("Ln {line}, Col {col} ({sel_span} sel)")
                            } else {
                                format!("Ln {line}, Col {col}")
                            };
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("Cursor").size(11.5).color(p.weak_text));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(pos_text).size(11.5).color(p.text),
                                            )
                                            .frame_when_inactive(false),
                                        )
                                        .on_hover_text("Go to line")
                                        .clicked()
                                    {
                                        trigger_goto = true;
                                    }
                                });
                            });
                            inspector_row(
                                ui,
                                p,
                                "Structure",
                                &format!("{lines} lines · {words} words"),
                                p.text,
                            );
                            inspector_row(
                                ui,
                                p,
                                "Volume",
                                &format!("{chars} chars · {}", human_size(approx_bytes)),
                                p.text,
                            );

                            ui.separator();
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("Encoding").size(11.5).color(p.weak_text));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.menu_button(RichText::new(enc.label()).size(11.5), |ui| {
                                        for candidate in TextEncoding::ALL {
                                            if ui
                                                .radio(candidate == enc, candidate.label())
                                                .clicked()
                                            {
                                                ui.close();
                                                change_enc = Some((tab_id, candidate));
                                            }
                                        }
                                    });
                                });
                            });
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("Endings").size(11.5).color(p.weak_text));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.menu_button(RichText::new(eol.label()).size(11.5), |ui| {
                                        for candidate in LineEnding::ALL {
                                            if ui
                                                .radio(candidate == eol, candidate.label())
                                                .clicked()
                                            {
                                                ui.close();
                                                change_eol = Some((tab_id, candidate));
                                            }
                                        }
                                    });
                                });
                            });
                        });
                }

                ui.add_space(4.0);
                ui.separator();

                // Optional Section: Outline & Backlinks (for Markdown headings / folder notes)
                if let Some(tab) = self.ws.active_tab() {
                    let headings = markdown::extract_headings(&tab.text);
                    let active_stem = tab
                        .path
                        .as_ref()
                        .and_then(|p| p.file_stem())
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let backlinks: Vec<(String, PathBuf)> =
                        markdown::backlinks_to(&self.ws.folder_notes, &active_stem)
                            .into_iter()
                            .map(|n| (n.file_name.clone(), n.path.clone()))
                            .collect();
                    if !headings.is_empty() || !backlinks.is_empty() {
                        ui.label(
                            RichText::new("Outline & backlinks")
                                .strong()
                                .size(12.5)
                                .color(p.text),
                        );
                        egui::Frame::NONE
                            .fill(p.elevated)
                            .stroke(Stroke::new(1.0, p.border))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(8, 7))
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                for h in headings.iter().take(24) {
                                    let indent = (h.level.saturating_sub(1) as f32) * 8.0;
                                    ui.horizontal(|ui| {
                                        ui.add_space(indent);
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new(&h.title)
                                                        .size(11.5)
                                                        .color(p.text),
                                                )
                                                .frame_when_inactive(false),
                                            )
                                            .on_hover_text(format!("Jump to line {}", h.line))
                                            .clicked()
                                        {
                                            jump_to_line = Some(h.line);
                                        }
                                    });
                                }
                                if !backlinks.is_empty() {
                                    if !headings.is_empty() {
                                        ui.separator();
                                    }
                                    ui.label(
                                        RichText::new(format!("Linked from ({})", backlinks.len()))
                                            .size(11.0)
                                            .color(p.accent_text),
                                    );
                                    for (name, path) in backlinks {
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new(name).size(11.5).color(p.text),
                                                )
                                                .frame_when_inactive(false),
                                            )
                                            .on_hover_text(path.display().to_string())
                                            .clicked()
                                        {
                                            open_recent = Some(path);
                                        }
                                    }
                                }
                            });
                        ui.add_space(4.0);
                        ui.separator();
                    }
                }

                // Optional Section: Folder Workspace / Vault
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Folder workspace")
                            .strong()
                            .size(12.5)
                            .color(p.text),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if self.ws.settings.workspace_folder.is_some() {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Close").size(11.0).color(p.weak_text),
                                    )
                                    .frame_when_inactive(false),
                                )
                                .clicked()
                            {
                                close_folder_btn = true;
                            }
                        } else if ui
                            .add(egui::Button::new(RichText::new("Open…").size(11.0)))
                            .clicked()
                        {
                            open_folder_btn = true;
                        }
                    });
                });
                if let Some(ref folder) = self.ws.settings.workspace_folder {
                    ui.add(
                        egui::Label::new(
                            RichText::new(folder.display().to_string())
                                .size(10.5)
                                .color(p.weak_text),
                        )
                        .truncate(),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut self.folder_filter)
                            .desired_width(f32::INFINITY)
                            .hint_text("Filter folder files…"),
                    );
                    let q = self.folder_filter.trim().to_ascii_lowercase();
                    for note in self
                        .ws
                        .folder_notes
                        .iter()
                        .filter(|n| q.is_empty() || n.file_name.to_ascii_lowercase().contains(&q))
                        .take(60)
                    {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(&note.file_name).size(12.0).color(p.text),
                                )
                                .frame_when_inactive(false),
                            )
                            .on_hover_text(note.path.display().to_string())
                            .clicked()
                        {
                            open_recent = Some(note.path.clone());
                        }
                    }
                } else {
                    ui.label(
                        RichText::new(
                            "Open a folder to browse notes and index [[wikilink]] backlinks.",
                        )
                        .size(11.0)
                        .color(p.weak_text),
                    );
                }

                ui.add_space(4.0);
                ui.separator();

                // Section 3: Recent Files
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Recent files")
                            .strong()
                            .size(12.5)
                            .color(p.text),
                    );
                    if !self.ws.settings.recent_files.is_empty() {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Clear").size(11.0).color(p.weak_text),
                                    )
                                    .frame_when_inactive(false),
                                )
                                .on_hover_text("Clear recent files history")
                                .clicked()
                            {
                                clear_recent = true;
                            }
                        });
                    }
                });

                if self.ws.settings.recent_files.is_empty() {
                    egui::Frame::NONE
                        .fill(p.elevated)
                        .stroke(Stroke::new(1.0, p.border))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(Margin::symmetric(10, 8))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.label(
                                RichText::new(
                                    "Files you open or save appear here for one-click access.",
                                )
                                .size(11.5)
                                .color(p.weak_text),
                            );
                            ui.add_space(4.0);
                            if ui.button(RichText::new("Open file…").size(12.0)).clicked() {
                                open_dialog = true;
                            }
                        });
                } else {
                    for path in &self.ws.settings.recent_files {
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| path.display().to_string());
                        let folder = path
                            .parent()
                            .map(|d| d.display().to_string())
                            .unwrap_or_default();
                        let resp = ui
                            .add(
                                egui::Button::new(RichText::new(name).size(12.0).color(p.text))
                                    .frame_when_inactive(false),
                            )
                            .on_hover_text(path.display().to_string());
                        if resp.clicked() {
                            open_recent = Some(path.clone());
                        }
                        if !folder.is_empty() {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(folder).size(10.5).color(p.weak_text),
                                )
                                .truncate(),
                            );
                        }
                    }
                }
            });

        if let Some(id) = activate_tab {
            self.ws.activate(id);
            self.focus_editor = true;
        }
        if let Some(id) = close_tab {
            self.ws.request_close_tab(id);
        }
        if add_tab {
            self.run_command(StudioCommand::NewTab);
        }
        if open_dialog {
            self.run_command(StudioCommand::OpenFile);
        }
        if let Some(path) = open_recent {
            self.ws.open_paths(&[path]);
        }
        if clear_recent {
            self.run_command(StudioCommand::ClearRecentFiles);
        }
        if let Some((id, eol)) = change_eol {
            self.ws.set_eol(id, eol);
        }
        if let Some((id, enc)) = change_enc {
            self.ws.set_encoding(id, enc);
        }
        if trigger_goto {
            self.run_command(StudioCommand::GoToLine);
        }
        if let Some(line) = jump_to_line
            && self.ws.go_to_line(line).is_ok()
        {
            self.focus_editor = true;
            self.scroll_to_selection = true;
        }
        if open_folder_btn {
            self.run_command(StudioCommand::OpenFolder);
        }
        if close_folder_btn {
            self.run_command(StudioCommand::CloseFolder);
        }
    }

    // ----- live markdown split preview -----------------------------------

    fn markdown_preview_panel(&mut self, ui: &mut egui::Ui) {
        let p = palette::for_dark(ui.visuals().dark_mode);
        let text_snapshot = self
            .ws
            .active_tab()
            .map(|t| (t.title(), t.text.clone()))
            .unwrap_or_default();
        let (title, source) = text_snapshot;
        let blocks = markdown::parse_blocks(&source);
        let mut follow_wiki: Option<String> = None;
        let mut jump_line: Option<usize> = None;
        let mut close_preview = false;

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("Preview · {title}"))
                    .strong()
                    .size(12.5)
                    .color(p.text),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .add(
                        egui::Button::new(RichText::new("×").size(14.0).color(p.weak_text))
                            .frame_when_inactive(false),
                    )
                    .on_hover_text(format!(
                        "Close preview ({})",
                        keys::label(keys::TOGGLE_PREVIEW)
                    ))
                    .clicked()
                {
                    close_preview = true;
                }
            });
        });
        ui.separator();

        egui::ScrollArea::vertical()
            .id_salt("notestrike-md-preview-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                if blocks.is_empty() {
                    ui.label(
                        RichText::new(
                            "Type Markdown headings (#), lists (- [x]), code fences (```), or [[WikiLinks]] to preview them live.",
                        )
                        .size(12.5)
                        .color(p.weak_text),
                    );
                }
                for block in blocks {
                    match block {
                        MdBlock::Heading { level, line, spans } => {
                            let size = match level {
                                1 => 20.0,
                                2 => 17.0,
                                3 => 15.0,
                                _ => 13.5,
                            };
                            ui.add_space(if level <= 2 { 4.0 } else { 2.0 });
                            let resp = ui.horizontal_wrapped(|ui| {
                                render_spans(ui, p, &spans, size, true, &mut follow_wiki);
                            });
                            if resp
                                .response
                                .interact(Sense::click())
                                .on_hover_text(format!("Jump to line {line}"))
                                .clicked()
                            {
                                jump_line = Some(line);
                            }
                            if level <= 2 {
                                ui.separator();
                            }
                        }
                        MdBlock::Paragraph(spans) => {
                            ui.horizontal_wrapped(|ui| {
                                render_spans(ui, p, &spans, 13.5, false, &mut follow_wiki);
                            });
                        }
                        MdBlock::Quote(spans) => {
                            let frame = egui::Frame::NONE
                                .fill(p.elevated)
                                .corner_radius(CornerRadius::same(5))
                                .inner_margin(Margin {
                                    left: 12,
                                    right: 10,
                                    top: 6,
                                    bottom: 6,
                                });
                            let resp = frame.show(ui, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    render_spans(ui, p, &spans, 13.0, false, &mut follow_wiki);
                                });
                            });
                            let r = resp.response.rect;
                            ui.painter().rect_filled(
                                Rect::from_min_max(
                                    Pos2::new(r.left(), r.top() + 2.0),
                                    Pos2::new(r.left() + 3.0, r.bottom() - 2.0),
                                ),
                                1.5,
                                p.accent,
                            );
                        }
                        MdBlock::BulletItem(spans) => {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(RichText::new("•").strong().color(p.accent));
                                render_spans(ui, p, &spans, 13.5, false, &mut follow_wiki);
                            });
                        }
                        MdBlock::TaskItem { checked, spans } => {
                            ui.horizontal_wrapped(|ui| {
                                let (icon, col) = if checked {
                                    ("☑", p.ok_dot)
                                } else {
                                    ("☐", p.weak_text)
                                };
                                ui.label(RichText::new(icon).color(col));
                                render_spans(ui, p, &spans, 13.5, false, &mut follow_wiki);
                            });
                        }
                        MdBlock::CodeBlock { lang, code } => {
                            egui::Frame::NONE
                                .fill(p.elevated)
                                .stroke(Stroke::new(1.0, p.border))
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::symmetric(10, 8))
                                .show(ui, |ui| {
                                    ui.set_min_width(ui.available_width());
                                    if !lang.is_empty() {
                                        ui.label(
                                            RichText::new(lang)
                                                .monospace()
                                                .size(10.5)
                                                .color(p.accent_text),
                                        );
                                    }
                                    ui.label(
                                        RichText::new(code)
                                            .monospace()
                                            .size(12.5)
                                            .color(p.editor_text),
                                    );
                                });
                        }
                        MdBlock::Rule => {
                            ui.separator();
                        }
                    }
                }
            });

        if close_preview {
            self.ws.settings.markdown_preview = false;
        }
        if let Some(target) = follow_wiki {
            self.ws.open_wikilink(&target);
        }
        if let Some(line) = jump_line
            && self.ws.go_to_line(line).is_ok()
        {
            self.focus_editor = true;
            self.scroll_to_selection = true;
        }
    }

    // ----- tab strip -----------------------------------------------------

    fn tab_strip(&mut self, ui: &mut egui::Ui) {
        let p = palette::for_dark(ui.visuals().dark_mode);
        let mut activate = None;
        let mut close = None;
        let mut add = false;

        egui::ScrollArea::horizontal()
            .id_salt("notestrike-tabs")
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for (index, tab) in self.ws.tabs.iter().enumerate() {
                        let selected = index == self.ws.active;
                        let title = tab.title();
                        let dirty = tab.is_dirty();
                        let fill = if selected {
                            p.elevated
                        } else {
                            Color32::TRANSPARENT
                        };
                        let stroke = if selected {
                            Stroke::new(1.0, p.border)
                        } else {
                            Stroke::NONE
                        };
                        let frame = egui::Frame::NONE
                            .fill(fill)
                            .stroke(stroke)
                            .corner_radius(CornerRadius {
                                nw: 6,
                                ne: 6,
                                sw: 0,
                                se: 0,
                            })
                            .inner_margin(Margin::symmetric(10, 5));
                        let tab_resp = frame.show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                if dirty {
                                    let (dot, _) = ui
                                        .allocate_exact_size(egui::vec2(7.0, 7.0), Sense::hover());
                                    ui.painter().circle_filled(dot.center(), 3.2, p.accent);
                                }
                                let text = if selected {
                                    RichText::new(&title).strong().color(p.text)
                                } else {
                                    RichText::new(&title).color(p.weak_text)
                                };
                                let response = ui
                                    .add(
                                        egui::Button::selectable(selected, text)
                                            .frame_when_inactive(false),
                                    )
                                    .on_hover_text(match &tab.path {
                                        Some(path) => path.display().to_string(),
                                        None => "Unsaved draft".into(),
                                    });
                                let accessible = format!(
                                    "Tab {} of {}: {title}{}",
                                    index + 1,
                                    self.ws.tabs.len(),
                                    if dirty { ", modified" } else { "" }
                                );
                                response.widget_info(|| {
                                    egui::WidgetInfo::selected(
                                        egui::WidgetType::SelectableLabel,
                                        true,
                                        selected,
                                        &accessible,
                                    )
                                });
                                if response.clicked() {
                                    activate = Some(tab.id);
                                }
                                if response.middle_clicked() {
                                    close = Some(tab.id);
                                }
                                let close_btn = ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new("×").size(14.5).color(p.weak_text),
                                        )
                                        .frame_when_inactive(false)
                                        .small(),
                                    )
                                    .on_hover_text(format!(
                                        "Close tab ({})",
                                        keys::label(keys::CLOSE_TAB)
                                    ));
                                let close_name = format!("Close {title}");
                                close_btn.widget_info(|| {
                                    egui::WidgetInfo::labeled(
                                        egui::WidgetType::Button,
                                        true,
                                        &close_name,
                                    )
                                });
                                if close_btn.clicked() {
                                    close = Some(tab.id);
                                }
                            });
                        });
                        if selected {
                            let r = tab_resp.response.rect;
                            ui.painter().rect_filled(
                                Rect::from_min_max(
                                    Pos2::new(r.left() + 1.0, r.top()),
                                    Pos2::new(r.right() - 1.0, r.top() + 2.0),
                                ),
                                CornerRadius {
                                    nw: 6,
                                    ne: 6,
                                    sw: 0,
                                    se: 0,
                                },
                                p.accent,
                            );
                        }
                    }
                    let plus = ui
                        .add(
                            egui::Button::new(RichText::new("+").size(15.5).color(p.weak_text))
                                .frame_when_inactive(false),
                        )
                        .on_hover_text(format!("New tab ({})", keys::label(keys::NEW_TAB)));
                    plus.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "New tab")
                    });
                    if plus.clicked() {
                        add = true;
                    }
                });
            });

        if let Some(id) = activate {
            self.ws.activate(id);
            self.focus_editor = true;
        }
        if let Some(id) = close {
            self.ws.request_close_tab(id);
        }
        if add {
            self.ws.new_tab();
            self.focus_editor = true;
        }
    }

    // ----- find & replace bar --------------------------------------------

    fn find_bar(&mut self, ui: &mut egui::Ui) {
        let p = palette::for_dark(ui.visuals().dark_mode);
        let narrow = ui.available_width() < 640.0;
        let field_width = if narrow {
            (ui.available_width() - 28.0).max(120.0)
        } else {
            230.0
        };
        ui.horizontal_wrapped(|ui| {
            let find_label = ui.label(RichText::new("Find").strong().size(12.5));
            let response = ui.add(
                egui::TextEdit::singleline(&mut self.ws.find.needle)
                    .desired_width(field_width)
                    .hint_text("Search text…"),
            );
            let response = response.labelled_by(find_label.id);
            if self.ws.find.focus_request {
                response.request_focus();
                self.ws.find.focus_request = false;
            }
            if response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                let backwards = ui.input(|i| i.modifiers.shift);
                self.ws.find_step(!backwards);
                self.scroll_to_selection = true;
            }
            if ui
                .button(FIND_PREVIOUS_ICON)
                .on_hover_text(format!(
                    "Find previous ({})",
                    keys::label(keys::FIND_PREVIOUS)
                ))
                .clicked()
            {
                self.ws.find_step(false);
                self.scroll_to_selection = true;
            }
            if ui
                .button(FIND_NEXT_ICON)
                .on_hover_text(format!("Find next ({})", keys::label(keys::FIND_NEXT)))
                .clicked()
            {
                self.ws.find_step(true);
                self.scroll_to_selection = true;
            }
            ui.checkbox(&mut self.ws.find.options.match_case, "Match case");
            ui.checkbox(&mut self.ws.find.options.whole_word, "Whole word");
            ui.checkbox(&mut self.ws.find.options.wrap_around, "Wrap");
            if let Some(tab) = self.ws.active_tab()
                && !self.ws.find.needle.is_empty()
            {
                let n =
                    search::count_matches(&tab.text, &self.ws.find.needle, self.ws.find.options);
                let (badge_text, badge_color) = if n == 0 {
                    ("No matches".to_string(), p.warn_text)
                } else {
                    (
                        format!("{n} match{}", if n == 1 { "" } else { "es" }),
                        p.accent_text,
                    )
                };
                ui.label(RichText::new(badge_text).size(12.0).color(badge_color));
            }
            if ui
                .button(if self.ws.find.replace_visible {
                    "Hide replace"
                } else {
                    "Replace…"
                })
                .clicked()
            {
                self.ws.find.replace_visible = !self.ws.find.replace_visible;
            }
            if ui.button("×").on_hover_text("Close (Esc)").clicked() {
                self.ws.find.visible = false;
                self.focus_editor = true;
            }
        });
        if self.ws.find.replace_visible {
            ui.horizontal_wrapped(|ui| {
                let label = ui.label(RichText::new("Replace").strong().size(12.5));
                ui.add(
                    egui::TextEdit::singleline(&mut self.ws.find.replacement)
                        .desired_width(field_width)
                        .hint_text("Replacement text…"),
                )
                .labelled_by(label.id);
                if ui.button("Replace").clicked() {
                    self.ws.replace_step();
                    self.scroll_to_selection = true;
                }
                if ui.button("Replace all").clicked() {
                    self.ws.replace_all();
                }
            });
        }
    }

    // ----- diagnostic notices --------------------------------------------

    fn notices(&mut self, ui: &mut egui::Ui) {
        let Some(tab) = self.ws.active_tab() else {
            return;
        };
        let id = tab.id;
        let p = palette::for_dark(ui.visuals().dark_mode);
        let mut action: Option<NoticeAction> = None;
        let notice = |ui: &mut egui::Ui, text: String| {
            ui.label(RichText::new("⚠").strong().color(p.warn_icon));
            ui.label(RichText::new(text).color(p.notice_text));
        };
        match tab.external {
            ExternalState::ChangedOnDisk => {
                ui.horizontal_wrapped(|ui| {
                    notice(ui, "This file was changed by another program.".into());
                    if ui.button("Reload").clicked() {
                        action = Some(NoticeAction::Reload(None));
                    }
                    if ui.button("Keep my version").clicked() {
                        action = Some(NoticeAction::KeepMine);
                    }
                });
            }
            ExternalState::MissingOnDisk => {
                ui.horizontal_wrapped(|ui| {
                    notice(
                        ui,
                        "This file was deleted, renamed, or moved. Your text is still here.".into(),
                    );
                    if ui.button("Keep editing").clicked() {
                        action = Some(NoticeAction::KeepMine);
                    }
                });
            }
            ExternalState::InSync => {}
        }
        if tab.invalid_sequences > 0 {
            let enc = tab.encoding;
            ui.horizontal_wrapped(|ui| {
                notice(
                    ui,
                    format!(
                        "{} byte sequence(s) could not be decoded as {} and are shown as \u{FFFD}{}. Saving would replace them permanently.",
                        tab.invalid_sequences,
                        enc.label(),
                        tab.first_invalid_offset
                            .map(|o| format!(" (first at byte {o})"))
                            .unwrap_or_default()
                    ),
                );
                for alt in [
                    TextEncoding::Windows1252,
                    TextEncoding::Utf8,
                    TextEncoding::Utf16Le,
                ] {
                    if alt != enc && ui.button(format!("Reopen as {}", alt.label())).clicked() {
                        action = Some(NoticeAction::Reload(Some(alt)));
                    }
                }
            });
        }
        if tab.contains_nul {
            ui.horizontal_wrapped(|ui| {
                notice(
                    ui,
                    "This file contains NUL bytes and may be binary. Saving it as text can damage it."
                        .into(),
                );
            });
        }
        if tab.read_only {
            ui.horizontal_wrapped(|ui| {
                notice(
                    ui,
                    "This file is read-only. Use Save As to keep your changes in a new file."
                        .into(),
                );
            });
        }
        if let Some(counts) = tab.mixed_eol {
            ui.horizontal_wrapped(|ui| {
                notice(
                    ui,
                    format!(
                        "Mixed line endings ({} CRLF, {} LF, {} CR). Saving will use {}.",
                        counts.crlf,
                        counts.lf,
                        counts.cr,
                        tab.eol.short()
                    ),
                );
            });
        }
        match action {
            Some(NoticeAction::Reload(encoding)) => self.ws.request_reload(id, encoding),
            Some(NoticeAction::KeepMine) => self.ws.keep_my_version(id),
            None => {}
        }
    }

    // ----- central editor with synchronized gutter -----------------------

    fn editor(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let p = palette::for_dark(ui.visuals().dark_mode);
        let zoom_scale = self.ws.settings.zoom_percent as f32 / 100.0;
        let font = FontId::monospace(BASE_FONT_SIZE * zoom_scale);
        let wrap = self.ws.settings.word_wrap;
        let show_gutter = self.ws.settings.line_numbers;

        let Some(index) = self.ws.tabs.get(self.ws.active).map(|_| self.ws.active) else {
            return;
        };
        let tab_id = self.ws.tabs[index].id;
        let title = self.ws.tabs[index].title();
        let is_pristine = self.ws.tabs[index].is_pristine_untitled();
        let id = Self::editor_id(tab_id);

        let mut scroll_now = std::mem::take(&mut self.scroll_to_selection);
        if let Some((target, range)) = self.ws.selection_request.take()
            && target == tab_id
        {
            ctx.memory_mut(|m| m.request_focus(id));
            let mut state = TextEditState::load(&ctx, id).unwrap_or_default();
            state.cursor.set_char_range(Some(CCursorRange::two(
                CCursor::new(range.start),
                CCursor::new(range.end),
            )));
            state.store(&ctx, id);
            self.focus_editor = true;
            scroll_now = true;
        }

        let total_lines = search::line_count(&self.ws.tabs[index].text);
        let digits = total_lines.max(99).to_string().len();
        let max_gutter_font = 88.0 / (digits as f32 * 0.64);
        let gutter_font_size = ((BASE_FONT_SIZE - 1.5).max(10.0) * zoom_scale).min(max_gutter_font);
        let gutter_font = FontId::monospace(gutter_font_size);
        let gutter_width = if show_gutter {
            ((digits as f32 * gutter_font.size * 0.62) + 20.0)
                .round()
                .min(108.0)
        } else {
            0.0
        };
        let left_text_margin = if show_gutter {
            (gutter_width + 14.0).clamp(36.0, 122.0) as i8
        } else {
            14
        };

        let highlight_needle = if self.ws.find.visible && !self.ws.find.needle.is_empty() {
            Some((self.ws.find.needle.clone(), self.ws.find.options))
        } else {
            None
        };
        let text_color = p.editor_text;
        let match_bg = p.match_bg;

        let mut layouter = |ui: &egui::Ui, buf: &dyn TextBuffer, wrap_width: f32| {
            let text = buf.as_str();
            let max_width = if wrap { wrap_width } else { f32::INFINITY };
            if let Some((ref needle, opts)) = highlight_needle {
                let matches = search::find_all(text, needle, opts, MAX_HIGHLIGHTED_MATCHES);
                if !matches.is_empty() {
                    let mut job = LayoutJob {
                        wrap: TextWrapping {
                            max_width,
                            ..Default::default()
                        },
                        break_on_newline: true,
                        keep_trailing_whitespace: true,
                        ..Default::default()
                    };
                    let normal_fmt = TextFormat::simple(font.clone(), text_color);
                    let mut match_fmt = TextFormat::simple(font.clone(), text_color);
                    match_fmt.background = match_bg;

                    let mut cursor = 0;
                    for range in matches {
                        if range.start > cursor {
                            job.append(&text[cursor..range.start], 0.0, normal_fmt.clone());
                        }
                        job.append(&text[range.start..range.end], 0.0, match_fmt.clone());
                        cursor = range.end;
                    }
                    if cursor < text.len() {
                        job.append(&text[cursor..], 0.0, normal_fmt);
                    }
                    return ui.fonts_mut(|f| f.layout_job(job));
                }
            }
            let mut job = LayoutJob::simple(text.to_owned(), font.clone(), text_color, max_width);
            job.keep_trailing_whitespace = true;
            ui.fonts_mut(|f| f.layout_job(job))
        };

        let row_height = font.size * 1.32;
        let available = ui.available_size();
        let rows = ((available.y / row_height).floor() as usize).max(1);
        let scroll = if wrap {
            egui::ScrollArea::vertical()
        } else {
            egui::ScrollArea::both()
        };
        let clipboard = self.clipboard_request.take();
        let focus = std::mem::take(&mut self.focus_editor);

        let outer_rect = ui.max_rect();
        let tab = &mut self.ws.tabs[index];
        let output = scroll
            .id_salt(("notestrike-scroll", tab_id))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // Reserve background shape slots underneath TextEdit so the
                // active-line highlight and gutter paint behind text on the
                // exact same frame with zero scroll desync.
                let active_band_slot = ui.painter().add(Shape::Noop);
                let gutter_bg_slot = ui.painter().add(Shape::Noop);
                let gutter_border_slot = ui.painter().add(Shape::Noop);

                let edit = egui::TextEdit::multiline(&mut tab.text)
                    .id(id)
                    .font(font.clone())
                    .frame(egui::Frame::NONE.inner_margin(Margin {
                        left: left_text_margin,
                        right: 16,
                        top: 10,
                        bottom: 14,
                    }))
                    .lock_focus(true)
                    .desired_rows(rows)
                    .desired_width(if wrap {
                        ui.available_width()
                    } else {
                        f32::INFINITY
                    })
                    .min_size(available)
                    .layouter(&mut layouter);
                let output = edit.show(ui);

                let edit_rect = output.response.rect;
                let clip = ui.clip_rect();
                let active_cursor = output
                    .cursor_range
                    .map(|r| r.primary)
                    .unwrap_or_else(|| CCursor::new(0));
                let active_line = search::line_col(&tab.text, active_cursor.index).0;

                // Active cursor row band
                let cursor_rect = output
                    .galley
                    .pos_from_cursor(active_cursor)
                    .translate(output.galley_pos.to_vec2());
                let band_rect = Rect::from_min_max(
                    Pos2::new(edit_rect.left(), cursor_rect.top() - 1.0),
                    Pos2::new(
                        edit_rect.right().max(clip.right()),
                        cursor_rect.bottom() + 1.0,
                    ),
                );
                ui.painter().set(
                    active_band_slot,
                    Shape::rect_filled(band_rect, 0.0, p.active_line_bg),
                );

                // Synchronized line-number gutter (only visible rows painted)
                if show_gutter {
                    let g_right = edit_rect.left() + gutter_width;
                    let g_rect = Rect::from_min_max(
                        Pos2::new(edit_rect.left(), edit_rect.top().min(clip.top())),
                        Pos2::new(g_right, edit_rect.bottom().max(clip.bottom())),
                    );
                    ui.painter()
                        .set(gutter_bg_slot, Shape::rect_filled(g_rect, 0.0, p.gutter_bg));
                    ui.painter().set(
                        gutter_border_slot,
                        Shape::line_segment(
                            [
                                Pos2::new(g_right, g_rect.top()),
                                Pos2::new(g_right, g_rect.bottom()),
                            ],
                            Stroke::new(1.0, p.border),
                        ),
                    );

                    let line_starts = search::line_starts_chars(&tab.text);
                    for (idx_0, &char_start) in line_starts.iter().enumerate() {
                        let line_rect = output
                            .galley
                            .pos_from_cursor(CCursor::new(char_start))
                            .translate(output.galley_pos.to_vec2());
                        if line_rect.bottom() < clip.top() - 24.0 {
                            continue;
                        }
                        if line_rect.top() > clip.bottom() + 24.0 {
                            break;
                        }
                        let line_no = idx_0 + 1;
                        let num_color = if line_no == active_line {
                            p.accent
                        } else {
                            p.gutter_text
                        };
                        ui.painter().text(
                            Pos2::new(g_right - 9.0, line_rect.center().y),
                            Align2::RIGHT_CENTER,
                            line_no.to_string(),
                            gutter_font.clone(),
                            num_color,
                        );
                    }
                }

                if scroll_now && let Some(range) = output.cursor_range {
                    let rect = output
                        .galley
                        .pos_from_cursor(range.primary)
                        .translate(output.galley_pos.to_vec2())
                        .expand(row_height);
                    ui.scroll_to_rect(rect, Some(Align::Center));
                }
                output
            })
            .inner;

        let response = &output.response.response;
        if focus || clipboard.is_some() {
            response.request_focus();
        }
        if let Some(op) = clipboard {
            ctx.send_viewport_cmd(match op {
                ClipboardOp::Cut => ViewportCommand::RequestCut,
                ClipboardOp::Copy => ViewportCommand::RequestCopy,
                ClipboardOp::Paste => ViewportCommand::RequestPaste,
            });
        }
        ctx.accesskit_node_builder(response.id, |node| {
            node.set_label(format!("Text editor: {title}"));
        });
        if response.changed() {
            self.ws.text_edited(tab_id);
        }
        if let Some(range) = output.cursor_range {
            let (a, b) = (range.primary.index, range.secondary.index);
            self.ws.selection = (a.min(b).into(), a.max(b).into());
        }

        // Non-focus-stealing quick-start hint card on a single pristine tab
        if is_pristine
            && self.ws.tabs.len() == 1
            && self.ws.current_prompt().is_none()
            && !self.palette_open
            && outer_rect.width() >= 480.0
            && outer_rect.height() >= 260.0
        {
            self.paint_empty_hint(ui.painter(), outer_rect, p);
        }
    }

    fn paint_empty_hint(&self, painter: &egui::Painter, outer: Rect, p: &palette::Palette) {
        let card_w = 310.0_f32.min(outer.width() - 48.0);
        let card_h = 104.0;
        let card = Rect::from_min_size(
            Pos2::new(
                outer.right() - card_w - 20.0,
                outer.bottom() - card_h - 18.0,
            ),
            Vec2::new(card_w, card_h),
        );
        painter.rect(
            card,
            CornerRadius::same(7),
            p.elevated,
            Stroke::new(1.0, p.border),
            StrokeKind::Inside,
        );
        painter.rect_filled(
            Rect::from_min_max(
                Pos2::new(card.left(), card.top() + 8.0),
                Pos2::new(card.left() + 3.0, card.bottom() - 8.0),
            ),
            1.5,
            p.accent,
        );
        let rows = [
            ("Start typing, drop a file, or use:", p.text, true),
            (
                &format!("{}  Open file", keys::label(keys::OPEN)),
                p.weak_text,
                false,
            ),
            (
                &format!("{}  Command palette", keys::label(keys::COMMAND_PALETTE)),
                p.weak_text,
                false,
            ),
            (
                &format!(
                    "{}  Toggle workspace sidebar",
                    keys::label(keys::TOGGLE_SIDEBAR)
                ),
                p.weak_text,
                false,
            ),
        ];
        for (i, (line, color, header)) in rows.iter().enumerate() {
            let font = if *header {
                FontId::proportional(12.5)
            } else {
                FontId::monospace(11.5)
            };
            painter.text(
                Pos2::new(card.left() + 14.0, card.top() + 12.0 + i as f32 * 21.0),
                Align2::LEFT_TOP,
                line,
                font,
                *color,
            );
        }
    }

    // ----- bottom telemetry status bar -----------------------------------

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let Some(tab) = self.ws.active_tab() else {
            return;
        };
        let p = palette::for_dark(ui.visuals().dark_mode);
        let width = ui.available_width();
        let (line, col) = search::line_col(&tab.text, self.ws.selection.1);
        let sel_chars = self.ws.selection.1.saturating_sub(self.ws.selection.0);
        let lines = search::line_count(&tab.text);
        let words = search::word_count(&tab.text);
        let chars = tab.text.chars().count();
        let dirty = tab.is_dirty();
        let has_issue = tab.external != ExternalState::InSync
            || tab.invalid_sequences > 0
            || tab.contains_nul
            || tab.read_only;
        let (tab_id, eol, enc) = (tab.id, tab.eol, tab.encoding);
        let status = self.ws.status.clone();
        let journal_active = self.ws.has_recovery_journal();
        let mut open_goto = false;

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;

            ui.menu_button(RichText::new(enc.label()).size(12.0), |ui| {
                ui.label(RichText::new("Save with encoding").small().weak());
                for candidate in TextEncoding::ALL {
                    if ui.radio(candidate == enc, candidate.label()).clicked() {
                        ui.close();
                        self.ws.set_encoding(tab_id, candidate);
                    }
                }
            })
            .response
            .on_hover_text(
                "Encoding used when saving. To decode differently, use File > Reopen with encoding.",
            );

            ui.separator();

            ui.menu_button(RichText::new(eol.short()).size(12.0), |ui| {
                ui.label(RichText::new("Line endings").small().weak());
                for candidate in LineEnding::ALL {
                    if ui.radio(candidate == eol, candidate.label()).clicked() {
                        ui.close();
                        self.ws.set_eol(tab_id, candidate);
                    }
                }
            })
            .response
            .on_hover_text(format!("Line endings: {}", eol.label()));

            if width > 560.0 {
                ui.separator();
                ui.menu_button(
                    RichText::new(format!("{}%", self.ws.settings.zoom_percent)).size(12.0),
                    |ui| {
                        for preset in [75_u32, 90, 100, 110, 125, 150, 200] {
                            if ui
                                .radio(
                                    self.ws.settings.zoom_percent == preset,
                                    format!("{preset}%"),
                                )
                                .clicked()
                            {
                                ui.close();
                                self.ws.settings.zoom_percent = preset;
                            }
                        }
                    },
                )
                .response
                .on_hover_text(format!(
                    "Zoom ({} / {} / {})",
                    keys::label(keys::ZOOM_IN),
                    keys::label(keys::ZOOM_OUT),
                    keys::label(keys::ZOOM_RESET)
                ));
            }

            if width > 740.0 {
                ui.separator();
                let count_label = if sel_chars > 0 {
                    format!("{sel_chars} selected · {chars} chars")
                } else {
                    format!("{lines} lines · {words} words")
                };
                ui.label(RichText::new(count_label).size(12.0).color(p.weak_text));
            }

            ui.separator();
            if ui
                .add(
                    egui::Button::new(RichText::new(format!("Ln {line}, Col {col}")).size(12.0))
                        .frame_when_inactive(false),
                )
                .on_hover_text(format!("Go to line ({})", keys::label(keys::GO_TO_LINE)))
                .clicked()
            {
                open_goto = true;
            }

            ui.separator();
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let dot_color = if has_issue {
                    p.warn_icon
                } else if dirty {
                    p.accent
                } else {
                    p.ok_dot
                };
                let (dot_rect, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), Sense::hover());
                ui.painter()
                    .circle_filled(dot_rect.center(), 3.4, dot_color);

                let headline = if status.is_empty() {
                    if dirty {
                        "Modified · unsaved changes"
                    } else if journal_active {
                        "Ready · crash recovery active"
                    } else {
                        "Ready"
                    }
                } else {
                    &status
                };
                ui.add(egui::Label::new(RichText::new(headline).size(12.0).color(p.weak_text)).truncate());
            });
        });

        if open_goto {
            self.run_command(StudioCommand::GoToLine);
        }
    }

    // ----- command palette -----------------------------------------------

    fn palette_items(&self) -> Vec<PaletteItem> {
        use keys::label;
        vec![
            PaletteItem {
                command: StudioCommand::NewTab,
                label: "New tab",
                category: "File",
                shortcut: label(keys::NEW_TAB),
            },
            PaletteItem {
                command: StudioCommand::OpenFile,
                label: "Open file…",
                category: "File",
                shortcut: label(keys::OPEN),
            },
            PaletteItem {
                command: StudioCommand::OpenFolder,
                label: "Open folder workspace (notes & wikilinks)…",
                category: "File",
                shortcut: label(keys::OPEN_FOLDER),
            },
            PaletteItem {
                command: StudioCommand::ToggleMarkdownPreview,
                label: "Toggle Markdown split preview",
                category: "View",
                shortcut: label(keys::TOGGLE_PREVIEW),
            },
            PaletteItem {
                command: StudioCommand::Save,
                label: "Save active document",
                category: "File",
                shortcut: label(keys::SAVE),
            },
            PaletteItem {
                command: StudioCommand::SaveAs,
                label: "Save document as…",
                category: "File",
                shortcut: label(keys::SAVE_AS),
            },
            PaletteItem {
                command: StudioCommand::SaveAll,
                label: "Save all modified tabs",
                category: "File",
                shortcut: String::new(),
            },
            PaletteItem {
                command: StudioCommand::CloseTab,
                label: "Close active tab",
                category: "File",
                shortcut: label(keys::CLOSE_TAB),
            },
            PaletteItem {
                command: StudioCommand::ReloadFromDisk,
                label: "Reload active file from disk",
                category: "File",
                shortcut: String::new(),
            },
            PaletteItem {
                command: StudioCommand::Find,
                label: "Find in document",
                category: "Edit",
                shortcut: label(keys::FIND),
            },
            PaletteItem {
                command: StudioCommand::Replace,
                label: "Find and replace",
                category: "Edit",
                shortcut: label(keys::REPLACE),
            },
            PaletteItem {
                command: StudioCommand::GoToLine,
                label: "Go to line…",
                category: "Edit",
                shortcut: label(keys::GO_TO_LINE),
            },
            PaletteItem {
                command: StudioCommand::ToggleSidebar,
                label: "Toggle workspace sidebar",
                category: "View",
                shortcut: label(keys::TOGGLE_SIDEBAR),
            },
            PaletteItem {
                command: StudioCommand::ToggleLineNumbers,
                label: "Toggle line-number gutter",
                category: "View",
                shortcut: label(keys::TOGGLE_LINE_NUMBERS),
            },
            PaletteItem {
                command: StudioCommand::ToggleWordWrap,
                label: "Toggle word wrap",
                category: "Format",
                shortcut: label(keys::TOGGLE_WRAP),
            },
            PaletteItem {
                command: StudioCommand::ToggleStatusBar,
                label: "Toggle status bar",
                category: "View",
                shortcut: String::new(),
            },
            PaletteItem {
                command: StudioCommand::ZoomIn,
                label: "Zoom in text",
                category: "View",
                shortcut: label(keys::ZOOM_IN),
            },
            PaletteItem {
                command: StudioCommand::ZoomOut,
                label: "Zoom out text",
                category: "View",
                shortcut: label(keys::ZOOM_OUT),
            },
            PaletteItem {
                command: StudioCommand::ZoomReset,
                label: "Reset zoom to 100%",
                category: "View",
                shortcut: label(keys::ZOOM_RESET),
            },
            PaletteItem {
                command: StudioCommand::ThemeDark,
                label: "Theme: Strike Dark Studio",
                category: "Theme",
                shortcut: String::new(),
            },
            PaletteItem {
                command: StudioCommand::ThemeLight,
                label: "Theme: Light",
                category: "Theme",
                shortcut: String::new(),
            },
            PaletteItem {
                command: StudioCommand::ThemeSystem,
                label: "Theme: Follow OS system setting",
                category: "Theme",
                shortcut: String::new(),
            },
            PaletteItem {
                command: StudioCommand::SetEol(LineEnding::CrLf),
                label: "Line endings: Windows (CRLF)",
                category: "Format",
                shortcut: String::new(),
            },
            PaletteItem {
                command: StudioCommand::SetEol(LineEnding::Lf),
                label: "Line endings: Unix (LF)",
                category: "Format",
                shortcut: String::new(),
            },
            PaletteItem {
                command: StudioCommand::SetEncoding(TextEncoding::Utf8),
                label: "Encoding: Save as UTF-8",
                category: "Format",
                shortcut: String::new(),
            },
            PaletteItem {
                command: StudioCommand::SetEncoding(TextEncoding::Utf8Bom),
                label: "Encoding: Save as UTF-8 with BOM",
                category: "Format",
                shortcut: String::new(),
            },
            PaletteItem {
                command: StudioCommand::SetEncoding(TextEncoding::Utf16Le),
                label: "Encoding: Save as UTF-16 LE",
                category: "Format",
                shortcut: String::new(),
            },
            PaletteItem {
                command: StudioCommand::SetEncoding(TextEncoding::Windows1252),
                label: "Encoding: Save as Windows-1252",
                category: "Format",
                shortcut: String::new(),
            },
            PaletteItem {
                command: StudioCommand::ImportLegacyNotebook,
                label: "Import NoteStrike 0.1 notebook…",
                category: "File",
                shortcut: String::new(),
            },
            PaletteItem {
                command: StudioCommand::ClearRecentFiles,
                label: "Clear recent files list",
                category: "File",
                shortcut: String::new(),
            },
            PaletteItem {
                command: StudioCommand::KeyboardShortcuts,
                label: "Show keyboard shortcuts",
                category: "Help",
                shortcut: String::new(),
            },
            PaletteItem {
                command: StudioCommand::About,
                label: "About NoteStrike",
                category: "Help",
                shortcut: String::new(),
            },
        ]
    }

    fn command_palette(&mut self, ctx: &egui::Context) {
        if !self.palette_open || self.ws.current_prompt().is_some() {
            return;
        }
        let p = palette::for_dark(ctx.global_style().visuals.dark_mode);
        let items = self.palette_items();
        let needle = self.palette_query.trim().to_ascii_lowercase();
        let filtered: Vec<&PaletteItem> = items
            .iter()
            .filter(|item| {
                needle.is_empty()
                    || item.label.to_ascii_lowercase().contains(&needle)
                    || item.category.to_ascii_lowercase().contains(&needle)
            })
            .collect();

        if filtered.is_empty() {
            self.palette_selected = 0;
        } else if self.palette_selected >= filtered.len() {
            self.palette_selected = filtered.len() - 1;
        }

        let mut chosen: Option<StudioCommand> = None;
        let mut dismiss = false;

        let modal = egui::Modal::new(Id::new("notestrike-command-palette")).show(ctx, |ui| {
            ui.set_width(500.0_f32.min(ctx.content_rect().width() - 32.0));
            ui.horizontal(|ui| {
                ui.label(RichText::new("Command palette").strong().color(p.text));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new("Esc to close").size(11.5).color(p.weak_text));
                });
            });
            ui.add_space(4.0);
            let input = ui.add(
                egui::TextEdit::singleline(&mut self.palette_query)
                    .desired_width(f32::INFINITY)
                    .hint_text("Type a command (save, encoding, wrap, sidebar, theme)…"),
            );
            if self.palette_focus_input {
                input.request_focus();
                self.palette_focus_input = false;
            }
            if input.changed() {
                self.palette_selected = 0;
            }

            if ui.input(|i| i.key_pressed(Key::ArrowDown)) && !filtered.is_empty() {
                self.palette_selected = (self.palette_selected + 1) % filtered.len();
            }
            if ui.input(|i| i.key_pressed(Key::ArrowUp)) && !filtered.is_empty() {
                self.palette_selected =
                    (self.palette_selected + filtered.len() - 1) % filtered.len();
            }
            if ui.input(|i| i.key_pressed(Key::Enter))
                && let Some(item) = filtered.get(self.palette_selected)
            {
                chosen = Some(item.command);
            }

            ui.add_space(6.0);
            egui::ScrollArea::vertical()
                .max_height(280.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    if filtered.is_empty() {
                        ui.label(
                            RichText::new(
                                "No matching commands. Clear the filter to view all actions.",
                            )
                            .color(p.weak_text),
                        );
                    }
                    for (idx, item) in filtered.iter().enumerate() {
                        let active = idx == self.palette_selected;
                        let fill = if active {
                            p.accent_soft
                        } else {
                            Color32::TRANSPARENT
                        };
                        let stroke = if active {
                            Stroke::new(1.0, p.accent)
                        } else {
                            Stroke::NONE
                        };
                        let row = egui::Frame::NONE
                            .fill(fill)
                            .stroke(stroke)
                            .corner_radius(CornerRadius::same(5))
                            .inner_margin(Margin::symmetric(8, 5))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(item.category)
                                            .size(11.0)
                                            .color(p.accent_text),
                                    );
                                    ui.label(RichText::new(item.label).size(13.0).color(p.text));
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if !item.shortcut.is_empty() {
                                            ui.label(
                                                RichText::new(&item.shortcut)
                                                    .monospace()
                                                    .size(11.0)
                                                    .color(p.weak_text),
                                            );
                                        }
                                    });
                                });
                            });
                        let click = row.response.interact(Sense::click());
                        if click.hovered() {
                            self.palette_selected = idx;
                        }
                        if click.clicked() {
                            chosen = Some(item.command);
                        }
                    }
                });
        });

        if modal.should_close() {
            dismiss = true;
        }
        if let Some(cmd) = chosen {
            self.palette_open = false;
            self.run_command(cmd);
        } else if dismiss {
            self.palette_open = false;
            self.focus_editor = true;
        }
    }

    // ----- modal prompts -------------------------------------------------

    fn prompts(&mut self, ctx: &egui::Context) {
        let Some(prompt) = self.ws.current_prompt().cloned() else {
            self.prompt_signature = None;
            return;
        };
        let p = palette::for_dark(ctx.global_style().visuals.dark_mode);
        let signature = (self.ws.prompts.len(), std::mem::discriminant(&prompt));
        let first_frame = self.prompt_signature != Some(signature);
        self.prompt_signature = Some(signature);
        let title_of = |ws: &Workspace, id: u64| ws.tab(id).map(|t| t.title()).unwrap_or_default();
        let mut answer: Option<Answer> = None;

        let modal = egui::Modal::new(Id::new("notestrike-prompt")).show(ctx, |ui| {
            ui.set_max_width(470.0);
            let buttons: Vec<(&str, Answer)>;
            match &prompt {
                Prompt::UnsavedTab { tab } => {
                    ui.heading("Unsaved changes");
                    ui.add_space(4.0);
                    ui.label(format!(
                        "Save changes to \"{}\" before closing?",
                        title_of(&self.ws, *tab)
                    ));
                    buttons = vec![
                        ("Save", Answer::Save),
                        ("Don't save", Answer::DontSave),
                        ("Cancel", Answer::Cancel),
                    ];
                }
                Prompt::UnsavedOnQuit { tabs } => {
                    ui.heading("Unsaved changes");
                    ui.add_space(4.0);
                    ui.label(format!("{} document(s) have unsaved changes:", tabs.len()));
                    for id in tabs {
                        ui.label(format!("  •  {}", title_of(&self.ws, *id)));
                    }
                    buttons = vec![
                        ("Save all", Answer::SaveAll),
                        ("Don't save", Answer::DiscardAll),
                        ("Cancel", Answer::Cancel),
                    ];
                }
                Prompt::ChangedOnDisk { save } => {
                    ui.heading("File changed on disk");
                    ui.add_space(4.0);
                    ui.label(format!(
                        "{} was changed or removed by another program after you opened it. Overwrite it with your version, save your version under a new name, or cancel.",
                        title_of(&self.ws, save.tab)
                    ));
                    buttons = vec![
                        ("Overwrite", Answer::Overwrite),
                        ("Save as…", Answer::SaveAs),
                        ("Cancel", Answer::Cancel),
                    ];
                }
                Prompt::LossySave { save } => {
                    let tab = self.ws.tab(save.tab);
                    ui.heading("Undecodable bytes");
                    ui.add_space(4.0);
                    ui.label(format!(
                        "{} contains {} byte sequence(s) that could not be decoded as {}. They are shown as \u{FFFD}, and saving writes \u{FFFD} in their place permanently.\n\nTo keep the original bytes, cancel and use File > Reopen with encoding.",
                        title_of(&self.ws, save.tab),
                        tab.map_or(0, |t| t.invalid_sequences),
                        tab.map_or("UTF-8", |t| t.encoding.label())
                    ));
                    buttons = vec![
                        ("Save anyway", Answer::SaveAnyway),
                        ("Save as…", Answer::SaveAs),
                        ("Cancel", Answer::Cancel),
                    ];
                }
                Prompt::Unrepresentable { details, .. } => {
                    ui.heading("Characters cannot be saved");
                    ui.add_space(4.0);
                    ui.label(format!("{details}. Nothing was written."));
                    buttons = vec![
                        ("Save as UTF-8", Answer::UseUtf8),
                        ("Cancel", Answer::Cancel),
                    ];
                }
                Prompt::ReadOnly { save } => {
                    ui.heading("Read-only file");
                    ui.add_space(4.0);
                    ui.label(format!(
                        "{} is read-only. Save your changes under a new name?",
                        title_of(&self.ws, save.tab)
                    ));
                    buttons = vec![("Save as…", Answer::SaveAs), ("Cancel", Answer::Cancel)];
                }
                Prompt::LargeFile { path, size } => {
                    ui.heading("Large file");
                    ui.add_space(4.0);
                    ui.label(format!(
                        "{} is {}. NoteStrike keeps the whole file in memory, so editing may be slow.",
                        path.display(),
                        human_size(*size)
                    ));
                    buttons = vec![
                        ("Open anyway", Answer::OpenAnyway),
                        ("Cancel", Answer::Cancel),
                    ];
                }
                Prompt::ConfirmReload { tab, encoding } => {
                    ui.heading("Discard unsaved changes?");
                    ui.add_space(4.0);
                    ui.label(format!(
                        "Reloading {}{} discards your unsaved changes.",
                        title_of(&self.ws, *tab),
                        encoding
                            .map(|e| format!(" as {}", e.label()))
                            .unwrap_or_default()
                    ));
                    buttons = vec![("Reload", Answer::Reload), ("Cancel", Answer::Cancel)];
                }
                Prompt::Recovery { orphans } => {
                    ui.heading("Recover unsaved work");
                    ui.add_space(4.0);
                    ui.label(
                        "NoteStrike did not close normally last time. These documents can be recovered:",
                    );
                    egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                        for orphan in orphans {
                            let e = &orphan.entry;
                            let kind = if e.text.is_some() {
                                "unsaved changes"
                            } else {
                                "reopen"
                            };
                            let location = e
                                .path
                                .as_ref()
                                .map(|path| path.display().to_string())
                                .unwrap_or_else(|| "not saved yet".into());
                            ui.add(egui::Label::new(format!("  •  {} ({kind})", e.title)));
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("      {location}")).small().weak(),
                                )
                                .truncate(),
                            )
                            .on_hover_text(&location);
                        }
                    });
                    buttons = vec![
                        ("Restore", Answer::Restore),
                        ("Discard…", Answer::Discard),
                        ("Later", Answer::Later),
                    ];
                }
                Prompt::ConfirmDiscardRecovery { orphans } => {
                    ui.heading("Discard recovered text?");
                    ui.add_space(4.0);
                    ui.label(format!(
                        "This permanently deletes NoteStrike's {} recovery cop{}. Your own files are not touched.",
                        orphans.len(),
                        if orphans.len() == 1 { "y" } else { "ies" }
                    ));
                    buttons = vec![("Discard", Answer::Discard), ("Back", Answer::Cancel)];
                }
                Prompt::GoToLine => {
                    ui.heading("Go to line");
                    ui.add_space(4.0);
                    let total = self.ws.active_tab().map_or(1, |t| search::line_count(&t.text));
                    let label = ui.label(format!("Line number (1–{total}):"));
                    let field = ui
                        .add(
                            egui::TextEdit::singleline(&mut self.goto_input).desired_width(180.0),
                        )
                        .labelled_by(label.id);
                    if first_frame {
                        field.request_focus();
                    }
                    if self.ws.status.starts_with("The line number") {
                        ui.label(RichText::new(&self.ws.status).color(ui.visuals().warn_fg_color));
                    }
                    let parsed = self.goto_input.trim().parse::<usize>();
                    if field.lost_focus()
                        && ui.input(|i| i.key_pressed(Key::Enter))
                        && let Ok(n) = parsed
                    {
                        answer = Some(Answer::GoTo(n));
                    }
                    buttons = vec![
                        ("Go to", Answer::GoTo(parsed.unwrap_or(0))),
                        ("Cancel", Answer::Cancel),
                    ];
                }
                Prompt::Message { title, body } => {
                    ui.heading(title);
                    ui.add_space(4.0);
                    egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                        ui.label(body);
                    });
                    buttons = vec![("OK", Answer::Ok)];
                }
                Prompt::About => {
                    ui.vertical_centered(|ui| {
                        if let Some(logo) = &self.logo {
                            ui.add(
                                egui::Image::new(logo)
                                    .fit_to_exact_size(egui::vec2(88.0, 88.0))
                                    .alt_text("NoteStrike geometric folded-note mark"),
                            );
                        }
                        ui.add_space(4.0);
                        ui.heading(format!("{APP_NAME} {}", env!("CARGO_PKG_VERSION")));
                        ui.label("Fast, byte-honest plain-text editor with atomic saves and crash recovery.");
                        ui.add_space(10.0);
                        ui.label(RichText::new("Part of the PWDS Strike suite by").weak());
                        if let Some(logo) = &self.pwds_logo {
                            // Light backing pill keeps the dark-ink PWDS mark crisp on dark studio surfaces.
                            egui::Frame::NONE
                                .fill(Color32::from_rgb(0xF8, 0xFA, 0xFC))
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::symmetric(10, 6))
                                .show(ui, |ui| {
                                    ui.add(
                                        egui::Image::new(logo)
                                            .fit_to_exact_size(egui::vec2(120.0, 52.0))
                                            .alt_text("ProWebDevSolutions logo"),
                                    );
                                });
                        }
                        ui.add_space(4.0);
                        ui.hyperlink_to("ProWebDevSolutions", "https://prowebdevsolutions.com");
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new("Built with Rust, egui/eframe, and rfd (MIT / Apache-2.0).")
                                .small()
                                .weak(),
                        );
                    });
                    buttons = vec![("OK", Answer::Ok)];
                }
            }

            ui.add_space(14.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                for (index, (label, value)) in buttons.iter().enumerate().rev() {
                    let button = if index == 0 {
                        egui::Button::new(RichText::new(*label).strong().color(p.text))
                            .fill(p.accent_soft)
                            .stroke(Stroke::new(1.2, p.accent))
                    } else {
                        egui::Button::new(*label)
                    };
                    let response = ui.add(button.min_size(egui::vec2(92.0, 30.0)));
                    if index == 0 && first_frame && !matches!(prompt, Prompt::GoToLine) {
                        response.request_focus();
                    }
                    if response.clicked() {
                        answer = Some(*value);
                    }
                }
            });
        });

        if answer.is_none() && modal.should_close() {
            answer = Some(match prompt {
                Prompt::Message { .. } | Prompt::About => Answer::Ok,
                Prompt::Recovery { .. } => Answer::Later,
                _ => Answer::Cancel,
            });
        }
        if let Some(answer) = answer {
            if matches!(answer, Answer::GoTo(_)) {
                self.scroll_to_selection = true;
            }
            self.ws.answer(answer, self.dialogs.as_mut());
            self.focus_editor = self.ws.current_prompt().is_none();
        }
    }

    // ----- capture -------------------------------------------------------

    fn capture_after_frame(&mut self, ctx: &egui::Context) {
        let Some(capture) = self.capture.as_mut() else {
            return;
        };
        if capture.started.elapsed() > Duration::from_secs(15) {
            self.finish_capture(ctx, Err("Timed out waiting for a native screenshot".into()));
            return;
        }
        if capture.requested {
            let image = ctx.input(|input| {
                input.events.iter().find_map(|event| match event {
                    egui::Event::Screenshot { image, .. } => Some(Arc::clone(image)),
                    _ => None,
                })
            });
            if let Some(image) = image {
                let path = capture.path.clone();
                let result = write_capture_png(&path, &image);
                self.finish_capture(ctx, result);
            } else {
                ctx.request_repaint();
            }
            return;
        }
        if capture.settle_frames < 4 {
            capture.settle_frames += 1;
        } else {
            ctx.send_viewport_cmd(ViewportCommand::Screenshot(egui::UserData::default()));
            capture.requested = true;
        }
        ctx.request_repaint();
    }

    fn finish_capture(&mut self, ctx: &egui::Context, result: Result<(), String>) {
        if let Some(capture) = self.capture.take() {
            *capture.outcome.lock().unwrap() = Some(result);
            self.ws.shutdown();
            self.closing = true;
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    fn window_title(&self) -> String {
        match self.ws.active_tab() {
            Some(tab) => format!(
                "{}{} - {APP_NAME}",
                if tab.is_dirty() { "*" } else { "" },
                tab.title()
            ),
            None => APP_NAME.into(),
        }
    }
}

fn inspector_row(
    ui: &mut egui::Ui,
    p: &palette::Palette,
    label: &str,
    value: &str,
    value_color: Color32,
) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(11.5).color(p.weak_text));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add(egui::Label::new(RichText::new(value).size(11.5).color(value_color)).truncate());
        });
    });
}

fn render_spans(
    ui: &mut egui::Ui,
    p: &palette::Palette,
    spans: &[InlineSpan],
    size: f32,
    bold_base: bool,
    follow_wiki: &mut Option<String>,
) {
    for span in spans {
        match span {
            InlineSpan::Text(t) => {
                let rt = RichText::new(t).size(size).color(p.text);
                ui.label(if bold_base { rt.strong() } else { rt });
            }
            InlineSpan::Bold(t) => {
                ui.label(RichText::new(t).size(size).strong().color(p.text));
            }
            InlineSpan::Italic(t) => {
                ui.label(RichText::new(t).size(size).italics().color(p.text));
            }
            InlineSpan::Code(c) => {
                ui.label(
                    RichText::new(c)
                        .monospace()
                        .size((size - 1.0).max(11.0))
                        .background_color(p.control)
                        .color(p.accent_text),
                );
            }
            InlineSpan::Link { label, url } => {
                ui.hyperlink_to(RichText::new(label).size(size), url);
            }
            InlineSpan::WikiLink(target) => {
                let display = target.split('|').next_back().unwrap_or(target).trim();
                let btn = egui::Button::new(
                    RichText::new(format!("[[{display}]]"))
                        .size((size - 0.5).max(11.5))
                        .color(p.accent_text),
                )
                .fill(p.accent_soft)
                .stroke(Stroke::new(1.0, p.accent));
                if ui
                    .add(btn)
                    .on_hover_text(format!("Open or draft note \"{target}\""))
                    .clicked()
                {
                    *follow_wiki = Some(target.clone());
                }
            }
        }
    }
}

impl eframe::App for NoteStrikeApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.setup(&ctx);
        self.apply_theme(&ctx);

        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if !dropped.is_empty() {
            self.ws.open_paths(&dropped);
        }

        if ctx.input(|i| i.viewport().close_requested()) && !self.closing {
            self.ws.request_quit();
            if !self.ws.quit_approved() {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            }
        }

        self.handle_shortcuts(&ctx);

        let p = palette::for_dark(ui.visuals().dark_mode);
        let can_show_sidebar = ui.max_rect().width() >= SIDEBAR_MIN_VIEWPORT_WIDTH;

        // 1. Top Studio Header & Menu Bar
        egui::Panel::top("notestrike-header")
            .frame(
                egui::Frame::NONE
                    .fill(p.panel)
                    .inner_margin(Margin::symmetric(10, 5)),
            )
            .show(ui, |ui| self.studio_header(ui, can_show_sidebar));

        // 2. Bottom Telemetry Status Bar
        if self.ws.settings.status_bar {
            egui::Panel::bottom("notestrike-status")
                .frame(
                    egui::Frame::NONE
                        .fill(p.panel)
                        .inner_margin(Margin::symmetric(10, 4)),
                )
                .show(ui, |ui| self.status_bar(ui));
        }

        // 3. Resizable, Collapsible Left Workspace Sidebar (auto-hidden on compact windows)
        if can_show_sidebar {
            egui::Panel::left("notestrike-sidebar")
                .resizable(true)
                .default_size(238.0)
                .size_range(184.0..=380.0)
                .frame(
                    egui::Frame::NONE
                        .fill(p.panel)
                        .inner_margin(Margin::symmetric(10, 10)),
                )
                .show_collapsible(ui, &mut self.ws.settings.sidebar_open, |ui| {
                    self.workspace_sidebar(ui);
                });
        }

        // 4. Document Tab Deck
        egui::Panel::top("notestrike-tabs")
            .frame(egui::Frame::NONE.fill(p.panel).inner_margin(Margin {
                left: 8,
                right: 8,
                top: 4,
                bottom: 0,
            }))
            .show(ui, |ui| self.tab_strip(ui));

        // 5. Find & Replace Bar
        if self.ws.find.visible {
            egui::Panel::top("notestrike-find")
                .frame(
                    egui::Frame::NONE
                        .fill(p.elevated)
                        .stroke(Stroke::new(1.0, p.border))
                        .inner_margin(Margin::symmetric(12, 7)),
                )
                .show(ui, |ui| self.find_bar(ui));
        }

        // 6. Structured Diagnostic Notices
        let has_notice = self.ws.active_tab().is_some_and(|t| {
            t.external != ExternalState::InSync
                || t.invalid_sequences > 0
                || t.contains_nul
                || t.read_only
                || t.mixed_eol.is_some()
        });
        if has_notice {
            egui::Panel::top("notestrike-notices")
                .frame(
                    egui::Frame::NONE
                        .fill(p.notice_bg)
                        .stroke(Stroke::new(1.0, p.notice_border))
                        .inner_margin(Margin::symmetric(12, 7)),
                )
                .show(ui, |ui| self.notices(ui));
        }

        // 7. Resizable Right Markdown Split Preview (when enabled)
        let can_show_preview = ui.max_rect().width() >= 640.0;
        if can_show_preview && self.ws.settings.markdown_preview {
            egui::Panel::right("notestrike-preview")
                .resizable(true)
                .default_size(340.0)
                .size_range(220.0..=620.0)
                .frame(
                    egui::Frame::NONE
                        .fill(p.panel)
                        .inner_margin(Margin::symmetric(12, 10)),
                )
                .show(ui, |ui| self.markdown_preview_panel(ui));
        }

        // 8. Central Monospace Editor + Synchronized Line-Number Gutter
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(p.canvas))
            .show(ui, |ui| self.editor(ui));

        self.command_palette(&ctx);
        self.prompts(&ctx);

        ctx.send_viewport_cmd(ViewportCommand::Title(self.window_title()));
        self.ws.tick(Instant::now());
        self.persist_settings();
        ctx.request_repaint_after(Duration::from_millis(500));

        if self.ws.quit_approved() && !self.closing {
            self.closing = true;
            if self.capture.is_none()
                && let Some(ref settings_file) = self.settings_path
            {
                self.ws
                    .save_clean_session(&settings_file.with_file_name("session.json"));
            }
            self.ws.shutdown();
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        self.capture_after_frame(&ctx);
    }
}

#[cfg(any(test, all(unix, not(target_os = "macos"))))]
mod desktop_theme {
    use eframe::egui::Theme;

    #[cfg(all(unix, not(target_os = "macos")))]
    pub fn detect() -> Option<Theme> {
        if let Some(name) = std::env::var_os("GTK_THEME") {
            return Some(from_gtk_theme_name(&name.to_string_lossy()));
        }
        let gsettings = |key: &str| {
            std::process::Command::new("gsettings")
                .args(["get", "org.gnome.desktop.interface", key])
                .stderr(std::process::Stdio::null())
                .output()
                .ok()
                .filter(|out| out.status.success())
                .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
        };
        if let Some(theme) = gsettings("color-scheme").and_then(|v| from_color_scheme(&v)) {
            return Some(theme);
        }
        gsettings("gtk-theme").map(|v| from_gtk_theme_name(&v))
    }

    pub fn from_color_scheme(value: &str) -> Option<Theme> {
        match value.trim().trim_matches('\'') {
            "prefer-dark" => Some(Theme::Dark),
            "prefer-light" => Some(Theme::Light),
            _ => None,
        }
    }

    pub fn from_gtk_theme_name(name: &str) -> Theme {
        if name.to_ascii_lowercase().contains("dark") {
            Theme::Dark
        } else {
            Theme::Light
        }
    }
}

const FIND_PREVIOUS_ICON: &str = "⏶";
const FIND_NEXT_ICON: &str = "⏷";

const SYSTEM_THEME_LABEL: &str = if cfg!(windows) {
    "System (follow Windows)"
} else if cfg!(target_os = "macos") {
    "System (follow macOS)"
} else {
    "System (follow desktop)"
};

type FontCandidates = [(&'static str, &'static [&'static str], egui::FontFamily); 2];

#[cfg(windows)]
const SYSTEM_FONTS: FontCandidates = [
    (
        "system-ui",
        &["C:\\Windows\\Fonts\\segoeui.ttf"],
        egui::FontFamily::Proportional,
    ),
    (
        "system-mono",
        &[
            "C:\\Windows\\Fonts\\CascadiaMono.ttf",
            "C:\\Windows\\Fonts\\consola.ttf",
        ],
        egui::FontFamily::Monospace,
    ),
];

#[cfg(all(unix, not(target_os = "macos")))]
const SYSTEM_FONTS: FontCandidates = [
    (
        "system-ui",
        &[
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
        ],
        egui::FontFamily::Proportional,
    ),
    (
        "system-mono",
        &[
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
            "/usr/share/fonts/dejavu-sans-mono-fonts/DejaVuSansMono.ttf",
            "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
        ],
        egui::FontFamily::Monospace,
    ),
];

#[cfg(not(any(windows, all(unix, not(target_os = "macos")))))]
const SYSTEM_FONTS: FontCandidates = [
    ("system-ui", &[], egui::FontFamily::Proportional),
    ("system-mono", &[], egui::FontFamily::Monospace),
];

fn install_system_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let mut changed = false;
    for (name, paths, family) in SYSTEM_FONTS {
        if let Some(bytes) = paths.iter().find_map(|p| std::fs::read(p).ok()) {
            fonts
                .font_data
                .insert(name.into(), Arc::new(egui::FontData::from_owned(bytes)));
            fonts
                .families
                .entry(family)
                .or_default()
                .insert(0, name.into());
            changed = true;
        }
    }
    if fonts.font_data.contains_key("system-ui") {
        fonts
            .families
            .entry(egui::FontFamily::Monospace)
            .or_default()
            .push("system-ui".into());
    }
    if changed {
        ctx.set_fonts(fonts);
    }
}

fn load_texture(ctx: &egui::Context, name: &str, png: &[u8]) -> Option<egui::TextureHandle> {
    let image = image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .ok()?
        .to_rgba8();
    let size = [image.width() as usize, image.height() as usize];
    let color = egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw());
    Some(ctx.load_texture(name, color, egui::TextureOptions::LINEAR))
}

pub fn window_icon() -> Option<egui::IconData> {
    let image = image::load_from_memory_with_format(LOGO_PNG, image::ImageFormat::Png).ok()?;
    let image = image
        .resize(256, 256, image::imageops::FilterType::Triangle)
        .to_rgba8();
    Some(egui::IconData {
        width: image.width(),
        height: image.height(),
        rgba: image.into_raw(),
    })
}

fn write_capture_png(path: &Path, screenshot: &egui::ColorImage) -> Result<(), String> {
    let [width, height] = screenshot.size;
    let mut pixels = Vec::with_capacity(width * height * 4);
    for color in &screenshot.pixels {
        let [r, g, b, _] = color.to_array();
        pixels.extend_from_slice(&[r, g, b, 255]);
    }
    let image = image::RgbaImage::from_raw(width as u32, height as u32, pixels)
        .ok_or("Could not construct screenshot image")?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| format!("Create screenshot {}: {error}", path.display()))?;
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut file, image::ImageFormat::Png)
        .map_err(|error| format!("Encode screenshot: {error}"))?;
    file.sync_all()
        .map_err(|error| format!("Sync screenshot: {error}"))
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;
    use crate::encoding::Unrepresentable;
    use crate::workspace::PendingSave;
    use eframe::egui::Modifiers;

    #[derive(Default)]
    struct Scripted {
        save: VecDeque<Option<PathBuf>>,
    }

    impl FileDialogs for Scripted {
        fn open_files(&mut self) -> Option<Vec<PathBuf>> {
            None
        }
        fn save_file(&mut self, _: &str, _: Option<&Path>) -> Option<PathBuf> {
            self.save.pop_front().flatten()
        }
        fn pick_folder(&mut self, _: &str) -> Option<PathBuf> {
            None
        }
    }

    fn frame(
        app: &mut NoteStrikeApp,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        close: bool,
    ) -> egui::FullOutput {
        let mut input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1040.0, 680.0))),
            events,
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
        let mut eframe_frame = eframe::Frame::_new_kittest();
        let mut output = ctx.run_ui(input, |ui| eframe::App::ui(app, ui, &mut eframe_frame));
        output.textures_delta.clear();
        output
    }

    fn app_with(dialogs: Scripted) -> NoteStrikeApp {
        NoteStrikeApp::new(
            Workspace::new(None, Settings::default()),
            Box::new(dialogs),
            None,
        )
    }

    fn key_event(shortcut: KeyboardShortcut) -> egui::Event {
        egui::Event::Key {
            key: shortcut.logical_key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: shortcut.modifiers,
        }
    }

    #[test]
    fn typing_marks_dirty_and_ctrl_s_saves_through_save_as() {
        let dir =
            std::env::temp_dir().join(format!("notestrike-ui-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("typed.txt");
        let mut app = app_with(Scripted {
            save: VecDeque::from([Some(target.clone())]),
        });
        let ctx = egui::Context::default();
        frame(&mut app, &ctx, vec![], false);
        frame(
            &mut app,
            &ctx,
            vec![egui::Event::Text("Sample line".into())],
            false,
        );
        assert_eq!(app.ws.active_tab().unwrap().text, "Sample line");
        assert!(app.ws.active_tab().unwrap().is_dirty());
        assert_eq!(app.window_title(), "*Untitled 1 - NoteStrike");
        frame(&mut app, &ctx, vec![key_event(keys::SAVE)], false);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "Sample line");
        assert!(!app.ws.active_tab().unwrap().is_dirty());
        assert_eq!(app.ws.settings.recent_files.first(), Some(&target));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn window_close_with_unsaved_text_is_cancelled_and_asks() {
        let mut app = app_with(Scripted::default());
        let ctx = egui::Context::default();
        frame(&mut app, &ctx, vec![], false);
        frame(
            &mut app,
            &ctx,
            vec![egui::Event::Text("unsaved".into())],
            false,
        );
        let output = frame(&mut app, &ctx, vec![], true);
        let commands = &output.viewport_output[&egui::ViewportId::ROOT].commands;
        assert!(commands.contains(&ViewportCommand::CancelClose));
        assert!(matches!(
            app.ws.current_prompt(),
            Some(Prompt::UnsavedOnQuit { .. })
        ));
        assert!(!app.ws.quit_approved());
    }

    #[test]
    fn every_prompt_renders_headlessly() {
        let mut app = app_with(Scripted::default());
        let ctx = egui::Context::default();
        frame(&mut app, &ctx, vec![], false);
        let tab = app.ws.active_tab().unwrap().id;
        let save = PendingSave {
            tab,
            save_as: false,
            chosen_path: None,
            overwrite_external: false,
            accept_lossy: false,
        };
        let prompts = vec![
            Prompt::UnsavedTab { tab },
            Prompt::UnsavedOnQuit { tabs: vec![tab] },
            Prompt::ChangedOnDisk { save: save.clone() },
            Prompt::LossySave { save: save.clone() },
            Prompt::Unrepresentable {
                save: save.clone(),
                details: Unrepresentable {
                    encoding: TextEncoding::Windows1252,
                    count: 1,
                    first: '☃',
                    first_char_index: 0,
                },
            },
            Prompt::ReadOnly { save },
            Prompt::LargeFile {
                path: PathBuf::from("big.log"),
                size: 9 * 1024 * 1024,
            },
            Prompt::ConfirmReload {
                tab,
                encoding: None,
            },
            Prompt::Recovery { orphans: vec![] },
            Prompt::ConfirmDiscardRecovery { orphans: vec![] },
            Prompt::GoToLine,
            Prompt::Message {
                title: "Title".into(),
                body: "Body".into(),
            },
            Prompt::About,
        ];
        for prompt in prompts {
            app.ws.prompts.clear();
            app.ws.prompts.push_back(prompt);
            frame(&mut app, &ctx, vec![], false);
            frame(&mut app, &ctx, vec![], false);
            assert!(
                app.ws.current_prompt().is_some(),
                "prompt stays until answered"
            );
        }
        app.ws.prompts.clear();
        app.ws.prompts.push_back(Prompt::About);
        let esc = egui::Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        frame(&mut app, &ctx, vec![esc], false);
        assert!(app.ws.current_prompt().is_none());
    }

    #[test]
    fn find_bar_and_narrow_layout_render() {
        let mut app = app_with(Scripted::default());
        app.ws.active_tab_mut().unwrap().text = "alpha beta alpha".into();
        app.ws.show_find(true);
        app.ws.find.needle = "alpha".into();
        app.ws.settings.word_wrap = false;
        let ctx = egui::Context::default();
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(380.0, 500.0))),
                ..Default::default()
            };
            let mut eframe_frame = eframe::Frame::_new_kittest();
            ctx.run_ui(input, |ui| eframe::App::ui(&mut app, ui, &mut eframe_frame))
                .textures_delta
                .clear();
        }
        assert!(app.ws.find_step(true));
        assert_eq!(app.ws.selection, (0, 5));
    }

    #[test]
    fn command_palette_and_sidebar_shortcuts_toggle_cleanly() {
        let mut app = app_with(Scripted::default());
        let ctx = egui::Context::default();
        frame(&mut app, &ctx, vec![], false);
        assert!(app.ws.settings.sidebar_open);
        assert!(app.ws.settings.line_numbers);

        frame(&mut app, &ctx, vec![key_event(keys::TOGGLE_SIDEBAR)], false);
        assert!(!app.ws.settings.sidebar_open);

        frame(
            &mut app,
            &ctx,
            vec![key_event(keys::TOGGLE_LINE_NUMBERS)],
            false,
        );
        assert!(!app.ws.settings.line_numbers);

        frame(
            &mut app,
            &ctx,
            vec![key_event(keys::COMMAND_PALETTE)],
            false,
        );
        assert!(app.palette_open);
        frame(&mut app, &ctx, vec![], false);
        let esc = egui::Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        frame(&mut app, &ctx, vec![esc], false);
        assert!(!app.palette_open);
    }

    #[test]
    fn found_match_stays_selected_in_the_editor() {
        let mut app = app_with(Scripted::default());
        let ctx = egui::Context::default();
        app.ws.active_tab_mut().unwrap().text = "one two three two".into();
        frame(&mut app, &ctx, vec![], false);
        app.ws.find.needle = "two".into();
        assert!(app.ws.find_step(true));
        frame(&mut app, &ctx, vec![], false);
        frame(&mut app, &ctx, vec![], false);
        let id = NoteStrikeApp::editor_id(app.ws.active_tab().unwrap().id);
        let range = TextEditState::load(&ctx, id)
            .unwrap()
            .cursor
            .char_range()
            .unwrap();
        let (a, b) = (range.primary.index, range.secondary.index);
        assert_eq!((usize::from(a.min(b)), usize::from(a.max(b))), (4, 7));
        assert_eq!(app.ws.selection, (4, 7));
    }

    fn luminance(c: Color32) -> f64 {
        let lin = |v: u8| {
            let s = f64::from(v) / 255.0;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
    }

    fn contrast(a: Color32, b: Color32) -> f64 {
        let (x, y) = (luminance(a), luminance(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    fn over(top: Color32, bottom: Color32) -> Color32 {
        let alpha = f32::from(top.a()) / 255.0;
        let mix = |t: u8, b: u8| {
            (f32::from(t) * alpha + f32::from(b) * (1.0 - alpha))
                .round()
                .min(255.0) as u8
        };
        Color32::from_rgb(
            mix(top.r(), bottom.r()),
            mix(top.g(), bottom.g()),
            mix(top.b(), bottom.b()),
        )
    }

    #[test]
    fn both_themes_meet_wcag_aa_contrast() {
        let ctx = egui::Context::default();
        let mut app = app_with(Scripted::default());
        frame(&mut app, &ctx, vec![], false);
        for theme in [egui::Theme::Light, egui::Theme::Dark] {
            let v = ctx.style_of(theme).visuals.clone();
            let p = palette::for_theme(theme);
            let text_pairs = [
                ("body text on panel", p.text, p.panel),
                ("body text on elevated card", p.text, p.elevated),
                ("editor text on canvas", p.editor_text, p.canvas),
                (
                    "editor text on active line",
                    p.editor_text,
                    p.active_line_bg,
                ),
                (
                    "selected editor text",
                    p.editor_text,
                    over(p.selection_bg, p.canvas),
                ),
                (
                    "inline match highlighted text",
                    p.editor_text,
                    over(p.match_bg, p.canvas),
                ),
                ("weak text on panel", p.weak_text, p.panel),
                ("weak text on elevated", p.weak_text, p.elevated),
                ("line-number gutter text", p.gutter_text, p.gutter_bg),
                ("accent text on panel", p.accent_text, p.panel),
                ("accent text on elevated", p.accent_text, p.elevated),
                ("markdown code span text", p.accent_text, p.control),
                ("saved state text on elevated", p.ok_dot, p.elevated),
                ("warning text on panel", v.warn_fg_color, p.panel),
                ("error text on elevated", v.error_fg_color, p.elevated),
                ("banner text", p.notice_text, p.notice_bg),
                ("button text", p.text, p.control),
                ("hovered button text", p.text, p.control_hover),
            ];
            for (what, fg, bg) in text_pairs {
                let ratio = contrast(fg, bg);
                assert!(ratio >= 4.5, "{theme:?}: {what} contrast {ratio:.2} < 4.5");
            }
            let ui_pairs = [
                ("banner warning icon", p.warn_icon, p.notice_bg),
                ("strike accent on canvas", p.accent, p.canvas),
                ("strike accent on panel", p.accent, p.panel),
            ];
            for (what, fg, bg) in ui_pairs {
                let ratio = contrast(fg, bg);
                assert!(ratio >= 3.0, "{theme:?}: {what} contrast {ratio:.2} < 3.0");
            }
        }
    }
}
