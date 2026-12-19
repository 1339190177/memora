"""Recompute paired retrieval and wall-time metrics from the checked-in TSV."""
import argparse
import csv
import json
from collections import defaultdict
from math import ceil
from pathlib import Path
from statistics import mean, median


def p95(values):
    return sorted(values)[ceil(0.95 * len(values)) - 1]


def load(filename="ranks.tsv"):
    cases = defaultdict(list)
    with Path(__file__).with_name(filename).open(encoding="utf-8") as stream:
        for row in csv.DictReader(stream, delimiter="\t"):
            for stage in ("base", "after"):
                for key in ("ranks", "ms", "symbols", "expanded"):
                    field = stage + "_" + key
                    row[field] = json.loads(row[field])
                    assert len(row[field]) == 3
                assert min(row[stage + "_ms"]) > 0
            assert len({len(r) for s in ("base", "after") for r in row[s + "_ranks"]}) == 1
            group = row["suite"]
            cases[group].append(row)
            if group in ("RepoQA", "ContextBench"):
                cases["main"].append(row)
                if len(row["base_ranks"][0]) > 1:
                    cases["multi"].append(row)
                if row["group"] == "python":
                    cases["public_python"].append(row)
            if group == "blind" and row["group"] == "Python":
                cases["pero_python"].append(row)
    expected = {"RepoQA":120, "ContextBench":50, "independent":40, "blind":48, "expanded":100}
    for name, count in expected.items():
        rows = cases[name]
        assert len(rows) == len({r["id"] for r in rows}) == count, name
    return cases


def metrics(rows, stage):
    ranks = [r[stage + "_ranks"][0] for r in rows]
    hits = [sum(0 < pos <= 5 for pos in rs) for rs in ranks]
    times = [median(r[stage + "_ms"]) for r in rows]
    symbols = [r[stage + "_symbols"][0] for r in rows]
    return (
        sum(1 in rs for rs in ranks),
        sum(h > 0 for h in hits),
        round(100 * mean(h / len(rs) for h, rs in zip(hits, ranks)), 2),
        sum(h == len(rs) for h, rs in zip(hits, ranks)),
        symbols.count(1) if None not in symbols else "-",
        sum(bool(s) for s in symbols) if None not in symbols else "-",
        round(median(times), 2),
        p95(times),
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--fts", action="store_true", help="Check the paired FTS5 replay")
    args = parser.parse_args()
    cases = load("fts.tsv" if args.fts else "ranks.tsv")
    if args.fts:
        original = load()
        for name in ("main", "independent", "blind", "expanded"):
            previous = {row["id"]: row for row in original[name]}
            for row in cases[name]:
                for field in ("ranks", "symbols"):
                    before = row["base_" + field]
                    prior = previous[row["id"]]["after_" + field]
                    if not prior == before == row["after_" + field]:
                        raise ValueError(f"{name} {row['id']} changed {field}")
        print("All 358 paired file ranks and annotated Pero symbol ranks match across three rounds.")
    for name, rows in cases.items():
        print(name, len(rows), "Hit1 Hit5 Recall5% Complete5 Symbol1 Symbol12 P50 P95")
        for stage in ("base", "after"):
            print(stage, *metrics(rows, stage))
            if name in ("blind", "expanded", "pero_python"):
                equivalent = sum(int(r[stage + "_equivalent_first"]) for r in rows)
                print("  byte-equivalent file Hit@1", equivalent)
        delta = [median(r["after_ms"]) - median(r["base_ms"]) for r in rows]
        print("paired delta P50/P95", round(median(delta), 2), round(p95(delta), 2))
        for k in (1, 5):
            changes = defaultdict(list)
            for r in rows:
                before, after = [
                    any(0 < x <= k for x in r[s + "_ranks"][0]) for s in ("base", "after")
                ]
                if before != after:
                    changes[after].append(r["id"])
            print(f"Hit@{k}", "+", *changes[True], "-", *changes[False])
