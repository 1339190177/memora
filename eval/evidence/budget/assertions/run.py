"""Capture native Memora and fixed Auggie responses, then replay the same QA prompt."""

import json
from pathlib import Path
import random
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "presentation"))
import replay
import capture

CASES = [t for t in capture.tasks() if t["group"] == "rust" and t["kind"] == "T"]
CAPS = (4096, 8192)


def collect(name, binary, repo="ignore", cases=CASES):
    root = Path("sources", repo).resolve()
    capture.check(repo, root)
    with tempfile.TemporaryDirectory() as tmp:
        cmd = [
            Path(binary).resolve(),
            "--project",
            root,
            "--home",
            tmp + "/home",
            "--db",
            tmp + "/db",
            "mcp",
            "--code",
            "--pin-tool",
            "code.task",
            "--pin-tool",
            "code.context",
        ]
        capture.sp.run(cmd[:7] + ["code-index"], check=True)
        with capture.sp.Popen(
            cmd, stdin=capture.sp.PIPE, stdout=capture.sp.PIPE, text=True
        ) as p:

            def rpc(i, method, **params):
                msg = dict(jsonrpc="2.0", method=method, params=params)
                if i:
                    msg["id"] = i
                print(json.dumps(msg), file=p.stdin, flush=True)
                if i:
                    for line in p.stdout:
                        r = json.loads(line)
                        if r.get("id") == i:
                            return r["result"]
                    raise RuntimeError("MCP exited")

            rpc(
                1,
                "initialize",
                protocolVersion="2025-06-18",
                capabilities={},
                clientInfo=dict(name="assertions", version="1"),
            )
            rpc(None, "notifications/initialized")
            rpc(2, "tools/list")
            i = 2
            for t in cases:
                for cap in CAPS:
                    if capture.dest(name, t, cap).exists():
                        continue
                    i += 1
                    start = capture.perf_counter()
                    res = rpc(
                        i,
                        "tools/call",
                        name="code.context",
                        arguments=dict(
                            query=t["question"], lexical=True, budget_tokens=cap
                        ),
                    )
                    ms = (capture.perf_counter() - start) * 1000
                    assert not res.get("isError")
                    text = res["content"][0]["text"]
                    assert len(replay.context.tokens(text)) <= cap
                    capture.save(name, t, cap, text, ms)
            p.stdin.close()


def prepare(name, t, cap, files=None):
    fixed = name == "auggie"
    data = json.loads(capture.dest(name, t, 0 if fixed else cap).read_text(encoding="utf-8"))
    if fixed:
        rows = list(replay.context.lines(data["text"].rpartition("\n")[0]))
    else:
        rows = [
            (e["path"], n, line)
            for e in json.loads(data["text"])["entries"]
            for a in e["ranges"]
            for n, line in enumerate(a["text"].split("\n"), a["start"])
        ]
    page = replay.context.clip(replay.render(rows, "plain"), cap)
    rows = list(replay.context.lines(page))
    if files is None:
        files = replay.corpus(t["repo"])
        for fixture in Path("sources/ignore/tests").glob("*.gitignore"):
            files["tests/" + fixture.name] = fixture.read_text(encoding="utf-8").splitlines()
    spans = []
    for path, n, line in rows:
        assert (
            n > 0
            and files[path][n - 1].lstrip("\ufeff").strip()
            == line.lstrip("\ufeff").strip()
        ), (name, t["key"], path, n, line)
        if spans and spans[-1][0] == path and spans[-1][2] == n - 1:
            spans[-1][2] = n
        else:
            spans.append([path, n, n])
    assert rows or not fixed
    return replay.prompt(t, "plain", page), dict(
        engine=name,
        key=t["key"],
        cap=cap,
        spans=spans,
        tokens=len(replay.context.tokens(page)),
        ms=data["ms"],
    )


CHECK = """
First locate the example input in a test. Identify its enclosing test and the matching assertion.
Keep setup and assertions inside that test. Check the exact argument values before choosing between similar assertions.
Trace the production operation separately. Follow delegates to the requested level. A test name or setup is insufficient proof of a production step.
Before returning, verify that each cited line contains its value, each path belongs to that line, and each value answers the corresponding part of the question. Preserve punctuation in literals.
"""


def answer(checked=False, variant=None):
    if checked:
        replay.SYSTEM += CHECK
    replay.agent.SYSTEM = replay.SYSTEM
    root = Path("checked" if checked else "answers")
    root.mkdir(exist_ok=True)
    jobs, records = [], {}
    for name in (variant,) if variant else ("base", "ready", "auggie"):
        for t in CASES:
            for cap in CAPS:
                key = f"{name}-{t['key']}-{cap}"
                prompt, records[key] = prepare(name, t, cap)
                jobs.append((key, prompt))
    random.Random(161).shuffle(jobs)
    with ThreadPoolExecutor(8) as pool:
        list(pool.map(lambda job: replay.run(job, root), jobs))
    for key, record in records.items():
        response = json.loads((root / (key + ".json")).read_text(encoding="utf-8"))
        record.update(answer=response["answer"], digest=response["digest"])
    if checked:
        for line in Path("runs.jsonl").read_text(encoding="utf-8").splitlines():
            original = json.loads(line)
            key = "{engine}-{key}-{cap}".format(**original)
            assert original["spans"] == records[key]["spans"]
            records[key] = {
                k: records[key][k] for k in ("engine", "key", "cap", "answer", "digest")
            }
    output = (
        variant + ".jsonl"
        if variant
        else ("checked.jsonl" if checked else "runs.jsonl")
    )
    Path(output).write_text(
        "".join(json.dumps(r, separators=(",", ":")) + "\n" for r in records.values()),
        encoding="utf-8",
    )


if __name__ == "__main__":
    Path("budget/raw").mkdir(parents=True, exist_ok=True)
    if sys.argv[1] == "auggie":
        pending = [t for t in CASES if not capture.dest("auggie", t, 0).exists()]
        if pending:
            capture.capture("auggie", "ignore", pending)
    elif sys.argv[1] == "replay" and sys.argv[2] in ("connected", "joined"):
        answer(variant=sys.argv[2])
    elif sys.argv[1] in ("answer", "checked"):
        answer(sys.argv[1] == "checked")
    else:
        collect(*sys.argv[1:])
