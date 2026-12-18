"""Pair bilingual workbench runs with the earlier adaptive rotations."""

import argparse
from pathlib import Path

from schedule import STAGES, groups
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


def report(old, new, out):
    lang = {
        (suite, i): "zh"
        if any("\u3400" <= ch <= "\u9fff" for ch in q["query"])
        else "en"
        for block in groups()
        for suite, i, q in block
    }

    def key(q):
        return (q["rotation"], q["stage"], q["suite"], q["id"])

    times = []
    results = {}
    for label, paths in [("before", old), ("first", new)]:
        rows = []
        for path in paths:
            t, qs = load(path)
            assert t["policy"] == "adaptive"
            times.append(dict(build=label, **t))
            for q in qs:
                q["language"] = lang[q["suite"], q["id"]]
                q["split"] = "holdout" if q["suite"] == "indexing" else "previous"
                rows.append(q)
        results[label] = sorted(rows, key=key)
    assert list(map(key, results["before"])) == list(map(key, results["first"]))
    assert len(set(map(key, results["first"]))) == 500
    out.mkdir(parents=True, exist_ok=True)
    write(out / "runs.tsv", times)
    write(out / "queries.tsv", results["first"])
    scores = []
    for stage in [*STAGES, "building", 100]:
        for split in ["all", "previous", "holdout"]:
            for language in ["all", "zh", "en"]:
                for view in ["before", "first", "final"]:
                    rows = [
                        r
                        for r in results["before" if view == "before" else "first"]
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
                            stage=stage,
                            split=split,
                            language=language,
                            view=view,
                            **score(rows, "final_" if view == "final" else ""),
                        )
                    )
    write(out / "scores.tsv", scores)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--before", type=Path, nargs=4, required=True)
    p.add_argument("--after", type=Path, nargs=4, required=True)
    p.add_argument("--out", type=Path, required=True)
    a = p.parse_args()
    report(a.before, a.after, a.out)
