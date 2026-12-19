"""Verify raw distinct file rankings against the frozen set and report paired outcomes."""

import csv
import hashlib
import json
import math
import statistics
import sys
from collections import Counter
from pathlib import Path

HERE = Path(__file__).resolve().parent
DIGEST = "0cdd48e2b49105135f04f175bb688239b22ecd183153240210ae399fefeadc67"
PILOT = "cb62c84c4b47a1a0cdb093a08a561127b51c946ddcad6eab21b178514b93474d"


def read(path):
    with path.open() as stream:
        return list(csv.DictReader(stream, delimiter="\t"))


def write(path, rows):
    with path.open("w") as stream:
        writer = csv.DictWriter(
            stream, fieldnames=rows[0], delimiter="\t", lineterminator="\n"
        )
        writer.writeheader()
        writer.writerows(rows)


def score(folder):
    path = folder / "cases.tsv"
    assert hashlib.sha256(path.read_bytes()).hexdigest() == (
        PILOT if folder.name == "pilot" else DIGEST
    )
    cases = read(path)
    assert len({q["path"] for q in cases}) == len({q["query"] for q in cases}) == 48
    assert Counter((q["group"], q["lang"]) for q in cases) == {
        (g, l): 6 for g in ("Rust", "JS_TS", "Python", "Go") for l in ("zh", "en")
    }
    if folder.name != "pilot":
        pilot = read(folder / "pilot" / "cases.tsv")
        assert not {r["path"] for r in pilot}.intersection(q["path"] for q in cases)
        assert all(q["query"].endswith(("？", "。", "?")) for q in cases)
    joined = [
        {
            "id": q["id"],
            "group": q["group"],
            "lang": q["lang"],
            "target": q["path"],
            "symbol": q["symbol"],
        }
        for q in cases
    ]
    scores = []
    for provider in (
        ("auggie", "frozen", "integrated")
        if folder.name == "pilot"
        else ("auggie", "integrated")
    ):
        rows = read(folder / f"{provider}.tsv")
        for q, r, pair in zip(cases, rows, joined, strict=True):
            assert r["id"] == q["id"] and r["provider"] == provider
            files = json.loads(r["paths"])
            assert len(set(files)) == len(files) > 0
            rank = files.index(q["path"]) + 1 if q["path"] in files else 0
            assert rank == int(r["file_rank"]) and 0 < float(r["ms"]) < math.inf
            pair[provider] = rank
            pair[provider + "_first"] = files[0]
        for scope in (
            "all",
            "zh",
            "en",
            "Rust",
            "JS_TS",
            "Python",
            "Go",
            *(["complete"] if folder.name == "pilot" else []),
        ):
            subset = [
                (r, p)
                for r, p in zip(rows, joined, strict=True)
                if scope in ("all", p["group"], p["lang"])
                or (
                    scope == "complete"
                    and cases[int(p["id"]) - 1]["query"].endswith(("？", "。", "?"))
                )
            ]
            latency = sorted(float(r["ms"]) for r, _ in subset)
            n = len(subset)
            scores.append(
                dict(
                    provider=provider,
                    scope=scope,
                    n=n,
                    p50_ms=round(statistics.median(latency), 2),
                    p95_ms=latency[math.ceil(0.95 * n) - 1],
                    **{
                        f"file{k}": sum(0 < p[provider] <= k for _, p in subset)
                        for k in (1, 3, 5)
                    },
                    returned=sum(p[provider] > 0 for _, p in subset),
                    symbol12=sum(int(r["symbol12"]) > 0 for r, _ in subset)
                    if provider != "auggie"
                    else "NA",
                )
            )
    write(folder / "scores.tsv", scores)
    write(folder / "pairs.tsv", joined)
    for k in (1, 3, 5):
        print(
            k, Counter((0 < p["integrated"] <= k, 0 < p["auggie"] <= k) for p in joined)
        )


if __name__ == "__main__":
    score(Path(sys.argv[1]) if len(sys.argv) > 1 else HERE)
