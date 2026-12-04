# HANDOFF — JOSM → Rust port (ROSM)

Snapshot for a fresh session. Pointers only; read the files for detail.

## Where the port stands
- **Branch/worktree:** `rust-port` at `/home/jekader/code/josm-rust`. `master` is the untouched reference.
- **App name:** ROSM (Rust OSM) — binary `rosm` (ADR-013 pending in DECISIONS). CLI output stays byte-for-byte with the Java original (`--version` still prints `JOSM/1.5 …`), per ADR-004.
- **Wave 0 done:** recorded 314 cases (`project` + `--version`/`--help`), front door `rust/app` replays 100% at 100% fallback.
- **Wave 1 started:** `data/coor` → `rust/coor-rs` is **done** (gate passed, 358/358 cases, 7 functions: `isValidLat/Lon`, `normalizeLon`, `toIntervalLat/Lon`, `roundToOsmPrecision`, `QuadTiling.index`).
- **Fallback rate:** still 1.0 (no command wired yet — `project` falls back until `data/projection` is ported).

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

## Next (Wave 1, in order)
`data/coor/conversion` (LatLonParser, coordinate formats) → `data/projection/datum` → `data/projection/proj` → `data/projection` → then a manual Rust port of the `project` command, wired with `app wire <repo> <crate> --command project`.

## Files to read
`rust/MAP.md` (plan + loop recipe), `rust/DECISIONS.md` (ADRs 001–012; ADR-012 = crate decisions from research), `rust/GLOSSARY.md`, `rust/RULES.md` (empty), `rust/research/*.md` (projections, osm-serialization, mapcss-validator, opening-hours), `rust/app-cases/replay-report.md`.

## Skill to load next
Whole-app port (rust-anything); Java traps in `docs/languages.md`; per-unit loop in SKILL.md.
