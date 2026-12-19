"""Run after measurement. Re-open the isolated index and diagnose file misses."""

import argparse
import os
import sqlite3
from pathlib import Path

from run import ready, search, workbench
from score import read, write


def probe(args):
    folder = args.folder.resolve()
    db = folder / "index.sqlite"
    root = folder / "pero"
    base = [args.binary, "--home", folder, "--db", db, "--project", root]
    questions = read(args.data / "cases.tsv")
    measured = read(args.data / "integrated.tsv")
    rows = []
    with (
        workbench(base, args.server, "diagnostic") as (_, api),
        sqlite3.connect(db) as conn,
    ):
        ready(api, timeout=720)
        for q, r in zip(questions, measured, strict=True):
            if 0 < int(r["file_rank"]) <= 5:
                continue
            present = conn.execute(
                """SELECT count(*) FROM code_symbol s JOIN code_file f ON f.id=s.file
                        WHERE f.path=? AND s.name=? AND s.first_line=?""",
                (q["path"], q["symbol"], q["line"]),
            ).fetchone()[0]
            row = {"id": q["id"], "indexed": present}
            for key, limit, lexical, bilingual in (
                ("hybrid12", 12, False, True),
                ("hybrid50", 50, False, True),
                ("original50", 50, False, False),
                ("lexical50", 50, True, False),
            ):

                def request(op, max_hits=limit, **params):
                    if op == "code_search":
                        params["limit"] = max_hits
                    return api(op, **params)

                response, _ = search(
                    request, q["query"], lexical=lexical, bilingual=bilingual
                )
                if not lexical:
                    assert response["semantic"]
                hits = response["hits"]
                files = list(dict.fromkeys(h["path"] for h in hits))
                if limit == 12:
                    row["first"] = hits[0]["path"]
                    row["first_symbol"] = hits[0]["name"]
                row[key] = files.index(q["path"]) + 1 if q["path"] in files else 0
            rows.append(row)
    if rows:
        write(args.out, rows)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("folder", "binary", "server", "data", "out"):
        parser.add_argument("--" + key, type=Path, required=True)
    os.environ.update(MEMORA_INDEX_ROUTE="adaptive", MEMORA_INDEX_MATRIX="1")
    os.environ.pop("MEMORA_INDEX_CPU_THREADS", None)
    probe(parser.parse_args())
