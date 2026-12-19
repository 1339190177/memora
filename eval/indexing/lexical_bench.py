"""Measure lexical first-screen latency on 1, 2 and 4 worktrees.

This harness does not start a model. It records definition and passage SQL
plans, CLI lexical P50/P95, and ordered Top 12 identity. Use it when a paired
workbench run is unavailable, and keep the raw database off the report.
"""

from __future__ import annotations

import argparse
import json
import math
import sqlite3
import subprocess
import tempfile
from contextlib import closing
from pathlib import Path
from time import perf_counter

QUERIES = (
    ("rare", "AppChatScope"),
    ("ident", "readArtifactSnapshot"),
    (
        "nl",
        "Where is the rounding of a value to the nearest integer implemented",
    ),
)
SQL_QUERIES = {
    "rare": '"appchatscope"',
    "freq": '"fn" OR "let" OR "self"',
    "nl": '"read" OR "artifact" OR "snapshot" OR "sha"',
}


def percentile(values, pct):
    ordered = sorted(values)
    return ordered[max(0, math.ceil(pct * len(ordered)) - 1)]


def git(cwd, *args):
    subprocess.run(
        ["git", "-c", "core.hooksPath=/dev/null", *args],
        cwd=cwd,
        check=True,
        stdout=subprocess.DEVNULL,
    )


def prepare_repo(source: Path, dest: Path):
    dest.mkdir(parents=True)
    subprocess.run(
        ["git", "clone", "-q", "--local", "--no-hardlinks", str(source), str(dest)],
        check=False,
    )
    if not (dest / ".git").exists():
        subprocess.run(["cp", "-a", f"{source}/.", str(dest)], check=True)
        git(dest, "init", "-q")
        git(dest, "add", "-A")
        git(
            dest,
            "-c",
            "user.name=bench",
            "-c",
            "user.email=bench@example.org",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "snapshot",
        )


def index(binary: Path, home: Path, db: Path, project: Path):
    base = [
        str(binary),
        "--home",
        str(home),
        "--db",
        str(db),
        "--project",
        str(project),
    ]
    subprocess.run(base + ["discover"], check=True, stdout=subprocess.DEVNULL)
    started = perf_counter()
    report = json.loads(subprocess.check_output(base + ["code-index"]))
    return report, round(perf_counter() - started, 4)


def explain(db, sql, args):
    return [row[3] for row in db.execute("EXPLAIN QUERY PLAN " + sql, args)]


def sql_ms(db, sql, args, n=20):
    for _ in range(3):
        list(db.execute(sql, args))
    samples = []
    rows = 0
    for _ in range(n):
        started = perf_counter()
        rows = len(list(db.execute(sql, args)))
        samples.append((perf_counter() - started) * 1000)
    return {
        "rows": rows,
        "p50_ms": round(percentile(samples, 0.50), 3),
        "p95_ms": round(percentile(samples, 0.95), 3),
        "n": n,
    }


def cli_query(binary, home, db, project, query, n=10):
    base = [
        str(binary),
        "--home",
        str(home),
        "--db",
        str(db),
        "--project",
        str(project),
        "code",
        query,
        "--lexical",
        "--limit",
        "12",
    ]
    subprocess.check_output(base)
    samples = []
    result = None
    for _ in range(n):
        started = perf_counter()
        result = json.loads(subprocess.check_output(base))
        samples.append((perf_counter() - started) * 1000)
    hits = [
        {
            "path": hit["path"],
            "name": hit["name"],
            "start": hit["start"],
            "snippet_start": hit.get("snippet_start"),
        }
        for hit in result["hits"]
    ]
    return {
        "p50_ms": round(percentile(samples, 0.50), 2),
        "p95_ms": round(percentile(samples, 0.95), 2),
        "n": n,
        "hits": hits,
    }


def lookup_kind(db, project: str) -> str:
    # Mirror crates/code/src/postings.rs document_lookup(): a tree that still
    # owns every document uses rowid lookup; shared projections use the
    # project-scoped index; a legacy database stays on the mapped join.
    has_project = db.execute(
        "SELECT 1 FROM pragma_table_info('code_symbol') WHERE name='project'"
    ).fetchone()
    if has_project:
        foreign_symbols = db.execute(
            "SELECT 1 FROM code_symbol WHERE project=? AND fts IS NOT NULL LIMIT 1",
            (project,),
        ).fetchone()
        foreign_chunks = db.execute(
            "SELECT 1 FROM code_chunk WHERE project=? AND fts IS NOT NULL LIMIT 1",
            (project,),
        ).fetchone()
        if not foreign_symbols and not foreign_chunks:
            return "local"
        return "scoped"
    has_fts = db.execute(
        "SELECT 1 FROM pragma_table_info('code_symbol') WHERE name='fts'"
    ).fetchone()
    if not has_fts:
        return "local"
    foreign_symbols = db.execute(
        """SELECT 1 FROM code_symbol s JOIN code_file f ON f.id=s.file
           WHERE f.project=? AND s.fts IS NOT NULL LIMIT 1""",
        (project,),
    ).fetchone()
    foreign_chunks = db.execute(
        """SELECT 1 FROM code_chunk c JOIN code_symbol s ON s.id=c.symbol
           JOIN code_file f ON f.id=s.file
           WHERE f.project=? AND c.fts IS NOT NULL LIMIT 1""",
        (project,),
    ).fetchone()
    if not foreign_symbols and not foreign_chunks:
        return "local"
    return "mapped"


def definition_sql(kind: str) -> str:
    if kind == "local":
        return """SELECT s.id FROM code_terms CROSS JOIN code_symbol s
            ON s.id=+code_terms.rowid
            CROSS JOIN code_file f ON f.id=s.file
            WHERE f.project=? AND code_terms MATCH ?
            ORDER BY bm25(code_terms,8,3,1),s.id LIMIT 150"""
    if kind == "scoped":
        return """SELECT s.id FROM code_terms CROSS JOIN code_symbol s
            ON s.project=? AND coalesce(s.fts,s.id)=+code_terms.rowid
            WHERE code_terms MATCH ?
            ORDER BY bm25(code_terms,8,3,1),s.id LIMIT 150"""
    return """SELECT s.id FROM code_terms CROSS JOIN code_symbol s
        ON coalesce(s.fts,s.id)=+code_terms.rowid
        CROSS JOIN code_file f ON f.id=s.file
        WHERE f.project=? AND code_terms MATCH ?
        ORDER BY bm25(code_terms,8,3,1),s.id LIMIT 150"""


def passage_sql(kind: str) -> str:
    if kind == "local":
        return """SELECT s.id,c.id FROM code_passages CROSS JOIN code_chunk c
            ON c.id=+code_passages.rowid
            CROSS JOIN code_symbol s ON s.id=c.symbol
            CROSS JOIN code_file f ON f.id=s.file
            WHERE f.project=? AND code_passages MATCH ?
            ORDER BY bm25(code_passages,8,3,1),c.id LIMIT 600"""
    if kind == "scoped":
        return """SELECT s.id,c.id FROM code_passages CROSS JOIN code_chunk c
            ON c.project=? AND coalesce(c.fts,c.id)=+code_passages.rowid
            CROSS JOIN code_symbol s ON s.id=c.symbol
            WHERE code_passages MATCH ?
            ORDER BY bm25(code_passages,8,3,1),c.id LIMIT 600"""
    return """SELECT s.id,c.id FROM code_passages CROSS JOIN code_chunk c
        ON coalesce(c.fts,c.id)=+code_passages.rowid
        CROSS JOIN code_symbol s ON s.id=c.symbol
        CROSS JOIN code_file f ON f.id=s.file
        WHERE f.project=? AND code_passages MATCH ?
        ORDER BY bm25(code_passages,8,3,1),c.id LIMIT 600"""


def measure(binary: Path, source: Path, trees: int, rounds: int):
    with tempfile.TemporaryDirectory(prefix="memora-lexical-") as tmp:
        root = Path(tmp) / "main"
        home = Path(tmp) / "home"
        db_path = Path(tmp) / "index.sqlite"
        home.mkdir()
        prepare_repo(source, root)
        report, seconds = index(binary, home, db_path, root)
        projects = [root]
        for i in range(1, trees):
            linked = Path(tmp) / f"tree{i}"
            git(root, "worktree", "add", "-q", "--detach", str(linked), "HEAD")
            index(binary, home, db_path, linked)
            projects.append(linked)
        out = {
            "trees": trees,
            "index_seconds": seconds,
            "symbols": report["symbols"],
            "chunks": report["chunks"],
            "projects": [],
        }
        with closing(sqlite3.connect(db_path)) as db:
            for project in projects:
                kind = lookup_kind(db, str(project))
                def_sql = definition_sql(kind)
                pas_sql = passage_sql(kind)
                item = {
                    "project": project.name,
                    "lookup": kind,
                    "sql": {},
                    "cli": {},
                }
                for name, query in SQL_QUERIES.items():
                    item["sql"][name] = {
                        "lookup": kind,
                        "definitions": sql_ms(db, def_sql, (str(project), query)),
                        "passages": sql_ms(db, pas_sql, (str(project), query)),
                        "definition_plan": explain(
                            db, def_sql, (str(project), query)
                        ),
                        "passage_plan": explain(db, pas_sql, (str(project), query)),
                        "matched_definitions": db.execute(
                            "SELECT count(*) FROM code_terms WHERE code_terms MATCH ?",
                            (query,),
                        ).fetchone()[0],
                        "matched_passages": db.execute(
                            "SELECT count(*) FROM code_passages WHERE code_passages MATCH ?",
                            (query,),
                        ).fetchone()[0],
                    }
                for kind, query in QUERIES:
                    item["cli"][kind] = cli_query(
                        binary, home, db_path, project, query, n=rounds
                    )
                out["projects"].append(item)
        return out


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=lambda x: Path(x).resolve(strict=True), required=True)
    parser.add_argument("--source", type=lambda x: Path(x).resolve(strict=True), required=True)
    parser.add_argument("--trees", type=int, choices=(1, 2, 4), default=1)
    parser.add_argument("--rounds", type=int, default=10)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    result = measure(args.binary, args.source, args.trees, args.rounds)
    text = json.dumps(result, indent=2)
    if args.out:
        args.out.write_text(text + "\n")
    print(text)


if __name__ == "__main__":
    main()
