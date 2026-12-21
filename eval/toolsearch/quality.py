"""Report frozen retrieval quality over stdio. Protocol errors always fail the run."""
import argparse
import csv
import io
import os
from pathlib import Path
import re
import subprocess

from bench import client, lookup, run_suite

SUITES = (
    "cases", "holdout", "challenge", "paraphrase", "unseen", "transfer",
    "fresh", "conversation", "generalization", "reworded", "unfamiliar",
)


def measure(binary):
    output = io.StringIO()
    for suite in SUITES:
        run_suite(binary, suite + ".tsv", csv.writer(output, delimiter="\t"))
    output.seek(0)
    rows = list(csv.reader(output, delimiter="\t"))
    report = ["## MCP tool retrieval", "", "Quality measurements use the original queries and targets.",
              "", "| Suite | First | First page | Correctly empty |", "|---|---:|---:|---:|"]
    for suite in (*SUITES, "All", "Non-ASCII", "ASCII"):
        group = [r for r in rows if suite == "All" or r[8] == suite + ".tsv"
                 or suite == ("ASCII" if r[9].isascii() else "Non-ASCII")]
        if not group:
            raise RuntimeError(f"No measurements for {suite}")
        hits = [int(r[3]) for r in group if r[1] != "-"]
        absent = [r[4] for r in group if r[1] == "-"]
        report.append(f"| {suite} | {hits.count(1)}/{len(hits)} | "
                      f"{sum(bool(rank) for rank in hits)}/{len(hits)} | "
                      f"{absent.count('')}/{len(absent)} |")
    return report, all(r[4] == "" if r[1] == "-" else r[3] == "1" for r in rows)


def protocol_queries(binary):
    # Keep the natural-language expectations previously embedded in the
    # transport, metadata and profile checks independently replayable.
    with client(binary, "default") as send:
        for task, expected in [
            ("列出已采纳的记忆", ["memory.list"]),
            ("Which files did the latest checkpoint touch?", ["checkpoint.show", "checkpoint.list"]),
            ("Fix a typo in the text of an existing memory.", ["memory.update"]),
            ("Which agents contributed to memory 31?", ["memory.explain"]),
            ("记忆证据有没有被篡改？", ["memory.verify"]),
            ("按expected_version=12取消工作项交接", ["handoff.cancel"]),
            ("会话交接记录", ["session_handoff.get"]),
            ("list checkpoints then display its source conversation", ["checkpoint.show"]),
            ("交接", ["handoff.get", "session_handoff.get"]),
        ]:
            actual = [t["name"] for t in lookup(send, {"query": task})["tools"]]
            if task == "交接":
                ok = set(expected) <= set(actual)
            elif len(expected) > 1 or " then " in task:
                ok = actual == expected
            else:
                ok = actual[:1] == expected
            yield task, ok, actual
    for task, required in [
        ("Show the latest checkpoint files", {"checkpoint.list", "checkpoint.show"}),
        ("Who is the author of the domain knowledge?", {"knowledge.query", "knowledge.inspect", "memory.explain"}),
        ("Show the domain knowledge and who wrote the decision in project memory",
         {"knowledge.query", "memory.list", "memory.explain"}),
    ]:
        with client(binary, "default", flags=["--tool-profile", "guided", "--tool-task", task]) as send:
            visible = {t["name"] for t in send("tools/list", {})["tools"]}
            yield task, required <= visible, sorted(visible)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary")
    parser.add_argument("--strict", action="store_true")
    args = parser.parse_args()
    report, all_first = measure(args.binary)
    queries = list(protocol_queries(args.binary))
    for task, ok, actual in queries:
        if not ok:
            print(f"Missed {task!r}, got {actual}")
    report.extend(["", f"Protocol quality examples passed {sum(ok for _, ok, _ in queries)}/{len(queries)}."])
    # Only assertion mismatches in this explicitly selected suite are advisory.
    run = subprocess.run(
        ["cargo", "test", "--locked", "-p", "memora", "--lib", "mcp::search::tests::quality::",
         "--", "--ignored", "--color", "never"], capture_output=True, text=True)
    print(run.stdout, run.stderr)
    results = [line for line in run.stdout.splitlines() if line.startswith("test result:")]
    result = re.match(r"test result: (ok|FAILED)\. (\d+) passed; (\d+) failed;", results[0]) if len(results) == 1 else None
    if not result or not (int(result[2]) + int(result[3])):
        raise RuntimeError("Strict quality tests did not complete")
    failed = int(result[3])
    misses = sum(line.startswith('Error: "retrieval mismatch at line ') for line in run.stdout.splitlines())
    if failed != misses or run.returncode != (101 if failed else 0):
        raise RuntimeError("Unexpected failure in quality tests")
    report.extend(["", f"Strict Rust quality tests — `{results[0]}`"])
    summary = "\n".join(report) + "\n"
    print(summary)
    if "GITHUB_STEP_SUMMARY" in os.environ:
        with Path(os.environ["GITHUB_STEP_SUMMARY"]).open("a") as out:
            out.write(summary)
    if args.strict and (not all_first or run.returncode or not all(ok for _, ok, _ in queries)):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
