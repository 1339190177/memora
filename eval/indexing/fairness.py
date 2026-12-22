"""Paired scheduling experiments. Run from the repository root."""

import argparse
import csv
import json
import math
import os
import subprocess
import sys
from pathlib import Path

import partial
import priority
from partial import require

HERE = Path(__file__).resolve().parent / "fairness"
ARMS = ("file", "round", "changed", "public", "incoming", "graph", "hybrid")
COMMITS = {
    "pero": "bab5d83356144475b18861f72b718d992dbc7770",
    "memora": "2453c5f2d5e1c1c0bd1a68f113b5a4dbdf466f4a",
}


def history(db):
    return subprocess.check_output(
        [
            "git",
            "-C",
            db.parent / "pero",
            "log",
            "--no-merges",
            "--skip=16",
            "-4",
            "--format=%s",
        ],
        text=True,
    ).splitlines()


def live(db, out, repo):
    queries = history(db)
    require(len(queries) == 4, "need full history")
    stride = 32 if repo == "pero" else 4
    for arm in priority.TRIO:
        log = out / f"live-{arm}.jsonl"
        with log.open("x") as dest:
            subprocess.run(
                [priority.EXAMPLES / "priority_trace", db, "2000000", str(stride)],
                input=json.dumps(queries),
                stdout=dest,
                text=True,
                check=True,
                env=dict(os.environ, MEMORA_INDEX_TAIL=arm),
            )
        log.with_suffix(".ok").write_text(partial.digest(log))


def cuts(repo, arm):
    if repo == "pero":
        short = priority.SMALL
        long = {
            k: v
            for k, v in (priority.LARGE | priority.LATE).items()
            if k in {"40s", "80s", "350k", "900k"}
        }
    else:
        short = {
            "1s": ("ms", 1000),
            "5k": ("tokens", 5000),
            "3s": ("ms", 3000),
            "20k": ("tokens", 20000),
        }
        long = {
            "10s": ("ms", 10000),
            "80k": ("tokens", 80000),
            "15s": ("ms", 15000),
            "150k": ("tokens", 150000),
        }
    return short | long if arm in priority.TRIO else short


def coverage(rows, files, low):
    first = {}
    for r in rows:
        for i in r["inputs"]:
            for f in files[i]:
                first.setdefault(f, r["ms"])
    times = [t for f, t in first.items() if f in low]
    return {
        "low": len(times),
        "total_low": len(low),
        "max_low_ms": round(max(times), 2) if times and len(times) == len(low) else "-",
        "max_file_ms": round(max(first.values()), 2)
        if first and len(first) == len(set().union(*files.values()))
        else "-",
    }


def summarize(repo, ranks):
    groups = {}
    for row in ranks:
        groups.setdefault(row["arm"], []).append(row)
    comparisons = []
    for arm in ARMS:
        for label in cuts(repo, arm):
            trial = groups[f"tail-{arm}-{label}"]
            expected = 88 if repo == "pero" else 20
            require(
                [r["id"] for r in trial] == list(range(1, expected + 1)), "unpaired"
            )
            controls = ["file"]
            if arm in ("changed", "public", "incoming", "graph") and label in cuts(
                repo, "round"
            ):
                controls.append(
                    {
                        "changed": "round",
                        "public": "changed",
                        "incoming": "public",
                        "graph": "incoming",
                    }[arm]
                )
            for control in controls:
                base = groups[f"tail-{control}-{label}"]
                row = {"arm": arm, "budget": label, "baseline": control}
                for key, k in (("file", 5), ("symbol", 12)):
                    gain, loss = partial.changes(base, trial, key, k)
                    row[key] = sum(0 < r[key] <= k for r in trial)
                    row[key + "_gain"] = ",".join(map(str, gain)) or "-"
                    row[key + "_loss"] = ",".join(map(str, loss)) or "-"
                comparisons.append(row)
    return comparisons


def budget_cost(done, files, low):
    last = done[-1] if done else {"ms": 0, "tokens": 0}
    return {
        "inputs": sum(len(r["inputs"]) for r in done),
        "ms": round(last["ms"], 3),
        "tokens": last["tokens"],
        **coverage(done, files, low),
    }


def valid_cost(row, key, cap):
    inputs, elapsed, tokens, low = (
        int(row["inputs"]),
        float(row["ms"]),
        int(row["tokens"]),
        int(row["low"]),
    )
    if inputs == 0:
        return (
            elapsed == tokens == low == 0
            and row["max_low_ms"] == row["max_file_ms"] == "-"
        )
    return (
        inputs > 0
        and elapsed > 0
        and tokens > 0
        and 0 <= low <= int(row["total_low"])
        and float(row[key]) <= cap
    )


def grade(db, out, repo):
    files, low = priority.universe(db)
    plans, costs, runs, timings = [], [], [], []
    orders = {}
    for arm in ARMS:
        full = arm in priority.TRIO
        batches = priority.read_batches(out / f"{arm}.jsonl", files, full)
        for label, (field, limit) in cuts(repo, arm).items():
            done = priority.cut(batches, field, limit)
            ids = [i for row in done for i in row["inputs"]]
            plans.append((f"tail-{arm}-{label}", ids))
            costs.append({"arm": arm, "budget": label, **budget_cost(done, files, low)})
        if not full:
            continue
        orders[arm] = [i for r in batches for i in r["inputs"]]
        log = out / f"live-{arm}.jsonl"
        require(
            log.with_suffix(".ok").read_text() == partial.digest(log), "incomplete run"
        )
        rows = priority.read_batches(log, files, True)
        samples = [r["query_ms"] for r in rows if "query_ms" in r]
        require(
            len(samples) == math.ceil(len(rows) / (32 if repo == "pero" else 4)),
            "missed queries",
        )
        timings.extend(
            {"arm": arm, "batch": i, "ms": r["query_ms"]}
            for i, r in enumerate(rows, 1)
            if "query_ms" in r
        )
        ms = rows[-1]["ms"]
        runs.append(
            dict(
                arm=arm,
                inputs=len(files),
                tokens=rows[-1]["tokens"],
                batches=len(rows),
                ms=round(ms, 2),
                per_s=round(len(files) * 1000 / ms, 2),
                queries=len(samples),
                p95_ms=round(sorted(samples)[math.ceil(0.95 * len(samples)) - 1], 2),
                **coverage(rows, files, low),
            )
        )
    priority.validate_hybrid(orders)
    require(len({r["tokens"] for r in runs}) == 1, "token totals differ")
    if repo == "pero":
        cases = partial.questions()
    else:
        with (HERE / "memora.tsv").open() as f:
            cases = [
                dict(r, line=int(r["line"])) for r in csv.DictReader(f, delimiter="\t")
            ]
    ranks = priority.grade(db, plans, 5, cases=cases)
    for name, rows in [
        ("ranks", ranks),
        ("pairs", summarize(repo, ranks)),
        ("costs", costs),
        ("live", runs),
        ("queries", timings),
    ]:
        priority.write(out / (name + ".tsv"), rows)


def decision(repo, pairs, costs, runs, arm):
    """A failed condition rules out switching, even with aggregate gains."""
    blockers = set()
    improved = False
    for label in cuts(repo, arm):
        base, candidate = (pairs[a, label] for a in ("file", arm))
        for k in ("file", "symbol"):
            delta = candidate[k] - base[k]
            improved |= delta > 0
            if delta < 0:
                blockers.add(k + "@" + label)
        a, b = (costs[x, label] for x in ("file", arm))
        if 20 * (int(a["low"]) - int(b["low"])) > int(a["total_low"]):
            blockers.add("low@" + label)
    if not improved:
        blockers.add("no gain")
    for key in ("max_low_ms", "p95_ms", "per_s"):
        v, w = (float(runs[x][key]) for x in ("file", arm))
        passes = w >= 0.9 * v if key == "per_s" else w <= 1.2 * v
        if not passes:
            blockers.add(key)
    return sorted(blockers)


def check(repo, folder):
    def read(name):
        with (folder / (name + ".tsv")).open() as f:
            return list(csv.DictReader(f, delimiter="\t"))

    ranks = [
        {k: v if k == "arm" else int(v) for k, v in row.items()}
        for row in read("ranks")
    ]
    require(
        {r["arm"] for r in ranks}
        == {f"tail-{a}-{b}" for a in ARMS for b in cuts(repo, a)},
        "unexpected ranking arm",
    )
    rows = summarize(repo, ranks)
    require(
        [{k: str(v) for k, v in r.items()} for r in rows] == read("pairs"),
        "paired results differ",
    )
    pairs = {(r["arm"], r["budget"]): r for r in rows if r["baseline"] == "file"}
    cost_rows = read("costs")
    costs = {(r["arm"], r["budget"]): r for r in cost_rows}
    require(len(costs) == len(cost_rows), "duplicate cost")
    require(costs.keys() == pairs.keys(), "missing cost")
    live_rows = read("live")
    runs = {r["arm"]: r for r in live_rows}
    require(len(runs) == len(live_rows), "duplicate live run")
    require(set(runs) == set(priority.TRIO), "missing live run")
    require(
        len({(r["inputs"], r["tokens"], r["total_low"]) for r in runs.values()}) == 1,
        "different workloads",
    )
    queries = read("queries")
    require(all(q["arm"] in runs for q in queries), "unknown query arm")
    for arm, run in runs.items():
        samples = [r for r in queries if r["arm"] == arm]
        stride = 32 if repo == "pero" else 4
        require(
            [int(r["batch"]) for r in samples]
            == list(range(1, int(run["batches"]) + 1, stride)),
            "query cadence",
        )
        p95 = sorted(float(r["ms"]) for r in samples)[
            math.ceil(0.95 * len(samples)) - 1
        ]
        require(
            len(samples) == int(run["queries"])
            and round(p95, 2) == float(run["p95_ms"]),
            "wrong P95",
        )
        require(
            round(int(run["inputs"]) * 1000 / float(run["ms"]), 2)
            == float(run["per_s"]),
            "wrong throughput",
        )
        require(
            run["low"] == run["total_low"]
            and 0 < float(run["max_low_ms"]) <= float(run["ms"]),
            "starved file",
        )
    for (arm, label), cost in costs.items():
        key, cap = cuts(repo, arm)[label]
        require(
            valid_cost(cost, key, cap)
            and cost["total_low"] == runs["file"]["total_low"],
            "invalid budget",
        )
    for arm in ("graph", "hybrid"):
        print(repo, arm, "blockers", decision(repo, pairs, costs, runs, arm))


def main():
    if sys.argv[1:] == ["check"]:
        for repo in COMMITS:
            check(repo, HERE / repo)
        return
    parser = argparse.ArgumentParser()
    parser.add_argument("mode", choices=["live", "trace", "grade"])
    parser.add_argument("repo", choices=COMMITS)
    parser.add_argument("directory", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--server", type=Path, required=True)
    parser.add_argument("--model", type=Path, required=True)
    args = parser.parse_args()
    require(partial.digest(args.model) == partial.SHA, "unexpected model")
    args.directory = args.directory.resolve()
    db = args.directory / "index.sqlite"
    out = args.output
    out.mkdir(exist_ok=True, parents=True)
    rev = subprocess.check_output(
        ["git", "-C", db.parent / "pero", "rev-parse", "HEAD"], text=True
    ).strip()
    require(rev == COMMITS[args.repo], "wrong checkout")
    fingerprint = priority.fingerprint(db)
    stamp = out / "bindings.sha256"
    if stamp.exists():
        require(stamp.read_text().strip() == fingerprint, "changed snapshot")
    else:
        stamp.write_text(fingerprint)
    os.environ["MEMORA_PARTIAL_FUSION"] = "legacy"
    with partial.serve(args):
        if args.mode == "live":
            live(db, out, args.repo)
        elif args.mode == "trace":
            priority.trace(db, out, ARMS)
        else:
            grade(db, out, args.repo)


if __name__ == "__main__":
    main()
