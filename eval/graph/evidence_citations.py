"""Compare deterministic Markdown -> code definition sites with Graphify v8.

This is a targeted, positive-only capability check. No model, embeddings,
network, or user checkout edits. A miss is not proof of a wrong edge.
"""
import argparse
from collections import defaultdict
from contextlib import redirect_stdout
import csv
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from evidence import CASES, command

PATTERNS = {
    "memora": ["*.rs", "*.md"],
    "pero": ["agent/harness/go/*.go", "agent/harness/go/*.md"],
}


def line(row):
    if row.get("line"):
        return row["line"]
    loc = re.match(r"L(\d+)", row.get("source_location", ""))
    return int(loc.group(1)) if loc else None


def references(nodes, edges):
    by_id = {n["id"]: n for n in nodes}
    hits = defaultdict(set)
    for edge in edges:
        if edge["relation"].lower() != "references":
            continue
        # Upstream may also emit references to files outside the selected
        # slice. Only in-slice definitions can satisfy a labelled site.
        target = by_id.get(edge["target"])
        if target is None:
            continue
        if target.get("kind") != "code_symbol" and target.get("file_type") != "code":
            continue
        if target["label"] == Path(target["source_file"]).name:
            continue
        hits[edge["source_file"], line(edge)].add(
            (target["source_file"], line(target), target["label"]))
    return hits


def check(binary, parent, name, repo):
    from graphify.extract import extract

    root = parent / "checkout"
    subprocess.run(["git", "clone", "-q", "--shared", "--no-checkout", repo.resolve(), root], check=True)
    subprocess.run(["git", "checkout", "-q", CASES[name][0], "--", *PATTERNS[name],
                    ":(exclude)**/vendor/**"], cwd=root, check=True)
    files = subprocess.check_output(["git", "ls-files", "-z"], cwd=root).decode().strip("\0").split("\0")
    with Path(__file__).with_name("evidence-citations.tsv").open(encoding="utf-8") as f:
        rows = [r for r in csv.DictReader(f, delimiter="\t") if r["project"] == name]
    for row in rows:
        mention = row["mention"]
        assert mention in (root / row["document"]).read_text().splitlines()[int(row["line"]) - 1]
        token = re.split(r"::|\.", mention)[-1]
        assert token in (root / row["source"]).read_text().splitlines()[int(row["definition"]) - 1]

    snapshot = parent / "graph.json"
    command(binary, root, "build", "--output", snapshot)
    native = json.loads(snapshot.read_bytes())
    a = references(native["nodes"], native["links"])
    del native
    with redirect_stdout(sys.stderr):
        upstream = extract([root / f for f in files], cache_root=parent / "cache", root=root, parallel=False)
    assert not upstream["failed_sources"], upstream["failed_sources"]
    b = references(upstream["nodes"], upstream["edges"])
    for row in rows:
        site = row["document"], int(row["line"])
        goal = row["source"], int(row["definition"])
        for result, hits in [("memora", a), ("graphify", b)]:
            row[result] = int(any(item[:2] == goal for item in hits[site]))
    print(json.dumps({"project": name, "files": len(files), "cases": len(rows),
                      "memora": sum(r["memora"] for r in rows),
                      "graphify": sum(r["graphify"] for r in rows),
                      "skipped_upstream": len(upstream["skipped_sources"])}), file=sys.stderr)
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--graphify-source", type=Path, required=True)
    for name in CASES:
        parser.add_argument("--" + name, type=Path)
    args = parser.parse_args()
    sys.path.insert(0, str(args.graphify_source.resolve()))
    writer = None
    for name in CASES:
        if repo := getattr(args, name):
            with tempfile.TemporaryDirectory() as tmp:
                rows = check(args.binary.resolve(), Path(tmp), name, repo)
                if writer is None:
                    writer = csv.DictWriter(sys.stdout, fieldnames=rows[0].keys(), delimiter="\t", lineterminator="\n")
                    writer.writeheader()
                writer.writerows(rows)
    if writer is None:
        parser.error("select --memora, --pero or both")


if __name__ == "__main__":
    main()
