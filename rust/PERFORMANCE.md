# ROSM performance

Measurements for the performance stage (item 35). Everything here is
wall-clock time on one machine; absolute numbers move with CPU frequency and
the software rasteriser, so compare rows measured in the same sitting.

## Machine and build

| | |
| --- | --- |
| CPU | Intel Core i5-10500T, 2.30 GHz base, 6 threads |
| RAM | 7.8 GiB |
| Disk | `~/code` on its own 79 GB partition |
| OS | Linux 6.12.118+deb13-amd64 x86_64 |
| Rust | rustc 1.100.1 (2026-11-25), edition 2024 |
| Profile | `dev`, `debug = 0`, `opt-level = 1` for `rosm-gui` and `rosm-core` |
| Build | `CARGO_BUILD_JOBS=1`, `TMPDIR=/home/jekader/code/tmp` |
| GPU | software Vulkan (lavapipe/llvmpipe); headless offscreen target |

Dataset: `liechtenstein-latest.osm.pbf`, 3.37 MiB compressed,
**357,487 nodes, 42,305 ways, 1,051 relations**. The much larger
`moldova-latest.osm.pbf` is not usable on this box and is never loaded.

## Harness

`rosm-gui --bench-perf` (in `rust/gui/src/bench.rs`) is the reproducible
driver. It reuses the headless `--bench-frames` renderer for the draw path:

```sh
cd rust/gui
TMPDIR=/home/jekader/code/tmp CARGO_BUILD_JOBS=1 CARGO_PROFILE_DEV_DEBUG=0 \
  cargo build
TMPDIR=/home/jekader/code/tmp \
  ./target/debug/rosm-gui --bench-perf --repeat 3 --frames 10 --size 960x600 \
  /home/jekader/rosm-demo/liechtenstein-latest.osm.pbf
```

Phases:

- **parse** — `read_osm_file` (PBF inflate, protobuf decode), median of `--repeat`.
- **app-init** — `RosmApp::new`, the in-memory document/app build. The
  projected map cache and multipolygon rings are built lazily by the first
  render, so they are part of the render warm-up, not this row.
- **validator** — one full `RosmApp::run_validator` (core checks + MapCSS
  checker + plugin checks). `--skip-validator` omits it.
- **render-country / render-close** — average of `--frames` headless frames at
  the fit-to-extract zoom and four levels closer, split into the two UI passes
  (`ui`), egui tessellation and the GPU submit/wait. Every frame runs
  `RosmApp::show` twice, as the shell does for a layout pass and the final
  pass, so `ui` covers both paints.
- Peak RSS is `/proc/self/status` `VmHWM`; it is a high-water mark for the
  whole run, not a per-phase figure.

`ROSM_PAINT_TIMING=1` prints the relations/ways/nodes split of one paint, and
`ROSM_PAINT_DETAIL=1` additionally splits the way and relation paint into
projection, fill and line work. Those are diagnostic switches used below; the
harness rows do not depend on them.

## Baseline (before this stage)

Harness run with `--repeat 1 --frames 3 --size 960x600`; the frame rows are
the alternating A/B baseline described under "Render A/B" below (the same
binary shape measured twice):

| Phase | Time |
| --- | --- |
| parse (PBF) | 0.92 s |
| app-init | 0.4–15 ms |
| render-country (z 9.52) | **385–388 ms/frame** (ui 265–268, tessellate 41, gpu 76–82) |
| render-close (z 13.52) | **668–709 ms/frame** (ui 555–584, tessellate 41–43, gpu 72–82) |
| peak RSS | 550 MiB |

The full validator does **not finish** on this extract. A single run with the
per-check timing switch was stopped after 25 minutes; the checks it had
completed already took over 9 minutes:

| Validator check | Time | Note |
| --- | --- | --- |
| Crossing ways | **> 10 min, stopped** | quadratic segment×segment scan with a node lookup per pair |
| Highways | **> 22 min, stopped** | scans every way for every node, twice |
| Power lines | **> 7.7 min, stopped** | scans every way for every node |
| Multipolygon | 415 s | quadratic segment scan per relation |
| Duplicated nodes | 122 s | linear scan over a growing group list |
| Duplicated ways | 6.4 s | linear scan over the group list, full coordinate vectors |
| Overlapping ways | 5.1 s | linear scan over the group list |
| Direction nodes | 1.8 s | scans every way for each tagged direction node |
| Addresses | 0.3 s | |
| Long segments | 0.14 s | |
| Opening hours / name mismatch / internet tags | 35–40 ms each | |
| everything else before the stop | below 30 ms each | |

Peak RSS during a validator run: ~314 MiB after the app build, ~550 MiB with
the render caches.

### Where the time goes

1. **Validator checks that rebuild a parent index per item.** `Highways` and
   `Power lines` call a `referrer_ways`-style helper that scans all 42k ways
   for each of the 357k nodes — hundreds of billions of way-node comparisons.
   `Direction nodes` has the same shape but only for tagged nodes.
2. **Validator checks that compare every pair.** `Crossing ways`,
   `Multipolygon` and `Overlapping ways` compare each new segment with all
   earlier ones; `Crossing ways` furthermore looks up and projects four nodes
   for every pair.
3. **Grouping by linear search.** `Duplicated nodes` searches a growing
   `Vec` for every node; `Duplicated ways` compares full coordinate vectors
   against every group.
4. **Polygon fill rasterisation.** `area::fill_mesh_step` walks all ring edges
   for every scanline and allocates two buffers per line. A country view has
   1,301 relation rings plus 1,720 closed-way fills; the close view has 4,548
   fills, which is where most of the frame's paint time went (see the render
   A/B below).
5. **PBF inflate.** The dependency-free DEFLATE reader is bit-at-a-time; a
   0.92 s parse for 3.4 MiB is roughly 3.7 MiB/s of compressed input.

## After the stage

Same harness, same machine, after the fixes below: `--repeat 2 --frames 10
--size 960x600`.

| Phase | Before | After |
| --- | --- | --- |
| parse (PBF) | 0.92 s | 1.05 s (unchanged code; run noise) |
| app-init | 0.4–15 ms | 16 ms |
| validator (full run) | **did not finish in 25 min** (three checks alone exceeded 10, 22 and 7.7 min) | **98.9 s** |
| render-country (z 9.52) | 300–388 ms/frame | **284–308 ms/frame** |
| render-close (z 13.52) | 328–711 ms/frame | **305–343 ms/frame** |
| peak RSS | 550 MiB | 563 MiB |

The frame rows are ranges over repeated runs; the two shapes of the range are
explained by the render A/B below. Validator results are unchanged (the same
54 errors and 4,641 warnings after the enabled-test/ignored-error filters).

### Render A/B

The only render-path change is the polygon fill (`area.rs`). Two binaries —
one built with the old `area.rs`, one with the new one, everything else
identical — were run alternately with the same command
(`--bench-perf --skip-validator --repeat 1 --frames 10 --size 960x600`):

| View | Old fill | New fill | Change |
| --- | --- | --- | --- |
| country, total | 385 / 388 ms | 275 / 288 ms | 1.36x |
| country, `ui` | 265 / 268 ms | 168 / 178 ms | 1.5x |
| close, total | 668 / 709 ms | 305 / 311 ms | 2.2x |
| close, `ui` | 555 / 584 ms | 190 / 195 ms | 2.9x |

### Validator checks

Per-check times from one instrumented run (diagnostic switches only; the
harness row above is the authoritative total):

| Check | Before | After |
| --- | --- | --- |
| Crossing ways | **> 10 min, stopped** | 1.6 s |
| Highways | **> 22 min, stopped** | 0.4 s |
| Power lines | **> 7.7 min, stopped** | 1.1 s |
| Unconnected ways | **> 7 min, stopped** | 2.5 s |
| Multipolygon | 415 s | 0.42 s |
| Duplicated nodes | 122 s | 0.11 s |
| Duplicated ways | 6.4 s | 6.5 s (**remaining**) |
| Overlapping ways | 5.1 s | 0.21 s |
| Direction nodes | 1.8 s | 0.25 s |
| Unclosed ways | 1.6 s | 1.6 s (**remaining**) |
| Way connected to area | part of the unfinished tail | 0.25 s |
| MapCSS tag checker | **> 10 min, stopped** | 74 s (**remaining**) |

### Fixes (one commit each)

- `b0a4930f42` — duplicated nodes: sort `(coordinate, id)` instead of a
  growing `Vec` search (122 s → 0.11 s).
- `f92dc4da8b` — overlapping ways: index segment groups by node pair.
- `452938266f` — highways: build the node → ways parent index once instead of
  scanning every way per node, twice.
- `cd706453db` — power lines: same parent index for the node visit and the
  connection checks.
- `0a85d5c280` — crossing ways: 100 m segment grid (JOSM's grid detail),
  project each segment once, candidates in insertion order.
- `56cf084e4f` — multipolygon: same segment grid for `findIntersectingWays`,
  with the exhaustive scan kept as a fallback for segments with missing nodes.
- `8410917b42` — unconnected/direction/area checks: parent index plus a 20 m
  candidate grid instead of end-node × every segment.
- `951e0d0ea5` — multipolygon `findIntersectionNodes`: count referrers from
  the parent index instead of scanning all ways per member node (415 s → 0.4 s
  together with the grid).
- `c2d24dbc57` — area fills: active edge table and reused scanline buffers
  (render A/B above).
- `f533336e0b` — MapCSS: lazy id → index and node → ways indexes on the
  style/checker data set, and a compiled-regex cache (was recompiling per
  match).
- `6565db1d33` — MapCSS tag checker: index rules by the literal tag key they
  require and only evaluate primitives that have it (plus keyless rules).

### What remains

1. **MapCSS tag checker, 74 s.** The key index removed most evaluations, but
   link rules (`way[...] > node`) have no required key on the node and still
   run for every primitive; geometry is 21 s, highways 20 s, deprecated 11 s.
   The next step is JOSM's per-primitive-kind buckets plus evaluating link
   rules from the parent way side.
2. **Duplicated ways, 6.5 s.** Groups are searched linearly and compared by
   whole coordinate vectors; a coordinate hash or a sort key would make it
   linearithmic.
3. **PBF inflate, 1.0 s.** `rosm-core::inflate` reads bits one at a time and
   compiles no tables per block; a 64-bit bit buffer would cut the open time.
4. **Render frame, ~300 ms at 960x600.** `ui` is 170–195 ms (egui shell plus
   map paint; 5,247 ways / 32k points at country, 8,660 / 76k at close),
   tessellation ~40 ms and the software Vulkan pass 70–90 ms. On a machine
   with a real GPU adapter the GPU part would mostly disappear; the CPU paint
   and the two `RosmApp::show` passes are the rest.
5. **Peak RSS 563 MiB.** The MapCSS checker clones the whole document into
   `mapcss::data::DataSet` (tags included) and now keeps id/parent indexes;
   a view/borrow over the core data would remove the copy.

## Verification after the stage

| Suite | Result |
| --- | --- |
| `rosm-core` `cargo test` | 351 passed (323 + 7 + 20 + 1) |
| `rosm-core` `cargo test --features wasm` | 367 passed (336 + 7 + 20 + 3 + 1) |
| `rosm-gui` `cargo test` | 521 passed, 1 ignored |
| `rosm` `cargo test` | 201 passed (183 + 1 + 7 + 6 + 4) |
| Recorded CLI replay | 397/397, fallback 0.0% |

All checks were run from scratch with `CARGO_BUILD_JOBS=1`,
`CARGO_PROFILE_DEV_DEBUG=0` and `TMPDIR=/home/jekader/code/tmp`.

## Round 2 (item 36)

Same machine and harness, started from `18a2d63794`. The "before" rows were
measured first in this sitting with `--repeat 1 --frames 3 --size 960x600`
(the same command as the round-1 baseline); the "after" rows are
`--repeat 2 --frames 10 --size 960x600` unless noted. Numbers within a table
are comparable; absolute frame times still move with the software rasteriser.

| Phase | Before | After |
| --- | --- | --- |
| parse (PBF, median) | 0.91 s | **0.60–0.65 s** |
| app-init | 15 ms | 15–20 ms |
| validator (full run) | **88.8 s** | **41.1 s** |
| render-country (z 9.52) | 292 ms/frame (ui 175, tess 38, gpu 79) | **274 ms/frame** (ui 164, tess 37, gpu 73) |
| render-close (z 13.52) | 320 ms/frame (ui 194, tess 41, gpu 84) | **297 ms/frame** (ui 186, tess 40, gpu 71) |
| peak RSS | 559 MiB | 559 MiB (render-cache bound, see below) |

Validator results are still **54 errors and 4,641 warnings**.

### Hot spots

| Check | Before | After | Fix |
| --- | --- | --- | --- |
| MapCSS tag checker | **~76 s** | **~37 s** | rule index by kind/parent key, regex key guard, shared parent matches |
| Duplicated ways | **5.9 s** | **0.38 s** | hash groups by canonical coordinates and cleaned tags |
| Unclosed ways | **1.64 s** | **0.015 s** | build the multipolygon member set once |
| PBF inflate | **~0.9–1.06 s** | **0.60–0.65 s** | use `miniz_oxide`, already in the tree |
| Peak RSS | 559 MiB | 559 MiB | tag storage is shared; the peak is now render-bound |
| Render frame | 292 / 320 ms | 274 / 297 ms | reuse fill scanline buffers and borrow rings |

Per-stylesheet MapCSS times (diagnostic run, milliseconds):

| Stylesheet | Before | After |
| --- | --- | --- |
| unnecessary | 6003 | 4005 |
| combinations | 6479 | 5145 |
| numeric | 1236 | 1233 |
| deprecated | 10688 | 2763 |
| addresses | 918 | 760 |
| geometry | 21489 | 4187 |
| highway | 19558 | 6280 |
| multiple | 2406 | 2390 |
| relation | 228 | 177 |
| religion | 161 | 158 |
| territories | 4270 | 4248 |
| wikipedia | 856 | 166 |

The remaining tag-checker time is dominated by the regex value conditions
(`highway`, `surface`, `maxspeed`, …) and the territory point-in-polygon
checks, not by rule selection.

### Fixes (one commit each)

- `8b331048cb` — MapCSS: bucket rules by primitive kind, index child link
  rules by a key their parent must carry, derive cheap literal guards from
  regex tag keys, and match each parent once per stylesheet pass instead of
  re-walking it for every member (`[index=1]`/`[index=-1]` jump straight to
  the end child).
- `ea74a3b171` — validation: hash duplicate-way groups and build the
  multipolygon member set once.
- `bb6641982b` — PBF: inflate with the pure-Rust `miniz_oxide` already in the
  dependency tree; the stored-block writer is unchanged.
- `fafbbe0643` — model: keep tags behind `Option<Arc<Vec<…>>>` so the checker
  and undo snapshots share them (copy-on-write on edit).
- `0b89d708d9` — render: reuse one-ring fill scanline state, borrow relation
  rings instead of deep-copying them, and skip the single-ring wrapper.

### Peak RSS

The MapCSS checker no longer duplicates tag storage, but the run's `VmHWM`
is reached during the close-view render (559 MiB) rather than during the
validator (about 400 MiB with the read-only view). Skipping the validator
still peaks at 543 MiB, so the remaining peak is the projected geometry and
software-GPU caches, not the document copy.

### Verification after round 2

| Suite | Result |
| --- | --- |
| `rosm-core` `cargo test` | 355 passed (327 + 7 + 20 + 1) |
| `rosm-core` `cargo test --features wasm` | 371 passed (340 + 7 + 20 + 3 + 1) |
| `rosm-gui` `cargo test` | 534 passed, 1 ignored |
| `rosm` `cargo test` | 201 passed |
| Recorded CLI replay | 397/397, fallback 0.0% |

## Round 3 (item 46)

Started from `8e84e19435` on the same machine and dataset. The item-45
dogfood session on Liechtenstein reported a 212–214 s validator run (core
checks 8 s, preset tag checker 15 s, MapCSS tag checker 186 s) and a
105–140 ms cost for every edit because undo snapshotted the whole `DataSet`.
The bench harness at this commit measured the same regression:

| Phase | Before |
| --- | --- |
| parse (PBF, median) | 0.64–0.75 s |
| app-init | 17–24 ms |
| validator (full run) | **229.5 s** (74 errors, 4,372 warnings) |
| render-country (z 9.52) | 321–414 ms/frame |
| render-close (z 13.52) | 357–373 ms/frame |
| peak RSS | 561 MiB |

The validator was slower than round 2's 41.1 s because the MapCSS spatial
selectors (`∈`, `⧉`, `⊆`, `⊇`) were implemented after that measurement
(`d5ee7e220c`). `ROSM_MAPCSS_TIMING=1 ROSM_MAPCSS_RULES=1` on `--validate-dump`
showed where it went:

| Stylesheet | Before | After |
| --- | ---: | ---: |
| geometry | **165,644 ms** | **20,137 ms** |
| highway | 6,400 ms | 1,825 ms |
| combinations | 5,164 ms | 2,238 ms |
| territories | 4,575 ms | 309 ms |
| deprecated | 4,239 ms | 1,585 ms |
| unnecessary | 3,383 ms | 1,561 ms |
| multiple | 2,424 ms | 467 ms |
| numeric | 1,381 ms | 451 ms |
| addresses | 779 ms | 848 ms |
| wikipedia | 356 ms | 211 ms |
| relation | 249 ms | 217 ms |
| religion | 207 ms | 178 ms |

Inside geometry, rule 16 (`*[building] ∈ area[building]`, building inside
building) took 86.7 s for 17,911 calls and rule 17 (`area[building] ⧉ …`,
overlapping buildings) 57.1 s for 18,114 calls. The spatial index was a single
0.01° (about 1 km) grid: every country-spanning relation was inserted into
every cell, so a building query scanned thousands of unrelated ids. 44,471
queries scanned 127.5 million candidate entries and called the (uncached)
bounds and area-flag helpers 13.6 and 20.3 million times, for only 20,370
real `areas_cross` tests.

### Fixes (one commit each)

- `7fbc8f26a8` — MapCSS spatial candidates: a three-tier index (0.001° fine
  grid for small objects, 0.01° coarse grid for longer ways and multipolygons,
  a global list for extract-sized objects, each object in exactly one tier),
  memoised primitive bounds and area flags, exact bounding-box filtering, and
  bounds containment before tag conditions. Huge queries scan the requested
  kinds once instead of enumerating a country-sized cell rectangle.
- `4786ddefff` — MapCSS conditions: compile the key/value regexes when the
  stylesheet is parsed instead of hashing the pattern, locking the global
  cache and cloning the compiled regex for every primitive.
- `eebd877111` — editor undo: a copy-on-write `DataStore` over
  `Arc<DataSet>`; history keeps shared snapshots, the one deep clone happens
  on the first mutable access, and undo/redo swap `Arc`s.

### After

`--bench-perf --repeat 2 --frames 1 --size 960x600` after all three fixes:

| Phase | Before | After |
| --- | --- | --- |
| parse (PBF, median) | 0.64–0.75 s | 0.76 s (unchanged code; run noise) |
| app-init | 17–24 ms | 24.6 ms |
| validator (full run) | **229.5 s** | **60.7 s** |
| render-country (z 9.52) | 321–414 ms/frame | 344 ms/frame |
| render-close (z 13.52) | 357–373 ms/frame | 354 ms/frame |
| peak RSS | 561 MiB | 560 MiB |

The two MapCSS commits alone took the validator from 229.5 s to 83.2 s and
then to 60.7 s. `--validate-dump` writes the same 4,446 findings
(byte-identical TSV) before and after every commit, and the bench still reports
74 errors and 4,372 warnings.

The item-45 dogfood script now runs in **122 s** instead of 434 s: its two
validator runs take 58.5 s and 56.6 s (previously 212–214 s), a tag edit
takes 72–81 ms (previously 105–140 ms) and every undo/redo reports under
0.1 ms.

### Undo cost

One tag edit measured 138 ms before the change. Instrumenting `Editor::apply`
split it into 69 ms for the before clone, under 0.1 ms for the mutation itself
and 69 ms for the after clone. Undo cloned the before data set again (about
110 ms including UI cache work) and redo first cloned the whole history entry
(its before *and* after data sets) and then the data set again (about 320 ms).

With the copy-on-write store an edit costs one 69–81 ms clone on first
mutation, undo and redo cost under 0.1 ms, and the history no longer needs a
deep copy for the `after` side. The remaining clone is the `DataSet`'s own
`BTreeMap`s; removing it needs a mutation journal or per-primitive diff, which
is deliberately left as a separate change. Memory is unchanged per entry (the
two snapshots are still full data sets, now shared by reference count).

### Verification after round 3

| Suite | Result |
| --- | --- |
| `rosm-core` `cargo test` | 391 passed (363 + 7 + 20 + 1) |
| `rosm-core` `cargo test --features wasm` | 407 passed (376 + 7 + 20 + 3 + 1) |
| `rosm-gui` `cargo test` | 606 passed, 1 ignored |
| `rosm` `cargo test` | 201 passed (183 + 1 + 7 + 6 + 4) |
| Recorded CLI replay | 397/397, fallback 0.0% |
| `--validate-dump` parity | 4,446 findings identical |

### What remains

1. **MapCSS tag checker, about 26–30 s.** Geometry is now 20 s: rule 17
   6.4 s, rule 16 3.3 s, rule 24 2.0 s; rule 34 (`way >[index=1] node`) still
   runs for all 357k nodes at 1.1 s. Candidate lists are rebuilt per rule and
   pair predicates are not memoised across stylesheets; caching those and
   evaluating some spatial rules from the parent side are the next steps.
2. **Preset tag checker, about 15 s, and the core checks, about 8 s.** These
   were not part of this round. The full GUI validator is 60.7 s.
3. **Undo's remaining 69–81 ms clone.** A mutation journal (record the
   primitives a command touched) or per-primitive differential snapshots
   would remove it; the copy-on-write layer is the safe half of that change.
4. **Render frame and peak RSS** are unchanged (about 350 ms at 960×600 and
   560 MiB); they were round-2 targets.

