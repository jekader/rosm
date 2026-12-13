# Buildings tools

JOSM's [Buildings tools](https://wiki.openstreetmap.org/wiki/JOSM/Plugins/BuildingsTools)
as a real WASM guest of the ROSM plugin host (ABI v2). It draws rectangular
and circular buildings from two or three clicks and applies each as one
undoable command.

## Enabling it

The module is bundled with ROSM (`rust/gui/plugins/buildings_tools.wasm`) and
copied into the plugin directory on first run, so nothing is downloaded.

1. Open **Settings → Plugins**.
2. Tick **Buildings tools**.
3. Press **Reload plugins** (the app does not need to restart).

Then press **B** or click the **Buildings** toggle in the toolbar. **Esc**
leaves the mode. The plugin's options are in the same **Settings → Plugins**
tab, under "Buildings tools options".

## Options

The guest reads its options from the host setting store on every event, so a
change applies to the next building without a reload. The option keys are:

- `tags` - the tag map applied to every new building, as JSON, default
  `{"building":"yes"}`.
- `width` - the fixed building width in metres (the diameter in circle mode),
  default 0, which uses the pointer distance instead.
- `length_step` - the wall-length (rectangle) or diameter (circle) step in
  metres, default 0, which disables the snap.
- `shape` - `rectangle` (default) or `circle`.
- `big_buildings` - `true` enables big-buildings mode (see below), default
  `false`.
- `auto_select` - select the newly drawn building, default `true`.
- `auto_select_replace` - the new selection replaces the old one, default
  `false`.
- `use_address` - write the address below on every new building, default
  `false`.
- `street` - the `addr:street` value.
- `next_house_number` - the `addr:housenumber` value; after each building it
  advances by `step`, keeping a letter suffix (`12a` + 2 -> `14a`,
  `12a` - 2 -> `10a`).
- `step` - the integer house-number step, default 2, may be negative.
- `use_address_nodes` - merge an address node inside the new building into it
  (see below), default `false`.

JOSM opens a modal address dialog for every building. The WASM ABI has no
modal dialog, so here the **Address** group of the plugin options holds the
same values: street, next house number and step. A house number that cannot
be parsed (for example `12x?`) is used as written but not advanced, and the
status bar says so instead of silently writing a wrong number.

While the mode is active, **Alt+Z** switches to circle mode and **Alt+R** back
to rectangle mode; the status hint names the shape after the switch.

## Drawing

It works like the Add tool. A click snaps: an existing node under the pointer
is reused, a click on a way inserts a node there, and empty space creates a
new node. A short **press-drag-release** works as an alternative to separate
clicks. The first click also snaps to a selected way's angle when one is
selected, and the wall follows it while moving.

### Rectangle mode (default)

1. **First corner.** Click a point. Moving stretches the first wall (a live
   preview, with its length in the status hint, e.g.
   `Wall 12.4 m - click to set`).
2. **Second corner.** Click again to set the wall end. Moving now stretches
   the rectangle perpendicular to that wall, on the pointer's side, with all
   four corners previewed.
3. **Depth.** Click a third time to place the building. The four corners become
   one closed, tagged way, and the preview disappears.

**Fixed width**: when a width other than 0 is configured, the depth stage uses
that width instead of the pointer distance; the pointer only chooses which side
of the wall, and a negative width flips the building to the other side.

### Circle mode

`shape=circle` (or **Alt+Z**) draws a circle instead:

1. **Centre.** The first click sets the circle's centre.
2. **Edge.** Moving previews the circle with its diameter in the status hint
   (`Circle diameter 12.4 m - click to place`); the second click creates it as
   a closed way of 16 to 32 nodes (about one node per two metres of
   circumference, clamped) tagged like a rectangle.

With a configured `width`, one click is enough: the width is the diameter, as
in JOSM. A negative width uses its absolute value (a circle has no side to
flip). With `width=0`, `length_step` snaps the diameter. The preview uses the
host's `circle` preview shape (`center`, `radius_m`), not a polyline
imitation.

### Big-buildings mode

With `big_buildings=true`, **Shift** on the second click makes the first wall
the building's diagonal: the second point is the opposite corner, the depth
stage is skipped, and the building is created at once (no third click). The
outline is rotated to the selected way's direction when one is selected, and
to the screen axes otherwise; moving with Shift held previews that rotated
outline. Without the option, Shift does nothing new.

**Esc** at any stage clears the preview and cancels the gesture without an
edit. Switching tools, disabling the plugin, changing the active layer or
panning the map also abandons a half-drawn building.

### Rotated crosshair

While a preview is active, the guest returns `cursor_angle` (degrees clockwise
from screen up) parallel to the wall, and the host rotates the painted map
cursor sprite to it. Only that sprite turns; the system pointer is never
rotated, and the default 0 is upright.

### Address

The **Address** options write `addr:street` and `addr:housenumber` on every new
building when **Use address** is on; the house number then advances by
**Step** (a letter suffix is kept, `12a` + 2 -> `14a`, and a negative step goes
back, `12a` - 2 -> `10a`). An unparsable number is used as written but not
advanced, with a status message.

With **Use address nodes under buildings** on, a finished building also looks
at the address-tagged nodes (nodes with `addr:housenumber`) the host sends for
the current view. If exactly one lies inside the ring - the edge counts within
5 cm - the building takes the node's `addr:*` tags that it does not already
have (the building's own tags win on a conflict), the node's parent relation
memberships move to the new way with the same role, and the node is deleted.
All of it is one undoable command. If several nodes are under the building,
nothing is merged and the status bar says how many were found; if none is, the
building is unchanged.

Every new way gets the configured tags. With "Select newly drawn building" on,
the new way is selected; "The selection replaces the existing one" clears the
old selection first.

## Building the module

The committed module is built from this crate, which is its own workspace:

```sh
cd rust/gui/plugins/buildings_tools
rustup target add wasm32-unknown-unknown   # once
cargo build --release --target wasm32-unknown-unknown
cp target/wasm32-unknown-unknown/release/buildings_tools.wasm ../buildings_tools.wasm
```

The release profile uses `opt-level = "s"`, LTO and strip to stay well under
the host's 512 KiB module limit (the committed module is about 220 KiB). The
GUI embeds `../buildings_tools.wasm` with `include_bytes!`, so rebuild the GUI
after replacing it. `cargo test` in this crate runs the geometry, JSON and
mode state machine natively; the GUI tests load the built module end to end.

## Files

- `src/geometry.rs` - local metric projection, the rectangle and circle
  constructions.
- `src/mode.rs` - the event state machine and the settings it reads.
- `src/protocol.rs` - the map-mode event and answer JSON.
- `src/host.rs` - the `env.get_setting`/`env.log` host surface and a test double.
- `src/wasm.rs` - the exported ABI functions and buffer reuse.
