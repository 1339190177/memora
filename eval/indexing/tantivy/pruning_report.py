"""Validate the exact-pruning run and retain rounded per-round times in microseconds."""
import argparse
import csv
import json
import math
from collections import defaultdict
from pathlib import Path
from statistics import median

ENGINES = ("fts", "aligned", "scan", "bmw", "maxscore")
METHODS = ENGINES[2:]
TABLES = ("code_terms", "code_passages")


def write(folder, name, rows):
    with (folder / f"{name}.tsv").open("w") as stream:
        writer = csv.DictWriter(stream, fieldnames=list(rows[0]), delimiter="\t", lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)


def group(rows, keys, fields, rounds):
    grouped = defaultdict(list)
    for row in rows:
        grouped[tuple(row[key] for key in keys)].append(row)
    result = []
    for identity, batch in sorted(grouped.items()):
        assert [r["round"] for r in batch] == list(range(1, rounds + 1))
        compact = dict(zip(keys, identity))
        for field in fields:
            compact["elapsed_us" if field == "ms" else field.removesuffix("_ms") + "_us"] = ",".join(
                str(round(r[field] * 1000, 3)) for r in batch
            )
        result.append(compact)
    return result


def archive(raw, folder):
    data = defaultdict(list)
    for line in raw.read_text().splitlines():
        row = json.loads(line)
        data[row.pop("phase")].append(row)
    snapshot, = data["snapshot"]
    verified, = data["verified"]  # Only emitted after every exact comparison succeeded.
    assert snapshot["cases"] == verified["cases"]
    rounds = verified["rounds"]
    queries = group(data["query"], ("id", "engine", "lang", "rank", "symbol_rank"),
                    ("def_ms", "passage_ms", "ms"), rounds)
    sweep = group(data["sweep"], ("id", "engine", "k"), ("ms",), rounds)
    folder.mkdir()
    write(folder, "snapshot", [dict(snapshot, **verified)])
    write(folder, "build", data["build"])
    write(folder, "query", queries)
    write(folder, "sweep", sweep)
    write(folder, "audit", data["audit"])


def times(row, key="elapsed_us"):
    return [float(t) / 1000 for t in row[key].split(",")]


def raw(row):
    return [a + b for a, b in zip(times(row, "def_us"), times(row, "passage_us"))]


def stats(values):
    ordered = sorted(values)
    return f"{median(ordered):.3f}/{ordered[math.ceil(len(ordered) * .95)-1]:.3f}"


def report(folder):
    def read(name):
        with (folder / f"{name}.tsv").open() as stream:
            return list(csv.DictReader(stream, delimiter="\t"))

    snap, = read("snapshot")
    print(snap)
    rounds = int(snap["rounds"])
    for kind in ("fts", "aligned", "open_blocks"):
        builds = [r for r in read("build") if r["engine"] == kind]
        print(kind, "ms", round(median(float(r["ms"]) for r in builds), 2),
              "MiB", round(median(int(r["bytes"]) for r in builds) / 2**20, 3))

    queries = read("query")
    ids = {r["id"] for r in queries}
    assert len(ids) == int(snap["cases"])
    assert len(queries) == len(ids) * len(ENGINES)
    assert len({(r["id"], r["lang"], r["rank"], r["symbol_rank"]) for r in queries}) == len(ids)
    for r in queries:
        assert all(len(times(r, key)) == rounds for key in ("def_us", "passage_us", "elapsed_us"))

    raw_cost, full_cost = {}, {}
    print("scope engine raw_p50/p95 full_p50/p95 file@5 symbol@5")
    for scope in ["all", "zh", "en"]:
        for name in ENGINES:
            rows = [r for r in queries if r["engine"] == name and scope in ("all", r["lang"])]
            if scope == "all":
                assert {r["id"] for r in rows} == ids
                raw_cost[name] = {r["id"]: median(raw(r)) for r in rows}
                full_cost[name] = {r["id"]: median(times(r)) for r in rows}
            if rows:
                print(scope, name, stats(t for r in rows for t in raw(r)),
                      stats(t for r in rows for t in times(r)),
                      *(sum(0 < int(r[key] or 0) <= 5 for r in rows) for key in ("rank", "symbol_rank")))
    for a, b in [("bmw", "scan"), ("maxscore", "scan"), ("maxscore", "bmw"),
                 ("maxscore", "aligned"), ("maxscore", "fts")]:
        print(a, "faster than", b, "raw/full",
              *(sum(cost[a][i] < cost[b][i] for i in ids) for cost in (raw_cost, full_cost)))

    audit = read("audit")
    main = [r for r in audit if r["main"] == "True"]
    assert {(r["id"], r["table"], r["engine"], int(r["limit"])) for r in main} == {
        (i, table, name, k) for i in ids for table, limit in zip(TABLES, (150, 600))
        for name in METHODS for k in (0, 1, 10, limit, 1000)
    }
    for row in audit:
        k = int(row["limit"])
        n = int(row["matches"])
        assert int(row["checked"]) == (min(k, n) if k else n)
        if row["fallback"] == "False":
            assert int(row["checked"]) <= int(row["scored"]) <= n
    for name in METHODS:
        rows = [r for r in audit if r["engine"] == name and r["production"] == "True"]
        active = [r for r in rows if r["fallback"] == "False"]
        print(name, "active/fallback", len(active), len(rows) - len(active),
              "matches/scored/windows/skipped/pivots/optional",
              *(sum(int(r[key]) for r in active)
                for key in ("matches", "scored", "windows", "skipped", "pivots", "optional")))
        print("all matches incl fallback", sum(int(r["matches"]) for r in rows))

    sweep = read("sweep")
    for k in (1, 10, 1000):
        for name in METHODS:
            rows = [r for r in sweep if r["engine"] == name and int(r["k"]) == k]
            assert {r["id"] for r in rows} == ids and len(rows) == len(ids)
            assert all(len(times(r)) == rounds for r in rows)
            print(k, name, stats(t for r in rows for t in times(r)))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("raw", type=Path, nargs="?")
    parser.add_argument("folder", type=Path)
    args = parser.parse_args()
    if args.raw:
        archive(args.raw, args.folder)
    report(args.folder)
