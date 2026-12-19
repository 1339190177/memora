"""Replay the Pero embedding and retrieval workload on Apple Silicon."""

import argparse
import concurrent.futures as cf
import csv
import ctypes as C
import heapq
import http.client as hc
import json
import math
import os
import socket
import sqlite3
import statistics as st
import subprocess as sp
import time
from collections import deque
from pathlib import Path

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument(
    "snapshot",
    type=Path,
    help="Closed, single-project Pero index with complete symbol vectors",
)
parser.add_argument("--batch", type=int, choices=[16, 32], default=32)
args = parser.parse_args()
root = args.snapshot.resolve(strict=True)
if Path(str(root) + "-wal").exists():
    raise ValueError("Use a closed snapshot with no WAL")
db = sqlite3.connect(root.as_uri() + "?mode=ro&immutable=1", uri=True)
db.execute("pragma temp_store=memory")
N = 40675
K = 1024
F = C.c_float
clock = time.perf_counter
acc = C.CDLL("/System/Library/Frameworks/Accelerate.framework/Accelerate")
m = (F * (N * K))()
y = (F * N)()
i = -1
for i, (v,) in enumerate(
    db.execute(
        "select v.vector from code_ref r join code_vector v on v.id=r.input where r.symbol is not null and v.vector is not null order by r.symbol"
    )
):
    if i >= N or not v or len(v) != 4096:
        raise ValueError("Invalid Pero matrix")
    C.memmove(C.addressof(m) + 4096 * i, v, 4096)
if (
    not db.execute("SELECT count(*) FROM code_ref WHERE symbol IS NOT NULL").fetchone()[
        0
    ]
    == N
    or i + 1 != N
):
    raise ValueError("Expected 40,675 complete symbol embeddings")


def search(x):
    t = clock()
    acc.cblas_sgemv(101, 111, N, K, F(1), m, K, x, 1, F(0), y, 1)
    u = clock()
    out = heapq.nlargest(12, range(N), key=y.__getitem__)
    return (u - t) * 1000, out


texts = []
for path, name, n, c, a in db.execute(
    "SELECT f.path,s.qualified,p.name,p.actions,p.topics FROM code_symbol s JOIN code_file f ON f.id=s.file JOIN code_purpose p ON p.rowid=s.id ORDER BY s.id"
):
    seen = set(n.split())
    words = [w for w in dict.fromkeys(c.split()[:3] + a.split()) if w not in seen][:10]
    texts.append(Path(path).stem + " " + name + "\n" + " ".join(words))
db.close()
queries = [
    "Instruct: Given a programming question, retrieve the source code that implements the requested behavior.\nQuery: "
    + r["query"]
    for r in csv.DictReader(
        Path(__file__).with_name("queries.tsv").open(), delimiter="\t"
    )
]
batches = []
b = []
z = 0
M = 2048
for i in range(M):
    txt = texts[i * N // M]
    size = len(txt.encode())
    if b and (len(b) >= args.batch or z + size > 3000):
        batches.append(b)
        b = []
        z = 0
    b.append(txt)
    z += size
if b:
    batches.append(b)
model = "Qwen3-Embedding-0.6B-Q8_0"


def other():
    return set(
        int(l.split()[0])
        for l in sp.check_output(["ps", "-axo", "pid,comm"], text=True).splitlines()
        if l.strip().endswith("/llama-server")
    ) - set(p.pid for p in procs)


def start(cpu):
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
    opt = (
        ["--device", "none", "--no-op-offload", "-ngl", "0", "-t", "6", "-tb", "6"]
        if cpu
        else ["-ngl", "99"]
    )
    p = sp.Popen(
        [
            os.environ["SERVER"],
            "--offline",
            "--no-ui",
            "--host",
            "127.0.0.1",
            "--port",
            str(port),
            "-m",
            os.environ["MODEL"],
            "--alias",
            model,
            "--embedding",
            "--pooling",
            "last",
            "-c",
            "8192",
            "-b",
            "8192",
            "-ub",
            "8192",
            "-np",
            "32",
            "--kv-unified",
            "--kv-unified-per-slot",
            "8192",
            *opt,
        ],
        env={},
        stdin=sp.DEVNULL,
        stdout=sp.DEVNULL,
        stderr=sp.DEVNULL,
    )
    procs.append(p)
    for _ in range(100):
        if p.poll() is not None:
            raise RuntimeError("llama-server exited")
        try:
            h = hc.HTTPConnection("127.0.0.1", port, timeout=3)
            h.request("GET", "/v1/models")
            r = h.getresponse()
            r.read()
            if r.status == 200:
                return h
        except OSError:
            pass
        time.sleep(0.05)
    raise RuntimeError("startup")


def embed(h, b):
    h.request(
        "POST",
        "/v1/embeddings",
        json.dumps(dict(model=model, input=b)).encode(),
        {"Content-Type": "application/json"},
    )
    r = h.getresponse()
    body = r.read()
    if r.status != 200:
        raise RuntimeError(r.status)
    d = json.loads(body)
    if len(d["data"]) != len(b):
        raise ValueError("Incomplete batch")
    return d


def summary(ls):
    return [
        round(st.median(ls), 3),
        round(sorted(ls)[math.ceil(0.95 * len(ls)) - 1], 3),
    ]


def run(dual, pool):
    jobs = deque(batches)
    t = clock()
    due = t + 0.125
    results = []
    cpuN = 0
    f = None
    tokens = 0
    while jobs or f:
        if f and f.done():
            tokens += f.result()["usage"]["prompt_tokens"]
            f = None
        if dual and f is None and len(jobs) > (320 // args.batch + 1):
            b = jobs.popleft()
            cpuN += len(b)
            f = pool.submit(embed, cpu, b)
        if clock() >= due and jobs and len(results) < 15:
            if len(results) % 3 == 0 and other():
                raise RuntimeError("other model started")
            t1 = clock()
            vec = embed(gpu, [queries[len(results)]])["data"][0]["embedding"]
            t2 = clock()
            k, idx = search((F * K)(*vec))
            now = clock()
            results.append(
                [
                    (t1 - due) * 1000,
                    (t2 - t1) * 1000,
                    k,
                    (now - t2) * 1000,
                    (now - due) * 1000,
                    idx,
                ]
            )
            due += 0.26
        if jobs:
            tokens += embed(gpu, jobs.popleft())["usage"]["prompt_tokens"]
        elif f:
            tokens += f.result()["usage"]["prompt_tokens"]
            f = None
    elapsed = clock() - t
    print(
        "dual",
        dual,
        "n",
        len(results),
        "elapsed",
        round(elapsed, 3),
        "items/s",
        round(M / elapsed, 2),
        "cpu",
        cpuN,
        "tokens",
        tokens,
        "wait,embed,matrix,withTop12,total p50/p95",
        *[summary(v) for v in list(zip(*results))[:5]],
        flush=True,
    )
    return results, elapsed


procs = []
try:
    if other():
        raise RuntimeError("another model in use")
    gpu = start(False)
    cpu = start(True)
    embed(cpu, batches[0])
    embed(gpu, batches[0])
    embed(gpu, batches[1])
    search(m)
    runs = []
    with cf.ThreadPoolExecutor(1) as pool:
        for dual in [False, True, True, False]:
            runs.append(run(dual, pool))
    for ix in [(0, 3), (1, 2)]:
        rr = runs[ix[0]][0] + runs[ix[1]][0]
        print(
            ix,
            "elapsed mean",
            st.mean(runs[i][1] for i in ix),
            "combined",
            *[summary(v) for v in list(zip(*rr))[:5]],
        )
    if any(len(r[0]) != 15 for r in runs):
        raise RuntimeError("Incomplete query schedule")
    print(
        "same rankings",
        sum(
            len({tuple(v[-1]) for v in group}) == 1
            for group in zip(*(r[0] for r in runs))
        ),
    )
finally:
    for p in procs:
        if p.poll() is None:
            p.terminate()
    for p in procs:
        try:
            p.wait(5)
        except sp.TimeoutExpired:
            p.kill()
            p.wait()
