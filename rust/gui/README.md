# rosm-gui

The first GUI slice of ROSM, the pure-Rust OpenStreetMap editor: an
`eframe`/`egui` app with a wgpu-backed map canvas. It is a new Rust app, not a
port of JOSM's Swing GUI (ADR-016).

## Run

From `rust/gui`:

```sh
cargo run -- fixtures/crossingWays.osm
```

Or open any OSM XML file:

```sh
cargo run -- /path/to/file.osm
```

The fixture is a copy of `test/data/crossingWays.osm` from the JOSM test data.

## What works

- Opens an OSM XML file (`node`, `way`, `relation`, tags; the reader is adapted
  from `rust/app/src/osm.rs`, with no dependency on `rust/app`).
- Draws ways as polylines and nodes as dots on a dark map canvas.
- Drag to pan, mouse wheel to zoom around the cursor.
- Layer panel with Nodes/Ways toggles, a "Fit to data" button and the file name.
- Status bar with primitive counts, cursor latitude/longitude and zoom.

## Headless screenshot

Rendering is also available without a window: `--screenshot` runs one frame of
the same UI through `egui-wgpu` into an offscreen texture and writes a PNG.

```sh
cargo run -- --screenshot docs/map.png --size 900x600 fixtures/crossingWays.osm
```

`docs/map.png` is the committed result of that command.

## Tests

```sh
cargo build
cargo test
```

`cargo test` runs the parser and map-viewport unit tests plus a headless render
test that draws the fixture, checks the PNG is non-blank and contains the way
and node colours. The render test needs a wgpu adapter; a software Vulkan
driver (Mesa lavapipe) is enough, no display is required.

## Layout

- `src/osm.rs` – OSM data model and OSM XML reader (copied/adapted from
  `rust/app/src/osm.rs`).
- `src/map.rs` – `MapView`: centre, zoom, layer toggles, projection,
  pan/zoom/fit math and painting. Plain data, testable without a window.
- `src/app.rs` – the eframe app: layer panel, map canvas, status bar.
- `src/screenshot.rs` – headless egui-wgpu one-frame renderer to PNG.

## What is next

- Selection and hit-testing, tag panel and editing commands with undo/redo.
- Area fills/styles instead of one colour per primitive kind, and relation
  rendering.
- A scale bar, background tiles/imagery, PBF input, and opening/saving through
  the M1 editor core.
