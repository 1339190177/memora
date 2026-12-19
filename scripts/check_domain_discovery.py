"""Isolated Rust discovery benchmark. Score only after all three reports exist."""
import argparse
import json
import shutil
import sqlite3
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
MODULES = ("handoff", "memory", "code")


def collect(tmp, args):
    project, db = tmp / "project", tmp / "discovery.db"
    project.mkdir()
    # Source inputs only. Skip docs, prior snapshots, external tests and personal data.
    paths = subprocess.check_output(
        ["git", "ls-files", "-z", "Cargo.toml", *(f"crates/{m}/Cargo.toml" for m in MODULES),
         *(f"crates/{m}/src" for m in MODULES)], cwd=ROOT, text=True).split("\0")
    # Pick up new Rust source files in an uncommitted development checkout.
    paths += subprocess.check_output(
        ["git", "ls-files", "-z", "--others", "--exclude-standard",
         *(f"crates/{m}/src" for m in MODULES)], cwd=ROOT, text=True).split("\0")
    for path in sorted(set(paths) - {""}):
        source = ROOT / path
        if source.suffix not in {'.rs', '.toml', '.sql'} or not source.is_file() or source.is_symlink():
            continue
        (project / path).parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source, project / path)
    for cmd in [["init", "-q"], ["add", "."], ["-c", "user.name=Test",
                "-c", "user.email=test@example.org", "commit", "-qm", "Frozen fixture"]]:
        subprocess.run(["git", *cmd], cwd=project, check=True)
    base = [args.binary, "--project", project, "--db", db, "knowledge"]
    results = {}
    for module in MODULES:
        cmd = [*base, "discover", "--scope", f"crates/{module}"]
        if args.llm_port:
            cmd.extend(["--llm-port", str(args.llm_port), "--limit", str(args.limit), "--stage"])
        raw = subprocess.check_output(cmd)
        if args.out:
            args.out.mkdir(parents=True, exist_ok=True)
            (args.out / f"{module}.json").write_bytes(raw)
        results[module] = json.loads(raw)
    subprocess.run([*base, "build"], stdout=subprocess.DEVNULL, check=True)
    with sqlite3.connect(db) as conn:
        assert not conn.execute("SELECT 1 FROM knowledge_node WHERE present=1 "
                                "AND source LIKE 'claim:%' AND review_state!='pending'").fetchone()
        assert conn.execute("SELECT count(*) FROM memory").fetchone()[0] == 0
    return results


def score(reports):
    for module, data in reports.items():
        ops = data["operations"]
        facts = sum(len(o["facts"]) for o in ops)
        patterns = sum(len(o["candidates"]) for o in ops)
        for op in ops:
            assert op["path"].startswith(f"crates/{module}/")
            ids = {f["id"] for f in op["facts"]}
            for proposal in op["candidates"]:
                assert proposal["fact_ids"] and set(proposal["fact_ids"]) <= ids
        print(f"{module}: {facts} facts, {patterns} static proposals, "
              f"{data['staged'] or 0} staged model proposals, {len(data['model_errors'])} errors")

    def has(module, operation, pattern, *terms):
        matches = [candidate for op in reports[module]["operations"] if op["operation"] == operation
                   for candidate in op["candidates"] if candidate["pattern"] == pattern]
        assert any(all(t in c["statement"] for t in terms) for c in matches), (operation, terms)

    has("handoff", "WorkStore::complete", "event", "work_item_closed=false")
    has("handoff", "WorkStore::refresh", "branch_check", "if current.status", "require_lease_owner")
    has("handoff", "WorkStore::refresh", "branch_check", "else of current.status", "require_refresh_actor")
    has("handoff", "WorkStore::complete", "guarded_write", "require_version", "require_lease_owner")
    for action, state in [("Approve", "Active"), ("Reject", "Rejected"),
                          ("Revoke", "Revoked"), ("Reopen", "Pending")]:
        has("memory", "Memory::transition", "mapping", action, f"Ok({state})")
    has("memory", "Memory::transition", "branch_check", "Approve", "current == self.replaces")
    has("memory", "MemoryStore::propose", "branch_check", "prev.topic == p.topic")
    has("code", "AutoQueue::commit", "checks", "batch.0.len() == vectors.len()")
    has("code", "AutoQueue::commit", "branch_check", "n == 1")
    has("code", "CodeIndex::dependencies", "branch", "verify", "edge.source", "edge.target")
    print("PASS: regression expectations evaluated after discovery")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/memora")
    parser.add_argument("--llm-port", type=int)
    parser.add_argument("--limit", type=int, default=5)
    parser.add_argument("--out", type=Path)
    options = parser.parse_args()
    with tempfile.TemporaryDirectory() as temp:
        score(collect(Path(temp), options))
