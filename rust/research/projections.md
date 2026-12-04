# Research — reproducing JOSM's map-projection math in Rust

Scope: decide, from primary sources, which Rust approach reproduces JOSM's CRS
conversion to the ADR-004 bar (byte-for-byte on deterministic CLI output,
`1e-9` float tolerance for projection math). Primary sources are the JOSM Java
source in this repo, the crate docs/repos, the PROJ/PROJ.4 docs, and the OSM
wiki.

Relevant ADR: ADR-004 ("Byte-for-byte … Normalize only genuine noise … `1e-9`
float tolerance for projection math, never widened to hide a bug") and ADR-006
("projections `proj4rs` (with JOSM's own proj4 port as the ground truth)").

---

## 1. What JOSM does

JOSM does **not** call libproj. It ships its own proj.4-style implementation in
Java, which it states in the source:

- `CustomProjection.java` javadoc: *"Custom projection. … Inspired by PROJ.4 and
  Proj4J."* and `Projections.java`: *"Registry for custom projection — should be
  compatible to PROJ.4"*.
- `ProjectionCLI.getHelp()`: *"The format for input and output coordinate
  reference system is similar to that of the PROJ.4 software."*
- `TransverseMercator.java` javadoc: *"formulas used below are not those of
  Snyder, but rather those from the `proj4` package of the USGS survey, which
  have been reproduced verbatim"*, with references to `PJ_tmerc.c`,
  `pj_mlfn.c`, `pj_fwd.c`, `pj_inv.c`.

(The OSM wiki confirms JOSM is a Java editor and links its SVN source; it has no
separate page contradicting the above, so the source is the authoritative
primary reference.)

### 1.1 The conversion pipeline (`AbstractProjection.java`)

The whole CRS is assembled from three parts: an `Ellipsoid`, a `Datum`
(shift to/from WGS84), and a `Proj` (the pure map projection). The numeric
pipeline is exact and order-sensitive:

```
latlon2eastNorth:
  ll = datum.fromWGS84(input)                                   // datum shift first
  en = proj.project(toRadians(lat), toRadians(normalizeLon(lon - lon0 - pm)))
  east = (a * k0 * en[0] + x0) / toMeter                        // scale by a, k0, false easting
  north = (a * k0 * en[1] + y0) / toMeter

eastNorth2latlon:
  [e,n] = proj.invproject((east*toMeter - x0)/a/k0, (north*toMeter - y0)/a/k0)
  lon = toDegrees(inv[1]) + lon0 + pm
  return datum.toWGS84(latlon)
```

Key facts (`AbstractProjection.java:118-148`):
- `proj.project`/`invproject` take **radians** and return **meters ÷ a**
  (see `Proj.java` javadoc: *"East/north values are not in meters, but in meters
  divided by the semi major axis"*). The `a * k0 * en + x0` re-scaling happens
  outside the projection.
- Longitude is shifted by `- lon0 - pm` **before** projection and added back
  **after** inverse projection.
- The datum is applied around the *whole* projection: `fromWGS84` on the way in,
  `toWGS84` on the way out.

### 1.2 The `Proj` algorithms (`proj/*.java`)

Registered in `Projections.java:102-115`:

| proj.4 id | class | notes |
|---|---|---|
| `aea` | AlbersEqualArea | |
| `aeqd` | AzimuthalEquidistant | |
| `cass` | CassiniSoldner | |
| `eqc` | EquidistantCylindrical | |
| `laea` | LambertAzimuthalEqualArea | |
| `lcc` | LambertConformalConic | 1SP/2SP (EPSG 9801/9802) |
| `lonlat` | LonLat | pseudo-projection (geographic) |
| `merc` | Mercator | 1SP/2SP |
| `omerc` | ObliqueMercator | |
| `somerc` | SwissObliqueMercator | CH1903/LV03 rigorous formulas |
| `sinu` | Sinusoidal | |
| `stere` | PolarStereographic | |
| `sterea` | DoubleStereographic | |
| `tmerc` | TransverseMercator | series approximation |

Plus the `+proj=utm` shortcut (`CustomProjection.parseProjection` rewrites it to
`tmerc` with `lon0 = 6*zone-183`, `k0=0.9996`, `x0=500000`, `y0=10000000` if
`+south`). `longlat`/`latlon`/`latlong` are aliased to `lonlat`
(`CustomProjection.parseParameterList`).

Shared helpers in `AbstractProj.java` (all must be reproduced *exactly*):
`mlfn` (uses `en0..en4` built from constants `C00=1, C02=0.25,
C04=4.6875e-2, C06=1.953125e-2, C08=1.068115234375e-2, C22=0.75,
C44=4.6875e-1, C46=1.30208333333333e-2, C48=7.12076822916667e-3,
C66=3.64583333333333e-1, C68=5.69661458333333e-3, C88=3.076171875e-1`),
`invMlfn` (Newton iteration, tol `MLFN_TOL=1e-11`, max 15 iter), `msfn`,
`tsfn`, `cphi2` (tol `1e-10`, 15 iter), `aasin`.

`TransverseMercator.java` uses its own coefficient set `FC1..FC8 = 1, 1/2, 1/6,
1/12, 1/20, 1/30, 1/42, 1/56` in the Evenden/USGS series (NOT the Engsager
`etmerc` exact algorithm). This is a **semantic difference from modern PROJ**
which defaults `tmerc` to the exact `etmerc` for `+proj=tmerc` in many builds
— so a crate must expose the *series* tmerc, not `etmerc`.

`LonLat.java` is a trap (see §4): it returns `toDegrees(lon)/a`,
`toDegrees(lat)/a`, so the generic `a * en` multiply in `AbstractProjection`
cancels. That double round-trip (`deg → deg/a → a*(deg/a)`) is **not**
bit-identical to `deg`; byte-for-byte reproduction requires the same trick.

### 1.3 Ellipsoids, datums, grids (`datum/*.java`, `Projections.java`)

Ellipsoids (27, `Projections.java:117-143`, constants in `Ellipsoid.java`):
`airy`, `mod_airy`, `aust_SA`, `bessel`, `bess_nam`, `clrk66`, `clrk80`,
`clrk80ign`, `evrst30`, `evrst48`, `evrst56`, `evrst69`, `evrstSS`, `fschr60`,
`fschr60m`, `fschr68`, `intl` (Hayford), `helmert`, `hough`, `krass`, `sphere`,
`walbeck`, `GRS67`, `GRS80`, `WGS66`, `WGS72`, `WGS84`. Each stores `a, b, e,
e2, eb2` computed as `e2=(a²-b²)/a²`, `e=√e2`, `eb2=e2/(1-e2)` (so `b`/`f` are
derived via `b=a(1-f)` for the `createArf` ellipsoids — the stored `b` is the
rounded product, not the exact re-derived value).

Hardcoded named datums (9, `Projections.java:145-167`): `WGS84` (NullDatum),
`NAD83` (GRS80 NullDatum), `carthage` (3-param), `GGRS87` (3-param),
`hermannskogel` (7-param), `ire65` (7-param), `nzgd49` (7-param), `OSGB36`
(7-param), `potsdam` (7-param). The 7-parameter transform
(`SevenParameterDatum.toWGS84`) is the **Position Vector / Bursa-Wolf** form
(EPSG 9606), rotation in arc-seconds converted to radians (`rx/3600`), scale in
ppm (`s/1e6`). This matches PROJ's `convention=position_vector`
([proj.org Helmert doc](https://proj.org/en/stable/operations/transformations/helmert.html),
which says position_vector = EPSG 9606, coordinate_frame = 9607, and that they
differ by sign of the rotations).

Datum precedence in `CustomProjection.parseDatum` (§4): `+datum` (named) vs
`+towgs84` interact with a non-obvious priority rule. `+towgs84` of 3 or 7
non-zero values wins over `+datum`; an all-zero `+towgs84` (or absent) lets the
named `+datum` win; `+nadgrids` overrides everything (returns `NTV2Datum` /
`NullDatum` for `@null`/`null`).

Nadgrids: `+nadgrids=<file>.gsb` is resolved through `NTV2Datum` →
`NTV2GridShiftFileWrapper` → a source (`NTV2Proj4DirGridShiftFileSource`, which
scans `/usr/local/share/proj`, `/usr/share/proj`, and `$PROJ_LIB`). The grids
actually referenced by `resources/data/projection/custom-epsg` are:
`A66_National_13_09_01.gsb`, `BETA2007.gsb`, `CHENYX06_etrs.gsb`,
`D73_ETRS89_geo.gsb`, `DLX_ETRS89_geo.gsb`, `ntf_r93.gsb`, `OSTN02_NTv2.gsb`
(plus `@null`/`null`). NTv2 loading is a bespoke big/little-endian reader with
**float32** node storage, bilinear interpolation, sub-grid tree, and a fixed
4-iteration reverse shift (`NTV2GridShiftFile`, `NTV2SubGrid`).

EPSG codes: `resources/data/projection/custom-epsg` (12277 lines) is parsed by
`Projections.loadProjectionDefinitions` into `<EPSG:code> +proj=... +bounds=...`
entries; `+init=epsg:NNNN` is resolved against that file (not against a live
PROJ database). Roughly: 2662 `tmerc`, 1084 `utm`, 1462 `lcc`, 526+176
`longlat`/`lonlat`, 45 `aea`, 40 `stere`, 32 `cass`, 29 `omerc`, 20 `eqc`, 18
`laea`, 15 `sterea`, 14 `merc`, 5 `somerc`, 4 `aeqd`, 3 `sinu`; 3596 definitions
carry `+towgs84`.

### 1.4 CLI output format (`ProjectionCLI.java`)

`processInput` emits exactly `Double.toString(cOut1) + " " +
Double.toString(cOut2)` per line (line 157). So **the emitted decimal is Java's
`Double.toString`**, not any generic decimal. The reference example in the help
text (`-1.3208998232319113E7 4486401.160664663`) is in Java's scientific form.

---

## 2. Candidate crates and their fit

### 2.1 `proj4rs` (pure Rust PROJ.4 port)

Primary sources:
- https://docs.rs/proj4rs/latest/proj4rs/ (crate front page)
- https://docs.rs/proj4rs/latest/proj4rs/projections/ (projection list)

What it is: *"a pure Rust implementation of the PROJ.4 project … Projections are
a transcript in Rust of the PROJ projections implementation. The
required/expected accuracy with PROJ 9.8 results is up to 1e-6 m (but in
practice it is almost at double precision accuracy)."* It *"uses the same WGS84
pivot datum as implemented in PROJ 4.x/5.x"* and is *"limited to CRS to CRS 2D
transformations"*.

Projection coverage vs JOSM (from the `projections` module list): `aea`,
`aeqd`, `cass`, `eqc`, `laea`, `lcc`, `merc`, `omerc`, `sinu`, `somerc`,
`stere`, `sterea`, `tmerc` (+ `etmerc`, `cea`, `eqdc`, `geos`, `gnom`,
`krovak`, `labrd`, `mill`, `moll`, `nzmg`, `ortho`, `poly`, `robin`, `tpers`,
`col_urban`, `eqearth`, `estmerc`, `geocent`, `latlong`). **Every JOSM `Proj`
has a same-name proj4rs counterpart.** This is the only pure-Rust crate that
covers JOSM's full projection set.

Grid shift: *"Nadgrid support is still experimental. Currently, only Ntv2 multi
grids and GeoTIFF grids are supported for native build and WASM."* So it reads
`.gsb` (NTv2) files — but "experimental", and it uses its own grid loader (not
byte-identical to JOSM's bespoke float32/interpolation/4-iteration reverse).

`Proj::from_proj_string` accepts `+proj=... +ellps=... +towgs84=... +datum=...
+units=... +nadgrids=...` style strings and `+proj=utm`; `from_user_string`
accepts `"WGS84"`. There is a `crs-definitions` optional feature for EPSG codes
(separate crate, not the JOSM `custom-epsg` file).

Fit: **functionally closest, but not byte-for-byte.** The front page itself sets
the bar at "up to 1e-6 m" vs PROJ 9.8 (JOSM's bar is `1e-9` + byte-for-byte
strings). Three specific mismatches are disqualifying for the *equivalence*
goal, even though the crate is a fine *reference*:
1. JOSM's `tmerc` is the USGS/Evenden **series**, proj4rs `tmerc` is a "transcript
   in Rust of the PROJ projections implementation" (PROJ's `tmerc.cpp`), and the
   coefficient set/operation order is not guaranteed identical.
2. JOSM's `LonLat` returns `deg/a` (the `a`-cancellation trick); proj4rs `latlong`
   is a stub returning degrees directly — the intermediate rounding differs.
3. JOSM's hardcoded 9 datums and their exact parameter values, its
   `+towgs84`-vs-`+datum` precedence, and its NTv2 loader are all JOSM-specific.

Use as: cross-check oracle in tests (assert our port ≈ proj4rs within ~1e-6 m),
and as the source of the `+proj` parameter grammar reference. Not as the
implementation.

### 2.2 `geodesy` (Rust Geodesy)

Primary source: https://docs.rs/geodesy/latest/geodesy/ (crate front page).

What it is: *"a platform for experiments with geodetic transformations … RG
vaguely resembles the PROJ transformation system … the number of projections
supported is a far cry from PROJ's enormous gamut. It does, however, support a
suite of the most important ones: Transverse Mercator, Universal Transverse
Mercator (UTM), Web Mercator, Mercator, Oblique Mercator, Lambert Conformal
Conic, Lambert Azimuthal Equal Area."* It has a `grd` module (grids) and is
"on par with the datum shift/reference frame transformation capability of
PROJ" for datum shifts.

Fit: **out.** It covers only `tmerc`/`utm`, `merc`, `omerc`, `lcc`, `laea` —
missing 9 of JOSM's 14 projections (`aea`, `aeqd`, `cass`, `eqc`, `lonlat`,
`somerc`, `sinu`, `stere`, `sterea`). Even for the
ones it has, the author is explicit that it is an experimentation platform and
*"viewing RG as another PROJ … will lead to bad disappointment."* Not a match.

### 2.3 `proj` (libproj binding)

Primary source: https://docs.rs/proj/latest/proj/ (crate front page).

What it is: *"Coordinate transformation via bindings to the PROJ v9.9.x API …
This crate depends on libproj v9.9.x, accessed via the proj-sys crate."* It
gives full PROJ: every projection, `+nadgrids` (with `ProjBuilder::set_search_paths`,
`enable_network`, grid cache), `+towgs84`, EPSG via the PROJ database,
`+proj=pipeline`. It is **not pure Rust** — it links (or builds) libproj
(`bundled_proj` needs CMake, SQLite, libtiff), and `Proj` is `!Send`/`!Sync`
(each thread needs its own instance).

Fit: **functionally a superset, but wrong in exactly the ways that matter for a
byte-for-byte port:**
1. It *is* libproj. JOSM deliberately does **not** use libproj; it reproduces
   PROJ.4-era algorithms with its own constants and operation order. PROJ ≥9
   uses `+proj=tmerc` = exact `etmerc` by default, different series, a different
   `+datum` table, different towgs84 datum-selection logic, and a different NTv2
   reverse iteration. Byte-for-byte equality with JOSM is therefore not
   achievable; even `1e-9` is not guaranteed (PROJ's own stated accuracies are
   ~1e-9 rad for tmerc series vs exact, and grid interpolation is PROJ's, not
   JOSM's float32 version).
2. It drags a C++/C build and SQLite/libtiff into an otherwise pure-Rust
   single-binary target (ADR-006/007 prefer pure Rust; ADR-005 drops Java/C
   coupling).
3. EPSG resolution uses PROJ's database, not JOSM's `custom-epsg` text file, so
   `+init=epsg:NNNN` resolves differently (codes/bounds/`+towgs84` values
   differ from JOSM's vendored file).

Fit: only as an *offline* validation oracle (compare our output against
`cs2cs`/libproj for spot-checks), never as the shipping implementation.

### 2.4 Hand-port JOSM's own Java algorithms directly

Primary sources: the Java files themselves (listed in §1), which are GPL and are
being ported under this repo's GPL.

Fit: **the only approach that reaches byte-for-byte / `1e-9`.** The Java is
small and self-contained (~20 files, ~3500 lines including the NTV2 reader), has
no external dependencies, and already carries explicit numeric constants and
iteration tolerances. Because ADR-004's bar is byte-for-byte on CLI strings and
`1e-9` on math, the port must reproduce JOSM's *exact* operation order and
constants — which no crate can do, since every crate targets PROJ, not JOSM.

The hand-port must be a faithful transcription, not a "re-implementation with
the same formulas": the float traps in §4 (the `a`-cancellation in `LonLat`,
the `en0..en4`/`FC1..FC8` series, `towgs84`-vs-`datum` precedence, NTv2
float32 + 4-iteration reverse) are all observable in the last bits.

---

## 3. Recommendation

1. **Port JOSM's own algorithms, one file at a time**, mirroring the Java
   exactly (same constants, same iteration counts/tolerances, same
   multiply/divide order). This is the ground truth per ADR-006's note.
   - `Ellipsoid`, `AbstractProj` (mlfn/invMlfn/msfn/tsfn/cphi2), the 14 `Proj`
     classes, the datum classes, the NTV2 reader, `CustomProjection`,
     `Projections`, `AbstractProjection`, and a `Double.toString`-compatible
     formatter (§4.5).
2. **Use `proj4rs` as a secondary test oracle**, not as the implementation:
   for a sample of `EPSG:` codes and `+proj=` strings, assert
   `|ours − proj4rs| < 1e-6 m` and assert `|ours − libproj (cs2cs)| < 1e-6 m`
   to catch gross formula errors, while the *recorded-case* gate
   (`app replay`, byte-for-byte vs the Java jar) is the real bar.
3. **Do not** adopt `geodesy` (insufficient projection coverage) or the `proj`
   libproj binding (C++ dependency + PROJ semantics ≠ JOSM semantics) for the
   shipping path.
4. **Float formatting: hand-roll ~40 lines** on top of `ryu`'s shortest
   round-trip digits (or Rust's `LowerExp`), because neither Rust `Display` nor
   `ryu::Buffer::format` matches Java `Double.toString` (§4.5). Add recorded
   cases for `-1.3208998232319113E7`, `1.0E7`, `0.0`, `-0.0`, subnormals, etc.

---

## 4. Semantic traps (each will silently break byte-for-byte)

### 4.1 `+nadgrids` and NTv2 `.gsb`
- JOSM reads NTv2 files with a bespoke reader: detects big/little endian from
  `NUM_OREC` then the overview-record count; stores node shifts as **f32**
  (`NTV2SubGrid.latShift`/`lonShift` are `float[]`); bilinear interpolation in
  f64 after casting f32→f64; reverse shift is a fixed **4-iteration** forward
  estimate (`NTV2GridShiftFile.gridShiftReverse`), not an exact inverse. PROJ
  and proj4rs use their own (differently-rounded) NTv2 paths, so grid-shifted
  datums will differ in the last few ULP.
- Grid files are **not** bundled; they are loaded on demand from the proj4 dirs
  / `$PROJ_LIB` (`NTV2Proj4DirGridShiftFileSource`). The port must reproduce
  that lookup, and the `+nadgrids=@null`/`null` → `NullDatum` special case.

### 4.2 Datum / ellipsoid parameter differences
- Ellipsoid `b` is stored as the *rounded* `a*(1-f)` product (`Ellipsoid.createAf`),
  and `e2`,`e`,`eb2` are derived from the stored `a,b` — not re-derived from `f`.
  A crate that stores `(a, rf)` and derives `e2 = f(2-f)` at use time gets a
  different `eb2` in the last bit.
- JOSM's 9 named datums carry hardcoded 3/7-parameter values that **differ from
  PROJ's** table for the same names (e.g. compare JOSM's `OSGB36` =
  `446.448,-125.157,542.060,0.1502,0.2470,0.8421,-20.4894` with PROJ's
  EPSG:1314 variants). Only JOSM's table is authoritative here.
- `+towgs84` vs `+datum` precedence (`CustomProjection.parseDatum`): a non-zero
  `+towgs84` (3 or 7 values) **overrides** the named `+datum`; a zero
  `+towgs84` yields to `+datum`; `+towgs84` with all-zero values and a non-WGS84
  ellipsoid yields `CentricDatum` (geocentric, no shift) — and `WGS84Datum`
  (no-op) when the ellipsoid is WGS84. Reproducing this exact selection is
  required, because it changes which formula runs and thus the exact bits.

### 4.3 Spherical vs ellipsoidal formulas
- `Mercator.project` branches on `spherical` (`a==b`): spherical uses
  `log(tan(π/4+φ/2))`, ellipsoidal uses `-log(tsfn(φ, sinφ))`. Same for the
  inverse and for `lat_ts` handling (`scaleFactor *= cos(lat_ts)` vs
  `msfn(...)`). `AbstractProj.initialize` sets `spherical = ellps.spherical`
  (which is `a==b`, and `f==0`/`es==0` in the create methods).
- `somerc`, `omerc`, `sterea`, `stere`, `lcc` all have spherical vs ellipsoidal
  code paths that must branch on exactly the same condition.

### 4.4 `LonLat` `a`-cancellation (geographic CRS)
- `LonLat.project` returns `toDegrees(lon)/a`, `toDegrees(lat)/a`; the wrapper
  then multiplies by `a`. For WGS84 `a=6378137.0`, `(deg/a)*a != deg` in the
  last ULP. The CLI's `+proj=lonlat` path is only byte-for-byte if the port
  keeps this same double round-trip.

### 4.5 Float formatting: `Double.toString` vs Rust `f64` / `ryu`
JOSM emits Java `Double.toString`. Verified empirically during this research
(OpenJDK 21 vs rustc 1.100 / ryu 1.0.23):

| value | Java `Double.toString` | Rust `{}` Display | ryu `Buffer::format` |
|---|---|---|---|
| `1250371.1334500168` | `1250371.1334500168` | same | same |
| `-1.3208998232319113E7` | `-1.3208998232319113E7` | `-13208998.232319113` | `-13208998.232319113` |
| `1e7` | `1.0E7` | `10000000` | `10000000.0` |
| `1e16` | `1.0E16` | `10000000000000000` | `1e16` |
| `1e-4` | `1.0E-4` | `0.0001` | `0.0001` |
| `0.000001` | `1.0E-6` | `0.000001` | `1e-6` |
| `5.0` | `5.0` | `5` | `5.0` |
| `0.5` | `0.5` | `0.5` | `0.5` |
| `2.5e-7` | `2.5E-7` | `0.00000025` | `2.5e-7` |
| `1.7976931348623157e308` | `1.7976931348623157E308` | `17976…` (full) | `1.7976931348623157e308` |
| `-0.0` | `-0.0` | `-0` | `-0.0` |

Conclusion (matches the Java spec at
https://docs.oracle.com/javase/8/docs/api/java/lang/Double.html#toString-double-):
- Java switches to scientific notation iff `|m| < 10^-3` or `|m| >= 10^7`
  ("If m is greater than or equal to 10^-3 but less than 10^7, then it is
  represented as the integer part… Otherwise … computerized scientific
  notation"). The exponent is uppercase `E`, the mantissa always has at least
  one fractional digit (`1.0E7`, never `1E7`).
- **Neither Rust `f64` `Display` nor `ryu::Buffer::format` matches** — Rust uses
  lowercase `e`, no `.0` for single-digit mantissas, and a different
  exponent threshold.
- **What does match is the digit generation**: `ryu` and Rust `{:e}` both
  produce the same *shortest round-trip digits* as Java. So the correct
  approach is: special-case `NaN`/`±Infinity`/`±0.0`, then get the shortest
  digits + decimal exponent (from `ryu` or `format!("{:e}")`), then re-format
  per Java's rule: decimal if `-3 <= E < 7`, else `d.d…d` + `E` + `E` (append
  `.0` when the mantissa has no fractional digit). This is ~40 lines; there is
  no known crate that does Java-compatible `Double.toString` out of the box
  (`ryu-js` targets JavaScript's `Number.toString`, whose threshold is `<-7 ||
  >=21`, not Java's).

### 4.6 EPSG code resolution
- `+init=epsg:NNNN` resolves against JOSM's vendored `custom-epsg` text file,
  with JOSM's `+bounds=` merge from `# area:` comments and its name
  concatenation. It does **not** use the PROJ database or `crs-definitions`.
  A crate's EPSG support will resolve to different definitions/parameters.

### 4.7 Other
- `+axis=` (default `enu`; `neu` flips X/Y via `switchXY()`), `+units=`/`+to_meter=`
  (US survey foot etc. multipliers), `+pm=` prime meridians (13 hardcoded DMS
  values), and the `+proj=utm` `+zone`/`+south` expansion all affect the output
  and must be transcribed.
- `+k_0` is multiplied by a projection-supplied `IScaleFactorProvider` factor
  (e.g. Mercator's `lat_ts`/`lat0` correction), and `+lon_0` may be overridden
  by `ICentralMeridianProvider` (ObliqueMercator) — see
  `CustomProjection.update`.
- Iteration counts/tolerances are observable: `invMlfn` (max 15, `1e-11`),
  `cphi2` (max 15, `1e-10`), `Ellipsoid.latitude` (eps `1e-12` for lcc),
  `cart2LatLon` (eps `1e-11`), `somerc` inverse (eps `1e-11`, max 30). A port
  that converges "better" or in a different order still fails byte-for-byte.
