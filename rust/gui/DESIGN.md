# ROSM GUI design

`rosm-gui` is the desktop shell of ROSM, a pure-Rust OpenStreetMap editor. The
direction from the project owner is a **modern desktop tool**, closer to the
feel of Blender or Solidcraft than to a JOSM Swing clone: keep the OSM editing
workflows, drop the old layout. This document describes the shell as it exists
in the first slice.

## Layout

The window is a classic docked-tool layout:

```
┌──────────────────────────────────────────────────────────────────┐
│ File  Edit  View  Help                                           │  menu bar
├──────────────────────────────────────────────────────────────────┤
│ Open Save │ Undo Redo │ Select Node Way Delete │ Layers Inspector │  toolbar
├───────────────┬──────────────────────────────────┬───────────────┤
│ Layers        │                                  │ Properties    │
│  [x] file.osm │                                  │               │
│   [x] Nodes   │            map canvas            │  selected     │
│   [x] Ways    │      (ways, nodes, selection)    │  primitive    │
│               │                                  │  + tag table  │
│ Data browser  │                                  │               │
│ ▾ OSM data    │                                  │  or a hint    │
│   Nodes (n)   │                                  │  when nothing │
│   Ways (n)    │                                  │  is selected  │
│   Relations   │                                  │               │
├───────────────┴──────────────────────────────────┴───────────────┤
│ 38 nodes · 12 ways · 0 relations │ cursor lat, lon │ zoom 12.3 │ … │  status bar
└──────────────────────────────────────────────────────────────────┘
```

- The menu bar and toolbar span the window; the status bar spans the bottom.
- The left dock is the layers/data browser, the right dock is the
  properties/tag inspector. Both are resizable by dragging their inner edge,
  and collapsible from their `×` button, the toolbar toggle, or the View menu.
- The map canvas is the central panel and keeps the existing `MapView`
  projection, pan, zoom and fit behaviour.

## Theme

The default is dark. `ui/theme.rs` installs two complete egui styles up front so
the View menu (or the toolbar theme button) can switch without rebuilding
anything.

Dark palette (the important tokens):

| Token        | Value     | Use                                    |
| ------------ | --------- | -------------------------------------- |
| accent       | `#5B9DFF` | focus, hover borders, links, light-mode selection |
| accent dim   | `#2E5491` | selected row / text background         |
| panel        | `#1B1F26` | docks and panels                       |
| window       | `#232831` | popups and windows                     |
| extreme      | `#111318` | text edits, scrollbar tracks           |
| widget       | `#2B313B` | button faces                           |
| widget hover | `#38404D` | hovered controls                       |
| border       | `#343A45` | separators and outlines                |
| text         | `#E4E8F0` | primary text                           |

Shared tuning: 6 px corner radius on widgets, 10 px on windows, 8 px on menus;
8×6 widget spacing; 8×3 button padding; 14 px indent; body text 14.5 px, buttons
13.5 px, headings 19 px, small text 11.5 px; short 0.12 s animations.

The map canvas keeps its own dark cartography colours (`#181C24` background,
blue ways, amber nodes, orange selection) in both themes, like most mapping
tools that keep a neutral map under a light chrome. The light theme is a full
alternative for the surrounding shell, not a separate map style.

## Interaction conventions

- **Pan**: drag anywhere on the canvas.
- **Zoom**: mouse wheel, anchored at the cursor; or the `+` / `-` buttons in the
  floating control stack at the top-right of the canvas.
- **Fit**: `F`, the `F` button, the View menu, the Layers dock button, or a
  double-click on the canvas.
- **Select**: click a node or way on the canvas, or a row in the data browser.
  Nodes win over ways within their hit radius; hidden layers are not pickable.
  Clicking empty space clears the selection.
- **Docks**: drag the inner separator to resize; `×`, toolbar toggles or the
  View menu to show/hide.
- **Theme**: View → Dark theme, or the theme button on the right of the
  toolbar.

Keyboard shortcuts (also shown in the menus and Help → Keyboard shortcuts):

| Shortcut | Action                |
| -------- | --------------------- |
| `Ctrl+O` | Open file             |
| `Ctrl+S` | Save (stub)           |
| `Ctrl+Q` | Quit                  |
| `Ctrl+Z` | Undo (stub)           |
| `Ctrl+Y` | Redo (stub)           |
| `Delete` | Delete selection (stub) |
| `F`      | Fit map to data       |

While a text field has focus only `Ctrl+Q` is handled, so typing a path never
triggers the other commands.

## What is real and what is stubbed

Real in this slice:

- OSM XML loading, the layer list with node/way visibility, and the data tree
  with primitive counts.
- Map rendering with pan, zoom and fit.
- Hit-testing and selection from the canvas or the tree.
- The tag inspector for the selected node, way or relation.
- Opening another file from the Open dialog (a path field; no native file
  picker yet).
- Dark/light theme switching, dock resizing/collapsing, status messages.
- The headless `--screenshot` path, which renders the whole shell.

Stubbed on purpose, and labelled as such in the UI:

- **Save** (`Ctrl+S`): nothing is written yet.
- **Undo / Redo** (`Ctrl+Z` / `Ctrl+Y`): there are no edits to undo.
- **Delete**: editing is not enabled.
- **Draw node / Draw way**: disabled toolbar buttons with "coming in M1"
  tooltips. No fake edits are made.

## Module structure

```
src/main.rs        CLI parsing, window/viewport setup
src/app.rs         RosmApp: data + map + shell state, commands, frame wiring
src/map.rs         MapView: projection, pan/zoom/fit, painting, hit-testing
src/osm.rs         OSM model, XML reader, PrimitiveRef (selection)
src/screenshot.rs  headless egui-wgpu one-frame renderer to PNG
src/ui/mod.rs      Shell state: theme mode, tool, selection, docks, status
src/ui/theme.rs    palette and tuned dark/light egui styles
src/ui/menu.rs     menu bar and the open/about/shortcuts windows
src/ui/toolbar.rs  toolbar row and dock/theme toggles
src/ui/docks.rs    layers/data browser (left) and tag inspector (right)
src/ui/status.rs   status bar
src/ui/canvas.rs   central canvas interaction and zoom overlay
src/ui/shortcuts.rs command enum and keyboard mapping
```

Everything that is not a widget is pure and unit-tested: projection and
viewport math, hit-testing, zoom level, `PrimitiveRef` parsing, theme
construction, shell toggles and shortcut mapping.

## Screenshots

Both are generated headlessly through the same `RosmApp::show` code the window
runs, so they show the full shell:

```sh
cargo run -- --screenshot docs/map.png fixtures/crossingWays.osm
cargo run -- --screenshot docs/selection.png --select way:-103749 fixtures/crossingWays.osm
```

`--select KIND:ID` is also handy interactively: it preselects a primitive on
startup.
