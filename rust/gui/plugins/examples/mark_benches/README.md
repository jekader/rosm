# Mark benches

A small editing map mode: ABI v2. It demonstrates everything a mode guest
does in one file:

- `map_modes` declares one mode (**Mark benches**, shortcut **K**, icon
  `buildings`, cursor `crosshair`).
- `map_mode_event` receives press/drag/release/move/doubleclick/escape/key
  events, uses the host's `hover` hit test to snap onto a node or way, paints a
  `preview` (a circle and its centre node), and answers with edit `ops`, a
  `status` line and `consumed: true`.
- On a click it adds one tagged node (`amenity=bench`), or merges
  `amenity=bench` into the hovered node with `set_tags`. A double-click adds a
  closed tagged way with `add_way` + `select`. The host applies each answer as
  ONE undoable command on the active layer.

## Build

```sh
rustup target add wasm32-unknown-unknown   # once
cargo build --release --target wasm32-unknown-unknown
```

The committed `mark_benches.wasm` next to this README is the same build (about
88 KiB, well under the host's 512 KiB limit).

## Install

```sh
cp mark_benches.wasm ~/.config/rosm/plugins/
```

or point `ROSM_PLUGINS_DIR` at this directory. Enable **Mark benches** in
Settings → Plugins, then press **K** or click the **Mark benches** toolbar
toggle. Move over the map to see the preview and hover status, click to add a
bench, and press **Esc** to leave the mode.

## Screenshot

`../../../docs/plugin-mark-benches-mode.png` - the mode active with its status
line and a created bench.
