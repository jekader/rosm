# Tagging presets: coverage audit

Snapshot 2026-12-16, branch `master`. This is the audit behind item 99
("start porting JOSM presets for all sorts of tagging") and item 135 stages 1
to 4: what the embedded catalogue contains, what the reader does with it, and
what is honestly not ported. Stage 1 ported matching and form widgets; stage 2
ported the menu structure, ranked selector, multi-selection form state and the
preset preferences; stage 3 ported region semantics, template context
switches, preset name templates, the relation-role applicability exception and
JOSM's interleaved menu sorting; stage 4 ported JOSM's preset localization
(contexts, `MessageFormat` quoting and the bundled `.lang` translations).

## Reference

| | |
| --- | --- |
| Upstream checkout | `/home/jekader/code/josm` (JOSM git) |
| Checkout HEAD | `9d1eeca9f942d825021bb8fe617ffb650dcff0b6` (2026-12-02) |
| `defaultpresets.xml` commit | `bd30194b1f0610fe86730a3e5698eee87d3e4238` (2026-11-18) |
| Reference file | `/home/jekader/code/josm/resources/data/defaultpresets.xml` |
| Embedded copy | `rust/resources/data/defaultpresets.xml` |
| md5 (both) | `7982f05cc9b56688e66c39d7730e648c` |
| Size | 661,349 bytes |

The task named `/home/jekader/code/josm/data/defaultpresets.xml`; the actual
upstream path is `resources/data/defaultpresets.xml` and that is what was
compared. The embedded copy is **byte-identical** to the reference, so there
was nothing to refresh: before and after counts are the same (914 items).

## Method

`cargo run --example preset_audit -p rosm-core -- <reference.xml>` parses both
documents with the same reader and prints the tables below. It also scans the
raw XML for `<item ` start tags and element names, independently of the
reader, so a silently dropped item or an unknown element shows up as a
mismatch. The permanent tests in `rosm-core/src/preset_xml.rs`
(`the_full_catalogue_keeps_every_upstream_item`,
`the_full_catalogue_only_uses_elements_the_reader_understands`,
`the_full_catalogue_keeps_the_stage_one_attributes`) keep those invariants
checked without the external checkout, plus focused tests for each form
semantic.

## Counts

| Metric | Embedded | Reference |
| --- | ---: | ---: |
| raw `<item ` start tags | 914 | 914 |
| parsed presets (`PresetItem`) | 914 | 914 |
| distinct group paths | 67 | 67 |
| fields (after chunk expansion) | 7,508 | 7,508 |
| fixed `<key>` tags | 1,008 | 1,008 |
| relation roles | 157 | 157 |
| preset links | 987 | 987 |
| help links | 915 | 915 |
| groups | 73 | 73 |
| menu separators | 97 | 97 |
| parse warnings | 0 | 0 |

Items upstream but missing here: **0**. Items here but not upstream: **0**.
Presets with differing fields or fixed tags: **0** (the two documents are the
same bytes).

Field widgets after expansion: 2,542 combo, 2,143 text, 994 check, 1,122
space/separator, 119 label, 34 multiselect, 143 checkgroup and 411 optional.
The field count includes the checkgroup and optional wrapper fields that the
reader now represents explicitly (6,954 widgets + 143 + 411 = 7,508; the 994
checks include the 692 nested inside check groups).

Element names used by the catalogue and understood by the reader: `presets`,
`group`, `item`, `chunk`, `reference`, `separator`, `key`, `text`, `combo`,
`multiselect`, `check`, `checkgroup`, `optional`, `roles`, `role`, `space`,
`label`, `link`, `preset_link`, `list_entry`. No unsupported element occurs.

## What is not ported

### Field types

JOSM's preset schema has no number, URL or colour widget: those are ordinary
`<text>` fields (a URL is text, a colour is text). The complete JOSM widget set
is text, combo, multiselect, check, checkgroup, optional, space, separator,
item_separator, label, link, preset_link and roles. Everything present in the
catalogue is implemented, and `<item_separator>` is mapped like `<space>`.
Menu `<separator>` entries (97) are kept as menu structure in
`PresetCatalog::separators`, together with the group metadata
(`PresetCatalog::groups`: 73 groups with their icons and name contexts); they
are not presets and never appear in the form.

### Preset sources upstream ships

The checkout ships exactly one preset source: the internal
`defaultpresets.xml` (`PresetPrefHelper.getDefault`). The "community" and
"internal" preset sets in JOSM's preferences are downloaded from the JOSM wiki
through the preset source list; they are not in the checkout and are not
vendored here. Custom files are covered by the `ROSM_PRESETS_DIR` directory
(see below), which accepts any JOSM-format preset XML.

### Tagging semantics that differ

Stages 1-4 ported every preset-reader semantic the catalogue uses: matching
(including `match_expression`), all widgets, regions, the menu structure and
ranked selector, multi-selection form state, preset preferences, links,
template context switches, name templates and localization. The detailed
bullets below are the port record. What still differs in a visible way:

| Area | JOSM | ROSM today |
| --- | --- | --- |
| Preset link labels | a run of `<preset_link>`s gets one "Edit also …" heading and each link shows the target preset's localized name | each preset link shows its own `text` (localized); a `<link>` without text now shows the translated "More information about this feature" like JOSM |
| Translation availability for custom presets | any string in JOSM's catalog translates, including strings only custom presets use | the bundled preset tables are filtered to the embedded catalogue and the preset UI strings, so a custom preset string translates only when the same key also occurs there or in the UI catalog |
| `special:localname` locale chain | tries the running locale's full chain (`name:de_DE`, `name:de`, ...) | tries the shipped language's chain (`name:de`, `name:pt_BR` then `name:pt`, the Chinese `zh-Hans`/`zh-Hant` variants) and then `name`; the shipped languages carry no country of their own |

Hebrew is not a difference: JOSM also has no `he.lang`, so both show preset
content in English there; ROSM's Hebrew UI catalog stays complete.

Ported in this round:

- **`match_expression`** is compiled with the core search parser and evaluated
  with the `<key>` conditions by `PresetItem::matches_tags`, so the GUI search,
  preset applicability, relation role matching and the validator tag checker
  all agree. The three catalogue items (Power Plant, Power Generator, Route
  Network) are tested, and primitive-only search terms (`type:`, `id:`, ...)
  never match a bare tag map, like JOSM's `Match.match(Tagged)`.
- **`<optional>`** is a heading: JOSM's `Optional.addToPanel` only adds a label
  ("Optional Attributes:" by default) and does not disable the following
  fields, so ROSM renders the heading and keeps the nested fields ordinary.
- **`<checkgroup columns="N">`** keeps its checks nested, lays them out in an
  `N`-column grid with placeholder cells, applies every check, and matches as
  "any check matches" while ignoring inner negative results (JOSM's
  `CheckGroup.matches`).
- **Text fields**: `length`, `default`, `multiline`, `auto_increment` buttons
  with the session-wide selected step, `alternative_autocomplete_keys`,
  `use_last_as_default` (`false`/`true`/`force`) with JOSM's last-value map,
  `match`, `regions`, `text_context`, and JOSM's whitespace normalization on
  apply. `delete_if_empty` is preserved, but JOSM's reader never reads it: an
  empty field value removes the tag on apply anyway, which ROSM now does too.
- **Combo / multiselect**: `values_from` (`java.util.Locale#getISOCountries`
  returns the exact 249-code Java list; an unknown source is reported and
  `values` is used), `values_sort` (JOSM default true, alphanumeric order of
  the display text), `values_searchable` (display text included in preset
  search), `length`/`rows`, `values_no_i18n`, `use_last_as_default`, editable
  combos (JOSM default true), and `<list_entry>` `display_value`,
  `short_description`, `icon`, `icon_size` and per-entry `regions`.
  `<list_entry>`s reached through a `<reference>` inside a combo/multiselect
  now expand too (previously the power source entries were dropped).
- **Check / label**: `disable_off`, `icon`, `match`, `regions`,
  `text_context`, the default-off state (`value_off`, not unset) and
  `<label icon icon_size>`. A check writes its on or off value; only the unset
  state removes the key, like JOSM's QuadStateCheckBox.
- **Preset metadata**: `name_context` is stored and used for the localized name
  and `preset_name_label` drives the form heading (icon and name, like JOSM).
- **Menu structure**: group icons and `name_context`, and every menu
  `<separator>` with its group and position, are kept in document order.
- **Preset selector ranking**: JOSM's classification is ported
  (`PresetCatalog::ranked_search`): name match 300, group match 200, tag match
  100 (only with *Search in tags*), favorite boost 300 decaying by one per
  selection, empty-query behaviour, punctuation/whitespace splitting,
  de-accented simplified matching over names, group names, keys,
  `values_searchable` display values, fixed tag values and role keys, and the
  `group/name` query form.
- **Search dialog**: flat ranked result list with icons, *Show only applicable
  to selection* (enabled only with a selection) and *Search in tags*
  checkboxes persisted with JOSM's defaults, Enter/Select/double-click apply
  (form or direct), Cancel closes, warnings and skipped counts stay visible.
- **Multi-selection form**: `PresetUsage` and `PresetFieldValue` mirror
  `KeyedItem.Usage`/`determineTextUsage`/`determineBooleanUsage` and JOSM's
  initial values: a shared value is shown, differing values show
  `<different>`, a check can be partial, the combo offers the existing distinct
  values, the multiselect hints at partially present values, and untouched
  fields are not applied. The apply path writes only changed fields (plus
  fixed `<key>` tags) and filters each primitive like
  `ChangePropertyCommand`, in one undo step.
- **Preferences**: *Fill default values for tagged primitives*,
  *Sort the Presets menu*, *Search in tags* and *Show only applicable to
  selection* are in Preferences → Presets and persist under `[presets]` with
  JOSM's keys (`taggingpreset.fill-default-for-tagged-primitives`,
  `taggingpreset.sortvalues`, `taggingpreset.dialog.search-in-tags`,
  `taggingpreset.dialog.only-applicable-to-selection`).
- **`<link href>`** is stored next to the wiki link (both resolved to URLs),
  and **`value_template`** is parsed and evaluated for the tag-map subset.
- **Regions.** `regions`/`exclude_regions` are applied exactly where JOSM
  applies them: the preset TagChecker. It checks a preset's own or
  group-inherited regions (`TaggingPreset.regions()` walks the group chain;
  `exclude_regions` is never inherited), `<key>` elements, text/combo/
  multiselect/check fields, checkgroup checks and combo/multiselect
  `<list_entry>`s, with way/relation members considered when the primitive
  center is outside (JOSM's `primitiveInRegions`; an incomplete relation is
  assumed to be inside). A JOSM audit found regions in no other preset path:
  the preset selector and form do not filter by region, and the only other
  users are the Addresses obsolete-relation country filter (ROSM's Addresses
  port documents it as not ported) and MapCSS `inside()`/`outside()` (ROSM's
  MapCSS keeps its own territory lookup). ROSM's `Territories` reads both
  `ISO3166-1:alpha2` and `ISO3166-2` from the embedded `boundaries.osm`, so
  subdivision codes such as `AU-ACT` or `NL-SX` resolve like JOSM's
  `GeoPropertyIndex` lookup.
- **Template context switches.** `!{ search 'text' }` is parsed with JOSM's
  `parent()`/`child()` set grammar (`&`, `|`, nesting, unary operands), and
  evaluated over a bounded primitive snapshot when a template has a real
  primitive context: preset name templates always, value templates only for a
  one-primitive selection. The special variables `id` and `localname` read the
  primitive; `localname` follows JOSM's `getLocalName` (`name:<language>`
  variants of the current language, then `name`). Without
  a primitive the switch renders nothing, preserving the Stage 2 subset.
- **Preset name templates.** `name_template` and `name_template_filter` on
  `<item>` are parsed and ported from `TaggingPresetNameTemplateList`: the
  first preset whose type matches, whose filter matches (or whose own tag
  conditions match without a filter), renders the primitive's display name in
  the OSM data tree, the relation member table, the object history header and
  the merge/conflict header. JOSM uses it in every `DefaultNameFormatter` list,
  which these are.
- **Relation-role applicability.** The *Show only applicable to selection*
  filter now matches `TaggingPresetSelector.filterItems`: when the selection's
  types do not all fit, a relation preset with roles stays available if a
  selected primitive matches one role's `member_expression`, so a new relation
  can be created from a member.
- **Menu interleaving.** `TaggingPresetMenu.sortMenu` sorts child group
  submenus and preset entries together in one alphanumeric order per
  separator-delimited segment (the ROSM menu previously sorted groups after
  items); separators keep their document position.

### Localization (Stage 4)

JOSM has one translation catalog; preset strings are looked up with `tr(text)`
(plain key) or `trc(context, text)` (key `_:<context>\n<text>`). A contextual
miss returns the English text, never the plain key. Preset-provided text is
first passed through `fixPresetString` (each `'` becomes `''`) in
`TaggingPreset.getLocaleName` and `TaggingPresetItem.getLocaleText`, then the
result goes through `MessageFormat`, which turns `''` back into `'` and, for
`trc` (which always passes one null argument), `{0}` into `null`. ROSM ports
that pipeline in `Language::preset_t`/`preset_trc`; the tests cover quotes,
the null placeholder and the context-only fallback.

ROSM keeps two catalogs so the GUI catalogs' coverage contract is untouched:
`lang/<code>.lang` for the interface (unchanged) and `lang/presets/<code>.lang`
for preset content, generated by:

```sh
cargo run --manifest-path tools/josm-translations/Cargo.toml -- presets \
    --josm ../../../josm/resources/data \
    --presets ../resources/data/defaultpresets.xml \
    --out lang/presets --report lang/presets/COVERAGE.md \
    --langs de,fr,es,nl,it,pt_BR,ru,ar,zh_CN,zh_TW,ja,he
```

(from `rust/gui`). The tool parses the embedded catalogue with the same reader
as the GUI, asks it for every catalog lookup (`translatable_strings`), pairs
JOSM's `en.lang` with each `<code>.lang` positionally (first occurrence of a
duplicate key wins, like JOSM's loader) and writes only translated entries. The
tables are `include_str!` assets parsed lazily: one self-contained binary with
no runtime dependency on the JOSM tree. The eleven shipped JOSM languages
cover 81% (Japanese) to 98% (Simplified Chinese) of the preset strings; the
per-language numbers are in `lang/presets/COVERAGE.md`. Hebrew has no JOSM
`he.lang`, so preset content falls back to English while the Hebrew UI catalog
stays complete.

Localized strings are used for item and group names, field labels,
`<label>`/`<optional>` text, check texts, combo/multiselect display values and
short descriptions, roles, preset links and link texts. Combo/multiselect
entries are sorted by their localized display text (JOSM sorts
`PresetListEntry.getDisplayValue` when `values_sort` and `SORT_MENU` are on),
and the ranked preset search matches localized names, group names and
`values_searchable` display values. A `values_no_i18n` field never translates
or swaps its display values (the raw tag value is shown), exactly like JOSM.
Equal-score search results keep the raw-name tie-break (JOSM compares the
localized full name); the English result order is deliberately unchanged.

The `locale_*` XML overrides are really named `<language>.<attribute>`: JOSM's
`XmlObjectParser` prefixes attributes with `LanguageInfo.getLanguageCodeXML()`
(the language code plus a dot, e.g. `de.name`, `pt_BR.text`). The attributes
that map to a real JOSM field are `name` on items and groups, `text` on fields,
labels, optionals, links, preset links and roles, `display_values` and
`short_descriptions` on combo/multiselect, `display_value` and
`short_description` on list entries, and `href` on links. All are parsed; ROSM
keeps every language's override (keyed by code) so switching the language does
not need a reload, whereas JOSM reads only the language it was started in. No
`locale_*`-named attribute exists in JOSM's schema, and the embedded catalogue
uses none of these overrides.

A `<link>` without text uses JOSM's default "More information about this
feature": ROSM looks it up in the preset catalog first and the UI catalog
second, so the shipped languages that JOSM translates show the same wording.
Explicit link texts and `locale_href` are localized. Clicking a link hands its
URL to the system browser (with the URL as hover hint); egui only queues an
`OpenUrl` output command, which ROSM's native shell now drains itself because
eframe's native backend does not.

The `<combo>`/`<multiselect>` delimiter rules (`|` for the 14 combos that
declare it, `;` for the multiselects, backslash escapes) and applying a preset
to a mixed selection only to primitives of an accepted type (JOSM's
`typeMatches`) were already fixed in the previous round.

## Custom preset files

`rosm_core::preset::xml::installed_preset_paths` reads `ROSM_PRESETS_DIR`
when set (a directory), otherwise `ROSM_PRESETS` (a `:`-separated list of
files or directories for compatibility), otherwise the ROSM preset directory
`~/.config/rosm/presets` (always scanned, even when empty) plus
`~/.josm/presets` when it exists. The GUI scans the paths at startup and
Preferences → Presets reloads them on demand without a restart. Every `*.xml`
file in a directory is parsed with the same engine.

Each file is listed in Preferences → Presets with its path, preset count and
any error. A file whose document yields no preset is skipped with its parse
error; a file that parses partially is loaded with the warning kept as its
error; a file that cannot be read is listed as an error. A broken file never
takes the built-in catalogue down.

### Conflict rule

JOSM presets have no id attribute, so the id is derived from the document:
**group path + name + sorted accepted types** (`PresetItem::id`, e.g.
`Highways / Streets / Residential [closedway,way]`). When a custom preset has
the same id as one already loaded:

- `<item ... override="true">` replaces the loaded preset in place (the
  source note says `overrides <id>`);
- otherwise the custom preset is renamed `Name (custom)`, then
  `Name (custom 2)` and so on until the id is unique, and the source note says
  which id was renamed and why.

Preferences lists those notes next to the file, so a rename is never silent.
The override is explicit per item; there is no global "last file wins" rule.
