"""Replay late lexical cues in an isolated index. Put the candidate binary last."""
import argparse
import json
from pathlib import Path
import subprocess
import tempfile


def evaluate(root, binaries):
    repo = root / "repo"
    subprocess.run(["git", "init", "-q", repo], check=True)
    (repo / "codec.py").write_text(
        "def allocate():\n    return 131072\n\n"
        "def persist(record):\n    return record['watermark']\n\n"
        "def dispatch(engine):\n    return engine.finalize()\n\n"
        "def classify(item):\n    return item.zzLastIdentifier\n"
    )
    subprocess.run(["git", "add", "."], cwd=repo, check=True)

    def run(binary, *args):
        return json.loads(subprocess.check_output([
            binary, "--home", root / "home", "--db", root / "db", "--project", repo, *args
        ], timeout=90))

    run(binaries[-1], "code-index")
    cases = [
        ("key", "filler " * 100, "'watermark'", "persist"),
        ("access", "other.attr " * 100, "engine.finalize", "dispatch"),
        ("identifier", "".join(f"key_{i} " for i in range(300)), "zzLastIdentifier", "classify"),
        ("quantity", "buffer " * 100, "128 KiB", "allocate"),
    ]
    for binary in binaries:
        correct = 0
        for label, prefix, clue, expected in cases:
            for language, verb in [("en", "Find "), ("zh", "查找 ")]:
                for position, text in [("early", clue + " " + prefix), ("late", prefix + clue)]:
                    query = verb + text.strip()
                    assert len(query.encode()) <= 4096
                    result = run(binary, "code", query, "--lexical", "--limit", "12")
                    if result["semantic"] or result["stale"]:
                        raise RuntimeError("Expected a fresh lexical index")
                    rank = next((i for i, h in enumerate(result["hits"], 1)
                                 if h["name"] == expected), None)
                    print(binary.name, label, language, position, rank)
                    correct += rank == 1
        print(binary.name, f"{correct}/{4 * len(cases)}")
    return correct == 4 * len(cases)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path, nargs="+")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        ok = evaluate(Path(tmp), [p.resolve() for p in args.binary])
    raise SystemExit(int(not ok))
