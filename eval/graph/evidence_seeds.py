"""Paired natural-language seed selection. Only question text goes into query."""
import argparse
import csv
import json
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile
import time

from evidence import CASES


def endpoint(n):
    if n["kind"] == "code_symbol":
        return n["source_file"] + "::" + n["label"]
    return n["id"].removeprefix("section:")


def run(binary, root, label, *args):
    db = root.parent / f"{label}.db"
    start = time.perf_counter()
    data = subprocess.check_output(
        [binary, "--home", root.parent / label, "--db", db, "--project", root, "graph", *args],
        cwd=root, timeout=300)
    return json.loads(data), round((time.perf_counter() - start) * 1000, 1)


def check(parent, repo, project, versions, rows, writer):
    root = parent / "checkout"
    subprocess.run(["git", "clone", "-q", "--shared", "--no-checkout", repo.resolve(), root], check=True)
    subprocess.run(["git", "checkout", "-q", "--detach", CASES[project][0]], cwd=root, check=True)
    labels = list(versions)
    for label in labels:
        snapshot = parent / "graph.json"
        run(versions[label], root, label, "build", "--output", snapshot)
        present = {endpoint(n) for n in json.loads(snapshot.read_bytes())["nodes"]}
        missing = {r["expected"] for r in rows} - present
        assert not missing, (project, label, missing)

    for i, case in enumerate(rows):
        for label in (labels if i % 2 == 0 else reversed(labels)):
            report, ms = run(versions[label], root, label, "query", case["question"], "--limit", "3")
            nodes = {n["id"]: n for n in report["nodes"]}
            hits = [endpoint(nodes[s]) for s in report["seeds"]]
            rank = hits.index(case["expected"]) + 1 if case["expected"] in hits else 0
            case[label + "_rank"] = rank
            case[label + "_ms"] = ms
            case[label + "_seeds"] = " | ".join(hits)
        writer.writerow(case)
        sys.stdout.flush()
    for split in dict.fromkeys(r["split"] for r in rows):
        subset = [r for r in rows if r["split"] == split]
        for label in labels:
            ranks = [r[label + "_rank"] for r in subset]
            ms = statistics.median(r[label + "_ms"] for r in subset)
            print(project, split, label, len(ranks), "first", ranks.count(1),
                  "top3", sum(bool(r) for r in ranks), "median_ms", round(ms, 1), file=sys.stderr)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--baseline", type=Path)
    for name in CASES:
        parser.add_argument("--" + name, type=Path)
    args = parser.parse_args()
    versions = {}
    if args.baseline:
        versions["baseline"] = args.baseline.resolve()
    versions["current"] = args.binary.resolve()
    with Path(__file__).with_name("evidence-seeds.tsv").open(encoding="utf-8") as f:
        cases = list(csv.DictReader(f, delimiter="\t"))
    fields = [*cases[0], *(name + field for name in versions for field in ["_rank", "_ms", "_seeds"])]
    writer = csv.DictWriter(sys.stdout, fieldnames=fields, delimiter="\t", lineterminator="\n")
    if not (args.memora or args.pero):
        parser.error("select --memora, --pero or both")
    writer.writeheader()
    for name in CASES:
        if repo := getattr(args, name):
            with tempfile.TemporaryDirectory() as tmp:
                check(Path(tmp), repo, name, versions, [c for c in cases if c["project"] == name], writer)


if __name__ == "__main__":
    main()
