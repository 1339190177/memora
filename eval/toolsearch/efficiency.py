"""Isolated Qoder CLI evaluation. Only synthetic data may reach the model."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import csv
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import time

from workflows import seed, seed_media

MODEL = "DeepSeek-Flash"
READS = set("""
memory.search memory.recall memory.list memory.explain knowledge.query knowledge.inspect
knowledge.recall knowledge.expand checkpoint.list checkpoint.show handoff.list handoff.get
session_handoff.list session_handoff.get tool.search
""".split())
PROMPT = ("Use only read-only Memora MCP tools. No files, web, shell or agents. "
          "Use at most 5 calls. Answer briefly, copying original field values, identifiers "
          "and units verbatim, even in Chinese. ")


def permitted(params):
    args = params.get("arguments", {})
    return (params.get("name") in READS and isinstance(args, dict)
            and not {"call", "arguments"}.intersection(args))


def proxy(folder, cmd):
    with subprocess.Popen(cmd, text=True, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as p, \
            (folder / "trace").open("a") as log:
        count = 0
        for raw in sys.stdin:
            q = json.loads(raw)
            method = q.get("method", "")
            if method == "tools/call":
                count += 1
                if not permitted(q["params"]) or count > 8:
                    raise ValueError("Blocked operation or exceeded budget")
            elif method not in ("initialize", "tools/list", "ping") and not method.startswith("notifications/"):
                raise ValueError("Unexpected method")
            p.stdin.write(raw)
            p.stdin.flush()
            if "id" not in q:
                continue
            for line in p.stdout:
                reply = json.loads(line)
                if reply.get("id") == q["id"]:
                    if method == "tools/list":
                        result = reply["result"]
                        result["tools"] = [t for t in result["tools"] if t["name"] in READS]
                    print(json.dumps([q, reply]), file=log, flush=True)
                    print(json.dumps(reply), flush=True)
                    break
                print(line, end="", flush=True)
        p.stdin.close()


def tasks(suite="efficiency"):
    with Path(__file__).with_name(suite + ".tsv").open() as f:
        return list(csv.DictReader(f, delimiter="\t"))


def launch(binary, out, index, row, flags):
    folder = out / str(index)
    sandbox = folder / "empty"
    sandbox.mkdir(parents=True)
    db = folder / "db"
    project = out / "fixture"
    shutil.copyfile(project / "db", db)
    args = ["-B", str(Path(__file__).resolve()), "proxy", str(folder), str(binary),
            "--project", str(project), "--home", str(folder), "--db", str(db), "mcp",
            "--agent", "codex", "--tool-task", row["query"], "--tool-feedback",
            "--tool-window", "8", *flags]
    config = {"mcpServers": {"memora": {"command": sys.executable, "args": args}}}
    cmd = ["qodercli", "--model", MODEL, "--no-session-persistence", "--strict-mcp-config",
           "--mcp-config", json.dumps(config), "--allowed-mcp-server-names", "memora",
           "--allowed-tools", "mcp__memora__*", "--setting-sources", "project",
           "--permission-mode", "dont_ask", "--output-format", "stream-json",
           "--max-model-request-retries", "1", "--tools", "", "-p", PROMPT + row["query"]]
    start = time.monotonic()
    with (folder / "events").open("w") as events, (folder / "stderr").open("w") as err:
        try:
            rc = subprocess.run(cmd, cwd=sandbox, stdin=subprocess.DEVNULL,
                                stdout=events, stderr=err, timeout=120).returncode
        except subprocess.TimeoutExpired:
            rc = 124
    (folder / "stats").write_text(json.dumps(dict(rc=rc, seconds=round(time.monotonic()-start, 2))))
    print(index, rc, flush=True)


def contains(text, value):
    # Disallow accidental digit matches such as 14 times and identifier prefixes.
    pattern = re.escape(value).replace(r"\ ", r"\s*")
    return re.search(r"(?<![\w-])" + pattern + r"(?![\w-])", text, re.I | re.ASCII) is not None


def source_fields(name, data):
    """Bind each expected field to a source memory, independent of call order."""
    if name == "memory.explain":
        yield f"{data['memory']['id']}.agents", data["agents"]
        return
    if name == "knowledge.inspect":
        data = [data.get("node") or {}]
    elif name != "knowledge.query":
        return
    for node in data:
        key = node.get("memory_id")
        if key is not None:
            yield f"{key}.aliases", node.get("aliases", [])
            yield f"{key}.summary", node.get("summary", "")


def score(row, trace, answer):
    seen, visible, evidence, path = set(), set(), [], []
    repeats = empty = redundant = errors = bad_id = size = 0
    ids = {}
    fields = {}
    for q, reply in trace:
        result = reply.get("result", {})
        if q["method"] == "tools/list":
            visible = {t["name"] for t in result["tools"]}
        if q["method"] != "tools/call":
            continue
        params = q["params"]
        name, args = params["name"], params.get("arguments", {})
        scope = name.split(".")[0]
        key = (name, json.dumps(args, sort_keys=True))
        repeats += key in seen
        seen.add(key)
        path.append(name)
        blocks = [c.get("text", "") for c in result.get("content", [])]
        size += sum(len(block.encode()) for block in blocks)
        # Only the original JSON payload can supply evidence. Recovery hints count toward cost.
        text = blocks[0] if blocks else ""
        ident = args.get("handoff_id", args.get("id"))
        if ident is not None and ids.get(scope) and str(ident) not in ids[scope]:
            bad_id += 1
        if "error" in reply or result.get("isError"):
            errors += 1
            continue
        data = json.loads(text)
        if name == "tool.search":
            found = {t["name"] for t in data["tools"]}
            empty += not found
            redundant += bool(found) and found <= visible
            continue
        if isinstance(data, list):
            keys = ("id", "portable_id", "idempotency_key") if scope == "session_handoff" else ("id",)
            ids.setdefault(scope, set()).update(
                str(v[key]) for v in data if isinstance(v, dict) for key in keys if v.get(key) is not None
            )
        evidence.append(text)
        if row.get("fields"):
            for field, value in source_fields(name, data):
                fields.setdefault(field, []).append(value)
    anchors = row["anchors"].split("|")
    facts = all(contains(answer, a) for a in anchors)
    if row.get("fields"):
        grounded = all(
            any(anchor in v if isinstance(v, list) else contains(v, anchor)
                for v in fields.get(field, []))
            for anchor, field in zip(anchors, row["fields"].split("|"), strict=True)
        )
    else:
        grounded = all(any(contains(t, a) for t in evidence) for a in anchors)
    return dict(passed=int(facts and grounded), facts=int(facts), grounded=int(grounded),
                calls=len(path), bytes=size, repeats=repeats, empty=empty, redundant=redundant,
                errors=errors, unmatched_ids=bad_id, path=",".join(path))


def lines(path):
    if path.exists():
        for line in path.read_text().splitlines():
            yield json.loads(line)


def report(out, suite):
    writer = None
    total = wins = 0
    missing = 0
    for i, row in enumerate(tasks(suite), 1):
        folder = out / str(i)
        stats = json.loads((folder / "stats").read_text())
        events = list(lines(folder / "events"))
        result = next((e for e in reversed(events) if e["type"] == "result"), {})
        selected = any(e.get("subtype") == "init" and e.get("model") == MODEL for e in events)
        failures = sum(bool(c.get("is_error")) for e in events if e["type"] == "user"
                       for c in e["message"]["content"] if isinstance(c, dict))
        outside = any(not c["name"].startswith("mcp__memora__") for e in events
                      if e["type"] == "assistant" for c in e["message"]["content"]
                      if c["type"] == "tool_use")
        valid = (selected and stats["rc"] == 0 and result.get("subtype") == "success"
                 and not outside and not result.get("permission_denials"))
        metrics = score(row, lines(folder / "trace"), result.get("result") or "")
        metrics["passed"] *= int(valid)
        wins += metrics["passed"]
        cost = result.get("total_credits")
        missing += cost is None
        total += cost or 0
        entry = dict(row=i, valid=int(valid), **metrics, cli_errors=failures, credits=cost, **stats)
        if not writer:
            writer = csv.DictWriter(sys.stdout, fieldnames=entry, delimiter="\t", lineterminator="\n")
            writer.writeheader()
        writer.writerow(entry)
    print(dict(passed=wins, known_credits=total, missing=missing,
               credits_per_success=total / wins if wins and not missing else None), file=sys.stderr)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out", type=Path)
    parser.add_argument("--binary", type=Path, help="Run paid evaluations. Omit to score existing traces.")
    parser.add_argument("--suite", choices=("efficiency", "evidence"), default="efficiency")
    parser.add_argument("--jobs", type=int, default=3)
    parser.add_argument("flags", nargs="*")
    args = parser.parse_args()
    out = args.out.resolve()
    if not args.binary:
        report(out, args.suite)
        return
    binary = args.binary.resolve()
    out.mkdir(mode=0o700)
    project = out / "fixture"
    project.mkdir()
    setup = seed_media if args.suite == "evidence" else seed
    setup(binary, project)
    with ThreadPoolExecutor(max_workers=args.jobs) as pool:
        jobs = [pool.submit(launch, binary, out, i, row, args.flags)
                for i, row in enumerate(tasks(args.suite), 1)]
        for job in jobs:
            job.result()


if __name__ == "__main__":
    if sys.argv[1:2] == ["proxy"]:
        proxy(Path(sys.argv[2]), sys.argv[3:])
    else:
        main()
