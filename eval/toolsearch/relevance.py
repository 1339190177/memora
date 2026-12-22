"""Replay frozen cases once over MCP. Only query text reaches discovery."""
import argparse
import csv
from pathlib import Path
from statistics import median
import sys
from time import perf_counter_ns

from bench import client, lookup
from quality import SUITES


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary")
    parser.add_argument("flags", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    rows = []
    for suite in SUITES:
        with Path(__file__).with_name(suite + ".tsv").open() as source:
            rows.extend(dict(r, suite=suite) for r in csv.DictReader(source, delimiter="\t"))
    out = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    out.writerow(["mode", "suite", "query", "target", "page", "rank", "us"])
    ranks, empty, elapsed = [], [], []
    for mode in ("default", "code"):
        with client(args.binary, mode, flags=args.flags) as send:
            for r in rows:
                if r["mode"] != mode:
                    continue
                start = perf_counter_ns()
                page = lookup(send, {"query": r["query"]})
                elapsed.append(round((perf_counter_ns() - start) / 1000))
                names = [t["name"] for t in page["tools"]]
                target = r["target"]
                rank = names.index(target) + 1 if target in names else 0
                if target == "-":
                    empty.append(not names)
                else:
                    ranks.append(rank)
                out.writerow([mode, r["suite"], r["query"], target, ",".join(names), rank, elapsed[-1]])
                sys.stdout.flush()
    if len(elapsed) != len(rows):
        raise RuntimeError("Incomplete suite")
    print(f"First {ranks.count(1)}/{len(ranks)}, page {sum(map(bool, ranks))}/{len(ranks)}, "
          f"empty {sum(empty)}/{len(empty)}, median {median(elapsed)} us", file=sys.stderr)


if __name__ == "__main__":
    main()
