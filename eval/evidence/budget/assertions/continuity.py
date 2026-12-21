"""Compare the frozen assertion runs and the two source continuity variants."""

from verify import HERE, read, score, latency
import json
from statistics import median


def compare():
    before = {
        (r["key"], r["tool"], r["cap"]): r
        for r in read(HERE / "scores.tsv")
        if r["version"] in ("ready", "glob-ready")
    }
    after = read(HERE / "continuity.tsv")
    assert len(before) == len(after) == 648
    for prefix in ("rust", "glob"):
        for tool in ("code.context", "code.task"):
            for cap in ("4096", "8192"):
                rows = [
                    r
                    for r in after
                    if r["key"].startswith(prefix)
                    and r["tool"] == tool
                    and r["cap"] == cap
                ]
                gained, lost = [], []
                old = new = 0
                for r in rows:
                    prior = before.pop((r["key"], tool, cap))
                    assert 0 < int(r["tokens"]) <= int(cap)
                    assert len(r["hits"]) == len(prior["hits"]) and set(
                        r["hits"]
                    ) <= set("10-")
                    a, b = [set(x["hits"]) == {"1"} for x in (prior, r)]
                    old += a
                    new += b
                    if a != b:
                        (gained if b else lost).append(r["key"])
                print(prefix, tool, cap, old, new, "gained", gained, "lost", lost)
    assert not before


def report():
    bounds = {r["id"]: r for r in read(HERE / "boundaries.tsv")}
    cases = {
        "rust" + t["id"] + lang: t
        for t in read(HERE.parent / "cases.tsv")
        if t["kind"] == "T"
        for lang in ("en", "zh")
    }
    variants = ("ready", "connected", "joined", "auggie")
    data = {}
    for path in ("runs.jsonl", "continuity.jsonl"):
        for line in (HERE / path).read_text(encoding="utf-8").splitlines():
            d = json.loads(line)
            if d["engine"] == "base":
                continue
            key = d["engine"], d["cap"], d["key"]
            assert key not in data and 0 <= d["tokens"] <= d["cap"]
            t = cases[d["key"]]
            b = bounds[t["id"]]

            def full(field, i):
                path, n = t["refs"].split()[i].rsplit(":", 1)
                lo, hi = int(b[field + "_start"]), int(b[field + "_end"])
                assert lo <= int(n) <= hi
                return any(
                    p == path and a <= lo and end >= hi for p, a, end in d["spans"]
                )

            coords = [f"{p}:{n}" for p, a, end in d["spans"] for n in range(a, end + 1)]
            assert len(coords) == len(set(coords))
            data[key] = dict(
                ms=d["ms"],
                tokens=d["tokens"],
                spans=len(d["spans"]),
                lines=len(coords),
                impl=full("impl", 0),
                test=full("test", -1),
                **score(t, coords, False, d["answer"]),
            )
    assert len(data) == 240
    metrics = "complete impl test correct cited strict exact valid total".split()
    print(*metrics, "median spans lines tokens P50 P95")
    for cap in (4096, 8192):
        for name in variants:
            rows = [data[name, cap, k] for k in cases]
            print(
                name,
                cap,
                *(sum(r[m] for r in rows) for m in metrics),
                *(median(r[m] for r in rows) for m in ("spans", "lines", "tokens")),
                *latency(rows),
            )
        old, new = [
            {k for k in cases if data[name, cap, k]["strict"]}
            for name in ("ready", "joined")
        ]
        print("strict gains", sorted(new - old), "losses", sorted(old - new))


if __name__ == "__main__":
    compare()
    report()
