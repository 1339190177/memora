import json
import os
import subprocess
import sys
from pathlib import Path

group, exe, tag = sys.argv[1:]
env = {k: v for k, v in os.environ.items() if not k.startswith("MEMORA_")}
root = Path(group).resolve()


def call(*args):
    return json.loads(
        subprocess.check_output(
            [
                exe,
                "--home",
                root.parent / (group + ".home"),
                "--project",
                root,
                "--db",
                root.parent / (group + ".db"),
                *args,
            ],
            env=env,
            timeout=180,
        )
    )


index = call("code-index", "--embed")
print(index, flush=True)
assert index["embedded"] + index["reused_vectors"] + index["reused"] > 0
rows = []
with open(group + "." + tag + ".jsonl", "w") as out:
    for c in json.loads(Path(group + ".json").read_text()):
        res = call("code", "--limit", "12", "--", c["q"])
        assert res["semantic"] and not res["offline"]
        rank = next(
            (
                i
                for i, h in enumerate(res["hits"], 1)
                if h["path"] == c["path"] and h["start"] == c["start"]
            ),
            0,
        )
        result = {
            "key": c["key"],
            "rank": rank,
            "hits": [[h["name"], h["path"], h["start"], h["end"]] for h in res["hits"]],
        }
        for budget in (2048, 4096):
            task = call("task-context", "--budget", str(budget), "--", c["q"])
            assert task["used_bytes"] <= budget
            covered = set()
            for e in task["evidence"]:
                if e.get("path") == c["path"]:
                    lines = (root / c["path"]).read_text(encoding="utf-8").splitlines()
                    assert lines[e["start"] - 1 : e["end"]] == e["excerpt"].split(
                        chr(10)
                    ), (e["start"], e["end"], repr(e["excerpt"][-20:]))
                    covered.update(range(e["start"], e["end"] + 1))
            result[str(budget)] = sorted(set(range(c["start"], c["end"] + 1)) - covered)
            result["wire" + str(budget)] = task
        print(json.dumps(result), file=out, flush=True)
        rows.append(result)
print(
    group,
    tag,
    len(rows),
    *[sum(0 < r["rank"] <= k for r in rows) for k in (1, 5, 12)],
    *[sum(not r[str(b)] for r in rows) for b in (2048, 4096)],
)
