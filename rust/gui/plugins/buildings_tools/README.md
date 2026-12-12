# Buildings tools

JOSM's [Buildings tools](https://wiki.openstreetmap.org/wiki/JOSM/Plugins/BuildingsTools)
as a real WASM guest of the ROSM plugin host (ABI v2). It draws a rectangular
building from three clicks and applies it as one undoable command.

This round is the core of the plugin. Circle mode, the address dialog,
big-buildings mode, the rotate crosshair and the address-node merge are the
next slice (item 95).

## Enabling it

The module is bundled with ROSM (`rust/gui/plugins/buildings_tools.wasm`) and
copied into the plugin directory on first run, so nothing is downloaded.

1. Open **Settings → Plugins**.
2. Tick **Buildings tools**.
3. Press **Reload plugins** (the app does not need to restart).

Then press **B** or click the **Buildings** toggle in the toolbar. **Esc**
leaves the mode. The plugin's options are in the same **Settings → Plugins**
tab, under "Buildings tools options": tags, width, length step, auto-select
and auto-select replaces the selection.

## Drawing

Rectangle mode (the default; `shape` is the only option and only
`rectangle` is implemented):

- **Drag a wall**: press at corner A, drag to B along one wall, release, then
  click C on the opposite side. The depth is C's perpendicular distance from
  A-B, on C's side.
- **Two clicks**: press and release at A, then click the opposite corner C.
  The rectangle is aligned to the first segment of a selected way when there
  is one (angle snapping), otherwise to screen axes (east/north).
- **Fixed width**: when a width other than 0 is configured, the first click
  sets a corner and the moving pointer sets the direction and length; the
  second click places the building. A negative width flips the building to
  the other side of the wall.

Every new way gets the configured tags (default `building=yes`). With
"Select newly drawn building" on, the new way is selected; "The selection
replaces the existing one" clears the old selection first. A length step
snaps the traced wall to its multiples (0 disables it).

## Building the module

The committed module is built from this crate, which is its own workspace:

```sh
cd rust/gui/plugins/buildings_tools
rustup target add wasm32-unknown-unknown   # once
cargo build --release --target wasm32-unknown-unknown
cp target/wasm32-unknown-unknown/release/buildings_tools.wasm ../buildings_tools.wasm
```

The release profile uses `opt-level = "s"`, LTO and strip to stay well under
the host's 512 KiB module limit (the committed module is about 170 KiB). The
GUI embeds `../buildings_tools.wasm` with `include_bytes!`, so rebuild the GUI
after replacing it. `cargo test` in this crate runs the geometry, JSON and
mode state machine natively; the GUI tests load the built module end to end.

## Files

- `src/geometry.rs` - local metric projection and the rectangle constructions.
- `src/mode.rs` - the event state machine and the settings it reads.
- `src/protocol.rs` - the map-mode event and answer JSON.
- `src/host.rs` - the `env.get_setting`/`env.log` host surface and a test double.
- `src/wasm.rs` - the exported ABI functions and buffer reuse.
