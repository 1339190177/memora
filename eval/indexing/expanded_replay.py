"""Replay natural queries and a Go description sample on the same Pero snapshot."""

import argparse
import hashlib
import os
import re
import shutil
import subprocess
import tempfile
from pathlib import Path
from time import sleep

from automatic import ready
from bench import PERO, workbench
from p0 import search
from schedule import groups, ranks
from schedule_report import write


def cases(root):
    paths = subprocess.check_output(["git", "ls-files", "-z", "*.go"], cwd=root)
    examples = []
    for path in paths.decode().split("\0"):
        if not path or path.endswith("_test.go"):
            continue
        source = (root / path).read_text()
        for m in re.finditer(
            r"^// ([A-Z]\w{4,}) (.{30,100})\n(?://[^\n]*\n)*func \1\(",
            source,
            re.MULTILINE,
        ):
            symbol, text = m.groups()
            if symbol in text:
                continue
            examples.append(
                {
                    "query": text,
                    "symbol": symbol,
                    "path": path,
                    "line": 1 + source.count("\n", 0, m.end()),
                }
            )
    examples.sort(
        key=lambda q: hashlib.sha256((q["path"] + q["symbol"]).encode()).digest()
    )
    assert len(examples) >= 40
    return examples[:40]


def compare(args, tmp):
    root = args.snapshot / "pero"
    assert (
        subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root).decode().strip()
        == PERO
    )
    items = [(s, i, q) for g in groups() for s, i, q in g]
    items.extend(("go_description", i, q) for i, q in enumerate(cases(root), 1))
    rows = []
    for label, binary in (("base", args.before), ("final", args.binary)):
        db = tmp / label
        assert not (args.snapshot / "index.sqlite-wal").exists(), (
            "Close the snapshot first"
        )
        shutil.copyfile(args.snapshot / "index.sqlite", db)
        cmd = [binary, "--home", args.snapshot, "--db", db, "--project", root]
        with workbench(cmd, args.server, label) as (_, api):
            state = ready(api, timeout=90)
            assert state["symbol_vectors"] and state["symbols"] == 50491
            for suite, i, q in items:
                result, metrics = search(
                    api, q["query"], bilingual=suite != "go_description"
                )
                assert metrics["semantic"]
                file, symbol = ranks(result, q)
                rows.append(
                    {
                        "build": label,
                        "suite": suite,
                        "id": i,
                        "file": file,
                        "symbol": symbol,
                        "ms": metrics["ms"],
                        "expanded": metrics["expanded"],
                    }
                )
            # Let the worker collect the last on-demand body requests before
            # tearing down its loopback embedding servers.
            sleep(0.5)
            ready(api, timeout=60)
    write(args.out, rows)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("before", "binary", "server", "snapshot", "out"):
        parser.add_argument("--" + key, type=lambda s: Path(s).resolve(), required=True)
    os.environ.update(MEMORA_INDEX_ROUTE="adaptive", MEMORA_INDEX_MATRIX="1")
    with tempfile.TemporaryDirectory(prefix="memora-go-") as folder:
        compare(parser.parse_args(), Path(folder))
