"""Pinned public code-only workspaces for cost and cross-repository measurements."""

import argparse
import csv
import json
import sqlite3
import subprocess
import sys
import tarfile
from io import BytesIO
from pathlib import Path
from time import perf_counter

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
import compare

REVISIONS = {
    "pero": "bab5d83356144475b18861f72b718d992dbc7770",
    "entrix": "17a3c1dd0643696a26cbe036db51b57f680e6151",
    "memora": compare.REV,
}


def archive(source, root, name):
    data = subprocess.check_output(["git", "archive", REVISIONS[name]], cwd=source)
    root.mkdir(parents=True)
    with tarfile.open(fileobj=BytesIO(data)) as files:
        for entry in files:
            path = Path(entry.name)
            if (
                not entry.isfile()
                or path.suffix not in compare.SUPPORTED
                or entry.size > 1048576
            ):
                continue
            if path.is_absolute() or ".." in path.parts:
                raise ValueError("Unsafe path")
            body = files.extractfile(entry).read()
            if b"\0" in body:
                continue
            try:
                body.decode()
            except UnicodeDecodeError:
                continue
            dest = root / path
            dest.parent.mkdir(exist_ok=True, parents=True)
            dest.write_bytes(body)
    subprocess.run(["git", "init", "-q"], cwd=root, check=True)
    subprocess.run(["git", "add", "-f", "."], cwd=root, check=True)


def invoke(binary, folder, *args):
    return json.loads(
        subprocess.check_output(
            [
                binary,
                "--db",
                folder / "db",
                "--home",
                folder / "home",
                "--project",
                folder / "source",
                *args,
            ]
        )
    )


def ports(folder, embedding, chat):
    with sqlite3.connect(folder / "db") as conn:
        conn.execute(
            "INSERT OR REPLACE INTO local_models VALUES(1,?)",
            (json.dumps({"embedding": embedding, "chat": chat, "model": ""}),),
        )


def prepare(binary, folder, source, name, embedding):
    archive(source, folder / "source", name)
    report = invoke(binary, folder, "code-index")
    ports(folder, embedding, 18884)
    print(name, report, flush=True, file=sys.stderr)


def questions(name, cases=None):
    if cases is not None:
        with cases.open() as source:
            return [dict(r, group=name) for r in csv.DictReader(source, delimiter="\t")]
    sets = {
        "memora": [
            ("dev", "blind/cases"),
            ("second", "rerank/cases"),
            ("specific", "rerank/specific"),
        ],
        "pero": [("pero", "cost/pero")],
        "entrix": [("entrix", "cost/entrix")],
    }
    rows = []
    for group, stem in sets[name]:
        with (HERE.parent / (stem + ".tsv")).open() as source:
            rows.extend(
                dict(r, group=group) for r in csv.DictReader(source, delimiter="\t")
            )
    if len(rows) != (80 if name == "memora" else 20):
        raise ValueError("Incomplete evaluation set")
    return rows


def augment(name, source, cases=None):
    from tempfile import TemporaryDirectory

    if name == "memora":
        raise ValueError("Use the stored source-only results for Memora")
    with TemporaryDirectory() as tmp:
        repo = Path(tmp).resolve() / "public"
        archive(source, repo, name)
        compare.CASES = questions(name, cases)
        compare.report(list(compare.augment(repo, require_index=True)))


def score(
    binary, folder, name, mode, model, *, cases=None, no_expand=False, modules=False
):
    with sqlite3.connect(folder / "db") as conn:
        chunks, vectors = conn.execute(
            "SELECT count(*),count(vector) FROM code_chunk"
        ).fetchone()
    if not chunks or vectors != chunks:
        raise RuntimeError(f"Incomplete index for {name}: {vectors}/{chunks} vectors")
    cases = questions(name, cases)
    writer = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    writer.writerow(
        [
            "group",
            "id",
            "model",
            "mode",
            "status",
            "picked",
            "file_rank5",
            "symbol_rank12",
            "ms",
            "files5",
        ]
    )
    flags = {"base": [], "always": ["--rerank"], "auto": ["--rerank=auto"]}[mode]
    if modules:
        flags.append("--modules")
    if no_expand:
        flags.append("--no-expand")
    for i, case in enumerate(cases, 1):
        start = perf_counter()
        result = invoke(binary, folder, "code", case["query"], "--limit", "12", *flags)
        ms = 1000 * (perf_counter() - start)
        if result["offline"] or not result["semantic"] or result["history"]:
            raise RuntimeError(f"Invalid retrieval mode on question {i}")
        hits = result["hits"]
        decision = result.get("rerank", {})
        status = decision.get("status", "off")
        if (
            status
            not in {
                "base": {"off"},
                "auto": {"confident", "selected", "exact", "insufficient"},
                "always": {"selected", "exact", "insufficient"},
            }[mode]
        ):
            raise RuntimeError(f"Unexpected rerank status on question {i}: {status}")
        paths = list(dict.fromkeys(h["path"] for h in hits))[:5]
        rank = paths.index(case["path"]) + 1 if case["path"] in paths else 0
        symbol = next(
            (
                j
                for j, h in enumerate(hits, 1)
                if h["path"] == case["path"]
                and h["start"] == int(case["line"])
                and h["name"].split("::")[-1] == case["symbol"]
            ),
            0,
        )
        writer.writerow(
            [
                case["group"],
                i,
                model,
                mode,
                status,
                decision.get("original_rank", "-"),
                rank,
                symbol,
                round(ms, 1),
                ",".join(paths),
            ]
        )
        sys.stdout.flush()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("name", choices=REVISIONS)
    parser.add_argument(
        "--source", type=Path, help="checkout with the pinned public commit"
    )
    parser.add_argument(
        "--work", type=Path, help="scratch parent directory for reusable indexes"
    )
    parser.add_argument(
        "--binary", type=Path, default=compare.ROOT / "target/release/memora"
    )
    parser.add_argument("--embedding", type=int, default=19385)
    parser.add_argument("--chat", type=int)
    parser.add_argument("--label")
    parser.add_argument("--modules", action="store_true", help="enable module recall")
    parser.add_argument(
        "--cases", type=Path, help="override the question TSV for this repository"
    )
    parser.add_argument(
        "--no-expand", action="store_true", help="disable Memora ranking expansion"
    )
    parser.add_argument(
        "action", choices=["index", "base", "always", "auto", "augment"]
    )
    args = parser.parse_args()
    if args.action in ("index", "augment") and not args.source:
        parser.error("--source required")
    if args.action == "augment":
        augment(args.name, args.source, args.cases)
        sys.exit(0)
    if not args.work:
        parser.error("--work required")
    folder = args.work.resolve() / args.name
    if args.action == "index":
        if not folder.exists():
            prepare(args.binary, folder, args.source, args.name, args.embedding)
        ports(folder, args.embedding, 18884)
        print(invoke(args.binary, folder, "code-index", "--embed"))
    else:
        if args.action != "base" and not (args.label and args.chat):
            parser.error("--label and --chat required")
        ports(folder, args.embedding, args.chat or 18884)
        score(
            args.binary,
            folder,
            args.name,
            args.action,
            "none" if args.action == "base" else args.label,
            cases=args.cases,
            no_expand=args.no_expand,
            modules=args.modules,
        )
