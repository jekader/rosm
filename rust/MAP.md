# MAP — JOSM → Rust whole-app port

Goal: a standalone pure-Rust `josm` app that does what the Java original does (headless engine first, GUI later), with the Java original kept only as reference. Done only when `obligations --check` lists nothing and `app lift` has passed.

Current whole-port status, test counts and run instructions: [`PORT-STATUS.md`](PORT-STATUS.md).

## How to read this map
- `DECISIONS.md` — the ADRs (source of truth for what/why).
- `GLOSSARY.md` — domain terms → Rust names.
- `RULES.md` — behaviors the user has corrected (run `rust-anything rules` before porting).
- `research/` — dependency/trap research, one file per topic.
- `app-cases/` — recorded CLI cases (trycmd).
- `rust/PORT_MAP.md` — generated measured state (`rust-anything map --write`); this file is the plan and the claims.

## ADR index
ADR-001 shape (headless first, GUI later) · ADR-002 scope · ADR-003 entry point · ADR-004 equivalence · ADR-005 compatibility · ADR-006 dependencies · ADR-007 targets (Linux) · ADR-008 checkpoints · ADR-009 cutover · ADR-010 worktree · ADR-011 end-state scaffold · ADR-012 dependency decisions · ADR-013 app name ROSM · ADR-014 manual ports + normalizers · ADR-015 two-track process · ADR-016 GUI toolkit · ADR-017 extensions · ADR-018 editor done bar · ADR-019 M1 editor core.

## Process (ADR-015, 2026-12-06): two tracks
- **Track A — bridge/parity**: rust-anything unit ports where Java behavior is subtle and static. The dependency-ordered waves below are Track A's backlog.
- **Track B — editor core**: hand-ported OO core, verified against a Java oracle harness (scripted edit commands through JOSM classes, results diffed) and format round-trips. Milestones:
  - **M1 open-edit-save**: OSM XML/PBF read+write, data model, undo/redo, draw/move/delete/tag, save. — **done (first slice, 2026-12-06)**: `rust/rosm-core`; 22 workflow cases replay against the JOSM oracle, XML save is byte-identical, PBF read/write round-trips and JOSM reads the written PBF.
  - **M2 download-upload**: OSM API 0.6, changesets, conflict resolution, OAuth.
  - **M3 map GUI**: viewport, layers, selection, drawing tools, tag panel (first usable editor).
  - **M4 depth**: relations, presets, imagery, search/filters, styles, validators.
  - **M5 extensions**: plugin mechanism (traits now, WASM later). — **done (2026-12-09)**: a compile-time `rosm_core::plugin::Plugin` trait (validator findings and geographic map overlays), a startup registry with per-plugin enable state persisted in `[plugins]`, the Preferences → Plugins tab with a Reload plugins action, and two built-ins (FIXME checker, oneway arrows). The `wasmi` WASM host (ADR-031) sits behind the opt-in `wasm` feature: JSON ABI over linear memory, read-only validate/map_overlays hooks, per-call fuel and memory limits, modules loaded from `~/.config/rosm/plugins` (or `ROSM_PLUGINS_DIR`), with a trust warning for a guest outside the user plugin directory. No plugin signing or Java jar API.
- Parallel tracks run in separate worktrees/branches with disjoint files (GUI is its own crate `rust/gui`); claim units here before starting.

## Track A waves (reference backlog)
Wave order is dependency-driven, lowest first. Each unit: `open` → `claimed by <session> <date>` → `done` (gate + replay recorded).

- **Wave 0 — recording & front door** (no unit ports): `app record` the headless CLI; `app front-door`; `app replay` 100% at 100% fallback. — **done** (397 cases: `project`, `validate`, `--version`/`--help`; front door `rust/app` replays 100% at 0% fallback).
- **Wave 1 — coordinates & projections**: `data/coor`, `data/coor/conversion`, `data/projection/datum`, `data/projection/proj`, `data/projection`, `data/projection` CLI (`project` command).
- **Wave 2 — OSM data model**: `data/osm` (model, event, history, search, visitor, pbf), `data/protobuf`.
- **Wave 3 — I/O**: `io` (readers/writers: OSM XML, PBF, Compression), `io/session` (session file).
- **Wave 4 — validation**: `data/validation` (+ `routines`, `tests`, `util`), `data/tagging` (+ `ac`), MapCSS parser (`gui/mappaint/mapcss` — headless parser pulled out).
- **Wave 5 — editing geometry** (from `actions/`): simplify, orthogonalize, align, split, combine, join-areas as headless algorithms; `command` (undo).
- **Wave 6+ — GUI** (Swing → Rust toolkit), `render`, `runjosm`, imagery, remote control, audio, NMEA, plugins (plugins dropped, ADR-005).

The full unit list and port order come from `rust-anything analyze --whole-app` (see `rust/PORT_MAP.md` after `map --write`). This file does not copy it.

## State
| Unit | State |
|---|---|
| Wave 0 (recording + front door) | `done` |
| `data/coor` (`rust/coor-rs`) | `done` — gate passed, 358/358 cases (7 functions) |
| `data/coor/conversion` (`rust/conversion-rs`) | `done` — gate passed, 310/310 cases (3 functions) |
| `tools/date` (`rust/date-rs`) | `done` — gate passed, 17/17 cases (1 function) |
| `data/sources` (`rust/sources-rs`) | `blocked` — diff 221/221, but gate flags the hardcoded CLDR country table ("recorded values"/"reading the recording") |
| `data/projection/datum` (`rust/datum-rs`) | `done` — gate passed, 453/453 cases (5 functions) |
| `data/projection/proj` | `done` (manual) — all 14 `Proj` classes and `locateUtmZone` are ported in `rust/app/src/proj.rs`; the bridge unit itself stays `kept` because `locateUtmZone` takes `LatLon` |
| `data/projection` (`rust/projection-rs`) | `blocked` — non-error cases match (440/926); error cases fail: JOSM's `ProjectionConfigurationException` is a **checked** `Exception`, which the Java bridge cannot raise (it only constructs `RuntimeException` subclasses) |
| `project` command (manual port, in `rust/app`) | `done` — `app replay` 397/397 at **0% fallback** (incl. `--version`/`--help`, `validate`); wired to `conversion-rs` (DMS coordinate parser) |
| `validate` command (manual port, in `rust/app`) | `done` — all 397 cases replay at **0% fallback**; wired to `validation-util-rs` (TagChecker's `Entities.unescape`); reads OSM XML (including `<bounds>`); every JOSM validator test class is ported: Addresses, BarriersEntrances, Coastlines, ConditionalKeys, ConnectivityRelations, CrossingWays (Boundaries + SelfCrossing + Ways), CycleDetector, DirectionNodes, DuplicateNode, DuplicateRelation, DuplicateWay, DuplicatedWayNodes, Highways, InternetTags (URL/e-mail/domain/IP validators), Lanes, LongSegment, MapCSSTagChecker (parser-driven validator stylesheets), MultipolygonTest (roles/repeated, style/closedness, nesting, shared/equal rings), NameMismatch, OpeningHourTest (hand-ported OpeningHoursParser), OverlappingWays, PowerLines, PublicTransportRouteTest, RelationChecker (preset roles, member expressions, loops), RightAngleBuilding, SelfIntersectingWay, SharpAngles, SimilarNamedWays, TagChecker (multipolygon tags), Turnrestrictions, UnclosedWays, UnconnectedWays (highways/railways/waterways/natural/power), UntaggedNode, UntaggedWay, WayConnectedToArea, WronglyOrderedWays; writes MapRoulette GeoJSON |
| OSM data model + OSM XML reader (`rust/app/src/osm.rs`) | `done` (first slice) — flat `node`/`way`/`relation` reader, ordered tags, geometry, data source bounds |
| MapCSS engine (`rust/app/src/validate/mapcss`) | `done` for the validator subset — base/tag/class/pseudo-class conditions, expressions (`eval`, `inside`, functions), and child, parent, sibling, subset/superset and crossing selectors; every rule of every validator stylesheet parses |
| `data/validation/util` | `partial` (manual, in `rust/app/src/validate/util.rs`) — Entities.unescape, AggregatePrimitivesVisitor, ValUtil.getSegmentCells; the `ValUtil.getWaysInCell` cell walk is inlined in the `SimilarNamedWays` port (`validate/similar_named_ways.rs`). `NameVisitor`/`MultipleNameVisitor` are `blocked` on the GUI wave: they produce Swing `Icon`/`JLabel` display names through JOSM's display-name formatter, which the headless CLI never needs |
| `io/session` | `done` (manual, in `rust/app/src/session.rs`) — `.jos`/`.joz` read/write for OSM data layers, viewport/projection metadata, zip archive reader/writer; GPX/imagery/marker/note layers stay in the original |
| `project` command math (CustomProjection, Proj) | `done` (manual, `rust/app/src/proj.rs`) — all 14 `Proj` classes hand-ported and recorded against JOSM: lonlat, merc, tmerc, lcc, eqc, sinu, cass, stere, sterea, somerc, aea, laea, aeqd, omerc |
| actions geometry — orthogonalize (`rust/rosm-core/src/orthogonalize.rs`) | `done` (headless) — the full `OrthogonalizeAction` algorithm: best-fit heading, reference (heading) nodes, closed ways, single-node moves, way grouping, nodes-only ring; unit tests mirror JOSM's `OrthogonalizeActionTest` and eight `orthogonalize` workflow cases are recorded against the Java action |
| actions geometry — align (`rust/rosm-core/src/align.rs`) | `done` (headless) — `AlignInLineAction` line/intersection geometry and selection cases; recorded against JOSM |
| actions geometry — distribute (`rust/rosm-core/src/distribute.rs`) | `done` (headless) — `DistributeAction` way and node distribution, selection checks and self-crossing/off-way rejections; recorded against JOSM |
| actions geometry — join-areas (`rust/rosm-core/src/join_areas.rs`) | `done` (headless) — the assembly core (`collectMultipolygons`, `markWayInsideSide`, `WayTraverser`, `findBoundaryPolygons`, `fixTouchingPolygons`, `findPolygons`, `wayInsideWay`) and the command side (`join`/`joinAreas`: intersection insertion, splitting, `keepOlder`, ring join, relation fixup, tag moving); recorded against JOSM with the `join_areas` workflow oracle command (canonical diff for throw-away ids and ring rotation) |
| search criteria `timestamp:`, `wayLength:`, `areaSize:` | `done` (manual, `rust/app/src/search.rs`) — fixed-layout date parser, great-circle way length, EPSG:54008 area for closed ways and multipolygon relations (`rust/app/src/multipolygon.rs` ports the area path of JOSM's `Multipolygon`: `joinWays`, inner-to-outer matching, holes) |

### Track B state (editor core)
| Unit | State |
|---|---|
| OSM data model + id generator (`rust/rosm-core/src/model.rs`) | `done` (M1) — ordered tags, OSM metadata, deleted/modified flags, JOSM id ordering, per-type negative id generator |
| OSM XML read/write (`src/xml.rs`) | `done` (M1) — JOSM `OsmWriter` layout; byte-identical save for the recorded workflow case; reads `action`/`visible`/version metadata |
| OSM PBF read/write (`src/pbf.rs`, `src/inflate.rs`) | `done` (M1) — header/data blobs, string table, dense and non-dense nodes (plain nodes written dense), ways, relations; full Info metadata write (version/visible/timestamp/changeset/uid/user); zlib decode (stored/fixed/dynamic Huffman), raw + stored-zlib write; JOSM cross-reads the written PBF |
| Undo/redo command stack (`src/editor.rs`) | `done` (M1) — snapshot-based, exact composite undo/redo, ids never reused |
| Edit commands | `done` (M1) — add/move/delete node, draw/extend way, split, combine, reverse, merge nodes, tag set/remove |
| Workflow oracle (`rust/workflow-cases`) | `done` (M1) — Java harness through JOSM commands, 22 recorded cases, `cargo test` diffs dumps and saved XML |
| Relations in edit commands | `done` (M1) — split rewrites members around the retained chunk (direction-aware), combine/merge resolve member decisions like `CombinePrimitiveResolverDialog`; 8 relation workflow cases |
| Reverse directional tag correction | `done` (M1) — JOSM `ReverseWayTagCorrector` ported (oneway/incline/direction, left/right, forward/backward, node tags, relation roles); oracle keeps `tag-correction.reverse-way=true` |
| Full metadata in PBF (timestamp/user/changeset on write) | `done` (M1) — Info written for nodes/ways/relations; nodes without metadata go to DenseNodes |
| OSM API 0.6 client (`rust/rosm-core/src/api`) | `done` (M2 first slice) — capabilities, bbox map download, object-id downloads (`/0.6/node/1`), changeset create/close, diff upload, typed 409 conflicts; upload purges uploaded tombstones; OAuth2 token refresh in the core and authorization (browser redirect + code exchange) in `rust/gui`; the CLI stays bearer-token only |
| App/GUI wiring to `rosm-core` | `done` (M1/M2) — `rust/app` path-depends on the core (`validate` opens OSM XML through it; `rosm edit` runs a workflow script and saves) and `rust/gui` consumes the core's model, editor and API client after its branch merge |
| Plugin trait + registry (`rust/rosm-core/src/plugin.rs`) | `done` (M5) — `Plugin` with id/name/description, `default_enabled`, `source_path`, `validate(&DataSet) -> Vec<ValidationError>` and `map_overlays(&DataSet) -> Vec<MapOverlay>` (markers, lines, arrows in geographic coordinates); `Registry` separates saved preferences from the active set, and derives the GUI overlay cache from its revision. `WasmPlugin` (`src/plugin/wasm.rs`, `wasm` feature) loads `.wasm`/`.wat` guests from the plugin directory through the same trait |
| Built-in plugins + Preferences (`src/plugin/builtin.rs`, `rust/gui/src/ui/preferences.rs`) | `done` (M5) — FIXME checker (validator test "FIXME tags" plus red markers) and oneway arrows; Preferences → Plugins lists name/description/enabled/source, persists `[plugins]`, applies at the next start and offers Reload plugins to apply now; it warns when a guest sits outside the user plugin directory; GUI projects overlays after data layers and grid |

## Per-unit loop (Java) — how to run it
Use the **CLI** at `/home/jekader/Downloads/rust-anything` (not the MCP tools), because the MCP server has no `CLASSPATH` and Java `record`/`diff`/`gate` fail without it. Once (after `ant dist`):
```
ant test-compile   # compiles test classes into test/build/{unit,functional,performance}
export CLASSPATH="build:test/build/unit:test/build/functional:test/build/performance:$(find ~/.ivy2/cache -name '*.jar' ! -name '*-sources.jar' ! -name '*-javadoc.jar' | sort | tr '\n' ':')"
```
Then per unit: `bridge --end-state scaffold` → `record` → write `src/port.rs` → `build` → `diff` (N/N) → `gate`. App-level steps (`app record/replay/front-door/wire/lift`) can use the MCP tools; `app wire` runs `gate` internally, so run it via the CLI too. `app wire` needs `--command` — a library unit like `coor-rs` is not wired on its own; it is consumed by the unit whose command reaches it.

## Open questions
- Which Rust GUI toolkit for the later GUI wave (decided then, not now).
- Exact crate per dependency — pending `rust/research/*.md` (ADR-006).

## Out of scope (for now)
Swing/AWT GUI (later wave), Java plugin API, non-Linux packaging, production cutover.
