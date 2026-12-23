"""Compare returned commit IDs and file coverage on an isolated, lexical Git fixture."""
import argparse
import json
from pathlib import Path
import subprocess
import tempfile


def run(binary, home, project, query, budget):
    data = json.loads(subprocess.check_output([
        binary, "--home", home, "--db", home / "index.db", "--project", project,
        "task-context", "--lexical", "--intent", "why", "--budget", str(budget), query,
    ]))
    assert data["used_bytes"] <= data["limit_bytes"] == budget
    return [item["history"] for item in data["evidence"] if item["source"] == "commit"]


def compare(binaries):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        project = root / "project"
        project.mkdir()

        def git(*args):
            return subprocess.check_output([
                "git", "-C", project, "-c", "user.name=Fixture",
                "-c", "user.email=fixture@example.org", "-c", "commit.gpgSign=false",
                *args,
            ], text=True).strip()

        def commit(message):
            git("add", ".")
            git("commit", "-qm", message)
            return git("rev-parse", "HEAD")

        git("init", "-q")
        (project / "history.py").write_text("def shardFence():\n    return 1\n")
        target = commit("Partition writes")
        for n in range(10):
            (project / "cache.py").write_text(f"def purge():\n    return {n}\n")
            commit("cache purge")
        files = {f"ledger_{n}.py" for n in range(6)}
        for name in sorted(files):
            (project / name).write_text("def settle():\n    return 1\n")
        ledger = commit("Atomic ledger settlement")
        queries = [
            "Why cache purge shard_fence?",
            "Why `history` without cache purge?",
            "Inspect history.py\n> cache purge",
            "Explain `shardFence`",
            "为什么 cache purge shard_fence？",
            "查看 `history`，不要 cache purge",
            "查看 history.py\n> cache purge",
            "为什么修改 `shardFence`？",
        ]
        for i, binary in enumerate(binaries):
            home = root / str(i)
            home.mkdir()
            for budget in (1024, 2048, 8192, 65536):
                history = run(binary, home, project, "ledger settlement", budget)
                record = next((c for c in history if c["commit"] == ledger), None)
                visible = {f["path"] for f in record["files"]} if record else set()
                assert visible <= files and (not record or record["partial"] == (visible != files))
                first = []
                for query in queries:
                    hits = run(binary, home, project, query, budget)
                    first.append(bool(hits and hits[0]["commit"] == target))
                print(binary.name, budget, "first en/zh", sum(first[:4]), sum(first[4:]),
                      "mask", "".join(str(int(b)) for b in first), "files", len(visible))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=Path, nargs="+")
    compare(parser.parse_args().binaries)
