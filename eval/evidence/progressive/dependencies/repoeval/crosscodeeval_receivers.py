"""Compare receiver signatures and ranked evidence on the original line split."""

import argparse
import ast
import csv
from hashlib import sha256
from io import StringIO
import json
from pathlib import Path
import sys
import tokenize

from completion_pilot import CAP
from completion_usage import CodeBank, assemble, called_names, complete_usage_count, one_statement, statement_key
from python_receivers import Receivers
from score import auggie_rows, read, verify


def header_rows(path, node, source):
    """Return source line coordinates through the zero-depth colon in a declaration."""
    first = node.lineno
    lines = source[first - 1:node.end_lineno]
    lines[0] = lines[0].lstrip()
    depth = 0
    for token in tokenize.generate_tokens(StringIO("\n".join(lines)).readline):
        if token.type != tokenize.OP:
            continue
        if token.string in "([{":
            depth += 1
        elif token.string in ")]}":
            depth -= 1
        elif token.string == ":" and depth == 0:
            return [(path, line, source[line - 1].rstrip())
                    for line in range(first, first + token.end[0]) if source[line - 1].strip()]
    raise ValueError(f"No header at {path}:{first}")


def points(rows):
    return {(path, line) for path, line, _ in rows}


def lead_rows(rows, bank):
    """Keep the first uninterrupted run of nonblank source lines as ranked."""
    if not rows:
        return []
    path, previous, _ = rows[0]
    source = bank.files.get(path)
    stop = 1
    for other_path, line, _ in rows[1:]:
        if other_path != path or line <= previous:
            break
        if line != previous + 1 and (source is None or any(text.strip() for text in source[previous:line - 1])):
            break
        stop += 1
        previous = line
    return rows[:stop]


def make_contexts(case, receiver, raw, external, cap):
    bank = receiver.bank
    native_body, native_points = assemble([], raw, cap)
    native_rows = list(auggie_rows(native_body))
    owner = receiver.resolve(case["path"], case["start"], case["prefix"])
    if owner is not None and owner.path == case["path"]:
        owner = None

    members = []
    groups = []
    if owner is not None:
        source = bank.files[owner.path]
        members = [(node.name, header_rows(owner.path, node, source)) for node in owner.members()]
        groups = [rows for _, rows in members]
        if isinstance(owner.node, ast.ClassDef):
            groups.insert(0, header_rows(owner.path, owner.node, source))

    # Create a new ordering only if the receiver adds verified source coordinates.
    priority = groups if any(points(rows) - native_points for rows in groups) else []
    lead = lead_rows(native_rows, bank)
    contexts = {"none": ("", set()), "memora": (native_body, native_points),
                "receiver_first": assemble(priority, raw, cap),
                "receiver_after_lead": assemble([lead, *priority], raw, cap)}
    if external is not None:
        contexts["auggie"] = assemble([], external, cap)

    gold = one_statement(case["gold"])
    related = [usage for usage in bank.usages if usage.targets & called_names(gold)]
    if any(usage.signature == statement_key(gold) for usage in related):
        raise ValueError(f"Masked answer remains in {case['id']}")
    answer = next(tokenize.generate_tokens(StringIO(case["suffix"]).readline))
    same = [rows for name, rows in members if answer.type == tokenize.NAME and name == answer.string]
    label = points(same[0]) if len(same) == 1 else set()

    measurements = {}
    for arm, (text, seen) in contexts.items():
        if len(list(verify(auggie_rows(text), bank.project, {}))) != len(seen):
            raise ValueError(f"Selected rows differ from masked source for {case['id']} {arm}")
        measurements[arm] = dict(
            evidence_bytes=len(text.encode()), members=len(members),
            covered_members=sum(points(rows) <= seen for _, rows in members),
            answer_declared=len(same) == 1, answer_covered=bool(label) and label <= seen,
            source_lines_removed=len(native_points - seen), changed=text != native_body,
        )
    return (
        {arm: (text, complete_usage_count(related, seen, bank), len(related))
         for arm, (text, seen) in contexts.items()},
        dict(owner=owner.path if owner else None, arms=measurements),
    )


def by_id(rows, provider):
    result = {}
    for item in rows:
        if item["provider"] != provider or item["id"] in result:
            raise ValueError(f"Invalid capture for {provider} at {item['id']}")
        result[item["id"]] = item
    return result


def prepare(args):
    native = by_id(read(args.memora), "memora")
    external = by_id(read(args.auggie), "auggie") if args.auggie else {}
    if args.auggie and native.keys() != external.keys():
        raise ValueError("Memora and Auggie case grids differ")
    banks = {}
    for case_id, captured in native.items():
        case = {key: value for key, value in captured.items() if key not in {"provider", "rows", "retrieval_ms"}}
        auggie = external.get(case_id)
        if auggie and {key: auggie[key] for key in case} != case:
            raise ValueError(f"Input differs between providers at {case_id}")
        repo = case["repo"]
        if repo not in banks:
            banks[repo] = Receivers(CodeBank((args.masked / repo).resolve()))
        contexts, statistics = make_contexts(case, banks[repo], captured["rows"],
                                            auggie["rows"] if auggie else None, args.cap)
        if args.arms:
            missing = set(args.arms) - contexts.keys()
            if missing:
                raise ValueError(f"Missing requested arms {missing} for {case_id}")
            contexts = {arm: context for arm, context in contexts.items() if arm in args.arms}
            statistics["arms"] = {arm: statistics["arms"][arm] for arm in contexts}
        print(json.dumps(dict(case, before=case["before"] + case["prefix"],
                              after="\n" + case["after"], known_prefix=case["prefix"],
                              contexts=contexts, receiver=statistics), ensure_ascii=False))


def report(args):
    cases = {row["id"]: row for row in read(args.inputs)}
    expected = {(case_id, arm) for case_id, row in cases.items() for arm in row["contexts"]}
    writer = None
    seen = set()
    for generation in read(args.outputs):
        case_id, arm = generation["id"], generation["provider"]
        key = case_id, arm
        if key not in expected or key in seen:
            raise ValueError(f"Unexpected generation {key}")
        seen.add(key)
        case = cases[case_id]
        known = case["prefix"]
        evidence, covered, available = case["contexts"][arm]
        if (len(evidence.encode()), covered, available) != (
            generation["evidence_bytes"], generation["callee_lines"], generation["callee_total"]
        ):
            raise ValueError(f"Generated prompt metadata differs at {key}")
        if generation.get("evidence_sha256") != sha256(evidence.encode()).hexdigest():
            raise ValueError(f"Generated evidence differs at {key}. Regenerate from the supplied inputs.")
        if not generation["generated"].startswith(known):
            raise ValueError(f"Generated statement does not start with the supplied prefix for {key}")
        first_line = generation["generated"].partition("\n")[0]
        result = dict(
            id=case_id, repo=case["repo"], arm=arm,
            receiver_path=case["receiver"]["owner"] or "-",
            **case["receiver"]["arms"][arm],
            suffix_exact=first_line.rstrip() == (known + case["suffix"]).rstrip(),
            first_line_ast=(node := one_statement(first_line)) is not None
            and statement_key(node) == statement_key(one_statement(case["gold"])),
            full_output_ast=generation["exact_ast"],
        )
        if writer is None:
            writer = csv.DictWriter(sys.stdout, fieldnames=list(result),
                                    delimiter="\t", lineterminator="\n")
            writer.writeheader()
        writer.writerow(result)
    if seen != expected:
        raise ValueError(f"Missing generation {expected - seen}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="mode", required=True)
    plan = commands.add_parser("prepare")
    for name in ("memora", "auggie", "masked"):
        plan.add_argument(f"--{name}", type=Path, required=name != "auggie")
    plan.add_argument("--cap", type=int, default=CAP)
    plan.add_argument("--arms", nargs="+")
    scores = commands.add_parser("report")
    scores.add_argument("--inputs", type=Path, required=True)
    scores.add_argument("--outputs", type=Path, required=True)
    args = parser.parse_args()
    (prepare if args.mode == "prepare" else report)(args)


if __name__ == "__main__":
    main()
