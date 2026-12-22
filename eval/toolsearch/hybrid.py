"""Pair BM25 and loopback hybrid discovery. Only fixed search queries reach MCP."""
import argparse
import csv
import sys
from pathlib import Path
from statistics import median
from time import perf_counter_ns

from bench import client, lookup


def measure(binary, mode, rows, port=None, log=None, rrf=False, expansion=(), min_cosine=None):
    flags = ["--tool-embedding-port", str(port)] if port else []
    flags.extend(expansion)
    if min_cosine is not None:
        flags.extend(["--tool-min-cosine", str(min_cosine)])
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
    parser.add_argument("--min-cosine", type=float, default=0.70)
    parser.add_argument("--expansion-cache", type=Path)
    parser.add_argument("--expansion-model")
    parser.add_argument("--expansion-port", type=int)
    args = parser.parse_args()
    expansion = []
    if any((args.expansion_cache, args.expansion_model, args.expansion_port)):
        if not all((args.expansion_cache, args.expansion_model, args.expansion_port)):
            parser.error("supply --expansion-cache, --expansion-model and --expansion-port together")
        expansion = ["--tool-expansion-cache", str(args.expansion_cache),
                     "--tool-expansion-model", args.expansion_model,
                     "--tool-expansion-port", str(args.expansion_port)]
    if not 1 <= args.port <= 65535:
        parser.error("port must be in 1..65535")
    rows = []
    for suite in ("cases", "holdout", "challenge", "paraphrase", "unseen", "transfer", "fresh", "conversation", "generalization", "reworded", "unfamiliar"):
        with Path(__file__).with_name(suite + ".tsv").open() as f:
            rows.extend(dict(r, suite=suite) for r in csv.DictReader(f, delimiter="\t"))
    out = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    out.writerow(["mode", "suite", "target", "query", "bm25", "bm25_page", "bm25_us",
                  "hybrid", "hybrid_page", "hybrid_us", "log_activity", "expansion_model", "min_cosine"])
    results = []
    for mode in ("default", "code"):
        subset = [r for r in rows if r["mode"] == mode]
        baseline = measure(args.binary, mode, subset, expansion=expansion)
        hybrid = measure(args.binary, mode, subset, args.port, args.log, args.rrf, expansion, args.min_cosine)
        for row, a, b in zip(subset, baseline, hybrid):
            results.append((row, a, b))
            out.writerow([mode, row["suite"], row["target"], row["query"], *a[:3], *b,
                          args.expansion_model or "off", args.min_cosine])
    if len(results) != len(rows):
        raise RuntimeError("Some query modes were not evaluated")
    for i, label in enumerate(["BM25", "RRF"], 1):
        hits = [r[i][0] for r in results if r[0]["target"] != "-"]
        absent = [r[i][1] for r in results if r[0]["target"] == "-"]
        non_ascii = [r[i][0] for r in results if r[0]["target"] != "-" and not r[0]["query"].isascii()]
        print(f"{label} first {hits.count(1)}/{len(hits)}, page {sum(map(bool, hits))}/{len(hits)}, "
              f"non-ASCII page {sum(map(bool, non_ascii))}/{len(non_ascii)}, "
              f"empty {absent.count('')}/{len(absent)}, median {median(r[i][2] for r in results)} us",
              file=sys.stderr)
    if args.log:
        print("Queries with embedding log activity", sum(r[2][3] for r in results), file=sys.stderr)


if __name__ == "__main__":
    main()
