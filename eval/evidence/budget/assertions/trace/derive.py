"""Derive line labels from PyTCTracer function links without executing either repository."""
import ast
import hashlib
import json
import sys
from pathlib import Path

repo = sys.argv[1] if len(sys.argv) > 1 else "arrow"
expected = {
    "kedro": "1d4617414d8231f8cc6c4d1ad4cd95496ac836374ec4720ea11cc0038383bfd9",
    "arrow": "2d301038ae9e91c0cc12442d5f20adbcb50cdf49100945d93dfdc90c5ab3b07e",
    "chartify": "dc1ce66b46ca07e89f28c7349bada59c7a2e02544d22a5ace300febe8d39e06b",
}
labels = Path(f"tracer/experiment-data/ground-truths/function-level/{repo}/{repo}_ground_truth_function_level.json")
assert hashlib.sha256(labels.read_bytes()).hexdigest() == expected[repo]
root = Path("sources", repo)
methods = {}
for path in sorted(root.rglob("*.py")):
    rel = path.relative_to(root)
    if repo == "kedro" and (rel.parts[0] not in ("tests", "kedro") or "templates" in rel.parts):
        continue
    for cls in ast.parse(path.read_text(encoding="utf-8")).body:
        if repo == "kedro" and isinstance(cls, ast.FunctionDef):
            methods[".".join((*rel.with_suffix("").parts, cls.name))] = rel, cls
        if not isinstance(cls, ast.ClassDef):
            continue
        for fn in cls.body:
            if isinstance(fn, ast.FunctionDef):
                name = ".".join((*rel.with_suffix("").parts, cls.name, fn.name))
                methods[name] = rel, fn

print("key\ttest\trefs\tvalues")
for i, (test, targets) in enumerate(json.loads(labels.read_bytes()).items(), 1):
    if len(targets) != 1 or test not in methods or targets[0] not in methods:
        continue
    path, fn = methods[test]
    checks = [n for n in ast.walk(fn) if isinstance(n, ast.Assert)]
    if not checks:
        continue
    check = min(checks, key=lambda n: n.lineno)
    left = check.test.left if isinstance(check.test, ast.Compare) else check.test
    if isinstance(left, ast.Call):
        left = left.func
    if not isinstance(left, (ast.Name, ast.Attribute)):
        continue
    name = left.id if isinstance(left, ast.Name) else left.attr
    impl, target = methods[targets[0]]
    print({"arrow": "t", "chartify": "c", "kedro": "k"}[repo] + str(i), test, f"{path}:{check.lineno} {impl}:{target.lineno}",
          f"{name} {target.name}", sep="\t")
