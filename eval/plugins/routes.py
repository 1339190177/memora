"""Compare observed Memora guide reads with the frozen modes, independently of grades."""

import argparse
import csv
import sys
from pathlib import Path

from run import rows
from score_pairs import table


def compare(trials, expected):
    primary = set(expected.values())
    for case, mode in expected.items():
        trial = trials[case + "-m"]
        if trial["status"] != "ok":
            yield [case, mode, trial["status"], "-", "-", "-", "-"]
            continue
        guides = [
            guide.removesuffix(".md")
            for guide in trial["references"].split(",")
            if guide.endswith(".md") and guide.removesuffix(".md") in primary
        ]
        first = next(iter(guides), "-")
        yield [
            case,
            mode,
            first,
            int(first == mode),
            int(mode in guides),
            trial["skill_read"],
            int(int(trial["mcp_nonempty"]) > 0),
        ]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("results", type=Path)
    args = parser.parse_args()
    expected = {
        suite + "-" + row["id"]: row["mode"]
        for suite in ("modes", "fresh")
        for row in rows(suite + ".tsv")
        if row["mode"] not in ("simple", "skip")
    }
    out = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    out.writerow(
        [
            "case",
            "expected",
            "first_primary",
            "first_match",
            "any_match",
            "skill",
            "candidate",
        ]
    )
    out.writerows(compare(table(args.results, "case-arm"), expected))


if __name__ == "__main__":
    main()
