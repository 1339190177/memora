"""Paired lexical MCP navigation replay. Arguments: binary, query plan, source root, index directory."""
import csv
import hashlib
import json
import subprocess
import sys
import time
from pathlib import Path

binary, plan, src, db = map(Path, sys.argv[1:])
with open(Path(__file__).resolve().parents[1] / "search-170/shortlist/ranks.tsv") as stream:
    reference = {r["id"]:r for r in csv.DictReader(stream, delimiter="\t")}
for key, cases in sorted(json.loads(plan.read_text()).items()):
    root = src / key
    for q in cases:
        ref = reference[q["id"]]
        query = q["query"].encode()[:4096].decode(errors="ignore")
        assert hashlib.sha256(query.encode()).hexdigest() == ref["query_sha256"]
        assert q["files"] == json.loads(ref["gold"]) and q["sha"] == ref["sha"]
    if not (db / (key + ".db")).exists():
        db.mkdir(parents=True,exist_ok=True)

    assert subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip() == cases[0]["sha"]
    assert not subprocess.check_output(["git", "status", "--porcelain"], cwd=root)
    if not (db / (key + ".db")).exists():
        subprocess.run([binary, "--home", db, "--db", db / (key + ".db"), "--project", root,
                        "code-index"], stdout=subprocess.DEVNULL, check=True)
    with subprocess.Popen([binary, "--home", db, "--db", db / (key + ".db"), "--project", root,
                           "mcp", "--code"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as proc:
        def rpc(method, params, seq=None):
            msg = dict(jsonrpc="2.0", method=method, params=params)
            if seq is not None:
                msg["id"] = seq
            proc.stdin.write(json.dumps(msg) + "\n")
            proc.stdin.flush()
            if seq is not None:
                res = json.loads(proc.stdout.readline())
                assert res["id"] == seq and not res["result"].get("isError"), res
                return res["result"]
        rpc("initialize", dict(protocolVersion="2025-06-18", capabilities={},
                               clientInfo=dict(name="replay", version="1")), 1)
        rpc("notifications/initialized", {})
        try:
            warm = dict(query=cases[0]["query"].encode()[:4096].decode(errors="ignore"),
                        limit=12, lexical=True, supplement=True)
            rpc("tools/call", dict(name="code.context", arguments=warm), 0)
            for n, case in enumerate(cases):
                row = dict(id=case["id"], gold=case["files"], sha=case["sha"])
                for j in range(2):
                    enabled = (int(case["id"][1:]) + j) % 2 == 1
                    args = dict(query=case["query"].encode()[:4096].decode(errors="ignore"),
                                limit=12, lexical=True, supplement=enabled)
                    t = time.monotonic()
                    data = rpc("tools/call", dict(name="code.context", arguments=args), 2+n*2+j)
                    ms = round((time.monotonic()-t)*1000, 2)
                    raw = data["content"][0]["text"]
                    nav = json.loads(raw)
                    assert len(raw.encode()) <= 8192 and not nav["literal_only"]
                    row["new" if enabled else "base"] = dict(ms=ms, paths=[e["path"] for e in nav["entries"]],
                                                            via=[e["via"] for e in nav["entries"]])
                print(json.dumps(row), flush=True)
        finally:
            proc.stdin.close()
