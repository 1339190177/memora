"""Re-score saved coordinates and answers with Python's standard library."""

import csv
import json
from pathlib import Path
from statistics import median
from math import ceil
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "presentation"))
from audit import score


def read(path):
    with path.open(encoding="utf-8") as f:
        return list(csv.DictReader(f, delimiter="\t"))


def cited_facts(answer):
    facts = answer.get("facts", []) if isinstance(answer, dict) else []
    if not isinstance(facts, list) or not all(
        isinstance(f, list) and len(f) == 2 and isinstance(f[0], str) for f in facts
    ):
        facts = []
    return facts


def check_answers():
    coords = {"src/lib.rs:1"}
    assert cited_facts([]) == []
    assert cited_facts({"facts": [[]]}) == []
    assert cited_facts({"facts": []}) == []
    assert {f[0] for f in cited_facts({"facts": []})} & coords == set()
    good = {"facts": [["src/lib.rs:1", "ok"]]}
    assert {f[0] for f in cited_facts(good)} & coords == {"src/lib.rs:1"}


def latency(rows):
    times = sorted(float(r["ms"]) for r in rows)
    return round(median(times)), round(times[ceil(0.95 * len(times)) - 1])


def retrieval():
    data = read(HERE / "scores.tsv")
    versions = ["base", "parse", "graph", "shared", "ready", "glob-base", "glob-ready"]
    assert len(data) == 3096
    for name in versions:
        extra = name.startswith("glob-")
        cases = read(HERE / "globset.tsv" if extra else HERE.parent / "cases.tsv")
        gold = {
            ("glob" if extra else "rust") + t["id"] + lang: t
            for t in cases
            if t["kind"] != "N"
            for lang in ("en", "zh")
        }
        for tool in ("code.context", "code.task"):
            for cap in (4096, 8192):
                rows = [
                    r
                    for r in data
                    if r["tool"] == tool
                    and r["version"] == name
                    and int(r["cap"]) == cap
                ]
                assert (
                    len(rows) == len(gold) and {r["key"] for r in rows} == gold.keys()
                )
                for r in rows:
                    assert 0 < int(r["tokens"]) <= cap and set(r["hits"]) <= set("10-")
                    assert len(r["hits"]) == len(gold[r["key"]]["refs"].split())
                    assert r["kind"] == gold[r["key"]]["kind"]
                tests = [r for r in rows if r["kind"] == "T"]
                complete = [r for r in rows if set(r["hits"]) == {"1"}]
                print(
                    name,
                    tool,
                    cap,
                    len(complete),
                    sum(r["kind"] == "T" for r in complete),
                    *latency(tests),
                )


def agents(checked=False):
    gold = {
        "rust" + t["id"] + lang: t
        for t in read(HERE.parent / "cases.tsv")
        if t["kind"] == "T"
        for lang in ("en", "zh")
    }
    jobs = {
        (name, k, cap)
        for name in ("base", "ready", "auggie")
        for k in gold
        for cap in (4096, 8192)
    }
    data = []
    override = {}
    if checked:
        for line in (HERE / "checked.jsonl").read_text(encoding="utf-8").splitlines():
            result = json.loads(line)
            key = (result["engine"], result["key"], result["cap"])
            assert key not in override and key in jobs
            override[key] = result["answer"]
    for line in (HERE / "runs.jsonl").read_text(encoding="utf-8").splitlines():
        d = json.loads(line)
        key = (d["engine"], d["key"], d["cap"])
        jobs.remove(key)
        if checked:
            d["answer"] = override.pop(key)
        assert 0 <= d["tokens"] <= d["cap"]
        t = gold[d["key"]]
        coords = [
            f"{p}:{n}" for p, start, end in d["spans"] for n in range(start, end + 1)
        ]
        if d["engine"] != "auggie":
            assert len(coords) == len(set(coords))
        s = score(t, coords, False, d["answer"])
        refs = t["refs"].split()
        citations = {f[0] for f in cited_facts(d["answer"])} & set(coords)
        data.append(
            dict(
                **d,
                **s,
                impl=refs[0] in coords,
                assertion=refs[-1] in coords,
                cite_impl=refs[0] in citations,
                cite_assert=refs[-1] in citations,
            )
        )
    assert not jobs
    metrics = "complete impl assertion correct cited strict ordered cite_impl cite_assert unknown exact valid total".split()
    print(*metrics, "P50 P95")
    for cap in (4096, 8192):
        for name in ("base", "ready", "auggie"):
            rows = [d for d in data if d["engine"] == name and d["cap"] == cap]
            print(
                name, cap, *(sum(d[k] for d in rows) for k in metrics), *latency(rows)
            )
    return data


if __name__ == "__main__":
    check_answers()
    retrieval()
    agents()
    print("Follow-up instruction")
    agents(True)
