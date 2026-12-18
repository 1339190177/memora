"""Verify an isolated Memora 35B timing repeat, run auto then always on a fresh server."""

import csv
import re
import sys
from pathlib import Path

from report import HERE, rows


def main(folder):
    counts = iter(
        int(t)
        for t in re.findall(
            r"prompt eval time = .*?ms /\s+(\d+) tokens",
            (folder / "server.log").read_text(),
        )
    )
    original = [
        r
        for r in rows(HERE / "results.tsv")
        if r["repository"] == "memora" and r["model"] == "35B"
    ]
    paired = {}
    for mode in ("auto", "always"):
        recorded = [r for r in original if r["mode"] == mode]
        repeat = rows(folder / f"memora-35B-{mode}.tsv")
        for a, b in zip(recorded, repeat, strict=True):
            if any(a[k] != b[k] for k in b if k != "ms"):
                raise ValueError(f"Changed ranking on question {b['id']}")
            key = b["id"]
            row = paired.setdefault(key, {"id": key})
            row[f"{mode}_ms"] = b["ms"]
            row[f"{mode}_tokens"] = next(counts) if b["status"] == "selected" else 0
    if next(counts, None) is not None or len(paired) != 80:
        raise ValueError("Unexpected request or question count")
    writer = csv.DictWriter(
        sys.stdout, list(paired["1"]), delimiter="\t", lineterminator="\n"
    )
    writer.writeheader()
    for row in paired.values():
        if row["auto_tokens"] not in (0, row["always_tokens"]):
            raise ValueError("Prompt token mismatch")
        writer.writerow(row)


if __name__ == "__main__":
    main(Path(sys.argv[1]))
