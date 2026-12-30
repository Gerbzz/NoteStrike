//! egui/eframe front end for NoteStrike (PWDS Strike Studio edition).
//!
//! All document, encoding, line-ending, search, Markdown, and crash-recovery
//! logic lives in [`crate::workspace`] and its sibling modules. This module
//! renders the desktop studio shell:
//!
//! - Top studio command bar (brand mark, Alt-accessible menus, clickable parent
//!   folder breadcrumb, quick toggles, and Command Palette trigger)
//! - Resizable, collapsible 3-tab Workspace Sidebar (`Files`, `Outline`, `Info`)
//! - Document tab deck with Strike orange active indicator and honest sync states
//! - Structured diagnostic notice banner with crisp vector warning icons
//! - Find & Replace bar with high-contrast controls, Enter-in-Replace, and
//!   undo-safe replacements
//! - Central monospace editor with memoized line-number gutter, active-line
//!   band, right-click context menu, and interactive empty-state quick actions
//! - Live Markdown split preview with real Bold/Italic weights, LayoutJob inline
//!   typography, vector task checkboxes, selectable code blocks, and Copy action
//! - Searchable Command Palette (`Ctrl+Shift+P` / `F1`) with full keyboard
//!   scroll-into-view and aligned category columns
//! - Viewport-clamped modal prompts and tabular-numeral telemetry status bar

use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontFamily, FontId, Id, Key, KeyboardShortcut,
    Layout, Margin, Pos2, Rect, RichText, Sense, Shape, Stroke, StrokeKind, TextBuffer, Vec2,
    ViewportCommand,
};
use egui::epaint::Shadow;
use egui::text::{CCursor, CCursorRange, LayoutJob, TextFormat, TextWrapping};
use egui::text_edit::TextEditState;

use crate::document::{self, DiskSnapshot, DiskState, human_size};
use crate::encoding::TextEncoding;
use crate::eol::LineEnding;
use crate::markdown::{self, FolderNote, Heading, InlineSpan, MdBlock};
use crate::search::{self, FindOptions};
use crate::workspace::{
    Answer, DISK_CHECK_INTERVAL, ExternalState, FileDialogs, Prompt, Settings, ThemeChoice,
    Workspace,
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

/// Active view inside the distilled Workspace Sidebar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SidebarTab {
    #[default]
    Files,
    Outline,
    Info,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TopMenu {
    File,
    Edit,
    Format,
    View,
    Help,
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

type DocCacheKey = (u64, u64, usize, Option<u8>, Option<u8>);

/// Memoized per-tab document metrics and parsed Markdown AST so idle frames
/// perform zero O(N) text scans or Markdown re-parses.
#[derive(Default)]
struct DocCache {
    key: Option<DocCacheKey>,
    line_count: usize,
    word_count: usize,
    char_count: usize,
    line_starts: Vec<usize>,
    headings: Vec<Heading>,
    wikilinks: Vec<String>,
    md_blocks: Option<Vec<MdBlock>>,
    match_key: Option<(u64, u64, usize, String, FindOptions)>,
    match_count: usize,
}

impl DocCache {
    fn key_for(tab_id: u64, revision: u64, text: &str) -> DocCacheKey {
        let bytes = text.as_bytes();
        (
            tab_id,
            revision,
            bytes.len(),
            bytes.first().copied(),
            bytes.last().copied(),
        )
    }

    fn ensure(&mut self, tab_id: u64, revision: u64, text: &str) {
        let key = Self::key_for(tab_id, revision, text);
        if self.key == Some(key) {
            return;
        }
        let mut line_starts = vec![0usize];
        let mut char_count = 0usize;
        for ch in text.chars() {
            char_count += 1;
            if ch == '\n' {
                line_starts.push(char_count);
            }
        }
        self.key = Some(key);
        self.line_count = line_starts.len();
        self.word_count = search::word_count(text);
        self.char_count = char_count;
        self.line_starts = line_starts;
        self.headings = markdown::extract_headings(text);
        self.wikilinks = markdown::extract_wikilinks(text);
        self.md_blocks = None;
    }

    fn line_col(&self, char_index: usize) -> (usize, usize) {
        if self.line_starts.is_empty() {
            return (1, 1);
        }
        let idx = self
            .line_starts
            .partition_point(|&start| start <= char_index)
            .saturating_sub(1);
        let start = self.line_starts[idx];
        (idx + 1, char_index.saturating_sub(start) + 1)
    }

    fn md_blocks(&mut self, text: &str) -> &[MdBlock] {
        self.md_blocks
            .get_or_insert_with(|| markdown::parse_blocks(text))
    }

    fn match_count(
        &mut self,
        tab_id: u64,
        revision: u64,
        text: &str,
        needle: &str,
        options: FindOptions,
    ) -> usize {
        if needle.is_empty() {
            return 0;
        }
        let key = (tab_id, revision, text.len(), needle.to_owned(), options);
        if self.match_key.as_ref() != Some(&key) {
            self.match_count = search::count_matches(text, needle, options);
            self.match_key = Some(key);
        }
        self.match_count
    }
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

type DiskCheckResults = Vec<(u64, DiskState, Option<DiskSnapshot>)>;

pub struct NoteStrikeApp {
    pub ws: Workspace,
    dialogs: Box<dyn FileDialogs>,
    settings_path: Option<PathBuf>,
    saved_settings: Settings,
    applied_theme: Option<ThemeChoice>,
    setup_done: bool,
    heading_font_applied: bool,
    logo: Option<egui::TextureHandle>,
    pwds_logo_mask: Option<egui::TextureHandle>,
    sidebar_tab: SidebarTab,
    goto_input: String,
    folder_filter: String,
    palette_open: bool,
    palette_query: String,
    palette_selected: usize,
    palette_focus_input: bool,
    palette_scroll_to_selected: bool,
    open_menu_request: Option<TopMenu>,
    clipboard_request: Option<ClipboardOp>,
    focus_editor: bool,
    scroll_to_selection: bool,
    prompt_signature: Option<(usize, std::mem::Discriminant<Prompt>)>,
    doc_cache: DocCache,
    folder_scan_rx: Option<Receiver<(PathBuf, Vec<FolderNote>)>>,
    disk_check_rx: Option<Receiver<DiskCheckResults>>,
    last_disk_poll: Option<Instant>,
    last_viewport_width: f32,
    capture: Option<CaptureOnce>,
    closing: bool,
}

const BASE_FONT_SIZE: f32 = 14.0;
const SIDEBAR_MIN_VIEWPORT_WIDTH: f32 = 680.0;
const PREVIEW_MIN_VIEWPORT_WIDTH: f32 = 640.0;
const MAX_HIGHLIGHTED_MATCHES: usize = 2048;
const MAX_SIDEBAR_FOLDER_FILES: usize = 60;
const MAX_OUTLINE_HEADINGS: usize = 80;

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

    pub fn help_rows() -> Vec<(String, &'static str)> {
        let l = label;
        let mut rows = vec![
            (l(COMMAND_PALETTE), "Open command palette"),
            (format!("{} / {}", l(NEW_TAB), l(NEW_TAB_ALT)), "New tab"),
            (l(OPEN), "Open file"),
            (l(OPEN_FOLDER), "Open folder workspace"),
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
        rows.push((l(TOGGLE_LINE_NUMBERS), "Toggle line numbers"));
        rows.push((l(TOGGLE_WRAP), "Toggle word wrap"));
        rows.push((
            format!("{} / {} / {}", l(ZOOM_IN), l(ZOOM_OUT), l(ZOOM_RESET)),
            "Zoom in / out / reset",
        ));
        rows.push(("Esc".into(), "Close find bar, palette, or dialog"));
        rows.push((quit_label().into(), "Exit"));
        rows
    }

    pub fn help_text() -> String {
        help_rows()
            .into_iter()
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

/// Typography weight helpers backed by real OS font faces registered in
/// [`configure_fonts`]. Falls back cleanly to proportional/monospace during a
/// single bootstrap frame if fonts were registered mid-pass.
mod fonts {
    use std::cell::Cell;

    use eframe::egui::{FontFamily, FontId};

    pub const SEMIBOLD: &str = "SemiBold";
    pub const BOLD: &str = "Bold";
    pub const ITALIC: &str = "Italic";
    pub const MONO_BOLD: &str = "MonoBold";

    thread_local! {
        static READY: Cell<bool> = const { Cell::new(false) };
    }

    pub fn set_ready(ready: bool) {
        READY.with(|cell| cell.set(ready));
    }

    pub fn is_ready() -> bool {
        READY.with(Cell::get)
    }

    pub fn semibold(size: f32) -> FontId {
        if is_ready() {
            FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
        } else {
            FontId::proportional(size)
        }
    }

    pub fn bold(size: f32) -> FontId {
        if is_ready() {
            FontId::new(size, FontFamily::Name(BOLD.into()))
        } else {
            FontId::proportional(size)
        }
    }

    pub fn italic(size: f32) -> FontId {
        if is_ready() {
            FontId::new(size, FontFamily::Name(ITALIC.into()))
        } else {
            FontId::proportional(size)
        }
    }

    pub fn mono(size: f32) -> FontId {
        FontId::monospace(size)
    }

    pub fn mono_bold(size: f32) -> FontId {
        if is_ready() {
            FontId::new(size, FontFamily::Name(MONO_BOLD.into()))
        } else {
            FontId::monospace(size)
        }
    }
}

/// Cohesive PWDS Strike Studio design tokens.
///
/// - **Strike Obsidian Studio (Dark):** Deep warm-ink obsidian canvas
///   (`#0F1218`), layered slate-obsidian chrome (`#161A22` / `#1D232F`),
///   high-contrast control outlines (`#73809C`, >= 3:1 WCAG 1.4.11), and
///   Strike Orange (`#F97316`) focal accents.
/// - **Warm Paper-Ink Daylight Studio (Light):** Archival warm paper canvas
///   (`#FDFBF7`), linen studio chrome (`#EFEAE0` / `#FFFDF9`), umber-slate
///   control outlines (`#746B5E`, >= 3:1 WCAG 1.4.11), and burnt-ember accents
///   (`#C2410C` / `#9A3412`).
///
/// Every foreground/background pair and non-text UI control border is verified
/// against WCAG 2.1 AA in unit tests.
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
        pub control_border: Color32,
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
        pub shadow: Color32,
    }

    pub const DARK: Palette = Palette {
        canvas: Color32::from_rgb(0x12, 0x12, 0x12),
        gutter_bg: Color32::from_rgb(0x12, 0x12, 0x12),
        active_line_bg: Color32::from_rgb(0x1E, 0x1E, 0x1E),
        panel: Color32::from_rgb(0x18, 0x18, 0x18),
        elevated: Color32::from_rgb(0x24, 0x24, 0x24),
        control: Color32::from_rgb(0x24, 0x24, 0x24),
        control_hover: Color32::from_rgb(0x28, 0x28, 0x28),
        control_active: Color32::from_rgb(0x33, 0x33, 0x33),
        border: Color32::from_rgb(0x2A, 0x2A, 0x2A),
        control_border: Color32::from_rgb(0x72, 0x72, 0x72),
        text: Color32::from_rgb(0xFF, 0xFF, 0xFF),
        editor_text: Color32::from_rgb(0xFF, 0xFF, 0xFF),
        weak_text: Color32::from_rgb(0xB3, 0xB3, 0xB3),
        gutter_text: Color32::from_rgb(0x8A, 0x8A, 0x8A),
        accent: Color32::from_rgb(0xF9, 0x73, 0x16),
        accent_text: Color32::from_rgb(0xFB, 0x92, 0x3C),
        accent_soft: Color32::from_rgba_unmultiplied_const(0xF9, 0x73, 0x16, 36),
        match_bg: Color32::from_rgba_unmultiplied_const(0xF9, 0x73, 0x16, 68),
        ok_dot: Color32::from_rgb(0x22, 0xC5, 0x5E),
        warn_text: Color32::from_rgb(0xFB, 0xBF, 0x24),
        error_text: Color32::from_rgb(0xF8, 0x71, 0x71),
        notice_bg: Color32::from_rgb(0x24, 0x1A, 0x10),
        notice_border: Color32::from_rgb(0xC2, 0x5E, 0x0A),
        notice_text: Color32::from_rgb(0xFF, 0xFF, 0xFF),
        warn_icon: Color32::from_rgb(0xFB, 0x92, 0x3C),
        selection_bg: Color32::from_rgba_unmultiplied_const(0xF9, 0x73, 0x16, 74),
        shadow: Color32::from_rgba_unmultiplied_const(0x00, 0x00, 0x00, 140),
    };

    pub const LIGHT: Palette = Palette {
        canvas: Color32::from_rgb(0xFD, 0xFB, 0xF7),
        gutter_bg: Color32::from_rgb(0xF5, 0xF0, 0xE6),
        active_line_bg: Color32::from_rgb(0xFB, 0xF0, 0xE2),
        panel: Color32::from_rgb(0xEF, 0xEA, 0xE0),
        elevated: Color32::from_rgb(0xFF, 0xFD, 0xF9),
        control: Color32::from_rgb(0xE6, 0xDF, 0xD2),
        control_hover: Color32::from_rgb(0xDB, 0xD2, 0xC2),
        control_active: Color32::from_rgb(0xCF, 0xC4, 0xB0),
        border: Color32::from_rgb(0xD2, 0xC8, 0xB6),
        control_border: Color32::from_rgb(0x6E, 0x65, 0x58),
        text: Color32::from_rgb(0x1B, 0x19, 0x16),
        editor_text: Color32::from_rgb(0x16, 0x14, 0x12),
        weak_text: Color32::from_rgb(0x52, 0x4B, 0x42),
        gutter_text: Color32::from_rgb(0x5F, 0x57, 0x4D),
        accent: Color32::from_rgb(0xC2, 0x41, 0x0C),
        accent_text: Color32::from_rgb(0x9A, 0x34, 0x12),
        accent_soft: Color32::from_rgba_unmultiplied_const(0xC2, 0x41, 0x0C, 26),
        match_bg: Color32::from_rgba_unmultiplied_const(0xEA, 0x58, 0x0C, 62),
        ok_dot: Color32::from_rgb(0x15, 0x70, 0x3A),
        warn_text: Color32::from_rgb(0x9A, 0x34, 0x12),
        error_text: Color32::from_rgb(0xB9, 0x1C, 0x1C),
        notice_bg: Color32::from_rgb(0xFD, 0xF3, 0xE3),
        notice_border: Color32::from_rgb(0xD9, 0x77, 0x06),
        notice_text: Color32::from_rgb(0x29, 0x1E, 0x12),
        warn_icon: Color32::from_rgb(0xB4, 0x53, 0x09),
        selection_bg: Color32::from_rgba_unmultiplied_const(0xC2, 0x41, 0x0C, 48),
        shadow: Color32::from_rgba_unmultiplied_const(0x20, 0x18, 0x10, 44),
    };

    pub fn for_theme(theme: Theme) -> &'static Palette {
        for_dark(theme == Theme::Dark)
    }

    pub fn for_dark(dark: bool) -> &'static Palette {
        if dark { &DARK } else { &LIGHT }
    }
}

/// Uniform-stroke vector icon primitives rendered via [`egui::Painter`].
/// Replaces all raw Unicode symbol glyphs so every icon matches stroke weight,
/// optical centering, and theme contrast cleanly across OSes.
mod icons {
    use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};

    use super::palette::Palette;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Icon {
        Close,
        Plus,
        ChevronUp,
        ChevronDown,
        Warning,
        CheckBox { checked: bool },
        BulletDot,
        Copy,
        Folder,
        File,
        Command,
    }

    pub fn paint(painter: &egui::Painter, rect: Rect, icon: Icon, color: Color32) {
        let c = rect.center();
        let s = rect.width().min(rect.height());
        let stroke = Stroke::new(1.5, color);
        match icon {
            Icon::Close => {
                let d = s * 0.27;
                painter.line_segment(
                    [Pos2::new(c.x - d, c.y - d), Pos2::new(c.x + d, c.y + d)],
                    stroke,
                );
                painter.line_segment(
                    [Pos2::new(c.x + d, c.y - d), Pos2::new(c.x - d, c.y + d)],
                    stroke,
                );
            }
            Icon::Plus => {
                let d = s * 0.30;
                painter.line_segment([Pos2::new(c.x - d, c.y), Pos2::new(c.x + d, c.y)], stroke);
                painter.line_segment([Pos2::new(c.x, c.y - d), Pos2::new(c.x, c.y + d)], stroke);
            }
            Icon::ChevronUp => {
                let dx = s * 0.28;
                let dy = s * 0.16;
                painter.line_segment(
                    [Pos2::new(c.x - dx, c.y + dy), Pos2::new(c.x, c.y - dy)],
                    stroke,
                );
                painter.line_segment(
                    [Pos2::new(c.x, c.y - dy), Pos2::new(c.x + dx, c.y + dy)],
                    stroke,
                );
            }
            Icon::ChevronDown => {
                let dx = s * 0.28;
                let dy = s * 0.16;
                painter.line_segment(
                    [Pos2::new(c.x - dx, c.y - dy), Pos2::new(c.x, c.y + dy)],
                    stroke,
                );
                painter.line_segment(
                    [Pos2::new(c.x, c.y + dy), Pos2::new(c.x + dx, c.y - dy)],
                    stroke,
                );
            }
            Icon::Warning => {
                let top = Pos2::new(c.x, c.y - s * 0.36);
                let bl = Pos2::new(c.x - s * 0.38, c.y + s * 0.32);
                let br = Pos2::new(c.x + s * 0.38, c.y + s * 0.32);
                painter.line_segment([top, br], stroke);
                painter.line_segment([br, bl], stroke);
                painter.line_segment([bl, top], stroke);
                painter.line_segment(
                    [
                        Pos2::new(c.x, c.y - s * 0.11),
                        Pos2::new(c.x, c.y + s * 0.10),
                    ],
                    Stroke::new(1.5, color),
                );
                painter.circle_filled(Pos2::new(c.x, c.y + s * 0.21), 1.0, color);
            }
            Icon::CheckBox { checked } => {
                let half = s * 0.36;
                let box_rect = Rect::from_center_size(c, Vec2::splat(half * 2.0));
                painter.rect(
                    box_rect,
                    CornerRadius::same(3),
                    Color32::TRANSPARENT,
                    stroke,
                    StrokeKind::Inside,
                );
                if checked {
                    let p1 = Pos2::new(c.x - half * 0.52, c.y + half * 0.04);
                    let p2 = Pos2::new(c.x - half * 0.12, c.y + half * 0.44);
                    let p3 = Pos2::new(c.x + half * 0.56, c.y - half * 0.40);
                    painter.line_segment([p1, p2], stroke);
                    painter.line_segment([p2, p3], stroke);
                }
            }
            Icon::BulletDot => {
                painter.circle_filled(c, (s * 0.18).max(2.2), color);
            }
            Icon::Copy => {
                let w = s * 0.46;
                let h = s * 0.54;
                let back =
                    Rect::from_min_size(Pos2::new(c.x - w * 0.72, c.y - h * 0.68), Vec2::new(w, h));
                let front =
                    Rect::from_min_size(Pos2::new(c.x - w * 0.24, c.y - h * 0.30), Vec2::new(w, h));
                painter.rect(
                    back,
                    CornerRadius::same(2),
                    Color32::TRANSPARENT,
                    stroke,
                    StrokeKind::Inside,
                );
                painter.rect(
                    front,
                    CornerRadius::same(2),
                    Color32::TRANSPARENT,
                    stroke,
                    StrokeKind::Inside,
                );
            }
            Icon::Folder => {
                let w = s * 0.74;
                let h = s * 0.54;
                let left = c.x - w * 0.5;
                let top = c.y - h * 0.42;
                let right = left + w;
                let bottom = top + h;
                let tab_w = w * 0.42;
                let tab_h = h * 0.24;
                let pts = [
                    Pos2::new(left, top + tab_h),
                    Pos2::new(left, top),
                    Pos2::new(left + tab_w, top),
                    Pos2::new(left + tab_w + tab_h, top + tab_h),
                    Pos2::new(right, top + tab_h),
                    Pos2::new(right, bottom),
                    Pos2::new(left, bottom),
                    Pos2::new(left, top + tab_h),
                ];
                for pair in pts.windows(2) {
                    painter.line_segment([pair[0], pair[1]], stroke);
                }
            }
            Icon::File => {
                let w = s * 0.58;
                let h = s * 0.72;
                let fold = s * 0.19;
                let left = c.x - w * 0.5;
                let right = left + w;
                let top = c.y - h * 0.5;
                let bottom = top + h;
                let pts = [
                    Pos2::new(left, top),
                    Pos2::new(right - fold, top),
                    Pos2::new(right, top + fold),
                    Pos2::new(right, bottom),
                    Pos2::new(left, bottom),
                    Pos2::new(left, top),
                ];
                for pair in pts.windows(2) {
                    painter.line_segment([pair[0], pair[1]], stroke);
                }
                painter.line_segment(
                    [
                        Pos2::new(right - fold, top),
                        Pos2::new(right - fold, top + fold),
                    ],
                    Stroke::new(1.2, color),
                );
                painter.line_segment(
                    [
                        Pos2::new(right - fold, top + fold),
                        Pos2::new(right, top + fold),
                    ],
                    Stroke::new(1.2, color),
                );
            }
            Icon::Command => {
                let dx = s * 0.24;
                let dy = s * 0.22;
                painter.line_segment(
                    [
                        Pos2::new(c.x - dx * 1.15, c.y - dy),
                        Pos2::new(c.x - dx * 0.15, c.y),
                    ],
                    stroke,
                );
                painter.line_segment(
                    [
                        Pos2::new(c.x - dx * 0.15, c.y),
                        Pos2::new(c.x - dx * 1.15, c.y + dy),
                    ],
                    stroke,
                );
                painter.line_segment(
                    [
                        Pos2::new(c.x + dx * 0.1, c.y + dy),
                        Pos2::new(c.x + dx * 1.25, c.y + dy),
                    ],
                    stroke,
                );
            }
        }
    }

    pub fn inline(ui: &mut egui::Ui, icon: Icon, size: f32, color: Color32) {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
        paint(ui.painter(), rect, icon, color);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn button(
        ui: &mut egui::Ui,
        p: &Palette,
        icon: Icon,
        box_size: Vec2,
        framed: bool,
        tooltip: &str,
        aria_label: &str,
    ) -> egui::Response {
        let (rect, response) = ui.allocate_exact_size(box_size, Sense::click());
        let hovered = response.hovered();
        let active = response.is_pointer_button_down_on();
        let focused = response.has_focus();

        let fill = if active {
            p.control_active
        } else if hovered {
            p.control_hover
        } else if framed {
            p.control
        } else {
            Color32::TRANSPARENT
        };
        let stroke = if focused {
            Stroke::new(1.5, p.accent)
        } else if hovered {
            Stroke::new(1.0, p.accent)
        } else if framed {
            Stroke::new(1.0, p.control_border)
        } else {
            Stroke::NONE
        };
        if fill != Color32::TRANSPARENT || stroke != Stroke::NONE {
            ui.painter().rect(
                rect,
                CornerRadius::same(5),
                fill,
                stroke,
                StrokeKind::Inside,
            );
        }
        let fg = if hovered || active || focused {
            p.text
        } else {
            p.weak_text
        };
        let icon_side = (box_size.x.min(box_size.y) - 6.0).clamp(11.0, 16.0);
        paint(
            ui.painter(),
            Rect::from_center_size(rect.center(), Vec2::splat(icon_side)),
            icon,
            fg,
        );
        response
            .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, aria_label));
        response.on_hover_text(tooltip)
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
            heading_font_applied: false,
            logo: None,
            pwds_logo_mask: None,
            sidebar_tab: SidebarTab::Files,
            goto_input: String::new(),
            folder_filter: String::new(),
            palette_open: false,
            palette_query: String::new(),
            palette_selected: 0,
            palette_focus_input: false,
            palette_scroll_to_selected: false,
            open_menu_request: None,
            clipboard_request: None,
            focus_editor: true,
            scroll_to_selection: false,
            prompt_signature: None,
            doc_cache: DocCache::default(),
            folder_scan_rx: None,
            disk_check_rx: None,
            last_disk_poll: None,
            last_viewport_width: 1220.0,
            capture: None,
            closing: false,
        }
    }

    pub fn set_sidebar_tab(&mut self, tab: SidebarTab) {
        self.sidebar_tab = tab;
    }

    pub fn sidebar_tab(&self) -> SidebarTab {
        self.sidebar_tab
    }

    pub fn is_palette_open(&self) -> bool {
        self.palette_open
    }

    pub fn palette_selected_index(&self) -> usize {
        self.palette_selected
    }

    pub fn palette_command_count(&self) -> usize {
        self.palette_items().len()
    }

    pub fn execute_palette_index(&mut self, index: usize) -> bool {
        let items = self.palette_items();
        if let Some(item) = items.get(index) {
            self.run_command(item.command);
            true
        } else {
            false
        }
    }

    pub fn open_command_palette(&mut self) {
        self.palette_open = true;
        self.palette_query.clear();
        self.palette_selected = 0;
        self.palette_focus_input = true;
        self.palette_scroll_to_selected = true;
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
        let ready = ctx.fonts_mut(|f| {
            f.families()
                .contains(&FontFamily::Name(fonts::SEMIBOLD.into()))
        });
        fonts::set_ready(ready);

        if ready && !self.heading_font_applied && self.setup_done {
            self.heading_font_applied = true;
            for theme in [egui::Theme::Light, egui::Theme::Dark] {
                ctx.style_mut_of(theme, |style| {
                    style
                        .text_styles
                        .insert(egui::TextStyle::Heading, fonts::bold(17.5));
                });
            }
        }

        if self.setup_done {
            return;
        }
        self.setup_done = true;
        if !ready {
            configure_fonts(ctx);
            ctx.request_repaint();
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        if let Some(theme) = desktop_theme::detect() {
            ctx.options_mut(|o| o.fallback_theme = theme);
        }
        // NoteStrike manages Ctrl+Plus/Minus/0 itself via settings.zoom_percent
        // and applies proportional UI zoom via ctx.set_zoom_factor.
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
                style.text_styles.insert(
                    egui::TextStyle::Heading,
                    if ready {
                        fonts::bold(17.5)
                    } else {
                        FontId::proportional(17.5)
                    },
                );
                style
                    .text_styles
                    .insert(egui::TextStyle::Monospace, FontId::monospace(13.0));

                let v = &mut style.visuals;
                v.panel_fill = p.panel;
                v.window_fill = p.elevated;
                v.window_stroke = Stroke::new(1.0, p.border);
                v.window_corner_radius = CornerRadius::same(8);
                v.menu_corner_radius = CornerRadius::same(7);
                v.window_shadow = Shadow {
                    offset: [0, 8],
                    blur: 20,
                    spread: 0,
                    color: p.shadow,
                };
                v.popup_shadow = Shadow {
                    offset: [0, 6],
                    blur: 14,
                    spread: 0,
                    color: p.shadow,
                };
                v.extreme_bg_color = p.canvas;
                v.faint_bg_color = p.elevated;
                v.code_bg_color = p.control;
                v.override_text_color = None;
                v.weak_text_color = Some(p.weak_text);
                v.hyperlink_color = p.accent_text;
                v.warn_fg_color = p.warn_text;
                v.error_fg_color = p.error_text;
                v.selection.bg_fill = p.selection_bg;
                v.selection.stroke = Stroke::new(1.5, p.accent);
                v.text_cursor.stroke = Stroke::new(2.0, p.accent);

                v.widgets.noninteractive.bg_fill = p.panel;
                v.widgets.noninteractive.weak_bg_fill = p.panel;
                v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
                v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
                v.widgets.noninteractive.corner_radius = CornerRadius::same(5);

                // WCAG 2.1 AA 1.4.11 Non-Text Contrast >= 3:1 for checkboxes,
                // radio buttons, text inputs, and buttons across both themes.
                v.widgets.inactive.bg_fill = p.control;
                v.widgets.inactive.weak_bg_fill = p.control;
                v.widgets.inactive.bg_stroke = Stroke::new(1.0, p.control_border);
                v.widgets.inactive.fg_stroke = Stroke::new(1.2, p.text);
                v.widgets.inactive.corner_radius = CornerRadius::same(5);

                v.widgets.hovered.bg_fill = p.control_hover;
                v.widgets.hovered.weak_bg_fill = p.control_hover;
                v.widgets.hovered.bg_stroke = Stroke::new(1.2, p.accent);
                v.widgets.hovered.fg_stroke = Stroke::new(1.4, p.text);
                v.widgets.hovered.corner_radius = CornerRadius::same(5);

                v.widgets.active.bg_fill = p.control_active;
                v.widgets.active.weak_bg_fill = p.control_active;
                v.widgets.active.bg_stroke = Stroke::new(1.4, p.accent);
                v.widgets.active.fg_stroke = Stroke::new(1.6, p.text);
                v.widgets.active.corner_radius = CornerRadius::same(5);

                v.widgets.open.bg_fill = p.control_hover;
                v.widgets.open.weak_bg_fill = p.control_hover;
                v.widgets.open.bg_stroke = Stroke::new(1.2, p.accent);
                v.widgets.open.fg_stroke = Stroke::new(1.4, p.text);
                v.widgets.open.corner_radius = CornerRadius::same(5);
            });
        }

        self.heading_font_applied = ready;
        self.logo = load_texture(ctx, "notestrike-logo", LOGO_PNG);
        self.pwds_logo_mask = load_alpha_mask_texture(ctx, "pwds-logo-mask", PWDS_LOGO_PNG);
    }

    fn apply_theme(&mut self, ctx: &egui::Context) {
        if self.applied_theme == Some(self.ws.settings.theme) {
            return;
        }
        self.applied_theme = Some(self.ws.settings.theme);
        ctx.set_theme(theme_preference(self.ws.settings.theme));
    }

    fn apply_zoom(&self, ctx: &egui::Context) -> (f32, f32) {
        let zoom_scale = self.ws.settings.zoom_percent as f32 / 100.0;
        // Scale entire UI proportionally between 75% and 200% for low-vision
        // ergonomics while keeping chrome usable up to 400% text magnification.
        let ui_zoom = zoom_scale.clamp(0.75, 2.0);
        if (ctx.zoom_factor() - ui_zoom).abs() > 0.001 {
            ctx.set_zoom_factor(ui_zoom);
        }
        (zoom_scale, ui_zoom)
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

    pub fn editor_id(tab_id: u64) -> Id {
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

    /// Perform single-match replace while recording before/after snapshots in
    /// the editor's [`egui::util::undoer::Undoer`] so `Ctrl+Z` cleanly reverts it.
    fn replace_step_with_undo(&mut self, ctx: &egui::Context) {
        let Some(tab) = self.ws.active_tab() else {
            return;
        };
        let tab_id = tab.id;
        let id = Self::editor_id(tab_id);
        let before_text = tab.text.clone();
        let before_range = TextEditState::load(ctx, id)
            .and_then(|s| s.cursor.char_range())
            .unwrap_or_else(|| {
                CCursorRange::two(
                    CCursor::new(self.ws.selection.0),
                    CCursor::new(self.ws.selection.1),
                )
            });

        self.ws.replace_step();

        if let Some(tab) = self.ws.tab(tab_id)
            && tab.text != before_text
        {
            let after_range = CCursorRange::two(
                CCursor::new(self.ws.selection.0),
                CCursor::new(self.ws.selection.1),
            );
            let mut state = TextEditState::load(ctx, id).unwrap_or_default();
            let mut undoer = state.undoer();
            undoer.add_undo(&(before_range, before_text));
            state.set_undoer(undoer);
            state.cursor.set_char_range(Some(after_range));
            state.store(ctx, id);
        }
    }

    /// Perform Replace All while recording before/after snapshots in the
    /// editor's undo stack so `Ctrl+Z` cleanly reverts the batch replacement.
    fn replace_all_with_undo(&mut self, ctx: &egui::Context) {
        let Some(tab) = self.ws.active_tab() else {
            return;
        };
        let tab_id = tab.id;
        let id = Self::editor_id(tab_id);
        let before_text = tab.text.clone();
        let before_range = TextEditState::load(ctx, id)
            .and_then(|s| s.cursor.char_range())
            .unwrap_or_else(|| {
                CCursorRange::two(
                    CCursor::new(self.ws.selection.0),
                    CCursor::new(self.ws.selection.1),
                )
            });

        let count = self.ws.replace_all();
        if count > 0 && self.ws.tab(tab_id).is_some() {
            let after_range = CCursorRange::one(CCursor::new(0));
            let mut state = TextEditState::load(ctx, id).unwrap_or_default();
            let mut undoer = state.undoer();
            undoer.add_undo(&(before_range, before_text));
            state.set_undoer(undoer);
            state.cursor.set_char_range(Some(after_range));
            state.store(ctx, id);
        }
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
                if self.ws.settings.workspace_folder.is_some() {
                    self.sidebar_tab = SidebarTab::Files;
                }
            }
            StudioCommand::CloseFolder => {
                let had_folder = self.ws.settings.workspace_folder.is_some();
                self.ws.set_workspace_folder(None);
                self.folder_filter.clear();
                self.ws.status = if had_folder {
                    "Closed folder workspace.".into()
                } else {
                    "No folder workspace is open.".into()
                };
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
                if self.ws.settings.sidebar_open
                    && self.last_viewport_width < SIDEBAR_MIN_VIEWPORT_WIDTH
                {
                    self.ws.status = format!(
                        "Workspace sidebar enabled — widen the window to at least {} px to display it.",
                        SIDEBAR_MIN_VIEWPORT_WIDTH as u32
                    );
                }
            }
            StudioCommand::ToggleLineNumbers => {
                self.ws.settings.line_numbers = !self.ws.settings.line_numbers;
            }
            StudioCommand::ToggleWordWrap => {
                self.ws.settings.word_wrap = !self.ws.settings.word_wrap;
            }
            StudioCommand::ToggleMarkdownPreview => {
                self.ws.settings.markdown_preview = !self.ws.settings.markdown_preview;
                if self.ws.settings.markdown_preview
                    && self.last_viewport_width < PREVIEW_MIN_VIEWPORT_WIDTH
                {
                    self.ws.status = format!(
                        "Markdown split preview enabled — widen the window to at least {} px to display it.",
                        PREVIEW_MIN_VIEWPORT_WIDTH as u32
                    );
                } else if self.ws.settings.markdown_preview {
                    self.ws.status = "Markdown split preview shown.".into();
                } else {
                    self.ws.status = "Markdown split preview hidden.".into();
                }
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

        // Windows / Linux Alt+key menu mnemonics (Alt+F/E/O/V/H)
        if !keys::IS_MAC {
            for (key, menu) in [
                (Key::F, TopMenu::File),
                (Key::E, TopMenu::Edit),
                (Key::O, TopMenu::Format),
                (Key::V, TopMenu::View),
                (Key::H, TopMenu::Help),
            ] {
                if pressed(KeyboardShortcut::new(egui::Modifiers::ALT, key)) {
                    self.open_menu_request = Some(menu);
                    return;
                }
            }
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

    fn studio_header(&mut self, ui: &mut egui::Ui, can_show_sidebar: bool, can_show_preview: bool) {
        let p = palette::for_dark(ui.visuals().dark_mode);
        let width = ui.available_width();
        let mut open_parent_folder: Option<PathBuf> = None;

        egui::MenuBar::new().ui(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if let Some(logo) = &self.logo {
                ui.add(
                    egui::Image::new(logo)
                        .fit_to_exact_size(egui::vec2(19.0, 19.0))
                        .alt_text("NoteStrike logo"),
                );
            }
            if width > 500.0 {
                ui.label(
                    RichText::new(APP_NAME)
                        .font(fonts::semibold(13.5))
                        .color(p.text),
                );
                ui.add_space(2.0);
                ui.separator();
            }

            self.menu_bar(ui);

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.spacing_mut().button_padding = Vec2::new(8.0, 3.5);

                let palette_label = if width > 820.0 {
                    format!("Commands  {}", keys::label(keys::COMMAND_PALETTE))
                } else {
                    "Commands".into()
                };
                let palette_btn = ui
                    .add(
                        egui::Button::new(RichText::new(palette_label).size(12.0).color(p.text))
                            .fill(p.control)
                            .stroke(Stroke::new(1.0, p.control_border)),
                    )
                    .on_hover_text(format!(
                        "Open command palette ({} / F1)",
                        keys::label(keys::COMMAND_PALETTE)
                    ));
                palette_btn.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::WidgetType::Button,
                        true,
                        "Open command palette",
                    )
                });
                if palette_btn.clicked() {
                    self.open_command_palette();
                }

                if can_show_preview {
                    let preview_on = self.ws.settings.markdown_preview;
                    let preview_resp = toggle_chip(
                        ui,
                        p,
                        "Preview",
                        preview_on,
                        &format!(
                            "Toggle Markdown split preview ({})",
                            keys::label(keys::TOGGLE_PREVIEW)
                        ),
                    );
                    if preview_resp.clicked() {
                        self.run_command(StudioCommand::ToggleMarkdownPreview);
                    }
                }

                if width > 620.0 {
                    let find_active = self.ws.find.visible;
                    let find_resp = toggle_chip(
                        ui,
                        p,
                        "Find",
                        find_active,
                        &format!("Find and replace ({})", keys::label(keys::FIND)),
                    );
                    if find_resp.clicked() {
                        if self.ws.find.visible {
                            self.ws.find.visible = false;
                            self.focus_editor = true;
                        } else {
                            self.ws.show_find(false);
                        }
                    }

                    let wrap_on = self.ws.settings.word_wrap;
                    let wrap_resp = toggle_chip(
                        ui,
                        p,
                        "Wrap",
                        wrap_on,
                        &format!("Toggle word wrap ({})", keys::label(keys::TOGGLE_WRAP)),
                    );
                    if wrap_resp.clicked() {
                        self.ws.settings.word_wrap = !self.ws.settings.word_wrap;
                    }
                }

                if can_show_sidebar {
                    let sidebar_on = self.ws.settings.sidebar_open;
                    let sidebar_resp = toggle_chip(
                        ui,
                        p,
                        "Workspace",
                        sidebar_on,
                        &format!(
                            "Toggle workspace sidebar ({})",
                            keys::label(keys::TOGGLE_SIDEBAR)
                        ),
                    );
                    if sidebar_resp.clicked() {
                        self.ws.settings.sidebar_open = !self.ws.settings.sidebar_open;
                    }
                }

                // Active-file parent directory breadcrumb: sits inside the MenuBar's
                // true remaining space between Help and Workspace, formatted cleanly
                // so trailing segments stay legible and clicking opens the folder.
                let remaining = ui.available_width();
                if width > 900.0
                    && remaining >= 110.0
                    && let Some(parent) = self
                        .ws
                        .active_tab()
                        .and_then(|t| t.path.as_deref())
                        .and_then(Path::parent)
                        .filter(|dir| !dir.as_os_str().is_empty())
                {
                    let parent_buf = parent.to_path_buf();
                    let full_display = parent_buf.display().to_string();
                    let max_chars = ((remaining - 46.0) / 6.5).floor().clamp(14.0, 48.0) as usize;
                    let compact = compact_parent_path(&parent_buf, max_chars);
                    let font = fonts::mono(11.0);
                    let text_galley = ui.fonts_mut(|f| {
                        f.layout_no_wrap(compact.clone(), font.clone(), p.weak_text)
                    });
                    let icon_size = 13.0_f32;
                    let pad_x = 7.0_f32;
                    let gap = 6.0_f32;
                    let pill_w = (pad_x + icon_size + gap + text_galley.size().x + pad_x)
                        .min((remaining - 10.0).max(60.0));
                    let (rect, resp) =
                        ui.allocate_exact_size(Vec2::new(pill_w, 22.0), Sense::click());
                    let hovered = resp.hovered();
                    let pressed = resp.is_pointer_button_down_on();
                    let focused = resp.has_focus();
                    if pressed || hovered || focused {
                        let fill = if pressed {
                            p.control_active
                        } else if hovered {
                            p.control_hover
                        } else {
                            Color32::TRANSPARENT
                        };
                        let stroke = if focused {
                            Stroke::new(1.5, p.accent)
                        } else if hovered {
                            Stroke::new(1.0, p.border)
                        } else {
                            Stroke::NONE
                        };
                        ui.painter().rect(
                            rect,
                            CornerRadius::same(5),
                            fill,
                            stroke,
                            StrokeKind::Inside,
                        );
                    }
                    let fg = if hovered || focused {
                        p.text
                    } else {
                        p.weak_text
                    };
                    icons::paint(
                        ui.painter(),
                        Rect::from_center_size(
                            Pos2::new(rect.left() + pad_x + icon_size * 0.5, rect.center().y),
                            Vec2::splat(icon_size),
                        ),
                        icons::Icon::Folder,
                        fg,
                    );
                    let text_left = rect.left() + pad_x + icon_size + gap;
                    let text_clip = Rect::from_min_max(
                        Pos2::new(text_left, rect.top()),
                        Pos2::new((rect.right() - pad_x).max(text_left), rect.bottom()),
                    );
                    let paint_galley = if hovered || focused {
                        ui.fonts_mut(|f| f.layout_no_wrap(compact.clone(), font, fg))
                    } else {
                        text_galley
                    };
                    ui.painter().with_clip_rect(text_clip).galley(
                        Pos2::new(text_left, rect.center().y - paint_galley.size().y * 0.5),
                        paint_galley,
                        fg,
                    );
                    let resp = resp.on_hover_text(format!(
                        "{full_display}\nClick to open folder in Workspace sidebar"
                    ));
                    let aria = format!("Open parent folder {compact} in workspace sidebar");
                    resp.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &aria)
                    });
                    if resp.clicked() {
                        open_parent_folder = Some(parent_buf);
                    }
                }
            });
        });

        if let Some(folder) = open_parent_folder {
            self.ws.settings.sidebar_open = true;
            self.sidebar_tab = SidebarTab::Files;
            if self.capture.is_some() {
                self.ws.set_workspace_folder(Some(folder.clone()));
            } else {
                self.ws.queue_workspace_folder(Some(folder.clone()));
            }
            self.ws.status = format!("Opened folder {}", folder.display());
        }
    }

    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        let p = palette::for_dark(ui.visuals().dark_mode);
        let requested_menu = self.open_menu_request.take();
        {
            let file_resp = ui.menu_button("File", |ui| {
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
            if requested_menu == Some(TopMenu::File) {
                egui::Popup::open_id(
                    ui.ctx(),
                    egui::Popup::default_response_id(&file_resp.response),
                );
            }

            let edit_resp = ui.menu_button("Edit", |ui| {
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
                    .add(egui::Button::new("Find next").shortcut_text(keys::label(keys::FIND_NEXT)))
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
            if requested_menu == Some(TopMenu::Edit) {
                egui::Popup::open_id(
                    ui.ctx(),
                    egui::Popup::default_response_id(&edit_resp.response),
                );
            }

            let format_resp = ui.menu_button("Format", |ui| {
                studio_checkbox(ui, p, &mut self.ws.settings.word_wrap, "Word wrap");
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
            if requested_menu == Some(TopMenu::Format) {
                egui::Popup::open_id(
                    ui.ctx(),
                    egui::Popup::default_response_id(&format_resp.response),
                );
            }

            let view_resp = ui.menu_button("View", |ui| {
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
                if studio_checkbox(
                    ui,
                    p,
                    &mut self.ws.settings.sidebar_open,
                    "Workspace sidebar",
                )
                .changed()
                    && self.ws.settings.sidebar_open
                    && self.last_viewport_width < SIDEBAR_MIN_VIEWPORT_WIDTH
                {
                    self.ws.status = format!(
                        "Workspace sidebar enabled — widen the window to at least {} px to display it.",
                        SIDEBAR_MIN_VIEWPORT_WIDTH as u32
                    );
                }
                if studio_checkbox(
                    ui,
                    p,
                    &mut self.ws.settings.markdown_preview,
                    "Markdown split preview",
                )
                .changed()
                    && self.ws.settings.markdown_preview
                    && self.last_viewport_width < PREVIEW_MIN_VIEWPORT_WIDTH
                {
                    self.ws.status = format!(
                        "Markdown split preview enabled — widen the window to at least {} px to display it.",
                        PREVIEW_MIN_VIEWPORT_WIDTH as u32
                    );
                }
                studio_checkbox(ui, p, &mut self.ws.settings.line_numbers, "Line numbers");
                studio_checkbox(ui, p, &mut self.ws.settings.status_bar, "Status bar");
                studio_checkbox(
                    ui,
                    p,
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
                        (ThemeChoice::Light, "Warm Paper (Light)"),
                        (ThemeChoice::System, SYSTEM_THEME_LABEL),
                    ] {
                        if ui.radio(self.ws.settings.theme == choice, label).clicked() {
                            ui.close();
                            self.ws.settings.theme = choice;
                        }
                    }
                });
            });
            if requested_menu == Some(TopMenu::View) {
                egui::Popup::open_id(
                    ui.ctx(),
                    egui::Popup::default_response_id(&view_resp.response),
                );
            }

            let help_resp = ui.menu_button("Help", |ui| {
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
            if requested_menu == Some(TopMenu::Help) {
                egui::Popup::open_id(
                    ui.ctx(),
                    egui::Popup::default_response_id(&help_resp.response),
                );
            }
        }
    }

    // ----- distilled 3-tab workspace sidebar -----------------------------

    fn workspace_sidebar(&mut self, ui: &mut egui::Ui) {
        let p = palette::for_dark(ui.visuals().dark_mode);
        let mut activate_tab: Option<u64> = None;
        let mut close_tab: Option<u64> = None;
        let mut add_tab = false;
        let mut open_file_path: Option<PathBuf> = None;
        let mut clear_recent = false;
        let mut change_eol: Option<(u64, LineEnding)> = None;
        let mut change_enc: Option<(u64, TextEncoding)> = None;
        let mut trigger_goto = false;
        let mut jump_to_line: Option<usize> = None;
        let mut follow_wiki: Option<String> = None;
        let mut open_folder_btn = false;
        let mut close_folder_btn = false;
        let mut copy_path_text: Option<String> = None;

        let active_stem = self
            .ws
            .active_tab()
            .and_then(|t| t.path.as_ref())
            .and_then(|path| path.file_stem())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let backlinks: Vec<(String, PathBuf)> =
            markdown::backlinks_to(&self.ws.folder_notes, &active_stem)
                .into_iter()
                .map(|n| (n.file_name.clone(), n.path.clone()))
                .collect();
        let outline_count = self.doc_cache.headings.len() + backlinks.len();

        // Segmented navigation strip (equal 1/3 optically centered segments)
        egui::Frame::NONE
            .fill(p.canvas)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(Margin::same(3))
            .show(ui, |ui| {
                let gap = 3.0_f32;
                let total_w = ui.available_width();
                let seg_w = ((total_w - gap * 2.0) / 3.0).max(40.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    let tabs = [
                        (SidebarTab::Files, "Files", None),
                        (
                            SidebarTab::Outline,
                            "Outline",
                            (outline_count > 0).then_some(outline_count),
                        ),
                        (SidebarTab::Info, "Info", None),
                    ];
                    for (tab, label, count) in tabs {
                        let active = self.sidebar_tab == tab;
                        let (rect, resp) =
                            ui.allocate_exact_size(Vec2::new(seg_w, 25.0), Sense::click());
                        let hovered = resp.hovered();
                        let focused = resp.has_focus();
                        let fill = if active {
                            p.elevated
                        } else if hovered {
                            p.control
                        } else {
                            Color32::TRANSPARENT
                        };
                        let stroke = if focused {
                            Stroke::new(1.5, p.accent)
                        } else if active {
                            Stroke::new(1.0, p.control_border)
                        } else {
                            Stroke::NONE
                        };
                        if fill != Color32::TRANSPARENT || stroke != Stroke::NONE {
                            ui.painter().rect(
                                rect,
                                CornerRadius::same(4),
                                fill,
                                stroke,
                                StrokeKind::Inside,
                            );
                        }

                        let mut job = LayoutJob::default();
                        let text_font = if active {
                            fonts::semibold(11.5)
                        } else {
                            FontId::proportional(11.5)
                        };
                        let text_color = if active || hovered {
                            p.text
                        } else {
                            p.weak_text
                        };
                        job.append(label, 0.0, TextFormat::simple(text_font, text_color));
                        if let Some(n) = count {
                            job.append(
                                &format!(" · {n}"),
                                0.0,
                                TextFormat::simple(
                                    fonts::mono(10.5),
                                    if active { p.accent_text } else { p.weak_text },
                                ),
                            );
                        }
                        let galley = ui.fonts_mut(|f| f.layout_job(job));
                        let clip = rect.shrink2(Vec2::new(3.0, 0.0));
                        let text_pos = Pos2::new(
                            (rect.center().x - galley.size().x * 0.5).max(clip.left()),
                            rect.center().y - galley.size().y * 0.5,
                        );
                        ui.painter()
                            .with_clip_rect(clip)
                            .galley(text_pos, galley, text_color);

                        let aria = match count {
                            Some(n) => format!("Sidebar view: {label} ({n})"),
                            None => format!("Sidebar view: {label}"),
                        };
                        resp.widget_info(|| {
                            egui::WidgetInfo::selected(
                                egui::WidgetType::SelectableLabel,
                                true,
                                active,
                                &aria,
                            )
                        });
                        if resp.clicked() {
                            self.sidebar_tab = tab;
                        }
                    }
                });
            });

        ui.add_space(6.0);

        egui::ScrollArea::vertical()
            .id_salt(("notestrike-sidebar-scroll", self.sidebar_tab as u8))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 7.0;

                match self.sidebar_tab {
                    SidebarTab::Files => {
                        // 1. Folder Workspace (top priority when browsing notes)
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("Folder workspace")
                                    .font(fonts::semibold(12.5))
                                    .color(p.text),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if self.ws.settings.workspace_folder.is_some() {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("Close")
                                                    .size(11.0)
                                                    .color(p.weak_text),
                                            )
                                            .frame_when_inactive(false),
                                        )
                                        .clicked()
                                    {
                                        close_folder_btn = true;
                                    }
                                } else if ui
                                    .add(
                                        egui::Button::new(RichText::new("Open…").size(11.0))
                                            .fill(p.control)
                                            .stroke(Stroke::new(1.0, p.control_border)),
                                    )
                                    .clicked()
                                {
                                    open_folder_btn = true;
                                }
                            });
                        });

                        if let Some(ref folder) = self.ws.settings.workspace_folder {
                            let folder_name = folder
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| folder.display().to_string());
                            ui.horizontal(|ui| {
                                icons::inline(ui, icons::Icon::Folder, 13.0, p.accent_text);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&folder_name)
                                            .font(fonts::semibold(11.5))
                                            .color(p.weak_text),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(folder.display().to_string());
                            });

                            let filter_resp = ui.add(
                                egui::TextEdit::singleline(&mut self.folder_filter)
                                    .desired_width(f32::INFINITY)
                                    .hint_text("Filter folder files…"),
                            );
                            filter_resp.widget_info(|| {
                                egui::WidgetInfo::labeled(
                                    egui::WidgetType::TextEdit,
                                    true,
                                    "Filter folder files",
                                )
                            });

                            let q = self.folder_filter.trim().to_ascii_lowercase();
                            let active_path = self.ws.active_tab().and_then(|t| t.path.as_deref());
                            let matching: Vec<&FolderNote> = self
                                .ws
                                .folder_notes
                                .iter()
                                .filter(|n| {
                                    q.is_empty() || n.file_name.to_ascii_lowercase().contains(&q)
                                })
                                .collect();
                            let total_matching = matching.len();

                            if total_matching == 0 {
                                ui.label(
                                    RichText::new(if self.ws.folder_notes.is_empty() {
                                        "No plain-text or Markdown files found in this folder."
                                    } else {
                                        "No files match the current filter."
                                    })
                                    .size(11.5)
                                    .color(p.weak_text),
                                );
                            } else {
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 3.0;
                                    for note in matching.iter().take(MAX_SIDEBAR_FOLDER_FILES) {
                                        let is_open = active_path == Some(note.path.as_path());
                                        let (rect, resp) = ui.allocate_exact_size(
                                            Vec2::new(ui.available_width(), 24.0),
                                            Sense::click(),
                                        );
                                        let hovered = resp.hovered();
                                        let focused = resp.has_focus();
                                        let fill = if resp.is_pointer_button_down_on() {
                                            p.control_active
                                        } else if is_open {
                                            p.elevated
                                        } else if hovered {
                                            p.control_hover
                                        } else {
                                            Color32::TRANSPARENT
                                        };
                                        let stroke = if focused {
                                            Stroke::new(1.5, p.accent)
                                        } else if is_open {
                                            Stroke::new(1.0, p.border)
                                        } else {
                                            Stroke::NONE
                                        };
                                        if fill != Color32::TRANSPARENT || stroke != Stroke::NONE {
                                            ui.painter().rect(
                                                rect,
                                                CornerRadius::same(5),
                                                fill,
                                                stroke,
                                                StrokeKind::Inside,
                                            );
                                        }
                                        let fg = if is_open || hovered {
                                            p.text
                                        } else {
                                            p.weak_text
                                        };
                                        let font = if is_open {
                                            fonts::semibold(12.0)
                                        } else {
                                            FontId::proportional(12.0)
                                        };
                                        let mut job = LayoutJob::single_section(
                                            note.file_name.clone(),
                                            TextFormat::simple(font, fg),
                                        );
                                        job.wrap = TextWrapping::truncate_at_width(
                                            (rect.width() - 16.0).max(20.0),
                                        );
                                        let galley = ui.fonts_mut(|f| f.layout_job(job));
                                        ui.painter().galley(
                                            Pos2::new(
                                                rect.left() + 8.0,
                                                rect.center().y - galley.size().y * 0.5,
                                            ),
                                            galley,
                                            fg,
                                        );
                                        let resp = resp
                                            .on_hover_text(note.path.display().to_string());
                                        resp.widget_info(|| {
                                            egui::WidgetInfo::selected(
                                                egui::WidgetType::SelectableLabel,
                                                true,
                                                is_open,
                                                format!("Folder file {}", note.file_name),
                                            )
                                        });
                                        if resp.clicked() {
                                            open_file_path = Some(note.path.clone());
                                        }
                                    }
                                });
                                if total_matching > MAX_SIDEBAR_FOLDER_FILES {
                                    let hidden = total_matching - MAX_SIDEBAR_FOLDER_FILES;
                                    ui.label(
                                        RichText::new(format!(
                                            "+{hidden} more file{} — filter to narrow",
                                            if hidden == 1 { "" } else { "s" }
                                        ))
                                        .size(11.0)
                                        .color(p.weak_text),
                                    );
                                }
                            }
                        } else {
                            ui.label(
                                RichText::new(
                                    "Open a folder to browse notes and index [[wikilink]] backlinks.",
                                )
                                .size(11.5)
                                .color(p.weak_text),
                            );
                        }

                        ui.add_space(4.0);
                        ui.separator();

                        // 2. Open Documents (compact, honest status indicators, zero left bar)
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("Open documents ({})", self.ws.tabs.len()))
                                    .font(fonts::semibold(12.5))
                                    .color(p.text),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if icons::button(
                                    ui,
                                    p,
                                    icons::Icon::Plus,
                                    Vec2::new(22.0, 22.0),
                                    true,
                                    &format!("New tab ({})", keys::label(keys::NEW_TAB)),
                                    "New tab",
                                )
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
                            let saved = tab.path.is_some();
                            let row_fill = if selected {
                                p.elevated
                            } else {
                                Color32::TRANSPARENT
                            };
                            let row_stroke = if selected {
                                Stroke::new(1.0, p.accent)
                            } else {
                                Stroke::NONE
                            };
                            egui::Frame::NONE
                                .fill(row_fill)
                                .stroke(row_stroke)
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::symmetric(8, 4))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        let (dot_rect, _) = ui.allocate_exact_size(
                                            Vec2::splat(8.0),
                                            Sense::hover(),
                                        );
                                        paint_sync_dot(ui.painter(), dot_rect.center(), p, dirty, saved, false);

                                        let text = if selected {
                                            RichText::new(&title)
                                                .font(fonts::semibold(12.5))
                                                .color(p.text)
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
                                                None => "Untitled draft".into(),
                                            });
                                        let aria = format!(
                                            "Open document: {title}{}",
                                            if dirty { ", modified" } else if saved { ", saved" } else { ", untitled draft" }
                                        );
                                        label_resp.widget_info(|| {
                                            egui::WidgetInfo::selected(
                                                egui::WidgetType::SelectableLabel,
                                                true,
                                                selected,
                                                &aria,
                                            )
                                        });
                                        if label_resp.clicked() {
                                            activate_tab = Some(tab.id);
                                        }
                                        if label_resp.middle_clicked() {
                                            close_tab = Some(tab.id);
                                        }

                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                let close_aria = format!("Close {title}");
                                                if icons::button(
                                                    ui,
                                                    p,
                                                    icons::Icon::Close,
                                                    Vec2::new(20.0, 20.0),
                                                    false,
                                                    "Close tab",
                                                    &close_aria,
                                                )
                                                .clicked()
                                                {
                                                    close_tab = Some(tab.id);
                                                }
                                                ui.label(
                                                    RichText::new(tab.eol.short())
                                                        .font(fonts::mono(10.5))
                                                        .color(p.weak_text),
                                                );
                                            },
                                        );
                                    });
                                });
                        }

                        // 3. Recent Files (compact, clutter-free)
                        ui.add_space(4.0);
                        ui.separator();
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("Recent files")
                                    .font(fonts::semibold(12.5))
                                    .color(p.text),
                            );
                            if !self.ws.settings.recent_files.is_empty() {
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("Clear")
                                                    .size(11.0)
                                                    .color(p.weak_text),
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
                            ui.label(
                                RichText::new("Opened or saved files will appear here.")
                                    .size(11.5)
                                    .color(p.weak_text),
                            );
                        } else {
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 4.0;
                                for path in &self.ws.settings.recent_files {
                                    let name = path
                                        .file_name()
                                        .map(|n| n.to_string_lossy().into_owned())
                                        .unwrap_or_else(|| path.display().to_string());
                                    let folder = path
                                        .parent()
                                        .map(|d| compact_parent_path(d, 30))
                                        .unwrap_or_default();
                                    let row_h = if folder.is_empty() { 24.0 } else { 38.0 };
                                    let (rect, resp) = ui.allocate_exact_size(
                                        Vec2::new(ui.available_width(), row_h),
                                        Sense::click(),
                                    );
                                    let hovered = resp.hovered();
                                    let focused = resp.has_focus();
                                    let fill = if resp.is_pointer_button_down_on() {
                                        p.control_active
                                    } else if hovered {
                                        p.control_hover
                                    } else {
                                        Color32::TRANSPARENT
                                    };
                                    let stroke = if focused {
                                        Stroke::new(1.5, p.accent)
                                    } else {
                                        Stroke::NONE
                                    };
                                    if fill != Color32::TRANSPARENT || stroke != Stroke::NONE {
                                        ui.painter().rect(
                                            rect,
                                            CornerRadius::same(5),
                                            fill,
                                            stroke,
                                            StrokeKind::Inside,
                                        );
                                    }
                                    let text_w = (rect.width() - 16.0).max(20.0);
                                    let mut name_job = LayoutJob::single_section(
                                        name.clone(),
                                        TextFormat::simple(FontId::proportional(12.0), p.text),
                                    );
                                    name_job.wrap = TextWrapping::truncate_at_width(text_w);
                                    let name_galley = ui.fonts_mut(|f| f.layout_job(name_job));
                                    if !folder.is_empty() {
                                        let mut folder_job = LayoutJob::single_section(
                                            folder.clone(),
                                            TextFormat::simple(
                                                FontId::proportional(10.5),
                                                p.weak_text,
                                            ),
                                        );
                                        folder_job.wrap = TextWrapping::truncate_at_width(text_w);
                                        let folder_galley =
                                            ui.fonts_mut(|f| f.layout_job(folder_job));
                                        let inner_gap = 2.0_f32;
                                        let total_h = name_galley.size().y
                                            + inner_gap
                                            + folder_galley.size().y;
                                        let top_y = rect.center().y - total_h * 0.5;
                                        ui.painter().galley(
                                            Pos2::new(rect.left() + 8.0, top_y),
                                            name_galley.clone(),
                                            p.text,
                                        );
                                        ui.painter().galley(
                                            Pos2::new(
                                                rect.left() + 8.0,
                                                top_y + name_galley.size().y + inner_gap,
                                            ),
                                            folder_galley,
                                            p.weak_text,
                                        );
                                    } else {
                                        ui.painter().galley(
                                            Pos2::new(
                                                rect.left() + 8.0,
                                                rect.center().y - name_galley.size().y * 0.5,
                                            ),
                                            name_galley,
                                            p.text,
                                        );
                                    }
                                    let resp = resp.on_hover_text(path.display().to_string());
                                    let aria = if folder.is_empty() {
                                        format!("Recent file {name}")
                                    } else {
                                        format!("Recent file {name} in {folder}")
                                    };
                                    resp.widget_info(|| {
                                        egui::WidgetInfo::labeled(
                                            egui::WidgetType::Button,
                                            true,
                                            &aria,
                                        )
                                    });
                                    if resp.clicked() {
                                        open_file_path = Some(path.clone());
                                    }
                                }
                            });
                        }
                    }

                    SidebarTab::Outline => {
                        let total_headings = self.doc_cache.headings.len();
                        ui.label(
                            RichText::new(if total_headings > 0 {
                                format!("Headings ({total_headings})")
                            } else {
                                "Headings".to_owned()
                            })
                            .font(fonts::semibold(12.5))
                            .color(p.text),
                        );

                        if total_headings == 0 {
                            ui.label(
                                RichText::new(
                                    "No Markdown headings in this document. Add # Heading lines to jump between sections.",
                                )
                                .size(11.5)
                                .color(p.weak_text),
                            );
                        } else {
                            for h in self.doc_cache.headings.iter().take(MAX_OUTLINE_HEADINGS) {
                                let indent = (h.level.saturating_sub(1) as f32) * 10.0;
                                ui.horizontal(|ui| {
                                    ui.add_space(indent);
                                    let btn_resp = ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(&h.title)
                                                    .font(if h.level == 1 {
                                                        fonts::semibold(12.0)
                                                    } else {
                                                        FontId::proportional(11.5)
                                                    })
                                                    .color(p.text),
                                            )
                                            .frame_when_inactive(false),
                                        )
                                        .on_hover_text(format!("Jump to line {}", h.line));
                                    if btn_resp.clicked() {
                                        jump_to_line = Some(h.line);
                                    }
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        ui.label(
                                            RichText::new(format!("L{}", h.line))
                                                .font(fonts::mono(10.5))
                                                .color(p.weak_text),
                                        );
                                    });
                                });
                            }
                            if total_headings > MAX_OUTLINE_HEADINGS {
                                let hidden = total_headings - MAX_OUTLINE_HEADINGS;
                                ui.label(
                                    RichText::new(format!(
                                        "+{hidden} more heading{}",
                                        if hidden == 1 { "" } else { "s" }
                                    ))
                                    .size(11.0)
                                    .color(p.weak_text),
                                );
                            }
                        }

                        ui.add_space(6.0);
                        ui.separator();
                        ui.label(
                            RichText::new(format!("Linked from ({})", backlinks.len()))
                                .font(fonts::semibold(12.5))
                                .color(p.text),
                        );
                        if backlinks.is_empty() {
                            ui.label(
                                RichText::new(if self.ws.settings.workspace_folder.is_some() {
                                    "No other notes in the open folder link to this document."
                                } else {
                                    "Open a folder workspace to discover [[wikilink]] backlinks."
                                })
                                .size(11.5)
                                .color(p.weak_text),
                            );
                        } else {
                            for (name, path) in backlinks {
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(name).size(12.0).color(p.accent_text),
                                        )
                                        .frame_when_inactive(false),
                                    )
                                    .on_hover_text(path.display().to_string())
                                    .clicked()
                                {
                                    open_file_path = Some(path);
                                }
                            }
                        }

                        if !self.doc_cache.wikilinks.is_empty() {
                            ui.add_space(6.0);
                            ui.separator();
                            ui.label(
                                RichText::new(format!(
                                    "Outgoing links ({})",
                                    self.doc_cache.wikilinks.len()
                                ))
                                .font(fonts::semibold(12.5))
                                .color(p.text),
                            );
                            for target in &self.doc_cache.wikilinks {
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(target)
                                                .size(12.0)
                                                .color(p.accent_text),
                                        )
                                        .frame_when_inactive(false),
                                    )
                                    .on_hover_text(format!("Open or draft note \"{target}\""))
                                    .clicked()
                                {
                                    follow_wiki = Some(target.clone());
                                }
                            }
                        }
                    }

                    SidebarTab::Info => {
                        ui.label(
                            RichText::new("Document inspector")
                                .font(fonts::semibold(12.5))
                                .color(p.text),
                        );
                        if let Some(tab) = self.ws.active_tab() {
                            let tab_id = tab.id;
                            let eol = tab.eol;
                            let enc = tab.encoding;
                            let lines = self.doc_cache.line_count;
                            let words = self.doc_cache.word_count;
                            let chars = self.doc_cache.char_count;
                            let encoded_bytes = tab.encoded_byte_len(lines);
                            let (line, col) = self.doc_cache.line_col(self.ws.selection.1);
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
                                .inner_margin(Margin::symmetric(10, 9))
                                .show(ui, |ui| {
                                    ui.set_min_width(ui.available_width());
                                    ui.spacing_mut().item_spacing.y = 6.0;

                                    inspector_row(
                                        ui,
                                        p,
                                        "State",
                                        integrity_label,
                                        integrity_color,
                                        false,
                                    );
                                    let pos_text = if sel_span > 0 {
                                        format!("Ln {line}, Col {col} ({sel_span} sel)")
                                    } else {
                                        format!("Ln {line}, Col {col}")
                                    };
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new("Cursor").size(11.5).color(p.weak_text),
                                        );
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                ui.spacing_mut().button_padding =
                                                    Vec2::new(0.0, 1.0);
                                                let cursor_resp = ui
                                                    .add(
                                                        egui::Button::new(
                                                            RichText::new(pos_text)
                                                                .font(fonts::mono(11.5))
                                                                .color(p.text),
                                                        )
                                                        .frame_when_inactive(false),
                                                    )
                                                    .on_hover_text("Go to line");
                                                cursor_resp.widget_info(|| {
                                                    egui::WidgetInfo::labeled(
                                                        egui::WidgetType::Button,
                                                        true,
                                                        "Go to line from cursor position",
                                                    )
                                                });
                                                if cursor_resp.clicked() {
                                                    trigger_goto = true;
                                                }
                                            },
                                        );
                                    });
                                    inspector_row(
                                        ui,
                                        p,
                                        "Structure",
                                        &format!(
                                            "{lines} line{} · {words} word{}",
                                            if lines == 1 { "" } else { "s" },
                                            if words == 1 { "" } else { "s" }
                                        ),
                                        p.text,
                                        true,
                                    );
                                    inspector_row(
                                        ui,
                                        p,
                                        "Volume",
                                        &format!(
                                            "{chars} char{} · {}",
                                            if chars == 1 { "" } else { "s" },
                                            human_size(encoded_bytes)
                                        ),
                                        p.text,
                                        true,
                                    );

                                    ui.separator();
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new("Encoding")
                                                .size(11.5)
                                                .color(p.weak_text),
                                        );
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                ui.menu_button(
                                                    RichText::new(enc.label()).size(11.5),
                                                    |ui| {
                                                        for candidate in TextEncoding::ALL {
                                                            if ui
                                                                .radio(
                                                                    candidate == enc,
                                                                    candidate.label(),
                                                                )
                                                                .clicked()
                                                            {
                                                                ui.close();
                                                                change_enc =
                                                                    Some((tab_id, candidate));
                                                            }
                                                        }
                                                    },
                                                );
                                            },
                                        );
                                    });
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new("Endings")
                                                .size(11.5)
                                                .color(p.weak_text),
                                        );
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                ui.menu_button(
                                                    RichText::new(eol.label()).size(11.5),
                                                    |ui| {
                                                        for candidate in LineEnding::ALL {
                                                            if ui
                                                                .radio(
                                                                    candidate == eol,
                                                                    candidate.label(),
                                                                )
                                                                .clicked()
                                                            {
                                                                ui.close();
                                                                change_eol =
                                                                    Some((tab_id, candidate));
                                                            }
                                                        }
                                                    },
                                                );
                                            },
                                        );
                                    });

                                    if let Some(path) = &tab.path {
                                        ui.separator();
                                        let full = path.display().to_string();
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new("Location")
                                                    .size(11.5)
                                                    .color(p.weak_text),
                                            );
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    if icons::button(
                                                        ui,
                                                        p,
                                                        icons::Icon::Copy,
                                                        Vec2::new(20.0, 20.0),
                                                        false,
                                                        "Copy full file path",
                                                        "Copy full file path",
                                                    )
                                                    .clicked()
                                                    {
                                                        copy_path_text = Some(full.clone());
                                                    }
                                                },
                                            );
                                        });
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&full)
                                                    .font(fonts::mono(10.5))
                                                    .color(p.weak_text),
                                            )
                                            .wrap(),
                                        );
                                    }
                                });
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
        if let Some(path) = open_file_path {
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
        if let Some(target) = follow_wiki {
            self.ws.open_wikilink(&target);
        }
        if open_folder_btn {
            self.run_command(StudioCommand::OpenFolder);
        }
        if close_folder_btn {
            self.run_command(StudioCommand::CloseFolder);
        }
        if let Some(path_text) = copy_path_text {
            ui.ctx().copy_text(path_text);
            self.ws.status = "Copied file path to clipboard.".into();
        }
    }

    // ----- live markdown split preview -----------------------------------

    fn markdown_preview_panel(&mut self, ui: &mut egui::Ui) {
        let p = palette::for_dark(ui.visuals().dark_mode);
        let (title, source) = self
            .ws
            .active_tab()
            .map(|t| (t.title(), t.text.clone()))
            .unwrap_or_default();
        let blocks = self.doc_cache.md_blocks(&source).to_vec();
        let mut follow_wiki: Option<String> = None;
        let mut jump_line: Option<usize> = None;
        let mut copied_code = false;
        let mut close_preview = false;

        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("Preview · {title}"))
                    .font(fonts::semibold(12.5))
                    .color(p.text),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if icons::button(
                    ui,
                    p,
                    icons::Icon::Close,
                    Vec2::new(22.0, 22.0),
                    false,
                    &format!("Close preview ({})", keys::label(keys::TOGGLE_PREVIEW)),
                    "Close Markdown preview",
                )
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
                            "Write Markdown headings, lists, code fences, or [[WikiLinks]] to preview them live.",
                        )
                        .size(13.0)
                        .color(p.weak_text),
                    );
                }
                for (block_idx, block) in blocks.iter().enumerate() {
                    match block {
                        MdBlock::Heading { level, line, spans } => {
                            let size = match level {
                                1 => 20.5,
                                2 => 17.0,
                                3 => 15.0,
                                _ => 13.5,
                            };
                            if block_idx > 0 {
                                ui.add_space(if *level <= 2 { 10.0 } else { 6.0 });
                            }
                            let resp = ui.horizontal_wrapped(|ui| {
                                render_spans(ui, p, spans, size, true, &mut follow_wiki);
                            });
                            if resp
                                .response
                                .interact(Sense::click())
                                .on_hover_text(format!("Jump to line {line}"))
                                .clicked()
                            {
                                jump_line = Some(*line);
                            }
                            if *level <= 2 {
                                ui.separator();
                            }
                        }
                        MdBlock::Paragraph(spans) => {
                            render_spans(ui, p, spans, 13.5, false, &mut follow_wiki);
                        }
                        MdBlock::Quote(spans) => {
                            // Full-bordered tinted editorial quote (no banned left vertical bar)
                            egui::Frame::NONE
                                .fill(p.elevated)
                                .stroke(Stroke::new(1.0, p.border))
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::symmetric(12, 8))
                                .show(ui, |ui| {
                                    ui.set_min_width(ui.available_width());
                                    render_spans_italic(ui, p, spans, 13.0, &mut follow_wiki);
                                });
                        }
                        MdBlock::BulletItem(spans) => {
                            ui.horizontal_top(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                ui.add_space(2.0);
                                let (dot_rect, _) =
                                    ui.allocate_exact_size(Vec2::new(10.0, 18.0), Sense::hover());
                                icons::paint(
                                    ui.painter(),
                                    Rect::from_center_size(dot_rect.center(), Vec2::splat(10.0)),
                                    icons::Icon::BulletDot,
                                    p.accent,
                                );
                                ui.vertical(|ui| {
                                    render_spans(ui, p, spans, 13.5, false, &mut follow_wiki);
                                });
                            });
                        }
                        MdBlock::TaskItem { checked, spans } => {
                            ui.horizontal_top(|ui| {
                                ui.spacing_mut().item_spacing.x = 7.0;
                                let (box_rect, _) =
                                    ui.allocate_exact_size(Vec2::new(16.0, 18.0), Sense::hover());
                                icons::paint(
                                    ui.painter(),
                                    Rect::from_center_size(box_rect.center(), Vec2::splat(15.0)),
                                    icons::Icon::CheckBox { checked: *checked },
                                    if *checked { p.ok_dot } else { p.control_border },
                                );
                                ui.vertical(|ui| {
                                    render_spans(ui, p, spans, 13.5, false, &mut follow_wiki);
                                });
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
                                    ui.horizontal(|ui| {
                                        if !lang.is_empty() {
                                            ui.label(
                                                RichText::new(lang)
                                                    .font(fonts::mono_bold(10.5))
                                                    .color(p.accent_text),
                                            );
                                        }
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                if icons::button(
                                                    ui,
                                                    p,
                                                    icons::Icon::Copy,
                                                    Vec2::new(22.0, 20.0),
                                                    false,
                                                    "Copy code block",
                                                    "Copy code block",
                                                )
                                                .clicked()
                                                {
                                                    ui.ctx().copy_text(code.clone());
                                                    copied_code = true;
                                                }
                                            },
                                        );
                                    });
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(code)
                                                .font(fonts::mono(12.5))
                                                .color(p.editor_text),
                                        )
                                        .selectable(true)
                                        .wrap(),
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
        if copied_code {
            self.ws.status = "Copied code block to clipboard.".into();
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
                            p.canvas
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
                                    let (dot, _) =
                                        ui.allocate_exact_size(Vec2::splat(7.0), Sense::hover());
                                    ui.painter().circle_filled(dot.center(), 3.2, p.accent);
                                }
                                let text = if selected {
                                    RichText::new(&title)
                                        .font(fonts::semibold(13.0))
                                        .color(p.text)
                                } else {
                                    RichText::new(&title).size(13.0).color(p.weak_text)
                                };
                                let response = ui
                                    .add(
                                        egui::Button::selectable(selected, text)
                                            .frame_when_inactive(false),
                                    )
                                    .on_hover_text(match &tab.path {
                                        Some(path) => path.display().to_string(),
                                        None => "Untitled draft".into(),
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
                                let close_name = format!("Close {title}");
                                let close_btn = icons::button(
                                    ui,
                                    p,
                                    icons::Icon::Close,
                                    Vec2::new(20.0, 20.0),
                                    false,
                                    &format!("Close tab ({})", keys::label(keys::CLOSE_TAB)),
                                    &close_name,
                                );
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
                    let plus = icons::button(
                        ui,
                        p,
                        icons::Icon::Plus,
                        Vec2::new(24.0, 24.0),
                        false,
                        &format!("New tab ({})", keys::label(keys::NEW_TAB)),
                        "New tab",
                    );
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
        let mut do_replace_step = false;
        let mut do_replace_all = false;
        let mut refocus_replace = false;
        let label_col_w = 56.0_f32;

        ui.horizontal_wrapped(|ui| {
            let find_label = if narrow {
                ui.label(RichText::new("Find").font(fonts::semibold(12.5)))
            } else {
                ui.allocate_ui_with_layout(
                    Vec2::new(label_col_w, 22.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.set_min_width(label_col_w);
                        ui.label(RichText::new("Find").font(fonts::semibold(12.5)))
                    },
                )
                .inner
            };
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
                ui.input_mut(|i| {
                    i.consume_key(
                        if backwards {
                            egui::Modifiers::SHIFT
                        } else {
                            egui::Modifiers::NONE
                        },
                        Key::Enter,
                    );
                });
                self.ws.find_step(!backwards);
                self.scroll_to_selection = true;
                response.request_focus();
            }
            if icons::button(
                ui,
                p,
                icons::Icon::ChevronUp,
                Vec2::new(26.0, 24.0),
                true,
                &format!("Find previous ({})", keys::label(keys::FIND_PREVIOUS)),
                "Find previous",
            )
            .clicked()
            {
                self.ws.find_step(false);
                self.scroll_to_selection = true;
            }
            if icons::button(
                ui,
                p,
                icons::Icon::ChevronDown,
                Vec2::new(26.0, 24.0),
                true,
                &format!("Find next ({})", keys::label(keys::FIND_NEXT)),
                "Find next",
            )
            .clicked()
            {
                self.ws.find_step(true);
                self.scroll_to_selection = true;
            }
            studio_checkbox(ui, p, &mut self.ws.find.options.match_case, "Match case");
            studio_checkbox(ui, p, &mut self.ws.find.options.whole_word, "Whole word");
            studio_checkbox(ui, p, &mut self.ws.find.options.wrap_around, "Wrap");
            if let Some(tab) = self.ws.active_tab()
                && !self.ws.find.needle.is_empty()
            {
                let n = self.doc_cache.match_count(
                    tab.id,
                    tab.revision,
                    &tab.text,
                    &self.ws.find.needle,
                    self.ws.find.options,
                );
                let (badge_text, badge_color) = if n == 0 {
                    ("No matches".to_string(), p.warn_text)
                } else {
                    (
                        format!("{n} match{}", if n == 1 { "" } else { "es" }),
                        p.accent_text,
                    )
                };
                ui.label(
                    RichText::new(badge_text)
                        .font(fonts::mono(12.0))
                        .color(badge_color),
                );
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
            if icons::button(
                ui,
                p,
                icons::Icon::Close,
                Vec2::new(24.0, 24.0),
                true,
                "Close find bar (Esc)",
                "Close find bar",
            )
            .clicked()
            {
                self.ws.find.visible = false;
                self.focus_editor = true;
            }
        });
        if self.ws.find.replace_visible {
            let replace_id = Id::new("notestrike-replace-input");
            ui.horizontal_wrapped(|ui| {
                let label = if narrow {
                    ui.label(RichText::new("Replace").font(fonts::semibold(12.5)))
                } else {
                    ui.allocate_ui_with_layout(
                        Vec2::new(label_col_w, 22.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.set_min_width(label_col_w);
                            ui.label(RichText::new("Replace").font(fonts::semibold(12.5)))
                        },
                    )
                    .inner
                };
                let replace_resp = ui
                    .add(
                        egui::TextEdit::singleline(&mut self.ws.find.replacement)
                            .id(replace_id)
                            .desired_width(field_width)
                            .hint_text("Replacement text…"),
                    )
                    .labelled_by(label.id);
                if replace_resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    let shift = ui.input(|i| i.modifiers.shift);
                    ui.input_mut(|i| {
                        i.consume_key(
                            if shift {
                                egui::Modifiers::SHIFT
                            } else {
                                egui::Modifiers::NONE
                            },
                            Key::Enter,
                        );
                    });
                    if shift {
                        do_replace_all = true;
                    } else {
                        do_replace_step = true;
                    }
                    refocus_replace = true;
                }
                if ui.button("Replace").clicked() {
                    do_replace_step = true;
                }
                if ui.button("Replace all").clicked() {
                    do_replace_all = true;
                }
            });
            if refocus_replace {
                ui.ctx().memory_mut(|m| m.request_focus(replace_id));
            }
        }
        if do_replace_step {
            self.replace_step_with_undo(ui.ctx());
            self.scroll_to_selection = true;
            if refocus_replace {
                self.focus_editor = false;
            }
        }
        if do_replace_all {
            self.replace_all_with_undo(ui.ctx());
            if refocus_replace {
                self.focus_editor = false;
            }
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
            icons::inline(ui, icons::Icon::Warning, 16.0, p.warn_icon);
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
            let count = tab.invalid_sequences;
            ui.horizontal_wrapped(|ui| {
                notice(
                    ui,
                    format!(
                        "{count} byte sequence{} could not be decoded as {} and {} shown as \u{FFFD}{}. Saving would replace {} permanently.",
                        if count == 1 { "" } else { "s" },
                        enc.label(),
                        if count == 1 { "is" } else { "are" },
                        tab.first_invalid_offset
                            .map(|o| format!(" (first at byte {o})"))
                            .unwrap_or_default(),
                        if count == 1 { "it" } else { "them" }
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

    fn editor(&mut self, ui: &mut egui::Ui, zoom_scale: f32, ui_zoom: f32) {
        let ctx = ui.ctx().clone();
        let p = palette::for_dark(ui.visuals().dark_mode);
        let editor_scale = zoom_scale / ui_zoom;
        let font = FontId::monospace(BASE_FONT_SIZE * editor_scale);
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
            let mut state = TextEditState::load(&ctx, id).unwrap_or_default();
            state.cursor.set_char_range(Some(CCursorRange::two(
                CCursor::new(range.start),
                CCursor::new(range.end),
            )));
            state.store(&ctx, id);
            scroll_now = true;
        }

        let total_lines = self.doc_cache.line_count.max(1);
        let digits = total_lines.max(99).to_string().len();
        let max_gutter_font = 88.0 / (digits as f32 * 0.64);
        let gutter_font_size =
            ((BASE_FONT_SIZE - 1.5).max(10.0) * editor_scale).min(max_gutter_font);
        let gutter_font = FontId::monospace(gutter_font_size);
        let gutter_active_font = fonts::mono_bold(gutter_font_size);
        let gutter_width = if show_gutter {
            ((digits as f32 * gutter_font.size * 0.62) + 22.0)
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
        let cache = &mut self.doc_cache;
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

                if output.response.changed() {
                    cache.ensure(tab_id, tab.revision.wrapping_add(1), &tab.text);
                }

                let edit_rect = output.response.rect;
                let clip = ui.clip_rect();
                let active_cursor = output
                    .cursor_range
                    .map(|r| r.primary)
                    .unwrap_or_else(|| CCursor::new(0));
                let active_line = cache.line_col(usize::from(active_cursor.index)).0;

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

                    for (idx_0, &char_start) in cache.line_starts.iter().enumerate() {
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
                        let is_active = line_no == active_line;
                        // WCAG AA: active gutter numeral uses p.accent_text (>= 4.5:1)
                        let (num_color, num_font) = if is_active {
                            (p.accent_text, gutter_active_font.clone())
                        } else {
                            (p.gutter_text, gutter_font.clone())
                        };
                        ui.painter().text(
                            Pos2::new(g_right - 9.0, line_rect.center().y),
                            Align2::RIGHT_CENTER,
                            line_no.to_string(),
                            num_font,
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
        let mut ctx_action: Option<EditorContextAction> = None;
        response.context_menu(|ui| {
            if ui
                .add(egui::Button::new("Undo").shortcut_text(keys::label(keys::UNDO)))
                .clicked()
            {
                ui.close();
                ctx_action = Some(EditorContextAction::Undo);
            }
            if ui
                .add(egui::Button::new("Redo").shortcut_text(keys::label(keys::REDO)))
                .clicked()
            {
                ui.close();
                ctx_action = Some(EditorContextAction::Redo);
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
                    ctx_action = Some(EditorContextAction::Clipboard(op));
                }
            }
            if ui
                .add(egui::Button::new("Select all").shortcut_text(keys::label(keys::SELECT_ALL)))
                .clicked()
            {
                ui.close();
                ctx_action = Some(EditorContextAction::SelectAll);
            }
            ui.separator();
            if ui
                .add(egui::Button::new("Find…").shortcut_text(keys::label(keys::FIND)))
                .clicked()
            {
                ui.close();
                ctx_action = Some(EditorContextAction::Find);
            }
            if ui
                .add(egui::Button::new("Go to line…").shortcut_text(keys::label(keys::GO_TO_LINE)))
                .clicked()
            {
                ui.close();
                ctx_action = Some(EditorContextAction::GoToLine);
            }
        });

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

        match ctx_action {
            Some(EditorContextAction::Undo) => self.undo_redo(&ctx, false),
            Some(EditorContextAction::Redo) => self.undo_redo(&ctx, true),
            Some(EditorContextAction::Clipboard(op)) => self.clipboard_request = Some(op),
            Some(EditorContextAction::SelectAll) => {
                let end = self.doc_cache.char_count;
                self.ws.selection_request = Some((tab_id, 0..end));
            }
            Some(EditorContextAction::Find) => self.ws.show_find(false),
            Some(EditorContextAction::GoToLine) => self.run_command(StudioCommand::GoToLine),
            None => {}
        }

        // Genuinely interactive, non-focus-stealing quick-start card on a single
        // pristine tab (replaces static painter.text() and banned left bar).
        if is_pristine
            && self.ws.tabs.len() == 1
            && self.ws.current_prompt().is_none()
            && !self.palette_open
            && outer_rect.width() >= 440.0
            && outer_rect.height() >= 240.0
        {
            self.empty_quick_actions(&ctx, outer_rect, p);
        }
    }

    fn empty_quick_actions(&mut self, ctx: &egui::Context, outer: Rect, p: &palette::Palette) {
        let card_w = 304.0_f32.min(outer.width() - 40.0);
        let card_h = 132.0;
        let pos = Pos2::new(
            outer.right() - card_w - 20.0,
            outer.bottom() - card_h - 18.0,
        );
        let mut trigger: Option<EmptyQuickAction> = None;

        egui::Area::new(Id::new("notestrike-empty-quick-actions"))
            .fixed_pos(pos)
            .interactable(true)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(p.elevated)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(CornerRadius::same(8))
                    .shadow(Shadow {
                        offset: [0, 6],
                        blur: 16,
                        spread: 0,
                        color: p.shadow,
                    })
                    .inner_margin(Margin::symmetric(14, 12))
                    .show(ui, |ui| {
                        ui.set_width(card_w - 28.0);
                        ui.spacing_mut().item_spacing.y = 6.0;
                        ui.label(
                            RichText::new("Start typing, drop a file, or jump in")
                                .font(fonts::semibold(12.5))
                                .color(p.text),
                        );
                        ui.add_space(2.0);
                        let rows = [
                            (
                                icons::Icon::File,
                                "Open file…",
                                keys::label(keys::OPEN),
                                EmptyQuickAction::OpenFile,
                            ),
                            (
                                icons::Icon::Folder,
                                "Open folder workspace…",
                                keys::label(keys::OPEN_FOLDER),
                                EmptyQuickAction::OpenFolder,
                            ),
                            (
                                icons::Icon::Command,
                                "Command palette",
                                keys::label(keys::COMMAND_PALETTE),
                                EmptyQuickAction::CommandPalette,
                            ),
                        ];
                        for (icon, label, shortcut, action) in rows {
                            let row_w = ui.available_width();
                            let (rect, resp) =
                                ui.allocate_exact_size(Vec2::new(row_w, 26.0), Sense::click());
                            let hovered = resp.hovered();
                            let fill = if resp.is_pointer_button_down_on() {
                                p.control_active
                            } else if hovered {
                                p.control_hover
                            } else {
                                p.control
                            };
                            let stroke = if hovered || resp.has_focus() {
                                Stroke::new(1.2, p.accent)
                            } else {
                                Stroke::new(1.0, p.control_border)
                            };
                            ui.painter().rect(
                                rect,
                                CornerRadius::same(5),
                                fill,
                                stroke,
                                StrokeKind::Inside,
                            );
                            icons::paint(
                                ui.painter(),
                                Rect::from_center_size(
                                    Pos2::new(rect.left() + 14.0, rect.center().y),
                                    Vec2::splat(13.0),
                                ),
                                icon,
                                if hovered { p.accent_text } else { p.weak_text },
                            );
                            ui.painter().text(
                                Pos2::new(rect.left() + 27.0, rect.center().y),
                                Align2::LEFT_CENTER,
                                label,
                                FontId::proportional(12.0),
                                p.text,
                            );
                            ui.painter().text(
                                Pos2::new(rect.right() - 8.0, rect.center().y),
                                Align2::RIGHT_CENTER,
                                &shortcut,
                                fonts::mono(10.5),
                                p.weak_text,
                            );
                            resp.widget_info(|| {
                                egui::WidgetInfo::labeled(
                                    egui::WidgetType::Button,
                                    true,
                                    format!("{label} ({shortcut})"),
                                )
                            });
                            if resp.clicked() {
                                trigger = Some(action);
                            }
                        }
                    });
            });

        match trigger {
            Some(EmptyQuickAction::OpenFile) => self.run_command(StudioCommand::OpenFile),
            Some(EmptyQuickAction::OpenFolder) => self.run_command(StudioCommand::OpenFolder),
            Some(EmptyQuickAction::CommandPalette) => self.open_command_palette(),
            None => {}
        }
    }

    // ----- bottom telemetry status bar -----------------------------------

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let Some(tab) = self.ws.active_tab() else {
            return;
        };
        let p = palette::for_dark(ui.visuals().dark_mode);
        let width = ui.available_width();
        let (line, col) = self.doc_cache.line_col(self.ws.selection.1);
        let sel_chars = self.ws.selection.1.saturating_sub(self.ws.selection.0);
        let lines = self.doc_cache.line_count;
        let words = self.doc_cache.word_count;
        let chars = self.doc_cache.char_count;
        let dirty = tab.is_dirty();
        let saved = tab.path.is_some();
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

            ui.menu_button(RichText::new(eol.short()).font(fonts::mono(11.5)), |ui| {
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
                    RichText::new(format!("{}%", self.ws.settings.zoom_percent))
                        .font(fonts::mono(11.5)),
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
                    format!(
                        "{sel_chars} sel · {chars} char{}",
                        if chars == 1 { "" } else { "s" }
                    )
                } else {
                    format!(
                        "{lines} line{} · {words} word{}",
                        if lines == 1 { "" } else { "s" },
                        if words == 1 { "" } else { "s" }
                    )
                };
                ui.label(
                    RichText::new(count_label)
                        .font(fonts::mono(11.5))
                        .color(p.weak_text),
                );
            }

            ui.separator();
            if ui
                .add(
                    egui::Button::new(
                        RichText::new(format!("Ln {line}, Col {col}")).font(fonts::mono(11.5)),
                    )
                    .frame_when_inactive(false),
                )
                .on_hover_text(format!("Go to line ({})", keys::label(keys::GO_TO_LINE)))
                .clicked()
            {
                open_goto = true;
            }

            ui.separator();
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                paint_sync_dot(ui.painter(), dot_rect.center(), p, dirty, saved, has_issue);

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
                ui.add(
                    egui::Label::new(RichText::new(headline).size(12.0).color(p.weak_text))
                        .truncate(),
                );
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
                command: StudioCommand::CloseFolder,
                label: "Close folder workspace",
                category: "File",
                shortcut: String::new(),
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
                label: "Zoom in",
                category: "View",
                shortcut: label(keys::ZOOM_IN),
            },
            PaletteItem {
                command: StudioCommand::ZoomOut,
                label: "Zoom out",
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
                label: "Theme: Warm Paper (Light)",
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
                command: StudioCommand::SetEol(LineEnding::Cr),
                label: "Line endings: Classic Mac (CR)",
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
                command: StudioCommand::SetEncoding(TextEncoding::Utf16Be),
                label: "Encoding: Save as UTF-16 BE",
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
        let viewport = ctx.content_rect();
        // Account for Modal's 32px horizontal window_margin so outer frame stays in viewport.
        let modal_w = (viewport.width() - 56.0).clamp(210.0, 520.0);
        let list_h = (viewport.height() - 165.0).clamp(80.0, 300.0);

        // Consume arrow/page/enter keys before TextEdit renders so egui's
        // directional focus navigation never pulls focus out of the search box.
        if !filtered.is_empty() {
            let len = filtered.len();
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowDown)) {
                self.palette_selected = (self.palette_selected + 1) % len;
                self.palette_scroll_to_selected = true;
                self.palette_focus_input = true;
            }
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowUp)) {
                self.palette_selected = (self.palette_selected + len - 1) % len;
                self.palette_scroll_to_selected = true;
                self.palette_focus_input = true;
            }
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::PageDown)) {
                self.palette_selected = (self.palette_selected + 6).min(len - 1);
                self.palette_scroll_to_selected = true;
                self.palette_focus_input = true;
            }
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::PageUp)) {
                self.palette_selected = self.palette_selected.saturating_sub(6);
                self.palette_scroll_to_selected = true;
                self.palette_focus_input = true;
            }
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter))
                && let Some(item) = filtered.get(self.palette_selected)
            {
                chosen = Some(item.command);
            }
        }

        let palette_id = Id::new("notestrike-command-palette");
        let modal = egui::Modal::new(palette_id)
            .area(egui::Modal::default_area(palette_id).fade_in(false))
            .backdrop_color(Color32::from_black_alpha(135))
            .frame(modal_frame(p))
            .show(ctx, |ui| {
                ui.set_width(modal_w);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Command palette")
                            .font(fonts::semibold(13.5))
                            .color(p.text),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new("Esc to close").size(11.5).color(p.weak_text));
                    });
                });
                ui.add_space(4.0);
                let input = ui.add(
                    egui::TextEdit::singleline(&mut self.palette_query)
                        .id(Id::new("notestrike-palette-input"))
                        .desired_width(f32::INFINITY)
                        .hint_text("Type a command (save, encoding, wrap, sidebar, theme)…"),
                );
                input.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::TextEdit, true, "Filter commands")
                });
                if self.palette_focus_input || !input.has_focus() {
                    input.request_focus();
                    self.palette_focus_input = false;
                }
                if input.changed() {
                    self.palette_selected = 0;
                    self.palette_scroll_to_selected = true;
                }

                let pointer_moved = ui.input(|i| i.pointer.delta() != Vec2::ZERO);
                let scroll_now = std::mem::take(&mut self.palette_scroll_to_selected);

                ui.add_space(6.0);
                egui::ScrollArea::vertical()
                    .id_salt("notestrike-palette-scroll")
                    .max_height(list_h)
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
                                    ui.set_min_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 8.0;
                                        // Fixed-width category column keeps all command titles aligned.
                                        ui.allocate_ui_with_layout(
                                            Vec2::new(52.0, 18.0),
                                            Layout::left_to_right(Align::Center),
                                            |ui| {
                                                ui.set_min_width(52.0);
                                                ui.label(
                                                    RichText::new(item.category)
                                                        .font(fonts::semibold(11.0))
                                                        .color(p.accent_text),
                                                );
                                            },
                                        );
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(item.label).size(13.0).color(p.text),
                                            )
                                            .truncate(),
                                        );
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                if !item.shortcut.is_empty() {
                                                    ui.label(
                                                        RichText::new(&item.shortcut)
                                                            .font(fonts::mono(11.0))
                                                            .color(p.weak_text),
                                                    );
                                                }
                                            },
                                        );
                                    });
                                });
                            if scroll_now && active {
                                row.response.scroll_to_me(None);
                            }
                            let click = row.response.interact(Sense::click());
                            click.widget_info(|| {
                                egui::WidgetInfo::selected(
                                    egui::WidgetType::SelectableLabel,
                                    true,
                                    active,
                                    format!("{}: {}", item.category, item.label),
                                )
                            });
                            if pointer_moved && click.hovered() {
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

        // Clamp modal inner width strictly inside viewport (accounting for 32px
        // Modal window_margin + 24px breathing room) so 420x600 and 360x300
        // viewports never clip any dialog horizontally or vertically.
        let viewport = ctx.content_rect();
        let modal_w = (viewport.width() - 56.0).clamp(210.0, 470.0);
        let max_scroll_h = (viewport.height() - 185.0).clamp(64.0, 340.0);

        let prompt_id = Id::new("notestrike-prompt");
        let modal = egui::Modal::new(prompt_id)
            .area(egui::Modal::default_area(prompt_id).fade_in(false))
            .backdrop_color(Color32::from_black_alpha(135))
            .frame(modal_frame(p))
            .show(ctx, |ui| {
            ui.set_max_width(modal_w);
            ui.set_min_width(modal_w.min(260.0));
            let mut primary_enabled = true;

            let buttons: Vec<(&str, Answer)> = match &prompt {
                Prompt::UnsavedTab { tab } => {
                    ui.heading("Unsaved changes");
                    ui.add_space(4.0);
                    ui.add(
                        egui::Label::new(format!(
                            "Save changes to \"{}\" before closing?",
                            title_of(&self.ws, *tab)
                        ))
                        .wrap(),
                    );
                    vec![
                        ("Save", Answer::Save),
                        ("Don't save", Answer::DontSave),
                        ("Cancel", Answer::Cancel),
                    ]
                }
                Prompt::UnsavedOnQuit { tabs } => {
                    ui.heading("Unsaved changes");
                    ui.add_space(4.0);
                    let n = tabs.len();
                    ui.add(
                        egui::Label::new(format!(
                            "{n} document{} {} unsaved changes:",
                            if n == 1 { "" } else { "s" },
                            if n == 1 { "has" } else { "have" }
                        ))
                        .wrap(),
                    );
                    ui.add_space(4.0);
                    egui::ScrollArea::vertical()
                        .id_salt("notestrike-unsaved-quit-scroll")
                        .max_height(max_scroll_h.min(140.0))
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.set_max_width((modal_w - 8.0).max(200.0));
                            for id in tabs {
                                ui.horizontal(|ui| {
                                    ui.add_space(6.0);
                                    icons::inline(ui, icons::Icon::BulletDot, 10.0, p.accent);
                                    ui.add(egui::Label::new(title_of(&self.ws, *id)).truncate());
                                });
                            }
                        });
                    vec![
                        ("Save all", Answer::SaveAll),
                        ("Don't save", Answer::DiscardAll),
                        ("Cancel", Answer::Cancel),
                    ]
                }
                Prompt::ChangedOnDisk { save } => {
                    ui.heading("File changed on disk");
                    ui.add_space(4.0);
                    ui.add(
                        egui::Label::new(format!(
                            "{} was changed or removed by another program after you opened it. Overwrite it with your version, save your version under a new name, or cancel.",
                            title_of(&self.ws, save.tab)
                        ))
                        .wrap(),
                    );
                    vec![
                        ("Overwrite", Answer::Overwrite),
                        ("Save as…", Answer::SaveAs),
                        ("Cancel", Answer::Cancel),
                    ]
                }
                Prompt::LossySave { save } => {
                    let tab = self.ws.tab(save.tab);
                    let count = tab.map_or(0, |t| t.invalid_sequences);
                    ui.heading("Undecodable bytes");
                    ui.add_space(4.0);
                    ui.add(
                        egui::Label::new(format!(
                            "{} contains {count} byte sequence{} that could not be decoded as {}. {} shown as \u{FFFD}, and saving writes \u{FFFD} in {} place permanently.\n\nTo keep the original bytes, cancel and use File > Reopen with encoding.",
                            title_of(&self.ws, save.tab),
                            if count == 1 { "" } else { "s" },
                            tab.map_or("UTF-8", |t| t.encoding.label()),
                            if count == 1 { "It is" } else { "They are" },
                            if count == 1 { "its" } else { "their" }
                        ))
                        .wrap(),
                    );
                    vec![
                        ("Save anyway", Answer::SaveAnyway),
                        ("Save as…", Answer::SaveAs),
                        ("Cancel", Answer::Cancel),
                    ]
                }
                Prompt::Unrepresentable { details, .. } => {
                    ui.heading("Characters cannot be saved");
                    ui.add_space(4.0);
                    ui.add(egui::Label::new(format!("{details}. Nothing was written.")).wrap());
                    vec![
                        ("Save as UTF-8", Answer::UseUtf8),
                        ("Cancel", Answer::Cancel),
                    ]
                }
                Prompt::ReadOnly { save } => {
                    ui.heading("Read-only file");
                    ui.add_space(4.0);
                    ui.add(
                        egui::Label::new(format!(
                            "{} is read-only. Save your changes under a new name?",
                            title_of(&self.ws, save.tab)
                        ))
                        .wrap(),
                    );
                    vec![("Save as…", Answer::SaveAs), ("Cancel", Answer::Cancel)]
                }
                Prompt::LargeFile { path, size } => {
                    ui.heading("Large file");
                    ui.add_space(4.0);
                    ui.add(
                        egui::Label::new(format!(
                            "{} is {}. NoteStrike keeps the whole file in memory, so editing may be slow.",
                            path.display(),
                            human_size(*size)
                        ))
                        .wrap(),
                    );
                    vec![
                        ("Open anyway", Answer::OpenAnyway),
                        ("Cancel", Answer::Cancel),
                    ]
                }
                Prompt::ConfirmReload { tab, encoding } => {
                    ui.heading("Discard unsaved changes?");
                    ui.add_space(4.0);
                    ui.add(
                        egui::Label::new(format!(
                            "Reloading {}{} discards your unsaved changes.",
                            title_of(&self.ws, *tab),
                            encoding
                                .map(|e| format!(" as {}", e.label()))
                                .unwrap_or_default()
                        ))
                        .wrap(),
                    );
                    vec![("Reload", Answer::Reload), ("Cancel", Answer::Cancel)]
                }
                Prompt::Recovery { orphans } => {
                    let has_unsaved = orphans.iter().any(|o| o.entry.text.is_some());
                    ui.heading(if has_unsaved {
                        "Recover unsaved work"
                    } else {
                        "Reopen previous documents"
                    });
                    ui.add_space(4.0);
                    ui.add(
                        egui::Label::new(if has_unsaved {
                            "NoteStrike did not close normally last time. These documents can be recovered:"
                        } else {
                            "NoteStrike did not close normally last time. These documents were open:"
                        })
                        .wrap(),
                    );
                    ui.add_space(4.0);
                    egui::ScrollArea::vertical()
                        .id_salt("notestrike-recovery-scroll")
                        .max_height(max_scroll_h.min(180.0))
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.set_max_width((modal_w - 8.0).max(200.0));
                            for orphan in orphans {
                                let e = &orphan.entry;
                                let kind = if e.text.is_some() {
                                    "unsaved changes"
                                } else {
                                    "reopen"
                                };
                                let path_max_chars =
                                    ((modal_w - 22.0) / 6.3).floor().clamp(24.0, 56.0) as usize;
                                let (display_location, full_location) = match e.path.as_deref() {
                                    Some(path) => {
                                        let full = path.display().to_string();
                                        let compact = path
                                            .parent()
                                            .filter(|dir| !dir.as_os_str().is_empty())
                                            .map(|dir| compact_parent_path(dir, path_max_chars))
                                            .unwrap_or_else(|| {
                                                compact_parent_path(path, path_max_chars)
                                            });
                                        (compact, full)
                                    }
                                    None => ("not saved yet".into(), "not saved yet".into()),
                                };
                                ui.horizontal(|ui| {
                                    icons::inline(ui, icons::Icon::BulletDot, 10.0, p.accent);
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(format!("{} ({kind})", e.title))
                                                .font(fonts::semibold(12.5))
                                                .color(p.text),
                                        )
                                        .truncate(),
                                    );
                                });
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&display_location)
                                            .font(fonts::mono(10.5))
                                            .color(p.weak_text),
                                    )
                                    .truncate(),
                                )
                                .on_hover_text(&full_location);
                                ui.add_space(2.0);
                            }
                        });
                    vec![
                        ("Restore", Answer::Restore),
                        ("Discard…", Answer::Discard),
                        ("Later", Answer::Later),
                    ]
                }
                Prompt::ConfirmDiscardRecovery { orphans } => {
                    ui.heading("Discard recovered text?");
                    ui.add_space(4.0);
                    ui.add(
                        egui::Label::new(format!(
                            "This permanently deletes NoteStrike's {} recovery cop{}. Your own files are not touched.",
                            orphans.len(),
                            if orphans.len() == 1 { "y" } else { "ies" }
                        ))
                        .wrap(),
                    );
                    vec![("Discard", Answer::Discard), ("Back", Answer::Cancel)]
                }
                Prompt::GoToLine => {
                    ui.heading("Go to line");
                    ui.add_space(4.0);
                    let total = self.doc_cache.line_count.max(1);
                    let label = ui.label(format!("Line number (1–{total}):"));
                    let field = ui
                        .add(
                            egui::TextEdit::singleline(&mut self.goto_input)
                                .desired_width((modal_w - 24.0).min(200.0)),
                        )
                        .labelled_by(label.id);
                    if first_frame {
                        field.request_focus();
                    }
                    let trimmed = self.goto_input.trim();
                    let valid_line = trimmed
                        .parse::<usize>()
                        .ok()
                        .filter(|&n| (1..=total).contains(&n));
                    primary_enabled = valid_line.is_some();

                    if !trimmed.is_empty() && valid_line.is_none() {
                        let msg = if trimmed.parse::<usize>().is_err() {
                            format!("Enter a whole number between 1 and {total}.")
                        } else {
                            format!("Enter a line number between 1 and {total}.")
                        };
                        ui.label(RichText::new(msg).size(12.0).color(p.warn_text));
                    } else if self.ws.status.starts_with("Line ")
                        || self.ws.status.starts_with("Enter a line number")
                    {
                        ui.label(RichText::new(&self.ws.status).size(12.0).color(p.warn_text));
                    }

                    if field.lost_focus()
                        && ui.input(|i| i.key_pressed(Key::Enter))
                        && let Some(n) = valid_line
                    {
                        answer = Some(Answer::GoTo(n));
                    }
                    vec![
                        ("Go to", Answer::GoTo(valid_line.unwrap_or(0))),
                        ("Cancel", Answer::Cancel),
                    ]
                }
                Prompt::Message { title, body } => {
                    ui.heading(title);
                    ui.add_space(6.0);
                    let rows: Vec<(&str, &str)> = body
                        .lines()
                        .filter_map(|line| line.split_once('\t'))
                        .collect();
                    let is_tabular_shortcuts = !rows.is_empty() && rows.len() == body.lines().count();
                    egui::ScrollArea::vertical()
                        .id_salt("notestrike-message-scroll")
                        .max_height(max_scroll_h)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.set_max_width((modal_w - 8.0).max(180.0));
                            if is_tabular_shortcuts {
                                let key_col_w = ((modal_w - 28.0) * 0.44).clamp(90.0, 185.0);
                                let desc_col_w = (modal_w - key_col_w - 28.0).max(80.0);
                                egui::Grid::new("notestrike-shortcuts-grid")
                                    .num_columns(2)
                                    .spacing([10.0, 6.0])
                                    .striped(true)
                                    .show(ui, |ui| {
                                        for (shortcut, action) in rows {
                                            ui.allocate_ui_with_layout(
                                                Vec2::new(key_col_w, 0.0),
                                                Layout::left_to_right(Align::Center),
                                                |ui| {
                                                    ui.add(
                                                        egui::Label::new(
                                                            RichText::new(shortcut)
                                                                .font(fonts::mono(11.0))
                                                                .color(p.accent_text),
                                                        )
                                                        .wrap(),
                                                    );
                                                },
                                            );
                                            ui.allocate_ui_with_layout(
                                                Vec2::new(desc_col_w, 0.0),
                                                Layout::left_to_right(Align::Center),
                                                |ui| {
                                                    ui.add(
                                                        egui::Label::new(
                                                            RichText::new(action)
                                                                .size(12.0)
                                                                .color(p.text),
                                                        )
                                                        .wrap(),
                                                    );
                                                },
                                            );
                                            ui.end_row();
                                        }
                                    });
                            } else {
                                ui.add(egui::Label::new(body).wrap());
                            }
                        });
                    vec![("OK", Answer::Ok)]
                }
                Prompt::About => {
                    let compact_h = viewport.height() < 420.0;
                    let logo_side = if compact_h { 52.0 } else { 76.0 };
                    egui::ScrollArea::vertical()
                        .id_salt("notestrike-about-scroll")
                        .max_height((viewport.height() - 120.0).clamp(80.0, 380.0))
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.set_max_width(modal_w);
                            ui.vertical_centered(|ui| {
                                if let Some(logo) = &self.logo {
                                    ui.add(
                                        egui::Image::new(logo)
                                            .fit_to_exact_size(Vec2::splat(logo_side))
                                            .alt_text("NoteStrike logo"),
                                    );
                                }
                                ui.add_space(6.0);
                                ui.heading(format!("{APP_NAME} {}", env!("CARGO_PKG_VERSION")));
                                ui.add(
                                    egui::Label::new(
                                        "Fast, byte-honest plain-text and Markdown editor with atomic saves and crash recovery.",
                                    )
                                    .wrap(),
                                );
                                ui.add_space(10.0);
                                ui.label(
                                    RichText::new("Part of the PWDS Strike suite by")
                                        .size(12.0)
                                        .color(p.weak_text),
                                );
                                ui.add_space(4.0);
                                if let Some(mask) = &self.pwds_logo_mask {
                                    // Tinted directly onto the studio surface (no white sticker box).
                                    ui.add(
                                        egui::Image::new(mask)
                                            .fit_to_exact_size(egui::vec2(108.0, 46.0))
                                            .tint(p.accent)
                                            .alt_text("ProWebDevSolutions logo"),
                                    );
                                }
                                ui.add_space(4.0);
                                ui.hyperlink_to(
                                    "ProWebDevSolutions",
                                    "https://prowebdevsolutions.com",
                                );
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new(
                                        "Built with Rust, egui/eframe, and rfd (MIT / Apache-2.0).",
                                    )
                                    .small()
                                    .color(p.weak_text),
                                );
                            });
                        });
                    vec![("OK", Answer::Ok)]
                }
            };

            ui.add_space(10.0);
            let btn_min_w = if modal_w < 330.0 { 62.0 } else { 88.0 };
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    for (index, (label, value)) in buttons.iter().enumerate().rev() {
                        let is_primary = index == 0;
                        let enabled = !is_primary || primary_enabled;
                        let button = if is_primary {
                            egui::Button::new(
                                RichText::new(*label)
                                    .font(fonts::semibold(13.0))
                                    .color(if enabled { p.text } else { p.weak_text }),
                            )
                            .fill(if enabled { p.accent_soft } else { p.control })
                            .stroke(Stroke::new(
                                1.2,
                                if enabled { p.accent } else { p.border },
                            ))
                        } else {
                            egui::Button::new(*label)
                        };
                        let response =
                            ui.add_enabled(enabled, button.min_size(Vec2::new(btn_min_w, 30.0)));
                        if is_primary
                            && enabled
                            && first_frame
                            && !matches!(prompt, Prompt::GoToLine)
                        {
                            response.request_focus();
                        }
                        if response.clicked() {
                            answer = Some(*value);
                        }
                    }
                });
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

    // ----- async background maintenance (zero UI-thread disk stalls) -----

    fn poll_background_io(&mut self, ctx: &egui::Context, now: Instant) {
        // 1. Poll in-flight folder workspace scan
        if let Some(rx) = &self.folder_scan_rx {
            match rx.try_recv() {
                Ok((folder, notes)) => {
                    self.ws.apply_folder_scan(&folder, notes);
                    self.folder_scan_rx = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.folder_scan_rx = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if self.capture.is_none()
            && self.folder_scan_rx.is_none()
            && let Some(folder) = self.ws.take_folder_scan_needed()
        {
            let (tx, rx) = mpsc::channel();
            let repaint_ctx = ctx.clone();
            std::thread::spawn(move || {
                let notes = markdown::scan_folder(&folder);
                let _ = tx.send((folder, notes));
                repaint_ctx.request_repaint();
            });
            self.folder_scan_rx = Some(rx);
        }

        // 2. Poll in-flight external disk-change check
        if let Some(rx) = &self.disk_check_rx {
            match rx.try_recv() {
                Ok(results) => {
                    self.ws.apply_disk_check_results(results);
                    self.disk_check_rx = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.disk_check_rx = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }

        // 3. Flush debounced crash-recovery journals
        self.ws.flush_due_journals(now);

        // 4. Kick off non-blocking external disk check every DISK_CHECK_INTERVAL
        if self.capture.is_none()
            && self.disk_check_rx.is_none()
            && self
                .last_disk_poll
                .is_none_or(|at| now.duration_since(at) >= DISK_CHECK_INTERVAL)
        {
            let targets = self.ws.disk_check_targets();
            self.last_disk_poll = Some(now);
            if !targets.is_empty() {
                let (tx, rx) = mpsc::channel();
                let repaint_ctx = ctx.clone();
                std::thread::spawn(move || {
                    let mut out = Vec::with_capacity(targets.len());
                    let mut any_changed = false;
                    for (id, path, snapshot) in targets {
                        if let Ok((state, fresh)) = document::disk_state(&path, &snapshot) {
                            if state != DiskState::Unchanged {
                                any_changed = true;
                            }
                            out.push((id, state, fresh));
                        }
                    }
                    let _ = tx.send(out);
                    if any_changed {
                        repaint_ctx.request_repaint();
                    }
                });
                self.disk_check_rx = Some(rx);
            }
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

#[derive(Clone, Copy)]
enum EditorContextAction {
    Undo,
    Redo,
    Clipboard(ClipboardOp),
    SelectAll,
    Find,
    GoToLine,
}

#[derive(Clone, Copy)]
enum EmptyQuickAction {
    OpenFile,
    OpenFolder,
    CommandPalette,
}

fn modal_frame(p: &palette::Palette) -> egui::Frame {
    egui::Frame::NONE
        .fill(p.elevated)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(16))
        .shadow(Shadow {
            offset: [0, 10],
            blur: 24,
            spread: 0,
            color: p.shadow,
        })
}

fn toggle_chip(
    ui: &mut egui::Ui,
    p: &palette::Palette,
    label: &str,
    active: bool,
    tooltip: &str,
) -> egui::Response {
    let btn = egui::Button::new(
        RichText::new(label)
            .font(if active {
                fonts::semibold(12.0)
            } else {
                FontId::proportional(12.0)
            })
            .color(p.text),
    )
    .fill(if active { p.accent_soft } else { p.control })
    .stroke(Stroke::new(
        1.0,
        if active { p.accent } else { p.control_border },
    ));
    let resp = ui.add(btn).on_hover_text(tooltip);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Button, true, active, label));
    resp
}

/// Crisp square desktop checkbox (`CornerRadius::same(3)`) with WCAG 1.4.11
/// non-text contrast (`>= 3:1`) on the unchecked outline, Strike orange checked
/// fill with high-contrast checkmark, focus ring, and AccessKit Checkbox state.
fn studio_checkbox(
    ui: &mut egui::Ui,
    p: &palette::Palette,
    checked: &mut bool,
    label: &str,
) -> egui::Response {
    let dark = ui.visuals().dark_mode;
    let font = FontId::proportional(12.5);
    let galley = ui.fonts_mut(|f| f.layout_no_wrap(label.to_owned(), font, p.text));
    let box_side = 14.0_f32;
    let gap = 6.0_f32;
    let pad_x = 3.0_f32;
    let total_w = pad_x + box_side + gap + galley.size().x + pad_x;
    let total_h = 22.0_f32.max(galley.size().y + 4.0);
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(total_w, total_h), Sense::click());
    if resp.clicked() {
        *checked = !*checked;
        resp.mark_changed();
    }

    let hovered = resp.hovered();
    let active = resp.is_pointer_button_down_on();
    let focused = resp.has_focus();

    if focused {
        ui.painter().rect_stroke(
            rect.expand(1.0),
            CornerRadius::same(4),
            Stroke::new(1.5, p.accent),
            StrokeKind::Outside,
        );
    }

    let box_rect = Rect::from_center_size(
        Pos2::new(rect.left() + pad_x + box_side * 0.5, rect.center().y),
        Vec2::splat(box_side),
    );
    let (box_fill, box_stroke) = if *checked {
        (
            p.accent,
            Stroke::new(1.25, if hovered || focused { p.text } else { p.accent }),
        )
    } else {
        (
            if active {
                p.control_active
            } else if hovered {
                p.control_hover
            } else {
                p.control
            },
            Stroke::new(
                1.25,
                if hovered || focused {
                    p.accent
                } else {
                    p.control_border
                },
            ),
        )
    };
    ui.painter().rect(
        box_rect,
        CornerRadius::same(3),
        box_fill,
        box_stroke,
        StrokeKind::Inside,
    );

    if *checked {
        let check_fg = if dark { p.canvas } else { p.elevated };
        let check_stroke = Stroke::new(1.85, check_fg);
        let p1 = Pos2::new(box_rect.left() + 3.2, box_rect.center().y + 0.3);
        let p2 = Pos2::new(box_rect.left() + 6.0, box_rect.center().y + 3.1);
        let p3 = Pos2::new(box_rect.right() - 2.9, box_rect.center().y - 3.0);
        ui.painter()
            .add(Shape::line(vec![p1, p2, p3], check_stroke));
    }

    ui.painter().galley(
        Pos2::new(
            box_rect.right() + gap,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        p.text,
    );
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, true, *checked, label)
    });
    resp
}

/// Paints an honest semantic sync indicator:
/// - Warning issue -> amber filled dot
/// - Unsaved dirty -> Strike orange filled dot
/// - Saved & in sync -> green filled dot
/// - Pristine untitled draft -> muted hollow ring (never falsely green)
fn paint_sync_dot(
    painter: &egui::Painter,
    center: Pos2,
    p: &palette::Palette,
    dirty: bool,
    saved: bool,
    has_issue: bool,
) {
    if has_issue {
        painter.circle_filled(center, 3.3, p.warn_icon);
    } else if dirty {
        painter.circle_filled(center, 3.3, p.accent);
    } else if saved {
        painter.circle_filled(center, 3.3, p.ok_dot);
    } else {
        painter.circle_stroke(center, 3.1, Stroke::new(1.3, p.weak_text));
    }
}

/// Formats a parent directory path keeping its trailing segments legible
/// instead of collapsing to a bare ellipsis.
fn compact_parent_path(path: &Path, max_chars: usize) -> String {
    let full = path.display().to_string();
    let count = full.chars().count();
    if count <= max_chars || max_chars < 6 {
        return full;
    }
    let sep = if cfg!(windows) { '\\' } else { '/' };
    let parts: Vec<&str> = full.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
    if parts.len() >= 2 {
        let last_two = format!(
            "…{sep}{}{sep}{}",
            parts[parts.len() - 2],
            parts[parts.len() - 1]
        );
        if last_two.chars().count() <= max_chars {
            return last_two;
        }
    }
    if let Some(last) = parts.last() {
        let single = format!("…{sep}{last}");
        if single.chars().count() <= max_chars {
            return single;
        }
    }
    let tail: String = full
        .chars()
        .rev()
        .take(max_chars.saturating_sub(1))
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    format!("…{tail}")
}

fn inspector_row(
    ui: &mut egui::Ui,
    p: &palette::Palette,
    label: &str,
    value: &str,
    value_color: Color32,
    monospace: bool,
) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(11.5).color(p.weak_text));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let rt = if monospace {
                RichText::new(value)
                    .font(fonts::mono(11.5))
                    .color(value_color)
            } else {
                RichText::new(value).size(11.5).color(value_color)
            };
            ui.add(egui::Label::new(rt).truncate());
        });
    });
}

fn append_text_to_job(
    job: &mut LayoutJob,
    p: &palette::Palette,
    text: &str,
    size: f32,
    bold_base: bool,
    italic_base: bool,
) {
    let font = if bold_base {
        fonts::bold(size)
    } else if italic_base {
        fonts::italic(size)
    } else {
        FontId::proportional(size)
    };
    job.append(text, 0.0, TextFormat::simple(font, p.text));
}

fn append_span_to_job(
    job: &mut LayoutJob,
    p: &palette::Palette,
    span: &InlineSpan,
    size: f32,
    bold_base: bool,
    italic_base: bool,
) {
    match span {
        InlineSpan::Text(t) => append_text_to_job(job, p, t, size, bold_base, italic_base),
        InlineSpan::Bold(t) => {
            job.append(t, 0.0, TextFormat::simple(fonts::bold(size), p.text));
        }
        InlineSpan::Italic(t) => {
            job.append(t, 0.0, TextFormat::simple(fonts::italic(size), p.text));
        }
        InlineSpan::Code(c) => {
            let mut fmt = TextFormat::simple(fonts::mono((size - 1.0).max(11.0)), p.accent_text);
            fmt.background = p.control;
            job.append(&format!("\u{2009}{c}\u{2009}"), 0.0, fmt);
        }
        InlineSpan::Link { .. } | InlineSpan::WikiLink(_) => {}
    }
}

fn render_spans_inner(
    ui: &mut egui::Ui,
    p: &palette::Palette,
    spans: &[InlineSpan],
    size: f32,
    bold_base: bool,
    italic_base: bool,
    follow_wiki: &mut Option<String>,
) {
    let has_interactive = spans
        .iter()
        .any(|s| matches!(s, InlineSpan::Link { .. } | InlineSpan::WikiLink(_)));

    if !has_interactive {
        let mut job = LayoutJob::default();
        for span in spans {
            append_span_to_job(&mut job, p, span, size, bold_base, italic_base);
        }
        ui.add(egui::Label::new(job).wrap());
        return;
    }

    let is_interactive =
        |s: &InlineSpan| matches!(s, InlineSpan::Link { .. } | InlineSpan::WikiLink(_));

    // Coalesce contiguous text/bold/italic/code runs into LayoutJobs and trim a
    // single redundant boundary space next to interactive chips so horizontal
    // wrapping flows with natural single-space rhythm.
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.spacing_mut().button_padding = Vec2::new(6.0, 1.5);
        let mut run = LayoutJob::default();
        let flush = |ui: &mut egui::Ui, job: &mut LayoutJob| {
            if !job.is_empty() {
                ui.add(egui::Label::new(std::mem::take(job)).wrap());
            }
        };
        for (idx, span) in spans.iter().enumerate() {
            match span {
                InlineSpan::Link { label, url } => {
                    flush(ui, &mut run);
                    ui.hyperlink_to(RichText::new(label).size(size), url);
                }
                InlineSpan::WikiLink(target) => {
                    flush(ui, &mut run);
                    let display = target.split('|').next_back().unwrap_or(target).trim();
                    let btn = egui::Button::new(
                        RichText::new(format!("[[{display}]]"))
                            .font(fonts::semibold((size - 1.5).max(11.0)))
                            .color(p.accent_text),
                    )
                    .wrap_mode(egui::TextWrapMode::Extend)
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
                InlineSpan::Text(t) => {
                    let prev_chip = idx > 0 && is_interactive(&spans[idx - 1]);
                    let next_chip = idx + 1 < spans.len() && is_interactive(&spans[idx + 1]);
                    let mut text = t.as_str();
                    if prev_chip && let Some(rest) = text.strip_prefix(' ') {
                        text = rest;
                    }
                    if next_chip && let Some(rest) = text.strip_suffix(' ') {
                        text = rest;
                    }
                    if !text.is_empty() {
                        append_text_to_job(&mut run, p, text, size, bold_base, italic_base);
                    }
                }
                other => append_span_to_job(&mut run, p, other, size, bold_base, italic_base),
            }
        }
        flush(ui, &mut run);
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
    render_spans_inner(ui, p, spans, size, bold_base, false, follow_wiki);
}

fn render_spans_italic(
    ui: &mut egui::Ui,
    p: &palette::Palette,
    spans: &[InlineSpan],
    size: f32,
    follow_wiki: &mut Option<String>,
) {
    render_spans_inner(ui, p, spans, size, false, true, follow_wiki);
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

        let viewport_width = ui.max_rect().width();
        self.last_viewport_width = viewport_width;

        self.handle_shortcuts(&ctx);
        let (zoom_scale, ui_zoom) = self.apply_zoom(&ctx);

        // Refresh memoized document cache once per frame (O(1) when unchanged)
        if let Some(tab) = self.ws.active_tab() {
            self.doc_cache.ensure(tab.id, tab.revision, &tab.text);
        }

        let p = palette::for_dark(ui.visuals().dark_mode);
        let can_show_sidebar = viewport_width >= SIDEBAR_MIN_VIEWPORT_WIDTH;
        let can_show_preview = viewport_width >= PREVIEW_MIN_VIEWPORT_WIDTH;

        // 1. Top Studio Header & Menu Bar
        egui::Panel::top("notestrike-header")
            .frame(
                egui::Frame::NONE
                    .fill(p.panel)
                    .stroke(Stroke::new(1.0, p.border))
                    .inner_margin(Margin::symmetric(10, 5)),
            )
            .show(ui, |ui| {
                self.studio_header(ui, can_show_sidebar, can_show_preview)
            });

        // 2. Bottom Telemetry Status Bar
        if self.ws.settings.status_bar {
            egui::Panel::bottom("notestrike-status")
                .frame(
                    egui::Frame::NONE
                        .fill(p.panel)
                        .stroke(Stroke::new(1.0, p.border))
                        .inner_margin(Margin::symmetric(10, 4)),
                )
                .show(ui, |ui| self.status_bar(ui));
        }

        // 3. Resizable, Collapsible Left Workspace Sidebar (auto-hidden on compact windows)
        if can_show_sidebar {
            let mut sidebar_open = self.ws.settings.sidebar_open;
            egui::Panel::left("notestrike-sidebar")
                .resizable(true)
                .default_size(246.0)
                .size_range(196.0..=380.0)
                .frame(
                    egui::Frame::NONE
                        .fill(p.panel)
                        .inner_margin(Margin::symmetric(10, 10)),
                )
                .show_collapsible(ui, &mut sidebar_open, |ui| {
                    self.workspace_sidebar(ui);
                });
            self.ws.settings.sidebar_open = sidebar_open;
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
        if can_show_preview && self.ws.settings.markdown_preview {
            egui::Panel::right("notestrike-preview")
                .resizable(true)
                .default_size(360.0)
                .size_range(220.0..=640.0)
                .frame(
                    egui::Frame::NONE
                        .fill(p.panel)
                        .inner_margin(Margin::symmetric(14, 10)),
                )
                .show(ui, |ui| self.markdown_preview_panel(ui));
        }

        // 8. Central Monospace Editor + Synchronized Line-Number Gutter
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(p.canvas))
            .show(ui, |ui| self.editor(ui, zoom_scale, ui_zoom));

        self.command_palette(&ctx);
        self.prompts(&ctx);

        ctx.send_viewport_cmd(ViewportCommand::Title(self.window_title()));
        self.poll_background_io(&ctx, Instant::now());
        self.persist_settings();

        // Only wake on a timer when pending recovery journals or saved disk
        // files require periodic polling (zero idle CPU on clean drafts).
        if self.ws.has_pending_journal() || self.folder_scan_rx.is_some() {
            ctx.request_repaint_after(Duration::from_millis(250));
        } else if self.ws.has_disk_tabs() {
            ctx.request_repaint_after(DISK_CHECK_INTERVAL);
        }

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

#[cfg(all(unix, not(target_os = "macos")))]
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

const SYSTEM_THEME_LABEL: &str = if cfg!(windows) {
    "System (follow Windows)"
} else if cfg!(target_os = "macos") {
    "System (follow macOS)"
} else {
    "System (follow desktop)"
};

struct SystemFontSpec {
    key: &'static str,
    paths: &'static [&'static str],
    family: &'static str,
    is_mono: bool,
}

#[cfg(windows)]
const SYSTEM_FONTS: &[SystemFontSpec] = &[
    SystemFontSpec {
        key: "system-ui",
        paths: &["C:\\Windows\\Fonts\\segoeui.ttf"],
        family: "",
        is_mono: false,
    },
    SystemFontSpec {
        key: "system-ui-semibold",
        paths: &[
            "C:\\Windows\\Fonts\\seguisb.ttf",
            "C:\\Windows\\Fonts\\segoeuib.ttf",
        ],
        family: fonts::SEMIBOLD,
        is_mono: false,
    },
    SystemFontSpec {
        key: "system-ui-bold",
        paths: &[
            "C:\\Windows\\Fonts\\segoeuib.ttf",
            "C:\\Windows\\Fonts\\seguisb.ttf",
        ],
        family: fonts::BOLD,
        is_mono: false,
    },
    SystemFontSpec {
        key: "system-ui-italic",
        paths: &["C:\\Windows\\Fonts\\segoeuii.ttf"],
        family: fonts::ITALIC,
        is_mono: false,
    },
    SystemFontSpec {
        key: "system-mono",
        paths: &[
            "C:\\Windows\\Fonts\\CascadiaMono.ttf",
            "C:\\Windows\\Fonts\\consola.ttf",
        ],
        family: "",
        is_mono: true,
    },
    SystemFontSpec {
        key: "system-mono-bold",
        paths: &[
            "C:\\Windows\\Fonts\\consolab.ttf",
            "C:\\Windows\\Fonts\\CascadiaMono.ttf",
        ],
        family: fonts::MONO_BOLD,
        is_mono: true,
    },
];

#[cfg(all(unix, not(target_os = "macos")))]
const SYSTEM_FONTS: &[SystemFontSpec] = &[
    SystemFontSpec {
        key: "system-ui",
        paths: &[
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
        ],
        family: "",
        is_mono: false,
    },
    SystemFontSpec {
        key: "system-ui-semibold",
        paths: &[
            "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
            "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans-Bold.ttf",
            "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
        ],
        family: fonts::SEMIBOLD,
        is_mono: false,
    },
    SystemFontSpec {
        key: "system-ui-bold",
        paths: &[
            "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
            "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans-Bold.ttf",
            "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
        ],
        family: fonts::BOLD,
        is_mono: false,
    },
    SystemFontSpec {
        key: "system-ui-italic",
        paths: &[
            "/usr/share/fonts/truetype/dejavu/DejaVuSans-Oblique.ttf",
            "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans-Oblique.ttf",
            "/usr/share/fonts/TTF/DejaVuSans-Oblique.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Italic.ttf",
        ],
        family: fonts::ITALIC,
        is_mono: false,
    },
    SystemFontSpec {
        key: "system-mono",
        paths: &[
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
            "/usr/share/fonts/dejavu-sans-mono-fonts/DejaVuSansMono.ttf",
            "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
        ],
        family: "",
        is_mono: true,
    },
    SystemFontSpec {
        key: "system-mono-bold",
        paths: &[
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono-Bold.ttf",
            "/usr/share/fonts/dejavu-sans-mono-fonts/DejaVuSansMono-Bold.ttf",
            "/usr/share/fonts/TTF/DejaVuSansMono-Bold.ttf",
        ],
        family: fonts::MONO_BOLD,
        is_mono: true,
    },
];

#[cfg(target_os = "macos")]
const SYSTEM_FONTS: &[SystemFontSpec] = &[
    SystemFontSpec {
        key: "system-ui",
        paths: &[
            "/System/Library/Fonts/SFNS.ttf",
            "/System/Library/Fonts/Supplemental/Arial.ttf",
            "/Library/Fonts/Arial.ttf",
        ],
        family: "",
        is_mono: false,
    },
    SystemFontSpec {
        key: "system-ui-semibold",
        paths: &[
            "/System/Library/Fonts/Supplemental/Arial Bold.ttf",
            "/Library/Fonts/Arial Bold.ttf",
        ],
        family: fonts::SEMIBOLD,
        is_mono: false,
    },
    SystemFontSpec {
        key: "system-ui-bold",
        paths: &[
            "/System/Library/Fonts/Supplemental/Arial Bold.ttf",
            "/Library/Fonts/Arial Bold.ttf",
        ],
        family: fonts::BOLD,
        is_mono: false,
    },
    SystemFontSpec {
        key: "system-ui-italic",
        paths: &[
            "/System/Library/Fonts/Supplemental/Arial Italic.ttf",
            "/Library/Fonts/Arial Italic.ttf",
        ],
        family: fonts::ITALIC,
        is_mono: false,
    },
    SystemFontSpec {
        key: "system-mono",
        paths: &[
            "/System/Library/Fonts/SFNSMono.ttf",
            "/System/Library/Fonts/Supplemental/Courier New.ttf",
        ],
        family: "",
        is_mono: true,
    },
    SystemFontSpec {
        key: "system-mono-bold",
        paths: &[
            "/System/Library/Fonts/Supplemental/Courier New Bold.ttf",
            "/System/Library/Fonts/SFNSMono.ttf",
        ],
        family: fonts::MONO_BOLD,
        is_mono: true,
    },
];

/// Install native OS proportional, SemiBold, Bold, Italic, Monospace, and
/// MonoBold font families onto `ctx`. Call inside the `eframe` creation
/// callback so Frame 1 renders with real weights immediately.
pub fn configure_fonts(ctx: &egui::Context) {
    install_system_fonts(ctx);
}

fn install_system_fonts(ctx: &egui::Context) {
    let mut defs = egui::FontDefinitions::default();
    let base_prop = defs
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let base_mono = defs
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();

    // Always seed custom named weight families with full fallback chains so
    // they work identically even on minimal headless containers.
    for (name, fallback) in [
        (fonts::SEMIBOLD, &base_prop),
        (fonts::BOLD, &base_prop),
        (fonts::ITALIC, &base_prop),
        (fonts::MONO_BOLD, &base_mono),
    ] {
        defs.families
            .insert(FontFamily::Name(name.into()), fallback.clone());
    }

    for spec in SYSTEM_FONTS {
        if let Some(bytes) = spec.paths.iter().find_map(|p| std::fs::read(p).ok()) {
            defs.font_data
                .insert(spec.key.into(), Arc::new(egui::FontData::from_owned(bytes)));
            let family = if spec.family.is_empty() {
                if spec.is_mono {
                    FontFamily::Monospace
                } else {
                    FontFamily::Proportional
                }
            } else {
                FontFamily::Name(spec.family.into())
            };
            defs.families
                .entry(family)
                .or_default()
                .insert(0, spec.key.into());
        }
    }

    if defs.font_data.contains_key("system-ui") {
        defs.families
            .entry(FontFamily::Monospace)
            .or_default()
            .push("system-ui".into());
        defs.families
            .entry(FontFamily::Name(fonts::MONO_BOLD.into()))
            .or_default()
            .push("system-ui".into());
    }
    ctx.set_fonts(defs);
}

fn load_texture(ctx: &egui::Context, name: &str, png: &[u8]) -> Option<egui::TextureHandle> {
    let image = image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .ok()?
        .to_rgba8();
    let size = [image.width() as usize, image.height() as usize];
    let color = egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw());
    Some(ctx.load_texture(name, color, egui::TextureOptions::LINEAR))
}

/// Converts a single-color alpha-masked PNG (such as the PWDS wordmark) into
/// a pure-white alpha mask so `.tint(color)` renders cleanly on any theme
/// surface without a rectangular backing box.
fn load_alpha_mask_texture(
    ctx: &egui::Context,
    name: &str,
    png: &[u8],
) -> Option<egui::TextureHandle> {
    let mut image = image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .ok()?
        .to_rgba8();
    for pixel in image.pixels_mut() {
        pixel[0] = 255;
        pixel[1] = 255;
        pixel[2] = 255;
    }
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

    #[test]
    fn compact_parent_path_preserves_meaningful_segments() {
        let path = Path::new("C:\\Users\\Developer\\Projects\\StrikeSuite\\NoteStrike");
        let compact = compact_parent_path(path, 26);
        assert!(!compact.eq("…"));
        assert!(compact.contains("NoteStrike"));
        assert!(compact.chars().count() <= 26);
    }

    #[test]
    fn replace_all_is_cleanly_undoable_via_ctrl_z() {
        let mut app = app_with(Scripted::default());
        let ctx = egui::Context::default();
        app.ws.active_tab_mut().unwrap().text = "foo bar foo baz foo".into();
        frame(&mut app, &ctx, vec![], false);
        app.ws.find.needle = "foo".into();
        app.ws.find.replacement = "qux".into();
        app.replace_all_with_undo(&ctx);
        assert_eq!(app.ws.active_tab().unwrap().text, "qux bar qux baz qux");
        app.undo_redo(&ctx, false);
        assert_eq!(app.ws.active_tab().unwrap().text, "foo bar foo baz foo");
        app.undo_redo(&ctx, true);
        assert_eq!(app.ws.active_tab().unwrap().text, "qux bar qux baz qux");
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
                ("active line number on gutter", p.accent_text, p.gutter_bg),
                (
                    "active line number on active line",
                    p.accent_text,
                    p.active_line_bg,
                ),
                ("accent text on panel", p.accent_text, p.panel),
                ("accent text on elevated", p.accent_text, p.elevated),
                ("markdown code span text", p.accent_text, p.control),
                ("saved state text on elevated", p.ok_dot, p.elevated),
                ("warning text on panel", v.warn_fg_color, p.panel),
                ("error text on elevated", v.error_fg_color, p.elevated),
                ("banner text", p.notice_text, p.notice_bg),
                ("button text", p.text, p.control),
                ("hovered button text", p.text, p.control_hover),
                (
                    "primary button text on accent_soft",
                    p.text,
                    over(p.accent_soft, p.elevated),
                ),
            ];
            for (what, fg, bg) in text_pairs {
                let ratio = contrast(fg, bg);
                assert!(ratio >= 4.5, "{theme:?}: {what} contrast {ratio:.2} < 4.5");
            }
            // WCAG 2.1 AA 1.4.11 Non-Text Contrast (>= 3.0:1 for controls & borders)
            let check_fg = if theme == egui::Theme::Dark {
                p.canvas
            } else {
                p.elevated
            };
            let ui_pairs = [
                ("banner warning icon", p.warn_icon, p.notice_bg),
                ("strike accent on canvas", p.accent, p.canvas),
                ("strike accent on panel", p.accent, p.panel),
                ("strike accent on elevated", p.accent, p.elevated),
                (
                    "control border on elevated (checkboxes, empty quick actions, active segment)",
                    p.control_border,
                    p.elevated,
                ),
                ("control border on panel", p.control_border, p.panel),
                (
                    "control border on control fill",
                    p.control_border,
                    p.control,
                ),
                (
                    "checked studio checkbox checkmark on accent",
                    check_fg,
                    p.accent,
                ),
            ];
            for (what, fg, bg) in ui_pairs {
                let ratio = contrast(fg, bg);
                assert!(ratio >= 3.0, "{theme:?}: {what} contrast {ratio:.2} < 3.0");
            }
        }
    }
}
