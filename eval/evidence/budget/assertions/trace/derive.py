"""Derive line labels from PyTCTracer function links without executing either repository."""
import ast
import hashlib
import json
from pathlib import Path

labels = Path("tracer/experiment-data/ground-truths/function-level/arrow/arrow_ground_truth_function_level.json")
assert hashlib.sha256(labels.read_bytes()).hexdigest() == "2d301038ae9e91c0cc12442d5f20adbcb50cdf49100945d93dfdc90c5ab3b07e"
root = Path("sources/arrow")
methods = {}
for path in sorted(root.glob("*/*.py")):
    rel = path.relative_to(root)
    for cls in ast.parse(path.read_text()).body:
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
    left = check.test.left
    if isinstance(left, ast.Call):
        left = left.func
    name = left.id if isinstance(left, ast.Name) else left.attr
    impl, target = methods[targets[0]]
    print(f"t{i}", test, f"{path}:{check.lineno} {impl}:{target.lineno}",
          f"{name} {target.name}", sep="\t")
