# Validator parity: JOSM vs ROSM on real data

Item 37. This is the reproducible comparison of the ported validator against
Java JOSM on the Liechtenstein extract, the discrepancy analysis and what is
left.

## Method

The comparison scripts lived in the development tree and are not part of this
release repository; the method and results are kept here as the record.
`run.sh` ran both sides on the same PBF:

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
Round 2 reached **74 errors / 1,742 warnings / 2,630 other**
(4,446 findings) against JOSM's **74 / 1,751 / 2,630** (4,455 findings).
Item 69 fixed the MapCSS referrer order and five area-intersection rows, so
the dump is now **74 errors / 1,747 warnings / 2,630 other**
(4,451 findings). 27 of the 29 test classes that produce findings match
exactly (class, severity and primitive set); the two remaining classes are
explained below. `Opening hours syntax` now matches JOSM's default
(`validator.other=false`) and produces no rows on either side, so it is
intentionally absent from the table.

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
| Tag checker (MapCSS based) | 8/592/10 | 8/587/10 | -5 |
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
| `525b6dc029` | MapCSS spatial selectors and the round-2 report |
| `ad2601b30a` | Java HashMap referrer order and hole-aware MapCSS area crossing |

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
17. **Referrer order and hole-aware area crossing.** JOSM appends referrers
    while iterating `AbstractReader`'s `HashMap<Long, ...>` of parsed ways and
    relations, so parent choice follows Java HashMap order, not document
    order; `mapcss/data.rs` now reproduces that order (bucket of
    `HashMap.hash(Long.hashCode(id))`, insertion order within a bucket), which
    fixed all 19 parent pairs. The MapCSS crossing test now compares whole
    areas: containment and crossings include inner rings, and vertex overlap
    is tested against the filled area instead of only the outer ring. That
    recovered five area rows (three `Overlapping Identical Landuses`, one
    `Overlapping buildings` and one more building overlap). Five rows remain,
    itemized in the next section.

## Differences that are explained, not fixed

| Difference | Count | Reason |
| --- | ---: | --- |
| MapCSS area geometry | -5 | Five area rows remain, itemized below. JOSM decides them with `java.awt.geom.Area`: `Area.equals` is `XOR(curves).isEmpty()`, which fails for geometrically equal areas after the intersection re-segments a shared boundary, and the multipolygon `Area` is assembled per outer with that outer's own inner rings while ROSM subtracts every inner ring globally. The crossing/subset/contains selectors themselves are implemented. |
| Unconnected highways | +1 (net) | JOSM's own choice is not stable between JVM runs: two runs picked different nearby ways for the same end node (`n12973492378` → `w437424930` in one run, `w1411822245` in the next; `n11778647242` likewise), because the test follows HashMap/identity order. The net count stayed +1 in every run. Node selection, the 10 m BBox quirk, obstacles and the detour limit agree. |

### The five remaining MapCSS rows

All five are `Tag checker (MapCSS based)` warnings that JOSM reports and ROSM
does not; ROSM has no extra MapCSS row. The metre figures are EastNorth
(EPSG:3857) measurements from a JVM probe that loads the same PBF and calls
JOSM's own `Geometry.getAreaEastNorth`/`polygonIntersectionResult`.

| Row | Rule | Why JOSM reports it and ROSM does not |
| --- | --- | --- |
| `r16170630,r16170631` | Overlapping Identical Natural Areas | Two grassland multipolygons (outer ways 1195535487/1195535488, 8 and 23 inner rings). JOSM's `Area` intersection is a 65.1 × 435.9 m sliver: 4 vertices of r16170631 lie strictly inside r16170630's `Area` and 3 the other way. ROSM's ring tests find no strictly inside vertex and no proper ring crossing. The ring counts agree, but JOSM assigns each inner ring to one outer (`getCombinedPolygons`) and joins ways in a different order than ROSM's global inner subtraction, so near-coincident inner boundaries fall on different sides of the fill test. |
| `r7774045,w514867724` | Building inside building | The way (5 nodes) shares two vertices with the relation's inner ring and is ~0.1 m away at the others, so its bounds slightly exceed the inner ring's bounds. JOSM's `isPolygonInsideMultiPolygon` accepts it as inside the outer ring and only excludes it from an inner when `inner.bounds.contains(way.bounds)` (fails here) plus two `Area` intersections. JOSM reports the way although only 3.188 m² of its 927.872 m² intersects the filled relation `Area`. ROSM subtracts every hole with an exact vertex test, so it reports nothing. |
| `w1057687804,w284115708` | Overlapping buildings | `building:part` 1057687804 is geometrically inside building 284115708. The `Area` intersection is the part (407.999 m² vs the part's 407.998 m²), but it has 9 segments against the part's 7, so `Area.equals` (XOR of the curve sets) is false and JOSM returns CROSSING. ROSM's containment says inside. |
| `w1057972963,w1057972965` | Overlapping buildings | Same: part 1057972965 inside building 1057972963. Both the intersection and the part measure 296.188 m², but 12 vs 11 path segments make `Area.equals` false. |
| `w297699594,w434334532` | Overlapping buildings | Same: part 434334532 inside building 297699594. Both measure 612.062 m², but 10 vs 8 path segments make `Area.equals` false. |

Resolved in round 2, no longer differences: `Opening hours syntax` (matches
JOSM's `validator.other=false` default), `Tag checker` (0/21/1 exactly),
`Relation checker` (0/67/25 exactly), `Multipolygon` (1/3/44 exactly) and
`Unconnected power ways` (0/12/0 exactly). Resolved in item 69: all 19
MapCSS parent-choice pairs (12 `marker node connected to an underground
object`, 6 `information=guidepost node connected to a highway`, 1
`way with foot=use_sidepath ...`) and five of the ten area rows.

## Verification

- `rosm-core`: 414 tests green (default features; 386 library, 7
  `api_editor`, 20 `api_mock`, 1 `workflow_cases`), 437 with
  `--features wasm`.
- `rosm-gui`: 742 tests green + 1 ignored (the network tile fetch). The four
  item-69 tests cover the Java HashMap referrer order and the hole-aware
  crossing (shared outer with different inners, a primitive inside a hole, a
  primitive straddling a hole boundary).
- `rust/app`: 201 tests green, including the 397/397 recorded-case replay,
  0.0% fallback.
- The comparison numbers above are from the final run of `run.sh` on the
  Liechtenstein extract (one JVM at a time, `-Xmx2g`, about 3.5 minutes on the
  ROSM side). The JOSM dump itself varies between runs only in the
  `Unconnected highways` parent-way choice; the MapCSS rows are stable.
- The ROSM dump is re-baselined from 4,446 findings (md5
  `949798f8084634037dafbad0990eef66`) to 4,451 findings (md5
  `40d42cacdb1ee7897806ab6d221b15a8`): the 19 parent pairs now match and five
  area rows were added, with the five remaining rows itemized above.
