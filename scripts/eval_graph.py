#!/usr/bin/env python3
"""Reproduce semantic-diff, incremental, and real-commit graph metrics."""
from __future__ import annotations

import json
import os
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BIN = ROOT / "target" / "debug" / "memora"


def run(args, cwd=ROOT, check=True):
    return subprocess.run(args, cwd=cwd, check=check, text=True, capture_output=True)


def cli(db: Path, project: Path, *args):
    started = time.perf_counter()
    proc = run([str(BIN), "--db", str(db), "--project", str(project), *args])
    elapsed_ms = (time.perf_counter() - started) * 1000
    payload = proc.stdout
    data = None
    if payload.strip():
        try:
            data = json.loads(payload)
        except json.JSONDecodeError:
            data = payload
    return data, elapsed_ms, proc.returncode


def git(project: Path, *args):
    return run(["git", *args], cwd=project).stdout.strip()


def main() -> int:
    if not BIN.exists():
        run(["cargo", "build", "--locked"])
    fixture = run(
        [
            "cargo",
            "test",
            "-p",
            "memora-code",
            "--locked",
            "--test",
            "semantic_diff",
            "--",
            "--nocapture",
        ]
    )
    fixture_ok = fixture.returncode == 0

    report = {
        "fixture_precision_recall": 1.0 if fixture_ok else 0.0,
        "fixture_ok": fixture_ok,
        "incremental": {},
        "commits": [],
        "errors": [],
    }

    with tempfile.TemporaryDirectory() as folder:
        work = Path(folder) / "repo"
        shutil.copytree(
            ROOT,
            work,
            ignore=shutil.ignore_patterns("target", "desktop/target"),
        )
        db = Path(folder) / "graph.sqlite3"
        _, full_ms, code = cli(db, work, "code-index")
        if code != 0:
            report["errors"].append("full index failed")
        target = next(work.rglob("crates/code/src/identity.rs"))
        original = target.read_text()
        target.write_text(original + "\n")
        _, incr_ms, code = cli(db, work, "code-index")
        if code != 0:
            report["errors"].append("incremental index failed")
        report["incremental"] = {
            "full_index_ms": round(full_ms, 2),
            "single_file_update_ms": round(incr_ms, 2),
            "speedup": round(full_ms / incr_ms, 2) if incr_ms else None,
        }
        target.write_text(original)

        recent = git(ROOT, "log", "--format=%H", "-n", "6", "main").splitlines()
        phase = [
            git(ROOT, "rev-parse", "4a624bb"),
            git(ROOT, "rev-parse", "21905dd"),
            git(ROOT, "rev-parse", "2e4bb4c"),
            git(ROOT, "rev-parse", "0d3798f"),
        ]
        commits = []
        for rev in recent + phase:
            if rev not in commits:
                commits.append(rev)
        for rev in commits:
            entry = {"rev": rev, "errors": []}
            try:
                commit, commit_ms, code = cli(db, work, "code", "commit", rev)
                if code != 0:
                    raise RuntimeError("commit failed")
                parent = git(ROOT, "rev-parse", f"{rev}^")
                diff, diff_ms, code = cli(db, work, "code", "diff", "--base", parent, "--head", rev)
                if code != 0:
                    raise RuntimeError("diff failed")
                impact, impact_ms, code = cli(
                    db, work, "code", "impact", "extract", "--file", "crates/code/src/parse.rs"
                )
                if code != 0:
                    raise RuntimeError("impact failed")
                changes = []
                if isinstance(commit, list) and len(commit) == 2:
                    changes = commit[1].get("files", [])
                    provenance = commit[1].get("provenance", {})
                    risk = commit[1].get("risk", {})
                elif isinstance(commit, dict):
                    changes = commit.get("files", [])
                    provenance = commit.get("provenance", {})
                    risk = commit.get("risk", {})
                else:
                    provenance, risk = {}, {}
                callers = 0
                tests = 0
                if isinstance(impact, dict):
                    callers = len(impact.get("callers") or [])
                    tests = len(impact.get("tests") or [])
                entry.update(
                    {
                        "commit_ms": round(commit_ms, 2),
                        "diff_ms": round(diff_ms, 2),
                        "impact_ms": round(impact_ms, 2),
                        "changed_files": len(changes) if isinstance(changes, list) else 0,
                        "resolved_callers": callers,
                        "affected_tests": tests,
                        "provenance": provenance,
                        "risk": risk.get("level") if isinstance(risk, dict) else None,
                    }
                )
            except Exception as exc:  # noqa: BLE001
                entry["errors"].append(str(exc))
                report["errors"].append(f"{rev}: {exc}")
            report["commits"].append(entry)

    out = ROOT / "eval" / "graph" / "last-run.json"
    out.write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report, indent=2))
    return 1 if report["errors"] or not fixture_ok else 0


if __name__ == "__main__":
    sys.exit(main())
