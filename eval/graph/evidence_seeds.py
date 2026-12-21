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


def check(parent, repo, project, versions, rows, writer, expand):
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

    options = [] if expand else ["--limit", "3"]
    for i, case in enumerate(rows):
        for label in (labels if i % 2 == 0 else reversed(labels)):
            report, ms = run(versions[label], root, label, "query", case["question"], *options)
            nodes = {n["id"]: n for n in report["nodes"]}
            hits = [endpoint(nodes[s]) for s in report["seeds"]]
            rank = hits.index(case["expected"]) + 1 if case["expected"] in hits else 0
            case[label + "_rank"] = rank
            case[label + "_ms"] = ms
            case[label + "_seeds"] = " | ".join(hits)
            if expand:
                assert all(e["source"] in nodes and e["target"] in nodes for e in report["edges"])
                # Every non-seed must retain a link to a preceding BFS layer.
                reached = set(report["seeds"])
                for edge in report["edges"]:
                    a, b = nodes[edge["source"]], nodes[edge["target"]]
                    if abs(a["depth"] - b["depth"]) == 1:
                        reached.add(max((a, b), key=lambda n: n["depth"])["id"])
                assert reached == set(nodes)
                assert all(0 <= n["depth"] <= 3 for n in nodes.values())
                depth = min((n["depth"] for n in nodes.values() if endpoint(n) == case["expected"]), default=-1)
                assert (depth == 0) == bool(rank)
                case[label + "_depth"] = depth
                case[label + "_nodes"] = len(nodes)
                case[label + "_edges"] = len(report["edges"])
                case[label + "_truncated"] = int(report["truncated"])
        writer.writerow(case)
        sys.stdout.flush()
    for split in dict.fromkeys(r["split"] for r in rows):
        subset = [r for r in rows if r["split"] == split]
        for label in labels:
            ranks = [r[label + "_rank"] for r in subset]
            ms = statistics.median(r[label + "_ms"] for r in subset)
            print(project, split, label, len(ranks), "first", ranks.count(1),
                  "top3", sum(bool(r) for r in ranks), "median_ms", round(ms, 1), file=sys.stderr)
            if expand:
                print("with neighbors", sum(r[label + "_depth"] >= 0 for r in subset), file=sys.stderr)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--baseline", type=Path)
    parser.add_argument("--expand", action="store_true",
                        help="also score the default CLI subgraph, with depth -1 for missing targets")
    for name in CASES:
        parser.add_argument("--" + name, type=Path)
    args = parser.parse_args()
    versions = {}
    if args.baseline:
        versions["baseline"] = args.baseline.resolve()
    versions["current"] = args.binary.resolve()
    with Path(__file__).with_name("evidence-seeds.tsv").open(encoding="utf-8") as f:
        cases = list(csv.DictReader(f, delimiter="\t"))
    suffixes = ["_rank", "_ms", "_seeds"]
    if args.expand:
        suffixes.extend(["_depth", "_nodes", "_edges", "_truncated"])
    fields = [*cases[0], *(name + field for name in versions for field in suffixes)]
    writer = csv.DictWriter(sys.stdout, fieldnames=fields, delimiter="\t", lineterminator="\n")
    if not (args.memora or args.pero):
        parser.error("select --memora, --pero or both")
    writer.writeheader()
    for name in CASES:
        if repo := getattr(args, name):
            with tempfile.TemporaryDirectory() as tmp:
                check(Path(tmp), repo, name, versions, [c for c in cases if c["project"] == name],
                      writer, args.expand)


if __name__ == "__main__":
    main()
