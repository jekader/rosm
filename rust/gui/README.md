# rosm-gui

The desktop GUI of ROSM, the pure-Rust OpenStreetMap editor: an
`eframe`/`egui` app with a wgpu-backed map canvas and a docked-tool shell. It is
a new Rust app, not a port of JOSM's Swing GUI (ADR-016); the look aims at a
modern desktop tool rather than a Swing clone. See [DESIGN.md](DESIGN.md) for
the layout, theme tokens and interaction conventions.

The editor model, OSM XML/PBF I/O and the undoable edit commands come from
`rosm-core` (a path dependency at `../rosm-core`); the GUI draws and drives
them. Every change goes through the core's `Editor`, so undo/redo is exact.

![The ROSM shell](docs/map-real.png)

## Run

From `rust/gui`:

```sh
cargo run -- fixtures/crossingWays.osm
```

Or open any OSM XML, PBF or GPX file, plain or compressed:

```sh
cargo run -- /path/to/file.osm
cargo run -- /path/to/file.osm.pbf
cargo run -- /path/to/file.osm.gz
cargo run -- /path/to/track.gpx
cargo run -- /path/to/track.gpx.bz2
```

### Supported file formats

The format is detected from the content, never from the extension: the magic
bytes choose the compression, then the payload is sniffed as OSM XML, GPX or
PBF. A gzipped GPX file named `.osm` opens as GPX, and a `.pbf` file that is
really OSM XML opens as XML.

| Format | Read | Write |
| --- | --- | --- |
| OSM XML (`.osm`, `.xml`) | yes | yes |
| OSM PBF (`.pbf`) | yes | yes |
| GPX (`.gpx`) | yes (GPX layer) | yes (`Save to file` on a GPX layer) |
| gzip (`.gz`, `.osm.gz`, `.gpx.gz`, ...) | yes | yes (when the chosen name ends in `.gz`) |
| bzip2 (`.bz2`, `.osm.bz2`, `.gpx.bz2`, ...) | yes | no |

Saving keeps the format of the chosen name: `.osm` writes OSM XML, `.pbf`
writes PBF, and a name ending in `.gz` wraps either (or GPX) in a gzip member.
A truncated or corrupt compressed file is reported with its name and the
reason, never a crash.

You can preselect a primitive on startup:

```sh
cargo run -- --select way:-103749 fixtures/crossingWays.osm
```

And replay a scripted edit state (`--script` also works with `--screenshot`):

```sh
cargo run -- --script fixtures/editing.script fixtures/crossingWays.osm
```

The fixture is a copy of `test/data/crossingWays.osm` from the JOSM test data.

### Wayland

The binary links winit's Wayland and X11 backends. Winit uses Wayland when
`WAYLAND_DISPLAY` is set and X11 when only `DISPLAY` is, so a Plasma/GNOME
Wayland desktop runs the app natively instead of through XWayland;
`WINIT_UNIX_BACKEND=wayland` or `WINIT_UNIX_BACKEND=x11` forces one backend for
a manual comparison (winit dropped the variable in 0.29, so ROSM maps it to
winit's forced-backend builder hook itself). The startup banner names the
session, the chosen backend and whether it is XWayland:

```
rosm-gui 0.1.0 · debug: cursor=on map-cursor=custom (source=default) session=wayland backend=wayland xwayland=no ...
```

### HiDPI

Every size in the shell is an egui point, not a device pixel: the 300 pt
right dock, the 32 pt map cursor (with its 16 pt overlay), the body font and
the map's tile rectangles. One UI scale, derived from the Preferences body
font size (`scale = body_size / 14.5`, so 1.0 at the old design baseline and
about 0.62 at the 9 pt default), multiplies all of those chrome metrics
together: spacing, paddings, dock widths, icon and toolbar sizes, row heights,
menu heights, canvas overlays, the cursor sprite and its hot spot. egui
multiplies points by `pixels_per_point`, which is the monitor's scale factor
times the Preferences → Display interface scale; the interface scale and the
font-derived UI scale are separate factors. On Wayland a compositor at 125% reports a
fractional scale of 1.25 through `wp_fractional_scale_v1` (winit divides the
protocol value by 120), so the UI is rasterised at 1.25x rather than rounded to
an integer scale; without that protocol Wayland's `wl_output.scale` is an
integer and winit can only report that. X11 reports whole-number scales (1 or
2 in practice).

Nothing in the app assumes an integer scale: sizes and font metrics are
`f32` points, and the interface-scale preference is a float clamped to
0.7..2.0. A headless screenshot can simulate a scale without a display:

```text
cargo run -- --screenshot target/hidpi-map.png --size 1920x1200 \
  --pixels-per-point 1.5 fixtures/crossingWays.osm
```

`--size` stays the physical pixel size of the PNG; `--pixels-per-point`
changes the logical size the UI lays out in, exactly like a HiDPI window.
`tests/hidpi.rs` renders the main window, the Add imagery picker, the map
cursor and the tile overlays at 1.25, 1.5 and 2.0 with `--check-layout`.

This development box is X11-only, so a real compositor, its fractional-scale
events and the native Wayland cursor surface can only be confirmed by the
owner. Three-line check on the Plasma 6.7/Wayland machine:

1. Run `ROSM_CURSOR_DEBUG=1 ./rosm-gui` (the installed binary, or `cargo run -- fixtures/crossingWays.osm`) from a terminal in the Wayland session.
2. The startup banner should say `session=wayland backend=wayland xwayland=no`; at 125% scaling the cursor-debug line should show `scale=1.25 ppp=1.25` (without `wp_fractional_scale_v1` the compositor's integer `wl_output.scale` is all winit can report).
3. Look at the map pointer (sharp and anchored at the pointer), the dock and dialogs (no clipped text at 125%), and the tile info/bounds overlays (grid lines matching the imagery).

## The shell

- **System theme by default** (tuned accent, rounded corners, comfortable
  spacing, 9 pt body text): the shell follows the desktop's light/dark
  setting until Preferences → Display pins Light or Dark. The choice persists;
  there is no theme button in the main window. Changing the font size scales
  every piece of UI chrome together (see §HiDPI), from spacing and dock widths
  to the painted map cursor.
- **Menu bar**: File (Open, Save, Save layers, Download from OSM, Upload
  changes, Quit), Edit (Undo, Redo, Delete, Purge, Paste at source, Users,
  Preferences), View (dock sections, zoom, jump to position, fullscreen,
  toolbar, fit, advanced info, its web variant, history web, grid and the
  engineering grid, filter), Help (help browser, search menu items, shortcuts,
  about).
- **Filter**: Alt+Shift+F or View → Filter hides or disables (greys out)
  primitives using JOSM search expressions, with an inverse "show only" mode,
  ordering and persistence in the config file. The JOSM multikey actions work
  too: Ctrl+Alt+E then a row number toggles a filter, Ctrl+Alt+H its hide mode,
  and pressing the shortcut again repeats the last row. Hidden ways also hide
  their untagged nodes, hidden multipolygons hide their untagged member ways,
  and show-only filters keep a shown way's nodes and a shown multipolygon's
  members visible; filtered primitives drop out of the selection.
- **Copy helpers**: Edit → Copy coordinates (Ctrl+Shift+C) writes the selected
  nodes' `lat, lon` lines (the `###0.0######` decimal format) to the clipboard,
  and Edit → Copy server URLs (Ctrl+Shift+U) writes one osm.org browse URL per
  selected saved primitive, plus the selected note.
- **Selection list**: Alt+Shift+T or Edit → Selection list lists the current
  selection with per-object Zoom and remove buttons, Zoom to selection
  (also `3`) and Clear.
- **Advanced info**: Ctrl+I or View → Advanced info shows the selection's
  version, user, changeset, timestamp, coordinates/node list/relation members
  and every tag, with a Copy button.
- **Minimap**: View → Minimap shows the data and the current viewport on a small
  overview map; click or drag there to move the map.
- **Help browser**: Help → Help (F1) opens an offline window with eleven short
  topics, a topic list and a search field. The topics are bundled Markdown with
  headings, lists, numbered steps, emphasis and inline code; no web engine and
  no network access. The footer points at the JOSM wiki for the full manual.
- **Web links**: View → Advanced info (web) (Ctrl+Shift+I) opens the osm.org
  page of every saved selected primitive (at most ten) and the selected note,
  or the current map location when nothing is selected. View → History (web)
  (Ctrl+Shift+H) opens the `/{type}/{id}/history` pages. The system browser is
  launched through `$BROWSER`, `xdg-open`, `open` or `cmd start`;
  `ROSM_OSM_BROWSE_URL` redirects the base URL.
- **Engineering grid**: View → Grid draws the latitude/longitude grid, or the
  projected engineering grid with a spacing in metres, a rotation angle and an
  origin. View → Align grid rotation to selection sets the angle from one way
  or two nodes. The Display preferences edit spacing, metres, rotation, origin
  and colour, and everything persists in the config file.
- **Photos and audio**: File → Photos/audio… imports geotagged JPEGs and audio,
  draws photo thumbnails and markers on the map, and opens a photo viewer with
  time, position and Previous/Next when a photo is clicked. Audio markers show
  their position, time and duration and play through `paplay`/`aplay` from the
  audio window, with seek, sync offset and a play head on the GPX track.
- **Zoom modes**: besides F (data) and 3 (selection), View offers JOSM's
  AutoScale modes: 2 fits the active layer, 4 the first upload conflict, 5
  steps back through the downloaded areas, 6 the selected validator problem,
  and 8/9 undo and redo the last zoom actions. Mouse-wheel zooms and pan drags
  each add one entry to that history (a wheel gesture is coalesced).
- **Download primitive, update data and download along way**: File → Download
  primitive… opens the download modal on its primitive tab prefilled with a
  single selected object, File → Update data re-downloads the active layer's
  area without moving the viewport, and File → Download along way… buffers the
  selected ways by a metre distance, enforces the API area limit and merges
  the result as one undo step.
- **File chooser**: In the interactive window Open and Save prefer the XDG
  desktop portal (`org.freedesktop.portal.FileChooser`), spoken directly over
  the session bus by a small built-in D-Bus client, then the desktop helper
  dialogs (`zenity`, `qarma`, `kdialog` or `yad`) when one is installed, and
  fall back to the bundled pure-Rust selector otherwise;
  `ROSM_SYSTEM_FILE_DIALOG=0` forces the bundled one. Scripted, headless,
  agent and test runs always use the bundled selector, so a `--script`,
  `--screenshot`, MCP/HTTP or `cargo test` invocation cannot open a native
  window by accident. One system dialog runs at a time and the request keeps
  its bus connection open for as long as the chooser is up, so closing the
  chooser without a file resolves the action at once instead of waiting for a
  Response that the portal would drop with the caller. Closing, a portal
  error, the portal service vanishing and repeated open/cancel cycles all end
  the wait; on a timeout (`ROSM_FILE_DIALOG_TIMEOUT` seconds, 30 minutes by
  default) the request is closed through the portal and the wait ends
  anyway. The portal receives the dialog title, the start folder and
  `a(sa(us))` file-type filters for open; a cancel is final, while a portal
  that never showed a dialog falls back to the helpers.
  `rosm-gui --file-dialog-probe` prints the portal, helper and backend
  decision for the current environment without opening anything, and a failed
  interactive system dialog says so in the status line before the bundled
  selector appears. The parent-window token is empty because eframe does not
  expose the X11/Wayland native handle; the portal accepts an empty parent.
  The bundled selector's
  icons are plain glyphs the bundled fonts carry, so no button shows an empty
  rectangle.
- **Recent files and close changeset**: File → Open recent reopens the last ten
  files (the list is persisted), and File → Close changeset… loads and closes an
  open changeset by id or finds a user's open ones.
- **Upload selection and strategy**: File → Upload selection… (or the dialog's
  checkbox) sends only the selected primitives and the members they reference.
  The upload window shows a per-object created/modified/deleted summary by
  node, way and relation, and can send one request, chunks of a chosen size or
  one request per object; the choice persists.
- **Validator preferences**: Preferences → Validator enables or disables each
  check, overrides any check's error/warning/other severity, and switches the
  twelve MapCSS tag-checker stylesheets on or off; every choice persists.
- **Autosave, crash recovery and session restore**: modified data layers are
  snapshotted every five minutes (configurable) to
  `~/.local/share/rosm/autosave` on a background thread — one OSM XML file per
  layer plus a small manifest. After a crash the next start offers the
  leftovers back (layer name, age, source; Recover selected / Discard all /
  Later), and a normal save or discard deletes them. On exit the open data
  layers, their sources and the viewport are remembered; Preferences → Backup
  chooses whether the next start restores them always, asks (the default) or
  never.
- **Preferences**: F12 or Edit → Preferences opens a tabbed modal with Display
  (theme, nodes/ways, dock sections, map background/selection colours, grid, interface
  scale and font size), Map style (catalog, style settings), Presets (the
  tagging-preset catalog with filter, reload and XML import), Imagery
  (providers, default startup layer and tile-cache bound), Projection, Server
  (the single OSM API server setting with the OpenStreetMap production and OSM
  development server presets plus custom URLs, one-click OAuth2 browser
  authorization with derived endpoints and JOSM's built-in application, a
  collapsed Advanced OAuth settings section for custom client IDs/secrets and
  endpoints, basic per-user password authentication, proxy and Overpass
  endpoint), Remote control (port and endpoint), Shortcuts
  (rebindable keys with conflict checks and per-command reset), Menu (show,
  hide and reorder the top menus and their entries), Validator,
  Plugins (built-in and WASM modules with their enable checkboxes and a
  Reload plugins button), Backup (autosave on/off, interval, directory and
  session restore policy) and Advanced
  (effective configuration paths plus a raw config-text editor that validates,
  writes and reloads the file). The tab search filters by label or keyword,
  and every change applies immediately and is persisted; Close keeps the
  changes, while Cancel (or Esc) restores the settings from when the dialog
  opened and saves that snapshot back. A plugin enable choice takes effect at
  the next start or when Reload plugins is pressed, and a guest stored outside
  the user plugin directory is disabled until its
  SHA-256 is on the trust allow-list.
- **Toolbar**: open, save, the JOSM-style down-arrow download (opens the
  download modal) and up-arrow upload (opens the changeset window; enabled only
  with pending changes), JOSM's undo/redo arrow icons, and Split / Combine /
  Close / Reverse / Mirror edit actions that enable with the selection, plus
  dock toggle. View → Toolbar… (Ctrl+Alt+T) hides, reorders and resets the
  buttons; the order persists. Undo/redo disable when the history is empty and
  their tooltips show the next command's name.
- **Menu bar layout**: Preferences → Menu ports JOSM's toolbar-editor model to
  the top menu: every menu and its File/Edit/View/Help entries can be shown,
  hidden and moved up or down, and Restore the default menu resets the lot. The
  Presets, Imagery and Plugins menus have dynamic contents, so they are
  configurable as a whole. A hidden entry stays reachable from its keyboard
  shortcut and from Help → Search menu items.
- **P3 editing windows**: Help → Search menu items (Ctrl+Alt+F) is a command
  palette over every menu action; Edit → Users lists the data set's last
  editors and selects their objects; Save layers writes several data layers at
  once; Validator list management edits the ignore list and rules; deleting a
  relation member asks before removing the membership and can detach it
  instead; Merge GPX layer converts tracks, routes and waypoints into OSM data.
  Edit → Purge (Ctrl+Alt+P), Paste at source (Ctrl+Alt+V), View → Jump to
  position (Ctrl+J) and Fullscreen (F11) are direct actions.
- **Tool strip**: a narrow vertical strip on the left edge with icon buttons
  for select/move, add, improve geometry, split, insert, extrude, parallel,
  zoom, lasso, note and delete, plus fit at the bottom. Select/move is one
  JOSM-style mode: hover highlights, dragging an object moves it, dragging
  empty space selects everything fully inside the box (Shift adds, Ctrl
  removes), right-drag pans and middle-click opens the properties dialog.
  The S/A/W/T shortcuts pick the four editing modes. The icons are inlined
  from the bundled JOSM artwork (`rust/gui/resources/images`,
  GPL-2.0-or-later). The zoom tool drags a box
  and frames it; View → Zoom in / Zoom out (or `+` / `-`) step around the
  viewport centre.
- **Right dock**: one scrollable stack of collapsible sections in JOSM order:
  Layers first (data, imagery and GPX layers with visibility, merge and remove,
  node/way toggles, Fit to data), then Tags (the inspector for the selected
  primitive), then Relations (parent relations of the selection and the members
  of the opened relation, with add/remove/new actions), then the optional Data
  browser, Changesets, Notes and Validator sections. Every section is toggled in
  View → Dock sections and the choice is persisted; the data browser stays
  hidden by default because its full primitive tree is slow at real data
  volumes.
- **Tags**: full-width spreadsheet-style key/value table (thin grid lines,
  `Tag`/`Value` headers that sort, empty a value to remove it) committing
  through the core. Below it, Memberships lists the parent relations of the
  selection with the member role (grouped by relation for a multi-selection),
  and adds the selection to an existing relation or a new one.
- **Relations**: the dock section lists the parent relations of the selection
  (click one to open the relation editor), the members of the relation opened
  there with a filter box, "Select in map", and the add/remove/new relation
  actions. A member row selects that primitive and keeps the relation open;
  only memberships change, never the primitives, and every action is undoable.
- **Map canvas**: ways and nodes with drag-to-pan, wheel zoom at the cursor,
  fit, click-to-select (shift-click adds/toggles), drag-to-move selected nodes,
  and the draw-way tool with node snapping and a rubber-band preview.
- **Unsaved work**: closing the window or Ctrl+Q with edits opens Save /
  Discard / Cancel; Save without a path asks for one first. A download merges
  the new data without moving or zooming the view.
- **Map styles**: View → Map style… picks the embedded JOSM default MapCSS
  style, a small embedded Minimal style, or a `.mapcss` file you load (with
  `@import`). Styles are also discovered in `ROSM_STYLES_DIR` or
  `~/.config/rosm/styles`; the choice is saved in the config file. The
  stylesheet paints fills, line colour/width/dashes, casings, node symbols,
  icons and labels, respecting zoom ranges and `z-index` order, nested
  child/parent selectors and SVG icons with text, `<use>`, clip paths and blur
  shadows. View → Map style settings… lists the style's `setting::*` toggles;
  the values persist per style and feed the `setting()` selector, with a reset
  button for the declared defaults.
- **Node markers**: below z16 nodes are hidden; at z16 they are 2×2 px dots,
  and from z17 on their square size stops growing: ordinary nodes are 5×5
  logical-pixel unfilled yellow outlines, nodes tagged without a POI icon are
  5×5 cyan fills, selected nodes are 5×5 red fills, and nodes shared by more
  than one way are 7×7. POI icons stay a fixed 16×16 at every zoom and never
  get a cyan square; a selected POI keeps its icon with a red frame. Sizes are
  logical points (so HiDPI and the interface scale rasterise them crisply),
  and the same rules apply to the embedded default style and loaded MapCSS
  symbol styles.
- **High-zoom geometry**: way geometry is never simplified or point-merged
  from z16 up, where node markers are visible. A slow-frame adaptive level can
  simplify way paths only at far zoom levels where nodes are hidden, keeping
  every circular footway's points and all editing vertices up to z20 and
  beyond. The per-frame vertex budget stays the hard cap at every zoom.
- **Map context menu**: right-click a primitive to select it and open the
  actions that apply (zoom, tags, advanced info, copy, object history,
  geometry, relation and delete); right-click empty map for paste, select all,
  zoom, fit and Download here. Entries share the menu bar's command registry,
  shortcuts and enabled states.
- **Drag-and-drop**: dropping OSM XML/PBF opens another data layer, `.gpx`
  adds a GPX overlay and JOSM imagery XML adds imagery layers; a drop hint
  names the files and formats while they hover over the window.
- **Status bar**: active layer, live node/way/relation counts, per-type
  selection counts, cursor latitude/longitude, zoom level, the current map
  mode with a one-line hint, unsaved-changes indicator and the latest message.
- **Keyboard cheat sheet**: Help → Keyboard shortcuts opens a searchable,
  category-grouped table generated from the live shortcut registry, with the
  action, keys and full menu path.
- **Window**: titled `ROSM`, opens at 1280×800, minimum 900×600.

## Editing

![A way drawn, tagged and a node moved](docs/editing.png)

- **Select**: click a node or way (nodes win within their hit radius), shift-click
  to add or remove, Esc clears. `Ctrl+A` selects all, `Ctrl+Shift+A` inverts.
  The inspector follows the selection; with several primitives selected it
  shows a summary.
- **Place search**: View → Go to place… queries Nominatim for a place,
  address or postcode (set `ROSM_NOMINATIM_URL` for a mirror), lists the
  results with their place type and centres the map on the clicked one.
- **Search**: `Ctrl+F` opens the JOSM-syntax search dialog (`type:` with
  `node`/`way`/`relation`/`closed`, `key=value`, `key!=value`, `key~regex`,
  `key!~regex`, `key`, `key=*`, `key=`, `key:contains`, numeric `id:`/`nodes:`/
  `ways:`/`members:`/`tags:` ranges and comparisons, `selected`, `modified`,
  `untagged`, `user:`, `uid:`, `role:`, `inview`, `preset:Name` for a catalogue
  preset and MapCSS selectors as `mapcss:"selector"` or `[selector]`, with
  `and`/`or`/`xor`/`-`/`!`/`not` and parentheses). The results list shows type,
  id and name with a count per type; replace, add or remove the selection, zoom
  to the matches, copy the ids or export the list. A parse error is underlined
  in the input at its position, and the last ten expressions stay in the history
  chips.
- **Lasso**: pick the Lasso tool and drag a polygon; nodes inside and ways
  fully inside are selected (Shift adds).
- **Move node**: drag a selected node. The ways follow the pointer as a preview
  and one undoable `Move nodes` command is committed when the drag ends (not one
  per pixel); every selected node moves along. Edit → Move selection to
  coordinates sets exact latitude/longitude.
- **Draw way**: pick the Way tool, click empty canvas to create a node or click
  an existing node to snap to it, Enter or double-click finishes (and selects the
  new way so tags can be set immediately), Esc ends the draft and keeps the way with its nodes (a lone node stays a node). Clicking a way
  segment inserts a node there and continues from it; clicking the first node
  closes the way. With a way selected the draft extends it from the end (or the
  start when its first node is clicked).
- **Draw node**: click the map to add a standalone node.
- **Follow line**: while drawing, select one open way that shares the draft's
  last node and press `Shift+F`; its nodes are appended so the new line follows
  the existing one.
- **Insert node**: pick the Insert tool and click a way segment to add a node
  between its two nodes.
- **Split**: pick the Split tool and click a node in the middle of an open way,
  or click a segment to insert a node there and split; both chunks stay
  selected. A selected way wins when several ways use the clicked node.
- **Extrude**: pick the Extrude tool; the segment under the cursor is
  highlighted before you drag. Drag it to pull it into a rectangle (a two-node
  way becomes a closed area). Hold Shift while dragging to constrain the
  offset to 90° to the segment.
- **Accuracy**: with the Accuracy tool, drag a way node to place it exactly,
  snapping to nearby nodes and segments; click a segment to insert a node.
- **Parallel way**: pick the Parallel tool and drag a way sideways to create an
  offset copy that keeps its tags.
- **Tags**: edit a row and press Enter or leave the field to commit it; `×`
  removes a tag; the bottom row adds a new key/value. Each commit is one core
  command and can be undone. While a field has focus, suggestions from the data
  set and the recent tags appear under the table, and the "Recent:" chips apply
  a remembered tag to the selection. With several primitives selected the table
  shows the union of their tags; a shared value is prefilled, mixed values are
  hinted, and each change applies to all of them as one undoable command.
- **Relations**: Edit → Relations… lists every relation (with a filter),
  creates one from the selection (suggesting multipolygon, route or
  collection and the preset's member roles), and opens the member table: tick
  rows to remove, edit roles in place, reorder with `↑`/`↓` or by dragging a
  row, add the current selection with a role (preset-suggested and numbered
  for routes) or an id (`n123`, `w123`, `r123`, even when the object is not
  downloaded - missing members are marked), and sort by type/id/role,
  role/id, id or reverse. Each change is one undoable core command. The
  editor is laid out like JOSM's: a header with the relation summary, counts
  of missing and incomplete members and the quick actions, the scrolling
  member table, and a pinned footer with Close, the download actions, the
  sort menu and the add controls. The footer never scrolls away, so Save
  (each change is applied immediately) and Close stay reachable with a long
  member list, a long translation or a small window; Esc closes the editor
  when no text field or popup has focus. A collapsible relation tree expands
  nested relations and marks members that are not downloaded; hovering a
  member highlights it on the map and clicking selects and frames it, Select
  members selects the whole relation, Zoom to relation frames its downloaded
  members, the member filter takes JOSM-style tokens (`type:way role:outer
  n123`), the parent relations list jumps to a relation that contains this
  one, and Edit relation tags selects the relation for the Tags inspector.
  Download members fetches every missing or incomplete member (a present way
  without its nodes and a nested relation with absent members count as
  incomplete) in one `/relation/{id}/full` request, Download selected fetches
  the ticked rows, and Download all members refreshes the whole relation even
  when it looks complete; the status line reports what was added, updated or
  could not be fetched, and an offline failure is named as such. The member
  table's direction column is JOSM's connection column: `↓`/`↑` show a way
  traversed forward or backward, `↺`/`↻` a roundabout, `⟲` a closed loop and a
  red `•` a break in the chain, while `→`/`←` mark `forward`/`backward` member
  roles; a route summary says whether the order is correct and Sort members →
  by connectivity reorders the ways into chains (non-sortable members move to
  the end, like JOSM). The relation list can also show only relations that
  contain a selected object. Edit → Merge selection… (`Ctrl+Shift+M`) copies
  the selected objects into another data layer without changing the source.
- **Presets**: the Presets menu lists the JOSM-XML preset catalog - the
  embedded built-in definitions plus any installed preset files
  (`ROSM_PRESETS`, else `~/.config/rosm/presets` and `~/.josm/presets`) - as
  nested group submenus with separators, icons and JOSM's sorting (group
  submenus and presets interleaved per separator segment), after
  Search preset… (`F3`), Search for objects by preset… and Preset
  preferences…. `F3` opens a flat ranked result list with JOSM's
  classification (name, group, tags and favorites), *Show only applicable to
  selection* (with the relation-role exception) and *Search in tags*
  checkboxes; Enter, Select or a double click
  applies the chosen preset. A preset with form fields (combos, checks, check
  groups, multiselects and texts with JOSM's length, multiline, auto-increment,
  last-value and `value_template` options) opens a form first, prefilled from
  the whole selection: a shared value is shown, mixed values as
  `<different>`, checks can be partial, and untouched fields keep each
  primitive's own value. Applying tags the accepted primitives as one
  undoable command, and only primitives whose type the preset accepts.
  Matching uses JOSM's conditions including `match_expression`. Relation
  presets supply their expected member roles: the relation editor shows them
  as one-click chips for the new-member role. Name templates give the OSM
  data tree, relation member table, history header and merge header
  JOSM-style primitive names. Every preset string (item and group names,
  labels, display values, short descriptions, roles, links) is localized
  through JOSM's `tr`/`trc` contexts and the bundled preset tables in
  `lang/presets/`; Hebrew has no JOSM `he.lang` source, so preset content
  stays English there while the interface catalog stays complete.
- **Way and node operations**: Split way `P`, Combine ways `C`, Close way
  `Shift+C` (repeats the first node), Reverse ways
  `R`, Merge nodes `M`, Join node to way `J`, Move node onto way `N`, Unglue
  node `G` and Disconnect node from way `Alt+J`, from the Edit menu or the
  keyboard. `L` aligns the selected nodes in a line, `Shift+L` on a circle,
  `Shift+O` builds a circle through two or three nodes (or replaces a way),
  `Q` squares up the selected ways, `Ctrl+B` turns the selected closed ways
  into a multipolygon relation (roles by nesting, outer tags moved to it) and
  `Shift+J` joins areas into their union (shared edges removed, inner rings
  nested into the relation), `Shift+Y` simplifies the selected ways with a
  maximum-error dialog, `Shift+B` distributes the selected nodes evenly along a
  line (or one way's nodes along the way) and `Shift+M` mirrors the selection
  east-west. With the Select tool, Shift-drag rotates the selection around its
  centre and Alt-drag scales it; both preview live and commit one command.
  `Alt+Shift+O` opens the command history, where clicking a command undoes it
  and everything after it (or redoes it and everything before it). `Ctrl+H`
  opens the object history of the selection (see OSM services).
- **Copy / paste / duplicate**: `Ctrl+C`, `Ctrl+V`, `Ctrl+D`, with id remapping
  of the referenced nodes and relation members; `Ctrl+Shift+V` applies the
  clipboard's shared tags to the selection.
- **Undo/redo** (`Ctrl+Z` / `Ctrl+Y`, toolbar and Edit menu), **delete**
  (`Del`, `Ctrl+Del` to delete the referrers too, Shift-click on a segment with
  the Delete tool to remove just that segment), **save** (`Ctrl+S`, writes with
  the core XML writer), **open** (`Ctrl+O`).

## OSM services

![The upload dialog](docs/upload.png)

- **Download from OSM**: File → Download from OSM… and the toolbar down-arrow
  open the same modal download window, with three tabs. **Slippy map** shows an
  OSM-tile overview map with the current view's bounding box selected on top;
  drag the box to move it, a corner to resize it, drag empty map to draw a
  replacement box (the old one disappears), Alt-drag to pan and the wheel to
  zoom. **Areas around places** searches Nominatim, lists the results and
  builds the box from a radius in kilometres around the chosen place.
  **Bookmarks / Coordinates** has direct min/max fields and a primitive-id
  download (`node 123`, `way 456`, `relation 789`). The live size readout shows
  the width, height and area in square degrees; a box over the OSM API's
  0.25-square-degree limit (and its roughly 50,000-node cap) is warned about and
  needs a second Download to confirm, and a refusal from the server shows that
  same guidance. "Download to new layer" opens the result as a fresh OSM data
  layer instead of merging into the active one. Either way the download is one
  undoable step (or the new layer's own), local primitives with unsaved edits
  are kept, and the viewport is not moved or zoomed to fit the result. The
  dialog preselects the current view when the active layer has data, and
  otherwise reopens on the last downloaded area (persisted in the config; a
  fresh install uses the data bounds or the current view), and every downloaded
  area is added to its layer's extent: the map hatches only the area outside the
  union, so a second download does not re-hatch the first one. The extent list
  is saved in the session, and it is recorded for every download path (dialog,
  quick view, object, download along, update, referrers and remote control).
- **Upload changes**: File → Upload changes… (or the toolbar up-arrow, enabled
  only with pending changes) asks for the changeset comment and (optional)
  source, then sends every created, modified and deleted primitive as one
  osmChange diff. The dialog creates a new changeset from those tags, or sends
  the diff into an existing open changeset of the user picked from the
  changeset manager's open changesets (or typed by id): the existing changeset
  stays open, keeps its tags, and every primitive in the osmChange carries its
  id. The chosen target is remembered across dialog openings. On success the
  server's `diffResult` is applied: new primitives get their server ids (way
  and relation references are remapped), versions are updated and deleted
  primitives are purged.
- **Conflicts**: a 409 upload answer keeps the changeset open and opens the
  merge window, one entry per primitive with three versions: mine, the
  server's (fetched fresh) and the merged result. The merged default follows
  JOSM's rules: a tag I changed keeps my value, a tag only the server has is
  taken over, way nodes and relation members are merged, and a primitive the
  server deleted is a delete-vs-modify conflict. Each entry can keep mine,
  keep theirs or use the merged version (or override one tag, the geometry or a
  relation member); a decision is applied immediately as one undoable command
  and marks the entry resolved. "Apply to all identical cases" repeats it, the
  unresolved-only filter and Next/Previous navigate the entries, and the
  upload is blocked until every conflict is resolved. The retry sends the
  resolved data in the same changeset; a second 409 reopens the window with the
  fresh state.
- **Layers**: the Layers section at the top of the right dock lists every OSM
  data layer plus any imagery and GPX layers, each with a visibility toggle and
  `×` to remove it. Click a data layer's name to make it active: it owns the
  tools, the inspector and its own undo stack, while the other layers keep
  their data and history. `+ Data` adds
  an empty layer, the open dialog adds a file as a new layer, and the Imagery
  menu or the Add imagery dialog adds a `{z}/{x}/{y}` tile background (optionally with `{s}` subdomains) or a WMS
  `GetMap` layer (`{bbox}`, `{width}`, `{height}`, `{proj}`), picked from the
  built-in service presets or from JOSM imagery XML files (`ROSM_IMAGERY`, else
  `~/.config/rosm/imagery.xml` and `~/.josm/imagery.xml`). Tiles are fetched on
  demand with an identifying user agent, cached and drawn under the data, with
  opacity, brightness, contrast and gamma sliders per layer; a failed tile is
  listed in the dock with its error and a Retry button.
  `+ GPX` imports a GPX file drawn over the data.
- **GPX tracks**: a GPX layer holds its tracks, each with segments and points
  carrying latitude, longitude, elevation and time. Its Info window lists one
  row per track with the point count, length, duration, moving time, average
  and maximum speed, elevation gain/loss and elevation range, plus the layer's
  total line length. Lines are drawn as one gradient mesh per segment, in a
  single colour or coloured by speed, elevation or time gap with a legend;
  long tracks are decimated so the frame vertex budget holds. An elevation
  profile window shows elevation over distance for the selected track,
  wheel-zooms around the pointer, reads out distance, elevation and speed
  there and marks the hovered position on the map. Track edits - split at a
  point, merge two tracks, reverse, delete a track or a point range, thin to a
  minimum distance - each undo as one step in the GPX layer's own history,
  never in the OSM data undo stack.
- **Photos/audio**: File → Photos/audio… imports geotagged JPEG photos (GPS
  and time from EXIF), WAV files (duration and an optional date) and other
  audio, reading a timestamp from the file name or modification time when the
  file has none. Markers are drawn on the map and can be clicked; "Correlate
  with GPX" interpolates each timed entry along the first visible GPX track and
  places files without a position on it. No thumbnails or playback.
- **Notes**: File → Notes… (and the Notes dock) downloads the OSM notes of
  the view, or of a box dragged on the map, from the notes API. Gzip and JSON
  answers are handled, the requested limit is capped at the API's 10,000, and
  an area the server refuses reports why instead of a raw HTTP error. The
  notes layer keeps the downloaded box as its own bounds (Zoom to layer data
  works), open notes are amber circles on the map and closed ones grey
  squares; clicking a marker selects it. The dock lists the notes with
  All/Open/Closed/Mine/Commented by me filters, a search over comment text and
  authors, each note's age, and Zoom/Details actions (the author filters use
  the user name from Preferences). The detail window shows the id, status and
  every comment with its author and date, and with an OSM token you can
  comment, resolve or reopen the note there; Reload refetches it with comments
  other users added since the download. The Note tool places a new note at
  the clicked position, while the Notes window also creates one at the map
  centre.
- **Validator**: Edit → Validator… runs the checks on the current data and
  lists errors and warnings (duplicated nodes/ways/relations, duplicated way
  nodes, self-intersecting ways, long segments, direction nodes, missing
  `name:*` translations, barriers/entrances, ways ending on areas, lane tags,
  public transport routes, overlapping ways, unconnected ways, sharp angles,
  unclosed ways, untagged nodes/ways, crossing ways, conditional keys,
  opening hours syntax, internet tags (URL and e-mail syntax, offline),
  similarly named ways/highways, multipolygon members/rings/roles,
  almost-right-angle buildings, power lines, turn restrictions, addresses,
  coastlines, waterway cycles, wrongly ordered coastline/land ways,
  connectivity relations and relation loops). Relation member roles are
  checked against the preset catalog (unknown/empty roles, missing or surplus
  members, accepted member types and simple member expressions). Clicking an
  entry selects the primitive it is about.
  Repairable errors show a Fix button, the first fixable row of each class also
  offers Fix all of this class, and there is a global Fix all; each fix is one
  undoable command and the window summarizes what was fixed or skipped.
  Fixers exist for merging duplicated nodes (tags unioned, relation member
  order kept), deleting duplicate ways (identical tags, or identical nodes
  whose tags are a subset), closing unclosed area ways, deleting empty and
  one-node ways, deleting unconnected untagged nodes whose only keys are
  blank/source/watch/created_by, deleting a contained duplicate building
  outline, removing repeated way nodes and relation members, reversing a
  coastline, and the MapCSS fixAdd/fixRemove/fixChangeKey/fixDeleteObject
  instructions. Report-only, with the reason: nodes at the same position with
  different tags, ways at the same position with conflicting tags, untagged
  ways that still have geometry, untagged nodes carrying
  note/comment/description/fixme, unconnected way end nodes, overlapping
  linear ways, and building outlines that cross each other (only a building
  fully inside another gets the contained-outline fix). A fix whose primitive
  is already gone, or that would touch a primitive another fix in the batch
  changed, is skipped with a message.
  The checks are a ported subset of JOSM's validator, plus
  the MapCSS tag checker over the JOSM validator stylesheets. The same parser
  powers the mappaint engine (View → Map style…): the JOSM default style and
  loaded `.mapcss` files paint fills, lines, casings, dashes, node symbols,
  icons and labels with zoom ranges and layer order. Multipolygon relations
  fill their outer rings with the inner rings cut out, SVG icons and
  `repeat-image` patterns are rasterised from the bundled files, large areas
  can use JOSM's partial (edge-band) fill, and child/parent selectors such as
  `way > node` change the paint from the neighbouring primitive.
- **Remote control**: View → Remote control… (or Preferences → Remote
  control) enables JOSM's remote-control HTTP endpoint on 127.0.0.1 (default
  port 8111); the port, an auto-start choice and the "always allowed" features
  persist in the config file. Every request asks first (Allow once / Always
  for this feature / Deny), and the endpoint understands `load_and_zoom`,
  `zoom`, `import`, `load_object`, `add_node`, `imagery`, `select`, `features`
  and `version`. See [Remote control](#remote-control) for the examples.
- **Sessions**: File → Session… saves the open file, map centre/zoom, theme,
  layer visibility, GPX layers and imagery URLs to a small text file, and loads
  them back (reopening the OSM file). Unsaved edits and the undo history are
  not part of a session.
- **Object history / reverter**: `Ctrl+H` (or Edit → Object history…) fetches
  every server version of the selected primitive and lists them with their
  user, date, changeset and deleted flag. Two versions are compared in a tag
  table (reference vs selected) with a geometry summary, and "Revert to this
  version" restores the old tags and geometry as one undoable command (a deleted
  version deletes the primitive; missing referenced nodes or members are
  refused). The primitive keeps its current version, so the revert uploads as a
  normal modification.
- **Changeset manager**: File → Changeset manager… loads a changeset by id
  (prefilled after an upload) or from an osm.org URL and shows its full tags,
  open state, bounds, created/closed times and discussion; its objects are
  listed grouped by node/way/relation with their tags, and one that is in the
  edited data can be clicked to select and zoom to it. Search lists changesets
  by user, uid, open/closed state, inclusive created date range and the current
  view's bbox, or "Mine" for the configured OSM user, newest first and paged;
  each row shows id, state, user, created/closed, size, bounds and comment. The
  loaded changeset's tags can be set or removed (PUT /changeset/{id}), a comment
  posted, an open changeset closed after a confirmation showing its size, and
  it can be opened on osm.org; its contents can be merged into the edited data
  as one undoable step so they can be selected, or downloaded as a new layer.
- **Authentication**: `ROSM_OSM_TOKEN` (an OAuth2 bearer token) or
  `ROSM_OSM_TOKEN_FILE` (a file containing it); `ROSM_OSM_API_URL` changes the
  server (default `https://api.openstreetmap.org/api/0.6`). Preferences →
  Server has one normal OSM API server setting: OpenStreetMap
  (`https://api.openstreetmap.org/api`, the default) or the OSM development
  server (`https://master.apis.dev.openstreetmap.org/api`, also proposed by
  JOSM), plus a custom URL (trailing `/` or `/api/0.6` is normalized). Like
  JOSM, the OAuth 2 endpoints are derived from the API URL: production uses
  `https://www.openstreetmap.org/oauth2/authorize` and `/token`, any other
  server uses its website (the API URL without `/api`) plus
  `/oauth2/authorize` and `/oauth2/token`. The official servers use JOSM's
  built-in OAuth applications without asking for credentials: the production
  app is a public PKCE client with no secret, and the development app has its
  built-in client id and secret only for the exact dev API URLs. The normal
  view shows only the API server, token status and authorization button; a
  local listener on `http://127.0.0.1:8111/oauth_authorization` captures the
  code automatically (with a manual paste fallback if the browser cannot be
  opened), authorization sends a PKCE S256 challenge, and refresh works with a
  saved refresh token. Custom servers and your own OAuth 2 application (client
  id, client secret, endpoints, redirect URI, scope) live under the collapsed
  Advanced OAuth settings section; built-in credentials never appear there
  and are never sent to a custom server. To authorize ROSM under its own name
  instead of JOSM's built-in client, register an OAuth 2 application on the
  server's website (openstreetmap.org:
  <https://www.openstreetmap.org/oauth2/applications>) with exactly the
  redirect URI shown in Advanced OAuth settings (default
  `http://127.0.0.1:8111/oauth_authorization`) and the scopes you request,
  then untick Use default settings and enter its client ID and secret. The
  application name on the server's authorized-applications page comes from
  that registration, not from ROSM's authorization request; the built-in
  production client is JOSM's public PKCE application, so the OSM site lists
  it as JOSM. Changing the server drops the old server's token and custom
  credentials. Web links (Advanced info (web),
  History (web), Copy server URLs, changeset pages) follow the selected
  server's website, and downloads, uploads, notes, remote control and object
  history all use the chosen API. GUI state (theme, dock visibility,
  node/way visibility, map style) and the OAuth fields including the
  access/refresh tokens are saved to `$ROSM_CONFIG_FILE` or
  `~/.config/rosm/config.toml` (owner-only permissions on Unix; the old
  `~/.config/rosm/settings` file is migrated once) and loaded at startup, so an
  authorization survives a restart. Tokens and client secrets are never
  logged. Local files never need a token, network connection or OAuth prompt.
  Without a token the upload dialog says so instead of panicking.

## Imagery sources

The Add imagery dialog (and the Imagery menu's provider picker) offers three
kinds, remembered with the layer and saved in a session:

- **Slippy tiles** – `https://tile.openstreetmap.org/{z}/{x}/{y}.png`; `{s}`
  picks an `a`/`b`/`c` host, e.g.
  `https://{s}.tile.example/{z}/{x}/{y}.png`.
- **WMS** – a base URL plus layers and optional styles, format, version and
  CRS. The dialog builds the `GetMap` request for each tile, e.g. base
  `https://server.test/geoserver/wms` with layer `ortho:photo` becomes
  `https://server.test/geoserver/wms?SERVICE=WMS&VERSION=1.1.1&REQUEST=GetMap&LAYERS=ortho:photo&STYLES=&FORMAT=image/png&TRANSPARENT=TRUE&WIDTH=256&HEIGHT=256&SRS=EPSG:3857&BBOX=...`.
  `EPSG:4326` is also accepted; version 1.3.0 sends `CRS=` instead of `SRS=`.
- **Template** – `https://server.test/get?BBOX={bbox}&WIDTH={width}&HEIGHT={height}`
  or `https://server.test/get?minx={minx}&miny={miny}&maxx={maxx}&maxy={maxy}`;
  `{proj}` and `{srs}` fill `EPSG:3857`.

Only `http(s)` URLs are accepted, and a template needs `{bbox}` or all four
corner placeholders. Old saved URLs keep working: `{z}/{x}/{y}` becomes Slippy
and any other coordinate template becomes Template.

The imagery and layer controls added for the owner request list:

![A filled area over imagery at the 0.6 default](docs/item118-area-fill-60.png)
![The same area at Area fill opacity 1.0](docs/item118-area-fill-100.png)
![The Imagery menu at a high zoom with the hidden count](docs/item118-imagery-menu-high-zoom.png)
![The Layers dock without the + Imagery button](docs/item118-layers-dock.png)
![A newly added imagery row under the data row](docs/item118-imagery-under-data.png)
![The offset drag mode mid-gesture](docs/item118-offset-drag.png)
![Reset offset after the drag](docs/item118-offset-reset.png)
![The row menu's opacity slider at 50%](docs/item118-layer-opacity.png)
![Preferences -> Map style with the Area fill opacity slider](docs/item118-area-fill-preferences.png)

## Remote control

View → Remote control… (or Preferences → Remote control) starts a small HTTP
endpoint on `127.0.0.1` only, port 8111 by default, so an external tool can
drive the editor the way it drives JOSM. The port and the auto-start choice are
saved; the endpoint can also come up with the app.

Every request must be allowed by the user first. A modal names the requesting
feature, the sender (the `Referer` host, or `localhost`) and the exact action,
with three choices:

- **Allow once** runs just that request.
- **Always for this feature** runs it and records the feature, e.g.
  `allow = "load,import"`, in the `[remote]` table of
  `~/.config/rosm/config.toml`; the Preferences tab lists every feature and can
  revoke it.
- **Deny** answers HTTP 403 and queues nothing.

`/version` and `/features` are requests too (the "Report the protocol version
and features" feature), so a website cannot fingerprint the editor without
permission. The commands are:

| Request | What it does |
| --- | --- |
| `/version` | JSON protocol version (1.13), application and ROSM version. |
| `/features` | JSON list of the commands, parameters and optional parameters. |
| `/load_and_zoom?left=&right=&top=&bottom=[&select=node1,way2]` | Downloads the bounding box from the OSM API, merges it as one undoable download, selects the objects and frames the result. `bbox=minlon,minlat,maxlon,maxlat` is accepted as an alternative. |
| `/zoom?left=&right=&top=&bottom=[&select=…]` | Changes the viewport without downloading. |
| `/import?url=https://…/map.osm` | Fetches an OSM XML or PBF file from an `http(s)` URL and opens it as a new data layer. |
| `/load_object?objects=node1,way2[&relation_members=true]` | Downloads objects by id, merges them as one undoable download, selects them and frames them. |
| `/add_node?lat=&lon=` | Creates a node and selects it. |
| `/imagery?url=https://…/{z}/{x}/{y}.png` | Adds a `{z}/{x}/{y}` (or WMS `{bbox}`) imagery layer. |
| `/select?objects=node1,way2` | Changes the selection. |

Examples (run them in a browser or with `curl` after enabling the endpoint and
choosing Allow):

- <http://127.0.0.1:8111/version>
- <http://127.0.0.1:8111/load_and_zoom?left=8.19&right=8.20&top=48.605&bottom=48.590&select=node413602999>
- <http://127.0.0.1:8111/import?url=https%3A%2F%2Fexample.org%2Fmap.osm>
- <http://127.0.0.1:8111/load_object?objects=way106159509&relation_members=true>

Security limits: the listener binds the loopback interface only and is off by
default. Request lines and headers are bounded (16 KiB), query strings are
bounded (8 KiB), every latitude/longitude and object id is validated, at most
500 objects are accepted per request, and remote downloads are capped at the
OSM API's 0.25-square-degree limit. `/import` accepts only `http`/`https` URLs
(never a local path or `file:` URL) and caps the response at 64 MiB; there is
no arbitrary-file or export command. Unknown commands and malformed query
strings get an explanatory HTTP 400 without touching the editor, and a denied
request gets HTTP 403.

## Keyboard shortcuts

| Shortcut | Action                        |
| -------- | ----------------------------- |
| `Ctrl+O` | Open file                     |
| `Ctrl+S` | Save file                     |
| `Ctrl+Q` | Quit                          |
| `Ctrl+Z` | Undo                          |
| `Ctrl+Y` | Redo                          |
| `Ctrl+A` | Select all                    |
| `Ctrl+Shift+A` | Invert selection        |
| `Ctrl+C` | Copy selection                |
| `Ctrl+Shift+C` | Copy the selected nodes' coordinates |
| `Ctrl+Shift+U` | Copy the selection's server URLs |
| `Ctrl+V` | Paste                         |
| `Ctrl+Shift+V` | Paste tags onto the selection |
| `Ctrl+D` | Duplicate selection           |
| `Delete` | Delete selection              |
| `Ctrl+Delete` | Delete selection and its referrers |
| `P`      | Split way at selected nodes   |
| `C`      | Combine selected ways         |
| `Shift+C` | Close the selected open way |
| `R`      | Reverse selected ways         |
| `M`      | Merge selected nodes          |
| `Ctrl+Shift+M` | Merge the selection into another data layer |
| `J`      | Join node to nearest way      |
| `N`      | Move node onto nearest way    |
| `G`      | Unglue node                   |
| `Alt+J`  | Disconnect node from way      |
| `Ctrl+B` | Create multipolygon           |
| `Shift+J` | Join areas                   |
| `Shift+Y` | Simplify way                 |
| `Shift+B` | Distribute nodes             |
| `Shift+M` | Mirror selection             |
| `Alt+Shift+O` | Command history          |
| `Ctrl+H` | Object history of the selection |
| `Ctrl+Shift+I` | Open the selection's OSM page in the browser |
| `Ctrl+Shift+H` | Open the selection's OSM history in the browser |
| `F1` | Open the help browser |
| `Ctrl+F` | Search the data set           |
| `F3`     | Search tagging presets        |
| `F`      | Fit map to data               |
| `2`      | Zoom to the active layer      |
| `3`      | Zoom to the selection         |
| `4`      | Zoom to the first conflict    |
| `5`      | Zoom to the downloaded areas  |
| `6`      | Zoom to the selected validator problem |
| `8`      | Zoom to the previous view     |
| `9`      | Zoom to the next view         |
| `Enter`  | Finish the way being drawn    |
| `Esc`    | End drawing (keeping the way) / clear selection / close dialog |

While a text field has focus only `Ctrl+Q` is handled, so typing a path or tag
never triggers the other commands.

## Plugins

ROSM has two kinds of plugin behind one trait (ADR-017, ADR-031). A built-in
plugin is a Rust `Plugin` implementation linked into the binary; a third-party
plugin is a WebAssembly module loaded from disk. Both appear in Preferences →
Plugins with the same name, description and enable checkbox. The choice is
written to the `[plugins]` table of the configuration file and applies at the
next start.

See [plugins/README.md](plugins/README.md) for the contributor guide: a minimal
guest, the versioned ABI reference, limits and debugging, plus two buildable
examples under `plugins/examples/`.

Two built-in examples ship with the app and are off by default:

- **FIXME checker** adds every `fixme` tag on a node, way or relation to the
  Validator (test name "FIXME tags") and draws a red marker on the object.
- **Oneway arrows** draws a direction arrow on every highway way carrying
  `oneway=yes|true|1|-1|reverse`.

### WASM plugins

Drop a `.wasm` file (or a `.wat` text module) into `~/.config/rosm/plugins/`,
or point `ROSM_PLUGINS_DIR` at another directory, then restart ROSM. The GUI
scans the directory, adds every valid module to the registry, and lists a bad
module in Preferences with the path and the reason it was skipped. A plugin's
findings and overlays are read-only; a v2 guest can also offer map modes whose
edit ops the host applies to the active layer (see below).

A module inside the user plugin directory runs normally. A module anywhere
else — `ROSM_PLUGINS_DIR` pointing at a download folder, or a file copied out
of one — is listed but disabled until you trust that exact build. Preferences →
Plugins shows the module's SHA-256 and a **Trust this build** button; trusting
adds `"absolute/path" = "sha256"` to the `[plugin_trust]` table of the config
file and rescans. If the bytes at a trusted path change, the entry is revoked
and the module is disabled again with "changed since it was trusted". This is
content-addressed local trust, not a publisher signature: it protects against
a module being swapped behind your back, not against a malicious author whose
hash you chose to trust.

A guest exports `memory`, `alloc(len) -> ptr`, `plugin_id() -> i64`,
`plugin_name() -> i64`, optional `plugin_description() -> i64`,
`validate(ptr, len) -> i64`, `map_overlays(ptr, len) -> i64`, and optionally
`commands() -> i64` and `run_command(id_ptr, id_len, ctx_ptr, ctx_len) -> i64`.
A v2 guest also exports `abi_version() -> i32` returning `2` (absent means
ABI 1, which keeps working unchanged), optional `map_modes() -> i64` and
`map_mode_event(ptr, len) -> i64`.
It may import only `env.log(level, ptr, len)`,
`env.get_setting(key_ptr, key_len) -> i64` and
`env.set_setting(key_ptr, key_len, val_ptr, val_len) -> i32`. The input is a
JSON summary of the data set plus `summary` counts, `selection_summary` ids,
the current `selection` with tags, the map `viewport`, and the active layer's
`name`/`extent`; the result is a JSON array of findings or overlays (marker,
line, arrow or text label). The `i64` return packs an output buffer as
`(ptr << 32) | len`.

`map_modes` returns toolbar toggles such as
`[{"id":"buildings","name":"Buildings","icon":"buildings","shortcut":"B","cursor":"crosshair"}]`.
While one is active the guest receives press/drag/release/move/double-click/
escape events and answers `{"ops":[...],"status":"...","consumed":true}`. The
event also carries `hover`, the host's own hit test under the pointer (a node
or a way segment with the pointer projected onto it), and the answer may carry
a `preview` (`polylines`, corner `nodes`, optional `circle`) the host paints as
a temporary dashed overlay in the mode's accent colour - never an edit and
never in the undo history. The
ops are `add_node`, `add_way` (existing ids, coordinates and/or `insert_node`
refs), `insert_node` (inserts a node into a way segment and names it for a
later `{"ref":"p1"}` entry), `set_tags`,
`select`, `clear_selection` and `message`; the host validates all of them and
applies the list as ONE undoable edit on the active layer, so undo/redo and the
dirty flag behave as if you drew it. A bad op refuses the whole event with a
status message and no partial edit; a bad preview is refused the same way but
never disables the guest. An unknown mode icon or a shortcut that
collides with a built-in command is reported as a plugin problem, never a
panic.

`commands` lists entries in the **Plugins** menu; running one calls the guest
and may request only four host actions: zoom to a bbox, select ids, show a
message, or write a status-bar note. Anything else is rejected. Settings are
kept per plugin in `[plugins.settings.<plugin-id>]` in the config file, and
`env.log` lines appear in **Plugins → Show log**.

`rust/rosm-core/tests/plugins/example.wat` is a v2 guest: one warning and one
marker plus a Buildings map mode that adds a closed tagged way on a press;
`selection-info.wat` demonstrates the selection and viewport fields with a
text overlay, and `settings-commands.wat` demonstrates a setting, a command and
a log line.

The host limits a module to 512 KiB, linear memory to 4 MiB, JSON in and out
to 1 MiB each, and a hook call to 50 million fuel units. A plugin may keep 64
settings of up to 128-byte keys and 4 KiB values (64 KiB total), 32 commands,
32 map modes, and a 512-line log ring. One map-mode event may carry 4,096 ops,
an `add_way` 2,000 nodes, and an op 255 tags whose keys and values are at most
255 bytes; coordinates must be finite WGS84 values. A text overlay is capped
at 160 characters. There is no WASI, no filesystem and no network import. A
trap, exhausted fuel or malformed JSON disables that guest for the session with
a status message (the app keeps running); a semantic limit refusal only drops
the event. Neither is a panic.

To build a real guest with Rust, compile for the WebAssembly target and
implement the exports above (for example with `wasm-bindgen`-free
`#[no_mangle] extern "C"` functions):

```sh
rustup target add wasm32-unknown-unknown
cargo build --target wasm32-unknown-unknown --release
cp target/wasm32-unknown-unknown/release/my_plugin.wasm ~/.config/rosm/plugins/
```

DESIGN.md → Plugins has the full trait, the ABI table, the JSON schemas and
the host limits. To write a built-in plugin instead, implement
`rosm_core::plugin::Plugin` under `rosm-core/src/plugin/`, add it to
`builtin::all`, and cover it with a unit test.

### Buildings tools

**Buildings tools** is a real WASM guest that ships with ROSM (JOSM's
[Buildings tools](https://wiki.openstreetmap.org/wiki/JOSM/Plugins/BuildingsTools)).
The module is bundled in the binary and copied into the plugin directory on
first run, so there is nothing to download.

To enable it:

1. Open **Settings → Plugins**.
2. Tick **Buildings tools**.
3. Press **Reload plugins** (no restart of ROSM is needed).

Then press **B** or click the **Buildings** toggle in the toolbar. **Esc**
leaves the mode. Its options are in the same **Settings → Plugins** tab under
"Buildings tools options": the tag list applied to every new building
(default `building=yes`), width, length step, shape, big buildings mode,
"Select newly drawn building", "The selection replaces the existing one", and
the **Address** group: "Use address", street, next house number, step and
"Use address nodes under buildings".

With "Use address" on, every new building gets `addr:street` and
`addr:housenumber` from those fields, and the number advances by the step after
each building, keeping a letter suffix (`12a` + 2 -> `14a`; a negative step
goes back). An unparsable number is used as written but not advanced, with a
status message. JOSM opens a modal address dialog per building; the WASM ABI
has no modal, so these settings fields replace it.

With "Use address nodes under buildings" on, a finished building looks at the
address-tagged nodes inside its ring (the host sends up to 500 of the current
view). Exactly one node: its `addr:*` tags fill the building's missing address
tags (the building's own tags win), its relation memberships move to the new
way with the same roles, and the node is deleted - all in one undoable
command. Several nodes under the building merge none, with a status message.

Rectangle mode works like the Add tool, in three clicks:

1. **First corner**: the click snaps to an existing node, inserts a node when
   it lands on a way, or creates one in empty space. Moving then stretches the
   first wall, with its length in the status hint (`Wall 12.4 m - click to set`).
2. **Second corner**: the click sets the wall end. Moving now stretches the
   rectangle perpendicular to the wall, on the pointer's side, all four
   corners previewed.
3. **Depth**: the third click places the building as one closed tagged way.

A short press-drag-release still sets the first corner and the wall end at
once, as an alternative. With a way selected the wall follows its direction
(angle snapping); a length step snaps the wall length; a fixed width sets the
depth and the pointer only chooses the side (a negative width flips it).
**Alt+Z** switches to circle mode (the first click is the centre, the second
the edge, and the preview is a real circle) and **Alt+R** back to rectangles;
with a fixed width a circle is one click, the width being its diameter.
**Big buildings mode** makes Shift on the second click treat the wall as the
diagonal: the rotated rectangle is created at once, with no depth click.
The crosshair turns parallel to the wall while a preview is active, through
the answer's `cursor_angle`.
**Esc** at any stage clears the preview and cancels without an edit, and
switching tools, disabling the plugin, changing the layer or panning abandons
the gesture.

Every edit is one undoable command. The status bar names the step, and
auto-select selects the finished building when enabled.

![Settings → Plugins with Buildings tools enabled](docs/plugin-buildings-tools-settings.png)
![The Buildings map mode active with its status hint](docs/plugin-buildings-tools-mode.png)
![Mid-wall stretch with the wall length hint](docs/plugin-buildings-tools-wall.png)
![Mid-depth stretch showing the rectangle preview](docs/plugin-buildings-tools-depth.png)
![A drawn building selected, with building=yes in the Tags dock](docs/plugin-buildings-tools-finished.png)
![Circle preview mid-drag, with the diameter hint](docs/plugin-buildings-tools-circle-preview.png)
![A finished circle building selected, with building=yes in the Tags dock](docs/plugin-buildings-tools-circle-finished.png)
![Big-buildings diagonal in progress: the rotated outline from the first corner](docs/plugin-buildings-tools-big-diagonal.png)
![The Address settings group](docs/plugin-buildings-tools-address-settings.png)
![A building with addr:street and addr:housenumber in the Tags dock](docs/plugin-buildings-tools-address-tags.png)
![An address node before the merge: its tags and relation membership](docs/plugin-buildings-tools-address-node-before.png)
![After the merge: the building carries the address and the relation membership](docs/plugin-buildings-tools-address-node-merged.png)

The guest's source is `plugins/buildings_tools/` (its own workspace); its
README has the command that rebuilds the committed
`plugins/buildings_tools.wasm`.

## Languages

The shell strings are written in English in the source and looked up through
`src/i18n.rs`; a miss falls back to the English msgid, so a catalog may cover
only part of the UI. `lang/en.lang` is the canonical msgid list and
`lang/<code>.lang` files are `msgid<TAB>msgstr` lines.

Preferences → Display lists every shipped catalog with its coverage and a
**System** entry. Picking a language applies on the next frame (no restart) and
is saved as `[display] language`; `system` follows `LANG`/`LC_ALL` when the
locale maps to a shipped catalog and otherwise uses English.

| Language | Code | Translated | Coverage |
| --- | --- | ---: | ---: |
| English (source) | `en` | 1802 | 100% |
| Deutsch | `de` | 1802 | 100% |
| Français | `fr` | 976 | 54% |
| Español | `es` | 988 | 55% |
| Nederlands | `nl` | 163 | 9% |
| Italiano | `it` | 169 | 9% |
| Português (Brasil) | `pt_BR` | 171 | 9% |
| Русский | `ru` | 1802 | 100% |
| עברית | `he` | 1802 | 100% |
| العربية | `ar` | 1802 | 100% |
| 简体中文 | `zh_CN` | 1802 | 100% |
| 繁體中文 | `zh_TW` | 1802 | 100% |
| 日本語 | `ja` | 1802 | 100% |

`lang/COVERAGE.md` carries the same table, generated by the tool.

Tagging-preset strings use separate bundled tables, `lang/presets/<code>.lang`,
generated from JOSM's `en.lang` + `<code>.lang` by
`tools/josm-translations presets` and filtered to the strings the embedded
presets display. Their coverage is in `lang/presets/COVERAGE.md` (81-98% for
the eleven languages JOSM ships; Hebrew has no `he.lang`, so preset content
falls back to English while the Hebrew UI catalog stays complete). Keeping them
separate leaves the UI catalogs' coverage contract untouched.

Hebrew and Arabic are right-to-left, so selecting them also mirrors the shell:
the dock moves to the left edge, the tool strip to the right, the menu bar
starts at the right, and rows, dialog buttons and the tag table's key/value
columns reverse through `src/ui/rtl.rs`. The map keeps its projection, pan and
zoom, and the keyboard shortcuts do not change. A **Text direction** choice in
the same Display tab (Automatic / Left to right / Right to left, saved as
`[display] text_direction`) forces a direction for testing. Text ordering runs
at the string boundary (`src/bidi.rs`, a UAX #9 subset) because epaint 0.38
shapes with HarfBuzz but has no bidi algorithm of its own: Arabic joins and
ligates correctly, while numbers, `{n}` placeholders and Latin runs stay LTR
islands inside an RTL line. `egui::Grid` has no RTL mode in egui 0.38: the
Server tab's grids mirror cell by cell through `rtl::field`, but the preset
list, Shortcuts table, validator tables, user list, history tag table and
Advanced config grid keep their LTR column order (the tag inspector's custom
table and the relation editor's rows, which are laid out with
`rtl::horizontal` instead of a Grid, do mirror).

Chinese and Japanese are left to right as well, but they need two extra pieces:
a CJK font (below) and character-level line breaking, because those languages
write without spaces between words. `src/ui/cjk.rs` computes break
opportunities with basic kinsoku rules (no line start before
`、。，．：；？！）」』】`, no line end after `（「『【`, Latin words and numbers
stay whole); `Language::t`/`tf` insert them as invisible U+200B spaces so menus,
labels and tooltips wrap normally, and the map wraps a long CJK label over
several lines at the same opportunities.

![The Display preferences in German, with the language list and coverage](docs/preferences-language.png)

![The Hebrew main window](docs/language-he-main.png)

![The Arabic main window](docs/language-ar-main.png)

![The Display preferences in Hebrew](docs/preferences-language-he.png)

![The Display preferences in Arabic](docs/preferences-language-ar.png)

![The Simplified Chinese main window](docs/language-zh-main.png)

![The Japanese main window](docs/language-ja-main.png)

![The Traditional Chinese main window](docs/language-zh-tw-main.png)

![The Display preferences in Simplified Chinese](docs/preferences-language-zh.png)

![The Display preferences in Japanese](docs/preferences-language-ja.png)

![The Display preferences in Traditional Chinese](docs/preferences-language-zh-tw.png)

![A long Chinese layer name wrapped inside the narrow dock](docs/cjk-dock-wrap.png)

![Chinese, Japanese and Korean place names on the map](docs/cjk-map-labels.png)

![Mixed Arabic and Latin text in the Server preferences](docs/mixed-direction-ar.png)

![The Shortcuts grid in Arabic, still ordered left to right](docs/rtl-grid-limitation-ar.png)

The same catalog covers the menus, the docks and inspectors and the main
dialogs; untranslated entries fall back per string, which is why the mix below
is expected:

![The German main window](docs/language-de-main.png)

![The German dock and tag inspector](docs/language-de-dock.png)

![The German Download from OSM dialog](docs/language-de-download.png)

Hebrew and Arabic also need fonts: egui's Ubuntu-Light has no glyphs for either
script, so `fonts/NotoSansHebrew.ttf` and `fonts/NotoSansArabic.ttf` (variable
Noto fonts, SIL OFL, see `fonts/OFL.txt`) are appended as fallbacks in
`src/ui/theme.rs`. Chinese, Japanese and Korean need a CJK face as well:
`fonts/NotoSansCJKsc-Regular.otf` (Noto Sans CJK SC, pan-CJK, SIL OFL) covers
the Simplified and Traditional Chinese, Japanese and Hangul glyphs. The glyph
test scans every shipped catalog and sample CJK place names with them
installed.

The catalogs are imported from JOSM's core translation files (the same
Big-endian `.lang` format JOSM reads) and hand-translated after that. The
Hebrew and Arabic catalogs were seeded from JOSM's Arabic file where the
English msgid matches exactly and filled with machine translation otherwise
(this JOSM checkout has no Hebrew catalog); both are complete over the
inventory, and the placeholder sets were checked against the source.
`nodist/trans/*.lang` only holds plugin descriptions (127 strings), so the
core UI strings come from JOSM's `resources/data/*.lang`. Only exact English
msgids are copied; similar-looking strings with a different meaning are
deliberately left to the English fallback. A small curated catalog per
language corrects the msgids whose JOSM translation is ambiguous in ROSM's
context: `Open` is the verb (German `Öffnen`, not the adjective `Offen`;
French `Ouvrir`, not `État`), `Clear` empties a field rather than deleting
it, `Note` is an OSM note, and `disabled` (a filtered object, greyed out) is
not a handicapped person. Strings JOSM does not translate are translated by
hand in the catalog itself; `import` never overwrites a hand translation.

Import the JOSM matches, write the coverage table and run the catalog tests
from `rust/gui`:

```sh
cargo run --manifest-path tools/josm-translations/Cargo.toml -- import \
    --josm ../../../josm/resources/data \
    --langs de,fr,es,nl,it,pt_BR \
    --overrides tools/josm-translations/overrides
cargo run --manifest-path tools/josm-translations/Cargo.toml -- report \
    --langs de,fr,es,nl,it,pt_BR,ru,he,ar,zh_CN,zh_TW,ja \
    --josm ../../../josm/resources/data \
    --report lang/COVERAGE.md
cargo test i18n
```

`report` prints msgids, translated count, coverage, missing and stale keys per
language and can print one language's missing list (`--emit-missing de`).
`merge --code de --from batch.lang` folds a hand-written batch into a catalog.
`overrides/<code>.lang` uses the same `msgid<TAB>msgstr` format and wins over
the JOSM match. Entries that are not in `lang/en.lang` are ignored.

To add a string, write `tr.t("English text")` in the UI and add the same line
to `lang/en.lang`; to add a language, add a `Definition` (code, native name,
`Direction` and `include_str!`) to `DEFINITIONS` in `src/i18n.rs`, create the
catalog with the tool, and run the tests. The tests reject a catalog entry
whose msgid is not in `en.lang`, an empty translation, a translation whose
`{n}` placeholders differ from the English source, a `COVERAGE.md` row that
disagrees with the catalog, and an English catalog that is not the identity.

## Headless screenshot

Rendering is also available without a window: `--screenshot` runs one frame of
the same UI through `egui-wgpu` into an offscreen texture and writes a PNG of
the whole shell.

`--check-layout` inspects the frame before it is written: text drawn past its
clip rectangle sideways and characters the bundled font has no glyph for are
reported as `layout:` lines and make the command fail. The window sweep
(`python3 tools/sweep-windows.py`) renders every documented window fixture at
1280x800 and 1024x700 with that check and saves the frames under
`target/sweep/`.

The screenshot at the top of this file, `docs/map-real.png`, is a real-data
render rather than a fixture case: it was made from the 6.6 MB OSM XML demo
extract around Chișinău at `data.osm` in the `rosm-demo` checkout (an external
file, not part of this repository), with the view centred on the dense shop
and amenity cluster at 47.0237, 28.8343. The script was a single line,
`view 47.0237 28.8343 17.5`, passed to
`cargo run -- --screenshot docs/map-real.png --script <script> <extract>`.
The same view can be reproduced from any other extract with real shops; it is
deliberately not in the sweep manifest below, which must run on a bare
checkout.

```sh
cargo run -- --screenshot docs/map.png fixtures/crossingWays.osm
cargo run -- --screenshot docs/file-picker.png --script fixtures/file-picker.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/selection.png --select way:-103749 fixtures/crossingWays.osm
cargo run -- --screenshot docs/cycle-select-1.png --script fixtures/cycle-select-1.script fixtures/cycle-overlap.osm
cargo run -- --screenshot docs/cycle-select-2.png --script fixtures/cycle-select-2.script fixtures/cycle-overlap.osm
cargo run -- --screenshot docs/cycle-select-3.png --script fixtures/cycle-select-3.script fixtures/cycle-overlap.osm
cargo run -- --screenshot docs/selection-list.png --script fixtures/selection-list.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/editing.png --script fixtures/editing.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/ways.png --script fixtures/ways.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/lasso.png --script fixtures/lasso.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/search.png --script fixtures/search.script fixtures/styles.osm
cargo run -- --screenshot docs/advanced-info.png --script fixtures/inspect.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/filter.png --script fixtures/filter.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/relations.png --script fixtures/relation.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/relation-memberships.png --script fixtures/relation-memberships.script fixtures/relation-memberships.osm
cargo run -- --screenshot docs/relations-panel.png --script fixtures/relations-panel.script fixtures/relation-memberships.osm
cargo run -- --screenshot docs/relation-add-to.png --script fixtures/relation-add-to.script fixtures/relation-memberships.osm
cargo run -- --screenshot docs/relation-list.png --script fixtures/relation-list.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/merge-selection.png --script fixtures/merge-selection.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/download-along.png --script fixtures/download-along.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/grid.png --script fixtures/grid.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/presets.png --script fixtures/preset.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/presets-menu.png --script fixtures/presets-menu.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/presets-menu-de.png --script fixtures/presets-menu-de.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/presets-geography.png --script fixtures/presets-geography.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/preset-form-ja.png --script fixtures/preset-form-ja.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/preset-multi-form.png --script fixtures/preset-multi-form.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/tags.png --script fixtures/tag.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/multi-tags.png --script fixtures/multi-tags.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/extrude.png --script fixtures/extrude.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/accuracy.png --script fixtures/accuracy.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/parallel.png --script fixtures/parallel.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/follow.png --script fixtures/follow.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/align-circle.png --script fixtures/align-circle.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/create-circle.png --script fixtures/create-circle.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/orthogonalize.png --script fixtures/orthogonalize.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/multipolygon.png --script fixtures/multipolygon.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/join-areas.png --script fixtures/join-areas.script fixtures/areas.osm
cargo run -- --screenshot docs/history.png --script fixtures/history.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/simplify.png --script fixtures/simplify.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/distribute.png --script fixtures/distribute.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/mirror.png --script fixtures/mirror.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/download.png --script fixtures/download.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/download-dialog-last-area.png --script fixtures/download-last-area.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/download-extent-union.png --script fixtures/download-extent.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/dock-collapsed.png --script fixtures/dock-collapsed.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/download-primitive.png --script fixtures/download-primitive.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/preferences.png --script fixtures/preferences.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/about.png --script fixtures/about.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/preferences-language.png --script fixtures/preferences-language.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/language-de-main.png --script fixtures/language-de-main.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/language-de-dock.png --script fixtures/language-de-dock.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/language-de-download.png --script fixtures/language-de-download.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/language-he-main.png --script fixtures/language-he-main.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/language-ar-main.png --script fixtures/language-ar-main.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/preferences-language-he.png --script fixtures/preferences-language-he.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/preferences-language-ar.png --script fixtures/preferences-language-ar.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/language-zh-main.png --script fixtures/language-zh-main.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/language-ja-main.png --script fixtures/language-ja-main.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/language-zh-tw-main.png --script fixtures/language-zh-tw-main.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/preferences-language-zh.png --script fixtures/preferences-language-zh.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/preferences-language-ja.png --script fixtures/preferences-language-ja.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/preferences-language-zh-tw.png --script fixtures/preferences-language-zh-tw.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/cjk-dock-wrap.png --script fixtures/cjk-dock-wrap.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/cjk-map-labels.png --script fixtures/cjk-map-labels.script fixtures/cjk-names.osm
cargo run -- --screenshot docs/mixed-direction-ar.png --script fixtures/mixed-direction-ar.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/rtl-grid-limitation-ar.png --script fixtures/rtl-grid-limitation-ar.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/plugins.png --script fixtures/plugins.script fixtures/plugins.osm
cargo run -- --screenshot docs/plugin-preferences.png --script fixtures/plugin-preferences.script fixtures/plugins.osm
# example.wat is copied into a throwaway user plugin directory so it is trusted;
# the script enables it, enters its Buildings map mode and sends one press.
mkdir -p /tmp/rosm-config/rosm/plugins
cp ../rosm-core/tests/plugins/example.wat /tmp/rosm-config/rosm/plugins/
XDG_CONFIG_HOME=/tmp/rosm-config \
  cargo run -- --screenshot docs/plugin-map-mode.png \
  --script fixtures/plugin-map-mode.script fixtures/plugins.osm
ROSM_PLUGINS_DIR=../rosm-core/tests/plugins cargo run -- --screenshot docs/wasm-plugin-preferences.png --script fixtures/plugin-preferences.script fixtures/plugins.osm
# The bundled Buildings tools: mid-wall, mid-depth and a finished building.
cargo run -- --screenshot docs/plugin-buildings-tools-wall.png --size 800x600 --script fixtures/buildings-tools-wall.script fixtures/plugins.osm
cargo run -- --screenshot docs/plugin-buildings-tools-depth.png --size 800x600 --script fixtures/buildings-tools-depth.script fixtures/plugins.osm
cargo run -- --screenshot docs/plugin-buildings-tools-finished.png --size 800x600 --script fixtures/buildings-tools-finished.script fixtures/plugins.osm
# ... plus circle mode and big-buildings mode.
cargo run -- --screenshot docs/plugin-buildings-tools-circle-preview.png --size 800x600 --script fixtures/buildings-tools-circle-preview.script fixtures/plugins.osm
cargo run -- --screenshot docs/plugin-buildings-tools-circle-finished.png --size 800x600 --script fixtures/buildings-tools-circle-finished.script fixtures/plugins.osm
cargo run -- --screenshot docs/plugin-buildings-tools-big-diagonal.png --size 800x600 --script fixtures/buildings-tools-big-diagonal.script fixtures/plugins.osm
# ... plus the Address group, address tags and the address-node merge.
cargo run -- --screenshot docs/plugin-buildings-tools-address-settings.png --size 900x1100 --script fixtures/buildings-tools-address-settings.script fixtures/plugins.osm
cargo run -- --screenshot docs/plugin-buildings-tools-address-tags.png --size 800x600 --script fixtures/buildings-tools-address-tags.script fixtures/plugins.osm
cargo run -- --screenshot docs/plugin-buildings-tools-address-node-before.png --size 800x600 --script fixtures/buildings-tools-address-node-before.script fixtures/address.osm
cargo run -- --screenshot docs/plugin-buildings-tools-address-node-merged.png --size 800x600 --script fixtures/buildings-tools-address-node-merged.script fixtures/address.osm
# selection-info.wat is trusted through a throwaway ROSM_SETTINGS_FILE, then
# the script enables it and selects node 1.
ROSM_PLUGINS_DIR=../rosm-core/tests/plugins ROSM_SETTINGS_FILE=/path/to/trust.toml \
  cargo run -- --screenshot docs/plugin-selection-overlay.png \
  --script fixtures/selection-info.script fixtures/plugins.osm
cargo run -- --screenshot docs/server-preferences.png --script fixtures/server-preferences.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/menu-search.png --script fixtures/menu-search.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/validator-management.png --script fixtures/validator-management.script fixtures/validation.osm
cargo run -- --screenshot docs/user-list.png --script fixtures/user-list.script fixtures/users.osm
cargo run -- --screenshot docs/save-layers.png --script fixtures/save-layers.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/jump-to-position.png --script fixtures/jump-to-position.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/toolbar-preferences.png --script fixtures/toolbar-preferences.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/menu-preferences.png --script fixtures/menu-preferences.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/merge-gpx.png --script fixtures/merge-gpx.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/gpx-depth.png --script fixtures/gpx-depth.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/delete-from-relation.png --script fixtures/delete-from-relation.script fixtures/delete-from-relation.osm
cargo run -- --screenshot docs/grid-preferences.png --script fixtures/grid-preferences.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/grid-engineering.png --script fixtures/grid-engineering.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/help-browser.png --script fixtures/help.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/photo-thumbnails.png --script fixtures/photos.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/photo-viewer.png --script fixtures/photo-viewer.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/advanced-settings.png --script fixtures/advanced-settings.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/presets-tab.png --script fixtures/presets-tab.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/presets-sources.png --script fixtures/presets-sources.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/presets-custom-group.png --script fixtures/preset-custom-group.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/presets-custom-form.png --script fixtures/preset-custom-form.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/imagery-preferences.png --script fixtures/imagery-preferences.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/imagery-source-dialog.png --script fixtures/imagery-source.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/tile-info.png --script fixtures/tile-info.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/tile-bounds.png --script fixtures/tile-bounds.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/imagery-cache.png --script fixtures/imagery-cache.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/shortcut-preferences.png --script fixtures/shortcuts.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/validator-preferences.png --script fixtures/validator-preferences.script fixtures/validation.osm
ROSM_OSM_TOKEN=demo cargo run -- --screenshot docs/upload.png --script fixtures/upload.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/conflicts.png --script fixtures/conflict.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/changeset-manager.png --script fixtures/changeset.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/changeset-query.png --script fixtures/changeset-query.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/notes.png --script fixtures/notes.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/notes-dock.png --script fixtures/notes-dock.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/note-detail.png --script fixtures/note-detail.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/add-note.png --script fixtures/add-note.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/layers.png --script fixtures/layers.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/layer-dock-drag.png --script fixtures/layer-dock-drag.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/layer-order-before.png --script fixtures/layer-order-before.script fixtures/areas.osm
cargo run -- --screenshot docs/layer-order-after.png --script fixtures/layer-order-after.script fixtures/areas.osm
cargo run -- --screenshot docs/session.png --script fixtures/session.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/recovery.png --script fixtures/recovery.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/session-restore.png --script fixtures/session-restore.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/backup-preferences.png --script fixtures/backup-preferences.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/validator.png --script fixtures/validate.script fixtures/validation.osm
cargo run -- --screenshot docs/validator-fix.png --script fixtures/validate-fix.script fixtures/validate-fix.osm
cargo run -- --screenshot docs/map-style-JOSM-default.png --size 900x600 --style "JOSM default" --script fixtures/styles.script fixtures/styles.osm
cargo run -- --screenshot docs/map-style-Minimal.png --size 900x600 --style Minimal --script fixtures/styles.script fixtures/styles.osm
cargo run -- --screenshot docs/map-style-contrast.png --size 900x600 --style fixtures/styles/contrast.mapcss --script fixtures/styles.script fixtures/styles.osm
cargo run -- --screenshot docs/node-markers.png --size 800x600 --script fixtures/node-markers.script fixtures/node-markers.osm
cargo run -- --screenshot docs/context-menu.png --script fixtures/context-menu.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/file-menu.png --script fixtures/file-menu.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/file-menu-download.png --script fixtures/file-menu-download.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/frame-hud.png --script fixtures/frame-hud.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/frame-hud-context-menu.png --script fixtures/frame-hud-context-menu.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/keyboard-shortcuts.png --script fixtures/keyboard-shortcuts.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/drop-hint.png --script fixtures/drop-hint.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/status-bar.png --script fixtures/status-bar.script fixtures/crossingWays.osm
```

`--style NAME|FILE` selects a built-in style name or a `.mapcss` file for the
screenshot or benchmark. `--script-times` prints one line per executed script
command (see [Dogfooding the integrated app](#dogfooding-the-integrated-app)).
The style fixture includes a multipolygon with an inner ring (the hole in the
water fill) and a `barrier=city_wall` whose `repeat-image` pattern is tiled
along the line.

![The JOSM default map style](docs/map-style-JOSM-default.png)

![The loaded contrast style](docs/map-style-contrast.png)

![Node markers at zoom 19](docs/node-markers.png)

`--size WxH` overrides the default 1280×800.

Frame times are reproducible headlessly with `--bench-frames N`: it renders N
frames after a warm-up frame and prints the average UI, tessellation and GPU
time plus the paint statistics (visible and drawn ways/nodes, node LOD) of the
last frame.

```sh
cargo run --release -- --bench-frames 10 /path/to/file.osm
```

On the 68 MB Liechtenstein extract (`l.osm`, 357k nodes, 42k ways) the debug
build went from 2867 ms per frame to 176 ms, and from 6.3 s to 3.4 s for one
`--screenshot`, after adding the spatial index, culling and node level of
detail (see [DESIGN.md](DESIGN.md#rendering-and-large-data-sets)).

`docs/map.png`, `docs/map-real.png` (the real-data view described above),
`docs/selection.png`, `docs/editing.png`, `docs/ways.png`, `docs/lasso.png`,
`docs/search.png`, `docs/relations.png`, `docs/relation-list.png`,
`docs/relation-memberships.png`, `docs/relations-panel.png`,
`docs/relation-add-to.png`,
`docs/presets.png`, `docs/presets-menu.png`, `docs/presets-menu-de.png`,
`docs/presets-geography.png`,
`docs/preset-form-ja.png`, `docs/preset-multi-form.png`,
`docs/tags.png`, `docs/multi-tags.png`, `docs/extrude.png`,
`docs/accuracy.png`, `docs/parallel.png`, `docs/follow.png`,
`docs/align-circle.png`, `docs/create-circle.png`, `docs/orthogonalize.png`,
`docs/multipolygon.png`, `docs/join-areas.png`, `docs/history.png`,
`docs/simplify.png`, `docs/distribute.png`, `docs/mirror.png`,
`docs/download.png`, `docs/download-dialog-last-area.png`, `docs/download-extent-union.png`, `docs/upload.png`, `docs/conflicts.png`,
`docs/changeset-manager.png`, `docs/notes.png`, `docs/notes-dock.png`,
`docs/note-detail.png`, `docs/layers.png`,
`docs/layer-dock-drag.png`, `docs/layer-order-before.png`,
`docs/layer-order-after.png`,
`docs/multi-layer.png`, `docs/open-pbf.png`, `docs/notes-editing.png`,
`docs/session.png`, `docs/recovery.png`, `docs/session-restore.png`,
`docs/backup-preferences.png`, `docs/validator.png`, `docs/validator-fix.png`, `docs/advanced-info.png`,
`docs/filter.png`, `docs/preferences.png`, `docs/menu-preferences.png`, `docs/about.png`,
`docs/file-picker.png`, `docs/plugins.png`,
`docs/plugin-preferences.png`, `docs/wasm-plugin-preferences.png`,
`docs/plugin-selection-overlay.png`,
`docs/selection-list.png`,
`docs/map-style-JOSM-default.png`, `docs/map-style-Minimal.png`,
`docs/map-style-contrast.png`, `docs/node-markers.png`, `docs/help-browser.png`,
`docs/grid-engineering.png`, `docs/dock-collapsed.png`,
`docs/photo-thumbnails.png` and
`docs/photo-viewer.png` are the committed results. The
editing screenshots show
a way drawn from an existing node, tagged in the inspector, with a node moved;
a way extended, inserted into and split; a selection lasso in progress; the
search dialog with its results selected; the relation editor; the relation
list; the preset search; the inspector with recent tags; the multi-selection
tag table; an extruded segment; a node snapped onto another one; a parallel
copy of a way; a draft following an existing way; a building's nodes aligned
on a circle; a way turned into a circle; a slanted area squared up; a
multipolygon relation created from a closed way; two adjacent buildings joined
into one outline; the command history window; the simplify dialog; three nodes
distributed evenly; a mirrored way; the download dialog; the upload dialog;
the conflict window; the changeset manager; the notes layer; the notes dock
with its filters; the note detail window; a GPX track with
an imagery layer in the layer list; two OSM data layers in the layer list; the
open dialog on a PBF path; the notes window with its compose fields; the
session dialog; the crash-recovery dialog with its leftover autosave layers;
the startup session-restore prompt; the Backup preferences tab; and the
validator with its problem list.

## Tests

```sh
cargo build
cargo test
```

`cargo test` runs 606 tests (plus one ignored): the map viewport and hit-testing (node, way and
segment), the spatial index (grid queries, way de-duplication, cache
invalidation by revision), viewport culling, the node level of detail (bounded
at country zoom, selected/hovered nodes kept), the frame benchmark, geometry
helpers (closest point, lasso polygon), the tool state
machines (selection, draw draft with way extension, lasso, move drag), the
tag-editor logic, the scripted-edit language, shell/theme/shortcut tests, the
download/upload dialog state and the API-backed operations against a mock
transport, plus headless render tests for the plain map, the scripted editing
state, the way operations, the node-marker sizes/fills and the lasso that
check the PNGs are non-blank and contain map colours, and the autosave
manifest round-trip, stale-file
detection, recovery selection, layer skipping, cleanup and restore policy.
The render tests need a wgpu adapter; a software Vulkan driver (Mesa
lavapipe) is enough, no display is required.

### Golden render tests

`tests/golden.rs` renders the committed frames under `tests/golden/` through
the real `--screenshot` path and compares each one with its golden PNG using
two budgets: the mean absolute difference per channel and the fraction of
differing pixels. Both budgets and the per-pixel threshold can be tuned from
the environment when a driver genuinely differs:

| Variable | Default | Meaning |
| --- | --- | --- |
| `ROSM_GOLDEN_MAX_MEAN` | 1.0 | mean absolute difference per channel, 0..255 |
| `ROSM_GOLDEN_MAX_FRACTION` | 0.005 | largest allowed fraction of differing pixels |
| `ROSM_GOLDEN_PIXEL_THRESHOLD` | 12 | a pixel differs above this channel delta |

The cases pin the fixture, the scripted view, the size, the map style and the
theme, use no network and no time-dependent text, and render with a throwaway
`HOME`/config so user settings cannot leak into the image. The Liechtenstein
cases use `fixtures/liechtenstein.osm`, a bbox cut of the 68 MB `l.osm` demo
extract, so the suite is self-contained; `fixtures/node-markers.osm` pins the
5×5 unfilled/tagged/selected squares, the 16×16 POI icon and the 7×7
multi-way and selected+multi-way markers at z19.

After a deliberate visual change, regenerate the goldens and review the image
diff before committing:

```sh
ROSM_GOLDEN_UPDATE=1 cargo test --test golden
```

A failure leaves the actual frame in `target/golden/actual/` and writes an
amplified diff (golden dimmed to grey, differing pixels red) to
`target/golden/diff/`.

The suite is a normal integration test target, so the `cargo test` sweep runs
it with everything else. Run it alone with `cargo test --test golden`, or run
the slow determinism check (every case rendered twice, byte-identical output
required) with `cargo test --test golden -- --ignored`.

### Window sweep gate

`tools/sweep-windows.py` renders every documented window at 1280x800 and
1024x700 with `--check-layout` and saves the frames under `target/sweep/`. It
is a gate, not a screenshot dump: the exit status is non-zero when a case
reports a layout problem (clipped text, a missing glyph, overlapping labels)
or a script error (a script naming a primitive or plugin its fixture does not
have). Each render gets a throwaway `HOME`/config, and the fixture plugins a
script enables are copied into that isolated plugin directory, so a plugin
case does not depend on the developer's settings. The last line is a summary:

```text
summary: 147 cases x 2 sizes = 294 renders: 294 passed, 0 layout failures, 0 fixture failures, 0 skipped
```

Cases that need something outside the repository are skipped with a named
reason instead of failing (the dogfood session needs
`data/liechtenstein-latest.osm.pbf`); `--fail-on-skip` turns skips into
failures when a run must be complete. `--subset` runs the short gate list
covering the cases that used to fail on fixture state plus the windows whose
layout the check has caught before.

`tests/window_sweep.rs` runs the subset in `cargo test`, so a UI change that
clips a row fails the suite. The full sweep is the ignored test:

```sh
cargo test --test window_sweep -- --ignored
```

Run it directly to see every frame and the grouped failure list:

```sh
python3 tools/sweep-windows.py [--subset] [--only SUBSTRING] [--fail-on-skip]
```

## Dogfooding the integrated app

`fixtures/dogfood-liechtenstein.script` is the end-to-end session from item 45.
It drives the same `RosmApp` methods as the shell against the real
Liechtenstein extract, so one headless run exercises opening, inspecting,
validating, editing, filtering, the service dialogs, overlays, the docks,
saving, reopening and closing without a display or network access.

Copy the demo extract under `~/code` (never `moldova-latest.osm.pbf`), then run
from `rust/gui`:

```sh
mkdir -p ../../../data
cp /home/jekader/rosm-demo/liechtenstein-latest.osm.pbf ../../../data/
TMPDIR=/home/jekader/code/tmp cargo run -- \
    --script-times --screenshot target/dogfood-liechtenstein.png \
    --script fixtures/dogfood-liechtenstein.script
```

Use `--release` for a much faster run; the timings below are from the
opt-level-1 debug build. The paths in the fixture are relative to `rust/gui`.
The app starts with a blank layer 0, the PBF becomes layer 1 and the reopened
XML file becomes layer 2; the script removes them again at the end.
`--script-times` prints one
`script line N: <ms> <command>` line per executed command, so a failing step
still leaves the timings of the steps before it.

The scenario covers, in order:

- open the PBF, assert 357,487 nodes / 42,305 ways / 1,051 relations, pan and
  zoom, select by id, by search expression and by lasso, and open the
  advanced-info (tag) window for each selection;
- run the validator, find a deterministic `Missing name:* translation`,
  select and inspect it, fix it with a tag edit, validate again and assert the
  finding is gone;
- draw a three-node way, tag it, join an existing PBF node to it, split it,
  reverse it, and undo/redo every step;
- open the filter dialog, add a `highway=service` hide filter, clear it and
  close the dialog;
- open the Download from OSM dialog and close it without a network request;
- import the GPX fixture, show the offline note layer, toggle the dock and its
  Tags section, open the searchable shortcut sheet and the help browser;
- save as OSM XML, reopen that file as another data layer, compare its live
  counts with the edited layer, then remove the overlay, both data layers and
  every open dialog.

On the 357k-node extract with an opt-level-1 debug build the whole session
took 434 s in 75 commands before performance round 3, dominated by the two
validator runs. After the round-3 fixes (see
[PERFORMANCE.md](../PERFORMANCE.md#round-3-item-46)) it takes 122 s:

| Step | Before | After |
| --- | ---: | ---: |
| open the PBF | 0.6 s | 0.7 s |
| select by expression / lasso | 90 ms / 245 ms | unchanged |
| one tag edit or node move | 105–140 ms | 72–81 ms |
| validator, per run | 212–214 s | 57–58 s |
| filter open / clear | < 1 ms | unchanged |
| filter add (one matching filter) | 0.96 s | unchanged |
| save as XML / reopen it | 1.0 s / 0.8 s | unchanged |
| draw, join, split, reverse | 77–281 ms | edit cost only |
| undo / redo | 77–281 ms | < 1 ms |

Known gaps found by the scenario:

- The validator is still the remaining dogfooding cost. After round 3 a run
  takes 57–58 s: the MapCSS tag checker about 26–30 s (mostly the building
  spatial rules), the preset tag checker about 15 s and the core checks about
  8 s. Memory is unchanged per entry (two full data sets, now shared by
  reference count).
- Core edits no longer copy the data set: since performance round 5 the
  store is an `im::OrdMap`, so a snapshot is O(1) and a tag edit or node move
  costs 0.3–1.6 ms (see [PERFORMANCE.md](../PERFORMANCE.md#round-5-item-48)).
  Opening the PBF is about 1 s now because the persistent map is built by
  insertion; undo and redo remain free.
- The note layer is the offline `notes-demo` state (the real Notes download
  needs the OSM API) and the download dialog is opened and closed without
  pressing Download, because this fixture must never touch the network.

## Layout

- `src/osm.rs` – re-exports the `rosm-core` model and adds the GUI
  `PrimitiveRef` selection type plus read-only helpers (live counts, tags).
  Search parsing and matching live in `rosm-core/src/search.rs`.
- `src/map.rs` – `MapView`: centre, zoom, layer toggles, projection,
  pan/zoom/fit math, painting (selection, move preview, draw draft) and
  hit-testing.
- `src/spatial.rs` – `MapCache`: projected node/way geometry with uniform-grid
  indices, viewport queries and the node-draw cap used by the renderer and
  hit-testing.
- `src/tools.rs` – window-free tool state: `Selection`, `DrawState`, `MoveDrag`.
- `src/tags.rs` – `TagEditor`: draft tag rows and the committed `TagEdit`s.
- `src/relations.rs` – `RelationEditor`: member table drafts, role edits, order.
- `src/ui/presets.rs` – the preset search window and form over
  `rosm_core::preset::xml`.
- `src/services.rs` – OSM service state (download/upload dialogs) and the
  `RosmApp` operations that call `rosm_core::api` and apply the results
  through the editor.
- `src/settings.rs` – the persisted config file (owner-only) and the
  local redirect listener used by the authorize flow.
- `src/layers.rs` – the imagery/GPX layer list, tile math and texture cache.
- `src/imagery_catalogue.rs` – JOSM's imagery provider index: JSON parsing,
  the cached copy with its fetch time and validators, and the picker state.
- `src/territories.rs` and `resources/boundaries.osm` – the country at a map
  point from JOSM's boundary data (OSM data, ODbL; see
  `resources/README.md`).
- `src/media.rs` – photo/audio entries: JPEG EXIF and WAV readers, file-name
  timestamps, GPX time correlation, marker hit-testing, photo thumbnails and
  the viewer image.
- `src/help.rs` – the bundled help topics and their small Markdown parser.
- `src/links.rs` – osm.org browse/history/location URLs and the browser launch.
- `src/grid.rs` – projected engineering-grid lines, thinning and rotation.
- `src/session.rs` – the session file format and the save/load operations.
- `src/autosave.rs` – the autosave manifest, background writer, crash-recovery
  decisions and the session restore policy.
- `src/ui/recovery.rs` – the startup recovery and session-restore windows.
- `src/history.rs` – the object history browser state, version comparison and
  the undoable revert command.
- `src/script.rs` – the small scripted-edit language used by screenshots/tests.
- `src/i18n.rs` and `lang/*.lang` – the string catalogs, language list and
  system-locale mapping.
- `tools/josm-translations/` – the standalone generator that maps JOSM's
  `.lang` translations onto ROSM's msgids and writes the coverage table.
- `src/app.rs` – `RosmApp`: the core `Editor`, map, shell state and command
  handling.
- `src/ui/` – the shell: `theme`, `menu`, `toolbar`, `tool_strip`, `icons`,
  `docks`, `status`, `canvas`, `shortcuts`, `help`.
- `src/screenshot.rs` – headless egui-wgpu one-frame renderer to PNG.

The plugin trait, registry and the two built-in examples are in
`rust/rosm-core/src/plugin.rs` and `rust/rosm-core/src/plugin/builtin.rs`; the
WASM host and ABI live in `rust/rosm-core/src/plugin/wasm.rs`, and the GUI
only scans the plugin directory, projects overlays and draws the Preferences
tab.

## What is next

The full JOSM inventory, with status and priorities, is in
[FEATURES.md](FEATURES.md). The next slices:

- Online-service features (internet-tag reachability, WMS, geocoding) and the
  full preset/MapCSS engines.
- Deeper extension work: signing/trust for downloadable plugins, and richer
  guest APIs than the read-only findings/overlays ABI.

## License and credits

ROSM is a derivative work of JOSM, the Java OpenStreetMap Editor, and is
distributed under GPL-2.0-or-later. The repository root
[README.md](../../README.md) credits the original JOSM developers and notes
that the initial Rust port was done with the help of
[rust-anything](https://github.com/erkamyaman/rust-anything), and
[LICENSE](../../LICENSE) has the license terms. Bundled artwork, data and fonts
keep their original notices: see `resources/README.md` and `fonts/OFL.txt`.
