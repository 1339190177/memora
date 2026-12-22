"""A fully labelled synthetic precision check, separate from the public regression sets."""
import argparse
import csv
import os
from pathlib import Path
import subprocess
import tempfile

import check
from structure import LIMITS, report


def fixture(root):
    # Independent public entry points. Every nonblank line belongs to exactly
    # one requested computation or one unrelated computation. Rotate the
    # relevant path, including the last file in sort order.
    cases = []
    for i, name in enumerate(("alpha", "bravo", "cobalt", "delta", "echo", "foxtrot",
                              "gamma", "hotel", "indigo", "juliet", "kilo", "lima")):
        path = f"{name}.py"
        body = [f"def {name}_checksum(payload):",
                "    total = 0", "    for byte in payload:",
                f"        total = (total * {i + 2} + byte) % 65521", "    return total"]
        (root / path).write_text("\n".join(body) + "\n", encoding="utf-8")
        cases.append(dict(id=str(i+1), kind="synthetic", refs=f"{path}:1 {path}:4 {path}:5",
                          en=f"Show the checksum implementation for {name}_checksum only",
                          zh=f"只给出 {name}_checksum 的校验和实现"))
    def git(*args):
        return subprocess.check_output(["git", "-C", root, *args], text=True).strip()
    git("init", "-q")
    git("add", "-f", ".")
    git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
        "-c", "commit.gpgsign=false", "commit", "-qm", "Independent functions")
    return git("rev-parse", "HEAD^{tree}"), cases


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--baseline", action="store_true")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        tree, cases = fixture(root)
        rows = check.capture(root, args.binary.resolve(), cases, tree=tree, prefix="synth",
                             variants=LIMITS, audit=True, env=dict(os.environ,
                             MEMORA_CODE_DICTIONARY="1", MEMORA_EVIDENCE_STRUCTURAL="0" if args.baseline else "1"))
    with args.output.open("x", encoding="utf-8", newline="") as out:
        writer = csv.DictWriter(out, fieldnames=check.FIELDS + ["lines", "outside"],
                                delimiter="\t", lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)
    report(rows)
