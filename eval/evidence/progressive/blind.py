"""Pinned, disjoint package snapshots. Evaluate retrieval and executable reuse."""

import ast
import csv
import doctest
import hashlib
import io
import json
import os
import re
import subprocess
import sys
import zipfile
from pathlib import Path

PACKAGES = {
    "inflection": (
        "0.5.1",
        "f38b2b640938a4f35ade69ac3d053042959b62a0f1076a5bbaa1b9526605a8a2",
    ),
    "humanize": (
        "4.12.3",
        "2cbf6370af06568fa6d2da77c86edb7886f3160ecd19ee1ffef07979efc597f6",
    ),
    "python-string-utils": (
        "1.0.0",
        "f1a88700baf99db1a9b6953f44181ad9ca56623c81e257e6009707e2e7851fa4",
    ),
    "jaraco.text": (
        "3.14.0",
        "4ab672c0042e4725e05e3fdabdc86ff2eba852708afe8b62ffbf5fb84ed22d8f",
    ),
}
ENV = {k: v for k, v in os.environ.items() if not k.upper().startswith("MEMORA_")}
ENV["MEMORA_LLAMA_URL"] = "http://127.0.0.1:18885"
PROFILE = """(version 1)(allow default)
(deny file-read* (subpath "/Users") (subpath "/private/var") (subpath "/private/tmp"))
(deny network*)(deny file-write*)(deny process-fork)"""
RUNNER = """
import json,sys,doctest,resource,re,math,string,datetime,itertools,functools,collections,typing,unicodedata
resource.setrlimit(resource.RLIMIT_CPU,(2,2))
src,doc,name=json.load(sys.stdin)
ns=globals().copy()
exec(compile('from __future__ import annotations\\n'+src,'<snippet>','exec'),ns)
tests=doctest.DocTestParser().get_doctest(doc,ns,name,'<examples>',0)
result=doctest.DocTestRunner().run(tests,out=lambda _:None)
sys.exit(0 if result.attempted and not result.failed else 1)
"""


def passes(src, doc, name):
    # Never run examples in the retrieval process or without the OS sandbox.
    try:
        return (
            subprocess.run(
                [
                    "/usr/bin/sandbox-exec",
                    "-p",
                    PROFILE,
                    sys.executable,
                    "-I",
                    "-S",
                    "-B",
                    "-c",
                    RUNNER,
                ],
                check=False,
                env={},
                cwd="/",
                input=json.dumps([src, doc, name]),
                text=True,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                timeout=4,
            ).returncode
            == 0
        )
    except subprocess.TimeoutExpired:
        return False


def get(url):
    return subprocess.check_output(
        ["curl", "-fsSL", "--proto", "=https", "--retry", "2", url], timeout=90
    )


def prepare(dest):
    dest.mkdir(parents=True)
    cases = []
    for group, (version, digest) in PACKAGES.items():
        root = dest / group
        root.mkdir()
        meta = json.loads(get(f"https://pypi.org/pypi/{group}/{version}/json"))
        wheel = get(
            next(f["url"] for f in meta["urls"] if f["digests"]["sha256"] == digest)
        )
        if hashlib.sha256(wheel).hexdigest() != digest:
            raise ValueError(group)
        with zipfile.ZipFile(io.BytesIO(wheel)) as archive:
            for path in sorted(archive.namelist()):
                if not re.fullmatch(r"(?:\w+/)*\w+\.py", path):
                    continue
                tree = ast.parse(archive.read(path))
                docs = {
                    n.name: ast.get_docstring(n)
                    for n in tree.body
                    if isinstance(n, ast.FunctionDef)
                }
                for n in ast.walk(tree):
                    if (
                        isinstance(
                            n,
                            (
                                ast.Module,
                                ast.FunctionDef,
                                ast.AsyncFunctionDef,
                                ast.ClassDef,
                            ),
                        )
                        and ast.get_docstring(n) is not None
                    ):
                        n.body = n.body[1:] or [ast.Pass()]
                src = ast.unparse(tree)
                target = root / path
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_text(src, encoding="utf-8")
                for fn in ast.parse(src).body:
                    if (
                        not isinstance(fn, ast.FunctionDef)
                        or fn.name.startswith("_")
                        or not docs.get(fn.name)
                    ):
                        continue
                    doc = docs[fn.name]
                    q = " ".join(doc.split("\n\n")[0].split(">>>")[0].split())
                    if not q or fn.name.lower() in q.lower() or q in src:
                        continue
                    body = "\n".join(src.splitlines()[fn.lineno - 1 : fn.end_lineno])
                    key = hashlib.sha256(
                        f"{digest}/{path}/{fn.lineno}".encode()
                    ).hexdigest()[:16]
                    executable = False
                    if ">>>" in doc and not fn.decorator_list:
                        try:
                            examples = doctest.DocTestParser().get_examples(doc)
                        except ValueError:
                            examples = []
                        if any(
                            re.search(r"\b" + re.escape(fn.name) + r"\(", ex.source)
                            and ex.want
                            for ex in examples
                        ):
                            executable = passes(body, doc, fn.name) and not passes(
                                "def " + fn.name + "(*a, **kw): return None",
                                doc,
                                fn.name,
                            )
                    cases.append(
                        {
                            "group": group,
                            "key": key,
                            "path": path,
                            "start": fn.lineno,
                            "end": fn.end_lineno,
                            "q": q,
                            "name": fn.name,
                            "examples": doc if executable else "",
                        }
                    )
        subprocess.run(["git", "init", "-q"], cwd=root, check=True)
        subprocess.run(["git", "add", "."], cwd=root, check=True)
    manifest = json.dumps(cases, sort_keys=True).encode()
    (dest / "cases.json").write_bytes(manifest)
    print(
        "Frozen",
        len(cases),
        "executable",
        sum(bool(c["examples"]) for c in cases),
        hashlib.sha256(manifest).hexdigest(),
    )


def evaluate(dest, binary, label):
    cases = json.loads((dest / "cases.json").read_bytes())
    with (dest / (label + ".tsv")).open("w", encoding="utf-8") as out:
        writer = csv.writer(out, delimiter="\t", lineterminator="\n")
        writer.writerow(
            [
                "group",
                "key",
                "budget",
                "first",
                "complete",
                "executable",
                "passed",
                "bytes",
            ]
        )
        for group in PACKAGES:
            root = dest / group

            def call(*args, root=root, group=group):
                return json.loads(
                    subprocess.check_output(
                        [
                            binary,
                            "--project",
                            root,
                            "--home",
                            dest / (group + ".home"),
                            "--db",
                            dest / (group + ".db"),
                            *args,
                        ],
                        env=ENV,
                        timeout=120,
                    )
                )

            call("code-index", "--embed")
            for c in cases:
                if c["group"] != group:
                    continue
                res = call("code", "--limit", "12", "--", c["q"])
                assert res["semantic"] and not res["offline"] and not res["stale"]
                first = any(
                    h["path"] == c["path"] and h["start"] == c["start"]
                    for h in res["hits"][:1]
                )
                src = (root / c["path"]).read_text(encoding="utf-8").splitlines()
                for b in (2048, 4096):
                    page = call("task-context", "--budget", str(b), "--", c["q"])
                    assert page["used_bytes"] <= b
                    lines = {}
                    for item in page["evidence"]:
                        if item.get("path") == c["path"]:
                            excerpt = item["excerpt"].split("\n")
                            assert excerpt == src[item["start"] - 1 : item["end"]]
                            lines.update(enumerate(excerpt, item["start"]))
                    positions = range(c["start"], c["end"] + 1)
                    full = all(n in lines for n in positions)
                    test = bool(c["examples"])
                    restored = "\n".join(lines.get(n, "") for n in positions)
                    passed = test and passes(restored, c["examples"], c["name"])
                    writer.writerow(
                        [
                            group,
                            c["key"],
                            b,
                            int(first),
                            int(full),
                            int(test),
                            int(passed),
                            page["used_bytes"],
                        ]
                    )
                out.flush()
            print(label, group, flush=True)


if __name__ == "__main__":
    folder = Path(sys.argv[1]).resolve()
    if len(sys.argv) == 2:
        prepare(folder)
    else:
        evaluate(folder, *sys.argv[2:])
