"""Summarize the saved paired runs. No source trees or indexes required."""
import csv
import json
import statistics
from pathlib import Path


def table(name, count):
    with Path(__file__).with_name(name).open() as stream:
        rows = list(csv.DictReader(stream, delimiter="\t"))
    assert len(rows) == len({r.get("id", r.get("path")) for r in rows}) == count
    return rows


def covered(row, column):
    rank, start, end, _ = json.loads(row[column])
    a, b = json.loads(row["gold"])
    return 0 < rank <= 12 and start <= a and b <= end


pero = table("pero.tsv", 48)
for col in ("baseline", "existing", "combined", "rebuilt"):
    entries = [json.loads(r[col]) for r in pero]
    sizes = [size for rank, _, _, size in entries if rank]
    print("Pero", col, "top1/5/12", [sum(0 < e[0] <= k for e in entries) for k in (1, 5, 12)],
          "full zh/en", [sum(covered(r, col) for r in pero if r["lang"] == lang)
                         for lang in ("zh", "en")],
          "median/total bytes", statistics.median(sizes), sum(sizes))

multi = table("multi.tsv", 29)
for col in list(multi[0])[2:]:
    ranks = [json.loads(r[col]) for r in multi]
    recall = [sum(0 < i <= 5 for i in row) / len(row) for row in ranks]
    print("ContextBench", col, "top1/5", sum(1 in row for row in ranks),
          sum(v > 0 for v in recall), "full5/12", recall.count(1),
          sum(all(0 < i <= 12 for i in row) for row in ranks),
          "recall@5", f"{statistics.mean(recall):.2%}")

drift = table("drift.tsv", 10)
for col in ("baseline", "candidate"):
    print("Drift", col, sum(r[col] != "current+verified" for r in drift), "of", len(drift))
