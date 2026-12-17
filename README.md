# ROSM

ROSM (Rust OpenStreetMap editor) is a pure-Rust OpenStreetMap editor: a
headless editing core, the `rosm` command-line tool and the `rosm-gui`
desktop editor. It is a derivative work of [JOSM](https://josm.openstreetmap.de/),
the Java OpenStreetMap Editor, rewritten in Rust.

![The ROSM shell](rust/gui/docs/map-real.png)

## What it does

- Opens OSM XML and PBF, GPX, and gzip/bzip2-compressed variants; saves OSM XML
  and PBF (gzip when the chosen name ends in `.gz`).
- Edits nodes, ways and relations with exact undo/redo, JOSM reverse-tag
  correction, multipolygon handling, presets (the full JOSM preset
  catalogue), filters and JOSM search syntax.
- Draws the map with JOSM's MapCSS style and SVG artwork, and runs the
  ported JOSM validator suite (MapCSS, tag, geometry, relation and territory
  checks).
- Downloads/uploads through the OSM API 0.6 with OAuth2, manages changesets,
  imagery layers, notes, sessions, photo/GPX/audio mapping and plugins
  (including a WASM guest host).
- Exposes a headless agent API (MCP over stdio or a loopback HTTP API); see
  [rust/gui/AGENT-API.md](rust/gui/AGENT-API.md).
- Ships a headless CLI (`rosm`) for rendering, coordinate projection and
  validation, next to the GUI.

## Build and run

Requires a stable Rust toolchain with edition 2024 support. Each crate is its
own Cargo workspace, so run them from their directories (or with
`--manifest-path`).

The CLI:

```sh
cd rust/app
cargo run -- --help
```

The desktop editor (needs a windowing system and a Vulkan/GL adapter; Wayland
and X11 are both supported):

```sh
cd rust/gui
cargo run -- fixtures/crossingWays.osm
```

Tests: `cargo test` in `rust/rosm-core`, `rust/app` and `rust/gui`; the
Buildings tools plugin lives in `rust/gui/plugins/buildings_tools`.

Tagged releases are built by `.github/workflows/release.yml` and published on
the GitHub Releases page: each `v*` tag produces
`rosm-<tag>-linux-x86_64.tar.gz` with the `rosm` and `rosm-gui` binaries,
this README, the license files and a `.sha256` checksum, plus x86_64 packages
built with [nFPM](https://nfpm.goreleaser.com/) from `packaging/nfpm.yaml`:
`rosm_<version>_amd64.deb` (Debian/Ubuntu) and
`rosm-<version>-1.x86_64.rpm` (Fedora/RHEL). Both install `rosm` and
`rosm-gui` under `/usr/bin`, a desktop entry, and this README and the
licenses under `/usr/share/doc/rosm`:

```sh
sudo apt install ./rosm_<version>_amd64.deb      # Debian, Ubuntu, Mint
sudo dnf install ./rosm-<version>-1.x86_64.rpm   # Fedora, RHEL, openSUSE
```

The RPM dependency names are the Fedora ones; on another RPM distribution
install the equivalent X11/Wayland/GPU libraries if `dnf` cannot resolve
them.

## Documentation

| Where | What |
| --- | --- |
| [rust/gui/README.md](rust/gui/README.md) | the GUI: features, formats, screenshots, tests |
| [rust/gui/AGENT-API.md](rust/gui/AGENT-API.md) | the MCP/HTTP agent API |
| [rust/gui/FEATURES.md](rust/gui/FEATURES.md) | the JOSM feature inventory and port status |
| [rust/PORT-STATUS.md](rust/PORT-STATUS.md) | milestones, test counts and what is ported |
| [rust/DECISIONS.md](rust/DECISIONS.md) | the architecture decision records |
| [rust/MAP.md](rust/MAP.md), [rust/PERFORMANCE.md](rust/PERFORMANCE.md), [rust/PRESETS.md](rust/PRESETS.md), [rust/VALIDATOR-PARITY.md](rust/VALIDATOR-PARITY.md) | roadmap, benchmark notes, presets audit, validator parity |

## Repository layout

| Path | What |
| --- | --- |
| `rust/rosm-core` | the editor core: data model, I/O, commands, API client, validator, plugins |
| `rust/app` | the `rosm` CLI |
| `rust/gui` | the `rosm-gui` desktop editor, its tests, fixtures, documentation and bundled artwork |
| `rust/resources` | JOSM data embedded by the crates (presets, validator rules, map style) |
| `rust/conversion-rs`, `rust/validation-util-rs`, `rust/osm-utils-rs`, `rust/i18n-rs` | small ported JOSM units used by the crates |
| `rust/app-cases`, `rust/workflow-cases` | recorded CLI and workflow oracle cases used by the tests |

## Credits

ROSM is a derivative work of **JOSM**, the Java OpenStreetMap Editor, and
would not exist without the work of the original JOSM developers and
contributors. Credit for the design, behaviour, styles, artwork, presets,
validator rules, translations and test data that ROSM ports belongs to them:

- JOSM home: <https://josm.openstreetmap.de/>
- JOSM source: <https://github.com/JOSM/josm>

Objects copied from JOSM - MapCSS styles, SVG icons and cursor artwork,
presets, validator rules, boundary data, language data and the recorded test
cases - retain their original licenses and notices (JOSM artwork and code
GPL-2.0-or-later; OpenStreetMap data such as `boundaries.osm` ODbL 1.0,
© OpenStreetMap contributors; bundled Noto fonts under the SIL Open Font
License, see `rust/gui/fonts/OFL.txt`).

The initial Rust port was done with the help of **rust-anything**, which
records the original Java behaviour and replays it against the Rust port as it
is rewritten one unit at a time (<https://github.com/erkamyaman/rust-anything>,
<https://rustanything.ai>). It is a development tool used for the port and its
verification, not a runtime dependency of ROSM.

## License

ROSM is distributed under the **GNU General Public License, version 2 or
later** (`GPL-2.0-or-later`), the same copyleft license as JOSM. The full
terms are in [LICENSE](LICENSE), [gpl-2.0.txt](gpl-2.0.txt) and
[gpl-3.0.txt](gpl-3.0.txt).
