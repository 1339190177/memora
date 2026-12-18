"""Paired Graph P0 evaluation, independent of the user's DB and sessions."""
import argparse
import csv
import hashlib
import json
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
from time import perf_counter

from sample import compare, HERE, sample


def read(path):
    with path.open() as f:
        return list(csv.DictReader(f, delimiter="\t"))


def key(hit):
    return hit["path"], hit["name"].split("::")[-1], hit["start"]


def audit(db, out):
    edges = db.execute("""SELECT a.path,s.first_line,c.line,b.path,t.first_line,
        s.qualified,t.qualified,c.resolution,c.confidence
        FROM code_call c JOIN code_symbol s ON s.id=c.caller JOIN code_file a ON a.id=s.file
        JOIN code_symbol t ON t.id=c.target JOIN code_file b ON b.id=t.file""")

    def digest(edge):
        return hashlib.sha256(":".join(map(str, edge[:5])).encode()).hexdigest()

    with (out / "edges.tsv").open("w") as fp:
        w = csv.writer(fp, delimiter="\t", lineterminator="\n")
        w.writerow("path start site target line caller callee resolution confidence".split())
        w.writerows(sorted(edges, key=digest)[:24])


def evaluate(args, tmp):
    repo = compare.snapshot(tmp, source_only=True)
    cases = read(HERE / "cases.tsv")
    dev = read(HERE.parent / "rerank/cases.tsv")
    diagnostic = [read(HERE.parent / "rerank/specific.tsv")[6]]
    groups = dict(development=dev, graph=cases, diagnostic=diagnostic)
    args.out.mkdir(parents=True, exist_ok=True)

    def run(new, *cmd):
        return json.loads(subprocess.check_output([
            args.binary if new else args.baseline, "--db", tmp / ("new.db" if new else "old.db"),
            "--home", tmp / "home", "--project", repo, *cmd], timeout=600))

    for new in [False, True]:
        if run(new, "scan")["observations"]:
            raise RuntimeError("Nonempty history")
        db = tmp / ("new.db" if new else "old.db")
        with sqlite3.connect(db) as conn:
            config = dict(embedding=args.embedding_port, chat=args.rerank_port, model="")
            conn.execute("INSERT INTO local_models VALUES(1,?)", (json.dumps(config),))
        report = run(new, "code-index", *([] if new else ["--embed"]))
        print(report, file=sys.stderr, flush=True)
        assert report["symbols"] == 602 and report["chunks"] == 968
        with sqlite3.connect(db) as conn:
            if not new:
                assert [(p, s, line) for _, p, s, line, _ in sample(conn)] == [
                    (c["path"], c["symbol"], int(c["line"])) for c in cases]
                assert all(c["symbol"].lower() not in c["query"].lower() and c["path"] not in c["query"]
                           for c in cases)
                continue
            # Share vectors only after validating every encoder input and ID.
            conn.execute("ATTACH ? AS old", (str(tmp / "old.db"),))
            matched = conn.execute("""SELECT count(*) FROM code_chunk c JOIN old.code_chunk b
                ON b.id=c.id AND b.prefix=c.prefix AND b.body=c.body AND b.vector IS NOT NULL
                JOIN code_symbol s ON s.id=c.symbol JOIN old.code_symbol t ON t.id=b.symbol
                JOIN code_file f ON f.id=s.file JOIN old.code_file g ON g.id=t.file
                WHERE s.id=t.id AND s.qualified=t.qualified AND s.first_line=t.first_line AND f.path=g.path""")
            if matched.fetchone()[0] != 968:
                raise RuntimeError("Chunk mismatch")
            conn.execute("""UPDATE code_chunk AS c SET (vector,model)=
                (SELECT vector,model FROM old.code_chunk b WHERE b.id=c.id)""")
            audit(conn, args.out)

    initial = {}
    control = {}
    with (args.out / "results.tsv").open("w") as f:
        w = csv.writer(f, delimiter="\t", lineterminator="\n")
        w.writerow("provider group id file_rank5 symbol_rank12 ms selected_rank files5 symbols12".split())
        for variant, new, flags in [("off", False, ["--no-expand"]), ("old", False, []),
                                    ("control", True, ["--no-expand"]), ("p0", True, []),
                                    ("rerank", True, ["--rerank"])]:
            for group, questions in groups.items():
                if variant == "rerank" and group != "graph":
                    continue
                for i, case in enumerate(questions, 1):
                    start = perf_counter()
                    result = run(new, "code", case["query"], "--limit", "12", *flags)
                    ms = round((perf_counter() - start) * 1000, 1)
                    hits = result["hits"]
                    if result["offline"] or not result["semantic"] or result["history"] or result["stale"]:
                        raise RuntimeError(f"Invalid response on {variant} {group} {i}")
                    keys = list(map(key, hits))
                    picked = "-"
                    if variant == "off":
                        control[group, i] = keys
                    if variant == "control":
                        assert keys == control[group, i], (group, i)
                        continue
                    if variant == "p0":
                        initial[group, i] = hits
                    if variant == "rerank":
                        decision = result["rerank"]
                        if decision["status"] != "selected":
                            raise RuntimeError(f"Rerank failed on {i}: {decision}")
                        picked = decision["original_rank"]
                        expected = initial[group, i].copy()
                        expected.insert(0, expected.pop(picked - 1))
                        assert 1 <= picked <= 8 and expected == hits
                    target = (case["path"], case["symbol"], int(case["line"]))
                    paths = list(dict.fromkeys(k[0] for k in keys))[:5]
                    w.writerow([variant, group, i,
                                paths.index(target[0])+1 if target[0] in paths else 0,
                                keys.index(target)+1 if target in keys else 0, ms, picked,
                                ",".join(paths), ",".join(f"{h['path']}:{h['start']}:{h['name']}" for h in hits)])
                    f.flush()


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--baseline", type=Path, required=True)
    ap.add_argument("--binary", type=Path, required=True)
    ap.add_argument("--embedding-port", type=int, default=18885)
    ap.add_argument("--rerank-port", type=int, default=18884)
    ap.add_argument("--out", type=Path, required=True)
    with tempfile.TemporaryDirectory() as folder:
        evaluate(ap.parse_args(), Path(folder).resolve())
