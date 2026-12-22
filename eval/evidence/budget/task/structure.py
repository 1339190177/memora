"""Measure structural code.task stages on pinned public snapshots."""
import argparse
import csv
import math
import os
from pathlib import Path

import check

TINY = "9b652b09fb1a19940470fa86f34910ae0b859cd9"

LIMITS = ["task-2048", "task-4096", "task-8192"]
STAGES = ("AST", "GRAPH", "FLOW", "MMR", "RERANK")


def report(rows):
    for variant in LIMITS:
        group = [r for r in rows if r["variant"] == variant]
        times = sorted(float(r["ms"]) for r in group)
        complete = sum(set(r["hits"]) == {"1"} for r in group)
        outside = sum(int(r["outside"]) for r in group)
        lines = sum(int(r["lines"]) for r in group)
        print(variant, f"{complete}/{len(group)}", "outside gold files",
              f"{outside/lines:.1%}" if lines else "n/a",
              "P95 ms", times[math.ceil(.95 * len(times)) - 1], flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("project", type=Path)
    parser.add_argument("binary", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--baseline", action="store_true", help="Use the default planner")
    parser.add_argument("--tinydb", action="store_true")
    parser.add_argument("--disable", nargs="+", choices=STAGES[:-1], default=[])
    parser.add_argument("--dense", action="store_true")
    parser.add_argument("--rerank", action="store_true")
    args = parser.parse_args()
    if args.baseline and (args.disable or args.rerank):
        parser.error("stage controls require the structural planner")
    if args.output.exists():
        parser.error("choose a new output path")
    if args.tinydb:
        cases = check.read(check.HERE / "tinydb.tsv")
    else:
        cases = [c for c in check.read(check.HERE.parent / "cases.tsv") if c["refs"]]
    env = dict(os.environ, MEMORA_CODE_DICTIONARY="1",
               MEMORA_EVIDENCE_STRUCTURAL="0" if args.baseline else "1", MEMORA_EVIDENCE_ROUTES="0")
    for stage in STAGES:
        enabled = args.rerank if stage == "RERANK" else stage not in args.disable
        env["MEMORA_EVIDENCE_" + stage] = str(int(enabled))
    rows = check.capture(args.project.resolve(), args.binary.resolve(), cases, env=env,
                         tree=TINY if args.tinydb else check.TREE, audit=True,
                         prefix="tiny" if args.tinydb else "rust", variants=LIMITS,
                         semantic=args.dense or args.rerank)
    with args.output.open("x", encoding="utf-8", newline="") as stream:
        writer = csv.DictWriter(stream, fieldnames=check.FIELDS + ["lines", "outside"],
                                delimiter="\t", lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)
    report(rows)
