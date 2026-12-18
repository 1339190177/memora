"""Prepare one source-only database for all ranking variants."""
from pathlib import Path
import argparse
import csv
import json
import sqlite3
import subprocess

from sample import HERE, compare


def read(path):
    with path.open() as f:
        return list(csv.DictReader(f, delimiter="\t"))


def run(work, binary, *cmd):
    return json.loads(subprocess.check_output([binary, "--home", work / "home",
        "--project", work / "public", "--db", work / "bench.db", *cmd], timeout=600))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--work", type=Path, required=True)
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--embedding-port", type=int, default=19885)
    parser.add_argument("--rerank-port", type=int, default=19884)
    args = parser.parse_args()
    work = args.work.resolve()
    work.mkdir(parents=True, exist_ok=False)
    compare.snapshot(work, source_only=True)
    assert run(work, args.baseline, "scan")["observations"] == 0
    with sqlite3.connect(work / "bench.db") as db:
        settings = dict(embedding=args.embedding_port, chat=args.rerank_port, model="")
        db.execute("INSERT INTO local_models VALUES(1,?)", (json.dumps(settings),))
    r = run(work, args.baseline, "code-index", "--embed")
    print(r)
    assert (r["updated"], r["symbols"], r["embedded"], r["chunks"]) == (51, 602, 968, 968)
