"""Check saved evidence bitmaps, or capture and verify one local MCP run."""
import argparse
import csv
import json
import math
import statistics
import subprocess
import tempfile
import time
from pathlib import Path
from threading import Timer

HERE = Path(__file__).resolve().parent
TREE = "a73e86cf81ef5eef16713ccacaf15c1fcb1ebb6a"
LIMITS = {"task-4096": 4096, "task-8192": 8192, "task-default": None}
FIELDS = "variant key kind hits ms tokens bytes".split()


def read(path):
    with path.open(encoding="utf-8") as stream:
        return list(csv.DictReader(stream, delimiter="\t"))


def requested_schema(versioned):
    return "memora.task-evidence/v2" if versioned == "compact" else "memora.task-evidence/v1"


def expanded_wire(data):
    """Lossless v2-to-v1 expansion without retrieving/reranking any source."""
    assert data["schema"] == "memora.task-evidence/v2"
    expanded = dict(data)
    table = expanded.pop("code_sources")
    expanded["schema"] = "memora.task-evidence/v1"
    expanded["evidence"] = []
    for row in data["evidence"]:
        if "file" not in row:
            expanded["evidence"].append(row)
            continue
        assert 0 <= row["file"] < len(table)
        source = table[row["file"]]
        start, end = row["lines"]
        ref = dict(provider="code", record=source["path"], revision=data["head"] or "unborn",
                   digest=row["digest"], anchor=dict(type="lines", start=start, end=end))
        expanded["evidence"].append(dict(ref=ref, kind=source["kind"], provenance="working_tree",
                                         rank=row["rank"], excerpt=row["excerpt"], handle=row["handle"]))
    while True:
        wire = json.dumps(expanded, ensure_ascii=False, separators=(",", ":"))
        used = len(wire.encode())
        if expanded["used_bytes"] == used:
            return wire
        expanded["used_bytes"] = used


def source_rows(data):
    if data.get("schema") == "memora.task-evidence/v2":
        data = json.loads(expanded_wire(data))
    if data.get("schema") != "memora.task-evidence/v1":
        return [row for row in data["evidence"] if "path" in row]
    result = []
    for row in data["evidence"]:
        ref = row["ref"]
        if ref["provider"] != "code":
            continue
        # The versioned replay is unpinned code-only, so these are verified
        # working-tree intervals, not graph edge witnesses.
        assert row["handle"] and ref["anchor"]["type"] == "lines"
        result.append(dict(path=ref["record"], start=ref["anchor"]["start"],
                           end=ref["anchor"]["end"], excerpt=row["excerpt"]))
    return result


def measure(text, project, case, limit, tokenizer):
    data = json.loads(text)
    size = len(text.encode())
    tokens = len(tokenizer.encode_ordinary(text))
    assert data["limit_bytes"] == (65536 if limit else 8192)
    assert size == data["used_bytes"] <= data["limit_bytes"]
    assert data.get("limit_tokens") == limit and (not limit or tokens <= limit)
    paths, coords = set(), set()
    for row in source_rows(data):
        path = row["path"]
        paths.add(path)
        lines = row["excerpt"].split("\n")
        assert row["end"] == row["start"] + len(lines) - 1
        expected = (project / path).read_text().splitlines()
        for number, line in enumerate(lines, row["start"]):
            assert (path, number) not in coords
            assert line.strip() == expected[number - 1].strip()
            coords.add((path, number))
    bits = ""
    for ref in case["refs"].split():
        path, number = ref.rsplit(":", 1)
        bits += "1" if (path, int(number)) in coords else "0" if path in paths else "-"
    return bits, tokens, size


def capture(project, binary, cases, *, tree=TREE, prefix="rust", semantic=False,
            variants=None, env=None, audit=False, trace=False, languages=("en", "zh"),
            token_caps=None, wire=False, versioned=False):
    import tiktoken

    def git(*args):
        return subprocess.check_output(["git", "-C", project, *args], text=True).strip()

    assert git("rev-parse", "HEAD^{tree}") == tree and not git("status", "--porcelain", "--ignored")
    assert git("rev-list", "--count", "HEAD") == "1"
    head = git("rev-parse", "HEAD")
    tokenizer = tiktoken.get_encoding("cl100k_base")
    rows = []
    with tempfile.TemporaryDirectory() as tmp:
        cmd = [binary, "--project", project, "--db", Path(tmp) / "db", "--home", Path(tmp) / "home",
               "mcp", "--code", "--pin-tool", "code.task"]
        if semantic:
            subprocess.run(cmd[:-4] + ["code-index", "--embed"], check=True, env=env)
        log = Path(tmp) / "trace"
        with log.open("w") as err, subprocess.Popen(
                cmd, env=env, stderr=err if trace else None, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as proc:
            sequence = 0

            def rpc(method, **params):
                nonlocal sequence
                message = dict(jsonrpc="2.0", method=method, params=params)
                if not method.startswith("notifications/"):
                    sequence += 1
                    message["id"] = sequence
                print(json.dumps(message), file=proc.stdin, flush=True)
                if "id" in message:
                    deadline = Timer(60, proc.kill)
                    deadline.daemon = True
                    deadline.start()
                    try:
                        for line in proc.stdout:
                            reply = json.loads(line)
                            if reply.get("id") == sequence:
                                assert "result" in reply, reply
                                return reply["result"]
                        raise RuntimeError(f"MCP exited or timed out during {method}")
                    finally:
                        deadline.cancel()

            def query(question, limit):
                args = dict(query=question, lexical=not semantic)
                if versioned:
                    args.update(sources=["code"], expected_head=head)
                if limit:
                    args["budget_tokens"] = limit
                start = time.perf_counter()
                reply = rpc("tools/call", name="code.task", arguments=args)
                elapsed = (time.perf_counter() - start) * 1000
                assert not reply.get("isError"), reply
                text = reply["content"][0]["text"]
                data = json.loads(text)
                if versioned:
                    assert data["schema"] == requested_schema(versioned)
                    assert [p["source"] for p in data["providers"]] == ["code"]
                else:
                    assert data.get("schema") not in ("memora.task-evidence/v1", "memora.task-evidence/v2")
                return text, round(elapsed, 1)

            rpc("initialize", protocolVersion="2025-06-18", capabilities={},
                clientInfo=dict(name="task-eval", version="1"))
            rpc("notifications/initialized")
            rpc("tools/list")
            limits = {**LIMITS, "task-2048": 2048}
            variants = list(variants or LIMITS)
            for variant in variants:
                query("Describe source layout", limits[variant])
            for case in cases:
                for lang in languages:
                    for variant in variants:
                        limit = token_caps[prefix + case["id"] + lang] if token_caps else limits[variant]
                        text, ms = query(case[lang], limit)
                        bits, tokens, size = measure(text, project, case, limit, tokenizer)
                        rows.append(dict(variant=variant, key=prefix + case["id"] + lang,
                                         kind=case["kind"], hits=bits, ms=ms, tokens=tokens, bytes=size))
                        if versioned == "compact":
                            expanded = expanded_wire(json.loads(text))
                            rows[-1].update(expanded_bytes=len(expanded.encode()),
                                            expanded_tokens=len(tokenizer.encode_ordinary(expanded)))
                        if wire:
                            spans = source_rows(json.loads(text))
                            rows[-1].update(ranges=len(spans), paths=len({r["path"] for r in spans}),
                                            source_lines=sum(r["end"] - r["start"] + 1 for r in spans))
                        if audit:
                            gold = {ref.rsplit(":", 1)[0] for ref in case["refs"].split()}
                            paths = [row["path"] for row in source_rows(json.loads(text))
                                     for line in row["excerpt"].splitlines()
                                     if line.strip()]
                            rows[-1].update(lines=len(paths), outside=sum(p not in gold for p in paths))
                variants = variants[1:] + variants[:1]
                if int(case["id"]) % 10 == 0:
                    print("Completed", case["id"], flush=True)
            proc.stdin.close()
        if trace:
            with log.open() as stream:
                pages = (json.loads(line.removeprefix("memora.task ")) for line in stream if line.startswith("memora.task "))
                for _ in variants:
                    next(pages)
                labels = {prefix + c["id"] + lang: c["refs"] for c in cases for lang in languages}
                for row, page in zip(rows, pages, strict=True):
                    row["stages"] = diagnose(page, labels[row["key"]], row["hits"])
    return rows


def diagnose(page, refs, hits):
    """Attribute each absent line to the first stage where it was lost."""
    paths = page["paths"]
    candidates = page["candidates"]
    ranked = [(paths[i], n) for i, n in page["packed"]]
    first, last = page["selected"]
    visible = set(ranked[first:last])
    stages = ""
    for ref, hit in zip(refs.split(), hits, strict=True):
        path, n = ref.rsplit(":", 1)
        coord = (path, int(n))
        assert (coord in visible) == (hit == "1")
        if coord in visible:
            stages += "+"
        elif coord in ranked:
            stages += "B"
        elif any(paths[i] == path and a <= int(n) <= b for i, a, b in candidates):
            stages += "R"
        else:
            stages += "C"
    return stages


def check(rows, cases):
    keys = {"rust" + c["id"] + lang: c for c in cases for lang in ("en", "zh")}
    assert len(rows) == len(keys) * len(LIMITS) == 450
    for variant, cap in LIMITS.items():
        group = [r for r in rows if r["variant"] == variant]
        assert {r["key"] for r in group} == set(keys)
        for r in group:
            case = keys[r["key"]]
            assert r["kind"] == case["kind"] and set(r["hits"]) <= set("01-")
            assert len(r["hits"]) == len(case["refs"].split())
            assert 0 < int(r["bytes"]) <= (65536 if cap else 8192)
            assert 0 < int(r["tokens"]) <= (cap or 8192)
        hits = "".join(r["hits"] for r in group)
        assert len(hits) == 450
        complete = [r for r in group if set(r["hits"]) == {"1"}]
        times = sorted(float(r["ms"]) for r in group)
        print(variant, "complete", len(complete), "en", sum(r["key"].endswith("en") for r in complete),
              "SXCTIH", [sum(r["kind"] == k for r in complete) for k in "SXCTIH"],
              "covered/outside/missing", [hits.count(b) for b in "10-"],
              "ms p50/p95", round(statistics.median(times), 1), times[math.ceil(.95 * len(times)) - 1],
              "median tokens", statistics.median(int(r["tokens"]) for r in group))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--project", type=Path)
    parser.add_argument("--binary", type=Path, default=Path("target/release/memora"))
    parser.add_argument("--scores", type=Path, default=HERE / "scores.tsv")
    options = parser.parse_args()
    positives = [c for c in read(HERE.parent / "cases.tsv") if c["refs"]]
    if options.project:
        if options.scores.exists():
            parser.error("choose a new --scores file for capture")
        results = capture(options.project.resolve(), options.binary.resolve(), positives)
        check(results, positives)
        with options.scores.open("x", encoding="utf-8", newline="") as output:
            writer = csv.DictWriter(output, fieldnames=FIELDS, delimiter="\t", lineterminator="\n")
            writer.writeheader()
            writer.writerows(results)
    else:
        check(read(options.scores), positives)
