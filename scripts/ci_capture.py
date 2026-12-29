#!/usr/bin/env python3
"""Run the real NoteStrike window in --capture mode and verify the PNGs.

Usage: ci_capture.py NOTESTRIKE_BINARY OUT_DIR [--gallery]

Captures the real NoteStrike desktop window across Strike Dark Studio, Warm
Paper Light, Live Markdown Split Preview, Find & Replace, Command Palette,
Damaged UTF-8 diagnostics, About dialog, Empty Quick-Start state, Crash
Recovery, and Compact 420x600 layouts using isolated throwaway data folders
via NOTESTRIKE_DATA_DIR. Standard library only.
"""

import json
import os
import pathlib
import struct
import subprocess
import sys
import zlib

WIDTH, HEIGHT = 1120, 720
TIMEOUT_SECONDS = 120

CHECKLIST_FIXTURE = (
    "NoteStrike 0.2 — Release Checklist\r\n\r\n"
    "- Verify atomic save (temp file + fsync + rename) and SHA-256 checks\r\n"
    "- Confirm UTF-8, UTF-16 LE/BE, and Windows-1252 round trips\r\n"
    "- Inspect external-change and read-only safeguards\r\n"
    "- Validate WCAG 2.1 AA contrast across Strike Dark & Warm Paper Light\r\n"
    "- Test Ctrl+Shift+P Command Palette keyboard scrolling and execution\r\n"
)

MARKDOWN_FIXTURE = (
    "# NoteStrike Studio Overview\n\n"
    "**NoteStrike** is a *byte-honest* plain-text and Markdown desktop editor "
    "with `fsync` atomic saves and [[Release Checklist]] tracking.\n\n"
    "> Every byte stays transparent — never silent encoding loss.\n\n"
    "## Verification Tasks\n"
    "- [x] Synchronized wrap-aware line-number gutter\n"
    "- [x] Real Bold, SemiBold, and Italic OS font faces\n"
    "- [ ] Review [[Architecture Notes]] before tagging v0.2.2\n\n"
    "```rust\n"
    "let snapshot = document::save(&request)?;\n"
    "assert_eq!(snapshot.len, encoded_bytes);\n"
    "```\n"
)

ARCH_FIXTURE = (
    "# Architecture Notes\n\n"
    "Linked from [[studio-overview]].\n"
)

DAMAGED_UTF8_BYTES = (
    b"Sample damaged UTF-8 file (sample data)\n"
    b"This line is fine: caf\xc3\xa9\n"
    b"This byte is invalid: \xff <- reported, not hidden\n"
    b"unix line\n"
    b"windows line\r\n"
)


def png_report(path: pathlib.Path, min_w: int, min_h: int) -> str:
    data = path.read_bytes()
    if len(data) < 4000 or not data.startswith(b"\x89PNG\r\n\x1a\n"):
        raise SystemExit(f"{path.name}: capture is missing or incomplete ({len(data)} bytes)")
    width, height = struct.unpack(">II", data[16:24])
    if width < min_w or height < min_h:
        raise SystemExit(f"{path.name}: unexpected dimensions {width}x{height} < {min_w}x{min_h}")
    offset, idat = 8, bytearray()
    while offset < len(data):
        length = struct.unpack(">I", data[offset : offset + 4])[0]
        if data[offset + 4 : offset + 8] == b"IDAT":
            idat.extend(data[offset + 8 : offset + 8 + length])
        offset += length + 12
    distinct = len(set(zlib.decompress(idat)))
    if distinct < 24:
        raise SystemExit(f"{path.name}: capture lacks visible content ({distinct} byte values)")
    return f"{path.name}: {width}x{height}, {len(data)} bytes"


def capture(
    binary: pathlib.Path,
    out_dir: pathlib.Path,
    name: str,
    theme: str,
    extra: list,
    files: list,
    size: tuple = (WIDTH, HEIGHT),
    setup_recovery: bool = False,
    zoom_percent: int = 100,
) -> pathlib.Path:
    w, h = size
    data_dir = out_dir / f"data-{name}"
    data_dir.mkdir(parents=True, exist_ok=True)
    (data_dir / "settings.json").write_text(
        json.dumps(
            {
                "theme": theme,
                "sidebar_open": True,
                "line_numbers": True,
                "zoom_percent": zoom_percent,
            }
        ),
        encoding="utf-8",
    )
    if setup_recovery:
        rec_dir = data_dir / "recovery"
        rec_dir.mkdir(parents=True, exist_ok=True)
        orphan = {
            "format": "notestrike-recovery-1",
            "tab_id": 1,
            "position": 0,
            "title": "release-checklist.txt",
            "path": str((out_dir / "workspace" / "release-checklist.txt").resolve()),
            "text": CHECKLIST_FIXTURE + "- Unsaved hotfix note captured before power cut\n",
            "encoding": "utf-8",
            "utf16_bom": False,
            "eol": "CRLF",
            "invalid_sequences": 0,
            "first_invalid_offset": None,
            "base_hash": None,
            "base_len": None,
            "saved_unix": 1766990000,
        }
        (rec_dir / "aborted-session__0001.json").write_text(
            json.dumps(orphan, indent=2), encoding="utf-8"
        )

    png = out_dir / f"notestrike-{name}.png"
    if png.exists():
        png.unlink()
    command = [
        str(binary),
        "--capture",
        str(png),
        str(w),
        str(h),
        *extra,
        *[str(f) for f in files],
    ]
    env = dict(os.environ, NOTESTRIKE_DATA_DIR=str(data_dir))
    print("+", " ".join(command), flush=True)
    result = subprocess.run(
        command, env=env, timeout=TIMEOUT_SECONDS, capture_output=True, text=True
    )
    if result.stdout:
        print(result.stdout, end="")
    if result.stderr:
        print(result.stderr, end="", file=sys.stderr)
    if result.returncode != 0:
        raise SystemExit(f"{name}: notestrike exited with {result.returncode}")
    print(png_report(png, w, h), flush=True)
    return png


def main() -> None:
    args = sys.argv[1:]
    gallery = False
    if "--gallery" in args:
        gallery = True
        args.remove("--gallery")
    if len(args) != 2:
        raise SystemExit(__doc__)

    binary = pathlib.Path(args[0]).resolve()
    out_dir = pathlib.Path(args[1]).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)

    ws_dir = out_dir / "workspace"
    ws_dir.mkdir(parents=True, exist_ok=True)
    checklist = ws_dir / "release-checklist.txt"
    markdown_doc = ws_dir / "studio-overview.md"
    arch_doc = ws_dir / "Architecture Notes.md"
    damaged = ws_dir / "sample-damaged.txt"

    checklist.write_text(CHECKLIST_FIXTURE, encoding="utf-8", newline="")
    markdown_doc.write_text(MARKDOWN_FIXTURE, encoding="utf-8", newline="\n")
    arch_doc.write_text(ARCH_FIXTURE, encoding="utf-8", newline="\n")
    damaged.write_bytes(DAMAGED_UTF8_BYTES)

    capture(
        binary,
        out_dir,
        "editor-dark",
        "dark",
        ["--folder", str(ws_dir)],
        [checklist, markdown_doc],
    )
    capture(
        binary,
        out_dir,
        "editor-light",
        "light",
        ["--folder", str(ws_dir)],
        [markdown_doc, checklist],
    )
    capture(
        binary,
        out_dir,
        "md-preview-dark",
        "dark",
        ["--folder", str(ws_dir), "--preview", "--sidebar-tab", "outline"],
        [markdown_doc],
    )
    capture(
        binary,
        out_dir,
        "find-replace-dark",
        "dark",
        ["--folder", str(ws_dir), "--find", "save", "commit"],
        [checklist],
    )
    capture(
        binary,
        out_dir,
        "command-palette-dark",
        "dark",
        ["--folder", str(ws_dir), "--palette"],
        [checklist],
    )
    capture(
        binary,
        out_dir,
        "damaged-utf8-dark",
        "dark",
        ["--folder", str(ws_dir), "--sidebar-tab", "info"],
        [checklist, damaged],
    )
    capture(
        binary,
        out_dir,
        "about-dark",
        "dark",
        ["--about"],
        [checklist],
    )
    capture(
        binary,
        out_dir,
        "compact",
        "dark",
        [],
        [checklist],
        size=(420, 600),
    )
    capture(
        binary,
        out_dir,
        "crash-recovery",
        "dark",
        [],
        [],
        size=(960, 640),
        setup_recovery=True,
    )
    capture(
        binary,
        out_dir,
        "compact-recovery",
        "dark",
        [],
        [],
        size=(420, 600),
        setup_recovery=True,
    )
    if gallery:
        capture(
            binary,
            out_dir,
            "empty-dark",
            "dark",
            [],
            [],
        )


if __name__ == "__main__":
    main()
