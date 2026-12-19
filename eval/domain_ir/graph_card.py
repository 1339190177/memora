#!/usr/bin/env python3
"""Build a bounded Evidence Card from Memora's Code Graph SQLite tables."""

import argparse
import json
import sqlite3
from pathlib import Path


def selected(path, prefixes):
    return any(path == prefix or path.startswith(prefix.rstrip("/") + "/") for prefix in prefixes)


def build_card(db_path, project, prefixes, symbol_limit):
    db = sqlite3.connect(db_path)
    db.row_factory = sqlite3.Row
    files = [
        row
        for row in db.execute(
            "SELECT id,path,digest FROM code_file WHERE project=? ORDER BY path", (project,)
        )
        if selected(row["path"], prefixes)
    ]
    file_ids = {row["id"] for row in files}
    symbols = list(
        db.execute(
            """
            SELECT s.id,s.file,s.qualified,s.kind,s.first_line,s.last_line,s.snippet,f.path
            FROM code_symbol s JOIN code_file f ON f.id=s.file
            WHERE f.project=? ORDER BY f.path,s.first_line,s.qualified
            """,
            (project,),
        )
    )
    symbols = [row for row in symbols if row["file"] in file_ids][:symbol_limit]
    symbol_ids = {row["id"] for row in symbols}
    calls = list(
        db.execute(
            """
            SELECT c.caller,c.target,c.name,c.receiver,c.line,c.resolution,c.confidence,
                   sf.path caller_path, ss.qualified caller_name, ts.qualified target_name
            FROM code_call c
            JOIN code_symbol ss ON ss.id=c.caller
            JOIN code_file sf ON sf.id=ss.file
            LEFT JOIN code_symbol ts ON ts.id=c.target
            WHERE sf.project=? ORDER BY sf.path,c.line
            """,
            (project,),
        )
    )
    calls = [row for row in calls if row["caller"] in symbol_ids or row["target"] in symbol_ids]
    imports = list(
        db.execute(
            """
            SELECT i.file,i.local,i.module,i.original,i.line,f.path,i.target
            FROM code_import i JOIN code_file f ON f.id=i.file
            WHERE f.project=? ORDER BY f.path,i.line
            """,
            (project,),
        )
    )
    imports = [row for row in imports if row["file"] in file_ids]
    modules = list(
        db.execute(
            "SELECT path,summary FROM code_module WHERE project=? ORDER BY path", (project,)
        )
    )
    modules = [row for row in modules if selected(row["path"], prefixes)]

    allowed_ids = [f"code.symbol:{row['qualified']}" for row in symbols]
    evidence_ids = []
    evidence = []
    for row in symbols:
        evidence_id = f"code:{row['path']}:{row['first_line']}-{row['last_line']}"
        evidence_ids.append(evidence_id)
        evidence.append(
            {
                "id": evidence_id,
                "kind": "symbol",
                "path": row["path"],
                "line_start": row["first_line"],
                "line_end": row["last_line"],
                "text": row["snippet"],
            }
        )
    return {
        "project": project,
        "scope": ", ".join(prefixes),
        "allowed_ids": allowed_ids,
        "evidence_ids": evidence_ids,
        "symbols": [
            {
                "id": f"code.symbol:{row['qualified']}",
                "path": row["path"],
                "kind": row["kind"],
                "line_start": row["first_line"],
                "line_end": row["last_line"],
                "snippet": row["snippet"],
            }
            for row in symbols
        ],
        "modules": [{"path": row["path"], "summary": row["summary"]} for row in modules],
        "calls": [
            {
                "caller": row["caller_name"],
                "target": row["target_name"],
                "name": row["name"],
                "receiver": row["receiver"],
                "line": row["line"],
                "resolution": row["resolution"],
                "confidence": row["confidence"],
            }
            for row in calls
        ],
        "imports": [
            {
                "path": row["path"],
                "local": row["local"],
                "module": row["module"],
                "original": row["original"],
                "line": row["line"],
                "target_file": row["target"],
            }
            for row in imports
        ],
        "evidence": evidence,
    }


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--db", type=Path, required=True)
    parser.add_argument("--project", required=True)
    parser.add_argument("--path", action="append", dest="paths", required=True)
    parser.add_argument("--symbol-limit", type=int, default=80)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    card = build_card(args.db, args.project, args.paths, args.symbol_limit)
    text = json.dumps(card, ensure_ascii=False, indent=2) + "\n"
    if args.output:
        args.output.write_text(text)
    print(text, end="")


if __name__ == "__main__":
    main()
