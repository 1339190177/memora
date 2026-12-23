"""Run P1, first-hit ranking and both rerankers against one frozen database."""
import argparse
import csv
from pathlib import Path
import sqlite3
import sys
from time import perf_counter

from index import HERE, read, run, verify_index
from sample import sample
sys.path.append(str(HERE.parent / "p1"))
from run import inspect, key

PARENT = {"old_full": "p1", "first_full": "first", "fast": "first"}
PROVIDERS = ["p1", "first", *PARENT]


def evaluate(args):
    cases = read(HERE.parent / "p1/paths.tsv" if args.group == "paths" else HERE / "cases.tsv")
    db = sqlite3.connect(args.work / "bench.db")
    verify_index(db, args.work)
    if args.group == "blind":
        labels = [(c["path"], c["symbol"], int(c["line"])) for c in cases]
        if args.replay:
            for label in labels:
                count, = db.execute("""SELECT count(*) FROM code_symbol s JOIN code_file f ON s.file=f.id
                    WHERE f.path=? AND s.name=? AND s.first_line=? AND s.kind='function'""", label).fetchone()
                if count != 1:
                    raise ValueError(f"Unresolved frozen target {label}")
        else:
            assert [(p, s, line) for _, p, s, line, _ in sample(db)] == labels
        assert all(c["symbol"].lower() not in c["query"].lower() and c["path"] not in c["query"]
                   for c in cases)
    args.out.mkdir(parents=True, exist_ok=True)
    path = args.out / (args.group + ".tsv")
    previous = {(r["provider"], int(r["id"])): r for r in read(path)} if path.exists() else {}
    with path.open("a") as f:
        w = csv.writer(f, delimiter="\t", lineterminator="\n")
        if not f.tell():
            w.writerow("provider group id file_rank5 symbol_rank12 ms selected_rank nodes ranks linked evidence files5 symbols12 decision".split())
        for i, case in enumerate(cases, 1):
            offset = (i-1) % 3
            models = list(PARENT)
            for provider in ["p1", "first"] + models[offset:] + models[:offset]:
                if provider not in args.providers or (provider, i) in previous:
                    continue
                binary = {"p1": args.baseline, "old_full": args.baseline, "first": args.first,
                          "first_full": args.first, "fast": args.fast}[provider]
                start = perf_counter()
                result = run(args.work, binary, "code", case["query"], "--limit", "12",
                             *(["--rerank"] if provider in PARENT else []))
                ms = round((perf_counter() - start)*1000, 1)
                if result["offline"] or not result["semantic"] or result["history"] or result["stale"]:
                    raise RuntimeError(f"Invalid response on {provider} {i}")
                hits = result["hits"]
                keys = list(map(key, hits))
                picked, status = "-", "-"
                if provider in PARENT:
                    decision = result["rerank"]
                    status = decision["status"]
                    if status not in (["selected", "graph"] if provider == "fast" else ["selected"]):
                        raise RuntimeError(f"Rerank failed on {i}: {decision}")
                    picked = decision.get("original_rank", 1)
                    expected = previous[PARENT[provider], i]["symbols12"].split(",")
                    expected.insert(0, expected.pop(picked - 1))
                    assert 1 <= picked <= 8 and expected == keys
                nodes, linked, trace = inspect(db, case, result)
                ranks = [keys.index(node)+1 if node in keys else 0 for node in nodes]
                paths = list(dict.fromkeys(h["path"] for h in hits))[:5]
                target = nodes[-1].split(":")[0]
                symbols = ",".join(keys)
                w.writerow([provider, args.group, i, paths.index(target)+1 if target in paths else 0,
                            ranks[-1], ms, picked, "|".join(nodes), ",".join(map(str, ranks)),
                            linked, trace, ",".join(paths), symbols, status])
                f.flush()
                previous[provider, i] = dict(symbols12=symbols)


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__)
    for name in ["work", "baseline", "first", "fast", "out"]:
        ap.add_argument("--" + name, type=Path, required=name in ("work", "out"))
    ap.add_argument("--replay", action="store_true",
                    help="Verify the frozen targets directly when the parser's symbol population has changed")
    ap.add_argument("--group", choices=["paths", "blind"], required=True)
    ap.add_argument("--providers", nargs="+", choices=PROVIDERS, default=PROVIDERS)
    evaluate(ap.parse_args())
