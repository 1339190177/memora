"""Aggregate all paired trials without conflating tool responses and answer quality."""

import argparse
import csv
import statistics
import sys
from pathlib import Path

from run import rows


def paired(path, cases):
    with path.open() as file:
        data = list(csv.DictReader(file, delimiter="\t"))
    by_name = {row["case-arm"]: row for row in data}
    if len(by_name) != len(data):
        raise ValueError("Duplicate trials")
    expected = {f"{case}-{arm}" for case in cases for arm in "mg"}
    if set(by_name) != expected:
        raise ValueError(f"Unexpected or missing trials: {set(by_name) ^ expected}")
    return by_name


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("report", type=Path, help="TSV produced by report.py")
    args = parser.parse_args()
    groups = {
        group: [r["id"] for r in rows(group + ".tsv")] for group in ("cases", "blind", "complex")
    }
    cases = [case for group in groups.values() for case in group]
    if len(cases) != len(set(cases)):
        parser.error("Case IDs must be unique across projects")
    data = paired(args.report, cases)
    groups["all"] = cases
    out = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    totals = [
        "skill_read",
        "first_mcp_nonempty",
        "mcp_nonempty",
        "mcp_errors",
        "reference_reads",
        "reference_errors",
        "calls",
        "input",
        "cache_read",
        "output",
    ]
    out.writerow(
        [
            "suite",
            "arm",
            "tasks",
            "tasks_with_candidates",
            "attempts",
            "tasks_with_reference",
            "faster",
            "lower_input",
            "wall_total",
            "wall_median",
            *totals,
        ]
    )
    for name, group in groups.items():
        for arm, peer in (("m", "g"), ("g", "m")):
            trials = [data[f"{case}-{arm}"] for case in group]
            others = [data[f"{case}-{peer}"] for case in group]
            wall = [float(r["wall_s"]) for r in trials]
            out.writerow(
                [
                    name,
                    arm,
                    len(group),
                    sum(int(r["mcp_nonempty"]) > 0 for r in trials),
                    sum(int(r["mcp_responses"]) + int(r["mcp_errors"]) for r in trials),
                    sum(int(r["reference_reads"]) > 0 for r in trials),
                    sum(t < float(o["wall_s"]) for t, o in zip(wall, others)),
                    sum(int(r["input"]) < int(o["input"]) for r, o in zip(trials, others)),
                    f"{sum(wall):.2f}",
                    f"{statistics.median(wall):.3f}",
                    *(sum(int(r[k]) for r in trials) for k in totals),
                ]
            )


if __name__ == "__main__":
    main()
