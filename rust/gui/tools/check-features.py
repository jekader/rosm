#!/usr/bin/env python3
"""Check that FEATURES.md rows claiming `ported` still have their code entry.

This is a light grep-style consistency check, not a proof.  Each claim names a
row fragment from FEATURES.md, one or more marker strings and the source files
that must contain them while the row says `ported` (and must not contain them
while it says `missing`).  It catches the usual stale-doc mistake - a row
flipped to ported without the code, or code removed without the row - and it
also fails when a named row disappears from the table.

What it cannot prove: a marker string can exist for a different reason, a
present menu label says nothing about whether the action works, shortcut
collisions or enablement are not checked, and rows not listed in CLAIMS are
not checked at all.  Behaviour stays the job of the test suites.
"""

from __future__ import annotations

import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent  # rust/gui
FEATURES = ROOT / "FEATURES.md"
STATUSES = {"ported", "partial", "missing", "core-ready", "needs core", "later"}


class Claim:
    def __init__(self, row: str, markers: list[tuple[str, list[str]]]) -> None:
        self.row = row
        self.markers = markers


CLAIMS = [
    Claim(
        "DrawBoundariesOfDownloadedDataAction",
        [
            ("Downloaded data boundaries", ["src/ui/menu.rs"]),
            ("show_downloaded_boundaries", ["src/map.rs"]),
        ],
    ),
    Claim(
        "DialogsToggleAction",
        [
            ("Dialogs panel (Tab)", ["src/ui/menu.rs"]),
            ("Key::Tab", ["src/ui/shortcuts.rs"]),
        ],
    ),
    Claim(
        "ViewportFollowToggleAction",
        [
            ("Follow the pointer", ["src/ui/menu.rs"]),
            ("fn follow_pointer_step", ["src/app.rs"]),
        ],
    ),
    Claim(
        "RestartAction",
        [
            ("Restart ROSM with the same arguments", ["src/ui/menu.rs"]),
            ("RESTORE_SESSION_ENV", ["src/restart.rs"]),
        ],
    ),
    Claim(
        "GpxExportAction",
        [
            ("Export GPX…", ["src/ui/menu.rs"]),
            ("fn data_to_gpx", ["src/gpx_export.rs"]),
        ],
    ),
    Claim(
        "ExportRelationToGpxAction",
        [
            ("Write the relation's member ways as GPX tracks", ["src/ui/relations.rs"]),
            ("fn relation_to_gpx", ["src/gpx_export.rs"]),
        ],
    ),
    Claim(
        "RestorePropertyAction",
        [
            ("Restore selected tags", ["src/ui/docks.rs"]),
            ("fn restore_history_tags", ["src/app.rs"]),
        ],
    ),
    Claim(
        "RenameLayerAction",
        [("Rename layer", ["src/ui/docks.rs"])],
    ),
    Claim(
        "DeleteLayerAction",
        [("Delete layer", ["src/ui/docks.rs"])],
    ),
    Claim(
        "ReorderImageryLayersAction",
        [("Move up", ["src/layer_dock.rs"])],
    ),
    Claim(
        "PlayHeadDragMode",
        [("Play head", ["src/ui/mod.rs"])],
    ),
    Claim(
        "ExpertToggleAction",
        [("Expert", ["src"])],
    ),
    Claim(
        "ReportBugAction",
        [("Report a bug", ["src"])],
    ),
    Claim(
        "StatusReportAction",
        [("Status report", ["src"])],
    ),
]


def rows(text: str):
    """The cells of every markdown table row in FEATURES.md."""
    for line in text.splitlines():
        line = line.strip()
        if not line.startswith("|"):
            continue
        yield [cell.strip() for cell in line.strip("|").split("|")]


def contains(marker: str, path: Path) -> bool:
    if path.is_dir():
        files = sorted(path.rglob("*.rs"))
    else:
        files = [path]
    return any(marker in file.read_text(encoding="utf-8", errors="replace") for file in files)


def main() -> int:
    if not FEATURES.is_file():
        print(f"FAIL: {FEATURES} is missing", file=sys.stderr)
        return 1
    table = list(rows(FEATURES.read_text(encoding="utf-8")))
    failures = 0
    ported = missing = 0
    for claim in CLAIMS:
        matched = [cells for cells in table if any(claim.row in cell for cell in cells)]
        if not matched:
            print(f"FAIL {claim.row}: no row in FEATURES.md")
            failures += 1
            continue
        statuses = {
            cell for cells in matched for cell in cells if cell in STATUSES
        }
        if "ported" in statuses:
            ported += 1
            for marker, files in claim.markers:
                if not any(contains(marker, ROOT / file) for file in files):
                    print(
                        f"FAIL {claim.row}: row says ported but {marker!r} is not in "
                        + ", ".join(files)
                    )
                    failures += 1
        elif "missing" in statuses:
            missing += 1
            for marker, files in claim.markers:
                hits = [file for file in files if contains(marker, ROOT / file)]
                if hits:
                    print(
                        f"FAIL {claim.row}: row says missing but {marker!r} is in "
                        + ", ".join(hits)
                    )
                    failures += 1
        else:
            continue
    print(
        f"{len(CLAIMS)} claims checked ({ported} ported, {missing} missing): "
        + ("all consistent" if failures == 0 else f"{failures} failure(s)")
    )
    return 0 if failures == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
