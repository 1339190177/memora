"""P1.1. Trace production queue orders, then grade identical frozen embeddings."""

import argparse
import csv
import hashlib
import json
import math
import os
import sqlite3
import subprocess
import tempfile
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from pathlib import Path

import partial
from partial import require

# Only the terminal strategies run to exhaustion. The intermediate controls
# trace past both small budgets and enumerate the remainder without inference.
TRIO = ("file", "hybrid", "graph")
ARMS = ("file", "graph", "plain", "round", "changed", "public", "incoming")
SMALL = {
    "3s": ("ms", 3000),
    "20k": ("tokens", 20000),
    "15s": ("ms", 15000),
    "125k": ("tokens", 125000),
}
LARGE = {
    "40s": ("ms", 40000),
    "80s": ("ms", 80000),
    "110s": ("ms", 110000),
    "350k": ("tokens", 350000),
    "700k": ("tokens", 700000),
    "950k": ("tokens", 950000),
}
# Check whether late losses simply move to either side of the original 950k cut.
LATE = {f"{k}k": ("tokens", k * 1000) for k in (900, 1000, 1050)}
EXAMPLES = Path("target/release/examples")


def write(path, rows):
    with path.open("x", newline="") as f:
        writer = csv.DictWriter(f, list(rows[0]), delimiter="\t", lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)


def trace(db, directory, arms=ARMS):
    # Independent, fixed query history. No evaluation labels, questions or
    # predictions are available to this process.
    history = subprocess.check_output(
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
    require(len(history) == 4, "need the pinned Git history")
    for arm in arms:
        with (directory / (arm + ".jsonl")).open("x") as out:
            subprocess.run(
                [
                    EXAMPLES / "priority_trace",
                    db,
                    "2000000" if arm in TRIO else "205000",
                ],
                env=dict(
                    os.environ, MEMORA_INDEX_TAIL="graph" if arm == "incoming" else arm
                ),
                input=json.dumps(history if arm in TRIO else []),
                text=True,
                stdout=out,
                check=True,
            )


def fingerprint(db):
    # Check both physical input IDs and the semantic keys behind them.
    h = hashlib.sha256()
    with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as conn:
        for i, key in conn.execute("""
            SELECT v.id,v.key FROM code_filled d JOIN code_vector v ON v.id=d.input
            ORDER BY d.seq"""):
            h.update(i.to_bytes(8, "little"))
            h.update(key)
    return h.hexdigest()


def universe(db):
    # Count a file once, including aliases of a shared input. A low-reference
    # file has neither an incoming resolved import nor an external caller.
    files = defaultdict(set)
    with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as conn:
        for i, f in conn.execute("""
            SELECT r.input,s.file FROM code_ref r JOIN code_symbol s ON s.id=r.symbol
            JOIN code_filled d ON d.input=r.input WHERE d.seq>(
            SELECT max(seq) FROM code_filled JOIN code_ref USING(input) WHERE module IS NOT NULL)"""):
            files[i].add(f)
        inbound = {
            row[0]
            for row in conn.execute("""
            SELECT target FROM code_import WHERE file!=target
            UNION SELECT t.file FROM code_call c JOIN code_symbol s ON c.caller=s.id
            JOIN code_symbol t ON t.id=c.target WHERE s.file!=t.file""")
        }
    require(files, "empty tail")
    return files, set().union(*files.values()) - inbound


def read_batches(path, files, full):
    rows = [json.loads(line) for line in path.read_text().splitlines()]
    ids = [i for r in rows for i in r["inputs"]]
    require(
        len(ids) == len(files) and set(ids) == files.keys(),
        f"missing/duplicate inputs {path}",
    )
    timed = [r for r in rows if "ms" in r]
    require(timed == rows[: len(timed)] and (not full or timed == rows), path)
    for a, b in zip([{"tokens": 0, "ms": 0}] + timed, timed):
        require(a["tokens"] < b["tokens"] and a["ms"] < b["ms"], path)
    return timed


def cut(batches, field, limit, *, full=False):
    require(
        batches and (full or batches[-1][field] >= limit),
        "trace ended before requested budget",
    )
    # Never credit the in-flight batch or interpolate its partial results.
    return [r for r in batches if r[field] <= limit]


def validate_hybrid(orders):
    # Independent reference merge on actual IDs, across batch boundaries.
    total = len(orders["graph"])
    half = (total + 1) // 2
    graph = iter(orders["graph"])
    file = iter(orders["file"])
    seen = set()
    for i, value in enumerate(orders["hybrid"]):
        use_file = i >= half and (i >= total - total // 4 or (i - half) % 4 < 3)
        source = file if use_file else graph
        expected = next((x for x in source if x not in seen), None)
        require(value == expected, f"unexpected hybrid input at {i}")
        seen.add(value)
    require(len(seen) == total, "incomplete hybrid order")


def budgets_for(arm, arms):
    if arm not in TRIO:
        return SMALL.copy()
    return SMALL | LARGE | (LATE if "hybrid" in arms else {})


def snapshots(db, directory, arms=ARMS):
    files, low = universe(db)
    plans = [("tail-start", [])]
    costs = []
    orders = {}
    for arm in arms:
        batches = read_batches(directory / (arm + ".jsonl"), files, arm in TRIO)
        if "hybrid" in arms:
            orders[arm] = [i for row in batches for i in row["inputs"]]
        first = {}
        for row in batches:
            for i in row["inputs"]:
                for f in files[i]:
                    first.setdefault(f, row["ms"])
        budgets = budgets_for(arm, arms)
        if arm in TRIO:
            budgets["end"] = ("ms", batches[-1]["ms"])
        for label, (field, cap) in budgets.items():
            done = cut(batches, field, cap, full=arm in TRIO)
            last = done[-1] if done else {"ms": 0, "tokens": 0}
            ids = [i for batch in done for i in batch["inputs"]]
            name = f"tail-{arm}-{label}"
            if label != "end":
                plans.append((name, ids))
            waits = sorted(t for f, t in first.items() if f in low and t <= last["ms"])
            costs.append(
                {
                    "arm": name,
                    "tail": len(ids),
                    "ms": round(last["ms"], 2),
                    "tokens": last["tokens"],
                    "low": len(waits),
                    "total_low": len(low),
                    "first_low_p95_ms": round(waits[math.ceil(0.95 * len(low)) - 1], 2)
                    if len(waits) >= math.ceil(0.95 * len(low)) and low
                    else "-",
                    "first_low_max_ms": round(max(waits), 2)
                    if len(waits) == len(low) and low
                    else "-",
                    "first_max_ms": round(max(first.values()), 2)
                    if label == "end"
                    else "-",
                }
            )
    require(
        len({r["tokens"] for r in costs if r["arm"].endswith("-end")}) == 1,
        "full token totals differ",
    )
    if orders:
        validate_hybrid(orders)
    # All orders exhaust exactly the same physical inputs. Grade that mask once.
    return plans + [("F", [])], costs


def grade(db, plans, jobs, *, fields=partial.FIELDS, env=None, cases=None):
    cases = partial.questions() if cases is None else cases
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "plans.json"
        path.write_text(json.dumps(plans))

        def group(i):
            raw = subprocess.check_output(
                [EXAMPLES / "partial_index", db, path],
                input=json.dumps(cases[i::jobs]),
                env=env,
                text=True,
            )
            rows = []
            for line in raw.splitlines():
                row = json.loads(line)
                row["id"] = (row["id"] - 1) * jobs + i + 1
                rows.append({k: row[k] for k in fields})
            return rows

        with ThreadPoolExecutor(jobs) as pool:
            rows = [
                r for group_rows in pool.map(group, range(jobs)) for r in group_rows
            ]
    order = {a: i for i, (a, _) in enumerate(plans)}
    rows.sort(key=lambda r: (order[r["arm"]], r["id"]))
    require(
        [(r["arm"], r["id"]) for r in rows]
        == [(a, i) for a, _ in plans for i in range(1, len(cases) + 1)],
        "incomplete replay",
    )
    return rows


def score(rows, arms=ARMS):
    control = partial.read(partial.HERE / "partial/ranks.tsv")
    require(
        [r for r in rows if r["arm"] == "F"] == [r for r in control if r["arm"] == "F"],
        "full retrieval differs from P0.5",
    )
    groups = defaultdict(list)
    for row in rows:
        groups[row["arm"]].append(row)
    expected = {"F", "tail-start"} | {
        f"tail-{arm}-{label}" for arm in arms for label in budgets_for(arm, arms)
    }
    require(groups.keys() == expected, "missing or unknown snapshot")
    summary = []
    for arm, group in groups.items():
        require([r["id"] for r in group] == list(range(1, 89)), arm)
        for suite, part in [("pero", slice(0, 40)), ("blind", slice(40, 88))]:
            budget = arm.split("-")[-1]
            is_control = arm in ("F", "tail-start")
            refs = {"": "F" if is_control else f"tail-file-{budget}"}
            if "hybrid" in arms:
                refs["vs_graph_"] = "F" if is_control else f"tail-graph-{budget}"
            trial = group[part]
            stats = partial.metrics(trial)
            stats.pop("extra")
            for prefix, reference in refs.items():
                base = groups[reference][part]
                for label, key, k in [("file5", "file", 5), ("symbol12", "symbol", 12)]:
                    plus, minus = partial.changes(base, trial, key, k)
                    stats[prefix + label + "_gain"] = ",".join(map(str, plus)) or "-"
                    stats[prefix + label + "_loss"] = ",".join(map(str, minus)) or "-"
            summary.append(dict(arm=arm, suite=suite, **stats))
    return summary


def validate_costs(rows, costs, arms=ARMS):
    sizes = {}
    for row in rows:
        require(sizes.setdefault(row["arm"], row["inputs"]) == row["inputs"], row)
        for k in ("file", "symbol"):
            require(
                0 <= row[k] <= 12 and 0 <= row[k + "_pre"] <= row["candidates"], row
            )
            require(not row[k] or row[k + "_pre"], row)
    expected = (set(sizes) - {"F", "tail-start"}) | {
        f"tail-{a}-end" for a in arms if a in TRIO
    }
    require(
        len(costs) == len(expected) and {r["arm"] for r in costs} == expected,
        "missing cost",
    )
    require(
        len({r["total_low"] for r in costs}) == 1, "low-reference denominator changed"
    )
    for r in costs:
        name = r["arm"]
        label = name.split("-")[-1]
        require(0 <= int(r["low"]) <= int(r["total_low"]), r)
        end = label == "end"
        require(int(r["tail"]) + sizes["tail-start"] == sizes["F" if end else name], r)
        if end:
            require(int(r["low"]) == int(r["total_low"]), r)
        else:
            field, limit = budgets_for(name.split("-")[1], arms)[label]
            require(0 <= float(r[field]) <= limit, r)
    require(
        len({r["tokens"] for r in costs if r["arm"].endswith("-end")}) == 1,
        "unequal total token counts",
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["trace", "replay", "check"])
    parser.add_argument("output", type=Path)
    parser.add_argument("--directory", type=Path)
    parser.add_argument("--server", type=Path)
    parser.add_argument("--model", type=Path)
    parser.add_argument("--jobs", type=int, choices=range(1, 9), default=4)
    parser.add_argument(
        "--hybrid",
        action="store_true",
        help="compare file, hybrid and graph through exhaustion",
    )
    args = parser.parse_args()
    arms = TRIO if args.hybrid else ARMS
    if args.action == "check":
        with (args.output / "ranks.tsv").open() as f:
            rows = [
                {k: v if k == "arm" else int(v) for k, v in r.items()}
                for r in csv.DictReader(f, delimiter="\t")
            ]
        with (args.output / "costs.tsv").open() as f:
            validate_costs(rows, list(csv.DictReader(f, delimiter="\t")), arms)
        with (args.output / "summary.tsv").open() as f:
            expected = list(csv.DictReader(f, delimiter="\t"))
        require(
            expected == [{k: str(v) for k, v in r.items()} for r in score(rows, arms)],
            "summary mismatch",
        )
        return
    if not all([args.directory, args.server, args.model]):
        parser.error("provide --directory, --server and --model")
    args.directory = args.directory.resolve()
    require(partial.digest(args.model) == partial.SHA, "unexpected model")
    db = partial.verify(args.directory)
    identity = args.output / "bindings.sha256"
    args.output.mkdir(parents=True, exist_ok=True)
    if args.action == "trace":
        with identity.open("x") as f:
            f.write(fingerprint(db))
        with partial.serve(args):
            trace(db, args.output, arms)
    else:
        require(identity.read_text() == fingerprint(db), "different frozen snapshot")
        plans, costs = snapshots(db, args.output, arms)
        with partial.serve(args):
            rows = grade(db, plans, args.jobs)
        validate_costs(rows, costs, arms)
        summary = score(rows, arms)
        write(args.output / "ranks.tsv", rows)
        write(args.output / "summary.tsv", summary)
        write(args.output / "costs.tsv", costs)


if __name__ == "__main__":
    main()
