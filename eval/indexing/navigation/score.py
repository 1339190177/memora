"""Reduce replay JSONL to target ranks, without publishing non-target paths."""
import csv
import json
import math
import statistics
import sys

rows = []
if sys.argv[1].endswith(".tsv"):
    with open(sys.argv[1]) as stream:
        for row in csv.DictReader(stream, delimiter="\t"):
            for mode in ("base","new"):
                row[mode] = json.loads(row[mode])
                row[mode+"_ms"] = float(row[mode+"_ms"])
            rows.append(row)
else:
    with open(sys.argv[1]) as stream:
        for item in map(json.loads, stream):
            row = {"id": item["id"], "sha": item["sha"]}
            for mode in ("base", "new"):
                paths = item[mode]["paths"]
                assert len(paths) == len(set(paths))
                row[mode] = [paths.index(p)+1 if p in paths else 0 for p in item["gold"]]
                row[mode+"_ms"] = item[mode]["ms"]
            rows.append(row)
assert len({r["id"] for r in rows}) == len(rows) == 170
if len(sys.argv) > 2:
    with open(sys.argv[2], "w") as f:
        table = csv.DictWriter(f, fieldnames=list(rows[0]), delimiter="\t", lineterminator="\n")
        table.writeheader()
        table.writerows(rows)
for name, subset in [("all", rows), ("RepoQA", [r for r in rows if r["id"].startswith("R")]),
                     ("ContextBench", [r for r in rows if r["id"].startswith("C")]),
                     ("multi", [r for r in rows if len(r["base"]) > 1])]:
    for mode in ("base", "new"):
        times = sorted(r[mode+"_ms"] for r in subset)
        print(name, mode, "P50/P95", round(statistics.median(times), 2), times[math.ceil(.95*len(times))-1])
        for k in (1,5,12):
            fractions = [sum(0 < i <= k for i in r[mode])/len(r[mode]) for r in subset]
            print(k, "hit", sum(bool(v) for v in fractions), "full", fractions.count(1),
                  "recall", round(statistics.mean(fractions)*100, 2))
for r in rows:
    if r["base"] != r["new"]:
        print(r["id"], r["base"], r["new"])
