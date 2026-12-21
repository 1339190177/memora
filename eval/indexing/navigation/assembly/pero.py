"""Replay the blind Pero questions against an indexed Git snapshot using MCP."""
import csv
import json
import subprocess
import sys
from pathlib import Path

binary, root, db = map(Path, sys.argv[1:])
assert subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).startswith("bab5d8335")
assert not subprocess.check_output(["git", "status", "--porcelain"], cwd=root)
cases = Path(__file__).resolve().parents[2] / "blind/cases.tsv"
with subprocess.Popen([binary, "--project", root, "--home", db.parent, "--db", db, "mcp", "--code"],
                      text=True, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
    def rpc(method, params, seq=1):
        msg = dict(jsonrpc="2.0", method=method, params=params)
        if seq:
            msg["id"] = seq
        print(json.dumps(msg), file=proc.stdin, flush=True)
        if seq:
            res = json.loads(proc.stdout.readline())
            assert res["id"] == seq and not res["result"].get("isError"), res
            return res["result"]

    def call(name, **args):
        return json.loads(rpc("tools/call", dict(name=name, arguments=args))["content"][0]["text"])

    rpc("initialize", dict(protocolVersion="2025-06-18", capabilities={}, clientInfo=dict(name="replay", version="1")))
    rpc("notifications/initialized", {}, None)
    try:
        for q in csv.DictReader(cases.open(), delimiter="\t"):
            entries = call("code.context", query=q["query"], limit=12, lexical=True)["entries"]
            row = dict(id=q["id"], lang=q["lang"], gold=[int(q["line"]), int(q["end"])], rank=0, interval=[])
            for rank, entry in enumerate(entries, 1):
                if entry["path"] == q["path"]:
                    page = call("code.read", handle=entry["handle"])
                    start = page["start"]
                    end = start + len(page["text"].splitlines()) - 1
                    source = (root / entry["path"]).read_text().splitlines()
                    assert "\n".join(source[start-1:end]).startswith(page["text"].rstrip("\n"))
                    row.update(rank=rank, interval=[start, end], size=len(page["text"].encode()))
                    break
            print(json.dumps(row), flush=True)
    finally:
        proc.stdin.close()
