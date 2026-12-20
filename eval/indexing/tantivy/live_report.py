"""Real CLI and stdio MCP, paired on a disposable detached Pero worktree."""
import argparse
import csv
import hashlib
import json
import math
import os
from pathlib import Path
import signal
import sqlite3
from statistics import median
import subprocess as sp
import sys
import time
from contextlib import ExitStack, closing
from itertools import count

from pipeline_report import cases, ENGINES

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from bm25_guard import deadline, session

CASES = list(cases())
SEQ = count(3)
BEFORE = None


def elapsed(t):
    return round(1000 * (time.perf_counter() - t), 3)


def command(engine, writer=None, folder=None):
    binary = BEFORE if engine == "before" else BIN
    accelerated = (writer or engine) in ("before", "after", "maxscore")
    return [binary, "--home", LAB / "home", "--project", ROOT, "--db", (folder or DB) / (engine + ".db"),
            *(["--maxscore"] if accelerated else [])]


def search(client, case):
    start = time.perf_counter()
    if callable(client):
        reply = client(next(SEQ), "tools/call", name="code.search",
                       arguments=dict(query=case["query"], limit=12, full=True))
        raw = reply["content"][0]["text"]
    else:
        raw = sp.check_output([*client, "code", "--limit", "12", case["query"]], timeout=60)
    ms = elapsed(start)
    data = json.loads(raw)
    if data["semantic"] or data["literal_only"] or data["stale"]:
        raise RuntimeError(("unexpected routing", case["id"], data["stale"]))
    digest = hashlib.sha256(json.dumps(data, sort_keys=True).encode()).hexdigest()
    rank = next((i for i, h in enumerate(data["hits"], 1)
                 if h["path"] == case["path"] and h["name"] == case["symbol"]
                 and h["end"] >= int(case["line"]) and h["start"] <= int(case["end"])), 0)
    return dict(ms=ms, rank=rank, digest=digest)


def clients(stack):
    return {e: stack.enter_context(session(command(e), False, 60)) for e in ENGINES}


def emit(phase, engine, case, record, round_id=0):
    ROWS.append(dict(phase=phase, engine=engine, id=case["id"], cycle=round_id, **record))


def benchmark():
    for i, case in enumerate(CASES):
        for e in ENGINES[::(-1 if i % 2 else 1)]:
            cmd = command(e)
            emit("cli", e, case, search(cmd, case))
            t = time.perf_counter()
            with session(cmd, False, 60) as rpc:
                r = search(rpc, case)
                emit("first", e, case, dict(r, ms=elapsed(t)))
                emit("first_call", e, case, r)
    with ExitStack() as stack:
        pair = clients(stack)
        for rnd in range(4):
            for i, case in enumerate(CASES):
                for e in ENGINES[::(-1 if (i + rnd) % 2 else 1)]:
                    emit("warm" if rnd else "prime", e, case, search(pair[e], case), rnd)


def verify():
    expected = {}
    for r in ROWS:
        key = ("cli" if r["phase"] == "cli" else "rpc", r["id"])
        if expected.setdefault(key, r["digest"]) != r["digest"]:
            raise RuntimeError(("ordered response changed", r))


def audit():
    trace = sp.run([sys.executable, "-B", __file__, BIN, LAB, "trace"],
                   stderr=sp.PIPE, text=True)
    sys.stderr.write(trace.stderr)
    trace.check_returncode()
    routed = {}
    for line in trace.stderr.splitlines():
        if line.startswith(("cli ", "mcp ")):
            current = routed.setdefault(line, [])
        if line.startswith("memora-index\t"):
            stage, kind = line.split("\t")[4:6]
            if stage.startswith("lexical.") and kind == "error":
                raise RuntimeError(line)
            if kind == "maxscore":
                current.append(stage)
    for case in CASES:
        for endpoint in ("cli", "mcp"):
            key = endpoint + " " + case["id"]
            if sorted(routed[key]) != ["lexical.definition", "lexical.passage"]:
                raise RuntimeError(("unexpected route", key, routed[key]))


def trace():
    os.environ["MEMORA_INDEX_PROFILE"] = "1"
    with session(command("maxscore"), False, 60) as rpc:
        for case in CASES:
            for name, c in [("cli", command("maxscore")), ("mcp", rpc)]:
                print(name, case["id"], file=sys.stderr, flush=True)
                search(c, case)


def writer(pair, e, action, queries, plain=False):
    cmd = [*command(e, "fts" if plain else None), "code-index"]
    with ExitStack() as stack:
        kwargs = {}
        if BEFORE:
            kwargs["env"] = dict(os.environ, MEMORA_INDEX_PROFILE="1")
            kwargs["stderr"] = stack.enter_context((DB / f"{action}.{e}.prof").open("w"))
        t = time.perf_counter()
        proc = stack.enter_context(sp.Popen(cmd, stdout=sp.PIPE, **kwargs))
        i = 0
        while i < len(queries) and proc.poll() is None:
            case = queries[i]
            result = search(pair[e], case)
            if proc.poll() is None:
                emit(action, e, case, result)
                i += 1
        reply = json.loads(proc.communicate(timeout=120)[0])
        if proc.returncode:
            raise RuntimeError((e, action, proc.returncode))
    print(action, e, elapsed(t), reply["updated"], reply["removed"], i, flush=True)
    return i


def parity(pair, group, phase):
    for case in group:
        a, b = [search(pair[e], case) for e in ENGINES]
        if a["digest"] != b["digest"]:
            raise RuntimeError((phase, case["id"], a, b))
        for e, r in zip(ENGINES, [a, b]):
            emit(phase, e, case, r)


def mutations(pair, path):
    # Use a novel symbol. Keep other sources untouched, so Git checks do not
    # legitimately report stale results while the new file is indexed.
    probe = dict(id="probe", query="qzxvfixturealpha", symbol="qzxvfixturealpha",
                 path=path.name, line=1, end=1)
    old = {r["id"]: r["digest"] for r in ROWS if r["phase"] == "baseline"}
    parity(pair, [probe], "absent")
    old["probe"] = ROWS[-1]["digest"]
    path.write_text("pub fn qzxvfixturealpha() -> usize { 71 }\n")
    sp.run(["git", "-C", ROOT, "add", "-f", "--", path.name], check=True)
    for e in ENGINES:
        writer(pair, e, "add", [x for case in CASES for x in (case, probe)])
    parity(pair, [probe, *CASES], "added")
    new = {r["id"]: r["digest"] for r in ROWS if r["phase"] == "added"}
    if new["probe"] == old["probe"] or not all(
            r["rank"] == 1 for r in ROWS if r["phase"] == "added" and r["id"] == "probe"):
        raise RuntimeError("new symbol missing")
    for r in ROWS:
        if r["phase"] == "add" and r["digest"] not in (old[r["id"]], new[r["id"]]):
            raise RuntimeError(("mixed result", r))

    for i, action in enumerate(["edit", "plain", "repair", "delete"]):
        if action in ("edit", "plain"):
            path.write_text(f"pub fn qzxvfixturealpha() -> usize {{ {i+80} }}\n")
        if action == "delete":
            path.unlink()
            sp.run(["git", "-C", ROOT, "restore", "--staged", "--", path.name], check=True)
        for e in ENGINES[::(-1 if i % 2 else 1)]:
            writer(pair, e, action, [], plain=action == "plain")
        with closing(sqlite3.connect(DB / "maxscore.db")) as db:
            dirty = db.execute("select count(*) from code_max_dirty").fetchone()[0]
            if bool(dirty) != (action == "plain"):
                raise RuntimeError((action, dirty))
        parity(pair, [probe, *CASES], "after_" + action)
        current = ROWS[-2*(len(CASES)+1)]["digest"]
        expected = {"repair": new["probe"], "delete": old["probe"]}
        if action in expected and current != expected[action]:
            raise RuntimeError((action, "unexpected probe"))
        if action in ("edit", "plain") and current == new["probe"]:
            raise RuntimeError((action, "stale snippet"))
        new["probe"] = current


def check_graph():
    """The paired builds run the same write sequence, so even IDs must match."""
    from itertools import zip_longest
    indexes = {
        "code_file": "id", "code_symbol": "id", "code_chunk": "id",
        "code_import": "file,local,module,original,line",
        "code_call": "caller,name,receiver,line,col",
        "code_rel": "src,kind,name,receiver,line",
    }
    queries = [f"SELECT * FROM {table} ORDER BY {key}" for table, key in indexes.items()]
    # Wall clock timestamps vary between the sequential writers.
    queries.extend([
        "SELECT project,kind,key,label,path,name FROM graph_node ORDER BY 1,2,3",
        "SELECT project,src_kind,src_key,dst_kind,dst_key,kind,provenance FROM graph_edge ORDER BY 1,2,3,4,5,6"
    ])
    with ExitStack() as stack:
        dbs = [stack.enter_context(closing(sqlite3.connect(DB / (e + ".db")))) for e in ENGINES]
        for sql in queries:
            for i, (left, right) in enumerate(zip_longest(*(db.execute(sql) for db in dbs)), 1):
                if left != right:
                    raise RuntimeError(("graph mismatch", sql, i))
        print("graph rows match", flush=True)


def paired_edits(pair, path, old):
    probe = dict(id="probe", query="qzxvfixturealpha", symbol="qzxvfixturealpha",
                 path=path.name, line=1, end=1)
    for n, action in enumerate(("add", "edit", "repeat", "delete")):
        if action == "delete":
            path.unlink()
            sp.run(["git", "-C", ROOT, "restore", "--staged", "--", path.name], check=True)
        else:
            path.write_text(f"pub fn qzxvfixturealpha() -> usize {{ {71+n} }}\n")
            if action == "add":
                sp.run(["git", "-C", ROOT, "add", "-f", "--", path.name], check=True)
        for e in ENGINES[::(-1 if n % 2 else 1)]:
            writer(pair, e, action, CASES if action in ("add", "repeat") else [])
        phase = "after_" + action
        parity(pair, [probe, *CASES], phase)
        current = {r["id"]: r["digest"] for r in ROWS if r["phase"] == phase}
        if current["probe"] == old.get("probe"):
            raise RuntimeError(("unchanged probe", action))
        for row in ROWS:
            key = row["id"]
            if row["phase"] == phase and key == "probe" and row["rank"] != int(action != "delete"):
                raise RuntimeError(("unexpected probe rank", action))
            if row["phase"] == action and row["digest"] not in (old[key], current[key]):
                raise RuntimeError(("mixed response", row))
        old = current
        if action in ("edit", "delete"):
            check_graph()


def refresh():
    if not (ROOT / ".git").is_file() or sp.check_output(
            ["git", "-C", ROOT, "status", "--porcelain"]):
        raise RuntimeError("expected clean disposable worktree")
    path = ROOT / "qzxvfixture.rs"
    if path.exists() or path.is_symlink():
        raise RuntimeError(path)
    with ExitStack() as stack:
        pair = clients(stack)
        parity(pair, CASES, "baseline")
        ref = {r["id"]: r["digest"] for r in ROWS}
        if BEFORE:
            try:
                paired_edits(pair, path, ref)
            finally:
                if path.is_file():
                    path.unlink()
                    sp.run(["git", "-C", ROOT, "restore", "--staged", "--", path.name], check=True)
            return
        for e in ENGINES:
            todo = CASES[:]
            while todo:
                n = writer(pair, e, "overlap", todo)
                if not n:
                    raise RuntimeError("no overlap")
                todo = todo[n:]
        if any(r["digest"] != ref[r["id"]] for r in ROWS):
            raise RuntimeError("ranking changed during no-op refresh")
        try:
            mutations(pair, path)
        finally:
            if path.is_file():
                path.unlink()
                sp.run(["git", "-C", ROOT, "restore", "--staged", "--", path.name], check=True)



def cutover():
    # Keep issuing a distinguishing read until a real CLI writer exits.
    # Benchmark files go in a private clone, never in the paired timing DBs.
    import shutil
    folder = LAB / "cutover"
    folder.mkdir()
    for e in ENGINES:
        shutil.copyfile(DB / (e + ".db"), folder / (e + ".db"))
    probe = dict(id="pivot", query="qzxvfixturepivot", symbol="qzxvfixturepivot",
                 path="qzxvpivot.rs", line=1, end=1)
    path = ROOT / probe["path"]
    if not (ROOT / ".git").is_file() or path.exists() or path.is_symlink() or sp.check_output(
            ["git", "-C", ROOT, "status", "--porcelain"]):
        raise RuntimeError("need a clean disposable worktree")
    with ExitStack() as stack:
        pair = {e: stack.enter_context(session(command(e, folder=folder), False, 60))
                for e in ENGINES}
        parity(pair, [probe], "before")
        old = ROWS[-1]["digest"]
        try:
            path.write_text("pub fn qzxvfixturepivot() -> usize { 11 }\n")
            sp.run(["git", "-C", ROOT, "add", "-f", "--", path.name], check=True)
            for phase in ["cross", "edit"]:
                if phase == "edit":
                    path.write_text("pub fn qzxvfixturepivot() -> usize { 22 }\n")
                for e in ENGINES:
                    with (folder / f"{phase}-{e}.log").open("w") as trace, sp.Popen(
                            [*command(e, folder=folder), "code-index"], stdout=sp.PIPE,
                            stderr=trace, env=dict(os.environ, MEMORA_INDEX_PROFILE="1")) as proc:
                        while phase == "cross" and proc.poll() is None:
                            emit(phase, e, probe, search(pair[e], probe))
                        result = json.loads(proc.communicate(timeout=180)[0])
                        if proc.returncode or result["updated"] != 1:
                            raise RuntimeError((e, result))
                    emit(phase + "_first", e, probe, search(pair[e], probe))
                parity(pair, [probe], phase + "_committed")
                new = ROWS[-1]["digest"]
                if old == new or ROWS[-1]["rank"] != 1:
                    raise RuntimeError(("unchanged after commit", phase))
                for e in ENGINES:
                    reads = [r["digest"] for r in ROWS if r["engine"] == e and
                             r["phase"] in (phase, phase+"_first")]
                    pivot = reads.index(new)
                    print(phase, e, pivot, len(reads) - pivot)
                    if reads != [old] * pivot + [new] * (len(reads)-pivot):
                        raise RuntimeError(("unexpected snapshot", phase, e))
                old = new
        finally:
            path.unlink(missing_ok=True)
            sp.run(["git", "-C", ROOT, "restore", "--staged", "--", path.name], check=True)



def paired():
    """Compact evidence, retaining repetitions and canonical response hashes."""
    import collections
    rows = collections.defaultdict(dict)
    for name in ["benchmark", "refresh"]:
        with (DB / (name + ".tsv")).open() as f:
            for r in csv.DictReader(f, delimiter="\t"):
                if r["id"] == "probe":
                    continue
                out = rows[r["id"]]
                phase = r["phase"]
                if phase in ("cli", "first", "first_call", "prime", "warm", "overlap", "add"):
                    field = "cli_sha256" if phase == "cli" else "rpc_sha256"
                    if phase != "add" and out.setdefault(field, r["digest"]) != r["digest"]:
                        raise RuntimeError(("different response", phase, r["id"]))
                    if phase == "add":
                        out["add_" + r["engine"] + "_sha256"] = r["digest"]
                    if phase == "cli":
                        out["rank"] = r["rank"]
                    suffix = r["cycle"] if phase == "warm" else ""
                    out[phase + suffix + "_" + r["engine"]] = r["ms"]
    fields = ["id", "rank", "cli_sha256", "rpc_sha256"]
    fields += [p + "_" + e for p in ["cli", "first", "first_call", "prime", "warm1",
               "warm2", "warm3", "overlap", "add"] for e in ENGINES]
    fields += ["add_" + e + "_sha256" for e in ENGINES]
    w = csv.DictWriter(sys.stdout, fields, delimiter="\t", lineterminator="\n")
    w.writeheader()
    for case in CASES:
        w.writerow(dict(id=case["id"], **rows[case["id"]]))


def save(name):
    with (DB / (name + ".tsv")).open("w") as f:
        w = csv.DictWriter(f, ROWS[0], delimiter="\t", lineterminator="\n")
        w.writeheader()
        w.writerows(ROWS)


def report(rows):
    for phase in dict.fromkeys(r["phase"] for r in rows):
        for e in ENGINES:
            group = [r for r in rows if r["phase"] == phase and r["engine"] == e]
            if phase == "add":
                group = [r for r in group if r["id"] != "probe"]
            if not group:
                continue
            ms = sorted(float(r["ms"]) for r in group)
            print(phase, e, len(ms), round(median(ms), 3), ms[math.ceil(.95*len(ms))-1],
                  "hits", *[sum(0 < int(r["rank"]) <= k for r in group) for k in [1, 5, 12]])


def build():
    DB.mkdir()
    for e in ENGINES:
        t = time.perf_counter()
        data = json.loads(sp.check_output([*command(e), "code-index", "--optimize"]))
        print(e, elapsed(t), (DB / (e + ".db")).stat().st_size, data, flush=True)


if __name__ == "__main__":
    p = argparse.ArgumentParser()
    p.add_argument("binary", type=Path)
    p.add_argument("lab", type=Path)
    p.add_argument("mode", choices=["build", "benchmark", "audit", "trace", "refresh", "cutover", "paired", "report"])
    p.add_argument("--before", type=Path, help="pair two MAXSCORE builds on before.db and after.db")
    a = p.parse_args()
    if a.before:
        if a.mode not in ("build", "benchmark", "refresh", "report"):
            p.error("--before supports build, benchmark, refresh and report")
        BEFORE, ENGINES = a.before.resolve(), ("before", "after")
    BIN, LAB = a.binary.resolve(), a.lab.resolve()
    DB, ROOT = LAB / "timing", LAB / "pero"
    ROWS = []
    signal.signal(signal.SIGALRM, deadline)
    os.environ.pop("MEMORA_INDEX_PROFILE", None)
    if a.mode == "report":
        for path in sorted(DB.glob("*.tsv")):
            with path.open() as f:
                reader = csv.DictReader(f, delimiter="\t")
                # Compact paired summaries may live next to the raw calls.
                if "phase" in (reader.fieldnames or []):
                    print(path.name)
                    report(list(reader))
    elif a.mode in ["build", "audit", "trace", "paired"]:
        globals()[a.mode]()
    else:
        globals()[a.mode]()
        save(a.mode)
        report(ROWS)
        if a.mode == "benchmark":
            verify()
