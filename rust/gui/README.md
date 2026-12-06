# rosm-gui

The desktop GUI of ROSM, the pure-Rust OpenStreetMap editor: an
`eframe`/`egui` app with a wgpu-backed map canvas and a docked-tool shell. It is
a new Rust app, not a port of JOSM's Swing GUI (ADR-016); the look aims at a
modern desktop tool rather than a Swing clone. See [DESIGN.md](DESIGN.md) for
the layout, theme tokens and interaction conventions.

The editor model, OSM XML/PBF I/O and the undoable edit commands come from
`rosm-core` (a path dependency at `../rosm-core`); the GUI draws and drives
them. Every change goes through the core's `Editor`, so undo/redo is exact.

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

And replay a scripted edit state (`--script` also works with `--screenshot`):

```sh
cargo run -- --script fixtures/editing.script fixtures/crossingWays.osm
```

The fixture is a copy of `test/data/crossingWays.osm` from the JOSM test data.

## The shell

- **Dark theme by default** (tuned accent, rounded corners, comfortable
  spacing, 14.5 px body text), with a light theme toggle in View or the toolbar.
- **Menu bar**: File (Open, Save, Quit), Edit (Undo, Redo, Delete), View
  (docks, fit, theme), Help (shortcuts, about).
- **Toolbar**: open, save, undo, redo, select, draw node, draw way, delete, plus
  dock and theme toggles. Undo/redo disable when the history is empty and show
  the next command's name.
- **Left dock**: layer list with node/way visibility toggles and a data browser
  tree with live primitive counts and the current selection.
- **Right dock**: properties/tag inspector for the selected primitive, with
  editable key/value rows (add, change, remove) that commit through the core.
- **Map canvas**: ways and nodes with drag-to-pan, wheel zoom at the cursor,
  fit, click-to-select (shift-click adds/toggles), drag-to-move selected nodes,
  and the draw-way tool with node snapping and a rubber-band preview.
- **Status bar**: live primitive counts, cursor latitude/longitude, zoom level,
  active tool, unsaved-changes indicator and the latest status message.
- **Window**: titled `ROSM`, opens at 1280×800, minimum 900×600.

## Editing

![A way drawn, tagged and a node moved](docs/editing.png)

- **Select**: click a node or way (nodes win within their hit radius), shift-click
  to add or remove, Esc clears. The inspector follows the selection; with several
  primitives selected it shows a summary.
- **Move node**: drag a selected node. The ways follow the pointer as a preview
  and one undoable `Move node` command is committed when the drag ends (not one
  per pixel).
- **Draw way**: pick the Way tool, click empty canvas to create a node or click
  an existing node to snap to it, Enter or double-click finishes (and selects the
  new way so tags can be set immediately), Esc cancels the draft.
- **Draw node**: click the map to add a standalone node.
- **Tags**: edit a row and press Enter or leave the field to commit it; `×`
  removes a tag; the bottom row adds a new key/value. Each commit is one core
  command and can be undone.
- **Undo/redo** (`Ctrl+Z` / `Ctrl+Y`, toolbar and Edit menu), **delete**
  (`Del` or the Delete tool), **save** (`Ctrl+S`, writes with the core XML
  writer), **open** (`Ctrl+O`).

## Keyboard shortcuts

| Shortcut | Action                        |
| -------- | ----------------------------- |
| `Ctrl+O` | Open file                     |
| `Ctrl+S` | Save file                     |
| `Ctrl+Q` | Quit                          |
| `Ctrl+Z` | Undo                          |
| `Ctrl+Y` | Redo                          |
| `Delete` | Delete selection              |
| `F`      | Fit map to data               |
| `Enter`  | Finish the way being drawn    |
| `Esc`    | Cancel drawing / clear selection / close dialog |

While a text field has focus only `Ctrl+Q` is handled, so typing a path or tag
never triggers the other commands.

## Headless screenshot

Rendering is also available without a window: `--screenshot` runs one frame of
the same UI through `egui-wgpu` into an offscreen texture and writes a PNG of
the whole shell.

```sh
cargo run -- --screenshot docs/map.png fixtures/crossingWays.osm
cargo run -- --screenshot docs/selection.png --select way:-103749 fixtures/crossingWays.osm
cargo run -- --screenshot docs/editing.png --script fixtures/editing.script fixtures/crossingWays.osm
```

`--size WxH` overrides the default 1280×800. `docs/map.png`,
`docs/selection.png` and `docs/editing.png` are the committed results; the last
one shows a way drawn from an existing node, tagged in the inspector, with a
node moved.

## Tests

```sh
cargo build
cargo test
```

`cargo test` runs 51 tests: the map viewport and hit-testing, the tool state
machines (selection, draw draft, move drag), the tag-editor logic, the
scripted-edit language, shell/theme/shortcut tests, plus headless render tests
for the plain map and the scripted editing state that check the PNGs are
non-blank and contain map colours. The render tests need a wgpu adapter; a
software Vulkan driver (Mesa lavapipe) is enough, no display is required.

## Layout

- `src/osm.rs` – re-exports the `rosm-core` model and adds the GUI
  `PrimitiveRef` selection type plus read-only helpers (live counts, tags).
- `src/map.rs` – `MapView`: centre, zoom, layer toggles, projection,
  pan/zoom/fit math, painting (selection, move preview, draw draft) and
  hit-testing.
- `src/tools.rs` – window-free tool state: `Selection`, `DrawState`, `MoveDrag`.
- `src/tags.rs` – `TagEditor`: draft tag rows and the committed `TagEdit`s.
- `src/script.rs` – the small scripted-edit language used by screenshots/tests.
- `src/app.rs` – `RosmApp`: the core `Editor`, map, shell state and command
  handling.
- `src/ui/` – the shell: `theme`, `menu`, `toolbar`, `docks`, `status`,
  `canvas`, `shortcuts`.
- `src/screenshot.rs` – headless egui-wgpu one-frame renderer to PNG.

## What is next

From the original JOSM editing actions, the next slice is:

- Extending an existing way while drawing, inserting a new node into a way
  segment, and snapping to segments/intersections (JOSM `DrawAction`).
- Moving the whole selection at once (one command for many nodes), and
  entering exact coordinates (`MoveNodeAction`).
- Delete semantics with references: deleting a node that is used by ways,
  keeping nodes when deleting a way, and the Ctrl variants
  (`actions/DeleteAction`, `mapmode/DeleteAction`).
- Split/combine/reverse ways and merge nodes from the GUI (the core already
  has the commands), plus join/unglue and improve-way-accuracy modes.
- Tag presets, key/value autocompletion, recent tags, copy/paste tags and
  multi-selection tag editing (JOSM `gui/dialogs/properties`, `gui/tagging`).
- A relation editor, lasso selection, search/filter, multiple layers and
  imagery backgrounds.
- Upload to the OSM API with conflict resolution and changeset management.
