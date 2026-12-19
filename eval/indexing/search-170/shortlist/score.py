"""Recompute macro file metrics and paired timings from ranks.tsv, Python 3."""

import csv
import json
import math
from pathlib import Path
from statistics import mean, median

ROOT = Path(__file__).resolve().parent
A = ("base", "rank", "types", "frames", "tests", "defaults")
B = ("base2", "defaults2", "shared", "final")


def load():
    with (ROOT / "ranks.tsv").open(encoding="utf-8") as f:
        for row in csv.DictReader(f, delimiter="\t"):
            row["gold"] = json.loads(row["gold"])
            assert row["gold"] and len(row["gold"]) == len(set(row["gold"]))
            for stage in A + B + ("au",):
                for field in ("_ms", "_ranks"):
                    key = stage + field
                    row[key] = json.loads(row[key])
                if stage == "au" and row["suite"] == "independent":
                    continue
                assert len(row[stage + "_ranks"]) == len(row["gold"])
                times = row[stage + "_ms"]
                assert len(times) == (1 if stage == "au" else 3)
                assert all(math.isfinite(ms) and ms > 0 for ms in times)
            yield row


def covered(row, stage, k):
    return {
        p for p, rank in zip(row["gold"], row[stage + "_ranks"]) if 0 < rank <= k
    }


def score(rows, stage):
    result = []
    for k in (1, 5):
        counts = [len(covered(row, stage, k)) for row in rows]
        result.append(sum(n > 0 for n in counts))
        recall = mean(n / len(row["gold"]) for n, row in zip(counts, rows))
        result.append(round(recall * 100, 2))
    return result


def timing(rows, stage, before=None):
    def delta(row):
        ms = median(row[stage + "_ms"])
        return ms - median(row[before + "_ms"]) if before else ms

    values = sorted(map(delta, rows))
    p95 = values[math.ceil(0.95 * len(values)) - 1]
    return [round(t, 2) for t in (median(values), p95, values[-1])]


def changes(rows, before, after):
    for k in (1, 5):
        gained, lost, files_in, files_out = [], [], [], []
        for row in rows:
            a, b = (covered(row, stage, k) for stage in (before, after))
            case = row["id"]
            if bool(a) != bool(b):
                (gained if b else lost).append(case)
            if b - a:
                files_in.append(case)
            if a - b:
                files_out.append(case)
        print(f"  Hit@{k} +{gained} -{lost}")
        if k == 5:
            print(f"  Files +{files_in} -{files_out}")


if __name__ == "__main__":
    data = list(load())
    main = [r for r in data if r["suite"] != "independent"]
    assert len(data) == 210 and len(main) == 170
    for group in ("main", "RepoQA", "ContextBench", "multi", "independent"):
        if group == "main":
            rows = main
        elif group == "multi":
            rows = [r for r in main if len(r["gold"]) > 1]
        else:
            rows = [r for r in data if r["suite"] == group]
        print(group, len(rows), "Hit1 Recall1 Hit5 Recall5 P50 P95 Max [delta]")
        for batch in (A, B, ("au",)):
            before = None
            for stage in batch:
                if stage == "au" and group == "independent":
                    continue
                delta = timing(rows, stage, before) if before else ""
                print(stage, *score(rows, stage), *timing(rows, stage), delta)
                if before and group in ("main", "independent"):
                    changes(rows, before, stage)
                before = stage
        print("Final minus paired base", timing(rows, "final", "base2"))
        if group in ("main", "independent"):
            changes(rows, "base2", "final")
