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


## Round 4 (item 47)

Started from `271deb1408` on the same machine and dataset. The before rows
were measured first in this sitting with the round-1 command
(`--bench-perf --repeat 1 --frames 3 --size 960x600`); the after rows use the
same command, and a second run with `--repeat 2 --frames 10` confirms them.
The item-45 report had left three costs: MapCSS geometry (about 20 s), the
preset tag checker (about 15 s) and one full `DataSet` clone per edit (69–81 ms).

| Phase | Before | After (`repeat 1`, 3 frames) | After (`repeat 2`, 10 frames) |
| --- | ---: | ---: | ---: |
| parse (PBF, median) | 767.0 ms | 677.0 ms | 697.9 ms |
| app-init | 32.7 ms | 23.2 ms | 31.3 ms |
| validator (full run) | **58,446 ms** | **29,232 ms** | **30,514 ms** |
| render-country (z 9.52) | 346.3 ms/frame (ui 195.7, tess 45.0, gpu 105.6) | 331.3 ms (ui 193.7, tess 39.6, gpu 98.0) | 308.2 ms (ui 185.7, tess 42.2, gpu 80.2) |
| render-close (z 13.52) | 362.9 ms/frame (ui 221.1, tess 45.9, gpu 95.9) | 344.1 ms (ui 202.4, tess 44.3, gpu 97.4) | 328.9 ms (ui 201.8, tess 43.8, gpu 83.3) |
| peak RSS | 558.7 MiB | 559.7 MiB | 564.4 MiB |

Parse, app-init, render and RSS are unchanged code; their movement is run
noise. The validator still reports **74 errors and 4,372 warnings**, and
`--validate-dump` writes the same **4,446 findings, byte-identical** to the
baseline TSV after every commit.

`ROSM_VALIDATOR_TIMING=1` (new, like the paint switch) splits one run:

| Validator part | Before | After |
| --- | ---: | ---: |
| core checks (`rosm-core`) | 9,567 ms | 8,616 ms |
| preset tag checker | 18,538 ms | **2,549 ms** |
| MapCSS tag checker | 30,759 ms | **17,883 ms** |
| plugins | <1 ms | <1 ms |

### Geometry: what rules 16/17 actually paid for

`ROSM_MAPCSS_TIMING=1 ROSM_MAPCSS_RULES=1` plus temporary counters on the
spatial path showed two separate costs, neither of them the polygon test
itself:

| Counter (one run) | Before |
| --- | ---: |
| spatial bounds queries | 44,471 |
| cell entries scanned | 11,321,224 |
| candidates after the exact bbox filter | 4,657,297 |
| `⧉` candidates / relations among them | 2,392,706 / **1,861,237** |
| relation-member comparisons in `is_member` | **466,540,673** |
| candidates passing `is_area` + `layer` | 405,375 |
| real `areas_cross` calls | 20,370 |
| ring splits (6 per cross call) | 121,708 |
| real crossings | 28 |

Two things dominated:

1. **Candidate queries.** Each query allocated three `HashSet`s, inserted
   11.3 million ids into them, then looked every surviving id up in the bounds
   `HashMap` again. The subset rules' queries cost 3.2 s in total and the
   crossing rules' 2.2 s.
2. **Relation membership.** Every crossing rule asks whether a candidate
   relation contains the way under test. The old code scanned the relation's
   whole member list for every candidate, and the three-tier index legitimately
   returns the country-spanning multipolygons for every building, so this was
   466 million member comparisons for 18,114 rule-17 calls.

Rule 17 (`area[building] ⧉ area[building]`, 18,114 calls) fell from 6,394 ms
to 1,036 ms and rule 16 (`*[building] ∈ area[building]`, 17,911 calls) from
3,196 ms to 676 ms; geometry as a whole went from 20,526 ms to 8,836 ms.

### Preset tag checker

`ROSM_VALIDATOR_TIMING` and a temporary breakdown of `tag_checker::run`:
63,174 tagged primitives with 215,278 tags were compared against all 914
`defaultpresets.xml` items, 57.7 million `matches_tags` calls per run.
`check_regions` took 15.4–17.4 s of the 17–19 s, and most of that was not the
region geometry: `PresetCondition::evaluate` built a fresh `Vec<String>` (and
cloned every field value) for every condition of every preset on every
primitive.

| Change | Preset checker |
| --- | ---: |
| before | 18,538 ms |
| index presets by a required key (`key!`/`key_value!`) | 8,623 ms |
| evaluate conditions without cloning their value lists | **2,549 ms** |

884 of the 914 presets have a condition that *requires* a key (a missing key
vetoes the preset), so they are indexed by the first such key and only visited
when the primitive has it. The other 30 are still scanned per primitive. The
remaining 2.5 s is the per-tag hygiene checks (control characters, Unicode
blocks, Levenshtein suggestions), the 30 generic presets and the territory
point-in-polygon tests.

### Edit clone: evaluation, no journal implemented

The copy-on-write `DataStore` still pays one deep `DataSet` clone on the first
mutation of each command. A one-off measurement of the extract in the same
opt-level-1 build splits it as follows (median of seven clones):

| Clone part | Time |
| --- | ---: |
| whole `DataSet` | **74.3 ms** |
| `nodes` (357,487) | 53.4 ms |
| `ways` (42,305) | 20.6 ms |
| `relations` (1,051) | 6.7 ms |
| order vectors | 0.4 ms |

The node map dominates because every node's `OsmMeta` owns `Option<String>`
timestamp and user fields, so cloning allocates two strings per node even
though tags are already `Arc`-shared. The item-45 script now measures an edit
at 64–70 ms (split, reverse, tag and join commands), against 72–81 ms in round
3; undo and redo remain under 0.1 ms.

A mutation journal or per-primitive diff was evaluated and deliberately not
implemented. The editor commands mutate `data.nodes`, `data.ways` and
`data.relations` directly (47 direct map accesses in `editor.rs` alone, plus
the upload, plugin and validation-fix paths), and the maps are public
`BTreeMap`s. A journal would therefore need every write to go through a
recording accessor, or the maps wrapped in a type whose `DerefMut` still has
to copy the whole map before handing out `&mut`. Per-primitive differential
snapshots need the old value *before* each write, which is the same
interception problem. A map-level copy-on-write wrapper would at best split
the 74 ms by primitive kind and still copy the 53 ms node map. Sharing the
metadata strings (or storing `Arc` values in the maps) would remove much of
that cost without touching command code, but it is a model-wide change and
was not attempted here. The exact whole-data snapshots are kept: they make
composite commands and every undo/redo test correct, and the remaining cost
is one clone per command, not per undo.

### Core check profile (unchanged, recorded for the next round)

The core checks are 8.6 s of the 29.5 s validator run. Per-check times from a
temporary timing run:

| Check | Time |
| --- | ---: |
| Crossing ways | 1,878 ms |
| Unconnected ways | 1,445 ms |
| Power lines | 1,176 ms |
| Duplicated ways | 477 ms |
| Multipolygon | 454 ms |
| Highways | 444 ms |
| Duplicated nodes | 367 ms |
| Direction nodes | 343 ms |
| Addresses | 305 ms |
| Way connected to Area | 290 ms |
| Similar named ways | 265 ms |
| Overlapping ways | 254 ms |
| everything else | below 220 ms each |

### Fixes (one commit each)

- `9635aabf06` — MapCSS spatial selectors: index every object once by slot,
  de-duplicate a query with a generation-stamped array instead of three
  `HashSet`s, read exact bounds from the indexed object (no second hash
  lookup), and answer relation membership from the existing member → relations
  index instead of scanning country-sized member lists.
- `cbcd453259` — tag checker: index the 884 presets with a required tag key
  and evaluate only the presets a primitive's tags can match.
- `5002c97acf` — presets: evaluate `PresetCondition` against borrowed values
  instead of cloning a `Vec<String>` per condition per match (shared
  `rosm-core`; no behaviour change).

The item-45 dogfood script now runs its two validator passes in 28.2 s each
(previously 58.5 s and 56.6 s); the MapCSS commit accounts for about 12 s of
that and the two preset commits for about 16 s.

### Verification after round 4

| Suite | Result |
| --- | --- |
| `rosm-core` `cargo test` | 391 passed (363 + 7 + 20 + 1) |
| `rosm-core` `cargo test --features wasm` | 407 passed (376 + 7 + 20 + 3 + 1) |
| `rosm-gui` `cargo test` | 606 passed, 1 ignored |
| `rosm` `cargo test` | 201 passed (183 + 1 + 7 + 6 + 4) |
| Recorded CLI replay | 397/397, fallback 0.0% |
| `--validate-dump` parity | 4,446 findings identical |

All checks were run from scratch with `CARGO_BUILD_JOBS=1`,
`CARGO_PROFILE_DEV_DEBUG=0` and `TMPDIR=/home/jekader/code/tmp`.

### What remains

1. **MapCSS tag checker, 17.9 s.** Geometry is 8.8 s: rule 17 1.0 s, rule 34
   (`way >[index=1] node`, every node) 0.94 s, rule 19 0.86 s, rule 24 0.84 s,
   rule 16 0.68 s, rule 20 0.59 s. The rest is combinations 2.05 s, highways
   1.63 s, unnecessary 1.45 s, deprecated 1.36 s and addresses 0.79 s.
   Evaluating rule 34 from the parent way side and memoising spatial pair
   predicates across rules are the next steps.
2. **Core checks, 8.6 s.** Crossing ways, unconnected ways and power lines
   still account for 4.5 s; they were not part of this round.
3. **Edit clone, 64–70 ms.** The measured breakdown is above; a safe
   mutation journal needs the command/map access rewrite described there.
4. **Render frame and peak RSS** are unchanged (about 310–345 ms at 960×600
   and 560 MiB); they were round-2 targets.

## Round 5 (item 48)

Started from `d5821a8e7d` on the same machine and dataset. This round targets
the last round-4 item: every edit pays one whole `DataSet` clone because the
copy-on-write `DataStore` deep-clones on the first mutation of a command.

### What the clone really copies

Two harnesses were added to measure it reproducibly:

```sh
# wall time: whole clone, per map, real commands, undo, scaling
cd rust/gui
TMPDIR=/home/jekader/code/tmp ./target/debug/rosm-gui --bench-edit --repeat 7 \
  /home/jekader/rosm-demo/liechtenstein-latest.osm.pbf

# allocation counts and bytes (counts do not depend on opt-level)
cd rust/rosm-core
TMPDIR=/home/jekader/code/tmp cargo run --example edit_clone -- \
  /home/jekader/rosm-demo/liechtenstein-latest.osm.pbf
```

`rosm-gui --bench-edit` (opt-level-1 dev build, median of seven):

| Part | Before |
| --- | ---: |
| whole `DataSet` clone | **49.4 ms** |
| `nodes` (357,487) | 35.5 ms |
| `ways` (42,305) | 20.9 ms |
| `relations` (1,051) | 7.5 ms |
| order vectors | 0.5 ms |
| `move_node` (snapshot + mutation) | 52.3 ms |
| `set_tag` | 47.5 ms |
| `split_way` | 46.8 ms |
| `reverse_way` | 49.1 ms |
| undo / redo | 0.001 ms |

The scaling rows clone subsets of the extract; the cost is linear at
**130–152 ns per node** (5.8 ms at 44,685 nodes, 11.7 at 89,371, 23.2 at
178,743, 54.2 at 357,487). A command costs exactly one clone: the
snapshot before the mutation is a refcount bump, the first mutable access
clones, and the snapshot after it is another refcount bump.

`examples/edit_clone.rs` installs a counting global allocator around one
clone. For the same extract:

| Part | Allocations | Bytes |
| --- | ---: | ---: |
| whole `DataSet` | **554,919** | 74.3 MB |
| `nodes` | 389,989 | 56.6 MB |
| `ways` | 88,459 | 10.7 MB |
| `relations` | 76,468 | 3.8 MB |
| order vectors | 3 | 3.2 MB |

`nodes` dominates because every one of the 357,487 nodes owns a timestamp
`String` (the extract is anonymous, so `user` is `Some("")` and does not
allocate): one 20-byte string plus one `BTreeMap` leaf block per 11 entries is
390k allocations. Each way owns its `nodes: Vec<i64>` (42k allocations) and a
timestamp string (42k); tags are already `Arc`-shared. Relations are only
1,051, but their 60,359 members each own a `kind` and a `role` `String`, so
cloning the relation map is 76k allocations for 3.8 MB. Order vectors are one
allocation each and only 3.2 MB: cheap.

So the clone is not dominated by map structure but by one owned field string
per node/way and per relation member, re-allocated on every snapshot.

### Persistent maps: the fix

Chosen approach: back `DataSet.nodes`, `ways` and `relations` with
`im::OrdMap` (a persistent ordered map). Cloning a map is a root refcount
bump; a command's first mutation copies only the O(log n) path to the
primitive it changes, so a snapshot is O(1) plus the changed path.

The migration was checked against the whole code base, not only the 47
`editor.rs` accesses:

- `get`, `get_mut`, `insert`, `remove`, `contains_key`, `iter`, `values`,
  `keys`, `range` and `len` exist on `OrdMap` with the same shape, so the
  serializers (`pbf.rs`, `xml.rs`, `dump.rs`, `api/changes.rs`), the
  validators and the GUI readers compile unchanged.
- Only `pbf.rs` constructs a `DataSet` from a map literal; the other data
  sets use `DataSet::default()` or a reader.
- `OrdMap` has no `values_mut`/`retain`. There were 26 such sites
  (`editor.rs` 20, `model.rs` 3, `api/changes.rs` 2, `gui/services.rs` 3);
  each now collects the keys and calls `get_mut`, or removes the deleted
  keys. That is the only non-mechanical shape, and it is local.
- The whole migration was 77 compiler errors, all of the two kinds above
  (missing `values_mut`/`retain`, and `Vec<&T>` collected from `values()`).
  No serializer, validator or GUI logic changed.

| Edit phase | Before | After |
| --- | ---: | ---: |
| whole `DataSet` clone | 49.4 ms | **0.1 ms** |
| `move_node` (snapshot + mutation) | 52.3 ms | **0.3 ms** |
| `set_tag` | 47.5 ms | **0.3 ms** |
| `split_way` | 46.8 ms | **1.2 ms** |
| `reverse_way` | 49.1 ms | **1.6 ms** |
| undo / redo | 0.001 ms | 0.001 ms |
| clone scaling | 130–152 ns/node | **0.3–0.4 ns/node**, flat |

The remaining command cost is the touched primitive's clone and path copy,
not the data set size: at 44,685 nodes the whole clone is still 0.0 ms and at
357,487 it is 0.2 ms. Composite commands that touch every way or relation
still copy every touched value, as they did before, but a node/way/tag move
no longer does.

The price is in the open path and map overhead, measured in the same sitting:

| Phase | Before | After |
| --- | ---: | ---: |
| parse (PBF) | 663.8 ms | 988.5 ms |
| app-init | 23.3 ms | 23.7 ms |
| validator | 29.2–30.5 s (round 4) | 29.7–31.4 s |
| render-country | 305.6 ms | 275.8–355.8 ms (run noise) |
| render-close | 365.9 ms | 339.7–361.8 ms (run noise) |
| peak RSS | 547.6 MiB | 608–622 MiB |

Parse grows because `im::OrdMap`'s `FromIterator` is n insertion-path copies;
it allocates no per-node strings, but the tree path is rebuilt per insert.
Peak RSS grows because the RRB tree stores entries in its own chunks instead
of the `BTreeMap` leaves. Both are one-time session costs; the edit path was
paid on every command.

A second structural option was measured before deciding: keep `BTreeMap` and
store `Arc<Node>`/`Arc<Way>`/`Arc<Relation>` as the values (share primitive
payloads, keep the public map type). It preserved parse (738.7 ms) and RSS
(563.2 MiB) but a snapshot still copies the map spine and atomically bumps
about 400k `Arc` refcounts, so commands stayed at 13–17 ms. It is recorded
here as the fallback if the open-time cost is judged too high; its diff was
not committed.

### Verification after round 5

All checks were run from scratch with `CARGO_BUILD_JOBS=1`,
`CARGO_PROFILE_DEV_DEBUG=0` and `TMPDIR=/home/jekader/code/tmp`.

| Suite | Result |
| --- | --- |
| `rosm-core` `cargo test` | 391 passed (363 + 7 + 20 + 1) |
| `rosm-core` `cargo test --features wasm` | 407 passed (376 + 7 + 20 + 3 + 1) |
| `rosm-gui` `cargo test` | 606 passed, 1 ignored |
| `rosm` `cargo test` | 201 passed (183 + 1 + 7 + 6 + 4) |
| Recorded CLI replay | 397/397, fallback 0.0% |
| `--validate-dump` parity | 4,446 findings identical |

### Fixes (one commit each)

- `5955e648a1` — `rosm-gui --bench-edit` and the `edit_clone` core example:
  the clone/allocation breakdown above, reproducible on any extract.
- `4f29733484` — `rosm-core`: back the data set with `im::OrdMap`, so the
  copy-on-write snapshot is O(1) plus the changed path.

### What remains

1. **Parse regression, 663.8 → 988.5 ms.** The next step is a bulk builder
   for the persistent map (build the RRB tree from already-sorted
   `Vec<(id, primitive)>` in one pass instead of n insert paths), or a
   persistent map with an O(n) constructor. That would keep the O(1)
   snapshots without the open-time cost.
2. **Base RSS +60–75 MiB.** A chunked map with tighter leaf packing, or the
   `Arc`-value fallback above, trades some edit time back for memory. The
   undo history now shares unchanged subtrees instead of keeping one full
   data set per edit, so long sessions should use much less memory than the
   peak RSS row shows; that needs an edit-heavy run to measure.
3. **MapCSS tag checker, 17.9 s, and core checks, 8.6 s**, are unchanged
   from round 4 and remain the validator's cost.
4. **Render frame** (about 310–360 ms at 960×600) is unchanged within run
   noise and was a round-2 target.

## Round 5 follow-up (item 49)

Started from `8eeba17894` on the same machine and dataset, after the
`im::OrdMap` switch. This round takes the three follow-ups that switch left:
the open/parse regression, the edit-history RSS, and the MapCSS residual.

### 1. Bulk-building the data set maps

`im::OrdMap` has no bulk constructor: its `FromIterator` is one B-tree insert
per entry, and a node insert clones the value down every level. With sorted
input the tree stays on its right edge, but each insert still shifts chunk
entries and splits leaves, which is the 280-320 ms the parse paid for the
357k-node map alone.

The data set maps are now `rosm_core::pmap::PMap`: entries are packed in
sorted 256-entry leaf vectors and an `im::OrdMap` indexes the leaves by their
largest key. `FromIterator` sorts (the PBF reader is already sorted), fills
the leaves directly and inserts one index entry per leaf, so the index has
about 1,400 entries instead of 357k. Cloning is still O(1) (index root and
leaves shared), a lookup is one index lookup plus a binary search in one
leaf, and a mutation copies one leaf plus the index path. The serializers and
validators were not changed.

| Phase | Round 5 (`im::OrdMap`) | This round (`PMap`) |
| --- | ---: | ---: |
| parse (PBF), `--bench-perf` | 988.5-994.6 ms | **668-711 ms** |
| peak RSS (full run) | 608-677 MiB | **574 MiB** |
| `edit-clone` | 0.1 ms | 0.0 ms |
| `move-node` / `set-tag` | 0.3 ms | 0.0 ms |
| `split-way` | 1.2 ms | 0.7 ms |
| `reverse-way` | 1.6 ms | 0.8 ms |

The parse regression is recovered (994.6 - 711.4 = 283 ms; the earlier run
measured 327 ms) and peak RSS is below the `im::OrdMap` figure, because the
packed leaves replace `im`'s chunks.

### 2. Edit-heavy RSS

The long-session harness is a scripted session of 4,500 commands: five
rounds of 300 real edits (`move-node`, `select`, `tag`) followed by 200
undos, 200 redos and 200 undos, run through `rosm-gui --script` with peak RSS
from `RUSAGE_CHILDREN`:

```sh
rosm-gui --script long-edit.txt liechtenstein-latest.osm.pbf
```

| Run | Peak RSS |
| --- | ---: |
| round start (`im::OrdMap`, `Vec` order lists) | **1241.5 MiB** |
| `PMap` maps, `Vec` order lists | 1205.2 MiB |
| final (`PMap` maps, persistent order lists) | **586.7 MiB** |
| empty script (open + app only) | 548.0 MiB |

The maps were not the retention: the `node_order`/`way_order`/`relation_order`
lists were plain `Vec<i64>`, so every copy-on-write snapshot cloned about
3.6 MiB of them, and each undo entry kept its own copy alive. They are
`im::Vector<i64>` now: O(1) clone, same iteration order, `push_back` on read.
The undo and redo entries hold only `Arc<DataSet>` snapshots; a new command
clears redo and drops those snapshots, and the map leaves only point down
(index to leaf), so there is no `Arc` cycle. The long session peaked 38 MiB
over the empty-script run of the same build (586.7 vs 548.0 MiB); at round
start the same session peaked at 1241.5 MiB.

### 3. MapCSS residual

`ROSM_MAPCSS_TIMING=1 ROSM_MAPCSS_RULES=1` on `--validate-dump` splits the
17.9 s tag checker. The per-sheet totals are dominated by dispatch (choosing
which rules to try per primitive), not only by rule evaluation: the parent
index was walked for every primitive of a sheet with a parent-keyed rule, and
each parent's tags were hashed again for every child.

Safe fixes, all producing the same dump:

- Each parent's matching keys become a cached bit mask, so a way's tags are
  scanned once instead of once per node (the largest dispatch cost).
- `[index=1]`/`[index=-1]` compare numerically and the exact-index path no
  longer allocates a `Vec` per parent; bare type selectors skip the link
  cache.
- Area rings are shared from the ring cache behind an `Arc` instead of being
  deep-copied per spatial query.
- A very large bounding-box query scans only the requested primitive kinds
  (nodes, ways, relations) instead of all objects.

| Item | Before | After |
| --- | ---: | ---: |
| MapCSS total | 17.9 s | **17.5 s** (17.5-18.0 across runs) |
| geometry sheet | 8.7 s | **7.7-8.3 s** |
| top rule (`way >[index=1] node`) | 997.6 ms | **586.2 ms** |
| parent-index dispatch | 2.7 s | **2.0 s** |

The remaining MapCSS cost is spatial rule evaluation (geometry rules 17, 19,
20, 24, 16) and the per-primitive tag dispatch; the core checks (8.6 s) were
not touched.

### Verification after the follow-up

All checks were run from scratch with `CARGO_BUILD_JOBS=1`,
`CARGO_PROFILE_DEV_DEBUG=0` and `TMPDIR=/home/jekader/code/tmp`.

| Suite | Result |
| --- | --- |
| `rosm-core` `cargo test` | 395 passed (367 + 7 + 20 + 1; 4 new `pmap` tests) |
| `rosm-core` `cargo test --features wasm` | 411 passed (380 + 7 + 20 + 3 + 1) |
| `rosm-gui` `cargo test` | 613 passed, 1 ignored |
| `rosm` `cargo test` | 201 passed (183 + 1 + 7 + 6 + 4) |
| Recorded CLI replay | 397/397, fallback 0.0% |
| `--validate-dump` parity | 4,446 findings byte-identical |

### Fixes (one commit each)

- `6945a3e681` - `rosm-core`: `PMap`, the bulk-built persistent data set maps.
- `29cf3fd60a` - `rosm-core`: share the order lists across snapshots.
- `1561f5bd92` - `gui`: MapCSS dispatch and spatial micro-optimisations.

### What remains

1. **MapCSS, 17.5 s.** Geometry is still 7.7-8.3 s: the spatial rules repeat
   containment/crossing work for the same primitive pairs across rules and
   selectors. Memoising those pair predicates, or evaluating the
   `way >[index=...] node` rules from the parent way side, is the next step.
   *Round 6: 10.8 s; geometry 5.3 s after the integer-key hasher and the
   spatial trims.*
2. **Core checks, 8.6 s**, unchanged.
   *Round 6: 7.9-8.3 s; power lines 1.8 s -> 0.35 s.*
3. **Leaf fragmentation.** `PMap` never merges half-empty leaves on removal;
   a session that deletes hundreds of thousands of primitives would grow the
   leaf index. The current edit workloads do not.
   *Round 6: `PMap::compact`, triggered automatically once the leaves are half
   empty and half the entries were removed since the last rebuild.*

## Map paint vertex budget (owner crash, item 52)

The owner's download panicked in `Device::create_buffer` with a 273,369,880-byte
`egui_vertex_buffer`, over wgpu's 256 MiB (268,435,456) buffer limit. egui
aggregates every shape of a frame into one vertex buffer, so the fix bounds the
map's per-frame vertex count by design. Same machine and build as above.

`egui::epaint::Vertex` is **20 bytes** (pos 8 + uv 8 + colour 4), so 256 MiB is
13,421,772 vertices. The map budget is **8,000,000 vertices (160,000,000 bytes,
152.6 MiB)**, leaving ~96 MiB for the rest of the frame. `src/budget.rs` holds
the cost model, the degradation ladder and the hard charge; the unit tests
check every shape estimate against a real egui tessellation.

Harness (no GPU, no validator):

```sh
cd rust/gui
TMPDIR=/home/jekader/code/tmp ./target/debug/rosm-gui --bench-vertices \
  --zooms 4,6,8,10,12,14,16,19 [--vertex-budget N] [--synthetic NxM] <file>
```

It prints, per zoom level, the chosen detail stage, total shapes/vertices in
MiB and as a percentage of the 256 MiB buffer, the dropped shapes, the scene
estimate and the plan, then the per-layer breakdown (areas, area lines/labels,
way fills/lines/labels, node symbols/labels).

### Liechtenstein (357,487 nodes, 42,305 ways, 1,051 relations), 1280x800

Full cost, default 8 M budget: every zoom level fits, no degradation.

| z | shapes | vertices | MiB | % of 256 MiB |
| ---: | ---: | ---: | ---: | ---: |
| 4 | 6,083 | 97,520 | 1.86 | 0.7 |
| 6 | 14,579 | 235,556 | 4.49 | 1.8 |
| 8 | 17,686 | 315,072 | 6.01 | 2.3 |
| 10 | 28,379 | 650,996 | 12.42 | 4.9 |
| 12 | 49,820 | 1,435,828 | 27.39 | 10.7 |
| 14 | 40,083 | 1,244,876 | 23.74 | 9.3 |
| 16 | 32,505 | 629,128 | 12.00 | 4.7 |
| 19 | 90,337 | 1,589,772 | 30.32 | 11.8 |

At z19 way labels are 585 shapes / 35,280 vertices; at z4 area outlines are
6,064 shapes / 97,024 vertices (a country boundary is many dashed ring
segments).

### Synthetic large dataset (200,000 nodes, 20,000 ways, 50-point ways)

Default 8 M budget: full detail at every zoom.

| z | shapes | vertices | MiB | % of 256 MiB |
| ---: | ---: | ---: | ---: | ---: |
| 4 | 20,000 | 1,044,992 | 19.93 | 7.8 |
| 6 | 20,000 | 2,240,000 | 42.72 | 16.7 |
| 8 | 9,159 | 1,905,072 | 36.34 | 14.2 |
| 12 | 799 | 166,192 | 3.17 | 1.2 |
| 19 | 331 | 68,848 | 1.31 | 0.5 |

### Before and after at the crash scale

800,000 nodes and 240,000 ways at z6 is a download that would have produced the
owner's oversized frame:

| | detail | vertices | MiB | % of 256 MiB | dropped |
| --- | --- | ---: | ---: | ---: | ---: |
| before (no budget) | full | 14,265,776 | **272.10** | **106.3** | 0 |
| after (8 M budget) | half | 2,089,968 | **39.86** | **15.6** | 0 |

The plan at 8 M chose `half` (way geometry simplified at 2 px) with a plan of
7,132,888 vertices; the painted frame came in at 2.09 M, well inside it.

### Degradation stages on Liechtenstein with a forced 400,000 budget

| z | stage | painted vertices | dropped shapes |
| ---: | --- | ---: | ---: |
| 4 | full | 97,520 | 0 |
| 8 | capped | 122,148 | 4,232 |
| 10 | capped | 160,736 | 7,757 |
| 12 | capped | 250,808 | 7,729 |
| 16 | capped | 306,744 | 0 |
| 19 | capped | 240,924 | 4,613 |

The stage is chosen per frame from the gathered scene, not from the zoom level
directly, so a sparse view at low zoom stays at full detail while a dense one
degrades. At z8/z10/z12 the area pool (28% of the forced budget) is what runs
out first; at z19 the area and node shares cannot hold one average primitive
and those categories are dropped whole.

## Round 6 (item 65)

Started from `83261ba4ac` on the same machine and dataset. This round takes
the two follow-ups round 5 left: the `PMap` leaves a mass deletion leaves half
empty, and the validator residual (MapCSS 17.5 s, core checks 8.6 s in round
5; both re-measured here). The render path and peak RSS were not touched.

### 1. PMap compaction

Removal drops entries but keeps the leaf vectors, so a session that deletes
thousands of primitives kept the leaf count and capacity of the original data
set. `PMap::compact` now rebuilds the leaf index from the sorted entries: it
walks the leaves in key order (moving entries out of a leaf no snapshot
shares, cloning only shared ones), packs them into full `LEAF`-sized vectors
and shrinks the tail. Removal triggers it when the leaves are at most half
full *and* at least half of the current entries were removed since the last
rebuild, so the O(n) pass is amortised over n/2 deletions and never runs per
edit; the check itself is O(1). `PMap::stats` reports leaf/entry/capacity
counts, `set_auto_compact` turns the trigger off for measurement, and
`compact` can be called explicitly.

`rosm-gui --bench-edit` ends with a delete bench: it removes 90% of the ways
(and then of the nodes) from a freshly packed map one primitive at a time,
with compaction on and off, probing 100k lookups per direction before and
after.

| Delete bench, Liechtenstein | Compaction off | Compaction on |
| --- | ---: | ---: |
| ways: 38,074 of 42,305 removed | 34.2 ms (0.90 µs/delete) | 51.2 ms (1.34 µs/delete) |
| ways leaves / capacity | 166 → 166 / 42,305 → 42,305 | **166 → 21 / 42,305 → 5,376** |
| ways map (leaf storage) | 5.81 → 5.81 MiB | **5.81 → 0.74 MiB** |
| ways lookup, hit / miss | 375.7 → 224.1 / 279.6 → 225.1 ns | 370.9 → 208.3 / 275.6 → 203.2 ns |
| nodes: 321,738 of 357,487 removed | 275.1 ms (0.86 µs/delete) | 332.8 ms (1.03 µs/delete) |
| nodes leaves / capacity | 1,397 → 1,397 / 357,487 → 357,487 | **1,397 → 175 / 357,487 → 44,800** |
| nodes map (leaf storage) | 46.37 → 46.37 MiB | **46.37 → 5.81 MiB** |
| nodes lookup, hit / miss | 554.2 → 282.6 / 298.6 → 237.1 ns | 516.2 → 288.8 / 294.3 → 242.0 ns |
| explicit `compact()` afterwards | ways 4.1 ms → 17 leaves, 0.58 MiB; nodes 12.4 ms → 140 leaves, 4.64 MiB | |

Two honest corrections to the premise: lookups do *not* get slower as leaves
empty. A lookup is one index lookup plus a binary search in one leaf, and a
sparse leaf has fewer entries to compare, so the fragmented map is if anything
slightly faster to search. What fragmentation costs is memory, and that is
what compaction gives back (8x on the node map above). The price is visible
in the delete column: compaction-on pays about 0.2–0.4 µs per delete more
than compaction-off, because the rebuilds are included; that is the
amortised O(1) cost, and an explicit `compact()` of the final maps costs only
4–12 ms.

### 2. Validator residual

`ROSM_VALIDATOR_TIMING=1` (now also printed per core check), `ROSM_MAPCSS_TIMING=1`
and `ROSM_MAPCSS_RULES=1` were used on `--validate-dump`. Same sitting, before
this round's changes vs after:

| Validator part | Before | After |
| --- | ---: | ---: |
| core checks (`rosm-core`) | 9,481–10,029 ms | **7,927–8,318 ms** |
| preset tag checker | 2,453–2,457 ms | 2,330–2,721 ms (unchanged code) |
| MapCSS tag checker | 15,466–15,888 ms | **10,764–10,906 ms** |
| plugins | <1 ms | <1 ms |
| full validator | 27.8–28.4 s | **21.5–21.9 s** |

The dump is byte-identical after every change: **4,446 findings**.

Per MapCSS stylesheet (one timing run, milliseconds):

| Stylesheet | Before | After |
| --- | ---: | ---: |
| geometry | 7,602.5 | **5,317.9** |
| combinations | 2,023.2 | **1,157.9** |
| deprecated | 1,378.5 | **962.5** |
| unnecessary | 1,553.7 | **940.4** |
| highway | 1,414.2 | **878.6** |
| addresses | 580.5 | **311.5** |
| numeric | 389.5 | **275.7** |
| multiple | 395.9 | **274.8** |
| territories | 254.1 | **199.9** |
| relation | 182.8 | **131.7** |
| wikipedia | 171.3 | **129.8** |
| religion | 151.0 | **114.7** |

Slowest individual rules (same runs):

| Rule | Before | After |
| --- | ---: | ---: |
| geometry 17 (`area[building] ⧉ area[building]`) | 897.8 ms | 598.6 ms |
| geometry 24 (huge-area `⧉` with `parent_tag`) | 722.7 ms | 689.0 ms |
| geometry 19 (`⊆`, water areas) | 686.7 ms | 427.3 ms |
| geometry 16 (`*[building] ∈ area[building]`) | 608.4 ms | 332.1 ms |
| unnecessary 6 (`way[!barrier] >:sameTags node:tagged`) | 603.0 ms | 411.7 ms |
| geometry 30 (`node:unconnected:in-downloaded-area…`) | 582.0 ms | 525.1 ms |
| geometry 34 (`way >[index=1] node`) | 558.3 ms | 240.8 ms |
| geometry 20 (`⊇`, water areas) | 535.9 ms | 408.8 ms |
| unnecessary 2 (`way:closed[boundary] …`) | 315.0 ms | 200.0 ms |
| deprecated 95 (`[regex key ^.$]`) | 304.9 ms | 223.4 ms |

What the MapCSS trims were:

- The data set indexes, the spatial grids, the parent masks and the ring cache
  now use `IdHasher`/`IdMap`, a non-cryptographic multiply-xor hasher for
  trusted integer ids: a short integer lookup costs about 12 ns instead of
  SipHash's 36 ns, and the tag checker performs tens of millions of them per
  run.
- The inside/boundary point test scans each ring once instead of twice,
  `area_contains_outer` gets the bounding-box precheck `area_contains` already
  had, and the strictly-inside predicate no longer repeats the boundary scan.
- The crossing selector answers its member skip from the member → relations
  index instead of materialising the relation's member list per primitive,
  and runs the tag conditions before the area/layer/member lookups.

Per core check (two runs after, milliseconds):

| Check | Before | After |
| --- | ---: | ---: |
| Crossing ways | 2,017.1 | 1,832.0–1,925.2 |
| Power lines | 1,812.1 | **339.8–355.3** |
| Unconnected ways | 1,443.5 | 1,359.1–1,405.9 |
| Duplicated ways | 521.3 | 516.0–740.9 (unchanged code; run noise) |
| Multipolygon | 497.1 | 459.7–467.9 |
| Addresses | 474.0 | 458.1–479.3 |
| Highways | 406.1 | 387.4–477.5 |
| Duplicated nodes | 333.1 | 328.6–403.5 |
| Long segments | 265.7 | 252.1–263.5 |
| Overlapping ways | 251.9 | 228.7–232.2 |
| Direction nodes | 247.6 | 240.1–246.7 |

The two core trims: power lines projected every water segment again for every
power-line segment (twice per pair, with a node lookup each) and now projects
them once when the water area is visited, rejecting disjoint segments by
bounding box; crossing ways rejects self-crossing segment pairs by bounding
box before the line-intersection predicate and skips ways too short to cross.
Unconnected ways keeps each candidate segment's endpoints instead of
re-looking them up per end node and reuses its visited buffer.

### Round-5 follow-up status

| Round-5 follow-up | Round 6 |
| --- | --- |
| MapCSS, 17.5 s | **10.8 s**: integer-key hasher, spatial single-pass and bounds checks, no member-list walk |
| Core checks, 8.6 s | **7.9–8.3 s**: power lines 1.8 → 0.35 s, crossing ways ~10% |
| Leaf fragmentation | **done**: `PMap::compact` with an amortised automatic trigger |

### What remains

1. **MapCSS, 10.8 s.** Geometry is 5.3 s. The top rule (24) is 0.69 s over
   3,050 calls: its huge-area queries fall back to scanning every object of
   the requested kinds, and the candidate scan is repeated per call. Pushing
   tag filters into the query, or caching the huge-query scan, is the next
   step. Rule 17 is 0.6 s and the `way > node` rules still evaluate from the
   child side.
2. **Core checks, 7.9–8.3 s.** Crossing ways (1.8–1.9 s) and unconnected ways
   (1.4 s) are the remaining pair. Duplicated ways, multipolygon and addresses
   are 0.46–0.52 s each.
3. **Preset tag checker, 2.3–2.7 s**, unchanged.
4. **Render frame and peak RSS** are unchanged; they were round-2 targets.

### Verification after round 6

All checks were run from scratch with `CARGO_BUILD_JOBS=1`,
`CARGO_PROFILE_DEV_DEBUG=0` and `TMPDIR=/home/jekader/code/tmp`.

| Suite | Result |
| --- | --- |
| `rosm-core` `cargo test` | 414 passed (386 + 7 + 20 + 1) |
| `rosm-core` `cargo test --features wasm` | 437 passed (405 + 7 + 20 + 4 + 1) |
| `rosm-gui` `cargo test` | 714 passed, 1 ignored |
| `rosm` `cargo test` | 201 passed (183 + 1 + 7 + 6 + 4) |
| Recorded CLI replay | 397/397, fallback 0.0% |
| `--validate-dump` parity | 4,446 findings byte-identical |

### Fixes (one commit each)

- `22e2f1920d` — `rosm-core`: compact `PMap` leaves after mass deletions;
  `gui`: the `--bench-edit` delete bench.
- `c31e9b4088` — `validation` + `mapcss`: trim the validator residual
  (integer-key hasher, power-line crossings, self-crossing bounds, candidate
  endpoints, spatial point test and bounds precheck, member index).


## Round 7 (item 71): pan shape cache

Owner report: panning is much less smooth than JOSM on the same hardware,
because ROSM re-projected and re-emitted every visible primitive on every pan
frame. The map now records a full-detail paint as per-primitive shape groups
(screen bounds, scene cost, label cost, budget charge and layer) and
pre-renders a **25% margin** of the viewport width and height on each side.
While the viewport stays inside that margin, replay translates the recorded
shapes by the pan delta, filters groups outside the viewport with the same
rules as the gather, replans from the visible groups and charges every shape
against the frame budget. A pan past the margin, or any change of zoom,
viewport size/position, data revision, style, selection, filters or remaining
budget, rebuilds the recording. The recording is kept only when the expanded
scene planned at `full` with nothing dropped, so a frame that would degrade
still uses the old path. `ROSM_NO_PAN_CACHE=1` turns the cache off for a
before/after run.

`--bench-pan` pans 100 px per frame (reversing every two steps to stay inside
the margin), at the fit-to-extract zoom and four levels closer, and prints the
average frame time, cache builds and hits:

```sh
cd rust/gui
TMPDIR=/home/jekader/code/tmp CARGO_BUILD_JOBS=1 CARGO_PROFILE_DEV_DEBUG=0 \
  cargo build
# before
ROSM_NO_PAN_CACHE=1 TMPDIR=/home/jekader/code/tmp \
  ./target/debug/rosm-gui --bench-pan --frames 16 --size 1280x800 \
  /home/jekader/rosm-demo/liechtenstein-latest.osm.pbf
# after
TMPDIR=/home/jekader/code/tmp \
  ./target/debug/rosm-gui --bench-pan --frames 16 --size 1280x800 \
  /home/jekader/rosm-demo/liechtenstein-latest.osm.pbf
```

Median of three runs on the machine above (debug profile, software Vulkan):

| View | Before (cache off) | After (cache on) | Speed-up |
| --- | --- | --- | --- |
| pan-country (z 9.94) | **367.6 ms/frame** (2.7 fps; ui 217.9, tess 53.3, gpu 96.4) | **228.1 ms/frame** (4.4 fps; ui 75.2, tess 53.2, gpu 101.5) | 1.61x frame, 2.9x ui |
| pan-close (z 13.94) | **453.7 ms/frame** (2.2 fps; ui 279.1, tess 64.8, gpu 109.8) | **260.8 ms/frame** (3.8 fps; ui 84.4, tess 62.3, gpu 114.1) | 1.74x frame, 3.3x ui |

A 16-frame ping-pong run rebuilds the recording 1–3 times (the initial warm-up
passes plus the first measured frame); every other frame is a replay. What is
left is egui tessellation and the software GPU, which the shape cache does not
touch; the paint statistics of a replay count the shapes that intersect the
current viewport, so they can be lower than the uncached gather's grid-cell
over-inclusion without changing a pixel.

Verification for this round:

| Suite | Result |
| --- | --- |
| `rosm-gui` `cargo test` | **748 passed, 0 failed, 1 ignored** |
| `rosm-core` `cargo test` | 414 passed |
| `rosm-core` `cargo test --features wasm` | 437 passed |
| `rosm` `cargo test` | 201 passed |
| Recorded CLI replay | 397/397, fallback 0.0% |
| `--validate-dump` on Liechtenstein | 4,451 findings, md5 `40d42cacdb1ee7897806ab6d221b15a8` unchanged |

The two new tests count cache builds and hits across a pan inside and past the
margin and a zoom change, and compare the tessellated vertices of a cached pan
with a freshly painted view at the same position (worst vertex moved < 0.05 px,
no colour changes).

## Round 8 (item 73): way meshes

Item 71 left egui tessellation as the second cost after the software GPU.
Ways were recorded as line shapes, so every replay re-ran egui's path stroker
(normals, miter joins, feathering) over every visible way. `src/waymesh.rs`
now expands a way stroke into the exact mesh egui would tessellate - miter
joins cut at sharp corners, both stroke sides, caps and the one-point
anti-aliasing feather - and the pan recording stores that mesh. A replay
translates the vertices in one pass and appends consecutive meshes into one
shape, so the tessellator's per-shape bookkeeping is paid once per run instead
of once per way. Thin strokes (below one pixel) and dashed styles stay line
shapes: a thin stroke already tessellates to the same three vertices per point
the mesh would hold, and dashes are many separate segments.

The mesh is pixel-identical to the old path. A unit test compares it vertex by
vertex with `epaint::Tessellator` for five polylines at four widths, and a
screenshot test renders a fixed view through the mesh path and through the old
line path and compares the FNV hash of the framebuffer (identical). The budget
estimate of a way stroke is the larger of the old line estimate and the exact
mesh count, so the plan is never optimistic; at `full` detail a pool may
borrow from the shared frame budget when an estimate is a few vertices short
(the frame stays the hard stop), because the exact mesh charge exposed an
optimistic scanline-fill estimate that the old line over-estimate absorbed.

Measurements on Liechtenstein, same sitting, `before` = the HEAD binary and
`after` = this change, 1280x800, debug build. `--bench-frames 10` is the median
of five alternating runs; `--bench-pan --frames 16` the median of three:

| Harness | Before | After | Change |
| --- | --- | --- | --- |
| bench-frames avg | 195.7 ms (ui 65.9, tess 45.1, gpu 86.3) | 197.8 ms (ui 70.3, tess 41.0, gpu 86.5) | frame +1%, tess -9% |
| pan-country avg | 203.2 ms (ui 66.6, tess 48.0, gpu 89.1) | 203.6 ms (ui 70.0, tess 45.6, gpu 85.8) | frame 0%, tess -5% |
| pan-close avg | 238.8 ms (ui 78.2, tess 57.6, gpu 103.1) | 223.4 ms (ui 75.3, tess 44.8, gpu 102.4) | frame -6.4%, tess -22% |

Tessellation share of the frame: 23.0% -> 20.7% (bench-frames), 23.6% ->
22.4% (pan-country), 24.1% -> 20.1% (pan-close).

What the numbers say: the mesh path clearly removes tessellation work, most of
all at the dense close view where thick strokes dominate. The frame gain is
much smaller than the tessellation gain because a replay still has to copy and
translate every vertex into egui's output mesh, and at country zoom three
cache rebuilds per 16 frames rebuild the meshes. The software GPU and the
unavoidable vertex copy are what remain.

The item-45 dogfood script (`--script-times`) ran 48.6 s before and 47.9 s
after. It is validator-dominated (two ~22 s validator runs), so the map
change is inside the run-to-run noise; it is reported for completeness.

Verification for this round:

| Suite | Result |
| --- | --- |
| `rosm-gui` `cargo test` | **767 passed, 0 failed, 1 ignored** (757 + 10 new) |
| `rosm-core` `cargo test` | 414 passed |
| `rosm-core` `cargo test --features wasm` | 437 passed |
| `rosm` `cargo test` | 201 passed |
| Recorded CLI replay | 397/397, fallback 0.0% |
| `--validate-dump` on Liechtenstein | 4,451 findings, md5 `40d42cacdb1ee7897806ab6d221b15a8` unchanged |

## Round 9 (item 86): frame HUD and adaptive detail

The owner still perceives panning as less smooth than JOSM, but the headless
benchmarks run on the software adapter (lavapipe/llvmpipe), so their frame
times do not describe his GPU. Two pieces answer that: a HUD with real numbers
on his machine, and a policy that degrades gracefully when a frame is slow.

### The frame HUD

`View → Frame HUD` (or Preferences → Rendering) draws a compact overlay at the
bottom-left of the map. It is off by default and persisted as
`[display] frame_hud = true`:

```
20.0 ms · 50 fps
ui 4.0 ms · 12k vtx · LOD no labels
```

- **First line** - the total frame time, averaged over the last 30 frames, and
  the fps it implies (`1000 / ms`). In the interactive shell this is wall-clock
  time between frames, so it includes presentation and vsync; in
  `--bench-frames`/`--screenshot` the same line is fed from the harness's
  existing `FrameTiming` (`ui + tessellate + gpu`), not from new
  instrumentation.
- **Second line** - the UI build time of the last frame (time inside
  `RosmApp::show`, excluding egui tessellation and the GPU), the estimated
  vertices handed to egui (`PaintStats::estimated_vertices`), and the current
  adaptive level.

One idle gap is clamped to 250 ms before it enters the average, so a window
left alone for minutes does not look like thirty slow frames. The HUD costs
two text galleys and one background rectangle; nothing is timed per shape.

### Adaptive detail

Preferences → Rendering exposes the policy: **Off / Auto** (Auto is the
default) and the four thresholds. The ladder only ever removes work:

| Level | What it hides |
| --- | --- |
| `full` | nothing beyond the vertex plan |
| `no labels` | node, way and area labels |
| `no node dots` | the regular node symbols (selected/hovered nodes stay) |
| `major only` | minor ways and areas |

The controller reads the same 30-frame average as the HUD:

- **drop** one level when the smoothed frame time stays **above 33 ms** for
  **30 consecutive frames** (the defaults);
- **restore** one level when it stays **below 20 ms** for **90 consecutive
  frames** - a lower threshold for longer, the hysteresis;
- a frame between the two thresholds resets both runs, so a frame time that
  hovers in the band cannot climb down and back up;
- every change resets the runs and moves exactly one level, so reaching
  `major only` takes three sustained intervals and recovering takes three
  longer ones.

The thresholds are clamped to a sane order on load and on edit: recovery must
be strictly below the drop threshold and its frame count at least the drop's.
The policy is persistent (`adaptive_detail`, `adaptive_drop_ms`,
`adaptive_drop_frames`, `adaptive_recover_ms`, `adaptive_recover_frames`).

### Interaction with the vertex budget and the pan cache

The vertex budget remains the hard cap. The adaptive level is applied *after*
`Plan::for_scene` by zeroing label or node allowance (and it only ever skips
minor shapes), so it can tighten a plan but never widen it; `Charge` still
refuses anything past the budget at any level.

The level is part of the pan-cache key. A level change invalidates the
recorded scene, the next paint rebuilds it once and replays it, and following
frames replay the rebuilt scene until the level changes again (tested with the
build counter).

### Measured behaviour

`--bench-frames 10 --size 1280x800` on Liechtenstein (software adapter, this
box) after the change:

| Run | Frame | ui | tessellate | gpu |
| --- | --- | --- | --- | --- |
| bench-frames avg | 193.2 ms | 66.4 ms | 42.7 ms | 84.0 ms |

That is ~5 fps on the software adapter, so Auto would step down once per
sustained 30-frame interval (about 2 s each here) until `major only`. On a
60 fps display the same policy reacts after half a second of misses and
recovers after 1.5 s of comfortably fast frames. The HUD is the way to read the
real numbers on the owner's GPU; a headless run states the policy and the
level it painted at next to the frame report.

### Tests

- Ladder decisions on synthetic frame-time sequences: a drop at exactly the
  frame count, one-level restores, the hysteresis band holding a level,
  alternating slow/fast frames not oscillating, and a band frame resetting
  both runs.
- The moving average keeps exactly the last 30 frames, ignores non-finite
  samples and clamps idle gaps.
- The pan cache rebuilds exactly once per adaptive-level change.
- The adaptive level can only lower the painted vertex count and never
  exceeds the vertex budget; stepping through every level and back to `full`
  restores the identical tessellated vertices (the golden suite renders with
  adaptation off, i.e. `full`, and is byte-identical).
- The HUD text is compact and uses only glyphs the bundled font has; the
  overlay draws nothing while disabled and the two lines with values when
  enabled.

## Round 10 (item 88, bug 1): node dots are never adaptive

The owner saw no node dots at zoom 16 on a slow machine and large yellow
squares at 17. The zoom table was not the problem: the item-86 ladder had
"no node dots" as its second step, and on a GPU that misses 33 ms the
controller reached it within a second. Node dots are the editing primitives,
so losing them silently is unacceptable even on a slow GPU.

What changed:

- The adaptive ladder is now **full → no labels → major only**. The
  `NoNodeDots` level is gone, and `Plan::apply_adaptive` only zeroes the label
  allowance; node allowance, node cap and `draw_nodes` are never touched.
- The zoom table is the only thing that sizes node dots: hidden below z16,
  a medium dot at z16, the style's full size from z17. It does not read frame
  time.
- The medium dot is **2 px wide instead of 1 px**. A 1 px antialiased dot on
  the black background peaks at one pixel of RGB (109, 82, 41); the 2 px dot
  peaks at (194, 144, 64) and is readable. Measured on a single-node fixture
  rendered at z16.
- The frame HUD now shows whenever an adaptive level is active, even with the
  HUD preference off, so reduced detail is never silent. It still shows on
  request at `full`.

Verification: with a synthetic 100 ms frame time the controller reaches
`major only`, and at both z16 and z17 the node layer still draws dots
(`slow_frames_never_hide_node_dots_at_medium_or_full_zoom`). On `bug.osm` at
900x600 the lowest level draws 4558 nodes at z16 (the headless node count);
the previous ladder's node-hiding level drew none.

## Round 11 (item 109): performance checkpoint after the feature rounds

The recorded rows above predate the audio window, the Relations dock and its
index, the interleaved layer stack, plugin map modes, the JOSM cursors, the
Buildings tools guest, custom preset sources, the validator optimisations and
the UI review. Every harness was re-run on the same machine and dataset; the
baseline column is the most recent recorded row for that harness (round in
parentheses). No recorded timing row is more than 10% slower; the two
Relations frame-time regressions found in the new interactive states are
fixed below. Absolute times move with the shared machine, so the ratios are
what to compare.

### Machine state (this sitting)

| | |
| --- | --- |
| CPU | Intel Core i5-10500T, 2.30 GHz base, 6 threads |
| RAM | 7.8 GiB (7,946 MiB); swap 17 GiB with 1.2 GiB in use |
| Load | 1.9-2.2 average: the Orca IDE and other agent sessions share the box |
| Disk | 61 GiB free of the 79 GB `~/code` partition |
| Rust | rustc 1.100.1 (2026-11-25), edition 2024 |
| Profile | `dev`, `debug = 0`, `opt-level = 1` for `rosm-gui` and `rosm-core` |
| Build | `CARGO_BUILD_JOBS=1 CARGO_PROFILE_DEV_DEBUG=0 TMPDIR=/home/jekader/code/tmp` |
| GPU | software Vulkan (lavapipe/llvmpipe); headless offscreen target |

### Commands

`LIE=/home/jekader/rosm-demo/liechtenstein-latest.osm.pbf`, run from
`rust/gui` unless noted. The recorded frame count is 10 (`--bench-perf`
default); medians are over three runs where a run is cheap.

```sh
cargo build
./target/debug/rosm-gui --bench-perf --repeat 2 --frames 10 --size 960x600 $LIE
./target/debug/rosm-gui --bench-perf --repeat 1 --frames 10 --size 1024x700 $LIE
./target/debug/rosm-gui --bench-frames 10 --size 1280x800 $LIE
./target/debug/rosm-gui --bench-pan --frames 16 --size 1280x800 $LIE
./target/debug/rosm-gui --bench-vertices --zooms 4,6,8,10,12,14,16,19 --size 1280x800 $LIE
./target/debug/rosm-gui --bench-edit --repeat 7 $LIE
./target/debug/rosm-gui --script-times --screenshot target/dogfood-liechtenstein.png \
  --script fixtures/dogfood-liechtenstein.script     # opens ../../../data/liechtenstein-latest.osm.pbf
./target/debug/rosm-gui --validate-dump target/validate.tsv $LIE
# CLI fixture, from the repo root:
rust/app/target/debug/rosm validate -i rust/app/fixtures/multipolygon-area.osm -o /tmp/mp.geojson
```

### Recorded baseline vs today

| Harness row | Recorded | Today | Delta |
| --- | ---: | ---: | ---: |
| parse (PBF, median) | 668-711 ms (round 5 follow-up) | **650.6 ms** | -3% to -9% |
| app-init | 23-31 ms (rounds 4/5) | **21.9 ms** | -5% to -29% |
| validator, full GUI run | 21.5-21.9 s (round 6) | **22.31 s** | +2% to +4% |
| peak RSS, full 960x600 run | 574 MiB (round 5 follow-up) | **640.4 MiB** | +11.6% (pan-cache note below) |
| bench-frames 10, 1280x800 | 193.2 ms (ui 66.4, tess 42.7, gpu 84.0) (round 9) | **197.1 ms** (ui 69.2, tess 41.4, gpu 85.2) | +2.0% (ui +4.2%) |
| pan-country, 16 frames | 203.6 ms (ui 70.0, tess 45.6, gpu 85.8) (round 8) | **195.1 ms** (ui 68.1, tess 43.7, gpu 84.2) | -4.2% |
| pan-close, 16 frames | 223.4 ms (ui 75.3, tess 44.8, gpu 102.4) (round 8) | **219.5 ms** (ui 73.7, tess 45.3, gpu 97.5) | -1.7% |
| vertices z4 / z6 / z8 / z10 | 97,520 / 235,556 / 315,072 / 650,996 | **97,448 / 235,136 / 311,828 / 638,148** | -0.1% / -0.2% / -1.0% / -2.0% |
| vertices z12 / z14 / z16 / z19 | 1,435,828 / 1,244,876 / 629,128 / 1,589,772 | **1,327,716 / 1,016,448 / 492,056 / 1,281,860** | -7.5% / -18.3% / -21.8% / -19.4% |
| edit-clone (whole DataSet) | 0.0 ms (round 5 follow-up) | **0.0 ms** | timer floor |
| move-node / set-tag | 0.0 / 0.0 ms | **0.0 / 0.0 ms** | timer floor |
| split-way / reverse-way | 0.7 / 0.8 ms | **0.7 / 0.4 ms** | 0% / -50% |
| undo / redo | 0.001 ms | **0.000 ms** | timer floor |
| delete ways, compaction on | 51.2 ms, 1.34 µs/delete (round 6) | **54.7 ms, 1.44 µs/delete** | +6.8% |
| delete ways, compaction off | 34.2 ms, 0.90 µs/delete | **36.2 ms, 0.95 µs/delete** | +5.8% |
| delete nodes, compaction on | 332.8 ms, 1.03 µs/delete | **321.1 ms, 0.99 µs/delete** | -3.5% |
| delete nodes, compaction off | 275.1 ms, 0.86 µs/delete | **255.9 ms, 0.80 µs/delete** | -7.0% |
| dogfood session total | 47.9 s (round 8) | **47.66 s** | -0.5% |
| GUI dump findings | 4,451, md5 `40d42cacdb1ee7897806ab6d221b15a8` | **4,451, same md5** | unchanged |
| CLI fixture (`multipolygon-area.osm`) | not recorded | **243 ms** median (output md5 `9392e9a39ce954c6881817b1d066a95c`) | new row |

The `--bench-perf` render rows are informational only: they crossed the pan
cache (round 7), which now replays repeated frames, so the post-cache
`--bench-frames` and `--bench-pan` rows above are the comparable ones. Today
at 960x600 they read render-country **198.5 ms** (ui 72.8, tess 39.9, gpu 85.8)
and render-close **181.8 ms** (ui 66.2, tess 37.5, gpu 78.0), against round
4's 308.2 / 328.9 ms.

The new interactive-shaped run at 1024x700 (no earlier record): render-country
**195.9 ms** (ui 69.9, tess 41.6, gpu 84.3), render-close **207.0 ms** (ui 69.8,
tess 39.2, gpu 98.0), peak RSS **679.8 MiB**.

### Regressions found and fixed

Both were frame-time regressions in the new Relations UI, measured at
1280x800 with `relation 8834319` (Liechtenstein's largest, 2,912 members)
opened. Neither state existed when the rows above were recorded, so the
baseline is the same app with no relation open: **209.7 ms/frame, 72.7 ui**.

| Scenario | Before | After | Delta |
| --- | ---: | ---: | ---: |
| Relations dock, relation open | 492.0 ms (ui 351.8) | **208.8 ms (ui 72.9)** | -58% frame, -79% ui |
| Relation editor, relation open | 4,347.5 ms (ui 4,187.2) | **278.0 ms (ui 122.4)** | -94% frame, -97% ui |

The editor row was re-checked while other sessions loaded the box: editor over
the no-relation frame is 1.31-1.32x both before and after the final tweak, so
the ratio holds even though the absolute numbers rise with the load.

- `12deca6be1` - the Relations dock laid out every member row of the opened
  relation on every frame. It is a `show_rows` scroll area now; a frame with
  the largest relation open is back to the no-relation cost (208.8 vs
  209.7 ms), so opening a relation no longer takes the map from ~4.8 to
  ~2 fps on the software adapter.
- `4e7931327a` - the relation editor did the same for its tree and member
  table (4,347 ms/frame). Both are virtualised over a flat row list; the tree
  applies its stored collapse state while flattening and persists a header
  toggle itself. The remaining 278 ms is the window plus the selected-relation
  map highlight (see below), not member count: a one-member relation is
  228.9 ms.

### Costs recorded as inherent

- **Pan-cache memory.** With `ROSM_NO_PAN_CACHE=1` the 960x600 run peaks at
  **577.8 MiB**, within 1% of the 574 MiB record; with the cache it is
  **611.1 MiB**, so the recording costs about **33 MiB** and is what the
  +11.6% RSS row is. At 1280x800 the render caches are larger (673 MiB in the
  pan bench, 679.8 MiB at 1024x700). The cache is the round-7 feature that
  made panning 1.6-1.7x faster; a follow-up to shrink it is not worth it.
- **Relation editor with a country-sized relation.** After the fix, 278 ms
  against 209.7 with no relation open: about 11 ms is the selected-relation
  map highlight and about 20 ms the editor window itself. The cost no longer
  scales with member count, so no follow-up is needed.

### Faster than recorded (bonus, not a goal)

The vertex counts at z14-z19 are 18-22% lower than the vertex-budget record,
and the pan rows are slightly faster. Both are within the later detail/LOD
work and run noise; nothing was traded away for them.

### Verification after the checkpoint

| Suite | Result |
| --- | --- |
| `rosm-gui` unit tests | 997 passed, 2 ignored |
| golden renders | 1 passed, 1 ignored (determinism) |
| UI glyphs | 2 passed |
| WASM plugin examples | 2 passed |
| window sweep | subset passed, full sweep ignored |
| `rosm-core` `cargo test` | 490 passed |
| `rosm-core` `cargo test --features wasm` | 538 passed |
| `rosm` `cargo test` | 206 passed + 20 integration |
| Buildings tools guest | 44 passed |
| Recorded CLI replay | 397/397, fallback 0.0% |
| GUI dump | 4,451 findings, md5 `40d42cacdb1ee7897806ab6d221b15a8` |

Across all GUI targets that is 1,003 passed and 4 ignored, the counts the
brief expects.

The fixture GeoJSON md5 named in the brief (`3921f17ecfe4be8e4c554f508aed81ad`)
still matches no file in the tree: none of the 86 recorded app-case GeoJSON
outputs, and none of the 182 OSM fixtures tried through the CLI validator
before the search was stopped (it was spending minutes in one fixture's
quadratic validator path). The recorded replay diffs every recorded GeoJSON
output byte for byte and passes, which is the same conclusion the earlier
robustness round reached.


## Round 12 (item 150): adaptive detail never hides labels or ways

The owner still saw no POI labels in the installed debug build and reported
that footway and service ways in the middle of `footways.osm` did not render.
Headless screenshots showed both because the adaptive controller only runs in
the live window, where `eframe::App::ui` feeds wall-clock frame gaps into it.
On the debug build a frame at the documented 47.0237, 28.8343, z17.5 view takes
about 230 ms (4 fps), so the 30-frame drop threshold is reached in seconds:
`NoMinor` first hid short thin lines (the footways and service ways) and
`NoLabels` then zeroed the label pool. Recovery needed 90 consecutive frames
under 20 ms, which neither the debug build nor event-driven interactive
repainting ever produces, so the detail level stayed at the bottom for the
rest of the session.

What changed:

- The adaptive ladder is now **full -> simplified -> coarse**. Each level only
  raises the Douglas-Peucker tolerance on way geometry (0 / 2 / 4 px); it never
  removes a way, a label, a node symbol or an area. `Plan::apply_adaptive` and
  the `hides_labels` / `hides_minor` gates are gone. The vertex budget and its
  own degradation plan remain the hard cap.
- A footways.osm-derived fixture (`fixtures/footway-middle.osm`: the closed
  footway ring, short footway connectors, service ways, the park polygon and a
  named POI) is tested at full and coarse levels: all six ways and the POI
  label stay painted at coarse level with no dropped shapes.
- The live multi-frame regression test now drives the controller all the way
  to the bottom level and asserts the POI label still paints; previously it
  stopped at the first step and missed the label-hiding bottom level.
- The owner's menu reproducer ("all loads nicely until I open a menu - then
  labels disappear along with some ways") has explicit coverage: opening and
  closing the File menu after slow frames reached `coarse` keeps the named POI
  and all six footway-middle ways painted, and the headless screenshot path
  with `file-menu` scripted keeps the same ways and node label in the frame.
  In the live window, opening File and later View kept the map at `LOD full`
  with every label and way visible; the menu overlay has no path into the map
  plan or adaptive state, and the old symptom was the bottom adaptive level
  reached by slow live frames.
- Preferences text and all shipped catalogs describe the geometry-only ladder.

Live verification on the installed binary: at the owner view with the HUD on,
the cold frame shows all labels at `LOD full` (`ui 39.1 ms`, 231k vertices);
after 74 slow interactive frames it read `LOD coarse` (`ui 32.9 ms`, 222k
vertices) with every POI label still visible. Before the fix the same sequence
read `LOD no labels` and every POI label was gone. On `footways.osm` the live
window at its fit view showed all 178 ways at `LOD full`; after 74 slow frames
it read `LOD coarse` with all footways, the closed middle footway ring and the
service ways still drawn. The headless full-level render never showed the bug,
which is why the earlier screenshot-only tests missed it.


## Round 13 (item 151): node marker polish and no high-zoom way simplification

The owner reported two rendering issues on `footways.osm`: at about zoom 19
the circular way was missing its points, and nodes were too large at zoom 20
(8×8 filled squares from treating JOSM's `symbol-size` as a radius). They
asked for the nodes to stop growing at z17, be about 5×5 unfilled there,
show a red fill when selected, a cyan fill for tagged nodes without a POI
icon, and 7×7 for nodes that are members of several ways, while keeping POI
icons at 16×16.

Root causes and changes:

- **High-zoom simplification** was applied through both `screen_way`'s 1 px
  point merge and the 2/4 px adaptive Douglas-Peucker tolerance regardless of
  zoom. At z19 the 20-point circular footway ring in `footways.osm` collapsed
  to about half its points under the coarse tolerance. Both the point merge
  and the tolerance are now zero from z16 up, where node markers are visible;
  the vertex budget remains the hard cap, and far zoom still simplifies for
  safety. A footway-middle regression drives 120 slow frames to the bottom
  adaptive level at z19 and asserts all 42 way points (including all 20 ring
  points) stay painted.
- **Node marker geometry** was drawn at `2 * symbol-size` and always filled
  with the amber fallback, so the JOSM default `symbol-size: 4` node produced
  an 8×8 filled square. From z17 on ordinary markers now use exact logical
  sizes: 5×5 unfilled yellow outline from the style's stroke, 5×5 cyan fill
  when the style has a tag fill and no POI icon, 5×5 red fill when selected
  (the red selected square keeps its size and has a matching outline), and
  7×7 when the node belongs to more than one way via the existing
  `ways_using_node` `ParentIndex` lookup and the new `node:connection`
  pseudo-class. POI icons remain fixed at 16×16 and never get a cyan square;
  a selected POI keeps its icon with a red frame. Sizes are logical points,
  so HiDPI `pixels_per_point` scales them (2× gives 10×10 physical px for a
  5 px marker) while the 9 pt chrome scale remains separate. The outline is
  four inside bars so the outer box is exact and the budget cost stays
  conservative.
- **Coverage and docs**: `fixtures/node-markers.osm` plus script shows all
  states at z19; map tessellation tests check zooms 17/18/19/20, screenshot
  tests check pixel sizes/fills and 2× HiDPI scaling, and a new golden pins
  the frame. README, DESIGN, FEATURES and the committed goldens/map
  screenshot were refreshed. No new UI strings or locale changes were
  needed.
