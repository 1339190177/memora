"""Run the optional hosted CLI route and both local controls on public Pero."""

import argparse
import csv
import json
import math
import statistics
import subprocess
import time
from collections import Counter
from pathlib import Path

from bench import PERO, cases, check
from jev import ranks


def run(binary, folder, output):
    project = folder / "pero"
    db = folder / "index.sqlite"

    def git(*args):
        return subprocess.check_output(["git", "-C", project, *args]).strip()

    if git("rev-parse", "HEAD") != PERO.encode() or git("status", "--porcelain"):
        raise ValueError("Expected clean public Pero snapshot")
    check(db, project)
    base = [binary, "--home", folder, "--db", db, "--project", project, "code"]
    modes = ["base", "bilingual", "jev"]
    with output.open("x") as f:
        for pos, (suite, i, case) in enumerate(cases()):
            query = case["query"]
            lang = "zh" if any("\u3400" <= c <= "\u9fff" for c in query) else "en"
            for mode in modes[pos % 3 :] + modes[: pos % 3]:
                args = (
                    base
                    + [query, "--limit", "12"]
                    + ([] if mode == "base" else ["--rerank=" + mode])
                )
                start = time.perf_counter()
                result = json.loads(subprocess.check_output(args, timeout=15))
                elapsed = round((time.perf_counter() - start) * 1000, 2)
                assert (
                    result["semantic"]
                    and not result["history"]
                    and not result["stale"]
                    and not result["offline"]
                    and not result["literal_only"]
                )
                hits = result["hits"]
                file, symbol = ranks(hits, range(len(hits)), case)
                info = result.get("rerank", {})
                row = {
                    "suite": suite,
                    "id": i,
                    "lang": lang,
                    "mode": mode,
                    "file": file,
                    "symbol": symbol,
                    "ms": elapsed,
                    "outcome": info.get("status", "base"),
                    "mt": int(info.get("translated", False)),
                    "calls": info.get("calls", 0),
                    "expanded": info.get("expanded", 0),
                    "api_ms": info.get("api_ms", 0),
                    "tokens": info.get("input_tokens", 0),
                    "model": info.get("model") or "-",
                }
                if f.tell() == 0:
                    writer = csv.DictWriter(
                        f, fieldnames=list(row), delimiter="\t", lineterminator="\n"
                    )
                    writer.writeheader()
                writer.writerow(row)
                f.flush()
    check(db, project)


def report(path):
    with path.open() as f:
        data = list(csv.DictReader(f, delimiter="\t"))
    assert len({(r["suite"], r["id"], r["mode"]) for r in data}) == len(data) == 420
    print(
        "split lang mode n file1 file5 symbol1 symbol12 mrr12 mt skipped expanded calls failures p50_ms p95_ms".replace(
            " ", "\t"
        )
    )
    for split, suites in [
        ("original", ("cost", "recall", "modules", "indexing")),
        ("paired", ("indexing", "translation")),
        ("holdout", ("indexing",)),
    ]:
        for lang in ("all", "zh", "en"):
            for mode in ("base", "bilingual", "jev"):
                rows = [
                    r
                    for r in data
                    if r["suite"] in suites
                    and lang in ("all", r["lang"])
                    and r["mode"] == mode
                ]
                n = len(rows)
                status = Counter(r["outcome"] for r in rows)
                times = sorted(float(r["ms"]) for r in rows)
                syms = [int(r["symbol"]) for r in rows]
                files = [int(r["file"]) for r in rows]
                print(
                    split,
                    lang,
                    mode,
                    n,
                    files.count(1),
                    n - files.count(0),
                    syms.count(1),
                    n - syms.count(0),
                    round(sum(1 / x for x in syms if x) / n, 4),
                    sum(int(r["mt"]) for r in rows),
                    status["confident"] + status["exact"],
                    sum(int(r["expanded"]) > 0 for r in rows),
                    sum(int(r["calls"]) for r in rows),
                    sum(
                        status[k]
                        for k in ("timeout", "unavailable", "invalid", "model_changed")
                    ),
                    round(statistics.median(times), 2),
                    times[math.ceil(0.95 * n) - 1],
                    sep="\t",
                )


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("out", type=Path)
    p.add_argument("--fixture", type=Path)
    p.add_argument("--binary", default=Path("target/release/memora"), type=Path)
    a = p.parse_args()
    if a.fixture:
        run(a.binary.resolve(), a.fixture.resolve(), a.out)
    report(a.out)
