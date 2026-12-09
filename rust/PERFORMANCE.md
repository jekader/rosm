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

Harness run with `--repeat 1 --frames 3 --size 960x600` (a longer
`--repeat 3 --frames 10` run gave 361 ms and 711 ms per frame for the two
views, so the box's sustained-load variance is large; the phase split below
is from the instrumented run):

| Phase | Time |
| --- | --- |
| parse (PBF) | 0.92 s |
| app-init | 0.4–15 ms |
| render-country (z 9.52) | **300 ms/frame** (ui 179, tessellate 39, gpu 82) |
| render-close (z 13.52) | **328 ms/frame** (ui 214, tessellate 41, gpu 73) |
| peak RSS | 550 MiB |

Map paint per pass (one of the two `ui` passes):

| Work | country | close |
| --- | --- | --- |
| relation area fill (scanline mesh) | 24.2 ms | 11.4 ms |
| relation outlines | 8.0 ms | 7.0 ms |
| closed-way fills (1,720 / 4,548 fills) | 9.2 ms | 43–51 ms |
| way polylines (32,487 / 75,549 points) | 5.9 ms | 10 ms |
| way projection + style lookup | 3.1 ms | 2.5 ms |
| node pass | 0.2 ms | 3–4 ms |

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
   for every scanline. A country-sized multipolygon ring is ~24 ms per pass
   and closed building ways add 9–51 ms per pass.
5. **PBF inflate.** The dependency-free DEFLATE reader is bit-at-a-time; a
   0.92 s parse for 3.4 MiB is roughly 3.7 MiB/s of compressed input.

## After the stage

See the "After" section at the end of this file (added with the fix commits).
