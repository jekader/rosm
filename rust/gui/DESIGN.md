# ROSM GUI design

`rosm-gui` is the desktop shell of ROSM, a pure-Rust OpenStreetMap editor. The
direction from the project owner is a **modern desktop tool**, closer to the
feel of Blender or Solidcraft than to a JOSM Swing clone: keep the OSM editing
workflows, drop the old layout. This document describes the shell and the first
editing slice.

## Layout

The window is a classic docked-tool layout with the map kept as wide as
possible:

```
┌──────────────────────────────────────────────────────────────────┐
│ File  Edit  View  Presets  Imagery  Plugins  Help                 │  menu bar
├──────────────────────────────────────────────────────────────────┤
│ Open Save │ ⬇ ⬆ │ Undo Redo │ 🔍 ⚙ │ Split Combine … Mirror │ Dock Dark │  toolbar
├────┬─────────────────────────────────────────────┬───────────────┤
│ ▶  │                                             │ ▾ Layers      │
│ ✥  │                                             │  [x] file.osm │
│ ✚  │                map canvas                   │   [x] Nodes   │
│ ╱  │       (ways, nodes, selection, draft)       │   [x] Ways    │
│ ⋯  │                                             │  + Data       │
│    │                                             │  Fit to data  │
│ F  │                                             │ ▾ Tags        │
│    │                                             │  key | value  │
│    │                                             │ ▸ Data browser│
│    │                                             │ ▸ Changesets  │
├────┴─────────────────────────────────────────────┴───────────────┤
│ lat 52.9002 │ lon 8.4001 │ hdg 227° │ ang 164° │ 75 m │ Way -3 · Main St │ help … │  status
└──────────────────────────────────────────────────────────────────┘
```

- The menu bar and toolbar span the window; the status bar spans the bottom.
- The left edge is the vertical tool strip: icon buttons for select/move,
  add, improve geometry, split, insert, extrude, parallel, zoom, lasso, note
  and delete, with fit at the bottom. The icons are inlined from the bundled
  JOSM artwork (`rust/gui/resources/images`, GPL-2.0-or-later, the same licence
  as ROSM). The strip is
  40 px wide, so it costs almost no map space. The four editing modes are
  select/move (S), add (A), improve geometry (W) and split (T); select/move is
  one JOSM-style mode (hover highlights, drag moves the object, drag on empty
  space rubber-bands a fully-inside selection, right-drag pans, middle-click
  shows properties).
- The right dock is one scrollable stack of collapsible sections in JOSM's
  top-to-bottom order: **Layers**, **Tags**, **Relations**, then **Data
  browser**, **Changesets**, **Notes** and **Validator**. Every section is
  toggled in View → Dock sections and the choice is persisted; the data browser
  is hidden by default because its primitive list is slow at real data volumes.
  Layers and Tags are shown by default, and the dock itself is toggled from the
  toolbar or View → Right dock.
- The map canvas is the central panel and owns the `MapView` projection, pan,
  zoom and fit behaviour.
- View → Minimap opens a small overview window: `Overview` unions the data and
  view bounds (padded), draws the ways and the viewport rectangle in the same
  Mercator plane and turns a click or drag back into a map centre. The
  projection/click maths is pure data and unit-tested.
- File → Open recent keeps the last ten successfully opened files in the shell
  state and the config file; File → Close changeset and Upload selection are
  dedicated windows around the same API client. File → Download primitive and
  Update data reuse the download modal and the same merge path.
- The Edit menu's Copy coordinates writes the selected nodes as JOSM's
  decimal-degrees `lat, lon` lines, and Copy server URLs writes one osm.org
  browse URL per saved primitive plus the selected note.
- View → Zoom to layer/download/conflict/problem and Zoom previous/next mirror
  JOSM's `AutoScaleAction`. Download areas are remembered newest-first; the
  zoom history is a bounded viewport stack fed by the fit and zoom actions.
- Preferences has Display, Map style, Presets, Projection, Server, Remote
  control, Shortcuts, Validator, Plugins, Backup and Advanced tabs. Presets manages the
  tagging catalog; Projection switches Mercator/WGS84; Server stores OAuth2 or
  basic credentials together with the proxy and Overpass endpoint; Advanced
  edits the raw config text through the same validating reader/writer; Remote
  control persists its port, auto-start choice and permanently allowed
  features; Plugins lists built-in and
  WASM modules, reports skipped modules and persists the enable checkboxes for
  the next start; Backup sets autosave and session restore.
- Help → Search menu items is a data-driven palette over `Command::ALL` plus
  the shell windows, so a new command appears in the search automatically.
- The P3 windows keep their data separate from their widgets: the user list is
  computed from `OsmMeta`, Save layers from the `DataLayers` sources, the
  toolbar from `ToolbarPrefs`, and the GPX converter is a pure
  `Gpx -> DataSet` function merged through `Editor::merge_layer`.

## Search

Ctrl+F opens the JOSM-style search window. The language lives in
`src/search.rs` as pure code - a tokenizer, a recursive-descent parser and an
evaluator over the `rosm_core` data set - so the dialog, the scripts and the
tests all use one grammar with no widget dependency.

```
type:way highway
highway=residential or (building and -name)
type:node nodes:>2
name~"^Main" inview
preset:"Bench" or [amenity=bench]
```

- **Tag terms**: `key=value` (exact, with `*` wildcards), `key!=value`,
  `key~regex` / `key!~regex` (search, case-insensitive, DOTALL), `key`,
  `key=*` (any non-empty value), `key=` (empty or missing), `key:contains`,
  `key?` (truthy) and `key<value` / `key>value` / `key<=value` / `key>=value`.
- **Selectors**: `type:node,way,relation` (also `|` lists) and `type:closed`;
  `id:`, `version:` and `changeset:` ranges; `nodes:`, `ways:`, `relation:`,
  `members:` and `tags:` counts, each as `N`, `1-5`, `3-`, `-3`, `>N`, `>=N`,
  `<N` or `<=N`; `user:`, `uid:` and `role:`; the state words `selected`,
  `modified`, `new`, `untagged`, `closed`, `incomplete` and `all`; and the area
  selectors `inview` (the current map rectangle), `indownloadedarea` and
  `allindownloadedarea`.
- **Presets**: `preset:"Name"` (or `preset:Name` when it has no spaces) resolves
  the name case-insensitively against the embedded JOSM catalogue - an exact
  name first, else a unique partial name - and matches primitives with the
  preset's tag template, type restriction and `match_expression`. An unknown or
  ambiguous name is a parse error that lists the candidates.
- **MapCSS**: `mapcss:"selector"` takes a full MapCSS selector and a trailing
  `[selector]` clause is shorthand for the same; a bare condition list
  (`[amenity=bench]`, `[.class]`, `[:closed]`) is applied to any primitive.
  The mappaint selector engine evaluates it, so base selectors, attribute
  conditions, classes, pseudo-classes and combinations behave as in a style;
  zoom ranges are ignored in a search (`zoom` is `None`, like the validator).
  A malformed selector is a parse error, never a term that silently matches
  nothing.
- **Booleans**: `and`, `or`, `xor`, `|`, `^`, `&`, `-`, `!`, `not` and
  parentheses. Like JOSM's `SearchCompiler`, the binary operators share one
  precedence level and associate to the right, so `a or b c` is
  `a or (b and c)`; implicit whitespace is `and`. Parentheses make the intent
  explicit.
- **Results**: the panel lists every match as type, id and name, with a count
  per type. The actions replace, add or remove the selection, zoom the map to
  the matches, copy the ids (`node/1` lines) and export a tab-separated
  `type id name` table through the file selector.
- **Live feedback**: the expression is evaluated on every keystroke. A parse
  error is painted on the offending character in the input and printed
  inline with its character position; an empty expression clears the results.
  Each executed expression (Enter, an action button or the `search` script
  command) enters a de-duplicated ten-entry history shown as chips under the
  input.

The module's test table has more than fifty expressions and their expected
matches over a fixture with named nodes, open and closed ways and relations,
plus separate tests for selection context, modified flags, roles, ranges and
error positions.

## Core integration

The OSM model, the OSM XML reader/writer and the undoable edit commands live in
`rosm-core` (`../rosm-core`, a path dependency). The GUI has no second model:

- `osm.rs` re-exports the core model and adds only the GUI-level `PrimitiveRef`
  (selection) and read-only helpers.
- `RosmApp` owns a `rosm_core::Editor`. Every edit (draw, move, tag, delete) is
  an `Editor` command; undo/redo restores exact snapshots from the core.
- Opening and saving go through `rosm_core::formats` (`app::read_osm_file` /
  `app::write_osm_file`): the compression comes from the magic bytes (gzip,
  bzip2 or none) and the payload from the content (OSM XML, GPX or PBF), so a
  wrong extension never matters. Saving picks PBF for a `.pbf` name and OSM
  XML otherwise, gzip-compressing a name that ends in `.gz`. The GUI reads and
  writes the same formats as the headless tools.
- The GUI crate stays its own Cargo workspace (`[workspace]` in its
  `Cargo.toml`); the path dependency does not pull in the other Rust crates.
- `Editor` carries a monotonic revision bumped by every edit, undo and redo.
  Views cache derived geometry against it instead of re-reading the document.
- `Editor::parents_of` / `members_of` answer relation membership from a
  parent-relation index (`rosm-core/src/relation_index.rs`) built once per
  revision and invalidated by that same counter. The tags inspector and the
  Relations dock panel ask it per row; no lookup scans the relation set.

## OSM services

The OSM API client lives in `rosm_core::api`, not in the GUI: the GUI only owns
the dialog state (`src/services.rs`) and calls it. The client is configured from
the environment - `ROSM_OSM_API_URL`, `ROSM_OSM_TOKEN` or `ROSM_OSM_TOKEN_FILE`
- and keeps the network behind a `Transport` trait so request building, the
osmChange diff, diffResult/conflict parsing and note parsing are tested without
a server. The Settings window runs the OAuth2 authorization-code flow: it
builds the authorize URL (`response_type=code`, client id, redirect URI, scope,
a random state), opens it in the browser, captures the code with a one-shot
listener on the redirect URI (or takes a pasted one), trades it for an access
token (`grant_type=authorization_code`) and refreshes it later from the saved
refresh token (`grant_type=refresh_token`). The OAuth settings, tokens and the
GUI state are persisted in `$ROSM_CONFIG_FILE` or `~/.config/rosm/config.toml`,
written with owner-only permissions; the reader also accepts the old
`rosm-settings` key/value file and migrates it. The token exchange is tested
against a mock HTTP server as well as canned transports.

- **Download** (`GET /map?bbox=`) merges the result through
  `Editor::merge_download`, one undoable command. Local primitives with unsaved
  edits are kept, not overwritten.
- **Upload** creates a changeset from the dialog's tags, sends the osmChange of
  creates/modifies/deletes (`POST /changeset/{id}/upload`) and closes it on
  success; alternatively it sends the diff into an existing open changeset
  (picked from the changeset manager or typed by id), which stays open and whose
  id is stamped on every primitive by `build_osm_change_in`. The diffResult is
  applied by `Editor::apply_upload`: placeholder ids
  are remapped (with way/relation references), versions updated, modified flags
  cleared and deleted primitives purged. The dialog can restrict the diff to
  the selection: `upload_subset` copies the selected primitives and everything
  they reference (way nodes, relation members recursively) into a small data
  set, so the same osmChange writer sends only those changes.
- **Changeset manager** (`services::ChangesetManager`): search by user, uid,
  open/closed state, created date range and view bbox (or "Mine"), sorted newest
  first and paged; each result shows id, state, user, created/closed, size,
  bounds and comment. A loaded changeset shows its tags, bounds, discussion and
  its objects grouped by type with tags; clicking an object that is in the
  edited data selects and zooms to it. It can comment (`POST
  /changeset/{id}/comment`), edit tags (`PUT /changeset/{id}`), close (after a
  confirmation with the size, `PUT /changeset/{id}/close`), open on osm.org,
  merge the contents into the data or download them as a new layer.
- **Close changeset** is its own window as well as a manager button: it loads a
  changeset by id or searches a user's open changesets, shows the tags and
  change count and calls `PUT /changeset/{id}/close`.
- A **409** keeps the changeset open and carries the server's per-primitive
  errors; the merge window fetches each server primitive (`/node/1`,
  `/way/1/full`) and holds three versions per conflict (`merge.rs`): mine, the
  server's and the merged result. The merged default follows JOSM's rules: my
  changed tags win, server-only tags are taken over, way nodes and relation
  members merge as sequences, and a server deletion is a delete-vs-modify
  conflict. Keep mine is an undoable command that adopts the server version;
  keep theirs replaces the primitive with the server copy; use merged (and any
  per-tag/per-geometry/per-member override) resolves as one merged command
  (`Editor::resolve_primitive`) at the server version. Each applied decision
  marks the entry resolved and is undone back to unresolved by the undo hook.
  The upload is blocked while conflicts remain, then retries in the same
  changeset; a second 409 rebuilds the window from the fresh state.
- A missing token is a message inside the dialog; the client returns
  `ApiError::MissingToken` instead of panicking.

## Remote control

The endpoint lives in `src/remote_control.rs` and stays separate from the UI:
the listener thread parses and validates a request, then hands one of three
things to the app through a channel - a command for the map, a permission
question for the modal, or an HTTP error. The request/query parser, the
bounding-box validator and the `PermissionStore` are plain data and are unit
tested without a socket; one integration test binds an ephemeral port and calls
`/version` plus a denied `/load_and_zoom`.

Permissions are per feature (`load`, `import`, `imagery`, `selection`,
`viewport`, `create-objects`, `protocol`). "Always" is written to `[remote]
allow` and read back at startup; "Allow once" and "Deny" apply to the one
request only. A request waiting for the dialog holds its connection open for at
most two minutes and gets HTTP 403 otherwise.

Security rules are deliberate: loopback-only bind, off by default, bounded
request/query sizes, validated coordinates and object ids, at most 500 objects,
a 0.25-square-degree cap on remote downloads, `http(s)`-only imports with a
64 MiB response cap, and no command that opens a local file or exports data.
Unknown commands answer 400 with the supported list before any permission
dialog is shown.

## Agent API

`rosm-core/src/agent/` is the programmatic front door, separate from remote
control. One `AgentSession` owns the editor, selection, view, layer metadata
and the file-path policy, and every method is a plain serde request/reply;
`agent/http.rs` serves it on 127.0.0.1 with a bearer token, a 1 MiB body cap
and long-polling `events`, and `agent/mcp.rs` serves the same methods as MCP
tools over stdio (protocol 2025-06-18) with `rosm://state`, `rosm://selection`,
`rosm://layers` and `rosm://events` resources.

Edits are the ABI v2.4 op list, converted to `MapModeOp` and applied with
`Editor::apply_map_mode_ops`: one undoable command, the plugin limits, and a
refusal that rolls the batch back. The session adds the rules the editor does
not have - opened-file tracking, `--allow-write-dir`, `..` rejection, view
math, event stamps - and the transports add only framing and auth. The GUI
binary starts either transport headlessly (`--mcp`, `--agent-http`), with the
offscreen screenshot renderer installed for the `screenshot` command.

## Rendering and large data sets

The map used to project and draw every node and every way on every frame, so a
country extract (Liechtenstein: 357k nodes, 42k ways) cost seconds per frame.
`spatial.rs` now owns the render-side cache:

- **Projected geometry.** `MapCache` projects each live node once (Mercator x/y)
  and stores each live way's polyline of projected points with its bounding
  box. Panning and zooming only change the view transform, so they do not
  invalidate it; an edit, undo or redo does, through the editor revision.
- **Uniform grids.** Nodes are bucketed in a fine grid and ways in a coarser
  one (a way is inserted in every cell its bounds touch, de-duplicated per
  query). Viewport and click queries only visit the cells they overlap.
- **Viewport culling.** `MapView::paint` asks the way grid for the ways in the
  visible rectangle and skips ways whose whole screen bounding box is under a
  pixel. Hit-testing a node or a way queries the grid around the pointer
  instead of scanning the document. The lasso tests only the primitives in the
  polygon's bounding box, and the nearest-segment search (join node to way,
  accuracy snapping) grows a box around the point through the way grid until
  the best segment is closer than the box or the whole document is covered.
- **Node level of detail.** At most `NODE_DRAW_CAP` (10k) node markers are
  drawn; above that (JOSM hides nodes at low zoom too) only the selection and
  the node under the pointer are drawn. The cell count is an upper bound, so a
  dense viewport is rejected before projecting every node. From z17 on the
  square markers stop growing at 5×5 logical points (7×7 for a node used by
  more than one way): untagged nodes are unfilled yellow outlines, tagged
  nodes without an icon are cyan fills, selected nodes are red fills, and POI
  icons stay fixed at 16×16. The `node:connection` pseudo-class is fed from
  the existing sorted node-to-ways index, so multi-way membership costs one
  lookup per node. At z16 the markers remain 2×2 dots, and below z16 nodes are
  hidden.
- **Batched shapes.** Ways go to egui as one `Shape::line` each, in id order;
  consecutive way points closer than a pixel are merged only below z16, where
  node markers are hidden. From z16 up every way vertex stays a real point and
  Douglas-Peucker simplification is disabled, so the circular footway in
  `footways.osm` keeps all 20 of its vertices at z19 even at the slow-frame
  adaptive level; the vertex budget still bounds the frame at every zoom.
  Thick strokes of a recorded paint are pre-expanded into the equivalent
  `egui::Mesh` (see [`src/waymesh.rs`](src/waymesh.rs)): miter joins, both
  sides and the one-pixel anti-aliasing feather of egui's own tessellation.
  The mesh is byte-identical to what egui would tessellate, so a replay only
  copies vertices, and thin or dashed strokes keep the line shape.

`--bench-frames N` renders N frames headlessly (same `RosmApp::show` code as
the window) after a warm-up and prints average UI, tessellation and GPU times
plus the paint statistics. On `l.osm` at 1280x800 in the debug build: 2867 ms
per frame before (42k way polylines and 357k node circles), 176 ms after (6k
way polylines, no node circles at country zoom, node LOD on). Parsing the XML
got faster too (2.2 s to 1.8 s) by borrowing attribute names and values from the
input instead of allocating a `String` per attribute.

### Per-frame vertex budget

egui aggregates every shape of a frame into one vertex buffer, so a frame that
draws a whole large download at once can exceed wgpu's 256 MiB buffer limit
(the owner crash: a 273 MB `egui_vertex_buffer`). `src/budget.rs` makes the
bound a design property rather than luck:

- **Budget from the real stride.** `egui::epaint::Vertex` is 20 bytes
  (position, uv, colour), so the 256 MiB buffer holds 13.4 M vertices. The map
  is allowed `FRAME_VERTEX_BUDGET` = 8 M vertices (160 MB), leaving ~96 MiB for
  the rest of the frame (docks, text, menus) and the index buffer.
- **Conservative cost model.** Each shape the map emits is charged an
  over-estimate: 4 vertices per polyline point plus caps, 6 per circle segment
  (8/16/32/64/128 segments by radius), 4 per non-space glyph, one quad for a
  baked icon and the exact vertex count of every mesh (area fills are built as
  a mesh first). The estimates are unit-tested against a real egui
  tessellation.
- **Fixed degradation order.** After gathering the frame, a `Plan` picks the
  mildest stage whose estimate fits:

  | Stage | What it drops |
  | --- | --- |
  | `full` | nothing |
  | `half` | Douglas-Peucker way simplification at 2 px |
  | `quarter` | simplification at 4 px |
  | `major` | the above + minor ways/areas |
  | `capped` | the above + per-pool caps (26% areas, 56% ways, 10% nodes, 8% labels) |
  | `areas-off` / `nodes-off` | whole categories |
  | `nothing` | everything |

  Labels have their own pool and are not the first thing sacrificed: every
  stage that still draws a primitive keeps its text, and the capped stage
  reserves 8% of the budget for labels. Node text is also kept when the node
  LOD hides the dots: only named nodes are styled (ranked, capped at 2,500),
  so a city-wide view keeps its POI names without paying for 20,000 dots.

  A way is minor when it is a thin, unfilled, short line; an area when it is
  small and unfilled. At the capped stage a category whose share cannot hold
  one average primitive is dropped whole.
- **Hard stop.** `Charge` checks every shape against its pool and the shared
  frame budget before it reaches egui, so an optimistic estimate can only drop
  shapes, never overflow the buffer. At `full` detail, where the whole scene
  was planned to fit, a pool is a planning target rather than a hard cap: a
  shape whose estimate was a few vertices short may borrow from the shared
  frame budget, which stays the hard stop. Degraded plans keep their pools
  hard so the degradation order holds. Selection and hover overlays charge the
  frame budget directly and survive an empty scene.
- **Shared across layers.** All visible data layers of a frame draw from one
  `FrameBudget`; later layers get what earlier ones left.
- **Observable.** `PaintStats` carries the per-layer shape/vertex breakdown,
  the scene estimate, the plan, the dropped counts and the chosen stage;
  `--bench-vertices [--zooms ...] [--vertex-budget N] [--synthetic NxM]` prints
  them per zoom level.

### Pan shape cache

A pan used to repeat the whole gather/project/style/emit pass for the same
primitives, shifted by a few pixels. `MapView` now records the shapes of a
full-detail paint as groups (one per painted area, way, selected way or node)
together with each group's screen bounds and cost, and pre-renders a margin of
`SHAPE_CACHE_MARGIN` (25% of the viewport width and height) around the view.
While the viewport stays inside that margin, the recorded shapes are replayed
translated by the pan delta: groups outside the viewport are filtered exactly
like the gather would, a `Plan` is recomputed from the visible groups, and every
replayed shape is charged against the frame budget before it reaches egui. The
cache is keyed by viewport size and position, zoom, projection, data revision,
style fingerprint, selection, filters, toggles and remaining budget; a pan past
the margin, a zoom or resize, an edit, a style change or a selection change
rebuilds it. The recording is only kept when the expanded scene planned at
`full` with nothing dropped, so a frame that would degrade today still takes
today's path. The hovered-node highlight follows the pointer and is drawn live
on top of the replay. Recorded thick way strokes are cached as meshes; a replay
translates their vertices in one pass and appends consecutive meshes into one
shape, so the tessellator's per-shape bookkeeping is paid once per run instead
of once per way. `ROSM_NO_PAN_CACHE=1` disables the cache for a
before/after measurement; `--bench-pan` pans 100 px per frame at two zoom
levels and prints the average frame, cache builds and hits.

### Status bar

The bottom bar follows JOSM's `MapStatus` (`gui/MapStatus.java`): compact
icon boxes for the latitude and longitude under the pointer, the compass
heading, the turn angle and the length of the segment being drawn, then the
object under the pointer (or the selection) and a single-line help text. The
fields come from the live canvas state - the cursor position, the draft way
and the hit test - and show `–` when there is no data. The help text takes
the remaining width, truncates with an ellipsis and keeps the full string as
its tooltip, so a long German, Russian, Hebrew, Arabic or CJK message can
never wrap the bar into a second row; the row goes through `ui/rtl.rs` and
mirrors as a whole in RTL while each number stays an LTR island. The icons
are JOSM's `resources/images/statusline` artwork (GPL-2.0+). The old
"LOD major only" text is gone: the adaptive level is a frame-HUD detail (the
HUD is off by default), not a status field, and the adaptive ladder only
simplifies way geometry with a 2 px or 4 px tolerance - labels, node symbols
and every way stay drawn at every level. The geometry simplification itself
(2 px / 4 px Douglas-Peucker) is a below-z16 optimization only: at z16 and
above, where node markers and way points are visible, way geometry is drawn
unsimplified and the vertex budget remains the hard cap.

## Map paint styles (MapCSS)

The canvas colours now come from a MapCSS style rather than fixed constants.
`src/mappaint.rs` is the rendering half of the MapCSS port; the validator tag
checker in `src/mapcss/` keeps its own cascade but both share the selector,
tag-condition and expression parser (`mapcss::parse_selector`,
`mapcss::expr`).

- **Stylesheet and catalog.** The embedded JOSM default style
  (`resources/styles/standard/elemstyles.mapcss`) is parsed once behind a
  `OnceLock`; a small embedded *Minimal* style gives the chooser a second
  entry. `--style NAME|FILE` and View → Map style… load a `.mapcss` file, with
  `@import` expanded relative to it; discovered files live in
  `ROSM_STYLES_DIR` or `$XDG_CONFIG_HOME/rosm/styles`. The enabled styles form
  a bottom-first stack with per-style checkboxes and ordering; every enabled
  stylesheet paints in turn, and the whole stack plus its order is written to
  `[map.styles]` and restored on start. View → Map style settings… shows the
  topmost style's
  `setting::*` declarations with their label, current value and default;
  overrides are stored per style id (`style_setting.<style>.<name>=true`) and
  feed the `setting()` selector through the effective value map.
- **Selectors and cascade.** Base selectors, tag conditions, classes, common
  pseudo-classes and expressions are evaluated directly against the primitive's
  `Tags` (no `DataSet` copy per frame). Mappaint adds zoom ranges (`|z17-`),
  `setting(...)`, `is_prop_set(...)`, `prop(key, layer)` and the JOSM rule that
  the second `prop` argument is a cascade layer, not a fallback value.
  Declarations apply in source order, so `set` classes, additive widths
  (`width: +4`) and `is_prop_set` see earlier rules. Rules are indexed by the
  literal tag key of their first tag condition, so a frame tests a handful of
  candidates instead of all ~3000 rules per primitive. Child/parent selectors
  (`way > node`, `relation[...] >[role="device"] node`, `node < way`) are
  evaluated against a small `Links` summary built from the projected cache:
  the ways using a node, the relations containing a primitive, and a way's or
  relation's members, each with its role and index. Chains are left
  associative, so `relation > way > node` walks the node's parent way and then
  that way's relation parent; the neighbour summaries carry their own parents
  and children when the stylesheet needs another level (up to four). The
  validator's selector evaluator accepts the same chains.
- **Paint model.** `Style` carries line colour/width/dashes, casing, fill and
  opacity, partial-fill extent/threshold, repeat-image path/alignment/phase,
  node symbol shape/size/colours, icon path and label properties (text, font
  size, colour, halo, offset, line position). The canvas draws multipolygon
  relation fills and way fills first, then way lines sorted by
  `z-index`/`major-z-index`, then `repeat-image` tiles, then labels, then nodes
  (symbol, icon, label). Square node symbols at z17+ use the JOSM default
  sizes in logical points: 5×5 unfilled yellow outline, 5×5 cyan fill for
  tagged nodes without a POI icon, 5×5 red fill when selected, and 7×7 when
  the node is a connection (`node:connection`, more than one containing way);
  combined states keep the 7×7 connection size and selected overrides the fill
  red while a POI keeps its 16×16 icon. The px values are logical points, so
  egui's `pixels_per_point` scales them on HiDPI displays just like JOSM's
  DPI-adjusted node squares, while the 9 pt chrome scale rules stay on the
  shell. Selection and hover highlights stay on top and keep their fixed
  accent colours. View → Style → Area fill opacity (default 0.6,
  saved as `[map] area_fill_opacity`) multiplies the alpha of polygon fills and
  repeat-image patterns only: casings, outlines, labels, nodes and
  selection/draft overlays keep full strength, so imagery shows through areas.
- **Areas.** `src/area.rs` turns closed rings into a triangle mesh with the
  even-odd rule (or non-zero for SVG), so multipolygon inner rings punch holes
  in the outer fill. Bands between consecutive scanlines share their seam
  exactly (a span overlapped by several spans on the other side is split
  between them), so a hole opening or closing cannot leave a horizontal slit
  or a doubly-blended seam across the fill. Relation rings are assembled end
  to end from the member ways by node id; member way fills are suppressed for
  painted multipolygons so a tagged outer way cannot cover the hole. A
  relation style wins, with unset fill/line/casing properties taken from the
  largest outer member way. When `fill-extent` is set and the edge band stays
  under `fill-extent-threshold`, only quads along the material side of each
  edge are filled, giving the JOSM partial-fill look.
- **SVG icons.** `src/svg.rs` parses the bundled icons itself instead of pulling
  in a full SVG engine: XML elements become a small tree, inherited paint,
  `transform` lists, `path` data (lines, curves, quadratic curves and arcs),
  `rect`/`circle`/`ellipse`/`polygon`/`polyline`/`line`, and the first stop of
  a gradient as a solid fallback. The tree resolves `<use>` references (also
  chained), renders `<text>`/`<tspan>` through egui's font, applies `clipPath`
  to fills (scanline span intersection) and to strokes (inside runs), and
  approximates `feGaussianBlur` shadows with a nine-tap offset kernel. Each
  icon is flattened into the 32 unit canvas, filled through `area.rs`, stroked
  as polylines and cached; `repeat-image` tiles it along a way at its declared
  size. Like an SVG renderer, the parse clips everything to the root viewport
  (the viewBox mapped into the canvas with `preserveAspectRatio` centring):
  mesh triangles are cut at the edge, stroke runs are clipped, and text
  anchored outside is dropped. Several bundled JOSM icons carry stray
  Inkscape shapes or background rects outside their viewBox, and without this
  clip they paint giant artefacts far from the node that uses them. Missing
  or unparseable icons fall back to the category marker. Masks,
  embedded images, pattern fills and markers stay out of scope (see
  FEATURES.md); none of the bundled icons needs them visibly.
- **Baked icon textures.** An icon instance in the map is not its vector
  geometry: `svg::rasterize` tessellates the icon once through egui, rasterises
  the triangles at the on-screen texel size (2x supersampled, HiDPI aware) and
  `MapView` caches the result as one egui texture per icon and size. Drawing an
  instance is then a single textured quad (4 vertices) instead of hundreds or
  thousands. This is what keeps dense real-data views - hundreds of trees,
  lamps and shops - inside the frame budget, and it is why thin icons such as
  the 7x16 street lamp render as JOSM's bitmap does instead of as a long
  vector stroke. Icons with text runs are not baked and keep the vector path,
  because their text needs the font atlas.
- **Cache.** `MapStyle::style_for` caches an `Rc<Style>` per primitive for one
  editor revision and one integer zoom bucket, so panning does not re-run the
  cascade. An edit or a zoom-level change clears it; the link summaries are
  derived from the same revision-bound projected cache.
- **Reduced depth.** SVG masks, embedded images, pattern fills and markers are
  not rendered (one bundled icon uses a mask, and patterns/markers only appear
  in `defs` without visible references), and link chains are capped at four
  levels to keep the neighbour summaries bounded. The validator path evaluates
  the full validator stylesheets.

## Theme

The default follows the desktop (`ThemePreference::System` and egui's
`system_theme`). `ui/theme.rs` installs two complete egui styles up front, so
Preferences → Display can pin Light or Dark without rebuilding anything; the
main window chrome has no theme button.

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
| dock header  | `#343C49` | dock section title background          |
| text         | `#E4E8F0` | primary text                           |

Shared tuning: 6 px corner radius on widgets, 10 px on windows, 8 px on menus;
8×6 widget spacing; 8×3 button padding; 14 px indent; body text 9 pt by
default, buttons 13.5/14.5 of the body, headings 19/14.5, small text 11.5/14.5;
short 0.12 s animations. Those numbers are the design baseline at 14.5 pt:
`theme::ui_scale(body_size) = body_size / 14.5` multiplies every one of them,
plus the fixed chrome metrics elsewhere in the shell, so the whole UI is one
scale at any font size.

The map canvas keeps its own dark cartography colours (`#181C24` background,
blue ways, amber nodes, orange selection, green draw draft) in both themes,
like most mapping tools that keep a neutral map under a light chrome. The light
theme is a full alternative for the surrounding shell, not a separate map
style.

## Languages

English is the source language: UI code calls `tr.t("Preferences")` and the
returned `&str` is the catalog entry for the current `Language`, or the msgid
itself when the catalog has no entry. `Language` is a small `Copy` handle over
static, `OnceLock`-parsed catalogs, so it can be captured by egui closures
while `RosmApp` is mutably borrowed, and a partial catalog is always safe to
ship.

- `lang/en.lang` is the identity list and the canonical msgid inventory; the
  generator uses it to decide which JOSM translations are relevant.
- `lang/<code>.lang` is UTF-8 text, `msgid<TAB>msgstr`, with `\\`, `\t`, `\n`
  and `\r` escapes. A line without a TAB is a comment; a msgid may itself
  start with `#` (a help page's Markdown heading). The first duplicate wins.
- `PreferencesState.language` stores the setting (`system`, `en`, `de`, ...);
  `Shell.language` holds the resolved catalog and is refreshed by
  `RosmApp::set_language`. Because translation happens while drawing, a change
  is visible on the next frame and needs no restart.
- `Language::system_locale` reads `LC_ALL`, `LC_MESSAGES`, `LANG` and
  `LANGUAGE`, maps `de_DE.UTF-8`/`pt-BR` style tags to a shipped code and falls
  back to English. `system` is the default for a fresh config.
- Coverage shown in the picker is `translated msgids / English msgids`; the
  `report` command writes the same figure to `lang/COVERAGE.md`, and a test
  keeps the two in sync.
- Enum labels (`DownloadTab`, `UploadStrategy`, `ConflictChoice`, layer and
  media kinds) are looked up at render time like literals, so the English
  inventory carries their labels too. The in-app file selector is
  third-party (`egui-file-dialog`): the host replaces `FileDialogLabels` from
  the same catalog whenever a picker opens or the language changes. A native
  desktop chooser (`zenity`, `qarma`, `kdialog` or `yad`) is tried first when
  one is installed, with the in-app selector as the fallback (and
  `ROSM_SYSTEM_FILE_DIALOG=0` forces the fallback); the third-party dialog's
  default emoji icons are replaced with plain glyphs the bundled fonts carry,
  because several painted as empty rectangles.
- `tools/josm-translations/overrides/<code>.lang` is a curated catalog applied
  after generation. It exists for ambiguous JOSM msgids (German `Open` as a
  verb rather than `Offen`); regeneration never drops those corrections.

### Direction

- Direction is a property of the language (`Language::direction`): Hebrew and
  Arabic are right to left, every other catalog is left to right.
  `DirectionPreference` (`auto`, `ltr`, `rtl`, persisted as `text_direction`)
  can force one direction for testing; `Shell::direction` resolves it and
  `src/bidi.rs` exposes it to the text and layout helpers.
- RTL mirrors the layout, not the geography: the tool strip moves to the right
  edge and the dock to the left, the menu bar starts at the right (its
  background still spans the window), and horizontal rows go through
  `ui/rtl.rs` (`horizontal`, `horizontal_wrapped`, `horizontal_top`,
  `top_down`). In LTR mode those are exactly egui's own functions, which is
  what keeps the English goldens unchanged. In RTL a row reserves egui's own
  one-line height, so the dock's sections and a Preferences tab body are not
  pushed below the panel. The map canvas keeps its projection, pan/zoom and
  keyboard bindings; only panels and widget order mirror. Status-bar segments
  are added in their logical order and therefore mirror as a whole, while each
  segment's own text is bidi-ordered.
- Right alignment in a vertical container is applied to the Preferences
  Display tab (`ui::rtl::top_down`); elsewhere labels follow their row, which
  mirrors through `horizontal`.
- `egui::Grid` keeps its left-to-right row mechanics in egui 0.38. The Server
  tab's OAuth2, proxy and basic-auth grids mirror their label/field cells
  through `rtl::field`, and the tag inspector's custom table mirrors its
  key/value columns. Still left to right: the preset list, the Shortcuts table,
  the Validator management/checker tables, the user list, the history tag
  table, the relation member table and the Advanced config grid. The Shortcuts
  table is the documented example (`docs/rtl-grid-limitation-ar.png`).

- Text: epaint 0.38 shapes with HarfBuzz (`harfrust`), so Arabic joining forms
  and lam-alef ligatures are correct, but it has no Unicode bidi algorithm and
  segments by font rather than by script. `src/bidi.rs` runs a UAX #9 subset
  (paragraph level, weak and neutral resolution, implicit levels, L2 run
  reordering, L4 mirroring) at the string boundary. It hands Hebrew/Arabic
  letter runs back in logical order because the shaper reverses them itself,
  while numbers, `{n}` placeholders, file paths and Latin runs stay LTR islands
  inside an RTL line. The ordered string is cached, one entry per distinct
  string.
- Fonts: Noto Sans Hebrew, Noto Sans Arabic (variable fonts) and Noto Sans CJK
  SC (a pan-CJK OpenType face covering Simplified and Traditional Chinese,
  Japanese kana/kanji and Hangul) are SIL OFL (`fonts/OFL.txt`) and are
  appended as fallbacks to the proportional and monospace families. Without
  them every Hebrew, Arabic or CJK label is a tofu box; the glyph test scans
  all shipped catalogs and sample CJK place names with the same fonts
  installed.
- CJK line breaking: `src/ui/cjk.rs` decides break opportunities between
  characters with a UAX #14 subset plus kinsoku (no line start before
  `、。，．：；？！）」』】` or small kana, no line end after `（「『【`), keeping
  Latin words and numbers whole while allowing breaks between CJK and
  Latin/digits. `Language::t`/`tf` insert the opportunities as U+200B ZERO
  WIDTH SPACE (invisible to epaint) so every label, menu and tooltip wraps
  without spaces; map labels use the same rules when a long CJK name is
  wrapped over several lines.

`tools/josm-translations` has three subcommands. `import` reads JOSM's paired
binary `.lang` files (Big-endian `u16` length + UTF-8, `0` missing, `0xFFFE`
identical, `0xFFFF` end of the single-string block), keeps only exact msgid
matches with a non-empty value that differs from English, and adds them to a
catalog without overwriting a hand translation. `report` compares every
catalog with `en.lang` and writes `lang/COVERAGE.md` (msgids, translated,
percent, missing, stale, and the JOSM catalog); `--emit-missing de` prints one
language's missing msgids. `merge` folds a hand-written batch into a catalog.
JOSM's `nodist/trans` directory only contains plugin descriptions; the core
catalog is under `resources/data`.

## Durability: autosave, crash recovery and sessions

An editor left running must not lose work. Three layers cover that, all in
`src/autosave.rs`:

- **Autosave**: when a data layer is dirty, a snapshot of every modified layer
  is queued every five minutes (Preferences → Backup, 1–120 minutes) and on a
  graceful exit. The UI thread only clones the changed layers and hands them to
  a `rosm-autosave` worker thread; serialization and disk I/O happen there. A
  layer whose editor revision was already snapshotted is skipped, so an open
  editor does not rewrite the same file every interval. The files land in
  `$XDG_DATA_HOME/rosm/autosave` (`~/.local/share/rosm/autosave`, override
  with `ROSM_AUTOSAVE_DIR`) as `layer-NN.osm` plus `manifest.txt`:
  `file`, `time`, `name`, `source`, `active`. Writes are atomic (temp file then
  rename) and a snapshot's manifest removes layer files of layers that no
  longer exist.
- **Crash recovery**: at startup `rosm-gui` reads the manifest and offers the
  entries whose file still exists and whose source was not written after the
  snapshot (`is_superseded`). The dialog lists the layer name, age and source
  with a checkbox per row; Recover selected loads them as normal dirty data
  layers, Discard all deletes them, Later leaves them for the next start. A
  successful save, an explicit discard in the close dialog, or discarding the
  recovery rows deletes the manifest and files. Cleanup bumps a generation
  counter, so an older queued background write cannot resurrect deleted files.
- **Session restore**: on exit the open data layer sources, active layer,
  viewport, theme, GPX/imagery layers are written to
  `~/.config/rosm/session.rosmsession` (the existing `rosm-session 1` format,
  now with `layer`/`active` lines; `ROSM_SESSION_FILE` overrides the path).
  The next start without a file argument applies the policy: Always restores,
  Ask shows the session prompt (Restore / Not now), Never ignores the file. A
  start with a file argument skips the prompt, because that file is already
  open; crash recovery still applies. The manual File → Session… dialog keeps
  using the same format for one-off saves.

Preferences → Backup has the on/off switch, interval, autosave directory,
session file, a Save now button and the restore-policy radio buttons; every
change persists in the `[backup]` config table. Tests for the manifest
round-trip, stale/superseded detection, recovery selection, the restore policy,
layer skipping and cleanup live next to the module; the recovery,
session-restore and Backup-tab screenshots are headless renders.

## Interaction conventions

- **Pan**: drag empty canvas, or right-drag anywhere.
- **Imagery alignment**: Ctrl+drag moves the topmost visible imagery layer under
  the data without panning the map or running the active tool; the Layers
  section shows the metre offset, arrow nudges (Shift = 10 m) and Reset.
- **Zoom**: mouse wheel, anchored at the cursor; or the `+` / `-` buttons in the
  floating control stack at the top-right of the canvas.
- **Fit**: `F`, the `F` button, the View menu, the Layers section's Fit to data
  button, or a double-click on the canvas in Select mode.
- **Select**: click a node or way on the canvas, or a row in the data browser.
  Nodes win over ways within their hit radius; hidden layers and deleted
  primitives are not pickable. Shift-click adds or removes. Esc clears.
- **Move tool**: drag a node to move it, selecting it first when it was not
  selected; the rest of the selection follows like a select-tool drag.
- **Select all / invert / unselect**: `Ctrl+A` selects every live primitive,
  `Ctrl+Shift+A` inverts the selection, Edit → Unselect all (or Esc) clears it.
- **Search**: `Ctrl+F` (or Edit → Search…) opens the JOSM-syntax search dialog.
  Terms: `type:node|way|relation`, `key=value`, `key~text` (contains), `key`,
  `-key`, `id:N`, `selected`, `modified`, `untagged`, `user:name`, `uid:N`,
  `role:outer`; combine with spaces (and), `or`, `-` and parentheses. Enter or
  the buttons select the results (or add them to the selection); clicking one
  result selects it.
- **Place search**: View → Go to place… searches Nominatim and centres the map
  on a clicked result. The JSON array is parsed without a JSON dependency and
  the endpoint can be overridden with `ROSM_NOMINATIM_URL`.
- **Help**: `F1` or Help → Help opens the offline help browser. The topics
  are bundled Markdown parsed into headings, bullets, numbered steps,
  paragraphs and inline emphasis/code (`src/help.rs`); the window adds a topic
  list and a case-insensitive title/body search. Nothing is fetched from the
  network, so there is no web engine or HTML renderer.
- **Browser hand-off**: View → Advanced info (web) and History (web) build
  osm.org URLs for the saved selection (max ten) plus the selected note, or the
  current map location for the info action, and launch `xdg-open`/`open`/
  `cmd start` (`src/links.rs`). URL building is pure and unit-tested; the
  launch is detached so a missing browser only sets the status line.
- **Grid**: View → Grid switches between the latitude/longitude overlay and
  the projected engineering grid. The latter works in the viewport's
  projection: metre spacings become projected units at the grid origin, the
  lines are generated for the rotated frame (`src/grid.rs`), thinned by powers
  of ten until they are at least 12 px apart, and clipped by the canvas. The
  rotation comes from the Display preferences or from Align grid rotation to
  selection, which uses the first-to-last direction of a selected way or two
  selected nodes and normalises it into [0, 90) like JOSM.
- **Photos**: File → Photos/audio… decodes JPEG thumbnails for the list and the
  map. Clicking a photo marker or Show opens the viewer with the full image,
  time, position and Previous/Next. Audio entries keep their marker, time and
  WAV duration and play through `paplay`/`aplay`; the audio window also seeks,
  shifts the sync offset and draws a play head that follows the GPX track.
- **Lasso**: pick the Lasso tool and drag a polygon around the primitives.
  Nodes inside the polygon and ways whose nodes are all inside are selected;
  Shift adds the result to the current selection.
- **Move node**: press on a selected node and drag. The node, its ways and the
  node dot follow the pointer as a preview; releasing commits exactly one
  `Move node` command (a drag under 2 px does nothing). Every other selected
  node moves with it by the same delta, still as one command.
- **Exact coordinates**: Edit → Move selection to coordinates opens a small
  dialog; the first selected node goes exactly to the entered latitude and
  longitude and the other selected nodes keep their offset.
- **Draw way**: click empty canvas to create a node, click an existing node to
  snap to it (white ring), Enter or double-click finishes, and Esc ends the
  draft by keeping the way with the nodes already placed (a lone node stays a
  node). The finished way is selected so the inspector can tag it, matching
  JOSM's one-command-per-click model. Clicking a way segment inserts a node there and
  continues from it; clicking the first node closes the way. With a way
  selected the draft extends it: clicks append to the end (or the start when
  the way's first node is clicked), and Enter commits the extension as one
  command. `Shift+C` closes a single selected open way directly.
- **Draw node**: click the map to add a standalone node, selected afterwards.
- **Insert node**: with the Insert tool, click a way segment to add a node
  between its two nodes (one undoable command; closed ways stay closed).
- **Split**: with the Split tool, click a node in the middle of an open way or
  click a segment (a node is inserted first); both chunks are selected. A
  selected way wins when several ways use the node, closed ways are refused
  like JOSM's SplitMode.
- **Extrude segment** (`X`): pick the Extrude tool; the segment under the
  cursor is highlighted before the drag. The drag offset projects two new
  nodes into the way, turning a line into a rectangle; a two-node way becomes
  a closed area. The drag is perpendicular to the segment by default, toward
  the pointer's side, and Ctrl (or Shift) frees the angle to follow the drag
  direction. One undoable `Extrude segment` command; a drag under 2 px does
  nothing but show the hint.
- **Parallel way**: pick the Parallel tool and drag a way sideways; the
  offset line is previewed and released as a new way with cloned nodes and the
  same tags, as one undoable command.
- **Accuracy**: pick the Accuracy tool and drag a way node. The node lands
  exactly under the pointer, snapped to a nearby node (ring) or onto the
  nearest segment when close enough; clicking a segment inserts a node at that
  exact position.
- **Delete**: `Del` or the Delete tool detaches the primitive from its parents:
  a deleted node leaves its ways (a way that would keep fewer than two nodes is
  deleted), a deleted way leaves its relations (an empty relation is deleted),
  and untagged nodes used only by deleted ways go too. `Ctrl+Del` (or Ctrl-click
  with the Delete tool) deletes the referrers as well; Shift-click with the
  Delete tool removes just the clicked way segment.
- **Align nodes**: `L` aligns the selected nodes (three or more) on the line
  through the two most distant ones; `Shift+L` arranges them evenly on a
  circle around their centroid. Each is one undoable command.
- **Create circle**: `Shift+O` with two nodes (their diameter), three nodes
  (their circumcircle) or one selected way: the nodes stay and new nodes fill
  the arcs evenly (the way's node list is replaced when a way is selected).
  The number of nodes grows with the radius, like JOSM.
- **Orthogonalize**: `Q` squares up the selection with JOSM's algorithm: a
  best-fit heading is computed across the selected ways, every horizontal or
  vertical node chain is averaged in the rotated frame, and the result is
  rotated back. Up to two selected nodes fix the direction (or one node is
  moved to its right-angle position); more than two nodes without ways are
  squared as one ring.
- **Transform**: `Shift+M` mirrors the selection east-west. With the Select
  tool, Shift-drag rotates the selection around its centre and Alt-drag scales
  it; the preview follows the pointer and releasing commits one command.
- **Simplify / distribute**: `Shift+Y` opens the maximum-error dialog and
  simplifies the selected ways with Douglas-Peucker, keeping tagged, shared
  and repeated nodes. `Shift+B` spreads the selected nodes evenly between the
  two furthest ones, or one way's nodes along the way.
- **Multipolygon / join areas**: `Ctrl+B` turns the selected closed ways into a
  `type=multipolygon` relation (roles by nesting, outer tags moved). `Shift+J`
  joins the selected areas into their union: shared segments cancel, the
  remaining edges are assembled into rings and nested into outer/inner members.
- **Way operations** (Edit menu): Split way `P` (at the selected nodes),
  Combine ways `C`, Close way `Shift+C`, Reverse ways `R` (with JOSM's
  directional tag corrections), Merge nodes `M`, Join node to way `J`, Move node
  onto way `N`, Unglue node `G`, Disconnect node from way `Alt+J`.
- **History**: `Alt+Shift+O` lists every command; clicking one undoes it and
  everything after it, or redoes it and everything before it. `Ctrl+H` opens
  the object history of the selected primitive: the server's versions with
  their tags and geometry, a two-version comparison, and a revert to the
  selected version as one undoable command (a deleted version deletes the
  primitive; missing references are refused).
- **Copy / paste / duplicate**: `Ctrl+C` copies the selection with its referenced
  nodes and relation members, `Ctrl+V` pastes it with fresh ids (at the map
  cursor when it is over the canvas), `Ctrl+D` duplicates without touching the
  clipboard. `Ctrl+Shift+V` pastes only the tags shared by the clipboard
  primitives onto the selection, as one undoable command.
- **Tags**: each row is a draft; Enter or losing focus commits one core command,
  `×` removes, the last row adds a new tag. An empty value removes the tag.
  While a key or value field has focus, a ranked completion list opens under
  the table: prefix matches first, then substring matches, ordered by usage
  count and capped. The sources are a bounded, lazily refreshed index of the
  active layer's keys/values (`src/tag_index.rs`, updated per primitive against
  the editor revision), the preset catalogue's keys and combo values, and the
  recently used tags. Up/Down move, Enter/Tab accept, Esc closes, and the keys
  are consumed before the text field draws so typing keeps working. With
  several primitives selected the inspector shows the union of their tags: a
  shared value is prefilled, mixed values are hinted, and every change applies
  to all selected primitives as one core command (a recent-tag chip too).
  "Recent:" chips apply a remembered tag; the recents (24) and the
  autocompletion on/off switch are saved in the config file.
- **Relations**: Edit → Relations… opens the relation list: every relation
  with its tags and member count, a filter, "New relation from selection" and
  a click to open the editor. The member table lets you tick rows, edit roles
  in place, reorder with `↑`/`↓`, remove with `×`, and append the current
  selection with a draft role. A relation preset's `<roles>` list supplies the
  expected role values as one-click chips. Every change is one undoable core
  command; `Esc` closes the editor, then the list.
- **Presets**: the Presets menu lists the full JOSM catalogue (the vendored
  `defaultpresets.xml`, 914 entries, parsed once and lazily from
  `rosm_core::preset::xml`) as nested group submenus with separators, icons and
  JOSM's separator-segment sorting, after Search preset… (`F3`), Search for
  objects by preset… and Preset preferences…. `F3` opens a flat ranked result
  list (JOSM's name/group/tag classification plus favorite boost) with *Show
  only applicable to selection* and *Search in tags*; Enter, Select or a
  double click applies the chosen preset. Clicking one applies its fixed tags
  and form values to every accepted selected primitive as one undoable
  command. The form renders combos (with JOSM display values and editable
  entries), checks, texts, multiselects (checkbox tokens joined by the
  delimiter), space/label layout elements, preset links and help links over
  the whole selection: a shared value is shown, mixed values as `<different>`,
  checks can be partial, and only edited fields are applied. `value_template`
  expressions are evaluated for a single primitive; unknown elements are
  skipped and counted, never fatal. To regenerate the catalogue, replace
  `resources/data/defaultpresets.xml` with JOSM's upstream file and rebuild.
- **Layers**: the Layers dock holds every OSM data layer plus imagery and GPX
  view layers (and the notes overlay when notes are loaded), one row each: a
  visibility checkbox, a type icon, the name and the active highlight. The row
  has no child lines; a right-click menu carries everything else (rename,
  duplicate, save to file, show/hide, zoom to the layer's bounds, Info and
  delete), with entries disabled per layer type. `layer_dock.rs` builds the row
  model and the menu's enablement, so the dock and its tests share one source
  of truth. A newly added layer joins at JOSM's default position instead of the
  top: data on top, imagery above the existing imagery (under the data), GPX
  under the lowest data row, and the bottom when no layer of its kind exists.
  Each OSM data layer has its own `Editor` (data set and undo stack):
  the active one lives in `RosmApp::editor` and the others keep theirs in
  `data_layers.rs`, swapped in on switch, so all the tools work unchanged.
  Every visible layer is painted in dock order, bottom row first, as one
  interleaved stack: an inactive data layer from its own cached geometry, the
  active one with the selection, the drag preview and the hovered node at its
  own place in the stack. Each row's ... menu carries an Opacity slider; the
  paint pass hands each layer a painter faded by it (`map::faded_painter`, which
  egui applies to every shape and text colour), so a data, GPX or notes layer
  blends with the layers below and 0% hides the painting without changing the
  layer's visibility state. Imagery uses its own opacity as the tile tint. One
  vertex budget covers the whole frame, spent in paint order, and the shared
  viewport is like JOSM's. An imagery layer's
  source is an `ImagerySource` (slippy tiles, WMS or a generic template; see
  below), filled per tile by `src/imagery.rs`, which also holds the service
  presets and the JOSM imagery XML reader: tiles are chosen at the zoom where
  one tile is about 256 px, fetched at most four per frame, decoded into
  textures and drawn at the layer's dock position with its adjustment and
  opacity, so imagery below data looks exactly as before and imagery above
  data hides it. A provider's JOSM `min_zoom`/`max_zoom` filters the menu,
  picker list and suggestions at the current tile zoom, with a hidden count
  and per-provider reasons; the picker's override can reveal them greyed.
  The offset drag mode (`Layers::imagery_adjust`) remembers the offset at the
  start, moves only its layer while the primary button drags, and either
  commits (Enter, menu toggle, tool change) or restores it (Esc); saved
  provider offsets are bookmarks in the config, keyed by the catalogue id. Each imagery layer has an alignment offset in metres
  east/north; the viewport converts it to its projected plane at paint time
  and shifts every tile rectangle, so the `(z,x,y)` texture cache stays valid
  and a pure offset change never refetches. Ctrl+drag adjusts the topmost
  visible layer, the Info window's arrow buttons nudge it and the offset is
  part of the session's `imagery-offset` lines. GPX files are parsed by
  `rosm_core::gpx` and drawn at their dock position too.
- **Photos/audio**: File → Photos/audio… imports geotagged JPEGs (EXIF GPS and
  time), WAV and other audio; markers are drawn over the map and picked before
  OSM primitives, and "Correlate with GPX" interpolates each timed entry along
  the first visible GPX track by time.
- **Download / upload**: File → Download from OSM… opens an overview map with
  the current view's bounding box (`Use current view` refills it) over OSM
  tiles fetched through the same imagery layer as the Layers dock. The box is
  moved by dragging it, resized by its corner handles and the map pans and
  zooms around it; the readout shows the box's width, height and area. A box
  over the OSM API's 0.25-square-degree limit is warned about and needs a second
  Download to confirm, and the toolbar down-arrow refuses an oversized view.
  The result is merged into the document; the viewport stays exactly as it
  was, so data outside the view does not trigger a zoom-to-fit. File → Upload
  changes… (or the toolbar up-arrow, enabled only while changes are pending)
  sends the pending edits with a changeset comment and applies the server's
  answer.
- **Docks**: drag the right dock's inner separator to resize; `×`, the toolbar
  Dock toggle or View → Right dock show/hide the whole dock, and View → Dock
  sections toggles the individual collapsible sections.
- **Unsaved work**: closing the window or Ctrl+Q with a dirty data set asks
  Save / Discard / Cancel. Save writes to the current path (or opens the save
  dialog when there is none) and closes once the write succeeds; Cancel and
  Esc keep the document open.
- **Theme**: Preferences → Display (System, Light or Dark); the choice is saved
  in the config file.

Keyboard shortcuts (also shown in the menus and Help → Keyboard shortcuts):

| Shortcut | Action                          |
| -------- | ------------------------------- |
| `Ctrl+O` | Open file                       |
| `Ctrl+S` | Save file                       |
| `Ctrl+Q` | Quit                            |
| `Ctrl+Z` | Undo                            |
| `Ctrl+Y` | Redo                            |
| `Ctrl+A` | Select all                      |
| `Ctrl+Shift+A` | Invert selection          |
| `Ctrl+C` | Copy selection                  |
| `Ctrl+V` | Paste                           |
| `Ctrl+Shift+V` | Paste tags onto the selection |
| `Ctrl+D` | Duplicate selection             |
| `Delete` | Delete selection                |
| `Ctrl+Delete` | Delete selection and its referrers |
| `P`      | Split way at selected nodes     |
| `C`      | Combine selected ways           |
| `R`      | Reverse selected ways           |
| `M`      | Merge selected nodes            |
| `J`      | Join node to nearest way        |
| `N`      | Move node onto nearest way      |
| `G`      | Unglue node                     |
| `Alt+J`  | Disconnect node from way        |
| `F`      | Fit map to data                 |
| `Enter`  | Finish drawing a way            |
| `Esc`    | End drawing (keeping the way) / clear / close dialog |

While a text field has focus only `Ctrl+Q` is handled, so typing a path or a tag
value never triggers the other commands.

### Map cursor

The map pointer is JOSM's own cursor artwork (`src/cursor.rs`): a 32 px base
(`normal.svg` arrow or `crosshair.svg`) plus a 16 px southeast modifier, painted
as the last map layer at the hover position. The system pointer is hidden only
while that sprite actually painted; a failed artwork lookup keeps the ordinary
tool icon, so the pointer can never disappear. Preferences → Display → Map
cursor chooses Custom or System (persisted as `[display] map_cursor`), and
`ROSM_MAP_CURSOR=custom|system` or `--map-cursor` overrides it for one run.

**Wayland and XWayland.** The GUI links eframe with both the `wayland` and
`x11` features. Winit picks Wayland when `WAYLAND_DISPLAY` is set and X11 when
only `DISPLAY` is, so a Plasma 6.7 Wayland desktop runs the app natively.
`WINIT_UNIX_BACKEND=wayland|x11` forces one backend for a manual comparison;
winit removed that variable in 0.29, so ROSM maps it to winit's
forced-backend event-loop builder hook.
The startup banner reports the session, the chosen backend and whether it is
XWayland (`session=wayland backend=wayland xwayland=no` is native Wayland;
`session=wayland backend=x11 xwayland=yes` is XWayland).

Under XWayland, hiding the cursor goes through winit's X11 backend:
`CursorIcon::None` calls `set_cursor_visible(false)`, which defines a 1x1
transparent pixmap cursor on the X11 window. The Wayland compositor draws that
window's cursor, so the request is normally honored, but a blank pointer over
X11/XWayland surfaces has been reported upstream (XWayland's transparent
default cursor). Item 113's owner saw no pointer at all over the map on
Plasma 6.7/Wayland (100% scale) while the menus and dock were fine: the sprite
was requested, so the system pointer was hidden, and nothing visible replaced
it. Item 117 confirmed the painted sprite works there on Plasma/Wayland, so the
default is now Custom on every platform, XWayland included; an explicit System
preference or `ROSM_MAP_CURSOR=system` still selects the platform cursor. The
only remaining no-cursor safety is the paint gating: the system pointer is
hidden only while the sprite actually reached the painter, so a failed artwork
lookup keeps the ordinary tool icon.

`ROSM_CURSOR_DEBUG=1` (or `--cursor-debug`) prints one stable key=value line per
second while the pointer is in the window, and immediately on a state change:
the session environment, window inner size and scale factor,
`ctx.pixels_per_point()`, pointer and hover positions, the map rect,
`response.hovered()`, the chosen sprite and its hot spot, whether it painted,
the requested cursor icon and whether the pointer is over the map. The owner's
output of that line is what distinguishes a failed paint from a sprite that
paints off-screen.

On Wayland the compositor also supplies the per-output scale factor through
winit, which egui turns into `pixels_per_point` (see **HiDPI and fractional
scale** below).

### HiDPI and fractional scale

egui separates logical points from device pixels: `pixels_per_point` is the
number of physical pixels per point, and every length in the shell is written
in points. It is the product of two factors:

- the **native scale** the window system reports (winit's scale factor), and
- the **interface scale** preference (0.7..2.0, `[display] ui_scale`).

`RosmApp::show` sets `pixels_per_point = interface scale * native scale`, so a
2x monitor is not flattened back to 1x by the preference and the preference
still zooms on top of it. On Wayland a 125% compositor scale arrives as
`wp_fractional_scale_v1` value 150/120 = 1.25 (winit divides by 120); without
that protocol `wl_output.scale` is an integer. X11 reports integer scales.
Nothing assumes an integer scale: all sizes are `f32` points, and the only
integer cast is inside winit's Wayland buffer-scale fallback.

Audited fixed sizes, all in points and therefore rasterised at the target
scale: the composed map cursor is a 32 pt base plus a 16 pt southeast overlay
with its hot spot expressed in the same 32 pt box; SVG icons are vector meshes
in a 32 unit canvas scaled to the requested point size; the tile grid is map
geometry (`360` pt per z8 tile at 256 pt/degree) and the tile-info overlay uses
an 11 pt baseline font; the right dock defaults to 300 pt and the body font
is 9 pt by default, with one scale from `theme::ui_scale` applied to the
typography, spacing, icons, docks, overlays and the cursor together. The
golden and headless
screenshot harness lays out in `width / ppp` by `height / ppp` points against a
`width` x `height` pixel target, and `--check-layout` compares text boxes in
points. `--pixels-per-point <f>` sets the simulated native scale for a
screenshot run; `tests/hidpi.rs` drives the main window, the Add imagery
picker, the map cursor and the tile overlays at 1.25, 1.5 and 2.0.

### Imagery sources

`ImagerySource` (`src/imagery.rs`) is what a layer fetches; the Add imagery
dialog offers all three and the layer list shows the kind.

- **Slippy** – `https://tile.openstreetmap.org/{z}/{x}/{y}.png`, with `{s}`
  choosing an `a`/`b`/`c` host when present.
- **WMS** – `WmsSource` keeps the base URL and `LAYERS`, `STYLES`, `FORMAT`,
  `VERSION`, `CRS` and transparency. Each tile is a `GetMap` in `EPSG:3857`
  (default) or `EPSG:4326`, 256x256 px, with the tile's bbox; 1.1.1 sends
  `SRS=`, 1.3.0 sends `CRS=` (and latitude first for 4326). Example base
  `https://server.test/geoserver/wms` + layer `ortho:photo`.
- **Template** – `https://server.test/get?BBOX={bbox}&WIDTH={width}&HEIGHT={height}`
  or `https://server.test/get?minx={minx}&miny={miny}&maxx={maxx}&maxy={maxy}`;
  `{proj}`/`{srs}` fill `EPSG:3857`.

Parsing is shared by the dialog, imagery XML and old sessions: an old
`{z}/{x}/{y}` string is Slippy, a WMS URL with `LAYERS` is WMS, and any other
coordinate template is Template. A URL without a coordinate placeholder, or
with a non-http(s) scheme, is rejected; the paint path re-checks the scheme so
a `file://` template is never fetched. A session writes the source's URL back
(`WmsSource::to_url` for WMS), so every kind round-trips. Tile bodies are
capped at 32 MiB and redirects are followed by the shared HTTP stack.

## What is real in this slice

- An offline help browser (F1), osm.org browse/history hand-offs and the
  rotated projected grid with its align-to-selection action.
- Photo thumbnails in the list and on the map, plus a photo viewer. Audio
  playback runs through the system players (`paplay` for WAV/FLAC/OGG,
  `aplay` for WAV) with Play/Pause/Stop, seek, a sync offset and a play head;
  audio entries keep their markers, time and WAV/FLAC duration.
- OSM XML loading and saving through `rosm-core`, with a dirty indicator in the
  status bar, layer list and window title.
- Selection (single and shift-click multi), from canvas or data tree, plus
  select all / invert / unselect, lasso and JOSM-syntax search (`Ctrl+F`).
- Moving a selected node by dragging, as one undoable command per drag, and
  moving the whole selection or entering exact coordinates.
- Drawing nodes and ways, with snapping to existing nodes and a live preview,
  plus extending a selected way and inserting nodes into segments.
- Lasso selection and a polygon drawn over the map.
- Tag editing (add/change/remove) through the core, one command per commit.
- Undo/redo, reference-aware delete (with referrer and segment variants),
  split/combine/reverse/merge ways, join/unglue nodes, copy/paste/duplicate,
  open and save wired to toolbar, menus and shortcuts.
- Headless `--screenshot` rendering of the whole shell, including scripted edit
  states (`--script`), and `--bench-frames` for repeatable frame timings.
- Culled, indexed map rendering that stays interactive on country-sized
  extracts: projected-geometry cache, uniform grids for nodes and ways, node
  level of detail and pixel-merged way polylines.
- A JOSM feature inventory in [FEATURES.md](FEATURES.md).

## Next from JOSM

The original JOSM sources were used for behaviour, not structure. The full
inventory and its priority list live in [FEATURES.md](FEATURES.md); the next
slices are:

- **Layers/data**: the remaining layer dialogs (multiple data layers, merging
  layers, GPX and imagery layers are in).
- **Online services and engines**: internet-tag reachability, WMS and
  geocoding.
- **Deeper extension work**: a signature/publisher-identity format on top of
  the SHA-256 allow-list, and a capability model on top of the read-only
  findings/overlays ABI.

## Plugins

The extension mechanism has two front doors behind one trait (ADR-017,
ADR-031, ADR-032): a built-in Rust module linked into the binary, and a
WebAssembly guest loaded from disk. Neither is a Swing plugin or a jar. Both
are listed in the same Preferences tab, stored in the same `[plugins]` table,
and run the same hooks: read-only validator findings and overlays, plus an
allow-listed map-mode edit path.

**Contributor guide.** [plugins/README.md](plugins/README.md) is the single
page for writing a guest: a minimal crate and WAT module, every ABI version
from v1 to v2.4 as tables, the exact limits, the trust model and debugging.
Two buildable examples live under `plugins/examples/`.

**Where it lives.** The trait, registry and built-in examples are in
`rosm-core/src/plugin.rs` and `rosm-core/src/plugin/builtin.rs`; the WASM host
and ABI are in `rosm-core/src/plugin/wasm.rs`, behind the off-by-default
`wasm` feature. The GUI enables that feature and is the only binary that
ships an interpreter. The core runs `validate(&DataSet)` and
`map_overlays(&DataSet)`, and the GUI turns the overlay values into egui
shapes. That keeps the data-facing contract usable by the headless core and
leaves rendering in the one place that knows the viewport.

```rust
pub trait Plugin {
    fn id(&self) -> &str;
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    fn default_enabled(&self) -> bool { false }
    fn source_path(&self) -> Option<&Path> { None }
    fn content_hash(&self) -> Option<&str> { None }
    fn is_trusted(&self) -> bool { true }
    fn trust_reason(&self) -> Option<&str> { None }
    fn validate(&self, data: &DataSet) -> Vec<ValidationError> { Vec::new() }
    fn validate_with(&self, context: &PluginContext<'_>) -> Vec<ValidationError> {
        self.validate(context.data)
    }
    fn map_overlays(&self, data: &DataSet) -> Vec<MapOverlay> { Vec::new() }
    fn map_overlays_with(&self, context: &PluginContext<'_>) -> Vec<MapOverlay> {
        self.map_overlays(context.data)
    }
    fn map_modes(&self) -> Vec<MapMode> { Vec::new() }
    fn map_mode_event(&self, event: &MapModeEvent, context: &PluginContext<'_>) -> MapModeResult {
        MapModeResult::default() // ops, status, consumed
    }
    fn reset_map_mode(&self) {} // drop half-drawn state on mode entry/exit
    fn plugin_settings(&self) -> BTreeMap<String, String> { BTreeMap::new() }
    fn set_plugin_setting(&self, _key: &str, _value: &str) -> bool { false }
}

pub struct PluginContext<'a> {
    pub data: &'a DataSet,
    pub selection: Vec<SelectedPrimitive>, // primitive + tags, in click order
    pub viewport: Option<Bounds>,          // geographic map-canvas box
    pub active_layer: Option<ActiveLayer>, // name + extent of the edited layer
}

pub enum MapOverlay {
    Marker { lat: f64, lon: f64, radius: f32, color: [u8; 4] },
    Line { points: Vec<(f64, f64)>, width: f32, color: [u8; 4] },
    Arrow { from: (f64, f64), to: (f64, f64), width: f32, color: [u8; 4] },
    Text { lat: f64, lon: f64, text: String, size: f32, color: [u8; 4] },
}
```

**Registry and enable state.** `Registry` owns the plugin values. It keeps the
user's `preferences` (what the `[plugins]` config table stores) apart from the
`active` set fixed at startup, so a checkbox change is saved immediately but
does not start a plugin until Preferences → Reload plugins rescans the
directory and reapplies the choices (no restart needed). `apply_saved` merges a
config file, `apply_preferences` instantiates the chosen set,
`Registry::with_builtins` is the production entry point for built-ins, and
`Registry::with_builtins_and` appends loaded WASM guests. The registry
`revision` lets the GUI cache overlays until the document or the active set
changes.

**Hooks.** `validate` returns the same `ValidationError` type the built-in
checks use, so plugin findings appear in the Validator window, can be ignored
and can take a severity override. `map_overlays` returns geographic markers,
polylines, arrows and text labels; the GUI draws them after the data layers
and grid, and the arrow head is sized in screen points. The `*_with` variants
receive a `PluginContext` with the data set, the selected primitives and their
tags, the current viewport bounding box and the active layer; the older
methods default to the data-only context, so a built-in stays small while a
WASM guest gets the extra fields. Findings and overlays are read-only:
`map_modes` and `map_mode_event` are the only hooks that can change the
document, and they return an op list the host applies through the editor
(see [Map modes and edit ops](#map-modes-and-edit-ops)).

**Built-in examples.** `fixme-checker` reports `fixme` tags on nodes, ways and
relations and marks them red on the map. `oneway-arrows` draws a direction
arrow on highway ways carrying a oneway tag. Both default to off, are listed
in Preferences → Plugins, and have unit tests. To add another, implement
`Plugin` in a module under `rosm-core/src/plugin/`, add a `Box::new(MyPlugin)`
to `builtin::all`, and add a test. The `id` is the config key, so keep it
stable.

### WASM guests

**Loading.** The GUI scans `ROSM_PLUGINS_DIR`, else
`$XDG_CONFIG_HOME/rosm/plugins`, else `~/.config/rosm/plugins`, for `.wasm`
(and `.wat`) files. Each module is compiled once, checked, and its metadata is
read before it joins the registry. A missing directory is normal. A module
with a bad import, missing export, wrong signature, oversized body, memory
over the limit, invalid id or duplicate id is skipped; the path and reason
appear under "Skipped WASM plugins" in Preferences and on stderr. Runtime
garbage (a trap, fuel exhaustion, malformed JSON, an out-of-bounds result)
disables that guest for the rest of the session with a status line, a log entry
and a Preferences entry; later calls are no-ops. A semantic refusal (too many
ops, a bad coordinate, a long tag) only refuses that event. Neither path
panics.

**Trust.** A module inside the user plugin directory
(`$XDG_CONFIG_HOME/rosm/plugins`, else `~/.config/rosm/plugins`) runs normally.
`ROSM_PLUGINS_DIR` only changes where the GUI scans; it does not make that
directory trusted. Every module outside the user directory is listed in
Preferences but stays disabled until the user trusts its exact SHA-256. The
allow-list lives in the `[plugin_trust]` config table:

```toml
[plugin_trust]
"/home/me/Downloads/guest.wasm" = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"
```

The loader hashes the module bytes before instantiation, so the digest covers
exactly what will run. Preferences shows the SHA-256 for every disk module and
a **Trust this build** button on a blocked one; trusting records the path and
hash, persists the config and rescans. If the bytes at a listed path change,
`TrustPolicy::evaluate` revokes the entry and reports "the module changed since
it was trusted", so an update cannot inherit an older trust decision. The
registry applies the policy twice: `apply_preferences` filters untrusted ids
and `enabled` filters them again, so even a config that says `true` cannot
start an untrusted module. This is content-addressed local trust, not
publisher identity or a signature format; the WASM sandbox limits still apply
to a trusted guest.

**Isolation.** The host keeps the compiled `Module` and instantiates a fresh
`Store` for every hook call. Guest memory and globals therefore never leak
from one call to the next, a guest does not need to clean up, and one failing
call cannot poison the next. Fuel is reset before each call; the module start
function runs under the same budget.

### ABI

Everything is JSON over the guest's exported linear memory. The host first
calls `alloc(len)` to reserve an input buffer, writes the data-set JSON there,
then calls the hook with `(ptr, len)`. A packed `i64` result carries the
output buffer as `(ptr as u32 as u64) << 32 | len`; `0` or a negative value
means "nothing". The host validates the pointer and length against the current
memory size before reading.

| Direction | Name | Signature | Meaning |
| --- | --- | --- | --- |
| export | `memory` | linear memory | The only memory the host reads or writes. |
| export | `alloc` | `(i32) -> i32` | Reserve `len` bytes for input; return the pointer, or a negative value to fail. |
| export | `plugin_id` | `() -> i64` | Packed stable id; ASCII letters, digits, `-`, `_`, `.`; 1–64 bytes. |
| export | `plugin_name` | `() -> i64` | Packed display name. |
| export | `plugin_description` | `() -> i64` | Optional packed one-sentence description. |
| export | `validate` | `(i32, i32) -> i64` | Input `(ptr, len)`; packed JSON array of findings. |
| export | `map_overlays` | `(i32, i32) -> i64` | Input `(ptr, len)`; packed JSON array of overlays. |
| export | `commands` | `() -> i64` | Optional packed JSON array of `{id, title, shortcut?}` command entries. |
| export | `run_command` | `(i32, i32, i32, i32) -> i64` | `(id_ptr, id_len, context_ptr, context_len)`; packed JSON host-action request. |
| export | `abi_version` | `() -> i32` | Optional ABI version; absent = 1, the host accepts 1 and 2. |
| export | `map_modes` | `() -> i64` | Optional v2 packed JSON array of map modes. |
| export | `map_mode_event` | `(i32, i32) -> i64` | v2 `(event_ptr, event_len)`; packed JSON `{ops, status?, consumed?}`. |
| import | `env.log` | `(i32, i32, i32)` | `(level, ptr, len)`; level 0 debug, 1 info, 2 error, 3 warn. |
| import | `env.get_setting` | `(i32, i32) -> i64` | `(key_ptr, key_len)`; packed pointer/length of the value in the host-reserved scratch buffer, `0` when unset. |
| import | `env.set_setting` | `(i32, i32, i32, i32) -> i32` | `(key_ptr, key_len, value_ptr, value_len)`; `0` stored, `1` rejected by a cap. |

`commands` and `run_command` are optional, like `plugin_description`. The host
validates their signatures when they are present and ignores them otherwise.
`abi_version`, `map_modes` and `map_mode_event` are optional too; a guest
without `abi_version` is ABI 1 and its v2 exports are ignored.

Settings live in the ROSM config under a table per plugin, capped at 64
entries, 128-byte keys, 4 KiB values and 64 KiB total per plugin:

```toml
[plugins.settings.settings-commands]
"greeting" = "Hello from WAT"
```

Only the guest can read or write them, through the two imports above; no
script command or menu exposes the raw table. `get_setting` copies the value
into a buffer the host reserves with the guest's own `alloc` before each hook
or command call, so the guest reads it from its own linear memory.

The host writes the hook JSON as:

```json
{
  "selection_active": 1,
  "viewport_active": 1,
  "bounds": { "min_lat": 0.0, "min_lon": 0.0, "max_lat": 0.0, "max_lon": 0.0 },
  "viewport": { "min_lat": 52.4, "min_lon": 13.3, "max_lat": 52.6, "max_lon": 13.5 },
  "active_layer": { "name": "survey.osm", "extent": { "min_lat": 52.0, "min_lon": 13.0, "max_lat": 53.0, "max_lon": 14.0 } },
  "summary": { "nodes": 1, "ways": 1, "relations": 0 },
  "selection_summary": { "nodes": [7], "ways": [], "relations": [] },
  "selection": [{ "type": "node", "id": 7, "tags": { "amenity": "bench" },
                  "lat": 52.5, "lon": 13.4 }],
  "nodes": [{ "id": 1, "lat": 52.5, "lon": 13.4, "tags": { "name": "A" }, "deleted": false }],
  "ways": [{ "id": 2, "nodes": [1, 3], "tags": { "highway": "path" }, "deleted": false }],
  "relations": [{ "id": 3, "members": [{ "type": "way", "ref": 2, "role": "outer" }], "tags": {}, "deleted": false }]
}
```

`bounds` is `null` when the file has none, and `viewport` is `null` when the
GUI has not drawn the map yet. `summary` counts every primitive by type;
`selection_summary` repeats the selected ids split by type so a guest that only
needs ids does not walk the tagged array. `active_layer` is `null` in headless
contexts, otherwise it carries the active layer's name and its known extent
(`extent` is `null` when unknown). `selection` lists the selected primitives in
click order with their tags; a node also repeats `lat`/`lon`. For a tiny guest
that does not want a JSON parser, the object starts with a fixed-width prologue:
`selection_active` is byte 20 and `viewport_active` is byte 40, each `0` or
`1`. The full `selection`/`viewport` fields below remain authoritative.
`validate` returns an array of:

```json
[{ "message": "add a name", "description": "optional", "severity": "warning",
   "primitives": [{ "type": "node", "id": 7 }] }]
```

`severity` is `error`, `warning` (default) or `other`; `type` is `node`, `way`
or `relation`. The host sets the Validator test name to `WASM plugin: <name>`
so every guest gets its own group, and ignores a `test` field from the guest.
`map_overlays` returns an array of:

```json
[{"kind":"marker","lat":52.5,"lon":13.4,"radius":9,"color":[232,72,64,220]},
 {"kind":"line","points":[[52.5,13.4],[52.6,13.5]],"width":2,"color":[0,120,255,200]},
 {"kind":"arrow","from":[52.5,13.4],"to":[52.6,13.5],"width":2,"color":[240,132,52,235]},
 {"kind":"text","lat":52.5,"lon":13.4,"text":"Selected bench","size":12,"color":[20,110,190,255]}]
```

`radius` defaults to 6 and is clamped to 0.5–64 screen points; `width`
defaults to 2 and is clamped to 0.5–32; a text `size` defaults to 12 and is
clamped to 6–48. Every coordinate must be finite and inside WGS84
(`lat` −90…90, `lon` −180…180), otherwise the overlay is dropped. A line needs
at least two such points. A text overlay is reduced to one line without control
characters and is capped at 160 characters; an empty label is dropped. The GUI
draws the label above the point, with a dark plate, only while the point is on
screen. The default colour is the plugin red `[232, 72, 64, 220]`. The host
caps overlays at 512 per call and findings at 1000.

### Commands and host actions

A guest that exports `commands` appears in the **Plugins** menu with one entry
per command. Invoking one calls `run_command(id, context)`; the context is the
same JSON as a hook input. The result names at most 32 host actions:

```json
{"actions":[
  {"action":"zoom","bbox":{"min_lat":52.4,"min_lon":13.3,"max_lat":52.6,"max_lon":13.5}},
  {"action":"select","ids":[{"type":"node","id":7},{"type":"way","id":2}]},
  {"action":"message","text":"Shown in a small dialog"},
  {"action":"status","text":"Shown in the status bar"}]}
```

These four are the whole allow-list: frame the map on a box, replace the
selection, show a message dialog, or write a status-bar note. An unknown
`action`, a malformed entry or an invalid bbox rejects the whole result, so a
guest cannot smuggle in an effect the host did not name. There is no file,
network, shell, editor or clipboard action; a guest cannot change the document
through a command either.

`env.log` lines go to stderr and to a per-plugin ring buffer of 512 lines,
shown by **Plugins → Show log** with the plugin id and a UTC timestamp. The
ring drops the oldest line first, and one message is capped at 4096 bytes.

### Map modes and edit ops

A v2 guest (`abi_version() == 2`) may export `map_modes` and
`map_mode_event`. Each entry of `map_modes` becomes a toolbar toggle:
`{"id":"buildings","name":"Buildings","icon":"buildings","shortcut":"B","cursor":"crosshair"}`.
`icon` must be a host icon name (currently `buildings`), `shortcut` is wired as
a key binding when it does not collide with a built-in command or another
mode, and `cursor` picks the canvas cursor. An unknown icon or cursor or a
conflicting shortcut is reported as a plugin problem; the mode is skipped and
the app keeps running.

While a mode is active (toolbar toggle or its shortcut), the canvas sends it
one JSON event per pointer action:

```json
{"kind":"press","mode":"buildings","screen":[400.0,300.0],"lat":52.5,"lon":13.4,
 "buttons":1,"modifiers":{"shift":false,"ctrl":false,"alt":false},
 "size":[800.0,600.0],"data":{"nodes":10,"ways":2,"relations":0},
 "selection":{"nodes":[7],"ways":[],"relations":[]},
 "selection_geometry":{"nodes":[{"id":7,"lat":52.5,"lon":13.4}],
   "ways":[{"id":2,"nodes":[{"id":3,"lat":52.5,"lon":13.4},{"id":4,"lat":52.51,"lon":13.41}]}]}}
```

`kind` is `press`, `drag`, `release`, `move`, `doubleclick` or `escape`;
`buttons` is a bitmask (1 primary, 2 secondary, 4 middle); `lat`/`lon` are
`null` when there is no position (Escape). `selection_geometry` (ABI v2.1,
additive and ignored by older guests) carries the coordinates of the selected
primitives so a guest can align to a selected way; it is capped at 5000 node
entries across selected nodes and the nodes of selected ways, with
`"truncated":true` when something did not fit. ABI v2.2 adds `hover`, the
host's own hit test under the pointer with the select tool's priority:
`null`, `{"kind":"node","id":7,"lat":..,"lon":..}` or
`{"kind":"way","id":9,"segment":2,"lat":..,"lon":..}` with the pointer
projected onto that segment. Escape gives the guest one
event and then leaves the mode. The mode owns primary pointer events while
active; the right button still pans and the wheel still zooms. An active mode
keeps one guest instance between events so a half-drawn gesture survives;
entering or leaving the mode drops it, and fuel is replenished per event.

The answer is `{"ops":[...],"status":"...","consumed":true,"preview":{...}}`.
Every op is
validated first and the whole list is applied as ONE undoable `Editor` command
on the active data layer, so undo/redo, the dirty flag, marker bits and the
active layer behave exactly as a user edit. A bad op rolls the list back: no
partial edit, no undo entry. The optional `preview` (ABI v2.2) is paint-only
state: `{"polylines":[[[lat,lon],...],...],"nodes":[[lat,lon],...],
"circle":{"center":[lat,lon],"radius_m":12.5}}`, capped at 64 polylines,
4096 polyline coordinates and 256 nodes. The host draws it in the mode's accent
colour as dashed lines and hollow corner nodes above the map data and below
the cursor; it is never an edit, never in the undo history, and an absent or
empty preview clears it. A malformed preview is a semantic refusal like a bad
op (status message, preview cleared), not a guest kill.

```json
{"ops":[
  {"op":"add_node","lat":52.5,"lon":13.4,"tags":{"amenity":"bench"}},
  {"op":"insert_node","way":9,"lat":52.5001,"lon":13.4001,"as":"p1"},
  {"op":"add_way","nodes":[{"ref":"p1"},{"lat":52.51,"lon":13.41},{"ref":"p1"}],"tags":{"building":"yes"}},
  {"op":"set_tags","type":"way","id":2,"tags":{"building":"garage"}},
  {"op":"select","type":"node","id":7},
  {"op":"clear_selection"},
  {"op":"message","text":"Two nodes added"}],
 "status":"done","consumed":true}
```

`set_tags` merges the given keys into the primitive's tags and marks it
modified. Within one `add_way`, repeated coordinates reuse one created node, so
the ring above is closed. A `select` op adds to the GUI selection in order and
`clear_selection` empties it; those and `message` do not create an undo step.
`add_way` also accepts `"select":true` (ABI v2.1): the host selects the created
way, whose id the guest cannot know in advance. The guest never receives the
editor: it can only name these ops, and only for the active layer.

ABI v2.4 lets `add_node` and `add_way` name what they create with `"as":"b1"`
(the same ref namespace `insert_node` uses, at most 32 refs per event), and adds
three ops:

```json
{"op":"add_member","relation":20,"type":"way","id":{"ref":"b1"},"role":"outer"},
{"op":"remove_member","relation":20,"type":"node","id":7,"role":"label"},
{"op":"delete","type":"node","id":7}
```

`add_member` adds one membership (a duplicate member with the same role is a
semantic refusal), `remove_member` removes exactly one (a missing membership is
a refusal), and `delete` deletes a primitive, refused while a live way or
relation still references it - the same op list may remove the reference or
delete the referrer. One event carries at most 64 membership/delete ops, a role
is at most 255 bytes, and the relation must exist and not be deleted. The event
also gains `address_nodes`, the `addr:housenumber` nodes of the current view
(non-deleted, at most 500) with their tags and up to 16 parent memberships:
`[{"id":7,"lat":..,"lon":..,"tags":{"addr:street":"Main"},"parents":[{"relation":20,"role":"label"}]}]`.

**Deliberately not exposed.** A guest gets no WASI, filesystem, network,
socket, process, clock or random import; no direct editor, clipboard, undo or
upload handle (only the map-mode op allow-list above); no way to register a
global shortcut (a command's `shortcut` is only a label in the menu, while a
map mode's shortcut is wired by the host); and no access to another plugin's
settings or log. `env.log` is write-only, and the settings imports only see the
calling plugin's own table.

### Limits

| Limit | Value |
| --- | --- |
| Module source (WASM or WAT) | 512 KiB |
| Linear memory (one memory) | 4 MiB |
| Input JSON | 1 MiB |
| Output JSON | 1 MiB |
| Fuel per call (including `alloc` and the start function) | 50,000,000 |
| Findings per call | 1,000 |
| Overlays per call | 512 |
| Metadata string | 1,024 bytes |
| One `env.log` message | 4,096 bytes, 100 lines per call, 512 kept per plugin |
| One setting | 128-byte key, 4 KiB value, 64 entries / 64 KiB per plugin |
| Commands | 32 per plugin, 64-byte id, 160-byte title, 32 host actions per run |
| Map modes | 32 per plugin, 64-byte id, 160-character name, 1024-character status per event |
| Map-mode ops | 4,096 per event, 2,000 nodes per `add_way`, 255 tags per op, 32 refs (`insert_node`/`add_node`/`add_way`), 64 membership/delete ops, 255-byte role |
| Address nodes | 500 per event, 16 parent memberships each |
| Map-mode preview | 64 polylines, 4,096 polyline coordinates, 256 nodes |
| `insert_node` distance | 5 m from the way segment |
| One guest tag | 255-byte key and value, non-empty key, no control characters |
| Guest coordinates | finite WGS84 values: lat ±90, lon ±180 |
| One text overlay | 160 characters; coordinates must be finite WGS84 values |
| Imports | only `env.log`, `env.get_setting` and `env.set_setting`; no WASI, filesystem or network |

A data set that would serialise over the input limit is skipped before the
JSON is built, so a country extract does not allocate a huge temporary buffer.

### Building and testing a guest

The host compiles WAT in-process, so the committed examples
`rosm-core/tests/plugins/example.wat` (a v2 guest: one warning, one marker,
one Buildings map mode that adds a closed tagged way on a press),
`rosm-core/tests/plugins/selection-info.wat` (a text label driven by the
selection/viewport prologue) and `rosm-core/tests/plugins/settings-commands.wat`
(a setting, a command and a log line) need no extra target and are exercised by
`cargo test --features wasm --test wasm_plugin`. Run the full core suite with
`cargo test --features wasm`.

For a real Rust guest, add the WebAssembly target and export the ABI functions
with a plain C ABI (no `wasm-bindgen` required), then copy the release module
into the plugin directory:

```sh
rustup target add wasm32-unknown-unknown
cargo build --target wasm32-unknown-unknown --release
cp target/wasm32-unknown-unknown/release/my_plugin.wasm ~/.config/rosm/plugins/
```

A guest can keep one allocator alive because the host calls `alloc` once per
hook invocation on a fresh instance. It must not assume state survives between
calls.

## Module structure

```
src/main.rs        CLI parsing, window/viewport setup
src/app.rs         RosmApp: core Editor + map + shell state, commands, frame wiring
src/map.rs         MapView: projection, pan/zoom/fit, painting, hit-testing
src/mappaint.rs    MapCSS map paint cascade and style catalog
src/waymesh.rs     thick-polyline meshes mirroring egui's line tessellation
src/area.rs        even-odd/non-zero ring fills and partial-fill edge bands
src/svg.rs         minimal SVG icon reader used by icons and repeat-image
src/spatial.rs     MapCache: projected geometry, uniform-grid indices, viewport queries
src/osm.rs         re-export of the rosm-core model + PrimitiveRef + read helpers
src/tools.rs       Selection, DrawState, MoveDrag (window-free tool state)
src/tags.rs        TagEditor: draft rows -> committed TagEdits
src/relations.rs   RelationEditor drafts plus the expandable relation tree
src/services.rs    OSM API operations, settings and download/upload dialog state
src/merge.rs       the three-way merge model of upload conflicts (mine/theirs/merged)
src/settings.rs    persisted OAuth/UI settings and the local redirect listener
src/layers.rs      imagery/GPX layers, provider/default/cache state, tile math
src/layer_dock.rs  Layers dock row model, per-type menu enablement and actions
src/data_layers.rs multiple OSM data layers: per-layer editors, switching
src/session.rs     session file format and save/load
src/autosave.rs    autosave manifest, background writer, recovery and restore policy
src/ui/recovery.rs startup crash-recovery and session-restore windows
src/history.rs     object history browser state, version diff and revert command
src/media.rs       photo/audio EXIF/WAV readers, GPX correlation, thumbnails and viewer
src/help.rs        bundled help topics and the Markdown subset parser
src/links.rs       osm.org URL builders and the system-browser hand-off
src/grid.rs        projected engineering-grid lines, thinning and rotation
src/validator.rs   validator panel state, severity overrides, tag-checker switches
src/mapcss/        MapCSS parser/evaluator and the tag-checker rules
src/script.rs      scripted edit language for screenshots and tests
src/search.rs      JOSM search grammar: tokenizer, parser and data-set evaluator
src/screenshot.rs  headless egui-wgpu one-frame renderer to PNG
src/ui/mod.rs      Shell state: theme mode, tool, selection, docks, grid, status
src/ui/theme.rs    palette and tuned dark/light egui styles
src/ui/menu.rs     menu bar, data-layer dialogs and the about/shortcuts windows
src/ui/help.rs     the Help → Help topic list, search and Markdown rendering
src/ui/preferences.rs tabbed Preferences, colours, grid, shortcuts, validator
src/ui/palette.rs  menu-item search command palette
src/ui/navigation.rs jump-to-position dialog
src/ui/users.rs    data-set user list and per-user selection
src/ui/relations.rs relation list/editor windows, relation tree and linked selection
src/ui/services.rs download/upload/conflict/changeset/notes/account windows
src/ui/toolbar.rs  toolbar row, its order/hidden preferences, edit actions and dock toggle
src/ui/tool_strip.rs vertical icon tool strip and its fit button
src/ui/icons.rs    inlined JOSM SVG icons for the tool strip and toolbar
src/ui/docks.rs    right dock: layers, tags, relations, data browser, changesets, notes, validator
src/ui/status.rs   status bar
src/ui/canvas.rs   central canvas interaction and zoom overlay
src/ui/shortcuts.rs command enum and keyboard mapping
```

There is also `FEATURES.md`, the JOSM feature inventory and priority list, next
to this document.

Everything that is not a widget is pure and unit-tested: projection and
viewport math, hit-testing, the tool state machines, tag-editor commits, the
script runner, `PrimitiveRef` parsing, theme construction, shell toggles and
shortcut mapping.

## Robustness

A hardening pass over `rosm-core`, `rosm-gui` and the `rosm` app swept the
non-test sources for `TODO`/`FIXME`/`HACK`/`XXX`, stubs (`todo!`,
`unimplemented!`, `panic!`) and `unwrap()`/`expect(`. Production code has no
stubs or panics; the remaining `expect`s are local invariants (non-empty ways
and paths, ids checked a few lines above, typed opening-hours tokens) and carry
a comment saying why they cannot fail. Two real failure paths were fixed:
the OAuth session now recovers a poisoned mutex instead of panicking, and the
PBF reader compares blob/field lengths against the bytes that remain so a
corrupt `u64::MAX` length returns an error instead of overflowing. Malformed
XML, truncated zip archives and overflowing PBF lengths have regression tests
that assert a graceful error or empty result. `cargo clippy --all-targets`
reports no correctness or suspicious findings in `rosm-core` or the app; the
GUI's remaining warnings are style-only (collapsible `if`, deprecated egui ids,
dead code).

### Robustness round 2

The parsers and protocol handlers added or extended in the last rounds got a
malformed-input table each: truncated documents, wrong root element, wrong
types, huge and non-finite numbers, negative sizes, invalid UTF-8 where the
input is bytes, deep nesting, empty input, duplicate keys and control
characters. Each test stays small and asserts an error or a bounded empty
result - never a panic, a hang or unbounded allocation.

| Parser | Malformed cases added | Real bugs found and fixed |
| --- | --- | --- |
| GPX import (`rosm-core/src/gpx.rs`) | truncated tags, wrong coordinate types, `1e999`/`NaN`/`inf` and out-of-range positions, malformed ISO times (including a non-ASCII zone), control characters, 50k-deep nesting | `parse_time` sliced the zone at byte offsets and **panicked inside a multi-byte character** (`...+00:€`); coordinates were stored unchecked, so `1e999` became an infinite position. The zone is read with `str::get` and range-checked, and a point now needs a finite in-range latitude/longitude. |
| Notes JSON (`api::gui::JsonParser`) | truncated/wrong-root/wrong-type documents, huge numbers, negative and fractional ids, raw control characters, bad escapes, lone surrogates, duplicate keys, 100k-deep nesting | the hand-written parser **recursed without a limit**, so `[[[[...` could overflow the stack. Nesting is capped at 128, non-finite numbers and raw control characters are rejected, and note ids and positions are validated. |
| Changeset XML (`parse_changesets`) | truncated tags, missing/non-numeric/negative ids, non-finite or out-of-range bounds, negative counts, duplicate attributes, 100k-deep nesting | changeset ids must be positive and a box with a non-finite coordinate is dropped instead of poisoning the viewport. |
| Preset catalogue XML (`preset_xml::XmlParser`) | truncated tags, unterminated attributes, unbalanced doctype subsets, CDATA, control characters, huge/negative role counts, 100k-deep nesting | the recursive tree builder had **no depth limit**; a malformed doctype subset underflowed its bracket counter (a panic with overflow checks); a self-referencing chunk graph expanded exponentially; the role-regex matcher was exponential (`.*.*.*...x`). Fixed with a 128-level depth cap, `saturating_sub`, a chunk expansion budget and an iterative wildcard matcher. |
| Search grammar (`rosm-core/src/search.rs`) | unbalanced parentheses and quotes, empty `type:`/`id:` values, a million-dash negation token, 100k-deep parentheses and negations | the recursive-descent parser had **no depth limit**; nesting is now capped at 64 and leading `-`s are stripped iteratively. |
| MapCSS selectors and expressions (`rust/gui/src/mapcss`) | non-ASCII selector text, unterminated quotes/brackets, stray `)`, malformed `tr(...)`, 100k-deep selector chains and expressions | the chain splitter **panicked slicing inside a multi-byte character**; `URL_decode` did the same on `%€`; stray `)` underflowed the statement/argument splitters; the selector and expression parsers recursed without a limit. Fixed with boundary-safe slicing, saturating counters and 64-level parse limits. |
| WASM guest ABI (`plugin::wasm`) | malformed/truncated/deeply nested findings, overlay, command and action JSON, wrong types, duplicate keys, huge numbers, invalid UTF-8, and direct packed-`(pointer, length)` cases (negative, over-limit, out of bounds) | none new: the host already bounds every buffer and `serde_json` rejects the rest; the tests pin that behavior. |
| Remote-control queries (`remote_control`) | truncated escapes, non-ASCII `%` sequences, NaN/overflowing numbers, empty and duplicate parameters, `node0`/negative/huge ids, over-long URLs | the query decoder was already byte-based; the request target itself is now capped at the request size limit. |
| osmChange for upload (`api::changes`) | NaN/infinite/out-of-range positions, zero and negative changeset ids, control characters in tags, malformed diffResults | the writer emitted `lat='NaN'` and accepted changeset 0; it now refuses both and only writes real WGS84 positions. |
| Compressed file input (`rosm-core/src/formats.rs`) | truncated gzip header and body, a bad gzip CRC, bzip2 with a bad magic and a truncated bzip2 stream, empty input, XML with no known root | none new: both decoders return errors and every message names the file and the reason. Gzip and bzip2 are detected from the magic bytes and the payload is then OSM XML, GPX or PBF, so a wrong extension cannot pick the wrong parser. |

After the fixes: `rosm-core` 475 tests default / 500 with `--features wasm`,
`rosm-gui` 844 + 1 ignored, `rust/app` 202, the recorded CLI replay 397/397 at
0.0% fallback, all 13 goldens matching, and `--validate-dump` on Liechtenstein
unchanged at 4,451 findings (md5 `40d42cacdb1ee7897806ab6d221b15a8`). Clippy on
both crates reports no new correctness or suspicious lints in the touched
code.

### Robustness round 3

This round swept the newest subsystems: the WASM map-mode ABI up to v2.4
(refs, membership and delete ops, previews, address nodes), node insertion,
the parent-relation index, the layer dock order and session restore, the JOSM
cursors, custom preset sources, the audio player plumbing and the Buildings
tools guest. Every hostile input below got a test even when it passed.

| Subsystem | Hostile cases tried | Bugs found and fixed |
| --- | --- | --- |
| WASM map-mode answers (`rosm-core/src/plugin/wasm.rs`) | invalid JSON, unknown op, missing fields, ref before/after/double use, `add_way` over a deleted node, delete of a referenced node/way/relation and of the primitive just created, 1e999 coordinates, 5000 ops, 65 polylines / 4097 coordinates, a 2000-char status, `cursor_angle` 1e9 and 1e999, a guest that answers then traps, a looping guest | `add_way` accepted the id of a **deleted** node (a tombstone stays in the data set) and built a live way on it; it now refuses like `insert_node` does, and the event rolls back with no undo entry. An out-of-range JSON number is rejected by the JSON parser itself (the guest is disabled); a range violation (`lat=91`) is a semantic refusal with a status. Serialising address-node parents also scanned **every relation once per address node**: one pass now builds the map (500 nodes over 20k relations: 0.3 s -> < 1 ms). |
| Node insertion (`rosm-core/src/editor.rs`) | huge/absent segment index, deleted node, way and node, insertion into a way whose data changed | `insert_position` did `index + 1` on a caller-provided `usize`: `insert way:10 18446744073709551615 …` **panicked** in debug builds and wrapped to a wrong insertion point in release. It compares against `len - 1` now. |
| Parent-relation index (`rosm-core/src/relation_index.rs`, `Editor` cache) | membership changed by undo/redo, plugin `add_member`/`remove_member`, relation delete, download merge, layer merge | none: every path goes through a command that bumps the editor revision, and the regression test asserts the fresh parent after each step. |
| Layer dock order and session (`layer_dock.rs`, `session.rs`, `data_layers.rs`) | delete the active layer, duplicate it, reorder while dragging, drag out of bounds, saved order naming a missing layer / repeating one / an unknown kind, session with `NaN`/`inf` centre, zoom and offsets | none: `LayerOrder::resolved` repairs every stale stack to exactly one row per layer, and `load_session` clamps or ignores the extreme values. Tests pin the repair, the index shifts and the out-of-bounds drop target. |
| JOSM cursors (`cursor.rs`, `ui/canvas.rs`, `app.rs`) | pointer on the map edge and outside, hover target deleted between frames, rotate/scale modes, preview at both zoom extremes, a very long dashed preview | `dashed_polyline` stepped one dash at a time over the **whole** segment ignoring the clip rect: at a high zoom a long preview line meant millions of off-screen shapes and a near-hang. Segments are clipped to the clip rect before dashing. The circle preview radius and the composed cursor stay finite at `MIN_ZOOM`/`MAX_ZOOM`. |
| Custom preset sources (`rosm-core/src/preset_xml.rs`) | truncated XML, bad attribute, 10k items, duplicate ids, a 2 MiB text value, an XML entity bomb, reload while the dialog is open | loading compared every new id against every loaded one by formatting it: a **10,000-item file took 24 s**. A `HashMap` of loaded ids makes it 0.2 s. The entity bomb is not expanded (no custom entity support) and parses instantly; duplicate ids are renamed, the huge value is kept. The dialog holds no reference into the catalogue, so a reload is safe. |
| Audio and plugin settings (`audio.rs`, `settings.rs`, `media.rs`) | corrupt `[audio]`/`[plugins]` values (NaN offset, unknown player, non-ASCII ids), corrupt WAV/FLAC/EXIF headers, player exits or cannot spawn | none in the audio state machine or the header readers (every length is checked). `percent_decode` however **panicked inside a multi-byte character** (`"%€"`, `"%aé"`) in both the settings and imagery decoders - the same class as the round-2 MapCSS fix; both are byte-based now. |
| Buildings tools guest (`gui/plugins/buildings_tools`) | bad event JSON, missing fields, huge numbers, degenerate walls, address node merge edge cases | none: the guest answers a bad event with a status, the geometry is bounded and finite, the host caps stay enforced. |
| Filter cache (`filter.rs`) | two data layers at the same revision | the marks cache was keyed only by `(revision, filter signature)`; switching layers reused the **first layer's hidden/disabled marks** because both editors start at revision 0. The data set identity is part of the key now. |
| Double formatting (`rust/app/src/proj.rs`) | small coordinates through the GeoJSON writer | `java_double_to_string` cast `exp + 1` to `usize` first: for 0.001..0.1 it wrapped and the zero-fill loop allocated until **OOM** (validating a fixture with coordinates around 0.005 aborted after 6 GB), and 0.5 printed as 0.005. The decimal position stays signed now. |

After the fixes: `rosm-core` 490 tests default / 538 with `--features wasm`,
`rosm-gui` 984 + 2 ignored, `rust/app` 206 + 20 integration tests, Buildings
tools 44, the recorded CLI replay 397/397 at 0.0% fallback, and
`--validate-dump` on Liechtenstein unchanged at 4,451 findings (md5
`40d42cacdb1ee7897806ab6d221b15a8`). The fixture GeoJSON digest named in the
round's brief could not be reproduced: no GeoJSON file in the tree has it, and
the recorded replay diffs every recorded GeoJSON output byte for byte and is
unchanged.

## Screenshots

All are generated headlessly through the same `RosmApp::show` code the window
runs, so they show the full shell:

```sh
cargo run -- --screenshot docs/map.png fixtures/crossingWays.osm
cargo run -- --screenshot docs/selection.png --select way:-103749 fixtures/crossingWays.osm
cargo run -- --screenshot docs/editing.png --script fixtures/editing.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/ways.png --script fixtures/ways.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/lasso.png --script fixtures/lasso.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/relations.png --script fixtures/relation.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/imagery-preferences.png --script fixtures/imagery-preferences.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/imagery-source-dialog.png --script fixtures/imagery-source.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/imagery-offset.png --script fixtures/imagery-offset.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/grid.png --script fixtures/grid.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/grid-engineering.png --script fixtures/grid-engineering.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/help-browser.png --script fixtures/help.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/photo-thumbnails.png --script fixtures/photos.script fixtures/crossingWays.osm
cargo run -- --screenshot docs/photo-viewer.png --script fixtures/photo-viewer.script fixtures/crossingWays.osm
```

`docs/map-real.png` is the real-data counterpart of `docs/map.png`: it was
rendered from the 6.6 MB OSM XML demo extract around Chișinău (an external
`data.osm`, not in this repository) with a one-line script,
`view 47.0237 28.8343 17.5`, over the dense shop and amenity cluster. It is
not part of the window-sweep manifest because that gate must run on a bare
checkout.

`--select KIND:ID` is also handy interactively: it preselects a primitive on
startup. `--script FILE` replays a small edit script (draw, extend, insert,
split, tag, move, copy/paste/duplicate, lasso, delete, undo, redo, select)
through the same app methods the canvas uses.
