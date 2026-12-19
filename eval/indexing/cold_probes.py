"""Repeat the production cold probes with empty databases, in ABBA blocks."""

import argparse
import json
import os
import tempfile
from pathlib import Path
from time import sleep

from automatic import measure
from bench import prepare, workbench
from schedule_report import write


def run(args):
    os.environ.update(MEMORA_INDEX_ROUTE="adaptive", MEMORA_INDEX_MATRIX="1")
    os.environ.pop("MEMORA_INDEX_CPU_THREADS", None)
    # One complete cold run from bench.py and four short runs per binary.
    samples = []
    for label, path in zip(("before", "after"), args.cold, strict=True):
        for e in map(json.loads, path.read_text().splitlines()):
            if e["event"] == "probe":
                samples.append(
                    {
                        "build": label,
                        "run": 0,
                        "kind": e["kind"],
                        "seconds": e["seconds"],
                    }
                )
    for i, label in enumerate(["before", "after", "after", "before"] * 2):
        args.binary = getattr(args, label)
        with tempfile.TemporaryDirectory(prefix="memora-cold-") as tmp:
            _, _, base = prepare(args, Path(tmp).resolve())
            with workbench(base, args.server, "cold") as (start, api):
                measured = measure(base, start, api, True, probes_only=True)
            for kind, seconds in measured.items():
                samples.append(
                    {
                        "build": label,
                        "run": i // 2 + 1,
                        "kind": kind,
                        "seconds": seconds,
                    }
                )
        sleep(1)
    assert len(samples) == 30
    write(args.out / "cold.tsv", samples)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for flag in ("source", "before", "after", "server", "model", "out"):
        p.add_argument(
            "--" + flag, type=lambda x: Path(x).resolve(strict=True), required=True
        )
    p.add_argument("--cold", nargs=2, type=Path, required=True)
    run(p.parse_args())
