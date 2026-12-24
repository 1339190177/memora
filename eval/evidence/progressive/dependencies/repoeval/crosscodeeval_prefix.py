"""Capture completion input with the published CrossCodeEval split inside the line."""

import argparse
import json
from pathlib import Path
import sys
import tarfile

from capture import Memora
from completion_pilot import CAP
from completion_usage import auggie_calls, baseline_rows, checked_snapshot, CodeBank
from score import memora_rows, read


def published_splits(archive, ids):
    found = {}
    with tarfile.open(archive, "r:xz") as tar:
        with tar.extractfile("python/line_completion.jsonl") as entry:
            for row in map(json.loads, entry):
                case_id = row["metadata"]["task_id"]
                if case_id in ids:
                    if case_id in found:
                        raise ValueError(f"Duplicate dataset case {case_id}")
                    found[case_id] = row
    if found.keys() != ids:
        raise ValueError(f"Missing dataset cases {ids - found.keys()}")
    return found


def with_prefix(case, row):
    meta = row["metadata"]
    prefix = row["prompt"].rsplit("\n", 1)[-1]
    suffix = row["groundtruth"]
    if (meta["file"], meta["groundtruth_start_lineno"] + 1, meta["right_context_start_lineno"]) != (
        case["path"], case["start"], case["end"]
    ) or (prefix + suffix).rstrip() != case["gold"]:
        raise ValueError(f"Published split differs from frozen source for {case['id']}")
    lines = case["request"].splitlines(keepends=True)
    hole = next(i for i, text in enumerate(lines[1:], 1) if text.rstrip() == case["indent"] + "<HOLE>")
    lines[hole] = prefix + "<HOLE>\n"
    lines[0] = f"Find repository code relevant to completing the missing Python expression in {case['path']}.\n"
    return dict(case, prefix=prefix, suffix=suffix, request="".join(lines))


def capture(args):
    frozen = read(args.cases)
    splits = published_splits(args.dataset, {case["id"] for case in frozen})
    args.work.mkdir(parents=True, exist_ok=True)
    for row in frozen:
        project = (args.masked / row["repo"]).resolve()
        [case] = checked_snapshot(args.snapshots / row["repo"], project, [row])
        case = with_prefix(case, splits[row["id"]])
        bank = CodeBank(project)
        if args.provider == "memora":
            with Memora(args.binary, project, args.work, "0", False) as engine:
                engine.task("Describe the repository layout.", 2048, None)
                payload = engine.task(case["request"], 4 * args.cap, None)
            rows = memora_rows(payload["page"])
            elapsed = payload["ms"]
        else:
            [(case_id, rows, elapsed)] = auggie_calls(project, [case])
            assert case_id == case["id"]
        checked = baseline_rows(rows, case, bank)
        print(json.dumps(dict(case, provider=args.provider, rows=checked, retrieval_ms=elapsed),
                         ensure_ascii=False), flush=True)
        print(f"{case['id']} {args.provider}: {len(checked)} verified lines", file=sys.stderr, flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("dataset", "cases", "snapshots", "masked", "work", "binary"):
        parser.add_argument(f"--{name}", type=Path, required=name != "binary")
    parser.add_argument("--provider", choices=("memora", "auggie"), required=True)
    parser.add_argument("--cap", type=int, default=CAP)
    args = parser.parse_args()
    if args.cap <= 0 or (args.provider == "memora" and args.binary is None):
        parser.error("Memora requires --binary and the cap must be positive")
    capture(args)


if __name__ == "__main__":
    main()
