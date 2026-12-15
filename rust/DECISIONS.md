# DECISIONS — JOSM → Rust port

Architecture decision records. Numbered in order, never renumbered. A changed decision gets a new ADR that supersedes the old one.

## ADR-001: Port shape — headless engine first, GUI later
Status: accepted (2026-12-04)
Context: JOSM is a desktop Swing application (899 GUI files, ~175k LOC) plus a headless engine (~923 files). The analyzer mislabelled it "cli" only because `main()` methods exist. A full Swing→Rust GUI rewrite is a separate, years-long effort.
Decision: Port the headless engine first as a pure-Rust CLI + library. The Swing GUI is a later wave, done with a Rust GUI toolkit (toolkit chosen then), still a pure-Rust app.
Consequences: The core is verifiable with recorded cases now. No Swing/AWT code is ported in the core waves.

## ADR-002: Core scope
Status: accepted (2026-12-04)
Context: 159 units total. The headless CLI (`project`, `validate`) defines the natural end-to-end surface.
Decision: Core waves port, in dependency order: `data/projection` (+`datum`, `proj`), `data/coor` (+`conversion`), `data/osm` (+`event`, `history`, `search`, `visitor`, `pbf`), `io` (OSM XML/PBF readers+writers, Compression), `data/validation` (+`routines`, `tests`, `util`), `data/tagging` (+`ac`), `cli`, and the `tools` utilities these need. Editing-geometry algorithms in `actions/` (simplify, orthogonalize, align, split, combine, join-areas) are pulled out and ported as headless algorithms in a later core wave.
Consequences: Deferred until later waves: `command` (undo), `gpx`, `conflict`, `preferences`, `render`/`runjosm`, and all `gui/**`. Plugins are dropped for now (ADR-005).

## ADR-003: Entry point — `josm` binary mirrors the headless CLI
Status: accepted (2026-12-04)
Context: JOSM already ships a real headless CLI: `project` (CRS conversion), `validate` (data validation), `render` (image), `runjosm` (GUI), plus `--version`, `--status-report`, `--help`. Reference build is `dist/josm-custom.jar` (revision 19726), run with `-Djava.awt.headless=true`.
Decision: The Rust binary is `josm` (built as `josm-rs`), a clap front door mirroring `project`, `validate`, `--version`, `--status-report`, `--help`. `render` and `runjosm` defer to the original until the GUI wave. `app record` runs the Java jar on those commands; per-unit `record` (generated + `--inputs`) carries the library-unit proof, with inputs drawn from the 625 JUnit tests.
Consequences: The front door owns the entry point; unported commands fall back to the original with identical argv/stdin/env and pass-through output/exit code.

## ADR-004: Equivalence bar
Status: accepted (2026-12-04)
Context: Projection math, serialization, and validation output are the observable behavior. Float math is not bit-identical across languages in general.
Decision: Byte-for-byte against the Java original for deterministic output (projected coordinates, written files, CLI stdout, exit codes). Normalize only genuine noise: timestamps, durations, generated ids, map order (each `order`/`lines` noise case still reviewed with the user). `1e-9` float tolerance for projection math (`--float-tolerance 1e-9`), never widened to hide a bug. Separately verify emitted OSM XML/PBF parse and round-trip against the upstream OSM spec/tools.
Consequences: A mismatch is a port bug, not a case edit. Case edits need user approval and an ADR.

## ADR-005: Compatibility surfaces
Status: accepted (2026-12-04)
Context: The user requires on-disk formats compatible with the upstream OSM spec.
Decision: Keep identical: on-disk formats (OSM XML, PBF, and the others the core touches), CLI flags/exit codes, config paths. Drop: the Java plugin API, Swing/AWT APIs, and Java-specific extension points (plugins deferred indefinitely).
Consequences: The Rust app is format/CLI compatible; it is not a drop-in for Java plugins.

## ADR-006: Dependency crates — researched, then chosen
Status: accepted (2026-12-04)
Context: Most external deps are JOSM-internal packages or test libs. The real choices are the format/math crates.
Decision: Research each dependency against primary sources (docs.rs, crate repos, specs) into `rust/research/*.md` before porting what uses it; flag any `fit: none/unknown`. Initial picks: XML `quick-xml`, JSON `serde_json`, PBF `prost`, projections `proj4rs` (with JOSM's own proj4 port as the ground truth — ADR note), compression `xz2`/`flate2`/`bzip2`, geometry `geo` (or hand-rolled to match JOSM), regex `fancy-regex`, time `jiff`.
Consequences: Final crate per dependency is decided from research; no hand-rolling a missing crate silently.

## ADR-007: Targets
Status: accepted (2026-12-04)
Context: User targets Linux only for now.
Decision: Linux x86_64, target triple `x86_64-unknown-linux-gnu`, current stable Rust, one self-contained binary. Windows/macOS packaging later. No size/speed target beyond "not slower than the Java original on recorded workloads".
Consequences: CI/test only needs Linux; packaging for other platforms is deferred.

## ADR-008: Checkpoints — stop after each wave
Status: accepted (2026-12-04)
Context: The port spans many units/waves.
Decision: Stop for the user's go-ahead after each port wave; write `rust/HANDOFF.md` at each checkpoint and keep `rust/MAP.md` current.
Consequences: A fresh session can resume from `MAP.md` + `HANDOFF.md`.

## ADR-009: Cutover
Status: accepted (2026-12-04)
Context: No production deployment is in scope.
Decision: Keep the Java original in place as reference for the whole port; no production switch, no retiring JOSM. `rust/cutover.sh` is written at the end as documentation of what a human would do, never run automatically.
Consequences: The original stays until the user says otherwise.

## ADR-010: Worktree / branch
Status: accepted (2026-12-04)
Context: The user asked to develop on a separate branch/worktree.
Decision: All port work happens on branch `rust-port` in worktree `/home/jekader/code/josm-rust`; `master` stays untouched as reference.
Consequences: The reference and the port never collide.

## ADR-011: Unit end state — scaffold
Status: accepted (2026-12-04)
Context: This is a whole-app port with a lift at the end.
Decision: Every unit is bridged with `--end-state scaffold`: bindings are temporary and deleted at the lift, which turns each unit into a plain library of `rust/app`.
Consequences: No public bindings surface; the lift is the only cut-over.

## ADR-012: Dependency decisions (from research)
Status: accepted (2026-12-04)  (supersedes the "initial picks" of ADR-006)
Context: The research reports (`rust/research/*.md`) concluded that JOSM's behavior is specific enough that no off-the-shelf crate reproduces it byte-for-byte; crates serve as infrastructure, not the implementation.
Decision:
- Projections (`data/projection`): **hand-port JOSM's own proj.4-style Java** (14 projections, 27 ellipsoids, 9 named datums, NTv2 `.gsb` reader, `custom-epsg` resolution). `proj4rs`/`proj` are oracles only. Float output: a ~40-line `Double.toString` formatter on top of `ryu` (Java uses scientific notation outside [1e-3, 1e7), uppercase `E`, always a fractional digit).
- OSM XML (`io`): reader `quick-xml`; writer **hand-rolled** (JOSM's `OsmWriter` is a `PrintWriter` + `XmlWriter.encode`, not an XML lib).
- PBF: `osmpbf` (reader only; JOSM has no PBF writer).
- Compression: `flate2` + `bzip2` + `xz2`, with **by-extension/MIME** sniffing (not magic bytes) and `MultiBzDecoder`-style concatenated-bzip2 handling.
- MapCSS/validator: **hand-write the parser** (`pest` or `nom`) + `fancy-regex` for lookaround/backrefs; no MapCSS crate exists.
- opening_hours: **hand-port the Java grammar** (the `opening-hours` crate is an evaluator, not a validator).
- JSON (`jakarta.json`, deferred units): `serde_json` when reached.
Consequences: Faithful translation is the norm; crates reduce plumbing only. `proj4rs` is never the source of truth for projection math.

## ADR-013: App name — ROSM
Status: accepted (2026-12-04)
Context: The user named the Rust port "ROSM" (Rust OSM), since JOSM = "Java OSM".
Decision: The Rust crate and binary are `rosm` (package `rosm`, binary `rosm`, recorded cases use `bin.name = "rosm"`). The Java original stays `josm`/`josm-custom.jar`. CLI output stays byte-for-byte with the original per ADR-004, so `--version` still prints `JOSM/1.5 …` until the user decides to rebrand the output string (which would be a case change requiring their approval).
Consequences: Binary/package named `rosm`; output text unchanged unless ADR-004 is amended.

## ADR-014: Verified app-level function ports; recording normalizers for internals
Status: accepted (2026-12-05)
Context: Per-unit `gate` cannot verify some correct ports: Java `checked` exceptions cannot be raised through the bridge, and functions backed by JVM data tables (CLDR names) trip the `literals`/`runtime` checks. The user chose the **manual path** — port a function or command into `rust/app` and verify it with `app replay` — and said internal workings (caches, ids) need not match 100%, while editor functions have priority.
Decision:
- Port functions/commands manually into `rust/app` when the unit gate is structurally blocked; verify with `app replay` (`--build`), which is the authority at app level.
- Do not fake observable editor behavior, but exclude JVM/process internals from the comparison with recording normalizers, as with JOSM's disk cache:
  - `localid=(?:node|way|relation)/-[0-9]+` — local (negative) OSM ids are process-global JVM counters advanced by startup data (`resources/data/boundaries.osm`); they are meaningless in OSM and are normalized to `[..]`.
  - for `validate`, the recording wrapper drops stdout lines that are exactly `...` and discards stderr (transient JOSM warnings/network stack traces); the capabilities `GET`/`OK` log lines are filtered as network/internal.
  - the port no longer logs the capabilities request; those lines are network-dependent and excluded from the recording.
- The first manual command is `validate` (ValidatorCLI): OSM XML reader + model, `MapCSSTagChecker` via the MapCSS parser (all parseable validator stylesheets), `TagChecker` (multipolygon tags), `MultipolygonTest` (roles/repeated, style/closedness, nesting, shared/equal rings), plus the `Addresses`, `BarriersEntrances`, `ConditionalKeys`, `CrossingWays` (Boundaries + SelfCrossing + Ways), `CycleDetector`, `DirectionNodes`, `DuplicateNode`, `DuplicateRelation`, `DuplicateWay`, `DuplicatedWayNodes`, `Highways`, `Lanes`, `LongSegment`, `NameMismatch`, `OverlappingWays`, `PublicTransportRouteTest`, `SelfIntersectingWay`, `SharpAngles`, `SimilarNamedWays`, `UnclosedWays`, `UnconnectedWays` (highways/railways/waterways/natural/power), `UntaggedNode`, `UntaggedWay` and `WayConnectedToArea` tests, and the MapRoulette GeoJSON writer. The full MapCSS engine and the remaining validator tests stay open Wave 4 units.
- Amend ADR-012's XML reader note: the first reader slice is a small hand-written scanner (no new crate), because OSM XML is a flat element stream and the build must not depend on fetching crates; revisit `quick-xml` when the I/O wave needs the writer/compression stack.
Consequences: `app replay` is 397/397 at 0% fallback. `validate` is real code, not a recording; TODO: a real HTTP client for capabilities (the user points at https://apis.dev.openstreetmap.org/ and its test API keys for real-communication tests), the full MapCSS engine, and the rest of the validator.

## ADR-015: Go-forward process — two tracks, editor milestones
Status: accepted (2026-12-06). Amends the wave order of ADR-002; ADR-001 (headless first) stays for M1–M2.
Context: The obligations registry covers only bridgeable `public static` Java methods (1577 exports + 164 error paths). The editor's heart — `DataSet`, `Command`/undo, the OSM API client, conflict resolution, the GUI — is object-oriented and cannot cross the Java bridge; it must be hand-written. The dependency-ordered waves therefore reach a usable editor last and can never empty the registry by bridging alone.
Decision: Run two tracks in parallel.
- Track A (bridge/parity): keep rust-anything unit ports where Java behavior is subtle and static (projections, serialization helpers, parsing, validators), verified by `gate` and `app replay`.
- Track B (editor core): hand-port the OO core in Rust, verified against JOSM as an oracle. A small Java harness loads a fixture `.osm`, applies a scripted list of edit commands through JOSM's own classes, and dumps the resulting dataset/file; the Rust port runs the same script and diffs. JOSM's own tests and fixtures are the scenario library.
- Milestones, each a working slice: **M1 open-edit-save** (OSM XML/PBF read+write, data model, undo/redo, draw/move/delete/tag, save); **M2 download-upload** (OSM API 0.6, changesets, conflict resolution, OAuth); **M3 map GUI** (viewport, layers, selection, drawing tools, tag panel — first usable editor); **M4 depth** (relations, presets, imagery, search/filters, styles, validators); **M5 extensions** (plugin mechanism).
- Parallel work uses separate worktrees/branches and disjoint files (GUI is its own crate), coordinated through `MAP.md` claims.
Consequences: Waves from ADR-002 continue only where they serve a milestone. M1 starts now; validator work continues at low intensity in Track A. The obligations registry governs Track A; editor behavior is judged by workflow replay and format round-trips (ADR-018).

## ADR-016: GUI toolkit — egui with a wgpu map canvas
Status: accepted (2026-12-06)
Context: The Java GUI is Swing/AWT (899 files, ~175k LOC) and is not ported; a new GUI is written in Rust (ADR-001). The owner allows inner workings to differ as long as edit workflows and formats stay similar.
Decision: Use `egui` (immediate mode, pure Rust) with a wgpu-backed custom map canvas, in its own crate `rust/gui`, thin over a testable editor core. No Swing-style architecture is reproduced.
Consequences: Fast iteration and easy debug overlays; the map rendering is ours either way. Revisit only if the toolkit blocks a required desktop workflow.

## ADR-017: Extension mechanism — trait modules now, WASM later
Status: accepted (2026-12-06)
Context: The Java plugin API is dropped (ADR-005); the owner says plugin mechanisms may differ.
Decision: Build extension points as compiled-in Rust trait modules first (validators, styles, imagery, import/export). A WASM component host for third-party plugins is an M5 option, not a prerequisite.
Consequences: No dynamic Java plugins; core features are modules from the start.

## ADR-018: Editor done bar
Status: accepted (2026-12-06)
Context: Byte-for-byte CLI equivalence (ADR-004) cannot judge an editor workflow.
Decision: Editor behavior is proved at three levels: (1) unit `gate` for Track A; (2) app replay for CLI and file formats (byte-for-byte where the Java original prints/writes, per ADR-004); (3) workflow replay for edit operations (the Java oracle harness of ADR-015) and round-trip tests against the OSM spec. A workflow difference is a port bug, not a case edit. The obligations registry is closed at the end with the owner reviewing each waiver/attestation; no agent waives on its own.
Consequences: "Done" for the editor means the agreed M1–M4 workflows replay and the formats round-trip; the registry review is a separate, owner-decided close-out.

## ADR-019: M1 editor core — separate crate, snapshot undo, oracle workflow cases
Status: accepted (2026-12-06)
Context: M1 needs a data model, XML/PBF I/O, an undo stack and edit commands. JOSM's `DataSet`/`Command` classes are object-oriented and cannot be bridged; the GUI will also need a testable core (ADR-016).
Decision:
- Put the editor core in its own crate, `rust/rosm-core` (`lib` + `rosm-workflow`/`rosm-pbf` binaries). `rust/app` keeps its existing validate-oriented model for now; the GUI and app can path-depend on the core next. This avoids destabilising the 391/391 CLI replay.
- Implement undo/redo for M1 by snapshotting the data set before and after each command. Primitive ids are not rewound, matching JOSM's per-type `UniqueIdGenerator` (-1, -2, ...). Diff-based commands can replace the snapshots later without changing the public API.
- Store reference ids (not object pointers) in ways/relations, resolve them in commands; this keeps snapshots and serialisation trivial.
- XML writer follows JOSM `OsmWriter` (`<osm version='0.6' generator='JOSM'>`, nodes/ways/relations sorted by JOSM's id comparator, sorted tags, `action='modify'/'delete'`, `###0.0##########` coordinates). The recorded save case is byte-identical to JOSM.
- PBF keeps no compression dependency: read side implements zlib/DEFLATE (stored, fixed and dynamic Huffman); write side emits valid zlib stored blocks or raw blobs. PBF metadata is version/visible (read also handles Info/DenseInfo timestamps/users); full write-side metadata is a later slice.
- Workflow oracle: a Java harness (`rust/workflow-cases/java/WorkflowOracle.java`) loads a fixture, runs a line script through JOSM's `AddCommand`, `MoveCommand`, `DeleteCommand`, `ChangePropertyCommand`, `ChangeNodesCommand`, `SplitWayCommand`, `CombineWayAction`, `ReverseWayAction`, `MergeNodesAction` and `UndoRedoHandler`, and prints a canonical dump. `rosm-workflow` prints the same dump; `cargo test` diffs every case. The harness runs headless with expert mode on and disables reverse tag correction; both are documented in `rust/workflow-cases/README.md`.
- A workflow difference is fixed in the port, not in the recorded case (ADR-018).
Consequences: M1 has 13 recorded workflow cases passing, plus PBF/XML round-trip tests and a JOSM cross-read of the Rust-written PBF. Known M1 gaps are relation membership updates in split/combine/merge, reverse directional tag correction, and write-side PBF metadata; they are listed in `rust/MAP.md`.

## ADR-020: Waive 1 obligation
Status: accepted (2026-12-07)
Context: no recorded case exercises 1 obligation: `export:src/org/openstreetmap/josm/data/validation/routines/DomainValidator.java#unicodeToASCII`
Decision: waived, because owner-approved waiver 2026-12-07, item 18: IDNA2003
Consequences: `app lift` no longer stops on them, and nothing proves the lifted program reproduces them; delete the entry from the decisions file to make them block again

## ADR-021: Waive 211 obligations
Status: accepted (2026-12-07)
Context: no recorded case exercises 211 obligations: `export:src/org/openstreetmap/josm/actions/ExpertToggleAction.java#addExpertModeChangeListener`, `export:src/org/openstreetmap/josm/actions/ExpertToggleAction.java#addVisibilitySwitcher`, `export:src/org/openstreetmap/josm/actions/ExpertToggleAction.java#getInstance`, `export:src/org/openstreetmap/josm/actions/ExpertToggleAction.java#hasVisibilitySwitcher`, `export:src/org/openstreetmap/josm/actions/ExpertToggleAction.java#isExpert`, `export:src/org/openstreetmap/josm/actions/ExpertToggleAction.java#removeExpertModeChangeListener`, `export:src/org/openstreetmap/josm/actions/ExpertToggleAction.java#removeVisibilitySwitcher`, `export:src/org/openstreetmap/josm/actions/RestartAction.java#getButtonSpecs`, `export:src/org/openstreetmap/josm/actions/RestartAction.java#getCancelButtonSpec`, `export:src/org/openstreetmap/josm/actions/RestartAction.java#getRestartButtonSpec` and 201 more, listed in rust/obligations-decisions.toml
Decision: waived, because owner-approved waiver 2026-12-07, item 18: app state
Consequences: `app lift` no longer stops on them, and nothing proves the lifted program reproduces them; delete the entry from the decisions file to make them block again

## ADR-022: Waive 573 obligations
Status: accepted (2026-12-07)
Context: no recorded case exercises 573 obligations: `export:src/org/openstreetmap/josm/actions/AlignGridRotationAction.java#rotationOf`, `export:src/org/openstreetmap/josm/actions/AutoScaleAction.java#autoScale`, `export:src/org/openstreetmap/josm/actions/CreateCircleAction.java#runOn`, `export:src/org/openstreetmap/josm/actions/DownloadNotesInViewAction.java#newActionWithDownloadIcon`, `export:src/org/openstreetmap/josm/actions/DownloadNotesInViewAction.java#newActionWithNoteIcon`, `export:src/org/openstreetmap/josm/actions/ExtensionFileFilter.java#addExporter`, `export:src/org/openstreetmap/josm/actions/ExtensionFileFilter.java#addExporterFirst`, `export:src/org/openstreetmap/josm/actions/ExtensionFileFilter.java#addImporter`, `export:src/org/openstreetmap/josm/actions/ExtensionFileFilter.java#addImporterFirst`, `export:src/org/openstreetmap/josm/actions/ExtensionFileFilter.java#getDefaultExportExtensionFileFilter` and 563 more, listed in rust/obligations-decisions.toml
Decision: waived, because owner-approved waiver 2026-12-07, item 18: class/Swing types
Consequences: `app lift` no longer stops on them, and nothing proves the lifted program reproduces them; delete the entry from the decisions file to make them block again

## ADR-023: Waive 156 obligations
Status: accepted (2026-12-07)
Context: no recorded case exercises 156 obligations: `export:src/org/openstreetmap/josm/actions/AbstractMergeAction.java#askTargetLayer`, `export:src/org/openstreetmap/josm/actions/AddImageryLayerAction.java#getWMSLayerInfo`, `export:src/org/openstreetmap/josm/actions/DiskAccessAction.java#createAndOpenFileChooser`, `export:src/org/openstreetmap/josm/actions/ExtensionFileFilter.java#newFilterWithArchiveExtensions`, `export:src/org/openstreetmap/josm/actions/MergeNodesAction.java#mergeNodes`, `export:src/org/openstreetmap/josm/actions/OpenFileAction.java#openFiles`, `export:src/org/openstreetmap/josm/actions/OrthogonalizeAction.java#orthogonalize`, `export:src/org/openstreetmap/josm/actions/PreferencesAction.java#forPreferenceSubTab`, `export:src/org/openstreetmap/josm/actions/PreferencesAction.java#forPreferenceTab`, `export:src/org/openstreetmap/josm/actions/SaveActionBase.java#createAndOpenSaveFileChooser` and 146 more, listed in rust/obligations-decisions.toml
Decision: waived, because owner-approved waiver 2026-12-07, item 18: overloads
Consequences: `app lift` no longer stops on them, and nothing proves the lifted program reproduces them; delete the entry from the decisions file to make them block again

## ADR-024: Waive 277 obligations
Status: accepted (2026-12-07)
Context: no recorded case exercises 277 obligations: `export:src/org/openstreetmap/josm/actions/AlignInCircleAction.java#addMoveCommandIfNeeded`, `export:src/org/openstreetmap/josm/actions/AlignInCircleAction.java#moveNodesCommand`, `export:src/org/openstreetmap/josm/actions/AutoScaleAction.java#zoomTo`, `export:src/org/openstreetmap/josm/actions/CombineWayAction.java#combineWaysWorker`, `export:src/org/openstreetmap/josm/actions/CopyAction.java#copy`, `export:src/org/openstreetmap/josm/actions/CreateMultipolygonAction.java#createMultipolygonCommand`, `export:src/org/openstreetmap/josm/actions/CreateMultipolygonAction.java#createMultipolygonRelation`, `export:src/org/openstreetmap/josm/actions/CreateMultipolygonAction.java#removeTagsFromWaysIfNeeded`, `export:src/org/openstreetmap/josm/actions/CreateMultipolygonAction.java#updateMultipolygonRelation`, `export:src/org/openstreetmap/josm/actions/DeleteAction.java#checkAndConfirmOutlyingDelete` and 267 more, listed in rust/obligations-decisions.toml
Decision: waived, because owner-approved waiver 2026-12-07, item 18: variadics/generics
Consequences: `app lift` no longer stops on them, and nothing proves the lifted program reproduces them; delete the entry from the decisions file to make them block again

## ADR-025: Waive 24 obligations
Status: accepted (2026-12-07)
Context: no recorded case exercises 24 obligations: `export:src/org/openstreetmap/josm/tools/HiDPISupport.java#getBaseImage`, `export:src/org/openstreetmap/josm/tools/HiDPISupport.java#getHiDPIScale`, `export:src/org/openstreetmap/josm/tools/HiDPISupport.java#getMultiResolutionImage`, `export:src/org/openstreetmap/josm/tools/HiDPISupport.java#getResolutionVariant`, `export:src/org/openstreetmap/josm/tools/HiDPISupport.java#getResolutionVariants`, `export:src/org/openstreetmap/josm/tools/HiDPISupport.java#processMRImage`, `export:src/org/openstreetmap/josm/tools/HiDPISupport.java#processMRImages`, `export:src/org/openstreetmap/josm/tools/PlatformHookUnixoid.java#getPackageDetails`, `export:src/org/openstreetmap/josm/tools/PlatformHookUnixoid.java#isDebianOrUbuntu`, `export:src/org/openstreetmap/josm/tools/PlatformHookWindows.java#getCurrentBuild` and 14 more, listed in rust/obligations-decisions.toml
Decision: waived, because owner-approved waiver 2026-12-07, item 18: platform
Consequences: `app lift` no longer stops on them, and nothing proves the lifted program reproduces them; delete the entry from the decisions file to make them block again

## ADR-026: Waive 1 obligation
Status: accepted (2026-12-07)
Context: no recorded case exercises 1 obligation: `export:src/org/openstreetmap/josm/gui/mappaint/mapcss/Functions.java#split`
Decision: waived, because owner-approved waiver 2026-12-07, item 18: surrogates
Consequences: `app lift` no longer stops on them, and nothing proves the lifted program reproduces them; delete the entry from the decisions file to make them block again

## ADR-027: Waive 50 obligations
Status: accepted (2026-12-07)
Context: no recorded case exercises 50 obligations: `export:src/org/openstreetmap/josm/actions/corrector/ReverseWayTagCorrector.java#invertNumber`, `export:src/org/openstreetmap/josm/actions/corrector/ReverseWayTagCorrector.java#irreversibleWays`, `export:src/org/openstreetmap/josm/actions/corrector/ReverseWayTagCorrector.java#isReversible`, `export:src/org/openstreetmap/josm/actions/search/SearchAction.java#getSearchExpressionHistory`, `export:src/org/openstreetmap/josm/actions/search/SearchAction.java#getSearchHistory`, `export:src/org/openstreetmap/josm/actions/search/SearchAction.java#saveToHistory`, `export:src/org/openstreetmap/josm/actions/search/SearchAction.java#search`, `export:src/org/openstreetmap/josm/actions/search/SearchAction.java#searchAndReturn`, `export:src/org/openstreetmap/josm/actions/search/SearchAction.java#searchStateless`, `export:src/org/openstreetmap/josm/actions/search/SearchAction.java#searchWithHistory` and 40 more, listed in rust/obligations-decisions.toml
Decision: waived, because owner-approved waiver 2026-12-07, item 18: static-init hangs
Consequences: `app lift` no longer stops on them, and nothing proves the lifted program reproduces them; delete the entry from the decisions file to make them block again

## ADR-028: Waive 158 obligations
Status: accepted (2026-12-07)
Context: no recorded case exercises 158 obligations: `export:scripts/BuildProjectionDefinitions.java#main`, `export:scripts/I18nSimilarStrings.java#main`, `export:scripts/SyncEditorLayerIndex.java#main`, `export:scripts/TagInfoExtract.java#main`, `export:scripts/TaggingPresetSchemeWikiGenerator.java#main`, `export:src/org/openstreetmap/josm/actions/AlignInCircleAction.java#buildCommand`, `export:src/org/openstreetmap/josm/actions/AutoScaleAction.java#zoomToSelection`, `export:src/org/openstreetmap/josm/actions/ExtensionFileFilter.java#updateAllFormatsImporter`, `export:src/org/openstreetmap/josm/actions/OpenBrowserAction.java#confirmLaunchMultiple`, `export:src/org/openstreetmap/josm/actions/ReverseWayAction.java#reverseWay` and 148 more, listed in rust/obligations-decisions.toml
Decision: waived, because owner-approved waiver 2026-12-07, item 18: structurally unbridgeable
Consequences: `app lift` no longer stops on them, and nothing proves the lifted program reproduces them; delete the entry from the decisions file to make them block again

## ADR-029: Waive 163 obligations
Status: accepted (2026-12-07)
Context: no recorded case exercises 163 obligations: `error:src/org/openstreetmap/josm/actions/AlignInCircleAction.java#buildCommand:throw new InvalidSelection();`, `error:src/org/openstreetmap/josm/actions/AlignInCircleAction.java#buildCommand:throw new InvalidSelection();~2`, `error:src/org/openstreetmap/josm/actions/AlignInCircleAction.java#buildCommand:throw new InvalidSelection(tr("Cannot determine center of ci`, `error:src/org/openstreetmap/josm/actions/AlignInCircleAction.java#buildCommand:throw new InvalidSelection(tr("Not enough nodes to calculate`, `error:src/org/openstreetmap/josm/actions/AlignInCircleAction.java#buildCommand:throw new InvalidSelection(tr("One or more nodes involved in`, `error:src/org/openstreetmap/josm/actions/AlignInCircleAction.java#buildCommand:throw new InvalidSelection(tr("Please select only one node a`, `error:src/org/openstreetmap/josm/actions/CombineWayAction.java#combineWaysWorker:throw new IllegalArgumentException("Cannot combine ways of m`, `error:src/org/openstreetmap/josm/actions/JoinAreasAction.java#findBoundaryPolygons:throw new JosmRuntimeException("Join areas internal error.")`, `error:src/org/openstreetmap/josm/actions/JoinAreasAction.java#fixTouchingPolygons:throw new JosmRuntimeException("Join areas internal error.")`, `error:src/org/openstreetmap/josm/actions/MergeNodesAction.java#selectTargetLocationNode:throw new IllegalArgumentException("empty list");` and 153 more, listed in rust/obligations-decisions.toml
Decision: waived, because owner-approved waiver 2026-12-07, item 18: error paths on unbridged units
Consequences: `app lift` no longer stops on them, and nothing proves the lifted program reproduces them; delete the entry from the decisions file to make them block again

## ADR-030: Attest 6 families: export, command, flag, route, env, error-path
Status: accepted (2026-12-07)
Context: the ledger cannot prove these families complete (`export`: partial, 1577 listed, 2 not listed; `command`: unknown, 0 listed, 2 not listed; `flag`: unknown, 0 listed, 2 not listed; `route`: unknown, 0 listed, 2 not listed; `env`: unknown, 0 listed, 2 not listed; `error-path`: partial, 164 listed, 2 not listed)
Decision: attested by a person, because Owner-approved 2026-12-07 (item 20): the owner vouches these families are complete enough for ROSM. export/error-path are partial only because the remainder is unbridgeable (waived in ADRs 020-029); command/flag/route/env are detector-recognised surfaces that cannot be proven exhaustive.
Consequences: `app lift` accepts the family as it is listed today; the attestation stops holding as soon as the ledger of the family changes, and a new one is then needed

## ADR-031: WASM plugin host — wasmi interpreter, JSON ABI, opt-in feature
Status: accepted (2026-12-09)
Context: ADR-017 deferred third-party plugins to "WASM later". The compiled-in `Plugin` trait and registry exist (M5 first slice), but no third-party code can run. The box has 7.8 GiB RAM, builds with one rustc job, and no `wasm32` Rust target, so the runtime must be pure Rust, cheap to build, and testable without an extra target.
Decision:
- Use `wasmi` 2, a pure-Rust interpreter, behind the off-by-default `wasm` feature of `rosm-core`. A plain core build stays interpreter-free; `rosm-gui` enables the feature because that is where plugins are listed. `wasmtime` is rejected: its Cranelift JIT needs more build memory and is unnecessary for small hooks.
- The host ABI is JSON over the guest's linear memory. The host writes the data-set JSON at offset 0, passes `(ptr, len)` to the guest, and the guest returns a packed `(ptr << 32) | len` `i64`. Guest exports: `plugin_id`, `plugin_name`, optional `plugin_description`, `validate`, `map_overlays`, and `memory`. The only import is `env.log(level, ptr, len)`.
- Limits are fixed host constants: module <= 512 KiB, one linear memory <= 4 MiB, input <= 1 MiB, output <= 1 MiB, 50 M fuel per call, no imports other than `env.log` (no WASI, no filesystem, no network), and capped finding/overlay counts.
- `WasmPlugin` implements the existing `Plugin` trait and is loaded from `~/.config/rosm/plugins/*.wasm` (or `ROSM_PLUGINS_DIR`), so the registry and Preferences tab need no second plugin model. Bad modules are skipped with a reason instead of panicking; enable/disable state uses the existing `[plugins]` table.
- Tests and the example guest use the `wat` parser bundled with wasmi, so no `wasm32` target is needed. A real guest is built with `rustup target add wasm32-unknown-unknown` and `cargo build --target wasm32-unknown-unknown --release`.
Consequences: The host adds roughly one interpreter dependency to the GUI build, not to the headless core or app. Guests can add findings and overlays only; they cannot edit the document, read files, open sockets or hang the editor. The `Plugin` trait now returns `&str` instead of `&'static str` so a loaded guest can own its metadata.

## ADR-032: WASM plugin ABI v2 — map modes and atomic edit ops
Status: accepted (2026-12-12)
Context: ADR-031 concluded that a WASM guest can add findings and overlays but cannot edit the document. The next round ports JOSM's buildings_tools plugin on top of this host, so a guest needs a map mode that receives pointer events and can edit the active layer. ADR-031's "cannot edit" consequence is superseded by the allow-list below; everything else in ADR-031 (wasmi, JSON over linear memory, trust, module/memory/IO limits, no WASI/filesystem/network) still holds.
Decision:
- Version handshake: a guest may export `abi_version() -> i32`. Absent means 1. The host accepts 1 and 2 and refuses any other version at load with a reason. A v1 guest is unchanged: same required exports, same input JSON, same limits, and the v2 exports below are ignored unless `abi_version >= 2`.
- `map_modes() -> i64` (optional, v2) returns the packed JSON array `[{"id":"buildings","name":"Buildings","icon":"buildings","shortcut":"B","cursor":"crosshair"}]`. `icon` is required and must be a host icon name (currently only `buildings`); `shortcut` and `cursor` are optional (cursor defaults to `crosshair`). At most 32 modes. `id` is 1–64 bytes of ASCII letters, digits, `-`, `_`, `.`; `name` is 1–160 characters; `shortcut` is at most 32 bytes of ASCII letters, digits and `+` and must be unique among the plugin's modes; `cursor` is one of `crosshair`, `default`, `grab`, `grabbing`, `move`, `pointer`. An unknown icon or cursor, a duplicate id or shortcut, or an entry over a limit is a plugin problem: that mode is skipped and the module still loads. The GUI additionally refuses a shortcut that collides with a built-in command and reports it. A module that offers modes without exporting `map_mode_event` gets a problem and no modes.
- `map_mode_event(ptr: i32, len: i32) -> i64` (optional, v2) receives one event JSON and returns packed JSON. The event is:
  `{"kind":"press","mode":"buildings","screen":[400.0,300.0],"lat":52.5,"lon":13.4,"buttons":1,"modifiers":{"shift":false,"ctrl":false,"alt":false},"size":[800.0,600.0],"data":{"nodes":10,"ways":2,"relations":0},"selection":{"nodes":[7],"ways":[],"relations":[]}}`
  `kind` is `press`, `drag`, `release`, `move`, `doubleclick` or `escape`. `screen` is in screen points relative to the map canvas and `size` is the canvas size. `lat`/`lon` are the geographic point under the pointer, or `null` for an Escape. `buttons` is a bitmask (1 primary, 2 secondary, 4 middle). `data` counts the active layer's primitives and `selection` lists the selected ids by type. `kind` is serialised first so a tiny guest can branch on one byte, but guests must still parse the JSON rather than rely on field offsets.
  - ABI v2.1 adds one additive field, `selection_geometry`: `{"nodes":[{"id":1,"lat":52.5,"lon":13.4}],"ways":[{"id":2,"nodes":[{"id":3,"lat":..,"lon":..}]}]}`. It carries the coordinates of the selected primitives so a guest can align an edit to a selected way; a guest that ignores it stays compatible, so `abi_version` remains 2. The cap counts node entries across selected nodes and the nodes of selected ways: the first 5000 are sent, a way may be cut at the cap, and `"truncated":true` is present when anything did not fit. Missing primitives are skipped.
  - ABI v2.2 adds three more additive pieces, so `abi_version` remains 2 and a guest opts in by reading them. The event gains `hover`: the host's own hit test under the pointer, with the same priority the select tool uses, as `null`, `{"kind":"node","id":7,"lat":..,"lon":..}` or `{"kind":"way","id":9,"segment":2,"lat":..,"lon":..}` (the pointer projected onto that segment). The answer gains `preview`: `{"polylines":[[[lat,lon],...],...],"nodes":[[lat,lon],...],"circle":{"center":[lat,lon],"radius_m":12.5}}`, capped at 64 polylines, 4096 polyline coordinates and 256 nodes. The host paints it as a temporary overlay in the map mode's accent colour (dashed polylines, hollow corner nodes) above the map data and below the cursor; it is never an edit and never enters the undo history, and an absent or empty preview clears it. A malformed preview is a semantic refusal (status message, preview cleared), not a guest kill. The new op `{"op":"insert_node","way":9,"lat":..,"lon":..,"as":"p1"}` inserts a node into the nearest segment of that way when the point is within 5 m of it, and names the node for later ops of the same event as `{"ref":"p1"}` (`add_way` node entries accept the same ref). At most 32 refs per event; an unknown ref, a way without a segment within tolerance, or a ref name declared twice refuses the whole event with no partial edit. The inserted node and the way change in the same undo step as the rest of the event.
  - ABI v2.3 adds two more additive pieces, so `abi_version` remains 2 and a guest opts in by reading them. The event gains key presses while a plugin map mode is active: `{"kind":"key","key":"z","alt":true,"ctrl":false,"shift":false,"repeat":false,...}`. `key` is a lower-case letter, `escape`, `backspace` or `enter` (at most 16 bytes); this round the host forwards letters, Backspace and Enter, while keys the host itself uses - Escape, and the mode's own shortcut - keep working as before and are never swallowed by a guest. The key fields follow `kind` immediately so a tiny guest can branch on the kind byte and then read the key byte. A key event repeats the last pointer position in `lat`/`lon` (null when the mode has not seen a pointer yet), so a guest can update its preview after a shape switch; it carries no new coordinates of its own. The answer gains `cursor_angle`: degrees clockwise from screen up, optional. It must be finite and is normalised to 0..360; it rotates only the map cursor sprite the host paints for the mode while a preview is active, never the system pointer. An absent field, or 0, is the default upright orientation.
  - ABI v2.4 adds refs on more ops and relation/delete edits, so `abi_version` remains 2. `add_node` and `add_way` accept `"as":"b1"`, the same ref namespace `insert_node` already uses: at most 32 refs per event, a duplicate name, an unknown ref or a ref of the wrong type refuses the whole event. Three ops join the list: `{"op":"add_member","relation":20,"type":"way","id":{"ref":"b1"},"role":"outer"}` adds one membership (`id` is a number or a ref; a duplicate member with the same role is a semantic refusal), `{"op":"remove_member","relation":20,"type":"node","id":7,"role":"label"}` removes exactly one membership (a missing one is a semantic refusal), and `{"op":"delete","type":"node","id":7}` deletes a primitive, refused while a live way or relation still references it - the same op list may remove the reference or delete the referrer. One event carries at most 64 membership/delete ops, a role is at most 255 bytes, and the relation must exist and not be deleted; all of it applies inside the same single undoable command. The event gains `address_nodes`: the `addr:housenumber` nodes of the current view (non-deleted, capped at 500) as `[{"id":7,"lat":..,"lon":..,"tags":{...},"parents":[{"relation":20,"role":"label"}]}]`, with at most 16 parents per node, so the Buildings tools can copy an address onto a new building and delete the node in one undoable command.
- The answer is `{"ops":[...],"status":"...","consumed":true}`; `status` and `consumed` are optional (default no status, `false`). Ops are `{"op":"add_node","lat":52.5,"lon":13.4,"tags":{"amenity":"bench"}}`, `{"op":"add_way","nodes":[1,{"lat":52.5,"lon":13.4}],"tags":{...},"select":true}`, `{"op":"set_tags","type":"way","id":2,"tags":{...}}`, `{"op":"select","type":"node","id":7}`, `{"op":"clear_selection"}` and `{"op":"message","text":"..."}`. `tags` defaults to empty. `set_tags` merges the given keys into the primitive's tags (other keys stay) and marks it modified. Within one `add_way`, coordinate entries at the same position reuse one created node, so `[a, b, a]` is a genuinely closed ring. ABI v2.1 adds the optional `select` flag on `add_way` (default `false`): the host selects the created way, because the guest cannot know the id the host will assign; a following `clear_selection` still wins if it comes later in the list.
- Application: the host turns the ops into ONE `Editor` command ("Plugin map mode") on the active data layer, using that layer's id generator. Undo/redo, the dirty flag, marker bits and the active layer therefore behave exactly as a user edit. Every op is checked inside the same command, so a bad one rolls the whole list back: no partial edit and no undo entry. An event with only `select`/`clear_selection`/`message` ops changes no data and adds no undo step. The `select` ops are applied to the GUI selection in order. A guest cannot name another layer, and has no file, clipboard, upload or process access.
- Limits: at most 4096 ops per event, 2000 node entries per `add_way`, 255 tags per op, 255-byte tag key or value (non-empty key, no control characters), finite WGS84 coordinates (lat ±90, lon ±180), 1024-character status, 2048-character message. Module 512 KiB, memory 4 MiB, input and output 1 MiB stay as in ADR-031. Fuel stays at 50,000,000 per call: the v2 WAT test guests, including the looping-guest test at a deliberately tiny budget, show a small guest needs far less, so no increase was needed.
- Failure policy: invalid JSON, a trap or fuel exhaustion disables the guest for the rest of the session with a status message, a log line and a Preferences entry; later calls are no-ops. Semantic refusals (too many ops, bad coordinate, long tag, unknown type, missing primitive) leave the guest running with a status message and no edit.
- State: every hook still gets a fresh store (ADR-031), except an active map mode, which keeps one instance between its pointer events so a guest can hold a half-drawn gesture. The instance is dropped when the mode is entered or left (`Plugin::reset_map_mode`), fuel is replenished for every event, and a trapped store is dropped instead of reused.
- The host enables wasmi's `portable-dispatch` feature. Its tail-call backend relies on the optimiser turning the dispatch into real tail calls; in an unoptimised build every executed instruction otherwise adds a host stack frame and a moderately long guest run overflows the thread stack.

Consequences: guests may now edit the document, but only through this op allow-list on the active layer. ADR-031's "they cannot edit the document" consequence no longer holds; its other consequences do. The GUI adds a toolbar toggle per mode, wires the shortcut, names the mode in the status bar, and forwards canvas events while it is active. A future edit kind must extend the op list and bump `abi_version` if it is not backward compatible. The contributor-facing walkthrough and the ABI tables live in `rust/gui/plugins/README.md`, with two buildable example guests under `rust/gui/plugins/examples/`.

## ADR-033: Agent API - one core command surface, loopback HTTP and MCP

Status: accepted (2026-12-15)
Context: JOSM offers RemoteControl (browser-style GET commands with a per-feature permission dialog) and a Scripting plugin (a Groovy/JS console), but no agent-native API. ROSM already has the pieces an agent needs: an undoable `Editor` in `rosm-core`, the ABI v2.4 map-mode op list with atomic refusal, a search grammar, a validator and a headless renderer. The open question is how to expose them without a second edit engine and without weakening the existing remote-control security model.
Decision:
- `rosm-core::agent::AgentSession` is the single command surface: it owns an `Editor`, the selection, a center/zoom view, layer metadata, the opened-file set and an optional write directory, and exposes serde request/reply types for `state`, `objects`, `edit`, `undo`, `redo`, `save`, `open`, `view`, `search`, `validate`, `screenshot`, `imagery` and `events`. It has no UI or HTTP types.
- `edit` takes the ABI v2.4 op list and converts it to `MapModeOp`; the batch runs through `Editor::apply_map_mode_ops`, so it is one undo entry, all limits apply and a refused op rolls everything back. There is no second edit path.
- Two transports sit on the same surface: a loopback HTTP JSON API (`POST /api/v1/<method>`, GET for read-only methods, long-poll `events`) and an MCP stdio server (protocol 2025-06-18, tools plus resources). Both are in `rosm-core`; `rosm-gui` wires them to the headless renderer with `--mcp` or `--agent-http <port> --token <t>`.
- Security is loopback bind plus a bearer token on every HTTP route, a 1 MiB body cap, and path rules in the session: `open` rejects `..` and requires a file, `save` writes only an opened path or a path whose canonicalized parent is under `--allow-write-dir`. The remote-control permission dialog is deliberately not reused: it needs a person, and the agent API only exists when a user starts it with a token.
- The MCP headless local mode (`--mcp [file.osm]`) is implemented first; attaching MCP to a running GUI through `--remote` is left for a later slice. `screenshot` returns `unavailable` when the session has no renderer.
Consequences: an agent can drive the editor through the same commands the GUI plugin host uses, with structured errors and revision-stamped events. The HTTP API is another loopback listener beside remote control, but with token auth instead of dialogs; it never uploads, downloads or fetches imagery. `rosm-core` gains serde/serde_json as always-on dependencies (they were already in the `wasm` feature), while the `wasm` feature now only gates `wasmi`. The protocol surface is versioned (`api: 1`) and documented in `rust/gui/AGENT-API.md`.

