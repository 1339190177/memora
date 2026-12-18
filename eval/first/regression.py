"""Old question sets, no chat model. Keep out of held-out results."""
import argparse
import csv
from pathlib import Path

from bench import HERE, key, read, run


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__)
    for name in ["work", "baseline", "first", "out"]:
        ap.add_argument("--" + name, type=Path, required=True)
    args = ap.parse_args()
    with (args.out / "regression.tsv").open("w") as out:
        w = csv.writer(out, delimiter="\t", lineterminator="\n")
        w.writerow("suite id provider file1 symbol_rank12 first".split())
        for suite in ["rerank", "graph", "p1"]:
            for i, case in enumerate(read(HERE.parent / suite / "cases.tsv"), 1):
                target = f"{case['path']}:{case['line']}:{case['symbol']}"
                for provider, binary in [("p1", args.baseline), ("first", args.first)]:
                    result = run(args.work, binary, "code", case["query"], "--limit", "12")
                    assert result["semantic"] and not (result["stale"] or result["history"] or result["offline"])
                    keys = list(map(key, result["hits"]))
                    rank = keys.index(target)+1 if target in keys else 0
                    w.writerow([suite, i, provider, int(result["hits"][0]["path"] == case["path"]),
                                rank, keys[0]])
