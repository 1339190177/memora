"""Run the complete Cursor comparison, isolating each question and each plugin."""

import argparse
import json
import subprocess
import tempfile
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path

from prepare import GRAPHIFY, checkout, configure, stage_graphify
from routing import prompt
from run import HERE, MODEL, PROJECTS, execute, rows


def questions():
    for suite in ("fresh", "modes", "holdout", "cases", "blind", "complex"):
        for row in rows(suite + ".tsv"):
            # Keep criteria outside the model's working tree and the command.
            yield {
                "id": suite + "-" + row["id"],
                "project": row.get("project", "memora"),
                "question": row["question"],
                "mode": "autonomous" if suite == "fresh" else row.get("mode"),
            }


def request(case, skill):
    if case["mode"]:
        return prompt(case)
    return (
        f"Use the {skill} skill and its local MCP server for this repository question. "
        "You can also use local source and Git. Only inspect this checkout. "
        "Stay read-only and offline, do not run tests. Give a concise answer in the "
        "question's language, citing exact repository paths and line numbers for "
        "decisive implementation and test evidence.\n" + case["question"]
    )


def trial(args, case, arm):
    from graphify.install import _cursor_install

    name = case["id"] + "-" + arm
    dest = args.output / "runs" / name
    dest.mkdir()
    with tempfile.TemporaryDirectory(prefix="mgtrial-") as tmp:
        root = Path(tmp).resolve()
        cwd = root / "repo"
        for directory in ("cursor", "home", "bin", "g-plugin/.cursor-plugin"):
            (root / directory).mkdir(parents=True)
        binary = configure(root, args.memora)
        project = case["project"]
        checkout(cwd, args.sources / project, PROJECTS[project]["revision"])
        skill = "memora-graph" if arm == "m" else "graphify"
        with (dest / "prepare.log").open("w") as log:
            if arm == "m":
                command = [HERE.parents[1] / "scripts/memora_agent.py"]
                build = [binary, "code-index"]
            else:
                command = ["agent", "--plugin-dir", stage_graphify(root, args.graphify)]
                build = ["graphify", "update", "."]
            subprocess.run(build, cwd=cwd, check=True, stdout=log, stderr=subprocess.STDOUT)
            if case["mode"]:
                if arm == "m":
                    subprocess.run([*command, "--install-rule"], cwd=cwd, check=True, stdout=log)
                else:
                    if (cwd / ".cursor/rules/graphify.mdc").exists():
                        raise ValueError("Project already has Graphify instructions")
                    _cursor_install(cwd)
        command += [
            "--mode",
            "ask",
            "--model",
            MODEL,
            "--trust",
            "--approve-mcps",
            "-p",
            "--output-format",
            "stream-json",
            request(case, skill),
        ]
        try:
            execute(command, cwd, root, dest, name, skill, args.timeout)
        except subprocess.TimeoutExpired as error:
            (dest / "timeout.json").write_text(json.dumps({"limit": error.timeout}))
            raise


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("sources", type=Path)
    parser.add_argument("graphify", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--memora", type=Path, default=HERE.parents[1] / "target/debug/memora")
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("--timeout", type=int, default=260)
    parser.add_argument("--ids", nargs="+")
    args = parser.parse_args()
    for key in ("sources", "graphify", "memora"):
        setattr(args, key, getattr(args, key).resolve(strict=True))
    sha = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=args.graphify, text=True)
    if sha.strip() != GRAPHIFY:
        parser.error(f"Expected Graphify {GRAPHIFY}")
    cases = [c for c in questions() if not args.ids or c["id"] in args.ids]
    ids = [case["id"] for case in cases]
    if len(ids) != len(set(ids)) or set(args.ids or []) - set(ids):
        parser.error("Duplicate or unknown case ID")
    args.output.mkdir(mode=0o700)
    (args.output / "runs").mkdir()
    (args.output / "cases.json").write_text(json.dumps(ids))
    failed = []
    with ThreadPoolExecutor(args.jobs) as pool:
        jobs = {
            pool.submit(trial, args, case, arm): case["id"] + "-" + arm
            for i, case in enumerate(cases)
            for arm in ("mg" if i % 2 == 0 else "gm")
        }
        for job in as_completed(jobs):
            if error := job.exception():
                failed.append(jobs[job])
                print("FAILED", jobs[job], repr(error)[:240], flush=True)
    if failed:
        raise SystemExit(f"Review failed trials {failed}")


if __name__ == "__main__":
    main()
