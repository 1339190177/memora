"""Audit physical sharing, parity, and the graph-index-only control on Pero."""

import argparse
import json
import os
import sqlite3
import subprocess
import tempfile
from contextlib import closing
from pathlib import Path
from time import perf_counter

from bench import PERO
from schedule_report import write
from structure_check import fingerprint


def segments(db, root, paths):
    with closing(sqlite3.connect(db)) as conn:
        packed = conn.execute(
            "SELECT 1 FROM sqlite_master WHERE name='code_trigram'"
        ).fetchone()
        table = "code_trigram" if packed else "code_positions"
        extra = "JOIN code_trigram_ref r ON b.blob=r.blob" if packed else ""
        col = "r.segment" if packed else "b.blob"
        key = "t.id" if packed else "t.blob"
        return dict(
            conn.execute(
                f"""SELECT DISTINCT {key},length(t.postings) FROM code_file f
                JOIN code_blob_ref b ON b.file=f.id {extra}
                JOIN {table} t ON {key}={col} WHERE f.project=?
                AND f.path IN ({",".join("?" for _ in paths)})""",
                [str(root), *paths],
            )
        )


def stats(db, label, step, seconds):
    with closing(sqlite3.connect(db)) as conn:
        conn.execute("PRAGMA foreign_keys=ON")
        plan = conn.execute("EXPLAIN QUERY PLAN DELETE FROM code_file WHERE id=1")
        row = {
            "build": label,
            "step": step,
            "seconds": seconds,
            "call_scans": sum("SCAN code_call" in r[-1] for r in plan),
            "db_bytes": db.stat().st_size,
        }
        for table in (
            "code_symbol",
            "code_chunk",
            "code_terms",
            "code_names3",
            "code_passages",
        ):
            row[table] = conn.execute("SELECT count(*) FROM " + table).fetchone()[0]
        table = "code_trigram" if label == "after" else "code_positions"
        row["position_bytes"] = conn.execute(
            "SELECT sum(length(postings)) FROM " + table
        ).fetchone()[0]
        return row


def run(args, tmp):
    root, linked = tmp / "pero", tmp / "linked"
    env = dict(os.environ, GIT_LFS_SKIP_SMUDGE="1", GIT_NO_LAZY_FETCH="1")

    def git(*flags):
        subprocess.run(
            ["git", "-c", "core.hooksPath=/dev/null", *flags],
            cwd=tmp,
            env=env,
            check=True,
        )

    git("clone", "--local", "--no-hardlinks", "-n", "-q", args.source, root)
    git("-C", root, "checkout", "--detach", "-q", PERO)
    git("-C", root, "worktree", "add", "-q", "--detach", linked, PERO)
    results = []
    changes = []
    builds = ("before", "after", "graph_only")

    def refresh(label, project, step):
        binary = args.after if label == "after" else args.before
        db = tmp / (label + ".db")
        start = perf_counter()
        result = json.loads(
            subprocess.check_output(
                [binary, "--home", tmp, "--db", db, "--project", project, "code-index"]
            )
        )
        results.append(stats(db, label, step, round(perf_counter() - start, 4)))
        if step == "linked" and result["blob_hits"] != 3307:
            raise RuntimeError(result)
        return db

    for label in builds[:2]:
        refresh(label, root, "clean")
        refresh(label, linked, "linked")

    with (
        closing(sqlite3.connect(tmp / "before.db")) as c,
        closing(sqlite3.connect(tmp / "graph_only.db")) as control,
    ):
        c.backup(control)
        control.executescript("""
            CREATE INDEX code_forwarded_file ON code_call(forwarded) WHERE forwarded IS NOT NULL;
            CREATE INDEX code_declared_file ON code_call(declared) WHERE declared IS NOT NULL;
        """)
        rust = [
            r[0]
            for r in c.execute(
                """SELECT f.path FROM code_file f WHERE project=? AND path LIKE '%.rs'
            AND EXISTS(SELECT 1 FROM code_symbol s WHERE s.file=f.id) ORDER BY path""",
                (str(root),),
            )
        ]
    paths = [rust[i * len(rust) // 33] for i in range(33)]
    for i, path in enumerate(paths):
        with (linked / path).open("ab") as f:
            f.write(f"\npub fn memora_probe_{i}() {{}}\n".encode())
    for label in builds:
        db = tmp / (label + ".db")
        old = segments(db, linked, paths)
        refresh(label, linked, "edit33")
        new = segments(db, linked, paths)
        changes.append(
            {
                "build": label,
                "blocks": len(new),
                "retained": len(new.keys() & old.keys()),
                "bytes": sum(new.values()),
                "added_bytes": sum(new[i] for i in new.keys() - old.keys()),
            }
        )
    write(args.out / "storage.tsv", results)
    write(args.out / "writes.tsv", changes)
    db = tmp / "after.db"
    fresh = tmp / "fresh.db"
    subprocess.run(
        [args.after, "--home", tmp, "--db", fresh, "--project", linked, "code-index"],
        check=True,
        stdout=subprocess.DEVNULL,
    )
    expected, actual = fingerprint(fresh, linked), fingerprint(db, linked)
    write(
        args.out / "linked_parity.tsv",
        [
            {
                "table": k,
                "rows": n,
                "equal": actual[k] == (n, digest),
                "full_sha256": digest,
                "linked_sha256": actual[k][1],
            }
            for k, (n, digest) in expected.items()
        ],
    )
    assert expected == actual


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for flag in ("source", "before", "after", "out"):
        p.add_argument(
            "--" + flag, type=lambda x: Path(x).resolve(strict=True), required=True
        )
    with tempfile.TemporaryDirectory(prefix="memora-share-") as tmp:
        run(p.parse_args(), Path(tmp).resolve())
