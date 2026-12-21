"""Derive compact, auditable rows without redistributing the full tool responses."""
import argparse
import csv
import json
from pathlib import Path

from context import clip, excerpts, lines, raw, render, tokens, ENC
from retrieve import cases

CAPS = (2048, 4096, 8192)


def anchors(task):
    for col in ("a", "b"):
        ref = task[col]
        if ref != "-":
            path, num = ref.rsplit(":", 1)
            text = Path("sources", task["repo"], path).read_text().splitlines()[int(num)-1]
            yield path, int(num), text.strip()


def hits(task, rows):
    visible = {(p, n, text.strip()) for p, n, text in rows}
    return "".join(str(int(anchor in visible)) for anchor in anchors(task)) or "-"


def native(engine, body, cap):
    prefix = ENC.decode(tokens(body)[:cap], errors="ignore")
    if engine == "auggie":
        yield from lines(prefix)
        return
    # JSON string boundaries are known from the complete reply. Count only the
    # source characters that survived the budget, even if the JSON was cut.
    offset = 0
    for hit in json.loads(body)["hits"]:
        snippet = hit.get("snippet")
        if not snippet:
            continue
        encoded = json.dumps(snippet, ensure_ascii=False)
        marker = '"snippet":' + encoded
        begin = body.index(marker, offset) + len('"snippet":"')
        offset = begin + len(encoded) - 1
        for n, text in enumerate(snippet.split("\n"), hit["snippet_start"]):
            begin += len(json.dumps(text, ensure_ascii=False)) - 2
            if begin > len(prefix):
                return
            yield hit["path"], n, text
            begin += 2


def retrieval(engines=("memora", "auggie")):
    for task, lang, key in cases():
        for engine in engines:
            data = raw(engine, key)
            text = data["text"]
            rows = list(excerpts(engine, text))
            src = render(rows)
            paths = list(dict.fromkeys(p for p, _, _ in rows))
            row = dict(id=task["id"], lang=lang, repo=task["repo"], kind=task["kind"],
                       engine=engine, ms=data["ms"], tokens=len(tokens(text)),
                       source_tokens=len(tokens(src)), files=len(paths))
            for name, (p, _, _) in zip(("rank_a", "rank_b"), anchors(task)):
                row[name] = paths.index(p)+1 if p in paths else 0
            for cap in CAPS:
                row[f"raw{cap}"] = hits(task, native(engine, text, cap))
                row[f"src{cap}"] = hits(task, lines(clip(src, cap)))
            row["full"] = hits(task, rows)
            yield row


def norm(x):
    return str(x).strip().strip("'\"\x60").removesuffix("()").casefold()


def grade(task, run):
    ans = run["answer"]
    if not isinstance(ans, dict):
        ans = {}
    values = ans.get("answers") or []
    refs = ans.get("refs") or []
    unknown = ans.get("unknown") is True and not values
    visible = [line for block in run["blocks"] for line in lines(block)]
    cover = hits(task, visible)
    vals = [task["x"], task["y"]]
    ok = len(values) == 2 and list(map(norm, values)) == list(map(norm, vals))
    matches = [ref in refs for ref in (task["a"], task["b"])]
    cited = cover == "11" and all(matches)
    positive = task["kind"] != "N"
    return dict(coverage=cover, correct=int(ok) if positive else "-", cited=int(cited) if positive else "-",
                unknown=int(unknown), passed=int(ok and cited if positive else unknown),
                calls=len(run["requests"]), used=run["used"], ms=run["ms"],
                credits=round(run["credits"], 6), answers=json.dumps(values, ensure_ascii=False),
                refs=json.dumps(refs, ensure_ascii=False), actions=json.dumps(run["requests"], ensure_ascii=False))


def agents(caps=CAPS, engines=("base", "memora", "auggie")):
    for cap in caps:
        for task, lang, key in cases():
            for engine in engines:
                path = Path("runs", str(cap), engine + key + ".json")
                run = json.loads(path.read_text())
                assert run["used"] == sum(len(tokens(b)) for b in run["blocks"]) <= cap
                yield dict(id=task["id"], lang=lang, repo=task["repo"], kind=task["kind"],
                           engine=engine, budget=cap, **grade(task, run))


def write(name, records):
    rows = list(records)
    with Path(name).open("w") as f:
        writer = csv.DictWriter(f, delimiter="\t", fieldnames=rows[0].keys(), lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--retrieval-only", action="store_true")
    args = parser.parse_args()
    write("retrieval.tsv", retrieval())
    write("wide.tsv", retrieval(("wide",)))
    if not args.retrieval_only:
        write("agents.tsv", agents())
        write("wide-agents.tsv", agents((4096,), ("wide",)))
