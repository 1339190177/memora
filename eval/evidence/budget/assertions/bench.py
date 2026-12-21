import sys
import csv
import json
import subprocess
import time
import tempfile
import hashlib
from pathlib import Path
import tiktoken

here = Path(__file__).resolve().parent
out = Path(sys.argv[3])
out.mkdir(parents=True, exist_ok=True)
extra = sys.argv[4:] == ["globset"]
tree = (
    "21b601157b3d2e1466042ef97af7823186b2700d"
    if extra
    else "a73e86cf81ef5eef16713ccacaf15c1fcb1ebb6a"
)
binary = Path(sys.argv[1]).resolve()
repo = Path(sys.argv[2]).resolve()
assert (
    subprocess.check_output(
        ["git", "-C", repo, "rev-parse", "HEAD^{tree}"], text=True
    ).strip()
    == tree
)
assert not subprocess.check_output(
    ["git", "-C", repo, "status", "--porcelain", "--ignored"]
)
cases = [
    c
    for c in csv.DictReader(
        open(here / "globset.tsv" if extra else here.parent / "cases.tsv", encoding="utf-8"),
        delimiter="\t",
    )
    if c["kind"] != "N"
]
enc = tiktoken.get_encoding("cl100k_base")
print(hashlib.sha256(binary.read_bytes()).hexdigest(), flush=True)
sources = {
    str(p.relative_to(repo)): p.read_text(encoding="utf-8").splitlines()
    for p in repo.rglob("*")
    if p.is_file() and ".git" not in p.parts
}
with tempfile.TemporaryDirectory() as tmp, open(out / "scores.tsv", "w", encoding="utf-8") as f:
    cmd = [
        binary,
        "--project",
        repo,
        "--home",
        tmp + "/home",
        "--db",
        tmp + "/db",
        "mcp",
        "--code",
        "--pin-tool",
        "code.task",
        "--pin-tool",
        "code.context",
    ]
    p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    seq = 0

    def rpc(method, **params):
        global seq
        seq += 1
        m = dict(jsonrpc="2.0", params=params, method=method)
        if not method.startswith("notifications/"):
            m["id"] = seq
        print(json.dumps(m), file=p.stdin, flush=True)
        if "id" in m:
            for line in p.stdout:
                d = json.loads(line)
                if d.get("id") == seq:
                    assert "result" in d, d
                    return d["result"]
            raise RuntimeError("closed")

    def query(name, q, cap):
        start = time.monotonic()
        r = rpc(
            "tools/call",
            name=name,
            arguments=dict(query=q, lexical=True, budget_tokens=cap),
        )
        ms = (time.monotonic() - start) * 1000
        assert not r.get("isError"), r
        s = r["content"][0]["text"]
        data = json.loads(s)
        tokens = len(enc.encode_ordinary(s))
        assert tokens <= cap
        rows = {}
        if name == "code.task":
            parts = [
                (e["path"], e["start"], e["excerpt"])
                for e in data["evidence"]
                if "path" in e
            ]
        else:
            parts = [
                (e["path"], a["start"], a["text"])
                for e in data["entries"]
                for a in e["ranges"]
            ]
        for path, start, body in parts:
            for n, line in enumerate(body.split("\n"), start):
                assert sources[path][n - 1].strip() == line.strip()
                assert n not in rows.setdefault(path, set())
                rows[path].add(n)
        return rows, round(ms, 2), tokens

    try:
        rpc(
            "initialize",
            protocolVersion="2025-06-18",
            capabilities={},
            clientInfo=dict(name="compare", version="1"),
        )
        rpc("notifications/initialized")
        rpc("tools/list")
        variants = [
            (tool, cap)
            for cap in [4096, 8192]
            for tool in ["code.context", "code.task"]
        ]
        for tool, cap in variants:
            query(tool, "Describe source layout", cap)
        w = csv.writer(f, delimiter="\t", lineterminator="\n")
        w.writerow("key kind tool cap hits tokens ms".split())
        for i, c in enumerate(sorted(cases, key=lambda t: "TXHCSIN".index(t["kind"]))):
            for lang in ["en", "zh"]:
                for tool, cap in variants:
                    rows, ms, tokens = query(tool, c[lang], cap)
                    hits = ""
                    for loc in c["refs"].split():
                        path, n = loc.rsplit(":", 1)
                        hits += (
                            "-" if path not in rows else str(int(int(n) in rows[path]))
                        )
                    w.writerow(
                        [
                            ("glob" if extra else "rust") + c["id"] + lang,
                            c["kind"],
                            tool,
                            cap,
                            hits,
                            tokens,
                            ms,
                        ]
                    )
            f.flush()
            variants = variants[1:] + variants[:1]
            if i % 10 == 0:
                print(i + 1, flush=True)
    finally:
        p.stdin.close()
        p.wait()
