"""Score saved tables, or regenerate from paired MCP replays with --replay DIR."""
import csv
import json
import statistics
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
MODES = ("baseline", "history", "graph", "roles", "all")


def regenerate(directory, multi):
    name = "multi" if multi else "jsonl"
    cases = {}
    for mode in MODES:
        with (directory / f"{mode}.{name}").open() as stream:
            cases[mode] = {row["id"]: row for row in map(json.loads, stream)}
        assert cases[mode].keys() == cases["baseline"].keys()
    table = "multi.tsv" if multi else "pero.tsv"
    with (HERE / table).open("w") as stream:
        writer = csv.writer(stream, delimiter="\t", lineterminator="\n")
        writer.writerow(["id", *(["sha"] if multi else ["lang", "gold"]), *MODES])
        for key, ref in cases["baseline"].items():
            row = [key, ref["sha"]] if multi else [key, ref["lang"], json.dumps(ref["gold"])]
            for mode in MODES:
                case = cases[mode][key]
                assert case["gold"] == ref["gold"]
                if multi:
                    assert case["sha"] == ref["sha"] and case["base"]["paths"] == ref["base"]["paths"]
                    paths = case["new"]["paths"]
                    data = [paths.index(p)+1 if p in paths else 0 for p in ref["gold"]]
                else:
                    assert case["lang"] == ref["lang"]
                    data = [case["rank"], *(case["interval"] or [0, 0]), case.get("size", 0)]
                row.append(json.dumps(data))
            writer.writerow(row)


def read(table, count):
    with (HERE / table).open() as stream:
        rows = list(csv.DictReader(stream, delimiter="\t"))
    assert len(rows) == len({r["id"] for r in rows}) == count
    return rows


def recall(ranks):
    return sum(0 < n <= 5 for n in ranks) / len(ranks)


if sys.argv[1:] and sys.argv[1] == "--replay":
    for multi in (True, False):
        regenerate(Path(sys.argv[2]), multi)

pero, tasks = read("pero.tsv", 48), read("multi.tsv", 29)
for mode in MODES:
    covered = dict(zh=0, en=0)
    sizes = []
    for row in pero:
        rank, start, end, size = json.loads(row[mode])
        a, b = json.loads(row["gold"])
        if rank:
            sizes.append(size)
            covered[row["lang"]] += start <= a and end >= b
    ranks = [json.loads(row[mode]) for row in tasks]
    scores = list(map(recall, ranks))
    oracle = statistics.mean(min(5, sum(n > 0 for n in r)) / len(r) for r in ranks)
    delta = [s - recall(json.loads(r["baseline"])) for r, s in zip(tasks, scores)]
    print(mode, covered, "bytes", sum(sizes), "top1/hit5/full5", sum(1 in r for r in ranks),
          sum(s > 0 for s in scores), scores.count(1), "recall/oracle",
          f"{statistics.mean(scores):.2%}", f"{oracle:.2%}", "up/down",
          sum(d > 0 for d in delta), sum(d < 0 for d in delta))
    if mode == "all":
        print("Recall if C37 and C50 keep baseline ranks",
              f"{statistics.mean(s - d if r['id'] in ('C37','C50') else s for s, d, r in zip(scores, delta, tasks)):.2%}")

timing = read("timing.tsv", 29)
for key in list(timing[0])[1:]:
    print(key, statistics.median(float(r[key]) for r in timing))
