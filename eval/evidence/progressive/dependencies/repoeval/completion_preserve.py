"""Replay local AST statement completion on verified, ranked RepoEval excerpts."""

import argparse
import ast
import csv
import json
from pathlib import Path
import sys
from time import perf_counter

from completion_pilot import CAP
from completion_usage import CodeBank, assemble, called_names, complete_usage_count, one_statement, visible
from freeze import FUNCTION
from score import auggie_rows, read, verify


def coordinates(rows):
    return [(path, line) for path, line, _ in rows]


def nonblank_rows(rows):
    return [(path, line, text.rstrip()) for path, line, text in rows if text.strip()]


def structure(bank, case, paths):
    for path in paths:
        tree = bank.load(path)
        if tree is None:
            continue
        for usage in bank.by_path.get(path, ()):
            rows = nonblank_rows(bank.rows(usage))
            yield "usage", rows, any(visible(case, path, line) for _, line, _ in rows)
        for node in ast.walk(tree):
            if isinstance(node, (*FUNCTION, ast.ClassDef)):
                start = min((item.lineno for item in node.decorator_list), default=node.lineno)
                rows = nonblank_rows((path, line, bank.files[path][line - 1])
                                     for line in range(start, node.end_lineno + 1))
                yield "declaration", rows, False


def plan(bank, case, baseline):
    order = {point: index for index, point in enumerate(coordinates(baseline))}
    complete = set()
    partial = {}
    for kind, rows, overlaps_prompt in structure(bank, case, dict.fromkeys(row[0] for row in baseline)):
        points = coordinates(rows)
        indices = [order[point] for point in points if point in order]
        if len(indices) == len(points):
            complete.update(points)
        elif kind == "usage" and indices and not overlaps_prompt:
            partial[tuple(points)] = (min(indices), rows)
    return complete, [rows for _, rows in sorted(partial.values())]


def pack(baseline, complete, partial, cap, allow_eviction):
    current = baseline[:]
    protected = complete.copy()
    accepted = 0
    for rows in partial:
        span = set(coordinates(rows))
        indices = [index for index, point in enumerate(coordinates(current)) if point in span]
        if not indices or len(indices) == len(rows):
            continue
        first, last = indices[0], indices[-1]
        existing = current[first:last + 1]
        existing_points = coordinates(existing)
        existing_set = set(existing_points)
        if existing_points != [point for point in coordinates(rows) if point in existing_set]:
            continue
        # Keep the order and bytes of every existing row up to the end of this span.
        existing_by_coordinate = {row[:2]: row for row in existing}
        full = [existing_by_coordinate.get(row[:2], row) for row in rows]
        tail = current[last + 1:]
        candidate = current[:first] + full
        while True:
            body, present = assemble([], candidate + tail, cap)
            if len(present) == len(candidate) + len(tail):
                current = candidate + tail
                protected.update(span)
                accepted += 1
                break
            if not allow_eviction:
                break
            removable = next((index for index in reversed(range(len(tail)))
                              if tail[index][:2] not in protected), None)
            if removable is None:
                break
            del tail[removable]
    body, present = assemble([], current, cap)
    assert len(present) == len(current) and protected <= present
    return body, present, accepted


def unique_rows(rows, key):
    result = {}
    for row in rows:
        name = key(row)
        if name in result:
            raise ValueError(f"Duplicate row {name}")
        result[name] = row
    return result


def prepare(args):
    base = unique_rows(read(args.captures), lambda row: row["id"])
    outputs = unique_rows(read(args.outputs), lambda row: (row["id"], row["provider"]))
    if {(case_id, arm) for case_id, case in base.items() for arm in case["contexts"]} != outputs.keys():
        raise ValueError("Baseline generation grid differs from its input grid")

    banks = {}
    with args.captures_out.open("w") as captures, args.pending.open("w") as pending, args.reused.open("w") as reused:
        for case_id, case in base.items():
            repo = case["repo"]
            if repo not in banks:
                banks[repo] = CodeBank((args.snapshots / repo).resolve())
            bank = banks[repo]
            native, _, available = case["contexts"]["memora"]
            baseline = list(auggie_rows(native))
            source = set(coordinates(baseline))
            if len(source) != len(baseline) or assemble([], baseline, args.cap)[0] != native:
                raise ValueError(f"Baseline does not round-trip at the specified cap for {case_id}")
            if len(list(verify(baseline, bank.project, {}))) != len(baseline):
                raise ValueError(f"Baseline source differs from the snapshot for {case_id}")
            # Build the index before timing selection.
            _ = bank.by_path
            targets = called_names(one_statement(case["gold"]))
            relevant = [usage for usage in bank.usages if usage.targets & targets]
            if available != len(relevant) or case["contexts"]["memora"][1] != complete_usage_count(relevant, source, bank):
                raise ValueError(f"Usage coverage differs from the captured snapshot for {case_id}")
            started = perf_counter()
            protected, partial = plan(bank, case, baseline)
            planning_ms = (perf_counter() - started) * 1000
            related_spans = {tuple(coordinates(nonblank_rows(bank.rows(usage)))) for usage in relevant}
            partial_related = sum(tuple(coordinates(rows)) in related_spans for rows in partial)
            missing = {}
            stats = {}
            for arm, eviction in (("complete_with_slack", False), ("complete_with_eviction", True)):
                started = perf_counter()
                evidence, points, accepted = pack(baseline, protected, partial, args.cap, eviction)
                selection_ms = (perf_counter() - started) * 1000
                if len(list(verify(auggie_rows(evidence), bank.project, {}))) != len(points):
                    raise ValueError(f"Candidate source differs from the snapshot for {case_id}")
                hits = complete_usage_count(relevant, points, bank)
                case["contexts"][arm] = (evidence, hits, available)
                # Every arm shares the same prefix, suffix and FIM request settings.
                previous = next((prior for prior, (body, _, _) in case["contexts"].items()
                                 if (case_id, prior) in outputs and body == evidence), None)
                if previous is None:
                    missing[arm] = case["contexts"][arm]
                else:
                    row = dict(outputs[case_id, previous], provider=arm)
                    assert (row["evidence_bytes"], row["callee_lines"], row["callee_total"]) == (
                        len(evidence.encode()), hits, available)
                    print(json.dumps(row, ensure_ascii=False), file=reused)
                stats[arm] = dict(
                    eligible=len(partial), eligible_same_name=partial_related, accepted=accepted,
                    added=sorted(points - source),
                    removed=sorted(source - points), reused_from=previous,
                    planning_ms=round(planning_ms, 3), selection_ms=round(selection_ms, 3),
                )
            # The two new arms can also share a newly generated result.
            slack, eviction = "complete_with_slack", "complete_with_eviction"
            if slack in missing and eviction in missing and missing[slack] == missing[eviction]:
                del missing[eviction]
                stats[eviction]["reused_from"] = slack
            case["preservation"] = stats
            print(json.dumps(case, ensure_ascii=False), file=captures)
            if missing:
                print(json.dumps(dict(case, contexts=missing), ensure_ascii=False), file=pending)


def combine(args):
    cases = read(args.captures)
    outputs = unique_rows(
        (row for path in args.inputs for row in read(path)),
        lambda row: (row["id"], row["provider"]),
    )
    for case in cases:
        for arm in case["contexts"]:
            key = (case["id"], arm)
            if key not in outputs:
                previous = case["preservation"][arm]["reused_from"]
                if case["contexts"][previous] != case["contexts"][arm]:
                    raise ValueError(f"Cannot reuse different evidence for {key}")
                outputs[key] = dict(outputs[case["id"], previous], provider=arm)
    expected = {(case["id"], arm) for case in cases for arm in case["contexts"]}
    if outputs.keys() != expected:
        raise ValueError("Combined generation grid differs from its input grid")
    for row in outputs.values():
        print(json.dumps(row, ensure_ascii=False))


def report(args):
    writer = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    writer.writerow(["repo", "fold", "id", "arm", "eligible", "eligible_same_name", "accepted", "added", "removed",
                     "added_coordinates", "removed_coordinates", "reused_from"])
    for case in read(args.captures):
        for arm, stats in case["preservation"].items():
            added, removed = stats["added"], stats["removed"]
            writer.writerow([case["repo"], case["fold"], case["id"], arm, stats["eligible"],
                             stats["eligible_same_name"], stats["accepted"], len(added), len(removed),
                             json.dumps(added, separators=(",", ":")),
                             json.dumps(removed, separators=(",", ":")), stats["reused_from"] or "new"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    preparer = commands.add_parser("prepare")
    for name in ("captures", "outputs", "snapshots", "captures-out", "pending", "reused"):
        preparer.add_argument(f"--{name}", type=Path, required=True)
    preparer.add_argument("--cap", type=int, default=CAP)
    combiner = commands.add_parser("combine")
    combiner.add_argument("--captures", type=Path, required=True)
    combiner.add_argument("inputs", type=Path, nargs="+")
    reporter = commands.add_parser("report")
    reporter.add_argument("--captures", type=Path, required=True)
    args = parser.parse_args()
    {"prepare": prepare, "combine": combine, "report": report}[args.command](args)


if __name__ == "__main__":
    main()
