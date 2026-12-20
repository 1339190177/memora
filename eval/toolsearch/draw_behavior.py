"""Offline stratified sample. Neither source keys nor the seed enter the probe."""
from collections import Counter
import hashlib
import json
from pathlib import Path
import random
import re
import sqlite3
import sys


def pools(database, checkout):
    with sqlite3.connect(f"file:{database}?mode=ro", uri=True) as db:
        functions = db.execute("""
            SELECT s.name,s.qualified,f.path,s.first_line,s.last_line
            FROM code_symbol s JOIN code_file f ON f.id=s.file
            WHERE s.kind='function' AND s.is_test=0 ORDER BY f.path,s.first_line,s.qualified
        """).fetchall()
    counts = Counter(name for name, *_ in functions)
    conditional, simple = [], []
    for name, symbol, path, start, end in functions:
        if counts[name] != 1 or not re.fullmatch(r"[a-zA-Z_]\w{4,}", name):
            continue
        if not 2 <= end-start <= 11 or "/" not in path:
            continue
        if re.search(r"(?i)test|fixture|example|bench|vendor|generated|mock|third_party", path):
            continue
        lines = (checkout/path).read_text().splitlines()[start-1:end]
        if not lines or name not in lines[0] or any(len(s) > 115 for s in lines):
            continue
        body = "\n".join(lines[1:])
        key = dict(symbol=symbol, path=path, start=start, lines=lines, name=name)
        if re.search(r"\bif\b", body) and re.search(r"\breturn\b", body):
            conditional.append(key)
        elif end-start <= 5 and re.search(r"\w+\s*\(", body) and not re.search(r"\bif\b", body):
            simple.append(key)
    return conditional, simple


def main():
    base, src, out = map(Path, sys.argv[1:4])
    rng = random.Random(int(sys.argv[4]))
    original = Path(__file__).with_name("code-questions.tsv").read_text().split("\t")[1]
    prefix = original.split("120 words. ")[0] + "120 words. "
    cases, keys = [], []
    for repo in sys.argv[5:]:
        groups = pools(base/f"{repo}.db", src/repo)
        print(repo, *map(len, groups))
        for group in groups:
            key = rng.choice(group)
            cases.append(f"{repo}\t{prefix}In {key['path']}, what does {key['name']} do? "
                         "Explain its behavior and cite the definition and relevant source lines.")
            keys.append(json.dumps(key, sort_keys=True))
    for name, rows in [("code-behavior.tsv", cases), ("keys.jsonl", keys)]:
        data = ("\n".join(rows)+"\n").encode()
        (out/name).write_bytes(data)
        print(name, hashlib.sha256(data).hexdigest())


if __name__ == "__main__":
    main()
