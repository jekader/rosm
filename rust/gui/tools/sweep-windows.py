#!/usr/bin/env python3
"""Render every documented window at the two desktop widths, headlessly.

The README's "Headless screenshot" section is the manifest: each
`cargo run -- --screenshot docs/<name>.png ... fixtures/<script>.script <fixture>`
line becomes one sweep case. Scripts that are not in the README are paired with
a fixture by name heuristics, so every window fixture is swept too (see
FIXTURES for the pairs the heuristic cannot guess).

Usage (from rust/gui, after `cargo build --bin rosm-gui`):

    python3 tools/sweep-windows.py [--binary target/debug/rosm-gui]
                                   [--out target/sweep]
                                   [--sizes 1280x800,1024x700]
                                   [--only SUBSTRING] [--subset]
                                   [--fail-on-skip]

Each case is rendered at every size into `<out>/<WxH>/<name>.png` with
`--check-layout`, and each render gets a throwaway HOME/config so user
settings and plugins cannot leak in. Fixture plugins the scripts enable are
copied into that isolated plugin directory first (PLUGIN_FILES), so a plugin
case loads its plugin explicitly instead of depending on the developer's
config.

The exit status is non-zero when any case fails: a `layout:` report (clipped
text, a missing glyph, overlapping labels) or a script error (a script naming
a primitive or plugin its fixture does not have). Cases that need something
outside the repository are skipped with a named reason; `--fail-on-skip`
turns those into failures too. `--subset` runs the shorter list SUBSET, which
covers the cases that used to fail on fixture state plus the windows whose
layout the check has caught before.
"""

import argparse
import hashlib
import os
import re
import shutil
import subprocess
import sys
from dataclasses import dataclass, field

SIZES = ["1280x800", "1024x700"]

# Scripts whose fixture is not crossingWays.osm. Everything else defaults to it.
FIXTURES = {
    "search": "styles.osm",
    "styles": "styles.osm",
    "plugins": "plugins.osm",
    "plugin-preferences": "plugins.osm",
    "selection-info": "plugins.osm",
    "validate": "validation.osm",
    "validate-fix": "validate-fix.osm",
    "validator-management": "validation.osm",
    "validator-preferences": "validation.osm",
    "user-list": "users.osm",
    "delete-from-relation": "delete-from-relation.osm",
    "join-areas": "areas.osm",
    "gpx-depth": "gpx-depth.gpx",
    "relation-add-selection": "relation-add-selection.osm",
    "relation-editor": "relation-editor.osm",
    "relation-editor-route": "relation-editor.osm",
    "relation-create-from-selection": "relation-add-selection.osm",
    "relation-hover": "relation-memberships.osm",
    "dogfood-liechtenstein": "liechtenstein.osm",
    "building-hole": "building-hole.osm",
    "diagonal-fill": "diagonal-fill.osm",
    "node-markers": "node-markers.osm",
}

# Fixture plugins a case enables, copied into the isolated plugin directory
# (the trusted user plugin directory) before it runs. The bundled Buildings
# tools is installed there by the app itself.
PLUGIN_FILES = {
    "plugin-map-mode": ["../rosm-core/tests/plugins/example.wat"],
    "plugin-selection-overlay": ["../rosm-core/tests/plugins/selection-info.wat"],
    "plugin-hello-overlay": ["plugins/examples/hello_overlay/hello_overlay.wasm"],
    "plugin-mark-benches-mode": ["plugins/examples/mark_benches/mark_benches.wasm"],
}

# This case needs its own plugin scan directory and trust file, exactly like
# fixtures/plugin-examples-preferences.sh: hello_overlay is trusted by hash and
# mark_benches deliberately is not, so the screenshot shows both states.
PLUGIN_EXAMPLES = "plugin-examples-preferences"

# Cases that need a file outside the repository: relative path, then the reason
# shown when it is missing. With the file present the case runs.
EXTERNAL = {
    "dogfood-liechtenstein": (
        "../../../data/liechtenstein-latest.osm.pbf",
        "needs the demo extract at ../../../data/liechtenstein-latest.osm.pbf",
    ),
}

# The gate: every case that used to fail on fixture state, plus windows whose
# layout the check has caught before. Kept short enough to run in a test.
SUBSET = [
    "plugin-map-mode",
    "plugin-selection-overlay",
    "plugin-examples-preferences",
    "plugin-hello-overlay",
    "plugin-mark-benches-mode",
    "relation-create-from-selection",
    "relation-hover",
    "relation-editor",
    "relation-editor-route",
    "conflicts",
    "validator-management",
    "gpx-depth",
    "help-browser",
    "preferences",
    "plugins",
    "presets-geography",
    "file-picker",
    "about",
]


@dataclass
class Case:
    name: str
    script: str | None
    fixture: str
    extra: list[str] = field(default_factory=list)
    env: dict[str, str] = field(default_factory=dict)
    plugins: list[str] = field(default_factory=list)
    skip: str | None = None


def readme_cases(root):
    """Cases from the README screenshot block."""
    cases = []
    text = open(os.path.join(root, "README.md"), encoding="utf-8").read()
    for block in re.findall(r"```sh\n(.*?)```", text, re.S):
        lines = block.replace("\\\n", " ").splitlines()
        for line in lines:
            if "--screenshot" not in line:
                continue
            image = re.search(r"--screenshot\s+(\S+\.png)", line)
            script = re.search(r"--script\s+(\S+)", line)
            select = re.search(r"--select\s+(\S+)", line)
            fixture = re.search(r"(\S+\.(?:osm|pbf|gpx))\s*$", line)
            if not image or not fixture:
                continue
            name = os.path.splitext(os.path.basename(image.group(1)))[0]
            extra = ["--select", select.group(1)] if select else []
            cases.append(
                Case(
                    name=name,
                    script=script.group(1) if script else None,
                    fixture=fixture.group(1),
                    extra=extra,
                )
            )
    return cases


def extra_cases(root):
    """Every fixture script the README does not mention, with a guessed fixture."""
    seen = {case.script for case in readme_cases(root) if case.script}
    cases = []
    fixtures = os.path.join(root, "fixtures")
    for entry in sorted(os.listdir(fixtures)):
        if not entry.endswith(".script"):
            continue
        script = os.path.join("fixtures", entry)
        if script in seen:
            continue
        stem = entry[: -len(".script")]
        fixture = FIXTURES.get(stem, "crossingWays.osm")
        if not os.path.exists(os.path.join(root, "fixtures", fixture)):
            fixture = "crossingWays.osm"
        cases.append(
            Case(name=stem, script=script, fixture=os.path.join("fixtures", fixture))
        )
    # The merge-window golden script is a window too.
    cases.append(
        Case(
            name="golden-conflict-window",
            script="fixtures/golden/conflict-window.script",
            fixture="fixtures/crossingWays.osm",
        )
    )
    return cases


def decorate(root, cases):
    """Attach the plugin files, external-file skips and per-case env."""
    for case in cases:
        case.plugins = list(PLUGIN_FILES.get(case.name, []))
        if case.name in EXTERNAL:
            path, reason = EXTERNAL[case.name]
            if not os.path.exists(os.path.join(root, path)):
                case.skip = reason
    return cases


def prepare_plugin_examples(root, out_dir):
    """The scan directory and trust file the plugin examples screenshot needs.

    Mirrors fixtures/plugin-examples-preferences.sh: hello_overlay is trusted by
    its current SHA-256, mark_benches is not, and the bundled Buildings tools is
    re-installed into the scan directory by the app at startup.
    """
    base = os.path.join(out_dir, "plugin-examples")
    plugins = os.path.join(base, "plugins")
    config = os.path.join(base, "config.toml")
    os.makedirs(plugins, exist_ok=True)
    for entry in os.listdir(plugins):
        if entry.endswith((".wasm", ".wat")):
            os.remove(os.path.join(plugins, entry))
    for rel in (
        "plugins/examples/hello_overlay/hello_overlay.wasm",
        "plugins/examples/mark_benches/mark_benches.wasm",
    ):
        shutil.copyfile(os.path.join(root, rel), os.path.join(plugins, os.path.basename(rel)))
    hello = os.path.join(plugins, "hello_overlay.wasm")
    digest = hashlib.sha256(open(hello, "rb").read()).hexdigest()
    with open(config, "w", encoding="utf-8") as out:
        out.write("# Prepared by tools/sweep-windows.py.\n")
        out.write("[plugin_trust]\n")
        out.write(f'"{hello}" = "{digest}"\n')
    return {"ROSM_PLUGINS_DIR": plugins, "ROSM_CONFIG_FILE": config}


def prepare_plugins(root, home, case):
    """Make the isolated plugin directory hold exactly this case's plugins.

    The directory is the trusted user plugin directory, so the fixture modules
    load without a trust file; the bundled module is re-installed by the app.
    """
    plugin_dir = os.path.join(home, ".config", "rosm", "plugins")
    os.makedirs(plugin_dir, exist_ok=True)
    for entry in os.listdir(plugin_dir):
        if entry.endswith((".wasm", ".wat")):
            os.remove(os.path.join(plugin_dir, entry))
    missing = []
    for rel in case.plugins:
        source = os.path.join(root, rel)
        if not os.path.exists(source):
            missing.append(rel)
            continue
        shutil.copyfile(source, os.path.join(plugin_dir, os.path.basename(rel)))
    return missing


def case_env(case, home):
    env = dict(os.environ)
    # Never inherit the developer's plugin directory: each case gets its own.
    env.pop("ROSM_PLUGINS_DIR", None)
    env["HOME"] = home
    env["XDG_CONFIG_HOME"] = os.path.join(home, ".config")
    env["ROSM_CONFIG_FILE"] = os.path.join(home, "config.toml")
    env["ROSM_SETTINGS_FILE"] = os.path.join(home, "settings.toml")
    env.update(case.env)
    return env


def describe_failure(lines):
    """Classify a failed render as a layout report or a script error."""
    layout = [line for line in lines if line.startswith("layout:")]
    if layout:
        detail = "; ".join(layout[:4])
        if len(layout) > 4:
            detail += f"; ... {len(layout) - 4} more"
        return "layout", detail
    for line in reversed(lines):
        if line.startswith("Error:"):
            message = line[len("Error:") :].strip()
            quoted = re.search(r'error: "(.*)"\s*\}$', message)
            if quoted:
                message = quoted.group(1).replace('\\"', '"')
            return "fixture", message
    return "fixture", lines[-1] if lines else "failed"


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/rosm-gui")
    parser.add_argument("--out", default="target/sweep")
    parser.add_argument("--sizes", default=",".join(SIZES))
    parser.add_argument("--only", default=None, help="substring filter on the case name")
    parser.add_argument(
        "--subset",
        action="store_true",
        help="run the short gate list (SUBSET) instead of every case",
    )
    parser.add_argument(
        "--fail-on-skip",
        action="store_true",
        help="exit non-zero when a case is skipped",
    )
    args = parser.parse_args()
    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    binary = os.path.join(root, args.binary)
    if not os.path.exists(binary):
        sys.exit(f"no binary at {binary}; run cargo build --bin rosm-gui first")
    sizes = [s for s in args.sizes.split(",") if s]
    cases = decorate(root, readme_cases(root) + extra_cases(root))
    if args.subset:
        known = {case.name for case in cases}
        unknown = [name for name in SUBSET if name not in known]
        if unknown:
            sys.exit(f"--subset names cases the sweep does not have: {unknown}")
        cases = [case for case in cases if case.name in SUBSET]
    if args.only:
        cases = [case for case in cases if args.only in case.name]

    out_root = os.path.join(root, args.out)

    failures = []
    skips = []
    rendered = 0
    for size in sizes:
        width, height = size.split("x")
        out_dir = os.path.join(out_root, size)
        os.makedirs(out_dir, exist_ok=True)
        home = os.path.join(out_root, "home", size)
        os.makedirs(home, exist_ok=True)
        for case in cases:
            if case.skip:
                skips.append(f"{size} {case.name}: {case.skip}")
                continue
            if case.script and not os.path.exists(os.path.join(root, case.script)):
                skips.append(f"{size} {case.name}: missing script {case.script}")
                continue
            if not os.path.exists(os.path.join(root, case.fixture)):
                skips.append(f"{size} {case.name}: missing fixture {case.fixture}")
                continue
            if case.name == PLUGIN_EXAMPLES:
                # Rewritten per run: the app may save settings into the file.
                case.env = prepare_plugin_examples(root, out_root)
            missing = prepare_plugins(root, home, case)
            if missing:
                skips.append(f"{size} {case.name}: missing fixture plugin {missing[0]}")
                continue
            out = os.path.join(out_dir, case.name + ".png")
            command = [
                binary,
                "--screenshot",
                out,
                "--size",
                size,
                "--check-layout",
            ] + case.extra
            if case.script:
                command += ["--script", os.path.join(root, case.script)]
            command.append(os.path.join(root, case.fixture))
            result = subprocess.run(
                command, cwd=root, env=case_env(case, home), capture_output=True, text=True
            )
            if result.returncode != 0:
                lines = (result.stderr or result.stdout).strip().splitlines()
                kind, detail = describe_failure(lines)
                failures.append((kind, f"{size} {case.name}: {detail}"))
                continue
            rendered += 1
            print(f"{size} {case.name} -> {os.path.relpath(out, root)}", flush=True)

    layout_failures = [detail for kind, detail in failures if kind == "layout"]
    fixture_failures = [detail for kind, detail in failures if kind != "layout"]
    if failures:
        print()
        if layout_failures:
            print("layout failures (clipped text, missing glyphs, overlaps):")
            for detail in layout_failures:
                print("  " + detail)
        if fixture_failures:
            print("fixture failures (the script needs state its fixture lacks):")
            for detail in fixture_failures:
                print("  " + detail)
    if skips:
        print("\nskipped cases:")
        for skip in skips:
            print("  " + skip)
    total = len(cases) * len(sizes)
    print(
        f"\nsummary: {len(cases)} cases x {len(sizes)} sizes = {total} renders: "
        f"{rendered} passed, {len(layout_failures)} layout failures, "
        f"{len(fixture_failures)} fixture failures, {len(skips)} skipped"
    )
    if failures or (args.fail_on_skip and skips):
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
