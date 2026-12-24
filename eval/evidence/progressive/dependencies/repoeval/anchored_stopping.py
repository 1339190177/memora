"""Replay a stopping rule using captured search edges and small source pages."""

import argparse
from collections import defaultdict
import csv
import json
from pathlib import Path
import re
from statistics import median
import sys

from capture import CAPS, prompt
from score import coverage, memora_rows, read, reference, verify


# Replay supports the extracted cross-file edge types captured in this suite.
EXTRACTED = {"explicit_import", "go_import", "go_package"}
POSITION = re.compile(r"`([^`\n]+):(\d+)`")


def contains(loc, coords, project, cache):
    path = loc["path"]
    start, end = loc["start"], loc["end"]
    # verify() loads the checked-out file if any line from it was captured.
    source = cache.get((project, path), [])
    if not 0 < start <= end <= len(source):
        return False
    points = {(path, line) for line in range(start, end + 1) if source[line - 1].strip()}
    return bool(points) and points <= coords


def anchored(query, hits, coords, project, cache):
    positions = POSITION.findall(query)
    if len(positions) != 1:
        return False
    path, number = positions[0]
    line = int(number)
    if (path, line) not in coords:
        return False
    owners = [hit for hit in hits if hit["path"] == path and hit["kind"] == "function"
              and hit["start"] <= line <= hit["end"]]
    if not owners:
        return False
    owner = min(owners, key=lambda hit: hit["end"] - hit["start"])
    for other in owners:
        if not other["start"] <= owner["start"] <= owner["end"] <= other["end"]:
            return False
        if (other["start"], other["end"]) == (owner["start"], owner["end"]) and other["name"] != owner["name"]:
            return False
    edges = [(target, site) for target in owner["callees"] for site in target.get("call_sites", [])
             if site["line"] == line]
    if len(edges) != 1:
        return False
    target, site = edges[0]
    return (site["resolution"] in EXTRACTED and target["kind"] == "function"
            and target["path"] != path and contains(target, coords, project, cache))


def replay(snapshots, cases, capture, encode):
    items = read(capture)
    queries = {(case["id"], lang) for case in cases.values() for lang in ("en", "zh")}
    search = {}
    pages = {}
    for row in items:
        key = (row["id"], row["lang"])
        if "search" in row:
            if key in search:
                raise ValueError(f"Duplicate search at {key}")
            search[key] = row["search"]["hits"]
        else:
            spec = (*key, row["cap"], row["tokens"])
            if spec in pages:
                raise ValueError(f"Duplicate page at {spec}")
            pages[spec] = row["results"]["1"]
    expected = {(*key, cap, tokens) for key in queries for cap, tokens in CAPS}
    if search.keys() != queries or pages.keys() != expected:
        raise ValueError("Capture must contain both query languages and all four budget settings.")

    cache = {}
    for case_id, lang in sorted(queries):
        case = cases[case_id]
        project = (snapshots / case["repo"]).resolve()
        query = prompt(case, lang, position=True)
        hits = search[case_id, lang]
        lead = next((hit for hit in hits if hit["kind"] == "function"), None)
        for family, caps in (("bytes", (CAPS[0], CAPS[2])), ("dual", (CAPS[1], CAPS[3]))):
            small, wide = [pages[case_id, lang, cap, tokens] for cap, tokens in caps]
            small_rows = checked_page(small, project, cache)
            coords = {(path, line) for path, line, _ in small_rows}
            can_stop = anchored(query, hits, coords, project, cache)
            lead_complete = lead is not None and contains(lead, coords, project, cache)

            # The answer annotations are first inspected here, after both decisions.
            wide_rows = checked_page(wide, project, cache)
            gold = reference(case, project, cache)
            small_hit, wide_hit = (coverage(rows, gold)["both"] for rows in (small_rows, wide_rows))
            yield dict(repo=case["repo"], id=case_id, lang=lang, family=family,
                       stop_anchor=int(can_stop), stop_lead=int(lead_complete),
                       small_hit=small_hit, wide_hit=wide_hit,
                       small_bytes=small["page"]["used_bytes"], wide_bytes=wide["page"]["used_bytes"],
                       small_ms=round(small["ms"], 2), wide_ms=round(wide["ms"], 2),
                       small_tokens=wire_tokens(small, caps[0], encode),
                       wide_tokens=wire_tokens(wide, caps[1], encode))


def checked_page(result, project, cache):
    rows = list(memora_rows(result["page"]))
    checked = list(verify(rows, project, cache))
    if len(rows) != len(checked):
        raise ValueError(f"Evidence disagrees with checkout at {project}")
    return checked


def wire_tokens(result, caps, encode):
    byte_cap, token_cap = caps
    page = result["page"]
    wire = json.dumps(page, ensure_ascii=False, separators=(",", ":"))
    count = len(encode(wire))
    if len(wire.encode()) != page["used_bytes"] or page["used_bytes"] > byte_cap:
        raise ValueError("Captured page does not fit its byte cap.")
    if token_cap is not None and count > token_cap:
        raise ValueError("Captured page does not fit its token cap.")
    return count


def report(rows):
    groups = defaultdict(list)
    for row in rows:
        groups[row["lang"], row["family"]].append(row)
    for (lang, family), group in sorted(groups.items()):
        n = len(group)
        wide_bytes = sum(row["wide_bytes"] for row in group)
        wide_tokens = sum(row["wide_tokens"] for row in group)
        max_byte_savings = sum(row["wide_bytes"] - row["small_bytes"] for row in group)
        full_losses = sum(row["wide_hit"] > row["small_hit"] for row in group)
        small_incomplete = sum(not row["small_hit"] for row in group)
        wide_hits = sum(row["wide_hit"] for row in group)
        print(f"{lang} {family}: {n} queries, wide {wide_hits}/{n}", file=sys.stderr)
        for policy in ("stop_anchor", "stop_lead", "small_hit"):
            stops = [row for row in group if row[policy]]
            incomplete = sum(not row["small_hit"] for row in stops)
            lost = sum(row["wide_hit"] > row["small_hit"] for row in stops)
            gained = sum(row["small_hit"] > row["wide_hit"] for row in stops)
            saved = sum(row["wide_bytes"] - row["small_bytes"] for row in stops)
            tokens_saved = sum(row["wide_tokens"] - row["small_tokens"] for row in stops)
            retry_ms = [row["small_ms"] + (0 if row[policy] else row["wide_ms"]) for row in group]
            # A uniform stop probability gives the same aggregate byte savings in expectation.
            random_rate = saved / max_byte_savings if max_byte_savings else 0
            random_loss = random_rate * full_losses
            random_incomplete = random_rate * small_incomplete
            print(f"  {policy}: stop {len(stops)}, incomplete {incomplete}, +{gained}/-{lost}, "
                  f"savings {saved / wide_bytes:.1%} bytes and {tokens_saved / wide_tokens:.1%} tokens, "
                  f"modeled retry median {median(retry_ms):.1f} ms, "
                  f"equal-byte random expected incomplete {random_incomplete:.2f} and losses {random_loss:.2f}",
                  file=sys.stderr)
        print(f"  wide median {median(row['wide_ms'] for row in group):.1f} ms", file=sys.stderr)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("snapshots", type=Path)
    parser.add_argument("cases", type=Path)
    parser.add_argument("capture", type=Path)
    args = parser.parse_args()
    import tiktoken
    encode = tiktoken.get_encoding("cl100k_base").encode_ordinary
    cases = {row["id"]: row for row in read(args.cases)}
    rows = list(replay(args.snapshots, cases, args.capture, encode))
    writer = csv.DictWriter(sys.stdout, rows[0], delimiter="\t", lineterminator="\n")
    writer.writeheader()
    writer.writerows(rows)
    report(rows)


if __name__ == "__main__":
    main()
