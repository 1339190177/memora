"""Exercise the production workbench, its owned models and unchanged CLI.

The only inputs are a local public Pero copy, the model and the executables.
No personal database, developer worktree or hosted retrieval service is used.
"""

import csv
import json
import math
import os
import sqlite3
import statistics
import subprocess
from contextlib import closing
from pathlib import Path
from time import perf_counter, sleep

from bench import (
    FILE,
    MODEL,
    PERO,
    device_utilization,
    elapsed,
    event,
    index_complete,
    prepare,
    workbench,
)

SUITES = ("cost", "recall", "modules")


def query(base, text, lexical=False, limit=12, refine=False):
    start = perf_counter()
    flags = ["--lexical"] if lexical else []
    if refine:
        flags.append("--refine")
    output = subprocess.check_output(
        base + ["code", text, "--limit", str(limit), *flags], timeout=30
    )
    result = json.loads(output)
    if result["offline"] or result["stale"] or result["history"]:
        raise RuntimeError("Unexpected search fallback or history")
    return result, elapsed(start)


def probe(base, start, kind):
    result, seconds = query(base, "AppChatScope", lexical=kind == "structure")
    hit = result["hits"][0]
    if (
        (hit["path"], hit["start"]) != (FILE, 6)
        or result["literal_only"] != (kind == "literal")
        or result["semantic"] != (kind == "hybrid")
    ):
        raise RuntimeError(f"Unexpected {kind} hit")
    now = elapsed(start)
    event(
        "probe",
        kind=kind,
        seconds=now,
        query_ms=round(seconds * 1000, 2),
        path=hit["path"],
        line=hit["start"],
    )
    return now


def ready(status, check=lambda s: True, timeout=30):
    start = perf_counter()
    while True:
        s = status()
        if (
            s["phase"] in ("unavailable", "retry", "model_paused", "failed", "inactive")
            or elapsed(start) > timeout
        ):
            raise RuntimeError(s)
        if index_complete(s) and check(s):
            return s
        sleep(0.025)


def summary(state):
    return {k: v for k, v in state.items() if type(v) in (int, bool)}


def measure(base, start, status, cold, probes_only=False):
    probes = {}
    first = mixed = detail = False
    previous = None
    samples = []
    sample = 0
    if cold:
        probes["literal"] = probe(base, start, "literal")
    while True:
        s = status()
        now = elapsed(start)
        phase = s["phase"]
        if (
            phase in ("unavailable", "failed", "retry", "model_paused", "custom_port", "waiting_model")
            or now > 3600
        ):
            raise RuntimeError(s)
        if (phase, s["priority"]) != previous:
            previous = phase, s["priority"]
            event(
                "progress",
                seconds=now,
                phase=phase,
                priority=s["priority"],
                symbols=s["symbol_vectors"],
                modules=s["module_vectors"],
                bodies=s["chunk_vectors"],
            )
        if cold and phase != "scanning" and not first:
            probes["structure"] = probe(base, start, "structure")
            first = True
        if cold and s["symbol_vectors"] and not mixed:
            if s["chunk_vectors"] != 0:
                raise RuntimeError("Speculative body indexing")
            event("first_batch", seconds=now, symbols=s["symbol_vectors"])
            probes["hybrid"] = probe(base, start, "hybrid")
            if probes_only:
                return probes
            mixed = True
        if cold and s["chunk_vectors"] and not detail:
            event("first_demand", seconds=now, bodies=s["chunk_vectors"])
            detail = True
        if index_complete(s):
            if (s["files"], s["symbol_vectors"], s["module_vectors"], s["chunks"]) != (
                3336,
                40675,
                3340,
                58663,
            ):
                raise RuntimeError(s)
            if cold and (not detail or s["chunk_vectors"] > 8 or s["pending_chunks"]):
                raise RuntimeError("Expected only the initial demand")
            if not cold and (
                s["updated"]
                or s["reused"] != 3336
                or s["primary_vectors"]
                or s["cpu_vectors"]
            ):
                raise RuntimeError("Repeat inference after restart")
            event("ready", run="cold" if cold else "warm", seconds=now, **summary(s))
            if samples:
                event(
                    "gpu", samples=len(samples), median_pct=statistics.median(samples)
                )
            return s
        if phase == "embedding" and now - sample >= 1:
            sample = now
            util = device_utilization()
            if util is not None:
                samples.append(util)
        sleep(0.025 if not detail else 0.10)


def coverage(db, root):
    with closing(sqlite3.connect(db)) as conn:
        row = conn.execute(
            """SELECT count(r.symbol),count(r.module),count(r.chunk),
            count(DISTINCT r.input),count(*) FROM code_ref r JOIN code_vector v ON v.id=r.input
            JOIN code_scope s ON s.id=r.scope WHERE s.project=? AND length(v.vector)=4096""",
            (str(root),),
        ).fetchone()
        if (
            row[:2] != (40675, 3340)
            or conn.execute("SELECT count(*) FROM memory").fetchone()[0]
        ):
            raise RuntimeError(row)
        return row


def rank(base, tag, lexical=False, holdout=False, snapshot=None, run_query=query):
    counters = [0] * 5
    timings = []
    for suite in ("indexing",) if holdout else SUITES:
        with (Path(__file__).resolve().parents[1] / suite / "pero.tsv").open() as f:
            for i, q in enumerate(csv.DictReader(f, delimiter="\t"), 1):
                state = snapshot() if snapshot else {}
                result, duration = run_query(base, q["query"], lexical)
                if result["literal_only"] or result["semantic"] == lexical:
                    raise RuntimeError("Wrong retrieval mode")
                timings.append(round(duration * 1000, 2))
                hits = result["hits"]
                paths = list(dict.fromkeys(h["path"] for h in hits))[:5]
                file = paths.index(q["path"]) + 1 if q["path"] in paths else 0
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
                for pos, hit in enumerate(
                    [file == 1, 0 < file <= 3, file > 0, 0 < symbol <= 8, symbol > 0]
                ):
                    counters[pos] += hit
                event(
                    "rank",
                    tag=tag,
                    suite=suite,
                    id=i,
                    file=file,
                    symbol=symbol,
                    ms=timings[-1],
                    **state,
                )
    event(
        "score",
        tag=tag,
        queries=len(timings),
        file1=counters[0],
        file3=counters[1],
        file5=counters[2],
        symbol8=counters[3],
        symbol12=counters[4],
        p50_ms=round(statistics.median(timings), 2),
        p95_ms=sorted(timings)[math.ceil(0.95 * len(timings)) - 1],
    )


def compare_linked(base, api, db, root):
    linked = root.parent / "linked"
    subprocess.run(
        [
            "git",
            "-c",
            "core.hooksPath=/dev/null",
            "worktree",
            "add",
            "-q",
            "--detach",
            linked,
            PERO,
        ],
        cwd=root,
        env=dict(os.environ, GIT_LFS_SKIP_SMUDGE="1", GIT_NO_LAZY_FETCH="1"),
        check=True,
    )
    expected = coverage(db, root)
    start = perf_counter()
    project = api("open_folder", path=str(linked))["id"]

    def status():
        return api(project_id=project)

    state = ready(status)
    event("linked", seconds=elapsed(start), **summary(state))
    if (
        state["cache_hits"] != expected[-1]
        or state["primary_vectors"]
        or state["cpu_vectors"]
        or coverage(db, linked) != expected
    ):
        raise RuntimeError("Unexpected re-embedding on linked tree")
    # Also compare physical references. Equal counts alone cannot prove sharing.
    with closing(sqlite3.connect(db)) as conn:
        unmatched = conn.execute(
            """SELECT count(*) FROM (
            SELECT input FROM code_ref WHERE scope=(SELECT id FROM code_scope WHERE project=?)
            EXCEPT SELECT input FROM code_ref WHERE scope=(SELECT id FROM code_scope WHERE project=?))""",
            (str(linked), str(root)),
        ).fetchone()[0]
        if unmatched:
            raise RuntimeError("Non-shared vectors")
    file = linked / FILE
    before = file.read_text()
    start = perf_counter()
    file.write_text(
        before.replace("pub panel: String,", "pub active_panel: String,", 1)
    )
    updated = ready(status, lambda s: s["updated"] == 1)
    event("edit", seconds=elapsed(start), **summary(updated))
    result, duration = query([*base[:-1], linked], "AppChatScope", limit=1)
    if "active_panel" not in result["hits"][0]["snippet"] or not result["semantic"]:
        raise RuntimeError("Stale hit")
    start = perf_counter()
    body = ready(status, lambda s: s["chunk_vectors"] > updated["chunk_vectors"])
    event(
        "body",
        query_ms=round(duration * 1000, 2),
        after_query=elapsed(start),
        added=body["chunk_vectors"] - updated["chunk_vectors"],
    )
    if body["chunk_vectors"] != expected[2] or coverage(db, root) != expected:
        raise RuntimeError("Demand or project isolation failed")
    start = perf_counter()
    with (linked / ".gitignore").open("a") as f:
        f.write("\n/" + FILE + "\n")
    preview, _ = query([*base[:-1], linked], "AppChatScope", lexical=True)
    if any(h["path"] == FILE for h in preview["hits"]):
        raise RuntimeError("Ignored hit before refresh")
    removed = ready(status, lambda s: s["removed"] == 1)
    event("ignored", seconds=elapsed(start), **summary(removed))
    result, _ = query(base, "AppChatScope", lexical=True, limit=1)
    if (
        result["hits"][0]["path"] != FILE
        or "active_panel" in result["hits"][0]["snippet"]
    ):
        raise RuntimeError("Sibling worktree was modified")
    with closing(sqlite3.connect(db)) as conn:
        if conn.execute(
            "SELECT id FROM code_file WHERE project=? AND path=?", (str(linked), FILE)
        ).fetchone():
            raise RuntimeError("Ignored file remains indexed")
        if (
            conn.execute("PRAGMA quick_check").fetchall() != [("ok",)]
            or conn.execute("PRAGMA foreign_key_check").fetchall()
        ):
            raise RuntimeError("Invalid SQLite index")
    event(
        "checks",
        shared_inputs=True,
        isolated_edit=True,
        ignore_removal=True,
        database=True,
    )


def drained(api, db, root):
    def empty(s):
        with closing(sqlite3.connect(db)) as conn:
            outstanding = conn.execute(
                """SELECT count(*) FROM code_ref r JOIN code_scope p ON p.id=r.scope
                WHERE p.project=? AND r.wanted=1""",
                (str(root),),
            ).fetchone()[0]
        return (
            not outstanding
            and not s["pending_chunks"]
            and coverage(db, root)[2] == s["chunk_vectors"]
        )

    return ready(api, empty)


def run(args, folder):
    root, db, base = prepare(args, folder)
    with workbench(base, args.server, "cold") as (start, api):
        state = measure(base, start, api, True)
        clean = coverage(db, root)
        if clean[3] != state["primary_vectors"] + state["cpu_vectors"]:
            raise RuntimeError("Unexpected duplicate inference")
        event(
            "coverage",
            symbols=clean[0],
            modules=clean[1],
            bodies=clean[2],
            unique_vectors=clean[3],
        )
        if args.score:
            groups = ["previous", "holdout"] if args.suite == "both" else [args.suite]
            for group in groups:
                for mode in ["lexical", "default", "repeat"]:
                    before = drained(api, db, root)
                    rank(
                        base,
                        group + "_" + mode,
                        lexical=mode == "lexical",
                        holdout=group == "holdout",
                    )
                    after = drained(api, db, root)
                    if (
                        mode == "lexical"
                        and before["chunk_vectors"] != after["chunk_vectors"]
                    ):
                        raise RuntimeError("Unexpected demand from lexical search")
                    event(
                        "demand",
                        tag=group + "_" + mode,
                        before=before["chunk_vectors"],
                        after=after["chunk_vectors"],
                    )
    with workbench(base, args.server, "warm") as (start, api):
        measure(base, start, api, False)
        compare_linked(base, api, db, root)


def during_open(args, folder):
    """A fresh store, with real queries arriving during the background build."""
    root, db, base = prepare(args, folder)
    with workbench(base, args.server, "load") as (start, api):
        probe(base, start, "literal")
        while True:
            s = api()
            if (
                s["phase"] in ("failed", "retry", "model_paused", "waiting_model")
                or elapsed(start) > 60
            ):
                raise RuntimeError(s)
            if s["symbol_vectors"]:
                break
            sleep(0.025)

        def snapshot():
            s = api()
            return {
                "seconds": elapsed(start),
                "symbols": s["symbol_vectors"],
                "modules": s["module_vectors"],
                "bodies": s["chunk_vectors"],
            }

        groups = ["previous", "holdout"] if args.suite == "both" else [args.suite]
        for group in groups:
            rank(
                base, group + "_opening", holdout=group == "holdout", snapshot=snapshot
            )
        event("load_end", **snapshot())
        ready(api, timeout=3600)
        final = drained(api, db, root)
        event("ready", run="load", seconds=elapsed(start), **summary(final))
        for group in groups:
            rank(base, group + "_after_load", holdout=group == "holdout")
        after = drained(api, db, root)
        event(
            "demand",
            tag=args.suite + "_after_load",
            before=final["chunk_vectors"],
            after=after["chunk_vectors"],
        )


def full_control(args, folder, repeat=False):
    """Explicit full CLI on the same managed primary, no automatic bindings."""
    _, db, base = prepare(args, folder)
    # Start only the managed model, on a non-Git folder, so the two indexing
    # policies never touch the same project. Time from workbench process start.
    idle = folder / "model-only"
    idle.mkdir()
    with workbench([*base[:-1], idle], args.server, "full") as (start, api):
        phase = api()["phase"]
        while phase == "scanning" and elapsed(start) < 5:
            sleep(0.025)
            phase = api()["phase"]
        if phase != "unavailable":
            raise RuntimeError("Model host unexpectedly indexing")
        with subprocess.Popen(
            base + ["code-index", "--embed"], stdout=subprocess.PIPE, text=True
        ) as cli:
            try:
                previous = 0
                while cli.poll() is None:
                    if elapsed(start) > 3600:
                        raise TimeoutError("Full indexing timed out")
                    if elapsed(start) - previous >= 30:
                        previous = elapsed(start)
                        with closing(sqlite3.connect(db)) as conn:
                            # A reader with a short lifetime does not pin WAL pages.
                            n = conn.execute(
                                "SELECT count(*) FROM code_chunk WHERE vector IS NOT NULL"
                            ).fetchone()[0]
                        event("full_progress", seconds=previous, bodies=n)
                    sleep(0.1)
                if cli.returncode != 0:
                    raise RuntimeError("Full CLI failed")
                state = json.loads(cli.stdout.read())
                event("full_ready", seconds=elapsed(start), **summary(state))
            finally:
                if cli.poll() is None:
                    cli.terminate()
        with closing(sqlite3.connect(db)) as conn:
            for table, expected in [("code_chunk", 58663), ("code_module", 3340)]:
                count = conn.execute(
                    f"SELECT count(*) FROM {table} WHERE model=? AND length(vector)=4096",
                    (MODEL,),
                ).fetchone()[0]
                if count != expected:
                    raise RuntimeError(f"Bad full count {table}: {count}")
            if conn.execute("SELECT count(*) FROM code_ref").fetchone()[0]:
                raise RuntimeError("Unexpected managed vector references")
        for group in ("previous", "holdout"):
            rank(base, group + "_full", holdout=group == "holdout")
            if repeat:
                rank(base, group + "_full_repeat", holdout=group == "holdout")
