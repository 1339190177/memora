"""Archive one run as TSV or recompute summary from the archived data."""
import argparse
import csv
import json
import math
from pathlib import Path
from statistics import median

ENGINES = ("fts", "wand", "exhaustive")
BUILDS = (*ENGINES[:2], "fts_ids", "wand_stored")
PHASES = ("snapshot", "build", "query", "verify", "audit")


def archive(raw, folder):
    folder.mkdir()
    data = [json.loads(line) for line in raw.read_text().splitlines()]
    for phase in PHASES:
        rows = [
            {key: value for key, value in row.items() if key != "phase"}
            for row in data if row["phase"] == phase
        ]
        if phase == "audit" and not rows:
            continue
        with (folder / f"{phase}.tsv").open("w") as stream:
            fields = sorted(rows[0], key=lambda k: k == "round")
            writer = csv.DictWriter(stream, fieldnames=fields, delimiter="\t", lineterminator="\n")
            writer.writeheader()
            writer.writerows(rows)


def latency(values):
    ordered = sorted(values)
    return f"{median(ordered):.3f}/{ordered[math.ceil(.95 * len(ordered)) - 1]:.3f}"


def report(folder, require_parity=False):
    def read(name):
        with (folder / f"{name}.tsv").open() as stream:
            return list(csv.DictReader(stream, delimiter="\t"))

    snapshot, = read("snapshot")
    print(snapshot)
    builds = read("build")
    aligned = any(row["engine"] == "aligned" for row in builds)
    engines = (*ENGINES, "porter", "score", "aligned") if aligned else ENGINES
    layouts = ("fts", "wand", "length", "aligned") if aligned else BUILDS
    build_count = len(builds) // len(layouts)
    assert build_count and len(builds) == build_count * len(layouts)
    for engine in layouts:
        rows = [r for r in builds if r["engine"] == engine]
        assert sorted(int(r["round"]) for r in rows) == list(range(build_count))
        sec = median(float(r["ms"]) for r in rows) / 1000
        size = median(int(r["bytes"]) for r in rows) / 2**20
        docs = int(snapshot["definitions"]) + int(snapshot["passages"])
        print(f"{engine:12} {sec:.3f} s {size:.2f} MiB {docs / sec:,.0f} docs/s")

    queries = read("query")
    verify = read("verify")
    ids = {q["id"] for q in queries}
    rounds = max(int(q["round"]) for q in queries)
    assert len(ids) == int(snapshot["cases"])
    expected = {(str(n), i) for i in ids for n in range(1, rounds + 1)}
    assert {(r["round"], r["id"]) for r in verify} == expected
    assert len(verify) == len(expected)
    assert len(queries) == len(expected) * len(engines)
    checks = ["defs", "passages", "def_set", "passage_set", "pipeline"]
    if aligned:
        checks.extend(["porter_pipeline", "score_pipeline", "aligned_defs",
                       "aligned_passages", "aligned_pipeline"])
        audit = read("audit")
        for table in ("code_terms", "code_passages"):
            assert {r["id"] for r in audit if r["table"] == table and r["main"] == "True"} == ids
        for main in ("True", "False"):
            rows = [r for r in audit if r["main"] == main]
            print("main" if main == "True" else "extra", "calls", len(rows),
                  "matches", sum(int(r["expected"]) for r in rows),
                  "order mismatches", sum(r["ordered"] != "True" for r in rows),
                  "score or order mismatches", sum(r["equal"] != "True" for r in rows),
                  "max delta where ordered",
                  max((float(r["max_delta"]) for r in rows if r["max_delta"]), default=None))
    for field in checks:
        differing = [v["id"] for v in verify if v[field] != "True"]
        print(field, "mismatches", len(differing), sorted(set(differing), key=lambda v: (len(v), v)))

    if require_parity:
        if not aligned:
            raise ValueError("no aligned measurements")
        for row in audit:
            if (row["equal"] != "True" or row["ordered"] != "True"
                    or row["expected"] != row["actual"] or float(row["max_delta"]) != 0):
                raise ValueError(f"score mismatch in {row}")
        for row in verify:
            if not all(row[key] == "True" for key in ("aligned_defs", "aligned_passages", "aligned_pipeline")):
                raise ValueError(f"top-k or pipeline mismatch in {row}")

    hits = {}
    symbol_hits = {}
    costs = {}
    print("scope engine n raw_p50/p95_ms search_p50/p95_ms file@1/3/5/12 symbol@1/5/12 candidate_file_defs/passages/union")
    for scope in ["all", "zh", "en"]:
        for engine in engines:
            rows = [r for r in queries if r["engine"] == engine and scope in ("all", r["lang"])]
            if scope == "all":
                assert {(r["round"], r["id"]) for r in rows} == expected
            if not rows:
                continue
            raw = latency(float(r["def_ms"]) + float(r["passage_ms"]) for r in rows)
            search = latency(float(r["ms"]) for r in rows)
            cases = {r["id"]: r for r in rows}
            for r in rows:
                for field in ("rank", "symbol_rank", "lang", "def_rank", "passage_rank"):
                    assert cases[r["id"]][field] == r[field], "unstable ranking or language"
            def hit(k, field="rank"):
                return {i for i, r in cases.items() if r[field] and int(r[field]) <= k}
            files = [len(hit(k)) for k in (1, 3, 5, 12)]
            symbols = [len(hit(k, "symbol_rank")) for k in (1, 5, 12)]
            defs = {i for i, r in cases.items() if r["def_rank"]}
            passages = {i for i, r in cases.items() if r["passage_rank"]}
            print(scope, engine, len(cases), raw, search, files, symbols,
                  [len(defs), len(passages), len(defs | passages)])
            if scope == "all":
                hits[engine] = hit(5)
                symbol_hits[engine] = hit(5, "symbol_rank")
                costs[engine] = {i: median(float(r["ms"]) for r in rows if r["id"] == i) for i in ids}
    pairs = [("wand", "fts"), ("fts", "wand")]
    if aligned:
        pairs.extend([("aligned", "fts"), ("fts", "aligned"), ("aligned", "wand"),
                      ("wand", "aligned")])
    for a, b in pairs:
        print(a, "unique @5", sorted(hits[a] - hits[b], key=lambda v: (len(v), v)),
              "unique symbol @5", sorted(symbol_hits[a] - symbol_hits[b], key=lambda v: (len(v), v)),
              "faster search", sum(costs[a][i] < costs[b][i] for i in ids))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--require-parity", action="store_true",
                        help="fail on any aligned order, score, or payload mismatch")
    parser.add_argument("raw", type=Path, nargs="?")
    parser.add_argument("folder", type=Path)
    args = parser.parse_args()
    if args.raw:
        archive(args.raw, args.folder)
    report(args.folder, args.require_parity)
