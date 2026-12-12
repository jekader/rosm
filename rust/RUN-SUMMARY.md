# Run summary

Item 80 end-of-run verification. Branch `rust-port`, HEAD `be2d20222f`, 173
commits since the item-41 checkpoint `2046bab825` and 40 since the item-69
verification `ad2601b30a`. Exact test counts are in `PORT-STATUS.md`;
performance detail is in `PERFORMANCE.md`.

## What changed, by area

- **Notes depth (item 74)** - `rosm-core` note download with a limit, paging,
  gzip/JSON decoding and area errors; a GUI notes dock with filters, ages and
  per-note actions, a note detail window, layer bounds, status-coloured
  markers, map picking and a drawn notes box.
- **Changeset manager depth (item 75)** - search by view, user and mine with
  paging; contents grouped by type with tags and selectable objects; close
  confirmation, browser link and download into a layer; upload into a new or an
  existing open changeset, covered by mock-API tests.
- **Validator autofix (item 76)** - safe fixes for duplicate nodes and ways and
  for a building outline inside another, per-class Fix actions and a fix
  summary in the validator.
- **Download extent unions and the remembered area (item 77)** - several
  extents combine into one union, the last area is remembered, and select-drag
  uses the exact hit target.
- **GPX depth (item 78)** - core GPX elevation, track statistics and edits; a
  GUI track panel, gradient colouring, elevation profile and per-point colours
  in the way stroke mesh.
- **Way meshes (item 73)** - a thick-polyline mesh builder that matches egui's
  tessellation exactly and is cached in the pan recording.
- **Pan shape cache (item 71)** - a full-detail paint recorded as shape groups
  and replayed inside a 25% pre-rendered margin.
- **Layers dock rework (item 72)** - one row per layer with a context menu.
- **Preset and MapCSS search terms (item 70)** - search over the preset
  catalogue and MapCSS selector search terms.
- **Golden render suite (item 79)** - 11 committed frames (map zooms, docks,
  dialogs, GPX, themes) compared through the real `--screenshot` path, with a
  byte-identical determinism run and a `ROSM_GOLDEN_UPDATE=1` refresh path.

## Numbers that moved

| Measure | Before | Now |
| --- | ---: | ---: |
| Pan frame, country view | 367.6 ms | **228.1 ms** (1.61x) |
| Pan frame, close view | 453.7 ms | **260.8 ms** (1.74x) |
| Tessellation share, close pan | 24.1% | **20.1%** (way meshes) |
| `rosm-core` tests | 414 | **443** |
| `rosm-core` tests, `--features wasm` | 437 | **466** |
| `rosm-gui` tests | 742 | **814** (plus 2 ignored) |

The recorded CLI replay stays **397/397 at 0.0% fallback**, the workflow oracle
**60/60**, and `--validate-dump` on Liechtenstein **4,451 findings**, md5
`40d42cacdb1ee7897806ab6d221b15a8` unchanged.

## Verification

- Clean build (target directories removed first) with
  `CARGO_BUILD_JOBS=1 CARGO_PROFILE_DEV_DEBUG=0 TMPDIR=/home/jekader/code/tmp`:
  `rosm-core` 443 passed default / 466 with `--features wasm` (wasm fuel test
  with `RUST_MIN_STACK=8388608`), `rosm` 201 passed, `rosm-gui` 814 passed
  with 2 ignored (the network tile fetch and the deterministic-golden run,
  which passes when run with `--ignored`). No failure or flake.
- The golden suite matched all 11 committed goldens, so nothing was
  regenerated.
- `rosm` and `rosm-gui` were rebuilt, smoke-tested (`--version` and a headless
  `--screenshot`) and installed in `/home/jekader/rosm-demo/` by copying to a
  temporary name and moving it into place.

## Open items

- **Nested-squares artifact** - nested grey rectangles and a red "0" seen in a
  live window. The exact-zoom style-cache bug is fixed, but the artifact was
  not reproduced headlessly and is awaiting an owner reproducer
  (`gui/SQUARES.md`).
- **MapCSS residual** - the remaining MapCSS rows and one unconnected
  highway against JOSM; about 10.8 s of the validator run is still the MapCSS
  tag checker (`VALIDATOR-PARITY.md`, `PERFORMANCE.md`).

The deferred areas (audio playback, plugin publisher signatures, full
translations, WASM API breadth, bridge backlog) are listed with reasons in
`PORT-STATUS.md`.
