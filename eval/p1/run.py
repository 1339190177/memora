"""Run fixed Graph P1 comparisons. Resume interrupted model runs by case ID."""
import argparse
import csv
import json
from pathlib import Path
import sqlite3
from time import perf_counter

from index import HERE, read, run


def key(hit):
    return f"{hit['path']}:{hit['start']}:{hit['name'].split('::')[-1]}"


def symbol(db, coord):
    file, start = coord.split(":")
    rows = db.execute("""SELECT s.id,s.name FROM code_symbol s JOIN code_file f ON f.id=s.file
                      WHERE f.path=? AND s.first_line=?""", (file, start)).fetchall()
    assert len(rows) == 1, coord
    return rows[0][0], coord + ":" + rows[0][1]


def inspect(db, case, result):
    route = result.get("dispatches", [])
    trace = "-"
    if route:
        p, = route
        trace = "|".join([p["operation"], key(p["entry"]), key(p["wrapper"]),
                          key(p["dispatcher"]), str(p["branch_line"]), key(p["implementation"])])
    if "entry" not in case:
        return [f"{case['path']}:{case['line']}:{case['symbol']}"], "-", trace
    caller, entry = symbol(db, case["entry"])
    callee, target = symbol(db, case["target"])
    if case["operation"] == "-":
        row = db.execute("""SELECT resolution FROM code_call WHERE caller=? AND target=?
                            ORDER BY confidence DESC LIMIT 1""", (caller, callee)).fetchone()
        return [entry, target], int(bool(row)), row[0] if row else "-"
    _, dispatcher = symbol(db, "src/web.rs:548")
    nodes = [entry, dispatcher, target]
    linked = bool(route) and p["operation"] == case["operation"] and [
        key(p[k]) for k in ("entry", "dispatcher", "implementation")] == nodes
    return nodes, int(linked), trace


def evaluate(args):
    dest = args.out
    dest.mkdir(parents=True, exist_ok=True)
    path = dest / "results.tsv"
    previous = {(r["provider"], r["group"], int(r["id"])): r for r in read(path)} if path.exists() else {}
    groups = dict(paths=read(HERE / "paths.tsv"), blind=read(HERE / "cases.tsv"))
    with path.open("a") as f:
        w = csv.writer(f, delimiter="\t", lineterminator="\n")
        if not f.tell():
            w.writerow("provider group id file_rank5 symbol_rank12 ms selected_rank nodes ranks linked evidence files5 symbols12".split())
        for provider in ["p0", "types", "http", "p1", "rerank"]:
            rerank = provider == "rerank"
            variant = "p1" if rerank else provider
            binary = args.baseline if variant == "p0" else args.binary
            with sqlite3.connect(args.work / (variant + ".db")) as db:
                if rerank and args.rerank_port:
                    cfg = json.loads(db.execute("SELECT * FROM local_models").fetchone()[1])
                    cfg["chat"] = args.rerank_port
                    db.execute("UPDATE local_models SET settings=?", (json.dumps(cfg),))
                    db.commit()
                for group, cases in groups.items():
                    if rerank and group == "paths":
                        continue
                    for i, case in enumerate(cases, 1):
                        if (provider, group, i) in previous:
                            continue
                        start = perf_counter()
                        result = run(args.work, binary, variant, "code", case["query"], "--limit", "12",
                                     *(["--rerank"] if rerank else []))
                        ms = round((perf_counter() - start)*1000, 1)
                        if result["offline"] or not result["semantic"] or result["history"] or result["stale"]:
                            raise RuntimeError(f"Invalid response on {provider} {group} {i}")
                        hits = result["hits"]
                        keys = list(map(key, hits))
                        picked = "-"
                        if rerank:
                            decision = result["rerank"]
                            if decision["status"] != "selected":
                                raise RuntimeError(f"Rerank failed on {i}: {decision}")
                            picked = decision["original_rank"]
                            expected = previous["p1", group, i]["symbols12"].split(",")
                            expected.insert(0, expected.pop(picked - 1))
                            assert 1 <= picked <= 8 and expected == keys
                        nodes, linked, trace = inspect(db, case, result)
                        ranks = [keys.index(node)+1 if node in keys else 0 for node in nodes]
                        paths = list(dict.fromkeys(h["path"] for h in hits))[:5]
                        target = nodes[-1].split(":")[0]
                        symbols = ",".join(keys)
                        w.writerow([provider, group, i, paths.index(target)+1 if target in paths else 0,
                                    ranks[-1], ms, picked, "|".join(nodes), ",".join(map(str, ranks)),
                                    linked, trace, ",".join(paths), symbols])
                        f.flush()
                        previous[provider, group, i] = dict(symbols12=symbols)


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__)
    for name in ["work", "baseline", "binary", "out"]:
        ap.add_argument("--" + name, type=Path, required=True)
    ap.add_argument("--rerank-port", type=int)
    evaluate(ap.parse_args())
