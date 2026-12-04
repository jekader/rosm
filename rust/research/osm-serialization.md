# OSM serialization — crate research (JOSM → Rust)

Scope: the core I/O surface — OSM XML read/write (`OsmReader`/`OsmWriter`),
OSM PBF read (`OsmPbfReader` + `data/osm/pbf` + `data/protobuf`), and stream
compression (`Compression`). All claims are cited against primary sources:
the JOSM source tree, the OSM wiki specs, docs.rs, crates.io metadata, and the
RFC/spec pages for the compression formats.

## 1. What JOSM does

### 1.1 XML reader — tolerance model

`OsmReader` (`src/org/openstreetmap/josm/io/OsmReader.java`) is a **StAX pull
parser** (cursor-style `XMLStreamReader`), not a DOM or SAX parser. It walks
events manually:

- `doParseDataSet` creates the reader through `XmlUtils.newSafeXMLInputFactory()`
  (`XmlUtils.java:131-138`), which sets `IS_SUPPORTING_EXTERNAL_ENTITIES=false`,
  `IS_VALIDATING=false`, `SUPPORT_DTD=false`. So: **no DTD, no validation, no
  external-entity loading** — the parser is non-validating and safe.
- `parse()`/`parseRoot()`/`parseOsm()` (`OsmReader.java:120-193`) dispatch on
  `parser.getLocalName()` — i.e. it matches the **local (namespace-stripped) name**,
  ignoring any XML namespace prefix.
- **Unknown elements are skipped, never fatal**: `parseUnknown()`/`jumpToEnd()`
  (`OsmReader.java:402-446`) recursively consume an unknown element's subtree and
  continue. `note`/`meta` (Overpass) log at debug; `error` calls `parseError()`;
  everything else logs at info. Unknown child elements inside a node/way/relation
  are also skipped (`parseNodeTags`, `parseWayNodesAndTags`,
  `parseRelationMembersAndTags` default to `parseUnknown()`).
- **Unknown attributes are tolerated**: attributes are read by name via
  `parser.getAttributeValue(null, name)`; there is no whitelist rejection. With
  the `CONVERT_UNKNOWN_TO_TAGS` option (`OsmReader.java:466-471`) any attribute
  whose local name is not in `COMMON_XML_ATTRIBUTES` (`id, timestamp, user, uid,
  visible, version, action, changeset, lat, lon`; `OsmReader.java:68-81`) is
  turned into a tag on the object. `SAVE_ORIGINAL_ID` writes the incoming id into a
  `current_id` tag.
- **Attribute order on input is irrelevant** to JOSM — attributes are always
  fetched by name, never by position (except the unknown-attribute scan above,
  which iterates `getAttributeCount()` but only to key by local name).
- Mandatory-value checks exist per element: `<nd ref>` must be present and non-zero
  (`parseWayNode`, `OsmReader.java:303-317`); a way with no nodes or a node missing
  id/lat/lon is rejected in PBF but XML only checks `ref`.

**Summary of reader tolerance to reproduce:** unknown elements skipped
recursively; unknown attributes ignored (or converted to tags under an option);
namespace-prefix-insensitive matching; no DTD/validation/external entities; error
reporting with line/column (`XmlStreamParsingException`).

### 1.2 XML writer — byte format

`OsmWriter` (`src/org/openstreetmap/josm/io/OsmWriter.java`) **does not use an XML
library at all** — it is a hand-rolled emitter over `PrintWriter`, inheriting only
`XmlWriter.encode()` (`XmlWriter.java`). This is the key fact for choosing a crate:
JOSM already demonstrates that a plain writer + manual escaping is the intended
implementation.

Byte-level format (from `OsmWriter`):

- Header (`header()`, `OsmWriter.java:109-125`):
  `<?xml version='1.0' encoding='UTF-8'?>\n` then
  `<osm version='0.6'` with optional `download='…'`, `upload='…'`, `locked='true'`,
  ending `generator='JOSM'>\n`. **Single quotes throughout**, `version` default
  `"0.6"` (`DEFAULT_API_VERSION`, `OsmWriter.java:41`). `download`/`upload` flags
  are emitted only when the policy differs from `NORMAL`; `locked` only when true.
- Footer: `</osm>` (`OsmWriter.java:130-132`).
- `bounds` (data sources) emitted with `minlat/minlon/maxlat/maxlon/origin`
  (`writeDataSources`, `OsmWriter.java:224-233`), 2-space indent.
- **Element order**: nodes, then ways, then relations (`writeContent`,
  `OsmWriter.java:170-175`). Each collection is **sorted by id** with the special
  comparator `byIdComparator` (`OsmWriter.java:137-145`): negative ids sort in
  *descending* order (`-1 → -∞`), positive in ascending (`+1 → +∞`).
- **Common attribute order on `<node>/<way>/<relation>`** (`addCommon`,
  `OsmWriter.java:348-391`) is fixed and meaningful for byte output:
  `id`, `action` (only if `!osmConform` and delete/modify), `timestamp`,
  `uid`, `user`, `visible`, `version`, `changeset`. `visible` is written only when
  `withVisible` (default true). Note `uid` before `user` for OSM users.
- `<node>`: `addCommon` then `lat`/`lon` (via `LatLon.cDdHighPrecisionFormatter`,
  `writeLatLon` `OsmWriter.java:235-240`), then `<tag>` children; self-closes `/>`
  when `withBody=false` or tagless (see `visit(INode)`, `OsmWriter.java:243-252`).
- `<way>`: `<nd ref='…' />` children (4-space indent), then tags
  (`visit(IWay)`, `OsmWriter.java:255-268`).
- `<relation>`: `<member type='…' ref='…' role='…' />` children, then tags
  (`visit(IRelation)`, `OsmWriter.java:271-287`).
- **Tags are sorted by key** (`byKeyComparator = Entry.comparingByKey()`,
  `OsmWriter.java:320`) and emitted as `<tag k='…' v='…' />` with 4-space indent
  (`addTags`, `OsmWriter.java:322-340`).
- Indentation: 2 spaces for the primitive element, 4 spaces for its children, and a
  `\n` after every element.

**Escaping** (`XmlWriter.encode`, `XmlWriter.java:58-92`): replaces exactly
`<`→`&lt;`, `>`→`&gt;`, `"`→`&quot;`, `'`→`&apos;`, `&`→`&amp;`, **and** `\n`→`&#xA;`,
`\t`→`&#x9;`, `\r`→`&#xD;`. Non-ASCII characters are passed through unchanged as
UTF-8. This exact table must be reproduced for byte-for-byte output (ADR-004).

### 1.3 PBF reader — exact semantics

`OsmPbfReader` (`src/org/openstreetmap/josm/io/OsmPbfReader.java`) uses JOSM's own
hand-written protobuf decoder (`data/protobuf/ProtobufParser.java` — varint,
length-delimited, fixed32/64, zig-zag via `decodeZigZag(long) = (v >>> 1) ^ -(v & 1)`,
`ProtobufParser.java:101-103`). It reproduces the whole PBF spec
(https://wiki.openstreetmap.org/wiki/PBF_Format):

- **File framing**: network-byte-order `uint32` length of each `BlobHeader`, then
  `BlobHeader` (`type`, `indexdata`, `datasize`), then a `Blob` of that size
  (`parseBlobHeader`/`parseBlob`, `OsmPbfReader.java:206-300`). Size limits
  enforced: BlobHeader < 64 KiB, Blob < 32 MiB (same as the wiki's MUST limits).
- **Blob compression**: `raw`(1), `zlib`(3), `bzip2`(5) supported; `lzma`(4),
  `lz4`(6), `zstd`(7) are recognized but `Blob.inputStream()` throws
  "not currently supported" for lzma/zstd/lz4 (`Blob.java:87-102`). zlib via
  `InflaterInputStream`; bzip2 via Apache Commons `BZip2CompressorInputStream`.
- **HeaderBlock**: `bbox`, `required_features`, `optional_features`,
  `writingprogram`, `source`, `osmosis_replication_{timestamp,sequence_number,base_url}`
  (`parseHeaderBlock`, `OsmPbfReader.java:311-355`). `checkRequiredFeatures`
  (`OsmPbfReader.java:363-370`) accepts only `OsmSchema-V0.6`, `DenseNodes`,
  `HistoricalInformation` and throws on any other required feature.
- **PrimitiveBlock**: `stringtable` (field 1), `primitivegroup` (2),
  `granularity=100` (17), `date_granularity=1000` (18), `lat_offset=0` (19),
  `lon_offset=0` (20) (`parseDataBlock`, `OsmPbfReader.java:381-436`).
- **Coordinate decode** (`calculateLatLon`, `OsmPbfReader.java:895-898`):
  `lat = 1e-9 * (lat_offset + granularity * lat)`; same for lon — matching the wiki
  formula exactly.
- **Node/Way/Relation**: parallel `keys`/`vals` string-id arrays resolved against
  the string table; `Info` (version/timestamp/changeset/uid/user_sid/visible);
  Way `refs` **delta-decoded** (cumulative sum after zig-zag); Relation
  `roles_sid`/`memids`(delta)/`types`.
- **DenseNodes** (`parseDenseNodes`, `OsmPbfReader.java:613-691`): `id`/`lat`/`lon`
  are **delta-decoded** (zig-zag then cumulative sum); tags are a single
  `keys_vals` array of string ids with **`0` as the node separator** and empty
  string reserved at string-table index 0; `DenseInfo` delta-decodes
  `timestamp`/`changeset`/`uid`/`user_sid` (version/visible are absolute).
- **Timestamp decode** (`setOsmPrimitiveData`, `OsmPbfReader.java:926-942`):
  `rawTimestampSeconds = timestamp * date_granularity / 1000` (integer-truncated).
- **JOSM-specific behavior on top of the spec**: if `Info` is absent for a
  primitive, `ds.setUploadPolicy(UploadPolicy.DISCOURAGED)`; the block bbox becomes
  a `DataSource` when primitive groups exist; way `lat`/`lon` (LocationsOnWays) are
  parsed but discarded; changesets (field 5) are skipped; strings are
  `String.intern()`ed.

### 1.4 Compression — detection and wrapping

`Compression` (`src/org/openstreetmap/josm/io/Compression.java`) determines the
format by **file extension and MIME type, not by magic bytes**:

- `byExtension(name)` (`Compression.java:55-65`): `.gz`→GZIP, `.bz2`/`.bz`→BZIP2,
  `.zip`→ZIP, `.xz`→XZ, else NONE.
- `forContentType(ct)` (`Compression.java:72-85`): `application/x-gzip`,
  `application/x-bzip2`, `application/x-xz`, `application/zip`.
- Decompression wrappers: `GZIPInputStream` (gzip), `BZip2CompressorInputStream(…, true)`
  and `XZCompressorInputStream…setDecompressConcatenated(true)` — i.e. **bzip2 and
  xz are read with concatenated-stream support** (`Compression.java:117-136`), gzip
  is single-stream `GZIPInputStream`. ZIP is single-entry (`getZipInputStream`).

So the "sniffing" the port needs is a trivial extension→enum map plus a MIME map —
there is no magic-byte sniffing in the Java reference (the task description's
"sniffs the magic bytes" is imprecise; the code sniffs the *extension*).

## 2. Candidate crates and fit

### 2.1 XML

| Crate (version) | Type | Read model | Writer? | Namespace / local name | Attribute order | Verdict |
|---|---|---|---|---|---|---|
| `quick-xml` (0.42.0) | streaming (StAX-like pull) + optional serde | `Reader` emits `Event::{Start,Empty,Text,End,…}`; user asks for next event | `Writer`/`ElementWriter` | `NsReader` resolves namespaces; `BytesStart::local_name()` strips prefix up to the first `:` | preserved (document order via `attributes()`; `push_attribute`/`with_attributes`/`extend_attributes` control output order) | **best fit** |
| `roxmltree` (0.21.2) | read-only DOM tree | `Document::parse` builds whole tree in memory | **none** (read-only) | yes (`ExpandedName`, `Namespace`) | preserved (`Attributes` iterator) | reader-only; whole-file memory = bad for planet files; no writer |
| `xml-rs` | event-based | `EventReader` (pull) | `EventWriter` | weak (manual) | — | legacy/slow; superseded by quick-xml |

Primary sources: quick-xml 0.42.0 crate docs
(https://docs.rs/quick-xml/latest/quick_xml/) describe the StAX pull model and
`Reader`/`Writer`; `BytesStart` docs
(https://docs.rs/quick-xml/latest/quick_xml/events/struct.BytesStart.html) document
`local_name()`, `attributes()`, `push_attribute()`, `with_attributes()`,
`extend_attributes()`. roxmltree 0.21.2
(https://docs.rs/roxmltree/latest/roxmltree/) is explicit: "Represent an XML
document as a read-only tree."

**Fit against JOSM's reader tolerance:**

- Pull/cursor model: quick-xml's `Reader` is the direct analogue of
  `XMLStreamReader` (both StAX); JOSM's `parse()`/`jumpToEnd()` map cleanly onto
  "read next event, skip subtree on unknown start element."
- Namespace-insensitive matching: `BytesStart::local_name()` (or `NsReader` +
  `QName::local_name()`) reproduces `getLocalName()`. `local_name()` "removes all
  content up to and including the first `:`" — matching JOSM.
- Non-validating / no external entities: quick-xml does not resolve external
  entities and does not do DTD-based validation (it recognizes only the five
  predefined entities; no `DOCTYPE` external fetch). This matches JOSM's hardened
  factory. Note: quick-xml does *not* reject a `<!DOCTYPE …>` declaration outright;
  if parity with `SUPPORT_DTD=false` matters for hostile input, the port should
  short-circuit on a `DocType` event. Flagged in §4.
- Encoding: quick-xml is UTF-8 by default; the `encoding` feature infers the
  declaration and supports ASCII-compatible encodings via `encoding_rs` (UTF-16 is
  explicitly *not* supported). OSM XML is UTF-8, so the default is sufficient;
  enable `encoding` only if parity with JOSM's charset auto-detection on non-UTF-8
  inputs is required.

**Fit against JOSM's writer:** the important finding is that **JOSM's writer is
already hand-rolled** (no XML library). quick-xml's `Writer` can emit controlled
attribute order (via `BytesStart`) but: (a) it writes attributes with **double
quotes**, JOSM uses single quotes; (b) its `escape()` does **not** escape `\n`/`\t`
(the docs: "replaces all xml special characters (`<`, `>`, `&`, `'`, `"`) … Also
escapes `\r`") whereas JOSM escapes `\n`→`&#xA;`, `\t`→`&#x9;`, `\r`→`&#xD;`. So
quick-xml's writer cannot produce JOSM's exact bytes without custom escape hooks and
would still fight the quote style. Conclusion: use quick-xml **for reading only**,
and **hand-roll the writer** (a `BufWriter` + a port of `XmlWriter.encode`'s table),
which is what JOSM itself does.

### 2.2 PBF

| Crate (version) | Read | Write | Delta/string-table/dense | Updated | Downloads | License |
|---|---|---|---|---|---|---|
| `osmpbf` (0.3.8, b-r-u) | yes | **no** | yes — `dense::DenseNodeIter`/`DenseNodeInfoIter` "decodes the delta encoded values"; `elements::Node/Way/Relation/Info`; `block::PrimitiveBlock` carries granularity/offsets/date_granularity | 2025-10-24 | 422k (221k recent) | MIT OR Apache-2.0 |
| `osm-pbf` (0.3.3, sameer) | yes | yes | yes (Rust 892 LoC, plus vendored Java/C++) | 2023-05-23 | 10k (241 recent) | MIT OR Apache-2.0 |
| `osmpbfreader` (0.19.1, TeXitoi) | yes | no | yes | 2025-05-26 | 465k | WTFPL |
| `prost` / `prost-build` | generic protobuf | generic | **no** — you write the `.proto` and the delta/string-table/granularity logic yourself | active | — | Apache-2.0 |

Primary sources: osmpbf crate root + module docs
(https://docs.rs/osmpbf/latest/osmpbf/ — "A fast reader for the OpenStreetMap PBF
file format"; modules `blob`, `block`, `dense`, `elements`, `indexed`, `mmap_blob`,
`reader`), `dense` module
(https://docs.rs/osmpbf/latest/osmpbf/dense/ — `DenseNodeIter`/`DenseNodeInfoIter`
"decodes the delta encoded values"), `elements` module
(https://docs.rs/osmpbf/latest/osmpbf/elements/), `block` module
(https://docs.rs/osmpbf/latest/osmpbf/block/). crates.io metadata for osmpbf/osm-pbf/
osmpbfreader (descriptions, owners, dates, licenses, line counts) retrieved from the
crates.io API.

**Fit against JOSM's PBF semantics:**

- `osmpbf` decodes the exact primitives JOSM decodes (delta-decode, string table,
  dense nodes with `0` delimiter, granularity/offset coordinate formula, info
  metadata). It is reader-only, which is sufficient: **JOSM has no PBF writer in the
  core I/O surface** (only `OsmPbfReader`/`OsmPbfFile` exist; `Blob.java` even notes
  "if we ever support saving PBF files, don't use bzip2"). ADR-005 requires
  *format*-compatible output, but PBF is input-only in this wave.
- `osm-pbf` is the only one with a writer, but it is stale (last release 2023),
  tiny (892 LoC, ~10k downloads), and pulls `async-compression`; not needed since we
  don't write PBF. Note it *is* MIT OR Apache-2.0, so licensing is not the blocker
  — staleness and size are.
- `osmpbfreader` works but is WTFPL-licensed (a concern vs. the project's
  GPL-compatible expectations) and less structured than `osmpbf`.
- `prost`/`prost-build` would only regenerate the `OSM-binary/*.proto` message
  structs; it does **not** implement OSM delta-encoding, dense-node column decode,
  the string-table index-0 delimiter, or the granularity/offset/date math — all of
  which JOSM hand-writes today and which `osmpbf` already implements correctly.
  Using `prost` here means reimplementing `osmpbf`'s core for no benefit.

**JOSM-specific behaviors to implement *on top of* `osmpbf`'s decoded elements**
(these are JOSM policy, not PBF decoding): `UploadPolicy.DISCOURAGED` when `Info` is
missing; DataSource from the header bbox; skipping changesets; interning strings;
converting raw timestamp to seconds (`timestamp * date_granularity / 1000`,
integer-truncated). Verify the timestamp unit `osmpbf` returns on `Info::timestamp()`
during porting (§4).

### 2.3 Compression

| Crate (version) | gzip/deflate | bzip2 | xz/lzma | Magic-byte auto-detect |
|---|---|---|---|---|
| `flate2` (1.1.11) | `read::GzDecoder` (single member), `read::MultiGzDecoder`, `DeflateDecoder`, `ZlibDecoder` | — | — | no (explicit decoder types) |
| `bzip2` (0.6.1) | — | `read::BzDecoder`, `read::MultiBzDecoder` (multi-stream), `BzEncoder` | — | no |
| `xz2` (0.1.7) | — | — | `read::XzDecoder`, `XzEncoder` (liblzma) | no |
| `niffler` (3.0.2) | via flate2 | via bzip2 | via liblzma | **yes** (sniffs gzip/bzip2/xz/zstd/lzma/bgz) |

Primary sources: flate2 1.1.11 `GzDecoder` docs
(https://docs.rs/flate2/latest/flate2/read/struct.GzDecoder.html — "A decoder for a
single member of a gzip file"; points to `MultiGzDecoder` for multi-member); bzip2
0.6.1 crate docs
(https://docs.rs/bzip2/latest/bzip2/ — libbz2 bindings, `BzDecoder` vs
`MultiBzDecoder`); xz2 0.1.7 crate docs
(https://docs.rs/xz2/latest/xz2/ — liblzma bindings, `read`/`write`/`bufread`/
`stream`); niffler 3.0.2 crates.io metadata ("Simple and transparent support for
compressed files", feature flags `gz`/`bz2`/`lzma`/`zstd`/`bgz`).

**Fit:** none of `flate2`/`bzip2`/`xz2` auto-detects across formats — each decoder
is explicit, exactly like Java's `GZIPInputStream`/`BZip2CompressorInputStream`/
`XZCompressorInputStream`. JOSM does the dispatch by extension/MIME, so the port
must (trivially) reproduce `byExtension`/`forContentType` and then wrap with the
matching decoder. Concatenated-stream parity: JOSM sets `decompressConcatenated=true`
for bzip2 and xz — map bzip2 to `bzip2::read::MultiBzDecoder`, and confirm xz2's
multi-stream behaviour (xz2 `read::XzDecoder` wraps `stream::Stream::new_stream_decoder`
which handles concatenated streams by default, but verify against a concatenated
`.xz` case during porting). `niffler` would be a *behaviour change* (magic-byte
sniffing instead of extension) and is unnecessary — JOSM never sniffs magic bytes.

## 3. Recommendation

| Concern | Choice | Rationale |
|---|---|---|
| XML **read** | `quick-xml` (0.42) — streaming `Reader`/`NsReader` | StAX pull model = 1:1 with `XMLStreamReader`; `local_name()` = `getLocalName()`; unknown elements/attributes are naturally tolerant; non-validating, no external entities. |
| XML **write** | **hand-rolled** `BufWriter` + a port of `XmlWriter.encode`'s exact table (no crate) | JOSM's writer is already hand-rolled; byte-for-byte (ADR-004) needs JOSM's single-quote style, exact attribute order, and `\n`/`\t`/`\r` escapes that quick-xml's `Writer`/`escape()` do not produce. |
| PBF **read** | `osmpbf` (0.3.8) | Actively maintained, reader-only (sufficient — no PBF writer in scope), decodes delta/string-table/dense-nodes/granularity exactly; recommended by the OSM wiki. |
| PBF **write** | none (out of scope this wave) | JOSM has no PBF writer in the core; if a future wave needs one, re-evaluate `osm-pbf` or write one on `prost`/hand-rolled. |
| Compression **gzip** | `flate2` | `GzDecoder`/`MultiGzDecoder` = `GZIPInputStream`. |
| Compression **bzip2** | `bzip2` | `MultiBzDecoder` = `BZip2CompressorInputStream(…, decompressConcatenated=true)`. |
| Compression **xz** | `xz2` | `XzDecoder` = `XZCompressorInputStream(…, setDecompressConcatenated(true))` (verify multi-stream). |
| Compression **dispatch** | hand-rolled `byExtension`/`forContentType` port | JOSM sniffs extension/MIME, not magic bytes; the map is trivial. |
| ZIP (`.zip`) | out of scope for `.osm.*` | JOSM supports it in `Compression`, but OSM XML/PBF on-disk formats are `.gz`/`.bz2`/`.xz`/`.pbf`; add a zip crate (e.g. `zip`) only if the session/zip import wave needs it. |

This aligns with ADR-006's initial picks (XML `quick-xml`, PBF `prost` → **refined
to `osmpbf`**, compression `xz2`/`flate2`/`bzip2`) and corrects the PBF pick: for
*reading*, `osmpbf` is strictly better than raw `prost` because it already encodes
the OSM-specific decode semantics JOSM hand-writes today.

## 4. Semantic traps

1. **XML attribute order reaches output (byte-for-byte).** XML has no meaningful
   attribute order, but ADR-004 compares bytes. JOSM emits a fixed order
   (`id, action, timestamp, uid, user, visible, version, changeset` for primitives;
   `minlat, minlon, maxlat, maxlon, origin` for bounds; `type, ref, role` for
   members). Any writer that normalizes (e.g. BTreeMap, or quick-xml re-emitting a
   parsed tag) will break byte equality. Keep an explicit ordered emit, as JOSM's
   `addCommon` does.

2. **XML escaping of control characters.** JOSM's `XmlWriter.encode` escapes `\n`,
   `\t`, `\r` to `&#xA;`/`&#x9;`/`&#xD;` (in addition to the five XML specials).
   quick-xml's `escape()` leaves `\n`/`\t` literal. A tag value containing a newline
   will differ unless the port reproduces the exact table. (JOSM `XmlWriter.java:83-92`;
   quick-xml `escape` docs.)

3. **Single vs double quotes.** JOSM writes attributes with single quotes and the
   `<?xml version='1.0' encoding='UTF-8'?>` declaration with single quotes;
   quick-xml's `Writer` emits double quotes. This alone forces the hand-rolled writer.

4. **Element/collection ordering.** JOSM sorts nodes/ways/relations by id with a
   two-branch comparator (negative ids descending, positive ascending — so
   `… -2, -1, 1, 2 …`), and sorts tags by key. A plain numeric sort (or an
   `indexmap` in insertion order) will diverge for files containing negative
   (new-object) ids.

5. **PBF delta encoding + granularity 100.** Coordinates are `1e-9 * (offset +
   granularity * value)` where `value` is the *cumulative sum of zig-zag-decoded
   deltas*; `granularity` defaults to 100, `date_granularity` to 1000, offsets to 0.
   Getting the delta accumulator wrong (e.g. decoding each value standalone, or not
   applying the block offset) silently shifts every coordinate in a block. The
   `osmpbf` crate handles this, but the port must not re-apply the formula on top of
   its already-decoded `lat()`/`lon()` doubles.

6. **String-table index 0 is reserved.** PBF string tables store an empty string at
   index 0 and dense-node `keys_vals` use `0` as the inter-node tag separator. A
   reader that fails to reserve index 0 (or a writer that stores a real string
   there) corrupts dense nodes. The wiki is explicit: "index=0 is used as a
   delimiter when encoding DenseNodes … you cannot safely store a useful string in
   that slot."

7. **PBF `Info`/`DenseInfo` timestamp units.** Spec: `millisec_stamp = timestamp *
   date_granularity`; JOSM stores *seconds* via `timestamp * date_granularity / 1000`
   (integer-truncated). Confirm whether `osmpbf::elements::Info::timestamp()` returns
   the raw `timestamp` (needing the `* date_granularity / 1000` conversion) or a
   pre-scaled value; port JOSM's truncating arithmetic exactly.

8. **PBF unsupported blob compressions.** JOSM errors on `lzma`/`lz4`/`zstd` blobs
   (`Blob.java`). `osmpbf` (via `flate2`) supports raw+zlib; verify its behaviour on
   lzma/lz4/zstd matches JOSM's "not currently supported" error rather than silently
   skipping (JOSM's `parseBlob` throws on unknown field numbers).

9. **PBF required-features gate.** JOSM rejects files with any required feature
   outside `{OsmSchema-V0.6, DenseNodes, HistoricalInformation}`. `osmpbf` may not
   enforce this; the port must add JOSM's `checkRequiredFeatures` equivalent to keep
   the same failure mode.

10. **gzip/bzip2/xz detection is extension- and MIME-based, not magic-byte.** JOSM's
    `Compression` maps `.gz`/`.bz2`/`.bz`/`.xz` (and MIME types) to a decoder; it
    never peeks at magic bytes. If the port instead sniffs magic bytes (e.g. via
    `niffler`), behaviour diverges for mis-named files (e.g. `.osm` that is actually
    gzip — JOSM would treat it as plain XML and fail to parse). Reproduce the
    extension/MIME dispatch, and preserve JOSM's concatenated-stream handling for
    bzip2/xz (`MultiBzDecoder`; xz2 multi-stream — verify).

11. **Non-ASCII / encoding.** OSM XML is UTF-8 (`encoding='UTF-8'`); JOSM writes
    non-ASCII bytes unchanged (its `encode` only touches the special characters) and
    reads via the XML declaration/BOM. quick-xml is UTF-8 by default and passes
    non-ASCII through; only enable its `encoding` feature if JOSM's
    declaration-driven charset detection on non-UTF-8 inputs is in scope. PBF string
    tables are opaque UTF-8 bytes; both JOSM and `osmpbf` expose them as strings.

12. **Namespace-prefix matching.** JOSM matches `getLocalName()` (prefix stripped).
    quick-xml's `BytesStart::name()` returns the *raw* name (prefix included), while
    `local_name()` strips it; use `local_name()` (or `NsReader`) to match. A bare
    `name()` comparison would fail on namespaced input.

13. **DOCTYPE / entity hardening.** JOSM sets `SUPPORT_DTD=false` and disables
    external entities. quick-xml does not load external entities, but it will pass a
    `<!DOCTYPE …>` as a `DocType` event rather than erroring. For security parity,
    treat a `DocType` event as an error (or ignore its content) in the port.
