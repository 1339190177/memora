"""Paired lexical source-coverage replay: #222, candidate legacy, candidate versioned."""
import argparse
import csv
import os
from pathlib import Path

import check
from ablate import TINY

CAPS = [f"task-{n}" for n in (2048, 4096, 8192)]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("project", type=Path, help="single-commit TinyDB 4.8.2 source distribution")
    parser.add_argument("--base", required=True, type=Path, help="CLI from selected main commit")
    parser.add_argument("--expanded", required=True, type=Path, help="CLI from draft b10324f")
    parser.add_argument("--candidate", required=True, type=Path, help="CLI from the candidate")
    parser.add_argument("--out", required=True, type=Path, help="new TSV path")
    parser.add_argument("--stage-trace", action="store_true",
                        help="attribute compact misses on the pinned public fixture")
    args = parser.parse_args()
    if args.out.exists():
        parser.error("choose a new TSV path")
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith("MEMORA_")}
    cases = check.read(check.HERE / "tinydb.tsv")
    rows = {}
    arms = [("base", args.base, False), ("legacy", args.candidate, False),
            ("versioned", args.expanded, True), ("compact", args.candidate, "compact")]
    for name, binary, versioned in arms:
        trace = args.stage_trace and versioned == "compact"
        options = dict(env, MEMORA_TASK_TRACE="1") if trace else env
        captured = check.capture(args.project.resolve(), binary.resolve(), cases, tree=TINY,
                                 prefix="tiny", variants=CAPS, env=options, versioned=versioned,
                                 trace=trace)
        rows[name] = {(r["variant"], r["key"]): r for r in captured}
        assert len(rows[name]) == len(CAPS) * len(cases) * 2
        assert set(rows[name]) == set(rows["base"])
    with args.out.open("x", encoding="utf-8", newline="") as stream:
        writer = csv.DictWriter(stream, fieldnames=["arm", *check.FIELDS, "expanded_bytes", "expanded_tokens", "stages"],
                                delimiter="\t", lineterminator="\n")
        writer.writeheader()
        for arm, captured in rows.items():
            writer.writerows(dict(arm=arm, **item) for item in captured.values())
    for cap in CAPS:
        ids = [key for key in rows["base"] if key[0] == cap]
        print(cap, *(
            f"{name}={sum(set(rows[name][key]['hits']) == {'1'} for key in ids)}/{len(ids)}"
            for name in rows
        ))
        for name in list(rows)[1:]:
            for key in ids:
                before, after = rows["base"][key]["hits"], rows[name][key]["hits"]
                if before != after:
                    print("  ", name, key[1], before, "→", after)
        if args.compact:
            compact = [rows["compact"][key] for key in ids]
            saved = [r["expanded_tokens"] - r["tokens"] for r in compact]
            print("  same v2 ranges expanded to v1, token delta", min(saved), max(saved),
                  "v1 would exceed cap", sum(r["expanded_tokens"] > int(cap.split("-")[-1]) for r in compact))


if __name__ == "__main__":
    main()
