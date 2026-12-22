"""Build once, replay a frozen Pero index, or re-score the published ranks."""

import argparse
import csv
import hashlib
import json
import math
import os
import socket
import sqlite3
import subprocess
import time
import urllib.error
from contextlib import closing, contextmanager
from pathlib import Path

import bench

HERE = Path(__file__).resolve().parent
SHA = "06507c7b42688469c4e7298b0a1e16deff06caf291cf0a5b278c308249c3e439"
SUITES = [
    (
        "pero.tsv",
        40,
        "1b5633ab30fad1cceec8377cdae846f23ec8ea95b5b8b74771bad3413fcaf6d1",
    ),
    (
        "blind/cases.tsv",
        48,
        "0cdd48e2b49105135f04f175bb688239b22ecd183153240210ae399fefeadc67",
    ),
]
ARMS = [
    "A",
    "L",
    "B",
    "C",
    "D",
    "T",
    "TW",
    "M",
    "X",
    "G",
    "W",
    "E",
    "P25",
    "P50",
    "P75",
    "P90",
    "P95",
    "F",
    "R",
    "H",
    "EW",
]
FIELDS = [
    "arm",
    "id",
    "inputs",
    "extra",
    "candidates",
    "file_pre",
    "symbol_pre",
    "file",
    "symbol",
]


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as f:
        for block in iter(lambda: f.read(1048576), b""):
            h.update(block)
    return h.hexdigest()


def questions(suites=SUITES):
    cases = []
    for name, n, sha in suites:
        path = HERE / name
        require(digest(path) == sha, f"suite changed: {name}")
        with path.open(encoding="utf-8") as f:
            rows = list(csv.DictReader(f, delimiter="\t"))
        require(len(rows) == n, name)
        require(not {c["path"] for c in cases} & {r["path"] for r in rows}, "overlap")
        cases.extend(dict(r, line=int(r["line"])) for r in rows)
    return cases


def build(args):
    args.directory.mkdir(parents=True, exist_ok=False)
    os.environ["MEMORA_INDEX_CPU_THREADS"] = "0"
    _, _, base = bench.prepare(args, args.directory)
    with bench.workbench(base, args.server, "partial") as (start, status):
        previous = None
        while True:
            state = status()
            phase = state["phase"]
            elapsed = bench.elapsed(start)
            if (phase, state["priority"]) != previous:
                previous = phase, state["priority"]
                bench.event("stage", seconds=elapsed, state=state)
            if bench.index_complete(state):
                return
            require(
                phase not in ("failed", "unavailable", "retry", "model_paused")
                and elapsed < 3600,
                state,
            )
            time.sleep(0.1)


def verify(folder):
    root = folder / "pero"
    db = folder / "index.sqlite"

    def git(*args):
        return subprocess.check_output(["git", *args], cwd=root, text=True).strip()

    require(
        git("rev-parse", "HEAD") == bench.PERO and not git("status", "--porcelain"),
        "expected a clean frozen Pero checkout",
    )
    with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as conn:
        require(
            conn.execute("select project from code_scope").fetchall() == [(str(root),)],
            "expected one isolated scope",
        )
        counts = conn.execute("""
            select count(symbol),count(module),count(chunk),count(distinct input)
            from code_ref join code_filled using(input)
            join code_vector v on v.id=input where length(v.vector)=4096""").fetchone()
        require(counts == (84326, 4770, 0, 88649), counts)
        require(
            not conn.execute(
                "select 1 from code_chunk where vector is not null limit 1"
            ).fetchone(),
            "manual body vectors",
        )
        h = hashlib.sha256()
        for (key,) in conn.execute(
            "select v.key from code_filled d join code_vector v on v.id=d.input order by d.seq"
        ):
            h.update(key)
        bench.event("snapshot", counts=counts, order_sha256=h.hexdigest())
    return db


@contextmanager
def serve(args):
    with socket.socket() as sock:
        sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        sock.bind(("127.0.0.1", 18885))
    cmd = [
        args.server,
        "--offline",
        "--no-ui",
        "--host",
        "127.0.0.1",
        "--port",
        "18885",
        "-m",
        args.model,
        "--embedding",
        "--pooling",
        "last",
        "-c",
        "8192",
        "-b",
        "8192",
        "-ub",
        "8192",
        "--alias",
        bench.MODEL,
        "-np",
        "32",
        "--kv-unified",
        "--kv-unified-per-slot",
        "8192",
        "-ngl",
        "99",
    ]
    with (args.directory / "llama.log").open("a") as log:
        proc = subprocess.Popen(cmd, stdout=log, stderr=log)
        try:
            for _ in range(120):
                require(proc.poll() is None, "llama-server exited, see llama.log")
                try:
                    with bench.HTTP.open(
                        "http://127.0.0.1:18885/health", timeout=1
                    ) as r:
                        if json.load(r)["status"] == "ok":
                            break
                except (urllib.error.URLError, TimeoutError):
                    pass
                time.sleep(0.25)
            else:
                raise TimeoutError("model startup")
            yield
        finally:
            proc.terminate()
            proc.wait(timeout=15)


def replay(args):
    cases = questions()
    db = verify(args.directory)
    with serve(args):
        raw = subprocess.check_output(
            [args.example, db], input=json.dumps(cases), text=True
        )
    rows = [json.loads(line) for line in raw.splitlines()]
    validate(rows)
    with args.output.open("x", newline="") as f:
        writer = csv.DictWriter(
            f,
            fieldnames=FIELDS,
            delimiter="\t",
            lineterminator="\n",
            extrasaction="ignore",
        )
        writer.writeheader()
        writer.writerows(rows)
    return rows


def validate(rows):
    require(
        [(r["arm"], r["id"]) for r in rows]
        == [(a, i) for a in ARMS for i in range(1, 89)],
        "incomplete or reordered replay",
    )
    counts = {}
    for r in rows:
        arm = r["arm"]
        require(counts.setdefault(arm, r["inputs"]) == r["inputs"], r)
        require(0 <= r["extra"] <= (256 if arm in ("E", "EW") else 0), r)
        for k in ("file", "symbol"):
            require(0 <= r[k] <= 12 and 0 <= r[k + "_pre"] <= r["candidates"], r)
            require(not r[k] or r[k + "_pre"], r)
        require(not r["symbol"] or 0 < r["file"] <= r["symbol"], r)
    require(counts["A"] == counts["L"] == 0 and counts["F"] == 88649, counts)
    require(counts["B"] == counts["R"] < counts["D"], counts)
    require(counts["T"] == counts["TW"] == 4357, counts)
    require(
        all(counts[a] == counts["D"] for a in ["C", "M", "X", "G", "W", "E", "EW"]),
        counts,
    )
    order = [counts[a] for a in ["D", "P25", "P50", "P75", "P90", "P95", "F"]]
    require(order == sorted(set(order)), counts)


def read(path):
    with path.open() as f:
        rows = [
            {k: v if k == "arm" else int(v) for k, v in row.items()}
            for row in csv.DictReader(f, delimiter="\t")
        ]
    validate(rows)
    return rows


def metrics(rows):
    ranks = [r["file"] for r in rows]
    result = {
        "inputs": rows[0]["inputs"],
        "extra": sum(r["extra"] for r in rows),
        "mrr": round(math.fsum(1 / n for n in ranks if n) / len(rows), 4),
    }
    for k in (1, 5, 10):
        result[f"top{k}"] = sum(0 < n <= k for n in ranks)
    for key in ("file", "symbol"):
        result[key] = sum(r[key] > 0 for r in rows)
        result[key + "_missing"] = sum(not r[key + "_pre"] for r in rows)
        result[key + "_lost"] = sum(bool(r[key + "_pre"]) and not r[key] for r in rows)
    return result


def changes(base, trial, key, cutoff):
    def hits(rows):
        return {i for i, r in enumerate(rows, 1) if 0 < r[key] <= cutoff}

    a, b = hits(base), hits(trial)
    return sorted(b - a), sorted(a - b)


def report(rows, reference):
    for name, start, end in [("pero", 1, 40), ("blind", 41, 88)]:
        arms = {
            a: [r for r in rows if r["arm"] == a and start <= r["id"] <= end]
            for a in ARMS
        }
        for arm, trial in arms.items():
            print(
                json.dumps(
                    dict(
                        suite=name,
                        arm=arm,
                        **metrics(trial),
                        vs=reference,
                        gains_losses={
                            label: changes(arms[reference], trial, key, cutoff)
                            for label, key, cutoff in [
                                ("top1", "file", 1),
                                ("top5", "file", 5),
                                ("symbol", "symbol", 12),
                            ]
                        },
                    )
                )
            )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--vs", choices=ARMS, default="F")
    sub = parser.add_subparsers(dest="operation", required=True)
    score = sub.add_parser("score")
    score.add_argument("path", type=Path, nargs="?", default=HERE / "partial/ranks.tsv")
    for action in ("build", "replay"):
        p = sub.add_parser(action)
        p.add_argument("directory", type=Path)
        p.add_argument("--server", type=Path, required=True)
        p.add_argument("--model", type=Path, required=True)
        if action == "build":
            p.add_argument("--source", type=Path, required=True)
            p.add_argument("--binary", type=Path, default=Path("target/release/memora"))
        else:
            p.add_argument(
                "--example",
                type=Path,
                default=Path("target/release/examples/partial_index"),
            )
            p.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if args.operation == "score":
        questions()
        report(read(args.path), args.vs)
        return
    args.directory = args.directory.resolve()
    args.model = args.model.resolve()
    args.server = args.server.resolve()
    require(digest(args.model) == SHA, "unexpected model")
    if args.operation == "build":
        build(args)
        verify(args.directory)
    else:
        require(not args.output.exists(), "use a new output path")
        report(replay(args), args.vs)


if __name__ == "__main__":
    main()
