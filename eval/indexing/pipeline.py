"""Run a local CPU / Metal scheduling experiment on the pinned public Pero tree.

Only the temporary benchmark database receives experimental representations.
The workbench, its model settings and the user's index are never modified.
"""

import argparse
import csv
import json
import math
import os
import socket
import sqlite3
import statistics
import struct
import subprocess
import tempfile
import urllib.request
from collections import defaultdict
from concurrent.futures import FIRST_COMPLETED, ThreadPoolExecutor, wait
from contextlib import ExitStack, closing, contextmanager
from pathlib import Path
from time import perf_counter, sleep

from bench import FILE, HTTP, MODEL, device_utilization, elapsed, event, prepare, search


@contextmanager
def server(args, device, folder):
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    url = f"http://127.0.0.1:{port}/v1/"
    options = [
        "--offline",
        "--no-ui",
        "--host",
        "127.0.0.1",
        "--port",
        str(port),
        "-m",
        args.model,
        "--alias",
        MODEL,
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
        "2048",
    ]
    if device == "gpu":
        options += ["-ngl", "99"]
    else:
        n = str(args.cpu_threads)
        options += [
            "--device",
            "none",
            "--no-op-offload",
            "-ngl",
            "0",
            "-t",
            n,
            "-tb",
            n,
        ]
    with (folder / (device + ".log")).open("w") as log:
        proc = subprocess.Popen([args.server, *options], env={}, stdout=log, stderr=log)
        try:
            yield proc, port, url
        finally:
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(10)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()


def ready(proc, port, url):
    for _ in range(150):
        if proc.poll() is not None:
            break
        try:
            with HTTP.open(url + "models", timeout=2) as response:
                if json.load(response)["data"][0]["id"] == MODEL:
                    return
        except OSError:
            sleep(0.1)
    raise RuntimeError(
        f"Expected {MODEL} on local port {port}, check llama-server flags"
    )


def encode(url, batch):
    start = perf_counter()
    data = {"model": MODEL, "input": [text for _, text in batch]}
    req = urllib.request.Request(
        url + "embeddings",
        json.dumps(data, ensure_ascii=False).encode(),
        {"Content-Type": "application/json"},
    )
    with HTTP.open(req, timeout=60) as response:
        result = json.load(response)
    rows = sorted(result["data"], key=lambda row: row["index"])
    if result["model"] != MODEL or [r["index"] for r in rows] != list(
        range(len(batch))
    ):
        raise ValueError("Unexpected embedding response")
    values = []
    for (row_id, _), row in zip(batch, rows, strict=True):
        v = row["embedding"]
        norm = math.sqrt(sum(x * x for x in v))
        if not math.isfinite(norm) or norm <= 0 or len(v) != 1024:
            raise ValueError("Invalid embedding")
        values.append((struct.pack("<1024f", *(x / norm for x in v)), MODEL, row_id))
    return values, result["usage"]["prompt_tokens"], (perf_counter() - start) * 1000


def brief(path, qualified, name, calls, topics):
    stem = Path(path).stem
    words = dict.fromkeys(calls.split()[:3] + topics.split())
    skip = set(name.split())
    summary = " ".join([word for word in words if word not in skip][:10])
    return f"{stem} {qualified}\n{summary}"


def rows(conn, profile):
    for row_id, path, summary in conn.execute(
        "SELECT id,path,summary FROM code_module ORDER BY id"
    ):
        yield "code_module", row_id, f"{path}\nResponsibilities: {summary}"
    if profile == "brief":
        query = """SELECT (SELECT min(id) FROM code_chunk WHERE symbol=s.id),
                          f.path,s.qualified,p.name,p.actions,p.topics
                   FROM code_symbol s JOIN code_file f ON f.id=s.file
                   JOIN code_purpose p ON p.rowid=s.id ORDER BY s.id"""
        for row_id, *fields in conn.execute(query):
            yield "code_chunk", row_id, brief(*fields)
    else:
        query = """SELECT c.id,f.path,s.qualified,c.prefix,c.body FROM code_chunk c
                   JOIN code_symbol s ON c.symbol=s.id
                   JOIN code_file f ON s.file=f.id ORDER BY c.id"""
        for row_id, path, name, prefix, body in conn.execute(query):
            yield "code_chunk", row_id, f"{path} {name}\n{prefix}\n{body}"


def batches(conn, profile, byte_limit):
    # Byte length is only a scheduling estimate. Count real tokens from the server.
    batch, size, current = [], 0, None
    for table, row_id, text in rows(conn, profile):
        n = len(text.encode())
        if batch and (current != table or len(batch) == 32 or size + n > byte_limit):
            yield current, batch
            batch, size = [], 0
        current = table
        batch.append((row_id, text))
        size += n
    if batch:
        yield current, batch


def cpu_seconds(pid):
    raw = subprocess.check_output(["ps", "-o", "time=", "-p", str(pid)])
    fields = raw.strip().decode().split(":")
    return sum(float(value) * 60**i for i, value in enumerate(reversed(fields)))


def latency(samples):
    if not samples:
        return {}
    return {
        "samples": len(samples),
        "p50_ms": round(statistics.median(samples), 2),
        "p95_ms": round(sorted(samples)[math.ceil(len(samples) * 0.95) - 1], 2),
    }


def pipeline(args, conn, workers, start):
    # One outstanding batch per device. The next batch is dispatched before
    # SQLite writeback, so the CPU can commit while Metal is processing it.
    iterator = batches(conn, args.profile, args.byte_limit)
    pending, free = {}, list(workers)
    totals, tokens = defaultdict(int), defaultdict(int)
    times, probes, util = defaultdict(list), [], []
    begin = perf_counter()
    sample_at, report_at = begin + 1, begin + 30
    due = begin + args.probe_interval if args.probe_interval else math.inf
    cpu = {name: cpu_seconds(w[0].pid) for name, w in workers.items()}
    local_start = os.times()
    drained = False
    priority_just_ran = False
    with ThreadPoolExecutor(max_workers=len(workers)) as pool:
        while pending or not drained:
            writes = []
            if pending:
                done, _ = wait(pending, return_when=FIRST_COMPLETED)
                for job in done:
                    dev, table, requested = pending.pop(job)
                    data, count, ms = job.result()
                    free.append(dev)
                    if table is None:
                        probes.append((perf_counter() - requested) * 1000)
                        continue
                    writes.append((table, data))
                    times[dev].append(ms)
                    tokens[dev] += count
            for dev in free:
                if drained:
                    break
                if dev == "gpu" and not priority_just_ran and perf_counter() >= due:
                    # This is a local query embedding only, not a retrieval call.
                    table, batch, requested = None, [(0, "AppChatScope")], due
                    priority_just_ran = True
                    due += args.probe_interval
                else:
                    item = next(iterator, None)
                    if item is None:
                        drained = True
                        break
                    table, batch = item
                    requested = None
                    if dev == "gpu":
                        priority_just_ran = False
                job = pool.submit(encode, workers[dev][2], batch)
                pending[job] = (dev, table, requested)
            free.clear()
            for table, data in writes:
                with conn:
                    result = conn.executemany(
                        f"UPDATE {table} SET vector=?,model=? WHERE id=? AND vector IS NULL",
                        data,
                    )
                    if result.rowcount != len(data):
                        raise RuntimeError("Duplicate or missing benchmark row")
                totals[table] += len(data)
            now = perf_counter()
            if now >= sample_at:
                if (value := device_utilization()) is not None:
                    util.append(value)
                sample_at = now + 1
            if now >= report_at:
                event("progress", seconds=elapsed(start), counts=totals, tokens=tokens)
                report_at = now + 30
    duration = perf_counter() - begin
    local_end = os.times()
    cores = {
        dev: round((cpu_seconds(w[0].pid) - cpu[dev]) / duration, 2)
        for dev, w in workers.items()
    }
    cores["driver"] = round(
        (local_end.user + local_end.system - local_start.user - local_start.system)
        / duration,
        2,
    )
    event(
        "indexed",
        seconds=round(begin - start + duration, 4),
        counts=totals,
        tokens=tokens,
        tokens_per_s=round(sum(tokens.values()) / duration, 1),
        cores=cores,
        agx_samples=len(util),
        agx_median=statistics.median(util) if util else None,
        service={dev: latency(t) for dev, t in times.items()},
        priority=latency(probes),
    )
    expected = (40675, 853653) if args.profile == "brief" else (58663, 9156766)
    if (totals["code_chunk"], sum(tokens.values())) != expected or totals[
        "code_module"
    ] != 3340:
        raise RuntimeError(
            "Unexpected coverage or token count for this model and snapshot"
        )
    for table, expected_count in totals.items():
        (n,) = conn.execute(
            f"SELECT count(*) FROM {table} WHERE model=? AND length(vector)=4096",
            (MODEL,),
        ).fetchone()
        if n != expected_count:
            raise RuntimeError(f"Bad {table} coverage")
    if conn.execute("SELECT count(*) FROM memory").fetchone()[0] != 0:
        raise RuntimeError("Expected code only")


def score(base, modules):
    flags = ["--modules"] if modules else []
    hits = [0, 0, 0]
    for suite in ("cost", "recall", "modules"):
        with (Path(__file__).resolve().parents[1] / suite / "pero.tsv").open() as f:
            for i, q in enumerate(csv.DictReader(f, delimiter="\t"), 1):
                output = subprocess.check_output(
                    base + ["code", q["query"], "--limit", "12", *flags], timeout=40
                )
                result = json.loads(output)
                if not result["semantic"] or result["stale"] or result["offline"]:
                    raise RuntimeError("Expected fresh hybrid search")
                candidates = result["hits"]
                files = list(dict.fromkeys(h["path"] for h in candidates))[:5]
                rank = files.index(q["path"]) + 1 if q["path"] in files else 0
                symbol = next(
                    (
                        j
                        for j, h in enumerate(candidates, 1)
                        if h["path"] == q["path"]
                        and h["name"].split("::")[-1] == q["symbol"]
                        and h["start"] == int(q["line"])
                    ),
                    0,
                )
                hits[0] += rank == 1
                hits[1] += rank > 0
                hits[2] += symbol > 0
                event(
                    "rank", modules=modules, suite=suite, n=i, file=rank, symbol=symbol
                )
    event("score", modules=modules, file1=hits[0], file5=hits[1], symbol12=hits[2])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("source", "server", "model"):
        parser.add_argument("--" + name, required=True, type=Path)
    parser.add_argument("--binary", type=Path, default=Path("target/release/memora"))
    parser.add_argument("--profile", choices=("brief", "full"), default="brief")
    parser.add_argument(
        "--cpu-threads", type=int, default=0, help="Optional CPU inference worker"
    )
    parser.add_argument("--byte-limit", type=int, default=3000)
    parser.add_argument(
        "--probe-interval",
        type=float,
        default=3.0,
        help="Seconds, zero disables probes",
    )
    parser.add_argument(
        "--score", action="store_true", help="Also run the 60 questions twice"
    )
    parser.add_argument(
        "--check-cache",
        action="store_true",
        help="After a full run, test another checkout, a one-line edit and a changed namespace",
    )
    args = parser.parse_args()
    if args.check_cache and args.profile != "full":
        parser.error("--check-cache requires --profile full")
    if (
        args.cpu_threads < 0
        or args.byte_limit <= 0
        or not math.isfinite(args.probe_interval)
        or args.probe_interval < 0
    ):
        parser.error("Invalid batch, thread or probe setting")
    for name in ("source", "server", "model", "binary"):
        setattr(args, name, getattr(args, name).resolve(strict=True))
    with (
        tempfile.TemporaryDirectory(prefix="memora-pipeline-") as tmp,
        ExitStack() as stack,
    ):
        folder = Path(tmp).resolve()
        _, db, base = prepare(args, folder)
        start = perf_counter()
        devices = ["gpu", "cpu"] if args.cpu_threads else ["gpu"]
        workers = {
            key: stack.enter_context(server(args, key, folder)) for key in devices
        }
        begin = os.times()
        status = json.loads(subprocess.check_output(base + ["code-index"], timeout=90))
        end = os.times()
        event(
            "scan",
            seconds=elapsed(start),
            files=status["updated"],
            cpu_seconds=round(
                end.children_user
                + end.children_system
                - begin.children_user
                - begin.children_system,
                2,
            ),
        )
        if status["updated"] != 3307 or status["chunks"] != 58663:
            raise RuntimeError("Unexpected Pero snapshot")
        for instance in workers.values():
            ready(*instance)
        search(base, lexical=True)
        event("lexical_hit", seconds=elapsed(start))
        with closing(sqlite3.connect(db)) as conn:
            conn.execute("PRAGMA journal_mode=WAL")
            settings = {"model": "", "chat": 18884, "embedding": workers["gpu"][1]}
            with conn:
                conn.execute(
                    "INSERT OR REPLACE INTO local_models VALUES (1,?)",
                    (json.dumps(settings),),
                )
            pipeline(args, conn, workers, start)
        # Both Rust and TypeScript declare this exact name. Keep the Rust rank
        # observable after dense indexing, even when the generated interface wins.
        result = json.loads(
            subprocess.check_output(
                base + ["code", "AppChatScope", "--limit", "12"], timeout=30
            )
        )
        if not result["semantic"] or result["offline"] or result["stale"]:
            raise RuntimeError("Expected fresh hybrid search")
        paths = [hit["path"] for hit in result["hits"]]
        event(
            "hybrid",
            top=paths[0] if paths else None,
            rust_rank=paths.index(FILE) + 1 if FILE in paths else 0,
        )
        if args.score:
            for modules in (False, True):
                score(base, modules)
        if args.check_cache:
            from cache_trial import replay

            replay(args, db)


if __name__ == "__main__":
    main()
