"""Join frozen scores by wording. Optionally audit the original SQLite indexes."""
import argparse
import csv
import json
import sqlite3
import sys
from collections import Counter
from contextlib import closing
from pathlib import Path

from report import CAPS, HERE, TASKS, load


def audit(directory):
    """Check the entire target line in a chunk whose range covers the anchor."""
    for (number, lang), task in TASKS.items():
        if lang != "zh" or task["kind"] == "N":
            continue
        repo = task["repo"]
        db = directory / "final" / (repo + ".sqlite")
        with closing(sqlite3.connect(db.resolve().as_uri() + "?mode=ro", uri=True)) as conn:
            for col in ("a", "b"):
                path, n = task[col].rsplit(":", 1)
                line = (directory / "sources" / repo / path).read_text().splitlines()[int(n)-1].strip()
                files, symbols = conn.execute("""
                    SELECT count(DISTINCT f.id), count(s.id) FROM code_file f
                    LEFT JOIN code_symbol s ON s.file=f.id WHERE f.path=?
                """, (path,)).fetchone()
                chunks = conn.execute("""
                    SELECT c.body FROM code_file f JOIN code_symbol s ON s.file=f.id
                    JOIN code_chunk c ON c.symbol=s.id
                    WHERE f.path=? AND ? BETWEEN c.first_line AND c.last_line
                """, (path, int(n)))
                matches = sum(line in map(str.strip, body.splitlines()) for body, in chunks)
                yield dict(id=number, repo=repo, anchor=col, ref=task[col],
                           files=files, symbols=symbols, chunks=matches)


def outcome(row):
    if row["passed"] == "1":
        return "pass"
    if row["kind"] == "N":
        return "claim" if json.loads(row["answers"]) else "no_decision"
    if row["unknown"] == "1":
        return "abstain"
    if row["coverage"] != "11":
        return "missing"
    return "answer" if row["correct"] == "0" else "refs"


def issues(directory):
    engines = ("memora", "auggie")
    searches = load(directory, "retrieval.tsv", engines, [0]) + load(
        directory, "wide.tsv", ["wide"], [0])
    runs = load(directory, "agents.tsv", ("base", *engines), CAPS) + load(
        directory, "wide-agents.tsv", ["wide"], [4096])
    search = {(r["id"], r["lang"], r["engine"]): r for r in searches}
    run = {(r["id"], r["lang"], r["engine"], int(r["budget"])): r for r in runs}
    index = {}
    with (directory / "index.tsv").open() as f:
        for r in csv.DictReader(f, delimiter="\t"):
            task = TASKS[r["id"], "zh"]
            assert task[r["anchor"]] == r["ref"] and task["repo"] == r["repo"]
            index[r["id"], r["anchor"]] = str(int(int(r["chunks"]) > 0))
    for (number, lang), task in TASKS.items():
        m, a, w = (search[number, lang, e] for e in (*engines, "wide"))
        row = dict(key=number + lang, repo=task["repo"], kind=task["kind"],
                   a=task["a"], b=task["b"], chunks="-", files="-", gap="-")
        if task["kind"] != "N":
            row["chunks"] = "".join(index[number, c] for c in "ab")
            row["files"] = "".join(str(int(int(m["rank_" + c]) > 0)) for c in "ab")
            row["gap"] = ("pass" if m["full"] == "11" else
                          "file" if row["files"] != "11" else "snippet")
        row.update(full=m["full"], auggie_full=a["full"], wide_full=w["full"],
                   wide_raw4=w["raw4096"], wide_first4=w["src2048"],
                   wide_agent4=outcome(run[number, lang, "wide", 4096]))
        for cap in CAPS:
            agent = run[number, lang, "memora", cap]
            suffix = str(cap // 1024)
            row["raw" + suffix] = m["raw" + str(cap)]
            if cap == 4096:
                row["first4"] = m["src2048"]
            for col in ("coverage", "calls", "correct"):
                row[col + suffix] = agent[col]
            row["agent" + suffix] = outcome(agent)
            for e in ("base", "auggie"):
                row[e + suffix] = run[number, lang, e, cap]["passed"]
        yield row


def write(rows):
    writer = csv.DictWriter(sys.stdout, fieldnames=rows[0], delimiter="\t", lineterminator="\n")
    writer.writeheader()
    writer.writerows(rows)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, nargs="?", default=HERE)
    parser.add_argument("--audit-index", action="store_true")
    args = parser.parse_args()
    if args.audit_index:
        write(list(audit(args.directory)))
    else:
        rows = list(issues(args.directory))
        write(rows)
        for col in ("gap", "agent2", "agent4", "agent8"):
            for negative in (False, True):
                counts = Counter(r[col] for r in rows if (r["kind"] == "N") == negative)
                print(col, "negative" if negative else "positive", dict(counts), file=sys.stderr)
