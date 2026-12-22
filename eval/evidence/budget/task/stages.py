"""Measure verified evidence and optionally attribute omissions from stderr."""
import argparse
import csv
import json
import os
from pathlib import Path

import check
from structure import LIMITS, TINY, report

TREES = {"py": "6420a51cbbf16c35196bb8c4570356dd450776be",
         "go": "70e15ef6b2c67c9ec6286d1bc7647d1479943154",
         "js": "1c88b50741b4ccb5e1653a83700098ad88aa12e5"}


def evaluate(args):
    env = dict(os.environ, MEMORA_CODE_DICTIONARY="1", MEMORA_EVIDENCE_STRUCTURAL="0",
               MEMORA_EVIDENCE_ROUTES="0", MEMORA_TASK_TRACE=str(int(args.trace)))
    options = dict(variants=LIMITS, env=env, audit=True, trace=args.trace)
    binary = args.binary.resolve()
    project = args.project.resolve()
    if args.suite == "rust":
        cases = [c for c in check.read(check.HERE.parent / "cases.tsv") if c["refs"]]
        return check.capture(project, binary, cases, **options)
    if args.suite == "tiny":
        return check.capture(project, binary, check.read(check.HERE / "tinydb.tsv"),
                             prefix="tiny", tree=TINY, **options)
    rows = []
    for lang, tree in TREES.items():
        questions, labels = [json.loads((project / f"{lang}.{suffix}").read_text())
                             for suffix in ("questions", "refs")]
        cases = [dict(id=str(i), kind=lang, en=q, refs=r)
                 for i, (q, r) in enumerate(zip(questions, labels, strict=True))]
        rows.extend(check.capture(project / lang, binary, cases, prefix=lang,
                                  languages=("en",), tree=tree, **options))
    return rows


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("suite", choices=["rust", "tiny", "holdout"])
    parser.add_argument("project", type=Path)
    parser.add_argument("binary", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--trace", action="store_true")
    args = parser.parse_args()
    with args.output.open("x", newline="") as stream:
        rows = evaluate(args)
        writer = csv.DictWriter(stream, fieldnames=rows[0].keys(), delimiter="\t", lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)
    report(rows)
    if args.trace:
        for limit in LIMITS:
            bits = "".join(r["stages"] for r in rows if r["variant"] == limit)
            print(limit, {k: bits.count(k) for k in "+CRB"})
