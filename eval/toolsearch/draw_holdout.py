"""Sample two independent tasks per checkout. Never print the selected questions or keys."""
import collections
import hashlib
from pathlib import Path
import random
import re
import sqlite3
import sys

base, src = map(Path, sys.argv[1:3])
rng = random.Random(int(sys.argv[3]))
prefix = Path("eval/toolsearch/code-questions.tsv").read_text().split("\t")[1].split("120 words. ")[0] + "120 words. "
questions, keys = [], []
for repo, project in [("R06","Retrofit"),("R08","date-fns"),("R10","Cargo"),("R12","Caddy")]:
    db = sqlite3.connect(f"file:{base}/{repo}.db?mode=ro", uri=True)
    functions = db.execute("""SELECT s.id, s.name, s.qualified, f.path, s.first_line, s.last_line
        FROM code_symbol s JOIN code_file f ON f.id=s.file
        WHERE s.kind='function' AND s.is_test=0 ORDER BY f.path,s.first_line,s.qualified""").fetchall()
    counts = collections.Counter(row[1] for row in functions)
    behavior, graph = [], []
    for sid, name, qualified, path, start, end in functions:
        if (counts[name] != 1 or not re.fullmatch(r"[a-zA-Z_]\w{5,}", name)
                or re.search(r"(?i)test|fixtures|examples|bench|vendor|generated|mock", path)
                or not re.search(r"\.(java|ts|go|rs)$", path)):
            continue
        lines = (src/repo/path).read_text().splitlines()
        if end > len(lines) or name not in lines[start-1]:
            continue
        body = lines[start-1:end]
        if (len(body)==3 and body[-1].strip()=='}' and body[0].rstrip().endswith('{')
                and 5 <= len(body[1].strip()) <= 100 and not body[1].strip().startswith(('/', '#'))
                and (body[1].strip().startswith("return ") or path.endswith(".rs") and not body[1].endswith(';'))):
            behavior.append((name,qualified,path,start,body[1].strip()))
        sites=db.execute("""SELECT s.qualified,f.path,c.line,c.resolution,s.is_test
            FROM code_call c JOIN code_symbol s ON c.caller=s.id JOIN code_file f ON f.id=s.file
            WHERE c.target=? ORDER BY f.path,c.line""",(sid,)).fetchall()
        if 1 <= len(sites) <= 3 and all(r[3] and not r[4] and r[0]!=qualified and name in
                (src/repo/r[1]).read_text().splitlines()[r[2]-1] for r in sites):
            graph.append((name,qualified,path,start,sites))
    print(repo, len(behavior),len(graph))
    a=rng.choice(behavior)
    b=rng.choice([v for v in graph if v[0]!=a[0]])
    questions.extend([f"{repo}\t{prefix}In {project}, what does {a[0]} return? Explain its behavior and cite the definition and return expression with their line numbers.",
                      f"{repo}\t{prefix}In {project}, which production functions directly call {b[0]} in the indexed graph? Give every direct call site and its resolution."])
    keys.extend([repr(a),repr(b)])
for file, rows in [("code-holdout.tsv", questions), ("anchors.txt", keys)]:
    data=("\n".join(rows)+"\n").encode()
    (base/file).write_bytes(data)
    print(file,hashlib.sha256(data).hexdigest())
