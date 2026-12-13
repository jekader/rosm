#!/usr/bin/env bash
# Rebuilds the example guest modules and copies each artifact next to its
# source, so a fresh checkout can commit a matching .wasm.
#
# Needs the WebAssembly target once: rustup target add wasm32-unknown-unknown
set -euo pipefail
cd "$(dirname "$0")"

TARGET=wasm32-unknown-unknown
LIMIT=$((512 * 1024))

for example in hello_overlay mark_benches; do
    ( cd "$example" && cargo build --locked --release --target "$TARGET" )
    built="$example/target/$TARGET/release/$example.wasm"
    cp "$built" "$example/$example.wasm"
    size=$(stat -c %s "$example/$example.wasm")
    digest=$(sha256sum "$example/$example.wasm" | cut -d' ' -f1)
    echo "$example.wasm: $size bytes, sha256 $digest"
    if [ "$size" -ge "$LIMIT" ]; then
        echo "error: $example.wasm is over the host's 512 KiB module limit" >&2
        exit 1
    fi
done
