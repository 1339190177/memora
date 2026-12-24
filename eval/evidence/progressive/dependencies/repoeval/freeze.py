"""Freeze cross-file, statically resolvable calls from the public RepoEval snapshots."""
import argparse
import ast
from collections import defaultdict
from collections.abc import Iterator
import hashlib
import json
from pathlib import Path, PurePosixPath
import stat
import subprocess
import zipfile

FUNCTION = (ast.FunctionDef, ast.AsyncFunctionDef)
SCOPES = (*FUNCTION, ast.ClassDef)
PATTERN_BINDINGS = tuple(getattr(ast, kind) for kind in ("MatchAs", "MatchStar") if hasattr(ast, kind))
SAMPLE = "api_level_completion_2k_context_codex.test.jsonl"


def walk_scope(node: ast.AST) -> Iterator[ast.AST]:
    for child in ast.iter_child_nodes(node):
        yield child
        if not isinstance(child, (*SCOPES, ast.Lambda)):
            yield from walk_scope(child)


def bounds(node):
    return [min([node.lineno, *(d.lineno for d in node.decorator_list)]), node.end_lineno]


def module_suffixes(path):
    parts = PurePosixPath(path).with_suffix("").parts
    if parts[-1] == "__init__":
        parts = parts[:-1]
    return (parts[i:] for i in range(len(parts)))


def relative_module(path, layer, module):
    if not layer:
        return tuple(module.split(".")), False
    parent = PurePosixPath(path).parts[:-1]
    if layer > len(parent):
        return (), True
    return parent[: len(parent) - layer + 1] + tuple((module or "").split(".") if module else ()), True


def target_definition(modules, caller_path, parts, relative, name):
    candidates = modules.get(parts, {})
    if relative:
        module = "/".join(parts)
        candidates = {p: t for p, t in candidates.items() if p in {module + ".py", module + "/__init__.py"}}
    if len(candidates) != 1:
        return None
    path, tree = next(iter(candidates.items()))
    if path == caller_path:
        return None
    defs = [n for n in tree.body if isinstance(n, FUNCTION) and n.name == name]
    if len(defs) == 1:
        return [path, name, *bounds(defs[0])]
    return None


def call_path(expr):
    if isinstance(expr, ast.Name):
        return [expr.id]
    if isinstance(expr, ast.Attribute):
        parts = call_path(expr.value)
        return [*parts, expr.attr] if parts else []
    return []


def import_name(node, alias):
    if isinstance(node, ast.Import):
        return alias.asname or alias.name.split(".")[0]
    return alias.asname or alias.name


def resolve_call(modules, path, tree, caller, call, scope):
    names = call_path(call.func)
    if not names:
        return None
    root, *attrs = names
    if any(binds_name(n, root) for n in scope):
        return None
    imports = [
        (node, alias) for node in scope if isinstance(node, (ast.Import, ast.ImportFrom))
        for alias in node.names if import_name(node, alias) in {root, "*"}
    ]
    if len(imports) != 1:
        return None
    node, alias = imports[0]
    if node not in [*tree.body, *caller.body] or node.lineno >= call.lineno or alias.name == "*":
        return None
    if isinstance(node, ast.ImportFrom):
        parts, relative = relative_module(path, node.level, node.module)
        rest = [alias.name, *attrs]
    else:
        parts, relative = (), False
        rest = [*alias.name.split("."), *attrs] if alias.asname else [root, *attrs]
        if tuple(rest[:-1])[:len(alias.name.split("."))] != tuple(alias.name.split(".")):
            return None
    return target_definition(modules, path, (*parts, *rest[:-1]), relative, rest[-1])


def binds_name(node, name):
    if isinstance(node, ast.Name):
        return node.id == name and isinstance(node.ctx, (ast.Store, ast.Del))
    if isinstance(node, (ast.arg, ast.ExceptHandler)):
        return (node.arg if isinstance(node, ast.arg) else node.name) == name
    if isinstance(node, (*SCOPES, *PATTERN_BINDINGS)):
        return node.name == name
    return False


def caller_scopes(node, owners=()):
    for child in node.body:
        if isinstance(child, ast.ClassDef):
            yield from caller_scopes(child, (*owners, child.name))
        elif isinstance(child, FUNCTION):
            yield child, ".".join((*owners, child.name))


def case_at(path, caller, name, call, target):
    return {
        "caller": [path, name, *bounds(caller)],
        "site": [call.lineno, call.end_lineno],
        "callee": target,
    }


def resolve_cases(trees, modules, requested=None):
    for path, (_, tree) in trees.items():
        if requested is not None and path not in requested:
            continue
        module_scope = list(walk_scope(tree))
        for caller, name in caller_scopes(tree):
            local_scope = list(walk_scope(caller))
            scope = [*module_scope, *local_scope]
            for call in local_scope:
                if not isinstance(call, ast.Call):
                    continue
                if requested is not None and not any(
                    start <= call.lineno <= call.end_lineno <= end for start, end in requested[path]
                ):
                    continue
                target = resolve_call(modules, path, tree, caller, call, scope)
                if target:
                    yield case_at(path, caller, name, call, target)


def snapshot(archive, root):
    repos = defaultdict(dict)
    seen = set()
    # Use the tracked Python sources for both retrieval providers.
    for info in archive.infolist():
        parts = PurePosixPath(info.filename).parts
        if not info.filename.endswith(".py") or len(parts) < 2:
            continue
        repo, *relative = parts
        if PurePosixPath(info.filename).is_absolute() or ".." in parts or info.filename in seen:
            raise ValueError(info.filename)
        if stat.S_ISLNK(info.external_attr >> 16):
            continue
        seen.add(info.filename)
        data = archive.read(info)
        path = root / repo / Path(*relative)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
        try:
            tree = ast.parse(data, filename=info.filename)
            source = data.decode("utf-8").splitlines()
        except (SyntaxError, UnicodeDecodeError, ValueError):
            continue
        repos[repo]["/".join(relative)] = (source, tree)
    for repo in repos:
        project = root / repo
        subprocess.run(["git", "init", "-q", project], check=True)
        subprocess.run(["git", "-C", project, "-c", "core.autocrlf=false", "add", "-f", "."], check=True)
        subprocess.run(["git", "-C", project, "config", "core.autocrlf", "false"], check=True)
        subprocess.run(
            ["git", "-C", project, "-c", "user.name=RepoEval", "-c", "user.email=repoeval@example.invalid",
             "-c", "core.hooksPath=/dev/null", "-c", "commit.gpgsign=false", "commit", "-qm", "RepoEval snapshot"],
            check=True,
        )
    return repos


def freeze(meta_rows, repos, count):
    locations = defaultdict(lambda: defaultdict(dict))
    for row in meta_rows:
        repo, *segments = row["fpath_tuple"]
        path = "/".join(segments)
        if path not in repos[repo]:
            continue
        source, _ = repos[repo][path]
        start = row["line_no"] + 1
        completion = row["ground_truth"].splitlines()
        end = start + len(completion) - 1
        if [line.rstrip() for line in source[start - 1 : end]] == [line.rstrip() for line in completion]:
            locations[repo][path][start, end] = row["task_id"]

    for repo, trees in sorted(repos.items()):
        modules = defaultdict(dict)
        for path, (_, tree) in trees.items():
            for suffix in module_suffixes(path):
                modules[suffix][path] = tree
        original = defaultdict(list)
        for case in resolve_cases(trees, modules, locations[repo]):
            first, last = case["site"]
            path = case["caller"][0]
            for (start, end), key in locations[repo][path].items():
                if start <= first <= last <= end:
                    original[key].append(case)
        official = [dict(cases[0], id=key, origin="RepoEval API") for key, cases in original.items() if len(cases) == 1]

        def stable(case):
            return hashlib.sha256(json.dumps(case, sort_keys=True).encode()).digest()

        mined = sorted(resolve_cases(trees, modules), key=stable)
        candidates = sorted(official, key=stable)
        candidates.extend(
            dict(case, id=repo + "/snapshot-" + stable(case).hex()[:12], origin="RepoEval snapshot")
            for case in mined
        )
        callee_seen = set()
        caller_seen = set()
        for case in candidates:
            callee = tuple(case["callee"])
            caller = tuple(case["caller"])
            if caller in caller_seen or callee in callee_seen:
                continue
            case["repo"] = repo
            yield case
            caller_seen.add(caller)
            callee_seen.add(callee)
            if len(caller_seen) == count:
                break


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("datasets", type=Path)
    parser.add_argument("source", type=Path)
    parser.add_argument("snapshots", type=Path)
    parser.add_argument("--per-repository", type=int, default=8)
    args = parser.parse_args()
    args.snapshots.mkdir()
    with zipfile.ZipFile(args.datasets) as dataset, zipfile.ZipFile(args.source) as source:
        metadata = [json.loads(line)["metadata"] for line in dataset.open(SAMPLE)]
        cases = freeze(metadata, snapshot(source, args.snapshots), args.per_repository)
    for case in cases:
        project = args.snapshots / case["repo"]
        case["tree"] = subprocess.check_output(["git", "-C", project, "write-tree"], text=True).strip()
        path, caller, _, _ = case["caller"]
        case["en"] = f"In `{path}`, show the imported function called at line {case['site'][0]} inside `{caller}` and its implementation."
        case["zh"] = f"`{path}` 中的 `{caller}` 在第 {case['site'][0]} 行调用了哪个导入函数？请展示调用位置和被调用函数的实现。"
        print(json.dumps(case, ensure_ascii=False))


if __name__ == "__main__":
    main()
