# Research — opening_hours parsing / validation

**Topic:** which Rust crate reproduces JOSM's `opening_hours` validator output.
**Fit:** `none` — no Rust crate reproduces JOSM's validator; hand-port the Java grammar.
**Date:** 2026-12-04

Primary sources used (cited inline):
- JOSM `OpeningHourTest.java` and its unit test `OpeningHourTestTest.java` (this repo).
- Java library `ch.poole:OpeningHoursParser` 0.29.0 — grammar `OpeningHoursParser.jj`, `Messages.properties`, `OpeningHoursParseException.java`, `I18n.java`, `Util.java` (extracted from the downloaded `sources.jar`), and its README at https://github.com/simonpoole/OpeningHoursParser.
- Rust `opening-hours` 2.1.6 / `opening-hours-syntax` 2.1.6 — docs.rs, `grammar.pest`, `parser.rs`, `error.rs`, `warning.rs` at https://github.com/remi-dupre/opening-hours-rs.
- The reference JS implementation/evaluation tool: https://github.com/opening-hours/opening_hours.js and https://openingh.openstreetmap.de/evaluation_tool/.
- OSM spec: https://wiki.openstreetmap.org/wiki/Key:opening_hours and https://wiki.openstreetmap.org/wiki/Key:opening_hours/specification.

---

## 1. What JOSM does

JOSM's validator test is `org.openstreetmap.josm.data.validation.tests.OpeningHourTest`
(`src/org/openstreetmap/josm/data/validation/tests/OpeningHourTest.java`). It checks the keys
`opening_hours`, `collection_times`, `service_times`, plus `opening_hours:covid19`
(only when its value is not one of `same`, `restricted`, `open`, `off`).

It does **not** evaluate opening hours (no "is it open now"). It only **parses/validates** the
syntax, delegating to the Java library `ch.poole:OpeningHoursParser` (0.29.0). The exact flow in
`checkOpeningHourSyntax`:

1. Skip empty values.
2. `I18n.setLocale(locale)` — the *error messages* are localized (20+ `Messages_*.properties`
   files; the English source `Messages.properties` has 28 keys).
3. Parse non-strict by default: `new OpeningHoursParser(new StringReader(value)).rules(strict, false)`
   where `strict` comes from a validator pref (`validator.OpeningHourTest.strict`, default `false`)
   and the second arg `strictTime=false` means "earlier-than-start endings are fixed silently".
4. Compute `prettifiedValue = Util.rulesToOpeningHoursString(rules)` — a **round-trip re-serialization**
   of the parse tree (fixes case, leading zeros, separators, weekdays). If non-strict and the value
   differs from the prettified value, it parses again in **strict** mode purely to obtain a richer
   message.
5. On `OpeningHoursParseException`: emit **one** `TestError` with
   - severity `Severity.WARNING`,
   - error code `2901`,
   - message = the **distinct**, `"; "`-joined `getMessage()` of every sub-exception
     (`e.getExceptions().stream().map(...).distinct().collect(joining("; "))`), prefixed with the
     test title "Opening hours syntax".
6. If the parse succeeds but `value != prettifiedValue` (and "other severity" checks are enabled, a
   separate pref `PREF_OTHER` / `PREF_OTHER_UPLOAD`): emit `Severity.OTHER` with message
   `"{0} value can be prettified"` and an auto-fix (`ChangePropertyCommand`) to the prettified value.

Concrete expected outputs from `test/unit/.../OpeningHourTestTest.java`:

| input | severity | message / fix |
|---|---|---|
| `24/7`, `Mo-Fr 08:30-20:00`, `Mo-Fr sunrise-sunset`, `PH Su 10:00-12:00`, `SH Mo-Fr 09:33-15:35`, `PH open "always open on public holidays"` | — | valid (empty) |
| `Mo-Tue` | WARNING | `Three character weekday at line 1, column 6`; fix → `Mo-Tu` |
| `Sa-Su 10.00-20.00` | WARNING | `Invalid minutes at line 1, column 12; Invalid minutes at line 1, column 17`; fix → `Sa-Su 10:00-20:00` |
| `Mo,Tu 04-17` | WARNING | `Hours without minutes` |
| `badtext` | WARNING | `Encountered:  <UNEXPECTED_CHAR> "b " at line 0, column 0\nWas expecting: <EOF>` |
| `9:00-18:00` | OTHER | fix → `09:00-18:00` |
| `Su 10:00`, `Su 09:30; We 19:30`, `Mo-Fr 13:30,17:45,19:00; Sa 15:00; Su 11:00` | — | valid (**points in time**) |

Note two properties that matter a lot for a Rust port:
- **Points in time are valid.** JOSM accepts `Su 10:00` / `Mo-Sa 09:00` (used by `service_times`,
  `collection_times`). The Java grammar's `timespan()` allows a bare start time with no `-`/`+`.
- **Multi-error accumulation.** The parser keeps parsing after the first failure (recursive
  `error_skip` on `,` `;` `||` boundaries) and returns *all* issues via `getExceptions()`, so a
  single tag can produce several `; `-separated messages.

### The Java grammar's accepted syntax and its strict/non-strict split

From `OpeningHoursParser.jj` (JavaCC, `IGNORE_CASE=true`, semantic lookahead) and the project README
(https://github.com/simonpoole/OpeningHoursParser):

Common to all modes (deviations from the spec): case-insensitive; optional leading zeros in times;
EN DASH/EM DASH as hyphen; several unicode whitespace chars ignored.

**Non-strict additionally accepts:** three-letter weekdays (`Mon`), German two-letter weekdays
(`Di`,`Mi`,`Do`,`So`), single `0` minutes, optional minutes, `.` and `h` minute separators, `AM`/`PM`
(and `a.m.`/`p.m.`), holidays in weekday ranges, superfluous `:` after weekday range, `24/7` with
year/week/date selectors (corrected to `00:00-24:00`), single-digit month days (`Jan 1`), lists of
month days (`Jan 1,4,5`), `" to "`/`" a "`/`" à "`/`" до "`/`" bis "` as range separators, and date
ranges without a month day (corrected, e.g. `Jan - Feb 15` → `Jan 1 - Feb 15`).

**Strict mode** rejects those and throws the specific localized messages in `Messages.properties`
(`invalid_minutes`, `invalid_week_day_three`, `invalid_week_day_german`, `hours_without_minutes`,
`to_instead_of_dash`, `earlier_than_time`, `holiday_in_weekday_range`, `24_7_with_other_selectors`,
`missing_month`, `missing_day_in_range`, …).

The README reports the parser accepts 91% of 161,265 unique test strings (non-strict) and 99.1% of
the ~3.4M real-world `opening_hours` values.

---

## 2. Candidate crate fit — `opening-hours` / `opening-hours-syntax`

The candidate is `opening-hours` 2.1.6 (crates.io), with the parse-only companion
`opening-hours-syntax` 2.1.6 (https://docs.rs/opening-hours/latest/opening_hours/,
https://docs.rs/opening-hours-syntax/latest/opening_hours_syntax/).

What it is: a **parser + evaluator**. `OpeningHours::parse(&str) -> Result<OpeningHours, Error>`
(`FromStr`), plus `state()`, `next_change()`, `schedule_at()`, iterators, and `normalize()`
(https://docs.rs/opening-hours/latest/opening_hours/struct.OpeningHours.html). `opening-hours-syntax`
exposes `parse()` and a `Parser` with a warning callback. The syntax is a **single relaxed pest
grammar** (`opening-hours-syntax/src/grammar.pest`); the crate README states it deliberately
"tries to fit with the real world data while remaining as close as possible to the core
specification".

What the grammar accepts (case-insensitive `^"…"` for weekdays/months/events/modifiers):
`24/7` (only as a standalone rule), weekday ranges with `[nth]` and `±n days`, `PH`/`SH`, `easter`,
`dawn`/`sunrise`/`sunset`/`dusk` (with `(event±hh:mm)`), monthday/month/week/year ranges, `;`/`,`/`||`
separators, comments `"…"`, `+` open end, extended times `00:00`–`48:00`, `/interval` repetition.

Its error/warning model (`error.rs`, `warning.rs`):
- `Error` = `Syntax(Box<pest::error::Error<Rule>>)` (pest's generic "expected … at line/column"
  message) | `Unsupported(&str)` | `Overflow{..}` | `InvalidExtendedTime{..}` |
  `InvertedYearRange{..}` | `InvertedWeekRange{..}` | `GrammarUnexpectedToken` | `GrammarLogic`.
- `Warning` = only `ShouldBeCapitalized` / `ShouldBeLowercase` (delivered through an optional
  callback; ignored by default).

### Where it diverges from JOSM (each point verified against the sources)

1. **No strict/non-strict mode.** One relaxed grammar, no two-phase parse, no
   "prettified-then-reparse-strict" logic. JOSM's strict-mode pref and its distinct strict messages
   cannot be expressed. (grammar.pest has no mode parameter; `Parser` only takes a warning handler.)

2. **Error messages do not match.** Rust yields pest's positional "expected …" text or the short enum
   `Display` strings (`"using an unsupported feature: point in time"`, `"Inverted year ranges are
   ambiguous, do you mean '…'?"`, …). JOSM yields localized semantic messages with line/column
   ("Invalid minutes at line 1, column 12", "Hours without minutes", "Three character weekday …",
   "Encountered: … Was expecting: …"). The message strings and their aggregation are a byte-level
   part of the `validate` CLI output (ADR-004).

3. **Single-error, not multi-error.** pest stops at the first failure; `Parser::parse` returns one
   `Error`. JOSM/Java collects every issue across `,`/`;`/`||` boundaries and joins them.

4. **Points in time are rejected.** `build_timespan` returns `Err(Error::Unsupported("point in
   time"))` when there is no `-`/`+` after the start time (`parser.rs`). JOSM accepts `Su 10:00`,
   `Su 09:30; We 19:30`, `Mo-Fr 13:30,17:45,19:00; …` — this alone breaks `service_times` and
   `collection_times` validation.

5. **`24/7` is standalone-only.** In the Rust grammar `always_open` is a separate
   `selector_sequence` alternative; `Mo 24/7` fails to parse, whereas Java non-strict corrects it to
   `Mo 00:00-24:00`.

6. **A set of Java non-strict extensions are absent in Rust:** `AM`/`PM` (and `a.m.`/`p.m.`), the
   `" to "`/`" a "`/`" à "`/`" до "`/`" bis "` range separators, `.` and `h` as minute separators,
   three-letter weekdays (`Mon`), and German two-letter weekdays (`Di`/`Mi`/`Do`/`So`). None appear
   in `grammar.pest`.

7. **Case handling differs in detail.** Java is fully case-insensitive everywhere. The Rust grammar
   makes `PH`, `SH`, `week`, `day` **case-sensitive** (only weekdays/months/events/modifiers use the
   case-insensitive `^` modifier), and it emits capitalization *warnings* for lowercase/case-wrong
   literals instead of silently normalizing.

8. **No locale for messages.** Rust `Error`/`Warning` `Display` strings are hard-coded English. The
   crate's `localization` module is for *evaluation* (timezone, country/auto-country, sun events, the
   embedded nager holiday database) — not for translating validation messages. JOSM localizes error
   messages via `I18n` across 20+ languages.

9. **`normalize()` ≠ prettify.** Rust `normalize()` is a *semantic* canonicalization that can change
   meaning-preserving structure (`24/7 ; Su closed` → `Mo-Sa`, `Mo-Su 00:00-24:00` → `24/7`). JOSM's
   `rulesToOpeningHoursString` is a faithful round-trip re-serialization (case/zeros/separators only)
   whose output drives the OTHER-severity "… can be prettified" auto-fix. Substituting `normalize()`
   would produce wrong fix suggestions.

10. **`PH`/`SH` data.** The Java parser treats `PH`/`SH` as pure tokens (no holiday data). The Rust
    `opening-hours` crate additionally embeds a nager public-holiday database + auto-country for
    *evaluation* — a superset, irrelevant to syntax validation, but a much larger dependency surface
    than the task needs.

Net: the crate is a fine *evaluator*, and its accepted-syntax overlap with the OSM spec is broad, but
it is **not** a drop-in for JOSM's validator. The concrete gaps that matter for ADR-004 byte-for-byte
equivalence are #2 (messages), #3 (multi-error), #4 (points in time), #1 (strict mode), and #9
(prettify/fix).

---

## 3. Recommendation

**Hand-port the Java parser grammar to Rust.** Do not use `opening-hours`/`opening-hours-syntax` for
the validator.

Rationale:
- The validator's observable behavior is the *exact* message/severity/fix triple (ADR-004 requires
  byte-for-byte equivalence on deterministic output, including `validate` stdout). The only way to
  hit that is to reproduce the Java grammar's semantics: its strict/non-strict split, its error
  message keys, its multi-error accumulation, and its `rulesToOpeningHoursString` round-trip.
- The grammar is small and self-contained: `OpeningHoursParser.jj` (~1,560 lines, JavaCC) plus a
  28-key `Messages.properties` and the trivial `Util`/`Rule`/`*` model classes. Its upstream README
  says the specification is "reasonably stable" and activity is low. This is a very tractable
  hand-port (recursive-descent or pest), and the JavaCC grammar doubles as the acceptance spec.
- The Java library itself is already a port of the older `opening_hours.js` grammar (JOSM `@since
  6370 (using opening_hours.js), 15978 (using OpeningHoursParser)`); the reference JS library and its
  evaluation tool remain useful as cross-checks for grammar edge cases, but the Java grammar is the
  ground truth for JOSM's *output*.

**Rejected alternatives**
- *Use `opening-hours` for accept/reject only*: fails ADR-004 (messages), and breaks
  `service_times`/`collection_times` (points in time rejected) — a real functional regression, not
  just cosmetic.
- *Wrap/call the Java library (JNI/JVM subprocess)*: violates ADR-001/ADR-005 (pure-Rust app, no
  Java runtime) and the "no runtime deps" spirit; the jar is Java-only with no Rust binding.

**Keep `opening-hours` in mind only for a future, separate feature** — if we later add opening_hours
*evaluation* (current state / next change), the crate is the natural choice; JOSM today does not
evaluate, it only validates.

---

## 4. Semantic traps (checklist for the port)

- **Strict vs partial validation.** JOSM validates in **non-strict** mode by default and only
  re-parses **strict** to enrich the message. A port that always parses strict (or that uses a single
  strict grammar) will reject values JOSM accepts (`Mon 09:00`, `Di-Fr 10.00-18.00`, `10-18`,
  `5.00 p.m-11.00 p.m`, `Mo 24/7`, `Jan 1-5 09:00-17:00`) and produce the wrong severity. Port both
  modes.
- **Points in time.** `opening_hours` rejects `Su 10:00` as `Unsupported("point in time")`; the Java
  `timespan()` accepts a bare start time. Needed for `service_times`/`collection_times`. This is the
  single most likely functional bug if the crate were substituted.
- **Error-message catalog.** Reproduce the 28 `Messages.properties` keys and the
  `Encountered … / Was expecting …` token framing, the `at line L, column C` suffix, and the
  `"; "`-joined `distinct` aggregation — including localization via `Messages_<lang>.properties`
  (JOSM uses `Locale.getDefault()`). Rust has no equivalent catalog; the port must carry its own.
- **Multi-error accumulation.** Java continues past `,`/`;`/`||` after an error and returns *all*
  issues. A naive single-error parser will under-report (`Mon-Thu 12-18` → three messages in JOSM:
  `Three character weekday …; Three character weekday …; Hours without minutes`).
- **AM/PM semantics.** Java's `time()` has the idiosyncratic 12/24-hour handling documented in the
  grammar (12:01pm–12:59pm are 24h, 13:00pm treated as 24h typo, 12:00am = 00:00, …). Reproduce it
  exactly or times will shift.
- **`PH`/`SH`/holiday data.** For *validation* there is no holiday dataset: `PH`/`SH` are just tokens
  (the Java grammar even stores them as enum values). Do not pull the nager database into the
  validator. (If evaluation is added later, holiday data becomes relevant and locale/country matters.)
- **Locale-specific rules.** Java's `IGNORE_CASE` accepts any case and its non-strict mode accepts
  German weekday abbreviations; JOSM's messages themselves are localized. The port must decide which
  of these are "syntax acceptance" vs "message language" and keep them separate from evaluation
  locale (timezone/country), which the Rust crate conflates under `localization`.
- **Prettify vs normalize.** The OTHER-severity fix suggestion is a *round-trip* (case/zero/separator
  normalization), not a semantic canonicalization. Reusing a `normalize()`-style transform would
  generate wrong fixes (e.g. rewriting `24/7 ; Su closed`).
- **`24/7` with selectors, `to` instead of `-`, holiday-in-weekday-range.** These have dedicated
  strict-only messages in Java; the port must keep them (Java: `24_7_with_other_selectors`,
  `to_instead_of_dash`, `holiday_in_weekday_range`) and their non-strict silent corrections.
