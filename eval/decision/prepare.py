"""Build the frozen Pero summary index in a new, isolated folder."""

import argparse
import sqlite3
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "indexing"))
from automatic import ready
from bench import prepare, workbench


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("binary", "source", "server", "model"):
        p.add_argument(
            "--" + name, required=True, type=lambda a: Path(a).resolve(strict=True)
        )
    p.add_argument("folder", type=Path)
    args = p.parse_args()
    folder = args.folder.resolve()
    folder.mkdir()
    _, db, base = prepare(args, folder)
    with workbench(base, args.server, "decision") as (_, api):
        print(ready(api, timeout=3600))
    with sqlite3.connect(db) as c:
        c.execute(
            """INSERT OR REPLACE INTO local_models VALUES(1,'{"chat":18884,"embedding":19885,"model":""}')"""
        )


if __name__ == "__main__":
    main()
