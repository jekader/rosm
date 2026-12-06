# M1 "open-edit-save" report (2026-12-06)

Status: **M1 finishing slices delivered** on branch `rust-port`, crate `rust/rosm-core`.

## What is implemented

- **Data model** (`src/model.rs`): nodes/ways/relations, ordered tags, OSM metadata
  (version/visible/timestamp/user/uid/changeset), deleted/modified flags, JOSM's id
  ordering and per-type negative id generator. `xml::read_file_ordered` also returns the
  document order of primitives for order-sensitive callers.
- **OSM XML I/O** (`src/xml.rs`): reader for nodes/ways/relations with `nd`/`tag`/`member`,
  `action`/`visible`/version metadata and XML entities; writer in JOSM `OsmWriter` layout.
- **OSM PBF I/O** (`src/pbf.rs`, `src/inflate.rs`): header/data blobs, string tables, dense and
  non-dense nodes, ways, relations, Info/DenseInfo; zlib decode (stored, fixed and dynamic
  Huffman), raw and stored-zlib write.
- **Undo/redo** (`src/editor.rs`): snapshot-based command stack; ids are never reused, matching
  JOSM. Undo/redo covers composite operations exactly.
- **Edit commands**: add node, move node, delete primitive, draw way, extend way (both ends),
  split way (JOSM `keepLongestChunk`, relation members rewritten around the retained chunk),
  combine ways (join/tag-union/delete, relation member resolution), reverse way (JOSM
  `ReverseWayTagCorrector` for oneway/incline/direction/left-right/forward-backward tags, node
  tags and relation roles), merge nodes (reference rewrite, duplicate collapse, tag union,
  relation member resolution), tag set/remove.
- **Workflow runner** (`src/workflow.rs`, `src/bin/rosm-workflow.rs`) and converters
  (`src/bin/rosm-pbf.rs`).

## Evidence

| Check | Result |
|---|---|
| `cargo test` in `rust/rosm-core` | 20 unit tests + 1 integration test, all pass |
| Workflow cases (`rust/workflow-cases`) | 22/22 match the JOSM oracle dump |
| XML save case | byte-identical to JOSM's `OsmWriter` output (`expected.osm`) |
| PBF write → JOSM `OsmPbfReader` | reads the Rust-written files (dense and metadata variants) with the same dump |
| CLI replay (`app replay --build rust/app/target/debug/rosm`) | **391/391, 0% fallback** |

The workflow cases cover add/move/delete, tag set/remove, draw/extend, split (with route and
multipolygon relations, forward and reverse direction), combine (tags and relations), reverse
(directional tags, node tags, relation roles), merge (tags and relations), undo/redo, and save.

## Reproduce

```sh
cd rust/rosm-core
cargo test

# Re-record the Java oracle (needs dist/josm-custom.jar + ivy jars)
cd ../..
rust/workflow-cases/record.sh

# Existing CLI contract
/home/jekader/Downloads/rust-anything app replay /home/jekader/code/josm-rust \
  --build rust/app/target/debug/rosm
```

## Oracle design

`rust/workflow-cases/java/WorkflowOracle.java` runs the script through JOSM's own
`AddCommand`, `MoveCommand`, `DeleteCommand`, `ChangePropertyCommand`,
`ChangeNodesCommand`, `SplitWayCommand`, `CombineWayAction`, `ReverseWayAction`,
`MergeNodesAction` and `UndoRedoHandler`, then prints a canonical dump. The Rust runner
prints the same format. The harness is headless and uses expert mode; it disables JOSM's
optional reverse tag correction so M1 reverse is a pure node-order reversal.

## Known M1 gaps (tracked in `rust/MAP.md`)

- `rust/gui` is not yet wired to the core crate (it is on its `rosm-gui` branch and will be
  wired after merge); `rust/app` is wired (`validate` opens through the core, `rosm edit`).
- Split's restriction-relation special case (`from`/`to`/`via`) and `needToReverseSplit` are
  not ported; the oracle cases cover route/multipolygon membership only.
- PBF write keeps nodes with metadata as individual Node messages (no DenseInfo), so absent
  metadata does not come back as epoch 0; dense is used for nodes without metadata.
