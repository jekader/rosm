# MAP — JOSM → Rust whole-app port

Goal: a standalone pure-Rust `josm` app that does what the Java original does (headless engine first, GUI later), with the Java original kept only as reference. Done only when `obligations --check` lists nothing and `app lift` has passed.

## How to read this map
- `DECISIONS.md` — the ADRs (source of truth for what/why).
- `GLOSSARY.md` — domain terms → Rust names.
- `RULES.md` — behaviors the user has corrected (run `rust-anything rules` before porting).
- `research/` — dependency/trap research, one file per topic.
- `app-cases/` — recorded CLI cases (trycmd).
- `rust/PORT_MAP.md` — generated measured state (`rust-anything map --write`); this file is the plan and the claims.

## ADR index
ADR-001 shape (headless first, GUI later) · ADR-002 scope · ADR-003 entry point · ADR-004 equivalence · ADR-005 compatibility · ADR-006 dependencies · ADR-007 targets (Linux) · ADR-008 checkpoints · ADR-009 cutover · ADR-010 worktree · ADR-011 end-state scaffold.

## Waves (plan)
Wave order is dependency-driven, lowest first. Each unit: `open` → `claimed by <session> <date>` → `done` (gate + replay recorded).

- **Wave 0 — recording & front door** (no unit ports): `app record` the headless CLI; `app front-door`; `app replay` 100% at 100% fallback. — **done** (314 cases: `project` + `--version`/`--help`; front door `rust/app` replays 100% at 100% fallback).
- **Wave 1 — coordinates & projections**: `data/coor`, `data/coor/conversion`, `data/projection/datum`, `data/projection/proj`, `data/projection`, `data/projection` CLI (`project` command).
- **Wave 2 — OSM data model**: `data/osm` (model, event, history, search, visitor, pbf), `data/protobuf`.
- **Wave 3 — I/O**: `io` (readers/writers: OSM XML, PBF, Compression), `io/session` (session file).
- **Wave 4 — validation**: `data/validation` (+ `routines`, `tests`, `util`), `data/tagging` (+ `ac`), MapCSS parser (`gui/mappaint/mapcss` — headless parser pulled out).
- **Wave 5 — editing geometry** (from `actions/`): simplify, orthogonalize, align, split, combine, join-areas as headless algorithms; `command` (undo).
- **Wave 6+ — GUI** (Swing → Rust toolkit), `render`, `runjosm`, imagery, remote control, audio, NMEA, plugins (plugins dropped, ADR-005).

The full unit list and port order come from `rust-anything analyze --whole-app` (see `rust/PORT_MAP.md` after `map --write`). This file does not copy it.

## State
| Unit | State |
|---|---|
| Wave 0 (recording + front door) | `done` |
| (all Wave 1+ units) | `open` — none claimed yet |

## Open questions
- Which Rust GUI toolkit for the later GUI wave (decided then, not now).
- Exact crate per dependency — pending `rust/research/*.md` (ADR-006).

## Out of scope (for now)
Swing/AWT GUI (later wave), Java plugin API, non-Linux packaging, production cutover.
