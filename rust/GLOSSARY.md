# GLOSSARY — JOSM domain terms → Rust names

Each original domain term, its meaning, and its Rust name. Every unit names the same thing the same way. Grows as units bring new terms.

## Coordinates & projections
| JOSM term | Meaning | Rust |
|---|---|---|
| `LatLon` | Geographic lat/lon in degrees (WGS84 by default) | `LatLon` |
| `ILatLon` | Interface for LatLon-like | trait `LatLonLike` |
| `EastNorth` | Projected east/north in meters | `EastNorth` |
| `Projection` / `CustomProjection` | CRS: latlon↔eastnorth conversion | `Projection`, `CustomProjection` |
| `ProjectionRegistry` / `Projections` | Named/code registry of projections | `ProjectionRegistry` |
| `ProjectionBounds` / `Bounds` | Bounding box in projected/geographic coords | `ProjectionBounds`, `Bounds` |
| `CoordinateSystem` | proj4-style parameter set (`+proj=...`) | `CoordSystem` |
| `Datum` / `Ellipsoid` | Geodetic datum + ellipsoid | `Datum`, `Ellipsoid` |
| `Proj` subclasses | proj4 algorithms (merc, utm, etc.) | `Proj*` modules |

## OSM data model
| JOSM term | Meaning | Rust |
|---|---|---|
| `DataSet` | In-memory dataset: nodes/ways/relations + primitives map | `DataSet` |
| `OsmPrimitive` | Base of Node/Way/Relation | `OsmPrimitive` |
| `Node` | Point primitive | `Node` |
| `Way` | Ordered node list | `Way` |
| `Relation` / `RelationMember` | Multi-member relation | `Relation`, `RelationMember` |
| `Tagged` / `TagMap` / `Tag` | key=value tags | `Tagged`, `TagMap`, `Tag` |
| `User` / `Changeset` | Metadata: who/when/which changeset | `User`, `Changeset` |
| `PrimitiveId` | Unique id across types | `PrimitiveId` |
| `DataSetListener` / events | change notifications | trait + event enum |
| `UndoRedoHandler` / `Command` | Undoable edit command pattern | `Command` + `UndoRedoHandler` |
| `SearchCompiler` | Search query language (MapCSS-like) | `SearchCompiler` |

## Serialization / I/O
| JOSM term | Meaning | Rust |
|---|---|---|
| `OsmReader` / `OsmWriter` | OSM XML read/write | `OsmReader`, `OsmWriter` |
| `OsmServerReader` | Read from OSM API over HTTP | `OsmServerReader` |
| `PbfReader` / protobuf | OSM PBF binary format | `PbfReader` |
| `Compression` | gzip/bzip2/xz stream detection | `Compression` |
| `GeoJSONWriter` / `MapRoulette` | GeoJSON output | `GeoJSONWriter` |
| `FileImporter` / `FileExporter` | Format dispatch by extension | `FileImporter`, `FileExporter` |
| `IllegalDataException` | Malformed data error | `IllegalDataError` |

## Validation
| JOSM term | Meaning | Rust |
|---|---|---|
| `Validator` / `Test` | One validation test pass | `ValidatorTest` |
| `MapCSSTagChecker` | Tag rules from MapCSS | `MapCSSTagChecker` |
| `MapCSS` | Rule/style language for validator + mappaint | `MapCSS` (parser) |
| `OsmValidator` | Orchestrates all tests | `OsmValidator` |
| `TestError` | One validation error with severity + location | `TestError` |

## Tagging
| JOSM term | Meaning | Rust |
|---|---|---|
| `Preset` / `TaggingPreset` | Tag presets (XML data) | `TaggingPreset` |
| `AutoCompletion` / `TaggingPresetSearch` | Tag key/value completion | `AutoCompletion` |

## Tools / infrastructure
| JOSM term | Meaning | Rust |
|---|---|---|
| `I18n` / `tr` / `trn` / `trc` | Translation lookup | `i18n` module |
| `Preferences` / `Config` | Settings store (typed keys) | `Preferences`, `Config` |
| `DateUtils` | Date parse/format (`yyyy-MM-dd...`) | `date` module |
| `Utils` | Misc string/number/collection helpers | `utils` module |
| `Logging` | Log levels + console output | `logging` module |
| `Territories` | boundary data (left/right-hand traffic) | `Territories` |
| `OptionParser` | CLI flag parser used by CLI modules | `OptionParser` (clap wrapper) |
| `LatLonParser` | DMS/degree coordinate string parsing | `latlon_parser` |

## Trap notes (recorded)
- Java integer division truncates toward zero; `%` has sign of dividend. Rust `i64` matches `%` for i64 but division of `MIN/-1` overflows in Rust (Java yields MIN). Handle explicitly.
- Java `String.length()`/`substring` are UTF-16 code units; Rust `&str` is UTF-8 bytes. Coordinate/offset-sensitive code must be checked against the recorded cases.
- Java regex (`Pattern`) vs Rust `regex`: `\w`, `\b`, `\d`, case-insensitive treat non-ASCII differently. Use `fancy-regex` for lookaround/backreferences; set ASCII classes where the original is ASCII-only.
- `Double.toString` vs Rust `f64` `Display`: Java prints the shortest round-trippable decimal; Rust's `Display` prints a shortest round-trippable decimal too but with different edge formatting (e.g. exponent form). Projection output must match Java's `Double.toString` — use a Java-compatible float formatter (e.g. `ryu`) and verify against cases.
- Map/Set iteration order: JOSM uses `HashMap` in places; where order reaches output, use `indexmap` or sort to match recorded order.
