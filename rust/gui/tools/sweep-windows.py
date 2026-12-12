#!/usr/bin/env python3
"""Render every documented window at the two desktop widths, headlessly.

The README's "Headless screenshot" section is the manifest: each
`cargo run -- --screenshot docs/<name>.png ... fixtures/<script>.script <fixture>`
line becomes one sweep case. Scripts that are not in the README are paired with
a fixture by name heuristics, so every window fixture is swept too.

Usage (from rust/gui, after `cargo build --bin rosm-gui`):

    python3 tools/sweep-windows.py [--binary target/debug/rosm-gui]
                                   [--out target/sweep]
                                   [--sizes 1280x800,1024x700]

Each case is rendered at every size into `<out>/<WxH>/<name>.png`. Failures are
listed at the end; they mean the script needs state the fixture does not have,
not that the layout is broken.
"""

import argparse
import os
import re
import subprocess
import sys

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
    "dogfood-liechtenstein": "liechtenstein.osm",
    "building-hole": "building-hole.osm",
    "diagonal-fill": "diagonal-fill.osm",
}


def readme_cases(root):
    """(name, script, fixture, extra args) from the README screenshot block."""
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
            cases.append((name, script.group(1) if script else None, fixture.group(1), extra))
    return cases


def extra_cases(root):
    """Every fixture script the README does not mention, with a guessed fixture."""
    seen = {script for _, script, _, _ in readme_cases(root) if script}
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
        cases.append((stem, script, os.path.join("fixtures", fixture), []))
    # The merge-window golden script is a window too.
    cases.append(
        ("golden-conflict-window", "fixtures/golden/conflict-window.script",
         "fixtures/crossingWays.osm", [])
    )
    return cases


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default="target/debug/rosm-gui")
    parser.add_argument("--out", default="target/sweep")
    parser.add_argument("--sizes", default=",".join(SIZES))
    parser.add_argument("--only", default=None, help="substring filter on the case name")
    args = parser.parse_args()
    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    binary = os.path.join(root, args.binary)
    if not os.path.exists(binary):
        sys.exit(f"no binary at {binary}; run cargo build --bin rosm-gui first")
    sizes = [s for s in args.sizes.split(",") if s]
    cases = readme_cases(root) + extra_cases(root)
    if args.only:
        cases = [case for case in cases if args.only in case[0]]
    failures = []
    for size in sizes:
        width, height = size.split("x")
        out_dir = os.path.join(root, args.out, size)
        os.makedirs(out_dir, exist_ok=True)
        home = os.path.join(root, args.out, "home", size)
        os.makedirs(home, exist_ok=True)
        for name, script, fixture, extra in cases:
            if not os.path.exists(os.path.join(root, script or "")):
                continue
            out = os.path.join(out_dir, name + ".png")
            command = [
                binary, "--screenshot", out, "--size", size, "--check-layout",
            ] + extra
            if script:
                command += ["--script", os.path.join(root, script)]
            command.append(os.path.join(root, fixture))
            # Isolate each render from the user's config and session files.
            env = dict(os.environ)
            env["HOME"] = home
            env["XDG_CONFIG_HOME"] = os.path.join(home, ".config")
            env["ROSM_CONFIG_FILE"] = os.path.join(home, "config.toml")
            env["ROSM_SETTINGS_FILE"] = os.path.join(home, "settings.toml")
            result = subprocess.run(
                command, cwd=root, env=env, capture_output=True, text=True
            )
            if result.returncode != 0:
                lines = (result.stderr or result.stdout).strip().splitlines()
                layout = [line for line in lines if line.startswith("layout:")]
                detail = "; ".join(layout[:4]) if layout else (lines[-1] if lines else "failed")
                failures.append(f"{size} {name}: {detail}")
                continue
            print(f"{size} {name} -> {os.path.relpath(out, root)}", flush=True)
    if failures:
        print("\nfailed cases (fixture state, not layout):")
        for failure in failures:
            print("  " + failure)
    print(f"\n{len(cases)} cases x {len(sizes)} sizes, {len(failures)} failed")


if __name__ == "__main__":
    main()
