"""One independent cold Pero workbench run. See p0/README.md."""

import argparse
import hashlib
import os
import re
import sqlite3
import subprocess
import tempfile
from collections import Counter
from pathlib import Path
from time import perf_counter, sleep

from automatic import ready
from bench import FILE, elapsed, event, index_complete, prepare, workbench
from schedule import groups, ranks


def go_cases(root):
    # Sample exported top-level definitions, independently of the tested parser.
    names = []
    paths = subprocess.check_output(["git", "ls-files", "-z", "*.go"], cwd=root)
    for path in paths.decode().split("\0"):
        if not path or path.endswith("_test.go"):
            continue
        for i, line in enumerate((root / path).read_text().splitlines(), 1):
            m = re.match(r"^func ([A-Z]\w{5,})[(\[]", line)
            if m:
                names.append((m[1], path, i))
    counts = Counter(n for n, _, _ in names)
    for n, path, line in sorted(
        names, key=lambda t: hashlib.sha256(t[0].encode()).digest()
    ):
        if counts[n] == 1:
            yield {"symbol": n, "path": path, "line": line}


def search(api, text, bilingual=False, lexical=False):
    start = perf_counter()
    r = api("code_search", query=text, limit=12, lexical=lexical, bilingual=bilingual)
    first = elapsed(start)
    if r.get("ticket"):
        extra = api("code_expand", ticket=r["ticket"])
        if extra.get("expanded"):
            r = extra
    assert not r["offline"] and not r["stale"]
    return r, {
        "ms": round(1000 * (perf_counter() - start), 2),
        "first_ms": first * 1000,
        "semantic": r["semantic"],
        "expanded": r.get("expanded", False),
    }


def evaluate(api, db, root):
    cases = [case for group in groups() for case in group]
    with sqlite3.connect(db) as conn:
        counts = dict(
            conn.execute("SELECT name,count(*) FROM code_symbol GROUP BY name")
        )
    for mode, items in [
        ("natural", cases),
        ("name", cases),
        ("go", [("go", i, q) for i, q in enumerate(list(go_cases(root))[:40], 1)]),
    ]:
        for suite, i, q in items:
            text = q["query"] if mode == "natural" else q["symbol"]
            r, metrics = search(api, text, bilingual=mode == "natural")
            assert not r["literal_only"]
            file, symbol = ranks(r, q)
            event(
                "query",
                mode=mode,
                suite=suite,
                id=i,
                file=file,
                symbol=symbol,
                definitions=counts.get(q["symbol"], 0),
                **metrics,
            )
    ready(api, timeout=60)


def edits(api, root):
    path = root / FILE
    original = path.read_bytes()
    try:
        for i in range(20):
            sleep(0.05 + (i * 71 % 350) / 1000)
            name = f"MemoraProbe{i}ForIndex"
            start = perf_counter()
            path.write_bytes(
                original + f"\npub struct {name} {{ pub id: usize }}\n".encode()
            )
            while elapsed(start) < 12:
                r = api("code_search", query=name, limit=1, lexical=True)
                h = next(iter(r["hits"]), {})
                if h.get("path") == FILE and h["name"] == name and h["kind"] == "type":
                    break
                sleep(0.035)
            else:
                raise RuntimeError(name)
            observed = elapsed(start)
            ready(api, timeout=30)
            event("edit", id=i, observed=observed, ready=elapsed(start))
    finally:
        path.write_bytes(original)


def run(args, folder):
    root, db, base = prepare(args, folder)
    if args.original_scope:
        # Only the temporary clone is changed. Exercise the normal allowlist.
        with (root / ".git/info/exclude").open("a") as stream:
            stream.write("\n*.go\n*.md\n*.mdx\n*.markdown\n*.sql\ngo.mod\n")
    with workbench(base, args.server, args.label) as (start, api):
        r = api("code_search", query="AppChatScope", limit=8, lexical=True)
        h = r["hits"][0]
        assert h["path"] == FILE and h["start"] == 6
        event(
            "first",
            seconds=elapsed(start),
            kind=h["kind"],
            fields=all(s in h["snippet"] for s in ["pub app:", "pub panel:"]),
        )
        milestones = {}
        while True:
            s = api()
            if s["phase"] in ("failed", "unavailable", "retry", "model_paused") or elapsed(start) > 420:
                raise RuntimeError(s)
            for name, value in [
                ("structure", s["symbols"]),
                ("vectors", s["symbol_vectors"]),
            ]:
                if value and name not in milestones:
                    milestones[name] = elapsed(start)
            if index_complete(s):
                assert s["symbol_vectors"] > 0
                event(
                    "ready",
                    seconds=elapsed(start),
                    **milestones,
                    files=s["files"],
                    parsed=s["parsed"],
                    symbols=s["symbols"],
                    chunks=s["chunks"],
                    modules=s["modules"],
                    cpu=s["cpu_vectors"],
                    gpu=s["primary_vectors"],
                )
                break
            sleep(0.05)
        evaluate(api, db, root)
        edits(api, root)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("binary", "server", "model", "source"):
        parser.add_argument(
            "--" + key, type=lambda s: Path(s).resolve(strict=True), required=True
        )
    parser.add_argument("--label", required=True)
    parser.add_argument("--original-scope", action="store_true")
    os.environ.update(MEMORA_INDEX_ROUTE="adaptive", MEMORA_INDEX_MATRIX="1")
    os.environ.pop("MEMORA_INDEX_CPU_THREADS", None)
    parser.add_argument(
        "--snapshot",
        type=Path,
        help="Keep the temporary clone and database in a new directory for paired replay",
    )
    args = parser.parse_args()
    if args.snapshot:
        args.snapshot.mkdir(mode=0o700)
        run(args, args.snapshot.resolve())
    else:
        with tempfile.TemporaryDirectory(prefix="memora-p0-") as tmp:
            run(args, Path(tmp).resolve())
