"""Measure project open, background coverage, restart and edits on a clean Pero copy."""

import argparse
import json
import os
import plistlib
import socket
import sqlite3
import statistics
import subprocess
import tempfile
import urllib.request
from contextlib import closing, contextmanager
from pathlib import Path
from time import perf_counter, sleep

PERO = "bab5d83356144475b18861f72b718d992dbc7770"
MODEL = "Qwen3-Embedding-0.6B-Q8_0"
FILE = "crates/pero-contracts/src/app_chat.rs"
HTTP = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def event(name, **properties):
    print(json.dumps(dict(event=name, **properties)), flush=True)


def elapsed(start):
    return round(perf_counter() - start, 4)


def device_utilization():
    # Whole-device AGX sample. Other applications also contribute.
    if not Path("/usr/sbin/ioreg").is_file():
        return None
    try:
        output = subprocess.check_output(
            ["/usr/sbin/ioreg", "-r", "-c", "AGXAccelerator", "-d", "1", "-a"],
            timeout=2,
        )
        device = plistlib.loads(output)[0]
        return device["PerformanceStatistics"]["Device Utilization %"]
    except (
        OSError,
        subprocess.SubprocessError,
        IndexError,
        KeyError,
        plistlib.InvalidFileException,
    ):
        return None


def prepare(args, folder):
    # Never index, edit, or add files to the original checkout.
    root = folder / "pero"
    subprocess.run(
        ["git", "clone", "-q", "--local", "--no-hardlinks", "-n", args.source, root],
        check=True,
    )
    subprocess.run(
        ["git", "-c", "core.hooksPath=/dev/null", "checkout", "-q", "--detach", PERO],
        cwd=root,
        env=dict(os.environ, GIT_LFS_SKIP_SMUDGE="1", GIT_NO_LAZY_FETCH="1"),
        check=True,
    )
    db = folder / "index.sqlite"
    base = [args.binary, "--home", folder, "--db", db, "--project", root]
    subprocess.run(base + ["discover"], stdout=subprocess.DEVNULL, check=True)
    # Exercise the same saved-weight and auto-start path as the desktop app.
    with closing(sqlite3.connect(db)) as conn, conn:
        conn.execute("INSERT INTO local_weight VALUES('embed', ?)", (str(args.model),))
        conn.execute("INSERT INTO model_autostart VALUES('embed')")
    event("fixture", commit=PERO, model=MODEL)
    return root, db, base


@contextmanager
def workbench(base, server, run, owns_model=True):
    if owns_model:
        with socket.socket() as sock:
            sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            sock.bind(("127.0.0.1", 18885))
    start = perf_counter()
    proc = subprocess.Popen(
        base + ["web"],
        env=dict(os.environ, MEMORA_LLAMA_SERVER=str(server)),
        stdout=subprocess.PIPE,
        text=True,
    )
    try:
        origin, key = proc.stdout.readline().strip().split("/#")
        headers = {
            "X-Memora": key,
            "Origin": origin,
            "Content-Type": "application/json",
        }

        def api(op="code_status", project_id=None, **params):
            scope = headers.copy()
            if project_id is not None:
                scope["X-Memora-Project"] = str(project_id)
            request = urllib.request.Request(
                origin + "/api", json.dumps({"op": op, **params}).encode(), scope
            )
            with HTTP.open(request, timeout=15) as response:
                return json.load(response)

        headers["X-Memora-Project"] = str(api("projects")["initial"])
        api("brief")
        event("brief", run=run, seconds=elapsed(start))
        yield start, api
    finally:
        proc.terminate()
        proc.wait(timeout=15)
        proc.stdout.close()


def search(base, lexical):
    flags = ["--lexical"] if lexical else []
    result = json.loads(
        subprocess.check_output(
            base + ["code", "AppChatScope", "--limit", "1", *flags], timeout=30
        )
    )
    if result["hits"][0]["path"] != FILE or result["semantic"] == lexical:
        raise RuntimeError("Unexpected AppChatScope search result")


def index_complete(state):
    # Progressive workbenches can serve searches while the tail is still
    # running. Historical binaries only reported phase and queue priority.
    return (
        state["phase"] == "ready"
        and not state.get("background")
        and not state.get("priority")
        and state.get("readiness", "summary_index_complete") == "summary_index_complete"
    )


def measure(base, start, status, cold):
    previous, first, queried, log = None, True, False, 0
    samples, last_sample = [], 0
    while True:
        state = status()
        phase, priority = state["phase"], state["priority"]
        now = elapsed(start)
        if phase in ("unavailable", "failed", "retry", "model_paused") or now > 3600:
            raise RuntimeError(state)
        done = state["chunk_vectors"] + state["module_vectors"]
        if now > 60 and not done:
            raise RuntimeError("No vectors. Check llama-server, model name and port.")
        if previous != (phase, priority) or now - log >= 60:
            event(
                "progress",
                run="cold" if cold else "warm",
                seconds=now,
                phase=phase,
                priority=priority,
                done=done,
            )
            previous, log = (phase, priority), now
        if cold and first and phase != "scanning":
            first = False
            search(base, lexical=True)
            event("lexical_hit", seconds=elapsed(start))
        if cold and done and not queried:
            queried = True
            event("first_batch", seconds=now, done=done)
            search(base, lexical=False)
            event("hybrid_hit", seconds=elapsed(start))
        if phase == "embedding" and now - last_sample >= 5:
            last_sample = now
            sample = device_utilization()
            if sample is not None:
                samples.append(sample)
        if index_complete(state):
            event(
                "ready",
                run="cold" if cold else "warm",
                seconds=now,
                **{k: v for k, v in state.items() if isinstance(v, int)},
            )
            if not cold and (state["updated"] or state["reused"] != state["files"]):
                raise RuntimeError("Restart did not reuse every file")
            if samples:
                event(
                    "device_utilization",
                    samples=len(samples),
                    median_pct=statistics.median(samples),
                    mean_pct=round(statistics.mean(samples), 2),
                )
            return state
        sleep(0.25 if queried else 0.025)


def check_coverage(db, state):
    with closing(sqlite3.connect(db)) as conn:
        for table, field in [("code_chunk", "chunks"), ("code_module", "modules")]:
            count, valid = conn.execute(
                f"SELECT count(*), sum(model=? AND length(vector)=4096) FROM {table}",
                (MODEL,),
            ).fetchone()
            if count != valid or count != state[field]:
                raise RuntimeError(f"Incomplete {table} coverage: {valid}/{count}")
            event("coverage", table=table, count=count, valid=valid)
        if conn.execute("SELECT count(*) FROM memory").fetchone()[0]:
            raise RuntimeError("Unexpected memory import")


def passages(db, path=FILE):
    with closing(sqlite3.connect(db)) as conn:
        return {
            (name, prefix, body): vector
            for name, prefix, body, vector in conn.execute(
                """SELECT s.qualified, c.prefix, c.body, c.vector FROM code_chunk c
               JOIN code_symbol s ON c.symbol=s.id JOIN code_file f ON s.file=f.id
               WHERE f.path=?""",
                (path,),
            )
        }


def edits(root, db, status):
    path = root / FILE
    original = path.read_text()
    if original.count("value.len() <= 128") != 1:
        raise RuntimeError("Unexpected fixture")
    before = passages(db)
    # Vary the time within the watch interval. The last edit restores the file.
    for pause, n in [(0, 129), (0.7, 130), (1.4, 128)]:
        sleep(pause)
        start, seen = perf_counter(), None
        path.write_text(original.replace("value.len() <= 128", f"value.len() <= {n}"))
        while True:
            state = status()
            now = elapsed(start)
            if state["phase"] == "scanning" and seen is None:
                seen = now
            if index_complete(state) and seen is not None:
                break
            if now > 30:
                raise RuntimeError(state)
            sleep(0.02)
        after = passages(db)
        shared = before.keys() & after.keys()
        if not (
            state["updated"] == 1
            and len(shared) == state["reused_vectors"]
            and len(shared) + 1 == len(before) == len(after)
            and all(before[k] == after[k] for k in shared)
            and all(blob and len(blob) == 4096 for blob in after.values())
            and any(
                f"value.len() <= {n}" in body for _, _, body in after.keys() - shared
            )
        ):
            raise RuntimeError("Changed passage or reused vectors do not match")
        event(
            "edit",
            seconds=now,
            detection=seen,
            refresh=round(now - seen, 4),
            reused_files=state["reused"],
            reused_in_file=len(shared),
            changed_in_file=len(after) - len(shared),
        )
        before = after


def compare_updates(args, root, db, api):
    """Compare two compatible CLI builds against identical warm snapshots."""
    # Keep the warmed model, but stop the watcher before modifying the copy.
    idle = db.parent / "idle"
    idle.mkdir()
    api("open_folder", path=str(idle))
    file = "crates/pero-agent-ui/src/agent_graph.rs"
    path = root / file
    original = path.read_text()
    line = "let card_w = if sk.default { 264. } else { 260. };"
    initial = passages(db, file)
    if original.count(line) != 1 or len(initial) != 164:
        raise RuntimeError("Unexpected agent_graph fixture")
    runs = {}
    for name, binary in [("original", args.baseline), ("reuse", args.binary)]:
        target = db.with_name(f"{name}.sqlite")
        with (
            closing(sqlite3.connect(db)) as src,
            closing(sqlite3.connect(target)) as dst,
        ):
            src.backup(dst)
        cmd = [
            binary,
            "--home",
            db.parent,
            "--db",
            target,
            "--project",
            root,
            "code-index",
            "--embed",
        ]
        for _ in range(5):
            result = json.loads(subprocess.check_output(cmd, timeout=45))
            if result["updated"] or result["embedded"] or result["reused"] != 3307:
                raise RuntimeError(f"{name} cannot reuse the warm snapshot")
        runs[name] = (cmd, target, [])
    before = initial
    for index, value in enumerate([265, 266, 267, 268, 269, 264]):
        path.write_text(original.replace(line, line.replace("264.", f"{value}.")))
        pair = {}
        for name in reversed(runs) if index % 2 else runs:
            cmd, target, times = runs[name]
            start = perf_counter()
            result = json.loads(subprocess.check_output(cmd, timeout=45))
            times.append(elapsed(start))
            pair[name] = passages(target, file)
            embedded = result["embedded"]
            retained = result.get("reused_vectors", 0)
            if (result["updated"], result["reused"]) != (1, 3306) or (
                embedded,
                retained,
            ) != ((164, 0) if name == "original" else (1, 163)):
                raise RuntimeError(f"Unexpected {name} result: {result}")
            event(
                "paired_edit",
                run=name,
                value=value,
                seconds=times[-1],
                embedded=embedded,
                retained=retained,
            )
        after = pair["reuse"]
        shared = before.keys() & after.keys()
        if (
            after != pair["original"]
            or len(after) != 164
            or len(shared) != 163
            or sum(k[0] == "detail" for k in shared) != 13
            or any(before[k] != after[k] for k in shared)
            or any(not v or len(v) != 4096 for v in after.values())
        ):
            raise RuntimeError("Paired chunk comparison failed")
        before = after
    if before != initial:
        raise RuntimeError("Restoring the edit did not restore the original vectors")
    for name, (_, target, times) in runs.items():
        with closing(sqlite3.connect(target)) as conn:
            if (
                conn.execute("PRAGMA quick_check").fetchall() != [("ok",)]
                or conn.execute("PRAGMA foreign_key_check").fetchall()
            ):
                raise RuntimeError(f"Invalid {name} database")
        event("paired_median", run=name, seconds=statistics.median(times))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--source", required=True, type=Path, help="Local Pero Git checkout"
    )
    parser.add_argument(
        "--server", required=True, type=Path, help="llama-server executable"
    )
    parser.add_argument("--model", required=True, type=Path, help=MODEL + ".gguf")
    parser.add_argument("--binary", type=Path, default=Path("target/release/memora"))
    parser.add_argument(
        "--baseline", type=Path, help="Optional compatible CLI before chunk reuse"
    )
    parser.add_argument(
        "--score",
        action="store_true",
        help="Score first and repeated production searches on the pinned questions",
    )
    parser.add_argument(
        "--legacy",
        action="store_true",
        help="The pre-summary workbench that embeds every body",
    )
    parser.add_argument(
        "--suite",
        choices=["previous", "holdout", "both"],
        default="both",
        help="Score the 60 previous or 40 held-out questions or both, in that order",
    )
    parser.add_argument(
        "--full-control",
        action="store_true",
        help="Time the explicit full code-index --embed command and score both suites",
    )
    parser.add_argument(
        "--during-open",
        action="store_true",
        help="Score queries starting at the first batch, then again at ready",
    )
    args = parser.parse_args()
    if (args.full_control or args.during_open) and (
        args.score
        or args.legacy
        or args.baseline
        or (args.full_control and args.during_open)
    ):
        parser.error("use --full-control or --during-open separately")
    if args.suite != "both" and not (args.score or args.during_open):
        parser.error("--suite requires --score or --during-open")
    if args.score and (args.legacy or args.baseline):
        parser.error("--score needs the current workbench")
    for name, path in vars(args).items():
        if isinstance(path, Path):
            setattr(args, name, path.resolve(strict=True))
    with tempfile.TemporaryDirectory(prefix="memora-pero-") as tmp:
        if args.full_control:
            from automatic import full_control

            return full_control(args, Path(tmp).resolve())
        if args.during_open:
            from automatic import during_open

            return during_open(args, Path(tmp).resolve())
        if not (args.legacy or args.baseline):
            from automatic import run

            return run(args, Path(tmp).resolve())
        root, db, base = prepare(args, Path(tmp).resolve())
        with workbench(base, args.server, "cold") as (start, status):
            state = measure(base, start, status, True)
            check_coverage(db, state)
        with workbench(base, args.server, "warm") as (start, api):
            measure(base, start, api, False)
            edits(root, db, api)
            check_coverage(db, api())
            if args.baseline:
                compare_updates(args, root, db, api)


if __name__ == "__main__":
    main()
