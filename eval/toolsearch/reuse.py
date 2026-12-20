"""Replay fixed read-only polling alongside a sweep of the tool catalog."""
import csv
import sys
from pathlib import Path

from bench import client, lookup
from window import catalog, names, size


def replay(binary, mode, limit):
    with Path(__file__).with_name("cases.tsv").open() as f:
        queries = [row["query"] for row in csv.DictReader(f, delimiter="\t")
                   if row["target"] != "-" and (mode == "code" or row["mode"] == mode)]
    with client(binary, mode, limit) as send:
        tools = catalog(send)
        core = names(tools)
        reads = misses = total = peak = 0

        def discover(query):
            nonlocal tools, total, peak
            page = lookup(send, {"query": query})
            tools = catalog(send)
            assert core | names(page["tools"]) <= names(tools)
            assert len(tools) <= 4 + limit
            peak = max(peak, len(tools))
            total += size(page) + size(tools)

        # Alternate project monitoring and handoff monitoring. The catalog sweep
        # only requests definitions. Only these four fixed reads reach handlers.
        for i, query in enumerate(queries):
            if i % 4 == 0:
                pair = ("memory.list", "checkpoint.list") if i < len(queries) // 2 else (
                    "handoff.list", "session_handoff.list")
                for target in pair:
                    total += size(tools)
                    if target not in names(tools):
                        misses += 1
                        discover(target)
                    assert target in names(tools)
                    result = send("tools/call", {"name": target, "arguments": {"limit": 1}})
                    assert not result.get("isError"), result
                    reads += 1
            total += size(tools)
            discover(query)
        return [mode, limit, len(queries), reads, misses, peak, total]


if __name__ == "__main__":
    out = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    out.writerow(["policy", "mode", "window", "sweep", "reads", "read_lookups", "peak", "bytes"])
    before, after = sys.argv[1:]
    for policy, binary in (("discovery", before), ("usage", after)):
        for mode in ("default", "code"):
            for limit in (8, 12, 16):
                out.writerow([policy, *replay(binary, mode, limit)])
