"""Compare indexed knowledge nodes on the C01 and C19 ContextBench snapshots."""
import json
import shutil
import sqlite3
import subprocess
import sys
from pathlib import Path

baseline, candidate, src, db, tmp = map(Path, sys.argv[1:])

def cli(binary, path, key, *args):
    return json.loads(subprocess.check_output([
        binary, "--home", tmp, "--db", path, "--project", src/key, *args
    ]))

print("case\tpath\tname\tbaseline\tcandidate", flush=True)
for key, pattern in [("C01", "public/src/%.js"), ("C19", "src/main/%.java")]:
    paths = []
    for binary in (baseline, candidate):
        path = tmp / f"{key}-{len(paths)}.db"
        shutil.copy(db / f"{key}.db", path)
        cli(binary, path, key, "knowledge", "build")
        paths.append(path)
    with sqlite3.connect(paths[1]) as conn:
        sample = conn.execute("""
            SELECT id, path, aliases FROM knowledge_node
            WHERE kind='code_symbol' AND path LIKE ? AND path NOT LIKE '%test%'
            ORDER BY path,name,id
        """, (pattern,)).fetchall()
    n = 0
    for node_id, path, aliases in sample:
        name = json.loads(aliases)[0]
        if len(name) < 6 or not name.isidentifier():
            continue
        states = []
        for binary, database in zip([baseline, candidate], paths):
            pack = cli(binary, database, key, "context-pack", name, "--mode", "impact")
            if node_id not in {f["id"] for f in pack["findings"]}:
                break
            status = next((h["kind"] for h in pack.get("drift", []) if h["id"] == node_id), "current")
            if node_id in pack["grounding"]["verified_current"]:
                status += "+verified"
            states.append(status)
        if len(states) == 2:
            print(key, path, name, *states, sep="\t", flush=True)
            n += 1
        if n == 5:
            break
    assert n == 5
