"""Check incremental parity and partial-string retrieval in temporary Pero clones."""

import argparse
import hashlib
import json
import os
import re
import sqlite3
import subprocess
import tempfile
from contextlib import closing
from pathlib import Path
from time import perf_counter

from automatic import query
from bench import PERO
from schedule import groups, ranks
from schedule_report import write

# A refresh can assign different rowids. Compare complete multisets using
# path and source coordinates instead, including both ends of graph edges.
FILES = " FROM code_file f "
SYMBOLS = FILES + " JOIN code_symbol s ON s.file=f.id "
CHUNKS = SYMBOLS + " JOIN code_chunk c ON c.symbol=s.id "
KEY = "f.path,s.qualified,s.first_line,s.last_line,"
CHECKS = {
    "files": "f.path,f.digest" + FILES,
    "symbols": KEY + "s.name,s.kind,s.snippet,s.calls" + SYMBOLS,
    "chunks": KEY + "c.first_line,c.last_line,c.body,c.prefix" + CHUNKS,
    "calls": KEY
    + "e.name,e.receiver,e.line,d.path,t.qualified,t.first_line,t.last_line"
    + SYMBOLS
    + """ JOIN code_call e ON e.caller=s.id
      LEFT JOIN code_symbol t ON t.id=e.target LEFT JOIN code_file d ON d.id=t.file """,
    "imports": "f.path,e.local,e.module,e.original,e.line,d.path"
    + FILES
    + """ JOIN code_import e ON e.file=f.id
      LEFT JOIN code_file d ON d.id=e.target """,
    "modules": "f.path,f.summary FROM code_module f ",
    "terms": KEY
    + "x.symbol,x.path,x.body"
    + SYMBOLS
    + " JOIN code_terms x ON x.rowid=s.id ",
    "purpose": KEY
    + "x.name,x.actions,x.topics"
    + SYMBOLS
    + " JOIN code_purpose x ON x.rowid=s.id ",
    "passages": KEY
    + "c.first_line,c.last_line,x.symbol,x.path,x.body"
    + CHUNKS
    + " JOIN code_passages x ON x.rowid=c.id ",
}


def fingerprint(db, root):
    result = {}
    with closing(sqlite3.connect(db)) as c:
        if c.execute("PRAGMA foreign_key_check").fetchone():
            raise ValueError("broken foreign key")
        shared = c.execute(
            "SELECT 1 FROM pragma_table_info('code_symbol') WHERE name='fts'"
        ).fetchone()
        for name, sql in CHECKS.items():
            if shared and name in ("terms", "passages"):
                alias = "s" if name == "terms" else "c"
                sql = sql.replace(
                    f"x.rowid={alias}.id", f"x.rowid=coalesce({alias}.fts,{alias}.id)"
                )
            rows = c.execute("SELECT " + sql + " WHERE f.project=?", (str(root),))
            hashes = sorted(
                hashlib.sha256(json.dumps(row, ensure_ascii=False).encode()).digest()
                for row in rows
            )
            result[name] = (len(hashes), hashlib.sha256(b"".join(hashes)).hexdigest())
    return result


def samples(db, root):
    with closing(sqlite3.connect(db)) as c:
        seen = set()
        for block in groups():
            for suite, i, q in block:
                name = q["symbol"]
                if re.fullmatch("[a-zA-Z_][a-zA-Z_0-9]{9,}", name) and name not in seen:
                    seen.add(name)
                    yield "name", suite, i, q, name[1:-1]
                body = c.execute(
                    "SELECT c.body"
                    + CHUNKS
                    + """ WHERE f.project=? AND f.path=? AND s.first_line=?
                    ORDER BY s.id,c.id""",
                    (str(root), q["path"], int(q["line"])),
                )
                # Take the first interior 12-byte slice of another long token.
                token = next(
                    (
                        w
                        for (line,) in body
                        for w in re.findall("[a-zA-Z_][a-zA-Z_0-9]{13,}", line)
                        if w not in name and name not in w and w[1:13] not in seen
                    ),
                    None,
                )
                if token:
                    seen.add(token[1:13])
                    yield "body", suite, i, q, '"' + token[1:13] + '"'


def main(args, tmp):
    root = tmp / "pero"
    subprocess.run(
        ["git", "clone", "--local", "--no-hardlinks", "-n", "-q", args.source, root],
        check=True,
    )
    subprocess.run(
        ["git", "-c", "core.hooksPath=/dev/null", "checkout", "--detach", "-q", PERO],
        cwd=root,
        env=dict(os.environ, GIT_LFS_SKIP_SMUDGE="1", GIT_NO_LAZY_FETCH="1"),
        check=True,
    )
    inputs = {"before": args.before, "after": args.after}
    builds = []

    def cli(label, db):
        return [inputs[label], "--home", tmp, "--db", tmp / db, "--project", root]

    def refresh(label, db, stage):
        start = perf_counter()
        r = json.loads(subprocess.check_output([*cli(label, db), "code-index"]))
        builds.append(
            {
                "build": label,
                "stage": stage,
                "seconds": round(perf_counter() - start, 4),
                "db_bytes": (tmp / db).stat().st_size,
                **{
                    k: r.get(k, "")
                    for k in (
                        "updated",
                        "reused",
                        "parsed",
                        "blob_hits",
                        "symbols",
                        "chunks",
                        "linked_calls",
                        "linked_imports",
                    )
                },
            }
        )

    for label in inputs:
        refresh(label, label, "clean")
    timings = []
    for j, (kind, suite, i, q, text) in enumerate(samples(tmp / "after", root)):
        for label in list(inputs) if j % 2 == 0 else reversed(inputs):
            hits, seconds = query(cli(label, label), text, lexical=True)
            f, s = ranks(hits, q)
            timings.append(
                {
                    "build": label,
                    "kind": kind,
                    "suite": suite,
                    "id": i,
                    "ms": round(1000 * seconds, 2),
                    "file": f,
                    "symbol": s,
                }
            )
    write(args.out / "substrings.tsv", timings)
    with closing(sqlite3.connect(tmp / "after")) as c:
        paths = [
            r[0]
            for r in c.execute(
                """SELECT f.path FROM code_file f WHERE project=? AND path LIKE '%.rs'
          AND EXISTS(SELECT 1 FROM code_symbol s WHERE s.file=f.id) ORDER BY path""",
                (str(root),),
            )
        ]
    for i in range(33):
        with (root / paths[i * len(paths) // 33]).open("ab") as f:
            f.write(f"\npub fn memora_probe_{i}() {{}}\n".encode())
    for label in reversed(inputs):
        refresh(label, label, "edit33")
    refresh("after", "fresh", "full33")
    write(args.out / "structure.tsv", builds)
    refs = fingerprint(tmp / "fresh", root)
    result = []
    for label in inputs:
        current = fingerprint(tmp / label, root)
        for name, (count, digest) in refs.items():
            result.append(
                {
                    "build": label,
                    "table": name,
                    "rows": count,
                    "equal": current[name] == (count, digest),
                    "full_sha256": digest,
                    "incremental_sha256": current[name][1],
                }
            )
    write(args.out / "parity.tsv", result)
    if not all(row["equal"] for row in result):
        raise RuntimeError("Check parity.tsv for mismatches")


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for flag in ("source", "before", "after", "out"):
        p.add_argument("--" + flag, type=Path, required=True)
    args = p.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="memora-structure-") as folder:
        main(args, Path(folder).resolve())
