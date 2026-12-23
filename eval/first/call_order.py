"""Check call-order ranking with an existing local embedding server and disposable Git repos."""
import argparse
import json
from pathlib import Path
import subprocess
import tempfile


def queries(x, y):
    return [
        f"Trace {x} and {y}",
        f"Trace {x} and {y}.",
        f"Which module handles {x} and {y}?",
        f"追踪 {x}、{y} 的顺序。",
        f"查看 {x} 和 {y} 的调用顺序",
        f"Storage bug\nWhere do we {x} and {y}",
        f"Trace {x} and {y} [link](old_receiver)",
        f"Trace {x} and {y} without oldReceiver",
        f"Trace {x} and {y} `cache.old_receiver`",
    ]


def evaluate(root, binary, actions, swap):
    repo = root / "repo"
    subprocess.run(["git", "init", "-q", repo], check=True)
    names = ("alpha", "beta")
    if swap:
        names = names[::-1]
    cases = [(names[0], *actions), (names[1], *reversed(actions))]
    for name, x, y in cases:
        (repo / f"{name}.py").write_text(
            f"def {name}(client):\n    client.{x}()\n    client.{y}()\n", encoding="utf-8")
    subprocess.run(["git", "add", "."], cwd=repo, check=True)

    def run(*args):
        return json.loads(subprocess.check_output([
            binary, "--project", repo, "--home", root / "home", "--db", root / "db", *args
        ], timeout=60))

    if run("code-index", "--embed")["embedded"] != len(cases):
        raise RuntimeError("Expected both functions to be embedded")
    results = []
    for name, x, y in cases:
        for query in queries(x, y):
            response = run("code", query)
            if not response["semantic"] or response["offline"] or response["stale"]:
                raise RuntimeError(f"Invalid semantic response for {query!r}")
            hits = response["hits"]
            actual = hits[0]["name"] if hits else None
            results.append(actual == name)
            if actual != name:
                print(f"{query!r} expected {name}, got {actual}")
    return sum(results), len(results)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    args = parser.parse_args()
    failed = False
    for pair in [("store", "decode"), ("hydrate", "publish")]:
        for swapped in (False, True):
            with tempfile.TemporaryDirectory() as temp:
                correct, total = evaluate(Path(temp), args.binary.resolve(), pair, swapped)
            print(pair, f"swapped={swapped}", f"{correct}/{total}")
            failed |= correct != total
    raise SystemExit(int(failed))
