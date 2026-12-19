"""Unified verification for Pero indexing and retrieval issues #24, #25 and #26.

Runs the local unit and integration tests that do not need a model, then
optionally repeats the lexical worktree benchmark and the paired workbench
script when the matching environment variables are present.
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def run(cmd, env=None):
    print("+", " ".join(cmd), flush=True)
    subprocess.run(cmd, cwd=ROOT, check=True, env=env)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path)
    parser.add_argument("--source", type=Path)
    parser.add_argument("--skip-tests", action="store_true")
    parser.add_argument("--lexical", action="store_true")
    parser.add_argument("--paired", action="store_true")
    parser.add_argument("--out", type=Path, default=ROOT / "eval/indexing/perf")
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)

    if not args.skip_tests:
        run(["cargo", "test", "-p", "memora-code", "--locked", "--test", "lookup"])
        run(["cargo", "test", "-p", "memora-code", "--locked", "--test", "postings"])
        run(
            [
                "cargo",
                "test",
                "-p",
                "memora-runtime",
                "--locked",
                "--lib",
                "translate",
            ]
        )
        run(
            [
                "cargo",
                "test",
                "--locked",
                "--test",
                "code_indexing",
                "bilingual_search_pins_the_original_and_rechecks_visibility",
            ]
        )

    summary = {"tests": "passed" if not args.skip_tests else "skipped"}
    if args.lexical:
        if not args.binary or not args.source:
            raise SystemExit("--lexical requires --binary and --source")
        lexical = {}
        for trees in (1, 2, 4):
            out = args.out / f"lexical-{trees}.json"
            run(
                [
                    sys.executable,
                    "eval/indexing/lexical_bench.py",
                    "--binary",
                    str(args.binary.resolve()),
                    "--source",
                    str(args.source.resolve()),
                    "--trees",
                    str(trees),
                    "--out",
                    str(out),
                ]
            )
            lexical[str(trees)] = json.loads(out.read_text())
        summary["lexical"] = {
            trees: {
                "index_seconds": data["index_seconds"],
                "cli": {
                    project["project"]: {
                        kind: {
                            "p50_ms": stats["p50_ms"],
                            "p95_ms": stats["p95_ms"],
                            "n": stats["n"],
                        }
                        for kind, stats in project["cli"].items()
                    }
                    for project in data["projects"]
                },
            }
            for trees, data in lexical.items()
        }

    if args.paired:
        missing = [
            name
            for name in (
                "BEFORE",
                "AFTER",
                "PERO",
                "SERVER",
                "MODEL",
                "MEMORA_MT_PYTHON",
                "MEMORA_MT_ZH_EN",
                "RAW",
                "OUT",
            )
            if not os.environ.get(name)
        ]
        if missing:
            raise SystemExit("paired run missing " + ", ".join(missing))
        run(["bash", "eval/indexing/shared/reproduce.sh"])
        summary["paired"] = "completed"

    (args.out / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print(json.dumps(summary, indent=2))


if __name__ == "__main__":
    main()
