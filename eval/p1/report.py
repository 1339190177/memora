"""Offline validation, paired wins/losses, and medians on the locked sets."""
from collections import defaultdict
from pathlib import Path
from statistics import median
import sys

from index import HERE, read


def validate(records):
    cases = read(HERE / "cases.tsv")
    paths = read(HERE / "paths.tsv")
    rows = defaultdict(dict)
    for row in records:
        group, provider, i = row["group"], row["provider"], int(row["id"])
        subset = rows[group, provider]
        assert i not in subset
        subset[i] = row
        case = (paths if group == "paths" else cases)[i-1]
        files = row["files5"].split(",")
        file = case["target"].split(":")[0] if group == "paths" else case["path"]
        assert int(row["file_rank5"]) == (files.index(file)+1 if file in files else 0)
        if provider == "auggie":
            assert row["symbol_rank12"] == "-"
            continue
        keys = row["symbols12"].split(",")
        assert len(keys) == 12
        assert list(dict.fromkeys(k.split(":")[0] for k in keys))[:5] == files
        nodes = row["nodes"].split("|")
        if group == "blind":
            assert nodes == [f"{file}:{case['line']}:{case['symbol']}"]
        else:
            expected = [case["entry"], case["target"]]
            if case["operation"] != "-":
                expected.insert(1, "src/web.rs:548")
                trace = row["evidence"].split("|")
                linked = trace[0] == case["operation"] and [trace[1], trace[3], trace[5]] == nodes
                assert int(row["linked"]) == linked
            assert [n.rsplit(":", 1)[0] for n in nodes] == expected
        ranks = [keys.index(n)+1 if n in keys else 0 for n in nodes]
        assert ranks == list(map(int, row["ranks"].split(",")))
        assert ranks[-1] == int(row["symbol_rank12"])
        if provider == "rerank":
            original = rows[group, "p1"][i]["symbols12"].split(",")
            position = int(row["selected_rank"])
            assert 1 <= position <= 8
            original.insert(0, original.pop(position-1))
            assert original == keys
    return rows


def report(rows, group, ids, providers):
    print(group, ids)
    counts = {}
    for provider in providers:
        data = rows[group, provider]
        assert set(data) == set(range(1, 17 if group == "paths" else 33))
        scores = {"file1": {i for i in ids if data[i]["file_rank5"] == "1"}}
        if provider != "auggie":
            scores["symbol1"] = {i for i in ids if data[i]["symbol_rank12"] == "1"}
            scores["recall8"] = {i for i in ids if 0 < int(data[i]["symbol_rank12"]) <= 8}
        if group == "paths":
            scores["path8"] = {i for i in ids if all(0 < int(r) <= 8 for r in data[i]["ranks"].split(","))}
            scores["linked8"] = {i for i in scores["path8"] if data[i]["linked"] == "1"}
        print(provider, {k: len(v) for k, v in scores.items()},
              "median ms", round(median(float(data[i]["ms"]) for i in ids), 1))
        counts[provider] = scores
    for a, b in [("p0", "types"), ("p0", "http"), ("p0", "p1"), ("p1", "rerank"),
                 ("auggie", "p1"), ("auggie", "rerank")]:
        if a not in counts or b not in counts:
            continue
        for k, left in counts[a].items():
            right = counts[b][k]
            if left != right:
                print(a, "->", b, k, "+", sorted(right-left), "-", sorted(left-right))


if __name__ == "__main__":
    folder = Path(sys.argv[1]) if len(sys.argv) > 1 else HERE
    rows = validate(read(folder / "results.tsv") + read(folder / "auggie.tsv"))
    base = ["p0", "types", "http", "p1"]
    for subset in [range(1, 11), range(11, 17), range(1, 17)]:
        report(rows, "paths", subset, base)
    report(rows, "blind", range(1, 33), base + ["rerank", "auggie"])
