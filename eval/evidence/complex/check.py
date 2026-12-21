"""Check paired bilingual evidence. With --run, read the raw per-project TSV files."""
import argparse
import csv
import hashlib
import math
from pathlib import Path
from statistics import median

HERE = Path(__file__).resolve().parent
REPOS = ("tokio", "vue", "django")
KINDS = ("local", "config", "cross", "test")
PROMPTS = ("named", "behavior")


def read(path):
    with path.open(encoding="utf-8") as stream:
        return list(csv.DictReader(stream, delimiter="\t"))


def summarize(rows):
    hits = "".join(r["hits"] for r in rows)
    times = sorted(float(r["ms"]) for r in rows)
    full = [r for r in rows if set(r["hits"]) == {"1"}]
    by = lambda k, values: [sum(r[k] == v for r in full) for v in values]
    return (len(full), by("repo", REPOS), by("kind", KINDS), by("lang", ("en", "zh")),
            [hits.count(c) for c in "10-"], round(median(times), 1), times[math.ceil(.95*len(times))-1],
            median(int(r["tokens"]) for r in rows))


def check(rows):
    for name, sha in (("cases", "68073fd6d01cea320a08f4cbcb596c2b2bfa0d79caa42fd1a947f7a35c14b9d2"),
                      ("behavior", "12f86b54f387d2f2d74c80fc4c98246fc917eca5c24a559b175aca63ab4f978b")):
        assert hashlib.sha256((HERE / (name + ".tsv")).read_bytes()).hexdigest() == sha
    cases = {(r["repo"], r["id"]): r for r in read(HERE / "cases.tsv")}
    assert len(cases) == 24 and set(cases) == {(r["repo"], r["id"]) for r in read(HERE / "behavior.tsv")}
    assert len(rows) == 384
    print("prompt tool cap full repos kinds en/zh visible/outside/missing p50/p95-ms median-tokens")
    for prompt in PROMPTS:
        for tool in ("task", "context"):
            for cap in ("4096", "8192"):
                group = [r for r in rows if (r["prompt"], r["tool"], r["cap"]) == (prompt, tool, cap)]
                assert len(group) == 48
                assert {(r["repo"], r["id"], r["lang"]) for r in group} == {
                    (*k, lang) for k in cases for lang in ("en", "zh")}
                for r in group:
                    case = cases[r["repo"], r["id"]]
                    assert r["kind"] == case["kind"] and set(r["hits"]) <= set("10-")
                    assert len(r["hits"]) == len(case["refs"].split())
                    assert 0 < int(r["tokens"]) <= int(cap) and float(r["ms"]) > 0
                print(prompt, tool, cap, *summarize(group))
                if prompt == "named" and tool == "task" and cap == "8192":
                    for repo in REPOS:
                        print(repo, *summarize([r for r in group if r["repo"] == repo]))
        for cap in ("4096", "8192"):
            complete = [{(r["repo"], r["id"], r["lang"]) for r in rows
                         if r["prompt"] == prompt and r["cap"] == cap and r["tool"] == tool
                         and set(r["hits"]) == {"1"}} for tool in ("task", "context")]
            t, c = complete
            print(prompt, cap, "both/task-only/context-only/neither", len(t & c), len(t-c), len(c-t), 48-len(t|c))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    source = parser.add_mutually_exclusive_group()
    source.add_argument("--run", type=Path)
    source.add_argument("--scores", type=Path)
    parser.add_argument("--save", type=Path)
    opts = parser.parse_args()
    if opts.run:
        rows = [dict(prompt=p, **r) for p in PROMPTS for repo in REPOS
                for r in read(opts.run / (repo + ("-behavior" if p == "behavior" else "") + ".tsv"))]
    else:
        rows = read(opts.scores or HERE / "scores.tsv")
    check(rows)
    if opts.save:
        with opts.save.open("x", encoding="utf-8", newline="") as out:
            writer = csv.DictWriter(out, fieldnames=list(rows[0]), delimiter="\t", lineterminator="\n")
            writer.writeheader()
            writer.writerows(rows)
