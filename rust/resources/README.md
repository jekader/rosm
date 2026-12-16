# Shared JOSM resource data

This tree holds the JOSM resource files that the Rust crates embed at build
time. They are copied unchanged from the upstream JOSM repository so ROSM
needs no JOSM checkout to build.

- `data/defaultpresets.xml` - the full tagging-preset catalogue, used by
  `rosm-core` (`preset_xml`) and `rosm-gui` (tag checker).
- `data/boundaries.osm` - country/territory boundaries for MapCSS territory
  selectors. OpenStreetMap data: © OpenStreetMap contributors, ODbL 1.0,
  <https://www.openstreetmap.org/copyright>.
- `data/validator/*.mapcss`, `ignoretags.cfg`, `words.cfg` - the validator
  rules and tag spell-check data.
- `styles/standard/elemstyles.mapcss` - the default JOSM map paint style.

Everything except `boundaries.osm` is part of JOSM, © JOSM contributors,
licensed GPL-2.0-or-later; see the repository `LICENSE`, `gpl-2.0.txt` and
`gpl-3.0.txt`.
