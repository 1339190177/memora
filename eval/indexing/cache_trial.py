"""Replay a completed full Pero run into another isolated public checkout."""

import hashlib
import json
import sqlite3
import subprocess
import tempfile
from contextlib import closing
from pathlib import Path
from time import perf_counter

from bench import FILE, MODEL, elapsed, event, prepare, search


def keyed(conn, table, prefix, *, export=False):
    extra = ",c.model,c.vector" if export else ""
    seed = hashlib.sha256(prefix + table.encode() + b"\0")
    if table == "code_chunk":
        sql = f"""SELECT c.id,f.path,s.qualified,c.prefix,c.body{extra}
                  FROM code_chunk c JOIN code_symbol s ON s.id=c.symbol
                  JOIN code_file f ON f.id=s.file ORDER BY c.id"""
        fields = 4
    else:
        sql = f"SELECT c.id,c.path,c.summary{extra} FROM code_module c ORDER BY c.id"
        fields = 2
    for row in conn.execute(sql):
        text = ("{} {}\n{}\n{}" if fields == 4 else "{}\nResponsibilities: {}").format(
            *row[1 : 1 + fields]
        )
        key = seed.copy()
        key.update(text.encode())
        if export:
            model, vector = row[-2:]
            if model != MODEL or len(vector) != 4096:
                raise ValueError("Expected a complete reference index")
            yield key.digest(), vector
        else:
            yield row[0], key.digest()


TABLES = ("code_chunk", "code_module")


def replay(args, source_db):
    """A synthetic trust boundary. The input and output live in temporary folders."""
    with tempfile.TemporaryDirectory(prefix="memora-reuse-") as tmp:
        folder = Path(tmp).resolve()
        root, _, _ = prepare(args, folder)
        cache = folder / "cache.sqlite"
        start = perf_counter()
        with args.model.open("rb") as f:
            identity = hashlib.file_digest(f, "sha256").digest()
        suffix = b"\0" + identity + b"\0v3\0last\0" + b"1024\0normalized\0"
        prefix = b"public-pero-a" + suffix
        with (
            closing(sqlite3.connect(source_db.as_uri() + "?mode=ro", uri=True)) as ref,
            closing(sqlite3.connect(cache)) as out,
            out,
        ):
            if ref.execute("SELECT count(*) FROM memory").fetchone()[0]:
                raise ValueError("Only a public benchmark database may be used")
            out.execute(
                "CREATE TABLE vectors(key BLOB UNIQUE NOT NULL, vector BLOB NOT NULL)"
            )
            for table in TABLES:
                out.executemany(
                    "INSERT OR IGNORE INTO vectors VALUES (?,?)",
                    keyed(ref, table, prefix, export=True),
                )
            out.commit()
            (count,) = out.execute("SELECT count(*) FROM vectors").fetchone()
        event("cache_seed", seconds=elapsed(start), unique=count)
        target = root / FILE
        original = target.read_bytes()
        if original.count(b"value.len() <= 128") != 1:
            raise RuntimeError("Unexpected edit fixture")
        for run, expected in enumerate((62003, 62003, 62003, 62002, 0), 1):
            if run == 4:
                target.write_bytes(
                    original.replace(b"value.len() <= 128", b"value.len() <= 129")
                )
            if run == 5:
                target.write_bytes(original)
                prefix = b"public-pero-b" + suffix
            with tempfile.TemporaryDirectory(dir=folder) as empty:
                db = Path(empty) / "clone.sqlite"
                cmd = [args.binary, "--db", db, "--home", empty, "--project", root]
                start = perf_counter()
                report = json.loads(
                    subprocess.check_output(cmd + ["code-index"], timeout=90)
                )
                scanned = perf_counter()
                if report["updated"] != 3307 or report["chunks"] != 58663:
                    raise ValueError("Unexpected source coverage")
                with closing(sqlite3.connect(db)) as conn:
                    conn.execute("PRAGMA journal_mode=WAL")
                    conn.execute(
                        "ATTACH DATABASE ? AS saved", (cache.as_uri() + "?mode=ro",)
                    )
                    hits = 0
                    with conn:
                        for table in TABLES:
                            conn.execute(
                                "CREATE TEMP TABLE lookup(id INTEGER PRIMARY KEY, key BLOB NOT NULL)"
                            )
                            conn.executemany(
                                "INSERT INTO lookup VALUES (?,?)",
                                keyed(conn, table, prefix),
                            )
                            hits += conn.execute(
                                f"""UPDATE {table} SET vector=v.vector,model=?
                                  FROM temp.lookup b JOIN saved.vectors v ON v.key=b.key
                                  WHERE {table}.id=b.id AND {table}.vector IS NULL""",
                                (MODEL,),
                            ).rowcount
                            conn.execute("DROP TABLE temp.lookup")
                    end = perf_counter()
                    if hits != expected or conn.execute(
                        "PRAGMA quick_check"
                    ).fetchall() != [("ok",)]:
                        raise ValueError(
                            f"Bad clone index, expected {expected} hits, got {hits}"
                        )
                    if conn.execute("PRAGMA foreign_key_check").fetchall():
                        raise ValueError("Dangling reference")
                    if run == 4:
                        failed = conn.execute(
                            "SELECT body FROM code_chunk WHERE vector IS NULL"
                        ).fetchall()
                        if len(failed) != 1 or "value.len() <= 129" not in failed[0][0]:
                            raise ValueError("Changed input incorrectly reused")
                search(cmd, lexical=True)
                event(
                    "replay",
                    trial=run,
                    hits=hits,
                    scan_s=round(scanned - start, 4),
                    reuse_s=round(end - scanned, 4),
                    total_s=round(end - start, 4),
                )
