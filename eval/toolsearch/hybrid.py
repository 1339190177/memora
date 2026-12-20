"""Pair BM25 and loopback hybrid discovery. Only fixed search queries reach MCP."""
import argparse
import csv
import sys
from pathlib import Path
from statistics import median
from time import perf_counter_ns

from bench import client, lookup


def measure(binary, mode, rows, port=None, log=None, rrf=False):
    flags = ["--tool-embedding-port", str(port)] if port else []
    if rrf:
        flags.append("--tool-rrf")
    with client(binary, mode, flags=flags) as send:
        def run(query):
            start = perf_counter_ns()
            result = lookup(send, {"query": query})
            elapsed = round((perf_counter_ns() - start) / 1000)
            return [t["name"] for t in result["tools"]], elapsed

        # Warm the catalog on a known ambiguous query, outside the scored set.
        offset = log.stat().st_size if log else 0
        _, cold = run("list")
        print(mode, "hybrid" if port else "bm25", "first lookup us", cold, file=sys.stderr)
        if log and log.stat().st_size == offset:
            raise RuntimeError("No embedding server activity during catalog warmup")
        results = []
        for row in rows:
            offset = log.stat().st_size if log else 0
            trials = [run(row["query"]) for _ in range(3)]
            names = trials[0][0]
            assert all(t[0] == names for t in trials), (row, trials)
            rank = names.index(row["target"]) + 1 if row["target"] in names else 0
            activity = int(log.stat().st_size > offset) if log else ""
            results.append((rank, ",".join(names), median(t[1] for t in trials), activity))
        return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary")
    parser.add_argument("port", type=int, metavar="PORT")
    parser.add_argument("--log", type=Path, help="Dedicated llama-server log to detect request activity")
    parser.add_argument("--rrf", action="store_true")
    args = parser.parse_args()
    if not 1 <= args.port <= 65535:
        parser.error("port must be in 1..65535")
    rows = []
    for suite in ("cases", "holdout", "challenge", "paraphrase", "unseen", "transfer", "fresh", "conversation", "generalization", "reworded", "unfamiliar"):
        with Path(__file__).with_name(suite + ".tsv").open() as f:
            rows.extend(dict(r, suite=suite) for r in csv.DictReader(f, delimiter="\t"))
    out = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    out.writerow(["mode", "suite", "target", "query", "bm25", "bm25_page", "bm25_us",
                  "hybrid", "hybrid_page", "hybrid_us", "log_activity"])
    for mode in ("default", "code"):
        subset = [r for r in rows if r["mode"] == mode]
        baseline = measure(args.binary, mode, subset)
        hybrid = measure(args.binary, mode, subset, args.port, args.log, args.rrf)
        for row, a, b in zip(subset, baseline, hybrid):
            out.writerow([mode, row["suite"], row["target"], row["query"], *a[:3], *b])


if __name__ == "__main__":
    main()
