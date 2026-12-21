"""Validate and summarize published rows with only the Python standard library."""
import csv
import json
import random
import sys
from collections import Counter, defaultdict
from pathlib import Path
from statistics import mean, median

from retrieve import HERE, cases

CAPS = (2048, 4096, 8192)
TASKS = {(t["id"], lang): t for t, lang, _ in cases()}


def load(directory, name, groups, budgets):
    with (directory / name).open() as f:
        records = list(csv.DictReader(f, delimiter="\t"))
    expected = {(e, b, *q) for e in groups for b in budgets for q in TASKS}
    for row in records:
        k = row["id"], row["lang"]
        b = int(row.get("budget", 0))
        expected.remove((row["engine"], b, *k))
        assert all(TASKS[k][f] == row[f] for f in ("kind", "repo"))
        if b:
            assert 0 <= int(row["used"]) <= b
            assert len(json.loads(row["actions"])) == int(row["calls"])
            if row["kind"] == "N":
                assert row["passed"] == row["unknown"]
            else:
                assert row["passed"] == str(int(row["correct"] == row["cited"] == "1"))
                if row["cited"] == "1":
                    assert row["coverage"] == "11"
                    assert all(TASKS[k][a] in json.loads(row["refs"]) for a in ("a", "b"))
        else:
            for layout in ("raw", "src"):
                masks = [row[layout + str(cap)] for cap in CAPS] + [row["full"]]
                assert all(s == "-" if row["kind"] == "N" else s in ("00", "01", "10", "11")
                           for s in masks)
                for col in zip(*masks):
                    assert list(col) == sorted(col)
    assert not expected, sorted(expected)[:3]
    return records


def paired(rows, column, hit, first="memora", second="auggie"):
    by_id = defaultdict(dict)
    for r in rows:
        if r["kind"] != "N":
            by_id[r["id"], r["lang"]][r["engine"]] = int(r[column] == hit)
    counts = Counter((v[first], v[second]) for v in by_id.values())
    # Keep both wordings together when resampling each underlying task.
    delta = defaultdict(int)
    for (i, _), v in by_id.items():
        delta[i] += v[first] - v[second]
    rng = random.Random(20261220)
    values = list(delta.values())
    samples = sorted(sum(rng.choices(values, k=len(values))) for _ in range(10000))
    assert len(values) == 50 and len(by_id) == 100
    print(column, first, second, "both/first/second/neither",
          *(counts[k] for k in [(1, 1), (1, 0), (0, 1), (0, 0)]),
          "delta, CI (pp)", sum(values), samples[249], samples[9749])


def report(directory):
    engines = ("memora", "auggie")
    results = load(directory, "retrieval.tsv", engines, [0])
    wide = load(directory, "wide.tsv", ["wide"], [0])
    print("source: raw 2/4/8K, normalized 2/4/8K, full, raw 4K lines, all files")
    for engine in (*engines, "wide"):
        block = [r for r in results + wide if r["engine"] == engine]
        ms = sorted(float(r["ms"]) for r in block)
        print(engine, "P50/P95 ms", median(ms), ms[113], "median tokens",
              median(int(r["tokens"]) for r in block))
        for tag in ("all", "S", "X", "T", "zh", "en", "requests", "cobra", "express"):
            rows = [r for r in block if r["kind"] != "N"
                    and tag in ("all", r["kind"], r["repo"], r["lang"])]
            print(tag, len(rows), *(sum(r[layout + str(b)] == "11" for r in rows)
                                    for layout in ("raw", "src") for b in CAPS),
                  sum(r["full"] == "11" for r in rows),
                  sum(r["raw4096"].count("1") for r in rows),
                  sum(int(r["rank_a"]) * int(r["rank_b"]) > 0 for r in rows))
    for key in ("raw2048", "raw4096", "raw8192", "src4096"):
        paired(results, key, "11")
    if not (directory / "agents.tsv").exists():
        print("No agents.tsv, retrieval rows only.")
        return
    agents = load(directory, "agents.tsv", ("base", *engines), CAPS)
    extra = load(directory, "wide-agents.tsv", ["wide"], [4096])
    print("agent: budget engine evidence correct refs pass abstain-positive abstain-negative",
          "mean-tools median-tokens credits(120) S/X/T zh/en")
    for cap in CAPS:
        block = [r for r in agents + extra if int(r["budget"]) == cap]
        for engine in dict.fromkeys(r["engine"] for r in block):
            all_rows = [r for r in block if r["engine"] == engine]
            rows = [r for r in all_rows if r["kind"] != "N"]
            print(cap, engine, sum(r["coverage"] == "11" for r in rows),
                  *(sum(int(r[k]) for r in rows) for k in ("correct", "cited", "passed", "unknown")),
                  sum(int(r["unknown"]) for r in all_rows if r["kind"] == "N"),
                  round(mean(int(r["calls"]) for r in rows), 2),
                  median(int(r["used"]) for r in rows),
                  round(sum(float(r["credits"]) for r in all_rows), 2),
                  *(sum(int(r["passed"]) for r in rows if tag in (r["kind"], r["lang"]))
                    for tag in ("S", "X", "T", "zh", "en")))
        paired(block, "passed", "1")
        if cap == 4096:
            paired(block, "passed", "1", "memora", "base")
            paired(block, "passed", "1", "wide", "memora")
            initial = {(r["engine"], r["id"], r["lang"]): r["src2048"]
                       for r in results + wide if r["kind"] != "N"}
            print("engine: initial pass, recovered, missing lines, wrong answer, missed refs")
            for engine in (*engines, "wide"):
                counts = Counter()
                for r in block:
                    if r["engine"] != engine or r["kind"] == "N":
                        continue
                    seed = initial[engine, r["id"], r["lang"]]
                    if r["passed"] == "1":
                        counts["initial" if seed == "11" else "recovered"] += 1
                    elif r["coverage"] != "11":
                        counts["missing"] += 1
                    elif r["correct"] != "1":
                        counts["answer"] += 1
                    else:
                        counts["refs"] += 1
                assert sum(counts.values()) == 100
                print(engine, *(counts[k] for k in ("initial", "recovered", "missing", "answer", "refs")))


if __name__ == "__main__":
    report(Path(sys.argv[1]) if len(sys.argv) > 1 else HERE)
