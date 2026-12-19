"""Export ranks and timings, not project roots, source excerpts or logs."""

import argparse
import json
from pathlib import Path

from schedule_report import quantiles, write


def report(raw, out, expanded=False):
    runs, queries, edits, scores = [], [], [], []
    unique = set()
    labels = (
        ("base", "candidates", "ranking", "final")
        if expanded
        else ("base", "exact", "events", "all", "same", "final")
    )
    for label in labels:
        # Optional development run before the Han substring correction.
        if label == "all" and not (raw / "all.jsonl").exists():
            continue
        records = [
            json.loads(line)
            for line in (raw / f"{label}.jsonl").read_text().splitlines()
        ]

        def select(kind, records=records):
            return [
                {k: v for k, v in r.items() if k != "event"}
                for r in records
                if r["event"] == kind
            ]

        (first,) = select("first")
        (state,) = select("ready")
        q = select("query")
        changed = select("edit")
        keys = [(r["mode"], r["suite"], r["id"]) for r in q]
        if len(q) != 240 or len(changed) != 20 or select("brief")[0]["run"] != label:
            raise ValueError(f"Incomplete run {label}")
        if label == "base":
            fixture = select("fixture")
            baseline = keys
            unique = {
                (r["suite"], r["id"])
                for r in q
                if r["mode"] == "name" and r["definitions"] == 1
            }
        elif keys != baseline or select("fixture") != fixture:
            raise ValueError(f"Different fixture or cases in {label}")
        elif expanded or label not in ("all", "final"):
            for key in ("files", "parsed", "symbols", "chunks", "modules"):
                if state[key] != runs[0][key]:
                    raise ValueError(f"{label} did not use the baseline scope")
        observed = quantiles([r["observed"] * 1000 for r in changed])
        settled = quantiles([r["ready"] * 1000 for r in changed])
        runs.append(
            dict(
                build=label,
                first_ms=round(first["seconds"] * 1000, 2),
                fields=first["fields"],
                **state,
                edit_p50=observed[0],
                edit_p95=observed[1],
                settled_p50=settled[0],
                settled_p95=settled[1],
            )
        )
        edits.extend(dict(build=label, **r) for r in changed)
        for r in q:
            r["first_ms"] = round(r["first_ms"], 2)
            r["baseline_unique"] = (
                r["mode"] == "name" and (r["suite"], r["id"]) in unique
            )
            queries.append(dict(build=label, **r))
        cases = {
            mode: [r for r in q if r["mode"] == mode]
            for mode in ("natural", "name", "go")
        }
        cases["unique"] = [r for r in cases["name"] if r["baseline_unique"]]
        cases["ambiguous"] = [r for r in cases["name"] if not r["baseline_unique"]]
        for mode, rows in cases.items():
            p50, p95 = quantiles([r["ms"] for r in rows])
            scores.append(
                {
                    "build": label,
                    "mode": mode,
                    "n": len(rows),
                    "p50": p50,
                    "p95": p95,
                    "file1": sum(r["file"] == 1 for r in rows),
                    "file5": sum(r["file"] > 0 for r in rows),
                    "symbol1": sum(r["symbol"] == 1 for r in rows),
                    "symbol12": sum(r["symbol"] > 0 for r in rows),
                    "semantic": sum(r["semantic"] for r in rows),
                    "expanded": sum(r["expanded"] for r in rows),
                }
            )
    out.mkdir(parents=True, exist_ok=True)
    for name, rows in [
        ("runs", runs),
        ("queries", queries),
        ("edits", edits),
        ("scores", scores),
    ]:
        write(out / f"{name}.tsv", rows)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--raw", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--expanded", action="store_true")
    args = parser.parse_args()
    report(args.raw, args.out, args.expanded)
