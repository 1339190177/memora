"""Check a later local build against the frozen source-only index, without models."""
from pathlib import Path
import sqlite3
import sys
import tempfile

from index import compare, run


def verify(path, frozen, current):
    compare.snapshot(path, source_only=True)
    for name, binary in [("locked", frozen), ("current", current)]:
        print(name, run(path, binary, name, "code-index"))
    with sqlite3.connect(path / "current.db") as db:
        db.execute("ATTACH ? AS locked", (str(path / "locked.db"),))
        for table in ("code_file", "code_import", "code_symbol", "code_call",
                      "code_endpoint", "code_request", "code_arm", "code_chunk",
                      "code_terms", "code_passages"):
            cols = "rowid,*" if table in ("code_terms", "code_passages") else "*"
            sql = f"SELECT {cols} FROM {{}}.{table} ORDER BY rowid"
            rows = db.execute(sql.format("main")).fetchall()
            assert rows == db.execute(sql.format("locked")).fetchall(), table
            print(table, len(rows), "identical")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(tmp).resolve(), *sys.argv[1:])
