"""Replay early stopping from the 2 KB bundle fit and report per-repository outcomes."""
import argparse
from collections import defaultdict
import csv
from pathlib import Path
import sys


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("replay", type=Path)
    args = parser.parse_args()
    cases = defaultdict(dict)
    with args.replay.open() as stream:
        for row in csv.DictReader(stream, delimiter="\t"):
            family = "dual" if row["tokens"] else "bytes"
            caps = cases[row["repo"], row["id"], row["lang"], family]
            cap = int(row["cap"])
            assert cap not in caps
            caps[cap] = row
    groups = defaultdict(list)
    for (repo, _, lang, family), caps in cases.items():
        assert set(caps) == {2048, 4096}
        groups[repo, lang, family].append(caps)
        groups["all", lang, family].append(caps)
    output = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    output.writerow(("repo", "lang", "family", "mode", "cases", "early", "early_incomplete",
                     "coverage_lost", "wide_bytes", "adaptive_bytes", "wide_tokens", "adaptive_tokens"))
    for (repo, lang, family), cases_by_cap in sorted(groups.items()):
        for mode in ("group", "protected"):
            early = incomplete = lost = wide_bytes = adaptive_bytes = wide_tokens = adaptive_tokens = 0
            fit, both = f"{mode}_fits", f"{mode}_both"
            size, tokens = f"{mode}_bytes", f"{mode}_tokens"
            for caps in cases_by_cap:
                small, wide = caps[2048], caps[4096]
                can_stop = small[fit] == "1"
                chosen = small if can_stop else wide
                early += can_stop
                incomplete += can_stop and chosen[both] != "1"
                lost += chosen[both] < wide[both]
                wide_bytes += int(wide[size])
                adaptive_bytes += int(chosen[size])
                wide_tokens += int(wide[tokens])
                adaptive_tokens += int(chosen[tokens])
            output.writerow((repo, lang, family, mode, len(cases_by_cap), early, incomplete, lost,
                             wide_bytes, adaptive_bytes, wide_tokens, adaptive_tokens))


if __name__ == "__main__":
    main()
