"""Run ABBA timings, a separate profile, and optionally BAAB on one frozen database."""
import csv
import json
import math
import os
from collections import Counter, defaultdict
from pathlib import Path
from statistics import median
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
SUITES = {"frozen": HERE.parent / "blind/cases.tsv", "extra": HERE / "bilingual.tsv"}
ENGINES = ("fts", "maxscore")
TIMING = ("before", "after", "after", "before")
PROFILE = ("before", "after")
REPEAT = ("after", "before", "before", "after")


def passes(balanced):
    order = [(variant, False) for variant in TIMING]
    order.extend((variant, True) for variant in PROFILE)
    if balanced:
        order.extend((variant, False) for variant in REPEAT)
    return enumerate(order)


def cases():
    for suite, path in SUITES.items():
        with path.open() as f:
            for row in csv.DictReader(f, delimiter="\t"):
                row["id"] = suite + "/" + row["id"]
                yield row


def run(db, before, after, lab, balanced=False):
    lab.mkdir()
    questions = lab / "cases.tsv"
    with questions.open("w") as out:
        writer = csv.DictWriter(out, fieldnames="id lang path symbol line end query".split(),
                                extrasaction="ignore", delimiter="\t", lineterminator="\n")
        writer.writeheader()
        writer.writerows(cases())
    for i, (variant, tracing) in passes(balanced):
        env = os.environ.copy()
        env.pop("MEMORA_INDEX_PROFILE", None)
        if tracing:
            env["MEMORA_INDEX_PROFILE"] = "1"
        print(i, variant, "profile" if tracing else "timed", flush=True)
        exe = before if variant == "before" else after
        with tempfile.TemporaryDirectory(dir=lab) as tmp, (lab / f"{i}.jsonl").open("w") as out, \
                (lab / f"{i}.log").open("w") as log:
            subprocess.run([exe.resolve(), db, questions, Path(tmp) / "index", "1", "2", "--pipeline"],
                           stdout=out, stderr=log, env=env, check=True)


def profile(path):
    stages = {}
    current = None
    with path.open() as f:
        for line in f:
            fields = line.rstrip("\n").split("\t")
            if fields[0] == "PIPE":
                _, number, key, engine = fields
                current = Counter()
                if number != "0":
                    slot = key, engine, int(number)
                    if slot in stages:
                        raise ValueError(f"duplicate profile {slot}")
                    stages[slot] = current
            elif fields[0] == "memora-index" and current is not None:
                current[fields[4]] += int(fields[3])
                if fields[4] in ("verify.read", "git.candidate"):
                    current[fields[4] + "_count"] += 1
    return stages


def collect(lab, destination, balanced=False):
    ids = {row["id"]: row["lang"] for row in cases()}
    slots = {(key, engine, r) for key in ids for engine in ENGINES for r in (1, 2)}
    answers, stages = {}, {}
    timings = defaultdict(list)
    snapshot = None
    for i, (variant, tracing) in passes(balanced):
        with (lab / f"{i}.jsonl").open() as f:
            info = json.loads(next(f))
            snapshot = snapshot or info
            if info != snapshot or info["cases"] != len(ids):
                raise ValueError("snapshot or suite mismatch")
            pending = slots.copy()
            for row in map(json.loads, f):
                key, engine = row["id"], row["engine"]
                pending.remove((key, engine, row["round"]))
                answer = (row["lang"], row["rank"], row["symbol_rank"], row["digest"])
                if answers.setdefault(key, answer) != answer or row["lang"] != ids[key]:
                    raise ValueError(f"answer changed in pass {i} for {key} {engine}")
                if not tracing:
                    timings[key, variant, engine].append(round(1000 * row["ms"]))
            if pending:
                raise ValueError(f"missing results in pass {i}")
        if tracing:
            stages[variant] = profile(lab / f"{i}.log")
            if stages[variant].keys() != slots:
                raise ValueError(f"incomplete trace {variant}")
    destination.mkdir(exist_ok=True)
    with (destination / "paired.tsv").open("w") as f:
        writer = csv.writer(f, delimiter="\t", lineterminator="\n")
        modes = [(v, e) for e in ENGINES for v in ("before", "after")]
        writer.writerow(["id", "lang", "file", "symbol", "digest"] + [v+"_"+e for v, e in modes])
        for key in ids:
            writer.writerow([key, *answers[key]] +
                            [",".join(map(str, timings[key, v, e])) for v, e in modes])
    with (destination / "stages.tsv").open("w") as f:
        writer = csv.writer(f, delimiter="\t", lineterminator="\n")
        labels = sorted({k for rows in stages.values() for counters in rows.values() for k in counters})
        writer.writerow(["variant", "id", "engine", "round", *labels])
        for variant, rows in stages.items():
            for slot, counters in rows.items():
                writer.writerow([variant, *slot, *(counters[k] for k in labels)])


def stats(values):
    return f"{median(values)/1000:.2f}/{sorted(values)[math.ceil(.95*len(values))-1]/1000:.2f}"


def report(folder):
    with (folder / "paired.tsv").open() as f:
        rows = list(csv.DictReader(f, delimiter="\t"))
    count = len(rows[0]["before_fts"].split(","))
    if count not in (4, 8):
        raise ValueError("expected four or eight samples")
    for row in rows:
        for engine in ENGINES:
            for version in ("before", "after"):
                if len(row[version + "_" + engine].split(",")) != count:
                    raise ValueError("missing timing samples")
    if [r["id"] for r in rows] != [r["id"] for r in cases()]:
        raise ValueError("suite changed")
    for suite in [*SUITES, "all"]:
        for lang in ("all", "zh", "en"):
            subset = [r for r in rows if (lang == "all" or r["lang"] == lang)
                      and (suite == "all" or r["id"].startswith(suite+"/"))]
            hits = [sum(bool(r[k]) and int(r[k]) <= n for r in subset)
                    for k in ("file", "symbol") for n in (1, 5, 12)]
            print(suite, lang, len(subset), "hits", *hits)
            for engine in ENGINES:
                groups = []
                for version in ("before", "after"):
                    groups.append([list(map(int, r[version+"_"+engine].split(","))) for r in subset])
                delta = [median(b)-median(a) for a, b in zip(*groups)]
                print(engine, *(stats(sum(group, [])) for group in groups),
                      "faster", sum(d < 0 for d in delta), "delta", round(median(delta)/1000, 2))
                for variant, group in zip(("before", "after"), groups):
                    print(variant, engine, "under 10ms", sum(v < 10000 for times in group for v in times),
                          "of", sum(map(len, group)), "case medians",
                          sum(median(times) < 10000 for times in group), "of", len(group))
    with (folder / "stages.tsv").open() as f:
        traces = list(csv.DictReader(f, delimiter="\t"))
    for variant in ("before", "after"):
        for engine in ENGINES:
            sample = [r for r in traces if r["variant"] == variant and r["engine"] == engine]
            if len(sample) != 2*len(rows):
                raise ValueError("incomplete stage samples")
            totals = {
                "wait": ["search.visibility_wait"],
                "retrieval": ["search.definitions", "search.passages"],
                "lexical": ["lexical.definition", "lexical.passage"],
                "hydration": ["sqlite.definitions", "sqlite.passages"],
                "fusion": ["search.merge", "search.fusion", "search.sort"],
                "graph": ["search.expand"],
                "other": ["search.identifiers", "search.dispatch", "search.shortlist", "search.results"],
            }
            print(variant, engine, "P50/P95 ms", " ".join(
                name + "=" + stats([sum(int(r[k]) for k in group) for r in sample])
                for name, group in totals.items()))
            print(variant, engine, " ".join(
                f"{k}={median(int(r[k]) for r in sample)/(1 if k.endswith('_count') else 1000):.3f}"
                for k in list(sample[0])[4:]))


if __name__ == "__main__":
    args = sys.argv[1:]
    balanced = args[:1] == ["--balanced"]
    if balanced:
        args = args[1:]
    args = list(map(Path, args))
    if len(args) == 5:
        run(*args[:4], balanced=balanced)
    if len(args) in (2, 5):
        collect(*args[-2:], balanced=balanced)
    if len(args) not in (1, 2, 5):
        sys.exit("usage: pipeline_report.py [--balanced] [[DB BEFORE AFTER] NEW_LAB] REPORT_DIR")
    report(args[-1])
