"""Independent first/repeat passes on a shared, immutable cold snapshot."""

import argparse
import json
import sqlite3
import tempfile
from contextlib import closing
from functools import partial
from pathlib import Path
from time import sleep

from automatic import coverage, drained, full_control, query, rank, ready
from bench import HTTP, MODEL, elapsed, event, prepare, workbench
from resident import compare


def wait_model():
    for _ in range(160):
        try:
            with HTTP.open("http://127.0.0.1:18885/v1/models", timeout=2) as response:
                if json.load(response)["data"][0]["id"] == MODEL:
                    return
        except OSError:
            pass
        sleep(0.1)
    raise RuntimeError("Model did not become ready")


def snapshot(db, target):
    if target.exists():
        raise RuntimeError("Use a new scratch database")
    with closing(sqlite3.connect(db)) as src, closing(sqlite3.connect(target)) as dst:
        src.backup(dst)


def passes(base, server):
    original, root = base[4], base[-1]
    for suite in ("previous", "holdout"):
        for strategy in ("default", "refine"):
            name = f"{suite}_{strategy}"
            db = original.with_name(name + ".sqlite")
            snapshot(original, db)
            args = [*base[:4], db, *base[5:]]
            with workbench(args, server, name) as (_, api):
                ready(api)
                wait_model()
                start = coverage(db, root)
                if start[2] or api()["primary_vectors"] or api()["cpu_vectors"]:
                    raise RuntimeError("Unexpected warm start")
                for pass_name in ("first", "repeat"):
                    tag = f"{name}_{pass_name}"
                    rank(
                        args,
                        tag,
                        holdout=suite == "holdout",
                        run_query=partial(query, refine=strategy == "refine"),
                    )
                    drained(api, db, root)
                    end = coverage(db, root)
                    event(
                        "demand",
                        tag=tag,
                        before=start[2],
                        after=end[2],
                        added=end[3] - start[3],
                    )
                    start = end
            db.unlink()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for arg in ("source", "binary", "model", "server"):
        parser.add_argument(
            "--" + arg, required=True, type=lambda x: Path(x).resolve(strict=True)
        )
    parser.add_argument("--resident", action="store_true")
    parser.add_argument("--full", action="store_true")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="pero-snapshot-") as tmp:
        folder = Path(tmp).resolve()
        root, db, base = prepare(args, folder)
        with workbench(base, args.server, "summary") as (start, api):
            ready(api, timeout=3600)
            seconds = elapsed(start)
            counts = coverage(db, root)
            if counts[2]:
                raise RuntimeError("Unrequested body vectors")
            event("frozen", seconds=seconds, unique=counts[3])
        passes(base, args.server)
        if args.resident:
            compare(base, args.server, db, root)
        if args.full:
            full = folder / "full"
            full.mkdir()
            full_control(args, full, repeat=True)


if __name__ == "__main__":
    main()
