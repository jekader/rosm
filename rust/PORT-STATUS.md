# ROSM port status

Snapshot: 2026-12-10, branch `rust-port`, item 41 checkpoint on `2046bab825`
(remote-control server on top of durability), after validator-parity round 2
and performance round 2. ROSM is the pure-Rust rewrite of JOSM: a headless
editor core, the `rosm` CLI and the `rosm-gui` desktop editor. The Java
checkout stays as reference only (ADR-015).

## Milestones (MAP.md)

| Milestone | Status | What ships |
| --- | --- | --- |
| **M1 open-edit-save** | **done** | `rosm-core` data model, OSM XML/PBF read+write, snapshot undo/redo, add/move/delete/draw/split/combine/reverse/merge/tag commands with relation handling and JOSM reverse-tag correction; 52 workflow oracle cases, byte-identical XML save, JOSM reads the written PBF |
| **M2 download-upload** | **done** | OSM API 0.6 client in `rosm-core::api` (capabilities, bbox and object downloads, changeset create/close, diff upload, typed 409 conflicts, OAuth2 refresh); GUI OAuth authorization, download/upload dialogs, conflict resolution and changeset manager |
| **M3 map GUI** | **done** | `eframe`/`egui`/wgpu shell: map viewport, data/imagery/GPX layers, selection and editing tools, tag inspector, docks, shortcuts, headless `--screenshot`/`--bench-frames`; feature inventory in `rust/gui/FEATURES.md` |
| **M4 depth** | **done** | Relations editor/list, presets (JOSM XML engine), imagery, search/filters, MapCSS map paint (incl. SVG icons), the full validator suite, history browser, notes, changeset manager, remote control, sessions, photo/GPX mapping |
| **M5 extensions** | **done** | `Plugin` trait + registry, two built-in plugins, Preferences → Plugins with reload, and a `wasmi` WASM guest host behind the opt-in `wasm` feature (ADR-031) |

All five MAP milestones are complete, including the WASM plugin host M5
originally deferred.

## Stages since the last status

- **Performance round 1 (item 35).** The validator no longer times out: a full
  Liechtenstein run is 98.9 s instead of stopping after 25 min (crossing ways,
  highways, power lines, unconnected ways and the MapCSS checker were
  quadratic). Country render is 1.4x and close render up to 2.9x faster.
- **Performance round 2 (item 36).** PBF parse 0.91 s → 0.60–0.65 s
  (`miniz_oxide` inflate), shared tag storage instead of per-primitive clone,
  scanline polygon fill, indexed validator/MapCSS lookups. Numbers and the
  remaining costs are in `PERFORMANCE.md`.
- **Validator parity round 1 + 2 (item 37).** Preset-driven `TagChecker`,
  MapCSS spatial selectors and regex-aware scanning, multipolygon/intersection
  passes, unconnected-way connection walk and document order. On
  `liechtenstein-latest.osm.pbf`: **74 errors / 1,742 warnings / 2,630 other**
  vs JOSM **74 / 1,751 / 2,630**; 27 of the 29 producing test classes match
  exactly. `rust/validator-parity/` reproduces it; differences are in
  `VALIDATOR-PARITY.md`.
- **Workflow-oracle coverage.** The JOSM oracle in `rust/workflow-cases` grew from 26 to
  52 cases: relation member add/remove/move/role/type/sort, purge, detach from relations,
  delete with references and detaching, multipolygon create/update, align in line/circle,
  create circle, distribute nodes and along a way, join node to way, unglue shared and
  self-crossing nodes, simplify, split at a segment, delete a way segment, mirror and close
  way. Four port bugs were found and fixed: `delete_with_references` cascaded further than
  JOSM, align-in-line and align-in-circle computed in lat/lon instead of JOSM's EastNorth
  geometry (circle also redistributed angles instead of keeping them), and create-circle now
  follows JOSM's exact arc distribution and orientation. Known differences are listed in
  `rust/HANDOFF.md`.
- **Editing-actions audit.** Non-branching way sequences, shared child
  objects, Update multipolygon, select-by-internal-point double-click, Update
  selection/modified, Download parent ways/relations, and relation-list
  duplicate/delete/recent. Audited in `rust/gui/FEATURES.md`.
- **Durability.** Automatic backups, crash detection/recovery and session
  restore (layers, viewport, active layer), plus Preferences → Backup. Docs in
  `rust/gui/DESIGN.md`, images under `rust/gui/docs/`.
- **Remote control.** Loopback-only HTTP listener with the documented commands,
  per-feature Allow once / Always / Deny, persistent `[remote]` decisions and
  plain or gzip OSM XML/PBF imports.
- **Plugins.** Trust allow-list (`[plugin_trust]`, path → SHA-256), richer hook
  context (data summary, selection with tags, viewport bbox), text overlays and
  a second example guest.

## What is fully ported

- **`rosm-core`** — OSM model and id generator; OSM XML and PBF I/O (zlib and
  gzip inflate, dense nodes, full metadata); exact undo/redo; every edit
  command the GUI uses; geometry actions (orthogonalize, align, distribute,
  join areas, update multipolygon); search expressions; preset XML engine;
  validator; OSM API 0.6; plugin trait, registry and WASM host.
- **`rosm` CLI** — `project` (all 14 JOSM `Proj` classes and the DMS parser),
  `validate` (the complete JOSM validator family, MapCSS tag checker subset,
  MapRoulette GeoJSON output), `edit` (workflow scripts, XML/PBF save,
  download/upload), plus byte-compatible `--help` and `--version`. The recorded
  CLI replay is 397/397 at 0.0% fallback.
- **`rosm-gui`** — the complete desktop editor shell and the feature set in
  `FEATURES.md`: map modes and tools, tag/preset/relation editing, validator,
  layers, styles, search/filter, download/upload/conflict flow, history,
  changesets, notes, remote control, sessions, autosave/recovery, GPX/photo
  mapping.
- **Plugins** — one trait for built-in Rust modules and WASM guests; enable
  state in `[plugins]`; Preferences lists, reloads and shows each module's
  SHA-256. A guest outside the user plugin directory is disabled until its
  exact hash is trusted in `[plugin_trust]`; a changed hash drops the entry.
  Guests get read-only findings, map overlays (marker, line, arrow, text) and
  a hook context with the data summary, the selection with tags and the
  viewport box, JSON over linear memory with host-enforced size/fuel limits.

## Deferred (with reasons)

| Area | Status and reason |
| --- | --- |
| **Audio playback** | Deferred: this build has no audio backend. Photos and audio files import, draw markers and carry time/duration; the media window says playback is deferred and asks for a system player. JOSM's `PlayHeadDragMode` and audio preferences are not ported. |
| **Plugin publisher signatures** | Deferred: the SHA-256 allow-list and sandbox limits are in place, but there is no publisher identity, signature file or key distribution/trust-root model. Trust is content-addressed and local: a module outside the user plugin directory needs an explicit `[plugin_trust]` entry, and changed bytes drop it. JOSM's Java jar loader/plugin API is out of scope (ADR-017). |
| **Language translations** | Deferred: `i18n-rs` provides `marktr`/`marktrc`/`escape`, but only the English shell strings ship. The Preferences language selector is stored, yet no translated catalogs were imported and CLI output deliberately stays byte-identical to JOSM's English wording. |
| **WASM guest API breadth** | Deferred: guests can only add validator findings and map overlays. The hook context has data-summary counts, selected primitives with tags and the viewport bbox, and overlays include text, but there is no document editing, filesystem, network/WASI, settings or menu API, and `env.log` is the only host import; a capability model is future work (ADR-031). |
| **Validator parity tail** | 27 of 29 producing classes match exactly. The remaining `Tag checker (MapCSS based)` differs by 10 warnings and `Unconnected highways` by one; the cause and reproducer are in `VALIDATOR-PARITY.md`. No core `TagChecker` port back into `rosm-core` is planned, since the GUI preset path is the product path. |
| **Bridge backlog / obligations** | The M1–M5 product milestones are done, but `rust-anything obligations --check` still reports roughly 1.6k uncovered Java exports. Those need application state, Swing types, checked exceptions or platform hooks, so they remain reference-track backlog rather than editor features. |
| **Swing parity, web help, online reachability** | Intentional: the GUI is a new egui design (ADR-016), the help browser is offline, and the internet-tag online reachability check is omitted because it is a live service. |

## Verification (clean run, item 41)

The three target directories under `~/code` were removed before this run.
Everything was built and tested from scratch with
`CARGO_BUILD_JOBS=1 CARGO_PROFILE_DEV_DEBUG=0` and
`TMPDIR=/home/jekader/code/tmp`.

| Suite | Result |
| --- | --- |
| `rosm-core` — `cargo test` | **395 passed, 0 failed** (367 library + 7 `api_editor` + 20 `api_mock` + 1 `workflow_cases`; other bins and doc-tests have no cases) |
| `rosm-core` — `cargo test --features wasm` | **411 passed, 0 failed** (380 library + 7 + 20 + 3 `wasm_plugin` + 1) |
| `rosm` — `cargo test` | **201 passed, 0 failed** (183 library + 1 recorded-cases harness running all 397 trycmd cases + 7 `edit_api` + 6 `local_offline` + 4 `runjosm`) |
| Recorded CLI replay | **397/397 passed, fallback rate 0.0%** (`rust-anything app replay` against `rust/app/target/debug/rosm`) |
| `rosm-gui` — `cargo test` | **676 passed, 0 failed, 1 ignored** (the ignored test is the live OpenStreetMap tile fetch, marked `network`) |

No failure or flake was observed in the clean run. The two new `rosm-core`
gzip tests and the GUI remote-import test are included in the counts above.

## Binaries

Debug-profile binaries are copied to `/home/jekader/rosm-demo/`:

- `rosm` — the CLI (`--help`, `--version`, `project`, `validate`, `edit`)
- `rosm-gui` — the desktop editor (`--help`, `--screenshot`, `--bench-frames`,
  `--bench-perf`, `--validate-dump`)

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

# Tests (environment rules above)
cd rust/rosm-core && cargo test && cargo test --features wasm
cd rust/app       && cargo test
cd rust/gui       && cargo test
```

Plugins are read from `ROSM_PLUGINS_DIR`, else
`$XDG_CONFIG_HOME/rosm/plugins`, else `~/.config/rosm/plugins`. Preferences →
Plugins lists built-in and WASM modules, enables them, reloads the directory
without a restart, shows each module's SHA-256 and flags guests loaded from
outside the user plugin directory. Such a guest is disabled until the user
trusts that exact hash; the allow-list is the `[plugin_trust]` table in
`config.toml`.
