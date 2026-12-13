# Tagging presets: coverage audit

Snapshot 2026-12-13, branch `rust-port`. This is the audit behind item 99
("start porting JOSM presets for all sorts of tagging"): what the embedded
catalogue contains, what the reader does with it, and what is honestly not
ported. The preset engine itself is not rewritten here.

## Reference

| | |
| --- | --- |
| Upstream checkout | `/home/jekader/code/josm` (JOSM git) |
| Checkout HEAD | `9d1eeca9f942d825021bb8fe617ffb650dcff0b6` (2026-12-02) |
| `defaultpresets.xml` commit | `bd30194b1f0610fe86730a3e5698eee87d3e4238` (2026-11-18) |
| Reference file | `/home/jekader/code/josm/resources/data/defaultpresets.xml` |
| Embedded copy | `resources/data/defaultpresets.xml` |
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
`the_full_catalogue_only_uses_elements_the_reader_understands`) keep the two
invariants checked without the external checkout.

## Counts

| Metric | Embedded | Reference |
| --- | ---: | ---: |
| raw `<item ` start tags | 914 | 914 |
| parsed presets (`PresetItem`) | 914 | 914 |
| distinct group paths | 67 | 67 |
| fields (after chunk expansion) | 6,954 | 6,954 |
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
space/separator, 119 label, 34 multiselect.

Element names used by the catalogue and understood by the reader: `presets`,
`group`, `item`, `chunk`, `reference`, `separator`, `key`, `text`, `combo`,
`multiselect`, `check`, `checkgroup`, `optional`, `roles`, `role`, `space`,
`label`, `link`, `preset_link`, `list_entry`. No unsupported element occurs.

## What is not ported

### Field types

JOSM's preset schema has no number, URL or colour widget: those are ordinary
`<text>` fields (a URL is text, a colour is text). The complete JOSM widget set
is text, combo, multiselect, check, checkgroup, optional, space, separator,
label, link, preset_link and roles. Everything present in the catalogue is
implemented. `<item_separator>` (JOSM's in-form separator) is the one element
the reader does not know; the catalogue uses it 0 times, so no preset is
affected. Top-level `<separator>` menu entries (97) are recorded as skipped:
they are menu structure, not presets.

### Preset sources upstream ships

The checkout ships exactly one preset source: the internal
`defaultpresets.xml` (`PresetPrefHelper.getDefault`). The "community" and
"internal" preset sets in JOSM's preferences are downloaded from the JOSM wiki
through the preset source list; they are not in the checkout and are not
vendored here. Custom files are covered by the `ROSM_PRESETS_DIR` directory
(see below), which accepts any JOSM-format preset XML.

### Tagging semantics that differ

| Area | JOSM | ROSM today |
| --- | --- | --- |
| `<combo delimiter="...">` | splits `values`/`display_values` on the given delimiter (14 combos use `\|`) | always splits on `,`, so those 14 value lists are wrong |
| `<multiselect values="...">` | splits on `;` (the multiselect delimiter; 24 fields) | always splits on `,`, so each list becomes one value |
| `match_expression` | evaluated when matching a preset | stored on the item, not evaluated by the core matcher (3 items: Power Plant, Power Generator, Route Network) |
| `regions` / `exclude_regions` | filters presets and fields by region | parsed and kept, not applied (no region filter in the GUI) |
| `<optional>` | fields are optional (disabled unless already tagged) | fields are shown normally (275 wrappers) |
| `<checkgroup>` | checks are grouped and laid out in columns | checks are flattened into the form (58 groups) |
| `<text delete_if_empty auto_increment multiline alternative_autocomplete_keys>` | editing behaviour | ignored |
| `<combo values_from values_searchable values_sort length use_last_as_default>` | data source and list behaviour | ignored; `values` are used |
| `<list_entry short_description icon>` | extra description and icon | ignored (`value`, `display_value` and `regions` are kept) |
| `item name_context`, `preset_name_label`, icons | menu labels and icons | ignored; the item name and group are shown |
| menu separators | shown in the preset menu | skipped |

None of these changes the fixed tags a preset writes; they change matching,
filtering or the form. `PRESETS.md` is updated when one of them is
implemented.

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
