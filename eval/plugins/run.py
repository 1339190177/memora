"""Run a paired Cursor Agent comparison in two prepared, disposable checkouts."""

import argparse
import csv
import json
import os
import re
import signal
import subprocess
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent


def rows(name):
    with (HERE / name).open() as file:
        return list(csv.DictReader(file, delimiter="\t"))


PROJECTS = {row["project"]: row for row in rows("projects.tsv")}
MODEL = "composer-2.5"


def check_isolation(dest):
    for path in [
        dest / "events.jsonl",
        *dest.glob("partial-event.txt"),
        *dest.glob("????????-????-????-????-????????????.txt"),
    ]:
        line = path.read_text()
        if (
            "eval/plugins/" in line
            or "agent-transcripts/" in line
            or "modes.tsv" in line
            or "criteria.tsv" in line
            or r"question\tcheck1\tcheck2" in line
            or (
                "check3" in line
                and any(
                    name in line
                    for name in ("fresh.tsv", "blind.tsv", "complex.tsv", "holdout.tsv")
                )
            )
        ):
            raise RuntimeError(f"Evaluation material visible, discard both arms of {dest.name}")


def capture_outputs(dest):
    """Keep Cursor's large MCP results alongside the run before its cache expires."""
    projects = (Path.home() / ".cursor/projects").resolve()
    for line in (dest / "events.jsonl").read_text().splitlines():
        event = json.loads(line)
        if event.get("subtype") != "completed":
            continue
        tool = event.get("tool_call", {}).get("mcpToolCall", {})
        for item in tool.get("result", {}).get("success", {}).get("content", []):
            location = item.get("text", {}).get("outputLocation")
            if not location:
                continue
            path = Path(location["filePath"]).resolve(strict=True)
            if (
                path.parent.parent.parent != projects
                or path.parent.name != "agent-tools"
                or not re.fullmatch(r"[0-9a-f-]{36}\.txt", path.name)
                or path.stat().st_size != int(location["sizeBytes"])
            ):
                raise ValueError(f"Verify external Cursor result manually: {path}")
            (dest / path.name).write_bytes(path.read_bytes())


def run(root, case, arm):
    cwd = root / arm
    plugin, skill = {
        "m": (root / "memora", "memora-graph"),
        "g": (root / "g-plugin", "graphify"),
    }[arm]
    prompt = (
        f"Use the {skill} skill and its local MCP server for this repository question. "
        "You can also use local source and Git. Stay read-only and offline, do not run tests. "
        "Give a concise answer in the question's language, citing exact repository paths and "
        "line numbers for decisive implementation and test evidence.\n" + case["question"]
    )
    command = [
        "agent",
        "--plugin-dir",
        str(plugin),
        "-p",
        "--mode",
        "ask",
        "--trust",
        "--approve-mcps",
        "--model",
        MODEL,
        "--output-format",
        "stream-json",
        prompt,
    ]
    name = case["id"] + "-" + arm
    dest = root / "runs" / name
    dest.mkdir()
    execute(command, cwd, root, dest, name, skill, 180)


def execute(command, cwd, root, dest, name, skill, timeout):
    """Record the same tool and answer evidence for prompted and unprompted runs."""
    started = time.monotonic()
    # The launcher starts Agent, which starts MCP. Stop the whole trial on timeout.
    with (
        (dest / "stderr").open("w") as errors,
        subprocess.Popen(
            command,
            cwd=cwd,
            start_new_session=os.name == "posix",
            text=True,
            stdout=subprocess.PIPE,
            stderr=errors,
            env=dict(
                os.environ,
                CURSOR_CONFIG_DIR=str(root / "cursor"),
                PATH=str(root / "bin") + os.pathsep + os.environ["PATH"],
            ),
        ) as proc,
    ):
        try:
            stdout, _ = proc.communicate(timeout=timeout)
        except subprocess.TimeoutExpired as error:
            if os.name == "posix":
                os.killpg(proc.pid, signal.SIGKILL)
            else:
                proc.kill()
            # TimeoutExpired keeps bytes even in text mode. The last write may
            # stop mid-character. Keep it searchable outside the valid JSONL.
            partial = (error.stdout or b"").decode("utf-8", errors="replace")
            complete, _, tail = partial.rpartition("\n")
            if tail:
                try:
                    json.loads(tail)
                except json.JSONDecodeError:
                    (dest / "partial-event.txt").write_text(tail)
                else:
                    complete = partial
            (dest / "events.jsonl").write_text(complete)
            capture_outputs(dest)
            raise
    seconds = round(time.monotonic() - started, 2)
    events = [json.loads(line) for line in stdout.splitlines() if line.strip()]
    with (dest / "events.jsonl").open("w") as out:
        for event in events:
            if event["type"] in ("system", "user", "tool_call", "result"):
                print(json.dumps(event, ensure_ascii=False), file=out)
    capture_outputs(dest)
    check_isolation(dest)
    calls = [
        e["tool_call"] for e in events if e["type"] == "tool_call" and e["subtype"] == "completed"
    ]
    results = [e for e in events if e["type"] == "result"]
    result = results[-1] if results else {}
    (dest / "answer.md").write_text(result.get("result", ""))
    mcp = [c["mcpToolCall"] for c in calls if "mcpToolCall" in c]
    row = {
        "name": name,
        "wall": seconds,
        "exit": proc.returncode,
        "model": events[0].get("model") if events else None,
        "duration_ms": result.get("duration_ms"),
        "usage": result.get("usage"),
        "calls": len(calls),
        "skill": any(
            c.get("readToolCall", {})
            .get("result", {})
            .get("success", {})
            .get("path", "")
            .endswith(f"/{skill}/SKILL.md")
            for c in calls
        ),
        "protocol_ok": [
            c["args"]["name"]
            for c in mcp
            if "success" in c["result"] and not c["result"]["success"].get("isError")
        ],
        "attempts": len(mcp),
    }
    (dest / "stats.json").write_text(json.dumps(row, indent=2))
    print(json.dumps(row), flush=True)
    if (
        proc.returncode
        or result.get("is_error")
        or not result.get("result")
        or row["model"] != "Composer 2.5"
    ):
        raise RuntimeError(f"Agent failed, see {dest}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("ids", nargs="*")
    args = parser.parse_args()
    root = args.root.resolve()
    if not (root / "cursor/cli-config.json").is_file() or not (root / "bin/memora").is_file():
        parser.error("Run prepare.py first")
    project = (root / "project").read_text().strip()
    revision = PROJECTS[project]["revision"]
    for arm in ("m", "g"):
        sha = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root / arm, text=True)
        if sha.strip() != revision:
            parser.error(f"{arm} requires {revision}")
    if not (root / "memora/.cursor-plugin/plugin.json").is_file():
        parser.error("Missing staged plugin")
    (root / "runs").mkdir(exist_ok=True)
    cases = (
        rows("cases.tsv")
        if project == "memora"
        else [c for c in rows("blind.tsv") + rows("complex.tsv") if c["project"] == project]
    )
    if not cases:
        parser.error("No cases for this project")
    if set(args.ids) - {case["id"] for case in cases}:
        parser.error("Unknown case ID")
    with ThreadPoolExecutor(2) as pool:
        for i, case in enumerate(cases):
            if args.ids and case["id"] not in args.ids:
                continue
            jobs = [pool.submit(run, root, case, arm) for arm in ("mg" if i % 2 else "gm")]
            for job in jobs:
                job.result()


if __name__ == "__main__":
    main()
