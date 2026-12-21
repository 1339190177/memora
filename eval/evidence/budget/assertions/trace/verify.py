"""Replay source coordinates and ordered answer pairs using only the standard library."""
import csv
import hashlib
import json
import math
from pathlib import Path
import statistics
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1] / "presentation"))
from audit import score


def verify(cases, digest, manifest, count, engines):
    path = HERE / cases
    assert hashlib.sha256(path.read_bytes()).hexdigest() == digest
    with path.open(encoding="utf-8") as f:
        gold = {row["key"]: row for row in csv.DictReader(f, delimiter="\t")}
    assert len(gold) == count
    scores = {}
    rounds = {}
    inputs = {}
    for line in (HERE / manifest).read_text(encoding="utf-8").splitlines():
        r = json.loads(line)
        key, cap, engine = r["key"], r["cap"], r["engine"]
        assert 0 < r["tokens"] <= cap and r["ms"] > 0
        assert len(bytes.fromhex(r["digest"])) == 32
        coords = []
        for p, start, end in r["spans"]:
            assert 0 < start <= end
            coords.extend(f"{p}:{n}" for n in range(start, end+1))
        if engine != "auggie":
            assert len(coords) == len(set(coords))
        assert (key, cap, engine) not in scores
        scores[key, cap, engine] = dict(score(gold[key], coords, False, r["answer"]), ms=r["ms"])
        if cases == "kedro.tsv" and engine in ("module", "auggie", "owner"):
            assert len(r["repeats"]) == 2
            inputs[key, cap, engine] = (r["digest"], r["answer"], r["repeats"])
            rounds[key, cap, engine] = [score(gold[key], coords, False, a)["ordered"]
                                        for a in [r["answer"], *r["repeats"]]]
    assert set(scores) == {(k, c, e) for k in gold for c in (4096,8192) for e in engines}
    if rounds:
        for key in gold:
            for cap in (4096, 8192):
                before = inputs[key, cap, "module"]
                after = inputs[key, cap, "owner"]
                if before[0] == after[0]:
                    assert before == after
    print(manifest, "cap engine complete correct ordered exact total unknown p50 p95")
    for cap in (4096,8192):
        for engine in engines:
            rows = [scores[k,cap,engine] for k in gold]
            ms = sorted(r["ms"] for r in rows)
            print(cap, engine, *(sum(r[m] for r in rows) for m in
                  ("complete","correct","ordered","exact","total","unknown")),
                  round(statistics.median(ms)), round(ms[math.ceil(.95*count)-1]))
            if rounds and engine in ("module", "auggie", "owner"):
                groups = [rounds[k,cap,engine] for k in gold]
                print("three runs", [sum(g) for g in zip(*groups)], "by question",
                      {k: sum(g) for k,g in zip(gold,groups)})
            if engine in ("tracepy", "dispatch"):
                for m in ("complete","ordered"):
                    print("miss", m, *(k for k,r in zip(gold,rows) if not r[m]))


engines = ("main","current162","tracepy","auggie")
verify("tasks.tsv", "1bb7b93b8bd1c6eb8720c8662ec3625cead063636ec2c2bcd056e6451748da63",
       "arrow.jsonl", 25, engines)
verify("chartify.tsv", "09f0668164309a6b373e8ac6ef3199523f601f2c14111ecbfd8ec41c128c656d",
       "chartify.jsonl", 15, engines + ("dispatch",))

verify("kedro.tsv", "4a371be2386ff84ad3c80d6c11ffff2cf1515a2b956dbdcf0af4d258658fda7a",
       "kedro.jsonl", 6, ("d72", "auggie", "paired", "module", "owner"))
