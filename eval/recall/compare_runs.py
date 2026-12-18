"""Validate paired results and recalculate file and symbol recall offline."""

import argparse
import csv
import sys
from collections import defaultdict
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "cost"))
from bench import questions
from report import check, rows, save, summary

REPOS = ("entrix", "pero")
MODELS = ("none", "4B", "35B")


def cases(repo, split):
    old = questions(repo)
    if split == "dev":
        return old
    new = questions(repo, HERE / f"{repo}.tsv")
    used = {(r["path"], r["symbol"]) for r in old}
    if (
        len(new) != 20
        or len({r["path"] for r in new}) != 20
        or any((r["path"], r["symbol"]) in used for r in new)
    ):
        raise ValueError(f"Overlapping or incomplete targets in {repo}")
    return new


def configurations(split):
    for engine in ("previous", "current"):
        for model in MODELS:
            yield engine, model
    yield "no-expand", "none"
    yield "no-imports", "none"
    yield "no-files", "none"
    yield "Augment", "mcp"
    if split == "blind":
        yield "no-expand", "35B"  # Post-hoc check, separate from primary comparison.


def collect(folder):
    dev = rows(HERE.parent / "cost/results.tsv")
    aug = rows(HERE.parent / "cost/auggie.tsv")
    result = []
    for split in ("dev", "blind"):
        for repo in REPOS:
            for engine, model in configurations(split):
                if split == "dev" and engine == "previous":
                    batch = [
                        r
                        for r in dev
                        if r["repository"] == repo
                        and r["model"] == model
                        and r["mode"] in ("base", "auto")
                    ]
                elif split == "dev" and engine == "Augment":
                    batch = [r for r in aug if r["group"] == repo]
                else:
                    path = folder / f"{split}-{repo}-{engine}-{model}.tsv"
                    batch = rows(path)
                for r in batch:
                    if engine == "Augment":
                        if r["provider"] != "auggie":
                            continue
                        r = dict(r, model="mcp", mode="mcp", status="-", picked="-")
                    if r["group"] != repo or r["model"] != model:
                        raise ValueError("Run label mismatch")
                    for path in r["files5"].split(","):
                        if not (folder / repo / "source" / path).is_file():
                            raise ValueError(f"Unknown result {path}")
                    result.append(
                        dict(
                            split=split,
                            engine=engine,
                            **{
                                k: r[k]
                                for k in [
                                    "group",
                                    "id",
                                    "model",
                                    "mode",
                                    "status",
                                    "picked",
                                    "file_rank5",
                                    "symbol_rank12",
                                    "ms",
                                    "files5",
                                ]
                            },
                        )
                    )
    return result


def metrics(records):
    stats = summary(records)
    if records[0]["engine"] == "Augment":
        return [*stats[:5], "-", "-", "-", *stats[6:]]
    ranks = [int(r["symbol_rank12"]) for r in records]
    return [*stats[:5], *[sum(0 < r <= k for r in ranks) for k in (8, 12)], *stats[5:]]


def main(folder=HERE, cases=cases, configurations=configurations, collect=collect):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--collect", type=Path, help="replace results.tsv after validating the raw runs"
    )
    args = parser.parse_args()
    records = collect(args.collect) if args.collect else rows(folder / "results.tsv")
    arms = defaultdict(list)
    for r in records:
        arms[r["split"], r["engine"], r["model"], r["group"]].append(r)
    out = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    out.writerow(
        [
            "split",
            "engine",
            "model",
            "repo",
            "n",
            "file1",
            "file3",
            "file5",
            "mrr5",
            "symbol8",
            "symbol12",
            "calls",
            "mean_ms",
            "median_ms",
        ]
    )
    for split in ("dev", "blind"):
        for engine, model in configurations(split):
            combined = []
            for repo in REPOS:
                run = arms[split, engine, model, repo]
                check(repo, run, cases(repo, split))
                if model in ("4B", "35B"):
                    base = arms[split, engine, "none", repo]
                    for r, b in zip(run, base, strict=True):
                        if r["mode"] != "auto" or r["status"] not in (
                            "selected",
                            "confident",
                            "exact",
                            "insufficient",
                        ):
                            raise ValueError("Unexpected fallback")
                        if r["status"] != "selected" and (
                            r["files5"],
                            r["symbol_rank12"],
                        ) != (b["files5"], b["symbol_rank12"]):
                            raise ValueError("A skipped rerank changed retrieval")
                out.writerow([split, engine, model, repo, *metrics(run)])
                combined.extend(run)
            out.writerow([split, engine, model, "both", *metrics(combined)])
    if len(records) != len(REPOS) * 20 * sum(
        len(list(configurations(split))) for split in ("dev", "blind")
    ):
        raise ValueError("Unexpected number of records")
    if args.collect:
        save(folder / "results.tsv", records)


if __name__ == "__main__":
    main()
