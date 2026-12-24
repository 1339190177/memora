"""Score paired code.task responses against frozen source and targets."""
import argparse
from collections import defaultdict
import csv
import json
import math
from pathlib import Path
from statistics import mean, median
import sys

import tiktoken


CAPS = {(2048, None), (2048, 512), (4096, None), (4096, 1024)}
SOURCE_KINDS = {"code", "test", "document"}


def interval(span):
    return {(span["path"], n) for n in range(span["start"], span["end"] + 1)}


def dependencies(lead):
    """Count distinct exact targets at uniquely resolved call sites."""
    sites = defaultdict(list)
    if lead:
        for target in lead["callees"]:
            n = target.get("call_line")
            if n is not None and lead["start"] <= n <= lead["end"]:
                sites[n].append(target)
    extracted = {
        "explicit_import", "qualified_name", "path_dependency", "local_scope",
        "imported_impl", "resolved", "call",
    }
    return {
        frozenset(interval(targets[0]))
        for targets in sites.values()
        if len({(t["path"], t["start"], t["end"]) for t in targets}) == 1
        and all(t.get("resolution") in extracted for t in targets)
    }


def run(args):
    encoder = tiktoken.get_encoding("cl100k_base")
    source = {}
    score = defaultdict(list)
    changes = defaultdict(list)
    seen = defaultdict(set)
    fields = ("first_file", "complete_target", "complete_candidates", "complete_dependencies", "dependencies",
              "used_bytes", "used_tokens", "elapsed_ms")
    writer = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    writer.writerow(("repo", "key", "language", "byte_cap", "token_cap", "variant", *fields))
    for line in args.capture.open():
        row = json.loads(line)
        repo, key, lang, cap, tokens = (row[k] for k in ("repo", "key", "lang", "budget", "tokens"))
        quota = (cap, tokens)
        if quota not in CAPS or quota in seen[repo, key]:
            raise ValueError(f"{repo}/{key}: unexpected or duplicate cap {quota}")
        seen[repo, key].add(quota)
        expected = {"baseline", args.candidate}
        if args.candidate == "baseline" or row["results"].keys() != expected:
            raise ValueError(f"{repo}/{key} {quota}: expected variants {sorted(expected)}")
        case = row["case"]
        target = interval(case)
        hits = [h for h in row["hits"] if h["kind"] == "function"]
        candidates = {frozenset(interval(h)) for h in hits}
        deps = dependencies(hits[0] if hits else None)
        result = {}
        for name, sample in row["results"].items():
            page = sample["page"]
            wire = json.dumps(page, separators=(",", ":"), ensure_ascii=False)
            used_tokens = len(encoder.encode_ordinary(wire))
            assert page["used_bytes"] == len(wire.encode()) <= cap
            assert tokens is None or used_tokens <= tokens
            coords = set()
            first = None
            for record in page["evidence"]:
                if record["source"] not in SOURCE_KINDS:
                    continue
                path = record["path"]
                first = first or path
                if (repo, path) not in source:
                    root = next(p for p in args.source if (p / repo).is_dir())
                    source[repo, path] = (root / repo / path).read_text().split("\n")
                text = record["excerpt"].split("\n")
                assert len(text) == record["end"] - record["start"] + 1
                for n, actual in enumerate(text, record["start"]):
                    assert actual == source[repo, path][n - 1].removesuffix("\r"), (repo, path, n)
                    if record["source"] == "code":
                        assert (path, n) not in coords
                        coords.add((path, n))
            metrics = (
                int(first == case["path"]), int(target <= coords), sum(c <= coords for c in candidates),
                sum(d <= coords for d in deps), len(deps), page["used_bytes"], used_tokens,
                round(sample["ms"], 3),
            )
            result[name] = metrics
            writer.writerow((repo, key, lang, cap, tokens or "", name, *metrics))
            for group in ("all", lang, repo):
                score[cap, tokens or 0, group, name].append(metrics)
        for name, metrics in result.items():
            if name != "baseline":
                previous = result["baseline"]
                for i, field in enumerate(fields[:4]):
                    if previous[i] != metrics[i]:
                        changes[cap, tokens or 0, name, field].append((key, previous[i], metrics[i]))
    if len(seen) != args.cases or any(caps != CAPS for caps in seen.values()):
        raise ValueError("capture is missing an expected case or cap")
    for (cap, tokens, group, name), metrics in sorted(score.items()):
        counts = [sum(m[k] for m in metrics) for k in range(5)]
        ms = sorted(m[-1] for m in metrics)
        costs = [round(mean(m[k] for m in metrics), 1) for k in (5, 6)]
        print(cap, tokens, group, name, len(metrics), *counts, *costs, round(median(ms), 1),
              round(ms[math.ceil(.95 * len(ms)) - 1], 1), file=sys.stderr)
    for key, changes_for_key in sorted(changes.items()):
        print(*key, changes_for_key, file=sys.stderr)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("capture", type=Path)
    cli.add_argument("--cases", type=int, required=True)
    cli.add_argument("--candidate", default="anchor")
    cli.add_argument("--source", type=Path, action="append", required=True)
    run(cli.parse_args())
