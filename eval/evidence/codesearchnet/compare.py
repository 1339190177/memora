"""Compare saved task-context responses. Emit only IDs and measurements."""

import csv
import json
import sys
from pathlib import Path

writer = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
writer.writerow(
    [
        "group",
        "key",
        "budget",
        "rank_before",
        "rank_after",
        "lines",
        "before",
        "after",
        "bytes_before",
        "bytes_after",
    ]
)
for group in ("dev", "blind"):
    cases = json.loads(Path(group + ".json").read_text())

    def read(tag, group=group):
        return [
            json.loads(line)
            for line in Path(f"{group}.{tag}.jsonl").read_text().splitlines()
        ]

    for case, a, b in zip(cases, read("base"), read("a"), strict=True):
        assert case["key"] == a["key"] == b["key"]
        lines = case["end"] - case["start"] + 1
        for budget in ["2048", "4096"]:
            writer.writerow(
                [
                    group,
                    a["key"],
                    budget,
                    a["rank"],
                    b["rank"],
                    lines,
                    lines - len(a[budget]),
                    lines - len(b[budget]),
                    a["wire" + budget]["used_bytes"],
                    b["wire" + budget]["used_bytes"],
                ]
            )
