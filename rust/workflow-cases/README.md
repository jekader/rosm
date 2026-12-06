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

Scope: the oracle harness disables JOSM's optional reverse tag correction
(`tag-correction.reverse-way=false`) so the M1 reverse command is a pure node-order reversal;
directional tag correction is a later slice. The harness runs in headless mode with expert
mode on, so combine/merge tag-conflict dialogs do not block.
