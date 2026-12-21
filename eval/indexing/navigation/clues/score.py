"""Recalculate all paired metrics from the two saved rank tables."""
import csv
import json
import statistics
from pathlib import Path


def read(name, count):
    with Path(__file__).with_name(name).open() as stream:
        rows = list(csv.DictReader(stream, delimiter="\t"))
    assert len(rows) == len({r["id"] for r in rows}) == count
    return rows


pero = read("pero.tsv", 48)
multi = read("multi.tsv", 29)
for key in list(multi[0])[2:]:
    covered = {"zh": 0, "en": 0}
    sizes = []
    top5 = 0
    for row in pero:
        rank, start, end, size = json.loads(row[key])
        a, b = json.loads(row["gold"])
        if rank:
            top5 += rank <= 5
            sizes.append(size)
            covered[row["lang"]] += start <= a and b <= end
    print(key, "Pero", covered, "files top5/top12", top5, len(sizes),
          "bytes median/total", statistics.median(sizes), sum(sizes))
    ranks = [json.loads(row[key]) for row in multi]
    hits = [sum(0 < i <= 5 for i in r) for r in ranks]
    recall = statistics.mean(h / len(r) for h, r in zip(hits, ranks))
    ideal = statistics.mean(min(5, sum(i > 0 for i in r)) / len(r) for r in ranks)
    print(key, "ContextBench top1/hit5/full5", sum(1 in r for r in ranks),
          sum(h > 0 for h in hits), sum(h == len(r) for h, r in zip(hits, ranks)),
          "recall@5", f"{recall:.2%}", "oracle@5 from 12", f"{ideal:.2%}")

def hits_at_five(row, key):
    return sum(0 < rank <= 5 for rank in json.loads(row[key]))


for row in multi:
    before, after = (hits_at_five(row, key) for key in ("baseline", "candidate"))
    if before != after:
        print(row["id"], "files in top 5", before, "->", after)
