"""Build isolated ablation databases. All variants share identical encoder inputs."""
import argparse
import csv
import json
from pathlib import Path
import sqlite3
import subprocess

from sample import compare, HERE, sample


def read(path):
    with path.open() as fp:
        return list(csv.DictReader(fp, delimiter="\t"))


def run(work, binary, variant, *command):
    return json.loads(subprocess.check_output([
        binary, "--db", work / (variant + ".db"), "--home", work / "home",
        "--project", work / "public", *command], timeout=600))


def build(work, args):
    work.mkdir(parents=True, exist_ok=False)
    compare.snapshot(work, source_only=True)
    for name, binary in [("p0", args.baseline), ("p1", args.binary)]:
        if run(work, binary, name, "scan")["observations"]:
            raise RuntimeError("Nonempty history")
        with sqlite3.connect(work / (name + ".db")) as db:
            config = dict(embedding=args.embedding_port, chat=args.rerank_port, model="")
            db.execute("INSERT INTO local_models VALUES(1,?)", (json.dumps(config),))
        report = run(work, binary, name, "code-index", *(["--embed"] if name == "p0" else []))
        print(name, report, flush=True)
        assert report["symbols"] == 602 and report["chunks"] == 968 and report["updated"] == 51

    with sqlite3.connect(work / "p0.db") as db:
        cases = read(HERE / "cases.tsv")
        assert [(p, s, line) for _, p, s, line, _ in sample(db)] == [
            (c["path"], c["symbol"], int(c["line"])) for c in cases]
        assert all(c["symbol"].lower() not in c["query"].lower() and c["path"] not in c["query"]
                   for c in cases)
    with sqlite3.connect(work / "p1.db") as db:
        db.execute("ATTACH ? AS old", (str(work / "p0.db"),))
        same = db.execute("""SELECT count(*) FROM code_chunk c JOIN old.code_chunk b
            ON b.id=c.id AND b.prefix=c.prefix AND b.body=c.body AND b.vector IS NOT NULL
            JOIN code_symbol s ON s.id=c.symbol JOIN old.code_symbol t ON t.id=b.symbol
            JOIN code_file f ON f.id=s.file JOIN old.code_file g ON g.id=t.file
            WHERE s.id=t.id AND s.qualified=t.qualified AND s.first_line=t.first_line
            AND f.id=g.id AND f.path=g.path""").fetchone()[0]
        if same != 968:
            raise RuntimeError("Chunk mismatch")
        db.execute("""UPDATE code_chunk AS c SET (vector,model)=
            (SELECT vector,model FROM old.code_chunk b WHERE b.id=c.id)""")
        db.commit()
        for variant in ["http", "types"]:
            with sqlite3.connect(work / (variant + ".db")) as dst:
                db.backup(dst)
                dst.execute("ATTACH ? AS old", (str(work / "p0.db"),))
                if variant == "types":
                    dst.execute("DELETE FROM code_endpoint")
                    # Remove new calls in json! values (part of the HTTP parser).
                    dst.execute("""DELETE FROM code_call AS c WHERE NOT EXISTS (
                        SELECT 1 FROM old.code_call b WHERE b.caller=c.caller
                        AND b.line=c.line AND b.name=c.name)""")
                else:
                    # Restore the entire old call graph except for new, explicitly
                    # qualified JSON value calls that need no type inference.
                    dst.execute("""DELETE FROM code_call AS c WHERE inference IS NOT NULL OR EXISTS (
                        SELECT 1 FROM old.code_call b WHERE b.caller=c.caller
                        AND b.line=c.line AND b.name=c.name)""")
                    dst.execute("""INSERT INTO code_call(caller,name,receiver,line,target,resolution,
                        confidence,forwarded,declared) SELECT caller,name,receiver,line,target,
                        resolution,confidence,forwarded,declared FROM old.code_call""")
                    # Typed Rust instances were dynamic in P0. They cannot pass
                    # the confidence gate even when a unique guess existed.
                    dst.execute("""UPDATE OR IGNORE code_arm AS a SET receiver='*' WHERE EXISTS(
                        SELECT 1 FROM old.code_call b WHERE b.caller=a.dispatcher
                        AND b.line=a.site AND b.name=a.name AND b.receiver='*')""")
                assert not dst.execute("PRAGMA foreign_key_check").fetchall()
                print(variant, dst.execute("SELECT count(target) FROM code_call").fetchone()[0])


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--work", required=True, type=Path)
    ap.add_argument("--baseline", required=True, type=Path)
    ap.add_argument("--binary", required=True, type=Path)
    ap.add_argument("--embedding-port", type=int, default=18885)
    ap.add_argument("--rerank-port", type=int, default=18884)
    args = ap.parse_args()
    build(args.work.resolve(), args)
