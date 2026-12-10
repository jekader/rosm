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
After round 2: **74 errors / 1,742 warnings / 2,630 other**
(4,446 findings) against JOSM's **74 / 1,751 / 2,630** (4,455 findings).
27 of the 29 test classes that produce findings match exactly (class,
severity and primitive set); the two remaining classes are explained below.
`Opening hours syntax` now matches JOSM's default (`validator.other=false`)
and produces no rows on either side, so it is intentionally absent from the
table.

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
| Multipolygon | 1/3/44 | 1/3/44 | +0 |
| Overlapping ways | 0/2/0 | 0/2/0 | +0 |
| Power lines | 0/3/0 | 0/3/0 | +0 |
| Public Transport Route | 0/2/0 | 0/2/0 | +0 |
| Relation checker | 0/67/25 | 0/67/25 | +0 |
| Self-intersecting ways | 0/2/0 | 0/2/0 | +0 |
| Sharp angles | 0/9/0 | 0/9/0 | +0 |
| Similarly named ways | 0/17/0 | 0/17/0 | +0 |
| Tag checker | 0/21/1 | 0/21/1 | +0 |
| Tag checker (MapCSS based) | 8/592/10 | 8/582/10 | -10 |
| Turn restrictions | 2/1/1 | 2/1/1 | +0 |
| Unclosed Ways | 0/1/0 | 0/1/0 | +0 |
| Unconnected highways | 0/329/0 | 0/330/0 | +1 |
| Unconnected power ways | 0/12/0 | 0/12/0 | +0 |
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
| `a9de5d5876` | This harness and the round-1 report |
| `d1bbaa61f9` | Complete relation preset catalog and unknown-type finding |
| `4f0fe10d80` | `validator.other=false` default |
| `1efbaeffa0` | Preset-driven `TagChecker` in the GUI |
| `367c8b02a3` | Multipolygon style and incomplete-intersection passes |
| `17771bfd91` | Unconnected-way BBox threshold, tie and connection order |
| this commit | MapCSS spatial selectors and the round-2 report |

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

11. **Relation presets were a minimal subset.** Added the Superroute,
    Bicycle Route, Mountain Biking Route, Fitness Trail, Railway Route, Road
    Route, Piste Route, Building and Lane Connectivity presets from
    `defaultpresets.xml`, the Other "Relation type is unknown" branch and
    JOSM's "point at the relation when the member is absent" primitive rule.
    Member expressions now compare values exactly (`type=superroute` no longer
    satisfies `type=route`).
12. **`validator.other` default.** `ValidationOptions`/`validate_with` mirror
    JOSM's `includeOtherSeverityChecks`: opening-hour prettifying, sharp
    angles, overlapping and unconnected-way Other findings are suppressed by
    default, exactly like JOSM's GUI (`validator.other=false`).
13. **Core `TagChecker` was missing.** Ported the preset-independent key/value
    checks (control characters, lengths, spaces, empty values, unusual
    Unicode, multipolygon area tags and outer-way tag repeats), the
    preset-driven spelling checks with `ignoretags.cfg`/`words.cfg`, the
    deprecated-suggestion filter and the region-specific preset fields
    (using the embedded territories). The MapCSS checker was renamed to
    JOSM's `Tag checker (MapCSS based)` so both classes are distinct.
14. **Multipolygon style and incomplete passes.** Added the inner-equal,
    outer-mismatch and area-style-on-outer checks (the default style's area
    family/value approximates `ElemStyles`) and JOSM's
    `findIntersectingWaysIncomplete` crossing/shared-segment pass.
15. **Unconnected-way threshold and order.** `MyWaySegment.nearbyNodes`
    searches a lat/lon BBox grown by the metre threshold converted with the
    equatorial circumference; a node inside the metric radius but outside that
    degree box is never a candidate. Reproduced that quirk, the later-segment
    tie rule and `isConnectedTo`'s parent-way rotation/append quirk.
16. **MapCSS spatial selectors.** Implemented `∈`/`⊆` (inside/equal),
    `⊇` (contains) and `⧉` (crossing), including multipolygon ring joining,
    inner rings, member exclusion, layer matching and one error per found
    child. Also made the stylesheet scanner regex-aware: regex quantifiers
    such as `{3}` were being mistaken for rule-opening braces, which silently
    dropped every later rule (the six `incline` findings).

## Differences that are explained, not fixed

| Difference | Count | Reason |
| --- | ---: | --- |
| MapCSS parent choice | -19 / +19 | 12 `marker node connected to an underground object`, 6 `information=guidepost node connected to a highway` (Other) and 1 `way with foot=use_sidepath ...` finding choose a different parent way. Both sides report the same nodes; JOSM's `Node.getParentWays()` follows its `Storage`/referrer hash order, which is not the document order ROSM can reproduce. |
| MapCSS area geometry | -10 | 5 `Overlapping buildings`, 3 `Overlapping Identical Landuses`, 1 `Overlapping Identical Natural Areas` and 1 `Building inside building` are absent. JOSM decides these with `java.awt.geom.Area` (`polygonIntersection`/`FIRST_INSIDE_SECOND`), including winding and hole behaviour that differs from ROSM's lon/lat even-odd ring tests on multipolygons with many inner rings. The crossing/subset/contains selectors themselves are implemented; this is a geometry-kernel difference. |
| Unconnected highways | +1 (net) | One node is an exact-distance tie resolved by JOSM's `Storage` iteration order (`n11778647242` picks `w298583449` in JOSM, `w298583501` in ROSM), and one ROSM-only node (`n13008516370`) is connected in JOSM only because its connection walk visits parent ways in that same hash order. Node selection, the 10 m BBox quirk, obstacles and the detour limit now agree. |

Resolved in round 2, no longer differences: `Opening hours syntax` (matches
JOSM's `validator.other=false` default), `Tag checker` (0/21/1 exactly),
`Relation checker` (0/67/25 exactly), `Multipolygon` (1/3/44 exactly) and
`Unconnected power ways` (0/12/0 exactly).

## Verification

- `rosm-core`: 361 tests green (default features). Round-2 tests cover the
  relation-preset extension and unknown type, `validator.other`, the
  multipolygon style/incomplete geometry, the unconnected-way BBox quirk, and
  the pre-existing bbox/duplicate/relation fixes.
- `rosm-gui`: 545 tests green + 1 ignored. Round-2 tests cover the TagChecker
  (spaces/control characters, preset suggestions, region-specific values,
  multipolygon outer tags), the deprecated-suggestion filter, the Java
  UTF-16 unusual-Unicode semantics, the spatial selectors and the
  regex-aware stylesheet scanner.
- `rust/app`: 201 tests green, including the 397/397 recorded-case replay,
  0.0% fallback.
- The comparison numbers above are from the final run of `run.sh`. A run now
  evaluates the spatial selectors, so the ROSM side takes about 3.5 minutes
  instead of a few seconds.
