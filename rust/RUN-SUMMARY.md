# Run summary

Item 68 end-of-run verification. Branch `rust-port`, HEAD `e03ebc44bf`, 131
commits since the item-41 checkpoint `2046bab825`. Exact test counts are in
`PORT-STATUS.md`; performance detail is in `PERFORMANCE.md`.

## What changed, by area

- **Validator parity** - more parity rounds on the Liechtenstein extract. The
  dump is stable at **4,446 findings** against JOSM's 4,455; 27 of the 29
  producing classes match exactly, `Tag checker (MapCSS based)` is 10 warnings
  short and `Unconnected highways` one long (`VALIDATOR-PARITY.md`).
- **Performance rounds 1-6** - copy-on-write undo snapshots, persistent `PMap`
  data sets with leaf compaction, indexed validator/MapCSS lookups, an
  integer-key hasher, scanline fills and a vertex budget for painting. All
  numbers in `PERFORMANCE.md`.
- **Durability** - automatic backups, crash detection/recovery and session
  restore (layers, viewport, active layer).
- **Remote control** - loopback-only HTTP listener with per-feature
  Allow once / Always / Deny decisions.
- **Plugins** - a `wasmi` WASM host with a wider ABI: commands, per-plugin
  settings, a log ring and richer hook context, on top of the SHA-256 trust
  allow-list.
- **Actions audit** - the remaining way, relation and selection actions filled
  in and audited in `gui/FEATURES.md`.
- **Localization rounds 1-3** - 1,335 English msgids, six JOSM-derived
  catalogs, live language switching, localized menus, docks, dialogs and file
  selector.
- **UX passes** - map context menu, dropped-file opening, searchable shortcut
  sheet, status-bar counts, scale bar, zoom-sized node dots, compact dock
  tabs, file picker everywhere, right-drag pan, selected-area fill.
- **Imagery** - an offset model with dock controls and Ctrl+drag, and
  slippy/WMS/template source kinds with an add-source dialog.
- **Presets** - the full JOSM catalogue imported (914 presets), shown as a
  nested group tree with forms and relation roles.
- **Relation editor + parity pass** - member table with ordering variants,
  JOSM filter syntax, parent list, hover/zoom, add by id, one-request member
  download, drag reorder, preset roles and create-from-selection.
- **Conflict merge** - a three-way merge model for upload conflicts.
- **Search depth** - JOSM's search grammar (tokenizer, parser, evaluator), a
  results panel, and live errors with expression history.
- **Map-mode rework** - one JOSM-style select/move mode plus four editing
  modes.
- **Owner bug fixes** - including the style cache keyed by the exact zoom
  (the "same size while zooming" symptom) and full-fill building areas.

## Numbers that moved

| Measure | Before | Now |
| --- | ---: | ---: |
| Full validator, Liechtenstein | 229.5 s | **21.5-21.9 s** |
| Tag edit | 138 ms | **< 0.1 ms** |
| Slowest edit command (`split-way`) | 1.2 ms | **0.7 ms** |
| PBF parse | 0.92 s | **0.67-0.71 s** (best 0.60-0.65 s) |
| Peak RSS, full run | 550 MiB | **574 MiB** |
| Peak RSS, 4,500-command session | 1,241.5 MiB | **586.7 MiB** |
| Workflow-oracle cases | 22 | **52** (60 today, + orthogonalize) |
| Presets in the catalogue | 59 | **914** |
| English msgids | 135 | **1,335** |

Parse and RSS moved less than the validator and edit numbers: the run peak is
render-bound, and the parse improvements were partly traded back by the
persistent-map switch before `PMap` recovered them.

## Open items

- **Nested-squares artifact** - nested grey rectangles and a red "0" seen in a
  live window. The exact-zoom style-cache bug is fixed, but the artifact was
  not reproduced headlessly and is awaiting an owner reproducer
  (`gui/SQUARES.md`).
- **MapCSS residual** - the last 10 validator warnings and ~10.8 s of the
  validator run are in the MapCSS tag checker; the core checks take 7.9-8.3 s.
- **Unported search terms** - `preset:` and MapCSS selector search are not in
  the search grammar yet.
