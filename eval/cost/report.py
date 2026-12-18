"""Validate per-query ranks, optionally collect fresh runs, and emit a TSV summary."""

import argparse
import csv
import sys
from collections import defaultdict
from pathlib import Path
from statistics import mean, median

from bench import HERE, questions

REPOS = ("memora", "entrix", "pero")
RUNS = [("none", "base")] + [
    (model, mode) for model in ("1.7B", "4B", "35B") for mode in ("always", "auto")
]
AUGMENT = ("Augment", "mcp")


def rows(path):
    with path.open() as fp:
        return list(csv.DictReader(fp, delimiter="\t"))


def collect(folder):
    local, external = [], []
    for name in REPOS:
        for model, mode in RUNS:
            suffix = "base" if mode == "base" else f"{model}-{mode}"
            for r in rows(folder / f"{name}-{suffix}.tsv"):
                if (r["model"], r["mode"]) != (model, mode):
                    raise ValueError(f"Unexpected model or mode in {name}-{suffix}")
                local.append(dict(repository=name, **r))
        if name != "memora":
            external.extend(
                r
                for r in rows(folder / f"{name}-ready.tsv")
                if r["provider"] == "auggie"
            )
    for record in local + external:
        name = record.get("repository", record["group"])
        root = folder / name / "source"
        for p in record["files5"].split(","):
            if not (root / p).is_file():
                raise ValueError(f"Missing result in {name}: {p}")
    return local, external


def save(path, records):
    with path.open("w") as fp:
        writer = csv.DictWriter(
            fp, list(records[0]), delimiter="\t", lineterminator="\n"
        )
        writer.writeheader()
        writer.writerows(records)


def check(snapshot, records, expected):
    if [int(r["id"]) for r in records] != list(range(1, len(expected) + 1)):
        raise ValueError(f"Incomplete or out of order results for {snapshot}")
    for record, case in zip(records, expected, strict=True):
        paths = record["files5"].split(",")
        rank = paths.index(case["path"]) + 1 if case["path"] in paths else 0
        if (
            len(paths) != len(set(paths))
            or len(paths) > 5
            or rank != int(record["file_rank5"])
        ):
            raise ValueError(f"Invalid file rank for {snapshot} {record['id']}")
        if record["group"] != case["group"]:
            raise ValueError("Question group mismatch")
        if record.get("status") == "selected" and int(record["picked"]) not in range(
            1, 9
        ):
            raise ValueError("Invalid model choice")


def summary(records):
    ranks = [int(r["file_rank5"]) for r in records]
    times = [float(r["ms"]) for r in records]
    return [
        len(records),
        *[sum(0 < r <= k for r in ranks) for k in [1, 3, 5]],
        f"{mean(1 / r if r else 0 for r in ranks):.3f}",
        sum(r.get("status") == "selected" for r in records)
        if "status" in records[0]
        else "-",
        round(mean(times), 1),
        round(median(times), 1),
    ]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--collect",
        type=Path,
        help="replace stored results with verified runs from this folder",
    )
    args = parser.parse_args()
    local, external = (
        collect(args.collect)
        if args.collect
        else (rows(HERE / "results.tsv"), rows(HERE / "auggie.tsv"))
    )
    report = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    report.writerow(
        [
            "repository",
            "model",
            "mode",
            "n",
            "top1",
            "top3",
            "top5",
            "mrr5",
            "calls",
            "mean_ms",
            "median_ms",
        ]
    )
    arms = defaultdict(list)
    for r in local:
        arms[r["repository"], r["model"], r["mode"]].append(r)
    for r in external:
        arms[r["group"], *AUGMENT].append(r)
    for name in REPOS:
        gold = questions(name)
        base = arms[name, "none", "base"]
        for model, mode in RUNS + ([] if name == "memora" else [AUGMENT]):
            records = arms[name, model, mode]
            check(name, records, gold)
            if mode == "auto":
                for a, b in zip(records, base, strict=True):
                    if a["status"] != "selected" and any(
                        a[k] != b[k] for k in ["file_rank5", "symbol_rank12", "files5"]
                    ):
                        raise ValueError(
                            "Skipping the model changed the initial results"
                        )
            report.writerow([name, model, mode, *summary(records)])
            if name == "memora":
                report.writerow(
                    [
                        "memora-48",
                        model,
                        mode,
                        *summary([r for r in records if r["group"] != "dev"]),
                    ]
                )
    for model, mode in RUNS + [AUGMENT]:
        cross = arms["entrix", model, mode] + arms["pero", model, mode]
        report.writerow(["cross", model, mode, *summary(cross)])
        report.writerow(
            ["cross-38", model, mode, *summary([r for r in cross if r["id"] != "3"])]
        )
        # Also exclude ordinary words identical to the target name and an inline Rust test.
        excluded = {
            ("pero", "3"),
            ("entrix", "3"),
            ("pero", "6"),
            ("entrix", "8"),
            ("pero", "7"),
        }
        strict = [r for r in cross if (r["group"], r["id"]) not in excluded]
        report.writerow(["cross-35", model, mode, *summary(strict)])
    if args.collect:
        save(HERE / "results.tsv", local)
        save(HERE / "auggie.tsv", external)


if __name__ == "__main__":
    main()
