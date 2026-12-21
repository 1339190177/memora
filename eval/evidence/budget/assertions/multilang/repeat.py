"""Run from the isolated capture directory, with both engines' holdout captures."""
import hashlib
import json
from pathlib import Path
import random
import sys
from concurrent.futures import ThreadPoolExecutor

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "cross"))
engines = tuple(sys.argv[1:]) or ("current162", "auggie")
sys.argv.append("--holdout")
import measure

replay = measure.replay
replay.agent.SYSTEM = replay.SYSTEM
jobs = []
rows = []
for repo in measure.TREES:
    root = Path("sources", repo)
    measure.check(repo, root)
    files = {str(p.relative_to(root)): p.read_text(encoding="utf-8", errors="replace").splitlines()
             for p in root.rglob("*") if p.is_file() and ".git" not in p.parts}
    for t in measure.tasks.values():
        if t["repo"] != repo:
            continue
        for ref, value in zip(t["refs"].split(), t["values"].split(), strict=True):
            path, n = ref.rsplit(":", 1)
            assert value in files[path][int(n)-1]
        for engine in engines:
            for cap in measure.CAPS:
                prompt, row = measure.prepare(engine, t, cap, files)
                digest = hashlib.sha256((replay.VERSION + replay.SYSTEM + prompt).encode()).hexdigest()
                row.update(digest=digest, answers=[])
                for trial in range(1, 4):
                    key = f"{engine}-{t['key']}-{cap}-{trial}"
                    jobs.append((key, prompt, row))
                rows.append(row)

out = Path("strict-answers")
out.mkdir(exist_ok=True)
order = jobs.copy()
random.Random(162).shuffle(order)
with ThreadPoolExecutor(5) as pool:
    list(pool.map(lambda j: replay.run(j[:2], out), order))
for key, _, row in jobs:
    data = json.loads((out / (key + ".json")).read_text(encoding="utf-8"))
    assert data["digest"] == row["digest"]
    row["answers"].append(data["answer"])
Path("strict.jsonl" if engines == ("current162", "auggie") else "-".join(engines) + "-strict.jsonl").write_text("".join(json.dumps(r, separators=(",", ":")) + "\n" for r in rows), encoding="utf-8")
