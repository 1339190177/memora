"""Collect first-turn MCP evidence. Use a separate directory for each run."""
import argparse
import csv
import hashlib
import json
from pathlib import Path
import subprocess as sp
import time

import tiktoken

HERE = Path(__file__).resolve().parent
COMMITS = {
    "tokio": "ec4b1d7215a3e1e91797ad3fb6ba0f7c7f3d2566",
    "vue": "6eb29d345aa73746207f80c89ee8b37ff7b949c9",
    "django": "9e7cc2b628fe8fd3895986af9b7fc9525034c1b0",
}
ENC = tiktoken.get_encoding("cl100k_base")
VARIANTS = [(name, cap) for name in ("task", "context") for cap in (4096, 8192)]


def spans(data):
    if "entries" in data:
        for f in data["entries"]:
            for r in f["ranges"]:
                yield f["path"], r["start"], r["end"], r["text"]
    else:
        for r in data["evidence"]:
            if "path" in r:
                yield r["path"], r["start"], r["end"], r["excerpt"]


def score(project, response, case, cap):
    data = json.loads(response)
    tokens = len(ENC.encode_ordinary(response))
    assert tokens <= cap
    if "evidence" in data:
        assert data["limit_tokens"] == cap and data["used_bytes"] == len(response.encode()) <= 65536
    files = {}
    seen = set()
    for path, start, end, excerpt in spans(data):
        if path not in files:
            src = (project / path).resolve()
            assert src.is_relative_to(project)
            files[path] = src.read_text(encoding="utf-8").split("\n")
        lines = excerpt.split("\n")
        assert len(lines) == end - start + 1 and start >= 1
        for n, line in enumerate(lines, start):
            assert (path, n) not in seen
            assert files[path][n-1].strip() == line.strip(), (path, n)
            seen.add((path, n))
    hits = ""
    for ref in case["refs"].split():
        path, n = ref.rsplit(":", 1)
        hits += "1" if (path, int(n)) in seen else ("0" if path in files else "-")
    return hits, tokens, len(files), len(seen)


def capture(root, binary, repo, behavior):
    project = (root / repo).resolve()
    def git(*args):
        return sp.check_output(["git", "-C", project, *args], text=True).strip()

    head = git("rev-parse", "HEAD")
    assert head == COMMITS[repo], (repo, head)
    assert not git("status", "--porcelain")
    assert git("rev-list", "--count", "HEAD") == "1"
    with (HERE / "cases.tsv").open() as f:
        cases = [r for r in csv.DictReader(f, delimiter="\t") if r["repo"] == repo]
    assert len(cases) == 8
    stem = repo + ("-behavior" if behavior else "")
    if behavior:
        with (HERE / "behavior.tsv").open() as f:
            prompts = {r["id"]: r for r in csv.DictReader(f, delimiter="\t") if r["repo"] == repo}
        for case in cases:
            case.update(prompts[case["id"]])
    digest = hashlib.sha256(json.dumps(cases, sort_keys=True).encode()).hexdigest()
    print(repo, head, digest, flush=True)
    for case in cases:
        for ref in case["refs"].split():
            path, n = ref.rsplit(":", 1)
            assert (project / path).read_text().split("\n")[int(n)-1].strip()
    db = root / (repo + ".db")
    args = [binary, "--project", project, "--db", db, "--home", root / ("home-" + repo)]
    if not db.exists():
        start = time.perf_counter()
        info = sp.check_output([*args, "code-index"], text=True)
        (root / (repo + ".time")).write_text(f"real {time.perf_counter()-start:.2f}\n")
        (root / (repo + ".index")).write_text(info)
    cmd = args + ["mcp", "--code", "--pin-tool", "code.task", "--pin-tool", "code.context"]
    with sp.Popen(cmd, stdin=sp.PIPE, stdout=sp.PIPE, text=True) as proc:
        sequence = 0

        def rpc(method, **params):
            nonlocal sequence
            message = dict(jsonrpc="2.0", method=method, params=params)
            if not method.startswith("notifications/"):
                sequence += 1
                message["id"] = sequence
            print(json.dumps(message), file=proc.stdin, flush=True)
            if "id" in message:
                for line in proc.stdout:
                    reply = json.loads(line)
                    if reply.get("id") == sequence:
                        return reply["result"]
                raise RuntimeError("MCP exited")

        def query(question, name, cap):
            start = time.perf_counter()
            reply = rpc("tools/call", name="code." + name,
                        arguments=dict(query=question, lexical=True, budget_tokens=cap))
            ms = round(1000 * (time.perf_counter() - start), 1)
            assert not reply.get("isError"), reply
            return reply["content"][0]["text"], ms

        rpc("initialize", protocolVersion="2025-06-18", capabilities={},
            clientInfo=dict(name="complex", version="1"))
        rpc("notifications/initialized")
        rpc("tools/list")
        for name in ("task", "context"):
            print("warm", name, query("Describe source layout", name, 4096)[1], flush=True)
        with (root / (stem + ".tsv")).open("x") as output, (root / (stem + ".jsonl")).open("x") as raw:
            writer = csv.writer(output, delimiter="\t", lineterminator="\n")
            writer.writerow("repo id kind lang tool cap hits tokens files lines ms".split())
            for i, case in enumerate(cases):
                for lang in (("en", "zh") if i % 2 else ("zh", "en")):
                    shift = i % len(VARIANTS)
                    for name, cap in VARIANTS[shift:] + VARIANTS[:shift]:
                        text, ms = query(case[lang], name, cap)
                        prefix = [repo, case["id"], case["kind"], lang, name, cap]
                        print(json.dumps([prefix, text, ms]), file=raw, flush=True)
                        writer.writerow([*prefix, *score(project, text, case, cap), ms])
                        output.flush()
                print(repo, case["id"], flush=True)
        proc.stdin.close()
    assert git("rev-parse", "HEAD") == head and not git("status", "--porcelain")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("repos", nargs="+", choices=COMMITS)
    parser.add_argument("--binary", type=Path, default=Path("target/release/memora"))
    parser.add_argument("--behavior", action="store_true")
    opts = parser.parse_args()
    for name in opts.repos:
        capture(opts.root.resolve(), opts.binary.resolve(), name, opts.behavior)
