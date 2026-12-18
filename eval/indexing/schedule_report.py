"""Join the HTTP timings with the workbench's monotonic, content-free spans."""

import argparse
import csv
import json
import math
import statistics
from pathlib import Path

from profile_trace import read
from schedule import STAGES, N


def quantiles(series):
    return [
        round(statistics.median(series), 2),
        round(sorted(series)[math.ceil(0.95 * len(series)) - 1], 2),
    ]


def write(path, rows):
    with path.open("w", newline="") as stream:
        output = csv.DictWriter(
            stream, fieldnames=rows[0], delimiter="\t", lineterminator="\n"
        )
        output.writeheader()
        output.writerows(rows)


def load(path):
    with path.open() as f:
        records = list(map(json.loads, f))
    with path.with_suffix(".trace").open() as f:
        spans = list(read(f))
    meta = next(e for e in records if e["event"] == "policy")
    ready = next(e for e in records if e["event"] == "ready")
    start = next(e for e in records if e["event"] == "stage")
    name = meta["policy"]
    run = {"policy": name, "rotation": meta["rotation"]}
    queries = [e for e in records if e["event"] == "query"]
    if len(queries) != (0 if name == "idle" else 125):
        raise ValueError(path)

    def stage(s):
        return [x for x in spans if x.stage == s]

    batches = stage("batch.primary")
    if len(stage("matrix.dot")) != len(queries):
        raise ValueError("Missing resident matrix")
    rows = []
    encoded = stage("query.encode") or [
        s._replace(kind="fixed") for s in stage("dense.encode")
    ]
    waits = stage("dense.wait") or stage("dense.encode")
    for e, encode, scan, cover, wait in zip(
        queries,
        encoded,
        stage("dense.scan"),
        stage("dense.coverage"),
        waits,
        strict=True,
    ):
        # Wall time that the chosen lane also had background HTTP in flight.
        # The server's internal queue is not visible from this client.
        overlap = sum(
            max(0, min(b.end, encode.end) - max(b.start, encode.start))
            for b in (batches if encode.kind != "cpu" else stage("batch.cpu"))
        )
        data = {k: v for k, v in e.items() if k != "event"}
        rows.append(
            dict(
                **run,
                **data,
                coverage=round(100 * cover.count / N, 3),
                device=encode.kind,
                encode_ms=encode.us / 1000,
                wait_ms=wait.us / 1000,
                overlap_ms=overlap / 1000,
                scan_ms=scan.us / 1000,
            )
        )
    times = dict(
        **run,
        first_batch_s=start["seconds"],
        ready_s=ready["seconds"],
        primary=ready["primary"],
        cpu=ready["cpu"],
        body_refs=ready["bodies"],
        unique=ready["unique"],
        vectors_s=ready["vps"],
        base_vectors_s=round(43662 / ready["seconds"], 2),
    )
    return times, rows


def score(rows):
    def data(key):
        return [r[key] for r in rows]

    results = {
        "n": len(rows),
        "file1": data("file").count(1),
        "file5": sum(bool(x) for x in data("file")),
        "symbol12": sum(bool(x) for x in data("symbol")),
        "cpu": data("device").count("cpu"),
        "fallback": data("device").count("fallback"),
    }
    for key in ("ms", "coverage", "encode_ms", "wait_ms", "overlap_ms", "scan_ms"):
        results["p50_" + key], results["p95_" + key] = quantiles(data(key))
    return results


def report(paths, out):
    times = []
    rows = []
    for path in paths:
        t, q = load(path)
        times.append(t)
        rows.extend(q)
    out.mkdir(parents=True, exist_ok=True)
    write(out / "runs.tsv", times)
    write(out / "queries.tsv", rows)
    summaries = []
    for stage in [*STAGES, "building", 100]:
        for suite in ("previous", "holdout", "all"):
            keys = []
            for policy in ("fixed", "adaptive"):
                sample = [
                    r
                    for r in rows
                    if r["policy"] == policy
                    and (
                        r["stage"] == stage
                        or (stage == "building" and r["stage"] < 100)
                    )
                    and (
                        suite == "all"
                        or (r["suite"] == "indexing") == (suite == "holdout")
                    )
                ]
                ids = {(r["stage"], r["suite"], r["id"]) for r in sample}
                if len(ids) != len(sample):
                    raise ValueError("Repeated trial")
                keys.append(ids)
                summaries.append(
                    dict(stage=stage, suite=suite, policy=policy, **score(sample))
                )
            if keys[0] != keys[1]:
                raise ValueError("Mismatched question sets")
    write(out / "scores.tsv", summaries)
    for s in summaries:
        if s["suite"] == "all":
            print(*list(s.values())[:12], sep="\t")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("runs", nargs="+", type=Path)
    args = parser.parse_args()
    report(args.runs, args.out)
