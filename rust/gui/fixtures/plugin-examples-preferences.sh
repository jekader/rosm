#!/usr/bin/env bash
# Prepares the fixture plugin directory and renders
# docs/plugin-examples-preferences.png.
#
# ROSM_PLUGINS_DIR is only a scan directory, not a trusted location (ADR-031),
# so both example modules start as "blocked: untrusted". This script clears the
# scan directory of *.wasm first, copies the two examples in, writes a throwaway
# config whose [plugin_trust] table holds the current SHA-256 of
# hello_overlay.wasm, then runs fixtures/plugin-examples-preferences.script.
# A rebuilt module has a new hash and is untrusted again until it is trusted.
# mark_benches.wasm is deliberately not trusted, so the screenshot shows the
# "Trust this build" state too. The app re-installs its bundled Buildings tools
# into the scan directory at startup, so the list also has that (and the two
# built-in Rust plugins); the fixture script scrolls the tab body to the
# examples.
#
# Override the scratch location with ROSM_FIXTURE_ROOT.
set -euo pipefail
cd "$(dirname "$0")/.." # rust/gui

ROOT=${ROSM_FIXTURE_ROOT:-/home/jekader/code/tmp/rosm-plugin-config}
PLUGINS="$ROOT/rosm/plugins"
CONFIG="$ROOT/rosm/config.toml"
mkdir -p "$PLUGINS"
# Start from an empty scan directory: stale modules from earlier runs would
# otherwise be listed (and push the trusted row out of view).
find "$PLUGINS" -maxdepth 1 -type f -name '*.wasm' -delete
cp plugins/examples/hello_overlay/hello_overlay.wasm "$PLUGINS/"
cp plugins/examples/mark_benches/mark_benches.wasm "$PLUGINS/"

hash=$(sha256sum "$PLUGINS/hello_overlay.wasm" | cut -d' ' -f1)
{
    echo "# Prepared by fixtures/plugin-examples-preferences.sh."
    echo "[plugin_trust]"
    echo "\"$PLUGINS/hello_overlay.wasm\" = \"$hash\""
} >"$CONFIG"

ROSM_PLUGINS_DIR="$PLUGINS" ROSM_CONFIG_FILE="$CONFIG" \
    CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-1}" CARGO_PROFILE_DEV_DEBUG=0 \
    TMPDIR="${TMPDIR:-/home/jekader/code/tmp}" \
    cargo run -- --screenshot docs/plugin-examples-preferences.png \
    --size 1280x1100 \
    --script fixtures/plugin-examples-preferences.script fixtures/plugins.osm
