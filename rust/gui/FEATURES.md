# JOSM feature inventory for rosm-gui

Source of truth: the JOSM checkout at `/home/jekader/code/josm`,
`src/org/openstreetmap/josm`. This table tracks the editor-facing features
(map modes, actions, tools, dialogs) and how far ROSM has ported them.

Status legend:

- **ported** - works in `rosm-gui` today (possibly a reduced but usable form).
- **core-ready** - the `rosm-core` command exists; the GUI action is missing.
- **needs core** - neither the core command nor the GUI action exists yet.
- **later** - out of scope for the current editing slices (download/upload,
  imagery, relations UI, validator...).

Priority is for the next slices: **P1** next, **P2** after that, **P3** when
the editing core is complete, **P4** long term.

| Feature | JOSM source | Status | Priority | Note |
| --- | --- | --- | --- | --- |
| Open OSM file | `actions/OpenFileAction.java` | ported | - | OSM XML, GPX and PBF via `rosm_core::formats`, detected from the content (OSM XML/GPX/PBF after transparent gzip/bzip2 decompression), so a wrong extension never matters; Open/Recent route GPX to a GPX layer. Saving chooses OSM XML or PBF from the name and gzip-compresses a name ending in `.gz`. |
| Save OSM file | `actions/SaveAction.java`, `SaveAsAction.java` | ported | - | Writes JOSM-compatible OSM XML through the core writer. |
| Undo / redo | `actions/UndoAction.java`, `RedoAction.java`, `gui/CommandStackDialog` | ported | - | Snapshot history in `rosm_core::Editor`; the command list is the History dialog (Alt+Shift+O). |
| Render large data sets | `gui/MapView.java`, `gui/layer/OsmDataLayer.java` | ported | - | Projected-geometry cache, uniform-grid index, viewport culling, node level of detail and a pan shape cache that replays a full-detail recording while the view stays inside a pre-rendered 25% margin; `--bench-frames` and `--bench-pan` measure it. |
| Map paint styles (MapCSS) | `gui/mappaint/*`, `gui/mappaint/mapcss/*`, `gui/layer/MapPaintLayer.java` | ported | - | View → Style → Map style… chooses the embedded JOSM default style (`resources/styles/standard/elemstyles.mapcss`) or a loaded `.mapcss` file; the choice persists in the config file. `src/mappaint.rs` shares the validator's selector/tag/expression parser and adds zoom ranges (`|z17-`), `setting(...)`/`is_prop_set(...)`/`prop(...)`, `@import`, the declaration cascade (`set` classes, property order, additive widths) and a per-primitive style cache. View → Style → Map style settings… lists the active style's `setting::*` declarations with their labels, current values and defaults; each toggle is saved per style id in the config file and feeds `setting()` on the next frame, with a Reset to defaults button. The canvas paints area fills, line colour/width/dashes, casings, node symbols (circle/square/none), icons and labels with font, halo and offsets; ways are ordered by `z-index`/`major-z-index`. Multipolygon/boundary relation areas are assembled from their member ways and filled with even-odd inner-ring holes, falling back to the member way style for unset properties. Icons and `repeat-image` patterns are rasterised from the bundled SVG files by a small built-in path renderer (paths, curves, arcs, basic shapes, groups, transforms, `<use>` instances, `<text>`/`<tspan>` runs, clip paths, gradients as their first stop colour, and a nine-tap Gaussian-blur approximation for filter shadows), with the category marker as fallback. `fill-extent` partial fills draw edge bands until the band covers the style's threshold; child/parent paint selectors (`>`, `<`, roles and indices) evaluate against the primitive's parent ways/relations and child nodes/members, including nested chains such as `relation > way > node` (left-associative, up to four levels). Styles are also discovered in `ROSM_STYLES_DIR` or `~/.config/rosm/styles`, and `--style NAME|FILE` selects one for screenshots. The validator part of the same parser also accepts the nested chains. |
| Plugins | `gui/plugin/*`, `PluginHandler.java` | ported | - | One `rosm_core::plugin::Plugin` trait (id/name/description, validator findings, map overlays and map modes) serves built-in Rust modules and third-party WASM guests (ADR-017, ADR-031, ADR-032). The registry starts built-ins plus `~/.config/rosm/plugins/*.wasm` (or `ROSM_PLUGINS_DIR`) and persists every enable choice in `[plugins]`. Preferences → Plugins lists both kinds, reports skipped modules with the path and reason, shows each disk module's SHA-256, and has a Reload plugins button that rescans the directory and applies the enable choices without restarting. A guest outside the user plugin directory is disabled until the user trusts its exact hash; the `[plugin_trust]` allow-list records path → SHA-256, and a changed module drops the entry. The WASM host is `wasmi` behind an off-by-default `wasm` feature: JSON over linear memory (`bounds`, `viewport`, `summary`, `selection` with tags, and the full primitive lists), `env.log`/`env.get_setting`/`env.set_setting` as the only imports, 512 KiB module / 4 MiB memory / 1 MiB I/O / 50 M fuel limits, WGS84 bounds checks and a 160-character text overlay, and a fresh store per hook call. ABI v2 (`abi_version`, absent = 1) adds guest map modes: `map_modes` returns toolbar toggles with an icon and shortcut, and `map_mode_event` receives press/drag/release/move/double-click/escape JSON and returns an op list (`add_node`, `add_way`, `set_tags`, `select`, `clear_selection`, `message`) applied as one undoable editor command on the active layer; 4,096 ops per event, 255-byte tags and WGS84 coordinates are enforced, and a guest that traps or returns garbage is disabled for the session. Two built-ins (FIXME checker, oneway arrows) and two commented WAT examples ship with the app, and the bundled Buildings tools guest is copied into the plugin directory on first run so enabling it needs no download. ABI v2.1 adds the additive `selection_geometry` field (selected node/way coordinates, capped at 5000 node entries with a `truncated` flag) and `"select":true` on `add_way`, so a guest can align to a selected way and select the building whose id it cannot know. An active map mode keeps one guest instance between events so a half-drawn gesture survives, dropped when the mode is entered or left and refuelled per event; the interpreter uses wasmi's stack-safe portable dispatch. Trust is the local SHA-256 allow-list, not publisher identity or a signature format, so there is no key distribution or trust root; JOSM's jar loader is not implemented. |
| Selection (click, shift) | `actions/mapmode/SelectAction.java`, `gui/SelectionManager.java` | ported | - | Node/way picking from canvas and data browser; shift adds/toggles; a repeated click at the same spot cycles through the overlapping objects. |
| Select/move/rotate (S) | `actions/mapmode/SelectAction.java`, `actions/mapmode/MoveAction.java`, `actions/MoveNodeAction.java` | ported | - | One JOSM-style mode: hovering highlights the node or way, and the press uses that same hit test, so dragging a hovered way moves every node of it (previewed live) as one undoable command; a node is only grabbed when it was the hover pick. Shift-drag rotates and Alt-drag scales a selection. Dragging empty space draws a rubber-band box that selects every node and way FULLY inside it (Shift adds, Ctrl removes), right-drag pans and middle-click opens the properties dialog. |
| Add (A) | `actions/mapmode/DrawAction.java`, `actions/AddNodeAction.java` | ported | - | One mode: click empty space to add a node, click a way to insert a node at the nearest point and branch the new way from it in one undo step, click a node to continue the one way that ends there (ambiguous or interior nodes start a new way). Snap to existing nodes, click the first node to close, Enter/double-click finishes; Esc ends the draft and keeps the way with its nodes (a lone node stays a node). A single open way can also be closed directly (Shift+C). |
| Map cursors | `actions/mapmode/SelectAction.java` (`getCursor`), `actions/mapmode/DrawAction.java`, `tools/ImageProvider.java` (`getCursorImage`) | ported | - | The map paints JOSM's own cursor artwork instead of the system arrow: `resources/images/cursor/normal.svg` (32 px arrow, hot spot 3,2) or `crosshair.svg` (hot spot 10,10), with a `cursor/modifier/*.svg` overlay in the southeast corner (16 px, as JOSM's `ImageOverlay` draws its 16 px modifier icons). Select/move shows the dashed selection rectangle over empty space, the node or way marker over one, `_add` with Shift, `_add`/`_remove` with Ctrl depending on whether the target is selected, the move hand while dragging a primitive, the rotate/scale bases during those transform drags and the plain selection rectangle while rubber-banding; Draw shows the crosshair plus `joinnode`/`joinway` over a node or way; Lasso shows `rope` while the button is down. The cursor is painted as the last map layer (32 logical px, scaled by `pixels_per_point`) and the system cursor is hidden only over the map: the docks, menus and the map's floating controls keep it. A hidden or unfocused window paints none, and a headless screenshot only paints one when a script places the pointer (`cursor-at`, `cursor-mode`, `cursor-modifiers`). The artwork is JOSM's GPL content, like the toolbar icons. |
| Tag editing table | `gui/dialogs/properties/PropertiesDialog.java`, `gui/tagging` | ported | - | A full-width spreadsheet-style table with thin grid lines and `Tag`/`Value` headers; clicking a header sorts that column (again reverses it). Clearing a value to empty removes the tag, and every change stays one undoable core command per commit; presets are on F3. |
| Delete primitive | `actions/DeleteAction.java`, `actions/mapmode/DeleteAction.java`, `command/DeleteCommand.java` | ported | - | Basic delete; reference-aware semantics are the next slice. |
| Reference-aware delete | `command/DeleteCommand.java` (`delete`, `deleteWithReferences`) | ported | P1 | Nodes detach from ways, ways from relations, short ways and empty relations are deleted; Ctrl+Delete removes referrers too. |
| Extend way while drawing | `actions/mapmode/DrawAction.java` (`findNodeToContinueFrom`) | ported | P1 | With a way selected the draw tool continues from its first/last node and appends nodes to it. |
| Insert node into segment | `actions/mapmode/DrawAction.java` (`insertNodeIntoAllNearbySegments`) | ported | P1 | Insert tool: click a way segment to add a node (closed ways keep their closure). |
| Split way | `actions/SplitWayAction.java`, `command/SplitWayCommand.java` | ported | P1 | `P` splits the selected way at the selected nodes; all chunks are selected afterwards. |
| Combine ways | `actions/CombineWayAction.java` | ported | P1 | `C` joins the selected ways, merges non-conflicting tags and resolves relations. |
| Reverse way | `actions/ReverseWayAction.java` | ported | P1 | `R` reverses every selected way and applies JOSM's directional tag corrections. |
| Merge nodes | `actions/MergeNodesAction.java` | ported | P1 | `M` merges the selected nodes into the first one, rewriting way references and relation members. |
| Move whole selection | `actions/MoveAction.java`, `actions/MoveNodeAction.java` | ported | P2 | Dragging a selected node moves every selected node in one undoable `Move nodes` command. |
| Enter exact coordinates | `actions/MoveNodeAction.java`, `gui/dialogs/LatLonDialog.java` | ported | P2 | Edit → Clipboard → Move selection to coordinates: the first node lands exactly there, the rest keep their offset. |
| Delete way segment | `command/DeleteCommand.java` (`deleteWaySegment`) | ported | P2 | Shift-click a segment with the Delete tool: the way is shortened, opened or split in two. |
| Join node to way | `actions/JoinNodeWayAction.java` | ported | P2 | `J` joins the selected node to the nearest segment, `N` moves it onto the segment first; a selected way restricts the search. |
| Unglue / unjoin node | `actions/UnGlueAction.java`, `UnJoinNodeWayAction.java` | ported | P2 | `G` duplicates a shared node per way (or per repeat in one way), `Alt+J` disconnects nodes from a way without deleting them. |
| Duplicate selection | `actions/DuplicateAction.java` | ported | P2 | Ctrl+D pastes a copy of the selection without touching the clipboard. |
| Copy / paste | `actions/CopyAction.java`, `PasteAction.java`, `PasteTagsAction.java` | ported | P2 | Ctrl+C / Ctrl+V with a clipboard that carries referenced nodes and members and remaps ids on paste; Ctrl+Shift+V pastes just the clipboard's shared tags onto the selection as one undoable command. |
| Select all / invert / none | `actions/SelectAllAction.java`, `InvertSelectionAction.java`, `UnselectAllAction.java` | ported | P2 | Ctrl+A selects every live primitive, Ctrl+Shift+A inverts, Edit → Selection → Unselect all (or Esc) clears. |
| Lasso selection | `actions/mapmode/SelectLassoAction.java` | ported | P2 | Lasso tool: drag a polygon; nodes inside and ways fully inside are selected (Shift adds), testing only the polygon's bounding box through the spatial index. |
| Search / filter | `actions/search/SearchAction.java`, `gui/dialogs/SearchDialog.java` | ported | P3 | Ctrl+F dialog over the GUI's own search module: `type:` (node/way/relation/closed), `key=value`, `key!=value`, `key~regex`, `key!~regex`, `key`, `key=*`, `key=`, `key:contains`, value comparisons, numeric `id:`/`version:`/`changeset:`/`nodes:`/`ways:`/`relation:`/`members:`/`tags:` ranges and comparisons, `selected`, `modified`, `new`, `untagged`, `closed`, `user:`, `uid:`, `role:`, `inview`, `preset:"Name"` (a case-insensitive exact or unique partial name of the 914-entry preset catalogue, matched with the preset's tags, types and `match_expression`) and MapCSS selector clauses (`mapcss:"selector"` or a trailing `[selector]`, including class, attribute, pseudo-class and zoom-range selectors), with JOSM's right-associative `and`/`or`/`xor`, `-`/`!`/`not` and parentheses. The results panel lists type/id/name with per-type counts and replaces, adds or removes the selection, zooms to the matches, copies the ids or exports the list; a parse error is shown at its character position and the last ten expressions are kept as history. |
| Place search | `io/nominatim/NominatimGeocoder.java` | ported | P3 | View → Navigate → Go to place… searches Nominatim (`GET /search?format=jsonv2`) for a place, address or postcode, lists the results with their place type and centres the map on the clicked one. `ROSM_NOMINATIM_URL` points the client at a mirror; the parser and request building are tested offline. |
| Relation editor | `gui/dialogs/relation/GenericRelationEditor.java` | ported | P3 | Member table with add/remove/reorder/roles, drag-to-reorder, ordering variants (type/id/role, role/id, id, reverse), add by id even for undownloaded members (marked missing), one-request `/full` member download, parent-relation list, filter tokens and hover highlight with click-to-zoom; every action is one core command. |
| Relation list | `actions/relation/*`, `gui/dialogs/RelationListDialog.java` | ported | P3 | Edit → Selection → Relations… lists every relation with a filter, creates one from the selection with a suggested type and roles, opens the editor and offers per-row Duplicate/Delete plus the recent-relations list. |
| Tag presets | `actions/TaggingPresetSearchAction.java`, `gui/tagging` | ported | P3 | The full JOSM `defaultpresets.xml` (914 presets, 646 KB, vendored under `resources/data/`) is parsed lazily by `rosm_core::preset::xml`: nested `<group>`/`<item>`, reusable `<chunk>` fragments with `<reference>`, fixed `<key>` tags, form elements (`combo` with display values and editable entries, `multiselect`, `check`, `text`, `space`/`separator`, `label`), `<preset_link>`, `<link>`, the `optional`/`checkgroup` wrappers, JOSM's matching rules (types plus required/positive tag conditions) and search over name, group, tags and field values. Unknown elements are skipped and counted instead of failing, and the small builtin document is the fallback. The GUI loads the catalogue plus installed preset files (`ROSM_PRESETS_DIR`, else `ROSM_PRESETS`, else `~/.config/rosm/presets` and `~/.josm/presets`); F3 shows the real nested group tree, a preset with fields opens a form whose combos/checks/texts/multiselects edit the tags, and applying them tags the whole selection as one core command, only on primitives whose type the preset accepts (a relation in a mixed selection keeps its tags). Relation presets also carry their `<roles>` list (`key`, display text, member types, `regexp`, `requisite`, `count` and `member_expression`): the relation editor offers the roles of the matching preset as one-click chips for new members. The static built-in catalog stays for the validator's relation roles. The catalogue audit and the unported JOSM semantics are in `rust/PRESETS.md`. |
| Tag autocompletion / recent tags | `gui/dialogs/properties/RecentTagCollection.java`, `TagEditHelper.java` | ported | P3 | Key and value completion while editing, from three sources: a bounded, lazily refreshed index of the active layer's tag keys and values with usage counts, the preset catalogue's keys and combo values, and the recently used tags. Suggestions rank prefix matches before substring matches, then by count, capped at ten; Up/Down/Enter/Tab/Esc drive the list and typing is never blocked. With several objects selected the suggestions cover all of them and an accepted key/value applies as one undo step. Recents (24) and an on/off preference live in the config file; the "Recent:" chips still apply a remembered tag. See `docs/tag-autocomplete.png`. |
| Multi-selection tag editing | `gui/dialogs/properties/PropertiesDialog.java` | ported | P3 | Union of keys across the selection, intersection shown as a common value; each edit is one core command. |
| Extrude segment | `actions/mapmode/ExtrudeAction.java` | ported | P3 | Extrude tool: hovering highlights the extrudable segment; dragging inserts two offset nodes, turning a line into a rectangle (a single segment becomes a closed area). Holding Shift locks the offset to 90° to the segment. |
| Improve way accuracy | `actions/mapmode/ImproveWayAccuracyAction.java` | ported | P3 | Accuracy tool: drag a way node to place it exactly, snapping to nearby nodes and segments; clicking a segment inserts a node there. While W is active a palette offers the improve-geometry actions (align in circle/line, distribute, orthogonalize, mirror, create circle) through the same command registry as the menus, so their enablement matches. |
| Parallel way | `actions/mapmode/ParallelWayAction.java` | ported | P3 | Parallel tool: drag a way sideways to create an offset copy with cloned nodes and the same tags. |
| Follow line | `actions/FollowLineAction.java` | ported | P3 | Shift+F while drawing: the selected open way is appended to the draft from the shared endpoint, so a line can share another line's nodes. |
| Align in line / circle | `actions/AlignInLineAction.java`, `AlignInCircleAction.java` | ported | P3 | Nodes-only case: `L` puts the selected nodes on the line through the two most distant ones, `Shift+L` spreads them evenly on a circle around their centroid. |
| Create circle | `actions/CreateCircleAction.java` | ported | P3 | Shift+O: two nodes give a diameter circle, three a circumcircle; the nodes stay and new nodes fill the arcs (replaces the way's nodes when one way is selected). |
| Orthogonalize shape | `actions/OrthogonalizeAction.java` | ported | P3 | `Q`: JOSM's algorithm — a best-fit heading is computed across the selected ways, each horizontal/vertical node chain is averaged in the rotated frame, then it rotates back; closed ways and shared nodes are handled, up to two selected nodes fix the direction (or one node is moved to its right-angle position), and more than two nodes without ways are squared as one ring. One undoable command. |
| Simplify way | `actions/SimplifyWayAction.java` | ported | P3 | Shift+Y opens the maximum-error dialog; Douglas-Peucker keeps tagged, shared and repeated nodes and deletes the nodes it drops. |
| Mirror / rotate / scale | `actions/MirrorAction.java`, `RotateCommand.java`, `ScaleCommand.java` | ported | P3 | Shift+M mirrors the selection east-west; with the Select tool Shift-drag rotates and Alt-drag scales the selection around its centre, each as one undoable command. |
| Distribute nodes | `actions/DistributeAction.java` | ported | P3 | Shift+B: three or more nodes are spread evenly between the two furthest ones; one way with at most two of its nodes distributes its nodes along the way. |
| Create multipolygon | `actions/CreateMultipolygonAction.java` | ported | P3 | Ctrl+B turns the selected closed ways into one `type=multipolygon` relation: roles by ring nesting, outer-way tags move to the relation (conflicting and linear tags stay). |
| Join areas | `actions/JoinAreasAction.java` | ported | P3 | Shift+J joins the selected closed ways/multipolygons into their union: shared segments cancel, rings are assembled and nested into outer/inner members. Ways must share whole segments or nodes; crossings are not split yet. |
| Split / join way at node | `actions/JoinNodeWayAction.java`, `mapmode/SplitMode.java` | ported | P3 | Split tool: click a node in the middle of an open way, or click a segment to insert a node and split there; a selected way wins when several use the node, closed ways are refused like JOSM. Joining is the `J`/`N` actions. |
| History dialog | `gui/dialogs/CommandStackDialog.java` | ported | P3 | Alt+Shift+O lists every command; clicking one undoes it and everything after it, or redoes it and everything before it. |
| Object history / reverter | `gui/history/*`, `io/OsmServerHistoryReader.java` | ported | P3 | Ctrl+H opens the history of the selected primitive: `GET /{type}/{id}/history` is parsed by `rosm_core::api::gui::parse_history` into every version (tags, geometry, user, changeset, deleted flag). The window lists the versions, compares two of them (tag table with reference/selected columns and a geometry summary) and reverts to the selected one as one undoable command: tags and position/node list/member list are restored, a deleted version deletes the primitive, and a version whose references are missing from the data is refused with a message. The primitive keeps its current server version, so a revert uploads as a normal modification. |
| Multiple data layers | `gui/dialogs/layer/LayerListDialog.java`, `actions/MergeLayerAction.java` | ported | P4 | The Layers section at the top of the right dock lists every layer as exactly one row: a visibility checkbox, a small type icon (data, imagery, GPX, notes), the name and the active-layer highlight, with no per-type child lines. A right-click menu offers Rename (kept in the layer, the session and the autosave manifest), Duplicate (a deep copy of a data layer as "<name> (copy)" with its own undo history; data layers only), Save to file (the system file selector; `.osm`/`.xml` are written as XML and `.pbf` as PBF; data layers only), Show or hide, Zoom to layer data (the layer's bounds; disabled when empty), Info (per-type counts, source, bounds and extent, plus the imagery adjustment/offset controls and the GPX conversion) and Delete layer (confirmed for a non-empty modified data layer). `+ Data` adds an empty layer and the open dialog adds a file as a new one. Each data layer has its own data set and undo stack (the active one is swapped into the app), and every visible layer is drawn. Merging follows JOSM's `DataSetMerger` rules as one undoable step: newer versions win, untouched targets take the source, unsaved primitives get fresh ids or match an equal unsaved one, way/relation references are rewritten, and conflicting primitives keep the active layer's version (they are counted in the status line) before the source layer is removed. The dock list is ordered (drag a row or Move up/down, Ctrl+Shift+Up/Down): the top row draws on top, a click picks the topmost data layer's object, and the order is saved in the session without touching the undo history or a layer's dirty flag. |
| Data browser | `gui/dialogs/layer/LayerListDialog.java` | ported | P4 | The optional Data browser section of the right dock (nodes, ways and relations) with per-section scrolling and click-to-select. It is hidden by default because it is not useful at real data volumes: View → Panels → Dock sections → Data browser toggles it, and the choice is persisted in the config file. The dock order is Layers, Tags, Data browser, Changesets, Notes, Validator; every section is collapsible. Hiding the browser leaves the layer list, node/way toggles, map and tag inspector fully usable. |
| Audio/photo mapping | `gui/layer/geoimage/*`, `data/gpx/GpxImageCorrelation.java`, `io/audio/*` | partial | P4 | File → Photos/audio… imports geotagged JPEG photos (a minimal EXIF reader for GPS latitude/longitude and DateTimeOriginal/GPS time), WAV files (duration and a `LIST/INFO` date) and other audio formats, with the time falling back to a timestamp in the file name or the modification time. Photo thumbnails are decoded and drawn in the list and on the map; clicking a photo marker (or Show) opens the photo viewer with time, position and Previous/Next navigation. Audio markers keep their position, time and duration, and the audio window plays them through the external player (`paplay` for WAV/FLAC/OGG, `aplay` for WAV), with Play/Pause/Stop, seek, Prev/Next, a sync offset, a clock and a play head that follows the GPX track. Remaining gap: the external players cannot start mid-file, so a seek moves the clock and play head but not the sound; there is no waveform display, volume mixer or recording, and MP3/M4A/Opus need a decoder the players do not have (they are rejected with a message). Markers are drawn on the map (photos cyan, audio magenta) and can be clicked; "Correlate with GPX" interpolates each timed entry along the first visible GPX track by time (the `GpxImageCorrelation` idea in reduced form) and places files without their own position on the track. |
| GPX / imagery layers | `actions/AddImageryLayerAction.java`, `data/gpx` | ported | P4 | The Layers section lists imagery and GPX layers as one row each (visibility checkbox, type icon, name, right-click menu). Imagery is a slippy `{z}/{x}/{y}` tile URL (with `{s}` subdomains), a WMS source (base URL plus layers/styles/format/version and an `EPSG:3857` or `EPSG:4326` CRS, built into a per-tile `GetMap` request) or a generic template (`{bbox}` or `{minx}`/`{miny}`/`{maxx}`/`{maxy}`, plus `{width}`, `{height}`, `{proj}`), fetched on demand (4 per frame, with a further frame requested while tiles are missing) under an identifying `User-Agent` and cached as textures beneath the data; the add dialog lists the built-in services (OSM, CyclOSM, Humanitarian, OpenTopoMap, OSM France, Esri imagery) and reads JOSM imagery XML from `ROSM_IMAGERY`, else `~/.config/rosm/imagery.xml` and `~/.josm/imagery.xml`. A failed tile shows its URL and error in the layer's Info window with a Retry tiles button. Each imagery layer has opacity, brightness, contrast and gamma sliders in its Info window (the adjustment is baked into the cached texture without refetching). Each imagery layer also carries an alignment offset in metres east/north, adjusted there with arrow buttons (1 m, 10 m with Shift) and Reset: Ctrl+drag on the map moves only the topmost visible imagery layer, right-drag still pans, and the offset is applied to tile placement (never the cache key, so cached tiles are reused) and saved in the session. GPX import (`rosm_core::gpx`) draws tracks, routes and waypoints over it. |
| Download from OSM | `actions/DownloadAction.java`, `DownloadOsmInViewAction.java` | ported | P4 | File → Download from OSM…: an overview map shows OSM tiles (through the imagery layer) with the current view's bounding box selected on top; drag the box to move it, its corners to resize it, drag empty map to replace it with a new box, Alt-drag to pan and the wheel to zoom. The live readout shows width, height and area in square degrees; a box over the OSM API's 0.25-square-degree limit is warned about and needs a second Download to confirm. `Use current view` refills the box, and the download merges the result into the document as one undoable step. The dialog preselects the current view when the active layer has data, and otherwise reopens on the last downloaded area (persisted in the config, falling back to the data bounds or the current view), and each layer keeps a list of downloaded rectangles: the map hatches only the area outside their union, the list is saved in the session, and every download path (dialog, quick view, object, download along, update, referrers, remote control) records its area. The toolbar down-arrow downloads the current view directly and refuses an oversized view. Neither path pans or zooms the viewport to fit the result (Fit stays manual). Anonymous downloads work, a token is sent when configured. |
| Upload to OSM | `actions/upload/UploadAction.java` | ported | P4 | File → Upload changes… (or the toolbar up-arrow, enabled only while changes are pending): changeset comment/source tags, an osmChange diff of creates/modifies/deletes, and the diffResult applied as one undoable step (new ids remapped). The diff can go into a new changeset (created from the tags and closed on success) or into an existing open changeset of the user picked from the changeset manager (or typed by id): that changeset stays open, keeps its tags, and every primitive carries its id. The dialog also offers "Upload selection only" (and File → Upload selection…) to send just the selected primitives and the members they reference. Needs a token from `ROSM_OSM_TOKEN`/`ROSM_OSM_TOKEN_FILE` or the OAuth flow in Settings (the token is persisted across sessions; a local listener on the redirect URI captures the authorization code); a missing token is a dialog message. |
| Conflict resolution | `gui/conflict/*`, `gui/dialogs/ConflictDialog.java` | ported | P4 | A 409 keeps the changeset open and opens the merge window: every conflicting primitive keeps three versions (mine, the server's from a fresh GET, and the merged result). The merged default follows JOSM's rules: my changed tags win, server-only tags are taken over, way nodes and relation members are merged, and a server deletion is a delete-vs-modify conflict. Per primitive: keep mine, keep theirs (full replace) or use merged, plus per-tag, per-geometry and per-member overrides; each decision applies immediately through the undo stack (one step) and marks the entry resolved. "Apply to all identical cases", an unresolved-only filter and Next/Previous navigate; the upload is blocked while conflicts remain, then retries in the same changeset, and a second 409 reopens the window with the fresh state. |
| Validator | `actions/ValidateAction.java`, `data/validation/*`, `gui/dialogs/validator` | ported | P4 | Edit → Tools → Validator… runs `rosm_core::validation` over the data: duplicated nodes/ways/relations, duplicated way nodes, self-intersecting ways, long segments, direction nodes, missing `name:*` translations, barriers and entrances, ways ending on areas, lane tags, public transport routes, overlapping ways, unconnected ways, sharp angles, unclosed ways, untagged/unconnected nodes and untagged/empty/one-node ways (ported from the checks in `rust/app/src/validate`), crossing ways, conditional keys, similarly named ways and highways, multipolygon members/rings/roles, almost-right-angle buildings, power lines (support tags, bad connections, long spans, ref numbering, line type), turn restrictions, addresses (house numbers without a street, duplicates, `associatedStreet` relations), coastlines, cycles in directional waterway networks, wrongly ordered coastline/land ways, connectivity relations, and empty relations or circular relation dependencies, relation member roles against the minimal preset catalog (unknown/empty roles, missing or surplus role members, accepted member types and simple member expressions), opening hours syntax (a hand port of the OpeningHoursParser grammar with JOSM's prettify check and a tag fix), internet tags (URL and e-mail syntax checks; the online reachability check is an online service and stays out), plus the MapCSS tag checker over the JOSM validator stylesheets (`rust/gui/src/mapcss`, a port of the MapCSS parser/evaluator in `rust/app`). The list shows severity and test; clicking an entry selects its primitive. Errors that can be repaired offer a Fix button, the first fixable row of each class also offers Fix all of this class, and Fix all repairs every repairable entry; the window summarizes the fixed and skipped counts. Fixers cover closing a way, merging duplicated nodes (tags unioned with conflict rules, relation member order preserved), deleting empty/one-node ways and unconnected untagged nodes with blank/source/watch/created_by keys, deleting duplicate ways/relations (including ways with identical nodes and subset tags), deleting a contained duplicate building outline, removing a repeated way node or relation member, reversing a coastline way, and the MapCSS checker's own `fixAdd`/`fixRemove`/`fixChangeKey`/`fixDeleteObject` instructions (adding, removing or renaming a tag, or deleting the object). Each fix is one undoable `rosm-core` command; a fix whose primitive is gone or that conflicts with an earlier fix in the same batch is skipped with a message. Nodes at one position with different tags, ways at one position with conflicting tags, untagged ways with geometry, untagged nodes with note/comment/description/fixme, unconnected way end nodes, overlapping linear ways and building outlines that cross each other (only a fully contained building gets the outline fix) stay report-only. |
| Remote control | `io/remotecontrol/*`, `gui/preferences/remotecontrol` | ported | P4 | View → Remote control… starts a loopback-only HTTP endpoint (default port 8111) that accepts the documented commands: `load_and_zoom` (downloads the bbox through the OSM API, merges it as one undoable step, selects and frames), `zoom`, `import` (plain or gzip OSM XML/PBF from an `http(s)` URL as a new layer), `load_object`, `add_node`, `imagery`, `select`, `features` and `version`. Every request asks first with Allow once / Always for this feature / Deny; "Always" is saved per feature in `[remote] allow` and can be revoked in Preferences. The listener binds 127.0.0.1 only; queries, coordinates, ids and the 0.25-square-degree download cap are validated, imports reject non-HTTP URLs and are capped at 64 MiB, malformed requests answer 400 and denied ones 403. |
| Notes | `actions/DownloadNotesInViewAction.java`, `gui/dialogs/NotesDialog.java` | ported | P4 | File → Notes… and the Notes dock download `GET /notes?bbox=…` for the view or a box dragged on the map (limit capped at 10,000, closed-note days, gzip and JSON handled, paging by splitting a full box, a clear message when the server refuses the area). The notes layer keeps its own downloaded bounds; open notes draw as amber circles and closed ones as grey squares, and a map click selects a marker. The dock filters All/Open/Closed/Mine/Commented by me (the user name comes from Preferences), searches comment text and authors, shows each note's age and offers Zoom and Details. The detail window lists the id, status and every comment with author and date; with a token it comments, resolves and reopens (`POST /notes/{id}/comment|close|reopen`) and Reload refetches `GET /notes/{id}`. The Note tool and the window create notes. |
| Changeset manager | `actions/ChangesetManagerToggleAction.java`, `gui/dialogs/changeset` | ported | P4 | File → Changeset manager…: load a changeset by id or osm.org URL and read its full tags, open/closed state, created/closed times, bounds and discussion; its objects are listed grouped by node/way/relation with their tags, and clicking one that is in the edited data selects and zooms to it. Search lists changesets by user, uid, open/closed state, inclusive created date range and the current view bbox, or "Mine" for the configured OSM user (`GET /changesets`), newest first and paged (id, state, user, created/closed, size, bounds and comment per row). A comment can be posted, the loaded changeset's tags set or removed (`PUT /changeset/{id}`), an open one closed after a confirmation showing its size, opened on osm.org, and its contents merged into the edited data as one undoable step or downloaded as a new layer. |
| Session save / load | `actions/SessionSaveAction.java`, `SessionLoadAction.java` | ported | P4 | File → Session…: a small text file with the open OSM data layers, their sources and names, active layer, map centre/zoom, theme, layer visibility, GPX layer paths/names and imagery URLs/names; loading reopens the layers and restores all of it. The undo history and unsaved edits are not part of a session. |
| Autosave and crash recovery | `gui/autosave`, `gui/PreferenceDialog`, `JOSM's autosave directory` | ported | - | Modified data layers are snapshotted every five minutes (configurable 1–120 min) to `~/.local/share/rosm/autosave` (`ROSM_AUTOSAVE_DIR` overrides): one OSM XML file per layer plus a manifest with file, time, layer name and source. A background thread writes so the UI never blocks; unchanged layer revisions are skipped and a save/discard deletes the files. At startup leftover snapshots open the recovery dialog (name, age, source; Recover selected / Discard all / Later) and recover into normal dirty layers. A source file written after the snapshot marks that entry as already saved and it is dropped automatically. |
| Session restore | `actions/SessionSaveAction.java`, JOSM's session restore | ported | - | On exit the open data layers, sources, active layer and viewport are remembered in `~/.config/rosm/session.rosmsession` (`ROSM_SESSION_FILE` overrides). Starting without a file argument follows Preferences → Backup: Always restores silently, Ask shows the Restore / Not now prompt (the default), Never ignores it. A start with a file argument skips the session prompt; crash recovery still applies. |

## Gap sweep 2026-12-08

The table below walks the user-facing pieces of
`/home/jekader/code/josm/src/org/openstreetmap/josm/gui` (menu windows,
toggle dialogs, modal dialogs, map modes and preference tabs) and compares
each one with this file. Internal helpers (widgets, table models, renderers,
progress dialogs) are grouped into the window they serve.

Status: **ported** works in `rosm-gui`; **partial** exists in a reduced form
(the note says what is missing); **missing** has no ROSM counterpart yet.
Priority is for the next slices: **P1** next, **P2** after that, **P3** later,
**P4** long term or out of scope.

The 2026-12-09 follow-up finished the P3 remainder of the sweep: the offline
help browser, the two web-link actions, photo thumbnails with a viewer and the
rotated engineering grid. Audio playback through the system players, the
play head drag mode and the audio preferences followed; the rows below name
what is still out of scope (waveform, recording, MP3 decoding).

| JOSM piece | Status | Priority | Note |
| --- | --- | --- | --- |
| `MainFrame`, `MainMenu`, `MapFrame` | partial | P2 | The docked shell, menu bar, toolbar and status bar exist. This sweep added the Note tool, Copy coordinates/server URLs, Download primitive, Update data and the extra AutoScale modes, but several JOSM menu entries remain absent (see the action rows below). |
| Right dock collapse | `actions/DialogsToggleAction.java` | ported | - | Closing the right dock (its `×`, View → Panels → Right dock, or the Display preference) collapses it into a slim "Dock" tab on the right edge; clicking the tab reopens it. The toolbar has no dedicated dock toggle. |
| `gui/preferences/PreferenceDialog` | partial | P2 | Edit → Tools → Preferences (F12) is a tabbed modal with Display, Map style, Presets, Imagery, Projection, Server, Remote control, Shortcuts, Validator, Plugins, Backup and Advanced, plus tab search. |
| `preferences/display/DisplayPreference` | partial | P2 | The Display tab has the theme preference (System/Light/Dark), node/way visibility, dock-section toggles, map background and selection colours (hex, with reset), a lat/lon grid toggle and spacing, the interface scale and the body font size. A language selector is stored, but only the English shell strings are bundled. |
| `preferences/projection/ProjectionPreference` | partial | P2 | Preferences → Projection switches the viewport between spherical Mercator (EPSG:3857) and WGS84 (EPSG:4326); the choice persists and restores. There is no custom EPSG entry or projection parameter editing. |
| `preferences/map/MapPaintPreference` | ported | - | The Map style window stacks the enabled styles bottom-first with per-style toggles and Up/Down ordering; the whole stack and its order persist in `[map.styles]` and every enabled stylesheet is overlaid per primitive. |
| `preferences/map/TaggingPresetPreference` | ported | - | Preferences → Presets lists the built-in catalogue and every loaded preset file with its preset count, error and conflict notes, shows the preset directory (`ROSM_PRESETS_DIR`, default `~/.config/rosm/presets`) with an Open folder button, reloads the directory on demand without a restart and imports a JOSM preset XML file. A custom preset with the same derived id (group path, name and types) as a loaded one is renamed `(custom)` unless the item says `override="true"`, which replaces the loaded preset; the rule and the id are documented in `rust/PRESETS.md`. |
| `preferences/server/ServerAccessPreference` | ported | - | Preferences → Server has the API endpoint and token status, the OAuth2 flow, basic per-user authentication with a user name and password, the Overpass interpreter URL, and HTTP proxy host/port/credentials/no-proxy list; all of it persists in the `[server]` and `[oauth]` settings tables. |
| `preferences/imagery/ImageryPreference` | ported | - | Preferences → Imagery lists every built-in and installed provider, turns providers on/off for the Add imagery dialog, adds one directly, loads it by default at startup, and sets the per-layer tile cache bound (with Clear). |
| `preferences/remotecontrol/RemoteControlPreference` | ported | - | The Preferences Remote control tab has the enable/port controls, persists the port, an auto-start choice and the "always allowed" feature list in the `[remote]` settings table, starts the listener on load when auto-start is on, and lets each permanent permission be revoked. |
| `preferences/validator/ValidatorPreference` | ported | - | Preferences → Validator switches every check on or off, overrides each check's error/warning/other severity, and enables or disables the twelve MapCSS tag-checker stylesheets; all choices persist and apply to the next run. |
| `preferences/plugins/PluginPreference` | ported | - | Preferences → Plugins lists built-in and WASM plugins with name, description and an enabled checkbox, plus the plugin directory and any modules skipped at load. Choices persist in the `[plugins]` table and are applied at the next start or immediately with Reload plugins; the tab marks a pending start/stop, shows each disk module's SHA-256, and disables an untrusted module with its reason and a **Trust this build** button that writes the `[plugin_trust]` allow-list. The list is driven by the registry, so a new built-in or dropped-in guest appears without UI changes. |
| `preferences/shortcut/ShortcutPreference` | ported | - | Preferences → Shortcuts filters the commands, records a new key combination per command, rejects conflicts, resets one or all, and persists the overrides; the menus, Help window and key handling use the new bindings. |
| `preferences/advanced/AdvancedPreference` | ported | - | The Advanced tab reports the config paths and effective values, saves the configuration and edits the raw config file as text; Apply validates, writes with private permissions and reloads every setting, and a rejected file changes nothing. |
| `preferences/ToolbarPreferences` | ported | - | View → Panels → Toolbar… (Ctrl+Alt+T) lists every toolbar button with show/hide checkboxes and Up/Down ordering, resets to the default, and the order and hidden set persist and drive the rendered toolbar. |
| `preferences/audio/AudioPreference` | partial | P4 | Preferences → Audio lists the detected players (`paplay`/`aplay` with their paths), lets one be chosen, and sets the default sync offset and the play-head colour; the values persist in the `[audio]` settings table and apply to the audio window and the map. Remaining gap: no volume mixer, no per-format decoder choice and no equalizer. |
| `preferences/display/LanguagePreference`, `LafPreference`, `GridPreference` | partial | P3 | The Display tab covers the grid (latitude/longitude or the projected engineering grid with its metre spacing and rotation), interface scale and the stored language choice; only English strings ship, so `LanguagePreference` is still reduced. |
| `map/BackupPreference` | ported | - | Preferences → Backup sets autosave on/off, the interval in minutes, shows the autosave directory and has Save now; it also chooses the session restore policy (Always / Ask / Never) and shows the session file path. The values persist in `[backup]`. |
| `gui/dialogs/SearchDialog` | ported | - | Ctrl+F with the JOSM search grammar (tags, regex, boolean precedence, types, numeric ranges, area selectors, presets and MapCSS selector clauses), a results panel with per-type counts and selection/zoom/copy/export actions, an inline parse error at its position and a ten-entry expression history. |
| `gui/dialogs/FilterDialog` | ported | - | Alt+Shift+F edits a table of JOSM search expressions with enable, hide/disable, inverse, ordering and persistence, plus JOSM's `Ctrl+Alt+E`/`Ctrl+Alt+H` multikey actions (the next row number toggles enable/hiding, pressing the shortcut again repeats). Hidden ways hide untagged nodes, hidden multipolygons hide their untagged member ways, show-only filters keep the members of a visible multipolygon and the nodes of a visible way, and filtered primitives are deselected. |
| `gui/dialogs/properties/PropertiesDialog` | ported | - | Spreadsheet tag editor, multi-selection editing, presets and completion. |
| `gui/dialogs/relation/GenericRelationEditor` | ported | - | Members, roles, presets and reordering work: drag rows, order by type/id/role, role/id, id or reverse, add by id even when the object is not downloaded (marked missing), add the selection with preset-suggested roles numbered for routes, filter with JOSM-style tokens, hover a row to highlight it on the map (click selects and zooms), jump to parent relations, and download missing members in one `/full` request that reports what could not be fetched. A collapsible relation tree expands nested relations and marks missing members, Select members selects the whole relation, Zoom to relation frames its downloaded members, Edit relation tags hands the relation to the Tags inspector; the relation list can filter to relations containing the current selection. |
| `gui/dialogs/RelationListDialog` | ported | - | Filterable relation list, create from selection, open editor. |
| `gui/dialogs/CommandStackDialog` | ported | - | Alt+Shift+O history with jump-to-command. |
| `gui/history/HistoryBrowser` | ported | - | Object history, version comparison and revert. |
| `gui/dialogs/ConflictDialog`, `ConflictResolutionDialog` | ported | - | Per-tag, geometry and relation-member resolution on a 409, then retry. |
| `gui/dialogs/validator/ValidatorDialog` | ported | - | Error/warning list, selection and fixes. |
| `gui/dialogs/validator/ValidatorListManagementDialog` | ported | - | Edit → Tools → Validator list management opens the ignore list and the same per-test enable/severity and tag-checker switches as Preferences → Validator; the Validator window's Ignore button adds the clicked error and removes it from later runs, and the list persists in the config file. |
| `gui/dialogs/changeset/ChangesetCacheManager` | ported | - | Load/search changesets, tags, discussion, contents and merge. |
| `gui/dialogs/NotesDialog` | ported | - | Download, filter, create, comment, close and reopen notes. |
| `gui/dialogs/layer/LayerListDialog` | ported | - | One row per data/imagery/GPX/notes layer with a visibility checkbox, type icon and active highlight; a right-click menu renames, duplicates, saves, zooms, shows the Info window and deletes, and the dock sections stay. |
| `gui/dialogs/InspectPrimitiveDialog`, `actions/InfoAction` | ported | - | Ctrl+I or View → Data → Advanced info lists every selected primitive's metadata, coordinates/node list/members and sorted tags, with Copy. |
| `gui/dialogs/SelectionListDialog` | ported | - | Alt+Shift+T lists the selection with per-row Zoom/remove, Zoom to selection, Clear and Close. |
| `gui/dialogs/UserListDialog` | ported | - | Edit → Selection → Users lists every distinct last editor with uid, node/way/relation counts and the newest timestamp, filters by name or uid, and Select selects all objects that user last edited. |
| `gui/dialogs/MinimapDialog` | ported | P2 | View → Panels → Minimap shows the document (or the union of the data and the current view) with every way and the viewport rectangle; clicking or dragging centres the map there. |
| `gui/dialogs/MenuItemSearchDialog` | ported | - | Help → Search menu items (Ctrl+Alt+F) filters every menu command and shell window by words or shortcut, with an arrow-key/Enter list that runs the highlighted entry. |
| `gui/dialogs/MapPaintDialog` | ported | - | The Map style window lists the enabled styles bottom-first with enable/disable checkboxes and Up/Down ordering, the available catalog and the active style's settings panel. |
| `gui/help/HelpBrowser` | ported | - | Help → Help (F1) opens an offline help browser with ten bundled topics, a topic list, a title/body search field and a small Markdown renderer for headings, bullets, numbered steps, emphasis and inline code. It does not fetch the JOSM wiki (no web engine); the footer points at the wiki for the complete manual. |
| `gui/bugreport/BugReportDialog` | missing | P4 | No bug-report window. |
| `gui/download/DownloadDialog` | ported | - | Tabbed download modal with slippy map, places and coordinates/bookmarks. The slippy map pans on a plain drag and zooms on the wheel; Shift+drag draws a new bounding box, a corner handle resizes it and Alt+drag inside the box moves it. A successful download frames the downloaded area on the main map (also from the toolbar's download-this-view action). |
| `gui/io/UploadDialog` | ported | - | Comment/source tags and osmChange upload work, and File → Upload selection sends only the selected primitives plus the members they reference. The dialog shows a per-object created/modified/deleted summary by node/way/relation and offers Single request, Chunked (configurable size) and Individual-object strategies, with dependent creates/deletes ordered safely; the choice persists. The target is either a new changeset (from the tags) or an existing open changeset of the user (picked from the manager or typed), remembered across openings; an existing target keeps its tags and stays open. |
| `gui/io/CloseChangesetDialog` | ported | P2 | File → Close changeset… loads a changeset by id, finds a user's open changesets, shows its tags/count/creation and closes it; the changeset manager can close one too. |
| `gui/io/RecentlyOpenedFilesMenu` | ported | P2 | File → Open recent lists the last ten opened OSM files (newest first), reopens one and persists the list in the config file, with Clear recent. |
| `gui/io/SaveLayersDialog` | ported | - | File → Save layers lists every data layer with a per-layer checkbox and target path (prefilled from its source), validates all paths before writing, saves each selected layer and clears that layer's dirty flag. |
| `gui/dialogs/LatLonDialog` | ported | - | Edit → Clipboard → Move selection to coordinates. |
| `gui/dialogs/PropertiesMembershipChoiceDialog` | ported | - | Delete from relations offers Delete anyway (remove the objects and their members) or Remove from relations only (keep the objects, drop the memberships through one undoable `detach_from_relations` command), alongside Cancel. |
| `gui/dialogs/DeleteFromRelationConfirmationDialog` | ported | - | Deleting a selected object or clicking Delete on one that is still in relations opens Delete from relations, which lists every referring relation by id and name and removes the members only after Delete anyway; Ctrl+Delete still cascades through references without asking. |
| `actions/mapmode/SelectAction` | ported | - | Click/shift select, repeated-click cycling through overlapping objects, drag move, rotate and scale, rubber-band box selection, right-drag pan and middle-click properties; one combined mode with `MoveAction`. |
| `actions/mapmode/DrawAction` | ported | - | One Add mode: nodes, ways, snapping, closing, extension, nearest-point insertion and node-continuation decision. |
| `actions/mapmode/DeleteAction` | ported | - | Click delete, segment delete, referrer delete. |
| `actions/mapmode/ExtrudeAction` | ported | - | Segment extrusion into a rectangle, with hover highlighting and a Shift 90° lock. |
| `buildings_tools/BuildingsToolsPlugin` | ported | - | The bundled WASM guest "Buildings tools" (map mode `buildings`, shortcut `B`): drag one wall and click the opposite side, two-click rectangle aligned to a selected way or screen axes, fixed-width mode with a negative width flipping the side, length snap, circle mode (Alt+Z/Alt+R, 16-32 node ring, width as diameter), big-buildings mode (Shift on the second click treats the wall as the diagonal and skips the depth click), a crosshair rotated to the wall (`cursor_angle`), configurable tags, auto-select with optional replacement, and Escape cancelling a half-drawn building. Its options (`tags`, `width`, `length_step`, `shape`, `big_buildings`, `auto_select`, `auto_select_replace`) are edited in Settings → Plugins. |
| `actions/mapmode/ImproveWayAccuracyAction` | ported | - | Accuracy tool with snapping. |
| `actions/mapmode/ParallelWayAction` | ported | - | Offset copy. |
| `actions/mapmode/SplitMode` | ported | - | Split at node or segment. |
| `actions/mapmode/SelectLassoAction` | ported | - | Lasso selection. |
| `actions/mapmode/ZoomAction` | ported | - | Zoom tool: drag a box and the viewport frames it; tiny boxes are ignored like JOSM. |
| `actions/mapmode/AddNoteAction` | ported | - | The Note tool places a new note at the clicked position, centres the map there and opens the Notes window with the position remembered; the window can still create one at the map centre. |
| `actions/mapmode/PlayHeadDragMode` | ported | - | The Play head tool (tool strip, `tool playhead` in scripts, and Set position on map in the audio window) maps a click or drag on the map to the nearest point of the active GPX track and seeks the audio clock there, clamped to the recording; Esc restores the position captured on press. The play position is ephemeral and never touches the edit history. The status bar names the tool and the new position. The sound itself cannot seek because the external players cannot start mid-file. |
| `actions/ZoomInAction`, `ZoomOutAction` | ported | - | View → Zoom → Zoom in/out and `+`/`-` (plain `=` also zooms in), around the viewport centre. |
| `actions/AutoScaleAction` | ported | - | F fits the data and `3` the selection; View → Zoom → Zoom to layer/download/conflict/problem (`2`, `5`, `4`, `6`) frame the active layer, the remembered download areas (newest first), the first conflict and the selected validator problem, and `8`/`9` undo/redo the last zoom actions. Wheel gestures (coalesced per gesture) and pan drags push one history entry each. |
| `actions/MapMover`, `MapScaler` (select-mode modifiers) | ported | - | Right-drag pans; Shift/Alt drag rotates/scales the selection. |
| `View → Wireframe`, `Tiled render`, `Hatch area outside download` | missing | P4 | Rendering experiments, not needed for editing parity. |
| `View → Grid` (`GridPreference`, grid actions) | ported | - | View → Grid → Grid draws either a latitude/longitude grid or JOSM's projected engineering grid: constant east/north lines at a spacing in metres, thinned on screen, rotated by an angle and anchored at the configured origin. View → Grid → Align grid rotation to selection derives the angle from one selected way or two selected nodes (`AlignGridRotationAction`); Preferences → Display edits both variants. All of it persists in `[display]`. |
| `View → Panels → Fullscreen` | ported | - | View → Panels → Fullscreen (F11) toggles the window's fullscreen state and reports it in the status bar. |
| `View → Navigate → Jump to position` | ported | - | View → Navigate → Jump to position (Ctrl+J) validates and centres the map on a latitude/longitude while keeping the zoom, prefilled from the cursor or the map centre. |
| `View → Info / History info` web links | ported | - | View → Data → Advanced info (web) (Ctrl+Shift+I) opens the osm.org page of every saved selected primitive (at most ten) and the selected note; with no selection it opens the current map location. View → Data → History (web) (Ctrl+Shift+H) opens the `/{type}/{id}/history` page. The system browser is launched through `xdg-open`/`open`/`cmd start`, and `ROSM_OSM_BROWSE_URL` redirects the base URL. |
| `Edit → Delete → Purge` | ported | - | Edit → Delete → Purge (Ctrl+Alt+P) removes every deleted primitive from the data set as one undoable `rosm_core::Editor::purge` command and reports the count. |
| `Edit → Clipboard → Copy coordinates`, `Copy URL` | ported | - | Edit → Clipboard → Copy coordinates (Ctrl+Shift+C) writes one JOSM decimal-degrees `lat, lon` line per selected node; Edit → Clipboard → Copy server URLs (Ctrl+Shift+U) writes an osm.org browse URL per selected saved primitive plus the selected note. |
| `Edit → Clipboard → Paste at source` | ported | - | Edit → Clipboard → Paste at source (Ctrl+Alt+V) inserts the clipboard at the coordinates it was copied from, while plain Paste still follows the pointer. |
| `Edit → Merge`, `Merge selection` | ported | - | Layer merge and Edit → Geometry → Merge selection… (`Ctrl+Shift+M`) coexist: the latter copies the selected primitives and the objects they reference into a chosen other data layer as one undoable merge, leaving the source layer untouched. |
| `File → Download along way`, `Download primitive`, `Update data` | ported | - | File → Download primitive opens the modal on its primitive tab prefilled from a single selected object, File → Update data re-downloads the active layer's area without moving the view, and File → Download along way… buffers the selected ways by a metre distance, checks the API area limit and merges the download as one undo step. |
| `File → Upload selection` | ported | - | File → Upload selection sends only the selected primitives and the members they reference; the upload dialog shows the selection's pending count. |
| `File → Close changeset` | ported | - | File → Close changeset… is its own dialog (by id or a user's open changesets) and the changeset manager can close one too. |
| `File → Online resource menu`, `Restart` | missing | P4 | Not needed for editing parity. |
| `gui/layer/geoimage/*`, `io/audio/*` | partial | P3 | Geotagged photos/audio markers and GPX correlation exist. Photo entries decode thumbnails (image crate, JPEG) in the list and on the map, and clicking a photo marker or Show opens a photo viewer with the full image, time, position and Previous/Next. Audio markers keep their position, time and WAV duration; the audio window plays them through `paplay`/`aplay`, offers seek, sync offset and Prev/Next, and draws a play head on the GPX track that advances with the playback clock (the Play head tool moves it from the map). The external players cannot seek mid-file, and there is no waveform, recording or MP3 decoding. |
| `gui/layer/MergeGpxLayerDialog` | ported | - | A GPX layer's → button opens Merge GPX layer, which converts track segments and routes to ways (keeping name and `gpx:type`) and waypoints to named nodes with per-element switches, merges them into the active data layer as one undoable step and removes the GPX layer. |
| `gui/dialogs/changeset/query/*` | ported | - | The changeset manager searches by user, uid, open/closed, inclusive date range and the current-view bbox (or Mine for the configured user), loads a changeset from an osm.org URL or bare changeset path and lists the results newest first with paging; malformed or contradictory filters are reported without a request. |
| `gui/animation/*` | missing | P4 | Decorative JOSM animations, out of scope. |

### Documented out of scope

- **SVG embedded images** (`<image>`): none of the 750 SVGs referenced by the
  bundled default style contains one, so a raster decoder per icon is not
  needed for style parity.
- **SVG masks**: one bundled icon (`presets/shop/groceries/dairy.svg`) defines
  a mask; soft-mask compositing is outside the flat mesh renderer and the icon's
  ordinary paths still draw.
- **SVG pattern fills and markers**: the bundled styles only define unused
  patterns/markers in `defs`; no visible element references them, so the
  pattern/marker pipeline stays out of scope.
- **Plugins**: JOSM's jar loader and Java plugin API stay out of scope; the trait registry and the WASM guest ABI are the replacements (see the Plugins row).

## Editing-actions audit 2026-12-09

The 2026-12-08 sweep walked `gui/`. This audit walks the user-facing editing
and geometry actions in
`/home/jekader/code/josm/src/org/openstreetmap/josm/actions/**` (including the
`mapmode/` and `relation/` helpers they use) against the ROSM menus and
`rosm-core` commands. File, download, upload, session, preference, imagery,
layer-management and geometry-less view actions are excluded because the GUI
sweep already covers them; they only appear at the bottom for completeness.

Status: **ported** works in `rosm-gui`; **partial** has a reduced form (the note
says what is missing); **missing** has no ROSM counterpart. Value is for
editing parity: **high** is a commonly used edit, **medium** is useful but
narrow, **low** is marginal or covered by another path.

| JOSM action | Status | Value | ROSM menu / note |
| --- | --- | --- | --- |
| `AlignInLineAction` | ported | high | Edit → Geometry → Align nodes in line (`L`), core `align_in_line`. |
| `AlignInCircleAction` | ported | high | Edit → Geometry → Align nodes in circle (`Shift+L`), core `align_in_circle`. |
| `DistributeAction` | ported | high | Edit → Geometry → Distribute nodes (`Shift+B`), core `distribute_nodes` / `distribute_along_way`. |
| `OrthogonalizeAction` | ported | high | Edit → Geometry → Orthogonalize shape (`Q`), core `orthogonalize` (also in the W-mode palette). |
| `CreateCircleAction` | ported | high | Edit → Geometry → Create circle (`Shift+O`); two nodes, three nodes or one way, core `create_circle`. |
| `JoinAreasAction` | ported | high | Edit → Geometry → Join areas (`Shift+J`), core `join_areas`. |
| `JoinNodeWayAction` | ported | high | Edit → Geometry → Join node to way (`J`) and Move node onto way (`N`), core `join_node_to_way`. |
| `UnJoinNodeWayAction` | ported | high | Edit → Geometry → Disconnect node from way (`Alt+J`), core `remove_nodes_from_way`. |
| `UnGlueAction` | ported | high | Edit → Geometry → Unglue node (`G`), core `unglue_node`. |
| `SplitWayAction` | ported | high | Edit → Geometry → Split way (`P`), core `split_way`; the Split tool also inserts and splits (`split_way_at_segment`). |
| `CombineWayAction` | ported | high | Edit → Geometry → Combine ways (`C`), core `combine_ways`. |
| `ReverseWayAction` | ported | high | Edit → Geometry → Reverse ways (`R`), core `reverse_way` with tag correction. |
| `MergeNodesAction` | ported | high | Edit → Geometry → Merge nodes (`M`), core `merge_nodes`. |
| `SimplifyWayAction` | ported | high | Edit → Geometry → Simplify way… (`Shift+Y`), core `simplify_way`. |
| `MirrorAction`, `RotateCommand`, `ScaleCommand` | ported | high | Edit → Geometry → Mirror (`Shift+M`) and Select-tool Shift/Alt drag, core `mirror_nodes` / `rotate_nodes` / `scale_nodes`. |
| `MoveNodeAction`, `AddNodeAction`, `MoveAction` | ported | high | Draw tool adds nodes, Select/Move tools drag them, Edit → Clipboard → Move selection to coordinates sets an exact position; core `add_node` / `move_nodes`. |
| `DuplicateAction` | ported | high | Edit → Clipboard → Duplicate (`Ctrl+D`), core clipboard duplication. |
| `FollowLineAction` | ported | high | Draw-tool continuation (`Shift+F`), core `extend_way`. |
| `CreateMultipolygonAction` (create) | ported | high | Edit → Geometry → Create multipolygon (`Ctrl+B`), core `create_multipolygon`. |
| `CreateMultipolygonAction` (update) | ported | medium | Edit → Geometry → Update multipolygon (`Ctrl+Shift+B`), core `update_multipolygon`: recomputes the roles of a selected relation from its way members plus the selected ways, keeps the member order, drops non-way/duplicate members, adds new ways and moves shared outer tags. |
| `SelectAllAction`, `UnselectAllAction`, `InvertSelectionAction` | ported | high | Edit → Selection → Select all / Unselect all / Invert selection, Selection list and `Ctrl+A` / `Ctrl+Shift+A` / `Esc`. |
| `SelectNonBranchingWaySequencesAction` | ported | high | Edit → Selection → Non-branching way sequences (`Shift+W`): extends the selected ways along endpoints that have exactly one unselected continuation, stopping at branches, selected ways and way ends. Pure selection, no undo entry. |
| `SelectSharedChildObjectsAction` | ported | medium | Edit → Selection → Select shared child objects intersects the selected ways' nodes and relations' members; no shortcut, like JOSM. Pure selection, no undo entry. |
| `SelectByInternalPointAction` | ported | medium | Select-tool double-click selects the smallest closed way or multipolygon containing the pointer; Shift adds the smallest area and Ctrl removes every enclosing area. Member ways of a containing multipolygon are not returned, and holes/nested islands use even-odd ring containment. |
| `SelectLassoAction` (select all inside a drawn area) | ported | high | Lasso tool selects nodes inside and ways fully inside the drawn polygon (Shift adds). |
| `mapmode/SelectAction` | ported | - | Click/shift select, drag move, rotate, scale and double-click select-by-internal-point work. A click within 4 px of the previous one cycles through every overlapping node/way under the pointer, nearest first with ties broken by kind (node before way) then id, wrapping after the last; the status bar shows the progress. Moving the pointer, panning, zooming, Esc, a selection made elsewhere, or a layer visibility/filter change restarts the cycle. |
| `mapmode/DrawAction` | ported | high | Nodes, snapping, closing, extension, insertion and Follow line. |
| `mapmode/DeleteAction`, `command/DeleteCommand` | ported | high | Delete tool and Delete/`Ctrl+Delete`, segment delete, reference-aware delete. |
| `ExtrudeAction` | ported | high | Extrude tool with 90° Shift lock, core `extrude_segment`. |
| `ParallelWayAction` | ported | high | Parallel tool, core `parallel_way`. |
| `ImproveWayAccuracyAction` | ported | high | Accuracy tool with snapping. |
| `mapmode/SplitMode` | ported | high | Split at node or inserted segment point. |
| `ZoomAction` | ported | medium | Zoom tool frames the dragged box. |
| `AddNoteAction` | ported | medium | Note tool places a note and opens the Notes window. |
| `PlayHeadDragMode` | ported | low | Play head tool: click/drag on the map seeks the audio clock along the GPX track, Esc restores; the sound keeps playing because the external player cannot seek. |
| `relation/SelectMembersAction` | ported | high | Relation editor → Select members. |
| `relation/AddSelectionToRelations` | ported | medium | Relation editor → Add selected primitives appends the whole selection with the draft role in one undoable command. |
| `relation/SelectRelationAction`, `SelectInRelationListAction` | partial | low | Clicking a row or the tree selects the relation and opens the editor, so a separate list-only select command adds nothing; skipped as a duplicate path. |
| `relation/DeleteRelationsAction` | ported | medium | Relations list → Delete removes the relation and detaches it from parent relations through one undoable `delete_detaching` command, clears the selection and closes its editor. |
| `relation/DuplicateRelationAction` | ported | low | Relations list → Duplicate copies the tags and members into a new relation and opens it; unlike JOSM there is no confirmation dialog, which is marked low value. |
| `relation/RecentRelationsAction` | ported | low | The Relations list shows the last ten opened/created relations as Recent chips; session-only. JOSM's Shift+Esc popup shortcut is not bound because the list is the natural entry point. |
| `relation/ExportRelationToGpxAction` | missing | low | Export only; outside the editing core. |
| `RestorePropertyAction` | missing | low | The tags inspector has no per-row "restore selected tags" from object history. |
| `UpdateSelectionAction`, `UpdateModifiedAction`, `DownloadReferrersAction` | ported | medium | File → Update selection (`Ctrl+Alt+U`), Update modified (`Ctrl+Alt+M`) and Download parent ways/relations… (`Ctrl+Alt+D`): each fetches the saved targets one by one, merges the whole response as one undoable download step and reports added/updated/local edits kept. Update modified covers every locally modified saved primitive; referrers uses `GET /{type}/{id}/referrers`. |
| `GpxExportAction` | missing | low | Export only; outside the editing core. |
| `RenameLayerAction`, `DeleteLayerAction`, `ReorderImageryLayersAction` | partial | low | Layers can be added, merged, removed and renamed; the dock row order is changed by dragging a row (with a drop line) or by Move up/Move down (Ctrl+Shift+Up/Down while the dock has focus), and it is saved in the session. The order is the draw order inside each paint pass: data layers paint in dock order (top row on top, clicks pick the topmost data layer), imagery composites in dock order, and GPX/notes share the foreground pass in dock order. Remaining gap: the dock is not one interleaved stack across the imagery, data and foreground passes (imagery stays below data and the foreground above it), so moving a row across those passes only changes the order within its pass. Deleting a modified non-empty data layer still asks first. |
| `DrawBoundariesOfDownloadedDataAction`, `DialogsToggleAction`, `ExpertToggleAction`, `ViewportFollowToggleAction`, `WireframeToggleAction`, `TiledRenderToggleAction` | missing | low | View/shell preferences, not editing actions. |
| `ReportBugAction`, `ShowStatusReportAction`, `RestartAction` | missing | low | Application shell actions, not editing. |

The remaining gap in this audit is now low-value only. Non-branching way
sequences, shared child objects, updating an existing multipolygon,
select-by-internal-point double-click, the download-refresh actions and
relation-list management are ported; the rows still missing are the separate
select-in-list command (a duplicate of clicking a row), the GPX export, the
per-row tag-restore helper and the shell/preferences toggles listed below.

## Commands added to the core for the GUI

Every editing feature above is backed by an undoable `rosm-core` command, so
the GUI has no second model:

- `split_way` - JOSM `SplitWayCommand.split`, including longest-chunk retention
  and relation member reordering.
- `combine_ways` - JOSM `CombineWayAction.combineWaysWorker` plus the
  primitive resolver for tags and relations.
- `reverse_way` - node order plus `ReverseWayTagCorrector` tag switches.
- `merge_nodes` - `MergeNodesAction.mergeNodes` with way rewriting,
  `fixParentWays` and relation membership resolution.
- `extend_way` / `extend_way_nodes` - append/prepend nodes to a way.
- `insert_node_into_way` / `add_node_into_way` - JOSM DrawAction's segment
  insertion.
- `join_node_to_way` - `JoinNodeWayAction`, optionally moving the node onto
  the segment.
- `unglue_node` - `UnGlueAction` node duplication.
- `remove_nodes_from_way` - `RemoveNodesCommand` (`UnJoinNodeWayAction`).
- `delete_detaching` / `delete_with_references` - `DeleteCommand.delete` and
  `deleteWithReferences`.
- `delete_way_segment` - `DeleteCommand.deleteWaySegment`.
- `move_nodes` - `MoveCommand` for many nodes as one undo step.
- `Clipboard::copy` / `paste` - JOSM's copy/paste with id remapping.
- `set_tags` / `set_tags_many` / `set_tag_many` - preset application and
  multi-selection tag editing as single undo steps.
- `add/remove/move_relation_members`, `set_relation_member_role` - the relation
  editor's `RelationMember*Command`s.
- `extrude_segment` - `ExtrudeAction`'s segment extrusion.
- `parallel_way` - `ParallelWayAction`'s offset copy.
- `align_in_line` / `align_in_circle` - the nodes-only cases of
  `AlignInLineAction` / `AlignInCircleAction`.
- `create_circle` - `CreateCircleAction` (two nodes, three nodes or one way).
- `orthogonalize` - `OrthogonalizeAction`'s square-up (ways plus optional heading nodes).
- `create_multipolygon` - `CreateMultipolygonAction`'s relation, role guessing
  and tag move.
- `update_multipolygon` - `CreateMultipolygonAction`'s update mode: recompute
  roles, keep member order, drop non-way members and add selected ways.
- `join_areas` - `JoinAreasAction`'s union of closed ways: segment
  cancellation, ring assembly and nesting.
- `split_way_at_segment` - `SplitMode`'s insert-then-split as one command.
- `simplify_way` - `SimplifyWayAction`'s Douglas-Peucker with required-node
  protection.
- `distribute_nodes` / `distribute_along_way` - `DistributeAction`'s two
  cases.
- `mirror_nodes` / `rotate_nodes` / `scale_nodes` - `MirrorAction`,
  `RotateCommand` and `ScaleCommand` over the selection.
- `history` / `go_to_history` - `CommandStackDialog`'s command list and jump.
- `purge` - `PurgeAction`'s removal of deleted primitives as one undo step.
- `detach_from_relations` - `PropertiesMembershipChoiceDialog`'s keep-the-object,
  remove-the-membership choice as one undo step.
- `close_way` - the draw mode's "click the first node" close as a command.
- `rosm_core::search` - the JOSM search syntax parser and matcher.
- `rosm_core::preset` - the built-in tagging preset catalog and search.
- `rosm_core::preset::xml` - the JOSM preset XML reader: groups, items,
  chunks/references, combo/multiselect/check/text fields and matching rules.
- `rosm_core::api` - the OSM API 0.6 client (map download, single primitive and
  `/full` fetches, parent referrers, osmChange generation, diffResult parsing,
  changeset create/upload/close/read/download, notes) behind a `Transport`
  trait, plus `merge_download` / `apply_upload` in the editor.
- `rosm_core::gpx` - the GPX track/route/waypoint parser used by the GPX layer.
- `rosm_core::validation` - the validator checks ported from
  `rust/app/src/validate` (unconnected nodes, untagged ways, unclosed ways,
  duplicated nodes) with JOSM's severity levels.
- `rosm_core::opening_hours` - the hand-ported OpeningHoursParser grammar and
  its canonical renderer (ADR-012), used by the validator's opening hours
  check.

## Next slices (priority order)

The 2026-12-08 gap sweep's P1 and P2 items are all now in: the
tabbed Preferences window, the Filter dialog with hide/disable/invert modes and
multikey actions, advanced info (Ctrl+I), the Zoom map mode, the Zoom in/out
view actions, the selection list, the Minimap, the close-changeset and
upload-selection workflows, the recent-files menu, validator preferences with
severity overrides and tag-checker switches, relation and multipolygon filter
inheritance, the Projection, Presets and Imagery preference tabs, provider and
tile-cache management, the map-style stack and its dialog, the full changeset
search query, the Advanced raw config editor, remote-control
port/auto-start persistence, the Add note map mode, Copy coordinates/server
URLs, Download primitive, Update data, Download along way, the AutoScale
layer/download/conflict/problem/zoom-history modes (including wheel and pan
gestures), the relation tree with linked selection and member download,
shortcut rebinding, Edit → Geometry → Merge selection, the upload object summary and
request strategies, the Display tab's colours, grid and interface scale, and
the Server proxy, Overpass and per-user authentication preferences.

The user-facing P3 items are in as well: the menu-item search command palette,
ignored-error/rule management, the data-set user list, Save layers, Purge,
Paste at source, Jump to position, Fullscreen, the customizable toolbar, the
configurable grid origin/colour, relation-aware delete with the
delete-or-detach choice, and GPX-to-OSM conversion. The remaining P3 rows are
the help browser, the View → Info/History web links and the geotagged-photo
depth; the notable reduced pieces are the stored-but-English-only language
choice and JOSM's rotated grid geometry.

P1, P2, P3 and the P4 OSM services are ported in a usable, reduced form;
multiple data layers, merging layers, PBF opening, OAuth persistence with a
local redirect, opening hours, internet tag syntax and preset-driven relation
roles are done. What genuinely remains is either an online service, a large
subsystem, or exact-parity depth:

1. **Online services** (need network or external servers): the internet-tag
   reachability check, downloading JOSM's online imagery index (the local
   imagery XML reader, service presets, WMS templates and Nominatim place
   search are done), and OSM API features that only a real server can
   exercise. The API client is complete for map/changeset/note traffic.
2. **The full preset engine**: JOSM's XML tagging-preset schema is parsed and
   applied (`rosm_core::preset::xml`), including preset-driven relation roles
   and the nested group menu, but the GUI form is a reduced view: no icons.
   The built-in catalog stays the fallback when no preset file is installed.
3. **The full MapCSS/styles engine**: the validator subset and the mappaint
   engine are ported and the JOSM default style renders the map, including
   multipolygon fills, SVG icons with text/use/clip paths/blur filters,
   `repeat-image` and partial-fill patterns, nested child/parent paint
   selectors and a settings panel for the style's own `setting::*` toggles.
   Remaining depth is the rare SVG/MapCSS feature outside the icon and paint
   subset (masks, embedded images, pattern fills and markers - see
   "Documented out of scope") and exact JOSM rendering parity for unusual
   stylesheets.
4. **Deeper extension work**: a publisher signature format on top of the
   SHA-256 trust allow-list, and a capability model beyond the read-only
   findings/overlays ABI. The WASM host, trait registry, Preferences tab with
   trust and hash display, two built-ins, the selection/viewport context and
   two WAT examples are done.
5. **Exact-parity depth** in what is ported: the opening hours grammar and the
   relation role catalog are honest reduced ports of much larger Java inputs,
   so unusual syntax may still differ from JOSM; the full validator parity is
   asymptotic and judged case by case against the Java oracle.
