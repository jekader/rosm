# Research — MapCSS rule language & JOSM validator

A plan for hand-writing the Rust port of JOSM's MapCSS parser + `MapCSSTagChecker` validator. There is no ready Rust crate for MapCSS; this report confirms that and recommends hand-writing.

Primary sources used (and cited inline as `[S1]`…`[S5]` and `file:line`):

- **[S1]** MapCSS 0.2 spec — https://wiki.openstreetmap.org/wiki/MapCSS/0.2 (canonical 0.2 spec; `https://www.mapcss.org/` is a landing page and was unreachable at the time of writing — it redirects to this content).
- **[S2]** MapCSS 0.2 eval spec — https://wiki.openstreetmap.org/wiki/MapCSS/0.2/eval
- **[S3]** JOSM MapCSS implementation — https://josm.openstreetmap.de/wiki/Help/Styles/MapCSSImplementation
- **[S4]** Java reference code — files under `src/org/openstreetmap/josm/gui/mappaint/mapcss/` and `src/org/openstreetmap/josm/data/validation/` (path:line given).
- **[S5]** JOSM validator rule data — `resources/data/validator/*.mapcss`.

---

## 1. What JOSM's validator does

`MapCSSTagChecker` (`src/org/openstreetmap/josm/data/validation/tests/MapCSSTagChecker.java`) is one of ~40 "tests" that `OsmValidator` runs over a dataset. It is the only test whose rules are *data*, not Java code: it reads MapCSS rule files and applies each rule's selector to every OSM primitive, emitting a `TestError` when a rule "fires".

Key facts from the code:

- **Registration.** `OsmValidator.CORE_TEST_CLASSES` assigns `MapCSSTagChecker.class` the error-code range **3000..3099** (`OsmValidator.java:148`). Every error this test produces carries `code == 3000` (`MapCSSTagCheckerRule.java:344`).
- **Visitation model.** `Test` is an `OsmPrimitiveVisitor`; primitives are visited in a fixed order — **nodes first, then ways** (`Test.java:39-41`, `Test.java:205-231`). `MapCSSTagChecker extends Test.TagTest`, whose `check(OsmPrimitive)` is called for every node, way and relation (`Test.java:106-148`).
- **Rule source.** `initialize()` iterates `ValidatorPrefHelper` source entries and calls `addMapCSS(url)` for each active source (`MapCSSTagChecker.java:331-360`). The built-in rules live in `resources/data/validator/*.mapcss` (12 files: `deprecated`, `numeric`, `combinations`, `unnecessary`, `highway`, `wikipedia`, `territories`, `addresses`, `multiple`, `relation`, `geometry`, `religion`).
- **Two-pass parse.** `readMapCSS(Reader, Consumer)` first runs the **preprocessor** (`@supports`/`@media` blocks, `MapCSSParser.LexicalState.PREPROCESSOR`), then runs the **main parser** (`LexicalState.DEFAULT`) over the preprocessed text, then drops `meta` rules (`MapCSSTagCheckerRule.java:183-207`, `MapCSSStyleSource.removeMetaRules` `MapCSSStyleSource.java:422-424`). The preprocessor *preserves* whitespace/comments so line+column numbers stay correct for the second pass (`MapCSSParser.jj:51-57`).
- **Indexing.** `MapCSSStyleIndex` / `MapCSSRuleIndex` indexes rules by *tag key/value* so that only plausible candidate rules are considered per primitive (`MapCSSRuleIndex.java:23-33`, `154-183`). A rule is indexed on its rightmost selector's `SimpleKeyValueCondition` `[k=v]`, or on any required key, else it is in the "remaining" (always-checked) set.
- **Matching + error emission.** For each primitive, `getRuleCandidates` yields candidate rules in **source order**; each rule's each selector is tested with `selector.matches(env)`; on a match the declaration block is executed, then `getErrorsForPrimitive` builds the `TestError`s (`MapCSSTagChecker.java:163-204`, `MapCSSTagCheckerRule.java:336-400`).
- **`TestError`.** Carries severity, message, description, the affected primitives, and the objects to highlight (`TestError.java:38-70`, builder `75-260`). There is no lat/lon on `TestError`; "location" is just the primitive(s) (and optionally `WaySegment`s or an `Area` for `⧉` crossing results), which the UI layer renders later.

---

## 2. Grammar / semantics summary

This section is the port contract. It is derived from the JavaCC grammar `MapCSSParser.jj` (the authoritative grammar) and the selector/condition/eval classes.

### 2.1 Top-level structure

A stylesheet is `(rule)*`; each `rule` is `selectors { declaration }` (`MapCSSParser.jj:547-579`). `selectors` is a comma-separated list (the comma is logical **OR**) (`MapCSSParser.jj:591-603`). A `MapCSSRule` holds `List<Selector> selectors` + one `Declaration`; a `Declaration` is a list of `Instruction`s (`MapCSSRule.java:17-36`, `Declaration.java:14-44`).

### 2.2 Lexical tokens (the pieces a hand-written lexer must produce)

`MapCSSParser.jj:154-224` defines the DEFAULT-state tokens:

- `IDENT`: `[A-Za-z_][A-Za-z_0-9-]*`; the token `set` is a keyword but is also matched by `ident()` in expressions/declarations (`MapCSSParser.jj:154-161`, `472-479`).
- `UINT` / `UFLOAT` (`[0-9]+`, with optional `.`+digits), `HEXCOLOR` (`#` + 3/6/8 hex), `STRING` (`"..."` with `\"` and `\\` escapes; note there is **no single-quote string** in JOSM — `MapCSSParser.jj:168`).
- `REGEX`: a `/…/` literal with an explicit character class (`MapCSSParser.jj:169-171`); a literal `/` inside a regex must be written `\/`. The `regex()` production strips the slashes (`MapCSSParser.jj:490-497`).
- Operators/structural: `{ } ( ) , : ;`, `=`, `==`(no—see below), `!=`, `~`, `~=`, `^=`, `$=`, `*=`, `=~`, `!~`, `>`, `<`, `>=`, `<=`, `+`, `-`, `*`, `/`, `!`, `?`, `&&`/`&`, `||`/`|`, `::`, `|z`, `.`, `∈` `⊆` `⊈` `⊇` `⊉` `⧉` (`MapCSSParser.jj:178-224`).
- Comments `/* … */` are `SKIP` in a `COMMENT` state (`MapCSSParser.jj:222-236`). (The OSM wiki additionally documents `//` comments [S1], but JOSM's grammar **does not** support `//`; the wiki support table marks `//` as `-` for JOSM.)

### 2.3 Selector grammar

`selector()` = `base` `zoom?` `(condition | class | pseudoclass)*` `subpart?` (`MapCSSParser.jj:648-662`).

- **Base** (`base=<IDENT> | base=<STAR>`, `MapCSSParser.jj:657`). Accepted values are fixed in `GeneralSelector.checkBase` (`Selector.java:762-776`): `*`, `node`, `way`, `relation`, `area`, `meta`, `canvas`, `setting`, `settings`. Anything else throws. Note: the 0.2 spec lists a `line` base [S1], but JOSM does **not** implement it (the spec support table footnote "all except `line`").
- **`area` semantics.** `matchesBase` maps `area` to *way* OR *relation*, and for a relation requires `isMultipolygon()` (`Selector.java:783-809`). `area` matches **unclosed** ways too, so `:closed` is often added (`Selector.java:522-525`; wiki note in [S3]).
- **Zoom** `|zN`, `|zN-M`, `|zN-`, `|z-M` (`MapCSSParser.jj:664-680`). Stored as a `Range` in *scale* units via `level2scale` (`Selector.java:815-840`). Irrelevant to the validator (no zoom), but the grammar must still accept it.
- **Conditions** (`condition()` `MapCSSParser.jj:682-698`) — see §2.4.
- **Class / pseudo-class** (`class_or_pseudoclass()` `MapCSSParser.jj:797-821`): `.name` (class) or `:name` (pseudo-class), each optionally negated with `!`. Pseudo-class names are case-insensitive and `-`/`_` are stripped before lookup (`ConditionFactory.clean`, `ConditionFactory.java:960-963`), so `:sameTags` == `:same-tags` == `:same_tags`.
- **Subpart** `::ident`, `::*`, or `::(expr)` (`MapCSSParser.jj:823-837`, `Subpart.java`).

### 2.4 Condition grammar and the comparison operators

`condition()` produces one of three condition kinds (`MapCSSParser.jj:682-698`):

**(a) Key condition** (`simple_key_condition`, `MapCSSParser.jj:711-727`):
```
[!] (regex | tag_key) [?[!]]
```
- `[key]` — key present; `[!key]` — key absent (case-sensitive).
- `[/regex/]` — key matches regex; `[!/regex/]` — no key matches.
- `[key?]` — key present with a "true" value; `[key?!]` — key present with a "false" value. `tag_key` = quoted string, or `ident(:ident)*` for `name:sub`-style keys (`MapCSSParser.jj:700-709`).
- "true"/"false" are `OsmUtils.isTrue`/`isFalse`: true ∈ {`true`,`yes`,`1`,`on`}, false ∈ {`false`,`no`,`0`,`off`} (`OsmUtils.java:90-123`).

**(b) Key/value condition** (`simple_key_value_condition`, `MapCSSParser.jj:729-795`). Key is a regex **or** a `tag_key`, followed by one operator family:

| Operator | `Op` | Semantics (from `ConditionFactory.Op`, `ConditionFactory.java:169-253`) |
|---|---|---|
| `=` | `EQ` | exact string equality (case-sensitive) |
| `!=` | `NEQ` | inequality (matches when key is absent too — negated) |
| `~=` | `ONE_OF` | value is `;`-separated list, one element equals ref; splits on `\s*;\s*` (`OsmUtils.splitMultipleValues`, `OsmUtils.java:230-232`) |
| `^=` | `BEGINS_WITH` | `String.startsWith` |
| `$=` | `ENDS_WITH` | `String.endsWith` |
| `*=` | `CONTAINS` | `String.contains` |
| `=~` | `REGEX` | `Pattern.compile(ref).matcher(value).find()` — **substring** match, not full |
| `!~` | `NREGEX` | negated regex |
| `>` `>=` `<` `<=` | `GREATER`/`GREATER_OR_EQUAL`/`LESS`/`LESS_OR_EQUAL` | numeric: both sides `Float.parseFloat`; non-numeric value ⇒ `false`; compares with `Float.compare` (**32-bit float**) (`ConditionFactory.java:216-230`) |

- The **`*` deref**: after the operator, a `*` before the value treats the value as *another key* and compares the two tag values (`considerValAsKey`, `MapCSSParser.jj:753,770`; `[key1=*key2]`). The wiki documents this as `[key1 = *key2]` since r6554 [S3].
- When the **key** is a regex and the value is a regex (`key = regex() s() … op … regex()`), both key and value must match — `RegexpKeyValueRegexpCondition` iterates all key/value pairs (`ConditionFactory.java:402-427`).
- **LINK context** (inside `>[…]`): only `role` and `index` keys are allowed; `role` supports `=`/`!=`/`^=`/`$=`/`*=`/`~=`, `index` supports numeric/`=`/`!=` with positive (1-based) and negative (from end) indices (`ConditionFactory.java:71-80`, `IndexCondition` `457-482`).

**(c) Expression condition** `[expression]` — evaluates the expression and converts to boolean (`ConditionFactory.ExpressionCondition`, `ConditionFactory.java:999-1030`). Used for `[inside("FR")]`, `[eval(...)]`, `[setting(...)]`, `[tag(lanes)>2]`, etc.

### 2.5 Combinators

`child_selector()` (`MapCSSParser.jj:605-646`) combines two selectors with:

| Symbol | `ChildOrParentSelectorType` (`Selector.java:126-128`) | Meaning |
|---|---|---|
| `A > B` | `CHILD` | B is a child (member/node) of A |
| `A B` | `CHILD` (implicit — `>` optional) | descendant, MapCSS 0.2 compat |
| `A < B` | `PARENT` | A is a child of B; B is selected (JOSM extension) |
| `A + B` | `SIBLING` | adjacent-node sibling (JOSM extension) |
| `A ∈ B` / `A ⊆ B` | `SUBSET_OR_EQUAL` | B contains at least one A (spatial) |
| `A ⊈ B` | `NOT_SUBSET_OR_EQUAL` | negation |
| `A ⊇ B` | `SUPERSET_OR_EQUAL` | A is contained in some B |
| `A ⊉ B` | `NOT_SUPERSET_OR_EQUAL` | negation |
| `A ⧉ B` | `CROSSING` | polygon crossing (spatial, `layer`-aware) |

`matches()` for the spatial/child cases (`Selector.java:527-627`) does real geometry: referrer lookups for child/parent, multipolygon assembly for `∈/⊆/⊇/⧉`, and BBox+polygon intersection. **This is the single biggest dependency** of the validator port: the spatial combinators need `DataSet` spatial search (`searchWays/searchRelations`), `Geometry` polygon intersection, and `MultipolygonCache`.

### 2.6 Declarations and the validator instruction set

`declaration()` (`MapCSSParser.jj:839-878`) parses a `{ … }` block of instructions. Two syntaxes:

1. **`set …`** — the `set` instruction (`MapCSSParser.jj:850-856`): `set .class;`, `set class;`, `set key = expr;`, `set key;` (⇒ `yes`). `set .class` and `set class` both set a **class**.
2. **`key: value;`** assignments (properties), plus a "raw" fallback that reads to the next `;` for unparsable values (`readRaw`, `MapCSSParser.jj:1185-1205`).

For the **validator** (`MapCSSTagCheckerRule.ofMapCSSRule`, `MapCSSTagCheckerRule.java:108-181`), only these `AssignmentInstruction`s are meaningful:

| Instruction | Effect |
|---|---|
| `throwError: msg` | severity `ERROR` |
| `throwWarning: msg` | severity `WARNING` |
| `throwOther: msg` | severity `OTHER` (info) |
| `set <class>` / `set .<class>` | set a MapCSS class (used to chain rules) |
| `fixAdd: "k=v"` | autofix: set tag |
| `fixRemove: "k"` | autofix: delete tag |
| `fixChangeKey: "old => new"` | autofix: rename key |
| `fixDeleteObject: this` | autofix: delete primitive |
| `suggestAlternative: "…"` | append an alternative to the message |
| `assertMatch: "node k=v …"` / `assertNoMatch: "…"` | dev-time self-test (only run when `validator.check_assert_local_rules` pref + local URL, `MapCSSTagChecker.java:272-276`; checked in `MapCSSTagCheckerAsserts.java:49-85`) |
| `group: "…"` | override the error's group text |
| `-prefix: value` | arbitrary metadata (ignored; must start with `-`) |

Constraints enforced at load: a rule must have **exactly one** `throw*` (or at least one `set` class), else `IllegalDataException` (`MapCSSTagCheckerRule.java:169-176`).

### 2.7 Ordering / precedence — **there is no CSS specificity**

MapCSS (and JOSM) has **no specificity computation** and no selector-ranking. The 0.2 spec's "Order of Application" says: step through rules in order, later contradictory declarations overwrite earlier ones [S1]. JOSM implements exactly this:

- Rules are sorted by `declaration.idx` (source order) in `MapCSSRuleIndex.initIndex` (`MapCSSRuleIndex.java:155`), and `MapCSSRule.compareTo` compares `declaration.idx` (`MapCSSRule.java:62-64`).
- Candidate rules are applied in that order (`MapCSSStyleSource.apply` `MapCSSStyleSource.java:353-392`).

For the validator this means: **the order of `set` classes and rules is significant.** A rule that tests `.someclass` depends on an earlier rule having done `set someclass`. The shipped rules rely on this (`deprecated.mapcss` `set samecolor` … `!.samecolor`; `combinations.mapcss` `set unpaved_surface` … `.unpaved_surface`).

### 2.8 Turning a match into a `TestError`

`MapCSSTagCheckerRule.getErrorsForPrimitive` (`MapCSSTagCheckerRule.java:336-400`):

1. If the selector matched and the rule has an error, compute the **message**:
   - `getMessage` evaluates the `throw*` value; if it is an `Expression` (e.g. a `tr(...)` call), evaluate it in `new Environment(p).withSelector(matchingSelector)` (`MapCSSTagCheckerRule.java:274-287`).
   - `getDescription` = message, or `tr("{0}, use {1} instead", message, join(alternatives))` when `suggestAlternative`s exist (`MapCSSTagCheckerRule.java:297-304`).
   - `getDescriptionForMatchingSelector` = `PlaceholderExpression.insertArguments(selector, description, p)` (`MapCSSTagCheckerRule.java:314-316`).
2. Build the `TestError`:
   - `TestError.builder(tester, getSeverity(), 3000)` then `.messageWithManuallyTranslatedDescription(description1, description2, selector)` where `description1 = group==null ? description : group`, `description2 = group==null ? null : description` (`MapCSSTagCheckerRule.java:341-345`).
   - `messageWithManuallyTranslatedDescription(message, description, descriptionEn)` sets `this.descriptionEn = descriptionEn` (the raw **selector string**) (`TestError.java:114-119`). The selector string is used for i18n-insensitive ignore keys.
   - Location/primitive selection depends on the match kind: `env.child` → primitives `(p, child)`; `env.children` → one error per child (with possible intersection `Area`/`WaySegment` highlight); `env.parent` → primitives `(p, parent)` with `p` highlighted; else just `p` (`MapCSSTagCheckerRule.java:349-397`).

**Message formatting is two-layer** (this is a critical trap, see §4):

- `tr(...)` is JOSM's translation function = **`java.text.MessageFormat`**. `{0}`, `{1}`, … substitute positional args; a literal apostrophe is escaped as `''` (`TestError.Builder.message` uses `new MessageFormat(marktrDescription, Locale.ENGLISH).format(args)` — `TestError.java:129-134`; e.g. `deprecated.mapcss:326` `tr("''{0}'' is meaningless…")`).
- `{N.key}`, `{N.value}`, `{N.tag}` are **selector placeholders** (regex `\\(\\d+)\\.(key|value|tag)` — `PlaceholderExpression.java:23`), where `N` is the **0-based index** into the matching selector's condition list, and `.tag` is the literal `key=value` (`Tag.toString()`), `.key` the key, `.value` the value (`PlaceholderExpression.java:84-103`). For a child/parent selector, the **right** side's conditions are used (`PlaceholderExpression.java:52-57`).

**Error identity / ignore keys.** `getIgnoreGroup` for `code==3000` returns `"3000_" + message` (`TestError.java:461-470`); the `uniqueCode` is `tester.getClass().getName().hashCode()` (`TestError.java:92`). Because the *English message string* is part of the ignore identity, the message text (after `tr` + placeholder substitution) must be reproduced **byte-for-byte**.

### 2.9 Assertion model

`assertMatch`/`assertNoMatch` take an assertion string like `"way name=Foo railway=rail"`, which `OsmUtils.createPrimitive` turns into a primitive (`OsmUtils.java:134-168`). `MapCSSTagCheckerAsserts.checkAsserts` runs the rule against it and warns if the observed match/no-match disagrees (`MapCSSTagCheckerAsserts.java:49-85`). These are **development checks only** — they are skipped unless the `validator.check_assert_local_rules` preference is set *and* the rule URL is local (`MapCSSTagChecker.java:272-276`). They must still parse (and be safely ignored) in the port, because the shipped `.mapcss` files contain hundreds of them.

---

## 3. Expression language (eval)

The expression grammar is a full recursive-descent chain (`MapCSSParser.jj:884-1080`):

```
expression          → conditional
conditional        → or ( '?' conditional ':' conditional )?     // → cond(a,b,c)
or                 → and ( '||' and )*                          // → or(a,b)
and                → relational ( '&&' relational )*            // → and(a,b)
relational         → additive ( (>= <= > < == !=) additive )?   // → greater_equal/less_equal/greater/less/equal/not_equal(a,b)
additive           → multiplicative ( (+|-) multiplicative )*   // → plus/minus(a,b)
multiplicative     → unary ( (*|/) unary )*                     // → times/divided_by(a,b)
unary              → (-|!)? primary                             // → minus/not(a)
primary            → function | literal | '(' expression ')'
function           → ident '(' args ')'
```

Operators are sugar for functions in `ExpressionFactory.FACTORY_MAP` (`ExpressionFactory.java:250-367`); the mapping of operators to function names is explicit in the grammar productions (`MapCSSParser.jj:954-1040`). Special-cased functions in `createFunctionExpression` (`ExpressionFactory.java:381-404`): `cond`, `and`, `or`, `length`, `max`, `min`, `inside`, `random`.

### 3.1 Data model ("everything is a string", refined)

The 0.2 eval spec says "everything is a string" [S2], but JOSM's implementation is a **dynamically-typed** value model (`Object`): a value may be `String`, `Float`/`Double`, `Boolean`, `Color`, `Keyword`, `List`, `float[]`, or `null`. `Cascade.convertTo` performs the conversions (`Cascade.java:144-153`), with these parsers (`Cascade.java:30-39`):

- `toFloat`: `Number` → `.floatValue()`; non-empty `String` → `Float.valueOf(s)` (else `null`) (`Cascade.java:164-175`). **32-bit float**.
- `toBool` truthiness (`Cascade.java:182-201`): string/keyword → `!(""|false|no|0|0.0)`; number → `!= 0`; list/array → non-empty; else `null`.
- `toColor`, `toString`, `toFloatArray`.

### 3.2 Tag lookups and key functions

- `tag(key)` → `env.osm.get(key)` (`Functions.java:385-387`); `parent_tag(key)`, `parent_tags(key)` (searches referrers when no matched parent), `child_tag(key)`.
- `has_tag_key(key)`, `number_of_tags()`, `tag_regex(keyRegex[, flags])` (returns values of keys matching a regex).
- `prop(key[, layer])`, `is_prop_set(key[, layer])` — read MapCSS properties (right side of `>` only).
- `regexp_test(pattern, target[, flags])` → **full** match (`Pattern.matches` — `Functions.java:891-909`); `regexp_match(pattern, target[, flags])` → `find()` + capture-group list (index 0 = whole match) (`Functions.java:924-940`). Flags string accepts `i`, `m`, `s` (`Functions.java:431-443`).
- `equal(a,b)`/`not_equal` do **coercive** equality: try same-class `equals`, then `a.equals(convertTo(b, a.class))`, then vice versa (`Functions.java:829-844`). This is why `tag(lanes) != eval(count(...))` works across String↔Number.

### 3.3 Notable functions for the validator

`concat`, `join`, `join_list`, `split`, `get(list,n)`, `list`, `count`, `uniq`/`uniq_list`, `sort`/`sort_list`, `trim`/`trim_list`, `replace`, `substring`, `upper`/`lower`/`title`, `round`/`floor`/`ceil`/`abs`/`signum`/`sqrt`/`exp`/`log`/`sin`/`cos`/`tan`/`asin`/`acos`/`atan`/`atan2`/`mod`, `min`/`max`, `any`, `to_boolean`/`to_int`/`to_long`/`to_float`/`to_double`, `URL_decode`/`URL_encode`/`XML_encode`, `CRC32_checksum`, `siunit_length`, `eval` (identity), `tr` (translate/MessageFormat), `inside`/`outside` (territory), `areasize`, `waylength`, `center`, `osm_id`/`osm_user_*`/`osm_version`/`osm_changeset_id`/`osm_timestamp`, `index`, `role`, `count_roles`, `is_clockwise`/`is_anticlockwise`, `is_right_hand_traffic`, `JOSM_search`, `JOSM_pref`, `setting`, `print`/`println`. The full list is `ExpressionFactory.java:250-367` + `Functions.java`. The validator's own rules use only a subset — `tag`, `concat`, `replace`, `split`, `count`, `get`, `regexp_match`, `siunit_length`, `inside`, `outside`, `eval`, `tr`, `has_tag_key`, `join_list`, `uniq_list`, `tag_regex`, `round`, `trim`, `upper`, `lower`, `URL_decode` are all exercised in the shipped files.

---

## 4. Candidate Rust crates and fit

### 4.1 There is no MapCSS crate; `selectors` (Servo) is a poor fit

`selectors` (the Servo CSS engine's crate) parses CSS Selectors Level 3/4 and matches against an HTML/XML element tree (with namespaces). It is a **poor fit** for MapCSS because:

- MapCSS "types" are OSM primitives (`node`/`way`/`relation`/`area`/`meta`/…), not element names, and `area` has geometry-dependent matching (way *or* multipolygon relation) that `selectors` has no hook for.
- The condition grammar is MapCSS-specific: `=~`/`!~` (regex), `~=` (semicolon list), `^=`/`$=`/`*=` (prefix/suffix/substring), `?`/`?!` (truth/falsy key), the `*` value-deref (`[k=*otherKey]`), and regex *keys* (`[/^addr:/]`). None of these are CSS attribute operators.
- The combinators `A < B` (parent), `A + B` (sibling), and the spatial `∈ ⊆ ⊈ ⊇ ⊉ ⧉` are JOSM extensions with no CSS equivalent.
- MapCSS has **no specificity**, so `selectors`' specificity machinery is not only unused but would impose the wrong semantics.
- Matching is against a flat `DataSet` with referrer/spatial lookups, not a document tree.

Conclusion: the selector *engine* must be hand-written. No Rust crate does MapCSS selectors.

### 4.2 Recommendation — hand-write the parser

Two viable parser frameworks, with a clear recommendation:

- **`pest`** (PEG): recommended. The JavaCC grammar maps almost 1:1 to a PEG; the grammar is already fully pinned down by `MapCSSParser.jj`, so the main work is transcription. `pest` gives precise span/line/column tracking (needed for the `logError`/`error_skipto` recovery and for `assertMatch` diagnostics), and lets you keep the two lexical states (preprocessor vs main) as separate rules.
- **`nom`** (parser combinators): a reasonable alternative if streaming/performance or byte-exactness is a concern, at the cost of more code and less obvious error recovery.

Whichever is chosen, hand-roll the **lexer** for the regex-literal (`/…/`) token: the REGEX char class (`MapCSSParser.jj:170-171`) is subtle (`\/` for slash, `\\`, escaped brackets/parens/braces, `\p` for `\p{…}`), and a PEG can't cleanly express it without a custom rule. Also hand-roll the two-phase preprocessor so the `@supports` pass can *preserve* the skipped bytes (JOSM keeps whitespace/comments to preserve line/col — `MapCSSParser.jj:51-57`).

**Regex engine**: use **`fancy-regex`** (already picked in ADR-006). `fancy-regex` adds look-around (`(?=…)`, `(?!…)`, `(?<=…)`, `(?<!…)`) and backreferences on top of the `regex` crate, and falls back to `regex`'s fast engine when neither is present. This is required because the shipped rules use negative lookahead — e.g. `wikipedia.mapcss:79` `(?!\p{sc=Georgian})`.

### 4.3 Gaps to close when porting the regex engine

These are concrete, evidenced gaps (not hypothetical):

1. **`\p{sc=Georgian}`** (`wikipedia.mapcss:79`) and **`\p{Ll}`** (`wikipedia.mapcss:79`). Java `Pattern` supports the script-property syntax `\p{sc=…}` and short category names like `\p{Ll}`, `\p{L}`. Rust `regex`/`fancy-regex` support general categories (`\p{Ll}` is supported) but **not** the `\p{sc=…}` script syntax, and property *names* differ (Java `\p{Lower}`/`\p{Upper}` vs Rust `\p{Lowercase}`/`\p{Uppercase}`; Java `\p{Alpha}` vs Rust `\p{Alphabetic}`). Every `\p{…}` in the rules must be translated and verified per-property.
2. **Inline flags**: `(?i)` is used heavily and is supported by Rust; but Java also documents `(?U)` (UNICODE_CHARACTER_CLASS) and `(?d)` (UNIX_LINES) [S3] — `(?U)`/`(?d)` have no Rust equivalent and Rust's default is already "Unicode classes on", which is the *opposite* of Java's default. (`(?U)` does not appear in the shipped rules, only in the wiki example, but it is a documented MapCSS feature.)
3. **`\d`/`\w`/`\b` ASCII vs Unicode**: Java's default `\d` is `[0-9]` and `\w` is `[a-zA-Z_0-9]` (ASCII), `\b` is ASCII word boundary. Rust `regex`'s `\d` is `\p{Nd}` (any Unicode decimal digit), `\w` is Unicode, `\b` is Unicode. `numeric.mapcss:9` uses `\d` (`[layer =~ /^\+\d/]`). For parity, either wrap such classes with `(?-u:…)`/use explicit ASCII classes, or pre-translate the rule source. (The rules mostly write `[0-9]`/`[A-Za-z]` explicitly, so the exposure is limited, but `\d` does occur.)

### 4.4 The rest of the expression engine is hand-written

The value model (`Cascade.convertTo`), the `~140`-entry function table (`ExpressionFactory.FACTORY_MAP`), and the operators-as-functions mapping are all JOSM-specific and must be re-implemented. There is no crate for these. A handful of leaf functions can reuse Rust std/crates (`crc32fast` for `CRC32_checksum`, `urlencoding` for `URL_encode`/`URL_decode`, `regex` for `replace`/`split`), but the orchestration is hand-written.

---

## 5. Semantic traps (concrete, with evidence)

### 5.1 Regex ASCII vs Unicode, and property names

Covered in §4.3. The actionable items: (a) `\d` must be ASCII `[0-9]` to match Java; (b) translate `\p{…}` names; (c) handle `(?i)` and reject/translate `(?U)`,`(?d)`; (d) match semantics: `=~`/`!~` use **`find()` (substring)**, while `regexp_test` uses **full `matches()`** — anchors `^`/`$` behave accordingly (`ConditionFactory.java:183`, `Functions.java:891-909`). `=~` vs `regexp_test` are *not* interchangeable.

### 5.2 No specificity — source order is the cascade

See §2.7. A port must reproduce source-order application, and must index rules so candidates come back in `declaration.idx` order (`MapCSSRuleIndex.java:155`). The `set`-class chaining in the shipped rules depends on it.

### 5.3 Error message exact strings

- Messages are `tr(...)` (MessageFormat): `{0}`/`{1}` positional, `''` = literal apostrophe, and MessageFormat's quoting rules apply (a lone `'` in a message would be a parse hazard — JOSM escapes them as `''`, e.g. `deprecated.mapcss:326`).
- `{N.key}`/`{N.value}`/`{N.tag}` placeholders resolve against the matched selector's conditions (0-based), and `insertArguments` additionally strips a leading `^(` / trailing `)$` from the inserted value (`PlaceholderExpression.java:65`).
- The **English** message (post-`tr`, post-placeholder) is embedded in the ignore key `"3000_" + message` (`TestError.java:461-470`), so message strings are part of observable identity and must match exactly.

### 5.4 Numeric comparison types

- Condition operators `>`/`>=`/`<`/`<=` parse **both** sides with `Float.parseFloat` and compare with `Float.compare` — i.e. **32-bit float** (`ConditionFactory.java:216-230`). A value that isn't a float ⇒ the comparison is `false` (not an error). `NEQ`/`NREGEX` are negated ops, so `eval(nullValue)` returns the negated result (`ConditionFactory.java:247-252`).
- Expression-level `greater`/`less`/`greater_equal`/`less_equal` also use `float.class` conversion (`ExpressionFactory.java:288-304`). Arithmetic `plus`/`minus`/`times`/`divided_by`/`mod` use `double` for the numeric ops but `mod` is `float` (`Functions.java:85-127`).
- Implication for Rust: use **`f32`** for condition comparisons and the relational operators to reproduce `Float.parseFloat`/`Float.compare` edge behavior (e.g. `-0.0`, `NaN`, overflow to `Infinity`). Using `f64` would diverge.

### 5.5 Tag-key normalization

- Tag keys are matched **case-sensitively and are never normalized** (no lowercasing, no trimming). `SimpleKeyValueCondition` interns the key but keeps case (`ConditionFactory.java:275-278`); `=` is documented case-sensitive [S3]. Do **not** fold case or strip `name:xx` prefixes — JOSM doesn't.
- The **only** case-foldings in the system: pseudo-class names (`ConditionFactory.clean` lowercases and strips `-`/`_`, `ConditionFactory.java:960-963`), and the `?`/`?!` truth checks, which lowercase the value before comparing (`OsmUtils.getOsmBoolean`, `OsmUtils.java:47-53`; true=`true/yes/1/on`, false=`false/no/0/off` — `OsmUtils.java:90-123`).
- `ONE_OF` (`~=`) splits on `\s*;\s*` (trims spaces around `;`) but otherwise compares exactly, case-sensitively.

### 5.6 Additional traps worth recording

- **`area` base** matches unclosed ways too, and matches a relation only if it is a multipolygon (`Selector.java:783-809`). `:closed` ≠ `area`; the validator uses `:closed` to exclude unclosed ways.
- **Key regex index optimization**: `createKeyCondition` rewrites a plain `[A-Za-z0-9:_-]+` regex to a substring `KeyMatchType.ANY_CONTAINS`, and `^…`/`…$` forms to start/end-with (`ConditionFactory.java:108-121`). This is a *behavior-preserving* optimization, but `asTag`/`{N.key}` placeholder resolution differs for regex-key conditions (the matched key is the first key satisfying the predicate, or the regex string if none — `ConditionFactory.java:598-613`, `660-664`).
- **Error recovery**: the parser skips to the next `}` on error and logs the error rather than aborting the whole file (`MapCSSParser.jj:553-564`, `1153-1179`). A port must degrade per-rule, not per-file, to match JOSM's behavior with imperfect third-party rules.
- **`Meta` rules** are dropped for the validator (`MapCSSStyleSource.java:422-424`); `meta { … }` blocks should parse but produce no checks.
- **`throwOther`/info rules** are skipped unless "other" severity is enabled (or the rule also sets a class), both at index build and at execution (`MapCSSTagChecker.java:144-155`, `224-250`).
- **Dedup**: `addIfNotSimilar` drops a new error if it is `isSimilar` to an existing one and has ≥2 primitives (`MapCSSTagChecker.java:218-222`; `TestError.isSimilar` `TestError.java:654-661`).
- **`tr` vs `insertArguments` order**: `tr` (MessageFormat `{0}`) runs first during `getMessage`; `insertArguments` (`{N.key}`) runs second. Reproduce that order exactly.
- **Float→string formatting**: message placeholders and `fixAdd` values ultimately render floats via `String.valueOf(Float)` / `Float.toString`; to match bytes, use a Java-compatible float formatter (see the existing GLOSSARY trap note).

---

## 6. Port scope (what "the validator" pulls in)

A faithful MapCSS validator port is not just a parser. The minimum dependency surface, in port order:

1. **OSM model** (`data/osm`): `Node`/`Way`/`Relation`/`Tagged`/`DataSet`, `isMultipolygon`, `isClosed`, `getReferrers`, spatial search (`searchNodes/searchWays/searchRelations`), `OsmUtils` (`isTrue`/`isFalse`, `splitMultipleValues`, `createPrimitive`, `getLayer`). *(Wave 2 in MAP.md.)*
2. **Geometry** (`tools/Geometry`): polygon intersection for `∈/⊆/⊇/⧉`, `MultipolygonCache` / `MultipolygonBuilder`. *(Required only if the spatial combinators are in scope; they are used by `combinations.mapcss`, `geometry.mapcss`.)*
3. **MapCSS parser + selector/condition/expression engine** (`gui/mappaint/mapcss/*` — the headless parser, per MAP.md Wave 4).
4. **Validation model** (`data/validation`): `Severity`, `TestError` (message/ignore semantics), `Test`/`OsmValidator` harness.
5. **Territories** (`tools/Territories`) for `inside`/`outside`/`:righthandtraffic`.
6. **i18n** (`I18n.tr` → MessageFormat) for `tr(...)` in messages.

Everything else (mappaint rendering, `StyleSource` layers, `setting`/`settings`/`canvas`, `@import`, `prop` rendering properties) can be stubbed or omitted for the validator; only the grammar productions must still accept and skip them.

---

### Sources

- [S1] MapCSS/0.2 — https://wiki.openstreetmap.org/wiki/MapCSS/0.2 (selectors/types/tests/combinators, order of application; `https://www.mapcss.org/` unreachable at research time).
- [S2] MapCSS/0.2/eval — https://wiki.openstreetmap.org/wiki/MapCSS/0.2/eval (data types, operators, function tables).
- [S3] JOSM MapCSS Implementation — https://josm.openstreetmap.de/wiki/Help/Styles/MapCSSImplementation (condition operators, `*` deref, truth tests, parent/child/link/spatial selectors, pseudo-classes, `@supports`).
- [S4] Java reference — `MapCSSParser.jj`, `Selector.java`, `ConditionFactory.java`, `ExpressionFactory.java`, `Functions.java`, `Instruction.java`, `Declaration.java`, `Subpart.java`, `PlaceholderExpression.java`, `LiteralExpression.java`, `MapCSSRule.java`, `MapCSSRuleIndex.java`, `MapCSSStyleSource.java`, `Cascade.java`, `Environment.java`, `MapCSSTagChecker.java`, `MapCSSTagCheckerRule.java`, `MapCSSTagCheckerAsserts.java`, `MapCSSTagCheckerFixCommand.java`, `Test.java`, `TestError.java`, `OsmValidator.java`, `Severity.java`, `OsmUtils.java`.
- [S5] Rule data — `resources/data/validator/*.mapcss` (esp. `deprecated.mapcss`, `numeric.mapcss`, `combinations.mapcss`, `wikipedia.mapcss`, `unnecessary.mapcss`, `highway.mapcss`, `territories.mapcss`).
