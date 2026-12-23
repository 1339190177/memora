"""Pair default, traced stages.py captures and attach Auggie evidence after retrieval."""
import argparse
import csv
import json
from pathlib import Path

import check
from holdout import SAMPLE_SIZE
from stages import AUGGIE_SOURCES, LIMITS, TRANSFER


def index(rows, fields):
    result = {}
    for row in rows:
        key = tuple(row[field] for field in fields)
        if key in result:
            raise ValueError(f"duplicate measurement {key}")
        result[key] = row
    if not result:
        raise ValueError("empty capture")
    return result


def expected_keys(suite, reference):
    if suite in AUGGIE_SOURCES:
        return {r["key"] for r in reference if r["source"] == AUGGIE_SOURCES[suite]}
    if suite == "tiny":
        return {f"tiny{r['id']}{lang}" for r in check.read(check.HERE / "tinydb.tsv") for lang in ("en", "zh")}
    if suite == "probes" or suite in TRANSFER:
        prefix = "py" if suite == "probes" else suite
        return {f"{prefix}{i}en" for i in range(SAMPLE_SIZE)}
    raise ValueError(f"unknown paired suite {suite}")


def pair(suite, base, candidate, reference, *, matched=False):
    left, right = (index(rows, ("variant", "key")) for rows in (base, candidate))
    if left.keys() != right.keys():
        raise ValueError(f"incomplete pair for {suite}")
    source = AUGGIE_SOURCES.get(suite)
    recorded = index((r for r in reference if r["source"] == source), ("key",)) if source else {}
    variants = ["matched"] if matched else LIMITS
    keys = expected_keys(suite, reference)
    if left.keys() != {(variant, key) for variant in variants for key in keys}:
        raise ValueError(f"incomplete coverage for {suite}")
    for (variant, key), before in left.items():
        after = right[variant, key]
        ref = recorded.get((key,))
        if variant == "matched":
            if not ref:
                raise ValueError(f"missing reference for {suite}/{key}")
            cap = int(ref["auggie_tokens"])
            if any(int(row["cap"]) != cap for row in (before, after)):
                raise ValueError(f"mismatched cap for {key}")
            column = "auggie_full"
        else:
            cap = int(variant.removeprefix("task-"))
            column = f"auggie_{cap}"
        bits = ref[column] if ref else ""
        length = len(bits if ref else before["hits"])
        for row in (before, after):
            hits, stages = row["hits"], row["stages"]
            if (json.loads(row["retrieval_overrides"]) != {} or not 0 < int(row["tokens"]) <= cap
                    or not length or len(hits) != length or len(stages) != length
                    or set(hits) - set("01-") or set(stages) - set("+CRB")
                    or any((h == "1") != (s == "+") for h, s in zip(hits, stages))):
                raise ValueError(f"invalid default measurement for {suite}/{variant}/{key}")
        yield dict(suite=suite, variant=variant, key=key, cap=cap, base=before["hits"],
                   candidate=after["hits"], auggie=bits, base_tokens=before["tokens"],
                   candidate_tokens=after["tokens"], base_stages=before["stages"],
                   candidate_stages=after["stages"])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("base", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("captures", nargs="+", help="capture stems, e.g. rust rust-matched tiny")
    args = parser.parse_args()
    recorded = check.read(check.HERE / "auggie.tsv")
    rows = []
    for stem in args.captures:
        runs = [check.read(folder / f"{stem}.tsv") for folder in (args.base, args.candidate)]
        rows.extend(pair(stem.removesuffix("-matched"), *runs, recorded, matched=stem.endswith("-matched")))
    index(rows, ("suite", "variant", "key"))
    with args.output.open("x", newline="", encoding="utf-8") as out:
        writer = csv.DictWriter(out, fieldnames=rows[0].keys(), delimiter="\t", lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)
