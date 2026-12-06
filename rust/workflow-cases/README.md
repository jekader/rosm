# Workflow cases (M1 open-edit-save)

These cases verify the Rust editor core against JOSM as an oracle (ADR-015/ADR-018).

Each case directory contains:

- `input.osm` — fixture in OSM XML.
- `script.txt` — line-oriented edit commands (see `rust/rosm-core/src/workflow.rs`).
- `expected.dump` — canonical data-set dump produced by running the script through JOSM's
  own `DataSet`, `AddCommand`, `MoveCommand`, `DeleteCommand`, `ChangePropertyCommand`,
  `ChangeNodesCommand`, `SplitWayCommand`, `CombineWayAction`, `ReverseWayAction`,
  `MergeNodesAction` and `UndoRedoHandler` (`java/WorkflowOracle.java`).
- `expected.osm` — for `save-roundtrip`, the file written by JOSM's `OsmWriter`.

`rosm-workflow <input.osm> <script.txt>` prints the same dump format. The integration test
`rust/rosm-core/tests/workflow_cases.rs` runs every case and diffs both the dump and the saved
file.

Re-record after changing a script or fixture:

```sh
rust/workflow-cases/record.sh
```

The script needs `dist/josm-custom.jar` and the ivy jars used by the JOSM build. Override with
`JOSM_JAR` / `JOSM_CLASSPATH`.

Scope: the oracle harness runs JOSM headless with expert mode on, so its optional dialogs cannot
be shown. Where a dialog would appear, the harness applies the same default answer a user gives
(accept all tag corrections, keep the first relation member), still using JOSM's own resolver and
corrector classes: `HeadlessReverseWay` (package
`org.openstreetmap.josm.actions.corrector`) for reverse-way tag/role corrections. The
`tag-correction.reverse-way` preference stays at its JOSM default (`true`); combine/merge relation
decisions follow `CombinePrimitiveResolverDialog`'s headless behaviour (one undecided conflict
means no relation command at all).
