# HANDOFF — JOSM → Rust port (ROSM)

Snapshot for a fresh session. Pointers only; read the files for detail.

## Where the port stands
- **Branch/worktree:** `rust-port` at `/home/jekader/code/josm-rust`. `master` is the untouched reference.
- **App name:** ROSM (Rust OSM) — binary `rosm` (ADR-013). CLI output stays byte-for-byte with the Java original (`--version` still prints `JOSM/1.5 …`), per ADR-004.
- **App replay:** **397/397 at 0% fallback** (original and `--build rust/app/target/debug/rosm`); the whole recorded CLI is answered by Rust.
- **Pure Rust front door (2026-12-07):** `rust/app` has no Java path (`src/original.rs` deleted). `app wire` registered four units — `project`→`conversion-rs`, `validate`→`validation-util-rs`, `edit`→`osm-utils-rs`, root `rosm`→`i18n-rs` — and `app lift` now refuses only on the six unattested families.
- **Gated bridge units (`app lift` targets):** `coor-rs`, `conversion-rs`, `datum-rs`, `date-rs`, `search-rs`, `validation-util-rs` (Entities.unescape), `utils-rs` (30 Utils helpers), `visitor-paint-rs` (TileZXY xToLon/yToLat), `mapcss-functions-rs` (34 MapCSS Functions), `osm-utils-rs` (5 OsmUtils helpers), `language-info-rs` (getJavaLocaleCode), `conditional-keys-rs` (4 ConditionalKeys predicates), `color-helper-rs` (float2int/int2float), `exif-reader-rs` (orientation predicates), `get-capabilities-parse-helper-rs` (crsToCode), `geometry-rs` (getNormalizedAngleInDegrees), `i18n-rs` (marktr/marktrc/escape), `oauth-parameters-rs` (getHost), `osm-api-rs` (normalizeApiUrl), `remote-control-rs` (getVersion), `split-way-command-rs` (special relation types), `text-utils-rs` (wrapLongUrl/stripUrl), `httpclient-rs` (HttpClient.isRedirect), `overpassdownloadreader-rs` (OverpassDownloadReader.fixQuery), `uploaddialogmodel-rs` (UploadDialogModel.isCommentOrSource), `changesetclosedexception-rs` (ChangesetClosedException.errorHeaderMatchesPattern) and `josmdecimalformatsymbolsprovider-rs` (JosmDecimalFormatSymbolsProvider.parseDouble) — all gate-passed. `projection-rs` (checked exceptions) and `sources-rs` (CLDR data table) are **blocked by the bridge/gate**; see ADR-014.
- **`project` command:** pure Rust in `rust/app` (`proj.rs`), 0% fallback.
- **`validate` command:** pure Rust in `rust/app` (`osm.rs`, `validate/`, `geojson.rs`, `units/validate.rs`). Every JOSM validator test class is ported: Addresses, BarriersEntrances, Coastlines, ConditionalKeys, ConnectivityRelations, CrossingWays (Boundaries + SelfCrossing + Ways), CycleDetector, DirectionNodes, DuplicateNode, DuplicateRelation, DuplicateWay, DuplicatedWayNodes, Highways, InternetTags (with the URL/e-mail/domain/IP validators), Lanes, LongSegment, MapCSSTagChecker (parser-driven validator stylesheets), MultipolygonTest (roles/repeated, style/closedness, nesting, shared/equal rings), NameMismatch, OpeningHourTest (with a hand-ported OpeningHoursParser), OverlappingWays, PowerLines, PublicTransportRouteTest, RelationChecker (preset roles, member expressions, loops), RightAngleBuilding, SelfIntersectingWay, SharpAngles, SimilarNamedWays, TagChecker (multipolygon tags), Turnrestrictions, UnclosedWays, UnconnectedWays (highways/railways/waterways/natural/power), UntaggedNode, UntaggedWay, WayConnectedToArea, WronglyOrderedWays. The MapCSS engine covers the validator subset, including sibling, subset/superset and crossing selectors. OSM XML reader + model (with data source `<bounds>`), MapRoulette GeoJSON writer, CLI/log lines, missing-input stack trace.
- **Wave 4:** all validator test classes and the MapCSS selector set are ported. `io/session` is ported manually for OSM data layers (`rust/app/src/session.rs`, `.jos`/`.joz`). `data/validation/util` is partially ported (Entities, aggregation, segment cells).
- **Wave 5 (2026-12-06):** the projection manual math is complete — all 14 `Proj` classes are hand-ported in `rust/app/src/proj.rs`. The actions geometry is headless in `rust/rosm-core`: `orthogonalize.rs` (OrthogonalizeAction: the full JOSM algorithm — heading/reference-direction selection, closed ways, single-node moves, way grouping and the nodes-only ring; unit tests mirror JOSM's `OrthogonalizeActionTest` and eight `orthogonalize` workflow cases are recorded against the Java action), `align.rs` (AlignInLineAction), `distribute.rs` (DistributeAction) and `join_areas.rs` (JoinAreasAction assembly core + command side: intersection insertion, splitting, relation fixup; recorded via the `join_areas` workflow oracle command). Search criteria `timestamp:`, `wayLength:` and `areaSize:` (closed ways) are done in `rust/app/src/search.rs`.
- **Track B / M2 (2026-12-06):** OSM API 0.6 client in `rust/rosm-core/src/api` (map download, object-id downloads through `download_url`, changeset create/close, diff upload, typed conflicts) wired into `rosm edit --download/--download-url/--upload`. A successful upload applies the server diff as one undo step and purges uploaded tombstones (`DataSet.cleanupDeletedPrimitives`). OAuth2 token refresh lives in the core client and the authorization flow (browser redirect, state check, code exchange) in `rust/gui`; the CLI stays bearer-token only (env/file).
- **Track B / M1 (new, 2026-12-06):** editor core in **`rust/rosm-core`** — data model, OSM XML read/write, OSM PBF read/write (zlib/DEFLATE decode, stored-zlib/raw write, dense-node write, full Info metadata), snapshot undo/redo, and add/move/delete/draw/extend/split/combine/reverse/merge/tag commands with relation-membership updates and JOSM's reverse tag correction. Verified by `rust/workflow-cases`: a Java harness runs each script through JOSM's command classes and `cargo test` diffs the canonical dump; XML save is byte-identical for the recorded case, and JOSM reads the Rust-written PBF. 60 workflow cases pass. `rust/app` path-depends on the core (validate opens through it; `rosm edit` runs a workflow script and saves). See ADR-019.

## Workflow-oracle verification (important)
`rust/workflow-cases/record.sh` re-records oracle dumps with `dist/josm-custom.jar` + ivy jars (JVM capped at `-Xmx2g`, one JVM at a time). `rust/rosm-core/tests/workflow_cases.rs` runs `rosm-workflow` for every case and diffs `expected.dump` (and `expected.osm` for save). `cargo test` in `rust/rosm-core` covers XML/PBF round-trips, inflate (stored/fixed/dynamic), and the recorded edit workflows. `./target/debug/rosm-pbf in.osm out.pbf` converts formats for manual JOSM cross-checks.

**60 cases now.** The M1 set was 26; 26 more were recorded for the later command families:
relation member add (append and at index), remove, move, role change, type change and sort;
purge; detach from relations; delete with references; delete detaching; multipolygon create
and update (inner rings, duplicate/non-way members, role rewrite); align in line and in
circle; create circle; distribute nodes and along a way; join node to way with and without
moving the node; unglue a shared node and a self-crossing way; simplify; split at a segment;
delete a way segment; mirror; close way; and orthogonalize (rectangle, L-shape,
closed building with a right-angle offset, two heading nodes, several ways
sharing nodes, a single selected node, nodes only, and two independent groups). How to add a case is in
`rust/workflow-cases/README.md`: fixture + script, record the JOSM side, copy the case into
`rust/rosm-core/tests/workflow-cases/cases/`, then run `cargo test --test workflow_cases`.

### Command → JOSM class → case
| Script command(s) | JOSM class | Recorded case(s) |
|---|---|---|
| `add_node`, `move_node`, `tag_set`, `tag_remove`, `draw_way`, `extend_way`, `delete`, `undo`, `redo`, `save` | `AddCommand`, `MoveCommand`, `ChangePropertyCommand`, `ChangeNodesCommand`, `DeleteCommand`, `UndoRedoHandler`, `OsmWriter` | `add-move-delete`, `draw-extend-way`, `tag-remove`, `undo-redo`, `save-roundtrip` |
| `split_way`, `split_segment` | `SplitWayCommand.split` (segment case after node insertion) | `split-way`, `split-way-relation`, `split-way-relation-multipolygon`, `split-way-relation-reverse`, `split-at-segment` |
| `delete_segment` | `DeleteCommand.deleteWaySegment` | `delete-way-segment` |
| `combine_ways` | `CombineWayAction.combineWaysWorker` | `combine-ways`, `combine-tags`, `combine-conflict`, `combine-ways-relation`, `combine-ways-relation-role-conflict` |
| `reverse_way` | `ReverseWayAction` / `ReverseWayTagCorrector` (`HeadlessReverseWay`) | `reverse-way`, `reverse-way-tags` |
| `merge_nodes` | `MergeNodesAction.mergeNodes` | `merge-nodes`, `merge-tags`, `merge-conflict`, `merge-nodes-relation*` |
| `join_areas` | `JoinAreasAction.join` | `join-areas-adjacent`, `-duplicate`, `-overlap`, `-relation` |
| `relation_add`, `relation_add_at`, `relation_remove`, `relation_move`, `relation_role`, `relation_type`, `relation_sort` | `ChangeMembersCommand`, `ChangeRelationMemberRoleCommand` | `relation-add-members`, `-remove-members`, `-move-member`, `-set-role`, `-set-type`, `-sort` |
| `purge` | `PurgeCommand.build` | `purge` |
| `detach` | `ChangeMembersCommand` (the "remove from relation" choice of `PropertiesMembershipChoiceDialog`) | `detach-from-relations` |
| `delete_refs` | `DeleteCommand.deleteWithReferences` | `delete-with-references` |
| `delete_detaching` | `DeleteCommand.delete` (dialogs answered with defaults) | `delete-detaching` |
| `create_multipolygon`, `update_multipolygon` | `CreateMultipolygonAction.createMultipolygonCommand` | `create-multipolygon`, `update-multipolygon` |
| `align_line`, `align_circle`, `create_circle` | `AlignInLineAction.buildCommand`, `AlignInCircleAction.buildCommand`, `CreateCircleAction.runOn` | `align-in-line`, `align-in-circle`, `create-circle` |
| `distribute_nodes`, `distribute_way` | `DistributeAction` | `distribute-nodes`, `distribute-along-way` |
| `join_node_way`, `join_node_way_move` | `JoinNodeWayAction` (command phase: `ChangeNodesCommand` + `MoveCommand`) | `join-node-to-way`, `join-node-to-way-move` |
| `unglue`, `unglue_way` | `UnGlueAction` | `unglue-shared-node`, `unglue-self-crossing` |
| `simplify` | `SimplifyWayAction.createSimplifyCommand` | `simplify-way` |
| `close_way`, `mirror` | `ChangeNodesCommand` (draw-mode close), `MirrorAction` | `close-way`, `mirror-nodes` |
| `orthogonalize` | `OrthogonalizeAction.orthogonalize` | `orthogonalize-rectangle`, `-l-shape`, `-closed-building-offset`, `-two-nodes`, `-several-ways`, `-single-node`, `-nodes-only`, `-groups` |

### Known differences (deliberate, no recorded case)
| Area | Difference from JOSM | Reason |
|---|---|---|
| Undo granularity of split-at-segment | ROSM inserts the node and splits as one undoable command; JOSM records the insertion and the split separately. | The case is marked `canonical`, which ignores undo/redo counts but compares all data. |
| Negative id allocation | JOSM consumes throw-away ids (outside-world check nodes in create-circle, discarded ways in delete-way-segment); ROSM allocates one id per kept primitive. | Ids are arbitrary; `canonical` cases relabel negative ids and still compare coordinates, references and tags. |

Commands that are GUI-interaction-only in JOSM have no headless counterpart and therefore no
case: parallel way, extrude, rotate/scale by drag, and paste (map-view/clipboard driven).


## How `validate` is verified (important)
Recorded cases live in `rust/app-cases/`; fixtures in `test/data/rust-port/`, inputs in `rust/inputs-all.jsonl`. Two normalizers make JVM internals ignorable (ADR-014): local negative OSM ids (`localid`) and durations (`dur`); JOSM's disk cache is kept out of the sandbox (`/tmp/opencode/josm-cache-$$`). Re-record with `app record` using `rust/app-cases/rust-anything.json`'s run/effects/fresh settings, then `app replay --build rust/app/target/debug/rosm`.

Real-data parity: `rust/VALIDATOR-PARITY.md` and
`rust/validator-parity/run.sh` diff the GUI validator (rosm-core + MapCSS
checker) against JOSM's validator run headless on the Liechtenstein PBF, both
reading the same file. The Java harness is
`rust/validator-parity/java/ValidatorDump.java` — it loads
`dist/josm-custom.jar`, `MapPaintStyles` and `TaggingPresets` (the presets
matter for `RelationChecker`/`TagChecker`), and prints one TSV row per
`TestError`. `rosm-gui --validate-dump <out> <file>` is the ROSM side.

## The critical operational fact
Java unit steps **must run through the CLI**, not the MCP tools: the MCP server has no `CLASSPATH`, and `record`/`diff`/`gate` compile the Java source+test tree and fail without it.

```
cd /home/jekader/code/josm-rust
export ANT_HOME=/tmp/opencode/tools/apache-ant-1.10.14
export JAVA_HOME=$(dirname $(dirname $(readlink -f $(which java))))
$ANT_HOME/bin/ant test-compile   # once, after ant dist
export CLASSPATH="build:test/build/unit:test/build/functional:test/build/performance:$(find ~/.ivy2/cache -name '*.jar' ! -name '*-sources.jar' ! -name '*-javadoc.jar' | sort | tr '\n' ':')"
RA=/home/jekader/Downloads/rust-anything
$RA bridge <repo> <unit> --end-state scaffold   # crate in rust/<name>-rs
$RA record rust/<crate> && $RA build rust/<crate> && $RA diff rust/<crate> && $RA gate rust/<crate>
```

## Scale (the obligations registry)
`rust-anything obligations --check` (2026-12-07, merged tree): the inventory still lists **1577 exports** (public static methods) + **164 error paths**, with `command`, `flag`, `route` and `env` unknown (no Java detector yet; 2 sites each unlisted). The uncovered set went from **1713** (1549 export + 164 error-path) to **1635** (1472 export + 163 error-path) in the first slices, to **1619** (1456 export + 163 error-path) after gating `color-helper-rs` (2), `exif-reader-rs` (2), `get-capabilities-parse-helper-rs` (1), `geometry-rs` (1), `i18n-rs` (3), `oauth-parameters-rs` (1), `osm-api-rs` (1), `remote-control-rs` (1), `split-way-command-rs` (2) and `text-utils-rs` (2) — 16 exports, and to **1614** (1451 export + 163 error-path) after gating `httpclient-rs` (HttpClient.isRedirect), `overpassdownloadreader-rs` (OverpassDownloadReader.fixQuery), `uploaddialogmodel-rs` (UploadDialogModel.isCommentOrSource), `changesetclosedexception-rs` (ChangesetClosedException.errorHeaderMatchesPattern) and `josmdecimalformatsymbolsprovider-rs` (JosmDecimalFormatSymbolsProvider.parseDouble) — 5 exports. Remaining families: `export`, `error-path` (both partial), then `command`, `flag`, `route`, `env`.

Bridgeable-unit blockers seen this session (do not retry blindly):
- `actions/search/` `SearchAction`: static init reads `Config.getPref()` (null in the harness) → `ExceptionInInitializerError`; `getSearchExpressionHistory` is the only bridgeable export.
- `data/protobuf/` `ProtobufParser`: every export stays in Java (overloaded `convertByteArray`/`decodeZigZag`, `Number`-typed returns).
- `data/validation/OsmValidator`: `record` timed out before case 0 — the static init instantiates every core validator test class.
- `data/osm/AbstractPrimitive`: its static key-set getters read app-state fields (`uninteresting`, `discardable`, `workinprogress`).
- `gui/mappaint/mapcss/Functions.split` stays in Java: an empty separator splits UTF-16 surrogate halves, which the Rust wire cannot carry (the other 34 Functions gate-passed in `mapcss-functions-rs`).
- `data/validation/routines/DomainValidator.unicodeToASCII` needs Java's IDNA2003 nameprep (Unicode 3.2 tables); the `idna` crate is IDNA2008/UTS46 and mismatches on ß, emoji (unassigned in 3.2) and empty labels.
- `io/remotecontrol/` exports 3 functions but the recording threw on 212 of 213 cases: the harness never initializes `Config`/`TextTagParser` static state, so the cases check JVM initialization artifacts (ExceptionInInitializerError, NoClassDefFoundError), not app behavior.
- `io/audio/` is fully blocked by the bridge (its exports read `AudioPlayer.getInstance` app state).
- `gui/help/`, `gui/mappaint/loader/`, `gui/download/overpass/`, `data/oauth/` and `data/gpx/` leave only 1–2 exports each, all tied to app state (Preferences, `MainApplication`, Swing) or trivial.
- `tools/TextTagParser.java` cannot initialize in the recording harness (its static state needs the full JOSM app), so its 2 pure exports cannot be recorded.
- `tools/Mediawiki.getImageUrl`: it calls `Utils.md5Hex`, which the bridge keeps in Java (`MessageDigest.getInstance` app state), so the unit has no export left to bridge.
- `data/gpx/GpxExtension.findPrefix`: `record` always throws `ExceptionInInitializerError` from `GpxConstants` static init; `findNamespace` returns `XMLNamespace`.
- `tools/SearchCompilerQueryWizard.constructQuery`: bridged, but `record` throws `ExceptionInInitializerError` from `OsmPrimitiveType` static init.
- `io/UploadStrategySpecification.getUnspecifiedChunkSize`: bridgeable, but with a no-argument method as the only export the generated dispatcher leaves `args` unused, and clippy `-D warnings` fails it; `port.rs` cannot fix a generated file.
- `data/projection/Projections`: `getInit` and the `list*` exports are already covered; the rest are class-typed or overloaded, so re-bridging adds nothing.
- After a 2026-12-07 sweep of every uncovered export (source signatures plus `javap`), no pure bridgeable export remains beyond the ones above: the rest read app state, take or return classes/Swing objects, are overloaded, are variadic or generic, or need platform hooks, IDNA2003 or lone surrogates.
- `io/protocols/data/Handler.install` and other void-only units are refused by the bridge ("a port that does nothing would pass").
- `data/osm/DefaultNameFormatter`: `record` timed out before case 0 — its static init builds app-state display names.
- `actions/corrector/ReverseWayTagCorrector`: static init reads `AbstractPrimitive.getUninterestingKeys()` → `Config.getPref()` is null in the harness (`ExceptionInInitializerError`).
- `test/unit/.../TestUtils`: exports read system properties (`osm.oauth2`, the test data root), so the recording would hold this machine's values.
- `tools/PlatformManager`, `tools/PlatformHookWindows`, `tools/WinRegistry` and `tools/PlatformHookUnixoid`: platform hook state or Windows-only APIs (the last reads `/etc/os-release`).
- `tools/GuiSizesHelper`, `tools/HiDPISupport`, `tools/Shortcut`, `tools/Logging`, `tools/TaggingPresets`, `gui/mappaint/MapPaintStyles`, `gui/help/HelpUtil`, `actions/search/SearchAction`, `data/imagery/OffsetBookmark`, `gui/ConditionalOptionPaneUtil`, `actions/ExpertToggleAction`, `gui/download/DownloadDialog`, `actions/RestartAction`, `gui/layer/OsmDataLayer`, `data/Preferences`, `gui/widgets/JosmEditorPane` and `gui/MainApplication`: the remaining exports read Preferences/Config or Swing/static app state.
- `data/validation/tests/TagChecker.isTagInPresets`/`isTagIgnored`: read the preset state; `io/remotecontrol/RequestProcessor.getUsageAsHtml`: static handler map plus a checked `ReflectiveOperationException`.
- `data/oauth/OAuthParameters.getHost` is ported, but `normalizeCapabilitiesUrl` (`data/imagery/GetCapabilitiesParseHelper`) stays in Java: it throws `java.net.MalformedURLException`, a checked exception the bridge cannot raise.

The Java bridge takes only `public static` methods (scalar/array params); instance methods and class-typed functions stay in Java (e.g. `data/coor` kept `PolarCoor.computeAngle` and `QuadTiling.tile2LatLon` — they use `EastNorth`/`LatLon`). The OO core (DataSet, projection instances) is outside the registry; the app-level `project` command still needs a full Rust port to reach fallback-rate 0 at lift.

## Next (Track B, M1 finishing slices)
M1's finishing slices are done: relation membership in split/combine/merge, reverse directional
tag correction, PBF write-side metadata + dense nodes, and `rust/app` wired to `rosm-core`
(`validate` opens through the core; `rosm edit` runs a workflow script). Remaining:
1. Wire `rust/gui` to `rosm-core` after its `rosm-gui` branch merges.
2. Then M2 (download-upload) as scoped in MAP.md; Track A validator work stays low-intensity.

## Files to read
`rust/MAP.md` (plan + loop recipe + Track B state), `rust/DECISIONS.md` (ADRs 001–019; ADR-012 = crate decisions, ADR-014 = manual ports + recording normalizers, ADR-015–018 = two tracks/milestones, ADR-019 = M1 core), `rust/workflow-cases/README.md`, `rust/GLOSSARY.md`, `rust/RULES.md` (empty), `rust/research/*.md` (projections, osm-serialization, mapcss-validator, opening-hours), `rust/app-cases/replay-report.md`.

## Skill to load next
Whole-app port (rust-anything); Java traps in `docs/languages.md`; per-unit loop in SKILL.md.

## Obligations close-out (2026-12-07, owner item 18)

Owner decision item 18 approved waiving every remaining obligation. `obligations waive` was run on 2026-12-07 in ten category calls; it wrote ADR-020–ADR-029 and `rust/obligations-decisions.toml` (1614 items). `obligations --check` now reports **0 uncovered obligations**.

Each obligation is counted once under its primary blocker, first match in this order: error-path family; standalone `scripts/`; IDNA2003; surrogates; static-init hang; platform; app state; overload; varargs/generic signature; void-only or checked-exception structure; non-scalar class/Swing type. Signatures were read from the compiled tree with `javap`.

| Reason | Count | Waiver | Examples |
|---|---:|---|---|
| app state | 211 | ADR-021 | `export:src/.../ExpertToggleAction.java#addExpertModeChangeListener`, `export:src/.../data/Preferences.java#getAllPossiblePreferenceDirs`, `export:src/.../io/OsmApi.java#getOsmApi` |
| class/Swing types | 573 | ADR-022 | `export:src/.../BufferedImageCacheEntry.java#pngEncoded`, `export:src/.../StyledMapRenderer.java#isGlyphVectorDoubleTranslationBug`, `export:src/.../AutoScaleAction.java#autoScale` |
| overloads | 156 | ADR-023 | `export:src/.../AbstractMergeAction.java#askTargetLayer`, `export:src/.../DiskAccessAction.java#createAndOpenFileChooser` |
| variadics/generics | 277 | ADR-024 | `export:src/.../AlignInCircleAction.java#addMoveCommandIfNeeded`, `export:src/.../mappaint/mapcss/Functions.java#any` |
| platform | 24 | ADR-025 | `export:src/.../PlatformHookWindows.java#getCurrentBuild`, `export:src/.../WinRegistry.java#readString` |
| IDNA2003 | 1 | ADR-020 | `export:src/.../routines/DomainValidator.java#unicodeToASCII` |
| surrogates | 1 | ADR-026 | `export:src/.../mappaint/mapcss/Functions.java#split` |
| static-init hangs | 50 | ADR-027 | `export:src/.../corrector/ReverseWayTagCorrector.java#invertNumber`, `export:src/.../actions/search/SearchAction.java#getSearchExpressionHistory` |
| structurally unbridgeable | 158 | ADR-028 | `export:scripts/BuildProjectionDefinitions.java#main` (script), `export:src/.../AutoScaleAction.java#zoomToSelection` (void-only), `export:src/.../data/gpx/GpxTimeOffset.java#parseOffset` (checked exception) |
| error paths on unbridged units | 163 | ADR-029 | `error:src/.../AlignInCircleAction.java#buildCommand:throw new InvalidSelection();` |
| **total** | **1614** | | |

`app lift` was attempted again on 2026-12-07 after the wiring pass. It now refuses with **one** blocker:

```
- 6 families the ledger cannot prove complete and nobody attested: `rust-anything obligations attest export command flag route env error-path --reason "<why>" --repo .`
```

That is the owner's decision (task item 18 covers waivers only), so the lift stops there. The three former structural blockers are gone:

- **Units wired (2026-12-07):** `rust/app/rust-anything.json` now lists four units and the front door routes through them: `project` → `conversion-rs` (the DMS/coordinate parser in `proj.rs` is the unit's `parse_coordinate`), `validate` → `validation-util-rs` (`TagChecker`'s HTML-entity check is the unit's `Entities.unescape`), `edit` → `osm-utils-rs` (`rosm-core`'s reverse-tag correction reads OSM booleans through the unit), and the root command `rosm` → `i18n-rs` (help/version text goes through `I18n.marktr`). `src/main.rs` no longer calls `original::run`; `src/original.rs` is deleted and `src/fallback.rs` only touches the replay fallback log (so replay reports 0%, not "not reported").
- **Expected-output wildcards resolved (2026-12-07):** the three `...` lines were the standalone JOSM progress line that the `validate` recording wrapper already filters (`grep -vxF '...'`); the cases predated that filter. Re-recording with the same inputs and the same `run` removed exactly that line from each file (`validate-deprecated-fence`, `validate-layer-plus`, `validate-public-transport-route`), and `rust/app-cases/rust-anything.cases.json` now has `"wild": []` for all 397 cases. Under parallel recording the JOSM capabilities fetch occasionally retried (Service Unavailable / retry / progress lines); the wrapper now also filters that transient retry noise, so re-recording is stable without changing any case's input. Full replay: **397/397, fallback rate 0.0%**.

**Unattested families (still need `obligations attest`, owner decision):**
- `export` — partial; 1577 obligations, 2 sites unlisted (first `scripts/since_xxx.py:1`); the Java scan lists public static methods of public top-level classes, not instance methods, constructors, fields or nested types.
- `error-path` — partial; 164 obligations, 2 sites unscanned (first `scripts/since_xxx.py:1`).
- `command`, `flag`, `route`, `env` — unknown; 0 obligations each, no Java detector yet (2 sites unlisted each).
