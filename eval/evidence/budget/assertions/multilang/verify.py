"""Replay the frozen three-language panel with the standard library."""
import csv
import hashlib
import json
import math
from pathlib import Path
from statistics import median
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1] / "presentation"))
from audit import score

ENGINES = ("main", "memora", "auggie")
CAPS = (4096, 8192)
CASES = HERE / "cases.tsv"
assert hashlib.sha256(CASES.read_bytes()).hexdigest() == (
    "95f666ab59cedd1b196ced238247554efec06115dc4be73ba9f18fddb1e212c7"
)
with CASES.open(encoding="utf-8") as f:
    tasks = {t["id"] + lang: t for t in csv.DictReader(f, delimiter="\t")
             for lang in ("en", "zh")}
assert len(tasks) == 24


def evaluate(row):
    case = tasks[row["key"]]
    refs = set(case["refs"].split())
    assert len(refs) == len(case["values"].split())
    assert 0 < row["tokens"] <= row["cap"] and row["ms"] > 0
    assert len(bytes.fromhex(row["digest"])) == 32
    coords = []
    paths = set()
    for path, a, b in row["spans"]:
        assert 0 < a <= b
        paths.add(path)
        coords.extend(f"{path}:{i}" for i in range(a, b + 1))
    if row["engine"] != "auggie":
        assert len(coords) == len(set(coords))
    missing = refs.difference(coords)
    absent = {r for r in missing if r.rsplit(":", 1)[0] not in paths}
    tests = {r for r in refs if r.startswith(("tests/", "test/")) or "_test.go:" in r}
    assert tests and refs - tests
    return dict(score(case, coords, False, row["answer"]),
                hits=refs - missing, missing_files=bool(absent),
                lines_only=bool(missing) and not absent,
                test=not missing.intersection(tests), impl=not missing.difference(tests),
                absent=len(absent), skipped=len(missing - absent),
                ranges=len(row["spans"]), ms=row["ms"], tokens=row["tokens"], digest=row["digest"])


rows = {}
for line in (HERE / "runs.jsonl").read_text(encoding="utf-8").splitlines():
    r = json.loads(line)
    k = r["engine"], r["key"], r["cap"]
    assert k not in rows
    rows[k] = evaluate(r)
assert set(rows) == {(e, k, c) for e in ENGINES for k in tasks for c in CAPS}

pending = {k for k in rows if k[0] != "auggie"}
with (HERE / "refresh.tsv").open(encoding="utf-8") as f:
    for item in csv.DictReader(f, delimiter="\t"):
        k = item["engine"], item["key"], int(item["cap"])
        pending.remove(k)
        assert item["digest"] == rows[k]["digest"] and float(item["ms"]) > 0
assert not pending

fields = ("complete correct strict ordered unknown exact valid total test impl "
          "missing_files lines_only absent skipped").split()
for repo in ("chi", "flask", "ky", "all"):
    keys = [k for k, t in tasks.items() if repo == "all" or t["repo"] == repo]
    print(repo, len(keys), "engine cap", *fields, "ranges tokens p50 p95")
    for cap in CAPS:
        for engine in ENGINES:
            group = [rows[engine, k, cap] for k in keys]
            times = sorted(g["ms"] for g in group)
            print(engine, cap, *(sum(g[f] for g in group) for f in fields),
                  median(g["ranges"] for g in group), median(g["tokens"] for g in group),
                  round(median(times)), round(times[math.ceil(.95 * len(times)) - 1]))

for engine in ENGINES:
    lost = {k: sorted(rows[engine, k, 4096]["hits"] - rows[engine, k, 8192]["hits"])
            for k in tasks}
    print(engine, "lost lines", {k: v for k, v in lost.items() if v})
    for cap in CAPS:
        for field in ("complete", "strict"):
            print(engine, cap, field, *(k for k in tasks if rows[engine, k, cap][field]))
        print(engine, cap, "complete but failed", *(k for k in tasks
              if rows[engine, k, cap]["complete"] and not rows[engine, k, cap]["strict"]))

# Bits follow refs in cases.tsv. Rebuilt control must match the original PR capture.
variants = ("control", "no_expand", "no_focus", "no_order", "no_paths")
checks = {}
with (HERE / "ablation.tsv").open(encoding="utf-8") as f:
    for a in csv.DictReader(f, delimiter="\t"):
        key, cap = a["key"], int(a["cap"])
        refs = tasks[key]["refs"].split()
        hits = rows["memora", key, cap]["hits"]
        assert a["control"] == "".join("1" if r in hits else "0" for r in refs)
        assert (key, cap) not in checks
        for name in variants:
            assert len(a[name]) == len(refs) and set(a[name]) <= {"0", "1"}
        checks[key, cap] = a
assert len(checks) == len(tasks) * len(CAPS)
for cap in CAPS:
    for name in variants:
        passed = {k for k in tasks if "0" not in checks[k, cap][name]}
        baseline = {k for k in tasks if rows["memora", k, cap]["complete"]}
        print(cap, name, len(passed), "gained", sorted(passed - baseline),
              "lost", sorted(baseline - passed))
