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
LEXICAL = ("stable", "fading", "balanced")
CONTINUITY = ("balanced", "continuous")
FILES = ("continuous", "files")
FILE_SUITE = (
    "files/cases.tsv",
    24,
    "427c4bf3e61b19f0b058309661d840942ca99a64bd481acedd85396586d56de3",
)


def file_questions():
    cases = partial.questions([*partial.SUITES, FILE_SUITE])
    require(len({c["path"] for c in cases[88:]}) == FILE_SUITE[1], "duplicate new path")
    return cases


def check_file_order(before, after):
    require(before["shortlist"] == after["shortlist"], "shortlist changed")
    for key in ("file", "symbol"):
        require(bool(before[key]) == bool(after[key]), f"{key} membership changed")
    if 0 < before["file"] <= 4:
        require(before["file"] == after["file"], "head file moved")
    require(
        after["file"] in (5, before["file"], before["file"] + 1),
        "unexpected file movement",
    )


def read(path):
    with path.open() as f:
        return [
            {k: v if k == "arm" else int(v) for k, v in r.items()}
            for r in csv.DictReader(f, delimiter="\t")
        ]


def validate(baseline, trial, *, shortlist_only=False):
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
        if shortlist_only:
            # Even at completion, only shortlist order and final hits may change.
            for field in a.keys() - {"shortlist", "symbol", "file"}:
                require(a[field] == b[field], f"pre-shortlist {field} drift: {a}")
        elif b["arm"] == "F":
            require(a == b, "full control drift")


def stats(base, trial, lexical=False):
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
    if lexical:
        pending = [
            (a, b) for a, b in zip(base, trial, strict=True) if not a["embedded"]
        ]
        row.update(
            pending=len(pending),
            pending_hits=sum(bool(b["symbol"]) for _, b in pending),
            pending_gain=sum(not a["symbol"] and bool(b["symbol"]) for a, b in pending),
            pending_loss=sum(bool(a["symbol"]) and not b["symbol"] for a, b in pending),
        )
    return row


def adjacent(rows, axis, edge=None):
    # Compare adjacent budgets on one axis only. Repeated questions stay paired.
    budgets = priority.SMALL | priority.LARGE | priority.LATE
    ordered = sorted(
        (cap, name) for name, (field, cap) in budgets.items() if field == axis
    )
    names = [name for _, name in ordered]
    if edge == "start":
        names = ["tail-start", names[0]]
    elif edge == "finish":
        names = [names[-1], "F"]
    for left, right in itertools.pairwise(names):
        for a, b in zip(rows[left], rows[right], strict=True):
            require(
                a["id"] == b["id"] and a["embedded"] <= b["embedded"],
                "non-monotone trace",
            )
            yield a, b


def transitions(rows, axis):
    return counts([(a, b) for a, b in adjacent(rows, axis) if a["embedded"]])


def counts(pairs):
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


def stages(rows, axis, reference, boundaries=False, files=False):
    def paired(edge=None):
        return list(
            zip(
                adjacent(reference, axis, edge), adjacent(rows, axis, edge), strict=True
            )
        )

    pairs = paired()
    groups = [
        ("pending", [p for p in pairs if not p[1][1]["embedded"]]),
        (
            "added",
            [p for p in pairs if not p[1][0]["embedded"] and p[1][1]["embedded"]],
        ),
        ("visible", [p for p in pairs if p[1][0]["embedded"]]),
        ("all", pairs),
    ]
    if boundaries:
        groups.extend((edge, paired(edge)) for edge in ("start", "finish"))
    for state, group in groups:
        # Only compare movement when both modes return the target at both ends.
        # Zero denotes a miss, so including it would reward losing a hit.
        common = [
            (before, after)
            for before, after in group
            if all(r["symbol"] for r in (*before, *after))
        ]
        row = dict(
            state=state,
            **counts([trial for _, trial in group]),
            common=len(common),
            base_movement=sum(abs(a["symbol"] - b["symbol"]) for (a, b), _ in common),
            trial_movement=sum(abs(a["symbol"] - b["symbol"]) for _, (a, b) in common),
        )
        if boundaries:
            # Preserve repeated losses at distinct budgets. IDs are global
            # across suites here, unlike the suite-local summary columns.
            for name, key, k in (("symbol", "symbol", 12), ("file5", "file", 5)):
                row[name + "_drops"] = (
                    ",".join(
                        f"{b['id']}@{b['arm'].split('-')[-1]}"
                        for _, (a, b) in group
                        if 0 < a[key] <= k and not 0 < b[key] <= k
                    )
                    or "-"
                )
        if files:
            shared = [(a, b) for a, b in group if all(r["file"] for r in (*a, *b))]
            row.update(
                file_common=len(shared),
                base_file_movement=sum(
                    abs(a["file"] - b["file"]) for (a, b), _ in shared
                ),
                trial_file_movement=sum(
                    abs(a["file"] - b["file"]) for _, (a, b) in shared
                ),
            )
        yield row


def by_budget(rows, arm):
    groups = {}
    for r in rows:
        if r["arm"] in ("tail-start", "F"):
            groups.setdefault(r["arm"], []).append(r)
        elif r["arm"].startswith(f"tail-{arm}-"):
            groups.setdefault(r["arm"].split("-")[-1], []).append(r)
    return groups


def summarize(output, modes=MODES):
    costs = read_costs()
    lexical = modes != MODES
    continuity = modes == CONTINUITY
    control_path = output / (modes[0] + ".tsv")
    if continuity:
        base = read(partial.HERE / "lexical/balanced.tsv")
        # Keep the published baseline in one place. Replay also reruns it.
        if control_path.exists():
            require(read(control_path) == base, "balanced control drift")
    else:
        base = read(control_path)
    if modes == LEXICAL:
        require(
            base == read(partial.HERE / "stability/stable.tsv"), "stable control drift"
        )
    elif modes == MODES:
        require(
            [{k: r[k] for k in partial.FIELDS} for r in base]
            == read(REFERENCE / "ranks.tsv"),
            "P1.1 baseline drift",
        )
    suites = [("pero", 0, 40), ("blind", 40, 88)]
    if modes == FILES:
        width = len(file_questions())
        suites.append(("independent", 88, width))
        reference = read(partial.HERE / "continuity/continuous.tsv")
        require(
            [r for r in base if r["id"] <= 88] == reference, "continuous control drift"
        )
        require(
            [(r["arm"], r["id"]) for r in base]
            == [
                (r["arm"], i)
                for r in reference
                if r["id"] == 1
                for i in range(1, width + 1)
            ],
            "unpaired file suite",
        )
    else:
        width = 88
    summary = []
    changes = []
    for mode in modes:
        trial = base if mode == modes[0] else read(output / (mode + ".tsv"))
        validate(base, trial, shortlist_only=continuity or modes == FILES)
        if modes == FILES:
            for before, after in zip(base, trial, strict=True):
                check_file_order(before, after)
        priority.validate_costs(trial, costs, priority.TRIO)
        for i in range(0, len(base), width):
            for suite, start, end in suites:
                part = slice(i + start, i + end)
                summary.append(
                    dict(
                        arm=base[i]["arm"],
                        suite=suite,
                        mode=mode,
                        **stats(base[part], trial[part], lexical),
                    )
                )
        for arm in priority.TRIO:
            for suite, start, end in suites if modes == FILES else [("", 0, width)]:
                budgets = by_budget(trial, arm)
                control = by_budget(base, arm)
                if modes == FILES:
                    for group in (budgets, control):
                        for k in group:
                            group[k] = group[k][start:end]
                for axis in ("tokens", "ms"):
                    measurements = (
                        stages(
                            budgets,
                            axis,
                            control,
                            boundaries=continuity or modes == FILES,
                            files=modes == FILES,
                        )
                        if lexical
                        else [transitions(budgets, axis)]
                    )
                    for m in measurements:
                        if suite:
                            m["suite"] = suite
                        changes.append(dict(arm=arm, mode=mode, axis=axis, **m))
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
    group = parser.add_mutually_exclusive_group()
    group.add_argument(
        "--files",
        action="store_const",
        const=FILES,
        dest="modes",
        help="compare file aggregation on three disjoint Pero suites",
    )
    group.add_argument(
        "--continuity",
        action="store_const",
        const=CONTINUITY,
        dest="modes",
        help="compare balanced and continuous including the switch to full",
    )
    group.add_argument(
        "--lexical",
        action="store_const",
        const=LEXICAL,
        dest="modes",
        help="compare stable, global fade and per-symbol evidence",
    )
    parser.set_defaults(modes=MODES)
    args = parser.parse_args()
    if args.action == "check":
        for name, rows in summarize(args.output, args.modes).items():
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
        for mode in args.modes:
            rows = priority.grade(
                db,
                plans,
                args.jobs,
                fields=FIELDS,
                cases=file_questions() if args.modes == FILES else None,
                env=dict(os.environ, MEMORA_PARTIAL_FUSION=mode),
            )
            priority.write(args.output / (mode + ".tsv"), rows)
    for name, rows in summarize(args.output, args.modes).items():
        priority.write(args.output / name, rows)


if __name__ == "__main__":
    main()
