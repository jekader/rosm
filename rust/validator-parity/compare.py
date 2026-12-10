#!/usr/bin/env python3
"""Diff JOSM's validator findings against ROSM's on the same OSM extract.

Both sides emit one TSV line per finding:

    test <TAB> severity <TAB> primitives <TAB> message <TAB> description

The comparison key is (test, severity, primitives): the task's normalized
identity. Messages/descriptions are informative only, because a wording
difference is not a behavioural difference. Usage:

    compare.py java-validator.tsv rosm-validator.tsv [--out-prefix PREFIX]
"""

import argparse
import collections
import sys

# ROSM (rosm-core/rosm-gui) and JOSM historically use different display names
# for the same test. Keep this list short and explain every entry in
# VALIDATOR-PARITY.md.
TEST_ALIASES = {
    # ROSM names its MapCSS checker "Tag checker"; JOSM reserves that name for
    # the preset-driven TagChecker and calls the MapCSS one "... (MapCSS based)".
    "Tag checker": "Tag checker (MapCSS based)",
}

SEVERITIES = {
    "error": "error",
    "errors": "error",
    "warning": "warning",
    "warnings": "warning",
    "other": "other",
}


def norm_severity(value):
    key = value.strip().lower()
    if key not in SEVERITIES:
        raise SystemExit(f"unknown severity {value!r}")
    return SEVERITIES[key]


def read(path):
    findings = []
    with open(path, encoding="utf-8") as handle:
        for line in handle:
            line = line.rstrip("\n")
            if not line:
                continue
            parts = line.split("\t")
            if len(parts) < 3:
                raise SystemExit(f"{path}: malformed line: {line!r}")
            test, severity, primitives = parts[0], parts[1], parts[2]
            message = parts[3] if len(parts) > 3 else ""
            description = parts[4] if len(parts) > 4 else ""
            findings.append(
                {
                    "test": test,
                    "severity": norm_severity(severity),
                    "primitives": primitives,
                    "message": message,
                    "description": description,
                }
            )
    return findings


def normalize_rosm_names(findings):
    for finding in findings:
        finding["test"] = TEST_ALIASES.get(finding["test"], finding["test"])
    return findings


def key(finding):
    return (finding["test"], finding["severity"], finding["primitives"])


def without_severity(finding):
    return (finding["test"], finding["primitives"])


def describe(finding):
    return "\t".join(
        [
            finding["test"],
            finding["severity"],
            finding["primitives"] or "-",
            finding["message"],
            finding["description"],
        ]
    )


def per_test(findings):
    table = collections.defaultdict(lambda: collections.Counter())
    for finding in findings:
        table[finding["test"]][finding["severity"]] += 1
    return table


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("josm")
    parser.add_argument("rosm")
    parser.add_argument("--out-prefix", default=None)
    args = parser.parse_args()

    josm = read(args.josm)
    rosm = normalize_rosm_names(read(args.rosm))

    print(f"JOSM findings: {len(josm)}")
    print(f"ROSM findings: {len(rosm)}")
    print()

    jt, rt = per_test(josm), per_test(rosm)
    names = sorted(set(jt) | set(rt))
    print("per test (error / warning / other)")
    print(f"{'test':42} {'JOSM':>18} {'ROSM':>18}  diff")
    for name in names:
        j, r = jt.get(name, collections.Counter()), rt.get(name, collections.Counter())
        jn = j["error"] + j["warning"] + j["other"]
        rn = r["error"] + r["warning"] + r["other"]
        jfmt = f"{j['error']}/{j['warning']}/{j['other']}"
        rfmt = f"{r['error']}/{r['warning']}/{r['other']}"
        print(f"{name:42} {jfmt:>18} {rfmt:>18}  {rn - jn:+d}")
    print()

    jkeys = collections.Counter(key(f) for f in josm)
    rkeys = collections.Counter(key(f) for f in rosm)
    only_josm = jkeys - rkeys
    only_rosm = rkeys - jkeys

    jby = collections.defaultdict(list)
    rby = collections.defaultdict(list)
    for finding in josm:
        jby[without_severity(finding)].append(finding)
    for finding in rosm:
        rby[without_severity(finding)].append(finding)

    severity_moves = []
    for identity in sorted(set(jby) & set(rby)):
        jsev = collections.Counter(f["severity"] for f in jby[identity])
        rsev = collections.Counter(f["severity"] for f in rby[identity])
        if jsev != rsev:
            severity_moves.append((identity, jsev, rsev))

    def dump(path, entries):
        if not path:
            return
        with open(path, "w", encoding="utf-8") as handle:
            for finding, count in entries:
                for _ in range(count):
                    handle.write(describe(finding) + "\n")

    def grouped(counter):
        groups = collections.Counter()
        for (test, severity, prims), count in counter.items():
            groups[(test, severity)] += count
        return groups

    print("only in JOSM (test, severity: count)")
    for (test, severity), count in sorted(grouped(only_josm).items()):
        print(f"  {test} / {severity}: {count}")
    print("only in ROSM (test, severity: count)")
    for (test, severity), count in sorted(grouped(only_rosm).items()):
        print(f"  {test} / {severity}: {count}")
    print(f"same test+primitives, different severity: {len(severity_moves)}")
    for identity, jsev, rsev in severity_moves[:40]:
        test, prims = identity
        print(f"  {test} [{prims or '-'}] JOSM {dict(jsev)} ROSM {dict(rsev)}")
    if len(severity_moves) > 40:
        print(f"  ... {len(severity_moves) - 40} more")

    prefix = args.out_prefix
    if prefix:
        jlist = []
        for finding in josm:
            k = key(finding)
            if only_josm.get(k):
                only_josm[k] -= 1
                jlist.append((finding, 1))
        rlist = []
        for finding in rosm:
            k = key(finding)
            if only_rosm.get(k):
                only_rosm[k] -= 1
                rlist.append((finding, 1))
        dump(prefix + "only-josm.tsv", jlist)
        dump(prefix + "only-rosm.tsv", rlist)
        with open(prefix + "severity-diff.tsv", "w", encoding="utf-8") as handle:
            for identity, jsev, rsev in severity_moves:
                test, prims = identity
                handle.write(f"{test}\t{prims}\t{dict(jsev)}\t{dict(rsev)}\n")

    return 0


if __name__ == "__main__":
    sys.exit(main())
