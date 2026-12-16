# Bundled resources

- `boundaries.osm` is JOSM's `resources/data/boundaries.osm` (2.8 MB, 580
  boundary ways and relations), copied unchanged so ROSM can look up the
  country at a map point without downloading anything. It is OpenStreetMap
  data: © OpenStreetMap contributors, available under the Open Data Commons
  Open Database License (ODbL 1.0), <https://www.openstreetmap.org/copyright>.
- `images/` is JOSM's `resources/images` artwork tree (1,314 SVGs: map style
  icons, cursors, toolbar and preset icons), copied unchanged. It is part of
  JOSM, © JOSM contributors, licensed GPL-2.0-or-later (see the repository
  `LICENSE` and `gpl-2.0.txt`). `build.rs` embeds the whole tree into
  `rosm-gui`; an external copy is only read for development overrides
  (`ROSM_STYLE_IMAGES`) or live edits.
- `styles/` is not here: the default MapCSS style lives in the shared
  `rust/resources/styles` tree.
