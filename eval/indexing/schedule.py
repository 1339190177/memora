"""Balanced, coverage-triggered load on the actual loopback workbench."""

import argparse
import csv
import os
import subprocess
import tempfile
from pathlib import Path
from time import perf_counter, sleep

from automatic import SUITES, coverage, ready
from bench import elapsed, event, prepare, workbench

N = 40675
STAGES = (0, 25, 50, 80)
LINKED = 101  # separate post-restore workload, never a coverage percentage


def groups():
    blocks = [[] for _ in STAGES]
    for suite in (*SUITES, "indexing"):
        with (Path(__file__).resolve().parents[1] / suite / "pero.tsv").open() as f:
            for i, q in enumerate(csv.DictReader(f, delimiter="\t")):
                blocks[i % 4].append((suite, i + 1, q))
    assert all(len(b) == 25 for b in blocks)
    return blocks


def ranks(result, q):
    hits = result["hits"]
    files = list(dict.fromkeys(h["path"] for h in hits))[:5]
    file = files.index(q["path"]) + 1 if q["path"] in files else 0
    symbol = next(
        (
            j
            for j, h in enumerate(hits, 1)
            if h["path"] == q["path"]
            and h["name"].split("::")[-1] == q["symbol"]
            and h["start"] == int(q["line"])
        ),
        0,
    )
    return file, symbol


def burst(api, start, block, stage, bilingual=False):
    anchor = perf_counter()
    for i, (suite, index, q) in enumerate(block):
        deadline = anchor + i * 0.260
        sleep(max(0, deadline - perf_counter()))
        s = api()
        before = perf_counter()
        result = api(
            "code_search",
            query=q["query"],
            limit=12,
            **({"bilingual": True} if bilingual else {}),
        )
        ms = (perf_counter() - before) * 1000
        if (
            result["stale"]
            or result["offline"]
            or not result["semantic"]
            or result["literal_only"]
        ):
            raise RuntimeError("Unexpected fallback")
        file, symbol = ranks(result, q)
        extra = {}
        if bilingual:
            final = (
                api("code_expand", ticket=result["ticket"])
                if "ticket" in result
                else {}
            )
            duration = (perf_counter() - before) * 1000 if "ticket" in result else ms
            expanded = final.get("expanded", False)
            if (
                expanded
                and result["hits"]
                and final["hits"][0]["path"] != result["hits"][0]["path"]
            ):
                raise RuntimeError("Original winner displaced")
            final_file, final_symbol = ranks(final if expanded else result, q)
            extra = {
                "final_ms": round(duration, 2),
                "ticket": "ticket" in result,
                "expanded": expanded,
                "final_file": final_file,
                "final_symbol": final_symbol,
            }
        event(
            "query",
            stage=stage,
            suite=suite,
            id=index,
            seconds=round(before - start, 4),
            late_ms=round((before - deadline) * 1000, 2),
            ms=round(ms, 2),
            symbols=s["symbol_vectors"],
            bodies=s["chunk_vectors"],
            file=file,
            symbol=symbol,
            **extra,
        )


def run(args, folder):
    blocks = groups()
    root, db, base = prepare(args, folder)
    event("policy", policy=args.policy, rotation=args.rotation)
    os.environ["MEMORA_INDEX_PROFILE"] = "1"
    os.environ["MEMORA_INDEX_ROUTE"] = args.policy
    os.environ["MEMORA_INDEX_MATRIX"] = "1"
    os.environ.pop("MEMORA_INDEX_CPU_THREADS", None)
    with workbench(base, args.server, "load") as (start, api):
        for i, stage in enumerate(STAGES if args.policy != "idle" else (0,)):
            while True:
                s = api()
                if (
                    s["phase"]
                    in (
                        "failed",
                        "retry",
                        "model_paused",
                        "unavailable",
                        "custom_port",
                        "waiting_model",
                    )
                    or elapsed(start) > 600
                ):
                    raise RuntimeError(s)
                if s["symbol_vectors"] >= max(1, N * stage / 100):
                    break
                sleep(0.02)
            event(
                "stage",
                stage=stage,
                seconds=elapsed(start),
                symbols=s["symbol_vectors"],
            )
            if args.policy != "idle":
                burst(
                    api, start, blocks[(args.rotation + i) % 4], stage, args.bilingual
                )
        s = ready(api, timeout=600)
        duration = elapsed(start)
        counts = coverage(db, root)
        if (
            counts[3] != s["primary_vectors"] + s["cpu_vectors"]
            or s["pending_chunks"]
            or counts[2] != s["chunk_vectors"]
        ):
            raise RuntimeError((s, counts))
        event(
            "ready",
            seconds=duration,
            primary=s["primary_vectors"],
            cpu=s["cpu_vectors"],
            bodies=counts[2],
            unique=counts[3],
            vps=round(counts[3] / duration, 2),
        )
        if args.policy != "idle":
            burst(api, start, blocks[args.rotation], 100, args.bilingual)
            if args.worktrees:
                from reuse import check

                linked = check(api, db, root, blocks)
                extra = []
                for i in range(1, args.linked_trees):
                    path = root.parent / f"sibling{i}"
                    subprocess.run(
                        [
                            "git",
                            "-c",
                            "core.hooksPath=/dev/null",
                            "worktree",
                            "add",
                            "-q",
                            "--detach",
                            path,
                            "HEAD",
                        ],
                        cwd=root,
                        check=True,
                    )
                    extra.append(api("open_folder", path=str(path))["id"])
                    ready(lambda project=extra[-1]: api(project_id=project), timeout=60)
                event("worktrees", count=1 + args.linked_trees, extra=len(extra))
                # One complete, independent replay after all timed lifecycle
                # checks. Explicitly pass the sibling scope on every request.
                if args.rotation == 3 and args.bilingual:

                    def sibling(*ops, **params):
                        return api(*ops, project_id=linked, **params)

                    for block in blocks:
                        burst(sibling, start, block, LINKED, True)
                    event("linked_done", queries=sum(map(len, blocks)))


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    for flag in ("source", "binary", "server", "model"):
        p.add_argument(
            "--" + flag, type=lambda x: Path(x).resolve(strict=True), required=True
        )
    p.add_argument("--policy", choices=("idle", "fixed", "adaptive"), required=True)
    p.add_argument("--rotation", type=int, choices=range(4), default=0)
    p.add_argument(
        "--bilingual",
        action="store_true",
        help="Also collect final results from the optional local CPU translator",
    )
    p.add_argument(
        "--worktrees",
        action="store_true",
        help="Run post-burst linked worktree and edit checks",
    )
    p.add_argument(
        "--linked-trees",
        type=int,
        choices=(1, 2, 4),
        default=1,
        help="Open this many same-commit worktrees after the main burst",
    )
    args = p.parse_args()
    with tempfile.TemporaryDirectory(prefix="memora-route-") as tmp:
        run(args, Path(tmp).resolve())
