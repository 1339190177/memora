"""Compare complete lexical MCP responses and latency on paired private indexes."""
import argparse
import csv
import hashlib
import json
import math
import os
from pathlib import Path
import shutil
import signal
import subprocess
import tempfile
import time
from contextlib import contextmanager
from statistics import median


def synthetic(root, size):
    root.mkdir()
    subprocess.run(["git", "init", "-q", root], check=True)
    for start in range(0, size, 100):
        (root / f"part{start}.rs").write_text("".join(
            f"fn item{i}() {{ common(bucket{i % 20}, needle{i}); }}\n"
            for i in range(start, min(start + 100, size))))
    subprocess.run(["git", "-C", root, "add", "."], check=True)
    return [
        dict(id="common", query="common"),
        dict(id="rare", query="needle17"),
        dict(id="mixed", query="common bucket1"),
        dict(id="wide", query="common " + " ".join(f"bucket{i}" for i in range(10))),
        dict(id="en", query="Where does the common function handle needle17 in bucket17?"),
        dict(id="zh", query="哪个函数调用 common 并传入 bucket17 和 needle17？"),
    ]


def deadline(*_):
    raise TimeoutError("MCP deadline exceeded")


@contextmanager
def session(cmd, reference, timeout):
    env = os.environ.copy()
    env.pop("MEMORA_INDEX_FTS_FULL", None)
    if reference:
        # For a pre-fix binary, bypass the row-by-row plan.
        env["MEMORA_INDEX_FTS_FULL"] = "1"
    with subprocess.Popen([*cmd, "mcp", "--code"], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, text=True, env=env) as proc:
        def rpc(seq, method, **params):
            message = dict(jsonrpc="2.0", method=method, params=params)
            if seq:
                message["id"] = seq
            signal.setitimer(signal.ITIMER_REAL, timeout)
            try:
                print(json.dumps(message), file=proc.stdin, flush=True)
                while seq:
                    line = proc.stdout.readline()
                    if not line:
                        raise RuntimeError("MCP server exited")
                    reply = json.loads(line)
                    if reply.get("id") == seq:
                        if "error" in reply or reply["result"].get("isError"):
                            raise RuntimeError(reply)
                        return reply["result"]
            finally:
                signal.setitimer(signal.ITIMER_REAL, 0)
        try:
            rpc(1, "initialize", protocolVersion="2025-06-18", capabilities={},
                clientInfo=dict(name="bm25-guard", version="1"))
            rpc(None, "notifications/initialized")
            rpc(2, "tools/list")
            yield rpc
        finally:
            proc.stdin.close()
            try:
                proc.wait(timeout=1)
            except subprocess.TimeoutExpired:
                proc.kill()


def measure(rpc, seq, case):
    start = time.perf_counter()
    try:
        result = rpc(seq, "tools/call", name="code.search",
                     arguments=dict(query=case["query"], limit=12, full=True))
    except TimeoutError as error:
        raise TimeoutError(f"code.search timed out on case {case['id']}") from error
    ms = (time.perf_counter() - start) * 1000
    data = json.loads(result["content"][0]["text"])
    if data.get("semantic") or data.get("literal_only") or data.get("stale"):
        raise RuntimeError(f"expected fresh lexical results for {case['id']}")
    digest = hashlib.sha256(json.dumps(data, sort_keys=True).encode()).hexdigest()
    files = list(dict.fromkeys(h["path"] for h in data["hits"]))
    if not files and not case.get("path"):
        raise RuntimeError(f"empty fixture result for {case['id']}")
    rank = files.index(case["path"]) + 1 if case.get("path") in files else None
    return dict(ms=round(ms, 3), digest=digest, rank=rank)


@contextmanager
def refreshing(cmd, enabled):
    if not enabled:
        yield None
        return
    # Refresh the same checkout in a separate process. No source edits.
    with subprocess.Popen([*cmd, "code-index"], stdout=subprocess.DEVNULL) as job:
        yield job
        if job.wait(timeout=180):
            raise RuntimeError("background index failed")


def run(cmd, cases, mode, reference, args):
    rows = []
    batches = [[c] for c in cases] if mode == "cold" else [cases]
    for batch in batches:
        with session(cmd, reference, args.timeout) as rpc:
            if mode != "cold":
                measure(rpc, 3, batch[0])
            with refreshing(cmd, mode == "refresh") as job:
                for seq, case in enumerate(batch, 4):
                    overlap = job is not None and job.poll() is None
                    row = measure(rpc, seq, case)
                    rows.append(dict(id=case["id"], overlap=overlap, **row))
    if mode == "refresh" and not any(r["overlap"] for r in rows):
        raise RuntimeError("no query overlapped the index process")
    return rows


def stats(rows):
    times = sorted(r["ms"] for r in rows)
    return dict(n=len(times), p50=round(median(times), 3),
                p95=times[math.ceil(len(times) * .95) - 1],
                p99=times[math.ceil(len(times) * .99) - 1], maximum=times[-1],
                hit5=sum(0 < (r["rank"] or 0) <= 5 for r in rows),
                overlap=sum(r["overlap"] for r in rows))


def compare(args, folder, root, cases, writer):
    seed = folder / "seed.db"
    def command(binary, db):
        return [binary, "--project", root, "--db", db, "--home", folder / "home"]
    started = time.perf_counter()
    index = json.loads(subprocess.check_output(
        [*command(args.binary, seed), "code-index", "--optimize"]))
    print(root.name, "symbols", index["symbols"], "chunks", index["chunks"],
          "index_seconds", round(time.perf_counter() - started, 2), flush=True)
    commands = {}
    for label, binary in [("reference", args.reference), ("candidate", args.binary)]:
        db = folder / (label + ".db")
        shutil.copyfile(seed, db)
        commands[label] = command(binary, db)
    failures = []
    for mode in args.modes:
        samples = {label: [] for label in commands}
        for trial in range(args.rounds):
            order = list(commands) if trial % 2 == 0 else list(reversed(commands))
            for label in order:
                try:
                    rows = run(commands[label], cases, mode, label == "reference", args)
                except (TimeoutError, RuntimeError) as error:
                    raise SystemExit(f"{root.name} {mode} {label} round {trial + 1}: {error}") from error
                samples[label].extend(rows)
        if any(len(rows) != len(cases) * args.rounds for rows in samples.values()):
            raise RuntimeError("incomplete paired run")
        for i, (a, b) in enumerate(zip(*samples.values())):
            same = a["digest"] == b["digest"]
            writer.writerow([root.name, mode, i // len(cases) + 1, a["id"],
                             a["ms"], b["ms"], round(b["ms"] - a["ms"], 3),
                             a["rank"], b["rank"], a["overlap"], b["overlap"], same])
            if not same:
                failures.append((mode, a["id"], "response changed"))
        ref, candidate = map(stats, samples.values())
        print(root.name, mode, "reference", ref, "candidate", candidate, flush=True)
        if args.max_ratio:
            for i, case in enumerate(cases):
                before, after = (median(r["ms"] for r in rows[i::len(cases)])
                                 for rows in samples.values())
                if after > args.max_ratio * before + args.slack_ms:
                    failures.append((mode, case["id"], before, after))
    if failures:
        raise SystemExit(f"regressions: {failures}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--reference", type=Path, help="old binary with full FTS enabled")
    parser.add_argument("--source", type=Path, help="Git checkout matching --cases")
    parser.add_argument("--cases", type=Path, help="TSV with id, query and optional target path")
    parser.add_argument("--sizes", nargs="+", type=int, default=[128, 2048, 10000])
    parser.add_argument("--modes", nargs="+", choices=["cold", "warm", "refresh"],
                        default=["cold", "warm", "refresh"])
    parser.add_argument("--rounds", type=int, default=2)
    parser.add_argument("--timeout", type=float, default=5, help="seconds per RPC")
    parser.add_argument("--max-ratio", type=float, help="fail on per-case median slowdown")
    parser.add_argument("--slack-ms", type=float, default=0)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    if bool(args.source) != bool(args.cases):
        parser.error("supply both --source and --cases")
    if min(args.sizes) < 18 or args.rounds < 1 or args.timeout <= 0:
        parser.error("need at least 18 symbols, positive rounds and timeout")
    args.binary = args.binary.resolve(strict=True)
    args.reference = (args.reference or args.binary).resolve(strict=True)
    signal.signal(signal.SIGALRM, deadline)
    with args.out.open("w", newline="") as out:
        writer = csv.writer(out, lineterminator="\n")
        writer.writerow(["repo", "mode", "round", "id", "reference_ms", "candidate_ms",
                         "delta_ms", "reference_rank", "candidate_rank",
                         "reference_overlap", "candidate_overlap", "same_response"])
        for size in ([None] if args.source else args.sizes):
            with tempfile.TemporaryDirectory() as name:
                folder = Path(name)
                if args.source:
                    root = args.source.resolve(strict=True)
                    with args.cases.open() as source:
                        cases = list(csv.DictReader(source, delimiter="\t"))
                    if not cases:
                        parser.error("empty case set")
                else:
                    root = folder / f"synthetic-{size}"
                    cases = synthetic(root, size)
                compare(args, folder, root, cases, writer)


if __name__ == "__main__":
    main()
