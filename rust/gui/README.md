# rosm-gui

The desktop GUI of ROSM, the pure-Rust OpenStreetMap editor: an
`eframe`/`egui` app with a wgpu-backed map canvas and a docked-tool shell. It is
a new Rust app, not a port of JOSM's Swing GUI (ADR-016); the look aims at a
modern desktop tool rather than a Swing clone. See [DESIGN.md](DESIGN.md) for
the layout, theme tokens and interaction conventions.

![The ROSM shell](docs/map.png)

## Run

From `rust/gui`:

```sh
cargo run -- fixtures/crossingWays.osm
```

Or open any OSM XML file:

```sh
cargo run -- /path/to/file.osm
```

You can preselect a primitive on startup:

```sh
cargo run -- --select way:-103749 fixtures/crossingWays.osm
```

The fixture is a copy of `test/data/crossingWays.osm` from the JOSM test data.

## The shell

- **Dark theme by default** (tuned accent, rounded corners, comfortable
  spacing, 14.5 px body text), with a light theme toggle in View or the toolbar.
- **Menu bar**: File (Open, Save, Quit), Edit (Undo, Redo, Delete), View
  (docks, fit, theme), Help (shortcuts, about).
- **Toolbar**: open, save, undo, redo, select, draw node, draw way, delete, plus
  dock and theme toggles. The editing tools are disabled with "coming in M1"
  tooltips; no edits are faked.
- **Left dock**: layer list with node/way visibility toggles and a data browser
  tree with node/way/relation counts and the current selection.
- **Right dock**: properties/tag inspector for the selected node, way or
  relation, with a key/value tag table (or a hint when nothing is selected).
- **Map canvas**: ways and nodes with drag-to-pan, wheel zoom at the cursor,
  fit, click-to-select (with selection highlight) and floating zoom controls.
- **Status bar**: primitive counts, cursor latitude/longitude, zoom level and
  the latest status message.
- **Window**: titled `ROSM`, opens at 1280×800, minimum 900×600.

## Keyboard shortcuts

| Shortcut | Action                  |
| -------- | ----------------------- |
| `Ctrl+O` | Open file               |
| `Ctrl+S` | Save (stub)             |
| `Ctrl+Q` | Quit                    |
| `Ctrl+Z` | Undo (stub)             |
| `Ctrl+Y` | Redo (stub)             |
| `Delete` | Delete selection (stub) |
| `F`      | Fit map to data         |

## Headless screenshot

Rendering is also available without a window: `--screenshot` runs one frame of
the same UI through `egui-wgpu` into an offscreen texture and writes a PNG of
the whole shell.

```sh
cargo run -- --screenshot docs/map.png fixtures/crossingWays.osm
cargo run -- --screenshot docs/selection.png --select way:-103749 fixtures/crossingWays.osm
```

`--size WxH` overrides the default 1280×800. `docs/map.png` and
`docs/selection.png` are the committed results.

## Tests

```sh
cargo build
cargo test
```

`cargo test` runs the parser, map-viewport, hit-testing, theme, shell and
shortcut unit tests plus a headless render test that draws the fixture, checks
the PNG is non-blank and contains the way and node colours. The render test
needs a wgpu adapter; a software Vulkan driver (Mesa lavapipe) is enough, no
display is required.

## Layout

- `src/osm.rs` – OSM data model, OSM XML reader and `PrimitiveRef` selection.
- `src/map.rs` – `MapView`: centre, zoom, layer toggles, projection,
  pan/zoom/fit math, painting and hit-testing.
- `src/app.rs` – `RosmApp`: data, map, shell state and command handling.
- `src/ui/` – the shell: `theme`, `menu`, `toolbar`, `docks`, `status`,
  `canvas`, `shortcuts`.
- `src/screenshot.rs` – headless egui-wgpu one-frame renderer to PNG.

## What is next

- Editing commands (draw node/way, move, delete, tags) with undo/redo in M1.
- Area fills and styles instead of one colour per primitive kind, and
  relation rendering.
- A native file picker, saving, a scale bar, background tiles/imagery and PBF
  input.
