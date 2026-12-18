"""Reproduce Memora retrieval on a pinned, public snapshot. No personal DB access."""
import argparse
import csv
import json
from pathlib import Path
import re
import sqlite3
from statistics import median
import subprocess
import sys
from tempfile import TemporaryDirectory
from time import perf_counter

ROOT = Path(__file__).resolve().parents[1]
REV = "28c65525a1a5b6b5b3aa36e4d41d48457d60a171"
CASES = []
for group in ("memora", "holdout"):
    with (ROOT / f"eval/{group}.tsv").open() as src:
        CASES.extend(dict(case, group=group) for case in csv.DictReader(src, delimiter="\t"))


SUPPORTED = {".rs", ".js", ".jsx", ".cjs", ".mjs", ".ts", ".tsx", ".cts", ".mts", ".py"}


def snapshot(tmp, source_only=False):
    repo = tmp / "public"
    repo.mkdir()
    data = subprocess.check_output(["git", "archive", REV], cwd=ROOT)
    subprocess.run(["tar", "-x"], input=data, cwd=repo, check=True)
    if source_only:
        for path in repo.rglob("*"):
            if path.is_symlink() or (path.is_file() and path.suffix not in SUPPORTED):
                path.unlink()
    subprocess.run(["git", "init", "-q"], cwd=repo, check=True)
    subprocess.run(["git", "add", "-f", "."], cwd=repo, check=True)
    return repo


def import_session(source, target, repo):
    # Project relocation changes only cwd metadata. Drop all tools and non-chat events.
    active = False
    with source.open() as src, target.open("w") as out:
        for i, line in enumerate(src):
            event = json.loads(line)
            payload = event.get("payload", {})
            if i == 0 and (event["type"] != "session_meta" or payload.get("cwd") != str(ROOT)):
                raise ValueError("Expected a Memora project session")
            if event["type"] in ("session_meta", "turn_context"):
                active = payload.get("cwd") == str(ROOT)
                event["payload"] = {"cwd": str(repo) if active else None}
            elif not (active and event["type"] == "response_item" and
                      payload.get("type") == "message" and payload.get("role") in ("user", "assistant")):
                continue
            print(json.dumps(event, ensure_ascii=False), file=out)


def local(repo, tmp, args):
    db = tmp / "bench.db"

    def run(*command):
        raw = subprocess.check_output([args.binary, "--db", db, "--home", tmp / "home",
                                       "--project", repo, *command], timeout=600)
        return json.loads(raw)

    sessions = tmp / "home/.codex/sessions"
    sessions.mkdir(parents=True)
    for i, path in enumerate(args.session):
        import_session(path, sessions / f"{i}.jsonl", repo)
    scan = run("scan")
    print("Imported messages", scan["observations"], file=sys.stderr)
    variants = [("lexical", ["--lexical"])]
    if args.embedding_port:
        settings = json.dumps(dict(embedding=args.embedding_port, chat=18884, model=""))
        with sqlite3.connect(db) as conn:
            conn.execute("INSERT INTO local_models VALUES(1,?)", (settings,))
        if args.session:
            run("embed", "--history")
        variants.append(("hybrid", []))
    print(run("code-index", *(["--embed"] if args.embedding_port else [])), file=sys.stderr)
    if args.session:
        variants.append(("history", ["--history"]))
    if args.ablation:
        variants = [(f"chunks-{name}", [*flags, "--no-expand"]) for name, flags in variants] + variants
    for variant, flags in variants:
        for i, case in enumerate(CASES):
            start = perf_counter()
            result = run("code", case["query"], "--limit", "12", *flags)
            ms = 1000 * (perf_counter() - start)
            if result["offline"] or (args.embedding_port and "--lexical" not in flags and not result["semantic"]):
                raise RuntimeError("Missing embeddings or offline model")
            hits = result["hits"]
            symbol_rank = next((k for k, h in enumerate(hits, 1) if h["path"] == case["path"]
                                and h["name"].split("::")[-1] == case["symbol"]
                                and ("line" not in case or h["start"] == int(case["line"]))), 0)
            yield row(variant, i, [h["path"] for h in hits], ms, symbol_rank,
                      sum(bool(h["references"]) for h in hits[:5]))


def row(provider, i, paths, ms, symbol="-", references="-"):
    paths = list(dict.fromkeys(paths))[:5]
    case = CASES[i]
    rank = paths.index(case["path"]) + 1 if case["path"] in paths else 0
    return [provider, case["group"], i+1, rank, symbol, references, round(ms, 1), ",".join(paths)]


def augment_rows(i, result, ms):
    if result.get("isError") or "content" not in result:
        raise RuntimeError(f"Augment failed on question {i+1}")
    body = "\n".join(block["text"] for block in result["content"] if block["type"] == "text")
    paths = re.findall(r"^Path: (.+)$", body, re.MULTILINE)
    if not paths:
        raise ValueError(f"Missing Augment paths on question {i+1}")
    yield row("auggie", i, paths, ms)
    yield row("auggie-source", i, [p for p in paths if Path(p).suffix in SUPPORTED], ms)


def augment(repo):
    # A separate run only ever sees the public archive. No private history inputs.
    cmd = ["auggie", "--mcp", "--workspace-root", str(repo), "--no-discover-workspaces",
           "--no-session", "--no-extensions", "--no-skills", "--no-rules"]
    with subprocess.Popen(cmd, cwd=repo, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as proc:
        def call(seq, method, params):
            msg = dict(jsonrpc="2.0", method=method, params=params)
            if seq:
                msg["id"] = seq
            print(json.dumps(msg), file=proc.stdin, flush=True)
            if seq:
                for line in proc.stdout:
                    reply = json.loads(line)
                    if reply.get("id") == seq:
                        return reply["result"]
                raise RuntimeError("MCP connection closed")
        try:
            call(1, "initialize", dict(protocolVersion="2025-06-18", capabilities={},
                                       clientInfo=dict(name="memora-eval", version="1.0")))
            call(None, "notifications/initialized", {})
            call(2, "tools/list", {})
            for i, case in enumerate(CASES):
                start = perf_counter()
                result = call(3+i, "tools/call", dict(name="codebase-retrieval",
                              arguments=dict(information_request=case["query"])))
                yield from augment_rows(i, result, (perf_counter()-start)*1000)
        finally:
            proc.terminate()


def report(rows):
    out = csv.writer(sys.stdout, delimiter="\t", lineterminator="\n")
    out.writerow("provider group id file_rank5 symbol_rank12 links5 ms files5".split())
    out.writerows(rows)
    for name in dict.fromkeys(r[0] for r in rows):
        for group in [*dict.fromkeys(r[1] for r in rows), "all"]:
            subset = [r for r in rows if r[0] == name and group in (r[1], "all")]
            ranks = [r[3] for r in subset]
            hits = [sum(0 < rank <= k for rank in ranks) for k in (1, 3, 5)]
            mrr = sum(1/rank for rank in ranks if rank)/len(ranks)
            print(name, group, len(ranks), hits, round(mrr, 3), round(median(r[6] for r in subset), 1), file=sys.stderr)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/debug/memora")
    parser.add_argument("--embedding-port", type=int)
    parser.add_argument("--session", type=Path, action="append", default=[])
    parser.add_argument("--ablation", action="store_true", help="also measure chunks without call expansion")
    parser.add_argument("--auggie", action="store_true", help="index public snapshot with Augment instead")
    parser.add_argument("--blind", action="store_true", help="fixed 32 questions, source-only archive, no history")
    args = parser.parse_args()
    if args.blind:
        if args.session:
            parser.error("Blind evaluation excludes session history")
        with (ROOT / "eval/blind/cases.tsv").open() as fp:
            CASES = [dict(case, group="blind") for case in csv.DictReader(fp, delimiter="\t")]
        if len(CASES) != 32 or len({c["path"] for c in CASES}) != 32:
            parser.error("Expected 32 different blind target files")
    if args.auggie and (args.session or args.embedding_port or args.ablation):
        parser.error("Auggie cannot be combined with local history or embeddings")
    with TemporaryDirectory() as folder:
        tmp = Path(folder).resolve()
        repo = snapshot(tmp, source_only=args.blind)
        report(list(augment(repo) if args.auggie else local(repo, tmp, args)))
