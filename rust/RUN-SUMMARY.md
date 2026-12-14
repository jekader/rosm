# Run summary

Item 120 end-of-run verification. Branch `rust-port`, HEAD `2f674336ac`,
2026-12-14, 38 commits since the last verified state `f639dba852` (item 111).
No feature work: the full verification set was run once, on one build, from a
clean tree. This head covers the imagery menu/catalogue/suggestions/coverage/
defaults/picker/offsets/tile info/cache rounds, area fill opacity, dock
insertion order, per-layer opacity, the default custom cursor, the Esc/extrude
fixes, the embedded assets and startup banner, and native Wayland + HiDPI.
Exact test counts are in `PORT-STATUS.md`; performance detail is in
`PERFORMANCE.md`.

## Machine state (this sitting)

| | |
| --- | --- |
| CPU | Intel Core i5-10500T, 2.30 GHz base, 6 threads |
| RAM | 7.8 GiB (3.3 GiB used, 4.5 GiB available); swap 17 GiB with 1.8 GiB in use |
| Load | 1.9 / 2.9 / 3.0 average: the Orca IDE and other agent sessions share the box |
| Disk | 57 GiB free of the 79 GB `~/code` partition |
| Rust | rustc 1.100.1 (2026-11-25), edition 2024 |
| Profile | `dev`, `debug = 0`, `opt-level = 1` for `rosm-gui` and `rosm-core` |
| Build | `CARGO_BUILD_JOBS=1 CARGO_PROFILE_DEV_DEBUG=0 TMPDIR=/home/jekader/code/tmp` (`RUST_MIN_STACK=8388608` for the wasm tests) |
| GPU | software Vulkan (lavapipe/llvmpipe); headless offscreen target |

## Verification

| Suite | Result |
| --- | --- |
| `rosm-core` - `cargo test` | **524 passed, 0 failed** (492 library + 7 `api_editor` + 24 `api_mock` + 1 `workflow_cases`; other bins and doc-tests have no cases) |
| `rosm-core` - `cargo test --features wasm` | **577 passed, 0 failed** (540 library + 7 + 24 + 5 `wasm_plugin` + 1) |
| `rosm-gui` - `cargo test` | **1,128 passed, 0 failed, 4 ignored** (1,119 library + 2 bare-copy + 1 golden + 1 HiDPI + 2 plugin examples + 2 UI glyphs + 1 window-sweep subset; the ignored ones are the audio smoke, the network tile fetch, the golden determinism run and the full sweep) |
| `rosm` - `cargo test` | **226 passed, 0 failed** (206 library + 1 recorded-cases harness running all 397 trycmd cases + 7 `edit_api` + 8 `local_offline` + 4 `runjosm`) |
| Buildings tools guest | **44 passed, 0 failed** |
| Example guests (`hello_overlay`, `mark_benches`) | build and load: **2 passed**, no failure |
| HiDPI gate | **15 renders passed** (5 windows - main shell, imagery picker, map cursor, tile info, tile bounds - at 1.25x, 1.5x and 2.0x, `--pixels-per-point` with `--check-layout`); the physical size is checked and every frame has real content |
| Window sweep, full | **164 cases x 2 sizes = 328 renders: 328 passed, 0 layout failures, 0 fixture failures, 0 skipped** |
| Recorded CLI replay | **397/397 passed, fallback rate 0.0%** (`rust-anything app replay --build rust/app/target/debug/rosm .`) |
| Golden renders | **14/14 committed goldens match** (`golden_renders_match`; the determinism run stays ignored). The repository has 14 golden cases and 14 PNGs |
| `--validate-dump` on Liechtenstein | **4,451 findings**, md5 `40d42cacdb1ee7897806ab6d221b15a8`, unchanged |
| `rosm validate` on `rust/gui/fixtures/liechtenstein.osm` | **2.22 s median** (2.56 / 2.21 / 2.22), 325,276-byte GeoJSON, md5 `3921f17ecfe4be8e4c554f508aed81ad` |

### Commands used

From each crate directory unless noted, with
`CARGO_BUILD_JOBS=1 CARGO_PROFILE_DEV_DEBUG=0 TMPDIR=/home/jekader/code/tmp`
(and `RUST_MIN_STACK=8388608` for the wasm suite):

```sh
cd rust/rosm-core && cargo test && cargo test --features wasm
cd rust/app       && cargo test
cd rust/gui       && cargo test
cd rust/gui/plugins/buildings_tools && cargo test
cd rust/gui       && python3 tools/sweep-windows.py \
    --binary target/debug/rosm-gui --out target/sweep-120
# from the repository root:
rust-anything app replay --build rust/app/target/debug/rosm .
timeout 900 rust/gui/target/debug/rosm-gui --validate-dump <out.tsv> \
    /home/jekader/rosm-demo/liechtenstein-latest.osm.pbf
rust/app/target/debug/rosm validate -i rust/gui/fixtures/liechtenstein.osm -o <out.geojson>
cd rust/gui
./target/debug/rosm-gui --bench-frames 10 --size 960x600 $LIE
./target/debug/rosm-gui --bench-pan --size 960x600 $LIE
./target/debug/rosm-gui --bench-frames 10 --size 1280x800 $LIE
./target/debug/rosm-gui --bench-pan --frames 16 --size 1280x800 $LIE
```

The bare-binary check copies only `target/debug/rosm-gui` into an empty
directory, renders `fixtures/cursor-select-node.script` against
`fixtures/crossingWays.osm` with `--map-cursor custom`, and compares the PNG
md5 with the normal build - once with an empty `ROSM_STYLE_IMAGES` override
and once with `resources/images` moved aside. Both give
`6790e089d9e3babf839d200949763296`.

The CLI fixture md5 is the value round 11 named: it is the output of
`rosm validate` on `rust/gui/fixtures/liechtenstein.osm`, not an app-case
output. It matches the recorded value exactly, so the item-103 output is
unchanged.

### Bench spot-check

`--bench-frames 10` and `--bench-pan` at 960x600 against `PERFORMANCE.md`
round 11, then the same harnesses at 1280x800 as a same-size control (round 11
has no 960x600 rows for these two harnesses; its 960x600 rows are
`--bench-perf`). The 960x600 pan rows are the default 10 frames per zoom. A
first pass ran while the full sweep was still rendering and was 31% high on
pan-country at 1280x800, so it was discarded rather than reported as a
regression; the numbers below are from the quiet re-runs.

| Harness | Round 11 | Today | Delta |
| --- | ---: | ---: | ---: |
| bench-frames, 960x600 | 198.5 ms render-country (`--bench-perf`) | **171.0 ms** (ui 61.8, tess 35.5, gpu 73.7) | faster |
| pan-country, 960x600 | - | **182.8 ms** (ui 71.6, tess 37.9, gpu 73.3) | new row |
| pan-close, 960x600 | - | **245.5 ms** (ui 137.0, tess 34.9, gpu 73.6) | new row; 6 cache builds in the 10 frames |
| bench-frames, 1280x800 | 197.1 ms (ui 69.2, tess 41.4, gpu 85.2) | **194.1 ms** (ui 69.7, tess 41.8, gpu 82.7) | -1.5% |
| pan-country, 1280x800 | 195.1 ms (ui 68.1, tess 43.7, gpu 84.2) | **200.9 ms** (ui 69.2, tess 44.0, gpu 87.7) | +3.0% |
| pan-close, 1280x800 | 219.5 ms (ui 73.7, tess 45.3, gpu 97.5) | **218.8 ms** (ui 74.0, tess 45.2, gpu 99.6) | -0.3% |

No row is more than 15% slower. The new area fill opacity and per-layer
painting cost is not visible: bench-frames at 1280x800 is 1.5% faster than
round 11. The 960x600 pan-close average is higher than the 1280x800 one
because the pan cache rebuilds more often at 960x600 (6 of 10 frames vs 1 of
16), so it averages in more full-detail paints. Peak RSS: 619.6 MiB at
960x600, 670.6 MiB at 1280x800.

## What failed and what is left

Nothing failed, so there was no fix to commit. No environment-only failure
occurred: the software GPU, the offline fixture tests and the absent audio
sink were not exercised by a failing test. The Buildings tools plugin logs
`map_overlays: the document is larger than the 1048576 byte input limit`
during bench and screenshot runs; that is the documented host limit being
reported, not a test failure.

## Hygiene

- `git status --short` was empty before this summary was written and after the
  binaries were installed. No stray artefacts were left under the tree.
- All scratch (logs, dump, GeoJSON, screenshots, bare-copy dir) is under
  `/home/jekader/code/tmp/verify-120`; nothing was written to `/tmp`.
- The bare-binary asset check was run twice: with an empty
  `ROSM_STYLE_IMAGES` override, and again with `resources/images` actually
  moved aside. Both renders of the cursor fixture are byte-identical to the
  normal build (md5 `6790e089d9e3babf839d200949763296`); the tree was restored
  afterwards.
- `rosm` and `rosm-gui` were rebuilt and installed in `/home/jekader/rosm-demo`
  by copying to a temporary name and moving into place, then smoke-tested
  (`rosm --version` and a headless `rosm-gui --screenshot`).
