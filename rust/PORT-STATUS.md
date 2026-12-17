# ROSM port status

Snapshot: 2026-12-14, branch `rust-port`, item 122 documentation pass on
`369084b95e` (the item-120 verification is `2f674336ac`, the item-41
checkpoint `2046bab825`). ROSM is
the pure-Rust rewrite of JOSM: a headless editor core, the `rosm` CLI and the
`rosm-gui` desktop editor. The Java checkout stays as reference only
(ADR-015).

## Milestones (MAP.md)

| Milestone | Status | What ships |
| --- | --- | --- |
| **M1 open-edit-save** | **done** | `rosm-core` data model, OSM XML/PBF read+write, snapshot undo/redo, add/move/delete/draw/split/combine/reverse/merge/tag commands with relation handling and JOSM reverse-tag correction; 60 workflow oracle cases, byte-identical XML save, JOSM reads the written PBF |
| **M2 download-upload** | **done** | OSM API 0.6 client in `rosm-core::api` (capabilities, bbox and object downloads, changeset create/close, diff upload, typed 409 conflicts, OAuth2 refresh); GUI OAuth authorization, download/upload dialogs, conflict resolution and changeset manager |
| **M3 map GUI** | **done** | `eframe`/`egui`/wgpu shell: map viewport, data/imagery/GPX layers, selection and editing tools, tag inspector, docks, shortcuts, headless `--screenshot`/`--bench-frames`; feature inventory in `rust/gui/FEATURES.md` |
| **M4 depth** | **done** | Relations editor/list, presets (JOSM XML engine), imagery, search/filters, MapCSS map paint (incl. SVG icons), the full validator suite, history browser, notes, changeset manager, remote control, sessions, photo/GPX/audio mapping |
| **M5 extensions** | **done** | `Plugin` trait + registry, two built-in plugins, Preferences → Plugins with reload, and a `wasmi` WASM guest host behind the opt-in `wasm` feature (ADR-031), now with commands, settings, a log ring, map modes and the ABI v2.4 surface; the bundled Buildings tools guest and the two example guests (`hello_overlay`, `mark_benches`) exercise it |

All five MAP milestones are complete, including the WASM plugin host M5
originally deferred.

## Areas added since the item-41 status

- **Validator parity rounds.** Preset-driven `TagChecker`, MapCSS spatial
  selectors, multipolygon/intersection passes, unconnected-way walk and
  document order. On the Liechtenstein extract the dump is now
  **4,451 findings** (74 errors / 1,747 warnings / 2,630 other) against JOSM's
  4,455; 27 of the 29 producing classes match exactly. Repro and residual
  analysis in `VALIDATOR-PARITY.md`.
- **Performance rounds 1-6.** Validator **229.5 s → 21.5-21.9 s**, a tag edit
  **138 ms → under 0.1 ms**, `split-way` 1.2 → **0.7 ms**, PBF parse
  0.92 s → **0.67-0.71 s** (best 0.60-0.65 s), full-run peak RSS **574 MiB**
  and a 4,500-command session **1,241.5 → 586.7 MiB**. Copy-on-write undo
  snapshots, persistent `PMap` data sets with leaf compaction, indexed
  validator/MapCSS lookups, an integer-key hasher and scanline area fills.
  All measurements in `PERFORMANCE.md`.
- **Workflow-oracle coverage.** 22 → **52** cases in the oracle round and
  **60** today (the 8 orthogonalize cases came with the orthogonalize port):
  relation members, purge, detach, reference-aware delete, multipolygon
  create/update, align, create circle, distribute, join/unglue, simplify,
  split/delete segment, mirror, close way. Four port bugs were found and
  fixed; known differences are in `rust/HANDOFF.md`.
- **Preset catalogue.** The full JOSM `defaultpresets.xml` (646 KB,
  **914 presets**) is embedded and parsed, with nested groups (icons and name
  contexts), menu separators, chunks, fields, matching rules (including
  `match_expression`), JOSM's ranked selector search, relation roles and a GUI
  form covering every widget in the catalogue (combos with list-entry
  metadata and `values_from`, multiselects, checks, check groups, optional
  headings and text options) with multi-selection mixed/partial state and
  per-primitive apply filtering. Regions are validated where JOSM validates
  them, template context switches and name templates are evaluated, the
  relation-role applicability exception is ported and the Presets menu
  interleaves groups and items like JOSM. The preset preferences are exposed.
  The upstream-vs-embedded audit, the remaining localization stage and the
  custom preset sources are in [`PRESETS.md`](PRESETS.md).
- **Relation editor and parity pass.** Member table with ordering variants,
  JOSM filter syntax, parent list, hover/zoom, add by id, one-request member
  download, drag reorder, preset roles and create-from-selection.
- **Localization rounds 1-5.** A string catalog with **1,740 English
  msgids**, twelve JOSM-derived catalogs, live language switching and
  localized menus, docks, inspectors, dialogs, file selector, tool hints, help
  topics and status messages. German, Russian, Hebrew, Arabic, Simplified and
  Traditional Chinese and Japanese are complete (100%); French (56%) and
  Spanish (57%) are over half, Dutch, Italian and Brazilian Portuguese are at
  9-10%. CJK text wraps through character-level break opportunities
  (`ui/cjk.rs`, kinsoku rules) and Noto Sans CJK SC renders it.
- **Imagery.** An offset model persisted in the session with dock controls
  and Ctrl+drag, and slippy/WMS/template source kinds with an add-source
  dialog, validation and per-tile WMS `GetMap` requests. The Imagery menu adds
  the JOSM catalogue with location suggestions, coverage and zoom filtering,
  tile info/bounds overlays and an on-disk tile cache with its management
  dialog.
- **Plugins.** The WASM ABI grew commands, `run_command` host actions,
  per-plugin settings, a log ring, richer hook context (data summary,
  selection with tags, viewport) and map modes; the ABI is v2.4 (major 2 plus
  the additive 2.1-2.4 fields: hover/preview/refs, key events and cursor
  angle, named refs, address nodes and membership/delete ops). The GUI has
  plugin menu entries, a mode toolbar, a log panel and settings persistence,
  and the bundled Buildings tools guest plus the two in-tree examples run on
  it.
- **Conflict merge.** A three-way merge model for upload conflicts, with a
  merge window for tags, geometry and membership conflicts.
- **Search depth.** JOSM's search grammar (tokenizer, parser, evaluator), a
  results panel with counts and actions, live parse errors with position and
  a recent-expression history.
- **Map-mode rework and painting budget.** One JOSM-style select/move mode
  plus four editing modes; map painting is bounded by a vertex budget with an
  LOD ladder, measured by `--bench-vertices`.
- **UX passes and owner bug fixes.** Map context menu, dropped files,
  searchable shortcut sheet, status-bar counts, scale bar, zoom-sized node
  dots, compact dock tabs, file picker everywhere, right-drag pan,
  selected-area fill and diagonal polygon edges; the style cache is keyed by
  the exact zoom (the "same size while zooming" symptom) and building areas
  fill fully so courtyards no longer look like nested squares.
- **Durability and remote control (extended).** Backups, crash recovery and
  session restore were already in; this run added atomic config/session
  writes under a lock, headless script state isolation, gzip OSM XML/PBF
  remote imports and more remote-control tests.
- **Wayland, HiDPI and the map cursor.** eframe links both the Wayland and
  X11 backends, winit picks native Wayland when `WAYLAND_DISPLAY` is set
  (`WINIT_UNIX_BACKEND` forces one), the startup banner reports
  session/backend/XWayland, the monitor scale reaches the interface scale, and
  the JOSM cursor artwork is the default on every platform, XWayland included.

## Areas added since the item-69 verification

- **Notes depth (item 74).** `rosm-core` downloads notes with a limit, paging,
  gzip/JSON decoding and area errors. The GUI has a notes dock list with
  filters, ages and per-note actions, a note detail window, layer bounds,
  markers coloured by status, map picking and a drawn notes box, plus script
  commands for the dock and the detail.
- **Changeset manager depth (item 75).** Search by view, user and mine with
  paging; contents grouped by type with tags and selectable objects; close
  confirmation, a browser link and download into a layer; upload into a new or
  an existing open changeset. Mock-API tests cover queries, discussion,
  comments, close and uploads to an existing target.
- **Validator autofix (item 76).** Safe fixes for duplicate nodes and ways and
  for a building outline fully contained in another, per-class Fix actions and
  a fix summary in the validator, with report-only classes left untouched.
- **Download extent unions and the remembered area (item 77).** Several
  extents combine into one union, the last download area is remembered, and
  select-drag uses the exact hit target.
- **GPX depth (item 78).** Core GPX elevation, track statistics and track
  edits; GUI track panel, gradient colouring, elevation profile and per-point
  colours in the way stroke mesh.
- **Way meshes (item 73).** A thick-polyline mesh builder that matches egui's
  tessellation exactly, cached in the pan recording; the tessellation share
  fell at every view (numbers in `PERFORMANCE.md`).
- **Pan shape cache (item 71).** A full-detail paint is recorded as shape
  groups and replayed while the view stays inside a 25% pre-rendered margin:
  pan-country **367.6 → 228.1 ms/frame**, pan-close **453.7 → 260.8 ms/frame**.
- **Layers dock rework (item 72).** One row per layer with a context menu.
- **Preset and MapCSS search terms (item 70).** Search over the preset
  catalogue and MapCSS selector search terms.
- **Golden render suite (item 79).** 11 committed golden frames (map zooms,
  docks, dialogs, GPX, themes) rendered through the real `--screenshot` path
  and compared with mean/fraction budgets; the byte-identical determinism run
  is `#[ignore]`d, and `ROSM_GOLDEN_UPDATE=1` regenerates the goldens after a
  deliberate visual change.

## What is fully ported

- **`rosm-core`** - OSM model and id generator; OSM XML and PBF I/O (zlib and
  gzip inflate, dense nodes, full metadata); exact undo/redo; every edit
  command the GUI uses; geometry actions (orthogonalize with JOSM's full
  algorithm, align, distribute, join areas, update multipolygon); search
  expressions; preset XML engine; validator; OSM API 0.6; plugin trait,
  registry and WASM host.
- **`rosm` CLI** - `project` (all 14 JOSM `Proj` classes and the DMS parser),
  `validate` (the complete JOSM validator family, MapCSS tag checker subset,
  MapRoulette GeoJSON output), `edit` (workflow scripts, XML/PBF save,
  download/upload), plus byte-compatible `--help` and `--version`. The
  recorded CLI replay is 397/397 at 0.0% fallback.
- **`rosm-gui`** - the complete desktop editor shell and the feature set in
  `FEATURES.md`: map modes and tools, tag/preset/relation editing, validator,
  layers, styles, search/filter, download/upload/conflict flow, history,
  changesets, notes, remote control, sessions, autosave/recovery, GPX/photo/audio
  mapping, imagery offsets and WMS sources.
- **Plugins** - one trait for built-in Rust modules and WASM guests; enable
  state in `[plugins]`; Preferences lists, reloads and shows each module's
  SHA-256. A guest outside the user plugin directory is disabled until its
  exact hash is trusted in `[plugin_trust]`; a changed hash drops the entry.
  Guests get findings, map overlays (marker, line, arrow, text), menu commands,
  map modes (pointer/key events returning an allow-listed, one-undo edit op
  list), per-plugin settings and a log ring, JSON over linear memory with
  host-enforced size/fuel limits. The ABI is v2.4 (major 2 plus the additive
  2.1-2.4 fields); the bundled Buildings tools guest and the two examples are
  in-tree.

## Open and deferred (with reasons)

| Area | Status and reason |
| --- | --- |
| **Nested-squares map artifact** | **Open, awaiting an owner reproducer.** A live window showed nested grey rectangles and a red "0". The exact-zoom `StyleCache` key bug was found and fixed, but the artifact was not reproduced headlessly; the remaining candidates are screen-sized icon markers and a clamped MapCSS label. Details in `rust/gui/SQUARES.md`. |
| **MapCSS residual** | **Open.** The validator matches JOSM except 5 MapCSS warnings and one unconnected highway. The MapCSS tag checker is ~10.8 s of the 21.5 s run (core checks 7.9-8.3 s, preset checker 2.3-2.7 s): link rules still evaluate from the child side and huge-area queries re-scan candidates. `PERFORMANCE.md` and `VALIDATOR-PARITY.md`. |
| **Audio playback** | Partial: `paplay` (PulseAudio) and `aplay` (ALSA) are spawned for playback (WAV/FLAC/OGG through paplay, WAV through aplay), the audio window has Play/Pause/Stop, seek, Prev/Next, a sync offset and a clock, `PlayHeadDragMode` moves the play head along the GPX track from the map, and Preferences → Audio chooses the player, the default sync offset and the play-head colour. Remaining: the external players cannot start mid-file, so a seek moves the clock and marker but not the sound; MP3/M4A/Opus need a decoder the players do not have; there is no waveform display, volume mixer or recording. |
| **Plugin publisher signatures** | Deferred: the SHA-256 allow-list and sandbox limits are in place, but there is no publisher identity, signature file or key distribution/trust-root model. Trust is content-addressed and local. JOSM's Java jar loader/plugin API is out of scope (ADR-017). |
| **Language translations** | Partial: twelve JOSM-derived catalogs ship (de/fr/es/nl/it/pt_BR/ru/he/ar/zh_CN/zh_TW/ja) over the English source (1,738 msgids). `lang/COVERAGE.md` is generated by `tools/josm-translations`: German, Russian, Hebrew, Arabic, Simplified and Traditional Chinese and Japanese are complete (100%), French 56%, Spanish 57%, the rest 9-10%; a miss falls back to English. Hebrew and Arabic also drive the right-to-left layout (`Language::direction`, a persisted Auto/LTR/RTL override) through the `ui/rtl.rs` helpers and the UAX #9 subset in `src/bidi.rs`; epaint 0.38 shapes Arabic with HarfBuzz but has no bidi of its own, which is why ordering happens at the string boundary. `egui::Grid` has no RTL mode, so the Server tab mirrors cell by cell while the preset list, Shortcuts table, validator tables, user list, history tag table, relation member table and Advanced config grid stay LTR. Tests enforce non-empty translations and identical `{n}` placeholder sets, and CLI output stays byte-identical English. |
| **WASM guest API breadth** | Partial: guests can add findings and overlays, expose commands, offer map modes (pointer/key events whose allow-listed edit ops become one undoable command), read/write capped per-plugin settings and write the log ring; the ABI is v2.4 (major 2 plus additive minor fields). `env.log`, `env.get_setting` and `env.set_setting` are the only imports; there is no unrestricted document editing, filesystem, network/WASI or general menu API (ADR-031). |
| **Bridge backlog / obligations** | The M1-M5 product milestones are done, but `rust-anything obligations --check` still reports roughly 1.6k uncovered Java exports. They need application state, Swing types, checked exceptions or platform hooks, so they remain reference-track backlog rather than editor features. |
| **Swing parity, web help, online reachability** | Intentional: the GUI is a new egui design (ADR-016), the help browser is offline, and the internet-tag online reachability check is omitted because it is a live service. |

## Verification (item 122)

Run on 2026-12-14 at `369084b95e` plus the item-122 documentation changes,
with `CARGO_BUILD_JOBS=1 CARGO_PROFILE_DEV_DEBUG=0` and
`TMPDIR=/home/jekader/code/tmp` (`RUST_MIN_STACK=8388608` for the wasm fuel
test). The target directories were warm from the item-120 build, so this was
not a from-scratch run. Every suite finished green; one first-pass `runjosm`
failure did not reproduce (all four tests passed on the rerun).

| Suite | Result |
| --- | --- |
| `rosm-core` - `cargo test` | **524 passed, 0 failed** (492 library + 7 `api_editor` + 24 `api_mock` + 1 `workflow_cases`; other bins and doc-tests have no cases) |
| `rosm-core` - `cargo test --features wasm` | **577 passed, 0 failed** (540 library + 7 + 24 + 5 `wasm_plugin` + 1) |
| `rosm` - `cargo test` | **226 passed, 0 failed** (206 library + 1 recorded-cases harness running all 397 trycmd cases + 7 `edit_api` + 8 `local_offline` + 4 `runjosm`) |
| Recorded CLI replay | **397/397 passed, fallback rate 0.0%** (`rust-anything app replay --build rust/app/target/debug/rosm .`) |
| `rosm-gui` - `cargo test` | **1,130 passed, 0 failed, 4 ignored** (1,121 library + 2 bare-copy + 1 golden + 1 HiDPI + 2 plugin examples + 2 UI glyphs + 1 window-sweep subset; the ignored ones are the audio smoke, the network tile fetch, the golden determinism run and the full sweep) |
| Golden determinism | **1 passed** (`cargo test --test golden -- --ignored`: every case rendered twice, byte-identical) |
| `--validate-dump` on Liechtenstein | **4,451 findings** (74 errors / 1,747 warnings / 2,630 other), md5 `40d42cacdb1ee7897806ab6d221b15a8` unchanged; against JOSM's 4,455 five MapCSS rows and one unconnected-highway row remain, itemized in `VALIDATOR-PARITY.md` |
| Buildings tools guest | **44 passed, 0 failed** (`cargo test` in `rust/gui/plugins/buildings_tools`) |
| Workflow oracle | **60/60 cases match JOSM** (the `workflow_cases` test in both core runs) |
| `tools/check-features.py` | **14 claims checked (11 ported, 3 missing): all consistent** |

The golden suite has 14 cases and every one matched its committed golden; no
golden was regenerated. The JOSM dump itself is not byte-stable between runs:
only the `Unconnected highways` parent-way choice changes
(HashMap/identity order), and the MapCSS rows are stable.
`tools/check-features.py` is the grep-style guard described in
`rust/gui/FEATURES.md`: it proves that the named rows and code markers still
agree, not that the actions behave.

## Binaries

Debug-profile binaries are installed in `/home/jekader/rosm-demo/` (copied to
a temporary name and moved into place) and smoke-tested: `rosm --version`
prints the JOSM-compatible version line and `rosm-gui --screenshot` renders
headlessly.

- `rosm` - the CLI (`--help`, `--version`, `project`, `validate`, `edit`)
- `rosm-gui` - the desktop editor (`--help`, `--screenshot`, `--bench-frames`,
  `--bench-perf`, `--bench-edit`, `--bench-vertices`, `--validate-dump`)

## How to run

Each crate is its own Cargo workspace.

```sh
# CLI
cd rust/app
cargo run -- --help
cargo run -- validate -i input.osm
cargo run -- project "+proj=merc" "+a=6378137" "+b=6378137" \
    "+nadgrids=@null" "+to" "+proj=longlat" "+datum=WGS84" "+no_defs"
cargo run -- edit -i input.osm -s edit.txt -o output.osm
cargo run -- edit --download 52.52,13.405,52.521,13.406 -o downloaded.osm

# Desktop editor
cd rust/gui
cargo run -- file.osm
cargo run -- --screenshot out.png file.osm   # headless render (needs a GPU adapter)
cargo run -- --bench-frames 60 file.osm
cargo run -- --bench-perf --repeat 3 --frames 10 --size 960x600 file.osm.pbf
cargo run -- --validate-dump out.tsv file.osm.pbf

# Tests (environment rules above)
cd rust/rosm-core && cargo test && cargo test --features wasm
cd rust/app       && cargo test
cd rust/gui       && cargo test

# Recorded CLI replay (from the repository root)
rust-anything app replay --build rust/app/target/debug/rosm .
```

Plugins are read from `ROSM_PLUGINS_DIR`, else
`$XDG_CONFIG_HOME/rosm/plugins`, else `~/.config/rosm/plugins`. Preferences →
Plugins lists built-in and WASM modules, enables them, reloads the directory
without a restart, shows each module's SHA-256 and flags guests loaded from
outside the user plugin directory. Such a guest is disabled until the user
trusts that exact hash; the allow-list is the `[plugin_trust]` table in
`config.toml`.
