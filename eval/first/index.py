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


def verify_index(db, work):
    # Compare the pinned archive with the staged snapshot, including blob ids.
    # The same files can produce different chunk boundaries across parsers.
    repo = work / "public"
    archive = subprocess.check_output(
        ["git", "ls-tree", "-r", "-z", compare.REV], cwd=compare.ROOT, text=True)
    expected = {}
    for item in archive.split("\0")[:-1]:
        meta, path = item.split("\t", 1)
        mode, kind, blob = meta.split()
        if mode.startswith("100") and kind == "blob" and Path(path).suffix in compare.SUPPORTED:
            expected[path] = blob
    tracked = subprocess.check_output(["git", "ls-files", "-s", "-z"], cwd=repo, text=True)
    actual = {item.split("\t", 1)[1]: item.split()[1] for item in tracked.split("\0")[:-1]}
    if expected != actual or subprocess.check_output(
            ["git", "status", "--porcelain", "--ignored"], cwd=repo, text=True).splitlines() != [
                "A  " + path for path in sorted(expected)]:
        raise RuntimeError("Unexpected benchmark source snapshot")
    indexed = {row[0] for row in db.execute("SELECT path FROM code_file")}
    chunks, embedded = db.execute("SELECT count(*), count(vector) FROM code_chunk").fetchone()
    if indexed != set(expected) or not chunks or embedded != chunks:
        raise RuntimeError("Incomplete source-only index")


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
    with sqlite3.connect(work / "bench.db") as db:
        verify_index(db, work)
