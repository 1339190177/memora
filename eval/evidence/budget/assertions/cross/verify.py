"""Recompute both panels and the old regression using only the standard library."""
import csv
import hashlib
import json
import math
from pathlib import Path
from statistics import median
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent.parent / "presentation"))
from audit import score

NAMES = ("before", "paired", "auggie")
CAPS = (4096, 8192)
assert hashlib.sha256((HERE / "cases.tsv").read_bytes()).hexdigest() == "4cba2f4438adbdc4a8b16dbb08e71b544b75c34e08be8734acd22b5152eabe58"
with (HERE / "cases.tsv").open(encoding="utf-8") as f:
    gold = {t["id"] + lang: t for t in csv.DictReader(f, delimiter="\t")
            for lang in ("en", "zh")}

rows = {}
for line in (HERE / "runs.jsonl").read_text(encoding="utf-8").splitlines():
    r = json.loads(line)
    engine, key, cap = r["engine"], r["key"], r["cap"]
    assert 0 < r["tokens"] <= cap and r["ms"] > 0
    assert (engine, key, cap) not in rows
    coords = []
    for path, a, b in r["spans"]:
        assert 0 < a <= b
        coords.extend(f"{path}:{n}" for n in range(a, b + 1))
    if engine != "auggie":
        assert len(coords) == len(set(coords))
    hits = set(gold[key]["refs"].split()) & set(coords)
    rows[engine, key, cap] = dict(
        score(gold[key], coords, False, r["answer"]),
        hits=hits, ms=r["ms"], spans=len(r["spans"]), digest=r["digest"],
    )

assert len(rows) == 144
for panel in ("tuned", "holdout", "all"):
    keys = [k for k in gold if panel == "all" or k.startswith("w") == (panel == "holdout")]
    print(panel, len(keys), "engine cap complete correct strict exact valid total ranges p50 p95")
    for cap in CAPS:
        for name in NAMES:
            group = [rows[name, k, cap] for k in keys]
            totals = [sum(r[field] for r in group)
                      for field in ("complete", "correct", "strict", "exact", "valid", "total")]
            times = sorted(r["ms"] for r in group)
            print(name, cap, *totals, median(r["spans"] for r in group),
                  round(median(times)), round(times[math.ceil(len(group) * .95) - 1]))
        for field in ("complete", "strict"):
            a, b = [{k for k in keys if rows[n, k, cap][field]} for n in NAMES[:2]]
            print(field, "gained", sorted(b-a), "lost", sorted(a-b))
    for name in NAMES:
        assert all(rows[name, k, 4096]["hits"] <= rows[name, k, 8192]["hits"] for k in keys)
print("identical holdout prompts", sum(
    rows["before", k, c]["digest"] == rows["paired", k, c]["digest"]
    for k in gold if k.startswith("w") for c in CAPS))

checks = {}
with (HERE / "regression.tsv").open(encoding="utf-8") as f:
    for r in csv.DictReader(f, delimiter="\t"):
        cap = int(r["cap"])
        assert 0 < int(r["tokens"]) <= cap
        key = (r["engine"], r["tool"], cap, r["key"])
        assert key not in checks
        checks[key] = set(r["hits"]) == {"1"}
assert len(checks) == 1296
for prefix, size in (("rust", 150), ("glob", 12)):
    for tool in ("code.context", "code.task"):
        for cap in CAPS:
            groups = [{k: v for (n, t, c, k), v in checks.items()
                       if n == name and t == tool and c == cap and k.startswith(prefix)}
                      for name in NAMES[:2]]
            assert groups[0].keys() == groups[1].keys() and len(groups[0]) == size
            a, b = [{k for k, hit in g.items() if hit} for g in groups]
            print(prefix, tool, cap, len(a), len(b), "gained", sorted(b-a), "lost", sorted(a-b))
