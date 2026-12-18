"""Supplementary checks on two prior sets. Never mixed into the held-out scores."""
import argparse
import csv
from pathlib import Path
import sqlite3
import sys

from index import HERE, read, run
from run import key


def changes(work):
    with sqlite3.connect(work / "p1.db") as db:
        db.execute("ATTACH ? AS old", (str(work / "p0.db"),))
        for source, other in [("old", "main"), ("main", "old")]:
            rows = db.execute(f"""SELECT f.path,s.qualified,c.line,t.qualified,c.resolution
                FROM {source}.code_call c JOIN code_symbol s ON s.id=c.caller
                JOIN code_file f ON f.id=s.file JOIN code_symbol t ON t.id=c.target
                WHERE NOT EXISTS (SELECT 1 FROM {other}.code_call b WHERE b.caller=c.caller
                    AND b.name=c.name AND b.line=c.line AND b.target=c.target)
                ORDER BY f.path,c.line,t.qualified""")
            for row in rows:
                yield ["lost" if source == "old" else "added", *row]


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__)
    for name in ["work", "baseline", "binary", "out"]:
        ap.add_argument("--" + name, type=Path, required=True)
    args = ap.parse_args()
    with (args.out / "changes.tsv").open("w") as f:
        w = csv.writer(f, delimiter="\t", lineterminator="\n")
        w.writerow("change path caller line callee resolution".split())
        w.writerows(changes(args.work))
    with (args.out / "regression.tsv").open("w") as f:
        w = csv.writer(f, delimiter="\t", lineterminator="\n")
        w.writerow("group provider id symbol_rank12 file_top1".split())
        for group in ["rerank", "graph"]:
            for provider, binary in [("p0", args.baseline), ("p1", args.binary)]:
                ranks = []
                for i, c in enumerate(read(HERE.parent / group / "cases.tsv"), 1):
                    r = run(args.work, binary, provider, "code", c["query"], "--limit", "12")
                    assert r["semantic"] and not (r["offline"] or r["history"] or r["stale"])
                    target = f"{c['path']}:{c['line']}:{c['symbol']}"
                    keys = list(map(key, r["hits"]))
                    rank = keys.index(target)+1 if target in keys else 0
                    ranks.append(rank)
                    w.writerow([group, provider, i, rank, int(r["hits"][0]["path"] == c["path"])])
                print(group, provider, sum(0 < r <= 8 for r in ranks), ranks.count(1), file=sys.stderr)
