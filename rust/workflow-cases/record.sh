#!/usr/bin/env bash
# Re-record the workflow oracle dumps by running each script through JOSM's own classes.
#
# Requires the reference build (dist/josm-custom.jar in the repository root) and the ivy
# dependency cache used by the JOSM build. Usage:
#   rust/workflow-cases/record.sh [case...]
# Set JOSM_JAR or JOSM_CLASSPATH to override the defaults.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(cd "$here/../.." && pwd)"
jar="${JOSM_JAR:-$root/dist/josm-custom.jar}"
if [[ ! -f "$jar" ]]; then
    echo "missing JOSM reference jar: $jar" >&2
    exit 1
fi

ivy="${JOSM_CLASSPATH:-$(find "$HOME/.ivy2/cache" -name '*.jar' \
    ! -name '*-sources.jar' ! -name '*-javadoc.jar' 2>/dev/null | sort | tr '\n' ':')}"
classpath="$jar:$ivy"
classes="$here/java/classes"
mkdir -p "$classes"

javac -cp "$classpath" -d "$classes" $(find "$here/java" -name '*.java' | sort)

if [[ $# -gt 0 ]]; then
    cases=()
    for name in "$@"; do cases+=("$here/cases/$name/"); done
else
    cases=("$here"/cases/*/)
fi

for case in "${cases[@]}"; do
    name="$(basename "$case")"
    rm -f "$case/expected.dump" "$case/expected.osm" "$case/saved.osm"
    echo "recording $name"
    (cd "$case" && timeout 120 java -Xmx2g -Djava.awt.headless=true -cp "$classes:$classpath" \
        WorkflowOracle input.osm script.txt > expected.dump)
    if [[ -f "$case/saved.osm" ]]; then
        mv "$case/saved.osm" "$case/expected.osm"
    fi
done

echo "recorded ${#cases[@]} workflow cases"
