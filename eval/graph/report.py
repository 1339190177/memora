"""Validate and summarize paired ranks. Zero means outside the recorded window."""
from collections import defaultdict
from pathlib import Path
from statistics import median
import sys

from run import HERE, read


def measure(row):
    rank = row["symbol_rank12"]
    value = {"file1": row["file_rank5"] == "1"}
    if rank != "-":
        value.update(recall8=0 < int(rank) <= 8, symbol1=rank == "1")
    return value


def validate(rows):
    cases = {
        "graph": read(HERE / "cases.tsv"),
        "development": read(HERE.parent / "rerank/cases.tsv"),
        "diagnostic": [read(HERE.parent / "rerank/specific.tsv")[6]],
    }
    original = {}
    for row in rows:
        group, i = row["group"], int(row["id"])
        target = cases[group][i-1]
        paths = row["files5"].split(",")
        path = target["path"]
        assert int(row["file_rank5"]) == (paths.index(path)+1 if path in paths else 0)
        if row["provider"] == "auggie":
            assert row["symbol_rank12"] == "-"
            continue
        symbols = row["symbols12"].split(",")
        assert len(symbols) == len(set(symbols)) == 12
        assert list(dict.fromkeys(s.split(":", 1)[0] for s in symbols))[:5] == paths
        matches = []
        for rank, entry in enumerate(symbols, 1):
            file, line, name = entry.split(":", 2)
            if (file, line, name.split("::")[-1]) == (path, target["line"], target["symbol"]):
                matches.append(rank)
        assert int(row["symbol_rank12"]) == next(iter(matches), 0)
        if row["provider"] == "p0":
            original[group, i] = symbols
        if row["provider"] == "rerank":
            expected = original[group, i].copy()
            position = int(row["selected_rank"])
            assert 1 <= position <= 8
            expected.insert(0, expected.pop(position - 1))
            assert expected == symbols


def summarize(rows, group):
    variants = defaultdict(dict)
    for row in rows:
        if row["group"] != group:
            continue
        ranks = variants[row["provider"]]
        i = int(row["id"])
        assert i not in ranks
        ranks[i] = row
    expected = ["off", "old", "p0"]
    if group == "graph":
        expected += ["rerank", "auggie"]
    assert set(variants) == set(expected)
    print(group)
    for name in expected:
        ranks = variants[name]
        assert set(ranks) == set(range(1, 33))
        scores = {k: [i for i, r in ranks.items() if measure(r)[k]] for k in measure(ranks[1])}
        print(name, {k: len(v) for k, v in scores.items()},
              "median ms", round(median(float(r["ms"]) for r in ranks.values()), 1))
    pairs = [("off", "old"), ("off", "p0"), ("old", "p0")]
    if group == "graph":
        pairs += [("p0", "rerank"), ("auggie", "p0"), ("auggie", "rerank")]
    for a, b in pairs:
        for k in measure(variants[a][1]):
            left, right = [{i for i, row in variants[p].items() if measure(row)[k]} for p in [a, b]]
            print(a, "->", b, k, "+", sorted(right-left), "-", sorted(left-right))


if __name__ == "__main__":
    folder = Path(sys.argv[1]) if len(sys.argv) > 1 else HERE
    records = read(folder / "results.tsv") + read(folder / "auggie.tsv")
    validate(records)
    for group in ["development", "graph"]:
        summarize(records, group)
    for row in records:
        if row["group"] == "diagnostic":
            top = row["symbols12"].split(",")[:8]
            print(row["provider"], [x for x in top if x in (
                "web/models.js:6:checkModels", "src/web.rs:548:Workbench::dispatch",
                "src/models.rs:115:status")])
