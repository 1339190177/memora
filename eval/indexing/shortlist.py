"""Paired, fixed-mask file shortlist experiment. See shortlist/README.md."""
import argparse
import csv
import math
import os
from pathlib import Path

import partial
import priority
import stability
from partial import require

EXTRA = ("shortlist/cases.tsv", 14,
         "e5fa23e64d9a66d8cef953c036b01c2dcfcdfa82b3215d092e8f1afda41db6ec")
MODES = ("files", "shortlist")
FIELDS = [*stability.FIELDS, "ms"]


def measure(rows):
    n = len(rows)
    return dict(n=n, file5=sum(0 < r["file"] <= 5 for r in rows),
                symbol12=sum(bool(r["symbol"]) for r in rows),
                mrr=round(sum(1 / r["file"] for r in rows if r["file"]) / n, 5),
                missing=sum(not r["file_pre"] for r in rows),
                outside=sum(bool(r["file_pre"]) and not r["file"] for r in rows),
                below5=sum(r["file"] > 5 for r in rows),
                p95=round(sorted(r["ms"] for r in rows)[math.ceil(n * .95) - 1], 2))


def report(arms):
    a, b = arms
    for left, right in zip(a, b, strict=True):
        for key in ("arm", "id", "inputs", "candidates", "embedded", "dense", "symbol_pre", "file_pre"):
            require(left[key] == right[key], (key, left, right))
    for name, lo, hi in [("original", 0, 40), ("blind", 40, 88), ("files", 88, 112),
                         ("independent", 112, 126), ("all", 0, 126)]:
        groups = [stability.by_budget([r for r in rows if lo < r["id"] <= hi], "hybrid")
                  for rows in arms]
        for axis in ("ms", "tokens", "full"):
            keys = ["F"] if axis == "full" else ["tail-start", *[k for _, k in sorted(
                (v, k) for k, (field, v) in (priority.SMALL | priority.LARGE | priority.LATE).items()
                if field == axis)], "F"]
            pair = [[r for key in keys for r in group[key]] for group in groups]
            for mode, group, rows in zip(MODES, groups, pair, strict=True):
                require(len(rows) == (hi-lo) * len(keys), "incomplete suite")
                result = dict(suite=name, axis=axis, mode=mode, **measure(rows))
                for metric, hit in [("file", lambda r: 0 < r["file"] <= 5),
                                    ("symbol", lambda r: bool(r["symbol"]))]:
                    changes = [int(hit(y))-int(hit(x)) for x, y in zip(*pair, strict=True)]
                    result[metric+"_gains"] = changes.count(1)
                    result[metric+"_losses"] = changes.count(-1)
                    result[metric+"_drops"] = sum(hit(x) and not hit(y)
                        for k, j in zip(keys, keys[1:])
                        for x, y in zip(group[k], group[j], strict=True))
                yield result


def read(path):
    with path.open() as f:
        return [{k: v if k == "arm" else float(v) if k == "ms" else int(v)
                 for k, v in r.items()} for r in csv.DictReader(f, delimiter="\t")]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("output", type=Path)
    for key in ("directory", "model", "server", "traces"):
        parser.add_argument("--" + key, type=Path)
    parser.add_argument("--jobs", type=int, default=6)
    args = parser.parse_args()
    cases = partial.questions([*partial.SUITES, stability.FILE_SUITE, EXTRA])
    paths = [args.output / (mode + ".tsv") for mode in MODES]
    if args.directory:
        args.directory = args.directory.resolve()
        db = partial.verify(args.directory)
        require(partial.digest(args.model) == partial.SHA, "wrong model")
        require(priority.fingerprint(db) == (args.traces / "bindings.sha256").read_text(),
                "wrong snapshot")
        plans, costs = priority.snapshots(db, args.traces, priority.TRIO)
        require([{k: str(v) for k, v in row.items()} for row in costs] == stability.read_costs(),
                "budget drift")
        plans = [(a, mask) for a, mask in plans if a in ("tail-start", "F")
                 or a.startswith("tail-hybrid-")]
        args.output.mkdir(parents=True, exist_ok=False)
        with partial.serve(args):
            for mode, path in zip(MODES, paths, strict=True):
                rows = priority.grade(db, plans, args.jobs, fields=FIELDS, cases=cases,
                                      env=dict(os.environ, MEMORA_PARTIAL_FUSION=mode))
                priority.write(path, rows)
    summary = list(report([read(p) for p in paths]))
    path = args.output / "summary.tsv"
    if args.directory:
        priority.write(path, summary)
    else:
        with path.open() as f:
            require(list(csv.DictReader(f, delimiter="\t")) ==
                    [{k: str(v) for k, v in row.items()} for row in summary], "summary drift")


if __name__ == "__main__":
    main()
