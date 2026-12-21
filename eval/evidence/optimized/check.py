"""Offline paired checks for the optimized retrieval and QA runs."""
import csv
import hashlib
import json
import random
from pathlib import Path
from statistics import mean

HERE = Path(__file__).resolve().parent
FRESH = HERE / "fresh"


def rows(path):
    with path.open() as f:
        return list(csv.DictReader(f, delimiter="\t"))


def group(path, engine, tasks, budget=0):
    result = {}
    for r in rows(path):
        if r["engine"] != engine or int(r.get("budget", 0)) != budget:
            continue
        k = r["id"], r["lang"]
        assert k not in result
        t = tasks[k]
        assert r["kind"] == t["kind"] and r["repo"] == t["repo"]
        if budget:
            assert 0 <= int(r["used"]) <= budget
            assert int(r["calls"]) == len(json.loads(r["actions"]))
            if t["kind"] == "N":
                assert r["unknown"] == r["passed"]
            else:
                refs = json.loads(r["refs"])
                cited = r["coverage"] == "11" and all(t[c] in refs for c in ("a", "b"))
                assert int(r["cited"]) == cited
                assert int(r["passed"]) == (cited and r["correct"] == "1")
        result[k] = r
    assert result.keys() == tasks.keys()
    return result


def paired(keys, before, after, field, hit):
    deltas = {}
    for k in keys:
        delta = (after[k][field] == hit) - (before[k][field] == hit)
        deltas[k[0]] = deltas.get(k[0], 0) + delta
    values = list(deltas.values())
    rng = random.Random(20261220)
    dist = sorted(100 * sum(rng.choices(values, k=len(values))) / len(keys)
                  for _ in range(10000))
    lost = [i + lang for i, lang in keys
            if before[i, lang][field] == hit and after[i, lang][field] != hit]
    print(field, "95% paired interval (pp)", round(dist[249], 1), round(dist[9749], 1),
          "lost", *lost)


def check(directory, digest, size):
    fresh = directory == FRESH
    original = directory if fresh else directory.parent
    path = original / "cases.tsv"
    assert hashlib.sha256(path.read_bytes()).hexdigest() == digest
    tasks = {(t["id"], lang): t for t in rows(path) for lang in ("zh", "en")}
    assert len(tasks) == size * 2
    keys = [k for k, t in tasks.items() if t["kind"] != "N"]
    old = group(directory / "main-retrieval.tsv", "memora", tasks)
    new = group(directory / "retrieval.tsv", "memora", tasks)
    aug = group(original / "retrieval.tsv", "auggie", tasks)
    print(directory.name, len(keys), "positive wordings")
    for engine, data in [("main", old), ("optimized", new), ("auggie", aug)]:
        print(engine, "raw 2/4/8K, full", *(sum(data[k][f] == "11" for k in keys)
              for f in ("raw2048", "raw4096", "raw8192", "full")))
    paired(keys, old, new, "raw4096", "11")
    if not fresh:
        previous = group(original / "retrieval.tsv", "memora", tasks)
        assert all({f: v for f, v in old[k].items() if f != "ms"} ==
                   {f: v for f, v in previous[k].items() if f != "ms"} for k in tasks)
        index = rows(directory / "index.tsv")
        assert len(index) == len(keys)
        assert all(int(r["chunks"]) and tasks[r["id"], "zh"][r["anchor"]] == r["ref"]
                   for r in index)
    for cap in ([4096] if fresh else [2048, 4096, 8192]):
        baseline = original / ("main-agents.tsv" if fresh else "agents.tsv")
        main = group(baseline, "memora", tasks, cap)
        changed = group(directory / "agents.tsv", "memora", tasks, cap)
        for name, data in [("main", main), ("optimized", changed),
                           ("base", group(original / "agents.tsv", "base", tasks, cap)),
                           ("auggie", group(original / "agents.tsv", "auggie", tasks, cap))]:
            print(cap, name, "evidence/answers/citations/pass/calls/abstentions",
                  sum(data[k]["coverage"] == "11" for k in keys),
                  *(sum(int(data[k][f]) for k in keys) for f in ("correct", "cited", "passed")),
                  round(mean(int(data[k]["calls"]) for k in keys), 2),
                  sum(int(data[k]["passed"]) for k in tasks if k not in keys))
        paired(keys, main, changed, "passed", "1")


if __name__ == "__main__":
    check(HERE, "25a6284bacd10b03b97161b8b0e88a1070a910d1bebbef005b0bf52be141b9b6", 60)
    check(FRESH, "461dd3e4078614d000d10d2fbd06f0e42e93efb5da1606a5b9880a24fe06f537", 12)
