"""Select held-out definitions from an unmodified 2837ae6 index."""
import csv
import hashlib
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
import compare


def sample(db):
    seen = {(r["path"], r["symbol"]) for r in compare.CASES}
    for rel in ["blind/cases.tsv", "rerank/cases.tsv", "rerank/specific.tsv", "graph/cases.tsv", "p1/cases.tsv"]:
        with (HERE.parent / rel).open() as src:
            seen.update((r["path"], r["symbol"]) for r in csv.DictReader(src, delimiter="\t"))
    with (HERE.parent / "p1/paths.tsv").open() as src:
        coords = {"src/web.rs:548"}
        for r in csv.DictReader(src, delimiter="\t"):
            coords.update((r["entry"], r["target"]))
    for coord in coords:
        path, start = coord.split(":")
        names = db.execute("""SELECT s.name FROM code_symbol s JOIN code_file f ON s.file=f.id
                              WHERE f.path=? AND s.first_line=?""", (path, start)).fetchall()
        assert len(names) == 1, coord
        seen.add((path, names[0][0]))
    rows = db.execute("""SELECT f.path,s.qualified,s.first_line,s.last_line FROM code_symbol s
        JOIN code_file f ON s.file=f.id WHERE s.kind='function'
        AND s.last_line-s.first_line BETWEEN 7 AND 99""")
    groups = {}
    for path, name, start, end in rows:
        symbol = name.split("::")[-1]
        if (path, symbol) in seen:
            continue
        key = hashlib.sha256(f"memora-graph-first/{path}:{name}:{start}".encode()).hexdigest()
        groups.setdefault(path, []).append((key, path, symbol, start, end))
    picks = sorted(min(group) for group in groups.values())[:32]
    if len(picks) < 32:
        picks.extend(sorted(p for g in groups.values() for p in g if p not in picks)[:32-len(picks)])
    assert len(picks) == 32
    return picks


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        tmp = Path(folder).resolve()
        repo = compare.snapshot(tmp, source_only=True)
        db = tmp / "sample.db"
        subprocess.run([sys.argv[1], "--project", repo, "--db", db, "--home", tmp / "home",
                        "code-index"], check=True, stdout=subprocess.DEVNULL)
        with sqlite3.connect(db) as conn:
            for i, (_, path, symbol, start, end) in enumerate(sample(conn), 1):
                print(i, path, symbol, start)
                print("\n".join((repo/path).read_text().splitlines()[start-1:end]))
