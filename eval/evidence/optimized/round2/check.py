"""Check the three paired TSV sets offline and enumerate failures by stage."""
import hashlib
import json
import math
import sys
from pathlib import Path
from statistics import mean, median

ROOT = Path(__file__).resolve().parent
sys.path.insert(0, str(ROOT.parent))
from check import group, paired, rows

CAPS = (2048, 4096, 8192)


def norm(value):
    return str(value).strip().strip("'\"`").removesuffix("()").casefold()


def verify(part, digest, count):
    folder = ROOT / part
    blind = part == "blind"
    previous = ROOT.parent / part
    source = folder if blind else previous if part == "fresh" else ROOT.parents[1]
    cases = source / "cases.tsv"
    assert hashlib.sha256(cases.read_bytes()).hexdigest() == digest
    tasks = {(t["id"], lang): t for t in rows(cases) for lang in ("zh", "en")}
    assert len(tasks) == 2 * count
    positive = [k for k, t in tasks.items() if t["kind"] != "N"]
    negative = [k for k in tasks if k not in positive]
    print(part, len(positive), "positive wordings", len(negative), "negative")

    main = group(folder / "main-retrieval.tsv", "memora", tasks)
    new = group(folder / "retrieval.tsv", "memora", tasks)
    aug = group(source / "retrieval.tsv", "auggie", tasks)
    engines = {"main": main, "round2": new, "auggie": aug}
    if not blind:
        engines["round1"] = group(previous / "retrieval.tsv", "memora", tasks)
    for name, data in engines.items():
        ms = sorted(float(r["ms"]) for r in data.values())
        print(name, "raw 2/4/8K, full, P50/P95 ms, mean tokens",
              *(sum(data[k][f] == "11" for k in positive)
                for f in ("raw2048", "raw4096", "raw8192", "full")),
              round(median(ms)), round(ms[math.ceil(len(ms)*.95)-1]),
              round(mean(int(r["tokens"]) for r in data.values())))
        for r in data.values():
            if r["kind"] == "N":
                continue
            for prefix in ("raw", "src"):
                masks = [int(r[prefix + str(n)], 2) for n in CAPS] + [int(r["full"], 2)]
                assert all(x & y == x for x, y in zip(masks, masks[1:]))
    reference = engines.get("round1", main)
    paired(positive, reference, new, "raw4096", "11")
    if blind:
        paired(positive, aug, new, "raw4096", "11")
    print("4K missing", *(i + l for i, l in positive if new[i, l]["raw4096"] != "11"))
    for cap in ((4096,) if part == "fresh" else CAPS):
        control = source / ("agents.tsv" if part == "." else "main-agents.tsv")
        groups = {
            "main": group(control, "memora", tasks, cap),
            "round2": group(folder / "agents.tsv", "memora", tasks, cap),
            "auggie": group(source / "agents.tsv", "auggie", tasks, cap),
            "base": group(source / "agents.tsv", "base", tasks, cap),
        }
        if not blind:
            groups["round1"] = group(previous / "agents.tsv", "memora", tasks, cap)
        for name, data in groups.items():
            for k in positive:
                expected = [norm(tasks[k][f]) for f in ("x", "y")]
                given = list(map(norm, json.loads(data[k]["answers"])))
                assert int(data[k]["correct"]) == (given == expected)
            print(cap, name, "coverage, answers, refs, pass, calls, refusals, ms",
                  sum(data[k]["coverage"] == "11" for k in positive),
                  *(sum(int(data[k][f]) for k in positive) for f in ("correct", "cited", "passed")),
                  round(mean(int(data[k]["calls"]) for k in positive), 2),
                  sum(int(data[k]["passed"]) for k in negative),
                  round(median(int(data[k]["ms"]) for k in positive)))
        if cap != 4096:
            continue
        after = groups["round2"]
        paired(positive, groups.get("round1", groups["main"]), after, "passed", "1")
        if blind:
            paired(positive, groups["auggie"], after, "passed", "1")
        failures = {"missing": [], "wrong": [], "citation": []}
        for k in positive:
            r = after[k]
            if r["passed"] == "0":
                why = ("missing" if r["coverage"] != "11" else
                       "wrong" if r["correct"] == "0" else "citation")
                failures[why].append("".join(k))
        print(failures)
        for label in ("S", "X", "T", "zh", "en"):
            subset = [k for k in positive if label in (tasks[k]["kind"], k[1])]
            print(label, len(subset), "first/pass", {
                n: (sum(g[k]["raw4096"] == "11" for k in subset),
                    sum(int(groups[n][k]["passed"]) for k in subset))
                for n, g in engines.items()})


if __name__ == "__main__":
    verify(".", "25a6284bacd10b03b97161b8b0e88a1070a910d1bebbef005b0bf52be141b9b6", 60)
    verify("fresh", "461dd3e4078614d000d10d2fbd06f0e42e93efb5da1606a5b9880a24fe06f537", 12)
    verify("blind", "69157ecedb7e67aac40ace53ff2fb2f04193d4d16e8123725c87c1e1bae32639", 12)
