"""Replay frozen summary inputs with real inference and score outside the scheduler."""

import argparse
import csv
import json
import math
import os
import sqlite3
import subprocess
from contextlib import closing
from pathlib import Path

import partial
import priority
from partial import require

HERE = partial.HERE / "selective"
REPOS = {
    "gpui": ("e97fe438129c5e4ccab504f2e6fafd9a4e396bba", "selective/gpui.tsv"),
    "memora": ("2453c5f2d5e1c1c0bd1a68f113b5a4dbdf466f4a", "fairness/memora.tsv"),
    "pero": ("bab5d83356144475b18861f72b718d992dbc7770", None),
}
ARMS = ("full", "cut", "online")


def read(path):
    with path.open() as f:
        return list(csv.DictReader(f, delimiter="\t"))


def questions(repo):
    for line in (HERE / "fixtures.sha256").read_text().splitlines():
        sha, path = line.split()
        require(partial.digest(partial.HERE.parents[1] / path) == sha, path)
    source = REPOS[repo][1]
    return read(partial.HERE / source) if source else partial.questions()


def labels(db, cases, prefix):
    inbound = {
        r[0]
        for r in db.execute("""
        SELECT target FROM code_import WHERE file!=target
        UNION SELECT t.file FROM code_call c JOIN code_symbol s ON c.caller=s.id
        JOIN code_symbol t ON t.id=c.target WHERE s.file!=t.file""")
    }
    visible = {
        row[0]
        for row in db.execute(
            "SELECT input FROM code_filled ORDER BY seq LIMIT ?", (prefix,)
        )
    }
    result = []
    for c in cases:
        symbols = [
            (f, i)
            for f, i, name in db.execute(
                """
            SELECT f.id,r.input,s.name FROM code_symbol s JOIN code_file f ON f.id=s.file
            JOIN code_ref r ON r.symbol=s.id WHERE f.path=? AND s.first_line=?""",
                (c["path"], int(c["line"])),
            )
            if name.split("::")[-1] == c["symbol"]
        ]
        require(symbols, c)
        result.append(
            (
                "kept" if any(i in visible for _, i in symbols) else "deferred",
                "low" if symbols[0][0] not in inbound else "other",
            )
        )
    return result


def rank(hits, c):
    paths = list(dict.fromkeys(h[0] for h in hits))
    file = paths.index(c["path"]) + 1 if c["path"] in paths else 0
    symbol = next(
        (
            j
            for j, (p, s, l) in enumerate(hits, 1)
            if p == c["path"]
            and s.split("::")[-1] == c["symbol"]
            and l == int(c["line"])
        ),
        0,
    )
    return file, symbol


def grade(db, cases, raw, out):
    build, *runs = map(json.loads, raw.read_text().splitlines())
    with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as conn:
        strata = labels(conn, cases, build["prefix"]["inputs"])
        require(
            conn.execute("SELECT count(*) FROM code_filled").fetchone()[0]
            == build["prefix"]["inputs"] + build["tail"]["inputs"],
            "incomplete build",
        )
    stages = []
    for name in ("prefix", "tail"):
        stages.append(
            {
                "part": name,
                **build[name],
                "ms": build[name + "_ms"],
                "rows": build["covered"]
                if name == "prefix"
                else build["symbols"] - build["covered"],
            }
        )
    rows = []
    for r in runs:
        i = r["id"] - 1
        file, symbol = rank(r["hits"], cases[i])
        rows.append(
            {
                "arm": r["arm"],
                "id": i + 1,
                "tier": strata[i][0],
                "refs": strata[i][1],
                "file": file,
                "symbol": symbol,
                **{k: r[k] for k in ("ms", "setup_ms", "wait_ms", "reused")},
                **{
                    part + "_" + k: v
                    for part in ("demand", "query")
                    for k, v in r[part].items()
                },
            }
        )
    summary, pairs = score(rows, stages, len(cases))
    for name, table in [
        ("build", stages),
        ("queries", rows),
        ("summary", summary),
        ("pairs", pairs),
    ]:
        priority.write(out / (name + ".tsv"), table)
    (out / "bindings.sha256").write_text(priority.fingerprint(db) + "\n")


def p95(values):
    return sorted(values)[math.ceil(0.95 * len(values)) - 1]


def score(rows, stages, n):
    require(
        [(r["arm"], r["id"]) for r in rows]
        == [(a, i + 1) for a in ARMS for i in range(n)],
        "unpaired questions",
    )
    prefix, tail = stages
    require(prefix["rows"] >= 9 * tail["rows"] > 0, "invalid 90% split")
    full = rows[:n]
    summary, pairs = [], []
    for arm in ARMS:
        trial = [r for r in rows if r["arm"] == arm]
        require(
            [(r["tier"], r["refs"]) for r in full]
            == [(r["tier"], r["refs"]) for r in trial],
            "stratum changed",
        )
        build = stages if arm == "full" else [prefix]

        def total(k, trial=trial):
            return sum(r[k] for r in trial)

        added = total("demand_inputs")
        require(
            0 <= added <= tail["inputs"] and (arm == "online" or added == 0),
            "invalid backfill",
        )
        require(
            all(r["ms"] >= r["wait_ms"] >= r["demand_infer_ms"] >= 0 for r in trial),
            "invalid timing",
        )
        require(all(r["query_inputs"] >= 1 for r in trial), "missing query encoding")
        paid = 0
        for r in trial:
            require(
                0 <= r["reused"] <= paid and 0 <= r["demand_inputs"] <= 256,
                "invalid reuse",
            )
            require(0 <= r["file"] <= 12 and 0 <= r["symbol"] <= 12, "invalid rank")
            paid += r["demand_inputs"]
        blockers = []
        for tier in ("all", "kept", "deferred", "low", "other"):
            ids = [
                i for i, r in enumerate(full) if tier in ("all", r["tier"], r["refs"])
            ]
            line = {"arm": arm, "group": tier, "n": len(ids)}
            for key, k in (("file", 5), ("symbol", 12)):

                def hit(data, ids=ids, key=key, k=k):
                    return {i + 1 for i in ids if 0 < data[i][key] <= k}

                a, b = hit(full), hit(trial)
                line[key] = len(b)
                line[key + "_gain"] = ",".join(map(str, sorted(b - a))) or "-"
                line[key + "_loss"] = ",".join(map(str, sorted(a - b))) or "-"
                if (
                    arm != "full"
                    and ids
                    and tier in ("deferred", "low", "all")
                    and (len(a) - len(b)) * 100 > (len(ids) if tier == "all" else 0)
                ):
                    blockers.append(key + "@" + tier)
            if not ids and tier in ("deferred", "low") and arm != "full":
                blockers.append("empty@" + tier)
            pairs.append(line)
        tokens = (
            sum(s["tokens"] for s in build)
            + total("demand_tokens")
            + total("query_tokens")
        )
        elapsed = sum(s["ms"] for s in build) + total("setup_ms") + total("ms")
        latency = p95([r["ms"] for r in trial])
        if arm == "full":
            base_tokens, base_ms, base_p95 = tokens, elapsed, latency
        else:
            if tokens * 100 > base_tokens * 95:
                blockers.append("tokens")
            if elapsed > base_ms:
                blockers.append("wall")
            if latency > 1.2 * base_p95:
                blockers.append("p95")
        summary.append(
            {
                "arm": arm,
                "inputs": sum(s["inputs"] for s in build) + added,
                "added": added,
                "reused": total("reused"),
                "wait_ms": round(total("wait_ms"), 2),
                "fill_infer_ms": round(total("demand_infer_ms"), 2),
                "infer_ms": round(
                    sum(s["infer_ms"] for s in build)
                    + total("demand_infer_ms")
                    + total("query_infer_ms"),
                    2,
                ),
                "p95_ms": round(latency, 2),
                "tokens": tokens,
                "total_ms": round(elapsed, 2),
                "blockers": ",".join(blockers) or "-",
            }
        )
    return summary, pairs


def check(repo, folder):
    def numeric(name):
        return [
            {
                k: v
                if k in ("arm", "tier", "refs", "part")
                else float(v)
                if k.endswith("ms")
                else int(v)
                for k, v in r.items()
            }
            for r in read(folder / (name + ".tsv"))
        ]

    summary, pairs = score(numeric("queries"), numeric("build"), len(questions(repo)))
    for name, expected in [("summary", summary), ("pairs", pairs)]:
        require(
            read(folder / (name + ".tsv"))
            == [{k: str(v) for k, v in r.items()} for r in expected],
            name,
        )
    print(repo, [(s["arm"], s["blockers"]) for s in summary])


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("repo", choices=[*REPOS, "check"])
    parser.add_argument("--directory", type=Path)
    parser.add_argument("--server", type=Path)
    parser.add_argument("--model", type=Path)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    if args.repo == "check":
        for repo in REPOS:
            check(repo, HERE / repo)
        return
    require(
        all([args.directory, args.server, args.model, args.out]),
        "need directory, server, model and out",
    )
    require(partial.digest(args.model) == partial.SHA, "model mismatch")
    args.directory = args.directory.resolve()
    root = args.directory / "pero"
    require(
        subprocess.check_output(
            ["git", "-C", root, "rev-parse", "HEAD"], text=True
        ).strip()
        == REPOS[args.repo][0],
        "checkout mismatch",
    )
    db = args.directory / "index.sqlite"
    args.out.mkdir(parents=True, exist_ok=False)
    raw = args.out / "raw.jsonl"
    cases = questions(args.repo)
    with partial.serve(args), raw.open("x") as dest:
        subprocess.run(
            [priority.EXAMPLES / "selective", db],
            input=json.dumps([r["query"] for r in cases]),
            stdout=dest,
            check=True,
            text=True,
            env=dict(
                os.environ, MEMORA_PARTIAL_FUSION="legacy", MEMORA_INDEX_TAIL="file"
            ),
        )
    grade(db, cases, raw, args.out)
    check(args.repo, args.out)


if __name__ == "__main__":
    main()
