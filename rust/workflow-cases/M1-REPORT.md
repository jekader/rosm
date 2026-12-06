# M1 "open-edit-save" report (2026-12-06)

Status: **first slice delivered** on branch `rust-port`, crate `rust/rosm-core`.

## What is implemented

- **Data model** (`src/model.rs`): nodes/ways/relations, ordered tags, OSM metadata
  (version/visible/timestamp/user/uid/changeset), deleted/modified flags, JOSM's id
  ordering and per-type negative id generator.
- **OSM XML I/O** (`src/xml.rs`): reader for nodes/ways/relations with `nd`/`tag`/`member`,
  `action`/`visible`/version metadata and XML entities; writer in JOSM `OsmWriter` layout.
- **OSM PBF I/O** (`src/pbf.rs`, `src/inflate.rs`): header/data blobs, string tables, dense and
  non-dense nodes, ways, relations, Info/DenseInfo; zlib decode (stored, fixed and dynamic
  Huffman), raw and stored-zlib write.
- **Undo/redo** (`src/editor.rs`): snapshot-based command stack; ids are never reused, matching
  JOSM. Undo/redo covers composite operations exactly.
- **Edit commands**: add node, move node, delete primitive, draw way, extend way (both ends),
  split way (JOSM `keepLongestChunk`), combine ways (join/tag-union/delete), reverse way,
  merge nodes (reference rewrite, duplicate collapse, tag union), tag set/remove.
- **Workflow runner** (`src/workflow.rs`, `src/bin/rosm-workflow.rs`) and converters
  (`src/bin/rosm-pbf.rs`).

## Evidence

| Check | Result |
|---|---|
| `cargo test` in `rust/rosm-core` | 16 unit tests + 1 integration test, all pass |
| Workflow cases (`rust/workflow-cases`) | 11/11 match the JOSM oracle dump |
| XML save case | byte-identical to JOSM's `OsmWriter` output (`expected.osm`) |
| PBF write → JOSM `OsmPbfReader` | reads the Rust-written file and produces the same dump |
| CLI replay (`app replay --build rust/app/target/debug/rosm`) | **391/391, 0% fallback** |

The workflow cases cover add/move/delete, tag set/remove, draw/extend, split, combine
(conflicting and non-conflicting tags), reverse, merge (with tags), undo/redo, and save.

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

- Split/combine/merge do not yet rewrite relation membership.
- Reverse directional tag correction (`oneway`, `incline`, …) is not ported.
- PBF write emits version/visible only; timestamps/users/changesets are read but not written.
- PBF writer emits non-dense nodes; dense-node writing is a size optimisation.
- `rust/app` and `rust/gui` are not yet wired to the core crate.
