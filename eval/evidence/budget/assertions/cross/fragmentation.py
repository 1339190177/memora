"""Audit the discarded broad change and the changed page of the final pass."""
import csv
import json
from pathlib import Path
from statistics import median
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent.parent / "presentation"))
from audit import score


def read(path):
    with path.open(encoding="utf-8") as f:
        return list(csv.DictReader(f, delimiter="\t"))


gold = {r["id"] + lang: r for r in read(HERE / "cases.tsv") for lang in ("en", "zh")}
rust = {"rust" + r["id"] + "en": r for r in read(HERE.parent.parent / "cases.tsv")}
rows = {}
for line in (HERE / "fragmentation.jsonl").read_text(encoding="utf-8").splitlines():
    r = json.loads(line)
    key, cap, name = r["key"], r["cap"], r["engine"]
    assert 0 < r["tokens"] <= cap and (name, cap, key) not in rows
    coords = [f"{p}:{n}" for p, a, b in r["spans"] for n in range(a, b + 1)]
    assert len(coords) == len(set(coords))
    result = score((rust if key in rust else gold)[key], coords, False, r["answer"])
    rows[name, cap, key] = dict(result, ranges=len(r["spans"]), lines=len(coords))

assert len(rows) == 98
for cap in (4096, 8192):
    for name in ("paired", "diverse"):
        group = [rows[name, cap, k] for k in gold]
        print(name, cap, "ranges", median(r["ranges"] for r in group),
              "complete", sum(r["complete"] for r in group),
              "strict", sum(r["strict"] for r in group))
for name in ("ref162", "table162"):
    print(name, rows[name, 4096, "rust54en"])

prior = {(r["key"], r["tool"], r["cap"]): r for r in read(HERE / "regression.tsv")
         if r["engine"] == "paired"}
assert len(prior) == 648
for r in read(HERE / "compact.tsv"):
    old = prior.pop((r["key"], r["tool"], r["cap"]))
    assert 0 < int(r["tokens"]) <= int(r["cap"])
    assert (set(old["hits"]) == {"1"}) == (set(r["hits"]) == {"1"})
assert not prior
print("648 regression checks passed")
