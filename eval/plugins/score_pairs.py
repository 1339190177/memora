"""Join manual, per-criterion reviews to measured agent trials. No keyword grading."""

import argparse
import csv
import statistics
import sys
from pathlib import Path

from paired import questions
from run import rows


def table(path, key):
    with path.open() as file:
        records = list(csv.DictReader(file, delimiter="\t"))
    result = {row[key]: row for row in records}
    if len(result) != len(records):
        raise ValueError(f"Duplicate {key} in {path}")
    return result


def summarize(trials, grades, *, previous=False):
    suites = {}
    expected = set()
    prompted = set()
    criteria = {r["id"] for r in rows("criteria.tsv")}
    for case in questions():
        name = case["id"]
        suite, label = name.split("-", 1)
        if previous and suite == "fresh":
            continue
        if not case["mode"]:
            prompted.add(suite)
        control = case["mode"] in ("skip", "simple")
        if suite == "modes" and not control and label not in criteria:
            raise ValueError(f"No rubric for {name}")
        width = 1 if control else 2 if suite == "modes" else 3
        expected.add(name)
        record = grades[name]
        group = "controls" if control else suite
        statuses = [trials[f"{name}-{arm}"]["status"] for arm in "mg"]
        if "discarded" in statuses:
            if statuses != ["discarded"] * 2 or any(record[arm] != "-" for arm in "mg"):
                raise ValueError(f"Must discard both sides of {name}")
            suites.setdefault(group, []).append((width, None))
            continue
        pair = []
        for arm in ("m", "g"):
            trial = trials[f"{name}-{arm}"]
            flags = record[arm]
            if trial["status"].startswith("timeout ") and flags == "-":
                pair.append(None)
            elif trial["status"] == "ok" and len(flags) == width and set(flags) <= {"0", "1"}:
                pair.append((flags.count("1"), trial))
            else:
                raise ValueError(f"Invalid status or grade for {name}-{arm}")
        suites.setdefault(group, []).append((width, pair))
    if set(grades) != expected or set(trials) != {f"{k}-{arm}" for k in expected for arm in "mg"}:
        raise ValueError("Unmatched cases")
    suites["all_questions"] = [
        p for group, cases in suites.items() if group != "controls" for p in cases
    ]
    suites["prompted"] = [p for group, cases in suites.items() if group in prompted for p in cases]
    for group, cases in suites.items():
        completed = [(width, pair) for width, pair in cases if pair and all(pair)]
        for i, arm in enumerate("mg"):
            results = [pair[i] for _, pair in completed]
            times = [float(trial["wall_s"]) for _, trial in results]
            wins = sum(pair[i][0] > pair[1 - i][0] for _, pair in completed)
            ties = sum(pair[i][0] == pair[1 - i][0] for _, pair in completed)
            yield [
                group,
                arm,
                len(cases),
                sum(pair[i] is None for _, pair in cases if pair),
                len(completed),
                sum(score for score, _ in results),
                sum(width for width, _ in completed),
                wins,
                ties,
                len(completed) - wins - ties,
                sum(int(t["skill_read"]) for _, t in results),
                sum(bool(int(t["mcp_nonempty"])) for _, t in results),
                sum(int(t["first_mcp_nonempty"]) for _, t in results),
                sum(int(t["mcp_responses"]) for _, t in results),
                sum(int(t["mcp_nonempty"]) for _, t in results),
                sum(int(t["mcp_errors"]) for _, t in results),
                sum(int(t["input"]) for _, t in results),
                sum(int(t["output"]) for _, t in results),
                round(statistics.median(times), 3) if times else "",
                round(sum(times), 2),
                sum(pair is None for _, pair in cases),
            ]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("results", type=Path)
    parser.add_argument("grades", type=Path)
    parser.add_argument(
        "--previous", action="store_true", help="Regrade the 0.4.0 suites without fresh.tsv"
    )
    args = parser.parse_args()
    out = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    out.writerow(
        [
            "suite",
            "arm",
            "scheduled",
            "timeouts",
            "paired",
            "points",
            "possible",
            "wins",
            "ties",
            "losses",
            "skill_reads",
            "with_candidates",
            "first_with_candidates",
            "mcp_responses",
            "mcp_nonempty",
            "mcp_errors",
            "input",
            "output",
            "median_s",
            "total_s",
            "discarded_pairs",
        ]
    )
    out.writerows(
        summarize(
            table(args.results, "case-arm"), table(args.grades, "case"), previous=args.previous
        )
    )


if __name__ == "__main__":
    main()
