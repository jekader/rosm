# OBLIGATIONS — what still blocks `app lift`

Read-only snapshot taken on `rust-port` on 2026-12-07 with
`/home/jekader/Downloads/rust-anything obligations /home/jekader/code/josm-rust --check --json`
and `--evidence --json`. Nothing was waived, attested or bound; the registry files
(`rust/obligations-decisions.toml`, `rust/obligations-bindings.toml`) do not exist in this tree.

## 1. Headline

`app lift` is blocked by **1623 items**:

| Group | Count | Detail |
|---|---:|---|
| Obligations with no recorded case | **1614** | export 1451, error-path 163 |
| Families nobody has attested | **6** | export, error-path (partial); command, flag, route, env (unknown) |
| Expected-output wildcards | **3** | `validate-deprecated-fence`, `validate-layer-plus`, `validate-public-transport-route` (stdout has a `...` line) |

Nothing is waived (0) and nothing is attested (0), so every one of the 1623 is still blocking.
The 6 families are listed again in section 4; the 3 wildcards in section 5.

The registry holds 1577 export obligations and 164 error-path obligations. Recorded unit
cases already exercise 126 exports and 1 error path, leaving the 1614 above. The 126 matched
exports are spread over 29 crates (e.g. `mapcss-functions-rs` 167 case links,
`utils-rs` 135, `coor-rs` 35, `projection-rs` 26).

Where the remaining 1614 live:

| Slice | Obligations |
|---|---:|
| Files inside the 29 already-bridged units | 348 |
| Files never bridged | 1266 |
| — of which under `src/.../gui/` | 519 |
| — under `src/.../plugins/` (plugin API dropped, ADR-005) | 31 |
| — under `test/` or `scripts/` | 73 |
| Distinct Java files touched | 444 |

## 2. Why the 1614 cannot be bridged

One primary reason per obligation. Reasons are the tool's own note where it gives one;
otherwise `bridge` was run read-only on each export-bearing file (scaffold written under
`/tmp` and deleted) and its per-export refusal reason was used. Counts are from the current
output, not from earlier sessions.

| Reason (one primary per obligation) | Count | Share |
|---|---:|---:|
| class-typed or Swing types | 1063 | 65.9% |
| app-state/singleton reads | 71 | 4.4% |
| overloaded methods | 113 | 7.0% |
| variadic/generic | 47 | 2.9% |
| static-init hangs | 46 | 2.9% |
| structurally unbridgeable parsers | 40 | 2.5% |
| platform-specific | 23 | 1.4% |
| void/no observable return | 32 | 2.0% |
| checked exception (bridge cannot raise) | 1 | 0.1% |
| IDNA2003 nameprep | 1 | 0.1% |
| lone surrogates | 1 | 0.1% |
| bridgeable signature, no recorded case | 13 | 0.8% |
| error-path: message is not a recordable literal | 131 | 8.1% |
| error-path: export itself is not bridged | 32 | 2.0% |
| **total** | **1614** | 100% |

Examples (one per category):

- **class-typed or Swing types**: `export:src/org/openstreetmap/josm/actions/AddImageryLayerAction.java#getWMSLayerInfo` (uses the class `ImageryInfo`); `export:src/org/openstreetmap/josm/command/ChangePropertyCommand.java#build` (uses the class `OsmPrimitive`); `export:src/org/openstreetmap/josm/data/DataSource.java#getDataSourceArea` (uses the class `DataSource`)
- **app-state/singleton reads**: `export:scripts/I18nSimilarStrings.java#main` (reads app state (`JosmBaseDirectories.getInstance`)); `export:src/org/openstreetmap/josm/actions/OpenBrowserAction.java#confirmLaunchMultiple` (calls `MainApplication.getMainFrame`, which uses the class `MainFrame`); `export:src/org/openstreetmap/josm/data/PreferencesUtils.java#getLog` (reads app state (the static field `summary`))
- **overloaded methods**: `export:src/org/openstreetmap/josm/actions/AbstractMergeAction.java#askTargetLayer` (overloaded: one name, several signatures); `export:src/org/openstreetmap/josm/command/DeleteCommand.java#delete` (overloaded: one name, several signatures); `export:src/org/openstreetmap/josm/data/PreferencesUtils.java#log` (overloaded: one name, several signatures)
- **variadic/generic**: `export:src/org/openstreetmap/josm/data/StructUtils.java#deserializeStruct` (generic: erased types cannot be recovered); `export:src/org/openstreetmap/josm/gui/MainApplication.java#sanityCheckFailed` (is variadic.); `export:src/org/openstreetmap/josm/plugins/PluginHandler.java#load` (generic: erased types cannot be recovered)
- **static-init hangs**: `export:src/org/openstreetmap/josm/actions/search/SearchAction.java#getSearchExpressionHistory` (static init needs app state (HANDOFF)); `export:src/org/openstreetmap/josm/data/validation/OsmValidator.java#initialize` (static init needs app state (HANDOFF)); `export:src/org/openstreetmap/josm/data/osm/DefaultNameFormatter.java#getInstance` (static init needs app state (HANDOFF))
- **structurally unbridgeable parsers**: `export:src/org/openstreetmap/josm/data/protobuf/ProtobufParser.java#convertByteArray` (format/resource parser); `export:src/org/openstreetmap/josm/io/OsmReader.java#parseDataSet` (format/resource parser); `export:src/org/openstreetmap/josm/data/imagery/WMTSTileSource.java#checkUrl` (format/resource parser)
- **platform-specific**: `export:src/org/openstreetmap/josm/tools/PlatformHookWindows.java#getCurrentBuild` (platform hook code); `export:src/org/openstreetmap/josm/tools/WinRegistry.java#readString` (platform hook code); `export:src/org/openstreetmap/josm/tools/Utils.java#getSystemEnv` (reads the environment (`System.getenv`): the recording would hold t...)
- **void/no observable return**: `export:scripts/BuildProjectionDefinitions.java#main` (returns nothing: the recording only compares return values, so a po...); `export:src/org/openstreetmap/josm/actions/AutoScaleAction.java#zoomToSelection` (returns nothing: the recording only compares return values, so a po...); `export:src/org/openstreetmap/josm/data/imagery/OffsetBookmark.java#loadBookmarks` (returns nothing: the recording only compares return values, so a po...)
- **checked exception (bridge cannot raise)**: `export:src/org/openstreetmap/josm/data/imagery/GetCapabilitiesParseHelper.java#normalizeCapabilitiesUrl` (throws java.net.MalformedURLException, a checked exception the brid...)
- **IDNA2003 nameprep**: `export:src/org/openstreetmap/josm/data/validation/routines/DomainValidator.java#unicodeToASCII` (needs Unicode 3.2 nameprep (HANDOFF))
- **lone surrogates**: `export:src/org/openstreetmap/josm/gui/mappaint/mapcss/Functions.java#split` (empty separator splits UTF-16 halves)
- **bridgeable signature, no recorded case**: `export:src/org/openstreetmap/josm/actions/ExpertToggleAction.java#isExpert` (bridge scaffolds it); `export:src/org/openstreetmap/josm/actions/downloadtasks/PostDownloadHandler.java#addNoDataErrorMessage` (bridge scaffolds it); `export:src/org/openstreetmap/josm/actions/RestartAction.java#isRestartSupported` (bridge scaffolds it)
- **error-path: message is not a recordable literal**: `error:src/org/openstreetmap/josm/data/osm/Tag.java#ofString:throw new IllegalArgumentException('\'' + s + "' does not co` (the message is a string with an escape: bind a case); `error:src/org/openstreetmap/josm/actions/AlignInCircleAction.java#buildCommand:throw new InvalidSelection();` (the message is a message that is not a plain string literal: bind a...); `error:src/org/openstreetmap/josm/data/gpx/GpxTimeOffset.java#parseOffset:throw (ParseException) new ParseException(error, 0).initCaus` (the message is not an error built with a message literal: bind a case)
- **error-path: export itself is not bridged**: `error:src/org/openstreetmap/josm/tools/Utils.java#getSizeString:throw new IllegalArgumentException("bytes must be >= 0");` (`getSizeString` is not an exported function of a bridged unit: bind...); `error:src/org/openstreetmap/josm/tools/Geometry.java#isClockwise:throw new IllegalArgumentException("Way must be closed to ch` (`isClockwise` is not an exported function of a bridged unit: bind a...); `error:src/org/openstreetmap/josm/command/PurgeCommand.java#topoSort:throw new AssertionError("topo sort algorithm failed (nodes ` (`topoSort` is not an exported function of a bridged unit: bind a case)

Overlaps are common and each obligation is counted once: e.g. many Swing-typed methods
also read Preferences, and many app-state reads are also class-typed. The GUI subtree
accounts for 519 of the 1614; 348 of the 1614 sit in files of already-bridged units,
the rest in files never bridged. The 'class-typed or Swing types' bucket is the sum of every
object-typed signature the bridge cannot carry (Swing/UI, OSM model, projection, exception,
callback and collection types), so it is a category of last reason, not one homogeneous
blocker.

Error-path detail (163 obligations, none with a recorded case):

| Error-path reason | In a bridged unit file | Never bridged | Total |
|---|---:|---:|---:|
| error-path: message is not a recordable literal | 28 | 103 | 131 |
| error-path: export itself is not bridged | 10 | 22 | 32 |
| **total** | **38** | **125** | **163** |

## 3. What the categories mean for a decision

- The mass is not a set of unfinished ports. It is the part of JOSM's static surface the
  Java bridge cannot carry: object-typed APIs (Swing/UI, `DataSet`, `Way`, `Node`,
  `Projection`, exceptions), static app state (Preferences, `Config`, singletons), and
  signatures the wire cannot represent (overloads, generics, varargs, `Object`,
  callbacks, checked exceptions, `void`).
- The GUI slice (519) is the surface ADR-001/ADR-016 deliberately defer to a later GUI
  wave; the plugin slice (31) is dropped by ADR-005; the test/script slice (73) is not app
  behavior.
- A handful of specific items are known structural limits rather than taste: IDNA2003
  nameprep (1), lone UTF-16 surrogates (1), static-init hangs (see table), and the
  parser-bound classes (XML/JSON/PBF readers, WMTS capabilities).

## 4. Families nobody has attested

| Family | Completeness | Listed | Unlisted | Why it is not complete |
|---|---|---:|---:|---|
| export | partial | 1577 | 2 | only public static methods of public top-level classes are scanned; instance methods, constructors, fields and nested types are not listed |
| error-path | partial | 164 | 2 | 2 sites could not be scanned |
| command | unknown | 0 | 2 | no command detector for Java |
| flag | unknown | 0 | 2 | no flag detector for Java |
| route | unknown | 0 | 2 | no route detector for Java |
| env | unknown | 0 | 2 | no environment-variable detector for Java |

The 2 unlisted sites are the same for every family: `scripts/since_xxx.py` (a Python
Javadoc helper) and `tools/japicc/modules/Internals/Js/{Sections,Tabs}.js` (browser
JavaScript for the Javadoc pages). Attesting a family vouches that the unlisted part
offers nothing relevant; the tool then stores the family state plus a fingerprint, so the
attestation stops holding when the ledger of that family changes.

## 5. The three wildcard expected outputs

| Case | Field | Why |
|---|---|---|
| `cli:validate-deprecated-fence` | stdout | a `...` line stands where the network-dependent capabilities lines were removed |
| `cli:validate-layer-plus` | stdout | same |
| `cli:validate-public-transport-route` | stdout | same |

A `...` line accepts any number of output lines, so the case can pass on output it does not
pin down. These are fixed by re-recording with a normalizer for the variable lines (a case
change, owner approval per ADR-004) or waived with
`obligations waive 'wildcard:*' --reason ...`.

## 6. The three close-out options

### A. Owner waives the remaining obligations

What the owner runs:

```sh
rust-anything obligations waive 'export:*' 'error-path:*' 'wildcard:*' \
  --reason "<scope reason>"
rust-anything obligations attest export error-path command flag route env \
  --reason "<completeness reason>"
```

What it means: one ADR (in `rust/DECISIONS.md`) plus entries in
`rust/obligations-decisions.toml` say that the unrecorded surface needs no case. Patterns
expand now, so the waiver covers exactly today's blocking ids.
Covers: all 1614 obligations and the 3 wildcards; attestation covers the 6 families.
Does not cover: nothing else in the obligations list.
Cost: the owner signs a blanket statement without per-item review; a real gap inside the
1266 "never bridged" obligations would be waived with everything else.
Risk: highest of the three that a port gap is hidden, lowest effort.

### B. Bind the cases that already exist, waive the rest

What the owner does: add `[[bind]]` entries (obligation, cases, reason) to
`rust/obligations-bindings.toml` for the obligations the existing app-level cases really
exercise, then waive the remainder and attest the families as in A.
Covers: the same 6 families and 3 wildcards; between 0 and 86 obligations get case-backed
instead of waived (section 7), so the waiver is 1614 − N instead of 1614.
Cost: the owner reviews each binding (ADR-018 says the owner, not an agent, decides).
Risk: a CLI case proves the Rust app's behavior, not the Java export's; a binding is a
claim the tool cannot verify. The workflow bindings are the strongest because the oracle
runs JOSM's own classes.

### C. Redefine done without `app lift`

What the owner does: write an ADR that supersedes the "done only when obligations --check
lists nothing and app lift has passed" bar in `rust/MAP.md` and ADR-018, and keep the
registry as the open backlog.
Covers: nothing is technically closed; the decision is that the remaining surface is out
of scope for the port.
Consequence: `app lift` never runs, so `rust/app` keeps its fallback and its bindings and
the "standalone pure-Rust app" goal stays deferred. It is the honest choice only if the
owner is not willing to sign a scope waiver.

## 7. App-level recorded cases that could justify a binding (none bound)

Today 0 obligations are bound. The recorded app/workflow cases are:

- `rust/app-cases`: 397 CLI cases (300 `trap-*` project cases, 83 `validate-*`,
  12 `project-*`, 1 `--version`, 1 `--help`);
- `rust/workflow-cases`: 26 edit-workflow cases run through JOSM's own command classes.

Grouping the remaining obligations by classes those cases exercise gives an upper bound:

| Recorded case family | Remaining obligations in classes it exercises | Classes |
|---|---:|---|
| app-cases project/trap-* (312 cases) | 34 | AbstractCoordinateFormat, CoordinateFormatManager, CustomProjection, Ellipsoid, LatLonParser, NTV2GridShiftFileWrapper, NTV2Proj4DirGridShiftFileSource, PolarCoor, ProjectionCLI, ProjectionRegistry, Projections, QuadTiling, TransverseMercator |
| workflow-cases (26 cases, JOSM oracle) | 29 | ChangePropertyCommand, CombineWayAction, DeleteCommand, JoinAreasAction, MergeNodesAction, OrthogonalizeAction, ReverseWayAction, ReverseWayNoTagCorrector, ReverseWayTagCorrector, SplitWayCommand, UndoRedoHandler |
| app-cases validate-* (83 cases) | 23 | ConnectivityRelations, CrossingWays, DomainValidator, DuplicateWay, EmailValidator, Highways, InetAddressValidator, MapCSSTagChecker, RelationChecker, SelfIntersectingWay, TagChecker, UrlValidator, ValUtil |
| **upper bound** | **86** | |

These are candidates, not proof: a case exercises a class, not necessarily that exact
export. The workflow group is the strongest (the oracle runs the Java class on the same
script); the validate and project groups run the Rust re-implementations, so binding them
asserts that the Rust port and the Java export are the same behavior.

## 8. Recommendation

**Take option B, with the waiver scoped in writing.** Bind the workflow-backed exports the
owner is prepared to vouch for, waive the rest with a scope reason that names ADR-001/016
(GUI deferred), ADR-005 (plugins dropped) and the bridge's type limits, attest the six
families, and fix or waive the three wildcard outputs.

Reasoning: bridging is exhausted, so no option closes the 1614 by porting. Option A alone
is indistinguishable from giving up on the registry, and option C gives up the one check
that proves the app runs pure Rust. Option B costs no new recording (the cases exist),
converts the strongest evidence into recorded justification, and still leaves an explicit,
reviewable scope decision for everything the port does not cover. If the owner will not
sign that scope decision, C is more honest than an unreviewed blanket waiver.

## 9. Method and limits

- Export reasons: the obligations note when present; otherwise a read-only `bridge` run on
  the export-bearing file (scaffold written under `/tmp` and deleted). 1077 of the 1614
  obligations have an exact tool/bridge reason; 537 in 178 files were classified by reading
  the export's Java signature and the file's use of Swing/app state/singletons ("source
  inspection"). Both are reasons the tool itself would report; the split is disclosed
  because source inspection can misfile an obligation that has several blockers.
- static-init hangs are the seven files `rust/HANDOFF.md` documents as failing to record
  because their static initialization needs the full app (`SearchAction`, `OsmValidator`,
  `DefaultNameFormatter`, `GpxExtension`, `TextTagParser`, `ReverseWayTagCorrector`,
  `SearchCompilerQueryWizard`); their per-export bridge reasons would otherwise scatter
  across the other categories.
- Error-path reasons: the obligations note (message shape, or the export it hangs off).
- One primary reason per obligation; overlaps (e.g. a Swing-typed method that also reads
  Preferences) are counted once, under the reason the tool or bridge named first.
- Unit gates are outside this brief: `app lift` also requires every unit to pass gate, and
  `rust/HANDOFF.md` records `projection-rs` and `sources-rs` as bridge/gate-blocked.
- The registry is the tool's current output; re-run `obligations --check` before acting.
