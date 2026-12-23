"""Freeze disjoint public-package probes before editing the planner. No model required."""
import argparse
import ast
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tarfile
import zipfile

SAMPLE_SIZE = 24

ARCHIVES = {
    "py.tar.gz": ("2cd7fad1009c31cc9fb6a035108509e6547547a7a738374f10bd49a09eb3ee3b",
                  "https://files.pythonhosted.org/packages/88/3b/7fa1fe835e2e93fd6d7b52b2f95ae810cf5ba133e1845f726f5a992d62c2/more-itertools-10.6.0.tar.gz"),
    "go.zip": ("319404ea84c8a4e2d3d83f30988b006e7dd04976de3e1a1a90484ad94679fa46",
               "https://proxy.golang.org/github.com/dustin/go-humanize/@v/v1.0.1.zip"),
    "js.tar.gz": ("777598ac703f02b403ef678cd11bce2150ad788f35c774ea7c9cc241a892cb7b",
                  "https://registry.npmjs.org/lodash-es/-/lodash-es-4.17.21.tgz"),
}


def functions(lang, lines):
    if lang == "py":
        for node in ast.parse("\n".join(lines)).body:
            if isinstance(node, ast.FunctionDef) and ast.get_docstring(node):
                doc = node.body[0]
                yield node.name, node.lineno, node.end_lineno, ast.get_docstring(node), doc.lineno, doc.end_lineno
    else:
        for i, line in enumerate(lines):
            match = re.match(r"^(?:func|function) (\w+)\(", line)
            if not match or not i:
                continue
            start = i
            if lang == "go":
                while start and lines[start-1].startswith("//"):
                    start -= 1
            elif lines[i-1].strip() == "*/":
                while start and not lines[start].startswith("/**"):
                    start -= 1
            if start < i and "}" in lines[i+1:]:
                doc = " ".join(s.lstrip("/ *") for s in lines[start:i])
                yield match[1], i+1, lines.index("}", i+1)+1, doc, start+1, i


PROBES = {
    "py.tar.gz": ("7153feccaea1ff2e1472f68d4b57fadb796a2ee49d29f638f1c9cd8fb5ebd916",
                  "https://files.pythonhosted.org/packages/7a/fb/214de4d813f566849956915ff07ee60f2b86424f294525e60e01c460d4d2/boltons-24.0.0.tar.gz"),
}


TRANSFER = {
    "toolz": ("2c86e3d9a04798ac556793bced838816296a2f085017664e4995cb40a1047a02",
              "https://files.pythonhosted.org/packages/8a/0b/d80dfa675bf592f636d1ea0b835eab4ec8df6e9415d8cfd766df54456123/toolz-1.0.0.tar.gz"),
    "pydash": ("7cc44ebfe5d362f4f5f06c74c8684143c5ac481376b059ff02570705523f9e2e",
               "https://files.pythonhosted.org/packages/2f/24/91c037f47e434172c2112d65c00c84d475a6715425e3315ba2cbb7a87e66/pydash-8.0.5.tar.gz"),
}


def freeze(root, name, spec):
    digest, url = spec
    archive = root / name
    if not archive.exists():
        subprocess.run(["curl", "-fsSL", url, "-o", archive], check=True)
    assert hashlib.sha256(archive.read_bytes()).hexdigest() == digest
    lang = name.split(".")[0]
    project = root / lang
    project.mkdir()
    examples = {}
    with (zipfile.ZipFile(archive) if lang == "go" else tarfile.open(archive)) as source:
        for entry in source.namelist() if lang == "go" else source.getnames():
            path = Path(entry.split("/", 1)[-1])
            if path.suffix != "." + lang or "test" in str(path).lower():
                continue
            assert not path.is_absolute() and ".." not in path.parts
            data = source.read(entry) if lang == "go" else source.extractfile(entry).read()
            lines = data.decode().splitlines()
            for symbol, begin, end, doc, first, last in list(functions(lang, lines)):
                question = re.split(r"\.\s|\n\s*\n|@", doc)[0].strip()
                question = re.sub(r"\b" + re.escape(symbol) + r"\b", "", question, flags=re.I)
                question = " ".join(question.split())[:180]
                lines[first-1:last] = [""] * (last-first+1)
                body = [i for i in range(begin+1, end+1) if not first <= i <= last]
                writes = [i for i in body if re.search(r"\w+\s*:?=(?!=)", lines[i-1])]
                guards = [i for i in body if re.match(r"\s*(if|for|while|switch)\b", lines[i-1])]
                exits = [i for i in body if re.match(r"\s*(return|yield)\b", lines[i-1])]
                if (symbol.startswith("_") or len(question.split()) < 4 or not exits
                        or not (writes or guards) or end-begin < 6):
                    continue
                refs = sorted({begin, (guards or writes)[0], exits[-1]})
                key = hashlib.sha256(f"v1/{path}/{symbol}".encode()).hexdigest()
                examples[key] = (question, " ".join(f"{path}:{i}" for i in refs))
            dst = project / path
            dst.parent.mkdir(parents=True, exist_ok=True)
            dst.write_text("\n".join(lines) + "\n")
    def git(*args):
        return subprocess.check_output(["git", "-C", project, *args], text=True).strip()
    git("init", "-q")
    git("add", "-f", ".")
    git("-c", "user.name=eval", "-c", "user.email=eval@localhost", "commit", "-qm", "snapshot")
    pairs = [examples[k] for k in sorted(examples)[:SAMPLE_SIZE]]
    for index, label in enumerate(["questions", "refs"]):
        (root / f"{lang}.{label}").write_text(json.dumps([p[index] for p in pairs]))
    print(lang, len(pairs), git("rev-parse", "HEAD^{tree}"))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--probes", action="store_true")
    group.add_argument("--transfer", choices=TRANSFER)
    args = parser.parse_args()
    archives = PROBES if args.probes else ARCHIVES
    if args.transfer:
        archives = {"py.tar.gz": TRANSFER[args.transfer]}
    for archive, spec in archives.items():
        freeze(args.root, archive, spec)
