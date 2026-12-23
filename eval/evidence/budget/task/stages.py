"""Measure verified evidence and optionally attribute omissions from stderr."""
import argparse
import csv
import json
import hashlib
import os
import sys
import struct
from pathlib import Path

import check
from structure import LIMITS, TINY, report

AUGGIE_SOURCES = {"holdout": "live", "rust": "historical"}
TREES = {"py": "6420a51cbbf16c35196bb8c4570356dd450776be",
         "go": "70e15ef6b2c67c9ec6286d1bc7647d1479943154",
         "js": "1c88b50741b4ccb5e1653a83700098ad88aa12e5"}


# Pin labels as well as source trees. They stay outside the indexed checkout.
TRANSFER = {
    "toolz": ("5db60baea970a1e4d4d7fcc2607f5788717c61e7",
              "026ca45afbdd499aa85e8a4ef929df28fa3b58f84471c95a945b648fdbe9db24",
              "7347e324ab29b0cd6d001a22469c6d5650bee1e6862d552d8eb1178288f81de1"),
    "pydash": ("2f3553129726240316fb59ad4bf52e3c739eaea0",
               "57093568b02894b6092c1b06497abaa739e283304d8be5077f361e547312b62e",
               "95319e63af6ee8185f865af4df7dc3312c657d986c08fc55bb1fdb7e1dc3f2c2"),
}


def report_scope(rows, cases):
    # Derive scope only from the evaluation labels, after MCP has returned.
    cross = {f"rust{case['id']}{lang}" for case in cases for lang in ("en", "zh")
             if len({ref.rsplit(":", 1)[0] for ref in case["refs"].split()}) > 1}
    for limit in LIMITS:
        for name, multiple in (("single", False), ("multi", True)):
            group = [r for r in rows if r["variant"] == limit and (r["key"] in cross) == multiple]
            print(limit, name, "complete", sum(set(r["hits"]) == {"1"} for r in group), len(group))


def run_environment(trace, min_similarity=None):
    # Only labelled ablations may reach either indexing or retrieval. Avoid
    # forwarding unrelated Memora settings or persisting credentials in TSV.
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith("MEMORA_")}
    settings = {k: os.environ[k] for k in ("MEMORA_CODE_DICTIONARY", "MEMORA_EVIDENCE_STRUCTURAL",
                                          "MEMORA_EVIDENCE_ROUTES") if k in os.environ}
    if any(v not in ("0", "1") for v in settings.values()):
        raise ValueError("expected binary retrieval overrides")
    if min_similarity is not None:
        if not 0 < min_similarity <= 1 or not struct.unpack("f", struct.pack("f", min_similarity))[0]:
            raise ValueError("expected a positive f32 similarity at most 1")
        settings["MEMORA_TASK_MIN_SIMILARITY"] = str(min_similarity)
    env.update(settings, MEMORA_TASK_TRACE=str(int(trace)))
    return env, json.dumps(settings, sort_keys=True)


def evaluate(args, env):
    options = dict(semantic=args.semantic, variants=LIMITS, env=env, audit=True, trace=args.trace, wire=True)
    caps = None
    if args.match_auggie:
        if args.suite not in AUGGIE_SOURCES:
            raise ValueError("matched budgets require the holdout or rust suite")
        # Only lengths cross the evaluation boundary, never source or labels.
        caps = {r["key"]: int(r["auggie_tokens"]) for r in check.read(check.HERE / "auggie.tsv")
                if r["source"] == AUGGIE_SOURCES[args.suite]}
        options.update(variants=["task-8192"], token_caps=caps)
    rows = capture_suite(args, options)
    if caps is not None:
        for row in rows:
            row.update(variant="matched", cap=caps[row["key"]])
    return rows


def capture_suite(args, options):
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
    if args.suite in TRANSFER:
        tree, questions_sha, refs_sha = TRANSFER[args.suite]
        for suffix, sha in (("questions", questions_sha), ("refs", refs_sha)):
            if hashlib.sha256((project / f"py.{suffix}").read_bytes()).hexdigest() != sha:
                raise ValueError(f"unexpected {args.suite} {suffix}")
        trees = {"py": tree}
    for lang, tree in trees.items():
        questions, labels = [json.loads((project / f"{lang}.{suffix}").read_text())
                             for suffix in ("questions", "refs")]
        cases = [dict(id=str(i), kind=lang, en=q, refs=r)
                 for i, (q, r) in enumerate(zip(questions, labels, strict=True))]
        rows.extend(check.capture(project / lang, binary, cases, prefix=args.suite if args.suite in TRANSFER else lang,
                                  languages=("en",), tree=tree, **options))
    return rows


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("suite", choices=["rust", "tiny", "holdout", "probes", "negative", "semver", "base64", *TRANSFER])
    parser.add_argument("project", type=Path)
    parser.add_argument("binary", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--trace", action="store_true")
    parser.add_argument("--semantic", action="store_true")
    parser.add_argument("--match-auggie", action="store_true")
    parser.add_argument("--min-similarity", type=float, help="record a source abstention experiment in (0, 1]")
    args = parser.parse_args()
    env, settings = run_environment(args.trace, args.min_similarity)
    with args.output.open("x", newline="") as stream:
        print("Retrieval overrides", settings, file=sys.stderr)
        rows = evaluate(args, env)
        for row in rows:
            row["retrieval_overrides"] = settings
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
