# Run summary

Item 111 end-of-run verification. Branch `rust-port`, HEAD `f639dba852`,
2026-12-13, 99 commits since the last verified state `c4d32f4b94`. No feature
work: the full verification set was run once, on one build, from a clean tree.
Exact test counts are in `PORT-STATUS.md`; performance detail is in
`PERFORMANCE.md`.

## Machine state (this sitting)

| | |
| --- | --- |
| CPU | Intel Core i5-10500T, 2.30 GHz base, 6 threads |
| RAM | 7.8 GiB (2.7 GiB used, 5.1 GiB available); swap 17 GiB with 1.1 GiB in use |
| Load | 1.62 / 2.26 / 2.45 average: the Orca IDE and other agent sessions share the box |
| Disk | 61 GiB free of the 79 GB `~/code` partition |
| Rust | rustc 1.100.1 (2026-11-25), edition 2024 |
| Profile | `dev`, `debug = 0`, `opt-level = 1` for `rosm-gui` and `rosm-core` |
| Build | `CARGO_BUILD_JOBS=1 CARGO_PROFILE_DEV_DEBUG=0 TMPDIR=/home/jekader/code/tmp` (`RUST_MIN_STACK=8388608` for the wasm tests) |
| GPU | software Vulkan (lavapipe/llvmpipe); headless offscreen target |

## Verification

| Suite | Result |
| --- | --- |
| `rosm-core` - `cargo test` | **523 passed, 0 failed** (491 library + 7 `api_editor` + 24 `api_mock` + 1 `workflow_cases`; other bins and doc-tests have no cases) |
| `rosm-core` - `cargo test --features wasm` | **576 passed, 0 failed** (539 library + 7 + 24 + 5 `wasm_plugin` + 1) |
| `rosm-gui` - `cargo test` | **1,016 passed, 0 failed, 4 ignored** (1,010 library + 1 golden + 2 plugin examples + 2 UI glyphs + 1 window-sweep subset; the ignored ones are the network tile fetch, the golden determinism run, the full sweep and one library test) |
| `rosm` - `cargo test` | **226 passed, 0 failed** (206 library + 1 recorded-cases harness running all 397 trycmd cases + 7 `edit_api` + 8 `local_offline` + 4 `runjosm`) |
| Buildings tools guest | **44 passed, 0 failed** |
| Example guests (`hello_overlay`, `mark_benches`) | build and test: **0 tests each**, no failure |
| Window sweep, subset | **13 cases x 2 sizes = 26 renders: 26 passed, 0 layout failures, 0 fixture failures, 0 skipped** |
| Window sweep, full | **151 cases x 2 sizes = 302 renders: 302 passed, 0 layout failures, 0 fixture failures, 0 skipped** |
| Recorded CLI replay | **397/397 passed, fallback rate 0.0%** (`rust-anything app replay --build rust/app/target/debug/rosm .`) |
| Golden renders | **14/14 committed goldens match** (`golden_renders_match`; the determinism run stays ignored). The brief says 15; the repository has 14 golden cases and 14 PNGs |
| `--validate-dump` on Liechtenstein | **4,451 findings**, md5 `40d42cacdb1ee7897806ab6d221b15a8`, 22.8 s - unchanged |
| `rosm validate` on `rust/gui/fixtures/liechtenstein.osm` | **2.2 s**, 325,276-byte GeoJSON, md5 `3921f17ecfe4be8e4c554f508aed81ad` |

The CLI fixture md5 is the one the brief for round 11 named and could not
locate in the tree: it is the output of `rosm validate` on
`rust/gui/fixtures/liechtenstein.osm`, not an app-case output. It matches the
recorded value exactly, so the item-103 output is unchanged.

### Bench spot-check

`--bench-frames 10` and `--bench-pan --frames 16` at 960x600, against
`PERFORMANCE.md` round 11. Round 11 has no 960x600 rows for these two
harnesses (its pan and bench-frames rows are 1280x800, its 960x600 rows are
`--bench-perf`), so the same harnesses were also run at 1280x800 as a
same-size control.

| Harness | Round 11 | Today | Delta |
| --- | ---: | ---: | ---: |
| bench-frames, 960x600 | 198.5 ms render-country (`--bench-perf`) | **181.1 ms** (ui 63.4, tess 36.0, gpu 81.7) | faster |
| pan-country, 960x600 | - | **197.5 ms** (ui 67.3, tess 38.4, gpu 91.8) | new row |
| pan-close, 960x600 | - | **251.3 ms** (ui 140.2, tess 35.6, gpu 75.4) | new row; 9 cache builds in the 16 frames |
| bench-frames, 1280x800 | 197.1 ms (ui 69.2, tess 41.4, gpu 85.2) | **202.1 ms** (ui 74.3, tess 42.6, gpu 85.2) | +2.5% |
| pan-country, 1280x800 | 195.1 ms (ui 68.1, tess 43.7, gpu 84.2) | **197.0 ms** (ui 68.6, tess 44.4, gpu 84.0) | +1.0% |
| pan-close, 1280x800 | 219.5 ms (ui 73.7, tess 45.3, gpu 97.5) | **220.7 ms** (ui 75.1, tess 45.0, gpu 100.7) | +0.5% |

No row is more than 15% slower. The 960x600 pan-close average is higher than
the 1280x800 one because the pan cache rebuilt on 9 of the 16 frames at
960x600 (1 at 1280x800), so it averages in more full-detail paints; the
same-size rows, which are the comparable ones, are within 2.5% of round 11.

## What failed and what is left

Nothing failed, so there was no fix to commit. No environment-only failure
occurred: the software GPU, the offline fixture tests and the absent audio
sink were not exercised by a failing test. The Buildings tools plugin logs
`map_overlays: the document is larger than the 1048576 byte input limit`
during bench and screenshot runs; that is the documented host limit being
reported, not a test failure.

## Hygiene

- `git status --short` was empty before this summary was written. The only
  `.wasm` files in the tree are the three committed artifacts
  (`gui/plugins/buildings_tools.wasm` and the two example guests); no stray
  one was produced.
- All scratch (logs, dump, GeoJSON, screenshot) is under
  `/home/jekader/code/tmp/verify-111`; nothing was written to `/tmp`.
- `rosm` and `rosm-gui` were rebuilt and installed in `/home/jekader/rosm-demo`
  by copying to a temporary name and moving into place, then smoke-tested
  (`rosm --version` and a headless `rosm-gui --screenshot`).
