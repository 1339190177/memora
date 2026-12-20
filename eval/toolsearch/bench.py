"""Measure discovery on real stdio connections. Never invoke a generated action."""
import csv
import json
import subprocess
import sys
import tempfile
from contextlib import contextmanager, nullcontext
from pathlib import Path
from statistics import median
from time import perf_counter_ns


@contextmanager
def client(binary, mode, window=None, *, grants=(), pins=(), flags=(), fixture=None):
    with (tempfile.TemporaryDirectory() if fixture is None else nullcontext(fixture)) as root:
        cmd = [binary, "--project", root, "--db", str(Path(root) / "db")]
        if fixture is not None:
            cmd.extend(["--home", str(Path(root) / "home")])
        cmd.append("mcp")
        cmd.extend(flags)
        if mode == "code":
            cmd.append("--code")
        for name in pins:
            cmd.extend(["--pin-tool", name])
        for name in grants:
            cmd.extend(["--allow-tool-call", name])
        if window is not None:
            cmd.extend(["--tool-window", str(window)])
        with subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as p:
            seq = 0

            def send(method, params):
                nonlocal seq
                seq += 1
                msg = dict(jsonrpc="2.0", method=method, params=params)
                if not method.startswith("notifications/"):
                    msg["id"] = seq
                p.stdin.write(json.dumps(msg) + "\n")
                p.stdin.flush()
                while "id" in msg:
                    response = json.loads(p.stdout.readline())
                    if response.get("method") == "notifications/tools/list_changed":
                        continue
                    assert response["id"] == seq, response
                    return response["result"]

            send("initialize", dict(protocolVersion="2025-06-18", capabilities={},
                                    clientInfo=dict(name="bench", version="1")))
            send("notifications/initialized", {})
            try:
                yield send
            finally:
                p.stdin.close()
                p.wait(timeout=5)


def lookup(send, args):
    result = send("tools/call", dict(name="tool.search", arguments=args))
    if result.get("isError"):
        raise ValueError(result["content"][0]["text"])
    return json.loads(result["content"][0]["text"])


def bench(binary, *suites):
    writer = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    writer.writerow(["mode", "target", "initial", "rank", "first_page", "bytes", "warm_us",
                     "cold_us", "suite", "query"])
    for suite in suites or ("cases.tsv",):
        run_suite(binary, suite, writer)


def run_suite(binary, suite, writer):
    with Path(__file__).with_name(suite).open() as f:
        cases = list(csv.DictReader(f, delimiter="\t"))
    for mode in ("default", "code"):
        rows = [r for r in cases if r["mode"] == mode]
        if not rows:
            continue
        with client(binary, mode) as send:
            initial = {t["name"] for t in send("tools/list", {})["tools"]}
            def run(row):
                start = perf_counter_ns()
                page = lookup(send, dict(query=row["query"]))
                return page, round((perf_counter_ns() - start) / 1000)
            first = [run(r) for r in rows]
            print(mode, "first lookup us", first[0][1], file=sys.stderr)
            for i, (row, (page, elapsed)) in enumerate(zip(rows, first)):
                times = []
                for _ in range(5):
                    again, us = run(row)
                    assert page == again
                    times.append(us)
                names = [t["name"] for t in page["tools"]]
                target = row["target"]
                rank = names.index(target) + 1 if target in names else 0
                size = len(json.dumps(page, ensure_ascii=False, separators=(",", ":")).encode())
                writer.writerow([mode, target, int(target in initial), rank,
                                 ",".join(names), size, median(times),
                                 elapsed if i == 0 else "", suite, row["query"]])


if __name__ == "__main__":
    bench(*sys.argv[1:])
