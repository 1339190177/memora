"""Compare small edits against fresh indexes including per-edge evidence."""

import argparse
import hashlib
import json
import os
import re
import subprocess
import tempfile
from collections import Counter
from pathlib import Path
from time import perf_counter

from bench import FILE, PERO
from schedule_report import write
from structure_check import CHECKS, fingerprint


def text_samples(root):
    """Short literal fragments, selected without inspecting search results."""
    for kind, pattern in [
        ("sql", r"^(CREATE TABLE [a-z_0-9]+) \("),
        ("md", r"^# ([A-Za-z][A-Za-z0-9 -]{14,42})$"),
    ]:
        paths = subprocess.check_output(
            ["git", "ls-files", "-z", "*." + kind], cwd=root
        )
        candidates = []
        for path in paths.decode().split("\0"):
            if not path:
                continue
            for n, line in enumerate((root / path).read_text().splitlines(), 1):
                match = re.match(pattern, line)
                if match:
                    candidates.append((match[1], path, n))
        counts = Counter(q for q, _, _ in candidates)
        items = sorted(
            (x for x in candidates if counts[x[0]] == 1),
            key=lambda x: hashlib.sha256(x[0].encode()).digest(),
        )
        assert len(items) >= 20
        for i, (q, path, n) in enumerate(items[:20], 1):
            yield kind, i, q, path, n


def text_check(args, root, tmp, db):
    before = tmp / "before"

    def cli(binary, path, *cmd):
        return json.loads(
            subprocess.check_output(
                [binary, "--project", root, "--home", tmp, "--db", path, *cmd]
            )
        )

    cli(args.before, before, "code-index")
    rows = []
    for kind, i, q, path, n in text_samples(root):
        builds = [("base", args.before, before), ("final", args.binary, db)]
        for label, binary, index in builds[:: 1 if i % 2 else -1]:
            start = perf_counter()
            r = cli(binary, index, "code", "--lexical", "--limit", "12", q)
            ms = round((perf_counter() - start) * 1000, 2)
            assert not r["literal_only"] and not r["stale"]
            line = next(
                (
                    k
                    for k, h in enumerate(r["hits"], 1)
                    if h["path"] == path and h["start"] == n
                ),
                0,
            )
            rows.append(
                {"kind": kind, "id": i, "build": label, "line_rank": line, "ms": ms}
            )
    write(args.out.with_name("documents.tsv"), rows)


def compare(args, tmp):
    root = tmp / "pero"
    subprocess.run(
        ["git", "clone", "--local", "--no-hardlinks", "-n", "-q", args.source, root],
        check=True,
    )
    subprocess.run(
        ["git", "-c", "core.hooksPath=/dev/null", "checkout", "-q", "--detach", PERO],
        cwd=root,
        env=dict(os.environ, GIT_LFS_SKIP_SMUDGE="1", GIT_NO_LAZY_FETCH="1"),
        check=True,
    )
    db = tmp / "incremental"

    def build(path):
        cmd = [
            args.binary,
            "--home",
            tmp,
            "--db",
            path,
            "--project",
            root,
            "code-index",
        ]
        return json.loads(subprocess.check_output(cmd))

    CHECKS["evidence"] = """f.path,s.qualified,s.first_line,e.name,e.receiver,e.line,
        e.resolution,e.confidence,e.inference,b.path,m.path FROM code_file f
        JOIN code_symbol s ON f.id=s.file JOIN code_call e ON e.caller=s.id
        LEFT JOIN code_file b ON b.id=e.forwarded LEFT JOIN code_file m ON m.id=e.declared"""
    CHECKS["documents"] = (
        "f.path,t.path,t.body FROM code_file f JOIN code_text t ON t.rowid=f.id"
    )
    CHECKS["go_modules"] = (
        "f.path,m.module FROM code_file f JOIN code_go_module m ON m.file=f.id"
    )
    build(db)
    if args.before:
        text_check(args, root, tmp, db)
    # Rename two definitions and add a new symbol while editing a document.
    go = root / "agent/harness/go/session/context_plan.go"
    md = root / "README.md"
    rs = root / FILE
    original = {path: path.read_bytes() for path in (go, md, rs)}
    assert b"func BuildContextPlan(" in original[go]
    go.write_bytes(
        original[go].replace(b"func BuildContextPlan(", b"func ProbeContextPlan(")
    )
    md.write_bytes(original[md] + b"\n# Memora text probe\n")
    rs.write_bytes(
        original[rs].replace(b"struct AppChatScope ", b"struct ProbeScope ")
        + b"\nfn memora_probe() {}\n"
    )
    rows = []
    for stage in ["edit", "restore"]:
        if stage == "restore":
            for path, data in original.items():
                path.write_bytes(data)
        assert build(db)["updated"] == 3
        fresh = tmp / stage
        build(fresh)
        inc = fingerprint(db, root)
        for table, (count, digest) in fingerprint(fresh, root).items():
            rows.append(
                {
                    "stage": stage,
                    "table": table,
                    "count": count,
                    "equal": (count, digest) == inc[table],
                    "full": digest,
                    "incremental": inc[table][1],
                }
            )
    write(args.out, rows)
    if not all(r["equal"] for r in rows):
        raise RuntimeError([r for r in rows if not r["equal"]])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--before", type=Path)
    for key in ("source", "binary", "out"):
        parser.add_argument("--" + key, type=Path, required=True)
    with tempfile.TemporaryDirectory(prefix="memora-compare-") as folder:
        compare(parser.parse_args(), Path(folder).resolve())
