#!/usr/bin/env bash
# Reproduce the JOSM vs ROSM validator comparison on a real OSM extract.
#
#   rust/validator-parity/run.sh [file.osm.pbf]
#
# The default input is the Liechtenstein extract used in VALIDATOR-PARITY.md.
# Both sides read the same PBF directly:
#   - Java: rust/validator-parity/java/ValidatorDump.java, JOSM's own validator
#     classes from dist/josm-custom.jar, with MapPaintStyles and TaggingPresets
#     loaded like the GUI (headless, -Xmx2g).
#   - ROSM: `rosm-gui --validate-dump` runs the GUI validator path (rosm-core
#     checks + the MapCSS tag checker) and writes one TSV row per finding.
#
# Outputs land in $WORK (default /home/jekader/code/parity): java-validator.tsv,
# rosm-validator.tsv and the diff written by compare.py.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../.." && pwd)"
work="${WORK:-/home/jekader/code/parity}"
pbf="${1:-/home/jekader/rosm-demo/liechtenstein-latest.osm.pbf}"

if [[ ! -f "$pbf" ]]; then
    echo "missing input: $pbf" >&2
    exit 1
fi
if [[ ! -f "$root/dist/josm-custom.jar" ]]; then
    echo "missing JOSM reference jar: $root/dist/josm-custom.jar" >&2
    exit 1
fi

export TMPDIR="${TMPDIR:-/home/jekader/code/tmp}"
mkdir -p "$work" "$here/java/classes"

ivy="${JOSM_CLASSPATH:-$(find "$HOME/.ivy2/cache" -name '*.jar' \
    ! -name '*-sources.jar' ! -name '*-javadoc.jar' 2>/dev/null | sort | tr '\n' ':')}"
classpath="$root/dist/josm-custom.jar:$ivy"

echo "== building ROSM (rust/gui)"
(cd "$root/rust/gui" && CARGO_BUILD_JOBS=1 CARGO_PROFILE_DEV_DEBUG=0 cargo build)

echo "== compiling the JOSM oracle harness"
javac -cp "$classpath" -d "$here/java/classes" "$here/java/ValidatorDump.java"

echo "== JOSM validator (one JVM, -Xmx2g)"
java -Xmx2g -Djava.awt.headless=true -cp "$here/java/classes:$classpath" \
    ValidatorDump "$pbf" "$work/java-validator.tsv"

echo "== ROSM validator"
"$root/rust/gui/target/debug/rosm-gui" --validate-dump \
    "$work/rosm-validator.tsv" "$pbf"

echo "== diff"
python3 "$here/compare.py" "$work/java-validator.tsv" "$work/rosm-validator.tsv" \
    --out-prefix "$work/diff-" | tee "$work/compare.txt"
