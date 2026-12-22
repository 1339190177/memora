"""Replay candidate fusion against the original P1.1 masks, with per-case diagnostics."""

import argparse
import csv
import itertools
import os
from pathlib import Path

import partial
import priority
from partial import require

REFERENCE = partial.HERE / "hybrid"
FIELDS = [*partial.FIELDS, "embedded", "dense", "shortlist"]
MODES = ("legacy", "calibrated", "stable")


def read(path):
    with path.open() as f:
        return [
            {k: v if k == "arm" else int(v) for k, v in r.items()}
            for r in csv.DictReader(f, delimiter="\t")
        ]


def validate(baseline, trial):
    require(len(baseline) == len(trial), "different replay lengths")
    for a, b in zip(baseline, trial):
        for field in ("arm", "id", "inputs", "embedded", "dense"):
            require(a[field] == b[field], f"unpaired {field}: {a}")
        require(b["embedded"] in (0, 1), b)
        require(
            0 <= b["dense"] <= b["candidates"] and (b["embedded"] or not b["dense"]), b
        )
        require(0 <= b["shortlist"] <= b["candidates"], b)
        require(bool(b["shortlist"]) == bool(b["symbol_pre"]), b)
        if b["arm"] == "F":
            require(a == b, "full control drift")


def stats(base, trial):
    row = partial.metrics(trial)
    row.pop("extra")
    for label, key, k in [("file5", "file", 5), ("symbol12", "symbol", 12)]:
        gain, loss = partial.changes(base, trial, key, k)
        row[label + "_gain"] = ",".join(map(str, gain)) or "-"
        row[label + "_loss"] = ",".join(map(str, loss)) or "-"
    present = [r for r in trial if r["embedded"]]
    missing = [r for r in present if not r["symbol"]]
    row.update(
        embedded=len(present),
        missed=len(missing),
        dense12_missed=sum(0 < r["dense"] <= 12 for r in missing),
        fused12_missed=sum(0 < r["symbol_pre"] <= 12 for r in missing),
    )
    return row


def transitions(rows, axis):
    # Compare adjacent budgets on one axis only. Both endpoints must
    # already expose the target embedding. Repeated questions stay paired.
    budgets = priority.SMALL | priority.LARGE | priority.LATE
    ordered = sorted(
        (cap, name) for name, (field, cap) in budgets.items() if field == axis
    )
    pairs = []
    for (_, left), (_, right) in itertools.pairwise(ordered):
        for a, b in zip(rows[left], rows[right], strict=True):
            require(
                a["id"] == b["id"] and a["embedded"] <= b["embedded"],
                "non-monotone trace",
            )
            if a["embedded"]:
                pairs.append((a, b))
    return {
        "pairs": len(pairs),
        "losses": sum(bool(a["symbol"]) and not b["symbol"] for a, b in pairs),
        "gains": sum(not a["symbol"] and bool(b["symbol"]) for a, b in pairs),
        "file5_losses": sum(
            0 < a["file"] <= 5 and not 0 < b["file"] <= 5 for a, b in pairs
        ),
        "file5_gains": sum(
            not 0 < a["file"] <= 5 and 0 < b["file"] <= 5 for a, b in pairs
        ),
    }


def summarize(output):
    reference = read(REFERENCE / "ranks.tsv")
    costs = read_costs()
    base = read(output / "legacy.tsv")
    require(
        [{k: r[k] for k in partial.FIELDS} for r in base] == reference,
        "P1.1 baseline drift",
    )
    summary = []
    changes = []
    for mode in MODES:
        trial = read(output / (mode + ".tsv"))
        validate(base, trial)
        priority.validate_costs(trial, costs, priority.TRIO)
        for i in range(0, len(base), 88):
            for suite, part in (
                ("pero", slice(i, i + 40)),
                ("blind", slice(i + 40, i + 88)),
            ):
                summary.append(
                    dict(
                        arm=base[i]["arm"],
                        suite=suite,
                        mode=mode,
                        **stats(base[part], trial[part]),
                    )
                )
        for arm in priority.TRIO:
            by_budget = {}
            for r in trial:
                if r["arm"].startswith(f"tail-{arm}-"):
                    by_budget.setdefault(r["arm"].split("-")[-1], []).append(r)
            for axis in ("tokens", "ms"):
                changes.append(
                    dict(arm=arm, mode=mode, axis=axis, **transitions(by_budget, axis))
                )
    return {"summary.tsv": summary, "transitions.tsv": changes}


def read_costs():
    with (REFERENCE / "costs.tsv").open() as f:
        return list(csv.DictReader(f, delimiter="\t"))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["replay", "check"])
    parser.add_argument("output", type=Path)
    parser.add_argument("--traces", type=Path)
    parser.add_argument("--directory", type=Path)
    parser.add_argument("--server", type=Path)
    parser.add_argument("--model", type=Path)
    parser.add_argument("--jobs", type=int, choices=range(1, 9), default=6)
    args = parser.parse_args()
    if args.action == "check":
        for name, rows in summarize(args.output).items():
            expected = [{k: str(v) for k, v in row.items()} for row in rows]
            with (args.output / name).open() as f:
                require(
                    list(csv.DictReader(f, delimiter="\t")) == expected, f"{name} drift"
                )
        return
    if not all((args.traces, args.directory, args.server, args.model)):
        parser.error("provide --traces, --directory, --server and --model")
    args.directory = args.directory.resolve()
    db = partial.verify(args.directory)
    require(partial.digest(args.model) == partial.SHA, "unexpected model")
    require(
        priority.fingerprint(db) == (args.traces / "bindings.sha256").read_text(),
        "snapshot mismatch",
    )
    plans, costs = priority.snapshots(db, args.traces, priority.TRIO)
    require(
        [{k: str(v) for k, v in row.items()} for row in costs] == read_costs(),
        "budget drift",
    )
    args.output.mkdir(parents=True, exist_ok=False)
    with partial.serve(args):
        for mode in MODES:
            rows = priority.grade(
                db,
                plans,
                args.jobs,
                fields=FIELDS,
                env=dict(os.environ, MEMORA_PARTIAL_FUSION=mode),
            )
            priority.write(args.output / (mode + ".tsv"), rows)
    for name, rows in summarize(args.output).items():
        priority.write(args.output / name, rows)


if __name__ == "__main__":
    main()
