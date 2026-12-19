"""Generate the locked Pero set from a structural index, before any queries."""

import csv
import hashlib
import json
import re
import sqlite3
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path[:0] = [str(HERE.parent), str(HERE.parents[1])]
from cost.generate import ask
from expanded_replay import cases as descriptions
from p0 import go_cases
from schedule import groups


def draw(root, db, port):
    prior = [q for g in groups() for _, _, q in g]
    with (HERE / "pilot" / "cases.tsv").open() as stream:
        prior.extend(csv.DictReader(stream, delimiter="\t"))
    seen = {q["path"] for q in prior + descriptions(root) + list(go_cases(root))[:40]}
    asked = {q["query"] for q in prior}
    pools = {k: [] for k in ("Rust", "JS_TS", "Python", "Go")}
    sql = """SELECT f.path,s.name,s.first_line,s.last_line FROM code_symbol s
             JOIN code_file f ON f.id=s.file WHERE s.kind='function'
             AND s.is_test=0 AND s.last_line-s.first_line BETWEEN 11 AND 74"""
    with sqlite3.connect(db) as conn:
        for path, name, line, end in conn.execute(sql):
            if (
                path in seen
                or not name.isidentifier()
                or name.startswith(("test_", "Test"))
                or re.search(
                    r"(^|[./_-])(tests?|spec|fixtures?|generated|vendor|benchmarks?|examples?|mocks?|third.party|dist)([./_-]|$)",
                    path.lower(),
                )
            ):
                continue
            lane = {".go": "Go", ".py": "Python", ".rs": "Rust"}.get(
                Path(path).suffix, "JS_TS"
            )
            key = hashlib.sha256(
                f"pero-blind-v6/{path}:{name}:{line}".encode()
            ).digest()
            pools[lane].append((key, path, name, line, end))
    for pool in pools.values():
        pool.sort(reverse=True)
    out = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    out.writerow(["id", "group", "lang", "path", "symbol", "line", "end", "query"])
    for block in range(12):
        for offset, (group, pool) in enumerate(pools.items()):
            zh = (block + offset) % 2 == 0
            while pool:
                _, path, name, line, end = pool.pop()
                if path in seen:
                    continue
                seen.add(path)
                lines = (root / path).read_text().splitlines()
                body = "\n".join(lines[line - 1 : end])
                if len(body) > 4500 or re.search(
                    r"#\[(?:\w+::)?test\b", "\n".join(lines[max(0, line - 4) : line])
                ):
                    continue
                for seed in (42, 43):
                    try:
                        q = ask(port, body, zh, seed)
                    except json.JSONDecodeError:
                        continue
                    if (
                        q in asked
                        or not q.endswith(("？", "。", "?"))
                        or re.search(
                            r"provided code|this (?:method|snippet)|above code|given (?:function|code)|所给代码|给定的代码",
                            q,
                            re.IGNORECASE,
                        )
                        or not (20 if zh else 55) <= len(q) <= 300
                        or bool(re.search("[一-龥]", q)) != zh
                        or re.search(
                            r"(?<![a-z0-9_])" + re.escape(name) + r"(?![a-z0-9_])",
                            q,
                            re.IGNORECASE,
                        )
                        or Path(path).name.lower() in q.lower()
                        or re.search(
                            r"this (function|code)|following code|以下代码|下列代码|这段代码|这个函数|该函数|上述代码",
                            q,
                            re.IGNORECASE,
                        )
                    ):
                        continue
                    asked.add(q)
                    out.writerow(
                        [
                            block * 4 + offset + 1,
                            group,
                            "zh" if zh else "en",
                            path,
                            name,
                            line,
                            end,
                            q,
                        ]
                    )
                    sys.stdout.flush()
                    break
                else:
                    continue
                break
            else:
                raise ValueError(group)


if __name__ == "__main__":
    draw(Path(sys.argv[1]), Path(sys.argv[2]), int(sys.argv[3]))
