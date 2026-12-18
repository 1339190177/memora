"""Check per-query reproducibility, then compare online and local decisions."""

import csv
import math
import statistics
from pathlib import Path

HERE = Path(__file__).resolve().parent


def load(name):
    with (HERE / name).open() as f:
        return list(csv.DictReader(f, delimiter="\t"))


def key(r):
    return r["suite"], r["id"], r["lang"]


def index(rows):
    return {(key(r), r["mode"]): r for r in rows}


def summarize():
    first, second = map(index, [load("results.tsv"), load("repeat.tsv")])
    jev = load("jev.tsv")
    assert len({key(r) for r in jev}) == len(jev) == 140
    assert first.keys() == second.keys() and len(first) == 420
    for k, r in first.items():
        for field in ("file", "symbol", "outcome", "steps", "graph"):
            assert r[field] == second[k][field], (k, field)
        assert r["outcome"] not in ("incomplete", "unavailable")
    for r in jev:
        baseline = first[key(r), "base"]
        assert all(r["base_" + k] == baseline[k] for k in ("file", "symbol"))
    # Post-hoc replay, using the confidence value returned by Choice.
    for r in jev:
        which = "choice" if float(r["confidence"]) >= 0.75 else "base"
        for field in ("file", "symbol"):
            r["gate_" + field] = r[which + "_" + field]
    print(
        "split lang mode n file1 file5 sym1 sym12 mrr12 gains losses p50_ms p95_ms".replace(
            " ", "\t"
        )
    )
    for split, suites in [
        ("original", {"cost", "recall", "modules", "indexing"}),
        ("holdout", {"indexing"}),
        ("paired", {"indexing", "translation"}),
    ]:
        for lang in ["all", "zh", "en"]:
            src = [
                r for r in jev if r["suite"] in suites and lang in ("all", r["lang"])
            ]
            n = len(src)
            for mode in ["base", "laya", "gar", "choice", "blend", "gate"]:
                if mode in ("choice", "blend", "gate"):
                    files = [int(r[mode + "_file"]) for r in src]
                    symbols = [int(r[mode + "_symbol"]) for r in src]
                    ms = [float(r["ms"]) for r in src]
                else:
                    files = [int(first[key(r), mode]["file"]) for r in src]
                    symbols = [int(first[key(r), mode]["symbol"]) for r in src]
                    ms = [
                        float(run[key(r), mode]["ms"])
                        for run in (first, second)
                        for r in src
                    ]
                gains = sum(
                    s == 1 and r["base_symbol"] != "1" for s, r in zip(symbols, src)
                )
                losses = sum(
                    s != 1 and r["base_symbol"] == "1" for s, r in zip(symbols, src)
                )
                print(
                    split,
                    lang,
                    mode,
                    n,
                    files.count(1),
                    n - files.count(0),
                    symbols.count(1),
                    n - symbols.count(0),
                    round(sum(1 / s for s in symbols if s) / n, 4),
                    gains,
                    losses,
                    round(statistics.median(ms), 2),
                    sorted(ms)[math.ceil(0.95 * len(ms)) - 1],
                    sep="\t",
                )


if __name__ == "__main__":
    summarize()
