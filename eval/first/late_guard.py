"""Measure guard selection among high-overlap distractors using a local embedding server."""
import argparse
import json
from pathlib import Path
import subprocess
import tempfile


def evaluate(root, binaries, count):
    repo = root / "repo"
    subprocess.run(["git", "init", "-q", repo], check=True)
    for i in range(count):
        (repo / f"module{i}.py").write_text(
            f'def validate_{i}(tenantId):\n    """Where is tenantId validated?"""\n    return tenantId\n')
    (repo / "gate.py").write_text(
        "def gate(tenantId):\n    if tenantId:\n        return True\n    return False\n")
    subprocess.run(["git", "add", "."], cwd=repo, check=True)

    def run(binary, *args):
        return json.loads(subprocess.check_output([
            binary, "--home", root / "home", "--db", root / "db", "--project", repo, *args
        ], timeout=90))

    if run(binaries[-1], "code-index", "--embed")["embedded"] != count + 1:
        raise RuntimeError("Incomplete semantic index")
    queries = [
        "Where is tenantId validated?", "Which function validates tenantId?",
        "Where is tenantId checked?", "哪里检查 tenantId？", "验证 tenantId",
    ]
    control = "Where is tenantId tested?"
    for binary in binaries:
        correct = 0
        for query in [*queries, control]:
            r = run(binary, "code", query, "--limit", "12")
            if not r["semantic"] or r["offline"] or r["stale"]:
                raise RuntimeError(f"Invalid semantic response for {query!r}")
            hits = r["hits"]
            rank = next((i for i, h in enumerate(hits, 1) if h["name"] == "gate"), None)
            behavior = bool(hits) and hits[0].get("implementation_basis") == "behavior"
            print(binary.name, query, rank, behavior)
            if query == control:
                if behavior:
                    raise RuntimeError("Test request reranked as implementation")
            else:
                correct += rank == 1 and behavior
        print(binary.name, f"{correct}/{len(queries)}")
    return correct == len(queries)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path, nargs="+", help="Put the candidate last")
    parser.add_argument("--distractors", type=int, default=96)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        ok = evaluate(Path(tmp), [p.resolve() for p in args.binary], args.distractors)
    raise SystemExit(int(not ok))
