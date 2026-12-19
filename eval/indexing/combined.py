"""Pair bilingual workbench runs with the earlier adaptive rotations."""

import argparse
import json
from pathlib import Path

from profile_trace import read
from schedule import LINKED, STAGES, groups
from schedule_report import load, quantiles, write


def score(rows, prefix):
    p50, p95 = quantiles([r[prefix + "ms"] for r in rows])
    return {
        "n": len(rows),
        "p50": p50,
        "p95": p95,
        "file1": sum(r[prefix + "file"] == 1 for r in rows),
        "file5": sum(bool(r[prefix + "file"]) for r in rows),
        "symbol12": sum(bool(r[prefix + "symbol"]) for r in rows),
        "cpu": sum(r["device"] == "cpu" for r in rows),
        "fallback": sum(r["device"] == "fallback" for r in rows),
        "tickets": sum(r.get("ticket", False) for r in rows),
        "expanded": sum(r.get("expanded", False) for r in rows),
        "median_coverage": quantiles([r["coverage"] for r in rows])[0],
    }


def lifecycle(data, label, run, phases, reach):
    for row in data:
        event = row["event"]
        if event == "reach":
            reach.append(
                {
                    "build": label,
                    "rotation": run,
                    **{k: v for k, v in row.items() if k != "event"},
                }
            )
        if event not in {
            "probe",
            "ready",
            "linked",
            "edit",
            "ignored",
            "restore33",
            "edit33",
        }:
            continue
        keys = (
            "seconds",
            "query_ms",
            "files",
            "updated",
            "reused",
            "parsed",
            "blob_hits",
            "removed",
            "symbols",
            "cache_hits",
            "primary_vectors",
            "cpu_vectors",
            "chunk_vectors",
        )
        phases.append(
            {
                "build": label,
                "rotation": run,
                "step": row.get("kind", row.get("run", event)),
                **{key: row.get(key, "NA") for key in keys},
            }
        )


def report(old, new, out, cold=None):
    lang = {
        (suite, i): "zh"
        if any("\u3400" <= ch <= "\u9fff" for ch in q["query"])
        else "en"
        for block in groups()
        for suite, i, q in block
    }

    def key(q):
        return (q["rotation"], q["stage"], q["suite"], q["id"])

    phases = []
    reach = []
    if cold:
        for label, path in zip(["before", "after"], cold, strict=True):
            data = list(map(json.loads, path.read_text().splitlines()))
            assert data[-1]["event"] == "checks" and all(data[-1].values())
            lifecycle(data, label, "cold", phases, reach)
    spans = {}
    times = []
    results = {}
    for label, paths in [("before", old), ("first", new)]:
        rows = []
        for path in paths:
            t, qs = load(path)
            assert t["policy"] == "adaptive"
            build = "after" if label == "first" else "before"
            times.append({"build": build, **t})
            with path.with_suffix(".trace").open() as trace:
                for span in read(trace):
                    if span.stage in {
                        "search.definitions",
                        "search.passages",
                        "search.visible",
                        "query.expand",
                        "search.results",
                        "dense.scan",
                        "matrix.dot",
                    }:
                        spans.setdefault((build, span.stage), []).append(span.us / 1000)
            if cold:
                data = list(map(json.loads, path.read_text().splitlines()))
                assert data[-1]["event"] in ("restore33", "linked_done")
                lifecycle(data, build, t["rotation"], phases, reach)
            for q in qs:
                q["language"] = lang[q["suite"], q["id"]]
                q["split"] = "holdout" if q["suite"] == "indexing" else "previous"
                rows.append(q)
        results[label] = sorted(rows, key=key)
    assert list(map(key, results["before"])) == list(map(key, results["first"]))
    stages = [*STAGES, 100]
    if any(r["stage"] == LINKED for r in results["first"]):
        stages.append(LINKED)
    assert len(set(map(key, results["first"]))) == 100 * len(stages)
    views = ["before", "first", "final"]
    if "final_ms" in results["before"][0]:
        views.insert(1, "before_final")
    out.mkdir(parents=True, exist_ok=True)
    write(out / "runs.tsv", times)
    profile = []
    for (build, phase), values in sorted(spans.items()):
        p50, p95 = quantiles(values)
        profile.append(
            {
                "build": build,
                "phase": phase,
                "n": len(values),
                "p50_ms": p50,
                "p95_ms": p95,
            }
        )
    write(out / "spans.tsv", profile)
    write(out / "queries.tsv", results["first"])
    write(out / "before.tsv", results["before"])
    if cold:
        write(out / "lifecycle.tsv", phases)
        write(out / "reach.tsv", reach)
    for view, records in results.items():
        for stage in stages:
            assert {
                (r["suite"], r["id"]) for r in records if r["stage"] == stage
            } == set(lang)
        if "expanded" in records[0]:
            assert all(
                r["expanded"]
                or (r["file"], r["symbol"]) == (r["final_file"], r["final_symbol"])
                for r in records
            )
    scores = []
    for stage in [*STAGES, "building", *stages[len(STAGES) :]]:
        for split in ["all", "previous", "holdout"]:
            for language in ["all", "zh", "en"]:
                for view in views:
                    rows = [
                        r
                        for r in results[
                            "before" if view.startswith("before") else "first"
                        ]
                        if (
                            stage == r["stage"]
                            or (stage == "building" and r["stage"] < 100)
                        )
                        and split in ("all", r["split"])
                        and language in ("all", r["language"])
                    ]
                    if not rows:
                        continue
                    scores.append(
                        dict(
                            stage="linked" if stage == LINKED else stage,
                            split=split,
                            language=language,
                            view=view,
                            **score(rows, "final_" if view.endswith("final") else ""),
                        )
                    )
    write(out / "scores.tsv", scores)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--before", type=Path, nargs=4, required=True)
    p.add_argument("--after", type=Path, nargs=4, required=True)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--cold", type=Path, nargs=2, metavar=("BEFORE", "AFTER"))
    a = p.parse_args()
    report(a.before, a.after, a.out, a.cold)
