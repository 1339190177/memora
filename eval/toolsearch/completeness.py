"""Measure initial visibility and first-page completeness on fresh stdio connections."""
import argparse
import csv
from pathlib import Path
import sys

from bench import client, lookup

CORE = {"memory.recall", "memory.store", "memory.search", "tool.search"}
READS = {"list", "show", "get", "query", "inspect", "expand", "search", "explain",
         "for_commit", "for_pr", "for_symbol", "recall", "context", "verify", "anchored"}


def measure(binary, flags, suite):
    with suite.open() as f:
        for row in csv.DictReader(f, delimiter="\t"):
            query = row["query"]
            required = [] if row["required"] == "-" else row["required"].split(",")
            with client(binary, "default", flags=["--tool-task", query, *flags]) as send:
                initial = [t["name"] for t in send("tools/list", {})["tools"] if t["name"] not in CORE]
                page = [t["name"] for t in lookup(send, dict(query=query))["tools"]]
            def complete(names):
                return int(set(required) <= set(names)) if required else int(not names)
            unsafe = sorted(n for n in set(initial + page) if n.split(".")[-1] not in READS)
            yield [row["split"], row["required"], complete(initial), complete(page[:3]),
                   ",".join(unsafe), ",".join(initial), ",".join(page), query]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--suite", type=Path, default=Path(__file__).with_suffix(".tsv"))
    parser.add_argument("binary")
    parser.add_argument("flags", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    writer = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    writer.writerow(["split", "required", "initial_ok", "page_ok", "non_read", "initial", "page", "query"])
    writer.writerows(measure(args.binary, args.flags, args.suite))
