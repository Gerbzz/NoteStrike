//! Zero-dependency Markdown structure, `[[wikilink]]` backlink indexing, and
//! preview block parser.
//!
//! Keeps single-file plain-text startup instant while enabling live Markdown
//! split preview (`Ctrl+Shift+M`), heading outline navigation, and local
//! folder `[[wikilink]]` backlinks when working with `.md` notes.

use std::fs;
use std::path::{Path, PathBuf};

/// Maximum number of text/Markdown files scanned in a folder workspace so
/// pointing NoteStrike at a huge directory never stalls the UI thread.
pub const MAX_FOLDER_NOTES: usize = 400;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Heading {
    /// Heading depth `1..=6`.
    pub level: u8,
    pub title: String,
    /// 1-based line number in the document.
    pub line: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InlineSpan {
    Text(String),
    Bold(String),
    Italic(String),
    Code(String),
    Link { label: String, url: String },
    WikiLink(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MdBlock {
    Heading {
        level: u8,
        line: usize,
        spans: Vec<InlineSpan>,
    },
    Paragraph(Vec<InlineSpan>),
    Quote(Vec<InlineSpan>),
    BulletItem(Vec<InlineSpan>),
    TaskItem {
        checked: bool,
        spans: Vec<InlineSpan>,
    },
    CodeBlock {
        lang: String,
        code: String,
    },
    Rule,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderNote {
    pub path: PathBuf,
    pub stem: String,
    pub file_name: String,
    pub outgoing_wikilinks: Vec<String>,
}

pub fn is_markdown_path(path: Option<&Path>) -> bool {
    path.and_then(|p| p.extension())
        .and_then(|e| e.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "md" | "markdown"))
}

/// Extract ATX (`# Heading`) headings outside fenced code blocks.
pub fn extract_headings(text: &str) -> Vec<Heading> {
    let mut out = Vec::new();
    let mut in_fence = false;
    for (idx, raw_line) in text.lines().enumerate() {
        let trimmed = raw_line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if let Some((level, rest)) = parse_atx_heading(trimmed) {
            let title = rest.trim().trim_end_matches('#').trim();
            if !title.is_empty() {
                out.push(Heading {
                    level,
                    title: title.to_owned(),
                    line: idx + 1,
                });
            }
        }
    }
    out
}

/// Extract deduplicated `[[Target Note]]` wikilink targets (supporting
/// `[[Target|Display]]` and `[[Target#Heading]]` forms) outside code blocks.
pub fn extract_wikilinks(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_fence = false;
    for raw_line in text.lines() {
        let trimmed = raw_line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let mut rest = raw_line;
        while let Some(open) = rest.find("[[") {
            let after_open = &rest[open + 2..];
            let Some(close) = after_open.find("]]") else {
                break;
            };
            let inner = after_open[..close].trim();
            let target = inner
                .split('|')
                .next()
                .unwrap_or(inner)
                .split('#')
                .next()
                .unwrap_or(inner)
                .trim();
            if !target.is_empty()
                && !target.contains('\n')
                && !out
                    .iter()
                    .any(|existing: &String| existing.eq_ignore_ascii_case(target))
            {
                out.push(target.to_owned());
            }
            rest = &after_open[close + 2..];
        }
    }
    out
}

/// Parse Markdown text into structured blocks for live desktop split preview.
pub fn parse_blocks(text: &str) -> Vec<MdBlock> {
    let mut blocks = Vec::new();
    let mut paragraph_buf = String::new();
    let mut fence_marker: Option<&str> = None;
    let mut code_lang = String::new();
    let mut code_buf = String::new();

    let flush_paragraph = |buf: &mut String, out: &mut Vec<MdBlock>| {
        let trimmed = buf.trim();
        if !trimmed.is_empty() {
            out.push(MdBlock::Paragraph(parse_inline(trimmed)));
        }
        buf.clear();
    };

    for (idx, raw_line) in text.lines().enumerate() {
        let trimmed_start = raw_line.trim_start();
        if let Some(marker) = fence_marker {
            if trimmed_start.starts_with(marker) {
                blocks.push(MdBlock::CodeBlock {
                    lang: std::mem::take(&mut code_lang),
                    code: code_buf.trim_end_matches('\n').to_owned(),
                });
                code_buf.clear();
                fence_marker = None;
            } else {
                code_buf.push_str(raw_line);
                code_buf.push('\n');
            }
            continue;
        }

        if let Some(lang) = trimmed_start.strip_prefix("```") {
            flush_paragraph(&mut paragraph_buf, &mut blocks);
            fence_marker = Some("```");
            code_lang = lang.trim().to_owned();
            continue;
        }
        if let Some(lang) = trimmed_start.strip_prefix("~~~") {
            flush_paragraph(&mut paragraph_buf, &mut blocks);
            fence_marker = Some("~~~");
            code_lang = lang.trim().to_owned();
            continue;
        }

        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            flush_paragraph(&mut paragraph_buf, &mut blocks);
            continue;
        }

        if is_horizontal_rule(trimmed) {
            flush_paragraph(&mut paragraph_buf, &mut blocks);
            blocks.push(MdBlock::Rule);
            continue;
        }

        if let Some((level, rest)) = parse_atx_heading(trimmed_start) {
            flush_paragraph(&mut paragraph_buf, &mut blocks);
            let clean = rest.trim().trim_end_matches('#').trim();
            blocks.push(MdBlock::Heading {
                level,
                line: idx + 1,
                spans: parse_inline(clean),
            });
            continue;
        }

        if let Some(quote) = trimmed_start.strip_prefix('>') {
            flush_paragraph(&mut paragraph_buf, &mut blocks);
            blocks.push(MdBlock::Quote(parse_inline(quote.trim())));
            continue;
        }

        if let Some(item) = strip_list_bullet(trimmed_start) {
            flush_paragraph(&mut paragraph_buf, &mut blocks);
            if let Some(rest) = item
                .strip_prefix("[x] ")
                .or_else(|| item.strip_prefix("[X] "))
            {
                blocks.push(MdBlock::TaskItem {
                    checked: true,
                    spans: parse_inline(rest.trim()),
                });
            } else if let Some(rest) = item.strip_prefix("[ ] ") {
                blocks.push(MdBlock::TaskItem {
                    checked: false,
                    spans: parse_inline(rest.trim()),
                });
            } else {
                blocks.push(MdBlock::BulletItem(parse_inline(item.trim())));
            }
            continue;
        }

        if !paragraph_buf.is_empty() {
            paragraph_buf.push(' ');
        }
        paragraph_buf.push_str(trimmed);
    }

    if fence_marker.is_some() {
        blocks.push(MdBlock::CodeBlock {
            lang: code_lang,
            code: code_buf.trim_end_matches('\n').to_owned(),
        });
    } else {
        flush_paragraph(&mut paragraph_buf, &mut blocks);
    }
    blocks
}

pub fn parse_inline(input: &str) -> Vec<InlineSpan> {
    let mut spans = Vec::new();
    let mut plain = String::new();
    let mut rest = input;

    let flush_plain = |buf: &mut String, out: &mut Vec<InlineSpan>| {
        if !buf.is_empty() {
            out.push(InlineSpan::Text(std::mem::take(buf)));
        }
    };

    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("[[")
            && let Some(end) = after.find("]]")
        {
            let target = after[..end].trim();
            if !target.is_empty() {
                flush_plain(&mut plain, &mut spans);
                spans.push(InlineSpan::WikiLink(target.to_owned()));
                rest = &after[end + 2..];
                continue;
            }
        }
        if let Some(after) = rest.strip_prefix('`')
            && let Some(end) = after.find('`')
        {
            flush_plain(&mut plain, &mut spans);
            spans.push(InlineSpan::Code(after[..end].to_owned()));
            rest = &after[end + 1..];
            continue;
        }
        if let Some(after) = rest.strip_prefix("**")
            && let Some(end) = after.find("**")
            && end > 0
        {
            flush_plain(&mut plain, &mut spans);
            spans.push(InlineSpan::Bold(after[..end].to_owned()));
            rest = &after[end + 2..];
            continue;
        }
        if let Some(after) = rest.strip_prefix('[')
            && let Some(mid) = after.find("](")
            && let Some(end) = after[mid + 2..].find(')')
        {
            let label = &after[..mid];
            let url = &after[mid + 2..mid + 2 + end];
            if !label.is_empty() && !url.is_empty() {
                flush_plain(&mut plain, &mut spans);
                spans.push(InlineSpan::Link {
                    label: label.to_owned(),
                    url: url.to_owned(),
                });
                rest = &after[mid + 2 + end + 1..];
                continue;
            }
        }
        if let Some(after) = rest.strip_prefix('*')
            && !after.starts_with('*')
            && let Some(end) = after.find('*')
            && end > 0
        {
            flush_plain(&mut plain, &mut spans);
            spans.push(InlineSpan::Italic(after[..end].to_owned()));
            rest = &after[end + 1..];
            continue;
        }
        let ch = rest.chars().next().unwrap();
        plain.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    flush_plain(&mut plain, &mut spans);
    spans
}

/// Scan a local folder (read-only, single depth + `notes/` child if present)
/// for plain-text and Markdown files and index outgoing `[[wikilinks]]`.
pub fn scan_folder(dir: &Path) -> Vec<FolderNote> {
    let mut paths = Vec::new();
    collect_dir_files(dir, &mut paths);
    let notes_sub = dir.join("notes");
    if notes_sub.is_dir() {
        collect_dir_files(&notes_sub, &mut paths);
    }
    paths.sort();
    paths.dedup();
    paths.truncate(MAX_FOLDER_NOTES);

    let mut notes = Vec::with_capacity(paths.len());
    for path in paths {
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| file_name.clone());
        let outgoing_wikilinks = if is_markdown_path(Some(&path))
            && fs::metadata(&path).is_ok_and(|m| m.len() <= 512 * 1024)
        {
            fs::read_to_string(&path)
                .map(|t| extract_wikilinks(&t))
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        notes.push(FolderNote {
            path,
            stem,
            file_name,
            outgoing_wikilinks,
        });
    }
    notes
}

/// Find notes in `notes` that contain a `[[wikilink]]` pointing to `target_stem`.
pub fn backlinks_to<'a>(notes: &'a [FolderNote], target_stem: &str) -> Vec<&'a FolderNote> {
    if target_stem.is_empty() {
        return Vec::new();
    }
    notes
        .iter()
        .filter(|note| {
            !note.stem.eq_ignore_ascii_case(target_stem)
                && note
                    .outgoing_wikilinks
                    .iter()
                    .any(|link| link.eq_ignore_ascii_case(target_stem))
        })
        .collect()
}

/// Resolve a `[[wikilink]]` target (`Target|Label` or `Target`) against `notes`,
/// or fall back to `<folder>/<target>.md`.
pub fn resolve_wikilink(notes: &[FolderNote], raw: &str) -> Option<PathBuf> {
    let target = raw
        .split('|')
        .next()
        .unwrap_or(raw)
        .split('#')
        .next()
        .unwrap_or(raw)
        .trim();
    if target.is_empty() {
        return None;
    }
    notes
        .iter()
        .find(|n| n.stem.eq_ignore_ascii_case(target) || n.file_name.eq_ignore_ascii_case(target))
        .map(|n| n.path.clone())
}

fn collect_dir_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= MAX_FOLDER_NOTES {
            break;
        }
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase());
        if matches!(
            ext.as_deref(),
            Some(
                "md" | "markdown"
                    | "txt"
                    | "log"
                    | "ini"
                    | "cfg"
                    | "toml"
                    | "yaml"
                    | "yml"
                    | "json"
                    | "csv"
            )
        ) {
            out.push(path);
        }
    }
}

fn parse_atx_heading(line: &str) -> Option<(u8, &str)> {
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = &line[hashes..];
    if rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t') {
        Some((hashes as u8, rest))
    } else {
        None
    }
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    if trimmed.len() < 3 {
        return false;
    }
    for ch in ['-', '*', '_'] {
        if trimmed.chars().all(|c| c == ch || c == ' ')
            && trimmed.chars().filter(|&c| c == ch).count() >= 3
        {
            return true;
        }
    }
    false
}

fn strip_list_bullet(trimmed_start: &str) -> Option<&str> {
    for prefix in ["- ", "* ", "+ "] {
        if let Some(rest) = trimmed_start.strip_prefix(prefix) {
            return Some(rest);
        }
    }
    let digits = trimmed_start
        .bytes()
        .take_while(|b| b.is_ascii_digit())
        .count();
    if digits > 0 {
        let after = &trimmed_start[digits..];
        if let Some(rest) = after
            .strip_prefix(". ")
            .or_else(|| after.strip_prefix(") "))
        {
            return Some(rest);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_headings_wikilinks_and_blocks() {
        let doc = "# Project Overview\n\nSee [[Architecture Plan]] and **bold** `code`.\n\n```rust\n# Not a heading\n[[IgnoredInCode]]\n```\n\n## Tasks\n- [x] Ship atomic save\n- [ ] Test [[Release Notes|notes]]\n";
        let headings = extract_headings(doc);
        assert_eq!(headings.len(), 2);
        assert_eq!(headings[0].title, "Project Overview");
        assert_eq!(headings[0].line, 1);
        assert_eq!(headings[1].title, "Tasks");

        let links = extract_wikilinks(doc);
        assert_eq!(links, vec!["Architecture Plan", "Release Notes"]);

        let blocks = parse_blocks(doc);
        assert!(
            blocks
                .iter()
                .any(|b| matches!(b, MdBlock::CodeBlock { .. }))
        );
        assert!(
            blocks
                .iter()
                .any(|b| matches!(b, MdBlock::TaskItem { checked: true, .. }))
        );
    }
}
