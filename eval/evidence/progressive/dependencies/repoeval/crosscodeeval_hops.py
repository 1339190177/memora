"""Replay complete declarations from direct imports at visible neighboring call sites."""

import argparse
from collections import defaultdict
import csv
from contextlib import nullcontext
import json
from pathlib import Path

from completion_pilot import CAP
from completion_usage import CodeBank, assemble, called_names, complete_usage_count, one_statement, visible
from freeze import module_suffixes, resolve_cases
from score import auggie_rows, read, verify


def declarations(bank, case):
    _ = bank.usages
    modules = defaultdict(dict)
    for path, tree in bank.trees.items():
        for parts in module_suffixes(path):
            modules[parts][path] = tree
    path = case["path"]
    before = len(case["before"].splitlines())
    after = len(case["after"].splitlines())
    requested = {path: ((case["start"] - before, case["start"] - 1),
                        (case["end"] + 1, case["end"] + after))}
    edges = resolve_cases({path: (bank.files[path], bank.trees[path])}, modules, requested)
    nearest = {}
    for edge in edges:
        target = tuple(edge["callee"])
        first, last = edge["site"]
        distance = min(abs(case["start"] - last), abs(first - case["end"]))
        nearest[target] = min(distance, nearest.get(target, distance))
    return sorted(nearest, key=lambda target: (nearest[target], target))


def replay(case, bank, cap):
    original = case["contexts"]["memora"]
    baseline = list(auggie_rows(original[0]))
    if assemble([], baseline, cap)[0] != original[0]:
        raise ValueError(f"Baseline does not round-trip at the specified cap for {case['id']}")
    if len(list(verify(baseline, bank.project, {}))) != len(baseline):
        raise ValueError(f"Captured lines do not match the masked checkout for {case['id']}")
    targets = declarations(bank, case)
    groups = []
    for path, _, start, end in targets:
        groups.append([(path, line, bank.files[path][line - 1].rstrip()) for line in range(start, end + 1)
                       if bank.files[path][line - 1].strip() and not visible(case, path, line)])

    body, coordinates = assemble(groups, baseline, cap)
    if len(list(verify(auggie_rows(body), bank.project, {}))) != len(coordinates):
        raise ValueError(f"Selected lines do not match the masked checkout for {case['id']}")
    gold_names = called_names(one_statement(case["gold"]))
    related = [example for example in bank.usages if example.targets & gold_names]
    complete = [target for target, group in zip(targets, groups)
                if group and all(row[:2] in coordinates for row in group)]
    removed = {row[:2] for row in baseline} - coordinates
    return (body, complete_usage_count(related, coordinates, bank), len(related)), dict(
        declarations=len(targets), complete_declarations=len(complete),
        same_name_declarations=sum(name in gold_names for _, name, _, _ in targets),
        complete_same_name_declarations=sum(name in gold_names for _, name, _, _ in complete),
        removed_lines=len(removed), changed=body != original[0],
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--captures", type=Path, required=True)
    parser.add_argument("--snapshots", type=Path, required=True)
    parser.add_argument("--cap", type=int, default=CAP)
    parser.add_argument("--trace", type=Path)
    args = parser.parse_args()
    banks = {}
    trace_file = args.trace.open("w", newline="") if args.trace else nullcontext()
    with trace_file as trace:
        writer = None
        for case in read(args.captures):
            repo = case["repo"]
            if repo not in banks:
                banks[repo] = CodeBank((args.snapshots / repo).resolve())
            graph, stats = replay(case, banks[repo], args.cap)
            case["contexts"]["visible_call_targets"] = graph
            case["structure"] = stats
            print(json.dumps(case, ensure_ascii=False))
            if trace is not None:
                row = dict(id=case["id"], repo=repo, **stats)
                if writer is None:
                    writer = csv.DictWriter(trace, fieldnames=list(row), delimiter="\t", lineterminator="\n")
                    writer.writeheader()
                writer.writerow(row)


if __name__ == "__main__":
    main()
