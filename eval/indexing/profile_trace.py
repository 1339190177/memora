"""Summarize the metadata-only stderr stream from MEMORA_INDEX_PROFILE=1."""

import argparse
import csv
import math
import statistics
import sys
from collections import defaultdict
from typing import NamedTuple


class Span(NamedTuple):
    pid: int
    start: int
    us: int
    stage: str
    kind: str
    count: int
    size: int

    @property
    def end(self):
        return self.start + self.us


def read(stream):
    for line in stream:
        if line.startswith("memora-index\t"):
            _, pid, start, us, stage, kind, n, size = line.rstrip().split("\t")
            yield Span(int(pid), int(start), int(us), stage, kind, int(n), int(size))


def select(spans, mode):
    if mode == "cold":
        # The first ready marker closes the initial queue. Exclude queries
        # from separate CLI processes and later switches in the same process.
        ready = next((s for s in spans if s.stage == "model.ready"), None)
        if not ready:
            raise ValueError("Missing first ready marker")
        return [s for s in spans if s.pid == ready.pid and s.end <= ready.end]
    if mode in ("hybrid", "lexical"):
        queries = {s.pid for s in spans if s.stage == "search.results"}
        hybrid = {s.pid for s in spans if s.stage == "dense.scan"}
        pids = hybrid if mode == "hybrid" else queries - hybrid
        return [
            s
            for s in spans
            if s.pid in pids and s.stage.startswith(("search.", "dense."))
        ]
    return spans


def union(spans):
    # Merge overlaps within a process only. Worker clocks use its shared epoch.
    duration = 0
    ends = defaultdict(int)
    for s in sorted(spans, key=lambda s: s.start):
        duration += max(0, s.end - max(s.start, ends[s.pid]))
        ends[s.pid] = max(ends[s.pid], s.end)
    return duration


def report(spans, output):
    if not spans:
        raise ValueError("No matching profile data")
    groups = defaultdict(list)
    for s in spans:
        groups[s.stage, "all"].append(s)
        if s.kind != "-":
            groups[s.stage, s.kind].append(s)
    write = csv.writer(output, delimiter="\t", lineterminator="\n").writerow
    write(
        [
            "stage",
            "kind",
            "calls",
            "items",
            "bytes",
            "sum_ms",
            "wall_ms",
            "p50_ms",
            "p95_ms",
        ]
    )
    for (stage, kind), rows in sorted(groups.items()):
        times = sorted(s.us for s in rows)
        write(
            [
                stage,
                kind,
                len(rows),
                sum(s.count for s in rows),
                sum(s.size for s in rows),
                sum(times) / 1000,
                union(rows) / 1000,
                statistics.median(times) / 1000,
                times[math.ceil(0.95 * len(times)) - 1] / 1000,
            ]
        )
    primary = groups["batch.primary", "all"]
    cpu = groups["batch.cpu", "all"]
    if primary or cpu:
        active = union(primary + cpu)
        both = union(primary) + union(cpu) - active
        for label, duration in [("any_worker", active), ("both_workers", both)]:
            write(["overlap", label, "-", "-", "-", "-", duration / 1000, "-", "-"])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trace", type=argparse.FileType("r"))
    parser.add_argument(
        "--mode", choices=["cold", "hybrid", "lexical", "all"], default="all"
    )
    args = parser.parse_args()
    report(select(list(read(args.trace)), args.mode), sys.stdout)
