"""Pick unseen targets without inspecting results from either search engine."""

import csv
import hashlib
import json
import re
import sqlite3
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from cost.generate import ask


def targets(root, seen, *, version="cross-v2"):
    with (HERE.parent / "cost" / (root.name + ".tsv")).open() as previous:
        used = {
            (r["path"], r["symbol"]) for r in csv.DictReader(previous, delimiter="\t")
        }
    sql = """SELECT f.path,s.name,s.first_line,s.last_line FROM code_symbol s
             JOIN code_file f ON f.id=s.file WHERE s.kind='function'
             AND s.last_line-s.first_line BETWEEN 7 AND 109"""
    with sqlite3.connect(root / "db") as db:
        pool = []
        for path, name, start, end in db.execute(sql):
            if (
                (path, name) in used
                or name.startswith("test_")
                or not name.isidentifier()
            ):
                continue
            if re.search(
                r"(^|[./_-])(tests?|spec|fixtures?|generated|vendor|benchmarks?|examples?)([./_-]|$)",
                path.lower(),
            ):
                continue
            key = hashlib.sha256(
                f"{version}/{path}:{name}:{start}".encode()
            ).hexdigest()
            pool.append((key, path, name, start, end))
    for _, path, name, start, end in sorted(pool):
        if path in seen:
            continue
        lines = (root / "source" / path).read_text().splitlines()
        if re.search(
            r"#\[(?:\w+::)?test\b", "\n".join(lines[max(0, start - 4) : start])
        ):
            continue
        yield path, name, start, "\n".join(lines[start - 1 : end])


def generate(root, port):
    out = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    out.writerow(["path", "symbol", "query", "line"])
    count = 0
    seen = set()
    for path, name, start, body in targets(root, seen):
        zh = count % 2 == 0
        for seed in range(42, 46):
            try:
                q = ask(port, body, zh, seed)
            except json.JSONDecodeError:
                continue
            if (
                not (24 if zh else 65) <= len(q) <= 320
                or bool(re.search("[一-龥]", q)) != zh
                or re.search(
                    r"(?<![a-z0-9_])" + re.escape(name) + r"(?![a-z0-9_])",
                    q,
                    re.IGNORECASE,
                )
                or Path(path).name in q
                or "this function" in q.lower()
                or "这个函数" in q
            ):
                continue
            out.writerow([path, name, q, start])
            sys.stdout.flush()
            seen.add(path)
            count += 1
            break
        if count == 20:
            return
    raise ValueError("Insufficient eligible questions")


if __name__ == "__main__":
    generate(Path(sys.argv[1]), int(sys.argv[2]))
