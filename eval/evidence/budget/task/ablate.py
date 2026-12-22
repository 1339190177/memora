"""Compare code.task profiles on pinned trees. Auggie requires explicit opt-in."""
import argparse
import csv
import os
from pathlib import Path
import subprocess
import sys

import check

TINY = "9b652b09fb1a19940470fa86f34910ae0b859cd9"
PROFILES = {
    # query dictionary, dense, rerank, offline index
    "baseline": (0, 0, 0, 0),
    "dict": (1, 0, 0, 0),
    "dense": (0, 1, 0, 0),
    "hybrid": (1, 1, 0, 0),
    "rerank": (1, 1, 1, 0),
    "expand": (0, 0, 0, 1),
    "offline": (1, 0, 0, 1),
    "all": (1, 1, 1, 1),
}


def cloud(project, cases):
    # Only the exact public snapshot may be indexed. Use a disposable copy
    # without the original .git or any local untracked files.
    import tempfile
    sys.path[:0] = [str(check.HERE.parents[2]), str(check.HERE.parents[1])]
    os.environ["MEMORA_EVAL_TOKENIZER"] = "cl100k_base"
    import compare
    from context import lines, clip
    tree = subprocess.check_output(["git", "-C", project, "rev-parse", "HEAD^{tree}"],
                                   text=True).strip()
    if tree != TINY:
        raise ValueError("expected the public TinyDB snapshot")
    pairs = [(case, lang) for case in cases for lang in ("en", "zh")]
    compare.CASES = [{"query": case[lang]} for case, lang in pairs]

    def score(i, result, ms):
        case, lang = pairs[i]
        if result.get("isError"):
            raise RuntimeError("Auggie retrieval failed")
        text = "\n".join(b["text"] for b in result["content"] if b["type"] == "text")
        if "Path: " not in text:
            raise ValueError("missing paths")
        seen = {(p, n, line.strip()) for p, n, line in lines(clip(text, 8192))}
        bits = ""
        for ref in case["refs"].split():
            path, n = ref.rsplit(":", 1)
            line = (repo / path).read_text().splitlines()[int(n) - 1].strip()
            bits += str(int((path, int(n), line) in seen))
        yield dict(key="tiny" + case["id"] + lang, hits=bits)

    with tempfile.TemporaryDirectory() as tmp:
        repo = Path(tmp).resolve()
        archive = subprocess.check_output(["git", "-C", project, "archive", TINY])
        subprocess.run(["tar", "-xf", "-"], input=archive, cwd=repo, check=True)
        subprocess.run(["git", "init", "-q"], cwd=repo, check=True)
        subprocess.run(["git", "add", "-f", "."], cwd=repo, check=True)
        if subprocess.check_output(["git", "write-tree"], cwd=repo, text=True).strip() != TINY:
            raise ValueError("archive contents changed")
        return list(compare.augment(repo, score, require_index=True))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("project", type=Path)
    parser.add_argument("profile", choices=[*PROFILES, "auggie"])
    parser.add_argument("output", type=Path)
    parser.add_argument("--binary", type=Path, default=Path("target/debug/memora"))
    parser.add_argument("--tinydb", action="store_true")
    args = parser.parse_args()
    if args.output.exists():
        parser.error("choose a new output path")
    project = args.project.resolve()
    if args.tinydb:
        cases = check.read(check.HERE / "tinydb.tsv")
    else:
        cases = [c for c in check.read(check.HERE.parent / "cases.tsv") if c["refs"]]
    if args.profile == "auggie":
        if not args.tinydb:
            parser.error("Auggie requires --tinydb")
        rows = cloud(project, cases)
    else:
        dictionary, dense, rerank, expansion = PROFILES[args.profile]
        env = dict(os.environ, MEMORA_CODE_DICTIONARY=str(dictionary),
                   MEMORA_CODE_RERANK=str(rerank), MEMORA_CODE_EXPANSION=str(expansion))
        rows = check.capture(project, args.binary.resolve(), cases, env=env, semantic=bool(dense),
                             tree=TINY if args.tinydb else check.TREE,
                             prefix="tiny" if args.tinydb else "rust", variants=["task-8192"])
    assert len(rows) == 2 * len(cases)
    with args.output.open("x", encoding="utf-8", newline="") as stream:
        writer = csv.DictWriter(stream, fieldnames=["key", "hits"], extrasaction="ignore",
                                delimiter="\t", lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)
    for lang in ("zh", "en"):
        print(args.profile, lang, sum(set(r["hits"]) == {"1"} for r in rows
                                     if r["key"].endswith(lang)), "/", len(cases))


if __name__ == "__main__":
    main()
