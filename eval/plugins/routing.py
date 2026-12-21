"""Run unprompted Cursor Agent questions in fresh, revision-pinned checkouts."""

import argparse
import json
import subprocess
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from prepare import checkout, configure
from run import HERE, MODEL, PROJECTS, execute, rows


def prompt(case):
    question = case["question"]
    if case["project"] == "memora":
        question += " Only inspect this checkout, never other repository copies."
    if case["mode"] not in ("skip", "simple"):
        question += (
            "\nStay read-only and offline. Do not run tests. Answer concisely in the language "
            "of the question. Cite decisive repository paths and lines."
        )
    return question


def run(args, case, arm):
    dest = args.output / arm / "runs" / case["id"]
    dest.mkdir(parents=True)
    project = case["project"]
    with tempfile.TemporaryDirectory(prefix="mgcase-") as tmp:
        root = Path(tmp).resolve()
        for directory in ("cursor", "home", "bin"):
            (root / directory).mkdir()
        wrapper = configure(root, args.baseline_memora if arm == "base" else args.memora)
        cwd = root / "m"
        checkout(cwd, args.sources / project, PROJECTS[project]["revision"])
        subprocess.run([wrapper, "code-index"], cwd=cwd, check=True, stdout=subprocess.DEVNULL)
        launcher = args.baseline if arm == "base" else args.launcher
        if arm == "post":
            subprocess.run(
                [launcher, "--install-rule"], cwd=cwd, check=True, stdout=subprocess.DEVNULL
            )
        command = [
            launcher,
            "--mode",
            "ask",
            "--model",
            MODEL,
            "--trust",
            "--approve-mcps",
            "-p",
            "--output-format",
            "stream-json",
            prompt(case),
        ]
        try:
            execute(command, cwd, root, dest, case["id"] + "-" + arm, "memora-graph", 260)
        except subprocess.TimeoutExpired as error:
            (dest / "timeout.json").write_text(json.dumps({"limit": error.timeout}))
            raise


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("sources", type=Path, help="Local repositories named by projects.tsv")
    parser.add_argument("output", type=Path, help="New directory outside the source repositories")
    parser.add_argument("--baseline", type=Path, required=True, help="0.2.0 memora_agent.py")
    repo = HERE.parents[1]
    parser.add_argument("--launcher", type=Path, default=repo / "scripts/memora_agent.py")
    parser.add_argument("--memora", type=Path, default=repo / "target/release/memora")
    parser.add_argument(
        "--baseline-memora", type=Path, help="Optional old binary for end-to-end comparisons"
    )
    parser.add_argument("--ids", nargs="+")
    args = parser.parse_args()
    cases = rows("modes.tsv")
    if args.ids and set(args.ids) - {case["id"] for case in cases}:
        parser.error("Unknown case ID")
    for attr in ("sources", "baseline", "launcher", "memora"):
        setattr(args, attr, getattr(args, attr).resolve(strict=True))
    args.baseline_memora = (args.baseline_memora or args.memora).resolve(strict=True)
    args.output.mkdir(mode=0o700)
    selected = [case for case in cases if not args.ids or case["id"] in args.ids]
    (args.output / "cases.json").write_text(json.dumps([c["id"] for c in selected]))
    with ThreadPoolExecutor(3) as pool:
        jobs = [
            pool.submit(run, args, case, arm)
            for i, case in enumerate(selected)
            for arm in (("base", "post") if i % 2 else ("post", "base"))
        ]
        for job in jobs:
            job.result()


if __name__ == "__main__":
    main()
