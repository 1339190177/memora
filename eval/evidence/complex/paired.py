"""Alternate warm code.task requests across two binaries on the same checkout."""
import argparse
import csv
import json
import statistics
import subprocess
import time
from contextlib import ExitStack
from pathlib import Path

from capture import COMMITS, HERE, score


def connect(stack, binary, root, repo, db_root):
    project = (root / repo).resolve()
    db = db_root / (repo + ".db")
    assert db.is_file()
    proc = stack.enter_context(subprocess.Popen(
        [binary, "--project", project, "--db", db, "--home", db_root / ("home-" + repo),
         "mcp", "--code", "--pin-tool", "code.task"],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True))
    stack.callback(proc.stdin.close)
    serial = 0

    def rpc(method, **params):
        nonlocal serial
        msg = dict(jsonrpc="2.0", method=method, params=params)
        if not method.startswith("notifications/"):
            serial += 1
            msg["id"] = serial
        print(json.dumps(msg), file=proc.stdin, flush=True)
        if "id" in msg:
            for line in proc.stdout:
                reply = json.loads(line)
                if reply.get("id") == serial:
                    return reply["result"]
            raise RuntimeError("MCP stopped")

    rpc("initialize", protocolVersion="2025-06-18", capabilities={},
        clientInfo=dict(name="paired", version="1"))
    rpc("notifications/initialized")
    rpc("tools/list")

    def query(q):
        start = time.perf_counter()
        reply = rpc("tools/call", name="code.task",
                    arguments=dict(query=q, lexical=True, budget_tokens=8192))
        ms = round(1000 * (time.perf_counter() - start), 1)
        assert not reply.get("isError"), reply
        return reply["content"][0]["text"], ms

    query("Describe source layout")
    return query


def compare(args):
    with (HERE / "cases.tsv").open() as source:
        cases = list(csv.DictReader(source, delimiter="\t"))
    if args.behavior:
        with (HERE / "behavior.tsv").open() as source:
            prompts = {(r["repo"], r["id"]): r for r in csv.DictReader(source, delimiter="\t")}
        for case in cases:
            case.update(prompts[case["repo"], case["id"]])
    with args.save.open("x") as output:
        writer = csv.writer(output, delimiter="\t", lineterminator="\n")
        writer.writerow(["repo", "id", "lang", "first", "before_ms", "after_ms"])
        for repo, commit in COMMITS.items():
            project = (args.root / repo).resolve()
            git = ["git", "-C", project]
            assert subprocess.check_output([*git, "rev-parse", "HEAD"], text=True).strip() == commit
            assert not subprocess.check_output([*git, "status", "--porcelain"])
            times = [[], []]
            with ExitStack() as stack:
                clients = [connect(stack, args.before.resolve(), args.root, repo, args.before_db_root),
                           connect(stack, args.after.resolve(), args.root, repo, args.root)]
                for i, case in enumerate(c for c in cases if c["repo"] == repo):
                    for j, lang in enumerate(("en", "zh")):
                        first = (i + j) % 2
                        for idx in (first, 1-first):
                            text, ms = clients[idx](case[lang])
                            score(project, text, case, 8192)
                            times[idx].append(ms)
                        writer.writerow([repo, case["id"], lang, ("before", "after")[first],
                                         times[0][-1], times[1][-1]])
                        output.flush()
            print(repo, *(statistics.median(t) for t in times), flush=True)
            assert not subprocess.check_output([*git, "status", "--porcelain"])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("root", "before", "after", "save"):
        parser.add_argument(arg, type=Path)
    parser.add_argument("--behavior", action="store_true", help="Use behavior descriptions")
    parser.add_argument("--before-db-root", type=Path, required=True,
                        help="Separate directory of prebuilt baseline databases")
    args = parser.parse_args()
    if args.before_db_root.resolve() == args.root.resolve():
        parser.error("use separate databases to prevent repeated index invalidation")
    compare(args)
