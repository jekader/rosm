# Workflow cases (JOSM oracle for the editor core)

These cases verify the Rust editor core against JOSM as an oracle (ADR-015/ADR-018).

Each case directory contains:

- `input.osm` — fixture in OSM XML.
- `script.txt` — line-oriented edit commands (see `rust/rosm-core/src/workflow.rs` for the
  command list).
- `expected.dump` — canonical data-set dump produced by running the script through JOSM's own
  command classes and actions (`java/WorkflowOracle.java`).
- `expected.osm` — for `save`, the file written by JOSM's `OsmWriter`.
- `canonical` (optional marker) — compare after canonicalizing negative-id labels and closed
  rings, ignoring undo/redo counts. Only used where JOSM's id allocator or undo granularity is
  an internal artifact (join-areas, create-circle, split/delete segment); the data itself is
  still compared exactly.

`rosm-workflow <input.osm> <script.txt>` prints the same dump format. The integration test
`rust/rosm-core/tests/workflow_cases.rs` runs every case and diffs both the dump and the saved
file.

The harness drives JOSM headless: expert mode on, deletion dialogs answered with their
defaults, right-hand traffic data empty (right-hand everywhere), and actions without a
headless entry point invoked through the same command classes they build
(`ChangeMembersCommand`, `ChangeRelationMemberRoleCommand`, `PurgeCommand`,
`CreateMultipolygonAction.createMultipolygonCommand`, `SplitWayCommand`, …).

## Adding a case

1. Create `cases/<name>/` with `input.osm` and `script.txt` (realistic small fixture; cover the
   edge case you mean: empty selection, single node, closed way, relation roles, inner rings…).
2. Record the JOSM side (needs `dist/josm-custom.jar` and the ivy jars; cap the JVM at 2 GB):

   ```sh
   rust/workflow-cases/record.sh                        # all cases
   # or one case:
   cd rust/workflow-cases/cases/<name> && java -Xmx2g -Djava.awt.headless=true \
     -cp "java/classes:../../../../dist/josm-custom.jar:$IVY" WorkflowOracle input.osm script.txt > expected.dump
   ```

3. Copy the case into the vendored tree the integration test reads:
   `cp -r rust/workflow-cases/cases/<name> rust/rosm-core/tests/workflow-cases/cases/`.
4. `cd rust/rosm-core && cargo test --test workflow_cases` (build with
   `CARGO_BUILD_JOBS=1 CARGO_PROFILE_DEV_DEBUG=0`, `TMPDIR=/home/jekader/code/tmp`).

A mismatch is a port bug: fix `rosm-core` and keep the case as the regression test. If a
difference is deliberate, add a row to the known-differences table in `rust/HANDOFF.md` and do
not add a case that hides it.

Coverage: 52 cases (26 from the M1 set, 26 recorded for the later command families:
relation member add/remove/move/role/type/sort, purge, detach from relations, delete with
references, delete detaching, multipolygon create/update, align in line/circle, create circle,
distribute nodes/along way, join node to way (with and without moving it), unglue shared and
self-crossing nodes, simplify, split at segment, delete way segment, mirror, close way).
