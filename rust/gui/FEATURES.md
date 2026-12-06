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
| Open OSM file | `actions/OpenFileAction.java` | ported | - | OSM XML via `rosm_core::xml`; PBF exists in the core but is not wired to the GUI dialog. |
| Save OSM file | `actions/SaveAction.java`, `SaveAsAction.java` | ported | - | Writes JOSM-compatible OSM XML through the core writer. |
| Undo / redo | `actions/UndoAction.java`, `RedoAction.java`, `gui/CommandStackDialog` | ported | - | Snapshot history in `rosm_core::Editor`; no command-list dialog yet. |
| Selection (click, shift) | `actions/mapmode/SelectAction.java`, `gui/SelectionManager.java` | ported | - | Node/way picking from canvas and data browser; shift adds/toggles. |
| Move node (drag) | `actions/MoveNodeAction.java`, `actions/mapmode/MoveAction.java` | ported | - | One undoable move per drag, live preview. |
| Draw node | `actions/mapmode/DrawAction.java`, `actions/AddNodeAction.java` | ported | - | Click adds a standalone node. |
| Draw way | `actions/mapmode/DrawAction.java` | ported | - | Click nodes, snap to existing nodes, Enter/double-click finishes, Esc cancels. |
| Tag editing table | `gui/dialogs/properties/PropertiesDialog.java`, `gui/tagging` | ported | - | Add/change/remove one command per commit; no presets yet. |
| Delete primitive | `actions/DeleteAction.java`, `actions/mapmode/DeleteAction.java`, `command/DeleteCommand.java` | ported | - | Basic delete; reference-aware semantics are the next slice. |
| Reference-aware delete | `command/DeleteCommand.java` (`delete`, `deleteWithReferences`) | needs core | P1 | Deleting a node must detach it from ways, a way from relations, and drop ways below two nodes; Ctrl deletes referrers too. |
| Extend way while drawing | `actions/mapmode/DrawAction.java` (`findNodeToContinueFrom`) | needs core | P1 | With a way selected the draw tool continues from its first/last node and appends nodes to it. |
| Insert node into segment | `actions/mapmode/DrawAction.java` (`insertNodeIntoAllNearbySegments`) | needs core | P1 | Insert a node into the clicked way segment (JOSM does it on every draw click; ROSM gets a dedicated tool). |
| Split way | `actions/SplitWayAction.java`, `command/SplitWayCommand.java` | core-ready | P1 | `rosm_core::Editor::split_way` handles chunks, longest-chunk retention and relation members. |
| Combine ways | `actions/CombineWayAction.java` | core-ready | P1 | `combine_ways` joins paths, merges non-conflicting tags and resolves relations. |
| Reverse way | `actions/ReverseWayAction.java` | core-ready | P1 | `reverse_way` also applies JOSM's directional tag corrections. |
| Merge nodes | `actions/MergeNodesAction.java` | core-ready | P1 | `merge_nodes` rewrites way references and resolves relation members. |
| Move whole selection | `actions/MoveAction.java`, `actions/MoveNodeAction.java` | needs core | P2 | One command for many nodes instead of one drag per node. |
| Enter exact coordinates | `actions/MoveNodeAction.java`, `gui/dialogs/LatLonDialog.java` | needs core | P2 | Small dialog on top of `move_node`. |
| Delete way segment | `command/DeleteCommand.java` (`deleteWaySegment`) | needs core | P2 | Splits the way around the segment or shortens it. |
| Join node to way | `actions/JoinNodeWayAction.java` | needs core | P2 | Move a node onto a segment and insert it there. |
| Unglue / unjoin node | `actions/UnGlueAction.java`, `UnJoinNodeWayAction.java` | needs core | P2 | Duplicate a shared node and reconnect selected ways. |
| Duplicate selection | `actions/DuplicateAction.java` | needs core | P2 | Copy primitives, tags and references with fresh negative ids. |
| Copy / paste | `actions/CopyAction.java`, `PasteAction.java`, `PasteTagsAction.java` | needs core | P2 | Needs a clipboard model and id remapping. |
| Select all / invert / none | `actions/SelectAllAction.java`, `InvertSelectionAction.java`, `UnselectAllAction.java` | needs core | P2 | Pure `Selection` helpers; no core change. |
| Lasso selection | `actions/mapmode/SelectLassoAction.java` | needs core | P2 | Polygon hit-testing on top of `MapView`. |
| Search / filter | `actions/search/SearchAction.java`, `gui/dialogs/SearchDialog.java` | needs core | P3 | JOSM search syntax over the data set. |
| Relation editor | `gui/dialogs/relation/GenericRelationEditor.java` | needs core | P3 | Member table with add/remove/reorder/roles. |
| Relation list | `actions/relation/*`, `gui/dialogs/RelationListDialog.java` | needs core | P3 | Browse and edit relation membership. |
| Tag presets | `actions/TaggingPresetSearchAction.java`, `gui/tagging` | needs core | P3 | Preset definitions, search and apply. |
| Tag autocompletion / recent tags | `gui/dialogs/properties/RecentTagCollection.java`, `TagEditHelper.java` | needs core | P3 | Key/value completion from the data and recent tags. |
| Multi-selection tag editing | `gui/dialogs/properties/PropertiesDialog.java` | needs core | P3 | Union/intersection of tags across the selection. |
| Extrude segment | `actions/mapmode/ExtrudeAction.java` | needs core | P3 | Move a way segment with orthogonal helpers. |
| Improve way accuracy | `actions/mapmode/ImproveWayAccuracyAction.java` | needs core | P3 | Drag way nodes to higher-accuracy positions. |
| Parallel way | `actions/mapmode/ParallelWayAction.java` | needs core | P3 | Offset a way by a distance. |
| Follow line | `actions/FollowLineAction.java` | needs core | P3 | Orthogonal drawing helper. |
| Align in line / circle | `actions/AlignInLineAction.java`, `AlignInCircleAction.java` | needs core | P3 | Geometric node arrangement. |
| Create circle | `actions/CreateCircleAction.java` | needs core | P3 | Three-node circle construction. |
| Orthogonalize shape | `actions/OrthogonalizeAction.java` | needs core | P3 | Square up a way. |
| Simplify way | `actions/SimplifyWayAction.java` | needs core | P3 | Douglas-Peucker simplification. |
| Mirror / rotate / scale | `actions/MirrorAction.java`, `RotateCommand.java`, `ScaleCommand.java` | needs core | P3 | Transform commands over a selection. |
| Distribute nodes | `actions/DistributeAction.java` | needs core | P3 | Even spacing along a line. |
| Create multipolygon | `actions/CreateMultipolygonAction.java` | needs core | P3 | Turn a tagged closed way into a multipolygon relation. |
| Join areas | `actions/JoinAreasAction.java` | needs core | P3 | Multipolygon joining workflow. |
| Split / join way at node | `actions/JoinNodeWayAction.java`, `mapmode/SplitMode.java` | needs core | P3 | Dedicated split mode on top of `split_way`. |
| History dialog | `gui/dialogs/CommandStackDialog.java` | needs core | P3 | List of undoable commands; core keeps labels already. |
| Multiple data layers | `gui/dialogs/layer/LayerListDialog.java`, `actions/MergeLayerAction.java` | needs core | P4 | One document per window today. |
| GPX / imagery layers | `actions/AddImageryLayerAction.java`, `data/gpx` | later | P4 | Needs tile/imagery and track rendering. |
| Download from OSM | `actions/DownloadAction.java`, `DownloadOsmInViewAction.java` | later | P4 | Needs an API client and changeset model. |
| Upload to OSM | `actions/upload/UploadAction.java` | later | P4 | Needs the API, conflict resolution and changesets. |
| Conflict resolution | `gui/conflict/*`, `gui/dialogs/ConflictDialog.java` | later | P4 | Only meaningful together with download/upload. |
| Validator | `actions/ValidateAction.java`, `data/validation/*`, `gui/dialogs/validator` | later | P4 | JOSM validation rules and fixes. |
| Notes | `actions/DownloadNotesInViewAction.java`, `gui/dialogs/NotesDialog.java` | later | P4 | OSM notes layer. |
| Changeset manager | `actions/ChangesetManagerToggleAction.java`, `gui/dialogs/changeset` | later | P4 | Needs the API. |
| Session save / load | `actions/SessionSaveAction.java`, `SessionLoadAction.java` | later | P4 | Multiple layers and viewport state. |

## Already in the core but not in the GUI

`rosm-core` already implements the hard parts of the way commands, so the GUI
slice only has to add actions and selection rules:

- `split_way` - JOSM `SplitWayCommand.split`, including longest-chunk retention
  and relation member reordering.
- `combine_ways` - JOSM `CombineWayAction.combineWaysWorker` plus the
  primitive resolver for tags and relations.
- `reverse_way` - node order plus `ReverseWayTagCorrector` tag switches.
- `merge_nodes` - `MergeNodesAction.mergeNodes` with way rewriting,
  `fixParentWays` and relation membership resolution.
- `extend_way` - append/prepend one node to a way.

## Next slices (priority order)

1. **P1 - drawing and deleting**: extend an existing way while drawing,
   insert a node into a segment, reference-aware delete, and GUI actions for
   split/combine/reverse/merge ways.
2. **P2 - selection and moving**: move the whole selection, exact
   coordinates, delete way segment, join/unglue, duplicate, clipboard,
   select all/invert, lasso.
3. **P3 - relations, tags and geometry helpers**: relation editor, presets,
   autocompletion, multi-select tags, extrude, parallel way, simplify,
   orthogonalize, align/circle, history dialog.
4. **P4 - OSM services**: download/upload, conflict resolution, validator,
   notes, imagery/GPX layers, multiple layers, sessions.
