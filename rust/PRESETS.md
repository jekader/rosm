# Tagging presets: coverage audit

Snapshot 2026-12-16, branch `master`. This is the audit behind item 99
("start porting JOSM presets for all sorts of tagging") and item 134 stage 1:
what the embedded catalogue contains, what the reader does with it, and what
is honestly not ported.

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
| wiki links | 915 | 915 |
| parse warnings | 0 | 0 |
| top-level `<separator>` skipped | 97 | 97 |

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
Top-level `<separator>` menu entries (97) are recorded as skipped: they are
menu structure, not presets.

### Preset sources upstream ships

The checkout ships exactly one preset source: the internal
`defaultpresets.xml` (`PresetPrefHelper.getDefault`). The "community" and
"internal" preset sets in JOSM's preferences are downloaded from the JOSM wiki
through the preset source list; they are not in the checkout and are not
vendored here. Custom files are covered by the `ROSM_PRESETS_DIR` directory
(see below), which accepts any JOSM-format preset XML.

### Tagging semantics that differ

Stage 1 of item 134 ported the remaining XML matching semantics and form
widgets. What is still not applied:

| Area | JOSM | ROSM today |
| --- | --- | --- |
| `regions` / `exclude_regions` | filters presets, fields and list entries by the current region | parsed and kept, not applied (there is no region selector in the GUI) |
| Localization (`name_context`, `text_context`, `values_context`, `locale_*` overrides) | translates names, labels and values | contexts are stored, the English text is shown; `locale_display_value`/`locale_short_description` are not parsed (`values_no_i18n` is honoured: the raw value is shown) |
| Preset menu parity | group and item icons, menu separators, favorites and name templates | the item icon is shown in the form when its artwork resolves; group icons are not modeled, the search lists plain names, top-level separators stay skipped |
| Multi-selection form state | per-field mixed values (`<different>`), partial check boxes | the form prefills from a single selected primitive |
| `PROP_FILL_DEFAULT` / `SORT_MENU` preferences | two user preferences | not exposed; JOSM's defaults are used (fill defaults off, sort values on) |
| `<link href>` | external links besides the wiki page | only `wiki` is stored |
| `value_template` | computed field values | not parsed |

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
- **Preset metadata**: `name_context` is stored for the localization stage and
  `preset_name_label` drives the form heading (icon and name, like JOSM).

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
