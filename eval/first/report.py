"""Recompute strict hit metrics, paired changes, and latency from archived ranks."""
from collections import defaultdict
from math import ceil
from statistics import median
from pathlib import Path
import sys

from bench import HERE, PARENT, PROVIDERS, read


def validate(folder, group):
    paths = group == "paths"
    cases = read(HERE.parent / "p1/paths.tsv" if paths else HERE / "cases.tsv")
    records = read(folder / f"{group}.tsv")
    providers = PROVIDERS[:]
    if not paths:
        records += read(folder / "auggie.tsv")
        providers.append("auggie")
    rows = defaultdict(dict)
    for row in records:
        i, provider = int(row["id"]), row["provider"]
        assert provider in providers and row["group"] == group and i not in rows[provider]
        rows[provider][i] = row
        c = cases[i-1]
        target = c["target"].split(":")[0] if paths else c["path"]
        files = row["files5"].split(",")
        assert 1 <= len(files) <= 5 and len(set(files)) == len(files)
        assert int(row["file_rank5"]) == (files.index(target)+1 if target in files else 0)
        assert float(row["ms"]) > 0
        if provider == "auggie":
            assert row["symbol_rank12"] == "-"
            continue
        keys = row["symbols12"].split(",")
        assert len(keys) == 12
        assert list(dict.fromkeys(k.split(":")[0] for k in keys))[:5] == files
        nodes = row["nodes"].split("|")
        if paths:
            expected = [c["entry"], c["target"]]
            if c["operation"] != "-":
                expected.insert(1, "src/web.rs:548")
                trace = row["evidence"].split("|")
                linked = trace[0] == c["operation"] and [trace[1], trace[3], trace[5]] == nodes
                assert int(row["linked"]) == linked
            assert [n.rsplit(":", 1)[0] for n in nodes] == expected
        else:
            assert nodes == [f"{target}:{c['line']}:{c['symbol']}"]
        ranks = [keys.index(n)+1 if n in keys else 0 for n in nodes]
        assert ranks == list(map(int, row["ranks"].split(",")))
        assert ranks[-1] == int(row["symbol_rank12"])
    ids = set(range(1, len(cases)+1))
    for name in providers:
        assert set(rows[name]) == ids, (group, name, ids-set(rows[name]))
    for provider, parent in PARENT.items():
        for i, row in rows[provider].items():
            base = rows[parent][i]
            assert row["nodes"] == base["nodes"] and row["evidence"] == base["evidence"]
            expected = base["symbols12"].split(",")
            position = int(row["selected_rank"])
            assert 1 <= position <= 8
            if row["decision"] == "graph":
                assert provider == "fast" and position == 1
            else:
                assert row["decision"] == "selected"
            expected.insert(0, expected.pop(position-1))
            assert expected == row["symbols12"].split(",")
    return rows


def summary(rows, paths):
    scores = {}
    for provider, data in rows.items():
        s = scores[provider] = {}
        s["file1"] = {i for i, r in data.items() if r["file_rank5"] == "1"}
        if provider != "auggie":
            s["symbol1"] = {i for i, r in data.items() if r["symbol_rank12"] == "1"}
            s["symbol8"] = {i for i, r in data.items() if 0 < int(r["symbol_rank12"]) <= 8}
        if paths:
            s["path8"] = {i for i, r in data.items()
                          if all(0 < int(k) <= 8 for k in r["ranks"].split(","))}
            s["linked8"] = {i for i in s["path8"] if data[i]["linked"] == "1"}
        times = sorted(float(r["ms"]) for r in data.values())
        calls = sum(r.get("decision") == "selected" for r in data.values())
        print(provider, {k: len(v) for k, v in s.items()}, "median / p90 ms",
              f"{median(times):.2f}", times[ceil(len(times)*0.9)-1],
              "chat calls", calls if provider != "auggie" else "-")
    for a, b in [("p1", "first"), ("old_full", "first_full"), ("first", "first_full"),
                 ("first", "fast"), ("first_full", "fast"), ("old_full", "fast"),
                 ("auggie", "first"), ("auggie", "fast")]:
        if a not in scores:
            continue
        for k, left in scores[a].items():
            right = scores[b][k]
            if left != right:
                print(a, "->", b, k, "+", sorted(right-left), "-", sorted(left-right))
    for provider in ["old_full", "first_full"]:
        prior, fast = rows[provider], rows["fast"]
        diffs = [float(prior[i]["ms"])-float(fast[i]["ms"]) for i in prior]
        delta = 1-median(float(r["ms"]) for r in fast.values())/median(float(r["ms"]) for r in prior.values())
        print(provider, "-> fast median drop", f"{delta:.2%}", "paired median ms saved",
              f"{median(diffs):.2f}", "faster", sum(v > 0 for v in diffs))


if __name__ == "__main__":
    folder = Path(sys.argv[1]) if len(sys.argv) > 1 else HERE
    for group in ("paths", "blind"):
        print(group)
        summary(validate(folder, group), group == "paths")

    if (folder / "regression.tsv").exists():
        past = read(folder / "regression.tsv")
        for suite in ["rerank", "graph", "p1"]:
            for method in ["p1", "first"]:
                rows = [r for r in past if r["suite"] == suite and r["provider"] == method]
                assert sorted(int(r["id"]) for r in rows) == list(range(1, 33))
                ranks = [int(r["symbol_rank12"]) for r in rows]
                print("previous", suite, method, "file1", sum(int(r["file1"]) for r in rows),
                      "symbol1", ranks.count(1), "symbol8", sum(0 < k <= 8 for k in ranks))
    if (folder / "timing.tsv").exists():
        times = read(folder / "timing.tsv")
        for group in ["paths", "blind"]:
            runs = validate(folder, group)
            for method in PARENT:
                calls = [t for t in times if t["group"] == group and t["provider"] == method]
                expected = sorted(i for i, r in runs[method].items() if r["decision"] == "selected")
                assert sorted(int(t["id"]) for t in calls) == expected
                for t in calls:
                    assert float(t["prefill_ms"]) <= float(t["server_ms"]) <= float(runs[method][int(t["id"])]["ms"])+1
                if calls:
                    print("median per chat call", group, method, {
                        k: median(float(t[k]) for t in calls)
                        for k in ["tokens", "prefill_ms", "server_ms"]})
