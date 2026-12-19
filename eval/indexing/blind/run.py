"""Score an immutable question file. Emit only ranks, timing and public paths."""

import argparse
import csv
import hashlib
import json
import os
import re
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE.parent), str(HERE.parents[1])]
import compare
from automatic import ready
from bench import prepare, workbench
from p0 import search
from schedule import ranks


def rows(args, cases):
    if args.label == "auggie":
        compare.CASES = cases

        def parse(i, result, ms):
            if result.get("isError"):
                raise RuntimeError(f"Auggie failed at {i + 1}")
            body = "\n".join(
                block["text"] for block in result["content"] if block["type"] == "text"
            )
            files = re.findall(r"^Path: (.+)$", body, re.MULTILINE)
            if not files:
                raise ValueError(f"Missing paths at {i + 1}")
            yield cases[i], ms, files, None, None

        yield from compare.augment(args.archive.resolve(), parse, require_index=True)
        return
    args.folder.mkdir(mode=0o700)
    _root, _, base = prepare(args, args.folder.resolve())
    with workbench(base, args.server, args.label) as (_, api):
        status = ready(api, timeout=720)
        print(
            "ready",
            status["files"],
            status["symbols"],
            status["symbol_vectors"],
            flush=True,
        )
        assert status["symbol_vectors"] > 0
        search(api, "Describe the repository layout.")
        time.sleep(0.5)
        ready(api, timeout=60)
        for case in cases:
            result, m = search(api, case["query"], bilingual=True)
            assert m["semantic"] and not result["literal_only"]
            _, symbol = ranks(result, case)
            yield (
                case,
                m["ms"],
                [h["path"] for h in result["hits"]],
                symbol,
                m["expanded"],
            )
        time.sleep(0.5)
        ready(api, timeout=60)


def run(args):
    assert hashlib.sha256(args.cases.read_bytes()).hexdigest() == args.sha
    with args.cases.open() as stream:
        questions = list(csv.DictReader(stream, delimiter="\t"))
    assert len(questions) == 48
    with args.out.open("x") as stream:
        writer = csv.writer(stream, delimiter="\t", lineterminator="\n")
        writer.writerow(
            ["provider", "id", "ms", "file_rank", "symbol12", "expanded", "paths"]
        )
        for q, ms, paths, symbol, expanded in rows(args, questions):
            files = list(dict.fromkeys(p.strip() for p in paths))
            rank = files.index(q["path"]) + 1 if q["path"] in files else 0
            writer.writerow(
                [
                    args.label,
                    q["id"],
                    round(ms, 2),
                    rank,
                    symbol,
                    expanded,
                    json.dumps(files, ensure_ascii=False),
                ]
            )
            stream.flush()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for key in (
        "source",
        "model",
        "server",
        "binary",
        "folder",
        "archive",
        "out",
        "cases",
    ):
        parser.add_argument(
            "--" + key,
            type=lambda p: Path(p).resolve(),
            required=key in ("out", "cases"),
        )
    parser.add_argument("--sha", required=True)
    parser.add_argument("--label", required=True)
    os.environ.update(MEMORA_INDEX_ROUTE="adaptive", MEMORA_INDEX_MATRIX="1")
    os.environ.pop("MEMORA_INDEX_CPU_THREADS", None)
    run(parser.parse_args())
