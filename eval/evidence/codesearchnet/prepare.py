import ast
import collections
import hashlib
import json
import re
import subprocess
from pathlib import Path

import duckdb

assert (
    hashlib.sha256(Path("test.parquet").read_bytes()).hexdigest()
    == "3167e79ee7f081d825bf97b96d3a6b2d96428b00f6a98125be943384d8afae5f"
)
for group, repo in [("dev", "apache/airflow"), ("blind", "PyCQA/pylint")]:
    root = Path(group)
    root.mkdir()
    rows = duckdb.sql(
        "select func_path_in_repository,func_name,func_code_string,func_documentation_string,func_code_url from 'test.parquet' where repository_name=? order by func_code_url,func_name",
        params=[repo],
    ).fetchall()
    modules = collections.defaultdict(list)
    candidates = []
    for path, name, code, doc, url in rows:
        if (
            not path.endswith(".py")
            or not re.fullmatch(r"[a-zA-Z0-9_/.-]+", path)
            or ".." in path
            or path.startswith("/")
        ):
            continue
        try:
            f = ast.parse(code).body[0]
            if not isinstance(f, (ast.FunctionDef, ast.AsyncFunctionDef)):
                continue
            for node in ast.walk(f):
                if (
                    isinstance(
                        node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)
                    )
                    and ast.get_docstring(node, clean=False) is not None
                ):
                    del node.body[0]
            if not f.body:
                continue
            text = ast.unparse(f)
            ast.parse(text)
        except (ValueError, SyntaxError, IndexError):
            continue
        start = len(modules[path]) + 1
        lines = text.splitlines()
        modules[path].extend(lines + ["", ""])
        q = " ".join(doc.strip().split("\n\n")[0].split())
        if (
            8 <= len(q.split()) <= 40
            and not re.search(r"\b" + re.escape(f.name) + r"\b", q, re.IGNORECASE)
            and 4 <= len(lines) <= 40
            and len(text.encode()) <= 1300
        ):
            candidates.append(
                {
                    "key": hashlib.sha256(url.encode()).hexdigest()[:12],
                    "q": q,
                    "path": path,
                    "start": start,
                    "end": start + len(lines) - 1,
                    "name": f.name,
                    "url": url,
                }
            )
    for path, lines in modules.items():
        p = root / path
        p.parent.mkdir(exist_ok=True, parents=True)
        p.write_text("\n".join(lines), encoding="utf-8")
    counts = collections.Counter(c["q"] for c in candidates)
    corpus = "\n".join("\n".join(lines) for lines in modules.values())
    cases = sorted(
        [c for c in candidates if counts[c["q"]] == 1 and c["q"] not in corpus],
        key=lambda c: c["key"],
    )[:48]
    Path(group + ".json").write_text(json.dumps(cases, indent=2))
    for args in [
        ["init", "-q"],
        ["add", "-f", "."],
        [
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            "snapshot",
        ],
    ]:
        subprocess.run(["git", *args], check=True, cwd=root)
    print(group, len(rows), len(modules), len(cases))
