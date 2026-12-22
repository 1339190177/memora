"""Compare complete matrix_replay runs on one machine, including ordered JSON parity."""

import argparse
import csv
import json
import math
import statistics
import sys
from pathlib import Path

STAGES = {"below": 65535, "at": 65536, "body": 65537, "above": 65537, "full": 84326}


def read(path):
    rows = [json.loads(line) for line in path.read_text().splitlines()]
    expected = [(s, n, i) for s, n in STAGES.items() for i in range(1, 41)]
    if [(r["stage"], r["rows"], r["id"]) for r in rows] != expected:
        raise ValueError(f"partial or reordered run: {path}")
    return rows


def summarize(name, runs, controls):
    for stage, n in STAGES.items():
        samples = [r for run in runs for r in run if r["stage"] == stage]
        durations = sorted(r["ms"] for r in samples)
        changed = sorted(
            {
                r["id"]
                for run, control in zip(runs, controls, strict=True)
                for r, ref in zip(run, control, strict=True)
                if r["stage"] == stage and r["digest"] != ref["digest"]
            }
        )
        yield [
            name,
            stage,
            n,
            len(samples),
            sum(r["resident"] for r in samples),
            round(statistics.median(durations), 2),
            round(durations[math.ceil(0.95 * len(samples)) - 1], 2),
            round(max(r["peak_kib"] for r in samples) / 1024, 1),
            round(statistics.median(r["warm_ms"] for r in samples), 2),
            ",".join(map(str, changed)) or "-",
        ]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", nargs="+", type=Path, required=True)
    parser.add_argument("--trial", nargs="+", type=Path, required=True)
    args = parser.parse_args()
    if len(args.base) != len(args.trial):
        parser.error("supply paired runs")
    controls = [read(p) for p in args.base]
    trials = [read(p) for p in args.trial]
    writer = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    writer.writerow(
        [
            "arm",
            "stage",
            "rows",
            "n",
            "resident",
            "p50_ms",
            "p95_ms",
            "peak_mib",
            "warm_ms",
            "changed_ids",
        ]
    )
    changed = False
    for name, runs, refs in [
        ("base", controls, [controls[0]] * len(controls)),
        ("trial", trials, controls),
    ]:
        for row in summarize(name, runs, refs):
            writer.writerow(row)
            changed |= row[-1] != "-"
    if changed:
        raise SystemExit("ordered search responses changed")


if __name__ == "__main__":
    main()
