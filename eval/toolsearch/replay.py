"""Replay public code requests against two binaries without a model or user DB."""
import argparse
import csv
import json
from itertools import groupby
from pathlib import Path
import statistics
import subprocess
import tempfile
import time


def run(binary, project, home, db, turn):
    cmd = [binary, "--project", project, "--home", home, "--db", db,
           "mcp", "--agent", "codex", "--code", "--allow-tool-call", "code.impact"]
    with subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as proc:
        def rpc(method, params, seq=None):
            request = dict(jsonrpc="2.0", method=method, params=params)
            if seq is not None:
                request["id"] = seq
            print(json.dumps(request), file=proc.stdin, flush=True)
            while seq is not None:
                reply = json.loads(proc.stdout.readline())
                if reply.get("id") == seq:
                    return reply["result"]

        rpc("initialize", dict(protocolVersion="2025-06-18", capabilities={},
                               clientInfo=dict(name="replay", version="1")), 1)
        rpc("notifications/initialized", {})
        rpc("tools/list", {}, 2)
        if any(row["tool"] == "code.impact" for row in turn):
            rpc("tools/call", dict(name="tool.search", arguments=dict(query="code.impact")), 3)
        for seq, row in enumerate(turn, 4):
            tool = row["tool"]
            args = json.loads(row["arguments"])
            if tool == "code.impact":
                args = dict(call=tool, arguments=args)
                tool = "tool.search"
            elif tool not in ("code.search", "code.context"):
                raise ValueError(tool)
            start = time.monotonic()
            result = rpc("tools/call", dict(name=tool, arguments=args), seq)
            ms = (time.monotonic() - start) * 1000
            if result.get("isError"):
                raise RuntimeError(result)
            text = result["content"][0]["text"]
            yield ms, len(text.encode()), json.loads(text)
        proc.stdin.close()
        if proc.wait(timeout=10):
            raise RuntimeError("server exited with an error")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("projects", type=Path, help="directory containing R05, R07, R09")
    args = parser.parse_args()
    with Path(__file__).with_suffix(".tsv").open() as source:
        rows = list(csv.DictReader(source, delimiter="\t"))
    with tempfile.TemporaryDirectory() as folder:
        home = Path(folder)
        for project in sorted({r["project"] for r in rows}):
            subprocess.run([args.baseline, "--project", args.projects / project,
                            "--home", home, "--db", home / (project + ".db"), "code-index"],
                           check=True, stdout=subprocess.DEVNULL)
        trials = [[], []]
        for i in (0, 1, 1, 0):
            binary = (args.baseline, args.candidate)[i]
            trial = []
            for _, group in groupby(rows, lambda r: r["turn"]):
                turn = list(group)
                project = turn[0]["project"]
                trial.extend(run(binary, args.projects / project, home, home / (project + ".db"), turn))
            trials[i].append(trial)
        for tool in sorted({r["tool"] for r in rows}):
            indices = [k for k, row in enumerate(rows) if row["tool"] == tool]
            for label, runs in zip(("baseline", "candidate"), trials):
                ms = [trial[k][0] for trial in runs for k in indices]
                size = sum(runs[0][k][1] for k in indices)
                print(tool, label, len(indices), "requests", size, "bytes per pass",
                      round(statistics.median(ms), 2), "median ms", round(max(ms), 2), "max ms")
            pairs = [(trials[0][0][k][2], trials[1][0][k][2]) for k in indices]
            print(sum(a == b for a, b in pairs), "identical results")
            if tool == "code.context":
                print(sum({e["path"] for e in a["entries"]} == {e["path"] for e in b["entries"]}
                          for a, b in pairs), "identical file sets")
            if tool == "code.search":
                for results in zip(*pairs):
                    hits = [h for r in results for h in r["hits"]]
                    print(sum(h["path"].startswith("dist/") for h in hits), "dist hits",
                          sum(h.get("snippet_repeated", False) for h in hits), "repeated snippets",
                          sum(len(r.get("generated_matches", [])) for r in results), "generated locations")


if __name__ == "__main__":
    main()
