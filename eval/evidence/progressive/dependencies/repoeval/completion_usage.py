"""Evaluate whether complete usage examples improve masked RepoEval completion."""

import argparse
import ast
from collections import Counter, defaultdict
import csv
from dataclasses import dataclass
from functools import cached_property
import hashlib
import json
import math
from pathlib import Path
import shutil
import sys
import textwrap
from time import perf_counter
from zipfile import ZipFile

from capture import HERE, Memora
from completion_pilot import ARCHIVE_ENTRY, CAP, generate, git
from freeze import FUNCTION, call_path
from score import auggie_rows, memora_rows, read, verify

STATEMENTS = (ast.Assign, ast.AnnAssign, ast.AugAssign, ast.Expr, ast.Return)


def names(tree):
    for node in ast.walk(tree):
        if isinstance(node, ast.Name):
            yield node.id
        elif isinstance(node, ast.Attribute):
            yield node.attr
        elif isinstance(node, ast.keyword) and node.arg:
            yield node.arg
        elif isinstance(node, ast.arg):
            yield node.arg


def called_names(tree):
    return frozenset(parts[-1] for node in ast.walk(tree) if isinstance(node, ast.Call)
                     and (parts := call_path(node.func)))


def one_statement(source):
    try:
        tree = ast.parse(textwrap.dedent(source))
    except SyntaxError:
        return None
    if len(tree.body) == 1 and isinstance(tree.body[0], STATEMENTS):
        return tree.body[0]
    return None


def statement_key(statement):
    return ast.dump(statement, include_attributes=False)


def mask(source, start, end):
    lines = source.splitlines(keepends=True)
    old = lines[start - 1:end]
    indent = old[0][:-len(old[0].lstrip())]
    return "".join([*lines[:start - 1], f"{indent}pass\n", *("\n" for _ in old[1:]), *lines[end:]])


def distinct_candidates(snapshots, dataset, pilot):
    excluded = {case["id"] for case in read(pilot) if "/snapshot-" not in case["id"]}
    sources = {}
    with ZipFile(dataset) as archive, archive.open(ARCHIVE_ENTRY) as rows:
        for record in map(json.loads, rows):
            meta = record["metadata"]
            case_id = meta["task_id"]
            if case_id in excluded:
                continue
            repo, *parts = meta["fpath_tuple"]
            relative = Path(*parts).as_posix()
            key = (repo, relative)
            if key not in sources:
                path = snapshots / repo / relative
                sources[key] = path.read_text() if path.is_file() else ""
            source = sources[key]
            gold = meta["ground_truth"].rstrip()
            start = meta["line_no"] + 1
            end = start + len(gold.splitlines()) - 1
            if "\n".join(source.splitlines()[start - 1:end]).rstrip() != gold:
                continue
            node = one_statement(gold)
            if node is None or not called_names(node):
                continue
            try:
                ast.parse(mask(source, start, end))
            except SyntaxError:
                continue
            yield dict(id=case_id, repo=repo, path=relative, start=start, end=end), statement_key(node)


def freeze(args):
    candidates = defaultdict(list)
    for case, key in distinct_candidates(args.snapshots, args.dataset, args.pilot):
        candidates[case["repo"]].append((case, key))
    pilot_repos = {case["repo"] for case in read(args.pilot) if "/snapshot-" not in case["id"]}
    for repo, pool in sorted(candidates.items()):
        root = args.snapshots / repo
        bank = CodeBank(root)
        occurrences = Counter(item.signature for item in bank.usages)
        tree = git(root, "rev-parse", "HEAD^{tree}").decode().strip()
        selected_paths = set()
        ranked = sorted(pool, key=lambda pair: hashlib.sha256(pair[0]["id"].encode()).digest())
        for case, key in ranked:
            if case["path"] in selected_paths or occurrences[key] != 1:
                continue
            selected_paths.add(case["path"])
            fold = "pilot-repository" if repo in pilot_repos else "held-out-repository"
            print(json.dumps(dict(case, tree=tree, fold=fold), sort_keys=True))
            if len(selected_paths) == args.per_repo:
                break
        if len(selected_paths) != args.per_repo:
            raise ValueError(f"{repo} supplied only {len(selected_paths)} distinct cases")


@dataclass(frozen=True)
class Usage:
    path: str
    start: int
    end: int
    targets: frozenset
    terms: frozenset
    signature: str


class CodeBank:
    def __init__(self, project):
        self.project = project
        self.files = {}
        self.trees = {}

    def load(self, path):
        if path not in self.files:
            full_path = self.project / path
            if full_path.suffix != ".py" or full_path.is_symlink():
                return None
            try:
                source = full_path.read_text()
                tree = ast.parse(source)
            except (SyntaxError, UnicodeError):
                return None
            self.files[path] = source.splitlines()
            self.trees[path] = tree
        return self.trees[path]

    @cached_property
    def usages(self):
        result = []
        entries = git(self.project, "ls-files", "-z", "--", "*.py").decode().split("\0")
        for path in entries:
            if not path or (tree := self.load(path)) is None:
                continue
            for node in ast.walk(tree):
                if not isinstance(node, STATEMENTS) or not (targets := called_names(node)):
                    continue
                result.append(Usage(path, node.lineno, node.end_lineno, targets,
                                    frozenset(names(node)), statement_key(node)))
        return result

    @cached_property
    def definitions(self):
        _ = self.usages
        index = defaultdict(list)
        for path, tree in self.trees.items():
            for node in ast.walk(tree):
                if isinstance(node, (*FUNCTION, ast.ClassDef)):
                    first = min((item.lineno for item in node.decorator_list), default=node.lineno)
                    index[node.name].append((path, first, node.end_lineno))
        return index

    @cached_property
    def by_path(self):
        index = defaultdict(list)
        for usage in self.usages:
            index[usage.path].append(usage)
        return index

    @cached_property
    def idf(self):
        count = len(self.usages)
        frequencies = Counter(term for usage in self.usages for term in usage.terms)
        return {term: math.log1p((count + 0.5) / (freq + 0.5)) for term, freq in frequencies.items()}

    def similarity(self, terms, usage):
        matching = terms & usage.terms
        if not matching:
            return 0
        overlap = sum(self.idf[term] ** 2 for term in sorted(matching))
        norms = (sum(self.idf.get(term, 0) ** 2 for term in sorted(side)) for side in (terms, usage.terms))
        return overlap / math.sqrt(math.prod(norms))

    def rows(self, usage):
        source = self.files[usage.path]
        return [(usage.path, line, source[line - 1]) for line in range(usage.start, usage.end + 1)]


def tracked_entries(project):
    entries = {}
    for entry in git(project, "ls-tree", "-r", "-z", "HEAD").split(b"\0"):
        if not entry:
            continue
        metadata, raw_path = entry.split(b"\t", 1)
        mode, _, object_id = metadata.decode().split()
        entries[raw_path.decode()] = (mode, object_id)
    return entries


def checked_snapshot(original, project, rows):
    state = git(original, "rev-parse", "HEAD^{tree}").decode().strip()
    if {row["tree"] for row in rows} != {state} or git(original, "status", "--porcelain", "--ignored"):
        raise ValueError(f"Snapshot differs from the frozen tree at {original}")
    original_entries = tracked_entries(original)
    masked = {}
    cases = []
    for row in rows:
        path, start, end = row["path"], row["start"], row["end"]
        if path not in original_entries or not original_entries[path][0].startswith("100"):
            raise ValueError(f"Expected a tracked regular source file at {path}")
        source = (original / path).read_text()
        lines = source.splitlines(keepends=True)
        gold = "".join(lines[start - 1:end]).rstrip()
        node = one_statement(gold)
        assert node is not None and called_names(node), row["id"]
        indent = lines[start - 1][:-len(lines[start - 1].lstrip())]
        before = "".join(lines[max(0, start - 36):start - 1])
        after = "".join(lines[end:end + 15])
        neighborhood = "".join([*lines[max(0, start - 7):start - 1], f"{indent}<HOLE>\n",
                                *lines[end:end + 6]])
        request = f"Find relevant repository code to fill the missing Python statement in {path}.\n{neighborhood}"
        cases.append(dict(row, gold=gold, before=before, after=after, indent=indent, request=request))
        if path in masked:
            raise ValueError(f"Multiple cases in {path}")
        masked[path] = mask(source, start, end)
    if not project.exists():
        project.parent.mkdir(parents=True, exist_ok=True)
        shutil.copytree(original, project, symlinks=True, ignore=shutil.ignore_patterns(".git"))
        for path, content in masked.items():
            (project / path).write_text(content)
        git(project, "init", "--quiet")
        git(project, "-c", "core.autocrlf=false", "add", "--force", ".")
        for path, (mode, object_id) in original_entries.items():
            if mode == "160000":
                submodule = project / path
                if submodule.exists() and (not submodule.is_dir() or any(submodule.iterdir())):
                    raise ValueError(f"Expected an uninitialized submodule at {submodule}")
                git(project, "update-index", "--add", "--cacheinfo", f"{mode},{object_id},{path}")
        git(project, "-c", "core.hooksPath=/dev/null", "-c", "commit.gpgsign=false",
            "-c", "user.name=RepoEval", "-c", "user.email=repoeval@example.invalid",
            "commit", "--quiet", "-m", "Mask all benchmark completions")
    if (git(project, "rev-list", "--count", "HEAD").strip() != b"1"
        or git(project, "status", "--porcelain")
        or any((project / path).read_text() != body for path, body in masked.items())):
        raise ValueError(f"Masked checkout does not match expected content at {project}")
    prepared_entries = tracked_entries(project)
    if original_entries.keys() != prepared_entries.keys():
        raise ValueError(f"Tracked paths differ in {project}")
    for path in original_entries.keys() - masked.keys():
        source, target = original / path, project / path
        if original_entries[path] != prepared_entries[path]:
            raise ValueError(f"Unexpected Git entry change in {target}")
        mode, _ = original_entries[path]
        if mode.startswith("100") and source.read_bytes() != target.read_bytes():
            raise ValueError(f"Unexpected source change in {target}")
        if mode == "120000" and source.readlink() != target.readlink():
            raise ValueError(f"Unexpected symlink change in {target}")
        if mode == "160000" and target.exists() and (not target.is_dir() or any(target.iterdir())):
            raise ValueError(f"Expected an uninitialized submodule at {target}")
    return cases


def visible(case, path, line):
    start = case["start"] - len(case["before"].splitlines())
    end = case["end"] + len(case["after"].splitlines())
    return path == case["path"] and start <= line <= end


def assemble(priority, baseline, cap):
    blocks = []
    used = 0
    last = None
    seen = set()

    def add(rows):
        nonlocal used, last
        appended = []
        points = []
        prev = last
        for path, number, text in rows:
            if (path, number) in seen or not text.strip():
                continue
            if path != prev:
                appended.append(f"Path: {path}\n")
            appended.append(f"{number}\t{text}\n")
            points.append((path, number))
            prev = path
        text = "".join(appended)
        size = len(text.encode())
        if used + size > cap:
            return False
        blocks.append(text)
        used += size
        last = prev
        seen.update(points)
        return True

    for group in priority:
        add(group)
    for row in baseline:
        if not add([row]):
            break
    return "".join(blocks), seen


def query_terms(bank, case):
    tree = bank.load(case["path"])
    assert tree is not None
    return frozenset(name for node in ast.walk(tree)
                     if isinstance(node, STATEMENTS)
                     and visible(case, case["path"], node.lineno)
                     and visible(case, case["path"], node.end_lineno)
                     for name in names(node))


def shortlist(bank, case, candidates):
    terms = query_terms(bank, case)
    ordered = []
    for usage in candidates:
        if usage.path == case["path"] and any(visible(case, usage.path, line)
                for line in range(usage.start, usage.end + 1)):
            continue
        similarity = bank.similarity(terms, usage)
        if similarity > 0:
            ordered.append((-similarity, usage.path, usage.start, usage.end, usage))
    ordered.sort(key=lambda row: row[:-1])
    seen = set()
    for *_, usage in ordered:
        if usage.signature not in seen:
            seen.add(usage.signature)
            yield usage


def baseline_rows(rows, case, bank):
    return [row for row in verify(rows, bank.project, {}) if not visible(case, row[0], row[1])]


def complete_usage_count(usages, points, bank):
    return sum(
        all((usage.path, line) in points for line in range(usage.start, usage.end + 1)
            if bank.files[usage.path][line - 1].strip())
        for usage in usages
    )


def arms(case, bank, native, auggie, cap):
    paths = dict.fromkeys(path for path, _, _ in native)
    candidates = [usage for path in paths for usage in bank.by_path.get(path, ())]
    ranked = list(shortlist(bank, case, candidates))
    gold = one_statement(case["gold"])
    usage_by_gold = [usage for usage in bank.usages if usage.targets & called_names(gold)]
    if any(row.signature == statement_key(gold) for row in usage_by_gold):
        raise ValueError(f"Masked answer still occurs in the snapshot for {case['id']}")
    oracle = list(shortlist(bank, case, usage_by_gold))
    native_context, native_lines = assemble([], native, cap)
    ranked_context, ranked_lines = assemble((bank.rows(row) for row in ranked), native, cap)
    oracle_context, oracle_lines = assemble((bank.rows(row) for row in oracle), [], cap)
    output = {"none": ("", set()), "memora": (native_context, native_lines),
              "memora_usage": (ranked_context, ranked_lines), "oracle_usage": (oracle_context, oracle_lines)}
    if auggie is not None:
        output["auggie"] = assemble([], auggie, cap)
    return {
        name: (context, complete_usage_count(usage_by_gold, points, bank), len(usage_by_gold))
        for name, (context, points) in output.items()
    }


def auggie_calls(project, cases):
    sys.path.insert(0, str(HERE.parents[3]))
    import compare

    compare.CASES = [{"query": case["request"]} for case in cases]

    def save(index, response, elapsed):
        assert not response.get("isError"), response
        body = "\n".join(block["text"] for block in response["content"] if block["type"] == "text")
        yield (cases[index]["id"], list(auggie_rows(body)), elapsed)

    return list(compare.augment(project, save, require_index=True))


def capture(args):
    by_repo = defaultdict(list)
    for row in read(args.cases):
        by_repo[row["repo"]].append(row)
    for repo, rows in by_repo.items():
        project = (args.work / "snapshots" / repo).resolve()
        cases = checked_snapshot(args.snapshots / repo, project, rows)
        bank = CodeBank(project)
        start = perf_counter()
        _ = bank.idf
        bank_ms = (perf_counter() - start) * 1000
        print(f"{repo}: {len(bank.usages)} parsed usage statements", file=sys.stderr, flush=True)
        external = {} if args.skip_auggie else {
            case_id: (rows, elapsed) for case_id, rows, elapsed in auggie_calls(project, cases)
        }
        with Memora(args.binary, project, args.work, "0", False) as engine:
            engine.task("Describe the repository layout.", 2048, None)
            for case in cases:
                result = engine.task(case["request"], 4 * args.cap, None)
                raw = list(memora_rows(result["page"]))
                native = baseline_rows(raw, case, bank)
                ext, aug_ms = external[case["id"]] if external else (None, None)
                auggie = baseline_rows(ext, case, bank) if ext is not None else None
                start = perf_counter()
                choices = arms(case, bank, native, auggie, args.cap)
                selection_ms = (perf_counter() - start) * 1000
                print(json.dumps(dict(case, contexts=choices,
                                      index_ms=round(bank_ms, 2), memora_ms=round(result["ms"], 2),
                                      selection_ms=round(selection_ms, 2), auggie_ms=aug_ms),
                                 ensure_ascii=False), flush=True)


def definition_control(args):
    banks = {}
    for case in read(args.captures):
        repo = case["repo"]
        if repo not in banks:
            banks[repo] = CodeBank((args.snapshots / repo).resolve())
        bank = banks[repo]
        gold = one_statement(case["gold"])
        targets = called_names(gold)
        ranges = [bank.definitions[name][0] for name in sorted(targets)
                  if len(bank.definitions[name]) == 1]
        groups = [
            [(path, i, bank.files[path][i - 1]) for i in range(first, last + 1)]
            for path, first, last in ranges
            if not any(visible(case, path, line) for line in range(first, last + 1))
        ]
        body, points = assemble(groups, [], args.cap)
        complete = sum(all((path, line) in points for path, line, text in rows if text.strip())
                       for rows in groups)
        if not complete:
            continue
        related = [usage for usage in bank.usages if usage.targets & targets]
        case["contexts"] = {
            "oracle_definition": (body, complete_usage_count(related, points, bank), len(related))
        }
        case["definition_count"] = complete
        print(json.dumps(case, ensure_ascii=False))


def first_statement(generated):
    lines = generated.strip("\n").splitlines(keepends=True)
    if not lines:
        return None
    indent = lines[0][:-len(lines[0].lstrip())]
    probe = []
    for line in lines:
        if line.strip() and not line.startswith(indent):
            break
        probe.append(line[len(indent):] if line.startswith(indent) else line)
        node = one_statement("".join(probe))
        if node is not None:
            return node
    return None


def score(args):
    captures = {row["id"]: row for row in read(args.captures)}
    results = {}
    for row in read(args.outputs):
        key = (row["id"], row["provider"])
        if key in results:
            raise ValueError(f"Duplicate generation for {key}")
        results[key] = row
    expected = {(case_id, name) for case_id, case in captures.items() for name in case["contexts"]}
    if set(results) != expected:
        raise ValueError("Generation grid differs from the captured inputs")
    writer = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    writer.writerow(["repo", "fold", "id", "arm", "evidence_bytes", "related_usage_count",
                     "available_usage_count", "definition_count", "whole_exact", "first_exact",
                     "first_calls_exact", "finish_reason"])
    for case in captures.values():
        gold = one_statement(case["gold"])
        assert gold is not None
        for arm, (body, hits, available) in case["contexts"].items():
            row = results[case["id"], arm]
            assert (len(body.encode()), hits, available) == (
                row["evidence_bytes"], row["callee_lines"], row["callee_total"])
            first = first_statement(row["generated"])
            same_statement = first is not None and statement_key(first) == statement_key(gold)
            same_calls = first is not None and called_names(first) == called_names(gold)
            writer.writerow((case["repo"], case["fold"], case["id"], arm, len(body.encode()),
                             hits, available, case.get("definition_count", 0),
                             int(row["exact_ast"]), int(same_statement), int(same_calls),
                             row["finish_reason"]))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    freezer = commands.add_parser("freeze")
    for name in ("snapshots", "dataset", "pilot"):
        freezer.add_argument(f"--{name}", type=Path, required=True)
    freezer.add_argument("--per-repo", type=int, default=4)
    retriever = commands.add_parser("capture")
    for name in ("snapshots", "cases", "work", "binary"):
        retriever.add_argument(f"--{name}", type=Path, required=True)
    retriever.add_argument("--skip-auggie", action="store_true")
    retriever.add_argument("--cap", type=int, default=CAP)
    decoder = commands.add_parser("generate")
    decoder.add_argument("--captures", type=Path, required=True)
    decoder.add_argument("--url", required=True)
    decoder.add_argument("--fim", action="store_true")
    decoder.add_argument("--reuse-identical", action="store_true")
    definitions = commands.add_parser("definition-control")
    definitions.add_argument("--captures", type=Path, required=True)
    definitions.add_argument("--snapshots", type=Path, required=True)
    definitions.add_argument("--cap", type=int, default=CAP)
    grader = commands.add_parser("score")
    grader.add_argument("--captures", type=Path, required=True)
    grader.add_argument("--outputs", type=Path, required=True)
    args = parser.parse_args()
    {
        "freeze": freeze, "capture": capture, "generate": generate,
        "definition-control": definition_control, "score": score,
    }[args.command](args)


if __name__ == "__main__":
    main()
