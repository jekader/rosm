# HANDOFF — JOSM → Rust port

Snapshot for a fresh session. Pointers only; read the files for detail.

## Where the port stands
- **Branch/worktree:** `rust-port` at `/home/jekader/code/josm-rust` (ADR-010). `master` is the untouched reference.
- **Wave 0 (recording + front door) is done.** Not yet started: Wave 1 (coordinates & projections).
- **Fallback rate:** 1.0 (100%) — 314/314 cases still answered by the Java original; expected at this stage.
- **Replay:** 314/314 passed against both the original and the scaffolded front door.
- **Recorded surface:** `josm` subcommand `project` (and `--version`, `--help`). 314 trycmd cases in `rust/app-cases/` (14 hand-written inputs in `rust/inputs-cli.jsonl` + 300 trap cases). Float tolerance 1e-9 saved.
- **Front door:** `rust/app` (`cargo build` → binary `josm`), clap parser for `project` + `--version`/`--help`; everything else passes through to the original.

## Not yet recorded / deferred
- `validate` subcommand: makes a real HTTP call (`GET api.openstreetmap.org/api/capabilities` via `ApiCapabilitiesTest`), logs timestamps/durations, writes a `.geojson` next to the input. Record it with `--effects http` + `--normalize timestamps` when Wave 3/4 reaches validation. Not blocking the front door (it falls back).
- `--status-report`: nondeterministic (memory/OS). Later.
- `render`, `runjosm`: GUI wave.

## Reference build (original)
- Built with Ant 1.10.14 (`/tmp/opencode/tools/apache-ant-1.10.14`), Java 21, from the worktree.
- `dist/josm-custom.jar` (revision 19726). Run headless: `java -Djava.awt.headless=true -jar dist/josm-custom.jar <cmd>`.
- Rebuild: `ANT_HOME=/tmp/opencode/tools/apache-ant-1.10.14 JAVA_HOME=$(dirname $(dirname $(readlink -f $(which java)))) $ANT_HOME/bin/ant dist`.
- **For Java unit ports:** set `CLASSPATH=build` (compiled classes + resources + extracted runtime libs) before `record`/`diff`/`bench` (see `docs/languages.md`, Java section).

## In progress
- 2 dependency-research subagents still running: `rust/research/projections.md`, `rust/research/mapcss-validator.md`.
- Done: `rust/research/opening-hours.md` (hand-port the Java grammar — `opening-hours` crate is fit:none), `rust/research/osm-serialization.md` (reader `quick-xml`, hand-rolled XML writer, PBF `osmpbf`, compression `flate2`/`bzip2`/`xz2` with by-extension sniffing).

## Next (Wave 1 — coordinates & projections)
Read `rust/research/projections.md` first (it gates Wave 1), then:
1. `rust-anything rules <repo>` (empty for now).
2. Claim the first unit in `rust/MAP.md`.
3. `bridge` + `record` (CLASSPATH=build) + port `src/port.rs` + `build` + `diff` + `gate` with `--end-state scaffold`.
4. First unit candidate: `src/org/openstreetmap/josm/data/coor/` (LatLon/EastNorth), then `data/coor/conversion`, then `data/projection/*`.

## Files to read
- `rust/MAP.md` (plan, claims), `rust/DECISIONS.md` (ADRs), `rust/GLOSSARY.md` (terms), `rust/RULES.md` (user corrections — none yet).
- `rust/app-cases/replay-report.md` (last replay).

## Skill to load next
Whole-app port (rust-anything). Per-unit loop in SKILL.md; Java language traps in `docs/languages.md`.
