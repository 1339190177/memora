"""Freeze a repository-disjoint whole-statement slice of official CrossCodeEval Python."""

import argparse
import ast
from collections import Counter, defaultdict
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import tarfile
from tempfile import TemporaryDirectory

from completion_pilot import git
from completion_usage import CodeBank, called_names, mask, one_statement, statement_key
from score import read

REPOSITORY_ID = re.compile(r"(.+)-([a-f0-9]{7,40})")
GITHUB_SLUG = re.compile(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+")


def stable_hash(text):
    return hashlib.sha256(text.encode()).digest()


def dataset_candidates(archive):
    names = defaultdict(list)
    repositories = defaultdict(list)
    with tarfile.open(archive, "r:xz") as tar:
        for row in tar.extractfile("LICENSES/project_license_map.txt"):
            slug = row.decode().split(maxsplit=1)[0]
            if GITHUB_SLUG.fullmatch(slug):
                names[slug.replace("/", "-").lower()].append(slug)
        for row in map(json.loads, tar.extractfile("python/line_completion.jsonl")):
            meta = row["metadata"]
            match = REPOSITORY_ID.fullmatch(meta["repository"])
            if not match:
                continue
            slugs = names[match[1].lower()]
            if len(slugs) != 1:
                continue
            path = Path(meta["file"])
            if path.is_absolute() or ".." in path.parts or path.suffix != ".py":
                continue
            line = row["prompt"].rsplit("\n", 1)[-1] + row["groundtruth"]
            statement = one_statement(line)
            if statement is not None and called_names(statement):
                repositories[(slugs[0], match[2])].append((meta, line))
    return repositories


def checkout(root, slug, abbreviation):
    if not GITHUB_SLUG.fullmatch(slug) or not re.fullmatch("[0-9a-f]{7,40}", abbreviation):
        raise ValueError("Invalid snapshot source")
    project = root / slug.replace("/", "_")
    if not project.exists():
        response = abbreviation
        if len(abbreviation) < 40:
            response = subprocess.check_output(["gh", "api", f"repos/{slug}/commits/{abbreviation}",
                                                "--jq", ".sha"], text=True, timeout=30).strip()
        if not re.fullmatch("[0-9a-f]{40}", response) or not response.startswith(abbreviation):
            raise ValueError(f"GitHub returned a different revision for {slug}")
        with TemporaryDirectory(dir=root) as staging:
            staged = Path(staging) / "checkout"
            staged.mkdir()
            git(staged, "init", "--quiet")
            git(staged, "remote", "add", "origin", f"https://github.com/{slug}.git")
            subprocess.run(
                ["git", "-C", staged, "fetch", "--quiet", "--depth=1", "origin", response],
                check=True, timeout=60,
            )
            git(staged, "-c", "core.hooksPath=/dev/null", "checkout", "--detach", "--quiet", response)
            staged.rename(project)
    commit = git(project, "rev-parse", "HEAD").decode().strip()
    if not commit.startswith(abbreviation) or git(project, "status", "--porcelain", "--ignored"):
        raise ValueError(f"Snapshot differs from the published revision for {slug}")
    tree = git(project, "rev-parse", "HEAD^{tree}").decode().strip()
    return project, commit, tree


def select(root, key, candidates):
    slug, abbreviation = key
    try:
        project, commit, tree = checkout(root, slug, abbreviation)
    except (subprocess.SubprocessError, ValueError) as error:
        print(f"Skipping {slug}: {error}", file=sys.stderr)
        return None
    bank = CodeBank(project)
    counts = Counter(usage.signature for usage in bank.usages)
    for meta, line in sorted(candidates, key=lambda item: stable_hash(item[0]["task_id"])):
        path = meta["file"]
        start = meta["groundtruth_start_lineno"] + 1
        if path not in bank.files or not 0 < start <= len(bank.files[path]):
            continue
        source_line = bank.files[path][start - 1]
        if source_line.rstrip() != line.rstrip() or counts[statement_key(one_statement(line))] != 1:
            continue
        source = (project / path).read_text()
        try:
            ast.parse(mask(source, start, start))
        except SyntaxError:
            continue
        return dict(id=meta["task_id"], repo=project.name, slug=slug, commit=commit,
                    path=path, start=start, end=start, tree=tree, fold="crosscodeeval")
    print(f"Skipping {slug}: no matching unique one-line call statement", file=sys.stderr)
    return None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--dataset", type=Path)
    mode.add_argument("--frozen", type=Path)
    parser.add_argument("--snapshots", type=Path, required=True)
    parser.add_argument("--repositories", type=int, default=16)
    args = parser.parse_args()
    if args.repositories <= 0:
        parser.error("--repositories must be positive")
    args.snapshots.mkdir(parents=True, exist_ok=True)
    if args.frozen is not None:
        for case in read(args.frozen):
            project, commit, tree = checkout(args.snapshots, case["slug"], case["commit"])
            if (project.name, commit, tree) != (case["repo"], case["commit"], case["tree"]):
                raise ValueError(f"Pinned checkout differs for {case['id']}")
        return
    repositories = dataset_candidates(args.dataset)
    keys = sorted(repositories, key=lambda key: stable_hash("/".join(key)))
    distinct = {}
    for key in keys:
        distinct.setdefault(key[0].lower(), key)
    ordered = list(distinct.values())
    selected = []
    # Fetch four repositories at a time while preserving the frozen order.
    with ThreadPoolExecutor(max_workers=4) as pool:
        for start in range(0, len(ordered), 4):
            pending = [pool.submit(select, args.snapshots, key, repositories[key])
                       for key in ordered[start:start + 4]]
            for future in pending:
                if (case := future.result()) is not None:
                    selected.append(case)
            if len(selected) >= args.repositories:
                break
    if len(selected) < args.repositories:
        raise ValueError(f"Only {len(selected)} repository snapshots passed validation")
    for case in selected[:args.repositories]:
        print(json.dumps(case, sort_keys=True))


if __name__ == "__main__":
    main()
