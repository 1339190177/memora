"""Compare two release CLIs on frozen local checkouts, with no external models."""
import csv
import json
import random
import subprocess
import sys
import tempfile
from pathlib import Path
from time import perf_counter

HERE = Path(__file__).resolve().parent
EVAL = HERE.parents[1]


def read(path):
    with path.open(encoding="utf-8") as f:
        return list(csv.DictReader(f, delimiter="\t"))


def questions():
    rows = []
    for name in ("cost/pero", "recall/pero", "modules/pero", "indexing/pero",
                 "indexing/blind/cases", "indexing/shortlist/cases", "first/cases"):
        suite = name.split("/")[0]
        for row in read(EVAL / (name + ".tsv")):
            rows.append(dict(row, id=f"{suite}{len(rows)+1}", key="M" if suite == "first" else "P"))
    assert len(rows) == 194
    controls = [dict(r, id=f"exact{i}", query=r["symbol"]) for i, r in enumerate(rows[::5])]
    return rows + read(HERE / "transfer.tsv") + controls


def query(cmd, row):
    start = perf_counter()
    result = json.loads(subprocess.check_output(
        [*cmd, "code", "--limit", "12", "--lexical", "--", row["query"]], timeout=30
    ))
    ms = round(1000 * (perf_counter() - start), 2)
    if result["stale"] or result["semantic"]:
        raise ValueError(row["id"])
    hits = result["hits"]
    files = list(dict.fromkeys(h["path"] for h in hits))
    file = files.index(row["path"]) + 1 if row["path"] in files else 0
    symbol = next((i for i, h in enumerate(hits, 1)
                   if h["path"] == row["path"] and h["name"].split("::")[-1] == row["symbol"]
                   and h["start"] == int(row["line"])), 0)
    return file, symbol, ms


def replay(base, candidate, root, home):
    def cmd(binary, k):
        return [binary, "--project", root / k, "--home", home, "--db", home / (k + ".db")]

    rows = questions()
    order = rows.copy()
    random.Random(7722603).shuffle(order)
    for key in sorted({row["key"] for row in rows}):
        subprocess.run([*cmd(base, key), "code-index"], check=True, stdout=subprocess.DEVNULL)
    results = {}
    for turn in range(2):
        for j, row in enumerate(order):
            for arm in [(turn+j) % 2, (turn+j+1) % 2]:
                result = query(cmd((base, candidate)[arm], row["key"]), row)
                pair = results.setdefault((row["id"], arm), [])
                if pair and result[:2] != pair[0][:2]:
                    raise ValueError(f"Rank drift for {row['id']}, arm {arm}")
                pair.append(result)
    out = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    out.writerow(["id"] + [f"{arm}_{k}" for arm in ("base", "new")
                            for k in ("file", "symbol", "ms_1", "ms_2")])
    for row in rows:
        values = [row["id"]]
        for arm in (0, 1):
            first, second = results[row["id"], arm]
            values.extend((*first, second[2]))
        out.writerow(values)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        replay(*(Path(arg).resolve(strict=True) for arg in sys.argv[1:]), Path(tmp))
