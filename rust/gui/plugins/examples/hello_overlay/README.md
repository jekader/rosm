# Hello overlay

The smallest useful ROSM WASM plugin: ABI v1, read-only. It reads the data-set
JSON the host writes into linear memory, reports one Validator finding per
`fixme` tag, and draws the same objects on the map (an orange marker and label
per flagged node, a polyline and label per flagged way, plus one summary
label).

It is the worked example for the v1 part of the
[contributor guide](../../README.md): the required exports, the packed
`(ptr << 32) | len` return value, a bump allocator for the host's input, and a
JSON answer built with `serde_json`.

## Build

```sh
rustup target add wasm32-unknown-unknown   # once
cargo build --release --target wasm32-unknown-unknown
```

The committed `hello_overlay.wasm` next to this README is the same build
(about 97 KiB, well under the host's 512 KiB limit). The release profile in
`Cargo.toml` uses `opt-level = "s"`, LTO and strip.

## Install

```sh
cp hello_overlay.wasm ~/.config/rosm/plugins/
```

or point `ROSM_PLUGINS_DIR` at this directory. Then enable **Hello overlay** in
Settings → Plugins, open a file with a `fixme` tag (for example
`../../../fixtures/plugins.osm`) and look at the map and the Validator dock.

## Screenshot

`../../../docs/plugin-hello-overlay.png` - the overlay drawn on the map.
