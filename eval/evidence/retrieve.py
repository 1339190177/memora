"""Capture single-query context in a private run directory, outside the indexed trees."""
import argparse
import csv
import hashlib
import json
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
SHA = "25a6284bacd10b03b97161b8b0e88a1070a910d1bebbef005b0bf52be141b9b6"
REPOS = {
    "requests": "b25c87d7cb8d6a18a37fa12442b5f883f9e41741",
    "cobra": "40b5bc1437a564fc795d388b23835e84f54cd1d1",
    "express": "1faf228935aa0a13111f92c28ee795be64ce3f0f",
}


def cases():
    path = HERE / "cases.tsv"
    assert hashlib.sha256(path.read_bytes()).hexdigest() == SHA
    with path.open() as f:
        for task in csv.DictReader(f, delimiter="\t"):
            for lang in ("zh", "en") if int(task["id"]) % 2 else ("en", "zh"):
                yield task, lang, task["id"] + lang


def check(repo, path):
    def git(*args):
        return subprocess.check_output(["git", "-C", path, *args], text=True).strip()
    assert git("rev-parse", "HEAD") == REPOS[repo]
    assert not git("status", "--porcelain", "--ignored")


def save(engine, key, body, ms):
    data = dict(text=body, ms=round(ms, 2))
    with Path("raw", engine + key + ".json").open("x") as f:
        json.dump(data, f, ensure_ascii=False)
    print(engine, key, len(body), round(ms), flush=True)


def memora(repo, questions, engine):
    root = Path("sources", repo).resolve()
    check(repo, root)
    cmd = ["build/release/memora", "--project", root, "--db", f"final/{repo}.sqlite",
           "--home", "final/home", "mcp", "--code"]
    for task, lang, key in questions:
        with subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as proc:
            def send(seq, method, params):
                msg = dict(jsonrpc="2.0", method=method, params=params)
                if seq:
                    msg["id"] = seq
                print(json.dumps(msg), file=proc.stdin, flush=True)
                if seq:
                    for line in proc.stdout:
                        reply = json.loads(line)
                        if reply.get("id") == seq:
                            return reply["result"]
                    raise RuntimeError("MCP closed")

            send(1, "initialize", dict(protocolVersion="2025-06-18", capabilities={},
                                       clientInfo=dict(name="memora-eval", version="1.0")))
            send(None, "notifications/initialized", {})
            send(2, "tools/list", {})
            args = dict(query=task[lang])
            if engine == "wide":
                args["limit"] = 50
            start = time.perf_counter()
            res = send(3, "tools/call", dict(name="code.search", arguments=args))
            proc.stdin.close()
            ms = (time.perf_counter() - start) * 1000
            body = res["content"][0]["text"]
            data = json.loads(body)
            assert data["semantic"] and not (data["offline"] or data["literal_only"] or data["stale"])
            save(engine, key, body, ms)


def auggie(repo, questions):
    import compare
    archive = Path("projects", repo).resolve()
    check(repo, archive)
    compare.CASES = [{"query": task[lang]} for task, lang, _ in questions]

    def record(i, result, ms):
        body = "\n".join(b["text"] for b in result["content"] if b["type"] == "text")
        if result.get("isError") or "Path: " not in body:
            raise RuntimeError(f"Check MCP result at {questions[i][2]}: {body[:160]}")
        save("auggie", questions[i][2], body, ms)
        yield None

    list(compare.augment(archive, record, require_index=True))


if __name__ == "__main__":
    sys.path.insert(0, str(HERE.parent))
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("engine", choices=("memora", "auggie", "wide"))
    args = parser.parse_args()
    Path("raw").mkdir(exist_ok=True)
    for repo in REPOS:
        questions = [q for q in cases() if q[0]["repo"] == repo
                     and not Path("raw", args.engine + q[2] + ".json").exists()]
        if questions:
            if args.engine == "auggie":
                auggie(repo, questions)
            else:
                memora(repo, questions, args.engine)
