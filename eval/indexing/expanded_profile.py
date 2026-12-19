"""Profile the first 100 semantic requests and the 20 save probes."""

import argparse
from collections import defaultdict
from pathlib import Path

from schedule_report import quantiles, write


def summarize(path):
    samples = defaultdict(list)
    search = {}
    reads = 0
    queries = 0
    for line in path.read_text().splitlines():
        if not line.startswith("memora-index\t"):
            continue
        _, _, _, micros, name, _, items, _ = line.split("\t")
        if name == "file.read_hash":
            reads += 1
        if name == "refresh.files":
            samples["read_hash"].append(reads)
            reads = 0
        if name.startswith("refresh."):
            samples[name].append(int(micros) / 1000)
        if queries == 100:
            continue
        if name == "search.exact":
            search = {}
        if name in (
            "matrix.dot",
            "search.identifiers",
            "search.routing",
            "search.aliases",
        ):
            search[name] = int(micros) / 1000
        if name in ("matrix.matches", "matrix.shortlist", "dense.scan"):
            search[name + ".rows"] = int(items)
        if name == "search.request" and "matrix.dot" in search:
            for k, v in search.items():
                samples[k].append(v)
            queries += 1
    assert queries == 100
    for key, values in samples.items():
        if key.startswith("refresh.") or key == "read_hash":
            assert len(values) == 21
            values = values[1:]
        p50, p95 = quantiles(values)
        yield {
            "build": path.stem,
            "stage": key,
            "unit": "count" if key == "read_hash" or key.endswith(".rows") else "ms",
            "n": len(values),
            "p50": p50,
            "p95": p95,
        }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--raw", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    write(
        args.out,
        [
            row
            for label in ("base", "candidates", "ranking", "final")
            for row in summarize(args.raw / (label + ".trace"))
        ],
    )
