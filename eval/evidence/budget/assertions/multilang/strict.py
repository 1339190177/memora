"""Recompute exact ordered answers and visible citations offline."""
import csv
import hashlib
import json
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1] / "presentation"))
from audit import score


def report(cases, digest, results, engines, repeats, size):
    path = HERE / cases
    assert hashlib.sha256(path.read_bytes()).hexdigest() == digest
    with path.open(encoding="utf-8") as f:
        gold = {t["id"] + lang: t for t in csv.DictReader(f, delimiter="\t")
                for lang in ("en", "zh")}
    assert len(gold) == size
    scores = {}
    caps = (4096, 8192)
    for line in (HERE / results).read_text(encoding="utf-8").splitlines():
        r = json.loads(line)
        engine, cap, key = r["engine"], r["cap"], r["key"]
        assert 0 < r["tokens"] <= cap and len(bytes.fromhex(r["digest"])) == 32
        assert (engine, cap, key) not in scores
        coords = []
        for p, a, b in r["spans"]:
            assert 0 < a <= b
            coords.extend(f"{p}:{n}" for n in range(a, b + 1))
        if engine != "auggie":
            assert len(coords) == len(set(coords))
        answers = r["answers"] if repeats > 1 else [r["answer"]]
        assert len(answers) == repeats
        scores[engine, cap, key] = [score(gold[key], coords, False, a) for a in answers]
    assert set(scores) == {(e, c, k) for e in engines for c in caps for k in gold}
    print(cases, "cap engine complete attempts correct ordered exact valid total unknown stable by_round")
    for cap in caps:
        for engine in engines:
            groups = [scores[engine, cap, key] for key in gold]
            flat = [a for g in groups for a in g]
            print(cap, engine, sum(g[0]["complete"] for g in groups), len(flat),
                  *(sum(a[f] for a in flat) for f in
                    ("correct", "ordered", "exact", "valid", "total", "unknown")),
                  sum(all(a["ordered"] for a in g) for g in groups),
                  [sum(g[i]["ordered"] for g in groups) for i in range(repeats)])
            print("passes", " ".join(f"{k}={sum(a['ordered'] for a in g)}"
                                     for k, g in zip(gold, groups)))


report("holdout.tsv", "f6dd82e0a3f7baaafa5795e282aed4d658953f66e1b4a8a5773c16bfb0518c78",
       "strict.jsonl", ("current162", "auggie"), 3, 12)
report("cases.tsv", "95f666ab59cedd1b196ced238247554efec06115dc4be73ba9f18fddb1e212c7",
       "current162.jsonl", ("current162",), 1, 24)
report("holdout.tsv", "f6dd82e0a3f7baaafa5795e282aed4d658953f66e1b4a8a5773c16bfb0518c78",
       "tracepy-strict.jsonl", ("tracepy",), 3, 12)
report("holdout.tsv", "f6dd82e0a3f7baaafa5795e282aed4d658953f66e1b4a8a5773c16bfb0518c78",
       "d72-strict.jsonl", ("d72",), 3, 12)
report("holdout.tsv", "f6dd82e0a3f7baaafa5795e282aed4d658953f66e1b4a8a5773c16bfb0518c78",
       "paired-strict.jsonl", ("paired",), 3, 12)


def coverage():
    with (HERE / "cases.tsv").open(encoding="utf-8") as f:
        widths = {t["id"] + lang: len(t["refs"].split()) for t in csv.DictReader(f, delimiter="\t")
                  for lang in ("en", "zh")}
    hits = {}
    with (HERE / "coverage.tsv").open(encoding="utf-8") as f:
        for r in csv.DictReader(f, delimiter="\t"):
            engine, key, cap = r["engine"], r["key"], int(r["budget"])
            assert 0 < int(r["tokens"]) <= cap and int(r["spans"]) > 0
            assert len(r["hits"]) == widths[key] and set(r["hits"]) <= {"0", "1"}
            assert (engine, key, cap) not in hits
            hits[engine, key, cap] = r["hits"]
    assert len(hits) == len(widths) * 4
    for engine in ("d72", "module"):
        for cap in (4096, 8192):
            print("coverage", engine, cap, sum("0" not in hits[engine, k, cap] for k in widths))


coverage()
