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


def report_scope(rows, cases):
    # Derive scope only from the evaluation labels, after MCP has returned.
    cross = {f"rust{case['id']}{lang}" for case in cases for lang in ("en", "zh")
             if len({ref.rsplit(":", 1)[0] for ref in case["refs"].split()}) > 1}
    for limit in LIMITS:
        for name, multiple in (("single", False), ("multi", True)):
            group = [r for r in rows if r["variant"] == limit and (r["key"] in cross) == multiple]
            print(limit, name, "complete", sum(set(r["hits"]) == {"1"} for r in group), len(group))


def evaluate(args):
    env = dict(os.environ, MEMORA_CODE_DICTIONARY="1", MEMORA_EVIDENCE_STRUCTURAL="0",
               MEMORA_EVIDENCE_ROUTES="0", MEMORA_TASK_TRACE=str(int(args.trace)))
    options = dict(semantic=args.semantic, variants=LIMITS, env=env, audit=True, trace=args.trace, wire=True)
    if args.match_auggie:
        if args.suite != "holdout":
            raise ValueError("matched budgets require the holdout suite")
        # Only lengths cross the evaluation boundary, never source or labels.
        caps = {r["key"]: int(r["auggie_tokens"]) for r in check.read(check.HERE / "auggie.tsv")
                if r["source"] == "live"}
        options.update(variants=["task-8192"], token_caps=caps)
    binary = args.binary.resolve()
    project = args.project.resolve()
    if args.suite == "negative":
        cases = [c for c in check.read(check.HERE.parent / "cases.tsv") if not c["refs"]]
        return check.capture(project, binary, cases, **options)
    if args.suite == "base64":
        return check.capture(project, binary, check.read(check.HERE / "base64.tsv"),
                             prefix="base64", tree="fc10d7aa1af519619cca7f081e7d8fb4c20a3d6b", **options)
    if args.suite == "semver":
        return check.capture(project, binary, check.read(check.HERE / "semver.tsv"),
                             prefix="semver", tree="0327a3ca1172b175670c11f781a2ed7c90e8efa1", **options)
    if args.suite == "rust":
        cases = [c for c in check.read(check.HERE.parent / "cases.tsv") if c["refs"]]
        return check.capture(project, binary, cases, **options)
    if args.suite == "tiny":
        return check.capture(project, binary, check.read(check.HERE / "tinydb.tsv"),
                             prefix="tiny", tree=TINY, **options)
    rows = []
    trees = {"py": "4334df4ca538ecf491bfd65538d51bfa7bb6ca9e"} if args.suite == "probes" else TREES
    for lang, tree in trees.items():
        questions, labels = [json.loads((project / f"{lang}.{suffix}").read_text())
                             for suffix in ("questions", "refs")]
        cases = [dict(id=str(i), kind=lang, en=q, refs=r)
                 for i, (q, r) in enumerate(zip(questions, labels, strict=True))]
        rows.extend(check.capture(project / lang, binary, cases, prefix=lang,
                                  languages=("en",), tree=tree, **options))
    if args.match_auggie:
        for row in rows:
            row.update(variant="matched", cap=caps[row["key"]])
    return rows


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("suite", choices=["rust", "tiny", "holdout", "probes", "negative", "semver", "base64"])
    parser.add_argument("project", type=Path)
    parser.add_argument("binary", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--trace", action="store_true")
    parser.add_argument("--semantic", action="store_true")
    parser.add_argument("--match-auggie", action="store_true")
    args = parser.parse_args()
    with args.output.open("x", newline="") as stream:
        rows = evaluate(args)
        writer = csv.DictWriter(stream, fieldnames=rows[0].keys(), delimiter="\t", lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)
    if args.match_auggie:
        print("matched", sum(set(r["hits"]) == {"1"} for r in rows), len(rows),
              "tokens", sum(r["tokens"] for r in rows))
    else:
        positives = [r for r in rows if r["hits"]]
        if positives:
            report(positives)
        for limit in LIMITS:
            group = [r for r in rows if r["variant"] == limit]
            for label, expected in (("rejected", False), ("false rejection", True)):
                subset = [r for r in group if bool(r["hits"]) == expected]
                if subset:
                    print(limit, label, sum(r["ranges"] == 0 for r in subset), len(subset))
        if args.suite == "rust":
            report_scope(rows, check.read(check.HERE.parent / "cases.tsv"))
    if args.trace:
        for limit in (["matched"] if args.match_auggie else LIMITS):
            bits = "".join(r["stages"] for r in rows if r["variant"] == limit)
            print(limit, {k: bits.count(k) for k in "+CRB"})
