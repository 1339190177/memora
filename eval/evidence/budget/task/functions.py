"""Measure definition rank separately from the final code.task evidence budget."""
import argparse
import csv
import json
from pathlib import Path
import subprocess
import tempfile
import time

from stages import TREES


def measure(project, binary, semantic):
    for language, tree in TREES.items():
        root = project / language
        assert subprocess.check_output(["git", "-C", root, "rev-parse", "HEAD^{tree}"],
                                       text=True).strip() == tree
        assert not subprocess.check_output(["git", "-C", root, "status", "--porcelain", "--ignored"])
        queries, labels = [json.loads((project / f"{language}.{suffix}").read_text())
                           for suffix in ("questions", "refs")]
        with tempfile.TemporaryDirectory() as tmp:
            db = Path(tmp) / "db"
            cmd = [binary, "--project", root, "--db", db, "--home", Path(tmp) / "home"]
            start = time.perf_counter()
            subprocess.run(cmd + ["code-index"] + (["--embed"] if semantic else []),
                           stdout=subprocess.DEVNULL, check=True)
            print(language, db.stat().st_size, round(time.perf_counter() - start, 2))
            for i, (query, refs) in enumerate(zip(queries, labels, strict=True)):
                data = json.loads(subprocess.check_output(
                    cmd + ["code", "--limit", "32"] + ([] if semantic else ["--lexical"]) + ["--", query]))
                assert data["semantic"] == semantic and not data["offline"]
                path, line = refs.split()[0].rsplit(":", 1)
                rank = next((r for r, h in enumerate(data["hits"], 1)
                             if h["path"] == path and h["start"] == int(line)), 0)
                yield f"{language}{i}en", rank


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("project", "binary", "output"):
        parser.add_argument(name, type=Path)
    parser.add_argument("--semantic", action="store_true")
    args = parser.parse_args()
    ranks = list(measure(args.project.resolve(), args.binary.resolve(), args.semantic))
    with args.output.open("x", newline="") as stream:
        writer = csv.writer(stream, delimiter="\t", lineterminator="\n")
        writer.writerow(("key", "rank"))
        writer.writerows(ranks)
    print({k: sum(0 < r <= k for _, r in ranks) for k in (1, 5, 32)})
