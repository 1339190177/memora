"""Draw disjoint, source-checked ambiguity and repeat-site questions from local indexes."""
from collections import Counter
from pathlib import Path
import hashlib
import random
import re
import sqlite3
import sys

base, src = map(Path, sys.argv[1:3])
rng = random.Random(int(sys.argv[3]))
prefix = Path("eval/toolsearch/code-questions.tsv").read_text().split("\t")[1].split("120 words. ")[0] + "120 words. "
questions, keys = [], []


def production(path):
    return not re.search(r"(?i)test|fixture|example|bench|vendor|generated|mock|third_party", path)


for repo in ("R01", "R02", "R03", "R11"):
    db = sqlite3.connect(f"file:{base}/{repo}.db?mode=ro", uri=True)
    rows = db.execute("""SELECT s.id,s.name,s.qualified,f.path,s.first_line,s.last_line
        FROM code_symbol s JOIN code_file f ON f.id=s.file
        WHERE s.kind='function' AND s.is_test=0 ORDER BY f.path,s.first_line,s.qualified""").fetchall()
    rows = [r for r in rows if production(r[3]) and re.fullmatch(r"[A-Za-z]\w{3,}", r[1])]
    names = Counter(r[1] for r in rows)
    paths = Counter((r[1], r[3]) for r in rows)
    duplicates, repeated = [], []
    for sid, name, qualified, path, start, end in rows:
        if names[name] > 1:
            if paths[name, path] != 1 or "/" not in path or end-start > 6:
                continue
            lines = (src/repo/path).read_text().splitlines()[start-1:end]
            returns = [(start+i, s.strip()) for i, s in enumerate(lines) if re.search(r"\breturn\s+\S", s)]
            if len(returns) == 1 and name in lines[0] and len(returns[0][1]) <= 120:
                duplicates.append((name, qualified, path, start, returns))
            continue
        sites = db.execute("""SELECT s.qualified,f.path,c.line,c.resolution,s.is_test
            FROM code_call c JOIN code_symbol s ON c.caller=s.id JOIN code_file f ON f.id=s.file
            WHERE c.target=? ORDER BY f.path,c.line,s.qualified""", (sid,)).fetchall()
        if (2 <= len(sites) <= 4 and len({r[:2] for r in sites}) < len(sites)
                and len({r[1:3] for r in sites}) == len(sites)
                and all(r[3] and not r[4] and production(r[1]) and r[0] != qualified and name in
                        (src/repo/r[1]).read_text().splitlines()[r[2]-1] for r in sites)):
            repeated.append((name, qualified, path, start, sites))
    print(repo, len(duplicates), len(repeated))
    if not duplicates or not repeated:
        continue
    a, b = rng.choice(duplicates), rng.choice(repeated)
    questions.extend([f"{repo}\t{prefix}In {a[2]}, what does {a[0]} return? Explain its behavior and cite its definition and return expression with line numbers.",
                      f"{repo}\t{prefix}Which production functions directly call {b[0]} in the indexed graph? Give every direct call site and its resolution."])
    keys.extend([repr(a), repr(b)])
for file, output in [("code-sites.tsv", questions), ("keys.txt", keys)]:
    data = ("\n".join(output)+"\n").encode()
    (base/file).write_bytes(data)
    print(file, hashlib.sha256(data).hexdigest())
