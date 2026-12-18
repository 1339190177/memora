"""Compare long-lived workbench and MCP reads of one immutable vector set."""

import hashlib
import itertools
import json
import os
import sqlite3
import subprocess
from contextlib import closing, contextmanager
from time import perf_counter, sleep

from automatic import coverage, rank
from bench import HTTP, MODEL, elapsed, event, workbench


@contextmanager
def mcp(base):
    with subprocess.Popen(
        [*base, "mcp", "--code"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
    ) as proc:
        seq = itertools.count(1)

        def request(method, params):
            msg = {"jsonrpc": "2.0", "method": method, "params": params}
            if not method.startswith("notifications/"):
                msg["id"] = next(seq)
            proc.stdin.write(json.dumps(msg) + "\n")
            proc.stdin.flush()
            if "id" in msg:
                res = json.loads(proc.stdout.readline())
                if res["id"] != msg["id"] or "error" in res:
                    raise RuntimeError("MCP request failed")
                return res["result"]

        try:
            request(
                "initialize",
                {
                    "protocolVersion": "2025-06-18",
                    "capabilities": {},
                    "clientInfo": {"name": "benchmark", "version": "1"},
                },
            )
            request("notifications/initialized", {})
            if "code.search" not in [
                t["name"] for t in request("tools/list", {})["tools"]
            ]:
                raise RuntimeError("Missing code.search")

            def search(text):
                res = request(
                    "tools/call",
                    {"name": "code.search", "arguments": {"query": text, "limit": 12}},
                )
                if res.get("isError"):
                    raise RuntimeError("code.search failed")
                return json.loads(res["content"][0]["text"])

            yield search
        finally:
            proc.stdin.close()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()


@contextmanager
def web(base, server, name):
    with workbench(base, server, name, owns_model=False) as (_, api):
        yield lambda text: api("code_search", query=text, limit=12)


def compare(base, server, db, root):
    # Host the query model in a separate workbench with a non-Git directory.
    # These readers do not consume body requests, so all 100 questions see
    # exactly the same vectors. Never run against a personal library.
    if coverage(db, root)[2] != 0:
        raise RuntimeError("Expected an empty body cache")
    host_db = db.parent / "model.sqlite"
    host_dir = db.parent / "model-only"
    host_dir.mkdir(exist_ok=True)
    with closing(sqlite3.connect(db)) as c, closing(sqlite3.connect(host_db)) as dest:
        c.backup(dest)
        with c:
            c.execute("DELETE FROM model_autostart")
    host = [*base[:4], host_db, "--project", host_dir]
    original = os.environ.get("MEMORA_INDEX_MATRIX")
    try:
        with workbench(host, server, "model"):
            for _ in range(150):
                try:
                    with HTTP.open(
                        "http://127.0.0.1:18885/v1/models", timeout=2
                    ) as response:
                        if json.load(response)["data"][0]["id"] == MODEL:
                            break
                except OSError:
                    pass
                sleep(0.1)
            else:
                raise RuntimeError("Embedding service did not become ready")
            for entry in ("mcp", "web"):
                for mode in (
                    ("stream", "matrix") if entry == "mcp" else ("matrix", "stream")
                ):
                    name = entry + "_" + mode
                    with closing(sqlite3.connect(db)) as c, c:
                        c.execute("UPDATE code_ref SET wanted=0 WHERE wanted=1")
                    os.environ["MEMORA_INDEX_MATRIX"] = str(int(mode == "matrix"))
                    client = mcp(base) if entry == "mcp" else web(base, server, name)
                    with client as search:
                        orders = []

                        def timed(_, text, lexical, search=search, orders=orders):
                            start = perf_counter()
                            result = search(text)
                            seconds = elapsed(start)
                            if lexical or result["stale"] or result["offline"]:
                                raise RuntimeError("Invalid result")
                            rows = [
                                (h["path"], h["name"], h["start"], h["snippet_start"])
                                for h in result["hits"]
                            ]
                            orders.append(
                                hashlib.sha256(json.dumps(rows).encode()).hexdigest()
                            )
                            return result, seconds

                        for subset in ("previous", "holdout"):
                            rank(
                                base,
                                name + "_" + subset,
                                holdout=subset == "holdout",
                                run_query=timed,
                            )
                        event("orders", tag=name, digests=orders)
                        if coverage(db, root)[2]:
                            raise RuntimeError("Snapshot was not stable")
    finally:
        if original is None:
            os.environ.pop("MEMORA_INDEX_MATRIX", None)
        else:
            os.environ["MEMORA_INDEX_MATRIX"] = original
