"""Paired, rotating CLI trials. One isolated, complete summary index, no body worker."""

import argparse
import csv
import json
import math
import sqlite3
import statistics
import subprocess
import time
from collections import defaultdict
from pathlib import Path

HERE = Path(__file__).resolve().parent
MODES = ["base", "laya", "gar"]
PERO = "bab5d83356144475b18861f72b718d992dbc7770"


def cases():
    for suite in ["cost", "recall", "modules", "indexing"]:
        with (HERE.parent / suite / "pero.tsv").open() as src:
            rows = list(csv.DictReader(src, delimiter="\t"))
        for i, row in enumerate(rows, 1):
            yield suite, i, row
        if suite == "indexing":
            translations = (HERE / "paired.txt").read_text().splitlines()
            for i, (row, q) in enumerate(zip(rows, translations, strict=True), 1):
                yield "translation", i, dict(row, query=q)


def run(base, mode, row):
    start = time.perf_counter()
    data = subprocess.check_output(
        base
        + ["code", row["query"], "--limit", "12"]
        + ([] if mode == "base" else ["--rerank=" + mode]),
        timeout=10,
    )
    resp = json.loads(data)
    ms = round((time.perf_counter() - start) * 1000, 2)
    assert resp["semantic"] and not any(
        resp[k] for k in ("offline", "literal_only", "stale", "history")
    )
    hits = resp["hits"]
    keys = [(h["path"], h["name"], h["start"]) for h in hits]
    paths = list(dict.fromkeys(h["path"] for h in hits))[:5]
    symbol = next(
        (
            i
            for i, (path, name, line) in enumerate(keys, 1)
            if path == row["path"]
            and name.split("::")[-1] == row["symbol"]
            and line == int(row["line"])
        ),
        0,
    )
    meta = resp.get("rerank", {})
    return keys, {
        "file": paths.index(row["path"]) + 1 if row["path"] in paths else 0,
        "symbol": symbol,
        "ms": ms,
        "model_ms": meta.get("model_ms", 0),
        "graph": meta.get("graph", 0),
        "steps": meta.get("steps", 0),
        "outcome": meta.get("outcome", meta.get("status", "base")),
    }


def check(db, root):
    with sqlite3.connect(f"file:{db}?mode=ro", uri=True) as conn:
        actual = conn.execute(
            """SELECT count(r.symbol),count(r.module),count(r.chunk)
             FROM code_ref r JOIN code_vector v ON v.id=r.input JOIN code_scope s ON s.id=r.scope
             WHERE s.project=? AND length(v.vector)=4096""",
            (str(root),),
        ).fetchone()
        assert actual == (40675, 3340, 0), actual
        assert not conn.execute("SELECT count(*) FROM memory").fetchone()[0]


def measure(binary, folder, out, reverse):
    root = folder / "pero"
    db = folder / "index.sqlite"
    assert (
        subprocess.check_output(
            ["git", "-C", root, "rev-parse", "HEAD"], text=True
        ).strip()
        == PERO
    )
    check(db, root)
    base = [binary, "--home", folder, "--db", db, "--project", root]
    for mode in MODES:
        run(base, mode, next(cases())[2])
    queries = list(cases())
    modes = MODES
    if reverse:
        queries.reverse()
        modes = MODES[::-1]
    with out.open("x") as dst:
        for idx, (suite, i, row) in enumerate(queries):
            lang = (
                "zh" if any("\u3400" <= c <= "\u9fff" for c in row["query"]) else "en"
            )
            offset = idx % 3
            pools = {}
            for mode in modes[offset:] + modes[:offset]:
                keys, metrics = run(base, mode, row)
                pools[mode] = keys
                result = dict(suite=suite, id=i, lang=lang, mode=mode, **metrics)
                if idx == 0 and len(pools) == 1:
                    writer = csv.DictWriter(
                        dst,
                        fieldnames=list(result),
                        delimiter="\t",
                        lineterminator="\n",
                    )
                    writer.writeheader()
                writer.writerow(result)
                dst.flush()
            assert sorted(pools["base"]) == sorted(pools["laya"])
    check(db, root)


def summarize(out):
    groups = defaultdict(list)
    with out.open() as src:
        for r in csv.DictReader(src, delimiter="\t"):
            for split in (
                (["original"] if r["suite"] != "translation" else [])
                + (["paired"] if r["suite"] in ("indexing", "translation") else ["dev"])
                + (["holdout"] if r["suite"] == "indexing" else [])
            ):
                for lang in ["all", r["lang"]]:
                    groups[split, lang, r["mode"]].append(r)
    print(
        "split lang mode n file1 file5 symbol1 symbol12 mrr12 p50_ms p95_ms model_p50_ms graph_queries failures".replace(
            " ", "\t"
        )
    )
    for key, rows in sorted(groups.items()):
        n = len(rows)
        ms = sorted(float(r["ms"]) for r in rows)
        files = [int(r["file"]) for r in rows]
        symbols = [int(r["symbol"]) for r in rows]
        print(
            *key,
            n,
            files.count(1),
            n - files.count(0),
            symbols.count(1),
            n - symbols.count(0),
            round(sum(1 / v for v in symbols if v) / n, 4),
            round(statistics.median(ms), 2),
            ms[math.ceil(0.95 * n) - 1],
            statistics.median(int(r["model_ms"]) for r in rows),
            sum(int(r["graph"]) > 0 for r in rows),
            sum(r["outcome"] in ("incomplete", "unavailable") for r in rows),
            sep="\t",
        )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out", type=Path)
    parser.add_argument("--binary", type=Path, default=Path("target/release/memora"))
    parser.add_argument("--fixture", type=Path)
    parser.add_argument("--reverse", action="store_true")
    args = parser.parse_args()
    if args.fixture:
        measure(args.binary.resolve(), args.fixture.resolve(), args.out, args.reverse)
    summarize(args.out)
