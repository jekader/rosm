# Validator parity: JOSM vs ROSM on real data

Item 37. This is the reproducible comparison of the ported validator against
Java JOSM on the Liechtenstein extract, the discrepancy analysis and what is
left.

## Method

`rust/validator-parity/run.sh` runs both sides on the same PBF:

- **JOSM side** — `rust/validator-parity/java/ValidatorDump.java` loads
  `dist/josm-custom.jar`, sets a `MemoryPreferences`, `JosmBaseDirectories`
  and `JosmUrls`, the EPSG:3857 projection, expert mode, the internal
  territories (`Territories.initializeInternalData`), the map paint styles
  (`MapPaintStyles.readFromPreferences`) and the tagging presets
  (`TaggingPresets.readFromPreferences`), then runs every enabled test from
  `OsmValidator.getEnabledTests(false)` over `OsmPbfReader.parseDataSet`.
  Loading the presets matters: without them `RelationChecker` has no roles and
  reports ~500 extra "Relation type is unknown" findings, and the preset-driven
  `TagChecker` reports nothing (that is what `ValidatorCLI` does today).
- **ROSM side** — `rosm-gui --validate-dump <out.tsv> <file>` runs the GUI
  validator path once (`rosm_core::validation::validate` + the MapCSS tag
  checker) and writes one row per finding.

Rows are `test <TAB> severity <TAB> comma-separated primitive ids <TAB>
message <TAB> description`, sorted. `compare.py` normalises the severity
spelling and the one historical name difference (`Tag checker` on the ROSM
side is JOSM's `Tag checker (MapCSS based)`), then diffs the
`(test, severity, primitives)` key. Messages are not part of the key: wording
is informative only.

```sh
rust/validator-parity/run.sh [file.osm.pbf]
# default input: /home/jekader/rosm-demo/liechtenstein-latest.osm.pbf
```

Outputs (in `$WORK`, default `/home/jekader/code/parity`):
`java-validator.tsv`, `rosm-validator.tsv`, `diff-only-josm.tsv`,
`diff-only-rosm.tsv`, `diff-severity-diff.tsv`, `compare.txt`.

The PBF used here: 357,487 nodes / 42,305 ways / 1,051 relations, PBF header
bbox 9.471078–9.636217 E, 47.047740–47.271280 N. One JVM at a time, `-Xmx2g`.

## Result

Starting point: ROSM reported **54 errors / 4,641 warnings** (4,695 findings).
After the fixes below: **73 errors / 1,697 warnings / 2,640 other**
(4,410 findings) against JOSM's **74 / 1,751 / 2,630** (4,455 findings).
24 of the 33 test classes match exactly (class, severity and primitive set).

| Test | JOSM error/warning/other | ROSM error/warning/other | diff |
| --- | ---: | ---: | ---: |
| Addresses | 0/50/5 | 0/50/5 | +0 |
| Almost right angle buildings | 0/0/2208 | 0/0/2208 | +0 |
| Crossing boundaries | 0/11/0 | 0/11/0 | +0 |
| Crossing ways | 0/113/0 | 0/113/0 | +0 |
| Direction nodes | 0/0/20 | 0/0/20 | +0 |
| Duplicated nodes | 60/297/0 | 60/297/0 | +0 |
| Duplicated relations | 0/0/3 | 0/0/3 | +0 |
| Duplicated ways | 3/22/0 | 3/22/0 | +0 |
| Highways | 0/56/191 | 0/56/191 | +0 |
| Lane tags | 0/3/0 | 0/3/0 | +0 |
| Missing name:* translation | 0/0/122 | 0/0/122 | +0 |
| Multipolygon | 1/3/44 | 0/1/40 | -7 |
| Opening hours syntax | 0/0/0 | 0/0/50 | +50 |
| Overlapping ways | 0/2/0 | 0/2/0 | +0 |
| Power lines | 0/3/0 | 0/3/0 | +0 |
| Public Transport Route | 0/2/0 | 0/2/0 | +0 |
| Relation checker | 0/67/25 | 0/47/0 | -45 |
| Self-intersecting ways | 0/2/0 | 0/2/0 | +0 |
| Sharp angles | 0/9/0 | 0/9/0 | +0 |
| Similarly named ways | 0/17/0 | 0/17/0 | +0 |
| Tag checker | 0/21/1 | 0/0/0 | -22 |
| Tag checker (MapCSS based) | 8/592/10 | 8/538/0 | -64 |
| Turn restrictions | 2/1/1 | 2/1/1 | +0 |
| Unclosed Ways | 0/1/0 | 0/1/0 | +0 |
| Unconnected highways | 0/329/0 | 0/371/0 | +42 |
| Unconnected power ways | 0/12/0 | 0/13/0 | +1 |
| Unconnected waterways | 0/8/0 | 0/8/0 | +0 |
| Untagged and unconnected nodes | 0/7/0 | 0/7/0 | +0 |
| Untagged, empty and one node ways | 0/70/0 | 0/70/0 | +0 |
| Way connected to Area | 0/53/0 | 0/53/0 | +0 |

## Bugs fixed

Each commit carries a regression test in `rosm-core` or `rosm-gui` unless the
change is the harness itself. On this branch the fixes are:

| Commit | Fix |
| --- | --- |
| `2ebb433f91` | PBF header bbox → data source bounds |
| `587a09983a` | MapCSS non-ASCII comment stripping, data-source area semantics, #23397 parent rule |
| `83b2774c51` | Power lines respect the data source bounds |
| `4c95ff1ab2` | Relation member-expression grammar and preset alignment |
| `3713d98234` | `type=boundary` as multipolygon; incomplete relations skipped; area-style keys |
| `cc7fa30566` | `WayConnectedToArea` multipolygon fallback + bounds |
| `17250d8b2d` | Duplicate-node severity classification |
| `ba32fa534e` | Unconnected-way node selection and geometry |
| `ce5a72fa99` | Named roads/junctions; `OverlappingWays` area predicate |
| `3b70032dd4` | Regression tests for the batch |
| `fb30fee7ec` | `rosm-gui --validate-dump` |
| this commit | This harness and report |

1. **PBF header bbox was dropped.** `pbf::read_header` skipped
   `HeaderBlock.bbox`, so `DataSet.bounds` was always `None` for a PBF. JOSM
   uses the bbox as the data source area, so every area check diverged:
   `Almost right angle buildings` reported 2,208 findings in JOSM and 0 in
   ROSM, `Power lines` reported nodes outside the extract, and MapCSS
   `:in-downloaded-area` rules were dead. Read `left/right/top/bottom` in
   nanodegrees, write the bbox back, and copy the bounds into the MapCSS data
   view. Also fix `:in-downloaded-area` to JOSM semantics: a way needs **all**
   nodes inside, a relation is always inside.
2. **Duplicate-node severity.** `DuplicateNode.buildTestErrors` groups the
   coordinate group by identical tag set and classifies same-tag groups by the
   parent ways (`highway`/`railway`/`waterway`/`boundary`/`power`/`natural`/
   `building`/`landuse` → error, mixed types → warning, others → warning).
   ROSM only emitted "Nodes at same position" warnings, losing 60 errors and
   attaching a merge fix that JOSM does not offer for differing tags.
3. **Relation membership only looked at `type=multipolygon`.** JOSM's
   `Relation.isMultipolygon()` also accepts `type=boundary`. Consequences:
   103 false `Unclosed Ways` errors on boundary ways, 11 missing
   `Crossing boundaries` findings (boundary tags were collected only from
   multipolygon parents), and 70 missing "Unnamed ways" warnings plus a wrong
   `UntaggedWay` skip list. Fixed in `unclosed_ways`, `crossing_ways` and
   `untagged_ways`; the unnamed-road (`NAMED_WAYS`/`noname`/`junction`) branch
   of `UntaggedWay.visit` was ported as well.
4. **Incomplete multipolygon members.** JOSM skips style/geometry checks when a
   member is not in the data set (it only runs the incomplete-intersection
   pass). ROSM reported 41 false "Multipolygon is not closed" errors on the
   large boundary relations. Added `has_incomplete_members` and the same
   branch; also taught the "no area style" heuristic the `piste:type`,
   `highway` and `area` keys, which removed 6 false "No area style" findings.
5. **`WayConnectedToArea` multipolygon fallback.** JOSM also reports a highway
   ending on an untagged way that is a member of a `landuse`/`natural`
   multipolygon; ROSM checked only the way's own tags (10 missing findings).
6. **Public transport routes with missing members.** JOSM skips relations with
   incomplete members; ROSM reported 50 false gap/stop findings on routes whose
   members are outside the extract.
7. **Unconnected ways.** The test had the largest divergence. Ported
   `UnconnectedWays.addNode` (an end node is only tested when it is the end of
   exactly one wanted way and not an interior node of another), measured
   distances as great-circle metres like `MyWaySegment.getDist`, restricted
   the connection walk to the test's candidate ways, counted the final hop in
   the detour limit, kept the closest segment per end node and added JOSM's
   `obstacleBetween` (barrier/waterway/building/embankment between the end node
   and the segment). 2,291 false "Unconnected highways" findings went away.
8. **`OverlappingWays` area predicate.** ROSM treated every `natural=*` and
   `waterway=*` way as an area; JOSM uses `hasAreaTags()`. The two overlapping
   highway/cliff and waterway/tree-row findings came back.
9. **Relation checker member expressions and presets.** `A|B=C` was parsed as
   `(A or B)=C`; JOSM's search compiler reads it as `has A` **or** `B=C`
   (`highway|route=ferry` failed for every highway way, producing 4,385 false
   warnings). The generic Route preset also applied to every `type=route`
   relation; JOSM only has the public-transport route presets, all of which
   require `public_transport:version=2`. Added the Hiking/Walking Route
   presets, the Stop Area station expression, corrected the Enforcement
   `device` types, skipped incomplete relation members that could be
   multipolygons, and used the preset name in the message like JOSM.
10. **MapCSS comment stripping mangled non-ASCII.** `strip_comments` pushed
    UTF-8 bytes as `char`, so `Straße` became `StraÃ\u{9f}e` and every rule
    mentioning it silently died (the `street name contains ß` territory rule).
    Also ported JOSM's #23397 rule: when the right side of a link selector has
    a class condition, the parent is not added to the error's primitives
    (fixes the 28 skiing findings' primitive sets and the associated false
    "extra" warnings).

## Differences that are explained, not fixed

| Difference | Count | Reason |
| --- | ---: | --- |
| Opening hours syntax extra | +50 | JOSM's default `validator.other=false` suppresses Other-severity `TagTest` checks (`OpeningHourTest` "value can be prettified"). ROSM's GUI reports Other-severity findings by design; the parser output itself agrees. This is a default-setting difference, not a finding difference. |
| Core `Tag checker` missing | -22 | JOSM's preset-driven `TagChecker` (tag combinations, whitespace/non-printing checks, multipolygon outer tags) is not ported into `rosm-core`. `rust/app/src/validate/tag_checker.rs` has the CLI port but it operates on the app's own model. Known feature gap. |
| MapCSS tag checker | -77 / +13 | The ROSM MapCSS engine lacks the spatial selectors JOSM uses (`∈`, `⧉`, `⊆`, `⊇`), some selector/pseudo-class combinations (`>[index=-1]`, `:connection`, `:in-downloaded-area` interactions) and a few functions. These are the overlapping-area, "inside", guidepost, waterway-end and incline rules. The 13 extra rows are the same rules matching a different parent way or a different rule of the same class (12 "marker node" findings choose another parent pipeline way; 1 foot-route finding). 2 rows are extra warnings on a primitive JOSM reports once fewer. Known engine gap. |
| Relation checker | -45 | The ROSM preset catalog is deliberately minimal. Missing Superroute, Bicycle Route and Mountain Biking Route presets account for 20 warnings; JOSM's `Relation type is unknown` Other branch (25 relations whose `type` even JOSM does not know) is not ported because ROSM's smaller catalog would over-report it. Known preset gap. |
| Multipolygon | -7 | 6 findings are style-engine checks (outer/inner style mismatch, "Area style on outer way") that need the full mappaint style engine; 1 is JOSM's incomplete-member intersection pass (`findIntersectingWaysIncomplete`). Known feature gap. |
| Unconnected highways | +42 / -7 | Node sets agree except 2 JOSM-only and 44 ROSM-only nodes. Most of the extra rows are the same node reported against a different segment: JOSM picks the last of two equidistant candidates in `Storage` iteration order, ROSM keeps the first in dataset order. The 2 JOSM-only nodes sit on the 10 m threshold/JOSM's parent selection. Residual ordering/threshold difference, not a different check. |
| Unconnected power | +1 | Same ordering edge as above. |

## Verification

- `rosm-core`: full `cargo test` (default features) green after the changes;
  new tests cover the PBF bbox round-trip and read, duplicate-node
  classification, boundary relation membership, unnamed roads, the
  multipolygon relation fallback, linear-way overlapping, incomplete
  multipolygon skipping, the `highway|route=ferry` expression grammar and the
  route preset gating.
- `rosm-gui`: full `cargo test` green; new tests cover the MapCSS non-ASCII
  comment stripping, the `:in-downloaded-area` semantics and the #23397 parent
  rule.
- The comparison numbers above are from the final run of `run.sh`.
