"""Sample 40 additional Pero queries without inspecting retrieval results.

Use a clean single-project fixture at pero/{db,source}. The local teacher is
the same Llama 3.1 8B used for the three earlier cross-repository suites.
"""

import csv
import hashlib
import json
import re
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from recall.generate import ask, targets


def generate(root, port):
    if root.name != "pero":
        raise ValueError("Expected the pinned Pero fixture")
    seen = set()
    for suite in ("cost", "recall", "modules"):
        with (HERE.parent / suite / "pero.tsv").open() as f:
            seen.update(r["path"] for r in csv.DictReader(f, delimiter="\t"))
    pool = {}
    for path, name, start, body in targets(root, seen, version="index-v4"):
        pool.setdefault(path, []).append((name, start, body))
    writer = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    writer.writerow(["path", "symbol", "query", "line"])
    count = 0
    for path in sorted(
        pool, key=lambda p: hashlib.sha256(("index-files-v4/" + p).encode()).digest()
    ):
        zh = count % 2 == 0
        for name, start, body in pool[path]:
            for seed in range(42, 46):
                try:
                    q = ask(port, body, zh, seed)
                except json.JSONDecodeError:
                    continue
                if (
                    not (24 if zh else 65) <= len(q) <= 320
                    or bool(re.search("[一-龥]", q)) != zh
                    or re.search(
                        r"(?<![a-z0-9_])" + re.escape(name) + r"(?![a-z0-9_])",
                        q,
                        re.IGNORECASE,
                    )
                    or Path(path).name.lower() in q.lower()
                    or re.search(
                        "this function|this code|following code|以下代码|下列代码|这段代码|这个函数",
                        q,
                        re.IGNORECASE,
                    )
                ):
                    continue
                writer.writerow([path, name, q, start])
                sys.stdout.flush()
                count += 1
                break
            else:
                continue
            break
        if count == 40:
            return
    raise ValueError("Insufficient distinct files")


if __name__ == "__main__":
    generate(Path(sys.argv[1]), int(sys.argv[2]))
