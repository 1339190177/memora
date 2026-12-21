"""Prepare public snapshots and isolated Memora indexes in a new working directory."""
import argparse
import json
import sqlite3
import subprocess
from pathlib import Path

from retrieve import REPOS, check

PUBLIC = {
    "requests": ("psf/requests", "v2.32.5"),
    "cobra": ("spf13/cobra", "v1.9.1"),
    "express": ("expressjs/express", "4.21.2"),
}


def prepare(port):
    for directory in ("projects", "sources", "final/home"):
        Path(directory).mkdir(parents=True)
    for repo, (slug, tag) in PUBLIC.items():
        source = Path("sources", repo).resolve()
        copy = Path("projects", repo).resolve()
        subprocess.run(["git", "clone", "--depth", "1", "--branch", tag,
                        f"https://github.com/{slug}.git", source], check=True)
        check(repo, source)
        subprocess.run(["git", "clone", "--no-hardlinks", source, copy], check=True)
        subprocess.run(["git", "-C", copy, "remote", "remove", "origin"], check=True)
        check(repo, copy)
        print(repo, REPOS[repo], flush=True)
        db = Path("final", repo + ".sqlite").resolve()
        cmd = ["build/release/memora", "--db", db, "--home", Path("final/home").resolve(),
               "--project", source]
        scan = json.loads(subprocess.check_output([*cmd, "scan"]))
        assert scan["observations"] == 0
        settings = json.dumps(dict(embedding=port, chat=18884, model=""))
        with sqlite3.connect(db) as conn:
            conn.execute("INSERT OR REPLACE INTO local_models VALUES(1,?)", (settings,))
        subprocess.run([*cmd, "code-index", "--embed"], check=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--embedding-port", type=int, default=18885)
    prepare(parser.parse_args().embedding_port)
