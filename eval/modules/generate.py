"""Third public cross-repository set. Never use search results for sampling."""

import csv
import hashlib
import json
import re
import sys
from collections import Counter
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from recall.generate import ask, targets


def generate(root, port):
    previous = set()
    for suite in ("cost", "recall"):
        with (HERE.parent / suite / (root.name + ".tsv")).open() as fp:
            previous.update(
                (r["path"], r["symbol"]) for r in csv.DictReader(fp, delimiter="\t")
            )
    out = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    out.writerow(["path", "symbol", "query", "line"])
    seen = Counter()
    # Order files independently of their number of functions. Prefer a new file.
    pool = {}
    for path, name, start, body in targets(root, set(), version="cross-v3"):
        if (path, name) not in previous:
            pool.setdefault(path, []).append((name, start, body))
    order = sorted(
        pool, key=lambda p: hashlib.sha256(("files-v3/" + p).encode()).digest()
    )
    used = {path for path, _ in previous}
    order.sort(key=lambda p: p in used)
    count = 0
    for round_id in range(2 if root.name == "entrix" else 1):
        for path in order:
            if seen[path] != round_id:
                continue
            while pool[path] and seen[path] == round_id:
                name, start, body = pool[path].pop(0)
                if (path, name) in previous:
                    continue
                zh = count % 2 == 0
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
                    out.writerow([path, name, q, start])
                    sys.stdout.flush()
                    seen[path] += 1
                    previous.add((path, name))
                    count += 1
                    break
            if count == 20:
                return
    raise ValueError("Insufficient unseen questions")


if __name__ == "__main__":
    generate(Path(sys.argv[1]), int(sys.argv[2]))
