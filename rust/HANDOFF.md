# HANDOFF — JOSM → Rust port (ROSM)

Snapshot for a fresh session. Pointers only; read the files for detail.

## Where the port stands
- **Branch/worktree:** `rust-port` at `/home/jekader/code/josm-rust`. `master` is the untouched reference.
- **App name:** ROSM (Rust OSM) — binary `rosm` (ADR-013). CLI output stays byte-for-byte with the Java original (`--version` still prints `JOSM/1.5 …`), per ADR-004.
- **App replay:** **391/391 at 0% fallback** (original and `--build rust/app/target/debug/rosm`); the whole recorded CLI is answered by Rust.
- **Gated bridge units (`app lift` targets):** `coor-rs`, `conversion-rs`, `datum-rs`, `date-rs` — all gate-passed. `projection-rs` (checked exceptions) and `sources-rs` (CLDR data table) are **blocked by the bridge/gate**; see ADR-014.
- **`project` command:** pure Rust in `rust/app` (`proj.rs`), 0% fallback.
- **`validate` command:** pure Rust in `rust/app` (`osm.rs`, `validate/`, `geojson.rs`, `units/validate.rs`). Tests ported: BarriersEntrances, ConditionalKeys, CrossingWays (Boundaries + SelfCrossing + Ways), DirectionNodes, DuplicateNode, DuplicateRelation, DuplicateWay, DuplicatedWayNodes, Highways, Lanes, LongSegment, MapCSSTagChecker (parser-driven validator stylesheets), MultipolygonTest (roles/repeated, style/closedness, nesting, shared/equal rings), NameMismatch, OverlappingWays, PublicTransportRouteTest, SelfIntersectingWay, SharpAngles, SimilarNamedWays, TagChecker (multipolygon tags), UnclosedWays, UnconnectedWays (highways/railways/waterways/natural/power), UntaggedNode, UntaggedWay, WayConnectedToArea. OSM XML reader + model, MapRoulette GeoJSON writer, CLI/log lines, missing-input stack trace.
- **Remaining in Wave 4:** the full MapCSS engine, the rest of the validator tests, and the remaining I/O/session units.

## How `validate` is verified (important)
Recorded cases live in `rust/app-cases/`; fixtures in `test/data/rust-port/`, inputs in `rust/inputs-all.jsonl`. Two normalizers make JVM internals ignorable (ADR-014): local negative OSM ids (`localid`) and durations (`dur`); JOSM's disk cache is kept out of the sandbox (`/tmp/opencode/josm-cache-$$`). Re-record with `app record` using `rust/app-cases/rust-anything.json`'s run/effects/fresh settings, then `app replay --build rust/app/target/debug/rosm`.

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
`rust-anything obligations --check` currently blocks on **1577 exports** (public static methods) + **164 error paths** across 159 units. The Java bridge takes only `public static` methods (scalar/array params); instance methods and class-typed functions stay in Java (e.g. `data/coor` kept `PolarCoor.computeAngle` and `QuadTiling.tile2LatLon` — they use `EastNorth`/`LatLon`). The OO core (DataSet, projection instances) is outside the registry; the app-level `project` command still needs a full Rust port to reach fallback-rate 0 at lift.

## Next (Wave 4, in order)
1. More `data/validation/tests` (e.g. MultipolygonTest ring intersections/shared nodes, RelationChecker) with fixtures recorded the same way.
2. Hand-write the MapCSS parser/evaluator per `rust/research/mapcss-validator.md` to replace the combinations subset and unlock the rest of `MapCSSTagChecker`.
3. OSM I/O writer/session (Wave 3) and headless editing geometry (Wave 5) later.

## Files to read
`rust/MAP.md` (plan + loop recipe), `rust/DECISIONS.md` (ADRs 001–014; ADR-012 = crate decisions, ADR-014 = manual ports + recording normalizers), `rust/GLOSSARY.md`, `rust/RULES.md` (empty), `rust/research/*.md` (projections, osm-serialization, mapcss-validator, opening-hours), `rust/app-cases/replay-report.md`.

## Skill to load next
Whole-app port (rust-anything); Java traps in `docs/languages.md`; per-unit loop in SKILL.md.
